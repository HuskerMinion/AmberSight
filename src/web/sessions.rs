use super::*;

/// GET /api/whoami: identity + role of the caller, so the dashboard can
/// gate its own UI the same way the middleware gates the API.
pub(super) async fn whoami(State(engine): State<Arc<Engine>>, req: Request) -> Response {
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
pub(super) async fn demo_signin(State(engine): State<Arc<Engine>>, req: Request) -> Response {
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

pub(super) async fn logout(State(engine): State<Arc<Engine>>, req: Request) -> Response {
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
pub(super) async fn audit_log(State(engine): State<Arc<Engine>>, req: Request) -> Response {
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
