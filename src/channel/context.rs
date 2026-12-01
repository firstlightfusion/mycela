use std::sync::Arc;
use tokio::sync::watch;
use dashmap::DashMap;
use crate::channel::value::ChannelValue;
use crate::metrics::RuntimeMetrics;

/// Timestamped scalar samples (oldest first) recorded by a `time_series` chart.
pub type TimeSamples = std::collections::VecDeque<(chrono::DateTime<chrono::Utc>, f64)>;

/// Holds all protocol-level handles needed to create channel streams.
/// Passed through `AppState` and into every SSE handler.
/// Add new protocol handles here when new protocols are introduced.
#[non_exhaustive]
pub struct ChannelContext {
    pub local_store: Arc<crate::local_channel::LocalStore>,
    #[cfg(feature = "epics-pvxs")]
    pub epics_ctx: Arc<std::sync::Mutex<pvxs::Context>>,
    #[cfg(feature = "modbus")]
    pub modbus_pool: Arc<crate::modbus::pool::ModbusPool>,
    #[cfg(feature = "modbus-server")]
    pub modbus_bridge: Arc<crate::modbus::bridge::ModbusBridgeContext>,
    /// Shared ASCII-TCP client; serialises requests per endpoint so widgets on one endpoint never overlap.
    #[cfg(feature = "ascii-tcp")]
    pub ascii_tcp_ctx: Arc<ascii_tcp::Context>,
    /// Per-widget enabled/disabled state bus. `true` = enabled (default for unmanaged widgets).
    pub widget_enabled: DashMap<String, watch::Sender<bool>>,
    /// Per-widget latest-value bus, for app-logic subscriptions.
    pub widget_value_bus: DashMap<String, watch::Sender<ChannelValue>>,
    /// Per-widget connection state bus. `false` = connected (default when unknown).
    pub widget_connected: DashMap<String, watch::Sender<bool>>,
    /// Process-wide rendered widget cache used to fan out one monitor to many clients.
    pub widget_html_bus: DashMap<String, watch::Sender<String>>,
    /// Per-widget visible time window (seconds, `0` = whole history) chosen at runtime for
    /// `time_series` charts. Absent until a user changes it; the widget config is the default.
    pub widget_time_window: DashMap<String, watch::Sender<Option<u64>>>,
    /// Per-widget sample history of `time_series` charts, kept here so it can be exported.
    pub widget_time_samples: DashMap<String, Arc<std::sync::Mutex<TimeSamples>>>,
    pub metrics: Arc<RuntimeMetrics>,
}

impl ChannelContext {
    /// Enable or disable a widget by ID.
    ///
    /// The change propagates to any running widget monitor via a watch channel,
    /// triggering an immediate re-render without waiting for the next data poll.
    pub fn set_widget_enabled(&self, widget_id: &str, enabled: bool) {
        match self.widget_enabled.get(widget_id) {
            Some(tx) => {
                tx.send_replace(enabled);
            }
            None => {
                let (tx, _rx) = watch::channel(enabled);
                self.widget_enabled.insert(widget_id.to_string(), tx);
            }
        }
    }

    /// Subscribe to the enabled state of a widget. Returns `true` (enabled) by default
    /// when no explicit state has been set yet, so unmanaged widgets are active once connected.
    pub fn subscribe_widget_enabled(&self, widget_id: &str) -> watch::Receiver<bool> {
        self.widget_enabled
            .entry(widget_id.to_string())
            .or_insert_with(|| watch::channel(true).0)
            .subscribe()
    }

    /// Set the visible time window of a `time_series` chart (`0` = whole history).
    /// Running monitors re-render immediately.
    pub fn set_widget_time_window(&self, widget_id: &str, secs: u64) {
        match self.widget_time_window.get(widget_id) {
            Some(tx) => {
                tx.send_replace(Some(secs));
            }
            None => {
                let (tx, _rx) = watch::channel(Some(secs));
                self.widget_time_window.insert(widget_id.to_string(), tx);
            }
        }
    }

    /// Subscribe to runtime time-window overrides for a chart. The value is `None` until
    /// the window has been changed, in which case the widget config applies.
    pub fn subscribe_widget_time_window(&self, widget_id: &str) -> watch::Receiver<Option<u64>> {
        self.widget_time_window
            .entry(widget_id.to_string())
            .or_insert_with(|| watch::channel(None).0)
            .subscribe()
    }

    /// Sample history for a `time_series` chart, created empty on first use.
    pub fn widget_time_samples(&self, widget_id: &str) -> Arc<std::sync::Mutex<TimeSamples>> {
        self.widget_time_samples
            .entry(widget_id.to_string())
            .or_default()
            .clone()
    }

    /// Publish the latest channel value for a widget onto the value bus.
    /// Widget monitors call this so app logic can react to value changes.
    pub fn publish_widget_value(&self, widget_id: &str, cv: ChannelValue) {
        match self.widget_value_bus.get(widget_id) {
            Some(tx) => {
                tx.send_replace(cv);
            }
            None => {
                let (tx, _rx) = watch::channel(cv);
                self.widget_value_bus.insert(widget_id.to_string(), tx);
            }
        }
    }

    /// Subscribe to the latest channel value stream for a widget, will trigger updates even if the value hasn't changed.
    ///
    /// Useful for app-level logic that reacts to live data (e.g. enable/disable controls based on sensor readings).
    ///
    /// Note: uses a send_replace watch receiver, so every successful poll can trigger a change/update to the subscriber,
    /// even if the value hasn't changed. This is useful for widgets that want to know when a poll has completed,
    /// even if the value hasn't changed.
    pub fn subscribe_widget_value_updates(&self, widget_id: &str) -> watch::Receiver<ChannelValue> {
        self.widget_value_bus
            .entry(widget_id.to_string())
            .or_insert_with(|| watch::channel(ChannelValue::default()).0)
            .subscribe()
    }

    /// Publish the current connection state for a widget.
    pub fn set_widget_connected(&self, widget_id: &str, connected: bool) {
        match self.widget_connected.get(widget_id) {
            Some(tx) => {
                tx.send_replace(connected);
            }
            None => {
                let (tx, _rx) = watch::channel(connected);
                self.widget_connected.insert(widget_id.to_string(), tx);
            }
        }
    }

    /// Returns the latest known connection state for a widget.
    ///
    /// Defaults to `true` when no monitor has published state yet to avoid
    /// rejecting writes in startup/test paths where monitors are not running.
    pub fn is_widget_connected(&self, widget_id: &str) -> bool {
        self.widget_connected
            .get(widget_id)
            .map(|tx| *tx.borrow())
            .unwrap_or(true)
    }

    /// Subscribe to the latest known connection state for a widget, will trigger updates even if the state hasn't changed.
    ///
    /// Note: uses a send_replace watch receiver, so every successful poll can trigger a change/update to the subscriber,
    /// even if the connection state hasn't changed. This is useful for widgets that want to know
    /// when a poll has completed, even if the connection state hasn't changed.
    ///
    /// Defaults to `true` when no monitor has published state yet to preserve
    /// existing startup behavior for unmanaged widgets.
    ///
    /// TODO: considering changing default to `false` once all widgets are managed by a monitor.
    pub fn subscribe_widget_connection_updates(&self, widget_id: &str) -> watch::Receiver<bool> {
        self.widget_connected
            .entry(widget_id.to_string())
            .or_insert_with(|| watch::channel(true).0)
            .subscribe()
    }

    /// Returns a receiver and whether this caller must start the shared monitor.
    pub fn subscribe_widget_html(&self, widget_id: &str) -> (watch::Receiver<String>, bool) {
        use dashmap::mapref::entry::Entry;

        match self.widget_html_bus.entry(widget_id.to_string()) {
            Entry::Occupied(entry) => (entry.get().subscribe(), false),
            Entry::Vacant(entry) => {
                let (tx, rx) = watch::channel(String::new());
                entry.insert(tx);
                (rx, true)
            }
        }
    }

    pub fn publish_widget_html(&self, widget_id: &str, html: String) {
        if let Some(tx) = self.widget_html_bus.get(widget_id) {
            tx.send_replace(html);
        }
    }

    /// Creates a context with every enabled protocol set up from its defaults
    /// (PVXS context from the environment, a fresh Modbus pool, ...), so the same
    /// call works for any combination of protocol features.
    ///
    /// # Panics
    /// Panics if the `epics-pvxs` feature is enabled and the PVXS context cannot be created.
    pub fn new() -> Arc<Self> {
        Self::with_handles(
            #[cfg(feature = "epics-pvxs")]
            Arc::new(std::sync::Mutex::new(
                pvxs::Context::from_env().expect("PVXS context"),
            )),
            #[cfg(feature = "modbus")]
            crate::modbus::pool::ModbusPool::new(),
        )
    }

    /// Creates a context from caller-provided protocol handles, for tests or apps that
    /// share an existing EPICS context or Modbus pool. The arguments present depend on
    /// which of the `epics-pvxs` and `modbus` features are enabled.
    pub fn with_handles(
        #[cfg(feature = "epics-pvxs")] epics_ctx: Arc<std::sync::Mutex<pvxs::Context>>,
        #[cfg(feature = "modbus")] modbus_pool: Arc<crate::modbus::pool::ModbusPool>,
    ) -> Arc<Self> {
        #[cfg(feature = "modbus")]
        let metrics = modbus_pool.metrics();
        #[cfg(not(feature = "modbus"))]
        let metrics = Arc::new(RuntimeMetrics::default());
        Arc::new(Self {
            local_store: crate::local_channel::LocalStore::new(),
            #[cfg(feature = "epics-pvxs")]
            epics_ctx,
            #[cfg(feature = "modbus")]
            modbus_pool,
            #[cfg(feature = "modbus-server")]
            modbus_bridge: crate::modbus::bridge::ModbusBridgeContext::new(),
            #[cfg(feature = "ascii-tcp")]
            ascii_tcp_ctx: Arc::new(ascii_tcp::Context::default()),
            widget_enabled: DashMap::new(),
            widget_value_bus: DashMap::new(),
            widget_connected: DashMap::new(),
            widget_html_bus: DashMap::new(),
            widget_time_window: DashMap::new(),
            widget_time_samples: DashMap::new(),
            metrics,
        })
    }
}
