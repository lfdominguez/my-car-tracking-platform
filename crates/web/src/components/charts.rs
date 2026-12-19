use leptos::prelude::*;
use wasm_bindgen::prelude::*;

use crate::api::TripPoint;
use crate::components::{Icon, IconColor, IconSize};
use crate::i18n::{num, t, tf};
use crate::units::{
    ECONOMY_WINDOW_S, EconomySample, KM_PER_MILE, UnitSystem, headline_economy, integrated_economy,
    use_unit_prefs, windowed_economy_series,
};
use shared::telemetry_sanitize::{SpeedRpmPoint, sanitize_speed_rpm};

#[wasm_bindgen(inline_js = r#"
/** UI text published by the app (src/i18n.rs) for the current language. */
function tt(key, fallback) {
  const table = window.__ctpI18n;
  return (table && table[key]) || fallback;
}

/**
 * Load a self-hosted vendor script on first use instead of blocking <head>.
 * Same-origin /vendor URLs keep CSP `script-src 'self'` satisfied. The promise is
 * shared on `window`, so every snippet that needs the library waits on one fetch.
 */
function loadVendorScript(src, globalName) {
  if (window[globalName]) return Promise.resolve();
  const loads = (window.__ctpVendorLoads = window.__ctpVendorLoads || {});
  if (!loads[src]) {
    loads[src] = new Promise((resolve, reject) => {
      const s = document.createElement('script');
      s.src = src;
      s.async = true;
      s.onload = () => (window[globalName] ? resolve() : reject(new Error(`${src} loaded without ${globalName}`)));
      s.onerror = () => {
        delete loads[src];
        reject(new Error(`failed to load ${src}`));
      };
      document.head.appendChild(s);
    });
  }
  return loads[src];
}

/** Latest option per chart id while ECharts is still loading (older ones are moot). */
const __pendingCharts = new Map();

const __tripCharts = new Map();
const __tripChartTimes = new Map(); // elId -> full ISO timestamps aligned with category axis
let __tripSelection = null; // { iso, dataIndexHint }
let __zoomState = { start: 0, end: 100 };
// Which trip the zoom + selection above belong to. Module globals outlive the page,
// so without this a zoomed-in range or pinned time leaked into the next trip opened.
let __tripKey = null;
let __syncingZoom = false;
let __selectionRaf = null;
let __pendingSelection = null;

// Do NOT echarts.connect() all panels — tooltip/axisPointer fan-out was the hover lag.
// Only dataZoom (slider / pan) is shared via dispatchAction below.

/** At most two decimals, no padding: 120 stays "120", 4.5 is "4.5", 5.234 is "5.23". */
function formatNum2(v) {
  if (v == null || v === '' || v === '-') return v;
  if (Array.isArray(v)) {
    return v.map(formatNum2).join(', ');
  }
  const n = typeof v === 'number' ? v : Number(v);
  if (!Number.isFinite(n)) return v;
  return String(Number(n.toFixed(2)));
}

function applyTwoDecimalFormatters(option) {
  if (!option || typeof option !== 'object') return;
  if (!option.tooltip || typeof option.tooltip !== 'object') {
    option.tooltip = {};
  }
  option.tooltip.valueFormatter = (value) => formatNum2(value);

  const axes = option.yAxis;
  const list = Array.isArray(axes) ? axes : axes ? [axes] : [];
  for (const axis of list) {
    if (!axis || typeof axis !== 'object') continue;
    if (!axis.axisLabel || typeof axis.axisLabel !== 'object') {
      axis.axisLabel = {};
    }
    axis.axisLabel.formatter = (value) => formatNum2(value);
  }
}

/** ECharts throws if axis min/max are JSON null, or candlestick points are null. */
function sanitizeChartOption(option) {
  if (!option || typeof option !== 'object') return option;
  const axes = option.yAxis;
  const axisList = Array.isArray(axes) ? axes : axes ? [axes] : [];
  for (const axis of axisList) {
    if (!axis || typeof axis !== 'object') continue;
    if (axis.min == null) delete axis.min;
    if (axis.max == null) delete axis.max;
  }
  const series = option.series;
  if (!Array.isArray(series)) return option;
  for (const s of series) {
    if (!s || !Array.isArray(s.data)) continue;
    if (s.type === 'candlestick') {
      s.data = s.data.map((pt) => {
        if (pt == null) return '-';
        if (Array.isArray(pt)) {
          // OHLC must be 4 finite numbers; otherwise treat as gap.
          if (pt.length < 4 || pt.some((v) => v == null || !Number.isFinite(Number(v)))) {
            return '-';
          }
        }
        return pt;
      });
    }
  }
  return option;
}

function parseTimeMs(iso) {
  if (!iso) return null;
  const t = Date.parse(iso);
  return Number.isFinite(t) ? t : null;
}

function nearestTimeIndex(times, iso) {
  if (!times || !times.length) return -1;
  const target = parseTimeMs(iso);
  if (target == null) {
    return times.indexOf(iso);
  }
  let best = 0;
  let bestDist = Infinity;
  for (let i = 0; i < times.length; i++) {
    const t = parseTimeMs(times[i]);
    if (t == null) continue;
    const d = Math.abs(t - target);
    if (d < bestDist) {
      bestDist = d;
      best = i;
    }
  }
  return best;
}

function selectionMarkLine(dataIndex, label, showLabel) {
  return {
    symbol: 'none',
    animation: false,
    silent: true,
    label: showLabel
      ? {
          show: true,
          formatter: label || tt('js.chart.selected', 'Selected'),
          color: '#fdf2f8',
          backgroundColor: 'rgba(190, 24, 93, 0.92)',
          padding: [3, 6],
          borderRadius: 4,
          fontSize: 11,
          fontFamily: "Inter, system-ui, sans-serif"
        }
      : { show: false },
    lineStyle: {
      color: '#f472b6',
      width: 2,
      type: 'solid',
      opacity: 0.95
    },
    data: [{ xAxis: dataIndex }]
  };
}

function clearMarkLines(chart) {
  const opt = chart.getOption();
  const series = opt.series || [];
  if (!series.length) return;
  chart.setOption({
    series: series.map(() => ({ markLine: { data: [] } }))
  }, { lazyUpdate: true, silent: true });
}

function applySelectionToChart(elId, chart, iso) {
  const times = __tripChartTimes.get(elId) || [];
  let dataIndex = nearestTimeIndex(times, iso);
  if (dataIndex < 0) {
    const opt = chart.getOption();
    const cats = (opt.xAxis && opt.xAxis[0] && opt.xAxis[0].data) || [];
    if (!cats.length) return -1;
    dataIndex = Math.min(
      __tripSelection && __tripSelection.dataIndexHint != null
        ? __tripSelection.dataIndexHint
        : 0,
      cats.length - 1
    );
  }

  const opt = chart.getOption();
  const series = opt.series || [];
  if (!series.length) return dataIndex;

  const label = (() => {
    const t = times[dataIndex] || iso || '';
    if (t.includes('T')) {
      const part = t.split('T')[1] || t;
      return part.replace(/Z$/, '').split('.')[0];
    }
    return tt('js.chart.selected', 'Selected');
  })();

  // Mark line on first series only — cheaper than updating every series + no showTip fan-out.
  chart.setOption({
    series: series.map((_, i) => ({
      markLine: i === 0
        ? selectionMarkLine(dataIndex, label, true)
        : { data: [] }
    }))
  }, { lazyUpdate: true, silent: true });

  return dataIndex;
}

function flushTripSelection() {
  __selectionRaf = null;
  const pending = __pendingSelection;
  __pendingSelection = null;
  if (!pending || !pending.iso) return;

  __tripSelection = {
    iso: pending.iso,
    dataIndexHint: pending.dataIndexHint != null ? pending.dataIndexHint : null
  };
  let resolved = null;
  for (const [elId, chart] of __tripCharts.entries()) {
    const idx = applySelectionToChart(elId, chart, pending.iso);
    if (resolved == null && idx >= 0) resolved = idx;
  }
  if (resolved != null) {
    __tripSelection.dataIndexHint = resolved;
  }
  if (!pending.silentEvent) {
    try {
      window.dispatchEvent(new CustomEvent('trip-telemetry-select', {
        detail: { iso: pending.iso, dataIndex: __tripSelection.dataIndexHint }
      }));
    } catch (_) {}
  }
}

function selectTripTelemetryByTime(iso, dataIndexHint, silentEvent) {
  if (!iso) return;
  __pendingSelection = {
    iso,
    dataIndexHint: dataIndexHint != null ? dataIndexHint : null,
    silentEvent: !!silentEvent
  };
  if (__selectionRaf != null) return;
  __selectionRaf = requestAnimationFrame(flushTripSelection);
}

function clearTripTelemetrySelection() {
  __pendingSelection = null;
  if (__selectionRaf != null) {
    cancelAnimationFrame(__selectionRaf);
    __selectionRaf = null;
  }
  __tripSelection = null;
  for (const chart of __tripCharts.values()) {
    clearMarkLines(chart);
  }
  try {
    window.dispatchEvent(new CustomEvent('trip-telemetry-clear'));
  } catch (_) {}
}

function readZoomBatch(params) {
  // datazoom event may carry start/end, or we read from the source chart option.
  if (params && typeof params.start === 'number' && typeof params.end === 'number') {
    return { start: params.start, end: params.end };
  }
  if (params && Array.isArray(params.batch) && params.batch.length) {
    const b = params.batch[0];
    if (typeof b.start === 'number' && typeof b.end === 'number') {
      return { start: b.start, end: b.end };
    }
  }
  return null;
}

function bindChartInteractions(elId, chart) {
  if (chart.__tripBound) return;
  chart.__tripBound = true;

  chart.on('datazoom', (params) => {
    if (__syncingZoom) return;
    let next = readZoomBatch(params);
    if (!next) {
      try {
        const opt = chart.getOption();
        const dz = (opt.dataZoom || [])[0];
        if (dz && typeof dz.start === 'number' && typeof dz.end === 'number') {
          next = { start: dz.start, end: dz.end };
        }
      } catch (_) {}
    }
    if (!next) return;
    if (next.start === __zoomState.start && next.end === __zoomState.end) return;
    __zoomState = next;
    __syncingZoom = true;
    try {
      for (const [id, c] of __tripCharts.entries()) {
        if (id === elId) continue;
        c.dispatchAction({
          type: 'dataZoom',
          start: next.start,
          end: next.end,
          // both inside + slider share the same percent range
          dataZoomIndex: undefined
        });
      }
    } finally {
      __syncingZoom = false;
    }
  });

  chart.on('click', (params) => {
    if (params == null || params.dataIndex == null) return;
    const times = __tripChartTimes.get(elId) || [];
    const iso = times[params.dataIndex];
    if (iso) selectTripTelemetryByTime(iso, params.dataIndex, false);
  });
}

// Bridge for the map (and legend clear control).
window.__tripTelemetry = {
  selectByTime: selectTripTelemetryByTime,
  clearSelection: clearTripTelemetrySelection,
  getSelection: () => __tripSelection
};

function hostHasSize(el) {
  if (!el) return false;
  const w = el.clientWidth || el.offsetWidth || 0;
  const h = el.clientHeight || el.offsetHeight || 0;
  return w > 2 && h > 2;
}

function safeResize(chart) {
  if (!chart) return;
  try {
    const dom = chart.getDom && chart.getDom();
    if (dom && !hostHasSize(dom)) return;
    chart.resize();
  } catch (_) { /* ignore */ }
}

function ensureChartObservers(elId, el, chart) {
  if (chart.__observersBound) return;
  chart.__observersBound = true;

  const onResize = () => {
    const c = __tripCharts.get(elId);
    if (c) safeResize(c);
  };
  window.addEventListener('resize', onResize);
  chart.__onResize = onResize;

  if (typeof ResizeObserver !== 'undefined') {
    const ro = new ResizeObserver(() => {
      const c = __tripCharts.get(elId);
      if (!c) return;
      // Defer one frame so flex/grid layout has settled (common on mobile).
      requestAnimationFrame(() => safeResize(c));
    });
    ro.observe(el);
    chart.__resizeObserver = ro;
  }

  if (typeof IntersectionObserver !== 'undefined') {
    const io = new IntersectionObserver((entries) => {
      for (const entry of entries) {
        if (!entry.isIntersecting) continue;
        const c = __tripCharts.get(elId);
        if (c) {
          requestAnimationFrame(() => safeResize(c));
        }
      }
    }, { root: null, threshold: 0.01 });
    io.observe(el);
    chart.__intersectionObserver = io;
  }
}

function applyChartOption(elId, chart, option) {
  sanitizeChartOption(option);
  applyTwoDecimalFormatters(option);
  // First paint must not use lazyUpdate — mobile WebKit often leaves a blank canvas.
  const isFirst = !chart.__hasPainted;
  try {
    chart.setOption(option, { notMerge: true, lazyUpdate: !isFirst });
    chart.__hasPainted = true;
  } catch (err) {
    console.error('chart setOption failed', elId, err);
    return;
  }
  const paint = () => {
    safeResize(chart);
    if (__tripSelection && __tripSelection.iso) {
      applySelectionToChart(elId, chart, __tripSelection.iso);
    }
  };
  requestAnimationFrame(() => {
    paint();
    // Second pass after layout (iOS address bar / drawer / sticky headers).
    requestAnimationFrame(paint);
  });
}

/**
 * ECharts' base theme for the app theme: its built-in 'dark' for dark, the default
 * (light) theme otherwise. The option paints most chrome from CSS tokens, but the
 * base theme still decides defaults the option leaves out (label and marker
 * colours), which is why a light app must not init charts with 'dark'.
 */
function echartsThemeFor(appTheme) {
  return appTheme === 'dark' ? 'dark' : null;
}

function initChart(elId, node, appTheme) {
  const chart = echarts.init(node, echartsThemeFor(appTheme), { renderer: 'canvas' });
  chart.__appTheme = appTheme;
  __tripCharts.set(elId, chart);
  ensureChartObservers(elId, node, chart);
  bindChartInteractions(elId, chart);
  return chart;
}

/** Existing chart for `elId`, re-created when the app theme changed since init. */
function chartFor(elId, node, appTheme) {
  let chart = __tripCharts.get(elId);
  if (chart && chart.__appTheme !== appTheme) {
    // A theme is fixed at init; switching means a fresh instance.
    teardownChart(elId, chart);
    chart = null;
  }
  return chart || initChart(elId, node, appTheme);
}

export function renderTelemetryChart(elId, optionJson, appTheme) {
  if (!window.echarts) {
    __pendingCharts.set(elId, [optionJson, appTheme]);
    loadVendorScript('/vendor/echarts.min.js', 'echarts')
      .then(() => {
        const pending = __pendingCharts.get(elId);
        __pendingCharts.delete(elId);
        if (pending != null) renderTelemetryChart(elId, ...pending);
      })
      .catch((err) => console.error('ECharts failed to load', err));
    return;
  }
  const el = document.getElementById(elId);
  if (!el) return;

  let option;
  try {
    option = typeof optionJson === 'string' ? JSON.parse(optionJson) : optionJson;
  } catch (e) {
    console.error('chart option parse failed', e);
    return;
  }
  // A different trip starts from the full range with nothing pinned.
  if (typeof option.__tripKey === 'string') {
    if (option.__tripKey !== __tripKey) {
      __tripKey = option.__tripKey;
      __zoomState = { start: 0, end: 100 };
      __tripSelection = null;
      __pendingSelection = null;
    }
    delete option.__tripKey;
  }
  // Optional full timestamps for map↔chart sync (stripped before setOption).
  if (Array.isArray(option.__times)) {
    __tripChartTimes.set(elId, option.__times);
    delete option.__times;
  }
  // Preserve shared zoom when re-rendering options.
  if (option.dataZoom && Array.isArray(option.dataZoom)) {
    for (const dz of option.dataZoom) {
      if (dz && typeof dz === 'object') {
        dz.start = __zoomState.start;
        dz.end = __zoomState.end;
      }
    }
  }

  const run = (attempt) => {
    const node = document.getElementById(elId);
    if (!node || !window.echarts) return;

    // Wait until the host has a real box — blank charts on mobile are almost
    // always init/setOption at 0×0 (flex grid / off-screen tabs).
    if (!hostHasSize(node)) {
      if (attempt < 40) {
        requestAnimationFrame(() => run(attempt + 1));
      } else {
        // Last resort: init anyway and rely on observers.
        applyChartOption(elId, chartFor(elId, node, appTheme), option);
      }
      return;
    }

    applyChartOption(elId, chartFor(elId, node, appTheme), option);
  };

  run(0);
}

export function disposeTelemetryChart(elId) {
  __pendingCharts.delete(elId);
  const chart = __tripCharts.get(elId);
  if (!chart) return;
  teardownChart(elId, chart);
  __tripChartTimes.delete(elId);
}

function teardownChart(elId, chart) {
  if (chart.__onResize) {
    window.removeEventListener('resize', chart.__onResize);
  }
  if (chart.__resizeObserver) {
    try { chart.__resizeObserver.disconnect(); } catch (_) {}
  }
  if (chart.__intersectionObserver) {
    try { chart.__intersectionObserver.disconnect(); } catch (_) {}
  }
  chart.dispose();
  __tripCharts.delete(elId);
}
"#)]
extern "C" {
    fn renderTelemetryChart(el_id: &str, option_json: &str, app_theme: &str);
    fn disposeTelemetryChart(el_id: &str);
}

#[derive(Clone, PartialEq)]
struct ChartSeriesSpec {
    name: String,
    data: Vec<Option<f64>>,
    y_axis_index: i32,
    area: bool,
}

/// Panel render mode. Mixture uses candlesticks so trim oscillation bands are visible.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PanelKind {
    Lines,
    /// STFT/LTFT as OHLC candles + optional lambda line; healthy ±10% band on % axis.
    MixtureCandles,
}

/// A panel flattened for rendering: `(id, title, blurb, primary, y_left, y_right,
/// series, kind, section key)`.
type FlatPanel = (
    String,
    String,
    String,
    bool,
    String,
    Option<String>,
    Vec<ChartSeriesSpec>,
    PanelKind,
    String,
);

#[derive(Clone, PartialEq)]
struct PanelDef {
    id: &'static str,
    title: &'static str,
    blurb: &'static str,
    primary: bool,
    y_left: String,
    y_right: Option<String>,
    series: Vec<ChartSeriesSpec>,
    kind: PanelKind,
}

/// Chart text faces. ECharts renders to canvas and cannot resolve CSS custom
/// properties, so these mirror --font-family-body / --font-family-mono from
/// design-system/tokens/tokens.css and must be kept in sync with them. Without
/// them every chart label falls back to the browser's default sans and visibly
/// disagrees with the rest of the UI.
const CHART_FONT_UI: &str = "Inter, system-ui, -apple-system, 'Segoe UI', sans-serif";
pub(crate) const CHART_FONT_NUM: &str =
    "'JetBrains Mono', ui-monospace, 'SFMono-Regular', Menlo, monospace";

/// Healthy closed-loop fuel trim band (percent). Outside this is worth investigating.
const FUEL_TRIM_HEALTHY_PCT: f64 = 10.0;

/// Target candle count for mixture panel (bucket STFT/LTFT into OHLC windows).
const MIXTURE_CANDLE_TARGET: usize = 160;

/// EMA span (~samples) for Smooth mode on line series after downsample.
/// Large on purpose: default charts are trend-first; Raw keeps full jagged detail.
const SMOOTH_SPAN: f64 = 28.0;

/// Second EMA pass span (slightly shorter) for a butter-smooth trend without
/// adding another control. Combined with SMOOTH_SPAN this is much calmer than a
/// single light EMA.
const SMOOTH_SPAN_PASS2: f64 = 18.0;

/// ECharts bezier factor when Smooth is on (0 = polyline).
const LINE_SMOOTH_VISUAL: f64 = 0.62;

const CATEGORY_STORAGE_KEY: &str = "trip-tel-category";

/// Filter tabs for progressive disclosure (analytics-style, not accordion walls):
/// `(category, i18n key of its label)`.
const CATEGORY_TABS: &[(&str, &str)] = &[
    ("overview", "chart.cat_overview"),
    ("drive", "chart.cat_drive"),
    ("engine", "chart.cat_engine"),
    ("fuel", "chart.cat_fuel"),
    ("thermal", "chart.cat_thermal"),
    ("all", "common.all"),
];

fn series_has_data(data: &[Option<f64>]) -> bool {
    data.iter().any(|v| v.is_some())
}

/// Round chart values to 2 decimal places for display consistency.
fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round_series_2dp(data: &[Option<f64>]) -> Vec<Option<f64>> {
    data.iter().map(|v| v.map(round2)).collect()
}

/// Min/max decimation down to about `max_n` samples.
///
/// Every panel shares one category axis, so whole samples are kept rather than
/// per-series values. Each bucket keeps the samples holding its lowest and highest
/// speed (RPM when there is no speed), in time order, plus the first and last
/// sample of the trip. Taking every Nth sample instead dropped short peaks — a
/// hard acceleration or a top-speed burst could vanish from the chart entirely.
fn downsample_points(points: &[TripPoint], max_n: usize) -> Vec<TripPoint> {
    downsample_indices(points, max_n)
        .into_iter()
        .map(|i| points[i].clone())
        .collect()
}

fn downsample_indices(points: &[TripPoint], max_n: usize) -> Vec<usize> {
    let n = points.len();
    if n <= max_n || max_n < 4 {
        return (0..n).collect();
    }
    let key = |p: &TripPoint| coalesce_speed(p).or_else(|| coalesce_rpm(p));
    // Two samples per bucket; the endpoints are added separately.
    let buckets = (max_n - 2) / 2;
    let inner = n - 2;
    let mut out = Vec::with_capacity(max_n);
    out.push(0);
    for b in 0..buckets {
        let start = 1 + b * inner / buckets;
        let end = 1 + (b + 1) * inner / buckets;
        if start >= end {
            continue;
        }
        let mut lo: Option<(usize, f64)> = None;
        let mut hi: Option<(usize, f64)> = None;
        for (i, p) in points.iter().enumerate().take(end).skip(start) {
            let Some(v) = key(p).filter(|v| v.is_finite()) else {
                continue;
            };
            if lo.is_none_or(|(_, m)| v < m) {
                lo = Some((i, v));
            }
            if hi.is_none_or(|(_, m)| v > m) {
                hi = Some((i, v));
            }
        }
        match (lo, hi) {
            (Some((a, _)), Some((b, _))) if a != b => {
                out.push(a.min(b));
                out.push(a.max(b));
            }
            (Some((a, _)), _) => out.push(a),
            // No speed or RPM in this bucket: keep its middle sample for the others.
            _ => out.push((start + end - 1) / 2),
        }
    }
    out.push(n - 1);
    out
}

/// Timestamp for the sanitizer (RFC 3339, or the SQL shape `epoch_seconds` accepts).
fn sample_time(raw: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(raw) {
        return Some(dt.with_timezone(&chrono::Utc));
    }
    chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S%.f")
        .ok()
        .map(|n| n.and_utc())
}

/// Liquid-fuel signals as the fuel class allows them, mirroring the server's trip
/// fuel integral:
/// - `FULL_ELECTRIC` burns no liquid fuel, so fuel rate, tank level and the
///   mixture/trim signals are dropped (their panels, chips and the Fuel tab go
///   with them);
/// - `HYBRID` reports liquid L/h only while the engine turns: with RPM at 0 (or
///   missing) the rate is 0, whatever the adapter says — RPM 0 is a valid state
///   for a hybrid that is on, not a gap.
fn apply_fuel_class(points: &[TripPoint], fuel_class: &str) -> Vec<TripPoint> {
    let class = fuel_class.trim().to_ascii_uppercase();
    match class.as_str() {
        "FULL_ELECTRIC" => points
            .iter()
            .cloned()
            .map(|mut p| {
                p.fuel_consumption_rate = None;
                p.fuel_level_pct = None;
                p.short_term_fuel_trim_pct = None;
                p.long_term_fuel_trim_pct = None;
                p.lambda_cmd = None;
                p
            })
            .collect(),
        "HYBRID" => points
            .iter()
            .cloned()
            .map(|mut p| {
                if p.fuel_consumption_rate.is_some() && coalesce_rpm(&p).unwrap_or(0.0) <= 0.0 {
                    p.fuel_consumption_rate = Some(0.0);
                }
                p
            })
            .collect(),
        _ => points.to_vec(),
    }
}

/// Speed/RPM with isolated OBD spikes removed, for the map and the charts.
///
/// Runs the same `shared::telemetry_sanitize::sanitize_speed_rpm` pass the server
/// applies before trip graphs and analysis. Speeds arrive in display units, and the
/// sanitizer's limits are in km/h, so mph is converted for the pass and back.
/// Both speed (and both RPM) fields are overwritten so every `coalesce_*` reader
/// sees the cleaned value.
pub fn sanitize_trip_points(points: &[TripPoint], system: UnitSystem) -> Vec<TripPoint> {
    let to_kph = match system {
        UnitSystem::Metric => 1.0,
        UnitSystem::Us => KM_PER_MILE,
    };
    let mut out = points.to_vec();
    let mut index = Vec::with_capacity(points.len());
    let mut series = Vec::with_capacity(points.len());
    for (i, p) in points.iter().enumerate() {
        let Some(t) = sample_time(&p.recorded_at) else {
            continue;
        };
        index.push(i);
        series.push(SpeedRpmPoint {
            t,
            speed_kph: coalesce_speed(p).map(|v| v * to_kph),
            rpm: coalesce_rpm(p),
        });
    }
    sanitize_speed_rpm(&mut series);
    for (i, s) in index.into_iter().zip(series) {
        let p = &mut out[i];
        if p.vehicle_speed_kph.is_some() || p.engine_vel.is_some() {
            let v = s.speed_kph.map(|v| v / to_kph);
            p.vehicle_speed_kph = v;
            p.engine_vel = v;
        }
        if p.vehicle_engine_rpm.is_some() || p.engine_rpm.is_some() {
            p.vehicle_engine_rpm = s.rpm;
            p.engine_rpm = s.rpm;
        }
    }
    out
}

/// Null-aware EMA: gaps stay gaps and restart the filter after nulls.
fn ema_series(data: &[Option<f64>], span: f64) -> Vec<Option<f64>> {
    let alpha = 2.0 / (span.max(1.0) + 1.0);
    let mut out = Vec::with_capacity(data.len());
    let mut prev: Option<f64> = None;
    for v in data {
        match (*v, prev) {
            (None, _) => {
                out.push(None);
                prev = None;
            }
            (Some(x), None) => {
                out.push(Some(x));
                prev = Some(x);
            }
            (Some(x), Some(p)) => {
                let y = alpha * x + (1.0 - alpha) * p;
                out.push(Some(y));
                prev = Some(y);
            }
        }
    }
    out
}

fn maybe_smooth_series(data: &[Option<f64>], smooth: bool) -> Vec<Option<f64>> {
    if smooth {
        // Two-pass null-aware EMA: first kills high-frequency OBD noise, second
        // settles the trend. Raw mode skips this entirely.
        let once = ema_series(data, SMOOTH_SPAN);
        ema_series(&once, SMOOTH_SPAN_PASS2)
    } else {
        data.to_vec()
    }
}

fn mean_finite(vals: impl Iterator<Item = f64>) -> Option<f64> {
    let mut sum = 0.0;
    let mut n = 0usize;
    for v in vals {
        if v.is_finite() {
            sum += v;
            n += 1;
        }
    }
    if n == 0 { None } else { Some(sum / n as f64) }
}

fn max_finite(vals: impl Iterator<Item = f64>) -> Option<f64> {
    let mut m: Option<f64> = None;
    for v in vals {
        if !v.is_finite() {
            continue;
        }
        m = Some(match m {
            Some(cur) if cur >= v => cur,
            _ => v,
        });
    }
    m
}

fn min_finite(vals: impl Iterator<Item = f64>) -> Option<f64> {
    let mut m: Option<f64> = None;
    for v in vals {
        if !v.is_finite() {
            continue;
        }
        m = Some(match m {
            Some(cur) if cur <= v => cur,
            _ => v,
        });
    }
    m
}

fn last_finite(vals: impl Iterator<Item = f64>) -> Option<f64> {
    let mut last = None;
    for v in vals {
        if v.is_finite() {
            last = Some(v);
        }
    }
    last
}

fn load_category_filter() -> String {
    let default = "overview".to_string();
    let Some(win) = web_sys::window() else {
        return default;
    };
    let Ok(Some(storage)) = win.session_storage() else {
        return default;
    };
    match storage.get_item(CATEGORY_STORAGE_KEY) {
        Ok(Some(raw)) => {
            let key = raw.trim().to_ascii_lowercase();
            if CATEGORY_TABS.iter().any(|(k, _)| *k == key) {
                key
            } else {
                default
            }
        }
        _ => default,
    }
}

fn save_category_filter(key: &str) {
    let Some(win) = web_sys::window() else {
        return;
    };
    let Ok(Some(storage)) = win.session_storage() else {
        return;
    };
    let _ = storage.set_item(CATEGORY_STORAGE_KEY, key);
}

/// Wall-clock `HH:MM:SS` in the browser's timezone, like the trip title
/// (`pages::trips::pretty_started`); the raw timestamps are UTC.
fn time_labels(points: &[TripPoint]) -> Vec<String> {
    points
        .iter()
        .map(|p| {
            sample_time(&p.recorded_at)
                .map(|t| {
                    t.with_timezone(&chrono::Local)
                        .format("%H:%M:%S")
                        .to_string()
                })
                .unwrap_or_else(|| p.recorded_at.clone())
        })
        .collect()
}

fn coalesce_speed(p: &TripPoint) -> Option<f64> {
    p.vehicle_speed_kph.or(p.engine_vel)
}

fn coalesce_rpm(p: &TripPoint) -> Option<f64> {
    p.vehicle_engine_rpm.or(p.engine_rpm)
}

/// Economy inputs for the trailing-window integral: already-converted speed and
/// fuel rate stamped with the sample's epoch seconds.
fn economy_samples(points: &[TripPoint]) -> Vec<EconomySample> {
    points
        .iter()
        .map(|p| EconomySample {
            t_s: epoch_seconds(&p.recorded_at).unwrap_or(f64::NAN),
            speed: coalesce_speed(p),
            rate: p.fuel_consumption_rate,
        })
        .collect()
}

/// Epoch seconds from an API timestamp. RFC 3339 first, then the space-separated
/// SQL shape `time_labels` also tolerates.
fn epoch_seconds(raw: &str) -> Option<f64> {
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(raw) {
        return Some(dt.timestamp_millis() as f64 / 1000.0);
    }
    let naive = chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S%.f").ok()?;
    Some(naive.and_utc().timestamp_millis() as f64 / 1000.0)
}

/// Bucket a line series into ECharts candlestick OHLC: `[open, close, low, high]`.
/// Empty buckets use `"-"` (ECharts missing-data marker). JSON `null` crashes
/// candlestick `getInitialData` (`can't access property "value", t is null`).
fn series_to_ohlc(data: &[Option<f64>], bucket: usize) -> Vec<serde_json::Value> {
    let bucket = bucket.max(1);
    let mut out = Vec::with_capacity(data.len().div_ceil(bucket));
    for chunk in data.chunks(bucket) {
        let vals: Vec<f64> = chunk.iter().filter_map(|v| *v).collect();
        if vals.is_empty() {
            out.push(serde_json::json!("-"));
            continue;
        }
        let open = round2(vals[0]);
        let close = round2(*vals.last().unwrap());
        let mut low = vals[0];
        let mut high = vals[0];
        for v in &vals[1..] {
            if *v < low {
                low = *v;
            }
            if *v > high {
                high = *v;
            }
        }
        out.push(serde_json::json!([open, close, round2(low), round2(high)]));
    }
    out
}

fn bucket_labels(labels: &[String], bucket: usize) -> Vec<String> {
    let bucket = bucket.max(1);
    labels
        .chunks(bucket)
        .map(|c| c.last().cloned().unwrap_or_default())
        .collect()
}

fn bucket_times(times: &[String], bucket: usize) -> Vec<String> {
    let bucket = bucket.max(1);
    times
        .chunks(bucket)
        .map(|c| c.last().cloned().unwrap_or_default())
        .collect()
}

fn mixture_bucket_size(n: usize) -> usize {
    if n <= MIXTURE_CANDLE_TARGET {
        1
    } else {
        n.div_ceil(MIXTURE_CANDLE_TARGET)
    }
}

/// Reads a design-system custom property off `<html>` so ECharts (which draws to
/// canvas and therefore cannot use CSS variables) paints with the same palette as
/// the rest of the app — and follows the light/dark switch instead of staying
/// permanently dark. Falls back to the dark value if the property is unreadable.
fn css_var(name: &str, fallback: &str) -> String {
    // Host-side unit tests have no DOM, and touching `window` there panics.
    if !cfg!(target_arch = "wasm32") {
        return fallback.to_string();
    }
    web_sys::window()
        .and_then(|w| {
            let doc = w.document()?;
            let el = doc.document_element()?;
            let style = w.get_computed_style(&el).ok()??;
            style.get_property_value(name).ok()
        })
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| fallback.to_string())
}

/// Resolved chart chrome for the active theme. Built per render (cheap: a handful
/// of computed-style reads) rather than cached, so a theme flip mid-session
/// repaints correctly.
pub(crate) struct ChartTheme {
    pub ink: String,
    pub muted: String,
    pub border: String,
    axis_pointer: String,
    pub tooltip_bg: String,
    pub accent: String,
    accent_soft: String,
    pub grid_line: String,
    pub series: Vec<String>,
}

pub(crate) fn chart_theme() -> ChartTheme {
    let series = [
        ("--color-chart-series-1", "#5a9aff"),
        ("--color-chart-series-2", "#ffb545"),
        ("--color-chart-series-3", "#3ddc84"),
        ("--color-chart-series-4", "#b98cff"),
        ("--color-chart-series-5", "#37d9e8"),
        ("--color-chart-series-6", "#ff7ac0"),
    ]
    .iter()
    .map(|(n, f)| css_var(n, f))
    .collect();

    ChartTheme {
        ink: css_var("--color-fg-ink", "#f1f4f9"),
        muted: css_var("--color-fg-muted", "#838da3"),
        border: css_var("--color-border-strong", "rgba(160,178,214,0.20)"),
        axis_pointer: css_var("--color-fg-muted", "#838da3"),
        tooltip_bg: css_var("--color-bg-surface-overlay", "#1d212c"),
        accent: css_var("--color-accent", "#5a9aff"),
        accent_soft: css_var("--color-accent-soft", "rgba(90,154,255,0.14)"),
        grid_line: css_var("--color-border-default", "rgba(160,178,214,0.10)"),
        series,
    }
}

fn shared_chart_chrome(
    use_right: bool,
    boundary_gap: bool,
) -> (
    serde_json::Value,
    serde_json::Value,
    serde_json::Value,
    Vec<serde_json::Value>,
) {
    let th = chart_theme();
    // Title lives in HTML panel chrome — keep plot area for data.
    let tooltip = serde_json::json!({
        "trigger": "axis",
        "axisPointer": {
            "type": "line",
            "snap": true,
            "lineStyle": { "color": th.axis_pointer, "width": 1 },
            "label": { "show": false }
        },
        "backgroundColor": th.tooltip_bg,
        "borderColor": th.border,
        "borderWidth": 1,
        "padding": [8, 10],
        "extraCssText": "border-radius:12px;box-shadow:0 12px 32px -12px rgba(0,0,0,0.55);backdrop-filter:blur(6px);",
        "textStyle": { "color": th.ink, "fontSize": 12, "fontFamily": CHART_FONT_NUM }
    });
    let legend = serde_json::json!({
        "top": 6,
        "right": 8,
        "left": 8,
        "orient": "horizontal",
        "align": "left",
        "itemGap": 12,
        "itemWidth": 14,
        "itemHeight": 8,
        "padding": [2, 4, 2, 4],
        "textStyle": { "color": th.muted, "fontSize": 11 },
        "type": "scroll",
        "pageIconColor": th.muted,
        "pageTextStyle": { "color": th.muted }
    });
    let grid = serde_json::json!({
        "left": 62,
        "right": if use_right { 62 } else { 28 },
        "top": 42,
        "bottom": 58,
        "containLabel": false
    });
    // Wheel zoom disabled (user request). Slider + drag-pan still work; zoom range is
    // shared across panels in JS without echarts.connect tooltips.
    let data_zoom = vec![
        serde_json::json!({
            "type": "inside",
            "xAxisIndex": 0,
            "start": 0,
            "end": 100,
            "zoomOnMouseWheel": false,
            "moveOnMouseWheel": false,
            "moveOnMouseMove": true,
            "preventDefaultMouseMove": false
        }),
        serde_json::json!({
            "type": "slider",
            "xAxisIndex": 0,
            "height": 18,
            "bottom": 8,
            "borderColor": th.border,
            "fillerColor": th.accent_soft,
            "handleStyle": { "color": th.accent },
            "moveHandleStyle": { "color": th.accent },
            "textStyle": { "color": th.muted },
            "dataBackground": {
                "lineStyle": { "color": th.accent },
                "areaStyle": { "color": th.accent_soft }
            }
        }),
    ];
    let _ = boundary_gap;
    (tooltip, legend, grid, data_zoom)
}

/// Color for a Y-axis from the first series bound to that axis (palette index).
/// Left axis falls back to the first series when everything shares one axis;
/// otherwise muted slate if nothing is bound.
fn y_axis_series_color(series: &[ChartSeriesSpec], colors: &[&str], axis_idx: i32) -> String {
    let by_axis = series
        .iter()
        .enumerate()
        .find(|(_, s)| s.y_axis_index == axis_idx);
    let pick = if axis_idx == 0 {
        by_axis.or_else(|| series.iter().enumerate().next())
    } else {
        by_axis
    };
    pick.map(|(i, _)| colors[i % colors.len()].to_string())
        .unwrap_or_else(|| css_var("--color-fg-muted", "#838da3"))
}

fn build_option(
    labels: &[String],
    times: &[String],
    series: &[ChartSeriesSpec],
    y_left_name: &str,
    y_right_name: Option<&str>,
    line_smooth: f64,
) -> serde_json::Value {
    let th = chart_theme();
    let colors: Vec<&str> = th.series.iter().map(|s| s.as_str()).collect();
    let use_right = y_right_name.is_some() && series.iter().any(|s| s.y_axis_index == 1);
    let (tooltip, legend, grid, data_zoom) = shared_chart_chrome(use_right, false);

    // Match axis chrome (name, ticks, line) to the primary series on that axis so
    // dual-axis panels are readable at a glance without hunting the legend.
    let left_color = y_axis_series_color(series, &colors, 0);
    let right_color = y_axis_series_color(series, &colors, 1);

    // Axis unit names sit mid-axis so they never collide with clickable legend items.
    let mut y_axis = vec![serde_json::json!({
        "type": "value",
        "name": y_left_name,
        "nameLocation": "middle",
        "nameGap": 46,
        "nameRotate": 90,
        "nameTextStyle": { "color": left_color, "fontSize": 11, "fontFamily": CHART_FONT_UI, "padding": [0, 0, 0, 0] },
        "splitLine": { "lineStyle": { "color": th.grid_line } },
        "axisLabel": { "color": left_color, "hideOverlap": true, "fontFamily": CHART_FONT_NUM },
        "axisLine": { "show": true, "lineStyle": { "color": left_color } },
        "axisTick": { "lineStyle": { "color": left_color } },
        "scale": true
    })];
    if use_right {
        y_axis.push(serde_json::json!({
            "type": "value",
            "name": y_right_name.unwrap_or(""),
            "nameLocation": "middle",
            "nameGap": 46,
            "nameRotate": 90,
            "nameTextStyle": { "color": right_color, "fontSize": 11, "fontFamily": CHART_FONT_UI },
            "splitLine": { "show": false },
            "axisLabel": { "color": right_color, "hideOverlap": true, "fontFamily": CHART_FONT_NUM },
            "axisLine": { "show": true, "lineStyle": { "color": right_color } },
            "axisTick": { "lineStyle": { "color": right_color } },
            "scale": true
        }));
    }

    let series_json: Vec<serde_json::Value> = series
        .iter()
        .enumerate()
        .map(|(idx, s)| {
            let color = colors[idx % colors.len()];
            let mut obj = serde_json::json!({
                "name": s.name,
                "type": "line",
                "smooth": line_smooth,
                "showSymbol": false,
                "connectNulls": false,
                "animation": false,
                "yAxisIndex": if use_right { s.y_axis_index } else { 0 },
                "data": round_series_2dp(&s.data),
                "lineStyle": { "width": 2, "color": color },
                "itemStyle": { "color": color }
            });
            if s.area {
                obj.as_object_mut().unwrap().insert(
                    "areaStyle".into(),
                    serde_json::json!({
                        "color": {
                            "type": "linear",
                            "x": 0, "y": 0, "x2": 0, "y2": 1,
                            "colorStops": [
                                { "offset": 0, "color": format!("{color}55") },
                                { "offset": 1, "color": format!("{color}05") }
                            ]
                        }
                    }),
                );
            }
            obj
        })
        .collect();

    serde_json::json!({
        "backgroundColor": "transparent",
        "animation": false,
        "color": colors,
        "textStyle": { "fontFamily": CHART_FONT_UI },
        "tooltip": tooltip,
        "legend": legend,
        "grid": grid,
        "dataZoom": data_zoom,
        "xAxis": {
            "type": "category",
            "data": labels,
            "boundaryGap": false,
            "axisPointer": { "show": true },
            "axisLabel": { "color": th.muted, "hideOverlap": true, "fontSize": 10, "fontFamily": CHART_FONT_NUM },
            "axisLine": { "lineStyle": { "color": th.border } },
            "axisTick": { "show": false }
        },
        "yAxis": y_axis,
        "series": series_json,
        // Stripped in JS before setOption; used for map↔chart time sync.
        "__times": times
    })
}

/// Mixture & trims: STFT/LTFT as time-bucketed candlesticks + lambda line.
/// Green band marks the healthy ±10% trim window.
fn build_mixture_option(
    labels: &[String],
    times: &[String],
    series: &[ChartSeriesSpec],
    line_smooth: f64,
) -> serde_json::Value {
    let mth = chart_theme();
    let bucket = mixture_bucket_size(labels.len().max(times.len()));
    let x_labels = bucket_labels(labels, bucket);
    let x_times = bucket_times(times, bucket);

    let stft = series.iter().find(|s| s.name.starts_with("STFT"));
    let ltft = series.iter().find(|s| s.name.starts_with("LTFT"));
    let lambda = series
        .iter()
        .find(|s| s.name.to_ascii_lowercase().contains("lambda"));

    let use_right = lambda.map(|s| series_has_data(&s.data)).unwrap_or(false);
    let (_tooltip, legend, grid, data_zoom) = shared_chart_chrome(use_right, true);

    // Match axis chrome to the primary series on each side (STFT green / lambda violet).
    const TRIM_AXIS_COLOR: &str = "#22c55e";
    const LAMBDA_AXIS_COLOR: &str = "#a78bfa";
    let band = FUEL_TRIM_HEALTHY_PCT;
    let y_axis = {
        let mut axes = vec![serde_json::json!({
            "type": "value",
            "name": t("chart.trim_axis"),
            "nameLocation": "middle",
            "nameGap": 46,
            "nameRotate": 90,
            "nameTextStyle": { "color": TRIM_AXIS_COLOR, "fontSize": 11, "fontFamily": CHART_FONT_UI },
            "splitLine": { "lineStyle": { "color": mth.grid_line } },
            "axisLabel": { "color": TRIM_AXIS_COLOR, "hideOverlap": true, "fontFamily": CHART_FONT_NUM },
            "axisLine": { "show": true, "lineStyle": { "color": TRIM_AXIS_COLOR } },
            "axisTick": { "lineStyle": { "color": TRIM_AXIS_COLOR } },
            // Do NOT set min/max to JSON null — ECharts expects a number or omit.
            "scale": true
        })];
        if use_right {
            axes.push(serde_json::json!({
                "type": "value",
                "name": "λ",
                "nameLocation": "middle",
                "nameGap": 46,
                "nameRotate": 90,
                "nameTextStyle": { "color": LAMBDA_AXIS_COLOR, "fontSize": 11, "fontFamily": CHART_FONT_UI },
                "splitLine": { "show": false },
                "axisLabel": { "color": LAMBDA_AXIS_COLOR, "hideOverlap": true, "fontFamily": CHART_FONT_NUM },
                "axisLine": { "show": true, "lineStyle": { "color": LAMBDA_AXIS_COLOR } },
                "axisTick": { "lineStyle": { "color": LAMBDA_AXIS_COLOR } },
                "scale": true
            }));
        }
        axes
    };

    let healthy_mark_area = serde_json::json!({
        "silent": true,
        "animation": false,
        "itemStyle": { "color": "rgba(34, 197, 94, 0.10)" },
        "data": [[
            { "yAxis": -band },
            { "yAxis": band }
        ]]
    });
    let healthy_mark_line = serde_json::json!({
        "silent": true,
        "animation": false,
        "symbol": "none",
        "label": {
            "show": true,
            "formatter": t("chart.healthy_band"),
            "color": "#86efac",
            "fontSize": 10,
            "position": "insideEndTop"
        },
        "lineStyle": { "color": "rgba(34, 197, 94, 0.55)", "type": "dashed", "width": 1 },
        "data": [
            { "yAxis": band },
            { "yAxis": -band }
        ]
    });

    let mut series_json: Vec<serde_json::Value> = Vec::new();

    if let Some(s) = stft
        && series_has_data(&s.data)
    {
        series_json.push(serde_json::json!({
            "name": "STFT (%)",
            "type": "candlestick",
            "yAxisIndex": 0,
            "animation": false,
            "barMaxWidth": 10,
            "itemStyle": {
                "color": "#22c55e",
                "color0": "#ef4444",
                "borderColor": "#16a34a",
                "borderColor0": "#dc2626"
            },
            "data": series_to_ohlc(&s.data, bucket),
            "markArea": healthy_mark_area,
            "markLine": healthy_mark_line
        }));
    }

    if let Some(s) = ltft
        && series_has_data(&s.data)
    {
        // LTFT usually moves slowly — still show as candles so high/low of the
        // window is obvious when learned trim drifts outside healthy band.
        series_json.push(serde_json::json!({
            "name": "LTFT (%)",
            "type": "candlestick",
            "yAxisIndex": 0,
            "animation": false,
            "barMaxWidth": 10,
            "itemStyle": {
                "color": "#38bdf8",
                "color0": "#f97316",
                "borderColor": "#0ea5e9",
                "borderColor0": "#ea580c"
            },
            "data": series_to_ohlc(&s.data, bucket)
        }));
    }

    if let Some(s) = lambda
        && series_has_data(&s.data)
    {
        let lambda_data: Vec<serde_json::Value> = s
            .data
            .chunks(bucket.max(1))
            .map(|chunk| {
                // last non-null in bucket; "-" = gap (safer than JSON null for some series)
                chunk
                    .iter()
                    .rev()
                    .find_map(|v| *v)
                    .map(|v| serde_json::json!(round2(v)))
                    .unwrap_or_else(|| serde_json::json!("-"))
            })
            .collect();
        series_json.push(serde_json::json!({
            "name": t("chart.lambda_cmd"),
            "type": "line",
            "yAxisIndex": if use_right { 1 } else { 0 },
            "smooth": line_smooth,
            "showSymbol": false,
            "connectNulls": false,
            "animation": false,
            "data": lambda_data,
            "lineStyle": { "width": 2, "color": "#a78bfa" },
            "itemStyle": { "color": "#a78bfa" }
        }));
    }

    serde_json::json!({
        "backgroundColor": "transparent",
        "animation": false,
        "color": ["#22c55e", "#38bdf8", "#a78bfa"],
        "textStyle": { "fontFamily": CHART_FONT_UI },
        "tooltip": {
            "trigger": "axis",
            "axisPointer": {
                "type": "shadow",
                "snap": true,
                "shadowStyle": { "color": "rgba(148,163,184,0.12)" },
                "label": { "show": false }
            },
            "backgroundColor": mth.tooltip_bg,
            "borderColor": mth.border,
            "borderWidth": 1,
            "extraCssText": "border-radius:12px;box-shadow:0 12px 32px -12px rgba(0,0,0,0.55);",
            "textStyle": { "color": mth.ink, "fontSize": 12, "fontFamily": CHART_FONT_NUM }
        },
        "legend": legend,
        "grid": grid,
        "dataZoom": data_zoom,
        "xAxis": {
            "type": "category",
            "data": x_labels,
            // Candles need a gap between categories.
            "boundaryGap": true,
            "axisPointer": { "show": true },
            "axisLabel": { "color": mth.muted, "hideOverlap": true, "fontSize": 10, "fontFamily": CHART_FONT_NUM },
            "axisLine": { "lineStyle": { "color": mth.border } },
            "axisTick": { "show": false }
        },
        "yAxis": y_axis,
        "series": series_json,
        "__times": x_times
    })
}

#[component]
fn TelemetryChart(
    chart_id: String,
    labels: Vec<String>,
    times: Vec<String>,
    series: Vec<ChartSeriesSpec>,
    y_left_name: String,
    y_right_name: Option<String>,
    kind: PanelKind,
    line_smooth: f64,
    trip_key: String,
) -> impl IntoView {
    let el_id = chart_id.clone();
    let el_id_dispose = chart_id.clone();
    let labels_c = labels.clone();
    let times_c = times.clone();
    let series_c = series.clone();
    let y_left_c = y_left_name.clone();
    let y_right_c = y_right_name.clone();

    let theme = crate::components::use_theme();

    Effect::new(move |_| {
        // Subscribe to the theme so a light/dark flip repaints the canvas with
        // the new palette (ECharts draws to canvas; CSS variables can't reach it)
        // and re-creates the instance with the matching ECharts base theme.
        let app_theme = match theme.theme.get() {
            crate::components::theme::Theme::Dark => "dark",
            crate::components::theme::Theme::Light => "light",
        };
        if series_c.is_empty() || labels_c.is_empty() {
            return;
        }
        let option = match kind {
            PanelKind::MixtureCandles => {
                build_mixture_option(&labels_c, &times_c, &series_c, line_smooth)
            }
            PanelKind::Lines => build_option(
                &labels_c,
                &times_c,
                &series_c,
                &y_left_c,
                y_right_c.as_deref(),
                line_smooth,
            ),
        };
        let mut option = option;
        if let Some(obj) = option.as_object_mut() {
            // Stripped in JS; resets the shared zoom/selection when the trip changes.
            obj.insert("__tripKey".into(), trip_key.clone().into());
        }
        if let Ok(s) = serde_json::to_string(&option) {
            renderTelemetryChart(&el_id, &s, app_theme);
        }
    });

    on_cleanup(move || {
        disposeTelemetryChart(&el_id_dispose);
    });

    view! { <div id=chart_id class="chart chart-tall"></div> }
}

fn filter_panels(mut panels: Vec<PanelDef>) -> Vec<PanelDef> {
    panels.retain(|p| p.series.iter().any(|s| series_has_data(&s.data)));
    for p in &mut panels {
        p.series.retain(|s| series_has_data(&s.data));
        // A right axis with nothing plotted on it is noise.
        if !p.series.iter().any(|s| s.y_axis_index == 1) {
            p.y_right = None;
        }
        // No accelerator data (most adapters): the title must not promise a pedal.
        if p.id == "drive-speed" && p.series.len() == 1 {
            p.title = t("chart.speed");
            p.blurb = t("chart.speed_blurb");
        }
    }
    panels
}

fn apply_smooth_to_panels(panels: &mut [PanelDef], smooth: bool) {
    for p in panels.iter_mut() {
        match p.kind {
            PanelKind::Lines => {
                for s in p.series.iter_mut() {
                    s.data = maybe_smooth_series(&s.data, smooth);
                }
            }
            PanelKind::MixtureCandles => {
                // Candles stay bucketed; only the lambda line follows Smooth/Raw.
                for s in p.series.iter_mut() {
                    if s.name.to_ascii_lowercase().contains("lambda") {
                        s.data = maybe_smooth_series(&s.data, smooth);
                    }
                }
            }
        }
    }
}

#[derive(Clone, PartialEq)]
struct SignalChip {
    label: String,
    value: String,
}

fn build_signal_chips(
    raw: &[TripPoint],
    prefs: &crate::units::UnitPrefs,
    trip_economy: Option<f64>,
) -> Vec<SignalChip> {
    let mut chips = Vec::new();
    let speeds: Vec<f64> = raw.iter().filter_map(coalesce_speed).collect();
    if let (Some(avg), Some(max)) = (
        mean_finite(speeds.iter().copied()),
        max_finite(speeds.iter().copied()),
    ) {
        chips.push(SignalChip {
            label: t("chart.chip_speed").into(),
            value: tf(
                "chart.chip_speed_value",
                &[
                    ("avg", &num(avg, 0)),
                    ("max", &num(max, 0)),
                    ("unit", &prefs.labels.speed),
                ],
            ),
        });
    }
    if let Some(peak) = max_finite(raw.iter().filter_map(coalesce_rpm)) {
        chips.push(SignalChip {
            label: "RPM".into(),
            value: tf("chart.chip_rpm_value", &[("v", &num(peak, 0))]),
        });
    }
    if let Some(avg_rate) = mean_finite(raw.iter().filter_map(|p| p.fuel_consumption_rate)) {
        chips.push(SignalChip {
            label: t("chart.chip_fuel_rate").into(),
            value: format!("{} {}", num(avg_rate, 2), prefs.labels.fuel_rate),
        });
    }
    let trip_integral = integrated_economy(&economy_samples(raw), prefs.system);
    if let Some(avg_eco) = headline_economy(trip_economy, trip_integral) {
        chips.push(SignalChip {
            label: t("common.economy").into(),
            value: format!("{} {}", num(avg_eco, 1), prefs.labels.fuel_economy),
        });
    }
    let coolants: Vec<f64> = raw.iter().filter_map(|p| p.engine_coolant_temp_c).collect();
    if let (Some(last), Some(max)) = (
        last_finite(coolants.iter().copied()),
        max_finite(coolants.iter().copied()),
    ) {
        chips.push(SignalChip {
            label: t("chart.chip_coolant").into(),
            value: tf(
                "chart.chip_coolant_value",
                &[("last", &num(last, 0)), ("max", &num(max, 0))],
            ),
        });
    }
    let volts: Vec<f64> = raw
        .iter()
        .filter_map(|p| p.control_module_voltage)
        .collect();
    if let (Some(min_v), Some(max_v)) = (
        min_finite(volts.iter().copied()),
        max_finite(volts.iter().copied()),
    ) {
        chips.push(SignalChip {
            label: t("chart.chip_voltage").into(),
            value: format!("{}–{} V", num(min_v, 1), num(max_v, 1)),
        });
    }
    chips
}

/// Sectioned trip telemetry charts built from full OBD point payloads.
#[component]
pub fn TripTelemetryDashboard(
    points: Signal<Vec<TripPoint>>,
    #[prop(optional)] trip_economy: Option<Signal<Option<f64>>>,
    /// Trip fuel class (`fuel_class_snapshot`); empty behaves like GASOLINE.
    #[prop(optional)]
    fuel_class: Option<Signal<String>>,
) -> impl IntoView {
    let prefs = use_unit_prefs();
    let smooth = RwSignal::new(true);
    let category = RwSignal::new(load_category_filter());
    let points = Memo::new(move |_| {
        let class = fuel_class.map(|c| c.get()).unwrap_or_default();
        points.with(|pts| apply_fuel_class(pts, &class))
    });

    let chips = Memo::new(move |_| {
        let unit_prefs = prefs.get();
        let trip_eco = trip_economy.and_then(|s| s.get());
        points.with(|raw| {
            if raw.is_empty() {
                Vec::new()
            } else {
                build_signal_chips(raw, &unit_prefs, trip_eco)
            }
        })
    });

    let model = Memo::new(move |_| {
        // Series names, titles and blurbs are translated here; a language change
        // rebuilds the model (and, through the keys below, the charts).
        let locale = crate::i18n::locale();
        let unit_prefs = prefs.get();
        let system = unit_prefs.system;
        let ul = &unit_prefs.labels;
        let want_smooth = smooth.get();
        // Read in place: `get()` would clone up to 2,000 points on every rebuild.
        let (pts, has_obd, trip_key) = points.with(|raw| {
            let has_obd = raw.iter().any(|p| {
                coalesce_speed(p).is_some()
                    || coalesce_rpm(p).is_some()
                    || p.fuel_consumption_rate.is_some()
                    || p.engine_load_pct.is_some()
                    || p.absolute_engine_load_pct.is_some()
                    || p.short_term_fuel_trim_pct.is_some()
                    || p.long_term_fuel_trim_pct.is_some()
                    || p.fuel_level_pct.is_some()
                    || p.accelerator_pedal_pct.is_some()
                    || p.ambient_air_temp_c.is_some()
                    || p.odometer_value_km.is_some()
                    || p.engine_coolant_temp_c.is_some()
                    || p.manifold_absolute_pressure_kpa.is_some()
                    || p.control_module_voltage.is_some()
                    || p.engine_on_time.is_some()
                    || p.lambda_cmd.is_some()
                    || p.atmospheric_pressure.is_some()
                    || p.intake_air_temperature.is_some()
                    || p.mass_air_flow.is_some()
            });
            let trip_key = format!(
                "{}|{}|{}",
                raw.first().map(|p| p.recorded_at.as_str()).unwrap_or(""),
                raw.last().map(|p| p.recorded_at.as_str()).unwrap_or(""),
                raw.len()
            );
            (downsample_points(raw, 1200), has_obd, trip_key)
        });
        if pts.is_empty() {
            return None;
        }
        let labels = time_labels(&pts);
        let times: Vec<String> = pts.iter().map(|p| p.recorded_at.clone()).collect();

        let speed: Vec<_> = pts.iter().map(coalesce_speed).collect();
        let rpm: Vec<_> = pts.iter().map(coalesce_rpm).collect();
        let pedal: Vec<_> = pts.iter().map(|p| p.accelerator_pedal_pct).collect();
        let gps_acc: Vec<_> = pts
            .iter()
            .map(|p| {
                if p.gps_acc_m >= 0.0 {
                    Some(p.gps_acc_m)
                } else {
                    None
                }
            })
            .collect();
        let load: Vec<_> = pts.iter().map(|p| p.engine_load_pct).collect();
        let abs_load: Vec<_> = pts.iter().map(|p| p.absolute_engine_load_pct).collect();
        let maf: Vec<_> = pts.iter().map(|p| p.mass_air_flow).collect();
        let map_kpa: Vec<_> = pts
            .iter()
            .map(|p| p.manifold_absolute_pressure_kpa)
            .collect();
        let fuel_rate: Vec<_> = pts.iter().map(|p| p.fuel_consumption_rate).collect();
        let fuel_level: Vec<_> = pts.iter().map(|p| p.fuel_level_pct).collect();
        let stft: Vec<_> = pts.iter().map(|p| p.short_term_fuel_trim_pct).collect();
        let ltft: Vec<_> = pts.iter().map(|p| p.long_term_fuel_trim_pct).collect();
        let lambda: Vec<_> = pts.iter().map(|p| p.lambda_cmd).collect();
        // Economy is integrated over a trailing window, not divided point-wise:
        // `rate / speed` is unbounded at crawl speeds and undefined at a stop, which
        // is what broke this series into spiky, disconnected segments.
        let economy = windowed_economy_series(&economy_samples(&pts), system, ECONOMY_WINDOW_S);
        let coolant: Vec<_> = pts.iter().map(|p| p.engine_coolant_temp_c).collect();
        let iat: Vec<_> = pts.iter().map(|p| p.intake_air_temperature).collect();
        let ambient: Vec<_> = pts.iter().map(|p| p.ambient_air_temp_c).collect();
        let voltage: Vec<_> = pts.iter().map(|p| p.control_module_voltage).collect();
        let atm: Vec<_> = pts.iter().map(|p| p.atmospheric_pressure).collect();

        let mut sections: Vec<(
            &'static str,
            &'static str,
            &'static str,
            &'static str,
            Vec<PanelDef>,
        )> = Vec::new();

        let mut drive = filter_panels(vec![
            PanelDef {
                id: "drive-speed",
                title: t("chart.speed_pedal"),
                blurb: t("chart.speed_pedal_blurb"),
                primary: true,
                y_left: ul.speed.to_string(),
                y_right: Some("%".to_string()),
                kind: PanelKind::Lines,
                series: vec![
                    ChartSeriesSpec {
                        name: tf("chart.speed_unit", &[("unit", &ul.speed)]),
                        data: speed.clone(),
                        y_axis_index: 0,
                        area: true,
                    },
                    ChartSeriesSpec {
                        name: t("chart.accelerator").to_string(),
                        data: pedal,
                        y_axis_index: 1,
                        area: false,
                    },
                ],
            },
            PanelDef {
                id: "drive-gps",
                title: t("chart.gps_accuracy"),
                blurb: t("chart.gps_accuracy_blurb"),
                primary: false,
                y_left: "m".to_string(),
                y_right: None,
                kind: PanelKind::Lines,
                series: vec![ChartSeriesSpec {
                    name: t("chart.gps_accuracy_m").to_string(),
                    data: gps_acc,
                    y_axis_index: 0,
                    area: true,
                }],
            },
        ]);
        apply_smooth_to_panels(&mut drive, want_smooth);
        if !drive.is_empty() {
            sections.push((
                t("chart.drive_dynamics"),
                "path",
                "drive",
                t("chart.drive_blurb"),
                drive,
            ));
        }

        let mut engine = filter_panels(vec![
            PanelDef {
                id: "engine-rpm-load",
                title: t("chart.rpm_load"),
                blurb: t("chart.rpm_load_blurb"),
                primary: true,
                y_left: "RPM".to_string(),
                y_right: Some("%".to_string()),
                kind: PanelKind::Lines,
                series: vec![
                    ChartSeriesSpec {
                        name: "RPM".to_string(),
                        data: rpm,
                        y_axis_index: 0,
                        area: true,
                    },
                    ChartSeriesSpec {
                        name: t("chart.engine_load").to_string(),
                        data: load,
                        y_axis_index: 1,
                        area: false,
                    },
                    ChartSeriesSpec {
                        name: t("chart.abs_load").to_string(),
                        data: abs_load,
                        y_axis_index: 1,
                        area: false,
                    },
                ],
            },
            PanelDef {
                id: "engine-air",
                title: t("chart.airflow"),
                blurb: t("chart.airflow_blurb"),
                primary: false,
                y_left: "g/s".to_string(),
                y_right: Some("kPa".to_string()),
                kind: PanelKind::Lines,
                series: vec![
                    ChartSeriesSpec {
                        name: "MAF (g/s)".to_string(),
                        data: maf,
                        y_axis_index: 0,
                        area: true,
                    },
                    ChartSeriesSpec {
                        name: "MAP (kPa)".to_string(),
                        data: map_kpa.clone(),
                        y_axis_index: 1,
                        area: false,
                    },
                ],
            },
        ]);
        apply_smooth_to_panels(&mut engine, want_smooth);
        if !engine.is_empty() {
            sections.push((
                t("chart.cat_engine"),
                "cpu",
                "engine",
                t("chart.engine_blurb"),
                engine,
            ));
        }

        let mut fuel = filter_panels(vec![
            PanelDef {
                id: "fuel-rate",
                title: t("chart.fuel_rate_economy"),
                blurb: t("chart.fuel_rate_blurb"),
                primary: true,
                y_left: ul.fuel_rate.to_string(),
                y_right: Some(ul.fuel_economy.to_string()),
                kind: PanelKind::Lines,
                series: vec![
                    ChartSeriesSpec {
                        name: tf("chart.fuel_rate_unit", &[("unit", &ul.fuel_rate)]),
                        data: fuel_rate,
                        y_axis_index: 0,
                        area: true,
                    },
                    ChartSeriesSpec {
                        name: tf("chart.economy_unit", &[("unit", &ul.fuel_economy)]),
                        data: economy,
                        y_axis_index: 1,
                        area: false,
                    },
                ],
            },
            PanelDef {
                id: "fuel-mixture",
                title: t("chart.mixture"),
                blurb: t("chart.mixture_blurb"),
                primary: true,
                y_left: "%".to_string(),
                y_right: Some("λ".to_string()),
                kind: PanelKind::MixtureCandles,
                series: vec![
                    ChartSeriesSpec {
                        name: "STFT (%)".to_string(),
                        data: stft,
                        y_axis_index: 0,
                        area: false,
                    },
                    ChartSeriesSpec {
                        name: "LTFT (%)".to_string(),
                        data: ltft,
                        y_axis_index: 0,
                        area: false,
                    },
                    ChartSeriesSpec {
                        // Spanish keeps "lambda" in the name: the mixture chart
                        // finds this series by it.
                        name: t("chart.lambda_cmd").to_string(),
                        data: lambda,
                        y_axis_index: 1,
                        area: true,
                    },
                ],
            },
            PanelDef {
                id: "fuel-level",
                title: t("chart.fuel_level"),
                blurb: t("chart.fuel_level_blurb"),
                primary: false,
                y_left: "%".to_string(),
                y_right: None,
                kind: PanelKind::Lines,
                series: vec![ChartSeriesSpec {
                    name: t("chart.fuel_level_pct").to_string(),
                    data: fuel_level,
                    y_axis_index: 0,
                    area: true,
                }],
            },
        ]);
        apply_smooth_to_panels(&mut fuel, want_smooth);
        if !fuel.is_empty() {
            sections.push((
                t("chart.fuel_mixture"),
                "drop",
                "fuel",
                t("chart.fuel_blurb"),
                fuel,
            ));
        }

        let mut thermal = filter_panels(vec![
            PanelDef {
                id: "thermal-temps",
                title: t("chart.temperatures"),
                blurb: t("chart.temperatures_blurb"),
                primary: false,
                y_left: "°C".to_string(),
                y_right: None,
                kind: PanelKind::Lines,
                series: vec![
                    ChartSeriesSpec {
                        name: t("chart.coolant_c").to_string(),
                        data: coolant,
                        y_axis_index: 0,
                        area: true,
                    },
                    ChartSeriesSpec {
                        name: t("chart.intake_c").to_string(),
                        data: iat,
                        y_axis_index: 0,
                        area: false,
                    },
                    ChartSeriesSpec {
                        name: t("chart.ambient_c").to_string(),
                        data: ambient,
                        y_axis_index: 0,
                        area: false,
                    },
                ],
            },
            PanelDef {
                id: "thermal-elec",
                title: t("chart.electrical"),
                blurb: t("chart.electrical_blurb"),
                primary: false,
                y_left: "V".to_string(),
                y_right: Some("kPa".to_string()),
                kind: PanelKind::Lines,
                series: vec![
                    ChartSeriesSpec {
                        name: t("chart.module_voltage").to_string(),
                        data: voltage,
                        y_axis_index: 0,
                        area: true,
                    },
                    ChartSeriesSpec {
                        name: "MAP (kPa)".to_string(),
                        data: map_kpa,
                        y_axis_index: 1,
                        area: false,
                    },
                    ChartSeriesSpec {
                        name: t("chart.atmospheric").to_string(),
                        data: atm,
                        y_axis_index: 1,
                        area: false,
                    },
                ],
            },
        ]);
        apply_smooth_to_panels(&mut thermal, want_smooth);
        if !thermal.is_empty() {
            sections.push((
                t("chart.thermal_electrical"),
                "lightning",
                "thermal",
                t("chart.thermal_blurb"),
                thermal,
            ));
        }

        let line_smooth = if want_smooth { LINE_SMOOTH_VISUAL } else { 0.0 };
        Some((
            labels,
            times,
            sections,
            has_obd,
            line_smooth,
            trip_key,
            locale,
        ))
    });

    view! {
        <div class="telemetry-dashboard">
            {move || {
                match model.get() {
                    None => view! {
                        <div class="empty-state compact">
                            <Icon name="chart-line" size=IconSize::Lg color=IconColor::Accent />
                            <div>{tr!("chart.no_samples")}</div>
                        </div>
                    }.into_any(),
                    Some((_, _, sections, _, _, _, _)) if sections.is_empty() => view! {
                        <div class="empty-state compact">
                            <Icon name="chart-line" size=IconSize::Lg color=IconColor::Accent />
                            <div>{tr!("chart.no_chartable")}</div>
                        </div>
                    }.into_any(),
                    Some((labels, times, sections, has_obd, line_smooth, trip_key, locale)) => {
                        let labels = labels.clone();
                        let times = times.clone();
                        // The locale is part of the chart key and element id so a
                        // language change mounts fresh charts with translated names.
                        let smooth_tag = format!(
                            "{}{}",
                            if line_smooth > 0.0 { "s" } else { "r" },
                            locale.as_str()
                        );
                        let chip_list = chips.get();
                        let show_chips = !chip_list.is_empty();
                        // Flatten panels with section key for category filtering.
                        let flat: Vec<FlatPanel> = sections
                            .iter()
                            .flat_map(|(_title, _icon, key, _blurb, panels)| {
                                panels.iter().map(|p| {
                                    (
                                        p.id.to_string(),
                                        p.title.to_string(),
                                        p.blurb.to_string(),
                                        p.primary,
                                        p.y_left.to_string(),
                                        p.y_right.clone(),
                                        p.series.clone(),
                                        p.kind,
                                        (*key).to_string(),
                                    )
                                })
                            })
                            .collect();
                        let available_keys: std::collections::HashSet<String> = sections
                            .iter()
                            .map(|s| s.2.to_string())
                            .collect();
                        let cat_now = category.get();
                        let filtered: Vec<_> = flat
                            .into_iter()
                            .filter(|(_, _, _, primary, _, _, _, _, sec)| match cat_now.as_str() {
                                "overview" => *primary,
                                "all" => true,
                                other => sec == other,
                            })
                            .collect();
                        let filter_empty = filtered.is_empty();
                        let cat_note = t(match cat_now.as_str() {
                            "overview" => "chart.note_overview",
                            "all" => "chart.note_all",
                            "drive" => "chart.note_drive",
                            "engine" => "chart.note_engine",
                            "fuel" => "chart.note_fuel",
                            "thermal" => "chart.note_thermal",
                            _ => "chart.note_default",
                        });

                        view! {
                            <Show when=move || !has_obd>
                                <div class="info-banner">
                                    <Icon name="info" size=IconSize::Sm color=IconColor::Accent />
                                    <span>{tr!("chart.gps_only")}</span>
                                </div>
                            </Show>

                            {if show_chips {
                                view! {
                                    <div class="telemetry-signal-strip" role="group" aria-label=tr!("chart.signal_summary")>
                                        <For
                                            each=move || chip_list.clone()
                                            key=|c| c.label.clone()
                                            children=move |chip| {
                                                view! {
                                                    <div class="telemetry-signal-chip">
                                                        <span class="telemetry-signal-label">{chip.label}</span>
                                                        <span class="telemetry-signal-value">{chip.value}</span>
                                                    </div>
                                                }
                                            }
                                        />
                                    </div>
                                }.into_any()
                            } else {
                                ().into_any()
                            }}

                            <div class="telemetry-toolbar">
                                // Category filter as toggle buttons: the charts below are
                                // one list filtered in place, not tab panels.
                                <div class="telemetry-cat-scroll" role="group" aria-label=tr!("chart.category")>
                                    {CATEGORY_TABS
                                        .iter()
                                        .filter(|(key, _)| {
                                            *key == "overview"
                                                || *key == "all"
                                                || available_keys.contains(*key)
                                        })
                                        .map(|(key, label)| {
                                            let key_s = (*key).to_string();
                                            let key_active = key_s.clone();
                                            let key_click = key_s.clone();
                                            let label_key: &'static str = label;
                                            view! {
                                                <button
                                                    type="button"
                                                    class=move || {
                                                        if category.get() == key_active {
                                                            "telemetry-cat-btn is-active"
                                                        } else {
                                                            "telemetry-cat-btn"
                                                        }
                                                    }
                                                    aria-pressed=move || (category.get() == key_s).to_string()
                                                    on:click=move |_| {
                                                        category.set(key_click.clone());
                                                        save_category_filter(&key_click);
                                                    }
                                                >
                                                    {move || t(label_key)}
                                                </button>
                                            }
                                        })
                                        .collect_view()}
                                </div>
                                <div class="telemetry-toolbar-right">
                                    <div class="seg-control" role="group" aria-label=tr!("chart.smoothing")>
                                        <button
                                            type="button"
                                            class=move || {
                                                if smooth.get() {
                                                    "seg-btn is-active"
                                                } else {
                                                    "seg-btn"
                                                }
                                            }
                                            prop:aria-pressed=move || smooth.get()
                                            on:click=move |_| smooth.set(true)
                                        >
                                            {tr!("chart.smooth")}
                                        </button>
                                        <button
                                            type="button"
                                            class=move || {
                                                if !smooth.get() {
                                                    "seg-btn is-active"
                                                } else {
                                                    "seg-btn"
                                                }
                                            }
                                            prop:aria-pressed=move || !smooth.get()
                                            on:click=move |_| smooth.set(false)
                                        >
                                            {tr!("chart.raw")}
                                        </button>
                                    </div>
                                </div>
                            </div>
                            <p class="muted telemetry-toolbar-note">
                                {tf("chart.toolbar_note", &[("note", &cat_note)])}
                            </p>

                            {if filter_empty {
                                view! {
                                    <div class="empty-state compact">
                                        <div>{tr!("chart.no_charts_category")}</div>
                                    </div>
                                }.into_any()
                            } else {
                                view! {
                                    <div class="telemetry-panels">
                                        <For
                                            each=move || filtered.clone()
                                            key={
                                                let smooth_tag = smooth_tag.clone();
                                                move |p| format!("{}-{}-{smooth_tag}", p.0, category.get_untracked())
                                            }
                                            children=move |(id, panel_title, blurb, primary, y_left, y_right, series, kind, _sec)| {
                                                let labels = labels.clone();
                                                let times = times.clone();
                                                let trip_key = trip_key.clone();
                                                let chart_id = format!("tel-{id}-{smooth_tag}");
                                                let panel_class = if primary {
                                                    "card telemetry-panel telemetry-panel-primary"
                                                } else {
                                                    "card telemetry-panel"
                                                };
                                                view! {
                                                    <div class=panel_class>
                                                        <div class="telemetry-panel-head">
                                                            <h3 class="telemetry-panel-title">{panel_title}</h3>
                                                            <details class="telemetry-help">
                                                                <summary title=tr!("chart.about_metric") aria-label=tr!("chart.about_metric")>"ⓘ"</summary>
                                                                <p>{blurb}</p>
                                                            </details>
                                                        </div>
                                                        <TelemetryChart
                                                            chart_id=chart_id
                                                            labels=labels
                                                            times=times
                                                            series=series
                                                            y_left_name=y_left
                                                            y_right_name=y_right
                                                            kind=kind
                                                            line_smooth=line_smooth
                                                            trip_key=trip_key
                                                        />
                                                    </div>
                                                }
                                            }
                                        />
                                    </div>
                                }.into_any()
                            }}
                        }.into_any()
                    }
                }
            }}
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_panel_without_pedal_data_drops_the_pedal_title_and_axis() {
        let spec = |idx, data: Vec<Option<f64>>| ChartSeriesSpec {
            name: String::new(),
            data,
            y_axis_index: idx,
            area: false,
        };
        let panel = |pedal: Vec<Option<f64>>| PanelDef {
            id: "drive-speed",
            title: "Speed & pedal",
            blurb: "",
            primary: true,
            y_left: "km/h".into(),
            y_right: Some("%".into()),
            series: vec![spec(0, vec![Some(50.0)]), spec(1, pedal)],
            kind: PanelKind::Lines,
        };
        crate::i18n::with_locale(crate::i18n::Locale::En, || {
            let p = filter_panels(vec![panel(vec![None])]).remove(0);
            assert_eq!(p.title, "Speed");
            assert_eq!(p.y_right, None);
            let p = filter_panels(vec![panel(vec![Some(20.0)])]).remove(0);
            assert_eq!(p.title, "Speed & pedal");
            assert_eq!(p.y_right.as_deref(), Some("%"));
        });
    }

    fn point(t: usize, speed: Option<f64>) -> TripPoint {
        serde_json::from_value(serde_json::json!({
            "recorded_at": format!("2026-01-01T00:{:02}:{:02}Z", t / 60, t % 60),
            "lat": null, "lon": null, "gps_acc_m": -1.0,
            "vehicle_speed_kph": speed, "vehicle_engine_rpm": null, "engine_rpm": null,
            "engine_vel": null, "fuel_consumption_rate": null, "engine_load_pct": null,
            "absolute_engine_load_pct": null, "short_term_fuel_trim_pct": null,
            "long_term_fuel_trim_pct": null, "fuel_level_pct": null,
            "accelerator_pedal_pct": null, "ambient_air_temp_c": null,
            "odometer_value_km": null, "engine_coolant_temp_c": null,
            "manifold_absolute_pressure_kpa": null, "control_module_voltage": null,
            "engine_on_time": null, "lambda_cmd": null, "atmospheric_pressure": null,
            "intake_air_temperature": null, "mass_air_flow": null
        }))
        .unwrap()
    }

    #[test]
    fn fuel_class_gates_liquid_fuel() {
        let mut p = point(0, Some(30.0));
        p.fuel_consumption_rate = Some(1.5);
        p.short_term_fuel_trim_pct = Some(2.0);
        p.vehicle_engine_rpm = Some(0.0);
        let hybrid = apply_fuel_class(std::slice::from_ref(&p), "HYBRID");
        assert_eq!(
            hybrid[0].fuel_consumption_rate,
            Some(0.0),
            "engine off → no L/h"
        );
        p.vehicle_engine_rpm = Some(1800.0);
        let hybrid = apply_fuel_class(std::slice::from_ref(&p), "hybrid");
        assert_eq!(hybrid[0].fuel_consumption_rate, Some(1.5));
        let ev = apply_fuel_class(std::slice::from_ref(&p), "FULL_ELECTRIC");
        assert_eq!(ev[0].fuel_consumption_rate, None);
        assert_eq!(ev[0].short_term_fuel_trim_pct, None);
        let gas = apply_fuel_class(std::slice::from_ref(&p), "");
        assert_eq!(gas[0], p);
    }

    #[test]
    fn downsample_keeps_short_peaks() {
        // 3000 samples at 50 with a single 2-sample burst to 120: every-Nth to 100
        // would almost surely skip it.
        let pts: Vec<_> = (0..3000)
            .map(|i| point(i, Some(if i == 1777 || i == 1778 { 120.0 } else { 50.0 })))
            .collect();
        let idx = downsample_indices(&pts, 100);
        assert!(idx.len() <= 100, "{}", idx.len());
        assert_eq!(idx.first(), Some(&0));
        assert_eq!(idx.last(), Some(&2999));
        assert!(
            idx.windows(2).all(|w| w[0] < w[1]),
            "must stay in time order"
        );
        assert!(idx.iter().any(|&i| i == 1777 || i == 1778), "peak dropped");
    }

    #[test]
    fn sanitize_drops_isolated_speed_spike() {
        let mut pts: Vec<_> = (0..20).map(|i| point(i, Some(50.0))).collect();
        pts[10] = point(10, Some(200.0));
        let clean = sanitize_trip_points(&pts, UnitSystem::Metric);
        assert!(clean.iter().all(|p| p.vehicle_speed_kph == Some(50.0)));
        // Samples without a speed stay without one.
        let gaps: Vec<_> = (0..5).map(|i| point(i, None)).collect();
        let clean = sanitize_trip_points(&gaps, UnitSystem::Us);
        assert!(clean.iter().all(|p| p.vehicle_speed_kph.is_none()));
    }

    #[test]
    fn ema_empty() {
        assert!(ema_series(&[], SMOOTH_SPAN).is_empty());
    }

    #[test]
    fn ema_preserves_first_and_len() {
        let data = vec![Some(10.0), Some(20.0), Some(30.0)];
        let out = ema_series(&data, SMOOTH_SPAN);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0], Some(10.0));
        assert!(out[2].unwrap() < 30.0);
        assert!(out[2].unwrap() > 10.0);
    }

    #[test]
    fn ema_resets_after_null_gap() {
        let data = vec![Some(10.0), Some(20.0), None, Some(100.0), Some(100.0)];
        let out = ema_series(&data, SMOOTH_SPAN);
        assert_eq!(out[2], None);
        assert_eq!(out[3], Some(100.0));
    }

    #[test]
    fn maybe_smooth_is_stronger_than_single_ema() {
        let mut data = Vec::new();
        for i in 0..80 {
            // Square-ish noise: alternate high/low bursts
            let v = if (i / 3) % 2 == 0 { 10.0 } else { 40.0 };
            data.push(Some(v));
        }
        let single = ema_series(&data, SMOOTH_SPAN);
        let double = maybe_smooth_series(&data, true);
        let raw = maybe_smooth_series(&data, false);
        assert_eq!(raw, data);
        // Double pass should sit closer to the mid-band than a single pass late in series.
        let s = single[70].unwrap();
        let d = double[70].unwrap();
        let mid = 25.0;
        assert!((d - mid).abs() <= (s - mid).abs() + 1e-9);
    }

    #[test]
    fn y_axis_color_matches_bound_series_palette() {
        let colors = ["#3b82f6", "#22c55e", "#f59e0b"];
        let series = vec![
            ChartSeriesSpec {
                name: "speed".into(),
                data: vec![Some(1.0)],
                y_axis_index: 0,
                area: false,
            },
            ChartSeriesSpec {
                name: "pedal".into(),
                data: vec![Some(2.0)],
                y_axis_index: 1,
                area: false,
            },
        ];
        assert_eq!(y_axis_series_color(&series, &colors, 0), "#3b82f6");
        assert_eq!(y_axis_series_color(&series, &colors, 1), "#22c55e");
        // Single-axis: only right-tagged series still tints left from first series.
        let only_right = vec![ChartSeriesSpec {
            name: "x".into(),
            data: vec![Some(1.0)],
            y_axis_index: 1,
            area: false,
        }];
        assert_eq!(y_axis_series_color(&only_right, &colors, 0), "#3b82f6");
        assert_eq!(y_axis_series_color(&only_right, &colors, 1), "#3b82f6");
    }

    #[test]
    fn ohlc_empty_bucket_uses_placeholder_not_null() {
        let data = vec![None, None, Some(1.0), Some(2.0)];
        let ohlc = series_to_ohlc(&data, 2);
        assert_eq!(ohlc.len(), 2);
        assert_eq!(ohlc[0], serde_json::json!("-"));
        assert!(ohlc[1].is_array());
        assert!(!ohlc.iter().any(|v| v.is_null()));
    }

    #[test]
    fn mixture_option_omits_null_axis_min_max() {
        let labels = vec!["a".into(), "b".into()];
        let times = vec!["t0".into(), "t1".into()];
        let series = vec![
            ChartSeriesSpec {
                name: "STFT (%)".into(),
                data: vec![Some(-2.0), Some(3.0)],
                y_axis_index: 0,
                area: false,
            },
            ChartSeriesSpec {
                name: "LTFT (%)".into(),
                data: vec![Some(1.0), None],
                y_axis_index: 0,
                area: false,
            },
        ];
        let opt = build_mixture_option(&labels, &times, &series, 0.0);
        let y0 = &opt["yAxis"][0];
        assert!(
            y0.get("min").is_none(),
            "min must be omitted, got {:?}",
            y0.get("min")
        );
        assert!(
            y0.get("max").is_none(),
            "max must be omitted, got {:?}",
            y0.get("max")
        );
        // Candlestick series must not contain JSON null data points.
        for s in opt["series"].as_array().unwrap() {
            if s["type"] == "candlestick" {
                for pt in s["data"].as_array().unwrap() {
                    assert!(!pt.is_null(), "candlestick null data point");
                }
            }
        }
    }
}
