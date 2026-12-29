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
async fn a_camera_that_refuses_the_ptz_sign_in_says_so_admins_get_the_details() {
    use axum::body::Body;
    use axum::http::{header, Request};
    use base64::Engine as _;
    use tower::ServiceExt;
    // A camera that answers HTTP 401 to everything: a wrong ONVIF password.
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    // (Signed questions only: the clock read carries no sign-in.)
    let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let n = asked.clone();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let mut s = s;
            let (_, body) = crate::test_ports::read_http_request(&mut s);
            if !String::from_utf8_lossy(&body).contains("GetSystemDateAndTime") {
                n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            let _ = std::io::Write::write_all(&mut s, b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    });
    // (Seven cameras before it: the caps cache is shared by camera number.)
    let mut text = String::new();
    for (name, admin) in [("ann", true), ("vic", false)] {
        text += &format!("\n[[server.users]]\nusername = \"{name}\"\npassword = \"{}\"\nadmin = {admin}\n", crate::auth::hash_password(&format!("pw-{name}-1")));
    }
    let e = crate::engine::Engine::for_test(toml::from_str(&text).unwrap());
    for i in 0..7 {
        e.add_test_camera(&format!("c{i}"));
    }
    let ptz = e.add_test_camera("ptz");
    *ptz.cfg.write().unwrap() = toml::from_str(&format!("name = \"ptz\"\nurl = \"rtsp://127.0.0.1:554/s\"\nonvif_port = {port}\nusername = \"u\"\npassword = \"wrong\"\n")).unwrap();
    let app = super::build_router(e.clone());
    let get = |path: &'static str, who: &'static str| {
        let req = Request::builder().uri(path).header(header::HOST, "localhost:8090")
            .header(header::AUTHORIZATION, format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{who}:pw-{who}-1"))))
            .body(Body::empty()).unwrap();
        let app = app.clone();
        async move {
            let r = app.oneshot(req).await.unwrap();
            let body = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
            serde_json::from_slice::<serde_json::Value>(&body).unwrap()
        }
    };
    // (The background checker may be asking the camera at the same time:
    // until its answer is in, the page hears "did not answer in time".)
    let t0 = std::time::Instant::now();
    let v = loop {
        let v = get("/api/cameras/7/ptz/caps", "ann").await;
        if v["refused"].as_bool() == Some(true) || t0.elapsed() > std::time::Duration::from_secs(15) {
            break v;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    };
    assert_eq!((v["ptz"].as_bool(), v["refused"].as_bool()), (Some(false), Some(true)), "{v}");
    assert!(v["error"].as_str().unwrap().contains("401"), "admins get the details: {v}");
    // A viewer is told it was refused, without the details.
    let v = get("/api/cameras/7/ptz/caps", "vic").await;
    assert_eq!(v["refused"].as_bool(), Some(true), "{v}");
    assert_eq!(v["error"].as_str(), Some("the camera's PTZ could not be read"), "{v}");
    // A refused camera waits its hours: a viewer asking for a fresh look gets
    // the answer kept, and the camera is not asked (each ask counts toward its
    // lockout). An admin, who can fix the password, may ask at once.
    let before = asked.load(std::sync::atomic::Ordering::SeqCst);
    let v = get("/api/cameras/7/ptz/caps?refresh=1", "vic").await;
    assert_eq!(v["refused"].as_bool(), Some(true), "{v}");
    assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), before, "a viewer's refresh does not ask the camera");
    let v = get("/api/cameras/7/ptz/caps?refresh=1", "ann").await;
    assert_eq!(v["refused"].as_bool(), Some(true), "{v}");
    assert!(asked.load(std::sync::atomic::Ordering::SeqCst) > before, "an admin's refresh asks again");
    // Reading the presets waits its hours too.
    let before = asked.load(std::sync::atomic::Ordering::SeqCst);
    let v = get("/api/cameras/7/ptz/presets", "vic").await;
    assert!(v["error"].as_str().is_some_and(|e| e.contains("refused")), "{v}");
    assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), before, "a presets read does not ask a refused camera");
}

#[tokio::test]
async fn a_presets_read_on_a_camera_without_ptz_does_not_make_it_refused() {
    use axum::body::Body;
    use axum::http::{header, Request};
    use base64::Engine as _;
    use tower::ServiceExt;
    // A web page with a password where the search found the camera's "ONVIF" port.
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let mut s = s;
            let _ = crate::test_ports::read_http_request(&mut s);
            let _ = std::io::Write::write_all(&mut s, b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"x\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    });
    let mut text = String::new();
    text += &format!("\n[[server.users]]\nusername = \"vic\"\npassword = \"{}\"\nadmin = false\n", crate::auth::hash_password("pw-vic-1"));
    let e = crate::engine::Engine::for_test(toml::from_str(&text).unwrap());
    // (Camera number 11: the caps cache is shared by camera number.)
    for i in 0..11 {
        e.add_test_camera(&format!("c{i}"));
    }
    let cam = e.add_test_camera("web");
    let cfg: crate::config::CameraConfig = toml::from_str("name = \"web\"\nurl = \"rtsp://u:p@127.0.0.1:554/s\"\nusername = \"u\"\npassword = \"p\"\n").unwrap();
    *cam.cfg.write().unwrap() = cfg.clone();
    crate::onvif_ptz::test_found(11, &cfg, port, false);
    let app = super::build_router(e.clone());
    let get = |path: &'static str| {
        let req = Request::builder().uri(path).header(header::HOST, "localhost:8090")
            .header(header::AUTHORIZATION, format!("Basic {}", base64::engine::general_purpose::STANDARD.encode("vic:pw-vic-1")))
            .body(Body::empty()).unwrap();
        let app = app.clone();
        async move {
            let r = app.oneshot(req).await.unwrap();
            let body = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
            serde_json::from_slice::<serde_json::Value>(&body).unwrap()
        }
    };
    let t0 = std::time::Instant::now();
    let v = loop {
        let v = get("/api/cameras/11/ptz/caps").await;
        if v["error"].is_null() || t0.elapsed() > std::time::Duration::from_secs(15) {
            break v;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    };
    assert_eq!((v["ptz"].as_bool(), v["refused"].as_bool()), (Some(false), Some(false)), "no PTZ, no note: {v}");
    let _ = get("/api/cameras/11/ptz/presets").await;
    let v = get("/api/cameras/11/ptz/caps").await;
    assert_eq!(v["refused"].as_bool(), Some(false), "a presets read does not bring the note back: {v}");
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

#[tokio::test]
async fn retry_runs_only_for_a_stopped_camera_and_once_a_minute() {
    use axum::body::Body;
    use axum::http::{header, Request, StatusCode};
    use base64::Engine as _;
    use tower::ServiceExt;
    let mut cfg: crate::config::Config = toml::from_str("").unwrap();
    for (name, admin, role) in [("rt-ann", true, ""), ("rt-ron", false, "operator")] {
        cfg.server.users.push(crate::config::UserConfig { username: name.into(), password: crate::auth::hash_password(&format!("pw-{name}-1")), admin, cameras: vec![], disabled: false, role: role.into(), perms: Default::default() });
    }
    let e = crate::engine::Engine::for_test(cfg);
    // (A closed local port: a new worker fails at once and asks no network.)
    let h = e.add_test_camera("Porch");
    h.cfg.write().unwrap().url = "rtsp://127.0.0.1:9/x".into();
    let app = super::build_router(e.clone());
    let send = |path: &str, who: &str| {
        let auth = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{who}:pw-{who}-1")));
        let mut req = Request::builder().method("POST").uri(path).header(header::HOST, "localhost:8090").header(header::CONTENT_TYPE, "application/json").header(header::AUTHORIZATION, auth).body(Body::from("{}")).unwrap();
        req.extensions_mut().insert(axum::extract::ConnectInfo(std::net::SocketAddr::from(([127, 0, 0, 1], 5000))));
        let app = app.clone();
        async move {
            let r = app.oneshot(req).await.unwrap();
            let s = r.status();
            let body = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
            (s, String::from_utf8_lossy(&body).into_owned())
        }
    };
    assert_eq!(send("/api/cameras/0/retry", "rt-ron").await.0, StatusCode::FORBIDDEN);
    assert_eq!(send("/api/cameras/9/retry", "rt-ann").await.0, StatusCode::NOT_FOUND);
    // Not stopped: left alone.
    let r = send("/api/cameras/0/retry", "rt-ann").await;
    assert!(r.0 == StatusCode::OK && r.1.contains(r#""retried":false"#), "{r:?}");
    // Stopped on a refused password: tries again with a new worker (fresh state), once a minute.
    h.active.store(true, std::sync::atomic::Ordering::Relaxed);
    h.state.write().unwrap().stopped = true;
    let r = send("/api/cameras/0/retry", "rt-ann").await;
    assert!(r.0 == StatusCode::OK && r.1.contains(r#""retried":true"#), "{r:?}");
    let now = e.camera(0).unwrap();
    assert!(!std::sync::Arc::ptr_eq(&now, &h) && !now.state.read().unwrap().stopped);
    now.state.write().unwrap().stopped = true;
    assert_eq!(send("/api/cameras/0/retry", "rt-ann").await.0, StatusCode::TOO_MANY_REQUESTS);
    now.active.store(false, std::sync::atomic::Ordering::Relaxed);
    // Only the worker that was checked is restarted: one put in meanwhile is left alone.
    assert!(!e.restart_camera_if(0, Some(&h)), "an old worker");
    assert!(std::sync::Arc::ptr_eq(&e.camera(0).unwrap(), &now));
    // Disabled, or not stopped (any more): left alone.
    assert!(!e.restart_camera_if(0, Some(&now)), "disabled");
    now.active.store(true, std::sync::atomic::Ordering::Relaxed);
    now.state.write().unwrap().stopped = false;
    assert!(!e.restart_camera_if(0, Some(&now)), "not stopped");
    now.state.write().unwrap().stopped = true;
    assert!(e.restart_camera_if(0, Some(&now)));
    assert!(!std::sync::Arc::ptr_eq(&e.camera(0).unwrap(), &now));
    e.camera(0).unwrap().active.store(false, std::sync::atomic::Ordering::Relaxed);
    // The flag is for admins only.
    assert!(super::cameras::HIDDEN_FROM_NON_ADMINS.contains(&"stopped"));
}
