use super::*;

#[derive(serde::Deserialize)]
pub(super) struct PlanQ {
    /// Work it out again now instead of using the last answer.
    #[serde(default)]
    force: bool,
}

/// `GET /api/storage/plan[?force=true]`: measured MB/day per camera and how many days fit
/// in each recording folder.
pub(super) async fn storage_plan(State(engine): State<Arc<Engine>>, Query(q): Query<PlanQ>) -> Json<serde_json::Value> {
    let e = engine.clone();
    Json(tokio::task::spawn_blocking(move || e.storage_plan(q.force)).await.unwrap_or_default())
}

/// `GET /api/drives`: drives and mounted filesystems with their space, for
/// picking where a new recording folder goes.
pub(super) async fn drives() -> Json<serde_json::Value> {
    Json(serde_json::json!({ "drives": tokio::task::spawn_blocking(crate::engine::list_drives).await.unwrap_or_default() }))
}

/// `GET /api/storage/missing` (admins): what the start-up check noticed
/// (recording folders not there, or whose recordings are mostly missing),
/// the last dry run of "remove missing recordings" and what is running.
pub(super) async fn missing_status(State(engine): State<Arc<Engine>>) -> Response {
    match tokio::task::spawn_blocking(move || crate::missing::status_json(&engine)).await {
        Ok(v) => Json(v).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "storage check error").into_response(),
    }
}

/// `POST /api/storage/missing/scan` (admins): start a dry run (read only);
/// its result appears in `GET /api/storage/missing`.
pub(super) async fn missing_scan(State(engine): State<Arc<Engine>>, axum::Extension(IsAdmin(admin)): axum::Extension<IsAdmin>) -> Response {
    if !admin {
        return (StatusCode::FORBIDDEN, Json(serde_json::json!({ "error": "admin access required" }))).into_response();
    }
    match crate::missing::start_scan(engine) {
        Ok(()) => (StatusCode::ACCEPTED, Json(serde_json::json!({ "ok": true }))).into_response(),
        Err(why) => (StatusCode::CONFLICT, Json(serde_json::json!({ "error": why }))).into_response(),
    }
}

#[derive(serde::Deserialize)]
pub(super) struct MissingApply {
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
pub(super) async fn missing_apply(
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
pub(super) struct PrivacyQ {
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
pub(super) async fn storage_privacy(State(engine): State<Arc<Engine>>, Query(q): Query<PrivacyQ>) -> Json<serde_json::Value> {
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
pub(super) fn folder_contents(p: &std::path::Path) -> (bool, bool) {
    match std::fs::read_dir(p) {
        Ok(mut r) => (true, r.next().is_none()),
        Err(_) => (p.exists(), true),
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
