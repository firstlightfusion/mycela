//! Demo protocol simulators shared by `demo_web` and `demo_desktop`.
//!
//! This is the app-specific part of the demos: it supplies the start hooks that
//! `mycela` calls when a protocol is started (from the Start buttons or at launch)
//! and starts every simulator once at launch.

pub mod ascii_tcp_simulator;
pub mod epics_simulator;
pub mod modbus_simulator;

use std::sync::Arc;

use mycela::app::AppState;
use mycela::protocol_control::{self, ProtocolControlError};

const MODBUS_PORT: u16 = 5020;
const ASCII_TCP_PORT: u16 = 4000;

/// Registers the simulator start hooks on an `AppState` built by the adaptor.
pub fn install(state: &mut AppState) {
    state.epics_start_hook = Some(Arc::new(|state, server| {
        let widgets: Vec<_> = state
            .config
            .screens
            .iter()
            .flat_map(|screen| mycela::widgets::collect_data_widgets(&screen.widgets))
            .collect();
        epics_simulator::start_demo_simulator(server.handle(), &widgets);
        Ok(())
    }));
    state.modbus_start_hook = Some(Arc::new(|_state| {
        let (sim_h, listener_h) = modbus_simulator::start_modbus_simulator(MODBUS_PORT);
        tracing::info!("Modbus TCP demo simulator started on port {}", MODBUS_PORT);
        Ok(vec![sim_h, listener_h])
    }));
    state.ascii_tcp_start_server_hook = Some(Arc::new(|_state| {
        tracing::info!("ASCII TCP demo simulator started on port {}", ASCII_TCP_PORT);
        Ok(ascii_tcp_simulator::start_ascii_tcp_simulator(ASCII_TCP_PORT))
    }));
}

/// Starts the EPICS server, Modbus and ASCII TCP simulators through the same
/// protocol-control calls the Start buttons use. Must run inside a Tokio runtime.
pub async fn start_all(state: &AppState) {
    report("EPICS", protocol_control::start_epics_runtime(state).await);
    report("Modbus", protocol_control::start_modbus_runtime(state));
    report("ASCII TCP", protocol_control::start_ascii_tcp_runtime(state));
}

fn report(protocol: &str, result: Result<(), ProtocolControlError>) {
    match result {
        Ok(()) | Err(ProtocolControlError::AlreadyRunning(_)) => {}
        Err(error) => tracing::error!("Failed to start {} runtime: {}", protocol, error),
    }
}
