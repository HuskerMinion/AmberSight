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
    for (m, p) in [("GET", "/api/lang"), ("POST", "/api/lang/default"), ("POST", "/api/lang/install"), ("POST", "/api/lang/upload"), ("POST", "/api/lang/remove")] {
        assert_eq!(send(&app, call(m, p)).await.0, StatusCode::UNAUTHORIZED, "{m} {p}");
    }
    // A viewer reads the list and changes nothing.
    let (s, b, _) = send(&app, as_user("GET", "/api/lang", "lgvic", None)).await;
    let v = json(&b);
    assert_eq!(s, StatusCode::OK, "{b}");
    assert!(v["installed"].is_array() && v["available"].is_array() && v["downloads"].is_object() && v["default"].is_null() && v["user"].is_null(), "{b}");
    for (p, body) in [("/api/lang/default", Some(r#"{"code":null}"#)), ("/api/lang/install", Some(r#"{"code":"de"}"#)), ("/api/lang/upload", Some("{}")), ("/api/lang/remove", Some(r#"{"code":"de"}"#))] {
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
    // The server default's pack is not removed (it would only come back); bad codes are refused.
    assert_eq!(send(&app, as_user("POST", "/api/lang/remove", "lgann", Some(r#"{"code":"de"}"#))).await.0, StatusCode::CONFLICT);
    for body in [r#"{"code":"../x"}"#, r#"{"code":"en"}"#, r#"{}"#] {
        assert_eq!(send(&app, as_user("POST", "/api/lang/remove", "lgann", Some(body))).await.0, StatusCode::BAD_REQUEST, "{body}");
    }
    let (s, _, _) = send(&app, as_user("POST", "/api/lang/default", "lgann", Some(r#"{"code":null}"#))).await;
    assert_eq!(s, StatusCode::OK);
    assert!(json(&send(&app, call("GET", "/api/lang/server-default")).await.1)["code"].is_null());
    // Not the default any more: removing a pack that isn't there is fine and removes nothing.
    let (s, b, _) = send(&app, as_user("POST", "/api/lang/remove", "lgann", Some(r#"{"code":"de"}"#))).await;
    assert_eq!((s, json(&b)["removed"].clone()), (StatusCode::OK, serde_json::json!(false)), "{b}");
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
