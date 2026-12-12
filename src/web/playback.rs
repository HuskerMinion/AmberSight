use super::*;

#[derive(serde::Deserialize)]
pub(super) struct PlaybackQ {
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
pub(super) async fn sound_status(State(engine): State<Arc<Engine>>) -> Json<serde_json::Value> {
    Json(engine.sound_status())
}

/// `GET /api/cameras/:id/sound` (admin): the camera's live sound level and
/// background (dBFS), for tuning its sound trigger. Asking keeps the sound
/// measured for 10 s even while the trigger is off.
pub(super) async fn sound_meter(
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

pub(super) async fn smart_status(State(engine): State<Arc<Engine>>) -> Json<serde_json::Value> {
    Json(engine.smart_status())
}

#[derive(serde::Deserialize)]
pub(super) struct SmartQ {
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
pub(super) async fn smart_search(State(engine): State<Arc<Engine>>, axum::Extension(access): axum::Extension<Access>, Query(q): Query<SmartQ>) -> Response {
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

pub(super) async fn smart_pic(State(engine): State<Arc<Engine>>, axum::Extension(access): axum::Extension<Access>, AxPath(id): AxPath<i64>) -> Response {
    match tokio::task::spawn_blocking(move || engine.smart_pic(id, &|cam| access.can_name(cam))).await {
        Ok(Ok(Some(b))) => Response::builder().header(header::CONTENT_TYPE, "image/jpeg").header(header::CACHE_CONTROL, "private, max-age=3600").body(Body::from(b)).unwrap(),
        _ => (StatusCode::NOT_FOUND, "no picture").into_response(),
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
pub(super) struct PictureQ {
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
pub(super) async fn playback_picture(State(engine): State<Arc<Engine>>, Query(q): Query<PictureQ>) -> Response {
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

pub(super) async fn playback(State(engine): State<Arc<Engine>>, Query(q): Query<PlaybackQ>, caller: Option<axum::Extension<Caller>>, req: Request) -> Response {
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

pub(super) fn download_check_verdict(has_recording: bool, clip: Option<&crate::engine::playback::EventClipAt>, from: i64, to: i64) -> Result<(), String> {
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
pub(super) fn event_clip_export_problem(c: &crate::engine::playback::EventClipAt, from: i64, to: i64) -> Option<String> {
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
pub(super) struct SignalsQ {
    from: Option<i64>,
    to: Option<i64>,
}

/// `GET /api/signals?from=&to=` (ms): every signal with the spans it was on
/// in that window: `{signals: [{name, on, spans: [[from, to], ...], camera}]}`
/// (`camera`: the camera it belongs to, or null).
pub(super) async fn list_signals(State(engine): State<Arc<Engine>>, axum::Extension(access): axum::Extension<Access>, Query(q): Query<SignalsQ>) -> Response {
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
pub(super) struct SignalSet {
    name: String,
    /// Optional: the camera this signal belongs to (its lane shows under that camera).
    #[serde(default)]
    camera: Option<String>,
    /// true/false, or "on"/"off", "open"/"closed", 1/0.
    state: serde_json::Value,
}

/// `POST /api/signals {name, state}`: a signal (a door, an alarm) is now on
/// or off; the timeline shows it as a lane. Any signed-in account may.
pub(super) async fn set_signal(State(engine): State<Arc<Engine>>, axum::Extension(access): axum::Extension<Access>, Json(b): Json<SignalSet>) -> Response {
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
pub(super) async fn forget_signal(State(engine): State<Arc<Engine>>, AxPath(name): AxPath<String>) -> Response {
    match engine.db.forget_signal(&name) {
        Ok(true) => Json(serde_json::json!({ "deleted": true })).into_response(),
        Ok(false) => (StatusCode::NOT_FOUND, "no such signal").into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "signals error").into_response(),
    }
}

#[derive(serde::Deserialize)]
pub(super) struct PreviewQ {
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
pub(super) struct FilmstripQ {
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
pub(super) async fn filmstrip(State(engine): State<Arc<Engine>>, Query(q): Query<FilmstripQ>) -> Response {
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
pub(super) async fn preview(State(engine): State<Arc<Engine>>, Query(q): Query<PreviewQ>) -> Response {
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
pub(super) async fn timelapse_list(State(engine): State<Arc<Engine>>, axum::Extension(access): axum::Extension<Access>) -> Json<serde_json::Value> {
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
pub(super) struct TimelapseMake {
    camera: String,
    date: String,
}

/// `POST /api/timelapse {camera, date}` (admin): make that day's now, in the
/// background (today's covers the day so far).
pub(super) async fn timelapse_make(State(engine): State<Arc<Engine>>, Json(b): Json<TimelapseMake>) -> Response {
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
pub(super) async fn timelapse_file(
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

pub(super) async fn still(State(engine): State<Arc<Engine>>, Query(q): Query<PlaybackQ>) -> Response {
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
pub(super) fn wake_allowed(user: &str, id: usize) -> bool {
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

pub(super) async fn wake_camera(State(engine): State<Arc<Engine>>, caller: Option<axum::Extension<Caller>>, AxPath(id): AxPath<usize>) -> Response {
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

pub(super) async fn live(State(engine): State<Arc<Engine>>, caller: Option<axum::Extension<Caller>>, AxPath(id): AxPath<usize>) -> Response {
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
