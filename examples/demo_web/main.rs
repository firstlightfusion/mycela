// Demo web app. All of the app's web wiring comes from the templates in `docs/templates`,
// compiled here unchanged; only the protocol simulators are specific to this demo.
#[allow(dead_code)]
#[path = "../../docs/templates/assets.rs"]
mod assets;
#[allow(dead_code)]
#[path = "../../docs/templates/web_adaptor.rs"]
mod web_adaptor;
#[path = "../simulators/mod.rs"]
mod simulators;

use mycela::config::AppConfig;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let _log_guard = mycela::logging::init_logging(Some(std::path::Path::new("logs")));
    tracing::info!("Starting Mycela Demo Web");

    let config = AppConfig::load(
        concat!(env!("CARGO_MANIFEST_DIR"), "/examples/demo_app.json"),
    ).expect("Failed to load demo_app.json");

    let server = mycela::pvxs::Server::start_from_env()?;
    for screen in &config.screens {
        mycela::server_setup::setup_server_pvs(&server, &screen.widgets)?;
    }
    let mut state = web_adaptor::build_app_state(config, None);
    simulators::install(&mut state);
    (state.epics_start_hook.as_ref().unwrap())(&state, &server)?;
    mycela::protocol_control::set_epics_server(&state, server);
    simulators::start_all(&state).await;

    let app = web_adaptor::build_routes(state);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:3000").await?;
    tracing::info!("Server running at http://127.0.0.1:3000");
    mycela::axum::serve(listener, app).await?;
    Ok(())
}
