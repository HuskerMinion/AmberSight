// livetl.js - timeline mode on the Live page.
//
// The grid keeps its cameras/layout/page; every tile plays its recording at one shared
// playhead and a strip docked below the grid shows recorded spans and alert markers.
// Clicking a tile makes that camera fill the grid area (strip shows only its data).
//
// Tiles play /api/playback windows (plain MP4 URLs, the session cookie authenticates).
// Each tile owns two <video> elements: the next window is loaded into the hidden one
// before the current one ends, so playback continues without a gap.

import { t } from './i18n.js';
import { playVideo, $, state, api, bus, enc, esc, ic, can, camFromId, toast, pad2, SPEEDS, REVERSE_SPEEDS, MAX_RATE, speedLabel, speedOptions, objName, fmtWhen, safeRate, lowQ, dataSaver, bigQ, overlayOpen, backLayer, overlaysChanged } from './core.js';
import { isActive } from './nav.js';
import * as Live from './live.js';
import { tvOn, tvOne, enterTv, exitTv, setOneQuiet, setEscFirst } from './fullscreen.js';
import { showPreview, showPreviewFrame, hidePreview } from './preview.js';
import { exportDialog } from './export.js';
import { createZoom } from './zoom.js';
import { openCalendar, closeCalendar } from './calendar.js';
import * as Bm from './bookmarks.js';

const WIN = 5 * 60000;           // playback window per request
const FIRST_WIN = 60000;         // the first window after a click: fewer recordings to open, so it starts sooner
const MIN_VIEW = 10000;          // closest zoom (10 s)
const MAX_VIEW = 7 * 86400000;   // furthest zoom
const LEAD = 2000;               // land this long before an alert
const STEP_AGAIN_MS = 10000;     // a step again this soon goes on from the alert just landed on (as the app)
const CLUSTER_PX = 34;
const zoomViews = new Map();     // camera id -> its zoom {s, fx, fy}, while the timeline is open (grid and one camera)

const S = {
  on: false, inited: false,
  shown: [], solo: null,
  view: { from: 0, to: 0 },
  playhead: 0, playing: true, speed: 1, anchorHead: 0, anchorWall: 0, scrubbing: false,
  // At the live edge: the cameras' live streams show, the playhead stays at now.
  live: false,
  // Show what the AI saw (boxes on the video); remembered per browser.
  boxes: (() => { try { return localStorage.getItem('ambs.tlBoxes') === '1'; } catch (e) { return false; } })(),
  // The detection pictures above the controls; remembered per browser. Off
  // at first on a phone, where the picture needs the room.
  dets: (() => { try { const v = localStorage.getItem('ambs.tlDets'); if (v !== null) return v === '1'; } catch (e) { /* not remembered */ } return !window.matchMedia('(max-width: 560px), (max-height: 500px) and (pointer: coarse)').matches; })(),
  fromFull: null, seq: 0, fetchTimer: 0, stepBusy: false, groups: [], noteTimer: 0, lastSec: -1, headVisible: true,
};
const D = { range: null, spans: {}, card: {}, ev: [], sig: [] };
const SIG_MAX = 8;                // signal lanes shown at most
const SIG_LANE = 14;              // px per lane
const LIVE_EDGE_MS = 1500;       // this close to now is live
const LIVE_POLL_MS = 5000;       // new recordings while live
const LIVE_GROW_MS = 120000;     // a span ending this recently runs on to now while live
const players = new Set();

// ---------- alert kinds ----------
const VEH = new Set(['car', 'truck', 'bus', 'motorcycle', 'bicycle', 'vehicle', 'van', 'bike', 'motorbike', 'suv']);
const ANI = new Set(['dog', 'cat', 'bird', 'animal', 'pet', 'horse', 'cow', 'sheep', 'bear', 'fox', 'deer', 'squirrel', 'rabbit', 'raccoon', 'coyote']);
// (face and package have no sprite icon in the page: drawn inline, see kIcon.)
const KINDS = {
  face: { ic: 'face', label: t('livetl.label_face', 'Face'), rank: 6 },
  package: { ic: 'package', label: t('livetl.label_package', 'Package'), rank: 5 },
  person: { ic: 'person', label: t('livetl.label_person', 'Person'), rank: 4 },
  vehicle: { ic: 'car', label: t('livetl.label_vehicle', 'Vehicle'), rank: 3 },
  animal: { ic: 'paw', label: t('livetl.label_animal', 'Animal'), rank: 2 },
  other: { ic: 'alert', label: t('livetl.label_alert', 'Alert'), rank: 1 },
};
const KIND_ORDER = ['person', 'vehicle', 'animal', 'face', 'package', 'other'];
const SVG_ICONS = {
  face: '<circle cx="12" cy="12" r="9"/><path d="M8.5 14.2c.9 1.1 2 1.6 3.5 1.6s2.6-.5 3.5-1.6"/><path d="M9 9.5v.5M15 9.5v.5"/>',
  package: '<path d="M21 8 12 3 3 8v8l9 5 9-5z"/><path d="M3 8l9 5 9-5M12 13v8"/><path d="M7.5 5.5l9 5"/>',
};
// The detection pictures button: three frames side by side.
const DETS_ICON = '<svg class="ic" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="6" width="6" height="12" rx="1.5"/><rect x="9" y="6" width="6" height="12" rx="1.5"/><rect x="16" y="6" width="6" height="12" rx="1.5"/></svg>';
function kIcon(k) {
  const n = KINDS[k].ic;
  return SVG_ICONS[n] ? '<svg class="ic" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">' + SVG_ICONS[n] + '</svg>' : ic(n);
}
// Alert type filter (empty = show every type); affects markers and prev/next.
const kindsOn = new Set();
const passes = (e) => !kindsOn.size || kindsOf(e).some(k => kindsOn.has(k));

// Every kind an alert is (a recognized face is also a person), best first.
function kindsOf(e) {
  const o = (e.objects || []).map(x => String(x).toLowerCase());
  const out = [];
  if (o.some(x => x.startsWith('package'))) out.push('package');
  if (o.some(x => x === 'face' || x === 'faces' || x === 'unknown face' || x.endsWith(' face'))) out.push('face');
  if (o.some(x => x === 'person' || x === 'people' || x === 'human' || x === 'pedestrian')) out.push('person');
  if (o.some(x => VEH.has(x))) out.push('vehicle');
  if (o.some(x => ANI.has(x))) out.push('animal');
  if (!out.length) out.push('other');
  return out;
}
function kindOf(e) { return kindsOf(e).reduce((a, b) => (KINDS[b].rank > KINDS[a].rank ? b : a)); }

// ---------- data ----------
// (The page's camera list can be empty for a moment while it is refreshed;
// the names from before stand in, so marks and recordings do not vanish.)
let lastNames = [];
const shownNames = () => {
  const n = S.shown.map(id => { const c = camFromId(id); return c ? c.name : null; }).filter(Boolean);
  if (n.length || !S.shown.length) lastNames = n;
  return n.length ? n : lastNames;
};
const landing = (e) => e.start * 1000 - LEAD;

function mergeSpans(list) {
  list.sort((a, b) => a[0] - b[0]);
  const out = [];
  for (const [a, b] of list) {
    const l = out[out.length - 1];
    if (l && a - l[1] <= 1500) { if (b > l[1]) l[1] = b; } else out.push([a, b]);
  }
  return out;
}
// Whether camera `name` is recording now, its last saved recording ending at
// `end`: online and recording all the time (then the recording being written
// is the gap since), or recording on motion and saved moments ago.
function recordingNow(name, end, now) {
  const c = (state.cams || []).find(x => x.name === name);
  if (!c || !c.online || !c.record || c.enabled === false) return false;
  const always = !c.record_motion_only || c.record_sub;
  return now - end < (always ? LIVE_GROW_MS : 20000);
}
// A camera's recorded spans; while live, one that ended moments ago runs on
// to now (the recording being written is not listed until it closes).
function spansOf(name) {
  const sp = D.spans[name] || [];
  if (!S.live || !sp.length) return sp;
  const now = Date.now(), last = sp[sp.length - 1];
  return recordingNow(name, last[1], now) ? sp.slice(0, -1).concat([[last[0], now]]) : sp;
}
function spanAt(name, ms) { return spansOf(name).find(s => ms >= s[0] - 1500 && ms <= s[1] + 1500) || null; }
// The next stretch of recording starting after `ms`, if any.
function spanAfter(name, ms) { return spansOf(name).filter(s => s[0] > ms).sort((a, b) => a[0] - b[0])[0] || null; }
// Off live, a moment after a camera's last saved recording while that camera
// records now: the recording being written, listed once it closes.
function unsaved(name, ms) {
  const sp = D.spans[name] || [], now = Date.now();
  if (!sp.length || ms > now) return false;
  const end = sp[sp.length - 1][1];
  return ms > end && recordingNow(name, end, now);
}
// A tile's text for a moment with nothing to play.
function noRecText(name, ms) {
  return unsaved(name, ms) ? t('livetl.not_saved_yet', 'Recording, not saved yet') : t('livetl.no_recording', 'No recording');
}
function recorded(name, ms) {
  const r = D.range;
  if (!r || ms < r[0] || ms > r[1]) return true;       // unknown: try
  return !!spanAt(name, ms);
}

// Seconds per slot the server groups alerts into for this view (about 8 px of
// strip; marks closer than CLUSTER_PX merge anyway); 0 = every alert, for
// views up to a couple of hours.
function wantBucket() {
  const W = ($('tlArea') && $('tlArea').clientWidth) || 800;
  const s = Math.floor((S.view.to - S.view.from) / W * 8 / 1000);
  return s < 60 ? 0 : s;
}

async function loadData() {
  const seq = ++S.seq;
  const bucket = wantBucket();
  const w = S.view.to - S.view.from;
  const a = Math.max(0, Math.floor(S.view.from - w)), b = Math.ceil(S.view.to + w);
  const asked = shownNames();
  // What this load covers (so moving the view inside it asks for nothing
  // more while it is under way); D.range: what the recordings loaded cover.
  D.asked = [a, b];
  D.bucket = bucket;
  S.loadingSince = Date.now();
  setLoading(true);
  // Each answer is used as soon as it comes (recordings can take longer than
  // the alerts); a newer load makes this one's late answers stale.
  const fresh = () => seq === S.seq && S.on;
  const rec = api('/api/recordings?from=' + a + '&to=' + b).then(rec => {
    if (!fresh()) return;
    D.range = [a, b];
    D.spans = {}; D.card = {};
    for (const r of (rec.cameras || [])) { D.spans[r.camera] = r.spans || []; D.card[r.camera] = r.card_spans || []; }
    draw();
  });
  // The shown cameras' alert marks (compact: a zoomed-out view of busy
  // cameras holds thousands).
  const ev = api('/api/timeline/events?since=' + Math.floor(a / 1000) + '&until=' + Math.ceil(b / 1000) + '&cameras=' + encodeURIComponent(asked.join(',')) + '&bucket=' + bucket).then(ev => {
    if (!fresh()) return;
    const evCams = ev.cameras || [];
    // (n: how many alerts a zoomed-out slot stands for.)
    D.ev = (ev.rows || []).map(r => ({ id: r[0], camera: evCams[r[1]], start: r[2], end: r[3], objects: r[4] || [], thumb: r[5] ? r[0] : null, n: r[6] || 1 }));
    D.evCams = new Set(asked);
    // (What the marks loaded are: stepping uses them only when each is one alert.)
    D.evBucket = bucket; D.evRange = [a, b]; D.evMore = !!ev.more;
    // (Cameras shown since the request went out: load theirs too.)
    if (shownNames().some(n => !D.evCams.has(n))) scheduleFetch(true);
    draw();
  });
  // (Lanes for doors, alarms and camera inputs; a window too long for them
  // just shows none.)
  const sig = api('/api/signals?from=' + a + '&to=' + b).then(sig => {
    if (!fresh()) return;
    D.sigAll = (sig.signals || []).filter(x => x.on || x.spans.length);
    draw();
  });
  // Bookmarks (flags on the strip).
  const bm = Bm.load(a, b).then(() => { if (fresh()) draw(); });
  await Promise.allSettled([rec, ev, sig, bm]);
  if (seq === S.seq) { S.loadingSince = 0; setLoading(false); }
}
function setLoading(on) { const a = $('tlArea'); if (a) a.classList.toggle('loading', !!on); }
// A refresh on a timer waits while a load is still under way (it would
// make that load's answers stale before they come), unless it is stuck.
function pollData() {
  if (S.loadingSince && Date.now() - S.loadingSince < 20000) return;
  loadData();
}
// Debounced: only fetch when the view has left the loaded range (or it is far too wide).
function scheduleFetch(force) {
  clearTimeout(S.fetchTimer);
  S.fetchTimer = setTimeout(() => {
    const r = D.asked || D.range, v = S.view;
    // (Also when zoomed in far enough that the slots alerts are grouped into
    // are too coarse, or out so far that every alert is too many.)
    const b = wantBucket(), have = D.bucket || 0;
    const regroup = b < have / 2 || (have === 0 ? b > 0 : b > have * 4);
    if (force || !r || regroup || v.from < r[0] || v.to > r[1] || (r[1] - r[0]) > 8 * (v.to - v.from)) loadData();
  }, 300);
}

// ---------- filmstrips ----------
// Small pictures of each shown camera across the strip (one grid image per
// camera from /api/filmstrip), so dragging along the timeline shows the
// moment at once: in the bubble and on the tiles while the video catches up.
const STRIP_STEPS = [2e3, 5e3, 10e3, 15e3, 30e3, 60e3, 120e3, 300e3, 600e3, 900e3, 1800e3, 3600e3, 7200e3];
const STRIP_MAX = 160;
const strips = new Map();   // camera name -> { key, step, times, img, cols, w, h, made, to }
const stripBusy = new Set();
const stripWant = new Map();   // camera name -> the key the view wants now
const stripFailed = new Map(); // camera name + key -> retry after (ms)
let stripTimer = 0;
function wantStrips() { clearTimeout(stripTimer); stripTimer = setTimeout(loadStrips, 300); }
function loadStrips() {
  if (!S.on) return;
  const W = ($('tlArea') && $('tlArea').clientWidth) || 800;
  const span = S.view.to - S.view.from;
  // About one picture every 8 px of strip.
  const step = STRIP_STEPS.find(s => s >= span / Math.max(20, W / 8)) || STRIP_STEPS[STRIP_STEPS.length - 1];
  // Whole blocks of pictures (so small moves of the strip reuse what is
  // there), covering the view with a margin each side.
  const block = step * 40;
  const now = Date.now();
  let from = Math.floor((S.view.from - span * 0.25) / block) * block;
  // (STRIP_MAX pictures from a start rounded down to a block can end minutes
  // before the view's right edge, before now: no pictures for the latest
  // minutes. A block later then, while that still covers the view's left edge.)
  const need = Math.min(S.view.to, now);
  while (from + STRIP_MAX * step < need && from + block <= S.view.from) from += block;
  const n = Math.min(STRIP_MAX, Math.ceil((S.view.to + span * 0.25 - from) / step));
  // A block reaching the last minutes was made before what has been recorded
  // since: made again (at most every 20 s) while the strip is dragged, or
  // dragging near the live edge finds no pictures there.
  const fresh = (s) => !(S.scrubbing && s.to > s.made - 120000 && now - s.made > 20000);
  for (const name of shownNames()) {
    const c = state.cams.find(x => x.name === name);
    if (!c || c.remote) continue;
    const key = from + '/' + step + '/' + n;
    stripWant.set(name, key);
    const cur = strips.get(name);
    if ((cur && cur.key === key && fresh(cur)) || stripBusy.has(name + key) || (stripFailed.get(name + key) || 0) > now) continue;
    fetchStrip(name, key, from, step, n);
  }
}
async function fetchStrip(name, key, from, step, n) {
  stripBusy.add(name + key);
  let objUrl = null;
  try {
    const made = Date.now(), to = from + step * n;
    // (A block still being recorded: not the browser's copy from a minute ago.)
    const v = to > made - 120000 ? '&v=' + Math.floor(made / 20000) : '';
    const url = '/api/filmstrip?camera=' + enc(name) + '&from=' + from + '&step=' + step + '&n=' + n + '&w=' + (dataSaver() ? 112 : 160) + '&quiet=1' + v;
    const r = await fetch(url, { credentials: 'same-origin' });
    // None (nothing recorded) or busy: do not ask again for a while.
    if (!r.ok || r.status === 204) { stripFailed.set(name + key, Date.now() + (r.status === 503 ? 5000 : 30000)); return; }
    const times = (r.headers.get('x-sprite-times') || '').split(',').map(Number).filter(x => x > 0);
    const cols = +r.headers.get('x-sprite-cols') || 1, w = +r.headers.get('x-sprite-w') || 160, h = +r.headers.get('x-sprite-h') || 90;
    const img = new Image();
    objUrl = URL.createObjectURL(await r.blob());
    img.src = objUrl;
    await img.decode();
    // Left the timeline, or the view moved on while this was made.
    if (!S.on || stripWant.get(name) !== key) return;
    const old = strips.get(name);
    if (old && old.img) URL.revokeObjectURL(old.img.src);
    strips.set(name, { key, step, times, img, cols, w, h, made, to });
    objUrl = null;
    players.forEach(p => { if (p.cam.name === name) tickPlayer(p); });
  } catch (e) {
    stripFailed.set(name + key, Date.now() + 30000);   // no pictures: the video still loads
  } finally {
    if (objUrl) URL.revokeObjectURL(objUrl);
    stripBusy.delete(name + key);
  }
}
// The filmstrip picture for camera `name` at `ms`, or null.
function stripFrame(name, ms) {
  const s = strips.get(name);
  if (!s || !s.times.length) return null;
  let lo = 0, hi = s.times.length - 1, i = -1;
  while (lo <= hi) { const m = (lo + hi) >> 1; if (s.times[m] <= ms) { i = m; lo = m + 1; } else hi = m - 1; }
  if (i < 0 || ms - s.times[i] > s.step * 3) return null;   // nothing recorded near then
  return { img: s.img, sx: (i % s.cols) * s.w, sy: Math.floor(i / s.cols) * s.h, w: s.w, h: s.h, t: s.times[i], i };
}
// Show the filmstrip picture on a tile (true if there was one).
function drawStrip(p, t) {
  // A moment with no recording (a break): no picture, not one from before it.
  if (!recorded(p.cam.name, t)) { p.cv.hidden = true; return false; }
  const f = stripFrame(p.cam.name, t);
  // Dragging past where the strip has no picture: the last one stays (never
  // a black "Buffering" tile under the pointer).
  // Only for a recorded moment within a few minutes of that picture (the
  // newest minutes before the strip has them), never one from elsewhere.
  if (!f) {
    const keep = S.scrubbing && !!p.cvKey && p.cvT != null && Math.abs(t - p.cvT) < 180000 && recorded(p.cam.name, t);
    p.cv.hidden = !keep;
    return keep;
  }
  const sb = strips.get(p.cam.name);
  const key = p.cam.name + '|' + sb.key + '|' + sb.made + '|' + f.i;
  if (p.cvKey !== key) {
    if (p.cv.width !== f.w || p.cv.height !== f.h) { p.cv.width = f.w; p.cv.height = f.h; }
    p.cv.getContext('2d').drawImage(f.img, f.sx, f.sy, f.w, f.h, 0, 0, f.w, f.h);
    p.cvKey = key;
  }
  p.cvT = f.t;
  p.cv.hidden = false;
  return true;
}

// ---------- tile players ----------
// Above 16x the timeline plays a keyframe-only clip made for that speed (the
// server spaces and retimes the keyframes so it plays at normal rate): k = speed.
// A tile the device cannot keep up with plays such a clip at lower speeds too
// (its tier is 'key', see planTiers).
// (Kept while paused or dragging along the strip: the tile stays as it is
// until playback goes on; planTiers decides again then.)
const keyOk = () => !S.live && S.speed >= 2 && S.speed < MAX_RATE && Number.isInteger(S.speed);
// Keyframes only as single pictures (WebCodecs): at 1x too, for a camera
// whose one recording the device or network cannot keep up with.
const keyTierOk = () => keyOk() || (PIC_OK && S.speed === 1 && !S.live);
const tileK = (p) => (S.speed > MAX_RATE ? S.speed : p.tier === 'key' && keyOk() ? S.speed : 1);

// ---------- what each tile plays: quality within the device's budget ----------
// Each tile plays one of: 'main' (the best recording), 'sub' (the sub stream,
// where one was recorded) or 'key' (keyframes only, retimed by the server:
// a few pictures a second, little to download or decode). A tile asks for
// the main picture only when it is big enough on screen that the sub stream
// would look soft, and not at speeds where detail goes by too fast to see.
// All tiles together stay within what the device can decode and download
// (pixels a second, bits a second): over it, tiles step down, the main
// picture to the sub stream first (it keeps moving), then to keyframes.
// A tile that still falls behind (stalls, lags, drops frames) steps down
// for a while by itself, and back up carefully.
const SOFT = 1.5;               // the sub stream enlarged more than this looks soft
const UP_MAX_SPEED = 4;         // the main picture up to this speed in the grid...
const UP_MAX_SPEED_SOLO = 8;    // ...and on the one-camera view
const KEY_MIN_MS = 333;         // keyframes only below 16x in the grid: at most 3 pictures a second
// What each camera's streams are like, learned from what played (until then
// a common camera: 2560x1440 main, 640x360 sub). hasSub: whether a sub
// stream was recorded (null: not known yet).
const CAMQ = new Map();
function camQ(name) {
  let c = CAMQ.get(name);
  if (!c) {
    // (gop: ms of recording between keyframes; keyBits: one keyframe's size.)
    // (noPic: a stream whose recordings this browser can't show, e.g. H.265
    // where it has no H.265 decoder: the sound plays, the picture stays
    // black. conv: asked converted to H.264 since even the sub stream is.
    // convBad: converted and still nothing. Each is a time it lasts until
    // (PIC_FORGET_MS after it was seen), so a passing failure isn't kept
    // for the whole visit. played: each stream (main, sub, conv: the
    // converted copy) has shown a picture here.)
    c = { main: { w: 2560, h: 1440, fps: 15, bps: 4e6, gop: 2000, keyBits: 2.2e6 }, sub: { w: 640, h: 360, fps: 10, bps: 6e5, gop: 2000, keyBits: 1.4e5 }, hasSub: null, noPic: { main: 0, sub: 0 }, conv: 0, convBad: 0, played: { main: false, sub: false, conv: false } };
    CAMQ.set(name, c);
  }
  return c;
}
// How long a stream noted as unshowable (or a camera noted as needing the
// server's conversion) stays so before it is tried again as it is.
const PIC_FORGET_MS = 600000;
const latched = (until) => until > Date.now();
// Whether this browser says it can decode H.265 at all (when it can, an
// error 4 is much more likely a failed request than the picture).
const HEVC_OK = (() => {
  const types = ['video/mp4; codecs="hvc1.1.6.L93.B0"', 'video/mp4; codecs="hev1.1.6.L93.B0"'];
  try { if (window.MediaSource && types.some(x => MediaSource.isTypeSupported(x))) return true; } catch (e) { /* ignore */ }
  try { const v = document.createElement('video'); return types.some(x => v.canPlayType(x) !== ''); } catch (e) { return false; }
})();
// The device: a phone or tablet decodes and downloads far less than a desktop.
const DEV = (() => {
  const mm = (q) => { try { return matchMedia(q).matches; } catch (e) { return false; } };
  const touch = mm('(pointer: coarse)') && !mm('(any-pointer: fine)');
  const uaMobile = !!(navigator.userAgentData && navigator.userAgentData.mobile) || /Android|iPhone|iPad|iPod|Mobile/i.test(navigator.userAgent || '');
  const mobile = touch || uaMobile;
  const cores = Math.max(1, navigator.hardwareConcurrency || 4);
  const mem = navigator.deviceMemory || (mobile ? 4 : 8);
  // Decoded pixels a second (a 1440p camera at 15 fps is 55 M).
  let px = mobile ? Math.min(240, 30 * cores) : Math.min(1500, 100 * cores);
  if (mem <= 2) px *= 0.5; else if (mem <= 4 && mobile) px *= 0.75;
  return { mobile, cores, mem, px: px * 1e6, bw: (mobile ? 40 : 400) * 1e6 };
})();
// The whole grid's state: scale < 1 after several tiles fell behind at once
// (the network or the device as a whole is the limit, not one tile).
// Above 1 after a long while of every tile keeping up while some had to
// step down for the budget (the device does more than its class suggests).
const G = { scale: 1, scaleAt: 0, upAt: 0, probe: 20000, limited: false, planAt: 0, sig: '', budget: null };
const MAX_SCALE = DEV.mobile ? 2 : 1.5;
// (Not navigator.connection.downlink: a rough guess, often far too low
// at first; what the tiles manage to play says more, see watchHealth.)
const bwBudget = () => DEV.bw * G.scale;
// Does this tile show the picture so big that the sub stream looks soft?
function needsMain(p, c) {
  if (p.el.classList.contains('zoomed')) return true;   // zoomed in: detail wanted
  const w = p.el.clientWidth, h = p.el.clientHeight;
  if (!w || !h) return false;
  const ar = c.main.w / c.main.h || 16 / 9;
  const shownH = Math.min(h, w / ar) * Math.min(3, window.devicePixelRatio || 1);
  return shownH > SOFT * c.sub.h;
}
// Pixels and bits a second this tile costs at a tier, at speed sp.
function tierCost(p, tier, sp) {
  const c = camQ(p.cam.name);
  const st = tier === 'main' || c.hasSub === false ? c.main : c.sub;
  if (tier === 'key') {
    const fps = Math.min(1000 / (PIC_OK ? keyGap(p) : keyFrameMs()), sp * 1000 / st.gop);
    return { px: st.w * st.h * fps, bw: st.keyBits * fps };
  }
  return { px: st.w * st.h * st.fps * sp, bw: st.bps * sp };
}
// Decide every tile's tier. Cheap; runs with the 250 ms tick (at most every
// 400 ms unless something the user did changed it).
function planTiers() {
  const now = performance.now();
  const list = [...players].filter(p => !p.cam.remote);
  // (Dragging along the strip: every tile stays as it is meanwhile.)
  if (S.scrubbing) return;
  const sig = [S.speed, S.playing, S.solo, S.live, list.length, window.innerWidth, window.innerHeight].join('|');
  const changed = sig !== G.sig;
  if (!changed && now - G.planAt < 400) return;
  if (changed) G.sigAt = now;
  G.sig = sig; G.planAt = now;
  const sp = S.playing ? Math.max(1, Math.abs(S.speed)) : 1;
  // Several tiles fell behind at about the same time: the whole grid steps
  // down (the network or the device is the limit), not each tile.
  const recent = list.filter(p => p.hl && p.hl.struggleAt && now - p.hl.struggleAt < 3000);
  const fresh = recent.filter(p => !p.hl.used && now - p.hl.struggleAt > 800);
  if (fresh.length && recent.length >= Math.max(2, Math.ceil(0.4 * list.length)) && now - G.scaleAt > 4000) {
    // (Soon after a step up: the next one waits longer.)
    if (now - G.upAt < 30000) G.probe = Math.min(160000, G.probe * 2);
    G.scale = Math.max(0.15, G.scale * 0.7); G.scaleAt = now;
    for (const p of recent) p.hl.used = true;
  } else {
    for (const p of fresh) { const h = p.hl; h.used = true; h.pen = Math.min(2, h.pen + 1); h.penUntil = now + h.hold; }
  }
  // Nothing fell behind for a while: the whole grid steps back up, a little
  // (past 1 only while the budget holds tiles down).
  if (now - G.scaleAt > G.probe && !list.some(p => p.hl && p.hl.struggleAt && now - p.hl.struggleAt < G.probe) && (G.scale < 1 || (G.limited && G.scale < MAX_SCALE))) {
    G.scale = Math.min(G.scale < 1 ? 1 : MAX_SCALE, G.scale * 1.25); G.scaleAt = G.upAt = now;
  }
  const kOk = keyTierOk();
  for (const p of list) {
    const c = camQ(p.cam.name);
    const solo = S.solo !== null;
    // (The sound plays only from video, up to 4x: the camera heard stays video.)
    const heard = SND.on && solo && String(p.cam.id) === String(SND.id) && soundSpeedOk();
    const ladder = (c.hasSub === false ? ['main'] : ['main', 'sub']).concat(kOk && !heard ? ['key'] : []);
    let lv = 0;
    if (c.hasSub !== false && (dataSaver() || sp > (solo ? UP_MAX_SPEED_SOLO : UP_MAX_SPEED) || !needsMain(p, c))) lv = 1;
    const h = p.hl;
    if (h && h.pen && now > h.penUntil) {
      // Kept up for a while: one step back up (a step that fails again soon
      // is held longer next time).
      h.pen--; h.upAt = now; h.penUntil = now + h.hold;
    }
    if (h && h.hold > 15000 && now - (h.struggleAt || 0) > 300000) h.hold = 15000;
    p.ladder = ladder;
    p.lv = Math.min(ladder.length - 1, lv + (h ? h.pen : 0));
  }
  const bpx = DEV.px * G.scale, bbw = bwBudget();
  let px = 0, bw = 0;
  const sum = () => { px = 0; bw = 0; for (const p of list) { const k = tierCost(p, p.ladder[p.lv], sp); px += k.px; bw += k.bw; } };
  sum();
  G.limited = false;
  for (let guard = 0; guard < 64 && (px > bpx || bw > bbw); guard++) {
    // The step that saves the most; stepping down to keyframes only when no
    // tile can go to its sub stream instead.
    let best = null, bestGain = 0, bestRank = 9;
    for (const p of list) {
      if (p.lv >= p.ladder.length - 1) continue;
      const a = tierCost(p, p.ladder[p.lv], sp), b = tierCost(p, p.ladder[p.lv + 1], sp);
      const gain = (a.px - b.px) / bpx + (a.bw - b.bw) / bbw;
      const rank = p.ladder[p.lv + 1] === 'key' ? 1 : 0;
      if (gain > 0 && (rank < bestRank || (rank === bestRank && gain > bestGain))) { best = p; bestGain = gain; bestRank = rank; }
    }
    if (!best) break;
    best.lv++; G.limited = true;
    sum();
  }
  G.budget = { px: Math.round(px / 1e6), bw: Math.round(bw / 1e6), maxPx: Math.round(bpx / 1e6), maxBw: Math.round(bbw / 1e6) };
  for (const p of list) {
    const want = p.ladder[p.lv];
    const order = ['main', 'sub', 'key'];
    // Down at once; up only once it has been wanted for 2 s (or the user
    // changed something), so a tile does not flip back and forth.
    if (want === p.tier) { p.upSince = 0; continue; }
    const up = p.tier && order.indexOf(want) < order.indexOf(p.tier);
    if (up && !changed) {
      if (!p.upSince) p.upSince = now;
      if (now - p.upSince < 2000) continue;
    }
    p.upSince = 0;
    p.tier = want;
  }
}
// How long each picture of a keyframes-only clip shows below 16x.
const keyFrameMs = () => (S.solo !== null ? trickFrameMs() : Math.max(KEY_MIN_MS, trickFrameMs()));
// The pause between pictures asked for: below 16x (keyframes only, the
// device or network short) no more often than a fast clip would show them,
// less often still while the whole grid is held down.
const keyGap = (p) => (Math.abs(S.speed) >= MAX_RATE ? picGap() : Math.max(picGap(), keyFrameMs()) / Math.min(1, G.scale));
// The quality a tile's video asks for.
// (Not the full copy when this browser can't show its picture: see noPic.)
const tierQ = (p) => (p.tier === 'main' && !dataSaver() && !latched(camQ(p.cam.name).noPic.main) ? 'full' : 'low');

// How a tile keeps up, checked over 2 s stretches of playing: falling behind
// the playhead (the video slips more than its slack, waits for data, or is
// still seeking) for over a quarter of the time. Reported to planTiers.
const hlOf = (p) => p.hl || (p.hl = { gen: -1, t0: 0, last: 0, bad: 0, w0: 0, q0: null, ct0: 0, pen: 0, penUntil: 0, hold: 15000, upAt: 0, struggleAt: 0, used: true, rate: 0 });
function struggled(h, now, why) { h.why = why + ' ' + (h.why || '').slice(0, 40); h.struggleAt = now; h.used = false; if (now - h.upAt < 30000) h.hold = Math.min(120000, h.hold * 2); }
// A tile with nothing to show while playing on (its next stretch did not
// come in time): after 1.5 s, that counts as falling behind too. (Not soon
// after a jump, a speed change or the start, when every tile loads at once.)
function watchWait(p, waiting) {
  const now = performance.now();
  if (!waiting || !S.playing || S.scrubbing || document.hidden || now - (S.jumpAt || 0) < 4000 || now - (G.sigAt || 0) < 4000 || !recorded(p.cam.name, S.playhead)) { p.waitFrom = 0; return; }
  if (!p.waitFrom) p.waitFrom = now;
  if (now - p.waitFrom > 1500) { struggled(hlOf(p), now, 'wait'); p.waitFrom = now; }
}
function watchHealth(p, s, lag, slack) {
  const h = hlOf(p);
  const now = performance.now(), v = s.v;
  const pq = v.getVideoPlaybackQuality ? v.getVideoPlaybackQuality() : null;
  const start = () => { h.t0 = h.w0 = h.last = now; h.bad = 0; h.q0 = pq; h.ct0 = v.currentTime; };
  if (!S.playing || S.scrubbing || document.hidden || h.gen !== s.gen || h.k !== s.k || h.speed !== S.speed) {
    h.gen = s.gen; h.k = s.k; h.speed = S.speed; start(); h.t0 = now;
    return;
  }
  const dt = Math.min(1000, now - h.last);
  h.last = now;
  // (The first 4 s after a start, a seek or a speed change: settling.)
  if (now - h.t0 < 4000) { h.w0 = now; h.q0 = pq; h.ct0 = v.currentTime; h.bad = 0; return; }
  if (v.readyState < 3 || v.seeking || lag > slack) h.bad += dt;
  const win = now - h.w0;
  if (win < 2000) return;
  // (Not dropped frames: browsers drop them by design at high rates and
  // while the page is busy, with the picture still keeping up. Only how
  // many frames a second the recording has is learned here.)
  if (pq && h.q0 && s.k === 1 && h.bad === 0) {
    const tot = pq.totalVideoFrames - h.q0.totalVideoFrames, media = v.currentTime - h.ct0;
    const st = camQ(p.cam.name)[s.sub ? 'sub' : 'main'];
    if (media > 1 && tot > 5) st.fps = Math.max(1, Math.min(60, 0.7 * st.fps + 0.3 * tot / media));
    h.rate = Math.round(1000 * tot / win);
  }
  if (h.bad > 0.25 * win) struggled(h, now, 'lag');
  h.w0 = now; h.q0 = pq; h.ct0 = v.currentTime; h.bad = 0;
}
// Backwards: pieces of REV_WIN made reversed by the server, played forwards.
const rev = () => S.speed < 0;
const REV_WIN = 8000;
const TRICK_WALL_MS = 30000;   // each fast clip covers 30 s of watching
const TRICK_FIRST_MS = 6000;   // the first one less, so it starts sooner
// How long each fast picture shows. One camera: 10 a second. Many: fewer,
// so the recordings' disk keeps up (each picture comes from its own
// recording file: 16 cameras at 10 a second is more than a hard disk reads).
// Above 128x pictures are spaced further still (each is a file to read).
function trickFrameMs() {
  const over = Math.max(1, Math.abs(S.speed) / 128);
  if (S.solo !== null) return Math.round(Math.min(1000, 100 * over));
  let n = 0;
  for (const p of players) if (!p.cam.remote) n++;
  return Math.round(Math.min(1000, Math.max(100, Math.min(500, 30 * n)) * over));
}

// Fast playback (16x and up, either way): the keyframe at the playhead,
// one picture at a time, each decoded in the browser as it arrives; the
// next is asked for at once. A slow disk means fewer pictures, never a
// blank tile: the last one stays until the next is there (as Blue Iris).
const PIC_OK = typeof window.VideoDecoder === 'function' && typeof window.EncodedVideoChunk === 'function';
// Fast backwards: only as single pictures (made by the browser).
const FAST_REVERSE = [-128, -64, -16];
// (Also a tile on keyframes only below 16x, see planTiers: the first picture
// is there as soon as it has come, where a fast clip shows nothing until
// the browser has read about 20 of them, and asking for the next one only
// when the last has come keeps to what the network carries.)
const picMode = (p) => PIC_OK && !p.picFail && (Math.abs(S.speed) >= MAX_RATE || (p.tier === 'key' && keyTierOk()));

function picState(p) {
  if (p.pic) return p.pic;
  const cv = document.createElement('canvas');
  cv.className = 'tlpic'; cv.hidden = true;
  p.el.insertBefore(cv, p.msg);
  // have/wall: the picture on screen (when it was recorded); shownFor: the
  // moment it was asked for. seq/pending: the picture being decoded.
  // decFails: decoding failures in a row; netFails/retryAt: failed asks in
  // a row (server restarting, network) and when to try again.
  p.pic = {
    cv, dec: null, cfg: '', busy: false, ac: null, have: null, wall: null, shownFor: null, drawn: false, lastAsk: 0, askedAt: null, lat: 250,
    decFails: 0, netFails: 0, retryAt: 0, none: false, seq: 0, pending: null, lastT: null, lastTick: 0, lastPlaying: false, lastSpeed: 1,
  };
  return p.pic;
}

function stopPic(p) {
  const pc = p.pic;
  if (!pc) return;
  if (pc.ac) { try { pc.ac.abort(); } catch (e) { /* ignore */ } }
  if (pc.dec) { try { pc.dec.close(); } catch (e) { /* ignore */ } }
  pc.cv.remove();
  p.pic = null;
}

// The playhead jumped (a click on the timeline, a jump button): the picture
// still on its way is for the old moment, so it is dropped, and so is the
// one on screen (it would show the wrong time until the new one comes).
function picJumped(pc) {
  if (pc.ac) { try { pc.ac.abort(); } catch (e) { /* ignore */ } }
  pc.ac = null; pc.busy = false; pc.pending = null;
  pc.have = null; pc.shownFor = null; pc.askedAt = null; pc.lastAsk = 0;
}

// Pause between asks per tile: one camera as fast as pictures come; in a
// grid less often each, so the recordings' disk keeps up with them all.
function picGap() {
  if (S.solo !== null) return 50;
  let n = 0;
  for (const p of players) if (!p.cam.remote) n++;
  return Math.min(400, Math.max(66, 25 * n));
}

// (scrub: asked while dragging the strip; its failures and sizes do not
// count against fast pictures.)
async function askPic(p, at, scrub = false) {
  const pc = p.pic;
  pc.busy = true; pc.lastAsk = Date.now(); pc.askedAt = at; pc.fromScrub = scrub;
  const ac = pc.ac = new AbortController();
  const t0 = performance.now();
  const low = dataSaver() || (S.solo === null && [...players].filter(x => !x.cam.remote).length > 1);
  const url = '/api/playback/picture?camera=' + enc(p.cam.name) + '&at=' + Math.floor(at) + (low ? '&quality=low' : '') + (pc.have !== null ? '&have=' + pc.have : '') + '&quiet=1';
  // A failed ask (the server restarting after an update, the network gone):
  // try again after 1 s, then 2, 4, up to 8 s. Fast pictures stay on.
  const later = () => { pc.netFails++; pc.retryAt = Date.now() + Math.min(8000, 1000 * 2 ** (pc.netFails - 1)); };
  let decoding = false;
  try {
    const r = await fetch(url, { credentials: 'same-origin', signal: ac.signal });
    if (p.pic !== pc || pc.ac !== ac) return;
    if (r.status === 401) { bus.emit('unauth'); later(); return; }
    // 204: the picture on screen is still the right one.
    if (r.status === 204 && r.headers.get('x-none') === '1') { pc.none = true; pc.netFails = 0; return; }
    if (r.status === 204) { pc.none = false; pc.netFails = 0; if (pc.drawn && pc.have !== null) pc.shownFor = at; return; }
    if (r.status === 404) { pc.none = true; pc.netFails = 0; return; }
    if (!r.ok) { later(); return; }
    const wall = parseInt(r.headers.get('x-pic-ms'), 10);
    const codec = r.headers.get('x-codec') || '';
    const desc = r.headers.get('x-desc') || '';
    const sz = /^(\d+)x(\d+)$/.exec(r.headers.get('x-pic-size') || '');
    const size = sz ? [+sz[1], +sz[2]] : null;
    const data = await r.arrayBuffer();
    if (p.pic !== pc || pc.ac !== ac) return;
    pc.netFails = 0;
    const cq = camQ(p.cam.name), psub = r.headers.get('x-pic-sub') === '1';
    if (!scrub && (low || psub)) cq.hasSub = psub;
    const kq = cq[psub ? 'sub' : 'main'];
    if (!scrub) kq.keyBits = 0.7 * kq.keyBits + 0.3 * data.byteLength * 8;
    decoding = true;
    const cfg = codec + '|' + desc;
    if (cfg !== pc.cfg || !pc.dec || pc.dec.state === 'closed') {
      const config = { codec, description: Uint8Array.from(atob(desc), c => c.charCodeAt(0)), optimizeForLatency: true };
      const sup = await VideoDecoder.isConfigSupported(config).catch(() => ({ supported: false }));
      if (p.pic !== pc) return;
      // The browser cannot decode this camera's pictures by itself (e.g.
      // H.265 without the codec): fast clips it is, for this tile.
      if (!sup.supported) { if (scrub) p.scrubFail = true; else p.picFail = true; stopPic(p); tickPlayer(p); return; }
      if (pc.dec) { try { pc.dec.close(); } catch (e) { /* ignore */ } }
      pc.dec = new VideoDecoder({
        output: (frame) => {
          // Only the picture still wanted (not one asked for before a jump).
          const want = pc.pending;
          if (p.pic === pc && want && frame.timestamp === want.seq) {
            const cv = pc.cv;
            // Some H.265 decoders (Edge) report a wrong picture size (1280x720
            // of a 4608x1728 picture), which would show only its top-left
            // corner, enlarged: the size as recorded is used instead.
            let pic = frame, fixed = null;
            const sz = want.size;
            if (sz && (frame.visibleRect.width !== sz[0] || frame.visibleRect.height !== sz[1]) && sz[0] <= frame.codedWidth && sz[1] <= frame.codedHeight) {
              try { fixed = pic = new VideoFrame(frame, { visibleRect: { x: 0, y: 0, width: sz[0], height: sz[1] }, displayWidth: sz[0], displayHeight: sz[1] }); } catch (e) { pic = frame; }
            }
            if (cv.width !== pic.displayWidth || cv.height !== pic.displayHeight) { cv.width = pic.displayWidth; cv.height = pic.displayHeight; }
            const g = cv.getContext('2d');
            g.drawImage(pic, 0, 0, cv.width, cv.height);
            if (fixed) fixed.close();
            pc.drawn = true; pc.pending = null;
            pc.have = want.wall; pc.wall = want.wall; pc.shownFor = want.at;
          }
          frame.close();
        },
        error: () => { pc.cfg = ''; },
      });
      pc.dec.configure(config);
      pc.cfg = cfg;
    }
    if (pc.ac !== ac) return;
    const seq = ++pc.seq;
    pc.pending = { seq, wall, at, size };
    pc.dec.decode(new EncodedVideoChunk({ type: 'key', timestamp: seq, data }));
    await pc.dec.flush();
    if (p.pic !== pc) return;
    if (pc.pending && pc.pending.seq === seq) {
      // Decoded, but no picture came out: counts as a decoding failure.
      pc.pending = null;
      throw new Error('no picture');
    }
    pc.none = false; pc.decFails = 0;
  } catch (e) {
    if (p.pic !== pc || ac.signal.aborted) return;
    if (!decoding) { later(); return; }
    pc.cfg = '';
    // The browser keeps failing to decode this camera's pictures: fast
    // clips it is, for this tile.
    if (++pc.decFails >= 5) { if (scrub) p.scrubFail = true; else p.picFail = true; stopPic(p); }
  } finally {
    if (p.pic === pc && pc.ac === ac) {
      pc.ac = null;
      pc.busy = false;
      // How far behind the playhead a picture arrives (asked that far ahead).
      pc.lat = Math.min(3000, 0.7 * pc.lat + 0.3 * (performance.now() - t0));
    }
    if (p.pic === pc) tickPlayer(p);
  }
}

function tickPic(p) {
  for (const s of p.slots) { if (s.ready || s.loading) resetSlot(s); s.v.hidden = true; }
  p.shownIdx = -1;
  const pc = picState(p);
  const ts = S.playhead, now = Date.now(), tick = performance.now();
  const playing = S.playing && !S.scrubbing;
  // Did the playhead jump (not just move on with playback)? While playing
  // it moves about speed x time; a second of watching off from that, or
  // any move while paused (other than dragging along the timeline), is a jump.
  if (pc.lastT !== null && !S.scrubbing) {
    const dt = tick - pc.lastTick;
    const expect = playing && pc.lastPlaying ? dt * S.speed : 0;
    const fastest = Math.max(Math.abs(S.speed), Math.abs(pc.lastSpeed));
    const allow = playing || pc.lastPlaying ? Math.max(2000, fastest * (1000 + dt)) : 500;
    if (Math.abs(ts - pc.lastT - expect) > allow) picJumped(pc);
  }
  pc.lastT = ts; pc.lastTick = tick; pc.lastPlaying = playing; pc.lastSpeed = S.speed;
  // Ask ahead by the time a picture takes to arrive.
  const at = playing ? ts + S.speed * pc.lat : ts;
  const rec = recorded(p.cam.name, at);
  // (While dragging the strip: only once the pointer rests, as on other
  // tiles; asked on every move, each picture came too late for its moment.)
  const resting = !S.scrubbing || performance.now() - (S.scrubMoved || 0) >= SCRUB_REST_MS;
  if (resting && !pc.busy && rec && now >= pc.retryAt && now - pc.lastAsk >= (playing ? keyGap(p) : 0) && (playing || pc.askedAt !== at)) askPic(p, at);
  // The last picture stays while the next comes, and through short breaks
  // in the recording: up to about 5 s of watching from the moment it was
  // asked for (at 128x pictures come a couple of times a second).
  // (While dragging the strip, only a picture of about that moment.)
  const hold = S.scrubbing ? 1000 : 5000 * Math.max(1, Math.abs(S.speed));
  const show = pc.drawn && pc.shownFor !== null && !pc.none && Math.abs(pc.shownFor - ts) < hold;
  pc.cv.hidden = !show;
  if (show) { p.cv.hidden = true; p.msg.hidden = true; p.waitSince = 0; return; }
  if (liveShot(p, ts)) { p.cv.hidden = true; p.msg.hidden = true; p.waitSince = 0; return; }
  let pic = false;
  if (rec) pic = drawStrip(p, ts); else p.cv.hidden = true;
  const none = !(rec && !pc.none);
  const text = none ? (p.waitSince = 0, noRecText(p.cam.name, ts)) : waitText(p);
  if (p.msg.textContent !== text) p.msg.textContent = text;
  p.msg.classList.toggle('wait', !none);
  p.msg.hidden = pic;
}

// Dragging along the strip: the filmstrip picture shows each moment at once
// (small, so blurry on a big tile); when the pointer rests a moment, a sharp
// picture of that moment replaces it. One ask at a time per tile, paced as
// fast pictures are; a picture already on screen is not sent again (have=).
const SCRUB_REST_MS = 200;
// The video on the tile shows a frame about as near the playhead as the
// strip's own pictures are (they are a step apart: 10 s at an hour's view),
// and at least within 1.5 s: then it stays rather than the blurry picture.
function sharpMs(p) {
  const sb = strips.get(p.cam.name);
  return Math.max(1500, sb ? sb.step : 0);
}
function sharpNow(p) {
  const s = p.shownIdx >= 0 ? p.slots[p.shownIdx] : null;
  return !!s && s.shownMs != null && Math.abs(s.shownMs - S.playhead) < sharpMs(p);
}
// One camera on screen: sharp pictures while the pointer moves too, one ask
// at a time, each for where the pointer is when the last one came; a sharp
// picture stays while it is about as near the pointer as the strip's own
// pictures are (the strip shows only when the sharp one falls behind).
function sharpDrag() {
  // (Linked servers' tiles ask for no pictures: not counted.)
  return S.solo !== null || [...players].filter(x => !x.cam.remote).length === 1;
}
function scrubSharp(p, ts, rec) {
  if (!PIC_OK || p.picFail || p.scrubFail) return false;
  const moving = performance.now() - (S.scrubMoved || 0) < SCRUB_REST_MS;
  const drag = sharpDrag();
  if (rec && (drag || !moving)) {
    const q = picState(p), now = Date.now();
    if (!q.busy && now >= q.retryAt && q.askedAt !== ts && now - q.lastAsk >= picGap()) askPic(p, ts, true);
  }
  const q = p.pic;
  const near = drag && moving ? sharpMs(p) : 1000;
  // (Never in a break in the recording: the tile says so there.)
  const show = rec && !!q && q.drawn && q.shownFor !== null && !q.none && Math.abs(q.shownFor - ts) < near;
  if (q) q.cv.hidden = !show;
  if (show) { p.cv.hidden = true; p.msg.hidden = true; p.waitSince = 0; }
  return show;
}

// A tile waiting for its picture: "Loading…", and after about a second the
// moment it waits for ("Buffering 14:03:22").
function waitText(p) {
  const now = Date.now();
  if (!p.waitSince) p.waitSince = now;
  if (now - p.waitSince < 1000) return t('livetl.loading', 'Loading…');
  const d = new Date(S.playhead);
  return t('livetl.buffering', 'Buffering {time}', { time: clockSec(d) });
}

function resetSlot(s) {
  // A request still on its way is dropped (the server then stops making it).
  if (s.abort) { try { s.abort.abort(); } catch (e) { /* ignore */ } s.abort = null; }
  s.gen++; s.ready = false; s.loading = false; s.start = s.end = 0; s.up = false; s.sub = false; s.shownMs = null; s.ct = null; s.ctAt = 0;
  s.v.pause(); s.v.removeAttribute('src'); try { s.v.load(); } catch (e) { /* ignore */ }
}

function mountPlayer(frame, cam) {
  const el = document.createElement('div');
  el.className = 'tlp';
  el.innerHTML = '<video muted playsinline preload="auto" hidden></video><video muted playsinline preload="auto" hidden></video><canvas class="tlstrip" hidden></canvas><div class="tlnone"></div>';
  // (Silent by the property too: the attribute alone is not honored by every browser.)
  for (const v of el.querySelectorAll('video')) v.muted = true;
  const vids = el.querySelectorAll('video');
  // Corner pills as on live tiles: the name top left, the moment played bottom right.
  const pills = document.createElement('div');
  pills.className = 'tlpills';
  pills.innerHTML = '<div class="ptop"><div class="pill ptl"><span class="nm"></span></div></div><div class="pbot"><div class="pill pbr"></div></div>';
  pills.querySelector('.nm').textContent = Live.camLabel(cam);
  // (No clock pill when the camera's own text already shows the time.)
  pills.querySelector('.pbr').hidden = Live.textShowsTime(cam);
  frame.appendChild(pills);
  // The camera's text on the picture, with the time of the recording shown.
  const ot = Live.addOverlayText(frame, cam, { big: S.solo !== null, at: () => S.playhead, live: () => S.live });
  const p = {
    cam, el, ot, tm: pills.querySelector('.pbr'), msg: el.querySelector('.tlnone'), cv: el.querySelector('.tlstrip'), cvKey: '', cur: 0, failUntil: 0, shownIdx: -1,
    slots: [...vids].map(v => ({ v, start: 0, end: 0, ready: false, loading: false, since: 0, gen: 0, k: 1, ct: null, ctAt: 0, ctSeen: 0 })),
  };
  // Scroll to zoom, drag to pan: as in the full view. One camera shown:
  // double-click and touch pinch too. In the grid (the tiles of a group), the
  // wheel over a tile zooms that camera, as on Live tiles: out at 1x the wheel
  // down scrolls the page, a click still opens the camera (zoomed the same),
  // a drag of a zoomed picture is not a click, and touch keeps tap-to-open.
  // Each camera keeps its zoom until the timeline closes.
  const solo = S.solo !== null, key = String(cam.id);
  let panAt = -Infinity;
  const z = createZoom(el, solo ? {
    box: true, initial: zoomViews.get(key), onChange: (v) => { if (v) zoomViews.set(key, v); else zoomViews.delete(key); },
  } : {
    box: true, scrollAt1: true, dblclick: false, touch: false,
    initial: zoomViews.get(key), onChange: (v) => { if (v) zoomViews.set(key, v); else zoomViews.delete(key); },
    onPan: () => { panAt = performance.now(); },
    badgeTitle: t('live.zoom_badge', 'Zoomed in: click to reset, or scroll out'),
  });
  // (A kept zoom waits for a picture with a size: put it on as each video loads.)
  for (const ev of ['loadeddata', 'resize']) el.addEventListener(ev, () => z.refresh(), true);
  // The click that ends a pan opens nothing, also when the button comes up off the picture (the
  // click then goes to a parent of it); the zoom badge still takes its click.
  const panClick = (ev) => {
    const tg = ev.target;
    if (performance.now() - panAt >= 400 || !(tg instanceof Node) || !(tg.contains(el) || el.contains(tg))) return;
    if (tg instanceof Element && tg.closest('.zoombadge')) return;
    panAt = -Infinity;
    ev.stopPropagation(); ev.preventDefault();
  };
  if (!solo) window.addEventListener('click', panClick, true);
  players.add(p);
  tickPlayer(p);
  return { el, stop() { z.destroy(); window.removeEventListener('click', panClick, true); pills.remove(); if (ot) ot.remove(); players.delete(p); stopLive(p); stopPic(p); if (p.bx) p.bx.remove(); if (p.cam) { const cam = p.cam.name; setTimeout(() => { if (![...players].some(o => o.cam && o.cam.name === cam)) dropTrackAsks(cam); }, 0); } p.slots.forEach(resetSlot); } };
}

// q: 'low' = the sub stream where it was recorded (starts fast), 'full' =
// the best recording. up: a full-quality copy loading behind the one playing.
// twall (fast playback): ms of watching the clip covers. again: this is
// the one retry after the video could not read the clip (4: after an
// error 4, the code a picture this browser can't decode gives).
async function load(p, si, fromMs, q, up, win, twall, again) {
  const asked = fromMs;
  fromMs = Math.floor(fromMs);
  const s = p.slots[si];
  const gen = ++s.gen;
  if (s.abort) { try { s.abort.abort(); } catch (e) { /* ignore */ } s.abort = null; }
  s.ready = false; s.loading = true; s.since = Date.now(); s.start = s.end = 0;
  s.q = q || 'full'; s.up = !!up; s.sub = false;
  const k = s.k = tileK(p);
  s.rev = rev();
  const fm = s.fm = k > 1 ? (S.speed > MAX_RATE ? trickFrameMs() : keyFrameMs()) : 0;
  let to = fromMs + (k > 1 ? k * (twall || (win ? TRICK_FIRST_MS : TRICK_WALL_MS)) : (win || WIN));
  if (s.rev) {
    // Backwards: the piece that ends at `fromMs`.
    to = fromMs;
    const sp = spanAt(p.cam.name, to - 1);
    fromMs = Math.max(to - REV_WIN, sp ? Math.floor(sp[0]) : to - REV_WIN);
  } else if (k === 1) {
    // (A fast clip runs on across gaps: the server holds the last picture
    // through one, so short breaks in the recording cost no new request.)
    const sp = spanAt(p.cam.name, fromMs);
    if (sp) to = Math.min(to, Math.floor(sp[1]));
    // Almost at the end of a stretch (a short break follows, e.g. a
    // restart): the next stretch instead, ready when the playhead gets
    // there (the last picture stays meanwhile), not a failure.
    if (to - fromMs < 1500 && !win) {
      const nx = spanAfter(p.cam.name, fromMs);
      if (nx && nx[0] - fromMs < 60000 * Math.max(1, Math.abs(S.speed))) {
        fromMs = Math.floor(nx[0]);
        to = Math.min(fromMs + WIN, Math.floor(nx[1]));
      }
    }
  }
  s.reqFrom = fromMs; s.reqTo = to;
  const fail = () => {
    if (gen !== s.gen) return;
    s.loading = false;
    // A copy in another quality that could not load: keep playing what plays.
    if (s.up) { if (s.q === 'low') p.noDownTo = fromMs + 60000; else p.noUpTo = fromMs + 60000; resetSlot(s); } else p.failUntil = Date.now() + 3000;
  };
  if (to - fromMs < 1500) return fail();
  // (A camera none of whose recordings this browser can show: asked
  // converted to H.264. H.264 recordings come as they are.)
  const conv = latched(camQ(p.cam.name).conv) && !s.rev && k === 1 ? '&caps=' + enc(CONV_CAPS) : '';
  const url = '/api/playback?camera=' + enc(p.cam.name) + '&from=' + fromMs + '&to=' + to + (s.rev ? '&reverse=1' : (s.q === 'low' || dataSaver() ? '&quality=low' : '') + (k > 1 ? '&speed=' + k + '&frame_ms=' + fm : '')) + conv;
  let r;
  // A ranged 1-byte probe returns where the clip really starts (x-clip-start-ms).
  const ac = s.abort = new AbortController();
  try { r = await fetch(url + '&quiet=1', { headers: { Range: 'bytes=0-0' }, credentials: 'same-origin', signal: ac.signal }); } catch (e) { return fail(); }
  if (s.abort === ac) s.abort = null;
  if (gen !== s.gen) return;
  if (r.status === 401) { bus.emit('unauth'); return fail(); }
  // (204 with x-none: the server says nothing is recorded in that window.
  // Not a failure: the tile says "No recording" for it, also while the
  // recordings list is not in yet (or is older than the moment), when every
  // moment counts as recorded and is tried.)
  if (r.status === 204 && r.headers.get('x-none') === '1' && !s.up) { p.emptyAt = [fromMs - 1000, to + 1000]; return fail(); }
  if (!r.ok || r.status === 204) return fail();
  p.emptyAt = null;
  s.start = parseInt(r.headers.get('x-clip-start-ms'), 10) || fromMs;
  s.end = parseInt(r.headers.get('x-clip-end-ms'), 10) || to;
  s.sub = r.headers.get('x-clip-sub') === '1';
  try { if (r.body) r.body.cancel(); } catch (e) { /* ignore */ }
  // What this camera's streams are like: whether a sub stream was recorded,
  // and how many bits a second each takes (the clip's size over its length).
  const cq = camQ(p.cam.name);
  if (s.q === 'low' || dataSaver() || s.sub) cq.hasSub = s.sub;
  const size = parseInt((/\/(\d+)$/.exec(r.headers.get('content-range') || '') || [])[1], 10);
  const st = cq[s.sub ? 'sub' : 'main'];
  if (k === 1 && !s.rev && size > 0 && s.end - s.start > 5000) st.bps = Math.max(1e4, size * 8000 / (s.end - s.start));
  // A fast clip: how big its keyframes are, and how far apart (when they
  // came further apart than asked for, that is the camera's spacing).
  const nf = parseInt(r.headers.get('x-clip-frames'), 10);
  if (k > 1 && size > 0 && nf > 1) {
    st.keyBits = size * 8 / nf;
    const per = (s.end - s.start) / nf;
    st.gop = per > 1.3 * k * fm ? per : Math.min(st.gop, k * fm);
  }
  // Nothing better than the sub stream here (it is all that was recorded):
  // stay on what is playing until this window is over. (And a lower one
  // asked for where only the main stream was recorded: the same.)
  if (s.up && s.q === 'full' && s.sub) { p.noUpTo = s.end; s.loading = false; resetSlot(s); return; }
  if (s.up && s.q === 'low' && !s.sub) { p.noDownTo = s.end; s.loading = false; resetSlot(s); return; }
  const v = s.v;
  await new Promise((res) => {
    v.addEventListener('loadedmetadata', res, { once: true });
    v.addEventListener('error', res, { once: true });
    v.src = url;
  });
  if (gen !== s.gen) return;
  // (The clip changed between the probe and the video's own requests, e.g.
  // a byte range past its new end: asked for once more at once, instead of
  // a black tile for the wait after a failure.)
  // (Not for a clip this browser cannot play at all: code 4.)
  // A picture this browser can't decode (H.265 without an H.265 decoder):
  // some browsers say so (code 4), others play the sound and leave the
  // picture black (no width). Never shown: the stream is noted for this
  // camera and something it can show is asked for instead.
  // Chrome also says code 4 when the video's own request fails (a clip
  // removed meanwhile, a conversion that failed), so code 4 counts only
  // when it is about the picture: on a stream that has not played in this
  // visit, in a browser without an H.265 decoder, and either the server
  // says the clip is H.265 (it says so on converted requests) or this
  // tile's immediate second try fails the same way (each try probes the
  // clip again, so a clip that is gone fails there instead). A stream
  // that has played, or a browser that has H.265: the usual wait after a
  // failure.
  const sk = conv ? 'conv' : s.sub ? 'sub' : 'main';
  if (v.error && v.error.code === 4) {
    if (cq.played[sk] || HEVC_OK) return fail();
    const hevc = (r.headers.get('x-as-codec') || '') === 'hevc';
    if (hevc || again === 4) return noPicture(p, si, s, asked, up, win, twall, conv !== '');
    if (again) return fail();
    return load(p, si, asked, q, up, win, twall, 4);
  }
  if (!v.error && !v.videoWidth) return noPicture(p, si, s, asked, up, win, twall, conv !== '');
  if (v.error) return again ? fail() : load(p, si, asked, q, up, win, twall, true);
  if (v.videoWidth && v.videoHeight) { st.w = v.videoWidth; st.h = v.videoHeight; }
  cq.played[sk] = true; p.picWait = false;
  if (conv) cq.convBad = 0;
  s.ready = true; s.loading = false;
  tickPlayer(p);
}

// What a tile can be sent that this browser can show: H.264 up to 4K (an
// H.264 recording comes as it is; others are converted by the server).
const CONV_CAPS = 'h264:3840x2160';

// The clip just loaded in slot `si` has no picture this browser can show
// (see load). The main stream: the sub stream from now on for this camera.
// The sub stream too (or the only one): converted by the server. Converted
// and still none: a message on the tile, not a black picture.
function noPicture(p, si, s, at, up, win, twall, wasConv) {
  const cq = camQ(p.cam.name);
  const sub = s.sub, plain = s.k === 1 && !s.rev;
  s.loading = false;
  resetSlot(s);
  const until = Date.now() + PIC_FORGET_MS;
  // (Converted and still nothing; or fast or backwards, which are not
  // converted: the message for a minute, then tried again. picWait: the
  // wait ends at once when the tile goes back to 1x forwards, which is.)
  if (wasConv || (latched(cq.conv) && !plain)) { if (wasConv) cq.convBad = until; p.failUntil = Date.now() + 60000; p.picWait = !wasConv; return; }
  cq.noPic[sub ? 'sub' : 'main'] = until;
  if (!sub && cq.hasSub !== false && !latched(cq.noPic.sub)) {
    // (A full copy behind the one playing: just not swapped in. Otherwise
    // the sub stream for this moment, now.)
    if (up) return;
    return load(p, si, at, 'low', false, win, twall);
  }
  cq.conv = until;
  if (!plain) { p.failUntil = Date.now() + 60000; p.picWait = true; return; }
  return load(p, si, at, 'low', up, win, twall);
}

function tickPlayer(p) { tickVideo(p); applySound(p); paintTime(p); }
// The moment this tile plays (the date too when it is not today).
function paintTime(p) {
  const d = new Date(S.playhead), n = new Date();
  const day = d.toDateString() === n.toDateString() ? '' : d.toLocaleDateString([], { month: 'short', day: 'numeric' }) + ' ';
  const text = day + clockSec(d);
  if (p.tm.textContent !== text) { p.tm.textContent = text; if (p.ot) Live.paintOverlayText(p.ot); }
}
function tickVideo(p) {
  // Another server's camera: its recordings are there, not here.
  if (p.cam.remote) {
    const text = t('livetl.remote_recordings','Recordings are on {site}',{site: ((p.cam.remote && p.cam.remote.site) || t('livetl.other_server', 'the other server'))});
    if (p.msg.textContent !== text) p.msg.textContent = text;
    p.msg.classList.remove('wait'); p.msg.hidden = false; p.cv.hidden = true;
    return;
  }
  if (S.live && !S.scrubbing) { stopPic(p); showLive(p); return; }
  if (p.live) { keepLiveShot(p); stopLive(p); }
  hideShot(p);
  if (picMode(p)) { tickPic(p); return; }
  const ts = S.playhead, now = Date.now();
  // (Waiting because fast or backwards playback isn't converted: back at
  // 1x forwards it is, so loaded now rather than after the wait.)
  if (p.picWait && tileK(p) === 1 && !rev()) { p.picWait = false; if (latched(camQ(p.cam.name).conv)) p.failUntil = 0; }
  let cs = p.slots[p.cur], os = p.slots[1 - p.cur];
  for (const s of p.slots) if (s.loading && now - s.since > 20000) resetSlot(s);   // stuck request
  // A clip the video could not read on (a later byte range refused): dropped
  // now, so the moment loads again at once rather than the tile staying dark
  // (the usual wait after a failure when it keeps happening).
  for (const s of p.slots) if (s.ready && s.v.error) {
    if (now - (p.errAt || 0) < 10000) p.failUntil = now + 3000;
    p.errAt = now;
    // (A copy loading behind the one playing: not that quality again for a
    // minute, or it would be fetched again at once, over and over.)
    if (s.up) { if (s.sub) p.noDownTo = S.playhead + 60000; else p.noUpTo = S.playhead + 60000; }
    resetSlot(s);
  }
  if (!p.tier) p.tier = 'sub';
  const k = tileK(p);
  const back = rev();
  for (const s of p.slots) if ((s.ready || s.loading) && (s.k !== k || !!s.rev !== back)) resetSlot(s);   // speed crossed 16x, to/from keyframes only, or direction changed
  // A video that is playing but whose time has stopped (a decoder that
  // stalled, a seek that never finished): drop it, so the moment is asked
  // for again. Without this the tile held the last frame until the whole
  // player was rebuilt (a tab switch), which is what happened after
  // scrubbing.
  // (Watched without a break only: after a pause in these checks (a hidden
  // tab, live, pictures instead of video) the time is noted afresh, not
  // compared with one from before.)
  for (const s of p.slots) {
    const v = s.v, t = performance.now(), gap = t - (s.ctSeen || 0) > 1000;
    s.ctSeen = t;
    if (!s.ready || document.hidden || !S.playing || S.scrubbing || v.paused || v.seeking || v.readyState < 3) { s.ct = null; s.ctAt = 0; continue; }
    if (s.ct === null || gap || Math.abs(v.currentTime - s.ct) > 0.02) { s.ct = v.currentTime; s.ctAt = t; continue; }
    if (t - s.ctAt > 4000) {
      // (A copy loading behind the one playing: not that quality again for a
      // minute. The one playing, stalling twice within 30 s: a short wait
      // before it is asked again, not over and over.)
      if (s.up) { if (s.sub) p.noDownTo = S.playhead + 60000; else p.noUpTo = S.playhead + 60000; }
      else { if (now - (p.stallAt || 0) < 30000) p.failUntil = p.stallUntil = now + 10000; p.stallAt = now; }
      s.ct = null; s.ctAt = 0; if (p.shownIdx >= 0 && p.slots[p.shownIdx] === s) p.shownIdx = -1; resetSlot(s);
    }
  }
  // (Backwards a piece covers (start, end]; its time 0 is `end`.)
  const covers = (s) => s.ready && (back ? ts > s.start + 30 && ts <= s.end : ts >= s.start && ts < s.end - 30);
  const wantOf = (s) => (back ? (s.end - ts) / 1000 : (ts - s.start) / 1000 / s.k);
  // A load for a moment the user has since clicked away from: drop it now
  // (waiting for it would delay the new one by its whole load time).
  // (The next window loads ahead of the playhead: up to `lead` before it
  // is still wanted.)
  const lead = Math.max(2000, 30000 * Math.abs(S.speed));
  for (const s of p.slots) if (s.loading && !(back ? ts > s.reqFrom - 2000 && ts <= s.reqTo + lead : ts >= s.reqFrom - lead && ts < s.reqTo)) resetSlot(s);
  // The full-quality copy has caught up (showing the playhead's moment):
  // swap it in, no gap.
  const caughtUp = (s) => covers(s) && !s.v.seeking && s.v.readyState >= 3 && Math.abs(s.v.currentTime - wantOf(s)) < 0.5;
  const swap = () => { resetSlot(cs); p.cur = 1 - p.cur; [cs, os] = [os, cs]; cs.up = false; p.shownIdx = -1; };
  if (os.up && !S.scrubbing && caughtUp(os)) swap();
  let use = -1;
  if (covers(cs)) use = p.cur;
  else if (covers(os)) { swap(); use = p.cur; }
  // (A preload may start after a short break in the recording.)
  const gapOk = Math.max(1000, cs.k === 1 ? 60000 * Math.max(1, Math.abs(S.speed)) : 1000);
  if (use >= 0 && os.ready && !os.up && !(back ? os.end >= cs.start - 1000 && os.start < cs.start : os.start >= cs.end - 1000 - (cs.end - cs.start) && os.start <= cs.end + gapOk && os.end > cs.end)) resetSlot(os);   // stale preload
  if (use >= 0 && os.up && (os.ready || os.loading) && !(ts >= os.start - 2000)) resetSlot(os);   // upgrade for a moment left behind
  // (With nothing to play, counted below: not while a window's first
  // picture is held for the moment just before it.)
  if (use >= 0) watchWait(p, false);
  if (use < 0) {
    // The video on screen stays (frozen) while the next one loads when it
    // shows about this moment, e.g. at the end of a window: no black, no
    // flicker back to the small stand-in picture.
    const shown = p.shownIdx >= 0 ? p.slots[p.shownIdx] : null;
    const shownAt = shown && (shown.rev ? shown.end - shown.v.currentTime * 1000 : shown.start + shown.v.currentTime * 1000 * shown.k);
    // (Fast: the last picture holds for up to ~5 s of watching.)
    const hold = shown && shown.k > 1 ? 5000 * Math.abs(S.speed) : 3000 * Math.max(1, Math.abs(S.speed));
    // A window loaded for the stretch after a break, starting a little
    // ahead: kept, it plays when the playhead gets there.
    const ahead = (s) => !back && !S.scrubbing && s.ready && s.start > ts && s.start - ts < 60000 * Math.max(1, Math.abs(S.speed));
    // In a break in the recording with the next stretch already waiting,
    // the last picture stays up until it starts (it showed "Loading…" after
    // 3 s; some cameras' recordings have breaks of a few seconds).
    const bridging = shown && !back && p.slots.some(s => s !== shown && ahead(s)) && ts > shownAt;
    // (A step back to before the window on screen: it can never show that
    // moment, so it is not held.)
    const before = shown && (shown.rev ? ts > shown.end : ts < shown.start);
    const near = shown && shown.ready && !S.scrubbing && !before && (Math.abs(shownAt - ts) < hold || bridging);
    // A moment just before a stretch begins counts as recorded (see
    // spanAt), but its window comes back starting at the stretch: that
    // window is the moment, shown at its first picture until the playhead
    // gets there (loading it again would bring the same, over and over).
    const atEdge = (s) => !S.scrubbing && s.ready && (back ? ts > s.end && ts - s.end <= 1500 : s.start > ts && s.start - ts <= 1500);
    const edge = near ? null : p.slots.find(atEdge) || null;
    watchWait(p, !edge);
    // (Shown once it has a picture to show, not black before that.)
    const edgeUp = !!edge && edge.v.readyState >= 2;
    // (A window kept ahead waits paused at its start, not playing on hidden.)
    for (const s of p.slots) if (s.ready && !(near && s === shown)) {
      if (!ahead(s) && s !== edge) resetSlot(s);
      else if (!s.v.paused) { s.v.pause(); s.v.currentTime = 0; }
    }
    // (Only wait for a window that starts ahead while a picture is actually
    // being held for it, bridging a break in the recording. With nothing on
    // screen (a scrub back behind a preloaded window), load this moment now
    // rather than waiting for the playhead to reach that one.)
    const waiting = (near && p.slots.some(ahead)) || !!edge;
    // (Nothing held: into the slot that does not hold that window ahead,
    // so the preload is still there when the playhead reaches it.)
    const into = near ? p.slots.indexOf(shown) === 0 ? 1 : 0 : ahead(p.slots[p.cur]) && !ahead(p.slots[1 - p.cur]) ? 1 - p.cur : p.cur;
    const target = p.slots[into];
    // Start on the sub stream (small, starts at once); the full picture follows.
    if (!waiting && !target.loading && !S.scrubbing && now >= p.failUntil && recorded(p.cam.name, ts)) {
      p.noUpTo = 0; p.noDownTo = 0; p.cur = into; load(p, into, back ? ts + 500 : ts, 'low', false, FIRST_WIN);
      // A window kept ahead stays only when this one runs up to it (or up
      // to a break in the recording that it follows): otherwise, fast, it
      // would stop the next window loading and hold the last picture until
      // the playhead got there.
      const nx = !recorded(p.cam.name, target.reqTo + 200) ? spanAfter(p.cam.name, target.reqTo) : null;
      for (const s of p.slots) if (s !== target && ahead(s) && s.start > target.reqTo + 1000 && !(nx && s.start <= nx[0] + 1000)) resetSlot(s);
    }
    const busy = cs.loading || os.loading;
    const rec = recorded(p.cam.name, ts);
    if (S.scrubbing && scrubSharp(p, ts, rec)) {
      for (const s of p.slots) s.v.hidden = true;
      p.shownIdx = -1;
      return;
    }
    // Just back from fast pictures: the last one stays until the video is there.
    // (A sharp picture from dragging the strip: only of about this moment.)
    const picHold = p.pic && p.pic.fromScrub ? (!rec ? 0 : sharpDrag() ? sharpMs(p) : 1000) : 5000 * Math.max(1, Math.abs(S.speed));
    if (!near && !edgeUp && !S.scrubbing && p.pic && p.pic.drawn && p.pic.shownFor !== null && Math.abs(p.pic.shownFor - ts) < picHold) {
      p.pic.cv.hidden = false; p.cv.hidden = true; p.msg.hidden = true;
      return;
    }
    // Otherwise a picture of another moment never stays over this one.
    if (p.pic && !S.scrubbing) p.pic.cv.hidden = true;
    if (near) {
      if (!shown.v.paused) shown.v.pause();
      shown.v.hidden = false; shown.v.classList.remove('tlup');
      p.cv.hidden = !S.scrubbing || !drawStrip(p, ts);
      p.msg.hidden = true; p.waitSince = 0;
      return;
    }
    if (edgeUp) {
      if (!edge.v.paused) edge.v.pause();
      if (edge.v.currentTime > 0.04 && !edge.v.seeking) edge.v.currentTime = 0;
      for (const s of p.slots) s.v.hidden = s !== edge;
      edge.v.classList.remove('tlup');
      p.shownIdx = p.slots.indexOf(edge);
      p.cv.hidden = true; p.msg.hidden = true; p.waitSince = 0;
      return;
    }
    // (Not saved yet: the last live picture, see keepLiveShot.)
    if (liveShot(p, ts)) {
      p.cv.hidden = true; p.msg.hidden = true; p.waitSince = 0;
      for (const s of p.slots) s.v.hidden = true;
      p.shownIdx = -1;
      return;
    }
    // While the video loads (or while scrubbing, or if it could not play),
    // the filmstrip picture of a recorded moment stands in for it.
    let pic = false;
    if (rec) pic = drawStrip(p, ts); else p.cv.hidden = true;
    // A short break in the recording (a camera's reconnect) just before the
    // next stretch: playing reaches it in a moment, so not "No recording".
    const nx = !rec && S.playing && !back ? spanAfter(p.cam.name, ts) : null;
    const soon = !!nx && nx[0] - ts < 3000 * Math.max(1, Math.abs(S.speed));
    // (A moment the server just said has no recording: so, not a failure,
    // and still so while it is asked again.)
    // (While a load is running there, it says loading instead.)
    const empty = !busy && !!p.emptyAt && ts >= p.emptyAt[0] && ts <= p.emptyAt[1];
    const none = empty || (!busy && (now < p.failUntil || (!rec && !soon)));
    // (A recorded moment that could not load is tried again after a pause.)
    const text = none ? (p.waitSince = 0, rec && !empty ? (latched(camQ(p.cam.name).convBad) || (latched(camQ(p.cam.name).conv) && (tileK(p) > 1 || rev())) ? t('livetl.cannot_show', 'This browser can\'t show this camera\'s recordings (H.265). Try another browser or the AmberSight app.') : t('livetl.could_not_load', 'Could not load, trying again')) : noRecText(p.cam.name, ts)) : soon ? (p.waitSince = 0, t('livetl.loading', 'Loading…')) : waitText(p);
    if (p.msg.textContent !== text) p.msg.textContent = text;
    p.msg.classList.toggle('wait', !none);
    p.msg.hidden = pic;
    for (const s of p.slots) s.v.hidden = true;
    p.shownIdx = -1;
    return;
  }
  p.msg.hidden = true;
  p.waitSince = 0;
  stopPic(p);
  // The playing slot shows; a full-quality copy catching up behind it plays
  // invisibly (a hidden video would not decode).
  cs.v.hidden = false; cs.v.classList.remove('tlup');
  os.v.hidden = !(os.up && os.ready); os.v.classList.toggle('tlup', true);
  p.shownIdx = use;
  const keep = (s, master) => {
    const v = s.v, want = wantOf(s);
    if (S.playing && !S.scrubbing) {
      const rate = s.k > 1 ? 1 : safeRate(Math.abs(S.speed));
      if (v.playbackRate !== rate) v.playbackRate = rate;
      const slack = s.k > 1 ? 0.6 : 0.6 + 0.25 * Math.abs(S.speed);
      if (Math.abs(v.currentTime - want) > slack && !v.seeking) v.currentTime = want;
      if (v.paused) playVideo(v);
    } else {
      if (!v.paused) v.pause();
      if (Math.abs(v.currentTime - want) > (master ? 0.04 : 0.2) && !v.seeking) v.currentTime = want;
    }
  };
  keep(cs, true);
  if (os.up && os.ready && covers(os)) keep(os, false);
  watchHealth(p, cs, cs.v.seeking ? 0 : Math.abs(cs.v.currentTime - wantOf(cs)), cs.k > 1 ? 0.6 : 0.6 + 0.25 * Math.abs(S.speed));
  // Scrubbing: the filmstrip shows the moment at once; the video (sharp)
  // takes over as soon as the picture it shows is within a second or so of
  // the pointer, while dragging too.
  if (!cs.v.seeking && cs.v.readyState >= 2) cs.shownMs = back ? cs.end - cs.v.currentTime * 1000 : cs.start + cs.v.currentTime * 1000 * cs.k;
  // (After letting go the video goes to the exact moment: meanwhile the strip
  // picture stays unless its frame is already within 1.5 s.)
  const sharp = cs.shownMs != null && Math.abs(cs.shownMs - ts) < (S.scrubbing ? sharpMs(p) : 1500);
  if (!(S.scrubbing && !sharp && drawStrip(p, ts)) && !(cs.v.seeking && !p.cv.hidden && !sharp)) p.cv.hidden = true;
  // Backwards: the piece before this one, early.
  if (back) {
    if (S.playing && !os.ready && !os.loading && now >= p.failUntil && ts - cs.start < 4000 * Math.abs(S.speed) && recorded(p.cam.name, cs.start - 200)) load(p, 1 - p.cur, cs.start, 'low');
    return;
  }
  // Playing the sub stream where the main picture is wanted: fetch it
  // behind the one playing; playing the main picture where the sub stream
  // will do (a small tile, fast, or the device cannot keep up): the same,
  // the other way. Swapped in when it has caught up, no gap.
  const wq = tierQ(p);
  const idle = cs.k === 1 && !S.scrubbing && !os.loading && !os.ready;
  if (idle && wq === 'full' && cs.sub && !(p.noUpTo && ts < p.noUpTo)) load(p, 1 - p.cur, ts, 'full', true, FIRST_WIN);
  else if (idle && wq === 'low' && !cs.sub && camQ(p.cam.name).hasSub !== false && !(p.noDownTo && ts < p.noDownTo)) load(p, 1 - p.cur, ts, 'low', true, FIRST_WIN);
  // Load the next window early so the hand-over has no gap.
  else if (S.playing && !os.up && !os.ready && !os.loading && now >= p.failUntil && cs.end - ts < 25000 * S.speed) {
    // The next window, or (a break in the recording follows) the next
    // stretch, when it is not far.
    let next = recorded(p.cam.name, cs.end + 200) ? cs.end : null;
    if (next === null && cs.k === 1) {
      const nx = spanAfter(p.cam.name, cs.end);
      if (nx && nx[0] - cs.end < 60000 * Math.max(1, Math.abs(S.speed))) next = Math.floor(nx[0]);
    }
    // Fast: each window up to twice the last, so the first ones are ready in time.
    // (A camera thought to have no sub stream: asked for it anyway, which
    // brings the main picture where there is none and finds it again where
    // there is, e.g. after a break in its recording.)
    if (next !== null) load(p, 1 - p.cur, next, cs.k > 1 ? cs.q : camQ(p.cam.name).hasSub === false ? 'low' : wq, false, undefined, cs.k > 1 ? Math.min(TRICK_WALL_MS, Math.max(TRICK_FIRST_MS, 2 * (cs.end - cs.start) / cs.k)) : undefined);
  }
}
const syncAll = () => { planTiers(); players.forEach(p => { tickPlayer(p); drawBoxes(p); }); };

// ---------- sound ----------
// The speaker on the one-camera view (speaker.js) hands its state here: at
// most one video sounds, the slot on screen (never the full-quality copy
// catching up behind it, which would double the sound), playing forwards at
// up to SOUND_MAX_RATE (browsers keep the pitch). Faster, backwards, paused
// or while scrubbing it is silent and comes back on its own.
const SOUND_MAX_RATE = 4;
const SND = { id: null, on: false, vol: 0.8 };
const soundSpeedOk = () => S.speed > 0 && S.speed <= SOUND_MAX_RATE;
function setSound(id, on, vol) {
  const was = SND.on && soundSpeedOk();
  SND.id = id; SND.on = !!on; SND.vol = vol;
  if (SND.on && !was && !soundSpeedOk()) note(t('livetl.sound_plays', 'Sound plays at up to {max}x', { max: SOUND_MAX_RATE }));
  players.forEach(applySound);
}
function applySound(p) {
  const mine = SND.on && S.on && S.solo !== null && String(p.cam.id) === String(SND.id) && String(S.solo) === String(SND.id);
  const may = mine && S.playing && !S.scrubbing;
  const set = (v, on) => {
    if (on) { if (v.volume !== SND.vol) v.volume = SND.vol; }
    if (v.muted === !on) return;
    v.muted = !on;
    // Unmuting can be refused without a recent click (autoplay rules): the
    // browser then pauses it; play on muted rather than stop.
    if (on && v.paused && S.playing) { const pr = v.play(); if (pr && pr.catch) pr.catch(() => { v.muted = true; v.play().catch(() => {}); }); }
  };
  if (p.live) set(p.live.v, may && !p.live.failed);
  const shown = p.shownIdx >= 0 ? p.slots[p.shownIdx] : null;
  for (const s of p.slots) set(s.v, may && !p.live && s === shown && !s.v.hidden && !s.v.classList.contains('tlup') && s.k === 1 && !s.rev && soundSpeedOk());
}


// At the live edge: the camera's live stream in place of the recording.
function showLive(p) {
  const q = S.solo !== null ? bigQ() : 'sub';
  if (p.live && p.live.q !== q) stopLive(p);
  if (!p.live) {
    const v = document.createElement('video');
    v.className = 'tllive'; v.muted = true; v.autoplay = true; v.playsInline = true;
    p.el.insertBefore(v, p.msg);
    const lv = { v, q, failed: false, player: null };
    lv.player = Live.startLive(v, p.cam.id, q, () => { lv.failed = true; });
    p.live = lv;
  }
  for (const s of p.slots) { if (s.ready || s.loading) resetSlot(s); s.v.hidden = true; }
  p.shownIdx = -1;
  p.cv.hidden = true;
  hideShot(p);
  if (p.live.failed) {
    const noLive = t('livetl.no_live_picture', 'No live picture');
    if (p.msg.textContent !== noLive) p.msg.textContent = noLive;
    p.msg.classList.remove('wait');
  }
  p.msg.hidden = !p.live.failed;
  p.live.v.hidden = p.live.failed;
}
function stopLive(p) {
  if (!p.live) return;
  try { p.live.player.stop(); } catch (e) { /* already stopped */ }
  p.live.v.remove();
  p.live = null;
}
// Leaving live (paused, backwards, another speed): the live picture on
// screen is kept. The recording being written is listed only once its file
// closes, so for a few seconds the playhead is where nothing is saved yet:
// that picture shows there instead of a black tile.
const SHOT_MS = 30000;   // shown for moments up to this far from it, then let go
function keepLiveShot(p) {
  const v = p.live && !p.live.failed ? p.live.v : null;
  // (No new picture: an older one is not shown as this moment.)
  if (!v || v.readyState < 2 || !v.videoWidth) { dropShot(p); return; }
  if (!p.shot) {
    const cv = document.createElement('canvas');
    cv.className = 'tlpic'; cv.hidden = true;
    p.el.insertBefore(cv, p.msg);
    p.shot = { cv, at: 0 };
  }
  const cv = p.shot.cv;
  if (cv.width !== v.videoWidth || cv.height !== v.videoHeight) { cv.width = v.videoWidth; cv.height = v.videoHeight; }
  try { cv.getContext('2d').drawImage(v, 0, 0, cv.width, cv.height); p.shot.at = Date.now(); } catch (e) { p.shot.cv.remove(); p.shot = null; }
}
function dropShot(p) {
  if (p.shot) { p.shot.cv.remove(); p.shot = null; }
}
// Hidden; let go once older than SHOT_MS (a full-size canvas per tile).
function hideShot(p) {
  if (!p.shot) return;
  if (Date.now() - p.shot.at > SHOT_MS) dropShot(p);
  else p.shot.cv.hidden = true;
}
// Shows the kept live picture when the playhead is in the recording not
// saved yet, or in the newest saved seconds while they load, near when it
// was taken; true if it shows.
function liveShot(p, ts) {
  const sh = p.shot;
  if (!sh) return false;
  if (Date.now() - sh.at > SHOT_MS) { dropShot(p); return false; }
  const sp = D.spans[p.cam.name] || [], end = sp.length ? sp[sp.length - 1][1] : 0;
  const on = Math.abs(ts - sh.at) < SHOT_MS && (unsaved(p.cam.name, ts) || (end > 0 && ts > end - 5000 && ts <= end));
  sh.cv.hidden = !on;
  return on;
}
// The newest saved moment of the cameras shown that record now (null: none).
function newestSaved() {
  const now = Date.now();
  let last = null;
  for (const n of shownNames()) {
    const sp = D.spans[n] || [], end = sp.length ? sp[sp.length - 1][1] : 0;
    if (end && recordingNow(n, end, now) && (last === null || end > last)) last = end;
  }
  return last;
}
// Playing into the live edge (or a click at it): watch live, the strip
// running on with the recordings. Anything that moves the playhead back,
// pausing or another speed returns to the recordings.
function goLive() {
  if (S.live) return;
  S.live = true;
  S.playing = true;
  if (S.speed !== 1) S.speed = 1;
  S.playhead = Date.now();
  S.anchorHead = S.playhead; S.anchorWall = performance.now();
  $('tlDock').classList.add('atlive');
  $('tlLive').classList.add('on');
  S.lastSec = -1;
  updateControls();
  syncAll();
  // The recordings bar grows: ask for new recordings more often.
  clearInterval(S.liveTimer);
  S.liveTimer = setInterval(() => { if (S.live && isActive('live') && !document.hidden) pollData(); }, LIVE_POLL_MS);
}
function leaveLive() {
  if (!S.live) return;
  S.live = false;
  clearInterval(S.liveTimer);
  const d = $('tlDock');
  if (d) d.classList.remove('atlive');
  if ($('tlLive')) $('tlLive').classList.remove('on');
  S.lastSec = -1;
}

// ---------- what the AI saw ----------
// Each alert's AI review holds the frames it looked at (a few per event) with
// the objects found: boxes as fractions of the picture. Fetched per event
// when needed; between two looks a box glides from one place to the next.
// Per event: the AI's own checks (its first moments, at once) and the AI
// run over the recording, made in parts (TRACK_PART_MS) so the moment being
// watched is ready soon: the part at the playhead, then the next one.
const aiSeen = new Map();   // event id -> { review: [...] | null, parts: Map(part -> frames), asked: Set }
const TRACK_PART_MS = 5000;
// Parts asked for and not answered yet ('event id:part' -> { ac, cam, a, n }).
// Each costs the server's graphics card seconds, so one the playhead has
// left is called off (the server stops working on it).
const trackAsked = new Map();
// About how long the server takes to make a part (ms): on a card slower
// than real time, the next part asked is the one the playhead will be in
// when it is ready. Each part answered counts (an error says nothing of
// it): a slow answer (over 300 ms) sets it, a quick one (from the server's
// cache, or a quick card) halves it, and under 300 ms it is 0, so one slow
// start does not skip parts for good.
let trackCost = 0;
function costSeen(took) {
  trackCost = took > 300 ? took : trackCost / 2 > 300 ? trackCost / 2 : 0;
}
function dropTrackAsks(cam, keep) {
  for (const [key, q] of trackAsked) {
    if ((cam && q.cam !== cam) || (keep && keep.has(key))) continue;
    trackAsked.delete(key);
    q.a.asked.delete(q.n);
    q.a.making.delete(q.n);
    try { q.ac.abort(); } catch (e) { /* ignore */ }
  }
}
// Keep (in `want`) the parts of event `e` still being made that were asked
// since the last jump (S.jumpN, counted by setPlayhead), or that `near` says are at the playhead; true if any.
function keepMaking(e, a, want, near) {
  let any = false;
  for (const [n, at] of a.making) {
    const close = near && near(n);
    if (at !== (S.jumpN || 0) && !close) continue;
    // (At the playhead after a jump: wanted, as if just asked.)
    if (close) a.making.set(n, S.jumpN || 0);
    any = true;
    if (want) want.add(e.id + ':' + n);
  }
  return any;
}
function aiChecks(e, t, want) {
  let a = aiSeen.get(e.id);
  if (!a) {
    a = { review: null, parts: new Map(), asked: new Set(), making: new Map(), failed: new Map() };
    aiSeen.set(e.id, a);
    if (aiSeen.size > 3000) aiSeen.delete(aiSeen.keys().next().value);
    api('/api/events/' + enc(e.id) + '/ai').then(r => {
      const start = (r.event && r.event.start ? r.event.start : e.start) * 1000;
      a.review = ((r.review && r.review.checks) || []).filter(c => c.seen && c.seen.length)
        .map(c => ({ t: start + c.offset_ms, seen: c.seen, parked: c.parked || [] }));
    }).catch(() => { a.review = []; });
  }
  const from = e.start * 1000 - 2000;
  const k = Math.max(0, Math.floor((t - from) / TRACK_PART_MS));
  const ask = (n) => {
    if (n < 0 || a.asked.has(n) || (a.total !== undefined && n >= a.total)) return;
    a.asked.add(n);
    const key = e.id + ':' + n, ac = new AbortController();
    trackAsked.set(key, { ac, cam: e.camera, a, n });
    a.making.set(n, S.jumpN || 0);
    const t0 = performance.now();
    api('/api/events/' + enc(e.id) + '/track?part=' + n, { signal: ac.signal }).then(r => {
      costSeen(performance.now() - t0);
      a.total = r.parts;
      a.parts.set(n, (r.frames || []).map(f => ({ t: f.t, seen: f.seen || [], parked: [] })));
    }).catch((err) => {
      if (ac.signal.aborted) return;
      // Busy with another part: ask again shortly (while boxes are wanted).
      a.asked.delete(n);
      // Another error: not asked again for a while (for good if the server
      // says there is no such part), and meanwhile it counts as done.
      if (!(err && err.status === 503)) { a.asked.add(n); a.failed.set(n, err && (err.status === 404 || err.status === 400) ? Infinity : Date.now() + 30000); }
    }).finally(() => {
      if (trackAsked.get(key) && trackAsked.get(key).ac === ac) { trackAsked.delete(key); a.making.delete(n); }
    });
  };
  // Playing fast, the moment is gone before a part is ready (and each
  // part costs the graphics card seconds): the AI's own checks only.
  // One part at a time per event: the one at the playhead, then the next.
  // A part being made is kept until it is ready while the playhead only
  // plays on (on a card slower than real time it falls behind; calling it
  // off would throw every part away), then the part at the playhead is
  // next. A jump (setPlayhead) calls off what is no longer near it.
  if (!(S.playing && Math.abs(S.speed) > 4)) {
    const next = rev() ? k - 1 : k + 1;
    for (const [n, until] of a.failed) if (until < Date.now()) { a.failed.delete(n); a.asked.delete(n); }
    const going = keepMaking(e, a, want, (n) => n === k || n === next);
    if (!going) {
      // (A part the server could not make counts as done.)
      const done = (m) => a.parts.has(m) || a.failed.has(m);
      let n = done(k) ? next : k;
      // Playing, a part that would be ready only after the playhead has left
      // it is no use: the one the playhead will be in by then instead (at 2x
      // to 4x that can be several parts ahead), or the one after it when that
      // one is done already.
      if (S.playing && trackCost) {
        const dir = rev() ? -1 : 1, sp = Math.abs(S.speed), into = t - from - k * TRACK_PART_MS;
        const left = (rev() ? into : TRACK_PART_MS - into) / sp;
        const by = trackCost > left ? Math.ceil((trackCost - left) * sp / TRACK_PART_MS) : 0;
        if (by > Math.abs(n - k)) n = k + dir * by;
        if (done(n) && Math.abs(n - k) <= by) n += dir;
      }
      // (Done already, or past the event: nothing to ask.)
      if (!done(n) && n >= 0 && from + n * TRACK_PART_MS <= e.end * 1000 + 3000) {
        ask(n);
        if (want) want.add(e.id + ':' + n);
      }
    }
  }
  if (!a.parts.size) return a.review;
  let all = [];
  for (const f of a.parts.values()) all = all.concat(f);
  // Where the run is not done yet, the AI's own checks fill in.
  return all.concat((a.review || []).filter(c => !a.parts.has(Math.floor((c.t - from) / TRACK_PART_MS))));
}
function boxesAt(name, t) {
  let checks = [];
  const want = new Set();
  const asking = !(S.playing && Math.abs(S.speed) > 4);
  for (const e of D.ev) {
    if (e.camera !== name || t < e.start * 1000 - 3000 - TRACK_PART_MS || t > e.end * 1000 + 3000 + TRACK_PART_MS) continue;
    if (t < e.start * 1000 - 3000 || t > e.end * 1000 + 3000) {
      // Just played past its edge: its last part, still being made, is
      // kept a while longer (nothing new is asked for).
      const a = aiSeen.get(e.id);
      if (a && asking) keepMaking(e, a, want, null);
      continue;
    }
    const c = aiChecks(e, t, want);
    if (c) checks = checks.concat(c);
  }
  dropTrackAsks(name, want);
  if (!checks.length) return [];
  checks.sort((a, b) => a.t - b.t);
  let i = checks.findIndex(c => c.t > t);
  if (i < 0) i = checks.length;
  const prev = checks[i - 1], next = checks[i];
  const list = (c) => c.seen.map((d, k) => ({ ...d, parked: !!c.parked[k] }));
  if (prev && next && next.t - prev.t <= 4000) {
    const f = (t - prev.t) / (next.t - prev.t);
    const a = list(prev), b = list(next), used = new Set(), out = [];
    const mid = (d) => [d.x + d.w / 2, d.y + d.h / 2];
    for (const d of a) {
      let best = -1, bd = 0.25;
      b.forEach((o, k) => {
        if (used.has(k) || o.label !== d.label) return;
        const [x0, y0] = mid(d), [x1, y1] = mid(o), dist = Math.hypot(x1 - x0, y1 - y0);
        if (dist < bd) { bd = dist; best = k; }
      });
      if (best >= 0) {
        used.add(best);
        const o = b[best], l = (u, v) => u + (v - u) * f;
        out.push({ ...d, x: l(d.x, o.x), y: l(d.y, o.y), w: l(d.w, o.w), h: l(d.h, o.h), score: Math.max(d.score, o.score) });
      } else if (f < 0.5) out.push(d);
    }
    b.forEach((o, k) => { if (!used.has(k) && f >= 0.5) out.push(o); });
    return out;
  }
  const near = [prev, next].filter(c => c && Math.abs(c.t - t) <= 1500).sort((x, y) => Math.abs(x.t - t) - Math.abs(y.t - t))[0];
  return near ? list(near) : [];
}
function kindOfLabel(l) {
  l = String(l).toLowerCase();
  if (l === 'person' || l === 'people' || l === 'human' || l === 'pedestrian') return 'person';
  if (VEH.has(l)) return 'vehicle';
  if (ANI.has(l)) return 'animal';
  return 'other';
}
// Over video, whatever the page's theme: bright colours (the same as the markers
// in dark mode) with near-black text, readable on both day and night pictures.
const BOX_COLORS = { person: '#ff7a45', vehicle: '#6ea8ff', animal: '#4cc38a', other: '#e5e7eb' };
const boxColor = (kind) => BOX_COLORS[kind] || BOX_COLORS.other;
// The boxes over player `p`'s picture at the playhead.
function drawBoxes(p) {
  if (!S.boxes || (p.cam && p.cam.remote)) {
    if (p.cam) dropTrackAsks(p.cam.name);
    if (p.bx) { p.bx.remove(); p.bx = null; p.bxKey = ''; }
    return;
  }
  if (!p.bx) {
    p.bx = document.createElement('canvas');
    p.bx.className = 'tlboxes';
    p.el.insertBefore(p.bx, p.msg);
  }
  // Only what alerts are about (people, vehicles, animals): not the chairs,
  // benches and bottles the AI also names.
  if (S.live) dropTrackAsks(p.cam.name);
  const boxes = S.live ? [] : boxesAt(p.cam.name, S.playhead).filter(b => kindOfLabel(b.label) !== 'other');
  const W = p.el.clientWidth, H = p.el.clientHeight;
  const key = W + 'x' + H + ':' + boxes.map(b => b.label + [b.x, b.y, b.w, b.h].map(n => n.toFixed(3)).join(',')).join(';');
  if (key === p.bxKey) return;
  p.bxKey = key;
  const dpr = window.devicePixelRatio || 1;
  const cv = p.bx;
  if (cv.width !== Math.round(W * dpr) || cv.height !== Math.round(H * dpr)) { cv.width = Math.round(W * dpr); cv.height = Math.round(H * dpr); }
  const g = cv.getContext('2d');
  g.setTransform(dpr, 0, 0, dpr, 0, 0);
  g.clearRect(0, 0, W, H);
  if (!boxes.length) return;
  // Where the picture is inside the box (letterboxed to its own shape).
  const v = (p.live && p.live.v) || (p.slots.find(s => !s.v.hidden) || {}).v;
  const vw = (v && v.videoWidth) || 16, vh = (v && v.videoHeight) || 9;
  const sc = Math.min(W / vw, H / vh), pw = vw * sc, ph = vh * sc, ox = (W - pw) / 2, oy = (H - ph) / 2;
  g.font = '700 13px system-ui, sans-serif';
  g.textBaseline = 'middle';
  for (const b of boxes) {
    const col = boxColor(kindOfLabel(b.label));
    const x = ox + b.x * pw, y = oy + b.y * ph, w = b.w * pw, h = b.h * ph;
    // Parked objects dashed; unsure ones (under 50%) faint. The label stays solid so it can be read.
    g.globalAlpha = b.parked || (b.score || 0) < 0.5 ? 0.6 : 1;
    g.setLineDash(b.parked ? [5, 4] : []);
    g.lineWidth = 2;
    g.strokeStyle = col;
    g.strokeRect(x, y, w, h);
    g.globalAlpha = 1;
    g.setLineDash([]);
    const text = b.label + ' ' + Math.round((b.score || 0) * 100) + '%' + (b.parked ? ' ' + t('livetl.parked', '(parked)') : '');
    const tw = g.measureText(text).width + 10, th = 20;
    // Above the box when there is room, and always inside the picture.
    const ty = y >= th ? y - th : Math.max(oy, y);
    const tx = Math.max(ox, Math.min(x - 1, ox + pw - tw));
    g.fillStyle = col;
    g.fillRect(tx, ty, tw, th);
    g.fillStyle = '#0b0d10';
    g.fillText(text, tx + 5, ty + th / 2 + 0.5);
  }
  g.globalAlpha = 1;
}
function setBoxes(on) {
  S.boxes = on;
  try { localStorage.setItem('ambs.tlBoxes', on ? '1' : '0'); } catch (e) { /* not remembered */ }
  const b = $('tlBoxes');
  if (b) { b.classList.toggle('on', on); b.setAttribute('aria-pressed', String(on)); }
  players.forEach(drawBoxes);
}

// ---------- detection pictures (above the controls, as in the app) ----------
// One tile per detection in view (a zoomed-out slot stands for several:
// its count is on it), oldest on the left. The one at the playhead is
// outlined, and the row keeps it in view unless it was just moved by hand.
// A click plays that detection at normal speed.
const DETS_MAX = 120;            // tiles at most: those nearest the playhead
const DETS_HAND_MS = 5000;       // after a hand scroll, the row stays put this long
const DT = { sig: null, list: [], focus: -2, at: false, handAt: 0 };   // (sig null: draw again; '' is an empty list)
function setDets(on) {
  S.dets = on;
  try { localStorage.setItem('ambs.tlDets', on ? '1' : '0'); } catch (e) { /* not remembered */ }
  const b = $('tlDetsBtn');
  if (b) { b.classList.toggle('on', on); b.setAttribute('aria-pressed', String(on)); }
  const el = $('tlDets');
  if (el) { el.hidden = !on; DT.sig = null; DT.list = []; if (on) drawDets(); else el.innerHTML = ''; }
  trackDockHeight();
}
// Index of the last one starting at or before ms (-1: none).
function lastAtOrBefore(list, ms) {
  let i = -1;
  for (let j = 0; j < list.length && list[j].start * 1000 <= ms; j++) i = j;
  return i;
}
function drawDets() {
  const el = $('tlDets');
  if (!el || el.hidden) return;
  const names = new Set(shownNames());
  const { from, to } = S.view;
  let list = D.ev.filter(e => names.has(e.camera) && passes(e) && e.start * 1000 >= from && e.start * 1000 <= to)
    .sort((a, b) => a.start - b.start);
  if (list.length > DETS_MAX) {
    const i = lastAtOrBefore(list, S.playhead);
    const a = Math.max(0, Math.min(list.length - DETS_MAX, i - DETS_MAX / 2));
    list = list.slice(a, a + DETS_MAX);
  }
  // (Only a different list is drawn again: draw() runs on every change.)
  const wide = to - from > 12 * 3600000;
  const sig = (wide ? 'w' : '') + list.map(e => e.id + ':' + (e.n || 1)).join(',');
  if (sig !== DT.sig) {
    DT.sig = sig; DT.list = list; DT.focus = -2;
    el.innerHTML = list.length ? list.map((e, i) => {
      const k = kindOf(e);
      const objs = [...new Set((e.objects || []).filter(o => o && o !== 'unusual' && !o.includes(':')).map(objName))];
      const what = objs.length ? objs.join(', ') : KINDS[k].label;
      const d = new Date(e.start * 1000);
      const when = wide ? MONTHS[d.getMonth()] + ' ' + d.getDate() + ', ' + clockMin(d) : clockSec(d);
      const label = e.n > 1
        ? t('livetl.dets_tile_n', '{camera}, {time}: {n} {n, plural, one {detection} other {detections}}, play at normal speed', { camera: e.camera, time: when, n: e.n })
        : t('livetl.dets_tile', '{camera}, {time}: {what}, play at normal speed', { camera: e.camera, time: when, what });
      return '<button type="button" class="tldt k-' + k + '" data-i="' + i + '" title="' + esc(label) + '" aria-label="' + esc(label) + '">' +
        '<span class="tldp">' + (e.thumb ? '<img src="/api/events/' + enc(e.id) + '/thumb" alt="" loading="lazy" decoding="async">' : kIcon(k)) + '</span>' +
        '<i class="tldk">' + kIcon(k) + '</i>' + (e.n > 1 ? '<b class="tldn">' + (e.n > 99 ? '99+' : e.n) + '</b>' : '') +
        '<span class="tldc">' + esc(e.camera) + '</span><span class="tldw">' + esc(when) + ' · ' + esc(what) + '</span></button>';
    }).join('') : '<div class="tldnone">' + t('livetl.dets_none', 'No detections in this stretch') + '</div>';
    // (An empty stretch keeps the row's height, so the picture above does not jump.)
    if (list.length) { el.style.minHeight = ''; DT.h = el.offsetHeight || DT.h; } else if (DT.h) el.style.minHeight = DT.h + 'px';
  }
  detsFocus(true);
}
// Outline the tile at the playhead and bring it into view.
function detsFocus(force) {
  const el = $('tlDets');
  if (!el || el.hidden || !DT.list.length) return;
  // (A jump to a detection lands LEAD before it: that one is the one at the playhead.)
  const i = lastAtOrBefore(DT.list, S.playhead + LEAD + 500);
  const f = Math.max(0, i), at = i >= 0;
  if (f === DT.focus && at === DT.at && !force) return;
  const moved = f !== DT.focus;
  DT.focus = f; DT.at = at;
  const old = el.querySelector('.tldt.at');
  const b = el.children[f];
  if (old && old !== b) old.classList.remove('at');
  if (b) b.classList.toggle('at', at);
  if (b && moved && performance.now() - DT.handAt > DETS_HAND_MS) {
    const left = Math.max(0, b.offsetLeft - (el.clientWidth - b.offsetWidth) / 2);
    const calm = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
    el.scrollTo({ left, behavior: calm || DT.first ? 'auto' : 'smooth' });
  }
  DT.first = false;
}
function initDets() {
  const el = $('tlDets');
  DT.sig = null; DT.first = true; DT.handAt = 0;
  const hand = () => { DT.handAt = performance.now(); };
  el.addEventListener('pointerdown', hand, { passive: true });
  el.addEventListener('touchstart', hand, { passive: true });
  el.addEventListener('keydown', hand);
  // A mouse wheel turns the row sideways.
  el.addEventListener('wheel', (ev) => {
    hand();
    if (Math.abs(ev.deltaY) > Math.abs(ev.deltaX) && el.scrollWidth > el.clientWidth) { el.scrollLeft += ev.deltaY; ev.preventDefault(); }
  }, { passive: false });
  el.addEventListener('click', (ev) => {
    const b = ev.target.closest('.tldt');
    if (!b) return;
    const e = DT.list[+b.dataset.i];
    if (!e) return;
    hideTip();
    playAt1x(landing(e));
  });
}

// ---------- normal speed on a click ----------
// A detection picked (a tile, a mark, the alert list): normal speed, from
// just before it, playing.
function playAt1x(ms) {
  if (S.speed !== 1) setSpeed(1);
  seek(ms, true);
  if (!S.playing) setPlaying(true);
}
// Fast (or backwards) playback and a click on the picture: normal speed, from
// about a second of watching earlier, since what caught the eye has gone by
// (16 s at 16x; at most a minute). Returns whether it did.
const CATCH_MS = 1000, CATCH_MAX = 60000;
const isFast = () => S.on && S.playing && !S.live && (S.speed > 1 || S.speed < 0);
function clickSlow() {
  if (!isFast()) return false;
  const sp = S.speed;
  const back = Math.min(CATCH_MAX, Math.abs(sp) * CATCH_MS);
  setSpeed(1);
  seek(S.playhead - Math.sign(sp) * back, true);
  const speed = (sp < 0 ? '-' : '') + Math.abs(sp) + 'x', s = Math.round(back / 1000);
  note(sp > 0 ? t('livetl.slowed_back', '{speed} to 1x, from {s} s earlier', { speed, s }) : t('livetl.slowed_on', '{speed} to 1x, from {s} s later', { speed, s }));
  return true;
}

// ---------- where the date sits ----------
// By the range buttons (1h 6h 24h 7d) in the second row; at middle widths (a
// tablet upright, a narrow window) the first row's buttons wrap and leave room
// on the left of their second line, so the date goes there instead.
const MID = window.matchMedia('(min-width: 641px) and (max-width: 1023px)');
// (Not a phone on its side: its rows are single scrolling lines.)
const SIDEWAYS = window.matchMedia('(max-height: 500px) and (pointer: coarse)');
function placeDay() {
  const day = $('tlDay');
  if (!day) return;
  const bar = MID.matches && !SIDEWAYS.matches ? document.querySelector('#tlDock .tlbar:not(.tlbar2)') : document.querySelector('#tlDock .tlbar2');
  const right = bar && bar.querySelector(':scope > .tlright');
  if (right && day.nextElementSibling !== right) bar.insertBefore(day, right);
}
MID.addEventListener('change', placeDay);
SIDEWAYS.addEventListener('change', placeDay);

// The clock is the Go to box too: back to showing the time.
function gotoShut() {
  const box = $('tlGoto'), clk = $('tlClock');
  if (box) box.hidden = true;
  if (clk) clk.hidden = false;
}
// Clicks that slowed fast playback down (they do nothing else).
const slowedBy = new WeakSet();

// ---------- day before / after ----------
const sameDay = (a, b) => new Date(a).toDateString() === new Date(b).toDateString();
// The same time of day on the day before or after (a calendar day, so a
// clock change is kept), with the strip zoomed as it was.
function dayStep(dir) {
  const head = S.live ? Date.now() : S.playhead;
  if (dir > 0 && sameDay(head, Date.now())) { note(t('livetl.already_today', 'Already today')); return; }
  const d = new Date(head);
  d.setDate(d.getDate() + dir);
  // (From yesterday evening, the same time today may not have come yet: now, then.)
  const ms = Math.min(d.getTime(), Date.now()), delta = ms - head;
  setView(S.view.from + delta, S.view.to + delta);
  S.headVisible = true;
  seek(ms, true);
}
function dayButtons() {
  const n = $('tlDayNext');
  if (n) n.disabled = S.live || sameDay(S.playhead, Date.now());
}

// ---------- playhead / clock ----------
function setPlayhead(ms) {
  leaveLive();
  S.lastStep = null;   // (stepAlert sets it again after its own seek)
  S.jumpAt = performance.now();
  S.jumpN = (S.jumpN || 0) + 1;
  // (A stall before the jump says nothing about the new moment: its wait,
  // and the count towards it, are dropped. A failed load's wait stays.)
  players.forEach(p => { if (p.stallUntil && p.failUntil === p.stallUntil) p.failUntil = 0; p.stallAt = 0; p.stallUntil = 0; });
  S.playhead = Math.max(0, Math.min(Math.round(ms), Date.now()));
  S.anchorHead = S.playhead; S.anchorWall = performance.now();
}
function setPlaying(on) {
  // Pausing live: still on the last recorded moment.
  if (!on && S.live) { leaveLive(); S.playhead = Date.now() - LIVE_EDGE_MS; }
  S.playing = on;
  S.anchorHead = S.playhead; S.anchorWall = performance.now();
  updateControls();
  wake();
  syncAll();
}
function setSpeed(x) {
  if (SND.on && soundSpeedOk() && !(x > 0 && x <= SOUND_MAX_RATE)) note(t('livetl.sound_limit', 'No sound above {max}x or backwards', { max: SOUND_MAX_RATE }));
  if (S.live && x !== 1) {
    leaveLive();
    S.playhead = Date.now() - LIVE_EDGE_MS;
    // Backwards: from the newest saved moment (what is not saved yet was
    // just seen live), so recorded video plays at once.
    const last = x < 0 ? newestSaved() : null;
    if (last !== null) S.playhead = Math.min(S.playhead, last - 500);
  }
  S.speed = x; S.anchorHead = S.playhead; S.anchorWall = performance.now(); updateControls(); syncAll(); }

function note(text) {
  const n = $('tlNote');
  if (!n) return;
  n.textContent = text;
  clearTimeout(S.noteTimer);
  S.noteTimer = setTimeout(() => { n.textContent = ''; }, 2200);
}

// Jump the playhead; recenter the strip when the target is not comfortably visible.
function seek(ms, ensure) {
  // At (or past) the live line: live.
  if (ms >= Date.now() - LIVE_EDGE_MS && S.playing) { goLive(); draw(); return; }
  setPlayhead(ms);
  const w = S.view.to - S.view.from;
  if (ensure && (S.playhead < S.view.from + w * 0.06 || S.playhead > S.view.to - w * 0.06)) {
    // (Through setView, like every other view change: the same limits, so the
    // strip never jumps later when it is first dragged or zoomed.)
    setView(S.playhead - w * 0.4, S.playhead + w * 0.6);
  }
  draw();
  syncAll();
}

// ---------- strip ----------
function setView(from, to) {
  let w = to - from;
  if (w < MIN_VIEW) { const c = (from + to) / 2; from = c - MIN_VIEW / 2; w = MIN_VIEW; }
  if (w > MAX_VIEW) { const c = (from + to) / 2; from = c - MAX_VIEW / 2; w = MAX_VIEW; }
  const limit = Date.now() + w * 0.1;
  if (from + w > limit) from = limit - w;
  if (from < 0) from = 0;
  S.view = { from, to: from + w };
  draw();
  scheduleFetch();
}
// A view change the user made (drag, wheel, pinch): the playhead is only
// followed again once it is back on screen.
function userView(from, to) {
  setView(from, to);
  S.headVisible = S.playhead >= S.view.from && S.playhead <= S.view.to;
}

function zoomAt(ms, factor) {
  const { from, to } = S.view;
  const w = Math.max(MIN_VIEW, Math.min(MAX_VIEW, (to - from) * factor));
  const frac = (ms - from) / (to - from);
  userView(ms - frac * w, ms - frac * w + w);
}

const STEPS = [1e3, 2e3, 5e3, 10e3, 15e3, 30e3, 60e3, 120e3, 300e3, 600e3, 900e3, 1800e3, 3600e3, 7200e3, 10800e3, 21600e3, 43200e3, 86400e3, 172800e3];
const MONTHS = [t('livetl.month_jan', 'Jan'), t('livetl.month_feb', 'Feb'), t('livetl.month_mar', 'Mar'), t('livetl.month_apr', 'Apr'), t('livetl.month_may', 'May'), t('livetl.month_jun', 'Jun'), t('livetl.month_jul', 'Jul'), t('livetl.month_aug', 'Aug'), t('livetl.month_sep', 'Sep'), t('livetl.month_oct', 'Oct'), t('livetl.month_nov', 'Nov'), t('livetl.month_dec', 'Dec')];
// Times on the timeline follow the user's clock choice (12 or 24 hour, or the language's own), like
// the header clock; the default options are the header's (hour, minutes, seconds).
const clockSec = (d) => d.toLocaleTimeString();
// The playback position with its date ("Nov 19, 2026, 8:30:56 AM").
const clockPos = (d) => fmtWhen(d.getTime());
const clockMin = (d) => d.toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' });
// About 7 px a character, plus room on both sides: ticks are never closer than their own labels.
const SAMPLE = new Date(2026, 0, 1, 10, 45, 30);
const TICK_GAP = { sec: Math.max(74, clockSec(SAMPLE).length * 7 + 16), min: Math.max(74, clockMin(SAMPLE).length * 7 + 16) };
function ticksHtml(W) {
  const { from, to } = S.view;
  const ppm = W / (to - from);
  let step = STEPS[STEPS.length - 1];
  for (const s of STEPS) if (s * ppm >= (s < 60e3 ? TICK_GAP.sec : TICK_GAP.min)) { step = s; break; }
  const off = new Date(from).getTimezoneOffset() * 60000;
  // Where the "Live" word is (beside the now line, to its left near the
  // right end, as drawNow places it): a tick's time never runs into it.
  const nowX = (Date.now() - from) * ppm;
  const liveAt = nowX < 0 || nowX > W ? null : (nowX > W - 56 ? [nowX - 48, nowX + 2] : [nowX - 2, nowX + 48]);
  let html = '';
  for (let t = Math.ceil((from - off) / step) * step + off; t <= to; t += step) {
    const d = new Date(t);
    const mid = d.getHours() === 0 && d.getMinutes() === 0;
    const x = (t - from) * ppm;
    let lab = mid ? MONTHS[d.getMonth()] + ' ' + d.getDate()
      : (step < 60e3 ? clockSec(d) : clockMin(d));
    // (The time starts 4 px right of its line; about 7 px a character.)
    if (liveAt && x + 4 < liveAt[1] && x + 8 + lab.length * 7 > liveAt[0]) lab = '';
    html += '<span class="tlt' + (mid ? ' day' : '') + '" style="left:' + x.toFixed(1) + 'px">' + lab + '</span>';
  }
  return html;
}

// The shown cameras that have recordings here (another server's stay there).
function coverCams() {
  return shownNames().filter(n => { const c = (state.cams || []).find(x => x.name === n); return !(c && c.remote); });
}
// One shared recording bar. Solid where every shown camera recorded, hatched
// where only some did (hover names the others), empty where none did.
function spansHtml(W) {
  const { from, to } = S.view;
  const ppm = W / (to - from);
  const tails = [], ev = [];
  const now = Date.now();
  const cams = coverCams(), M = cams.length;
  cams.forEach((n, ci) => {
    const sp = D.spans[n] || [];
    const list = [];
    for (const s of sp) if (s[1] >= from && s[0] <= to) list.push([s[0], s[1]]);
    // Still recording: the part being written (listed once it is saved)
    // runs on to now, fading to yellow.
    const last = sp[sp.length - 1];
    if (last && recordingNow(n, last[1], now) && last[1] < now && now >= from && last[1] <= to) { tails.push([last[1], now]); list.push([last[1], now]); }
    for (const [a, b] of mergeSpans(list)) { ev.push([a, 1, ci]); ev.push([b, -1, ci]); }
  });
  ev.sort((x, y) => x[0] - y[0] || y[1] - x[1]);
  const on = new Set(), segs = [];
  let prev = null;
  for (const [t, d, ci] of ev) {
    if (prev !== null && t > prev && on.size) {
      const full = on.size >= M;
      const miss = full ? [] : cams.filter((n, i) => !on.has(i));
      const last = segs[segs.length - 1];
      const key = miss.join('\n');
      if (last && last.key === key && (prev - last.b) * ppm < 1.5) last.b = t; else segs.push({ a: prev, b: t, full, miss, key });
    }
    if (d > 0) on.add(ci); else on.delete(ci);
    prev = t;
  }
  S.covSegs = [];
  let html = '';
  for (const g of segs) {
    const x0 = (g.a - from) * ppm, x1 = (g.b - from) * ppm;
    const w = Math.max(g.full ? 1.5 : 3, x1 - x0);
    if (g.full) html += '<i class="full" style="left:' + x0.toFixed(1) + 'px;width:' + w.toFixed(1) + 'px"></i>';
    else { S.covSegs.push(g); html += '<i class="part" data-p="' + (S.covSegs.length - 1) + '" style="left:' + x0.toFixed(1) + 'px;width:' + w.toFixed(1) + 'px"></i>'; }
  }
  S.covM = M;
  // Stretches copied from a camera's own card: a thin amber line under the bar.
  for (const n of cams) for (const s of (D.card[n] || [])) {
    if (s[1] < from || s[0] > to) continue;
    const x0 = (Math.max(s[0], from) - from) * ppm, x1 = (Math.min(s[1], to) - from) * ppm;
    html += '<i class="card" title="' + t('livetl.from_card_title', '{name}: from the camera\'s card', { name: esc(n) }) + '" style="left:' + x0.toFixed(1) + 'px;width:' + Math.max(3, x1 - x0).toFixed(1) + 'px"></i>';
  }
  // (The recording-now end stays visible when zoomed out: at least 8 px,
  // ending at now.)
  let cur = null;
  const flush = () => { if (cur) { const w = Math.max(8, cur[1] - cur[0]); html += '<i class="tail" title="' + t('livetl.recording_now', 'Recording now (still being saved)') + '" style="left:' + (cur[1] - w).toFixed(1) + 'px;width:' + w.toFixed(1) + 'px"></i>'; } };
  for (const [a, b] of mergeSpans(tails)) {
    const x0 = (a - from) * ppm, x1 = (b - from) * ppm;
    if (cur && x0 - cur[1] < 1.5) cur[1] = Math.max(cur[1], x1); else { flush(); cur = [x0, x1]; }
  }
  flush();
  S.hasTail = tails.length > 0;
  return html;
}

function groupEvents() {
  const names = new Set(shownNames());
  const { from, to } = S.view;
  const W = $('tlArea').clientWidth || 1;
  const ppm = W / (to - from);
  const evs = D.ev.filter(e => names.has(e.camera) && passes(e) && e.end * 1000 >= from - 60000 && e.start * 1000 <= to + 60000)
    .sort((a, b) => a.start - b.start);
  const groups = [];
  for (const e of evs) {
    const x = (e.start * 1000 - from) * ppm;
    const g = groups[groups.length - 1];
    if (g && x - g.x < CLUSTER_PX) g.evs.push(e); else groups.push({ x, evs: [e] });
  }
  for (const g of groups) {
    let best = 'other';
    for (const e of g.evs) { const k = kindOf(e); if (KINDS[k].rank > KINDS[best].rank) best = k; }
    g.kind = best;
    g.n = g.evs.reduce((s, e) => s + (e.n || 1), 0);
    g.t0 = g.evs[0].start * 1000;
    g.t1 = Math.max(...g.evs.map(e => e.end * 1000));
  }
  return groups;
}

// What a mark says: the object itself for a single event ("Car", "Truck"), else its kind.
function markWord(g) {
  if (g.n === 1 && g.evs.length === 1) {
    const o = (g.evs[0].objects || []).find(x => x && x !== 'unusual' && !x.includes(':') && x.length <= 12 && kindOf({ objects: [x] }) === g.kind);
    if (o) { const nm = objName(o); return nm.charAt(0).toUpperCase() + nm.slice(1); }
  }
  return KINDS[g.kind].label;
}

let drawQueued = false;
function draw() {
  if (!S.on || drawQueued) return;
  drawQueued = true;
  requestAnimationFrame(() => { drawQueued = false; drawNow(); });
}
function drawNow() {
  const area = $('tlArea');
  if (!S.on || !area) return;
  const W = area.clientWidth;
  if (!W) return;
  const { from, to } = S.view;
  const ppm = W / (to - from);
  $('tlTicks').innerHTML = ticksHtml(W);
  wantStrips();
  $('tlSpans').innerHTML = spansHtml(W);
  // Signal lanes under the alerts: a door, an alarm, a camera's input.
  // (A signal made by a camera shows under that camera only; the rest under all.)
  const shown = new Set(shownNames());
  const lanes = (D.sigAll || []).filter(g => !g.camera || shown.has(g.camera)).slice(0, SIG_MAX);
  // (The strip's own height comes from the page style: shorter on a phone on its side.)
  const base = parseFloat(getComputedStyle(area).getPropertyValue('--tl-h')) || 96;
  const sh = base + lanes.length * SIG_LANE + (lanes.length ? 4 : 0);
  if (area.style.height !== sh + 'px') { area.style.height = sh + 'px'; trackDockHeight(); }
  // The playhead's time bubble sits above the lanes, clear of their names.
  area.style.setProperty('--tl-sig', (sh - base) + 'px');
  $('tlSigs').innerHTML = lanes.map((g, i) => {
    const top = base + i * SIG_LANE;
    const bars = g.spans.filter(sp => sp[1] >= from && sp[0] <= to).map(sp => {
      const x0 = Math.max(0, (sp[0] - from) * ppm), x1 = Math.min(W, (sp[1] - from) * ppm);
      return '<i style="left:' + x0.toFixed(1) + 'px;width:' + Math.max(2, x1 - x0).toFixed(1) + 'px" title="' + t('livetl.sig_title', '{name}: on {from} to {to}', { name: esc(g.name), from: new Date(sp[0]).toLocaleTimeString(), to: new Date(sp[1]).toLocaleTimeString() }) + '"></i>';
    }).join('');
    return '<div class="tlsig' + (g.on ? ' on' : '') + '" style="top:' + top + 'px">' + bars + '<span>' + esc(g.name) + '</span></div>';
  }).join('');
  S.groups = groupEvents();
  $('tlMarks').innerHTML = S.groups.map((g, i) => {
    const k = KINDS[g.kind];
    const dur = Math.max(2, Math.min(60, (g.t1 - g.t0) * ppm));
    const word = markWord(g);
    const label = g.n > 1 ? t('livetl.mark_label_n', '{n} {n, plural, one {alert} other {alerts}}, {word} at {time}', { n: g.n, word, time: new Date(g.t0).toLocaleTimeString() }) : t('livetl.mark_label', '{word} at {time}', { word, time: new Date(g.t0).toLocaleTimeString() });
    // The word shows when it fits before the next mark (or the end of the strip).
    // (The "now" line is an end too: a word never runs into it.)
    const nowPx = (Date.now() - from) * ppm;
    const room = Math.min(i + 1 < S.groups.length ? S.groups[i + 1].x : W + 12, nowPx > g.x ? nowPx - 6 : Infinity) - g.x;
    const fits = room >= 34 + word.length * 7.5 + (g.n > 1 ? 12 : 0);
    return '<button class="tlm k-' + g.kind + (fits ? ' wd' : '') + '" data-g="' + i + '" style="left:' + g.x.toFixed(1) + 'px" aria-label="' + esc(label) + '">' +
      kIcon(g.kind) + (fits ? '<span>' + esc(word) + '</span>' : '') + (g.n > 1 ? '<b>' + (g.n > 99 ? '99+' : g.n) + '</b>' : '') +
      '<u style="width:' + dur.toFixed(1) + 'px"></u></button>';
  }).join('');
  $('tlBms').innerHTML = Bm.marksHtml(from, to, W, new Set(shownNames()));
  const nowX = (Date.now() - from) * ppm;
  const nl = $('tlNow');
  nl.hidden = nowX < 0 || nowX > W;
  nl.style.left = nowX + 'px';
  // Near the right end of the strip the word goes to the left of the line, so it is never cut off
  // (how near: the word's width, which differs between languages).
  // (Measured once per word, not on every redraw: it forces a layout.)
  // (Keyed by the Text size too: it changes the word's width without a reload.)
  const word = (nl.firstChild ? nl.firstChild.textContent : '') + '|' + (document.documentElement.dataset.text || '');
  if (nl.dataset.w === undefined || nl.dataset.word !== word || nl.dataset.w === '0') { nl.dataset.word = word; nl.dataset.w = String((nl.firstChild && nl.firstChild.offsetWidth) || 0); }
  nl.classList.toggle('flip', nowX > W - (+nl.dataset.w || 40) - 16);
  updateRange();
  markChips();
  drawDets();
  updateHead();
}

function updateHead() {
  const area = $('tlArea');
  if (!S.on || !area) return;
  const W = area.clientWidth;
  const { from, to } = S.view;
  const x = (S.playhead - from) / (to - from) * W;
  const ph = $('tlHead');
  ph.hidden = x < -2 || x > W + 2;
  ph.style.left = x + 'px';
  const sec = Math.floor(S.playhead / 1000);
  if (sec !== S.lastSec) {
    S.lastSec = sec;
    const d = new Date(S.playhead);
    $('tlClock').textContent = (S.live ? t('livetl.live', 'Live') + ' · ' : '') + clockPos(d);
    $('tlHeadT').textContent = clockSec(d);
    dayButtons();
    detsFocus(false);
    const gt = $('tlGoto');
    if (gt && document.activeElement !== gt) gt.value = toLocalSec(S.playhead);
  }
  // The time bubble stays inside the strip.
  const hb = $('tlHeadT');
  hb.dataset.edge = x < 44 ? 'l' : x > W - 44 ? 'r' : '';
}
// YYYY-MM-DDTHH:MM:SS in local time (what datetime-local wants).
function toLocalSec(ms) {
  const d = new Date(ms);
  return d.getFullYear() + '-' + pad2(d.getMonth() + 1) + '-' + pad2(d.getDate()) + 'T' + pad2(d.getHours()) + ':' + pad2(d.getMinutes()) + ':' + pad2(d.getSeconds());
}

// Runs every frame while the mode is on (cheap when nothing moves).
function loop() {
  if (!S.on) return;
  requestAnimationFrame(loop);
  if (!isActive('live') || document.hidden) return;
  if (S.playing && !S.scrubbing) {
    if (S.live) S.playhead = Date.now();
    else {
      S.playhead = S.anchorHead + (performance.now() - S.anchorWall) * S.speed;
      if (S.playhead >= Date.now() - LIVE_EDGE_MS) goLive();
    }
    const { from, to } = S.view, w = to - from;
    const vis = S.playhead >= from && S.playhead <= to;
    // Follow only when playback carries the playhead off the right edge (it
    // was on screen a moment ago); never after the user moved the strip away
    // from it (userView), or the strip would leap back under their pointer.
    if (S.headVisible && !vis && S.playhead > to) setView(S.playhead - w * 0.25, S.playhead + w * 0.75);   // follow
    else if (S.headVisible && !vis && S.playhead < from) setView(S.playhead - w * 0.75, S.playhead + w * 0.25);   // follow backwards
    else S.headVisible = vis;
    updateHead();
  }
  const t = performance.now();
  // Boxes follow the picture smoothly while playing.
  if (S.boxes && S.playing && t - (S.boxesDrawn || 0) > 66) { S.boxesDrawn = t; players.forEach(drawBoxes); }
  // The recording-now end of the bar grows with the clock.
  if (S.hasTail && t - (S.tailDrawn || 0) > 1000) {
    S.tailDrawn = t;
    const W = $('tlArea').clientWidth || 1;
    $('tlSpans').innerHTML = spansHtml(W);
  }
}

// ---------- pointer interaction ----------
function msAt(clientX) {
  const r = $('tlArea').getBoundingClientRect();
  return S.view.from + (clientX - r.left) / r.width * (S.view.to - S.view.from);
}

// Camera the strip previews: the one shown alone, else the selected one, else
// the first shown (own cameras only: another server's recordings stay there).
function previewCam() {
  const ids = [S.solo, Live.getSelected()].concat(S.shown || []);
  for (const id of ids) {
    const c = id != null ? camFromId(id) : null;
    if (c && !c.remote) return c.name;
  }
  return null;
}

function previewAt(clientX) {
  const cam = previewCam();
  const ms = msAt(clientX);
  if (!cam || ms > Date.now() || !recorded(cam, ms)) { hidePreview(); return; }
  const r = $('tlArea').getBoundingClientRect();
  const f = stripFrame(cam, ms);
  if (f) showPreviewFrame(cam, ms, clientX, r.top, f);
  else showPreview(cam, ms, clientX, r.top);
}

// Strip gestures (what NVR timelines have taught people to expect):
// - click anywhere = play from exactly there (a little hand movement is fine)
// - press and drag on the strip = scrub: the playhead and video follow, with a
//   picture of the moment above the pointer; playback resumes on release
// - drag the time ruler along the top (or scroll sideways, or two fingers on
//   a phone) = move the strip; the wheel or a pinch zooms
// - alert markers have their own row and play their alert when clicked
function initPointer() {
  const area = $('tlArea');
  area.addEventListener('pointerleave', () => { if (!S.scrubbing) hidePreview(); hideCovTip(); });
  initRange();
  const ptrs = new Map();
  let g = null;
  let lastSync = 0;
  const RULER = 22;   // px: the time ruler at the top of the strip
  const slack = (e) => (e.pointerType === 'touch' ? 10 : 6);
  const startPinch = () => {
    const [a, b] = [...ptrs.values()];
    g = { mode: 'pinch', d0: Math.max(20, Math.abs(a.x - b.x)), view0: { ...S.view }, moved: true };
  };
  // Scrubbing: the playhead follows at once, the videos a few times a second.
  let restTimer = 0, lastStripLook = 0;
  const scrubTo = (x, force) => {
    setPlayhead(msAt(x));
    updateHead();
    previewAt(x);
    S.scrubMoved = performance.now();
    players.forEach(p => {
      // The video already showing about this moment stays (sharp).
      if (!picMode(p) && sharpNow(p)) { p.cv.hidden = true; return; }
      // A sharp picture of another moment gives way to the strip at once
      // (one camera on screen: one about as near as the strip's pictures stays).
      const rec = recorded(p.cam.name, S.playhead), keep = !picMode(p) && sharpDrag() && rec;
      if (p.pic && p.pic.shownFor !== null && (!rec || Math.abs(p.pic.shownFor - S.playhead) >= (keep ? sharpMs(p) : 1000))) p.pic.cv.hidden = true;
      else if (keep && p.pic && p.pic.drawn && !p.pic.cv.hidden) { p.cv.hidden = true; p.msg.hidden = true; return; }
      if (drawStrip(p, S.playhead)) p.msg.hidden = true;
      // Nothing to show here (a gap, no strip yet): the tile says so now.
      else if (p.shownIdx < 0 && (!p.pic || p.pic.cv.hidden) && p.msg.hidden) tickPlayer(p);
    });
    // Dragging near the live edge: the strip's newest block is made again
    // (loadStrips allows it every 20 s), looked at about once a second.
    if (S.playhead >= Date.now() - 180000 && performance.now() - lastStripLook > 1000) { lastStripLook = performance.now(); loadStrips(); }
    clearTimeout(restTimer);
    restTimer = setTimeout(() => { if (S.scrubbing) syncAll(); }, SCRUB_REST_MS + 20);
    const now = performance.now();
    if (force || now - lastSync > 150) { lastSync = now; syncAll(); }
  };
  area.addEventListener('pointerdown', (e) => {
    if (e.target.closest('.tlm, .tlbm, .tlrh, .tlexp') || e.button > 0) return;
    try { area.setPointerCapture(e.pointerId); } catch (err) { /* synthetic pointer */ }
    ptrs.set(e.pointerId, { x: e.clientX });
    if (ptrs.size === 2) { if (S.scrubbing) { S.scrubbing = false; } startPinch(); return; }
    const onRuler = e.clientY - area.getBoundingClientRect().top < RULER;
    hideCovTip(); closePop();
    // Shift + drag: select a range to export.
    if (e.shiftKey && !onRuler) { g = { mode: 'range', startX: e.clientX, t0: Math.min(Date.now(), msAt(e.clientX)), moved: false }; hidePreview(); return; }
    g = { mode: onRuler ? 'ruler' : 'press', startX: e.clientX, view0: { ...S.view }, moved: false, resume: S.playing };
    hideTip();
  });
  area.addEventListener('pointermove', (e) => {
    // Hovering (mouse, nothing pressed): picture of that moment.
    if (!ptrs.size && e.pointerType === 'mouse') {
      const onRuler = e.clientY - area.getBoundingClientRect().top < RULER;
      area.classList.toggle('ruler', onRuler);
      if (e.target.closest('.tlm, .tlbm, .tlrh, .tlexp')) hidePreview(); else previewAt(e.clientX);
      return;
    }
    if (!ptrs.has(e.pointerId)) return;
    ptrs.get(e.pointerId).x = e.clientX;
    if (!g) return;
    const r = area.getBoundingClientRect();
    if (g.mode === 'pinch' && ptrs.size === 2) {
      const [a, b] = [...ptrs.values()];
      const w0 = g.view0.to - g.view0.from;
      const w = Math.max(MIN_VIEW, Math.min(MAX_VIEW, w0 * g.d0 / Math.max(20, Math.abs(a.x - b.x))));
      const mid = (a.x + b.x) / 2;
      const frac = (mid - r.left) / r.width;
      // keep the time that was under the fingers' midpoint at the start under them now
      if (g.anchor === undefined) g.anchor = g.view0.from + ((g.mid0 = mid) - r.left) / r.width * w0;
      userView(g.anchor - frac * w, g.anchor - frac * w + w);
      return;
    }
    const far = Math.abs(e.clientX - g.startX) > slack(e);
    if (g.mode === 'range') {
      if (far || g.moved) {
        g.moved = true;
        const t1 = Math.min(Date.now(), msAt(e.clientX));
        setRange(Math.min(g.t0, t1), Math.max(g.t0, t1));
      }
      return;
    }
    if (g.mode === 'press' && far) { g.mode = 'scrub'; g.moved = true; S.scrubbing = true; area.classList.add('scrub'); }
    if (g.mode === 'ruler' && far) { g.mode = 'pan'; g.moved = true; area.classList.add('pan'); hidePreview(); }
    if (g.mode === 'scrub') { scrubTo(e.clientX, false); return; }
    if (g.mode === 'pan') {
      const w0 = g.view0.to - g.view0.from;
      const dt = (e.clientX - g.startX) / r.width * w0;
      userView(g.view0.from - dt, g.view0.to - dt);
    }
  });
  const end = (e) => {
    if (!ptrs.has(e.pointerId)) return;
    ptrs.delete(e.pointerId);
    if (ptrs.size === 1 && g && g.mode === 'pinch') {   // continue as a pan with the remaining finger
      const only = [...ptrs.values()][0];
      g = { mode: 'pan', startX: only.x, view0: { ...S.view }, moved: true };
      return;
    }
    if (ptrs.size) return;
    area.classList.remove('pan', 'scrub');
    // A click (press and release without really moving): exactly there.
    if (g && (g.mode === 'press' || g.mode === 'ruler') && !g.moved && e.type === 'pointerup') { seek(msAt(e.clientX), false); }
    if (g && g.mode === 'scrub') { scrubTo(e.clientX, true); S.scrubbing = false; if (S.playhead >= Date.now() - LIVE_EDGE_MS && S.playing) goLive(); else { setPlayhead(S.playhead); syncAll(); } }
    if (e.pointerType !== 'mouse') hidePreview();
    g = null;
  };
  area.addEventListener('pointerup', end);
  area.addEventListener('pointercancel', end);
  area.addEventListener('wheel', (e) => {
    e.preventDefault();
    if (Math.abs(e.deltaX) > Math.abs(e.deltaY)) {
      const w = S.view.to - S.view.from;
      userView(S.view.from + e.deltaX / area.clientWidth * w, S.view.to + e.deltaX / area.clientWidth * w);
    } else {
      zoomAt(msAt(e.clientX), Math.exp(e.deltaY * (e.deltaMode ? 0.05 : 0.0016)));
    }
  }, { passive: false });
}

// ---------- marker tooltip / clicks ----------
let tipEl = null, tipTimer = 0;
function hideTip() { clearTimeout(tipTimer); if (tipEl) tipEl.hidden = true; }
function showTip(btn) {
  const g = S.groups[+btn.dataset.g];
  if (!g) return;
  const e = g.evs[0];
  const day = (ms) => { const d = new Date(ms); return d.toDateString() === new Date().toDateString() ? d.toLocaleTimeString() : d.toLocaleString(); };
  let h = '';
  if (e.thumb) h += '<img src="/api/events/' + enc(e.id) + '/thumb" alt="" loading="lazy">';
  if (g.n === 1) {
    const objs = (e.objects || []).length ? e.objects.map(objName).join(', ') : t('livetl.unrecognized', 'unrecognized');
    h += '<div class="tt1">' + ic(KINDS[g.kind].ic) + '<b>' + KINDS[g.kind].label + '</b></div><div>' + esc(day(e.start * 1000)) + '</div><div class="tm">' + esc(e.camera) + ' · ' + esc(objs) + '</div>';
  } else {
    h += '<div class="tt1"><b>' + t('livetl.n_alerts', '{n} {n, plural, one {alert} other {alerts}}', { n: g.n }) + '</b></div><div>' + esc(day(g.t0)) + '</div>';
    h += g.evs.slice(0, 4).map(x => '<div class="tm">' + esc(new Date(x.start * 1000).toLocaleTimeString()) + ' · ' + esc(x.camera) + ' · ' + esc((x.objects || []).map(objName).join(', ') || t('livetl.alert_lc', 'alert')) + (x.n > 1 ? ' · ' + t('livetl.n_alerts', '{n} {n, plural, one {alert} other {alerts}}', { n: x.n }) : '') + '</div>').join('');
    const rest = g.n - g.evs.slice(0, 4).reduce((s, x) => s + (x.n || 1), 0);
    if (rest > 0) h += '<div class="tm">' + t('livetl.more_zoom', 'and {n} more (zoom in)', { n: rest }) + '</div>';
  }
  if (!tipEl) { tipEl = document.createElement('div'); tipEl.className = 'tltip'; tipEl.setAttribute('role', 'tooltip'); document.body.appendChild(tipEl); }
  tipEl.innerHTML = h;
  tipEl.hidden = false;
  // Always above the strip, growing upwards (never over the timeline, so
  // the pointer can keep moving along it): anchored by its bottom edge, and
  // the picture shrinks when there is little room above.
  const area = $('tlArea');
  const top = Math.min(btn.getBoundingClientRect().top, area ? area.getBoundingClientRect().top : Infinity);
  const room = Math.max(40, top - 14);
  const pic = tipEl.querySelector('img');
  if (pic) { pic.style.maxHeight = ''; const extra = tipEl.offsetHeight - room; if (extra > 0) pic.style.maxHeight = Math.max(0, pic.offsetHeight - extra) + 'px'; if (pic.style.maxHeight === '0px') pic.hidden = true; }
  const r = btn.getBoundingClientRect(), tw = tipEl.offsetWidth;
  tipEl.style.left = Math.max(6, Math.min(window.innerWidth - tw - 6, r.left + r.width / 2 - tw / 2)) + 'px';
  tipEl.style.top = 'auto';
  tipEl.style.bottom = (window.innerHeight - top + 8) + 'px';
  tipEl.style.maxHeight = room + 'px';
}

function initMarkers() {
  const marks = $('tlMarks');
  marks.addEventListener('pointerover', (e) => { const b = e.target.closest('.tlm'); if (b && e.pointerType !== 'touch') showTip(b); });
  marks.addEventListener('pointerout', (e) => { if (e.target.closest('.tlm') && e.pointerType !== 'touch') hideTip(); });
  // Keyboard focus only: a tap focuses the mark too, and on a phone nothing
  // takes the focus away, so its preview stayed open over the controls.
  marks.addEventListener('focusin', (e) => { const b = e.target.closest('.tlm'); if (b && b.matches(':focus-visible')) showTip(b); });
  marks.addEventListener('focusout', hideTip);
  marks.addEventListener('click', (e) => {
    const b = e.target.closest('.tlm');
    if (!b) return;
    const g = S.groups[+b.dataset.g];
    if (!g) return;
    // Several alerts in one mark: zoom to fit them; already as close as it
    // goes (or zooming would not separate them): a list to pick from.
    if (g.n > 1) {
      const span = g.t1 - g.t0, w = S.view.to - S.view.from;
      const target = Math.max(MIN_VIEW, span * 1.8 + 4000);
      if (w > MIN_VIEW * 1.05 && target < w * 0.85) {
        hideTip();
        const c = (g.t0 + g.t1) / 2;
        userView(c - target / 2, c + target / 2);
        return;
      }
      hideTip();
      openPop(b, g);
      return;
    }
    showTip(b);
    clearTimeout(tipTimer); tipTimer = setTimeout(hideTip, 3500);
    // Play the (first) alert at normal speed; never move or zoom the strip under the pointer.
    if (S.speed !== 1) setSpeed(1);
    seek(landing(g.evs[0]), false);
  });
  // Hatched stretches of the recording bar: which cameras did not record.
  const sp = $('tlSpans');
  sp.addEventListener('pointerover', (e) => { const i = e.target.closest && e.target.closest('i.part'); if (i && e.pointerType !== 'touch') showCovTip(i, e.clientX); });
  sp.addEventListener('pointermove', (e) => { const i = e.target.closest && e.target.closest('i.part'); if (i && e.pointerType !== 'touch' && covTip && !covTip.hidden) placeCovTip(e.clientX); });
  sp.addEventListener('pointerout', (e) => { if (e.target.closest && e.target.closest('i.part')) hideCovTip(); });
}

let covTip = null;
function showCovTip(i, x) {
  const g = (S.covSegs || [])[+i.dataset.p];
  if (!g) return;
  if (!covTip) { covTip = document.createElement('div'); covTip.className = 'tltip tlcov'; covTip.setAttribute('role', 'tooltip'); document.body.appendChild(covTip); }
  const M = S.covM || 0;
  covTip.innerHTML = '<div class="tt1"><b>' + t('livetl.cams_recorded', '{n} of {total} cameras recorded', { n: M - g.miss.length, total: M }) + '</b></div><div class="tm">' + t('livetl.no_recording_list', 'No recording: {names}', { names: g.miss.map(esc).join(', ') }) + '</div>';
  covTip.hidden = false;
  placeCovTip(x);
}
function placeCovTip(x) {
  const top = $('tlArea').getBoundingClientRect().top;
  const tw = covTip.offsetWidth;
  covTip.style.left = Math.max(6, Math.min(window.innerWidth - tw - 6, x - tw / 2)) + 'px';
  covTip.style.top = 'auto';
  covTip.style.bottom = (window.innerHeight - top + 8) + 'px';
}
function hideCovTip() { if (covTip) covTip.hidden = true; }

// ---------- alert list (a mark that cannot be zoomed apart) ----------
let popEl = null, popOff = null;
function closePop() {
  if (!popEl) return false;
  const was = !popEl.hidden;
  popEl.hidden = true;
  if (popOff) { document.removeEventListener('pointerdown', popOff, true); popOff = null; }
  return was;
}
function openPop(btn, g) {
  const rows = g.evs.slice(0, 60);
  if (!popEl) { popEl = document.createElement('div'); popEl.className = 'tlpop'; popEl.setAttribute('role', 'dialog'); popEl.setAttribute('aria-label', t('livetl.alerts_here', 'Alerts here')); document.body.appendChild(popEl); }
  const more = g.n - rows.reduce((a, x) => a + (x.n || 1), 0);
  popEl.innerHTML = '<div class="tlpoph">' + t('livetl.n_alerts', '{n} {n, plural, one {alert} other {alerts}}', { n: g.n }) + '</div>' + rows.map((e, i) => {
    const k = kindOf(e);
    return '<button type="button" class="tlpr k-' + k + '" data-i="' + i + '"><span class="tlpi">' + kIcon(k) + '</span><b>' + esc(new Date(e.start * 1000).toLocaleTimeString()) + '</b><span>' + esc(e.camera) + '</span><em>' + esc(KINDS[k].label + (e.n > 1 ? ' x' + e.n : '')) + '</em></button>';
  }).join('') + (more > 0 ? '<div class="tlpoph">' + t('livetl.and_more', 'and {more} more', { more }) + '</div>' : '');
  popEl.hidden = false;
  const top = Math.min(btn.getBoundingClientRect().top, $('tlArea').getBoundingClientRect().top);
  const r = btn.getBoundingClientRect(), pw = popEl.offsetWidth;
  popEl.style.left = Math.max(6, Math.min(window.innerWidth - pw - 6, r.left + r.width / 2 - pw / 2)) + 'px';
  popEl.style.bottom = (window.innerHeight - top + 8) + 'px';
  popEl.style.maxHeight = Math.max(120, top - 16) + 'px';
  popEl.onclick = (ev) => {
    const b = ev.target.closest('.tlpr');
    if (!b) return;
    const e = rows[+b.dataset.i];
    closePop();
    if (e) { if (S.speed !== 1) setSpeed(1); seek(landing(e), true); }
  };
  if (popOff) document.removeEventListener('pointerdown', popOff, true);
  popOff = (ev) => { if (!popEl.contains(ev.target) && !ev.target.closest('.tlm')) closePop(); };
  setTimeout(() => { if (popOff) document.addEventListener('pointerdown', popOff, true); }, 0);
  const first = popEl.querySelector('.tlpr');
  if (first && !('ontouchstart' in window)) first.focus({ preventScroll: true });
}

// ---------- range (mark in / out) and export ----------
const R = { a: null, b: null };
function rangeCams() { return coverCams(); }
function fmtDur(ms) {
  const t = Math.round(ms / 1000), h = Math.floor(t / 3600), m = Math.floor(t % 3600 / 60), s = t % 60;
  return h ? h + ':' + pad2(m) + ':' + pad2(s) : m + ':' + pad2(s);
}
function setRange(a, b) { R.a = a; R.b = b; updateRange(); }
function clearRange() {
  if (R.a === null && R.b === null) return false;
  R.a = R.b = null; updateRange();
  return true;
}
function markIn() {
  R.a = Math.round(S.playhead);
  if (R.b !== null && R.b <= R.a) R.b = null;
  updateRange(); note(t('livetl.range_start', 'Range start {time}', { time: clockSec(new Date(R.a)) }));
}
function markOut() {
  R.b = Math.round(S.playhead);
  if (R.a !== null && R.a >= R.b) R.a = null;
  updateRange(); note(t('livetl.range_end', 'Range end {time}', { time: clockSec(new Date(R.b)) }));
}
function updateRange() {
  const box = $('tlRange');
  if (!box) return;
  const W = $('tlArea').clientWidth || 1;
  const { from, to } = S.view, ppm = W / (to - from);
  const has = R.a !== null || R.b !== null;
  box.hidden = !has;
  const full = R.a !== null && R.b !== null;
  box.classList.toggle('half', has && !full);
  const exp = $('tlExport');
  exp.hidden = !full;
  $('tlClr').hidden = !has;
  if (!has) return;
  const a = R.a !== null ? R.a : R.b, b = R.b !== null ? R.b : R.a;
  const x0 = (a - from) * ppm, x1 = (b - from) * ppm;
  box.style.left = x0.toFixed(1) + 'px';
  box.style.width = Math.max(full ? 2 : 0, x1 - x0).toFixed(1) + 'px';
  if (full) {
    const n = rangeCams().length;
    exp.textContent = t('livetl.export', 'Export {dur} \u00b7 {n, plural, one {# camera} other {# cameras}}', { dur: fmtDur(b - a), n });
    // Centered over the visible part of the range, kept inside the strip.
    const vis0 = Math.max(0, x0), vis1 = Math.min(W, x1);
    const bw = exp.offsetWidth || 150;
    const c = vis1 > vis0 ? (vis0 + vis1) / 2 : x0;
    exp.style.left = Math.max(4, Math.min(W - bw - 4, c - bw / 2)).toFixed(0) + 'px';
  }
}
function initRange() {
  const area = $('tlArea');
  // Handles: drag either end.
  for (const h of area.querySelectorAll('.tlrh')) {
    h.addEventListener('pointerdown', (e) => {
      if (e.button > 0) return;
      e.preventDefault(); e.stopPropagation();
      try { h.setPointerCapture(e.pointerId); } catch (err) { /* synthetic */ }
      let which = h.dataset.w;
      hidePreview();
      const move = (ev) => {
        const t = Math.min(Date.now(), Math.max(0, Math.round(msAt(ev.clientX))));
        R[which] = t;
        if (R.a > R.b) { [R.a, R.b] = [R.b, R.a]; which = which === 'a' ? 'b' : 'a'; }
        updateRange();
      };
      const up = () => { h.removeEventListener('pointermove', move); h.removeEventListener('pointerup', up); h.removeEventListener('pointercancel', up); };
      h.addEventListener('pointermove', move); h.addEventListener('pointerup', up); h.addEventListener('pointercancel', up);
    });
  }
  $('tlExport').addEventListener('click', (e) => { e.stopPropagation(); exportRange(); });
}
// The saved MP4 is one camera: the dialog offers each shown camera and, with
// several shown, all of them (one file each).
function exportRange() {
  let a = R.a, b = R.b;
  if (a !== null && b === null && S.playhead > a + 500) b = Math.round(S.playhead);
  if (a === null || b === null || b <= a) { note(t('livetl.mark_range', 'Mark a range first: I and O, or Shift + drag')); return; }
  const cams = rangeCams();
  if (!cams.length) { note(t('livetl.no_cams', 'No cameras with recordings here')); return; }
  closePop();
  if (S.playing) setPlaying(false);
  exportDialog({ cams, camera: S.solo !== null ? (camFromId(S.solo) || {}).name : undefined, from: a, to: b });
}

// ---------- zoom presets / go to ----------
const CHIPS = [[t('livetl.chip_1h', '1h'), 3600e3], [t('livetl.chip_6h', '6h'), 6 * 3600e3], [t('livetl.chip_24h', '24h'), 86400e3], [t('livetl.chip_7d', '7d'), 7 * 86400e3]];
function viewWidth(w) {
  const now = Date.now();
  if (S.live || S.playhead > now - w * 0.1) userView(now - w * 0.85, now + w * 0.15);
  else userView(S.playhead - w * 0.4, S.playhead + w * 0.6);
}
function markChips() {
  const c = $('tlChips');
  if (!c) return;
  const w = S.view.to - S.view.from;
  for (const b of c.children) b.classList.toggle('on', Math.abs(w / (+b.dataset.ms) - 1) < 0.03);
}

// ---------- alert stepping ----------

// Alerts in one order for stepping: by landing, then by id (two cameras'
// alerts often start in the same second).
const stepOrder = (a, b) => landing(a) - landing(b) || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0);
// Where a keyset walk for a step starts: (start, id), every alert the step
// can take strictly beyond it in stepOrder ("" is before every id). `cur`:
// the alert stepped on from (null: from the playhead `head`). The bounds
// are those of stepAlert's `ok`, rounded outward (`ok` still decides).
function stepCursor(dir, head, cur) {
  const exact = cur && Number.isInteger(cur.start);
  if (dir < 0) {
    // Before `cur`, or landing before head - 1000 (an alert begun since it).
    if (exact && landing(cur) >= head - 1000) return { start: cur.start, id: cur.id };
    const hi = cur ? Math.max(landing(cur), head - 1000) : head - 1000;
    return { start: Math.floor((hi + LEAD) / 1000) + 1, id: '' };   // (start <= the second of hi)
  }
  if (exact) return { start: cur.start, id: cur.id };
  const lo = cur ? landing(cur) : head + 1000;
  return { start: Math.floor((lo + LEAD) / 1000), id: '' };          // (start >= the second of lo)
}
// The nearest alert the step `dir` from `from` (a landing time) that `ok`
// takes, from the server (outside the loaded range, or when the loaded
// marks are grouped by slot and would hide some).
// `key`: the cursor a keyset walk starts from (see stepCursor).
async function findOutside(dir, from, names, ok, key) {
  if (!names.length) return null;
  const set = new Set(names);
  const take = (e) => set.has(e.camera) && passes(e) && ok(e);
  if (key && (state.features || []).includes('events_keyset')) {
    // Pages in stepOrder from the cursor on (newest first going back): the
    // first alert taken is the nearest, however many lie between.
    const cams = '&cams=' + enc(JSON.stringify(names));
    let c = key;
    for (let k = 0; k < 40; k++) {
      const at = dir < 0 ? '&before=' + c.start + (c.id ? '&before_id=' + enc(c.id) : '') : '&after=' + c.start + (c.id ? '&after_id=' + enc(c.id) : '');
      const evs = (await api('/api/events?limit=500' + at + cams)).events || [];
      const hit = evs.find(take);
      if (hit) return hit;
      if (evs.length < 500) return null;
      const l = evs[evs.length - 1];
      // (A page that does not move on would come back the same.)
      if (dir * stepOrder(l, c) <= 0) return null;
      c = { start: l.start, id: l.id };
    }
    return null;
  }
  // (One camera: asked for by name; several as a list, unless a name holds
  // a comma, which the list would split: then they are filtered here.)
  const single = names.length === 1 ? '&camera=' + enc(names[0]) : names.some(n => n.includes(',')) ? '' : '&cameras=' + enc(names.join(','));
  const best = (xs) => xs.reduce((a, b) => ((dir < 0) === (stepOrder(a, b) > 0) ? a : b));
  if (dir < 0) {
    const until = Math.floor((from + LEAD) / 1000) + 1;
    for (let off = 0; off < 1000; off += 200) {
      const r = await api('/api/events?limit=200&offset=' + off + '&until=' + until + single);
      const evs = r.events || [];
      const hits = evs.filter(take);   // (newest first: the first page with any has the nearest)
      if (hits.length) return best(hits);
      if (evs.length < 200) return null;
    }
    return null;
  }
  const since = Math.floor((from + LEAD) / 1000) - 1;
  for (const span of [3600, 43200, 259200, 2592000, 34560000]) {
    let until = since + span, later = [];
    for (let k = 0; ; k++) {
      const r = await api('/api/events?limit=500&since=' + since + '&until=' + until + single);
      const evs = r.events || [];
      const hits = evs.filter(take);
      // (A narrower page's are nearer: kept in case the rest has none.)
      if (hits.length) later = hits;
      // Complete: not cut off, or it reaches back to `since` (an alert that
      // began before it, still running, can fill the page), or asked enough.
      if (evs.length < 500 || evs[evs.length - 1].start <= since || k >= 5) {
        if (later.length) return best(later);
        break;
      }
      // cut off (newest first): the nearest ones are missing; narrow to what we saw
      until = Math.min(...evs.map(e => e.start));
    }
  }
  return null;
}

async function stepAlert(dir) {
  if (S.stepBusy || !S.on) return;
  S.stepBusy = true;
  try {
    const names = shownNames();
    const set = new Set(names);
    // Soon after a step (within STEP_AGAIN_MS of where it landed, either way
    // the playhead has moved since, or paused), the next step goes on from
    // that alert in one fixed order (stepOrder), so alerts starting in the
    // same second or a moment apart are each reached, whatever the speed of
    // the presses; Previous also takes an alert begun since that the
    // playhead has passed. The alerts of the run landed on near here are not
    // landed on again (a step the other way: only the one just landed on).
    // Later (as in the app), a step is from the playhead as usual: Previous
    // then starts the alert being watched again.
    const last = S.lastStep, head = S.playhead;
    const active = !!last && Math.abs(head - last.at) < STEP_AGAIN_MS;
    const skip = active ? (last.dir === dir ? last.ids : [{ id: last.id, at: last.at }]) : [];
    const cur = active ? { start: (last.at + LEAD) / 1000, id: last.id } : null;
    const ok = (e) => !skip.some(x => x.id === e.id) && (dir < 0
      ? (active ? stepOrder(e, cur) < 0 || (landing(e) > last.at && landing(e) < head - 1000) : landing(e) < head - 1000)
      : (active ? stepOrder(e, cur) > 0 : landing(e) > head + 1000));
    let hit = null;
    // (The loaded marks, when they are each one alert and cover every
    // camera shown; zoomed out they are grouped by slot.)
    if (D.evRange && head >= D.evRange[0] && head <= D.evRange[1] && D.evBucket === 0 && !D.evMore && names.every(n => !n.includes(',') && D.evCams && D.evCams.has(n))) {
      const c = D.ev.filter(e => set.has(e.camera) && passes(e) && ok(e));
      if (c.length) hit = c.reduce((a, b) => ((dir < 0) === (stepOrder(a, b) > 0) ? a : b));
      // (Going back, an alert begun before the loaded range may not be the
      // nearest: one that ended just before it is not loaded. Ask then.)
      if (hit && dir < 0 && landing(hit) < D.evRange[0]) hit = null;
    }
    if (!hit) { try { hit = await findOutside(dir, dir < 0 ? Math.max(head, active ? last.at : head) : Math.min(head, active ? last.at : head), names, ok, stepCursor(dir, head, cur)); } catch (e) { hit = null; } }
    if (!hit) { const w = kindsOn.size ? [...kindsOn].map(k => KINDS[k].label.toLowerCase()).join('/') + ' ' : ''; note(dir < 0 ? t('livetl.no_earlier', 'No earlier {kinds}alert', { kinds: w }) : t('livetl.no_later', 'No later {kinds}alert', { kinds: w })); return; }
    seek(landing(hit), true);
    S.lastStep = { dir, id: hit.id, at: S.playhead, ids: skip.filter(x => Math.abs(x.at - S.playhead) < STEP_AGAIN_MS).concat({ id: hit.id, at: S.playhead }) };
    // zoom so the alert is not lost in a very wide view
    if (S.view.to - S.view.from > 6 * 3600000) { const c = S.playhead; setView(c - 1.5 * 3600000, c + 1.5 * 3600000); }
  } finally { S.stepBusy = false; }
}

// ---------- controls ----------
function buildDock() {
  const dock = $('tlDock');
  dock.innerHTML =
    '<div class="tldets" id="tlDets" role="group" aria-label="' + t('livetl.dets_label', 'Detections in view: click one to play it at normal speed') + '"' + (S.dets ? '' : ' hidden') + '></div>' +
    '<div class="tlbar">' +
      '<div class="tlgrp">' +
        '<button class="btn tlstep" id="tlPrev" title="' + t('livetl.prev_tip', 'Previous alert  ,') + '" aria-label="' + t('livetl.prev', 'Previous alert') + '">' + ic('prevalert') + '<span>' + t('livetl.prev', 'Previous alert') + '</span></button>' +
        '<button class="btn tlplay" id="tlPlay" title="' + t('livetl.play_tip', 'Play / pause  Space') + '"></button>' +
        '<button class="btn tlstep" id="tlNext" title="' + t('livetl.next_tip', 'Next alert  .') + '" aria-label="' + t('livetl.next', 'Next alert') + '">' + '<span>' + t('livetl.next', 'Next alert') + '</span>' + ic('nextalert') + '</button>' +
      '</div>' +
      '<label class="tlspdsel" title="' + t('livetl.speed_tip', 'Playback speed  [ slower  ] faster  J reverse / slower  L faster') + '"><span class="sr">' + t('livetl.speed', 'Speed') + '</span><select id="tlSpeed" aria-label="' + t('livetl.playback_speed', 'Playback speed') + '">' + speedOptions(S.speed || 1, 0, PIC_OK ? FAST_REVERSE.concat(REVERSE_SPEEDS) : true) + '</select></label>' +
      // (The date and time are with the range buttons in the second row.)
      '<div class="tlclk"><span id="tlNote" class="tlnote" aria-live="polite"></span></div>' +
      '<div class="tlgrp tlright">' +
        '<button class="btn icon" id="tlBm" title="' + t('livetl.bookmark_tip', 'Bookmark this moment, with a note  B') + '" aria-label="' + t('livetl.bookmark', 'Bookmark this moment') + '">' + Bm.bookmarkAddIcon() + '</button>' +
        '<button class="btn icon' + (S.dets ? ' on' : '') + '" id="tlDetsBtn" aria-pressed="' + S.dets + '" aria-controls="tlDets" title="' + t('livetl.dets_tip', 'Show the detections in view as pictures above the controls') + '" aria-label="' + t('livetl.dets', 'Detection pictures') + '">' + DETS_ICON + '</button>' +
        '<button class="btn icon' + (S.boxes ? ' on' : '') + '" id="tlBoxes" aria-pressed="' + S.boxes + '" title="' + t('livetl.boxes_tip', 'Show what the AI detected: a box around each object, colored like the alert icons') + '" aria-label="' + t('livetl.boxes', 'Show AI detections') + '">' + ic('zone') + '</button>' +
        '<button class="btn" id="tlBack" hidden title="' + t('livetl.back_tip', 'Back to all cameras  Esc') + '" aria-label="' + t('livetl.back', 'Back to all cameras') + '">' + ic('left') + '<span>' + t('livetl.all_cameras', 'All cameras') + '</span></button>' +
        '<button class="btn" id="tlLive" title="' + t('livetl.live_tip', 'Jump to now and keep playing live on the timeline  End') + '" aria-label="' + t('livetl.jump_live', 'Jump to live') + '">' + ic('live') + '<span>' + t('livetl.live', 'Live') + '</span></button>' +
        '<button class="btn icon" id="tlFs" aria-pressed="' + tvOn() + '" title="' + t('livetl.fs_tip', 'Full screen, with these controls  F') + '" aria-label="' + t('livetl.fs', 'Full screen') + '">' + ic('expand') + '</button>' +
        '<button class="btn icon" id="tlClose" title="' + t('livetl.close_tip', 'Close the timeline (Esc, Back, T)') + '" aria-label="' + t('livetl.close', 'Close the timeline') + '">' + ic('x') + '</button>' +
      '</div>' +
    '</div>' +
    '<div class="tlbar tlbar2">' +
      '<div class="tlgrp">' +
        '<button class="btn icon" id="tlZoomOut" title="' + t('livetl.zoom_out_tip', 'Zoom out  -') + '" aria-label="' + t('livetl.zoom_out', 'Zoom out') + '">' + ic('minus') + '</button>' +
        '<button class="btn icon" id="tlZoomIn" title="' + t('livetl.zoom_in_tip', 'Zoom in  +  (closest: 10 seconds)') + '" aria-label="' + t('livetl.zoom_in', 'Zoom in') + '">' + ic('plus') + '</button>' +
        '<div class="tlchips" id="tlChips" role="group" aria-label="' + t('livetl.show_time', 'Show this much time') + '">' +
          CHIPS.map(([l, ms]) => '<button class="btn tlchip" data-ms="' + ms + '" title="' + t('livetl.chip_tip', 'Show the last {span} around the playhead', { span: l }) + '" aria-label="' + t('livetl.chip_label', 'Show {span}', { span: l }) + '">' + l + '</button>').join('') +
        '</div>' +
      '</div>' +
      // (The clock is also the Go to box: a click on it opens it for typing.)
      '<div class="tlday" id="tlDay">' +
        '<button type="button" class="btn icon tldaybtn" id="tlDayPrev" title="' + t('livetl.day_prev_tip', 'The same time the day before  PgUp') + '" aria-label="' + t('livetl.day_prev', 'Previous day') + '">' + ic('left') + '</button>' +
        '<button type="button" class="tlclkb" id="tlClock" title="' + t('livetl.goto_tip', 'Jump to a date and time') + '"></button>' +
        '<input type="datetime-local" step="1" id="tlGoto" hidden aria-label="' + t('livetl.goto_label', 'Go to date and time') + '">' +
        '<button type="button" class="btn icon" id="tlCal" aria-haspopup="dialog" aria-expanded="false" title="' + t('livetl.cal_tip', 'Pick a day: days with recordings are tinted, days with alerts have a dot') + '" aria-label="' + t('livetl.cal', 'Pick a day from a calendar') + '">' + ic('cal') + '</button>' +
        '<button type="button" class="btn icon tldaybtn" id="tlDayNext" title="' + t('livetl.day_next_tip', 'The same time the day after  PgDn') + '" aria-label="' + t('livetl.day_next', 'Next day') + '">' + ic('right') + '</button>' +
      '</div>' +
      '<div class="tlgrp tlright">' +
        '<div class="tlkinds" id="tlKinds" role="group" aria-label="' + t('livetl.kinds_label', 'Show only these alert types') + '">' +
          KIND_ORDER.map(k => '<button class="btn icon tlkind k-' + k + '" data-k="' + k + '" aria-pressed="false" title="' +
            t('livetl.kind_tip', 'Show only {kind} alerts (click again to show all)', { kind: k === 'other' ? t('livetl.unrecognized', 'unrecognized') : KINDS[k].label.toLowerCase() }) + '" aria-label="' + t('livetl.kind_alerts', '{kind} alerts', { kind: KINDS[k].label }) + '">' + kIcon(k) + '</button>').join('') +
        '</div>' +
        '<button class="btn" id="tlBmList" title="' + t('livetl.bookmarks_tip', 'Bookmarks: search, play, edit') + '" aria-label="' + t('livetl.bookmarks', 'Bookmarks') + '">' + Bm.bookmarkListIcon() + '<span>' + t('livetl.bookmarks', 'Bookmarks') + '</span></button>' +
        '<button class="btn tlmk" id="tlIn" title="' + t('livetl.in_tip', 'Mark range start at the playhead  I') + '" aria-label="' + t('livetl.in_label', 'Mark range start') + '">' + t('livetl.in', 'In') + '</button>' +
        '<button class="btn tlmk" id="tlOut" title="' + t('livetl.out_tip', 'Mark range end at the playhead  O  (or Shift + drag on the strip)') + '" aria-label="' + t('livetl.out_label', 'Mark range end') + '">' + t('livetl.out', 'Out') + '</button>' +
        '<button class="btn icon tlmk" id="tlClr" title="' + t('livetl.clear_tip', 'Clear the range  Esc') + '" aria-label="' + t('livetl.clear', 'Clear the range') + '" hidden>' + ic('x') + '</button>' +
      '</div>' +
    '</div>' +
    '<div class="tlarea" id="tlArea" tabindex="0" aria-label="' + t('livetl.area_label', 'Timeline: click to play from there, drag to scrub, drag the time ruler to move, scroll or pinch to zoom, Shift and drag to select a range') + '">' +
      '<div class="tlticks" id="tlTicks"></div><div class="tlspans" id="tlSpans"></div><div class="tlmarks" id="tlMarks"></div><div class="tlbms" id="tlBms"></div><div id="tlSigs"></div>' +
      '<div class="tlrange" id="tlRange" hidden><span class="tlrh" data-w="a" title="' + t('livetl.drag_start', 'Drag to move the start') + '"></span><span class="tlrh" data-w="b" title="' + t('livetl.drag_end', 'Drag to move the end') + '"></span></div>' +
      '<button class="tlexp" id="tlExport" hidden title="' + t('livetl.export_tip', 'Save this range as MP4  E') + '">' + t('livetl.export_btn', 'Export') + '</button>' +
      '<div class="tlnow" id="tlNow" hidden><span>' + t('livetl.live', 'Live') + '</span></div>' +
      '<div class="tlhead" id="tlHead"><span id="tlHeadT"></span></div>' +
      '<div class="tlload" aria-hidden="true"></div>' +
    '</div>';
  $('tlDayPrev').onclick = () => dayStep(-1);
  $('tlDayNext').onclick = () => dayStep(1);
  $('tlDetsBtn').onclick = () => setDets(!S.dets);
  initDets();
  placeDay();
  $('tlPrev').onclick = () => stepAlert(-1);
  $('tlNext').onclick = () => stepAlert(1);
  $('tlPlay').onclick = () => setPlaying(!S.playing);
  $('tlSpeed').onchange = (e) => { setSpeed(+e.target.value); e.target.blur(); };
  for (const b of $('tlKinds').children) {
    b.onclick = () => {
      const k = b.dataset.k;
      if (kindsOn.has(k)) kindsOn.delete(k); else kindsOn.add(k);
      for (const x of $('tlKinds').children) { const on = kindsOn.has(x.dataset.k); x.classList.toggle('on', on); x.setAttribute('aria-pressed', String(on)); }
      draw();
    };
  }
  $('tlBoxes').onclick = () => setBoxes(!S.boxes);
  $('tlZoomIn').onclick = () => zoomAt(S.playhead, 0.5);
  for (const b of $('tlChips').children) b.onclick = () => viewWidth(+b.dataset.ms);
  $('tlIn').onclick = markIn;
  $('tlBm').hidden = !can('events');
  $('tlBm').onclick = () => Bm.addAtPlayhead($('tlBm'));
  $('tlBmList').onclick = () => Bm.openList();
  Bm.initMarks($('tlBms'));
  Bm.attach({
    playhead: () => S.playhead,
    shown: () => (S.solo !== null ? [(camFromId(S.solo) || {}).name].filter(Boolean) : coverCams()),
    solo: () => (S.solo !== null ? (camFromId(S.solo) || {}).name || null : null),
    seek: (ms) => seek(ms, false),
    note,
    redraw: draw,
    pause: () => { if (S.playing) setPlaying(false); },
  });
  $('tlOut').onclick = markOut;
  $('tlClr').onclick = () => clearRange();
  // Typing a date: the browser reports a change at every digit, so go there only on Enter or
  // when leaving the box (and keep the keys in the box meanwhile, away from the shortcuts).
  let gotoWas = '';
  const goTo = (box) => {
    // (Not after the timeline was left: the box loses the focus a moment later.)
    if (!S.on || box.value === gotoWas) return;
    gotoWas = box.value;
    const when = new Date(box.value).getTime();
    if (!(when > 0)) return;
    seek(when, true);   // (the clock beside it shows where: no note)
  };
  $('tlGoto').onfocus = (e) => { gotoWas = e.target.value; };
  $('tlGoto').onkeydown = (e) => {
    e.stopPropagation();
    // (Back on the clock it came from, so the keyboard keeps its place.)
    if (e.key === 'Enter') { e.preventDefault(); goTo(e.target); e.target.blur(); $('tlClock').focus(); }
    else if (e.key === 'Escape') { e.preventDefault(); e.target.value = gotoWas; e.target.blur(); $('tlClock').focus(); }
  };
  $('tlClock').onclick = () => {
    const box = $('tlGoto');
    box.value = toLocalSec(S.playhead);
    $('tlClock').hidden = true; box.hidden = false;
    // (The clock keeps the box's width from now on, so closing it moves nothing: a press on
    // the calendar or a day arrow beside it, which closes it, stays on that button.)
    const w = box.offsetWidth;
    if (w) $('tlDay').style.setProperty('--tlgoto-w', w + 'px');
    box.focus();
  };
  // (Measured again at the next opening after the window changes size: a turned tablet.)
  window.addEventListener('resize', () => $('tlDay').style.removeProperty('--tlgoto-w'));
  $('tlGoto').onblur = (e) => { goTo(e.target); gotoShut(); };
  // A date picked in the browser's own picker (where it still shows one) goes at once.
  $('tlGoto').oninput = (e) => { if (document.activeElement !== e.target) goTo(e.target); };
  $('tlCal').onclick = (e) => {
    e.preventDefault();
    openCalendar({
      anchor: $('tlCal'),
      selected: S.playhead,
      cameras: coverCams,   // this server's (another server's recordings are not here)
      // The same time of day on the picked day.
      onPick: (y, m, d) => {
        const p = new Date(S.playhead);
        const when = new Date(y, m, d, p.getHours(), p.getMinutes(), p.getSeconds()).getTime();
        seek(Math.min(when, Date.now()), true);
      },
    });
  };
  $('tlZoomOut').onclick = () => zoomAt(S.playhead, 2);
  $('tlBack').onclick = () => setSolo(null);
  $('tlLive').onclick = () => jumpLive();
  $('tlClose').onclick = () => leave();
  $('tlFs').onclick = () => { if (tvOn()) exitTv(); else enterTv(); };
  initPointer();
  initMarkers();
  new ResizeObserver(() => draw()).observe($('tlArea'));
  updateControls();
}

// "Timeline controls: Auto-hide" (account menu, per device): the dock floats over
// the cameras and fades out after a few seconds of playing untouched; a tap
// brings it back (and does nothing else).
const HIDE_MS = 4000;
const autoHide = () => document.documentElement.dataset.tlctl === 'autohide';
let idleTimer = 0;
function wake() {
  document.body.classList.remove('tlidle');
  clearTimeout(idleTimer);
  if (!S.on || !autoHide()) return;
  idleTimer = setTimeout(() => {
    const d = $('tlDock');
    if (!S.on || !autoHide() || !S.playing) return;
    const busy = S.scrubbing || d.querySelector(':focus-visible, select:focus') ||
      (document.documentElement.dataset.touch !== '1' && d.matches(':hover')) || (popEl && !popEl.hidden);
    if (busy) { wake(); return; }
    document.body.classList.add('tlidle');
  }, HIDE_MS);
}
function initAutoHide() {
  let swallow = false, swallowT = 0;
  const swallowClick = () => { swallow = true; clearTimeout(swallowT); swallowT = setTimeout(() => { swallow = false; }, 700); };
  const poke = (ev) => {
    if (!S.on) return;
    if (ev.type === 'pointermove' && ev.pointerType !== 'mouse') return;
    // The tap that brings the controls back is not also a tap on a camera.
    if (ev.type === 'pointerdown' && document.body.classList.contains('tlidle')) swallowClick();
    wake();
  };
  for (const t of ['pointerdown', 'pointermove', 'keydown', 'wheel']) document.addEventListener(t, poke, { capture: true, passive: true });
  document.addEventListener('click', (ev) => { if (swallow) { swallow = false; ev.stopPropagation(); ev.preventDefault(); } }, true);
  window.addEventListener('ambs-tlctl', wake);
}

function updateControls() {
  const pl = $('tlPlay');
  if (!pl) return;
  pl.innerHTML = ic(S.playing ? 'pause' : 'play');
  pl.setAttribute('aria-label', S.playing ? t('livetl.pause', 'Pause') : t('livetl.play', 'Play'));
  $('tlSpeed').value = String(S.speed);
  $('tlSpeed').classList.toggle('fast', S.speed !== 1);
  const solo = S.solo !== null;
  $('tlBack').hidden = !solo;
  $('tlDock').classList.toggle('solo', solo);
}

export function setSolo(id) {
  S.solo = id;
  document.body.classList.remove('tlpeek');
  if (id === null) { S.fromFull = null; S.fromLive = false; }
  Live.setSolo(id);
  updateControls();
  draw();
}

// Out of the one-camera view: to the camera's full view when it was opened
// from there, else to all cameras on the timeline.
function soloBack() {
  if (S.fromFull !== null) leave();
  else if (S.fromLive) exit();
  else setSolo(null);
}

// ---------- enter / exit ----------
const hook = {
  mount: mountPlayer,
  tileClick(id, ev) {
    // (Playing fast, a click on a camera also drops to normal speed: see clickSlow.)
    if (S.solo === null) { const fast = isFast(); setSolo(id); if (fast) clickSlow(); return; }
    // Solo: a click on the black around the video (or beside the tile) goes
    // back to where the camera was opened from.
    if (ev && ev.target && ev.target.id === 'camGrid') { soloBack(); return; }
    const v = ev && document.querySelector('#camGrid .tlp video:not([hidden])');
    // (Very fast playback shows still pictures, not the video: a click is on them.)
    if (!v || !v.videoWidth) { if (clickSlow() && ev) slowedBy.add(ev); return; }
    const r = v.getBoundingClientRect();
    const sc = Math.min(r.width / v.videoWidth, r.height / v.videoHeight);
    const w = v.videoWidth * sc, h = v.videoHeight * sc;
    const x = ev.clientX - (r.left + (r.width - w) / 2), y = ev.clientY - (r.top + (r.height - h) / 2);
    if (x < 0 || y < 0 || x > w || y > h) soloBack();
    else if (clickSlow()) slowedBy.add(ev);
  },
  sound: setSound,
  solo: setSolo,
  shown(ids) {
    if (ids.join() === S.shown.join()) return;
    S.shown = ids;
    // A camera whose alerts are not loaded yet: load them.
    if (S.on && D.evCams && shownNames().some(n => !D.evCams.has(n))) scheduleFetch(true);
    draw();
  },
};

let tickTimer = 0, pollTimer = 0;

// Publish the dock's height as --tl-dock-h so floating panels (the server status
// pod) sit above it instead of covering its controls. 0 while the dock is hidden.
let dockRO = null;
function trackDockHeight() {
  const dock = $('tlDock');
  const root = document.documentElement.style;
  const set = () => {
    root.setProperty('--tl-dock-h', (dock.hidden ? 0 : dock.getBoundingClientRect().height) + 'px');
    // (Auto-hide on a desktop: the floating dock spans the cameras' column, not the panel.)
    const r = dock.parentElement.getBoundingClientRect();
    root.setProperty('--tl-l', Math.round(r.left) + 'px');
    root.setProperty('--tl-w', Math.round(r.width) + 'px');
  };
  if (!dockRO && window.ResizeObserver) { dockRO = new ResizeObserver(set); dockRO.observe(dock); dockRO.observe(dock.parentElement); window.addEventListener('resize', set); }
  set();
}
export async function enter(opts) {
  opts = opts || {};
  if (S.on) return;
  if (!S.inited) { S.inited = true; buildDock(); }
  $('tlBm').hidden = !can('events');
  S.on = true;
  $('tlDock').hidden = false;
  trackDockHeight();
  wake();
  $('tlToggle').classList.add('on');
  $('tlToggle').setAttribute('aria-pressed', 'true');
  const now = Date.now();
  S.speed = S.speed || 1;
  S.playing = true;
  const at = opts.at ? Math.min(opts.at, now - 5000) : now - 60000;
  // At most a tenth of the view past now, as setView allows (else the first
  // drag or zoom would snap the strip back).
  S.view = opts.at && at < now - 45 * 60000 ? { from: at - 30 * 60000, to: at + 30 * 60000 } : { from: now - 54 * 60000, to: now + 6 * 60000 };
  setPlayhead(at);
  S.lastSec = -1;
  S.fromFull = opts.solo != null && opts.fromFull ? opts.solo : null;
  S.fromLive = opts.solo != null && !!opts.fromLive;
  setOneQuiet(null);   // (In full screen the timeline says what shows from now on.)
  Live.setTimelineHook(hook);
  if (opts.solo != null) { S.solo = opts.solo; Live.setSolo(opts.solo); }
  updateControls();
  if (opts.live) jumpLive();
  overlaysChanged();
  tickTimer = setInterval(() => { if (isActive('live') && !document.hidden) syncAll(); }, 250);
  // New recordings: every 5 s while now is in view (the bar keeps up), else 15 s.
  let polls = 0;
  pollTimer = setInterval(() => {
    if (!isActive('live') || document.hidden || S.live) return;
    if (S.view.to >= Date.now() - 60000 || ++polls % 3 === 0) pollData();
  }, LIVE_POLL_MS);
  requestAnimationFrame(loop);
  await loadData();
  // Start a little before the latest recording of what is on screen.
  if (S.on && opts.solo == null && S.playhead > now - 61000) {
    let last = 0;
    for (const n of shownNames()) for (const s of (D.spans[n] || [])) last = Math.max(last, s[1]);
    if (last) { setPlayhead(Math.min(last - 20000, now - 20000)); setView(S.playhead - 40 * 60000, S.playhead + 20 * 60000); }
    S.anchorWall = performance.now();
    draw();
    syncAll();
  }
}

export function exit() {
  gotoShut();
  dropTrackAsks();
  closeCalendar(false);
  document.body.classList.remove('tlpeek');
  document.body.classList.remove('tlidle'); clearTimeout(idleTimer);
  hidePreview();
  for (const st of strips.values()) if (st.img) URL.revokeObjectURL(st.img.src);
  strips.clear();
  stripWant.clear();
  stripFailed.clear();
  if (!S.on) return;
  S.on = false;
  SND.on = false;
  leaveLive();
  players.forEach(stopLive);
  clearInterval(tickTimer); clearInterval(pollTimer); clearTimeout(S.fetchTimer);
  hideTip(); hideCovTip(); closePop(); Bm.closePop(); clearRange(); setLoading(false);
  $('tlDock').hidden = true;
  trackDockHeight();
  $('tlToggle').classList.remove('on');
  $('tlToggle').setAttribute('aria-pressed', 'false');
  // Closed in full screen: stays there, live, on the camera it was showing.
  setOneQuiet(S.solo);
  S.solo = null; S.shown = []; zoomViews.clear();
  Live.setTimelineHook(null);
  overlaysChanged();
}
// The strip's Live button: back to the full view of the camera we came from, else the grid.
// The strip's Live button: now, on the timeline, with now in view.
function jumpLive() {
  const w = S.view.to - S.view.from, now = Date.now();
  if (S.view.to < now || S.view.from > now - w * 0.5) setView(now - w * 0.85, now + w * 0.15);
  S.headVisible = true;
  goLive();
  draw();
}
function leave() {
  const f = S.fromFull;
  exit();
  if (f !== null && !tvOn()) Live.openFullCam(f);
}
// From a camera's full view or the dock: this camera alone on the timeline, starting a minute
// before now (or 2 s before the alert the full view was opened from).
export async function enterFromFull() {
  const id = Live.dockCam();
  if (id === null) return;
  // Another server's camera: its recordings are on that server.
  const rc = camFromId(id);
  if (rc && rc.remote) { toast(t('livetl.remote_toast', 'Recordings of {camera} are on {site}: right-click the picture {arrow} Open on {site}', { camera: rc.remote.camera, site: rc.remote.site, arrow: '>' })); return; }
  const wasFull = Live.fullIsOpen();
  const alertAt = Live.fullAlertAt();
  const at = alertAt ? alertAt - LEAD : 0;
  Live.closeFull();
  if (S.on) {
    S.fromFull = wasFull ? id : null;
    setSolo(id);
    S.fromFull = wasFull ? id : null;
    if (at) seek(at, true);
    return;
  }
  await enter({ solo: id, at, fromFull: wasFull });
}
// Play one camera's recording from just before `ms` (a search result).
export async function openAt(id, ms) {
  if (S.speed !== 1 && S.on) setSpeed(1);
  else S.speed = 1;
  if (S.on) { setSolo(id); seek(ms - LEAD, true); return; }
  await enter({ solo: id, at: ms - LEAD });
}
// A bookmark's moment: one camera alone (`id`), or every camera now shown (null).
export async function openMoment(ms, id) {
  if (id !== null && id !== undefined) { await openAt(id, ms); return; }
  if (S.speed !== 1 && S.on) setSpeed(1);
  if (S.on) { if (S.solo !== null) setSolo(null); seek(ms - LEAD, true); return; }
  await enter({ at: ms - LEAD });
}
// (From full screen of one camera: that camera's timeline.)
export const toggle = () => (S.on ? leave() : enter(tvOn() && tvOne() !== null ? { solo: tvOne() } : undefined));
export const isOn = () => S.on;

// Escape closes the alert list, then clears the range; only then leaves (the
// listener in initLiveTimeline). One keypress does one of those.
const escDone = new WeakSet();
function clearTransient(ev) {
  const did = closePop() || Bm.closePop() || clearRange();
  if (did && ev) escDone.add(ev);
  return did;
}

// J / L: through reverse and forward speeds, as video editors do. Paused: starts
// playing at 1x either way.
function ladder() { return (PIC_OK ? FAST_REVERSE.slice().sort((a, b) => a - b) : []).concat([-4, -2, -1], [1, 2, 4, 8, 16, 32, 64, 128, 256]); }
function shuttle(dir) {
  if (S.live && dir > 0) { note(t('livetl.already_live', 'Already live')); return; }
  const lad = ladder();
  let n;
  if (!S.playing) n = dir > 0 ? 1 : -1;
  else if (dir > 0) n = lad.find(x => x > S.speed) || lad[lad.length - 1];
  else n = lad.slice().reverse().find(x => x < S.speed) || lad[0];
  setSpeed(n);
  if (!S.playing) setPlaying(true);
  note(speedLabel(n));
}

// Keys while timeline mode is on (Live page, no full screen). Returns true when handled.
export function timelineKey(ev) {
  if (overlayOpen(ev)) return false;
  const k = ev.key;
  const tg = ev.target;
  const typing = tg && (tg.tagName === 'INPUT' || tg.tagName === 'TEXTAREA' || tg.tagName === 'SELECT' || tg.isContentEditable);
  if (ev.ctrlKey || ev.metaKey || ev.altKey) return false;
  if (!S.on) {
    if ((k === 'l' || k === 'L') && !typing) { toggle(); return true; }
    return false;
  }
  if (k === 'Escape') return clearTransient(ev);
  if (typing) return false;
  const lk = k.length === 1 ? k.toLowerCase() : k;
  if (k === ',' || k === '<') { stepAlert(-1); return true; }
  if (k === '.' || k === '>') { stepAlert(1); return true; }
  if (lk === 'k' || (k === ' ' && !(tg && tg.tagName === 'BUTTON'))) { setPlaying(!S.playing); return true; }
  if (lk === 'j') { shuttle(-1); return true; }
  if (lk === 'l') { shuttle(1); return true; }
  if (lk === 'i') { markIn(); return true; }
  if (lk === 'o') { markOut(); return true; }
  if (lk === 'e') { exportRange(); return true; }
  // (B is motion outlines on Live; on the timeline it bookmarks the moment, above the playhead.)
  // (Accounts that cannot add bookmarks: B keeps its Live meaning.)
  if (lk === 'b' && !ev.shiftKey && can('events')) { Bm.addAtPlayhead(!$('tlHead').hidden ? $('tlHead') : $('tlBm')); return true; }
  if (lk === 't') { leave(); return true; }
  if (k === 'End') { jumpLive(); return true; }
  if (k === 'PageUp' || k === 'PageDown') { dayStep(k === 'PageUp' ? -1 : 1); return true; }
  if (k === 'ArrowLeft' || k === 'ArrowRight') {
    const dir = k === 'ArrowLeft' ? -1 : 1;
    // Paused: Shift steps one frame (about 1/15 s: the video is seeked by time,
    // there is no frame counter); playing, Shift is a minute.
    if (ev.shiftKey && !S.playing) { seek(S.playhead + dir * 67, true); return true; }
    seek(S.playhead + dir * (ev.shiftKey ? 60000 : 10000), true);
    return true;
  }
  if (k === '[' || k === ']') {
    const i = SPEEDS.indexOf(S.speed);
    const n = SPEEDS[Math.max(0, Math.min(SPEEDS.length - 1, (i < 0 ? SPEEDS.indexOf(1) : i) + (k === ']' ? 1 : -1)))];
    setSpeed(n); note(speedLabel(n)); return true;
  }
  if (k === '+' || k === '=') { zoomAt(S.playhead, 0.5); return true; }
  if (k === '-' || k === '_') { zoomAt(S.playhead, 2); return true; }
  return false;
}

export function initLiveTimeline() {
  $('tlToggle').onclick = toggle;
  $('fullTl').onclick = () => enterFromFull();
  // Ways out besides the Timeline button: Esc (a solo camera first goes back to
  // all cameras), picking All / a layout / a group, or clicking the empty space
  // around the tiles.
  window.addEventListener('keydown', (ev) => {
    if (ev.key !== 'Escape' || !S.on || !isActive('live')) return;
    if (escDone.has(ev)) return;
    if ($('lightbox').style.display === 'flex' || document.querySelector('.dlg')) return;
    if (clearTransient(ev)) return;
    if (S.solo !== null) soloBack(); else exit();
  });
  // In full screen Esc goes to fullscreen.js first: a popup or marked range still closes before it leaves.
  setEscFirst((ev) => S.on && clearTransient(ev));
  bus.on('view-pick', () => { if (S.on) exit(); });
  bus.on('timeline-for', (id) => { Live.openFullCam(id); enterFromFull(); });
  // Back: one camera returns where it came from; all cameras close the timeline.
  backLayer(10, () => S.on, () => { if (S.solo !== null) soloBack(); else exit(); });
  // Tapping Live in the menu while on Live: out of the timeline and the full view.
  let wasLive = false;
  $('nav').addEventListener('click', (ev) => { wasLive = isActive('live'); }, true);
  $('nav').addEventListener('click', (ev) => {
    const b = ev.target.closest && ev.target.closest('button[data-tab="live"]');
    if (!b || !wasLive) return;
    if (Live.fullIsOpen()) Live.closeFull();
    if (S.on) exit();
  });
  // A double-click set to open the timeline: this camera alone, at live;
  // clicking beside it returns to the cameras.
  bus.on('timeline-live', (id) => { if (!S.on) enter({ solo: id, live: true, fromLive: true }); });
  // (Read the solo state before other click handlers run: a click beside a solo
  // camera returns to all cameras and must not also leave the timeline.)
  let soloAtClick = false;
  $('tab-live').addEventListener('click', () => { soloAtClick = S.solo !== null; }, true);
  // A phone on its side, one camera: a tap on the picture hides the timeline
  // (the picture gets the whole screen) and another brings it back.
  const sideways = window.matchMedia('(max-height: 500px) and (pointer: coarse)');
  $('tab-live').addEventListener('click', (ev) => {
    // (Auto-hide does this by itself.)
    if (!S.on || S.solo === null || !sideways.matches || autoHide()) return;
    const path = ev.composedPath();
    if (!path.some(el => el instanceof Element && el.matches('.grid[data-per="solo"] .tile')) || path.some(el => el instanceof Element && el.matches('button, a, input, select, label'))) return;
    // (A tap that slowed fast playback down does only that.)
    if (slowedBy.has(ev)) return;
    document.body.classList.toggle('tlpeek');
  });
  sideways.addEventListener('change', () => document.body.classList.remove('tlpeek'));
  $('tab-live').addEventListener('click', (ev) => {
    if (!S.on) return;
    // Judge by where the click happened (its path when it was dispatched):
    // a button that redraws itself when clicked (Play/Pause) is no longer in
    // the page by now, and must not count as a click outside the timeline.
    const inside = ev.composedPath().some(el => el instanceof Element && el.matches('.tile, #tlDock, .livebar, button, a, input, select, label, .dlg, .tltip, .tlpop'));
    if (inside || !ev.target.isConnected) return;
    // Beside one camera: back where it came from; beside the grid: out of
    // the timeline.
    if (soloAtClick) { if (S.solo !== null && ev.target.id !== 'camGrid') soloBack(); return; }
    exit();
  });
  initAutoHide();
  bus.on('signedout', exit);
  // Back from a hidden tab: the playhead is carried by wall time, so the
  // time spent hidden would jump it forward (and load a window ahead).
  // Carry on from where it was.
  document.addEventListener('visibilitychange', () => {
    if (document.hidden || !S.on) return;
    S.anchorHead = S.playhead; S.anchorWall = performance.now();
    S.jumpAt = performance.now();
  });
}

// For diagnosing playback from the browser console: the timeline's state
// and each tile's two video slots (read only).
export function debugState() {
  return {
    playhead: S.playhead, playing: S.playing, scrubbing: S.scrubbing,
    device: DEV, budget: G.budget, scale: G.scale,
    tiles: [...players].map(p => ({ cam: p.cam.name, tier: p.tier, pen: p.hl ? p.hl.pen : 0, why: p.hl ? p.hl.why : '', rate: p.hl ? p.hl.rate : 0, streams: CAMQ.get(p.cam.name), picFail: !!p.picFail, pic: p.pic && { wall: p.pic.wall, shown: !p.pic.cv.hidden, lat: Math.round(p.pic.lat), none: p.pic.none }, cur: p.cur, shown: p.shownIdx, failUntil: p.failUntil - Date.now(), noUpTo: p.noUpTo,
      slots: p.slots.map(s => ({ loading: s.loading, ready: s.ready, q: s.q, up: s.up, sub: s.sub, start: s.start - S.playhead, end: s.end - S.playhead, reqFrom: s.reqFrom - S.playhead, rs: s.v.readyState, seeking: s.v.seeking, paused: s.v.paused, ended: s.v.ended, ct: Math.round(s.v.currentTime * 1000), err: s.v.error && s.v.error.code })) })),
  };
}
// Also on window, so a frozen player can be inspected from the console
// without knowing the module's URL.
window.ambsTimeline = debugState;
