//! Two quiet health checks, both read from the camera's own history:
//! stream drops that cluster at certain times of day, and a camera
//! sending fewer frames than it usually does at this hour. Neither one
//! sends a notification; they show on the health page.

use super::*;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

const DAY_MS: i64 = 24 * 3600 * 1000;
/// Stream losses older than this are forgotten (as offline stretches are).
const KEEP_DROPS_MS: i64 = 60 * DAY_MS;
/// Days of stream losses the pattern check looks at.
const DROP_DAYS: i64 = 28;
/// Fewest stream losses before a pattern is reported.
const MIN_DROPS: usize = 20;
/// Fewest different days the losses in the window fall on.
const MIN_DAYS: usize = 5;
/// The window holds at least this share of all losses.
const MIN_SHARE: f64 = 0.5;
/// The window holds at least this many times its share of the day.
const MIN_RATIO: f64 = 3.0;
/// No one day may hold more than this share of the losses in the window.
const MAX_ONE_DAY: f64 = 1.0 / 3.0;
/// Longest window, in hours.
const MAX_WINDOW: u32 = 6;

/// Hours of frame rates kept.
const KEEP_FPS_MS: i64 = 14 * DAY_MS;
/// Days back the usual frame rate looks, and the fewest days it needs.
const USUAL_DAYS: i64 = 7;
/// At most one stream loss a minute is recorded per camera.
const DROP_GAP_MS: i64 = 60_000;
const USUAL_MIN_DAYS: usize = 3;
/// An hour is stored only with this many minutes online and streaming.
const HOUR_MIN_MINUTES: usize = 30;
/// A minute counts only with this many of its samples (one every 2 s, fewer
/// when the machine is busy and the sampler runs late).
const MINUTE_MIN_SAMPLES: usize = 20;
/// Seconds after a (re)connect before frames count.
const SETTLE_SECS: i64 = 120;
/// Minutes the current rate is judged over.
const JUDGE_MINUTES: usize = 10;
/// Below this share of the usual rate: a warning. Back above the clear share: cleared.
const LOW_SHARE: f64 = 0.6;
const CLEAR_SHARE: f64 = 0.75;
/// Cameras that usually send less than this are not judged.
const MIN_USUAL: f64 = 4.0;

// ---- what the health report reads ----

#[derive(Default)]
struct Shared {
    patterns: Vec<DropPattern>,
    /// Camera name -> (rate now, usual rate), for a camera sending too few frames.
    low: HashMap<String, (f64, f64)>,
    /// Camera name -> its usual rate at this hour.
    usual: HashMap<String, f64>,
}

fn shared() -> &'static Mutex<Shared> {
    static S: OnceLock<Mutex<Shared>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(Shared::default()))
}

/// What the health report adds: the notes about drops (camera name, text),
/// the patterns for the JSON, the warnings about frame rates (camera name,
/// text, short) and each camera's usual rate.
pub(super) fn drop_patterns() -> Vec<DropPattern> {
    shared().lock().unwrap().patterns.clone()
}

pub(super) fn fps_usual(camera: &str) -> Option<f64> {
    shared().lock().unwrap().usual.get(camera).copied()
}

/// (rate now, usual rate) when the camera is sending fewer frames than usual.
pub(super) fn fps_low(camera: &str) -> Option<(f64, f64)> {
    shared().lock().unwrap().low.get(camera).copied()
}

// ---- stream losses ----

/// What is known about a stream that just ended.
pub(super) struct EndFacts {
    /// The camera is enabled (not disabled, removed or replaced by a settings change).
    pub enabled: bool,
    /// The session got pictures (a failed try to connect is not a lost stream).
    pub had_video: bool,
    /// A battery or on-demand camera: it sleeps and wakes on its own.
    pub on_demand: bool,
    /// Ended to let a battery camera go back to sleep.
    pub idle_stop: bool,
    /// Ended to move motion back to the sub stream.
    pub back_to_sub: bool,
    /// Ended to start again with the other decoder.
    pub hw_restart: bool,
    /// Ended by AmberSight while the stream went on: at a recording boundary to try
    /// the primary way again, or (ffmpeg) to start its recorder over.
    pub clean_stop: bool,
    /// Ended to start again after the graphics card failed (its encoder, or its decoder).
    pub hw_encode_blamed: bool,
}

/// Whether the end of a stream is a loss to record. Planned ends never are:
/// a restart for a profile at sunset would show as a pattern at dusk.
pub(super) fn unplanned_end(f: &EndFacts) -> bool {
    f.enabled && f.had_video && !f.on_demand && !f.idle_stop && !f.back_to_sub && !f.hw_restart && !f.clean_stop && !f.hw_encode_blamed
}

/// Record a lost stream. (The camera's state lock must not be held.) Not while
/// AmberSight is stopping: a service stop signals ffmpeg too, so its streams end
/// a moment before the cameras are stopped.
pub(super) fn record_drop(engine: &Engine, camera: &str) {
    if crate::child::stopping() {
        return;
    }
    // A camera that drops again and again (every few seconds) counts once a
    // minute: one bad stretch is not hundreds of losses, nor a table that grows without end.
    // (Timed on the steady clock: a wall clock set back would hold them back too long.)
    {
        static LAST: std::sync::OnceLock<Mutex<HashMap<String, std::time::Instant>>> = std::sync::OnceLock::new();
        let mut last = LAST.get_or_init(Default::default).lock().unwrap();
        let mono = std::time::Instant::now();
        if last.get(camera).is_some_and(|&t| mono.duration_since(t) < Duration::from_millis(DROP_GAP_MS as u64)) {
            return;
        }
        last.insert(camera.to_string(), mono);
    }
    let now = Utc::now().timestamp_millis();
    if let Err(e) = engine.db.drop_add(camera, now) {
        warn!("camera '{camera}': could not note the lost stream: {e:#}");
    }
}

/// One stream loss, in the local time it happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalDrop {
    /// The local day (any number that is the same for one day and counts up).
    pub day: i64,
    /// The local hour, 0 to 23.
    pub hour: u32,
    /// That day's (sunrise, sunset) in minutes after local midnight, if the place is known.
    pub sun: Option<(u32, u32)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DropPattern {
    pub camera: String,
    pub drops: usize,
    pub in_window: usize,
    pub from_hour: u32,
    /// The hour the window ends at (it holds the hours before this one; may be before `from_hour`).
    pub to_hour: u32,
    pub ratio: f64,
    /// "dusk" or "dawn" when the window holds the usual sunset or sunrise (or is within an hour of it).
    pub near: Option<&'static str>,
    /// Days the stream losses in the window fall on.
    pub days: usize,
    /// Days the check covers.
    pub span_days: u32,
}

impl DropPattern {
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "camera": self.camera, "drops": self.drops, "in_window": self.in_window,
            "from_hour": self.from_hour, "to_hour": self.to_hour,
            "ratio": (self.ratio * 10.0).round() / 10.0, "near": self.near,
        })
    }

    fn len(&self) -> u32 {
        (self.to_hour + 24 - self.from_hour) % 24
    }

    /// The hours of the window as bits.
    fn mask(&self) -> u32 {
        (0..self.len()).fold(0, |m, i| m | 1 << ((self.from_hour + i) % 24))
    }
}

/// Look for hours of the day that hold most of one camera's stream losses.
/// `drops` are the losses of the period, `span_days` the days that period
/// covers (for the words only).
pub fn find_drop_pattern(camera: &str, drops: &[LocalDrop], span_days: u32) -> Option<DropPattern> {
    let total = drops.len();
    if total < MIN_DROPS {
        return None;
    }
    let mut bins = [0usize; 24];
    for d in drops {
        bins[(d.hour % 24) as usize] += 1;
    }
    // (length, start, count, days) of every window that meets the rules.
    let mut ok: Vec<(u32, u32, usize, usize)> = Vec::new();
    for len in 1..=MAX_WINDOW {
        for start in 0..24u32 {
            let inside = |h: u32| (h + 24 - start) % 24 < len;
            let count: usize = (0..len).map(|i| bins[((start + i) % 24) as usize]).sum();
            let share = count as f64 / total as f64;
            let ratio = share / (f64::from(len) / 24.0);
            if share < MIN_SHARE || ratio < MIN_RATIO {
                continue;
            }
            // Losses per day in the window: on enough days, and no one day
            // (a single bad night) holding most of them.
            let mut per_day: HashMap<i64, usize> = HashMap::new();
            for d in drops.iter().filter(|d| inside(d.hour % 24)) {
                // (A window past midnight is one night: its hours after midnight count
                // with the evening before.)
                let night = if start + len > 24 && d.hour % 24 < start { d.day - 1 } else { d.day };
                *per_day.entry(night).or_default() += 1;
            }
            let worst = per_day.values().copied().max().unwrap_or(0);
            if per_day.len() >= MIN_DAYS && worst as f64 <= MAX_ONE_DAY * count as f64 {
                ok.push((len, start, count, per_day.len()));
            }
        }
    }
    let best = ok.iter().map(|w| w.2).max()?;
    // The shortest window that holds nearly all of what the best one holds.
    let &(len, start, count, days) = ok.iter().filter(|w| w.2 * 10 >= best * 9).min_by_key(|w| (w.0, std::cmp::Reverse(w.2), w.1))?;
    let inside = |h: u32| (h + 24 - start) % 24 < len;
    let ratio = (count as f64 / total as f64) / (f64::from(len) / 24.0);
    // Sun times of the days with a loss in the window.
    let suns: Vec<(u32, u32)> = drops.iter().filter(|d| inside(d.hour % 24)).filter_map(|d| d.sun).collect();
    let near = if suns.is_empty() {
        None
    } else {
        let mean = |f: fn(&(u32, u32)) -> u32| f64::from(suns.iter().map(f).sum::<u32>()) / suns.len() as f64 / 60.0;
        // Within the window or an hour either side of it.
        let close = |t: f64| (t - f64::from(start) + 1.0).rem_euclid(24.0) < f64::from(len) + 2.0;
        if close(mean(|s| s.1)) {
            Some("dusk")
        } else if close(mean(|s| s.0)) {
            Some("dawn")
        } else {
            None
        }
    };
    Some(DropPattern { camera: camera.into(), drops: total, in_window: count, from_hour: start, to_hour: (start + len) % 24, ratio, near, days, span_days })
}

fn hhmm(h: u32) -> String {
    format!("{:02}:00", h % 24)
}

/// "Garage", "Garage and Porch", "Garage, Porch and Shed".
fn names_list(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [a] => (*a).to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// The notes for the health page: (camera name, text). A camera whose window
/// overlaps another camera's gets one note shared with it (under the first
/// camera's name); the rest get their own.
pub fn drop_notes(patterns: &[DropPattern]) -> Vec<(String, String)> {
    // Groups of cameras with overlapping windows.
    let mut group: Vec<usize> = (0..patterns.len()).collect();
    for i in 0..patterns.len() {
        for j in 0..i {
            if patterns[i].mask() & patterns[j].mask() != 0 {
                let (gi, gj) = (group[i], group[j]);
                for g in group.iter_mut().filter(|g| **g == gi) {
                    *g = gj;
                }
            }
        }
    }
    let mut notes = Vec::new();
    let mut done: HashSet<usize> = HashSet::new();
    for i in 0..patterns.len() {
        if !done.insert(group[i]) {
            continue;
        }
        let members: Vec<&DropPattern> = (0..patterns.len()).filter(|&j| group[j] == group[i]).map(|j| &patterns[j]).collect();
        if members.len() == 1 {
            notes.push((members[0].camera.clone(), single_text(members[0])));
            continue;
        }
        // The hours any of them holds, as one stretch.
        let mask = members.iter().fold(0u32, |m, p| m | p.mask());
        let from = (0..24).find(|&h| mask >> h & 1 == 1 && mask >> ((h + 23) % 24) & 1 == 0).unwrap_or(0);
        let len = (0..24).take_while(|k| mask >> ((from + k) % 24) & 1 == 1).count() as u32;
        let names: Vec<&str> = members.iter().map(|p| p.camera.as_str()).collect();
        let both = if names.len() == 2 { "both" } else { "all" };
        notes.push((
            names[0].to_string(),
            format!(
                "{} {both} drop most between {} and {}: something they share, such as the Wi-Fi, power or a scheduled job, might be the cause.",
                names_list(&names),
                hhmm(from),
                hhmm(from + len)
            ),
        ));
    }
    notes
}

fn single_text(p: &DropPattern) -> String {
    let near = match p.near {
        Some("dusk") => " (around dusk)",
        Some("dawn") => " (around dawn)",
        _ => "",
    };
    let cause = if p.near.is_some() {
        "A camera switching to night mode, lights on the same circuit or Wi-Fi interference at that time can do this."
    } else {
        "A scheduled job, a busy network or Wi-Fi interference at that time can do this."
    };
    format!(
        "{} lost its stream {} times in the last {} days, {} of them between {} and {}{near}: {:.0} times more than if they were spread over the day. {cause}",
        p.camera,
        p.drops,
        p.span_days,
        p.in_window,
        hhmm(p.from_hour),
        hhmm(p.to_hour),
        p.ratio
    )
}

/// Looks at the recorded stream losses once an hour and keeps the result.
pub fn drops_loop(engine: Arc<Engine>) {
    thread::sleep(Duration::from_secs(90));
    let mut round = 0u32;
    loop {
        let now_ms = Utc::now().timestamp_millis();
        let found = analyze_drops(&engine, now_ms);
        shared().lock().unwrap().patterns = found;
        round += 1;
        if round % 6 == 1 {
            // (And the history of cameras removed since: a new camera given an old name starts afresh.)
            let names: Vec<String> = engine.config.lock().unwrap().cameras.iter().map(|c| c.name.clone()).collect();
            let _ = engine.db.drops_prune(now_ms - KEEP_DROPS_MS, &names);
            let _ = engine.db.fps_hours_prune(now_ms - KEEP_FPS_MS, &names);
        }
        thread::sleep(Duration::from_secs(3600));
    }
}

fn analyze_drops(engine: &Engine, now_ms: i64) -> Vec<DropPattern> {
    use chrono::{Datelike, TimeZone};
    let from = now_ms - DROP_DAYS * DAY_MS;
    let Ok(cams) = engine.db.drop_cameras_since(from) else { return Vec::new() };
    // (Only cameras that still exist: a removed one's rows stay until the next prune.)
    let names: std::collections::HashSet<String> = engine.config.lock().unwrap().cameras.iter().map(|c| c.name.clone()).collect();
    let cams: Vec<String> = cams.into_iter().filter(|c| names.contains(c)).collect();
    // The period starts where the data does.
    let start = engine.db.drops_first_ms().ok().flatten().unwrap_or(now_ms).max(from);
    let span = (((now_ms - start) as f64 / DAY_MS as f64).ceil() as i64).clamp(1, DROP_DAYS) as u32;
    let place = engine.config.lock().unwrap().automation.location();
    let mut out = Vec::new();
    for cam in cams {
        let Ok(rows) = engine.db.drops_since_ms(&cam, from) else { continue };
        let drops: Vec<LocalDrop> = rows
            .iter()
            .filter_map(|&ms| {
                let t = chrono::Local.timestamp_millis_opt(ms).single()?;
                let sun = place.and_then(|(la, lo)| crate::config::sun_times(la, lo, t.ordinal(), t.offset().local_minus_utc() / 60));
                Some(LocalDrop { day: i64::from(t.date_naive().num_days_from_ce()), hour: t.hour(), sun })
            })
            .collect();
        out.extend(find_drop_pattern(&cam, &drops, span));
    }
    out
}

// ---- frame rate ----

fn median(v: &[f64]) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = s.len();
    Some(if n % 2 == 1 { s[n / 2] } else { (s[n / 2 - 1] + s[n / 2]) / 2.0 })
}

/// The start (ms) of the local hour that holds `ms`, for a zone `offset_s` ahead of UTC.
pub fn hour_start_ms(ms: i64, offset_s: i32) -> i64 {
    let local = ms.div_euclid(1000) + i64::from(offset_s);
    (local.div_euclid(3600) * 3600 - i64::from(offset_s)) * 1000
}

/// A finished hour to keep.
#[derive(Debug, PartialEq)]
pub struct HourDone {
    pub hour_ms: i64,
    pub fps: f64,
    pub minutes: usize,
}

/// One camera's frame rate, minute by minute.
#[derive(Default)]
pub struct FpsMinutes {
    minute: i64,
    hour_ms: i64,
    now: Vec<f64>,
    /// The last minutes: the median rate, or None when the camera was not
    /// online and streaming for the whole minute.
    last: VecDeque<Option<f64>>,
    hour: Vec<f64>,
}

impl FpsMinutes {
    /// A sample (every 2 s) at `now_s`: the rate when the camera is online and
    /// streaming (not sleeping, not on demand, past the first two minutes), else None.
    /// `hour_ms` is the start of the local hour. Returns an hour that has just ended.
    pub fn sample(&mut self, now_s: i64, hour_ms: i64, fps: Option<f64>) -> Option<HourDone> {
        let minute = now_s.div_euclid(60);
        let mut done = None;
        if self.minute == 0 {
            self.minute = minute;
            self.hour_ms = hour_ms;
        }
        if minute != self.minute {
            // The minute that ended, and any whole minutes nobody sampled.
            let ended = if self.now.len() >= MINUTE_MIN_SAMPLES { median(&self.now) } else { None };
            self.now.clear();
            self.last.push_back(ended);
            if let Some(m) = ended {
                self.hour.push(m);
            }
            for _ in 1..(minute - self.minute).clamp(1, JUDGE_MINUTES as i64) {
                self.last.push_back(None);
            }
            while self.last.len() > JUDGE_MINUTES {
                self.last.pop_front();
            }
            if hour_ms != self.hour_ms {
                if self.hour.len() >= HOUR_MIN_MINUTES {
                    done = median(&self.hour).map(|fps| HourDone { hour_ms: self.hour_ms, fps, minutes: self.hour.len() });
                }
                self.hour.clear();
                self.hour_ms = hour_ms;
            }
            self.minute = minute;
        }
        if let Some(f) = fps {
            self.now.push(f);
        }
        done
    }

    /// The median rate of the last ten minutes, when the camera was online
    /// and streaming through all of them.
    pub fn recent(&self) -> Option<f64> {
        if self.last.len() < JUDGE_MINUTES {
            return None;
        }
        let v: Option<Vec<f64>> = self.last.iter().copied().collect();
        median(&v?)
    }
}

/// The usual rate at a local hour: the median of that hour on earlier days
/// (`rows` are (local hour of day, rate), one for each day), when there are
/// enough days.
pub fn usual_fps(rows: &[(u32, f64)], hour: u32) -> Option<f64> {
    let same: Vec<f64> = rows.iter().filter(|r| r.0 == hour).map(|r| r.1).collect();
    if same.len() < USUAL_MIN_DAYS {
        return None;
    }
    median(&same)
}

/// Whether the camera is sending too few frames: low below 60% of the usual
/// rate, and still low until it is back at 75% (so it does not flicker).
pub fn fps_is_low(was_low: bool, now: f64, usual: Option<f64>) -> bool {
    let Some(u) = usual.filter(|u| *u >= MIN_USUAL) else { return false };
    if was_low {
        now < CLEAR_SHARE * u
    } else {
        now < LOW_SHARE * u
    }
}

/// The warning for a camera sending fewer frames than usual.
pub fn fps_text(camera: &str, now: f64, usual: f64, set_to: u32) -> String {
    let set = if set_to > 0 && now < LOW_SHARE * f64::from(set_to) { format!(" (set to {set_to} fps)") } else { String::new() };
    format!(
        "{camera} is sending {now:.0} fps{set}; it usually sends {usual:.0} at this hour. A weak Wi-Fi signal, a busy network or the camera's own settings can do this. If you lowered its frame rate on purpose, this clears within a few days."
    )
}

/// What the stats sampler tells about one camera each tick.
pub struct CamSample {
    pub name: String,
    /// The received rate when online and streaming, else None.
    pub fps: Option<f64>,
}

/// The sampler's part: minute by minute rates for each camera, the hourly
/// medians written to the database, and the check each minute.
#[derive(Default)]
pub struct FpsMonitor {
    cams: HashMap<String, FpsMinutes>,
    low: HashSet<String>,
    checked_minute: i64,
    /// Each camera's usual rate for the hour it was worked out in (the stored
    /// hours change once an hour: not read again every minute).
    usual: HashMap<String, (i64, Option<f64>)>,
}

impl FpsMonitor {
    pub fn tick(&mut self, db: &crate::db::Db, now_ms: i64, offset_s: i32, cams: &[CamSample]) {
        let now_s = now_ms.div_euclid(1000);
        let hour_ms = hour_start_ms(now_ms, offset_s);
        let names: HashSet<&str> = cams.iter().map(|c| c.name.as_str()).collect();
        self.cams.retain(|n, _| names.contains(n.as_str()));
        self.low.retain(|n| names.contains(n.as_str()));
        self.usual.retain(|n, _| names.contains(n.as_str()));
        for c in cams {
            if let Some(h) = self.cams.entry(c.name.clone()).or_default().sample(now_s, hour_ms, c.fps) {
                if let Err(e) = db.fps_hour_add(&c.name, h.hour_ms, h.fps, h.minutes as i64) {
                    warn!("camera '{}': could not keep its frame rate: {e:#}", c.name);
                }
            }
        }
        let minute = now_s.div_euclid(60);
        if minute == self.checked_minute {
            return;
        }
        self.checked_minute = minute;
        let mut low_now: HashMap<String, (f64, f64)> = HashMap::new();
        let mut usual_now: HashMap<String, f64> = HashMap::new();
        let hour_of_day = ((now_s + i64::from(offset_s)).div_euclid(3600)).rem_euclid(24) as u32;
        for c in cams {
            let Some(rate) = self.cams.get(&c.name).and_then(|m| m.recent()) else {
                self.low.remove(&c.name);
                continue;
            };
            let usual = match self.usual.get(&c.name) {
                Some(&(h, u)) if h == hour_ms => u,
                _ => {
                    // (From an hour more than 7 days back, so the same hour 7 days ago counts too.)
                    match db.fps_hours_since(&c.name, now_ms - USUAL_DAYS * DAY_MS - 3_600_000) {
                        Ok(stored) => {
                            let rows: Vec<(u32, f64)> = stored
                                .into_iter()
                                .filter(|r| r.0 < hour_ms)
                                .map(|(ms, f)| (((ms.div_euclid(1000) + i64::from(local_offset_at(ms))).div_euclid(3600)).rem_euclid(24) as u32, f))
                                .collect();
                            let u = usual_fps(&rows, hour_of_day);
                            self.usual.insert(c.name.clone(), (hour_ms, u));
                            u
                        }
                        // (Not kept: asked again next minute. Meanwhile the last one known, or no
                        // judgment at all, so a warning showing does not flicker.)
                        Err(e) => {
                            tracing::debug!("camera '{}': could not read its frame rates: {e:#}", c.name);
                            match self.usual.get(&c.name) {
                                Some(&(_, u)) => u,
                                None => continue,
                            }
                        }
                    }
                }
            };
            if let Some(u) = usual {
                usual_now.insert(c.name.clone(), u);
            }
            let low = fps_is_low(self.low.contains(&c.name), rate, usual);
            if low {
                self.low.insert(c.name.clone());
                low_now.insert(c.name.clone(), (rate, usual.unwrap_or(0.0)));
            } else {
                self.low.remove(&c.name);
            }
        }
        let mut s = shared().lock().unwrap();
        s.low = low_now;
        s.usual = usual_now;
    }
}

fn local_offset_at(ms: i64) -> i32 {
    use chrono::{Offset, TimeZone};
    chrono::Local.timestamp_millis_opt(ms).single().map_or(0, |t| t.offset().fix().local_minus_utc())
}

/// Seconds the local zone is ahead of UTC now.
pub fn local_offset_now() -> i32 {
    local_offset_at(Utc::now().timestamp_millis())
}

/// Seconds a camera must have been online before its frames count.
pub fn settle_secs() -> i64 {
    SETTLE_SECS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(day: i64, hour: u32) -> LocalDrop {
        LocalDrop { day, hour, sun: None }
    }

    /// 30 losses at 18:00-19:59 on 10 different days, plus a few spread around.
    fn dusk() -> Vec<LocalDrop> {
        let mut v: Vec<LocalDrop> = (0..30).map(|i| at(i % 10, 18 + (i as u32 % 2))).collect();
        v.extend([at(1, 3), at(2, 9), at(4, 12), at(6, 22)]);
        v
    }

    #[test]
    fn a_dusk_cluster_is_found() {
        let d: Vec<LocalDrop> = dusk().into_iter().map(|d| LocalDrop { sun: Some((6 * 60 + 30, 18 * 60 + 40)), ..d }).collect();
        let p = find_drop_pattern("Garage", &d, 28).unwrap();
        assert_eq!((p.from_hour, p.to_hour, p.in_window, p.drops), (18, 20, 30, 34));
        assert_eq!(p.near, Some("dusk"));
        assert!(p.ratio > 10.0 && p.days == 10);
        let t = single_text(&p);
        assert!(t.starts_with("Garage lost its stream 34 times in the last 28 days, 30 of them between 18:00 and 20:00 (around dusk): 11 times more"), "{t}");
        assert!(t.contains("can do this"));
    }

    #[test]
    fn without_a_place_nothing_is_said_about_dusk() {
        let p = find_drop_pattern("Garage", &dusk(), 28).unwrap();
        assert_eq!(p.near, None);
        assert!(!single_text(&p).contains("dusk"));
    }

    #[test]
    fn a_window_near_sunrise_says_dawn() {
        let d: Vec<LocalDrop> = (0..24).map(|i| LocalDrop { day: i % 8, hour: 7, sun: Some((6 * 60 + 40, 19 * 60)) }).collect();
        assert_eq!(find_drop_pattern("Porch", &d, 28).unwrap().near, Some("dawn"));
    }

    #[test]
    fn drops_spread_over_the_day_are_no_pattern() {
        let d: Vec<LocalDrop> = (0..96).map(|i| at(i / 24, (i % 24) as u32)).collect();
        assert_eq!(find_drop_pattern("Garage", &d, 28), None);
    }

    #[test]
    fn one_bad_night_is_no_pattern() {
        let mut d: Vec<LocalDrop> = (0..40).map(|i| at(3, 21 + (i % 2) as u32)).collect();
        d.extend((0..6).map(|i| at(i + 10, (i * 4) as u32)));
        assert_eq!(find_drop_pattern("Garage", &d, 28), None);
    }

    #[test]
    fn one_bad_night_with_a_few_others_is_no_pattern() {
        // A storm of losses one night, and one loss at that hour on four other days.
        let mut d: Vec<LocalDrop> = (0..40).map(|i| at(3, 21 + (i % 2) as u32)).collect();
        d.extend((0..4).map(|i| at(i + 10, 21)));
        assert_eq!(find_drop_pattern("Garage", &d, 28), None);
    }

    #[test]
    fn a_window_wraps_past_midnight() {
        let d: Vec<LocalDrop> = (0..30).map(|i| at(i % 8, [23, 0, 1][(i % 3) as usize])).collect();
        let p = find_drop_pattern("Garage", &d, 28).unwrap();
        assert_eq!((p.from_hour, p.to_hour), (23, 2));
    }

    #[test]
    fn a_night_past_midnight_counts_once() {
        // Three nights, each from 23:00 to 01:00: three nights, not six days.
        let d: Vec<LocalDrop> = (0..30).map(|i| { let n = i % 3; if i % 2 == 0 { at(n * 2, 23) } else { at(n * 2 + 1, 0) } }).collect();
        assert_eq!(find_drop_pattern("Garage", &d, 28), None);
    }

    #[test]
    fn too_few_drops_are_no_pattern() {
        let d: Vec<LocalDrop> = (0..19).map(|i| at(i, 18)).collect();
        assert_eq!(find_drop_pattern("Garage", &d, 28), None);
        let d: Vec<LocalDrop> = (0..20).map(|i| at(i, 18)).collect();
        assert!(find_drop_pattern("Garage", &d, 28).is_some());
    }

    #[test]
    fn two_cameras_sharing_hours_get_one_note() {
        let a = find_drop_pattern("Garage", &dusk(), 28).unwrap();
        let b = find_drop_pattern("Porch", &(0..30).map(|i| at(i % 9, 19 + (i as u32 % 2))).collect::<Vec<_>>(), 28).unwrap();
        let c = find_drop_pattern("Shed", &(0..30).map(|i| at(i % 9, 4)).collect::<Vec<_>>(), 28).unwrap();
        let notes = drop_notes(&[a.clone(), b, c]);
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert_eq!(notes[0].0, "Garage");
        assert_eq!(
            notes[0].1,
            "Garage and Porch both drop most between 18:00 and 21:00: something they share, such as the Wi-Fi, power or a scheduled job, might be the cause."
        );
        assert!(notes[1].1.starts_with("Shed lost its stream 30 times"));
        assert_eq!(drop_notes(&[a]).len(), 1);
    }

    #[test]
    fn only_unplanned_ends_are_recorded() {
        let real = EndFacts { enabled: true, had_video: true, on_demand: false, idle_stop: false, back_to_sub: false, hw_restart: false, clean_stop: false, hw_encode_blamed: false };
        assert!(unplanned_end(&real));
        assert!(!unplanned_end(&EndFacts { enabled: false, ..real }), "disabled, removed or replaced");
        assert!(!unplanned_end(&EndFacts { had_video: false, ..real }), "never connected");
        assert!(!unplanned_end(&EndFacts { on_demand: true, ..real }), "a battery camera");
        assert!(!unplanned_end(&EndFacts { idle_stop: true, ..real }));
        assert!(!unplanned_end(&EndFacts { back_to_sub: true, ..real }));
        assert!(!unplanned_end(&EndFacts { hw_restart: true, ..real }));
        assert!(!unplanned_end(&EndFacts { clean_stop: true, ..real }));
        assert!(!unplanned_end(&EndFacts { hw_encode_blamed: true, ..real }));
    }

    /// Feeds `minutes` minutes of a steady rate (a sample every 2 s) starting at minute `from`.
    fn feed(m: &mut FpsMinutes, from: i64, minutes: i64, fps: Option<f64>, hour_ms: i64) -> Vec<HourDone> {
        let mut out = Vec::new();
        for s in (from * 60..(from + minutes) * 60).step_by(2) {
            out.extend(m.sample(s, hour_ms, fps));
        }
        out
    }

    #[test]
    fn hours_start_on_the_local_hour() {
        assert_eq!(hour_start_ms(7_200_000 + 61_000, 0), 7_200_000);
        // 5:30 ahead of UTC: local hours start at 30 minutes past the UTC hour.
        assert_eq!(hour_start_ms(7_200_000 + 61_000, 19_800), 5_400_000);
    }

    #[test]
    fn an_hour_is_kept_with_enough_minutes_online() {
        let mut m = FpsMinutes::default();
        let mut done = feed(&mut m, 1000, 60, Some(15.0), 0);
        done.extend(m.sample(1060 * 60, 3_600_000, Some(15.0)));
        assert_eq!(done.len(), 1);
        assert_eq!((done[0].hour_ms, done[0].fps, done[0].minutes >= 58), (0, 15.0, true));
        // Only 20 online minutes in the hour: nothing kept.
        let mut m = FpsMinutes::default();
        let mut done = feed(&mut m, 2000, 20, Some(15.0), 0);
        done.extend(feed(&mut m, 2020, 40, None, 0));
        done.extend(m.sample(2060 * 60, 3_600_000, None));
        assert!(done.is_empty());
    }

    #[test]
    fn offline_minutes_are_left_out_of_the_recent_rate() {
        let mut m = FpsMinutes::default();
        feed(&mut m, 10, 11, Some(10.0), 0);
        assert_eq!(m.recent(), Some(10.0));
        // A minute offline in the last ten: no judgment.
        feed(&mut m, 21, 1, None, 0);
        feed(&mut m, 22, 5, Some(10.0), 0);
        assert_eq!(m.recent(), None);
        feed(&mut m, 27, 6, Some(10.0), 0);
        assert_eq!(m.recent(), Some(10.0));
    }

    #[test]
    fn a_lower_rate_at_night_is_normal() {
        // Seven days of 15 fps by day and 5 fps at 23:00.
        let rows: Vec<(u32, f64)> = (0..7).flat_map(|_| [(14, 15.0), (23, 5.0)]).collect();
        assert_eq!(usual_fps(&rows, 23), Some(5.0));
        assert_eq!(usual_fps(&rows, 14), Some(15.0));
        // 5 fps at night is not low (and 5 at 14:00 is).
        assert!(!fps_is_low(false, 5.0, usual_fps(&rows, 23)));
        assert!(fps_is_low(false, 5.0, usual_fps(&rows, 14)));
    }

    #[test]
    fn too_few_days_is_no_judgment() {
        let rows = [(14, 15.0), (14, 15.0), (3, 15.0)];
        assert_eq!(usual_fps(&rows, 14), None);
        assert!(!fps_is_low(false, 1.0, None));
        // A camera that usually sends under 4 fps is not judged.
        assert!(!fps_is_low(false, 0.5, Some(3.0)));
    }

    #[test]
    fn the_warning_clears_only_when_back_near_usual() {
        let usual = Some(15.0);
        assert!(!fps_is_low(false, 9.0, usual), "60% is the line");
        assert!(fps_is_low(false, 8.9, usual));
        assert!(fps_is_low(true, 11.0, usual), "still low: under 75%");
        assert!(!fps_is_low(true, 11.25, usual));
        assert!(!fps_is_low(false, 10.0, usual), "never raised, so 10 of 15 is fine");
    }

    #[test]
    fn the_warning_text() {
        let t = fps_text("Front Door", 6.0, 15.0, 15);
        assert_eq!(
            t,
            "Front Door is sending 6 fps (set to 15 fps); it usually sends 15 at this hour. A weak Wi-Fi signal, a busy network or the camera's own settings can do this. If you lowered its frame rate on purpose, this clears within a few days."
        );
        assert!(!fps_text("Front Door", 14.0, 15.0, 15).contains("set to"));
        assert!(!fps_text("Front Door", 6.0, 15.0, 0).contains("set to"));
    }
}
