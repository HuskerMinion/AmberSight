use super::*;

/// Behind a trusted reverse proxy ([server] trusted_proxies), every request
/// arrives from the proxy: put the visitor's own address (the last entry of
/// X-Forwarded-For, the one the proxy added) in its place, so everything that
/// reads the caller's address sees the visitor.
pub(super) async fn real_client(State(engine): State<Arc<Engine>>, mut req: Request, next: Next) -> Response {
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
pub(super) fn forwarded_client(peer: std::net::IpAddr, trusted: &[String], headers: &axum::http::HeaderMap) -> Option<std::net::IpAddr> {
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
pub(super) fn forwarded_https(headers: &axum::http::HeaderMap) -> bool {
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
pub(super) fn ip_in(ip: std::net::IpAddr, spec: &str) -> bool {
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

pub(super) fn accounts(engine: &Engine) -> Vec<(String, String, bool)> {
    crate::auth::accounts(&engine.config.lock().unwrap())
}

pub(crate) fn client_ip(req: &Request) -> std::net::IpAddr {
    req.extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|c| c.0.ip())
        .unwrap_or(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED))
}

/// A caller the server knows.
pub(super) struct Authed {
    pub(super) id: crate::auth::Identity,
    /// Came with a device token: it cannot do everything (see `token_may_not`).
    pub(super) by_token: bool,
    /// The account's generation, when it was read along with the check.
    generation: Option<u64>,
    /// It came with a password in HTTP Basic (not a session, not a token).
    pub(super) basic: bool,
}

/// Why a request names nobody.
#[derive(PartialEq)]
pub(super) enum NotAuthed {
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
pub(super) async fn identify(accounts: &[(String, String, bool)], h: &axum::http::HeaderMap, ip: std::net::IpAddr) -> Result<Authed, NotAuthed> {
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
pub(super) fn not_checked(why: crate::auth::NotChecked) -> Response {
    match why {
        crate::auth::NotChecked::Busy => (StatusCode::SERVICE_UNAVAILABLE, crate::auth::PASSWORD_BUSY).into_response(),
        crate::auth::NotChecked::Locked => (StatusCode::TOO_MANY_REQUESTS, "too many failed sign-ins; try again in a few minutes").into_response(),
    }
}

/// A request's `Authorization` header holds a live device token: no lockout
/// for it (it is no guess; 256 random bits cannot be guessed either way).
pub(super) fn has_valid_token(accounts: &[(String, String, bool)], req: &Request) -> bool {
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
pub(super) const TOKEN_ROUTES: &[(&str, &str, bool)] = &[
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
pub(super) fn token_may(path: &str, method: &axum::http::Method, control: bool) -> bool {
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
pub(super) fn source_of(token: &Option<axum::Extension<TokenUsed>>) -> String {
    match token {
        Some(t) => format!("device token \"{}\"", t.0 .0),
        None => "web page or API".to_string(),
    }
}

/// The longest a device token may hold a profile or pause notifications: never until changed by hand.
pub(super) const TOKEN_HOLD_MINUTES: u32 = 24 * 60;
/// The longest manual clip.
const MAX_RECORD_SECONDS: i64 = 3600;
/// What a device token does in a row within this long is told in one message at
/// its end: all of it, also after the owner has undone the first.
pub(super) const TOKEN_NOTE_WINDOW: std::time::Duration = std::time::Duration::from_secs(60);

pub(super) fn record_seconds(asked: i64) -> i64 {
    asked.clamp(5, MAX_RECORD_SECONDS)
}

/// Minutes of a pause asked for with a token: never until resumed.
pub(super) fn token_pause(asked: Option<u32>) -> Option<u32> {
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
pub(super) fn event_camera_slug(id: &str) -> Option<&str> {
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

/// Headers on every answer: no type sniffing, no framing by other sites, no
/// page addresses leaking to other sites.
pub(super) async fn security_headers(mut r: Response) -> Response {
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
pub(super) fn viewer_may_write(path: &str, method: &axum::http::Method) -> bool {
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
pub(super) fn operator_route(path: &str, method: &axum::http::Method) -> Option<Perm> {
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
pub(super) fn gate(path: &str, method: &axum::http::Method, role: &Role, limited: bool) -> Result<(), &'static str> {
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
pub(super) fn admin_only_path(path: &str) -> bool {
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
pub(super) const DEMO_SIGN_IN_ONLY: &str = "this is the demo account: it is signed in to with demo sign-in only";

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
pub(super) fn demo_refused(path: &str, method: &axum::http::Method, query: Option<&str>) -> bool {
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
pub(super) fn demo_now(engine: &Arc<Engine>) -> Option<String> {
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
pub(super) fn spawn_demo_audit(engine: Arc<Engine>) {
    let _ = std::thread::Builder::new().name("demo-audit".into()).spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_secs(60));
        flush_demo_audit(&engine);
    });
}

pub(super) async fn auth_mw(State(engine): State<Arc<Engine>>, mut req: Request, next: Next) -> Response {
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
