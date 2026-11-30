// alertfx.js - sound and camera pop-ups for alerts, driven by the alert stream (GET /api/alerts/ws).
// Only an alert the server really sent plays anything, so snoozes, windows and the "one alert per
// visit" rule apply. Each device chooses: "Alert sounds" and "Pop up cameras on alerts" (account
// menu), default off. A camera chooses how it sounds (alert_sound) and whether it pops up (alert_popup).

import { t, currentLang } from './i18n.js';
import { objName } from './core.js';
import { startLive, startJpeg } from './player.js';

const SOUND_KEY = 'ambs.alertSound', POPUP_KEY = 'ambs.alertPopupCams', LAST_KEY = 'ambs.alertLastId';
const flag = (k) => { try { return localStorage.getItem(k) === '1'; } catch (e) { return false; } };
const setFlag = (k, on) => { try { localStorage.setItem(k, on ? '1' : '0'); } catch (e) { /* not remembered */ } };
export const alertSoundOn = () => flag(SOUND_KEY);
export const popupCamsOn = () => flag(POPUP_KEY);
export function setAlertSound(on) { setFlag(SOUND_KEY, on); if (on) unlockAudio(); sync(); }
export function setPopupCams(on) { setFlag(POPUP_KEY, on); sync(); }

// What the page gives: who is signed in, the camera list, this view's own switches.
let opt = { signedIn: () => false, cams: () => [], popup: popupCamsOn, sound: alertSoundOn };
export function initAlertFx(o) { opt = Object.assign(opt, o); sync(); }
export function alertFxRefresh() { sync(); }

// ---- sound ----
let ac = null;
function unlockAudio() {
  try {
    if (!ac) { const C = window.AudioContext || window.webkitAudioContext; if (!C) return; ac = new C(); }
    if (ac.state === 'suspended') ac.resume();
    if ('speechSynthesis' in window) { const u = new SpeechSynthesisUtterance(''); u.volume = 0; speechSynthesis.speak(u); }
  } catch (e) { /* no audio */ }
}
// (Browsers play sound only after a click or key press on the page.)
for (const ev of ['pointerdown', 'keydown']) window.addEventListener(ev, () => { if (opt.sound() && !(ac && ac.state === 'running')) unlockAudio(); }, { capture: true, passive: true });

function chime() {
  if (!ac) return false;
  try {
    if (ac.state === 'suspended') ac.resume();
    const now = ac.currentTime;
    [[880, 0], [1175, 0.16]].forEach(([f, d]) => {
      const o = ac.createOscillator(), g = ac.createGain();
      o.type = 'sine'; o.frequency.value = f;
      g.gain.setValueAtTime(0.0001, now + d);
      g.gain.exponentialRampToValueAtTime(0.25, now + d + 0.02);
      g.gain.exponentialRampToValueAtTime(0.0001, now + d + 0.45);
      o.connect(g); g.connect(ac.destination);
      o.start(now + d); o.stop(now + d + 0.5);
    });
    return true;
  } catch (e) { return false; }
}
function speak(text) {
  if (!('speechSynthesis' in window) || !text) return;
  try {
    const u = new SpeechSynthesisUtterance(text);
    const lang = (currentLang() || 'en').toLowerCase();
    const vs = speechSynthesis.getVoices();
    const v = vs.find(x => x.lang && x.lang.toLowerCase().replace('_', '-') === lang) || vs.find(x => x.lang && x.lang.toLowerCase().startsWith(lang.split('-')[0]));
    if (v) { u.voice = v; u.lang = v.lang; } else u.lang = lang;
    setTimeout(() => { try { speechSynthesis.speak(u); } catch (e) { /* ignore */ } }, 700);
  } catch (e) { /* no speech */ }
}
function playFor(cam, m) {
  const mode = cam.alert_sound;
  if (!opt.sound() || (mode !== 'chime' && mode !== 'voice')) return;
  chime();
  if (mode === 'voice') {
    const obj = (Array.isArray(m.labels) && m.labels[0]) || '';
    speak((cam.short_name || cam.name) + ', ' + (obj ? objName(obj) : t('alertfx.motion', 'motion')));
  }
}

// ---- pop-ups: small live views in a corner; at most two, the newest replaces the oldest ----
// A pop-up stays while its camera still sees motion (the camera list, refreshed every few seconds,
// says so) and closes 30 s after the motion stops; at least 15 s, at most 10 minutes.
const MAX_POPUPS = 2, STILL_MS = 30000, MIN_MS = 15000, MAX_MS = 10 * 60 * 1000;
const pops = [];   // { el, id, cam, player, opened, moved }
let tick = 0;
function watchPops() {
  if (tick || !pops.length) return;
  tick = setInterval(() => {
    const now = Date.now(), cams = opt.cams() || [];
    for (const p of [...pops]) {
      const c = cams.find(x => x.id === p.id);
      // (A hidden tab stops refreshing the camera list: its motion flag is old, so it counts as still.)
      if (c && c.motion && !document.hidden) p.moved = now;
      if (now - p.opened > MAX_MS || (now - p.opened > MIN_MS && now - p.moved > STILL_MS)) closePop(p);
    }
    if (!pops.length) { clearInterval(tick); tick = 0; }
  }, 3000);
}
let host = null;
function popHost() {
  if (host && host.isConnected) return host;
  host = document.createElement('div');
  host.className = 'alertpop-host';
  host.setAttribute('role', 'region');
  host.setAttribute('aria-label', t('alertfx.region', 'Camera alerts'));
  document.body.appendChild(host);
  return host;
}
function closePop(p, openIt) {
  const i = pops.indexOf(p);
  if (i >= 0) pops.splice(i, 1);
  if (p.player) { try { p.player.stop(); } catch (e) { /* gone */ } p.player = null; }
  p.el.remove();
  if (openIt) import('./live.js').then(l => l.openFullCam && l.openFullCam(p.cam.id)).catch(() => { /* display mode has no live page */ });
}
function showPop(cam) {
  const old = pops.find(p => p.id === cam.id);
  if (old) { old.opened = old.moved = Date.now(); return; }
  while (pops.length >= MAX_POPUPS) closePop(pops[0]);
  const el = document.createElement('div');
  el.className = 'alertpop';
  el.innerHTML = '<div class="alertpop-v"></div><div class="alertpop-b"><span class="alertpop-n"></span><button type="button" class="alertpop-x"></button></div>';
  el.querySelector('.alertpop-n').textContent = cam.short_name || cam.name;
  const x = el.querySelector('.alertpop-x');
  x.textContent = '×'; x.setAttribute('aria-label', t('alertfx.close', 'Close'));
  const p = { el, id: cam.id, cam, player: null, opened: Date.now(), moved: Date.now() };
  x.onclick = (e) => { e.stopPropagation(); closePop(p); };
  el.onclick = () => closePop(p, true);
  const frame = el.querySelector('.alertpop-v');
  const jpeg = () => { const img = document.createElement('img'); img.alt = cam.name; frame.appendChild(img); p.player = startJpeg(img, cam.id); };
  if (typeof MediaSource === 'undefined' && !window.ManagedMediaSource) jpeg();
  else {
    const v = document.createElement('video');
    v.muted = true; v.autoplay = true; v.playsInline = true; v.tabIndex = -1;
    frame.appendChild(v);
    p.player = startLive(v, cam.id, 'sub', () => { v.remove(); jpeg(); });
  }
  popHost().appendChild(el);   // (no focus() call: a pop-up never takes focus or pauses other video)
  pops.push(p);
  watchPops();
}

// ---- the stream: cookie session, backoff, resume after the last id ----
let sock = null, tries = 0, retry = 0, want = false, lastId = 0;
const seen = new Set();
const loadId = () => { try { return +sessionStorage.getItem(LAST_KEY) || 0; } catch (e) { return 0; } };
function keep(id) { lastId = id; try { sessionStorage.setItem(LAST_KEY, String(id)); } catch (e) { /* not kept */ } }

function sync() {
  const wanted = !!(opt.signedIn() && (opt.sound() || opt.popup()));
  if (wanted === want) return;
  want = wanted;
  if (want) { if (!lastId) lastId = loadId(); tries = 0; open(); return; }
  clearTimeout(retry); retry = 0;
  if (sock) { const s = sock; sock = null; try { s.close(); } catch (e) { /* closed */ } }
  while (pops.length) closePop(pops[0]);
}
function open() {
  if (!want || sock) return;
  const url = (location.protocol === 'https:' ? 'wss://' : 'ws://') + location.host + '/api/alerts/ws' + (lastId ? '?since=' + lastId : '');
  let s;
  try { s = new WebSocket(url); } catch (e) { later(0); return; }
  sock = s;
  let hear = Date.now(), dog = 0, replaying = 0;
  s.onopen = () => { dog = setInterval(() => { if (Date.now() - hear > 70000) { try { s.close(); } catch (e) { /* closed */ } } else { try { s.send('{"type":"ping"}'); } catch (e) { /* closed */ } } }, 25000); };
  s.onmessage = (ev) => {
    hear = Date.now();
    let m; try { m = JSON.parse(ev.data); } catch (e) { return; }
    if (m && m.type === 'hello') { tries = 0; replaying = +m.replayed || 0; }
    onMessage(m, replaying > 0 && m && m.type !== 'hello');
    if (m && m.type !== 'hello' && replaying > 0) replaying--;
  };
  s.onclose = (ev) => {
    clearInterval(dog);
    if (sock === s) sock = null;
    if (!want || sock) return;
    later(ev && ev.code === 4401 ? 60000 : 0);   // session ended: wait, a new sign-in starts it again
  };
  s.onerror = () => { /* the close follows */ };
}
function later(min) {
  clearTimeout(retry);
  const wait = Math.max(min, Math.min(60000, 1000 * Math.pow(2, tries++)) * (0.7 + Math.random() * 0.6));
  retry = setTimeout(() => { retry = 0; open(); }, wait);
}
function onMessage(m, replay) {
  if (!m || typeof m !== 'object') return;
  if (m.type === 'hello') { if (m.last_id && !lastId) keep(m.last_id); return; }
  if (typeof m.id !== 'number' || m.id <= lastId || seen.has(m.id)) return;
  keep(m.id);
  seen.add(m.id); if (seen.size > 300) seen.delete(seen.values().next().value);
  if (m.type !== 'event') return;
  // An alert sent again after a reconnect that is already old is not played.
  if (replay && Date.now() - (m.sent_ms || m.at_ms || Date.now()) > 20000) return;
  const cams = opt.cams() || [];
  // (By id; by name only among this server's cameras, never a linked server's.)
  const cam = cams.find(c => c.id === m.camera_id) || cams.find(c => !c.remote && c.name === m.camera);
  if (!cam) return;
  playFor(cam, m);
  if (opt.popup() && cam.alert_popup === true) showPop(cam);
}
