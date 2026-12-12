use super::*;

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
    // Each service's own objects and hours: those added or changed are tidied
    // and checked (like the body, rules written by hand never block saving
    // the others).
    out.settle_service_rules(cur)?;
    Ok(out)
}

pub(super) async fn get_settings(State(engine): State<Arc<Engine>>) -> Json<serde_json::Value> {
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
pub(super) struct SettingsUpdate {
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
pub(super) fn command_changes(cur: Option<&str>, patch: &Option<serde_json::Value>, key: &str) -> bool {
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
pub(super) fn alert_destinations_changed(cur: &AlertConfig, patch: &Option<serde_json::Value>) -> Vec<&'static str> {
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
    // A service's own objects and hours: they can quiet a service.
    if cur.service_rules != new.service_rules {
        out.push("service_rules");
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
pub(super) fn settings_need_proof(cfg: &crate::config::Config, update: &SettingsUpdate) -> bool {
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

pub(super) async fn update_settings(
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
pub(super) struct SettingsEffects {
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
pub(super) fn merge_settings(cfg: &mut crate::config::Config, update: &SettingsUpdate, in_use: &[(String, std::path::PathBuf, i64)]) -> Result<SettingsEffects, String> {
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
pub(super) fn mqtt_ca_check(cur: &AlertConfig, new: &AlertConfig) -> Result<(), String> {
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
pub(super) async fn list_profiles(State(engine): State<Arc<Engine>>) -> Json<serde_json::Value> {
    Json(engine.profiles_json())
}

#[derive(serde::Deserialize)]
pub(super) struct ProfileReq {
    /// Profile to switch to; null (or absent) returns to the schedule.
    #[serde(default)]
    name: Option<String>,
    /// Hold the manual choice this many minutes; null/absent = until changed.
    #[serde(default)]
    minutes: Option<f64>,
}

/// `POST /api/profile {"name": "Away", "minutes": 60}` (admin).
pub(super) async fn set_profile(State(engine): State<Arc<Engine>>, axum::Extension(caller): axum::Extension<Caller>, token: Option<axum::Extension<TokenUsed>>, Json(req): Json<ProfileReq>) -> Response {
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
    fn service_rules_are_checked_tidied_and_kept() {
        let cur = AlertConfig::default();
        // Saved, tidied, and read back as sent.
        let out = merge_alerts(&cur, serde_json::json!({ "service_rules": { "push": { "objects": ["Person", " person", "vehicle"] }, "email": { "objects": [], "hours": "22:00-06:00" }, "ntfy": { "objects": [] } } })).unwrap();
        assert_eq!(out.service_rules.len(), 2, "a rule that limits nothing is dropped");
        assert_eq!(out.service_rules["push"].objects, ["person", "vehicle"]);
        assert_eq!(out.service_rules["email"].hours.as_deref(), Some("22:00-06:00"));
        let back = serde_json::to_value(mask_alert_secrets(&out)).unwrap();
        assert_eq!(back["service_rules"], serde_json::json!({ "email": { "hours": "22:00-06:00" }, "push": { "objects": ["person", "vehicle"] } }));
        let again = merge_alerts(&out, serde_json::json!({ "service_rules": back["service_rules"].clone() })).unwrap();
        assert_eq!(again.service_rules, out.service_rules);
        let text = toml::to_string(&again).unwrap();
        assert_eq!(toml::from_str::<AlertConfig>(&text).unwrap().service_rules, out.service_rules);
        // Other alert settings leave them alone; an empty object clears them.
        assert_eq!(merge_alerts(&out, serde_json::json!({ "min_interval": 30 })).unwrap().service_rules, out.service_rules);
        assert!(merge_alerts(&out, serde_json::json!({ "service_rules": {} })).unwrap().service_rules.is_empty());
        // An unknown service and hours that do not read are refused.
        let e = merge_alerts(&cur, serde_json::json!({ "service_rules": { "sms": { "objects": ["person"] } } })).unwrap_err();
        assert!(e.contains("unknown service 'sms'"), "{e}");
        let e = merge_alerts(&cur, serde_json::json!({ "service_rules": { "push": { "hours": "22:00" } } })).unwrap_err();
        assert!(e.contains("hours for push"), "{e}");
        assert!(merge_alerts(&cur, serde_json::json!({ "service_rules": { "push": { "hours": "24:00-06:00" } } })).is_err());
        assert!(merge_alerts(&cur, serde_json::json!({ "service_rules": { "push": { "objects": "person" } } })).is_err(), "objects is a list");
        // Rules written by hand that do not check never block saving other settings.
        let mut hand = AlertConfig::default();
        hand.service_rules.insert("sms".into(), crate::config::ServiceRule { objects: vec!["person".into()], hours: None });
        assert!(merge_alerts(&hand, serde_json::json!({ "min_interval": 30 })).is_ok());
        // ...nor saving the rules from the page, which sends every stored rule back with its change.
        hand.service_rules.insert("Push".into(), crate::config::ServiceRule { objects: vec!["Person".into()], hours: None });
        hand.service_rules.insert("ntfy".into(), crate::config::ServiceRule { objects: vec![], hours: Some("late".into()) });
        let mut page = serde_json::to_value(&hand.service_rules).unwrap();
        page["push"] = serde_json::json!({ "objects": ["person"] });
        let out = merge_alerts(&hand, serde_json::json!({ "service_rules": page })).unwrap();
        assert_eq!(out.service_rules["push"].objects, ["person"]);
        for k in ["sms", "Push", "ntfy"] {
            assert_eq!(out.service_rules[k], hand.service_rules[k], "{k} kept as written");
        }
        // Changing one of those is checked.
        let mut page = serde_json::to_value(&hand.service_rules).unwrap();
        page["ntfy"] = serde_json::json!({ "hours": "later" });
        assert!(merge_alerts(&hand, serde_json::json!({ "service_rules": page })).unwrap_err().contains("hours for ntfy"));
    }

    #[test]
    fn changing_service_rules_takes_the_proof() {
        let c: crate::config::Config = toml::from_str("[alerts]\nwebhook_url = \"http://hook.example/x\"\n[alerts.service_rules.webhook]\nobjects = [\"person\"]\n").unwrap();
        let upd = |v: serde_json::Value| serde_json::from_value::<SettingsUpdate>(v).unwrap();
        for v in [serde_json::json!({ "service_rules": { "webhook": { "objects": ["car"] } } }), serde_json::json!({ "service_rules": {} }), serde_json::json!({ "service_rules": { "webhook": { "objects": ["person"] }, "push": { "hours": "08:00-17:00" } } })] {
            let u = upd(serde_json::json!({ "alerts": v.clone() }));
            assert!(delivery_changes(&c, &u).contains(&"service_rules"), "{v}");
        }
        // The same rules sent back (as the page shows them): no change.
        let u = upd(serde_json::json!({ "alerts": { "service_rules": { "webhook": { "objects": ["Person"] } } } }));
        assert!(delivery_changes(&c, &u).is_empty() && !settings_need_proof(&c, &u));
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
