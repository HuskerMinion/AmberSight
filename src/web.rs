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

// Small helpers every part uses (API error answers).
mod common;
use common::*;
// Request gate: client address and proxies, sign-in check, roles and rights, demo limits, origin checks.
mod guard;
pub(crate) use guard::*;
// Sign-in, pairing, demo sign-in, sign-out, whoami and the audit log.
mod sessions;
pub(crate) use sessions::*;
// Server status, stats, health, logs, restart, AI model, capture helpers and pushed streams.
mod system;
use system::*;
// Camera list, add, update, remove and their checks (incl. operator edits).
mod cameras;
use cameras::*;
// Per-camera actions: PTZ, ONVIF, time sync, reboot, power, tamper, spots, talk, shield, pause, switch.
mod camera_ops;
use camera_ops::*;
// Finding cameras on the network: discover, inspect, preview, saved logins.
mod discovery;
use discovery::*;
// Events, timeline, clips, export and recordings.
mod events;
use events::*;
// Playback, stills, previews, timelapse, sound, smart search, signals, snapshot and live.
mod playback;
pub(crate) use playback::*;
// Server settings: alerts, delivery, HTTPS, folders, profiles.
mod settings;
use settings::*;
// Storage plan, drives, missing recordings and folder privacy.
mod storage;
use storage::*;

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
        .route("/cameras/:id/retry", post(camera_retry))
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
        .route("/lang/remove", post(crate::lang::http::remove))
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

#[cfg(test)]
mod proxy_tests;

#[cfg(test)]
mod viewer_write_tests;

#[cfg(test)]
mod operator_tests;

#[cfg(test)]
mod demo_and_snooze_tests;
