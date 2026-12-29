use super::*;

/// Whether a camera has PTZ: true/false from the last check, null if not checked yet.
pub(super) fn ptz_flag(id: usize, cfg: &CameraConfig) -> serde_json::Value {
    if crate::onvif_ptz::effective_cfg(id, cfg).onvif_port.is_none() {
        return false.into();
    }
    match crate::onvif_ptz::cached_any(id) {
        Some(e) if e.error.is_none() => e.caps.ptz.into(),
        _ => serde_json::Value::Null,
    }
}

/// Look at every camera's PTZ capabilities in the background (and again when
/// a camera's connection settings change or an earlier check failed). A
/// camera with no ONVIF port set is searched for one, at most one camera per
/// pass and never again for six hours if nothing answered.
pub(super) fn spawn_ptz_checker(engine: Arc<Engine>) {
    std::thread::spawn(move || loop {
        let cams: Vec<_> = engine.cameras.read().unwrap().iter().flatten().cloned().collect();
        let mut searched = false;
        for h in cams {
            let mut cfg = h.cfg.read().unwrap().clone();
            crate::engine::normalize_creds(&mut cfg);
            if cfg.onvif_port.is_none() {
                if !searched && crate::onvif_ptz::find_begin(h.id, &cfg, false) {
                    searched = true;
                    let (id, c) = (h.id, cfg.clone());
                    std::thread::spawn(move || {
                        if crate::onvif_ptz::find_run(id, &c).is_some() {
                            crate::onvif_ptz::check_caps(id, &crate::onvif_ptz::effective_cfg(id, &c));
                        }
                    });
                }
                cfg = crate::onvif_ptz::effective_cfg(h.id, &cfg);
                if cfg.onvif_port.is_none() {
                    continue;
                }
            } else {
                // (Drops an old search answer: see effective_cfg.)
                cfg = crate::onvif_ptz::effective_cfg(h.id, &cfg);
            }
            let fp = crate::onvif_ptz::fingerprint(&cfg);
            let stale = match crate::onvif_ptz::cached_caps(h.id, &fp) {
                None => true,
                Some(e) => e.due_again(),
            };
            if stale {
                crate::onvif_ptz::check_caps(h.id, &cfg);
            }
        }
        std::thread::sleep(std::time::Duration::from_secs(15));
    });
}

/// What the settings page shows about a camera's ONVIF port.
fn onvif_status(id: usize, cfg: &CameraConfig) -> serde_json::Value {
    if let Some(p) = cfg.onvif_port {
        return serde_json::json!({ "state": "configured", "configured": p, "found": null });
    }
    if !crate::onvif_ptz::find_wanted(cfg) {
        return serde_json::json!({ "state": "na", "configured": null, "found": null });
    }
    match crate::onvif_ptz::find_entry(id, cfg) {
        Some(e) if e.scanning => serde_json::json!({ "state": "searching", "configured": null, "found": null }),
        Some(e) if e.port.is_some() => serde_json::json!({ "state": "found", "configured": null, "found": e.port }),
        Some(_) => serde_json::json!({ "state": "none", "configured": null, "found": null }),
        None => serde_json::json!({ "state": "searching", "configured": null, "found": null }),
    }
}

fn onvif_cfg(engine: &Engine, id: usize) -> Result<CameraConfig, Response> {
    let h = engine.camera(id).ok_or_else(|| api_error(StatusCode::NOT_FOUND, "no such camera"))?;
    let mut cfg = h.cfg.read().unwrap().clone();
    crate::engine::normalize_creds(&mut cfg);
    Ok(cfg)
}

/// `GET /api/cameras/:id/onvif` ->
/// `{ state: "configured"|"found"|"searching"|"none"|"na", configured, found }`
pub(super) async fn onvif_get(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>) -> Response {
    match onvif_cfg(&engine, id) {
        Ok(cfg) => Json(onvif_status(id, &cfg)).into_response(),
        Err(r) => r,
    }
}

/// `POST /api/cameras/:id/sub-suggest`: a sub stream for a camera that has
/// none: from its ONVIF profiles when it has ONVIF, else from the address
/// patterns of common cameras. Each one is tried (a picture must come);
/// nothing is saved (the page asks the admin first).
pub(super) async fn sub_suggest(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>) -> Response {
    let cfg = match onvif_cfg(&engine, id) {
        Ok(c) => c,
        Err(r) => return r,
    };
    if crate::local_source::is_local(&cfg.url) || !(cfg.url.starts_with("rtsp://") || cfg.url.starts_with("rtsps://")) {
        return Json(serde_json::json!({ "suggestions": [], "why": "only network (RTSP) cameras have a sub stream" })).into_response();
    }
    let ecfg = crate::onvif_ptz::effective_cfg(id, &cfg);
    let r = tokio::task::spawn_blocking(move || {
        let mut cands: Vec<(String, &'static str)> = Vec::new();
        // ONVIF: the camera says which of its streams is the smaller one.
        if let Some(port) = ecfg.onvif_port {
            if let Some(host) = crate::onvif::host_from_rtsp_url(&ecfg.url) {
                let xaddr = format!("http://{host}:{port}/onvif/device_service");
                match crate::onvif_ptz::inspect(&xaddr, &ecfg.username, &ecfg.password) {
                    Ok(ins) => {
                        // This camera's channel (a hub or recorder has several):
                        // the one whose main stream is ours, or the only one.
                        let path = |u: &str| url::Url::parse(u).ok().map(|x| format!("{}?{}", x.path(), x.query().unwrap_or("")));
                        let mine = ins
                            .cameras
                            .iter()
                            .find(|c| c["url"].as_str().and_then(path).is_some_and(|p| Some(p) == path(&ecfg.url)))
                            .or_else(|| (ins.cameras.len() <= 1).then_some(&ins.suggested));
                        if let Some(u) = mine.and_then(|c| c["sub_url"].as_str()).filter(|u| !u.is_empty() && *u != ecfg.url) {
                            cands.push((u.to_string(), "onvif"));
                        }
                    }
                    Err(e) => tracing::debug!("camera '{}': ONVIF for a sub stream: {e:#}", ecfg.name),
                }
            }
        }
        if let Some(u) = crate::hwdecode::sub_from_pattern(&ecfg.url) {
            if !cands.iter().any(|(c, _)| *c == u) {
                cands.push((u, "pattern"));
            }
        }
        let mut out = Vec::new();
        for (u, from) in cands.into_iter().take(3) {
            let mut probe = ecfg.clone();
            probe.url = u.clone();
            let ok = grab_preview(&crate::engine::camera_url(&probe)).is_some();
            out.push(serde_json::json!({ "url": u, "from": from, "works": ok }));
        }
        out
    })
    .await
    .unwrap_or_default();
    Json(serde_json::json!({ "suggestions": r })).into_response()
}

/// `POST /api/cameras/:id/onvif/find`: search the common ONVIF ports now
/// (waits for the answer) and return the same as the GET.
pub(super) async fn onvif_find(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>) -> Response {
    let cfg = match onvif_cfg(&engine, id) {
        Ok(c) => c,
        Err(r) => return r,
    };
    if cfg.onvif_port.is_some() {
        // A set port is checked again instead of searched for.
        let c2 = crate::onvif_ptz::effective_cfg(id, &cfg);
        let _ = tokio::task::spawn_blocking(move || crate::onvif_ptz::check_caps(id, &c2)).await;
        return Json(onvif_status(id, &cfg)).into_response();
    }
    if crate::onvif_ptz::find_begin(id, &cfg, true) {
        let c2 = cfg.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if crate::onvif_ptz::find_run(id, &c2).is_some() {
                crate::onvif_ptz::check_caps(id, &crate::onvif_ptz::effective_cfg(id, &c2));
            }
        })
        .await;
    }
    Json(onvif_status(id, &cfg)).into_response()
}

#[derive(serde::Deserialize)]
pub(super) struct ShieldBody {
    #[serde(default = "default_armed")]
    pub armed: bool,
    /// Arming: wait the configured arm delay first.
    #[serde(default)]
    pub delay: bool,
}

fn default_armed() -> bool {
    true
}

#[derive(serde::Deserialize)]
pub(super) struct RecordBody {
    #[serde(default = "default_cam_id")]
    pub camera: usize,
    #[serde(default = "default_secs")]
    pub seconds: i64,
}

fn default_cam_id() -> usize {
    0
}

fn default_secs() -> i64 {
    15
}

pub(super) async fn shield(
    State(engine): State<Arc<Engine>>,
    axum::Extension(caller): axum::Extension<Caller>,
    token: Option<axum::Extension<TokenUsed>>,
    Json(body): Json<ShieldBody>,
) -> Json<serde_json::Value> {
    let source = source_of(&token);
    let token_name = token.map(|t| t.0 .0.clone());
    // Global arm/disarm (application-level; not per camera). (Off the
    // async workers: a change writes the audit log.)
    let res = tokio::task::spawn_blocking(move || {
        if body.armed && body.delay {
            let secs = engine.config.lock().unwrap().alerts.arm_delay;
            let at = engine.arm_after(secs, &caller.0);
            let armed = engine.armed_now();
            return serde_json::json!({ "armed": armed, "arming_until": (!armed).then_some(at) });
        }
        let changed = engine.set_shield(body.armed, &caller.0, &source);
        if let (Some(t), false, true) = (&token_name, body.armed, changed) {
            let (u, t2) = (caller.0.clone(), t.clone());
            crate::account_http::tell_gathered(
                &engine,
                format!("token-disarm:{}:{t}", caller.0),
                String::new(),
                TOKEN_NOTE_WINDOW,
                (format!("disarmed by a device token of {}", caller.0), format!("The device token \"{t}\" of {} disarmed the system. If that was not meant to happen, revoke it in Users and arm again.", caller.0)),
                move |_, n| (format!("disarmed again by a device token of {u}"), format!("The device token \"{t2}\" of {u} disarmed the system {n} more time(s) in the last minute. If that was not meant to happen, revoke it in Users and arm again.")),
            );
        }
        serde_json::json!({ "armed": body.armed })
    })
    .await;
    Json(res.unwrap_or_else(|_| serde_json::json!({ "error": "internal error" })))
}

#[derive(serde::Deserialize)]
pub(super) struct PauseBody {
    /// Minutes; 0 resumes; missing/null = until resumed.
    #[serde(default)]
    minutes: Option<u32>,
}

/// `GET /api/noisy` (admin): cameras that sent many notifications in the
/// last 24 hours for one thing in one part of the picture, with what to do.
pub(super) async fn noisy_list(State(engine): State<Arc<Engine>>) -> Response {
    match tokio::task::spawn_blocking(move || engine.noisy_suggestions()).await {
        Ok(v) => Json(serde_json::json!({ "suggestions": v })).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": "could not look at the notifications" }))).into_response(),
    }
}

/// `POST /api/noisy/:id/dismiss` (admin): hide this camera's suggestion for 7 days.
pub(super) async fn noisy_dismiss(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>) -> Response {
    let Some(name) = engine.camera(id).map(|h| h.cfg.read().unwrap().name.clone()) else {
        return (StatusCode::NOT_FOUND, Json(serde_json::json!({ "error": "camera not found" }))).into_response();
    };
    engine.noisy_dismiss(&name);
    Json(serde_json::json!({ "camera": name, "dismissed_days": crate::engine::noisy::DISMISS_DAYS })).into_response()
}

/// `POST /api/cameras/:id/pause {minutes}`: pause this camera's
/// notifications (admins; operators with the arm right and device tokens for
/// a day at most). Motion, recording and events carry on.
pub(super) async fn pause_alerts(State(engine): State<Arc<Engine>>, axum::Extension(caller): axum::Extension<Caller>, token: Option<axum::Extension<TokenUsed>>, role: Option<axum::Extension<Role>>, AxPath(id): AxPath<usize>, Json(body): Json<PauseBody>) -> Response {
    let Some(h) = engine.camera(id) else {
        return (StatusCode::NOT_FOUND, "camera not found").into_response();
    };
    let name = h.cfg.read().unwrap().name.clone();
    // A device token, or an operator: a day at most, never "until resumed".
    let capped = token.is_some() || role.as_ref().is_some_and(|r| r.0.is_operator());
    let minutes = if capped { token_pause(body.minutes) } else { body.minutes };
    if let (Some(t), true) = (&token, minutes != Some(0)) {
        let (u, t2, n2) = (caller.0.clone(), t.0 .0.clone(), name.clone());
        crate::account_http::tell_gathered(
            &engine,
            format!("token-pause:{}:{}:{name}", caller.0, t.0 .0),
            String::new(),
            TOKEN_NOTE_WINDOW,
            (format!("notifications paused by a device token of {}", caller.0), format!("The device token \"{}\" of {} paused the notifications of {name}. If that was not meant to happen, revoke it in Users and resume them.", t.0 .0, caller.0)),
            move |_, n| (format!("notifications paused again by a device token of {u}"), format!("The device token \"{t2}\" of {u} paused the notifications of {n2} {n} more time(s) in the last minute. If that was not meant to happen, revoke it in Users and resume them.")),
        );
    }
    let until = engine.pause_alerts(&name, minutes);
    Json(serde_json::json!({ "camera": name, "alerts_paused": until.is_some(), "alerts_paused_until": until.filter(|&u| u != i64::MAX) })).into_response()
}

#[derive(serde::Deserialize)]
pub(super) struct SwitchBody {
    /// true: on (its own settings again); false: off.
    on: bool,
}

/// `POST /api/cameras/:id/switch {on}`: switch a camera off (no recording,
/// detection or alerts, the stream stays connected) or on again; the same as
/// the MQTT `<prefix>/<camera>/enabled/set`. Admins, and operators with the
/// switch_cameras right (limited ones: their own cameras). Written to the
/// audit log; an operator switching one off is told to admins.
pub(super) async fn switch_camera(State(engine): State<Arc<Engine>>, axum::Extension(caller): axum::Extension<Caller>, role: Option<axum::Extension<Role>>, token: Option<axum::Extension<TokenUsed>>, AxPath(id): AxPath<usize>, Json(body): Json<SwitchBody>) -> Response {
    // (The sign-in layer lets only admins and operators with the right
    // through; this holds should that change.)
    if !role.as_ref().is_some_and(|r| r.0.may(Perm::SwitchCameras)) {
        return (StatusCode::FORBIDDEN, Json(serde_json::json!({ "error": "admin or operator (switch_cameras) access required" }))).into_response();
    }
    let Some(h) = engine.camera(id) else {
        return (StatusCode::NOT_FOUND, "camera not found").into_response();
    };
    let name = h.cfg.read().unwrap().name.clone();
    let source = source_of(&token);
    let operator = role.as_ref().is_some_and(|r| r.0.is_operator());
    let e = engine.clone();
    let n = name.clone();
    // (Cameras whose recording changes start again: not on this thread.)
    let _ = tokio::task::spawn_blocking(move || {
        if e.set_camera_off(&n, !body.on, &caller.0, &source) && operator && !body.on {
            tell_operator_switch(&e, &caller.0, &n);
        }
    })
    .await;
    Json(serde_json::json!({ "camera": name, "switched_off": engine.camera_off(&name) })).into_response()
}

/// Tell admins an operator switched a camera off (it records nothing until
/// switched on): the first at once, more by the same operator gathered into
/// one message every few minutes.
fn tell_operator_switch(engine: &Arc<Engine>, user: &str, camera: &str) {
    let u = user.to_string();
    crate::account_http::tell_gathered(
        engine,
        format!("operator-switch:{user}"),
        camera.to_string(),
        OPERATOR_NOTE_WINDOW,
        (format!("{camera}: switched off by operator {user}"), format!("{user} switched {camera} off: it does not record, detect or alert until it is switched on again. Every camera an operator switches off is reported; to stop it, turn off the Switch cameras off right in Users.")),
        move |items, n| (format!("more cameras switched off by operator {u}"), format!("{u} switched {n} more camera(s) off in the last minutes: {items}")),
    );
}

pub(super) async fn record_clip(
    State(engine): State<Arc<Engine>>,
    axum::Extension(access): axum::Extension<Access>,
    Json(body): Json<RecordBody>,
) -> Json<serde_json::Value> {
    // (The camera is named in the body, not the path: checked here for
    // accounts limited to some cameras, answered as if it did not exist.)
    if !engine.camera(body.camera).is_some_and(|h| access.can_name(&h.cfg.read().unwrap().name)) {
        return Json(serde_json::json!({ "error": "camera not found" }));
    }
    // Manual clip: force motion on one camera for N seconds.
    let secs = record_seconds(body.seconds);
    match engine.manual_clip(body.camera, secs) {
        Ok(()) => Json(serde_json::json!({ "recording": true, "camera": body.camera, "seconds": secs })),
        Err(e) => Json(serde_json::json!({ "error": e })),
    }
}

fn ptz_target(engine: &Engine, id: usize) -> Result<crate::onvif_ptz::PtzTarget, Response> {
    let h = engine.camera(id).ok_or_else(|| api_error(StatusCode::NOT_FOUND, "no such camera"))?;
    let mut cfg = h.cfg.read().unwrap().clone();
    crate::engine::normalize_creds(&mut cfg);
    let cfg = crate::onvif_ptz::effective_cfg(id, &cfg);
    crate::onvif_ptz::target_from_config(&cfg).map_err(|e| api_error(StatusCode::BAD_REQUEST, format!("{e:#}")))
}

fn ptz_error(e: anyhow::Error) -> Response {
    if let Some(n) = e.downcast_ref::<crate::onvif_ptz::NoPtz>() {
        return api_error(StatusCode::BAD_REQUEST, n.to_string());
    }
    tracing::warn!("PTZ: {e:#}");
    if format!("{e:#}").contains(crate::onvif::NO_ANSWER) {
        // Seen on Tapo cameras whose firmware broke ONVIF pan/tilt (fixed by a later firmware).
        return api_error(StatusCode::BAD_GATEWAY, "the camera hung up without answering the PTZ request (details are in the server log); it may also be a camera firmware problem");
    }
    api_error(StatusCode::BAD_GATEWAY, "the camera did not accept the PTZ request (details are in the server log)")
}

#[derive(serde::Deserialize, Default)]
struct TimeSyncReq {
    #[serde(default)]
    server: Option<String>,
}

/// `POST /api/cameras/:id/timesync {"server"?}` (admin): turn on the
/// camera's NTP time sync over ONVIF and set its clock now.
pub(super) async fn camera_timesync(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>, bytes: axum::body::Bytes) -> Response {
    // (Bytes, not Option<Json>: a body that fails to arrive stops this, see auth_mw. Empty: no options.)
    let body = serde_json::from_slice::<TimeSyncReq>(&bytes).ok().map(Json);
    let Some(h) = engine.camera(id) else { return api_error(StatusCode::NOT_FOUND, "no such camera") };
    let mut cfg = h.cfg.read().unwrap().clone();
    crate::engine::normalize_creds(&mut cfg);
    let server = body
        .and_then(|b| b.0.server)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| crate::timesync::DEFAULT_NTP.to_string());
    let name = cfg.name.clone();
    match tokio::task::spawn_blocking(move || crate::timesync::enable(&cfg, &server)).await {
        Ok(Ok(v)) => {
            tracing::info!("{name}: time sync turned on ({v})");
            Json(v).into_response()
        }
        Ok(Err(e)) => api_error(StatusCode::BAD_GATEWAY, format!("{e:#}")),
        Err(e) => api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `POST /api/timesync/all`: turn on time sync (NTP) and set the clock of
/// every enabled camera at once (see `timesync::enable`); one result each:
/// `{results: [{camera, ok, offset_after_s?, error?}]}`.
pub(super) async fn timesync_all(State(engine): State<Arc<Engine>>) -> Response {
    let cams: Vec<crate::config::CameraConfig> = engine
        .cameras
        .read()
        .unwrap()
        .iter()
        .flatten()
        .filter(|h| h.active.load(std::sync::atomic::Ordering::Relaxed))
        .map(|h| {
            let mut c = h.cfg.read().unwrap().clone();
            crate::engine::normalize_creds(&mut c);
            c
        })
        // Network cameras only (not a screen, a phone or another server's camera).
        .filter(|c| c.url.starts_with("rtsp") || c.url.starts_with("http"))
        .collect();
    let results = tokio::task::spawn_blocking(move || {
        std::thread::scope(|s| {
            let jobs: Vec<_> = cams
                .iter()
                .map(|c| s.spawn(move || (c.name.clone(), crate::timesync::enable(c, crate::timesync::DEFAULT_NTP))))
                .collect();
            jobs.into_iter()
                .filter_map(|j| j.join().ok())
                .map(|(name, r)| match r {
                    Ok(v) => {
                        tracing::info!("{name}: time sync turned on ({v})");
                        serde_json::json!({ "camera": name, "ok": true, "offset_after_s": v.get("offset_after_s") })
                    }
                    Err(e) => serde_json::json!({ "camera": name, "ok": false, "error": format!("{e:#}") }),
                })
                .collect::<Vec<_>>()
        })
    })
    .await
    .unwrap_or_default();
    Json(serde_json::json!({ "results": results })).into_response()
}

/// When each camera was last asked to restart here (see `reboot_slot`).
static REBOOTED: std::sync::Mutex<Vec<(usize, std::time::Instant)>> = std::sync::Mutex::new(Vec::new());

/// A camera is restarted at most once a minute from here: a double tap, or
/// an operator asking again and again, would keep it offline. Err: seconds
/// to wait. (A restart that fails gives its turn back: `reboot_failed`.)
const REBOOT_GAP: std::time::Duration = std::time::Duration::from_secs(60);

pub(super) fn reboot_slot(done: &mut Vec<(usize, std::time::Instant)>, id: usize, now: std::time::Instant) -> Result<(), u64> {
    done.retain(|(_, at)| now.saturating_duration_since(*at) < REBOOT_GAP);
    if let Some((_, at)) = done.iter().find(|(c, _)| *c == id) {
        return Err((REBOOT_GAP - now.saturating_duration_since(*at)).as_secs().max(1));
    }
    done.push((id, now));
    Ok(())
}

pub(super) fn reboot_failed(done: &mut Vec<(usize, std::time::Instant)>, id: usize) {
    done.retain(|(c, _)| *c != id);
}

/// When each camera was last asked to try again (`camera_retry`), as for restarts.
static RETRIED: std::sync::Mutex<Vec<(usize, std::time::Instant)>> = std::sync::Mutex::new(Vec::new());

/// `POST /api/cameras/:id/retry` (admin): a camera that stopped trying (a
/// refused password, see `connect_way`) tries once more with its saved
/// settings, as after a settings change (#41). Once a minute at most, so a
/// script calling it again and again does not run into the camera's lockout.
/// A camera that hasn't stopped is left alone (`"retried": false`).
pub(super) async fn camera_retry(
    State(engine): State<Arc<Engine>>,
    AxPath(id): AxPath<usize>,
    axum::Extension(admin): axum::Extension<IsAdmin>,
    axum::Extension(caller): axum::Extension<Caller>,
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>,
) -> Response {
    if !admin.0 {
        return api_error(StatusCode::FORBIDDEN, "admin access required");
    }
    let Some(h) = engine.camera(id) else { return api_error(StatusCode::NOT_FOUND, "no such camera") };
    if !h.state.read().unwrap().stopped || !h.active.load(std::sync::atomic::Ordering::Relaxed) {
        return Json(serde_json::json!({ "ok": true, "retried": false })).into_response();
    }
    if let Err(wait) = reboot_slot(&mut RETRIED.lock().unwrap(), id, std::time::Instant::now()) {
        let mut r = api_error(StatusCode::TOO_MANY_REQUESTS, format!("this camera just tried again: try again in {wait} s"));
        r.headers_mut().insert(header::RETRY_AFTER, wait.into());
        return r;
    }
    let name = h.cfg.read().unwrap().name.clone();
    let e = engine.clone();
    // (Only the worker checked above: one a settings save put in meanwhile is
    // already trying, and a second sign-in would count toward the lockout.)
    let retried = tokio::task::spawn_blocking(move || e.restart_camera_if(id, Some(&h))).await.unwrap_or(false);
    if retried {
        let _ = engine.db.insert_audit(&caller.0, &peer.ip().to_string(), "camera retry", &name, 200);
    } else {
        // Nothing restarted: the next try is not held back.
        reboot_failed(&mut RETRIED.lock().unwrap(), id);
    }
    Json(serde_json::json!({ "ok": true, "retried": retried })).into_response()
}

/// `POST /api/cameras/:id/reboot` (admins, and operators with the "reboot"
/// right for a camera they may see): restart the camera now through its own
/// interface (ONVIF, Reolink, Dahua/Amcrest or Hikvision).
pub(super) async fn camera_reboot(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>, axum::Extension(caller): axum::Extension<Caller>, axum::Extension(role): axum::Extension<Role>, token: Option<axum::Extension<TokenUsed>>) -> Response {
    // (The sign-in layer already refuses both; checked here too, as for the siren.)
    if token.is_some() {
        return api_error(StatusCode::FORBIDDEN, "restarting a camera needs a password sign-in (not a device token)");
    }
    if !role.may(Perm::Reboot) {
        return api_error(StatusCode::FORBIDDEN, "this account may not restart cameras: an admin can allow it in Settings, Users");
    }
    if engine.camera(id).is_none() {
        return api_error(StatusCode::NOT_FOUND, "no such camera");
    }
    if let Err(wait) = reboot_slot(&mut REBOOTED.lock().unwrap(), id, std::time::Instant::now()) {
        let mut r = api_error(StatusCode::TOO_MANY_REQUESTS, format!("this camera was just restarted: try again in {wait} s"));
        r.headers_mut().insert(header::RETRY_AFTER, wait.into());
        return r;
    }
    // (A restart that fails gives its turn back from inside: it still runs
    // to the end when the request that asked for it is dropped.)
    let restart = move || {
        let r = engine.reboot_camera_now(id, &caller.0);
        if r.is_err() {
            reboot_failed(&mut REBOOTED.lock().unwrap(), id);
        }
        r
    };
    match tokio::task::spawn_blocking(restart).await {
        Ok(Ok(how)) => Json(serde_json::json!({ "ok": true, "method": how })).into_response(),
        Ok(Err(e)) => api_error(StatusCode::BAD_GATEWAY, format!("{e:#}")),
        Err(e) => {
            // (The restart panicked: it did not happen.)
            reboot_failed(&mut REBOOTED.lock().unwrap(), id);
            api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
        }
    }
}

#[derive(serde::Deserialize, Default)]
struct PowerReq {
    /// Settings from the camera window (maybe not saved yet); unset = saved ones.
    #[serde(default)]
    power: Option<crate::config::PowerSwitch>,
}

/// `POST /api/cameras/:id/powercycle {"power"?}` (admin): turn the
/// camera's smart plug / PoE port off, wait, and on again.
pub(super) async fn camera_powercycle(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>, axum::Extension(caller): axum::Extension<Caller>, bytes: axum::body::Bytes) -> Response {
    // (Bytes, not Option<Json>: a body that fails to arrive stops this, see auth_mw. Empty: no options.)
    let body = serde_json::from_slice::<PowerReq>(&bytes).ok().map(Json);
    let Some(h) = engine.camera(id) else { return api_error(StatusCode::NOT_FOUND, "no such camera") };
    let mut power = body.and_then(|b| b.0.power);
    if let Some(p) = power.as_mut() {
        // Blank password: the stored one (the page never has it).
        if p.password.is_empty() {
            let mut tmp = h.cfg.read().unwrap().clone();
            tmp.watchdog = Some(crate::config::CameraWatchdog { power: Some(p.clone()), ..Default::default() });
            keep_power_password(&mut tmp, &h.cfg.read().unwrap());
            *p = tmp.watchdog.and_then(|w| w.power).unwrap_or_default();
        }
        if let Err(e) = crate::camreboot::power_requests(p) {
            return api_error(StatusCode::BAD_REQUEST, format!("{e:#}"));
        }
    }
    match tokio::task::spawn_blocking(move || engine.power_cycle_now(id, &caller.0, power)).await {
        Ok(Ok(())) => Json(serde_json::json!({ "ok": true })).into_response(),
        Ok(Err(e)) => api_error(StatusCode::BAD_GATEWAY, format!("{e:#}")),
        Err(e) => api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(serde::Deserialize, Default)]
pub(super) struct NetinfoQ {
    #[serde(default)]
    refresh: Option<String>,
}

/// `GET /api/cameras/:id/netinfo[?refresh=1]` (admin): the camera's network
/// facts (address, MAC, ports, stream path without sign-in, reachability,
/// maker/model). Never includes a user name or password.
pub(super) async fn camera_netinfo(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>, Query(q): Query<NetinfoQ>, axum::Extension(admin): axum::Extension<IsAdmin>) -> Response {
    if !admin.0 {
        return api_error(StatusCode::FORBIDDEN, "admin access required");
    }
    let Some(h) = engine.camera(id) else { return api_error(StatusCode::NOT_FOUND, "no such camera") };
    let mut cfg = h.cfg.read().unwrap().clone();
    crate::engine::normalize_creds(&mut cfg);
    // (With the port the search found: it shows the maker and model too.)
    let cfg = crate::onvif_ptz::effective_cfg(id, &cfg);
    let (ingest, online) = {
        let st = h.state.read().unwrap();
        (st.ingest, st.online)
    };
    let refresh = q.refresh.as_deref().is_some_and(|v| !v.is_empty() && v != "0");
    match tokio::task::spawn_blocking(move || crate::netinfo::collect(id, &cfg, refresh, ingest, online)).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `GET /api/cameras/:id/card-fill` (admin): whether this camera's holes can
/// be filled from its own memory card, and why not: `{offered, why?, card_mb?,
/// stream?}`. Asks the camera (a sign-in and two quick questions); answers are
/// kept for five minutes.
pub(super) async fn camera_card_fill(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>, axum::Extension(admin): axum::Extension<IsAdmin>) -> Response {
    if !admin.0 {
        return api_error(StatusCode::FORBIDDEN, "admin access required");
    }
    let Some(h) = engine.camera(id) else { return api_error(StatusCode::NOT_FOUND, "no such camera") };
    let cfg = h.cfg.read().unwrap().clone();
    match tokio::task::spawn_blocking(move || crate::engine::card_fill::check(&cfg)).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `GET /api/cameras/:id/report` (admin): the camera report, a text file to
/// attach to a bug report (see camreport.rs). Never holds a user name or
/// password. About 20 s at most; one per camera and two in all at a time (429).
pub(super) async fn camera_report(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>, axum::Extension(admin): axum::Extension<IsAdmin>) -> Response {
    if !admin.0 {
        return api_error(StatusCode::FORBIDDEN, "admin access required");
    }
    let Some(h) = engine.camera(id) else { return api_error(StatusCode::NOT_FOUND, "no such camera") };
    let Some(_busy) = crate::camreport::begin(id) else {
        return api_error(StatusCode::TOO_MANY_REQUESTS, "a camera report is being made already (one per camera, two at a time); wait for it");
    };
    let mut cfg = h.cfg.read().unwrap().clone();
    crate::engine::normalize_creds(&mut cfg);
    let cfg = crate::onvif_ptz::effective_cfg(id, &cfg);
    let hub = {
        let all = engine.config.lock().unwrap().cameras.clone();
        crate::camreport::behind_hub(&cfg, &all)
    };
    let live = {
        let st = h.state.read().unwrap();
        crate::camreport::Live {
            hub,
            ingest: st.ingest.to_string(),
            online: st.online,
            sleeping: st.sleeping,
            last_error: st.last_error.clone(),
            last_error_at: st.last_error_at,
            reconnects: st.reconnects,
            online_since: st.online_since,
            offline_since: st.offline_since,
            frames: st.frames,
            clock_skew: st.clock_skew,
            clock_zone: crate::timesync::zone_now(st.clock_skew, st.clock_zone),
        }
    };
    let (file, text) = crate::camreport::make(cfg, live).await;
    Response::builder()
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::CONTENT_DISPOSITION, format!("attachment; filename=\"{file}\""))
        .body(Body::from(text))
        .unwrap()
}

/// `GET /api/cameras/:id/watchdog` (admin): what the watchdog is doing for
/// this camera, and its recent restarts and power cycles.
pub(super) async fn camera_watchdog(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>, axum::Extension(admin): axum::Extension<IsAdmin>) -> Response {
    if !admin.0 {
        return api_error(StatusCode::FORBIDDEN, "admin access required");
    }
    match engine.watchdog_status(id) {
        Some(v) => Json(v).into_response(),
        None => api_error(StatusCode::NOT_FOUND, "no such camera"),
    }
}

/// `GET /api/cameras/:id/tamper` (admin): the camera's tamper detection:
/// state ("off", "learning", "ok", "covered", "blurred", "moved"), its
/// reference pictures, the latest scores and recent alerts.
pub(super) async fn tamper_status(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>) -> Response {
    match engine.tamper_status(id) {
        Some(v) => Json(v).into_response(),
        None => api_error(StatusCode::NOT_FOUND, "no such camera"),
    }
}

/// `POST /api/cameras/:id/tamper/reference` (admin): take the camera's
/// picture of this moment as its reference (day or night, as it shows).
pub(super) async fn tamper_set_reference(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>) -> Response {
    match engine.tamper_set_reference(id) {
        Ok(light) => {
            Json(serde_json::json!({ "ok": true, "light": light.word() })).into_response()
        }
        Err(e) => api_error(StatusCode::BAD_REQUEST, e),
    }
}

fn jpeg_reply(bytes: Option<Vec<u8>>) -> Response {
    match bytes {
        Some(b) => ([(header::CONTENT_TYPE, "image/jpeg"), (header::CACHE_CONTROL, "no-cache")], b).into_response(),
        None => api_error(StatusCode::NOT_FOUND, "no such picture"),
    }
}

/// `GET /api/cameras/:id/tamper/ref/:light` (day | night): a reference picture.
pub(super) async fn tamper_ref_picture(State(engine): State<Arc<Engine>>, AxPath((id, light)): AxPath<(usize, String)>) -> Response {
    let Some(light) = crate::tamper::Light::from_word(&light) else { return api_error(StatusCode::NOT_FOUND, "day or night") };
    jpeg_reply(engine.tamper_ref_jpeg(id, light))
}

/// `GET /api/cameras/:id/tamper/incidents/:incident/:which` (ref | cur): the
/// reference and the current picture an alert was raised with.
pub(super) async fn tamper_incident_picture(State(engine): State<Arc<Engine>>, AxPath((id, incident, which)): AxPath<(usize, i64, String)>) -> Response {
    jpeg_reply(engine.tamper_incident_jpeg(id, incident, &which))
}

/// `GET /api/cameras/:id/unusual` (admin): the camera's unusual-activity
/// learning: state ("off", "learning", "ready"), days of history and what is
/// typical for each hour of the week.
pub(super) async fn unusual_status(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>) -> Response {
    match tokio::task::spawn_blocking(move || engine.unusual_status(id)).await {
        Ok(Some(v)) => Json(v).into_response(),
        Ok(None) => api_error(StatusCode::NOT_FOUND, "no such camera"),
        Err(e) => api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `POST /api/cameras/:id/unusual/refresh` (admin): read the events not yet
/// in the history now (it is done hourly anyway); returns the new status.
pub(super) async fn unusual_refresh(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>) -> Response {
    let r = tokio::task::spawn_blocking(move || {
        let name = engine.camera(id)?.running.read().unwrap().name.clone();
        engine.activity_ingest(&name);
        engine.unusual_status(id)
    })
    .await;
    match r {
        Ok(Some(v)) => Json(v).into_response(),
        Ok(None) => api_error(StatusCode::NOT_FOUND, "no such camera"),
        Err(e) => api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `GET /api/cameras/:id/spots` (admin): how many spots the camera's AI
/// remembers as fixed objects (`remembered`), the owner's "not a ..."
/// marks (`marked`) and those still being learned (`learning`); `on`: the
/// camera's "ignore objects that have not moved" (the remembered ones count
/// only while it is on; the marks always do).
pub(super) async fn camera_spots(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>) -> Response {
    let Some(h) = engine.camera(id) else { return api_error(StatusCode::NOT_FOUND, "no such camera") };
    let cfg = h.cfg.read().unwrap().clone();
    let on = cfg.ai_ignore_parked.unwrap_or_else(|| engine.config.lock().unwrap().ai.ignore_parked);
    match tokio::task::spawn_blocking(move || engine.spot_counts(&cfg.name)).await {
        Ok(c) => Json(serde_json::json!({ "remembered": c.remembered, "marked": c.marked, "learning": c.learning, "on": on })).into_response(),
        Err(e) => api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `POST /api/cameras/:id/spots/forget` (admin): forget them all, the marks too.
pub(super) async fn forget_camera_spots(
    State(engine): State<Arc<Engine>>,
    axum::Extension(caller): axum::Extension<Caller>,
    req_parts: axum::http::request::Parts,
    AxPath(id): AxPath<usize>,
) -> Response {
    let Some(h) = engine.camera(id) else { return api_error(StatusCode::NOT_FOUND, "no such camera") };
    let name = h.cfg.read().unwrap().name.clone();
    let ip = req_parts.extensions.get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0.ip().to_string()).unwrap_or_default();
    let r = tokio::task::spawn_blocking(move || {
        let n = engine.forget_spots(&name);
        let _ = engine.db.insert_audit(&caller.0, &ip, &format!("forgot {n} remembered spot{}", if n == 1 { "" } else { "s" }), &name, 200);
        n
    })
    .await;
    match r {
        Ok(n) => Json(serde_json::json!({ "forgot": n })).into_response(),
        Err(e) => api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `GET /api/cameras/:id/ptz/presets`
pub(super) async fn ptz_presets(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>) -> Response {
    let t = match ptz_target(&engine, id) {
        Ok(t) => t,
        Err(r) => return r,
    };
    // A camera that refused the sign-in waits its hours here too (each ask is a
    // failed sign-in toward its lockout); a refusal now is remembered the same way.
    let fp = engine.camera(id).map(|h| crate::onvif_ptz::fingerprint(&ptz_cfg(&h, id)));
    if fp.as_ref().is_some_and(|fp| crate::onvif_ptz::cached_caps(id, fp).is_some_and(|c| c.refused && !c.due_again())) {
        return api_error(StatusCode::BAD_GATEWAY, "the camera refused the PTZ sign-in; check its username and password");
    }
    match tokio::task::spawn_blocking(move || crate::onvif_ptz::ptz_presets(&t)).await {
        Ok(Ok(p)) => Json(serde_json::json!({ "presets": p })).into_response(),
        Ok(Err(e)) => {
            // (Only for a camera whose PTZ was found: on one without, such as a port the
            // search took only for its 401, a refusal says nothing about a password.)
            if let Some(fp) = fp.as_ref().filter(|fp| crate::onvif_ptz::cached_caps(id, fp).is_some_and(|c| c.caps.ptz)) {
                crate::onvif_ptz::note_refused(id, fp, &e);
            }
            ptz_error(e)
        }
        Err(_) => api_error(StatusCode::INTERNAL_SERVER_ERROR, "ptz failed"),
    }
}

#[derive(serde::Deserialize)]
pub(super) struct CapsQ {
    #[serde(default)]
    refresh: Option<String>,
}

/// A camera's PTZ connection settings as the capability checks see them.
fn ptz_cfg(h: &crate::engine::CameraHandle, id: usize) -> CameraConfig {
    let mut cfg = h.cfg.read().unwrap().clone();
    crate::engine::normalize_creds(&mut cfg);
    crate::onvif_ptz::effective_cfg(id, &cfg)
}

/// The camera's capabilities, from the cache unless `refresh` (or the
/// connection settings changed / the last check failed a while ago).
async fn caps_entry(engine: &Arc<Engine>, id: usize, refresh: bool) -> Result<crate::onvif_ptz::CapsEntry, Response> {
    let h = engine.camera(id).ok_or_else(|| api_error(StatusCode::NOT_FOUND, "no such camera"))?;
    let cfg = ptz_cfg(&h, id);
    let fp = crate::onvif_ptz::fingerprint(&cfg);
    if !refresh {
        if let Some(e) = crate::onvif_ptz::cached_caps(id, &fp) {
            if !e.due_again() {
                return Ok(e);
            }
        }
    }
    tokio::task::spawn_blocking(move || crate::onvif_ptz::check_caps(id, &cfg))
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "ptz failed"))
}

/// `GET /api/cameras/:id/ptz/caps[?refresh=1]` ->
/// `{ ptz, zoom, aim, presets: [{token, name}], refused, error? }` (refused:
/// the camera turned down the sign-in, a wrong password)
pub(super) async fn ptz_caps(State(engine): State<Arc<Engine>>, axum::Extension(role): axum::Extension<Role>, AxPath(id): AxPath<usize>, Query(q): Query<CapsQ>) -> Response {
    let mut refresh = matches!(q.refresh.as_deref(), Some("1" | "true"));
    // A camera that refused the sign-in is asked again only after its hours
    // (each ask is a failed sign-in toward its lockout): only an admin, who can
    // fix the password, may ask sooner.
    if refresh && !role.is_admin() {
        if let Some(h) = engine.camera(id) {
            let fp = crate::onvif_ptz::fingerprint(&ptz_cfg(&h, id));
            if crate::onvif_ptz::cached_caps(id, &fp).is_some_and(|c| c.refused) {
                refresh = false;
            }
        }
    }
    let e = match caps_entry(&engine, id, refresh).await {
        Ok(e) => e,
        Err(r) => return r,
    };
    let mut presets: Vec<crate::onvif_ptz::Preset> = Vec::new();
    let mut error = e.error.clone();
    // (A wrong password: the page says so instead of showing nothing.)
    let mut refused = e.refused;
    if e.caps.ptz {
        if let Ok(t) = ptz_target(&engine, id) {
            match tokio::task::spawn_blocking(move || {
                crate::onvif_ptz::run_with_timeout(std::time::Duration::from_secs(5), move || crate::onvif_ptz::again_if_refused(|| crate::onvif_ptz::ptz_presets(&t)))
            })
            .await
            {
                Ok(Some(Ok(p))) => presets = p,
                Ok(Some(Err(err))) => {
                    // (Only when the settings are still the ones that answer was for.)
                    if engine.camera(id).is_some_and(|h| crate::onvif_ptz::fingerprint(&ptz_cfg(&h, id)) == e.fingerprint) {
                        crate::onvif_ptz::note_refused(id, &e.fingerprint, &err);
                    }
                    refused |= crate::onvif::sign_in_refused(&err);
                    error = Some(format!("{err:#}"));
                }
                _ => error = Some("could not read presets in time".into()),
            }
        }
    }
    let mut v = serde_json::json!({
        // (Refused just now on the presets read: no controls, the reason instead.)
        "ptz": e.caps.ptz && !(refused && error.is_some()),
        "zoom": e.caps.zoom,
        "aim": e.caps.aim.is_some(),
        "pan_tilt": e.caps.pan_tilt,
        "presets": presets,
        "refused": refused && error.is_some(),
    });
    if let Some(err) = error {
        // The details can name the camera's address and port: admins only.
        v["error"] = if role.is_admin() { err.into() } else { "the camera's PTZ could not be read".into() };
    }
    Json(v).into_response()
}

#[derive(serde::Deserialize)]
pub(super) struct AimReq {
    x: f64,
    y: f64,
    w: Option<f64>,
    h: Option<f64>,
}

/// `POST /api/cameras/:id/ptz/aim {x,y}` or `{x,y,w,h}` (picture fractions;
/// x,y = the point or the box center). Admin only (a write).
pub(super) async fn ptz_aim(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>, Json(req): Json<AimReq>) -> Response {
    let e = match caps_entry(&engine, id, false).await {
        Ok(e) => e,
        Err(r) => return r,
    };
    let size = match (req.w, req.h) {
        (Some(w), Some(h)) => Some((w, h)),
        (None, None) => None,
        _ => return api_error(StatusCode::BAD_REQUEST, "send both w and h for a box"),
    };
    let m = match crate::onvif_ptz::aim_move(&e.caps, req.x, req.y, size) {
        Ok(m) => m,
        Err(msg) => return api_error(StatusCode::BAD_REQUEST, msg),
    };
    let t = match ptz_target(&engine, id) {
        Ok(t) => t,
        Err(r) => return r,
    };
    match tokio::task::spawn_blocking(move || crate::onvif_ptz::ptz_relative(&t, &m)).await {
        Ok(Ok(())) => Json(serde_json::json!({ "ok": true })).into_response(),
        Ok(Err(e)) => ptz_error(e),
        Err(_) => api_error(StatusCode::INTERNAL_SERVER_ERROR, "ptz failed"),
    }
}

/// Body of `POST /api/cameras/:id/ptz`, selected by `action`.
#[derive(serde::Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub(super) enum PtzReq {
    Move {
        #[serde(default)]
        pan: f64,
        #[serde(default)]
        tilt: f64,
        #[serde(default)]
        zoom: f64,
        timeout_ms: Option<u64>,
    },
    Absolute {
        #[serde(default)]
        pan: f64,
        #[serde(default)]
        tilt: f64,
        #[serde(default)]
        zoom: f64,
    },
    Stop,
    Status,
    Goto { preset: String },
    SetPreset { name: String },
    RemovePreset { preset: String },
    Tour { presets: Vec<String>, dwell_s: Option<u64> },
    StopTour,
}

/// `POST /api/cameras/:id/ptz`. A write, so the middleware makes it admin-only.
pub(super) async fn ptz_action(State(engine): State<Arc<Engine>>, token: Option<axum::Extension<TokenUsed>>, axum::Extension(role): axum::Extension<Role>, AxPath(id): AxPath<usize>, Json(req): Json<PtzReq>) -> Response {
    use crate::onvif_ptz as p;
    // Moving is day-to-day; what stays set up on the camera is not.
    if token.is_some() && matches!(&req, PtzReq::SetPreset { .. } | PtzReq::RemovePreset { .. } | PtzReq::Tour { .. }) {
        return (StatusCode::FORBIDDEN, "sign in with a password for this").into_response();
    }
    if !role.is_admin() && matches!(&req, PtzReq::SetPreset { .. } | PtzReq::RemovePreset { .. }) {
        return (StatusCode::FORBIDDEN, "only an admin can save or delete presets").into_response();
    }
    let t = match ptz_target(&engine, id) {
        Ok(t) => t,
        Err(r) => return r,
    };
    if matches!(&req, PtzReq::Tour { presets, .. } if presets.is_empty()) {
        return api_error(StatusCode::BAD_REQUEST, "tour needs at least one preset");
    }
    let key = format!("cam{id}");
    let r = tokio::task::spawn_blocking(move || -> anyhow::Result<serde_json::Value> {
        let ok = serde_json::json!({ "ok": true });
        Ok(match req {
            PtzReq::Move { pan, tilt, zoom, timeout_ms } => {
                // Always bounded, so a lost Stop cannot leave the camera moving.
                let ms = timeout_ms.unwrap_or(500).clamp(100, 10_000);
                p::ptz_move(&t, pan, tilt, zoom, Some(std::time::Duration::from_millis(ms)))?;
                ok
            }
            PtzReq::Absolute { pan, tilt, zoom } => {
                p::ptz_absolute(&t, pan, tilt, zoom)?;
                ok
            }
            PtzReq::Stop => {
                p::stop_tour(&key);
                p::ptz_stop(&t)?;
                ok
            }
            PtzReq::Status => {
                let mut v = p::ptz_status(&t)?;
                v["tour"] = p::tour_running(&key).into();
                v
            }
            PtzReq::Goto { preset } => {
                p::ptz_goto(&t, &preset)?;
                ok
            }
            PtzReq::SetPreset { name } => serde_json::json!({ "ok": true, "token": p::ptz_set_preset(&t, &name)? }),
            PtzReq::RemovePreset { preset } => {
                p::ptz_remove_preset(&t, &preset)?;
                ok
            }
            PtzReq::Tour { presets, dwell_s } => {
                // Fail now (no PTZ, bad credentials) rather than in the background.
                p::ptz_presets(&t)?;
                let dwell = std::time::Duration::from_secs(dwell_s.unwrap_or(10).clamp(2, 3600));
                p::start_tour(&key, t, presets, dwell);
                ok
            }
            PtzReq::StopTour => serde_json::json!({ "ok": true, "was_running": p::stop_tour(&key) }),
        })
    })
    .await;
    match r {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => ptz_error(e),
        Err(_) => api_error(StatusCode::INTERNAL_SERVER_ERROR, "ptz failed"),
    }
}

#[derive(serde::Deserialize)]
pub(super) struct TalkQ {
    /// Sample rate of the PCM16LE the browser sends (default 48000).
    #[serde(default)]
    rate: Option<u32>,
}

/// `GET /api/cameras/:id/talk?rate=48000` -> WebSocket carrying PCM16LE mono
/// from the browser, played out through the camera's audio backchannel.
pub(super) async fn camera_talk(
    State(engine): State<Arc<Engine>>,
    AxPath(id): AxPath<usize>,
    axum::Extension(access): axum::Extension<Access>,
    axum::Extension(caller): axum::Extension<Caller>,
    axum::Extension(admin): axum::Extension<IsAdmin>,
    axum::Extension(role): axum::Extension<Role>,
    token: Option<axum::Extension<TokenUsed>>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    Query(q): Query<TalkQ>,
    ws: axum::extract::ws::WebSocketUpgrade,
) -> Response {
    // Admins, and operators with the talk right (never with a device token).
    let may = admin.0 || (role.is_operator() && role.may(Perm::TalkClip) && token.is_none());
    let ip = peer.map(|p| p.0.ip().to_string()).unwrap_or_default();
    crate::talk::handle(engine, id, access, caller, may, ip, q.rate, ws).await
}
