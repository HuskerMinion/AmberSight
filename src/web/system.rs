use super::*;

/// `PUT|POST /push/<key>`: an FLV stream sent to a push:// camera, held open
/// for as long as the sender keeps sending.
pub(super) async fn push_stream(State(engine): State<Arc<Engine>>, AxPath(key): AxPath<String>, req: Request) -> Response {
    use http_body_util::BodyExt;
    let ip = client_ip(&req);
    if crate::auth::is_locked(ip) {
        return (StatusCode::TOO_MANY_REQUESTS, "too many wrong stream keys; try again in a few minutes").into_response();
    }
    let Some(name) = engine.push_camera(&key) else {
        crate::auth::record_failure(ip);
        return (StatusCode::NOT_FOUND, "unknown stream key").into_response();
    };
    tracing::info!("camera '{name}': receiving a pushed stream from {ip} (HTTPS)");
    let mut p = crate::ingest::push::publish(&key, &format!("{ip} (HTTPS)"));
    let mut body = req.into_body();
    let mut bytes = 0u64;
    while let Some(frame) = body.frame().await {
        let Ok(frame) = frame else { break };
        if let Ok(data) = frame.into_data() {
            bytes += data.len() as u64;
            if p.write(&data).await.is_err() {
                break; // the camera stopped reading, or another sender took over
            }
        }
    }
    tracing::info!("camera '{name}': pushed stream from {ip} ended after {} MB", bytes / 1_000_000);
    (StatusCode::OK, "stream ended").into_response()
}

// ---------------------------------------------------------------- built-in AI model

/// `GET /api/ai/model`: the available models, the loaded one, and any download in progress.
pub(super) async fn ai_model_status(State(engine): State<Arc<Engine>>) -> Json<serde_json::Value> {
    let model = engine.config.lock().unwrap().ai.model.clone();
    let loaded = engine.detector().is_some();
    let current = model.as_deref().and_then(crate::ai_setup::identify).map(|m| m.id);
    let job = crate::ai_setup::job().lock().unwrap().clone();
    let dir = engine.data_dir.join("models");
    Json(serde_json::json!({
        "models": crate::ai_setup::MODELS
            .iter()
            .map(|m| serde_json::json!({ "id": m.id, "name": m.name, "about": m.about, "downloaded": dir.join(m.file).is_file() }))
            .collect::<Vec<_>>(),
        "current": current, "loaded": loaded, "job": job,
    }))
}

#[derive(serde::Deserialize)]
pub(super) struct AiModelReq {
    model: String,
}

/// `POST /api/ai/model {"model": "tiny"|"s"|"l"}` (admin): download (if needed),
/// load and switch AI on. Progress via GET.
pub(super) async fn ai_model_get(State(engine): State<Arc<Engine>>, Json(r): Json<AiModelReq>) -> Response {
    let Some(m) = crate::ai_setup::find(&r.model) else { return api_error(StatusCode::BAD_REQUEST, "unknown model") };
    {
        let mut j = crate::ai_setup::job().lock().unwrap();
        if matches!(j.state, "downloading" | "loading") {
            return api_error(StatusCode::CONFLICT, "a model is already being set up");
        }
        *j = crate::ai_setup::Job { state: "downloading", model: m.id.into(), ..Default::default() };
    }
    let dir = engine.data_dir.join("models");
    std::thread::spawn(move || {
        let set = |f: &dyn Fn(&mut crate::ai_setup::Job)| f(&mut crate::ai_setup::job().lock().unwrap());
        let r = crate::ai_setup::ensure(&dir, m, &|b, t| set(&|j| { j.bytes = b; j.total = t; })).and_then(|path| {
            set(&|j| j.state = "loading");
            engine.use_model(&path)
        });
        match r {
            Ok(()) => {
                tracing::info!("AI: {} model ready and in use", m.name);
                set(&|j| j.state = "ready");
            }
            Err(e) => {
                tracing::warn!("AI: model setup failed: {e:#}");
                let msg = format!("{e:#}");
                set(&|j| { j.state = "error"; j.error = Some(msg.clone()); });
            }
        }
    });
    Json(serde_json::json!({ "started": true })).into_response()
}

/// `POST /api/alerts/system_test` (admin): send a test system alert to every
/// notification service that is set up; says which went out.
pub(super) async fn system_alert_test(State(engine): State<Arc<Engine>>) -> Response {
    let alerts = engine.config.lock().unwrap().alerts.clone();
    let site = crate::links::own_name(&engine);
    let res = tokio::task::spawn_blocking(move || {
        crate::engine::system_alerts::send(&alerts, &format!("{site}: test"), "This is a test of AmberSight's system alerts (camera offline, recordings not written, disk nearly full).", true)
    })
    .await
    .unwrap_or_default();
    let mqtt = engine.mqtt.get().is_some();
    Json(serde_json::json!({
        "sent": res.iter().filter(|r| r.1).map(|r| r.0).collect::<Vec<_>>(),
        "failed": res.iter().filter(|r| !r.1).map(|r| r.0).collect::<Vec<_>>(),
        "mqtt": mqtt,
    }))
    .into_response()
}

// ---------------------------------------------------------------- capture helpers

/// `POST /api/helpers/pair` (admin): a one-time code for a new computer.
pub(super) async fn helpers_pair(req: Request) -> Response {
    let origin = req.headers().get(header::HOST).and_then(|h| h.to_str().ok()).map(|h| format!("https://{h}")).unwrap_or_default();
    let code = crate::helpers::new_pair_code();
    Json(serde_json::json!({ "code": code, "expires_in": crate::helpers::PAIR_SECS, "server": origin })).into_response()
}

pub(super) async fn helpers_list(State(engine): State<Arc<Engine>>) -> Json<serde_json::Value> {
    Json(crate::helpers::list(&engine))
}

#[derive(serde::Deserialize)]
pub(super) struct RenameReq {
    name: String,
}

pub(super) async fn helpers_rename(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<String>, Json(r): Json<RenameReq>) -> Response {
    let name: String = r.name.trim().chars().filter(|c| !c.is_control()).take(64).collect();
    if name.is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "enter a name");
    }
    let mut cfg = engine.config.lock().unwrap();
    let Some(h) = cfg.helpers.iter_mut().find(|h| h.id == id) else { return api_error(StatusCode::NOT_FOUND, "no such computer") };
    h.name = name;
    if let Err(e) = cfg.save(&engine.config_path) {
        return api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("could not save: {e:#}"));
    }
    Json(serde_json::json!({ "ok": true })).into_response()
}

pub(super) async fn helpers_remove(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<String>) -> Response {
    match crate::helpers::remove(&engine, &id) {
        Ok(true) => Json(serde_json::json!({ "removed": id })).into_response(),
        Ok(false) => api_error(StatusCode::NOT_FOUND, "no such computer"),
        Err(e) => api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("could not save: {e:#}")),
    }
}

/// `POST /api/helpers/:id/sources`: the screens and windows that computer offers.
pub(super) async fn helpers_sources(AxPath(id): AxPath<String>) -> Response {
    match crate::helpers::request(&id, serde_json::json!({ "type": "list" }), std::time::Duration::from_secs(10)).await {
        Ok(v) => Json(serde_json::json!({ "monitors": v["monitors"], "windows": v["windows"] })).into_response(),
        Err(e) => api_error(StatusCode::BAD_GATEWAY, format!("{e:#}")),
    }
}

#[derive(serde::Deserialize)]
pub(super) struct ThumbReq {
    source: serde_json::Value,
    #[serde(default)]
    width: Option<u32>,
}

/// `POST /api/helpers/:id/thumb {source, width}` -> a small JPEG of that source.
pub(super) async fn helpers_thumb(AxPath(id): AxPath<String>, Json(r): Json<ThumbReq>) -> Response {
    let msg = serde_json::json!({ "type": "thumb", "source": r.source, "width": r.width.unwrap_or(320).clamp(80, 640) });
    let v = match crate::helpers::request(&id, msg, std::time::Duration::from_secs(15)).await {
        Ok(v) => v,
        Err(e) => return api_error(StatusCode::BAD_GATEWAY, format!("{e:#}")),
    };
    if let Some(err) = v["error"].as_str() {
        return api_error(StatusCode::BAD_GATEWAY, err.to_string());
    }
    let Some(b64) = v["jpeg"].as_str() else { return api_error(StatusCode::BAD_GATEWAY, "no picture") };
    match base64::Engine::decode(&base64::engine::general_purpose::STANDARD, b64) {
        Ok(jpeg) if jpeg.len() < 4 << 20 => Response::builder()
            .header(header::CONTENT_TYPE, "image/jpeg")
            .header(header::CACHE_CONTROL, "no-store")
            .body(Body::from(jpeg))
            .unwrap(),
        _ => api_error(StatusCode::BAD_GATEWAY, "bad picture"),
    }
}

#[derive(serde::Deserialize)]
struct RegisterReq {
    code: String,
    #[serde(default)]
    machine: String,
    #[serde(default)]
    os: String,
}

/// `POST /helper/register {code, machine, os}`: a new helper's id and token.
pub(super) async fn helper_register(State(engine): State<Arc<Engine>>, req: Request) -> Response {
    let ip = client_ip(&req);
    if crate::auth::is_locked(ip) {
        return (StatusCode::TOO_MANY_REQUESTS, "too many wrong codes; try again in a few minutes").into_response();
    }
    let Ok(bytes) = axum::body::to_bytes(req.into_body(), 8 * 1024).await else {
        return (StatusCode::BAD_REQUEST, "bad request").into_response();
    };
    let Ok(r) = serde_json::from_slice::<RegisterReq>(&bytes) else {
        return (StatusCode::BAD_REQUEST, "expected {\"code\", \"machine\", \"os\"}").into_response();
    };
    match crate::helpers::register(&engine, &r.code, &r.machine, &r.os) {
        Ok((id, token, name)) => {
            crate::auth::record_success(ip);
            let _ = engine.db.insert_audit("(capture helper)", &ip.to_string(), "helper paired", &name, 200);
            tracing::info!("capture helper '{name}' paired from {ip}");
            Json(serde_json::json!({ "id": id, "token": token, "name": name })).into_response()
        }
        Err(e) => {
            crate::auth::record_failure(ip);
            (StatusCode::UNAUTHORIZED, format!("{e:#}")).into_response()
        }
    }
}

/// `GET /helper/ws` (Authorization: Bearer <token>, X-Helper-Id: <id>).
pub(super) async fn helper_ws(State(engine): State<Arc<Engine>>, ws: axum::extract::WebSocketUpgrade, req_headers: axum::http::HeaderMap, axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>) -> Response {
    let ip = peer.ip();
    if crate::auth::is_locked(ip) {
        return (StatusCode::TOO_MANY_REQUESTS, "locked out").into_response();
    }
    let id = req_headers.get("x-helper-id").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let token = req_headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).unwrap_or("").trim().to_string();
    let Some(helper) = crate::helpers::authenticate(&engine, &id, &token) else {
        crate::auth::record_failure(ip);
        return (StatusCode::UNAUTHORIZED, "unknown helper").into_response();
    };
    ws.max_message_size(8 << 20).on_upgrade(move |socket| crate::helpers::run_socket(engine, helper, socket))
}

#[derive(serde::Deserialize)]
pub(super) struct HelperCodeQ {
    #[serde(default)]
    code: String,
}

/// `GET /helper/download/:file?code=` - the helper program (this server's own
/// executable) or ffmpeg, while a pairing code is valid.
pub(super) async fn helper_download(AxPath(file): AxPath<String>, Query(q): Query<HelperCodeQ>, req: Request) -> Response {
    let ip = client_ip(&req);
    if crate::auth::is_locked(ip) {
        return (StatusCode::TOO_MANY_REQUESTS, "locked out").into_response();
    }
    if !crate::helpers::code_valid(&q.code) {
        crate::auth::record_failure(ip);
        return (StatusCode::UNAUTHORIZED, "the pairing code has expired; make a new one").into_response();
    }
    let path = match file.as_str() {
        "ambersight.exe" | "ambersight" => std::env::current_exe().ok(),
        "ffmpeg.exe" | "ffmpeg" => crate::ffmpeg_bin::existing(),
        _ => None,
    };
    let Some(path) = path.filter(|p| p.is_file()) else { return (StatusCode::NOT_FOUND, "not available on this server").into_response() };
    let Ok(f) = tokio::fs::File::open(&path).await else { return (StatusCode::NOT_FOUND, "not available").into_response() };
    let len = f.metadata().await.map(|m| m.len()).unwrap_or(0);
    Response::builder()
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_LENGTH, len)
        .header(header::CONTENT_DISPOSITION, format!("attachment; filename=\"{file}\""))
        .body(Body::from_stream(tokio_util::io::ReaderStream::new(f)))
        .unwrap()
}

/// The web app, except for a display session (wall TV, tablet): it only
/// watches, so it goes to display mode instead of half a web app.
pub(super) async fn index_page(State(engine): State<Arc<Engine>>, headers: axum::http::HeaderMap) -> Response {
    let acc = accounts(&engine);
    if crate::auth::session_from_headers(&headers, &acc).is_some_and(|(t, _)| crate::auth::session_is_display(t)) {
        return Response::builder().status(StatusCode::FOUND).header(header::LOCATION, "/display").header(header::CACHE_CONTROL, "no-store").body(Body::empty()).unwrap();
    }
    let mut r = static_files::index(headers).await;
    // (A browser must ask again: the same address answers a display differently.)
    r.headers_mut().insert(header::VARY, HeaderValue::from_static("accept-encoding, cookie"));
    r
}

/// `GET /api/hwdecode`: the Hardware decoding preference, the graphics
/// cards, what the start-up test of hardware decoding found on each, what
/// Auto uses, and how each camera decodes now.
pub(super) async fn hwdecode_status(State(engine): State<Arc<Engine>>) -> Json<serde_json::Value> {
    let mut v = tokio::task::spawn_blocking(crate::hwdecode::status_json).await.unwrap_or_default();
    let cams: Vec<serde_json::Value> = engine
        .cameras
        .read()
        .unwrap()
        .iter()
        .flatten()
        .map(|h| serde_json::json!({ "id": h.id, "name": h.state.read().unwrap().name, "decode": h.decode.lock().unwrap().json() }))
        .collect();
    v["cameras"] = serde_json::Value::Array(cams);
    Json(v)
}

pub(super) async fn status(
    State(engine): State<Arc<Engine>>,
    axum::Extension(admin): axum::Extension<IsAdmin>,
    caller: Option<axum::Extension<Caller>>,
    headers: axum::http::HeaderMap,
) -> Json<serde_json::Value> {
    // (Disk and database work: off the async threads.)
    let e = engine.clone();
    let mut v = tokio::task::spawn_blocking(move || status_json(&e)).await.unwrap_or_default();
    // The public demo never shows the host's network addresses, and a wall
    // display has no use for them.
    let acc = accounts(&engine);
    let display = crate::auth::session_from_headers(&headers, &acc).is_some_and(|(t, _)| crate::auth::session_is_display(t));
    if display || caller.is_some_and(|c| crate::auth::is_demo(&acc, &c.0 .0)) {
        v["tailnet"] = serde_json::Value::Null;
    }
    // Folder paths are for admins.
    if !admin.0 {
        if let Some(o) = v.as_object_mut() {
            o.remove("data_dir");
            if let Some(f) = o.get_mut("storage").and_then(|s| s.get_mut("folders")).and_then(|f| f.as_array_mut()) {
                for x in f.iter_mut() {
                    if let Some(x) = x.as_object_mut() {
                        x.remove("path");
                    }
                }
            }
        }
    }
    Json(v)
}

fn status_json(engine: &Arc<Engine>) -> serde_json::Value {
    // (Before taking the camera list: disk and database work.)
    let storage = engine.storage_status();
    let cams = engine.cameras.read().unwrap();
    let online = cams.iter().filter(|s| s.is_some()).map(|s| s.as_ref().unwrap()).filter(|h| h.state.read().unwrap().online).count();
    let total = cams.iter().filter(|s| s.is_some()).count();
    drop(cams);
    let events = engine.total_events();
    // (A copy: the network lookups below never hold the shared config lock.)
    let server = engine.config.lock().unwrap().server.clone();
    serde_json::json!({
        "app": "AmberSight",
        "name": crate::links::own_name(engine),
        "version": env!("CARGO_PKG_VERSION"),
        "uptime_seconds": chrono::Utc::now().timestamp() - engine.started,
        // True while the start-up work on the recordings (indexing, layout check) is still running.
        "checking_recordings": engine.db.importing() || crate::engine::reindex::pass_running(),
        "cameras": total,
        "online": online,
        "armed": engine.armed_now(),
        "arming_until": engine.arming_until(),
        "arm_delay": engine.config.lock().unwrap().alerts.arm_delay,
        "events": events,
        "webhook": engine.config.lock().unwrap().alerts.webhook_url.is_some(),
        "data_dir": engine.data_dir.to_string_lossy(),
        "storage": storage,
        "profile": engine.active_profile(),
        "ffmpeg": crate::ffmpeg_bin::status(),
        // The server's Tailscale address, for the app's remote access setup (null without one).
        "tailnet": crate::tailnet::status(&server),
    })
}

#[derive(serde::Deserialize)]
pub(super) struct StatsQ {
    #[serde(default)]
    since: u64,
}

/// Live machine/camera/storage figures for the status panel (cached by the
/// sampler thread, so this never touches the disk). `since` = last history
/// sequence the page already has.
pub(super) async fn stats(
    State(engine): State<Arc<Engine>>,
    axum::Extension(access): axum::Extension<Access>,
    axum::Extension(admin): axum::Extension<IsAdmin>,
    Query(q): Query<StatsQ>,
) -> Response {
    let up = chrono::Utc::now().timestamp() - engine.started;
    let mut j = engine.stats.json(up, q.since, &|c| access.can_slug(&c.slug));
    // Folder paths and machine details (GPU, network, AI, write rates) are for admins.
    if !admin.0 {
        strip_stats_for_viewer(&mut j);
    }
    ([(header::CACHE_CONTROL, "no-store")], Json(j)).into_response()
}

/// What a viewer (not admin) does not get from /api/stats: folder paths and
/// names, write rates, and the machine's GPU, network and AI details.
pub(super) fn strip_stats_for_viewer(j: &mut serde_json::Value) {
    for d in j.get_mut("storage").and_then(|s| s.as_array_mut()).into_iter().flatten() {
        if let Some(o) = d.as_object_mut() {
            for k in ["path", "write_bps", "tier"] {
                o.remove(k);
            }
        }
    }
    if let Some(o) = j.as_object_mut() {
        for k in ["gpu", "net", "ai"] {
            o.remove(k);
        }
    }
    for h in ["history", "history_1h"] {
        if let Some(o) = j.get_mut(h).and_then(|v| v.as_object_mut()) {
            for k in ["ai_p50", "ai_checks", "gpu", "rx", "tx", "writes"] {
                o.remove(k);
            }
        }
    }
}

/// `POST /api/system/restart` (admin): stop so the service manager starts
/// AmberSight again (as after an update). 409 when it is not run by one.
pub(super) async fn system_restart(State(engine): State<Arc<Engine>>, axum::Extension(caller): axum::Extension<Caller>, axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>) -> Response {
    if let Some(refused) = restart_refusal(crate::update::under_service(), crate::update::installing()) {
        return refused;
    }
    tracing::info!("restart requested from Settings by {}", caller.0);
    // (It takes no password. What waits to go out is sent before it stops: see cli.rs.)
    crate::account_http::tell_admins(&engine, "restart requested".to_string(), format!("{} asked for a restart of the server, from {}.", caller.0, peer.ip()));
    // Shortly after the answer has gone out (time for the page to sign out
    // over https first when moving to http, see https_settings.js).
    tokio::spawn(async {
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        crate::update::request_restart();
    });
    Json(serde_json::json!({ "ok": true })).into_response()
}

/// Why a restart from Settings is refused (409), if it is: not run by a
/// service manager, or an update is being installed.
pub(super) fn restart_refusal(under_service: bool, installing: bool) -> Option<Response> {
    let why = if !under_service {
        "AmberSight is not running as a service here, so it cannot restart itself; restart it by hand"
    } else if installing {
        "an update is being installed; try again when it has finished"
    } else {
        return None;
    };
    Some((StatusCode::CONFLICT, Json(serde_json::json!({ "error": why }))).into_response())
}

/// `GET /api/health` → cameras, disks and warnings.
pub(super) async fn health(State(engine): State<Arc<Engine>>) -> Json<serde_json::Value> {
    let e = engine.clone();
    Json(tokio::task::spawn_blocking(move || e.health()).await.unwrap_or_default())
}

/// `GET /api/connections`: browsers and apps using this server in the last
/// hour, capture helpers and pushed streams.
pub(super) async fn connections(State(engine): State<Arc<Engine>>) -> Json<serde_json::Value> {
    let names = |id: usize| engine.camera(id).map(|h| h.cfg.read().unwrap().name.clone());
    let pushes: Vec<serde_json::Value> = engine
        .config
        .lock()
        .unwrap()
        .cameras
        .iter()
        .filter_map(|c| {
            let key = crate::ingest::push::push_key(&c.url)?;
            let sender = crate::ingest::push::sender(key);
            Some(serde_json::json!({
                "camera": c.name,
                "helper": c.capture.as_ref().map(|h| h.helper.clone()),
                "from": sender.as_ref().map(|(_, f)| f.clone()),
                "seconds": sender.map(|(a, _)| a.as_secs()),
            }))
        })
        .collect();
    Json(serde_json::json!({
        "clients": crate::conns::list(&names),
        "transcodes": crate::transcode::status(),
        "helpers": crate::helpers::list(&engine)["helpers"],
        "pushes": pushes,
    }))
}

#[derive(serde::Deserialize)]
pub(super) struct LogsQ {
    /// error | warn | info (default)
    #[serde(default)]
    level: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

/// `GET /api/logs?level=warn&limit=200` → recent log lines, oldest first.
pub(super) async fn logs(Query(q): Query<LogsQ>) -> Json<serde_json::Value> {
    let level = match q.level.as_deref() {
        Some("error") => tracing::Level::ERROR,
        Some("warn") => tracing::Level::WARN,
        _ => tracing::Level::INFO,
    };
    Json(serde_json::json!({ "lines": crate::logbuf::recent(level, q.limit.unwrap_or(300).min(2000)) }))
}
