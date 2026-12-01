mod test_transport_parity {
    use std::sync::{Arc, Mutex};

    use mycela::app::{modbus_status, server_status, write_widget_markup, AppState};
    use mycela::axum::extract::State;
    use mycela::axum::http::StatusCode;
    use mycela::channel::ChannelContext;
    use mycela::config::{AppConfig, ScreenConfig, WidgetConfig, WidgetType};
    use mycela::ipc::{IpcCommand, IpcMessageKind, IpcRequest};
    use mycela::ipc_dispatch::dispatch_request;

    fn make_app_state_with_widget(widget: WidgetConfig) -> AppState {
        let config = Arc::new(AppConfig {
            title: "transport parity".to_string(),
            home_screen: Some("s1".to_string()),
            startup: Default::default(),
            screens: vec![ScreenConfig {
                id: "s1".to_string(),
                title: "Screen 1".to_string(),
                description: "test".to_string(),
                actions: None,
                widgets: vec![widget],
            }],
        });

        let channel_ctx = ChannelContext::new();

        AppState {
            #[cfg(feature = "epics-pvxs")]
            pv_server: Arc::new(Mutex::new(None)),
            config,
            channel_ctx,
            #[cfg(feature = "modbus")]
            modbus_task: Arc::new(Mutex::new(None)),
            #[cfg(feature = "epics-pvxs")]
            epics_start_hook: None,
            #[cfg(feature = "modbus")]
            modbus_start_hook: None,
            #[cfg(feature = "ascii-tcp")]
            ascii_tcp_server_task: Arc::new(Mutex::new(None)),
            #[cfg(feature = "ascii-tcp")]
            ascii_tcp_start_server_hook: None,
            loopback_token: None,
        }
    }

    fn make_request(cmd: IpcCommand, payload: serde_json::Value) -> IpcRequest {
        IpcRequest {
            v: 1,
            kind: IpcMessageKind::Request,
            id: "req-1".to_string(),
            cmd,
            token: None,
            payload,
            ts: 0,
        }
    }

    #[tokio::test]
    async fn test_widget_write_parity_http_and_ipc() {
        let widget = WidgetConfig {
            id: "w1".to_string(),
            widget_type: WidgetType::TextEntry,
            label: "Widget 1".to_string(),
            ..Default::default()
        };
        let state = make_app_state_with_widget(widget);

        let (status, markup) = write_widget_markup(&state, "w1", "42".to_string()).await;
        assert_eq!(status, StatusCode::OK);
        let http_html = markup.into_string();

        let request = make_request(
            IpcCommand::AppWidgetWrite,
            serde_json::json!({
                "widget_id": "w1",
                "value": "42"
            }),
        );
        let ipc_response = dispatch_request(&state, request, None).await;

        assert!(ipc_response.ok);
        let ipc_html = ipc_response.result.expect("ipc result present")["html"]
            .as_str()
            .expect("ipc html string")
            .to_string();

        assert_eq!(ipc_html, http_html);
    }

    #[tokio::test]
    async fn test_time_series_csv_export_parity_http_and_ipc() {
        use chrono::TimeZone;
        use mycela::app::widget_csv_export;

        let widget = WidgetConfig {
            id: "ts1".to_string(),
            widget_type: WidgetType::Chart,
            label: "Temperature".to_string(),
            chart_type: Some("time_series".to_string()),
            ..Default::default()
        };
        let state = make_app_state_with_widget(widget);
        let t0 = chrono::Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        {
            let samples = state.channel_ctx.widget_time_samples("ts1");
            let mut samples = samples.lock().unwrap();
            samples.push_back((t0, 1.5));
            samples.push_back((t0 + chrono::Duration::seconds(1), 2.5));
        }

        let (http_name, http_csv) = widget_csv_export(&state, "ts1").expect("export available");
        assert_eq!(http_name, "ts1.csv");
        assert_eq!(
            http_csv,
            "timestamp_utc,Temperature\n2026-01-01T00:00:00.000Z,1.5\n2026-01-01T00:00:01.000Z,2.5\n"
        );

        let ipc = dispatch_request(
            &state,
            make_request(IpcCommand::AppWidgetExport, serde_json::json!({ "widget_id": "ts1" })),
            None,
        )
        .await;
        assert!(ipc.ok);
        let result = ipc.result.expect("ipc result present");
        assert_eq!(result["filename"], http_name);
        assert_eq!(result["content"], http_csv);

        // Unknown widgets are not exportable over either transport.
        assert!(widget_csv_export(&state, "missing").is_none());
        let ipc = dispatch_request(
            &state,
            make_request(IpcCommand::AppWidgetExport, serde_json::json!({ "widget_id": "missing" })),
            None,
        )
        .await;
        assert!(!ipc.ok);
    }

    #[tokio::test]
    async fn test_csv_route_serves_attachment_over_http() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let widget = WidgetConfig {
            id: "ts1".to_string(),
            widget_type: WidgetType::Chart,
            label: "Temperature".to_string(),
            chart_type: Some("time_series".to_string()),
            ..Default::default()
        };
        let state = make_app_state_with_widget(widget);
        state
            .channel_ctx
            .widget_time_samples("ts1")
            .lock()
            .unwrap()
            .push_back((chrono::Utc::now(), 4.0));

        let app = state.screen_routes().with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { mycela::axum::serve(listener, app).await.unwrap() });

        let fetch = |path: &'static str| async move {
            let mut connection = tokio::net::TcpStream::connect(address).await.unwrap();
            connection
                .write_all(
                    format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                        .as_bytes(),
                )
                .await
                .unwrap();
            let mut response = Vec::new();
            connection.read_to_end(&mut response).await.unwrap();
            String::from_utf8(response).unwrap()
        };

        let ok = fetch("/api/widget/ts1/csv").await;
        let lower = ok.to_ascii_lowercase();
        assert!(ok.starts_with("HTTP/1.1 200"), "{ok}");
        assert!(lower.contains("content-type: text/csv"), "{ok}");
        assert!(lower.contains("content-disposition: attachment; filename=\"ts1.csv\""), "{ok}");
        assert!(ok.contains("timestamp_utc,Temperature\n"), "{ok}");

        let missing = fetch("/api/widget/nope/csv").await;
        assert!(missing.starts_with("HTTP/1.1 404"), "{missing}");
        server.abort();
    }

    #[tokio::test]
    async fn test_non_time_series_chart_is_not_exportable() {
        let widget = WidgetConfig {
            id: "plain".to_string(),
            widget_type: WidgetType::Chart,
            label: "Plain".to_string(),
            ..Default::default()
        };
        let state = make_app_state_with_widget(widget);
        assert!(mycela::app::widget_csv_export(&state, "plain").is_none());
    }

    #[tokio::test]
    async fn shared_widget_html_subscription_has_one_owner() {
        let widget = WidgetConfig {
            id: "w1".to_string(),
            widget_type: WidgetType::TextUpdate,
            label: "Widget 1".to_string(),
            ..Default::default()
        };
        let state = make_app_state_with_widget(widget);

        let (mut first_rx, first_is_owner) = state.channel_ctx.subscribe_widget_html("w1");
        let (second_rx, second_is_owner) = state.channel_ctx.subscribe_widget_html("w1");
        assert!(first_is_owner);
        assert!(!second_is_owner);

        state.channel_ctx.publish_widget_html("w1", "updated".to_string());
        first_rx.changed().await.unwrap();
        assert_eq!(first_rx.borrow().as_str(), "updated");
        assert_eq!(second_rx.borrow().as_str(), "updated");
    }

    #[tokio::test]
    async fn test_widget_write_rejected_when_widget_disabled() {
        let widget = WidgetConfig {
            id: "w1".to_string(),
            widget_type: WidgetType::Button,
            label: "Widget 1".to_string(),
            ..Default::default()
        };
        let state = make_app_state_with_widget(widget);
        state.set_widget_enabled("w1", false);

        let (status, markup) = write_widget_markup(&state, "w1", "1".to_string()).await;
        let html = markup.into_string();

        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(html.contains("Widget is disabled"), "got: {html}");
    }

    #[tokio::test]
    async fn test_widget_write_rejected_when_widget_disconnected() {
        let widget = WidgetConfig {
            id: "w1".to_string(),
            widget_type: WidgetType::Button,
            label: "Widget 1".to_string(),
            ..Default::default()
        };
        let state = make_app_state_with_widget(widget);
        state.channel_ctx.set_widget_connected("w1", false);

        let (status, markup) = write_widget_markup(&state, "w1", "1".to_string()).await;
        let html = markup.into_string();

        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(html.contains("Widget is disconnected"), "got: {html}");
    }

    #[tokio::test]
    async fn test_epics_status_parity_http_and_ipc_when_stopped() {
        let widget = WidgetConfig {
            id: "w1".to_string(),
            widget_type: WidgetType::TextUpdate,
            label: "Widget 1".to_string(),
            ..Default::default()
        };
        let state = make_app_state_with_widget(widget);

        let http = server_status(State(state.clone())).await.0;

        let request = make_request(IpcCommand::EpicsServerStatusGet, serde_json::json!({}));
        let ipc = dispatch_request(&state, request, None).await;

        assert!(http.contains("EPICS Server Stopped"));
        assert!(ipc.ok);
        assert_eq!(ipc.result.expect("ipc result present")["running"], false);
    }

    #[tokio::test]
    async fn test_modbus_status_parity_http_and_ipc_when_stopped() {
        let widget = WidgetConfig {
            id: "w1".to_string(),
            widget_type: WidgetType::TextUpdate,
            label: "Widget 1".to_string(),
            ..Default::default()
        };
        let state = make_app_state_with_widget(widget);

        let http = modbus_status(State(state.clone())).await.0;

        let request = make_request(IpcCommand::ModbusSimStatusGet, serde_json::json!({}));
        let ipc = dispatch_request(&state, request, None).await;

        assert!(http.contains("Modbus TCP Stopped"));
        assert!(ipc.ok);
        assert_eq!(ipc.result.expect("ipc result present")["running"], false);
    }
}
