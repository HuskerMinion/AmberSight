use super::*;

pub(super) async fn export(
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
        // alone) keep their old behavior of exporting everything.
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
pub(super) struct DownloadQ {
    #[serde(default)]
    pub(super) download: String,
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
pub(super) fn burn_text_cfg(engine: &Engine, camera: &str, on: &str) -> Option<crate::config::CameraConfig> {
    flag_on(on).then(|| engine.picture_cfg(camera)).flatten()
}

/// `caps` of a request (None: not given or a download); Err: malformed.
pub(super) fn caps_of(caps: &Option<String>, download: bool) -> Result<Option<crate::transcode::Caps>, Response> {
    match caps.as_deref().filter(|_| !download).map(crate::transcode::Caps::parse) {
        None => Ok(None),
        Some(Ok(c)) => Ok(Some(c)),
        Some(Err(e)) => Err((StatusCode::BAD_REQUEST, e).into_response()),
    }
}

/// `GET /api/whoami` `features`: abilities apps can test for (the version
/// string is for the updater).
pub(super) const FEATURES: &[&str] = &["caps", "operator", "event_copy", "fit_recordings", "alert_search", "fit_download", "battery", "snooze", "demo", "snapshot_no_wake", "events_latest", "apple_plain_mp4", "alerts_ws", "camera_reboot", "siren_sound", "events_keyset", "alert_visits", "alert_night", "alert_sound", "alert_popup", "event_delete", "caps_area", "camera_switch", "alert_service_rules"];

/// How a request with caps asks for the bytes: HEAD or `Range: bytes=0-0`
/// (headers only), a range from further in, or from the start.
pub(super) fn ask_of(req: &Request) -> crate::transcode::http::Ask {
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
pub(super) struct EventQuery {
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
    pub(super) all: bool,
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

pub(super) async fn events(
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
pub(super) struct MarksQuery {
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
pub(super) async fn timeline_events(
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
pub(super) async fn event_one(State(engine): State<Arc<Engine>>, axum::Extension(access): axum::Extension<Access>, AxPath(id): AxPath<String>) -> Response {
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
pub(super) async fn delete_event(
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
pub(super) fn delete_event_now(engine: &Engine, access: &Access, id: &str, user: &str, ip: &str) -> anyhow::Result<crate::engine::event_delete::Deleted> {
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

pub(super) async fn event_thumb(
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

pub(super) async fn seek_at(
    State(engine): State<Arc<Engine>>,
    Query(q): Query<SeekQ>,
) -> Json<serde_json::Value> {
    let name = q.camera.unwrap_or_default();
    let at = q.at.unwrap_or(0);
    Json(engine.seek(&name, at))
}

#[derive(serde::Deserialize)]
pub(super) struct SeekQ {
    #[serde(default)]
    pub camera: Option<String>,
    #[serde(default)]
    pub at: Option<i64>,
}

#[derive(serde::Deserialize)]
pub(super) struct ProtectReq {
    #[serde(default = "yes")]
    pub protect: bool,
}
pub(super) fn yes() -> bool { true }

pub(super) async fn protect_event(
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
pub(super) struct ReviewReq {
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
pub(super) async fn review_event(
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

pub(super) async fn list_clips(State(engine): State<Arc<Engine>>, axum::Extension(access): axum::Extension<Access>) -> Json<serde_json::Value> {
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
pub(super) async fn hvc1_saved_clip(path: &std::path::Path) {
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
pub(super) fn min_free_pct(engine: &Engine) -> u64 {
    engine.config.lock().unwrap().storage.min_free_pct()
}

/// A player of Apple's (iPhone and iPad apps, Safari, QuickTime): they all
/// play through AVFoundation, which asks for media as `AppleCoreMedia`, or
/// WebKit on its own (every browser on iPhone, and Safari).
pub(super) fn apple_player(h: &axum::http::HeaderMap) -> bool {
    let ua = h.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or("");
    ua.contains("AppleCoreMedia") || (ua.contains("AppleWebKit") && !["Chrome/", "Chromium/", "Edg/", "Android", "OPR/"].iter().any(|x| ua.contains(x)))
}

/// A saved clip file served as it is (ServeFile: byte ranges, If-Range,
/// HEAD), HEVC labeled hvc1 (see [`hvc1_saved_clip`]); with `fix` (Apple's
/// players, and every download) with FLAC sound marked one block size, in
/// the bytes sent only (see
/// [`crate::ingest::mp4read::flac_file_fixed_block`]). None: no such file.
pub(super) async fn serve_saved_clip(path: &std::path::Path, req: Request, fix: bool) -> Option<Response> {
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

pub(super) async fn clip_file(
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
pub(super) async fn serve_clip(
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
pub(super) struct RecordingsQ {
    camera: Option<String>,
    from: Option<i64>,
    to: Option<i64>,
}

pub(super) async fn recordings(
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
pub(super) struct DaysQ {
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
pub(super) async fn recording_days(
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
