use crate::channel::{ChannelContext, ChannelEvent, ChannelValue};
use crate::config::WidgetConfig;
use futures::StreamExt;
use maud::{html, Markup};
use std::sync::Arc;

pub struct Gauge {
    config: WidgetConfig,
}

impl Gauge {
    pub fn new(config: WidgetConfig) -> Self {
        Self { config }
    }

    pub fn into_sse_stream(
        self,
        ctx: Arc<ChannelContext>,
    ) -> impl tokio_stream::Stream<Item = Result<axum::response::sse::Event, std::convert::Infallible>>
           + Send
           + 'static {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let config = Arc::new(self.config);

        tokio::spawn(Self::run_monitor_async(config.clone(), ctx, tx));

        async_stream::stream! {
            yield Ok(axum::response::sse::Event::default().data(
                render_inner_disconnected(&config).into_string()
            ));
            let mut rx = rx;
            while let Some(html) = rx.recv().await {
                yield Ok(axum::response::sse::Event::default().data(html));
            }
        }
    }

    pub(crate) async fn run_monitor_async(
        config: Arc<WidgetConfig>,
        ctx: Arc<ChannelContext>,
        tx: tokio::sync::mpsc::UnboundedSender<String>,
    ) {
        let ctx_clone = ctx.clone();
        let widget_id = config.id.clone();
        let ctx_publish = ctx_clone.clone();
        let widget_id_publish = widget_id.clone();
        let mut stream = crate::channel::channel_stream(config.clone(), ctx)
            .inspect(move |e| {
                if let ChannelEvent::Value(cv) = e {
                    ctx_publish.publish_widget_value(&widget_id_publish, cv.clone());
                }
            });
        let mut last_value: Option<ChannelValue> = None;
        while let Some(event) = stream.next().await {
            let html = match event {
                ChannelEvent::Value(cv) => {
                    last_value = Some(cv.clone());
                    render_inner_connected(&config, &cv).into_string()
                }
                ChannelEvent::Disconnected(_) | ChannelEvent::Error(_) => {
                    render_inner_disconnected_with_last(&config, last_value.as_ref()).into_string()
                }
                ChannelEvent::Connected => continue,
            };
            if tx.send(html).is_err() {
                ctx_clone.set_widget_connected(&widget_id, false);
                break;
            }
        }
    }
}

pub fn render_inner_connected(config: &WidgetConfig, cv: &ChannelValue) -> Markup {
    let alarm_class = super::alarm_severity_class(cv.alarm_severity);
    let icon: Option<&str> = match cv.alarm_severity {
        1 => Some(super::MINOR_ALARM_SVG),
        2 => Some(super::MAJOR_ALARM_SVG),
        3 => Some(super::INVALID_SVG),
        _ => None,
    };
    let display_value = if cv.value_str.is_empty() {
        format_gauge_value(cv.raw_value, cv.precision)
    } else {
        cv.value_str.clone()
    };
    let (min, max) = gauge_range(cv.display_low, cv.display_high);
    let percentage = ((cv.raw_value - min) / (max - min) * 100.0).clamp(0.0, 100.0);
    let range = max - min;
    let to_pct = |v: f64| ((v - min) / range * 100.0).clamp(0.0, 100.0);
    let low_alarm = if cv.low_alarm_limit != f64::MIN {
        Some((cv.low_alarm_limit, to_pct(cv.low_alarm_limit)))
    } else {
        None
    };
    let low_warn = if cv.low_warn_limit != f64::MIN {
        Some((cv.low_warn_limit, to_pct(cv.low_warn_limit)))
    } else {
        None
    };
    let high_warn = if cv.high_warn_limit != f64::MAX {
        Some((cv.high_warn_limit, to_pct(cv.high_warn_limit)))
    } else {
        None
    };
    let high_alarm = if cv.high_alarm_limit != f64::MAX {
        Some((cv.high_alarm_limit, to_pct(cv.high_alarm_limit)))
    } else {
        None
    };
    let tooltip = super::tooltips::build_tooltip(config, cv);
    render_gauge_html(
        config,
        &display_value,
        &cv.units,
        min,
        max,
        percentage,
        &format!("gauge {}", alarm_class),
        icon,
        low_alarm,
        low_warn,
        high_warn,
        high_alarm,
        &tooltip,
    )
}

pub fn render_inner_disconnected(config: &WidgetConfig) -> Markup {
    render_inner_disconnected_with_last(config, None)
}

pub fn render_inner_disconnected_with_last(config: &WidgetConfig, last_value: Option<&ChannelValue>) -> Markup {
    if let Some(cv) = last_value {
        let display_value = if cv.value_str.is_empty() {
            format_gauge_value(cv.raw_value, cv.precision)
        } else {
            cv.value_str.clone()
        };
        let (min, max) = gauge_range(cv.display_low, cv.display_high);
        let percentage = ((cv.raw_value - min) / (max - min) * 100.0).clamp(0.0, 100.0);
        let range = max - min;
        let to_pct = |v: f64| ((v - min) / range * 100.0).clamp(0.0, 100.0);
        let low_alarm = if cv.low_alarm_limit != f64::MIN {
            Some((cv.low_alarm_limit, to_pct(cv.low_alarm_limit)))
        } else {
            None
        };
        let low_warn = if cv.low_warn_limit != f64::MIN {
            Some((cv.low_warn_limit, to_pct(cv.low_warn_limit)))
        } else {
            None
        };
        let high_warn = if cv.high_warn_limit != f64::MAX {
            Some((cv.high_warn_limit, to_pct(cv.high_warn_limit)))
        } else {
            None
        };
        let high_alarm = if cv.high_alarm_limit != f64::MAX {
            Some((cv.high_alarm_limit, to_pct(cv.high_alarm_limit)))
        } else {
            None
        };

        return render_gauge_html(
            config,
            &display_value,
            &cv.units,
            min,
            max,
            percentage,
            "gauge alarm-disconnected",
            Some(super::OFFLINE_SVG),
            low_alarm,
            low_warn,
            high_warn,
            high_alarm,
            "",
        );
    }

    // Never connected: take the scale and units from the configured metadata so the
    // placeholder matches the connected layout.
    let meta_display = config.metadata.as_ref().and_then(|md| md.display.as_ref());
    let (min, max) = meta_display
        .map(|d| gauge_range(d.limit_low, d.limit_high))
        .unwrap_or((0.0, 100.0));
    let units = meta_display.map(|d| d.units.as_str()).unwrap_or("");

    render_gauge_html(
        config,
        "--",
        units,
        min,
        max,
        0.0,
        "gauge alarm-disconnected",
        Some(super::OFFLINE_SVG),
        None,
        None,
        None,
        None,
        "",
    )
}

fn format_gauge_value(value: f64, precision: i32) -> String {
    match usize::try_from(precision) {
        Ok(precision) => format!("{value:.precision$}"),
        Err(_) => value.to_string(),
    }
}

fn gauge_range(display_low: f64, display_high: f64) -> (f64, f64) {
    let range = display_high - display_low;
    if display_low.is_finite()
        && display_high.is_finite()
        && range.is_finite()
        && range > f64::EPSILON
    {
        (display_low, display_high)
    } else {
        (0.0, 100.0)
    }
}

const DEFAULT_TICK_COUNT: usize = 5;
const MAX_TICKS: usize = 200;

/// A usable `tick_interval` is finite and positive, and yields at most `MAX_TICKS` ticks.
fn valid_tick_interval(interval: Option<f64>, range: f64) -> Option<f64> {
    interval.filter(|i| i.is_finite() && *i > 0.0 && range / i <= MAX_TICKS as f64)
}

/// Axis ticks as `(value, percent along the bar)`. With a valid `tick_interval` they start
/// at `min` and repeat every interval up to `max`; otherwise 5 evenly-spaced intervals.
fn gauge_ticks(min: f64, max: f64, interval: Option<f64>) -> Vec<(f64, f64)> {
    let range = max - min;
    match valid_tick_interval(interval, range) {
        Some(step) => {
            let count = (range / step + 1e-9).floor() as usize;
            (0..=count)
                .map(|i| {
                    let val = min + i as f64 * step;
                    (val, ((val - min) / range * 100.0).clamp(0.0, 100.0))
                })
                .collect()
        }
        None => (0..=DEFAULT_TICK_COUNT)
            .map(|i| {
                let frac = i as f64 / DEFAULT_TICK_COUNT as f64;
                (min + frac * range, frac * 100.0)
            })
            .collect(),
    }
}

/// Decimals needed to show the interval exactly (at least 1, at most 4).
fn tick_label_decimals(interval: Option<f64>) -> usize {
    let Some(step) = interval.filter(|i| i.is_finite() && *i > 0.0) else {
        return 1;
    };
    (1..=4)
        .find(|d| {
            let scaled = step * 10f64.powi(*d as i32);
            (scaled - scaled.round()).abs() < 1e-6
        })
        .unwrap_or(4)
}

fn render_gauge_html(
    config: &WidgetConfig,
    display_value: &str,
    units: &str,
    min: f64,
    max: f64,
    percentage: f64,
    _alarm_class: &str, // reserved for future CSS alarm colouring; alarm state is shown via icon
    icon: Option<&str>,
    low_alarm: Option<(f64, f64)>,
    low_warn: Option<(f64, f64)>,
    high_warn: Option<(f64, f64)>,
    high_alarm: Option<(f64, f64)>,
    tooltip: &str,
) -> Markup {
    let has_alarm_labels =
        low_alarm.is_some() || low_warn.is_some() || high_warn.is_some() || high_alarm.is_some();
    let vertical = config.orientation.as_deref() == Some("vertical");
    let sized_width = config
        .style
        .as_ref()
        .and_then(|style| style.width.as_deref())
        .is_some_and(|width| width != "auto");
    let sized_height = config
        .style
        .as_ref()
        .and_then(|style| style.height.as_deref())
        .is_some_and(|height| height != "auto");
    let fill_style = if vertical {
        format!("height: {:.1}%", percentage)
    } else {
        format!("width: {:.1}%", percentage)
    };
    let display_class = if vertical {
        "gauge-display gauge-vertical"
    } else {
        "gauge-display"
    };

    let ticks = gauge_ticks(min, max, config.tick_interval);
    let tick_decimals = tick_label_decimals(config.tick_interval);
    html! {
        div class={
            "widget-inner"
            @if vertical && (sized_width || sized_height) { " gauge-widget--sized" }
            @if vertical && sized_height { " gauge-widget--sized-height" }
        } {
            div class=(display_class) {
                div class="gauge-value" {
                    (display_value)
                    @if !units.is_empty() { " " (units) }
                }
                // Body row: limits | bar | axis
                div class="gauge-body" {
                    // Alarm limit labels (above bar in horizontal, left of bar in vertical)
                    @if has_alarm_labels {
                        div class="gauge-limits" {
                            @if let Some((v, p)) = low_alarm {
                                @let pos = if vertical { format!("bottom:{:.2}%", p) } else { format!("left:{:.2}%", p) };
                                span class="gauge-limit gauge-limit--low-low" style=(pos) { (format!("{:.1}", v)) }
                            }
                            @if let Some((v, p)) = low_warn {
                                @let pos = if vertical { format!("bottom:{:.2}%", p) } else { format!("left:{:.2}%", p) };
                                span class="gauge-limit gauge-limit--low" style=(pos) { (format!("{:.1}", v)) }
                            }
                            @if let Some((v, p)) = high_warn {
                                @let pos = if vertical { format!("bottom:{:.2}%", p) } else { format!("left:{:.2}%", p) };
                                span class="gauge-limit gauge-limit--high" style=(pos) { (format!("{:.1}", v)) }
                            }
                            @if let Some((v, p)) = high_alarm {
                                @let pos = if vertical { format!("bottom:{:.2}%", p) } else { format!("left:{:.2}%", p) };
                                span class="gauge-limit gauge-limit--high-high" style=(pos) { (format!("{:.1}", v)) }
                            }
                        }
                    }
                    // bar + alarm marker overlay
                    div class="gauge-bar" {
                        div class="gauge-fill" style=(fill_style) {}
                        @if let Some((_, p)) = low_alarm {
                            @let pos = if vertical { format!("bottom:{:.2}%", p) } else { format!("left:{:.2}%", p) };
                            div class="gauge-marker gauge-marker--alarm" style=(pos) {}
                        }
                        @if let Some((_, p)) = low_warn {
                            @let pos = if vertical { format!("bottom:{:.2}%", p) } else { format!("left:{:.2}%", p) };
                            div class="gauge-marker gauge-marker--warn" style=(pos) {}
                        }
                        @if let Some((_, p)) = high_warn {
                            @let pos = if vertical { format!("bottom:{:.2}%", p) } else { format!("left:{:.2}%", p) };
                            div class="gauge-marker gauge-marker--warn" style=(pos) {}
                        }
                        @if let Some((_, p)) = high_alarm {
                            @let pos = if vertical { format!("bottom:{:.2}%", p) } else { format!("left:{:.2}%", p) };
                            div class="gauge-marker gauge-marker--alarm" style=(pos) {}
                        }
                    }
                    // Graduated axis (below bar in horizontal, right of bar in vertical)
                    div class="gauge-axis" {
                        @for &(val, pct) in &ticks {
                            @let pos = if vertical { format!("bottom:{:.2}%", pct) } else { format!("left:{:.2}%", pct) };
                            span class="gauge-tick" style=(pos) {
                                span class="gauge-tick-mark" {}
                                span class="gauge-tick-label" { (format!("{:.*}", tick_decimals, val)) }
                            }
                        }
                    }
                }
            }
            label class="widget-label" {
                (config.label)
                @if let Some(src) = icon {
                    img class="widget-status-icon" src=(src) alt="status";
                }
                @if !tooltip.is_empty() {
                    (super::tooltips::render_tooltip_info_btn(tooltip))
                }
            }
        }
    }
}

pub fn render_gauge(widget: &WidgetConfig) -> Markup {
    html! {
        div style=[super::widget_container_style(widget)]
            data-widget-id=(widget.id)
            data-ch=(widget.channel_address())
            hx-sse=(format!("swap:{}", widget.id)) {
            (render_inner_disconnected(widget))
        }
    }
}
