//! Time-series line chart (`chart_type = "time_series"`).
//!
//! Unlike the index-based charts in [`super::chart`], this widget accumulates
//! timestamped scalar samples from a PV and plots them on a plotters
//! `RangedDateTime` x-axis. Tick spacing is chosen by plotters from the visible
//! span, and [`label_format_for_span`] picks the label unit (seconds → minutes
//! → hours → days) so the axis rescales as the history grows or the window widens.

use super::chart::{
    build_chart_tooltip, render_chart_html, y_range, CHART_BG, CHART_GRID, CHART_HEIGHT,
    CHART_TEXT, CHART_WIDTH, SERIES_COLORS,
};
use crate::channel::{ChannelContext, ChannelEvent, ChannelValue, TimeSamples};
use crate::config::{WidgetConfig, WidgetType};
use chrono::{DateTime, Duration, Local, SecondsFormat, Utc};
use futures::StreamExt;
use maud::{html, Markup};
use plotters::prelude::*;
use std::sync::{Arc, Mutex, PoisonError};

/// Default number of retained samples when `max_points` is not configured
/// (12 hours at 2 Hz, matching the largest window preset).
const DEFAULT_HISTORY_SAMPLES: usize = 86_400;
/// Smallest x-axis span in auto-fit mode, so the first samples don't fill a degenerate range.
const MIN_AUTO_SPAN_SECS: i64 = 10;

/// Window choices offered by the chart's selector, as `(seconds, label)`. `0` shows the whole history.
pub const WINDOW_PRESETS: &[(u64, &str)] = &[
    (60, "Last 60 s"),
    (300, "Last 5 min"),
    (900, "Last 15 min"),
    (1800, "Last 30 min"),
    (3600, "Last 1 hour"),
    (21_600, "Last 6 hours"),
    (43_200, "Last 12 hours"),
    (0, "All data"),
];

/// Pick a `strftime` format for tick labels from the visible x-axis span.
pub fn label_format_for_span(span: Duration) -> &'static str {
    let secs = span.num_milliseconds() as f64 / 1000.0;
    if secs < 10.0 {
        "%H:%M:%S%.3f"
    } else if secs < 180.0 {
        "%H:%M:%S"
    } else if secs < 2.0 * 86_400.0 {
        "%H:%M"
    } else if secs < 60.0 * 86_400.0 {
        "%m-%d %H:%M"
    } else {
        "%Y-%m-%d"
    }
}

/// Reduce `points` to at most ~2 points per bucket, keeping each bucket's min and max
/// (in time order) so spikes survive.
fn decimate(points: Vec<(DateTime<Utc>, f64)>, buckets: usize) -> Vec<(DateTime<Utc>, f64)> {
    if points.len() <= buckets * 2 {
        return points;
    }
    let per_bucket = points.len().div_ceil(buckets);
    let mut out = Vec::with_capacity(buckets * 2);
    for chunk in points.chunks(per_bucket) {
        let (mut i_min, mut i_max) = (0, 0);
        for (i, (_, v)) in chunk.iter().enumerate() {
            if *v < chunk[i_min].1 {
                i_min = i;
            }
            if *v > chunk[i_max].1 {
                i_max = i;
            }
        }
        let (first, second) = if i_min <= i_max {
            (i_min, i_max)
        } else {
            (i_max, i_min)
        };
        out.push(chunk[first]);
        if second != first {
            out.push(chunk[second]);
        }
    }
    out
}

/// Render timestamped samples as an SVG line chart on a date/time x-axis.
///
/// * `window = Some(w)` shows the trailing `w` ending at `now`.
/// * `window = None` fits the axis to the whole history.
/// * Y-axis labels use one decimal place; widget monitors use the channel's display precision.
///
/// Returns an empty string when there are no samples.
pub fn render_time_chart(
    samples: &[(DateTime<Utc>, f64)],
    window: Option<Duration>,
    now: DateTime<Utc>,
    x_label: &str,
    y_label: &str,
) -> String {
    render_time_chart_with_precision(samples, window, now, x_label, y_label, 1)
}

fn render_time_chart_with_precision(
    samples: &[(DateTime<Utc>, f64)],
    window: Option<Duration>,
    now: DateTime<Utc>,
    x_label: &str,
    y_label: &str,
    precision: usize,
) -> String {
    let (Some(first), Some(last)) = (samples.first(), samples.last()) else {
        return String::new();
    };

    let (x_start, x_end) = match window {
        Some(w) => (now - w, now),
        None => {
            let start = first.0;
            (start, last.0.max(start + Duration::seconds(MIN_AUTO_SPAN_SECS)))
        }
    };

    let visible: Vec<(DateTime<Utc>, f64)> = samples
        .iter()
        .copied()
        .filter(|(t, _)| *t >= x_start && *t <= x_end)
        .collect();
    let visible = decimate(visible, CHART_WIDTH as usize);

    let ys: Vec<f64> = visible.iter().map(|(_, v)| *v).collect();
    let (y_lo, y_hi) = if ys.is_empty() {
        (0.0, 1.0)
    } else {
        y_range(&[("value", ys.as_slice())])
    };

    let fmt = label_format_for_span(x_end - x_start);
    let x_range = x_start.with_timezone(&Local)..x_end.with_timezone(&Local);

    let x_label_area: u32 = if x_label.is_empty() { 20 } else { 35 };
    let y_label_area: u32 = if y_label.is_empty() { 45 } else { 60 };

    let mut svg_buf = String::new();
    {
        let root =
            SVGBackend::with_string(&mut svg_buf, (CHART_WIDTH, CHART_HEIGHT)).into_drawing_area();
        root.fill(&CHART_BG).ok();

        let mut chart = ChartBuilder::on(&root)
            .margin(8)
            .x_label_area_size(x_label_area)
            .y_label_area_size(y_label_area)
            .build_cartesian_2d(x_range, y_lo..y_hi)
            .unwrap();

        let x_fmt = |t: &DateTime<Local>| t.format(fmt).to_string();
        let y_fmt = |v: &f64| format!("{v:.precision$}");

        let mut mesh = chart.configure_mesh();
        mesh.x_labels(5)
            .y_labels(5)
            .light_line_style(CHART_GRID.mix(0.3))
            .bold_line_style(CHART_GRID.mix(0.5))
            .axis_style(CHART_GRID)
            .label_style(("sans-serif", 11).into_font().color(&CHART_TEXT))
            .x_label_formatter(&x_fmt)
            .y_label_formatter(&y_fmt);
        if !x_label.is_empty() {
            mesh.x_desc(x_label);
        }
        if !y_label.is_empty() {
            mesh.y_desc(y_label);
        }
        mesh.draw().ok();

        let pts: Vec<(DateTime<Local>, f64)> = visible
            .iter()
            .map(|(t, v)| (t.with_timezone(&Local), *v))
            .collect();
        chart
            .draw_series(LineSeries::new(pts, SERIES_COLORS[0].stroke_width(2)))
            .ok();

        root.present().ok();
    }
    svg_buf
}

/// Bounded history of `(timestamp, value)` samples, stored in the [`ChannelContext`] so it can be exported.
struct History {
    samples: Arc<Mutex<TimeSamples>>,
    capacity: usize,
}

impl History {
    fn new(samples: Arc<Mutex<TimeSamples>>, capacity: usize) -> Self {
        Self {
            samples,
            capacity: capacity.max(1),
        }
    }

    fn push(&self, t: DateTime<Utc>, v: f64) {
        if !v.is_finite() {
            return;
        }
        let mut samples = self.samples.lock().unwrap_or_else(PoisonError::into_inner);
        if samples.len() >= self.capacity {
            samples.pop_front();
        }
        samples.push_back((t, v));
    }
}

/// True for chart widgets configured as `chart_type = "time_series"`.
pub fn is_time_series(config: &WidgetConfig) -> bool {
    config.widget_type == WidgetType::Chart && config.chart_type.as_deref() == Some("time_series")
}

fn csv_field(text: &str) -> String {
    if text.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_string()
    }
}

/// Serialise samples as CSV: an RFC 3339 UTC timestamp (millisecond precision) and the value.
pub fn samples_to_csv(samples: &[(DateTime<Utc>, f64)], value_header: &str) -> String {
    let mut csv = format!("timestamp_utc,{}\n", csv_field(value_header));
    for (t, v) in samples {
        csv.push_str(&t.to_rfc3339_opts(SecondsFormat::Millis, true));
        csv.push(',');
        csv.push_str(&v.to_string());
        csv.push('\n');
    }
    csv
}

/// CSV of every retained sample for a `time_series` chart, regardless of the visible window.
pub fn export_csv(config: &WidgetConfig, ctx: &ChannelContext) -> String {
    let header = config
        .axis_label_y
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(&config.label);
    let samples = ctx.widget_time_samples(&config.id);
    let samples = samples.lock().unwrap_or_else(PoisonError::into_inner);
    let rows: Vec<_> = samples.iter().copied().collect();
    samples_to_csv(&rows, if header.is_empty() { "value" } else { header })
}

/// File name offered for the CSV download, restricted to characters safe in a header.
pub fn csv_filename(config: &WidgetConfig) -> String {
    let stem: String = config
        .id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' })
        .collect();
    format!("{}.csv", if stem.is_empty() { "chart" } else { &stem })
}

/// Selector options for the given selected window, adding the configured value when it isn't a preset.
fn window_options(selected: u64) -> Vec<(u64, String)> {
    let mut options: Vec<(u64, String)> = WINDOW_PRESETS
        .iter()
        .map(|(secs, label)| (*secs, label.to_string()))
        .collect();
    if !options.iter().any(|(secs, _)| *secs == selected) {
        options.insert(0, (selected, format!("Last {selected} s")));
    }
    options
}

/// Window selector shown above the chart. It lives outside the SSE-swapped region so that
/// data updates never close an open drop-down; the swapped HTML carries a
/// `.chart-window-state` marker that client_transport.js uses to keep it in sync.
fn render_window_select(widget: &WidgetConfig) -> Markup {
    let selected = widget.time_window_secs.unwrap_or(0);
    let options = window_options(selected);
    let display = options
        .iter()
        .find(|(secs, _)| *secs == selected)
        .map(|(_, label)| label.clone())
        .unwrap_or_default();
    html! {
        div class="widget-inner chart-toolbar" {
            div class="select-wrapper" {
                select class="widget-select chart-window-select"
                    name="value"
                    hx-post={"/api/widget/" (widget.id) "/set"}
                    hx-trigger="change"
                    hx-target="next .status"
                    hx-swap="innerHTML" {
                    @for (secs, label) in &options {
                        option value=(secs) selected[*secs == selected] { (label) }
                    }
                }
                span class="select-display-text" { (display) }
            }
            span class="status" {}
            a class="chart-download-btn"
                href={"/api/widget/" (widget.id) "/csv"}
                download=(csv_filename(widget))
                data-csv-widget=(widget.id)
                title="Download all collected data as CSV" { "⬇ CSV" }
        }
    }
}

/// Outer shell for a `time_series` chart: window selector plus the SSE-driven chart area.
pub fn render_shell(widget: &WidgetConfig) -> Markup {
    html! {
        div class="chart-timeseries" style=[super::widget_container_style(widget)] {
            (render_window_select(widget))
            div data-widget-id=(widget.id)
                data-ch=(widget.channel_address())
                hx-sse=(format!("swap:{}", widget.id)) {
                (render_chart_html(
                    widget,
                    Some(render_current_value(widget, None)),
                    "chart alarm-disconnected",
                    Some(super::OFFLINE_SVG),
                    "",
                    "",
                ))
            }
        }
    }
}

/// Handle a write to a `time_series` chart: the value is the window in seconds (`0` = all data).
pub fn apply_window_write(config: &WidgetConfig, ctx: &ChannelContext, value: &str) -> Markup {
    let allowed = |secs: u64| {
        WINDOW_PRESETS.iter().any(|(s, _)| *s == secs) || config.time_window_secs == Some(secs)
    };
    match value.trim().parse::<u64>() {
        Ok(secs) if allowed(secs) => {
            ctx.set_widget_time_window(&config.id, secs);
            html! { span class="write-ok" { "OK" } }
        }
        _ => html! { span class="write-err" { "Error: invalid time window" } },
    }
}

fn render_current_value(config: &WidgetConfig, cv: Option<&ChannelValue>) -> Markup {
    let mut readout_config = config.clone();
    readout_config.label = "".to_string();
    match cv {
        Some(cv) => super::text_update::render_inner_connected(&readout_config, cv),
        None => super::text_update::render_inner_disconnected(&readout_config, "Disconnected", None),
    }
}

fn render_html(
    config: &WidgetConfig,
    history: &History,
    window_secs: u64,
    cv: Option<&ChannelValue>,
) -> Markup {
    let window = if window_secs == 0 {
        None
    } else {
        i64::try_from(window_secs).ok().and_then(Duration::try_seconds)
    };
    let svg = {
        let mut samples = history.samples.lock().unwrap_or_else(PoisonError::into_inner);
        let precision = cv
            .and_then(|cv| usize::try_from(cv.precision).ok())
            .or_else(|| {
                config.metadata.as_ref()
                    .and_then(|md| md.display.as_ref())
                    .and_then(|display| usize::try_from(display.precision).ok())
            })
            .unwrap_or(1);
        render_time_chart_with_precision(
            samples.make_contiguous(),
            window,
            Utc::now(),
            config.axis_label_x.as_deref().unwrap_or(""),
            config.axis_label_y.as_deref().unwrap_or(""),
            precision,
        )
    };

    let chart = match cv {
        Some(cv) => {
            let icon: Option<&str> = match cv.alarm_severity {
                1 => Some(super::MINOR_ALARM_SVG),
                2 => Some(super::MAJOR_ALARM_SVG),
                3 => Some(super::INVALID_SVG),
                _ => None,
            };
            render_chart_html(
                config,
                Some(render_current_value(config, Some(cv))),
                &format!("chart {}", super::alarm_severity_class(cv.alarm_severity)),
                icon,
                &build_chart_tooltip(config, cv),
                &svg,
            )
        }
        None => render_chart_html(
            config,
            Some(render_current_value(config, None)),
            "chart alarm-disconnected",
            Some(super::OFFLINE_SVG),
            "",
            &svg,
        ),
    };
    html! {
        (chart)
        span class="chart-window-state" data-window-secs=(window_secs) hidden {}
    }
}

/// Monitor a scalar channel, accumulate timestamped samples and push re-rendered HTML to `tx`.
/// Re-renders on every sample and whenever the user picks a different window.
pub(crate) async fn run_monitor_async(
    config: Arc<WidgetConfig>,
    ctx: Arc<ChannelContext>,
    tx: tokio::sync::mpsc::UnboundedSender<String>,
) {
    let ctx_clone = ctx.clone();
    let ctx_publish = ctx.clone();
    let widget_id = config.id.clone();
    let widget_id_publish = widget_id.clone();
    let mut window_rx = ctx.subscribe_widget_time_window(&widget_id);
    let mut stream = crate::channel::channel_stream(config.clone(), ctx).inspect(move |e| {
        if let ChannelEvent::Value(cv) = e {
            ctx_publish.publish_widget_value(&widget_id_publish, cv.clone());
        }
    });

    let window_secs = |rx: &tokio::sync::watch::Receiver<Option<u64>>| {
        (*rx.borrow()).unwrap_or_else(|| config.time_window_secs.unwrap_or(0))
    };
    let history = History::new(
        ctx_clone.widget_time_samples(&widget_id),
        config.max_points.unwrap_or(DEFAULT_HISTORY_SAMPLES),
    );
    let mut last_value: Option<ChannelValue> = None;
    loop {
        let html = tokio::select! {
            event = stream.next() => match event {
                None => break,
                Some(ChannelEvent::Value(cv)) => {
                    history.push(Utc::now(), cv.raw_value);
                    last_value = Some(cv);
                    render_html(&config, &history, window_secs(&window_rx), last_value.as_ref())
                }
                Some(ChannelEvent::Disconnected(_) | ChannelEvent::Error(_)) => {
                    last_value = None;
                    render_html(&config, &history, window_secs(&window_rx), None)
                }
                Some(ChannelEvent::Connected) => continue,
            },
            changed = window_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                render_html(&config, &history, window_secs(&window_rx), last_value.as_ref())
            }
        };
        if tx.send(html.into_string()).is_err() {
            ctx_clone.set_widget_connected(&widget_id, false);
            break;
        }
    }
}
