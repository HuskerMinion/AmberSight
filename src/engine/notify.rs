//! Push notifications with the event picture: ntfy (including self-hosted
//! servers) and Pushover. Sent with the system curl, like the other alerts.

use std::path::Path;
use tracing::warn;

/// How urgent an alert is; each service maps it onto its own levels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priority {
    Low,
    Normal,
    High,
    Urgent,
}

impl Priority {
    pub fn parse(s: Option<&str>) -> Priority {
        match s.map(|x| x.trim().to_ascii_lowercase()).as_deref() {
            Some("low") => Priority::Low,
            Some("high") => Priority::High,
            Some("urgent") => Priority::Urgent,
            _ => Priority::Normal,
        }
    }
    /// ntfy priorities run 1 (min) to 5 (max).
    pub fn ntfy(self) -> u8 {
        match self {
            Priority::Low => 2,
            Priority::Normal => 3,
            Priority::High => 4,
            Priority::Urgent => 5,
        }
    }
    /// Pushover: -1 quiet, 0 normal, 1 high (bypasses quiet hours), 2 emergency
    /// (repeats until acknowledged).
    pub fn pushover(self) -> i8 {
        match self {
            Priority::Low => -1,
            Priority::Normal => 0,
            Priority::High => 1,
            Priority::Urgent => 2,
        }
    }
}

/// What a notification says and links to.
pub struct Note<'a> {
    pub title: &'a str,
    pub body: &'a str,
    pub tags: &'a [String],
    pub priority: Priority,
    /// Opened when the notification is tapped.
    pub click: Option<&'a str>,
    pub image: Option<&'a Path>,
}

fn enc(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

/// ntfy query parameters for a message (works for both text and attachments,
/// and keeps non-ASCII text out of HTTP headers).
pub fn ntfy_url(topic_url: &str, n: &Note, filename: Option<&str>) -> String {
    let mut q = vec![format!("title={}", enc(n.title)), format!("priority={}", n.priority.ntfy())];
    if !n.tags.is_empty() {
        q.push(format!("tags={}", enc(&n.tags.join(","))));
    }
    if let Some(c) = n.click {
        q.push(format!("click={}", enc(c)));
    }
    if let Some(f) = filename {
        q.push(format!("filename={}", enc(f)));
        q.push(format!("message={}", enc(n.body)));
    }
    let sep = if topic_url.contains('?') { '&' } else { '?' };
    format!("{}{}{}", topic_url.trim_end_matches('/'), sep, q.join("&"))
}

/// Run curl; returns the HTTP status (0 when curl itself failed).
fn curl(args: &[String]) -> u16 {
    // Tokens and addresses go to curl on stdin, not on its command line.
    let mut all: Vec<String> = ["-s", "-o", if cfg!(windows) { "NUL" } else { "/dev/null" }, "-w", "%{http_code}", "-m", "20"].iter().map(|s| s.to_string()).collect();
    all.extend_from_slice(args);
    let out = crate::child::curl(&all);
    match out {
        Ok(o) => String::from_utf8_lossy(&o.stdout).trim().parse().unwrap_or(0),
        Err(_) => 0,
    }
}

/// The curl arguments for an ntfy message: with the picture attached (a PUT
/// of the JPEG, the text in the query) when `picture` and there is one, else
/// the text alone.
pub fn ntfy_args(topic_url: &str, token: Option<&str>, n: &Note, picture: bool) -> Vec<String> {
    let mut a: Vec<String> = token.filter(|t| !t.is_empty()).map(|t| vec!["-H".into(), format!("Authorization: Bearer {t}")]).unwrap_or_default();
    match n.image.filter(|_| picture) {
        Some(img) => {
            a.extend(["-X".into(), "PUT".into(), "-H".into(), "Content-Type: image/jpeg".into(), "--data-binary".into(), format!("@{}", img.display())]);
            a.push(ntfy_url(topic_url, n, Some("snapshot.jpg")));
        }
        None => {
            a.extend(["-X".into(), "POST".into(), "-H".into(), "Content-Type: text/plain; charset=utf-8".into(), "--data-binary".into(), n.body.to_string()]);
            a.push(ntfy_url(topic_url, n, None));
        }
    }
    a
}

/// Send to an ntfy topic, with the picture attached when there is one. A server
/// that does not take attachments gets the message as plain text instead.
pub fn send_ntfy(topic_url: &str, token: Option<&str>, n: &Note) -> bool {
    if n.image.is_some() {
        let st = curl(&ntfy_args(topic_url, token, n, true));
        if (200..300).contains(&st) {
            return true;
        }
        // (ntfy answers 400, code 40014, when its attachment cache is not set up.)
        warn!("ntfy: picture not accepted (HTTP {st}); sending text only");
    }
    let st = curl(&ntfy_args(topic_url, token, n, false));
    if !(200..300).contains(&st) {
        warn!("ntfy: sending failed (HTTP {st})");
        return false;
    }
    true
}

pub struct Pushover<'a> {
    pub token: &'a str,
    pub user: &'a str,
    pub device: Option<&'a str>,
    pub sound: Option<&'a str>,
    pub api_url: &'a str,
}

/// Form fields for a Pushover message (text fields use --form-string so a
/// leading '@' or '<' is never read as a file).
pub fn pushover_args(p: &Pushover, n: &Note) -> Vec<String> {
    let mut a: Vec<String> = Vec::new();
    let mut s = |k: &str, v: &str| {
        a.push("--form-string".into());
        a.push(format!("{k}={v}"));
    };
    s("token", p.token);
    s("user", p.user);
    s("title", n.title);
    s("message", n.body);
    s("priority", &n.priority.pushover().to_string());
    if n.priority == Priority::Urgent {
        // Emergency priority repeats every minute for up to an hour until acknowledged.
        s("retry", "60");
        s("expire", "3600");
    }
    if let Some(d) = p.device.filter(|d| !d.is_empty()) {
        s("device", d);
    }
    if let Some(snd) = p.sound.filter(|d| !d.is_empty()) {
        s("sound", snd);
    }
    if let Some(c) = n.click {
        s("url", c);
        s("url_title", "Open in AmberSight");
    }
    if let Some(img) = n.image {
        // Pushover takes pictures up to 2.5 MB.
        if std::fs::metadata(img).map(|m| m.len() <= 2_500_000).unwrap_or(false) {
            a.push("-F".into());
            a.push(format!("attachment=@{};type=image/jpeg", img.display()));
        }
    }
    a.push(p.api_url.to_string());
    a
}

pub fn send_pushover(p: &Pushover, n: &Note) -> bool {
    let st = curl(&pushover_args(p, n));
    if !(200..300).contains(&st) {
        warn!("pushover: sending failed (HTTP {st})");
        return false;
    }
    true
}

/// The longest webhook body (characters).
pub const MAX_WEBHOOK_BODY: usize = 4000;

/// What a webhook body's placeholders are filled with.
pub struct WebhookVals<'a> {
    pub id: &'a str,
    pub camera: &'a str,
    /// What was detected ("person"), as the alert's title says it.
    pub event: &'a str,
    /// The event's start in the server's local time, "YYYY-MM-DD HH:MM:SS".
    pub time: &'a str,
    /// The score as the event JSON writes it.
    pub score: &'a str,
    pub clip: &'a str,
    pub thumb: &'a str,
}

/// Text made safe inside a JSON string: quotes, backslashes and control
/// characters escaped; everything else (non-ASCII too) kept as UTF-8.
pub fn json_escape(s: &str) -> String {
    let q = serde_json::to_string(s).unwrap_or_default();
    q.get(1..q.len().saturating_sub(1)).unwrap_or_default().to_string()
}

/// A webhook body with its placeholders filled in, each value escaped for a
/// JSON string. Other {words} and braces are left as they are.
pub fn render_webhook(template: &str, v: &WebhookVals) -> String {
    let mut out = String::with_capacity(template.len() + 64);
    let mut rest = template;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let name_len = after.bytes().take_while(|b| b.is_ascii_lowercase()).count();
        let value = match (&after[..name_len], after.as_bytes().get(name_len)) {
            ("id", Some(b'}')) => Some(v.id),
            ("camera", Some(b'}')) => Some(v.camera),
            ("event", Some(b'}')) => Some(v.event),
            ("time", Some(b'}')) => Some(v.time),
            ("score", Some(b'}')) => Some(v.score),
            ("clip", Some(b'}')) => Some(v.clip),
            ("thumb", Some(b'}')) => Some(v.thumb),
            _ => None,
        };
        match value {
            Some(x) => {
                out.push_str(&json_escape(x));
                rest = &after[name_len + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Whether a webhook body can be used: filled in with sample values, it must be
/// JSON. The error says what is wrong in plain words, to follow "Webhook body ".
pub fn check_webhook_body(template: &str) -> Result<(), String> {
    if template.chars().count() > MAX_WEBHOOK_BODY {
        return Err(format!("is too long (at most {MAX_WEBHOOK_BODY} characters)"));
    }
    // A typical event, and one with every text empty and no score (a zone
    // alert without a clip, say): both must give JSON.
    let samples = [
        WebhookVals {
            id: "1764000000-front-door",
            camera: "Front \"Door\"",
            event: "person",
            time: "2026-01-02 03:04:05",
            score: "0.87",
            clip: "/api/clips/1764000000-front-door",
            thumb: "1764000000-front-door",
        },
        WebhookVals { id: "", camera: "", event: "", time: "", score: "null", clip: "", thumb: "" },
    ];
    for sample in &samples {
        if let Err(e) = serde_json::from_str::<serde_json::Value>(&render_webhook(template, sample)) {
            return Err(format!(
                "is not valid JSON once the placeholders are filled in ({e}). Put text placeholders inside quotes, like \"{{camera}}\", and check the braces and commas"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note<'a>(img: Option<&'a Path>) -> Note<'a> {
        static TAGS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
        Note {
            title: "Person at Front Door",
            body: "Sun 3:24 AM · person 87% & more",
            tags: TAGS.get_or_init(|| vec!["person".into(), "camera".into()]),
            priority: Priority::High,
            click: Some("https://nvr.lan:8090/?alert=1&at=5"),
            image: img,
        }
    }

    #[test]
    fn ntfy_url_encodes_everything_in_the_query() {
        let u = ntfy_url("https://ntfy.home/cams", &note(None), None);
        assert!(u.starts_with("https://ntfy.home/cams?title=Person+at+Front+Door&priority=4"));
        assert!(u.contains("tags=person%2Ccamera"));
        assert!(u.contains("click=https%3A%2F%2Fnvr.lan%3A8090%2F%3Falert%3D1%26at%3D5"));
        assert!(!u.contains("message="), "text body goes in the request body");
        let a = ntfy_url("https://ntfy.home/cams?auth=x", &note(None), Some("snapshot.jpg"));
        assert!(a.contains("?auth=x&title="));
        assert!(a.contains("filename=snapshot.jpg") && a.contains("message=Sun+3%3A24+AM+%C2%B7+person+87%25+%26+more"));
    }

    #[test]
    fn priorities_map_per_service() {
        assert_eq!(Priority::parse(Some("URGENT")), Priority::Urgent);
        assert_eq!(Priority::parse(None), Priority::Normal);
        assert_eq!((Priority::Low.ntfy(), Priority::Urgent.ntfy()), (2, 5));
        assert_eq!((Priority::Low.pushover(), Priority::Urgent.pushover()), (-1, 2));
    }

    #[test]
    fn pushover_form_is_safe_and_complete() {
        let dir = std::env::temp_dir().join(format!("amber-po-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let img = dir.join("t.jpg");
        std::fs::write(&img, [0xffu8, 0xd8, 0xff]).unwrap();
        let p = Pushover { token: "@tok", user: "u1", device: Some("pixel"), sound: None, api_url: "https://api.pushover.net/1/messages.json" };
        let mut n = note(Some(&img));
        n.priority = Priority::Urgent;
        let a = pushover_args(&p, &n);
        let joined = a.join("\n");
        assert!(joined.contains("--form-string\ntoken=@tok"), "a leading @ stays text");
        assert!(joined.contains("priority=2") && joined.contains("retry=60") && joined.contains("expire=3600"));
        assert!(joined.contains("device=pixel") && joined.contains("url_title=Open in AmberSight"));
        assert!(joined.contains(&format!("-F\nattachment=@{};type=image/jpeg", img.display())));
        assert_eq!(a.last().unwrap(), "https://api.pushover.net/1/messages.json");
        // Without the picture (alert_picture off): no file goes with it.
        n.image = None;
        let a = pushover_args(&p, &n);
        assert!(!a.iter().any(|x| x == "-F" || x.contains("attachment")), "{a:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ntfy_sends_the_picture_only_when_allowed() {
        let img = Path::new("/data/thumbs/e1.jpg");
        let n = note(Some(img));
        let with = ntfy_args("https://ntfy.home/cams", Some("tk"), &n, true);
        assert!(with.windows(2).any(|w| w[0] == "-X" && w[1] == "PUT"));
        assert!(with.contains(&format!("@{}", img.display())));
        assert!(with.last().unwrap().contains("filename=snapshot.jpg"));
        assert!(with.contains(&"Authorization: Bearer tk".to_string()));
        // Off: the text alone, nothing read from a file.
        for a in [ntfy_args("https://ntfy.home/cams", Some("tk"), &n, false), ntfy_args("https://ntfy.home/cams", None, &note(None), true)] {
            assert!(a.windows(2).any(|w| w[0] == "-X" && w[1] == "POST"), "{a:?}");
            assert!(!a.iter().any(|x| x.starts_with('@') || x.contains("image/jpeg") || x.contains("filename=")), "{a:?}");
            assert!(a.contains(&n.body.to_string()));
        }
    }

    #[test]
    fn ntfy_falls_back_to_text_when_the_server_takes_no_attachments() {
        if !stub::have_curl() {
            return;
        }
        // ntfy without attachment-cache-dir: 400, code 40014.
        let (base, seen) = stub::serve(|r| if r.method == "PUT" { (400, r#"{"code":40014,"http":400,"error":"invalid request: attachments not allowed"}"#) } else { (200, "{}") });
        let dir = std::env::temp_dir().join(format!("amber-ntfy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let img = dir.join("t.jpg");
        std::fs::write(&img, [0xffu8, 0xd8, 0xff, 0xd9]).unwrap();
        assert!(send_ntfy(&format!("{base}/cams"), None, &note(Some(&img))), "the text still arrives");
        let got = seen.lock().unwrap();
        assert_eq!(got.iter().map(|r| r.method.as_str()).collect::<Vec<_>>(), ["PUT", "POST"]);
        assert_eq!(got[0].body, [0xffu8, 0xd8, 0xff, 0xd9]);
        assert_eq!(String::from_utf8_lossy(&got[1].body), note(None).body);
        assert!(got[1].path.starts_with("/cams?title=Person+at+Front+Door"));
        drop(got);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn vals<'a>(camera: &'a str) -> WebhookVals<'a> {
        WebhookVals { id: "e1", camera, event: "person", time: "2026-01-02 03:04:05", score: "0.87", clip: "/api/clips/e1", thumb: "e1" }
    }

    #[test]
    fn webhook_values_are_escaped_as_json_text() {
        let wecom = r#"{"msgtype":"markdown","markdown":{"content":"**{camera}**: {event} at {time}"}}"#;
        let nasty = "Front \"Door\" \\ back\nslash\t\u{1}🙂 Küche";
        let out = render_webhook(wecom, &vals(nasty));
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["markdown"]["content"], format!("**{nasty}**: person at 2026-01-02 03:04:05"));
        assert_eq!(v["msgtype"], "markdown", "nothing injected");
        assert!(out.contains(r#"Front \"Door\" \\ back\nslash\t\u0001🙂 Küche"#), "{out}");
        // Every placeholder; a number may go outside quotes.
        let all = render_webhook(r#"{"i":"{id}","c":"{camera}","e":"{event}","t":"{time}","s":{score},"clip":"{clip}","th":"{thumb}"}"#, &vals("Yard"));
        assert_eq!(all, r#"{"i":"e1","c":"Yard","e":"person","t":"2026-01-02 03:04:05","s":0.87,"clip":"/api/clips/e1","th":"e1"}"#);
        // Unknown ones and stray braces stay as written.
        assert_eq!(render_webhook(r#"{"a":"{nope} {Camera} {camera {} {{camera}}"}"#, &vals("Y")), r#"{"a":"{nope} {Camera} {camera {} {Y}"}"#);
        assert_eq!(json_escape("a\"b\\c\nd é"), "a\\\"b\\\\c\\nd é");
    }

    #[test]
    fn a_webhook_body_that_is_not_json_is_refused() {
        assert!(check_webhook_body(r#"{"msgtype":"markdown","markdown":{"content":"**{camera}**: {event} at {time}"}}"#).is_ok());
        assert!(check_webhook_body(r#"{"score": {score}, "who": "{camera}"}"#).is_ok());
        assert!(check_webhook_body("[1, 2]").is_ok());
        // Fine for a typical event, not for one without a clip or a score.
        for bad in [r#"{"a": "\{clip}"}"#, r#"{"a": -{score}}"#, r#"{"a": 1{thumb}}"#] {
            assert!(check_webhook_body(bad).is_err(), "{bad}");
        }
        for bad in [r#"{"camera": {camera}}"#, r#"{"a": "{camera}""#, "camera: {camera}", r#"{"a": 1,}"#, "", "{id}"] {
            let e = check_webhook_body(bad).unwrap_err();
            assert!(e.starts_with("is not valid JSON once the placeholders are filled in ("), "{bad}: {e}");
        }
        let long = format!("{{\"a\":\"{}\"}}", "x".repeat(MAX_WEBHOOK_BODY));
        assert!(check_webhook_body(&long).unwrap_err().contains("too long"));
    }
}

/// A local HTTP server for tests of what is sent (curl does the sending).
#[cfg(test)]
pub(crate) mod stub {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::sync::{Arc, Mutex};

    pub struct Req {
        pub method: String,
        /// The path with its query.
        pub path: String,
        pub body: Vec<u8>,
    }

    pub type Seen = Arc<Mutex<Vec<Req>>>;

    /// Sending runs curl: without it these tests skip.
    pub fn have_curl() -> bool {
        let ok = std::process::Command::new("curl").arg("--version").output().is_ok_and(|o| o.status.success());
        if !ok {
            eprintln!("skipping: curl is not installed");
        }
        ok
    }

    /// Answers every request with `answer` (status, JSON body); returns its
    /// address ("http://127.0.0.1:port") and the requests it got, in order.
    pub fn serve(answer: fn(&Req) -> (u16, &'static str)) -> (String, Seen) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let seen: Seen = Arc::default();
        let keep = seen.clone();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(10)));
                let mut w = match s.try_clone() {
                    Ok(w) => w,
                    Err(_) => continue,
                };
                let mut r = BufReader::new(s);
                let mut line = String::new();
                if r.read_line(&mut line).is_err() {
                    continue;
                }
                let mut parts = line.split_whitespace();
                let (method, path) = (parts.next().unwrap_or("").to_string(), parts.next().unwrap_or("").to_string());
                let (mut len, mut expect) = (0usize, false);
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).unwrap_or(0) == 0 || h.trim().is_empty() {
                        break;
                    }
                    let low = h.to_ascii_lowercase();
                    if let Some(v) = low.strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap_or(0);
                    }
                    expect |= low.starts_with("expect:") && low.contains("100-continue");
                }
                if expect {
                    let _ = w.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
                }
                let mut body = vec![0u8; len];
                if r.read_exact(&mut body).is_err() {
                    continue;
                }
                let req = Req { method, path, body };
                let (status, text) = answer(&req);
                keep.lock().unwrap().push(req);
                let _ = write!(w, "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len());
            }
        });
        (base, seen)
    }

    /// Waits (up to 30 s: starting curl can be slow on a busy machine) until
    /// `n` requests came; true if they did.
    pub fn wait_for(seen: &Seen, n: usize) -> bool {
        let t0 = std::time::Instant::now();
        while t0.elapsed() < std::time::Duration::from_secs(30) {
            if seen.lock().unwrap().len() >= n {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        false
    }
}
