use std::borrow::Cow;
use std::sync::mpsc;

use mycela::app::AppState;
use mycela::axum::extract::State;
use mycela::axum::http::{
    Request as HttpRequest,
    Response as HttpResponse,
    StatusCode,
    header,
};
use mycela::axum::response::Html;
use mycela::axum::routing::get;
use mycela::config::AppConfig;
use mycela::desktop::DesktopRuntimeHooks;
use mycela::ipc::{IpcEvent, IpcMessageKind};
use mycela::widgets;

// Desktop adaptor template for a user APP.
//
// The values below are filled in for mycela's `demo_desktop` example, which compiles this very
// file. When you copy it into your own app, change them:
//   - APP_SCREEN_ID           the screen opened at startup.
//   - APP_ENTRY_PATH          the URL it is served at.
//   - APP_BACKGROUND_ASSET_PATH  URL of the app's background image (see assets.rs).
// It declares `mod assets;` below, so copy assets.rs next to it.

mod assets;

const APP_SCREEN_ID: &str = "epics"; /* This must match at least one of the screen id's in the .json */
const APP_ENTRY_PATH: &str = "/epics";
const APP_BACKGROUND_ASSET_PATH: &str = "/static/app_background.svg";

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

pub fn build_hooks() -> DesktopRuntimeHooks {
    DesktopRuntimeHooks::new(
        build_app_state,
        |state| {
            state
                .screen_routes()
                // Start/stop/status endpoints used by `api` buttons and status badges in the
                // .json. Remove this line if your screens have none.
                .merge(state.protocol_control_routes())
                .route(APP_ENTRY_PATH, get(render_app_screen))
                .route("/static/{*path}", get(mycela::assets::serve_asset))
                .route(APP_BACKGROUND_ASSET_PATH, get(assets::serve_background_svg))
                .with_state(state)
        },
        ipc_protocol_response,
        spawn_screen_subscription,
        stop_screen_subscription,
        spawn_widget_subscription,
        stop_widget_subscription,
        APP_ENTRY_PATH,
    )
}

pub fn build_app_state(config: AppConfig, loopback_token: Option<String>) -> AppState {
    // `ChannelContext::new()` creates everything the protocols need internally (PVXS context,
    // Modbus pool, Modbus bridge, ASCII TCP client), so there is no per-protocol setup here.
    // Every protocol field below is wrapped in a `#[cfg(feature = "...")]` that matches a
    // feature of the `mycela` dependency in your Cargo.toml. Keep the protocols your app uses
    // and delete the rest.
    //
    //   Feature         AppState fields
    //   epics-pvxs      `pv_server`, `epics_start_hook`
    //   modbus          `modbus_task`, `modbus_start_hook`
    //   modbus-server   none
    //   ascii-tcp       `ascii_tcp_server_task`, `ascii_tcp_start_server_hook`
    //   ascii-serial    none (stateless, opens the port per request)
    //
    // The start hooks are `None` here. Register the ones your app needs on the returned state,
    // e.g. by wrapping `hooks.build_app_state` in `main`.
    let channel_ctx = mycela::channel::ChannelContext::new();

    AppState {
        config: std::sync::Arc::new(config),
        channel_ctx,
        loopback_token,

        // EPICS: the running PVXS server. `None` until the protocol-control start endpoint
        // (or your own code) starts it.
        #[cfg(feature = "epics-pvxs")]
        pv_server: std::sync::Arc::new(std::sync::Mutex::new(None)),
        // EPICS: runs after the server starts, e.g. to attach a simulator.
        #[cfg(feature = "epics-pvxs")]
        epics_start_hook: None,

        // Modbus: handles of the server/simulator tasks. `None` = nothing running yet.
        #[cfg(feature = "modbus")]
        modbus_task: std::sync::Arc::new(std::sync::Mutex::new(None)),
        // Modbus: builds the server/simulator tasks when Modbus is started.
        #[cfg(feature = "modbus")]
        modbus_start_hook: None,

        // ASCII TCP: handle of the server/simulator task. `None` = nothing running yet.
        #[cfg(feature = "ascii-tcp")]
        ascii_tcp_server_task: std::sync::Arc::new(std::sync::Mutex::new(None)),
        // ASCII TCP: builds the server/simulator task when ASCII TCP is started.
        #[cfg(feature = "ascii-tcp")]
        ascii_tcp_start_server_hook: None,
    }
}

fn ipc_html_response(html: String) -> HttpResponse<Cow<'static, [u8]>> {
    HttpResponse::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .body(Cow::Owned(html.into_bytes()))
        .expect("failed to build HTML response")
}

fn ipc_text_response(status: StatusCode, body: &str) -> HttpResponse<Cow<'static, [u8]>> {
    HttpResponse::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(Cow::Owned(body.as_bytes().to_vec()))
        .expect("failed to build text response")
}

fn ipc_protocol_response(
    config: &AppConfig,
    session_token: &str,
    request: HttpRequest<Vec<u8>>,
) -> HttpResponse<Cow<'static, [u8]>> {
    let path = request.uri().path();

    if let Some(asset_path) = path.strip_prefix("/static/") {
        return match assets::get_asset(asset_path).or_else(|| mycela::assets::get_asset(asset_path)) {
            Some((bytes, content_type)) => HttpResponse::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, content_type)
                .body(Cow::Borrowed(bytes))
                .expect("failed to build asset response"),
            None => ipc_text_response(StatusCode::NOT_FOUND, "asset not found"),
        };
    }

    if path == "/" || path.is_empty() || path == "/index.html" || path == APP_ENTRY_PATH {
        return match render_screen_html(config, APP_SCREEN_ID, Some(session_token)) {
            Some(html) => ipc_html_response(html),
            None => ipc_text_response(StatusCode::NOT_FOUND, "screen not found"),
        };
    }

    // Any other screen of the config, reached through navigation links.
    match path.strip_prefix("/screen/") {
        Some(screen_id) => match render_screen_html(config, screen_id, Some(session_token)) {
            Some(html) => ipc_html_response(html),
            None => ipc_text_response(StatusCode::NOT_FOUND, "screen not found"),
        },
        None => ipc_text_response(StatusCode::NOT_FOUND, "not found"),
    }
}

/// Serves the app screen over the loopback HTTP transport.
async fn render_app_screen(State(state): State<AppState>) -> Result<Html<String>, StatusCode> {
    let screen = state
        .config
        .screens
        .iter()
        .find(|screen| screen.id == APP_SCREEN_ID)
        .ok_or(StatusCode::NOT_FOUND)?;
    Ok(Html(
        widgets::render_screen_with_options(screen, true, None, state.loopback_token.as_deref())
            .into_string(),
    ))
}

/// Renders a screen for the IPC transport, where the page talks to the backend through
/// `ipc_token` instead of HTTP streaming.
fn render_screen_html(config: &AppConfig, screen_id: &str, ipc_token: Option<&str>) -> Option<String> {
    let screen = config.screens.iter().find(|screen| screen.id == screen_id)?;
    Some(widgets::render_screen_with_options(screen, false, ipc_token, None).into_string())
}

fn spawn_screen_subscription(
    state: &AppState,
    screen_id: &str,
    event_proxy: mpsc::Sender<IpcEvent>,
) -> Result<Vec<tokio::task::JoinHandle<()>>, String> {
    let Some(screen) = state.config.screens.iter().find(|screen| screen.id == screen_id) else {
        return Err(format!("Screen '{}' not found", screen_id));
    };

    let data_widgets = widgets::collect_data_widgets(&screen.widgets);
    let mut handles = Vec::with_capacity(data_widgets.len());
    for widget_config in data_widgets {
        let widget_id = widget_config.id.clone();
        let ctx = state.channel_ctx.clone();
        let event_proxy = event_proxy.clone();
        handles.push(tokio::spawn(async move {
            let (html_tx, mut html_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
            let monitor = widgets::run_widget_monitor_html_async(widget_config, ctx, html_tx);
            tokio::pin!(monitor);

            loop {
                tokio::select! {
                    _ = &mut monitor => break,
                    maybe_html = html_rx.recv() => {
                        let Some(html) = maybe_html else {
                            break;
                        };

                        let event = IpcEvent {
                            v: 1,
                            kind: IpcMessageKind::Event,
                            event: "widget_html".to_string(),
                            data: mycela::serde_json::json!({
                                "widget_id": widget_id,
                                "html": html,
                            }),
                            ts: now_millis(),
                        };

                        if event_proxy.send(event).is_err() {
                            break;
                        }
                    }
                }
            }
        }));
    }

    Ok(handles)
}

fn stop_screen_subscription(handles: Vec<tokio::task::JoinHandle<()>>) {
    for handle in handles {
        handle.abort();
    }
}

fn find_data_widget_by_id(state: &AppState, widget_id: &str) -> Option<mycela::config::WidgetConfig> {
    state
        .config
        .screens
        .iter()
        .flat_map(|screen| widgets::collect_data_widgets(&screen.widgets))
        .find(|widget| widget.id == widget_id)
}

fn spawn_widget_subscription(
    state: &AppState,
    widget_id: &str,
    event_proxy: mpsc::Sender<IpcEvent>,
) -> Result<Vec<tokio::task::JoinHandle<()>>, String> {
    let Some(widget_config) = find_data_widget_by_id(state, widget_id) else {
        return Err(format!("Widget '{}' not found", widget_id));
    };

    let widget_id_owned = widget_config.id.clone();
    let ctx = state.channel_ctx.clone();
    let handle = tokio::spawn(async move {
        let (html_tx, mut html_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let monitor = widgets::run_widget_monitor_html_async(widget_config, ctx, html_tx);
        tokio::pin!(monitor);

        loop {
            tokio::select! {
                _ = &mut monitor => break,
                maybe_html = html_rx.recv() => {
                    let Some(html) = maybe_html else {
                        break;
                    };

                    let event = IpcEvent {
                        v: 1,
                        kind: IpcMessageKind::Event,
                        event: "widget_html".to_string(),
                        data: mycela::serde_json::json!({
                            "widget_id": widget_id_owned,
                            "html": html,
                        }),
                        ts: now_millis(),
                    };

                    if event_proxy.send(event).is_err() {
                        break;
                    }
                }
            }
        }
    });

    Ok(vec![handle])
}

fn stop_widget_subscription(handles: Vec<tokio::task::JoinHandle<()>>) {
    for handle in handles {
        handle.abort();
    }
}