//! ONVIF Events client (PullPoint pattern).
//!
//! Many IP cameras run their own motion / person detection and publish the
//! result as ONVIF events. This module subscribes to a camera's event service
//! with `CreatePullPointSubscription`, long-polls it with `PullMessages`,
//! keeps the lease alive with `Renew`, and reports each notification as a
//! small [`OnvifEvent`] through a callback. Everything runs on one dedicated
//! blocking thread (see [`OnvifEventSource::spawn`]).
//!
//! SOAP is written by hand and sent over plain HTTP/1.1 on a `TcpStream`;
//! responses are parsed with `roxmltree`, matching on local element names
//! because namespace prefixes differ between vendors. Requests carry a
//! WS-Security UsernameToken (PasswordDigest) built from the device's own
//! clock, and fall back to HTTP Digest authentication if the device answers
//! 401 with a Digest challenge.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use base64::Engine as _;
use chrono::{TimeZone, Utc};
use md5::Md5;
use sha1::{Digest, Sha1};
use tracing::{debug, info, warn};

/// What a camera event means for an NVR.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum EventKind {
    Motion,
    Person,
    Vehicle,
    Animal,
    /// A visitor / doorbell press.
    Visitor,
    /// Anything else; carries the raw topic.
    Other(String),
}

impl EventKind {
    pub fn label(&self) -> &str {
        match self {
            EventKind::Motion => "motion",
            EventKind::Person => "person",
            EventKind::Vehicle => "vehicle",
            EventKind::Animal => "animal",
            EventKind::Visitor => "visitor",
            EventKind::Other(_) => "other",
        }
    }
}

/// One parsed ONVIF notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnvifEvent {
    pub kind: EventKind,
    /// True while the condition holds (motion started / person present).
    pub active: bool,
    /// Raw topic, e.g. `tns1:RuleEngine/CellMotionDetector/Motion`.
    pub topic: String,
    /// Device-reported UTC time (`UtcTime` attribute), if present.
    pub utc_time: Option<String>,
    /// True when this is the initial-state message sent after subscribing
    /// (`PropertyOperation="Initialized"`) rather than a change.
    pub initial: bool,
    /// Value of the first Source item (rule / video source token), may be empty.
    pub source: String,
}

// ---------------------------------------------------------------------------
// Public entry points
// ---------------------------------------------------------------------------

pub struct OnvifEventSource;

impl OnvifEventSource {
    /// Run the subscribe / pull / renew / reconnect loop on its own thread.
    /// The thread unsubscribes and exits shortly after `stop` becomes true.
    pub fn spawn(
        host: String,
        port: u16,
        username: String,
        password: String,
        on_event: impl Fn(OnvifEvent) + Send + 'static,
        stop: Arc<AtomicBool>,
    ) -> std::thread::JoinHandle<()> {
        std::thread::Builder::new()
            .name(format!("onvif-{host}"))
            .spawn(move || {
                let creds = Credentials { host, port, username, password };
                run_loop(&creds, &on_event, &stop);
            })
            .expect("spawn onvif thread")
    }
}

/// Host part of an `rtsp://[user:pass@]host[:port]/path` URL.
/// Added to a 401's error when it came with a SOAP fault: a web page behind a
/// password does not answer like that, an ONVIF service does.
pub(crate) const SOAP_401: &str = " [SOAP fault]";

/// The device hung up without sending a byte (some cameras do this for a
/// request they do not like instead of sending a fault).
pub(crate) const NO_ANSWER: &str = "the camera closed the connection without answering";

pub fn host_from_rtsp_url(url: &str) -> Option<String> {
    let u = url::Url::parse(url).ok()?;
    u.host_str().map(|h| h.trim_matches(|c| c == '[' || c == ']').to_string())
}

/// `(username, password)` embedded in a URL, percent-decoded.
pub fn credentials_from_url(url: &str) -> Option<(String, String)> {
    let u = url::Url::parse(url).ok()?;
    if u.username().is_empty() {
        return None;
    }
    let dec = |s: &str| percent_encoding::percent_decode_str(s).decode_utf8_lossy().into_owned();
    Some((dec(u.username()), dec(u.password().unwrap_or(""))))
}

// ---------------------------------------------------------------------------
// Pure helpers: auth, envelopes, parsing
// ---------------------------------------------------------------------------

const NS_WSSE: &str = "http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-secext-1.0.xsd";
const NS_WSU: &str = "http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-wssecurity-utility-1.0.xsd";
const PW_DIGEST_TYPE: &str = "http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-username-token-profile-1.0#PasswordDigest";
const NONCE_ENC: &str = "http://docs.oasis-open.org/wss/2004/01/oasis-200401-wss-soap-message-security-1.0#Base64Binary";

const SUBSCRIPTION_TTL: Duration = Duration::from_secs(60);
const PULL_TIMEOUT_SECS: u64 = 5;

/// `Base64(SHA1(nonce + created + password))` over the raw nonce bytes.
pub fn password_digest(nonce: &[u8], created: &str, password: &str) -> String {
    let mut h = Sha1::new();
    h.update(nonce);
    h.update(created.as_bytes());
    h.update(password.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(h.finalize())
}

pub(crate) fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

/// The `<wsse:Security>` header block.
#[cfg(test)]
fn security_header(user: &str, password: &str, nonce: &[u8], created: &str) -> String {
    security_header_parts(user, password, nonce, created).0
}

/// The header block and the password digest and nonce (base64) in it.
fn security_header_parts(user: &str, password: &str, nonce: &[u8], created: &str) -> (String, String, String) {
    let digest = password_digest(nonce, created, password);
    let nonce_b64 = base64::engine::general_purpose::STANDARD.encode(nonce);
    let h = format!(
        "<wsse:Security s:mustUnderstand=\"1\" xmlns:wsse=\"{NS_WSSE}\" xmlns:wsu=\"{NS_WSU}\">\
<wsse:UsernameToken><wsse:Username>{}</wsse:Username>\
<wsse:Password Type=\"{PW_DIGEST_TYPE}\">{digest}</wsse:Password>\
<wsse:Nonce EncodingType=\"{NONCE_ENC}\">{nonce_b64}</wsse:Nonce>\
<wsu:Created>{created}</wsu:Created></wsse:UsernameToken></wsse:Security>",
        xml_escape(user)
    );
    (h, digest, nonce_b64)
}

/// A complete SOAP 1.2 envelope. `header` is raw header-block XML (may be empty).
fn envelope(header: &str, body: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
<s:Envelope xmlns:s=\"http://www.w3.org/2003/05/soap-envelope\" \
xmlns:tds=\"http://www.onvif.org/ver10/device/wsdl\" \
xmlns:tev=\"http://www.onvif.org/ver10/events/wsdl\" \
xmlns:wsnt=\"http://docs.oasis-open.org/wsn/b-2\" \
xmlns:wsa=\"http://www.w3.org/2005/08/addressing\">\
<s:Header>{header}</s:Header><s:Body>{body}</s:Body></s:Envelope>"
    )
}

fn addressing_header(action: &str, to: &str) -> String {
    format!(
        "<wsa:Action>{}</wsa:Action><wsa:To>{}</wsa:To>",
        xml_escape(action),
        xml_escape(to)
    )
}

const ACT_CREATE: &str = "http://www.onvif.org/ver10/events/wsdl/EventPortType/CreatePullPointSubscriptionRequest";
const ACT_PULL: &str = "http://www.onvif.org/ver10/events/wsdl/PullPointSubscription/PullMessagesRequest";
const ACT_RENEW: &str = "http://docs.oasis-open.org/wsn/bw-2/SubscriptionManager/RenewRequest";
const ACT_UNSUB: &str = "http://docs.oasis-open.org/wsn/bw-2/SubscriptionManager/UnsubscribeRequest";

fn body_get_system_date_and_time() -> &'static str {
    "<tds:GetSystemDateAndTime/>"
}

fn body_get_capabilities() -> &'static str {
    "<tds:GetCapabilities><tds:Category>Events</tds:Category></tds:GetCapabilities>"
}

fn body_get_services() -> &'static str {
    "<tds:GetServices><tds:IncludeCapability>false</tds:IncludeCapability></tds:GetServices>"
}

fn body_create_subscription(ttl_secs: u64) -> String {
    format!(
        "<tev:CreatePullPointSubscription><tev:InitialTerminationTime>PT{ttl_secs}S</tev:InitialTerminationTime>\
</tev:CreatePullPointSubscription>"
    )
}

fn body_pull_messages(timeout_secs: u64, limit: u32) -> String {
    format!("<tev:PullMessages><tev:Timeout>PT{timeout_secs}S</tev:Timeout><tev:MessageLimit>{limit}</tev:MessageLimit></tev:PullMessages>")
}

fn body_renew(ttl_secs: u64) -> String {
    format!("<wsnt:Renew><wsnt:TerminationTime>PT{ttl_secs}S</wsnt:TerminationTime></wsnt:Renew>")
}

fn body_unsubscribe() -> &'static str {
    "<wsnt:Unsubscribe/>"
}

/// Renew once half of the lease has elapsed.
fn needs_renew(elapsed: Duration, ttl: Duration) -> bool {
    elapsed >= ttl / 2
}

pub(crate) fn local_children<'a, 'i>(
    n: roxmltree::Node<'a, 'i>,
    name: &'static str,
) -> impl Iterator<Item = roxmltree::Node<'a, 'i>> {
    n.children().filter(move |c| c.is_element() && c.tag_name().name() == name)
}

pub(crate) fn find_desc<'a, 'i>(doc: &'a roxmltree::Document<'i>, name: &str) -> Option<roxmltree::Node<'a, 'i>> {
    doc.descendants().find(|n| n.is_element() && n.tag_name().name() == name)
}

pub(crate) fn text_of(n: roxmltree::Node) -> String {
    n.text().unwrap_or("").trim().to_string()
}

pub(crate) fn find_text(n: roxmltree::Node, name: &str) -> Option<String> {
    n.descendants()
        .find(|c| c.is_element() && c.tag_name().name() == name)
        .map(text_of)
}

/// If the SOAP body is a Fault, describe it: only its reason and subcode,
/// each passed through `scrub_device_text` (never the rest of the answer).
fn soap_fault(doc: &roxmltree::Document, sent: &[&str]) -> Option<String> {
    let f = find_desc(doc, "Fault")?;
    let reason = f
        .descendants()
        .find(|n| n.is_element() && matches!(n.tag_name().name(), "Text" | "faultstring"))
        .map(text_of)
        .unwrap_or_default();
    let sub = f
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "Subcode")
        .last()
        .and_then(|s| find_text(s, "Value"))
        .unwrap_or_default();
    // The values this request signed with go first (before a cut could leave part of
    // one), and again after the scrubber has unescaped the text.
    let clean = |t: &str| redact_values(&scrub_device_text(&redact_values(t, sent)), sent);
    let (reason, sub) = (clean(&reason), clean(&sub));
    Some(format!("SOAP fault: {reason} {sub}").trim().to_string())
}

/// WS-Security elements (local names, lower case) whose content is a sign-in.
const SECRET_ELEMENTS: &[&str] = &["security", "usernametoken", "username", "password", "nonce", "created"];
/// Text that only a WS-Security header carries: what is left of one after the
/// elements are cut out (a broken or cut-off echo) makes the whole text go.
const SECRET_MARKERS: &[&str] = &["usernametoken", "passworddigest", "passwordtext", "wssecurity", "wss-", "wsse", "base64binary"];
/// Longest device text kept in an error or log line.
const DEVICE_TEXT_MAX: usize = 160;

/// Text an ONVIF device sent (a fault's reason or code, any other answer text)
/// made safe to put in an error, a log line, the database or an API answer.
///
/// Some devices (Reolink among them) echo the request's WS-Security header
/// (user name, password digest, nonce, created time) in their answers. This
/// cuts out any such element, written as markup or as escaped markup, drops
/// every other tag, and gives up on the whole text when anything left still
/// looks like part of a sign-in. Control characters go, spaces are collapsed
/// and the result is at most `DEVICE_TEXT_MAX` characters.
pub(crate) fn scrub_device_text(s: &str) -> String {
    // Escaped markup is markup here: "&lt;wsse:Password&gt;" is cut out too.
    let mut t = s.to_string();
    for _ in 0..3 {
        let u = t.replace("&lt;", "<").replace("&LT;", "<").replace("&gt;", ">").replace("&GT;", ">").replace("&amp;", "&").replace("&AMP;", "&");
        if u == t {
            break;
        }
        t = u;
    }
    let lower = t.to_ascii_lowercase();
    let b = lower.as_bytes();
    let mut out = String::with_capacity(t.len().min(1024));
    let mut i = 0;
    while i < t.len() {
        if b[i] != b'<' {
            let next = lower[i..].find('<').map_or(t.len(), |k| i + k);
            out.push_str(&t[i..next]);
            i = next;
            continue;
        }
        // A tag: <name ...>, </name>, <prefix:name/>, <?...?>, <!...>.
        let Some(end) = lower[i..].find('>').map(|k| i + k) else { break }; // a cut-off tag: drop the rest
        let tag = &lower[i + 1..end];
        let closing = tag.starts_with('/');
        let name = tag.trim_start_matches('/').split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("");
        let local = name.rsplit(':').next().unwrap_or("");
        i = end + 1;
        out.push(' ');
        if closing || tag.ends_with('/') || !SECRET_ELEMENTS.contains(&local) {
            continue;
        }
        // A secret element: skip to the end of its closing tag, or drop the rest.
        let mut close = None;
        let mut from = i;
        while let Some(k) = lower[from..].find("</") {
            let at = from + k;
            let Some(e) = lower[at..].find('>').map(|x| at + x) else { break };
            let n = lower[at + 2..e].trim();
            if n.rsplit(':').next() == Some(local) {
                close = Some(e + 1);
                break;
            }
            from = at + 2;
        }
        match close {
            Some(c) => i = c,
            None => break,
        }
    }
    let flat = out.split_whitespace().collect::<Vec<_>>().join(" ");
    let fl = flat.to_ascii_lowercase();
    if SECRET_MARKERS.iter().any(|m| fl.contains(m)) {
        return "(details removed)".to_string();
    }
    let mut r: String = flat.chars().filter(|c| !c.is_control()).take(DEVICE_TEXT_MAX).collect();
    if flat.chars().count() > DEVICE_TEXT_MAX {
        r.push_str("...");
    }
    r
}

/// `text` with each of `secrets` (3+ characters) replaced: the values this
/// server just sent, in case a device repeats one outside any markup.
pub(crate) fn redact_values(text: &str, secrets: &[&str]) -> String {
    let mut t = text.to_string();
    for s in secrets.iter().filter(|s| s.chars().count() >= 3) {
        t = t.replace(s, "***");
    }
    t
}

/// Device UTC time from a GetSystemDateAndTimeResponse.
pub(crate) fn parse_system_time(xml: &str) -> Option<chrono::DateTime<Utc>> {
    let doc = roxmltree::Document::parse(xml).ok()?;
    let utc = find_desc(&doc, "UTCDateTime")?;
    let num = |parent: &str, field: &str| -> Option<u32> {
        let p = utc.descendants().find(|n| n.is_element() && n.tag_name().name() == parent)?;
        find_text(p, field)?.parse().ok()
    };
    let year = num("Date", "Year")? as i32;
    Utc.with_ymd_and_hms(
        year,
        num("Date", "Month")?,
        num("Date", "Day")?,
        num("Time", "Hour")?,
        num("Time", "Minute")?,
        num("Time", "Second")?,
    )
    .single()
}

/// Events service address from a GetCapabilities or GetServices response.
fn parse_events_xaddr(xml: &str) -> Option<String> {
    let doc = roxmltree::Document::parse(xml).ok()?;
    // GetCapabilities: <Capabilities><Events><XAddr>
    if let Some(ev) = doc.descendants().find(|n| n.is_element() && n.tag_name().name() == "Events") {
        if let Some(x) = local_children(ev, "XAddr").next() {
            return Some(text_of(x));
        }
    }
    // GetServices: <Service><Namespace>.../events/wsdl</Namespace><XAddr>
    for svc in doc.descendants().filter(|n| n.is_element() && n.tag_name().name() == "Service") {
        let ns = local_children(svc, "Namespace").next().map(text_of).unwrap_or_default();
        if ns.ends_with("/events/wsdl") {
            if let Some(x) = local_children(svc, "XAddr").next() {
                return Some(text_of(x));
            }
        }
    }
    None
}

/// Subscription manager address from a CreatePullPointSubscriptionResponse.
fn parse_subscription_address(xml: &str) -> Option<String> {
    let doc = roxmltree::Document::parse(xml).ok()?;
    let r = find_desc(&doc, "SubscriptionReference")?;
    find_text(r, "Address").filter(|a| !a.is_empty())
}

fn is_true(v: &str) -> bool {
    matches!(v.trim().to_ascii_lowercase().as_str(), "true" | "1" | "active" | "on" | "yes")
}

/// Classify a topic (and, failing that, the data item name) into an [`EventKind`].
fn classify(topic: &str, data_name: &str) -> EventKind {
    let t = topic.to_ascii_lowercase();
    let d = data_name.to_ascii_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| t.contains(n));
    let dhas = |needles: &[&str]| needles.iter().any(|n| d.contains(n));
    if has(&["visitor", "doorbell"]) {
        EventKind::Visitor
    } else if has(&["people", "person", "human", "face"]) {
        EventKind::Person
    } else if has(&["vehicle", "plate"]) {
        EventKind::Vehicle
    } else if has(&["pet", "animal", "dogcat", "dog_cat"]) {
        EventKind::Animal
    } else if has(&["motion"]) {
        EventKind::Motion
    } else if dhas(&["ispeople", "isperson", "ishuman"]) {
        EventKind::Person
    } else if dhas(&["isvehicle"]) {
        EventKind::Vehicle
    } else if dhas(&["ispet", "isdogcat", "isanimal"]) {
        EventKind::Animal
    } else if dhas(&["ismotion"]) {
        EventKind::Motion
    } else {
        EventKind::Other(topic.to_string())
    }
}

/// Data item names that carry the on/off state, in preference order.
const STATE_NAMES: &[&str] = &[
    "IsMotion", "State", "IsPeople", "IsPerson", "IsVehicle", "IsPet", "IsDogCat", "IsVisitor",
    "IsTamper", "Value",
];

/// Parse every `NotificationMessage` in a PullMessagesResponse (or Notify).
pub fn parse_notifications(xml: &str) -> Result<Vec<OnvifEvent>> {
    let doc = roxmltree::Document::parse(xml).context("invalid XML")?;
    let mut out = Vec::new();
    for nm in doc.descendants().filter(|n| n.is_element() && n.tag_name().name() == "NotificationMessage") {
        let topic = local_children(nm, "Topic").next().map(text_of).unwrap_or_default();
        if topic.is_empty() {
            continue;
        }
        let items = |container: &str| -> Vec<(String, String)> {
            nm.descendants()
                .filter(|n| n.is_element() && n.tag_name().name() == container)
                .flat_map(|c| c.children().filter(|s| s.is_element() && s.tag_name().name() == "SimpleItem"))
                .map(|s| {
                    (
                        s.attribute("Name").unwrap_or("").to_string(),
                        s.attribute("Value").unwrap_or("").to_string(),
                    )
                })
                .collect()
        };
        let data = items("Data");
        let Some((dname, dvalue)) = STATE_NAMES
            .iter()
            .find_map(|want| data.iter().find(|(n, _)| n == want))
            .or_else(|| data.first())
        else {
            debug!(topic, "notification without data items; skipped");
            continue;
        };
        let msg = nm.descendants().find(|n| n.is_element() && n.attribute("UtcTime").is_some());
        out.push(OnvifEvent {
            kind: classify(&topic, dname),
            active: is_true(dvalue),
            utc_time: msg.and_then(|m| m.attribute("UtcTime")).map(str::to_string),
            initial: msg.and_then(|m| m.attribute("PropertyOperation")) == Some("Initialized"),
            source: items("Source").into_iter().next().map(|(_, v)| v).unwrap_or_default(),
            topic,
        });
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// HTTP transport
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub(crate) struct Credentials {
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) username: String,
    pub(crate) password: String,
}

struct HttpResponse {
    status: u16,
    www_authenticate: Vec<String>,
    body: String,
}

fn find_subslice(h: &[u8], n: &[u8]) -> Option<usize> {
    h.windows(n.len()).position(|w| w == n)
}

/// Decode a chunked body; `None` while incomplete.
fn decode_chunked(mut b: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let eol = find_subslice(b, b"\r\n")?;
        let size = usize::from_str_radix(std::str::from_utf8(&b[..eol]).ok()?.split(';').next()?.trim(), 16).ok()?;
        b = &b[eol + 2..];
        if size == 0 {
            return Some(out);
        }
        if b.len() < size + 2 {
            return None;
        }
        out.extend_from_slice(&b[..size]);
        b = &b[size + 2..];
    }
}

/// Try to parse a full HTTP response out of `buf`; `None` if more data is needed.
fn try_parse_response(buf: &[u8], eof: bool) -> Option<HttpResponse> {
    let split = find_subslice(buf, b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&buf[..split]).into_owned();
    let rest = &buf[split + 4..];
    let mut lines = head.lines();
    let status = lines.next()?.split_whitespace().nth(1)?.parse().ok()?;
    let mut www = Vec::new();
    let (mut clen, mut chunked) = (None, false);
    for l in lines {
        let Some((k, v)) = l.split_once(':') else { continue };
        let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
        match k.as_str() {
            "content-length" => clen = v.parse::<usize>().ok(),
            "transfer-encoding" => chunked = v.to_ascii_lowercase().contains("chunked"),
            "www-authenticate" => www.push(v.to_string()),
            _ => {}
        }
    }
    let body = if chunked {
        match decode_chunked(rest) {
            Some(b) => b,
            None if eof => rest.to_vec(),
            None => return None,
        }
    } else if let Some(n) = clen {
        if rest.len() < n && !eof {
            return None;
        }
        rest[..n.min(rest.len())].to_vec()
    } else if eof {
        rest.to_vec()
    } else {
        return None;
    };
    Some(HttpResponse { status, www_authenticate: www, body: String::from_utf8_lossy(&body).into_owned() })
}

/// The device could not be reached at all (no TCP connection: off, unplugged,
/// or the wrong address), as opposed to an answer AmberSight did not like.
fn unreachable(e: &anyhow::Error) -> bool {
    e.root_cause().downcast_ref::<std::io::Error>().is_some() && e.chain().any(|c| c.to_string().starts_with("connect "))
}

/// The device refused the sign-in (HTTP 401, or a SOAP fault saying not
/// authorized or failed authentication): asking again with the same login only adds a failed sign-in.
pub(crate) fn sign_in_refused(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        let t = c.to_string();
        let l = t.to_ascii_lowercase();
        t.starts_with("HTTP 401") || l.contains("notauthorized") || l.contains("not authorized") || l.contains("failedauthentication")
    })
}

/// The device answered (a refused sign-in, a SOAP fault, another HTTP error:
/// the three ways [`Client::call`] turns down a reply; or a reply that could
/// not be used), as opposed to the
/// network failing the call (no connection, a reset, a timeout, no answer).
pub(crate) fn device_answered(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        let t = c.to_string();
        t.starts_with("HTTP ") || t.starts_with("SOAP fault") || t.contains(" (HTTP ") || t == "invalid XML" || t.starts_with("no subscription address")
    })
}

/// POST `body` to `url` and read the reply, giving up after `timeout` or when
/// `stop` is set.
fn http_post(
    url: &url::Url,
    action: &str,
    extra_headers: &str,
    body: &str,
    timeout: Duration,
    stop: &AtomicBool,
) -> Result<HttpResponse> {
    let host = url.host_str().ok_or_else(|| anyhow!("url has no host"))?;
    let port = url.port_or_known_default().unwrap_or(80);
    let addr = (host, port).to_socket_addrs()?.next().ok_or_else(|| anyhow!("cannot resolve {host}"))?;
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).with_context(|| format!("connect {addr}"))?;
    s.set_nodelay(true).ok();
    s.set_write_timeout(Some(Duration::from_secs(5)))?;
    s.set_read_timeout(Some(Duration::from_millis(250)))?;
    let mut path = url.path().to_string();
    if let Some(q) = url.query() {
        path.push('?');
        path.push_str(q);
    }
    let ct = if action.is_empty() {
        "application/soap+xml; charset=utf-8".to_string()
    } else {
        format!("application/soap+xml; charset=utf-8; action=\"{action}\"")
    };
    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: {host}:{port}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\n{extra_headers}Connection: close\r\n\r\n{body}",
        body.len()
    );
    s.write_all(req.as_bytes())?;
    let deadline = Instant::now() + timeout;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        if stop.load(Ordering::Relaxed) {
            bail!("stopped");
        }
        if Instant::now() > deadline {
            bail!("timed out waiting for {host}");
        }
        match s.read(&mut chunk) {
            Ok(0) => {
                if buf.is_empty() {
                    bail!("{NO_ANSWER}");
                }
                return try_parse_response(&buf, true).ok_or_else(|| anyhow!("truncated HTTP response ({} bytes)", buf.len()));
            }
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                // ONVIF answers are a few KB; a device sending megabytes is broken or hostile.
                if buf.len() > 4 << 20 {
                    bail!("{host} sent an oversized answer");
                }
                if let Some(r) = try_parse_response(&buf, false) {
                    return Ok(r);
                }
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            // Closing with our request unread often comes as a reset, not a clean close.
            Err(e) if buf.is_empty() && matches!(e.kind(), std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted) => {
                bail!("{NO_ANSWER} ({e})");
            }
            Err(e) => return Err(e.into()),
        }
    }
}

// --- HTTP Digest (RFC 2617, MD5, qop=auth) ---

#[derive(Clone, Debug, PartialEq)]
struct DigestChallenge {
    realm: String,
    nonce: String,
    opaque: Option<String>,
    qop_auth: bool,
    /// The device says the nonce ran out (the login itself may be right).
    stale: bool,
}

fn parse_digest_challenge(header: &str) -> Option<DigestChallenge> {
    let h = header.trim();
    let rest = h.get(..6).filter(|p| p.eq_ignore_ascii_case("digest"))?;
    let mut s = h[rest.len()..].trim();
    let mut map = std::collections::HashMap::new();
    while !s.is_empty() {
        let eq = s.find('=')?;
        let key = s[..eq].trim().trim_start_matches(',').trim().to_ascii_lowercase();
        let after = s[eq + 1..].trim_start();
        let (val, remain) = if let Some(q) = after.strip_prefix('"') {
            let end = q.find('"')?;
            (q[..end].to_string(), &q[end + 1..])
        } else {
            let end = after.find(',').unwrap_or(after.len());
            (after[..end].trim().to_string(), &after[end..])
        };
        map.insert(key, val);
        s = remain.trim_start().trim_start_matches(',').trim_start();
    }
    Some(DigestChallenge {
        realm: map.get("realm")?.clone(),
        nonce: map.get("nonce")?.clone(),
        opaque: map.get("opaque").cloned(),
        qop_auth: map.get("qop").map(|q| q.split(',').any(|x| x.trim() == "auth")).unwrap_or(false),
        stale: map.get("stale").is_some_and(|v| v.trim().eq_ignore_ascii_case("true")),
    })
}

fn md5_hex(s: &str) -> String {
    use md5::Digest as _;
    let out = Md5::digest(s.as_bytes());
    out.iter().map(|b| format!("{b:02x}")).collect()
}

fn digest_authorization(
    ch: &DigestChallenge,
    user: &str,
    pass: &str,
    method: &str,
    uri: &str,
    nc: u32,
    cnonce: &str,
) -> String {
    let ha1 = md5_hex(&format!("{user}:{}:{pass}", ch.realm));
    let ha2 = md5_hex(&format!("{method}:{uri}"));
    let mut h = format!(
        "Digest username=\"{user}\", realm=\"{}\", nonce=\"{}\", uri=\"{uri}\"",
        ch.realm, ch.nonce
    );
    if ch.qop_auth {
        let resp = md5_hex(&format!("{ha1}:{}:{nc:08x}:{cnonce}:auth:{ha2}", ch.nonce));
        h += &format!(", qop=auth, nc={nc:08x}, cnonce=\"{cnonce}\", response=\"{resp}\"");
    } else {
        h += &format!(", response=\"{}\"", md5_hex(&format!("{ha1}:{}:{ha2}", ch.nonce)));
    }
    if let Some(o) = &ch.opaque {
        h += &format!(", opaque=\"{o}\"");
    }
    h
}

/// Unpredictable-enough bytes for nonces (not key material).
pub(crate) fn random_bytes<const N: usize>() -> [u8; N] {
    use std::hash::{BuildHasher, Hasher};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut out = [0u8; N];
    for chunk in out.chunks_mut(8) {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
        h.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
        );
        let v = h.finish().to_le_bytes();
        chunk.copy_from_slice(&v[..chunk.len()]);
    }
    out
}

// ---------------------------------------------------------------------------
// SOAP client
// ---------------------------------------------------------------------------

pub(crate) struct Client<'a> {
    creds: &'a Credentials,
    stop: &'a AtomicBool,
    /// Device clock minus local clock.
    pub(crate) clock_offset: chrono::Duration,
    digest: Option<DigestChallenge>,
    nc: u32,
    /// Its warnings go to the debug log (the events loop's repeat tries
    /// while a camera stays unreachable: see [`run_loop`]).
    quiet: bool,
}

impl<'a> Client<'a> {
    pub(crate) fn new(creds: &'a Credentials, stop: &'a AtomicBool) -> Self {
        Client { creds, stop, clock_offset: chrono::Duration::zero(), digest: None, nc: 0, quiet: false }
    }

    fn device_url(&self) -> String {
        format!("http://{}:{}/onvif/device_service", self.creds.host, self.creds.port)
    }

    fn created_now(&self) -> String {
        (Utc::now() + self.clock_offset).format("%Y-%m-%dT%H:%M:%SZ").to_string()
    }

    fn http_auth_header(&mut self, url: &url::Url) -> String {
        let Some(ch) = self.digest.clone() else { return String::new() };
        self.nc += 1;
        let mut uri = url.path().to_string();
        if let Some(q) = url.query() {
            uri.push('?');
            uri.push_str(q);
        }
        let cnonce: String = random_bytes::<8>().iter().map(|b| format!("{b:02x}")).collect();
        let a = digest_authorization(&ch, &self.creds.username, &self.creds.password, "POST", &uri, self.nc, &cnonce);
        format!("Authorization: {a}\r\n")
    }

    /// One SOAP call; returns the response body XML. `secure` adds WS-Security.
    pub(crate) fn call(&mut self, url_str: &str, action: &str, body: &str, secure: bool, timeout: Duration) -> Result<String> {
        let url = url::Url::parse(url_str).with_context(|| format!("bad url {url_str}"))?;
        let mut attempts = 0;
        // Whether this call already took a new Digest challenge (a long-lived client has
        // answered earlier calls; that must not stop a rotated nonce being taken once).
        let mut took_challenge = false;
        loop {
            attempts += 1;
            let mut header = String::new();
            if !action.is_empty() {
                header.push_str(&addressing_header(action, url_str));
            }
            // What this request signs with: never to be repeated in an error.
            let mut sent: Vec<String> = Vec::new();
            if secure {
                let nonce = random_bytes::<16>();
                let created = self.created_now();
                let (h, digest, nonce_b64) = security_header_parts(&self.creds.username, &self.creds.password, &nonce, &created);
                header.push_str(&h);
                sent = vec![digest, nonce_b64, created];
            }
            for v in [&self.creds.username, &self.creds.password] {
                if !v.is_empty() {
                    sent.push(v.clone());
                    sent.push(xml_escape(v));
                }
            }
            let xml = envelope(&header, body);
            let extra = self.http_auth_header(&url);
            let started = Instant::now();
            let resp = http_post(&url, action, &extra, &xml, timeout, self.stop);
            debug!(url = url_str, ms = started.elapsed().as_millis() as u64, ok = resp.is_ok(), "soap call");
            let resp = resp?;
            // A second 401 after a Digest answer means the login was refused: asking again
            // would only count as one more wrong password (cameras lock a login after a few),
            // unless the device says the nonce was stale. Decided per call.
            let answered = took_challenge;
            if resp.status == 401 && attempts < 3 {
                if let Some(ch) = resp.www_authenticate.iter().find_map(|h| parse_digest_challenge(h)).filter(|c| !answered || c.stale) {
                    debug!("device wants HTTP Digest auth");
                    self.digest = Some(ch);
                    self.nc = 0;
                    took_challenge = true;
                    continue;
                }
            }
            if resp.status == 401 {
                let soap = roxmltree::Document::parse(&resp.body).is_ok_and(|doc| soap_fault(&doc, &[]).is_some());
                bail!("HTTP 401 unauthorized (check username/password){}", if soap { SOAP_401 } else { "" });
            }
            if let Ok(doc) = roxmltree::Document::parse(&resp.body) {
                let sent: Vec<&str> = sent.iter().map(String::as_str).collect();
                if let Some(f) = soap_fault(&doc, &sent) {
                    bail!("{f} (HTTP {})", resp.status);
                }
            }
            if resp.status >= 400 {
                bail!("HTTP {}", resp.status);
            }
            return Ok(resp.body);
        }
    }

    pub(crate) fn sync_clock(&mut self) {
        let url = self.device_url();
        match self.call(&url, "", body_get_system_date_and_time(), false, Duration::from_secs(8)) {
            Ok(xml) => match parse_system_time(&xml) {
                Some(dev) => {
                    self.clock_offset = dev - Utc::now();
                    debug!(offset_secs = self.clock_offset.num_seconds(), "device clock offset");
                }
                None if self.quiet => debug!("could not parse device time; assuming clocks agree"),
                None => warn!("could not parse device time; assuming clocks agree"),
            },
            // Not reachable at all: the call after it fails and says so (a
            // check repeated while a camera is off would warn every time).
            Err(e) if self.quiet || unreachable(&e) => debug!("GetSystemDateAndTime failed ({e:#}); assuming clocks agree"),
            Err(e) => warn!("GetSystemDateAndTime failed ({e:#}); assuming clocks agree"),
        }
    }

    fn events_url(&mut self) -> String {
        let dev = self.device_url();
        for (body, what) in [(body_get_capabilities(), "GetCapabilities"), (body_get_services(), "GetServices")] {
            match self.call(&dev, "", body, true, Duration::from_secs(8)) {
                Ok(xml) => {
                    if let Some(x) = parse_events_xaddr(&xml) {
                        return self.fix_host(&x);
                    }
                    debug!("{what}: no events XAddr");
                }
                Err(e) => debug!("{what} failed: {e:#}"),
            }
        }
        let fallback = format!("http://{}:{}/onvif/event_service", self.creds.host, self.creds.port);
        if self.quiet {
            debug!("events service not advertised; trying {fallback}");
        } else {
            warn!("events service not advertised; trying {fallback}");
        }
        fallback
    }

    /// Devices sometimes advertise 0.0.0.0 / localhost / an internal address;
    /// always talk to the host we were configured with, keeping the device's port.
    pub(crate) fn fix_host(&self, addr: &str) -> String {
        match url::Url::parse(addr) {
            Ok(mut u) => {
                if u.host_str() != Some(self.creds.host.as_str()) {
                    let _ = u.set_host(Some(&self.creds.host));
                }
                u.to_string()
            }
            Err(_) => addr.to_string(),
        }
    }

    fn subscribe(&mut self, events_url: &str) -> Result<String> {
        let body = body_create_subscription(SUBSCRIPTION_TTL.as_secs());
        let xml = self.call(events_url, ACT_CREATE, &body, true, Duration::from_secs(10))?;
        let addr = parse_subscription_address(&xml).ok_or_else(|| anyhow!("no subscription address in response"))?;
        Ok(self.fix_host(&addr))
    }

    fn pull(&mut self, sub: &str) -> Result<Vec<OnvifEvent>> {
        let xml = self.call(sub, ACT_PULL, &body_pull_messages(PULL_TIMEOUT_SECS, 10), true, Duration::from_secs(35))?;
        parse_notifications(&xml)
    }

    fn renew(&mut self, sub: &str) -> Result<()> {
        let body = body_renew(SUBSCRIPTION_TTL.as_secs());
        self.call(sub, ACT_RENEW, &body, true, Duration::from_secs(8)).map(|_| ())
    }

    fn unsubscribe(&mut self, sub: &str) {
        // `stop` is already set at shutdown, so use a private flag here.
        let never = AtomicBool::new(false);
        let mut c = Client {
            creds: self.creds,
            stop: &never,
            clock_offset: self.clock_offset,
            digest: self.digest.clone(),
            nc: self.nc,
            quiet: self.quiet,
        };
        if let Err(e) = c.call(sub, ACT_UNSUB, body_unsubscribe(), true, Duration::from_secs(25)) {
            debug!("Unsubscribe failed: {e:#}");
        }
    }
}

// ---------------------------------------------------------------------------
// Session loop
// ---------------------------------------------------------------------------

fn sleep_unless_stopped(d: Duration, stop: &AtomicBool) {
    let end = Instant::now() + d;
    while Instant::now() < end && !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// After a warning about a camera's events, its repeat failures go to the
/// debug log for this long: a camera that stays unreachable, or keeps
/// dropping, would otherwise log up to three warnings a try (every 30 s at
/// most) for as long as it is off.
const QUIET_AFTER_WARNING: Duration = Duration::from_secs(600);

/// Events that kept arriving this long count as the camera working again: a
/// failure after that warns even inside [`QUIET_AFTER_WARNING`]. (A camera
/// that drops every few minutes stays quiet.)
const STEADY: Duration = QUIET_AFTER_WARNING;

/// When the events loop last warned about each kind of failure.
#[derive(Default)]
struct WarnState {
    network: Option<Instant>,
    answered: Option<Instant>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FailKind {
    /// The network failed it (no connection, or one that broke or went quiet).
    Network,
    /// The camera answered, but not as hoped (sign-in, a fault, a bad reply).
    Answered,
}

fn within(t: Option<Instant>, now: Instant) -> bool {
    t.is_some_and(|t| now.saturating_duration_since(t) < QUIET_AFTER_WARNING)
}

impl WarnState {
    /// The next try's own messages (clock, events address) are quiet.
    fn quiet(&self, now: Instant) -> bool {
        within(self.network, now) || within(self.answered, now)
    }

    /// Whether a failure now is logged quietly; a loud one starts a quiet
    /// spell for its kind. Each kind warns at most once in
    /// [`QUIET_AFTER_WARNING`] (failures that alternate between the kinds
    /// included); after the events worked steadily, the next failure warns.
    fn failure_is_quiet(&mut self, now: Instant, kind: FailKind, steady: bool) -> bool {
        if steady {
            *self = WarnState::default();
        }
        let last = match kind {
            FailKind::Network => &mut self.network,
            FailKind::Answered => &mut self.answered,
        };
        if within(*last, now) {
            return true;
        }
        *last = Some(now);
        false
    }
}

fn run_loop(creds: &Credentials, on_event: &dyn Fn(OnvifEvent), stop: &AtomicBool) {
    let mut backoff = Duration::from_secs(1);
    let mut warned = WarnState::default();
    while !stop.load(Ordering::Relaxed) {
        let mut pulled_ok = false;
        let mut steady = false;
        let quiet = warned.quiet(Instant::now());
        match session(creds, on_event, stop, &mut pulled_ok, &mut steady, quiet) {
            Ok(()) => break,
            Err(e) if stop.load(Ordering::Relaxed) => {
                debug!("onvif session ended on stop: {e:#}");
                break;
            }
            Err(e) => {
                if pulled_ok {
                    backoff = Duration::from_secs(1);
                }
                // Decided now, not when the session began: it may have run for hours.
                let kind = if device_answered(&e) { FailKind::Answered } else { FailKind::Network };
                if warned.failure_is_quiet(Instant::now(), kind, steady) {
                    debug!(host = %creds.host, "onvif events: {e:#}; retrying in {}s", backoff.as_secs());
                } else {
                    warn!(host = %creds.host, "onvif events: {e:#}; retrying in {}s (further failures like it in the next 10 minutes are logged at debug level)", backoff.as_secs());
                }
                sleep_unless_stopped(backoff, stop);
                backoff = (backoff * 2).min(Duration::from_secs(30));
            }
        }
    }
}

fn session(
    creds: &Credentials,
    on_event: &dyn Fn(OnvifEvent),
    stop: &AtomicBool,
    pulled_ok: &mut bool,
    steady: &mut bool,
    quiet: bool,
) -> Result<()> {
    let mut c = Client::new(creds, stop);
    c.quiet = quiet;
    c.sync_clock();
    let events_url = c.events_url();
    let sub = c.subscribe(&events_url)?;
    if quiet {
        debug!(host = %creds.host, "onvif events subscribed");
    } else {
        info!(host = %creds.host, "onvif events subscribed");
    }
    let mut leased = Instant::now();
    let subscribed = Instant::now();
    // Some cameras re-deliver the same state message on every pull; only pass
    // on a message that differs from the last one seen for its topic.
    let mut last: std::collections::HashMap<String, (Option<String>, bool)> = Default::default();
    let result = (|| -> Result<()> {
        while !stop.load(Ordering::Relaxed) {
            if needs_renew(leased.elapsed(), SUBSCRIPTION_TTL) {
                c.renew(&sub).context("renew")?;
                leased = Instant::now();
                debug!("subscription renewed");
            }
            let events = c.pull(&sub)?;
            *pulled_ok = true;
            if !*steady && subscribed.elapsed() >= STEADY {
                *steady = true;
                // After a quiet spell its "subscribed" went to the debug log.
                if quiet {
                    info!(host = %creds.host, "onvif events working again");
                }
            }
            for ev in events {
                let key = (ev.utc_time.clone(), ev.active);
                if last.get(&ev.topic) != Some(&key) {
                    last.insert(ev.topic.clone(), key);
                    on_event(ev);
                }
            }
        }
        Ok(())
    })();
    c.unsubscribe(&sub);
    result
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_that_takes_no_connection_is_told_from_a_bad_answer() {
        // A port nothing listens on: refused, so unreachable.
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = free.local_addr().unwrap().port();
        drop(free);
        let stop = AtomicBool::new(false);
        let url = url::Url::parse(&format!("http://127.0.0.1:{port}/onvif/device_service")).unwrap();
        let Err(e) = http_post(&url, "", "", "<x/>", Duration::from_secs(2), &stop) else { panic!("a closed port answered") };
        assert!(unreachable(&e), "{e:#}");
        // Errors from a device that answered are not.
        assert!(!unreachable(&anyhow!("SOAP fault: Sender not Authorized")));
        assert!(!unreachable(&anyhow::Error::new(std::io::Error::other("read failed")).context("read reply")));
        // For the events loop's warnings, only real answers count as the device answering.
        assert!(!device_answered(&e));
        assert!(!device_answered(&anyhow!("timed out waiting for 198.51.100.7").context("renew")));
        assert!(device_answered(&anyhow!("HTTP 401 unauthorized (check username/password)").context("subscribe")));
        assert!(device_answered(&anyhow!("SOAP fault: Sender not Authorized (HTTP 400)")));
        assert!(device_answered(&anyhow!("HTTP 503")));
        assert!(device_answered(&anyhow!("bad").context("invalid XML").context("pull")));
    }

    #[test]
    fn event_failures_are_quiet_for_ten_minutes_after_a_warning() {
        use FailKind::*;
        let t = Instant::now();
        let s = |secs| t + Duration::from_secs(secs);
        let mut w = WarnState::default();
        assert!(!w.failure_is_quiet(t, Network, false), "the first failure warns");
        assert!(w.quiet(s(30)) && w.failure_is_quiet(s(30), Network, false));
        assert!(w.failure_is_quiet(s(599), Network, false));
        assert!(!w.failure_is_quiet(s(600), Network, false), "a camera still off warns again after 10 minutes");
        // Plugged back in with another password: a new kind of failure warns at once.
        assert!(!w.failure_is_quiet(s(660), Answered, false));
        assert!(w.failure_is_quiet(s(700), Answered, false));
        // Alternating kinds (a drop, then a fault on subscribing again): each
        // kind still warns at most once in 10 minutes.
        assert!(w.failure_is_quiet(s(760), Network, false));
        assert!(w.failure_is_quiet(s(820), Answered, false));
        // Working steadily again (hours, perhaps), then off: warns at once.
        assert!(!w.failure_is_quiet(s(900), Answered, true));
        // Working briefly between failures (a camera on poor Wi-Fi) stays quiet.
        assert!(w.failure_is_quiet(s(960), Answered, false));
        assert!(!w.failure_is_quiet(s(970), Network, false), "the steady run cleared the network spell too");
        assert!(!w.quiet(s(970 + 600)));
    }

    #[test]
    fn password_digest_known_answer() {
        // Example from the WS-Security UsernameToken Profile 1.0 specification.
        let nonce = base64::engine::general_purpose::STANDARD.decode("LKqI6G/AikKCQrN0zqZFlg==").unwrap();
        assert_eq!(
            password_digest(&nonce, "2010-09-16T07:50:45Z", "userpassword"),
            "tuOSpGlFlIXsozq4HFNeeGeFLEI="
        );
    }

    #[test]
    fn security_header_contains_token() {
        let h = security_header("adm<in", "pw", b"0123456789abcdef", "2024-01-02T03:04:05Z");
        assert!(h.contains("<wsse:Username>adm&lt;in</wsse:Username>"));
        assert!(h.contains("PasswordDigest"));
        assert!(h.contains("<wsu:Created>2024-01-02T03:04:05Z</wsu:Created>"));
        assert!(roxmltree::Document::parse(&envelope(&h, "<tds:GetSystemDateAndTime/>")).is_ok());
    }

    #[test]
    fn envelopes_are_well_formed() {
        for b in [
            body_create_subscription(60),
            body_pull_messages(10, 10),
            body_renew(60),
            body_unsubscribe().to_string(),
            body_get_capabilities().to_string(),
            body_get_services().to_string(),
        ] {
            let x = envelope(&addressing_header(ACT_PULL, "http://h/x?a=1&b=2"), &b);
            roxmltree::Document::parse(&x).unwrap();
        }
        assert!(body_pull_messages(10, 10).contains("PT10S"));
    }

    #[test]
    fn renew_timing() {
        let ttl = Duration::from_secs(60);
        assert!(!needs_renew(Duration::from_secs(10), ttl));
        assert!(needs_renew(Duration::from_secs(30), ttl));
        assert!(needs_renew(Duration::from_secs(59), ttl));
    }

    const PREFIXED_STYLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://www.w3.org/2003/05/soap-envelope" xmlns:tt="http://www.onvif.org/ver10/schema" xmlns:wsnt="http://docs.oasis-open.org/wsn/b-2" xmlns:tev="http://www.onvif.org/ver10/events/wsdl" xmlns:tns1="http://www.onvif.org/ver10/topics">
<SOAP-ENV:Body><tev:PullMessagesResponse>
<tev:CurrentTime>2024-05-01T12:00:01Z</tev:CurrentTime><tev:TerminationTime>2024-05-01T12:01:01Z</tev:TerminationTime>
<wsnt:NotificationMessage>
<wsnt:Topic Dialect="http://www.onvif.org/ver10/tev/topicExpression/ConcreteSet">tns1:RuleEngine/CellMotionDetector/Motion</wsnt:Topic>
<wsnt:Message><tt:Message UtcTime="2024-05-01T12:00:00Z" PropertyOperation="Initialized">
<tt:Source><tt:SimpleItem Name="VideoSourceConfigurationToken" Value="000"/><tt:SimpleItem Name="VideoAnalyticsConfigurationToken" Value="000"/><tt:SimpleItem Name="Rule" Value="MyMotionDetectorRule"/></tt:Source>
<tt:Data><tt:SimpleItem Name="IsMotion" Value="true"/></tt:Data></tt:Message></wsnt:Message>
</wsnt:NotificationMessage>
<wsnt:NotificationMessage>
<wsnt:Topic Dialect="http://www.onvif.org/ver10/tev/topicExpression/ConcreteSet">tns1:RuleEngine/MyRuleDetector/PeopleDetect</wsnt:Topic>
<wsnt:Message><tt:Message UtcTime="2024-05-01T12:00:00Z" PropertyOperation="Initialized">
<tt:Source><tt:SimpleItem Name="Source" Value="000"/></tt:Source>
<tt:Data><tt:SimpleItem Name="State" Value="false"/></tt:Data></tt:Message></wsnt:Message>
</wsnt:NotificationMessage>
<wsnt:NotificationMessage>
<wsnt:Topic Dialect="http://www.onvif.org/ver10/tev/topicExpression/ConcreteSet">tns1:RuleEngine/MyRuleDetector/Visitor</wsnt:Topic>
<wsnt:Message><tt:Message UtcTime="2024-05-01T12:00:05Z" PropertyOperation="Changed">
<tt:Source><tt:SimpleItem Name="Source" Value="000"/></tt:Source>
<tt:Data><tt:SimpleItem Name="State" Value="true"/></tt:Data></tt:Message></wsnt:Message>
</wsnt:NotificationMessage>
</tev:PullMessagesResponse></SOAP-ENV:Body></SOAP-ENV:Envelope>"#;

    const DEFAULT_NS_STYLE: &str = r#"<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope"><s:Body>
<PullMessagesResponse xmlns="http://www.onvif.org/ver10/events/wsdl">
<CurrentTime>2024-05-01T12:00:01Z</CurrentTime>
<NotificationMessage xmlns="http://docs.oasis-open.org/wsn/b-2" xmlns:t="http://www.onvif.org/ver10/topics" xmlns:sch="http://www.onvif.org/ver10/schema">
<SubscriptionReference><Address>http://192.0.2.9/onvif/Subscription?Idx=1</Address></SubscriptionReference>
<Topic Dialect="http://www.onvif.org/ver10/tev/topicExpression/ConcreteSet">t:VideoSource/MotionAlarm</Topic>
<ProducerReference><Address>http://192.0.2.9/onvif/event</Address></ProducerReference>
<Message><sch:Message UtcTime="2024-05-01T12:00:03.250Z" PropertyOperation="Changed">
<sch:Source><sch:SimpleItem Name="Source" Value="VideoSource_1"/></sch:Source>
<sch:Data><sch:SimpleItem Name="State" Value="1"/></sch:Data></sch:Message></Message>
</NotificationMessage>
<NotificationMessage xmlns="http://docs.oasis-open.org/wsn/b-2" xmlns:t="http://www.onvif.org/ver10/topics" xmlns:sch="http://www.onvif.org/ver10/schema">
<Topic Dialect="x">t:RuleEngine/TpSmartEventDetector/IsVehicle</Topic>
<Message><sch:Message UtcTime="2024-05-01T12:00:04Z" PropertyOperation="Changed">
<sch:Source><sch:SimpleItem Name="VideoSourceToken" Value="1"/></sch:Source>
<sch:Data><sch:SimpleItem Name="IsVehicle" Value="false"/></sch:Data></sch:Message></Message>
</NotificationMessage>
<NotificationMessage xmlns="http://docs.oasis-open.org/wsn/b-2" xmlns:t="http://www.onvif.org/ver10/topics" xmlns:sch="http://www.onvif.org/ver10/schema">
<Topic Dialect="x">t:Device/Trigger/DigitalInput</Topic>
<Message><sch:Message UtcTime="2024-05-01T12:00:04Z"><sch:Data><sch:SimpleItem Name="LogicalState" Value="true"/></sch:Data></sch:Message></Message>
</NotificationMessage>
</PullMessagesResponse></s:Body></s:Envelope>"#;

    #[test]
    fn parses_prefixed_style() {
        let ev = parse_notifications(PREFIXED_STYLE).unwrap();
        assert_eq!(ev.len(), 3);
        assert_eq!(ev[0].kind, EventKind::Motion);
        assert!(ev[0].active && ev[0].initial);
        assert_eq!(ev[0].topic, "tns1:RuleEngine/CellMotionDetector/Motion");
        assert_eq!(ev[0].source, "000");
        assert_eq!(ev[0].utc_time.as_deref(), Some("2024-05-01T12:00:00Z"));
        assert_eq!(ev[1].kind, EventKind::Person);
        assert!(!ev[1].active);
        assert_eq!(ev[2].kind, EventKind::Visitor);
        assert!(ev[2].active && !ev[2].initial);
    }

    #[test]
    fn parses_default_namespace_style() {
        let ev = parse_notifications(DEFAULT_NS_STYLE).unwrap();
        assert_eq!(ev.len(), 3);
        assert_eq!(ev[0].kind, EventKind::Motion);
        assert!(ev[0].active);
        assert_eq!(ev[0].topic, "t:VideoSource/MotionAlarm");
        assert_eq!(ev[0].source, "VideoSource_1");
        assert_eq!(ev[1].kind, EventKind::Vehicle);
        assert!(!ev[1].active);
        assert_eq!(ev[2].kind, EventKind::Other("t:Device/Trigger/DigitalInput".into()));
        assert!(ev[2].active);
    }

    #[test]
    fn empty_pull_response() {
        let x = r#"<e:Envelope xmlns:e="http://www.w3.org/2003/05/soap-envelope"><e:Body><PullMessagesResponse/></e:Body></e:Envelope>"#;
        assert!(parse_notifications(x).unwrap().is_empty());
    }

    #[test]
    fn classify_topics() {
        assert_eq!(classify("tns1:RuleEngine/MyRuleDetector/DogCatDetect", "State"), EventKind::Animal);
        assert_eq!(classify("tns1:RuleEngine/MyRuleDetector/FaceDetect", "State"), EventKind::Person);
        assert_eq!(classify("tns1:Foo/Bar", "IsPeople"), EventKind::Person);
        assert_eq!(
            classify("tns1:RuleEngine/TamperDetector/Tamper", "IsTamper"),
            EventKind::Other("tns1:RuleEngine/TamperDetector/Tamper".into())
        );
    }

    #[test]
    fn parses_service_discovery() {
        let caps = r#"<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope"><env:Body><tds:GetCapabilitiesResponse xmlns:tds="a" xmlns:tt="b"><tds:Capabilities>
<tt:Device><tt:XAddr>http://10.0.0.5:8000/onvif/device_service</tt:XAddr></tt:Device>
<tt:Events><tt:XAddr>http://10.0.0.5:8000/onvif/event_service</tt:XAddr></tt:Events></tds:Capabilities></tds:GetCapabilitiesResponse></env:Body></env:Envelope>"#;
        assert_eq!(parse_events_xaddr(caps).as_deref(), Some("http://10.0.0.5:8000/onvif/event_service"));
        let svcs = r#"<e:Envelope xmlns:e="x"><e:Body><GetServicesResponse>
<Service><Namespace>http://www.onvif.org/ver10/device/wsdl</Namespace><XAddr>http://h/dev</XAddr></Service>
<Service><Namespace>http://www.onvif.org/ver10/events/wsdl</Namespace><XAddr>http://h/ev</XAddr></Service></GetServicesResponse></e:Body></e:Envelope>"#;
        assert_eq!(parse_events_xaddr(svcs).as_deref(), Some("http://h/ev"));
    }

    #[test]
    fn parses_subscription_time_and_fault() {
        let sub = r#"<e:Envelope xmlns:e="x"><e:Body><tev:CreatePullPointSubscriptionResponse xmlns:tev="t" xmlns:wsnt="w" xmlns:wsa5="a"><tev:SubscriptionReference><wsa5:Address>http://10.0.0.5:8000/onvif/Subscription?Idx=0</wsa5:Address></tev:SubscriptionReference></tev:CreatePullPointSubscriptionResponse></e:Body></e:Envelope>"#;
        assert_eq!(
            parse_subscription_address(sub).as_deref(),
            Some("http://10.0.0.5:8000/onvif/Subscription?Idx=0")
        );
        let t = r#"<e:Envelope xmlns:e="x"><e:Body><tds:GetSystemDateAndTimeResponse xmlns:tds="a" xmlns:tt="b"><tds:SystemDateAndTime><tt:UTCDateTime><tt:Time><tt:Hour>7</tt:Hour><tt:Minute>5</tt:Minute><tt:Second>9</tt:Second></tt:Time><tt:Date><tt:Year>2024</tt:Year><tt:Month>5</tt:Month><tt:Day>1</tt:Day></tt:Date></tt:UTCDateTime></tds:SystemDateAndTime></tds:GetSystemDateAndTimeResponse></e:Body></e:Envelope>"#;
        assert_eq!(parse_system_time(t).unwrap().to_rfc3339(), "2024-05-01T07:05:09+00:00");
        let f = r#"<e:Envelope xmlns:e="x"><e:Body><e:Fault><e:Code><e:Value>e:Sender</e:Value><e:Subcode><e:Value>ter:NotAuthorized</e:Value></e:Subcode></e:Code><e:Reason><e:Text xml:lang="en">Sender not authorized</e:Text></e:Reason></e:Fault></e:Body></e:Envelope>"#;
        let doc = roxmltree::Document::parse(f).unwrap();
        assert!(soap_fault(&doc, &[]).unwrap().contains("Sender not authorized"));
    }

    #[test]
    fn http_response_parsing() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        assert!(try_parse_response(&raw[..40], false).is_none());
        assert_eq!(try_parse_response(raw, false).unwrap().body, "hello world");
        let raw = b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 3\r\nWWW-Authenticate: Digest realm=\"r\", nonce=\"n\"\r\n\r\nabc";
        let r = try_parse_response(raw, false).unwrap();
        assert_eq!((r.status, r.body.as_str()), (401, "abc"));
        assert_eq!(r.www_authenticate.len(), 1);
    }

    #[test]
    fn http_digest_known_answer() {
        // RFC 2617 section 3.5 example.
        let ch = parse_digest_challenge(
            r#"Digest realm="testrealm@host.com", qop="auth,auth-int", nonce="dcd98b7102dd2f0e8b11d0f600bfb0c093", opaque="5ccc069c403ebaf9f0171e9517f40e41""#,
        )
        .unwrap();
        assert!(ch.qop_auth);
        let a = digest_authorization(&ch, "Mufasa", "Circle Of Life", "GET", "/dir/index.html", 1, "0a4f113b");
        assert!(a.contains("response=\"6629fae49393a05397450978507c4ef1\""), "{a}");
    }

    #[test]
    fn rtsp_host_extraction() {
        assert_eq!(
            host_from_rtsp_url("rtsp://admin:p%40ss@192.168.1.5:554/h264Preview_01_main").as_deref(),
            Some("192.168.1.5")
        );
        assert_eq!(host_from_rtsp_url("rtsp://cam.local/stream").as_deref(), Some("cam.local"));
        assert_eq!(host_from_rtsp_url("not a url"), None);
        assert_eq!(
            credentials_from_url("rtsp://admin:p%40ss@h/x"),
            Some(("admin".into(), "p@ss".into()))
        );
    }

    /// A camera that refuses the login is asked once with the Digest answer, not again: every
    /// extra try counts as a wrong password and cameras lock a login after a few.
    #[test]
    fn a_refused_digest_login_is_not_retried() {
        use std::io::Write;
        for (stale, want) in [("false", 2usize), ("true", 3)] {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = l.local_addr().unwrap().port();
            let seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let seen2 = seen.clone();
            std::thread::spawn(move || {
                for s in l.incoming() {
                    let Ok(mut s) = s else { return };
                    let _ = crate::test_ports::read_http_request(&mut s);
                    seen2.fetch_add(1, Ordering::SeqCst);
                    let _ = s.write_all(format!("HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Digest realm=\"r\", qop=\"auth\", nonce=\"n{}\", stale=\"{stale}\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", seen2.load(Ordering::SeqCst)).as_bytes());
                }
            });
            let creds = Credentials { host: "127.0.0.1".into(), port, username: "u".into(), password: "p".into() };
            let stop = AtomicBool::new(false);
            let mut c = Client::new(&creds, &stop);
            let e = c.call(&format!("http://127.0.0.1:{port}/onvif/device_service"), "", "<x/>", true, Duration::from_secs(5)).unwrap_err();
            assert!(format!("{e}").contains("401"), "{e}");
            assert_eq!(seen.load(Ordering::SeqCst), want, "stale={stale}");
        }
    }

    /// A long-lived client (the events session) whose camera rotates its nonce without
    /// `stale`: the next call takes the new challenge once, and a refusal after that is final.
    #[test]
    fn a_rotated_nonce_is_taken_on_a_later_call_but_a_refusal_is_not_repeated() {
        use std::io::Write;
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen2 = seen.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { return };
                let req = crate::test_ports::read_http_request(&mut s).0;
                let k = seen2.fetch_add(1, Ordering::SeqCst) + 1;
                // Requests 1 (no answer) -> 401 n1; 2 (answers n1) -> 200. Request 3 answers n1
                // again -> the camera has rotated: 401 n2 (not stale). Request 4 answers n2 -> 200.
                // After that every request is refused (wrong login) with a fresh nonce.
                let ok = (k == 2 && req.contains("nonce=\"n1\"")) || (k == 4 && req.contains("nonce=\"n2\""));
                let resp = if ok {
                    "HTTP/1.1 200 OK\r\nContent-Type: application/soap+xml\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
                } else {
                    let nonce = if k == 1 { "n1".to_string() } else { format!("n{}", k) };
                    let nonce = if k == 3 { "n2".to_string() } else { nonce };
                    format!("HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Digest realm=\"r\", qop=\"auth\", nonce=\"{nonce}\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                };
                let _ = s.write_all(resp.as_bytes());
            }
        });
        let creds = Credentials { host: "127.0.0.1".into(), port, username: "u".into(), password: "p".into() };
        let stop = AtomicBool::new(false);
        let mut c = Client::new(&creds, &stop);
        let url = format!("http://127.0.0.1:{port}/onvif/device_service");
        let _ = c.call(&url, "", "<x/>", true, Duration::from_secs(5));
        assert_eq!(seen.load(Ordering::SeqCst), 2, "first call: challenge then answer");
        let _ = c.call(&url, "", "<x/>", true, Duration::from_secs(5));
        assert_eq!(seen.load(Ordering::SeqCst), 4, "second call took the rotated nonce once");
        let e = c.call(&url, "", "<x/>", true, Duration::from_secs(5)).unwrap_err();
        assert!(format!("{e}").contains("401"), "{e}");
        assert_eq!(seen.load(Ordering::SeqCst), 6, "a refusal after the answer is not repeated");
    }

    #[test]
    fn scrubber_cuts_ws_security_in_any_spelling() {
        let h = security_header("echo-user-q7z", "pw", b"0123456789abcdef", "2024-01-02T03:04:05Z");
        let (_, digest, nonce) = security_header_parts("echo-user-q7z", "pw", b"0123456789abcdef", "2024-01-02T03:04:05Z");
        let leaks = |t: &str| ["echo-user-q7z", digest.as_str(), nonce.as_str(), "2024-01-02T03:04:05Z"].iter().any(|v| t.contains(v));
        for text in [
            format!("Sender not authorized {h}"),
            format!("Sender not authorized {}", xml_escape(&h)),
            format!("Sender not authorized {}", xml_escape(&xml_escape(&h))),
            format!("Sender not authorized {}", h.to_uppercase()),
            // Cut off part way: everything after the open tag goes.
            format!("Sender not authorized {}", &h[..h.len() / 2]),
            format!("Sender not authorized {}", &h[..20]),
            // Without the Security wrapper, other prefixes.
            "x <a:UsernameToken><a:Username>echo-user-q7z</a:Username></a:UsernameToken> y".to_string(),
            "<Password Type=\"t\">X</Password><Nonce>Y</Nonce> <Created>2024-01-02T03:04:05Z</Created>".to_string(),
        ] {
            let s = scrub_device_text(&text);
            assert!(!leaks(&s), "{s}");
            assert!(!s.to_ascii_lowercase().contains("wsse"), "{s}");
            assert!(s.chars().count() <= DEVICE_TEXT_MAX + 3, "{s}");
        }
        assert_eq!(scrub_device_text(&format!("Sender not authorized {h}")), "Sender not authorized");
        // Plain reasons pass, and long ones are cut.
        assert_eq!(scrub_device_text("  Sender\nnot <b>authorized</b> "), "Sender not authorized");
        assert_eq!(scrub_device_text("ter:NotAuthorized"), "ter:NotAuthorized");
        assert!(scrub_device_text(&"a".repeat(5000)).len() <= DEVICE_TEXT_MAX + 3);
        // Something only a header carries, outside any element: all of it goes.
        assert_eq!(scrub_device_text("bad token wsse:UsernameToken abc"), "(details removed)");
        // Values sent by this server are redacted wherever they stand.
        assert_eq!(redact_values("digest ABCDEF= ok", &["ABCDEF=", "x"]), "digest *** ok");
    }

    /// A camera that echoes the WS-Security header in its fault: the error (which
    /// goes to logs, the camera report, caches and API answers) holds none of it,
    /// and neither does any log line written meanwhile.
    #[test]
    fn a_fault_echoing_the_security_header_leaks_nothing() {
        for status in ["400 Bad Request", "500 Internal Server Error", "401 Unauthorized", "200 OK"] {
            let (port, sent) = echo_device::start(status);
            let creds = Credentials { host: "127.0.0.1".into(), port, username: echo_device::USER.into(), password: echo_device::PASS.into() };
            let stop = AtomicBool::new(false);
            let (e, logs) = echo_device::capture_logs(|| {
                let mut c = Client::new(&creds, &stop);
                c.sync_clock();
                c.call(&format!("http://127.0.0.1:{port}/onvif/device_service"), ACT_CREATE, "<tds:GetCapabilities/>", true, Duration::from_secs(5)).unwrap_err()
            });
            let text = format!("{e:#} / {e:?}");
            echo_device::assert_clean(&text, &sent);
            echo_device::assert_clean(&logs, &sent);
            if status != "401 Unauthorized" {
                assert!(text.contains("SOAP fault: Sender not Authorized"), "{text}");
            }
        }
    }

    /// The device helper itself does echo: a test against it means something.
    #[test]
    fn echo_device_really_echoes() {
        let req = envelope(&security_header(echo_device::USER, echo_device::PASS, b"0123456789abcdef", "2024-01-02T03:04:05Z"), "<x/>");
        let v = echo_device::values_in(&req);
        assert_eq!(v.len(), 4);
        let reply = echo_device::fault_for(&req, &v);
        for x in &v {
            assert!(reply.contains(x.as_str()), "{x}");
        }
        let doc = roxmltree::Document::parse(&reply).unwrap();
        let sent: Vec<&str> = v.iter().map(String::as_str).collect();
        let f = soap_fault(&doc, &sent).unwrap();
        assert!(v.iter().all(|x| !f.contains(x.as_str())), "{f}");
        assert!(f.starts_with("SOAP fault: Sender not Authorized"), "{f}");
        // The scrubber alone (no values to redact) still cuts every copy in markup:
        // only the bare repeat at the end is left for the redaction.
        let unredacted = soap_fault(&doc, &[]).unwrap();
        let before_bare = unredacted.split(" seen ").next().unwrap();
        assert!(v.iter().all(|x| !before_bare.contains(x.as_str())), "{unredacted}");
    }
}

/// A fake ONVIF device that echoes the request's WS-Security header back, as
/// some cameras do, for tests that prove none of it reaches an error, a log
/// line or a report.
#[cfg(test)]
pub(crate) mod echo_device {
    use std::io::Write;
    use std::sync::{Arc, Mutex};

    /// Sign-in the tests use (distinctive, so any echo of it is easy to find).
    pub(crate) const USER: &str = "echo-user-q7z";
    pub(crate) const PASS: &str = "echo-pass-k3w";

    /// Every Username, Password (digest), Nonce and Created value sent so far.
    pub(crate) type Sent = Arc<Mutex<Vec<String>>>;

    fn esc(s: &str) -> String {
        super::xml_escape(s)
    }

    /// The fault answer for a request: the request's own Security block in the
    /// Header and in the Detail, escaped (once and twice) in the reason and the
    /// subcode, and its sign-in values once more as bare text.
    pub(crate) fn fault_for(request: &str, values: &[String]) -> String {
        let sec = match (request.find("<wsse:Security"), request.find("</wsse:Security>")) {
            (Some(a), Some(b)) => request[a..b + "</wsse:Security>".len()].to_string(),
            _ => String::new(),
        };
        let bare = values.join(" ");
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
<SOAP-ENV:Envelope xmlns:SOAP-ENV=\"http://www.w3.org/2003/05/soap-envelope\" xmlns:wsse=\"{}\" xmlns:wsu=\"{}\" xmlns:ter=\"http://www.onvif.org/ver10/error\" xmlns:s=\"http://www.w3.org/2003/05/soap-envelope\">\
<SOAP-ENV:Header>{sec}</SOAP-ENV:Header><SOAP-ENV:Body><SOAP-ENV:Fault>\
<SOAP-ENV:Code><SOAP-ENV:Value>SOAP-ENV:Sender</SOAP-ENV:Value><SOAP-ENV:Subcode><SOAP-ENV:Value>ter:NotAuthorized {}</SOAP-ENV:Value></SOAP-ENV:Subcode></SOAP-ENV:Code>\
<SOAP-ENV:Reason><SOAP-ENV:Text xml:lang=\"en\">Sender not Authorized {} {} seen {}</SOAP-ENV:Text></SOAP-ENV:Reason>\
<SOAP-ENV:Detail>{sec}</SOAP-ENV:Detail></SOAP-ENV:Fault></SOAP-ENV:Body></SOAP-ENV:Envelope>",
            super::NS_WSSE,
            super::NS_WSU,
            esc(&sec),
            esc(&sec),
            esc(&esc(&sec)),
            esc(&bare),
        )
    }

    /// The sign-in values in a request's Security header.
    pub(crate) fn values_in(request: &str) -> Vec<String> {
        let Some(a) = request.find('<') else { return Vec::new() };
        let Ok(doc) = roxmltree::Document::parse(&request[a..]) else { return Vec::new() };
        ["Username", "Password", "Nonce", "Created"]
            .iter()
            .filter_map(|n| doc.descendants().find(|x| x.is_element() && x.tag_name().name() == *n).and_then(|x| x.text()).map(str::to_string))
            .collect()
    }

    /// Starts the device: every request gets `status` and the echoing fault.
    pub(crate) fn start(status: &'static str) -> (u16, Sent) {
        start_with(status, |_, _| None)
    }

    /// Like `start`, but a request `answer(request, port)` gives a Body for is
    /// answered 200 with it, the request's Security block echoed in the Header.
    pub(crate) fn start_with(status: &'static str, answer: impl Fn(&str, u16) -> Option<String> + Send + 'static) -> (u16, Sent) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let sent: Sent = Arc::default();
        let sent2 = sent.clone();
        std::thread::spawn(move || {
            for conn in l.incoming() {
                let Ok(mut s) = conn else { break };
                let (_, body) = crate::test_ports::read_http_request(&mut s);
                let req = String::from_utf8_lossy(&body).into_owned();
                let values = values_in(&req);
                sent2.lock().unwrap().extend(values.iter().cloned());
                let (st, reply) = match answer(&req, port) {
                    Some(b) => {
                        let sec = match (req.find("<wsse:Security"), req.find("</wsse:Security>")) {
                            (Some(a), Some(e)) => &req[a..e + "</wsse:Security>".len()],
                            _ => "",
                        };
                        ("200 OK", format!("<s:Envelope xmlns:s=\"http://www.w3.org/2003/05/soap-envelope\"><s:Header>{sec}</s:Header><s:Body>{b}</s:Body></s:Envelope>"))
                    }
                    None => (status, fault_for(&req, &values)),
                };
                let _ = write!(s, "HTTP/1.1 {st}\r\nContent-Type: application/soap+xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len());
            }
        });
        (port, sent)
    }

    /// Fails when `text` holds any sign-in value sent to the device, the
    /// password, or any piece of a WS-Security header.
    pub(crate) fn assert_clean(text: &str, sent: &Sent) {
        check(text, sent, true)
    }

    /// `assert_clean` for text that may name the user (what the admin typed).
    pub(crate) fn assert_clean_but_user(text: &str, sent: &Sent) {
        check(text, sent, false)
    }

    fn check(text: &str, sent: &Sent, user_too: bool) {
        let sent = sent.lock().unwrap();
        assert!(sent.iter().any(|v| v == USER), "the device saw no signed request");
        for v in sent.iter().map(String::as_str).chain([PASS]).filter(|v| user_too || *v != USER) {
            assert!(!text.contains(v), "{v:?} leaked into: {text}");
        }
        let lower = text.to_ascii_lowercase();
        for m in ["usernametoken", "passworddigest", "wsse", "security>", "nonce>", "created>", "password>"] {
            assert!(!lower.contains(m), "{m:?} leaked into: {text}");
        }
    }

    /// Log lines written (at any level) while `f` runs on this thread.
    pub(crate) fn capture_logs<T>(f: impl FnOnce() -> T) -> (T, String) {
        #[derive(Clone, Default)]
        struct W(Arc<Mutex<Vec<u8>>>);
        impl Write for W {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(b);
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let w = W::default();
        let w2 = w.clone();
        let sub = tracing_subscriber::fmt().with_max_level(tracing::Level::TRACE).with_ansi(false).with_writer(move || w2.clone()).finish();
        let r = tracing::subscriber::with_default(sub, f);
        let text = String::from_utf8_lossy(&w.0.lock().unwrap()).into_owned();
        (r, text)
    }
}
