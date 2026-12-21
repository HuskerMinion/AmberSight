// player.js - the live players, shared by Live (live.js), the timeline, the speaker and display
// mode (display.js): fragmented MP4 over a WebSocket into Media Source Extensions (startLive),
// and the light player, JPEG pictures over a WebSocket (startJpeg). Both reconnect by themselves
// and free everything they made (sockets, object URLs, listeners) when stopped, so a page can
// run them for weeks. Imports only small modules, so a page of its own can use it.

import { api, sleep, playVideo } from './core.js';
import { camStep, camErr, camCount, mark } from './diag.js';
import { lowDelayInit, hasCompositionOffsets, videoTimescale, Dejitter } from './lowdelay.js';

// Timing for 'page load -> first live frame' (read by tests via window.__ambs).
window.__ambs = window.__ambs || {};
export function markFirstFrame() {
  mark('firstFrame');
  if (window.__ambs.firstFrameMs === undefined) window.__ambs.firstFrameMs = Math.round(performance.now());
}

// ---------- MSE player: fragmented MP4 over Media Source Extensions ----------
const MSEClass = window.ManagedMediaSource || window.MediaSource;
// Streams (camera + quality) found to have B-frames: their init segment is used
// as sent (see lowdelay.js).
const reorders = new Set();
// Streams (camera + quality) whose sound the browser could not decode: they are
// played without it from then on, so a fault in a camera's audio never costs the picture.
// It clears when the page is reloaded (nothing is stored), so a camera that was fixed gets its sound back.
const badAudio = new Set();
// Does the browser know this camera's sound cannot be played? (The speaker button says so.)
export function noSound(camId) { for (const k of badAudio) if (k.startsWith(camId + '/')) return true; return false; }

// The stream key ('main' or 'sub') startLive plays for quality q. A camera without a
// separate sub stream serves its main stream for 'sub' (and the other way round).
// Main plays the sub stream instead when this browser cannot play the main stream's
// video (H.265 in Firefox and in Chrome on most Linux machines). Sub never swaps up
// to main, so a grid of tiles does not pull the big stream.
// Can this browser play the video of stream `x` (an entry of /api/live/:id/info)?
export function playableStream(x) {
  return !!(x && MSEClass && MSEClass.isTypeSupported(x.video_mime || x.mime));
}

export function liveStream(info, q) {
  const playable = playableStream;
  const wq = info && info[q] ? q : (q === 'sub' ? 'main' : 'sub');
  if (wq === 'main' && info && info.main && !playable(info.main) && playable(info.sub)) return 'sub';
  return wq;
}

// Plays /api/live/:id/ws?q=main|sub (a WebSocket carrying fragmented MP4) into <video>.
// A WebSocket, not a streaming fetch: browsers allow only six HTTP connections per
// server, and a grid of streams would take them all and stall every other request.
// onFallback(why) is called when MSE playback is impossible on the first attempt:
// why 'unplayable' (this browser cannot play the stream: trying again cannot help) or
// 'unavailable' (the stream did not start: camera not ready, connection dropped). Authentication is the session cookie, which the
// WebSocket handshake carries.
export function startLive(video, camId, q, onFallback) {
  const st = { stopped: false, ctrl: null, url: null, first: true, tries: 0, cur: null, now: false, errs: 0, lastErr: 0, wait: 0, ac: null };
  // (Listeners on the video are dropped with the session or the player that added them: a
  // player that reconnects for weeks must not pile them up on the same element.)
  const life = new AbortController();
  // A muted picture asks for the stream without sound: less data, and no audio decoder to fail.
  // When the picture is unmuted later (sound on), the stream starts again with sound.
  video.addEventListener('volumechange', () => {
    if (st.stopped || !st.cur || !st.cur.quiet || st.cur.noAudio || video.muted) return;
    st.now = true; st.cur.sock.close();
  }, { signal: life.signal });
  const cleanup = () => {
    if (st.ctrl) { try { st.ctrl.close(); } catch (e) { /* already closed */ } st.ctrl = null; }
    if (st.url) { URL.revokeObjectURL(st.url); st.url = null; }
    if (st.ac) { st.ac.abort(); st.ac = null; }
  };
  async function session() {
    // The camera's latest picture (kept in memory by the server) shows at
    // once, until the first video frame is decoded: a big stream can take the
    // browser a few seconds to start, and the screen is never empty meanwhile.
    // (A fresh one each time: after a reconnect an old picture would mislead.)
    if (!video.classList.contains('spkhidden')) video.poster = '/api/snapshot/' + camId + '?t=' + Date.now();
    camStep(camId, 'ask');
    if (st.tries) camCount(camId, 'retries');
    const info = await api('/api/live/' + camId + '/info');
    // Stopped while asking (closed, or another camera opened): nothing more to do.
    if (st.stopped) return 'stop';
    // A camera without a separate sub stream serves its main stream for 'sub' (and the
    // other way round); the server picks the same one.
    const wq = liveStream(info, q);
    // Tells the page when the main stream was swapped for the sub stream (full view says so).
    video.dispatchEvent(new CustomEvent('ambersight:stream', { detail: { asked: q, played: wq, swapped: q === 'main' && wq === 'sub' && !!info.main } }));
    const s = info[wq];
    // A battery camera that is still waking up: ask again shortly (not a failure).
    if (!s && info.waking) return 'waking';
    const key = camId + '/' + wq;
    // Without sound when it is not wanted (muted), not playable here, or failed before.
    // (Not playable: starting again cannot bring it back, so the speaker says so instead.)
    const noAudio = !!(s && s.audio && s.video_mime && (badAudio.has(key) || !(MSEClass && MSEClass.isTypeSupported(s.mime))));
    const quiet = noAudio || !!(s && s.audio && s.video_mime && video.muted);
    if (noAudio) badAudio.add(key);
    if (noAudio && !video.muted) window.dispatchEvent(new CustomEvent('ambersight:nosound', { detail: { cam: camId } }));
    const mime = quiet ? s.video_mime : (s && s.mime);
    // (A stream still starting may say no codecs yet: that is not one this browser cannot play.)
    const hasMime = !!(mime && !/codecs="\s*"/.test(mime));
    if (!s || !MSEClass || !hasMime || !MSEClass.isTypeSupported(mime)) {
      st.why = !MSEClass || (s && hasMime) ? 'unplayable' : 'unavailable';
      return st.first ? 'fallback' : 'retry';
    }
    st.why = 'unavailable';
    camStep(camId, 'info', { q: wq, size: s.width ? s.width + 'x' + s.height : '?' });
    if (s.width && s.height) video.style.aspectRatio = s.width + ' / ' + s.height;
    const ms = new MSEClass();
    st.url = URL.createObjectURL(ms);
    if (window.ManagedMediaSource && ms instanceof window.ManagedMediaSource) video.disableRemotePlayback = true;
    video.src = st.url;
    await new Promise(res => ms.addEventListener('sourceopen', res, { once: true }));
    if (st.stopped) return 'stop';
    let sb;
    try { sb = ms.addSourceBuffer(mime); } catch (e) {
      // The browser said it plays this type, then would not take it: trying again cannot help.
      if (e && e.name === 'NotSupportedError') { st.why = 'unplayable'; return st.first ? 'fallback' : 'retry'; }
      throw e;
    }
    const queue = [];
    let gotData = false;
    const sock = new WebSocket((location.protocol === 'https:' ? 'wss://' : 'ws://') + location.host + '/api/live/' + camId + '/ws?q=' + wq + (quiet ? '&audio=0' : ''));
    sock.binaryType = 'arraybuffer';
    st.ctrl = sock;
    st.cur = { sock, quiet, noAudio };
    sock.addEventListener('open', () => camStep(camId, 'open'));
    const ac = st.ac = new AbortController();
    video.addEventListener('playing', () => camStep(camId, 'play'), { once: true, signal: ac.signal });
    video.addEventListener('error', () => {
      camErr(camId, 'video' + (video.error ? video.error.code : ''));
      if (st.stopped || st.cur === null || st.cur.sock !== sock) return;
      // The browser stopped on this stream. With sound in it, that may be the sound (a camera
      // whose audio the decoder rejects): start again without it, at once, so the picture returns.
      // Only a decode error says so, or this stream failing again soon: one network hiccup must
      // not cost the camera its sound until the page is reloaded.
      const code = video.error ? video.error.code : 0;
      const again = st.lastErr && Date.now() - st.lastErr < 60000;
      if (!quiet && s.audio && s.video_mime && (code === 3 || code === 4 || again)) {
        badAudio.add(key); st.now = true;
        window.dispatchEvent(new CustomEvent('ambersight:nosound', { detail: { cam: camId } }));
      } else if (st.first && !gotData && code === 4) {
        // The first try, before anything played: this browser cannot decode the stream.
        st.why = 'unplayable';
      } else {
        // Anything else (the picture-only stream failing too, a server without picture-only
        // streams): try again, waiting longer each time it fails again soon after.
        const now = Date.now();
        st.errs = now - st.lastErr > 60000 ? 1 : st.errs + 1;
        st.lastErr = now;
        st.wait = Math.min(15000, 1000 * Math.pow(2, st.errs));
      }
      sock.close();
    }, { once: true, signal: ac.signal });
    const trim = (force) => {
      if (st.stopped || ms.readyState !== 'open' || sb.updating) return;
      let b;
      try { b = sb.buffered; } catch (e) { return; }   // stopped meanwhile
      if (!b.length) return;
      const cut = video.currentTime - (force ? 5 : 30);
      if (b.start(0) < cut - 1) { try { sb.remove(b.start(0), cut); } catch (e) { /* ignore */ } }
    };
    const pump = () => {
      if (sb.updating || !queue.length || ms.readyState !== 'open') return;
      const chunk = queue.shift();
      try { sb.appendBuffer(chunk); } catch (e) {
        if (e.name === 'QuotaExceededError') { queue.unshift(chunk); trim(true); } else throw e;
      }
    };
    // Latency: the player aims to keep just enough buffered to ride out the
    // stream's own unevenness (cameras send in bursts). It watches how low the
    // buffer gets just before each frame arrives (the low-water mark over the
    // last few seconds) and plays a little faster while that stays well above
    // `spare`, a little slower when it nears zero; a hard seek to the live edge is
    // kept for big gaps (a hidden tab, a long network hiccup). Seeking whenever
    // the buffer went over a fixed mark made bursty cameras jump and stall.
    const lows = [];             // [time, seconds buffered ahead when a fragment arrived]
    let since = 0;               // when the low-water history (re)started
    let lastRate = 0, snapped = false, dropped = 0, lastDrop = 0;
    // How much to keep in hand beyond the stream's unevenness. Raised while the
    // browser drops frames (some decoders, hardware ones especially, need more
    // frames queued to keep up; so does a busy machine), lowered again slowly.
    let spare = 0.12;
    const FAR = 3;
    const ahead = () => { try { const b = sb.buffered; return b.length ? b.end(b.length - 1) - video.currentTime : 0; } catch (e) { return 0; } };
    const steer = (end) => {
      const now = performance.now();
      const lead = end - video.currentTime;
      // The frames since the last keyframe come in one burst at the start:
      // begin near their end, not at the keyframe.
      if (lead > FAR || (!snapped && now - since > 300 && lead > 0.6)) {
        snapped = true;
        video.currentTime = end - 0.3; video.playbackRate = 1;
        lows.length = 0; since = now; return;
      }
      if (now - lastRate < 500 || now - since < 2500 || video.paused || !lows.length) return;
      lastRate = now;
      snapped = true;
      const q = video.getVideoPlaybackQuality ? video.getVideoPlaybackQuality().droppedVideoFrames : 0;
      if (q > dropped) { spare = Math.min(0.7, spare + 0.05); lastDrop = now; }
      else if (now - lastDrop > 30000 && spare > 0.12) { spare -= 0.05; lastDrop = now; }
      dropped = q;
      while (lows.length && lows[0][0] < now - 4000) lows.shift();
      const excess = Math.min(...lows.map(l => l[1])) - spare;
      // Few, small changes (each one can cost a frame): 5 % faster (10 % when
      // far behind) until the extra delay is worked off, 5 % slower while the
      // buffer is nearly empty.
      const cur = video.playbackRate;
      let rate = cur;
      if (excess > (cur > 1 ? 0.05 : 0.2)) rate = excess > 0.6 ? 1.1 : 1.05;
      else if (excess < (cur < 1 ? 0 : -0.08)) rate = 0.95;
      else rate = 1;
      if (video.playbackRate !== rate) video.playbackRate = rate;
    };
    sb.addEventListener('updateend', () => {
      if (st.stopped || ms.readyState !== 'open') return;
      let b;
      try { b = sb.buffered; } catch (e) { return; }
      if (b.length) {
        const end = b.end(b.length - 1);
        if (!gotData) {
          gotData = true; st.first = false; st.tries = 0;
          camStep(camId, 'buf');
          video.currentTime = Math.max(b.start(0), b.end(0) - 0.3);
          since = performance.now();
          playVideo(video);
        } else steer(end);
        if (video.paused && !video.ended && video.readyState >= 2) playVideo(video);
      }
      trim(false);
      pump();
    });
    // Resolves when the socket closes (camera restarted, viewer fell behind, network)
    // or we stop; 'fallback' if it closed before any data on the first attempt.
    return await new Promise((resolve) => {
      let any = false;
      let even = null;
      sock.onmessage = (m) => {
        if (st.stopped) return;
        let chunk = new Uint8Array(m.data);
        if (!any) {
          // The init segment: let the decoder show frames without delay.
          if (!reorders.has(key)) {
            chunk = lowDelayInit(chunk);
            const ts = videoTimescale(chunk);
            if (ts) even = new Dejitter(ts, s.audio ? 0.15 : 0.5);
          }
        } else if (!reorders.has(key) && hasCompositionOffsets(chunk)) {
          // B-frames after all: start again with the camera's own parameters.
          reorders.add(key); sock.close(); return;
        } else {
          if (even && !even.apply(chunk)) even = null;
          if (gotData && !video.paused) lows.push([performance.now(), ahead()]);
        }
        if (!any) camStep(camId, 'data');
        any = true;
        queue.push(chunk);
        pump();
        if (queue.length > 500) sock.close();   // consumer far behind: reconnect
      };
      sock.onerror = () => {};
      sock.onclose = () => resolve(st.stopped ? 'stop' : ((!any || st.why === 'unplayable') && st.first && !st.now ? 'fallback' : 'retry'));
    });
  }
  (async () => {
    while (!st.stopped) {
      let r;
      try { r = await session(); } catch (e) { r = st.stopped ? 'stop' : 'retry'; camErr(camId, String(e && (e.name || e.message) || e).slice(0, 40)); }
      if (r === 'retry' || r === 'fallback') camErr(camId, r);
      cleanup();
      st.cur = null;
      if (st.stopped) return;
      if (st.now && r === 'retry') { st.now = false; st.tries = 0; continue; }
      if (r === 'waking') { await sleep(1000); continue; }
      if (r === 'retry' && st.first && st.tries >= 3) r = 'fallback';
      if (r === 'fallback') { video.removeAttribute('src'); onFallback(st.why || 'unavailable'); return; }
      const pause = Math.max(Math.min(10000, 500 * Math.pow(2, st.tries++)), st.wait);
      st.wait = 0;
      await sleep(pause);
    }
  })();
  return { stop() { st.stopped = true; cleanup(); life.abort(); video.removeAttribute('src'); try { video.load(); } catch (e) { /* ignore */ } } };
}

// ---------- light player: JPEG frames over a WebSocket ----------
// The server pushes each camera's latest motion-analysis frame (about 5-6 fps,
// already decoded for motion detection), so a grid of many cameras stays light
// for the browser and costs the server nothing extra. Reconnects by itself.
//
// The frames are drawn on a canvas (jpegCanvas). An <img> given a new blob: address for
// every frame keeps each frame in the browser's image cache after the address is revoked:
// a Live page of 16 cameras (about 75 frames a second) grew its tab by about 13 MB a minute
// until Edge closed it as out of memory after a day or two. Decoded with createImageBitmap
// and drawn, a frame leaves nothing behind. An <img> still works (the old way).
//
// A canvas for startJpeg, standing in for an <img>: it reads as a picture to screen readers,
// and naturalWidth/naturalHeight give the frame's size (0 before the first frame), so code
// sizing a tile by its picture treats both the same.
export function jpegCanvas(name, className) {
  const cv = document.createElement('canvas');
  if (className) cv.className = className;
  cv.width = 0; cv.height = 0;
  cv.setAttribute('role', 'img');
  if (name) cv.setAttribute('aria-label', name);
  let drawn = false;
  Object.defineProperty(cv, 'naturalWidth', { get: () => (drawn ? cv.width : 0) });
  Object.defineProperty(cv, 'naturalHeight', { get: () => (drawn ? cv.height : 0) });
  // The first picture, and a picture of another size, says so as an <img> would
  // ('load'): tiles fit their shape, zones and zoom to it (capture listeners).
  cv._drawn = (resized) => {
    const first = !drawn;
    drawn = true;
    if (first || resized) cv.dispatchEvent(new Event('load'));
  };
  return cv;
}
export function startJpeg(img, camId) {
  // Each frame is decoded off screen and only then shown: setting a frame still
  // being decoded straight on the picture blanks it on slower browsers (a TV
  // stick's flickered on every frame, issue #20). One decode at a time; frames
  // arriving meanwhile replace each other, so a slow device shows fewer frames
  // instead of falling behind.
  const st = { stopped: false, sock: null, url: null, busy: false, next: null, tries: 0, timer: 0, guard: 0, decoding: null };
  // A frame whose decode neither ends nor fails in this long is given up (a browser
  // that never settles it must not stop the picture for good).
  const DECODE_MAX_MS = 3000;
  const onCanvas = img.tagName === 'CANVAS' && typeof createImageBitmap === 'function';
  const after = () => {
    clearTimeout(st.guard); st.guard = 0;
    st.busy = false;
    if (st.stopped || !st.next) return;
    const b = st.next; st.next = null; show(b);
  };
  const late = () => new Promise((res, rej) => { st.guard = setTimeout(() => rej(new Error('decode timeout')), DECODE_MAX_MS); });
  const showCanvas = (blob) => {
    st.busy = true;
    const dec = createImageBitmap(blob);
    Promise.race([dec, late()]).then((bm) => {
      if (st.stopped) { bm.close(); return; }
      const resized = img.width !== bm.width || img.height !== bm.height;
      try {
        const ctx = img.getContext('2d');
        if (!ctx) return;
        if (img.width !== bm.width) img.width = bm.width;
        if (img.height !== bm.height) img.height = bm.height;
        ctx.drawImage(bm, 0, 0);
      } finally { bm.close(); }
      if (img._drawn) img._drawn(resized);
      markFirstFrame(); camStep(camId, 'jpeg');
    }, () => { dec.then((bm) => bm.close(), () => {}); }).finally(after);
  };
  const show = (blob) => {
    if (onCanvas) { showCanvas(blob); return; }
    st.busy = true;
    const url = URL.createObjectURL(blob);
    st.decoding = url;
    let pre = new Image();
    const ready = new Promise((res, rej) => { pre.onload = res; pre.onerror = rej; });
    pre.src = url;
    Promise.race([pre.decode ? pre.decode().catch(() => ready) : ready, late()]).then(() => {
      if (st.stopped) return;
      if (img.tagName === 'CANVAS') {
        // (A canvas on a browser without createImageBitmap: the decoded copy is drawn.)
        const w = pre.naturalWidth, h = pre.naturalHeight;
        try {
          const ctx = w && h ? img.getContext('2d') : null;
          if (ctx) {
            const resized = img.width !== w || img.height !== h;
            if (img.width !== w) img.width = w;
            if (img.height !== h) img.height = h;
            ctx.drawImage(pre, 0, 0);
            if (img._drawn) img._drawn(resized);
          }
        } finally { URL.revokeObjectURL(url); }
      } else {
        img.src = url;
        if (st.url) URL.revokeObjectURL(st.url);
        st.url = url;
      }
      markFirstFrame(); camStep(camId, 'jpeg');
    }, () => { URL.revokeObjectURL(url); }).finally(() => {
      if (st.decoding === url) st.decoding = null;
      // (The off-screen copy is not needed any more: let it be freed.)
      pre.onload = pre.onerror = null; pre.removeAttribute('src'); pre = null;
      after();
    });
  };
  const open = () => {
    if (st.stopped) return;
    const sock = new WebSocket((location.protocol === 'https:' ? 'wss://' : 'ws://') + location.host + '/api/live/' + camId + '/jpeg?fps=6');
    sock.binaryType = 'blob';
    st.sock = sock;
    sock.onmessage = (m) => {
      if (st.stopped) return;
      st.tries = 0;
      if (st.busy) st.next = m.data; else show(m.data);
    };
    sock.onerror = () => {};
    sock.onclose = () => { if (!st.stopped) st.timer = setTimeout(open, Math.min(10000, 500 * Math.pow(2, st.tries++))); };
  };
  open();
  return { stop() {
    st.stopped = true; clearTimeout(st.timer); clearTimeout(st.guard); st.next = null;
    if (st.sock) { try { st.sock.close(); } catch (e) { /* closed */ } }
    if (st.url) { URL.revokeObjectURL(st.url); st.url = null; }
    // (A frame still being decoded: its URL too, also when its decode never settles.)
    if (st.decoding) { URL.revokeObjectURL(st.decoding); st.decoding = null; }
  } };
}
