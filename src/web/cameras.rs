use super::*;

/// A camera address as shown to a viewer: no credentials, no push key.
/// A camera address as a viewer sees it: only the kind of source (where
/// the camera is on the network is not theirs to know).
pub(super) fn viewer_url(u: &str) -> String {
    match u.split_once("://") {
        Some((scheme, _)) if !scheme.is_empty() && scheme.chars().all(|c| c.is_ascii_alphanumeric() || c == '+') => format!("{scheme}://(hidden)"),
        _ => "(hidden)".into(),
    }
}

/// `GET /api/overlay` — the current named overlay variables (name -> value).
pub(super) async fn list_overlay_vars(State(engine): State<Arc<Engine>>) -> Json<serde_json::Value> {
    Json(serde_json::Value::Object(engine.overlay_vars_json()))
}

/// `POST /api/overlay/:name` (admin) — set the named overlay variable the live
/// overlay shows as `{v:<name>}`. The body is the plain value, or JSON
/// `{"value":"...","ttl":<seconds>}` to blank it after ttl; empty clears it.
/// Automations with the broker can also set these over MQTT
/// (`<prefix>/overlay/<name>/set`), like the shield and profile.
pub(super) async fn set_overlay_var_http(
    State(engine): State<Arc<Engine>>,
    axum::Extension(admin): axum::Extension<IsAdmin>,
    token: Option<axum::Extension<TokenUsed>>,
    AxPath(name): AxPath<String>,
    body: String,
) -> Response {
    // A device token reaches here only with control rights on an admin's
    // account (auth_mw: token_may + no viewer writes to this path), but
    // IsAdmin is never set for tokens.
    if !admin.0 && token.is_none() {
        return api_error(StatusCode::FORBIDDEN, "admins only");
    }
    engine.set_overlay_var(&name, &body);
    StatusCode::NO_CONTENT.into_response()
}

/// What GET /api/cameras leaves out for anyone not an admin (viewers and
/// operators alike): logins, folders, event copies, capture helpers, pushed
/// senders, hardware and the watchdog.
pub(super) const HIDDEN_FROM_NON_ADMINS: [&str; 29] = ["catch_up_source", "homekit", "via_note", "stopped", "connect", "baichuan_port", "baichuan_channel", "controls_cfg", "username", "uid", "fill_from_card", "card_fill_status", "catch_up_from_card", "catch_up_every", "card_catchup_status", "folder", "copy_events_to", "copy_events_keep_days", "copy_events_only_confirmed", "copy_events_status", "capture", "capture_status", "push_sender", "hwaccel", "decode", "has_password", "watchdog", "transport", "ffmpeg_why"];

/// `GET /api/camera-defaults`: the shared detection and alert settings a
/// camera uses where it sets none of its own (motion, AI, alert priority and
/// interval), for showing "Default (...)" in a camera's settings. Nothing in
/// it is secret; the rest of the settings stay with admins.
pub(super) async fn camera_defaults(State(engine): State<Arc<Engine>>) -> Json<serde_json::Value> {
    let c = engine.config.lock().unwrap();
    Json(serde_json::json!({
        "motion": c.motion,
        "ai": {
            "enabled": c.ai.enabled,
            "labels": c.ai.labels,
            "min_score": crate::config::f32_json(c.ai.min_score),
            "strict": c.ai.strict,
            "ignore_parked": c.ai.ignore_parked,
            "hide_unconfirmed": c.ai.hide_unconfirmed,
        },
        "alerts": { "priority": c.alerts.priority, "min_interval": c.alerts.min_interval },
    }))
}

pub(super) async fn list_cameras(
    State(engine): State<Arc<Engine>>,
    axum::Extension(access): axum::Extension<Access>,
    axum::Extension(admin): axum::Extension<IsAdmin>,
) -> Json<serde_json::Value> {
    // Which cameras the AI looks at now (display mode falls back to motion for the
    // others). Worked out before the list: it takes the config lock, which must not
    // wait while a camera's settings are held.
    let ai_active = engine.cameras_ai_active();
    let cams = engine.cameras.read().unwrap();
    let list: Vec<serde_json::Value> = cams
        .iter()
        .filter(|slot| slot.as_ref().is_some_and(|h| access.can_name(&h.cfg.read().unwrap().name)))
        .map(|slot| {
            let h = slot.as_ref().unwrap();
            let st = h.state.read().unwrap();
            let cfg = h.cfg.read().unwrap();
            let mut v = serde_json::json!({
                "id": h.id,
                "ptz": ptz_flag(h.id, &cfg),
                "name": st.name,
                "short_name": cfg.short_name,
                "group": cfg.groups.first().cloned().unwrap_or_default(),
                "url": st.url,
                "online": st.online,
                "ingest": st.ingest,
                "ingest_setting": cfg.ingest,
                "on_demand": cfg.on_demand,
                "idle_timeout": cfg.idle_timeout,
                "sleeping": st.sleeping,
                "device_sleeping": st.device_sleeping,
                "reolink_channel": cfg.reolink_channel,
                "sub_url": cfg.sub_url,
                "hwaccel": cfg.hwaccel,
                "folder": cfg.folder,
                "min_object": cfg.min_object,
                "contrast": cfg.contrast,
                "ai": cfg.ai,
                "ai_labels": cfg.ai_labels,
                "blobs": st.blobs,
                "motion": st.motion,
                "enabled": h.active.load(std::sync::atomic::Ordering::Relaxed),
                "frames": st.frames,
                "score": st.score,
                "clip_count": st.clips.len(),
                "fps": cfg.fps,
                "scale": cfg.scale,
                "record": cfg.record,
                "direct": cfg.direct,
                "sensitivity": cfg.sensitivity,
                "zones": cfg.zones,
                "ignore_zones": cfg.ignore_zones,
                "schedule": cfg.schedule,
                "record_motion_only": cfg.record_motion_only,
                "manual_until": st.manual_until,
                "username": cfg.username,
                "has_password": !cfg.password.is_empty(),
                "overlay": cfg.overlay,
                "audio": cfg.audio,
            });
            // A battery camera's last reported charge (next to device_sleeping; the
            // json! above is at its macro's depth limit).
            v["battery"] = serde_json::json!(st.battery);
            // How the built-in reader is connected (RTSP / Baichuan) and why.
            v["via"] = st.via.into();
            v["via_note"] = st.via_note.clone().into();
            v["stopped"] = st.stopped.into();
            v["ai_last"] = st.ai_last.as_ref().map(|(l, s, t)| serde_json::json!({"label": l, "score": s, "age_ms": (chrono::Utc::now().timestamp_millis() - t).max(0)})).into();
            v["ai_active"] = ai_active.get(&h.id).copied().unwrap_or(false).into();
            // The camera's motion-detection setting ("motion" above is motion happening now).
            v["motion_enabled"] = cfg.motion.into();
            // A battery camera's pushed PIR motion (pushx) is active now: shown
            // even while the camera has no picture yet.
            v["push_motion"] = st.camera_detections.pulse_active().into();
            v["onvif_port"] = cfg.onvif_port.into();
            // What the camera's controls are, as known (asks the camera nothing).
            v["controls"] = crate::controls::summary(&engine, &cfg);
            v["uid"] = serde_json::json!(cfg.battery_uid());
            v["no_sub_ok"] = cfg.no_sub_ok.into();
            // Polygon zones (rectangles above are the simple kind).
            v["zone_polys"] = serde_json::json!(cfg.zone_polys);
            v["ignore_polys"] = serde_json::json!(cfg.ignore_polys);
            // Named zones (loitering areas, crossing lines) and which areas have someone loitering now.
            v["named_zones"] = serde_json::json!(cfg.named_zones);
            v["zones_occupied"] = serde_json::json!(st.zones_occupied);
            // What screens do on this camera's alerts (every role: each device decides).
            v["alert_sound"] = cfg.alert_sound.as_deref().filter(|s| matches!(*s, "chime" | "voice")).unwrap_or("off").into();
            v["alert_popup"] = cfg.alert_popup.unwrap_or(false).into();
            v["alert_visit_secs"] = cfg.alert_visit_secs.into();
            v["alert_night"] = cfg.alert_night.clone().into();
            v["alert_labels_night"] = serde_json::json!(cfg.alert_labels_night);
            // Per-camera overrides (null = the shared default) and groups.
            // Switched off by hand (MQTT or here): no recording, detection or
            // alerts; the stream stays connected.
            v["switched_off"] = engine.camera_off(&cfg.name).into();
            let paused = engine.alerts_paused_until(&cfg.name);
            let extra = serde_json::json!({
                // Paused notifications; no end time = until resumed.
                "alerts_paused": paused.is_some(),
                "alerts_paused_until": paused.filter(|&u| u != i64::MAX),
                "record_sub": cfg.record_sub,
                "groups": cfg.groups,
                "motion_algorithm": cfg.motion_algorithm,
                "max_object": cfg.max_object,
                "min_travel": cfg.min_travel,
                "min_frames": cfg.min_frames,
                "break_time": cfg.break_time,
                "pre_roll": cfg.pre_roll,
                "post_roll": cfg.post_roll,
                "alerts": cfg.alerts,
                "alert_channels": cfg.alert_channels,
                "alert_interval": cfg.alert_interval,
                "alert_schedule": cfg.alert_schedule,
                "alert_labels": cfg.alert_labels,
                "alert_ignore_polys": cfg.alert_ignore_polys,
                "no_motion_minutes": cfg.no_motion_minutes,
                "no_motion_schedule": cfg.no_motion_schedule,
                "tamper": cfg.tamper,
                "unusual": cfg.unusual,
                "strangers": cfg.strangers,
                "audio_trigger": cfg.audio_trigger,
                "audio_margin_db": cfg.audio_margin_db.map(crate::config::f32_json),
                "audio_min_db": cfg.audio_min_db.map(crate::config::f32_json),
                "audio_sounds": cfg.audio_sounds,
                "ai_min_score": cfg.ai_min_score.map(crate::config::f32_json),
                "ai_ignore_parked": cfg.ai_ignore_parked,
                "ai_strict": cfg.ai_strict,
                "ai_hide_unconfirmed": cfg.ai_hide_unconfirmed,
                "ai_confirm_camera": cfg.ai_confirm_camera,
                "packages": cfg.packages.unwrap_or(false),
                "also_trigger": cfg.also_trigger,
                "alert_priority": cfg.alert_priority,
                "overlay_text": cfg.overlay_text,
                "overlay_pos": cfg.overlay_pos,
                // Watchdog settings; the plug's password is never sent.
                "watchdog": masked_watchdog(cfg.watchdog.as_ref()),
                // Pushed streams: who is sending right now.
                "push_sender": crate::ingest::push::push_key(&cfg.url).and_then(crate::ingest::push::sender).map(|(age, from)| serde_json::json!({ "from": from, "seconds": age.as_secs() })),
                // Screen capture from another computer, and what that computer last said.
                "capture": cfg.capture,
                "capture_status": cfg.capture.as_ref().and_then(|c| crate::helpers::camera_status(&c.helper, &cfg.name)),
            });
            if let (Some(a), serde_json::Value::Object(b)) = (v.as_object_mut(), extra) {
                a.extend(b);
            }
            // Its own choice of sending the picture with alerts (unset: the [alerts] one).
            v["alert_picture"] = cfg.alert_picture.into();
            // Camera controls settings and the actions next to alerts (admins only, below).
            v["controls_cfg"] = serde_json::json!(cfg.controls);
            // Event clips also saved to a folder (admins only, below).
            v["copy_events_to"] = cfg.copy_events_to.clone().into();
            v["copy_events_keep_days"] = cfg.copy_events_keep_days.into();
            v["copy_events_only_confirmed"] = cfg.copy_events_only_confirmed.into();
            v["copy_events_status"] = cfg.copy_folder().map(|_| crate::engine::event_copy::status_json(&cfg.name)).into();
            // Holes in the recording filled from the camera's own card (admins only).
            v["fill_from_card"] = cfg.fill_from_card.into();
            v["card_fill_status"] = if cfg.fill_from_card { serde_json::json!(crate::engine::card_fill::status(&cfg.name)) } else { serde_json::Value::Null };
            // Battery cameras: events caught up from the camera's own card (admins only).
            if cfg.battery_uid().is_some() || cfg.hub_channel().is_some() {
                v["catch_up_from_card"] = cfg.catch_up_on().into();
                // Where it looks: the camera's own card, or its hub's recordings (engine/hub_catchup.rs).
                v["catch_up_source"] = if cfg.hub_channel().is_some() { "hub" } else { "card" }.into();
                v["catch_up_every"] = cfg.catch_up_minutes().into();
                v["card_catchup_status"] = if cfg.catch_up_on() { serde_json::json!(crate::engine::card_catchup::status(&cfg.name)) } else { serde_json::Value::Null };
            }
            // How motion decoding runs: on the graphics card or the processor (admins only).
            v["decode"] = h.decode.lock().unwrap().json();
            // Why the camera is read by ffmpeg, and the setting that changes it (admins only).
            v["ffmpeg_why"] = crate::engine::ffpath::why_ffmpeg_now(&h.running.read().unwrap(), st.ingest).into();
            v["transport"] = crate::ingest::transport_setting(&cfg.transport).into();
            // How the camera is connected (RTSP / Baichuan / Auto), so a save keeps it (admins only).
            if let (Some(o), serde_json::Value::Object(c)) = (v.as_object_mut(), connect_fields(&cfg)) {
                o.extend(c);
            }
            // Shown in Apple Home (admins only).
            v["homekit"] = cfg.homekit.into();
            // Viewers see what a camera is, not how to reach or impersonate it
            // (a push key is the only secret guarding its stream input).
            if !admin.0 {
                if let Some(o) = v.as_object_mut() {
                    o.insert("url".into(), viewer_url(&cfg.url).into());
                    o.insert("sub_url".into(), cfg.sub_url.as_deref().map(viewer_url).into());
                    for k in HIDDEN_FROM_NON_ADMINS {
                        o.remove(k);
                    }
                }
            }
            // No way to restart it from here (set so, behind a hub, not a
            // network camera): the camera menu has no Reboot item. (Operators
            // don't get its watchdog settings to tell.)
            v["reboot_off"] = (crate::camreboot::pick_method(&cfg) == crate::camreboot::Method::None).into();
            v
        })
        .collect();
    let mut list = list;
    // Shown linked servers' cameras (not for camera-limited accounts).
    if !access.limited() {
        // (A linked server's camera is restarted there, not from here.)
        list.extend(crate::remote::ui_cameras(&engine).into_iter().map(|mut c| {
            c["reboot_off"] = true.into();
            c
        }));
    }
    Json(serde_json::json!({ "cameras": list, "overlay_vars": serde_json::Value::Object(engine.overlay_vars_json()) }))
}

#[cfg(test)]
mod battery_tests {
    use super::{list_cameras, Access, IsAdmin};
    use axum::{extract::State, Extension};

    #[tokio::test]
    async fn the_camera_list_has_each_battery_level() {
        let engine = crate::engine::Engine::for_test(toml::from_str("").unwrap());
        let garden = engine.add_test_camera("Garden");
        engine.add_test_camera("Gate");
        let b = crate::ingest::baichuan::client::Battery { percent: 64, charging: false, ..Default::default() };
        crate::engine::camera_events::note_battery(&garden, &b, 1_700_000_000_000);
        // A viewer limited to the garden camera sees its level, nothing of the other.
        let only = Access(Some(["garden".to_string()].into_iter().collect()));
        let v = list_cameras(State(engine.clone()), Extension(only), Extension(IsAdmin(false))).await.0;
        let cams = v["cameras"].as_array().unwrap();
        assert_eq!(cams.len(), 1);
        assert_eq!(cams[0]["battery"], serde_json::json!({ "percent": 64, "charging": false, "at_ms": 1_700_000_000_000i64 }));
        // Not known yet: null.
        let v = list_cameras(State(engine), Extension(Access::default()), Extension(IsAdmin(true))).await.0;
        assert!(v["cameras"][1]["battery"].is_null() && v["cameras"][1].as_object().unwrap().contains_key("battery"));
    }

    #[tokio::test]
    async fn screen_alert_settings_reach_every_role_and_default_to_off() {
        let engine = crate::engine::Engine::for_test(toml::from_str("").unwrap());
        let yard = engine.add_test_camera("Yard");
        engine.add_test_camera("Gate");
        {
            let mut c = yard.cfg.write().unwrap();
            c.alert_sound = Some("voice".into());
            c.alert_popup = Some(true);
            c.alert_visit_secs = Some(120);
            c.alert_night = Some("21:00-06:00".into());
            c.alert_labels_night = Some(vec!["person".into()]);
        }
        let viewer = Access(None);
        let v = list_cameras(State(engine.clone()), Extension(viewer), Extension(IsAdmin(false))).await.0;
        let cams = v["cameras"].as_array().unwrap();
        assert_eq!((cams[0]["alert_sound"].as_str(), cams[0]["alert_popup"].as_bool()), (Some("voice"), Some(true)));
        assert_eq!((cams[1]["alert_sound"].as_str(), cams[1]["alert_popup"].as_bool()), (Some("off"), Some(false)), "unset = off");
        let v = list_cameras(State(engine), Extension(Access::default()), Extension(IsAdmin(true))).await.0;
        let y = &v["cameras"][0];
        assert_eq!((y["alert_visit_secs"].as_u64(), y["alert_night"].as_str()), (Some(120), Some("21:00-06:00")));
        assert_eq!(y["alert_labels_night"], serde_json::json!(["person"]));
        assert!(v["cameras"][1]["alert_visit_secs"].is_null());
        for f in ["alert_visits", "alert_night", "alert_sound", "alert_popup"] {
            assert!(super::FEATURES.contains(&f), "{f}");
        }
    }

    #[test]
    fn the_alert_extras_are_checked_when_saving() {
        let cam = |extra: &str| -> crate::config::CameraConfig {
            toml::from_str::<crate::config::Config>(&format!("[[cameras]]\nname = \"A\"\nurl = \"rtsp://x/a\"\n{extra}\n")).unwrap().cameras.remove(0)
        };
        assert!(super::check_alert_extras(&cam("")).is_ok());
        assert!(super::check_alert_extras(&cam("alert_visit_secs = 86400\nalert_night = \"21:00-06:00\"\nalert_sound = \"chime\"")).is_ok());
        assert!(super::check_alert_extras(&cam("alert_visit_secs = 0\nalert_night = \"\"\nalert_sound = \"off\"")).is_ok());
        for bad in ["alert_visit_secs = 86401", "alert_night = \"21:00\"", "alert_night = \"25:00-06:00\"", "alert_sound = \"siren\""] {
            assert!(super::check_alert_extras(&cam(bad)).is_err(), "{bad}");
        }
        assert!(super::check_camera_sizes(&cam(&format!("alert_labels_night = [{}]", "\"x\",".repeat(31))), None).is_err() || super::check_camera_fields(&cam(&format!("alert_labels_night = [{}]", "\"x\",".repeat(31)))).is_err());
        // Two windows in one: refused when the window is new or changed, kept when a
        // hand-written one is saved unchanged.
        let two = cam("alert_night = \"21:00-06:00-07:00\"");
        assert!(super::check_camera_sizes(&two, None).is_err_and(|e| e.contains("Night window")));
        assert!(super::check_camera_sizes(&two, Some(&two)).is_ok());
    }
}

/// Another camera already uses this name (compared as recordings are stored:
/// "Front Door" and "front-door" would share a folder) or this push key.
fn camera_clash(engine: &Engine, cam: &CameraConfig, except: Option<usize>) -> Option<String> {
    let new_slug = crate::config::slug(&cam.name);
    let new_push = crate::ingest::push::push_key(&cam.url).map(str::to_string);
    for (i, h) in engine.cameras.read().unwrap().iter().enumerate() {
        let Some(h) = h else { continue };
        if Some(i) == except {
            continue;
        }
        let other = h.cfg.read().unwrap();
        if crate::config::slug(&other.name) == new_slug {
            return Some(format!("another camera is already called \"{}\"; pick a different name", other.name));
        }
        if new_push.is_some() && crate::ingest::push::push_key(&other.url).map(str::to_string) == new_push {
            return Some(format!("\"{}\" already uses this push key", other.name));
        }
    }
    None
}

// Most zones of one kind (rectangles or polygons), and corners of one polygon.
use crate::config::MAX_ZONES;
const MAX_POINTS: usize = 64;

/// Two settings values the same, numbers to within float noise (a value
/// read from the config and sent back by a page need not be bit for bit equal).
pub(super) fn json_close(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    use serde_json::Value as V;
    match (a, b) {
        (V::Number(x), V::Number(y)) => match (x.as_f64(), y.as_f64()) {
            (Some(x), Some(y)) => (x - y).abs() <= 1e-9 * x.abs().max(y.abs()).max(1.0),
            _ => x == y,
        },
        (V::Array(x), V::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| json_close(p, q)),
        (V::Object(x), V::Object(y)) => x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| json_close(v, w))),
        _ => a == b,
    }
}

/// Longest text in a camera's detection and alert settings.
const MAX_TEXT: usize = 200;
/// Most sounds a loud-sound trigger may name.
const MAX_SOUNDS: usize = 20;

/// "HH:MM-HH:MM" and nothing more.
fn strict_schedule(t: &str) -> bool {
    t.trim().split('-').count() == 2 && crate::config::parse_schedule(t).is_some()
}

/// The limits of the one-alert-per-visit, night and screen-alert settings.
fn check_alert_extras(cam: &CameraConfig) -> Result<(), String> {
    if cam.alert_visit_secs.is_some_and(|s| s > 86_400) {
        return Err("One alert per visit: 0 to 86400 seconds".into());
    }
    // (The strict form is checked only when the window changes, in check_camera_sizes,
    // so a hand-written window that works keeps saving.)
    if cam.alert_night.as_deref().is_some_and(|t| !t.trim().is_empty() && (t.chars().count() > MAX_TEXT || crate::config::parse_schedule(t).is_none())) {
        return Err("Night window: write it like 21:00-06:00".into());
    }
    if cam.alert_sound.as_deref().is_some_and(|s| !matches!(s, "" | "off" | "chime" | "voice")) {
        return Err("Alert sound: off, chime or voice".into());
    }
    Ok(())
}

/// Sizes, ranges and lengths of zones, lists and texts, checked when saving a
/// value that changed (a camera saved before these limits keeps saving as
/// long as that value is unchanged).
pub(super) fn check_camera_sizes(cam: &CameraConfig, old: Option<&CameraConfig>) -> Result<(), String> {
    let changed = |f: &dyn Fn(&CameraConfig) -> serde_json::Value| old.is_none_or(|o| !json_close(&f(o), &f(cam)));
    const EPS: f64 = 1e-6;
    let inside = |q: &[f64; 2]| (-EPS..=1.0 + EPS).contains(&q[0]) && (-EPS..=1.0 + EPS).contains(&q[1]);
    let rect_ok = |r: &crate::config::ZoneRect| r.x >= -EPS && r.y >= -EPS && r.w > 0.0 && r.h > 0.0 && r.x + r.w <= 1.0 + EPS && r.y + r.h <= 1.0 + EPS;
    for (what, list, f) in [
        ("Zones", &cam.zones, (|c: &CameraConfig| serde_json::json!(c.zones)) as fn(&CameraConfig) -> serde_json::Value),
        ("Ignore zones", &cam.ignore_zones, |c: &CameraConfig| serde_json::json!(c.ignore_zones)),
    ] {
        if (list.len() > MAX_ZONES || !list.iter().all(rect_ok)) && changed(&f) {
            return Err(format!("{what}: at most {MAX_ZONES} rectangles, each inside the picture and not empty"));
        }
    }
    for (what, v, f) in [
        ("Arm window", &cam.schedule, (|c: &CameraConfig| serde_json::json!(c.schedule)) as fn(&CameraConfig) -> serde_json::Value),
        ("Alert window", &cam.alert_schedule, |c: &CameraConfig| serde_json::json!(c.alert_schedule)),
        ("No-motion watch window", &cam.no_motion_schedule, |c: &CameraConfig| serde_json::json!(c.no_motion_schedule)),
        ("Night window", &cam.alert_night, |c: &CameraConfig| serde_json::json!(c.alert_night)),
    ] {
        if v.as_deref().is_some_and(|t| !t.trim().is_empty() && (t.chars().count() > MAX_TEXT || !strict_schedule(t))) && changed(&f) {
            return Err(format!("{what}: write it like 07:00-21:00"));
        }
    }
    if cam.motion_algorithm.as_deref().is_some_and(|a| !matches!(a, "objects" | "frame-diff")) && changed(&|c: &CameraConfig| serde_json::json!(c.motion_algorithm)) {
        return Err("Algorithm: objects or frame-diff".into());
    }
    if cam.alert_priority.as_deref().is_some_and(|p| !matches!(p, "low" | "normal" | "high" | "urgent")) && changed(&|c: &CameraConfig| serde_json::json!(c.alert_priority)) {
        return Err("Priority: low, normal, high or urgent".into());
    }
    let mut seen = std::collections::HashSet::new();
    if (cam.audio_sounds.len() > MAX_SOUNDS || !cam.audio_sounds.iter().all(|x| seen.insert(x.trim().to_lowercase())) || cam.audio_sounds.iter().any(|x| x.chars().count() > 40))
        && changed(&|c: &CameraConfig| serde_json::json!(c.audio_sounds))
    {
        return Err(format!("Only these sounds: at most {MAX_SOUNDS}, each once"));
    }
    for (what, list, f) in [
        ("Zones", &cam.zone_polys, (|c: &CameraConfig| serde_json::json!(c.zone_polys)) as fn(&CameraConfig) -> serde_json::Value),
        ("Ignore zones", &cam.ignore_polys, |c: &CameraConfig| serde_json::json!(c.ignore_polys)),
    ] {
        if (list.len() > MAX_ZONES || list.iter().any(|p| p.points.len() < 3 || p.points.len() > MAX_POINTS || !p.points.iter().all(inside))) && changed(&f) {
            return Err(format!("{what}: at most {MAX_ZONES} shapes, each with 3 to {MAX_POINTS} corners inside the picture"));
        }
    }
    let nz = &cam.named_zones;
    if (nz.len() > MAX_ZONES || nz.iter().any(|z| z.points.len() < 2 || z.points.len() > MAX_POINTS || !z.points.iter().all(inside) || z.labels.len() > 30 || z.name.chars().count() > 60))
        && changed(&|c: &CameraConfig| serde_json::json!(c.named_zones))
    {
        return Err(format!("Alert zones: at most {MAX_ZONES}, each with up to {MAX_POINTS} points inside the picture, 30 objects and a name of up to 60 characters"));
    }
    if cam.ai_labels.as_ref().is_some_and(|l| l.len() > 64 || l.iter().any(|x| x.trim().is_empty() || x.chars().count() > 40)) && changed(&|c: &CameraConfig| serde_json::json!(c.ai_labels)) {
        return Err("Objects that count: at most 64, each up to 40 characters".into());
    }
    Ok(())
}

/// The `connect` settings as the camera list sends them (the form shows
/// and saves them back).
fn connect_fields(cfg: &crate::config::CameraConfig) -> serde_json::Value {
    let connect = match cfg.connect.trim().to_ascii_lowercase().as_str() {
        "baichuan" => "baichuan",
        "auto" => "auto",
        _ => "rtsp",
    };
    serde_json::json!({ "connect": connect, "baichuan_port": cfg.baichuan_port, "baichuan_channel": cfg.baichuan_channel })
}

/// Checks of a camera's settings shared by adding and changing one.
fn check_camera_fields(cam: &crate::config::CameraConfig) -> Result<(), String> {
    if let Some(e) = crate::hwdecode::check(cam.hwaccel.as_deref()) {
        return Err(e);
    }
    if !matches!(cam.transport.as_str(), "auto" | "tcp" | "udp") {
        return Err("Transport: auto, tcp or udp".into());
    }
    let connect = cam.connect.trim().to_ascii_lowercase();
    if !matches!(connect.as_str(), "" | "rtsp" | "baichuan" | "auto") {
        return Err("Connect with: rtsp, baichuan or auto".into());
    }
    if !matches!(connect.as_str(), "" | "rtsp") {
        if let Some(why) = crate::engine::connect_way::battery_reason(cam) {
            return Err(format!("Connect with: Baichuan and Auto are for always-on Reolink cameras, and {why}. Use RTSP"));
        }
        if cam.overlay {
            return Err("Connect with: burned-in text keeps the camera on RTSP (it needs the ffmpeg reader). Turn the burned-in text off to use Baichuan or Auto".into());
        }
    }
    crate::engine::check_camera_urls(cam)?;
    cam.check_no_masks()?;
    for (what, w) in [("Alert window", &cam.alert_schedule), ("No-motion watch window", &cam.no_motion_schedule)] {
        if w.as_deref().is_some_and(|t| !t.trim().is_empty() && crate::config::parse_schedule(t).is_none()) {
            return Err(format!("{what}: write it like 07:00-21:00"));
        }
    }
    for l in [&cam.alert_labels, &cam.alert_labels_night].into_iter().flatten() {
        if l.len() > 30 || l.iter().any(|x| x.trim().is_empty() || x.chars().count() > 40) {
            return Err("Notify only for: pick up to 30 objects".into());
        }
    }
    check_alert_extras(cam)?;
    if cam.alert_ignore_polys.len() > crate::config::MAX_ALERT_IGNORE_AREAS
        || cam.alert_ignore_polys.iter().any(|p| p.points.len() < 3 || p.points.len() > 64 || p.points.iter().any(|q| !(0.0..=1.0).contains(&q[0]) || !(0.0..=1.0).contains(&q[1])))
    {
        return Err(format!("Areas that don't notify: up to {} areas, each with 3 or more corners inside the picture", crate::config::MAX_ALERT_IGNORE_AREAS));
    }
    let names = crate::sound::labels::names();
    if let Some(bad) = cam.audio_sounds.iter().find(|s| !names.contains(&s.trim().to_lowercase().as_str())) {
        return Err(format!("Unknown sound '{bad}' (known: {})", names.join(", ")));
    }
    crate::config::check_named_zones(&cam.named_zones)?;
    if let Some(u) = &cam.unusual {
        if u.labels.len() > 20 || u.labels.iter().any(|l| l.trim().is_empty() || l.len() > 40) {
            return Err("Unusual activity: up to 20 labels, each a short word such as person or car".into());
        }
        if !matches!(u.mode.as_str(), "tag" | "notice" | "alert") {
            return Err("Unusual activity: the mode is tag, notice or alert".into());
        }
    }
    if let Some(s) = &cam.strangers {
        if s.schedule.as_deref().is_some_and(|t| !t.trim().is_empty() && crate::config::parse_schedule(t).is_none()) {
            return Err("Strangers: write the hours like 22:00-06:00".into());
        }
        if !matches!(s.outside.as_str(), "normal" | "quiet") {
            return Err("Strangers: outside the hours is normal or quiet".into());
        }
    }
    check_watchdog(cam)?;
    crate::controls::check_settings(cam)
}

/// The caller's own password and code sent along with a camera's settings,
/// taken out of them (see `pictures_newly_sent`).
pub(super) fn take_proof(body: &mut serde_json::Value) -> crate::account_http::MyProof {
    let mut take = |k: &str| body.as_object_mut().and_then(|o| o.remove(k)).and_then(|v| v.as_str().map(String::from));
    crate::account_http::MyProof { my_password: take("my_password"), my_code: take("my_code"), my_recovery_code: take("my_recovery_code") }
}

/// Whether a camera's change sends its alerts' pictures to the services where
/// they did not go before (`before` None: a new camera, which would otherwise
/// follow [alerts]). Like turning [alerts] alert_picture back on, that takes
/// the caller's own password; turning pictures off never does.
pub(super) fn pictures_newly_sent(alerts: &AlertConfig, before: Option<&CameraConfig>, after: &CameraConfig) -> bool {
    alerts.picture_for(Some(after)) && !alerts.picture_for(before)
}

/// The caller's own password for a camera change that sends pictures where
/// they did not go (None: not needed, or given). Written to the audit log.
/// Every one is a full proof: a two-step code is good once, also within a
/// batch of cameras (the page asks again for each).
pub(super) async fn camera_picture_proof(engine: &Arc<Engine>, caller: Option<&Caller>, ip: Option<std::net::IpAddr>, headers: &axum::http::HeaderMap, proof: &crate::account_http::MyProof, before: Option<&CameraConfig>, after: &CameraConfig) -> Option<axum::response::Response> {
    let alerts = engine.config.lock().unwrap().alerts.clone();
    let caller = caller.filter(|c| c.0 != "(open)")?;
    if !pictures_newly_sent(&alerts, before, after) {
        return None;
    }
    let ip = ip.unwrap_or(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED));
    if let Err(r) = crate::account_http::prove_admin(engine, &caller.0, ip, headers, proof, caller.1).await {
        return Some(r);
    }
    let _ = engine.db.insert_audit(&caller.0, &ip.to_string(), "alert destinations changed", &format!("cameras.{}.alert_picture", after.name), 200);
    None
}

pub(super) async fn add_camera(
    State(engine): State<Arc<Engine>>,
    caller: Option<axum::Extension<Caller>>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    headers: axum::http::HeaderMap,
    Json(mut body): Json<serde_json::Value>,
) -> axum::response::Response {
    let proof = take_proof(&mut body);
    let cam: CameraConfig = match serde_json::from_value(body) {
        Ok(c) => c,
        Err(e) => return (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": format!("invalid camera settings: {e}") }))).into_response(),
    };
    if let Some(r) = camera_picture_proof(&engine, caller.as_ref().map(|c| &c.0), peer.map(|p| p.0.ip()), &headers, &proof, None, &cam).await {
        return r;
    }
    add_camera_checked(engine, cam).await.into_response()
}

async fn add_camera_checked(engine: Arc<Engine>, mut cam: CameraConfig) -> (StatusCode, Json<serde_json::Value>) {
    cam.normalize_groups();
    // (A mask level or "share without the mask" from a page of 0.11.1 means nothing now.)
    cam.clear_old_mask_fields();
    // Added from Discovery with a saved login: the page never had its password.
    if cam.password.is_empty() && !cam.username.is_empty() {
        if let Some(l) = engine.config.lock().unwrap().discovery_logins.iter().find(|l| l.username == cam.username.trim()) {
            cam.password = l.password.clone();
        }
    }
    if cam.name.trim().is_empty() || cam.url.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "name and url are required" })),
        );
    }
    if let Err(e) = check_local_url(&cam.url) {
        return (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e })));
    }
    if let Err(e) = check_camera_fields(&cam).and_then(|_| check_camera_sizes(&cam, None)) {
        return (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e })));
    }
    if let Some(e) = camera_clash(&engine, &cam, None) {
        return (StatusCode::CONFLICT, Json(serde_json::json!({ "error": e })));
    }
    let folders = engine.config.lock().unwrap().storage.folders.clone();
    if let Err(e) = check_record_folder(&mut cam, &folders, None) {
        return (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e })));
    }
    if let Err(e) = check_copy_folder(&engine, &mut cam, None, None).await {
        return (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e })));
    }
    let id = engine.add_camera_arc(cam);
    crate::helpers::sync_all(&engine);
    (
        StatusCode::CREATED,
        Json(serde_json::json!({ "id": id, "result": "success" })),
    )
}

/// A camera's recording folder: empty = the data folder, else the name of a
/// [[storage.folders]] entry. A name that is no longer listed is kept only when
/// the camera already had it (so saving other settings still works).
fn check_record_folder(cam: &mut CameraConfig, folders: &[crate::config::FolderConfig], before: Option<&CameraConfig>) -> Result<(), String> {
    cam.folder = cam.folder.take().map(|f| f.trim().to_string()).filter(|f| !f.is_empty());
    let Some(name) = cam.folder.clone() else { return Ok(()) };
    // (Matched as trimmed, kept as set up: a folder named "NAS " is looked up by that name.)
    if let Some(f) = folders.iter().find(|f| f.name.trim() == name) {
        cam.folder = Some(f.name.clone());
        return Ok(());
    }
    if let Some(b) = before.and_then(|b| b.folder.clone()).filter(|b| b.trim() == name) {
        cam.folder = Some(b);
        return Ok(());
    }
    Err(format!("Recording folder: \"{name}\" is not one of the folders set under Storage; pick one from the list or the data folder"))
}

/// The folder event clips are also saved to: one AmberSight may use (not a
/// system folder, not its own folders), keep days in range. Checked off the
/// async workers (it looks at the disk, which may be a slow share).
async fn check_copy_folder(engine: &Arc<Engine>, cam: &mut CameraConfig, id: Option<usize>, before: Option<&CameraConfig>) -> Result<(), String> {
    // An empty folder is "off": not written as copy_events_to = "".
    cam.copy_events_to = cam.copy_folder().map(str::to_string);
    if cam.copy_events_keep_days > 3650 {
        return Err("Keep copies: at most 3650 days (0 = keep them)".into());
    }
    let Some(path) = cam.copy_folder().map(str::to_string) else { return Ok(()) };
    // Two cameras would share one <Camera> folder in the same place.
    let others: Vec<CameraConfig> = engine.cameras.read().unwrap().iter().enumerate().filter(|(i, _)| Some(*i) != id).filter_map(|(_, h)| h.as_ref().map(|h| h.cfg.read().unwrap().clone())).collect();
    if let Some(o) = crate::engine::event_copy::name_clash(cam, others.iter()) {
        return Err(format!("Also save event clips to: \"{o}\" saves to this folder under the same name; rename one of the cameras or pick another folder"));
    }
    // Looked at on the disk only when it changed (every copy checks it again,
    // so one edited into the config file is caught too), and never for long:
    // a share that does not answer must not hold the page.
    if before.and_then(|b| b.copy_folder()) == Some(path.as_str()) {
        return Ok(());
    }
    // One check of a folder at a time (a hung share must not pile up threads).
    let Some(guard) = crate::engine::event_copy::begin_check(&path) else {
        return Err("Also save event clips to: still checking this folder (it may not be answering); try again in a moment".into());
    };
    let eng = engine.clone();
    let job = tokio::task::spawn_blocking(move || {
        let _guard = guard;
        let g = crate::engine::event_copy::guards(&eng);
        let r = crate::engine::event_copy::refusal(&path, &g);
        // Saved by the owner: this is the folder copies go to from now on.
        if r.is_none() {
            crate::engine::event_copy::accept_folder(&path, &g);
        }
        r
    });
    match tokio::time::timeout(std::time::Duration::from_secs(10), job).await {
        Err(_) => Err("Also save event clips to: the folder did not answer within 10 seconds (a network share or drive that is offline?)".into()),
        Ok(r) => match r.unwrap_or_else(|_| Some("could not check the folder".into())) {
            Some(r) => Err(format!("Also save event clips to: {r}")),
            None => Ok(()),
        },
    }
}

#[derive(serde::Deserialize)]
pub(super) struct CopyTestBody {
    path: String,
}

/// `POST /api/event-copy/test {"path"}` (admin): whether event clips can be
/// saved to this folder now (a test file is written and removed there).
/// `{ok, message}`; the folder is never created.
pub(super) async fn event_copy_test(State(engine): State<Arc<Engine>>, Json(b): Json<CopyTestBody>) -> Json<serde_json::Value> {
    let Some(guard) = crate::engine::event_copy::begin_check(&b.path) else {
        return Json(serde_json::json!({ "ok": false, "message": "Still checking this folder from before: it may not be answering (an offline share or drive). Try again in a moment." }));
    };
    let job = tokio::task::spawn_blocking(move || {
        let _guard = guard;
        let g = crate::engine::event_copy::guards(&engine);
        crate::engine::event_copy::test_folder(&b.path, &g)
    });
    let res = match tokio::time::timeout(std::time::Duration::from_secs(15), job).await {
        Err(_) => Err("The folder did not answer within 15 seconds: a network share or a drive may be offline or very slow.".into()),
        Ok(r) => r.unwrap_or_else(|_| Err("could not check the folder".into())),
    };
    Json(match res {
        Ok(m) => serde_json::json!({ "ok": true, "message": m }),
        Err(m) => serde_json::json!({ "ok": false, "message": m }),
    })
}

/// A device:// or screen:// URL must build valid ffmpeg input arguments.
fn check_local_url(url: &str) -> Result<(), String> {
    if crate::local_source::is_local(url) {
        crate::local_source::input_args(url.trim(), crate::local_source::host_os())?;
    }
    if crate::ingest::push::is_push_url(url) && !crate::ingest::push::push_key(url).is_some_and(crate::ingest::push::valid_key) {
        return Err("a stream key needs 12 to 128 letters, digits, - or _".into());
    }
    if crate::ingest::foscam::is_foscam_url(url) && crate::ingest::foscam::parse_url(url).is_none() {
        return Err("a foscam:// address is foscam://host or foscam://host:port (no path, and the user name and password go in their own fields)".into());
    }
    Ok(())
}

/// A camera's watchdog settings for the browser: the plug's password is
/// replaced by `has_password`.
fn masked_watchdog(w: Option<&crate::config::CameraWatchdog>) -> serde_json::Value {
    let Some(w) = w else { return serde_json::Value::Null };
    let mut v = serde_json::to_value(w).unwrap_or_default();
    if let Some(p) = v.get_mut("power").and_then(|p| p.as_object_mut()) {
        p.remove("password");
        p.insert("has_password".into(), w.power.as_ref().is_some_and(|p| !p.password.is_empty()).into());
    }
    v
}

/// A blank plug password keeps the stored one (it is never sent to the
/// page), but only for the same switch: pointed somewhere else, the
/// password must be typed again (else it would be sent to the new address).
pub(super) fn keep_power_password(new: &mut CameraConfig, cur: &CameraConfig) {
    let Some(old) = cur.watchdog.as_ref().and_then(|w| w.power.as_ref()) else { return };
    if let Some(p) = new.watchdog.as_mut().and_then(|w| w.power.as_mut()) {
        let same = p.kind == old.kind && p.host == old.host && p.off_url == old.off_url && p.on_url == old.on_url && p.username == old.username;
        if p.password.is_empty() && same {
            p.password = old.password.clone();
        }
    }
}

/// Watchdog settings a person can easily get wrong.
fn check_watchdog(cam: &CameraConfig) -> Result<(), String> {
    let Some(w) = &cam.watchdog else { return Ok(()) };
    if let Some(m) = w.reboot.as_deref().filter(|m| !m.trim().is_empty() && *m != "auto") {
        if crate::camreboot::Method::parse(m).is_none() {
            return Err(format!("Restart method '{m}': pick auto, onvif, reolink, dahua, hikvision or none"));
        }
    }
    if let Some(p) = &w.power {
        crate::camreboot::power_requests(p).map_err(|e| format!("Power switch: {e:#}"))?;
    }
    Ok(())
}

/// Blank incoming password keeps the stored one (device creds are never
/// echoed back, so the UI cannot resend them).
fn merge_password(engine: Arc<Engine>, id: usize, cfg: CameraConfig) -> CameraConfig {
    let cams = engine.cameras.read().unwrap();
    if id < cams.len() {
        match cams[id].as_ref() {
            Some(h) => {
                let cur = h.cfg.read().unwrap();
                let mut out = cfg;
                if out.password.is_empty() && !cur.password.is_empty() {
                    out.password = cur.password.clone();
                }
                keep_power_password(&mut out, &cur);
                return out;
            }
            _ => {},
        }
    }
    cfg
}

/// Overlay the JSON object `body` onto `cur`. Keys present in `body` replace
/// the current value (null clears an optional setting); absent keys keep it.
pub(super) fn merge_camera_json(cur: &CameraConfig, body: serde_json::Value) -> Result<CameraConfig, String> {
    let serde_json::Value::Object(patch) = body else {
        return Err("expected a JSON object".into());
    };
    let mut merged = serde_json::to_value(cur).map_err(|e| e.to_string())?;
    let obj = merged.as_object_mut().ok_or("internal error")?;
    for (k, v) in patch {
        obj.insert(k, v);
    }
    let mut c: CameraConfig = serde_json::from_value(merged).map_err(|e| format!("invalid camera settings: {e}"))?;
    c.normalize_groups();
    Ok(c)
}

/// What an operator with the camera_detection right may change in a camera's
/// settings: when and where motion counts, AI, and when and how it alerts.
/// Never how the camera is reached (URLs, logins, ingest), where or whether it
/// records, commands, folders, the watchdog, overlays, its name
/// or groups, or turning it on or off.
pub(super) const OPERATOR_CAMERA_FIELDS: &[&str] = &[
    // Motion detection.
    "motion",
    "sensitivity",
    "min_object",
    "max_object",
    "contrast",
    "min_travel",
    "min_frames",
    "break_time",
    "motion_algorithm",
    "schedule",
    // Zones and ignore areas.
    "zones",
    "ignore_zones",
    "zone_polys",
    "ignore_polys",
    "named_zones",
    // Alerts.
    "alerts",
    "alert_interval",
    "alert_schedule",
    "alert_labels",
    "alert_visit_secs",
    "alert_night",
    "alert_labels_night",
    "alert_sound",
    "alert_popup",
    "alert_ignore_polys",
    "alert_priority",
    "no_motion_minutes",
    "no_motion_schedule",
    // Sound trigger.
    "audio_trigger",
    "audio_margin_db",
    "audio_min_db",
    "audio_sounds",
    // AI.
    "ai",
    "ai_labels",
    "ai_min_score",
    "ai_ignore_parked",
    "ai_strict",
    "ai_hide_unconfirmed",
    "ai_confirm_camera",
];

/// The settings an edit from `cur` to `new` changes outside what an operator
/// may change (empty: none), compared as stored.
pub(super) fn operator_edit_outside(cur: &CameraConfig, new: &CameraConfig) -> Vec<String> {
    let (Ok(serde_json::Value::Object(a)), Ok(serde_json::Value::Object(b))) = (serde_json::to_value(cur), serde_json::to_value(new)) else {
        return vec!["(the settings could not be compared)".into()];
    };
    let keys: std::collections::BTreeSet<&String> = a.keys().chain(b.keys()).collect();
    keys.into_iter().filter(|k| !OPERATOR_CAMERA_FIELDS.contains(&k.as_str()) && a.get(*k) != b.get(*k)).cloned().collect()
}

/// The settings that differ between two versions of a camera (as stored).
pub(super) fn changed_fields(a: &CameraConfig, b: &CameraConfig) -> Vec<String> {
    let (Ok(serde_json::Value::Object(a)), Ok(serde_json::Value::Object(b))) = (serde_json::to_value(a), serde_json::to_value(b)) else { return Vec::new() };
    let keys: std::collections::BTreeSet<&String> = a.keys().chain(b.keys()).collect();
    keys.into_iter().filter(|k| a.get(*k) != b.get(*k)).cloned().collect()
}

/// A camera setting an operator may change, in plain words (for admins).
pub(super) fn setting_words(field: &str) -> &'static str {
    match field {
        "motion" => "motion detection on or off",
        "sensitivity" | "min_object" | "max_object" | "contrast" | "min_travel" | "min_frames" | "break_time" | "motion_algorithm" => "motion sensitivity",
        "schedule" => "arm window",
        "zones" | "zone_polys" => "detection zones",
        "ignore_zones" | "ignore_polys" => "ignore zones",
        "named_zones" => "alert zones",
        "alerts" => "notifications on or off",
        "alert_interval" => "alert interval",
        "alert_schedule" => "alert schedule",
        "alert_labels" | "alert_night" | "alert_labels_night" => "objects that notify",
        "alert_visit_secs" => "one alert per visit",
        "alert_sound" | "alert_popup" => "alert sound and pop-up",
        "alert_ignore_polys" => "areas that don't notify",
        "alert_priority" => "alert priority",
        "no_motion_minutes" | "no_motion_schedule" => "no-motion alert",
        "audio_trigger" | "audio_margin_db" | "audio_min_db" | "audio_sounds" => "loud-sound trigger",
        "ai" => "AI on or off",
        "ai_labels" => "AI objects",
        "ai_min_score" => "AI confidence",
        _ => "AI confirmation",
    }
}

/// The changed settings in plain words, each once, in order.
pub(super) fn changes_in_words(fields: &[String]) -> String {
    let mut out: Vec<&str> = Vec::new();
    for f in fields {
        let w = setting_words(f);
        if !out.contains(&w) {
            out.push(w);
        }
    }
    out.join(", ")
}

/// One message per camera for what operators do to it in this long.
pub(super) const OPERATOR_NOTE_WINDOW: std::time::Duration = std::time::Duration::from_secs(300);

/// Tell admins what an operator changed on a camera: every change, gathered
/// into one message per camera every few minutes. `what` reads after the
/// operator's name ("changed Porch: alert schedule").
pub(super) fn tell_operator_change(engine: &Arc<Engine>, user: &str, camera: &str, what: &str) {
    let c = camera.to_string();
    crate::account_http::tell_gathered(
        engine,
        format!("operator-camera:{camera}"),
        format!("{user} {what}"),
        OPERATOR_NOTE_WINDOW,
        (format!("{camera}: changed by operator {user}"), format!("{user} {what}. Every change an operator makes is reported; if one was not meant to happen, change it back in the camera's settings.")),
        move |items, n| (format!("{c}: more changes by operators"), format!("{n} more change(s) to {c} by operators in the last minutes: {items}")),
    );
}

/// Restarts of one camera that operators' edits may cause in `RESTART_BUDGET_WINDOW`.
const RESTART_BUDGET: usize = 3;
const RESTART_BUDGET_WINDOW: std::time::Duration = std::time::Duration::from_secs(600);

/// An operator's edit of `cur` with `body`, checked: the new settings, or the answer.
fn operator_edit(cur: &CameraConfig, body: &serde_json::Value) -> Result<CameraConfig, (StatusCode, serde_json::Value)> {
    let mut new = merge_camera_json(cur, body.clone()).map_err(|e| (StatusCode::BAD_REQUEST, serde_json::json!({ "error": e })))?;
    // (A mask level or "share without the mask" sent by a page of 0.11.1
    // means nothing now, as for an admin: not a setting changed.)
    new.clear_old_mask_fields();
    let mut base = cur.clone();
    base.normalize_groups();
    // Nothing else (the same values sent back unchanged are fine).
    let outside = operator_edit_outside(&base, &new);
    if !outside.is_empty() {
        return Err((StatusCode::FORBIDDEN, serde_json::json!({ "error": format!("only an admin can change these settings of a camera: {}", outside.join(", ")), "fields": outside })));
    }
    check_camera_fields(&new).and_then(|_| check_camera_sizes(&new, Some(cur))).map_err(|e| (StatusCode::BAD_REQUEST, serde_json::json!({ "error": e })))?;
    // A camera that records only on motion would stop recording.
    if cur.motion && !new.motion && cur.record_motion_only {
        return Err((StatusCode::FORBIDDEN, serde_json::json!({ "error": "this camera records only when there is motion: turning motion detection off would stop its recording, so only an admin can do that", "fields": ["motion"] })));
    }
    Ok(new)
}

/// `PUT /api/cameras/:id` from an operator: only `OPERATOR_CAMERA_FIELDS`, on
/// the settings as they are when saved (under the cameras lock), and only the
/// keys sent.
async fn operator_update_camera(engine: Arc<Engine>, id: usize, body: serde_json::Value, user: String, ip: String) -> (StatusCode, Json<serde_json::Value>) {
    type Refusal = (StatusCode, serde_json::Value);
    if !body.is_object() {
        return (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": "expected a JSON object" })));
    }
    // The work and the checks first, on the settings as they are now; under
    // the cameras lock only a quick look that nothing changed meanwhile.
    let Some(snap) = engine.camera(id).map(|h| h.cfg.read().unwrap().clone()) else {
        return (StatusCode::NOT_FOUND, Json(serde_json::json!({ "error": "camera not found" })));
    };
    let new = match operator_edit(&snap, &body) {
        Ok(n) => n,
        Err((s, j)) => return (s, Json(j)),
    };
    let snap_v = serde_json::to_value(&snap).ok();
    let edit = move |cur: &CameraConfig| -> Result<CameraConfig, Refusal> {
        if snap_v.is_some() && serde_json::to_value(cur).ok() == snap_v {
            Ok(new)
        } else {
            Err((StatusCode::CONFLICT, serde_json::json!({ "error": "the camera's settings changed meanwhile: load them again and save" })))
        }
    };
    let (e2, name, who) = (engine.clone(), snap.name.clone(), user.clone());
    let may_restart = move |differs: &[String]| -> Result<(), Refusal> {
        if differs.is_empty() {
            return Ok(());
        }
        static RESTARTS: Mutex<Option<std::collections::HashMap<usize, std::collections::VecDeque<std::time::Instant>>>> = Mutex::new(None);
        let mut m = RESTARTS.lock().unwrap_or_else(|p| p.into_inner());
        let m = m.get_or_insert_with(Default::default);
        let now = std::time::Instant::now();
        let q = m.entry(id).or_default();
        while q.front().is_some_and(|t| now.duration_since(*t) >= RESTART_BUDGET_WINDOW) {
            q.pop_front();
        }
        if q.len() >= RESTART_BUDGET {
            let wait = q.front().map_or(RESTART_BUDGET_WINDOW, |t| RESTART_BUDGET_WINDOW.saturating_sub(now.duration_since(*t))).as_secs().max(1);
            crate::account_http::tell_admins_once(&e2, &format!("operator-restarts:{id}"), RESTART_BUDGET_WINDOW.as_secs(), format!("{name}: operators' changes held back"), format!("{who} tried to change {name} again; operators' changes restarted it {RESTART_BUDGET} times in the last 10 minutes, so more that restart it wait about {} minutes.", wait.div_ceil(60)));
            return Err((StatusCode::TOO_MANY_REQUESTS, serde_json::json!({ "error": format!("this camera restarted {RESTART_BUDGET} times for operators' changes in the last 10 minutes: wait {} minutes and save again", wait.div_ceil(60)), "retry_after": wait })));
        }
        q.push_back(now);
        Ok(())
    };
    let e = engine.clone();
    let r = tokio::task::spawn_blocking(move || e.update_camera_checked(id, edit, may_restart)).await;
    match r {
        Ok(Ok((before, after))) => {
            let fields = changed_fields(&before, &after);
            if !fields.is_empty() {
                let _ = engine.db.insert_audit(&user, &ip, &format!("camera settings changed: {}", fields.join(", ")), &after.name, 200);
            }
            if !fields.is_empty() {
                tell_operator_change(&engine, &user, &after.name, &format!("changed {}: {}", after.name, changes_in_words(&fields)));
            }
            crate::helpers::sync_all(&engine);
            (StatusCode::OK, Json(serde_json::json!({ "id": id, "result": "updated" })))
        }
        Ok(Err(Some((s, j)))) => (s, Json(j)),
        Ok(Err(None)) => (StatusCode::NOT_FOUND, Json(serde_json::json!({ "error": "camera not found" }))),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": "internal error" }))),
    }
}

pub(super) async fn update_camera(
    State(engine): State<Arc<Engine>>,
    axum::Extension(role): axum::Extension<Role>,
    caller: Option<axum::Extension<Caller>>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    headers: axum::http::HeaderMap,
    AxPath(id): AxPath<usize>,
    Json(mut body): Json<serde_json::Value>,
) -> axum::response::Response {
    let proof = take_proof(&mut body);
    // An admin's change that sends this camera's pictures out where they did not
    // go takes the password first. (Operators cannot change alert_picture.)
    if role.is_admin() && !crate::remote::is_remote(id) {
        let cur = engine.camera(id).map(|h| h.cfg.read().unwrap().clone());
        if let Some(cur) = cur {
            if let Ok(new) = merge_camera_json(&cur, body.clone()) {
                if let Some(r) = camera_picture_proof(&engine, caller.as_ref().map(|c| &c.0), peer.map(|p| p.0.ip()), &headers, &proof, Some(&cur), &new).await {
                    return r;
                }
            }
        }
    }
    update_camera_checked(engine, role, caller, peer, id, body).await.into_response()
}

async fn update_camera_checked(
    engine: Arc<Engine>,
    role: Role,
    caller: Option<axum::Extension<Caller>>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    id: usize,
    body: serde_json::Value,
) -> (StatusCode, Json<serde_json::Value>) {
    // (The sign-in layer lets only admins and operators with this right here.)
    let operator = !role.is_admin();
    if operator && !role.may(Perm::CameraDetection) {
        return (StatusCode::FORBIDDEN, Json(serde_json::json!({ "error": "admin access required for changes" })));
    }
    if operator && crate::remote::is_remote(id) {
        return (StatusCode::FORBIDDEN, Json(serde_json::json!({ "error": "only an admin can change the groups of another server's camera" })));
    }
    if operator {
        let user = caller.map(|c| c.0 .0.clone()).unwrap_or_default();
        let ip = peer.map(|p| p.0.ip().to_string()).unwrap_or_default();
        return operator_update_camera(engine, id, body, user, ip).await;
    }
    if crate::remote::is_remote(id) {
        return match crate::remote::set_groups(&engine, id, &body) {
            Ok(()) => (StatusCode::OK, Json(serde_json::json!({ "id": id, "result": "updated" }))),
            Err(e) => (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e }))),
        };
    }
    // Fields the request leaves out keep their current value, so a page
    // that does not know a setting (sub stream, folder, AI...) cannot erase it.
    let Some(cur) = engine.camera(id).map(|h| h.cfg.read().unwrap().clone()) else {
        return (StatusCode::NOT_FOUND, Json(serde_json::json!({ "error": "camera not found" })));
    };
    let mut cam = match merge_camera_json(&cur, body) {
        Ok(c) => c,
        Err(e) => return (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e }))),
    };
    // (A mask level or "share without the mask" from a page of 0.11.1 means nothing now.)
    cam.clear_old_mask_fields();
    if cam.name.trim().is_empty() || cam.url.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "name and url are required" })),
        );
    }
    if let Err(e) = check_local_url(&cam.url) {
        return (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e })));
    }
    if let Err(e) = check_camera_fields(&cam).and_then(|_| check_camera_sizes(&cam, Some(&cur))) {
        return (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e })));
    }
    if let Some(e) = camera_clash(&engine, &cam, Some(id)) {
        return (StatusCode::CONFLICT, Json(serde_json::json!({ "error": e })));
    }
    let folders = engine.config.lock().unwrap().storage.folders.clone();
    if let Err(e) = check_record_folder(&mut cam, &folders, Some(&cur)) {
        return (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e })));
    }
    if let Err(e) = check_copy_folder(&engine, &mut cam, Some(id), Some(&cur)).await {
        return (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e })));
    }
    // Renamed: everything that refers to the camera by name follows it, and
    // the camera takes the name in the same step (see rename_and_update_camera).
    let renamed = cur.name != cam.name;
    let names = (cur.name.clone(), cam.name.clone());
    if renamed {
        // (Apple Home: the new name keeps the camera's accessory id from now on.)
        crate::homekit::rename_begin(&engine, &names.0, &names.1);
    }
    let merged = merge_password(engine.clone(), id, cam);
    let updated = if renamed {
        let (e, old) = (engine.clone(), cur.name.clone());
        match tokio::task::spawn_blocking(move || e.rename_and_update_camera(id, &old, merged)).await {
            Ok(Ok(done)) => done,
            _ => {
                crate::homekit::rename_abort(&engine, &names.0, &names.1);
                return (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": "the camera's recordings could not be moved to the new name, so it was not renamed (see the server log)" })));
            }
        }
    } else {
        engine.update_camera(id, merged)
    };
    if renamed {
        if updated {
            // Apple Home keeps showing it as the same accessory (once the rename is saved).
            crate::homekit::rename_camera(&engine, &names.0, &names.1);
        } else {
            crate::homekit::rename_abort(&engine, &names.0, &names.1);
        }
    }
    if updated {
        crate::helpers::sync_all(&engine);
        (
            StatusCode::OK,
            Json(serde_json::json!({ "id": id, "result": "updated" })),
        )
    } else {
        (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "camera not found" })),
        )
    }
}

pub(super) async fn remove_camera(
    State(engine): State<Arc<Engine>>,
    AxPath(id): AxPath<usize>,
) -> Json<serde_json::Value> {
    let e = engine.clone();
    match tokio::task::spawn_blocking(move || e.remove_camera(id)).await {
        Ok(true) => {
            crate::helpers::sync_all(&engine);
            Json(serde_json::json!({ "result": "success" }))
        }
        Ok(false) => Json(serde_json::json!({ "error": "camera not found" })),
        Err(_) => Json(serde_json::json!({ "error": "the camera could not be removed (see the server log)" })),
    }
}

#[derive(serde::Deserialize)]
pub(super) struct EnableBody {
    enabled: bool,
}

pub(super) async fn set_enabled(
    State(engine): State<Arc<Engine>>,
    AxPath(id): AxPath<usize>,
    Json(body): Json<EnableBody>,
) -> Json<serde_json::Value> {
    if engine.set_enabled(id, body.enabled) {
        crate::helpers::sync_all(&engine);
        Json(serde_json::json!({ "result": "success" }))
    } else {
        Json(serde_json::json!({ "error": "camera not found" }))
    }
}

#[cfg(test)]
mod check_local_url_tests {
    use super::check_local_url;

    #[test]
    fn a_bad_foscam_address_is_refused_at_save() {
        for ok in ["foscam://192.0.2.9", "foscam://cam.example:88", "Foscam://[fd00::5]:8088", "rtsp://192.0.2.1/x"] {
            assert!(check_local_url(ok).is_ok(), "{ok}");
        }
        for bad in ["foscam://192.0.2.9/videoMain", "foscam://u:p@192.0.2.9", "foscam://192.0.2.9:0", "foscam://", "foscam://cam example"] {
            let e = check_local_url(bad).unwrap_err();
            assert!(e.starts_with("a foscam:// address is foscam://host or foscam://host:port"), "{bad}: {e}");
        }
    }
}

#[cfg(test)]
mod camera_merge_tests {
    use super::*;

    #[test]
    fn record_folder_must_be_listed() {
        let fs = vec![crate::config::FolderConfig { name: "Big".into(), path: "/big".into(), max_mb: 0, archive: false, private: None }];
        let base: CameraConfig = serde_json::from_value(serde_json::json!({ "name": "a", "url": "rtsp://x/1" })).unwrap();
        let mut c = merge_camera_json(&base, serde_json::json!({ "folder": "Big" })).unwrap();
        assert!(check_record_folder(&mut c, &fs, None).is_ok());
        let mut c = merge_camera_json(&base, serde_json::json!({ "folder": "  " })).unwrap();
        assert!(check_record_folder(&mut c, &fs, None).is_ok() && c.folder.is_none());
        let mut c = merge_camera_json(&base, serde_json::json!({ "folder": "Nope" })).unwrap();
        assert!(check_record_folder(&mut c, &fs, None).unwrap_err().contains("Nope"));
        let mut old = base.clone();
        old.folder = Some("Nope".into());
        let mut c = merge_camera_json(&old, serde_json::json!({ "fps": 5 })).unwrap();
        assert!(check_record_folder(&mut c, &fs, Some(&old)).is_ok());
        // A folder set up with spaces around its name keeps that name.
        let fs = vec![crate::config::FolderConfig { name: "NAS ".into(), path: "/nas".into(), max_mb: 0, archive: false, private: None }];
        let mut old = base.clone();
        old.folder = Some("NAS ".into());
        let mut c = merge_camera_json(&old, serde_json::json!({ "fps": 5 })).unwrap();
        assert!(check_record_folder(&mut c, &fs, Some(&old)).is_ok());
        assert_eq!(c.folder.as_deref(), Some("NAS "));
        let mut c = merge_camera_json(&base, serde_json::json!({ "folder": "NAS" })).unwrap();
        assert!(check_record_folder(&mut c, &fs, None).is_ok());
        assert_eq!(c.folder.as_deref(), Some("NAS "));
    }

    #[test]
    fn partial_camera_update_keeps_unsent_fields() {
        let cur: CameraConfig = toml::from_str(
            "name = \"Door\"\nurl = \"rtsp://h/main\"\nsub_url = \"rtsp://h/sub\"\nfolder = \"nas\"\nmin_object = 0.01\n",
        )
        .unwrap();
        // What an older page sends: no sub_url/folder; clears min_object.
        let m = merge_camera_json(&cur, serde_json::json!({"name": "Door", "url": "rtsp://h/main", "fps": 7, "min_object": null})).unwrap();
        assert_eq!(m.sub_url.as_deref(), Some("rtsp://h/sub"));
        assert_eq!(m.folder.as_deref(), Some("nas"));
        assert_eq!(m.fps, 7);
        assert_eq!(m.min_object, None);
        assert!(merge_camera_json(&cur, serde_json::json!({"fps": "fast"})).is_err());
    }

    #[test]
    fn named_zones_are_saved_merged_and_checked() {
        let cur: CameraConfig = toml::from_str("name = \"Door\"\nurl = \"rtsp://h/main\"\n").unwrap();
        assert!(cur.named_zones.is_empty());
        let body = serde_json::json!({"named_zones": [
            {"name": "Gate", "kind": "line", "points": [[0.2, 0.5], [0.8, 0.5]], "direction": "ab"},
            {"name": "Driveway", "kind": "area", "points": [[0.1, 0.1], [0.5, 0.1], [0.5, 0.6]], "seconds": 45, "labels": ["person", "car"], "alert": false}
        ]});
        let m = merge_camera_json(&cur, body).unwrap();
        assert_eq!(m.named_zones.len(), 2);
        // Defaults: on, person, 30 s, both, alert and record.
        let g = &m.named_zones[0];
        assert!(g.enabled && g.alert && g.record && g.labels == ["person"] && g.seconds == 30 && g.direction == "ab");
        assert!(!m.named_zones[1].alert);
        assert!(check_camera_fields(&m).is_ok());
        // A page that does not know them keeps them.
        let k = merge_camera_json(&m, serde_json::json!({"fps": 7})).unwrap();
        assert_eq!(k.named_zones.len(), 2);
        // Survives the config file.
        let t = toml::to_string(&k).unwrap();
        let back: CameraConfig = toml::from_str(&t).unwrap();
        assert_eq!(back.named_zones, k.named_zones);
        // Bad ones are refused.
        let bad = merge_camera_json(&m, serde_json::json!({"named_zones": [{"name": "A", "kind": "line", "points": [[0.2, 0.5]]}]})).unwrap();
        assert!(check_camera_fields(&bad).is_err());
        let clear = merge_camera_json(&m, serde_json::json!({"named_zones": []})).unwrap();
        assert!(clear.named_zones.is_empty());
    }

    #[test]
    fn baichuan_and_auto_are_refused_for_battery_cameras() {
        let wired: CameraConfig = toml::from_str("name = \"Door\"\nurl = \"rtsp://192.0.2.5/Preview_01_main\"\n").unwrap();
        for connect in ["baichuan", "auto", "rtsp"] {
            let m = merge_camera_json(&wired, serde_json::json!({ "connect": connect })).unwrap();
            assert!(check_camera_fields(&m).is_ok(), "{connect}");
        }
        assert!(check_camera_fields(&merge_camera_json(&wired, serde_json::json!({ "connect": "tcp9000" })).unwrap()).is_err());
        let battery = [
            serde_json::json!({ "connect": "auto", "on_demand": true }),
            serde_json::json!({ "connect": "baichuan", "uid": "95270000ABCDEFGH" }),
            serde_json::json!({ "connect": "baichuan", "url": "baichuan://192.0.2.9?uid=X" }),
            serde_json::json!({ "connect": "auto", "url": "https://192.0.2.9/flv?port=1935&app=bcs&stream=channel0_sub.bcs" }),
        ];
        for b in battery {
            let m = merge_camera_json(&wired, b.clone()).unwrap();
            let e = check_camera_fields(&m).unwrap_err();
            assert!(e.contains("always-on"), "{b}: {e}");
        }
        // RTSP stays allowed for a battery camera.
        let m = merge_camera_json(&wired, serde_json::json!({ "connect": "rtsp", "on_demand": true })).unwrap();
        assert!(check_camera_fields(&m).is_ok());
        // Any case, as the reader takes it.
        assert!(check_camera_fields(&merge_camera_json(&wired, serde_json::json!({ "connect": "Auto" })).unwrap()).is_ok());
        // Burned-in text keeps a camera on RTSP: said, not silently ignored.
        let e = check_camera_fields(&merge_camera_json(&wired, serde_json::json!({ "connect": "baichuan", "overlay": true })).unwrap()).unwrap_err();
        assert!(e.contains("burned-in text"), "{e}");
    }

    #[test]
    fn the_camera_list_sends_connect_so_a_save_keeps_it() {
        let cur: CameraConfig = toml::from_str("name = \"Door\"\nurl = \"rtsp://192.0.2.5/Preview_01_main\"\nconnect = \"auto\"\nbaichuan_port = 9001\nbaichuan_channel = 2\n").unwrap();
        let sent = connect_fields(&cur);
        assert_eq!(sent, serde_json::json!({ "connect": "auto", "baichuan_port": 9001, "baichuan_channel": 2 }));
        assert!(HIDDEN_FROM_NON_ADMINS.contains(&"connect") && HIDDEN_FROM_NON_ADMINS.contains(&"baichuan_port") && HIDDEN_FROM_NON_ADMINS.contains(&"baichuan_channel"));
        // The form sends back what it was given...
        let saved = merge_camera_json(&cur, serde_json::json!({ "fps": 7, "connect": sent["connect"] })).unwrap();
        assert_eq!((saved.connect.as_str(), saved.baichuan_port, saved.baichuan_channel), ("auto", Some(9001), Some(2)));
        // ...and a save that does not send the field at all keeps it too.
        let saved = merge_camera_json(&cur, serde_json::json!({ "fps": 8 })).unwrap();
        assert_eq!((saved.connect.as_str(), saved.baichuan_port, saved.baichuan_channel), ("auto", Some(9001), Some(2)));
        // The default reads as rtsp.
        let plain: CameraConfig = toml::from_str("name = \"D\"\nurl = \"rtsp://h/x\"\n").unwrap();
        assert_eq!(connect_fields(&plain)["connect"], "rtsp");
    }
}
