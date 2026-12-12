use super::*;

// ---------------------------------------------------------------------------
// ONVIF discovery and PTZ
// ---------------------------------------------------------------------------

#[derive(serde::Deserialize)]
pub(super) struct DiscoverQuery {
    seconds: Option<u64>,
    /// Also scan this range directly, e.g. 192.168.1.0/24.
    subnet: Option<String>,
}

/// `GET /api/discover?seconds=3`: ONVIF devices answering a WS-Discovery
/// probe (admin only; no credentials involved).
pub(super) async fn discover_devices(Query(q): Query<DiscoverQuery>) -> Response {
    let wait = std::time::Duration::from_secs(q.seconds.unwrap_or(3).clamp(1, 15));
    let hosts = match q.subnet.as_deref().filter(|s| !s.trim().is_empty()).map(crate::onvif_ptz::parse_subnets) {
        Some(Ok(h)) => h,
        Some(Err(e)) => return api_error(StatusCode::BAD_REQUEST, &format!("{e:#}")),
        None => Vec::new(),
    };
    let r = tokio::task::spawn_blocking(move || {
        let mut d = crate::onvif_ptz::discover(wait);
        let (more, rtsp) = if hosts.is_empty() { (Vec::new(), Vec::new()) } else { crate::onvif_ptz::discover_hosts(&hosts, wait) };
        for m in more {
            if !d.iter().any(|x| x.ip == m.ip) {
                d.push(m);
            }
        }
        (d, rtsp)
    })
    .await;
    match r {
        Ok((devices, rtsp_only)) => Json(serde_json::json!({ "devices": devices, "rtsp_only": rtsp_only })).into_response(),
        Err(_) => api_error(StatusCode::INTERNAL_SERVER_ERROR, "discovery failed"),
    }
}

/// `GET /api/devices` (admin): local capture devices and screens, as
/// `{video:[{name,url}], audio:[{name,url}], screen:[{name,url}], note?}`.
pub(super) async fn local_devices() -> Response {
    match tokio::task::spawn_blocking(crate::local_source::list_devices).await {
        Ok(l) => Json(l).into_response(),
        Err(_) => api_error(StatusCode::INTERNAL_SERVER_ERROR, "device listing failed"),
    }
}

#[derive(serde::Deserialize)]
pub(super) struct InspectReq {
    xaddr: String,
    #[serde(default)]
    username: String,
    #[serde(default)]
    password: String,
}

/// `POST /api/discover/inspect`: identity, profiles, stream URLs and a
/// suggested camera config for one device. The password is never echoed.
#[derive(serde::Deserialize)]
pub(super) struct PreviewReq {
    pub(super) url: String,
    #[serde(default)]
    pub(super) sub_url: Option<String>,
    #[serde(default)]
    pub(super) username: String,
    #[serde(default)]
    pub(super) password: String,
}

/// The address a found camera's picture is read from: its small stream if it has one.
fn preview_source(req: &PreviewReq) -> &str {
    req.sub_url.as_deref().map(str::trim).filter(|u| !u.is_empty()).unwrap_or(req.url.trim())
}

/// How long a sign-in with a saved login lets the picture use it on that host.
const SAVED_LOGIN_FOR: std::time::Duration = std::time::Duration::from_secs(3600);
const SAVED_LOGIN_HOSTS: usize = 256;
/// (host, username, when): where a saved Discovery login signed in lately.
static SAVED_LOGIN_AT: std::sync::Mutex<Vec<(String, String, std::time::Instant)>> = std::sync::Mutex::new(Vec::new());

fn saved_login_host(url: &str) -> Option<String> {
    crate::onvif::host_from_rtsp_url(url).map(|h| h.to_ascii_lowercase())
}

pub(super) fn note_saved_login_worked(host: &str, username: &str) {
    let mut l = SAVED_LOGIN_AT.lock().unwrap_or_else(|e| e.into_inner());
    l.retain(|e| e.2.elapsed() < SAVED_LOGIN_FOR && !(e.0 == host && e.1 == username));
    l.push((host.to_string(), username.to_string(), std::time::Instant::now()));
    if l.len() > SAVED_LOGIN_HOSTS {
        l.remove(0);
    }
}

pub(super) fn saved_login_worked(host: &str, username: &str) -> bool {
    SAVED_LOGIN_AT.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|e| e.2.elapsed() < SAVED_LOGIN_FOR && e.0 == host && e.1 == username)
}

/// The page never has a saved login's password: fill it in here. Only for a
/// host that login has just signed in to while looking for cameras: asked for
/// any other address, it goes nowhere, and that camera is not tried at all (a
/// try with no password would count as a failed sign-in).
pub(super) fn use_saved_login(req: &mut PreviewReq, saved: &[crate::config::LoginPair], worked: impl Fn(&str, &str) -> bool) -> Result<(), &'static str> {
    if req.username.is_empty() || !req.password.is_empty() {
        return Ok(());
    }
    let Some(s) = saved.iter().find(|s| s.username == req.username && !s.password.is_empty()) else { return Ok(()) };
    let host = saved_login_host(preview_source(req)).ok_or("not a camera address")?;
    if !worked(&host, &req.username) {
        return Err("this saved login has not signed in to that camera");
    }
    req.password = s.password.clone();
    Ok(())
}

/// Where to read a found camera's picture from, with the login in the address,
/// for ffmpeg. RTSP addresses only.
pub(super) fn preview_input(req: &PreviewReq) -> Result<String, &'static str> {
    let from = preview_source(req);
    let mut u = url::Url::parse(from).map_err(|_| "not a camera address")?;
    if !matches!(u.scheme(), "rtsp" | "rtsps") || u.host_str().is_none_or(str::is_empty) {
        return Err("only RTSP cameras can show a picture here");
    }
    if !req.username.is_empty() {
        u.set_username(&req.username).map_err(|_| "bad user name")?;
        u.set_password(Some(&req.password)).map_err(|_| "bad password")?;
    }
    Ok(u.to_string())
}

/// One frame from a found camera, as a small JPEG, so people can tell their
/// cameras apart before adding them. `POST /api/discover/preview {url, sub_url?,
/// username, password}` (admin). A blank password = the saved one, for a camera
/// that login signed in to. A few at a time; gives up after 12 seconds.
pub(super) async fn discover_preview(State(engine): State<Arc<Engine>>, Json(mut req): Json<PreviewReq>) -> Response {
    static AT_ONCE: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(3);
    let saved = engine.config.lock().unwrap().discovery_logins.clone();
    if let Err(e) = use_saved_login(&mut req, &saved, saved_login_worked) {
        return api_error(StatusCode::FORBIDDEN, e);
    }
    let input = match preview_input(&req) {
        Ok(u) => u,
        Err(e) => return api_error(StatusCode::BAD_REQUEST, e),
    };
    let Ok(_slot) = AT_ONCE.acquire().await else {
        return api_error(StatusCode::SERVICE_UNAVAILABLE, "busy");
    };
    let frame = tokio::task::spawn_blocking(move || grab_preview(&input)).await.ok().flatten();
    match frame {
        Some(jpeg) => Response::builder()
            .header(header::CONTENT_TYPE, "image/jpeg")
            .header(header::CACHE_CONTROL, "no-store")
            .body(Body::from(jpeg))
            .unwrap(),
        // (No detail: the answer must never echo the address with its login.)
        None => api_error(StatusCode::BAD_GATEWAY, "the camera did not send a picture"),
    }
}

pub(super) fn grab_preview(input: &str) -> Option<Vec<u8>> {
    use std::process::Stdio;
    let vf = "scale=320:-2";
    let mut child = crate::child::ffmpeg()
        .args(["-hide_banner", "-loglevel", "quiet"])
        .args(if input.starts_with("rtsp") { &["-rtsp_transport", "tcp"][..] } else { &[][..] })
        .args(["-i", input, "-vf", vf, "-frames:v", "1", "-f", "image2pipe", "-c:v", "mjpeg", "-q:v", "6", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        use std::io::Read;
        let mut b = Vec::new();
        let _ = (&mut out).take(4 << 20).read_to_end(&mut b);
        b
    });
    let until = std::time::Instant::now() + std::time::Duration::from_secs(12);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if std::time::Instant::now() < until => std::thread::sleep(std::time::Duration::from_millis(100)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
    }
    reader.join().ok().filter(|b| b.len() > 100 && b.starts_with(&[0xff, 0xd8]))
}

pub(super) async fn discover_inspect(Json(req): Json<InspectReq>) -> Response {
    let r = tokio::task::spawn_blocking(move || crate::onvif_ptz::inspect(&req.xaddr, &req.username, &req.password)).await;
    match r {
        Ok(Ok(i)) => Json(i).into_response(),
        Ok(Err(e)) => api_error(StatusCode::BAD_GATEWAY, format!("{e:#}")),
        Err(_) => api_error(StatusCode::INTERNAL_SERVER_ERROR, "inspect failed"),
    }
}

#[cfg(test)]
mod discover_inspect_tests {
    use super::*;

    /// Find cameras > Inspect against a camera that echoes the WS-Security
    /// header: the error sent to the page holds none of it.
    #[tokio::test]
    async fn inspect_error_to_the_page_holds_no_echoed_security_header() {
        use crate::onvif::echo_device;
        let (port, sent) = echo_device::start("400 Bad Request");
        let req = InspectReq { xaddr: format!("http://127.0.0.1:{port}/onvif/device_service"), username: echo_device::USER.into(), password: echo_device::PASS.into() };
        let r = discover_inspect(Json(req)).await;
        assert_eq!(r.status(), StatusCode::BAD_GATEWAY);
        let body = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains("SOAP fault: Sender not Authorized"), "{text}");
        echo_device::assert_clean(&text, &sent);
    }
}

/// `GET /api/discover/watch` (admin): the other subnets Find cameras scans, the
/// hourly new-camera check (on/off), ignored addresses, and what the last
/// check found that is not a camera here yet.
pub(super) async fn get_discovery_watch(State(engine): State<Arc<Engine>>) -> Json<serde_json::Value> {
    let d = engine.config.lock().unwrap().discovery.clone();
    let (found, last) = crate::engine::newcams::current(&engine);
    Json(serde_json::json!({ "ranges": d.ranges, "watch": d.watch, "ignored": d.ignored, "found": found, "last_check": if last > 0 { Some(last) } else { None } }))
}

#[derive(serde::Deserialize)]
pub(super) struct WatchReq {
    /// Ranges as typed ("192.168.1.0/24, 10.0.20.0/24").
    ranges: Option<String>,
    watch: Option<bool>,
}

/// `PUT /api/discover/watch {ranges?, watch?}` (admin).
pub(super) async fn put_discovery_watch(State(engine): State<Arc<Engine>>, Json(req): Json<WatchReq>) -> Response {
    if let Some(r) = req.ranges.as_deref() {
        if let Err(e) = crate::onvif_ptz::parse_subnets(r) {
            return api_error(StatusCode::BAD_REQUEST, &format!("{e:#}"));
        }
    }
    let mut c = engine.config.lock().unwrap();
    let was = c.discovery.clone();
    if let Some(r) = req.ranges.as_deref() {
        c.discovery.ranges = crate::onvif_ptz::split_ranges(r);
    }
    if let Some(w) = req.watch {
        c.discovery.watch = w;
    }
    if c.discovery == was {
        return Json(serde_json::json!({ "saved": false })).into_response();
    }
    if let Err(e) = c.save(&engine.config_path) {
        c.discovery = was;
        return api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("could not save: {e:#}"));
    }
    if c.discovery.watch && (!was.watch || c.discovery.ranges != was.ranges) {
        crate::engine::newcams::request();
    }
    Json(serde_json::json!({ "saved": true })).into_response()
}

#[derive(serde::Deserialize)]
pub(super) struct IgnoreReq {
    ip: String,
    #[serde(default = "yes")]
    ignore: bool,
}

/// `POST /api/discover/ignore {ip, ignore}` (admin): stop (or start again)
/// reporting a found device that is not a camera to add.
pub(super) async fn discovery_ignore(State(engine): State<Arc<Engine>>, Json(req): Json<IgnoreReq>) -> Response {
    let ip = req.ip.trim().to_string();
    if ip.parse::<std::net::IpAddr>().is_err() {
        return api_error(StatusCode::BAD_REQUEST, "not an IP address");
    }
    let mut c = engine.config.lock().unwrap();
    let was = c.discovery.ignored.clone();
    c.discovery.ignored.retain(|x| *x != ip);
    if req.ignore {
        c.discovery.ignored.push(ip);
    }
    if c.discovery.ignored == was {
        return Json(serde_json::json!({ "saved": false })).into_response();
    }
    if let Err(e) = c.save(&engine.config_path) {
        c.discovery.ignored = was;
        return api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("could not save: {e:#}"));
    }
    Json(serde_json::json!({ "saved": true })).into_response()
}

/// Saved Discovery logins: usernames only (passwords never leave the server).
pub(super) async fn get_discovery_logins(State(engine): State<Arc<Engine>>) -> Json<serde_json::Value> {
    let c = engine.config.lock().unwrap();
    Json(serde_json::json!({ "logins": c.discovery_logins.iter().map(|l| serde_json::json!({ "username": l.username, "has_password": !l.password.is_empty() })).collect::<Vec<_>>() }))
}

#[derive(serde::Deserialize)]
pub(super) struct LoginsReq {
    logins: Vec<crate::config::LoginPair>,
}

/// `PUT /api/discover/logins {"logins":[{username,password}]}` (admin). A blank
/// password for a username already saved keeps the saved one.
pub(super) async fn put_discovery_logins(State(engine): State<Arc<Engine>>, Json(req): Json<LoginsReq>) -> Response {
    let mut c = engine.config.lock().unwrap();
    let old = c.discovery_logins.clone();
    let mut out: Vec<crate::config::LoginPair> = Vec::new();
    for l in req.logins.into_iter().take(MAX_AUTO_LOGINS) {
        let username = l.username.trim().to_string();
        if username.is_empty() || out.iter().any(|x| x.username == username) {
            continue;
        }
        let password = if l.password.is_empty() { old.iter().find(|o| o.username == username).map(|o| o.password.clone()).unwrap_or_default() } else { l.password };
        out.push(crate::config::LoginPair { username, password });
    }
    c.discovery_logins = out;
    if let Err(e) = c.save(&engine.config_path) {
        return api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("could not save: {e:#}"));
    }
    Json(serde_json::json!({ "saved": c.discovery_logins.len() })).into_response()
}

/// Cameras lock their login after a few wrong passwords: try at most this many.
const MAX_AUTO_LOGINS: usize = 2;

#[derive(serde::Deserialize)]
pub(super) struct AutoLoginReq {
    xaddr: String,
    /// Logins typed on the page (tried first); blank password = the saved one.
    #[serde(default)]
    logins: Vec<crate::config::LoginPair>,
}

/// Whether an ONVIF error means "wrong username or password".
fn is_auth_error(e: &anyhow::Error) -> bool {
    let t = format!("{e:#}").to_ascii_lowercase();
    t.contains("401") || t.contains("not authorized") || t.contains("notauthorized") || t.contains("unauthorized")
}

/// `POST /api/discover/autologin {xaddr, logins}`: sign in to a found device
/// with each login in turn (at most MAX_AUTO_LOGINS, stopping at the first
/// that works or at any error that is not a wrong login) and read it.
pub(super) async fn discover_autologin(State(engine): State<Arc<Engine>>, Json(req): Json<AutoLoginReq>) -> Response {
    let saved = engine.config.lock().unwrap().discovery_logins.clone();
    let mut tries: Vec<crate::config::LoginPair> = Vec::new();
    for l in req.logins.iter().chain(saved.iter()) {
        let username = l.username.trim().to_string();
        if username.is_empty() || tries.iter().any(|t| t.username == username) {
            continue;
        }
        let password = if l.password.is_empty() { saved.iter().find(|s| s.username == username).map(|s| s.password.clone()).unwrap_or_default() } else { l.password.clone() };
        tries.push(crate::config::LoginPair { username, password });
    }
    tries.truncate(MAX_AUTO_LOGINS);
    if tries.is_empty() {
        return api_error(StatusCode::BAD_REQUEST, "no login to try");
    }
    let xaddr = req.xaddr.clone();
    let (rtsp_tries, rtsp_xaddr, rtsp_saved) = (tries.clone(), req.xaddr.clone(), saved.clone());
    let r = tokio::task::spawn_blocking(move || {
        let mut last = None;
        for (i, l) in tries.iter().enumerate() {
            match crate::onvif_ptz::inspect(&xaddr, &l.username, &l.password) {
                Ok(ins) => {
                    // The picture of this camera may use the saved password now.
                    if saved.iter().any(|s| s.username == l.username && s.password == l.password && !s.password.is_empty()) {
                        if let Some(h) = saved_login_host(&xaddr) {
                            note_saved_login_worked(&h, &l.username);
                        }
                    }
                    return Ok((i, l.username.clone(), ins));
                }
                Err(e) if is_auth_error(&e) => last = Some(e),
                Err(e) => return Err((false, e)),
            }
        }
        Err((true, last.unwrap_or_else(|| anyhow::anyhow!("no login worked"))))
    })
    .await;
    match r {
        Ok(Ok((i, username, ins))) => Json(serde_json::json!({ "ok": true, "login": i, "username": username, "inspection": ins })).into_response(),
        Ok(Err((onvif_auth, e))) => {
            // ONVIF did not take the login. Dahua-style cameras (Dahua, Amcrest, and brands
            // selling their hardware) may keep ONVIF off or on a user of its own while the
            // video stream signs in with the web user: ask for that stream with the same logins.
            let onvif_error = format!("{e:#}");
            let host = saved_login_host(&rtsp_xaddr).unwrap_or_default();
            let mut rtsp_result: Option<crate::dahua_login::RtspTry> = None;
            // Send a password over RTSP only to a device that looks Dahua-style from an
            // unauthenticated probe: other brands would count it as a wrong login.
            let dahua = if host.is_empty() {
                false
            } else {
                let h = host.clone();
                tokio::task::spawn_blocking(move || crate::dahua_login::looks_dahua(&h)).await.unwrap_or(false)
            };
            if dahua {
                for (i, l) in rtsp_tries.iter().enumerate() {
                    let t = crate::dahua_login::try_rtsp(&host, &l.username, &l.password).await;
                    if t == crate::dahua_login::RtspTry::Works {
                        let (u, p) = (l.username.clone(), l.password.clone());
                        let h = host.clone();
                        let (vendor, model) = tokio::task::spawn_blocking(move || crate::dahua_login::identity(&h, &u, &p)).await.unwrap_or_default();
                        if rtsp_saved.iter().any(|sv| sv.username == l.username && sv.password == l.password && !sv.password.is_empty()) {
                            note_saved_login_worked(&host, &l.username);
                        }
                        tracing::info!("find cameras: {host} took the login over RTSP only (ONVIF: {onvif_error})");
                        return Json(serde_json::json!({ "ok": true, "login": i, "username": l.username, "inspection": crate::dahua_login::inspection(&host, &l.username, &vendor, &model) })).into_response();
                    }
                    let stop = t != crate::dahua_login::RtspTry::LoginRefused;
                    rtsp_result = Some(t);
                    // No path or no answer: another login will not change that.
                    if stop {
                        break;
                    }
                }
            }
            let text = crate::dahua_login::failure_text(onvif_auth, &onvif_error, rtsp_result.as_ref());
            (StatusCode::OK, Json(serde_json::json!({ "ok": false, "auth_failed": onvif_auth, "error": text }))).into_response()
        }
        Err(_) => api_error(StatusCode::INTERNAL_SERVER_ERROR, "sign-in check failed"),
    }
}
