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
        // One alert per visit: a type whose visit already alerted does not alert
        // again (every event extends the visit). Like the interval, rules,
        // deliveries and zone events skip it, and so do doorbell presses and
        // sounds, which always notify.
        let mut visit = None;
        if let Some(secs) = cam.as_ref().and_then(|c| c.alert_visit_secs).filter(|s| *s > 0) {
            let zone_event = ev.objects.first().is_some_and(|o| crate::tracker::is_zone_tag(o));
            let always = ev.objects.iter().any(|o| crate::config::always_notifies(o));
            if over.is_none() && !super::packages::is_package_event(ev) && !zone_event && !always {
                let types = visit_types(&ev.objects);
                let starts = self.alert_throttle.lock().unwrap().visit(&ev.camera, &types, chrono::Utc::now().timestamp(), secs);
                visit = Some(types);
                if !starts {
                    tracing::debug!("alert for event {} on {} skipped: the visit already alerted", ev.id, ev.camera);
                    not_sent("alert_visit");
                    return;
                }
            }
        }
        let per_camera = cam.as_ref().and_then(|c| c.alert_interval).unwrap_or(alerts.min_interval);
        let uses = |ch: &str| cam.as_ref().is_none_or(|c| c.uses_channel(ch));
        let held = {
            let mut th = self.alert_throttle.lock().unwrap();
            // (Deliveries and zone events skip it: a loitering alert right
            // after a motion alert must still be told.)
            let zone_event = ev.objects.first().is_some_and(|o| crate::tracker::is_zone_tag(o));
            // (Two events of one camera may pass the visit gate at once: only the
            // first to get here uses the visit.)
            if visit.as_ref().is_some_and(|types| !th.visit_open(&ev.camera, types)) {
                tracing::debug!("alert for event {} on {} skipped: the visit already alerted", ev.id, ev.camera);
                drop(th);
                not_sent("alert_visit");
                return;
            }
            let hold = if over.is_none() && !super::packages::is_package_event(ev) && !zone_event {
                th.check(&ev.camera, chrono::Utc::now().timestamp(), per_camera, alerts.group_interval)
            } else {
                Hold::Go
            };
            if hold != Hold::Go {
                tracing::debug!("alert for event {} on {} held back by the alert interval ({hold:?})", ev.id, ev.camera);
                drop(th);
                // (The AI review says which pause: "across" when another camera's alert used it.)
                if let Err(e) = self.db.set_ai_review_alert_with(&ev.id, false, "alert_interval", hold == Hold::Across) {
                    tracing::warn!("could not update the AI review of {}: {e:#}", ev.id);
                }
                return;
            }
            // (The visit has alerted only now that the alert goes out.)
            if let Some(types) = &visit {
                th.visit_sent(&ev.camera, types);
            }
            std::mem::take(&mut th.held)
        };
        // The picture goes to the services only when the camera (or [alerts]) allows it.
        let pic = alerts.picture_for(cam.as_ref());
        if uses("email") {
            self.send_email(ev, &alerts, pic);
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
        let mut priority = super::notify::Priority::parse(cam.as_ref().and_then(|c| c.alert_priority.as_deref()).or(alerts.priority.as_deref()));
        let unusual_mode = cam.as_ref().and_then(|c| c.unusual.as_ref()).map(|u| u.mode().to_string()).filter(|m| m != "tag" && ev.objects.iter().any(|o| o == "unusual"));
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
        let payload = webhook_payload(&alerts, ev, &event_label(ev, over));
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
        let ha_token = alerts.ha_token.filter(|t| !t.is_empty());
        let ha_entity = alerts.ha_entity.filter(|t| !t.is_empty());
        let push = uses("push") && crate::push::any_subscribed();
        if endpoint.is_none() && ntfy.is_none() && pushover.is_none() && (bot.is_none() || chat.is_none())
            && action.is_none() && imgpost.is_none() && ha_url.is_none() && !push {
            return;
        }
        let thumb_key = ev.thumb.clone().unwrap_or("".into());
        let thumb_path = self.data_dir.join("thumbs").join(format!("{}.jpg", thumb_key));
        let have_thumb = !thumb_key.is_empty() && std::fs::exists(&thumb_path).unwrap_or(false);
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
                    let mut argv: Vec<String> = Vec::new();
                    for a in cmd.split(" ") {
                        let v = a.replace("{image}", &img_s).replace("{clip}", &clip_s);
                        argv.push(v);
                    }
                    if argv.len() > 1 {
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
