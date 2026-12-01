// Demo desktop app. All of the app's desktop wiring comes from the templates in
// `docs/templates`, compiled here unchanged; only the protocol simulators are specific to
// this demo.
#[allow(dead_code)]
#[path = "../../docs/templates/desktop_adaptor.rs"]
mod desktop_adaptor;
#[path = "../simulators/mod.rs"]
mod simulators;

use std::sync::Arc;

use mycela::config::AppConfig;
use mycela::desktop::run_desktop;

fn main() {
    let _log_guard = mycela::logging::init_logging(Some(std::path::Path::new("logs")));
    tracing::info!("Starting Mycela Desktop");

    let config: AppConfig = mycela::serde_json::from_str(
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/demo_app.json")),
    )
    .expect("embedded demo_app.json is invalid");

    let mut hooks = desktop_adaptor::build_hooks();

    // Register the simulator start hooks on the state the adaptor builds...
    let build_app_state = hooks.build_app_state.clone();
    hooks.build_app_state = Arc::new(move |config, loopback_token| {
        let mut state = build_app_state(config, loopback_token);
        simulators::install(&mut state);
        state
    });
    // ...and start the simulators once the state exists, inside the Tokio runtime.
    hooks.app_logic = Some(Arc::new(|state| {
        tokio::spawn(async move { simulators::start_all(&state).await });
    }));

    run_desktop(config, hooks);
}
