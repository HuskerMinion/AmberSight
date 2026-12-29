// cameras.js - camera settings: the per-camera settings side panel (opened from a tile's
// gear or right-click menu, or from Settings > Cameras), the camera list in Settings,
// and adding a camera. PUT /api/cameras/:id merges, so fields this window does not
// show (zones, ONVIF port ...) keep their stored values.

import { t } from './i18n.js';
import { state, bus, api, esc, ic, msgDlg, toast, openDlg, raiseDlg, refreshCameras, camFromId, backLayer, overlaysChanged, topDlgOpen, paletteOpen, can, objName, batchProof } from './core.js';

// An operator (not an admin) with the camera_detection right edits only a camera's detection and
// alert settings: the panel shows those sections alone and saves only these keys, those that changed.
// (The server holds them to the same list; see OPERATOR_CAMERA_FIELDS in web.rs.)
let OP = false;
const OP_KEYS = ['motion', 'sensitivity', 'min_object', 'max_object', 'contrast', 'min_travel', 'min_frames', 'break_time', 'motion_algorithm', 'schedule',
  'alerts', 'alert_interval', 'alert_schedule', 'alert_labels', 'alert_priority', 'alert_visit_secs', 'alert_night', 'alert_labels_night', 'alert_sound', 'alert_popup', 'no_motion_minutes', 'no_motion_schedule',
  'audio_trigger', 'audio_margin_db', 'audio_min_db', 'audio_sounds',
  'ai', 'ai_labels', 'ai_min_score', 'ai_ignore_parked', 'ai_strict', 'ai_hide_unconfirmed', 'ai_confirm_camera'];
// (Numbers the form shows as percentages come back with float noise: equal to 1e-9 counts as the same.)
const same = (a, b) => {
  if (typeof a === 'number' && typeof b === 'number') return Math.abs(a - b) <= 1e-9 * Math.max(1, Math.abs(a), Math.abs(b));
  if (Array.isArray(a) && Array.isArray(b)) return a.length === b.length && a.every((x, i) => same(x, b[i]));
  return JSON.stringify(a == null ? null : a) === JSON.stringify(b == null ? null : b);
};
function operatorBody(d, c) {
  const o = readOverrides(d);
  const all = Object.assign({}, o.motion, o.alerts, o.ai);
  const v = (k) => { const el = d.querySelector('[data-k="' + k + '"]'); return el ? el.value.trim() : null; };
  const body = {};
  for (const k of OP_KEYS) {
    if (k === 'motion') { const m = v('motion'); if (m !== null && m !== (c.motion_enabled !== false ? '1' : '0')) body.motion = m === '1'; continue; }
    if (!(k in all) || all[k] === undefined) continue;
    if (k === 'audio_sounds' && (!d.querySelector('[data-sndlist]') || same([...all[k]].sort(), [...(c[k] || [])].sort()))) continue;
    if (k === 'audio_trigger' && !d.querySelector('[data-snd]')) continue;
    if (!same(all[k], c[k])) body[k] = all[k];
  }
  return body;
}
import { helperHtml, wireHelper, readHelper, pairDialog, helpersListHtml } from './helperpick.js';
import { helpButton } from './help.js';
import { netinfoHtml, wireNetinfo } from './netinfo.js';
import { addrHtml, wireAddr, addrValidate, addrErrKey, addrSetSub, addrChanged, addrRebaseSub } from './camaddr_form.js';
import { catchUpOptions } from './camaddr.js';
import { openZoneEditor, zonesSummary } from './zones.js';
import { MOTION_PRESETS } from './sp_kit.js';
import { armStrip, loadArmData } from './armstrip.js';
import { tamperHtml, readTamper, wireTamper, unusualHtml, readUnusual, wireUnusual, summaries as watchSummaries } from './cam_watch.js';
import { controlsHtml, readControls, wireControls, summary as controlsSummary } from './cam_controls.js';


const sel = (k, opts, val) => '<select data-k="' + k + '">' + opts.map(([v, t]) => '<option value="' + esc(String(v)) + '"' + (String(v) === String(val) ? ' selected' : '') + '>' + esc(t) + '</option>').join('') + '</select>';
const onoff = (k, val) => sel(k, [['1', t('cameras.on_lc', 'on')], ['0', t('cameras.off_lc', 'off')]], val ? '1' : '0');
const field = (label, input, hint) => '<label class="cs-f"><span>' + label + '</span>' + input + '</label>' + (hint ? '<div class="hint">' + hint + '</div>' : '');
const text = (k, val, extra) => '<input data-k="' + k + '" value="' + esc(val == null ? '' : val) + '" ' + (extra || '') + '>';

// ---------- stream source: network camera, local capture device, or screen ----------
// Local sources are URLs too: device://<name>?size=WxH&fps=N&audio=<name> and
// screen://[<monitor>]?fps=N&region=x,y,w,h. Only % ? & # = are escaped, so names stay readable.
const encPart = (s) => String(s).replace(/[%?&#=]/g, ch => '%' + ch.charCodeAt(0).toString(16).toUpperCase().padStart(2, '0'));
const OTHER = '*other*';
const decPart = (s) => { try { return decodeURIComponent(s); } catch (e) { return s; } };

function parseSource(url) {
  const pm = /^push:\/\/([^/?#]+)\/?$/i.exec(String(url || '').trim());
  if (pm) return { kind: 'push', name: pm[1], q: {} };
  const m = /^(device|screen):\/\/([^?]*)(?:\?(.*))?$/.exec(String(url || '').trim());
  if (!m) return { kind: 'net', name: '', q: {} };
  const q = {};
  (m[3] || '').split('&').filter(Boolean).forEach(kv => { const i = kv.indexOf('='); q[decPart(i < 0 ? kv : kv.slice(0, i)).toLowerCase()] = i < 0 ? '' : decPart(kv.slice(i + 1)); });
  return { kind: m[1], name: decPart(m[2]), q };
}

function buildLocalUrl(kind, name, q) {
  const qs = Object.keys(q).filter(k => q[k] !== '' && q[k] != null).map(k => k + '=' + encPart(q[k])).join('&');
  return kind + '://' + encPart(name) + (qs ? '?' + qs : '');
}

const LOCAL_HINT = t('cameras.local_hint', 'Raw video is encoded to H.264 for recording, which uses CPU. On Windows, the AmberSight service runs in session 0 and cannot capture the screen; some cameras (virtual ones especially) also refuse to open there. Run AmberSight in your own session (<code>ambersight run</code>) for those.');

// Pan/tilt/zoom: the camera's ONVIF port, found by AmberSight when left empty.
function onvifHtml(c) {
  return '<div class="cs-onvif" data-onvif>' +
    field(t('cameras.onvif_port', 'ONVIF port'), text('onvif_port', c.onvif_port, 'type="number" min="1" max="65535" placeholder="' + t('cameras.find_automatically', 'find automatically') + '"'), t('cameras.onvif_hint', 'Lets AmberSight move a camera that can pan, tilt or zoom. Leave empty to let it look for the port itself.')) +
    '<div class="cs-onvif-st" data-onvif-st role="status" aria-live="polite">' + t('cameras.checking', 'Checking...') + '</div>' +
    '<div class="cs-onvif-act"><button type="button" class="btn" data-onvif-save hidden>' + t('cameras.save', 'Save') + '</button><button type="button" class="btn" data-onvif-again>' + t('cameras.look_ptz_again', 'Look for PTZ again') + '</button></div></div>';
}

function wireOnvif(d, c, ctx) {
  const box = d.querySelector('[data-onvif]');
  if (!box) return () => {};
  const st = box.querySelector('[data-onvif-st]'), save = box.querySelector('[data-onvif-save]'), again = box.querySelector('[data-onvif-again]');
  const inp = box.querySelector('[data-k="onvif_port"]');
  let found = null, gone = false, timer = 0;
  const paint = (r) => {
    found = null; save.hidden = true;
    if (r.state === 'configured') st.textContent = t('cameras.onvif_set', 'ONVIF port {configured} is set.', { configured: r.configured });
    else if (r.state === 'found') { found = r.found; st.textContent = t('cameras.onvif_found', 'ONVIF found on port {found}. Save it to keep using it.', { found: r.found }); save.hidden = false; save.textContent = t('cameras.save_port', 'Save port {found}', { found: r.found }); }
    else if (r.state === 'searching') st.textContent = t('cameras.onvif_searching', 'Looking for ONVIF on this camera...');
    else if (r.state === 'none') st.textContent = t('cameras.onvif_unavailable', "This camera doesn't offer ONVIF, so AmberSight can't move it. Some firmware has an ONVIF switch in the camera's own app.");
    else st.textContent = '';
    again.hidden = r.state === 'na';
  };
  const load = async () => {
    clearTimeout(timer);
    try {
      const r = await api('/api/cameras/' + c.id + '/onvif');
      if (gone) return;
      paint(r);
      if (r.state === 'searching') timer = setTimeout(load, 4000);
    } catch (e) { if (!gone) st.textContent = ''; }
  };
  again.onclick = async () => {
    again.disabled = true; st.textContent = t('cameras.onvif_searching', 'Looking for ONVIF on this camera...'); save.hidden = true;
    try { paint(await api('/api/cameras/' + c.id + '/onvif/find', { json: {} })); refreshCameras(); }
    catch (e) { st.textContent = t('cameras.onvif_could_not_search', 'Could not search just now.'); }
    again.disabled = false;
  };
  save.onclick = async () => {
    if (found == null) return;
    save.disabled = true;
    try {
      await api('/api/cameras/' + c.id, { method: 'PUT', json: { onvif_port: found } });
      inp.value = found;
      ctx.rebaseEls([inp]);
      toast(t('cameras.saved', 'Saved'), { kind: 'ok' });
      refreshCameras();
      load();
    } catch (e) { st.textContent = t('cameras.could_not_save', 'Could not save: {error}', { error: e.message || e }); }
    save.disabled = false;
  };
  load();
  return () => { gone = true; clearTimeout(timer); };
}

// ---------- hardware decoding and the sub stream ----------
// hwaccel: null / "auto", "off", "cuda", "vaapi[:/dev/dri/renderD129]", "qsv[:...]",
// "d3d11va[:<adapter number>]" (Windows); anything else written by hand is kept and shown as it is.
function hwParse(v) {
  const s = String(v == null ? '' : v).trim();
  const low = s.toLowerCase();
  if (!s || low === 'auto') return { kind: 'auto', node: '' };
  if (['off', 'none', 'software', 'cpu'].includes(low)) return { kind: 'off', node: '' };
  const m = /^(vaapi|qsv|d3d11va)(?::(.*))?$/i.exec(s);
  if (m) return { kind: m[1].toLowerCase(), node: (m[2] || '').trim() };
  if (low === 'cuda') return { kind: 'cuda', node: '' };
  return { kind: s, node: '', other: true };
}
// Whether a saved card suits a way: an adapter's number for Direct3D 11, a render node for VAAPI and Quick Sync.
const hwFits = (node, kind) => kind === 'd3d11va' ? /^\d{1,2}$/.test(node) : /^\/dev\/dri\/renderD\d{1,4}$/.test(node);
// What the form says, as the setting (null = Auto). A field that is not there keeps what is set.
function hwValue(d, c) {
  const k = d.querySelector('[data-k="hw_kind"]');
  if (!k) return c ? c.hwaccel : undefined;
  if (k.value === MIXED) return undefined;
  // The card list shows only once /api/hwdecode answered with more than one card; until then
  // (or when it failed, or there is one card) the saved card is kept.
  const nodeEl = d.querySelector('[data-k="hw_node"]');
  const shown = nodeEl && !nodeEl.closest('[hidden]') && nodeEl.dataset.loaded === '1' && nodeEl.value !== MIXED;
  const saved = c ? hwParse(c.hwaccel).node : '';
  // (A saved card of the other kind is dropped: "vaapi:1" or "d3d11va:/dev/dri/..." is refused.)
  const node = shown ? nodeEl.value : (saved && hwFits(saved, k.value) ? saved : '');
  if (k.value === 'auto') return null;
  if (k.value === 'vaapi' || k.value === 'qsv' || k.value === 'd3d11va') return node ? k.value + ':' + node : k.value;
  return k.value;
}
// "Decoding now: on the graphics card (VAAPI on /dev/dri/renderD129), sub stream 640x360 H.264".
function decodeNow(c) {
  const x = c.decode;
  if (!x || !x.stream) return '';
  const size = x.width && x.height ? ' ' + x.width + 'x' + x.height : '';
  return t('cameras.decoding_now', 'Decoding now: {where}, {stream} stream{size}{codec}.', { where: x.on === 'gpu' ? t('cameras.on_gpu', 'on the graphics card ({gpu})', { gpu: esc(x.gpu || '') }) : t('cameras.on_processor', 'on the processor'), stream: esc(x.stream), size: esc(size), codec: x.codec ? ' ' + esc(x.codec) : '' }) +
    (x.note ? ' ' + esc(x.note.charAt(0).toUpperCase() + x.note.slice(1)) + '.' : '');
}
function hwHtml(c, multi) {
  const h = hwParse(c.hwaccel);
  const opts = [['auto', t('cameras.hw_auto', 'Auto (server setting)')], ['off', t('cameras.hw_off', 'Off (processor)')], ['cuda', 'NVIDIA (NVDEC)'], ['vaapi', 'VAAPI'], ['qsv', 'Quick Sync (QSV)']];
  // (Direct3D 11: Windows only; offered here when set, else once the server lists its display adapters.)
  if (h.kind === 'd3d11va') opts.push(['d3d11va', 'Direct3D 11']);
  if (h.other) opts.push([h.kind, h.kind]);
  const nodeOpts = '<option value="">' + t('cameras.first_that_works', 'first one that works') + '</option>' + (h.node ? '<option value="' + esc(h.node) + '" selected>' + esc(h.node) + '</option>' : '');
  return '<div data-hwbox>' + field(t('cameras.hardware_decoding', 'Hardware decoding'), sel('hw_kind', opts, h.kind),
    t('cameras.hw_decode_help', 'How motion detection decodes the picture. Auto follows Settings, System, Hardware (by default NVIDIA first, then Intel Quick Sync, then VAAPI, among the ways that passed a test decode at start; else the processor). A way that fails later is replaced at once and tried again later.', {})) +
    '<div data-hwnode hidden>' + field(t('cameras.graphics_card', 'Graphics card'), '<select data-k="hw_node">' + nodeOpts + '</select>') + '</div>' +
    (multi ? '' : '<div class="hint" data-hwnow>' + decodeNow(c) + '</div>') + '</div>';
}
function wireHw(d, c) {
  const box = d.querySelector('[data-hwbox]');
  if (!box) return;
  const kind = box.querySelector('[data-k="hw_kind"]'), wrapN = box.querySelector('[data-hwnode]'), nodeSel = box.querySelector('[data-k="hw_node"]');
  let nodes = [];
  // The cards a way runs on: Windows display adapters for Direct3D 11, render nodes for VAAPI and Quick Sync.
  const mine = () => nodes.filter(n => (n.driver === 'd3d11') === (kind.value === 'd3d11va'));
  const show = () => { wrapN.hidden = !(mine().length > 1 && /^(vaapi|qsv|d3d11va)$/.test(kind.value)); };
  kind.addEventListener('change', () => { fillNodes(); show(); });
  const fillNodes = () => {
    if (!nodes.length) return;
    nodeSel.dataset.loaded = '1';
    const keep = nodeSel.value;
    const k = kind.value === 'qsv' ? 'qsv' : kind.value === 'd3d11va' ? 'd3d11va' : 'vaapi';
    nodeSel.innerHTML = '<option value="">' + t('cameras.first_that_works', 'first one that works') + '</option>' + mine().map(n => {
      const ts = (n.tests || []).filter(t => t.kind === k);
      const ok = ts.filter(t => t.ok).map(t => t.codec === 'hevc' ? 'H.265' : 'H.264');
      const how = !n.tests ? '' : !ts.length ? ' ' + t('cameras.not_tested', '(not tested)') : ok.length ? ' ' + (ok.length > 1 ? t('cameras.decodes_two', '(decodes {a} and {b})', { a: ok[0], b: ok[1] }) : t('cameras.decodes_one', '(decodes {a})', { a: ok[0] })) : ' ' + t('cameras.failed_test', '(failed the test)');
      return '<option value="' + esc(n.path) + '"' + (n.path === keep ? ' selected' : '') + '>' + esc((n.name || n.path + (n.driver ? ' ' + n.driver : '')) + how) + '</option>';
    }).join('');
    if (keep && hwFits(keep, kind.value) && !nodes.some(n => n.path === keep)) nodeSel.insertAdjacentHTML('beforeend', '<option value="' + esc(keep) + '" selected>' + esc(keep) + '</option>');
  };
  api('/api/hwdecode').then(r => {
    nodes = r.nodes || [];
    if (nodes.some(n => n.driver === 'd3d11') && !kind.querySelector('option[value="d3d11va"]')) kind.insertAdjacentHTML('beforeend', '<option value="d3d11va">Direct3D 11</option>');
    fillNodes(); show();
  }).catch(() => {});
  show();
}
// No sub stream, and motion decodes a large main stream on the processor.
// (The same test as the Status note: a network camera, not a battery one, with no sub stream.)
const NET_RE = /^(rtsps?|https?):\/\//i;
function subWarnHtml(c) {
  const x = c.decode;
  if (c.sub_url || !x || !x.heavy_main || !NET_RE.test(c.url || '') || c.on_demand) return '';
  if (c.no_sub_ok) return '<div class="hint" data-subok>' + t('cameras.not_noting_sub', 'Not noting the missing sub stream for this camera.') + ' <button type="button" class="btn link" data-subnote="1">' + t('cameras.note_it_again', 'Note it again') + '</button></div>';
  const m = x.main || x;
  return '<div class="cs-subwarn" data-subwarn role="status"><p>' + ic('alert') + ' ' + t('cameras.motion_decoding', "Motion is decoding the full-size stream ({size}) on the processor. Adding the camera's sub stream cuts CPU use a lot.", { size: esc(m.width + 'x' + m.height + ' ' + (m.codec || '')) }) + '</p>' +
    '<div class="cs-subwarn-act"><button type="button" class="btn" data-subfind>' + t('cameras.find_sub_stream', 'Find the sub stream') + '</button><button type="button" class="btn" data-subnote="0" title="' + t('cameras.only_one_stream', 'For a camera that has only one stream') + '">' + t('cameras.dont_warn', "Don't warn about this camera") + '</button></div><div data-subres></div></div>';
}
// "Don't warn about this camera" / "Note it again": saved at once (no_sub_ok), nothing else.
function wireSubNote(d, c) {
  d.querySelectorAll('[data-subnote]').forEach(b => {
    b.onclick = async () => {
      const ok = b.dataset.subnote === '0';
      b.disabled = true;
      try { await api('/api/cameras/' + c.id, { method: 'PUT', json: { no_sub_ok: ok } }); }
      catch (e) { b.disabled = false; toast(t('cameras.could_not_save', 'Could not save: {error}', { error: e.message || e })); return; }
      const box = b.closest('[data-subwarn], [data-subok]');
      if (box) box.outerHTML = '<div class="hint">' + (ok ? t('cameras.status_no_longer_notes', 'Status no longer notes the missing sub stream for this camera.', {}) : t('cameras.status_notes_again', 'Status notes the missing sub stream again.', {})) + '</div>';
      toast(t('cameras.saved', 'Saved'), { kind: 'ok' });
      refreshCameras();
    };
  });
}
function wireSubFind(d, c, ctx) {
  const box = d.querySelector('[data-subwarn]');
  if (!box) return;
  const btn = box.querySelector('[data-subfind]'), res = box.querySelector('[data-subres]');
  btn.onclick = async () => {
    btn.disabled = true; res.textContent = t('cameras.looking_sub_stream', 'Looking for the sub stream (this can take a few seconds)...', {});
    let r;
    try { r = await api('/api/cameras/' + c.id + '/sub-suggest', { json: {} }); } catch (e) { res.textContent = t('cameras.could_not_look_now', 'Could not look just now: {error}', { error: e.message || e }); btn.disabled = false; return; }
    btn.disabled = false;
    const list = r.suggestions || [];
    if (!list.length) { res.textContent = t('cameras.no_sub_stream_found', 'No sub stream found. Look for "sub stream" or "substream" in the camera\'s manual, and enter its address above.', {}); return; }
    res.innerHTML = list.map((x, i) => '<div class="cs-subcand"><code>' + esc(x.url) + '</code> <span class="muted">' + (x.from === 'onvif' ? t('cameras.from_camera_onvif', 'from the camera (ONVIF)', {}) : t('cameras.usual_address', 'the usual address for this kind of camera', {})) + (x.works ? '' : t('cameras.not_played_now', '; it did not play just now', {})) + '</span>' +
      (x.works ? ' <button type="button" class="btn" data-subuse="' + i + '">' + t('cameras.use_this_sub_stream', 'Use this sub stream') + '</button>' : '') + '</div>').join('');
    res.querySelectorAll('[data-subuse]').forEach(b => {
      b.onclick = () => {
        const u = list[Number(b.dataset.subuse)].url;
        const dlg = openDlg(t('cameras.use_this_sub_stream_q', 'Use this sub stream?'), t('cameras.use_sub_stream_dialog', '<p>Save <code>{url}</code> as the sub stream of {name}? Motion detection and the Live grid then use it; recording keeps the main stream. The camera reconnects.</p>', { url: esc(u), name: esc(c.name) }) +
          '<div class="row"><button type="button" class="btn" data-no>' + t('cameras.cancel', 'Cancel') + '</button><button type="button" class="primary" data-yes>' + t('cameras.save', 'Save') + '</button></div>', true);
        dlg.querySelector('[data-no]').onclick = () => dlg.__close();
        dlg.querySelector('[data-yes]').onclick = async (ev) => {
          ev.target.disabled = true;
          try { await api('/api/cameras/' + c.id, { method: 'PUT', json: { sub_url: u } }); }
          catch (e) { ev.target.disabled = false; toast(t('cameras.could_not_save_sub', 'Could not save the sub stream: {error}', { error: e.message || e })); return; }
          dlg.__close();
          addrSetSub(d, u);
          box.hidden = true;
          // Only what the PUT wrote is saved now; other edits in the section stay unsaved.
          addrRebaseSub(d);
          ctx.rebaseEls([d.querySelector('[data-k="sub_url"]')]);
          toast(t('cameras.saved_sub_stream', 'Saved. {name} now uses its sub stream for motion.', { name: c.name }), { kind: 'ok' });
          refreshCameras();
        };
      };
    });
  };
}

function streamHtml(c, isNew) {
  const s = parseSource(c.url);
  if (c.capture) s.kind = 'helper';
  const net = s.kind === 'net';
  const q = s.q;
  return field(t('cameras.source', 'Source'), sel('src', [['net', t('cameras.network_camera', 'Network camera (RTSP / HTTP)', {})], ['device', t('cameras.local_device', 'Local device (webcam or capture card)', {})], ['screen', t('cameras.screen', 'Screen', {})], ['helper', t('cameras.another_computer', 'Another computer (screen capture)', {})], ['push', t('cameras.pushed_stream', 'Pushed stream (OBS, ffmpeg...)', {})]], s.kind)) +
    helperHtml(c) +
    '<div data-src="net"' + (net ? '' : ' hidden') + '>' +
      addrHtml(c, isNew, net) +
      (isNew ? '' : subWarnHtml(c)) +
      (isNew || c.id == null ? '' : onvifHtml(c)) +
    '</div>' +
    '<div data-src="device"' + (s.kind === 'device' ? '' : ' hidden') + '>' +
      field(t('cameras.device', 'Device'), '<select data-k="dev"><option value="">' + t('cameras.loading_lc', 'loading...') + '</option></select>') +
      '<div data-devother hidden>' + field(t('cameras.device_name_path', 'Device name or path', {}), text('dev_name', s.kind === 'device' ? s.name : '', 'placeholder="' + t('cameras.device_placeholder', 'USB Video  or  /dev/video0') + '" spellcheck="false"')) + '</div>' +
      field(t('cameras.size_optional', 'Size (optional)', {}), text('dev_size', s.kind === 'device' ? q.size : '', 'placeholder="' + t('cameras.size_placeholder', 'device default, e.g. 1920x1080') + '" spellcheck="false"')) +
      field(t('cameras.frame_rate_optional', 'Frame rate (optional)', {}), text('dev_fps', s.kind === 'device' ? q.fps : '', 'type="number" min="1" max="120" placeholder="' + t('cameras.device_default', 'device default') + '"')) +
      field(t('cameras.audio_input', 'Audio input', {}), '<select data-k="dev_audio"><option value="">' + t('cameras.none_lc', 'none') + '</option></select>') +
    '</div>' +
    '<div data-src="screen"' + (s.kind === 'screen' ? '' : ' hidden') + '>' +
      field(t('cameras.monitor', 'Monitor'), text('scr_mon', s.kind === 'screen' ? s.name : '', 'type="number" min="0" placeholder="' + t('cameras.whole_desktop', 'whole desktop') + '"'), t('cameras.monitor_hint', 'Blank captures the whole desktop. A number picks one monitor (0 = first; Windows).')) +
      field(t('cameras.frame_rate', 'Frame rate'), text('scr_fps', s.kind === 'screen' ? (q.fps || 15) : 15, 'type="number" min="1" max="60"')) +
      field(t('cameras.region_optional', 'Region (optional)'), text('scr_region', s.kind === 'screen' ? q.region : '', 'placeholder="x,y,width,height" spellcheck="false"')) +
    '</div>' +
    '<div data-src="push"' + (s.kind === 'push' ? '' : ' hidden') + '>' +
      field(t('cameras.stream_key', 'Stream key'), '<span class="cs-ovin"><input data-k="push_key" value="' + esc(s.kind === 'push' ? s.name : newKey()) + '" spellcheck="false" readonly><button type="button" class="cs-reset" data-newkey title="' + t('cameras.make_new_key', 'Make a new key (senders using the old one stop working)') + '">' + t('cameras.new_key', 'New key') + '</button></span>',
        t('cameras.key_private', 'The key is the password for sending to this camera. Keep it private.')) +
      '<div class="cs-push" data-pushinfo></div>' +
      (isNew ? '' : '<div class="hint" data-pushstate>' + pushState(c) + '</div>') +
    '</div>' +
    '<div class="hint" data-localhint' + (s.kind === 'device' || s.kind === 'screen' ? '' : ' hidden') + '>' + LOCAL_HINT + '</div>' +
    '<div class="hint" data-devnote hidden></div>' +
    (isNew ? '' : '<div class="hint">' + (c.ffmpeg_why ? t('cameras.receiving_why', 'Receiving: {ingest}. Why: {why}.', { ingest: esc(c.ingest || t('cameras.unknown', 'unknown')), why: esc(c.ffmpeg_why) }) : t('cameras.receiving', 'Receiving: {ingest}', { ingest: esc(c.ingest || t('cameras.unknown', 'unknown')) })) + '</div>' + reencodeHtml(c)) +
    (isNew || !c.via ? '' : '<div class="hint">' + (c.via_note ? t('cameras.connected_by_note', 'Connected by: {via}. {note}', { via: esc(c.via), note: esc(c.via_note) }) : t('cameras.connected_by', 'Connected by: {via}', { via: esc(c.via) })) + '</div>') +
    // Stopped trying (a refused password): one more try with the saved settings (#41).
    (isNew || !c.stopped || c.enabled === false ? '' : '<div class="row"><button type="button" class="btn" data-retry>' + esc(t('cameras.try_again', 'Try again')) + '</button></div>');
}
// The ffmpeg pipeline re-encodes the full-size recording (burned-in text, Direct copy off).
function reencodeHtml(c) {
  const x = c.decode;
  if (!x || !x.reencode || !(c.ingest || '').startsWith('ffmpeg')) return '';
  return '<div class="hint' + (x.reencode_hw ? '' : ' warn') + '" role="status">' + esc(x.reencode) + (x.encoder_note ? ' ' + t('cameras.not_on_gpu', 'Not on the graphics card: {why}.', { why: esc(x.encoder_note) }) : '') + '</div>';
}

// A random stream key for a pushed camera (letters and digits only, URL-safe).
function newKey() {
  const a = new Uint8Array(18);
  crypto.getRandomValues(a);
  return [...a].map(b => 'abcdefghijkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789'[b % 56]).join('');
}
function pushState(c) {
  const s = c.push_sender;
  if (!s) return t('cameras.waiting_sender', 'Waiting for a sender. Nothing is being received right now.');
  const m = Math.floor(s.seconds / 60);
  return t('cameras.receiving_from_for', 'Receiving from {from} for {time}.', { from: esc(s.from), time: m ? t('cameras.n_min', '{n} min', { n: m }) : s.seconds + ' s' });
}
// Where and how to send: OBS (RTMP) and ffmpeg (HTTPS) settings for this key.
function drawPushInfo(d) {
  const box = d.querySelector('[data-pushinfo]');
  if (!box) return;
  const key = d.querySelector('[data-k="push_key"]').value;
  const host = location.hostname.includes(':') ? '[' + location.hostname + ']' : location.hostname;
  const srv = (D && D.server) || {};
  const rtmp = srv.rtmp_port ? 'rtmp://' + host + ':' + srv.rtmp_port + '/live' : '';
  const https = location.origin + '/push/' + key;
  const row = (label, val) => '<div class="cs-pushrow"><span>' + label + '</span><code>' + esc(val) + '</code><button type="button" class="cs-reset" data-copytext="' + esc(val) + '">' + t('cameras.copy', 'Copy') + '</button></div>';
  box.innerHTML =
    '<div class="sec">' + t('cameras.obs_tools', 'OBS and other RTMP tools') + '</div>' +
    (rtmp ? row(t('cameras.server', 'Server'), rtmp) + row(t('cameras.stream_key', 'Stream key'), key) : '<div class="hint">' + t('cameras.rtmp_off', 'RTMP is turned off (rtmp_port = 0).') + '</div>') +
    '<div class="hint">' + t('cameras.obs_instructions', 'In OBS: Settings, Stream, Service "Custom...", then paste these. Use H.264 video and AAC audio, with a keyframe every 2 seconds. RTMP is not encrypted: use it on your own network or over Tailscale.') + '</div>' +
    '<div class="sec">' + t('cameras.ffmpeg_https', 'ffmpeg (over HTTPS)') + '</div>' +
    row(t('cameras.address', 'Address'), https) +
    row(t('cameras.example', 'Example'), 'ffmpeg -re -i INPUT -c:v libx264 -preset veryfast -g 50 -c:a aac -f flv -tls_verify 0 ' + https) +
    '<div class="hint">' + t('cameras.any_flv', 'Any FLV stream (H.264 or H.265 video, AAC audio) sent with PUT or POST works. The port opens automatically when you save.') + '</div>';
}

// Show the fields for the chosen source; fill the device lists from the server once.
function wireSource(d, c) {
  const srcSel = d.querySelector('[data-k="src"]');
  const devSel = d.querySelector('[data-k="dev"]');
  const audSel = d.querySelector('[data-k="dev_audio"]');
  const other = d.querySelector('[data-devother]');
  const note = d.querySelector('[data-devnote]');
  const cur = parseSource(c.url);
  let loaded = false;
  const hw = wireHelper(d, c);
  const show = () => {
    const k = srcSel.value;
    d.querySelectorAll('[data-src]').forEach(b => { b.hidden = b.dataset.src !== k; });
    const local = k === 'device' || k === 'screen';
    d.querySelector('[data-localhint]').hidden = !local;
    note.hidden = !local || !note.textContent;
    if (local && !loaded) { loaded = true; load(); }
    if (k === 'push') drawPushInfo(d);
    if (k === 'helper') hw.load();
  };
  const rt = d.querySelector('[data-retry]');
  if (rt) rt.onclick = async () => {
    rt.disabled = true;
    try {
      const r = await api('/api/cameras/' + c.id + '/retry', { json: {} });
      toast(r.retried ? t('cameras.trying_again', 'Trying again with the saved settings') : t('cameras.not_stopped', 'This camera is already trying to connect'), { kind: 'ok', ms: 3000 });
      rt.closest('.row').remove();
      refreshCameras();
    } catch (e) { toast(errText(e), { kind: 'err' }); rt.disabled = false; }
  };
  const nk = d.querySelector('[data-newkey]');
  if (nk) nk.onclick = () => { d.querySelector('[data-k="push_key"]').value = newKey(); drawPushInfo(d); };
  d.addEventListener('click', async (e) => {
    const b = e.target.closest('[data-copytext]'); if (!b) return;
    try { await navigator.clipboard.writeText(b.dataset.copytext); b.textContent = t('cameras.copied', 'Copied'); setTimeout(() => { b.textContent = t('cameras.copy', 'Copy'); }, 1200); }
    catch (err) { toast(t('cameras.copy_failed', 'Copy did not work here: select the text instead')); }
  });
  devSel.onchange = () => { other.hidden = devSel.value !== OTHER; };
  async function load() {
    let r = { video: [], audio: [], screen: [] };
    try { r = await api('/api/devices'); } catch (e) { r.note = t('cameras.could_not_list_devices', 'Could not list devices: {why}', { why: e.body || e.message }); }
    const curName = cur.kind === 'device' ? cur.name : '';
    const names = (r.video || []).map(v => [parseSource(v.url).name, v.name]);
    if (curName && !names.some(([n]) => n === curName)) names.unshift([curName, t('cameras.not_found_now', '{name} (not found now)', { name: curName })]);
    devSel.innerHTML = (names.length ? '' : '<option value="">' + t('cameras.no_devices_found', 'no devices found') + '</option>') +
      names.map(([n, label]) => '<option value="' + esc(n) + '"' + (n === curName ? ' selected' : '') + '>' + esc(label) + '</option>').join('') +
      '<option value="' + OTHER + '">' + t('cameras.other_type_name', 'Other (type a name or path)...') + '</option>';
    if (!names.length) devSel.value = OTHER;
    devSel.onchange();
    const curAud = cur.kind === 'device' ? (cur.q.audio || '') : '';
    const auds = (r.audio || []).map(a => a.name);
    if (curAud && !auds.includes(curAud)) auds.unshift(curAud);
    audSel.innerHTML = '<option value="">' + t('cameras.none_lc', 'none') + '</option>' + auds.map(a => '<option value="' + esc(a) + '"' + (a === curAud ? ' selected' : '') + '>' + esc(a) + '</option>').join('');
    note.textContent = r.note || '';
    note.hidden = srcSel.value === 'net' || !note.textContent;
  }
  srcSel.onchange = show;
  show();
}

// The stream URL from the Stream tab ('' when incomplete).
function sourceUrl(d) {
  const v = (k) => { const el = d.querySelector('[data-k="' + k + '"]'); return el ? el.value.trim() : ''; };
  const kind = v('src');
  if (kind === 'device') {
    const dev = d.querySelector('[data-k="dev"]').value;
    const name = dev === OTHER || dev === '' ? v('dev_name') : dev;
    if (!name) return '';
    return buildLocalUrl('device', name, { size: v('dev_size'), fps: v('dev_fps'), audio: v('dev_audio') });
  }
  if (kind === 'screen') return buildLocalUrl('screen', v('scr_mon'), { fps: v('scr_fps'), region: v('scr_region').replace(/\s+/g, '') });
  if (kind === 'push') return 'push://' + v('push_key');
  return v('url');
}

// ---- "Default or custom" fields: blank/Default = use the shared setting ----
// D holds the shared defaults (from /api/settings) while a window is being built.
let D = null;
const CH_LABEL = { push: t('cameras.ch_browser', 'Browser notifications'), email: t('cameras.ch_email', 'Email'), telegram: 'Telegram', ntfy: 'ntfy', pushover: 'Pushover', webhook: 'Webhook', home_assistant: 'Home Assistant', image_post: t('cameras.ch_image_post', 'Image post'), action: t('cameras.ch_action', 'Action command') };
const pct = (x, dp) => (x == null ? '' : +(x * 100).toFixed(dp == null ? 3 : dp));
// A number override: placeholder shows the default; the reset link clears it.
function ovNum(k, label, val, dflt, extra, hint) {
  const ph = dflt == null || dflt === '' ? t('cameras.default', 'Default') : t('cameras.default_value', 'Default: {value}', { value: dflt });
  return '<label class="cs-f cs-ov"><span>' + label + '</span><span class="cs-ovin"><input data-ov data-k="' + k + '" value="' + esc(val == null ? '' : val) + '" placeholder="' + esc(ph) + '" ' + (extra || '') + '>' +
    '<button type="button" class="cs-reset" data-reset="' + k + '" title="' + t('cameras.use_the_default', 'Use the default') + '"' + (val == null || val === '' ? ' hidden' : '') + '>' + t('cameras.default', 'Default') + '</button></span></label>' +
    (hint ? '<div class="hint">' + hint + '</div>' : '');
}
// A choice override: the first option is "Default (current default)".
function ovSel(k, label, opts, val, dfltLabel, hint) {
  return field(label, sel(k, [['', t('cameras.default_paren', 'Default ({what})', { what: dfltLabel })]].concat(opts), val == null ? '' : val).replace('<select ', '<select data-ov '), hint);
}

// ---- Remembered spots (AI): how many, and a button to forget them. No inputs here: it is not
// part of the form's saved values. ----
function spotsHtml() {
  return '<div class="cs-f" data-spots><span>' + t('cameras.remembered_spots', 'Remembered spots') + '</span><span class="cs-spots-v"><span class="muted" data-spots-text>' + t('cameras.looking', 'Looking…') + '</span>' +
    '<button type="button" class="btn" data-spots-forget hidden>' + t('cameras.forget_remembered_spots', 'Forget remembered spots') + '</button></span></div>';
}
function spotsText(v) {
  const n = v.remembered + v.marked;
  if (!n) return v.learning ? t('cameras.none_yet_ai_watching', 'None yet. AI is watching {n, plural, one {# spot} other {# spots}} where it has seen something.', { n: v.learning }) : t('cameras.none', 'None.');
  const parts = [];
  if (v.remembered) parts.push(v.on ? t('cameras.n_remembered', '{n} remembered', { n: v.remembered }) : t('cameras.n_remembered_off', '{n} remembered (not used while “Ignore objects that have not moved” is off)', { n: v.remembered }));
  if (v.marked) parts.push(t('cameras.n_marked_not_real', '{n} marked not real', { n: v.marked }));
  return parts.join(', ') + '.';
}
function wireSpots(d, c) {
  const box = d.querySelector('[data-spots]');
  if (!box) return;
  const txt = box.querySelector('[data-spots-text]'), btn = box.querySelector('[data-spots-forget]');
  const load = async () => {
    try {
      const v = await api('/api/cameras/' + c.id + '/spots');
      txt.textContent = spotsText(v);
      btn.hidden = !(v.remembered + v.marked + v.learning);
    } catch (e) { txt.textContent = t('cameras.could_not_be_read', 'Could not be read.'); }
  };
  btn.onclick = () => {
    confirmDlg(t('cameras.forget_remembered_spots', 'Forget remembered spots'), t('cameras.forget_msg', 'This happens right now, not when you press Save. <b>{name}</b> forgets every spot it has learned and every spot marked not real, so what AI sees there alerts again until it learns them again. Recordings and past events are not touched.', { name: esc(c.name) }), t('cameras.forget_them', 'Forget them'), async () => {
      btn.disabled = true;
      try {
        const r = await api('/api/cameras/' + c.id + '/spots/forget', { json: {} });
        toast(t('cameras.forgot_n', '{n, plural, one {Forgot # spot} other {Forgot # spots}}: what AI sees there alerts again.', { n: r.forgot }), { kind: 'ok' });
        await load();
      } finally { btn.disabled = false; }
    }, (e) => toast(t('cameras.could_not_forget_them', 'Could not forget them: {error}', { error: e.message || e }), { kind: 'err' }));
  };
  load();
}

// ---- Motion sensitivity: Low / Medium / High, like Settings. The five fields it sets stay below
// under More settings; a camera whose five fields hold no override uses the server's choice. ----
const MO_FIELDS = { stMinObj: 'min_object', stContrast: 'contrast', stTravel: 'min_travel', stMinFrames: 'min_frames', stSens: 'sensitivity' };
const MO_NAMES = { low: t('cameras.mo_low', 'Low'), medium: t('cameras.mo_medium', 'Medium'), high: t('cameras.mo_high', 'High') };
const moNear = (a, b) => a !== '' && Math.abs(parseFloat(a) - b) < 1e-6;
// The level the server-wide motion settings amount to ('' when none of the three fits).
function serverMotionLevel() {
  const m = (D && D.motion) || null;
  if (!m) return '';
  const cur = { stMinObj: +((m.min_object != null ? m.min_object : 0.002) * 100).toFixed(3), stContrast: m.contrast != null ? m.contrast : 25,
    stTravel: +((m.min_travel != null ? m.min_travel : 0.03) * 100).toFixed(2), stMinFrames: m.min_frames, stSens: m.sensitivity };
  for (const [lv, p] of Object.entries(MOTION_PRESETS)) if (Object.entries(p).every(([k, x]) => moNear(String(cur[k]), x))) return lv;
  return '';
}
function motionLevelHtml() {
  const sv = serverMotionLevel();
  return '<div class="cs-f"><span>' + t('cameras.motion_sensitivity', 'Motion sensitivity') + '</span><select data-lv aria-label="' + t('cameras.motion_sensitivity', 'Motion sensitivity') + '">' +
    '<option value="">' + (sv ? t('cameras.use_server_setting_level', "Use the server's setting ({level})", { level: MO_NAMES[sv] }) : t('cameras.use_server_setting', "Use the server's setting")) + '</option>' +
    Object.entries(MO_NAMES).map(([k, name]) => '<option value="' + k + '">' + name + '</option>').join('') + '</select></div>' +
    '<div class="hint" data-lvhint>' + t('cameras.motion_level_hint', 'Low ignores more (shadows, rain, trees). High notices smaller and fainter movement. The exact numbers are under More settings.') + '</div>';
}
// Keep the level choice in step with the five fields (and the other way round on a change).
function wireMotionLevel(d) {
  const lv = d.querySelector('[data-lv]');
  if (!lv) return;
  const f = (k) => d.querySelector('[data-k="' + k + '"]');
  const hint = d.querySelector('[data-lvhint]');
  const base = hint.textContent;
  const setOpt = (val, text) => {
    let o = lv.querySelector('option[data-x]');
    if (!val) { if (o) o.remove(); return; }
    if (!o) { o = document.createElement('option'); o.dataset.x = '1'; lv.appendChild(o); }
    o.value = val; o.textContent = text;
  };
  const sync = () => {
    const vals = {}; let mixed = false, empty = 0;
    for (const [k, key] of Object.entries(MO_FIELDS)) {
      const el = f(key); if (!el) return;
      vals[k] = el.value.trim();
      if (vals[k] === '') { empty++; if (el.classList.contains('mixed') && el.placeholder === t('cameras.mixed', 'Mixed')) mixed = true; }
    }
    let level = null;
    if (mixed) level = 'mixed';
    else if (empty === 5) level = '';
    else for (const [name, p] of Object.entries(MOTION_PRESETS)) if (Object.entries(p).every(([k, x]) => moNear(vals[k], x))) level = name;
    if (level === null) {
      level = 'custom';
      setOpt('custom', vals.stMinObj !== '' ? t('cameras.custom_smallest', 'Custom (smallest object {pct}%)', { pct: vals.stMinObj }) : t('cameras.custom', 'Custom'));
    } else if (level === 'mixed') setOpt('mixed', t('cameras.mixed', 'Mixed'));
    else setOpt('', '');
    lv.value = level;
    hint.textContent = level === 'custom' ? t('cameras.custom_hint', 'Custom: set under More settings. Pick Low, Medium or High to replace it.') : level === 'mixed' ? t('cameras.mixed_hint', 'These cameras differ. Pick a level to set it on all of them.') : base;
  };
  lv.addEventListener('change', () => {
    const val = lv.value;
    if (val !== '' && !MOTION_PRESETS[val]) return;
    for (const [k, key] of Object.entries(MO_FIELDS)) {
      const el = f(key);
      el.value = val === '' ? '' : MOTION_PRESETS[val][k];
      if (val === '') el.placeholder = t('cameras.default', 'Default');
      el.dispatchEvent(new Event('input', { bubbles: true }));
    }
    sync();
  });
  d.addEventListener('input', (e) => { if (e.target !== lv) sync(); });
  d.addEventListener('click', (e) => { if (e.target.closest('[data-reset]')) setTimeout(sync, 0); });
  sync();
}

function groupsHtml(c) {
  const all = [...new Set(state.cams.flatMap(x => x.groups || (x.group ? [x.group] : [])))].sort((x, y) => x.localeCompare(y));
  const mine = new Set(c.groups || []);
  return '<div class="cs-f"><span>' + t('cameras.groups', 'Groups') + '</span><div class="cs-groups" data-groups>' +
    all.map(g => '<button type="button" class="chip' + (mine.has(g) ? ' on' : '') + '" data-g="' + esc(g) + '" aria-pressed="' + mine.has(g) + '">' + esc(g) + '</button>').join('') +
    '<input data-k="newgroup" placeholder="' + t('cameras.new_group', 'New group...') + '" class="cs-newgroup"></div></div>' +
    '<div class="hint">' + t('cameras.groups_hint', 'A camera can be in several groups. Click a group to add or remove it; type a new name and press Enter.') + '</div>';
}
function readGroups(d) {
  const out = [...d.querySelectorAll('[data-groups] .chip.on')].map(b => b.dataset.g);
  const ng = d.querySelector('[data-k="newgroup"]');   // (not on an operator's panel)
  const extra = ng ? ng.value.split(',').map(x => x.trim()).filter(Boolean) : [];
  for (const g of extra) if (!out.some(x => x.toLowerCase() === g.toLowerCase())) out.push(g);
  return out;
}
function wireGroups(d) {
  const box = d.querySelector('[data-groups]');
  box.onclick = (e) => { const b = e.target.closest('.chip'); if (!b) return; b.classList.toggle('on'); b.setAttribute('aria-pressed', String(b.classList.contains('on'))); };
  const inp = d.querySelector('[data-k="newgroup"]');
  inp.onkeydown = (e) => {
    if (e.key !== 'Enter') return;
    e.preventDefault();
    for (const g of inp.value.split(',').map(x => x.trim()).filter(Boolean)) {
      let b = [...box.querySelectorAll('.chip')].find(x => x.dataset.g.toLowerCase() === g.toLowerCase());
      if (!b) { b = document.createElement('button'); b.type = 'button'; b.className = 'chip'; b.dataset.g = g; b.textContent = g; box.insertBefore(b, inp); }
      b.classList.add('on'); b.setAttribute('aria-pressed', 'true');
    }
    inp.value = '';
  };
}

function alertsHtml(c, multi) {
  const chans = (D && D.alert_channels) || [];
  const all = c.alert_channels == null;
  const arm = multi || !c.name || OP ? '' : '<div class="cs-arm"><div class="sec" style="margin-top:0">' + t('cameras.when_watches', 'When this camera watches') + '</div><div class="hint" style="margin-top:0">' + t('cameras.when_watches_hint', "From the active profile and schedule, whether you are Armed and this camera's windows. Includes your unsaved changes.") + '</div><div data-armhost><span class="muted">' + t('cameras.loading', 'Loading...') + '</span></div></div>';
  return [arm +
    ovSel('alerts', t('cameras.notifications', 'Notifications'), [['1', t('cameras.on_lc', 'on')], ['0', t('cameras.off_lc', 'off')]], c.alerts == null ? null : c.alerts ? '1' : '0', t('cameras.on_lc', 'on'),
      t('cameras.off_events', 'Off: events are still recorded and still reported over MQTT, just not sent anywhere.')) +
    timeRange('alert_schedule', t('cameras.alert_window', 'Alert window'), c.alert_schedule, '07:00', '22:00', t('cameras.notify_hours_note', 'Notify only during these hours. Recording is not affected.')) +
    (multi ? '' : notifyForHtml(c)) +
    (multi || OP ? '' : '<div class="cs-f"><span>' + t('cameras.send_through', 'Send through') + '</span><div class="cs-chans">' +
    '<label class="asys-chk"><input type="checkbox" data-chall' + (all ? ' checked' : '') + '> ' + t('cameras.all_services', 'All services that are set up (default)') + '</label>' +
    chans.map(ch => '<label class="asys-chk' + (ch.configured ? '' : ' muted') + '"><input type="checkbox" data-ch="' + ch.id + '"' +
      (all ? ' checked disabled' : (c.alert_channels.includes(ch.id) ? ' checked' : '')) + '> ' + esc(CH_LABEL[ch.id] || ch.id) + (ch.configured ? '' : ' ' + t('cameras.not_set_up', '(not set up)')) + '</label>').join('') +
    '</div></div><div class="hint">' + t('cameras.services_set_up_once', 'Services are set up once under Settings, Detection &amp; alerts, Alerts.') + '</div>') + '',
    ovSel('alert_priority', t('cameras.priority', 'Priority'), [['low', t('cameras.prio_low', 'low (quiet)')], ['normal', t('cameras.prio_normal', 'normal')], ['high', t('cameras.prio_high', 'high')], ['urgent', t('cameras.prio_urgent', 'urgent')]], c.alert_priority, { low: t('cameras.prio_low', 'low (quiet)'), normal: t('cameras.prio_normal', 'normal'), high: t('cameras.prio_high', 'high'), urgent: t('cameras.prio_urgent', 'urgent') }[(D && D.alerts.priority) || 'normal'] || (D && D.alerts.priority),
      t('cameras.priority_hint', 'For ntfy and Pushover. High usually gets through Do Not Disturb; urgent makes Pushover repeat until you acknowledge it.')) +
    (OP ? '' : ovSel('alert_picture', t('cameras.picture', 'Picture in alerts'), [['1', t('cameras.picture_on', 'sent')], ['0', t('cameras.picture_off', 'not sent')]], c.alert_picture == null ? null : c.alert_picture ? '1' : '0',
      D && D.alerts.alert_picture === false ? t('cameras.picture_off', 'not sent') : t('cameras.picture_on', 'sent'),
      t('cameras.picture_hint', 'Not sent: ntfy, Pushover, Telegram and email get text only, and Image post sends nothing for this camera.'))) +
    ovNum('alert_interval', t('cameras.alert_interval_label', 'At most one alert every (s)'), c.alert_interval, D ? (D.alerts.min_interval || 0) + ' s' : '', 'type="number" min="0" step="5"', t('cameras.alert_interval_note', '0 = no limit.')) +
    (multi ? '' : visitHtml(c) + nightHtml(c) + screenAlertsHtml(c)) +
    (multi || OP ? '' : strangersHtml(c)) +
    '<div class="sec">' + t('cameras.no_motion_alert_sec', 'No-motion alert') + '</div>' +
    field(t('cameras.no_motion_label', 'Alert after no motion for (min)'), text('no_motion_minutes', c.no_motion_minutes || '', 'type="number" min="0" max="10080" step="5" placeholder="' + t('cameras.off_lc', 'off') + '"'),
      t('cameras.no_motion_desc', 'For a pet or a person living alone: a message when nothing has moved here for this long, and another once something moves again. Empty or 0 = off. Works even when you are Disarmed.')) +
    timeRange('no_motion_schedule', t('cameras.no_motion_schedule_label', 'Watch only during'), c.no_motion_schedule, '07:00', '21:00', t('cameras.no_motion_schedule_desc', 'Counting starts when this window opens.')) +
    (multi ? '' : soundHtml(c))];
}
// "Notify me for": everything (default) or only some objects. The rest are still
// detected, recorded and searchable.
// The objects "Notify me for" offers: person, vehicle, animal, the AI's labels, and those chosen.
export function alertObjectNames(aiLabels, mine) {
  const base = ['person', 'vehicle', 'animal'].concat(aiLabels || []);
  return [...new Set(base.map(x => String(x).toLowerCase()).concat((mine || []).map(x => String(x).toLowerCase())))];
}
// One chip per object, on when chosen; `attr` names the data attribute holding the object.
export function objectChipsHtml(names, mine, attr) {
  const low = (mine || []).map(x => String(x).toLowerCase());
  return names.map(n => '<button type="button" class="chip' + (low.includes(n) ? ' on' : '') + '" data-' + attr + '="' + esc(n) + '" aria-pressed="' + low.includes(n) + '">' + esc(objName(n)) + '</button>').join('');
}
function notifyForHtml(c) {
  const mine = c.alert_labels || [];
  const some = mine.length > 0;
  const names = alertObjectNames(c.ai_labels || (D && D.ai && D.ai.labels), mine);
  return field(t('cameras.notify_me_for', 'Notify me for'), sel('nf', [['all', t('cameras.everything_it_detects', 'Everything it detects')], ['some', t('cameras.only_certain_objects', 'Only certain objects')]], some ? 'some' : 'all'), '') +
    '<div class="cs-f" data-nfbox' + (some ? '' : ' hidden') + '><span>' + t('cameras.objects', 'Objects') + '</span><div class="cs-groups" data-nflist>' +
    objectChipsHtml(names, mine, 'nl') +
    '</div></div><div class="hint">' + t('cameras.doorbell_always', "Doorbell presses, sounds and packages always notify. Other objects are still detected, recorded and searchable; they just don't send a notification.") + (some ? '' : ' ' + t('cameras.pick_cut_down', 'Pick this to cut down on notifications.')) + '</div>' +
    quietAreasHtml(c);
}
// One alert per visit: after an alert, the same kind of object here stays quiet until it has been gone this long.
function visitHtml(c) {
  const on = c.alert_visit_secs > 0;
  return swHtml('data-visit-on', on, t('cameras.visit_title', 'One alert per visit'), t('cameras.visit_hint', 'While the same kind of object stays in view, you get one alert, not one every few minutes. A different kind (a person while the dog is out) still alerts at once.')) +
    '<div class="cs-f" data-visitbox' + (on ? '' : ' hidden') + '><span>' + t('cameras.visit_gone', 'A new visit starts after it was gone for (s)') + '</span><input data-k="visit_secs" type="number" min="5" max="86400" step="5" value="' + (on ? c.alert_visit_secs : 120) + '"></div>';
}
// Different objects at night: inside the night window, these objects replace "Notify me for".
function nightHtml(c) {
  const mine = c.alert_labels_night || [];
  const some = mine.length > 0;
  const names = alertObjectNames(c.ai_labels || (D && D.ai && D.ai.labels), mine);
  return '<div class="sec">' + t('cameras.night_title', 'Different objects at night') + '</div>' +
    timeRange('alert_night', t('cameras.night_window', 'Night window'), c.alert_night, '22:00', '06:00', t('cameras.night_hint', 'Inside this window, the objects below replace "Notify me for". Leave it off to use "Notify me for" all day.')) +
    field(t('cameras.night_notify', 'At night, notify me for'), sel('nnf', [['all', t('cameras.everything_it_detects', 'Everything it detects')], ['some', t('cameras.only_certain_objects', 'Only certain objects')]], some ? 'some' : 'all'), '') +
    '<div class="cs-f" data-nnbox' + (some ? '' : ' hidden') + '><span>' + t('cameras.objects', 'Objects') + '</span><div class="cs-groups" data-nnlist>' +
    objectChipsHtml(names, mine, 'nn') + '</div></div>';
}
// Sound and pop-up on screens that chose to play them (account menu, per device).
function screenAlertsHtml(c) {
  return '<div class="sec">' + t('cameras.screens_title', 'On screens') + '</div>' +
    field(t('cameras.sound_label', 'Sound on screens'), sel('alert_sound', [['off', t('cameras.sound_off', 'Off')], ['chime', t('cameras.sound_chime', 'Chime')], ['voice', t('cameras.sound_voice', 'Chime and spoken name')]], c.alert_sound || 'off'), t('cameras.sound_hint', 'Plays on screens with "Alert sounds" turned on, only for alerts that are sent.')) +
    swHtml('data-popup', c.alert_popup === true, t('cameras.popup_title', 'Pop up on screens'), t('cameras.popup_hint', 'A small live view opens on screens with "Pop up cameras on alerts" turned on.'));
}
// "Areas that don't notify": drawn with the zone editor in its quiet mode. Saved by the editor itself.
function quietAreasHtml(c) {
  const n = (c.alert_ignore_polys || []).length;
  return '<div class="cs-f"><span>' + t('cameras.areas_no_notify', "Areas that don't notify") + '</span><div class="cs-zones"><span data-qsum>' + quietSummary(n) + '</span>' +
    (c.id == null || c.remote ? '<span class="muted"> ' + t('cameras.save_camera_first_areas', 'Save the camera first to draw areas.') + '</span>' : ' <button type="button" class="btn" data-qedit>' + t('cameras.draw_areas', 'Draw areas') + '</button>') + '</div></div>' +
    '<div class="hint">' + t('cameras.things_here_detected', "Things here are still detected, recorded and searchable. They just don't send a notification.") + '</div>';
}
const quietSummary = (n) => (n ? t('cameras.n_quiet_areas', '{n, plural, one {# area} other {# areas}} (nothing seen only there sends a notification)', { n }) : t('cameras.none_notify', 'None: every object it detects can notify.'));
// Strangers: alert only for unknown faces and plates.
function strangersHtml(c) {
  const s = c.strangers || {};
  return '<div class="sec">' + t('cameras.strangers', 'Strangers') + '</div>' +
    '<div class="hint" style="margin-top:0">' + t('cameras.strangers_hint', 'Alert only when the person or vehicle is not known. Known faces (Settings, Smart features, Faces) and known plates (License plates) stay quiet: the event is still recorded and labeled. Needs AI on this camera, and faces or plates turned on for it. Alerts then say \u201cUnknown person at ...\u201d or \u201cUnknown car ABC123 in ...\u201d.') + '</div>' +
    swHtml('data-st-en', !!s.enabled, t('cameras.strangers_only_unknown', 'Only alert for unknown people and vehicles'), t('cameras.strangers_off_default', 'Off by default. The alert for this camera waits a few seconds for the faces to be looked at.')) +
    swHtml('data-st-un', s.unidentified_is_unknown !== false, t('cameras.strangers_count_unknown', 'Count people and vehicles that could not be identified as unknown'), t('cameras.strangers_count_desc', 'A person with no face visible, or a car whose plate was not read. Off: they stay quiet.')) +
    timeRange('strangers_schedule', t('cameras.strangers_schedule_label', 'Only during'), s.schedule, '22:00', '06:00', t('cameras.strangers_schedule_desc', 'Leave off to use this filter all day. With hours, it applies only inside them.')) +
    field(t('cameras.strangers_outside_label', 'Outside those hours'), sel('st_outside', [['normal', t('cameras.alert_as_usual', 'Alert as usual')], ['quiet', t('cameras.no_alerts_people_vehicles', 'No alerts for people and vehicles')]], s.outside || 'normal'), '') +
    swHtml('data-st-first', !!s.first_seen, t('cameras.strangers_first_alert', 'Alert only the first time an unknown person or vehicle appears'), t('cameras.strangers_first_desc', 'Someone or something unknown that was already seen in the last days stays quiet. Needs faces / plates on.')) +
    field(t('cameras.strangers_days_label', 'Not seen in the last (days)'), '<input data-k="st_days" type="number" min="1" max="60" step="1" value="' + (s.first_seen_days || 30) + '">', t('cameras.strangers_days_desc', 'Up to 60: unnamed faces are forgotten after 60 days.'));
}
function readStrangers(d) {
  const en = d.querySelector('[data-st-en]');
  if (!en) return undefined;
  const v = (k) => { const el = d.querySelector('[data-k="' + k + '"]'); return el ? el.value.trim() : ''; };
  const o = {
    enabled: en.checked, unidentified_is_unknown: d.querySelector('[data-st-un]').checked,
    schedule: v('strangers_schedule') || null, outside: v('st_outside') || 'normal',
    first_seen: d.querySelector('[data-st-first]').checked, first_seen_days: Math.max(1, Math.min(60, Math.round(Number(v('st_days')) || 30))),
  };
  return !o.enabled && !o.first_seen && o.unidentified_is_unknown && !o.schedule && o.outside === 'normal' && o.first_seen_days === 30 ? null : o;
}
// Loud-sound trigger: switch, two levels, a live meter, and (with sound
// names on) which sounds count.
const SOUND_NAMES = ['glass break', 'dog bark', 'alarm', 'shouting', 'bang', 'doorbell', 'knock', 'car horn', 'crying'];
// What each sound shows as (the English name is what is sent and stored).
const SOUND_LABEL = () => ({ 'glass break': t('cameras.snd_glass_break', 'glass break'), 'dog bark': t('cameras.snd_dog_bark', 'dog bark'), alarm: t('cameras.snd_alarm', 'alarm'), shouting: t('cameras.snd_shouting', 'shouting'), bang: t('cameras.snd_bang', 'bang'), doorbell: t('cameras.snd_doorbell', 'doorbell'), knock: t('cameras.snd_knock', 'knock'), 'car horn': t('cameras.snd_car_horn', 'car horn'), crying: t('cameras.snd_crying', 'crying') });
function soundHtml(c) {
  const mine = new Set(c.audio_sounds || []);
  return '<div class="sec">' + t('cameras.loud_sounds', 'Loud sounds') + '</div>' +
    '<label class="sw"><input type="checkbox" role="switch" data-snd' + (c.audio_trigger ? ' checked' : '') + '><span class="sw-track" aria-hidden="true"></span>' +
    '<span class="sw-text"><b>' + t('cameras.loud_starts_event', 'A loud sound starts an event') + '</b><small>' + t('cameras.loud_starts_event_desc', 'A sudden sound much louder than usual here (glass, a bang, a shout, a dog) is recorded and alerts like motion, in the same arm window. The camera must send sound; the Audio setting can stay off.') + '</small></span></label>' +
    ovNum('audio_margin_db', t('cameras.louder_by', 'Louder than usual by (dB)'), c.audio_margin_db, '20 dB', 'type="number" min="3" max="60" step="1"', t('cameras.louder_by_hint', 'Lower hears quieter sounds, and gives more false alarms.')) +
    ovNum('audio_min_db', t('cameras.at_least_db', 'And at least (dB)'), c.audio_min_db, '-45 dB', 'type="number" min="-90" max="0" step="1"', t('cameras.at_least_db_hint', 'How loud in itself: 0 is the loudest the microphone reports, a quiet room is about -60.')) +
    (c.id == null || OP ? '' : '<div class="snd-meter" data-sndm><div class="snd-bar" title="' + t('cameras.sound_level_title', 'Sound level now (bar), usual level (gray line), loud from (amber line)') + '"><span class="snd-lvl"></span><span class="snd-bg"></span><span class="snd-thr"></span></div><div class="hint" data-sndt>' + t('cameras.listening', 'Listening...') + '</div></div>') +
    '<div class="cs-f"><span>' + t('cameras.only_these_sounds', 'Only these sounds') + '</span><div class="cs-groups" data-sndlist>' +
    SOUND_NAMES.map(n => '<button type="button" class="chip' + (mine.has(n) ? ' on' : '') + '" data-sn="' + esc(n) + '" aria-pressed="' + mine.has(n) + '">' + esc(SOUND_LABEL()[n] || n) + '</button>').join('') +
    '</div></div><div class="hint" data-sndhint>' + t('cameras.none_picked', 'None picked: any loud sound counts. Picking some needs sound names on (Settings &rsaquo; Smart features &rsaquo; Sounds).') + '</div>';
}
const dbNum = (x) => Math.round(x) + ' dB';
// Poll the camera's sound level while its Alerts tab is open.
function wireSound(d, c) {
  const box = d.querySelector('[data-sndlist]');
  if (box) box.onclick = (e) => { const b = e.target.closest('.chip'); if (!b) return; b.classList.toggle('on'); b.setAttribute('aria-pressed', String(b.classList.contains('on'))); };
  if (state.isAdmin) api('/api/sound/status').then(st => {
    const h = d.querySelector('[data-sndhint]');
    if (h && st.loaded) h.textContent = t('cameras.sound_hint_update', 'None picked: any loud sound counts (and is named when it can be).');
  }).catch(() => {});
  const m = d.querySelector('[data-sndm]');
  if (!m) return;
  const pos = (db) => Math.max(0, Math.min(100, (db + 90) / 90 * 100)) + '%';
  const num = (k, dflt) => { const el = d.querySelector('[data-k="' + k + '"]'); const v = el && el.value.trim() !== '' ? Number(el.value) : NaN; return isFinite(v) ? v : dflt; };
  let timer = 0;
  const tick = async () => {
    if (!d.isConnected) return;
    if (m.offsetParent !== null && d.__inView && d.__inView('alerts')) {
      try {
        const r = await api('/api/cameras/' + c.id + '/sound');
        const lbl = m.querySelector('[data-sndt]');
        const lvl = m.querySelector('.snd-lvl'), bg = m.querySelector('.snd-bg'), thr = m.querySelector('.snd-thr');
        if (r.level == null) {
          lvl.style.width = '0'; bg.hidden = thr.hidden = true;
          lbl.textContent = r.error ? r.error : !r.native ? t('cameras.sound_only_builtin', 'Sound is only heard on cameras using the built-in stream reader.') : t('cameras.sound_no_input', 'No sound from this camera (yet). Does it send audio?');
        } else {
          // Loud from: the usual level plus the margin, but never below the floor (as typed, before saving).
          const from = Math.max(r.background + num('audio_margin_db', 20), num('audio_min_db', -45));
          lvl.style.width = pos(r.level);
          lvl.classList.toggle('loud', r.level >= from);
          bg.hidden = thr.hidden = false;
          bg.style.left = pos(r.background); thr.style.left = pos(from);
          let txt = t('cameras.sound_now', 'Now {now}, usually {usual}, loud from {from}.', { now: dbNum(r.level), usual: dbNum(r.background), from: dbNum(from) });
          if (r.heard_at) txt += ' ' + ((r.heard || []).length > 1 ? t('cameras.last_loud_names', 'Last loud sound {time} ({names}).', { time: new Date(r.heard_at * 1000).toLocaleTimeString(), names: r.heard.slice(1).join(', ') }) : t('cameras.last_loud', 'Last loud sound {time}.', { time: new Date(r.heard_at * 1000).toLocaleTimeString() }));
          if (!r.trigger) txt += ' ' + t('cameras.turn_switch_on', 'Turn the switch on and save to use it.');
          lbl.textContent = txt;
        }
      } catch (e) { /* the next tick tries again */ }
    }
    timer = setTimeout(tick, 400);
  };
  tick();
  return () => clearTimeout(timer);
}

function wireAlerts(d) {
  const nf = d.querySelector('[data-k="nf"]'), nfbox = d.querySelector('[data-nfbox]');
  if (nf && nfbox) {
    nf.onchange = () => { nfbox.hidden = nf.value !== 'some'; };
    nfbox.querySelector('[data-nflist]').onclick = (e) => { const b = e.target.closest('.chip'); if (!b) return; b.classList.toggle('on'); b.setAttribute('aria-pressed', String(b.classList.contains('on'))); };
  }
  const nn = d.querySelector('[data-k="nnf"]'), nnbox = d.querySelector('[data-nnbox]');
  if (nn && nnbox) {
    nn.onchange = () => { nnbox.hidden = nn.value !== 'some'; };
    nnbox.querySelector('[data-nnlist]').onclick = (e) => { const b = e.target.closest('.chip'); if (!b) return; b.classList.toggle('on'); b.setAttribute('aria-pressed', String(b.classList.contains('on'))); };
  }
  const vs = d.querySelector('[data-visit-on]'), vb = d.querySelector('[data-visitbox]');
  if (vs && vb) vs.onchange = () => { vb.hidden = !vs.checked; };
  const all = d.querySelector('[data-chall]');
  if (!all) return;
  all.onchange = () => d.querySelectorAll('[data-ch]').forEach(x => { x.disabled = all.checked; if (all.checked) x.checked = true; });
}

// Other cameras / groups this camera's own motion also triggers (none by default).
function triggerHtml(c) {
  const mine = new Set(c.also_trigger || []);
  const groups = [...new Set(state.cams.flatMap(x => x.groups || []))].sort((a, b) => a.localeCompare(b));
  const cams = state.cams.filter(x => x.id !== c.id && !x.remote);
  const box = (val, label) => '<label class="asys-chk"><input type="checkbox" data-trig="' + esc(val) + '"' + (mine.has(val) ? ' checked' : '') + '> ' + label + '</label>';
  return '<div class="sec" style="margin-top:0">' + t('cameras.also_trigger', 'Also trigger') + '</div>' +
    '<div class="hint">' + t('cameras.also_trigger_hint', 'When this camera detects motion, these record an event too (each with its own pre- and post-roll). Off unless you tick something. Cameras that are only triggered never pass it on.') + '</div>' +
    '<div class="cs-copygrid">' + groups.map(g => box('group:' + g, t('cameras.group_label', '<b>Group:</b> {name}', { name: esc(g) }))).join('') + cams.map(x => box(x.name, esc(x.name))).join('') + '</div>';
}

// ---------- watchdog: restart a camera that lost its video, cut its power, tell the owner ----------
const errText = (e) => { try { const j = JSON.parse(e.body); if (j && j.error) return j.error; } catch (x) { /* not JSON */ } return e.body || e.message; };
const isNetCam = (c) => /^(rtsp|https?):\/\//i.test(c.url || '') && !c.capture;
const WD_METHODS = [['auto', t('cameras.wd_auto', 'Automatic')], ['onvif', 'ONVIF'], ['reolink', 'Reolink'], ['dahua', 'Dahua / Amcrest'], ['hikvision', 'Hikvision'], ['none', t('cameras.wd_none', "Don't restart it")]];
const PLUGS = [['', t('cameras.plug_none', 'None')], ['shelly', t('cameras.plug_shelly', 'Shelly plug (Gen1)')], ['shelly2', t('cameras.plug_shelly2', 'Shelly Plus / Pro / Gen2')], ['tasmota', t('cameras.plug_tasmota', 'Tasmota plug')], ['urls', t('cameras.plug_urls', 'Other (an off and an on address)')]];
function swHtml(attr, on, title, small) {
  return '<label class="sw"><input type="checkbox" role="switch" ' + attr + (on ? ' checked' : '') + '><span class="sw-track" aria-hidden="true"></span>' +
    '<span class="sw-text"><b>' + title + '</b>' + (small ? '<small>' + small + '</small>' : '') + '</span></label>';
}
function watchdogHtml(c) {
  const w = c.watchdog || {};
  const p = w.power || {};
  const g = (D && D.watchdog) || {};
  const on = w.enabled == null ? !!g.enabled : w.enabled;
  return [
    '<div class="hint" style="margin-top:0">' + t('cameras.wd_hint', 'When this camera has no video for {min} min, AmberSight restarts it, then cuts its power for a moment (if a switch is set up under More settings), then tells you if it is still down.', { min: g.minutes || 10 }) +
      (g.enabled ? '' : ' ' + t('cameras.wd_off_hint', 'The watchdog is off in Settings, Connections, Watchdog: turning it on here watches just this camera.')) + '</div>' +
    swHtml('data-wd-en', on, t('cameras.watch_this_camera', 'Watch this camera'), g.enabled ? t('cameras.wd_default_on', 'Default: on (Settings, Connections, Watchdog)') : t('cameras.wd_default_off', 'Default: off (Settings, Connections, Watchdog)')) +
    '<div class="wd-state" data-wdstate></div>' +
    field(t('cameras.how_restart', 'How to restart it'), sel('wd_reboot', WD_METHODS, w.reboot || 'auto'), t('cameras.wd_auto_hint', 'Automatic picks by what the camera is (Reolink, Dahua/Amcrest, Hikvision), else ONVIF. It signs in with the stream user and password.')),
    field(t('cameras.web_port_opt', 'Web port (optional)'), text('wd_port', w.http_port || '', 'type="number" min="1" max="65535" placeholder="' + t('cameras.the_usual_one', 'the usual one') + '"')) +
    '<div class="sec">' + t('cameras.power_switch_opt', 'Power switch (optional)') + '</div>' +
    '<div class="hint">' + t('cameras.power_hint', 'A smart plug or a PoE switch port that powers this camera. Used when a restart did not help, or the camera does not answer at all.') + '</div>' +
    field(t('cameras.switch_label', 'Switch'), sel('wd_kind', PLUGS, p.kind || '')) +
    '<div data-wdplug' + (p.kind && p.kind !== 'urls' ? '' : ' hidden') + '>' +
      field(t('cameras.plug_address', 'Plug address'), text('wd_host', p.host, 'placeholder="192.168.1.50" spellcheck="false"')) +
      field(t('cameras.outlet_label', 'Outlet'), text('wd_ch', p.channel || 0, 'type="number" min="0" max="15"'), t('cameras.outlet_hint', '0 = the first (most plugs have just one).')) +
    '</div>' +
    '<div data-wdurls' + (p.kind === 'urls' ? '' : ' hidden') + '>' +
      field(t('cameras.off_address', 'Off address'), text('wd_off', p.off_url, 'placeholder="http://192.168.1.2/port/4/off" spellcheck="false"')) +
      field(t('cameras.on_address', 'On address'), text('wd_on', p.on_url, 'placeholder="http://192.168.1.2/port/4/on" spellcheck="false"')) +
      field(t('cameras.send_as', 'Send as'), sel('wd_method', [['GET', 'GET'], ['POST', 'POST']], (p.method || 'GET').toUpperCase())) +
    '</div>' +
    '<div data-wdlogin' + (p.kind ? '' : ' hidden') + '>' +
      field(t('cameras.switch_user', 'Switch user'), text('wd_user', p.username, 'autocomplete="off" placeholder="' + t('cameras.if_signin', 'if it has a sign-in') + '"')) +
      field(t('cameras.switch_password', 'Switch password'), '<input data-k="wd_pass" type="password" autocomplete="new-password" placeholder="' + (p.has_password ? t('cameras.blank_keep', 'blank keeps the stored password') : t('cameras.if_signin', 'if it has a sign-in')) + '">') +
      field(t('cameras.power_off_seconds', 'Power off for (s)'), text('wd_secs', p.off_seconds || 10, 'type="number" min="3" max="120"')) +
      '<div class="row"><button type="button" class="btn" data-wdtest>' + t('cameras.test_power_cycle', 'Test power cycle') + '</button><span class="hint" data-wdtestout></span></div>' +
    '</div>' +
    '<div class="sec">' + t('cameras.recent_actions', 'Recent actions') + '</div><div class="wd-acts" data-wdacts><div class="hint">' + t('cameras.none_yet', 'None yet.') + '</div></div>'];
}
// The watchdog settings from the form (undefined when this window has no Watchdog tab).
function readWatchdog(d) {
  if (!d.querySelector('[data-wd-en]')) return undefined;
  const v = (k) => { const el = d.querySelector('[data-k="' + k + '"]'); return el ? el.value.trim() : ''; };
  const g = (D && D.watchdog) || {};
  const en = d.querySelector('[data-wd-en]').checked;
  const out = {
    // Same as the shared setting: follow it.
    enabled: en === !!g.enabled ? null : en,
    reboot: v('wd_reboot') === 'auto' ? null : v('wd_reboot'),
    http_port: v('wd_port') ? Number(v('wd_port')) : null,
    power: readPower(d),
  };
  return out.enabled == null && !out.reboot && !out.http_port && !out.power ? null : out;
}
function readPower(d) {
  const v = (k) => { const el = d.querySelector('[data-k="' + k + '"]'); return el ? el.value.trim() : ''; };
  const kind = v('wd_kind');
  if (!kind) return null;
  const p = { kind, username: v('wd_user'), password: d.querySelector('[data-k="wd_pass"]').value, off_seconds: Number(v('wd_secs')) || 10 };
  if (kind === 'urls') Object.assign(p, { off_url: v('wd_off'), on_url: v('wd_on'), method: v('wd_method') });
  else Object.assign(p, { host: v('wd_host'), channel: Math.max(0, Math.round(Number(v('wd_ch')) || 0)) });
  return p;
}
const ACT_LABEL = { 'camera restart': t('cameras.act_restart', 'Restart'), 'camera power cycle': t('cameras.act_power_cycle', 'Power cycle'), 'watchdog gave up': t('cameras.act_told_you', 'Notified you') };
function wireWatchdog(d, c) {
  const kind = d.querySelector('[data-k="wd_kind"]');
  if (!kind) return;
  kind.onchange = () => {
    d.querySelector('[data-wdplug]').hidden = !kind.value || kind.value === 'urls';
    d.querySelector('[data-wdurls]').hidden = kind.value !== 'urls';
    d.querySelector('[data-wdlogin]').hidden = !kind.value;
  };
  const out = d.querySelector('[data-wdtestout]');
  d.querySelector('[data-wdtest]').onclick = () => {
    const power = readPower(d);
    if (!power) return;
    confirmDlg(t('cameras.test_power_cycle', 'Test power cycle'), t('cameras.power_cycle_q', 'Turn the power to <b>{name}</b> off for {secs} s and on again? It will be offline for a minute or two while it starts up.', { name: esc(c.name), secs: power.off_seconds }), t('cameras.power_cycle', 'Power cycle'), async () => {
      out.textContent = t('cameras.power_cycle_progress', 'Power off, waiting {secs} s, power on...', { secs: power.off_seconds });
      await api('/api/cameras/' + c.id + '/powercycle', { json: { power } });
      out.textContent = t('cameras.test_cycle_done', 'Done: the power went off and on again.');
      loadWatchdog(d, c);
    }, (e) => { out.textContent = errText(e); });
  };
  loadWatchdog(d, c);
}
async function loadWatchdog(d, c) {
  let st;
  try { st = await api('/api/cameras/' + c.id + '/watchdog'); } catch (e) { return; }
  const box = d.querySelector('[data-wdstate]');
  if (!box) return;
  const how = st.can_reboot ? t('cameras.restarts_through', 'Restarts it through {method}', { method: st.method }) : t('cameras.cannot_restart', 'Cannot restart it from here');
  box.innerHTML = '<span class="badge' + (st.enabled ? ' on dot' : '') + '">' + esc(st.state) + '</span><span class="hint">' + esc(t('cameras.wd_status', '{how}{power, select, yes {, then uses the power switch} other {}}.{down, select, yes { Most cameras are offline right now, so it waits.} other {}}', { how, power: st.can_power ? 'yes' : 'no', down: st.network_down ? 'yes' : 'no' })) + '</span>';
  const acts = d.querySelector('[data-wdacts]');
  if (acts && st.actions.length) {
    acts.innerHTML = st.actions.map(a => '<div class="wd-act"><span class="muted">' + esc(new Date(a.ts * 1000).toLocaleString([], { month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit' })) + '</span>' +
      '<span class="badge' + (a.ok ? '' : ' off') + '">' + esc(ACT_LABEL[a.action] || a.action) + '</span><span>' + esc(a.detail.replace(/^[^:]*:\s*/, '')) + '</span>' +
      '<span class="muted">' + esc(a.user === '(watchdog)' ? t('cameras.automatic_lc', 'automatic') : a.user) + '</span></div>').join('');
  }
}
// A small centered "are you sure" window, one at a time per title. `go` runs on
// confirm (the window closes at once); its errors go to `fail`.
const confirmDlgs = {};
function confirmDlg(title, html, yes, go, fail) {
  if (raiseDlg(confirmDlgs[title])) return;
  const d = confirmDlgs[title] = openDlg(title, '<div>' + html + '</div>' +
    '<div class="row"><button class="primary" data-yes>' + esc(yes) + '</button><button class="btn" data-no>' + t('cameras.cancel', 'Cancel') + '</button></div>', true);
  const close = () => { delete confirmDlgs[title]; d.__close(); };
  d.querySelector('.bar button').onclick = close;
  d.querySelector('[data-no]').onclick = close;
  d.querySelector('[data-yes]').onclick = async () => {
    close();
    try { await go(); } catch (e) { fail(e); }
  };
}
// "Reboot camera..." in a camera menu (admins, and operators allowed to reboot cameras).
export function rebootDlg(c) {
  confirmDlg(t('cameras.reboot_camera', 'Reboot camera'), t('cameras.restart_now_q', 'Restart <b>{name}</b> now? Its video stops for a minute or two while it starts up again.', { name: esc(c.name) }), t('cameras.restart', 'Restart'), async () => {
    toast(t('cameras.restarting', 'Restarting {name}...', { name: c.name }));
    const r = await api('/api/cameras/' + c.id + '/reboot', { json: {} });
    toast(t('cameras.is_restarting', '{name} is restarting ({method})', { name: c.name, method: r.method }));
  }, (e) => msgDlg(t('cameras.could_not_restart', 'Could not restart {name}: {why}', { name: c.name, why: errText(e) })));
}
// (reboot_off: the server's own answer; operators don't get the watchdog settings.)
export const canReboot = (c) => !c.remote && isNetCam(c) && !(c.watchdog && c.watchdog.reboot === 'none') && !c.reboot_off;

// null = everything; undefined = not on this form (several cameras at once: left alone).
function readAlertLabels(d) {
  const nf = d.querySelector('[data-k="nf"]');
  if (!nf) return undefined;
  if (nf.value !== 'some') return null;
  const l = [...d.querySelectorAll('[data-nflist] .chip.on')].map(b => b.dataset.nl);
  return l.length ? l : null;
}

// Night objects: null when there is no night window; [] = every object; undefined = not on this form.
function readNightLabels(d) {
  const nn = d.querySelector('[data-k="nnf"]');
  if (!nn) return undefined;
  const w = d.querySelector('[data-k="alert_night"]');
  if (!w || !w.value.trim()) return null;
  return nn.value === 'some' ? [...d.querySelectorAll('[data-nnlist] .chip.on')].map(b => b.dataset.nn) : [];
}

// Override values from the form: '' = null (use the default).
function readOverrides(d) {
  const v = (k) => { const el = d.querySelector('[data-k="' + k + '"]'); return el ? el.value.trim() : ''; };
  const n = (k, f) => (v(k) === '' ? null : f(Number(v(k))));
  const chall = d.querySelector('[data-chall]');
  return {
    motion: {
      motion_algorithm: v('motion_algorithm') || null,
      min_object: n('min_object', x => x / 100), max_object: n('max_object', x => x / 100),
      contrast: n('contrast', x => Math.round(x)), min_travel: n('min_travel', x => x / 100),
      min_frames: n('min_frames', x => Math.max(1, Math.round(x))), break_time: n('break_time', x => Math.round(x)),
      sensitivity: n('sensitivity', x => x), schedule: v('schedule') || null,
    },
    recording: { pre_roll: n('pre_roll', x => Math.round(x)), post_roll: n('post_roll', x => Math.round(x)) },
    alerts: {
      alerts: v('alerts') === '' ? null : v('alerts') === '1',
      alert_schedule: v('alert_schedule') || null,
      no_motion_minutes: n('no_motion_minutes', x => Math.max(0, Math.round(x))) || null,
      no_motion_schedule: v('no_motion_schedule') || null,
      audio_trigger: !!(d.querySelector('[data-snd]') || {}).checked,
      audio_margin_db: n('audio_margin_db', x => Math.max(3, Math.min(60, x))),
      audio_min_db: n('audio_min_db', x => Math.max(-90, Math.min(0, x))),
      audio_sounds: [...d.querySelectorAll('[data-sndlist] .chip.on')].map(b => b.dataset.sn),
      alert_interval: n('alert_interval', x => Math.round(x)),
      alert_priority: v('alert_priority') || null,
      alert_picture: d.querySelector('[data-k="alert_picture"]') ? (v('alert_picture') === '' ? null : v('alert_picture') === '1') : undefined,
      alert_labels: readAlertLabels(d),
      // (Off is null, the default, so saving an untouched camera changes nothing.)
      alert_visit_secs: d.querySelector('[data-visit-on]') ? (d.querySelector('[data-visit-on]').checked ? Math.max(5, Math.min(86400, Math.round(Number(v('visit_secs')) || 120))) : null) : undefined,
      alert_night: d.querySelector('[data-k="nnf"]') ? (v('alert_night') || null) : undefined,
      alert_labels_night: readNightLabels(d),
      alert_sound: d.querySelector('[data-k="alert_sound"]') ? (v('alert_sound') === 'off' ? null : v('alert_sound') || null) : undefined,
      alert_popup: d.querySelector('[data-popup]') ? (d.querySelector('[data-popup]').checked || null) : undefined,
      alert_channels: !chall || chall.checked ? null : [...d.querySelectorAll('[data-ch]:checked')].map(x => x.dataset.ch),
    },
    ai: {
      ai: v('ai') === '' ? null : v('ai') === '1',
      ai_labels: v('ai_labels') ? v('ai_labels').split(',').map(x => x.trim()).filter(Boolean) : null,
      ai_min_score: n('ai_min_score', x => x),
      ai_ignore_parked: v('ai_ignore_parked') === '' ? null : v('ai_ignore_parked') === '1',
      ai_strict: v('ai_strict') === '' ? null : v('ai_strict') === '1',
      ai_hide_unconfirmed: v('ai_hide_unconfirmed') === '' ? null : v('ai_hide_unconfirmed') === '1',
      ai_confirm_camera: v('ai_confirm_camera') === '1' ? true : null,
    },
  };
}

function readForm(d, c, isNew) {
  const v = (k) => { const el = d.querySelector('[data-k="' + k + '"]'); return el ? el.value.trim() : ''; };
  const num = (k, dflt) => { const x = v(k); return x === '' ? dflt : Number(x); };
  const o = readOverrides(d);
  const body = Object.assign({
    name: v('name'), short_name: v('short_name'), groups: readGroups(d),
    url: v('url'), sub_url: v('sub_url') || null, username: v('username'), password: d.querySelector('[data-k="password"]').value,
    record: v('record') === '1', record_motion_only: v('record_mode') === '1', record_sub: v('record_mode') === '2', direct: v('direct') === '1',
    on_demand: v('on_demand') === '1', idle_timeout: Math.min(604800, Math.max(30, num('idle_timeout', 300) || 300)),
    fps: num('fps', 10), scale: num('scale', 640), hwaccel: hwValue(d, c),
    audio: v('audio') === '1', overlay: v('overlay') === '1', packages: v('packages') === '1' ? true : null,
    overlay_text: v('overlay_text') || null, overlay_pos: v('overlay_pos') || null,
    copy_events_to: v('copy_events_to') || null, copy_events_keep_days: Math.min(3650, Math.max(0, Math.round(num('copy_events_keep_days', 0)) || 0)),
    copy_events_only_confirmed: v('copy_events_only_confirmed') === '1',
  }, o.motion, o.recording, o.alerts, o.ai);
  if (d.querySelector('[data-k="folder"]')) body.folder = v('folder') || null;
  if (v('transport')) body.transport = v('transport');
  if (v('connect')) body.connect = v('connect');
  if (d.querySelector('[data-k="homekit"]')) body.homekit = v('homekit') === '1';
  const stg = readStrangers(d);
  if (stg !== undefined) body.strangers = stg;
  if (isNew) { body.enabled = true; } else {
    body.enabled = v('enabled') === '1'; // zones / ignore_zones are owned by the zones editor; the server keeps what it has.
    const cf = d.querySelector('[data-cardfill]'); if (cf) body.fill_from_card = cf.checked;
    const cu = d.querySelector('[data-catchup]');
    if (cu) { body.catch_up_from_card = cu.checked; body.catch_up_every = Number(v('catch_up_every')) || 0; }
    body.also_trigger = [...d.querySelectorAll('[data-trig]:checked')].map(x => x.dataset.trig);
    const wd = readWatchdog(d);
    if (wd !== undefined && v('src') === 'net') body.watchdog = wd;
    const op = d.querySelector('[data-k="onvif_port"]');
    if (op) body.onvif_port = op.value.trim() === '' ? null : Number(op.value);
    const tp = readTamper(d);
    if (tp !== undefined) body.tamper = tp;
    const un = readUnusual(d);
    if (un !== undefined) body.unusual = un;
    const ct = readControls(d);
    if (ct !== undefined && v('src') === 'net') body.controls = ct;
  }
  // GET /api/cameras "motion" is the LIVE motion flag, not the setting, so the switch starts on
  // (or at `motion_enabled` if the API ever reports it) and is only written when the user changes it.
  if (v('motion') !== (c.motion_enabled !== false ? '1' : '0')) body.motion = v('motion') === '1';
  body.capture = null;
  // A battery Argus keeps its UID in its own setting; any other kind of camera has none.
  const abox = d.querySelector('[data-addr]');
  if (abox && v('src') === 'net' && abox.dataset.mode === 'battery') {
    body.uid = v('uid').toUpperCase();
  } else if (c.uid) body.uid = null;
  if (v('src') === 'helper') {
    // Another computer's screen arrives as a pushed stream with its own key.
    const key = (/^push:\/\/([^/?#]+)/i.exec(c.url || '') || [])[1] || newKey();
    body.capture = readHelper(d);
    Object.assign(body, { url: body.capture ? 'push://' + key : '', sub_url: null, username: '', direct: false });
    delete body.password;
  } else if (v('src') !== 'net') {
    // Local sources: no sign-in, no sub stream, nothing to stream-copy.
    Object.assign(body, { url: sourceUrl(d), sub_url: null, username: '', direct: false });
    delete body.password;
  }
  return body;
}

// Copy chosen sections of this window's settings to other cameras.
function copyDlg(d, c) {
  const others = state.cams.filter(x => x.id !== c.id && !x.remote);
  const secs = [['motion', t('cameras.sec_motion', 'Motion')], ['recording', t('cameras.sec_roll', 'Pre- and post-roll')], ['alerts', t('cameras.sec_alerts', 'Alerts')], ['ai', 'AI'], ['own', t('cameras.sec_own', 'Loud sounds and no-motion alert')]];
  // Loud sounds and the no-motion alert suit one camera (a microphone, a
  // pet's room), so they are copied only when picked.
  const OWN = ['audio_trigger', 'audio_margin_db', 'audio_min_db', 'audio_sounds', 'no_motion_minutes', 'no_motion_schedule'];
  const cd = openDlg(t('cameras.copy_from', 'Copy settings from {name}', { name: c.name }),
    '<div class="hint">' + t('cameras.copy_hint', 'Copies what is in the camera window now (saved or not). Fields left on Default stay on Default.') + '</div>' +
    '<div class="sec">' + t('cameras.what_to_copy', 'What to copy') + '</div><div class="cs-copygrid">' + secs.map(([k, l]) => '<label class="asys-chk"><input type="checkbox" data-sec="' + k + '"' + (k === 'own' ? '' : ' checked') + '> ' + l + '</label>').join('') + '</div>' +
    '<div class="sec">' + t('cameras.to_these_cameras', 'To these cameras') + '</div><div class="cs-copygrid">' + others.map(x => '<label class="asys-chk"><input type="checkbox" data-to="' + x.id + '"> ' + esc(x.name) + '</label>').join('') + '</div>' +
    '<div class="asys-err" data-err></div><div class="row"><button class="primary" data-go>' + t('cameras.copy', 'Copy') + '</button><button class="btn" data-no>' + t('cameras.cancel', 'Cancel') + '</button></div>', true);
  cd.querySelector('[data-no]').onclick = () => cd.__close();
  cd.querySelector('[data-go]').onclick = async () => {
    const o = readOverrides(d);
    const own = {};
    for (const k of OWN) if (o.alerts && k in o.alerts) { own[k] = o.alerts[k]; delete o.alerts[k]; }
    o.own = own;
    const patch = {};
    cd.querySelectorAll('[data-sec]:checked').forEach(x => Object.assign(patch, o[x.dataset.sec]));
    const to = [...cd.querySelectorAll('[data-to]:checked')].map(x => +x.dataset.to);
    if (!to.length || !Object.keys(patch).length) { cd.querySelector('[data-err]').textContent = t('cameras.pick_one', 'Pick at least one camera and one kind of setting.'); return; }
    try {
      // (Pictures turned on ask for the password: once for all of them, or for each with two-step codes.)
      let proof = null;
      for (const id of to) await api('/api/cameras/' + id, { method: 'PUT', json: Object.assign({}, patch, proof), onProof: (p) => { proof = batchProof(p); } });
      cd.__close();
      toast(t('cameras.copied_to', 'Copied to {count, plural, one {# camera} other {# cameras}}', { count: to.length }));
      refreshCameras();
    } catch (e) { cd.querySelector('[data-err]').textContent = e.body || e.message; }
  };
}

// ---------- time range control (HH:MM-HH:MM, the only schedule format the server reads) ----------
const TR_RE = /^\s*(\d{1,2}):(\d{2})\s*-\s*(\d{1,2}):(\d{2})\s*$/;
const p2 = (n) => String(n).padStart(2, '0');
function trParse(v) {
  const m = TR_RE.exec(v || '');
  if (!m || +m[1] > 23 || +m[3] > 23 || +m[2] > 59 || +m[4] > 59) return null;
  return [p2(+m[1]) + ':' + m[2], p2(+m[3]) + ':' + m[4]];
}
// A schedule field: "Only between [time] and [time]", written as the text the server expects.
// A stored value the pickers cannot express stays editable as text.
function timeRange(k, label, val, dFrom, dTo, hint) {
  const v = (val || '').trim();
  const tr = trParse(v);
  const raw = v !== '' && !tr;
  return '<div class="cs-f cs-tr" data-trf="' + k + '" data-dfrom="' + dFrom + '" data-dto="' + dTo + '"><span>' + label + '</span><div class="cs-trbox">' +
    '<label class="asys-chk"><input type="checkbox" data-tron' + (v ? ' checked' : '') + '> ' + t('cameras.only_between', 'Only between') + '</label>' +
    '<span class="cs-trin" data-trpick' + (v && !raw ? '' : ' hidden') + '><input type="time" data-trs aria-label="' + esc(t('cameras.label_from', '{label} from', { label })) + '" value="' + (tr ? tr[0] : dFrom) + '"> <em>' + t('cameras.and', 'and') + '</em> <input type="time" data-tre aria-label="' + esc(t('cameras.label_until', '{label} until', { label })) + '" value="' + (tr ? tr[1] : dTo) + '"> <button type="button" class="cs-reset" data-trtype title="' + t('cameras.type_it_instead', 'Type it instead') + '">' + t('cameras.type', 'Type') + '</button></span>' +
    '<span class="cs-trin" data-trraw' + (raw ? '' : ' hidden') + '><input data-k="' + k + '" value="' + esc(v) + '" placeholder="07:00-21:00" spellcheck="false"> <button type="button" class="cs-reset" data-trbacktopick title="' + t('cameras.use_time_pickers', 'Use the time pickers') + '">' + t('cameras.pickers', 'Pickers') + '</button></span>' +
    '<span class="cs-trnote" data-trnote></span></div></div>' + (hint ? '<div class="hint">' + hint + '</div>' : '');
}
// The text field data-k=k holds the value in both modes; in picker mode it is kept in step.
function wireTimeRanges(d) {
  d.querySelectorAll('[data-trf]').forEach(box => {
    const on = box.querySelector('[data-tron]');
    const s = box.querySelector('[data-trs]'), e = box.querySelector('[data-tre]');
    const pick = box.querySelector('[data-trpick]'), rawBox = box.querySelector('[data-trraw]');
    const raw = rawBox.querySelector('input');
    const note = box.querySelector('[data-trnote]');
    const rawMode = () => !rawBox.hidden;
    const sync = () => {
      if (rawMode()) return;
      raw.value = on.checked && s.value && e.value ? s.value + '-' + e.value : '';
      note.textContent = on.checked && s.value && e.value && s.value > e.value ? t('cameras.overnight_note', 'overnight: ends the next day') : '';
      raw.dispatchEvent(new Event('input', { bubbles: true }));
    };
    const show = () => {
      pick.hidden = !on.checked || rawMode();
      if (!on.checked) { rawBox.hidden = true; pick.hidden = true; }
    };
    if (!raw.value && !on.checked) { raw.value = ''; }
    on.onchange = () => {
      if (on.checked && rawMode() && !raw.value.trim()) rawBox.hidden = true;
      if (!on.checked) { rawBox.hidden = true; raw.value = ''; }
      show(); sync();
      if (!on.checked) clearFieldErr(raw);
    };
    s.oninput = e.oninput = sync;
    box.querySelector('[data-trtype]').onclick = () => { rawBox.hidden = false; pick.hidden = true; raw.focus(); };
    box.querySelector('[data-trbacktopick]').onclick = () => {
      const pr = trParse(raw.value);
      s.value = pr ? pr[0] : box.dataset.dfrom; e.value = pr ? pr[1] : box.dataset.dto;
      rawBox.hidden = true; pick.hidden = false; clearFieldErr(raw); sync();
    };
    raw.addEventListener('change', () => { if (raw.value.trim() && !trParse(raw.value)) fieldErr(raw, t('cameras.write_time_format', 'Write it like 07:00-21:00 (hours 00-23).')); });
    note.textContent = on.checked && !rawMode() && s.value > e.value ? t('cameras.overnight_note', 'overnight: ends the next day') : '';
  });
}

// ---------- inline field errors ----------
function errHost(el) { return el.closest('.cs-tr, .cs-ov, .cs-f') || el.parentNode; }
function clearFieldErr(el) {
  el.classList.remove('bad');
  const h = errHost(el);
  const x = h.nextElementSibling;
  if (x && x.classList.contains('cs-ferr')) x.remove();
}
function fieldErr(el, msg) {
  clearFieldErr(el);
  el.classList.add('bad');
  const h = errHost(el);
  const x = document.createElement('div');
  x.className = 'cs-ferr'; x.setAttribute('role', 'alert'); x.textContent = msg;
  h.insertAdjacentElement('afterend', x);
  const more = el.closest('details');
  if (more) more.open = true;
  return x;
}

// ---------- event clips also saved to a folder ----------
const agoText = (ts) => { const s = Math.max(0, Math.round(Date.now() / 1000 - ts)); return s < 90 ? t('cameras.ago_s', '{n} s ago', { n: s }) : s < 5400 ? t('cameras.ago_min', '{n} min ago', { n: Math.round(s / 60) }) : s < 129600 ? t('cameras.ago_h', '{n} h ago', { n: Math.round(s / 3600) }) : t('cameras.ago_days', '{n, plural, one {# day ago} other {# days ago}}', { n: Math.round(s / 86400) }); };
function copyStatus(c) {
  const s = c.copy_events_status;
  if (!c.copy_events_to || !s) return ['', ''];
  const wait = s.waiting ? ' · ' + t('cameras.n_waiting', '{n} waiting', { n: s.waiting }) : '';
  if (s.failing_since) return ['bad', t('cameras.not_saving_since', 'Not saving since {when}: {error}.', { when: agoText(s.failing_since), error: s.last_error }) + (s.hint ? ' ' + s.hint + '.' : '') + wait];
  const skip = s.skipped ? ' · ' + t('cameras.n_skipped', '{n} skipped ({why})', { n: s.skipped, why: s.last_skip }) : '';
  if (s.last_ok) return ['ok', t('cameras.last_copy', 'Last copy {when}: {file} · {n} since the server started', { when: agoText(s.last_ok), file: s.last_file, n: s.copied }) + wait + skip];
  return ['', (s.waiting ? t('cameras.n_waiting_event', '{n} waiting for their event to end', { n: s.waiting }) : t('cameras.no_copies_yet', 'No copies yet since the server started')) + skip + '.'];
}
function copyHtml(c, multi) {
  const [cls, txt] = copyStatus(c);
  return '<div class="cs-f"><span id="cs-cp-l">' + t('cameras.also_save_clips', 'Also save event clips to') + '</span><span class="cs-cprow">' +
      text('copy_events_to', c.copy_events_to || '', 'aria-labelledby="cs-cp-l" spellcheck="false" autocomplete="off" maxlength="300" placeholder="' + t('cameras.folder_placeholder', 'Folder, e.g. a OneDrive or Google Drive folder') + '"') +
      (multi ? '' : '<button type="button" class="btn" data-cptest>' + t('cameras.test', 'Test') + '</button>') + '</span></div>' +
    '<div class="hint">' + t('cameras.clips_hint', "Each event's clip is also saved here as an .mp4 a few seconds after it ends, in folders by camera and date. In a folder OneDrive, Google Drive or Dropbox syncs, events are off-site within minutes. Recording does not change. The full path of an existing folder; empty = off.") + '</div>' +
    (multi ? '' : '<div class="hint cs-cpst' + (cls ? ' ' + cls : '') + '" data-cpst aria-live="polite"' + (txt ? '' : ' hidden') + '>' + esc(txt) + '</div>') +
    '<div data-cpopts' + (multi || c.copy_events_to ? '' : ' hidden') + '>' +
      field(t('cameras.keep_copies_days', 'Keep copies (days)'), text('copy_events_keep_days', c.copy_events_keep_days || 0, 'type="number" min="0" max="3650" step="1"'), t('cameras.keep_copies_desc', '0 = keep them. Only the clips and pictures AmberSight saved there are deleted.')) +
      field(t('cameras.only_events_ai_confirmed', 'Only events AI confirmed'), onoff('copy_events_only_confirmed', !!c.copy_events_only_confirmed), t('cameras.only_confirmed_hint', "Only events with a person, vehicle or other object AI confirmed, a sound, or the camera's own detection (with AI off: every event). Notification settings never leave a copy out. Off: every event.")) +
    '</div>';
}
// ---------- fill holes in the recording from the camera's own card ----------
function cardFillHtml(c) {
  const st = c.card_fill_status;
  return swHtml('data-cardfill', !!c.fill_from_card, t('cameras.fill_gaps', "Fill gaps from the camera's card"),
    t('cameras.fill_gaps_desc', "When the camera drops off (Wi-Fi, a router restart, AmberSight restarting) and is back, the missing part is copied from its memory card and appears on the timeline marked as from the card. Reolink cameras with a card, recording continuously. Holes up to 2 hours.")) +
    '<div class="hint cs-cfst" data-cfst aria-live="polite">' + (st && st.text ? esc(st.text) : '') + '</div>';
}
// ---------- battery cameras: events the card has and AmberSight missed ----------
function catchUpHtml(c) {
  const st = c.card_catchup_status;
  const every = String(c.catch_up_every != null ? c.catch_up_every : 60);
  const opts = catchUpOptions(every);
  if (c.catch_up_source === 'hub') {
    // A camera behind a hub: its recordings are on the hub, and looking never wakes it (engine/hub_catchup.rs).
    return swHtml('data-catchup', !!c.catch_up_from_card, t('cameras.import_missed_hub', 'Import missed events from the hub'),
      t('cameras.import_missed_hub_desc', 'The hub keeps every recording the camera makes, but tells AmberSight only of those the camera\'s AI calls a person, vehicle or animal. A minute after the camera goes back to sleep, and every 15 minutes, its recordings of the last 12 hours that AmberSight has no event for are imported as events, marked "from card". Events older than a few minutes send no notification. Looking does not wake the camera.')) +
      '<input type="hidden" data-k="catch_up_every" value="' + esc(every) + '">' +
      '<div class="hint cs-cfst" aria-live="polite">' + (st && st.text ? esc(st.text) : '') + '</div>';
  }
  return swHtml('data-catchup', !!c.catch_up_from_card, t('cameras.import_missed', "Import missed events from the camera's card"),
    t('cameras.import_missed_desc', 'When a push is missed (push off in the Reolink app, Wi-Fi or DNS trouble) or AmberSight was down, the camera still records to its card. Its recordings of the last 12 hours that AmberSight has no event for are imported as events, marked "from card". Events older than a few minutes send no notification. Each look wakes the camera.')) +
    field(t('cameras.look_at_card', 'Look at the card'), sel('catch_up_every', opts, every),
      t('cameras.look_at_card_hint', 'Always after AmberSight starts, after the camera was unreachable, and after a push that brought no recording. If the camera stays asleep, it is woken to look at most every three times the period.')) +
    '<div class="hint cs-cfst" aria-live="polite">' + (st && st.text ? esc(st.text) : '') + '</div>';
}
function wireCardFill(d, c) {
  const cb = d.querySelector('[data-cardfill]'), st = d.querySelector('[data-cfst]');
  if (!cb || c.id == null) return;
  api('/api/cameras/' + c.id + '/card-fill').then(r => {
    if (r.offered) {
      if (!c.fill_from_card) st.textContent = t('cameras.card_found', 'Card found ({gb} GB). Holes are filled from its {stream} stream.', { gb: Math.round(r.card_mb / 1024), stream: r.stream });
    } else {
      cb.disabled = !cb.checked; // an old setting can still be turned off
      st.textContent = t('cameras.not_offered', 'Not offered: {why}', { why: r.why });
    }
  }).catch(() => {});
}
function wireCopy(d) {
  const inp = d.querySelector('[data-k="copy_events_to"]'), opts = d.querySelector('[data-cpopts]'), st = d.querySelector('[data-cpst]'), btn = d.querySelector('[data-cptest]');
  if (!inp || !opts || !st || !btn) return;
  const show = (cls, msg) => { st.className = 'hint cs-cpst' + (cls ? ' ' + cls : ''); st.textContent = msg; st.hidden = !msg; };
  inp.addEventListener('input', () => { opts.hidden = !inp.value.trim(); btn.disabled = !inp.value.trim(); });
  btn.disabled = !inp.value.trim();
  btn.onclick = async () => {
    const path = inp.value.trim();
    if (!path) return;
    btn.disabled = true; show('', t('cameras.testing', 'Testing...'));
    try {
      const r = await api('/api/event-copy/test', { json: { path } });
      show(r.ok ? 'ok' : 'bad', r.message);
    } catch (e) { show('bad', errText(e)); }
    btn.disabled = false;
  };
}

// ---------- the sections ----------
// Which [[storage.folders]] entry the camera records into (admins; archive folders are
// where old recordings are moved, so they are not offered unless already chosen).
function folderHtml(c) {
  const fl = (D && D.storage && D.storage.folders) || [];
  const cur = c.folder || '';
  const opts = [['', t('cameras.folder_data', 'Data folder')]];
  for (const f of fl) {
    if (f.archive && f.name !== cur) continue;
    opts.push([f.name, f.name + ' (' + f.path + ')' + (f.archive ? ' - ' + t('cameras.folder_archive', 'archive') : '')]);
  }
  if (cur && !opts.some(o => o[0] === cur)) opts.push([cur, cur + ' (' + t('cameras.folder_missing', 'not set up') + ')']);
  return field(t('cameras.rec_folder', 'Recording folder'), sel('folder', opts, cur),
    t('cameras.rec_folder_hint', 'Where this camera records. Changing it affects new recordings only; existing recordings stay where they are. Folders are set up under Settings, Storage.'));
}

const SECTIONS = [['general', t('cameras.section_general', 'General')], ['stream', t('cameras.section_stream', 'Stream')], ['network', t('cameras.section_network', 'Network')], ['recording', t('cameras.section_recording', 'Recording')], ['motion', t('cameras.section_motion', 'Motion')], ['alerts', t('cameras.section_alerts', 'Alerts')], ['ai', t('cameras.section_ai', 'AI')], ['av', t('cameras.section_av', 'Audio & text')], ['controls', t('cameras.section_controls', 'Lights & siren')], ['tamper', t('cameras.section_tamper', 'Tamper')], ['unusual', t('cameras.section_unusual', 'Unusual activity')], ['watchdog', t('cameras.section_watchdog', 'Watchdog')]];
const MORE_KEY = 'ambs.cs.more';
const moreState = () => { try { return JSON.parse(localStorage.getItem(MORE_KEY) || '{}') || {}; } catch (e) { return {}; } };
const setMore = (k, v) => { try { const s = moreState(); s[k] = v; localStorage.setItem(MORE_KEY, JSON.stringify(s)); } catch (e) { /* not remembered */ } };

// Each section: [basics html, "More settings" html].
function sectionsOf(c, isNew, multi) {
  const m = (D && D.motion) || {};
  const ai = (D && D.ai) || {};
  const out = {
    general: [
      field(t('cameras.name','Name'), text('name', c.name, 'placeholder="' + t('cameras.example_porch', 'Porch') + '"')) +
      (isNew ? '' : field(t('cameras.enabled','Enabled'), onoff('enabled', c.enabled !== false))) +
      groupsHtml(c),
      field(t('cameras.short_name','Short name'), text('short_name', c.short_name, 'placeholder="' + t('cameras.example_door', 'Door') + '"'), t('cameras.shown_where_space_is_tight','Shown where space is tight.'))],
    stream: [streamHtml(c, isNew),
      (OP ? '' : hwHtml(c, multi)) +
      (OP ? '' : field(t('cameras.rtsp_transport','RTSP transport'), sel('transport', [['auto', t('cameras.transport_auto', 'Auto (TCP; UDP when the camera refuses TCP)')], ['tcp', 'TCP'], ['udp', 'UDP']], c.transport || 'auto'),
        t('cameras.transport_hint', 'How the video travels from the camera. Auto uses TCP, the most reliable; a camera that answers "461 Unsupported Transport" (it offers only UDP) is asked again over UDP, and UDP is kept for it. Pick UDP only for such a camera: UDP loses pictures on a busy or Wi-Fi network.'))) +
      (OP ? '' : field(t('cameras.connect_with', 'Connect with'), sel('connect', [['rtsp', 'RTSP'], ['auto', t('cameras.connect_auto', 'Auto (port 9000, then RTSP)')], ['baichuan', t('cameras.connect_port9000', 'Reolink port 9000 (Baichuan)')]], c.connect || 'rtsp'),
        t('cameras.connect_hint', 'For always-on Reolink cameras, not battery cameras. Auto moves to RTSP after port 9000 fails 3 times or sends no video for 2 minutes, and tries port 9000 again every 30 minutes. A wrong password stops both. Burned-in text keeps the camera on RTSP.'))) +
      field(t('cameras.battery_camera','Battery camera (connect only when needed)'), onoff('on_demand', !!c.on_demand)) +
      field(t('cameras.disconnect_after_idle','Disconnect after idle (s)'), text('idle_timeout', c.idle_timeout || 300, 'type="number" min="30" max="604800" step="10"'))],
    recording: [
      field(t('cameras.record', 'Record'), onoff('record', c.record !== false)) +
      field(t('cameras.record_mode', 'Record mode'), sel('record_mode', [['0', t('cameras.rm_continuous', 'continuous')], ['2', t('cameras.rm_sub_main', 'continuous: sub stream, main stream around events')], ['1', t('cameras.rm_motion_only', 'motion only')]], c.record_motion_only ? '1' : (c.record_sub ? '2' : '0')),
        t('cameras.record_mode_hint', 'The middle choice keeps the full picture only around events and the sub stream the rest of the time, using far less space. It needs a sub stream URL; without one the camera records continuously.')) +
      (multi || OP ? '' : folderHtml(c)) +
      (isNew || multi || OP ? '' : c.catch_up_from_card != null ? catchUpHtml(c) : cardFillHtml(c)) +
      copyHtml(c, multi),
      ovNum('pre_roll', t('cameras.pre_roll', 'Pre-roll (s)'), c.pre_roll, m.pre_roll != null ? m.pre_roll + ' s' : '', 'type="number" min="0"', t('cameras.pre_roll_hint', 'Video kept from before an event starts.')) +
      ovNum('post_roll', t('cameras.post_roll', 'Post-roll (s)'), c.post_roll, m.post_roll != null ? m.post_roll + ' s' : '', 'type="number" min="0"', t('cameras.post_roll_hint', 'Video kept after it ends.')) +
      field(t('cameras.direct_copy', 'Direct copy'), onoff('direct', !!c.direct), t('cameras.direct_copy_hint', "Saves the camera's own video without re-encoding (lowest CPU)."))],
    motion: [
      (isNew || multi ? '' : '<div class="cs-prev" data-prev><img alt="' + t('cameras.live_picture_alt', 'Live picture from this camera') + '" hidden><span class="cs-pstate" data-pst>' + t('cameras.quiet', 'Quiet') + '</span><span class="cs-pnone" data-pnone hidden>' + t('cameras.no_picture_now', 'No picture right now') + '</span></div>') +
      field(t('cameras.motion_detection', 'Motion detection'), onoff('motion', c.motion_enabled !== false)) +
      motionLevelHtml() +
      (multi ? '' : '<div class="cs-zones"><span data-zsum>' + zonesSummary(c) + '</span>' +
        (isNew || c.remote ? '<span class="muted"> ' + t('cameras.save_first_zones', 'Save the camera first to edit its zones.') + '</span>' : ' <button type="button" class="btn" data-zedit>' + t('cameras.edit_zones', 'Edit zones') + '</button>') + '</div>') +
      timeRange('schedule', t('cameras.arm_window','Arm window'), c.schedule, '20:00', '07:00', m.schedule ? t('cameras.motion_counts_shared', 'Motion counts only during these hours. Shared default: {value}.', { value: esc(m.schedule) }) : t('cameras.motion_counts_off','Motion counts only during these hours. Off: all day.')),
      ovSel('motion_algorithm', t('cameras.algorithm','Algorithm'), [['objects', t('cameras.alg_objects', 'objects (moving objects)')], ['frame-diff', t('cameras.alg_frame_diff', 'frame-diff (whole-frame change)')]], c.motion_algorithm, m.algorithm || 'objects') +
      ovNum('max_object', t('cameras.max_object_size','Max object size (% of frame)'), pct(c.max_object, 2), m.max_object != null ? pct(m.max_object, 2) + '%' : '', 'type="number" min="1" max="100" step="1"', t('cameras.max_object_hint', 'Larger changes are treated as lighting changes.')) +
      ovNum('min_object', t('cameras.min_object_size','Min object size (% of frame)'), pct(c.min_object), m.min_object != null ? pct(m.min_object) + '%' : '', 'type="number" min="0.01" max="50" step="0.05"',
        t('cameras.min_object_help','The smallest moving object that counts. Lower notices smaller things (and more false alarms).')) +
      ovNum('contrast', t('cameras.contrast','Contrast (0-255)'), c.contrast, m.contrast, 'type="number" min="0" max="255"', t('cameras.contrast_hint', 'How much a pixel must change. Raise it to ignore shadows and noise.')) +
      ovNum('min_travel', t('cameras.min_travel','Min travel (% of frame)'), pct(c.min_travel, 2), m.min_travel != null ? pct(m.min_travel, 2) + '%' : '', 'type="number" min="0" max="20" step="0.5"', t('cameras.min_travel_hint', 'How far something must move before it counts. Filters swaying branches.')) +
      ovNum('min_frames', t('cameras.min_frames','Min frames'), c.min_frames, m.min_frames, 'type="number" min="1"', t('cameras.min_frames_hint', 'Frames in a row with motion before an event starts.')) +
      ovNum('break_time', t('cameras.event_break_time','Event break time (s)'), c.break_time, m.break_time != null ? m.break_time + ' s' : '', 'type="number" min="0"', t('cameras.break_time_hint', 'An event ends only after this long without motion.')) +
      ovNum('sensitivity', t('cameras.threshold','Threshold (frame-diff only)'), c.sensitivity, m.sensitivity, 'type="number" step="0.001"') +
      (OP ? '' : field(t('cameras.analysis_fps','Analysis FPS'), text('fps', c.fps || 10, 'type="number" min="1" max="30"')) +
      field(t('cameras.analysis_width', 'Analysis width (px)'), text('scale', c.scale || 640, 'type="number" min="160" step="32"'))) +
      (isNew || multi || OP ? '' : triggerHtml(c))],
    alerts: alertsHtml(c, multi),
    ai: [
      ovSel('ai', t('cameras.object_detection','Object detection'), [['1', t('cameras.on_lc', 'on')], ['0', t('cameras.off_lc', 'off')]], c.ai == null ? null : c.ai ? '1' : '0', ai.enabled ? t('cameras.on_lc', 'on') : t('cameras.off_lc', 'off')) +
      ovNum('ai_labels', t('cameras.objects_that_count','Objects that count'), (c.ai_labels || null) && c.ai_labels.join(', '), (ai.labels || []).join(', '), '', t('cameras.comma_separated', 'Comma separated, e.g. person, car, dog.')) +
      ovNum('ai_min_score', t('cameras.min_confidence','Min confidence (0-1)'), c.ai_min_score, ai.min_score, 'type="number" min="0.05" max="0.99" step="0.05"') +
      // (Only "on" changes anything: there is no shared setting, and the default is off.)
      ovSel('ai_confirm_camera', t('cameras.camera_own_detection', "Camera's own detection needs AI to agree"), [['1', t('cameras.on_lc', 'on')]], c.ai_confirm_camera === true ? '1' : null, t('cameras.off_lc', 'off'),
        t('cameras.camera_own_hint', "When the camera itself reports a person, vehicle or animal, it alerts only if AI sees one too (AI keeps looking while the camera reports). Doorbell presses, sounds and packages always count. If AI cannot look, the camera's word counts. Off: the camera's own detection alerts on its own.")) +
      (isNew || multi || c.remote || OP ? '' : spotsHtml()),
      ovSel('ai_ignore_parked', t('cameras.ignore_unmoved','Ignore objects that have not moved'), [['1', t('cameras.yes_lc', 'yes')], ['0', t('cameras.no_lc', 'no')]], c.ai_ignore_parked == null ? null : c.ai_ignore_parked ? '1' : '0', ai.ignore_parked === false ? t('cameras.no_lc', 'no') : t('cameras.yes_lc', 'yes'),
        t('cameras.ignore_parked_hint', 'A car parked in view (or someone sitting still) for a few minutes no longer confirms every motion event; one that arrives or leaves still does. AI also remembers spots where the same kind of thing is seen event after event (a bush or a bin it takes for a person, a parked car): they stop alerting until they move or go.')) +
      ovSel('ai_strict', t('cameras.stricter_confirmation','Stricter confirmation'), [['1', t('cameras.on_lc', 'on')], ['0', t('cameras.off_lc', 'off')]], c.ai_strict == null ? null : c.ai_strict ? '1' : '0', ai.strict ? t('cameras.on_lc', 'on') : t('cameras.off_lc', 'off'),
        t('cameras.strict_hint', 'Alert only when AI sees the object in 2 of 3 looks in a row and it moved between them. Fewer false alerts; someone passing very quickly may be missed.')) +
      ovSel('ai_hide_unconfirmed', t('cameras.show_only_ai_events','Show only events AI confirms'), [['1', t('cameras.on_lc', 'on')], ['0', t('cameras.off_lc', 'off')]], c.ai_hide_unconfirmed == null ? null : c.ai_hide_unconfirmed ? '1' : '0', ai.hide_unconfirmed ? t('cameras.on_lc', 'on') : t('cameras.off_lc', 'off'),
        t('cameras.hide_unconfirmed_hint', 'Motion where AI found none of the objects that count (a flag or branches in the wind, or only an umbrella) stays out of Events and the timeline. Nothing is deleted and recording is unaffected; Events can still show them.')) +
      (OP ? '' : field(t('cameras.package_detection','Package detection'), onoff('packages', !!c.packages),
        t('cameras.package_hint', 'For doorbells: after someone has been at the door, AmberSight compares the picture from before the visit with one a little after. Something new that looks like a box, parcel or mailer is a delivery ("Package at ..." alert, event and Home Assistant sensor); when it is gone after a later visit, "Package picked up". Uses the smart search picture model (downloaded the first time).')))],
    av: [
      field(t('cameras.audio','Audio'), onoff('audio', isNew ? true : !!c.audio), t('cameras.audio_hint', 'Sound in the live view and in recordings, when the camera sends it.')) +
      field(t('cameras.text_on_picture','Text on the picture'), text('overlay_text', c.overlay_text || '', 'maxlength="120" placeholder="e.g. {short} · {site}   {date} {time}"'),
        t('cameras.overlay_hint', "Drawn by the app over this camera's live view and playback (playback shows the recording's own date and time), and put into its snapshots, event pictures and time-lapse frames. Downloads carry the time as subtitles, or the text itself when \"Burn the text into this clip\" is on. Fill-ins: {fname}, {fshort} (short name), {fsite} (this server), {fdate}, {ftime}, and {fv} for a value an automation sends in (weather or a temperature from Home Assistant, for example) over MQTT (<code>&lt;prefix&gt;/overlay/NAME/set</code>) or <code>POST /api/overlay/NAME</code>. Empty = no text. {fv} shows in live view only.", { fname: '{name}', fshort: '{short}', fsite: '{site}', fdate: '{date}', ftime: '{time}', fv: '{v:NAME}' })),
      field(t('cameras.text_position','Position'), sel('overlay_pos', [['bottom-left', t('cameras.corner_bl', 'bottom left')], ['bottom-center', t('cameras.corner_bc', 'bottom center')], ['bottom-right', t('cameras.corner_br', 'bottom right')], ['top-left', t('cameras.corner_tl', 'top left')], ['top-center', t('cameras.corner_tc', 'top center')], ['top-right', t('cameras.corner_tr', 'top right')]], c.overlay_pos || 'bottom-left')) +
      field(t('cameras.also_burn','Also burn it into recordings'), onoff('overlay', !!c.overlay),
        t('cameras.also_burn_help','Off: the app draws the text, which costs nothing. On: the text becomes part of the video files too (without text set: name, date and time). This re-encodes the camera\'s video (on the graphics card when it has a video encoder that passed the test at start, else on the processor: about one core per 4K camera) and turns off smooth live view for this camera: Live and the apps fall back to a snapshot that refreshes, with no sound. Leave it off unless the files themselves must carry the text.')) +
      (isNew || multi ? '' : reencodeHtml(c)) +
      (isNew || multi || c.remote ? '' : field(t('cameras.show_in_apple_home', 'Show in Apple Home'), onoff('homekit', !!c.homekit),
        t('cameras.show_in_apple_home_hint', 'Shown in the Home app with live video, a motion sensor and a snapshot while Apple Home is on (Settings, Connections, Apple Home). Everyone in that Home sees it.')))],
  };
  if (OP) return { motion: out.motion, alerts: out.alerts, ai: out.ai };
  if (!isNew && !multi && !c.remote) { out.tamper = tamperHtml(c); out.unusual = unusualHtml(c); }
  if (!isNew && !multi && !c.remote && isNetCam(c)) out.network = [netinfoHtml(), ''];
  if (!isNew && !multi && isNetCam(c)) out.watchdog = watchdogHtml(c);
  if (!isNew && !multi && !c.remote && isNetCam(c)) out.controls = controlsHtml(c);
  if (multi) {
    // Per-camera things make no sense in bulk: name, groups, stream URLs, credentials, zones, sounds, watchdog.
    delete out.general;
    out.stream = [out.stream[1], ''];
  }
  return out;
}

function sectionsHtml(c, isNew, multi) {
  const secs = sectionsOf(c, isNew, multi);
  const open = moreState();
  return SECTIONS.filter(([k]) => secs[k]).map(([k, title]) =>
    '<section class="cs-sec" data-p="' + k + '" aria-labelledby="cs-h-' + k + '"><div class="cs-sechd"><h3 id="cs-h-' + k + '">' + title + '</h3><span class="cs-chg" data-chg hidden></span></div>' +
    '<div class="cs-sum" data-sum></div>' +
    '<div class="cs-pane cs-basic">' + secs[k][0] + '</div>' +
    (secs[k][1] ? '<details class="cs-extra" data-more="' + k + '"' + (open[k] ? ' open' : '') + '><summary>' + t('cameras.more_settings', 'More settings') + '</summary><div class="cs-pane">' + secs[k][1] + '</div></details>' : '') +
    '</section>').join('');
}

function motionLevelText(d) {
  const lv = d.querySelector('[data-lv]');
  if (!lv) return '?';
  return lv.value === '' ? t('cameras.servers_setting', "server's setting") : lv.value === 'mixed' ? t('cameras.mixed_lc', 'mixed') : (MO_NAMES[lv.value] || t('cameras.custom_lc', 'custom')).toLowerCase();
}

// ---------- one-line summaries and "N changed from defaults" ----------
function updateSummaries(d, c, base) {
  const m = (D && D.motion) || {}, ai = (D && D.ai) || {}, g = (D && D.watchdog) || {};
  const v = (k) => { const el = d.querySelector('[data-k="' + k + '"]'); return el ? el.value.trim() : ''; };
  const chk = (a) => { const el = d.querySelector('[' + a + ']'); return el ? el.checked : false; };
  const num = (k, dflt) => v(k) !== '' ? v(k) : dflt;
  const set = (k, txt) => { const el = d.querySelector('.cs-sec[data-p="' + k + '"] [data-sum]'); if (el) el.textContent = txt; };
  const onOff = (x) => (x ? t('cameras.on_lc', 'on') : t('cameras.off_lc', 'off'));
  const grp = readGroups(d);
  set('general', [v('name') || t('cameras.unnamed', 'Unnamed'), grp.length ? t('cameras.n_groups', '{n, plural, one {# group} other {# groups}}', { n: grp.length }) : t('cameras.no_groups', 'no groups'), d.querySelector('[data-k="enabled"]') && v('enabled') === '0' ? t('cameras.disabled_lc', 'disabled') : t('cameras.enabled_lc', 'enabled')].join(' · '));
  const src = v('src');
  let where = '';
  if (src === 'net') { try { where = new URL(v('url')).host; } catch (e) { where = v('url') ? t('cameras.custom_url', 'custom URL') : t('cameras.no_url_yet', 'no URL yet'); } }
  set('stream', ({ net: t('cameras.src_net', 'Network camera'), device: t('cameras.src_device', 'Local device'), screen: t('cameras.src_screen', 'Screen'), helper: t('cameras.src_helper', 'Another computer'), push: t('cameras.src_push', 'Pushed stream') }[src] || '') + (where ? ' · ' + where : '') + (src === 'net' && v('sub_url') ? ' · ' + t('cameras.with_sub_stream', 'with sub stream') : ''));
  set('recording', (v('record') === '0' ? t('cameras.recording_off', 'Recording: off') : t('cameras.recording_mode', 'Recording: {mode}', { mode: { 0: t('cameras.rm_continuous', 'continuous'), 1: t('cameras.rm_motion_only', 'motion only'), 2: t('cameras.rm_sub_around', 'continuous sub stream, main around events') }[v('record_mode')] || t('cameras.rm_continuous', 'continuous') })) + (v('copy_events_to') ? ' · ' + t('cameras.clips_also_saved', 'event clips also saved to a folder') : ''));
  const zn = (c.zones || []).length + (c.zone_polys || []).length;
  set('motion', v('motion') === '0' ? t('cameras.motion_off', 'Motion: off') : t('cameras.motion_summary', 'Motion: {alg} · {zones} · sensitivity {level}', { alg: v('motion_algorithm') || m.algorithm || 'objects', zones: t('cameras.n_zones', '{n, plural, one {# zone} other {# zones}}', { n: zn }), level: motionLevelText(d) }) + (v('schedule') ? ' · ' + v('schedule') : ''));
  const al = v('alerts');
  const chans = d.querySelector('[data-chall]');
  set('alerts', t('cameras.alerts_state', 'Alerts: {state}', { state: al === '' ? t('cameras.on_default', 'on (default)') : al === '1' ? t('cameras.on_lc', 'on') : t('cameras.off_lc', 'off') }) + ' · ' + (v('alert_schedule') || t('cameras.any_time', 'any time')) + ' · ' + (v('nf') === 'some' && d.querySelector('[data-nflist] .chip.on') ? t('cameras.only_list', 'only {list}', { list: [...d.querySelectorAll('[data-nflist] .chip.on')].map(b => objName(b.dataset.nl)).join(', ') }) + ' · ' : '') + (OP ? '' : !chans || chans.checked ? t('cameras.all_services_lc', 'all services') : t('cameras.n_services', '{n} service(s)', { n: d.querySelectorAll('[data-ch]:checked').length })));
  const aiOn = v('ai') === '' ? !!ai.enabled : v('ai') === '1';
  set('ai', t('cameras.ai_state', 'AI: {state}', { state: onOff(aiOn) }) + (aiOn ? ' · ' + (v('ai_labels') || (ai.labels || []).join(', ') || t('cameras.default_objects', 'default objects')) + ' · ' + t('cameras.min_score', 'min {score}', { score: num('ai_min_score', ai.min_score != null ? ai.min_score : '?') }) : ''));
  set('av', t('cameras.audio_summary', 'Audio: {state} · text {text}', { state: onOff(v('audio') === '1'), text: v('overlay_text') ? t('cameras.text_set', 'set') : t('cameras.text_none', 'none') }));
  const ws = watchSummaries(d);
  if (ws.tamper) set('tamper', ws.tamper);
  if (ws.unusual) set('unusual', ws.unusual);
  const cs = controlsSummary(d);
  if (cs) set('controls', cs);
  const wdEl = d.querySelector('[data-wd-en]');
  if (wdEl) set('watchdog', t('cameras.watchdog_summary', 'Watchdog: {state} · restart via {how}', { state: onOff(wdEl.checked), how: v('wd_reboot') || 'auto' }) + (v('wd_kind') ? ' · ' + t('cameras.power_switch_lc', 'power switch') : ''));
  // "N changed": how many fields of the section differ from the saved values (formSig's order).
  const parts = base ? base.split('\u0001') : null;
  const els = parts ? [...d.querySelectorAll(SIG_SEL)] : [];
  const chips = parts ? [...d.querySelectorAll('.cs-body .chip')] : [];
  d.querySelectorAll('.cs-sec').forEach(sec => {
    let n = 0;
    if (parts && parts.length === els.length + chips.length * 2) {
      els.forEach((el, i) => { if (sec.contains(el) && !(el.closest('[data-addr]') && (el.dataset.k === 'url' || el.dataset.k === 'sub_url')) && String(el.type === 'checkbox' ? (el.checked ? 1 : 0) : el.value) !== parts[i]) n++; });
      if (sec.querySelector('[data-addr]')) n += addrChanged(d);
      chips.forEach((b, i) => { if (sec.contains(b) && String(b.classList.contains('on') ? 1 : 0) !== parts[els.length + i * 2 + 1]) n++; });
    }
    const b = sec.querySelector('[data-chg]');
    b.hidden = !n; b.textContent = t('cameras.changed', '{n} changed', { n });
  });
}

// The camera as the form currently describes it (so the strip shows unsaved edits too).
function camFromForm(d, c) {
  const v = (k) => { const el = d.querySelector('[data-k="' + k + '"]'); return el ? el.value.trim() : null; };
  const o = Object.assign({}, c);
  if (v('motion') != null) o.motion_enabled = v('motion') === '1';
  if (v('record') != null) o.record = v('record') === '1';
  if (v('record_mode') != null) o.record_motion_only = v('record_mode') === '1';
  if (v('schedule') != null) o.schedule = v('schedule') || null;
  if (v('alert_schedule') != null) o.alert_schedule = v('alert_schedule') || null;
  if (v('alerts') != null) o.alerts = v('alerts') === '' ? null : v('alerts') === '1';
  const en = v('enabled'); if (en != null) o.enabled = en === '1';
  const sn = d.querySelector('[data-snd]'); if (sn) o.audio_trigger = sn.checked;
  return o;
}
function wireArmStrip(d, c, cleanups) {
  const host = d.querySelector('[data-armhost]');
  if (!host) return;
  let strip = null, data = null, timer = 0, dead = false;
  const redraw = () => { if (strip) strip.update(camFromForm(d, c), data); };
  const onChange = () => { clearTimeout(timer); timer = setTimeout(redraw, 250); };
  loadArmData(api).then(dt => {
    if (dead || !host.isConnected) return;
    data = dt; strip = armStrip(host, camFromForm(d, c), dt);
  }).catch(() => { host.textContent = t('cameras.could_not_work_out_schedule', 'Could not work out the schedule.'); });
  d.addEventListener('input', onChange); d.addEventListener('change', onChange);
  cleanups.push(() => { dead = true; clearTimeout(timer); if (strip) strip.destroy(); });
}

// ---------- the side panel ----------
let drawer = null;          // the one panel element
let cur = null;             // { key, id, isNew, root, c, cleanup, dirty() }
let openSeq = 0;
let markTimer = 0;
const reduced = () => window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches;

function ensureCss() {
  if (document.getElementById('cameraPanelCss')) return;
  const l = document.createElement('link');
  l.id = 'cameraPanelCss'; l.rel = 'stylesheet'; l.href = '/static/css/camera-panel.css';
  document.head.appendChild(l);
}
function ensureDrawer() {
  if (drawer && drawer.isConnected) return drawer;
  ensureCss();
  drawer = document.createElement('aside');
  drawer.className = 'cs-drawer';
  drawer.setAttribute('role', 'dialog');
  drawer.setAttribute('aria-label', t('cameras.settings_label', 'Camera settings'));
  drawer.setAttribute('aria-modal', 'true');
  drawer.tabIndex = -1;
  // Tab stays inside the panel (Esc closes it and gives the focus back to what opened it).
  drawer.addEventListener('keydown', (ev) => {
    if (ev.key !== 'Tab' || !cur) return;
    const f = [...drawer.querySelectorAll('a[href], button:not([disabled]), input:not([disabled]):not([type=hidden]), select:not([disabled]), textarea:not([disabled]), summary, [tabindex]:not([tabindex="-1"])')].filter(e => e.offsetParent !== null);
    if (!f.length) { ev.preventDefault(); drawer.focus(); return; }
    const a = document.activeElement;
    if (ev.shiftKey && (a === f[0] || a === drawer)) { ev.preventDefault(); f[f.length - 1].focus(); }
    else if (!ev.shiftKey && a === f[f.length - 1]) { ev.preventDefault(); f[0].focus(); }
  });
  // Where the panel covers the page (narrow screens), a tap beside it closes it.
  let scrim = document.querySelector('.cs-scrim');
  if (!scrim) {
    scrim = document.createElement('div');
    scrim.className = 'cs-scrim';
    scrim.addEventListener('click', () => { closePanel(); });
    document.body.appendChild(scrim);
  }
  document.body.appendChild(drawer);
  return drawer;
}
// Outline the tile of the camera being edited.
function markTile() {
  document.querySelectorAll('.tile.editing').forEach(t => { if (!cur || t.dataset.id !== String(cur.id)) t.classList.remove('editing'); });
  if (cur && !cur.isNew) { const t = document.querySelector('.tile[data-id="' + cur.id + '"]'); if (t) t.classList.add('editing'); }
}
bus.on('cameras', () => {
  if (!cur) return;
  markTile();
  const c = camFromId(cur.id);
  const dot = cur.root.querySelector('[data-dot]');
  if (c && dot) { dot.className = 'cs-dot ' + dotClass(c); dot.title = dotTitle(c); }
});
// Phones: the section index scrolls sideways; faded edges show there is more that way.
function idxFade(root) {
  const x = root.querySelector('.cs-idx');
  if (!x) return;
  const upd = () => {
    x.classList.toggle('fade-l', x.scrollLeft > 2);
    x.classList.toggle('fade-r', x.scrollLeft + x.clientWidth < x.scrollWidth - 2);
  };
  x.addEventListener('scroll', upd, { passive: true });
  if (window.ResizeObserver) new ResizeObserver(upd).observe(x);
  upd();
}
const dotClass = (c) => (c.enabled === false ? 'off' : c.online ? 'ok' : c.sleeping ? 'sleep' : 'bad');
const dotTitle = (c) => (c.enabled === false ? t('cameras.disabled', 'Disabled') : c.online ? t('cameras.online', 'Online') : c.sleeping ? t('cameras.asleep', 'Asleep (a battery camera saving power)') : t('cameras.offline', 'Offline'));

// Everything the user can change, as one string: dirty = it differs from the opening state.
// (data-nosig: fields that only feed another field, such as the address parts of the stream URL.)
const SIG_SEL = '.cs-body input:not([data-nosig]), .cs-body select:not([data-nosig]), .cs-body textarea:not([data-nosig])';
function formSig(root) {
  const parts = [...root.querySelectorAll(SIG_SEL)].map(el => (el.type === 'checkbox' ? (el.checked ? 1 : 0) : el.value));
  root.querySelectorAll('.cs-body .chip').forEach(b => parts.push(b.dataset.g || b.dataset.sn || b.dataset.nl || '', b.classList.contains('on') ? 1 : 0));
  return parts.join('\u0001');
}

// A three-way "unsaved changes" question: 'save' | 'discard' | 'keep'.
function unsavedDlg(name) {
  return new Promise(res => {
    let done = false;
    const fin = (v) => { if (!done) { done = true; res(v); } d.__close(); };
    const d = openDlg(t('cameras.unsaved_changes', 'Unsaved changes'), t('cameras.unsaved_msg', '<div>You changed settings for <b>{name}</b> and have not saved them.</div>', { name: esc(name) }) +
      '<div class="row"><button class="primary" data-s>' + t('cameras.save', 'Save') + '</button><button class="btn danger" data-d>' + t('cameras.discard_changes', 'Discard changes') + '</button><button class="btn" data-keep>' + t('cameras.keep_editing', 'Keep editing') + '</button></div>', true);
    const orig = d.__close;
    d.__close = () => { if (!done) { done = true; res('keep'); } orig(); };
    d.querySelector('[data-s]').onclick = () => fin('save');
    d.querySelector('[data-d]').onclick = () => fin('discard');
    d.querySelector('[data-keep]').onclick = () => fin('keep');
    d.querySelector('.bar button').onclick = () => d.__close();
    d.querySelector('[data-keep]').focus();
  });
}
// True when it is fine to replace/close the panel (nothing unsaved, or the user chose).
async function leave() {
  if (!cur || !cur.dirty()) return true;
  const r = await unsavedDlg(cur.c.name || t('cameras.this_camera', 'this camera'));
  if (r === 'keep') return false;
  if (r === 'save') return await cur.save();
  return true;
}
async function closePanel() {
  if (!cur) return true;
  if (!(await leave())) return false;
  teardown();
  return true;
}
function teardown() {
  if (!cur) return;
  const c = cur;
  cur = null;
  try { c.cleanup(); } catch (e) { /* nothing */ }
  markTile();
  document.body.classList.remove('cs-open');
  if (drawer) {
    drawer.classList.remove('open');
    const dr = drawer;
    setTimeout(() => { if (!cur && dr.isConnected) dr.replaceChildren(); }, 260);
  }
  overlaysChanged();
  const op = c.opener;
  if (op && op.isConnected && typeof op.focus === 'function') { try { op.focus({ preventScroll: true }); } catch (e) { /* gone */ } }
}
backLayer(25, () => !!cur, () => { closePanel(); });
window.addEventListener('keydown', (ev) => {
  if (ev.key !== 'Escape' || !cur || topDlgOpen() || paletteOpen() || ev.defaultPrevented) return;
  if (document.querySelector('.ctxmenu, .ze')) return;
  ev.preventDefault(); ev.stopImmediatePropagation();
  closePanel();
}, true);

function panelHtml(c, isNew) {
  const head = '<div class="cs-head"><div class="cs-title"><span class="cs-dot ' + (isNew ? 'off' : dotClass(c)) + '" data-dot title="' + (isNew ? '' : dotTitle(c)) + '"></span><h2>' + esc(isNew ? t('cameras.add_camera', 'Add camera') : c.name) + '</h2></div>' +
    '<span class="cs-state" data-state aria-live="polite"></span>' + helpButton('camera') +
    '<button type="button" class="cs-x" data-x title="' + t('cameras.close_esc', 'Close (Esc)') + '" aria-label="' + t('cameras.close', 'Close') + '"><svg class="ic"><use href="#i-x"/></svg></button></div>';
  const secs = sectionsOf(c, isNew);
  const idx = '<div class="cs-idx" role="navigation" aria-label="' + t('cameras.sections', 'Sections') + '">' + SECTIONS.filter(([k]) => secs[k]).map(([k, label]) => '<button type="button" data-jump="' + k + '">' + label + '</button>').join('') + '</div>';
  const actions = isNew || OP ? '' : '<div class="cs-acts"><button class="btn" data-copy title="' + t('cameras.copy_to', 'Copy motion, recording, alert or AI settings to other cameras') + '">' + t('cameras.copy_to_btn', 'Copy to...') + '</button><span class="cs-sp"></span><button class="btn danger" data-remove>' + t('cameras.remove_camera', 'Remove camera') + '</button></div>';
  const opNote = OP ? '<div class="hint cs-opnote">' + t('cameras.op_note', 'You can change when and where this camera detects and alerts. Its other settings are changed by an admin.') + '</div>' : '';
  return head + idx + '<div class="cs-body" data-body>' + opNote + sectionsHtml(c, isNew) + actions + '</div>' +
    '<div class="cs-foot"><div class="asys-err" data-err role="alert"></div><div class="cs-footrow"><button class="primary" data-save disabled>' + (isNew ? t('cameras.add_camera', 'Add camera') : t('cameras.save', 'Save')) + '</button><button class="btn" data-cancel>' + t('cameras.close', 'Close') + '</button></div></div>';
}

// Build the panel contents for camera c (or a new one) and wire everything.
function render(id, c, isNew, keepScroll, savedNote) {
  const dr = ensureDrawer();
  const opener = cur ? cur.opener : document.activeElement;
  if (cur) { try { cur.cleanup(); } catch (e) { /* nothing */ } }
  const root = document.createElement('div');
  root.className = 'cs-root';
  root.innerHTML = panelHtml(c, isNew);
  dr.replaceChildren(root);
  idxFade(root);
  const d = root;
  const body = d.querySelector('[data-body]');
  const err = d.querySelector('[data-err]');
  const state = { key: isNew ? 'new' : String(id), id, isNew, root, c, opener, cleanup: null, touched: false, base: '' };
  const cleanups = [];
  state.cleanup = () => { cleanups.forEach(f => { try { f(); } catch (e) { /* nothing */ } }); clearInterval(markTimer); };
  cur = state;
  document.body.classList.add('cs-open');

  d.__inView = (k) => {
    const sec = d.querySelector('.cs-sec[data-p="' + k + '"]');
    if (!sec) return false;
    const a = sec.getBoundingClientRect(), b = body.getBoundingClientRect();
    return a.bottom > b.top && a.top < b.bottom && !document.hidden;
  };
  if (!OP) { wireSource(d, c); wireAddr(d, c, isNew); wireGroups(d); }
  wireAlerts(d);
  wireTimeRanges(d);
  wireCopy(d);
  wireCardFill(d, c);
  wireArmStrip(d, c, cleanups);
  const stopSound = wireSound(d, c);
  if (stopSound) cleanups.push(stopSound);
  if (!isNew && !OP) wireWatchdog(d, c);
  if (!isNew && !OP) wireControls(d, c);
  if (!isNew && !OP) { const stopN = wireNetinfo(d, c); if (stopN) cleanups.push(stopN); }
  if (!isNew) cleanups.push(wirePreview(d, id));
  const zb = d.querySelector('[data-zedit]');
  if (zb) zb.onclick = () => openZoneEditor(id, {
    opener: zb,
    onSaved: (cam) => { const z = d.querySelector('[data-zsum]'); if (z) z.textContent = zonesSummary(cam); },
  });

  const qb = d.querySelector('[data-qedit]');
  if (qb) qb.onclick = () => openZoneEditor(id, {
    mode: 'quiet', opener: qb,
    onSaved: (cam) => { const z = d.querySelector('[data-qsum]'); if (z) z.textContent = quietSummary((cam.alert_ignore_polys || []).length); },
  });

  // "Default" buttons clear an override; typing shows them again.
  d.addEventListener('click', (e) => {
    const r = e.target.closest('[data-reset]'); if (!r) return;
    const inp = d.querySelector('[data-k="' + r.dataset.reset + '"]'); inp.value = ''; r.hidden = true; inp.focus();
    inp.dispatchEvent(new Event('input', { bubbles: true }));
  });
  d.addEventListener('input', (e) => {
    const k = e.target.dataset && e.target.dataset.k;
    if (k) { const r = d.querySelector('[data-reset="' + k + '"]'); if (r) r.hidden = e.target.value.trim() === ''; }
    if (e.target.classList && e.target.classList.contains('bad') && e.isTrusted) clearFieldErr(e.target);
  });

  wireMotionLevel(d);

  // dirty tracking and the header's save state
  const stEl = d.querySelector('[data-state]');
  const saveBtn = d.querySelector('[data-save]');
  const rebase = () => { state.base = formSig(d); };
  rebase();
  const rebaseT = setTimeout(() => { if (!state.touched) rebase(); }, 900);
  cleanups.push(() => clearTimeout(rebaseT));
  state.dirty = () => state.touched && formSig(d) !== state.base;
  let saved = !!savedNote;
  const paint = () => {
    const dirty = state.dirty();
    saveBtn.disabled = !dirty;
    stEl.className = 'cs-state' + (dirty ? ' dirty' : saved ? ' saved' : '');
    stEl.textContent = dirty ? t('cameras.unsaved_changes', 'Unsaved changes') : saved ? t('cameras.saved', 'Saved') : '';
    updateSummaries(d, c, state.base);
  };
  const touch = (e) => { if (e.isTrusted) { state.touched = true; saved = false; } paint(); };
  d.addEventListener('input', touch);
  d.addEventListener('change', touch);
  d.addEventListener('click', (e) => { if (e.isTrusted && e.target.closest('.chip, [data-reset], .cs-reset, [data-newkey], [data-touch]')) { state.touched = true; saved = false; } setTimeout(paint, 0); });
  paint();
  // A switch in the Tamper or Unusual section saves by itself; the form then counts that section as saved.
  const ctx = {
    rebase: (sec) => {
      const els = [...d.querySelectorAll(SIG_SEL)];
      const chips = [...d.querySelectorAll('.cs-body .chip')];
      const parts = state.base.split('\u0001');
      els.forEach((el, i) => { if (sec.contains(el)) parts[i] = el.type === 'checkbox' ? (el.checked ? 1 : 0) : el.value; });
      chips.forEach((b, i) => { if (sec.contains(b)) parts[els.length + i * 2 + 1] = b.classList.contains('on') ? 1 : 0; });
      state.base = parts.join('\u0001');
      paint();
    },
    rebaseEls: (list) => {
      const els = [...d.querySelectorAll(SIG_SEL)];
      const parts = state.base.split('\u0001');
      els.forEach((el, i) => { if (list.includes(el)) parts[i] = el.type === 'checkbox' ? (el.checked ? 1 : 0) : el.value; });
      state.base = parts.join('\u0001');
      paint();
    },
  };
  if (!isNew && !OP) {
    const stopT = wireTamper(d, c, ctx); if (stopT) cleanups.push(stopT);
    wireUnusual(d, c, ctx);
    wireSpots(d, c);
    cleanups.push(wireOnvif(d, c, ctx));
    wireSubFind(d, c, ctx);
    wireSubNote(d, c);
  }
  if (!OP) wireHw(d, c);

  // section index
  const idxBtns = [...d.querySelectorAll('[data-jump]')];
  const secEls = [...d.querySelectorAll('.cs-sec')];
  const hdH = () => 0;
  idxBtns.forEach(b => {
    b.onclick = () => {
      const sec = d.querySelector('.cs-sec[data-p="' + b.dataset.jump + '"]');
      body.scrollTo({ top: sec.offsetTop - hdH(), behavior: reduced() ? 'auto' : 'smooth' });
    };
  });
  let curSec = '';
  const onScroll = () => {
    let k = secEls[0].dataset.p;
    for (const s of secEls) if (s.offsetTop - 24 <= body.scrollTop) k = s.dataset.p;
    if (body.scrollTop + body.clientHeight >= body.scrollHeight - 2) k = secEls[secEls.length - 1].dataset.p;
    if (k === curSec) return;
    curSec = k;
    idxBtns.forEach(b => { const on = b.dataset.jump === k; b.classList.toggle('on', on); if (on) b.setAttribute('aria-current', 'true'); else b.removeAttribute('aria-current'); if (on) { const nav = b.parentNode; const l = b.offsetLeft - nav.clientWidth / 2 + b.offsetWidth / 2; nav.scrollTo({ left: l }); } });
  };
  body.addEventListener('scroll', onScroll, { passive: true });
  d.querySelectorAll('details.cs-more').forEach(det => det.addEventListener('toggle', () => { setMore(det.dataset.more, det.open); onScroll(); }));
  if (keepScroll) body.scrollTop = keepScroll;
  onScroll();

  // buttons
  d.querySelector('[data-x]').onclick = () => closePanel();
  d.querySelector('[data-cancel]').onclick = () => closePanel();
  const doSave = async () => {
    err.textContent = '';
    d.querySelectorAll('.cs-ferr').forEach(x => x.remove());
    d.querySelectorAll('.bad').forEach(x => x.classList.remove('bad'));
    if (!validate(d, isNew)) return false;
    const rawBody = OP ? operatorBody(d, c) : readForm(d, c, isNew);
    if (!isNew && !rawBody.password) delete rawBody.password;
    saveBtn.disabled = true; stEl.className = 'cs-state'; stEl.textContent = t('cameras.saving', 'Saving...');
    try {
      if (isNew) await api('/api/cameras', { json: rawBody });
      else await api('/api/cameras/' + id, { method: 'PUT', json: rawBody });
    } catch (e) {
      showServerError(d, e.body || e.message, err);
      paint();
      return false;
    }
    toast(isNew ? t('cameras.camera_added', 'Camera added') : t('cameras.saved_name', 'Saved {name}', { name: rawBody.name || c.name }), { kind: 'ok' });
    if (isNew) { cur = state; teardown(); await refreshCameras(); return true; }
    const scroll = body.scrollTop;
    await refreshCameras();
    const nc = camFromId(id);
    if (cur === state && nc) render(id, nc, false, scroll, true);
    return true;
  };
  state.save = doSave;
  saveBtn.onclick = doSave;
  d.addEventListener('keydown', (e) => { if (e.key === 'Enter' && (e.ctrlKey || e.metaKey) && !saveBtn.disabled) { e.preventDefault(); doSave(); } });
  const rm = d.querySelector('[data-remove]');
  if (rm) rm.onclick = () => confirmRemove(id, () => { cur = state; teardown(); });
  const cp = d.querySelector('[data-copy]');
  if (cp) cp.onclick = () => copyDlg(d, c);

  markTile();
  clearInterval(markTimer);
  markTimer = setInterval(markTile, 1500);
  const first = !dr.classList.contains('open');
  if (first) {
    dr.classList.remove('open');
    void dr.offsetWidth;
    // Below the header on wide screens, so the shield, health chip and clock stay visible.
    const hd = document.querySelector('header');
    document.documentElement.style.setProperty('--hdr-h', (hd ? hd.offsetHeight : 0) + 'px');
    requestAnimationFrame(() => dr.classList.add('open'));
    overlaysChanged();
  }
  if (first || isNew) setTimeout(() => { const f = isNew ? d.querySelector('[data-k="name"]') : null; (f || dr).focus({ preventScroll: true }); }, 30);
  return state;
}

// Client-side checks with the errors next to the fields. True when fine.
function validate(d, isNew) {
  let first = null;
  const bad = (k, msg) => { const el = d.querySelector('[data-k="' + k + '"]') || d.querySelector('[data-k="src"]'); const x = fieldErr(el, msg); if (!first) first = el; return x; };
  const v = (k) => { const el = d.querySelector('[data-k="' + k + '"]'); return el ? el.value.trim() : ''; };
  if (!OP && !v('name')) bad('name', t('cameras.give_name', 'Give the camera a name.'));
  const src = v('src');
  if (!OP && src === 'net') addrValidate(d).forEach(([k, msg]) => bad(k, msg));
  else if (!OP && !sourceUrl(d) && src !== 'helper') {
    if (src === 'device') bad('dev', t('cameras.pick_device', 'Pick a capture device (or type its name).'));
    else bad('url', t('cameras.stream_url_needed', 'A stream URL is needed.'));
  } else if (src === 'helper' && !readHelper(d)) bad('src', t('cameras.pick_computer', 'Pick a computer and what to capture.'));
  if (!OP && src === 'net') {
    const u = v('url'), su = v('sub_url');
    if (u && !/^[a-z][a-z0-9+.-]*:\/\//i.test(u)) bad('url', t('cameras.stream_url_format', 'Stream URL must start with rtsp:// (or another stream address such as http://).'));
    if (su && !/^(rtsps?|https?|rtmp):\/\/[^/?#\s]+/i.test(su)) bad('sub_url', t('cameras.sub_stream_url_format', 'Sub stream URL must start with rtsp:// (or rtsps://, http://, https://), e.g. rtsp://192.168.1.50/sub.'));
  }
  d.querySelectorAll('[data-trf]').forEach(box => {
    const raw = box.querySelector('[data-trraw] input');
    if (raw.value.trim() && !trParse(raw.value)) bad(raw.dataset.k, t('cameras.time_range_format', 'Write it like 07:00-21:00 (hours 00-23).'));
  });
  if (first) {
    first.scrollIntoView({ block: 'center', behavior: reduced() ? 'auto' : 'smooth' });
    try { if (first.type !== 'hidden' && !first.hidden) first.focus({ preventScroll: true }); } catch (e) { /* hidden */ }
    return false;
  }
  return true;
}
// The server names the setting in its message: put it next to that field when we can.
function showServerError(d, msg, errBox) {
  let text = msg;
  try { const j = JSON.parse(msg); if (j && j.error) text = j.error; } catch (e) { /* plain text */ }
  const map = [[/alert window/i, 'alert_schedule'], [/night window/i, 'alert_night'], [/one alert per visit/i, 'visit_secs'], [/no-motion watch/i, 'no_motion_schedule'], [/arm window|motion schedule/i, 'schedule'], [/^name\b|camera name|name is/i, 'name'], [/sub stream url/i, 'sub_url'], [/stream url|\burl\b/i, 'url'], [/keep copies/i, 'copy_events_keep_days'], [/also save event clips|event copies/i, 'copy_events_to']];
  for (const [re, k0] of map) {
    const k = k0 === 'url' || k0 === 'sub_url' ? addrErrKey(d, k0) : k0;
    const el = d.querySelector('[data-k="' + k + '"]');
    if (re.test(text) && el) { fieldErr(el, text); el.scrollIntoView({ block: 'center' }); errBox.textContent = ''; return; }
  }
  errBox.textContent = text;
}

// A live picture while the Motion section is in view, about once a second.
function wirePreview(d, id) {
  const box = d.querySelector('[data-prev]');
  if (!box) return () => {};
  const img = box.querySelector('img'), st = box.querySelector('[data-pst]'), none = box.querySelector('[data-pnone]');
  let stop = false, timer = 0;
  const tick = () => {
    if (stop || !d.isConnected) return;
    const c = camFromId(id);
    const mo = !!(c && c.motion);
    st.textContent = mo ? t('cameras.motion_now', 'Motion now') : t('cameras.quiet', 'Quiet');
    st.classList.toggle('now', mo);
    if (!d.__inView || !d.__inView('motion') || (c && c.enabled === false)) { timer = setTimeout(tick, 1000); return; }
    // A battery camera asleep: no picture is asked (the server would answer with the last one taken, or 503): say so, and look again once it wakes.
    if (c && c.sleeping && !c.online) {
      img.hidden = true; none.hidden = false; none.textContent = t('cameras.asleep', 'Asleep (a battery camera saving power)');
      timer = setTimeout(tick, 2000); return;
    }
    none.textContent = t('cameras.no_picture_now', 'No picture right now');
    const n = new Image();
    n.onload = () => { img.src = n.src; img.hidden = false; none.hidden = true; timer = setTimeout(tick, 1000); };
    n.onerror = () => { img.hidden = true; none.hidden = false; timer = setTimeout(tick, 3000); };
    n.src = '/api/snapshot/' + id + '?t=' + Date.now();
  };
  tick();
  return () => { stop = true; clearTimeout(timer); };
}

// The settings panel for one camera (id), or for a new camera (id null).
export async function openCameraDialog(id) {
  if (!state.isAdmin && !(id != null && can('camera_detection'))) {
    msgDlg(state.role === 'operator' ? t('cameras.operator_cannot', 'This account cannot change camera settings: an admin can allow it to change detection and alert settings') : t('cameras.view_only', 'View-only account: camera settings need an admin sign-in'));
    return;
  }
  const c0 = id == null ? null : camFromId(id);
  if (!state.isAdmin && c0 && c0.remote) { msgDlg(t('cameras.remote_settings', 'Settings of a camera on another server are changed on that server')); return; }
  const isNew = id == null;
  const key = isNew ? 'new' : String(id);
  if (cur && cur.key === key) { ensureDrawer().focus({ preventScroll: true }); return; }
  const c = isNew ? { fps: 10, scale: 640 } : camFromId(id);
  if (!c) { msgDlg(t('cameras.not_exists', 'That camera no longer exists')); return; }
  const seq = ++openSeq;
  if (!(await leave())) return;
  // (Operators: the shared defaults are an admin's; fields show their own values.)
  // (Operators get the shared defaults alone, to show what "Default" means.)
  try { D = await api(state.isAdmin ? '/api/settings' : '/api/camera-defaults'); } catch (e) { D = null; }
  if (seq !== openSeq) return;
  OP = !state.isAdmin;
  const keep = cur;
  const c2 = isNew ? c : (camFromId(id) || c);
  render(id, c2, isNew);
  if (keep && keep !== cur) { /* replaced: its timers were stopped in render */ }
}

// ---------- several cameras at once ----------
// Same sections and fields as the single panel. A field whose value differs between the chosen
// cameras shows "Mixed" and is left alone unless the user edits it; only edited fields are
// sent, one PUT per camera with just those keys.
const MIXED = '\u0001mixed';
// data-k of a field -> the config keys it writes (default: the same name).
const BULK_KEYS = { record_mode: ['record_motion_only', 'record_sub'], hw_kind: ['hwaccel'], hw_node: ['hwaccel'] };
const BULK_BASE = (v, num) => ({
  record: v('record') === '1', record_motion_only: v('record_mode') === '1', record_sub: v('record_mode') === '2', direct: v('direct') === '1',
  on_demand: v('on_demand') === '1', idle_timeout: Math.min(604800, Math.max(30, num('idle_timeout', 300) || 300)), motion: v('motion') === '1',
  fps: num('fps', 10), scale: num('scale', 640), audio: v('audio') === '1', overlay: v('overlay') === '1', packages: v('packages') === '1' ? true : null,
  overlay_text: v('overlay_text') || null, overlay_pos: v('overlay_pos') || null,
  copy_events_to: v('copy_events_to') || null, copy_events_keep_days: Math.min(3650, Math.max(0, Math.round(num('copy_events_keep_days', 0)) || 0)),
  copy_events_only_confirmed: v('copy_events_only_confirmed') === '1', transport: v('transport') || 'auto',
  connect: v('connect') || 'rtsp',
});
// What each chosen camera's form would hold, per field.
function fieldValues(c) {
  const box = document.createElement('div');
  box.innerHTML = sectionsHtml(c, false, true);
  const m = {};
  box.querySelectorAll('[data-k]').forEach(el => { m[el.dataset.k] = el.value; });
  return m;
}
function bulkBody(d, touched) {
  const v = (k) => { const el = d.querySelector('[data-k="' + k + '"]'); return el ? el.value.trim() : ''; };
  const num = (k, dflt) => { const x = v(k); return x === '' ? dflt : Number(x); };
  const o = readOverrides(d);
  const all = Object.assign(BULK_BASE(v, num), o.motion, o.recording, o.alerts, o.ai);
  const hw = hwValue(d, null);
  if (hw !== undefined) all.hwaccel = hw;
  const body = {};
  for (const k of touched) {
    const el = d.querySelector('[data-k="' + k + '"]');
    if (el && el.value === MIXED) continue;      // touched, then put back to Mixed
    for (const bk of (BULK_KEYS[k] || [k])) if (bk in all) body[bk] = all[bk];
  }
  return body;
}

export async function openCamerasBulk(ids) {
  if (!state.isAdmin) { msgDlg(t('cameras.bulk_admin_needed', 'Editing several cameras at once needs an admin sign-in')); return; }
  OP = false;
  const cams = ids.map(camFromId).filter(Boolean);
  if (cams.length < 1) return;
  const seq = ++openSeq;
  if (!(await leave())) return;
  try { D = await api('/api/settings'); } catch (e) { D = null; }
  if (seq !== openSeq) return;
  renderMulti(cams);
}

function renderMulti(cams) {
  const dr = ensureDrawer();
  const opener = cur ? cur.opener : document.activeElement;
  if (cur) { try { cur.cleanup(); } catch (e) { /* nothing */ } }
  const n = cams.length;
  const root = document.createElement('div');
  root.className = 'cs-root';
  const secs = sectionsOf(cams[0], false, true);
  const keys = SECTIONS.filter(([k]) => secs[k]);
  root.innerHTML = '<div class="cs-head"><div class="cs-title"><h2>' + t('cameras.edit_n', '{n, plural, one {Edit # camera} other {Edit # cameras}}', { n }) + '</h2></div><span class="cs-state" data-state aria-live="polite"></span>' +
    '<button type="button" class="cs-x" data-x title="' + t('cameras.close_esc', 'Close (Esc)') + '" aria-label="' + t('cameras.close', 'Close') + '"><svg class="ic"><use href="#i-x"/></svg></button></div>' +
    '<div class="cs-idx" role="navigation" aria-label="' + t('cameras.sections', 'Sections') + '">' + keys.map(([k, label]) => '<button type="button" data-jump="' + k + '">' + label + '</button>').join('') + '</div>' +
    '<div class="cs-body" data-body><div class="cs-bulkhint"><b>' + cams.map(c => esc(c.name)).join(', ') + '</b><div class="hint">' + t('cameras.bulk_hint', 'A field that differs between these cameras says Mixed and is left alone. Change a field and it is set on all of them; nothing else is touched. Name, groups, stream, sign-in, zones and sounds are per camera, so they are edited one at a time.') + '</div></div>' +
    sectionsHtml(cams[0], false, true) + '<div class="cs-bulkres" data-res hidden></div></div>' +
    '<div class="cs-foot"><div class="asys-err" data-err role="alert"></div><div class="cs-footrow"><button class="primary" data-save disabled>' + t('cameras.save_to_n', '{n, plural, one {Save to # camera} other {Save to # cameras}}', { n }) + '</button><button class="btn" data-cancel>' + t('cameras.close', 'Close') + '</button></div></div>';
  dr.replaceChildren(root);
  idxFade(root);
  const d = root, body = d.querySelector('[data-body]');
  const st = { key: 'multi', id: null, isNew: false, multi: true, root, c: { name: t('cameras.n_cameras', '{n, plural, one {# camera} other {# cameras}}', { n }) }, opener, touched: false, base: '' };
  const cleanups = [];
  st.cleanup = () => { cleanups.forEach(f => { try { f(); } catch (e) { /* nothing */ } }); clearInterval(markTimer); };
  cur = st;
  document.body.classList.add('cs-open');
  wireTimeRanges(d);

  // Which fields differ across the cameras?
  const vals = cams.map(fieldValues);
  const mixed = new Set();
  Object.keys(vals[0]).forEach(k => { if (vals.some(m => m[k] !== vals[0][k])) mixed.add(k); });
  mixed.forEach(k => {
    const el = d.querySelector('[data-k="' + k + '"]');
    if (!el) return;
    el.classList.add('mixed');
    if (el.tagName === 'SELECT') {
      const o = document.createElement('option');
      o.value = MIXED; o.textContent = t('cameras.mixed', 'Mixed'); el.insertBefore(o, el.firstChild); el.value = MIXED;
    } else if (el.closest('[data-trf]')) {
      const box = el.closest('[data-trf]');
      el.value = '';
      box.querySelector('[data-tron]').checked = false;
      box.querySelector('[data-trpick]').hidden = true; box.querySelector('[data-trraw]').hidden = true;
      box.dataset.mixed = '1';
      const note = box.querySelector('[data-trnote]');
      note.textContent = t('cameras.mixed_tick', 'Mixed: tick to set the same window on all') + ' ';
      const none = document.createElement('button');
      none.type = 'button'; none.className = 'cs-reset'; none.textContent = t('cameras.remove_all', 'Remove it on all');
      none.onclick = () => { box.dataset.none = '1'; note.textContent = t('cameras.will_remove_all', 'The window will be removed on all'); touched.add(box.dataset.trf); paint(); };
      box.dataset.noteMixed = note.textContent;
      note.after(none); box.__none = none;
    } else {
      el.value = ''; el.placeholder = t('cameras.mixed','Mixed');
      const r = d.querySelector('[data-reset="' + k + '"]'); if (r) { r.hidden = false; r.title = t('cameras.use_default','Use the default on all'); }
    }
  });
  wireMotionLevel(d);
  // Mixed selects: a stored choice replaces the Mixed option on change; an override select with Default keeps both.
  const touched = new Set();
  const keyOf = (t) => (t.dataset && t.dataset.k) || (t.closest && t.closest('[data-trf]') && t.closest('[data-trf]').dataset.trf) || '';
  const stEl = d.querySelector('[data-state]'), saveBtn = d.querySelector('[data-save]'), err = d.querySelector('[data-err]'), res = d.querySelector('[data-res]');
  const paint = () => {
    saveBtn.disabled = touched.size === 0;
    stEl.className = 'cs-state' + (touched.size ? ' dirty' : '');
    stEl.textContent = touched.size ? t('cameras.n_fields_to_change', '{n, plural, one {# field} other {# fields}} to change', { n: touched.size }) : '';
    d.querySelectorAll('.cs-sec').forEach(sec => {
      const c = [...sec.querySelectorAll('[data-k]')].filter(el => touched.has(el.dataset.k)).length;
      const b = sec.querySelector('[data-chg]'); b.hidden = !c; b.textContent = t('cameras.n_to_change', '{n} to change', { n: c });
      const sm = sec.querySelector('[data-sum]'); if (sm) sm.textContent = '';
    });
  };
  const mark = (e) => {
    const k = keyOf(e.target);
    const tb = e.target.closest && e.target.closest('[data-trf]');
    if (tb && tb.dataset.mixed) {
      // Mixed windows: ticking "Only between" then unticking goes back to Mixed (nothing is sent),
      // unless "Remove it on all" was chosen on purpose.
      const on = tb.querySelector('[data-tron]');
      if (on.checked) delete tb.dataset.none;
      else if (!tb.dataset.none) { touched.delete(k); tb.querySelector('[data-trnote]').textContent = tb.dataset.noteMixed; paint(); return; }
    }
    if (k && k !== 'newgroup') touched.add(k);
    paint();
  };
  d.addEventListener('input', mark); d.addEventListener('change', mark);
  d.addEventListener('click', (e) => {
    const r = e.target.closest('[data-reset]');
    if (!r) return;
    const inp = d.querySelector('[data-k="' + r.dataset.reset + '"]'); inp.value = ''; inp.placeholder = t('cameras.default', 'Default'); r.hidden = true;
    touched.add(r.dataset.reset); paint();
  });
  d.querySelectorAll('details.cs-more').forEach(det => { det.open = true; });
  st.dirty = () => touched.size > 0;
  paint();
  const idxBtns = [...d.querySelectorAll('[data-jump]')];
  idxBtns.forEach(b => { b.onclick = () => { const sec = d.querySelector('.cs-sec[data-p="' + b.dataset.jump + '"]'); body.scrollTo({ top: sec.offsetTop, behavior: reduced() ? 'auto' : 'smooth' }); }; });

  const doSave = async () => {
    err.textContent = ''; res.hidden = true;
    d.querySelectorAll('.cs-ferr').forEach(x => x.remove());
    let bad = null;
    d.querySelectorAll('[data-trf]').forEach(box => {
      const raw = box.querySelector('[data-trraw] input');
      if (touched.has(box.dataset.trf) && raw.value.trim() && !trParse(raw.value)) bad = bad || fieldErr(raw, t('cameras.time_format','Write it like 07:00-21:00 (hours 00-23).'));
    });
    if (bad) return false;
    const patch = bulkBody(d, touched);
    if (!Object.keys(patch).length) { paint(); return true; }
    saveBtn.disabled = true;
    const fails = [];
    let done = 0;
    // (Pictures turned on ask for the password: once for all of them, or for each with two-step codes.)
    let proof = null;
    for (const c of cams) {
      stEl.className = 'cs-state'; stEl.textContent = t('cameras.saving_n_of', 'Saving {i} of {n}...', { i: done + 1, n });
      // A card chosen for this camera stays when the way (VAAPI, QSV) is set for all of them.
      const own = hwParse(c.hwaccel).node;
      // (A card is kept only for the same kind of way: a render node for VAAPI and Quick Sync, an adapter for Direct3D 11.)
      const body = own && /^(vaapi|qsv|d3d11va)$/.test(patch.hwaccel || '') && hwFits(own, patch.hwaccel) ? Object.assign({}, patch, { hwaccel: patch.hwaccel + ':' + own }) : patch;
      try { await api('/api/cameras/' + c.id, { method: 'PUT', json: Object.assign({}, body, proof), onProof: (p) => { proof = batchProof(p); } }); }
      catch (e) { fails.push([c.name, errText(e)]); }
      done++;
    }
    await refreshCameras();
    res.hidden = false;
    res.innerHTML = '<div class="' + (fails.length ? 'bad' : 'ok') + '"><b>' + t('cameras.n_of_saved', '{ok} of {n} saved.', { ok: n - fails.length, n }) + '</b></div>' +
      fails.map(f => '<div class="cs-bulkfail"><b>' + esc(f[0]) + '</b>: ' + esc(f[1]) + '</div>').join('');
    res.scrollIntoView({ block: 'nearest' });
    if (!fails.length) { touched.clear(); stEl.className = 'cs-state saved'; stEl.textContent = t('cameras.saved', 'Saved'); toast(t('cameras.saved_n_cameras', 'Saved {n} cameras', { n }), { kind: 'ok' }); renderMulti(cams.map(c => camFromId(c.id) || c)); return true; }
    stEl.className = 'cs-state dirty'; stEl.textContent = t('cameras.n_failed', '{n} failed', { n: fails.length });
    saveBtn.disabled = false;
    return false;
  };
  st.save = doSave;
  saveBtn.onclick = doSave;
  d.querySelector('[data-x]').onclick = () => closePanel();
  d.querySelector('[data-cancel]').onclick = () => closePanel();
  d.addEventListener('keydown', (e) => { if (e.key === 'Enter' && (e.ctrlKey || e.metaKey) && !saveBtn.disabled) { e.preventDefault(); doSave(); } });
  markTile();
  const first = !dr.classList.contains('open');
  if (first) {
    dr.classList.remove('open'); void dr.offsetWidth;
    const hd = document.querySelector('header');
    document.documentElement.style.setProperty('--hdr-h', (hd ? hd.offsetHeight : 0) + 'px');
    requestAnimationFrame(() => dr.classList.add('open'));
    overlaysChanged();
    setTimeout(() => dr.focus({ preventScroll: true }), 30);
  }
}

function confirmRemove(id, after) {
  const c = camFromId(id);
  if (!c) return;
  const d = openDlg(t('cameras.remove_camera_title', 'Remove camera'), '<div>' + t('cameras.remove_camera_q', 'Remove <b>{name}</b>? Its recordings stay on disk until they age out.', { name: esc(c.name) }) + '</div>' +
    '<div class="asys-err" data-err></div><div class="row"><button class="primary danger" data-yes>' + t('cameras.remove', 'Remove') + '</button><button class="btn" data-no>' + t('cameras.cancel', 'Cancel') + '</button></div>', true);
  d.querySelector('[data-no]').onclick = () => d.__close();
  d.querySelector('[data-yes]').onclick = async () => {
    try { await api('/api/cameras/' + id, { method: 'DELETE' }); d.__close(); if (after) after(); toast(t('cameras.removed','Removed {name}', { name: c.name })); await refreshCameras(); }
    catch (e) { d.querySelector('[data-err]').textContent = e.body || e.message; }
  };
}

export async function setCameraEnabled(id, on) {
  try { await api('/api/cameras/' + id + '/enable', { json: { enabled: on } }); await refreshCameras(); }
  catch (e) { msgDlg(e.message); }
}

// ---------- switch a camera off (no recording, detection or alerts) ----------
// The same switch as MQTT's <prefix>/<camera>/enabled; live view keeps working (a recording camera's stream restarts once).
export async function setCameraSwitch(c, on) {
  try {
    await api('/api/cameras/' + c.id + '/switch', { json: { on } });
    await refreshCameras();
    toast(on ? t('cameras.switched_on_toast', '{name} is on again: recording, detection and alerts as set.', { name: lbl(c) }) : t('cameras.switched_off_toast', '{name} is switched off: no recording, detection or alerts.', { name: lbl(c) }));
  } catch (e) { msgDlg(e.message); }
}
export function switchOffDlg(c) {
  const d = openDlg(t('cameras.switch_off_title', 'Switch camera off'), '<div class="hint">' + t('cameras.switch_off_msg', '<b>{name}</b>: no recording, motion or AI detection, and no alerts until it is switched on again. Live view keeps working (after a short restart of the stream).', { name: esc(lbl(c)) }) + '</div>' +
    '<div class="row"><button class="primary" data-yes>' + t('cameras.switch_off', 'Switch off') + '</button><button class="btn" data-no>' + t('cameras.cancel', 'Cancel') + '</button></div>', true);
  d.querySelector('[data-no]').onclick = () => d.__close();
  d.querySelector('[data-yes]').onclick = () => { d.__close(); setCameraSwitch(c, false); };
}

// ---------- pause a camera's notifications for a while ----------
// Motion, recording and events carry on; only the notifications stop.
const lbl = (c) => c.short_name || c.name;
export function pausedText(c) {
  if (!c.alerts_paused) return '';
  if (!c.alerts_paused_until) return t('cameras.until_resumed', 'until resumed');
  const end = new Date(c.alerts_paused_until * 1000);
  const mins = Math.max(1, Math.round((end - Date.now()) / 60000));
  return t('cameras.until_time_left', 'until {time} ({left} left)', { time: end.toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' }), left: mins >= 60 ? t('cameras.h_min', '{h} h {m} min', { h: Math.floor(mins / 60), m: mins % 60 }) : t('cameras.n_min', '{n} min', { n: mins }) });
}
async function setPause(c, minutes) {
  try {
    await api('/api/cameras/' + c.id + '/pause', { json: { minutes } });
    await refreshCameras();
    const cur = camFromId(c.id) || c;
    toast(minutes === 0 ? t('cameras.notif_on','Notifications on again for {name}', { name: lbl(cur) }) : t('cameras.notif_paused','Notifications paused for {name} {time}. It still records.', { name: lbl(cur), time: pausedText(cur) }));
  } catch (e) { msgDlg(e.message); }
}
export function resumeAlerts(c) { return setPause(c, 0); }
export function pauseAlertsFor(c, minutes) { return setPause(c, minutes); }
export function pauseAlertsDlg(c) {
  // (Operators pause for a day at most.)
  const opts = [[30, t('cameras.opt_30_min','30 min')], [60, t('cameras.opt_1_hour','1 hour')], [120, t('cameras.opt_2_hours','2 hours')], [240, t('cameras.opt_4_hours','4 hours')], [480, t('cameras.opt_8_hours','8 hours')], state.isAdmin ? [null, t('cameras.opt_until_resume','Until I resume')] : [1440, t('cameras.opt_1_day','1 day')]];
  const d = openDlg(t('cameras.pause_notifications', 'Pause notifications'), '<div class="hint">' + t('cameras.pause_msg', '<b>{name}</b>: no notifications for a while. It is still recording, detecting motion and listing events (and MQTT still reports them).', { name: esc(lbl(c)) }) + '</div>' +
    (c.alerts_paused ? '<div class="hint">' + t('cameras.notifications_paused_when', 'Notifications paused {when}.', { when: esc(pausedText(c)) }) + '</div>' : '') +
    '<div class="pausebtns">' + opts.map((o, i) => '<button class="btn" data-i="' + i + '">' + o[1] + '</button>').join('') + '</div>' +
    (c.alerts_paused ? '<div class="pausebtns"><button class="btn primary" data-resume>' + t('cameras.resume_notifications', 'Resume notifications now') + '</button></div>' : ''), true);
  d.querySelectorAll('[data-i]').forEach(b => { b.onclick = () => { d.__close(); setPause(c, opts[+b.dataset.i][0]); }; });
  const r = d.querySelector('[data-resume]');
  if (r) r.onclick = () => { d.__close(); setPause(c, 0); };
}

// Create a camera from a ready config (Discovery uses this); refreshes the list.
export async function addCameraConfig(body) {
  if (!state.isAdmin) throw new Error(t('cameras.view_only_account', 'view-only account'));
  const r = await api('/api/cameras', { json: body });
  await refreshCameras();
  return r;
}

// The camera list inside Settings > Cameras. Re-renders itself while it is on screen.
// This server's own cameras (other servers' are edited there).
const own = () => state.cams.filter(c => !c.remote);

export function mountCameraList(host) {
  ensureCss();
  const picked = new Set();   // ids ticked for bulk editing
  // Paired computers (capture helpers) under the camera list.
  async function drawHelpers() {
    let box = host.querySelector('[data-helpers]');
    if (!box) { box = document.createElement('div'); box.dataset.helpers = '1'; host.appendChild(box); }
    let list = [];
    try { list = (await api('/api/helpers')).helpers || []; } catch (e) { return; }
    box.innerHTML = helpersListHtml(list);
    box.querySelectorAll('[data-hren]').forEach(b => {
      b.onclick = () => {
        const h = list.find(x => x.id === b.dataset.hren);
        const dd = openDlg(t('cameras.rename_computer', 'Rename computer'), '<label>' + t('cameras.name', 'Name') + ' <input data-n value="' + esc(h.name) + '"></label><div class="asys-err" data-err></div><div class="row"><button class="primary" data-ok>' + t('cameras.save', 'Save') + '</button><button class="btn" data-no>' + t('cameras.cancel', 'Cancel') + '</button></div>', true);
        dd.querySelector('[data-no]').onclick = () => dd.__close();
        dd.querySelector('[data-ok]').onclick = async () => {
          try { await api('/api/helpers/' + encodeURIComponent(h.id), { method: 'PUT', json: { name: dd.querySelector('[data-n]').value } }); dd.__close(); drawHelpers(); }
          catch (e) { dd.querySelector('[data-err]').textContent = e.body || e.message; }
        };
      };
    });
    box.querySelectorAll('[data-hdel]').forEach(b => {
      b.onclick = () => {
        const h = list.find(x => x.id === b.dataset.hdel);
        const dd = openDlg(t('cameras.remove_computer', 'Remove computer'), '<div>' + t('cameras.remove_computer_q', 'Remove <b>{name}</b>? It stops sending at once and has to be added again to come back. Cameras that used it stop receiving.', { name: esc(h.name) }) + '</div><div class="asys-err" data-err></div><div class="row"><button class="primary danger" data-ok>' + t('cameras.remove', 'Remove') + '</button><button class="btn" data-no>' + t('cameras.cancel', 'Cancel') + '</button></div>', true);
        dd.querySelector('[data-no]').onclick = () => dd.__close();
        dd.querySelector('[data-ok]').onclick = async () => {
          try { await api('/api/helpers/' + encodeURIComponent(h.id), { method: 'DELETE' }); dd.__close(); toast(t('cameras.computer_removed', '{name} removed', { name: h.name })); drawHelpers(); }
          catch (e) { dd.querySelector('[data-err]').textContent = e.body || e.message; }
        };
      };
    });
  }
  // What the camera is, in plain words: "RTSP \u00b7 host" (the full address is in its panel).
  function srcLabel(c) {
    const m = /^([a-z0-9+.-]+):\/\/(.*)$/i.exec(c.url || '');
    if (!m) return '';
    // The host only. A password may hold an unencoded '@', '/' or ':', so cut at the LAST '@' before
    // any query (a query may itself hold '@'), then take the host up to its port or path.
    const pre = m[2].split(/[?#]/)[0];
    const rest = pre.slice(pre.lastIndexOf('@') + 1);
    m[2] = rest.startsWith('[') ? rest.slice(0, rest.indexOf(']') + 1) : rest.split(/[:\/]/)[0];
    const s = m[1].toLowerCase();
    const kinds = { rtsp: 'RTSP', rtsps: 'RTSP', http: t('cameras.kind_web', 'Web stream'), https: t('cameras.kind_web', 'Web stream'), rtmp: 'RTMP', lavfi: t('cameras.kind_test', 'Test picture'), device: t('cameras.kind_attached', 'Attached camera'), screen: t('cameras.src_screen', 'Screen'), helper: t('cameras.kind_other_computer', 'Other computer') };
    const k = kinds[s] || m[1].toUpperCase();
    return m[2] && !['lavfi', 'device', 'screen'].includes(s) ? k + ' \u00b7 ' + m[2] : k;
  }
  function draw() {
    const n = own().length;
    const touch = !!(window.matchMedia && window.matchMedia('(pointer: coarse)').matches);
    host.innerHTML =
      '<div class="cs-listbar"><span class="hint">' + (touch ? t('cameras.list_hint_touch', "{n, plural, one {# camera} other {# cameras}}. Tap a camera's gear for its settings.", { n }) : t('cameras.list_hint_mouse', '{n, plural, one {# camera} other {# cameras}}. Right-click a camera (or its gear) in the live view for the same settings.', { n })) + '</span>' +
      '<a class="btn" href="#settings/cameras/find">' + t('cameras.find_cameras', 'Find cameras') + '</a><button class="btn primary" data-add>' + t('cameras.add_by_address', 'Add by address') + '</button></div>' +
      (n > 1 ? '<label class="cs-all asys-chk"><input type="checkbox" data-all aria-label="' + t('cameras.select_all_cameras', 'Select all cameras') + '"> ' + t('cameras.select_all', 'Select all') + '</label>' : '') +
      '<div class="cs-list">' + state.cams.filter(c => !c.remote).map(c => {
        const off = c.enabled === false;
        const st = off ? '<span class="badge">' + t('cameras.off_lc', 'off') + '</span>' : c.online ? '<span class="badge on dot">' + t('cameras.online_lc', 'online') + '</span>' : c.sleeping ? '<span class="badge info dot" title="' + t('cameras.asleep_tip', 'A battery camera asleep to save power. It wakes for motion or when you open it.') + '">' + t('cameras.asleep_lc', 'asleep') + '</span>' : '<span class="badge off dot">' + t('cameras.offline_lc', 'offline') + '</span>';
        return '<div class="cs-item"><label class="cs-pick" title="' + t('cameras.select_edit', 'Select for editing several cameras') + '"><input type="checkbox" data-pick="' + c.id + '"' + (picked.has(c.id) ? ' checked' : '') + ' aria-label="' + esc(t('cameras.select_name', 'Select {name}', { name: c.name })) + '"></label>' +
          '<div class="cs-name"><b title="' + esc(c.name) + '">' + esc(c.name) + '</b>' + '' +
          '<div class="cs-url">' + esc(srcLabel(c) + ((c.groups || []).length ? ' \u00b7 ' + c.groups.join(', ') : '')) + '</div>' +
          (c.switched_off ? '<div class="cs-np"><span class="badge paused" title="' + esc(t('cameras.switched_off_tip', 'Switched off (here or from Home Assistant): no recording, detection or alerts. Live view keeps working.')) + '">' + ic('camoff') + ' ' + t('cameras.switched_off_badge', 'Switched off \u00b7 not recording') + '</span>' + (can('switch_cameras') ? ' <button class="btn link" data-swon="' + c.id + '">' + t('cameras.switch_on', 'Switch on') + '</button>' : '') + '</div>' : '') +
          (c.alerts_paused ? '<div class="cs-np"><span class="badge paused" title="' + esc(t('cameras.notifications_paused', 'Notifications paused {msg}. It is still recording.', { msg: pausedText(c) })) + '">' + ic('belloff') + ' ' + t('cameras.paused_still_recording', 'Notifications paused \u00b7 still recording') + '</span></div>' : '') + '</div>' + st +
          '<span class="cs-acts"><button class="btn" data-set="' + c.id + '">' + t('cameras.settings', 'Settings') + '</button>' +
          '<label class="sw" title="' + t('cameras.off_stops_tip', 'Off stops live view and recording; old footage is kept') + '"><input type="checkbox" role="switch" data-en="' + c.id + '"' + (off ? '' : ' checked') + ' aria-label="' + esc(t('cameras.name_on', '{name} on', { name: c.name })) + '"><span class="sw-track" aria-hidden="true"></span><span class="sw-text">' + (off ? t('cameras.off', 'Off') : t('cameras.on', 'On')) + '</span></label></span></div>';
      }).join('') + '</div><div class="cs-bulkbar" data-bulk hidden></div>' +
      '<div class="cs-aside"><button class="btn link" data-addpc title="' + t('cameras.record_another', "Record another computer's screen with AmberSight") + '">' + t('cameras.capture_from_another', 'Capture from another computer') + '</button></div>';
    host.querySelector('[data-add]').onclick = () => openCameraDialog(null);
    host.querySelector('[data-addpc]').onclick = () => pairDialog(() => drawHelpers());
    const ids = own().map(c => c.id);
    for (const id of [...picked]) if (!ids.includes(id)) picked.delete(id);
    const all = host.querySelector('[data-all]');
    const bar = host.querySelector('[data-bulk]');
    const paintBar = () => {
      const k = picked.size;
      if (all) { all.checked = k > 0 && k === ids.length; all.indeterminate = k > 0 && k < ids.length; }
      bar.hidden = !k;
      bar.innerHTML = k ? '<b>' + t('cameras.n_selected', '{n} selected', { n: k }) + '</b><span class="cs-sp"></span><button class="primary" data-bedit>' + t('cameras.edit_n', '{n, plural, one {Edit # camera} other {Edit # cameras}}', { n: k }) + '</button>' +
        '<button class="btn" data-ben="1">' + t('cameras.enable', 'Enable') + '</button><button class="btn" data-ben="0">' + t('cameras.disable', 'Disable') + '</button><button class="btn" data-bclr>' + t('cameras.clear', 'Clear') + '</button><span class="cs-bres" data-bres></span>' : '';
      if (!k) return;
      bar.querySelector('[data-bedit]').onclick = () => openCamerasBulk([...picked]);
      bar.querySelector('[data-bclr]').onclick = () => { picked.clear(); host.querySelectorAll('[data-pick]').forEach(x => { x.checked = false; }); paintBar(); };
      bar.querySelectorAll('[data-ben]').forEach(b => { b.onclick = async () => {
        const on = b.dataset.ben === '1', res = bar.querySelector('[data-bres]');
        bar.querySelectorAll('button').forEach(x => { x.disabled = true; });
        const fails = [];
        let i = 0;
        for (const id of [...picked]) {
          res.textContent = on ? t('cameras.enabling', 'Enabling {i} of {total}...', { i: ++i, total: picked.size }) : t('cameras.disabling', 'Disabling {i} of {total}...', { i: ++i, total: picked.size });
          try { await api('/api/cameras/' + id + '/enable', { json: { enabled: on } }); } catch (e) { const c = camFromId(id); fails.push((c ? c.name : id) + ': ' + errText(e)); }
        }
        await refreshCameras();
        toast(fails.length ? t('cameras.some_failed', 'Some cameras failed: {list}', { list: fails.join('; ') }) : on ? t('cameras.enabled_n', 'Enabled {i, plural, one {# camera} other {# cameras}}', { i }) : t('cameras.disabled_n', 'Disabled {i, plural, one {# camera} other {# cameras}}', { i }), { kind: fails.length ? undefined : 'ok' });
        bar.querySelectorAll('button').forEach(x => { x.disabled = false; });
        const r2 = bar.querySelector('[data-bres]'); if (r2) r2.textContent = fails.join('; ');
      }; });
    };
    host.querySelectorAll('[data-pick]').forEach(x => { x.onchange = () => { if (x.checked) picked.add(+x.dataset.pick); else picked.delete(+x.dataset.pick); paintBar(); }; });
    if (all) all.onchange = () => { ids.forEach(id => { if (all.checked) picked.add(id); else picked.delete(id); }); host.querySelectorAll('[data-pick]').forEach(x => { x.checked = all.checked; }); paintBar(); };
    paintBar();
    drawHelpers();
    host.querySelectorAll('[data-set]').forEach(b => { b.onclick = () => openCameraDialog(+b.dataset.set); });
    host.querySelectorAll('[data-swon]').forEach(b => { b.onclick = () => { const c = camFromId(+b.dataset.swon); if (c) setCameraSwitch(c, true); }; });
    host.querySelectorAll('[data-en]').forEach(b => { b.onchange = async () => { const c = camFromId(+b.dataset.en); if (c) { await setCameraEnabled(c.id, b.checked); const c2 = camFromId(c.id); if (c2) b.checked = c2.enabled !== false; } }; });
  }
  // Only redraw when the list itself changed (status polls every few seconds).
  let sig = JSON.stringify(state.cams.map(c => [c.id, c.name, c.groups, c.url, c.enabled, c.online]));
  draw();
  const onCams = () => {
    if (!host.isConnected) { bus.off('cameras', onCams); return; }
    const s = JSON.stringify(state.cams.map(c => [c.id, c.name, c.groups, c.url, c.enabled, c.online]));
    if (s !== sig) { sig = s; draw(); }
  };
  bus.on('cameras', onCams);
}

export function initCameras() { /* nothing to wire up front: everything opens on demand */ }
