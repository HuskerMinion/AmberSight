//! The engine-facing Baichuan client for one battery Argus camera.
//!
//! A single background thread owns the UDP session and does everything the
//! camera needs on one connection: it signs in, subscribes to motion, answers
//! keep-alives, reads battery/solar state, and — on demand — starts the preview
//! stream and feeds decoded frames out. This is the hub-less equivalent of the
//! always-on relay a Reolink hub gives a hub-joined battery camera: the session
//! stays up so motion can wake recording, while video is only pulled when a
//! viewer, a click-to-wake, or motion asks for it.
//!
//! The engine reaches the client two ways, both via the per-UID registry
//! (`super::registry`): the event poller (`engine::camera_events`) drains
//! [`BaichuanClient::next_event`] onto the camera handle, and the ingest reader
//! (`recorder::Reader::Baichuan`) calls [`BaichuanClient::start_preview`] for a
//! stream of [`MediaItem`]s.
//!
//! Nothing here has been run against a camera yet (that is Phase 3); it is
//! built to compile and to match the probe's proven protocol exactly.

use super::avcc::AvccBridge;
use super::bc::{self, Header, Msg};
use super::media::Demux;
use super::transport::Transport;
use super::udp::UdpTransport;
use crate::ingest::recorder::{MediaItem, VideoParams};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tracing::{debug, info};

/// How the camera classifies activity (mapped to the engine's `EventKind` by
/// the poller, so this module needs no engine types).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MotionKind {
    Motion,
    Person,
    Vehicle,
    Animal,
}

/// Battery / solar state as the camera reports it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Battery {
    pub percent: i32,
    pub charging: bool,
    pub adapter: String,
    pub voltage_mv: i32,
    pub temp_c: i32,
}

/// Something the camera told us, drained by the event poller.
#[derive(Debug, Clone)]
pub enum CamEvent {
    Motion { kind: MotionKind, active: bool },
    Battery(Battery),
    Connected(bool),
}

/// Thread-safe view the poller and the reader read without talking to the loop.
struct Shared {
    params: Mutex<Option<VideoParams>>,
    connected: AtomicBool,
    alive: AtomicBool,
    /// The camera's clock minus UTC, in seconds (its time zone plus any
    /// drift), read from the first info header of a live stream; i64::MIN until
    /// known. The camera files its SD recordings by this clock.
    clock_offset_s: std::sync::atomic::AtomicI64,
    /// The camera's own clock minus UTC, in seconds, as it reported it (cmd
    /// 104) before the last SD request; i64::MIN until read. The card is
    /// indexed by this local time. (The media headers may differ: older
    /// firmware stamps them in UTC, newer in local time.)
    card_offset_s: std::sync::atomic::AtomicI64,
    /// Set by start_preview() until the session thread takes the request: a
    /// running SD download stops early so live video is not kept waiting.
    preview_wanted: AtomicBool,
    /// When a sign-in last worked after one or more failed (epoch ms; 0 never):
    /// the camera was unreachable for a while and is back.
    reconnected_ms: std::sync::atomic::AtomicI64,
    /// Whether the card recordings' info headers are on local time (1) or
    /// UTC (0), as a card listing settled it; -1 until known.
    header_local: std::sync::atomic::AtomicI8,
    /// The error status the camera last answered a video request with during
    /// this preview (0: none): logged once, not on every resend.
    preview_refused: std::sync::atomic::AtomicU16,
}

/// The camera's clock minus UTC from its cmd 104 reply (`SystemGeneral`): its
/// local date/time fields against `utc_now`, rounded to the second; or, when
/// those are missing, its `timeZone` (seconds WEST of UTC, so negated).
fn card_offset_s(xml: &str, utc_now: NaiveDateTime) -> Option<i64> {
    let num = |tag: &str| bc::xml_tag(xml, tag).and_then(|v| v.trim().parse::<i64>().ok());
    let local = (|| {
        let d = chrono::NaiveDate::from_ymd_opt(num("year")? as i32, num("month")? as u32, num("day")? as u32)?;
        d.and_hms_opt(num("hour")? as u32, num("minute")? as u32, num("second")? as u32)
    })();
    match local {
        Some(l) => Some((l - utc_now).num_seconds()),
        None => num("timeZone").map(|tz| -tz),
    }
}

/// The camera's clock offset from its live stream's info header (`camera_now`,
/// the camera's local time when preview started) and the time it was read.
pub(super) fn clock_offset_s(camera_now: NaiveDateTime, utc_now: NaiveDateTime) -> i64 {
    (camera_now - utc_now).num_seconds()
}

enum Cmd {
    /// Start preview; the reply carries the frame receiver.
    StartPreview(SyncSender<UnboundedReceiver<MediaItem>>),
    StopPreview,
    /// Stream the SD-card recording for a time range (epoch ms, converted to
    /// the camera's clock just before asking). Runs once no preview is active,
    /// on the same session.
    Download { from_ms: i64, to_ms: i64, limit: Duration, max_bytes: usize, reply: SyncSender<Download> },
    /// List the card's recordings in a time range (epoch ms), without
    /// downloading them (see `super::cardlist`). Runs like a download.
    ListClips { from_ms: i64, to_ms: i64, max_clips: usize, max_asks: u32, reply: SyncSender<ClipList> },
    Shutdown,
}

/// A waiting SD request (a download or a listing).
enum SdJob {
    Download { from_ms: i64, to_ms: i64, limit: Duration, max_bytes: usize, reply: SyncSender<Download> },
    List { from_ms: i64, to_ms: i64, max_clips: usize, max_asks: u32, reply: SyncSender<ClipList> },
}

/// One recording on the card, on this server's clock (epoch ms).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ListedClip {
    pub start_ms: i64,
    pub end_ms: i64,
    /// Which clock its header is on was settled (see `super::cardlist`).
    pub sure: bool,
}

/// What a card listing found.
#[derive(Debug, Default)]
pub struct ClipList {
    pub clips: Vec<ListedClip>,
    /// The whole time range was looked at.
    pub complete: bool,
    /// Cut short for live video: try again later.
    pub gave_way: bool,
    /// Stopped at the limit of one listing: the rest is for the next one.
    /// Any other early end (not `complete`) is the camera's doing.
    pub ran_out: bool,
    /// Why it ended early, for the log.
    pub why: Option<String>,
}

use chrono::{Datelike, NaiveDateTime, Timelike};

/// What an SD request brought back.
pub struct Download {
    /// Raw BcMedia bytes; empty if the card had nothing then.
    pub bytes: Vec<u8>,
    /// The camera's clock minus UTC (s) the request was made by, if known.
    pub card_offset_s: Option<i64>,
    /// Cut short for live video: empty bytes then say nothing about the card.
    pub aborted: bool,
}

/// `ms` (epoch) on a clock `offset_s` from UTC; with no offset known, this
/// server's local time (the usual case: camera and server in one zone).
fn on_camera_clock(ms: i64, offset_s: Option<i64>) -> Option<NaiveDateTime> {
    use chrono::TimeZone;
    match offset_s {
        Some(o) => chrono::DateTime::from_timestamp_millis(ms + o * 1000).map(|t| t.naive_utc()),
        None => chrono::Local.timestamp_millis_opt(ms).single().map(|t| t.naive_local()),
    }
}

/// How long one SD download may run, and how much it may bring back (the
/// lead-in; a catch-up download says its own, up to MAX_DOWNLOAD_LIMIT and
/// MAX_DOWNLOAD_CAP).
const DOWNLOAD_LIMIT: Duration = Duration::from_secs(45);
const MAX_DOWNLOAD_BYTES: usize = 32 << 20;
pub const MAX_DOWNLOAD_LIMIT: Duration = Duration::from_secs(10 * 60);
pub const MAX_DOWNLOAD_CAP: usize = 128 << 20;

/// The cmd 143 request: the main-stream recording between `from` and `to`
/// (camera local time; time parts are separate elements, not zero-padded).
fn download_xml(from: NaiveDateTime, to: NaiveDateTime) -> String {
    let t = |tag: &str, d: NaiveDateTime| {
        format!(
            "<{tag}>\n<year>{}</year>\n<month>{}</month>\n<day>{}</day>\n<hour>{}</hour>\n<minute>{}</minute>\n<second>{}</second>\n</{tag}>\n",
            d.year(), d.month(), d.day(), d.hour(), d.minute(), d.second()
        )
    };
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n<body>\n<FileInfoList version=\"1.1\">\n<FileInfo>\n\
         <logicChnBitmap>255</logicChnBitmap>\n<channelId>0</channelId>\n<supportSub>0</supportSub>\n\
         <streamType>mainStream</streamType>\n{}{}</FileInfo>\n</FileInfoList>\n</body>\n",
        t("startTime", from),
        t("endTime", to)
    )
}

/// A running client for one camera. Cloneable handle (`Arc`), owned by the
/// registry while the camera is configured.
pub struct BaichuanClient {
    cmd_tx: Sender<Cmd>,
    events: Mutex<Receiver<CamEvent>>,
    shared: Arc<Shared>,
}

impl BaichuanClient {
    /// Spawn the session thread for `host`/`uid` and return the handle. The
    /// thread reconnects on its own until [`BaichuanClient::shutdown`].
    pub fn spawn(host: String, uid: String, user: String, pass: String) -> Arc<BaichuanClient> {
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
        let (event_tx, event_rx) = std::sync::mpsc::channel();
        let shared = Arc::new(Shared {
            params: Mutex::new(None),
            clock_offset_s: std::sync::atomic::AtomicI64::new(i64::MIN),
            card_offset_s: std::sync::atomic::AtomicI64::new(i64::MIN),
            preview_wanted: AtomicBool::new(false),
            reconnected_ms: std::sync::atomic::AtomicI64::new(0),
            header_local: std::sync::atomic::AtomicI8::new(-1),
            preview_refused: std::sync::atomic::AtomicU16::new(0),
            connected: AtomicBool::new(false),
            alive: AtomicBool::new(true),
        });
        let s2 = shared.clone();
        std::thread::Builder::new()
            .name(format!("baichuan {host}"))
            .spawn(move || run(host, uid, user, pass, cmd_rx, event_tx, s2))
            .expect("spawn baichuan thread");
        Arc::new(BaichuanClient { cmd_tx, events: Mutex::new(event_rx), shared })
    }

    /// Start the preview stream and return a handle yielding frames. The handle
    /// stops preview when dropped; the session then signs out shortly after, so
    /// the camera can sleep. Signs in first if needed (a few seconds on a
    /// sleeping battery camera). `None` if it could not in time.
    pub fn start_preview(self: &Arc<Self>) -> Option<PreviewHandle> {
        let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
        self.shared.preview_wanted.store(true, Ordering::Relaxed);
        self.cmd_tx.send(Cmd::StartPreview(reply_tx)).ok()?;
        let rx = reply_rx.recv_timeout(START_TIMEOUT).ok()?;
        Some(PreviewHandle { rx, client: self.clone() })
    }

    fn stop_preview(&self) {
        let _ = self.cmd_tx.send(Cmd::StopPreview);
    }

    /// The camera's own SD-card recording between `from_ms` and `to_ms`
    /// (epoch); signs in if needed and waits for any running preview to finish
    /// first. Blocks; call from a worker thread. `None` if the session could
    /// not be had; empty bytes if nothing came.
    pub fn download(&self, from_ms: i64, to_ms: i64) -> Option<Download> {
        self.download_within(from_ms, to_ms, DOWNLOAD_LIMIT, MAX_DOWNLOAD_BYTES)
    }

    /// As [`BaichuanClient::download`], running at most `limit` and bringing
    /// at most `max_bytes` (capped at MAX_DOWNLOAD_LIMIT / MAX_DOWNLOAD_CAP).
    pub fn download_within(&self, from_ms: i64, to_ms: i64, limit: Duration, max_bytes: usize) -> Option<Download> {
        let (reply, rx) = std::sync::mpsc::sync_channel(1);
        let (limit, max_bytes) = (limit.min(MAX_DOWNLOAD_LIMIT), max_bytes.min(MAX_DOWNLOAD_CAP));
        self.cmd_tx.send(Cmd::Download { from_ms, to_ms, limit, max_bytes, reply }).ok()?;
        rx.recv_timeout(Duration::from_secs(15 * 60) + limit).ok()
    }

    /// The card's recordings between `from_ms` and `to_ms` (epoch), listed
    /// without downloading them: at most `max_clips`, in at most `max_asks`
    /// requests. Signs in if needed (waking the camera) and waits for any
    /// running preview first. Blocks. `None` if the session could not be had.
    pub fn list_clips(&self, from_ms: i64, to_ms: i64, max_clips: usize, max_asks: u32) -> Option<ClipList> {
        let (reply, rx) = std::sync::mpsc::sync_channel(1);
        self.cmd_tx.send(Cmd::ListClips { from_ms, to_ms, max_clips, max_asks, reply }).ok()?;
        rx.recv_timeout(Duration::from_secs(20 * 60)).ok()
    }

    /// When the camera was last back after sign-ins to it had failed (epoch
    /// ms), if it has been since this client started.
    pub fn reconnected_at_ms(&self) -> Option<i64> {
        let v = self.shared.reconnected_ms.load(Ordering::Relaxed);
        (v > 0).then_some(v)
    }


    /// Whether the session is signed in to the camera right now.
    pub fn is_connected(&self) -> bool {
        self.shared.connected.load(Ordering::Relaxed)
    }

    /// Stop the session thread and sign out.
    pub fn shutdown(&self) {
        self.shared.alive.store(false, Ordering::Relaxed);
        let _ = self.cmd_tx.send(Cmd::Shutdown);
    }

    /// Next pending camera event, or `None` after `timeout` with nothing.
    pub fn next_event(&self, timeout: Duration) -> Option<CamEvent> {
        self.events.lock().unwrap().recv_timeout(timeout).ok()
    }

    pub fn video_params(&self) -> Option<VideoParams> {
        self.shared.params.lock().unwrap().clone()
    }

    /// The camera's clock minus UTC in seconds, as read from its live stream;
    /// `None` until it has streamed once. Its SD recordings follow this clock.
    pub fn camera_clock_offset_s(&self) -> Option<i64> {
        let v = self.shared.clock_offset_s.load(Ordering::Relaxed);
        (v != i64::MIN).then_some(v)
    }
}

impl Drop for BaichuanClient {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// The frame stream for one preview; stops preview on drop.
pub struct PreviewHandle {
    pub rx: UnboundedReceiver<MediaItem>,
    client: Arc<BaichuanClient>,
}

impl PreviewHandle {
    pub fn video_params(&self) -> Option<VideoParams> {
        self.client.video_params()
    }
}

impl Drop for PreviewHandle {
    fn drop(&mut self) {
        self.client.stop_preview();
    }
}

// ----------------------------------------------------------------- the thread

fn run(
    host: String,
    uid: String,
    user: String,
    pass: String,
    cmd_rx: Receiver<Cmd>,
    event_tx: Sender<CamEvent>,
    shared: Arc<Shared>,
) {
    // On demand: a battery camera stays asleep (and keeps posting its PIR push)
    // only while nothing is connected to it, so stay disconnected until video
    // is wanted (a push, the wake button, a viewer), then sign in, serve, and
    // sign out once preview has been idle for IDLE_SIGN_OUT.
    //
    // Back off on repeated sign-in failures so a wrong password or an
    // unreachable camera cannot hammer the account into a lockout: during the
    // backoff a request is refused at once (the worker retries later).
    let mut backoff = Duration::from_secs(10);
    let mut retry_at: Option<Instant> = None;
    // A sign-in failed since the last one that worked.
    let mut failed = false;
    while shared.alive.load(Ordering::Relaxed) {
        let first = match cmd_rx.recv_timeout(Duration::from_millis(500)) {
            Ok(c @ Cmd::StartPreview(_)) => {
                // Taken: whatever comes of it, a download need not give way.
                shared.preview_wanted.store(false, Ordering::Relaxed);
                c
            }
            Ok(c @ (Cmd::Download { .. } | Cmd::ListClips { .. })) => c,
            Ok(Cmd::StopPreview) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Ok(Cmd::Shutdown) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        };
        if retry_at.is_some_and(|t| Instant::now() < t) {
            continue; // reply dropped: start_preview() returns None
        }
        // NOTE: no motion subscription (msg 31): it made the Argus 2 refuse
        // Preview, and battery cameras report motion by their push (pushx).
        match Session::login(&host, &uid, &user, &pass) {
            Ok(mut session) => {
                backoff = Duration::from_secs(10);
                retry_at = None;
                if std::mem::take(&mut failed) {
                    shared.reconnected_ms.store(chrono::Utc::now().timestamp_millis(), Ordering::Relaxed);
                }
                shared.connected.store(true, Ordering::Relaxed);
                let _ = event_tx.send(CamEvent::Connected(true));
                if let Some(b) = session.battery.take() {
                    let _ = event_tx.send(CamEvent::Battery(b));
                }
                let why = serve(&mut session, Some(first), &cmd_rx, &event_tx, &shared);
                let _ = session.logout();
                shared.connected.store(false, Ordering::Relaxed);
                let _ = event_tx.send(CamEvent::Connected(false));
                info!("baichuan '{host}': signed out ({why}), camera may sleep");
            }
            Err(e) => {
                debug!("baichuan '{host}': connect failed: {e:#}; next try in {} s", backoff.as_secs());
                let _ = event_tx.send(CamEvent::Connected(false));
                failed = true;
                retry_at = Some(Instant::now() + backoff);
                // Capped at a minute: tries happen only when video is wanted,
                // so this is gentle on the account and a camera back on the
                // network is not refused for long.
                backoff = (backoff * 2).min(Duration::from_secs(60));
            }
        }
    }
    debug!("baichuan '{host}': session thread exiting");
}

/// How long start_preview() waits: signing in to a sleeping battery camera
/// (discovery + wake + login) takes a few seconds.
const START_TIMEOUT: Duration = Duration::from_secs(20);
/// Sign out once preview has been stopped this long, so the camera can sleep.
const IDLE_SIGN_OUT: Duration = Duration::from_secs(15);

/// Serve one connected session until it dies, shuts down, or has had no
/// preview for IDLE_SIGN_OUT. `first` is the request that caused the sign-in.
/// Returns why it ended, for the log.
fn serve(session: &mut Session, first: Option<Cmd>, cmd_rx: &Receiver<Cmd>, event_tx: &Sender<CamEvent>, shared: &Shared) -> String {
    // SD downloads and listings asked for while preview runs wait here until it stops.
    let mut downloads: std::collections::VecDeque<SdJob> = Default::default();
    let mut previewing = false;
    // The camera often ignores the first Preview request over UDP, so resend it
    // until media actually flows (`flowing`), the same fix the probe needed.
    let mut flowing = false;
    let mut last_start = Instant::now();
    let mut demux = Demux::new();
    let mut clock_read = false;
    let mut bridge = AvccBridge::new(false, 0, 0);
    let mut frame_tx: Option<UnboundedSender<MediaItem>> = None;
    let mut last_ticks: i64 = -1;
    let mut last_micros: Option<(u32, Instant)> = None;
    let mut rbuf: Vec<u8> = Vec::new();
    let mut tmp = [0u8; 16384];
    let mut last_batt = Instant::now();
    // When preview last stopped (or the session began): sign out after IDLE_SIGN_OUT.
    let mut idle_since = Instant::now();
    let mut pending = first;
    session.set_read_timeout(Duration::from_millis(200));

    while shared.alive.load(Ordering::Relaxed) {
        // No preview: run a waiting SD download now, on this session.
        if !previewing {
            if let Some(job) = downloads.pop_front() {
                // The card is indexed by the camera's own clock: read it now.
                if let Some(off) = session.read_card_clock() {
                    shared.card_offset_s.store(off, Ordering::Relaxed);
                }
                let card = Some(shared.card_offset_s.load(Ordering::Relaxed))
                    .filter(|&v| v != i64::MIN)
                    .or_else(|| Some(shared.clock_offset_s.load(Ordering::Relaxed)).filter(|&v| v != i64::MIN));
                match job {
                    SdJob::Download { from_ms, to_ms, limit, max_bytes, reply } => {
                        let bytes = match (on_camera_clock(from_ms, card), on_camera_clock(to_ms, card)) {
                            (Some(from), Some(to)) => {
                                let b = session.download(from, to, limit, max_bytes, &shared.preview_wanted);
                                info!("baichuan: SD recording {from} - {to} (camera clock): {} KB", b.len() / 1024);
                                b
                            }
                            _ => Vec::new(),
                        };
                        let aborted = shared.preview_wanted.load(Ordering::Relaxed);
                        let _ = reply.send(Download { bytes, card_offset_s: card, aborted });
                    }
                    SdJob::List { from_ms, to_ms, max_clips, max_asks, reply } => {
                        let list = list_card(session, shared, card, from_ms, to_ms, max_clips, max_asks);
                        let _ = reply.send(list);
                    }
                }
                idle_since = Instant::now();
                continue;
            }
        }
        // Idle: sign out so the camera can sleep. (A request already queued in
        // the channel is not lost: run() picks it up and signs in again.)
        if !previewing && pending.is_none() && downloads.is_empty() && idle_since.elapsed() >= IDLE_SIGN_OUT {
            return "idle".into();
        }
        // Commands first, so a start/stop takes effect before more media.
        while let Some(cmd) = pending.take().or_else(|| cmd_rx.try_recv().ok()) {
            match cmd {
                Cmd::StartPreview(reply) => {
                    shared.preview_wanted.store(false, Ordering::Relaxed);
                    shared.preview_refused.store(0, Ordering::Relaxed);
                    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
                    if session.start_preview().is_ok() {
                        demux = Demux::new();
                        clock_read = false;
                        bridge = AvccBridge::new(false, 0, 0);
                        frame_tx = Some(tx);
                        previewing = true;
                        flowing = false;
                        last_start = Instant::now();
                        last_ticks = -1;
                        last_micros = None;
                        if reply.send(rx).is_err() {
                            // The caller gave up waiting (a sign-in or SD
                            // download took too long): nobody would ever stop
                            // this preview, and the camera would stream on.
                            let _ = session.stop_preview();
                            previewing = false;
                            frame_tx = None;
                            idle_since = Instant::now();
                        }
                    }
                    // On failure the reply is dropped; start_preview() times out.
                }
                Cmd::StopPreview => {
                    if previewing {
                        let _ = session.stop_preview();
                        idle_since = Instant::now();
                    }
                    previewing = false;
                    frame_tx = None;
                }
                // A few at most (one per event); more are refused (reply dropped).
                Cmd::Download { from_ms, to_ms, limit, max_bytes, reply } if downloads.len() < 4 => {
                    downloads.push_back(SdJob::Download { from_ms, to_ms, limit, max_bytes, reply })
                }
                Cmd::ListClips { from_ms, to_ms, max_clips, max_asks, reply } if downloads.len() < 4 => {
                    downloads.push_back(SdJob::List { from_ms, to_ms, max_clips, max_asks, reply })
                }
                Cmd::Download { .. } | Cmd::ListClips { .. } => {}
                Cmd::Shutdown => {
                    shared.alive.store(false, Ordering::Relaxed);
                    return "shutting down".into();
                }
            }
        }

        if last_batt.elapsed() >= Duration::from_secs(300) {
            let _ = session.request_battery();
            last_batt = Instant::now();
        }

        // One read; dispatch every complete message in the buffer.
        match session.read(&mut tmp) {
            Ok(0) => return "the camera closed the session".into(),
            Ok(n) => rbuf.extend_from_slice(&tmp[..n]),
            Err(e) if is_wouldblock(&e) => {}
            Err(e) => return format!("the session ended: {e}"), // connection aborted -> reconnect
        }
        loop {
            match bc::parse_msg(&rbuf) {
                Ok(Some((consumed, m))) => {
                    rbuf.drain(..consumed);
                    dispatch(session, &m, event_tx, shared, previewing, &mut demux, &mut bridge, &frame_tx, &mut last_ticks, &mut last_micros, &mut flowing);
                }
                Ok(None) => break,
                Err(_) => {
                    rbuf.clear();
                    break;
                }
            }
        }

        // The live stream's first info header carries the camera's clock:
        // learn its offset from UTC once per preview (SD recordings use it).
        if previewing && !clock_read {
            if let Some(now) = demux.clip_start {
                let off = clock_offset_s(now, chrono::Utc::now().naive_utc());
                shared.clock_offset_s.store(off, Ordering::Relaxed);
                debug!("baichuan: camera clock is UTC{:+} s", off);
                clock_read = true;
            }
        }

        // Resend the Preview request until media actually flows (first request
        // is often dropped by the camera over UDP).
        if previewing && !flowing && last_start.elapsed() >= Duration::from_secs(2) {
            debug!("baichuan: resending Preview request (no media yet)");
            let _ = session.start_preview();
            last_start = Instant::now();
        }
    }
    "shutting down".into()
}

/// List the card over [from_ms, to_ms] on this session (see `super::cardlist`):
/// one cmd 143 per recording, only its first header read. `card` is the
/// camera's clock minus UTC (s); without it, this server's local time.
fn list_card(session: &mut Session, shared: &Shared, card: Option<i64>, from_ms: i64, to_ms: i64, max_clips: usize, max_asks: u32) -> ClipList {
    let off = card.or_else(|| {
        use chrono::{Offset, TimeZone};
        chrono::Local.timestamp_millis_opt(to_ms).single().map(|t| t.offset().fix().local_minus_utc() as i64)
    });
    let Some(off) = off else { return ClipList { why: Some("the camera's clock is not known".into()), ..Default::default() } };
    let (Some(from), Some(to)) = (on_camera_clock(from_ms, Some(off)), on_camera_clock(to_ms, Some(off))) else {
        return ClipList { why: Some("the time range cannot be placed".into()), ..Default::default() };
    };
    let known = match shared.header_local.load(Ordering::Relaxed) {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    };
    let walked = super::cardlist::walk(from, to, off, known, max_clips, max_asks, |a, b| session.first_clip(a, b, &shared.preview_wanted));
    // None too: a walk that found the settled clock wrong forgets it.
    shared.header_local.store(walked.header_local.map_or(-1, |l| l as i8), Ordering::Relaxed);
    let epoch = |t: NaiveDateTime| t.and_utc().timestamp_millis() - off * 1000;
    info!(
        "baichuan: card listing {from} - {to} (camera clock): {} recording(s) in {} ask(s){}",
        walked.clips.len(),
        walked.asks,
        walked.why.map(|w| format!(", stopped: {w}")).unwrap_or_default()
    );
    ClipList {
        clips: walked.clips.iter().map(|c| ListedClip { start_ms: epoch(c.start), end_ms: epoch(c.end), sure: c.sure }).collect(),
        complete: walked.complete,
        gave_way: walked.gave_way,
        ran_out: walked.ran_out,
        why: walked.why.map(String::from),
    }
}

#[allow(clippy::too_many_arguments)]
fn dispatch(
    session: &mut Session,
    m: &Msg,
    event_tx: &Sender<CamEvent>,
    shared: &Shared,
    previewing: bool,
    demux: &mut Demux,
    bridge: &mut AvccBridge,
    frame_tx: &Option<UnboundedSender<MediaItem>>,
    last_ticks: &mut i64,
    last_micros: &mut Option<(u32, Instant)>,
    flowing: &mut bool,
) {
    if !*flowing && m.header.msg_id != bc::MSG_KEEPALIVE {
        debug!("baichuan rx msg_id={} status={} body={}", m.header.msg_id, m.header.status, m.body.len());
    }
    match m.header.msg_id {
        bc::MSG_KEEPALIVE => {
            let _ = session.ack_keepalive(m.header.channel, m.header.msg_num);
        }
        bc::MSG_MOTION => {
            let (ext, _) = session.decode_msg(&m.header, &m.body);
            for ev in parse_motion(&String::from_utf8_lossy(&ext)) {
                let _ = event_tx.send(ev);
            }
        }
        bc::MSG_BATTERY => {
            let (ext, _) = session.decode_msg(&m.header, &m.body);
            if let Some(b) = parse_battery(&String::from_utf8_lossy(&ext)) {
                let _ = event_tx.send(CamEvent::Battery(b));
            }
        }
        bc::MSG_PREVIEW if previewing => {
            // A refusal (400 and the like, no video): said once at the normal
            // level, so a camera that never sends video says why without a
            // debug build (issue #22: Argus 2 firmware 0129).
            let st = m.header.status;
            if !*flowing && st != 0 && st != 200 && shared.preview_refused.swap(st, Ordering::Relaxed) != st {
                info!("baichuan: the camera refused the video request (status {st}); it may not offer the stream asked for");
            }
            let (_, pay) = session.decode_msg(&m.header, &m.body);
            if !*flowing {
                debug!("baichuan preview msg: body={} off={:?} pay={}", m.body.len(), m.header.payload_offset, pay.len());
            }
            if pay.is_empty() {
                return;
            }
            for frame in demux.push(&pay) {
                if demux.h265 && !bridge.is_h265() {
                    *bridge = AvccBridge::new(true, demux.width, demux.height); // reports H.265 as unsupported
                }
                bridge.set_dimensions(demux.width, demux.height);
                let Some(bf) = bridge.push_frame(&frame.annexb) else { continue };
                if bf.new_params {
                    *shared.params.lock().unwrap() = bridge.video_params();
                }
                let now = Instant::now();
                let (ticks, _) = next_ticks(*last_ticks, *last_micros, frame.micros, now);
                *last_ticks = ticks;
                *last_micros = Some((frame.micros, now));
                if let Some(tx) = frame_tx {
                    if tx.send(MediaItem::Video { ticks, cts: 0, data: bf.data, key: bf.key, new_params: bf.new_params }).is_ok() {
                        *flowing = true;
                    }
                }
            }
        }
        _ => {}
    }
}

/// The camera's counter step trusted as video it lost (above this it is a
/// counter that was reset or went back: it wraps to ~71 minutes).
const MAX_LOST_US: i64 = 10 * 60 * 1_000_000;
/// How far the camera's step may run ahead of the frames' arrival step and
/// still be trusted: a loss shows in both (Carport: 16 s by the counter, a
/// few s by arrival), a counter reset near its wrap only in the counter.
const LOST_SLACK_US: i64 = 30 * 1_000_000;
/// One frame at ~15 fps, the least a frame moves the clock (90 kHz).
const ONE_FRAME_TICKS: i64 = 6000;

/// A live frame's 90 kHz time: the previous one's plus the camera's
/// microsecond step (its counter is a u32 that wraps every ~71 minutes, so
/// steps, not absolute values, are used). The first frame is 0. `last`: the
/// previous frame's counter and when it arrived; `now`: when this one did.
///
/// A step of zero or over 2 s is not a frame's step: the camera lost video
/// (a Wi-Fi camera dropping frames), or its counter stalled or was reset. The
/// time that passed is then the larger of the camera's step (up to
/// MAX_LOST_US, and at most LOST_SLACK_US past the arrival step: a reset
/// counter jumps further, or back) and the time between the two frames'
/// arrival, at least one frame. A real gap stays a gap, and
/// what comes after keeps its time; such a step once counted as one frame,
/// and everything recorded after it was dated that much too early (a 16 s
/// loss: event clips showed the wrong stretch, a jump and no car).
/// Also returns the seconds of video lost when that is 2 s or more.
pub(super) fn next_ticks(last_ticks: i64, last: Option<(u32, Instant)>, micros: u32, now: Instant) -> (i64, Option<f64>) {
    let Some((p, at)) = last else { return (0, None) };
    let step = micros.wrapping_sub(p) as i64;
    if step > 0 && step <= 2_000_000 {
        return (last_ticks + step * 9 / 100, None);
    }
    let arrived = now.saturating_duration_since(at).as_micros().min(i64::MAX as u128) as i64;
    let camera = if step > 0 && step <= MAX_LOST_US && step <= arrived.saturating_add(LOST_SLACK_US) { step } else { 0 };
    let add = (arrived.max(camera) * 9 / 100).max(ONE_FRAME_TICKS);
    let lost = (add >= 2 * 90_000).then(|| add as f64 / 90_000.0);
    (last_ticks + add, lost)
}

/// A session's encryption, as the camera chose it in its reply to the login
/// upgrade (the sign-in messages themselves are BC/XOR in every mode).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Enc {
    /// 0xdd01 (and 0xdd00, as before; see `session_enc`): BC (XOR) on the
    /// XML and on binary payloads that carry an `<encryptLen>`.
    Xor,
    /// 0xdd02: AES on the XML only; binary payloads (video, sound, card
    /// downloads) are sent as is, even when the extension has an
    /// `<encryptLen>` (Argus 2 firmware 0129, issue #22).
    Aes,
    /// 0xdd12: AES on the XML, and on the first `<encryptLen>` bytes of
    /// binary payloads.
    FullAes,
}

impl Enc {
    /// AES on the XML (both AES modes).
    pub(super) fn is_aes(self) -> bool {
        matches!(self, Enc::Aes | Enc::FullAes)
    }

    /// Binary payloads with an `<encryptLen>` are encrypted. (Kept for BC/XOR
    /// as it always was; such a camera is not known to send one.)
    fn encrypts_binary(self) -> bool {
        matches!(self, Enc::Xor | Enc::FullAes)
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Enc::Xor => "BC/XOR",
            Enc::Aes => "AES",
            Enc::FullAes => "full AES",
        }
    }
}

/// The encryption a camera chose in its reply to the login upgrade: the
/// response code is 0xddXX with XX = 0x01 BC (XOR), 0x02 AES (the XML only),
/// 0x12 full AES. 0x00 (said to mean no encryption) stays BC/XOR, as it always
/// was here, until a real camera shows otherwise. None = not that reply;
/// Some(Err(code)) = a code not known here (an Argus 2 has been seen to
/// answer 0xdd03).
pub(super) fn session_enc(status: u16) -> Option<Result<Enc, u16>> {
    if status >> 8 != 0xdd {
        return None;
    }
    Some(match status & 0xff {
        0x00 | 0x01 => Ok(Enc::Xor),
        0x02 => Ok(Enc::Aes),
        0x12 => Ok(Enc::FullAes),
        _ => Err(status),
    })
}

/// A message's payload in the clear. When the session encrypts binary
/// payloads (`Enc::encrypts_binary`) and the extension carries
/// `<encryptLen>n</encryptLen>`, only the FIRST n bytes of the payload are
/// encrypted and the rest is sent as-is; otherwise the payload is plain.
/// (Decrypting all of it and cutting at n dropped everything past n: on an SD
/// download the first message of every frame lost ~8 KB and nothing decoded.)
pub(super) fn decode_payload(enc: Enc, ext: &[u8], pay_enc: &[u8], dec: impl Fn(&[u8]) -> Vec<u8>) -> Vec<u8> {
    if !enc.encrypts_binary() {
        return pay_enc.to_vec();
    }
    match bc::xml_tag(&String::from_utf8_lossy(ext), "encryptLen").and_then(|s| s.trim().parse::<usize>().ok()) {
        Some(n) => {
            let n = n.min(pay_enc.len());
            let mut d = dec(&pay_enc[..n]);
            d.extend_from_slice(&pay_enc[n..]);
            d
        }
        None => pay_enc.to_vec(),
    }
}

/// The first non-AES session to `host` since AmberSight started (the
/// warning about it is given once).
fn first_plain_session(host: &str) -> bool {
    static SEEN: Mutex<Option<std::collections::HashSet<String>>> = Mutex::new(None);
    SEEN.lock().unwrap().get_or_insert_with(Default::default).insert(host.to_string())
}

/// `raw` holds only whole BC messages (none cut short at its end).
fn whole_messages(raw: &[u8]) -> bool {
    let mut at = 0;
    while at < raw.len() {
        match bc::parse_msg(&raw[at..]) {
            Ok(Some((used, _))) => at += used,
            Ok(None) => return false,
            Err(_) => return true, // not ours to wait for: let the caller see it
        }
    }
    true
}

pub(super) fn is_wouldblock(e: &std::io::Error) -> bool {
    matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut)
}

/// Parse an AlarmEventList (msg 33) into motion/AI events. `status` "MD" means
/// motion; `AItype` names a detected object.
fn parse_motion(xml: &str) -> Vec<CamEvent> {
    let status = bc::xml_tag(xml, "status").unwrap_or("none");
    let ai = bc::xml_tag(xml, "AItype").unwrap_or("none").to_lowercase();
    let motion = status.eq_ignore_ascii_case("MD") || status.eq_ignore_ascii_case("alarm");
    vec![
        CamEvent::Motion { kind: MotionKind::Motion, active: motion },
        CamEvent::Motion { kind: MotionKind::Person, active: ai.contains("people") || ai.contains("person") },
        CamEvent::Motion { kind: MotionKind::Vehicle, active: ai.contains("vehicle") },
        CamEvent::Motion { kind: MotionKind::Animal, active: ai.contains("animal") || ai.contains("dog") || ai.contains("cat") },
    ]
}

fn parse_battery(xml: &str) -> Option<Battery> {
    let num = |t: &str| bc::xml_tag(xml, t).and_then(|v| v.trim().parse::<i32>().ok());
    let pct = num("batteryPercent")?;
    let adapter = bc::xml_tag(xml, "adapterStatus").unwrap_or("").to_string();
    let charge = bc::xml_tag(xml, "chargeStatus").unwrap_or("");
    Some(Battery {
        percent: pct,
        charging: charge.eq_ignore_ascii_case("charging") || charge.eq_ignore_ascii_case("chargeComplete"),
        adapter,
        voltage_mv: num("voltage").unwrap_or(0),
        temp_c: num("temperature").unwrap_or(0),
    })
}

// -------------------------------------------------- the low-level BC session

/// One signed-in BC session over the UDP transport. The protocol steps are the
/// ones proven in the `argus-probe` lab tool; see `super::bc` for the wire
/// format and crypto.
pub(super) struct Session {
    sock: Box<dyn Transport>,
    /// The AES key, in the AES modes only.
    aes: Option<bc::Aes>,
    msg_num: u16,
    battery: Option<Battery>,
    /// The encryption the camera chose for this session.
    pub(super) enc: Enc,
    /// The login upgrade's answer (0xddXX), when there was one.
    pub(super) enc_code: Option<u16>,
    /// The sign-in reply's XML (DeviceInfo and friends), for the report.
    pub(super) login_xml: String,
}

/// The camera answered the sign-in and refused it: a wrong user name or
/// password. Never asked again on its own (Reolink locks an account out
/// after a few failed sign-ins).
#[derive(Debug)]
pub struct SignInRefused(pub u16);

impl std::fmt::Display for SignInRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "sign-in refused: the camera did not accept the user name or password (Baichuan status {})", self.0)
    }
}

impl std::error::Error for SignInRefused {}

/// The camera answered the sign-in itself and did not accept it. Any such
/// answer counts as a refusal, whatever its status (400 is the usual one;
/// not every firmware's is known): asking again could lock the account out.
/// Only no answer at all (a network failure) is worth another try.
fn is_refusal_status(status: u16) -> bool {
    status != 200
}

impl Session {
    pub(super) fn next_num(&mut self) -> u16 {
        self.msg_num = self.msg_num.wrapping_add(1);
        self.msg_num
    }

    pub(super) fn set_read_timeout(&mut self, d: Duration) {
        self.sock.set_read_timeout(d);
    }

    pub(super) fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        use std::io::Read;
        self.sock.read(buf)
    }

    /// Discover/wake the camera, sign in (AES), and capture the battery state
    /// the camera pushes at login.
    fn login(host: &str, uid: &str, user: &str, pass: &str) -> anyhow::Result<Session> {
        use anyhow::Context;
        let sock = UdpTransport::connect(host, uid, Duration::from_secs(15))
            .with_context(|| format!("UDP discovery to {host} (uid {uid})"))?;
        Session::sign_in(Box::new(sock), host, user, pass)
    }

    /// Sign in over an already-connected transport (UDP after discovery, or
    /// TCP): the login upgrade, the hashed sign-in, then the encryption the
    /// camera chose. A refusal of the credentials is a [`SignInRefused`].
    pub(super) fn sign_in(sock: Box<dyn Transport>, host: &str, user: &str, pass: &str) -> anyhow::Result<Session> {
        use anyhow::{anyhow, bail, Context};
        let mut s = Session { sock, aes: None, msg_num: 0, battery: None, enc: Enc::Xor, enc_code: None, login_xml: String::new() };

        // Step 1: empty "login upgrade" requesting AES; the camera returns an
        // <Encryption> nonce. No credentials sent, so this cannot lock out.
        let h = Header {
            msg_id: bc::MSG_LOGIN, body_len: 0, channel: 0, stream: 0,
            msg_num: s.next_num(), status: 0xdc12, class: bc::CLASS_LEGACY, payload_offset: None,
        };
        bc::write_msg(&mut s.sock, &h, &[]).context("sending login-upgrade")?;
        let raw = s.collect(Duration::from_secs(6))?;
        if raw.is_empty() {
            bail!("camera accepted the connection but sent nothing (the app may hold its single session)");
        }
        let mut nonce = None;
        // The encryption the camera chose for the session (see `session_enc`;
        // full AES when the reply has no code). An unknown code falls back to
        // BC/XOR, as before the codes were told apart.
        let mut chosen = Enc::FullAes;
        let mut enc_code = None;
        let mut unknown_code = false;
        let mut cur = std::io::Cursor::new(raw);
        while let Ok(reply) = bc::read_msg(&mut cur) {
            if reply.header.msg_id == bc::MSG_LOGIN {
                if let Some(e) = session_enc(reply.header.status) {
                    enc_code = Some(reply.header.status);
                    (chosen, unknown_code) = match e {
                        Ok(e) => (e, false),
                        Err(_) => (Enc::Xor, true),
                    };
                }
            }
            for cand in [bc::xor_crypt(reply.header.channel as u32, &reply.body), bc::xor_crypt(0, &reply.body)] {
                if let Some(x) = bc::xml_tag(&String::from_utf8_lossy(&cand), "nonce") {
                    nonce = Some(x.to_string());
                }
            }
        }
        let nonce = nonce.ok_or_else(|| anyhow!("camera sent no login nonce"))?;

        // Step 2: modern sign-in. Body is BC/XOR (not AES during login).
        let body_xml = modern_login_xml(user, &nonce, pass);
        let enc = bc::xor_crypt(0, body_xml.as_bytes());
        let h = Header {
            msg_id: bc::MSG_LOGIN, body_len: 0, channel: 0, stream: 0,
            msg_num: s.next_num(), status: 0, class: bc::CLASS_MODERN_OFS, payload_offset: Some(0),
        };
        bc::write_msg(&mut s.sock, &h, &enc).context("sending sign-in")?;
        let raw = s.collect(Duration::from_secs(6))?;
        let aes = bc::Aes::new(&nonce, pass);
        let mut ok = false;
        let mut login_status = None;
        // The sign-in's own answer said no (whatever else came with it).
        let mut login_refused = None;
        let mut cur = std::io::Cursor::new(raw);
        while let Ok(reply) = bc::read_msg(&mut cur) {
            if reply.header.msg_id == bc::MSG_LOGIN {
                login_status = Some(reply.header.status);
                // (0xddXX is the login upgrade's encryption answer, not a verdict.)
                if is_refusal_status(reply.header.status) && reply.header.status >> 8 != 0xdd {
                    login_refused = Some(reply.header.status);
                }
            }
            let off = reply.header.payload_offset.unwrap_or(0) as usize;
            let (e, p): (&[u8], &[u8]) = if off > 0 && off <= reply.body.len() {
                (&reply.body[..off], &reply.body[off..])
            } else {
                (&reply.body[..], &[])
            };
            let dec = |d: &[u8]| -> String {
                let x = String::from_utf8_lossy(&bc::xor_crypt(reply.header.channel as u32, d)).to_string();
                if x.contains('<') { x } else { String::from_utf8_lossy(&aes.decrypt(d)).to_string() }
            };
            let txt = format!("{}{}", dec(e), dec(p));
            if reply.header.msg_id == bc::MSG_LOGIN && (reply.header.status == 200 || txt.contains("DeviceInfo")) {
                ok = true;
                if s.login_xml.is_empty() {
                    s.login_xml = txt.chars().take(16 * 1024).collect();
                }
            } else if reply.header.status == 200 || txt.contains("DeviceInfo") {
                ok = true;
            }
            if txt.contains("batteryPercent") {
                s.battery = parse_battery(&txt);
            }
        }
        if let Some(st) = login_refused {
            return Err(SignInRefused(st).into());
        }
        if !ok {
            bail!("sign-in not accepted (no 200 / DeviceInfo{})", login_status.map(|st| format!("; status {st}")).unwrap_or_default());
        }
        // Encrypt from now on the way the camera chose: AES only if it said so.
        // Older firmware (Argus 2 0112) picks BC/XOR and cannot read AES
        // requests; Argus 2 0129 picks AES (0xdd02) and cannot read BC/XOR ones
        // (either answered Preview 400 or not at all).
        s.aes = chosen.is_aes().then_some(aes);
        s.enc = chosen;
        s.enc_code = enc_code;
        let kind = s.sock.kind();
        let label = s.enc_label();
        if chosen.is_aes() {
            info!("baichuan '{host}': signed in over {kind} ({label})");
        } else {
            // Accepted (older firmware such as the Argus 2's 0112 needs it).
            // Warned once per camera while AmberSight runs (a battery camera
            // wakes many times a day); the camera report says it every time.
            if first_plain_session(host) {
                let code = enc_code.map(|c| format!("0x{c:04x}")).unwrap_or_default();
                if unknown_code {
                    tracing::warn!("baichuan '{host}': signed in over {kind}; the camera answered with an encryption code not known here ({code}), so BC/XOR is used and its sessions are not AES-encrypted (use it on a trusted network only)");
                } else {
                    tracing::warn!("baichuan '{host}': signed in over {kind}; the camera chose BC/XOR ({code}), so its sessions are not AES-encrypted (use it on a trusted network only)");
                }
            } else {
                debug!("baichuan '{host}': signed in over {kind} ({label}, not AES)");
            }
        }
        Ok(s)
    }

    /// The session's encryption and the camera's code, e.g. "AES, 0xdd02".
    pub(super) fn enc_label(&self) -> String {
        match self.enc_code {
            Some(c) => format!("{}, 0x{c:04x}", self.enc.name()),
            None => self.enc.name().to_string(),
        }
    }

    /// XML (an extension, or an XML payload) through the session's cipher:
    /// AES in both AES modes, else BC/XOR keyed by `channel`.
    fn xml_crypt(&self, channel: u8, d: &[u8], encrypt: bool) -> Vec<u8> {
        if d.is_empty() {
            return Vec::new();
        }
        match &self.aes {
            Some(a) if encrypt => a.encrypt(d),
            Some(a) => a.decrypt(d),
            None => bc::xor_crypt(channel as u32, d),
        }
    }

    /// Read bytes until the transport is quiet for a moment (with every
    /// message in them whole) or closes. Reads are not capped at any size: a
    /// sign-in reply can be several KB (7.3 KB seen) and may come in pieces.
    fn collect(&mut self, total: Duration) -> anyhow::Result<Vec<u8>> {
        self.sock.set_read_timeout(Duration::from_millis(600));
        let mut raw = Vec::new();
        let mut buf = vec![0u8; 16384];
        let deadline = Instant::now() + total;
        while Instant::now() < deadline && raw.len() < 1 << 20 {
            match self.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => raw.extend_from_slice(&buf[..n]),
                Err(e) if is_wouldblock(&e) => {
                    if !raw.is_empty() && whole_messages(&raw) {
                        break;
                    }
                }
                Err(e) => return Err(e.into()),
            }
        }
        Ok(raw)
    }

    /// Split a message body into (decrypted extension, payload); see the probe
    /// for the AES/BC rules. `off == 0` means no extension, the whole body is
    /// payload (a mid-frame video continuation).
    pub(super) fn decode_msg(&self, header: &Header, body: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let off = header.payload_offset.unwrap_or(0) as usize;
        let (ext_enc, pay_enc): (&[u8], &[u8]) = if off <= body.len() {
            (&body[..off], &body[off..])
        } else {
            (&body[..], &[])
        };
        // The extension is XML; the payload is binary (media) unless a caller
        // decrypts it as XML itself (`reply_xml`, the clock read).
        let dec = |data: &[u8]| self.xml_crypt(header.channel, data, false);
        let ext = dec(ext_enc);
        let pay = decode_payload(self.enc, &ext, pay_enc, dec);
        (ext, pay)
    }

    fn start_preview(&mut self) -> anyhow::Result<()> {
        // Sub stream, official-client form: handle 256, stream byte 1.
        let xml = "<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n<body>\n<Preview version=\"1.1\">\n\
                   <channelId>0</channelId>\n<handle>256</handle>\n<streamType>subStream</streamType>\n</Preview>\n</body>\n";
        self.send_xml(bc::MSG_PREVIEW, 1, xml)
    }

    fn stop_preview(&mut self) -> anyhow::Result<()> {
        let xml = "<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n<body>\n<Preview version=\"1.1\">\n\
                   <channelId>0</channelId>\n<handle>0</handle>\n</Preview>\n</body>\n";
        self.send_xml(bc::MSG_PREVIEW_STOP, 0, xml)
    }

    pub(super) fn logout(&mut self) -> anyhow::Result<()> {
        let xml = "<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n<body>\n<LoginUser version=\"1.1\"/>\n</body>\n";
        self.send_xml(bc::MSG_LOGOUT, 0, xml)
    }

    #[allow(dead_code)] // kept for models that actually push motion (not Argus 2)
    fn subscribe_motion(&mut self) -> anyhow::Result<()> {
        self.send_modern(bc::MSG_MOTION_REQUEST, "", "")
    }

    fn request_battery(&mut self) -> anyhow::Result<()> {
        let ext = "<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n<Extension version=\"1.1\">\n<channelId>0</channelId>\n</Extension>\n";
        self.send_modern(bc::MSG_BATTERY, ext, "")
    }

    /// Stream the SD-card recording for [from, to] (camera local time) over
    /// cmd 143 and return the raw BcMedia bytes, until the camera's empty
    /// end-of-recording message, `limit`, or MAX_DOWNLOAD_BYTES. A camera
    /// still waking answers 400 at first: asked again a few times. Stopped
    /// early, the stream is ended with an empty cmd 144 and its answer awaited;
    /// without that the camera stops answering anything else on the session.
    /// `abort` cuts it short (live video is wanted: it comes first).
    fn download(&mut self, from: NaiveDateTime, to: NaiveDateTime, limit: Duration, max_bytes: usize, abort: &AtomicBool) -> Vec<u8> {
        let mut out = Vec::new();
        let until = Instant::now() + limit;
        let (mut buf, mut tmp) = (Vec::new(), [0u8; 16384]);
        let mut asks = 0;
        'ask: while asks < 4 && Instant::now() < until {
            asks += 1;
            if self.send_xml(bc::MSG_DOWNLOAD, 0, &download_xml(from, to)).is_err() {
                return out;
            }
            while Instant::now() < until && out.len() < max_bytes && !abort.load(Ordering::Relaxed) {
                match self.read(&mut tmp) {
                    Ok(0) => return out,
                    Ok(n) => buf.extend_from_slice(&tmp[..n]),
                    Err(e) if is_wouldblock(&e) => {}
                    Err(_) => return out,
                }
                loop {
                    match bc::parse_msg(&buf) {
                        Ok(Some((used, m))) => {
                            buf.drain(..used);
                            if m.header.msg_id == bc::MSG_KEEPALIVE {
                                let _ = self.ack_keepalive(m.header.channel, m.header.msg_num);
                                continue;
                            }
                            if m.header.msg_id != bc::MSG_DOWNLOAD {
                                continue;
                            }
                            if m.header.status == 400 && out.is_empty() {
                                // Waking, or nothing recorded then: ask again shortly.
                                std::thread::sleep(Duration::from_millis(1500));
                                continue 'ask;
                            }
                            if m.body.is_empty() {
                                return out; // end of the recording
                            }
                            let (_, pay) = self.decode_msg(&m.header, &m.body);
                            if pay.is_empty() {
                                if m.header.status != 200 {
                                    return out; // refused
                                }
                                continue; // a control reply, not media
                            }
                            out.extend_from_slice(&pay);
                        }
                        Ok(None) => break,
                        Err(_) => {
                            buf.clear();
                            break;
                        }
                    }
                }
            }
            // Out of time or room before the end: stop the stream properly.
            self.stop_download();
            return out;
        }
        out
    }

    /// The first recording in [from, to] (camera local time, within one day):
    /// ask cmd 143, read only its info header, then end the stream (cmd 144).
    /// A camera still waking answers 400: asked again a few times, then taken
    /// as nothing recorded then.
    fn first_clip(&mut self, from: NaiveDateTime, to: NaiveDateTime, abort: &AtomicBool) -> super::cardlist::Answer {
        use super::cardlist::Answer;
        let mut refused = 0;
        loop {
            if abort.load(Ordering::Relaxed) {
                return Answer::GaveWay;
            }
            if self.send_xml(bc::MSG_DOWNLOAD, 0, &download_xml(from, to)).is_err() {
                return Answer::Silent;
            }
            let until = Instant::now() + Duration::from_secs(12);
            let (mut buf, mut tmp, mut media) = (Vec::new(), [0u8; 16384], Vec::<u8>::new());
            let mut got: Option<Answer> = None;
            let mut was_refused = false;
            'read: while Instant::now() < until && !abort.load(Ordering::Relaxed) {
                match self.read(&mut tmp) {
                    Ok(0) => return Answer::Silent,
                    Ok(n) => buf.extend_from_slice(&tmp[..n]),
                    Err(e) if is_wouldblock(&e) => {}
                    Err(_) => return Answer::Silent,
                }
                loop {
                    match bc::parse_msg(&buf) {
                        Ok(Some((used, m))) => {
                            buf.drain(..used);
                            if m.header.msg_id == bc::MSG_KEEPALIVE {
                                let _ = self.ack_keepalive(m.header.channel, m.header.msg_num);
                                continue;
                            }
                            if m.header.msg_id != bc::MSG_DOWNLOAD {
                                continue;
                            }
                            if m.header.status == 400 && media.is_empty() {
                                was_refused = true;
                                break 'read;
                            }
                            if m.body.is_empty() {
                                // The end of the recording, with none in it.
                                return if media.is_empty() { Answer::Nothing } else { Answer::Silent };
                            }
                            let (_, pay) = self.decode_msg(&m.header, &m.body);
                            if pay.is_empty() {
                                if m.header.status != 200 {
                                    return Answer::Nothing; // refused
                                }
                                continue;
                            }
                            // (The header comes first: past this much it is not there.)
                            if media.len() < 64 * 1024 {
                                media.extend_from_slice(&pay);
                            }
                            if let Some((start, end)) = super::media::first_info_times(&media) {
                                got = Some(Answer::Clip { start, end });
                                break 'read;
                            }
                            if media.len() >= 64 * 1024 {
                                break 'read;
                            }
                        }
                        Ok(None) => break,
                        Err(_) => {
                            buf.clear();
                            break;
                        }
                    }
                }
            }
            if was_refused {
                refused += 1;
                if refused > 3 {
                    return Answer::Nothing;
                }
                std::thread::sleep(Duration::from_millis(1500));
                continue;
            }
            // Stop this stream before the next ask (also after a timeout).
            self.stop_download();
            return match got {
                Some(a) => a,
                None if abort.load(Ordering::Relaxed) => Answer::GaveWay,
                None => Answer::Silent,
            };
        }
    }

    /// End a cmd 143 stream early: an empty cmd 144, then wait (up to 3 s)

    /// for its answer, dropping the stream's tail meanwhile.
    fn stop_download(&mut self) {
        if self.send_modern(bc::MSG_DOWNLOAD_STOP, "", "").is_err() {
            return;
        }
        let until = Instant::now() + Duration::from_secs(3);
        let (mut buf, mut tmp) = (Vec::new(), [0u8; 16384]);
        while Instant::now() < until {
            match self.read(&mut tmp) {
                Ok(0) => return,
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
                Err(e) if is_wouldblock(&e) => {}
                Err(_) => return,
            }
            while let Ok(Some((used, m))) = bc::parse_msg(&buf) {
                buf.drain(..used);
                match m.header.msg_id {
                    bc::MSG_KEEPALIVE => {
                        let _ = self.ack_keepalive(m.header.channel, m.header.msg_num);
                    }
                    bc::MSG_DOWNLOAD_STOP => return,
                    _ => {}
                }
            }
        }
    }

    /// Ask the camera for its clock (cmd 104) and return its offset from UTC
    /// in seconds; `None` if it did not answer within 3 s.
    fn read_card_clock(&mut self) -> Option<i64> {
        self.send_modern(bc::MSG_GENERAL, "", "").ok()?;
        let until = Instant::now() + Duration::from_secs(3);
        let (mut buf, mut tmp) = (Vec::new(), [0u8; 16384]);
        while Instant::now() < until {
            match self.read(&mut tmp) {
                Ok(0) => return None,
                Ok(n) => buf.extend_from_slice(&tmp[..n]),
                Err(e) if is_wouldblock(&e) => {}
                Err(_) => return None,
            }
            while let Ok(Some((used, m))) = bc::parse_msg(&buf) {
                buf.drain(..used);
                if m.header.msg_id == bc::MSG_KEEPALIVE {
                    let _ = self.ack_keepalive(m.header.channel, m.header.msg_num);
                    continue;
                }
                if m.header.msg_id != bc::MSG_GENERAL || m.header.status != 200 {
                    continue;
                }
                // A plain XML reply: the whole body is encrypted, no extension.
                let (ext, _) = self.decode_msg(&m.header, &m.body);
                let xml = if ext.is_empty() {
                    self.xml_crypt(m.header.channel, &m.body, false)
                } else {
                    ext
                };
                let off = card_offset_s(&String::from_utf8_lossy(&xml), chrono::Utc::now().naive_utc());
                debug!("baichuan: camera clock (card) is UTC{:+?} s", off);
                return off;
            }
        }
        None
    }

    pub(super) fn ack_keepalive(&mut self, channel: u8, msg_num: u16) -> anyhow::Result<()> {
        let h = Header {
            msg_id: bc::MSG_KEEPALIVE, body_len: 0, channel, stream: 0, msg_num,
            status: 200, class: bc::CLASS_MODERN_OFS, payload_offset: Some(0),
        };
        bc::write_msg(&mut self.sock, &h, &[])
    }

    pub(super) fn send_modern(&mut self, msg_id: u32, ext_xml: &str, pay_xml: &str) -> anyhow::Result<()> {
        let ext = self.xml_crypt(0, ext_xml.as_bytes(), true);
        let pay = self.xml_crypt(0, pay_xml.as_bytes(), true);
        let mut body = ext.clone();
        body.extend_from_slice(&pay);
        let num = self.next_num();
        let h = Header {
            msg_id, body_len: 0, channel: 0, stream: 0, msg_num: num,
            status: 0, class: bc::CLASS_MODERN_OFS, payload_offset: Some(ext.len() as u32),
        };
        bc::write_msg(&mut self.sock, &h, &body)
    }

    pub(super) fn send_xml(&mut self, msg_id: u32, stream_code: u8, xml: &str) -> anyhow::Result<()> {
        let body = self.xml_crypt(0, xml.as_bytes(), true);
        let num = self.next_num();
        let h = Header {
            msg_id, body_len: 0, channel: 0, stream: stream_code, msg_num: num,
            status: 0, class: bc::CLASS_MODERN_OFS, payload_offset: Some(0),
        };
        bc::write_msg(&mut self.sock, &h, &body)
    }

    /// As `send_xml`, with the header's channel byte set (a hub's or
    /// recorder's channel; the XOR cipher is keyed by it too). Returns the
    /// message number: the camera answers with the same one.
    pub(super) fn send_xml_on(&mut self, msg_id: u32, channel: u8, stream_code: u8, xml: &str) -> anyhow::Result<u16> {
        let body = self.xml_crypt(channel, xml.as_bytes(), true);
        let num = self.next_num();
        let h = Header {
            msg_id, body_len: 0, channel, stream: stream_code, msg_num: num,
            status: 0, class: bc::CLASS_MODERN_OFS, payload_offset: Some(0),
        };
        bc::write_msg(&mut self.sock, &h, &body)?;
        Ok(num)
    }

    /// An extension XML and a payload on `channel`, both after one header
    /// (payload offset = the extension's length). The payload is encrypted
    /// like the extension when `encrypt_payload` (XML), else sent as is
    /// (binary media: talk sound is sent as is in every mode, as it always
    /// was in full AES). `num`: reuse a message number (a talk's audio), else
    /// a new one. Returns the message number.
    pub(super) fn send_ext_on(&mut self, msg_id: u32, channel: u8, num: Option<u16>, ext_xml: &str, payload: &[u8], encrypt_payload: bool) -> anyhow::Result<u16> {
        let enc = |d: &[u8]| self.xml_crypt(channel, d, true);
        let mut body = enc(ext_xml.as_bytes());
        let ext_len = body.len() as u32;
        if encrypt_payload && !payload.is_empty() {
            body.extend_from_slice(&enc(payload));
        } else {
            body.extend_from_slice(payload);
        }
        let num = num.unwrap_or_else(|| self.next_num());
        let h = Header {
            msg_id, body_len: 0, channel, stream: 0, msg_num: num,
            status: 0, class: bc::CLASS_MODERN_OFS, payload_offset: Some(ext_len),
        };
        bc::write_msg(&mut self.sock, &h, &body)?;
        Ok(num)
    }

    /// A keep-alive of our own (the camera answers it): keeps a quiet TCP
    /// session from being dropped, and shows the camera is still there.
    pub(super) fn send_keepalive(&mut self) -> anyhow::Result<()> {
        let num = self.next_num();
        let h = Header {
            msg_id: bc::MSG_KEEPALIVE, body_len: 0, channel: 0, stream: 0, msg_num: num,
            status: 0, class: bc::CLASS_MODERN_OFS, payload_offset: Some(0),
        };
        bc::write_msg(&mut self.sock, &h, &[])
    }

    /// A command with an extension and an XML body (each encrypted on its
    /// own, as the camera chose), on `channel`. `write`: one of the camera
    /// controls' writes (`bc::CONTROL_WRITES`), else a read-only message.
    /// Returns the message number (the camera answers with the same one).
    pub(super) fn send_parts(&mut self, msg_id: u32, channel: u8, ext_xml: &str, pay_xml: &str, write: bool) -> anyhow::Result<u16> {
        self.send_ctl(msg_id, channel, None, ext_xml, pay_xml.as_bytes(), false, write)
    }

    /// A control exchange's message: the extension and the payload, each
    /// encrypted on its own (an empty one stays empty), or the payload as is
    /// when `raw` (binary data). `num`: reuse a message number (the pieces of
    /// a sound sent to the camera), else a new one. `write`: one of
    /// `bc::CONTROL_WRITES`, else one of `bc::ALLOWED`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn send_ctl(&mut self, msg_id: u32, channel: u8, num: Option<u16>, ext_xml: &str, payload: &[u8], raw: bool, write: bool) -> anyhow::Result<u16> {
        let enc = |d: &[u8]| self.xml_crypt(channel, d, true);
        let ext = enc(ext_xml.as_bytes());
        let mut body = ext.clone();
        if raw {
            body.extend_from_slice(payload);
        } else {
            body.extend_from_slice(&enc(payload));
        }
        let num = num.unwrap_or_else(|| self.next_num());
        let h = Header { msg_id, body_len: 0, channel, stream: 0, msg_num: num, status: 0, class: bc::CLASS_MODERN_OFS, payload_offset: Some(ext.len() as u32) };
        if write {
            bc::write_control_msg(&mut self.sock, &h, &body)?;
        } else {
            bc::write_msg(&mut self.sock, &h, &body)?;
        }
        Ok(num)
    }

    /// An XML reply in the clear: its extension and its body (each encrypted on its own).
    pub(super) fn reply_xml(&self, header: &Header, body: &[u8]) -> String {
        let dec = |d: &[u8]| self.xml_crypt(header.channel, d, false);
        let off = (header.payload_offset.unwrap_or(0) as usize).min(body.len());
        let mut x = dec(&body[..off]);
        x.extend_from_slice(&dec(&body[off..]));
        String::from_utf8_lossy(&x).into_owned()
    }

    /// The camera told of a battery while signing in (battery cameras do).
    pub(super) fn has_battery(&self) -> bool {
        self.battery.is_some() || self.login_xml.contains("batteryPercent")
    }
}

/// The modern sign-in body: userName/password = MD5upper(value+nonce)[..31],
/// concatenated with no separator (the "-" form is only the AES key).
fn modern_login_xml(user: &str, nonce: &str, pass: &str) -> String {
    let user = bc::md5_31_upper(&format!("{user}{nonce}"));
    let pw = bc::md5_31_upper(&format!("{pass}{nonce}"));
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" ?>\n<body>\n<LoginUser version=\"1.1\">\n\
         <userName>{user}</userName>\n<password>{pw}</password>\n<userVer>1</userVer>\n</LoginUser>\n\
         <LoginNet version=\"1.1\">\n<type>LAN</type>\n<udpPort>0</udpPort>\n</LoginNet>\n</body>\n"
    )
}

#[cfg(test)]
mod clock_tests {
    use super::clock_offset_s;

    #[test]
    fn live_frame_times_survive_the_camera_counter_wrapping() {
        use super::next_ticks;
        use std::time::{Duration, Instant};
        let t = Instant::now();
        let after = |ms: u64| t + Duration::from_millis(ms);
        assert_eq!(next_ticks(-1, None, 123_456, t), (0, None));
        assert_eq!(next_ticks(0, Some((1_000_000, t)), 1_066_666, after(66)), (5_999, None));
        // Across the u32 wrap: 66 ms later, not 71 minutes earlier.
        assert_eq!(next_ticks(9_000, Some((u32::MAX - 33_000, t)), 33_000, after(66)), (9_000 + 66_001 * 9 / 100, None));
        // A normal step keeps the camera's time, however late it arrived (frames held up and then sent at once).
        assert_eq!(next_ticks(9_000, Some((0, t)), 66_000, after(5_000)), (9_000 + 5_940, None));
        assert_eq!(next_ticks(9_000, Some((5, t)), 5, after(66)).0, 15_000, "a stalled counter: one frame");
        // A counter reset or gone back (wraps to ~71 minutes): the time between the frames' arrival.
        assert_eq!(next_ticks(9_000, Some((5_000_000, t)), 1_000, after(66)).0, 15_000, "reset, frames steady: no gap");
        assert_eq!(next_ticks(9_000, Some((5_000_000, t)), 1_000, after(4_000)), (9_000 + 360_000, Some(4.0)), "reset after 4 s with no frames");
    }

    /// A Wi-Fi camera lost 16 s of video (its counter jumped 16 s) though the
    /// next frame came within 3 s: the recording keeps a 16 s gap, so what
    /// follows keeps its real time. (It once counted as one frame: every
    /// later frame was dated 16 s early, and event clips showed the wrong
    /// stretch.) Frames arriving with no gap at all are not a loss.
    #[test]
    fn lost_video_stays_a_gap_and_later_frames_keep_their_time() {
        use super::next_ticks;
        use std::time::{Duration, Instant};
        let t = Instant::now();
        let (ticks, lost) = next_ticks(90_000, Some((10_000_000, t)), 26_000_000, t + Duration::from_secs(3));
        assert_eq!(ticks, 90_000 + 16 * 90_000);
        assert_eq!(lost, Some(16.0));
        // No frames for 16 s and a counter that says so: the same gap.
        assert_eq!(next_ticks(0, Some((0, t)), 16_000_000, t + Duration::from_secs(16)), (16 * 90_000, Some(16.0)));
        // A frame 2.5 s on that arrived 2.5 s later: real, kept, reported.
        assert_eq!(next_ticks(0, Some((0, t)), 2_500_000, t + Duration::from_millis(2_500)), (225_000, Some(2.5)));
        // The counter alone jumped far (over MAX_LOST_US), frames steady: a reset, no gap.
        assert_eq!(next_ticks(0, Some((0, t)), 1_000_000_000, t + Duration::from_millis(66)), (6_000, None));
        // A reset just before the counter wraps reads as a few minutes forward, frames
        // steady: more than LOST_SLACK_US past their arrival, so not trusted, no gap.
        assert_eq!(next_ticks(0, Some((u32::MAX - 120_000_000, t)), 5_000, t + Duration::from_millis(66)), (6_000, None));
    }

    #[test]
    fn the_card_clock_comes_from_the_general_reply() {
        use super::card_offset_s;
        let d = |s: &str| chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S").unwrap();
        // An Argus 2 reply (older firmware, camera set to UTC-7).
        let xml = "<body>\n    <SystemGeneral version=\"1.1\">\n        <timeZone>25200</timeZone>\n        <osdFormat>MDY</osdFormat>\n        \
                   <timeFormat>1</timeFormat>\n        <year>2026</year>\n        <month>11</month>\n        <day>11</day>\n        \
                   <hour>16</hour>\n        <minute>26</minute>\n        <second>38</second>\n    </SystemGeneral>\n</body>\n";
        assert_eq!(card_offset_s(xml, d("2026-11-11 23:26:36")), Some(-7 * 3600 + 2), "clock fields, drift included");
        assert_eq!(card_offset_s("<timeZone>21600</timeZone>", d("2026-11-11 23:26:36")), Some(-6 * 3600), "zone only");
        assert_eq!(card_offset_s("<x/>", d("2026-11-11 23:26:36")), None);
    }

    #[test]
    fn the_camera_clock_offset_includes_zone_and_drift() {
        let d = |s: &str| chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S").unwrap();
        // A camera on UTC-7 read at 19:27:09 UTC, its clock 2 s fast.
        assert_eq!(clock_offset_s(d("2026-11-11 12:27:11"), d("2026-11-11 19:27:09")), -7 * 3600 + 2);
    }
}

#[cfg(test)]
mod download_tests {
    use super::download_xml;

    #[test]
    fn the_download_request_has_both_times_unpadded() {
        let d = |s: &str| chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S").unwrap();
        let x = download_xml(d("2026-11-11 09:05:07"), d("2026-11-11 09:05:37"));
        assert!(x.contains("<FileInfoList version=\"1.1\">") && x.contains("<streamType>mainStream</streamType>"));
        let start = x.split("<startTime>").nth(1).unwrap().split("</startTime>").next().unwrap();
        assert!(start.contains("<year>2026</year>") && start.contains("<hour>9</hour>") && start.contains("<minute>5</minute>") && start.contains("<second>7</second>"), "{start}");
        assert!(x.contains("<endTime>") && x.contains("<second>37</second>"));
    }
}

#[cfg(test)]
mod encryption_tests {
    use super::{session_enc, Enc};

    #[test]
    fn the_session_uses_the_encryption_the_camera_chose() {
        assert_eq!(session_enc(0xdd12), Some(Ok(Enc::FullAes)), "newer firmware: full AES");
        assert_eq!(session_enc(0xdd02), Some(Ok(Enc::Aes)), "Argus 2 0129: AES on the XML only");
        assert_eq!(session_enc(0xdd01), Some(Ok(Enc::Xor)), "Argus 2 0112: BC/XOR, no AES");
        assert_eq!(session_enc(0xdd00), Some(Ok(Enc::Xor)), "0xdd00 stays BC/XOR, as before");
        assert_eq!(session_enc(0xdd03), Some(Err(0xdd03)), "a code not known here");
        assert_eq!(session_enc(0xddff), Some(Err(0xddff)));
        assert_eq!(session_enc(200), None, "not the login-upgrade reply");
        assert_eq!(session_enc(0xdc12), None);
        assert!(Enc::Aes.is_aes() && Enc::FullAes.is_aes() && !Enc::Xor.is_aes());
    }

    #[test]
    fn the_not_aes_warning_is_given_once_per_camera() {
        use super::first_plain_session;
        assert!(first_plain_session("192.0.2.77"));
        assert!(!first_plain_session("192.0.2.77"), "a later wake of the same camera");
        assert!(first_plain_session("192.0.2.78"), "another camera");
    }
}

#[cfg(test)]
mod payload_tests {
    use super::{decode_payload, Enc};

    // A stand-in cipher: flip every byte.
    fn flip(d: &[u8]) -> Vec<u8> {
        d.iter().map(|b| !b).collect()
    }

    #[test]
    fn only_the_first_encrypt_len_bytes_are_decrypted_and_the_rest_is_kept() {
        let plain: Vec<u8> = (0..8192u32).map(|i| (i % 251) as u8).collect();
        let mut wire = flip(&plain[..37]);
        wire.extend_from_slice(&plain[37..]);
        let ext = b"<Extension><encryptLen>37</encryptLen></Extension>";
        assert_eq!(decode_payload(Enc::FullAes, ext, &wire, flip), plain, "all 8192 bytes, first 37 decrypted");
        assert_eq!(decode_payload(Enc::Xor, ext, &wire, flip), plain, "BC/XOR as before");
    }

    #[test]
    fn no_encrypt_len_means_plain_and_a_large_one_decrypts_everything() {
        let data = vec![7u8; 100];
        assert_eq!(decode_payload(Enc::FullAes, b"<Extension></Extension>", &data, flip), data);
        let ext = b"<Extension><encryptLen>4096</encryptLen></Extension>";
        assert_eq!(decode_payload(Enc::FullAes, ext, &flip(&data), flip), data, "n past the end is capped");
    }

    #[test]
    fn in_aes_mode_binary_payloads_are_plain_even_with_encrypt_len() {
        // 0xdd02 (Argus 2 0129): only the XML is AES; media is sent as is.
        let plain: Vec<u8> = (0..4096u32).map(|i| (i % 251) as u8).collect();
        let ext = b"<Extension><encryptLen>37</encryptLen></Extension>";
        assert_eq!(decode_payload(Enc::Aes, ext, &plain, flip), plain, "left alone");
        // The same bytes in full AES: the first 37 are taken as encrypted.
        let full = decode_payload(Enc::FullAes, ext, &plain, flip);
        assert_eq!((&full[..37], &full[37..]), (&flip(&plain[..37])[..], &plain[37..]));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_motion_maps_status_and_ai() {
        let xml = "<status>MD</status><AItype>people</AItype>";
        let evs = parse_motion(xml);
        let active: Vec<(MotionKind, bool)> = evs
            .iter()
            .map(|e| match e {
                CamEvent::Motion { kind, active } => (*kind, *active),
                _ => unreachable!(),
            })
            .collect();
        assert!(active.contains(&(MotionKind::Motion, true)));
        assert!(active.contains(&(MotionKind::Person, true)));
        assert!(active.contains(&(MotionKind::Vehicle, false)));
        assert!(active.contains(&(MotionKind::Animal, false)));
    }

    #[test]
    fn parse_motion_none_is_all_inactive() {
        for e in parse_motion("<status>none</status><AItype>none</AItype>") {
            assert!(matches!(e, CamEvent::Motion { active: false, .. }));
        }
    }

    #[test]
    fn parse_battery_reads_fields() {
        let xml = "<batteryPercent>89</batteryPercent><chargeStatus>charging</chargeStatus>\
                   <adapterStatus>solarPanel</adapterStatus><voltage>3845</voltage><temperature>16</temperature>";
        let b = parse_battery(xml).unwrap();
        assert_eq!(b.percent, 89);
        assert!(b.charging);
        assert_eq!(b.adapter, "solarPanel");
        assert_eq!((b.voltage_mv, b.temp_c), (3845, 16));
    }

    #[test]
    fn login_xml_has_hashed_credentials() {
        let xml = modern_login_xml("admin", "nonce123", "secret");
        assert!(xml.contains("<userName>") && xml.contains("<password>"));
        assert!(!xml.contains("secret"), "the password never appears in the clear");
    }
}
