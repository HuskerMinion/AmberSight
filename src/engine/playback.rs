//! Playback of indexed recordings: timeline coverage, windows assembled into
//! one MP4, and full-resolution stills.

use super::*;
use crate::db::{Db, SegmentRow};
use crate::ingest::splice::{SourceSegment, VirtualClip};
use std::io::Write;
use std::path::PathBuf;

/// Segments whose gap is at most this are drawn as one span.
pub const SPAN_GAP_MS: i64 = 1500;
/// Longest window `/api/playback` assembles.
pub const MAX_WINDOW_MS: i64 = 2 * 60 * 60 * 1000;
/// Fast playback: longest window per request, and the clip's frame spacing.
pub const MAX_TRICK_WINDOW_MS: i64 = 24 * 60 * 60 * 1000;
/// When retention last moved or deleted recordings: planned clips older
/// than that may point at files that are gone, so they are planned again.
static LAST_MOVE: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

/// Retention moved or deleted recordings.
pub fn recordings_moved() {
    *LAST_MOVE.lock().unwrap() = Some(std::time::Instant::now());
}

/// A cached clip still good: under a minute old and planned after the last move.
fn fresh(at: &std::time::Instant) -> bool {
    at.elapsed() < std::time::Duration::from_secs(60) && LAST_MOVE.lock().unwrap().is_none_or(|m| *at > m)
}

/// What the AI saw in each frame: (time ms, objects).
pub type TrackFrames = Vec<(i64, Vec<crate::ai::Detection>)>;

/// The AI track of an event is made in parts this long (see Engine::event_track).
pub const TRACK_PART_MS: i64 = 5000;
/// The stretch of recording an event's AI track covers: from 2 s before the
/// event to 2 s after, at most 3 minutes (ms since the epoch).
pub fn track_window(start_s: i64, end_s: i64) -> (i64, i64) {
    let from = start_s * 1000 - 2000;
    (from, (end_s * 1000 + 2000).min(from + 180_000))
}
/// Longest window one reversed clip covers (it is decoded whole in memory).
pub const MAX_REVERSE_WINDOW_MS: i64 = 10_000;
/// Reversed clips are scaled down to at most this wide (memory, speed).
const REVERSE_MAX_WIDTH: u32 = 960;
pub const TRICK_FRAME_MS: u32 = 100;

/// Merge `[start, end]` intervals (any order) whose gap is <= `gap_ms`.
pub fn merge_spans(mut spans: Vec<(i64, i64)>, gap_ms: i64) -> Vec<(i64, i64)> {
    spans.sort_unstable();
    let mut out: Vec<(i64, i64)> = Vec::new();
    for (s, e) in spans {
        match out.last_mut() {
            Some(last) if s - last.1 <= gap_ms => last.1 = last.1.max(e),
            _ => out.push((s, e)),
        }
    }
    out
}

/// Coverage of a camera's recordings within [from_ms, to_ms].
#[derive(Debug, serde::Serialize)]
pub struct Coverage {
    pub camera: String,
    pub spans: Vec<(i64, i64)>,
    /// The parts of `spans` filled in from the camera's own card.
    pub card_spans: Vec<(i64, i64)>,
    pub segments: usize,
    pub bytes: i64,
}

pub fn coverage(db: &Db, camera: &str, from_ms: i64, to_ms: i64) -> anyhow::Result<Coverage> {
    let rows = db.segments_overlapping(&slug(camera), from_ms, to_ms)?;
    let spans = rows.iter().map(|r| (r.start_ms.max(from_ms), r.end_ms.min(to_ms))).collect();
    let card = rows.iter().filter(|r| super::card_fill::is_card_piece(&r.path)).map(|r| (r.start_ms.max(from_ms), r.end_ms.min(to_ms))).collect();
    Ok(Coverage {
        camera: camera.to_string(),
        spans: merge_spans(spans, SPAN_GAP_MS),
        card_spans: merge_spans(card, SPAN_GAP_MS),
        segments: rows.len(),
        bytes: rows.iter().map(|r| r.bytes).sum(),
    })
}

/// Recordings in the native format, which play straight from the files.
pub fn is_native_kind(kind: &str) -> bool {
    matches!(kind, "continuous" | "triggered" | "sub")
}

/// Recordings playback, fast playback, filmstrips, time-lapses and event
/// clips read straight from the files: the native format, and the
/// main-stream files of the ffmpeg pipeline ("legacy"), which its recorders
/// write as fragmented MP4 that plays the same way. (A camera on ffmpeg
/// still gets each event's clip joined into a file of its own, see
/// `clip.rs`.) A plain MP4 from an older ffmpeg recorder cannot be read
/// that way: [`sources_q`] leaves those out (the sub stream, where it was
/// recorded, plays that time instead).
pub fn is_playable_kind(kind: &str) -> bool {
    is_native_kind(kind) || kind == "legacy"
}

/// A camera's recordings that play straight from the files over [from_ms, to_ms], for clips;
/// the sub stream's are marked low quality (used only where nothing else
/// was recorded). `resolve` maps an index row to its file.
pub fn sources(db: &Db, camera_slug: &str, from_ms: i64, to_ms: i64, resolve: impl Fn(&SegmentRow) -> PathBuf) -> anyhow::Result<Vec<SourceSegment>> {
    sources_q(db, camera_slug, from_ms, to_ms, false, resolve)
}

/// As [`sources`]; with `small`, the other way round: the sub stream is
/// preferred wherever it was recorded (data saver on a phone).
pub fn sources_q(
    db: &Db,
    camera_slug: &str,
    from_ms: i64,
    to_ms: i64,
    small: bool,
    resolve: impl Fn(&SegmentRow) -> PathBuf,
) -> anyhow::Result<Vec<SourceSegment>> {
    let mut rows: Vec<SegmentRow> = db.segments_overlapping(camera_slug, from_ms, to_ms)?.into_iter().filter(|r| is_playable_kind(&r.kind)).collect();
    // A main-stream file of the ffmpeg pipeline counts only when it can be played from the file
    // (fragmented, as current recorders write it): a plain MP4 from an older recorder would be
    // passed over when opened, and must not hide the sub-stream copy of that time below. That
    // only matters where the sub stream was recorded too, so only those files are looked at
    // (elsewhere a plain one is passed over when opened, as any unreadable recording is), and
    // only those that may be from an older recorder (see `Db::fragmented_since_ms`).
    if rows.iter().any(|r| r.kind == "legacy") && rows.iter().any(|r| r.kind == "sub") {
        let subs = merged_spans(rows.iter().filter(|r| r.kind == "sub").map(|r| (r.start_ms, r.end_ms)), 0);
        let since = db.fragmented_since_ms();
        rows.retain(|r| r.kind != "legacy" || !legacy_needs_a_look(r, since) || !overlaps(&subs, r.start_ms, r.end_ms) || crate::ingest::splice::plays_from_file(&resolve(r)));
    }
    let small = small && rows.iter().any(|r| r.kind == "sub");
    // The other stream's files are only kept where they fill a gap in the
    // preferred one (each file costs disk seeks; where both were recorded
    // the other copy would never be shown).
    if rows.iter().any(|r| r.kind == "sub") && rows.iter().any(|r| r.kind != "sub") {
        let merged = merged_spans(rows.iter().filter(|r| (r.kind == "sub") == small).map(|r| (r.start_ms, r.end_ms)), SPAN_GAP_MS);
        let covered = |a: i64, b: i64| {
            let i = merged.partition_point(|m| m.0 <= a);
            i > 0 && merged[i - 1].1 >= b
        };
        // (Only the part inside the window counts.)
        rows.retain(|r| (r.kind == "sub") == small || !covered(r.start_ms.max(from_ms), r.end_ms.min(to_ms)));
    }
    Ok(rows
        .into_iter()
        .map(|r| {
            let sub = r.kind == "sub";
            SourceSegment { path: resolve(&r), start_ms: r.start_ms, end_ms: r.end_ms, low: if small { !sub } else { sub }, sub }
        })
        .collect())
}

/// `spans` sorted and merged where they touch or are at most `gap` apart.
fn merged_spans(spans: impl Iterator<Item = (i64, i64)>, gap: i64) -> Vec<(i64, i64)> {
    let mut spans: Vec<(i64, i64)> = spans.collect();
    spans.sort_unstable();
    let mut merged: Vec<(i64, i64)> = Vec::new();
    for (a, b) in spans {
        match merged.last_mut() {
            Some(m) if a <= m.1 + gap => m.1 = m.1.max(b),
            _ => merged.push((a, b)),
        }
    }
    merged
}

/// Whether [a, b) overlaps one of the sorted, merged `spans`.
fn overlaps(spans: &[(i64, i64)], a: i64, b: i64) -> bool {
    // The first span ending after `a`: it overlaps when it starts before `b`.
    let i = spans.partition_point(|s| s.1 <= a);
    spans.get(i).is_some_and(|s| s.0 < b)
}

/// A legacy recording smaller than this is looked at whenever it was made: an ffmpeg recorder
/// stopped mid-file leaves one with no fragment in it.
const LEGACY_TINY_BYTES: i64 = 4096;

/// Whether a main-stream recording of the ffmpeg pipeline may not play from the file: one that
/// started before `fragmented_since` (it may be a plain MP4 from an older recorder), or a tiny one.
fn legacy_needs_a_look(r: &SegmentRow, fragmented_since: i64) -> bool {
    r.start_ms < fragmented_since || r.bytes < LEGACY_TINY_BYTES
}

/// The longest an event can run (s): bounds the lookup for the clip holding a moment.
const EVENT_MAX_SECS: i64 = 2 * 3600;

/// An event's saved clip file that holds part of a window playback could not
/// assemble from recordings: the file and the stretch it shows (ms).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventClipAt {
    pub path: PathBuf,
    pub start_ms: i64,
    pub end_ms: i64,
}

/// The saved event clip that shows [from_ms, to_ms] (the one holding
/// `from_ms`, else the first that starts inside the window), for a window
/// with no recordings playback can read: plain MP4 from an older ffmpeg
/// recorder (current ones are read straight from the file, see
/// [`is_playable_kind`]); each event's video was joined into a clip file,
/// so that file is what there is to play. The clip starts
/// where the first recording joined into it starts (as the index has it);
/// with none left, at the event's pre-roll. The end is where the last of
/// those recordings ends: it can overstate what the clip file really holds
/// (the file is not opened to measure it). `pre`/`post`: the camera's
/// pre- and post-roll (s). `file`: an event id's clip file.
pub fn event_clip_at(db: &Db, camera: &str, from_ms: i64, to_ms: i64, pre: i64, post: i64, file: impl Fn(&str) -> PathBuf) -> anyhow::Result<Option<EventClipAt>> {
    // The clip that holds `from_ms` is the latest event starting at or
    // before it; the first one inside the window is the earliest starting
    // after it. Two small lookups, bounded by the longest event.
    let from_s = from_ms.div_euclid(1000);
    let to_s = to_ms.div_euclid(1000);
    let mut events = db.clip_events_starting(camera, from_s + pre - EVENT_MAX_SECS - 60, from_s + pre, from_s - post, true, 5)?;
    events.extend(db.clip_events_starting(camera, from_s + pre + 1, to_s + pre + 60, 0, false, 5)?);
    let cam = slug(camera);
    let mut best: Option<EventClipAt> = None;
    for ev in events {
        let path = file(&ev.id);
        if !path.is_file() {
            continue;
        }
        let (start_ms, end_ms) = clip_file_span(db, &cam, &path, ev.start, ev.end, pre, post)?;
        if end_ms <= from_ms || start_ms >= to_ms {
            continue;
        }
        let c = EventClipAt { path, start_ms, end_ms };
        let holds = |x: &EventClipAt| x.start_ms <= from_ms;
        best = match best {
            None => Some(c),
            // One holding `from_ms` wins (the latest such start); else the earliest.
            Some(o) if holds(&c) && (!holds(&o) || c.start_ms > o.start_ms) => Some(c),
            Some(o) if !holds(&c) && !holds(&o) && c.start_ms < o.start_ms => Some(c),
            Some(o) => Some(o),
        };
    }
    Ok(best)
}

/// The stretch (epoch ms) a saved event clip file shows: the start saved
/// beside it (".start", written by build_clip) and the file's own length;
/// for older clips, the main-stream recordings over the event and its rolls
/// (`ev_start`/`ev_end` s, `pre`/`post` s), placed from their end by the
/// file's length.
fn clip_file_span(db: &Db, cam: &str, path: &std::path::Path, ev_start: i64, ev_end: i64, pre: i64, post: i64) -> anyhow::Result<(i64, i64)> {
    let (a, b) = ((ev_start - pre) * 1000, (ev_end + post) * 1000);
    // The start saved beside it and the file's own length: all that is
    // needed (no database).
    let len = mp4_duration_ms(path);
    let saved = std::fs::read_to_string(path.with_extension("start")).ok().and_then(|t| t.trim().parse::<i64>().ok());
    if let (Some(s), Some(d)) = (saved, len) {
        return Ok((s, s + d));
    }
    // What build_clip joined: the main-stream recordings over the window.
    let rows: Vec<SegmentRow> = db.segments_overlapping(cam, a, b)?.into_iter().filter(|r| r.kind != "sub").collect();
    let (mut start_ms, end_ms) = if rows.is_empty() {
        (a, b)
    } else {
        (rows.iter().map(|r| r.start_ms).min().unwrap_or(a), rows.iter().map(|r| r.end_ms).max().unwrap_or(b))
    };
    // The rows overlapping the event are not always what was joined: the
    // index lags when the clip is made, so it can hold a later subset.
    // The file knows its own length; the start it was joined from is
    // saved beside it (".start", written by build_clip).
    match (saved, len) {
        (Some(s), None) => start_ms = s,
        // Older clips: no saved start. The joined recordings end where
        // the rows end; the file's length places its start from there.
        (None, Some(d)) if d < end_ms - start_ms => start_ms = end_ms - d,
        _ => {}
    }
    Ok((start_ms, end_ms))
}

/// The length (ms) an MP4 file says it has (its mvhd box, found by walking
/// the top-level boxes; the moov box is often last). None when unreadable.
pub fn mp4_duration_ms(path: &std::path::Path) -> Option<i64> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let mut pos = 0u64;
    while pos + 8 <= len {
        f.seek(SeekFrom::Start(pos)).ok()?;
        let mut h = [0u8; 16];
        let n = f.read(&mut h).ok()?;
        if n < 8 {
            return None;
        }
        let mut size = u32::from_be_bytes(h[0..4].try_into().ok()?) as u64;
        let mut head = 8u64;
        if size == 1 && n >= 16 {
            size = u64::from_be_bytes(h[8..16].try_into().ok()?);
            head = 16;
        } else if size == 0 {
            size = len - pos;
        }
        if size < head {
            return None;
        }
        if &h[4..8] == b"moov" {
            // Inside moov: boxes in a row until mvhd.
            let end = (pos + size).min(len);
            let mut q = pos + head;
            while q + 8 <= end {
                f.seek(SeekFrom::Start(q)).ok()?;
                let mut b = [0u8; 8 + 32];
                let got = f.read(&mut b).ok()?;
                if got < 8 {
                    return None;
                }
                let bs = u32::from_be_bytes(b[0..4].try_into().ok()?) as u64;
                if &b[4..8] == b"mvhd" && got >= 8 + 24 {
                    let v = b[8];
                    let (scale, dur) = if v == 1 {
                        if got < 8 + 32 {
                            return None;
                        }
                        (u32::from_be_bytes(b[28..32].try_into().ok()?) as u64, u64::from_be_bytes(b[32..40].try_into().ok()?))
                    } else {
                        (u32::from_be_bytes(b[20..24].try_into().ok()?) as u64, u32::from_be_bytes(b[24..28].try_into().ok()?) as u64)
                    };
                    return (scale > 0).then(|| (dur.saturating_mul(1000) / scale) as i64);
                }
                if bs < 8 {
                    return None;
                }
                q += bs;
            }
            return None;
        }
        pos += size;
    }
    None
}

/// Plan a clip over [from_ms, to_ms] from the recordings that play straight
/// from the files ([`is_playable_kind`]).
pub fn window_clip(
    db: &Db,
    camera: &str,
    from_ms: i64,
    to_ms: i64,
    resolve: impl Fn(&SegmentRow) -> PathBuf,
) -> anyhow::Result<Option<VirtualClip>> {
    VirtualClip::plan(&sources(db, &slug(camera), from_ms, to_ms, resolve)?, from_ms, to_ms)
}

/// A normal-speed playback window's clip (`small`: the sub stream preferred),
/// exactly as `earlier` when it was planned before and that can still be
/// made (see `VirtualClip::plan_like`). Also: how many recordings were looked at.
pub fn window_clip_like(
    db: &Db,
    camera_slug: &str,
    from_ms: i64,
    to_ms: i64,
    small: bool,
    earlier: Option<crate::ingest::splice::Layout>,
    resolve: impl Fn(&SegmentRow) -> PathBuf,
) -> anyhow::Result<(Option<VirtualClip>, usize)> {
    let segs = sources_q(db, camera_slug, from_ms, to_ms, small, &resolve)?;
    let again = match earlier {
        // Made from the other stream than the one preferred (it was all there
        // was then): its recordings are looked up as the preferred ones, or
        // they could be left out now that both are there.
        Some(e) if e.sub != (small && segs.iter().any(|s| s.sub)) => {
            let theirs = sources_q(db, camera_slug, from_ms, to_ms, e.sub, &resolve)?;
            VirtualClip::plan_again(&theirs, from_ms, to_ms, e)?
        }
        Some(e) => VirtualClip::plan_again(&segs, from_ms, to_ms, e)?,
        None => None,
    };
    let clip = match again {
        Some(c) => Some(c),
        None => VirtualClip::plan(&segs, from_ms, to_ms)?,
    };
    Ok((clip, segs.len()))
}

/// Decode one frame of `clip` at `offset_s` seconds into a JPEG with ffmpeg,
/// optionally scaled to `width` pixels wide. `pre`: filters on the picture
/// as recorded, before the scaling (the camera's text; empty: none).
fn extract_jpeg(clip: VirtualClip, offset_s: f64, width: Option<u32>, pre: &str) -> anyhow::Result<Vec<u8>> {
    use std::process::Stdio;
    let mut cmd = crate::child::ffmpeg();
    cmd.args(["-hide_banner", "-loglevel", "error", "-i", "-"]).args(["-ss", &format!("{offset_s:.3}")]);
    let vf = crate::picture_text::chain(pre, &width.map(|w| format!("scale={w}:-2")).unwrap_or_default());
    if !vf.is_empty() {
        cmd.args(["-vf", &vf]);
    }
    let mut child = cmd
        .args(["-frames:v", "1", "-f", "image2pipe", "-c:v", "mjpeg", "-q:v", if width.is_some() { "5" } else { "3" }, "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| anyhow::anyhow!("cannot run ffmpeg: {e}"))?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    // Feed from a thread so a full stdout pipe cannot deadlock us.
    let feeder = std::thread::spawn(move || {
        let len = clip.len();
        let mut pos = 0;
        while pos < len {
            let end = (pos + (1 << 20)).min(len);
            match clip.read_range(pos, end) {
                Ok(b) if stdin.write_all(&b).is_ok() => pos = end,
                _ => break, // ffmpeg closed its input (it has its frame) or read error
            }
        }
    });
    let out = child.wait_with_output()?;
    let _ = feeder.join();
    if out.stdout.is_empty() {
        anyhow::bail!("ffmpeg produced no image");
    }
    Ok(out.stdout)
}

/// Frame at `at_ms` from a clip that starts at the preceding keyframe.
/// `vf`: filters for the picture (the camera's text; empty: none).
pub fn still_jpeg(
    db: &Db,
    camera: &str,
    at_ms: i64,
    vf: &str,
    resolve: impl Fn(&SegmentRow) -> PathBuf,
) -> anyhow::Result<Option<Vec<u8>>> {
    let Some(clip) = window_clip(db, camera, at_ms, at_ms + 1000, resolve)? else { return Ok(None) };
    let offset = ((at_ms - clip.start_ms) as f64 / 1000.0).max(0.0);
    extract_jpeg(clip, offset, None, vf).map(Some)
}

/// A filmstrip: small pictures of a camera across [from, to] in one JPEG
/// grid, for scrubbing a timeline without asking for each moment.
pub struct Filmstrip {
    pub jpeg: Vec<u8>,
    /// Wall-clock time of each picture (ms), in grid order.
    pub times: Vec<i64>,
    pub cols: u32,
    pub w: u32,
    pub h: u32,
}

/// At most this many filmstrips are made at once (each is an ffmpeg run).
const FILMSTRIP_JOBS: usize = 2;

/// Playback windows being prepared now. Filmstrips (nice to have) wait while
/// any are: on a hard disk both compete for the same seeks, and a click on
/// the timeline must not wait behind fifteen filmstrips.
pub static PLAYBACK_BUSY: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// When a playback window was last asked for (epoch s): background disk
/// work (filling the layout index) waits while someone is watching.
pub static LAST_PLAYBACK: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

/// Note that someone is watching recordings now.
pub fn playback_now() {
    LAST_PLAYBACK.store(chrono::Utc::now().timestamp(), std::sync::atomic::Ordering::Relaxed);
}

fn yield_to_playback() {
    use std::sync::atomic::Ordering;
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while PLAYBACK_BUSY.load(Ordering::Relaxed) > 0 && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(40));
    }
}
pub const MAX_FILMSTRIP_FRAMES: u32 = 240;
/// A filmstrip goes on over at most this many changes of codec settings.
const MAX_FILMSTRIP_CLIPS: usize = 16;
const MAX_FILMSTRIP_STEP_MS: i64 = 2 * 3600 * 1000;

/// One picture every `step_ms` (keyframes only, the sub stream when there
/// is one), `w` pixels wide (16:9 cells), laid out 12 to a row.
#[allow(clippy::too_many_arguments)]
pub fn filmstrip(
    db: &Db,
    camera: &str,
    from_ms: i64,
    step_ms: i64,
    n: u32,
    w: u32,
    resolve: impl Fn(&SegmentRow) -> PathBuf,
) -> anyhow::Result<Option<Filmstrip>> {
    use std::sync::{Mutex, OnceLock};
    type Key = (String, i64, i64, u32, u32);
    static CACHE: OnceLock<Mutex<std::collections::VecDeque<(Key, std::sync::Arc<Filmstrip>)>>> = OnceLock::new();
    static JOBS: Gate = Gate::new(FILMSTRIP_JOBS);
    let n = n.clamp(1, MAX_FILMSTRIP_FRAMES);
    let w = (w.clamp(64, 320) / 2) * 2;
    let h = ((w * 9 / 16) / 2) * 2;
    // At most a picture every two hours (a strip covers 20 days at most).
    let step_ms = step_ms.clamp(1000, MAX_FILMSTRIP_STEP_MS);
    let from_ms = from_ms.clamp(0, Utc::now().timestamp_millis() + 86_400_000);
    let to_ms = from_ms + step_ms * n as i64;
    let cam = slug(camera);
    let key = (cam.clone(), from_ms, step_ms, n, w);
    let cache = CACHE.get_or_init(Default::default);
    // Spans still being recorded change; only cache what is over.
    let settled = to_ms < Utc::now().timestamp_millis() - 120_000;
    if let Some((_, f)) = cache.lock().unwrap().iter().find(|(k, _)| *k == key) {
        return Ok(Some(Filmstrip { jpeg: f.jpeg.clone(), times: f.times.clone(), cols: f.cols, w: f.w, h: f.h }));
    }
    // Strips are a nice-to-have: a few at a time, and none while a timeline
    // click is being served; busy for long means "not now".
    let Some(_slot) = JOBS.enter(std::time::Duration::from_secs(10)) else { anyhow::bail!("busy") };
    yield_to_playback();
    // The sub stream where recorded: cheap to decode, and the same files a
    // click on the timeline opens first (so they are already read). Only the
    // recording at each step is opened, however wide the strip.
    let all = sources_q(db, &cam, from_ms, to_ms, true, resolve)?;
    let segs = one_per_step(&all, from_ms, step_ms, n);
    const FRAME_MS: u32 = 100;
    let speed = ((step_ms as f64) / FRAME_MS as f64).round().max(1.0) as u32;
    // A clip ends where a recording with other codec settings takes over (a
    // camera whose stream settings changed, by day and night or by hand):
    // the strip goes on with the next clip from there, as playback does, or
    // it would stop there and leave the rest of a long view without pictures.
    let mut clips: Vec<VirtualClip> = Vec::new();
    let mut start = from_ms;
    while clips.len() < MAX_FILMSTRIP_CLIPS {
        // (After a hand-over, only the recordings from there on.)
        let rest: Vec<SourceSegment> = if clips.is_empty() { segs.clone() } else { segs.iter().filter(|s| s.end_ms > start).cloned().collect() };
        let Some(clip) = VirtualClip::plan_trick(&rest, start, to_ms, speed, FRAME_MS)? else { break };
        // (Never a moment already in the strip, nor going back.)
        let last = clips.last().and_then(|c| c.frame_times.last().copied());
        if clip.frame_times.first().is_none_or(|&t| last.is_some_and(|l| t <= l)) {
            break;
        }
        let next = clip.handover_ms.filter(|&t| t > start && t < to_ms);
        clips.push(clip);
        match next {
            Some(t) if clips.len() == MAX_FILMSTRIP_CLIPS => tracing::info!("filmstrip: {camera}: stream settings changed more than {MAX_FILMSTRIP_CLIPS} times; no pictures after {}", chrono::DateTime::from_timestamp_millis(t).map(|d| d.to_rfc3339()).unwrap_or_default()),
            Some(t) => start = t,
            None => break,
        }
    }
    if clips.is_empty() {
        return Ok(None);
    }
    yield_to_playback();
    let cell = format!("scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2");
    let tile = |k: u32| {
        let cols = k.min(12);
        (cols, format!("tile={cols}x{}", k.div_ceil(cols)))
    };
    let (times, cols, jpeg) = if clips.len() == 1 {
        let clip = clips.pop().unwrap();
        let times = clip.frame_times.clone();
        let (cols, t) = tile(times.len() as u32);
        let jpeg = run_ffmpeg_jpeg(clip, &format!("{cell},{t}"))?;
        (times, cols, jpeg)
    } else {
        // Each clip's pictures one by one (a clip's codec settings are its
        // own), all in one pixel format (a grid of mixed ones comes out black
        // after the change), then all of them in one grid.
        let cell = format!("{cell},format=yuvj420p");
        let mut times = Vec::new();
        let mut cells: Vec<Vec<u8>> = Vec::new();
        for clip in clips {
            let want = clip.frame_times.clone();
            // A clip whose pictures cannot be made: the strip keeps those
            // before it (as it did when it stopped at the change).
            let out = match run_ffmpeg_pictures(clip, &cell) {
                Ok(out) => out,
                Err(e) if !cells.is_empty() => {
                    tracing::info!("filmstrip: {camera}: no pictures after a change of stream settings: {e:#}");
                    break;
                }
                Err(e) => return Err(e),
            };
            let (pics, _) = whole_jpegs(&out);
            // (One picture per keyframe; should ffmpeg give fewer, the times
            // stay with the pictures there are.)
            let k = pics.len().min(want.len());
            times.extend_from_slice(&want[..k]);
            cells.extend(pics[..k].iter().map(|p| p.to_vec()));
        }
        if cells.is_empty() {
            return Ok(None);
        }
        let k = (cells.len() as u32).min(MAX_FILMSTRIP_FRAMES);
        times.truncate(k as usize);
        cells.truncate(k as usize);
        let (cols, t) = tile(k);
        (times, cols, tile_jpegs(&cells, &t)?)
    };
    if times.is_empty() {
        return Ok(None);
    }
    let f = Filmstrip { jpeg, times, cols, w, h };
    if settled {
        let mut c = cache.lock().unwrap();
        if c.len() >= 64 {
            c.pop_front();
        }
        c.push_back((key, std::sync::Arc::new(Filmstrip { jpeg: f.jpeg.clone(), times: f.times.clone(), cols, w, h })));
    }
    Ok(Some(f))
}

/// The recordings (in time order) that hold each step's moment, or the
/// first one starting within that step: one per step at most.
fn one_per_step(segs: &[SourceSegment], from_ms: i64, step_ms: i64, n: u32) -> Vec<SourceSegment> {
    let mut sorted: Vec<&SourceSegment> = segs.iter().collect();
    sorted.sort_by_key(|s| s.start_ms);
    let mut out: Vec<SourceSegment> = Vec::new();
    for i in 0..n as i64 {
        let t = from_ms + i * step_ms;
        // The last recording starting at or before t (it may hold t), else
        // the first one starting before the next step.
        let k = sorted.partition_point(|s| s.start_ms <= t);
        let pick = if k > 0 { Some(sorted[k - 1]) } else { None }
            .filter(|s| k == sorted.len() || t - s.start_ms < 2 * 3600 * 1000)
            .or_else(|| sorted.get(k).copied().filter(|s| s.start_ms < t + step_ms));
        if let Some(s) = pick {
            if !out.iter().any(|o| o.path == s.path) {
                out.push(s.clone());
            }
        }
    }
    out.sort_by_key(|s| s.start_ms);
    out
}

/// At most `max` callers at once; others wait up to a limit, then give up.
pub(crate) struct Gate {
    busy: std::sync::Mutex<usize>,
    cv: std::sync::Condvar,
    max: usize,
}

pub(crate) struct GateSlot<'a>(&'a Gate);

impl Drop for GateSlot<'_> {
    fn drop(&mut self) {
        *self.0.busy.lock().unwrap() -= 1;
        self.0.cv.notify_one();
    }
}

impl Gate {
    pub(crate) const fn new(max: usize) -> Self {
        Gate { busy: std::sync::Mutex::new(0), cv: std::sync::Condvar::new(), max }
    }

    pub(crate) fn enter(&self, wait: std::time::Duration) -> Option<GateSlot<'_>> {
        let until = std::time::Instant::now() + wait;
        let mut busy = self.busy.lock().unwrap();
        while *busy >= self.max {
            let left = until.checked_duration_since(std::time::Instant::now())?;
            busy = self.cv.wait_timeout(busy, left).unwrap().0;
        }
        *busy += 1;
        Some(GateSlot(self))
    }

    /// As `enter`, but gives up as soon as `cancelled` says so (the
    /// browser no longer waits for the result).
    pub(crate) fn enter_unless(&self, wait: std::time::Duration, cancelled: &dyn Fn() -> bool) -> Option<GateSlot<'_>> {
        let until = std::time::Instant::now() + wait;
        let mut busy = self.busy.lock().unwrap();
        while *busy >= self.max {
            if cancelled() {
                return None;
            }
            let left = until.checked_duration_since(std::time::Instant::now())?;
            busy = self.cv.wait_timeout(busy, left.min(std::time::Duration::from_millis(200))).unwrap().0;
        }
        *busy += 1;
        Some(GateSlot(self))
    }
}

/// Feed `clip` to ffmpeg with filter `vf` and return the single JPEG it makes.
fn run_ffmpeg_jpeg(clip: VirtualClip, vf: &str) -> anyhow::Result<Vec<u8>> {
    run_ffmpeg_out(clip, &[], &["-vf", vf, "-frames:v", "1", "-f", "image2pipe", "-c:v", "mjpeg", "-q:v", "6", "-"])
}

/// Feed `clip` to ffmpeg with filter `vf` and return a JPEG of every picture,
/// one after another (split with [`whole_jpegs`]).
/// (Each frame once, never dropped or doubled: one picture per time.)
fn run_ffmpeg_pictures(clip: VirtualClip, vf: &str) -> anyhow::Result<Vec<u8>> {
    let [m, pass] = crate::ffmpeg_bin::passthrough_args();
    run_ffmpeg_out(clip, &[], &["-an", "-vf", vf, m, pass, "-f", "image2pipe", "-c:v", "mjpeg", "-q:v", "3", "-"])
}

/// Pictures of one size (JPEGs) through filter `vf` (a tile), into one JPEG.
fn tile_jpegs(pics: &[Vec<u8>], vf: &str) -> anyhow::Result<Vec<u8>> {
    let bytes: Vec<u8> = pics.concat();
    run_ffmpeg_out(VirtualClip::from_bytes(bytes, 0, 0, false), &["-f", "jpeg_pipe"], &["-vf", vf, "-frames:v", "1", "-f", "image2pipe", "-c:v", "mjpeg", "-q:v", "6", "-"])
        .map_err(|e| anyhow::anyhow!("filmstrip grid: {e}"))
}

/// Feed `clip` to ffmpeg (`input`: the input's format, if it must be named;
/// `out`: the arguments after the input) and return what it writes.
fn run_ffmpeg_out(clip: VirtualClip, input: &[&str], out: &[&str]) -> anyhow::Result<Vec<u8>> {
    use std::process::Stdio;
    let mut child = crate::child::ffmpeg()
        .args(["-hide_banner", "-loglevel", "error"])
        .args(input)
        .args(["-i", "-"])
        .args(out)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| anyhow::anyhow!("cannot run ffmpeg: {e}"))?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    let feeder = std::thread::spawn(move || {
        let len = clip.len();
        let mut pos = 0;
        while pos < len {
            let end = (pos + (1 << 20)).min(len);
            match clip.read_range(pos, end) {
                Ok(b) if stdin.write_all(&b).is_ok() => pos = end,
                _ => break,
            }
        }
    });
    let out = child.wait_with_output()?;
    let _ = feeder.join();
    if out.stdout.is_empty() {
        anyhow::bail!("ffmpeg made no picture: {}", String::from_utf8_lossy(&out.stderr).lines().next().unwrap_or(""));
    }
    Ok(out.stdout)
}

/// Feed `clip` to ffmpeg and return it reversed, as an MP4 that starts
/// playing at once (index at the front), video only. Stops ffmpeg (with an
/// error) once `cancelled` says so: nobody is waiting for the result.
fn run_ffmpeg_reverse(clip: VirtualClip, cancelled: &dyn Fn() -> bool) -> anyhow::Result<Vec<u8>> {
    use std::process::Stdio;
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let tmp = std::env::temp_dir().join(format!("ambersight-rev-{}-{}.mp4", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    struct Gone(PathBuf);
    impl Drop for Gone {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let _gone = Gone(tmp.clone());
    let vf = format!("scale='min({REVERSE_MAX_WIDTH},iw)':-2,reverse");
    let mut child = crate::child::ffmpeg()
        .args(["-hide_banner", "-loglevel", "error", "-i", "-", "-an", "-vf", &vf])
        .args(["-c:v", "libx264", "-preset", "ultrafast", "-tune", "fastdecode", "-crf", "26", "-g", "30", "-pix_fmt", "yuv420p"])
        .args(["-movflags", "+faststart", "-f", "mp4", "-y"])
        .arg(&tmp)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| anyhow::anyhow!("cannot run ffmpeg: {e}"))?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    let feeder = std::thread::spawn(move || {
        let len = clip.len();
        let mut pos = 0;
        while pos < len {
            let end = (pos + (1 << 20)).min(len);
            match clip.read_range(pos, end) {
                Ok(b) if stdin.write_all(&b).is_ok() => pos = end,
                _ => break,
            }
        }
    });
    // (Its messages are read on the side so it never stalls on a full pipe.)
    let mut stderr = child.stderr.take().expect("piped stderr");
    let errors = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = std::io::Read::read_to_end(&mut stderr, &mut b);
        b
    });
    // Wait for ffmpeg, checking every 50 ms that someone still wants it.
    let status = loop {
        if let Some(st) = child.try_wait()? {
            break st;
        }
        if cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            let _ = feeder.join();
            let _ = errors.join();
            anyhow::bail!("canceled");
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    let _ = feeder.join();
    let err = errors.join().unwrap_or_default();
    let bytes = std::fs::read(&tmp).unwrap_or_default();
    if !status.success() || bytes.is_empty() {
        anyhow::bail!("ffmpeg could not reverse the clip: {}", String::from_utf8_lossy(&err).lines().next().unwrap_or(""));
    }
    Ok(bytes)
}

/// Feed `clip` to ffmpeg and hand each of `fps` JPEG frames a second (at
/// most `width` wide) to `each` as soon as it is decoded (the AI works on one
/// while the next decodes). Decoding on the graphics card where it can
/// (Windows D3D11, which also works for a service), else on the CPU.
/// Returns how many frames there were.
fn run_ffmpeg_frames(clip: VirtualClip, fps: u32, width: u32, each: &mut dyn FnMut(usize, &[u8]) -> anyhow::Result<()>) -> anyhow::Result<usize> {
    #[cfg(windows)]
    {
        use std::sync::atomic::{AtomicBool, Ordering};
        static HW_BROKEN: AtomicBool = AtomicBool::new(false);
        if !HW_BROKEN.load(Ordering::Relaxed) {
            match ffmpeg_frames(clip.clone(), fps, width, true, each) {
                Ok(n) => return Ok(n),
                // (Only a start that made nothing: frames already handed on
                // cannot be taken back.)
                Err(e) if e.to_string().starts_with("ffmpeg made no frames") => {
                    tracing::info!("AI track: decoding on the graphics card failed ({e:#}); using the CPU from now on");
                    HW_BROKEN.store(true, Ordering::Relaxed);
                }
                Err(e) => return Err(e),
            }
        }
    }
    ffmpeg_frames(clip, fps, width, false, each)
}

/// Decode `clip` into `fps` JPEGs a second (at most `width` wide), each handed
/// to `each` as it comes (an error from `each` stops it and is returned).
pub(crate) fn clip_frames(clip: VirtualClip, fps: u32, width: u32, each: &mut dyn FnMut(usize, &[u8]) -> anyhow::Result<()>) -> anyhow::Result<usize> {
    run_ffmpeg_frames(clip, fps, width, each)
}

fn ffmpeg_frames(clip: VirtualClip, fps: u32, width: u32, hw: bool, each: &mut dyn FnMut(usize, &[u8]) -> anyhow::Result<()>) -> anyhow::Result<usize> {
    use std::io::Read;
    use std::process::Stdio;
    let vf = format!("fps={fps},scale='min({width},iw)':-2");
    let hwargs: &[&str] = if hw { &["-hwaccel", "d3d11va"] } else { &[] };
    let mut child = crate::child::ffmpeg()
        .args(["-hide_banner", "-loglevel", "error"])
        .args(hwargs)
        .args(["-i", "-", "-an", "-vf", &vf, "-f", "image2pipe", "-c:v", "mjpeg", "-q:v", "5", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| anyhow::anyhow!("cannot run ffmpeg: {e}"))?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    let feeder = std::thread::spawn(move || {
        let len = clip.len();
        let mut pos = 0;
        while pos < len {
            let end = (pos + (1 << 20)).min(len);
            match clip.read_range(pos, end) {
                Ok(b) if stdin.write_all(&b).is_ok() => pos = end,
                _ => break,
            }
        }
    });
    let mut stderr = child.stderr.take().expect("piped stderr");
    let errs = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        s
    });
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = vec![0u8; 256 * 1024];
    let mut n = 0usize;
    let mut failed = None;
    loop {
        let got = match stdout.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(k) => k,
        };
        buf.extend_from_slice(&chunk[..got]);
        // Hand on every whole picture in the buffer.
        let (pics, used) = whole_jpegs(&buf);
        for p in pics {
            if let Err(e) = each(n, p) {
                failed = Some(e);
                break;
            }
            n += 1;
        }
        buf.drain(..used);
        if failed.is_some() {
            let _ = child.kill();
            break;
        }
    }
    let _ = child.wait();
    let _ = feeder.join();
    let err = errs.join().unwrap_or_default();
    if let Some(e) = failed {
        return Err(e);
    }
    if n == 0 {
        anyhow::bail!("ffmpeg made no frames: {}", err.lines().next().unwrap_or(""));
    }
    Ok(n)
}

/// The whole JPEGs at the start of `b` (ffmpeg image2pipe output) and how
/// many bytes they take: each runs from a start marker (FF D8) to an end
/// marker (FF D9); inside the data an FF byte is always followed by 00 or a
/// marker, so FF D9 only ends a picture.
fn whole_jpegs(b: &[u8]) -> (Vec<&[u8]>, usize) {
    let mut out = Vec::new();
    let mut i = 0;
    let mut used = 0;
    while i + 1 < b.len() {
        if b[i] == 0xFF && b[i + 1] == 0xD8 {
            let mut j = i + 2;
            while j + 1 < b.len() && !(b[j] == 0xFF && b[j + 1] == 0xD9) {
                j += 1;
            }
            if j + 1 >= b.len() {
                break;
            }
            out.push(&b[i..j + 2]);
            i = j + 2;
            used = i;
        } else {
            i += 1;
            used = i;
        }
    }
    (out, used)
}


/// Widest preview `/api/preview` makes.
pub const MAX_PREVIEW_WIDTH: u32 = 640;

/// A small picture for hovering or dragging along a timeline: the keyframe
/// at or before `at_ms` (no decoding up to the exact moment), from the sub
/// stream when it was recorded (much cheaper to decode), `width` wide.
/// Returns the picture and the keyframe's time.
pub fn preview_jpeg(
    db: &Db,
    camera: &str,
    at_ms: i64,
    width: u32,
    resolve: impl Fn(&SegmentRow) -> PathBuf,
) -> anyhow::Result<Option<(Vec<u8>, i64)>> {
    use std::sync::{Mutex, OnceLock};
    type Entry = ((String, i64, u32), Vec<u8>);
    static CACHE: OnceLock<Mutex<std::collections::VecDeque<Entry>>> = OnceLock::new();
    const CACHE_LEN: usize = 400;
    static PREVIEWS: Gate = Gate::new(3);
    let width = width.clamp(64, MAX_PREVIEW_WIDTH);
    let at_ms = at_ms.clamp(0, Utc::now().timestamp_millis());
    let cam = slug(camera);
    let segs = sources_q(db, &cam, at_ms, at_ms + 1000, true, resolve)?;
    let Some(clip) = VirtualClip::plan_trick(&segs, at_ms, at_ms + 1000, 1, 100)? else { return Ok(None) };
    let key = (cam, clip.start_ms, width);
    let cache = CACHE.get_or_init(Default::default);
    if let Some((_, jpeg)) = cache.lock().unwrap().iter().find(|(k, _)| *k == key) {
        return Ok(Some((jpeg.clone(), clip.start_ms)));
    }
    let start = clip.start_ms;
    // Each one is an ffmpeg run: a few at a time.
    let Some(_slot) = PREVIEWS.enter(std::time::Duration::from_secs(5)) else { anyhow::bail!("busy") };
    let jpeg = extract_jpeg(clip, 0.0, Some(width), "")?;
    let mut c = cache.lock().unwrap();
    if c.len() >= CACHE_LEN {
        c.pop_front();
    }
    c.push_back((key, jpeg.clone()));
    Ok(Some((jpeg, start)))
}

impl Engine {
    pub fn recording_coverage(&self, camera: &str, from_ms: i64, to_ms: i64) -> anyhow::Result<Coverage> {
        coverage(&self.db, camera, from_ms, to_ms)
    }

    /// See [`event_clip_at`]: the camera's saved event clip for a window
    /// playback could not assemble from recordings.
    pub fn event_clip_at(&self, camera: &str, from_ms: i64, to_ms: i64) -> anyhow::Result<Option<EventClipAt>> {
        let (pre, post) = {
            let m = self.config.lock().unwrap().motion_for(camera);
            (m.pre_roll as i64, m.post_roll as i64)
        };
        event_clip_at(&self.db, camera, from_ms, to_ms, pre, post, |id| self.clip_file_path(id))
    }

    /// Where an event's saved clip file starts (epoch ms), for its
    /// x-clip-start-ms and the clock burned into it: the start saved beside
    /// it, else from the recordings joined into it, else the event's start
    /// less the pre-roll. None: no such event. (The server asks
    /// [`Engine::clip_span_ms`] with the event it has already read.)
    #[cfg(test)]
    pub(crate) fn clip_file_start_ms(&self, id: &str) -> Option<i64> {
        let ev = self.db.get_event(id).ok().flatten()?;
        Some(self.clip_span_ms(&ev).0)
    }

    /// The stretch (epoch ms) an event's clip shows: its saved file's (see
    /// [`Engine::clip_file_start_ms`]), else the recordings over the event
    /// and its rolls; if those cannot be read, the event less its pre-roll
    /// to its end plus its post-roll.
    pub(crate) fn clip_span_ms(&self, ev: &Event) -> (i64, i64) {
        let (pre, post) = {
            let m = self.config.lock().unwrap().motion_for(&ev.camera);
            (m.pre_roll as i64, m.post_roll as i64)
        };
        let end = ev.end.max(ev.start);
        let path = self.clip_file_path(&ev.id);
        clip_file_span(&self.db, &slug(&ev.camera), &path, ev.start, end, pre, post).unwrap_or(((ev.start - pre) * 1000, (end + post) * 1000))
    }

    /// Names of all configured cameras.
    pub fn camera_names(&self) -> Vec<String> {
        self.config.lock().unwrap().cameras.iter().map(|c| c.name.clone()).collect()
    }

    /// `small`: the sub stream wherever it was recorded (data saver).
    /// Kept for a minute: a player asks for the same window several times
    /// (where it starts, then byte ranges as it plays).
    pub fn playback_clip(&self, camera: &str, from_ms: i64, to_ms: i64, small: bool) -> anyhow::Result<Option<VirtualClip>> {
        use std::sync::{Mutex, OnceLock};
        type Key = (String, i64, i64, bool);
        static CACHE: OnceLock<Mutex<Vec<(Key, std::time::Instant, VirtualClip)>>> = OnceLock::new();
        let cache = CACHE.get_or_init(Default::default);
        let key = (camera.to_string(), from_ms, to_ms, small);
        {
            let mut c = cache.lock().unwrap();
            c.retain(|(_, at, _)| fresh(at));
            if let Some((_, _, clip)) = c.iter().find(|(k, _, _)| *k == key) {
                return Ok(Some(clip.clone()));
            }
        }
        let t0 = std::time::Instant::now();
        struct Busy;
        impl Drop for Busy {
            fn drop(&mut self) {
                PLAYBACK_BUSY.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
            }
        }
        PLAYBACK_BUSY.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let _busy = Busy;
        // How this window's clip was laid out when it was last planned (its
        // end, stream and size; kept for half an hour after its last use): a
        // browser still playing it asks for more byte ranges, and since then
        // the window may have grown (still being recorded) or the other
        // stream's recording of it may have arrived. Planned like before, it
        // is the very same bytes; the browser asks for what came after from
        // its end. (The clip cache below is short and small: with many
        // cameras on the timeline a window is often planned again.)
        type Layouts = Mutex<std::collections::VecDeque<(Key, crate::ingest::splice::Layout, std::time::Instant)>>;
        static LAYOUTS: OnceLock<Layouts> = OnceLock::new();
        const LAYOUT_KEEP: std::time::Duration = std::time::Duration::from_secs(30 * 60);
        let layouts = LAYOUTS.get_or_init(Default::default);
        let earlier = {
            let mut l = layouts.lock().unwrap();
            l.retain(|(_, _, at)| at.elapsed() < LAYOUT_KEEP);
            l.iter().find(|(k, _, _)| *k == key).map(|(_, lay, _)| *lay)
        };
        let (clip, segs) = window_clip_like(&self.db, &slug(camera), from_ms, to_ms, small, earlier, |r| self.segment_path(r))?;
        let took = t0.elapsed();
        if took > std::time::Duration::from_secs(1) {
            info!("playback: {camera}: {} recordings took {} ms to open", segs, took.as_millis());
        }
        if let Some(c) = &clip {
            {
                let mut l = layouts.lock().unwrap();
                l.retain(|(k, _, _)| *k != key);
                if l.len() >= 256 {
                    l.pop_front();
                }
                l.push_back((key.clone(), c.layout(), std::time::Instant::now()));
            }
            let mut cc = cache.lock().unwrap();
            if cc.len() >= 32 {
                cc.remove(0);
            }
            cc.push((key, std::time::Instant::now(), c.clone()));
        }
        Ok(clip)
    }

    /// The window [from_ms, to_ms] played backwards: browsers cannot play
    /// video in reverse, so ffmpeg decodes the window (the sub stream where
    /// it was recorded, scaled down) and encodes it in reverse order. The
    /// clip's time 0 is the window's end (`end_ms`). Kept for a minute.
    /// `cancelled`: the browser gave up on it; then ffmpeg is not started
    /// (or is stopped) and an error comes back.
    pub fn reverse_clip(&self, camera: &str, from_ms: i64, to_ms: i64, cancelled: &dyn Fn() -> bool) -> anyhow::Result<Option<VirtualClip>> {
        use std::sync::{Mutex, OnceLock};
        type Key = (String, i64, i64);
        static CACHE: OnceLock<Mutex<Vec<(Key, std::time::Instant, VirtualClip)>>> = OnceLock::new();
        static JOBS: Gate = Gate::new(2);
        let to_ms = to_ms.min(from_ms + MAX_REVERSE_WINDOW_MS);
        let cache = CACHE.get_or_init(Default::default);
        let key = (camera.to_string(), from_ms, to_ms);
        {
            let mut c = cache.lock().unwrap();
            c.retain(|(_, at, _)| fresh(at));
            if let Some((_, _, clip)) = c.iter().find(|(k, _, _)| *k == key) {
                return Ok(Some(clip.clone()));
            }
        }
        let Some(fwd) = self.playback_clip(camera, from_ms, to_ms, true)? else { return Ok(None) };
        let Some(_slot) = JOBS.enter_unless(std::time::Duration::from_secs(15), cancelled) else {
            anyhow::bail!(if cancelled() { "canceled" } else { "busy" })
        };
        if cancelled() {
            anyhow::bail!("canceled");
        }
        let (start, end, sub) = (fwd.start_ms, fwd.end_ms, fwd.sub);
        let t0 = std::time::Instant::now();
        let bytes = run_ffmpeg_reverse(fwd, cancelled)?;
        if t0.elapsed() > std::time::Duration::from_millis(700) {
            info!("playback: {camera}: reversing {} s took {} ms{}", (end - start) / 1000, t0.elapsed().as_millis(), if sub { " (sub stream)" } else { "" });
        }
        let clip = VirtualClip::from_bytes(bytes, start, end, sub);
        let mut c = cache.lock().unwrap();
        if c.len() >= 16 {
            c.remove(0);
        }
        c.push((key, std::time::Instant::now(), clip.clone()));
        Ok(Some(clip))
    }

    /// What the AI sees through part `part` (TRACK_PART_MS long) of an
    /// event's recording, 3 frames a second (the AI's own checks stop once it
    /// has confirmed the event, so they cover only its first moments):
    /// (parts in the event, (time ms, objects) per frame). In parts so the
    /// moment being watched is ready in a second or two. Kept in memory for
    /// the most recent. Stops (error "canceled") as soon as `cancelled`
    /// says the browser no longer waits: while queued behind another part,
    /// and between frames, so a viewer jumping from alert to alert does not
    /// leave the card working on the ones already left.
    pub fn event_track(&self, id: &str, part: u32, cancelled: &dyn Fn() -> bool) -> anyhow::Result<Option<(u32, TrackFrames)>> {
        use std::sync::{Arc, Mutex, OnceLock};
        type Track = Arc<(u32, TrackFrames)>;
        type Cache = Mutex<std::collections::VecDeque<((String, u32), Track)>>;
        static CACHE: OnceLock<Cache> = OnceLock::new();
        static JOBS: Gate = Gate::new(1);
        const FPS: i64 = 3;
        let cache = CACHE.get_or_init(Default::default);
        let key = (id.to_string(), part);
        let cached = || cache.lock().unwrap().iter().find(|(k, _)| *k == key).map(|(_, t)| (t.0, t.1.clone()));
        // (The event first: one deleted by hand is not answered from the cache.)
        let Some(ev) = self.db.get_event(id)? else { return Ok(None) };
        if let Some(t) = cached() {
            return Ok(Some(t));
        }
        let (from, to) = track_window(ev.start, ev.end);
        let parts = ((to - from + TRACK_PART_MS - 1) / TRACK_PART_MS) as u32;
        if part >= parts {
            return Ok(Some((parts, Vec::new())));
        }
        let (pf, pt) = (from + part as i64 * TRACK_PART_MS, (from + (part as i64 + 1) * TRACK_PART_MS).min(to));
        let Some(_slot) = JOBS.enter_unless(std::time::Duration::from_secs(30), cancelled) else {
            anyhow::bail!(if cancelled() { "canceled" } else { "busy" })
        };
        if cancelled() {
            anyhow::bail!("canceled");
        }
        // (Another request may have made it while this one waited.)
        if let Some(t) = cached() {
            return Ok(Some(t));
        }
        // On a graphics card: the full-resolution recording, looked at whole
        // and in tiles (people far away are a few pixels once the picture
        // is scaled to the model's input). Else the sub stream, whole.
        let tiled = self.detector().filter(|d| d.gpu_name().is_some());
        let Some(clip) = self.playback_clip(&ev.camera, pf, pt, tiled.is_none())? else { return Ok(Some((parts, Vec::new()))) };
        let start = clip.start_ms;
        let t0 = std::time::Instant::now();
        let mut out = Vec::new();
        let mut ai_time = std::time::Duration::ZERO;
        run_ffmpeg_frames(clip, FPS as u32, if tiled.is_some() { 1920 } else { 640 }, &mut |n, jpeg| {
            if cancelled() {
                anyhow::bail!("canceled");
            }
            // The clip starts at the keyframe before the part: only its own frames.
            let t = start + (n as i64 * 1000) / FPS;
            if t < pf || t >= pt {
                return Ok(());
            }
            let a = std::time::Instant::now();
            let seen = match &tiled {
                Some(_) => {
                    let img = image::load_from_memory(jpeg).map_err(|e| anyhow::anyhow!("frame: {e}"))?.to_rgb8();
                    self.ai_detect_tiled(&img, 0.3)?
                }
                None => self.ai_detect(jpeg, 0.3)?,
            };
            ai_time += a.elapsed();
            out.push((t, seen));
            Ok(())
        })?;
        if t0.elapsed() > std::time::Duration::from_secs(3) {
            info!(
                "AI track: {}: part {part}: {} frames took {} ms (AI {} ms){}",
                ev.camera,
                out.len(),
                t0.elapsed().as_millis(),
                ai_time.as_millis(),
                if tiled.is_some() { ", full resolution, tiled" } else { "" }
            );
        }
        let t: Track = Arc::new((parts, out));
        let mut c = cache.lock().unwrap();
        if c.len() >= 400 {
            c.pop_front();
        }
        c.push_back((key, t.clone()));
        Ok(Some((t.0, t.1.clone())))
    }

    /// Keyframe-only fast-playback clip (see `VirtualClip::plan_trick`). Planned
    /// clips are kept for a minute: the browser asks for many byte ranges.
    pub fn trick_clip(&self, camera: &str, from_ms: i64, to_ms: i64, speed: u32, frame_ms: u32, small: bool, cancelled: &dyn Fn() -> bool) -> anyhow::Result<Option<VirtualClip>> {
        use std::sync::{Mutex, OnceLock};
        type Key = (String, i64, i64, u32, u32, bool);
        static CACHE: OnceLock<Mutex<Vec<(Key, std::time::Instant, VirtualClip)>>> = OnceLock::new();
        let cache = CACHE.get_or_init(Default::default);
        let key = (camera.to_string(), from_ms, to_ms, speed, frame_ms, small);
        {
            let mut c = cache.lock().unwrap();
            c.retain(|(_, at, _)| fresh(at));
            if let Some((_, _, clip)) = c.iter().find(|(k, _, _)| *k == key) {
                return Ok(Some(clip.clone()));
            }
        }
        let t0 = std::time::Instant::now();
        let st0 = crate::ingest::splice::LOAD_STATS.get();
        let segs = sources_q(&self.db, &slug(camera), from_ms, to_ms, small, |r| self.segment_path(r))?;
        let listed = t0.elapsed();
        let clip = VirtualClip::plan_trick_until(&segs, from_ms, to_ms, speed, frame_ms, cancelled)?;
        let took = t0.elapsed();
        if took > std::time::Duration::from_millis(500) {
            let st = crate::ingest::splice::LOAD_STATS.get();
            info!(
                "playback: {camera}: fast clip ({speed}x, {frame_ms} ms a picture, {} recordings) took {} ms (finding them {} ms; all cameras meanwhile: {} from the index in {} ms, {} read from disk in {} ms)",
                segs.len(),
                took.as_millis(),
                listed.as_millis(),
                st.0 - st0.0,
                st.1 - st0.1,
                st.2 - st0.2,
                st.3 - st0.3
            );
        }
        if let Some(c) = &clip {
            let mut cc = cache.lock().unwrap();
            if cc.len() >= 16 {
                cc.remove(0);
            }
            cc.push((key, std::time::Instant::now(), c.clone()));
        }
        Ok(clip)
    }

    /// The keyframe on screen at `at_ms` (fast playback shows these one by
    /// one, as fast as they arrive). `small`: the sub stream where recorded.
    pub fn picture_at(&self, camera: &str, at_ms: i64, small: bool) -> anyhow::Result<Option<crate::ingest::splice::KeyPicture>> {
        let segs = sources_q(&self.db, &slug(camera), at_ms.saturating_sub(20_000), at_ms.saturating_add(1), small, |r| self.segment_path(r))?;
        crate::ingest::splice::key_picture(&segs, at_ms)
    }

    /// The settings of the camera called `camera` (its name, else its
    /// folder name), for the text burned into the pictures and downloads
    /// made of it. None: no such camera any more.
    pub(crate) fn picture_cfg(&self, camera: &str) -> Option<CameraConfig> {
        let config = self.config.lock().unwrap();
        let s = crate::config::slug(camera);
        config.cameras.iter().find(|c| c.name == camera).or_else(|| config.cameras.iter().find(|c| crate::config::slug(&c.name) == s)).cloned()
    }

    pub fn filmstrip(&self, camera: &str, from_ms: i64, step_ms: i64, n: u32, w: u32) -> anyhow::Result<Option<Filmstrip>> {
        filmstrip(&self.db, camera, from_ms, step_ms, n, w, |r| self.segment_path(r))
    }

    pub fn preview_at(&self, camera: &str, at_ms: i64, width: u32) -> anyhow::Result<Option<(Vec<u8>, i64)>> {
        preview_jpeg(&self.db, camera, at_ms, width, |r| self.segment_path(r))
    }

    /// A full-size picture of the recording at `at_ms`: the camera's text
    /// burned in with that moment's time.
    pub fn still_at(&self, camera: &str, at_ms: i64) -> anyhow::Result<Option<Vec<u8>>> {
        let vf = self.picture_cfg(camera).and_then(|c| crate::picture_text::text_filter(&c, crate::picture_text::Clock::At(at_ms))).unwrap_or_default();
        still_jpeg(&self.db, camera, at_ms, &vf, |r| self.segment_path(r))
    }

    /// As [`Engine::still_at`] without the text: for AI and text reading
    /// (plates, faces), which must not read the camera's own text as part
    /// of the picture.
    pub fn still_plain_at(&self, camera: &str, at_ms: i64) -> anyhow::Result<Option<Vec<u8>>> {
        still_jpeg(&self.db, camera, at_ms, "", |r| self.segment_path(r))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jpeg_streams_split_into_pictures() {
        let a = [0xFF, 0xD8, 1, 0xFF, 0x00, 2, 0xFF, 0xD9];
        let b = [0xFF, 0xD8, 3, 0xFF, 0xD9];
        let joined: Vec<u8> = a.iter().chain(b.iter()).copied().chain([0xFF, 0xD8, 9]).collect();
        let (parts, used) = whole_jpegs(&joined);
        assert_eq!(parts, vec![&a[..], &b[..]], "a torn last picture waits for the rest");
        assert_eq!(used, a.len() + b.len());
    }
    use crate::ingest::fmp4::{TrackInfo, TrackKind};
    use crate::ingest::recorder::SegmentWriter;

    #[test]
    fn the_other_stream_fills_gaps_unless_one_covers_the_window() {
        let dir = std::env::temp_dir().join(format!("amber-sources-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&dir.join("t.db")).unwrap();
        let row = |path: &str, a: i64, b: i64, kind: &str| SegmentRow { path: path.into(), start_ms: a, end_ms: b, bytes: 1, video_frames: 1, kind: kind.into(), folder: String::new() };
        // Main 0-10 s; the sub-stream copy only from 5 s on.
        db.insert_segment("cam", &row("m1.mp4", 0, 10_000, "continuous")).unwrap();
        db.insert_segment("cam", &row("s1.mp4", 5_000, 15_000, "sub")).unwrap();
        let names = |v: Vec<SourceSegment>| v.iter().map(|s| (s.path.file_name().unwrap().to_string_lossy().into_owned(), s.low)).collect::<Vec<_>>();
        let resolve = |r: &SegmentRow| dir.join(&r.path);
        // Data saver over 0-15 s: the sub stream preferred, main fills 0-5 s.
        assert_eq!(names(sources_q(&db, "cam", 0, 15_000, true, resolve).unwrap()), vec![("m1.mp4".into(), true), ("s1.mp4".into(), false)]);
        // 6-9 s: the sub stream covers it, main is not opened.
        assert_eq!(names(sources_q(&db, "cam", 6_000, 9_000, true, resolve).unwrap()), vec![("s1.mp4".into(), false)]);
        // Full quality over 6-9 s: main covers it, the sub copy is not opened.
        assert_eq!(names(sources_q(&db, "cam", 6_000, 9_000, false, resolve).unwrap()), vec![("m1.mp4".into(), false)]);
        // Full quality over 0-15 s: main preferred, sub fills 10-15 s.
        assert_eq!(names(sources_q(&db, "cam", 0, 15_000, false, resolve).unwrap()), vec![("m1.mp4".into(), false), ("s1.mp4".into(), true)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_saved_clip_file_starts_where_it_says() {
        let name = format!("Clip Start {}", std::process::id());
        let cfg: crate::config::Config = toml::from_str(&format!("[motion]\npre_roll = 5\n[[cameras]]\nname = \"{name}\"\nurl = \"rtsp://192.0.2.10/s\"\n")).unwrap();
        let e = Engine::for_test(cfg);
        let id = format!("{}-7000", slug(&name));
        e.db.insert_event(&Event { id: id.clone(), camera_id: 0, camera: name.clone(), start: 7000, end: 7010, score: 1.0, clip: None, thumb: None, objects: vec![], protect: false }).unwrap();
        let path = e.clip_file_path(&id);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"x").unwrap();
        // No saved start, no recordings, no length: the event's start less its pre-roll.
        assert_eq!(e.clip_file_start_ms(&id), Some(6_995_000));
        // The start saved beside it.
        std::fs::write(path.with_extension("start"), "7002500").unwrap();
        assert_eq!(e.clip_file_start_ms(&id), Some(7_002_500));
        assert_eq!(e.clip_file_start_ms("nothing-1"), None);
        let _ = std::fs::remove_file(path.with_extension("start"));
        let _ = std::fs::remove_file(&path);
    }

    /// ftyp, mdat, then moov/mvhd saying `ms` (timescale 1000): where ffmpeg puts them.
    fn mp4_with_duration(ms: u32) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend([0, 0, 0, 16]);
        v.extend(*b"ftypisom");
        v.extend([0; 4]);
        v.extend([0, 0, 0, 12]);
        v.extend(*b"mdat");
        v.extend([1, 2, 3, 4]);
        let mut mvhd = vec![0u8; 100];
        mvhd[12..16].copy_from_slice(&1000u32.to_be_bytes());
        mvhd[16..20].copy_from_slice(&ms.to_be_bytes());
        let mvhd_len = 8 + mvhd.len() as u32;
        v.extend((8 + mvhd_len).to_be_bytes());
        v.extend(*b"moov");
        v.extend(mvhd_len.to_be_bytes());
        v.extend(*b"mvhd");
        v.extend(mvhd);
        v
    }

    #[test]
    fn a_window_with_only_an_event_clip_plays_that_clip() {
        let dir = std::env::temp_dir().join(format!("amber-evclip-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("clips")).unwrap();
        let db = Db::open(&dir.join("t.db")).unwrap();
        let row = |path: &str, a: i64, b: i64, kind: &str| SegmentRow { path: path.into(), start_ms: a, end_ms: b, bytes: 1, video_frames: 1, kind: kind.into(), folder: String::new() };
        let ev = |id: &str, start: i64, end: i64| Event { id: id.into(), camera_id: 0, camera: "Garage Temp".into(), start, end, score: 1.0, clip: Some(format!("/data/clips/{id}.mp4")), thumb: None, objects: vec![], protect: false };
        // ffmpeg's motion-only recordings around two events, in a form playback
        // cannot read (here: no file at all; on a site, plain MP4 from an older
        // ffmpeg recorder), and a sub-stream file.
        db.insert_segment("garage_temp", &row("a1.mp4", 995_000, 1_005_000, "legacy")).unwrap();
        db.insert_segment("garage_temp", &row("a2.mp4", 1_005_000, 1_015_000, "legacy")).unwrap();
        db.insert_segment("garage_temp", &row("b1.mp4", 2_000_000, 2_010_000, "legacy")).unwrap();
        db.insert_segment("garage_temp", &row("s1.mp4", 900_000, 1_100_000, "sub")).unwrap();
        db.insert_event(&ev("garage_temp-1000", 1000, 1008)).unwrap();
        db.insert_event(&ev("garage_temp-2003", 2003, 2006)).unwrap();
        db.insert_event(&ev("garage_temp-3000", 3000, 3005)).unwrap(); // its file is gone
        std::fs::write(dir.join("clips/garage_temp-1000.mp4"), b"x").unwrap();
        std::fs::write(dir.join("clips/garage_temp-2003.mp4"), b"x").unwrap();
        let file = |id: &str| dir.join("clips").join(format!("{id}.mp4"));
        let at = |a: i64, b: i64| event_clip_at(&db, "Garage Temp", a, b, 5, 5, file).unwrap();
        // Playback finds nothing it can read there.
        assert!(window_clip(&db, "Garage Temp", 1_000_000, 1_010_000, |r| dir.join(&r.path)).unwrap().is_none());
        // The clip holding the moment, with the stretch of the recordings joined into it.
        let c = at(1_001_000, 1_031_000).unwrap();
        assert_eq!((c.path.clone(), c.start_ms, c.end_ms), (file("garage_temp-1000"), 995_000, 1_015_000));
        // A window starting before a clip: the first clip inside it.
        assert_eq!(at(1_990_000, 2_020_000).unwrap().start_ms, 2_000_000);
        // Between clips, after the last one, or a clip whose file is gone: nothing.
        assert!(at(1_500_000, 1_530_000).is_none());
        assert!(at(2_990_000, 3_020_000).is_none());
        assert!(event_clip_at(&db, "Other", 1_001_000, 1_031_000, 5, 5, file).unwrap().is_none());
        // A clip that joined a later subset than the rows overlapping its event
        // (the index lagged): its saved start and its own length decide.
        db.insert_event(&ev("garage_temp-7000", 7000, 7010)).unwrap();
        db.insert_segment("garage_temp", &row("c1.mp4", 6_995_000, 7_005_000, "legacy")).unwrap();
        db.insert_segment("garage_temp", &row("c2.mp4", 7_005_000, 7_015_000, "legacy")).unwrap();
        std::fs::write(dir.join("clips/garage_temp-7000.mp4"), mp4_with_duration(10_000)).unwrap();
        std::fs::write(dir.join("clips/garage_temp-7000.start"), "7005000").unwrap();
        let c = at(7_006_000, 7_036_000).unwrap();
        assert_eq!((c.start_ms, c.end_ms), (7_005_000, 7_015_000));
        // Without a saved start (older clips): from the end of the rows, by its length.
        std::fs::remove_file(dir.join("clips/garage_temp-7000.start")).unwrap();
        let c = at(7_006_000, 7_036_000).unwrap();
        assert_eq!((c.start_ms, c.end_ms), (7_005_000, 7_015_000));
        assert_eq!(mp4_duration_ms(&dir.join("clips/garage_temp-7000.mp4")), Some(10_000));
        assert_eq!(mp4_duration_ms(&dir.join("clips/garage_temp-1000.mp4")), None);
        // A long window: many later events (no files) cannot push out the clip holding the moment.
        db.insert_event(&ev("garage_temp-5000", 5000, 5100)).unwrap();
        std::fs::write(dir.join("clips/garage_temp-5000.mp4"), b"x").unwrap();
        for i in 0..60 {
            db.insert_event(&ev(&format!("garage_temp-{}", 5110 + i), 5110 + i, 5112 + i)).unwrap();
        }
        // Native events (an /api address, no file) cannot fill the few places looked at.
        for i in 0..8 {
            let mut e = ev(&format!("native-{i}"), 5040 + i, 5200);
            e.clip = Some(format!("/api/clips/native-{i}"));
            db.insert_event(&e).unwrap();
        }
        let c = at(5_050_000, 5_300_000).unwrap();
        assert_eq!(c.path, file("garage_temp-5000"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn merge_spans_cases() {
        assert!(merge_spans(vec![], 1500).is_empty());
        // gap exactly at threshold merges, above does not
        assert_eq!(merge_spans(vec![(0, 1000), (2500, 3000)], 1500), vec![(0, 3000)]);
        assert_eq!(merge_spans(vec![(0, 1000), (2501, 3000)], 1500), vec![(0, 1000), (2501, 3000)]);
        assert_eq!(merge_spans(vec![(0, 1000), (1200, 3000)], 1500), vec![(0, 3000)]);
        // unsorted, and a contained span does not shrink the merged end
        assert_eq!(
            merge_spans(vec![(9000, 9500), (0, 5000), (100, 200), (20000, 21000)], 1500),
            vec![(0, 5000), (9000, 9500), (20000, 21000)]
        );
    }

    /// Recordings in `dir/<sub>` from one writer (3 s each over 10 s), as index rows of `kind`.
    fn write_recordings(dir: &std::path::Path, sub: &str, kind: &str) -> Vec<SegmentRow> {
        let mut entry = vec![0, 0, 0, 16];
        entry.extend_from_slice(b"avc1");
        entry.extend_from_slice(&[0; 8]);
        let track = TrackInfo { kind: TrackKind::Video, timescale: 90000, sample_entry: entry, width: 64, height: 48 };
        let mut w = SegmentWriter::new(&dir.join(sub), "front_door-1", vec![track], 3).unwrap();
        for i in 0..100i64 {
            w.push_video(i * 9000, vec![(i % 251) as u8; 40], i % 10 == 0).unwrap();
        }
        w.finish().unwrap();
        w.take_closed()
            .iter()
            .map(|s| SegmentRow {
                path: format!("{sub}/{}", s.path.file_name().unwrap().to_string_lossy()),
                start_ms: s.start_ms,
                end_ms: s.end_ms,
                bytes: std::fs::metadata(&s.path).unwrap().len() as i64,
                video_frames: 0,
                kind: kind.into(),
                folder: String::new(),
            })
            .collect()
    }

    /// The timeline at the live edge asks for the sub stream (quality=low). The first time only
    /// the main stream had been written for the window; moments later the sub stream's
    /// recording of it is there too. The browser's next byte range of the same window (the clip
    /// cache had dropped it) must find the same clip: planned plainly it is now the smaller
    /// sub-stream clip, the range starts past its end, and the answer was 416 (a black tile).
    #[test]
    fn a_window_planned_again_keeps_its_bytes_when_the_other_stream_arrives() {
        let dir = std::env::temp_dir().join(format!("amber-replan-db-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = Db::open(&dir.join("t.db")).unwrap();
        let main = write_recordings(&dir, "main", "continuous");
        // The sub stream: the same times, smaller pictures.
        let mut entry = vec![0, 0, 0, 16];
        entry.extend_from_slice(b"avc1");
        entry.extend_from_slice(&[0; 8]);
        entry[8] = 1;
        let track = TrackInfo { kind: TrackKind::Video, timescale: 90000, sample_entry: entry, width: 32, height: 24 };
        let mut w = SegmentWriter::new(&dir.join("sub"), "front_door-sub", vec![track], 3).unwrap();
        for i in 0..100i64 {
            w.push_video(i * 9000, vec![3; 10], i % 10 == 0).unwrap();
        }
        w.finish().unwrap();
        let (t0, s0) = (main[0].start_ms, w.take_closed());
        let subs: Vec<SegmentRow> = s0
            .iter()
            .map(|s| SegmentRow {
                path: format!("sub/{}", s.path.file_name().unwrap().to_string_lossy()),
                start_ms: t0 + s.start_ms - s0[0].start_ms,
                end_ms: t0 + s.end_ms - s0[0].start_ms,
                bytes: 1,
                video_frames: 0,
                kind: "sub".into(),
                folder: String::new(),
            })
            .collect();
        let resolve = |r: &SegmentRow| dir.join(&r.path);
        let (from, to) = (t0 + 6500, t0 + 9800);
        // So far the main stream only (up to 9 s), and the sub stream up to 6 s.
        for r in main.iter().take(3).chain(subs.iter().take(2)) {
            db.insert_segment("front_door", r).unwrap();
        }
        let (first, _) = window_clip_like(&db, "front_door", from, to, true, None, resolve).unwrap();
        let first = first.unwrap();
        assert!(!first.sub, "only the main stream covers the window yet");
        let before = first.read_range(0, first.len()).unwrap();
        // The sub stream's 6..9 s recording arrives (and more of both).
        for r in main.iter().skip(3).chain(subs.iter().skip(2)) {
            db.insert_segment("front_door", r).unwrap();
        }
        let (plain, _) = window_clip_like(&db, "front_door", from, to, true, None, resolve).unwrap();
        let plain = plain.unwrap();
        assert!(plain.sub && plain.len() < first.len(), "planned plainly: the smaller sub-stream clip");
        // The browser's next range, from where it had read to: past the plain clip's end.
        let at = plain.len() + 10;
        assert!(at < first.len());
        let (again, _) = window_clip_like(&db, "front_door", from, to, true, Some(first.layout()), resolve).unwrap();
        let again = again.unwrap();
        assert_eq!(again.layout(), first.layout());
        assert_eq!(again.read_range(at, again.len()).unwrap(), before[at as usize..].to_vec());
        // Its recordings gone: the window is planned as it is now.
        for r in main.iter() {
            db.delete_segment(&r.path).unwrap();
        }
        let (gone, _) = window_clip_like(&db, "front_door", from, to, true, Some(first.layout()), resolve).unwrap();
        assert!(gone.unwrap().sub);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A day of short main-stream recordings of the ffmpeg pipeline (a filmstrip or time-lapse
    /// asks for that): with no sub stream recorded, no file is looked at; with one, only the
    /// files from before the database's fragmented mark (and tiny ones) are. Timing note: before,
    /// each of these calls cost a stat per row and an open plus a few reads per file not yet
    /// known (17,280 files a day at 5 s segments; minutes on a cold hard disk); now the rows
    /// alone (a few ms for a day).
    #[test]
    fn a_day_of_legacy_recordings_is_not_opened_to_list_it() {
        let dir = std::env::temp_dir().join(format!("amber-legacyday-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut db = Db::open_in_memory().unwrap();
        let day0 = 1_790_000_000_000i64;
        let row = |path: String, a: i64, b: i64, kind: &str, bytes: i64| SegmentRow { path, start_ms: a, end_ms: b, bytes, video_frames: 1, kind: kind.into(), folder: String::new() };
        let n = 17_280i64;
        for i in 0..n {
            db.insert_segment("yard", &row(format!("main/yard-seg{i:06}.mp4"), day0 + i * 5000, day0 + (i + 1) * 5000, "legacy", 900_000)).unwrap();
        }
        let resolve = |r: &SegmentRow| dir.join(&r.path);
        let looks = || crate::ingest::splice::LOOKS.with(|c| c.get());
        let before = looks();
        let t = std::time::Instant::now();
        let segs = sources_q(&db, "yard", day0, day0 + 86_400_000, false, resolve).unwrap();
        let took = t.elapsed();
        assert_eq!(segs.len(), n as usize);
        assert_eq!(looks() - before, 0, "no file looked at");
        eprintln!("a day of {n} legacy recordings listed in {took:?}");
        // Sub-stream files over an hour of it: the main-stream files there are from before the
        // mark (this database was made just now), so those, and only those, are looked at; they
        // are not on the disk, so the sub stream plays there.
        let hour = 720;
        for i in 0..hour {
            db.insert_segment("yard", &row(format!("sub/yard-sub-seg{i:06}.mp4"), day0 + i * 5000, day0 + (i + 1) * 5000, "sub", 90_000)).unwrap();
        }
        let before = looks();
        let segs = sources_q(&db, "yard", day0, day0 + 86_400_000, false, resolve).unwrap();
        assert_eq!(looks() - before, hour as usize);
        assert_eq!(segs.iter().filter(|s| s.sub).count(), hour as usize);
        assert_eq!(segs.iter().filter(|s| !s.sub).count(), (n - hour) as usize);
        // Recorded after the mark (by a version whose recorders write fragmented MP4): not looked at.
        db.set_fragmented_since_ms(day0);
        let before = looks();
        let segs = sources_q(&db, "yard", day0, day0 + 86_400_000, false, resolve).unwrap();
        assert_eq!(looks() - before, 0);
        assert!(segs.iter().all(|s| !s.sub), "the main stream wins where both were recorded");
        // A tiny one is looked at whenever it was made (a recorder stopped mid-file).
        db.insert_segment("yard", &row("main/yard-tiny.mp4".into(), day0 + 1000, day0 + 2000, "legacy", 28)).unwrap();
        let before = looks();
        sources_q(&db, "yard", day0, day0 + 86_400_000, false, resolve).unwrap();
        assert_eq!(looks() - before, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A closed recording's answer is kept without looking at the file again; one still being
    /// written is looked at (its size and time) each time.
    #[test]
    fn a_closed_recordings_answer_is_kept_without_a_look() {
        let dir = std::env::temp_dir().join(format!("amber-settled-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let rows = write_recordings(&dir, "main", "legacy");
        let (old, new) = (dir.join(&rows[0].path), dir.join(&rows[1].path));
        std::fs::File::options().write(true).open(&old).unwrap().set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(3600)).unwrap();
        let looks = || crate::ingest::splice::LOOKS.with(|c| c.get());
        let before = looks();
        for _ in 0..5 {
            assert!(crate::ingest::splice::plays_from_file(&old));
            assert!(crate::ingest::splice::plays_from_file(&new));
        }
        assert_eq!(looks() - before, 1 + 5, "the closed one once, the new one every time");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An ffmpeg-pipeline camera with plain MP4 main-stream files (from an older recorder) and
    /// sub-stream files over the same time: playback plays the sub stream there (the plain
    /// files cannot be read from the file and must not hide it). Fragmented main-stream files
    /// still win over the sub stream.
    #[test]
    fn plain_mp4_main_stream_files_leave_the_time_to_the_sub_stream() {
        let dir = std::env::temp_dir().join(format!("amber-plainmp4-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("main")).unwrap();
        let db = Db::open(&dir.join("t.db")).unwrap();
        let subs = write_recordings(&dir, "sub", "sub");
        let (t0, t1) = (subs[0].start_ms, subs.last().unwrap().end_ms);
        for r in &subs {
            db.insert_segment("front_door", r).unwrap();
        }
        // One plain MP4 (ftyp, mdat, moov) over the whole span.
        std::fs::write(dir.join("main/plain.mp4"), mp4_with_duration((t1 - t0) as u32)).unwrap();
        let plain = SegmentRow { path: "main/plain.mp4".into(), start_ms: t0, end_ms: t1, bytes: 1, video_frames: 1, kind: "legacy".into(), folder: String::new() };
        db.insert_segment("front_door", &plain).unwrap();
        let resolve = |r: &SegmentRow| dir.join(&r.path);
        assert!(!crate::ingest::splice::plays_from_file(&dir.join("main/plain.mp4")));
        assert!(crate::ingest::splice::plays_from_file(&resolve(&subs[0])));
        let segs = sources_q(&db, "front_door", t0 + 2500, t0 + 6200, false, resolve).unwrap();
        assert!(!segs.is_empty() && segs.iter().all(|s| s.sub), "the sub stream's files: {segs:?}");
        let clip = window_clip(&db, "Front Door", t0 + 2500, t0 + 6200, resolve).unwrap().expect("the sub stream plays");
        assert!(clip.sub);
        assert_eq!((clip.start_ms - t0, clip.end_ms - t0), (2000, 7000));
        // Fragmented main-stream files (current ffmpeg recorders) over the same time: those play.
        db.delete_segment("main/plain.mp4").unwrap();
        for r in write_recordings(&dir, "main", "legacy") {
            db.insert_segment("front_door", &r).unwrap();
        }
        let segs = sources_q(&db, "front_door", t0 + 2500, t0 + 6200, false, resolve).unwrap();
        assert!(!segs.is_empty() && segs.iter().all(|s| !s.sub), "the main stream's files: {segs:?}");
        assert!(!window_clip(&db, "Front Door", t0 + 2500, t0 + 6200, resolve).unwrap().unwrap().sub);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn window_across_two_segments_is_keyframe_aligned() {
        let dir = std::env::temp_dir().join(format!("amber-playback-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut entry = vec![0, 0, 0, 16];
        entry.extend_from_slice(b"avc1");
        entry.extend_from_slice(&[0; 8]);
        let track = TrackInfo { kind: TrackKind::Video, timescale: 90000, sample_entry: entry, width: 64, height: 48 };
        let mut w = SegmentWriter::new(&dir, "front_door-1", vec![track], 3).unwrap();
        for i in 0..100i64 {
            w.push_video(i * 9000, vec![(i % 251) as u8; 40], i % 10 == 0).unwrap();
        }
        w.finish().unwrap();
        let closed = w.take_closed();
        assert!(closed.len() >= 3);

        let db = Db::open(&dir.join("t.db")).unwrap();
        let mut t0 = 0;
        for (i, s) in closed.iter().enumerate() {
            if i == 0 {
                t0 = s.start_ms;
            }
            let name = s.path.file_name().unwrap().to_string_lossy().into_owned();
            db.insert_segment(
                "front_door",
                &SegmentRow {
                    path: name,
                    start_ms: s.start_ms,
                    end_ms: s.end_ms,
                    bytes: std::fs::metadata(&s.path).unwrap().len() as i64,
                    video_frames: 0,
                    kind: "continuous".into(),
                    folder: String::new(),
                },
            )
            .unwrap();
        }
        let resolve = |r: &SegmentRow| dir.join(&r.path);

        let cov = coverage(&db, "Front Door", t0 - 5000, t0 + 60_000).unwrap();
        assert_eq!(cov.segments, closed.len());
        assert_eq!(cov.spans.len(), 1);
        assert!(cov.bytes > 0);

        // 2.5 s .. 6.2 s crosses the 3 s and 6 s segment boundaries.
        let clip = window_clip(&db, "Front Door", t0 + 2500, t0 + 6200, resolve).unwrap().unwrap();
        assert_eq!(clip.start_ms - t0, 2000);
        assert_eq!(clip.end_ms - t0, 7000);
        assert!(window_clip(&db, "Front Door", t0 + 90_000, t0 + 95_000, resolve).unwrap().is_none());
        assert!(window_clip(&db, "Other", t0, t0 + 5000, resolve).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The ffmpeg pipeline re-encoding a steady frame rate (burned-in text)
    /// writes one sample duration per fragment (tfhd), none per
    /// sample. Those fragments last their time: a still inside one is found,
    /// and a clip starts at the keyframe before the moment asked for and ends
    /// where its last fragment does.
    #[test]
    fn ffmpeg_recordings_with_a_steady_frame_rate_have_stills_anywhere() {
        if !crate::child::ffmpeg().arg("-version").output().is_ok_and(|o| o.status.success()) {
            eprintln!("no ffmpeg here: skipped");
            return;
        }
        let dir = std::env::temp_dir().join(format!("amber-cfr-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("seg")).unwrap();
        // As the recorder writes them: 6 s files, a keyframe (and fragment) every 2 s.
        let out = crate::child::ffmpeg()
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc=size=320x240:rate=10", "-t", "12"])
            .args(["-c:v", "libx264", "-g", "20", "-pix_fmt", "yuv420p", "-f", "segment", "-segment_time", "6", "-reset_timestamps", "1"])
            .args(["-segment_format_options", "movflags=+frag_keyframe+empty_moov+default_base_moof"])
            .arg(dir.join("seg/cam-seg%06d.mp4"))
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let db = Db::open(&dir.join("t.db")).unwrap();
        let t0 = 1_700_000_000_000i64;
        for i in 0..2i64 {
            let path = format!("seg/cam-seg{i:06}.mp4");
            let bytes = std::fs::metadata(dir.join(&path)).unwrap().len() as i64;
            db.insert_scanned_segment("cam", &SegmentRow { path, start_ms: t0 + i * 6000, end_ms: t0 + (i + 1) * 6000, bytes, video_frames: 0, kind: "legacy".into(), folder: String::new() }).unwrap();
        }
        let resolve = |r: &SegmentRow| dir.join(&r.path);
        // A moment inside a fragment (none starts within the second after it).
        for at in [t0 + 500, t0 + 2_500, t0 + 7_000, t0 + 11_200] {
            let clip = window_clip(&db, "Cam", at, at + 1000, resolve).unwrap().unwrap_or_else(|| panic!("a clip at {}", at - t0));
            assert_eq!(clip.start_ms, t0 + (at - t0) / 2000 * 2000, "starts at the keyframe before");
            assert!(still_jpeg(&db, "Cam", at, "", resolve).unwrap().is_some(), "a still at {}", at - t0);
        }
        let clip = window_clip(&db, "Cam", t0 + 3_000, t0 + 60_000, resolve).unwrap().unwrap();
        assert_eq!((clip.start_ms - t0, clip.end_ms - t0), (2_000, 12_000));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A camera whose stream settings changed (here its picture size) part
    /// way through a filmstrip's window: the strip goes on past the change
    /// with the new recordings' pictures (it ended there, and a day's view of
    /// the timeline had no pictures after it: a black tile while dragging).
    #[test]
    fn a_filmstrip_goes_on_past_a_change_of_stream_settings() {
        if !crate::child::ffmpeg().arg("-version").output().is_ok_and(|o| o.status.success()) {
            eprintln!("no ffmpeg here: skipped");
            return;
        }
        let dir = std::env::temp_dir().join(format!("amber-fshand-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("seg")).unwrap();
        // Two 6 s files at 320x240, then two at 640x360 in 4:4:4 (another
        // header, and pictures of another pixel format).
        for (part, size, pix) in [("a", "320x240", "yuv420p"), ("b", "640x360", "yuv444p")] {
            let out = crate::child::ffmpeg()
                .args(["-v", "error", "-y", "-f", "lavfi", "-i", &format!("testsrc=size={size}:rate=10"), "-t", "12"])
                .args(["-c:v", "libx264", "-g", "20", "-pix_fmt", pix, "-f", "segment", "-segment_time", "6", "-reset_timestamps", "1"])
                .args(["-segment_format_options", "movflags=+frag_keyframe+empty_moov+default_base_moof"])
                .arg(dir.join(format!("seg/{part}-seg%06d.mp4")))
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        }
        let db = Db::open(&dir.join("t.db")).unwrap();
        let t0 = 1_700_000_000_000i64;
        for (i, path) in ["seg/a-seg000000.mp4", "seg/a-seg000001.mp4", "seg/b-seg000000.mp4", "seg/b-seg000001.mp4"].into_iter().enumerate() {
            let i = i as i64;
            let bytes = std::fs::metadata(dir.join(path)).unwrap().len() as i64;
            db.insert_scanned_segment("handover", &SegmentRow { path: path.into(), start_ms: t0 + i * 6000, end_ms: t0 + (i + 1) * 6000, bytes, video_frames: 0, kind: "legacy".into(), folder: String::new() }).unwrap();
        }
        let resolve = |r: &SegmentRow| dir.join(&r.path);
        // ffmpeg gives each clip's pictures one per time (none dropped or doubled).
        let segs = sources_q(&db, "handover", t0, t0 + 24_000, true, resolve).unwrap();
        let mut from = t0;
        while let Some(c) = VirtualClip::plan_trick(&segs, from, t0 + 24_000, 30, 100).unwrap() {
            let want = c.frame_times.len();
            let next = c.handover_ms;
            let out = run_ffmpeg_pictures(c, "scale=160:90").unwrap();
            assert_eq!(whole_jpegs(&out).0.len(), want, "one picture per time from {}", from - t0);
            match next {
                Some(t) => from = t,
                None => break,
            }
        }
        assert!(from > t0, "the clips hand over at the change");
        let f = filmstrip(&db, "Handover", t0, 3000, 8, 160, resolve).unwrap().expect("a filmstrip");
        let at: Vec<i64> = f.times.iter().map(|t| t - t0).collect();
        assert!(at.iter().any(|&t| t < 12_000), "pictures before the change: {at:?}");
        assert!(at.iter().any(|&t| t >= 18_000), "pictures after the change, to the end: {at:?}");
        assert!(at.windows(2).all(|w| w[0] < w[1]), "in order, none twice: {at:?}");
        // One cell per picture in the grid (12 to a row).
        let (pics, _) = whole_jpegs(&f.jpeg);
        assert_eq!(pics.len(), 1, "one JPEG");
        assert_eq!(f.cols, at.len().min(12) as u32);
        // Its size (from the frame header, FF C0): the whole grid.
        let j = &f.jpeg;
        let sof = j.windows(2).position(|b| b == [0xFF, 0xC0]).expect("a frame header");
        let (h, w) = (u16::from_be_bytes([j[sof + 5], j[sof + 6]]) as u32, u16::from_be_bytes([j[sof + 7], j[sof + 8]]) as u32);
        assert_eq!((w, h), (f.w * f.cols, f.h * (at.len() as u32).div_ceil(f.cols)));
        // The last cell (after the change) has its picture, not black.
        let i = at.len() as u32 - 1;
        let crop = format!("crop={}:{}:{}:{},signalstats,metadata=print:key=lavfi.signalstats.YAVG", f.w, f.h, (i % f.cols) * f.w, (i / f.cols) * f.h);
        let mut child = crate::child::ffmpeg()
            .args(["-v", "info", "-f", "jpeg_pipe", "-i", "-", "-vf", &crop, "-f", "null", "-"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(&f.jpeg).unwrap();
        let out = child.wait_with_output().unwrap();
        let log = String::from_utf8_lossy(&out.stderr);
        let yavg: f64 = log.split("YAVG=").nth(1).and_then(|r| r.split_whitespace().next()).and_then(|v| v.parse().ok()).unwrap_or_else(|| panic!("no YAVG: {log}"));
        assert!(yavg > 40.0, "the last cell is not black (YAVG {yavg})");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
