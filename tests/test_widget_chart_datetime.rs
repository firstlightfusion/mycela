mod test_widget_chart_datetime {
    use chrono::{Duration, TimeZone, Utc};
    use mycela::channel::ChannelContext;
    use mycela::config::{LocalConfig, ProtocolConfig, WidgetConfig, WidgetType};
    use mycela::widgets::chart_datetime::{
        csv_filename, label_format_for_span, render_time_chart, samples_to_csv,
    };
    use mycela::widgets::{self, render_chart};
    use std::sync::Arc;

    fn time_series_widget(window: Option<u64>) -> WidgetConfig {
        WidgetConfig {
            id: "ts".to_string(),
            widget_type: WidgetType::Chart,
            label: "Temp".to_string(),
            data_type: Some("double".to_string()),
            chart_type: Some("time_series".to_string()),
            time_window_secs: window,
            protocol: Some(ProtocolConfig::Local(LocalConfig {
                channel: "app:ts".to_string(),
                initial_value: Some("1.5".to_string()),
            })),
            ..Default::default()
        }
    }

    fn channel_ctx() -> Arc<ChannelContext> {
        ChannelContext::new()
    }

    #[test]
    fn test_shell_has_window_selector_outside_swapped_area() {
        let html = render_chart(&time_series_widget(Some(60))).into_string();
        let select_pos = html.find("chart-window-select").expect("selector missing");
        let swap_pos = html.find("hx-sse").expect("sse region missing");
        assert!(select_pos < swap_pos, "selector must precede the swapped region: {html}");
        assert!(html.contains("hx-post=\"/api/widget/ts/set\""), "got: {html}");
        for label in ["Last 60 s", "Last 5 min", "Last 15 min", "Last 30 min", "Last 1 hour", "Last 6 hours", "Last 12 hours"] {
            assert!(html.contains(label), "missing '{label}' in {html}");
        }
        assert!(html.contains("<option value=\"60\" selected>"), "got: {html}");
    }

    #[test]
    fn test_samples_to_csv_formats_rows_and_escapes_header() {
        let t0 = Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap();
        let samples = [(t0, 20.5), (t0 + Duration::milliseconds(1500), -3.0)];
        assert_eq!(
            samples_to_csv(&samples, "Temp, \"C\""),
            "timestamp_utc,\"Temp, \"\"C\"\"\"\n2026-01-02T03:04:05.000Z,20.5\n2026-01-02T03:04:06.500Z,-3\n"
        );
        assert_eq!(samples_to_csv(&[], "v"), "timestamp_utc,v\n");
    }

    #[test]
    fn test_csv_filename_is_header_safe() {
        let mut w = time_series_widget(None);
        w.id = "epics chart/\"x\"\r\n".to_string();
        assert_eq!(csv_filename(&w), "epics_chart__x___.csv");
    }

    #[test]
    fn test_shell_has_csv_download_link() {
        let html = render_chart(&time_series_widget(None)).into_string();
        assert!(html.contains("href=\"/api/widget/ts/csv\""), "got: {html}");
        assert!(html.contains("download=\"ts.csv\""), "got: {html}");
        assert!(html.contains("data-csv-widget=\"ts\""), "got: {html}");
    }

    #[test]
    fn test_other_chart_types_have_no_selector() {
        let mut w = time_series_widget(None);
        w.chart_type = Some("line".to_string());
        assert!(!render_chart(&w).into_string().contains("chart-window-select"));
        assert!(!render_chart(&w).into_string().contains("chart-current-value"));
    }

    #[test]
    fn test_current_value_placeholder_is_above_the_chart() {
        let html = render_chart(&time_series_widget(None)).into_string();
        let readout = html.find("chart-current-value").expect("current value missing");
        let plot = html.find("chart-placeholder").expect("chart missing");
        assert!(readout < plot);
        assert!(html.contains("text-update alarm-disconnected"));
        assert!(html.contains("value=\"--\" readonly"));
    }

    #[tokio::test]
    async fn test_writing_a_window_rerenders_the_chart_and_rejects_invalid_values() {
        let ctx = channel_ctx();
        let widget = time_series_widget(None);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        tokio::spawn(widgets::run_widget_monitor_html_async(widget.clone(), ctx.clone(), tx));

        async fn next(rx: &mut tokio::sync::mpsc::UnboundedReceiver<String>) -> String {
            tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
                .await
                .expect("timed out waiting for chart html")
                .expect("monitor ended")
        }

        let first = next(&mut rx).await;
        assert!(first.contains("data-window-secs=\"0\""), "got: {first}");
        assert!(first.contains("<svg"), "got: {first}");
        assert!(first.contains("value=\"1.50\" readonly"), "got: {first}");
        assert!(first.find("chart-current-value").unwrap() < first.find("<svg").unwrap());

        ctx.local_store.publish("app:ts", mycela::channel::ChannelValue {
            raw_value: 2.75,
            value_str: "2.75".to_string(),
            units: "K".to_string(),
            alarm_severity: 2,
            ..Default::default()
        });
        let latest = next(&mut rx).await;
        assert!(latest.contains("value=\"2.75\" readonly"), "got: {latest}");
        assert!(latest.contains("class=\"units-overlay\">K</span>"), "got: {latest}");
        assert!(latest.contains("text-update alarm-major"), "got: {latest}");
        assert_eq!(ctx.widget_time_samples("ts").lock().unwrap().len(), 2);

        let ok = widgets::write_channel(widget.clone(), "300".to_string(), ctx.clone()).await;
        assert!(ok.into_string().contains("write-ok"));
        let updated = loop {
            let html = next(&mut rx).await;
            if html.contains("data-window-secs=\"300\"") {
                break html;
            }
        };
        assert!(updated.contains("<svg"));
        assert!(updated.contains("value=\"2.75\" readonly"), "got: {updated}");
        assert_eq!(ctx.widget_time_samples("ts").lock().unwrap().len(), 2);

        for bad in ["42", "abc", "-5"] {
            let err = widgets::write_channel(widget.clone(), bad.to_string(), ctx.clone()).await;
            assert!(err.into_string().contains("write-err"), "value '{bad}' should be rejected");
        }
        assert_eq!(*ctx.subscribe_widget_time_window("ts").borrow(), Some(300));
    }

    #[test]
    fn test_label_format_follows_span() {
        assert_eq!(label_format_for_span(Duration::seconds(5)), "%H:%M:%S%.3f");
        assert_eq!(label_format_for_span(Duration::seconds(60)), "%H:%M:%S");
        assert_eq!(label_format_for_span(Duration::hours(3)), "%H:%M");
        assert_eq!(label_format_for_span(Duration::days(10)), "%m-%d %H:%M");
        assert_eq!(label_format_for_span(Duration::days(90)), "%Y-%m-%d");
    }

    #[tokio::test]
    async fn test_y_axis_matches_metadata_and_live_channel_precision() {
        fn assert_axis_precision(html: &str, precision: usize) {
            let svg = html.split_once("<svg").expect("SVG missing").1
                .split_once("</svg>").expect("SVG not closed").0;
            let labels: Vec<_> = svg.split("<text")
                .skip(1)
                .filter_map(|text| text.split_once('>')?.1.split_once("</text>").map(|(label, _)| label.trim()))
                .filter(|label| label.parse::<f64>().is_ok())
                .collect();
            assert!(!labels.is_empty(), "numeric Y-axis labels missing");
            for label in labels {
                let decimals = label.split_once('.').map_or(0, |(_, fraction)| fraction.len());
                assert_eq!(decimals, precision, "incorrect Y-axis label: {label}");
            }
        }

        for precision in [0, 2, 3] {
            let ctx = channel_ctx();
            let mut widget = time_series_widget(None);
            widget.metadata = Some(mycela::config::PvMetadata {
                display: Some(mycela::config::DisplayMetadata {
                    limit_low: 0.0,
                    limit_high: 500.0,
                    description: String::new(),
                    precision,
                    units: "K".to_string(),
                }),
                control: None,
                alarm: None,
            });
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let monitor = tokio::spawn(widgets::run_widget_monitor_html_async(widget, ctx.clone(), tx));
            let first = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
                .await.expect("chart timed out").expect("monitor ended");
            assert_axis_precision(&first, precision as usize);

            ctx.local_store.publish("app:ts", mycela::channel::ChannelValue {
                raw_value: 2.75,
                value_str: "2.8".to_string(),
                precision: 1,
                alarm_severity: 0,
                ..Default::default()
            });
            let updated = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
                .await.expect("updated chart timed out").expect("monitor ended");
            monitor.abort();
            assert_axis_precision(&updated, 1);
        }
    }

    #[test]
    fn test_no_samples_renders_nothing() {
        let now = Utc::now();
        assert!(render_time_chart(&[], None, now, "", "").is_empty());
    }

    #[test]
    fn test_single_sample_and_hours_of_history_render_svg() {
        let t0 = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let one = [(t0, 20.0)];
        assert!(render_time_chart(&one, None, t0, "Time", "Temp").contains("<svg"));

        let long: Vec<_> = (0..20_000)
            .map(|i| (t0 + Duration::seconds(i), 20.0 + (i as f64 / 100.0).sin()))
            .collect();
        let now = t0 + Duration::seconds(20_000);
        let svg = render_time_chart(&long, Some(Duration::hours(6)), now, "", "");
        assert!(svg.contains("<svg"));
        assert!(svg.contains("polyline"), "expected a plotted series");
    }

    #[test]
    fn test_window_with_no_visible_samples_still_draws_axes() {
        let t0 = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let samples = [(t0, 1.0), (t0 + Duration::seconds(1), 2.0)];
        let svg = render_time_chart(&samples, Some(Duration::seconds(60)), t0 + Duration::hours(1), "", "");
        assert!(svg.contains("<svg"));
    }
}
