use super::viewer_may_write;

/// Every route of the API that no device token may use, at all. A route
/// in neither this list nor `TOKEN_ROUTES` fails the test below.
const TOKEN_REFUSED: &[&str] = &[
    "/lang",
    "/cameras/:id/siren-sound",
    "/lang/default",
    "/lang/install",
    "/lang/upload",
    "/lang/remove",
    "/cameras/:id",
    "/bookmarks/:id",
    "/camera-defaults",
    "/cameras/:id/enable",
    // Switching a camera off or on: a signed-in account, or MQTT.
    "/cameras/:id/switch",
    "/cameras/:id/timesync",
    "/timesync/all",
    "/cameras/:id/reboot",
    "/cameras/:id/retry",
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
    let src = include_str!("../web.rs");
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
    ("/cameras/:id/retry", "POST", "admin"),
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
    ("/lang/remove", "POST", "admin"),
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
