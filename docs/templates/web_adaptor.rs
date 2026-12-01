use mycela::app::AppState;
use mycela::axum::extract::State;
use mycela::axum::response::Html;
use mycela::axum::routing::{get, post};
use mycela::config::{AppConfig, WidgetConfig};

use crate::assets;

// Web adaptor template for a user APP.
//
// The values below are filled in for mycela's `demo_web` example, which compiles this very
// file. When you copy it into your own app, change them:
//   - APP_SCREEN_ID           the screen served at `/` and APP_ENTRY_PATH.
//   - APP_ENTRY_PATH          the URL the app is also reachable at.
//   - APP_BACKGROUND_ASSET_PATH  URL of the app's background image (see assets.rs).
// It also expects a sibling `assets` module (see assets.rs) declared as `mod assets;`.

const APP_SCREEN_ID: &str = "epics"; /* This must match at least one of the screen id's in the .json */
const APP_ENTRY_PATH: &str = "/epics";
const APP_BACKGROUND_ASSET_PATH: &str = "/static/app_background.svg";


pub fn build_app_state(config: AppConfig, loopback_token: Option<String>) -> AppState {
    // HOW TO USE THIS TEMPLATE
    // Every protocol is wrapped in a `#[cfg(feature = "...")]` that matches a feature of the
    // `mycela` dependency in your Cargo.toml. Keep the `AppState` fields of the protocols your
    // app uses and delete the rest.
    //
    // `ChannelContext::new()` creates everything the protocols need internally (PVXS context,
    // Modbus pool, Modbus bridge, ASCII TCP client), so there is no per-protocol setup here.
    //
    //   Feature         AppState fields
    //   epics-pvxs      `pv_server`, `epics_start_hook`
    //   modbus          `modbus_task`, `modbus_start_hook`
    //   modbus-server   none
    //   ascii-tcp       `ascii_tcp_server_task`, `ascii_tcp_start_server_hook`
    //   ascii-serial    none (stateless, opens the port per request)
    let channel_ctx = mycela::channel::ChannelContext::new();

    let state = mycela::app::AppState {
        config: std::sync::Arc::new(config),
        channel_ctx,
        loopback_token,

        // EPICS: the running PVXS server. `None` = client-only; replace with
        // `Some(pvxs::Server::start_from_env()?)` to host PVs at startup, or leave it
        // `None` and let the protocol-control start endpoint start it.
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
    };
    // Start every widget monitor now, so they run with no browser connected and the
    // SSE streams reuse them instead of spawning duplicate pollers.
    // Must be called inside a Tokio runtime.
    mycela::app::start_shared_widget_monitors(&state);

    // Spawn any threads from the application's logic here.
    // e.g crate::logic::spawn_control_loop(&state);

    // Register protocol start hooks after `state` returns, e.g. in `main`:
    //     let mut state = build_app_state(config, None);
    //     state.modbus_start_hook = Some(...);

    state
}

pub fn build_routes(state: AppState) -> mycela::axum::Router {
    mycela::axum::Router::new()
        // App entry point `/`
        .route("/", get(render_app_screen))
        // App entry point with URL `APP_ENTRY_PATH`
        .route(APP_ENTRY_PATH, get(render_app_screen))
        // Any other screen of the config, reached through navigation links.
        .route("/screen/{screen_id}", get(mycela::app::render_screen))
        .route("/stream/screen/{screen_id}",get(mycela::app::stream_screen_widgets),)
        // Loaded by the page head. Every button, toggle, slider and select posts here. Without it you can't send any commands.
        .route("/api/widget/{widget_id}/set",post(mycela::app::write_widget),)
        // Downloads the retained time-series samples from the chart's CSV button.
        .route("/api/widget/{widget_id}/csv", get(mycela::app::export_widget_csv))
        // Start/stop/status endpoints used by `api` buttons and status badges in the .json.
        // Remove this line if your screens have none.
        .merge(state.protocol_control_routes())
        // Loaded by the page head. Enables HTMX functionality.
        .route(assets::HTMX_PATH, get(assets::serve_htmx))
        // Loaded by the page head. It includes mycela's default stylesheet.
        .route(assets::MYCELA_CSS_PATH, get(assets::serve_css))
        // Injected into the head by `render_app_screen`. APP's custom css layout overrides on top of style.css.
        // This needs to be added here so that when the custom css is called the browser knows about it.
        .route(assets::APP_CSS_PATH, get(assets::serve_app_css))
        // Loaded by the page head. It displays tooltips for the widgets.
        .route(assets::TOOLTIP_PATH, get(assets::serve_tooltip))
        // Loaded by the page head. It binds the widget writes.
        .route(assets::CLIENT_TRANSPORT_PATH, get(assets::serve_client_transport))
        // Everything else under `/static/`, such as the fonts referenced by mycela's stylesheet.
        .route("/static/{*path}", get(mycela::assets::serve_asset))
        .with_state(state)
}

/// Finds a widget by ID anywhere in the config, including inside `group` children.
pub fn find_widget(config: &AppConfig, id: &str) -> Option<WidgetConfig> {
    config
        .screens
        .iter()
        .flat_map(|s| mycela::widgets::collect_data_widgets(&s.widgets))
        .find(|w| w.id == id)
}

async fn render_app_screen(State(state): State<AppState>) -> Html<String> {
    let screen = state
        .config
        .screens
        .iter()
        .find(|s| s.id == APP_SCREEN_ID)
        .unwrap_or_else(|| panic!("screen '{}' missing from app_config.json", APP_SCREEN_ID));

    let page = mycela::widgets::render_screen_with_options(
        screen,
        true,
        None,
        state.loopback_token.as_deref(),
    )
    .into_string();

    // mycela already renders a complete document; only add App's extras to it.
    let head_extras = mycela::maud::html! {
        link rel="stylesheet" href=(assets::APP_CSS_PATH);
    }
    .into_string();
    let body_extras = mycela::maud::html! {
        div style="position: fixed; top: 10px; right: 10px; z-index: 9999;" {
            button onclick="window.toggleInfo()" style="padding: 8px 12px; background: var(--accent); color: white; border: none; border-radius: 4px; cursor: pointer; font-weight: 500;" {
                span id="info-lbl" { "Hide Info" }
            }
        }
    }
    .into_string();

    let page = page.replacen("</head>", &format!("{head_extras}</head>"), 1);
    let page = match page.find("<body").and_then(|i| page[i..].find('>').map(|j| i + j + 1)) {
        Some(end) => format!("{}{}{}", &page[..end], body_extras, &page[end..]),
        None => page,
    };

    Html(page)
}