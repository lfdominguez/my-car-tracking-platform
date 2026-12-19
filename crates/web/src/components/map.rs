use leptos::prelude::*;
use wasm_bindgen::prelude::*;

use crate::api::TripPoint;

#[wasm_bindgen(inline_js = r#"
// Text for setHTML popups. Labels come from feature properties (server data), so
// they must not be able to inject markup if they ever become user-editable.
function escapeHtml(s) {
  return String(s).replace(/[&<>"']/g, (c) =>
    ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);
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
/** Stylesheet counterpart of loadVendorScript; resolves once applied (errors too). */
function loadVendorCss(href) {
  const loads = (window.__ctpVendorLoads = window.__ctpVendorLoads || {});
  if (!loads[href]) {
    loads[href] = new Promise((resolve) => {
      const l = document.createElement('link');
      l.rel = 'stylesheet';
      l.href = href;
      // A missing stylesheet degrades the controls, not the map: never block on it.
      l.onload = l.onerror = () => resolve();
      document.head.appendChild(l);
    });
  }
  return loads[href];
}

/** MapLibre warns about (and mis-lays out) a map created before its CSS applied. */
function loadMapLibre() {
  return Promise.all([
    loadVendorCss('/vendor/maplibre-gl.css'),
    loadVendorScript('/vendor/maplibre-gl.js', 'maplibregl'),
  ]);
}

/** Latest render arguments per map element while MapLibre is still loading. */
const __pendingTripMaps = new Map();

let __tripSpeedUnit = 'km/h';
// Basemap follows the app theme: a full-colour light map inside the dark UI is
// the brightest thing on screen (design-system 11-data-viz.md).
const isLightTheme = () => document.documentElement.dataset.theme === 'light';
const basemapStyle = () =>
  `https://tiles.openfreemap.org/styles/${isLightTheme() ? 'liberty' : 'dark'}`;
const labelInk = () => (isLightTheme() ? '#0f172a' : '#f1f4f9');
const labelHalo = () => (isLightTheme() ? '#ffffff' : '#08090d');
function tokenColor(name, fallback) {
  try {
    return getComputedStyle(document.documentElement).getPropertyValue(name).trim() || fallback;
  } catch (_) {
    return fallback;
  }
}
/** Last render arguments per trip map, replayed when the theme changes. */
const __tripMapArgs = new Map();
new MutationObserver(() => {
  for (const [elId, entry] of __tripMaps) {
    const args = __tripMapArgs.get(elId);
    if (args && entry.style !== basemapStyle() && entry.container && entry.container.isConnected) {
      renderTripMap(elId, ...args);
    }
  }
}).observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme'] });
const TRIP_MAP_PITCH = 48;
const TRIP_MAP_BEARING = 12;

function bearingDeg(lon1, lat1, lon2, lat2) {
  const toRad = (d) => d * Math.PI / 180;
  const toDeg = (r) => r * 180 / Math.PI;
  const φ1 = toRad(lat1);
  const φ2 = toRad(lat2);
  const Δλ = toRad(lon2 - lon1);
  const y = Math.sin(Δλ) * Math.cos(φ2);
  const x = Math.cos(φ1) * Math.sin(φ2) - Math.sin(φ1) * Math.cos(φ2) * Math.cos(Δλ);
  return (toDeg(Math.atan2(y, x)) + 360) % 360;
}

function haversineM(lon1, lat1, lon2, lat2) {
  const R = 6371000;
  const toRad = (d) => d * Math.PI / 180;
  const dLat = toRad(lat2 - lat1);
  const dLon = toRad(lon2 - lon1);
  const a = Math.sin(dLat / 2) ** 2 +
    Math.cos(toRad(lat1)) * Math.cos(toRad(lat2)) * Math.sin(dLon / 2) ** 2;
  // Clamp for floating-point overshoot so asin never yields NaN.
  return 2 * R * Math.asin(Math.min(1, Math.sqrt(Math.max(0, a))));
}

function parseTimeMs(iso) {
  if (!iso) return null;
  const t = Date.parse(iso);
  return Number.isFinite(t) ? t : null;
}

function pointSpeed(p) {
  const s = p.vehicle_speed_kph ?? p.engine_vel;
  return (s == null || !Number.isFinite(s)) ? null : s;
}

function pointRpm(p) {
  const r = p.vehicle_engine_rpm ?? p.engine_rpm;
  return (r == null || !Number.isFinite(r)) ? null : r;
}

function isStoppedSample(p, prev) {
  const s = pointSpeed(p);
  if (s != null) return s <= 2;
  if (!prev) return false;
  const d = haversineM(prev.lon, prev.lat, p.lon, p.lat);
  const t0 = parseTimeMs(prev.recorded_at);
  const t1 = parseTimeMs(p.recorded_at);
  if (t0 == null || t1 == null || t1 <= t0) return d < 3;
  const dtH = (t1 - t0) / 3600000;
  if (dtH <= 0) return d < 3;
  return (d / 1000) / dtH <= 2;
}

/** UI text published by the app (src/i18n.rs) for the current language. */
function tt(key, fallback) {
  const table = window.__ctpI18n;
  return (table && table[key]) || fallback;
}

function formatDwell(ms) {
  if (!Number.isFinite(ms) || ms < 0) return '—';
  const totalSec = Math.round(ms / 1000);
  const m = Math.floor(totalSec / 60);
  const s = totalSec % 60;
  if (m >= 60) {
    const h = Math.floor(m / 60);
    const mm = m % 60;
    return `${h}h ${mm}m`;
  }
  if (m > 0) return `${m}m ${s}s`;
  return `${s}s`;
}

function formatSpeedKph(v) {
  if (v == null || !Number.isFinite(Number(v))) return '—';
  return `${Math.round(Number(v))} ${__tripSpeedUnit}`;
}

export function setTripMapSpeedUnit(unit) {
  if (unit && typeof unit === 'string') {
    __tripSpeedUnit = unit;
  }
}

function formatRpm(v) {
  if (v == null || !Number.isFinite(Number(v))) return '—';
  return `${Math.round(Number(v))} rpm`;
}

function propNum(v) {
  if (v == null || v === '') return null;
  const n = Number(v);
  return Number.isFinite(n) ? n : null;
}

/** Contiguous ≥60s near-zero speed clusters → amber stop circles. */
function buildStopFeatures(points) {
  const features = [];
  let i = 0;
  while (i < points.length) {
    if (!isStoppedSample(points[i], i > 0 ? points[i - 1] : null)) {
      i += 1;
      continue;
    }
    const start = i;
    let j = i + 1;
    while (j < points.length && isStoppedSample(points[j], points[j - 1])) j += 1;
    const t0 = parseTimeMs(points[start].recorded_at);
    const t1 = parseTimeMs(points[j - 1].recorded_at);
    const dwell = (t0 != null && t1 != null) ? (t1 - t0) : 0;
    if (dwell >= 60000) {
      let lon = 0, lat = 0, n = 0;
      for (let k = start; k < j; k++) {
        if (Number.isFinite(points[k].lon) && Number.isFinite(points[k].lat)) {
          lon += points[k].lon;
          lat += points[k].lat;
          n += 1;
        }
      }
      if (n > 0) {
        features.push({
          type: 'Feature',
          properties: {
            dwell_ms: dwell,
            dwell_label: formatDwell(dwell),
            point_index: start,
            recorded_at: points[start].recorded_at || null
          },
          geometry: { type: 'Point', coordinates: [lon / n, lat / n] }
        });
      }
    }
    i = j;
  }
  return features;
}

/** Zoom-adaptive chevron/speed density (meters between markers + caps). */
function arrowDensityForZoom(zoom) {
  const z = Number.isFinite(zoom) ? zoom : 12;
  if (z <= 10) return { minSpacingM: 2200, maxArrows: 10, iconSize: 0.72, textSize: 10 };
  if (z <= 11) return { minSpacingM: 1600, maxArrows: 14, iconSize: 0.78, textSize: 10 };
  if (z <= 12) return { minSpacingM: 1000, maxArrows: 18, iconSize: 0.85, textSize: 11 };
  if (z <= 13) return { minSpacingM: 650, maxArrows: 26, iconSize: 0.92, textSize: 11 };
  if (z <= 14) return { minSpacingM: 380, maxArrows: 36, iconSize: 0.98, textSize: 12 };
  if (z <= 15) return { minSpacingM: 240, maxArrows: 48, iconSize: 1.02, textSize: 12 };
  if (z <= 16) return { minSpacingM: 150, maxArrows: 64, iconSize: 1.05, textSize: 12 };
  return { minSpacingM: 100, maxArrows: 80, iconSize: 1.08, textSize: 13 };
}

function buildArrowFeatures(points, stopFeatures, zoom) {
  const features = [];
  const stopZones = (stopFeatures || []).map((f) => ({
    lon: f.geometry.coordinates[0],
    lat: f.geometry.coordinates[1]
  }));
  const nearStop = (lon, lat) =>
    stopZones.some((z) => haversineM(lon, lat, z.lon, z.lat) < 18);

  const { minSpacingM, maxArrows } = arrowDensityForZoom(zoom);
  // Seed so the first eligible segment can place immediately after enough travel.
  let sinceLast = minSpacingM;
  let placed = 0;

  for (let i = 0; i < points.length - 1 && placed < maxArrows; i++) {
    const a = points[i];
    const b = points[i + 1];
    if (!a || !b || !Number.isFinite(a.lon) || !Number.isFinite(b.lon)) continue;
    const dist = haversineM(a.lon, a.lat, b.lon, b.lat);
    if (dist < 2) {
      sinceLast += dist;
      continue;
    }
    if (isStoppedSample(a, i > 0 ? points[i - 1] : null) && isStoppedSample(b, a)) {
      sinceLast += dist;
      continue;
    }
    sinceLast += dist;
    if (sinceLast < minSpacingM) continue;
    const midLon = (a.lon + b.lon) / 2;
    const midLat = (a.lat + b.lat) / 2;
    if (nearStop(midLon, midLat)) continue;
    const spd = pointSpeed(a) ?? pointSpeed(b);
    // Plain number; unit appended in layer text-field.
    const speedLabel = (spd != null && Number.isFinite(spd))
      ? `${Math.round(spd)} ${__tripSpeedUnit}`
      : '';
    features.push({
      type: 'Feature',
      properties: {
        bearing: bearingDeg(a.lon, a.lat, b.lon, b.lat),
        speed_label: speedLabel,
        speed_kph: spd
      },
      geometry: { type: 'Point', coordinates: [midLon, midLat] }
    });
    sinceLast = 0;
    placed += 1;
  }
  return features;
}

/** Rebuild chevrons for current zoom so zoom-out stays uncluttered. */
function refreshTripArrows(entry) {
  if (!entry || !entry.map) return;
  const map = entry.map;
  if (!map.isStyleLoaded() || !map.getSource('trip-arrows')) return;
  const zoom = map.getZoom();
  // Skip tiny zoom jitter (track whole zoom steps + a little).
  const zoomKey = Math.round(zoom * 4) / 4;
  if (entry._arrowZoomKey === zoomKey && entry._arrowsBuilt) return;
  entry._arrowZoomKey = zoomKey;
  entry._arrowsBuilt = true;
  const density = arrowDensityForZoom(zoom);
  const arrowFeatures = buildArrowFeatures(entry.points || [], entry.stopFeatures || [], zoom);
  map.getSource('trip-arrows').setData({ type: 'FeatureCollection', features: arrowFeatures });
  if (map.getLayer('trip-arrows')) {
    try {
      map.setLayoutProperty('trip-arrows', 'icon-size', density.iconSize);
      map.setLayoutProperty('trip-arrows', 'text-size', density.textSize);
    } catch (_) {}
  }
}

function bindArrowZoomRefresh(entry) {
  if (!entry || entry._arrowZoomBound) return;
  entry._arrowZoomBound = true;
  const schedule = () => {
    if (entry._arrowZoomTimer) clearTimeout(entry._arrowZoomTimer);
    entry._arrowZoomTimer = setTimeout(() => {
      // Skip if map was disposed while the timer was pending.
      if (!__tripMaps.get(entry._elId) || entry.map !== (__tripMaps.get(entry._elId) || {}).map) return;
      refreshTripArrows(entry);
    }, 80);
  };
  entry.map.on('zoom', schedule);
  entry.map.on('zoomend', () => {
    if (entry._arrowZoomTimer) clearTimeout(entry._arrowZoomTimer);
    if (!__tripMaps.has(entry._elId)) return;
    refreshTripArrows(entry);
  });
}

/** Colour steps along the speed ramp; consecutive segments in one step share a line. */
const SPEED_BINS = 24;

/** Furthest a sample may sit from a traffic frame and still take its colour. */
const TRAFFIC_MATCH_MAX_GAP_MS = 30000;

/** Frames with parsed bounds, sorted by start, for binary search. */
function prepareTrafficFrames(frames) {
  return (frames || [])
    .map((f) => ({ a: Date.parse(f.t_start), b: Date.parse(f.t_end), level: f.level || null }))
    .filter((f) => Number.isFinite(f.a) && Number.isFinite(f.b) && f.level)
    .sort((x, y) => x.a - y.a);
}

/**
 * Congestion level at `tMs`: the frame containing it, else the frame starting
 * nearest to it within TRAFFIC_MATCH_MAX_GAP_MS. O(log frames) per lookup — the
 * old linear scan per segment made traffic colouring features × frames.
 */
function levelForTime(sorted, tMs) {
  if (!sorted.length || tMs == null) return null;
  // Last frame starting at or before tMs.
  let lo = 0;
  let hi = sorted.length - 1;
  let idx = -1;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if (sorted[mid].a <= tMs) { idx = mid; lo = mid + 1; } else { hi = mid - 1; }
  }
  // Frames can overlap slightly; the latest-starting one that still covers tMs wins.
  for (let i = idx; i >= 0 && i >= idx - 2; i--) {
    if (tMs <= sorted[i].b) return sorted[i].level;
  }
  // Nearest frame by start time, but only close by: without a cap a sample from
  // minutes (or another trip) away inherited whatever congestion was nearest.
  let best = null;
  let bestD = TRAFFIC_MATCH_MAX_GAP_MS;
  for (const i of [idx, idx + 1]) {
    if (i < 0 || i >= sorted.length) continue;
    const d = Math.abs(sorted[i].a - tMs);
    if (d <= bestD) { bestD = d; best = sorted[i].level; }
  }
  return best;
}

/**
 * Route as speed- (or congestion-) coloured lines.
 *
 * Adjacent segments that land in the same colour step are merged into one
 * LineString, so a long trip is a few hundred features instead of one per sample
 * pair. Each feature keeps the sample index range it covers (`i0`..`i1`); hover and
 * click resolve the sample under the cursor from that range (see
 * `sampleNearLngLat`) rather than carrying telemetry on every segment.
 */
function buildSpeedLineFeatures(points, fallbackCoordinates, trafficFrames) {
  const coords = [];
  (points || []).forEach((p, idx) => {
    if (p && Number.isFinite(p.lon) && Number.isFinite(p.lat)) {
      coords.push({
        lon: p.lon,
        lat: p.lat,
        speed: pointSpeed(p),
        t: parseTimeMs(p.recorded_at),
        point_index: idx
      });
    }
  });

  if (coords.length < 2) {
    const fc = fallbackCoordinates || [];
    if (fc.length < 2) {
      return { features: [], minSpeed: null, maxSpeed: null, hasSpeed: false, usedTraffic: false };
    }
    return {
      features: [{
        type: 'Feature',
        properties: { speed_t: 0.45, i0: 0, i1: 0 },
        geometry: { type: 'LineString', coordinates: fc }
      }],
      minSpeed: null,
      maxSpeed: null,
      hasSpeed: false,
      usedTraffic: false
    };
  }

  // Fill missing speeds from nearest neighbors so segments stay continuous.
  const speeds = coords.map((c) => c.speed);
  let last = null;
  for (let i = 0; i < speeds.length; i++) {
    if (speeds[i] != null) last = speeds[i];
    else if (last != null) speeds[i] = last;
  }
  last = null;
  for (let i = speeds.length - 1; i >= 0; i--) {
    if (speeds[i] != null) last = speeds[i];
    else if (last != null) speeds[i] = last;
  }

  // Colour scale spans p2–p98 rather than min–max, so one leftover outlier cannot
  // squash the whole route into a single hue. (Sorting a copy also avoids
  // Math.min(...spread), which throws RangeError past the engine's argument limit
  // on long trips.)
  const finite = speeds.filter((s) => s != null && Number.isFinite(s)).sort((a, b) => a - b);
  const pct = (p) => finite[Math.min(finite.length - 1, Math.max(0, Math.round((finite.length - 1) * p)))];
  const minSpeed = finite.length ? pct(0.02) : null;
  const maxSpeed = finite.length ? pct(0.98) : null;
  const span = (minSpeed != null && maxSpeed != null) ? (maxSpeed - minSpeed) : 0;
  const hasSpeed = finite.length > 0;

  const frames = prepareTrafficFrames(trafficFrames);
  let usedTraffic = false;

  const features = [];
  let run = null; // { key, props, coordinates }
  for (let i = 0; i < coords.length - 1; i++) {
    const a = coords[i];
    const b = coords[i + 1];
    const sa = speeds[i];
    const sb = speeds[i + 1];
    const speed = (sa != null && sb != null) ? (sa + sb) / 2 : (sa ?? sb);

    const level = frames.length ? levelForTime(frames, a.t) : null;
    const congestion = level && TRAFFIC_LEVEL_COLORS[level] ? level : null;
    if (congestion) usedTraffic = true;

    let bin = null;
    if (!congestion) {
      let speed_t = 0.45;
      if (hasSpeed && speed != null) {
        speed_t = span > 1e-6 ? (speed - minSpeed) / span : 0.5;
        speed_t = Math.max(0, Math.min(1, speed_t));
      }
      bin = Math.round(speed_t * (SPEED_BINS - 1));
    }
    const key = congestion ? `t:${congestion}` : `s:${bin}`;

    if (run && run.key === key) {
      run.coordinates.push([b.lon, b.lat]);
      run.props.i1 = b.point_index;
      continue;
    }
    if (run) features.push(runFeature(run));
    // Omit null numerics — MapLibre style exprs expect number|undefined, not JSON null.
    const props = { i0: a.point_index, i1: b.point_index };
    if (congestion) {
      props.congestion_color = TRAFFIC_LEVEL_COLORS[congestion];
      props.traffic_level = congestion;
    } else {
      props.speed_t = bin / (SPEED_BINS - 1);
    }
    run = { key, props, coordinates: [[a.lon, a.lat], [b.lon, b.lat]] };
  }
  if (run) features.push(runFeature(run));

  return { features, minSpeed, maxSpeed, hasSpeed, usedTraffic };
}

function runFeature(run) {
  return {
    type: 'Feature',
    properties: run.props,
    geometry: { type: 'LineString', coordinates: run.coordinates }
  };
}

/**
 * The positioned sample within `[i0, i1]` closest to the cursor, as
 * `{ index, point }`, or null. Scans only the hovered feature's range.
 */
function sampleNearLngLat(points, props, lngLat) {
  if (!points || !points.length || !props || !lngLat) return null;
  const i0 = Math.max(0, Math.floor(propNum(props.i0) ?? 0));
  const i1 = Math.min(points.length - 1, Math.floor(propNum(props.i1) ?? i0));
  const k = Math.cos((lngLat.lat * Math.PI) / 180);
  let best = null;
  let bestD = Infinity;
  for (let i = i0; i <= i1; i++) {
    const p = points[i];
    if (!p || !Number.isFinite(p.lon) || !Number.isFinite(p.lat)) continue;
    const dx = (p.lon - lngLat.lng) * k;
    const dy = p.lat - lngLat.lat;
    const d = dx * dx + dy * dy;
    if (d < bestD) { bestD = d; best = i; }
  }
  return best == null ? null : { index: best, point: points[best] };
}

/**
 * Speed ramp from the `--color-map-speed-*` tokens, per theme. Lightness rises
 * steadily with speed in both, so the order survives the common colour-vision
 * deficiencies and greyscale (the old blue→green→red ramp relied on hue alone).
 */
function speedRamp() {
  return [
    [0.0, tokenColor('--color-map-speed-slow', '#3f83ee')],
    [0.5, tokenColor('--color-map-speed-mid', '#37d9e8')],
    [1.0, tokenColor('--color-map-speed-fast', '#ffe08a')]
  ];
}

/**
 * Congestion: one warm hue family whose lightness falls from free flow to jam, so
 * the order reads without telling red from green. Signal stops are a neutral grey
 * (no chroma), set apart from the ramp rather than placed on it.
 */
const TRAFFIC_LEVELS = [
  ['free', 'Free flow', '#fcd34d'],
  ['light', 'Light', '#f59e0b'],
  ['moderate', 'Moderate', '#d9480f'],
  ['heavy', 'Heavy', '#9f1239'],
  ['jam', 'Jam', '#4a0d2a'],
  ['signal_stop', 'Signal stop', '#9ca3af']
];
const TRAFFIC_LEVEL_COLORS = Object.fromEntries(TRAFFIC_LEVELS.map(([k, , c]) => [k, c]));

function speedLinePaintColor() {
  // Prefer discrete congestion color when present; else speed gradient.
  return [
    'case',
    ['has', 'congestion_color'],
    ['to-color', ['get', 'congestion_color']],
    ['interpolate', ['linear'], ['coalesce', ['get', 'speed_t'], 0.45], ...speedRamp().flat()]
  ];
}

function speedRampCss() {
  return `linear-gradient(90deg,${speedRamp().map(([t, c]) => `${c} ${t * 100}%`).join(',')})`;
}

/** Hard-stop gradient of the five congestion steps (signal stop is listed separately). */
function trafficRampCss() {
  const steps = TRAFFIC_LEVELS.filter(([k]) => k !== 'signal_stop');
  const w = 100 / steps.length;
  return `linear-gradient(90deg,${steps
    .map(([, , c], i) => `${c} ${i * w}%,${c} ${(i + 1) * w}%`)
    .join(',')})`;
}

/** Fill the labelled congestion key under the map (text labels, not colour alone). */
function renderTrafficLegend(visible) {
  const list = document.getElementById('trip-traffic-legend');
  if (!list) return;
  list.hidden = !visible;
  if (!visible) return;
  // Rebuilt on every show so the labels follow the current language.
  list.replaceChildren();
  for (const [key, fallback, color] of TRAFFIC_LEVELS) {
    const label = tt('js.traffic.' + key, fallback);
    const li = document.createElement('li');
    li.className = 'map-traffic-legend-item';
    const sw = document.createElement('span');
    sw.className = 'map-traffic-swatch';
    sw.setAttribute('aria-hidden', 'true');
    sw.style.background = color;
    li.appendChild(sw);
    li.appendChild(document.createTextNode(label));
    list.appendChild(li);
  }
}

/** Prefer {width,height,data} over ImageData to avoid WebGL texImage y-flip deprecation noise. */
function canvasToMapImage(canvas) {
  const ctx = canvas.getContext('2d');
  const img = ctx.getImageData(0, 0, canvas.width, canvas.height);
  return {
    width: img.width,
    height: img.height,
    data: new Uint8Array(img.data)
  };
}

function ensureMapImages(map) {
  if (!map.hasImage('flow-chevron')) {
    const size = 64;
    const canvas = document.createElement('canvas');
    canvas.width = size;
    canvas.height = size;
    const ctx = canvas.getContext('2d');
    ctx.clearRect(0, 0, size, size);
    ctx.beginPath();
    ctx.moveTo(size * 0.5, size * 0.06);
    ctx.lineTo(size * 0.92, size * 0.86);
    ctx.lineTo(size * 0.5, size * 0.62);
    ctx.lineTo(size * 0.08, size * 0.86);
    ctx.closePath();
    // High-contrast on Liberty (light) basemap
    ctx.fillStyle = '#0b1220';
    ctx.strokeStyle = '#ffffff';
    ctx.lineWidth = 3;
    ctx.lineJoin = 'round';
    ctx.fill();
    ctx.stroke();
    map.addImage('flow-chevron', canvasToMapImage(canvas), { pixelRatio: 2 });
  }
  // Amber circle for dwell stops (replaces square).
  if (!map.hasImage('stop-circle')) {
    const size = 56;
    const canvas = document.createElement('canvas');
    canvas.width = size;
    canvas.height = size;
    const ctx = canvas.getContext('2d');
    ctx.clearRect(0, 0, size, size);
    const cx = size / 2;
    const cy = size / 2;
    const r = size * 0.34;
    ctx.beginPath();
    ctx.arc(cx, cy, r, 0, Math.PI * 2);
    ctx.fillStyle = '#f59e0b';
    ctx.strokeStyle = '#0f172a';
    ctx.lineWidth = 3;
    ctx.fill();
    ctx.stroke();
    map.addImage('stop-circle', canvasToMapImage(canvas), { pixelRatio: 2 });
  }
  if (!map.hasImage('select-pin')) {
    const size = 48;
    const canvas = document.createElement('canvas');
    canvas.width = size;
    canvas.height = size;
    const ctx = canvas.getContext('2d');
    ctx.clearRect(0, 0, size, size);
    // Pink ring matching chart markLine.
    ctx.beginPath();
    ctx.arc(size / 2, size / 2, size * 0.32, 0, Math.PI * 2);
    ctx.fillStyle = 'rgba(244, 114, 182, 0.35)';
    ctx.fill();
    ctx.beginPath();
    ctx.arc(size / 2, size / 2, size * 0.20, 0, Math.PI * 2);
    ctx.fillStyle = '#fdf2f8';
    ctx.strokeStyle = '#be185d';
    ctx.lineWidth = 3;
    ctx.fill();
    ctx.stroke();
    map.addImage('select-pin', canvasToMapImage(canvas), { pixelRatio: 2 });
  }
}

/** OpenFreeMap Liberty sometimes references sprite icons not in the sprite sheet. */
function bindStyleImageFallback(map) {
  if (map.__styleImageFallbackBound) return;
  map.__styleImageFallbackBound = true;
  map.on('styleimagemissing', (e) => {
    const id = e && e.id;
    if (!id || map.hasImage(id)) return;
    try {
      // 1×1 transparent placeholder — silences console spam; POI icon stays blank.
      map.addImage(id, { width: 1, height: 1, data: new Uint8Array(4) });
    } catch (_) { /* ignore races */ }
  });
}

function bindWebGlRecovery(map, entry) {
  if (map.__webglRecoveryBound) return;
  map.__webglRecoveryBound = true;
  map.on('webglcontextlost', (e) => {
    // Allow the browser to restore the context instead of permanent blank map.
    try { if (e && e.originalEvent && e.originalEvent.preventDefault) e.originalEvent.preventDefault(); } catch (_) {}
    try { if (e && e.preventDefault) e.preventDefault(); } catch (_) {}
    console.warn('Map WebGL context lost; waiting for restore');
  });
  map.on('webglcontextrestored', () => {
    console.warn('Map WebGL context restored; re-adding images and layers');
    try {
      // Custom images are gone after context loss.
      map.__styleImageFallbackBound = false;
      ensureMapImages(map);
      bindStyleImageFallback(map);
      map.resize();
      map.triggerRepaint();
      if (entry && typeof entry._onWebGlRestored === 'function') {
        entry._onWebGlRestored();
      }
    } catch (err) {
      console.warn('Map WebGL restore failed', err);
    }
  });
}

function updateSpeedLegend(minSpeed, maxSpeed, hasSpeed) {
  const minEl = document.getElementById('trip-speed-min');
  const maxEl = document.getElementById('trip-speed-max');
  const bar = document.getElementById('trip-speed-bar');
  if (minEl) minEl.textContent = hasSpeed ? formatSpeedKph(minSpeed) : '—';
  if (maxEl) maxEl.textContent = hasSpeed ? formatSpeedKph(maxSpeed) : '—';
  if (bar) {
    bar.classList.toggle('is-empty', !hasSpeed);
    bar.style.background = speedRampCss();
  }
  renderTrafficLegend(false);
}

function setSelectionClearVisible(visible) {
  const btn = document.getElementById('trip-selection-clear');
  if (btn) btn.hidden = !visible;
}

function fitTripBounds(map, coordinates) {
  if (!coordinates || coordinates.length === 0) return;
  const bounds = coordinates.reduce(
    (b, c) => b.extend(c),
    new maplibregl.LngLatBounds(coordinates[0], coordinates[0])
  );
  map.fitBounds(bounds, {
    padding: 56,
    maxZoom: 16,
    pitch: TRIP_MAP_PITCH,
    bearing: TRIP_MAP_BEARING
  });
}

function emptyFc() {
  return { type: 'FeatureCollection', features: [] };
}

function selectionFc(lon, lat) {
  if (!Number.isFinite(lon) || !Number.isFinite(lat)) return emptyFc();
  return {
    type: 'FeatureCollection',
    features: [{
      type: 'Feature',
      properties: {},
      geometry: { type: 'Point', coordinates: [lon, lat] }
    }]
  };
}


function repairArrowLayerLayout(map) {
  if (!map.getLayer('trip-arrows')) return;
  try {
    map.setLayoutProperty('trip-arrows', 'icon-image', 'flow-chevron');
    map.setLayoutProperty('trip-arrows', 'icon-size', 1.05);
    map.setLayoutProperty('trip-arrows', 'icon-rotate', ['get', 'bearing']);
    map.setLayoutProperty('trip-arrows', 'icon-rotation-alignment', 'map');
    map.setLayoutProperty('trip-arrows', 'icon-allow-overlap', false);
    map.setLayoutProperty('trip-arrows', 'icon-ignore-placement', false);
    map.setLayoutProperty('trip-arrows', 'icon-padding', 4);
    map.setLayoutProperty('trip-arrows', 'text-field', [
      'case',
      ['>', ['length', ['to-string', ['get', 'speed_label']]], 0],
      ['to-string', ['get', 'speed_label']],
      ''
    ]);
    map.setLayoutProperty('trip-arrows', 'text-size', 12);
    // Must match OpenFreeMap glyph stacks exactly (single Noto face).
    map.setLayoutProperty('trip-arrows', 'text-font', ['Noto Sans Regular']);
    map.setLayoutProperty('trip-arrows', 'text-offset', [0, 1.55]);
    map.setLayoutProperty('trip-arrows', 'text-anchor', 'top');
    map.setLayoutProperty('trip-arrows', 'text-allow-overlap', false);
    map.setLayoutProperty('trip-arrows', 'text-ignore-placement', false);
    map.setLayoutProperty('trip-arrows', 'text-optional', true);
    map.setLayoutProperty('trip-arrows', 'text-padding', 2);
    map.setPaintProperty('trip-arrows', 'icon-opacity', 0.98);
    map.setPaintProperty('trip-arrows', 'text-color', labelInk());
    map.setPaintProperty('trip-arrows', 'text-halo-color', labelHalo());
    map.setPaintProperty('trip-arrows', 'text-halo-width', 1.8);
  } catch (err) {
    console.warn('repairArrowLayerLayout failed', err);
  }
}

function addTripLayers(map, lineFc, arrowsFc, stopsFc) {
  ensureMapImages(map);

  if (!map.getSource('trip')) {
    map.addSource('trip', { type: 'geojson', data: lineFc });
  } else {
    map.getSource('trip').setData(lineFc);
  }
  if (!map.getSource('trip-arrows')) {
    map.addSource('trip-arrows', { type: 'geojson', data: arrowsFc });
  } else {
    map.getSource('trip-arrows').setData(arrowsFc);
  }
  if (!map.getSource('trip-stops')) {
    map.addSource('trip-stops', { type: 'geojson', data: stopsFc });
  } else {
    map.getSource('trip-stops').setData(stopsFc);
  }
  if (!map.getSource('trip-selection')) {
    map.addSource('trip-selection', { type: 'geojson', data: emptyFc() });
  }

  // If an older SPA session added trip-arrows with a bad fontstack, fix in place.
  repairArrowLayerLayout(map);

  if (!map.getLayer('trip-line-halo')) {
    map.addLayer({
      id: 'trip-line-halo',
      type: 'line',
      source: 'trip',
      layout: { 'line-join': 'round', 'line-cap': 'round' },
      paint: {
        'line-color': '#0f172a',
        'line-width': 9,
        'line-opacity': 0.35
      }
    });
  }
  if (!map.getLayer('trip-line')) {
    map.addLayer({
      id: 'trip-line',
      type: 'line',
      source: 'trip',
      layout: { 'line-join': 'round', 'line-cap': 'round' },
      paint: {
        'line-color': speedLinePaintColor(),
        'line-width': 5,
        'line-opacity': 0.95
      }
    });
  }
  // Invisible wider hit target for easier hover/click on the route.
  if (!map.getLayer('trip-line-hit')) {
    map.addLayer({
      id: 'trip-line-hit',
      type: 'line',
      source: 'trip',
      layout: { 'line-join': 'round', 'line-cap': 'round' },
      paint: {
        'line-color': '#000000',
        'line-width': 18,
        'line-opacity': 0
      }
    });
  }
  if (!map.getLayer('trip-arrows')) {
    // OpenFreeMap Liberty only ships Noto Sans* glyphs. A multi-font stack
    // (e.g. Open Sans / Arial) requests a missing fontstack and MapLibre drops
    // the entire symbol layer — which hid chevrons + speed after labels were added.
    const arrowLayoutWithText = {
      'icon-image': 'flow-chevron',
      'icon-size': 1.05,
      'icon-rotate': ['get', 'bearing'],
      'icon-rotation-alignment': 'map',
      // Prefer collision over forced stacking; density is primary via zoom spacing.
      'icon-allow-overlap': false,
      'icon-ignore-placement': false,
      'icon-padding': 4,
      'symbol-spacing': 250,
      'text-field': [
        'case',
        ['>', ['length', ['to-string', ['get', 'speed_label']]], 0],
        ['to-string', ['get', 'speed_label']],
        ''
      ],
      'text-size': 13,
      'text-font': ['Noto Sans Regular'],
      'text-offset': [0, 1.55],
      'text-anchor': 'top',
      'text-allow-overlap': false,
      'text-ignore-placement': false,
      'text-optional': true,
      'text-padding': 2
    };
    const arrowPaint = {
      'icon-opacity': 0.98,
      'text-color': labelInk(),
      'text-halo-color': labelHalo(),
      'text-halo-width': 1.8,
      'text-halo-blur': 0.3
    };
    try {
      map.addLayer({
        id: 'trip-arrows',
        type: 'symbol',
        source: 'trip-arrows',
        layout: arrowLayoutWithText,
        paint: arrowPaint
      });
    } catch (err) {
      console.warn('trip-arrows with text failed, falling back to icons only', err);
      try {
        if (map.getLayer('trip-arrows')) map.removeLayer('trip-arrows');
      } catch (_) {}
      map.addLayer({
        id: 'trip-arrows',
        type: 'symbol',
        source: 'trip-arrows',
        layout: {
          'icon-image': 'flow-chevron',
          'icon-size': 1.05,
          'icon-rotate': ['get', 'bearing'],
          'icon-rotation-alignment': 'map',
          'icon-allow-overlap': false,
          'icon-ignore-placement': false,
          'icon-padding': 4
        },
        paint: { 'icon-opacity': 0.98 }
      });
    }
  }
  if (!map.getLayer('trip-stops')) {
    map.addLayer({
      id: 'trip-stops',
      type: 'symbol',
      source: 'trip-stops',
      layout: {
        'icon-image': 'stop-circle',
        'icon-size': 1.25,
        'icon-allow-overlap': true,
        'icon-ignore-placement': true,
        'icon-padding': 0
      },
      paint: { 'icon-opacity': 0.98 }
    });
  }
  if (!map.getLayer('trip-selection')) {
    map.addLayer({
      id: 'trip-selection',
      type: 'symbol',
      source: 'trip-selection',
      layout: {
        'icon-image': 'select-pin',
        'icon-size': 1.05,
        'icon-allow-overlap': true,
        'icon-ignore-placement': true,
        'icon-padding': 0
      },
      paint: { 'icon-opacity': 1 }
    });
  }
}

function routeHoverHtml(point) {
  const speed = formatSpeedKph(point ? pointSpeed(point) : null);
  const rpm = formatRpm(point ? pointRpm(point) : null);
  return `<div class="trip-route-popup-inner">
    <div class="trip-route-popup-row"><span>${tt('js.map.speed', 'Speed')}</span><strong>${speed}</strong></div>
    <div class="trip-route-popup-row"><span>RPM</span><strong>${rpm}</strong></div>
  </div>`;
}

function bindTripInteractions(entry) {
  if (entry.bound) return;
  entry.bound = true;
  const map = entry.map;
  const popup = entry.popup;
  const stopPopup = entry.stopPopup;

  const clearLocalSelection = () => {
    entry.selection = null;
    if (map.getSource('trip-selection')) {
      map.getSource('trip-selection').setData(emptyFc());
    }
    setSelectionClearVisible(false);
  };

  const applyLocalSelection = (sel) => {
    entry.selection = sel;
    if (map.getSource('trip-selection')) {
      map.getSource('trip-selection').setData(selectionFc(sel.lon, sel.lat));
    }
    setSelectionClearVisible(true);
  };

  entry.clearSelection = () => {
    clearLocalSelection();
    try {
      if (window.__tripTelemetry && window.__tripTelemetry.clearSelection) {
        window.__tripTelemetry.clearSelection();
      }
    } catch (_) {}
  };

  entry.setSelectionFromProps = (props, lngLat) => {
    const iso = props && props.recorded_at ? String(props.recorded_at) : null;
    const pointIndex = propNum(props && props.point_index);
    if (!iso && pointIndex == null) return;

    // Toggle off if clicking the same sample again.
    if (
      entry.selection &&
      ((iso && entry.selection.iso === iso) ||
        (pointIndex != null && entry.selection.point_index === pointIndex))
    ) {
      entry.clearSelection();
      return;
    }

    let lon = lngLat && lngLat.lng;
    let lat = lngLat && lngLat.lat;
    // Snap marker to the sample point when we still have points loaded.
    if (entry.points && pointIndex != null && entry.points[pointIndex]) {
      const p = entry.points[pointIndex];
      if (Number.isFinite(p.lon) && Number.isFinite(p.lat)) {
        lon = p.lon;
        lat = p.lat;
      }
    }

    applyLocalSelection({
      iso,
      point_index: pointIndex,
      lon,
      lat
    });

    try {
      if (window.__tripTelemetry && window.__tripTelemetry.selectByTime && iso) {
        window.__tripTelemetry.selectByTime(iso, pointIndex);
      }
    } catch (_) {}
  };

  // --- Stop hover (priority over route when both under cursor) ---
  map.on('mouseenter', 'trip-stops', (e) => {
    entry.overStop = true;
    map.getCanvas().style.cursor = 'pointer';
    popup.remove();
    const f = e.features && e.features[0];
    if (!f) return;
    const coords = f.geometry.coordinates.slice();
    const label = (f.properties && f.properties.dwell_label) || tt('js.map.stop', 'Stop');
    stopPopup
      .setLngLat(coords)
      .setHTML(`<div class="trip-stop-popup-inner"><strong>${escapeHtml(tt('js.map.stopped', 'Stopped'))}</strong><span>${escapeHtml(label)}</span></div>`)
      .addTo(map);
  });
  map.on('mouseleave', 'trip-stops', () => {
    entry.overStop = false;
    stopPopup.remove();
    if (!entry.overRoute) map.getCanvas().style.cursor = '';
  });

  // --- Route hover: velocity + RPM ---
  const onRouteMove = (e) => {
    if (entry.overStop) return;
    entry.overRoute = true;
    map.getCanvas().style.cursor = 'pointer';
    const f = e.features && e.features[0];
    if (!f) return;
    const hit = sampleNearLngLat(entry.points, f.properties, e.lngLat);
    popup
      .setLngLat(e.lngLat)
      .setHTML(routeHoverHtml(hit && hit.point))
      .addTo(map);
  };
  const onRouteLeave = () => {
    entry.overRoute = false;
    popup.remove();
    if (!entry.overStop) map.getCanvas().style.cursor = '';
  };
  // Interact only via the wide hit layer so line+hit don't double-fire (toggle off).
  map.on('mousemove', 'trip-line-hit', onRouteMove);
  map.on('mouseenter', 'trip-line-hit', onRouteMove);
  map.on('mouseleave', 'trip-line-hit', onRouteLeave);

  // --- Click route → sticky chart selection ---
  const onRouteClick = (e) => {
    if (e.originalEvent) {
      e.originalEvent.stopPropagation();
      // Prevent the map-level click clear handler in the same gesture.
      entry._ignoreNextMapClick = true;
    }
    const f = e.features && e.features[0];
    if (!f) return;
    const hit = sampleNearLngLat(entry.points, f.properties, e.lngLat);
    const props = hit
      ? { recorded_at: hit.point.recorded_at || null, point_index: hit.index }
      : { point_index: propNum(f.properties && f.properties.i0) };
    entry.setSelectionFromProps(props, e.lngLat);
  };
  map.on('click', 'trip-line-hit', onRouteClick);

  // Click stop → select that dwell start time as well.
  map.on('click', 'trip-stops', (e) => {
    if (e.originalEvent) {
      e.originalEvent.stopPropagation();
      entry._ignoreNextMapClick = true;
    }
    const f = e.features && e.features[0];
    if (!f) return;
    entry.setSelectionFromProps(f.properties || {}, {
      lng: f.geometry.coordinates[0],
      lat: f.geometry.coordinates[1]
    });
  });

  // Empty map click clears selection.
  map.on('click', () => {
    if (entry._ignoreNextMapClick) {
      entry._ignoreNextMapClick = false;
      return;
    }
    entry.clearSelection();
  });

  // Escape clears.
  if (!entry.onKey) {
    entry.onKey = (ev) => {
      if (ev.key === 'Escape') entry.clearSelection();
    };
    window.addEventListener('keydown', entry.onKey);
  }

  // Legend clear button. Kept on the entry so teardown can remove it: the button
  // outlives a map rebuild (style change, WebGL loss), and a stale listener would
  // keep clearing a destroyed map.
  const btn = document.getElementById('trip-selection-clear');
  if (btn && !entry.onClearClick) {
    entry.onClearClick = (ev) => {
      ev.preventDefault();
      entry.clearSelection();
    };
    entry.clearBtn = btn;
    btn.addEventListener('click', entry.onClearClick);
  }

  // Chart click → move the map pin to the nearest sample in time. Charts fire this
  // for their own clicks and when echoing a map click; either way the pin lands on
  // the same sample, and nothing is re-dispatched, so there is no loop.
  if (!entry.onTelemetrySelect) {
    entry.onTelemetrySelect = (ev) => {
      if (__tripMaps.get(entry._elId) !== entry) return;
      const iso = ev && ev.detail && ev.detail.iso;
      const idx = nearestPointIndexByTime(entry.points, iso);
      if (idx < 0) return;
      const p = entry.points[idx];
      applyLocalSelection({ iso: String(iso), point_index: idx, lon: p.lon, lat: p.lat });
    };
    window.addEventListener('trip-telemetry-select', entry.onTelemetrySelect);
  }

  // If charts clear selection (future), drop map pin.
  if (!entry.onTelemetryClear) {
    entry.onTelemetryClear = () => {
      clearLocalSelection();
    };
    window.addEventListener('trip-telemetry-clear', entry.onTelemetryClear);
  }
}

/** Index of the positioned sample closest in time to `iso`, or -1. */
function nearestPointIndexByTime(points, iso) {
  const target = parseTimeMs(iso);
  if (target == null || !points || !points.length) return -1;
  let best = -1;
  let bestD = Infinity;
  for (let i = 0; i < points.length; i++) {
    const p = points[i];
    if (!p || !Number.isFinite(p.lon) || !Number.isFinite(p.lat)) continue;
    const t = parseTimeMs(p.recorded_at);
    if (t == null) continue;
    const d = Math.abs(t - target);
    if (d < bestD) { bestD = d; best = i; }
  }
  return best;
}

/** Extra point highlights per map (speeding spots), kept across map rebuilds. */
const __tripHighlights = new Map();

function applyTripHighlights(entry) {
  const map = entry && entry.map;
  if (!map || !map.isStyleLoaded()) return;
  const fc = __tripHighlights.get(entry._elId) || emptyFc();
  const src = map.getSource('trip-highlights');
  if (src) {
    src.setData(fc);
    return;
  }
  map.addSource('trip-highlights', { type: 'geojson', data: fc });
  map.addLayer({
    id: 'trip-highlights',
    type: 'circle',
    source: 'trip-highlights',
    paint: {
      'circle-radius': 8,
      'circle-color': '#e5484d',
      'circle-opacity': 0.9,
      'circle-stroke-color': '#ffffff',
      'circle-stroke-width': 2,
    },
  });
  map.addLayer({
    id: 'trip-highlights-label',
    type: 'symbol',
    source: 'trip-highlights',
    layout: {
      'text-field': ['get', 'label'],
      'text-size': 11,
      'text-offset': [0, 1.5],
      'text-anchor': 'top',
    },
    paint: {
      'text-color': isLightTheme() ? '#b42318' : '#ff6b63',
      'text-halo-color': labelHalo(),
      'text-halo-width': 1.6
    },
  });
}

/** Replace the highlight points (a GeoJSON FeatureCollection string; empty hides). */
export function setTripMapHighlights(elId, json) {
  let fc;
  try { fc = JSON.parse(json); } catch (_) { fc = emptyFc(); }
  __tripHighlights.set(elId, fc || emptyFc());
  const entry = __tripMaps.get(elId);
  if (entry) {
    try { applyTripHighlights(entry); } catch (_) {}
  }
}

function restoreSelectionMarker(entry) {
  try { applyTripHighlights(entry); } catch (_) {}
  if (!entry.selection) {
    setSelectionClearVisible(false);
    if (entry.map.getSource('trip-selection')) {
      entry.map.getSource('trip-selection').setData(emptyFc());
    }
    return;
  }
  const sel = entry.selection;
  if (entry.map.getSource('trip-selection')) {
    entry.map.getSource('trip-selection').setData(selectionFc(sel.lon, sel.lat));
  }
  setSelectionClearVisible(true);
}

const __tripMaps = new Map();

function destroyTripMapEntry(elId, entry) {
  if (!entry) return;
  try { if (entry._arrowZoomTimer) clearTimeout(entry._arrowZoomTimer); } catch (_) {}
  try { if (entry.onKey) window.removeEventListener('keydown', entry.onKey); } catch (_) {}
  try { if (entry.onTelemetryClear) window.removeEventListener('trip-telemetry-clear', entry.onTelemetryClear); } catch (_) {}
  try { if (entry.onTelemetrySelect) window.removeEventListener('trip-telemetry-select', entry.onTelemetrySelect); } catch (_) {}
  try { entry.popup && entry.popup.remove(); } catch (_) {}
  try { entry.stopPopup && entry.stopPopup.remove(); } catch (_) {}
  try { entry.map && entry.map.remove(); } catch (_) {}
  try {
    if (entry.clearBtn && entry.onClearClick) {
      entry.clearBtn.removeEventListener('click', entry.onClearClick);
    }
  } catch (_) {}
  __tripMaps.delete(elId);
}

/** Identity of a sample list, so a pinned selection never carries over to another trip. */
function tripKeyOf(points) {
  if (!points || !points.length) return '';
  return `${points[0].recorded_at || ''}|${points[points.length - 1].recorded_at || ''}|${points.length}`;
}

/**
 * Blank the route while the next trip loads. The page reuses this map when only the
 * trip id changes; without this the previous trip's route stayed on screen.
 */
export function clearTripMap(elId) {
  const entry = __tripMaps.get(elId);
  if (!entry) return;
  entry.points = [];
  entry.stopFeatures = [];
  entry.selection = null;
  entry._tripKey = '';
  entry._lineFc = emptyFc();
  entry._arrowsFc = emptyFc();
  entry._stopsFc = emptyFc();
  const map = entry.map;
  if (!map || !map.isStyleLoaded()) return;
  for (const id of ['trip', 'trip-arrows', 'trip-stops', 'trip-selection']) {
    const src = map.getSource(id);
    if (src) src.setData(emptyFc());
  }
  try { entry.popup && entry.popup.remove(); } catch (_) {}
  try { entry.stopPopup && entry.stopPopup.remove(); } catch (_) {}
  setSelectionClearVisible(false);
  updateSpeedLegend(null, null, false);
}

/** Tear down MapLibre instance when the Leptos map component unmounts. */
export function disposeTripMap(elId) {
  __pendingTripMaps.delete(elId);
  __tripMapArgs.delete(elId);
  const entry = __tripMaps.get(elId);
  if (!entry) return;
  destroyTripMapEntry(elId, entry);
  try {
    const el = document.getElementById(elId);
    if (el) el.innerHTML = '';
  } catch (_) {}
}

export function renderTripMap(elId, geojson, pointsJson, trafficJson) {
  if (!window.maplibregl) {
    __pendingTripMaps.set(elId, [geojson, pointsJson, trafficJson]);
    loadMapLibre()
      .then(() => {
        const args = __pendingTripMaps.get(elId);
        __pendingTripMaps.delete(elId);
        if (args) renderTripMap(elId, ...args);
      })
      .catch((err) => console.error('MapLibre failed to load', err));
    return;
  }
  const el = document.getElementById(elId);
  if (!el) return;
  __tripMapArgs.set(elId, [geojson, pointsJson, trafficJson]);

  let points = [];
  try {
    points = typeof pointsJson === 'string' ? JSON.parse(pointsJson) : (pointsJson || []);
  } catch (_) {
    points = [];
  }
  if (!Array.isArray(points)) points = [];

  let trafficFrames = [];
  try {
    trafficFrames = typeof trafficJson === 'string' ? JSON.parse(trafficJson) : (trafficJson || []);
  } catch (_) {
    trafficFrames = [];
  }
  if (!Array.isArray(trafficFrames)) trafficFrames = [];

  let coordinates = points
    .filter((p) => p && Number.isFinite(p.lon) && Number.isFinite(p.lat))
    .map((p) => [p.lon, p.lat]);
  if (coordinates.length < 2 && geojson && Array.isArray(geojson.coordinates)) {
    coordinates = geojson.coordinates;
  }

  const speedBuilt = buildSpeedLineFeatures(points, coordinates, trafficFrames);
  const usedTraffic = speedBuilt.usedTraffic;
  const lineFc = { type: 'FeatureCollection', features: speedBuilt.features };
  const stopFeatures = buildStopFeatures(points);
  const stopsFc = { type: 'FeatureCollection', features: stopFeatures };
  // Initial arrows use a mid zoom; refined once the map reports real zoom.
  const initialZoom = (() => {
    const ex = __tripMaps.get(elId);
    if (ex && ex.map && typeof ex.map.getZoom === 'function') {
      try { return ex.map.getZoom(); } catch (_) {}
    }
    return 13;
  })();
  const arrowFeatures = buildArrowFeatures(points, stopFeatures, initialZoom);
  const arrowsFc = { type: 'FeatureCollection', features: arrowFeatures };

  if (usedTraffic) {
    const minEl = document.getElementById('trip-speed-min');
    const maxEl = document.getElementById('trip-speed-max');
    const bar = document.getElementById('trip-speed-bar');
    if (minEl) minEl.textContent = tt('js.map.free', 'Free');
    if (maxEl) maxEl.textContent = tt('js.map.jam', 'Jam');
    if (bar) {
      bar.classList.remove('is-empty');
      bar.style.background = trafficRampCss();
    }
    renderTrafficLegend(true);
  } else {
    updateSpeedLegend(speedBuilt.minSpeed, speedBuilt.maxSpeed, speedBuilt.hasSpeed);
  }

  let existing = __tripMaps.get(elId);
  // Recreate when style changes OR the DOM container was replaced (Leptos remount).
  const staleContainer = existing && existing.container && existing.container !== el;
  if (existing && (existing.style !== basemapStyle() || staleContainer)) {
    destroyTripMapEntry(elId, existing);
    existing = null;
    try { el.innerHTML = ''; } catch (_) {}
  }

  if (existing) {
    existing._elId = elId;
    existing.container = el;
    const tripKey = tripKeyOf(points);
    if (existing._tripKey !== tripKey) existing.selection = null;
    existing._tripKey = tripKey;
    existing.points = points;
    existing.stopFeatures = stopFeatures;
    existing._lineFc = lineFc;
    existing._arrowsFc = arrowsFc;
    existing._stopsFc = stopsFc;
    existing._coordinates = coordinates;
    existing._arrowsBuilt = false;
    existing._arrowZoomKey = null;
    const map = existing.map;
    bindStyleImageFallback(map);
    bindWebGlRecovery(map, existing);
    const setData = () => {
      if (__tripMaps.get(elId) !== existing) return;
      addTripLayers(map, lineFc, arrowsFc, stopsFc);
      bindTripInteractions(existing);
      bindArrowZoomRefresh(existing);
      refreshTripArrows(existing);
      restoreSelectionMarker(existing);
      fitTripBounds(map, coordinates);
    };
    if (map.isStyleLoaded()) setData();
    else map.once('load', setData);
    return;
  }

  el.innerHTML = '';
  const style = basemapStyle();
  const map = new maplibregl.Map({
    container: el,
    style,
    center: coordinates[0] || [0, 0],
    zoom: coordinates.length ? 13 : 1,
    pitch: TRIP_MAP_PITCH,
    bearing: TRIP_MAP_BEARING,
    attributionControl: true,
    // Slightly lighter GPU use on phones (many ECharts + one GL map).
    antialias: false,
    maxPitch: 60,
    failIfMajorPerformanceCaveat: false
  });
  map.addControl(
    new maplibregl.NavigationControl({ showCompass: true, visualizePitch: true }),
    'top-right'
  );

  const popup = new maplibregl.Popup({
    closeButton: false,
    closeOnClick: false,
    offset: 14,
    className: 'trip-route-popup'
  });
  const stopPopup = new maplibregl.Popup({
    closeButton: false,
    closeOnClick: false,
    offset: 14,
    className: 'trip-stop-popup'
  });

  const entry = {
    map,
    container: el,
    popup,
    stopPopup,
    style,
    points,
    stopFeatures,
    selection: null,
    _tripKey: tripKeyOf(points),
    bound: false,
    overStop: false,
    overRoute: false,
    _arrowZoomBound: false,
    _arrowZoomTimer: null,
    _arrowsBuilt: false,
    _arrowZoomKey: null,
    _lineFc: lineFc,
    _arrowsFc: arrowsFc,
    _stopsFc: stopsFc,
    _coordinates: coordinates
  };
  entry._elId = elId;
  entry._onWebGlRestored = () => {
    if (__tripMaps.get(elId) !== entry) return;
    try {
      // Layers/sources may survive; re-assert trip overlays + custom images.
      addTripLayers(map, entry._lineFc || emptyFc(), entry._arrowsFc || emptyFc(), entry._stopsFc || emptyFc());
      entry.bound = false;
      bindTripInteractions(entry);
      bindArrowZoomRefresh(entry);
      refreshTripArrows(entry);
      restoreSelectionMarker(entry);
    } catch (err) {
      console.warn('trip map restore after WebGL loss failed', err);
    }
  };
  __tripMaps.set(elId, entry);

  bindStyleImageFallback(map);
  bindWebGlRecovery(map, entry);

  map.on('load', () => {
    // Component may have unmounted before style finished loading.
    if (__tripMaps.get(elId) !== entry) return;
    addTripLayers(map, lineFc, arrowsFc, stopsFc);
    bindTripInteractions(entry);
    bindArrowZoomRefresh(entry);
    refreshTripArrows(entry);
    restoreSelectionMarker(entry);
    fitTripBounds(map, coordinates);
  });
}
"#)]
extern "C" {
    fn renderTripMap(el_id: &str, geojson: &JsValue, points_json: &str, traffic_json: &str);
    fn setTripMapSpeedUnit(unit: &str);
    fn setTripMapHighlights(el_id: &str, json: &str);
    fn disposeTripMap(el_id: &str);
    fn clearTripMap(el_id: &str);
}

#[component]
pub fn TripMap(
    geojson: Signal<Option<serde_json::Value>>,
    #[prop(into)] points: Signal<Vec<TripPoint>>,
    #[prop(into, optional)] traffic_frames: Option<Signal<Vec<crate::api::TripTrafficFrame>>>,
) -> impl IntoView {
    let id = "trip-map";
    let prefs = crate::units::use_unit_prefs();
    let traffic_frames = traffic_frames.unwrap_or_else(|| Signal::derive(Vec::new));

    // Always tear down MapLibre when this component leaves the tree so a remount
    // does not reuse a map bound to a disposed DOM node / reactive scope.
    on_cleanup(move || {
        disposeTripMap(id);
    });

    // Only the speed unit affects the map; a Memo so other preference changes
    // (economy unit, timezone…) do not re-serialise and redraw every point.
    let speed_unit = Memo::new(move |_| prefs.with(|p| p.labels.speed.to_string()));

    Effect::new(move |_| {
        // Prefer try_* so a late effect tick after unmount cannot panic the SPA.
        let Some(unit) = speed_unit.try_get() else {
            return;
        };
        setTripMapSpeedUnit(&unit);
        let Some(gj) = geojson.try_get() else {
            return;
        };
        // Serialised in place: `try_get` would clone up to 2,000 points first.
        let Some((n_points, pts_json)) = points.try_with(|pts| {
            (
                pts.len(),
                serde_json::to_string(pts).unwrap_or_else(|_| "[]".into()),
            )
        }) else {
            return;
        };
        let frames = traffic_frames.try_get().unwrap_or_default();
        // Need either a line payload or enough points to draw.
        if gj.is_none() && n_points < 2 {
            clearTripMap(id);
            return;
        }
        let gj_val = gj.unwrap_or_else(|| {
            serde_json::json!({
                "type": "LineString",
                "coordinates": []
            })
        });
        let Ok(js) = serde_wasm_bindgen_compat(&gj_val) else {
            return;
        };
        let traffic_json = serde_json::to_string(&frames).unwrap_or_else(|_| "[]".into());
        renderTripMap(id, &js, &pts_json, &traffic_json);
    });
    view! { <div id=id class="map"></div> }
}

/// Mark points on the trip map (speeding spots, #125): `(lon, lat, label)`.
/// An empty list clears them.
pub fn set_trip_map_highlights(points: &[(f64, f64, String)]) {
    let fc = serde_json::json!({
        "type": "FeatureCollection",
        "features": points.iter().map(|(lon, lat, label)| serde_json::json!({
            "type": "Feature",
            "properties": { "label": label },
            "geometry": { "type": "Point", "coordinates": [lon, lat] },
        })).collect::<Vec<_>>(),
    });
    setTripMapHighlights("trip-map", &fc.to_string());
}

fn serde_wasm_bindgen_compat(v: &serde_json::Value) -> Result<JsValue, String> {
    let s = serde_json::to_string(v).map_err(|e| e.to_string())?;
    js_sys::JSON::parse(&s).map_err(|e| format!("{e:?}"))
}

#[wasm_bindgen(inline_js = r#"
/** UI text published by the app (src/i18n.rs) for the current language. */
function tt(key, fallback) {
  const table = window.__ctpI18n;
  return (table && table[key]) || fallback;
}

// Text for setHTML popups. Labels come from feature properties (server data), so
// they must not be able to inject markup if they ever become user-editable.
function escapeHtml(s) {
  return String(s).replace(/[&<>"']/g, (c) =>
    ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]);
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
/** Stylesheet counterpart of loadVendorScript; resolves once applied (errors too). */
function loadVendorCss(href) {
  const loads = (window.__ctpVendorLoads = window.__ctpVendorLoads || {});
  if (!loads[href]) {
    loads[href] = new Promise((resolve) => {
      const l = document.createElement('link');
      l.rel = 'stylesheet';
      l.href = href;
      // A missing stylesheet degrades the controls, not the map: never block on it.
      l.onload = l.onerror = () => resolve();
      document.head.appendChild(l);
    });
  }
  return loads[href];
}

/** Latest mount request while MapLibre is still loading. */
let __routeOptPending = null;

// Basemap follows the app theme (see the trip map module).
const routeOptLight = () => document.documentElement.dataset.theme === 'light';
const routeOptStyle = () =>
  `https://tiles.openfreemap.org/styles/${routeOptLight() ? 'liberty' : 'dark'}`;
let __routeOptMapStyle = null;
/** Last mount, replayed on a theme change so the basemap matches. */
let __routeOptLast = null;
new MutationObserver(() => {
  const last = __routeOptLast;
  if (!__routeOptMap || !last || __routeOptMapStyle === routeOptStyle() || !last.host.isConnected) return;
  disposeRouteOptMap();
  mountRouteOptMap(last.host, last.geojson);
}).observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme'] });
// Saturated solid colors for *your* recorded path variants.
const VARIANT_COLORS = ['#0077ff', '#00c853', '#ffd600', '#00e5ff', '#304ffe', '#76ff03'];
// Distinct magenta/rose family for OpenRouteService alternatives (always dashed).
const ORS_COLORS = ['#ff2d95', '#ff9100', '#d500f9', '#ff1744'];
let __routeOptMap = null;
let __routeOptHost = null;
let __routeOptPopup = null;
/** Variant picked in the page's list (sticky) and the one previewed on hover. */
let __routeOptSel = { selected: null, hovered: null };
/** Bounds of every line, to zoom back out when the selection is cleared. */
let __routeOptAllBounds = null;
/** Never a real `variant_id`: filters built from it match nothing. */
const ROUTE_OPT_NO_ID = '\u0000none';
const ROUTE_OPT_SELECTED_LAYERS = ['route-opt-selected-casing', 'route-opt-selected-glow', 'route-opt-selected-line'];
const ROUTE_OPT_HOVER_LAYERS = ['route-opt-hover-glow', 'route-opt-hover-line'];

/** OpenFreeMap Liberty sometimes references sprite icons not in the sprite sheet. */
function bindStyleImageFallback(map) {
  if (map.__styleImageFallbackBound) return;
  map.__styleImageFallbackBound = true;
  map.on('styleimagemissing', (e) => {
    const id = e && e.id;
    if (!id || map.hasImage(id)) return;
    try {
      // 1×1 transparent placeholder — silences console spam; POI icon stays blank.
      map.addImage(id, { width: 1, height: 1, data: new Uint8Array(4) });
    } catch (_) { /* ignore races */ }
  });
}

function bindWebGlRecovery(map, entry) {
  if (map.__webglRecoveryBound) return;
  map.__webglRecoveryBound = true;
  map.on('webglcontextlost', (e) => {
    // Allow the browser to restore the context instead of permanent blank map.
    try { if (e && e.originalEvent && e.originalEvent.preventDefault) e.originalEvent.preventDefault(); } catch (_) {}
    try { if (e && e.preventDefault) e.preventDefault(); } catch (_) {}
    console.warn('Map WebGL context lost; waiting for restore');
  });
  map.on('webglcontextrestored', () => {
    console.warn('Map WebGL context restored; re-adding images and layers');
    try {
      // Custom images are gone after context loss.
      map.__styleImageFallbackBound = false;
      bindStyleImageFallback(map);
      map.resize();
    } catch (_) {}
  });
}

function routeOptDisplayLabel(props) {
  if (!props) return '';
  const raw = props.label || '';
  if (props.kind === 'ors') {
    const name = raw.replace(/^ORS\s+/i, '') || tt('js.route.alternative', 'alternative');
    return tt('js.route.router_prefix', 'Router ·') + ' ' + name;
  }
  return tt('js.route.variant_prefix', 'Variant ·') + ' ' + (raw || tt('js.route.path', 'path'));
}

function routeOptColorFor(props) {
  const palette = props && props.kind === 'ors' ? ORS_COLORS : VARIANT_COLORS;
  let idx = Number(props && props.color_index);
  if (!Number.isFinite(idx) || idx < 0) idx = 0;
  idx = Math.floor(idx) % palette.length;
  if (idx < 0) idx += palette.length;
  return palette[idx] || palette[0];
}

function enrichRouteOptGeojson(data) {
  const features = (data && data.features) ? data.features : [];
  // Assign concrete hex colors here. MapLibre `at`/`literal` color expressions
  // were failing at paint time, leaving only the dark halo (looks black/transparent).
  const out = features.map((f) => {
    const props = Object.assign({}, f.properties || {});
    props.display_label = routeOptDisplayLabel(props);
    props.kind_label = props.kind === 'ors' ? 'OpenRouteService' : tt('js.route.your_path', 'Your path');
    // The page stamps `route_color` from the same palette as its list swatches;
    // fall back to the index-based pick for features it did not recognise.
    props.route_color = (typeof props.route_color === 'string' && props.route_color) || routeOptColorFor(props);
    if (props.variant_id != null) props.variant_id = String(props.variant_id);
    return {
      type: 'Feature',
      properties: props,
      geometry: f.geometry,
    };
  });
  return { type: 'FeatureCollection', features: out };
}

export function disposeRouteOptMap() {
  __routeOptPending = null;
  try {
    if (__routeOptPopup) {
      __routeOptPopup.remove();
    }
  } catch (e) {}
  __routeOptPopup = null;
  try {
    if (__routeOptMap) {
      __routeOptMap.remove();
    }
  } catch (e) {}
  __routeOptMap = null;
  __routeOptHost = null;
  __routeOptSel = { selected: null, hovered: null };
  __routeOptAllBounds = null;
}

/** Filter matching the one variant line with this id (nothing for ROUTE_OPT_NO_ID). */
function routeOptVariantFilter(id) {
  return ['all',
    ['==', ['get', 'kind'], 'variant'],
    ['==', ['to-string', ['coalesce', ['get', 'variant_id'], '']], id || ROUTE_OPT_NO_ID]];
}

/**
 * Restyle for the current selection without touching sources or rebuilding
 * layers: the focus layers (created once, above every other line) are pointed at
 * the chosen feature by filter, and the base layers are dimmed by paint property.
 */
function applyRouteOptSelection(map) {
  if (!map || !map.getLayer('route-opt-selected-line')) return;
  const sel = __routeOptSel.selected || '';
  const hov = __routeOptSel.hovered && __routeOptSel.hovered !== sel ? __routeOptSel.hovered : '';
  ROUTE_OPT_SELECTED_LAYERS.forEach((id) => map.setFilter(id, routeOptVariantFilter(sel)));
  ROUTE_OPT_HOVER_LAYERS.forEach((id) => map.setFilter(id, routeOptVariantFilter(hov)));
  const focused = !!(sel || hov);
  // Dim, never hide: the other paths stay readable as context.
  map.setPaintProperty('route-opt-variant-line', 'line-opacity', focused ? 0.3 : 1.0);
  map.setPaintProperty('route-opt-variant-halo', 'line-opacity', focused ? 0.1 : 0.28);
  map.setPaintProperty('route-opt-ors-line', 'line-opacity', focused ? 0.3 : 0.95);
  map.setPaintProperty('route-opt-ors-halo', 'line-opacity', focused ? 0.08 : 0.22);
  const idExpr = ['to-string', ['coalesce', ['get', 'variant_id'], '']];
  map.setPaintProperty('route-opt-labels', 'text-opacity', focused
    ? ['case',
        ['any', ['==', idExpr, sel || ROUTE_OPT_NO_ID], ['==', idExpr, hov || ROUTE_OPT_NO_ID]], 1.0,
        0.35]
    : 1.0);
  // Let the focused label win placement collisions against its neighbours.
  map.setLayoutProperty('route-opt-labels', 'symbol-sort-key', focused
    ? ['case', ['==', idExpr, sel || hov], 0, 1]
    : 0);
}

/**
 * Highlight `selected` (sticky) and preview `hovered` (lighter); null clears.
 * `bounds` is `[minLon, minLat, maxLon, maxLat]` of the selected line. The view
 * only moves when the selection itself changes: to the chosen line, or back out
 * to every line once it is cleared. Hover never moves the map.
 */
export function setRouteOptSelection(selected, hovered, bounds) {
  const prev = __routeOptSel.selected;
  __routeOptSel = { selected: selected || null, hovered: hovered || null };
  const map = __routeOptMap;
  if (!map) return;
  try { applyRouteOptSelection(map); } catch (e) { console.warn('route selection style', e); }
  if (__routeOptSel.selected === prev) return;
  const target = __routeOptSel.selected
    ? (bounds && bounds.length === 4 ? [[bounds[0], bounds[1]], [bounds[2], bounds[3]]] : null)
    : __routeOptAllBounds;
  if (!target) return;
  const reduce = window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches;
  try {
    map.fitBounds(target, { padding: 64, maxZoom: 15, duration: reduce ? 0 : 700 });
  } catch (_) {}
}

function ensureRouteOptLayers(map) {
  if (map.getSource('route-opt')) return;

  map.addSource('route-opt', {
    type: 'geojson',
    data: { type: 'FeatureCollection', features: [] },
  });

  // ORS first (under variants): dashed hot family
  map.addLayer({
    id: 'route-opt-ors-halo',
    type: 'line',
    source: 'route-opt',
    filter: ['==', ['get', 'kind'], 'ors'],
    layout: { 'line-cap': 'round', 'line-join': 'round' },
    paint: {
      // Soft dark outline only — color comes from the dashed line above it
      'line-color': '#111827',
      'line-width': 6,
      'line-opacity': 0.22,
      'line-dasharray': [2.5, 1.6],
    },
  });
  map.addLayer({
    id: 'route-opt-ors-line',
    type: 'line',
    source: 'route-opt',
    filter: ['==', ['get', 'kind'], 'ors'],
    layout: { 'line-cap': 'butt', 'line-join': 'round' },
    paint: {
      // Pre-baked hex on each feature (see enrichRouteOptGeojson)
      'line-color': ['to-color', ['get', 'route_color']],
      'line-width': 3.25,
      'line-opacity': 0.95,
      // Long dashes read clearly against solid variants
      'line-dasharray': [4, 2.5],
    },
  });

  // Your variants on top: thick solid
  map.addLayer({
    id: 'route-opt-variant-halo',
    type: 'line',
    source: 'route-opt',
    filter: ['==', ['get', 'kind'], 'variant'],
    layout: { 'line-cap': 'round', 'line-join': 'round' },
    paint: {
      'line-color': '#111827',
      'line-width': 10,
      'line-opacity': 0.28,
    },
  });
  map.addLayer({
    id: 'route-opt-variant-line',
    type: 'line',
    source: 'route-opt',
    filter: ['==', ['get', 'kind'], 'variant'],
    layout: { 'line-cap': 'round', 'line-join': 'round' },
    paint: {
      'line-color': ['to-color', ['get', 'route_color']],
      'line-width': 6.5,
      'line-opacity': 1.0,
    },
  });

  // Focus layers: redraw the hovered / selected variant above every other line
  // (overlapping paths share long stretches). They start matching nothing;
  // applyRouteOptSelection re-points them by filter. The line keeps its own
  // color so it still matches the list swatch; the white casing is the cue.
  const focusLayer = (id, paint) => map.addLayer({
    id,
    type: 'line',
    source: 'route-opt',
    filter: routeOptVariantFilter(''),
    layout: { 'line-cap': 'round', 'line-join': 'round' },
    paint,
  });
  focusLayer('route-opt-hover-glow', { 'line-color': '#ffffff', 'line-width': 11, 'line-opacity': 0.8 });
  focusLayer('route-opt-hover-line', {
    'line-color': ['to-color', ['get', 'route_color']],
    'line-width': 7.5,
    'line-opacity': 1.0,
  });
  focusLayer('route-opt-selected-casing', { 'line-color': '#111827', 'line-width': 20, 'line-opacity': 0.6 });
  focusLayer('route-opt-selected-glow', { 'line-color': '#ffffff', 'line-width': 16, 'line-opacity': 1.0 });
  focusLayer('route-opt-selected-line', {
    'line-color': ['to-color', ['get', 'route_color']],
    'line-width': 10,
    'line-opacity': 1.0,
  });

  // On-path labels (kind · name)
  map.addLayer({
    id: 'route-opt-labels',
    type: 'symbol',
    source: 'route-opt',
    layout: {
      'symbol-placement': 'line-center',
      'text-field': ['get', 'display_label'],
      'text-size': 13,
      'text-font': ['Noto Sans Regular'],
      'text-max-angle': 30,
      'text-allow-overlap': false,
      'text-ignore-placement': false,
      'symbol-spacing': 320,
    },
    paint: {
      'text-color': ['to-color', ['coalesce', ['get', 'route_color'], '#1e3a8a']],
      'text-halo-color': routeOptLight() ? 'rgba(255,255,255,0.96)' : 'rgba(8,9,13,0.96)',
      'text-halo-width': 2.0,
      'text-halo-blur': 0.4,
    },
  });

  // Wide invisible hit layer for hover
  map.addLayer({
    id: 'route-opt-hit',
    type: 'line',
    source: 'route-opt',
    paint: {
      'line-color': '#000000',
      'line-width': 16,
      'line-opacity': 0.01,
    },
  });

  __routeOptPopup = new maplibregl.Popup({
    closeButton: false,
    closeOnClick: false,
    offset: 10,
    className: 'trip-route-popup route-opt-popup',
  });

  map.on('mousemove', 'route-opt-hit', (e) => {
    if (!e.features || !e.features.length) return;
    map.getCanvas().style.cursor = 'pointer';
    const f = e.features[0];
    const props = f.properties || {};
    const kind = props.kind === 'ors'
      ? tt('js.route.ors_alt', 'OpenRouteService alternative')
      : tt('js.route.variant_kind', 'Your path variant');
    const name = props.label || '';
    const title = props.kind === 'ors'
      ? (name.replace(/^ORS\s+/i, '') || tt('js.route.router_alt', 'Router alt'))
      : (name || tt('js.route.variant', 'Variant'));
    const html =
      '<div class="route-opt-popup-inner">' +
      '<span class="route-opt-popup-kind ' + (props.kind === 'ors' ? 'is-ors' : 'is-variant') + '">' +
      escapeHtml(kind) +
      '</span>' +
      '<strong>' + escapeHtml(title) + '</strong>' +
      '<span class="route-opt-popup-style">' +
      (props.kind === 'ors'
        ? tt('js.route.dashed', 'Dashed line · router estimate')
        : tt('js.route.solid', 'Solid line · recorded trips')) +
      '</span></div>';
    __routeOptPopup.setLngLat(e.lngLat).setHTML(html).addTo(map);
  });
  map.on('mouseleave', 'route-opt-hit', () => {
    map.getCanvas().style.cursor = '';
    if (__routeOptPopup) __routeOptPopup.remove();
  });
  // Clicking one of your lines selects its variant in the page. Where paths
  // overlap, repeated clicks cycle through every variant under the cursor
  // (the page toggles: re-sending the selected id clears it).
  map.on('click', 'route-opt-hit', (e) => {
    const ids = [];
    (e.features || []).forEach((f) => {
      const p = f.properties || {};
      if (p.kind === 'variant' && p.variant_id != null && !ids.includes(String(p.variant_id))) {
        ids.push(String(p.variant_id));
      }
    });
    if (!ids.length) return;
    const at = ids.indexOf(__routeOptSel.selected);
    const id = at >= 0 && ids.length > 1 ? ids[(at + 1) % ids.length] : ids[at >= 0 ? at : 0];
    window.dispatchEvent(new CustomEvent('route-opt-variant-select', { detail: { id } }));
  });
}

export function mountRouteOptMap(host, geojson) {
  if (!host) return;
  if (typeof window.maplibregl === 'undefined') {
    __routeOptPending = { host, geojson };
    Promise.all([
      loadVendorCss('/vendor/maplibre-gl.css'),
      loadVendorScript('/vendor/maplibre-gl.js', 'maplibregl'),
    ])
      .then(() => {
        const p = __routeOptPending;
        __routeOptPending = null;
        if (p && p.host.isConnected) mountRouteOptMap(p.host, p.geojson);
      })
      .catch((err) => console.error('MapLibre failed to load', err));
    return;
  }
  if (__routeOptMap && __routeOptHost !== host) {
    disposeRouteOptMap();
  }
  const raw = typeof geojson === 'string' ? JSON.parse(geojson) : geojson;
  const data = enrichRouteOptGeojson(raw || {});
  __routeOptLast = { host, geojson };
  if (!__routeOptMap) {
    __routeOptMapStyle = routeOptStyle();
    __routeOptMap = new maplibregl.Map({
      container: host,
      style: __routeOptMapStyle,
      center: [0, 20],
      zoom: 2,
      pitch: 40,
      bearing: 8,
      attributionControl: true,
      antialias: false,
      maxPitch: 60,
      failIfMajorPerformanceCaveat: false,
    });
    __routeOptMap.addControl(new maplibregl.NavigationControl({ visualizePitch: true }), 'top-right');
    bindStyleImageFallback(__routeOptMap);
    bindWebGlRecovery(__routeOptMap, null);
    __routeOptHost = host;
  }
  const map = __routeOptMap;
  bindStyleImageFallback(map);
  const apply = () => {
    ensureRouteOptLayers(map);
    const src = map.getSource('route-opt');
    if (src) src.setData(data);
    try {
      const bounds = new maplibregl.LngLatBounds();
      let any = false;
      (data.features || []).forEach((f) => {
        const coords = f.geometry && f.geometry.coordinates;
        if (!coords) return;
        coords.forEach((c) => {
          if (Array.isArray(c) && c.length >= 2) {
            bounds.extend([c[0], c[1]]);
            any = true;
          }
        });
      });
      if (any) {
        __routeOptAllBounds = bounds;
        map.fitBounds(bounds, { padding: 56, maxZoom: 14, duration: 0 });
      }
    } catch (e) {}
    try { applyRouteOptSelection(map); } catch (e) {}
  };
  if (map.isStyleLoaded()) apply();
  else map.once('load', apply);
}
"#)]
extern "C" {
    #[wasm_bindgen(js_name = mountRouteOptMap)]
    fn mount_route_opt_map_js(host: &web_sys::HtmlElement, geojson: &JsValue);

    #[wasm_bindgen(js_name = disposeRouteOptMap)]
    fn dispose_route_opt_map_js();

    #[wasm_bindgen(js_name = setRouteOptSelection)]
    fn set_route_opt_selection_js(
        selected: Option<String>,
        hovered: Option<String>,
        bounds: &JsValue,
    );
}

/// Window event carrying `detail: { id }` when a variant line is clicked on the
/// corridor map. The page decides what a click means (select / toggle).
pub const ROUTE_OPT_VARIANT_SELECT_EVENT: &str = "route-opt-variant-select";

/// Highlight `selected` on the corridor map and preview `hovered`; the others
/// are dimmed. `bounds` (`[min_lon, min_lat, max_lon, max_lat]`) of the selected
/// line is where the view flies when the selection changes.
pub fn set_route_opt_selection(
    selected: Option<&str>,
    hovered: Option<&str>,
    bounds: Option<[f64; 4]>,
) {
    let bounds = bounds.map_or(JsValue::NULL, |b| js_sys::Float64Array::from(&b[..]).into());
    set_route_opt_selection_js(
        selected.map(str::to_owned),
        hovered.map(str::to_owned),
        &bounds,
    );
}

/// Mount corridor comparison map (variants + ORS lines).
pub fn mount_route_opt_map(host: &web_sys::HtmlElement, geo: &serde_json::Value) {
    if let Ok(js) = serde_wasm_bindgen_compat(geo) {
        mount_route_opt_map_js(host, &js);
    }
}

pub fn dispose_route_opt_map() {
    dispose_route_opt_map_js();
}
