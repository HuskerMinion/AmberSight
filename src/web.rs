use axum::{
    extract::{Path as AxPath, Query, Request, State},
    body::Body,
    http::{header, HeaderValue, StatusCode},
    middleware::Next,
    response::{IntoResponse, Json, Response},
    routing::{get, post, put},
    Router,
};
use std::sync::{Arc, Mutex};
use tower_http::services::ServeFile;

use crate::auth::{Perm, Role};
use crate::config::{AlertConfig, CameraConfig, MotionConfig, OdtConfig, StorageConfig};
use crate::engine::Engine;

// Web interface files (index, css, js, help images) live in static_files.rs.
#[path = "static_files.rs"]
mod static_files;

pub fn build_router(engine: Arc<Engine>) -> Router {
    spawn_ptz_checker(engine.clone());
    spawn_demo_audit(engine.clone());
    let api = Router::new()
        .route("/cameras", get(list_cameras).post(add_camera))
        .route("/cameras/:id", put(update_camera).delete(remove_camera))
        .route("/camera-defaults", get(camera_defaults))
        .route("/cameras/:id/enable", post(set_enabled))
        .route("/event-copy/test", post(event_copy_test))
        .route("/cameras/:id/ptz", post(ptz_action))
        .route("/cameras/:id/timesync", post(camera_timesync))
        .route("/timesync/all", post(timesync_all))
        .route("/cameras/:id/reboot", post(camera_reboot))
        .route("/cameras/:id/controls", get(crate::controls::http::get).post(crate::controls::http::post))
        .route("/cameras/:id/siren-sound", get(crate::controls::http::sound_get).post(crate::controls::http::sound_post).put(crate::controls::http::sound_put).layer(axum::extract::DefaultBodyLimit::max(crate::controls::siren_sound::MAX_UPLOAD)))
        .route("/cameras/:id/powercycle", post(camera_powercycle))
        .route("/cameras/:id/watchdog", get(camera_watchdog))
        .route("/cameras/:id/netinfo", get(camera_netinfo))
        .route("/cameras/:id/card-fill", get(camera_card_fill))
        .route("/cameras/:id/report", get(camera_report))
        .route("/cameras/:id/tamper", get(tamper_status))
        .route("/cameras/:id/tamper/reference", post(tamper_set_reference))
        .route("/cameras/:id/tamper/ref/:light", get(tamper_ref_picture))
        .route("/cameras/:id/tamper/incidents/:incident/:which", get(tamper_incident_picture))
        .route("/cameras/:id/unusual", get(unusual_status))
        .route("/cameras/:id/unusual/refresh", post(unusual_refresh))
        .route("/cameras/:id/spots", get(camera_spots))
        .route("/cameras/:id/spots/forget", post(forget_camera_spots))
        .route("/cameras/:id/ptz/presets", get(ptz_presets))
        .route("/cameras/:id/ptz/caps", get(ptz_caps))
        .route("/cameras/:id/onvif", get(onvif_get))
        .route("/cameras/:id/onvif/find", post(onvif_find))
        .route("/cameras/:id/sub-suggest", post(sub_suggest))
        .route("/hwdecode", get(hwdecode_status))
        .route("/cameras/:id/ptz/aim", post(ptz_aim))
        .route("/ui/prefs", get(crate::ui_http::get_prefs).put(crate::ui_http::put_prefs).patch(crate::ui_http::patch_prefs))
        .route("/ui/orders", get(crate::ui_http::get_orders))
        .route("/ui/diag", post(crate::ui_http::diag))
        .route("/ui/orders/:key", put(crate::ui_http::put_order))
        .route("/discover", get(discover_devices))
        .route("/devices", get(local_devices))
        .route("/discover/inspect", post(discover_inspect))
        .route("/discover/autologin", post(discover_autologin))
        .route("/discover/preview", post(discover_preview))
        .route("/ai/model", get(ai_model_status).post(ai_model_get))
        .route("/alerts/system_test", post(system_alert_test))
        .route("/helpers", get(helpers_list))
        .route("/helpers/pair", post(helpers_pair))
        .route("/helpers/:id", put(helpers_rename).delete(helpers_remove))
        .route("/helpers/:id/sources", post(helpers_sources))
        .route("/helpers/:id/thumb", post(helpers_thumb))
        .route("/discover/logins", get(get_discovery_logins).put(put_discovery_logins))
        .route("/discover/watch", get(get_discovery_watch).put(put_discovery_watch))
        .route("/discover/ignore", post(discovery_ignore))
        .route("/cameras/:id/talk", get(camera_talk))
        .route("/shield", post(shield))
        .route("/cameras/:id/pause", post(pause_alerts))
        .route("/cameras/:id/switch", post(switch_camera))
        .route("/noisy", get(noisy_list))
        .route("/noisy/:id/dismiss", post(noisy_dismiss))
        .route("/profiles", get(list_profiles))
        .route("/profile", post(set_profile))
        .route("/clips/record", post(record_clip))
        .route("/status", get(status))
        .route("/stats", get(stats))
        .route("/whoami", get(whoami))
        .route("/login", post(login))
        .route("/login/totp", post(crate::account_http::login_totp))
        .route("/pair", post(pair))
        // Display mode (wall TV, tablet): a display code an admin approves (display.rs).
        .route("/display/start", post(crate::display::start))
        .route("/display/wait", post(crate::display::wait))
        .route("/display/lookup", post(crate::display::lookup))
        .route("/display/approve", post(crate::display::approve))
        .route("/display/renew", post(crate::display::renew))
        .route("/display/sessions", get(crate::display::sessions))
        .route("/display/sessions/:id/sign-out", post(crate::display::sign_out))
        .route("/logout", post(logout))
        .route("/audit", get(audit_log))
        .route("/users", get(crate::users_http::list_users).post(crate::users_http::save_user))
        .route("/users/:name", axum::routing::delete(crate::users_http::delete_user))
        .route("/users/:name/pair", post(crate::users_http::pair_code))
        .route("/users/:name/tokens", get(crate::account_http::user_tokens))
        .route("/users/:name/tokens/:id", axum::routing::delete(crate::account_http::user_token_revoke))
        .route("/users/:name/two-step/off", post(crate::account_http::user_two_step_off))
        .route("/me/password", post(crate::users_http::change_own_password))
        .route("/me/account", get(crate::account_http::me_account))
        .route("/me/sessions/sign-out-others", post(crate::account_http::sessions_sign_out_others))
        .route("/me/sessions/:id/sign-out", post(crate::account_http::session_sign_out))
        .route("/me/two-step/start", post(crate::account_http::two_step_start))
        .route("/me/two-step/confirm", post(crate::account_http::two_step_confirm))
        .route("/me/two-step/cancel", post(crate::account_http::two_step_cancel))
        .route("/me/two-step/off", post(crate::account_http::two_step_off))
        .route("/me/two-step/recovery", post(crate::account_http::two_step_recovery))
        .route("/me/tokens", post(crate::account_http::token_create))
        .route("/me/tokens/:id", axum::routing::delete(crate::account_http::token_revoke))
        .route("/me/snooze", get(crate::snooze::list).post(crate::snooze::set))
        .route("/demo/signin", post(demo_signin))
        .route("/push/key", get(crate::push_http::key))
        .route("/push/subscribe", post(crate::push_http::subscribe))
        .route("/push/unsubscribe", post(crate::push_http::unsubscribe))
        .route("/push/devices", get(crate::push_http::devices))
        .route("/push/test", post(crate::push_http::test))
        .route("/alerts/ws", get(crate::alerts_ws::alerts_ws))
        .route("/restream", get(crate::restream::http::get).put(crate::restream::http::put))
        .route("/homekit", get(crate::homekit::api::get).put(crate::homekit::api::put))
        .route("/homekit/pairing", post(crate::homekit::api::pairing))
        .route("/homekit/reset", post(crate::homekit::api::reset))
        .route("/homekit/unpair", post(crate::homekit::api::unpair))
        .route("/presence", get(crate::presence_http::list).post(crate::presence_http::report))
        .route("/presence/:device_id", axum::routing::delete(crate::presence_http::remove))
        .route("/health", get(health))
        .route("/connections", get(connections))
        .route("/links", get(crate::links::api_list).post(crate::links::api_link))
        .route("/links/code", post(crate::links::api_code))
        .route("/links/probe", post(crate::links::api_probe))
        .route("/links/:id", put(crate::links::api_rename).delete(crate::links::api_remove))
        .route("/links/:id/open", post(crate::links::api_open))
        .route("/links/:id/stats", get(crate::remote::api_link_stats))
        .route("/storage/plan", get(storage_plan))
        .route("/drives", get(drives))
        .route("/storage/privacy", get(storage_privacy))
        .route("/storage/missing", get(missing_status))
        .route("/storage/missing/scan", post(missing_scan))
        .route("/storage/missing/apply", post(missing_apply))
        .route("/tls", get(crate::tls::api_tls))
        .route("/addresses", get(crate::tls::api_addresses))
        .route("/logs", get(logs))
        .route("/events", get(events))
        .route("/timeline/events", get(timeline_events))
        .route("/events/:id", get(event_one).delete(delete_event))
        .route("/events/:id/thumb", get(event_thumb))
        .route("/events/:id/protect", post(protect_event))
        .route("/events/:id/review", post(review_event))
        .route("/events/:id/ai", get(crate::ai_review::event_ai))
        .route("/events/:id/track", get(crate::ai_review::event_track))
        .route("/signals", get(list_signals).post(set_signal))
        .route("/signals/:name", axum::routing::delete(forget_signal))
        .route("/bookmarks", get(crate::bookmarks_http::list).post(crate::bookmarks_http::create).layer(axum::extract::DefaultBodyLimit::max(crate::bookmarks_http::BODY_MAX)))
        .route("/bookmarks/:id", put(crate::bookmarks_http::update).delete(crate::bookmarks_http::remove).layer(axum::extract::DefaultBodyLimit::max(crate::bookmarks_http::BODY_MAX)))
        .route("/events/:id/ai/recheck", post(crate::ai_review::event_ai_recheck))
        .route("/events/:id/ai/:n", get(crate::ai_review::event_ai_frame))
        .route("/ai/reviews", get(crate::ai_review::reviews))
        .route("/seek", get(seek_at))
        .route("/clips", get(list_clips))
        .route("/clips/:id", get(clip_file))
        .route("/export", get(export))
        .route("/recordings", get(recordings))
        .route("/recordings/days", get(recording_days))
        .route("/playback", get(playback))
        .route("/playback/picture", get(playback_picture))
        .route("/still", get(still))
        .route("/preview", get(preview))
        .route("/filmstrip", get(filmstrip))
        .route("/timelapse", get(timelapse_list).post(timelapse_make))
        .route("/timelapse/:slug/:date", get(timelapse_file))
        .route("/faces", get(crate::faces_http::list))
        .route("/faces/status", get(crate::faces_http::status))
        .route("/smart/status", get(smart_status))
        .route("/sound/status", get(sound_status))
        .route("/cameras/:id/sound", get(sound_meter))
        .route("/smart/search", get(smart_search))
        .route("/smart/pic/:id", get(smart_pic))
        .route("/smart/follow", get(crate::rules_http::smart_follow))
        .route("/alert-rules", get(crate::rules_http::list).post(crate::rules_http::save))
        .route("/alert-rules/preview", post(crate::rules_http::preview))
        .route("/alert-rules/:id", axum::routing::delete(crate::rules_http::remove))
        .route("/faces/models", post(crate::faces_http::download_models))
        .route("/faces/import", post(crate::faces_http::import))
        .route("/faces/:id/img", get(crate::faces_http::img))
        .route("/faces/:id/name", post(crate::faces_http::name))
        .route("/faces/:id", axum::routing::delete(crate::faces_http::delete))
        .route("/digest/preview", get(crate::digest_http::preview))
        .route("/digest/send", post(crate::digest_http::send_now))
        .route("/digests", get(crate::digest_http::list))
        .route("/digests/:id", get(crate::digest_http::get))
        .route("/plates", get(crate::lpr_http::list))
        .route("/plates/recent", get(crate::lpr_http::recent))
        .route("/plates/status", get(crate::lpr_http::status))
        .route("/plates/models", post(crate::lpr_http::download_models))
        .route("/plates/known", get(crate::lpr_http::known).post(crate::lpr_http::add_known))
        .route("/plates/known/:id", axum::routing::put(crate::lpr_http::update_known).delete(crate::lpr_http::delete_known))
        .route("/plates/:id/img", get(crate::lpr_http::img))
        .route("/plates/:id", axum::routing::delete(crate::lpr_http::delete))
        .route("/people", get(crate::faces_http::people))
        .route("/people/:id", axum::routing::put(crate::faces_http::update_person).delete(crate::faces_http::delete_person))
        .route("/snapshot/:id", get(snapshot))
        .route("/cameras/:id/wake", post(wake_camera))
        .route("/live/:id", get(live))
        .route("/live/:id/info", get(crate::live_http::live_info))
        .route("/live/:id/stream", get(crate::live_http::live_stream))
        .route("/live/:id/ws", get(crate::live_http::live_ws))
        .route("/live/:id/jpeg", get(crate::live_http::live_jpeg_ws))
        .route("/settings", get(get_settings).post(update_settings))
        .route("/offsite", get(crate::offsite::http::get).put(crate::offsite::http::put))
        .route("/offsite/test", post(crate::offsite::http::test))
        .route("/offsite/run", post(crate::offsite::http::run))
        .route("/update", get(crate::update::http::get))
        .route("/update/check", post(crate::update::http::check))
        .route("/update/install", post(crate::update::http::install))
        .route("/system/restart", post(system_restart))
        .route("/overlay", get(list_overlay_vars))
        .route("/overlay/:name", post(set_overlay_var_http))
        .route("/lang", get(crate::lang::http::get))
        .route("/lang/default", post(crate::lang::http::set_default))
        .route("/lang/install", post(crate::lang::http::install))
        .route("/lang/upload", post(crate::lang::http::upload))
        .layer(axum::middleware::from_fn_with_state(
            engine.clone(),
            auth_mw,
        ));

    Router::new()
        .route("/", get(index_page))
        .route("/ambs.htm", get(index_page))
        .route("/index.html", get(index_page))
        // Display mode (wall TV, tablet): a page of its own, to bookmark.
        .route("/display", get(static_files::display))
        .route("/favicon.ico", get(static_files::favicon))
        // The notification helper (service worker) must sit at the top to cover every page.
        .route("/sw.js", get(static_files::service_worker))
        .route("/static/*path", get(static_files::asset))
        // Language packs (static/js/i18n.js): public, the sign-in page uses them too.
        .merge(crate::lang::public_routes())
        .route("/tls/ca.crt", get(crate::tls::ca_crt))
        .route("/tls/ca.pem", get(crate::tls::ca_pem))
        // Pushed streams (ffmpeg -f flv https://.../push/<key>): the key is the password.
        .route("/push/:key", axum::routing::put(push_stream).post(push_stream))
        // Capture helpers: pairing (one-time code), control socket (token), downloads (code).
        .route("/helper/register", post(helper_register))
        .route("/helper/ws", get(helper_ws))
        .route("/helper/download/:file", get(helper_download))
        // Linked servers (server switcher): code to link, then per-link keys.
        .route("/link/accept", post(crate::links::accept))
        .route("/link/ping", get(crate::links::ping))
        .route("/link/unlink", post(crate::links::unlink))
        .route("/link/signin", post(crate::links::signin))
        // Cameras shared with a linked server (live view only).
        .route("/link/cameras", get(crate::remote::share_cameras))
        .route("/link/live/:id/info", get(crate::remote::share_live_info))
        .route("/link/live/:id/ws", get(crate::remote::share_live_ws))
        .route("/link/live/:id/jpeg", get(crate::remote::share_live_jpeg))
        .route("/link/snapshot/:id", get(crate::remote::share_snapshot))
        .route("/link/stats", get(crate::remote::share_stats))
        .nest("/api", api)
        .layer(axum::middleware::map_response(security_headers))
        .layer(axum::middleware::from_fn_with_state(engine.clone(), real_client))
        .with_state(engine)
}

/// Behind a trusted reverse proxy ([server] trusted_proxies), every request
/// arrives from the proxy: put the visitor's own address (the last entry of
/// X-Forwarded-For, the one the proxy added) in its place, so everything that
/// reads the caller's address sees the visitor.
async fn real_client(State(engine): State<Arc<Engine>>, mut req: Request, next: Next) -> Response {
    if let Some(peer) = req.extensions().get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0) {
        let trusted = { engine.config.lock().unwrap().server.trusted_proxies.clone() };
        if let Some(ip) = forwarded_client(peer.ip(), &trusted, req.headers()) {
            req.extensions_mut().insert(axum::extract::ConnectInfo(std::net::SocketAddr::new(ip, peer.port())));
            // The proxy took the visitor's HTTPS: cookies then get the Secure flag.
            if forwarded_https(req.headers()) {
                req.extensions_mut().insert(crate::tls::Secure);
            }
        }
    }
    next.run(req).await
}

/// The visitor's address when `peer` is a trusted proxy that named one.
fn forwarded_client(peer: std::net::IpAddr, trusted: &[String], headers: &axum::http::HeaderMap) -> Option<std::net::IpAddr> {
    if trusted.is_empty() || !trusted.iter().any(|t| ip_in(peer, t)) {
        return None;
    }
    let last = headers.get_all("x-forwarded-for").iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(',')).last()?;
    Some(parse_forwarded_ip(last.trim())?.to_canonical())
}

/// An address as proxies write it: plain, or with a port ("1.2.3.4:5678",
/// "[2001:db8::1]:443") or brackets ("[2001:db8::1]").
fn parse_forwarded_ip(s: &str) -> Option<std::net::IpAddr> {
    if let Ok(ip) = s.parse() {
        return Some(ip);
    }
    if let Some(rest) = s.strip_prefix('[') {
        return rest.split(']').next()?.parse().ok();
    }
    // a.b.c.d:port (an IPv6 address without brackets has several colons and parsed above)
    let (host, port) = s.rsplit_once(':')?;
    port.parse::<u16>().ok()?;
    host.parse::<std::net::Ipv4Addr>().ok().map(std::net::IpAddr::V4)
}

/// The trusted proxy says the visitor came over HTTPS (last X-Forwarded-Proto).
fn forwarded_https(headers: &axum::http::HeaderMap) -> bool {
    headers.get_all("x-forwarded-proto").iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(',')).last().is_some_and(|p| p.trim().eq_ignore_ascii_case("https"))
}

/// Problems with [server] trusted_proxies worth saying at start: an entry
/// that is not an address or range (it never matches), or a range so wide it
/// would let ordinary visitors claim any address.
pub fn trusted_proxy_warnings(list: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for spec in list {
        let s = spec.trim();
        let (addr, bits) = match s.split_once('/') {
            Some((a, b)) => (a, Some(b)),
            None => (s, None),
        };
        let Ok(ip) = addr.parse::<std::net::IpAddr>() else {
            out.push(format!("trusted_proxies: \"{s}\" is not an address or range; it is ignored"));
            continue;
        };
        let wide = match (ip.to_canonical(), bits.map(|b| b.parse::<u32>())) {
            (_, Some(Err(_))) => {
                out.push(format!("trusted_proxies: \"{s}\" has a bad range size; it is read as the single address {addr}"));
                continue;
            }
            (std::net::IpAddr::V4(_), Some(Ok(n))) => n < 16,
            (std::net::IpAddr::V6(_), Some(Ok(n))) => n < 48,
            _ => false,
        };
        if wide {
            out.push(format!("trusted_proxies: \"{s}\" is a very wide range: anyone in it can claim any address (sign-in limits, logs, alerts); list only your proxy's own address"));
        }
    }
    out
}

/// `ip` is the address `spec` names, or inside its range ("a.b.c.d/n").
fn ip_in(ip: std::net::IpAddr, spec: &str) -> bool {
    let (addr, bits) = match spec.trim().split_once('/') {
        Some((a, b)) => (a, b.parse::<u32>().ok()),
        None => (spec.trim(), None),
    };
    let Ok(net) = addr.parse::<std::net::IpAddr>() else { return false };
    match (ip.to_canonical(), net.to_canonical()) {
        (std::net::IpAddr::V4(a), std::net::IpAddr::V4(n)) => {
            let b = bits.unwrap_or(32).min(32);
            let mask = if b == 0 { 0 } else { u32::MAX << (32 - b) };
            u32::from(a) & mask == u32::from(n) & mask
        }
        (std::net::IpAddr::V6(a), std::net::IpAddr::V6(n)) => {
            let b = bits.unwrap_or(128).min(128);
            let mask = if b == 0 { 0 } else { u128::MAX << (128 - b) };
            u128::from(a) & mask == u128::from(n) & mask
        }
        _ => false,
    }
}

/// `PUT|POST /push/<key>`: an FLV stream sent to a push:// camera, held open
/// for as long as the sender keeps sending.
async fn push_stream(State(engine): State<Arc<Engine>>, AxPath(key): AxPath<String>, req: Request) -> Response {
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
async fn ai_model_status(State(engine): State<Arc<Engine>>) -> Json<serde_json::Value> {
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
struct AiModelReq {
    model: String,
}

/// `POST /api/ai/model {"model": "tiny"|"s"|"l"}` (admin): download (if needed),
/// load and switch AI on. Progress via GET.
async fn ai_model_get(State(engine): State<Arc<Engine>>, Json(r): Json<AiModelReq>) -> Response {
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
async fn system_alert_test(State(engine): State<Arc<Engine>>) -> Response {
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
async fn helpers_pair(req: Request) -> Response {
    let origin = req.headers().get(header::HOST).and_then(|h| h.to_str().ok()).map(|h| format!("https://{h}")).unwrap_or_default();
    let code = crate::helpers::new_pair_code();
    Json(serde_json::json!({ "code": code, "expires_in": crate::helpers::PAIR_SECS, "server": origin })).into_response()
}

async fn helpers_list(State(engine): State<Arc<Engine>>) -> Json<serde_json::Value> {
    Json(crate::helpers::list(&engine))
}

#[derive(serde::Deserialize)]
struct RenameReq {
    name: String,
}

async fn helpers_rename(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<String>, Json(r): Json<RenameReq>) -> Response {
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

async fn helpers_remove(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<String>) -> Response {
    match crate::helpers::remove(&engine, &id) {
        Ok(true) => Json(serde_json::json!({ "removed": id })).into_response(),
        Ok(false) => api_error(StatusCode::NOT_FOUND, "no such computer"),
        Err(e) => api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("could not save: {e:#}")),
    }
}

/// `POST /api/helpers/:id/sources`: the screens and windows that computer offers.
async fn helpers_sources(AxPath(id): AxPath<String>) -> Response {
    match crate::helpers::request(&id, serde_json::json!({ "type": "list" }), std::time::Duration::from_secs(10)).await {
        Ok(v) => Json(serde_json::json!({ "monitors": v["monitors"], "windows": v["windows"] })).into_response(),
        Err(e) => api_error(StatusCode::BAD_GATEWAY, format!("{e:#}")),
    }
}

#[derive(serde::Deserialize)]
struct ThumbReq {
    source: serde_json::Value,
    #[serde(default)]
    width: Option<u32>,
}

/// `POST /api/helpers/:id/thumb {source, width}` -> a small JPEG of that source.
async fn helpers_thumb(AxPath(id): AxPath<String>, Json(r): Json<ThumbReq>) -> Response {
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
async fn helper_register(State(engine): State<Arc<Engine>>, req: Request) -> Response {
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
async fn helper_ws(State(engine): State<Arc<Engine>>, ws: axum::extract::WebSocketUpgrade, req_headers: axum::http::HeaderMap, axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>) -> Response {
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
struct HelperCodeQ {
    #[serde(default)]
    code: String,
}

/// `GET /helper/download/:file?code=` - the helper program (this server's own
/// executable) or ffmpeg, while a pairing code is valid.
async fn helper_download(AxPath(file): AxPath<String>, Query(q): Query<HelperCodeQ>, req: Request) -> Response {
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

fn accounts(engine: &Engine) -> Vec<(String, String, bool)> {
    crate::auth::accounts(&engine.config.lock().unwrap())
}

pub(crate) fn client_ip(req: &Request) -> std::net::IpAddr {
    req.extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|c| c.0.ip())
        .unwrap_or(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED))
}

/// A caller the server knows.
struct Authed {
    id: crate::auth::Identity,
    /// Came with a device token: it cannot do everything (see `token_may_not`).
    by_token: bool,
    /// The account's generation, when it was read along with the check.
    generation: Option<u64>,
    /// It came with a password in HTTP Basic (not a session, not a token).
    basic: bool,
}

/// Why a request names nobody.
#[derive(PartialEq)]
enum NotAuthed {
    /// It offered nothing.
    Nothing,
    /// It offered a password or token that is wrong.
    Wrong,
    /// The right password, for an account that needs a code with it.
    TwoStep,
    /// A password that was not looked at.
    NotChecked(crate::auth::NotChecked),
}

/// Who is calling: session cookie first, then the Authorization header (a
/// device token, or a password in HTTP Basic: checked in line, see auth.rs).
async fn identify(accounts: &[(String, String, bool)], h: &axum::http::HeaderMap, ip: std::net::IpAddr) -> Result<Authed, NotAuthed> {
    if let Some((_, id)) = crate::auth::session_from_headers(h, accounts) {
        return Ok(Authed { id, by_token: false, generation: None, basic: false });
    }
    let Some(header) = h.get(header::AUTHORIZATION) else { return Err(NotAuthed::Nothing) };
    let Ok(header) = header.to_str() else { return Err(NotAuthed::Nothing) };
    match crate::auth::check_authorization_queued(header, accounts, ip).await {
        Ok(crate::auth::Cred::Password(id, generation)) => Ok(Authed { id, by_token: false, generation: Some(generation), basic: true }),
        Ok(crate::auth::Cred::Token(id, generation)) => Ok(Authed { id, by_token: true, generation: Some(generation), basic: false }),
        Ok(crate::auth::Cred::TwoStepNeeded) => Err(NotAuthed::TwoStep),
        Ok(crate::auth::Cred::Wrong) => Err(NotAuthed::Wrong),
        Err(why) => Err(NotAuthed::NotChecked(why)),
    }
}

/// The answer when a password was not checked: it does not count as a wrong one.
fn not_checked(why: crate::auth::NotChecked) -> Response {
    match why {
        crate::auth::NotChecked::Busy => (StatusCode::SERVICE_UNAVAILABLE, crate::auth::PASSWORD_BUSY).into_response(),
        crate::auth::NotChecked::Locked => (StatusCode::TOO_MANY_REQUESTS, "too many failed sign-ins; try again in a few minutes").into_response(),
    }
}

/// A request's `Authorization` header holds a live device token: no lockout
/// for it (it is no guess; 256 random bits cannot be guessed either way).
fn has_valid_token(accounts: &[(String, String, bool)], req: &Request) -> bool {
    req.headers().get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).is_some_and(|h| crate::auth::token_identity(h, accounts).is_some())
}

/// A request carries a live device token as `Authorization: Bearer`. A browser
/// never adds that header on its own (unlike a cookie, or a Basic sign-in it
/// remembers, even one whose password is a token), so a page on another web
/// site cannot make someone's browser send it: such a request is no
/// cross-site forgery, and an app on another origin that is not held to the
/// browser's cross-origin rules (a TV's packaged web app) may write with its
/// token. Never together with a session cookie: the cookie would decide who
/// is calling (see `identify`), with that account's rights, not the token's.
fn has_bearer_token(accounts: &[(String, String, bool)], req: &Request) -> bool {
    if crate::auth::session_from_headers(req.headers(), accounts).is_some() {
        return false;
    }
    req.headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .filter(|h| h.starts_with("Bearer ") || h.starts_with("bearer "))
        .is_some_and(|h| crate::auth::token_identity(h, accounts).is_some())
}

/// What device tokens may do: nothing but this. A new route is refused until
/// it is added here on purpose, and a test fails until it is classified.
/// (route, method, needs control rights: a token made with the "admin" scope.)
/// Whoever holds a copy of a token must not be able to run programs through
/// the settings, send stored passwords somewhere else, or make it permanent.
const TOKEN_ROUTES: &[(&str, &str, bool)] = &[
    // Watching.
    ("/cameras", "GET", false),
    ("/status", "GET", false),
    ("/live/:id", "GET", false),
    ("/live/:id/info", "GET", false),
    ("/live/:id/stream", "GET", false),
    ("/live/:id/ws", "GET", false),
    ("/live/:id/jpeg", "GET", false),
    ("/snapshot/:id", "GET", false),
    ("/events", "GET", false),
    ("/events/:id", "GET", false),
    ("/events/:id/thumb", "GET", false),
    ("/timeline/events", "GET", false),
    ("/bookmarks", "GET", false),
    ("/clips", "GET", false),
    ("/clips/:id", "GET", false),
    ("/recordings", "GET", false),
    ("/recordings/days", "GET", false),
    ("/playback", "GET", false),
    ("/playback/picture", "GET", false),
    ("/seek", "GET", false),
    ("/still", "GET", false),
    ("/preview", "GET", false),
    ("/filmstrip", "GET", false),
    ("/smart/search", "GET", false),
    ("/smart/pic/:id", "GET", false),
    ("/cameras/:id/wake", "POST", false),
    ("/signals", "POST", false),
    // Muting this account's own notifications of a camera for a while.
    ("/me/snooze", "GET", false),
    ("/me/snooze", "POST", false),
    // Day-to-day control.
    ("/shield", "POST", true),
    ("/profiles", "GET", true),
    ("/profile", "POST", true),
    ("/overlay", "GET", false),
    ("/overlay/:name", "POST", true),
    ("/cameras/:id/ptz", "POST", true),
    ("/cameras/:id/ptz/aim", "POST", true),
    ("/cameras/:id/ptz/presets", "GET", true),
    ("/cameras/:id/ptz/caps", "GET", true),
    // Camera controls: the lights (the siren and settings need a password sign-in: controls/http.rs).
    ("/cameras/:id/controls", "GET", false),
    ("/cameras/:id/controls", "POST", true),
    ("/cameras/:id/pause", "POST", true),
    ("/clips/record", "POST", true),
    ("/events/:id/review", "POST", true),
    ("/events/:id/protect", "POST", true),
    // Deleting one event: a token made with control rights, of an admin, or of an
    // operator whose account has the delete_events right now (their cameras only).
    ("/events/:id", "DELETE", true),
];

fn route_matches(route: &str, path: &str) -> bool {
    let (mut r, mut p) = (route.split('/'), path.split('/'));
    loop {
        match (r.next(), p.next()) {
            (None, None) => return true,
            (Some(a), Some(b)) => {
                if !(a == b || (a.starts_with(':') && !b.is_empty())) {
                    return false;
                }
            }
            _ => return false,
        }
    }
}

/// Whether a device token may make this request. `control`: it has control
/// rights (its scope, and an account that is still an admin). Default: no.
fn token_may(path: &str, method: &axum::http::Method, control: bool) -> bool {
    let m = if method == axum::http::Method::HEAD { "GET" } else { method.as_str() };
    TOKEN_ROUTES.iter().any(|(route, want, needs_control)| *want == m && (control || !needs_control) && route_matches(route, path))
}

/// The signed-in user's name and the account's generation at that moment,
/// attached to every API request.
#[derive(Clone)]
pub struct Caller(pub String, pub u64);

/// Whose video this is, to end it when the account changes: (engine, user,
/// the account's generation when the request was let in). None: a linked
/// server, which has its own check.
pub type Who = Option<(Arc<Engine>, String, u64)>;

/// The request came with a device token, of this name.
#[derive(Clone)]
pub struct TokenUsed(pub String);

/// The sign-in that let this request in: the session that matched (hashed),
/// the device token, or the account's password. Per-sign-in limits key on it.
#[derive(Clone)]
pub struct SignIn(pub String);

/// How a change came in, for the log of arming and profiles.
fn source_of(token: &Option<axum::Extension<TokenUsed>>) -> String {
    match token {
        Some(t) => format!("device token \"{}\"", t.0 .0),
        None => "web page or API".to_string(),
    }
}

/// The longest a device token may hold a profile or pause notifications: never until changed by hand.
const TOKEN_HOLD_MINUTES: u32 = 24 * 60;
/// The longest manual clip.
const MAX_RECORD_SECONDS: i64 = 3600;
/// What a device token does in a row within this long is told in one message at
/// its end: all of it, also after the owner has undone the first.
const TOKEN_NOTE_WINDOW: std::time::Duration = std::time::Duration::from_secs(60);

fn record_seconds(asked: i64) -> i64 {
    asked.clamp(5, MAX_RECORD_SECONDS)
}

/// Minutes of a pause asked for with a token: never until resumed.
fn token_pause(asked: Option<u32>) -> Option<u32> {
    Some(asked.unwrap_or(TOKEN_HOLD_MINUTES).min(TOKEN_HOLD_MINUTES))
}

/// Whether the caller has admin rights (open-LAN mode: everyone).
#[derive(Clone, Copy)]
pub struct IsAdmin(pub bool);

/// Which cameras the caller may see (None = all), attached to every API
/// request by the auth middleware.
#[derive(Clone, Default)]
pub struct Access(pub Option<std::collections::HashSet<String>>);

impl Access {
    pub fn can_slug(&self, slug: &str) -> bool {
        self.0.as_ref().is_none_or(|s| s.contains(slug))
    }
    pub fn can_name(&self, name: &str) -> bool {
        self.can_slug(&crate::config::slug(name))
    }
    pub fn limited(&self) -> bool {
        self.0.is_some()
    }
}

/// Every value of `key` in the query, decoded exactly as the handlers'
/// `Query<..>` decodes it (keys too: `%63amera` is `camera`).
fn query_values(req: &Request, key: &str) -> Vec<String> {
    let Some(q) = req.uri().query() else { return Vec::new() };
    url::form_urlencoded::parse(q.as_bytes()).filter(|(k, _)| k == key).map(|(_, v)| v.into_owned()).collect()
}

/// Single-camera requests for a camera the caller may not see: answer as if
/// it does not exist.
/// The camera part of an event / clip id: "<camera slug>-<start>", or for
/// package events "<camera slug>-<time>-pkg" / "-pkgoff".
fn event_camera_slug(id: &str) -> Option<&str> {
    let (rest, tail) = id.rsplit_once('-')?;
    let base = if tail.is_empty() || tail.chars().all(|c| c.is_ascii_digit()) { id } else { rest };
    base.rsplit_once('-').map(|(slug, _)| slug)
}

fn camera_allowed(engine: &Engine, access: &Access, req: &Request) -> bool {
    if !access.limited() {
        return true;
    }
    // Decoded as the handlers will see them (else "%2D" would hide a "-").
    let decoded: Vec<String> = req.uri().path().trim_start_matches('/').split('/').map(|p| percent_encoding::percent_decode_str(p).decode_utf8_lossy().into_owned()).collect();
    let parts: Vec<&str> = decoded.iter().map(String::as_str).collect();
    let by_id = |id: &str| -> bool {
        id.parse::<usize>()
            .ok()
            .and_then(|i| engine.camera(i))
            .is_some_and(|h| access.can_name(&h.cfg.read().unwrap().name))
    };
    let by_event = |id: &str| -> bool { event_camera_slug(id).is_some_and(|slug| access.can_slug(slug)) };
    match parts.as_slice() {
        ["snapshot", id] | ["live", id] | ["live", id, ..] | ["cameras", id, ..] => by_id(id),
        ["events", id, ..] => by_event(id),
        ["clips", id] if *id != "record" => by_event(id),
        ["timelapse", slug, ..] => access.can_slug(slug),
        // Every camera named in the query must be one the caller may see.
        // (An empty or missing camera means "all"; the handlers then filter
        // or refuse for limited users.)
        _ => query_values(req, "camera").iter().filter(|c| !c.is_empty()).all(|c| access.can_name(c)),
    }
}

/// The web app, except for a display session (wall TV, tablet): it only
/// watches, so it goes to display mode instead of half a web app.
async fn index_page(State(engine): State<Arc<Engine>>, headers: axum::http::HeaderMap) -> Response {
    let acc = accounts(&engine);
    if crate::auth::session_from_headers(&headers, &acc).is_some_and(|(t, _)| crate::auth::session_is_display(t)) {
        return Response::builder().status(StatusCode::FOUND).header(header::LOCATION, "/display").header(header::CACHE_CONTROL, "no-store").body(Body::empty()).unwrap();
    }
    let mut r = static_files::index(headers).await;
    // (A browser must ask again: the same address answers a display differently.)
    r.headers_mut().insert(header::VARY, HeaderValue::from_static("accept-encoding, cookie"));
    r
}

/// Headers on every answer: no type sniffing, no framing by other sites, no
/// page addresses leaking to other sites.
async fn security_headers(mut r: Response) -> Response {
    let h = r.headers_mut();
    h.entry(header::X_CONTENT_TYPE_OPTIONS).or_insert(HeaderValue::from_static("nosniff"));
    h.entry(header::X_FRAME_OPTIONS).or_insert(HeaderValue::from_static("SAMEORIGIN"));
    h.entry(header::REFERRER_POLICY).or_insert(HeaderValue::from_static("same-origin"));
    // Which web interface this server has (see static_files::ui_build).
    if let Ok(v) = HeaderValue::from_str(static_files::ui_build()) {
        h.insert("x-ambersight-ui", v);
    }
    // Only this server's own scripts run in its pages (a name or label that
    // somehow carried script would do nothing). Video comes in as blob:
    // addresses (live view, playback), pictures as blob: or data:.
    h.entry(header::CONTENT_SECURITY_POLICY).or_insert(HeaderValue::from_static(
        "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; media-src 'self' blob:; \
         connect-src 'self'; worker-src 'self' blob:; frame-ancestors 'self'; object-src 'none'; base-uri 'self'; form-action 'self'",
    ));
    r
}

/// The host the browser addressed: the Host header (HTTP/1.1) or the
/// request's authority (HTTP/2 sends `:authority` instead of Host).
fn request_host(req: &Request) -> Option<String> {
    req.headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .or_else(|| req.uri().authority().map(|a| a.as_str().to_string()))
}

/// No Origin header (not a browser, or a same-origin GET), or one whose
/// host:port matches the host the request was sent to.
fn same_origin(h: &axum::http::HeaderMap, host: Option<&str>) -> bool {
    let Some(origin) = h.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else { return true };
    let Some(host) = host else { return false };
    let o = origin.split_once("://").map(|(_, r)| r).unwrap_or(origin).trim_end_matches('/');
    o.eq_ignore_ascii_case(host)
}

/// The Host header names this server: an IP address, localhost, this
/// computer's name, or one of the configured certificate names.
fn host_is_ours(engine: &Engine, host: Option<&str>) -> bool {
    let Some(host) = host else { return true };
    let name = match host.rsplit_once(':') {
        Some((n, p)) if p.chars().all(|c| c.is_ascii_digit()) && !n.ends_with(':') => n,
        _ => host,
    };
    let name = name.trim_matches(|c| c == '[' || c == ']').trim_end_matches('.').to_ascii_lowercase();
    if name.parse::<std::net::IpAddr>().is_ok() || name == "localhost" {
        return true;
    }
    static HOST: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let me = HOST.get_or_init(|| crate::capture::proto::machine_name().to_ascii_lowercase());
    if name == *me || name == format!("{me}.local") {
        return true;
    }
    engine.config.lock().unwrap().server.tls_names.iter().any(|n| n.eq_ignore_ascii_case(&name))
}

/// Changes a signed-in viewer (not admin) may make: their own password and
/// settings, their own devices' notifications and presence, waking a camera
/// they can see; other changes need admin.
fn viewer_may_write(path: &str, method: &axum::http::Method) -> bool {
    use axum::http::Method;
    path == "/me/password"
        // Their own two-step codes and device tokens.
        || matches!(path, "/me/two-step/start" | "/me/two-step/confirm" | "/me/two-step/cancel" | "/me/two-step/off" | "/me/two-step/recovery" | "/me/tokens")
        || (path.starts_with("/me/tokens/") && method == Method::DELETE)
        // Their own signed-in devices.
        || (method == Method::POST && (path == "/me/sessions/sign-out-others" || (path.starts_with("/me/sessions/") && path.ends_with("/sign-out"))))
        || path == "/ui/prefs"
        // Snoozing their own notifications of a camera they can see.
        || path == "/me/snooze"
        // Page timings and the sound tripwire from their own devices.
        || path == "/ui/diag"
        // A display keeping its own session (display.rs; other sessions: nothing happens).
        || path == "/display/renew"
        // Notifications on their own devices.
        || matches!(path, "/push/subscribe" | "/push/unsubscribe" | "/push/test")
        // Their own phones at home or away (and removing them).
        || (path == "/presence" && method == Method::POST)
        || (path.starts_with("/presence/") && path.len() > "/presence/".len() && method == Method::DELETE)
        // (So a home-automation account need not be an admin.)
        || (path == "/signals" && method == Method::POST)
        || (path.starts_with("/cameras/") && path.ends_with("/wake"))
        || matches!(path.trim_start_matches('/').split('/').collect::<Vec<_>>().as_slice(), ["links", id, "open"] if !id.is_empty())
}

/// The changes an operator may make, and the right each needs: nothing but
/// these (beyond what any viewer may do). `gate` keeps arming and profiles
/// (all cameras) from operators limited to some; the handlers check more: the
/// camera (limited accounts), what a camera edit touches
/// (`operator_update_camera`), no saving or deleting presets.
fn operator_route(path: &str, method: &axum::http::Method) -> Option<Perm> {
    let parts: Vec<&str> = path.strip_prefix('/')?.split('/').collect();
    let cam = |id: &str| id.parse::<usize>().is_ok();
    match (method.as_str(), parts.as_slice()) {
        ("POST", ["cameras", id, "ptz"] | ["cameras", id, "ptz", "aim"]) if cam(id) => Some(Perm::Ptz),
        // Lights or siren; the handler checks which (controls/http.rs).
        ("POST", ["cameras", id, "controls"]) if cam(id) => Some(Perm::Controls),
        // Restarting one camera (limited accounts: one they may see, camera_allowed).
        ("POST", ["cameras", id, "reboot"]) if cam(id) => Some(Perm::Reboot),
        ("POST", ["clips", "record"]) => Some(Perm::TalkClip),
        ("POST", ["shield"] | ["profile"]) => Some(Perm::Arm),
        ("POST", ["cameras", id, "pause"]) if cam(id) => Some(Perm::Arm),
        // Switching one camera off or on (limited accounts: one they may see, camera_allowed).
        ("POST", ["cameras", id, "switch"]) if cam(id) => Some(Perm::SwitchCameras),
        ("POST", ["events", id, "protect" | "review"]) if !id.is_empty() => Some(Perm::Events),
        // Deleting one event (the handler: only of a camera the caller may see).
        ("DELETE", ["events", id]) if !id.is_empty() => Some(Perm::DeleteEvents),
        // Timeline bookmarks (the handlers: their own only, unless admin).
        ("POST", ["bookmarks"]) => Some(Perm::Events),
        ("PUT" | "DELETE", ["bookmarks", id]) if !id.is_empty() => Some(Perm::Events),
        ("PUT", ["cameras", id]) if cam(id) => Some(Perm::CameraDetection),
        _ => None,
    }
}

/// Whether the sign-in layer lets this caller's request through (handlers
/// may refuse more). Default: admins only.
fn gate(path: &str, method: &axum::http::Method, role: &Role, limited: bool) -> Result<(), &'static str> {
    if role.is_admin() {
        return Ok(());
    }
    let is_write = method != axum::http::Method::GET && method != axum::http::Method::HEAD;
    if is_write && !viewer_may_write(path, method) {
        match operator_route(path, method) {
            // Arming and profiles change every camera.
            Some(Perm::Arm) if limited && matches!(path, "/shield" | "/profile") => {
                return Err("an account limited to some cameras cannot arm, disarm or switch profiles: those change every camera");
            }
            Some(p) if role.may(p) => {}
            Some(_) if role.is_operator() => return Err("this account may not do that: an admin can allow it in Settings, Users"),
            _ => return Err("admin access required for changes"),
        }
    }
    if admin_only_path(path) {
        return Err("admin access required");
    }
    Ok(())
}

/// API paths only admins may read too (settings, logs, health, accounts,
/// network scans, restarting the server ...).
fn admin_only_path(path: &str) -> bool {
    matches!(path, "/settings" | "/logs" | "/health" | "/hwdecode" | "/users" | "/addresses" | "/discover" | "/devices" | "/discover/logins" | "/discover/watch" | "/discover/ignore" | "/helpers" | "/connections" | "/storage/plan" | "/storage/privacy" | "/drives" | "/ai/reviews" | "/sound/status" | "/restream" | "/plates/status" | "/plates/known")
        || path.starts_with("/users/")
        || path == "/homekit"
        || path.starts_with("/homekit/")
        || path.starts_with("/storage/missing")
        || path.starts_with("/alert-rules")
        || path.starts_with("/faces")
        || path.starts_with("/people")
        || path.starts_with("/offsite")
        || path.starts_with("/event-copy")
        || path.starts_with("/digest/")
        || path == "/noisy"
        || path.starts_with("/display/sessions")
        || path.starts_with("/update")
        || path.starts_with("/system")
        // A camera's tamper, unusual-activity and ONVIF settings windows (the
        // pictures are open to anyone who may see the camera).
        || matches!(path.trim_start_matches('/').split('/').collect::<Vec<_>>().as_slice(), ["cameras", _, "tamper" | "unusual" | "onvif" | "spots" | "report" | "siren-sound"])
}

/// The answer to a password (or code, or token) for the demo account.
const DEMO_SIGN_IN_ONLY: &str = "this is the demo account: it is signed in to with demo sign-in only";

/// The answer to the demo account for what it may not do.
pub const DEMO_REFUSED: &str = "this is a demo account: it can watch, but not change anything that would stay or reach other visitors";

/// What the demo account (`[server] demo_user`) may not do, though it is a
/// viewer: anything about the account (password, two-step, device tokens, its
/// sessions, which would show other visitors), notifications and presence,
/// signals, switching to a linked server, exports, and changes that every
/// visitor would share (layout, snoozes).
/// Also waking battery cameras (it costs them battery) and downloads fitted to
/// the device (`/playback?download=1&caps=`: the server converts only two at a
/// time). `query`: the request's query string.
fn demo_refused(path: &str, method: &axum::http::Method, query: Option<&str>) -> bool {
    let write = method != axum::http::Method::GET && method != axum::http::Method::HEAD;
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let q = |k: &str| query.map(|q| url::form_urlencoded::parse(q.as_bytes()).filter(|(n, _)| n == k).map(|(_, v)| v.into_owned()).collect::<Vec<_>>()).unwrap_or_default();
    let fitted_download = path == "/playback" && q("download").iter().any(|v| v == "1" || v == "true") && q("caps").iter().any(|c| !c.is_empty());
    (path.starts_with("/me/") && (write || path != "/me/snooze"))
        || matches!(path, "/push/subscribe" | "/push/test" | "/export" | "/alerts/ws")
        || (write && (path == "/presence" || path.starts_with("/presence/") || path == "/signals" || path == "/ui/prefs" || path.starts_with("/ui/orders/")))
        || matches!(parts.as_slice(), ["links", _, "open"] | ["cameras", _, "wake"])
        || fitted_download
}

/// The demo account now (`[server] demo_user`, if it may be one). When it is
/// not the one seen last (the settings, the account or the file changed), the
/// sessions of the old and the new account end (`auth::demo_changed`).
/// The first time (at startup) and at every change, the demo account's push
/// subscriptions and presence phones are removed too (`purge_demo_devices`).
fn demo_now(engine: &Arc<Engine>) -> Option<String> {
    let d = engine.config.lock().unwrap().demo_account();
    crate::transcode::set_unconverted(d.as_deref());
    let mut seen = engine.demo_seen.lock().unwrap();
    match seen.as_ref() {
        Some(before) if *before == d => {}
        Some(before) => {
            let before = before.clone();
            *seen = Some(d.clone());
            drop(seen);
            if before.is_some() || d.is_some() {
                crate::auth::demo_changed(before.as_deref(), d.as_deref());
                purge_demo_devices(engine, d.as_deref());
            }
        }
        None => {
            *seen = Some(d.clone());
            drop(seen);
            purge_demo_devices(engine, d.as_deref());
        }
    }
    d
}

/// The demo account keeps no push subscriptions and no presence phones (it
/// may have had them as an ordinary account, or from an older version): they
/// are removed, and who is home is worked out again without them.
fn purge_demo_devices(engine: &Arc<Engine>, demo: Option<&str>) {
    let Some(user) = demo else { return };
    let _ = engine.db.push_delete_user(user);
    let _ = engine.db.snooze_delete_user(user);
    if engine.db.presence_delete_user(user).unwrap_or(0) > 0 {
        // (On a thread of its own: no lock may be held for it.)
        let e = engine.clone();
        std::thread::spawn(move || e.presence_evaluate(None));
    }
}

/// Write the demo sign-ins not yet in the audit log (see `auth::demo_audit_line`).
pub fn flush_demo_audit(engine: &Engine) {
    if let Some(line) = crate::auth::demo_audit_line() {
        let user = engine.config.lock().unwrap().demo_account().unwrap_or_default();
        let _ = engine.db.insert_audit(&user, "", &line, "", 200);
    }
}

/// Writes the demo sign-in line once a minute.
fn spawn_demo_audit(engine: Arc<Engine>) {
    let _ = std::thread::Builder::new().name("demo-audit".into()).spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_secs(60));
        flush_demo_audit(&engine);
    });
}

async fn auth_mw(State(engine): State<Arc<Engine>>, mut req: Request, next: Next) -> Response {
    let path = req.uri().path().to_string();
    // (Before any session is looked at: one of an account that stopped being the
    // demo account is gone by then.)
    demo_now(&engine);
    // Sign-in endpoints answer for themselves (but not to other web sites'
    // pages: no signing someone in as another account, no guessing
    // passwords from another site).
    if matches!(path.as_str(), "/login" | "/login/totp" | "/logout" | "/whoami" | "/pair" | "/demo/signin" | "/display/start" | "/display/wait") {
        if req.method() != axum::http::Method::GET && !same_origin(req.headers(), request_host(&req).as_deref()) {
            return (StatusCode::FORBIDDEN, "request from another web site refused").into_response();
        }
        return next.run(req).await;
    }
    let acc = accounts(&engine);
    let ip = client_ip(&req);
    let method = req.method().to_string();
    let is_write = method != "GET" && method != "HEAD";
    // Another web site's page (in a browser on the network) must not be able
    // to change settings or open live video here.
    let upgrade = req.headers().get(header::UPGRADE).is_some() || req.method() == axum::http::Method::CONNECT;
    // (A Bearer device token is no forgery: see has_bearer_token. What the token
    // may do is still only what token_may allows, checked below.)
    if (is_write || upgrade) && !same_origin(req.headers(), request_host(&req).as_deref()) && !has_bearer_token(&acc, &req) {
        return (StatusCode::FORBIDDEN, "request from another web site refused").into_response();
    }
    // Without accounts, a name that is not this server's (DNS rebinding:
    // evil.example resolving to this address) is refused too.
    if acc.is_empty() && !host_is_ours(&engine, request_host(&req).as_deref()) {
        return (StatusCode::FORBIDDEN, "unknown host name; open AmberSight by its address or its own name").into_response();
    }
    // No users configured: open-LAN mode allows everything.
    let mut access = Access::default();
    let mut is_admin = true;
    let mut role = Role::Admin;
    let mut generation_read = None;
    let mut with_token = false;
    let mut token_used: Option<String> = None;
    let mut sign_in: Option<String> = None;
    let user = if acc.is_empty() {
        "(open)".to_string()
    } else {
        // A lockout stops password attempts from this address; it never
        // blocks someone already signed in (a valid session cookie or token).
        let session = crate::auth::session_from_headers(req.headers(), &acc).map(|(t, _)| t.to_string());
        let has_session = session.is_some();
        if !has_session && req.headers().contains_key(header::AUTHORIZATION) && crate::auth::is_locked(ip) && !has_valid_token(&acc, &req) {
            return (StatusCode::TOO_MANY_REQUESTS, "too many failed sign-ins; try again in a few minutes").into_response();
        }
        match identify(&acc, req.headers(), ip).await {
            Ok(Authed { id, by_token, generation, basic }) => {
                // An operator's device token has the operator's rights only
                // when it was made with control rights.
                let control = !by_token || req.headers().get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).is_some_and(crate::auth::token_control);
                // A display session (wall TV, tablet) only ever watches, whatever its account may do.
                let display = !by_token && session.as_deref().is_some_and(crate::auth::session_is_display);
                let control = control && !display;
                let (r, limits, demo) = {
                    let cfg = engine.config.lock().unwrap();
                    (crate::auth::role_of(&cfg, &id.user, id.admin, control), crate::auth::camera_limits(&cfg, &id.user), crate::auth::is_demo(&acc, &id.user))
                };
                if by_token && !token_may(&path, req.method(), r != Role::Viewer) {
                    return (StatusCode::FORBIDDEN, "sign in with a password for this").into_response();
                }
                // Where and when a session was last used (in memory; the database
                // gets it every few minutes at most), and a password used directly
                // from a network not seen before (on a thread of its own).
                if let Some(t) = &session {
                    crate::auth::session_seen(t, ip);
                    // A display used from another network than it was paired on: admins hear of it.
                    if let Some((user, label, made)) = crate::auth::display_moved(t, ip) {
                        crate::account_http::tell_admins_once(
                            &engine,
                            &format!("display-moved:{user}:{}", crate::auth::wide_net(ip)),
                            3600,
                            format!("a display is used from another network ({user})"),
                            format!("The display \"{}\" ({user}) was paired from {made} and is now used from {ip}. If that display did not move, sign it out in Settings, Users & security, Displays.", label.trim_start_matches(crate::auth::DISPLAY_LABEL)),
                        );
                    }
                } else if basic {
                    crate::devices::note_direct(&engine, &id.user, ip);
                }
                generation_read = generation;
                with_token = by_token;
                if by_token {
                    token_used = req.headers().get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(crate::auth::token_name);
                }
                sign_in = Some(if by_token {
                    format!("token:{}:{}", id.user, token_used.clone().unwrap_or_default())
                } else if let Some(t) = &session {
                    use sha2::Digest;
                    let d = sha2::Sha256::digest(t.as_bytes());
                    format!("session:{}", d[..12].iter().map(|b| format!("{b:02x}")).collect::<String>())
                } else {
                    format!("password:{}", id.user)
                });
                // Changes: admins, and what viewers and operators may do.
                // Settings, logs, health, accounts and network scans: admins only.
                if let Err(why) = gate(&path, req.method(), &r, limits.is_some()) {
                    return (StatusCode::FORBIDDEN, why).into_response();
                }
                if demo && demo_refused(&path, req.method(), req.uri().query()) {
                    return (StatusCode::FORBIDDEN, DEMO_REFUSED).into_response();
                }
                if display && !crate::display::display_allowed(&path, req.method()) {
                    return (StatusCode::FORBIDDEN, "this is a display: it only shows live cameras (sign in on another device for this)").into_response();
                }
                access = Access(limits);
                is_admin = id.admin;
                role = r;
                id.user
            }
            Err(NotAuthed::NotChecked(why)) => return not_checked(why),
            Err(why) => {
                if why == NotAuthed::TwoStep {
                    return (StatusCode::UNAUTHORIZED, crate::auth::USE_A_TOKEN).into_response();
                }
                if why == NotAuthed::Wrong {
                    crate::auth::record_failure(ip);
                    let _ = engine.db.insert_audit("?", &ip.to_string(), "sign-in failed (basic)", &path, 401);
                }
                return (StatusCode::UNAUTHORIZED, "authentication required").into_response();
            }
        }
    };
    if !camera_allowed(&engine, &access, &req) {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }
    let ua = req.headers().get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or("");
    crate::conns::seen(&user, ip, ua, &path);
    req.extensions_mut().insert(access);
    let generation = generation_read.unwrap_or_else(|| crate::auth::generation(&user));
    req.extensions_mut().insert(Caller(user.clone(), generation));
    // (Handlers use this to leave out camera logins, folder paths and such. A
    // token is let through by the list above, and never sees those.)
    req.extensions_mut().insert(IsAdmin(is_admin && !with_token));
    // (What the caller may do; a device token's role is capped by its scope.)
    req.extensions_mut().insert(role);
    if let Some(n) = &token_used {
        req.extensions_mut().insert(TokenUsed(n.clone()));
    }
    req.extensions_mut().insert(SignIn(sign_in.unwrap_or_else(|| format!("open:{user}"))));
    // A change sent slowly: signed in when it began, but the account may have
    // been disabled by the time its body has arrived. Handlers read the body
    // to its end before they act, and this makes that fail in that case.
    let req = if is_write { recheck_at_body_end(&engine, &user, generation, req) } else { req };
    let resp = next.run(req).await;
    // (Page timing reports are diagnostics, not changes, and phones'
    // presence reports come every few hours and record their own real
    // changes: neither is audited here.)
    if is_write && path != "/ui/diag" && path != "/display/renew" && !(path == "/presence" && method == "POST") {
        let action = match &token_used {
            Some(n) => format!("{method} (device token \"{n}\")"),
            None => method.clone(),
        };
        let _ = engine.db.insert_audit(&user, &ip.to_string(), &action, &path, resp.status().as_u16());
    }
    end_stream_with_account(&engine, &user, generation, resp)
}

/// See auth_mw: the body ends in an error if the account changed meanwhile.
fn recheck_at_body_end(engine: &Arc<Engine>, user: &str, generation: u64, req: Request) -> Request {
    use futures::StreamExt;
    let (parts, body) = req.into_parts();
    let (engine, user) = (engine.clone(), user.to_string());
    let check = futures::stream::once(async move {
        if crate::auth::still_allowed(&engine.config.lock().unwrap(), &user, generation) {
            Ok(axum::body::Bytes::new())
        } else {
            Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "the account changed"))
        }
    });
    let data = body.into_data_stream().map(|r| r.map_err(std::io::Error::other));
    Request::from_parts(parts, Body::from_stream(data.chain(check)))
}

/// How often running video checks that its viewer's account is still allowed.
const STILL_ALLOWED_EVERY: std::time::Duration = std::time::Duration::from_secs(2);

/// Resolves when `user`'s account has been disabled or deleted.
async fn account_ended(engine: Arc<Engine>, user: String, generation: u64) {
    loop {
        tokio::time::sleep(STILL_ALLOWED_EVERY).await;
        if !crate::auth::still_allowed(&engine.config.lock().unwrap(), &user, generation) {
            return;
        }
    }
}

/// Video going out over plain HTTP (live streams and recordings can run for a
/// long time) stops when its viewer's account is disabled or deleted.
fn end_stream_with_account(engine: &Arc<Engine>, user: &str, generation: u64, resp: Response) -> Response {
    let long = resp.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|t| {
        t.starts_with("video/") || t.starts_with("audio/") || t.starts_with("multipart/") || t.starts_with("application/zip") || t.starts_with("application/octet-stream")
    });
    if !long {
        return resp;
    }
    use futures::StreamExt;
    let (parts, body) = resp.into_parts();
    let ended = account_ended(engine.clone(), user.to_string(), generation);
    Response::from_parts(parts, Body::from_stream(body.into_data_stream().take_until(ended)))
}

/// Runs a WebSocket session for `who` (the signed-in caller; None: a linked
/// server, which has its own check) until it finishes or the account is
/// disabled, deleted or changed since the request was let in; dropping the
/// session closes the connection.
/// Completes when this account may no longer watch (never for None: a
/// linked server, which has its own check).
pub async fn account_gone(who: Who) {
    match who {
        None => std::future::pending::<()>().await,
        Some((engine, user, generation)) => account_ended(engine, user, generation).await,
    }
}

pub async fn while_account_allowed<F: std::future::Future<Output = ()>>(who: Who, session: F) {
    match who {
        None => session.await,
        Some((engine, user, generation)) => {
            tokio::select! {
                _ = session => {}
                _ = account_ended(engine, user, generation) => {}
            }
        }
    }
}

/// GET /api/whoami: identity + role of the caller, so the dashboard can
/// gate its own UI the same way the middleware gates the API.
async fn whoami(State(engine): State<Arc<Engine>>, req: Request) -> Response {
    let acc = accounts(&engine);
    let ip = client_ip(&req);
    // A Basic password tried here counts like any other try: this answer says
    // whether it was right, so it must not allow endless guessing.
    let tries = req.headers().contains_key(header::AUTHORIZATION);
    let has_session = crate::auth::session_from_headers(req.headers(), &acc).is_some();
    let display_session = crate::auth::session_from_headers(req.headers(), &acc).is_some_and(|(t, _)| crate::auth::session_is_display(t));
    if !has_session && tries && crate::auth::is_locked(ip) && !has_valid_token(&acc, &req) {
        return (StatusCode::TOO_MANY_REQUESTS, "too many failed sign-ins; try again in a few minutes").into_response();
    }
    let mut two_step_needed = false;
    let mut by_token = false;
    let id = match identify(&acc, req.headers(), ip).await {
        Ok(a) => {
            by_token = a.by_token;
            if a.basic {
                crate::devices::note_direct(&engine, &a.id.user, ip);
            }
            Some(a.id)
        }
        Err(NotAuthed::NotChecked(why)) => return not_checked(why),
        Err(why) => {
            if why == NotAuthed::Wrong {
                crate::auth::record_failure(ip);
                let _ = engine.db.insert_audit("?", &ip.to_string(), "sign-in failed (basic)", "/whoami", 401);
            }
            two_step_needed = why == NotAuthed::TwoStep;
            None
        }
    };
    // The same role the sign-in layer will give this caller's requests.
    let role = match &id {
        Some(i) => {
            let control = !by_token || req.headers().get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).is_some_and(crate::auth::token_control);
            let control = control && !(!by_token && display_session);
            let cfg = engine.config.lock().unwrap();
            Some((crate::auth::role_of(&cfg, &i.user, i.admin, control), crate::auth::camera_limits(&cfg, &i.user).is_some()))
        }
        None if acc.is_empty() => Some((Role::Admin, false)),
        None => None,
    };
    let cookie = !crate::auth::cookie_tokens(req.headers()).is_empty();
    let mut v = whoami_json(&engine, id.as_ref(), role, acc.is_empty(), by_token, two_step_needed, cookie);
    // A display session (display.rs): it only watches.
    v["display"] = (id.is_some() && !by_token && display_session).into();
    Json(v).into_response()
}

/// The /api/whoami answer (also the demo sign-in's). `role`: the caller's
/// role and whether it is limited to some cameras; None: not signed in.
fn whoami_json(engine: &Arc<Engine>, id: Option<&crate::auth::Identity>, role: Option<(Role, bool)>, open: bool, by_token: bool, two_step_needed: bool, session_cookie: bool) -> serde_json::Value {
    let demo = demo_now(engine);
    serde_json::json!({
        "signed_in": id.is_some() || open,
        "user": id.map(|i| i.user.clone()).unwrap_or_default(),
        // (Operators are not admins: an app that knows only this flag shows them a viewer's buttons.)
        "admin": id.map(|i| i.admin).unwrap_or(open),
        // "viewer", "operator" or "admin"; null when not signed in.
        "role": role.map(|r| r.0.name()),
        // What this session may do now beyond watching (all true for an admin's
        // session, all false for viewers).
        "perms": role.map(|r| r.0.perms_json(r.1, by_token)),
        // Limited to some cameras (an admin never is).
        "limited": role.is_some_and(|r| r.1),
        "auth_required": !open,
        // Demo sign-in is available (POST /api/demo/signin), and whether this
        // caller is signed in to the demo account.
        "demo": demo.is_some(),
        "demo_account": id.is_some_and(|i| demo.as_deref() == Some(i.user.as_str())),
        // What this server can do, for apps to check before asking (also
        // before sign-in): "caps" = transcoding for players (see transcode/).
        "features": FEATURES,
        // The right password in Basic for an account that needs a device token.
        "two_step_required": two_step_needed,
        // Came with a device token, so account changes are refused with 403.
        "by_token": by_token,
        // Sign-in troubleshooting: did a session cookie arrive at all?
        "session_cookie": session_cookie,
    })
}

#[derive(serde::Deserialize)]
struct LoginReq {
    username: String,
    password: String,
}

/// `POST /api/login {"username","password"}` → session cookie.
pub(crate) async fn login(State(engine): State<Arc<Engine>>, req: Request) -> Response {
    let ip = client_ip(&req);
    let secure = arrived_secure(&req);
    if crate::auth::is_locked(ip) {
        return (StatusCode::TOO_MANY_REQUESTS, "too many failed sign-ins; try again in a few minutes").into_response();
    }
    let ctx = crate::devices::SignInCtx::new(&engine, req.headers(), ip);
    let bytes = match axum::body::to_bytes(req.into_body(), 64 * 1024).await {
        Ok(b) => b,
        Err(_) => return (StatusCode::BAD_REQUEST, "bad request").into_response(),
    };
    // (The body may have been held back for a long time.)
    if crate::auth::is_locked(ip) {
        return (StatusCode::TOO_MANY_REQUESTS, "too many failed sign-ins; try again in a few minutes").into_response();
    }
    let Ok(body) = serde_json::from_slice::<LoginReq>(&bytes) else {
        return (StatusCode::BAD_REQUEST, "expected {\"username\", \"password\"}").into_response();
    };
    let user = body.username.trim().to_string();
    if demo_now(&engine).as_deref() == Some(user.as_str()) {
        return (StatusCode::FORBIDDEN, DEMO_SIGN_IN_ONLY).into_response();
    }
    let generation = crate::auth::generation(&user);
    let acc = accounts(&engine);
    // Argon2 is slow on purpose, and costs memory: off the async runtime, a few at a time.
    let found = match crate::auth::password_check(ip, move || crate::auth::check_login(&acc, &user, &body.password)).await {
        Ok(found) => found,
        Err(why) => return not_checked(why),
    };
    // The right password for an account with two-step codes makes no session:
    // the code comes next, with this ticket, at /api/login/totp. (Nothing is
    // cleared from the address's count of failures until the code is right.)
    if let Some(id) = &found {
        match crate::auth::two_step_on(&id.user) {
            Ok(false) => {}
            Ok(true) => {
                // While six-digit codes are locked for this address or account the
                // ticket takes only a recovery code. Nobody is locked out of
                // their own account by someone who has their password.
                // (Limited per account and address; a ticket stores nothing, so nothing can fill up.)
                if !crate::auth::ticket_allowed(&id.user, ip) {
                    crate::account_http::tell_admins_once(&engine, &format!("login-burst:{}", id.user), 3600, format!("many sign-ins for {}", id.user), format!("The right password for {} keeps arriving, last from {ip}, faster than a person signs in. Someone has it: change it now (menu at the top, Change password, or an admin in Users).", id.user));
                    return (StatusCode::TOO_MANY_REQUESTS, "too many sign-ins from here; wait a minute").into_response();
                }
                let recovery_only = crate::auth::code_blocked(&id.user, ip);
                if let Some(ticket) = crate::auth::new_ticket(&id.user, generation, recovery_only) {
                    let _ = engine.db.insert_audit(&id.user, &ip.to_string(), if recovery_only { "sign-in: password right, only a recovery code accepted" } else { "sign-in: password right, code asked for" }, "", 200);
                    return Json(serde_json::json!({ "totp_required": true, "ticket": ticket, "expires_in": crate::auth::TICKET_SECS, "recovery_only": recovery_only })).into_response();
                }
                // (The account changed meanwhile: answered as below, no session.)
            }
            Err(()) => return (StatusCode::SERVICE_UNAVAILABLE, "cannot check two-step sign-in right now; try again").into_response(),
        }
    }
    let started = found.as_ref().filter(|id| crate::auth::two_step_on(&id.user) == Ok(false)).and_then(|id| crate::devices::complete_sign_in(&engine, &ctx, id.clone(), generation, crate::devices::How::Password));
    match found.zip(started) {
        Some((id, started)) => {
            crate::auth::record_success(ip);
            let _ = engine.db.insert_audit(&id.user, &ip.to_string(), "sign-in", "", 200);
            signed_in_response(&engine, id, started, secure)
        }
        None => {
            let locked = crate::auth::record_failure(ip);
            // Whatever was typed, kept short and printable (and never
            // mistaken for the server's own entries, which are in brackets).
            let typed: String = body.username.trim().chars().filter(|c| !c.is_control()).take(64).collect();
            let typed = if typed.starts_with('(') { format!("'{typed}'") } else { typed };
            let _ = engine.db.insert_audit(&typed, &ip.to_string(), "sign-in failed", "", 401);
            let msg = if locked { "wrong username or password; too many tries, wait a few minutes" } else { "wrong username or password" };
            (StatusCode::UNAUTHORIZED, msg).into_response()
        }
    }
}

/// Whether this request came in over TLS (the listener marks those). The
/// session cookie's `Secure` flag follows it, not the saved settings: with
/// HTTPS saved on but not yet applied (or saved off while still running),
/// the cookie must suit the connection the browser is actually using.
pub(crate) fn arrived_secure(req: &Request) -> bool {
    req.extensions().get::<crate::tls::Secure>().is_some()
}

/// The session cookie header value: `token` for `max_age` seconds (0 clears
/// it), `Secure` when the request came over HTTPS.
pub(crate) fn session_cookie(token: &str, max_age: u64, secure: bool) -> String {
    format!(
        "{}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={max_age}{}",
        crate::auth::SESSION_COOKIE,
        if secure { "; Secure" } else { "" }
    )
}

/// A new session for `id`, as a cookie on a JSON `{user, admin}` answer.
/// `secure`: the request came over HTTPS (see `arrived_secure`).
fn signed_in_response(engine: &Engine, id: crate::auth::Identity, started: crate::devices::Started, secure: bool) -> Response {
    let mut answer = serde_json::json!({ "user": id.user, "admin": id.admin });
    add_role(engine, &mut answer, &id.user, id.admin);
    signed_in_with(answer, started, secure)
}

/// A sign-in answer's `role`, `perms` and `limited`, as /api/whoami gives them
/// for the new session.
pub(crate) fn add_role(engine: &Engine, answer: &mut serde_json::Value, user: &str, admin: bool) {
    let cfg = engine.config.lock().unwrap();
    let role = crate::auth::role_of(&cfg, user, admin, true);
    let limited = crate::auth::camera_limits(&cfg, user).is_some();
    answer["role"] = role.name().into();
    answer["perms"] = role.perms_json(limited, false);
    answer["limited"] = limited.into();
}

/// `answer` (at least `{user, admin}`) with the cookies of a new session and
/// of the browser it was made in.
pub(crate) fn signed_in_with(answer: serde_json::Value, started: crate::devices::Started, secure: bool) -> Response {
    signed_in_lasting(answer, started, secure, crate::auth::SESSION_DAYS as u64 * 86400)
}

/// As `signed_in_with`, for a session that lasts `secs`.
fn signed_in_lasting(answer: serde_json::Value, started: crate::devices::Started, secure: bool, secs: u64) -> Response {
    let cookie = session_cookie(&started.token, secs, secure);
    Response::builder()
        .header(header::SET_COOKIE, cookie)
        .header(header::SET_COOKIE, crate::devices::set_cookie(&started.device_cookie, secure))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(answer.to_string()))
        .unwrap()
}

/// `POST /api/pair {"code"}` → session cookie. The phone side of the sign-in
/// QR code: a one-time code an admin made for this user (no password).
pub(crate) async fn pair(State(engine): State<Arc<Engine>>, req: Request) -> Response {
    let ip = client_ip(&req);
    let secure = arrived_secure(&req);
    if crate::auth::is_locked(ip) {
        return (StatusCode::TOO_MANY_REQUESTS, "too many failed sign-ins; try again in a few minutes").into_response();
    }
    #[derive(serde::Deserialize)]
    struct PairReq {
        code: String,
    }
    let ctx = crate::devices::SignInCtx::new(&engine, req.headers(), ip);
    let Ok(bytes) = axum::body::to_bytes(req.into_body(), 4096).await else {
        return (StatusCode::BAD_REQUEST, "bad request").into_response();
    };
    let Ok(body) = serde_json::from_slice::<PairReq>(&bytes) else {
        return (StatusCode::BAD_REQUEST, "expected {\"code\"}").into_response();
    };
    let taken = crate::auth::take_pair_code_from(body.code.trim());
    let generation = taken.as_ref().map_or(0, |(u, _, _)| crate::auth::generation(u));
    let acc = accounts(&engine);
    let from_link = taken.as_ref().is_some_and(|t| t.2);
    // (The demo account signs in with demo sign-in only: no code made for it works.)
    let demo = demo_now(&engine);
    let found = taken.filter(|(u, _, _)| demo.as_deref() != Some(u.as_str())).and_then(|(u, admin_ok, _)| acc.iter().find(|(n, _, _)| *n == u).map(|(n, _, a)| crate::auth::Identity { user: n.clone(), admin: *a && admin_ok }));
    let how = if from_link { crate::devices::How::LinkedServer } else { crate::devices::How::QrCode };
    let started = found.as_ref().and_then(|id| crate::devices::complete_sign_in(&engine, &ctx, id.clone(), generation, how));
    match found.zip(started) {
        Some((id, started)) => {
            crate::auth::record_success(ip);
            let _ = engine.db.insert_audit(&id.user, &ip.to_string(), if from_link { "sign-in (linked server)" } else { "sign-in (QR code)" }, "", 200);
            signed_in_response(&engine, id, started, secure)
        }
        None => {
            crate::auth::record_failure(ip);
            let _ = engine.db.insert_audit("", &ip.to_string(), "sign-in failed (QR code)", "", 401);
            (StatusCode::UNAUTHORIZED, "this sign-in code has expired or was already used; ask for a new one").into_response()
        }
    }
}

/// `POST /api/logout` → ends the session and clears the cookie.
/// `POST /api/demo/signin` (no body, no password) → a session of the demo
/// account (`[server] demo_user`) as a cookie, and the /api/whoami answer for
/// it. 404 when demo sign-in is off; a few a minute per address. The session
/// lasts a day; admins are not told of it (see `devices::demo_sign_in`).
async fn demo_signin(State(engine): State<Arc<Engine>>, req: Request) -> Response {
    let ip = client_ip(&req);
    let secure = arrived_secure(&req);
    let Some(user) = demo_now(&engine) else {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    };
    if !crate::auth::demo_allowed(ip) {
        return (StatusCode::TOO_MANY_REQUESTS, "too many demo sign-ins from here; wait a minute").into_response();
    }
    let ctx = crate::devices::SignInCtx::new(&engine, req.headers(), ip);
    let generation = crate::auth::generation(&user);
    let id = crate::auth::Identity { user: user.clone(), admin: false };
    let Some(started) = crate::devices::demo_sign_in(&ctx, id.clone(), generation) else {
        return (StatusCode::CONFLICT, "the demo account changed meanwhile: try again").into_response();
    };
    let limited = crate::auth::camera_limits(&engine.config.lock().unwrap(), &user).is_some();
    let answer = whoami_json(&engine, Some(&id), Some((Role::Viewer, limited)), false, false, false, true);
    signed_in_lasting(answer, started, secure, crate::auth::DEMO_SESSION_SECS as u64)
}

async fn logout(State(engine): State<Arc<Engine>>, req: Request) -> Response {
    let acc = accounts(&engine);
    for tok in crate::auth::cookie_tokens(req.headers()) {
        if let Some(id) = crate::auth::session_identity(tok, &acc) {
            let _ = engine.db.insert_audit(&id.user, &client_ip(&req).to_string(), "sign-out", "", 200);
        }
        crate::auth::end_session(tok);
    }
    Response::builder()
        // (A Secure cookie can only be cleared over HTTPS: browsers ignore
        // an http answer that tries to.)
        .header(header::SET_COOKIE, session_cookie("", 0, arrived_secure(&req)))
        .body(Body::from("{}"))
        .unwrap()
}

/// `GET /api/audit?limit=N` (admin) → recent sign-ins and changes.
async fn audit_log(State(engine): State<Arc<Engine>>, req: Request) -> Response {
    let acc = accounts(&engine);
    let ip = client_ip(&req);
    if !acc.is_empty() && !identify(&acc, req.headers(), ip).await.map(|a| a.id.admin).unwrap_or(false) {
        return (StatusCode::FORBIDDEN, "admin access required").into_response();
    }
    let limit = req
        .uri()
        .query()
        .and_then(|q| q.split('&').find_map(|kv| kv.strip_prefix("limit=")))
        .and_then(|v| v.parse().ok())
        .unwrap_or(200usize)
        .min(5000);
    let rows = engine.db.recent_audit(limit).unwrap_or_default();
    Json(serde_json::json!({ "entries": rows.into_iter().map(|(ts, user, ip, action, detail, status)| serde_json::json!({
        "ts": ts, "user": user, "ip": ip, "action": action, "detail": detail, "status": status
    })).collect::<Vec<_>>() }))
    .into_response()
}

/// Whether a camera has PTZ: true/false from the last check, null if not checked yet.
fn ptz_flag(id: usize, cfg: &CameraConfig) -> serde_json::Value {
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
fn spawn_ptz_checker(engine: Arc<Engine>) {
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
            }
            let fp = crate::onvif_ptz::fingerprint(&cfg);
            let stale = match crate::onvif_ptz::cached_caps(h.id, &fp) {
                None => true,
                Some(e) => e.error.is_some() && e.at.elapsed() > std::time::Duration::from_secs(60),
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
async fn onvif_get(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>) -> Response {
    match onvif_cfg(&engine, id) {
        Ok(cfg) => Json(onvif_status(id, &cfg)).into_response(),
        Err(r) => r,
    }
}

/// `GET /api/hwdecode`: the Hardware decoding preference, the graphics
/// cards, what the start-up test of hardware decoding found on each, what
/// Auto uses, and how each camera decodes now.
async fn hwdecode_status(State(engine): State<Arc<Engine>>) -> Json<serde_json::Value> {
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

/// `POST /api/cameras/:id/sub-suggest`: a sub stream for a camera that has
/// none: from its ONVIF profiles when it has ONVIF, else from the address
/// patterns of common cameras. Each one is tried (a picture must come);
/// nothing is saved (the page asks the admin first).
async fn sub_suggest(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>) -> Response {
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
async fn onvif_find(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>) -> Response {
    let cfg = match onvif_cfg(&engine, id) {
        Ok(c) => c,
        Err(r) => return r,
    };
    if cfg.onvif_port.is_some() {
        // A set port is checked again instead of searched for.
        let c2 = cfg.clone();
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

/// A camera address as shown to a viewer: no credentials, no push key.
/// A camera address as a viewer sees it: only the kind of source (where
/// the camera is on the network is not theirs to know).
fn viewer_url(u: &str) -> String {
    match u.split_once("://") {
        Some((scheme, _)) if !scheme.is_empty() && scheme.chars().all(|c| c.is_ascii_alphanumeric() || c == '+') => format!("{scheme}://(hidden)"),
        _ => "(hidden)".into(),
    }
}

/// `GET /api/overlay` — the current named overlay variables (name -> value).
async fn list_overlay_vars(State(engine): State<Arc<Engine>>) -> Json<serde_json::Value> {
    Json(serde_json::Value::Object(engine.overlay_vars_json()))
}

/// `POST /api/overlay/:name` (admin) — set the named overlay variable the live
/// overlay shows as `{v:<name>}`. The body is the plain value, or JSON
/// `{"value":"...","ttl":<seconds>}` to blank it after ttl; empty clears it.
/// Automations with the broker can also set these over MQTT
/// (`<prefix>/overlay/<name>/set`), like the shield and profile.
async fn set_overlay_var_http(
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
const HIDDEN_FROM_NON_ADMINS: [&str; 28] = ["catch_up_source", "homekit", "via_note", "connect", "baichuan_port", "baichuan_channel", "controls_cfg", "username", "uid", "fill_from_card", "card_fill_status", "catch_up_from_card", "catch_up_every", "card_catchup_status", "folder", "copy_events_to", "copy_events_keep_days", "copy_events_only_confirmed", "copy_events_status", "capture", "capture_status", "push_sender", "hwaccel", "decode", "has_password", "watchdog", "transport", "ffmpeg_why"];

/// `GET /api/camera-defaults`: the shared detection and alert settings a
/// camera uses where it sets none of its own (motion, AI, alert priority and
/// interval), for showing "Default (...)" in a camera's settings. Nothing in
/// it is secret; the rest of the settings stay with admins.
async fn camera_defaults(State(engine): State<Arc<Engine>>) -> Json<serde_json::Value> {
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

async fn list_cameras(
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
fn json_close(a: &serde_json::Value, b: &serde_json::Value) -> bool {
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
fn check_camera_sizes(cam: &CameraConfig, old: Option<&CameraConfig>) -> Result<(), String> {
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
fn take_proof(body: &mut serde_json::Value) -> crate::account_http::MyProof {
    let mut take = |k: &str| body.as_object_mut().and_then(|o| o.remove(k)).and_then(|v| v.as_str().map(String::from));
    crate::account_http::MyProof { my_password: take("my_password"), my_code: take("my_code"), my_recovery_code: take("my_recovery_code") }
}

/// Whether a camera's change sends its alerts' pictures to the services where
/// they did not go before (`before` None: a new camera, which would otherwise
/// follow [alerts]). Like turning [alerts] alert_picture back on, that takes
/// the caller's own password; turning pictures off never does.
fn pictures_newly_sent(alerts: &AlertConfig, before: Option<&CameraConfig>, after: &CameraConfig) -> bool {
    alerts.picture_for(Some(after)) && !alerts.picture_for(before)
}

/// The caller's own password for a camera change that sends pictures where
/// they did not go (None: not needed, or given). Written to the audit log.
/// Every one is a full proof: a two-step code is good once, also within a
/// batch of cameras (the page asks again for each).
async fn camera_picture_proof(engine: &Arc<Engine>, caller: Option<&Caller>, ip: Option<std::net::IpAddr>, headers: &axum::http::HeaderMap, proof: &crate::account_http::MyProof, before: Option<&CameraConfig>, after: &CameraConfig) -> Option<axum::response::Response> {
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

async fn add_camera(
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
struct CopyTestBody {
    path: String,
}

/// `POST /api/event-copy/test {"path"}` (admin): whether event clips can be
/// saved to this folder now (a test file is written and removed there).
/// `{ok, message}`; the folder is never created.
async fn event_copy_test(State(engine): State<Arc<Engine>>, Json(b): Json<CopyTestBody>) -> Json<serde_json::Value> {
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
fn keep_power_password(new: &mut CameraConfig, cur: &CameraConfig) {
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
fn merge_camera_json(cur: &CameraConfig, body: serde_json::Value) -> Result<CameraConfig, String> {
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
const OPERATOR_CAMERA_FIELDS: &[&str] = &[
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
fn operator_edit_outside(cur: &CameraConfig, new: &CameraConfig) -> Vec<String> {
    let (Ok(serde_json::Value::Object(a)), Ok(serde_json::Value::Object(b))) = (serde_json::to_value(cur), serde_json::to_value(new)) else {
        return vec!["(the settings could not be compared)".into()];
    };
    let keys: std::collections::BTreeSet<&String> = a.keys().chain(b.keys()).collect();
    keys.into_iter().filter(|k| !OPERATOR_CAMERA_FIELDS.contains(&k.as_str()) && a.get(*k) != b.get(*k)).cloned().collect()
}

/// The settings that differ between two versions of a camera (as stored).
fn changed_fields(a: &CameraConfig, b: &CameraConfig) -> Vec<String> {
    let (Ok(serde_json::Value::Object(a)), Ok(serde_json::Value::Object(b))) = (serde_json::to_value(a), serde_json::to_value(b)) else { return Vec::new() };
    let keys: std::collections::BTreeSet<&String> = a.keys().chain(b.keys()).collect();
    keys.into_iter().filter(|k| a.get(*k) != b.get(*k)).cloned().collect()
}

/// A camera setting an operator may change, in plain words (for admins).
fn setting_words(field: &str) -> &'static str {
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
fn changes_in_words(fields: &[String]) -> String {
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
const OPERATOR_NOTE_WINDOW: std::time::Duration = std::time::Duration::from_secs(300);

/// Tell admins what an operator changed on a camera: every change, gathered
/// into one message per camera every few minutes. `what` reads after the
/// operator's name ("changed Porch: alert schedule").
fn tell_operator_change(engine: &Arc<Engine>, user: &str, camera: &str, what: &str) {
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

async fn update_camera(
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

async fn remove_camera(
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
struct EnableBody {
    enabled: bool,
}

async fn set_enabled(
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

#[derive(serde::Deserialize)]
struct ShieldBody {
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
struct RecordBody {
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

async fn shield(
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
struct PauseBody {
    /// Minutes; 0 resumes; missing/null = until resumed.
    #[serde(default)]
    minutes: Option<u32>,
}

/// `GET /api/noisy` (admin): cameras that sent many notifications in the
/// last 24 hours for one thing in one part of the picture, with what to do.
async fn noisy_list(State(engine): State<Arc<Engine>>) -> Response {
    match tokio::task::spawn_blocking(move || engine.noisy_suggestions()).await {
        Ok(v) => Json(serde_json::json!({ "suggestions": v })).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": "could not look at the notifications" }))).into_response(),
    }
}

/// `POST /api/noisy/:id/dismiss` (admin): hide this camera's suggestion for 7 days.
async fn noisy_dismiss(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>) -> Response {
    let Some(name) = engine.camera(id).map(|h| h.cfg.read().unwrap().name.clone()) else {
        return (StatusCode::NOT_FOUND, Json(serde_json::json!({ "error": "camera not found" }))).into_response();
    };
    engine.noisy_dismiss(&name);
    Json(serde_json::json!({ "camera": name, "dismissed_days": crate::engine::noisy::DISMISS_DAYS })).into_response()
}

/// `POST /api/cameras/:id/pause {minutes}`: pause this camera's
/// notifications (admins; operators with the arm right and device tokens for
/// a day at most). Motion, recording and events carry on.
async fn pause_alerts(State(engine): State<Arc<Engine>>, axum::Extension(caller): axum::Extension<Caller>, token: Option<axum::Extension<TokenUsed>>, role: Option<axum::Extension<Role>>, AxPath(id): AxPath<usize>, Json(body): Json<PauseBody>) -> Response {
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
struct SwitchBody {
    /// true: on (its own settings again); false: off.
    on: bool,
}

/// `POST /api/cameras/:id/switch {on}`: switch a camera off (no recording,
/// detection or alerts, the stream stays connected) or on again; the same as
/// the MQTT `<prefix>/<camera>/enabled/set`. Admins, and operators with the
/// switch_cameras right (limited ones: their own cameras). Written to the
/// audit log; an operator switching one off is told to admins.
async fn switch_camera(State(engine): State<Arc<Engine>>, axum::Extension(caller): axum::Extension<Caller>, role: Option<axum::Extension<Role>>, token: Option<axum::Extension<TokenUsed>>, AxPath(id): AxPath<usize>, Json(body): Json<SwitchBody>) -> Response {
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

async fn record_clip(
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

async fn status(State(engine): State<Arc<Engine>>, axum::Extension(admin): axum::Extension<IsAdmin>) -> Json<serde_json::Value> {
    // (Disk and database work: off the async threads.)
    let e = engine.clone();
    let mut v = tokio::task::spawn_blocking(move || status_json(&e)).await.unwrap_or_default();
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
    })
}

#[derive(serde::Deserialize)]
struct StatsQ {
    #[serde(default)]
    since: u64,
}

/// Live machine/camera/storage figures for the status panel (cached by the
/// sampler thread, so this never touches the disk). `since` = last history
/// sequence the page already has.
async fn stats(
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
fn strip_stats_for_viewer(j: &mut serde_json::Value) {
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

async fn export(
    State(engine): State<Arc<Engine>>,
    axum::Extension(access): axum::Extension<Access>,
    Query(q): Query<EventQuery>,
) -> Response {
    let q = EventQuery { camera: q.camera.filter(|c| !c.is_empty()), ..q };
    // `ids=a,b,c` (exactly these events) or the list filters (`cameras`,
    // `cams`, `protect`, `objects`, `review`): the events the caller may see.
    let by_ids = q.ids.is_some();
    if q.cams.as_deref().is_some_and(|v| json_names(v, 200).is_none()) {
        return (StatusCode::BAD_REQUEST, "cams must be a JSON array of camera names").into_response();
    }
    let by_query = by_ids || q.cameras.is_some() || q.cams.is_some() || q.protect.is_some() || q.objects.is_some() || q.review.is_some();
    let id_query = if by_query {
        let names = visible_names(&engine, &access);
        // Same cap as the classic path. Events the cameras' settings hide as
        // unconfirmed are left out of a filter export exactly as /api/events
        // leaves them out (`all=1` includes them); events picked by `ids` are
        // always included, and the classic params (camera/since/until/object
        // alone) keep their old behaviour of exporting everything.
        let hide = if by_ids || q.all { Vec::new() } else { engine.hide_unconfirmed_cameras() };
        if by_ids && !csv_list(&q.ids, EXPORT_IDS_MAX).iter().any(|i| event_id_ok(i)) {
            return (StatusCode::BAD_REQUEST, "no event ids given").into_response();
        }
        match event_db_query(&q, &access, names, hide, if by_ids { EXPORT_IDS_MAX } else { crate::engine::export::EXPORT_MAX_EVENTS }) {
            Some(b) if by_ids && b.ids.is_empty() => return (StatusCode::BAD_REQUEST, "no event ids given").into_response(),
            other => other,
        }
    } else {
        None
    };
    if !by_query && access.limited() && q.camera.as_deref().is_none_or(|c| !access.can_name(c)) {
        return (StatusCode::BAD_REQUEST, "choose a camera to export").into_response();
    }
    // Evidence export: ZIP of matching clips + events.csv manifest, written
    // to a temporary file and sent from there (it can be up to ~1 GB), two
    // exports at a time.
    static EXPORTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let Ok(permit) = EXPORTS.try_acquire() else {
        return (StatusCode::SERVICE_UNAVAILABLE, [(header::RETRY_AFTER, "30")], "other exports are running; try again shortly").into_response();
    };
    let dir = crate::engine::storage::temp_dir(&engine.data_dir);
    // Left over from a crash: gone after an hour (this one is kept while it
    // is written and sent, however long that takes).
    crate::engine::storage::sweep_temp_files(&engine.data_dir, false);
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let path = dir.join(format!("export-{}-{}.zip", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    // Removes the file once it has been sent (or the download stopped, or
    // the export failed): the last holder, this handler or the writer, drops it.
    let held = Arc::new(crate::engine::storage::TempInUse::new(path.clone()));
    // Set when the download is stopped while the export is still being made:
    // the export stops at the next clip.
    struct Stop(Arc<std::sync::atomic::AtomicBool>);
    impl Drop for Stop {
        fn drop(&mut self) {
            self.0.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
    let stop = Stop(Arc::new(std::sync::atomic::AtomicBool::new(false)));
    let (e, writer, flag) = (engine.clone(), held.clone(), stop.0.clone());
    let built = tokio::task::spawn_blocking(move || {
        let p = writer.path();
        let cancelled = || flag.load(std::sync::atomic::Ordering::Relaxed);
        match id_query {
            Some(iq) => {
                let evs = e.db.query_events(&iq).map_err(std::io::Error::other)?;
                e.export_events_zip_to(p, &evs, &cancelled)
            }
            // Filters asked for but nothing visible: an empty export.
            None if by_query => e.export_events_zip_to(p, &[], &cancelled),
            None => e.export_zip_to(p, q.camera, q.since, q.until, q.object, &cancelled),
        }
    })
    .await;
    drop(stop);
    let remove = held;
    if !matches!(built, Ok(Ok(()))) {
        if let Ok(Err(e)) = built {
            tracing::warn!("export: {e:#}");
        }
        return (StatusCode::INTERNAL_SERVER_ERROR, "export failed (details are in the server log)").into_response();
    }
    let Ok(file) = tokio::fs::File::open(&path).await else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "export failed").into_response();
    };
    let len = file.metadata().await.map(|m| m.len()).unwrap_or(0);
    let stream = futures::stream::unfold((Some(tokio_util::io::ReaderStream::new(file)), remove, permit), |(mut rs, remove, permit)| async move {
        let next = match rs.as_mut() {
            Some(r) => futures::StreamExt::next(r).await,
            None => None,
        };
        match next {
            Some(chunk) => Some((chunk, (rs, remove, permit))),
            None => {
                drop(rs.take()); // close the file before it is removed
                drop(remove);
                drop(permit);
                None
            }
        }
    });
    Response::builder()
        .header(header::CONTENT_TYPE, "application/zip")
        .header(header::CONTENT_LENGTH, len)
        .header("content-disposition", "attachment; filename=\"ambersight-events.zip\"")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from_stream(stream)).unwrap()
}

#[derive(serde::Deserialize)]
struct DownloadQ {
    #[serde(default)]
    download: String,
    /// "low": the sub stream where it was recorded (data saver).
    #[serde(default)]
    quality: String,
    /// What the player decodes (see transcode/): transcoded when the
    /// clip does not fit. Not with `download`.
    #[serde(default)]
    caps: Option<String>,
    /// With caps: ms from the clip's start.
    #[serde(default)]
    start: Option<i64>,
    /// With caps, "1": what would be sent, as JSON.
    #[serde(default)]
    info: String,
    // (`draws=masks` from players of 0.11.1 is accepted and ignored.)
    /// With download, "1": the camera's text (overlay_text) burned into the
    /// picture (the download is converted).
    #[serde(default)]
    burn_text: String,
}

/// Whether a flag parameter is on ("1" or "true").
fn flag_on(v: &str) -> bool {
    v == "1" || v == "true"
}

/// The camera's settings when its text is to be burned into a download.
fn burn_text_cfg(engine: &Engine, camera: &str, on: &str) -> Option<crate::config::CameraConfig> {
    flag_on(on).then(|| engine.picture_cfg(camera)).flatten()
}

/// `caps` of a request (None: not given or a download); Err: malformed.
fn caps_of(caps: &Option<String>, download: bool) -> Result<Option<crate::transcode::Caps>, Response> {
    match caps.as_deref().filter(|_| !download).map(crate::transcode::Caps::parse) {
        None => Ok(None),
        Some(Ok(c)) => Ok(Some(c)),
        Some(Err(e)) => Err((StatusCode::BAD_REQUEST, e).into_response()),
    }
}

/// `GET /api/whoami` `features`: abilities apps can test for (the version
/// string is for the updater).
const FEATURES: &[&str] = &["caps", "operator", "event_copy", "fit_recordings", "alert_search", "fit_download", "battery", "snooze", "demo", "snapshot_no_wake", "events_latest", "apple_plain_mp4", "alerts_ws", "camera_reboot", "siren_sound", "events_keyset", "alert_visits", "alert_night", "alert_sound", "alert_popup", "event_delete", "caps_area", "camera_switch"];

/// How a request with caps asks for the bytes: HEAD or `Range: bytes=0-0`
/// (headers only), a range from further in, or from the start.
fn ask_of(req: &Request) -> crate::transcode::http::Ask {
    use crate::transcode::http::Ask;
    if req.method() == axum::http::Method::HEAD {
        return Ask::Headers;
    }
    match req.headers().get(header::RANGE).and_then(|v| v.to_str().ok()).map(|r| r.trim().to_string()) {
        None => Ask::Start,
        Some(r) if r == "bytes=0-0" => Ask::Headers,
        Some(r) if r == "bytes=0-" => Ask::Start,
        Some(r) => Ask::Resume(resume_range(&r)),
    }
}

/// `bytes=N-` or `bytes=N-M` (the forms a player resumes with); anything else
/// (a suffix, several ranges) is None.
fn resume_range(r: &str) -> Option<(u64, Option<u64>)> {
    let (a, b) = r.strip_prefix("bytes=")?.split_once('-')?;
    let from = a.trim().parse::<u64>().ok()?;
    let to = match b.trim() {
        "" => None,
        t => Some(t.parse::<u64>().ok().filter(|t| *t >= from)?),
    };
    Some((from, to))
}

fn with_headers(mut r: Response, headers: Vec<(&'static str, String)>) -> Response {
    for (k, v) in headers {
        if let Ok(v) = HeaderValue::from_str(&v) {
            r.headers_mut().insert(k, v);
        }
    }
    r
}

#[derive(serde::Deserialize)]
struct EventQuery {
    #[serde(default)]
    offset: usize,
    #[serde(default = "default_limit")]
    limit: usize,
    // classic NVR-style event search filters.
    #[serde(default)]
    camera: Option<String>,
    #[serde(default)]
    since: Option<i64>,
    #[serde(default)]
    until: Option<i64>,
    #[serde(default)]
    object: Option<String>,
    /// Include events left out as unconfirmed (AI found nothing that counts).
    /// `1`, `true`, `yes` or `on` (the Events page sends `all=1`).
    #[serde(default, deserialize_with = "query_flag")]
    all: bool,
    /// Camera names, comma separated (each must be one the caller may see).
    #[serde(default)]
    cameras: Option<String>,
    /// `1`/`true`: protected events only.
    #[serde(default)]
    protect: Option<String>,
    /// Labels, comma separated: events with any of them.
    #[serde(default)]
    objects: Option<String>,
    /// Verdicts, comma separated: false_alarm, ok, none (not reviewed), any.
    #[serde(default)]
    review: Option<String>,
    /// Event ids, comma separated (export: exactly these).
    #[serde(default)]
    ids: Option<String>,
    /// `1`: only the newest event of each camera that started at or after
    /// `since` (default the last 24 hours, at most 31 days back).
    #[serde(default, deserialize_with = "query_flag")]
    latest_per_camera: bool,
    /// Camera names as a JSON array (`["Front, Door","Garage"]`): names
    /// that hold a comma, which `cameras` would split. Added to `cameras`.
    #[serde(default)]
    cams: Option<String>,
    /// Keyset paging: the events strictly after (`after`, `after_id`) in
    /// (start, id) order, oldest first. No `after_id`: "" (before every id),
    /// so the events that start at or after `after`.
    #[serde(default)]
    after: Option<i64>,
    #[serde(default)]
    after_id: Option<String>,
    /// ... or strictly before (`before`, `before_id`), newest first. No
    /// `before_id`: the events that start before `before`.
    #[serde(default)]
    before: Option<i64>,
    #[serde(default)]
    before_id: Option<String>,
}
fn default_limit() -> usize {
    100
}

/// A yes/no query parameter that also accepts `1`/`0` (serde's bool only
/// takes `true`/`false`, so `?all=1` used to be refused with 400).
fn query_flag<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    let s = <String as serde::Deserialize>::deserialize(d)?;
    match s.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "" | "0" | "false" | "no" | "off" => Ok(false),
        other => Err(serde::de::Error::custom(format!("expected 1/0 or true/false, got {other:?}"))),
    }
}

/// Names of the cameras the caller may see, when that is not all of them.
fn visible_names(engine: &Engine, access: &Access) -> Option<Vec<String>> {
    access.limited().then(|| engine.cameras.read().unwrap().iter().flatten().map(|h| h.cfg.read().unwrap().name.clone()).filter(|n| access.can_name(n)).collect())
}

/// Most event ids one export by ids takes.
const EXPORT_IDS_MAX: usize = 200;

fn csv_list(v: &Option<String>, max: usize) -> Vec<String> {
    v.as_deref().unwrap_or("").split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).take(max).collect()
}

/// `cams`: a JSON array of camera names, kept exactly (None: not a list of names).
fn json_names(v: &str, max: usize) -> Option<Vec<String>> {
    let names: Vec<String> = serde_json::from_str(v).ok()?;
    Some(names.into_iter().filter(|s| !s.is_empty()).take(max).collect())
}

/// The database query for an events request, or None when nothing can match
/// (a camera the caller may not see, no cameras left). `visible` = the
/// cameras a limited caller may see (None: all). `hide_unconfirmed` as the
/// cameras' settings say.
/// What an event id can be made of.
fn event_id_ok(id: &str) -> bool {
    id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn event_db_query(q: &EventQuery, access: &Access, visible: Option<Vec<String>>, hide_unconfirmed: Vec<String>, limit: usize) -> Option<crate::db::EventQuery> {
    if access.limited() && q.camera.as_deref().is_some_and(|c| !access.can_name(c)) {
        return None;
    }
    let mut asked = csv_list(&q.cameras, 200);
    if let Some(c) = q.cams.as_deref() {
        // (Not a list of names, or an empty one: nothing, never every camera.)
        let named = json_names(c, 200)?;
        if named.is_empty() {
            return None;
        }
        asked.extend(named);
    }
    let mut cameras: Vec<String> = asked.iter().filter(|c| access.can_name(c)).cloned().collect();
    if !asked.is_empty() && cameras.is_empty() {
        return None;
    }
    if cameras.is_empty() {
        // A limited caller with no camera chosen: the cameras they may see.
        if let Some(v) = visible {
            if v.is_empty() {
                return None;
            }
            cameras = v;
        }
    }
    let review: Vec<String> = csv_list(&q.review, 8)
        .into_iter()
        .map(|r| r.to_ascii_lowercase())
        .filter(|r| matches!(r.as_str(), "false_alarm" | "ok" | "none"))
        .collect();
    let asked = csv_list(&q.ids, EXPORT_IDS_MAX);
    let ids: Vec<String> = asked.iter().filter(|i| event_id_ok(i)).cloned().collect();
    if !asked.is_empty() && ids.is_empty() {
        // Asked for events by id, none of them a real id: none (never the newest in their place).
        return None;
    }
    Some(crate::db::EventQuery {
        camera: q.camera.clone().filter(|c| !c.is_empty()),
        since: q.since,
        until: q.until,
        object: q.object.clone(),
        limit,
        offset: q.offset,
        hide_unconfirmed,
        cameras,
        review,
        protected_only: matches!(q.protect.as_deref(), Some("1" | "true" | "yes" | "on")),
        objects_any: csv_list(&q.objects, 20),
        ids,
        start_from: None,
        keyset: None,
    })
}

/// The keyset of an events request (None: not asked for); Err: malformed.
fn keyset_of(q: &EventQuery) -> Result<Option<crate::db::Keyset>, &'static str> {
    let id_ok = |id: &Option<String>| id.as_deref().is_none_or(event_id_ok);
    if !id_ok(&q.after_id) || !id_ok(&q.before_id) {
        return Err("after_id / before_id must be an event id");
    }
    if (q.after_id.is_some() && q.after.is_none()) || (q.before_id.is_some() && q.before.is_none()) {
        return Err("after_id / before_id need after / before");
    }
    let k = match (q.after, q.before) {
        (Some(_), Some(_)) => return Err("after and before cannot both be given"),
        (Some(s), None) => crate::db::Keyset { start: s, id: q.after_id.clone().unwrap_or_default(), ascending: true },
        (None, Some(s)) => crate::db::Keyset { start: s, id: q.before_id.clone().unwrap_or_default(), ascending: false },
        (None, None) => return Ok(None),
    };
    if q.latest_per_camera {
        return Err("after / before do not go with latest_per_camera");
    }
    Ok(Some(k))
}

async fn events(
    State(engine): State<Arc<Engine>>,
    axum::Extension(access): axum::Extension<Access>,
    Query(q): Query<EventQuery>,
) -> Response {
    let keyset = match keyset_of(&q) {
        Ok(k) => k,
        Err(e) => return (StatusCode::BAD_REQUEST, e).into_response(),
    };
    if q.cams.as_deref().is_some_and(|c| json_names(c, 200).is_none()) {
        return (StatusCode::BAD_REQUEST, "cams must be a JSON array of camera names").into_response();
    }
    // One page at most this big (the web app asks for up to 500; a keyset page at most 500).
    let max = if keyset.is_some() { EVENTS_KEYSET_MAX } else { EVENTS_PAGE_MAX };
    let q = EventQuery { camera: q.camera.filter(|c| !c.is_empty()), limit: q.limit.min(max), offset: q.offset.min(EVENTS_OFFSET_MAX), ..q };
    let hide = if q.all { Vec::new() } else { engine.hide_unconfirmed_cameras() };
    let Some(mut query) = event_db_query(&q, &access, visible_names(&engine, &access), hide, q.limit) else {
        return Json(serde_json::json!({ "events": [] })).into_response();
    };
    if keyset.is_some() {
        // (The cursor says where the page starts.)
        query.offset = 0;
        query.keyset = keyset;
    }
    let latest = q.latest_per_camera;
    if latest {
        // The walk reads every event of the stretch, so it is kept to a month.
        let now = chrono::Utc::now().timestamp();
        let from = q.since.unwrap_or(now - 86_400).max(now - 31 * 86_400);
        query.since = Some(from);
        query.start_from = Some(from);
        query.offset = 0;
    }
    let e = engine.clone();
    let out = tokio::task::spawn_blocking(move || {
        let evs = if latest { e.db.latest_event_per_camera(&query, LATEST_CAMERAS_MAX) } else { e.db.query_events(&query) };
        let evs = evs.unwrap_or_else(|err| {
            tracing::warn!("event query failed: {err:#}");
            Vec::new()
        });
        let ids: Vec<String> = evs.iter().map(|ev| ev.id.clone()).collect();
        let reviews = e.db.event_reviews(&ids).unwrap_or_default();
        let from_card = e.db.events_from_card(&ids).unwrap_or_default();
        evs.into_iter()
            .map(|ev| {
                let r = reviews.get(&ev.id).cloned();
                let card = from_card.contains(&ev.id);
                let mut j = serde_json::to_value(ev.public()).unwrap_or_default();
                if let Some(o) = j.as_object_mut() {
                    o.insert("review".into(), r.as_ref().map(|r| r.0.clone()).into());
                    o.insert("reviewed_at".into(), r.map(|r| r.1).into());
                    // Imported later from a battery camera's own card.
                    if card {
                        o.insert("from_card".into(), true.into());
                    }
                }
                j
            })
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();
    Json(serde_json::json!({ "events": out })).into_response()
}

const EVENTS_PAGE_MAX: usize = 2000;
/// Most events one keyset page (`after` / `before`) holds.
const EVENTS_KEYSET_MAX: usize = 500;
/// Most cameras one `latest_per_camera` answer holds.
const LATEST_CAMERAS_MAX: usize = 500;
const EVENTS_OFFSET_MAX: usize = 1_000_000;

#[derive(serde::Deserialize)]
struct MarksQuery {
    since: i64,
    until: i64,
    /// Camera names, comma separated (the cameras the timeline shows).
    #[serde(default)]
    cameras: String,
    /// Seconds per slot for a zoomed-out view: alerts of one camera and kind
    /// in one slot come as one mark with a count. 0: every alert.
    #[serde(default)]
    bucket: i64,
}

/// Most alert marks one timeline request returns (newest first).
const MARKS_MAX: usize = 20_000;

/// The timeline's alert kinds (as livetl.js draws them): 0 person, 1
/// vehicle, 2 animal, 3 anything else.
fn mark_kind(objects: &[String]) -> u8 {
    const VEH: &[&str] = &["car", "truck", "bus", "motorcycle", "bicycle", "vehicle", "van", "bike", "motorbike", "suv"];
    const ANI: &[&str] = &["dog", "cat", "bird", "animal", "pet", "horse", "cow", "sheep", "bear", "fox", "deer", "squirrel", "rabbit", "raccoon", "coyote"];
    let low: Vec<String> = objects.iter().map(|o| o.to_lowercase()).collect();
    // Package and face alerts group on their own, like the timeline's markers.
    if low.iter().any(|o| o.starts_with("package")) {
        4
    } else if low.iter().any(|o| o == "face" || o.ends_with(" face")) {
        5
    } else if low.iter().any(|o| matches!(o.as_str(), "person" | "people" | "human" | "pedestrian")) {
        0
    } else if low.iter().any(|o| VEH.contains(&o.as_str())) {
        1
    } else if low.iter().any(|o| ANI.contains(&o.as_str())) {
        2
    } else {
        3
    }
}

/// `GET /api/timeline/events?since&until&cameras=A,B[&bucket=S]` → the
/// timeline's alert marks, compact: `{cameras: [names], rows: [[id, camera
/// index, start, end, objects, has picture, count]], more}`. With a bucket,
/// one row per camera, kind and slot (id and picture of its earliest alert),
/// so a view of weeks of busy cameras stays small.
async fn timeline_events(
    State(engine): State<Arc<Engine>>,
    axum::Extension(access): axum::Extension<Access>,
    Query(q): Query<MarksQuery>,
) -> Json<serde_json::Value> {
    let names: Vec<String> = q.cameras.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty() && access.can_name(s)).take(200).collect();
    if names.is_empty() {
        return Json(serde_json::json!({ "cameras": [], "rows": [], "more": false }));
    }
    let query = crate::db::EventQuery {
        since: Some(q.since),
        until: Some(q.until),
        hide_unconfirmed: engine.hide_unconfirmed_cameras(),
        cameras: names,
        ..Default::default()
    };
    let bucket = q.bucket.clamp(0, 86_400 * 7);
    let e = engine.clone();
    let out = tokio::task::spawn_blocking(move || {
        let mut cams: Vec<String> = Vec::new();
        let mut rows: Vec<serde_json::Value> = Vec::new();
        let mut more = false;
        // (camera index, slot, kind) -> (id, start, end, objects, picture, count)
        type Slot = (String, i64, i64, Vec<String>, bool, u64);
        let mut slots: std::collections::HashMap<(usize, i64, u8), Slot> = std::collections::HashMap::new();
        let res = e.db.each_event_mark(&query, |id, camera, start, end, objects, thumb| {
            if bucket == 0 && rows.len() >= MARKS_MAX {
                more = true;
                return;
            }
            let ci = match cams.iter().position(|c| *c == camera) {
                Some(i) => i,
                None => {
                    cams.push(camera);
                    cams.len() - 1
                }
            };
            let objs: Vec<String> = serde_json::from_str(&objects).unwrap_or_default();
            if bucket == 0 {
                rows.push(serde_json::json!([id, ci, start, end, objs, thumb, 1]));
                return;
            }
            let key = (ci, start.div_euclid(bucket), mark_kind(&objs));
            let s = slots.entry(key).or_insert_with(|| (id.clone(), start, end, Vec::new(), thumb, 0));
            // Newest first: the last one seen is the earliest.
            if start <= s.1 {
                s.0 = id;
                s.1 = start;
                s.4 = thumb;
            }
            s.2 = s.2.max(end);
            s.5 += 1;
            for o in objs {
                if s.3.len() < 6 && !s.3.contains(&o) {
                    s.3.push(o);
                }
            }
        });
        if let Err(err) = res {
            tracing::warn!("timeline alert marks: {err:#}");
        }
        for ((ci, _, _), (id, start, end, objs, thumb, n)) in slots {
            rows.push(serde_json::json!([id, ci, start, end, objs, thumb, n]));
        }
        serde_json::json!({ "cameras": cams, "rows": rows, "more": more })
    })
    .await
    .unwrap_or_else(|_| serde_json::json!({ "cameras": [], "rows": [], "more": false }));
    Json(out)
}

/// `GET /api/events/:id`: one event (as the list shows it), so a page that was
/// told of an alert can learn when the event ended. The camera check is made
/// for every /events/:id route before the handler runs.
async fn event_one(State(engine): State<Arc<Engine>>, axum::Extension(access): axum::Extension<Access>, AxPath(id): AxPath<String>) -> Response {
    if !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return (StatusCode::BAD_REQUEST, "bad event id").into_response();
    }
    let found = tokio::task::spawn_blocking(move || engine.db.get_event(&id)).await;
    match found {
        // (The route's camera check goes by the id's camera part; the event's own
        // camera decides too, in case an old id no longer matches its camera.)
        Ok(Ok(Some(ev))) if !access.can_name(&ev.camera) => (StatusCode::NOT_FOUND, "no such event").into_response(),
        Ok(Ok(Some(ev))) => Json(serde_json::to_value(ev.public()).unwrap_or_default()).into_response(),
        Ok(Ok(None)) => (StatusCode::NOT_FOUND, "no such event").into_response(),
        _ => (StatusCode::INTERNAL_SERVER_ERROR, "could not read the event").into_response(),
    }
}

/// `DELETE /api/events/:id` (admins, and operators with the delete_events
/// right for their cameras; a device token only with control rights, and
/// only while its account has that right): deletes one event with its picture, a saved clip and its AI
/// review (engine::event_delete). Recordings and copies made to another
/// folder stay. 404: no such event, or one of a camera the caller may not
/// see (the route's camera check comes first, see `camera_allowed`);
/// 409: it is kept ("Keep forever", `code` "kept"), or it ended under a
/// minute ago (`code` "finishing"). Files that could not be removed are
/// named (no paths) in `files_left`; the row is deleted all the same.
async fn delete_event(
    State(engine): State<Arc<Engine>>,
    axum::Extension(access): axum::Extension<Access>,
    axum::Extension(caller): axum::Extension<Caller>,
    role: Option<axum::Extension<Role>>,
    req_parts: axum::http::request::Parts,
    AxPath(id): AxPath<String>,
) -> Response {
    // (The sign-in layer lets only admins and operators with the delete_events right
    // through; this holds should that change.)
    if !role.as_ref().is_some_and(|r| r.0.may(Perm::DeleteEvents)) {
        return (StatusCode::FORBIDDEN, Json(serde_json::json!({ "error": "admin or operator (delete_events) access required" }))).into_response();
    }
    if !crate::engine::event_delete::good_event_id(&id) {
        return (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": "bad event id" }))).into_response();
    }
    let ip = req_parts.extensions.get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0.ip().to_string()).unwrap_or_default();
    // (All of it on the blocking thread, the audit line too: it runs to its
    // end even when the caller hangs up and this handler is dropped.)
    let (e, id2, user) = (engine.clone(), id.clone(), caller.0.clone());
    let operator = role.as_ref().is_some_and(|r| r.0.is_operator());
    let done = tokio::task::spawn_blocking(move || {
        let r = delete_event_now(&e, &access, &id2, &user, &ip);
        // (An operator deleting: admins hear of it, as of their other changes.)
        if let (true, Ok(crate::engine::event_delete::Deleted::Done { ev, .. })) = (operator, &r) {
            tell_operator_delete(&e, &user, ev);
        }
        r
    })
    .await;
    use crate::engine::event_delete::Deleted;
    match done {
        Ok(Ok(Deleted::Done { ev, files_left })) => {
            Json(serde_json::json!({ "result": "deleted", "id": ev.id, "files_left": files_left })).into_response()
        }
        Ok(Ok(Deleted::NotFound)) => (StatusCode::NOT_FOUND, Json(serde_json::json!({ "error": "no such event" }))).into_response(),
        Ok(Ok(Deleted::Protected)) => (StatusCode::CONFLICT, Json(serde_json::json!({ "error": "this event is kept (Keep forever): stop keeping it first, then delete it", "code": "kept" }))).into_response(),
        Ok(Ok(Deleted::Finishing)) => {
            (StatusCode::CONFLICT, Json(serde_json::json!({ "error": "this event is still being finished: try again in a minute", "code": "finishing" }))).into_response()
        }
        Ok(Err(e)) => internal_error("event delete", &e),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "could not delete the event").into_response(),
    }
}

/// Tell admins an operator deleted an event: the first at once, more by the
/// same operator gathered into one message every few minutes.
fn tell_operator_delete(engine: &Arc<Engine>, user: &str, ev: &crate::engine::Event) {
    let when = chrono::DateTime::from_timestamp(ev.start, 0).map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M:%S").to_string()).unwrap_or_default();
    // (Seconds and the id: a burst of deletes still reads one line per event.)
    let what = format!("{} at {when} ({})", ev.camera, ev.id);
    let u = user.to_string();
    crate::account_http::tell_gathered(
        engine,
        format!("operator-delete:{user}"),
        what.clone(),
        OPERATOR_NOTE_WINDOW,
        (format!("event deleted by operator {user}"), format!("{user} deleted the event of {what}. Every event an operator deletes is reported; to stop it, turn off the Delete events right in Users.")),
        move |items, n| (format!("more events deleted by operator {u}"), format!("{u} deleted {n} more event(s) in the last minutes: {items}")),
    );
}

/// The work of `DELETE /api/events/:id` (on a blocking thread): the event
/// goes, and the moment its row is gone (before its files are removed) the
/// deletion is logged and written to the audit log.
fn delete_event_now(engine: &Engine, access: &Access, id: &str, user: &str, ip: &str) -> anyhow::Result<crate::engine::event_delete::Deleted> {
    let done = engine.delete_event_by_hand(id, &|cam| access.can_name(cam), &|ev| {
        let when = |t: i64| chrono::DateTime::from_timestamp(t, 0).map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M:%S").to_string()).unwrap_or_default();
        let detail = format!("{} ({}, {} to {})", ev.id, ev.camera, when(ev.start), when(ev.end));
        tracing::info!("event deleted by {user}: {detail}");
        if let Err(e) = engine.db.insert_audit(user, ip, "event deleted", &detail, 200) {
            tracing::warn!("event deleted by {user}: {detail}; the audit log could not be written: {e:#}");
        }
    })?;
    // (A second audit line names what could not be removed; on this thread too.)
    if let crate::engine::event_delete::Deleted::Done { ev, files_left } = &done {
        if !files_left.is_empty() {
            let detail = format!("{}: files left: {}", ev.id, files_left.join(", "));
            if let Err(e) = engine.db.insert_audit(user, ip, "event deleted, files left", &detail, 200) {
                tracing::warn!("{detail}; the audit log could not be written: {e:#}");
            }
        }
    }
    Ok(done)
}

async fn event_thumb(
    State(engine): State<Arc<Engine>>,
    AxPath(id): AxPath<String>,
) -> Response {
    if !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return (StatusCode::BAD_REQUEST, "bad event id").into_response();
    }
    let path = engine.data_dir.join("thumbs").join(format!("{id}.jpg"));
    let read = tokio::task::spawn_blocking(move || std::fs::read(&path)).await.unwrap_or_else(|_| Err(std::io::Error::other("task")));
    match read {
        Ok(bytes) => Response::builder()
            .header(header::CONTENT_TYPE, "image/jpeg")
            .header(header::CACHE_CONTROL, "no-cache")
            .body(Body::from(bytes))
            .unwrap(),
        Err(_) => (StatusCode::NOT_FOUND, "no thumbnail").into_response(),
    }
}

async fn seek_at(
    State(engine): State<Arc<Engine>>,
    Query(q): Query<SeekQ>,
) -> Json<serde_json::Value> {
    let name = q.camera.unwrap_or_default();
    let at = q.at.unwrap_or(0);
    Json(engine.seek(&name, at))
}

#[derive(serde::Deserialize)]
struct SeekQ {
    #[serde(default)]
    pub camera: Option<String>,
    #[serde(default)]
    pub at: Option<i64>,
}

#[derive(serde::Deserialize)]
struct ProtectReq {
    #[serde(default = "yes")]
    pub protect: bool,
}
fn yes() -> bool { true }

async fn protect_event(
    State(engine): State<Arc<Engine>>,
    AxPath(id): AxPath<String>,
    Json(req): Json<ProtectReq>,
) -> Response {
    // (Too many clips waiting to be saved: nothing changes; try again later.)
    if req.protect && engine.clip_saves_full() {
        return (StatusCode::SERVICE_UNAVAILABLE, Json(serde_json::json!({ "id": id, "error": "too many kept clips are waiting to be saved: try again in a few minutes" }))).into_response();
    }
    let ok = engine.set_protect(&id, req.protect);
    Json(serde_json::json!({ "id": id, "protect": req.protect, "found": ok })).into_response()
}

#[derive(serde::Deserialize)]
struct ReviewReq {
    /// "false_alarm" | "ok"; null clears the verdict.
    #[serde(default)]
    verdict: Option<String>,
    /// With "false_alarm": "not a <label>" ("person", "car" ...): the boxes
    /// of that kind that sat still in the event are remembered as not real.
    #[serde(default)]
    label: Option<String>,
}

/// `POST /api/events/:id/review {"verdict": "false_alarm"|"ok"|null, "label"?: "person"}`.
/// Like protecting, a change: admins only (the sign-in layer). The camera
/// check for limited callers is done before this handler runs, by the
/// `camera_allowed` middleware (`events/<id>/...` paths: the id names its camera).
/// "false_alarm" with a label also remembers the event's boxes of that kind
/// that sat still as not real on its camera (engine::spots): the same thing
/// in the same spot does not alert again for 30 days, unless it moves.
/// Without a label nothing is remembered. Any other verdict takes it back.
async fn review_event(
    State(engine): State<Arc<Engine>>,
    axum::Extension(caller): axum::Extension<Caller>,
    role: Option<axum::Extension<Role>>,
    req_parts: axum::http::request::Parts,
    AxPath(id): AxPath<String>,
    Json(req): Json<ReviewReq>,
) -> Response {
    let verdict = req.verdict.as_deref().map(|v| v.trim().to_ascii_lowercase()).filter(|v| !v.is_empty());
    if verdict.as_deref().is_some_and(|v| v != "false_alarm" && v != "ok") {
        return (StatusCode::BAD_REQUEST, "verdict must be false_alarm, ok or null").into_response();
    }
    let label = req.label.as_deref().map(|l| l.trim().to_ascii_lowercase()).filter(|l| !l.is_empty());
    if label.as_deref().is_some_and(|l| l.len() > 40 || !l.chars().all(|c| c.is_ascii_alphanumeric() || c == ' ' || c == '-' || c == '_')) {
        return (StatusCode::BAD_REQUEST, "label must be an object name, like person or car").into_response();
    }
    let ip = req_parts.extensions.get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0.ip().to_string()).unwrap_or_default();
    let now = chrono::Utc::now().timestamp();
    let e = engine.clone();
    let (id2, v2) = (id.clone(), verdict.clone());
    let found = tokio::task::spawn_blocking(move || -> anyhow::Result<Option<Option<crate::engine::spots::Marked>>> {
        if !e.db.set_event_review(&id2, v2.as_deref(), now)? {
            return Ok(None);
        }
        // (Not a reason to fail the verdict: it is saved.)
        // Only "not a <label>" remembers anything: a plain "not a real
        // alert" says nothing about which box was wrong.
        let marked = match (v2.as_deref(), label.as_deref()) {
            (Some("false_alarm"), Some(l)) => e.mark_not_real(&id2, l).unwrap_or_else(|x| {
                tracing::warn!("could not remember the spots of {id2}: {x:#}");
                None
            }),
            (Some("false_alarm"), None) => None,
            _ => {
                let _ = e.unmark_not_real(&id2);
                None
            }
        };
        if let Some(m) = marked.as_ref().filter(|m| m.spots > 0) {
            let _ = e.db.insert_audit(&caller.0, &ip, &format!("marked not a {}: {} spot{} remembered for 30 days", m.label, m.spots, if m.spots == 1 { "" } else { "s" }), &format!("{} ({id2})", m.camera), 200);
            // (An operator muting a spot: admins hear of it.)
            if role.as_ref().is_some_and(|r| r.0.is_operator()) {
                tell_operator_change(&e, &caller.0, &m.camera, &format!("marked an event of {} \"not a {}\" ({id2}): a {} in the same spot{} will not alert for 30 days unless it moves", m.camera, m.label, m.label, if m.spots == 1 { "" } else { "s" }));
            }
        }
        Ok(Some(marked))
    })
    .await;
    match found {
        Ok(Ok(Some(marked))) => Json(serde_json::json!({ "id": id, "review": verdict, "reviewed_at": verdict.as_ref().map(|_| now), "found": true, "marked": marked })).into_response(),
        Ok(Ok(None)) => (StatusCode::NOT_FOUND, Json(serde_json::json!({ "id": id, "found": false }))).into_response(),
        _ => (StatusCode::INTERNAL_SERVER_ERROR, "could not save the review").into_response(),
    }
}

#[derive(serde::Serialize)]
struct ClipEntry {
    id: String,
    camera: String,
    start: i64,
    size: u64,
}

async fn list_clips(State(engine): State<Arc<Engine>>, axum::Extension(access): axum::Extension<Access>) -> Json<serde_json::Value> {
    // Every event with video: a saved file, or recordings it plays from.
    let q = crate::db::EventQuery { limit: 500, ..Default::default() };
    let events = engine.db.query_events(&q).unwrap_or_default();
    let cfg = engine.config.lock().unwrap().clone();
    let mut clips = Vec::new();
    for ev in events.into_iter().filter(|e| e.clip.is_some() && access.can_name(&e.camera)) {
        let m = cfg.motion_for(&ev.camera);
        let (pre, post) = (m.pre_roll as i64, m.post_roll as i64);
        let file = engine.clip_file_path(&ev.id);
        let size = match std::fs::metadata(&file) {
            Ok(m) => m.len(),
            // Estimate from the recordings covering the event.
            Err(_) => engine
                .db
                .segments_overlapping(&crate::config::slug(&ev.camera), (ev.start - pre) * 1000, (ev.end + post) * 1000)
                .map(|v| {
                    // Each overlapping segment contributes the share of its
                    // bytes that falls inside the clip window.
                    let (from, to) = ((ev.start - pre) * 1000, (ev.end + post) * 1000);
                    v.iter()
                        .map(|r| {
                            let span = (r.end_ms - r.start_ms).max(1);
                            let inside = (r.end_ms.min(to) - r.start_ms.max(from)).max(0);
                            (r.bytes.max(0) as u64) * inside as u64 / span as u64
                        })
                        .sum()
                })
                .unwrap_or(0),
        };
        clips.push(ClipEntry { id: ev.id, camera: ev.camera, start: ev.start, size });
    }
    clips.sort_by(|a, b| b.start.cmp(&a.start));
    Json(serde_json::json!({ "clips": clips }))
}

/// A saved clip file made from recordings ffmpeg copied from an HEVC camera
/// says hev1, which Apple's players refuse: relabeled hvc1 in place before
/// it is served (once per file and size while this runs).
async fn hvc1_saved_clip(path: &std::path::Path) {
    use std::collections::HashSet;
    use std::sync::{Mutex, OnceLock};
    static DONE: OnceLock<Mutex<HashSet<(std::path::PathBuf, u64)>>> = OnceLock::new();
    let Ok(meta) = tokio::fs::metadata(path).await else { return };
    let key = (path.to_path_buf(), meta.len());
    let done = DONE.get_or_init(Default::default);
    if done.lock().unwrap().contains(&key) {
        return;
    }
    let p = path.to_path_buf();
    // (A file that cannot be changed, a read-only folder, is not tried again either.)
    if tokio::task::spawn_blocking(move || crate::ingest::mp4read::hev1_file_to_hvc1(&p)).await.is_ok() {
        let mut d = done.lock().unwrap();
        if d.len() > 10_000 {
            d.clear();
        }
        d.insert(key);
    }
}

/// The share of the recordings' drive kept free (storage settings).
fn min_free_pct(engine: &Engine) -> u64 {
    engine.config.lock().unwrap().storage.min_free_pct()
}

/// A player of Apple's (iPhone and iPad apps, Safari, QuickTime): they all
/// play through AVFoundation, which asks for media as `AppleCoreMedia`, or
/// WebKit on its own (every browser on iPhone, and Safari).
fn apple_player(h: &axum::http::HeaderMap) -> bool {
    let ua = h.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or("");
    ua.contains("AppleCoreMedia") || (ua.contains("AppleWebKit") && !["Chrome/", "Chromium/", "Edg/", "Android", "OPR/"].iter().any(|x| ua.contains(x)))
}

/// A saved clip file served as it is (ServeFile: byte ranges, If-Range,
/// HEAD), HEVC labeled hvc1 (see [`hvc1_saved_clip`]); with `fix` (Apple's
/// players, and every download) with FLAC sound marked one block size, in
/// the bytes sent only (see
/// [`crate::ingest::mp4read::flac_file_fixed_block`]). None: no such file.
async fn serve_saved_clip(path: &std::path::Path, req: Request, fix: bool) -> Option<Response> {
    hvc1_saved_clip(path).await;
    let patch = if fix {
        let p = path.to_path_buf();
        tokio::task::spawn_blocking(move || crate::ingest::mp4read::flac_file_fixed_block(&p)).await.ok().and_then(|r| r.ok()).flatten()
    } else {
        None
    };
    let r = tower::ServiceExt::oneshot(ServeFile::new(path), req).await.ok()?.into_response();
    Some(match patch {
        Some((at, bytes)) => patched_body(r, at, bytes),
        None => r,
    })
}

/// `r` (a file's bytes: all of them, or the range its Content-Range says)
/// with the bytes at file offset `at` replaced by `bytes` as they go out.
fn patched_body(r: Response, at: u64, bytes: [u8; 4]) -> Response {
    let start = match r.status() {
        StatusCode::OK => 0,
        StatusCode::PARTIAL_CONTENT => {
            // "bytes a-b/total"
            let Some(a) = r.headers().get(header::CONTENT_RANGE).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("bytes ")).and_then(|v| v.split('-').next()).and_then(|v| v.trim().parse::<u64>().ok()) else {
                return r;
            };
            a
        }
        _ => return r,
    };
    let (parts, body) = r.into_parts();
    let mut pos = start;
    let stream = futures::StreamExt::map(body.into_data_stream(), move |chunk| {
        chunk.map(|c| {
            let s = pos;
            let e = pos + c.len() as u64;
            pos = e;
            if at + bytes.len() as u64 <= s || at >= e {
                return c;
            }
            let mut v = c.to_vec();
            for (k, b) in bytes.iter().enumerate() {
                let p = at + k as u64;
                if p >= s && p < e {
                    v[(p - s) as usize] = *b;
                }
            }
            axum::body::Bytes::from(v)
        })
    });
    Response::from_parts(parts, Body::from_stream(stream))
}

async fn clip_file(
    State(engine): State<Arc<Engine>>,
    AxPath(id): AxPath<String>,
    Query(dl): Query<DownloadQ>,
    caller: Option<axum::Extension<Caller>>,
    req: Request,
) -> Response {
    if !id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return (StatusCode::BAD_REQUEST, "bad clip id").into_response();
    }
    let path = engine.clip_file_path(&id);
    let download = dl.download == "1" || dl.download == "true";
    let caps = match caps_of(&dl.caps, download) {
        Ok(c) => c,
        Err(r) => return r,
    };
    // The event's camera, and where a saved clip file starts (the start
    // saved beside it).
    let looked = {
        let (e, i) = (engine.clone(), id.clone());
        tokio::task::spawn_blocking(move || {
            let ev = e.db.get_event(&i)?;
            Ok::<_, anyhow::Error>(ev.map(|ev| {
                let (a, _) = e.clip_span_ms(&ev);
                (ev.camera, a)
            }))
        })
        .await
    };
    let (camera, file_start_ms) = match looked {
        Ok(Ok(Some(v))) => v,
        Ok(Ok(None)) => return (StatusCode::NOT_FOUND, "clip not found").into_response(),
        Ok(Err(e)) => return internal_error("clip", &e),
        Err(_) => return (StatusCode::INTERNAL_SERVER_ERROR, "clip error").into_response(),
    };
    let file_start_ms = Some(file_start_ms);
    let user = caller.as_ref().map(|c| c.0 .0.clone()).unwrap_or_default();
    if download {
        let opts = crate::transcode::http::DownloadOpts { text: burn_text_cfg(&engine, &camera, &dl.burn_text) };
        if opts.burns() {
            return crate::transcode::http::download_event(engine.clone(), id, user, opts).await;
        }
    }
    if caps.is_some() || (dl.info == "1" && !download) {
        // What the player decodes: untouched when the clip fits, else
        // transcoded (from `start` ms into it). info=1: what, as JSON.
        let src = crate::transcode::http::ClipSrc::Event { id: id.clone(), offset: dl.start.unwrap_or(0).max(0) };
        let ask = ask_of(&req);
        return match crate::transcode::http::handle(engine.clone(), src, caps, dl.info == "1", ask, dl.quality == "low", user, apple_player(req.headers())).await {
            crate::transcode::http::Outcome::Done(r) => r,
            crate::transcode::http::Outcome::Untouched { low, headers } => {
                let r = if low || !path.is_file() {
                    virtual_clip_response(engine, id, false, low, req).await
                } else {
                    let apple = apple_player(req.headers());
                    match serve_saved_clip(&path, req, apple).await {
                        Some(mut r) => {
                            r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("video/mp4"));
                            r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
                            r
                        }
                        None => (StatusCode::NOT_FOUND, "clip not found").into_response(),
                    }
                };
                with_headers(r, headers)
            }
        };
    }
    if !path.is_file() {
        // No saved file: assemble the event's video from the recordings.
        return virtual_clip_response(engine, id, download, dl.quality == "low", req).await;
    }
    if download {
        // FLAC sound: converted to AAC (QuickTime and Windows' players do not play FLAC).
        let mut hs = vec![("content-disposition".to_string(), format!("attachment; filename=\"{id}.mp4\""))];
        hs.extend(file_start_ms.map(|ms| ("x-clip-start-ms".to_string(), ms.to_string())));
        hvc1_saved_clip(&path).await;
        if let Some(r) = crate::transcode::aac::download(engine.data_dir.clone(), min_free_pct(&engine), crate::transcode::aac::Src::File(path.clone()), format!("clip {id}"), hs, crate::transcode::aac::Ask::of(req.method(), req.headers())).await {
            return r;
        }
    }
    let fix = download || apple_player(req.headers());
    let Some(mut resp) = serve_saved_clip(&path, req, fix).await else {
        return (StatusCode::NOT_FOUND, "clip not found").into_response();
    };
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("video/mp4"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    // The clip's first picture (epoch ms): players draw the camera's text with the right time.
    if let Some(v) = file_start_ms.and_then(|ms| HeaderValue::from_str(&ms.to_string()).ok()) {
        h.insert(header::HeaderName::from_static("x-clip-start-ms"), v);
    }
    if dl.download == "1" || dl.download == "true" {
        // "Save" button in the dashboard: force a file download.
        if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{}.mp4\"", id)) {
            h.insert(header::CONTENT_DISPOSITION, v);
        }
    }
    resp
}

/// Parse a single `Range: bytes=...` header into an inclusive (start, end).
/// Err(()) = unsatisfiable.
fn parse_range(h: &str, len: u64) -> Option<Result<(u64, u64), ()>> {
    let spec = h.trim().strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None; // multiple ranges: answer with the whole body
    }
    let (a, b) = spec.split_once('-')?;
    let (a, b) = (a.trim(), b.trim());
    let r = if a.is_empty() {
        // Suffix: the last N bytes.
        let n: u64 = b.parse().ok()?;
        if n == 0 || len == 0 {
            return Some(Err(()));
        }
        (len.saturating_sub(n), len - 1)
    } else {
        let start: u64 = a.parse().ok()?;
        if start >= len {
            return Some(Err(()));
        }
        // Open-ended: everything to the end (streamed in pieces as it is
        // read). Capping it made Android's player (ExoPlayer) stop at the
        // cap: it takes the answer's length as the rest of the file.
        let end = if b.is_empty() {
            len - 1
        } else {
            b.parse::<u64>().ok()?.min(len - 1)
        };
        if end < start {
            return Some(Err(()));
        }
        (start, end)
    };
    Some(Ok(r))
}

async fn virtual_clip_response(engine: Arc<Engine>, id: String, download: bool, small: bool, req: Request) -> Response {
    let engine2 = engine.clone();
    let built = tokio::task::spawn_blocking(move || -> anyhow::Result<Option<(crate::ingest::splice::VirtualClip, String)>> {
        let Some(ev) = engine.db.get_event(&id)? else { return Ok(None) };
        let Some(c) = engine.virtual_clip_q(&ev, small)? else { return Ok(None) };
        // A download carries the time as a subtitle track (no conversion).
        let c = if download {
            match c.clone().for_download(None, &ev.camera, &crate::transcode::burn::clock) {
                Ok(d) => d,
                Err(e) => {
                    tracing::warn!("clip {id}: no time subtitles: {e:#}");
                    c
                }
            }
        } else {
            c
        };
        Ok(Some((c, id)))
    })
    .await;
    match built {
        Ok(Ok(Some((clip, id)))) => {
            // The clip's first picture and end (epoch ms), as /api/playback sends them.
            let extra = vec![("x-clip-start-ms", clip.start_ms.to_string()), ("x-clip-end-ms", clip.end_ms.to_string()), ("x-clip-sub", (clip.sub as u8).to_string())];
            serve_clip(&engine2, clip, format!("{id}.mp4"), extra, download, req).await
        }
        Ok(Ok(None)) => (StatusCode::NOT_FOUND, "clip not found").into_response(),
        Ok(Err(e)) => internal_error("clip", &e),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "clip error").into_response(),
    }
}

/// Serve an assembled clip with Range/206 and HEAD support. A download
/// whose sound is FLAC is converted to AAC (see [`crate::transcode::aac`]).
async fn serve_clip(
    engine: &Arc<Engine>,
    clip: crate::ingest::splice::VirtualClip,
    filename: String,
    extra_headers: Vec<(&'static str, String)>,
    download: bool,
    req: Request,
) -> Response {
    if download {
        let mut hs = vec![("content-disposition".to_string(), format!("attachment; filename=\"{filename}\""))];
        hs.extend(extra_headers.iter().map(|(k, v)| (k.to_string(), v.clone())));
        if let Some(r) = crate::transcode::aac::download(engine.data_dir.clone(), min_free_pct(engine), crate::transcode::aac::Src::Clip(clip.clone()), filename.clone(), hs, crate::transcode::aac::Ask::of(req.method(), req.headers())).await {
            return r;
        }
    }
    // Apple's players, and every download: a plain MP4 of the same media
    // (made once per clip: it reads every fragment's header), FLAC marked
    // one block size (QuickTime drops the sound otherwise, and stops).
    let clip = if download || apple_player(req.headers()) {
        let keep = clip.clone();
        tokio::task::spawn_blocking(move || clip.for_apple()).await.unwrap_or(keep)
    } else {
        clip
    };
    let range = req.headers().get(header::RANGE).and_then(|v| v.to_str().ok()).map(|s| s.to_string());
    let head = req.method() == axum::http::Method::HEAD;
    let len = clip.len();
    let mut b = Response::builder()
        .header(header::CONTENT_TYPE, "video/mp4")
        .header(header::CACHE_CONTROL, "no-cache")
        .header(header::ACCEPT_RANGES, "bytes");
    if download {
        b = b.header(header::CONTENT_DISPOSITION, format!("attachment; filename=\"{filename}\""));
    }
    for (k, v) in extra_headers {
        b = b.header(k, v);
    }
    let (status, start, end) = match range.as_deref().and_then(|r| parse_range(r, len)) {
        Some(Err(())) => {
            return Response::builder()
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{len}"))
                .body(Body::empty())
                .unwrap();
        }
        Some(Ok((s, e))) => {
            b = b.header(header::CONTENT_RANGE, format!("bytes {s}-{e}/{len}"));
            (StatusCode::PARTIAL_CONTENT, s, e + 1)
        }
        None => (StatusCode::OK, 0, len),
    };
    b = b.status(status).header(header::CONTENT_LENGTH, end - start);
    if head {
        return b.body(Body::empty()).unwrap();
    }
    // Streamed in small pieces as they are read: the player gets the first
    // bytes at once instead of after the whole range (up to 8 MB of 4K video
    // from a hard disk took seconds) has been read.
    const PIECE: u64 = 256 * 1024;
    let clip = Arc::new(clip);
    let first = {
        let c = clip.clone();
        let to = (start + PIECE).min(end);
        match tokio::task::spawn_blocking(move || c.read_range(start, to)).await {
            Ok(Ok(bytes)) => (bytes, to),
            _ => return (StatusCode::INTERNAL_SERVER_ERROR, "could not read recordings").into_response(),
        }
    };
    let rest = futures::stream::unfold((clip, first.1), move |(clip, pos)| async move {
        if pos >= end {
            return None;
        }
        let to = (pos + PIECE).min(end);
        let c = clip.clone();
        match tokio::task::spawn_blocking(move || c.read_range(pos, to)).await {
            Ok(Ok(bytes)) => Some((Ok::<_, std::io::Error>(bytes), (clip, to))),
            Ok(Err(e)) => Some((Err(e), (clip, end))),
            Err(_) => Some((Err(std::io::Error::other("read failed")), (clip, end))),
        }
    });
    let body = futures::StreamExt::chain(futures::stream::once(async move { Ok::<_, std::io::Error>(first.0) }), rest);
    b.body(Body::from_stream(body)).unwrap()
}

#[derive(serde::Deserialize)]
struct RecordingsQ {
    camera: Option<String>,
    from: Option<i64>,
    to: Option<i64>,
}

async fn recordings(
    State(engine): State<Arc<Engine>>,
    axum::Extension(access): axum::Extension<Access>,
    Query(q): Query<RecordingsQ>,
) -> Response {
    let (from, to) = (q.from.unwrap_or(0), q.to.unwrap_or(i64::MAX));
    let res = tokio::task::spawn_blocking(move || -> anyhow::Result<serde_json::Value> {
        match q.camera {
            Some(name) => Ok(serde_json::to_value(engine.recording_coverage(&name, from, to)?)?),
            None => {
                let cams = engine
                    .camera_names()
                    .iter()
                    .filter(|n| access.can_name(n))
                    .map(|n| engine.recording_coverage(n, from, to))
                    .collect::<anyhow::Result<Vec<_>>>()?;
                Ok(serde_json::json!({ "cameras": cams }))
            }
        }
    })
    .await;
    match res {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => internal_error("recordings", &e),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "recordings error").into_response(),
    }
}

#[derive(serde::Deserialize)]
struct DaysQ {
    /// First millisecond of each day to look at, comma separated (the caller's own days).
    #[serde(default)]
    starts: String,
    /// End of the last day (epoch ms).
    end: i64,
    /// Camera names, comma separated; none: every camera the caller may see.
    #[serde(default)]
    cameras: String,
}

/// `GET /api/recordings/days?starts=ms,ms,..&end=ms[&cameras=A,B]` → which of the
/// caller's days hold recordings and alerts, for a calendar:
/// `{days: [{start, rec, alerts}], oldest}`.
async fn recording_days(
    State(engine): State<Arc<Engine>>,
    axum::Extension(access): axum::Extension<Access>,
    Query(q): Query<DaysQ>,
) -> Response {
    const DAY: i64 = 86_400_000;
    let bad = |m: &'static str| (StatusCode::BAD_REQUEST, m).into_response();
    if q.starts.len() > 62 * 16 || q.cameras.len() > 8192 {
        return bad("too long");
    }
    let parts: Vec<&str> = q.starts.split(',').filter(|s| !s.is_empty()).collect();
    let starts: Vec<i64> = parts.iter().filter_map(|s| s.trim().parse::<i64>().ok()).collect();
    if starts.is_empty() || starts.len() > 62 || starts.len() != parts.len() {
        return bad("starts: 1 to 62 millisecond times");
    }
    let limit = chrono::Utc::now().timestamp_millis() + 3 * DAY;
    if starts[0] < 0 || starts[starts.len() - 1] > limit || starts.windows(2).any(|w| w[1] <= w[0] || w[1] - w[0] > 2 * DAY) {
        return bad("starts: rising times, a day or so apart");
    }
    let last = starts[starts.len() - 1];
    if q.end <= last || q.end - last > 2 * DAY {
        return bad("end: after the last start, within two days");
    }
    let wanted: Vec<String> = q.cameras.split(',').map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty() && s.len() <= 200).take(200).collect();
    let names: Vec<(String, String)> = engine
        .camera_names()
        .into_iter()
        .filter(|n| access.can_name(n) && (wanted.is_empty() || wanted.contains(&n.to_lowercase())))
        .map(|n| (crate::config::slug(&n), n))
        .collect();
    let quiet = engine.hide_unconfirmed_cameras();
    let end = q.end;
    let res = tokio::task::spawn_blocking(move || engine.db.recording_days(&starts, end, &names, &quiet).map(|(days, oldest)| (starts, days, oldest))).await;
    match res {
        Ok(Ok((starts, days, oldest))) => Json(serde_json::json!({
            "days": starts.iter().zip(days).map(|(s, (rec, alerts))| serde_json::json!({ "start": s, "rec": rec, "alerts": alerts })).collect::<Vec<_>>(),
            "oldest": oldest,
        }))
        .into_response(),
        Ok(Err(e)) => internal_error("recording days", &e),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "recording days error").into_response(),
    }
}

#[derive(serde::Deserialize)]
struct PlaybackQ {
    camera: Option<String>,
    from: Option<i64>,
    to: Option<i64>,
    at: Option<i64>,
    /// Fast playback: keyframes only, retimed to play this many times faster.
    speed: Option<u32>,
    /// Fast playback: ms each picture shows (100 = 10 a second, the
    /// default; more = fewer pictures, for many cameras at once).
    frame_ms: Option<u32>,
    /// "low": the sub stream wherever it was recorded (data saver).
    #[serde(default)]
    quality: String,
    #[serde(default)]
    download: String,
    /// With download, "1": only say whether the download would work (204), or
    /// why not; nothing is made.
    #[serde(default)]
    check: String,
    /// What the player decodes (see transcode/): transcoded when the
    /// recording does not fit. With download: a file made to fit. Not with
    /// speed or reverse.
    #[serde(default)]
    caps: Option<String>,
    /// Play from this moment (ms; within from..to; a value below `from` is
    /// taken as ms after it).
    #[serde(default)]
    start: Option<i64>,
    /// With caps, "1": what would be sent, as JSON.
    #[serde(default)]
    info: String,
    /// "1": the window played backwards (at most 10 s; see Engine::reverse_clip).
    #[serde(default)]
    reverse: String,
    /// "1": nothing recorded is answered 204 with x-none: 1 instead of 404.
    #[serde(default)]
    quiet: String,
    // (`draws=masks` from players of 0.11.1 is accepted and ignored.)
    /// With download, "1": the camera's text (overlay_text) burned into the
    /// picture (the download is converted).
    #[serde(default)]
    burn_text: String,
}

/// `GET /api/sound/status` (Settings > Smart features > Sounds): sound names on/off, the
/// model download, the names there are.
async fn sound_status(State(engine): State<Arc<Engine>>) -> Json<serde_json::Value> {
    Json(engine.sound_status())
}

/// `GET /api/cameras/:id/sound` (admin): the camera's live sound level and
/// background (dBFS), for tuning its sound trigger. Asking keeps the sound
/// measured for 10 s even while the trigger is off.
async fn sound_meter(
    State(engine): State<Arc<Engine>>,
    axum::Extension(admin): axum::Extension<IsAdmin>,
    AxPath(id): AxPath<usize>,
) -> Response {
    if !admin.0 {
        return (StatusCode::FORBIDDEN, "admin access required").into_response();
    }
    match engine.sound_meter(id) {
        Some(v) => Json(v).into_response(),
        None => (StatusCode::NOT_FOUND, "camera not found").into_response(),
    }
}

async fn smart_status(State(engine): State<Arc<Engine>>) -> Json<serde_json::Value> {
    Json(engine.smart_status())
}

#[derive(serde::Deserialize)]
struct SmartQ {
    q: String,
    #[serde(default)]
    camera: String,
    /// Exact camera names, comma separated: only these (those the account
    /// may not see, or that do not exist, are left out).
    #[serde(default)]
    cameras: String,
    /// Seconds since the epoch, like the events list.
    since: Option<i64>,
    until: Option<i64>,
    limit: Option<usize>,
    /// "plain": rank by likeness alone (for comparing; see Engine::smart_search).
    #[serde(default)]
    mode: String,
    /// Results must stand out at least this far (for tuning).
    min_z: Option<f32>,
}

/// `GET /api/smart/search?q=red truck&camera=&since=&until=`: events whose
/// pictures look like the description, best first.
async fn smart_search(State(engine): State<Arc<Engine>>, axum::Extension(access): axum::Extension<Access>, Query(q): Query<SmartQ>) -> Response {
    if !engine.config.lock().unwrap().smart_search.enabled {
        return (StatusCode::SERVICE_UNAVAILABLE, Json(serde_json::json!({ "error": "smart search is off (an admin turns it on in Settings)" }))).into_response();
    }
    let text = q.q.trim().to_string();
    if text.is_empty() || text.chars().count() > 200 {
        return (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": "describe what to look for (up to 200 letters)" }))).into_response();
    }
    let from = q.since.unwrap_or(0).saturating_mul(1000);
    let to = q.until.map_or(i64::MAX, |u| u.saturating_mul(1000) + 999);
    let limit = q.limit.unwrap_or(60).clamp(1, 300);
    let t0 = std::time::Instant::now();
    // A user limited to some cameras finds only those.
    let allowed = search_cameras(access, &q.cameras);
    match tokio::task::spawn_blocking(move || engine.smart_search(&text, &q.camera, from, to, limit, q.mode == "plain", q.min_z, &allowed)).await {
        Ok(Ok(hits)) => Json(serde_json::json!({ "results": hits, "ms": t0.elapsed().as_millis() as u64 })).into_response(),
        Ok(Err(e)) => {
            tracing::warn!("smart search: {e:#}");
            (StatusCode::SERVICE_UNAVAILABLE, Json(serde_json::json!({ "error": "smart search failed (details are in the server log)" }))).into_response()
        }
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "search error").into_response(),
    }
}

/// Which cameras a search looks at: those the account may see, and with
/// `cameras` (exact names, comma separated; empty: all) only those of them.
fn search_cameras(access: Access, cameras: &str) -> impl Fn(&str) -> bool + Send + 'static {
    let only: std::collections::HashSet<String> = cameras.split(',').map(str::trim).filter(|c| !c.is_empty()).map(String::from).collect();
    move |cam: &str| access.can_name(cam) && (only.is_empty() || only.contains(cam))
}

async fn smart_pic(State(engine): State<Arc<Engine>>, axum::Extension(access): axum::Extension<Access>, AxPath(id): AxPath<i64>) -> Response {
    match tokio::task::spawn_blocking(move || engine.smart_pic(id, &|cam| access.can_name(cam))).await {
        Ok(Ok(Some(b))) => Response::builder().header(header::CONTENT_TYPE, "image/jpeg").header(header::CACHE_CONTROL, "private, max-age=3600").body(Body::from(b)).unwrap(),
        _ => (StatusCode::NOT_FOUND, "no picture").into_response(),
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
mod signal_camera_tests {
    use super::signal_camera;

    #[test]
    fn a_signal_names_its_camera() {
        let cams = vec!["Shed".to_string(), "Side Yard".to_string()];
        assert_eq!(signal_camera("x", Some("Side Yard"), &cams).as_deref(), Some("Side Yard"), "saved wins");
        assert_eq!(signal_camera("Shed motion", Some("Old name"), &cams).as_deref(), Some("Shed"), "a saved camera that is gone does not win");
        assert_eq!(signal_camera("Front door", Some("Old name"), &cams), None);
        assert_eq!(signal_camera("Shed motion", None, &cams).as_deref(), Some("Shed"), "older lane, camera by name");
        assert_eq!(signal_camera("Side Yard input", None, &cams).as_deref(), Some("Side Yard"));
        assert_eq!(signal_camera("Door motion", None, &cams), None, "no such camera");
        assert_eq!(signal_camera("Front door", None, &cams), None, "a user's signal");
    }
}

#[cfg(test)]
mod smart_search_tests {
    use super::{search_cameras, Access};

    #[test]
    fn cameras_narrow_a_search_to_those_the_account_may_see() {
        let limited = Access(Some(["porch", "garage"].iter().map(|s| s.to_string()).collect()));
        // No list: every camera the account may see.
        let f = search_cameras(limited.clone(), "");
        assert!(f("Porch") && f("Garage") && !f("Yard"));
        // A list: exact names, those hidden or unknown left out.
        let f = search_cameras(limited.clone(), "Porch, Yard,Nowhere");
        assert!(f("Porch") && !f("Garage") && !f("Yard") && !f("Nowhere"));
        // Only names it may not see: nothing (not everything).
        let f = search_cameras(limited, "Yard");
        assert!(!f("Porch") && !f("Garage") && !f("Yard"));
        // Exact: not a part of a name, not another case.
        let f = search_cameras(Access::default(), "Front");
        assert!(f("Front") && !f("Front Door") && !f("front"));
        let f = search_cameras(Access::default(), ",");
        assert!(f("Anything"), "an empty list is no list");
    }
}

/// Nothing recorded for what was asked. With `quiet=1` the page's own requests get 204 and an
/// `x-none: 1` header (a browser logs a 404 as a red error in its console; the answer is the same);
/// everyone else keeps the plain 404.
fn nothing_recorded(quiet: &str, why: &'static str) -> Response {
    if quiet == "1" {
        Response::builder().status(StatusCode::NO_CONTENT).header("x-none", "1").body(Body::empty()).unwrap()
    } else {
        (StatusCode::NOT_FOUND, why).into_response()
    }
}

#[derive(serde::Deserialize)]
struct PictureQ {
    camera: String,
    at: i64,
    /// "low": the sub stream where it was recorded.
    #[serde(default)]
    quality: String,
    /// The picture the browser shows now (its x-pic-ms): the same again
    /// comes back as 204, no body.
    have: Option<i64>,
    /// "1": nothing recorded is answered 204 with x-none: 1 instead of 404.
    #[serde(default)]
    quiet: String,
    // (`draws=masks` from players of 0.11.1 is accepted and ignored.)
}

/// `GET /api/playback/picture?camera=&at=<ms>`: the keyframe on screen at
/// that moment, by itself, for fast playback: the browser decodes and shows
/// each as it arrives and asks for the next moment at once, so a slow disk
/// means fewer pictures, never a blank one. Body: the picture as stored
/// (length-prefixed NAL units); x-pic-ms (when it was recorded), x-codec
/// (RFC 6381), x-desc (the avcC/hvcC record, base64).
async fn playback_picture(State(engine): State<Arc<Engine>>, Query(q): Query<PictureQ>) -> Response {
    // (A moment before 1970 or after the year 3000 is a mistake, not a
    // recording: refused before any arithmetic on it.)
    if !(0..=32_503_680_000_000).contains(&q.at) {
        return (StatusCode::BAD_REQUEST, "bad time").into_response();
    }
    crate::engine::playback::playback_now();
    let low = q.quality == "low";
    let cam = q.camera.clone();
    let quiet = q.quiet.clone();
    let r = tokio::task::spawn_blocking(move || engine.picture_at(&cam, q.at, low)).await;
    match r {
        Ok(Ok(Some(k))) => {
            if q.have == Some(k.wall_ms) {
                return StatusCode::NO_CONTENT.into_response();
            }
            use base64::Engine as _;
            Response::builder()
                .header(header::CONTENT_TYPE, "application/octet-stream")
                .header(header::CACHE_CONTROL, "no-store")
                .header("x-pic-ms", k.wall_ms.to_string())
                .header("x-codec", k.codec)
                .header("x-desc", base64::engine::general_purpose::STANDARD.encode(&k.desc))
                .header("x-pic-sub", (k.sub as u8).to_string())
                // The size as recorded: some browsers' H.265 decoders report a
                // wrong one (the page then crops to this).
                .header("x-pic-size", k.size.map(|(w, h)| format!("{w}x{h}")).unwrap_or_default())
                .body(Body::from(k.data))
                .unwrap()
        }
        Ok(Ok(None)) => nothing_recorded(&quiet, "no recording"),
        Ok(Err(e)) if e.to_string() == "busy" => (StatusCode::SERVICE_UNAVAILABLE, [(header::RETRY_AFTER, "1")], "busy").into_response(),
        Ok(Err(e)) => {
            tracing::warn!("picture: {}: {e:#}", q.camera);
            (StatusCode::INTERNAL_SERVER_ERROR, "picture error").into_response()
        }
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "picture error").into_response(),
    }
}

async fn playback(State(engine): State<Arc<Engine>>, Query(q): Query<PlaybackQ>, caller: Option<axum::Extension<Caller>>, req: Request) -> Response {
    let (Some(camera), Some(from), Some(to)) = (q.camera, q.from, q.to) else {
        return (StatusCode::BAD_REQUEST, "camera, from and to are required").into_response();
    };
    if from < 0 || to <= from {
        return (StatusCode::BAD_REQUEST, "bad time window").into_response();
    }
    let reverse = q.reverse == "1";
    crate::engine::playback::playback_now();
    let trick = q.speed.filter(|s| *s >= 2 && !reverse).map(|s| s.min(1024));
    let to = to.min(from + if trick.is_some() { crate::engine::playback::MAX_TRICK_WINDOW_MS } else { crate::engine::playback::MAX_WINDOW_MS });
    let download = q.download == "1" || q.download == "true";
    let mut low = q.quality == "low";
    let mut caps_headers = Vec::new();
    // Asking whether a download would work never starts one (no conversion).
    if download && q.check == "1" {
        return download_check(engine, camera, from, to, low).await;
    }
    let user = caller.as_ref().map(|c| c.0 .0.clone()).unwrap_or_default();
    let dl_opts = crate::transcode::http::DownloadOpts { text: if download { burn_text_cfg(&engine, &camera, &q.burn_text) } else { None } };
    if download && trick.is_none() && !reverse && (q.caps.is_some() || dl_opts.burns()) {
        let caps = match q.caps.as_deref().map(crate::transcode::Caps::parse) {
            None => None,
            Some(Ok(c)) => Some(c),
            Some(Err(e)) => return (StatusCode::BAD_REQUEST, e).into_response(),
        };
        match crate::transcode::http::download(engine.clone(), camera.clone(), from, to, caps, ask_of(&req), low, user.clone(), crate::transcode::burn::offset_s, dl_opts).await {
            crate::transcode::http::Outcome::Done(r) => return r,
            // (Nothing recorded there: answered below.)
            crate::transcode::http::Outcome::Untouched { headers, .. } => caps_headers = headers,
        }
    }
    let caps = match caps_of(&q.caps, download || trick.is_some() || reverse) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let mut from = from;
    let plain = !(download || trick.is_some() || reverse);
    if caps.is_some() || (q.info == "1" && plain) {
        // `start`: a moment (epoch ms) within the window; a value no
        // larger than the window's length is ms after its start; an
        // earlier moment is the window's start.
        let start = match q.start {
            Some(s) if s >= from => s.min(to - 1),
            Some(s) if s > 0 && s <= to - from => (from + s).min(to - 1),
            _ => from,
        };
        let src = crate::transcode::http::ClipSrc::Window { camera: camera.clone(), from, to, start };
        let ask = ask_of(&req);
        match crate::transcode::http::handle(engine.clone(), src, caps, q.info == "1", ask, low, user.clone(), apple_player(req.headers())).await {
            crate::transcode::http::Outcome::Done(r) => return r,
            crate::transcode::http::Outcome::Untouched { low: l, headers } => {
                low = l;
                caps_headers = headers;
                from = start;
            }
        }
    }
    let low = low;
    let from = from;
    let cam = camera.clone();
    let frame_ms = q.frame_ms.unwrap_or(crate::engine::playback::TRICK_FRAME_MS).clamp(100, 1000);
    let t0 = std::time::Instant::now();
    // Set when this request is dropped (the browser went on to another
    // moment): a fast clip still being planned stops, freeing the disk, and
    // a backwards clip not yet made is not made (ffmpeg is stopped).
    struct Gone(Arc<std::sync::atomic::AtomicBool>);
    impl Drop for Gone {
        fn drop(&mut self) {
            self.0.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
    let gone = Gone(Arc::new(std::sync::atomic::AtomicBool::new(false)));
    let flag = gone.0.clone();
    let engine2 = engine.clone();
    let built = tokio::task::spawn_blocking(move || match trick {
        _ if reverse => engine.reverse_clip(&cam, from, to, &|| flag.load(std::sync::atomic::Ordering::Relaxed)),
        Some(sp) => engine.trick_clip(&cam, from, to, sp, frame_ms, low, &|| flag.load(std::sync::atomic::Ordering::Relaxed)),
        None => engine.playback_clip(&cam, from, to, low),
    })
    .await;
    if t0.elapsed() > std::time::Duration::from_millis(500) {
        tracing::info!("playback: {camera}: window {from} took {} ms to prepare{}", t0.elapsed().as_millis(), if low { " (sub stream)" } else { "" });
    }
    match built {
        Ok(Ok(Some(clip))) => {
            // A download (the timeline's export): exactly the stretch asked
            // for, with the camera and time as captions.
            let clip = if download && trick.is_none() && !reverse {
                let clock = |ms: i64| {
                    chrono::DateTime::from_timestamp_millis(ms)
                        .map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M:%S").to_string())
                        .unwrap_or_default()
                };
                match clip.clone().for_download(Some((from, to)), &camera, &clock) {
                    Ok(c) => c,
                    Err(e) => {
                        tracing::warn!("export: {camera}: {e:#}; sending the plain clip");
                        clip
                    }
                }
            } else {
                clip
            };
            let mut extra = vec![
                ("x-clip-start-ms", clip.start_ms.to_string()),
                ("x-clip-end-ms", clip.end_ms.to_string()),
                ("x-clip-sub", (clip.sub as u8).to_string()),
                ("x-clip-reverse", (reverse as u8).to_string()),
                // Fast clips: how many pictures (the page works out how big
                // and how far apart its keyframes are).
                ("x-clip-frames", clip.frame_times.len().to_string()),
            ];
            extra.append(&mut caps_headers);
            let name = format!("{}-{from}.mp4", crate::config::slug(&camera));
            serve_clip(&engine2, clip, name, extra, download, req).await
        }
        Ok(Ok(None)) => {
            // Nothing playback can read: an event's saved clip may still
            // show it (a camera on the ffmpeg pipeline), at normal speed.
            if trick.is_none() && !reverse {
                let (e, cam) = (engine2.clone(), camera.clone());
                if let Ok(Ok(Some(c))) = tokio::task::spawn_blocking(move || e.event_clip_at(&cam, from, to)).await {
                    // An export is exactly the range asked for: a clip that
                    // shows much less of it is refused, saying why, rather
                    // than handed over as if it were the range.
                    if download {
                        if let Some(why) = event_clip_export_problem(&c, from, to) {
                            return (StatusCode::NOT_FOUND, why).into_response();
                        }
                    }
                    let name = format!("{}-{}.mp4", crate::config::slug(&camera), c.start_ms);
                    // The camera's text to burn in: the saved clip converted.
                    if let Some(text) = if download { burn_text_cfg(&engine2, &camera, &q.burn_text) } else { None } {
                        return event_clip_burned(&engine2, c, &camera, &name, download, text, &user).await;
                    }
                    return event_clip_window(&engine2, c, &name, download, req).await;
                }
            }
            nothing_recorded(&q.quiet, "no recording covers that window")
        }
        Ok(Err(e)) if e.to_string() == "busy" => (StatusCode::SERVICE_UNAVAILABLE, [(header::RETRY_AFTER, "1")], "busy, try again").into_response(),
        Ok(Err(e)) => internal_error("playback", &e),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "playback error").into_response(),
    }
}

/// `download=1&check=1`: would this export work? 204, or 404 with the reason.
/// The window is planned, nothing is made or converted.
async fn download_check(engine: Arc<Engine>, camera: String, from: i64, to: i64, low: bool) -> Response {
    let e = engine.clone();
    let cam = camera.clone();
    let planned = tokio::task::spawn_blocking(move || e.playback_clip(&cam, from, to, low).map(|c| c.is_some())).await;
    let has = matches!(planned, Ok(Ok(true)));
    let ev = if has {
        None
    } else {
        tokio::task::spawn_blocking(move || engine.event_clip_at(&camera, from, to)).await.ok().and_then(|r| r.ok()).flatten()
    };
    match download_check_verdict(has, ev.as_ref(), from, to) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(why) => (StatusCode::NOT_FOUND, why).into_response(),
    }
}

fn download_check_verdict(has_recording: bool, clip: Option<&crate::engine::playback::EventClipAt>, from: i64, to: i64) -> Result<(), String> {
    if has_recording {
        return Ok(());
    }
    match clip {
        Some(c) => event_clip_export_problem(c, from, to).map_or(Ok(()), Err),
        None => Err("no recording covers that window".into()),
    }
}

/// Why an event clip is not an export of [from, to] (ms): it shows under
/// half of the range. None when it is close enough.
fn event_clip_export_problem(c: &crate::engine::playback::EventClipAt, from: i64, to: i64) -> Option<String> {
    let shown = (c.end_ms.min(to) - c.start_ms.max(from)).max(0);
    if shown * 2 >= to - from {
        return None;
    }
    let clock = |ms: i64| {
        chrono::DateTime::from_timestamp_millis(ms).map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M:%S").to_string()).unwrap_or_default()
    };
    Some(format!(
        "This camera's recordings can only be exported as saved event clips, and the one nearest that range shows only {} to {}. Pick a range inside an event, or save the event's clip from the Events page.",
        clock(c.start_ms.max(from)),
        clock(c.end_ms.min(to))
    ))
}

/// A playback window answered from an event's saved clip file, converted to
/// burn in the camera's text: streamed, no byte ranges; a download also has
/// the time subtitle track.
async fn event_clip_burned(engine: &Arc<Engine>, c: crate::engine::playback::EventClipAt, camera: &str, name: &str, download: bool, text: crate::config::CameraConfig, user: &str) -> Response {
    let path = c.path.clone();
    let desc = match tokio::task::spawn_blocking(move || crate::transcode::mp4::probe_file(&path)).await {
        Ok(Ok(Some(d))) => d,
        _ => return (StatusCode::NOT_FOUND, "no recording covers that window").into_response(),
    };
    let media_ms = Some(c.end_ms - c.start_ms).filter(|m| *m > 0);
    let mut headers = vec![
        ("x-clip-start-ms".to_string(), c.start_ms.to_string()),
        ("x-clip-end-ms".to_string(), c.end_ms.to_string()),
        ("x-clip-sub".to_string(), "0".to_string()),
        ("x-clip-reverse".to_string(), "0".to_string()),
        ("x-clip-frames".to_string(), "0".to_string()),
        ("x-clip-event".to_string(), "1".to_string()),
    ];
    if download {
        headers.push(("content-disposition".to_string(), format!("attachment; filename=\"{name}\"")));
    }
    let b = crate::transcode::burn::Burn {
        input: crate::transcode::file::Input::File(c.path),
        desc,
        camera: camera.to_string(),
        caption: Some(crate::engine::clock_text(c.start_ms, c.end_ms - c.start_ms, &crate::transcode::burn::offset_s, &|b| crate::engine::overlay_download_drawtext(&text, b))),
        subs: if download { crate::transcode::burn::subs_file(engine, c.start_ms, media_ms.unwrap_or(0), camera) } else { None },
        seek_ms: 0,
        limit_ms: None,
        media_ms,
        keep_times: false,
        what: if download { "download" } else { "playback" },
        download,
    };
    crate::transcode::burn::stream(b, user, headers).await
}

/// A playback window answered from an event's saved clip file (see
/// `Engine::event_clip_at`): the file as it is (byte ranges, HEAD), with the
/// stretch it shows in the same headers a planned window has.
async fn event_clip_window(engine: &Arc<Engine>, c: crate::engine::playback::EventClipAt, name: &str, download: bool, req: Request) -> Response {
    let headers = [("x-clip-start-ms", c.start_ms.to_string()), ("x-clip-end-ms", c.end_ms.to_string()), ("x-clip-sub", "0".into()), ("x-clip-reverse", "0".into()), ("x-clip-frames", "0".into()), ("x-clip-event", "1".into())];
    if download {
        // FLAC sound: converted to AAC (QuickTime and Windows' players do not play FLAC).
        let mut hs = vec![("content-disposition".to_string(), format!("attachment; filename=\"{name}\""))];
        hs.extend(headers.iter().map(|(k, v)| (k.to_string(), v.clone())));
        hvc1_saved_clip(&c.path).await;
        if let Some(r) = crate::transcode::aac::download(engine.data_dir.clone(), min_free_pct(engine), crate::transcode::aac::Src::File(c.path.clone()), name.to_string(), hs, crate::transcode::aac::Ask::of(req.method(), req.headers())).await {
            return r;
        }
    }
    let fix = download || apple_player(req.headers());
    let Some(mut r) = serve_saved_clip(&c.path, req, fix).await else {
        return (StatusCode::NOT_FOUND, "no recording covers that window").into_response();
    };
    if !r.status().is_success() {
        return r;
    }
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("video/mp4"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    for (k, v) in headers {
        if let Ok(v) = HeaderValue::from_str(&v) {
            h.insert(header::HeaderName::from_static(k), v);
        }
    }
    if download {
        if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{name}\"")) {
            h.insert(header::CONTENT_DISPOSITION, v);
        }
    }
    r
}

#[derive(serde::Deserialize)]
struct SignalsQ {
    from: Option<i64>,
    to: Option<i64>,
}

/// `GET /api/signals?from=&to=` (ms): every signal with the spans it was on
/// in that window: `{signals: [{name, on, spans: [[from, to], ...], camera}]}`
/// (`camera`: the camera it belongs to, or null).
async fn list_signals(State(engine): State<Arc<Engine>>, axum::Extension(access): axum::Extension<Access>, Query(q): Query<SignalsQ>) -> Response {
    let now = chrono::Utc::now().timestamp_millis();
    let to = q.to.unwrap_or(now);
    let from = q.from.unwrap_or(to - 86_400_000);
    if to < from || to - from > 31 * 86_400_000 {
        return (StatusCode::BAD_REQUEST, "bad time window").into_response();
    }
    let cams = engine.camera_names();
    match tokio::task::spawn_blocking(move || {
        let named = engine.db.signal_cameras().unwrap_or_default();
        engine.db.signal_spans(from, to, now).map(|v| (v, named))
    })
    .await
    {
        Ok(Ok((v, named))) => Json(serde_json::json!({
            "signals": v.into_iter().filter_map(|(name, on, spans)| {
                let camera = signal_camera(&name, named.get(&name).map(String::as_str), &cams);
                // A lane of a camera this account may not see is not sent.
                if camera.as_deref().is_some_and(|c| !access.can_name(c)) {
                    return None;
                }
                Some(serde_json::json!({ "name": name, "on": on, "spans": spans, "camera": camera }))
            }).collect::<Vec<_>>(),
        }))
        .into_response(),
        _ => (StatusCode::INTERNAL_SERVER_ERROR, "signals error").into_response(),
    }
}

/// The camera a signal belongs to: the one it was saved with, else (for lanes
/// made before that was saved) a camera named by "<camera> motion" / "<camera> input".
fn signal_camera(name: &str, saved: Option<&str>, cameras: &[String]) -> Option<String> {
    // A saved name counts only while that camera exists (else the lane is not about one).
    if let Some(c) = saved.filter(|c| cameras.iter().any(|x| x == c)) {
        return Some(c.to_string());
    }
    for suffix in [" motion", " input"] {
        if let Some(cam) = name.strip_suffix(suffix) {
            if cameras.iter().any(|c| c == cam) {
                return Some(cam.to_string());
            }
        }
    }
    None
}

#[derive(serde::Deserialize)]
struct SignalSet {
    name: String,
    /// Optional: the camera this signal belongs to (its lane shows under that camera).
    #[serde(default)]
    camera: Option<String>,
    /// true/false, or "on"/"off", "open"/"closed", 1/0.
    state: serde_json::Value,
}

/// `POST /api/signals {name, state}`: a signal (a door, an alarm) is now on
/// or off; the timeline shows it as a lane. Any signed-in account may.
async fn set_signal(State(engine): State<Arc<Engine>>, axum::Extension(access): axum::Extension<Access>, Json(b): Json<SignalSet>) -> Response {
    let on = match &b.state {
        serde_json::Value::Bool(v) => Some(*v),
        serde_json::Value::Number(n) => n.as_f64().map(|x| x != 0.0),
        serde_json::Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "on" | "true" | "1" | "open" | "active" | "yes" => Some(true),
            "off" | "false" | "0" | "closed" | "inactive" | "no" => Some(false),
            _ => None,
        },
        _ => None,
    };
    let Some(on) = on else { return (StatusCode::BAD_REQUEST, "state should be on or off").into_response() };
    // A camera named here must exist (and be one this account may see).
    let camera = b.camera.as_deref().map(str::trim).filter(|c| !c.is_empty());
    if let Some(c) = camera {
        let cams = engine.camera_names();
        if !cams.iter().any(|n| n == c) || !access.can_name(c) {
            return (StatusCode::BAD_REQUEST, "no such camera").into_response();
        }
        // An account limited to some cameras may not move a lane that exists already away from
        // its camera (its viewers would lose it, and this account would read its history): only
        // a new lane, or one whose camera it may see. A lane of no camera is for every viewer,
        // so only an account that sees every camera ties it to one.
        if access.limited() {
            let name = b.name.trim();
            let (exists, saved) = (engine.db.signal_exists(name).unwrap_or(true), engine.db.signal_camera(name).unwrap_or(None));
            let current = signal_camera(name, saved.as_deref(), &cams);
            if exists {
                match current.as_deref() {
                    Some(cur) if cur == c || access.can_name(cur) => {}
                    Some(_) => return (StatusCode::FORBIDDEN, "this signal belongs to another camera; leave out \"camera\" or ask an admin").into_response(),
                    None => return (StatusCode::FORBIDDEN, "this signal is shown for every camera; leave out \"camera\" or ask an admin").into_response(),
                }
            } else if current.as_deref().is_some_and(|cur| cur != c && !access.can_name(cur)) {
                // A new lane named for another camera ("Garage motion") is that camera's.
                return (StatusCode::FORBIDDEN, "this signal belongs to another camera; ask an admin").into_response();
            }
        }
    } else if access.limited() {
        // Left out, the lane keeps its camera: a limited account may turn it on or off only when
        // it may see that camera (the one saved, or the one in its name, as the timeline shows
        // it). A lane of no camera it sees, so it may set it, as any viewer may send a signal.
        let name = b.name.trim();
        let cams = engine.camera_names();
        // (A database error fails closed, as above.)
        let Ok(saved) = engine.db.signal_camera(name) else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "could not read the signal").into_response();
        };
        if signal_camera(name, saved.as_deref(), &cams).is_some_and(|cur| !access.can_name(&cur)) {
            return (StatusCode::FORBIDDEN, "this signal belongs to another camera; ask an admin").into_response();
        }
    }
    match engine.set_signal_checked(&b.name, on, "api", camera) {
        Ok(()) => Json(serde_json::json!({ "name": b.name.trim(), "on": on })).into_response(),
        Err(crate::engine::signals::SignalRefused::TooMany) => (StatusCode::BAD_REQUEST, "too many signals (limit 200); remove some first").into_response(),
        Err(crate::engine::signals::SignalRefused::Failed) => (StatusCode::INTERNAL_SERVER_ERROR, "could not save the signal").into_response(),
        Err(crate::engine::signals::SignalRefused::BadName) => (StatusCode::BAD_REQUEST, "give a name of 1 to 60 characters").into_response(),
    }
}

/// `DELETE /api/signals/:name`: remove a signal and its history (admin).
async fn forget_signal(State(engine): State<Arc<Engine>>, AxPath(name): AxPath<String>) -> Response {
    match engine.db.forget_signal(&name) {
        Ok(true) => Json(serde_json::json!({ "deleted": true })).into_response(),
        Ok(false) => (StatusCode::NOT_FOUND, "no such signal").into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "signals error").into_response(),
    }
}

#[derive(serde::Deserialize)]
struct PreviewQ {
    camera: Option<String>,
    at: Option<i64>,
    w: Option<u32>,
}

/// A picture that could not be made: "busy" is a short wait (503); other
/// failures are logged here, not shown to the viewer (paths, ffmpeg output).
/// An internal failure: the details go to the server log (they can hold
/// file paths and camera addresses), the client gets a plain message.
pub(crate) fn internal_error(what: &str, e: &anyhow::Error) -> Response {
    tracing::warn!("{what}: {e:#}");
    (StatusCode::INTERNAL_SERVER_ERROR, format!("{what} failed (details are in the server log)")).into_response()
}

fn picture_error(what: &str, camera: &str, e: anyhow::Error) -> Response {
    if e.to_string() == "busy" {
        return (StatusCode::SERVICE_UNAVAILABLE, [(header::RETRY_AFTER, "2")], "busy, try again").into_response();
    }
    tracing::warn!("{what}: {camera}: {e:#}");
    (StatusCode::INTERNAL_SERVER_ERROR, "could not make the picture").into_response()
}

#[derive(serde::Deserialize)]
struct FilmstripQ {
    camera: Option<String>,
    from: Option<i64>,
    step: Option<i64>,
    n: Option<u32>,
    w: Option<u32>,
    /// "1": nothing recorded is answered 204 with x-none: 1 instead of 404.
    #[serde(default)]
    quiet: String,
}

/// `GET /api/filmstrip?camera=&from=<ms>&step=<ms>&n=&w=`: `n` small
/// pictures of the recording from `from`, one every `step`, in one JPEG grid.
/// Headers: x-sprite-cols, x-sprite-w, x-sprite-h (cell size) and
/// x-sprite-times (each picture's time, ms, comma separated).
async fn filmstrip(State(engine): State<Arc<Engine>>, Query(q): Query<FilmstripQ>) -> Response {
    let (Some(camera), Some(from), Some(step)) = (q.camera.filter(|c| !c.is_empty()), q.from, q.step) else {
        return (StatusCode::BAD_REQUEST, "camera, from and step are required").into_response();
    };
    if from < 0 || step <= 0 {
        return (StatusCode::BAD_REQUEST, "bad time").into_response();
    }
    let (n, w) = (q.n.unwrap_or(60), q.w.unwrap_or(160));
    let t0 = std::time::Instant::now();
    let cam = camera.clone();
    let r = tokio::task::spawn_blocking(move || engine.filmstrip(&camera, from, step, n, w)).await;
    if t0.elapsed() > std::time::Duration::from_millis(1000) {
        tracing::info!("filmstrip: {cam}: {n} pictures took {} ms", t0.elapsed().as_millis());
    }
    match r {
        Ok(Ok(Some(f))) => {
            let times = f.times.iter().map(|t| t.to_string()).collect::<Vec<_>>().join(",");
            Response::builder()
                .header(header::CONTENT_TYPE, "image/jpeg")
                .header(header::CACHE_CONTROL, "private, max-age=60")
                .header("x-sprite-cols", f.cols.to_string())
                .header("x-sprite-w", f.w.to_string())
                .header("x-sprite-h", f.h.to_string())
                .header("x-sprite-times", times)
                .body(Body::from(f.jpeg))
                .unwrap()
        }
        Ok(Ok(None)) => nothing_recorded(&q.quiet, "no recording in that window"),
        Ok(Err(e)) => picture_error("filmstrip", &cam, e),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "filmstrip error").into_response(),
    }
}

/// `GET /api/preview?camera=&at=<ms>&w=<px>`: a small picture of the
/// recording at (the keyframe before) that moment, for timeline hovering.
/// `x-preview-ms` is the keyframe's time.
async fn preview(State(engine): State<Arc<Engine>>, Query(q): Query<PreviewQ>) -> Response {
    let (Some(camera), Some(at)) = (q.camera.filter(|c| !c.is_empty()), q.at) else {
        return (StatusCode::BAD_REQUEST, "camera and at are required").into_response();
    };
    if at < 0 {
        return (StatusCode::BAD_REQUEST, "bad time").into_response();
    }
    let w = q.w.unwrap_or(320);
    let cam_name = camera.clone();
    match tokio::task::spawn_blocking(move || engine.preview_at(&camera, at, w)).await {
        Ok(Ok(Some((jpeg, t)))) => Response::builder()
            .header(header::CONTENT_TYPE, "image/jpeg")
            // Recordings do not change: let the browser keep it.
            .header(header::CACHE_CONTROL, "private, max-age=3600")
            .header("x-preview-ms", t.to_string())
            .body(Body::from(jpeg))
            .unwrap(),
        Ok(Ok(None)) => (StatusCode::NOT_FOUND, "no recording at that time").into_response(),
        Ok(Err(e)) => picture_error("preview", &cam_name, e),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "preview error").into_response(),
    }
}

/// `GET /api/timelapse`: the time-lapses there are (of cameras the caller
/// may see), newest first, and the settings that matter for the page.
async fn timelapse_list(State(engine): State<Arc<Engine>>, axum::Extension(access): axum::Extension<Access>) -> Json<serde_json::Value> {
    let (names, tl) = {
        let c = engine.config.lock().unwrap();
        (c.cameras.iter().map(|x| (crate::config::slug(&x.name), x.name.clone())).collect::<Vec<_>>(), c.timelapse.clone())
    };
    let list: Vec<serde_json::Value> = engine
        .timelapses()
        .into_iter()
        .filter(|(s, ..)| access.can_slug(s))
        .map(|(s, d, bytes, making)| {
            let name = names.iter().find(|(x, _)| *x == s).map(|(_, n)| n.clone()).unwrap_or_else(|| s.clone());
            serde_json::json!({ "slug": s, "camera": name, "date": d.to_string(), "bytes": bytes, "making": making })
        })
        .collect();
    Json(serde_json::json!({ "timelapses": list, "enabled": tl.enabled, "seconds": tl.seconds, "hour": tl.hour }))
}

#[derive(serde::Deserialize)]
struct TimelapseMake {
    camera: String,
    date: String,
}

/// `POST /api/timelapse {camera, date}` (admin): make that day's now, in the
/// background (today's covers the day so far).
async fn timelapse_make(State(engine): State<Arc<Engine>>, Json(b): Json<TimelapseMake>) -> Response {
    let Ok(date) = chrono::NaiveDate::parse_from_str(&b.date, "%Y-%m-%d") else {
        return (StatusCode::BAD_REQUEST, "date must be YYYY-MM-DD").into_response();
    };
    if !engine.camera_names().contains(&b.camera) {
        return (StatusCode::NOT_FOUND, "camera not found").into_response();
    }
    let started = engine.start_timelapse(b.camera, date);
    Json(serde_json::json!({ "started": started })).into_response()
}

/// `GET /api/timelapse/:slug/:date` -> the MP4 (Range supported).
async fn timelapse_file(
    State(engine): State<Arc<Engine>>,
    AxPath((cam, date)): AxPath<(String, String)>,
    Query(dl): Query<DownloadQ>,
    req: Request,
) -> Response {
    let Ok(d) = chrono::NaiveDate::parse_from_str(date.trim_end_matches(".mp4"), "%Y-%m-%d") else {
        return (StatusCode::BAD_REQUEST, "bad date").into_response();
    };
    if cam.is_empty() || !cam.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return (StatusCode::BAD_REQUEST, "bad camera").into_response();
    }
    let path = engine.timelapse_path(&cam, d);
    if !path.is_file() {
        return (StatusCode::NOT_FOUND, "no time-lapse for that day").into_response();
    }
    let mut resp = match tower::ServiceExt::oneshot(ServeFile::new(path), req).await {
        Ok(r) => r.into_response(),
        Err(_) => return (StatusCode::NOT_FOUND, "no time-lapse for that day").into_response(),
    };
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("video/mp4"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    if dl.download == "1" || dl.download == "true" {
        if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{cam}-{d}-timelapse.mp4\"")) {
            h.insert(header::CONTENT_DISPOSITION, v);
        }
    }
    resp
}

async fn still(State(engine): State<Arc<Engine>>, Query(q): Query<PlaybackQ>) -> Response {
    let (Some(camera), Some(at)) = (q.camera, q.at) else {
        return (StatusCode::BAD_REQUEST, "camera and at are required").into_response();
    };
    if at < 0 {
        return (StatusCode::BAD_REQUEST, "bad time").into_response();
    }
    let download = q.download == "1" || q.download == "true";
    let cam = camera.clone();
    match tokio::task::spawn_blocking(move || engine.still_at(&cam, at)).await {
        Ok(Ok(Some(jpeg))) => {
            let mut b = Response::builder()
                .header(header::CONTENT_TYPE, "image/jpeg")
                .header(header::CACHE_CONTROL, "no-cache");
            if download {
                b = b.header(
                    header::CONTENT_DISPOSITION,
                    format!("attachment; filename=\"{}-{at}.jpg\"", crate::config::slug(&camera)),
                );
            }
            b.body(Body::from(jpeg)).unwrap()
        }
        Ok(Ok(None)) => (StatusCode::NOT_FOUND, "no recording at that time").into_response(),
        Ok(Err(e)) => internal_error("picture", &e),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "still error").into_response(),
    }
}

/// `POST /api/cameras/:id/wake` — wake an on-demand (battery) camera for its
/// idle timeout (any signed-in user who can see the camera).
/// How often one account may wake one camera (each wake costs a battery
/// camera minutes of power).
const WAKE_EVERY: std::time::Duration = std::time::Duration::from_secs(10);

/// Whether `user` may wake camera `id` now: once per `WAKE_EVERY`. Noted when it may.
fn wake_allowed(user: &str, id: usize) -> bool {
    static LAST: Mutex<Option<std::collections::HashMap<(String, usize), std::time::Instant>>> = Mutex::new(None);
    let now = std::time::Instant::now();
    let mut m = LAST.lock().unwrap();
    let m = m.get_or_insert_with(Default::default);
    if m.len() > 10_000 {
        m.retain(|_, t| now.duration_since(*t) < WAKE_EVERY);
    }
    let key = (user.to_string(), id);
    if m.get(&key).is_some_and(|t| now.duration_since(*t) < WAKE_EVERY) {
        return false;
    }
    m.insert(key, now);
    true
}

async fn wake_camera(State(engine): State<Arc<Engine>>, caller: Option<axum::Extension<Caller>>, AxPath(id): AxPath<usize>) -> Response {
    let user = caller.map(|c| c.0 .0).unwrap_or_default();
    if engine.camera(id).is_some() && !wake_allowed(&user, id) {
        return Response::builder()
            .status(StatusCode::TOO_MANY_REQUESTS)
            .header(header::RETRY_AFTER, WAKE_EVERY.as_secs().to_string())
            .body(Body::from("this camera was just woken; try again in a few seconds"))
            .unwrap();
    }
    if engine.wake_camera(id, "the Wake button") {
        let st = engine.camera(id).map(|h| (h.state.read().unwrap().sleeping, h.state.read().unwrap().wake_until));
        Json(serde_json::json!({ "woken": true, "sleeping": st.map(|s| s.0), "awake_until": st.map(|s| s.1) })).into_response()
    } else {
        (StatusCode::NOT_FOUND, "camera not found").into_response()
    }
}

/// Whether `user` may wake a battery camera by watching it: not the demo account.
pub fn may_wake(engine: &Engine, user: &str) -> bool {
    !crate::auth::is_demo(&accounts(engine), user)
}

pub(crate) async fn snapshot(State(engine): State<Arc<Engine>>, caller: Option<axum::Extension<Caller>>, AxPath(id): AxPath<usize>) -> Response {
    if crate::remote::is_remote(id) {
        if crate::remote::picture_would_wake(&engine, id) {
            return Response::builder()
                .status(StatusCode::SERVICE_UNAVAILABLE)
                .header("x-camera-asleep", "1")
                .body(Body::from("the camera is asleep (a battery camera on a linked server that would wake it for a picture)"))
                .unwrap();
        }
        let mut r = crate::remote::proxy_get(&engine, id, "/link/snapshot/{id}", "image/jpeg").await;
        // (As that server's camera list last said: its own header is not passed on.)
        if let Some(asleep) = crate::remote::shown_asleep(&engine, id) {
            if matches!(r.status(), StatusCode::OK | StatusCode::SERVICE_UNAVAILABLE) {
                r.headers_mut().insert("x-camera-asleep", header::HeaderValue::from_static(if asleep { "1" } else { "0" }));
            }
        }
        return r;
    }
    // A picture request never wakes a battery camera: it gets the last picture
    // there is (a client asking every few minutes kept one awake for hours and
    // ran its battery down). Waking is for watching it (live view, the Wake
    // button: POST /api/cameras/:id/wake).
    let _ = caller;
    let handle = match engine.camera(id) {
        Some(h) => h,
        None => return (StatusCode::NOT_FOUND, "camera not found").into_response(),
    };
    let (frame, seq, name, asleep) = {
        let st = handle.state.read().unwrap();
        (st.latest_frame.clone(), st.frame_seq, st.name.clone(), st.sleeping)
    };
    if frame.is_empty() {
        let why = if asleep { "the camera is asleep (a battery camera) and no picture was taken yet" } else { "no frame captured yet" };
        return Response::builder()
            .status(StatusCode::SERVICE_UNAVAILABLE)
            .header("x-camera-asleep", if asleep { "1" } else { "0" })
            .body(Body::from(why))
            .unwrap();
    }
    // (The camera's text is burned in here, once per picture.)
    let text = engine.picture_cfg(&name).and_then(|c| crate::picture_text::text_filter(&c, crate::picture_text::Clock::Live));
    let frame = match text {
        Some(vf) => tokio::task::spawn_blocking(move || crate::picture_text::snapshot_with_text(id, seq, &frame, &vf)).await.unwrap_or_default(),
        None => frame,
    };
    if frame.is_empty() {
        return (StatusCode::SERVICE_UNAVAILABLE, "no frame captured yet").into_response();
    }
    Response::builder()
        .header(header::CONTENT_TYPE, "image/jpeg")
        .header(header::CACHE_CONTROL, "no-cache")
        // The last picture of a battery camera asleep (not taken now).
        .header("x-camera-asleep", if asleep { "1" } else { "0" })
        .body(Body::from(frame))
        .unwrap()
}

async fn live(State(engine): State<Arc<Engine>>, caller: Option<axum::Extension<Caller>>, AxPath(id): AxPath<usize>) -> Response {
    // Another server's camera: one current picture (its live view uses the sockets).
    // (A battery camera asleep on an older server is not asked: that would wake it.)
    if crate::remote::is_remote(id) {
        if crate::remote::picture_would_wake(&engine, id) {
            return Response::builder()
                .status(StatusCode::SERVICE_UNAVAILABLE)
                .header("x-camera-asleep", "1")
                .body(Body::from("the camera is asleep (a battery camera on a linked server that would wake it for a picture)"))
                .unwrap();
        }
        return crate::remote::proxy_get(&engine, id, "/link/snapshot/{id}", "image/jpeg").await;
    }
    let user = caller.map(|c| c.0 .0).unwrap_or_default();
    if engine.camera(id).is_some_and(|h| h.running.read().unwrap().on_demand) && may_wake(&engine, &user) {
        engine.wake_camera(id, "an MJPEG viewer (GET /api/live)");
    }
    let handle = match engine.camera(id) {
        Some(h) => h,
        None => return (StatusCode::NOT_FOUND, "camera not found").into_response(),
    };
    let (tx, rx) = tokio::sync::mpsc::channel::<Vec<u8>>(2);
    tokio::spawn(async move {
        let mut last: u64 = 0;
        loop {
            let (seq, frame) = {
                let st = handle.state.read().unwrap();
                (st.frame_seq, st.latest_frame.clone())
            };
            if seq != last && !frame.is_empty() {
                last = seq;
                let header = format!(
                    "--frame\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n",
                    frame.len()
                );
                let mut msg = header.into_bytes();
                msg.extend(frame);
                msg.extend(b"\r\n");
                // A slow viewer skips pictures instead of queueing them.
                if let Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) = tx.try_send(msg) {
                    break;
                }
            }
            // The viewer left (also while the camera sends nothing): stop.
            if tx.is_closed() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    });
    let stream = futures::stream::unfold(rx, |mut rx| async move {
        match rx.recv().await {
            Some(msg) => Some((Ok::<_, std::io::Error>(msg), rx)),
            None => None,
        }
    });
    Response::builder()
        .header(header::CONTENT_TYPE, "multipart/x-mixed-replace; boundary=frame")
        .body(Body::from_stream(stream))
        .unwrap()
}

/// Secret alert settings: never sent to the browser. "<set>" means a value
/// exists; sending "<set>" or blank back keeps it.
fn mask_alert_secrets(a: &AlertConfig) -> AlertConfig {
    let mut m = a.clone();
    let mask = |v: &mut Option<String>| {
        if v.as_deref().is_some_and(|s| !s.is_empty()) {
            *v = Some("<set>".into());
        }
    };
    mask(&mut m.telegram_bot_token);
    mask(&mut m.ha_token);
    mask(&mut m.ntfy_token);
    mask(&mut m.pushover_token);
    mask(&mut m.smtp_password);
    // Webhook-style addresses often carry their secret in the path (Discord, Slack).
    mask(&mut m.webhook_url);
    mask(&mut m.image_post_url);
    // A broker URL can carry user:password@; hide it only then.
    if m.mqtt_url.as_deref().is_some_and(|u| u.contains('@')) {
        mask(&mut m.mqtt_url);
    }
    m
}

/// Overlay a partial alerts object onto the stored settings, keeping stored
/// secrets when the page sends them back masked or blank.
fn merge_alerts(cur: &AlertConfig, patch: serde_json::Value) -> Result<AlertConfig, String> {
    let serde_json::Value::Object(patch) = patch else { return Err("alerts must be an object".into()) };
    let mut v = serde_json::to_value(cur).map_err(|e| e.to_string())?;
    let obj = v.as_object_mut().ok_or("internal error")?;
    for (k, val) in patch {
        let masked = matches!(k.as_str(), "telegram_bot_token" | "ha_token" | "smtp_password" | "mqtt_url" | "ntfy_token" | "pushover_token" | "webhook_url" | "image_post_url");
        let keep = masked && val.as_str().is_some_and(|s| s.trim().is_empty() || s == "<set>");
        if !keep {
            obj.insert(k, val);
        }
    }
    let mut out: AlertConfig = serde_json::from_value(v).map_err(|e| format!("invalid alert settings: {e}"))?;
    // A webhook body is sent as written: it must be JSON once filled in.
    // (Blank is none. One left as it was is not checked again: a file edited
    // by hand never blocks saving the other alert settings.)
    if out.webhook_body.as_deref().is_some_and(|b| b.trim().is_empty()) {
        out.webhook_body = None;
    }
    if out.webhook_body != cur.webhook_body {
        if let Some(Err(e)) = out.webhook_body.as_deref().map(crate::engine::notify::check_webhook_body) {
            return Err(format!("Webhook body {e}."));
        }
    }
    Ok(out)
}

async fn get_settings(State(engine): State<Arc<Engine>>) -> Json<serde_json::Value> {
    // Listing the cards may run nvidia-smi (up to seconds): not on this thread.
    let (gpus, gpu_note) = tokio::task::spawn_blocking(|| (crate::gpu::list(), crate::ai::gpu_note())).await.unwrap_or_default();
    let cfg = engine.config.lock().unwrap();
    // Secrets are never sent to the browser; "<set>" means a value exists
    // and saving with the field untouched keeps it.
    let al = mask_alert_secrets(&cfg.alerts);
    Json(serde_json::json!({
        "motion": cfg.motion,
        "storage": cfg.storage,
        "alerts": al,
        "odt": cfg.odt,
        "ai": cfg.ai,
        "ai_status": {
            "builtin_loaded": engine.detector().is_some(),
            "model_exists": cfg.ai.model.as_ref().map(|m| m.is_file()),
            // The graphics card it runs on (null: the CPU), and the cards there are.
            "running_on": engine.detector().and_then(|d| d.gpu_name().map(String::from)),
            // What it runs the card with ("CUDA", "OpenVINO", "WebGPU", "DirectML", "Core ML"; null: the CPU).
            "running_api": engine.detector().and_then(|d| d.gpu_api()),
            // The card "Automatic" uses (null: none).
            "auto_gpu": crate::gpu::pick(&gpus, None).map(|g| g.name),
            "gpus": gpus,
            // Why it is not on the card although one was found (null: no reason to give).
            "gpu_note": gpu_note,
        },
        "automation": cfg.automation,
        "timelapse": cfg.timelapse,
        "faces": cfg.faces,
        "lpr": cfg.lpr,
        "digest": cfg.digest,
        "smart_search": cfg.smart_search,
        "sound": cfg.sound,
        "watchdog": cfg.watchdog,
        "hwdecode": cfg.hwdecode,
        "presence": cfg.presence,
        "push": cfg.push,
        // Notification services and whether each is set up (cameras pick from these).
        "alert_channels": alert_channel_status(&cfg.alerts),
        "server": server_settings(&cfg),
    }))
}

/// The `server` section of `GET /api/settings`: the saved HTTPS settings,
/// what the listener uses now, and whether a restart is needed to apply them.
fn server_settings(cfg: &crate::config::Config) -> serde_json::Value {
    let s = &cfg.server;
    let info = crate::tls::current().map(|r| r.info());
    let running_tls = info.is_some();
    let mode = info.as_ref().map(|i| i.mode).unwrap_or("off");
    let note = info.and_then(|i| i.note);
    let path = |p: &Option<std::path::PathBuf>| p.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
    serde_json::json!({
        "port": s.port, "rtmp_port": s.rtmp_port, "tls": s.tls,
        "tls_names": s.tls_names, "tls_cert": path(&s.tls_cert), "tls_key": path(&s.tls_key),
        "running": { "tls": running_tls, "mode": mode, "note": note },
        "restart_needed": https_restart_needed(s),
        // What depends on AmberSight's own certificate authority (they pin
        // it): servers linked to this one and paired capture helpers.
        "linked_servers": cfg.links.len(),
        "paired_helpers": cfg.helpers.len(),
        // Whether POST /api/system/restart can restart it (run by a service manager).
        "restarts_itself": crate::update::under_service(),
    })
}

/// Whether the saved HTTPS settings need a restart to apply, against what
/// the listener started with (also when own certificate files could not be
/// loaded at start and the private CA stands in for them).
fn https_restart_needed(s: &crate::config::ServerConfig) -> bool {
    crate::tls::started().is_some_and(|st| crate::tls::restart_needed(st, s)) || (s.tls && crate::tls::fell_back())
}

/// The warning for own certificate files newly saved on a server that has
/// linked servers or paired capture helpers: both trust only AmberSight's
/// own certificate authority (pinned when they were linked or paired).
fn own_cert_warning(cur: &crate::config::ServerConfig, new: &crate::config::ServerConfig, links: usize, helpers: usize) -> Option<String> {
    let own = new.tls && new.tls_cert.is_some() && new.tls_key.is_some();
    let changed = new.tls_cert != cur.tls_cert || new.tls_key != cur.tls_key || new.tls != cur.tls;
    if !own || !changed || links + helpers == 0 {
        return None;
    }
    let plural = |n: usize, one: &str, many: &str| if n == 1 { format!("1 {one}") } else { format!("{n} {many}") };
    let what = match (links, helpers) {
        (0, h) => plural(h, "paired capture helper", "paired capture helpers"),
        (l, 0) => plural(l, "linked server", "linked servers"),
        (l, h) => format!("{} and {}", plural(l, "linked server", "linked servers"), plural(h, "paired capture helper", "paired capture helpers")),
    };
    Some(format!(
        "After the restart, {what} stop working: they trust only AmberSight's own certificate authority, and new links and pairings need it too. They work again when you switch back to AmberSight's own certificate (it is kept)."
    ))
}

/// `w` added to an earlier warning, if there was one.
fn join_warning(earlier: Option<String>, w: String) -> Option<String> {
    Some(match earlier {
        Some(e) => format!("{e} {w}"),
        None => w,
    })
}

/// HTTPS settings that can be changed from Settings (`port` and `bind`
/// cannot: they are ignored here). Fields left out keep their value;
/// `""` clears a certificate file.
#[derive(serde::Deserialize, Clone)]
struct ServerUpdate {
    tls: Option<bool>,
    tls_names: Option<Vec<String>>,
    tls_cert: Option<String>,
    tls_key: Option<String>,
}

/// `cur` with the HTTPS settings in `u`, checked: names are host names or
/// addresses, and own certificate files come as a readable, matching pair.
fn apply_server_update(cur: &crate::config::ServerConfig, u: ServerUpdate) -> Result<crate::config::ServerConfig, String> {
    let mut s = cur.clone();
    if let Some(t) = u.tls {
        s.tls = t;
    }
    if let Some(n) = u.tls_names {
        s.tls_names = crate::tls::check_names(&n)?;
    }
    let path = |v: String| { let v = v.trim().to_string(); (!v.is_empty()).then(|| std::path::PathBuf::from(v)) };
    if let Some(c) = u.tls_cert {
        s.tls_cert = path(c);
    }
    if let Some(k) = u.tls_key {
        s.tls_key = path(k);
    }
    crate::tls::check_files(s.tls_cert.as_deref(), s.tls_key.as_deref())?;
    Ok(s)
}

/// `POST /api/system/restart` (admin): stop so the service manager starts
/// AmberSight again (as after an update). 409 when it is not run by one.
async fn system_restart(State(engine): State<Arc<Engine>>, axum::Extension(caller): axum::Extension<Caller>, axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>) -> Response {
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
fn restart_refusal(under_service: bool, installing: bool) -> Option<Response> {
    let why = if !under_service {
        "AmberSight is not running as a service here, so it cannot restart itself; restart it by hand"
    } else if installing {
        "an update is being installed; try again when it has finished"
    } else {
        return None;
    };
    Some((StatusCode::CONFLICT, Json(serde_json::json!({ "error": why }))).into_response())
}

fn alert_channel_status(a: &crate::config::AlertConfig) -> serde_json::Value {
    let set = |o: &Option<String>| o.as_deref().is_some_and(|v| !v.trim().is_empty());
    let configured = |ch: &str| match ch {
        "email" => set(&a.smtp_host) && !a.email_to.is_empty(),
        "telegram" => set(&a.telegram_bot_token) && set(&a.telegram_chat_id),
        "ntfy" => set(&a.ntfy_url),
        "pushover" => set(&a.pushover_token) && set(&a.pushover_user),
        "webhook" => set(&a.webhook_url),
        "home_assistant" => set(&a.ha_url),
        "image_post" => set(&a.image_post_url),
        "action" => set(&a.action_command),
        "push" => crate::push::any_subscribed(),
        _ => false,
    };
    crate::config::ALERT_CHANNELS.iter().map(|ch| serde_json::json!({ "id": ch, "configured": configured(ch) })).collect()
}

/// Overlay a partial JSON object onto a settings section; keys left out
/// keep their current value.
fn merge_section<T: serde::Serialize + serde::de::DeserializeOwned>(cur: &T, patch: serde_json::Value) -> Result<T, String> {
    let serde_json::Value::Object(patch) = patch else { return Err("expected an object".into()) };
    let mut v = serde_json::to_value(cur).map_err(|e| e.to_string())?;
    let obj = v.as_object_mut().ok_or("internal error")?;
    for (k, val) in patch {
        obj.insert(k, val);
    }
    serde_json::from_value(v).map_err(|e| e.to_string())
}

#[derive(serde::Deserialize)]
struct SettingsUpdate {
    /// Every section is partial: fields left out keep their current value.
    motion: Option<serde_json::Value>,
    storage: Option<StorageUpdate>,
    alerts: Option<serde_json::Value>,
    odt: Option<serde_json::Value>,
    ai: Option<serde_json::Value>,
    automation: Option<serde_json::Value>,
    timelapse: Option<serde_json::Value>,
    faces: Option<serde_json::Value>,
    lpr: Option<serde_json::Value>,
    digest: Option<serde_json::Value>,
    smart_search: Option<serde_json::Value>,
    sound: Option<serde_json::Value>,
    watchdog: Option<serde_json::Value>,
    hwdecode: Option<serde_json::Value>,
    presence: Option<serde_json::Value>,
    push: Option<serde_json::Value>,
    server: Option<ServerUpdate>,
    /// The caller's own password and code, when `settings_need_proof` says so.
    #[serde(flatten)]
    proof: crate::account_http::MyProof,
}

/// Whether a command in a settings patch would change: to a new text. Left out,
/// masked, the same as now, or being cleared: not.
fn command_changes(cur: Option<&str>, patch: &Option<serde_json::Value>, key: &str) -> bool {
    let Some(val) = patch.as_ref().and_then(|p| p.get(key)) else { return false };
    match val {
        serde_json::Value::Null => false,
        serde_json::Value::String(s) => {
            let t = s.trim();
            !t.is_empty() && t != "<set>" && Some(t) != cur.map(str::trim)
        }
        _ => true,
    }
}

/// Where alerts go and whether they are heard. Someone with a stolen session must
/// not be able to quietly silence them or send them, with what they carry, somewhere else.
const ALERT_DESTINATIONS: &[&str] = &[
    "pushover_sound", "webhook_url", "image_post_url", "telegram_bot_token", "telegram_chat_id", "telegram_api_url", "ha_url", "ha_token", "ha_entity", "ntfy_url", "ntfy_token", "pushover_token", "pushover_user", "pushover_device", "mqtt_url", "mqtt_ca_file", "mqtt_prefix", "smtp_host", "smtp_port", "smtp_user", "smtp_password", "smtp_from", "smtp_tls", "email_to",
    // What the webhook is sent: a body its service refuses silences it.
    "webhook_body",
];

/// Which alert destinations a settings patch would change, compared after the
/// merge, so that masked values and what is left out count as unchanged. A patch
/// that does not merge is refused later anyway.
fn alert_destinations_changed(cur: &AlertConfig, patch: &Option<serde_json::Value>) -> Vec<&'static str> {
    use serde_json::Value;
    let Some(p) = patch else { return Vec::new() };
    let Ok(new) = merge_alerts(cur, p.clone()) else { return Vec::new() };
    let (Ok(a), Ok(b)) = (serde_json::to_value(cur), serde_json::to_value(&new)) else { return Vec::new() };
    let plain = |v: Option<&Value>| match v {
        None | Some(Value::Null) => Value::Null,
        Some(Value::String(s)) if s.trim().is_empty() => Value::Null,
        Some(Value::Array(l)) if l.is_empty() => Value::Null,
        Some(x) => x.clone(),
    };
    let mut out: Vec<&'static str> = ALERT_DESTINATIONS.iter().copied().filter(|k| plain(a.get(*k)) != plain(b.get(*k))).collect();
    // Compared for what they do, so that saving what a form shows is no change:
    // a link with or without its last slash, and the defaults spelled out.
    if link_text(&cur.link_url) != link_text(&new.link_url) {
        out.push("link_url");
    }
    if cur.system_alerts_on() != new.system_alerts_on() {
        out.push("system_alerts");
    }
    // Pictures sent to the services again, for every camera that follows it.
    if new.alert_picture != Some(false) && cur.alert_picture == Some(false) {
        out.push("alert_picture");
    }
    if cur.system_alert_secs() != new.system_alert_secs() {
        out.push("system_alert_minutes");
    }
    // Sirens offered to whoever can publish to the broker: a physical alarm.
    if new.mqtt_siren && !cur.mqtt_siren {
        out.push("mqtt_siren");
    }
    // Cameras switched off (no recording) by whoever can publish to the broker.
    if new.mqtt_camera_switch && !cur.mqtt_camera_switch {
        out.push("mqtt_camera_switch");
    }
    out
}

fn link_text(u: &Option<String>) -> &str {
    u.as_deref().map_or("", |u| u.trim().trim_end_matches('/'))
}

/// What a settings patch would change about where or whether alerts arrive: the
/// alert settings, and three other places. A push server taken off the list stops
/// the devices on it. The morning summary turned off or narrowed stops it telling.
/// The watchdog holds the plain "camera offline" alert back while it is working
/// on a camera, so turning it on, or letting it wait or try for longer, delays that
/// alert (up to a day); its quiet hours do not (the alert goes through then).
fn delivery_changes(cfg: &crate::config::Config, update: &SettingsUpdate) -> Vec<&'static str> {
    let mut out = alert_destinations_changed(&cfg.alerts, &update.alerts);
    if let Some(Ok(mut new)) = update.push.as_ref().map(|p| merge_section::<crate::config::PushConfig>(&cfg.push, p.clone())) {
        if new.sanitize().is_ok() && cfg.push.app_hosts.iter().any(|h| !new.app_hosts.contains(h)) {
            out.push("push.app_hosts");
        }
    }
    if let Some(Ok(new)) = update.digest.as_ref().map(|p| merge_section::<crate::config::DigestConfig>(&cfg.digest, p.clone())) {
        let set = |l: &[String]| l.iter().collect::<std::collections::BTreeSet<_>>().into_iter().cloned().collect::<Vec<_>>();
        if cfg.digest.enabled && !new.enabled {
            out.push("digest.enabled");
        }
        if cfg.digest.channels.as_deref().map(set) != new.channels.as_deref().map(set) {
            out.push("digest.channels");
        }
        if set(&cfg.digest.cameras) != set(&new.cameras) {
            out.push("digest.cameras");
        }
    }
    if let Some(Ok(mut new)) = update.watchdog.as_ref().map(|p| merge_section::<crate::config::WatchdogConfig>(&cfg.watchdog, p.clone())) {
        new.sanitize();
        if !cfg.watchdog.enabled && new.enabled {
            out.push("watchdog.enabled");
        }
        if new.minutes > cfg.watchdog.minutes {
            out.push("watchdog.minutes");
        }
        if new.max_per_day > cfg.watchdog.max_per_day {
            out.push("watchdog.max_per_day");
        }
    }
    out
}

/// Settings that run programs on this computer, and those that change where or
/// whether alerts arrive, take the caller's own password.
fn settings_need_proof(cfg: &crate::config::Config, update: &SettingsUpdate) -> bool {
    command_changes(cfg.alerts.action_command.as_deref(), &update.alerts, "action_command") || command_changes(cfg.odt.command.as_deref(), &update.odt, "command") || !delivery_changes(cfg, update).is_empty()
}

/// A new link for notifications that is no good, whoever asks: said before any
/// password or code is asked for or used up.
fn bad_link_url(cur: &AlertConfig, patch: &Option<serde_json::Value>) -> bool {
    let Some(Ok(new)) = patch.as_ref().map(|p| merge_alerts(cur, p.clone())) else { return false };
    link_text(&cur.link_url) != link_text(&new.link_url) && !link_text(&new.link_url).is_empty() && !crate::config::link_url_ok(link_text(&new.link_url))
}

/// Storage settings that can change while running. Fields left out keep
/// their current value; `folders` is only replaced when sent. `data_dir`
/// is accepted but ignored (it only changes with a restart).
#[derive(serde::Deserialize, Clone)]
struct StorageUpdate {
    segment_seconds: Option<u64>,
    retention_days: Option<u64>,
    max_mb: Option<u64>,
    min_free_percent: Option<u64>,
    event_keep_days: Option<u32>,
    sub_copy: Option<bool>,
    folders: Option<Vec<crate::config::FolderConfig>>,
    #[allow(dead_code)]
    data_dir: Option<serde_json::Value>,
    /// What a folder that is new or moved gets for "keep private", worked out
    /// before the settings lock is taken (it reads the disk).
    #[serde(skip)]
    defaults: std::collections::HashMap<std::path::PathBuf, bool>,
}

/// Reject folder lists a person can easily get wrong in the editor.
fn validate_folders(folders: &[crate::config::FolderConfig]) -> Result<(), String> {
    for (i, f) in folders.iter().enumerate() {
        if f.name.trim().is_empty() {
            return Err("a storage folder has no name".into());
        }
        if f.path.as_os_str().is_empty() {
            return Err(format!("storage folder '{}' has no path", f.name));
        }
        if folders[..i].iter().any(|o| o.name.eq_ignore_ascii_case(&f.name)) {
            return Err(format!("storage folder '{}' appears twice", f.name));
        }
    }
    if folders.iter().filter(|f| f.archive).count() > 1 {
        return Err("only one storage folder can be the archive".into());
    }
    Ok(())
}

/// A folder that still holds recordings must stay, under the same name and
/// path (otherwise its recordings could no longer be found or cleaned up).
fn folders_keep_recordings(in_use: &[(String, std::path::PathBuf, i64)], new: &[crate::config::FolderConfig]) -> Result<(), String> {
    for (name, path, bytes) in in_use {
        match new.iter().find(|f| &f.name == name) {
            None => return Err(format!("folder '{name}' still holds {} MB of recordings: move cameras off it and wait for them to age out (or set a small cap) before removing it", bytes / 1_048_576)),
            Some(f) if &f.path != path => return Err(format!("folder '{name}' still holds recordings at {}: its path cannot change", path.display())),
            _ => {}
        }
    }
    Ok(())
}

fn apply_storage_update(cur: &mut StorageConfig, u: StorageUpdate) {
    if let Some(v) = u.segment_seconds.filter(|v| *v > 0) {
        cur.segment_seconds = v;
    }
    // 0 days would delete every recording at the next pass: never accepted.
    if let Some(v) = u.retention_days.filter(|v| *v > 0) {
        cur.retention_days = v.min(3650);
    }
    if let Some(v) = u.max_mb {
        cur.max_mb = v;
    }
    if let Some(v) = u.min_free_percent {
        cur.min_free_percent = v.min(90);
    }
    if let Some(v) = u.event_keep_days {
        cur.event_keep_days = if v == 21 { None } else { Some(v.min(3650)) };
    }
    if let Some(v) = u.sub_copy {
        cur.sub_copy = v;
    }
    if let Some(mut f) = u.folders.clone() {
        for n in f.iter_mut() {
            // The same folder: by name, else by path (a rename).
            let old = cur.folders.iter().find(|o| o.name == n.name).or_else(|| cur.folders.iter().find(|o| o.path == n.path));
            let default = || u.defaults.get(&n.path).copied().unwrap_or(false);
            n.private = match old {
                // Same place (a rename or no change): what it was, including no value at all.
                Some(o) if o.path == n.path => n.private.or(o.private),
                // A moved folder is a new folder; the page sends no value for it unless the
                // person chose one. The old path is left as it is.
                _ => n.private.or_else(|| Some(default())),
            };
        }
        cur.folders = f;
    }
}

/// A folder added after this was introduced: on when new or empty, off when it
/// already holds files, and off where it cannot be made private.
fn new_folder_default(path: &std::path::Path) -> bool {
    if matches!(crate::lockdown::folder_state(path).0, "refused" | "unsupported") {
        return false;
    }
    let (exists, empty) = folder_contents(path);
    crate::lockdown::default_private_for_new(exists, !empty)
}

/// The recording folders whose "keep private" switch changed with this save:
/// (path, now on). A new folder with the switch on counts; a folder that
/// never had the switch is left alone.
fn privacy_changes(old: &[crate::config::FolderConfig], new: &[crate::config::FolderConfig]) -> Vec<(std::path::PathBuf, bool)> {
    let mut out = Vec::new();
    for f in new {
        let before = old.iter().find(|o| o.name == f.name).or_else(|| old.iter().find(|o| o.path == f.path));
        match before {
            Some(b) if b.path == f.path => match (b.private, f.private) {
                (p, Some(true)) if p != Some(true) => out.push((f.path.clone(), true)),
                (Some(true), Some(false)) => out.push((f.path.clone(), false)),
                _ => {}
            },
            // A moved or new folder: switched on if it says so; the old path stays as it is.
            _ if f.private == Some(true) => out.push((f.path.clone(), true)),
            _ => {}
        }
    }
    out
}

/// Folders that had no value and now say "off" at the same place: opened
/// again only if they really are private (the page shows a private folder
/// with no value as on, and turning it off must open it).
fn unset_to_off(old: &[crate::config::FolderConfig], new: &[crate::config::FolderConfig]) -> Vec<std::path::PathBuf> {
    new.iter()
        .filter(|f| f.private == Some(false))
        .filter(|f| old.iter().any(|o| o.name == f.name && o.path == f.path && o.private.is_none()))
        .map(|f| f.path.clone())
        .collect()
}

/// What each new or moved recording folder gets for "keep private", worked out
/// here, off the async workers and before the settings lock is taken: it reads
/// the disk (and a dead network path must not hold the lock up).
async fn fill_folder_defaults(engine: &Engine, update: &mut SettingsUpdate) {
    let Some(s) = update.storage.as_mut() else { return };
    let Some(folders) = s.folders.clone() else { return };
    let current = engine.config.lock().unwrap().storage.folders.clone();
    let todo: Vec<std::path::PathBuf> = folders.iter().filter(|n| n.private.is_none() && !current.iter().any(|o| o.path == n.path)).map(|n| n.path.clone()).collect();
    if todo.is_empty() {
        return;
    }
    s.defaults = tokio::task::spawn_blocking(move || todo.into_iter().map(|p| { let d = new_folder_default(&p); (p, d) }).collect::<std::collections::HashMap<_, _>>()).await.unwrap_or_default();
}

async fn update_settings(
    State(engine): State<Arc<Engine>>,
    axum::Extension(caller): axum::Extension<Caller>,
    headers: axum::http::HeaderMap,
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>,
    Json(mut update): Json<SettingsUpdate>,
) -> Response {
    fill_folder_defaults(&engine, &mut update).await;
    if bad_link_url(&engine.config.lock().unwrap().alerts, &update.alerts) {
        return Json(serde_json::json!({ "error": "this server's address for links must start with http:// or https://, with no user name or password in it" })).into_response();
    }
    let sensitive = settings_need_proof(&engine.config.lock().unwrap(), &update);
    // Before any password is asked for and before anyone is told: a change that
    // will be refused anyway does neither.
    if sensitive {
        if let Some(e) = settings_refusal(&engine, &update).await {
            return Json(serde_json::json!({ "error": e })).into_response();
        }
    }
    let proved = caller.0 != "(open)" && sensitive;
    if proved {
        if let Err(r) = crate::account_http::prove_admin(&engine, &caller.0, peer.ip(), &headers, &update.proof, caller.1).await {
            return r;
        }
        // (Before anyone is told: a CA file that will be refused.)
        let ca = {
            let cur = engine.config.lock().unwrap().alerts.clone();
            match update.alerts.clone().map(|a| merge_alerts(&cur, a)) {
                Some(Ok(new)) => Some((cur, new)),
                _ => None,
            }
        };
        if let Some((cur, new)) = ca {
            if let Err(e) = tokio::task::spawn_blocking(move || mqtt_ca_check(&cur, &new)).await.unwrap_or(Ok(())) {
                return Json(serde_json::json!({ "error": e })).into_response();
            }
        }
        // The old destinations hear of it first: whoever is changing them may be
        // silencing alerts. (Not waiting long for a service that does not answer.)
        let (old, changed) = {
            let cfg = engine.config.lock().unwrap();
            (cfg.alerts.clone(), delivery_changes(&cfg, &update))
        };
        if !changed.is_empty() {
            let site = crate::links::own_name(&engine);
            let fields = changed.join(", ");
            let _ = engine.db.insert_audit(&caller.0, &peer.ip().to_string(), "alert destinations changed", &fields, 200);
            let (who, ip) = (caller.0.clone(), peer.ip());
            let told = tokio::task::spawn_blocking(move || {
                crate::engine::system_alerts::send(&old, &format!("{site}: alert destinations being changed"), &format!("{who} is changing where or whether alerts go, from {ip} ({fields}). This may be the last message here. If that was not meant to happen, check Settings, Alerts, and change that password."), true);
            });
            let _ = tokio::time::timeout(std::time::Duration::from_secs(10), told).await;
        }
    }
    apply_settings(engine, update, caller, proved, peer.ip()).await.into_response()
}

/// What applying a settings change has to do afterwards.
#[derive(Default)]
struct SettingsEffects {
    reload_ai: bool,
    restart_sub_copy: bool,
    reload_faces: bool,
    reload_lpr: bool,
    reload_smart: bool,
    reload_sound: bool,
    profiles_changed: bool,
    presence_changed: bool,
}

/// Merge a settings change into `cfg` (the HTTPS section apart: see
/// `check_server_update`). The refusal is what the caller is told; nothing but
/// `cfg` is touched, so it can also be tried on a copy first.
fn merge_settings(cfg: &mut crate::config::Config, update: &SettingsUpdate, in_use: &[(String, std::path::PathBuf, i64)]) -> Result<SettingsEffects, String> {
    let mut fx = SettingsEffects::default();
    if let Some(m) = update.motion.clone() {
        match merge_section::<MotionConfig>(&cfg.motion, m) {
            Ok(v) => cfg.motion = v,
            Err(e) => return Err(format!("motion: {e}").into()),
        }
    }
    if let Some(s) = update.storage.clone() {
        if let Some(f) = &s.folders {
            if let Err(e) = validate_folders(f) {
                return Err(format!("storage: {e}").into());
            }
            if let Err(e) = folders_keep_recordings(&in_use, f) {
                return Err(format!("storage: {e}").into());
            }
        }
        let had = cfg.storage.sub_copy;
        apply_storage_update(&mut cfg.storage, s);
        // Cameras whose sessions record differently now.
        if cfg.storage.sub_copy != had {
            fx.restart_sub_copy = true;
        }
    }
    if let Some(a) = update.alerts.clone() {
        let m = merge_alerts(&cfg.alerts, a)?;
        // A new broker address is checked now, in plain words (it is used at
        // the next start); its CA file only once the password is proved
        // (`mqtt_ca_check`).
        if m.mqtt_url != cfg.alerts.mqtt_url || m.mqtt_ca_file != cfg.alerts.mqtt_ca_file {
            crate::mqtt::check_settings(m.mqtt_url.as_deref(), m.mqtt_ca_file.as_deref(), false).map_err(|e| format!("{e:#}"))?;
        }
        cfg.alerts = m;
    }
    if let Some(o) = update.odt.clone() {
        match merge_section::<OdtConfig>(&cfg.odt, o) {
            Ok(v) => cfg.odt = v,
            Err(e) => return Err(format!("odt: {e}").into()),
        }
    }
    if let Some(a) = update.ai.clone() {
        match merge_section::<crate::config::AiConfig>(&cfg.ai, a) {
            Ok(v) => {
                if v.model != cfg.ai.model || v.enabled != cfg.ai.enabled || v.threads != cfg.ai.threads || v.gpu != cfg.ai.gpu || v.gpu_name != cfg.ai.gpu_name || v.gpu_memory_mb != cfg.ai.gpu_memory_mb {
                    fx.reload_ai = true;
                }
                cfg.ai = v;
            }
            Err(e) => return Err(format!("ai: {e}").into()),
        }
    }
    if let Some(f) = update.faces.clone() {
        match merge_section::<crate::config::FacesConfig>(&cfg.faces, f) {
            Ok(mut v) => {
                v.sanitize();
                if v.enabled != cfg.faces.enabled {
                    fx.reload_faces = true;
                }
                cfg.faces = v;
            }
            Err(e) => return Err(format!("faces: {e}").into()),
        }
    }
    if let Some(f) = update.lpr.clone() {
        match merge_section::<crate::config::LprConfig>(&cfg.lpr, f) {
            Ok(mut v) => {
                v.sanitize();
                if v.enabled != cfg.lpr.enabled {
                    fx.reload_lpr = true;
                }
                cfg.lpr = v;
            }
            Err(e) => return Err(format!("license plates: {e}").into()),
        }
    }
    if let Some(f) = update.digest.clone() {
        match merge_section::<crate::config::DigestConfig>(&cfg.digest, f) {
            Ok(v) => match v.check() {
                Ok(()) => cfg.digest = v,
                Err(e) => return Err(e.into()),
            },
            Err(e) => return Err(format!("morning summary: {e}").into()),
        }
    }
    if let Some(f) = update.smart_search.clone() {
        match merge_section::<crate::config::SmartSearchConfig>(&cfg.smart_search, f) {
            Ok(v) => {
                if v.enabled != cfg.smart_search.enabled {
                    fx.reload_smart = true;
                }
                cfg.smart_search = v;
            }
            Err(e) => return Err(format!("smart search: {e}").into()),
        }
    }
    if let Some(f) = update.sound.clone() {
        match merge_section::<crate::config::SoundConfig>(&cfg.sound, f) {
            Ok(v) => {
                if v.labels != cfg.sound.labels {
                    fx.reload_sound = true;
                }
                cfg.sound = v;
            }
            Err(e) => return Err(format!("sound: {e}").into()),
        }
    }
    if let Some(w) = update.watchdog.clone() {
        match merge_section::<crate::config::WatchdogConfig>(&cfg.watchdog, w) {
            Ok(mut v) => {
                if v.quiet_hours.as_deref().is_some_and(|q| !q.trim().is_empty() && crate::config::parse_schedule(q).is_none()) {
                    return Err("watchdog: write quiet hours like 22:00-06:00".into());
                }
                v.sanitize();
                cfg.watchdog = v;
            }
            Err(e) => return Err(format!("watchdog: {e}").into()),
        }
    }
    if let Some(h) = update.hwdecode.clone() {
        match merge_section::<crate::hwdecode::HwDecodeConfig>(&cfg.hwdecode, h) {
            Ok(mut v) => {
                let Some(p) = crate::hwdecode::Prefer::parse(&v.prefer) else {
                    return Err("hardware decoding: prefer must be auto, nvidia, intel or off".into());
                };
                if v.nvidia_min_free_mb > crate::hwdecode::MAX_MIN_FREE_MB {
                    return Err(format!("hardware decoding: the NVIDIA memory to keep free is at most {} MB", crate::hwdecode::MAX_MIN_FREE_MB).into());
                }
                v.prefer = p.name().to_string();
                cfg.hwdecode = v;
            }
            Err(e) => return Err(format!("hwdecode: {e}").into()),
        }
    }
    if let Some(p) = update.presence.clone() {
        match merge_section::<crate::config::PresenceConfig>(&cfg.presence, p) {
            Ok(mut v) => {
                v.sanitize();
                cfg.presence = v;
                fx.presence_changed = true;
            }
            Err(e) => return Err(format!("presence: {e}").into()),
        }
    }
    if let Some(p) = update.push.clone() {
        match merge_section::<crate::config::PushConfig>(&cfg.push, p) {
            Ok(mut v) => {
                if let Err(e) = v.sanitize() {
                    return Err(format!("push servers for apps: {e}").into());
                }
                cfg.push = v;
            }
            Err(e) => return Err(format!("push: {e}").into()),
        }
    }
    if let Some(t) = update.timelapse.clone() {
        match merge_section::<crate::config::TimelapseConfig>(&cfg.timelapse, t) {
            Ok(v) => cfg.timelapse = v,
            Err(e) => return Err(format!("timelapse: {e}").into()),
        }
    }
    if let Some(a) = update.automation.clone() {
        match merge_section::<crate::config::AutomationConfig>(&cfg.automation, a) {
            Ok(v) => {
                if let Err(e) = v.validate() {
                    return Err(format!("automation: {e}").into());
                }
                fx.profiles_changed = true;
                cfg.automation = v;
            }
            Err(e) => return Err(format!("automation: {e}").into()),
        }
    }
    // (Also when only the profiles changed: one may have been removed.)
    if fx.presence_changed || fx.profiles_changed {
        if let Err(e) = cfg.presence.validate(&cfg.automation) {
            return Err(format!("presence: {e}").into());
        }
    }
    Ok(fx)
}

/// Folders that still hold recordings cannot be removed or moved.
fn folders_in_use(engine: &Engine) -> Vec<(String, std::path::PathBuf, i64)> {
    let folders = engine.config.lock().unwrap().storage.folders.clone();
    folders.into_iter().map(|f| { let b = engine.db.folder_bytes(&f.name).unwrap_or(0); (f.name, f.path, b) }).filter(|f| f.2 > 0).collect()
}

/// HTTPS settings, checked first (reads the certificate files: off the async
/// workers). The new settings and a note about the certificate, if any.
async fn check_server_update(engine: &Engine, u: ServerUpdate) -> Result<(crate::config::ServerConfig, Option<String>), String> {
    let (cur, data_dir, links, helpers) = {
        let c = engine.config.lock().unwrap();
        (c.server.clone(), c.storage.data_dir.clone(), c.links.len(), c.helpers.len())
    };
    let cur2 = cur.clone();
    let checked = tokio::task::spawn_blocking(move || {
        let v = apply_server_update(&cur2, u)?;
        // HTTPS with AmberSight's own certificate authority, not
        // running yet: check now that the next start can set it up.
        let running_ca = crate::tls::current().is_some_and(|r| r.info().mode == "private-ca");
        if v.tls && v.tls_cert.is_none() && !running_ca {
            crate::tls::check_private_ca(&data_dir)?;
        }
        Ok::<_, String>(v)
    })
    .await;
    match checked {
        Ok(Ok(v)) => {
            let note = own_cert_warning(&cur, &v, links, helpers);
            Ok((v, note))
        }
        Ok(Err(e)) => Err(format!("HTTPS: {e}")),
        Err(e) => Err(format!("HTTPS: {e}")),
    }
}

/// A changed MQTT CA file, read and checked. Only after the caller's password
/// is proved (a CA file change always needs it): the answer tells what is at
/// a path, so a session without the password must not get it.
fn mqtt_ca_check(cur: &AlertConfig, new: &AlertConfig) -> Result<(), String> {
    if new.mqtt_url != cur.mqtt_url || new.mqtt_ca_file != cur.mqtt_ca_file {
        crate::mqtt::check_settings(new.mqtt_url.as_deref(), new.mqtt_ca_file.as_deref(), true).map_err(|e| format!("{e:#}"))?;
    }
    Ok(())
}

/// What `apply_settings` would refuse in this change, tried on a copy: a change
/// that will fail anyway asks for no password and tells no one.
async fn settings_refusal(engine: &Engine, update: &SettingsUpdate) -> Option<String> {
    if let Some(u) = update.server.clone() {
        if let Err(e) = check_server_update(engine, u).await {
            return Some(e);
        }
    }
    let in_use = folders_in_use(engine);
    let mut cfg = engine.config.lock().unwrap().clone();
    merge_settings(&mut cfg, update, &in_use).err()
}

async fn apply_settings(engine: Arc<Engine>, mut update: SettingsUpdate, caller: Caller, proved: bool, ip: std::net::IpAddr) -> Json<serde_json::Value> {
    let mut server_changed = false;
    let fx;
    let in_use = folders_in_use(&engine);
    let mut own_cert_note: Option<String> = None;
    let old_folders;
    let new_server = match update.server.take() {
        Some(u) => match check_server_update(&engine, u).await {
            Ok((v, note)) => {
                own_cert_note = note;
                Some(v)
            }
            Err(e) => return Json(serde_json::json!({ "error": e })),
        },
        None => None,
    };
    {
        // Work on a copy: a section that fails leaves everything as it was.
        let mut live = engine.config.lock().unwrap();
        // (Checked again now the slow check is over: the caller as it is now, and the
        // commands as they are now.)
        if proved && (!crate::users_http::caller_may_change_accounts(&live, &caller.0) || crate::auth::generation(&caller.0) != caller.1) {
            return Json(serde_json::json!({ "error": "this account changed meanwhile: try again" }));
        }
        if !proved && caller.0 != "(open)" && settings_need_proof(&live, &update) {
            return Json(serde_json::json!({ "error": "the settings changed meanwhile: try again" }));
        }
        let mut cfg = live.clone();
        old_folders = live.storage.folders.clone();
        let merged = merge_settings(&mut cfg, &update, &in_use).and_then(|f| mqtt_ca_check(&live.alerts, &cfg.alerts).map(|_| f));
        fx = match merged {
            Ok(f) => f,
            Err(e) => return Json(serde_json::json!({ "error": e })),
        };
        if let Some(v) = new_server {
            server_changed = v.tls_names != cfg.server.tls_names;
            cfg.server.tls = v.tls;
            cfg.server.tls_names = v.tls_names;
            cfg.server.tls_cert = v.tls_cert;
            cfg.server.tls_key = v.tls_key;
        }
        *live = cfg;
        // Decoders that follow Auto move at their next keyframe.
        if crate::hwdecode::set_min_free_mb(live.hwdecode.nvidia_min_free_mb) {
            tracing::info!("hardware decoding: NVIDIA memory kept free is now {} MB", live.hwdecode.nvidia_min_free_mb);
        }
        if crate::hwdecode::set_prefer(live.hwdecode.sanitized().0) {
            tracing::info!("hardware decoding: Settings now prefer {}", live.hwdecode.prefer);
        }
        if let Err(e) = live.save(&engine.config_path) {
            return Json(serde_json::json!({ "error": format!("the settings apply now, but could not be saved to the config file: {e:#}") }));
        }
    }
    // Recording folders switched to or from private: done on the background
    // thread, never in the way of recording. Said in the audit log.
    let (changes, was_unset) = {
        let now = engine.config.lock().unwrap().storage.folders.clone();
        (privacy_changes(&old_folders, &now), unset_to_off(&old_folders, &now))
    };
    for path in was_unset {
        let _ = engine.db.insert_audit(&caller.0, &ip.to_string(), "recording folder: asked to open it again (it had no setting)", &path.to_string_lossy(), 200);
        crate::lockdown::apply_switch_off_if_private(&path);
    }
    for (path, on) in changes {
        let _ = engine.db.insert_audit(&caller.0, &ip.to_string(), if on { "recording folder: asked to make it private" } else { "recording folder: asked to open it again" }, &path.to_string_lossy(), 200);
        crate::lockdown::apply_switch(&path, on);
    }
    let (server, data_dir) = {
        let c = engine.config.lock().unwrap();
        (c.server.clone(), c.storage.data_dir.clone())
    };
    let restart_needed = https_restart_needed(&server);
    // New extra names go on the certificate now (no restart needed).
    let mut https_warning: Option<String> = own_cert_note;
    if let (true, Some(rt)) = (server_changed, crate::tls::current()) {
        let (s2, rt2) = (server.clone(), rt.clone());
        match tokio::task::spawn_blocking(move || rt2.refresh(&s2, &data_dir)).await {
            Ok(Err(e)) => https_warning = join_warning(https_warning, format!("The certificate could not be renewed for the new names: {e:#}")),
            _ => {
                let info = rt.info();
                if info.mode == "private-ca" {
                    let left: Vec<String> = server.tls_names.iter().filter(|n| !info.names.contains(n)).cloned().collect();
                    if !left.is_empty() {
                        https_warning = join_warning(https_warning, format!("The certificate cannot cover {}: AmberSight's certificate authority only vouches for home-network names (ending in .lan, .local, .home.arpa or .internal, and this computer's name), home-network and Tailscale (100.x) addresses, and the names it was made with. Other names, such as a Tailscale .ts.net name, are only covered by a certificate authority made with them (add them before HTTPS is first turned on) or by your own certificate (Advanced)", left.join(", ")));
                    }
                }
            }
        }
    }
    if fx.profiles_changed {
        engine.reapply_profile();
    }
    // (A profile presence names may have come or gone.)
    if fx.presence_changed || fx.profiles_changed {
        let e = engine.clone();
        let _ = tokio::task::spawn_blocking(move || e.presence_evaluate(None)).await;
    }
    // The built-in model is swapped in (or out) right away.
    // Cameras whose sessions record differently now: continuous ones with a
    // sub stream, by their running settings (profile included) and real ids.
    if fx.restart_sub_copy {
        let ids: Vec<usize> = engine
            .cameras
            .read()
            .unwrap()
            .iter()
            .flatten()
            .filter(|h| {
                let c = h.running.read().unwrap();
                c.record && !c.record_motion_only && !c.record_sub && c.sub_url.as_deref().is_some_and(|u| !u.is_empty())
            })
            .map(|h| h.id)
            .collect();
        for id in ids {
            engine.restart_camera(id);
        }
    }
    if fx.reload_sound {
        let e = engine.clone();
        let _ = tokio::task::spawn_blocking(move || e.reload_sound()).await;
    }
    if fx.reload_smart {
        let e = engine.clone();
        let _ = tokio::task::spawn_blocking(move || e.reload_smart()).await;
    }
    if fx.reload_faces {
        let e = engine.clone();
        if let Ok(Err(err)) = tokio::task::spawn_blocking(move || e.reload_faces()).await {
            return Json(serde_json::json!({ "result": "success", "restart_needed": restart_needed, "warning": format!("face models not loaded: {err:#}") }));
        }
    }
    if fx.reload_lpr {
        let e = engine.clone();
        // Turned on without the models: fetch them now.
        if e.config.lock().unwrap().lpr.enabled && !crate::lpr::models_present(&e.lpr_models_dir()) {
            e.start_lpr_download();
        }
        if let Ok(Err(err)) = tokio::task::spawn_blocking(move || e.reload_lpr()).await {
            return Json(serde_json::json!({ "result": "success", "restart_needed": restart_needed, "warning": format!("plate models not loaded: {err:#}") }));
        }
    }
    if fx.reload_ai {
        let e = engine.clone();
        if let Ok(Err(err)) = tokio::task::spawn_blocking(move || e.reload_ai()).await {
            return Json(serde_json::json!({ "result": "success", "restart_needed": restart_needed, "warning": format!("AI model not loaded: {err:#}") }));
        }
    }
    match https_warning {
        Some(w) => Json(serde_json::json!({ "result": "success", "restart_needed": restart_needed, "warning": w })),
        None => Json(serde_json::json!({ "result": "success", "restart_needed": restart_needed })),
    }
}

#[cfg(test)]
mod proxy_tests {
    use super::*;

    #[test]
    fn a_check_says_yes_for_recordings_or_a_good_clip_and_why_not_otherwise() {
        use crate::engine::playback::EventClipAt;
        let c = EventClipAt { path: "x".into(), start_ms: 0, end_ms: 20_000 };
        assert!(download_check_verdict(true, None, 0, 100_000).is_ok());
        assert!(download_check_verdict(false, Some(&c), 0, 30_000).is_ok());
        assert!(download_check_verdict(false, Some(&c), 0, 100_000).is_err());
        assert_eq!(download_check_verdict(false, None, 0, 1000).unwrap_err(), "no recording covers that window");
    }

    #[test]
    fn an_export_is_refused_when_the_event_clip_shows_under_half() {
        use crate::engine::playback::EventClipAt;
        let c = |a: i64, b: i64| EventClipAt { path: "x".into(), start_ms: a, end_ms: b };
        // The clip covers 20 s of a 30 s window: fine. Of a 100 s window: refused.
        assert!(event_clip_export_problem(&c(0, 20_000), 0, 30_000).is_none());
        let why = event_clip_export_problem(&c(0, 20_000), 0, 100_000).unwrap();
        assert!(why.contains("saved event clips"), "{why}");
        // A clip outside the window shows nothing.
        assert!(event_clip_export_problem(&c(0, 10_000), 50_000, 100_000).is_some());
    }

    #[test]
    fn visitor_address_only_from_a_trusted_proxy() {
        let ip = |s: &str| s.parse::<std::net::IpAddr>().unwrap();
        let mut h = axum::http::HeaderMap::new();
        h.insert("x-forwarded-for", "203.0.113.9, 198.51.100.7".parse().unwrap());
        let docker = vec!["172.17.0.0/16".to_string()];
        // The proxy's own entry is the last one.
        assert_eq!(forwarded_client(ip("172.17.0.1"), &docker, &h), Some(ip("198.51.100.7")));
        // Not a trusted proxy, or none configured: the header is ignored.
        assert_eq!(forwarded_client(ip("192.0.2.5"), &docker, &h), None);
        assert_eq!(forwarded_client(ip("172.17.0.1"), &[], &h), None);
        // No header, or junk in it.
        assert_eq!(forwarded_client(ip("172.17.0.1"), &docker, &axum::http::HeaderMap::new()), None);
        let mut bad = axum::http::HeaderMap::new();
        bad.insert("x-forwarded-for", "not-an-ip".parse().unwrap());
        assert_eq!(forwarded_client(ip("172.17.0.1"), &docker, &bad), None);
        for (h, want) in [("1.2.3.4:5678", "1.2.3.4"), ("[2001:db8::1]", "2001:db8::1"), ("[2001:db8::1]:443", "2001:db8::1"), ("2001:db8::2", "2001:db8::2")] {
            let mut x = axum::http::HeaderMap::new();
            x.insert("x-forwarded-for", h.parse().unwrap());
            assert_eq!(forwarded_client(ip("172.17.0.1"), &docker, &x), Some(ip(want)), "{h}");
        }
        let mut p = axum::http::HeaderMap::new();
        p.insert("x-forwarded-proto", "https".parse().unwrap());
        assert!(forwarded_https(&p));
        p.insert("x-forwarded-proto", "http".parse().unwrap());
        assert!(!forwarded_https(&p));
        assert!(!forwarded_https(&axum::http::HeaderMap::new()));
        // Single addresses, IPv6 and IPv4-mapped forms.
        assert!(ip_in(ip("127.0.0.1"), "127.0.0.1"));
        assert!(!ip_in(ip("127.0.0.2"), "127.0.0.1"));
        assert!(ip_in(ip("::ffff:172.17.0.1"), "172.17.0.0/16"));
        assert!(ip_in(ip("fd7a:115c:a1e0::5"), "fd7a:115c:a1e0::/48"));
        assert!(!ip_in(ip("10.0.0.1"), "garbage"));
        assert!(ip_in(ip("10.1.2.3"), "0.0.0.0/0"));
        let w = |l: &[&str]| trusted_proxy_warnings(&l.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert!(w(&["127.0.0.1", "172.17.0.1", "172.17.0.0/16", "fd7a:115c:a1e0::/48"]).is_empty());
        assert!(w(&["0.0.0.0/0"])[0].contains("very wide"));
        assert!(w(&["::/0"])[0].contains("very wide"));
        assert!(w(&["10.0.0.0/8"])[0].contains("very wide"));
        assert!(w(&["proxy.lan"])[0].contains("not an address"));
        assert!(w(&["10.0.0.1/abc"])[0].contains("bad range"));
    }
}

#[cfg(test)]
mod range_tests {
    use super::*;

    #[test]
    fn range_parsing() {
        let len = 1000;
        assert_eq!(parse_range("bytes=0-99", len), Some(Ok((0, 99))));
        assert_eq!(parse_range("bytes=900-", len), Some(Ok((900, 999))));
        assert_eq!(parse_range("bytes=-100", len), Some(Ok((900, 999))));
        assert_eq!(parse_range("bytes=990-5000", len), Some(Ok((990, 999))));
        assert_eq!(parse_range("bytes=1000-", len), Some(Err(())));
        assert_eq!(parse_range("bytes=50-10", len), Some(Err(())));
        assert_eq!(parse_range("bytes=0-1,5-9", len), None);
        assert_eq!(parse_range("items=0-1", len), None);
        // Open-ended requests on a large clip get the whole rest (Android's
        // player reads only what one answer says it holds).
        let big = 100 * 1024 * 1024;
        assert_eq!(parse_range("bytes=0-", big), Some(Ok((0, big - 1))));
    }
}

#[cfg(test)]
mod origin_tests {
    use super::*;

    fn req(version: axum::http::Version, uri: &str, headers: &[(&str, &str)]) -> Request {
        let mut b = axum::http::Request::builder().version(version).uri(uri).method("POST");
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        b.body(Body::empty()).unwrap()
    }

    fn allowed(r: &Request) -> bool {
        same_origin(r.headers(), request_host(r).as_deref())
    }

    #[test]
    fn other_sites_are_refused() {
        let h1 = axum::http::Version::HTTP_11;
        assert!(allowed(&req(h1, "/api/x", &[("host", "nvr:8090")])));
        assert!(allowed(&req(h1, "/api/x", &[("host", "nvr:8090"), ("origin", "https://nvr:8090")])));
        assert!(allowed(&req(h1, "/api/x", &[("host", "NVR:8090"), ("origin", "https://nvr:8090")])));
        assert!(!allowed(&req(h1, "/api/x", &[("host", "nvr:8090"), ("origin", "https://evil.example")])));
        assert!(!allowed(&req(h1, "/api/x", &[("host", "nvr:8090"), ("origin", "null")])));
        assert!(!allowed(&req(h1, "/api/x", &[("origin", "https://nvr:8090")])));
        // HTTP/2 (browsers over HTTPS): no Host header, the address is in the URI.
        let h2 = axum::http::Version::HTTP_2;
        assert!(allowed(&req(h2, "https://nvr:8090/api/x", &[("origin", "https://nvr:8090")])));
        assert!(!allowed(&req(h2, "https://nvr:8090/api/x", &[("origin", "https://evil.example")])));
    }
}

#[cfg(test)]
mod settings_tests {
    use super::*;

    #[test]
    fn a_plug_password_is_kept_only_for_the_same_switch() {
        let cam = |host: &str, pw: &str| -> CameraConfig {
            toml::from_str(&format!(
                "name = \"c\"\nurl = \"rtsp://10.0.0.5/s\"\n[watchdog.power]\nkind = \"shelly\"\nhost = \"{host}\"\npassword = \"{pw}\"\n"
            ))
            .unwrap()
        };
        let pw = |c: &CameraConfig| c.watchdog.as_ref().unwrap().power.as_ref().unwrap().password.clone();
        let cur = cam("10.0.0.50", "secret");
        let mut same = cam("10.0.0.50", "");
        keep_power_password(&mut same, &cur);
        assert_eq!(pw(&same), "secret");
        let mut moved = cam("10.1.2.99", "");
        keep_power_password(&mut moved, &cur);
        assert_eq!(pw(&moved), "", "a new address must not get the old password");
    }

    #[test]
    fn private_switch_defaults_and_changes() {
        let dir = std::env::temp_dir().join(format!("amb-priv-{}", std::process::id()));
        let full = dir.join("full");
        std::fs::create_dir_all(&full).unwrap();
        std::fs::write(full.join("a.txt"), "x").unwrap();
        let full3 = dir.join("full3");
        std::fs::create_dir_all(&full3).unwrap();
        std::fs::write(full3.join("c.txt"), "x").unwrap();
        let mk = |n: &str, p: &std::path::Path, v: Option<bool>| crate::config::FolderConfig { name: n.into(), path: p.into(), max_mb: 0, archive: false, private: v };
        let mut cur = StorageConfig::default();
        // An upgrade: the folder had no value and the page sends none back. Untouched.
        cur.folders.push(mk("old", &full, None));
        let send = |cur: &mut StorageConfig, f: Vec<crate::config::FolderConfig>| {
            let mut u: StorageUpdate = serde_json::from_value(serde_json::json!({ "folders": f })).unwrap();
            for n in u.folders.clone().unwrap() {
                u.defaults.insert(n.path.clone(), new_folder_default(&n.path));
            }
            apply_storage_update(cur, u);
        };
        let before = cur.folders.clone();
        send(&mut cur, vec![mk("old", &full, None)]);
        assert_eq!(cur.folders[0].private, None);
        assert!(privacy_changes(&before, &cur.folders).is_empty());
        // New folders: nothing there yet -> on; holds files -> off; empty -> on.
        let empty = dir.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        send(&mut cur, vec![mk("old", &full, None), mk("fresh", &dir.join("nope"), None), mk("full3", &full3, None), mk("empty", &empty, None)]);
        let p = |c: &StorageConfig, n: &str| c.folders.iter().find(|f| f.name == n).unwrap().private;
        assert_eq!((p(&cur, "old"), p(&cur, "fresh"), p(&cur, "full3"), p(&cur, "empty")), (None, Some(true), Some(false), Some(true)));
        // An older page that leaves the value out keeps what was set.
        send(&mut cur, vec![mk("fresh", &dir.join("nope"), None)]);
        assert_eq!(p(&cur, "fresh"), Some(true));
        // Flipping: on is applied, off puts it back, and an untouched value does nothing.
        let on = vec![mk("old", &full, Some(true))];
        assert_eq!(privacy_changes(&before, &on), vec![(full.clone(), true)]);
        assert!(privacy_changes(&on, &on).is_empty());
        assert_eq!(privacy_changes(&on, &[mk("old", &full, Some(false))]), vec![(full.clone(), false)]);
        assert!(privacy_changes(&before, &[mk("old", &full, Some(false))]).is_empty());
        // ...but an unset folder switched off is opened if it is really private.
        assert_eq!(unset_to_off(&before, &[mk("old", &full, Some(false))]), vec![full.clone()]);
        assert!(unset_to_off(&before, &[mk("old", &full, None)]).is_empty());
        assert!(unset_to_off(&on, &[mk("old", &full, Some(false))]).is_empty());
        // A rename keeps the value, including no value.
        cur.folders = vec![mk("old", &full, None)];
        send(&mut cur, vec![mk("renamed", &full, None)]);
        assert_eq!(p(&cur, "renamed"), None);
        // A moved folder is a new folder: the carried value is replaced by the default rule,
        // and nothing is done to the old path.
        let full2 = dir.join("full2");
        std::fs::create_dir_all(&full2).unwrap();
        std::fs::write(full2.join("b.txt"), "x").unwrap();
        cur.folders = vec![mk("a", &full, Some(true))];
        let before = cur.folders.clone();
        send(&mut cur, vec![mk("a", &full2, None)]);
        assert_eq!(p(&cur, "a"), Some(false), "a folder with files does not start private");
        assert!(privacy_changes(&before, &cur.folders).is_empty());
        send(&mut cur, vec![mk("a", &full, Some(true))]);
        assert_eq!(p(&cur, "a"), Some(true), "a different value than the old path had is a choice, and is kept");
        cur.folders = vec![mk("a", &full, Some(true))];
        send(&mut cur, vec![mk("a", &empty, None)]);
        assert_eq!(p(&cur, "a"), Some(true));
        // A value sent with a moved folder is the person's choice, even if it equals the old one.
        cur.folders = vec![mk("a", &full, Some(true))];
        send(&mut cur, vec![mk("a", &full2, Some(true))]);
        assert_eq!(p(&cur, "a"), Some(true));
        // Where it cannot be made private, the default is off.
        let top = std::path::Path::new(if cfg!(windows) { r"C:\" } else { "/" });
        send(&mut cur, vec![mk("root", top, None)]);
        assert_eq!(p(&cur, "root"), Some(false));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn storage_update_keeps_folders_and_data_dir() {
        let mut cur = StorageConfig::default();
        cur.folders.push(crate::config::FolderConfig { name: "nas".into(), path: "/mnt/nas".into(), max_mb: 10, archive: true, private: None });
        let before_dir = cur.data_dir.clone();
        // What the settings dialog sends: no folders, a data_dir string.
        let u: StorageUpdate = serde_json::from_value(serde_json::json!({
            "data_dir": "/somewhere/else", "segment_seconds": 7, "retention_days": 3, "max_mb": 99
        }))
        .unwrap();
        apply_storage_update(&mut cur, u);
        assert_eq!(cur.folders.len(), 1);
        assert_eq!(cur.data_dir, before_dir);
        assert_eq!((cur.segment_seconds, cur.retention_days, cur.max_mb), (7, 3, 99));
        assert_eq!(cur.min_free_percent, 10, "left out: unchanged");
        // Back to Automatic, keeping 15% free (never more than 90%).
        apply_storage_update(&mut cur, serde_json::from_value(serde_json::json!({ "max_mb": 0, "min_free_percent": 15 })).unwrap());
        assert_eq!((cur.max_mb, cur.min_free_percent), (0, 15));
        apply_storage_update(&mut cur, serde_json::from_value(serde_json::json!({ "min_free_percent": 400 })).unwrap());
        assert_eq!(cur.min_free_percent, 90);
        let f = |n: &str, p: &str, a: bool| crate::config::FolderConfig { name: n.into(), path: p.into(), max_mb: 0, archive: a, private: None };
        assert!(validate_folders(&[f("a", "/x", true), f("b", "/y", false)]).is_ok());
        assert!(validate_folders(&[f("", "/x", false)]).is_err());
        assert!(validate_folders(&[f("a", "", false)]).is_err());
        assert!(validate_folders(&[f("a", "/x", false), f("A", "/y", false)]).unwrap_err().contains("twice"));
        assert!(validate_folders(&[f("a", "/x", true), f("b", "/y", true)]).unwrap_err().contains("archive"));
        let used = vec![("a".to_string(), std::path::PathBuf::from("/x"), 5_000_000i64)];
        assert!(folders_keep_recordings(&used, &[f("a", "/x", false)]).is_ok());
        assert!(folders_keep_recordings(&used, &[]).unwrap_err().contains("still holds"));
        assert!(folders_keep_recordings(&used, &[f("a", "/z", false)]).unwrap_err().contains("path"));
        // Folders change only when sent explicitly.
        let u: StorageUpdate = serde_json::from_value(serde_json::json!({ "folders": [] })).unwrap();
        apply_storage_update(&mut cur, u);
        assert!(cur.folders.is_empty());
    }
}

/// `GET /api/profiles` -> `{ profiles: [names], active, scheduled, manual: {name, until}|null, ... }`.
async fn list_profiles(State(engine): State<Arc<Engine>>) -> Json<serde_json::Value> {
    Json(engine.profiles_json())
}

#[derive(serde::Deserialize)]
struct ProfileReq {
    /// Profile to switch to; null (or absent) returns to the schedule.
    #[serde(default)]
    name: Option<String>,
    /// Hold the manual choice this many minutes; null/absent = until changed.
    #[serde(default)]
    minutes: Option<f64>,
}

/// `POST /api/profile {"name": "Away", "minutes": 60}` (admin).
async fn set_profile(State(engine): State<Arc<Engine>>, axum::Extension(caller): axum::Extension<Caller>, token: Option<axum::Extension<TokenUsed>>, Json(req): Json<ProfileReq>) -> Response {
    let mut minutes = req.minutes.filter(|m| m.is_finite() && *m > 0.0).map(|m| m.round().clamp(1.0, 525_600.0) as i64);
    // A device token holds a profile for a day at most, never until changed by hand.
    if token.is_some() {
        minutes = Some(minutes.unwrap_or(i64::from(TOKEN_HOLD_MINUTES)).min(i64::from(TOKEN_HOLD_MINUTES)));
    }
    let source = source_of(&token);
    let name = req.name.filter(|n| !n.is_empty());
    match engine.set_manual_profile(
        name.clone(),
        minutes,
        &caller.0,
        &source,
    ) {
        Ok(()) => {
            // (Only now: what set_manual_profile took is a profile that exists, or none.)
            if let Some(t) = &token {
                let wanted = name.unwrap_or_else(|| "(back to the schedule)".to_string());
                let (u, t2, w2) = (caller.0.clone(), t.0 .0.clone(), wanted.clone());
                crate::account_http::tell_gathered(
                    &engine,
                    format!("token-profile:{}:{}:{wanted}", caller.0, t.0 .0),
                    String::new(),
                    TOKEN_NOTE_WINDOW,
                    (format!("profile changed by a device token of {}", caller.0), format!("The device token \"{}\" of {} set the profile: {wanted}. If that was not meant to happen, revoke it in Users and set the profile again.", t.0 .0, caller.0)),
                    move |_, n| (format!("profile changed again by a device token of {u}"), format!("The device token \"{t2}\" of {u} set the profile {w2} {n} more time(s) in the last minute. If that was not meant to happen, revoke it in Users and set the profile again.")),
                );
            }
            Json(engine.profiles_json()).into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, e).into_response(),
    }
}

#[cfg(test)]
mod delivery_settings_tests {
    use super::*;

    fn upd(v: serde_json::Value) -> SettingsUpdate {
        serde_json::from_value(v).unwrap()
    }

    fn cfg() -> crate::config::Config {
        toml::from_str("[alerts]\nwebhook_url = \"http://hook.example/x\"\nlink_url = \"https://nvr.example/\"\n[digest]\nenabled = true\n[watchdog]\nminutes = 10\nmax_per_day = 3\n[push]\napp_hosts = [\"ntfy.sh\", \"ntfy.home.example:8080\"]\n").unwrap()
    }

    #[test]
    fn what_stops_or_redirects_delivery_takes_the_proof() {
        let c = cfg();
        for (v, field) in [
            (serde_json::json!({"alerts": {"link_url": "https://other.example"}}), "link_url"),
            (serde_json::json!({"alerts": {"link_url": null}}), "link_url"),
            (serde_json::json!({"alerts": {"system_alerts": false}}), "system_alerts"),
            (serde_json::json!({"alerts": {"system_alert_minutes": 1440}}), "system_alert_minutes"),
            (serde_json::json!({"alerts": {"pushover_sound": "none"}}), "pushover_sound"),
            (serde_json::json!({"push": {"app_hosts": ["ntfy.sh"]}}), "push.app_hosts"),
            (serde_json::json!({"push": {"app_hosts": []}}), "push.app_hosts"),
            (serde_json::json!({"digest": {"enabled": false}}), "digest.enabled"),
            (serde_json::json!({"digest": {"channels": ["email"]}}), "digest.channels"),
            (serde_json::json!({"digest": {"cameras": ["Door"]}}), "digest.cameras"),
            (serde_json::json!({"watchdog": {"enabled": true}}), "watchdog.enabled"),
            (serde_json::json!({"watchdog": {"minutes": 1440}}), "watchdog.minutes"),
            (serde_json::json!({"watchdog": {"max_per_day": 24}}), "watchdog.max_per_day"),
        ] {
            let u = upd(v);
            assert!(delivery_changes(&c, &u).contains(&field), "{field}");
            assert!(settings_need_proof(&c, &u), "{field}");
        }
    }

    #[test]
    fn saving_what_is_there_or_what_cannot_silence_takes_nothing() {
        let c = cfg();
        for v in [
            serde_json::json!({"alerts": {"link_url": "https://nvr.example"}}),
            serde_json::json!({"alerts": {"link_url": " https://nvr.example/ "}}),
            serde_json::json!({"alerts": {"system_alerts": null}}),
            serde_json::json!({"alerts": {"system_alerts": true}}),
            serde_json::json!({"alerts": {"system_alert_minutes": 5}}),
            serde_json::json!({"alerts": {"pushover_sound": ""}}),
            serde_json::json!({"alerts": {"webhook_url": "<set>"}}),
            serde_json::json!({"alerts": {"min_interval": 30}}),
            serde_json::json!({"push": {"app_hosts": ["ntfy.home.example:8080", "NTFY.sh"]}}),
            serde_json::json!({"push": {"app_hosts": ["ntfy.sh", "ntfy.home.example:8080", "ntfy.other.example"]}}),
            serde_json::json!({"digest": {"time": "08:00", "enabled": true}}),
            serde_json::json!({"digest": {"channels": null, "cameras": []}}),
            serde_json::json!({"watchdog": {"enabled": false, "minutes": 10, "max_per_day": 3}}),
            serde_json::json!({"watchdog": {"minutes": 5, "max_per_day": 1, "quiet_hours": "22:00-06:00"}}),
            serde_json::json!({"motion": {}}),
        ] {
            let u = upd(v.clone());
            assert!(delivery_changes(&c, &u).is_empty(), "{v}: {:?}", delivery_changes(&c, &u));
            assert!(!settings_need_proof(&c, &u), "{v}");
        }
        // Turned off in the first place: turning it on is no silencing.
        let mut off = cfg();
        off.digest.enabled = false;
        assert!(delivery_changes(&off, &upd(serde_json::json!({"digest": {"enabled": true}}))).is_empty());
    }

    #[test]
    fn a_bad_link_for_notifications_is_refused_before_anything_is_asked() {
        let cur = cfg().alerts;
        let bad = |u: &str| bad_link_url(&cur, &Some(serde_json::json!({"link_url": u})));
        assert!(bad("javascript:alert(1)") && bad("ftp://x.example") && bad("https://a@b.example"));
        assert!(!bad("https://other.example") && !bad("http://192.0.2.1:8090") && !bad(""));
        assert!(!bad_link_url(&cur, &Some(serde_json::json!({"link_url": null}))));
        // One that is there already (a file edited by hand) does not stop other saves.
        let odd = AlertConfig { link_url: Some("nvr.example".into()), ..Default::default() };
        assert!(!bad_link_url(&odd, &Some(serde_json::json!({"link_url": "nvr.example", "min_interval": 5}))));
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

#[cfg(test)]
mod apple_flac_tests {
    use super::*;

    #[test]
    fn apple_players_are_told_apart_by_their_user_agent() {
        let h = |ua: &str| {
            let mut m = axum::http::HeaderMap::new();
            m.insert(header::USER_AGENT, HeaderValue::from_str(ua).unwrap());
            apple_player(&m)
        };
        assert!(h("AppleCoreMedia/1.0.0.21E236 (iPhone; U; CPU OS 17_4 like Mac OS X; en_us)"));
        assert!(h("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.4 Safari/605.1.15"));
        assert!(h("Mozilla/5.0 (iPhone; CPU iPhone OS 17_4 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) CriOS/123.0 Mobile/15E148 Safari/604.1"), "Chrome on iPhone is WebKit");
        assert!(!h("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/123.0 Safari/537.36"));
        assert!(!h("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/123.0 Safari/537.36 Edg/123.0"));
        assert!(!h("Mozilla/5.0 (Linux; Android 14) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/123.0 Mobile Safari/537.36"));
        assert!(!h("Mozilla/5.0 (X11; Linux x86_64; rv:125.0) Gecko/20100101 Firefox/125.0"));
        assert!(!h("ExoPlayerLib/2.19.1"));
        assert!(!apple_player(&axum::http::HeaderMap::new()));
    }

    #[tokio::test]
    async fn patched_bytes_land_in_whole_files_and_in_ranges() {
        let file: Vec<u8> = (0u8..100).collect();
        let run = |status: StatusCode, range: Option<&'static str>, part: Vec<u8>| async move {
            let mut b = Response::builder().status(status);
            if let Some(r) = range {
                b = b.header(header::CONTENT_RANGE, r);
            }
            // In two chunks, split inside the patch.
            let (x, y) = part.split_at(part.len().min(3));
            let body = Body::from_stream(futures::stream::iter(vec![Ok::<_, std::io::Error>(axum::body::Bytes::from(x.to_vec())), Ok(axum::body::Bytes::from(y.to_vec()))]));
            let r = patched_body(b.body(body).unwrap(), 12, [200, 201, 202, 203]);
            axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap().to_vec()
        };
        let mut want = file.clone();
        want[12..16].copy_from_slice(&[200, 201, 202, 203]);
        assert_eq!(run(StatusCode::OK, None, file.clone()).await, want);
        assert_eq!(run(StatusCode::PARTIAL_CONTENT, Some("bytes 10-19/100"), file[10..20].to_vec()).await, want[10..20].to_vec());
        assert_eq!(run(StatusCode::PARTIAL_CONTENT, Some("bytes 0-13/100"), file[0..14].to_vec()).await, want[0..14].to_vec(), "a range ending inside the patch");
        assert_eq!(run(StatusCode::PARTIAL_CONTENT, Some("bytes 14-99/100"), file[14..].to_vec()).await, want[14..].to_vec(), "starting inside it");
        assert_eq!(run(StatusCode::PARTIAL_CONTENT, Some("bytes 50-59/100"), file[50..60].to_vec()).await, file[50..60].to_vec(), "away from it: as it is");
        assert_eq!(run(StatusCode::NOT_MODIFIED, None, Vec::new()).await, Vec::<u8>::new());
    }
}

#[cfg(test)]
mod alert_settings_tests {
    use super::*;

    #[tokio::test]
    async fn a_camera_that_sends_pictures_again_takes_the_password() {
        let cfg: crate::config::Config = toml::from_str("[alerts]\nalert_picture = false\n[[cameras]]\nname = \"A\"\nurl = \"rtsp://x/a\"\n").unwrap();
        let cur = cfg.cameras[0].clone();
        let engine = Engine::for_test(cfg);
        let admin = Caller("ann".into(), 0);
        let none = crate::account_http::MyProof::default();
        let h = axum::http::HeaderMap::new();
        let with = |v: serde_json::Value| merge_camera_json(&cur, v).unwrap();
        // Pictures on for this camera while [alerts] has them off: password first.
        let on = with(serde_json::json!({ "alert_picture": true }));
        let r = camera_picture_proof(&engine, Some(&admin), None, &h, &none, Some(&cur), &on).await.expect("asked for");
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
        let text = String::from_utf8(axum::body::to_bytes(r.into_body(), 4096).await.unwrap().to_vec()).unwrap();
        assert!(text.starts_with("this change needs your own password"), "{text}");
        // A new camera that would send them: the same.
        assert!(camera_picture_proof(&engine, Some(&admin), None, &h, &none, None, &on).await.is_some());
        // Off, unchanged, or following [alerts]: nothing asked.
        for v in [serde_json::json!({ "alert_picture": false }), serde_json::json!({ "alert_picture": null }), serde_json::json!({ "name": "B" })] {
            assert!(camera_picture_proof(&engine, Some(&admin), None, &h, &none, Some(&cur), &with(v.clone())).await.is_none(), "{v}");
        }
        assert!(camera_picture_proof(&engine, Some(&admin), None, &h, &none, None, &cur).await.is_none());
        // Already on for the camera: saving it again asks nothing.
        assert!(camera_picture_proof(&engine, Some(&admin), None, &h, &none, Some(&on), &on).await.is_none());
        // Without sign-in (open mode) there is no password to ask for.
        assert!(camera_picture_proof(&engine, Some(&Caller("(open)".into(), 0)), None, &h, &none, Some(&cur), &on).await.is_none());
        // The proof rides along with the camera's fields and is taken out of them.
        let mut body = serde_json::json!({ "alert_picture": true, "my_password": "pw", "my_code": "123456" });
        let p = take_proof(&mut body);
        assert_eq!((p.my_password.as_deref(), p.my_code.as_deref(), p.my_recovery_code), (Some("pw"), Some("123456"), None));
        assert_eq!(body, serde_json::json!({ "alert_picture": true }));
        // With [alerts] on, a camera turned on is no change.
        let a = AlertConfig::default();
        assert!(!pictures_newly_sent(&a, Some(&cur), &on) && pictures_newly_sent(&AlertConfig { alert_picture: Some(false), ..a }, Some(&cur), &on));
    }

    #[test]
    fn secrets_masked_and_kept_partial_updates_merge() {
        let cur: AlertConfig = toml::from_str(
            "telegram_bot_token = \"123:abc\"\nsmtp_password = \"pw\"\nmqtt_url = \"mqtt://u:p@broker\"\nsmtp_host = \"mail\"\nwebhook_url = \"http://hook\"\n",
        )
        .unwrap();
        let m = mask_alert_secrets(&cur);
        assert_eq!(m.telegram_bot_token.as_deref(), Some("<set>"));
        assert_eq!(m.smtp_password.as_deref(), Some("<set>"));
        assert_eq!(m.mqtt_url.as_deref(), Some("<set>"));
        // The dialog sends back what it knows: masked secrets, a new webhook,
        // nothing about SMTP host or MQTT.
        let out = merge_alerts(&cur, serde_json::json!({"telegram_bot_token": "<set>", "smtp_password": "", "webhook_url": "http://new"})).unwrap();
        assert_eq!(out.telegram_bot_token.as_deref(), Some("123:abc"));
        assert_eq!(out.smtp_password.as_deref(), Some("pw"));
        assert_eq!(out.mqtt_url.as_deref(), Some("mqtt://u:p@broker"));
        assert_eq!(out.smtp_host.as_deref(), Some("mail"));
        assert_eq!(out.webhook_url.as_deref(), Some("http://new"));
    }

    #[test]
    fn event_query_flag_accepts_1_and_true() {
        for (q, want) in [("all=1", true), ("all=true", true), ("all=0", false), ("all=false", false), ("", false)] {
            let uri: axum::http::Uri = format!("/api/events?{q}").parse().unwrap();
            let e = axum::extract::Query::<EventQuery>::try_from_uri(&uri).unwrap().0;
            assert_eq!(e.all, want, "{q}");
        }
        let bad: axum::http::Uri = "/api/events?all=maybe".parse().unwrap();
        assert!(axum::extract::Query::<EventQuery>::try_from_uri(&bad).is_err());
    }

    #[test]
    fn webhook_urls_masked_and_kept() {
        let cur: AlertConfig = toml::from_str("webhook_url = \"http://hook/secret\"\nimage_post_url = \"http://img/secret\"\n").unwrap();
        let m = mask_alert_secrets(&cur);
        assert_eq!(m.webhook_url.as_deref(), Some("<set>"));
        assert_eq!(m.image_post_url.as_deref(), Some("<set>"));
        for sent in [serde_json::json!("<set>"), serde_json::json!(""), serde_json::json!("  ")] {
            let out = merge_alerts(&cur, serde_json::json!({"webhook_url": sent.clone(), "image_post_url": sent})).unwrap();
            assert_eq!(out.webhook_url.as_deref(), Some("http://hook/secret"));
            assert_eq!(out.image_post_url.as_deref(), Some("http://img/secret"));
        }
    }

    #[tokio::test]
    async fn a_reused_two_step_code_is_refused_on_the_second_camera() {
        let u = "pbatch-ann";
        let text = format!("[alerts]\nalert_picture = false\n[[cameras]]\nname = \"A\"\nurl = \"rtsp://x/a\"\n[[server.users]]\nusername = \"{u}\"\npassword = \"{}\"\n", crate::auth::hash_password("pw-pb-1"));
        let cfg: crate::config::Config = toml::from_str(&text).unwrap();
        let cur = cfg.cameras[0].clone();
        let on = merge_camera_json(&cur, serde_json::json!({ "alert_picture": true })).unwrap();
        let engine = Engine::for_test(cfg);
        // Two-step codes on for this admin.
        crate::auth::set_two_step_for_test(u);
        let secret = crate::twostep::new_secret();
        let now = chrono::Utc::now().timestamp();
        let (_, hashes) = crate::twostep::new_recovery_codes();
        assert!(engine.db.two_step_begin(u, &secret, now).unwrap() && engine.db.two_step_enable(u, 0, &secret, &hashes, now).unwrap());
        let in_session = || {
            let s = crate::auth::new_session(crate::auth::Identity { user: u.into(), admin: true });
            let mut h = axum::http::HeaderMap::new();
            h.insert(axum::http::header::COOKIE, format!("as_session={s}").parse().unwrap());
            h
        };
        let h = in_session();
        let admin = Caller(u.into(), crate::auth::generation(u));
        let ip = Some(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
        let proof = |at: i64| crate::account_http::MyProof { my_password: Some("pw-pb-1".into()), my_code: Some(crate::twostep::code_for_test(&secret, at)), my_recovery_code: None };
        let text = |r: axum::response::Response| async move { (r.status(), String::from_utf8(axum::body::to_bytes(r.into_body(), 4096).await.unwrap().to_vec()).unwrap()) };
        // The first camera of a batch: password and code.
        assert!(camera_picture_proof(&engine, Some(&admin), ip, &h, &proof(now), Some(&cur), &on).await.is_none());
        // The second camera with the same proof, in the same session: the code was used.
        let (s, t) = text(camera_picture_proof(&engine, Some(&admin), ip, &h, &proof(now), Some(&cur), &on).await.expect("refused")).await;
        assert!(s == StatusCode::FORBIDDEN && t.contains("two-step code is wrong"), "{s} {t}");
        // What the page sends instead for a two-step account (no proof): the
        // usual answer, so it asks again; a new code then goes through.
        let none = crate::account_http::MyProof::default();
        let (s, t) = text(camera_picture_proof(&engine, Some(&admin), ip, &h, &none, Some(&cur), &on).await.expect("asked for")).await;
        assert!(s == StatusCode::FORBIDDEN && t.starts_with("this change needs your own password"), "{s} {t}");
        assert!(camera_picture_proof(&engine, Some(&admin), ip, &h, &proof(now + 30), Some(&cur), &on).await.is_none());
    }

    #[test]
    fn a_webhook_body_is_saved_only_when_it_is_json() {
        let cur = AlertConfig::default();
        let wecom = r#"{"msgtype":"markdown","markdown":{"content":"**{camera}**: {event} at {time}"}}"#;
        let out = merge_alerts(&cur, serde_json::json!({ "webhook_body": wecom, "alert_picture": false })).unwrap();
        assert_eq!((out.webhook_body.as_deref(), out.alert_picture), (Some(wecom), Some(false)));
        let e = merge_alerts(&cur, serde_json::json!({ "webhook_body": "{\"text\": {camera}}" })).unwrap_err();
        assert!(e.starts_with("Webhook body is not valid JSON once the placeholders are filled in"), "{e}");
        assert!(merge_alerts(&cur, serde_json::json!({ "webhook_body": "{\"a\": \"x\"" })).is_err());
        // Blank is none; the settings page sends it back as it got it.
        assert_eq!(merge_alerts(&out, serde_json::json!({ "webhook_body": "  " })).unwrap().webhook_body, None);
        // One written by hand that is not JSON never blocks saving other alert settings.
        let hand = AlertConfig { webhook_body: Some("{oops".into()), ..Default::default() };
        assert_eq!(merge_alerts(&hand, serde_json::json!({ "min_interval": 30 })).unwrap().webhook_body.as_deref(), Some("{oops"));
        assert!(merge_alerts(&hand, serde_json::json!({ "webhook_body": "{oops!" })).is_err());
    }

    #[test]
    fn viewer_stats_lack_machine_details() {
        let mut j = serde_json::json!({
            "gpu": {"util": 1}, "net": {"rx_bps": 1}, "ai": {"state": "ok"}, "fps": {"total": 1},
            "storage": [{"name": "d", "path": "/x", "write_bps": 5, "tier": "hot", "used": 1}],
            "history": {"cpu": [1], "ai_p50": [1], "ai_checks": [1], "gpu": [1], "rx": [1], "tx": [1], "writes": {}},
            "history_1h": {"cpu": [1], "ai_p50": [1], "writes": {"a": [1]}},
        });
        strip_stats_for_viewer(&mut j);
        for k in ["gpu", "net", "ai"] {
            assert!(j.get(k).is_none(), "{k} leaked");
        }
        assert!(j["fps"].is_object());
        assert!(j["storage"][0].get("path").is_none() && j["storage"][0].get("write_bps").is_none() && j["storage"][0].get("tier").is_none());
        assert_eq!(j["storage"][0]["used"], 1);
        for h in ["history", "history_1h"] {
            for k in ["ai_p50", "ai_checks", "gpu", "rx", "tx", "writes"] {
                assert!(j[h].get(k).is_none(), "{h}.{k} leaked");
            }
            assert!(j[h].get("cpu").is_some());
        }
    }
}

/// `GET /api/health` → cameras, disks and warnings.
async fn health(State(engine): State<Arc<Engine>>) -> Json<serde_json::Value> {
    let e = engine.clone();
    Json(tokio::task::spawn_blocking(move || e.health()).await.unwrap_or_default())
}

/// `GET /api/connections`: browsers and apps using this server in the last
/// hour, capture helpers and pushed streams.
async fn connections(State(engine): State<Arc<Engine>>) -> Json<serde_json::Value> {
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
struct PlanQ {
    /// Work it out again now instead of using the last answer.
    #[serde(default)]
    force: bool,
}

/// `GET /api/storage/plan[?force=true]`: measured MB/day per camera and how many days fit
/// in each recording folder.
async fn storage_plan(State(engine): State<Arc<Engine>>, Query(q): Query<PlanQ>) -> Json<serde_json::Value> {
    let e = engine.clone();
    Json(tokio::task::spawn_blocking(move || e.storage_plan(q.force)).await.unwrap_or_default())
}

/// `GET /api/drives`: drives and mounted filesystems with their space, for
/// picking where a new recording folder goes.
async fn drives() -> Json<serde_json::Value> {
    Json(serde_json::json!({ "drives": tokio::task::spawn_blocking(crate::engine::list_drives).await.unwrap_or_default() }))
}

/// `GET /api/storage/missing` (admins): what the start-up check noticed
/// (recording folders not there, or whose recordings are mostly missing),
/// the last dry run of "remove missing recordings" and what is running.
async fn missing_status(State(engine): State<Arc<Engine>>) -> Response {
    match tokio::task::spawn_blocking(move || crate::missing::status_json(&engine)).await {
        Ok(v) => Json(v).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "storage check error").into_response(),
    }
}

/// `POST /api/storage/missing/scan` (admins): start a dry run (read only);
/// its result appears in `GET /api/storage/missing`.
async fn missing_scan(State(engine): State<Arc<Engine>>, axum::Extension(IsAdmin(admin)): axum::Extension<IsAdmin>) -> Response {
    if !admin {
        return (StatusCode::FORBIDDEN, Json(serde_json::json!({ "error": "admin access required" }))).into_response();
    }
    match crate::missing::start_scan(engine) {
        Ok(()) => (StatusCode::ACCEPTED, Json(serde_json::json!({ "ok": true }))).into_response(),
        Err(why) => (StatusCode::CONFLICT, Json(serde_json::json!({ "error": why }))).into_response(),
    }
}

#[derive(serde::Deserialize)]
struct MissingApply {
    /// The dry run's id (what the admin looked at).
    scan_id: String,
    /// Folders to include although they need confirming (not there, not in
    /// the settings, or none of their recordings found); "" = data folder.
    #[serde(default)]
    include: Vec<String>,
}

/// `POST /api/storage/missing/apply` (admins): back up the database, then
/// remove the rows of the missing recordings found by dry run `scan_id`
/// (never files). Runs in the background; see `GET /api/storage/missing`.
async fn missing_apply(
    State(engine): State<Arc<Engine>>,
    axum::Extension(IsAdmin(admin)): axum::Extension<IsAdmin>,
    caller: Option<axum::Extension<Caller>>,
    peer: Option<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    Json(b): Json<MissingApply>,
) -> Response {
    if !admin {
        return (StatusCode::FORBIDDEN, Json(serde_json::json!({ "error": "admin access required" }))).into_response();
    }
    let who = format!("{} from {}", caller.map(|c| c.0 .0.clone()).unwrap_or_else(|| "?".into()), peer.map(|p| p.0.ip().to_string()).unwrap_or_else(|| "?".into()));
    match crate::missing::start_apply(engine, &b.scan_id, b.include, who) {
        Ok(()) => (StatusCode::ACCEPTED, Json(serde_json::json!({ "ok": true }))).into_response(),
        Err((code, why)) => (StatusCode::from_u16(code).unwrap_or(StatusCode::CONFLICT), Json(serde_json::json!({ "error": why }))).into_response(),
    }
}

#[derive(serde::Deserialize)]
struct PrivacyQ {
    /// A folder being added in Settings, not saved yet.
    #[serde(default)]
    path: Option<String>,
}

/// `GET /api/storage/privacy`: whether each recording folder is private to
/// administrators and AmberSight right now (state: private, open, applying,
/// failed, refused, unsupported, missing, with a detail for the last four).
/// `program` and `data` are read-only lines for the program folder (Windows)
/// and the data folder: `{path, state, detail}`, state also `skipped` and `na`.
/// With `?path=` also what a new folder there would get: `{exists, empty,
/// default_private, state, detail}`.
async fn storage_privacy(State(engine): State<Arc<Engine>>, Query(q): Query<PrivacyQ>) -> Json<serde_json::Value> {
    let folders = engine.config.lock().unwrap().storage.folders.clone();
    let data_dir = engine.data_dir.clone();
    let out = tokio::task::spawn_blocking(move || {
        // Each folder is looked at on its own thread, all together, and the answer waits for
        // none of them longer than FOLDER_WAIT: a mapped drive to a NAS that is off can take
        // minutes to say no.
        let deadline = std::time::Instant::now() + FOLDER_WAIT;
        let state_of = |p: std::path::PathBuf, kind: crate::lockdown::Kind| {
            let q = p.clone();
            BoundedFolder::start(p, move || {
                let (state, detail) = crate::lockdown::kind_state(&q, kind);
                serde_json::json!({ "state": state, "detail": detail })
            })
        };
        let pending: Vec<_> = folders.iter().map(|f| state_of(std::path::PathBuf::from(&f.path), crate::lockdown::Kind::Recording)).collect();
        let program = std::env::current_exe().ok().and_then(|e| e.parent().map(std::path::Path::to_path_buf));
        let program_p = program.map(|p| (p.clone(), state_of(p, crate::lockdown::Kind::Program)));
        let data_p = (data_dir.clone(), state_of(data_dir, crate::lockdown::Kind::Data));
        let probe_p = q.path.filter(|p| !p.trim().is_empty()).map(|p| {
            let p = std::path::PathBuf::from(p.trim());
            let q = p.clone();
            BoundedFolder::start(p, move || {
                let (exists, empty) = folder_contents(&q);
                let (state, detail) = crate::lockdown::folder_state(&q);
                serde_json::json!({ "exists": exists, "empty": empty, "default_private": crate::lockdown::default_private_for_new(exists, !empty), "state": state, "detail": detail })
            })
        });
        let list: Vec<_> = folders
            .iter()
            .zip(pending)
            .map(|(f, p)| {
                let v = p.finish(deadline);
                serde_json::json!({ "name": f.name, "private": f.private, "state": v["state"], "detail": v["detail"] })
            })
            .collect();
        let line = |p: (std::path::PathBuf, BoundedFolder)| {
            let v = p.1.finish(deadline);
            serde_json::json!({ "path": p.0.to_string_lossy(), "state": v["state"], "detail": v["detail"] })
        };
        let program_line = program_p.map(line);
        let data_line = Some(line(data_p));
        let probe = probe_p.map(|p| p.finish(deadline));
        serde_json::json!({ "folders": list, "probe": probe, "program": program_line, "data": data_line })
    })
    .await
    .unwrap_or_default();
    Json(out)
}

/// The longest the folder answer waits for a drive.
const FOLDER_WAIT: std::time::Duration = std::time::Duration::from_secs(4);

/// Paths whose look-up did not come back in time and is still running: not started again
/// (one stuck thread per path, however often the page asks), answered "unknown" at once.
fn stuck_folders() -> &'static Mutex<std::collections::HashSet<std::path::PathBuf>> {
    static S: std::sync::OnceLock<Mutex<std::collections::HashSet<std::path::PathBuf>>> = std::sync::OnceLock::new();
    S.get_or_init(Default::default)
}

enum BoundedFolder {
    /// An earlier look-up of this path is still stuck.
    Stuck,
    Running { path: std::path::PathBuf, rx: std::sync::mpsc::Receiver<serde_json::Value>, done: Arc<std::sync::atomic::AtomicBool> },
}

impl BoundedFolder {
    fn start(path: std::path::PathBuf, work: impl FnOnce() -> serde_json::Value + Send + 'static) -> BoundedFolder {
        use std::sync::atomic::{AtomicBool, Ordering};
        if stuck_folders().lock().unwrap().contains(&path) {
            return BoundedFolder::Stuck;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let done = Arc::new(AtomicBool::new(false));
        let (d, p) = (done.clone(), path.clone());
        let spawned = std::thread::Builder::new().name("folder-state".into()).spawn(move || {
            let v = work();
            let _ = tx.send(v);
            d.store(true, Ordering::SeqCst);
            stuck_folders().lock().unwrap().remove(&p);
        });
        if spawned.is_err() {
            return BoundedFolder::Stuck;
        }
        BoundedFolder::Running { path, rx, done }
    }

    /// The answer, or `{"state": "unknown"}` if it is not there by `deadline`.
    fn finish(self, deadline: std::time::Instant) -> serde_json::Value {
        let unknown = || serde_json::json!({ "state": "unknown", "detail": "no answer from this folder yet: the drive or network share may be off or slow", "exists": false, "empty": true, "default_private": false });
        match self {
            BoundedFolder::Stuck => unknown(),
            BoundedFolder::Running { path, rx, done } => match rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())) {
                Ok(v) => v,
                Err(_) => {
                    // (Marked under the lock the thread takes to clear it, so a thread that
                    // finishes just now cannot leave the mark behind.)
                    let mut stuck = stuck_folders().lock().unwrap();
                    if !done.load(std::sync::atomic::Ordering::SeqCst) {
                        stuck.insert(path);
                    }
                    unknown()
                }
            },
        }
    }
}

/// (is there such a folder, does it hold nothing).
fn folder_contents(p: &std::path::Path) -> (bool, bool) {
    match std::fs::read_dir(p) {
        Ok(mut r) => (true, r.next().is_none()),
        Err(_) => (p.exists(), true),
    }
}

#[derive(serde::Deserialize)]
struct LogsQ {
    /// error | warn | info (default)
    #[serde(default)]
    level: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

/// `GET /api/logs?level=warn&limit=200` → recent log lines, oldest first.
async fn logs(Query(q): Query<LogsQ>) -> Json<serde_json::Value> {
    let level = match q.level.as_deref() {
        Some("error") => tracing::Level::ERROR,
        Some("warn") => tracing::Level::WARN,
        _ => tracing::Level::INFO,
    };
    Json(serde_json::json!({ "lines": crate::logbuf::recent(level, q.limit.unwrap_or(300).min(2000)) }))
}

// ---------------------------------------------------------------------------
// ONVIF discovery and PTZ
// ---------------------------------------------------------------------------

#[derive(serde::Deserialize)]
struct DiscoverQuery {
    seconds: Option<u64>,
    /// Also scan this range directly, e.g. 192.168.1.0/24.
    subnet: Option<String>,
}

/// `GET /api/discover?seconds=3`: ONVIF devices answering a WS-Discovery
/// probe (admin only; no credentials involved).
async fn discover_devices(Query(q): Query<DiscoverQuery>) -> Response {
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
async fn local_devices() -> Response {
    match tokio::task::spawn_blocking(crate::local_source::list_devices).await {
        Ok(l) => Json(l).into_response(),
        Err(_) => api_error(StatusCode::INTERNAL_SERVER_ERROR, "device listing failed"),
    }
}

#[derive(serde::Deserialize)]
struct InspectReq {
    xaddr: String,
    #[serde(default)]
    username: String,
    #[serde(default)]
    password: String,
}

/// `POST /api/discover/inspect`: identity, profiles, stream URLs and a
/// suggested camera config for one device. The password is never echoed.
#[derive(serde::Deserialize)]
struct PreviewReq {
    url: String,
    #[serde(default)]
    sub_url: Option<String>,
    #[serde(default)]
    username: String,
    #[serde(default)]
    password: String,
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

fn note_saved_login_worked(host: &str, username: &str) {
    let mut l = SAVED_LOGIN_AT.lock().unwrap_or_else(|e| e.into_inner());
    l.retain(|e| e.2.elapsed() < SAVED_LOGIN_FOR && !(e.0 == host && e.1 == username));
    l.push((host.to_string(), username.to_string(), std::time::Instant::now()));
    if l.len() > SAVED_LOGIN_HOSTS {
        l.remove(0);
    }
}

fn saved_login_worked(host: &str, username: &str) -> bool {
    SAVED_LOGIN_AT.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|e| e.2.elapsed() < SAVED_LOGIN_FOR && e.0 == host && e.1 == username)
}

/// The page never has a saved login's password: fill it in here. Only for a
/// host that login has just signed in to while looking for cameras: asked for
/// any other address, it goes nowhere, and that camera is not tried at all (a
/// try with no password would count as a failed sign-in).
fn use_saved_login(req: &mut PreviewReq, saved: &[crate::config::LoginPair], worked: impl Fn(&str, &str) -> bool) -> Result<(), &'static str> {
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
fn preview_input(req: &PreviewReq) -> Result<String, &'static str> {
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
async fn discover_preview(State(engine): State<Arc<Engine>>, Json(mut req): Json<PreviewReq>) -> Response {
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

fn grab_preview(input: &str) -> Option<Vec<u8>> {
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

async fn discover_inspect(Json(req): Json<InspectReq>) -> Response {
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
async fn get_discovery_watch(State(engine): State<Arc<Engine>>) -> Json<serde_json::Value> {
    let d = engine.config.lock().unwrap().discovery.clone();
    let (found, last) = crate::engine::newcams::current(&engine);
    Json(serde_json::json!({ "ranges": d.ranges, "watch": d.watch, "ignored": d.ignored, "found": found, "last_check": if last > 0 { Some(last) } else { None } }))
}

#[derive(serde::Deserialize)]
struct WatchReq {
    /// Ranges as typed ("192.168.1.0/24, 10.0.20.0/24").
    ranges: Option<String>,
    watch: Option<bool>,
}

/// `PUT /api/discover/watch {ranges?, watch?}` (admin).
async fn put_discovery_watch(State(engine): State<Arc<Engine>>, Json(req): Json<WatchReq>) -> Response {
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
struct IgnoreReq {
    ip: String,
    #[serde(default = "yes")]
    ignore: bool,
}

/// `POST /api/discover/ignore {ip, ignore}` (admin): stop (or start again)
/// reporting a found device that is not a camera to add.
async fn discovery_ignore(State(engine): State<Arc<Engine>>, Json(req): Json<IgnoreReq>) -> Response {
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
async fn get_discovery_logins(State(engine): State<Arc<Engine>>) -> Json<serde_json::Value> {
    let c = engine.config.lock().unwrap();
    Json(serde_json::json!({ "logins": c.discovery_logins.iter().map(|l| serde_json::json!({ "username": l.username, "has_password": !l.password.is_empty() })).collect::<Vec<_>>() }))
}

#[derive(serde::Deserialize)]
struct LoginsReq {
    logins: Vec<crate::config::LoginPair>,
}

/// `PUT /api/discover/logins {"logins":[{username,password}]}` (admin). A blank
/// password for a username already saved keeps the saved one.
async fn put_discovery_logins(State(engine): State<Arc<Engine>>, Json(req): Json<LoginsReq>) -> Response {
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
struct AutoLoginReq {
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
async fn discover_autologin(State(engine): State<Arc<Engine>>, Json(req): Json<AutoLoginReq>) -> Response {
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

fn api_error(code: StatusCode, msg: impl Into<String>) -> Response {
    (code, Json(serde_json::json!({ "error": msg.into() }))).into_response()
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
async fn camera_timesync(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>, bytes: axum::body::Bytes) -> Response {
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
async fn timesync_all(State(engine): State<Arc<Engine>>) -> Response {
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

fn reboot_slot(done: &mut Vec<(usize, std::time::Instant)>, id: usize, now: std::time::Instant) -> Result<(), u64> {
    done.retain(|(_, at)| now.saturating_duration_since(*at) < REBOOT_GAP);
    if let Some((_, at)) = done.iter().find(|(c, _)| *c == id) {
        return Err((REBOOT_GAP - now.saturating_duration_since(*at)).as_secs().max(1));
    }
    done.push((id, now));
    Ok(())
}

fn reboot_failed(done: &mut Vec<(usize, std::time::Instant)>, id: usize) {
    done.retain(|(c, _)| *c != id);
}

/// `POST /api/cameras/:id/reboot` (admins, and operators with the "reboot"
/// right for a camera they may see): restart the camera now through its own
/// interface (ONVIF, Reolink, Dahua/Amcrest or Hikvision).
async fn camera_reboot(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>, axum::Extension(caller): axum::Extension<Caller>, axum::Extension(role): axum::Extension<Role>, token: Option<axum::Extension<TokenUsed>>) -> Response {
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
async fn camera_powercycle(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>, axum::Extension(caller): axum::Extension<Caller>, bytes: axum::body::Bytes) -> Response {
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
struct NetinfoQ {
    #[serde(default)]
    refresh: Option<String>,
}

/// `GET /api/cameras/:id/netinfo[?refresh=1]` (admin): the camera's network
/// facts (address, MAC, ports, stream path without sign-in, reachability,
/// maker/model). Never includes a user name or password.
async fn camera_netinfo(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>, Query(q): Query<NetinfoQ>, axum::Extension(admin): axum::Extension<IsAdmin>) -> Response {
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
async fn camera_card_fill(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>, axum::Extension(admin): axum::Extension<IsAdmin>) -> Response {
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
async fn camera_report(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>, axum::Extension(admin): axum::Extension<IsAdmin>) -> Response {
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
async fn camera_watchdog(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>, axum::Extension(admin): axum::Extension<IsAdmin>) -> Response {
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
async fn tamper_status(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>) -> Response {
    match engine.tamper_status(id) {
        Some(v) => Json(v).into_response(),
        None => api_error(StatusCode::NOT_FOUND, "no such camera"),
    }
}

/// `POST /api/cameras/:id/tamper/reference` (admin): take the camera's
/// picture of this moment as its reference (day or night, as it shows).
async fn tamper_set_reference(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>) -> Response {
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
async fn tamper_ref_picture(State(engine): State<Arc<Engine>>, AxPath((id, light)): AxPath<(usize, String)>) -> Response {
    let Some(light) = crate::tamper::Light::from_word(&light) else { return api_error(StatusCode::NOT_FOUND, "day or night") };
    jpeg_reply(engine.tamper_ref_jpeg(id, light))
}

/// `GET /api/cameras/:id/tamper/incidents/:incident/:which` (ref | cur): the
/// reference and the current picture an alert was raised with.
async fn tamper_incident_picture(State(engine): State<Arc<Engine>>, AxPath((id, incident, which)): AxPath<(usize, i64, String)>) -> Response {
    jpeg_reply(engine.tamper_incident_jpeg(id, incident, &which))
}

/// `GET /api/cameras/:id/unusual` (admin): the camera's unusual-activity
/// learning: state ("off", "learning", "ready"), days of history and what is
/// typical for each hour of the week.
async fn unusual_status(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>) -> Response {
    match tokio::task::spawn_blocking(move || engine.unusual_status(id)).await {
        Ok(Some(v)) => Json(v).into_response(),
        Ok(None) => api_error(StatusCode::NOT_FOUND, "no such camera"),
        Err(e) => api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `POST /api/cameras/:id/unusual/refresh` (admin): read the events not yet
/// in the history now (it is done hourly anyway); returns the new status.
async fn unusual_refresh(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>) -> Response {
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
async fn camera_spots(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>) -> Response {
    let Some(h) = engine.camera(id) else { return api_error(StatusCode::NOT_FOUND, "no such camera") };
    let cfg = h.cfg.read().unwrap().clone();
    let on = cfg.ai_ignore_parked.unwrap_or_else(|| engine.config.lock().unwrap().ai.ignore_parked);
    match tokio::task::spawn_blocking(move || engine.spot_counts(&cfg.name)).await {
        Ok(c) => Json(serde_json::json!({ "remembered": c.remembered, "marked": c.marked, "learning": c.learning, "on": on })).into_response(),
        Err(e) => api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `POST /api/cameras/:id/spots/forget` (admin): forget them all, the marks too.
async fn forget_camera_spots(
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
async fn ptz_presets(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>) -> Response {
    let t = match ptz_target(&engine, id) {
        Ok(t) => t,
        Err(r) => return r,
    };
    match tokio::task::spawn_blocking(move || crate::onvif_ptz::ptz_presets(&t)).await {
        Ok(Ok(p)) => Json(serde_json::json!({ "presets": p })).into_response(),
        Ok(Err(e)) => ptz_error(e),
        Err(_) => api_error(StatusCode::INTERNAL_SERVER_ERROR, "ptz failed"),
    }
}

#[derive(serde::Deserialize)]
struct CapsQ {
    #[serde(default)]
    refresh: Option<String>,
}

/// The camera's capabilities, from the cache unless `refresh` (or the
/// connection settings changed / the last check failed a while ago).
async fn caps_entry(engine: &Arc<Engine>, id: usize, refresh: bool) -> Result<crate::onvif_ptz::CapsEntry, Response> {
    let h = engine.camera(id).ok_or_else(|| api_error(StatusCode::NOT_FOUND, "no such camera"))?;
    let mut cfg = h.cfg.read().unwrap().clone();
    crate::engine::normalize_creds(&mut cfg);
    let cfg = crate::onvif_ptz::effective_cfg(id, &cfg);
    let fp = crate::onvif_ptz::fingerprint(&cfg);
    if !refresh {
        if let Some(e) = crate::onvif_ptz::cached_caps(id, &fp) {
            if e.error.is_none() || e.at.elapsed() < std::time::Duration::from_secs(60) {
                return Ok(e);
            }
        }
    }
    tokio::task::spawn_blocking(move || crate::onvif_ptz::check_caps(id, &cfg))
        .await
        .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "ptz failed"))
}

/// `GET /api/cameras/:id/ptz/caps[?refresh=1]` ->
/// `{ ptz, zoom, aim, presets: [{token, name}], error? }`
async fn ptz_caps(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>, Query(q): Query<CapsQ>) -> Response {
    let refresh = matches!(q.refresh.as_deref(), Some("1" | "true"));
    let e = match caps_entry(&engine, id, refresh).await {
        Ok(e) => e,
        Err(r) => return r,
    };
    let mut presets: Vec<crate::onvif_ptz::Preset> = Vec::new();
    let mut error = e.error.clone();
    if e.caps.ptz {
        if let Ok(t) = ptz_target(&engine, id) {
            match tokio::task::spawn_blocking(move || {
                crate::onvif_ptz::run_with_timeout(std::time::Duration::from_secs(5), move || crate::onvif_ptz::ptz_presets(&t))
            })
            .await
            {
                Ok(Some(Ok(p))) => presets = p,
                Ok(Some(Err(err))) => error = Some(format!("{err:#}")),
                _ => error = Some("could not read presets in time".into()),
            }
        }
    }
    let mut v = serde_json::json!({
        "ptz": e.caps.ptz,
        "zoom": e.caps.zoom,
        "aim": e.caps.aim.is_some(),
        "pan_tilt": e.caps.pan_tilt,
        "presets": presets,
    });
    if let Some(err) = error {
        v["error"] = err.into();
    }
    Json(v).into_response()
}

#[derive(serde::Deserialize)]
struct AimReq {
    x: f64,
    y: f64,
    w: Option<f64>,
    h: Option<f64>,
}

/// `POST /api/cameras/:id/ptz/aim {x,y}` or `{x,y,w,h}` (picture fractions;
/// x,y = the point or the box center). Admin only (a write).
async fn ptz_aim(State(engine): State<Arc<Engine>>, AxPath(id): AxPath<usize>, Json(req): Json<AimReq>) -> Response {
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
enum PtzReq {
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
async fn ptz_action(State(engine): State<Arc<Engine>>, token: Option<axum::Extension<TokenUsed>>, axum::Extension(role): axum::Extension<Role>, AxPath(id): AxPath<usize>, Json(req): Json<PtzReq>) -> Response {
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
struct TalkQ {
    /// Sample rate of the PCM16LE the browser sends (default 48000).
    #[serde(default)]
    rate: Option<u32>,
}

/// `GET /api/cameras/:id/talk?rate=48000` -> WebSocket carrying PCM16LE mono
/// from the browser, played out through the camera's audio backchannel.
async fn camera_talk(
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

#[cfg(test)]
mod event_id_tests {
    #[test]
    fn viewers_see_only_the_kind_of_source() {
        assert_eq!(super::viewer_url("rtsp://admin:pw@192.0.2.10:554/h264"), "rtsp://(hidden)");
        assert_eq!(super::viewer_url("push://abcdef"), "push://(hidden)");
        assert_eq!(super::viewer_url("no scheme"), "(hidden)");
    }

    #[test]
    fn camera_of_event_ids() {
        assert_eq!(super::event_camera_slug("front_door-1793547441"), Some("front_door"));
        assert_eq!(super::event_camera_slug("front_door-1793547441-pkg"), Some("front_door"));
        assert_eq!(super::event_camera_slug("front_door-1793547441-pkgoff"), Some("front_door"));
        assert_eq!(super::event_camera_slug("nodash"), None);
    }
}

#[cfg(test)]
mod event_filter_tests {
    use super::*;

    fn eq(f: impl Fn(&mut EventQuery)) -> EventQuery {
        let mut q = serde_urlencoded_empty();
        f(&mut q);
        q
    }
    fn serde_urlencoded_empty() -> EventQuery {
        EventQuery { offset: 0, limit: 100, camera: None, since: None, until: None, object: None, all: false, cameras: None, protect: None, objects: None, review: None, ids: None, latest_per_camera: false, cams: None, after: None, after_id: None, before: None, before_id: None }
    }
    fn limited(names: &[&str]) -> Access {
        Access(Some(names.iter().map(|n| crate::config::slug(n)).collect()))
    }

    #[test]
    fn several_cameras_are_each_checked_and_forbidden_ones_dropped() {
        let acc = limited(&["Front", "Back"]);
        let vis = Some(vec!["Front".to_string(), "Back".to_string()]);
        let q = event_db_query(&eq(|q| q.cameras = Some("Front, Garage ,Back,".into())), &acc, vis.clone(), vec![], 50).unwrap();
        assert_eq!(q.cameras, ["Front", "Back"]);
        // Only forbidden names: nothing, not "everything".
        assert!(event_db_query(&eq(|q| q.cameras = Some("Garage".into())), &acc, vis.clone(), vec![], 50).is_none());
        // A single forbidden `camera=` as before.
        assert!(event_db_query(&eq(|q| q.camera = Some("Garage".into())), &acc, vis.clone(), vec![], 50).is_none());
        // No camera chosen: a limited caller gets their own cameras.
        let q = event_db_query(&eq(|_| {}), &acc, vis, vec![], 50).unwrap();
        assert_eq!(q.cameras, ["Front", "Back"]);
        // An admin / open server: no camera limit at all.
        let q = event_db_query(&eq(|_| {}), &Access::default(), None, vec![], 50).unwrap();
        assert!(q.cameras.is_empty());
        assert!(event_db_query(&eq(|_| {}), &limited(&[]), Some(vec![]), vec![], 50).is_none());
    }

    #[test]
    fn filters_parse() {
        let a = Access::default();
        let q = event_db_query(
            &eq(|q| {
                q.protect = Some("1".into());
                q.objects = Some("Person, vehicle".into());
                q.review = Some("ok,none,bogus".into());
                q.ids = Some("a-1,b_2,../x,c-3".into());
                q.offset = 7;
            }),
            &a, None, vec![], 25,
        )
        .unwrap();
        assert!(q.protected_only);
        assert_eq!(q.objects_any, ["Person", "vehicle"]);
        assert_eq!(q.review, ["ok", "none"]);
        assert_eq!(q.ids, ["a-1", "b_2", "c-3"]);
        assert_eq!((q.limit, q.offset), (25, 7));
        let q = event_db_query(&eq(|q| { q.protect = Some("0".into()); q.review = Some("any".into()); }), &a, None, vec![], 25).unwrap();
        assert!(!q.protected_only && q.review.is_empty());
        // At most EXPORT_IDS_MAX ids.
        let many = (0..500).map(|i| format!("e{i}")).collect::<Vec<_>>().join(",");
        let q = event_db_query(&eq(|q| q.ids = Some(many.clone())), &a, None, vec![], 25).unwrap();
        assert_eq!(q.ids.len(), EXPORT_IDS_MAX);
        // Ids asked for, none of them real (a mangled link): no events, never the newest.
        assert!(event_db_query(&eq(|q| q.ids = Some("abc.def".into())), &a, None, vec![], 1).is_none());
        let q = event_db_query(&eq(|q| q.ids = Some("abc.def,a-1".into())), &a, None, vec![], 1).unwrap();
        assert_eq!(q.ids, ["a-1"]);
    }

    #[test]
    fn review_request_reads_verdicts() {
        let r: ReviewReq = serde_json::from_str(r#"{"verdict":"false_alarm"}"#).unwrap();
        assert_eq!(r.verdict.as_deref(), Some("false_alarm"));
        assert!(serde_json::from_str::<ReviewReq>(r#"{"verdict":null}"#).unwrap().verdict.is_none());
        assert!(serde_json::from_str::<ReviewReq>("{}").unwrap().verdict.is_none());
    }
}

#[cfg(test)]
mod viewer_write_tests {
    use super::viewer_may_write;

    /// Every route of the API that no device token may use, at all. A route
    /// in neither this list nor `TOKEN_ROUTES` fails the test below.
    const TOKEN_REFUSED: &[&str] = &[
        "/lang",
        "/cameras/:id/siren-sound",
        "/lang/default",
        "/lang/install",
        "/lang/upload",
        "/cameras/:id",
        "/bookmarks/:id",
        "/camera-defaults",
        "/cameras/:id/enable",
        // Switching a camera off or on: a signed-in account, or MQTT.
        "/cameras/:id/switch",
        "/cameras/:id/timesync",
        "/timesync/all",
        "/cameras/:id/reboot",
        "/cameras/:id/powercycle",
        "/cameras/:id/watchdog",
        "/cameras/:id/netinfo",
        "/cameras/:id/card-fill",
        "/cameras/:id/report",
        "/cameras/:id/tamper",
        "/cameras/:id/tamper/reference",
        "/cameras/:id/tamper/ref/:light",
        "/cameras/:id/tamper/incidents/:incident/:which",
        "/cameras/:id/unusual",
        "/cameras/:id/unusual/refresh",
        "/cameras/:id/spots",
        "/cameras/:id/spots/forget",
        "/cameras/:id/onvif",
        "/cameras/:id/onvif/find",
        "/cameras/:id/sub-suggest",
        "/hwdecode",
        "/ui/prefs",
        "/ui/orders",
        "/ui/diag",
        "/ui/orders/:key",
        "/discover",
        "/devices",
        "/discover/inspect",
        "/discover/autologin",
        "/discover/preview",
        "/ai/model",
        "/alerts/system_test",
        "/helpers",
        "/helpers/pair",
        "/helpers/:id",
        "/helpers/:id/sources",
        "/helpers/:id/thumb",
        "/discover/logins",
        "/discover/watch",
        "/discover/ignore",
        "/cameras/:id/talk",
        "/noisy",
        "/noisy/:id/dismiss",
        "/stats",
        "/whoami",
        "/login",
        "/login/totp",
        "/pair",
        "/display/start",
        "/display/wait",
        "/display/lookup",
        "/display/approve",
        "/display/renew",
        "/display/sessions",
        "/display/sessions/:id/sign-out",
        "/demo/signin",
        "/logout",
        "/audit",
        "/users",
        "/users/:name",
        "/users/:name/pair",
        "/users/:name/tokens",
        "/users/:name/tokens/:id",
        "/users/:name/two-step/off",
        "/me/password",
        "/me/account",
        "/me/sessions/sign-out-others",
        "/me/sessions/:id/sign-out",
        "/me/two-step/start",
        "/me/two-step/confirm",
        "/me/two-step/cancel",
        "/me/two-step/off",
        "/me/two-step/recovery",
        "/me/tokens",
        "/me/tokens/:id",
        "/push/key",
        "/push/subscribe",
        "/push/unsubscribe",
        "/push/devices",
        "/push/test",
        "/alerts/ws",
        "/restream",
        "/homekit",
        "/homekit/pairing",
        "/homekit/reset",
        "/homekit/unpair",
        "/presence",
        "/presence/:device_id",
        "/health",
        "/connections",
        "/links",
        "/links/code",
        "/links/probe",
        "/links/:id",
        "/links/:id/open",
        "/links/:id/stats",
        "/storage/plan",
        "/storage/privacy",
        "/storage/missing",
        "/storage/missing/scan",
        "/storage/missing/apply",
        "/drives",
        "/tls",
        "/addresses",
        "/logs",
        "/events/:id/ai",
        "/events/:id/track",
        "/signals/:name",
        "/events/:id/ai/recheck",
        "/events/:id/ai/:n",
        "/ai/reviews",
        "/export",
        "/timelapse",
        "/timelapse/:slug/:date",
        "/faces",
        "/faces/status",
        "/smart/status",
        "/sound/status",
        "/cameras/:id/sound",
        "/smart/follow",
        "/alert-rules",
        "/alert-rules/preview",
        "/alert-rules/:id",
        "/faces/models",
        "/faces/import",
        "/faces/:id/img",
        "/faces/:id/name",
        "/faces/:id",
        "/digest/preview",
        "/digest/send",
        "/digests",
        "/digests/:id",
        "/plates",
        "/plates/recent",
        "/plates/status",
        "/plates/models",
        "/plates/known",
        "/plates/known/:id",
        "/plates/:id/img",
        "/plates/:id",
        "/people",
        "/people/:id",
        "/settings",
        "/offsite",
        "/offsite/test",
        "/event-copy/test",
        "/offsite/run",
        "/update",
        "/update/check",
        "/update/install",
        "/system/restart",
    ];

    fn api_routes() -> Vec<(String, String)> {
        let src = include_str!("web.rs");
        let start = src.find("let api = Router::new()").unwrap();
        let end = start + src[start..].find(".layer(axum::middleware::from_fn_with_state").unwrap();
        src[start..end]
            .lines()
            .filter_map(|l| {
                let rest = l.trim().strip_prefix(".route(\"")?;
                let (route, how) = rest.split_once('"')?;
                Some((route.to_string(), how.to_string()))
            })
            .collect()
    }

    #[test]
    fn what_in_the_settings_takes_the_callers_own_password() {
        use super::{command_changes as ch, record_seconds, token_pause};
        let v = |x: serde_json::Value| Some(x);
        use serde_json::json as j;
        assert!(ch(None, &v(j!({"command": "/bin/evil"})), "command"), "a new one");
        assert!(ch(Some("/bin/a"), &v(j!({"command": "/bin/b"})), "command"), "a different one");
        assert!(ch(None, &v(j!({"command": 5})), "command"), "not text: no way round");
        assert!(!ch(Some("/bin/a"), &v(j!({"command": "/bin/a"})), "command"), "the same");
        assert!(!ch(Some("/bin/a"), &v(j!({"command": " /bin/a "})), "command"), "the same, with spaces");
        assert!(!ch(Some("/bin/a"), &v(j!({"command": "<set>"})), "command"), "masked");
        assert!(!ch(Some("/bin/a"), &v(j!({"command": ""})), "command"), "cleared");
        assert!(!ch(Some("/bin/a"), &v(j!({"command": null})), "command"), "cleared");
        assert!(!ch(Some("/bin/a"), &v(j!({"other": 1})), "command"), "left out");
        assert!(!ch(Some("/bin/a"), &None, "command"), "no section");
        // Caps.
        assert_eq!(record_seconds(i64::MAX), 3600);
        assert_eq!(record_seconds(i64::MIN), 5);
        assert_eq!(record_seconds(30), 30);
        assert_eq!(token_pause(None), Some(1440), "never until resumed");
        assert_eq!(token_pause(Some(100_000)), Some(1440));
        assert_eq!(token_pause(Some(60)), Some(60));
        assert_eq!(token_pause(Some(0)), Some(0), "resuming");
    }

    #[test]
    fn what_in_the_alert_settings_takes_the_callers_own_password() {
        use serde_json::json as j;
        let cur = crate::config::AlertConfig { webhook_url: Some("https://hook/secret".into()), ntfy_url: Some("https://ntfy/a".into()), smtp_password: Some("pw".into()), email_to: vec!["a@example.com".into()], ..Default::default() };
        let ch = |p: serde_json::Value| super::alert_destinations_changed(&cur, &Some(p));
        // Unchanged, masked, or not a destination.
        for p in [j!({}), j!({"webhook_url": "<set>"}), j!({"webhook_url": ""}), j!({"smtp_password": "<set>"}), j!({"ntfy_url": "https://ntfy/a"}), j!({"email_to": ["a@example.com"]}), j!({"min_interval": 9}), j!({"telegram_chat_id": ""}), j!({"ha_url": null}), j!({"action_command": "/bin/x"})] {
            assert!(ch(p.clone()).is_empty(), "{p}");
        }
        // Changed or cleared.
        for (p, k) in [(j!({"webhook_url": "https://evil/x"}), "webhook_url"), (j!({"webhook_url": null}), "webhook_url"), (j!({"ntfy_url": ""}), "ntfy_url"), (j!({"ntfy_url": "https://evil"}), "ntfy_url"), (j!({"telegram_api_url": "https://evil"}), "telegram_api_url"), (j!({"telegram_chat_id": "9"}), "telegram_chat_id"), (j!({"smtp_host": "evil"}), "smtp_host"), (j!({"smtp_port": 2525}), "smtp_port"), (j!({"smtp_password": "new"}), "smtp_password"), (j!({"email_to": []}), "email_to"), (j!({"email_to": ["evil@example.com"]}), "email_to"), (j!({"ha_url": "http://evil"}), "ha_url"), (j!({"pushover_user": "evil"}), "pushover_user"), (j!({"mqtt_url": "mqtt://evil"}), "mqtt_url"), (j!({"image_post_url": "https://evil"}), "image_post_url")] {
            assert_eq!(ch(p.clone()), vec![k], "{p}");
        }
        assert_eq!(ch(j!({"mqtt_siren": true})), vec!["mqtt_siren"], "offering sirens over MQTT");
        assert!(ch(j!({"mqtt_siren": false})).is_empty());
        assert_eq!(ch(j!({"mqtt_camera_switch": true})), vec!["mqtt_camera_switch"], "switching cameras off over MQTT");
        assert!(ch(j!({"mqtt_camera_switch": false})).is_empty());
        // A new webhook body (a wrong one silences the webhook).
        assert_eq!(ch(j!({"webhook_body": "{\"text\": \"{camera}\"}"})), vec!["webhook_body"]);
        assert!(ch(j!({"webhook_body": ""})).is_empty() && ch(j!({"webhook_body": null})).is_empty());
        // A hand-written body with spaces around it, saved back as the page shows it
        // (it is not trimmed): no change. Trimmed, it would be one.
        let hand = crate::config::AlertConfig { webhook_body: Some("\n {\"text\": \"{camera}\"}\n".into()), ..cur.clone() };
        assert!(super::alert_destinations_changed(&hand, &Some(j!({"webhook_body": "\n {\"text\": \"{camera}\"}\n"}))).is_empty());
        assert_eq!(super::alert_destinations_changed(&hand, &Some(j!({"webhook_body": "{\"text\": \"{camera}\"}"}))), vec!["webhook_body"]);
        // Pictures turned back on go to the services again; turning them off is not asked for.
        assert!(ch(j!({"alert_picture": false})).is_empty());
        let off = crate::config::AlertConfig { alert_picture: Some(false), ..cur.clone() };
        assert_eq!(super::alert_destinations_changed(&off, &Some(j!({"alert_picture": true}))), vec!["alert_picture"]);
        assert_eq!(super::alert_destinations_changed(&off, &Some(j!({"alert_picture": null}))), vec!["alert_picture"]);
        assert!(ch(j!(5)).is_empty(), "no merge: refused later");
    }

    /// Who gets past the sign-in layer, for every route and method of the API:
    /// "viewer" (everyone signed in), "operator:<right>" (operators with that
    /// right, and admins) or "admin". A route left out fails the test below,
    /// so none becomes an operator's (or a viewer's) without a decision.
    /// (Handlers refuse more: talk takes the talk right; presets are saved
    /// and deleted by admins only; an operator's camera edit is held to
    /// OPERATOR_CAMERA_FIELDS; netinfo, watchdog, sound meter and audit check
    /// for an admin themselves.)
    const ROLE_TABLE: &[(&str, &str, &str)] = &[
        ("/cameras", "GET", "viewer"),
        ("/cameras", "POST", "admin"),
        ("/cameras/:id", "PUT", "operator:camera_detection"),
        ("/camera-defaults", "GET", "viewer"),
        ("/cameras/:id", "DELETE", "admin"),
        ("/cameras/:id/enable", "POST", "admin"),
        ("/cameras/:id/ptz", "POST", "operator:ptz"),
        ("/cameras/:id/timesync", "POST", "admin"),
        ("/timesync/all", "POST", "admin"),
        ("/cameras/:id/reboot", "POST", "operator:reboot"),
        ("/cameras/:id/controls", "GET", "viewer"),
        ("/cameras/:id/controls", "POST", "operator:controls"),
        ("/cameras/:id/siren-sound", "GET", "admin"),
        ("/cameras/:id/siren-sound", "POST", "admin"),
        ("/cameras/:id/siren-sound", "PUT", "admin"),
        ("/cameras/:id/powercycle", "POST", "admin"),
        ("/cameras/:id/watchdog", "GET", "viewer"),
        ("/cameras/:id/netinfo", "GET", "viewer"),
        ("/cameras/:id/card-fill", "GET", "viewer"),
        ("/cameras/:id/report", "GET", "admin"),
        ("/cameras/:id/tamper", "GET", "admin"),
        ("/cameras/:id/tamper/reference", "POST", "admin"),
        ("/cameras/:id/tamper/ref/:light", "GET", "viewer"),
        ("/cameras/:id/tamper/incidents/:incident/:which", "GET", "viewer"),
        ("/cameras/:id/unusual", "GET", "admin"),
        ("/cameras/:id/unusual/refresh", "POST", "admin"),
        ("/cameras/:id/spots", "GET", "admin"),
        ("/cameras/:id/spots/forget", "POST", "admin"),
        ("/cameras/:id/ptz/presets", "GET", "viewer"),
        ("/cameras/:id/ptz/caps", "GET", "viewer"),
        ("/cameras/:id/onvif", "GET", "admin"),
        ("/cameras/:id/onvif/find", "POST", "admin"),
        ("/cameras/:id/sub-suggest", "POST", "admin"),
        ("/hwdecode", "GET", "admin"),
        ("/cameras/:id/ptz/aim", "POST", "operator:ptz"),
        ("/ui/prefs", "GET", "viewer"),
        ("/ui/prefs", "PUT", "viewer"),
        ("/ui/prefs", "PATCH", "viewer"),
        ("/ui/orders", "GET", "viewer"),
        ("/ui/diag", "POST", "viewer"),
        ("/ui/orders/:key", "PUT", "admin"),
        ("/discover", "GET", "admin"),
        ("/devices", "GET", "admin"),
        ("/discover/inspect", "POST", "admin"),
        ("/discover/autologin", "POST", "admin"),
        ("/discover/preview", "POST", "admin"),
        ("/ai/model", "GET", "viewer"),
        ("/ai/model", "POST", "admin"),
        ("/alerts/system_test", "POST", "admin"),
        ("/helpers", "GET", "admin"),
        ("/helpers/pair", "POST", "admin"),
        ("/helpers/:id", "PUT", "admin"),
        ("/helpers/:id", "DELETE", "admin"),
        ("/helpers/:id/sources", "POST", "admin"),
        ("/helpers/:id/thumb", "POST", "admin"),
        ("/discover/logins", "GET", "admin"),
        ("/discover/logins", "PUT", "admin"),
        ("/discover/watch", "GET", "admin"),
        ("/discover/watch", "PUT", "admin"),
        ("/discover/ignore", "POST", "admin"),
        ("/cameras/:id/talk", "GET", "viewer"),
        ("/shield", "POST", "operator:arm"),
        ("/cameras/:id/pause", "POST", "operator:arm"),
        ("/cameras/:id/switch", "POST", "operator:switch_cameras"),
        ("/noisy", "GET", "admin"),
        ("/noisy/:id/dismiss", "POST", "admin"),
        ("/profiles", "GET", "viewer"),
        ("/profile", "POST", "operator:arm"),
        ("/clips/record", "POST", "operator:talk_clip"),
        ("/status", "GET", "viewer"),
        ("/stats", "GET", "viewer"),
        ("/whoami", "GET", "viewer"),
        ("/login", "POST", "admin"),
        ("/login/totp", "POST", "admin"),
        ("/pair", "POST", "admin"),
        ("/display/start", "POST", "admin"),
        ("/display/wait", "POST", "admin"),
        ("/display/lookup", "POST", "admin"),
        ("/display/approve", "POST", "admin"),
        ("/display/renew", "POST", "viewer"),
        ("/display/sessions", "GET", "admin"),
        ("/display/sessions/:id/sign-out", "POST", "admin"),
        ("/logout", "POST", "admin"),
        ("/audit", "GET", "viewer"),
        ("/users", "GET", "admin"),
        ("/users", "POST", "admin"),
        ("/users/:name", "DELETE", "admin"),
        ("/users/:name/pair", "POST", "admin"),
        ("/users/:name/tokens", "GET", "admin"),
        ("/users/:name/tokens/:id", "DELETE", "admin"),
        ("/users/:name/two-step/off", "POST", "admin"),
        ("/me/password", "POST", "viewer"),
        ("/me/account", "GET", "viewer"),
        ("/me/sessions/sign-out-others", "POST", "viewer"),
        ("/me/sessions/:id/sign-out", "POST", "viewer"),
        ("/me/two-step/start", "POST", "viewer"),
        ("/me/two-step/confirm", "POST", "viewer"),
        ("/me/two-step/cancel", "POST", "viewer"),
        ("/me/two-step/off", "POST", "viewer"),
        ("/me/two-step/recovery", "POST", "viewer"),
        ("/me/tokens", "POST", "viewer"),
        ("/me/tokens/:id", "DELETE", "viewer"),
        ("/me/snooze", "GET", "viewer"),
        ("/me/snooze", "POST", "viewer"),
        ("/demo/signin", "POST", "admin"),
        ("/push/key", "GET", "viewer"),
        ("/push/subscribe", "POST", "viewer"),
        ("/push/unsubscribe", "POST", "viewer"),
        ("/push/devices", "GET", "viewer"),
        ("/push/test", "POST", "viewer"),
        ("/alerts/ws", "GET", "viewer"),
        ("/restream", "GET", "admin"),
        ("/restream", "PUT", "admin"),
        ("/homekit", "GET", "admin"),
        ("/homekit", "PUT", "admin"),
        ("/homekit/pairing", "POST", "admin"),
        ("/homekit/reset", "POST", "admin"),
        ("/homekit/unpair", "POST", "admin"),
        ("/presence", "GET", "viewer"),
        ("/presence", "POST", "viewer"),
        ("/presence/:device_id", "DELETE", "viewer"),
        ("/health", "GET", "admin"),
        ("/connections", "GET", "admin"),
        ("/links", "GET", "viewer"),
        ("/links", "POST", "admin"),
        ("/links/code", "POST", "admin"),
        ("/links/probe", "POST", "admin"),
        ("/links/:id", "PUT", "admin"),
        ("/links/:id", "DELETE", "admin"),
        ("/links/:id/open", "POST", "viewer"),
        ("/links/:id/stats", "GET", "viewer"),
        ("/storage/plan", "GET", "admin"),
        ("/drives", "GET", "admin"),
        ("/event-copy/test", "POST", "admin"),
        ("/storage/privacy", "GET", "admin"),
        ("/storage/missing", "GET", "admin"),
        ("/storage/missing/scan", "POST", "admin"),
        ("/storage/missing/apply", "POST", "admin"),
        ("/tls", "GET", "viewer"),
        ("/addresses", "GET", "admin"),
        ("/logs", "GET", "admin"),
        ("/events", "GET", "viewer"),
        ("/timeline/events", "GET", "viewer"),
        ("/events/:id", "GET", "viewer"),
        ("/events/:id", "DELETE", "operator:delete_events"),
        ("/events/:id/thumb", "GET", "viewer"),
        ("/events/:id/protect", "POST", "operator:events"),
        ("/bookmarks", "GET", "viewer"),
        ("/bookmarks", "POST", "operator:events"),
        ("/bookmarks/:id", "PUT", "operator:events"),
        ("/bookmarks/:id", "DELETE", "operator:events"),
        ("/events/:id/review", "POST", "operator:events"),
        ("/events/:id/ai", "GET", "viewer"),
        ("/events/:id/track", "GET", "viewer"),
        ("/signals", "GET", "viewer"),
        ("/signals", "POST", "viewer"),
        ("/signals/:name", "DELETE", "admin"),
        ("/events/:id/ai/recheck", "POST", "admin"),
        ("/events/:id/ai/:n", "GET", "viewer"),
        ("/ai/reviews", "GET", "admin"),
        ("/seek", "GET", "viewer"),
        ("/clips", "GET", "viewer"),
        ("/clips/:id", "GET", "viewer"),
        ("/export", "GET", "viewer"),
        ("/recordings", "GET", "viewer"),
        ("/recordings/days", "GET", "viewer"),
        ("/playback", "GET", "viewer"),
        ("/playback/picture", "GET", "viewer"),
        ("/still", "GET", "viewer"),
        ("/preview", "GET", "viewer"),
        ("/filmstrip", "GET", "viewer"),
        ("/timelapse", "GET", "viewer"),
        ("/timelapse", "POST", "admin"),
        ("/timelapse/:slug/:date", "GET", "viewer"),
        ("/faces", "GET", "admin"),
        ("/faces/status", "GET", "admin"),
        ("/smart/status", "GET", "viewer"),
        ("/sound/status", "GET", "admin"),
        ("/cameras/:id/sound", "GET", "viewer"),
        ("/smart/search", "GET", "viewer"),
        ("/smart/pic/:id", "GET", "viewer"),
        ("/smart/follow", "GET", "viewer"),
        ("/alert-rules", "GET", "admin"),
        ("/alert-rules", "POST", "admin"),
        ("/alert-rules/preview", "POST", "admin"),
        ("/alert-rules/:id", "DELETE", "admin"),
        ("/faces/models", "POST", "admin"),
        ("/faces/import", "POST", "admin"),
        ("/faces/:id/img", "GET", "admin"),
        ("/faces/:id/name", "POST", "admin"),
        ("/faces/:id", "DELETE", "admin"),
        ("/digest/preview", "GET", "admin"),
        ("/digest/send", "POST", "admin"),
        ("/digests", "GET", "viewer"),
        ("/digests/:id", "GET", "viewer"),
        ("/plates", "GET", "viewer"),
        ("/plates/recent", "GET", "viewer"),
        ("/plates/status", "GET", "admin"),
        ("/plates/models", "POST", "admin"),
        ("/plates/known", "GET", "admin"),
        ("/plates/known", "POST", "admin"),
        ("/plates/known/:id", "PUT", "admin"),
        ("/plates/known/:id", "DELETE", "admin"),
        ("/plates/:id/img", "GET", "viewer"),
        ("/plates/:id", "DELETE", "admin"),
        ("/people", "GET", "admin"),
        ("/people/:id", "PUT", "admin"),
        ("/people/:id", "DELETE", "admin"),
        ("/snapshot/:id", "GET", "viewer"),
        ("/cameras/:id/wake", "POST", "viewer"),
        ("/live/:id", "GET", "viewer"),
        ("/live/:id/info", "GET", "viewer"),
        ("/live/:id/stream", "GET", "viewer"),
        ("/live/:id/ws", "GET", "viewer"),
        ("/live/:id/jpeg", "GET", "viewer"),
        ("/settings", "GET", "admin"),
        ("/settings", "POST", "admin"),
        ("/offsite", "GET", "admin"),
        ("/offsite", "PUT", "admin"),
        ("/offsite/test", "POST", "admin"),
        ("/offsite/run", "POST", "admin"),
        ("/update", "GET", "admin"),
        ("/update/check", "POST", "admin"),
        ("/update/install", "POST", "admin"),
        ("/system/restart", "POST", "admin"),
        ("/overlay", "GET", "viewer"),
        ("/overlay/:name", "POST", "admin"),
        ("/lang", "GET", "viewer"),
        ("/lang/default", "POST", "admin"),
        ("/lang/install", "POST", "admin"),
        ("/lang/upload", "POST", "admin"),
    ];

    /// The methods a route line has (`get(..).post(..)`).
    fn route_methods(how: &str) -> Vec<&'static str> {
        ["GET", "POST", "PUT", "PATCH", "DELETE"]
            .into_iter()
            .filter(|m| {
                let pat = format!("{}(", m.to_ascii_lowercase());
                how.match_indices(&pat).any(|(i, _)| i == 0 || matches!(how.as_bytes()[i - 1], b' ' | b'.' | b':' | b'('))
            })
            .collect()
    }

    fn perms_without(p: &str) -> crate::config::OperatorPerms {
        // (From every right on, also those off by default.)
        let mut x = crate::config::OperatorPerms { siren: true, reboot: true, delete_events: true, switch_cameras: true, ..Default::default() };
        match p {
            "ptz" => x.ptz = false,
            "talk_clip" => x.talk_clip = false,
            "arm" => x.arm = false,
            "events" => x.events = false,
            "camera_detection" => x.camera_detection = false,
            "lights" => x.lights = false,
            "siren" => x.siren = false,
            "reboot" => x.reboot = false,
            "delete_events" => x.delete_events = false,
            "switch_cameras" => x.switch_cameras = false,
            // Lights or siren: neither.
            "controls" => {
                x.lights = false;
                x.siren = false;
            }
            other => panic!("no such right: {other}"),
        }
        x
    }

    #[test]
    fn every_route_is_classified_for_viewers_operators_and_admins() {
        use super::{gate, Role};
        use axum::http::Method;
        let routes = api_routes();
        let mut pairs = Vec::new();
        for (route, how) in &routes {
            let ms = route_methods(how);
            assert!(!ms.is_empty(), "{route}: no method found in {how}");
            for m in ms {
                pairs.push((route.clone(), m));
            }
        }
        assert!(pairs.len() > 180, "the list was read: {}", pairs.len());
        for (route, m) in &pairs {
            assert!(ROLE_TABLE.iter().any(|t| t.0 == route && t.1 == *m), "{route} {m}: add it to ROLE_TABLE (viewer, operator:<right> or admin)");
        }
        for (route, m, _) in ROLE_TABLE {
            assert!(pairs.iter().any(|p| p.0 == *route && p.1 == *m), "{route} {m} is no route");
        }
        let none = crate::config::OperatorPerms { ptz: false, talk_clip: false, arm: false, events: false, camera_detection: false, lights: false, siren: false, reboot: false, delete_events: false, switch_cameras: false };
        let sample = |route: &str| route.split('/').map(|p| if p.starts_with(':') { "1" } else { p }).collect::<Vec<_>>().join("/");
        for (route, m, who) in ROLE_TABLE {
            let p = sample(route);
            let method = Method::from_bytes(m.as_bytes()).unwrap();
            let ok = |r: Role| gate(&p, &method, &r, false).is_ok();
            assert!(ok(Role::Admin), "{route} {m}: admin");
            let viewer = *who == "viewer";
            assert_eq!(ok(Role::Viewer), viewer, "{route} {m}: viewer");
            assert_eq!(ok(Role::Operator(none)), viewer, "{route} {m}: operator with no rights");
            match who.strip_prefix("operator:") {
                Some(right) => {
                    // (Default rights, and the ones that are off by default.)
                    let all = crate::config::OperatorPerms { siren: true, reboot: true, delete_events: true, switch_cameras: true, ..Default::default() };
                    assert!(ok(Role::Operator(all)), "{route} {m}: operator");
                    assert!(!ok(Role::Operator(perms_without(right))), "{route} {m}: operator without {right}");
                    for other in ["ptz", "talk_clip", "arm", "events", "camera_detection", "delete_events", "switch_cameras"].into_iter().filter(|o| o != &right) {
                        assert!(ok(Role::Operator(perms_without(other))), "{route} {m}: operator without {other} only");
                    }
                }
                None => {
                    assert!(viewer || *who == "admin", "{route} {m}: {who}?");
                    assert_eq!(ok(Role::Operator(Default::default())), viewer, "{route} {m}: operator");
                }
            }
            // HEAD is GET.
            if *m == "GET" {
                assert_eq!(gate(&p, &Method::HEAD, &Role::Viewer, false).is_ok(), viewer, "{route} HEAD");
            }
        }
    }

    #[test]
    fn operators_get_nothing_by_path_tricks() {
        use super::{gate, operator_route, Role};
        use axum::http::Method;
        let op = Role::Operator(Default::default());
        for (p, m) in [
            ("/cameras/x/ptz", Method::POST),
            ("/cameras//ptz", Method::POST),
            ("/cameras/1/ptz/", Method::POST),
            ("/cameras/1/ptz/presets", Method::POST),
            ("/cameras/1/ptz", Method::PUT),
            ("/cameras/1/ptz", Method::DELETE),
            ("/cameras/1", Method::DELETE),
            ("/cameras/1", Method::POST),
            ("/cameras", Method::POST),
            ("/cameras/1/enable", Method::POST),
            ("/cameras/1/spots/forget", Method::POST),
            ("/cameras/1/tamper/reference", Method::POST),
            ("/events//protect", Method::POST),
            ("/events/1/ai/recheck", Method::POST),
            ("/settings", Method::POST),
            ("/users", Method::POST),
            ("/overlay/x", Method::POST),
            ("/noisy/1/dismiss", Method::POST),
            ("/timesync/all", Method::POST),
            ("/system/restart", Method::POST),
            ("cameras/1/ptz", Method::POST),
            ("/%63ameras/1/ptz", Method::POST),
            ("/cameras/1/../../settings", Method::POST),
            ("/brand-new", Method::POST),
        ] {
            assert!(operator_route(p, &m).is_none(), "{p} {m}");
            assert!(gate(p, &m, &op, false).is_err(), "{p} {m}");
        }
        // Reads an operator has a viewer's answer for: still admin only.
        for p in ["/settings", "/users", "/logs", "/health", "/cameras/1/tamper", "/cameras/1/onvif", "/cameras/1/report", "/cameras/1/spots", "/storage/plan", "/offsite", "/update", "/alert-rules"] {
            assert!(gate(p, &Method::GET, &op, false).is_err(), "{p}");
        }
        // Limited to some cameras: no arming or profiles (every camera), the rest as before.
        for p in ["/shield", "/profile"] {
            assert!(gate(p, &Method::POST, &op, false).is_ok(), "{p}");
            assert!(gate(p, &Method::POST, &op, true).is_err(), "{p} limited");
            assert!(gate(p, &Method::POST, &Role::Admin, true).is_ok(), "{p} admin");
        }
        for p in ["/cameras/1/pause", "/cameras/1/ptz", "/clips/record", "/events/x-1/protect"] {
            assert!(gate(p, &Method::POST, &op, true).is_ok(), "{p} limited");
        }
        // Switching a camera off is off for an operator until an admin turns it
        // on; then also for one limited to some cameras (the handler: their own).
        assert!(gate("/cameras/1/switch", &Method::POST, &op, false).is_err());
        let sw = Role::Operator(crate::config::OperatorPerms { switch_cameras: true, arm: false, ..Default::default() });
        assert!(gate("/cameras/1/switch", &Method::POST, &sw, true).is_ok(), "switch_cameras, not arm");
        assert!(gate("/cameras/1", &Method::PUT, &op, true).is_ok());
        // Restarting cameras is off for an operator until an admin turns it on.
        assert!(gate("/cameras/1/reboot", &Method::POST, &op, false).is_err());
        let rb = Role::Operator(crate::config::OperatorPerms { reboot: true, ..Default::default() });
        assert!(gate("/cameras/1/reboot", &Method::POST, &rb, true).is_ok());
        assert!(gate("/cameras/1/powercycle", &Method::POST, &rb, false).is_err(), "the power switch stays the admin's");
    }

    #[test]
    fn every_route_is_classified_for_device_tokens() {
        let routes = api_routes();
        assert!(routes.len() > 150, "the list was read: {}", routes.len());
        for (route, _) in &routes {
            let allowed = super::TOKEN_ROUTES.iter().any(|t| t.0 == route);
            let refused = TOKEN_REFUSED.contains(&route.as_str());
            assert!(allowed != refused, "{route}: add it to TOKEN_ROUTES (tokens may) or TOKEN_REFUSED (they may not)");
        }
        // Nothing listed that is not a route, or with a method it does not have.
        for (route, method, _) in super::TOKEN_ROUTES {
            let how = routes.iter().find(|r| r.0 == *route).unwrap_or_else(|| panic!("{route} is no route")).1.to_ascii_lowercase();
            assert!(how.contains(&format!("{}(", method.to_ascii_lowercase())), "{route} has no {method}");
        }
        for route in TOKEN_REFUSED {
            assert!(routes.iter().any(|r| r.0 == *route), "{route} is no route");
        }
    }

    #[test]
    fn device_tokens_are_refused_by_default() {
        use axum::http::Method;
        let may = super::token_may;
        let sample = |route: &str| route.split('/').map(|p| if p.starts_with(':') { "1" } else { p }).collect::<Vec<_>>().join("/");
        for route in TOKEN_REFUSED {
            // (/events/1/ai/recheck and such: no route allowed has that shape.)
            for m in [Method::GET, Method::HEAD, Method::POST, Method::PUT, Method::PATCH, Method::DELETE] {
                for control in [false, true] {
                    assert!(!may(&sample(route), &m, control), "{route} {m} {control}");
                }
            }
        }
        // Routes partly open: only the method listed.
        for (p, m) in [("/cameras", Method::POST), ("/cameras/1", Method::PUT), ("/cameras/1", Method::DELETE), ("/signals", Method::GET), ("/signals", Method::DELETE), ("/clips/1", Method::DELETE)] {
            assert!(!may(p, &m, true), "{p} {m}");
        }
        // A route nobody has thought of yet.
        for p in ["/brand-new", "/cameras/1/brand-new", "/", "", "/cameras/", "/live//ws", "/%63ameras", "/cameras/1/../../settings"] {
            assert!(!may(p, &Method::GET, true), "{p}");
            assert!(!may(p, &Method::POST, true), "{p}");
        }
        // What a watching token does, and control only with control rights.
        for (p, m) in [("/cameras", Method::GET), ("/status", Method::GET), ("/live/1/ws", Method::GET), ("/snapshot/1", Method::GET), ("/snapshot/1", Method::HEAD), ("/events", Method::GET), ("/clips/1", Method::GET), ("/recordings", Method::GET), ("/playback", Method::GET), ("/timeline/events", Method::GET), ("/still", Method::GET), ("/cameras/1/wake", Method::POST), ("/signals", Method::POST), ("/smart/search", Method::GET), ("/smart/pic/1", Method::GET)] {
            assert!(may(p, &m, false), "{p}");
            assert!(may(p, &m, true), "{p}");
        }
        for (p, m) in [("/shield", Method::POST), ("/profile", Method::POST), ("/cameras/1/ptz", Method::POST), ("/cameras/1/ptz/aim", Method::POST), ("/cameras/1/pause", Method::POST), ("/clips/record", Method::POST), ("/events/x/review", Method::POST), ("/events/x/protect", Method::POST)] {
            assert!(!may(p, &m, false), "{p}");
            assert!(may(p, &m, true), "{p}");
        }
    }

    #[test]
    fn a_viewer_manages_only_their_own_two_step_and_tokens() {
        use axum::http::Method;
        for p in ["/me/two-step/start", "/me/two-step/confirm", "/me/two-step/cancel", "/me/two-step/off", "/me/two-step/recovery", "/me/tokens"] {
            assert!(viewer_may_write(p, &Method::POST), "{p}");
        }
        assert!(viewer_may_write("/me/tokens/abc", &Method::DELETE));
        // Their own signed-in devices; a device token never.
        for p in ["/me/sessions/sign-out-others", "/me/sessions/ses-0123456789abcdef/sign-out"] {
            assert!(viewer_may_write(p, &Method::POST), "{p}");
            assert!(!viewer_may_write(p, &Method::DELETE), "{p}");
            for control in [false, true] {
                assert!(!super::token_may(p, &Method::POST, control), "{p}");
            }
        }
        assert!(!viewer_may_write("/me/sessions/x", &Method::POST));
        assert!(!super::token_may("/me/account", &Method::GET, true));
        assert!(!viewer_may_write("/users/ann/two-step/off", &Method::POST));
        assert!(!viewer_may_write("/users/ann/tokens/abc", &Method::DELETE));
        assert!(super::admin_only_path("/users/ann/tokens"), "others' token lists");
        assert!(!super::admin_only_path("/me/account"));
    }
    use axum::http::Method;

    #[test]
    fn viewers_may_report_and_remove_their_phones_only() {
        assert!(viewer_may_write("/presence", &Method::POST));
        assert!(viewer_may_write("/presence/abc-1", &Method::DELETE));
        assert!(!viewer_may_write("/presence/", &Method::DELETE));
        assert!(!viewer_may_write("/presence", &Method::DELETE));
        assert!(!viewer_may_write("/presence/abc", &Method::POST));
        assert!(!viewer_may_write("/presence/abc", &Method::PUT));
        // The rest as before.
        assert!(viewer_may_write("/push/subscribe", &Method::POST));
        assert!(viewer_may_write("/signals", &Method::POST));
        assert!(!viewer_may_write("/signals", &Method::DELETE));
        assert!(viewer_may_write("/links/x/open", &Method::POST));
        assert!(!viewer_may_write("/shield", &Method::POST));
        assert!(!viewer_may_write("/profile", &Method::POST));
        assert!(!viewer_may_write("/settings", &Method::POST));
        assert!(!viewer_may_write("/system/restart", &Method::POST));
    }

    #[test]
    fn a_saved_login_goes_only_to_a_host_it_signed_in_to() {
        use super::{note_saved_login_worked, preview_input, saved_login_worked, use_saved_login, PreviewReq};
        use crate::config::LoginPair;
        let saved = vec![LoginPair { username: "admin".into(), password: "hunter2".into() }, LoginPair { username: "blank".into(), password: String::new() }];
        let req = |url: &str, sub: Option<&str>, user: &str, pw: &str| PreviewReq { url: url.into(), sub_url: sub.map(String::from), username: user.into(), password: pw.into() };
        note_saved_login_worked("10.9.8.7", "admin");
        // The page sends no password: the one saved, in the address only.
        let mut r = req("rtsp://10.9.8.7/main", Some("rtsp://10.9.8.7/sub"), "admin", "");
        use_saved_login(&mut r, &saved, saved_login_worked).unwrap();
        assert_eq!(preview_input(&r).unwrap(), "rtsp://admin:hunter2@10.9.8.7/sub");
        // Any other host: not sent, and not tried with no password either.
        for (url, sub) in [("rtsp://10.9.8.8/main", None), ("rtsp://10.9.8.7/main", Some("rtsp://10.9.8.8/sub")), ("rtsp://evil.example/main", None)] {
            let mut r = req(url, sub, "admin", "");
            assert!(use_saved_login(&mut r, &saved, saved_login_worked).is_err(), "{url} {sub:?}");
            assert!(r.password.is_empty());
        }
        // Another login that signed in elsewhere does not open it.
        note_saved_login_worked("10.9.8.9", "someone");
        assert!(use_saved_login(&mut req("rtsp://10.9.8.9/main", None, "admin", ""), &saved, saved_login_worked).is_err());
        // A typed password, an unsaved name and no name stay as they were.
        let mut r = req("rtsp://10.9.8.8/main", None, "admin", "typed");
        use_saved_login(&mut r, &saved, saved_login_worked).unwrap();
        assert_eq!(r.password, "typed");
        for user in ["other", "blank", ""] {
            let mut r = req("rtsp://10.9.8.8/main", None, user, "");
            use_saved_login(&mut r, &saved, saved_login_worked).unwrap();
            assert!(r.password.is_empty(), "{user}");
        }
    }

    #[test]
    fn a_settings_change_that_will_fail_is_found_on_a_copy() {
        use super::{merge_settings, settings_need_proof, SettingsUpdate};
        let cfg: crate::config::Config = toml::from_str("").unwrap();
        let update = |v: serde_json::Value| serde_json::from_value::<SettingsUpdate>(v).unwrap();
        // A new destination, and something else in the same save that is refused.
        let bad = update(serde_json::json!({ "alerts": { "webhook_url": "https://example.com/hook" }, "watchdog": { "quiet_hours": "whenever" } }));
        assert!(settings_need_proof(&cfg, &bad), "the destination changes");
        let mut copy = cfg.clone();
        assert!(merge_settings(&mut copy, &bad, &[]).err().unwrap().contains("quiet hours"));
        let good = update(serde_json::json!({ "alerts": { "webhook_url": "https://example.com/hook" } }));
        let mut copy = cfg.clone();
        assert!(merge_settings(&mut copy, &good, &[]).is_ok());
        assert_eq!(copy.alerts.webhook_url.as_deref(), Some("https://example.com/hook"));
        assert!(cfg.alerts.webhook_url.is_none(), "only the copy changes");
    }

    #[test]
    fn a_broker_address_is_checked_when_saved() {
        use super::{merge_settings, settings_need_proof, SettingsUpdate};
        let cfg: crate::config::Config = toml::from_str("").unwrap();
        let update = |v: serde_json::Value| serde_json::from_value::<SettingsUpdate>(v).unwrap();
        let save = |v: serde_json::Value| merge_settings(&mut cfg.clone(), &update(v), &[]);
        let e = save(serde_json::json!({ "alerts": { "mqtt_url": "https://broker.lan" } })).err().unwrap();
        assert!(e.contains("mqtts://"), "{e}");
        let e = save(serde_json::json!({ "alerts": { "mqtt_url": "mqtt://broker.lan", "mqtt_ca_file": "/ca.pem" } })).err().unwrap();
        assert!(e.contains("only used with TLS"), "{e}");
        assert!(save(serde_json::json!({ "alerts": { "mqtt_url": "mqtts://u:p@broker.lan" } })).is_ok());
        // The CA file is not read by the merge (it runs before the password
        // is proved, see settings_refusal), only by mqtt_ca_check after it.
        let mut new = cfg.clone();
        let ca = update(serde_json::json!({ "alerts": { "mqtt_url": "mqtts://broker.lan", "mqtt_ca_file": "/no/such/ca.pem" } }));
        assert!(merge_settings(&mut new, &ca, &[]).is_ok());
        let e = super::mqtt_ca_check(&cfg.alerts, &new.alerts).unwrap_err();
        assert!(e.contains("could not be read"), "{e}");
        assert!(super::mqtt_ca_check(&new.alerts, &new.alerts).is_ok(), "unchanged: not read again");
        // A new CA file changes whom alerts trust: it takes the caller's password.
        assert!(settings_need_proof(&cfg, &update(serde_json::json!({ "alerts": { "mqtt_ca_file": "/ca.pem" } }))));
        // A saved address that no longer parses does not block other alert settings.
        let mut old = cfg.clone();
        old.alerts.mqtt_url = Some("weird".into());
        assert!(merge_settings(&mut old, &update(serde_json::json!({ "alerts": { "webhook_url": "https://example.com/hook" } })), &[]).is_ok());
    }

    #[test]
    fn admin_only_reads() {
        for p in ["/settings", "/storage/missing", "/storage/missing/scan", "/storage/missing/apply", "/system/restart", "/system", "/update", "/logs", "/users", "/cameras/3/tamper", "/cameras/3/unusual", "/cameras/3/onvif", "/alert-rules", "/alert-rules/preview", "/homekit", "/homekit/reset"] {
            assert!(super::admin_only_path(p), "{p}");
        }
        for p in ["/tls", "/whoami", "/cameras", "/status", "/cameras/3/tamper/ref/day", "/cameras/3/tamper/incidents/7/cur"] {
            assert!(!super::admin_only_path(p), "{p}");
        }
    }
}

#[cfg(test)]
mod https_settings_tests {
    use super::*;

    fn upd(j: serde_json::Value) -> ServerUpdate {
        serde_json::from_value(j).unwrap()
    }

    #[test]
    fn a_found_cameras_picture_comes_from_its_small_stream() {
        let r = |url: &str, sub: Option<&str>, u: &str, p: &str| PreviewReq { url: url.into(), sub_url: sub.map(String::from), username: u.into(), password: p.into() };
        assert_eq!(preview_input(&r("rtsp://10.0.0.5/main", Some("rtsp://10.0.0.5/sub"), "", "")).unwrap(), "rtsp://10.0.0.5/sub");
        assert_eq!(preview_input(&r("rtsp://10.0.0.5/main", Some(" "), "", "")).unwrap(), "rtsp://10.0.0.5/main");
        // The login goes in the address, escaped.
        assert_eq!(preview_input(&r("rtsp://10.0.0.5:554/m", None, "ann", "p@ss/w:d")).unwrap(), "rtsp://ann:p%40ss%2Fw%3Ad@10.0.0.5:554/m");
        // Nothing but RTSP: not a way to make the server read files or web addresses.
        for bad in ["http://10.0.0.5/x", "file:///etc/passwd", "lavfi://testsrc", "concat:a|b", "/etc/passwd", ""] {
            assert!(preview_input(&r(bad, None, "", "")).is_err(), "{bad}");
        }
    }

    #[test]
    fn https_settings_merge_and_are_checked() {
        let cur = crate::config::ServerConfig { port: 8090, ..Default::default() };
        // Partial: only what is sent changes; port and bind cannot change here.
        let s = apply_server_update(&cur, upd(serde_json::json!({ "tls": true, "port": 1, "bind": "1.2.3.4" }))).unwrap();
        assert!(s.tls && s.port == 8090 && s.bind == cur.bind && s.tls_names.is_empty());
        let s = apply_server_update(&s, upd(serde_json::json!({ "tls_names": ["NVR.tail1.ts.net", "nvr.tail1.ts.net", " 10.0.0.9 "] }))).unwrap();
        assert!(s.tls);
        assert_eq!(s.tls_names, vec!["nvr.tail1.ts.net".to_string(), "10.0.0.9".to_string()]);
        let e = apply_server_update(&s, upd(serde_json::json!({ "tls_names": ["https://nvr.lan/"] }))).unwrap_err();
        assert!(e.contains("not a host name"), "{e}");
        // One file without the other.
        let e = apply_server_update(&s, upd(serde_json::json!({ "tls_cert": "/nowhere/c.pem" }))).unwrap_err();
        assert!(e.contains("both"), "{e}");
        let e = apply_server_update(&s, upd(serde_json::json!({ "tls_cert": "/nowhere/c.pem", "tls_key": "/nowhere/k.pem" }))).unwrap_err();
        assert!(e.contains("could not be read"), "{e}");
        // Bad PEM.
        let dir = std::env::temp_dir().join(format!("amber-https-set-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (cf, kf) = (dir.join("c.pem"), dir.join("k.pem"));
        std::fs::write(&cf, "-----BEGIN CERTIFICATE-----\nnot base64!\n-----END CERTIFICATE-----\n").unwrap();
        std::fs::write(&kf, "junk").unwrap();
        let e = apply_server_update(&s, upd(serde_json::json!({ "tls_cert": cf, "tls_key": kf }))).unwrap_err();
        assert!(e.contains("PEM") || e.contains("no certificate"), "{e}");
        // A real pair, then cleared with "".
        let k = rcgen::KeyPair::generate().unwrap();
        let c = rcgen::CertificateParams::new(vec!["nvr.lan".to_string()]).unwrap().self_signed(&k).unwrap();
        std::fs::write(&cf, c.pem()).unwrap();
        std::fs::write(&kf, k.serialize_pem()).unwrap();
        let s2 = apply_server_update(&s, upd(serde_json::json!({ "tls_cert": cf, "tls_key": kf }))).unwrap();
        assert_eq!(s2.tls_cert.as_deref(), Some(cf.as_path()));
        let s3 = apply_server_update(&s2, upd(serde_json::json!({ "tls_cert": "", "tls_key": " " }))).unwrap();
        assert!(s3.tls_cert.is_none() && s3.tls_key.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The session cookie of an answer.
    fn set_cookie(r: &Response) -> String {
        r.headers().get(header::SET_COOKIE).expect("a cookie").to_str().unwrap().to_string()
    }

    fn post(path: &str, body: &str, secure: bool) -> Request {
        let mut r = Request::builder().method("POST").uri(path).body(Body::from(body.to_string())).unwrap();
        if secure {
            r.extensions_mut().insert(crate::tls::Secure);
        }
        r
    }

    #[tokio::test]
    async fn session_cookie_is_secure_only_over_https() {
        // HTTPS saved on, but this request came over plain http (not
        // restarted yet, or turned off): no Secure flag, or the browser
        // would drop the cookie and sign-in would never stick.
        let mut cfg: crate::config::Config = toml::from_str("").unwrap();
        cfg.server.tls = true;
        cfg.server.users.push(crate::config::UserConfig { disabled: false, username: "ann".into(), password: crate::auth::hash_password("pw-ann-1"), admin: false, cameras: Vec::new(), ..Default::default() });
        let e = Engine::for_test(cfg);
        for secure in [false, true] {
            let code = crate::auth::new_pair_code("ann");
            let r = pair(State(e.clone()), post("/api/pair", &serde_json::json!({ "code": code }).to_string(), secure)).await;
            assert_eq!(r.status(), StatusCode::OK);
            let c = set_cookie(&r);
            assert!(c.starts_with("as_session=") && c.contains("HttpOnly"), "{c}");
            assert_eq!(c.contains("; Secure"), secure, "pair, secure={secure}: {c}");
            let r = login(State(e.clone()), post("/api/login", r#"{"username":"ann","password":"pw-ann-1"}"#, secure)).await;
            assert_eq!(r.status(), StatusCode::OK);
            assert_eq!(set_cookie(&r).contains("; Secure"), secure, "login, secure={secure}");
            // Clearing it: a Secure cookie is only replaced by a Secure answer.
            let r = logout(State(e.clone()), post("/api/logout", "", secure)).await;
            let c = set_cookie(&r);
            assert!(c.contains("Max-Age=0"), "{c}");
            assert_eq!(c.contains("; Secure"), secure, "logout, secure={secure}: {c}");
        }
        // HTTPS saved off, request over TLS (still running with it): Secure.
        e.config.lock().unwrap().server.tls = false;
        let code = crate::auth::new_pair_code("ann");
        let r = pair(State(e.clone()), post("/api/pair", &serde_json::json!({ "code": code }).to_string(), true)).await;
        assert!(set_cookie(&r).contains("; Secure"));
    }

    #[test]
    fn own_certificate_warns_about_links_and_helpers() {
        let cur = crate::config::ServerConfig { tls: true, ..Default::default() };
        let own = crate::config::ServerConfig { tls_cert: Some("/c.pem".into()), tls_key: Some("/k.pem".into()), ..cur.clone() };
        assert!(own_cert_warning(&cur, &own, 0, 0).is_none());
        let w = own_cert_warning(&cur, &own, 2, 1).expect("warned");
        assert!(w.contains("2 linked servers and 1 paired capture helper"), "{w}");
        assert!(own_cert_warning(&cur, &own, 0, 3).unwrap().contains("3 paired capture helpers"));
        // Saved again unchanged, or back to AmberSight's own certificate: no warning.
        assert!(own_cert_warning(&own, &own, 2, 1).is_none());
        assert!(own_cert_warning(&own, &cur, 2, 1).is_none());
    }

    #[test]
    fn restart_refused_when_not_a_service() {
        let r = restart_refusal(false, false).expect("refused");
        assert_eq!(r.status(), StatusCode::CONFLICT);
        assert!(restart_refusal(true, false).is_none());
    }

    #[tokio::test]
    async fn restart_refused_while_an_update_installs() {
        let r = restart_refusal(true, true).expect("refused");
        assert_eq!(r.status(), StatusCode::CONFLICT);
        let body = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["error"], "an update is being installed; try again when it has finished");
        // Not a service wins (nothing to wait for).
        assert!(restart_refusal(false, true).is_some());
    }
}

#[cfg(test)]
mod folder_wait_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    #[test]
    fn a_stuck_folder_is_unknown_in_time_the_others_answer_and_it_is_not_looked_at_twice() {
        let runs = Arc::new(AtomicUsize::new(0));
        let slow = std::path::PathBuf::from("/nas/dead-for-test");
        let quick = std::path::PathBuf::from("/nas/fine-for-test");
        let r = runs.clone();
        let a = BoundedFolder::start(slow.clone(), move || {
            r.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(900));
            serde_json::json!({ "state": "private", "detail": "" })
        });
        let b = BoundedFolder::start(quick, || serde_json::json!({ "state": "open", "detail": "" }));
        let deadline = Instant::now() + Duration::from_millis(300);
        let started = Instant::now();
        let (va, vb) = (a.finish(deadline), b.finish(deadline));
        assert_eq!(va["state"], "unknown");
        assert!(va["detail"].as_str().unwrap().contains("network share"));
        assert_eq!(vb["state"], "open", "the others still report");
        assert!(started.elapsed() < Duration::from_millis(800), "{:?}", started.elapsed());
        // Asked again (the page polls) while the first is still stuck: no second look-up.
        let r = runs.clone();
        let again = BoundedFolder::start(slow.clone(), move || {
            r.fetch_add(1, Ordering::SeqCst);
            serde_json::json!({ "state": "private", "detail": "" })
        });
        assert!(matches!(again, BoundedFolder::Stuck));
        assert_eq!(again.finish(Instant::now())["state"], "unknown");
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        // When the drive answers at last, the path is looked at again.
        std::thread::sleep(Duration::from_millis(1000));
        let ok = BoundedFolder::start(slow, || serde_json::json!({ "state": "private", "detail": "" })).finish(Instant::now() + Duration::from_secs(2));
        assert_eq!(ok["state"], "private");
    }
}

#[cfg(test)]
mod operator_tests {
    use super::{operator_edit_outside, CameraConfig};

    fn cam() -> CameraConfig {
        toml::from_str(
            r#"
            name = "Porch"
            url = "rtsp://admin:secret@192.0.2.10/main"
            sub_url = "rtsp://admin:secret@192.0.2.10/sub"
            username = "admin"
            password = "secret"
            folder = "/mnt/rec"
            ai_min_score = 0.55
            audio_margin_db = 12.5
            alert_labels = ["person"]
            groups = ["Outside"]
            "#,
        )
        .unwrap()
    }

    fn edit(cur: &CameraConfig, patch: serde_json::Value) -> CameraConfig {
        super::merge_camera_json(cur, patch).unwrap()
    }

    #[test]
    fn an_operator_changes_detection_and_alerts_only() {
        use serde_json::json as j;
        let cur = cam();
        // Nothing changed: the whole camera sent back as it is is fine, floats and all.
        let same = serde_json::to_value(&cur).unwrap();
        assert!(operator_edit_outside(&cur, &edit(&cur, same)).is_empty());
        for p in [
            j!({"motion": false}),
            j!({"sensitivity": 0.02, "min_object": 0.01, "max_object": 0.4, "contrast": 30, "min_travel": 0.05, "min_frames": 3, "break_time": 9, "motion_algorithm": "frame-diff", "schedule": "20:00-07:00"}),
            j!({"zones": [{"x": 0.1, "y": 0.1, "w": 0.5, "h": 0.5}], "ignore_zones": []}),
            j!({"alerts": false, "alert_interval": 60, "alert_schedule": "08:00-17:00", "alert_labels": ["car"], "alert_priority": "high"}),
            j!({"no_motion_minutes": 30, "no_motion_schedule": "09:00-17:00"}),
            j!({"audio_trigger": true, "audio_margin_db": 20.0, "audio_min_db": -40.0, "audio_sounds": ["dog"]}),
            j!({"ai": true, "ai_labels": ["person", "dog"], "ai_min_score": 0.7, "ai_ignore_parked": false, "ai_strict": true, "ai_hide_unconfirmed": true, "ai_confirm_camera": true}),
        ] {
            assert!(operator_edit_outside(&cur, &edit(&cur, p.clone())).is_empty(), "{p}");
        }
        // Everything else: refused, by name.
        for (p, k) in [
            (j!({"url": "rtsp://evil/"}), "url"),
            (j!({"sub_url": null}), "sub_url"),
            (j!({"username": "x"}), "username"),
            (j!({"password": ""}), "password"),
            (j!({"name": "Back"}), "name"),
            (j!({"short_name": "B"}), "short_name"),
            (j!({"groups": []}), "groups"),
            (j!({"folder": "/tmp/x"}), "folder"),
            (j!({"enabled": false}), "enabled"),
            (j!({"record": false}), "record"),
            (j!({"record_motion_only": true}), "record_motion_only"),
            (j!({"hwaccel": "vaapi"}), "hwaccel"),
            (j!({"ingest": "ffmpeg"}), "ingest"),
            (j!({"fps": 30}), "fps"),
            (j!({"also_trigger": ["Garage"]}), "also_trigger"),
            (j!({"overlay": true}), "overlay"),
            (j!({"overlay_text": "{v:x}"}), "overlay_text"),
            (j!({"onvif_port": 8000}), "onvif_port"),
            (j!({"watchdog": {"reboot": "onvif"}}), "watchdog"),
            (j!({"packages": true}), "packages"),
            (j!({"share": true}), "share"),
            (j!({"alert_channels": ["push"]}), "alert_channels"),
            (j!({"copy_events_to": "/tmp/evil"}), "copy_events_to"),
            (j!({"copy_events_keep_days": 1}), "copy_events_keep_days"),
            (j!({"copy_events_only_confirmed": true}), "copy_events_only_confirmed"),
            (j!({"copy_events_only_alerts": true}), "copy_events_only_confirmed"),
        ] {
            let new = edit(&cur, p.clone());
            let out = operator_edit_outside(&cur, &new);
            assert!(out.iter().any(|x| x == k), "{p}: {out:?}");
        }
    }

    #[test]
    fn event_copies_are_an_admins() {
        // Never in what an operator may change, and hidden from operators as from viewers.
        assert!(!super::OPERATOR_CAMERA_FIELDS.iter().any(|f| f.starts_with("copy_")));
        for k in ["copy_events_to", "copy_events_keep_days", "copy_events_only_confirmed", "copy_events_status", "folder", "username", "uid", "has_password"] {
            assert!(super::HIDDEN_FROM_NON_ADMINS.contains(&k), "{k}");
        }
    }

    #[test]
    fn every_change_is_told_in_plain_words() {
        use super::{changed_fields, changes_in_words as words};
        let cur = cam();
        let f = |p| changed_fields(&cur, &edit(&cur, p));
        assert_eq!(words(&f(serde_json::json!({"alert_schedule": "08:00-17:00", "zone_polys": [{"points": [[0.1, 0.1], [0.5, 0.1], [0.5, 0.5]]}]}))), "alert schedule, detection zones");
        assert_eq!(words(&f(serde_json::json!({"min_object": 0.02, "contrast": 40, "motion": false}))), "motion sensitivity, motion detection on or off");
        assert_eq!(words(&f(serde_json::json!({"ai_strict": true, "ai_hide_unconfirmed": true}))), "AI confirmation");
        assert_eq!(words(&f(serde_json::json!({"alert_ignore_polys": [{"points": [[0.1, 0.1], [0.5, 0.1], [0.5, 0.5]]}]}))), "areas that don't notify");
        // Every field an operator may change has words of its own (not the catch-all) unless it is AI.
        for k in super::OPERATOR_CAMERA_FIELDS {
            assert!(super::setting_words(k) != "AI confirmation" || k.starts_with("ai_"), "{k}");
        }
    }

    #[test]
    fn zone_sizes_are_held_to_limits_when_they_change() {
        use super::check_camera_sizes as sizes;
        let cur = cam();
        let poly = |n: usize| serde_json::json!({"points": (0..n).map(|i| { let a = i as f64 / n as f64 * 6.28; [0.5 + 0.4 * a.cos(), 0.5 + 0.4 * a.sin()] }).collect::<Vec<_>>()});
        let rect = serde_json::json!({"x": 0.1, "y": 0.1, "w": 0.1, "h": 0.1});
        assert!(sizes(&edit(&cur, serde_json::json!({"zone_polys": [poly(64)], "zones": vec![rect.clone(); 32]})), Some(&cur)).is_ok());
        for p in [
            serde_json::json!({"zone_polys": [poly(65)]}),
            serde_json::json!({"ignore_polys": vec![poly(4); 33]}),
            serde_json::json!({"ignore_polys": [{"points": [[0.1, 0.1], [2.0, 0.1], [0.5, 0.5]]}]}),
            serde_json::json!({"zones": vec![rect.clone(); 33]}),
            serde_json::json!({"ai_labels": vec!["x"; 65]}),
            serde_json::json!({"ai_labels": [""]}),
        ] {
            assert!(sizes(&edit(&cur, p.clone()), Some(&cur)).is_err(), "{p}");
            assert!(sizes(&edit(&cur, p.clone()), None).is_err(), "{p} new");
        }
        // Saved before the limits: still saves while unchanged.
        let big = edit(&cur, serde_json::json!({"zones": vec![rect.clone(); 40]}));
        assert!(sizes(&edit(&big, serde_json::json!({"motion": false})), Some(&big)).is_ok());
        // Unchanged also when a page sends the numbers back with float noise.
        let mut noisy = serde_json::to_value(&big).unwrap()["zones"].clone();
        for z in noisy.as_array_mut().unwrap() {
            z["x"] = serde_json::json!(z["x"].as_f64().unwrap() + 1e-12);
        }
        assert!(sizes(&edit(&big, serde_json::json!({"zones": noisy})), Some(&big)).is_ok());
        // Rectangles inside the picture and not empty; schedules strictly; known values; sounds once.
        for p in [
            serde_json::json!({"zones": [{"x": 0.9, "y": 0.1, "w": 0.2, "h": 0.1}]}),
            serde_json::json!({"ignore_zones": [{"x": -0.1, "y": 0.1, "w": 0.2, "h": 0.1}]}),
            serde_json::json!({"schedule": "08:00-17:00-x"}),
            serde_json::json!({"alert_schedule": "08:00-17:00-09:00"}),
            serde_json::json!({"schedule": "nonsense"}),
            serde_json::json!({"motion_algorithm": "magic"}),
            serde_json::json!({"alert_priority": "loud"}),
            serde_json::json!({"audio_sounds": ["dog bark", "Dog bark"]}),
        ] {
            assert!(sizes(&edit(&cur, p.clone()), Some(&cur)).is_err(), "{p}");
        }
        for p in [
            serde_json::json!({"zones": [{"x": 0.8, "y": 0.0, "w": 0.2, "h": 1.0}]}),
            serde_json::json!({"schedule": "20:00-07:00", "motion_algorithm": "frame-diff", "alert_priority": "urgent"}),
            serde_json::json!({"schedule": null, "alert_schedule": ""}),
        ] {
            assert!(sizes(&edit(&cur, p.clone()), Some(&cur)).is_ok(), "{p}");
        }
        assert!(super::json_close(&serde_json::json!([0.1, {"a": 0.3}]), &serde_json::json!([0.1000000000001, {"a": 0.3}])));
        assert!(!super::json_close(&serde_json::json!([0.1]), &serde_json::json!([0.11])));
    }

    #[tokio::test]
    async fn signals_name_real_cameras_and_a_limited_viewer_sees_only_theirs() {
        use axum::body::Body;
        use axum::http::{header, Request, StatusCode};
        use base64::Engine as _;
        use tower::ServiceExt;
        let mut cfg: crate::config::Config = toml::from_str("[[cameras]]\nname = \"Porch\"\nurl = \"rtsp://x/\"\n\n[[cameras]]\nname = \"Garage\"\nurl = \"rtsp://y/\"\n").unwrap();
        for (name, cams) in [("vic", vec!["Porch".to_string()]), ("val", vec![])] {
            cfg.server.users.push(crate::config::UserConfig { username: name.into(), password: crate::auth::hash_password(&format!("pw-{name}-1")), admin: false, cameras: cams, disabled: false, role: String::new(), perms: Default::default() });
        }
        let e = crate::engine::Engine::for_test(cfg);
        let app = super::build_router(e.clone());
        let call = |method: &str, path: &str, who: &str, body: &str| {
            let b = Request::builder().method(method).uri(path).header(header::HOST, "localhost:8090").header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{who}:pw-{who}-1"))));
            let req = b.body(Body::from(body.to_string())).unwrap();
            let app = app.clone();
            async move {
                let r = app.oneshot(req).await.unwrap();
                let s = r.status();
                let body = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
                (s, serde_json::from_slice::<serde_json::Value>(&body).unwrap_or_default())
            }
        };
        // A camera that does not exist is refused, and nothing is saved.
        assert_eq!(call("POST", "/api/signals", "val", r#"{"name":"a","state":"on","camera":"Nowhere"}"#).await.0, StatusCode::BAD_REQUEST);
        assert!(e.db.signal_cameras().unwrap().is_empty());
        // A limited account cannot tie a signal to a camera it cannot see.
        assert_eq!(call("POST", "/api/signals", "vic", r#"{"name":"a","state":"on","camera":"Garage"}"#).await.0, StatusCode::BAD_REQUEST);
        assert!(e.db.signal_cameras().unwrap().is_empty());
        // Real cameras and no camera work.
        assert_eq!(call("POST", "/api/signals", "val", r#"{"name":"porch door","state":"on","camera":"Porch"}"#).await.0, StatusCode::OK);
        assert_eq!(call("POST", "/api/signals", "val", r#"{"name":"garage door","state":"on","camera":"Garage"}"#).await.0, StatusCode::OK);
        assert_eq!(call("POST", "/api/signals", "val", r#"{"name":"alarm","state":"on"}"#).await.0, StatusCode::OK);
        let names = |v: &serde_json::Value| {
            let mut n: Vec<String> = v["signals"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap().to_string()).collect();
            n.sort();
            n
        };
        let (_, all) = call("GET", "/api/signals", "val", "").await;
        assert_eq!(names(&all), ["alarm", "garage door", "porch door"]);
        let (_, mine) = call("GET", "/api/signals", "vic", "").await;
        assert_eq!(names(&mine), ["alarm", "porch door"], "the garage lane is not sent to an account limited to the porch");
        // The limited account cannot move the garage's lane to its porch (to read it), nor tie the
        // lane of every camera to the porch; nothing changes.
        let now = chrono::Utc::now().timestamp_millis() + 60_000;
        let before = e.db.signal_spans(0, now, now).unwrap();
        assert_eq!(call("POST", "/api/signals", "vic", r#"{"name":"garage door","state":"off","camera":"Porch"}"#).await.0, StatusCode::FORBIDDEN);
        assert_eq!(call("POST", "/api/signals", "vic", r#"{"name":" garage door ","state":"on","camera":"Porch"}"#).await.0, StatusCode::FORBIDDEN);
        assert_eq!(call("POST", "/api/signals", "vic", r#"{"name":"alarm","state":"off","camera":"Porch"}"#).await.0, StatusCode::FORBIDDEN);
        assert_eq!(e.db.signal_spans(0, now, now).unwrap(), before, "no state was changed either");
        let saved = e.db.signal_cameras().unwrap();
        assert_eq!(saved.get("garage door").map(String::as_str), Some("Garage"));
        assert!(!saved.contains_key("alarm"));
        let (_, mine) = call("GET", "/api/signals", "vic", "").await;
        assert_eq!(names(&mine), ["alarm", "porch door"]);
        // A lane made from a camera's name ("Garage input", saved before cameras were) is the garage's too.
        assert!(e.set_signal("Garage input", true, "test"));
        assert_eq!(call("POST", "/api/signals", "vic", r#"{"name":"Garage input","state":"off","camera":"Porch"}"#).await.0, StatusCode::FORBIDDEN);
        // Leaving out "camera" does not let it turn another camera's lane on or off (saved, or
        // named after it), not even a new one named after that camera; nothing changes.
        let before = e.db.signal_spans(0, now, now).unwrap();
        assert_eq!(call("POST", "/api/signals", "vic", r#"{"name":"garage door","state":"off"}"#).await.0, StatusCode::FORBIDDEN);
        assert_eq!(call("POST", "/api/signals", "vic", r#"{"name":" garage door ","state":"off"}"#).await.0, StatusCode::FORBIDDEN);
        assert_eq!(call("POST", "/api/signals", "vic", r#"{"name":"Garage input","state":"off"}"#).await.0, StatusCode::FORBIDDEN);
        assert_eq!(call("POST", "/api/signals", "vic", r#"{"name":"Garage motion","state":"on"}"#).await.0, StatusCode::FORBIDDEN);
        assert_eq!(e.db.signal_spans(0, now, now).unwrap(), before, "no state was changed");
        assert!(!e.db.signal_exists("Garage motion").unwrap());
        // Nor tied to its own camera: a new lane named for another camera is that camera's.
        assert_eq!(call("POST", "/api/signals", "vic", r#"{"name":"Garage motion","state":"on","camera":"Porch"}"#).await.0, StatusCode::FORBIDDEN);
        assert!(!e.db.signal_exists("Garage motion").unwrap());
        // Its own camera's lanes and the lane of every camera (which it sees) it may set.
        assert_eq!(call("POST", "/api/signals", "vic", r#"{"name":"porch door","state":"on"}"#).await.0, StatusCode::OK);
        assert_eq!(call("POST", "/api/signals", "vic", r#"{"name":"alarm","state":"off"}"#).await.0, StatusCode::OK);
        assert!(!e.db.signal_cameras().unwrap().contains_key("alarm"), "still a lane of every camera");
        // An account that sees every camera may set any lane.
        assert_eq!(call("POST", "/api/signals", "val", r#"{"name":"garage door","state":"on"}"#).await.0, StatusCode::OK);
        // Its own camera's lanes, and new lanes, it may.
        assert_eq!(call("POST", "/api/signals", "vic", r#"{"name":"porch door","state":"off","camera":"Porch"}"#).await.0, StatusCode::OK);
        assert_eq!(call("POST", "/api/signals", "vic", r#"{"name":"porch light","state":"on","camera":"Porch"}"#).await.0, StatusCode::OK);
        assert_eq!(e.db.signal_cameras().unwrap().get("porch light").map(String::as_str), Some("Porch"));
        // An account that sees every camera may move any lane.
        assert_eq!(call("POST", "/api/signals", "val", r#"{"name":"alarm","state":"on","camera":"Porch"}"#).await.0, StatusCode::OK);
        assert_eq!(e.db.signal_cameras().unwrap().get("alarm").map(String::as_str), Some("Porch"));
        // At the cap, a new signal is refused with a message that says so.
        let mut n = 0;
        while e.set_signal(&format!("filler {n}"), true, "test") {
            n += 1;
        }
        assert_eq!(e.set_signal_checked("one more", true, "test", None), Err(crate::engine::signals::SignalRefused::TooMany));
        let req = Request::builder().method("POST").uri("/api/signals").header(header::HOST, "localhost:8090").header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, format!("Basic {}", base64::engine::general_purpose::STANDARD.encode("val:pw-val-1")))
            .body(Body::from(r#"{"name":"one more","state":"on"}"#)).unwrap();
        let r = app.clone().oneshot(req).await.unwrap();
        assert_eq!(r.status(), StatusCode::BAD_REQUEST);
        let text = String::from_utf8(axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap();
        assert!(text.contains("too many signals (limit 200)"), "{text}");
    }

    #[test]
    fn signal_cameras_cannot_grow_past_the_signal_cap() {
        let e = crate::engine::Engine::for_test(toml::from_str("[[cameras]]\nname = \"Porch\"\nurl = \"rtsp://x/\"\n").unwrap());
        for n in 0..200 {
            assert!(e.set_signal_for(&format!("s{n}"), true, "test", Some("Porch")));
        }
        assert_eq!(e.db.signal_cameras().unwrap().len(), 200);
        // Over the cap: refused, and no camera row is left behind.
        assert!(!e.set_signal_for("one too many", true, "test", Some("Porch")));
        assert_eq!(e.db.signal_cameras().unwrap().len(), 200);
        assert!(!e.db.signal_cameras().unwrap().contains_key("one too many"));
    }

    #[tokio::test]
    async fn cameras_have_no_masks_and_saving_masks_is_refused() {
        use axum::body::Body;
        use axum::http::{header, Request, StatusCode};
        use base64::Engine as _;
        use tower::ServiceExt;
        let mut cfg: crate::config::Config = toml::from_str("").unwrap();
        cfg.server.users.push(crate::config::UserConfig { username: "ann".into(), password: crate::auth::hash_password("pw-ann-1"), admin: true, cameras: vec![], disabled: false, role: String::new(), perms: Default::default() });
        let e = crate::engine::Engine::for_test(cfg);
        let h = e.add_test_camera("Yard");
        let app = super::build_router(e.clone());
        let call = |method: &str, path: &str, body: &str| {
            let b = Request::builder().method(method).uri(path).header(header::HOST, "localhost:8090").header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Basic {}", base64::engine::general_purpose::STANDARD.encode("ann:pw-ann-1")));
            let req = b.body(Body::from(body.to_string())).unwrap();
            let app = app.clone();
            async move {
                let r = app.oneshot(req).await.unwrap();
                let s = r.status();
                let body = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
                (s, serde_json::from_slice::<serde_json::Value>(&body).unwrap_or_default())
            }
        };
        let (s, v) = call("GET", "/api/cameras", "").await;
        assert_eq!(s, StatusCode::OK);
        let cam = v.as_array().map(|a| a[0].clone()).unwrap_or_else(|| v["cameras"][0].clone());
        assert_eq!(cam["name"], "Yard", "{v}");
        for gone in ["privacy_masks", "mask_mode", "mask_rev"] {
            assert!(cam.get(gone).is_none(), "{gone}: {cam}");
        }
        // Masks, changed or added: 400, saying to use the camera's own.
        let masks = r#"[{"x":0.1,"y":0.1,"w":0.2,"h":0.2}]"#;
        let (s, j) = call("PUT", "/api/cameras/0", &format!(r#"{{"privacy_masks":{masks}}}"#)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert_eq!(j["error"], crate::config::MASKS_GONE, "{j}");
        assert!(h.cfg.read().unwrap().privacy_masks.is_empty(), "nothing was saved");
        let (s, j) = call("POST", "/api/cameras", &format!(r#"{{"name":"Shed","url":"rtsp://192.0.2.7/s","privacy_masks":{masks}}}"#)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert_eq!(j["error"], crate::config::MASKS_GONE, "{j}");
        assert_eq!(e.config.lock().unwrap().cameras.len(), 1, "not added");
        // An empty list, or a level alone (an old page): saved, the level left out.
        let (s, j) = call("PUT", "/api/cameras/0", r#"{"privacy_masks":[],"mask_mode":"recording"}"#).await;
        assert_eq!(s, StatusCode::OK, "{j}");
        assert_eq!(e.camera(0).unwrap().cfg.read().unwrap().mask_mode, None);
        let (s, j) = call("PUT", "/api/cameras/0", r#"{"mask_mode":"everywhere"}"#).await;
        assert_eq!(s, StatusCode::OK, "{j}");
        assert_eq!(e.camera(0).unwrap().cfg.read().unwrap().mask_mode, None);
    }

    /// After the start moved a camera's masks (0.11.2), its zones still save
    /// through the zone editor: the move keeps to the limits saving checks.
    /// And an operator's save from a page of 0.11.1, which still sends the
    /// mask level and "share without the mask", is no admin-only change.
    /// ("share without the mask" is no setting any more: ignored.)
    #[tokio::test]
    async fn zones_save_after_the_masks_moved_and_an_old_page_saves_for_an_operator() {
        use axum::body::Body;
        use axum::http::{header, Request, StatusCode};
        use base64::Engine as _;
        use tower::ServiceExt;
        let mut cfg: crate::config::Config = toml::from_str("").unwrap();
        for (name, admin, role) in [("ann", true, ""), ("otto", false, "operator")] {
            cfg.server.users.push(crate::config::UserConfig { username: name.into(), password: crate::auth::hash_password(&format!("pw-{name}-1")), admin, cameras: vec![], disabled: false, role: role.into(), perms: Default::default() });
        }
        let e = crate::engine::Engine::for_test(cfg);
        let h = e.add_test_camera("Porch");
        // As 0.11.1 left it: 20 ignore zones, 21 masks (one with no size,
        // one outside the picture, one partly outside), shared and confirmed.
        let mut old: crate::config::Config = toml::from_str("[[cameras]]\nname = \"Porch\"\nurl = \"rtsp://127.0.0.1/x\"\nshare = true\nshare_unmasked = true\nmask_mode = \"screen\"\n").unwrap();
        let c = &mut old.cameras[0];
        c.ignore_zones = (0..20).map(|i| crate::config::ZoneRect { x: 0.01 * i as f64, y: 0.0, w: 0.01, h: 0.01 }).collect();
        c.privacy_masks = (0..18).map(|i| crate::config::ZoneRect { x: 0.04 * i as f64, y: 0.5, w: 0.03, h: 0.03 }).collect();
        c.privacy_masks.extend([
            crate::config::ZoneRect { x: 0.2, y: 0.2, w: 0.0, h: 0.1 },
            crate::config::ZoneRect { x: 1.5, y: 0.2, w: 0.1, h: 0.1 },
            crate::config::ZoneRect { x: 0.8, y: 0.8, w: 0.4, h: 0.4 },
        ]);
        let moved = old.move_masks_to_ignore();
        assert_eq!((moved[0].no_zone, moved[0].no_area, moved[0].share_off), (7, 7, true), "{moved:?}");
        let cam = old.cameras.remove(0);
        assert_eq!((cam.ignore_zones.len(), cam.alert_ignore_polys.len()), (crate::config::MAX_ZONES, crate::config::MAX_ALERT_IGNORE_AREAS));
        *h.cfg.write().unwrap() = cam.clone();
        e.config.lock().unwrap().cameras[0] = cam.clone();
        let app = super::build_router(e.clone());
        let call = |who: &'static str, body: String| {
            let req = Request::builder().method("PUT").uri("/api/cameras/0").header(header::HOST, "localhost:8090").header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{who}:pw-{who}-1"))))
                .body(Body::from(body)).unwrap();
            let app = app.clone();
            async move {
                let r = app.oneshot(req).await.unwrap();
                let s = r.status();
                let b = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
                (s, String::from_utf8_lossy(&b).into_owned())
            }
        };
        // The zone editor removes one ignore zone, then one area: both save.
        let mut zones = cam.ignore_zones.clone();
        zones.remove(3);
        let (s, b) = call("ann", serde_json::json!({ "ignore_zones": zones }).to_string()).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(e.camera(0).unwrap().cfg.read().unwrap().ignore_zones.len(), crate::config::MAX_ZONES - 1);
        let mut areas = cam.alert_ignore_polys.clone();
        areas.pop();
        let (s, b) = call("ann", serde_json::json!({ "alert_ignore_polys": areas }).to_string()).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(e.camera(0).unwrap().cfg.read().unwrap().alert_ignore_polys.len(), crate::config::MAX_ALERT_IGNORE_AREAS - 1);
        // An operator's save from an old page: the old fields are dropped, the zones saved.
        zones.remove(0);
        let body = serde_json::json!({ "ignore_zones": zones, "mask_mode": "recording", "share_unmasked": true }).to_string();
        let (s, b) = call("otto", body).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let now = e.camera(0).unwrap().cfg.read().unwrap().clone();
        assert_eq!(now.ignore_zones.len(), crate::config::MAX_ZONES - 2);
        assert!(now.mask_mode.is_none(), "{:?}", now.mask_mode);
        // A setting outside an operator's is still refused.
        let (s, b) = call("otto", r#"{"mask_mode":"screen","record":false}"#.into()).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
        assert!(b.contains("record") && !b.contains("mask_mode"), "{b}");
    }

    #[tokio::test]
    async fn bookmarks_through_the_whole_stack() {
        use axum::body::Body;
        use axum::http::{header, Request, StatusCode};
        use base64::Engine as _;
        use tower::ServiceExt;
        let mut cfg: crate::config::Config = toml::from_str("[[cameras]]\nname = \"Porch\"\nurl = \"rtsp://x/\"\n\n[[cameras]]\nname = \"Garage\"\nurl = \"rtsp://y/\"\n").unwrap();
        let no_events = crate::config::OperatorPerms { events: false, ..Default::default() };
        let users: [(&str, bool, &str, crate::config::OperatorPerms, Vec<String>); 6] = [
            ("ann", true, "", Default::default(), vec![]),
            ("otto", false, "operator", Default::default(), vec![]),
            ("oona", false, "operator", Default::default(), vec![]),
            ("olga", false, "operator", Default::default(), vec!["Porch".to_string()]),
            ("noe", false, "operator", no_events, vec![]),
            ("vic", false, "", Default::default(), vec!["Porch".to_string()]),
        ];
        for (name, admin, role, perms, cams) in users {
            cfg.server.users.push(crate::config::UserConfig { username: name.into(), password: crate::auth::hash_password(&format!("pw-{name}-1")), admin, cameras: cams, disabled: false, role: role.into(), perms });
        }
        let e = crate::engine::Engine::for_test(cfg);
        let app = super::build_router(e.clone());
        let call = |method: &str, path: &str, who: &str, body: &str| {
            let b = Request::builder().method(method).uri(path).header(header::HOST, "localhost:8090").header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{who}:pw-{who}-1"))));
            let req = b.body(Body::from(body.to_string())).unwrap();
            let app = app.clone();
            async move {
                let r = app.oneshot(req).await.unwrap();
                let s = r.status();
                let body = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
                (s, serde_json::from_slice::<serde_json::Value>(&body).unwrap_or_default())
            }
        };
        let at = chrono::Utc::now().timestamp_millis() - 3_600_000;
        let add = |cam: &str, note: &str| format!(r#"{{"at":{at},"camera":{cam},"note":"{note}","keep":true}}"#);
        // Operators and admins add; viewers and operators without the right do not.
        let (s, a) = call("POST", "/api/bookmarks", "otto", &add("\"Garage\"", "Otto's <b>van</b>")).await;
        assert_eq!(s, StatusCode::CREATED, "{a}");
        assert_eq!((a["camera"].as_str(), a["user"].as_str(), a["keep"].as_bool(), a["note"].as_str()), (Some("Garage"), Some("otto"), Some(true), Some("Otto's <b>van</b>")));
        let otto_id = a["id"].as_i64().unwrap();
        let (s, b) = call("POST", "/api/bookmarks", "ann", &add("null", "Power cut")).await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
        assert!(b["camera"].is_null());
        let ann_id = b["id"].as_i64().unwrap();
        assert_eq!(call("POST", "/api/bookmarks", "vic", &add("\"Porch\"", "x")).await.0, StatusCode::FORBIDDEN, "viewer");
        assert_eq!(call("POST", "/api/bookmarks", "noe", &add("\"Porch\"", "x")).await.0, StatusCode::FORBIDDEN, "operator without the events right");
        // Checks: the note, the moment, the camera.
        assert_eq!(call("POST", "/api/bookmarks", "otto", &add("\"Porch\"", "  ")).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(call("POST", "/api/bookmarks", "otto", &add("\"Porch\"", &"a".repeat(501))).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(call("POST", "/api/bookmarks", "otto", &add("\"Nowhere\"", "x")).await.0, StatusCode::NOT_FOUND);
        assert_eq!(call("POST", "/api/bookmarks", "otto", &format!(r#"{{"at":{},"note":"x"}}"#, at + 86_400_000)).await.0, StatusCode::BAD_REQUEST, "the future");
        assert_eq!(call("POST", "/api/bookmarks", "otto", "nonsense").await.0, StatusCode::BAD_REQUEST);
        assert_eq!(call("POST", "/api/bookmarks", "otto", &format!(r#"{{"at":{at},"note":"{}"}}"#, "a".repeat(9000))).await.0, StatusCode::PAYLOAD_TOO_LARGE, "body limit");
        // Limited to some cameras: theirs only, one at a time.
        assert_eq!(call("POST", "/api/bookmarks", "olga", &add("\"Garage\"", "x")).await.0, StatusCode::NOT_FOUND, "another camera");
        assert_eq!(call("POST", "/api/bookmarks", "olga", &add("null", "x")).await.0, StatusCode::FORBIDDEN, "all cameras");
        assert_eq!(call("POST", "/api/bookmarks", "olga", &format!(r#"{{"at":{at},"note":"x"}}"#)).await.0, StatusCode::FORBIDDEN, "left out is all cameras");
        let (s, o) = call("POST", "/api/bookmarks", "olga", &add("\"porch\"", "Olga's porch")).await;
        assert_eq!(s, StatusCode::CREATED, "{o}");
        let olga_id = o["id"].as_i64().unwrap();
        // Reading: a viewer of the porch sees the porch and the all-cameras ones.
        let ids = |v: &serde_json::Value| v["bookmarks"].as_array().unwrap().iter().map(|b| b["id"].as_i64().unwrap()).collect::<Vec<_>>();
        let (s, l) = call("GET", "/api/bookmarks", "vic", "").await;
        assert_eq!(s, StatusCode::OK);
        let mut got = ids(&l);
        got.sort();
        let mut want = vec![ann_id, olga_id];
        want.sort();
        assert_eq!(got, want);
        assert_eq!(l["can_add"].as_bool(), Some(false));
        assert!(l["bookmarks"].as_array().unwrap().iter().all(|b| b["can_edit"] == false));
        assert_eq!(call("GET", "/api/bookmarks?camera=Garage", "vic", "").await.0, StatusCode::NOT_FOUND, "a camera they cannot see");
        let (_, l) = call("GET", "/api/bookmarks", "ann", "").await;
        assert_eq!(ids(&l).len(), 3);
        assert_eq!(ids(&call("GET", "/api/bookmarks?q=VAN", "ann", "").await.1), [otto_id], "any case");
        assert_eq!(ids(&call("GET", "/api/bookmarks?camera=Garage", "ann", "").await.1).len(), 2, "the camera's and the all-cameras ones");
        assert_eq!(ids(&call("GET", &format!("/api/bookmarks?from={}&to={}", at + 1, at + 2), "ann", "").await.1).len(), 0);
        assert_eq!(ids(&call("GET", "/api/bookmarks?limit=1", "ann", "").await.1).len(), 1);
        // Editing: one's own, or any as an admin.
        let (_, l) = call("GET", "/api/bookmarks", "oona", "").await;
        assert!(l["bookmarks"].as_array().unwrap().iter().all(|b| b["can_edit"] == false), "oona made none");
        assert_eq!(call("PUT", &format!("/api/bookmarks/{otto_id}"), "oona", r#"{"note":"mine now"}"#).await.0, StatusCode::FORBIDDEN, "another operator's");
        assert_eq!(call("DELETE", &format!("/api/bookmarks/{otto_id}"), "oona", "").await.0, StatusCode::FORBIDDEN);
        assert_eq!(call("PUT", &format!("/api/bookmarks/{ann_id}"), "otto", r#"{"keep":false}"#).await.0, StatusCode::FORBIDDEN, "an admin's");
        assert_eq!(call("PUT", &format!("/api/bookmarks/{otto_id}"), "vic", r#"{"note":"x"}"#).await.0, StatusCode::FORBIDDEN, "viewer");
        let (s, u) = call("PUT", &format!("/api/bookmarks/{otto_id}"), "otto", r#"{"note":"Van left","keep":false}"#).await;
        assert_eq!((s, u["note"].as_str(), u["keep"].as_bool(), u["camera"].as_str()), (StatusCode::OK, Some("Van left"), Some(false), Some("Garage")), "{u}");
        let (s, u) = call("PUT", &format!("/api/bookmarks/{otto_id}"), "ann", r#"{"camera":null}"#).await;
        assert_eq!((s, u["camera"].is_null(), u["note"].as_str()), (StatusCode::OK, true, Some("Van left")), "admin edits any");
        // Limited: an all-cameras bookmark is not theirs to change, nor is another camera's.
        assert_eq!(call("PUT", &format!("/api/bookmarks/{ann_id}"), "olga", r#"{"note":"x"}"#).await.0, StatusCode::FORBIDDEN);
        assert_eq!(call("PUT", &format!("/api/bookmarks/{olga_id}"), "olga", r#"{"camera":"Garage"}"#).await.0, StatusCode::NOT_FOUND);
        assert_eq!(call("PUT", &format!("/api/bookmarks/{olga_id}"), "olga", r#"{"camera":null}"#).await.0, StatusCode::FORBIDDEN);
        assert_eq!(call("PUT", &format!("/api/bookmarks/{olga_id}"), "olga", r#"{"note":"Porch light"}"#).await.0, StatusCode::OK);
        assert_eq!(call("PUT", "/api/bookmarks/99999", "ann", r#"{"note":"x"}"#).await.0, StatusCode::NOT_FOUND);
        // A bookmark of a camera the caller cannot see: not found, not refused.
        let (_, g) = call("POST", "/api/bookmarks", "ann", &add("\"Garage\"", "garage only")).await;
        let garage_id = g["id"].as_i64().unwrap();
        assert_eq!(call("DELETE", &format!("/api/bookmarks/{garage_id}"), "olga", "").await.0, StatusCode::NOT_FOUND);
        // Deleting.
        assert_eq!(call("DELETE", &format!("/api/bookmarks/{otto_id}"), "otto", "").await.0, StatusCode::OK);
        assert_eq!(call("DELETE", &format!("/api/bookmarks/{otto_id}"), "otto", "").await.0, StatusCode::NOT_FOUND);
        assert_eq!(call("DELETE", &format!("/api/bookmarks/{olga_id}"), "ann", "").await.0, StatusCode::OK);
        // The audit log names them.
        let rows = e.db.audit_rows();
        assert!(rows.iter().any(|r| r.1.contains("bookmark added")) && rows.iter().any(|r| r.1.contains("bookmark deleted")) && rows.iter().any(|r| r.1.contains("no longer kept")) && rows.iter().any(|r| r.1.contains("camera garage to all cameras") && r.1.contains("(made by otto)")), "{rows:?}");
        // Device tokens read, never write (even with control rights).
        let (tok, _) = crate::auth::add_token("otto", "app", true, crate::auth::generation("otto")).unwrap().unwrap();
        let tcall = |method: &str, path: &str, body: &str| {
            let req = Request::builder().method(method).uri(path).header(header::HOST, "localhost:8090").header(header::CONTENT_TYPE, "application/json").header(header::AUTHORIZATION, format!("Bearer {tok}")).body(Body::from(body.to_string())).unwrap();
            let app = app.clone();
            async move {
                let r = app.oneshot(req).await.unwrap();
                let s = r.status();
                (s, serde_json::from_slice::<serde_json::Value>(&axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap()).unwrap_or_default())
            }
        };
        let (s, l) = tcall("GET", "/api/bookmarks", "").await;
        assert_eq!(s, StatusCode::OK);
        assert!(l["can_add"] == false && l["bookmarks"].as_array().unwrap().iter().all(|b| b["can_edit"] == false), "a token edits nothing: {l}");
        assert_eq!(tcall("POST", "/api/bookmarks", &add("\"Porch\"", "x")).await.0, StatusCode::FORBIDDEN);
        assert_eq!(tcall("DELETE", &format!("/api/bookmarks/{ann_id}"), "").await.0, StatusCode::FORBIDDEN);
        // A deleted account's bookmarks are no one's: a new account of that name cannot edit them.
        let (_, g2) = call("POST", "/api/bookmarks", "otto", &add("\"Garage\"", "otto's last")).await;
        e.db.bookmarks_user_removed("otto").unwrap();
        assert_eq!(call("PUT", &format!("/api/bookmarks/{}", g2["id"]), "otto", r#"{"note":"x"}"#).await.0, StatusCode::FORBIDDEN);
        assert_eq!(call("PUT", &format!("/api/bookmarks/{}", g2["id"]), "ann", r#"{"note":"x"}"#).await.0, StatusCode::OK);
    }

    #[tokio::test]
    async fn a_bearer_token_may_write_from_another_origin_nothing_ambient_may() {
        use axum::body::Body;
        use axum::http::{header, Request, StatusCode};
        use base64::Engine as _;
        use tower::ServiceExt;
        let mut cfg: crate::config::Config = toml::from_str("[[cameras]]\nname = \"Porch\"\nurl = \"rtsp://192.0.2.1/a\"\n").unwrap();
        cfg.server.users.push(crate::config::UserConfig { username: "tess".into(), password: crate::auth::hash_password("pw-tess-1"), admin: true, cameras: vec![], disabled: false, role: String::new(), perms: Default::default() });
        let e = crate::engine::Engine::for_test(cfg);
        let app = super::build_router(e.clone());
        let (tok, _) = crate::auth::add_token("tess", "tv", true, crate::auth::generation("tess")).unwrap().unwrap();
        const REFUSED: &str = "request from another web site refused";
        let send = |method: &'static str, path: &'static str, origin: Option<&'static str>, auth: Option<String>| {
            let mut b = Request::builder().method(method).uri(path).header(header::HOST, "nvr.local:8090").header(header::CONTENT_TYPE, "application/json");
            if let Some(o) = origin {
                b = b.header(header::ORIGIN, o);
            }
            if let Some(a) = auth {
                b = b.header(header::AUTHORIZATION, a);
            }
            let req = b.body(Body::from(r#"{"camera":"Porch","minutes":5}"#)).unwrap();
            let app = app.clone();
            async move {
                let r = app.oneshot(req).await.unwrap();
                let s = r.status();
                (s, String::from_utf8_lossy(&axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap()).into_owned())
            }
        };
        let tv = Some("http://tizen.app.example");
        // A TV app on another origin with its Bearer token: not refused as another web site.
        for bearer in [format!("Bearer {tok}"), format!("bearer {tok}")] {
            let (s, body) = send("POST", "/api/me/snooze", tv, Some(bearer)).await;
            assert!(!body.contains(REFUSED) && s != StatusCode::FORBIDDEN, "{s} {body}");
        }
        // What a page on another site can make a browser send is still refused: no
        // credentials, a remembered Basic sign-in (password or token as password),
        // a wrong or unknown token.
        let basic = |u: &str, p: &str| format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{u}:{p}")));
        for auth in [None, Some(basic("tess", "pw-tess-1")), Some(basic("tess", &tok)), Some("Bearer amb_not_a_real_token".to_string()), Some(format!("Token {tok}"))] {
            let (s, body) = send("POST", "/api/me/snooze", tv, auth.clone()).await;
            assert_eq!((s, body.contains(REFUSED)), (StatusCode::FORBIDDEN, true), "{auth:?}");
        }
        // A token together with a session cookie: the cookie would decide who calls
        // (an account's full rights, not the token's), so another site is refused.
        let (_, set) = {
            let req = Request::builder().method("POST").uri("/api/login").header(header::HOST, "nvr.local:8090").header(header::CONTENT_TYPE, "application/json").body(Body::from(r#"{"username":"tess","password":"pw-tess-1"}"#)).unwrap();
            let r = app.clone().oneshot(req).await.unwrap();
            (r.status(), r.headers().get_all(header::SET_COOKIE).iter().filter_map(|v| v.to_str().ok()).map(|v| v.split(';').next().unwrap_or("").to_string()).collect::<Vec<_>>().join("; "))
        };
        assert!(!set.is_empty(), "signed in");
        let req = Request::builder().method("POST").uri("/api/me/snooze").header(header::HOST, "nvr.local:8090").header(header::ORIGIN, "http://tizen.app.example").header(header::COOKIE, set.clone()).header(header::AUTHORIZATION, format!("Bearer {tok}")).header(header::CONTENT_TYPE, "application/json").body(Body::from(r#"{"camera":"Porch","minutes":5}"#)).unwrap();
        let r = app.clone().oneshot(req).await.unwrap();
        let s = r.status();
        let body = String::from_utf8_lossy(&axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap()).into_owned();
        assert_eq!((s, body.contains(REFUSED)), (StatusCode::FORBIDDEN, true), "cookie + token from another site");
        // A cookie that is no session (stale, signed out): it decides nothing, the token call passes.
        let req = Request::builder().method("POST").uri("/api/me/snooze").header(header::HOST, "nvr.local:8090").header(header::ORIGIN, "http://tizen.app.example").header(header::COOKIE, "as_session=not-a-live-session").header(header::AUTHORIZATION, format!("Bearer {tok}")).header(header::CONTENT_TYPE, "application/json").body(Body::from(r#"{"camera":"Porch","minutes":5}"#)).unwrap();
        let r = app.clone().oneshot(req).await.unwrap();
        let s = r.status();
        let body = String::from_utf8_lossy(&axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap()).into_owned();
        assert!(s != StatusCode::FORBIDDEN && !body.contains(REFUSED), "stale cookie + token: {s} {body}");
        // The token still may only do what tokens may: another site gets no more than the app.
        let (s, body) = send("POST", "/api/cameras/0/reboot", tv, Some(format!("Bearer {tok}"))).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{body}");
        assert!(!body.contains(REFUSED), "refused as a token route, not as another site: {body}");
        // Sign-in endpoints stay same-origin only, token or not.
        let (s, body) = send("POST", "/api/display/start", tv, Some(format!("Bearer {tok}"))).await;
        assert_eq!((s, body.contains(REFUSED)), (StatusCode::FORBIDDEN, true));
    }

    #[tokio::test]
    async fn latest_per_camera_gives_each_cameras_newest_alert_only() {
        use axum::body::Body;
        use axum::http::{header, Request, StatusCode};
        use base64::Engine as _;
        use tower::ServiceExt;
        let mut cfg: crate::config::Config = toml::from_str("[[cameras]]\nname = \"Porch\"\nurl = \"rtsp://192.0.2.1/a\"\n[[cameras]]\nname = \"Garage\"\nurl = \"rtsp://192.0.2.2/a\"\nai_hide_unconfirmed = true\n[[cameras]]\nname = \"Shed\"\nurl = \"rtsp://192.0.2.3/a\"\n").unwrap();
        for (name, admin, cams) in [("ann", true, vec![]), ("lim", false, vec!["Porch".to_string()])] {
            cfg.server.users.push(crate::config::UserConfig { username: name.into(), password: crate::auth::hash_password(&format!("pw-{name}-1")), admin, cameras: cams, disabled: false, role: String::new(), perms: Default::default() });
        }
        let e = crate::engine::Engine::for_test(cfg);
        let now = chrono::Utc::now().timestamp();
        let ev = |id: &str, cam: &str, start: i64| crate::engine::Event { id: id.into(), camera_id: 1, camera: cam.into(), start, end: start + 10, score: 0.5, clip: None, thumb: None, objects: vec!["person".into()], protect: false };
        // A busy Porch (many newer alerts), one Garage alert, a Shed alert two days old.
        for i in 0..300 {
            e.db.insert_event(&ev(&format!("porch-{i}"), "Porch", now - 3000 + i * 10)).unwrap();
        }
        e.db.insert_event(&ev("garage-old", "Garage", now - 7200)).unwrap();
        e.db.insert_event(&ev("garage-new", "garage", now - 3600)).unwrap();
        e.db.insert_event(&ev("shed-1", "Shed", now - 2 * 86_400)).unwrap();
        // Unconfirmed on a camera that hides them: not its latest alert.
        e.db.insert_event(&ev("garage-unc", "Garage", now - 60)).unwrap();
        e.db.set_event_unconfirmed("garage-unc").unwrap();
        let app = super::build_router(e.clone());
        let get = |path: String, who: &'static str| {
            let req = Request::builder().uri(path).header(header::HOST, "localhost:8090").header(header::AUTHORIZATION, format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{who}:pw-{who}-1")))).body(Body::empty()).unwrap();
            let app = app.clone();
            async move {
                let r = app.oneshot(req).await.unwrap();
                assert_eq!(r.status(), StatusCode::OK);
                let v: serde_json::Value = serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 1 << 22).await.unwrap()).unwrap();
                v["events"].as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap().to_string()).collect::<Vec<_>>()
            }
        };
        let garage = "garage-new";
        // Default stretch, the last 24 h: newest first, one per camera (names in any case are one camera).
        assert_eq!(get("/api/events?latest_per_camera=1".into(), "ann").await, vec!["porch-299", garage]);
        // A longer stretch reaches the Shed; the cameras filter narrows it.
        assert_eq!(get(format!("/api/events?latest_per_camera=1&since={}", now - 3 * 86_400), "ann").await, vec!["porch-299", garage, "shed-1"]);
        assert_eq!(get(format!("/api/events?latest_per_camera=1&since={}&cameras=Shed,Garage", now - 3 * 86_400), "ann").await, vec![garage, "shed-1"]);
        // A limited account sees only its cameras; asking for others gives nothing.
        // (The test engine runs no cameras, so the account names the ones it asks about.)
        assert_eq!(get(format!("/api/events?latest_per_camera=1&since={}&cameras=Porch,Garage,Shed", now - 3 * 86_400), "lim").await, vec!["porch-299"]);
        assert!(get("/api/events?latest_per_camera=1&cameras=Garage".into(), "lim").await.is_empty());
        // limit and offset do not cut it short.
        assert_eq!(get("/api/events?latest_per_camera=1&limit=1&offset=5".into(), "ann").await, vec!["porch-299", garage]);
        // Without the flag: the ordinary listing.
        assert_eq!(get("/api/events?limit=3".into(), "ann").await.len(), 3);
        // Advertised.
        assert!(super::FEATURES.contains(&"events_latest"));
        assert!(super::FEATURES.contains(&"apple_plain_mp4"));
    }

    #[tokio::test]
    async fn keyset_pages_of_events_with_camera_names_as_json() {
        use axum::body::Body;
        use axum::http::{header, Request, StatusCode};
        use base64::Engine as _;
        use tower::ServiceExt;
        let mut cfg: crate::config::Config = toml::from_str("[[cameras]]\nname = \"Front, Door\"\nurl = \"rtsp://192.0.2.1/a\"\n[[cameras]]\nname = \"Garage\"\nurl = \"rtsp://192.0.2.2/a\"\nai_hide_unconfirmed = true\n[[cameras]]\nname = \"Shed\"\nurl = \"rtsp://192.0.2.3/a\"\n").unwrap();
        for (name, admin, cams) in [("ann", true, vec![]), ("lim", false, vec!["Front, Door".to_string()])] {
            cfg.server.users.push(crate::config::UserConfig { username: name.into(), password: crate::auth::hash_password(&format!("pw-{name}-1")), admin, cameras: cams, disabled: false, role: String::new(), perms: Default::default() });
        }
        let e = crate::engine::Engine::for_test(cfg);
        let ev = |id: &str, cam: &str, start: i64| crate::engine::Event { id: id.into(), camera_id: 1, camera: cam.into(), start, end: start + 10, score: 0.5, clip: None, thumb: None, objects: vec!["person".into()], protect: false };
        // Two cameras' alerts in the same seconds, one Garage alert hidden as unconfirmed.
        for s in 100..110 {
            e.db.insert_event(&ev(&format!("front_door-{s}"), "Front, Door", s)).unwrap();
            e.db.insert_event(&ev(&format!("garage-{s}"), "Garage", s)).unwrap();
            e.db.insert_event(&ev(&format!("shed-{s}"), "Shed", s)).unwrap();
        }
        e.db.set_event_unconfirmed("garage-105").unwrap();
        let app = super::build_router(e.clone());
        let call = |path: String, who: &'static str| {
            let req = Request::builder().uri(path).header(header::HOST, "localhost:8090").header(header::AUTHORIZATION, format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{who}:pw-{who}-1")))).body(Body::empty()).unwrap();
            let app = app.clone();
            async move {
                let r = app.oneshot(req).await.unwrap();
                let s = r.status();
                let v: serde_json::Value = serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 1 << 22).await.unwrap()).unwrap_or_default();
                (s, v)
            }
        };
        let get = |path: String, who: &'static str| async move {
            let (s, v) = call(path, who).await;
            assert_eq!(s, StatusCode::OK);
            v["events"].as_array().unwrap().iter().map(|x| x["id"].as_str().unwrap().to_string()).collect::<Vec<_>>()
        };
        let cams = |names: &[&str]| percent_encoding::utf8_percent_encode(&serde_json::to_string(names).unwrap(), percent_encoding::NON_ALPHANUMERIC).to_string();
        let both = cams(&["Front, Door", "Garage"]);
        // Oldest first after the cursor, ties by id; strictly after it.
        assert_eq!(get(format!("/api/events?after=104&after_id=front_door-104&limit=4&cams={both}"), "ann").await, ["garage-104", "front_door-105", "front_door-106", "garage-106"]);
        // (garage-105 is unconfirmed on a camera that hides those; all=1 shows it.)
        assert_eq!(get(format!("/api/events?after=105&limit=2&cams={both}"), "ann").await, ["front_door-105", "front_door-106"]);
        assert_eq!(get(format!("/api/events?after=105&limit=2&all=1&cams={both}"), "ann").await, ["front_door-105", "garage-105"]);
        // Newest first before it; no id: those that start before `before`.
        assert_eq!(get(format!("/api/events?before=104&before_id=garage-104&limit=3&cams={both}"), "ann").await, ["front_door-104", "garage-103", "front_door-103"]);
        assert_eq!(get(format!("/api/events?before=101&limit=5&cams={both}"), "ann").await, ["garage-100", "front_door-100"]);
        // The row shape is /api/events' own.
        let (_, v) = call(format!("/api/events?after=100&limit=1&cams={}", cams(&["Front, Door"])), "ann").await;
        let row = &v["events"][0];
        assert!(row["id"] == "front_door-100" && row["camera"] == "Front, Door" && row["start"] == 100 && row.get("review").is_some(), "{v}");
        // At most 500 a page.
        for s in 0..520 {
            e.db.insert_event(&ev(&format!("shed-a{s}"), "Shed", 50)).unwrap();
        }
        assert_eq!(get(format!("/api/events?after=0&limit=2000&cams={}", cams(&["Shed"])), "ann").await.len(), 500);
        // A limited account: only its cameras, a forbidden one asked alone gives nothing.
        assert_eq!(get(format!("/api/events?after=108&cams={}", cams(&["Front, Door", "Garage", "Shed"])), "lim").await, ["front_door-108", "front_door-109"]);
        assert!(get(format!("/api/events?after=0&cams={}", cams(&["Garage"])), "lim").await.is_empty());
        // Not a list of names: refused; an empty list: nothing (never every camera).
        for bad in ["after=1&after_id=a.b", "after=1&before=2", "after_id=x", "after=1&latest_per_camera=1", "cams=Front", "cams=%5B1%5D"] {
            assert_eq!(call(format!("/api/events?{bad}"), "ann").await.0, StatusCode::BAD_REQUEST, "{bad}");
        }
        assert!(get("/api/events?after=0&cams=%5B%5D".into(), "ann").await.is_empty());
        assert!(super::FEATURES.contains(&"events_keyset"));
        // Export takes `cams` as a filter too: alone it is the camera choice a
        // limited account needs (no "choose a camera" refusal), and not a list: refused.
        assert_eq!(call(format!("/api/export?cams={}", cams(&["Front, Door"])), "lim").await.0, StatusCode::OK);
        assert_eq!(call("/api/export?cams=Front".into(), "ann").await.0, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn operators_through_the_whole_stack() {
        use axum::body::Body;
        use axum::http::{header, Request, StatusCode};
        use base64::Engine as _;
        use tower::ServiceExt;
        let mut cfg: crate::config::Config = toml::from_str("").unwrap();
        let no_arm = crate::config::OperatorPerms { arm: false, ..Default::default() };
        let users: [(&str, bool, &str, crate::config::OperatorPerms, Vec<String>); 6] = [
            ("ann", true, "", Default::default(), vec![]),
            ("otto", false, "operator", Default::default(), vec![]),
            ("olga", false, "operator", no_arm, vec!["Porch".to_string()]),
            ("vic", false, "", Default::default(), vec![]),
            ("odd", false, "superuser", Default::default(), vec![]),
            ("lim", false, "operator", Default::default(), vec!["Porch".to_string()]),
        ];
        for (name, admin, role, perms, cams) in users {
            cfg.server.users.push(crate::config::UserConfig { username: name.into(), password: crate::auth::hash_password(&format!("pw-{name}-1")), admin, cameras: cams, disabled: false, role: role.into(), perms });
        }
        let e = crate::engine::Engine::for_test(cfg);
        let app = super::build_router(e.clone());
        let call = |method: &str, path: &str, who: &str, origin: Option<&str>, body: &str| {
            let mut b = Request::builder().method(method).uri(path).header(header::HOST, "localhost:8090").header(header::CONTENT_TYPE, "application/json");
            b = b.header(header::AUTHORIZATION, format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{who}:pw-{who}-1"))));
            if let Some(o) = origin {
                b = b.header(header::ORIGIN, o);
            }
            let req = b.body(Body::from(body.to_string())).unwrap();
            let app = app.clone();
            async move {
                let r = app.oneshot(req).await.unwrap();
                let s = r.status();
                let body = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
                (s, String::from_utf8_lossy(&body).into_owned())
            }
        };
        // whoami tells each its role and rights; an operator is no admin.
        let (_, w) = call("GET", "/api/whoami", "olga", None, "").await;
        let w: serde_json::Value = serde_json::from_str(&w).unwrap();
        assert_eq!((w["admin"].as_bool(), w["role"].as_str(), w["perms"]["arm"].as_bool(), w["perms"]["ptz"].as_bool()), (Some(false), Some("operator"), Some(false), Some(true)), "{w}");
        for (who, role) in [("ann", "admin"), ("otto", "operator"), ("vic", "viewer"), ("odd", "viewer")] {
            let (_, w) = call("GET", "/api/whoami", who, None, "").await;
            assert!(w.contains(&format!("\"role\":\"{role}\"")), "{who}: {w}");
        }
        // Arming: admins and operators with the right.
        let disarm = r#"{"armed":false}"#;
        assert_eq!(call("POST", "/api/shield", "ann", None, disarm).await.0, StatusCode::OK);
        assert_eq!(call("POST", "/api/shield", "otto", None, disarm).await.0, StatusCode::OK);
        assert_eq!(call("POST", "/api/shield", "olga", None, disarm).await.0, StatusCode::FORBIDDEN, "right turned off");
        assert_eq!(call("POST", "/api/shield", "vic", None, disarm).await.0, StatusCode::FORBIDDEN);
        assert_eq!(call("POST", "/api/shield", "odd", None, disarm).await.0, StatusCode::FORBIDDEN, "an unknown role is a viewer");
        // Limited to some cameras: no arming or profiles, which change every camera.
        assert_eq!(call("POST", "/api/shield", "lim", None, disarm).await.0, StatusCode::FORBIDDEN);
        assert_eq!(call("POST", "/api/profile", "lim", None, r#"{"name":null}"#).await.0, StatusCode::FORBIDDEN);
        let (_, w) = call("GET", "/api/whoami", "lim", None, "").await;
        assert!(w.contains("\"arm\":false") && w.contains("\"pause\":true") && w.contains("\"limited\":true"), "{w}");
        assert_eq!(call("GET", "/api/camera-defaults", "vic", None, "").await.0, StatusCode::OK);
        // The sign-in answer says the same as whoami for the new session.
        let (s, b) = call("POST", "/api/login", "lim", None, r#"{"username":"lim","password":"pw-lim-1"}"#).await;
        let b: serde_json::Value = serde_json::from_str(&b).unwrap_or_default();
        assert_eq!((s, b["role"].as_str(), b["perms"]["arm"].as_bool(), b["perms"]["pause"].as_bool(), b["limited"].as_bool(), b["admin"].as_bool()), (StatusCode::OK, Some("operator"), Some(false), Some(true), Some(true), Some(false)), "{b}");
        let (_, b) = call("POST", "/api/login", "vic", None, r#"{"username":"vic","password":"pw-vic-1"}"#).await;
        assert!(b.contains("\"role\":\"viewer\"") && b.contains("\"camera_detection\":false"), "{b}");
        // A device token's session: no camera settings or talk, whatever the account may do.
        let (tok, _) = crate::auth::add_token("otto", "app", true, crate::auth::generation("otto")).unwrap().unwrap();
        let req = Request::builder().uri("/api/whoami").header(header::HOST, "localhost:8090").header(header::AUTHORIZATION, format!("Bearer {tok}")).body(Body::empty()).unwrap();
        let r = app.clone().oneshot(req).await.unwrap();
        let w: serde_json::Value = serde_json::from_slice(&axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap()).unwrap();
        assert_eq!((w["role"].as_str(), w["perms"]["arm"].as_bool(), w["perms"]["ptz"].as_bool(), w["perms"]["camera_detection"].as_bool(), w["perms"]["talk_clip"].as_bool()), (Some("operator"), Some(true), Some(true), Some(false), Some(false)), "{w}");
        assert_eq!(call("POST", "/api/shield", "otto", Some("http://evil.example"), disarm).await.0, StatusCode::FORBIDDEN, "another site");
        assert_eq!(call("POST", "/api/cameras/0/pause", "olga", None, "{}").await.0, StatusCode::FORBIDDEN);
        // Switching a camera off: the switch_cameras right, off by default (no
        // such camera here: an admin gets through to the handler).
        let off = r#"{"on":false}"#;
        assert_eq!(call("POST", "/api/cameras/0/switch", "otto", None, off).await.0, StatusCode::FORBIDDEN, "not with arm alone");
        assert_eq!(call("POST", "/api/cameras/0/switch", "ann", None, off).await.0, StatusCode::NOT_FOUND);
        assert_eq!(call("POST", "/api/cameras/0/switch", "olga", None, off).await.0, StatusCode::FORBIDDEN, "right off");
        assert_eq!(call("POST", "/api/cameras/0/switch", "vic", None, off).await.0, StatusCode::FORBIDDEN);
        let req = Request::builder().method("POST").uri("/api/cameras/0/switch").header(header::HOST, "localhost:8090").header(header::CONTENT_TYPE, "application/json").header(header::AUTHORIZATION, format!("Bearer {tok}")).body(Body::from(off)).unwrap();
        assert_eq!(app.clone().oneshot(req).await.unwrap().status(), StatusCode::FORBIDDEN, "not with a device token");
        // Events of their cameras only.
        let keep = r#"{"protect":true}"#;
        assert_eq!(call("POST", "/api/events/porch-1700000000/protect", "olga", None, keep).await.0, StatusCode::OK);
        assert_eq!(call("POST", "/api/events/garage-1700000000/protect", "olga", None, keep).await.0, StatusCode::NOT_FOUND, "another camera");
        assert_eq!(call("POST", "/api/events/garage-1700000000/protect", "otto", None, keep).await.0, StatusCode::OK);
        assert_eq!(call("POST", "/api/events/garage-1700000000/protect", "vic", None, keep).await.0, StatusCode::FORBIDDEN);
        // A clip of a camera they cannot see (or that is not there): not found.
        let (s, b) = call("POST", "/api/clips/record", "olga", None, r#"{"camera":0}"#).await;
        assert!(s == StatusCode::OK && b.contains("camera not found"), "{s} {b}");
        assert_eq!(call("POST", "/api/clips/record", "vic", None, r#"{"camera":0}"#).await.0, StatusCode::FORBIDDEN);
        // Camera settings: through to the handler (no such camera here) for
        // operators; never adding or removing cameras.
        assert_eq!(call("PUT", "/api/cameras/0", "otto", None, r#"{"motion":false}"#).await.0, StatusCode::NOT_FOUND);
        assert_eq!(call("PUT", "/api/cameras/0", "vic", None, r#"{"motion":false}"#).await.0, StatusCode::FORBIDDEN);
        // Admin-only, whatever an operator may do.
        for (m, p, b) in [
            ("GET", "/api/settings", ""),
            ("POST", "/api/settings", "{}"),
            ("GET", "/api/users", ""),
            ("POST", "/api/users", r#"{"username":"otto","role":"admin"}"#),
            ("POST", "/api/users", r#"{"username":"otto","perms":{"ptz":true}}"#),
            ("POST", "/api/users", r#"{"username":"otto","cameras":[]}"#),
            ("GET", "/api/users/ann/tokens", ""),
            ("POST", "/api/cameras", r#"{"name":"x","url":"rtsp://x/"}"#),
            ("DELETE", "/api/cameras/0", ""),
            ("POST", "/api/cameras/0/enable", r#"{"enabled":false}"#),
            ("POST", "/api/overlay/x", "1"),
            ("POST", "/api/system/restart", ""),
            ("GET", "/api/logs", ""),
            ("GET", "/api/health", ""),
            ("GET", "/api/audit", ""),
            ("POST", "/api/alert-rules", "{}"),
            ("GET", "/api/offsite", ""),
            ("POST", "/api/update/install", ""),
            ("POST", "/api/storage/missing/scan", ""),
            ("POST", "/api/links/code", "{}"),
            ("POST", "/api/events/porch-1700000000/ai/recheck", ""),
            ("POST", "/api/event-copy/test", r#"{"path":"/tmp"}"#),
        ] {
            assert_eq!(call(m, p, "otto", None, b).await.0, StatusCode::FORBIDDEN, "{m} {p}");
        }
    }

    #[tokio::test]
    async fn a_disabled_admin_made_an_enabled_operator_takes_the_callers_password() {
        use axum::body::Body;
        use axum::http::{header, Request, StatusCode};
        use base64::Engine as _;
        use tower::ServiceExt;
        let mut cfg: crate::config::Config = toml::from_str("").unwrap();
        for (name, admin, disabled) in [("pf-boss", true, false), ("pf-adm2", true, true), ("pf-vw", false, true)] {
            cfg.server.users.push(crate::config::UserConfig { username: name.into(), password: crate::auth::hash_password(&format!("pw-{name}-1")), admin, cameras: vec![], disabled, role: String::new(), perms: Default::default() });
        }
        let e = crate::engine::Engine::for_test(cfg);
        let app = super::build_router(e.clone());
        let auth = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode("pf-boss:pw-pf-boss-1"));
        for body in [
            r#"{"username":"pf-adm2","role":"operator","disabled":false,"perms":{"arm":true}}"#,
            r#"{"username":"pf-adm2","role":"operator","disabled":false}"#,
            r#"{"username":"pf-adm2","disabled":false}"#,
            r#"{"username":"pf-vw","role":"operator","disabled":false}"#,
        ] {
            let mut req = Request::builder().method("POST").uri("/api/users").header(header::HOST, "localhost:8090").header(header::CONTENT_TYPE, "application/json").header(header::AUTHORIZATION, auth.clone()).body(Body::from(body)).unwrap();
            req.extensions_mut().insert(axum::extract::ConnectInfo(std::net::SocketAddr::from(([192, 168, 1, 50], 5000))));
            let r = app.clone().oneshot(req).await.unwrap();
            let s = r.status();
            let b = String::from_utf8_lossy(&axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap()).into_owned();
            assert!(s == StatusCode::FORBIDDEN && b.contains("your own password"), "{body}: {s} {b}");
        }
        let c = e.config.lock().unwrap();
        let u = |n: &str| c.server.users.iter().find(|u| u.username == n).unwrap().clone();
        assert!(u("pf-adm2").admin && u("pf-adm2").disabled && !u("pf-adm2").is_operator(), "nothing changed");
        assert!(u("pf-vw").disabled && !u("pf-vw").is_operator());
    }

    #[test]
    fn a_camera_is_restarted_at_most_once_a_minute() {
        let t0 = std::time::Instant::now();
        let at = |s: u64| t0 + std::time::Duration::from_secs(s);
        let mut done = Vec::new();
        assert_eq!(super::reboot_slot(&mut done, 3, at(0)), Ok(()));
        assert_eq!(super::reboot_slot(&mut done, 3, at(1)), Err(59), "a double tap");
        assert_eq!(super::reboot_slot(&mut done, 4, at(1)), Ok(()), "another camera");
        assert_eq!(super::reboot_slot(&mut done, 3, at(59)), Err(1));
        assert_eq!(super::reboot_slot(&mut done, 3, at(60)), Ok(()), "a minute on");
        // A restart that failed gives its turn back.
        super::reboot_failed(&mut done, 4);
        assert_eq!(super::reboot_slot(&mut done, 4, at(61)), Ok(()));
        assert_eq!(done.len(), 2, "old entries go");
    }

    #[tokio::test]
    async fn operators_restart_cameras_only_with_the_right() {
        use axum::body::Body;
        use axum::http::{header, Request, StatusCode};
        use base64::Engine as _;
        use tower::ServiceExt;
        let mut cfg: crate::config::Config = toml::from_str("").unwrap();
        let rb = crate::config::OperatorPerms { reboot: true, ..Default::default() };
        for (name, admin, role, perms, cams) in [
            ("rb-ann", true, "", Default::default(), vec![]),
            ("rb-ron", false, "operator", rb, vec![]),
            ("rb-olaf", false, "operator", Default::default(), vec![]),
            ("rb-lim", false, "operator", rb, vec!["Porch".to_string()]),
        ] {
            cfg.server.users.push(crate::config::UserConfig { username: name.into(), password: crate::auth::hash_password(&format!("pw-{name}-1")), admin, cameras: cams, disabled: false, role: role.into(), perms });
        }
        let e = crate::engine::Engine::for_test(cfg);
        // Two cameras with no way to be restarted: the handler answers at
        // once (502, nothing is asked of a network) when it is reached.
        for name in ["Porch", "Garage"] {
            e.add_test_camera(name).cfg.write().unwrap().url = "usb:0".into();
        }
        // A network camera (never asked: only listed).
        e.add_test_camera("Gate").cfg.write().unwrap().url = "rtsp://192.0.2.1:554/stream".into();
        let app = super::build_router(e.clone());
        let send = |method: &str, path: &str, auth: String, body: &str| {
            let req = Request::builder().method(method).uri(path).header(header::HOST, "localhost:8090").header(header::CONTENT_TYPE, "application/json").header(header::AUTHORIZATION, auth).body(Body::from(body.to_string())).unwrap();
            let app = app.clone();
            async move {
                let r = app.oneshot(req).await.unwrap();
                let s = r.status();
                let body = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
                (s, String::from_utf8_lossy(&body).into_owned())
            }
        };
        let basic = |who: &str| format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{who}:pw-{who}-1")));
        let reached = |r: &(StatusCode, String)| r.0 == StatusCode::BAD_GATEWAY && r.1.contains("restarted remotely");
        // Admins, and operators with the right.
        let r = send("POST", "/api/cameras/0/reboot", basic("rb-ann"), "").await;
        assert!(reached(&r), "admin: {r:?}");
        let r = send("POST", "/api/cameras/1/reboot", basic("rb-ron"), "").await;
        assert!(reached(&r), "operator with the right: {r:?}");
        // The restart is logged with who asked.
        assert!(e.db.audit_rows().iter().any(|(u, a, d)| u == "rb-ron" && a == "camera restart" && d.starts_with("Garage")), "{:?}", e.db.audit_rows());
        // Without the right: refused before anything is tried.
        let (s, b) = send("POST", "/api/cameras/0/reboot", basic("rb-olaf"), "").await;
        assert!(s == StatusCode::FORBIDDEN && b.contains("may not"), "{s} {b}");
        // Limited to the Porch: that camera only.
        let r = send("POST", "/api/cameras/0/reboot", basic("rb-lim"), "").await;
        assert!(reached(&r), "limited, its own camera: {r:?}");
        assert_eq!(send("POST", "/api/cameras/1/reboot", basic("rb-lim"), "").await.0, StatusCode::NOT_FOUND, "a camera it cannot see");
        // Never from a device token, even one with control rights.
        let (tok, _) = crate::auth::add_token("rb-ron", "app", true, crate::auth::generation("rb-ron")).unwrap().unwrap();
        assert_eq!(send("POST", "/api/cameras/0/reboot", format!("Bearer {tok}"), "").await.0, StatusCode::FORBIDDEN);
        // The power switch stays the admin's.
        assert_eq!(send("POST", "/api/cameras/0/powercycle", basic("rb-ron"), "").await.0, StatusCode::FORBIDDEN);
        // whoami and the sign-in answer say so.
        let perm = |b: String| serde_json::from_str::<serde_json::Value>(&b).unwrap()["perms"]["reboot"].as_bool();
        for (who, want) in [("rb-ann", true), ("rb-ron", true), ("rb-olaf", false), ("rb-lim", true)] {
            assert_eq!(perm(send("GET", "/api/whoami", basic(who), "").await.1), Some(want), "{who}");
        }
        assert_eq!(perm(send("GET", "/api/whoami", format!("Bearer {tok}"), "").await.1), Some(false), "a device token");
        let body = r#"{"username":"rb-ron","password":"pw-rb-ron-1"}"#;
        assert_eq!(perm(send("POST", "/api/login", basic("rb-ron"), body).await.1), Some(true), "sign-in answer");
        assert!(super::FEATURES.contains(&"camera_reboot"));
        // The camera list says which cameras can't be restarted from here
        // (operators don't get the watchdog settings to tell).
        let (s, b) = send("GET", "/api/cameras", basic("rb-ron"), "").await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let list: serde_json::Value = serde_json::from_str(&b).unwrap();
        let off = |name: &str| list["cameras"].as_array().unwrap().iter().find(|c| c["name"] == name).map(|c| c["reboot_off"].clone());
        assert_eq!(off("Porch"), Some(serde_json::Value::Bool(true)), "not a network camera");
        assert_eq!(off("Gate"), Some(serde_json::Value::Bool(false)), "a network camera");
        e.camera(2).unwrap().cfg.write().unwrap().watchdog = Some(crate::config::CameraWatchdog { reboot: Some("Off".into()), ..Default::default() });
        let list: serde_json::Value = serde_json::from_str(&send("GET", "/api/cameras", basic("rb-ron"), "").await.1).unwrap();
        assert_eq!(list["cameras"].as_array().unwrap().iter().find(|c| c["name"] == "Gate").map(|c| c["reboot_off"].clone()), Some(serde_json::Value::Bool(true)), "set never to be restarted (any spelling the server takes)");
    }
}

#[cfg(test)]
mod ask_tests {
    use crate::transcode::http::Ask;

    fn ask(method: &str, range: Option<&str>) -> Ask {
        let mut b = axum::http::Request::builder().method(method).uri("/api/clips/x");
        if let Some(r) = range {
            b = b.header(axum::http::header::RANGE, r);
        }
        super::ask_of(&b.body(axum::body::Body::empty()).unwrap())
    }

    #[test]
    fn ranges_on_converted_answers() {
        assert!(ask("GET", None) == Ask::Start);
        assert!(ask("GET", Some("bytes=0-")) == Ask::Start);
        assert!(ask("GET", Some("bytes=0-0")) == Ask::Headers, "the headers-only probe");
        assert!(ask("HEAD", None) == Ask::Headers);
        // AVPlayer's first request: from byte 0 with an end, which starts the conversion.
        assert!(ask("GET", Some("bytes=0-1")) == Ask::Resume(Some((0, Some(1)))));
        assert!(ask("GET", Some("bytes=1304-")) == Ask::Resume(Some((1304, None))));
        assert!(ask("GET", Some("bytes=5-18446744073709551615")) == Ask::Resume(Some((5, Some(u64::MAX)))));
        assert!(ask("GET", Some("bytes=-500")) == Ask::Resume(None));
        assert!(ask("GET", Some("bytes=9-3")) == Ask::Resume(None));
    }
}

#[cfg(test)]
mod demo_and_snooze_tests {
    use axum::body::Body;
    use axum::http::{header, Request, StatusCode};
    use base64::Engine as _;
    use tower::ServiceExt;

    /// A server with an admin, a viewer, a viewer limited to Porch, an operator
    /// and a demo viewer, each name starting with `tag` (sign-in state is global).
    fn site(tag: &str, demo_user: &str) -> (std::sync::Arc<crate::engine::Engine>, axum::Router) {
        let mut text = format!("[server]\ndemo_user = \"{demo_user}\"\n\n[[cameras]]\nname = \"Porch\"\nurl = \"rtsp://x/\"\n\n[[cameras]]\nname = \"Garage\"\nurl = \"rtsp://y/\"\n");
        for (name, extra) in [("ann", "admin = true"), ("vic", "admin = false"), ("lim", "admin = false\ncameras = [\"Porch\"]"), ("otto", "admin = false\nrole = \"operator\""), ("demo", "admin = false")] {
            text += &format!("\n[[server.users]]\nusername = \"{tag}{name}\"\npassword = \"{}\"\n{extra}\n", crate::auth::hash_password(&format!("pw-{tag}{name}-1")));
        }
        let mut e = crate::engine::Engine::for_test(toml::from_str(&text).unwrap());
        // (Account changes save the config.)
        std::sync::Arc::get_mut(&mut e).unwrap().config_path = config_file(tag);
        let app = super::build_router(e.clone());
        (e, app)
    }

    fn config_file(tag: &str) -> String {
        std::env::temp_dir().join(format!("ambersight-demo-{tag}-{}.toml", std::process::id())).to_string_lossy().to_string()
    }

    struct Call<'a> {
        method: &'a str,
        path: &'a str,
        ip: [u8; 4],
        basic: Option<String>,
        cookie: Option<String>,
        bearer: Option<String>,
        origin: Option<&'a str>,
        body: Option<&'a str>,
    }

    fn call<'a>(method: &'a str, path: &'a str) -> Call<'a> {
        Call { method, path, ip: [10, 0, 0, 1], basic: None, cookie: None, bearer: None, origin: None, body: None }
    }

    /// (status, body, the session cookie set).
    async fn send(app: &axum::Router, c: Call<'_>) -> (StatusCode, String, Option<String>) {
        let mut b = Request::builder().method(c.method).uri(c.path).header(header::HOST, "localhost:8090");
        if let Some(u) = &c.basic {
            b = b.header(header::AUTHORIZATION, format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{u}:pw-{u}-1"))));
        }
        if let Some(t) = &c.bearer {
            b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        if let Some(k) = &c.cookie {
            b = b.header(header::COOKIE, format!("as_session={k}"));
        }
        if let Some(o) = c.origin {
            b = b.header(header::ORIGIN, o);
        }
        let body = match c.body {
            Some(j) => {
                b = b.header(header::CONTENT_TYPE, "application/json");
                Body::from(j.to_string())
            }
            None => Body::empty(),
        };
        let mut req = b.body(body).unwrap();
        req.extensions_mut().insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((c.ip, 5000))));
        let r = app.clone().oneshot(req).await.unwrap();
        let s = r.status();
        let cookie = r.headers().get_all(header::SET_COOKIE).iter().filter_map(|v| v.to_str().ok()).find(|v| v.starts_with("as_session=")).map(str::to_string);
        let body = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
        (s, String::from_utf8_lossy(&body).into_owned(), cookie)
    }

    fn json(s: &str) -> serde_json::Value {
        serde_json::from_str(s).unwrap_or_else(|e| panic!("{e}: {s}"))
    }

    #[tokio::test]
    async fn switching_cameras_off_admins_and_operators() {
        let tag = "csw";
        let mut text = String::from("[server]\n");
        for (name, extra) in [("ann", "admin = true"), ("otto", "admin = false\nrole = \"operator\""), ("osw", "admin = false\nrole = \"operator\"\ncameras = [\"Garage\"]\nperms = { switch_cameras = true, arm = false }")] {
            text += &format!("\n[[server.users]]\nusername = \"{tag}{name}\"\npassword = \"{}\"\n{extra}\n", crate::auth::hash_password(&format!("pw-{tag}{name}-1")));
        }
        let mut e = crate::engine::Engine::for_test(toml::from_str(&text).unwrap());
        std::sync::Arc::get_mut(&mut e).unwrap().config_path = config_file(tag);
        for n in ["Porch", "Garage"] {
            let h = e.add_test_camera(n);
            h.cfg.write().unwrap().record = false;
            h.running.write().unwrap().record = false;
        }
        let app = super::build_router(e.clone());
        let sw = |p: &'static str, u: &str, body: &'static str| Call { basic: Some(format!("{tag}{u}")), body: Some(body), ..call("POST", p) };
        let (off, on) = (r#"{"on":false}"#, r#"{"on":true}"#);
        let told = |who: &str| crate::account_http::sent_log().lock().unwrap().iter().filter(|(t, _)| t.contains(&format!("operator {tag}{who}"))).cloned().collect::<Vec<_>>();
        // Off for an operator unless an admin turned it on (arm is not enough).
        assert_eq!(send(&app, sw("/api/cameras/0/switch", "otto", off)).await.0, StatusCode::FORBIDDEN);
        assert!(!e.camera_off("Porch"));
        let (_, w, _) = send(&app, Call { basic: Some(format!("{tag}otto")), ..call("GET", "/api/whoami") }).await;
        assert_eq!(json(&w)["perms"]["switch_cameras"].as_bool(), Some(false), "{w}");
        let (_, w, _) = send(&app, Call { basic: Some(format!("{tag}osw")), ..call("GET", "/api/whoami") }).await;
        assert_eq!(json(&w)["perms"]["switch_cameras"].as_bool(), Some(true), "{w}");
        // With the right, limited to Garage: not Porch...
        assert_eq!(send(&app, sw("/api/cameras/0/switch", "osw", off)).await.0, StatusCode::NOT_FOUND);
        assert!(!e.camera_off("Porch"));
        // ...but Garage, and admins are told.
        let (s, b, _) = send(&app, sw("/api/cameras/1/switch", "osw", off)).await;
        assert_eq!((s, json(&b)["switched_off"].as_bool()), (StatusCode::OK, Some(true)), "{b}");
        let t = told("osw");
        assert!(t.len() == 1 && t[0].0 == format!("Garage: switched off by operator {tag}osw") && t[0].1.contains("switched Garage off"), "{t:?}");
        // Switching it on again, or off again (no change), tells no one.
        let (s, b, _) = send(&app, sw("/api/cameras/1/switch", "osw", on)).await;
        assert_eq!((s, json(&b)["switched_off"].as_bool()), (StatusCode::OK, Some(false)), "{b}");
        assert_eq!(told("osw").len(), 1);
        // A device token: never.
        let (tok, _) = crate::auth::add_token(&format!("{tag}osw"), "control", true, crate::auth::generation(&format!("{tag}osw"))).unwrap().unwrap();
        assert_eq!(send(&app, Call { bearer: Some(tok), body: Some(off), ..call("POST", "/api/cameras/1/switch") }).await.0, StatusCode::FORBIDDEN);
        assert!(!e.camera_off("Garage"));
        // An admin switching: no message about it.
        let (s, _, _) = send(&app, sw("/api/cameras/0/switch", "ann", off)).await;
        assert!(s == StatusCode::OK && e.camera_off("Porch"));
        assert!(told("ann").is_empty());
        crate::account_http::flush_gathering(&e, &format!("operator-switch:{tag}osw"));
        assert!(super::FEATURES.contains(&"camera_switch"));
    }

    #[tokio::test]
    async fn deleting_one_event_admins_and_operators() {
        // As `site`, with a data folder of its own.
        let tag = "evd";
        let dir = std::env::temp_dir().join(format!("ambersight-evd-web-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("clips")).unwrap();
        std::fs::create_dir_all(dir.join("thumbs").join("ai")).unwrap();
        let mut text = format!("[server]\ndemo_user = \"{tag}demo\"\n\n[[cameras]]\nname = \"Porch\"\nurl = \"rtsp://x/\"\n\n[[cameras]]\nname = \"Garage\"\nurl = \"rtsp://y/\"\n");
        for (name, extra) in [("ann", "admin = true"), ("vic", "admin = false"), ("lim", "admin = false\ncameras = [\"Porch\"]"), ("otto", "admin = false\nrole = \"operator\""), ("olim", "admin = false\nrole = \"operator\"\ncameras = [\"Garage\"]\nperms = { delete_events = true }"), ("demo", "admin = false")] {
            text += &format!("\n[[server.users]]\nusername = \"{tag}{name}\"\npassword = \"{}\"\n{extra}\n", crate::auth::hash_password(&format!("pw-{tag}{name}-1")));
        }
        let mut e = crate::engine::Engine::for_test(toml::from_str(&text).unwrap());
        {
            let m = std::sync::Arc::get_mut(&mut e).unwrap();
            m.config_path = config_file(tag);
            m.data_dir = dir.clone();
        }
        let app = super::build_router(e.clone());
        let ev = |id: &str, camera: &str, protect: bool| crate::engine::Event { id: id.into(), camera_id: 0, camera: camera.into(), start: 1_700_000_000, end: 1_700_000_012, score: 0.5, clip: Some(format!("/api/clips/{id}")), thumb: Some(id.into()), objects: vec![], protect };
        let files = |id: &str| [dir.join("clips").join(format!("{id}.mp4")), dir.join("thumbs").join(format!("{id}.jpg")), dir.join("thumbs/ai").join(id).join("0.jpg")];
        let put = |id: &str, camera: &str, protect: bool| {
            e.db.insert_event(&ev(id, camera, protect)).unwrap();
            e.db.save_ai_review(id, camera, 1_700_000_000, true, "{}").unwrap();
            std::fs::create_dir_all(dir.join("thumbs/ai").join(id)).unwrap();
            for f in files(id) {
                std::fs::write(f, b"x").unwrap();
            }
        };
        let all_there = |id: &str| e.db.get_event(id).unwrap().is_some() && e.db.ai_review(id).unwrap().is_some() && files(id).iter().all(|f| f.exists());
        let del = |p: &'static str, u: &str| Call { basic: Some(format!("{tag}{u}")), ..call("DELETE", p) };
        put("porch-1700000000", "Porch", false);
        put("garage-1700000000", "Garage", false);
        put("porch-1700000500", "Porch", true);
        put("garage-1700000900", "Garage", false);

        // Viewers, an operator with the usual rights (deleting is off unless turned on), an account limited to some cameras and the demo account: refused, nothing goes
        // (the same answer for an event that is not there: nothing is learned).
        for u in ["vic", "otto", "lim"] {
            for p in ["/api/events/porch-1700000000", "/api/events/garage-1700000000", "/api/events/porch-1"] {
                assert_eq!(send(&app, del(p, u)).await.0, StatusCode::FORBIDDEN, "{u} {p}");
            }
        }
        let (s, _, c) = send(&app, Call { ip: [10, 1, 0, 9], ..call("POST", "/api/demo/signin") }).await;
        assert_eq!(s, StatusCode::OK);
        let demo = token(&c.unwrap());
        assert_eq!(send(&app, Call { cookie: Some(demo), ..call("DELETE", "/api/events/porch-1700000000") }).await.0, StatusCode::FORBIDDEN);
        // A device token: only one made with control rights, of an admin.
        let (view_tok, _) = crate::auth::add_token(&format!("{tag}ann"), "viewer scope", false, crate::auth::generation(&format!("{tag}ann"))).unwrap().unwrap();
        assert_eq!(send(&app, Call { bearer: Some(view_tok), ..call("DELETE", "/api/events/porch-1700000000") }).await.0, StatusCode::FORBIDDEN);
        let (op_tok, _) = crate::auth::add_token(&format!("{tag}otto"), "control", true, crate::auth::generation(&format!("{tag}otto"))).unwrap().unwrap();
        assert_eq!(send(&app, Call { bearer: Some(op_tok), ..call("DELETE", "/api/events/porch-1700000000") }).await.0, StatusCode::FORBIDDEN);
        // An operator with the delete_events right, limited to Garage: a Porch event is not found (also one that is not there).
        for p in ["/api/events/porch-1700000000", "/api/events/porch-1"] {
            assert_eq!(send(&app, del(p, "olim")).await.0, StatusCode::NOT_FOUND, "{p}");
        }
        let (olim_view, _) = crate::auth::add_token(&format!("{tag}olim"), "viewer scope", false, crate::auth::generation(&format!("{tag}olim"))).unwrap().unwrap();
        assert_eq!(send(&app, Call { bearer: Some(olim_view), ..call("DELETE", "/api/events/garage-1700000000") }).await.0, StatusCode::FORBIDDEN);
        // ...and deletes one of its own cameras' events, with an audit line.
        let (s, b, _) = send(&app, del("/api/events/garage-1700000900", "olim")).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert!(e.db.get_event("garage-1700000900").unwrap().is_none() && files("garage-1700000900").iter().all(|f| !f.exists()));
        assert!(e.db.recent_audit(50).unwrap().iter().any(|(_, u, _, a, d, _)| u == "evdolim" && a == "event deleted" && d.starts_with("garage-1700000900 ")));
        // Admins hear of it: who deleted what (camera and time); more within minutes are gathered.
        let told = |who: &str| crate::account_http::sent_log().lock().unwrap().iter().filter(|(t, _)| t.contains(&format!("operator {who}"))).cloned().collect::<Vec<_>>();
        let t = told("evdolim");
        assert!(t.len() == 1 && t[0].0 == "event deleted by operator evdolim" && t[0].1.contains("deleted the event of Garage at ") && t[0].1.contains("garage-1700000900"), "{t:?}");
        put("garage-1700000950", "Garage", false);
        assert_eq!(send(&app, del("/api/events/garage-1700000950", "olim")).await.0, StatusCode::OK);
        assert_eq!(told("evdolim").len(), 1, "gathered, not sent at once");
        crate::account_http::flush_gathering(&e, "operator-delete:evdolim");
        let t = told("evdolim");
        assert!(t.len() == 2 && t[1].0 == "more events deleted by operator evdolim" && t[1].1.contains("Garage at "), "{t:?}");
        // A display (wall TV) only watches; another web site's page cannot.
        assert!(!crate::display::display_allowed("/events/porch-1700000000", &axum::http::Method::DELETE));
        assert_eq!(send(&app, Call { origin: Some("http://evil.example"), ..del("/api/events/porch-1700000000", "ann") }).await.0, StatusCode::FORBIDDEN);
        assert!(all_there("porch-1700000000") && all_there("garage-1700000000"));

        // Unknown and bad ids; a kept event: refused until it is no longer kept.
        assert_eq!(send(&app, del("/api/events/porch-1", "ann")).await.0, StatusCode::NOT_FOUND);
        assert_eq!(send(&app, del("/api/events/a.b", "ann")).await.0, StatusCode::BAD_REQUEST);
        let (s, b, _) = send(&app, del("/api/events/porch-1700000500", "ann")).await;
        assert_eq!(s, StatusCode::CONFLICT, "{b}");
        assert!(json(&b)["error"].as_str().unwrap().contains("kept"), "{b}");
        assert!(all_there("porch-1700000500"));

        // An admin: the row, its picture, clip, AI frames and AI review go; another event stays.
        let (s, b, _) = send(&app, Call { ip: [192, 168, 1, 20], ..del("/api/events/porch-1700000000", "ann") }).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(json(&b), serde_json::json!({ "result": "deleted", "id": "porch-1700000000", "files_left": [] }));
        assert!(e.db.get_event("porch-1700000000").unwrap().is_none() && e.db.ai_review("porch-1700000000").unwrap().is_none());
        assert!(files("porch-1700000000").iter().all(|f| !f.exists()));
        assert!(all_there("garage-1700000000"));
        assert_eq!(send(&app, del("/api/events/porch-1700000000", "ann")).await.0, StatusCode::NOT_FOUND, "gone");
        assert!(told("evdann").is_empty(), "an admin deleting is not reported");
        // The audit log says who, from where and what.
        let rows = e.db.recent_audit(50).unwrap();
        assert!(
            rows.iter().any(|(_, u, ip, a, d, st)| u == "evdann" && ip == "192.168.1.20" && a == "event deleted" && d.starts_with("porch-1700000000 (Porch, ") && *st == 200),
            "{rows:?}"
        );
        // An admin's token with control rights may.
        let (tok, _) = crate::auth::add_token(&format!("{tag}ann"), "control", true, crate::auth::generation(&format!("{tag}ann"))).unwrap().unwrap();
        assert_eq!(send(&app, Call { bearer: Some(tok), ..call("DELETE", "/api/events/garage-1700000000") }).await.0, StatusCode::OK);
        assert!(e.db.get_event("garage-1700000000").unwrap().is_none());
        assert!(super::FEATURES.contains(&"event_delete"));
        assert!(super::FEATURES.contains(&"caps_area"));
        // The blocking part alone (what still runs when the caller has hung up
        // and the handler was dropped): the event goes and the audit line is there.
        put("porch-1700000900", "Porch", false);
        let r = super::delete_event_now(&e, &super::Access(None), "porch-1700000900", "evdann", "192.168.1.21").unwrap();
        assert!(matches!(r, crate::engine::event_delete::Deleted::Done { .. }), "{r:?}");
        let rows = e.db.recent_audit(50).unwrap();
        assert!(rows.iter().any(|(_, u, ip, a, d, _)| u == "evdann" && ip == "192.168.1.21" && a == "event deleted" && d.starts_with("porch-1700000900 (Porch, ")), "{rows:?}");
        // A request dropped at once: the work it started still writes its line.
        put("porch-1700000950", "Porch", false);
        let fut = app.clone().oneshot({
            let mut r = Request::builder().method("DELETE").uri("/api/events/porch-1700000950").header(header::HOST, "localhost:8090");
            r = r.header(header::AUTHORIZATION, format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{tag}ann:pw-{tag}ann-1"))));
            r.body(Body::empty()).unwrap()
        });
        // (Polled until the blocking work has started, then dropped.)
        let _ = tokio::time::timeout(std::time::Duration::from_millis(1), fut).await;
        for _ in 0..200 {
            if e.db.recent_audit(50).unwrap().iter().any(|(_, _, _, a, d, _)| a == "event deleted" && d.starts_with("porch-1700000950 ")) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        if e.db.get_event("porch-1700000950").unwrap().is_none() {
            assert!(e.db.recent_audit(50).unwrap().iter().any(|(_, _, _, a, d, _)| a == "event deleted" && d.starts_with("porch-1700000950 ")), "deleted without an audit line");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn language_api_rights_and_routes() {
        let (e, app) = site("lg", "lgdemo");
        // This build pins real packs: with downloads off, nothing here ever reaches the network.
        e.config.lock().unwrap().update.check = false;
        let as_user = |m: &'static str, p: &'static str, u: &str, body: Option<&'static str>| Call { basic: Some(u.to_string()), body, ..call(m, p) };
        // Public: the server's default language (the code only), and a pack that is not there.
        let (s, b, _) = send(&app, call("GET", "/api/lang/server-default")).await;
        assert_eq!((s, json(&b)["code"].is_null()), (StatusCode::OK, true), "{b}");
        assert_eq!(send(&app, call("GET", "/api/lang/de")).await.0, StatusCode::NOT_FOUND);
        assert_eq!(send(&app, call("GET", "/api/lang/xx")).await.0, StatusCode::NOT_FOUND);
        assert_eq!(send(&app, call("GET", "/api/lang/..%2Fsettings")).await.0, StatusCode::NOT_FOUND);
        // The rest needs a sign-in, whatever the method.
        for (m, p) in [("GET", "/api/lang"), ("POST", "/api/lang/default"), ("POST", "/api/lang/install"), ("POST", "/api/lang/upload")] {
            assert_eq!(send(&app, call(m, p)).await.0, StatusCode::UNAUTHORIZED, "{m} {p}");
        }
        // A viewer reads the list and changes nothing.
        let (s, b, _) = send(&app, as_user("GET", "/api/lang", "lgvic", None)).await;
        let v = json(&b);
        assert_eq!(s, StatusCode::OK, "{b}");
        assert!(v["installed"].is_array() && v["available"].is_array() && v["downloads"].is_object() && v["default"].is_null() && v["user"].is_null(), "{b}");
        for (p, body) in [("/api/lang/default", Some(r#"{"code":null}"#)), ("/api/lang/install", Some(r#"{"code":"de"}"#)), ("/api/lang/upload", Some("{}"))] {
            assert_eq!(send(&app, as_user("POST", p, "lgvic", body)).await.0, StatusCode::FORBIDDEN, "{p}");
        }
        // Their own choice rides in their preferences and comes back in the list; a made-up one does not.
        assert_eq!(send(&app, as_user("PATCH", "/api/ui/prefs", "lgvic", Some(r#"{"lang":"de"}"#))).await.0, StatusCode::OK);
        assert_eq!(json(&send(&app, as_user("GET", "/api/lang", "lgvic", None)).await.1)["user"], "de");
        assert_eq!(send(&app, as_user("PATCH", "/api/ui/prefs", "lgvic", Some(r#"{"lang":"../x"}"#))).await.0, StatusCode::OK);
        assert!(json(&send(&app, as_user("GET", "/api/lang", "lgvic", None)).await.1)["user"].is_null());
        // The admin: bad codes are refused; a good one is stored even though its pack cannot be fetched now.
        for body in [r#"{"code":"zz"}"#, r#"{"code":"en-XA"}"#, r#"{"code":"en"}"#, r#"{"code":5}"#] {
            assert_eq!(send(&app, as_user("POST", "/api/lang/default", "lgann", Some(body))).await.0, StatusCode::BAD_REQUEST, "{body}");
        }
        let (s, b, _) = send(&app, as_user("POST", "/api/lang/default", "lgann", Some(r#"{"code":"de"}"#))).await;
        assert_eq!((s, json(&b)["default"].clone()), (StatusCode::OK, serde_json::json!("de")), "{b}");
        assert_eq!(json(&send(&app, call("GET", "/api/lang/server-default")).await.1)["code"], "de");
        assert_eq!(json(&send(&app, as_user("GET", "/api/lang", "lgvic", None)).await.1)["default"], "de");
        let (s, _, _) = send(&app, as_user("POST", "/api/lang/default", "lgann", Some(r#"{"code":null}"#))).await;
        assert_eq!(s, StatusCode::OK);
        assert!(json(&send(&app, call("GET", "/api/lang/server-default")).await.1)["code"].is_null());
        // Install: refused while downloads are off (a pinned pack is then installed from a file);
        // upload: a pack that is not the pinned bytes is refused.
        assert_eq!(send(&app, as_user("POST", "/api/lang/install", "lgann", Some(r#"{"code":"de"}"#))).await.0, StatusCode::CONFLICT);
        assert_eq!(send(&app, as_user("POST", "/api/lang/install", "lgann", Some(r#"{"code":"../x"}"#))).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(send(&app, as_user("POST", "/api/lang/upload", "lgann", Some(r#"{"lang":"de","messages":{}}"#))).await.0, StatusCode::BAD_REQUEST);
        // The changes are in the audit log.
        let seen = e.db.audit_rows();
        assert!(seen.iter().any(|(u, a, _)| u == "lgann" && a == "language default changed"), "{seen:?}");
        assert!(seen.iter().any(|(u, a, _)| u == "lgann" && a == "language pack upload refused"), "{seen:?}");
    }

    /// The session token in a Set-Cookie value.
    fn token(set_cookie: &str) -> String {
        set_cookie.trim_start_matches("as_session=").split(';').next().unwrap().to_string()
    }

    #[tokio::test]
    async fn demo_sign_in_and_what_it_may_not_do() {
        let (e, app) = site("d1", "d1demo");
        // Told before sign-in; nobody is the demo account yet.
        let (s, w, _) = send(&app, call("GET", "/api/whoami")).await;
        let w = json(&w);
        assert_eq!((s, w["demo"].as_bool(), w["demo_account"].as_bool(), w["signed_in"].as_bool()), (StatusCode::OK, Some(true), Some(false), Some(false)), "{w}");
        let features = w["features"].as_array().unwrap();
        assert!(features.iter().any(|f| f == "demo") && features.iter().any(|f| f == "snooze"), "{w}");
        // A native app: no body, no Content-Type, no Origin.
        let (s, b, c) = send(&app, Call { ip: [10, 1, 0, 1], ..call("POST", "/api/demo/signin") }).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let b = json(&b);
        assert_eq!((b["user"].as_str(), b["role"].as_str(), b["admin"].as_bool(), b["demo"].as_bool(), b["demo_account"].as_bool(), b["signed_in"].as_bool()), (Some("d1demo"), Some("viewer"), Some(false), Some(true), Some(true), Some(true)), "{b}");
        let c = c.expect("a session cookie");
        assert!(c.contains("HttpOnly") && c.contains("Max-Age=86400") && !c.contains("; Secure"), "{c}");
        let tok = token(&c);
        // A day long, not 30.
        let left = crate::auth::session_expires(&tok).unwrap() - chrono::Utc::now().timestamp();
        assert!((86_000..=86_400).contains(&left), "{left}");
        // A browser on this server's page works; another site's page is refused.
        let (s, _, _) = send(&app, Call { ip: [10, 1, 0, 1], origin: Some("http://localhost:8090"), ..call("POST", "/api/demo/signin") }).await;
        assert_eq!(s, StatusCode::OK);
        let (s, _, c2) = send(&app, Call { ip: [10, 1, 0, 1], origin: Some("http://evil.example"), ..call("POST", "/api/demo/signin") }).await;
        assert_eq!((s, c2.is_none()), (StatusCode::FORBIDDEN, true));
        // whoami with the session says it is the demo account.
        let me = |m, p| Call { cookie: Some(tok.clone()), ..call(m, p) };
        let w = json(&send(&app, me("GET", "/api/whoami")).await.1);
        assert_eq!((w["demo_account"].as_bool(), w["user"].as_str()), (Some(true), Some("d1demo")), "{w}");
        assert!(crate::auth::session_is_demo(&tok), "marked a demo session");
        // Its password opens nothing: demo sign-in is the only way in.
        let w = json(&send(&app, Call { basic: Some("d1demo".into()), ..call("GET", "/api/whoami") }).await.1);
        assert_eq!((w["signed_in"].as_bool(), w["demo_account"].as_bool()), (Some(false), Some(false)), "{w}");
        assert_eq!(send(&app, Call { basic: Some("d1demo".into()), ..call("GET", "/api/me/account") }).await.0, StatusCode::UNAUTHORIZED);
        let (s, b, c) = send(&app, Call { body: Some(r#"{"username":"d1demo","password":"pw-d1demo-1"}"#), ..call("POST", "/api/login") }).await;
        assert_eq!((s, b.as_str(), c.is_none()), (StatusCode::FORBIDDEN, super::DEMO_SIGN_IN_ONLY, true));
        // Others are not.
        let w = json(&send(&app, Call { basic: Some("d1vic".into()), ..call("GET", "/api/whoami") }).await.1);
        assert_eq!((w["demo"].as_bool(), w["demo_account"].as_bool()), (Some(true), Some(false)), "{w}");
        // Watching works.
        for p in ["/api/cameras", "/api/status", "/api/me/snooze", "/api/events"] {
            assert_eq!(send(&app, me("GET", p)).await.0, StatusCode::OK, "{p}");
        }
        // Everything refused, with the demo answer.
        for (m, p, body) in [
            ("POST", "/api/me/password", r#"{"current":"x","new":"y-long-enough"}"#),
            ("GET", "/api/me/account", ""),
            ("POST", "/api/me/sessions/sign-out-others", ""),
            ("POST", "/api/me/sessions/abc/sign-out", ""),
            ("POST", "/api/me/two-step/start", "{}"),
            ("POST", "/api/me/two-step/confirm", "{}"),
            ("POST", "/api/me/two-step/cancel", "{}"),
            ("POST", "/api/me/two-step/off", "{}"),
            ("POST", "/api/me/two-step/recovery", "{}"),
            ("POST", "/api/me/tokens", r#"{"name":"x"}"#),
            ("DELETE", "/api/me/tokens/1", ""),
            ("POST", "/api/me/snooze", r#"{"camera":"Porch","minutes":10}"#),
            ("POST", "/api/push/subscribe", "{}"),
            ("POST", "/api/push/test", ""),
            ("POST", "/api/presence", r#"{"device_id":"a","home":true}"#),
            ("DELETE", "/api/presence/a", ""),
            ("POST", "/api/signals", r#"{"name":"x","on":true}"#),
            ("POST", "/api/links/abc/open", ""),
            ("GET", "/api/export", ""),
            ("PUT", "/api/ui/prefs", "{}"),
            ("PATCH", "/api/ui/prefs", "{}"),
            ("POST", "/api/cameras/0/wake", ""),
            ("GET", "/api/playback?camera=Porch&from=1700000000000&to=1700000060000&download=1&caps=h264:1920x1080", ""),
        ] {
            let (s, b, _) = send(&app, Call { body: (!body.is_empty()).then_some(body), ..me(m, p) }).await;
            assert_eq!((s, b.as_str()), (StatusCode::FORBIDDEN, super::DEMO_REFUSED), "{m} {p}");
        }
        // A plain viewer may.
        assert_eq!(send(&app, Call { basic: Some("d1vic".into()), ..call("GET", "/api/me/account") }).await.0, StatusCode::OK);
        assert_ne!(send(&app, Call { basic: Some("d1vic".into()), body: Some("{}"), ..call("PATCH", "/api/ui/prefs") }).await.0, StatusCode::FORBIDDEN);
        // No new-device alert or record for demo sign-ins.
        let rows = e.db.audit_rows();
        assert!(!rows.iter().any(|r| r.1.contains("new device")), "{rows:?}");
        // Not one audit line per sign-in (see DemoGate::tally for the count).
        assert!(rows.iter().filter(|r| r.1.contains("demo sign-in")).count() <= 1, "{rows:?}");
        // Not pairable: an admin's code for it is refused, and a code made anyway does not sign in.
        let (s, b, _) = send(&app, Call { basic: Some("d1ann".into()), body: Some(r#"{"origin":"http://localhost:8090"}"#), ..call("POST", "/api/users/d1demo/pair") }).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
        let code = crate::auth::new_pair_code("d1demo");
        let body = serde_json::json!({ "code": code }).to_string();
        let (s, _, c) = send(&app, Call { body: Some(&body), ..call("POST", "/api/pair") }).await;
        assert_eq!((s, c.is_none()), (StatusCode::UNAUTHORIZED, true));
    }

    #[tokio::test]
    async fn only_admins_open_the_homekit_pairing_window() {
        let (e, app) = site("hk1", "");
        let open = r#"{"action":"open"}"#;
        // Viewers and operators: refused; nothing is written to the audit log for them.
        for who in ["hk1vic", "hk1lim", "hk1otto"] {
            for (m, p, body) in [("POST", "/api/homekit/pairing", Some(open)), ("POST", "/api/homekit/pairing", Some(r#"{"action":"stop"}"#)), ("GET", "/api/homekit", None)] {
                let (s, _, _) = send(&app, Call { basic: Some(who.into()), body, ..call(m, p) }).await;
                assert_eq!(s, StatusCode::FORBIDDEN, "{who} {m} {p}");
            }
        }
        // An admin's device token, even with control rights: refused.
        let (tok, _) = crate::auth::add_token("hk1ann", "app", true, crate::auth::generation("hk1ann")).unwrap().unwrap();
        let (s, _, _) = send(&app, Call { bearer: Some(tok), body: Some(open), ..call("POST", "/api/homekit/pairing") }).await;
        assert_eq!(s, StatusCode::FORBIDDEN);
        assert!(!e.db.audit_rows().iter().any(|r| r.2.contains("homekit")), "{:?}", e.db.audit_rows());
        // An admin is let through (HomeKit is off here: told so), and it is in the audit log.
        let (s, b, _) = send(&app, Call { basic: Some("hk1ann".into()), body: Some(open), ..call("POST", "/api/homekit/pairing") }).await;
        assert_ne!(s, StatusCode::FORBIDDEN, "{b}");
        assert!(e.db.audit_rows().iter().any(|r| r.0 == "hk1ann" && r.2 == "/homekit/pairing"), "{:?}", e.db.audit_rows());
        // A wrong action or unknown field: refused before anything is done.
        let (s, _, _) = send(&app, Call { basic: Some("hk1ann".into()), body: Some(r#"{"action":"open","x":1}"#), ..call("POST", "/api/homekit/pairing") }).await;
        assert!(s.is_client_error() && s != StatusCode::FORBIDDEN, "{s}");
    }

    #[tokio::test]
    async fn demo_sign_in_is_rate_limited_per_address() {
        let (_e, app) = site("d2", "d2demo");
        for i in 0..10 {
            assert_eq!(send(&app, Call { ip: [10, 2, 0, 1], ..call("POST", "/api/demo/signin") }).await.0, StatusCode::OK, "{i}");
        }
        assert_eq!(send(&app, Call { ip: [10, 2, 0, 1], ..call("POST", "/api/demo/signin") }).await.0, StatusCode::TOO_MANY_REQUESTS);
        // Another address is not held up.
        assert_eq!(send(&app, Call { ip: [10, 2, 0, 2], ..call("POST", "/api/demo/signin") }).await.0, StatusCode::OK);
    }

    #[tokio::test]
    async fn demo_sign_in_is_404_when_off() {
        for (tag, demo_user) in [("d3", "d3ann"), ("d4", "d4otto"), ("d5", "nobody"), ("d6", "")] {
            let (_e, app) = site(tag, demo_user);
            let (s, _, c) = send(&app, Call { ip: [10, 3, 0, 1], ..call("POST", "/api/demo/signin") }).await;
            assert_eq!((s, c.is_none()), (StatusCode::NOT_FOUND, true), "{demo_user}");
            let w = json(&send(&app, call("GET", "/api/whoami")).await.1);
            assert_eq!(w["demo"].as_bool(), Some(false), "{demo_user}");
            // An admin named as the demo account keeps all its rights.
            if tag == "d3" {
                let w = json(&send(&app, Call { basic: Some("d3ann".into()), ..call("GET", "/api/whoami") }).await.1);
                assert_eq!((w["admin"].as_bool(), w["demo_account"].as_bool()), (Some(true), Some(false)), "{w}");
                assert_eq!(send(&app, Call { basic: Some("d3ann".into()), ..call("GET", "/api/me/account") }).await.0, StatusCode::OK);
            }
        }
    }

    #[test]
    fn demo_sessions_are_capped_least_recently_used_first() {
        let id = crate::auth::Identity { user: "d7demo".into(), admin: false };
        let new = || crate::auth::new_demo_session(id.clone(), crate::auth::generation("d7demo"), Default::default()).unwrap();
        let (first, second) = (new(), new());
        // The first is still in use: it stays; the second, made earliest of the rest, goes.
        crate::auth::session_used_at(&first, chrono::Utc::now().timestamp() + 1000);
        for _ in 0..crate::auth::MAX_DEMO_SESSIONS {
            new();
        }
        assert_eq!(crate::auth::live_sessions("d7demo"), crate::auth::MAX_DEMO_SESSIONS);
        assert!(crate::auth::session_expires(&first).is_some(), "used lately: kept");
        assert!(crate::auth::session_expires(&second).is_none(), "the least recently used ended");
    }

    #[tokio::test]
    async fn turning_demo_off_ends_its_sessions() {
        for how in ["off", "promoted", "other account"] {
            let tag = match how { "off" => "d8", "promoted" => "d9", _ => "d10" };
            let (e, app) = site(tag, &format!("{tag}demo"));
            let (s, _, c) = send(&app, Call { ip: [10, 8, 0, 1], ..call("POST", "/api/demo/signin") }).await;
            assert_eq!(s, StatusCode::OK);
            let tok = token(&c.unwrap());
            let me = |m, p| Call { cookie: Some(tok.clone()), ..call(m, p) };
            assert_eq!(send(&app, me("GET", "/api/cameras")).await.0, StatusCode::OK);
            {
                let mut cfg = e.config.lock().unwrap();
                match how {
                    "off" => cfg.server.demo_user = None,
                    "promoted" => cfg.server.users.iter_mut().find(|u| u.username == format!("{tag}demo")).unwrap().role = "operator".into(),
                    _ => cfg.server.demo_user = Some(format!("{tag}vic")),
                }
            }
            // The old cookie is no session at all now: none of what it was refused opens up.
            for (m, p, body) in [("GET", "/api/me/account", ""), ("POST", "/api/push/subscribe", "{}"), ("POST", "/api/presence", r#"{"device_id":"a","home":true}"#), ("POST", "/api/signals", r#"{"name":"x","on":true}"#), ("POST", "/api/me/snooze", r#"{"camera":"Porch","minutes":10}"#), ("POST", "/api/me/sessions/sign-out-others", ""), ("GET", "/api/cameras", "")] {
                assert_eq!(send(&app, Call { body: (!body.is_empty()).then_some(body), ..me(m, p) }).await.0, StatusCode::UNAUTHORIZED, "{how}: {m} {p}");
            }
            let w = json(&send(&app, me("GET", "/api/whoami")).await.1);
            assert_eq!(w["signed_in"].as_bool(), Some(false), "{how}: {w}");
            assert!(crate::auth::session_expires(&tok).is_none(), "{how}: ended, not only refused");
            // Back on: it does not come back.
            if how == "off" {
                e.config.lock().unwrap().server.demo_user = Some(format!("{tag}demo"));
                assert_eq!(send(&app, me("GET", "/api/cameras")).await.0, StatusCode::UNAUTHORIZED);
            }
        }
    }

    fn add_devices(e: &crate::engine::Engine, user: &str) {
        let sub = crate::db::PushSub { endpoint: format!("https://fcm.googleapis.com/x/{user}"), user: user.into(), p256dh: "k".into(), auth: "a".into(), device: "d".into(), kind: "browser".into(), ..Default::default() };
        e.db.push_save(&sub, 0).unwrap();
        let d = crate::db::PresenceDevice { user: user.into(), device_id: format!("ph-{user}"), name: "Phone".into(), home: true, updated_ms: 1, created_ms: 1 };
        assert!(e.db.presence_report(&d, 10, 100).unwrap().is_ok());
        e.db.snooze_set(user, "porch", i64::MAX).unwrap();
    }

    fn devices(e: &crate::engine::Engine, user: &str) -> (usize, usize, usize) {
        (e.db.push_list(Some(user)).unwrap().len(), e.db.presence_list(Some(user)).unwrap().len(), e.db.snooze_list(user, 0).unwrap().len())
    }

    #[tokio::test]
    async fn the_demo_account_keeps_no_push_or_presence_devices() {
        let (e, app) = site("d12", "d12demo");
        // Left from before (an ordinary account then, or an older version).
        add_devices(&e, "d12demo");
        add_devices(&e, "d12vic");
        // At the first look (the server's start): gone.
        assert_eq!(send(&app, call("GET", "/api/whoami")).await.0, StatusCode::OK);
        assert_eq!(devices(&e, "d12demo"), (0, 0, 0));
        assert_eq!(devices(&e, "d12vic"), (1, 1, 1), "others keep theirs");
        // Never sent to and never counted, whatever is in the database.
        add_devices(&e, "d12demo");
        {
            let cfg = e.config.lock().unwrap();
            assert!(!crate::push::wants(&cfg, "d12demo", &crate::push::Audience::Camera("Porch".into())));
            assert!(crate::push::wants(&cfg, "d12vic", &crate::push::Audience::Camera("Porch".into())));
            let names = crate::engine::presence::account_names(&cfg);
            assert!(!cfg.presence.counts("d12demo", &names) && cfg.presence.counts("d12vic", &names));
        }
        assert!(!e.presence_counts("d12demo"));
        // A change of the demo account: the new one's go too.
        e.config.lock().unwrap().server.demo_user = Some("d12vic".into());
        assert_eq!(send(&app, call("GET", "/api/whoami")).await.0, StatusCode::OK);
        assert_eq!(devices(&e, "d12vic"), (0, 0, 0));
    }

    #[tokio::test]
    async fn the_demo_account_never_wakes_a_battery_camera() {
        let (e, app) = site("d13", "d13demo");
        let h = e.add_test_camera("Den");
        h.running.write().unwrap().on_demand = true;
        let id = h.id;
        let awake = || h.state.read().unwrap().wake_until;
        let (s, _, c) = send(&app, Call { ip: [10, 13, 0, 1], ..call("POST", "/api/demo/signin") }).await;
        assert_eq!(s, StatusCode::OK);
        let tok = token(&c.unwrap());
        let (snap, info, wake) = (format!("/api/snapshot/{id}"), format!("/api/live/{id}/info"), format!("/api/cameras/{id}/wake"));
        let me = |m, p| Call { cookie: Some(tok.clone()), ..call(m, p) };
        // No picture yet, and not woken for one.
        assert_eq!(send(&app, me("GET", &snap)).await.0, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(send(&app, me("GET", &info)).await.0, StatusCode::OK);
        assert_eq!(send(&app, me("POST", &wake)).await.0, StatusCode::FORBIDDEN);
        assert_eq!(awake(), 0, "still asleep");
        // The last picture there is, still without waking it.
        h.state.write().unwrap().latest_frame = vec![0xff, 0xd8, 0xff, 0xd9];
        assert_eq!(send(&app, me("GET", &snap)).await.0, StatusCode::OK);
        assert_eq!(awake(), 0);
        // Nobody's picture request wakes it (a client asking every few minutes
        // ran a battery down); the Wake button does.
        let (s, h2, _) = send(&app, Call { basic: Some("d13vic".into()), ..call("GET", &snap) }).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(awake(), 0, "a picture request does not wake it");
        let _ = h2;
        assert_eq!(send(&app, Call { basic: Some("d13vic".into()), ..call("POST", &wake) }).await.0, StatusCode::OK);
        assert!(awake() > 0);
    }

    #[test]
    fn a_network_holds_at_most_its_share_of_demo_sessions() {
        let id = crate::auth::Identity { user: "d14demo".into(), admin: false };
        let from = |ip: [u8; 4]| crate::auth::new_demo_session(id.clone(), crate::auth::generation("d14demo"), crate::auth::SessionMeta::new(std::net::IpAddr::from(ip), String::new(), String::new())).unwrap();
        // A reviewer from elsewhere, idle since.
        let reviewer = from([192, 0, 2, 7]);
        crate::auth::session_used_at(&reviewer, 1);
        let first = from([10, 14, 0, 1]);
        let rest: Vec<String> = (2..40u8).map(|n| from([10, 14, 0, n])).collect();
        assert_eq!(crate::auth::live_sessions("d14demo"), 1 + crate::auth::MAX_DEMO_SESSIONS_PER_NET, "the /24 holds 20");
        assert!(crate::auth::session_expires(&reviewer).is_some(), "another network's session is never pushed out");
        assert!(crate::auth::session_expires(&first).is_none(), "the network's own least recently used went");
        assert!(crate::auth::session_expires(rest.last().unwrap()).is_some());
    }

    #[tokio::test]
    async fn demo_sign_ins_reach_the_audit_log_by_the_minute() {
        let (e, app) = site("d15", "d15demo");
        assert_eq!(send(&app, Call { ip: [10, 15, 0, 1], ..call("POST", "/api/demo/signin") }).await.0, StatusCode::OK);
        assert!(!e.db.audit_rows().iter().any(|r| r.1.contains("demo sign-in")), "not one line per sign-in");
        super::flush_demo_audit(&e);
        let rows = e.db.audit_rows();
        assert!(rows.iter().any(|r| r.0 == "d15demo" && r.1.contains("demo sign-in")), "{rows:?}");
    }

    #[test]
    fn waking_is_limited_per_account_and_camera() {
        assert!(super::wake_allowed("wk-ann", 3));
        assert!(!super::wake_allowed("wk-ann", 3), "again at once");
        assert!(super::wake_allowed("wk-ann", 4), "another camera");
        assert!(super::wake_allowed("wk-bob", 3), "another account");
    }

    #[test]
    fn what_the_demo_account_may_not_do() {
        use axum::http::Method;
        let no = |p: &str, m: &Method| super::demo_refused(p, m, None);
        let dl = |q: &str| super::demo_refused("/playback", &Method::GET, Some(q));
        assert!(dl("camera=Porch&from=1&to=2&download=1&caps=h264:1920x1080"), "a fitted download");
        assert!(dl("download=true&caps=hevc:3840x2160"));
        assert!(!dl("camera=Porch&from=1&to=2&download=1"), "an untouched download");
        assert!(!dl("camera=Porch&from=1&to=2&caps=h264:1920x1080"), "playback (converted answers are refused by the transcoder)");
        assert!(no("/cameras/2/wake", &Method::POST));
        for (p, m) in [("/me/snooze", Method::POST), ("/me/account", Method::GET), ("/me/password", Method::POST), ("/export", Method::GET), ("/export", Method::HEAD), ("/links/x/open", Method::POST), ("/ui/prefs", Method::PUT), ("/ui/orders/x", Method::PUT), ("/presence", Method::POST), ("/signals", Method::POST), ("/push/subscribe", Method::POST), ("/push/test", Method::POST), ("/alerts/ws", Method::GET)] {
            assert!(no(p, &m), "{p} {m}");
        }
        for (p, m) in [("/me/snooze", Method::GET), ("/ui/prefs", Method::GET), ("/cameras", Method::GET), ("/live/1/ws", Method::GET), ("/events", Method::GET), ("/clips/x-1", Method::GET), ("/push/unsubscribe", Method::POST), ("/presence", Method::GET), ("/signals", Method::GET), ("/links", Method::GET), ("/ui/diag", Method::POST)] {
            assert!(!no(p, &m), "{p} {m}");
        }
    }

    #[tokio::test]
    async fn snooze_for_every_role_and_token() {
        let (e, app) = site("s1", "s1demo");
        for who in ["s1ann", "s1vic", "s1otto", "s1lim"] {
            let (s, b, _) = send(&app, Call { basic: Some(who.into()), body: Some(r#"{"camera":"porch","minutes":30}"#), ..call("POST", "/api/me/snooze") }).await;
            assert_eq!(s, StatusCode::OK, "{who}: {b}");
            let b = json(&b);
            let now = chrono::Utc::now().timestamp_millis();
            assert_eq!(b["camera"], "Porch", "{who}: the camera's own name");
            assert!((b["until_ms"].as_i64().unwrap() - now - 30 * 60_000).abs() < 5_000, "{b}");
        }
        let vic = |m, p| Call { basic: Some("s1vic".into()), ..call(m, p) };
        // Only the caller's own.
        let l = json(&send(&app, vic("GET", "/api/me/snooze")).await.1);
        assert_eq!(l["snoozed"].as_array().unwrap().len(), 1, "{l}");
        assert_eq!(l["snoozed"][0]["camera"], "Porch");
        assert_eq!(e.db.snoozed_users("porch", 0).unwrap().len(), 4);
        // A camera it cannot see, or none, is not found; too long is refused.
        assert_eq!(send(&app, Call { basic: Some("s1lim".into()), body: Some(r#"{"camera":"Garage","minutes":5}"#), ..call("POST", "/api/me/snooze") }).await.0, StatusCode::NOT_FOUND);
        assert_eq!(send(&app, Call { body: Some(r#"{"camera":"Attic","minutes":5}"#), ..vic("POST", "/api/me/snooze") }).await.0, StatusCode::NOT_FOUND);
        assert_eq!(send(&app, Call { body: Some(r#"{"camera":"Porch","minutes":1441}"#), ..vic("POST", "/api/me/snooze") }).await.0, StatusCode::BAD_REQUEST);
        // 0 clears.
        let (s, b, _) = send(&app, Call { body: Some(r#"{"camera":"Porch","minutes":0}"#), ..vic("POST", "/api/me/snooze") }).await;
        assert_eq!((s, json(&b)["until_ms"].is_null()), (StatusCode::OK, true), "{b}");
        assert!(json(&send(&app, vic("GET", "/api/me/snooze")).await.1)["snoozed"].as_array().unwrap().is_empty());
        // A viewer's device token may snooze.
        let (tok, _) = crate::auth::add_token("s1vic", "app", false, crate::auth::generation("s1vic")).unwrap().unwrap();
        let (s, b, _) = send(&app, Call { bearer: Some(tok.clone()), body: Some(r#"{"camera":"Garage","minutes":60}"#), ..call("POST", "/api/me/snooze") }).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(send(&app, Call { bearer: Some(tok), ..call("GET", "/api/me/snooze") }).await.0, StatusCode::OK);
        assert_eq!(e.db.snooze_list("s1vic", 0).unwrap().len(), 1);
        // Deleting the account removes its snoozes.
        let (s, b, _) = send(&app, Call { basic: Some("s1ann".into()), ..call("DELETE", "/api/users/s1vic") }).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert!(e.db.snooze_list("s1vic", 0).unwrap().is_empty());
        for f in [config_file("s1"), config_file("s1") + ".last"] {
            let _ = std::fs::remove_file(f);
        }
    }
}
