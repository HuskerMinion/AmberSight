use super::*;

/// When notifications were last sent, for [alerts] min_interval / group_interval.
#[derive(Default)]
pub struct Throttle {
    per_camera: std::collections::HashMap<String, i64>,
    /// The last alert of any camera: when, and which camera sent it.
    last_any: Option<(i64, String)>,
    /// Alerts held back since the last one that went out (reported with it).
    pub held: u32,
    /// Each (camera, object type)'s visit, for alert_visit_secs: when the type
    /// was last seen, and whether an alert went out during this visit.
    visits: std::collections::HashMap<(String, String), (i64, bool)>,
    /// The alert interval of each service with a rule of its own ([alerts]
    /// service_rules), by service id. (The fields above are the default lane:
    /// every service without a rule. Visits are kept there only.)
    lanes: std::collections::HashMap<String, Throttle>,
}

/// What the alert interval says about an alert (Throttle::check).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    Go,
    /// This camera alerted within its own interval.
    Camera,
    /// Another camera alerted within [alerts] group_interval.
    Across,
}

impl Throttle {
    /// Whether an alert for `camera` at `now` (seconds) may go out; records it if so.
    #[cfg(test)]
    pub fn allow(&mut self, camera: &str, now: i64, per_camera: u32, group: u32) -> bool {
        self.check(camera, now, per_camera, group) == Hold::Go
    }

    /// Like `allow`, and which pause held it back: this camera's own, or the
    /// one across all cameras (another camera alerted just before). The pause
    /// across all cameras after this camera's own alert is its own.
    pub fn check(&mut self, camera: &str, now: i64, per_camera: u32, group: u32) -> Hold {
        let recent = |last: Option<i64>, gap: u32| gap > 0 && last.is_some_and(|t| now - t < i64::from(gap));
        let held = if recent(self.per_camera.get(camera).copied(), per_camera) {
            Hold::Camera
        } else if recent(self.last_any.as_ref().map(|l| l.0), group) {
            if self.last_any.as_ref().is_some_and(|l| l.1 == camera) {
                Hold::Camera
            } else {
                Hold::Across
            }
        } else {
            Hold::Go
        };
        if held != Hold::Go {
            self.held += 1;
            return held;
        }
        self.per_camera.insert(camera.to_string(), now);
        self.last_any = Some((now, camera.to_string()));
        Hold::Go
    }
}

/// A lane of the alert interval: None = the services without a rule of their
/// own, sharing the interval as it always was; Some(id) = a service with a
/// rule ([alerts] service_rules), with an interval of its own.
pub type Lane = Option<&'static str>;

impl Throttle {
    fn lane(&mut self, lane: Lane) -> &mut Throttle {
        match lane {
            None => self,
            Some(id) => self.lanes.entry(id.to_string()).or_default(),
        }
    }

    /// The alert interval for each lane that takes an event (`check` in each;
    /// `skip`: none applies). Ok: the lanes that send now, each with the alerts
    /// it held back since its last one (now reported). Err: every lane held
    /// it; Across only when each was held by another camera's alert.
    pub fn check_lanes(&mut self, lanes: &[Lane], camera: &str, now: i64, per_camera: u32, group: u32, skip: bool) -> Result<Vec<(Lane, u32)>, Hold> {
        let mut go = Vec::new();
        let mut across = true;
        for &lane in lanes {
            let t = self.lane(lane);
            let hold = if skip { Hold::Go } else { t.check(camera, now, per_camera, group) };
            match hold {
                Hold::Go => go.push((lane, std::mem::take(&mut t.held))),
                Hold::Camera => across = false,
                Hold::Across => {}
            }
        }
        if go.is_empty() {
            return Err(if across { Hold::Across } else { Hold::Camera });
        }
        Ok(go)
    }
}

/// Whether a service would send an alert now, as `send_alert` checks it:
/// set up (an address, token or command; a device signed up for push), and
/// for image post, the picture allowed and the event's picture there.
pub(super) fn service_ready(a: &crate::config::AlertConfig, ch: &str, pic: bool, have_thumb: bool) -> bool {
    let set = |o: &Option<String>| o.as_deref().is_some_and(|v| !v.is_empty());
    match ch {
        "push" => crate::push::any_subscribed(),
        "email" => crate::email::enabled(a),
        "telegram" => set(&a.telegram_bot_token) && set(&a.telegram_chat_id),
        "ntfy" => set(&a.ntfy_url),
        "pushover" => set(&a.pushover_token) && set(&a.pushover_user),
        "webhook" => set(&a.webhook_url),
        "home_assistant" => set(&a.ha_url) && set(&a.ha_token) && set(&a.ha_entity),
        "image_post" => set(&a.image_post_url) && pic && have_thumb,
        "action" => set(&a.action_command),
        _ => false,
    }
}

/// The lanes that take an event. `ruled`: a service the camera uses has a
/// rule; `ready`: the services the camera uses that would send. Without
/// `ruled`: the default lane, exactly as before service rules (also when none
/// is ready). Otherwise the default lane
/// when a ready service without a rule is there, and each ready service whose
/// rule accepts the event (`check_objects` false: only its hours count;
/// `ai_on`: AI checks the camera's events, see `ServiceRule::accepts`).
/// Empty: no service takes it.
pub(super) fn accepting_lanes(alerts: &crate::config::AlertConfig, ruled: bool, ready: &[&'static str], objects: &[String], check_objects: bool, ai_on: bool, minute_of_day: u32) -> Vec<Lane> {
    if !ruled {
        return vec![None];
    }
    let mut out: Vec<Lane> = Vec::new();
    if ready.iter().any(|ch| alerts.service_rule(ch).is_none()) {
        out.push(None);
    }
    for &ch in ready {
        if alerts.service_rule(ch).is_some_and(|r| r.accepts(objects, check_objects, ai_on, minute_of_day)) {
            out.push(Some(ch));
        }
    }
    out
}

/// Whether `lane` sends to service `ch`.
pub(super) fn lane_takes(alerts: &crate::config::AlertConfig, lane: Lane, ch: &str) -> bool {
    match lane {
        None => alerts.service_rule(ch).is_none(),
        Some(id) => id == ch,
    }
}

/// The kinds of thing an event shows, for "one alert per visit": the kinds of
/// car, truck... are one "vehicle", dog, cat... one "animal", other labels as
/// named, and an event without any object is "motion".
pub fn visit_types(objects: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for o in objects.iter().filter(|o| !crate::tracker::is_tag_label(o)) {
        let o = o.trim().to_lowercase();
        let t = if ["car", "truck", "bus", "motorcycle", "bicycle", "van", "vehicle"].contains(&o.as_str()) {
            "vehicle".to_string()
        } else if ["dog", "cat", "bird", "horse", "cow", "sheep", "bear", "deer", "fox", "raccoon", "squirrel", "rabbit", "animal"].contains(&o.as_str()) {
            "animal".to_string()
        } else {
            o
        };
        if !t.is_empty() && !out.contains(&t) {
            out.push(t);
        }
    }
    // ("unusual" is a tag, but an unusual event is a visit of its own: an unusual
    // person alerts even while a person's visit has alerted.)
    if objects.iter().any(|o| o.trim().eq_ignore_ascii_case("unusual")) {
        out.push("unusual".into());
    }
    if out.is_empty() {
        out.push("motion".into());
    }
    out
}

impl Throttle {
    /// One alert per visit: whether an event with these types on `camera` at
    /// `now` (seconds) may alert, because the visit of one of its types has not
    /// alerted yet. A type unseen for `window` seconds starts a new visit; every
    /// event extends its types' visits (one the visit holds too). Only
    /// `visit_sent` marks a visit as alerted, so an alert the interval holds back
    /// leaves the visit free for the next event. `window` 0 = off.
    pub fn visit(&mut self, camera: &str, types: &[String], now: i64, window: u32) -> bool {
        if window == 0 {
            return true;
        }
        let mut fresh = false;
        for t in types {
            let v = self.visits.entry((camera.to_string(), t.clone())).or_insert((now, false));
            if now - v.0 >= i64::from(window) {
                v.1 = false;
            }
            v.0 = now;
            fresh |= !v.1;
        }
        // (Forget visits long over, so the map does not grow with every type seen.)
        if self.visits.len() > 256 {
            self.visits.retain(|_, v| now - v.0 < 86_400);
        }
        fresh
    }

    /// Whether the visit of one of these types on `camera` has not alerted yet
    /// (checked again when the alert goes out: another event of the camera may
    /// have used the visit meanwhile).
    pub fn visit_open(&self, camera: &str, types: &[String]) -> bool {
        types.iter().any(|t| self.visits.get(&(camera.to_string(), t.clone())).is_none_or(|v| !v.1))
    }

    /// The alert for an event with these types went out: their visits have alerted.
    pub fn visit_sent(&mut self, camera: &str, types: &[String]) {
        for t in types {
            if let Some(v) = self.visits.get_mut(&(camera.to_string(), t.clone())) {
                v.1 = true;
            }
        }
    }
}

/// How an alert rule's alert differs from an ordinary one.
pub struct AlertOver {
    pub title: String,
    pub priority: super::notify::Priority,
    pub rule_id: String,
    /// The rule's name (the title without the camera).
    pub name: String,
}

/// The minute of the local day now.
fn local_minute_of_day() -> u32 {
    let now = chrono::Local::now();
    chrono::Timelike::hour(&now) * 60 + chrono::Timelike::minute(&now)
}

/// What an alert says was detected, for the webhook body's {event}: an
/// alert rule's name, else the first object ("person") as the title names
/// it, else "motion".
pub(super) fn event_label(ev: &Event, over: Option<&AlertOver>) -> String {
    match over {
        Some(o) => o.name.clone(),
        None => ev.objects.iter().find(|o| *o != "unusual").map(|o| o.to_lowercase()).unwrap_or_else(|| "motion".into()),
    }
}

/// What the webhook sends for an event: the event JSON, or the body set in
/// [alerts] webhook_body with its placeholders filled in.
pub(super) fn webhook_payload(alerts: &crate::config::AlertConfig, ev: &Event, event: &str) -> String {
    let Some(t) = alerts.webhook_template() else {
        return serde_json::to_string(ev).unwrap_or("{}".into());
    };
    let time = chrono::DateTime::<chrono::Utc>::from_timestamp(ev.start, 0)
        .map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_default();
    let score = serde_json::to_string(&ev.score).unwrap_or_default();
    let body = super::notify::render_webhook(
        t,
        &super::notify::WebhookVals { id: &ev.id, camera: &ev.camera, event, time: &time, score: &score, clip: ev.clip.as_deref().unwrap_or(""), thumb: ev.thumb.as_deref().unwrap_or("") },
    );
    // (Checked again with this event's values: a body that is not JSON for it
    // is not sent; the event JSON goes instead.)
    if serde_json::from_str::<serde::de::IgnoredAny>(&body).is_err() {
        warn!("webhook: the body is not JSON for event {}; sending the event JSON instead", ev.id);
        return serde_json::to_string(ev).unwrap_or("{}".into());
    }
    body
}

impl Engine {
    /// An event's picture to send out (MQTT, email).
    pub(super) fn event_picture_to_send(&self, ev: &Event) -> Option<Vec<u8>> {
        let t = ev.thumb.as_deref().filter(|t| !t.is_empty() && !t.contains(['/', '\\']))?;
        std::fs::read(self.data_dir.join("thumbs").join(format!("{t}.jpg"))).ok()
    }

    /// An event's picture for the alert services: its name, its file, and
    /// whether the file is there.
    fn event_thumb(&self, ev: &Event) -> (String, std::path::PathBuf, bool) {
        let thumb_key = ev.thumb.clone().unwrap_or("".into());
        let thumb_path = self.data_dir.join("thumbs").join(format!("{}.jpg", thumb_key));
        let have_thumb = !thumb_key.is_empty() && std::fs::exists(&thumb_path).unwrap_or(false);
        (thumb_key, thumb_path, have_thumb)
    }

    /// classic NVR-style alerts: webhook JSON POST + optional Telegram message.
    /// Uses system curl (handles https); warns if curl is unavailable.
    pub(super) fn fire_alert(&self, ev: &Event) {
        self.fire_alert_as(ev, None);
    }

    /// As `fire_alert`; `headline` is the title to use instead of "Person at
    /// Front Door" (the stranger alerts say who it was).
    pub(super) fn fire_alert_as(&self, ev: &Event, headline: Option<&str>) {
        // MQTT always reports the event (Home Assistant sensors stay accurate);
        // notifications obey the throttle.
        if let Some(m) = self.mqtt.get() {
            let jpeg = self.event_picture_to_send(ev);
            m.publish_event(ev, jpeg);
        }
        // A camera with a quiet rule waits a moment for its pictures to be checked.
        if self.hold_for_quiet(ev, headline) {
            return;
        }
        self.notify_event(ev, None, headline);
    }

    /// The notifications for an event. `over`: an alert rule's own title
    /// and priority (it skips the alert interval: it is about something
    /// specific, and the ordinary alert of the same event may have used it).
    pub(super) fn notify_event(&self, ev: &Event, over: Option<&AlertOver>, headline: Option<&str>) {
        let (alerts, cam) = {
            let c = self.config.lock().unwrap();
            (c.alerts.clone(), c.cameras.iter().find(|x| x.name == ev.camera).cloned())
        };
        // The AI review says why nothing went out. (A rule's alert is a second
        // notification: the ordinary one may have gone out.)
        let not_sent = |why: &str| {
            if over.is_none() {
                if let Err(e) = self.db.set_ai_review_alert(&ev.id, false, why) {
                    tracing::warn!("could not update the AI review of {}: {e:#}", ev.id);
                }
            }
        };
        // Switched off (an event finishing as it was switched off).
        if self.camera_off(&ev.camera) {
            tracing::debug!("{} is switched off", ev.camera);
            not_sent("switched_off");
            return;
        }
        // Paused for a while from the camera's menu.
        if self.alerts_paused_until(&ev.camera).is_some() {
            tracing::debug!("alerts for {} are paused", ev.camera);
            not_sent("paused");
            return;
        }
        // Per-camera: notifications off, or outside the camera's alert window.
        if let Some(c) = &cam {
            if c.alerts == Some(false) {
                tracing::debug!("alerts are off for {}", ev.camera);
                not_sent("alerts_off");
                return;
            }
            if let Some(w) = c.alert_schedule.as_deref().and_then(crate::config::parse_schedule) {
                let now = chrono::Local::now();
                if !crate::config::schedule_active(Some(w), chrono::Timelike::hour(&now) * 60 + chrono::Timelike::minute(&now)) {
                    tracing::debug!("alert for {} outside its alert window", ev.camera);
                    not_sent("alert_window");
                    return;
                }
            }
        }
        // "Notify only for" objects: other objects are still detected, recorded and
        // listed. Sounds, doorbell presses and packages always go out. (Rules and
        // zone events say their own thing and skip it.)
        if over.is_none() && !ev.objects.first().is_some_and(|o| crate::tracker::is_zone_tag(o)) {
            if let Some(c) = &cam {
                if !c.notifies_for_event(&ev.objects, super::ai_check::ai_active(self, c), local_minute_of_day()) {
                    tracing::debug!("alert for event {} on {} skipped: not one of its notify-only objects", ev.id, ev.camera);
                    not_sent("notify_objects");
                    return;
                }
                // Areas that never notify: everything that confirmed the event stood in one.
                if !c.alert_ignore_polys.is_empty() {
                    let silenced = self.db.ai_review(&ev.id).ok().flatten().is_some_and(|d| super::noisy::silenced_by_area(c, &ev.objects, &d, local_minute_of_day()));
                    if silenced {
                        tracing::debug!("alert for event {} on {} skipped: inside an area that does not notify", ev.id, ev.camera);
                        not_sent("notify_area");
                        return;
                    }
                }
            }
        }
        let per_camera = cam.as_ref().and_then(|c| c.alert_interval).unwrap_or(alerts.min_interval);
        let uses = |ch: &str| cam.as_ref().is_none_or(|c| c.uses_channel(ch));
        let zone_event = ev.objects.first().is_some_and(|o| crate::tracker::is_zone_tag(o));
        // Each service's own objects and hours ([alerts] service_rules): the
        // services that take this event, in their lanes of the alert interval.
        // (Rules and zone events say their own thing: only the hours count.)
        // (Without any rule: the one lane as always, nothing more looked up.)
        let mut lanes = if alerts.service_rules.values().all(|r| r.is_empty()) {
            vec![None]
        } else {
            let pic = alerts.picture_for(cam.as_ref());
            let have_thumb = self.event_thumb(ev).2;
            let ai_on = cam.as_ref().is_some_and(|c| super::ai_check::ai_active(self, c));
            let ready: Vec<&'static str> = crate::config::ALERT_CHANNELS.iter().copied().filter(|ch| uses(ch) && service_ready(&alerts, ch, pic, have_thumb)).collect();
            let ruled = crate::config::ALERT_CHANNELS.iter().any(|ch| uses(ch) && alerts.service_rule(ch).is_some());
            accepting_lanes(&alerts, ruled, &ready, &ev.objects, over.is_none() && !zone_event, ai_on, local_minute_of_day())
        };
        if lanes.is_empty() {
            tracing::debug!("alert for event {} on {} skipped: no service takes it (service rules)", ev.id, ev.camera);
            not_sent("service_rules");
            return;
        }
        // One alert per visit: a type whose visit already alerted does not alert
        // again (every event extends the visit). Like the interval, rules,
        // deliveries and zone events skip it, and so do doorbell presses and
        // sounds, which always notify. Each lane keeps its own visits: a lane
        // goes on when the visit of one of the types has not alerted in it.
        let mut visit = None;
        if let Some(secs) = cam.as_ref().and_then(|c| c.alert_visit_secs).filter(|s| *s > 0) {
            let always = ev.objects.iter().any(|o| crate::config::always_notifies(o));
            if over.is_none() && !super::packages::is_package_event(ev) && !zone_event && !always {
                let types = visit_types(&ev.objects);
                let now = chrono::Utc::now().timestamp();
                {
                    let mut th = self.alert_throttle.lock().unwrap();
                    let mut open = Vec::new();
                    // (Every lane's visits are extended.)
                    for &lane in &lanes {
                        if th.lane(lane).visit(&ev.camera, &types, now, secs) {
                            open.push(lane);
                        }
                    }
                    lanes = open;
                }
                visit = Some(types);
                if lanes.is_empty() {
                    tracing::debug!("alert for event {} on {} skipped: the visit already alerted", ev.id, ev.camera);
                    not_sent("alert_visit");
                    return;
                }
            }
        }
        let go = {
            let mut th = self.alert_throttle.lock().unwrap();
            // (Two events of one camera may pass the visit gate at once: only the
            // first to get here uses the visit, in each lane.)
            if let Some(types) = &visit {
                lanes.retain(|&lane| th.lane(lane).visit_open(&ev.camera, types));
                if lanes.is_empty() {
                    tracing::debug!("alert for event {} on {} skipped: the visit already alerted", ev.id, ev.camera);
                    drop(th);
                    not_sent("alert_visit");
                    return;
                }
            }
            // (Deliveries and zone events skip it: a loitering alert right
            // after a motion alert must still be told.)
            let skip = over.is_some() || super::packages::is_package_event(ev) || zone_event;
            match th.check_lanes(&lanes, &ev.camera, chrono::Utc::now().timestamp(), per_camera, alerts.group_interval, skip) {
                Ok(go) => {
                    // (A lane's visit has alerted only now that its alert goes out.)
                    if let Some(types) = &visit {
                        for &(lane, _) in &go {
                            th.lane(lane).visit_sent(&ev.camera, types);
                        }
                    }
                    go
                }
                Err(hold) => {
                    tracing::debug!("alert for event {} on {} held back by the alert interval ({hold:?})", ev.id, ev.camera);
                    drop(th);
                    // (The AI review says which pause: "across" when another camera's alert used it.)
                    if let Err(e) = self.db.set_ai_review_alert_with(&ev.id, false, "alert_interval", hold == Hold::Across) {
                        tracing::warn!("could not update the AI review of {}: {e:#}", ev.id);
                    }
                    return;
                }
            }
        };
        for (lane, held) in go {
            let takes = |ch: &str| uses(ch) && lane_takes(&alerts, lane, ch);
            self.send_alert(ev, over, headline, &alerts, cam.as_ref(), &takes, held);
        }
    }

    /// Send an event's alert to the services `uses` picks, saying `held`
    /// alerts were held back since the last one (each lane of the alert
    /// interval sends its own).
    #[allow(clippy::too_many_arguments)]
    fn send_alert(&self, ev: &Event, over: Option<&AlertOver>, headline: Option<&str>, alerts: &crate::config::AlertConfig, cam: Option<&crate::config::CameraConfig>, uses: &dyn Fn(&str) -> bool, held: u32) {
        // The picture goes to the services only when the camera (or [alerts]) allows it.
        let pic = alerts.picture_for(cam);
        if uses("email") {
            self.send_email(ev, alerts, pic);
        }
        let endpoint = alerts.webhook_url.clone().filter(|u| !u.is_empty() && uses("webhook"));
        let bot = alerts.telegram_bot_token.clone().filter(|t| !t.is_empty() && uses("telegram"));
        let chat = alerts.telegram_chat_id.clone().filter(|c| !c.is_empty());
        let base = alerts.telegram_api_url.clone().unwrap_or("https://api.telegram.org".into());
        let ntfy = alerts.ntfy_url.clone().filter(|u| !u.is_empty() && uses("ntfy"));
        let pushover = match (&alerts.pushover_token, &alerts.pushover_user) {
            (Some(t), Some(u)) if !t.is_empty() && !u.is_empty() && uses("pushover") => Some((t.clone(), u.clone())),
            _ => None,
        };
        // Title/body for the picture services: "Person at Front Door", local time.
        let mut priority = super::notify::Priority::parse(cam.and_then(|c| c.alert_priority.as_deref()).or(alerts.priority.as_deref()));
        let unusual_mode = cam.and_then(|c| c.unusual.as_ref()).map(|u| u.mode().to_string()).filter(|m| m != "tag" && ev.objects.iter().any(|o| o == "unusual"));
        let first = ev.objects.iter().find(|o| *o != "unusual");
        let what = first.map(|o| { let mut c = o.chars(); c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default() });
        let note_title = if let Some(o) = over {
            priority = o.priority;
            o.title.clone()
        } else if let Some(h) = headline {
            // (A stranger headline names who it was; an unusual event keeps its priority.)
            if let Some(mode) = &unusual_mode {
                priority = if mode == "alert" { super::notify::Priority::High } else { super::notify::Priority::Low };
            }
            h.to_string()
        } else if let Some(mode) = &unusual_mode {
            // "Unusual: person at Back Gate at 3:12 AM"
            priority = if mode == "alert" { super::notify::Priority::High } else { super::notify::Priority::Low };
            let at = chrono::DateTime::<chrono::Utc>::from_timestamp(ev.start, 0).map(|t| t.with_timezone(&chrono::Local).format("%-I:%M %p").to_string()).unwrap_or_default();
            format!("Unusual: {} at {} at {}", first.map_or("motion".to_string(), |o| o.to_lowercase()), ev.camera, at)
        } else {
            format!("{} at {}", what.clone().unwrap_or_else(|| "Motion".into()), ev.camera)
        };
        let note_body = format!(
            "{}{}{}",
            chrono::DateTime::<chrono::Utc>::from_timestamp(ev.start, 0)
                .map(|t| t.with_timezone(&chrono::Local).format("%a %-I:%M:%S %p").to_string())
                .unwrap_or_default(),
            if ev.objects.is_empty() { String::new() } else { format!(" · {}", ev.objects.join(", ")) },
            if held > 0 { format!(" (+{held} more since the last alert)") } else { String::new() }
        );
        // (Tags made by rules, zones and plates hold names with spaces and commas: not push tags.)
        let mut note_tags: Vec<String> = ev.objects.iter().filter(|o| !crate::tracker::is_tag_label(o)).take(3).cloned().collect();
        note_tags.push("camera".into());
        let link = alerts.link_base().map(|u| {
            let cam: String = url::form_urlencoded::byte_serialize(ev.camera.as_bytes()).collect();
            format!("{u}/?alert={}&cam={cam}&at={}", ev.camera_id, ev.start * 1000)
        });
        let ntfy_token = alerts.ntfy_token.clone();
        let po_extra = (alerts.pushover_device.clone(), alerts.pushover_sound.clone());
        let payload = webhook_payload(alerts, ev, &event_label(ev, over));
        let ev_id = ev.id.clone();
        let tg_what = match over {
            Some(o) => o.name.clone(),
            None => ev.objects.first().filter(|o| crate::tracker::is_zone_tag(o)).cloned().unwrap_or_else(|| "motion".into()),
        };
        let tg_when = chrono::DateTime::<chrono::Utc>::from_timestamp(ev.start, 0)
            .map(|t| t.format("%Y-%m-%d %H:%M UTC").to_string())
            .unwrap_or("?".into());
        let tg_more = if held > 0 { format!(" (+{held} more since the last alert)") } else { String::new() };
        let tg_text = match headline.filter(|_| over.is_none()) {
            Some(h) => format!("AmberSight: {h} at {tg_when}{tg_more}"),
            None => format!("AmberSight: {tg_what} on {} at {tg_when}{tg_more}", ev.camera),
        };
        let action = alerts.action_command.clone().filter(|c| !c.is_empty() && uses("action"));
        // (Image post sends nothing but the picture.)
        let imgpost = alerts.image_post_url.clone().filter(|u| !u.is_empty() && uses("image_post") && pic);
        let ha_url = alerts.ha_url.clone().filter(|u| !u.is_empty() && uses("home_assistant"));
        let ha_token = alerts.ha_token.clone().filter(|t| !t.is_empty());
        let ha_entity = alerts.ha_entity.clone().filter(|t| !t.is_empty());
        let push = uses("push") && crate::push::any_subscribed();
        if endpoint.is_none() && ntfy.is_none() && pushover.is_none() && (bot.is_none() || chat.is_none())
            && action.is_none() && imgpost.is_none() && ha_url.is_none() && !push {
            return;
        }
        let (thumb_key, thumb_path, have_thumb) = self.event_thumb(ev);
        // What may leave the server: Telegram, ntfy and Pushover get the
        // picture itself. (Browser and app push carry only its address here,
        // encrypted; the device fetches it from this server, signed in.)
        let send_thumb = have_thumb && pic;
        // Browser notifications: tapping one opens this camera at the alert;
        // the picture is fetched by the browser itself (signed in).
        let push_msg = push.then(|| {
            let cam: String = url::form_urlencoded::byte_serialize(ev.camera.as_bytes()).collect();
            crate::push::Message {
                title: note_title.clone(),
                body: note_body.clone(),
                url: format!("/?alert={}&cam={cam}&at={}", ev.camera_id, ev.start * 1000),
                tag: match over {
                    Some(o) => format!("rule-{}-{}", crate::config::slug(&o.rule_id), crate::config::slug(&ev.camera)),
                    None => format!("cam-{}", crate::config::slug(&ev.camera)),
                },
                image: have_thumb.then(|| format!("/api/events/{thumb_key}/thumb")),
                urgent: matches!(priority, super::notify::Priority::High | super::notify::Priority::Urgent),
                kind: crate::push::MsgType::Event,
                camera: Some(ev.camera.clone()),
                camera_id: Some(ev.camera_id),
                event_id: Some(ev.id.clone()),
                labels: ev.objects.clone(),
                at_ms: Some(ev.start * 1000),
            }
        });
        let push_cam = ev.camera.clone();
        thread::spawn({
            let endpoint = endpoint.clone();
            let payload = payload.clone();
            let ev_id = ev_id.clone();
            let bot = bot.clone();
            let chat = chat.clone();
            let base = base.clone();
            let tg_text = tg_text.clone();
            let ntfy = ntfy.clone();
            let action = action.clone();
            let imgpost = imgpost.clone();
            let ha_url = ha_url.clone();
            let ha_token = ha_token.clone();
            let ha_entity = ha_entity.clone();
            let have_thumb = have_thumb;
            let clip_path = self.data_dir.join("clips").join(format!("{}.mp4", ev_id));
            let thumb_path = thumb_path;
            let have_thumb = have_thumb;
            move || {
                // On its own, so a slow push service never delays the other channels.
                if let Some(m) = push_msg {
                    thread::spawn(move || {
                        crate::push::send(&crate::push::Audience::Camera(push_cam), &m);
                    });
                }
                let post = |url: String, body: String, label: String| {
                    let args: Vec<String> = ["-s", "-m", "10", "-X", "POST", "-H", "Content-Type: application/json", "--data", &body, &url].iter().map(|s| s.to_string()).collect();
                    let status = crate::child::curl(&args).map(|o| o.status);
                    match status {
                        Ok(s) if s.success() => {}
                        Ok(_) => warn!("{}: POST failed for event {}", label, ev_id),
                        Err(_) => warn!("{}: curl not available; event {} not delivered", label, ev_id),
                    }
                };
                if let Some(url) = endpoint {
                    post(url, payload, "webhook".into());
                }
                if let (Some(tok), Some(cid)) = (bot, chat) {
                    if send_thumb {
                        // classic-style alert with picture: sendPhoto + caption.
                        let f_chat = format!("chat_id={}", cid);
                        let f_cap = format!("caption={}", tg_text);
                        let f_photo = format!("photo=@{}", thumb_path.to_string_lossy());
                        let f_url = format!("{}/bot{}/sendPhoto", base.trim_end_matches('/'), tok);
                        // (On curl's stdin: the URL holds the bot token.)
                        let args: Vec<String> = ["-s", "-m", "20", "-X", "POST", "-F", &f_chat, "-F", &f_cap, "-F", &f_photo, &f_url].iter().map(|s| s.to_string()).collect();
                        let r = crate::child::curl(&args).map(|o| o.status);
                        match r {
                            Ok(s) if s.success() => {}
                            Ok(_) => warn!("telegram: sendPhoto failed for event {}", ev_id),
                            Err(_) => warn!("telegram: curl not available; event {} not delivered", ev_id),
                        }
                    } else {
                        let url = format!("{}/bot{}/sendMessage", base.trim_end_matches('/'), tok);
                        let body = format!(
                            "{{\"chat_id\":\"{}\",\"text\":\"{}\"}}",
                            cid,
                            tg_text.replace("\"", "\\\""),
                        );
                        post(url, body, "telegram".into());
                    }
                }
                let note = super::notify::Note {
                    title: &note_title,
                    body: &note_body,
                    tags: &note_tags,
                    priority,
                    click: link.as_deref(),
                    image: if send_thumb { Some(thumb_path.as_path()) } else { None },
                };
                if let Some(url) = ntfy {
                    super::notify::send_ntfy(&url, ntfy_token.as_deref(), &note);
                }
                if let Some((token, user)) = pushover {
                    let api = std::env::var("AMBERSIGHT_PUSHOVER_API").unwrap_or_else(|_| "https://api.pushover.net/1/messages.json".into());
                    let p = super::notify::Pushover { token: &token, user: &user, device: po_extra.0.as_deref(), sound: po_extra.1.as_deref(), api_url: &api };
                    super::notify::send_pushover(&p, &note);
                }
                if let Some(cmd) = action {
                    // Action set: whitespace-split argv, no shell; {image}/{clip}
                    // macros expand to the event thumbnail and clip paths.
                    let img_s = thumb_path.to_string_lossy().into_owned();
                    let clip_s = clip_path.to_string_lossy().into_owned();
                    // (A command alone runs too; runs of spaces part arguments once.)
                    let argv: Vec<String> = cmd.split_whitespace().map(|a| a.replace("{image}", &img_s).replace("{clip}", &clip_s)).collect();
                    if !argv.is_empty() {
                        let head = argv[0].clone();
                        let rest: Vec<String> = argv.iter().skip(1).map(|s| s.clone()).collect();
                        let r = std::process::Command::new(head.clone()).args(&rest)
                            .stdout(std::process::Stdio::null())
                            .stderr(std::process::Stdio::null())
                            .status();
                        match r {
                            Ok(s) if s.success() => {}
                            Ok(_) => warn!("action: program failed for event {}", ev_id),
                            Err(_) => warn!("action: could not run {} for event {}", head, ev_id),
                        }
                    }
                }
                if let Some(url) = imgpost {
                    // Image posting: raw JPEG body.
                    if have_thumb {
                        let mut cargs: Vec<String> = vec![
                            "-s".into(), "-m".into(), "15".into(), "-X".into(), "POST".into(),
                            "-H".into(), "Content-Type: image/jpeg".into(),
                            "--data-binary".into(), format!("@{}", thumb_path.to_string_lossy()),
                        ];
                        cargs.push(url);
                        let r = crate::child::curl(&cargs).map(|o| o.status);
                        match r {
                            Ok(s) if s.success() => {}
                            Ok(_) => warn!("image post: failed for event {}", ev_id),
                            Err(_) => warn!("image post: curl not available"),
                        }
                    }
                }
                if let (Some(u), Some(tok), Some(ent)) = (ha_url, ha_token, ha_entity) {
                    // Home Assistant service call: switch.turn_on the bound entity.
                    let body = format!("{{\"entity_id\":\"{}\"}}", ent);
                    let cargs: Vec<String> = vec![
                        "-s".into(), "-m".into(), "10".into(), "-X".into(), "POST".into(),
                        "-H".into(), format!("Authorization: Bearer {}", tok),
                        "-H".into(), "Content-Type: application/json".into(),
                        "--data".into(), body,
                        format!("{}/api/services/switch/turn_on", u.trim_end_matches('/')),
                    ];
                    let r = crate::child::curl(&cargs).map(|o| o.status);
                    match r {
                        Ok(s) if s.success() => {}
                        Ok(_) => warn!("home assistant: service call failed for event {}", ev_id),
                        Err(_) => warn!("home assistant: curl not available"),
                    }
                }
            }
        });
    }

    /// Email for a finished event (non-blocking).
    fn send_email(&self, ev: &Event, alerts: &crate::config::AlertConfig, picture: bool) {
        let want_mail = crate::email::enabled(alerts);
        if !want_mail {
            return;
        }
        let jpeg = if picture { self.event_picture_to_send(ev) } else { None };
        {
            let (alerts, ev) = (alerts.clone(), ev.clone());
            thread::spawn(move || {
                if let Err(e) = crate::email::send(&alerts, &ev, jpeg) {
                    warn!("email: event {}: {e:#}", ev.id);
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Throttle;

    #[test]
    fn no_limits_lets_everything_through() {
        let mut t = Throttle::default();
        assert!((0..5).all(|i| t.allow("A", 100 + i, 0, 0)));
        assert_eq!(t.held, 0);
    }

    #[test]
    fn per_camera_gap() {
        let mut t = Throttle::default();
        assert!(t.allow("A", 0, 60, 0));
        assert!(!t.allow("A", 30, 60, 0));
        assert!(t.allow("B", 30, 60, 0)); // other camera unaffected
        assert!(t.allow("A", 60, 60, 0));
        assert_eq!(t.held, 1);
    }

    #[test]
    fn group_gap_spans_cameras() {
        let mut t = Throttle::default();
        assert!(t.allow("A", 0, 0, 20));
        assert!(!t.allow("B", 5, 0, 20));
        assert!(!t.allow("C", 19, 0, 20));
        assert!(t.allow("C", 20, 0, 20));
        assert_eq!(t.held, 2);
    }

    #[test]
    fn the_group_gap_after_a_cameras_own_alert_is_its_own() {
        use super::Hold;
        let mut t = Throttle::default();
        assert_eq!(t.check("A", 0, 0, 20), Hold::Go);
        assert_eq!(t.check("A", 10, 0, 20), Hold::Camera, "A's own alert holds it");
        assert_eq!(t.check("B", 10, 0, 20), Hold::Across, "another camera's alert holds B");
        assert_eq!(t.check("B", 20, 0, 20), Hold::Go);
        assert_eq!(t.check("A", 25, 0, 20), Hold::Across, "now B sent the last one");
        assert_eq!(t.check("B", 25, 0, 20), Hold::Camera);
    }

    #[test]
    fn held_back_alerts_do_not_restart_the_gap() {
        let mut t = Throttle::default();
        assert!(t.allow("A", 0, 60, 0));
        assert!(!t.allow("A", 50, 60, 0));
        assert!(t.allow("A", 61, 60, 0));
    }
}

#[cfg(test)]
mod visit_tests {
    use super::*;

    fn t(l: &[&str]) -> Vec<String> {
        visit_types(&l.iter().map(|x| x.to_string()).collect::<Vec<_>>())
    }

    /// An event as notify_event handles it with no alert interval: the visit
    /// gate, and the alert going out when it lets the event through.
    fn go(th: &mut Throttle, cam: &str, types: &[String], now: i64, window: u32) -> bool {
        let ok = th.visit(cam, types, now, window);
        if ok {
            th.visit_sent(cam, types);
        }
        ok
    }

    #[test]
    fn a_visit_holds_the_same_type_and_every_event_extends_it() {
        let mut th = Throttle::default();
        let person = t(&["person"]);
        assert!(go(&mut th, "Yard", &person, 1000, 120), "the first one starts a visit");
        assert!(!go(&mut th, "Yard", &person, 1060, 120), "within the window: held");
        // The held event moved "last seen" to 1060, so 1170 is still the same visit
        // (110 s after it, though 170 s after the alert).
        assert!(!go(&mut th, "Yard", &person, 1170, 120));
        assert!(go(&mut th, "Yard", &person, 1290, 120), "120 s without the type: a new visit");
        assert!(go(&mut th, "Gate", &person, 1291, 120), "another camera has its own visits");
    }

    #[test]
    fn another_type_alerts_at_once_and_an_event_with_one_new_type_goes_out() {
        let mut th = Throttle::default();
        assert!(go(&mut th, "Yard", &t(&["person"]), 1000, 120));
        assert!(go(&mut th, "Yard", &t(&["dog"]), 1010, 120), "a dog while the person is out");
        assert!(!go(&mut th, "Yard", &t(&["cat"]), 1020, 120), "cat and dog are one animal type");
        assert!(go(&mut th, "Yard", &t(&["person", "car"]), 1030, 120), "the car is new");
        assert!(!go(&mut th, "Yard", &t(&["truck", "person"]), 1040, 120));
        assert!(go(&mut th, "Yard", &t(&[]), 1050, 120), "plain motion is a type of its own");
        assert!(go(&mut th, "Yard", &t(&["unusual"]), 1060, 120), "an unusual event is not plain motion");
        assert!(go(&mut th, "Gate", &t(&["person"]), 1000, 120));
        assert!(go(&mut th, "Gate", &t(&["person", "unusual"]), 1010, 120), "an unusual person alerts during a person's visit");
    }

    #[test]
    fn an_alert_the_interval_held_back_leaves_the_visit_free() {
        // alert_interval 60: a person alerts at 1000; a car at 1020 is new for the
        // visit rule but the interval holds it, so its visit has not alerted.
        let mut th = Throttle::default();
        let car = t(&["car"]);
        assert!(go(&mut th, "Yard", &t(&["person"]), 1000, 120) && th.allow("Yard", 1000, 60, 0));
        assert!(th.visit("Yard", &car, 1020, 120) && !th.allow("Yard", 1020, 60, 0), "the interval holds the car");
        // The next car event may still alert, and does once the interval allows it.
        assert!(th.visit("Yard", &car, 1070, 120) && th.allow("Yard", 1070, 60, 0));
        th.visit_sent("Yard", &car);
        assert!(!th.visit("Yard", &car, 1100, 120), "now the car's visit has alerted");
        // Two events that passed the gate together: the second finds the visit used.
        assert!(th.visit("Yard", &t(&["dog"]), 1110, 120) && th.visit("Yard", &t(&["dog"]), 1110, 120));
        assert!(th.visit_open("Yard", &t(&["dog"])));
        th.visit_sent("Yard", &t(&["dog"]));
        assert!(!th.visit_open("Yard", &t(&["dog"])), "the second one is held");
    }

    #[test]
    fn off_by_default() {
        let mut th = Throttle::default();
        for now in [1000, 1001, 1002] {
            assert!(go(&mut th, "Yard", &t(&["person"]), now, 0));
        }
        assert!(th.visits.is_empty(), "nothing is tracked while it is off");
    }
}

#[cfg(test)]
mod picture_and_webhook_tests {
    use super::*;
    use crate::engine::notify::stub;

    fn ev(id: &str, camera: &str, thumb: Option<&str>) -> Event {
        Event { id: id.into(), camera_id: 3, camera: camera.into(), start: 1_764_000_000, end: 1_764_000_012, score: 0.87, clip: Some(format!("/api/clips/{id}")), thumb: thumb.map(String::from), objects: vec!["person".into(), "car".into()], protect: false }
    }

    #[test]
    fn without_a_webhook_body_the_event_json_goes_out_unchanged() {
        let e = ev("e1", "Front \"Door\"", Some("e1"));
        let old = r#"{"id":"e1","camera_id":3,"camera":"Front \"Door\"","start":1764000000,"end":1764000012,"score":0.87,"clip":"/api/clips/e1","thumb":"e1","objects":["person","car"],"protect":false}"#;
        for body in [None, Some(""), Some("  \n"), Some("{\"not\": {camera}}")] {
            let a = crate::config::AlertConfig { webhook_body: body.map(String::from), ..Default::default() };
            let p = webhook_payload(&a, &e, "person");
            assert_eq!(p, old, "{body:?}");
            assert_eq!(p, serde_json::to_string(&e).unwrap());
        }
    }

    #[test]
    fn a_webhook_body_is_filled_in() {
        let a = crate::config::AlertConfig { webhook_body: Some(r#"{"msgtype":"markdown","markdown":{"content":"**{camera}**: {event} at {time} ({score}, {id}, {clip}, {thumb}) {other}"}}"#.into()), ..Default::default() };
        let mut e = ev("e1", "Front \"Door\" 🙂", None);
        e.clip = None;
        let p = webhook_payload(&a, &e, &event_label(&e, None));
        let v: serde_json::Value = serde_json::from_str(&p).unwrap();
        let when = chrono::DateTime::<chrono::Utc>::from_timestamp(1_764_000_000, 0).unwrap().with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M:%S").to_string();
        assert_eq!(v["markdown"]["content"], format!("**Front \"Door\" 🙂**: person at {when} (0.87, e1, , ) {{other}}"));
        // What was detected: the first object, else motion; a rule's name.
        let mut m = ev("e2", "Yard", None);
        m.objects = vec!["unusual".into(), "Dog".into()];
        assert_eq!(event_label(&m, None), "dog");
        m.objects.clear();
        assert_eq!(event_label(&m, None), "motion");
        let over = AlertOver { title: "Gate open at Yard".into(), priority: super::super::notify::Priority::High, rule_id: "r1".into(), name: "Gate open".into() };
        assert_eq!(event_label(&m, Some(&over)), "Gate open");
    }

    #[test]
    fn the_picture_switch_global_and_per_camera() {
        let cam = |v: Option<bool>| crate::config::CameraConfig { alert_picture: v, ..toml::from_str::<crate::config::Config>("[[cameras]]\nname = \"A\"\nurl = \"rtsp://x/a\"").unwrap().cameras.remove(0) };
        for (global, own, want) in [
            (None, None, true),
            (Some(true), None, true),
            (Some(false), None, false),
            (None, Some(false), false),
            (Some(true), Some(false), false),
            (Some(false), Some(true), true),
            (Some(false), Some(false), false),
        ] {
            let a = crate::config::AlertConfig { alert_picture: global, ..Default::default() };
            assert_eq!(a.picture_for(Some(&cam(own))), want, "{global:?} {own:?}");
            if own.is_none() {
                assert_eq!(a.picture_for(None), want, "no camera: [alerts]");
            }
        }
        // Read from the config file; unset stays unset (written back as it was).
        let c: crate::config::Config = toml::from_str("[alerts]\nalert_picture = false\n[[cameras]]\nname = \"A\"\nurl = \"rtsp://x/a\"\nalert_picture = true\n[[cameras]]\nname = \"B\"\nurl = \"rtsp://x/b\"\n").unwrap();
        assert!(c.alerts.picture_for(Some(&c.cameras[0])) && !c.alerts.picture_for(Some(&c.cameras[1])));
        let back = toml::to_string(&crate::config::AlertConfig::default()).unwrap();
        assert!(!back.contains("alert_picture") && !back.contains("webhook_body"));
    }

    /// One alert through every service that can carry the picture (each at a
    /// local stub), with the picture switch as given; `want` requests are
    /// waited for. Returns (method, path, body length) of each.
    fn send_through_all(id: &str, global: &str, own: &str, want: usize) -> Vec<(String, String, usize)> {
        let (base, seen) = stub::serve(|_| (200, r#"{"ok":true}"#));
        let thumbs = std::env::temp_dir().join("thumbs");
        std::fs::create_dir_all(&thumbs).unwrap();
        let key = format!("{id}-{}", std::process::id());
        std::fs::write(thumbs.join(format!("{key}.jpg")), [0xffu8, 0xd8, 0xff, 0xd9]).unwrap();
        let cfg: crate::config::Config = toml::from_str(&format!(
            "[alerts]\nwebhook_url = \"{base}/hook\"\nntfy_url = \"{base}/ntfy\"\nimage_post_url = \"{base}/img\"\ntelegram_bot_token = \"tok\"\ntelegram_chat_id = \"42\"\ntelegram_api_url = \"{base}/tg\"\n{global}\n[[cameras]]\nname = \"Yard\"\nurl = \"rtsp://x/a\"\n{own}\n"
        ))
        .unwrap();
        let e = Engine::for_test(cfg);
        let mut event = ev(&key, "Yard", Some(&key));
        event.start = chrono::Utc::now().timestamp();
        e.notify_event(&event, None, None);
        assert!(stub::wait_for(&seen, want), "{:?}", seen.lock().unwrap().iter().map(|r| r.path.clone()).collect::<Vec<_>>());
        // (Anything more would come right after: the services are sent one after another.)
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let _ = std::fs::remove_file(thumbs.join(format!("{key}.jpg")));
        let got = seen.lock().unwrap();
        got.iter().map(|r| (r.method.clone(), r.path.split('?').next().unwrap_or("").to_string(), r.body.len())).collect()
    }

    fn has(got: &[(String, String, usize)], method: &str, path: &str) -> bool {
        got.iter().any(|(m, p, _)| m == method && p == path)
    }

    #[test]
    fn the_picture_goes_to_each_service_only_when_allowed() {
        if !stub::have_curl() {
            return;
        }
        // On (the default): Telegram sends the photo, ntfy attaches it, image post posts it.
        let on = send_through_all("pic-on", "", "", 4);
        assert!(has(&on, "POST", "/tg/bottok/sendPhoto") && has(&on, "PUT", "/ntfy") && has(&on, "POST", "/img") && has(&on, "POST", "/hook"), "{on:?}");
        assert!(on.iter().any(|(_, p, n)| p == "/img" && *n == 4), "the JPEG itself: {on:?}");
        // Off for all: text only, and no image post at all.
        let off = send_through_all("pic-off", "alert_picture = false", "", 3);
        assert!(has(&off, "POST", "/tg/bottok/sendMessage") && has(&off, "POST", "/ntfy") && has(&off, "POST", "/hook"), "{off:?}");
        assert!(!has(&off, "POST", "/img") && !has(&off, "PUT", "/ntfy") && !has(&off, "POST", "/tg/bottok/sendPhoto"), "{off:?}");
        assert_eq!(off.len(), 3, "{off:?}");
        // Off for this camera only.
        let cam_off = send_through_all("pic-cam-off", "", "alert_picture = false", 3);
        assert!(!has(&cam_off, "POST", "/img") && has(&cam_off, "POST", "/ntfy") && has(&cam_off, "POST", "/tg/bottok/sendMessage"), "{cam_off:?}");
        // Off for all, on for this camera: its own setting wins.
        let cam_on = send_through_all("pic-cam-on", "alert_picture = false", "alert_picture = true", 4);
        assert!(has(&cam_on, "POST", "/img") && has(&cam_on, "PUT", "/ntfy") && has(&cam_on, "POST", "/tg/bottok/sendPhoto"), "{cam_on:?}");
    }
}

#[cfg(test)]
mod service_rule_tests {
    use super::*;
    use crate::engine::notify::stub;
    use serde_json::Value;

    fn alerts(toml_text: &str) -> crate::config::AlertConfig {
        toml::from_str(toml_text).unwrap()
    }

    fn o(l: &[&str]) -> Vec<String> {
        l.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn without_rules_there_is_the_one_lane_as_before() {
        let a = alerts("");
        for ready in [&["email", "push", "ntfy"][..], &[]] {
            assert_eq!(accepting_lanes(&a, false, ready, &o(&["car"]), true, true, 600), vec![None], "{ready:?}");
        }
        for ch in crate::config::ALERT_CHANNELS {
            assert!(lane_takes(&a, None, ch), "{ch}");
        }
        // A rule only for a service this camera does not use (or that is not set
        // up), or one that limits nothing: as before.
        let a = alerts("[service_rules.push]\nobjects = [\"person\"]\n[service_rules.email]\nobjects = []\n");
        assert_eq!(accepting_lanes(&a, false, &["email", "ntfy"], &o(&["car"]), true, true, 600), vec![None]);
        // (A camera using push, with no device signed up: email still takes it in the default lane.)
        assert_eq!(accepting_lanes(&a, true, &["email", "ntfy"], &o(&["car"]), true, true, 600), vec![None]);
        assert!(lane_takes(&a, None, "email") && !lane_takes(&a, None, "push"));
        // The one lane checks the interval exactly as Throttle::check did.
        let (mut lanes, mut plain) = (Throttle::default(), Throttle::default());
        for (cam, now) in [("A", 0), ("A", 10), ("B", 15), ("A", 70), ("A", 80)] {
            let want = plain.check(cam, now, 60, 20);
            let got = lanes.check_lanes(&[None], cam, now, 60, 20, false);
            match want {
                Hold::Go => assert_eq!(got, Ok(vec![(None, std::mem::take(&mut plain.held))]), "{cam} {now}"),
                h => assert_eq!(got, Err(h), "{cam} {now}"),
            }
        }
        assert!(lanes.lanes.is_empty());
    }

    #[test]
    fn each_ready_service_takes_what_its_rule_accepts() {
        let a = alerts("[service_rules.push]\nobjects = [\"person\"]\n[service_rules.ntfy]\nhours = \"22:00-06:00\"\n");
        let ready = ["push", "email", "ntfy"];
        let noon = 12 * 60;
        let night = 23 * 60;
        assert_eq!(accepting_lanes(&a, true, &ready, &o(&["car"]), true, true, noon), vec![None], "email only");
        assert_eq!(accepting_lanes(&a, true, &ready, &o(&["person"]), true, true, noon), vec![None, Some("push")]);
        assert_eq!(accepting_lanes(&a, true, &ready, &o(&["person"]), true, true, night), vec![None, Some("push"), Some("ntfy")]);
        assert_eq!(accepting_lanes(&a, true, &ready, &o(&["car"]), false, true, noon), vec![None, Some("push")], "a rule's alert skips the objects");
        // With only ruled services, an event none of them takes goes nowhere.
        assert!(accepting_lanes(&a, true, &["push", "ntfy"], &o(&["car"]), true, true, noon).is_empty());
        assert!(accepting_lanes(&a, true, &["push"], &o(&["car"]), true, true, noon).is_empty());
        assert!(lane_takes(&a, Some("push"), "push") && !lane_takes(&a, Some("push"), "email") && !lane_takes(&a, None, "ntfy"));
    }

    #[test]
    fn each_lane_has_its_own_interval_and_held_count() {
        // Push: people only, its own lane. Email: everything, the default lane.
        let mut th = Throttle::default();
        let push = Some("push");
        // A car at 0 (email only), a person at 10: push has not alerted yet.
        assert_eq!(th.check_lanes(&[None], "Yard", 0, 60, 0, false), Ok(vec![(None, 0)]));
        assert_eq!(th.check_lanes(&[None, push], "Yard", 10, 60, 0, false), Ok(vec![(push, 0)]));
        // Another person at 20: both held; each counts it.
        assert_eq!(th.check_lanes(&[None, push], "Yard", 20, 60, 0, false), Err(Hold::Camera));
        assert_eq!(th.check_lanes(&[None], "Yard", 30, 60, 0, false), Err(Hold::Camera));
        // At 65 the default lane sends again (+3 held), push not until 70 (+2).
        assert_eq!(th.check_lanes(&[None, push], "Yard", 65, 60, 0, false), Ok(vec![(None, 3)]));
        assert_eq!(th.check_lanes(&[None, push], "Yard", 70, 60, 0, false), Ok(vec![(push, 2)]));
        assert_eq!(th.held, 1, "the default lane held the one at 70");
        // Rules, deliveries and zone events skip every lane (and report what was held).
        assert_eq!(th.check_lanes(&[None, push], "Yard", 71, 60, 0, true), Ok(vec![(None, 1), (push, 0)]));
    }

    #[test]
    fn across_only_when_every_held_lane_was_held_across() {
        let push = Some("push");
        let mut th = Throttle::default();
        assert!(th.check_lanes(&[None, push], "Yard", 0, 0, 60, false).is_ok());
        assert_eq!(th.check_lanes(&[None, push], "Gate", 5, 0, 60, false), Err(Hold::Across));
        // Push's last alert was Gate's own; the default lane's was Yard's.
        let mut th = Throttle::default();
        assert!(th.check_lanes(&[None], "Yard", 0, 0, 60, false).is_ok());
        assert!(th.check_lanes(&[push], "Gate", 1, 0, 60, false).is_ok());
        assert_eq!(th.check_lanes(&[None, push], "Gate", 5, 0, 60, false), Err(Hold::Camera));
    }

    /// An engine with a webhook (no rule: the default lane) and ntfy for
    /// people only (a lane of its own), each at a local stub.
    fn engine(base: &str, extra_alerts: &str) -> Arc<Engine> {
        let cfg: crate::config::Config = toml::from_str(&format!(
            "[alerts]\nwebhook_url = \"{base}/hook\"\nntfy_url = \"{base}/ntfy\"\n{extra_alerts}\n[alerts.service_rules.ntfy]\nobjects = [\"person\"]\n[[cameras]]\nname = \"Yard\"\nurl = \"rtsp://x/a\"\nalert_channels = [\"webhook\", \"ntfy\"]\n"
        ))
        .unwrap();
        Engine::for_test(cfg)
    }

    fn go(e: &Engine, id: &str, objects: &[&str]) -> Value {
        let now = chrono::Utc::now().timestamp();
        e.db.save_ai_review(id, "Yard", now, true, r#"{"alert":{"sent":true,"why":"sent"}}"#).unwrap();
        let ev = Event { protect: false, id: id.into(), camera_id: 0, camera: "Yard".into(), start: now, end: now + 5, score: 1.0, clip: None, thumb: None, objects: o(objects) };
        e.notify_event(&ev, None, None);
        serde_json::from_str::<Value>(&e.db.ai_review(id).unwrap().unwrap()).unwrap()["alert"].clone()
    }

    fn paths(seen: &stub::Seen) -> Vec<String> {
        let mut p: Vec<String> = seen.lock().unwrap().iter().map(|r| r.path.split('?').next().unwrap_or("").to_string()).collect();
        p.sort();
        p
    }

    #[test]
    fn an_event_no_service_takes_leaves_the_interval_and_the_visit_alone() {
        // Both services for people only: a car goes nowhere.
        let cfg: crate::config::Config = toml::from_str(
            "[alerts]\nwebhook_url = \"http://127.0.0.1:9/hook\"\nntfy_url = \"http://127.0.0.1:9/ntfy\"\nmin_interval = 3600\n[alerts.service_rules.ntfy]\nobjects = [\"person\"]\n[alerts.service_rules.webhook]\nobjects = [\"person\"]\n[[cameras]]\nname = \"Yard\"\nurl = \"rtsp://x/a\"\nalert_channels = [\"webhook\", \"ntfy\"]\nalert_visit_secs = 300\n",
        )
        .unwrap();
        let e = Engine::for_test(cfg);
        let a = go(&e, "car", &["car"]);
        assert_eq!((a["sent"].as_bool(), a["why"].as_str()), (Some(false), Some("service_rules")));
        {
            let th = e.alert_throttle.lock().unwrap();
            assert!(th.per_camera.is_empty() && th.last_any.is_none() && th.held == 0 && th.lanes.is_empty(), "no interval used");
            assert!(th.visit_open("Yard", &o(&["vehicle"])), "the car's visit has not alerted");
        }
        // A person still goes out at once, through both.
        assert_eq!(go(&e, "person", &["person"])["why"].as_str(), Some("sent"));
        let th = e.alert_throttle.lock().unwrap();
        assert!(th.lanes["ntfy"].per_camera.contains_key("Yard") && th.lanes["webhook"].per_camera.contains_key("Yard"));
        assert!(th.per_camera.is_empty(), "no service in the default lane took it");
        assert!(!th.lanes["ntfy"].visit_open("Yard", &o(&["person"])) && !th.lanes["webhook"].visit_open("Yard", &o(&["person"])), "each lane's visit alerted");
        drop(th);
        // A car of a camera with nothing that could take it from its services.
        assert_eq!(go(&e, "car2", &["car"])["why"].as_str(), Some("service_rules"));
    }

    #[test]
    fn a_car_for_the_webhook_does_not_use_up_the_person_alert_of_ntfy() {
        if !stub::have_curl() {
            return;
        }
        let (base, seen) = stub::serve(|_| (200, r#"{"ok":true}"#));
        let e = engine(&base, "min_interval = 3600");
        // A car: only the webhook takes it.
        assert_eq!(go(&e, "car", &["car"])["why"].as_str(), Some("sent"));
        assert!(stub::wait_for(&seen, 1));
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert_eq!(paths(&seen), ["/hook"]);
        // A person 10 s later (here: at once): the webhook's interval holds it, ntfy's does not.
        assert_eq!(go(&e, "person", &["person"])["why"].as_str(), Some("sent"));
        assert!(stub::wait_for(&seen, 2));
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert_eq!(paths(&seen), ["/hook", "/ntfy"]);
        // Another person: both held now, by this camera's own alerts.
        let a = go(&e, "person2", &["person"]);
        assert_eq!((a["sent"].as_bool(), a["why"].as_str(), a["across"].as_bool()), (Some(false), Some("alert_interval"), None));
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert_eq!(paths(&seen).len(), 2);
    }

    #[test]
    fn with_no_rules_both_services_share_one_interval_as_before() {
        if !stub::have_curl() {
            return;
        }
        let (base, seen) = stub::serve(|_| (200, r#"{"ok":true}"#));
        let cfg: crate::config::Config = toml::from_str(&format!(
            "[alerts]\nwebhook_url = \"{base}/hook\"\nntfy_url = \"{base}/ntfy\"\nmin_interval = 3600\n[[cameras]]\nname = \"Yard\"\nurl = \"rtsp://x/a\"\nalert_channels = [\"webhook\", \"ntfy\"]\n"
        ))
        .unwrap();
        let e = Engine::for_test(cfg);
        assert_eq!(go(&e, "car", &["car"])["why"].as_str(), Some("sent"));
        assert!(stub::wait_for(&seen, 2));
        assert_eq!(go(&e, "person", &["person"])["why"].as_str(), Some("alert_interval"));
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert_eq!(paths(&seen), ["/hook", "/ntfy"]);
        let th = e.alert_throttle.lock().unwrap();
        assert!(th.lanes.is_empty() && th.held == 1);
    }

    #[test]
    fn held_across_only_when_each_lane_was() {
        let cfg: crate::config::Config = toml::from_str(
            "[alerts]\nwebhook_url = \"http://127.0.0.1:9/hook\"\nntfy_url = \"http://127.0.0.1:9/ntfy\"\ngroup_interval = 3600\n[alerts.service_rules.ntfy]\nobjects = [\"person\"]\n[[cameras]]\nname = \"Yard\"\nurl = \"rtsp://x/a\"\nalert_channels = [\"webhook\", \"ntfy\"]\n[[cameras]]\nname = \"Gate\"\nurl = \"rtsp://x/b\"\nalert_channels = [\"webhook\", \"ntfy\"]\n",
        )
        .unwrap();
        let e = Engine::for_test(cfg);
        let now = chrono::Utc::now().timestamp();
        let gate = |id: &str, objects: &[&str]| {
            e.db.save_ai_review(id, "Gate", now, true, r#"{"alert":{"sent":true,"why":"sent"}}"#).unwrap();
            e.notify_event(&Event { protect: false, id: id.into(), camera_id: 1, camera: "Gate".into(), start: now, end: now + 5, score: 1.0, clip: None, thumb: None, objects: o(objects) }, None, None);
            serde_json::from_str::<Value>(&e.db.ai_review(id).unwrap().unwrap()).unwrap()["alert"].clone()
        };
        // Yard's person used both lanes: Gate's person is held across.
        assert_eq!(go(&e, "y1", &["person"])["why"].as_str(), Some("sent"));
        let a = gate("g1", &["person"]);
        assert_eq!((a["why"].as_str(), a["across"].as_bool()), (Some("alert_interval"), Some(true)));
        // One camera: what holds it is its own alerts, in each lane.
        let e2 = {
            let cfg: crate::config::Config = toml::from_str(
                "[alerts]\nwebhook_url = \"http://127.0.0.1:9/hook\"\nntfy_url = \"http://127.0.0.1:9/ntfy\"\ngroup_interval = 3600\n[alerts.service_rules.ntfy]\nobjects = [\"person\"]\n[[cameras]]\nname = \"Yard\"\nurl = \"rtsp://x/a\"\nalert_channels = [\"webhook\", \"ntfy\"]\n",
            )
            .unwrap();
            Engine::for_test(cfg)
        };
        // Yard's car uses the default lane; its person then is held there by its own alert, and goes out through ntfy.
        assert_eq!(go(&e2, "c1", &["car"])["why"].as_str(), Some("sent"));
        assert_eq!(go(&e2, "p1", &["person"])["why"].as_str(), Some("sent"));
        let a = go(&e2, "p2", &["person"]);
        assert_eq!((a["why"].as_str(), a["across"].as_bool()), (Some("alert_interval"), None), "its own camera's pause");
    }

    /// Every request the stub got: (path, body text), in order.
    fn requests(seen: &stub::Seen) -> Vec<(String, String)> {
        seen.lock().unwrap().iter().map(|r| (r.path.split('?').next().unwrap_or("").to_string(), String::from_utf8_lossy(&r.body).into_owned())).collect()
    }

    #[test]
    fn each_lane_keeps_its_own_visits() {
        if !stub::have_curl() {
            return;
        }
        // ntfy: everything (the default lane). Webhook: people only (a lane of its own).
        // One alert per visit (300 s), at most one alert every 2 s.
        let (base, seen) = stub::serve(|_| (200, r#"{"ok":true}"#));
        let cfg: crate::config::Config = toml::from_str(&format!(
            "[alerts]\nwebhook_url = \"{base}/hook\"\nntfy_url = \"{base}/ntfy\"\nmin_interval = 2\n[alerts.service_rules.webhook]\nobjects = [\"person\"]\n[[cameras]]\nname = \"Yard\"\nurl = \"rtsp://x/a\"\nalert_channels = [\"webhook\", \"ntfy\"]\nalert_visit_secs = 300\n"
        ))
        .unwrap();
        let e = Engine::for_test(cfg);
        // A car: ntfy only.
        assert_eq!(go(&e, "car", &["car"])["why"].as_str(), Some("sent"));
        assert!(stub::wait_for(&seen, 1));
        // A person at once: the webhook sends; ntfy's interval holds it (+1), and
        // ntfy's person visit stays open.
        assert_eq!(go(&e, "p1", &["person"])["why"].as_str(), Some("sent"));
        assert!(stub::wait_for(&seen, 2));
        {
            let mut th = e.alert_throttle.lock().unwrap();
            assert!(th.visit_open("Yard", &o(&["person"])), "ntfy has not told of the person");
            assert!(!th.lane(Some("webhook")).visit_open("Yard", &o(&["person"])));
            assert_eq!(th.held, 1);
        }
        std::thread::sleep(std::time::Duration::from_millis(2500));
        // The person still there after the interval: ntfy tells of it now, with
        // the one it held; the webhook's visit has alerted.
        assert_eq!(go(&e, "p2", &["person"])["why"].as_str(), Some("sent"));
        assert!(stub::wait_for(&seen, 3));
        std::thread::sleep(std::time::Duration::from_millis(500));
        let got = requests(&seen);
        assert_eq!(got.iter().map(|r| r.0.as_str()).collect::<Vec<_>>(), ["/ntfy", "/hook", "/ntfy"], "{got:?}");
        assert!(got[2].1.contains("person") && got[2].1.contains("(+1 more since the last alert)"), "{got:?}");
        // Now every lane's person visit has alerted.
        assert_eq!(go(&e, "p3", &["person"])["why"].as_str(), Some("alert_visit"));
        let th = e.alert_throttle.lock().unwrap();
        assert!(!th.visit_open("Yard", &o(&["person"])));
    }

    #[test]
    fn a_visit_held_in_every_lane_says_so_and_no_rules_keeps_one_visit() {
        // No rules: one visit, as before.
        let cfg: crate::config::Config = toml::from_str(
            "[alerts]\nwebhook_url = \"http://127.0.0.1:9/hook\"\nntfy_url = \"http://127.0.0.1:9/ntfy\"\n[[cameras]]\nname = \"Yard\"\nurl = \"rtsp://x/a\"\nalert_channels = [\"webhook\", \"ntfy\"]\nalert_visit_secs = 300\n",
        )
        .unwrap();
        let e = Engine::for_test(cfg);
        assert_eq!(go(&e, "p1", &["person"])["why"].as_str(), Some("sent"));
        assert_eq!(go(&e, "p2", &["person"])["why"].as_str(), Some("alert_visit"));
        assert!(e.alert_throttle.lock().unwrap().lanes.is_empty());
    }

    #[test]
    fn with_ai_off_an_event_without_an_object_still_reaches_a_ruled_service() {
        let cfg = |ai: &str| -> crate::config::Config {
            toml::from_str(&format!(
                "{ai}[alerts]\nwebhook_url = \"http://127.0.0.1:9/hook\"\nntfy_url = \"http://127.0.0.1:9/ntfy\"\n[alerts.service_rules.ntfy]\nobjects = [\"person\"]\n[alerts.service_rules.webhook]\nobjects = [\"person\"]\n[[cameras]]\nname = \"Yard\"\nurl = \"rtsp://x/a\"\nalert_channels = [\"webhook\", \"ntfy\"]\n"
            ))
            .unwrap()
        };
        // A motion-only camera (AI off): plain motion is not silenced, as by the camera's own filter.
        let e = Engine::for_test(cfg("[ai]\nenabled = false\n"));
        assert_eq!(go(&e, "m1", &[])["why"].as_str(), Some("sent"));
        assert_eq!(go(&e, "dog", &["dog"])["why"].as_str(), Some("service_rules"), "the camera named an object");
        // AI on: an event AI found nothing in is.
        let e = Engine::for_test(cfg("[ai]\nenabled = true\nurl = \"http://127.0.0.1:9/detect\"\n"));
        assert_eq!(go(&e, "m2", &[])["why"].as_str(), Some("service_rules"));
    }

    #[test]
    fn image_post_takes_only_an_event_with_its_picture() {
        // Image post is the only service, with a rule of its own.
        let cfg: crate::config::Config = toml::from_str(
            "[alerts]\nimage_post_url = \"http://127.0.0.1:9/img\"\n[alerts.service_rules.image_post]\nhours = \"00:00-23:59\"\n[[cameras]]\nname = \"Yard\"\nurl = \"rtsp://x/a\"\nalert_channels = [\"image_post\"]\n",
        )
        .unwrap();
        let e = Engine::for_test(cfg);
        // No picture: nothing would be posted, so nothing takes it and no interval is used.
        assert_eq!(go(&e, "nopic", &["person"])["why"].as_str(), Some("service_rules"));
        assert!(e.alert_throttle.lock().unwrap().lanes.is_empty());
        // With its picture: it goes.
        let key = format!("svc-img-{}", std::process::id());
        let thumbs = e.data_dir.join("thumbs");
        std::fs::create_dir_all(&thumbs).unwrap();
        std::fs::write(thumbs.join(format!("{key}.jpg")), [0xffu8, 0xd8, 0xff, 0xd9]).unwrap();
        let now = chrono::Utc::now().timestamp();
        e.db.save_ai_review(&key, "Yard", now, true, r#"{"alert":{"sent":true,"why":"sent"}}"#).unwrap();
        e.notify_event(&Event { protect: false, id: key.clone(), camera_id: 0, camera: "Yard".into(), start: now, end: now + 5, score: 1.0, clip: None, thumb: Some(key.clone()), objects: o(&["person"]) }, None, None);
        let why = serde_json::from_str::<Value>(&e.db.ai_review(&key).unwrap().unwrap()).unwrap()["alert"]["why"].as_str().map(String::from);
        let _ = std::fs::remove_file(thumbs.join(format!("{key}.jpg")));
        assert_eq!(why.as_deref(), Some("sent"));
        assert!(e.alert_throttle.lock().unwrap().lanes["image_post"].per_camera.contains_key("Yard"));
    }
}

#[cfg(all(test, unix))]
mod action_tests {
    use super::*;

    /// The action command runs alone too, and runs of spaces part its
    /// arguments once: a script that writes how many arguments it got.
    #[test]
    fn the_action_command_runs_with_or_without_arguments() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("ambersight-action-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("out");
        let script = dir.join("count.sh");
        std::fs::write(&script, format!("#!/bin/sh\necho \"$#:$1\" > '{}'\n", out.display())).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        for (cmd, want) in [(script.display().to_string(), "0:"), (format!("  {}   one   {{clip}} ", script.display()), "2:one")] {
            let _ = std::fs::remove_file(&out);
            let cfg: crate::config::Config = toml::from_str(&format!(
                "[alerts]\naction_command = {}\n[[cameras]]\nname = \"Yard\"\nurl = \"rtsp://x/a\"\nalert_channels = [\"action\"]\n",
                toml::Value::String(cmd.clone())
            ))
            .unwrap();
            let e = Engine::for_test(cfg);
            let now = chrono::Utc::now().timestamp();
            e.notify_event(&Event { protect: false, id: "act".into(), camera_id: 0, camera: "Yard".into(), start: now, end: now + 5, score: 1.0, clip: None, thumb: None, objects: vec!["person".into()] }, None, None);
            let t0 = std::time::Instant::now();
            while !std::fs::read_to_string(&out).is_ok_and(|s| s.ends_with('\n')) && t0.elapsed() < std::time::Duration::from_secs(10) {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            assert_eq!(std::fs::read_to_string(&out).unwrap_or_default().trim(), want, "{cmd:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
