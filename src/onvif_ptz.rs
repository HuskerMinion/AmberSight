//! ONVIF discovery, device inspection and PTZ control.
//!
//! * WS-Discovery: a multicast Probe finds ONVIF devices on the LAN
//!   ([`discover`]).
//! * Inspection: with credentials, a device is asked for its identity, its
//!   media profiles and the RTSP URI of every profile ([`inspect`]), from which
//!   a main and a sub stream are chosen ([`select_main_sub`]).
//! * PTZ: continuous / absolute moves, presets and optional preset tours
//!   against the camera's PTZ service.
//!
//! Everything here blocks; async callers wrap it in `spawn_blocking`. SOAP
//! transport, authentication and clock handling are shared with the events
//! client in [`crate::onvif`].

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use serde::Serialize;

use crate::config::CameraConfig;
use crate::onvif::{find_desc, find_text, local_children, text_of, xml_escape, Client, Credentials};

const NS_MEDIA: &str = "http://www.onvif.org/ver10/media/wsdl";
const NS_PTZ: &str = "http://www.onvif.org/ver20/ptz/wsdl";
const NS_SCHEMA: &str = "http://www.onvif.org/ver10/schema";
const CALL_TIMEOUT: Duration = Duration::from_secs(30);

// ---------------------------------------------------------------------------
// WS-Discovery
// ---------------------------------------------------------------------------

/// One device that answered a WS-Discovery probe.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DiscoveredDevice {
    /// WS-Discovery endpoint reference (usually `urn:uuid:...`).
    pub endpoint: String,
    /// Device service addresses (`http://ip:port/onvif/device_service`).
    pub xaddrs: Vec<String>,
    pub name: String,
    pub hardware: String,
    pub location: String,
    pub scopes: Vec<String>,
    pub types: Vec<String>,
    /// Host of the preferred address.
    pub ip: String,
}

fn scope_value(scopes: &[String], key: &str) -> String {
    let marker = format!("/{key}/");
    scopes
        .iter()
        .find_map(|s| {
            let i = s.find(&marker)?;
            let raw = &s[i + marker.len()..];
            Some(clean_text(&percent_encoding::percent_decode_str(raw).decode_utf8_lossy()))
        })
        .unwrap_or_default()
}

/// Text a device sent about itself, made safe to show, log and send on:
/// control characters dropped, at most 64 characters.
fn clean_text(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(64).collect::<String>().trim().to_string()
}

/// Most devices one scan keeps (a flood of fake answers stops here).
const MAX_DEVICES: usize = 512;

/// A device's answer, trusted only for the address it came from: its service
/// addresses must be on that host (a device cannot point the server, and the
/// logins Discovery tries, at another machine), and its address is the
/// sender's. None when no service address is on the sender.
fn from_sender(mut d: DiscoveredDevice, sender: std::net::IpAddr) -> Option<DiscoveredDevice> {
    let on_sender = |x: &String| host_of(x).and_then(|h| h.trim_matches(['[', ']']).parse::<std::net::IpAddr>().ok()) == Some(sender);
    d.xaddrs.retain(on_sender);
    if d.xaddrs.is_empty() || sender.is_loopback() || sender.is_unspecified() {
        return None;
    }
    d.ip = sender.to_string();
    Some(d)
}

/// Add the answers in one received message (from `sender`) to `found`.
fn take_answer(found: &mut Vec<DiscoveredDevice>, msg: &[u8], sender: SocketAddr) {
    for d in parse_probe_matches(&String::from_utf8_lossy(msg)) {
        let Some(d) = from_sender(d, sender.ip()) else { continue };
        if found.len() < MAX_DEVICES || found.iter().any(|x| x.endpoint == d.endpoint && !d.endpoint.is_empty()) {
            merge_device(found, d);
        }
    }
}

fn host_of(x: &str) -> Option<String> {
    url::Url::parse(x).ok().and_then(|u| u.host_str().map(str::to_string))
}

/// Pick the address most likely to be reachable: IPv4, not link-local.
fn preferred_xaddr(xaddrs: &[String]) -> Option<&String> {
    let score = |x: &String| -> u8 {
        match host_of(x) {
            Some(h) => match h.parse::<Ipv4Addr>() {
                Ok(ip) if !ip.is_link_local() => 0,
                Ok(_) => 1,
                Err(_) => 2,
            },
            None => 3,
        }
    };
    xaddrs.iter().min_by_key(|x| score(x))
}

/// Devices from a WS-Discovery `ProbeMatches` message.
pub fn parse_probe_matches(xml: &str) -> Vec<DiscoveredDevice> {
    let Ok(doc) = roxmltree::Document::parse(xml) else { return Vec::new() };
    let words = |n: roxmltree::Node, name: &str| -> Vec<String> {
        find_text(n, name).map(|t| t.split_whitespace().map(str::to_string).collect()).unwrap_or_default()
    };
    let mut out = Vec::new();
    for m in doc.descendants().filter(|n| n.is_element() && n.tag_name().name() == "ProbeMatch") {
        let endpoint = m
            .descendants()
            .find(|n| n.is_element() && n.tag_name().name() == "EndpointReference")
            .and_then(|e| find_text(e, "Address"))
            .unwrap_or_default();
        let xaddrs = words(m, "XAddrs");
        let scopes = words(m, "Scopes");
        if xaddrs.is_empty() {
            continue;
        }
        let ip = preferred_xaddr(&xaddrs).and_then(|x| host_of(x)).unwrap_or_default();
        out.push(DiscoveredDevice {
            endpoint,
            name: scope_value(&scopes, "name"),
            hardware: scope_value(&scopes, "hardware"),
            location: scope_value(&scopes, "location"),
            types: words(m, "Types"),
            xaddrs,
            scopes,
            ip,
        });
    }
    out
}

/// Merge `new` into `list`, deduplicating by endpoint address (or by the
/// first address when a device sends no endpoint).
fn merge_device(list: &mut Vec<DiscoveredDevice>, new: DiscoveredDevice) {
    let same = |d: &DiscoveredDevice| {
        if !new.endpoint.is_empty() {
            d.endpoint == new.endpoint
        } else {
            d.endpoint.is_empty() && d.xaddrs.first() == new.xaddrs.first()
        }
    };
    match list.iter_mut().find(|d| same(d)) {
        Some(d) => {
            for x in new.xaddrs {
                if !d.xaddrs.contains(&x) {
                    d.xaddrs.push(x);
                }
            }
            if d.name.is_empty() {
                d.name = new.name;
            }
            if d.hardware.is_empty() {
                d.hardware = new.hardware;
            }
            if d.location.is_empty() {
                d.location = new.location;
            }
            if let Some(p) = preferred_xaddr(&d.xaddrs).and_then(|x| host_of(x)) {
                d.ip = p;
            }
        }
        None => list.push(new),
    }
}

fn probe_message(types: &str) -> String {
    let id: String = crate::onvif::random_bytes::<16>().iter().map(|b| format!("{b:02x}")).collect();
    let uuid = format!("{}-{}-{}-{}-{}", &id[0..8], &id[8..12], &id[12..16], &id[16..20], &id[20..32]);
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
<e:Envelope xmlns:e=\"http://www.w3.org/2003/05/soap-envelope\" \
xmlns:w=\"http://schemas.xmlsoap.org/ws/2004/08/addressing\" \
xmlns:d=\"http://schemas.xmlsoap.org/ws/2005/04/discovery\" \
xmlns:dn=\"http://www.onvif.org/ver10/network/wsdl\" \
xmlns:tds=\"http://www.onvif.org/ver10/device/wsdl\">\
<e:Header><w:MessageID>uuid:{uuid}</w:MessageID>\
<w:To e:mustUnderstand=\"true\">urn:schemas-xmlsoap-org:ws:2005:04:discovery</w:To>\
<w:Action e:mustUnderstand=\"true\">http://schemas.xmlsoap.org/ws/2005/04/discovery/Probe</w:Action></e:Header>\
<e:Body><d:Probe><d:Types>{types}</d:Types></d:Probe></e:Body></e:Envelope>"
    )
}

/// IPv4 addresses of the up, multicast-capable, non-loopback interfaces.
#[cfg(target_os = "linux")]
fn local_ipv4s() -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    // SAFETY: getifaddrs fills a linked list that is only read and then freed.
    unsafe {
        let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut head) != 0 {
            return out;
        }
        let mut cur = head;
        while !cur.is_null() {
            let i = &*cur;
            let flags = i.ifa_flags as i32;
            if !i.ifa_addr.is_null()
                && (*i.ifa_addr).sa_family as i32 == libc::AF_INET
                && flags & libc::IFF_UP != 0
                && flags & libc::IFF_MULTICAST != 0
                && flags & libc::IFF_LOOPBACK == 0
            {
                let sin = &*(i.ifa_addr as *const libc::sockaddr_in);
                let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                if !out.contains(&ip) {
                    out.push(ip);
                }
            }
            cur = i.ifa_next;
        }
        libc::freeifaddrs(head);
    }
    out
}

#[cfg(not(target_os = "linux"))]
fn local_ipv4s() -> Vec<Ipv4Addr> {
    // The address this machine uses to reach the LAN. Probing through it
    // keeps multicast off virtual adapters (WSL, VPN, Hyper-V) that the
    // system might otherwise pick.
    let s = UdpSocket::bind("0.0.0.0:0");
    match s.and_then(|s| s.connect("192.0.2.1:9").map(|_| s)).and_then(|s| s.local_addr()) {
        Ok(SocketAddr::V4(a)) if !a.ip().is_unspecified() => vec![*a.ip()],
        _ => Vec::new(),
    }
}

/// A UDP socket whose multicast traffic leaves through the interface owning `ip`.
fn probe_socket(ip: Option<Ipv4Addr>) -> Result<UdpSocket> {
    let bind = ip.unwrap_or(Ipv4Addr::UNSPECIFIED);
    let s = UdpSocket::bind(SocketAddrV4::new(bind, 0))?;
    s.set_read_timeout(Some(Duration::from_millis(100)))?;
    s.set_multicast_ttl_v4(4)?;
    if let Some(ip) = ip {
        socket2::SockRef::from(&s)
            .set_multicast_if_v4(&ip)
            .map_err(|e| anyhow!("IP_MULTICAST_IF failed for {ip}: {e}"))?;
    }
    Ok(s)
}

/// Probe the LAN for ONVIF devices and collect answers for `wait`.
pub fn discover(wait: Duration) -> Vec<DiscoveredDevice> {
    let group = SocketAddr::from((Ipv4Addr::new(239, 255, 255, 250), 3702));
    let mut sockets = Vec::new();
    for ip in std::iter::once(None).chain(local_ipv4s().into_iter().map(Some)) {
        match probe_socket(ip) {
            Ok(s) => sockets.push(s),
            Err(e) => tracing::debug!("discovery socket {ip:?}: {e:#}"),
        }
    }
    let probes = [probe_message("dn:NetworkVideoTransmitter"), probe_message("tds:Device")];
    for s in &sockets {
        for p in &probes {
            let _ = s.send_to(p.as_bytes(), group);
        }
    }
    let deadline = Instant::now() + wait;
    let mut found: Vec<DiscoveredDevice> = Vec::new();
    let mut buf = vec![0u8; 65536];
    while Instant::now() < deadline {
        for s in &sockets {
            if let Ok((n, from)) = s.recv_from(&mut buf) {
                take_answer(&mut found, &buf[..n], from);
            }
        }
    }
    found.sort_by(|a, b| a.ip.cmp(&b.ip));
    found
}

/// Hosts of an IPv4 range in CIDR form ("192.168.1.0/24"), at most 1024,
/// network and broadcast addresses excluded for /30 and larger.
pub fn parse_subnet(cidr: &str) -> Result<Vec<Ipv4Addr>> {
    let (ip, bits) = cidr.trim().split_once('/').unwrap_or((cidr.trim(), "32"));
    let ip: Ipv4Addr = ip.parse().map_err(|_| anyhow!("bad address in '{cidr}'"))?;
    let bits: u32 = bits.parse().map_err(|_| anyhow!("bad prefix length in '{cidr}'"))?;
    if !(22..=32).contains(&bits) {
        bail!("use a range of at most 1024 addresses (/22 to /32)");
    }
    let mask = if bits == 0 { 0 } else { u32::MAX << (32 - bits) };
    let net = u32::from(ip) & mask;
    let size = 1u32 << (32 - bits);
    let (first, last) = if size >= 4 { (net + 1, net + size - 2) } else { (net, net + size - 1) };
    Ok((first..=last).map(Ipv4Addr::from).collect())
}

/// Most addresses one scan checks (four /22s, or sixteen /24s).
pub const MAX_SCAN_HOSTS: usize = 4096;

/// Several ranges separated by commas, semicolons or spaces
/// ("192.168.1.0/24, 10.0.20.0/24"): their hosts, each once.
pub fn parse_subnets(list: &str) -> Result<Vec<Ipv4Addr>> {
    let mut out: Vec<Ipv4Addr> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for part in split_ranges(list) {
        for h in parse_subnet(&part)? {
            if seen.insert(h) {
                out.push(h);
            }
        }
        if out.len() > MAX_SCAN_HOSTS {
            bail!("too many addresses: scan at most {MAX_SCAN_HOSTS} at once (sixteen /24 ranges)");
        }
    }
    Ok(out)
}

/// The ranges of a list as typed, trimmed (empty parts dropped).
pub fn split_ranges(list: &str) -> Vec<String> {
    list.split(|c: char| c == ',' || c == ';' || c.is_whitespace()).map(str::trim).filter(|p| !p.is_empty()).map(String::from).collect()
}

/// A host that accepts RTSP connections but did not answer ONVIF discovery.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct RtspHost {
    pub ip: String,
    pub port: u16,
}

/// Probe each host directly (unicast WS-Discovery to port 3702): finds
/// ONVIF cameras on other subnets, where multicast discovery cannot reach.
/// Hosts that do not answer ONVIF but accept RTSP (port 554) are listed too.
pub fn discover_hosts(hosts: &[Ipv4Addr], wait: Duration) -> (Vec<DiscoveredDevice>, Vec<RtspHost>) {
    let mut found: Vec<DiscoveredDevice> = Vec::new();
    let Ok(sock) = UdpSocket::bind("0.0.0.0:0") else { return (found, Vec::new()) };
    let _ = sock.set_read_timeout(Some(Duration::from_millis(50)));
    let probes = [probe_message("dn:NetworkVideoTransmitter"), probe_message("tds:Device")];
    let mut buf = vec![0u8; 65536];
    let mut drain = |found: &mut Vec<DiscoveredDevice>| {
        while let Ok((n, from)) = sock.recv_from(&mut buf) {
            take_answer(found, &buf[..n], from);
        }
    };
    for (i, ip) in hosts.iter().enumerate() {
        for p in &probes {
            let _ = sock.send_to(p.as_bytes(), SocketAddrV4::new(*ip, 3702));
        }
        // Pace the sweep a little and read answers as they arrive.
        if i % 32 == 31 {
            drain(&mut found);
        }
    }
    let deadline = Instant::now() + wait;
    while Instant::now() < deadline {
        drain(&mut found);
    }
    // RTSP-only devices (no ONVIF answer), checked in parallel.
    let onvif: std::collections::HashSet<String> = found.iter().map(|d| d.ip.clone()).collect();
    let rest: Vec<Ipv4Addr> = hosts.iter().copied().filter(|h| !onvif.contains(&h.to_string())).collect();
    let rtsp = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|sc| {
        for chunk in rest.chunks(64) {
            let rtsp = &rtsp;
            sc.spawn(move || {
                for ip in chunk {
                    let addr = SocketAddr::from((*ip, 554));
                    if std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(400)).is_ok() {
                        rtsp.lock().unwrap().push(RtspHost { ip: ip.to_string(), port: 554 });
                    }
                }
            });
        }
    });
    let mut rtsp = rtsp.into_inner().unwrap();
    rtsp.sort_by_key(|h| h.ip.parse::<Ipv4Addr>().ok());
    found.sort_by_key(|d| d.ip.parse::<Ipv4Addr>().ok());
    (found, rtsp)
}

// ---------------------------------------------------------------------------
// Device inspection
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct DeviceInfo {
    pub manufacturer: String,
    pub model: String,
    pub firmware: String,
    pub serial: String,
    pub hardware_id: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct StreamProfile {
    pub name: String,
    pub token: String,
    pub width: u32,
    pub height: u32,
    pub encoding: String,
    pub has_ptz: bool,
    /// RTSP URI without credentials.
    pub uri: Option<String>,
    /// Video source the profile encodes (one per physical camera / channel).
    #[serde(default)]
    pub source: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Inspection {
    pub info: DeviceInfo,
    pub media_xaddr: Option<String>,
    pub ptz_xaddr: Option<String>,
    pub profiles: Vec<StreamProfile>,
    /// Indexes into `profiles`.
    pub main: Option<usize>,
    pub sub: Option<usize>,
    /// Camera config to POST to `/api/cameras` (add the password first):
    /// the first channel. Multi-channel devices (hubs, recorders, dual-lens
    /// cameras) have one entry per channel in `cameras`.
    pub suggested: serde_json::Value,
    pub cameras: Vec<serde_json::Value>,
}

fn soap_ns(prefix: &str, ns: &str) -> String {
    format!("xmlns:{prefix}=\"{ns}\"")
}

fn body_get_all_capabilities() -> &'static str {
    "<tds:GetCapabilities><tds:Category>All</tds:Category></tds:GetCapabilities>"
}

fn body_get_profiles() -> String {
    format!("<trt:GetProfiles {}/>", soap_ns("trt", NS_MEDIA))
}

fn body_get_stream_uri(token: &str) -> String {
    format!(
        "<trt:GetStreamUri {} {}><trt:StreamSetup><tt:Stream>RTP-Unicast</tt:Stream>\
<tt:Transport><tt:Protocol>RTSP</tt:Protocol></tt:Transport></trt:StreamSetup>\
<trt:ProfileToken>{}</trt:ProfileToken></trt:GetStreamUri>",
        soap_ns("trt", NS_MEDIA),
        soap_ns("tt", NS_SCHEMA),
        xml_escape(token)
    )
}

pub fn parse_device_information(xml: &str) -> Option<DeviceInfo> {
    let doc = roxmltree::Document::parse(xml).ok()?;
    let r = find_desc(&doc, "GetDeviceInformationResponse")?;
    let f = |n: &str| find_text(r, n).unwrap_or_default();
    Some(DeviceInfo {
        manufacturer: f("Manufacturer"),
        model: f("Model"),
        firmware: f("FirmwareVersion"),
        serial: f("SerialNumber"),
        hardware_id: f("HardwareId"),
    })
}

/// Address of a service (`"Media"`, `"PTZ"`) from a GetCapabilities or
/// GetServices response. `ns_suffix` is the tail of the service namespace
/// used by GetServices (e.g. `/media/wsdl`).
pub fn parse_service_xaddr(xml: &str, capability: &str, ns_suffix: &str) -> Option<String> {
    let doc = roxmltree::Document::parse(xml).ok()?;
    if let Some(c) = doc.descendants().find(|n| n.is_element() && n.tag_name().name() == capability) {
        if let Some(x) = local_children(c, "XAddr").next() {
            let t = text_of(x);
            if !t.is_empty() {
                return Some(t);
            }
        }
    }
    for svc in doc.descendants().filter(|n| n.is_element() && n.tag_name().name() == "Service") {
        let ns = local_children(svc, "Namespace").next().map(text_of).unwrap_or_default();
        if ns.ends_with(ns_suffix) {
            if let Some(x) = local_children(svc, "XAddr").next() {
                return Some(text_of(x));
            }
        }
    }
    None
}

/// Media profiles from a GetProfilesResponse (no stream URIs yet).
pub fn parse_profiles(xml: &str) -> Vec<StreamProfile> {
    let Ok(doc) = roxmltree::Document::parse(xml) else { return Vec::new() };
    let mut out = Vec::new();
    for p in doc.descendants().filter(|n| n.is_element() && n.tag_name().name() == "Profiles") {
        let Some(token) = p.attribute("token") else { continue };
        let name = local_children(p, "Name").next().map(text_of).unwrap_or_default();
        let venc = local_children(p, "VideoEncoderConfiguration").next();
        let encoding = venc.and_then(|v| local_children(v, "Encoding").next()).map(text_of).unwrap_or_default();
        let res = venc.and_then(|v| local_children(v, "Resolution").next());
        let dim = |n: &str| res.and_then(|r| find_text(r, n)).and_then(|t| t.parse().ok()).unwrap_or(0);
        out.push(StreamProfile {
            name,
            token: token.to_string(),
            width: dim("Width"),
            height: dim("Height"),
            encoding,
            has_ptz: local_children(p, "PTZConfiguration").next().is_some(),
            uri: None,
            source: local_children(p, "VideoSourceConfiguration")
                .next()
                .and_then(|v| local_children(v, "SourceToken").next())
                .map(text_of)
                .filter(|t| !t.is_empty()),
        });
    }
    out
}

/// The `Uri` of a GetStreamUriResponse.
pub fn parse_stream_uri(xml: &str) -> Option<String> {
    let doc = roxmltree::Document::parse(xml).ok()?;
    let r = find_desc(&doc, "MediaUri")?;
    find_text(r, "Uri").filter(|u| !u.is_empty())
}

/// Drop `user:pass@` from a URI, and point it at `host` when the device
/// advertised a different (often internal) address. None for what cannot be
/// read and for any other kind of address than a network stream: what a device
/// says here goes to the stream reader, and it must not name a local file.
pub fn clean_stream_uri(uri: &str, host: &str) -> Option<String> {
    let mut u = url::Url::parse(uri).ok()?;
    if !matches!(u.scheme(), "rtsp" | "rtsps" | "http" | "https") {
        return None;
    }
    let _ = u.set_username("");
    let _ = u.set_password(None);
    if u.host_str() != Some(host) {
        let _ = u.set_host(Some(host));
    }
    Some(u.to_string())
}

/// Choose the main (highest resolution) and sub (lowest resolution) profiles
/// among those with a stream URI. Video formats beat JPEG; a sub is only
/// returned when it is genuinely smaller than the main.
pub fn select_main_sub(profiles: &[StreamProfile]) -> (Option<usize>, Option<usize>) {
    let is_jpeg = |p: &StreamProfile| p.encoding.to_ascii_lowercase().contains("jpeg");
    let mut cands: Vec<usize> =
        (0..profiles.len()).filter(|&i| profiles[i].uri.is_some() && !is_jpeg(&profiles[i])).collect();
    if cands.is_empty() {
        cands = (0..profiles.len()).filter(|&i| profiles[i].uri.is_some()).collect();
    }
    let px = |i: usize| u64::from(profiles[i].width) * u64::from(profiles[i].height);
    // First of the largest / smallest, so ties keep the camera's own order.
    let main = cands.iter().copied().fold(None, |best: Option<usize>, i| match best {
        Some(b) if px(b) >= px(i) => Some(b),
        _ => Some(i),
    });
    let Some(main) = main else { return (None, None) };
    let sub = cands.iter().copied().fold(None, |best: Option<usize>, i| match best {
        Some(b) if px(b) <= px(i) => Some(b),
        _ => Some(i),
    });
    let sub = sub.filter(|&s| s != main && px(s) < px(main));
    (Some(main), sub)
}

/// Group profiles into channels: by video source when the device reports
/// it, else by stream address with "main"/"sub" removed (so a hub's
/// Preview_02_main pairs with Preview_02_sub, not with another channel).
pub fn channel_groups(profiles: &[StreamProfile]) -> Vec<Vec<usize>> {
    let key = |p: &StreamProfile| -> String {
        if let Some(s) = &p.source {
            return format!("src:{s}");
        }
        let u = p.uri.clone().unwrap_or_default().to_ascii_lowercase();
        format!("uri:{}", u.replace("main", "").replace("sub", ""))
    };
    let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
    for (i, p) in profiles.iter().enumerate() {
        let k = key(p);
        match groups.iter_mut().find(|(g, _)| *g == k) {
            Some((_, v)) => v.push(i),
            None => groups.push((k, vec![i])),
        }
    }
    groups.into_iter().map(|(_, v)| v).collect()
}

/// Main/sub per channel, as indexes into `profiles`.
pub fn channels(profiles: &[StreamProfile]) -> Vec<(Option<usize>, Option<usize>)> {
    channel_groups(profiles)
        .into_iter()
        .map(|g| {
            let subset: Vec<StreamProfile> = g.iter().map(|&i| profiles[i].clone()).collect();
            let (m, s) = select_main_sub(&subset);
            (m.map(|k| g[k]), s.map(|k| g[k]))
        })
        .filter(|(m, _)| m.is_some())
        .collect()
}

/// A ready-to-use camera configuration (no password).
fn suggested_camera(
    info: &DeviceInfo,
    host: &str,
    port: u16,
    username: &str,
    profiles: &[StreamProfile],
    main: Option<usize>,
    sub: Option<usize>,
) -> serde_json::Value {
    let name = if !info.model.is_empty() { info.model.clone() } else { host.to_string() };
    let mut v = serde_json::json!({
        "name": name,
        "url": main.and_then(|i| profiles[i].uri.clone()).unwrap_or_default(),
        "onvif_port": port,
        "username": username,
    });
    if let Some(s) = sub.and_then(|i| profiles[i].uri.clone()) {
        v["sub_url"] = s.into();
    }
    v
}

fn creds_for(xaddr: &str, username: &str, password: &str) -> Result<(Credentials, url::Url)> {
    let u = url::Url::parse(xaddr).with_context(|| format!("bad address {xaddr}"))?;
    if u.scheme() != "http" {
        bail!("only http:// ONVIF addresses are supported");
    }
    let host = u
        .host_str()
        .ok_or_else(|| anyhow!("address has no host"))?
        .trim_matches(|c| c == '[' || c == ']')
        .to_string();
    let port = u.port_or_known_default().unwrap_or(80);
    Ok((Credentials { host, port, username: username.to_string(), password: password.to_string() }, u))
}

/// Service address from GetCapabilities, falling back to GetServices.
/// The address of one of the device's services: None when the device
/// answered without it; an error when the network failed both questions
/// (off, unreachable, no answer in time), so a PTZ camera that was off is not
/// remembered as having no PTZ, or when the device refused the sign-in and
/// gave no list at all (a wrong password: the refusal is passed on, so the
/// camera is asked again hours later, not taken for one without PTZ). The
/// first refusal ends the asking: the other question carries the same login,
/// and each refused one counts toward the camera's lockout.
fn service_xaddr(c: &mut Client, dev_url: &str, capability: &str, ns_suffix: &str) -> Result<Option<String>> {
    let bodies = [
        body_get_all_capabilities(),
        "<tds:GetServices><tds:IncludeCapability>false</tds:IncludeCapability></tds:GetServices>",
    ];
    let mut answered = false;
    let mut listed = false;
    let mut last = None;
    let mut refused = None;
    for body in bodies {
        match c.call(dev_url, "", body, true, CALL_TIMEOUT) {
            Ok(xml) => {
                answered = true;
                listed = true;
                if let Some(x) = parse_service_xaddr(&xml, capability, ns_suffix) {
                    return Ok(Some(c.fix_host(&x)));
                }
            }
            Err(e) if crate::onvif::sign_in_refused(&e) => {
                answered = true;
                refused = Some(e);
                break;
            }
            Err(e) if crate::onvif::device_answered(&e) => answered = true,
            Err(e) => last = Some(e),
        }
    }
    match (refused, last) {
        (Some(e), _) if !listed => Err(e.context(format!("asking for the {capability} service"))),
        (_, Some(e)) if !answered => Err(e.context(format!("asking for the {capability} service"))),
        _ => Ok(None),
    }
}

/// Ask a device who it is and what it streams. Takes tens of seconds on slow
/// cameras (one call per profile).
pub fn inspect(xaddr: &str, username: &str, password: &str) -> Result<Inspection> {
    let (creds, url) = creds_for(xaddr, username, password)?;
    let stop = AtomicBool::new(false);
    let mut c = Client::new(&creds, &stop);
    c.sync_clock();
    let dev_url = url.to_string();
    let info_xml = c
        .call(&dev_url, "", "<tds:GetDeviceInformation/>", true, CALL_TIMEOUT)
        .context("GetDeviceInformation")?;
    let info = parse_device_information(&info_xml).unwrap_or_default();
    let media = service_xaddr(&mut c, &dev_url, "Media", "/media/wsdl").ok().flatten();
    let ptz = service_xaddr(&mut c, &dev_url, "PTZ", "/ptz/wsdl").ok().flatten();
    let media_url = media
        .clone()
        .unwrap_or_else(|| format!("http://{}:{}/onvif/media_service", creds.host, creds.port));
    let xml = c.call(&media_url, "", &body_get_profiles(), true, CALL_TIMEOUT).context("GetProfiles")?;
    let mut profiles = parse_profiles(&xml);
    for p in &mut profiles {
        match c.call(&media_url, "", &body_get_stream_uri(&p.token), true, CALL_TIMEOUT) {
            Ok(xml) => p.uri = parse_stream_uri(&xml).and_then(|u| clean_stream_uri(&u, &creds.host)),
            Err(e) => tracing::debug!("GetStreamUri {}: {e:#}", p.token),
        }
    }
    let chans = channels(&profiles);
    let mut cameras: Vec<serde_json::Value> = chans
        .iter()
        .map(|(m, s)| suggested_camera(&info, &creds.host, creds.port, username, &profiles, *m, *s))
        .collect();
    if cameras.len() > 1 {
        for (n, c) in cameras.iter_mut().enumerate() {
            let base = c["name"].as_str().unwrap_or("Camera").to_string();
            c["name"] = format!("{base} channel {}", n + 1).into();
        }
    }
    // A single-channel Reolink that answers on Reolink's own port: Auto
    // (Baichuan first, RTSP as the backup). Only a TCP connect, no sign-in.
    // Hubs and recorders (several channels) are left on RTSP: some of their
    // channels may be battery cameras.
    if let [cam] = cameras.as_mut_slice() {
        let url = cam["url"].as_str().unwrap_or_default().to_string();
        let open = || {
            use std::net::ToSocketAddrs;
            (creds.host.as_str(), crate::ingest::baichuan::transport::TCP_PORT)
                .to_socket_addrs()
                .ok()
                .and_then(|mut a| a.next())
                .is_some_and(|a| std::net::TcpStream::connect_timeout(&a, Duration::from_millis(1500)).is_ok())
        };
        if suggest_auto(&info.manufacturer, &url) && open() {
            cam["connect"] = "auto".into();
        }
    }
    let (main, sub) = chans.first().copied().unwrap_or((None, None));
    let suggested = cameras.first().cloned().unwrap_or_else(|| suggested_camera(&info, &creds.host, creds.port, username, &profiles, None, None));
    Ok(Inspection { info, media_xaddr: media, ptz_xaddr: ptz, profiles, main, sub, suggested, cameras })
}

/// Whether a found camera (one channel) gets `connect = "auto"` when it
/// answers on port 9000: a Reolink with an RTSP address.
fn suggest_auto(manufacturer: &str, url: &str) -> bool {
    manufacturer.to_ascii_lowercase().contains("reolink") && url.to_ascii_lowercase().starts_with("rtsp://")
}

/// Render a suggested camera as a `[[cameras]]` TOML block.
pub fn toml_block(suggested: &serde_json::Value, name: &str) -> String {
    let s = |k: &str| suggested.get(k).and_then(|v| v.as_str()).unwrap_or("");
    let q = |v: &str| serde_json::to_string(v).unwrap_or_else(|_| "\"\"".into());
    let mut out = String::from("[[cameras]]\n");
    out.push_str(&format!("name = {}\n", q(if name.is_empty() { s("name") } else { name })));
    out.push_str(&format!("url = {}\n", q(s("url"))));
    if !s("sub_url").is_empty() {
        out.push_str(&format!("sub_url = {}\n", q(s("sub_url"))));
    }
    if let Some(p) = suggested.get("onvif_port").and_then(|v| v.as_u64()) {
        out.push_str(&format!("onvif_port = {p}\n"));
    }
    if !s("username").is_empty() {
        out.push_str(&format!("username = {}\npassword = \"CHANGE_ME\"\n", q(s("username"))));
    }
    out
}

// ---------------------------------------------------------------------------
// PTZ
// ---------------------------------------------------------------------------

/// The camera has no PTZ service or no PTZ-capable media profile.
#[derive(Debug)]
pub struct NoPtz(pub String);

impl std::fmt::Display for NoPtz {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NoPtz {}

/// Where and how to reach a camera's ONVIF services.
#[derive(Debug, Clone)]
pub struct PtzTarget {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    /// The port was found by the search only because it said 401 (no SOAP
    /// answer): it may be a web page with a password, not ONVIF, so a refused
    /// sign-in there means no PTZ, not a wrong password.
    pub port_unsure: bool,
}

/// Build a target from a camera's config: URL host + `onvif_port`, with the
/// camera's credentials (falling back to those in the URL).
pub fn target_from_config(cfg: &CameraConfig) -> Result<PtzTarget> {
    let port = cfg.onvif_port.ok_or_else(|| anyhow!("camera has no onvif_port configured"))?;
    let host = crate::onvif::host_from_rtsp_url(&cfg.url).ok_or_else(|| anyhow!("camera url has no host"))?;
    let (mut username, mut password) = (cfg.username.clone(), cfg.password.clone());
    if username.is_empty() {
        if let Some((u, p)) = crate::onvif::credentials_from_url(&cfg.url) {
            username = u;
            password = p;
        }
    }
    Ok(PtzTarget { host, port, username, password, port_unsure: false })
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Preset {
    pub token: String,
    pub name: String,
}

pub fn parse_presets(xml: &str) -> Vec<Preset> {
    let Ok(doc) = roxmltree::Document::parse(xml) else { return Vec::new() };
    doc.descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "Preset")
        .filter_map(|p| {
            let token = p.attribute("token")?.to_string();
            let name = local_children(p, "Name").next().map(text_of).unwrap_or_default();
            Some(Preset { name: if name.is_empty() { token.clone() } else { name }, token })
        })
        .collect()
}

fn clamp_unit(v: f64) -> f64 {
    if v.is_finite() {
        v.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

#[cfg(test)]
fn body_continuous_move(token: &str, pan: f64, tilt: f64, zoom: f64, timeout: Option<Duration>) -> String {
    body_continuous(token, pan, tilt, Some(zoom), timeout)
}

/// ContinuousMove with the Zoom velocity left out when `zoom` is `None`.
fn body_continuous(token: &str, pan: f64, tilt: f64, zoom: Option<f64>, timeout: Option<Duration>) -> String {
    let timeout = timeout
        .map(|t| format!("<tptz:Timeout>PT{:.1}S</tptz:Timeout>", t.as_secs_f64()))
        .unwrap_or_default();
    let zoom = zoom.map(|z| format!("<tt:Zoom x=\"{:.3}\"/>", clamp_unit(z))).unwrap_or_default();
    format!(
        "<tptz:ContinuousMove {} {}><tptz:ProfileToken>{}</tptz:ProfileToken><tptz:Velocity>\
<tt:PanTilt x=\"{:.3}\" y=\"{:.3}\"/>{zoom}</tptz:Velocity>{timeout}</tptz:ContinuousMove>",
        soap_ns("tptz", NS_PTZ),
        soap_ns("tt", NS_SCHEMA),
        xml_escape(token),
        clamp_unit(pan),
        clamp_unit(tilt),
    )
}

pub fn body_absolute_move(token: &str, pan: f64, tilt: f64, zoom: f64) -> String {
    format!(
        "<tptz:AbsoluteMove {} {}><tptz:ProfileToken>{}</tptz:ProfileToken><tptz:Position>\
<tt:PanTilt x=\"{:.3}\" y=\"{:.3}\"/><tt:Zoom x=\"{:.3}\"/></tptz:Position></tptz:AbsoluteMove>",
        soap_ns("tptz", NS_PTZ),
        soap_ns("tt", NS_SCHEMA),
        xml_escape(token),
        clamp_unit(pan),
        clamp_unit(tilt),
        clamp_unit(zoom),
    )
}

pub fn body_stop(token: &str) -> String {
    format!(
        "<tptz:Stop {}><tptz:ProfileToken>{}</tptz:ProfileToken><tptz:PanTilt>true</tptz:PanTilt><tptz:Zoom>true</tptz:Zoom></tptz:Stop>",
        soap_ns("tptz", NS_PTZ),
        xml_escape(token)
    )
}

pub fn body_get_presets(token: &str) -> String {
    format!(
        "<tptz:GetPresets {}><tptz:ProfileToken>{}</tptz:ProfileToken></tptz:GetPresets>",
        soap_ns("tptz", NS_PTZ),
        xml_escape(token)
    )
}

pub fn body_goto_preset(token: &str, preset: &str) -> String {
    format!(
        "<tptz:GotoPreset {}><tptz:ProfileToken>{}</tptz:ProfileToken><tptz:PresetToken>{}</tptz:PresetToken></tptz:GotoPreset>",
        soap_ns("tptz", NS_PTZ),
        xml_escape(token),
        xml_escape(preset)
    )
}

pub fn body_set_preset(token: &str, name: &str) -> String {
    format!(
        "<tptz:SetPreset {}><tptz:ProfileToken>{}</tptz:ProfileToken><tptz:PresetName>{}</tptz:PresetName></tptz:SetPreset>",
        soap_ns("tptz", NS_PTZ),
        xml_escape(token),
        xml_escape(name)
    )
}

pub fn body_remove_preset(token: &str, preset: &str) -> String {
    format!(
        "<tptz:RemovePreset {}><tptz:ProfileToken>{}</tptz:ProfileToken><tptz:PresetToken>{}</tptz:PresetToken></tptz:RemovePreset>",
        soap_ns("tptz", NS_PTZ),
        xml_escape(token),
        xml_escape(preset)
    )
}

pub fn body_get_nodes() -> String {
    format!("<tptz:GetNodes {}/>", soap_ns("tptz", NS_PTZ))
}

pub fn body_get_status(token: &str) -> String {
    format!(
        "<tptz:GetStatus {}><tptz:ProfileToken>{}</tptz:ProfileToken></tptz:GetStatus>",
        soap_ns("tptz", NS_PTZ),
        xml_escape(token)
    )
}

/// Resolved PTZ endpoint for one camera.
#[derive(Clone)]
struct PtzSession {
    ptz_url: String,
    token: String,
    clock_offset: chrono::Duration,
    /// The PTZ node lists its spaces without a continuous pan/tilt one but
    /// with a relative one (some Tapo firmware): once the usual move is
    /// refused, moves go straight to steps.
    steps_only: bool,
}

fn sessions() -> &'static Mutex<HashMap<String, PtzSession>> {
    static S: OnceLock<Mutex<HashMap<String, PtzSession>>> = OnceLock::new();
    S.get_or_init(Default::default)
}

fn session_key(t: &PtzTarget) -> String {
    format!("{}:{}:{}", t.host, t.port, t.username)
}

fn creds_of(t: &PtzTarget) -> Credentials {
    Credentials { host: t.host.clone(), port: t.port, username: t.username.clone(), password: t.password.clone() }
}

/// Find the PTZ service address and the first PTZ-capable profile token.
fn resolve_session(t: &PtzTarget, c: &mut Client) -> Result<PtzSession> {
    c.sync_clock();
    let dev_url = format!("http://{}:{}/onvif/device_service", t.host, t.port);
    let ptz_url = match service_xaddr(c, &dev_url, "PTZ", "/ptz/wsdl") {
        // (A port the search took only for its 401 may be a web page with a
        // password: its refusal says nothing about ONVIF.)
        Err(e) if t.port_unsure && crate::onvif::sign_in_refused(&e) => None,
        r => r?,
    }
    .ok_or_else(|| NoPtz("this camera has no PTZ service".into()))?;
    let media_url = service_xaddr(c, &dev_url, "Media", "/media/wsdl")
        .ok()
        .flatten()
        .unwrap_or_else(|| format!("http://{}:{}/onvif/media_service", t.host, t.port));
    let xml = c.call(&media_url, "", &body_get_profiles(), true, CALL_TIMEOUT).context("GetProfiles")?;
    let token = parse_profiles(&xml)
        .into_iter()
        .find(|p| p.has_ptz)
        .map(|p| p.token)
        .ok_or_else(|| NoPtz("this camera has no media profile with a PTZ configuration".into()))?;
    let mut s = PtzSession { ptz_url, token, clock_offset: c.clock_offset, steps_only: false };
    // Some devices advertise a PTZ service and PTZ configurations without any
    // motors; a PTZ node (real or none) tells the truth.
    match ptz_call(c, &s, "GetNodes", &body_get_nodes()) {
        Ok(xml) if !has_ptz_node(&xml) => return Err(NoPtz("this camera reports no PTZ hardware".into()).into()),
        Err(e) => tracing::debug!("GetNodes: {e:#}"),
        Ok(xml) => s.steps_only = steps_only(&xml),
    }
    Ok(s)
}

/// Whether the first PTZ node lists its spaces, with a relative pan/tilt
/// space but no continuous one.
fn steps_only(xml: &str) -> bool {
    let Ok(doc) = roxmltree::Document::parse(xml) else { return false };
    let Some(sp) = doc.descendants().find(|n| n.is_element() && n.tag_name().name() == "SupportedPTZSpaces") else { return false };
    let has = |name: &str| sp.children().any(|n| n.is_element() && n.tag_name().name() == name);
    has("RelativePanTiltTranslationSpace") && !has("ContinuousPanTiltVelocitySpace")
}

/// Whether a GetNodesResponse lists at least one PTZ node.
fn has_ptz_node(xml: &str) -> bool {
    roxmltree::Document::parse(xml)
        .map(|d| d.descendants().any(|n| n.is_element() && n.tag_name().name() == "PTZNode"))
        .unwrap_or(true)
}

/// Run `f` with an authenticated client and the camera's PTZ session.
fn with_session<T>(t: &PtzTarget, f: impl FnOnce(&mut Client, &PtzSession) -> Result<T>) -> Result<T> {
    let creds = creds_of(t);
    let stop = AtomicBool::new(false);
    let mut c = Client::new(&creds, &stop);
    let key = session_key(t);
    let cached = sessions().lock().unwrap().get(&key).cloned();
    let session = match cached {
        Some(s) => {
            c.clock_offset = s.clock_offset;
            s
        }
        None => {
            let s = resolve_session(t, &mut c)?;
            sessions().lock().unwrap().insert(key.clone(), s.clone());
            s
        }
    };
    let r = f(&mut c, &session);
    if r.is_err() {
        // The profile or address may have changed; look again next time.
        sessions().lock().unwrap().remove(&key);
    }
    r
}

fn ptz_call(c: &mut Client, s: &PtzSession, op: &str, body: &str) -> Result<String> {
    c.call(&s.ptz_url, &format!("{NS_PTZ}/{op}"), body, true, CALL_TIMEOUT).with_context(|| op.to_string())
}

/// The ways a move can be asked for, tried in order until the camera takes
/// one. Some cameras (Tapo, seen on the C510W/C520WS/C530WS) hang up on the
/// usual ContinuousMove without a word, while presets work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MoveForm {
    /// ContinuousMove with the Zoom velocity and a Timeout.
    Full,
    /// No Zoom velocity (the camera has no zoom, or rejects a zero one).
    NoZoom,
    /// No Zoom and no Timeout: AmberSight sends the Stop itself.
    Bare,
    /// Zoom kept, no Timeout (for zoom moves).
    NoTimeout,
    /// A small RelativeMove for each tick of a held arrow.
    Step,
}

/// Forms that keep the camera's own timeout come first, so a lost Stop
/// cannot leave the camera moving; then the one Home Assistant sends
/// (pan/tilt only, no timeout, its own Stop), then steps.
const PAN_TILT_FORMS: [MoveForm; 4] = [MoveForm::Full, MoveForm::NoZoom, MoveForm::Bare, MoveForm::Step];
const ZOOM_FORMS: [MoveForm; 2] = [MoveForm::Full, MoveForm::NoTimeout];
/// A step's size per unit of velocity, in the generic space (-1..1 = the whole range).
/// The web arrows send 0.5 about every 0.9 s, so a step is 0.06 of the range.
const STEP_PER_VELOCITY: f64 = 0.12;

impl MoveForm {
    fn body(self, token: &str, pan: f64, tilt: f64, zoom: f64, timeout: Option<Duration>) -> (&'static str, String) {
        match self {
            MoveForm::Full => ("ContinuousMove", body_continuous(token, pan, tilt, Some(zoom), timeout)),
            MoveForm::NoZoom => ("ContinuousMove", body_continuous(token, pan, tilt, None, timeout)),
            MoveForm::Bare => ("ContinuousMove", body_continuous(token, pan, tilt, None, None)),
            MoveForm::NoTimeout => ("ContinuousMove", body_continuous(token, pan, tilt, Some(zoom), None)),
            MoveForm::Step => {
                let m = AimMove {
                    pan: clamp_unit(pan) * STEP_PER_VELOCITY,
                    tilt: clamp_unit(tilt) * STEP_PER_VELOCITY,
                    zoom: None,
                    space: GENERIC_SPACE,
                };
                ("RelativeMove", body_relative_move(token, &m))
            }
        }
    }
    /// Whether the camera keeps moving until it is told to stop.
    fn needs_our_stop(self) -> bool {
        matches!(self, MoveForm::Bare | MoveForm::NoTimeout)
    }
}

/// What each camera's moves have learned.
#[derive(Clone, Copy, Default)]
struct MoveState {
    /// Index into PAN_TILT_FORMS of the form this camera took.
    form: usize,
    /// Index into ZOOM_FORMS of the form this camera took for zoom moves.
    zoom_form: usize,
    /// When the usual form is tried again on a camera on a fallback form.
    recheck_at: Option<Instant>,
    /// The usual form has worked on this camera: a later refusal (an end
    /// stop, a busy camera) is an error, never a reason to change forms.
    usual_ok: bool,
    /// The same for zoom moves.
    zoom_usual_ok: bool,
    /// Bumped by every move that went through, every stop and every command
    /// that replaces a move, so an older stop knows it is out of date.
    gen: u64,
    /// The last move was a step: it ends by itself, and a Stop right after a
    /// short click would cut it off.
    stepped: bool,
    /// When AmberSight stops a move the camera was given no timeout for.
    stop_at: Option<Instant>,
    /// A thread is waiting to send that stop (one per camera).
    timer: bool,
}

impl MoveState {
    /// The camera moves with a form other than the usual one.
    fn picky(&self) -> bool {
        self.form > 0
    }
    /// Its moves carry no timeout, so it may be moving until AmberSight stops it.
    fn needs_our_stops(&self) -> bool {
        PAN_TILT_FORMS[self.form.min(PAN_TILT_FORMS.len() - 1)].needs_our_stop()
            || ZOOM_FORMS[self.zoom_form.min(ZOOM_FORMS.len() - 1)].needs_our_stop()
    }
}

/// A fallback form is checked against the usual one again after this long.
const RELEARN_AFTER: Duration = Duration::from_secs(10 * 60);

fn move_states() -> &'static Mutex<HashMap<String, MoveState>> {
    static S: OnceLock<Mutex<HashMap<String, MoveState>>> = OnceLock::new();
    S.get_or_init(Default::default)
}

fn move_state(key: &str) -> MoveState {
    move_states().lock().unwrap().get(key).copied().unwrap_or_default()
}

fn with_move_state<T>(key: &str, f: impl FnOnce(&mut MoveState) -> T) -> T {
    f(move_states().lock().unwrap().entry(key.to_string()).or_default())
}

/// Another PTZ command replaces any move AmberSight was going to stop:
/// run it, and if it fails, the stop that was owed is kept.
fn replacing_our_stop<T>(t: &PtzTarget, f: impl FnOnce() -> Result<T>) -> Result<T> {
    let key = session_key(t);
    let (prev, gen) = with_move_state(&key, |st| {
        st.gen += 1;
        (st.stop_at.take(), st.gen)
    });
    let r = f();
    if r.is_err() {
        keep_stopping(t, gen, prev);
    }
    r
}

/// A command that replaced a move (or a Stop) failed: unless something newer
/// came in meanwhile, keep the stop that was owed, and on a camera whose
/// moves carry no timeout, owe one in a second (it may still be moving).
fn keep_stopping(t: &PtzTarget, gen: u64, prev: Option<Instant>) {
    let key = session_key(t);
    // Checked and set in one step, so a move landing meanwhile keeps its own stop time.
    let spawn = with_move_state(&key, |st| {
        if st.gen != gen {
            return false;
        }
        let at = match prev {
            Some(at) => at,
            None if st.needs_our_stops() => Instant::now() + Duration::from_secs(1),
            None => return false,
        };
        st.stop_at = Some(at);
        !std::mem::replace(&mut st.timer, true)
    });
    if spawn {
        let t = t.clone();
        std::thread::spawn(move || run_stop_timer(&key, &t));
    }
}

/// Have AmberSight stop the camera at `at` (one timer thread per camera).
fn arm_stop(t: &PtzTarget, at: Instant) {
    let key = session_key(t);
    let spawn = with_move_state(&key, |st| {
        st.stop_at = Some(at);
        !std::mem::replace(&mut st.timer, true)
    });
    if spawn {
        let t = t.clone();
        std::thread::spawn(move || run_stop_timer(&key, &t));
    }
}

/// Whether the camera hung up without answering (Tapo's way of refusing).
fn hung_up(e: &anyhow::Error) -> bool {
    let s = format!("{e:#}");
    s.contains(crate::onvif::NO_ANSWER) || s.contains("truncated HTTP response")
}

/// Whether the camera turned down this form of the request (a fault, an
/// HTTP error, or hanging up without an answer), so another form may work.
/// A refused login, a timeout or an unreachable camera is not: trying other
/// forms would only count as more wrong passwords.
fn refused_form(e: &anyhow::Error) -> bool {
    let s = format!("{e:#}");
    if s.contains("HTTP 401") || s.contains("uthorized") {
        return false;
    }
    s.contains(crate::onvif::NO_ANSWER)
        || s.contains("truncated HTTP response")
        || s.contains("SOAP fault")
        || s.contains("HTTP 4")
        || s.contains("HTTP 5")
}

/// Start moving at the given velocities (each -1..1). With a timeout the
/// camera stops by itself (when the camera does not take a timeout,
/// AmberSight sends the Stop when it runs out).
pub fn ptz_move(t: &PtzTarget, pan: f64, tilt: f64, zoom: f64, timeout: Option<Duration>) -> Result<()> {
    let key = session_key(t);
    let zooming = clamp_unit(zoom).abs() >= 0.0005;
    let forms: &[MoveForm] = if zooming { &ZOOM_FORMS } else { &PAN_TILT_FORMS };
    let st0 = with_move_state(&key, |st| {
        // A tick on its way keeps the earlier move's stop from firing meanwhile.
        if let (Some(at), Some(d)) = (st.stop_at, timeout) {
            st.stop_at = Some(at.max(Instant::now() + d));
        }
        *st
    });
    let learned = match st0 {
        MoveState { zoom_form, .. } if zooming => zoom_form.min(forms.len() - 1),
        MoveState { form, recheck_at: Some(at), .. } if form > 0 && Instant::now() >= at => 0,
        MoveState { form, .. } => form.min(forms.len() - 1),
    };
    let r = with_session(t, |c, s| {
        let mut first_err = None;
        let mut i = learned;
        while i < forms.len() {
            let f = forms[i];
            let (op, body) = f.body(&s.token, pan, tilt, zoom, timeout);
            match ptz_call(c, s, op, &body) {
                Ok(_) => return Ok((i, learned)),
                Err(e) if !(if zooming { st0.zoom_usual_ok } else { st0.usual_ok }) && refused_form(&e) && i + 1 < forms.len() => {
                    tracing::debug!(host = %t.host, form = ?f, "PTZ move refused: {e:#}");
                    // A camera that lists no continuous space: straight on to steps.
                    let next = if !zooming && s.steps_only { forms.len() - 1 } else { i + 1 };
                    // Steps only for a camera that hangs up on continuous moves: a
                    // fault (an end stop, a busy camera) is no reason to step.
                    if forms[next] == MoveForm::Step && !hung_up(&e) {
                        return Err(first_err.unwrap_or(e));
                    }
                    first_err.get_or_insert(e);
                    i = next;
                }
                // The camera went quiet or refused the login: say that.
                Err(e) if !refused_form(&e) => return Err(e),
                Err(e) => return Err(first_err.unwrap_or(e)),
            }
        }
        Err(first_err.unwrap_or_else(|| anyhow!("no move form to try")))
    });
    let mut states = move_states().lock().unwrap();
    let st = states.entry(key.clone()).or_default();
    let (i, start) = match r {
        Ok(v) => v,
        Err(e) => {
            st.stepped = false;
            // Try every form again next time.
            if zooming {
                st.zoom_form = 0;
            } else if !st.usual_ok {
                st.form = 0;
                st.recheck_at = None;
            }
            return Err(e);
        }
    };
    let f = forms[i];
    st.gen += 1;
    if zooming {
        if i == 0 {
            st.zoom_usual_ok = true;
            st.zoom_form = 0;
        } else if !st.zoom_usual_ok {
            st.zoom_form = i;
        }
    } else if i == 0 {
        st.usual_ok = true;
        st.recheck_at = None;
        st.form = 0;
    } else if !st.usual_ok {
        // (A move racing one that just took the usual form leaves it be.)
        if st.form != i {
            tracing::info!(host = %t.host, "PTZ: the camera refused the usual ContinuousMove; moves now use {f:?}");
        }
        if start == 0 || st.recheck_at.is_none() {
            st.recheck_at = Some(Instant::now() + RELEARN_AFTER);
        }
        st.form = i;
    }
    st.stepped = f == MoveForm::Step;
    match (f.needs_our_stop(), timeout) {
        (true, Some(d)) => {
            drop(states);
            arm_stop(t, Instant::now() + d);
        }
        // The camera stops this one by itself (or nobody asked for a stop).
        _ => st.stop_at = None,
    }
    Ok(())
}

/// Wait until the camera's pending stop time and send the stop, unless a
/// newer move moved the time on or another command cancelled it.
fn run_stop_timer(key: &str, t: &PtzTarget) {
    loop {
        enum Next {
            Done,
            Sleep(Duration),
            Stop(u64),
        }
        let next = with_move_state(key, |st| match st.stop_at {
            None => {
                st.timer = false;
                Next::Done
            }
            Some(at) if Instant::now() >= at => {
                st.stop_at = None;
                Next::Stop(st.gen)
            }
            Some(at) => Next::Sleep(at - Instant::now()),
        });
        match next {
            Next::Done => return,
            // In short slices, so a newer, earlier stop time is not missed.
            Next::Sleep(d) => std::thread::sleep(d.min(Duration::from_millis(100))),
            Next::Stop(gen) => {
                if let Err(e) = send_stop_picky(t) {
                    tracing::debug!("PTZ: stopping after the move's time ran out: {e:#}; trying again");
                    std::thread::sleep(Duration::from_secs(1));
                    // Unless another move, stop or preset came in meanwhile.
                    if move_state(key).gen == gen {
                        if let Err(e) = send_stop_picky(t) {
                            tracing::warn!("PTZ: stopping after the move's time ran out: {e:#}");
                        }
                    }
                }
                // A move that came in meanwhile has its own stop time: keep going.
            }
        }
    }
}

/// For a one-shot caller (the CLI): wait for any stop AmberSight owes this
/// camera, so the process does not exit with the camera still moving.
pub fn wait_for_our_stop(t: &PtzTarget) {
    let key = session_key(t);
    let give_up = Instant::now() + CALL_TIMEOUT * 3;
    while move_state(&key).timer && Instant::now() < give_up {
        std::thread::sleep(Duration::from_millis(50));
    }
}

pub fn ptz_absolute(t: &PtzTarget, pan: f64, tilt: f64, zoom: f64) -> Result<()> {
    replacing_our_stop(t, || with_session(t, |c, s| ptz_call(c, s, "AbsoluteMove", &body_absolute_move(&s.token, pan, tilt, zoom)).map(drop)))
}

pub fn ptz_stop(t: &PtzTarget) -> Result<()> {
    let (stepped, picky, gen) = with_move_state(&session_key(t), |st| {
        st.stop_at = None;
        st.gen += 1;
        (std::mem::take(&mut st.stepped), st.picky() || st.needs_our_stops(), st.gen)
    });
    if stepped {
        // A step ends by itself; a Stop now would cut a short click's step off.
        return Ok(());
    }
    if !picky {
        return send_stop(t);
    }
    let r = send_stop_picky(t);
    if r.is_err() {
        keep_stopping(t, gen, None);
    }
    r
}

fn send_stop(t: &PtzTarget) -> Result<()> {
    with_session(t, |c, s| ptz_call(c, s, "Stop", &body_stop(&s.token)).map(drop))
}

/// For a camera on a fallback form: a zero-speed move in the form it took,
/// then the Stop. Some Tapo firmware is reported to keep panning after a Stop.
fn send_stop_picky(t: &PtzTarget) -> Result<()> {
    let form = PAN_TILT_FORMS[move_state(&session_key(t)).form.min(PAN_TILT_FORMS.len() - 1)];
    with_session(t, |c, s| {
        if form != MoveForm::Step {
            let (op, body) = form.body(&s.token, 0.0, 0.0, 0.0, Some(Duration::from_secs(1)));
            if let Err(e) = ptz_call(c, s, op, &body) {
                tracing::debug!("PTZ zero-speed move before Stop: {e:#}");
            }
        }
        ptz_call(c, s, "Stop", &body_stop(&s.token)).map(drop)
    })
}

pub fn ptz_presets(t: &PtzTarget) -> Result<Vec<Preset>> {
    with_session(t, |c, s| match ptz_call(c, s, "GetPresets", &body_get_presets(&s.token)) {
        Ok(xml) => Ok(parse_presets(&xml)),
        // Some multi-channel recorders list PTZ profiles for every channel and
        // answer a motorless one with a bare fault (no reason, no subcode).
        Err(e) if format!("{e:#}").contains("SOAP fault: (HTTP") => {
            Err(NoPtz("the camera rejected the PTZ request; it most likely has no PTZ motor".into()).into())
        }
        Err(e) => Err(e),
    })
}

pub fn ptz_goto(t: &PtzTarget, preset: &str) -> Result<()> {
    replacing_our_stop(t, || with_session(t, |c, s| ptz_call(c, s, "GotoPreset", &body_goto_preset(&s.token, preset)).map(drop)))
}

/// Store the current position as a preset; returns its token.
pub fn ptz_set_preset(t: &PtzTarget, name: &str) -> Result<String> {
    with_session(t, |c, s| {
        let xml = ptz_call(c, s, "SetPreset", &body_set_preset(&s.token, name))?;
        let doc = roxmltree::Document::parse(&xml)?;
        Ok(find_text(doc.root_element(), "PresetToken").unwrap_or_default())
    })
}

pub fn ptz_remove_preset(t: &PtzTarget, preset: &str) -> Result<()> {
    with_session(t, |c, s| ptz_call(c, s, "RemovePreset", &body_remove_preset(&s.token, preset)).map(drop))
}

/// Current position and whether the camera is moving.
pub fn ptz_status(t: &PtzTarget) -> Result<serde_json::Value> {
    with_session(t, |c, s| {
        let xml = ptz_call(c, s, "GetStatus", &body_get_status(&s.token))?;
        let doc = roxmltree::Document::parse(&xml)?;
        let num = |n: roxmltree::Node, name: &str, attr: &str| -> Option<f64> {
            n.descendants().find(|d| d.is_element() && d.tag_name().name() == name)?.attribute(attr)?.parse().ok()
        };
        let pos = find_desc(&doc, "Position");
        let moving = find_desc(&doc, "MoveStatus")
            .map(|m| {
                m.descendants()
                    .filter(|d| d.is_element() && matches!(d.tag_name().name(), "PanTilt" | "Zoom"))
                    .any(|d| text_of(d).eq_ignore_ascii_case("MOVING"))
            })
            .unwrap_or(false);
        Ok(serde_json::json!({
            "pan": pos.and_then(|p| num(p, "PanTilt", "x")),
            "tilt": pos.and_then(|p| num(p, "PanTilt", "y")),
            "zoom": pos.and_then(|p| num(p, "Zoom", "x")),
            "moving": moving,
        }))
    })
}

// --- Capabilities and click-to-aim ---

const FOV_SPACE: &str = "http://www.onvif.org/ver10/tptz/PanTiltSpaces/TranslationSpaceFov";
const GENERIC_SPACE: &str = "http://www.onvif.org/ver10/tptz/PanTiltSpaces/TranslationGenericSpace";

/// How a relative pan/tilt move is expressed on this camera.
#[derive(Debug, Clone, PartialEq)]
pub enum AimSpace {
    /// Offsets in fractions of the picture; `range` = the camera's maximum
    /// (a full picture width/height).
    Fov { range: f64 },
    /// Offsets in the normalized pan/tilt range (needs an assumed field of view).
    Generic,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PtzCaps {
    /// A PTZ node exists.
    pub ptz: bool,
    pub pan_tilt: bool,
    pub zoom: bool,
    /// Relative pan/tilt in a space we can use.
    pub aim: Option<AimSpace>,
    /// Relative zoom is supported (box-zoom).
    pub aim_zoom: bool,
}

/// What a GetNodes answer says the first PTZ node can do.
pub fn parse_nodes(xml: &str) -> PtzCaps {
    let Ok(doc) = roxmltree::Document::parse(xml) else { return PtzCaps::default() };
    let Some(node) = doc.descendants().find(|n| n.is_element() && n.tag_name().name() == "PTZNode") else {
        return PtzCaps::default();
    };
    let spaces = node.descendants().find(|n| n.is_element() && n.tag_name().name() == "SupportedPTZSpaces");
    let Some(sp) = spaces else {
        // No detail given: assume plain pan/tilt only.
        return PtzCaps { ptz: true, pan_tilt: true, ..Default::default() };
    };
    let find_all = |name: &'static str| sp.children().filter(move |n| n.is_element() && n.tag_name().name() == name);
    let has = |names: &[&'static str]| names.iter().any(|n| find_all(n).next().is_some());
    let pan_tilt = has(&["ContinuousPanTiltVelocitySpace", "AbsolutePanTiltPositionSpace", "RelativePanTiltTranslationSpace"]);
    let zoom = has(&["ContinuousZoomVelocitySpace", "AbsoluteZoomPositionSpace", "RelativeZoomTranslationSpace"]);
    let mut aim = None;
    for s in find_all("RelativePanTiltTranslationSpace") {
        let uri = local_children(s, "URI").next().map(text_of).unwrap_or_default();
        if uri.ends_with("TranslationSpaceFov") {
            let range = local_children(s, "XRange")
                .next()
                .and_then(|r| local_children(r, "Max").next().map(text_of))
                .and_then(|m| m.trim().parse::<f64>().ok())
                .filter(|m| *m > 0.0)
                .unwrap_or(100.0);
            aim = Some(AimSpace::Fov { range });
            break;
        }
        if uri.ends_with("TranslationGenericSpace") && aim.is_none() {
            aim = Some(AimSpace::Generic);
        }
    }
    let aim_zoom = find_all("RelativeZoomTranslationSpace").any(|s| {
        local_children(s, "URI").next().map(text_of).unwrap_or_default().ends_with("TranslationGenericSpace")
    });
    PtzCaps { ptz: pan_tilt || zoom, pan_tilt, zoom, aim, aim_zoom }
}

/// A computed relative move.
#[derive(Debug, Clone, PartialEq)]
pub struct AimMove {
    pub pan: f64,
    pub tilt: f64,
    pub zoom: Option<f64>,
    pub space: &'static str,
}

/// Turn a point (or box) in the picture (0..1, y down) into a relative move.
/// `Err` = not supported or bad input.
pub fn aim_move(caps: &PtzCaps, x: f64, y: f64, size: Option<(f64, f64)>) -> Result<AimMove, &'static str> {
    let aim = caps.aim.as_ref().ok_or("aim not supported")?;
    if ![x, y].iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)) {
        return Err("x and y must be between 0 and 1");
    }
    let (dx, dy) = (x - 0.5, 0.5 - y); // image y grows downwards, ONVIF tilt up is positive
    let (pan, tilt, space) = match aim {
        AimSpace::Fov { range } => (dx * range, dy * range, FOV_SPACE),
        // Assumed field of view: about a third of the pan range, a quarter of the tilt range.
        AimSpace::Generic => (dx * 0.35, dy * 0.25, GENERIC_SPACE),
    };
    let zoom = match size {
        Some((w, h)) if caps.aim_zoom && w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0 => {
            let frac = w.max(h).clamp(0.05, 1.0);
            // The smaller the box, the more we zoom in (generic zoom range 0..1).
            (frac < 0.98).then_some(((1.0 - frac) * 0.5).clamp(0.0, 1.0))
        }
        Some((w, h)) if !(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0) => return Err("w and h must be positive"),
        _ => None,
    };
    Ok(AimMove { pan, tilt, zoom, space })
}

pub fn body_relative_move(token: &str, m: &AimMove) -> String {
    let zoom = m.zoom.map(|z| format!("<tt:Zoom x=\"{z:.3}\"/>")).unwrap_or_default();
    format!(
        "<tptz:RelativeMove {} {}><tptz:ProfileToken>{}</tptz:ProfileToken><tptz:Translation>\
<tt:PanTilt x=\"{:.3}\" y=\"{:.3}\" space=\"{}\"/>{zoom}</tptz:Translation></tptz:RelativeMove>",
        soap_ns("tptz", NS_PTZ),
        soap_ns("tt", NS_SCHEMA),
        xml_escape(token),
        m.pan,
        m.tilt,
        m.space,
    )
}

/// Send a relative move (click-to-aim).
pub fn ptz_relative(t: &PtzTarget, m: &AimMove) -> Result<()> {
    replacing_our_stop(t, || with_session(t, |c, s| ptz_call(c, s, "RelativeMove", &body_relative_move(&s.token, m)).map(drop)))
}

/// Ask the camera what its PTZ node supports. No PTZ => default caps.
pub fn ptz_probe_caps(t: &PtzTarget) -> Result<PtzCaps> {
    let r = with_session(t, |c, s| Ok(parse_nodes(&ptz_call(c, s, "GetNodes", &body_get_nodes())?)));
    match r {
        Ok(c) => Ok(c),
        Err(e) if e.downcast_ref::<NoPtz>().is_some() => Ok(PtzCaps::default()),
        Err(e) => Err(e),
    }
}

/// Run `f` on a helper thread and wait at most `d` for it.
pub fn run_with_timeout<T: Send + 'static>(d: Duration, f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(d).ok()
}

/// One camera's remembered capabilities.
#[derive(Debug, Clone)]
pub struct CapsEntry {
    /// Identifies the connection settings the answer belongs to.
    pub fingerprint: String,
    pub at: Instant,
    pub caps: PtzCaps,
    pub error: Option<String>,
    /// The camera refused the sign-in (a wrong ONVIF password: HTTP 401, a
    /// fault saying not authorized), not a network failure: asked again only after
    /// [`REFUSED_RETRY`], as repeated failed sign-ins can lock a camera.
    pub refused: bool,
}

/// How long a failed check stands before the camera is asked again: a
/// minute when it did not answer, hours when it answered with a refusal.
pub const FAILED_RETRY: Duration = Duration::from_secs(60);
pub const REFUSED_RETRY: Duration = Duration::from_secs(6 * 3600);

impl CapsEntry {
    /// A failed check old enough to ask the camera again.
    pub fn due_again(&self) -> bool {
        self.error.is_some() && self.at.elapsed() > if self.refused { REFUSED_RETRY } else { FAILED_RETRY }
    }
}

fn caps_cache() -> &'static Mutex<HashMap<usize, CapsEntry>> {
    static C: OnceLock<Mutex<HashMap<usize, CapsEntry>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// The connection settings an answer belongs to (kept in memory only; the
/// password as a hash, so fixing a wrong one of the same length counts).
pub fn fingerprint(cfg: &CameraConfig) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    cfg.password.hash(&mut h);
    format!("{}|{:?}|{}|{:016x}", cfg.url, cfg.onvif_port, cfg.username, h.finish())
}

/// The cached answer for a camera, whatever settings it was made for.
pub fn cached_any(id: usize) -> Option<CapsEntry> {
    caps_cache().lock().unwrap().get(&id).cloned()
}

/// The cached answer, only if it was made for these connection settings.
pub fn cached_caps(id: usize, fp: &str) -> Option<CapsEntry> {
    caps_cache().lock().unwrap().get(&id).filter(|e| e.fingerprint == fp).cloned()
}

/// Run `f`, and once more when the camera refused the sign-in: the failed
/// call dropped its session, so the second one reads the camera's clock
/// again (a camera whose clock jumped refuses a WS-Security sign-in made for
/// the old time, which is no wrong password).
pub fn again_if_refused<T>(f: impl Fn() -> Result<T>) -> Result<T> {
    match f() {
        Err(e) if crate::onvif::sign_in_refused(&e) => f(),
        r => r,
    }
}

/// Takes a check off the running ones when dropped (also when it panics, so
/// the camera is not left unchecked until a restart), unless a newer check
/// of the camera has taken its place.
struct Checking(usize, u64, String);
impl Drop for Checking {
    fn drop(&mut self) {
        let mut c = checking().lock().unwrap_or_else(|p| p.into_inner());
        if c.get(&self.0).is_some_and(|(tok, _)| *tok == self.1) {
            c.remove(&self.0);
            if std::thread::panicking() {
                // (A failed check like any other: asked again a minute later,
                // not at every 15 s pass for lack of an answer.)
                let e = CapsEntry { fingerprint: std::mem::take(&mut self.2), at: Instant::now(), caps: PtzCaps::default(), error: Some("the check failed".into()), refused: false };
                caps_cache().lock().unwrap_or_else(|p| p.into_inner()).insert(self.0, e);
            }
        }
    }
}

/// The running capability check per camera: its token and the settings
/// (fingerprint) it is for. Lock order: this, then [`caps_cache`].
fn checking() -> &'static Mutex<HashMap<usize, (u64, String)>> {
    static C: OnceLock<Mutex<HashMap<usize, (u64, String)>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

fn caps_entry_of(fp: String, r: Result<PtzCaps>) -> CapsEntry {
    let (caps, error, refused) = match r {
        Ok(c) => (c, None, false),
        Err(e) => (PtzCaps::default(), Some(format!("{e:#}")), crate::onvif::sign_in_refused(&e)),
    };
    CapsEntry { fingerprint: fp, at: Instant::now(), caps, error, refused }
}

/// Check (and remember) a camera's capabilities; waits at most ~5 s. A check
/// that takes longer keeps going and remembers its own answer when it ends
/// (a refused sign-in then waits its hours like any other). No second check
/// for the same settings starts while one runs; a check for new settings
/// takes the place of one still running for old ones, whose answer is then
/// dropped.
pub fn check_caps(id: usize, cfg: &CameraConfig) -> CapsEntry {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let fp = fingerprint(cfg);
    let Ok(t) = target_from_config(cfg) else {
        // No ONVIF configured (a check still running for old settings is dropped).
        let e = CapsEntry { fingerprint: fp, at: Instant::now(), caps: PtzCaps::default(), error: None, refused: false };
        let mut busy = checking().lock().unwrap();
        busy.remove(&id);
        caps_cache().lock().unwrap().insert(id, e.clone());
        return e;
    };
    let mut t = t;
    t.port_unsure = found_unsure(id, cfg);
    let waiting = CapsEntry { fingerprint: fp.clone(), at: Instant::now(), caps: PtzCaps::default(), error: Some("the camera did not answer in time".to_string()), refused: false };
    let token = NEXT.fetch_add(1, Ordering::SeqCst);
    {
        let mut busy = checking().lock().unwrap();
        if busy.get(&id).is_some_and(|(_, f)| *f == fp) {
            drop(busy);
            // (One is running for these settings: its answer is the one kept.)
            return cached_caps(id, &fp).unwrap_or(waiting);
        }
        busy.insert(id, (token, fp.clone()));
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let fp2 = fp.clone();
    // (Made before the thread, so a thread that cannot start leaves nothing behind.)
    let guard = Checking(id, token, fp2.clone());
    std::thread::spawn(move || {
        let _guard = guard;
        let e = caps_entry_of(fp2, again_if_refused(|| ptz_probe_caps(&t)));
        // (Stored and marked done together, and only while this is still the
        // camera's current check: an answer for replaced settings, or after
        // a newer check began, is dropped.)
        let mut busy = checking().lock().unwrap();
        if busy.get(&id).is_some_and(|(tok, _)| *tok == token) {
            caps_cache().lock().unwrap().insert(id, e.clone());
            busy.remove(&id);
        }
        drop(busy);
        let _ = tx.send(e);
    });
    match rx.recv_timeout(Duration::from_secs(5)) {
        Ok(e) => e,
        Err(_) => {
            let busy = checking().lock().unwrap();
            if busy.get(&id).is_some_and(|(tok, _)| *tok == token) {
                caps_cache().lock().unwrap().insert(id, waiting.clone());
                waiting
            } else {
                drop(busy);
                cached_caps(id, &fp).unwrap_or(waiting)
            }
        }
    }
}

/// A PTZ call to a camera whose capabilities were known failed with a
/// refused sign-in (its password changed): remember it as refused, so it is
/// not asked again (presets, every minute per open view) for hours.
pub fn note_refused(id: usize, fingerprint: &str, e: &anyhow::Error) {
    if !crate::onvif::sign_in_refused(e) {
        return;
    }
    // (Only the answer for these settings: not one made since for new ones.)
    if let Some(x) = caps_cache().lock().unwrap().get_mut(&id).filter(|x| x.fingerprint == fingerprint) {
        x.caps = PtzCaps::default();
        x.error = Some(format!("{e:#}"));
        x.refused = true;
        x.at = Instant::now();
    }
}

// --- Finding a camera's ONVIF port when none is configured ---

/// Ports cameras commonly serve ONVIF on, in the order they are tried.
pub const ONVIF_PORTS: [u16; 8] = [80, 8000, 8080, 2020, 8899, 5000, 10080, 888];
/// A camera where nothing was found is not searched again for this long
/// (unless its connection settings change or the owner asks).
pub const FIND_BACKOFF: Duration = Duration::from_secs(6 * 3600);

/// What the background search knows about one camera.
#[derive(Debug, Clone)]
pub struct FindEntry {
    /// Host and login the answer belongs to.
    pub fingerprint: String,
    pub port: Option<u16>,
    /// The port gave a SOAP answer (false: it only said 401).
    pub sure: bool,
    pub at: Instant,
    pub scanning: bool,
}

fn find_cache() -> &'static Mutex<HashMap<usize, FindEntry>> {
    static C: OnceLock<Mutex<HashMap<usize, FindEntry>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// Whether the search applies: a network camera with no ONVIF port set and
/// no Reolink channel (those are controlled through their own API).
pub fn find_wanted(cfg: &CameraConfig) -> bool {
    cfg.onvif_port.is_none()
        && cfg.reolink_channel.is_none()
        && ["rtsp://", "rtsps://", "http://", "https://"].iter().any(|p| cfg.url.to_ascii_lowercase().starts_with(p))
        && crate::onvif::host_from_rtsp_url(&cfg.url).is_some()
}

/// Identifies the settings a search answer belongs to (host and login).
pub fn find_fingerprint(cfg: &CameraConfig) -> String {
    format!("{}|{}|{}", crate::onvif::host_from_rtsp_url(&cfg.url).unwrap_or_default(), cfg.username, cfg.password.len())
}

/// Whether a search should start now: never searched, settings changed, or
/// nothing was found and the back-off has passed. Never while one runs, and
/// never again once a port was found.
pub fn find_due(e: Option<&FindEntry>, fp: &str, now: Instant) -> bool {
    match e {
        None => true,
        Some(e) if e.fingerprint != fp => !e.scanning,
        Some(e) if e.scanning || e.port.is_some() => false,
        Some(e) => now.saturating_duration_since(e.at) >= FIND_BACKOFF,
    }
}

/// Whether an answer to an unauthenticated GetSystemDateAndTime shows an
/// ONVIF device: a proper answer, or a SOAP fault / login demand.
pub fn looks_like_onvif(answer: &Result<String, String>) -> bool {
    is_soap_answer(answer) || answer.as_ref().is_err_and(|e| e.contains("HTTP 401"))
}

/// Whether the answer can only be ONVIF: the time, or a SOAP fault. A bare 401
/// is not: any web server with a password says that.
fn is_soap_answer(answer: &Result<String, String>) -> bool {
    match answer {
        Ok(xml) => xml.contains("SystemDateAndTime"),
        Err(e) => e.contains(crate::onvif::SOAP_401) || (e.contains("(HTTP ") && !e.starts_with("HTTP ")),
    }
}

fn tcp_open(host: &str, port: u16, wait: Duration) -> bool {
    use std::net::ToSocketAddrs;
    (host, port).to_socket_addrs().ok().and_then(|mut a| a.next()).is_some_and(|a| std::net::TcpStream::connect_timeout(&a, wait).is_ok())
}

/// Try the common ONVIF ports on `host`: the first with a real SOAP answer wins.
/// A port that only says 401 may be a password-protected web page, so it counts
/// only when none does better (some cameras do want a login even for this).
#[cfg(test)]
pub fn probe_ports(host: &str, ports: &[u16]) -> Option<u16> {
    probe_ports_sure(host, ports).map(|(p, _)| p)
}

/// Like [`probe_ports`], and whether the port gave a SOAP answer (false: it
/// only said 401).
pub fn probe_ports_sure(host: &str, ports: &[u16]) -> Option<(u16, bool)> {
    let mut only_401 = None;
    for &port in ports {
        if !tcp_open(host, port, Duration::from_millis(1200)) {
            continue;
        }
        let creds = Credentials { host: host.to_string(), port, username: String::new(), password: String::new() };
        let stop = AtomicBool::new(false);
        let mut c = Client::new(&creds, &stop);
        let url = format!("http://{host}:{port}/onvif/device_service");
        let ans = c
            .call(&url, "", "<tds:GetSystemDateAndTime/>", false, Duration::from_secs(4))
            .map_err(|e| format!("{e:#}"));
        if is_soap_answer(&ans) {
            return Some((port, true));
        }
        if looks_like_onvif(&ans) && only_401.is_none() {
            only_401 = Some((port, false));
        }
    }
    only_401
}

/// Mark a search as running if one is due (or `force`); false if not.
pub fn find_begin(id: usize, cfg: &CameraConfig, force: bool) -> bool {
    if !find_wanted(cfg) {
        return false;
    }
    let fp = find_fingerprint(cfg);
    let mut m = find_cache().lock().unwrap();
    let e = m.get(&id);
    let ok = if force { !e.is_some_and(|e| e.scanning) } else { find_due(e, &fp, Instant::now()) };
    if ok {
        m.insert(id, FindEntry { fingerprint: fp, port: None, sure: false, at: Instant::now(), scanning: true });
    }
    ok
}

/// Run the search (after [`find_begin`] said yes) and remember the answer.
pub fn find_run(id: usize, cfg: &CameraConfig) -> Option<u16> {
    let fp = find_fingerprint(cfg);
    let host = crate::onvif::host_from_rtsp_url(&cfg.url).unwrap_or_default();
    let found = probe_ports_sure(&host, &ONVIF_PORTS);
    let (port, sure) = (found.map(|f| f.0), found.is_some_and(|f| f.1));
    find_cache().lock().unwrap().insert(id, FindEntry { fingerprint: fp, port, sure, at: Instant::now(), scanning: false });
    port
}

/// The remembered search answer for these settings.
pub fn find_entry(id: usize, cfg: &CameraConfig) -> Option<FindEntry> {
    let fp = find_fingerprint(cfg);
    find_cache().lock().unwrap().get(&id).filter(|e| e.fingerprint == fp).cloned()
}

/// (Tests elsewhere: remember a search answer for a camera.)
#[cfg(test)]
pub fn test_found(id: usize, cfg: &CameraConfig, port: u16, sure: bool) {
    find_cache().lock().unwrap().insert(id, FindEntry { fingerprint: find_fingerprint(cfg), port: Some(port), sure, at: Instant::now(), scanning: false });
}

/// Whether the camera's ONVIF port (in its effective config) is one the search
/// took only for a 401, not one that gave a SOAP answer. (A port set by hand
/// has no search answer: effective_cfg drops it.)
pub fn found_unsure(id: usize, cfg: &CameraConfig) -> bool {
    find_entry(id, cfg).is_some_and(|e| !e.sure && e.port.is_some() && e.port == cfg.onvif_port)
}

/// The camera's config with the port the search found filled in (if it has
/// none of its own). Used at runtime only; the file is never rewritten.
pub fn effective_cfg(id: usize, cfg: &CameraConfig) -> CameraConfig {
    let mut c = cfg.clone();
    // A port of its own: an old search answer is no longer about this camera
    // (and must not make a hand-set port look like one found only by its 401).
    if c.onvif_port.is_some() {
        // (The PTZ answer for the found port goes too: the same port set by hand
        // gives the same settings, so it would be kept and never asked again.)
        let had = find_cache().lock().unwrap().remove(&id).is_some();
        if had {
            // (A check still running for the found port is no longer the
            // camera's current one: its answer is dropped, not kept.)
            let mut busy = checking().lock().unwrap();
            busy.remove(&id);
            caps_cache().lock().unwrap().remove(&id);
        }
        return c;
    }
    if c.onvif_port.is_none() && find_wanted(&c) {
        c.onvif_port = find_entry(id, &c).and_then(|e| e.port);
    }
    c
}

// --- Tours: cycle through presets on a timer ---

fn tours() -> &'static Mutex<HashMap<String, Arc<AtomicBool>>> {
    static T: OnceLock<Mutex<HashMap<String, Arc<AtomicBool>>>> = OnceLock::new();
    T.get_or_init(Default::default)
}

/// Start (replacing any running) tour for `key`: visit each preset in turn,
/// staying `dwell` at each. Gives up after repeated failures.
pub fn start_tour(key: &str, target: PtzTarget, presets: Vec<String>, dwell: Duration) {
    stop_tour(key);
    let stop = Arc::new(AtomicBool::new(false));
    tours().lock().unwrap().insert(key.to_string(), stop.clone());
    let key = key.to_string();
    std::thread::Builder::new()
        .name("ptz-tour".into())
        .spawn(move || {
            let mut failures = 0;
            'outer: while !stop.load(Ordering::Relaxed) {
                for p in &presets {
                    if stop.load(Ordering::Relaxed) {
                        break 'outer;
                    }
                    match ptz_goto(&target, p) {
                        Ok(()) => failures = 0,
                        Err(e) => {
                            failures += 1;
                            tracing::warn!("ptz tour {key}: goto {p}: {e:#}");
                            if failures >= 5 {
                                break 'outer;
                            }
                        }
                    }
                    let until = Instant::now() + dwell;
                    while Instant::now() < until && !stop.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(250));
                    }
                }
            }
            let mut t = tours().lock().unwrap();
            if t.get(&key).is_some_and(|s| Arc::ptr_eq(s, &stop)) {
                t.remove(&key);
            }
        })
        .expect("spawn ptz tour thread");
}

/// Stop the tour for `key`; true when one was running.
pub fn stop_tour(key: &str) -> bool {
    match tours().lock().unwrap().remove(key) {
        Some(s) => {
            s.store(true, Ordering::Relaxed);
            true
        }
        None => false,
    }
}

pub fn tour_running(key: &str) -> bool {
    tours().lock().unwrap().contains_key(key)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    #[test]
    fn find_cameras_suggests_auto_only_for_a_reolink_on_rtsp() {
        assert!(super::suggest_auto("Reolink", "rtsp://192.0.2.5:554/Preview_01_main"));
        assert!(super::suggest_auto("REOLINK", "rtsp://192.0.2.5/h264Preview_01_main"));
        assert!(!super::suggest_auto("Amcrest", "rtsp://192.0.2.5/cam/realmonitor?channel=1"));
        assert!(!super::suggest_auto("Reolink", "https://192.0.2.5/flv?port=1935&app=bcs&stream=channel0_sub.bcs"));
        assert!(!super::suggest_auto("", ""));
    }

    use super::*;

    #[test]
    fn answers_are_trusted_only_for_their_sender() {
        let xml = |xaddr: &str, name: &str| format!(r#"<e:Envelope xmlns:e="http://www.w3.org/2003/05/soap-envelope" xmlns:d="http://schemas.xmlsoap.org/ws/2005/04/discovery" xmlns:a="http://schemas.xmlsoap.org/ws/2004/08/addressing"><e:Body><d:ProbeMatches><d:ProbeMatch><a:EndpointReference><a:Address>urn:uuid:1</a:Address></a:EndpointReference><d:Scopes>onvif://www.onvif.org/name/{name}</d:Scopes><d:XAddrs>{xaddr}</d:XAddrs></d:ProbeMatch></d:ProbeMatches></e:Body></e:Envelope>"#);
        let from: SocketAddr = "10.1.2.3:3702".parse().unwrap();
        let mut found = Vec::new();
        // Points somewhere else: dropped.
        take_answer(&mut found, xml("http://127.0.0.1:8090/x", "a").as_bytes(), from);
        take_answer(&mut found, xml("http://10.9.9.9/onvif/device_service", "a").as_bytes(), from);
        assert!(found.is_empty());
        // On the sender: kept; its name cleaned and cut.
        let long = format!("cam%0A%1Bevil{}", "x".repeat(200));
        take_answer(&mut found, xml("http://10.1.2.3/onvif/device_service http://10.9.9.9/x", &long).as_bytes(), from);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].ip, "10.1.2.3");
        assert_eq!(found[0].xaddrs, vec!["http://10.1.2.3/onvif/device_service".to_string()]);
        assert!(found[0].name.starts_with("camevil") && found[0].name.chars().count() == 64);
    }

    #[test]
    fn several_subnets() {
        let h = parse_subnets("192.168.1.0/24, 10.0.20.0/24;10.1.2.7 192.168.1.9").unwrap();
        assert_eq!(h.len(), 254 + 254 + 1);
        assert_eq!(h[254], Ipv4Addr::new(10, 0, 20, 1));
        assert!(parse_subnets("").unwrap().is_empty());
        assert!(parse_subnets("192.168.1.0/24, bad/24").is_err());
        let many: Vec<String> = (0..17).map(|i| format!("10.0.{i}.0/24")).collect();
        assert!(parse_subnets(&many.join(",")).is_err());
        assert_eq!(split_ranges(" a, ,b;c "), vec!["a", "b", "c"]);
    }

    #[test]
    fn subnet_parsing() {
        let h = parse_subnet("192.168.1.0/24").unwrap();
        assert_eq!(h.len(), 254);
        assert_eq!(h[0], Ipv4Addr::new(192, 168, 1, 1));
        assert_eq!(*h.last().unwrap(), Ipv4Addr::new(192, 168, 1, 254));
        assert_eq!(parse_subnet("10.1.2.7").unwrap(), vec![Ipv4Addr::new(10, 1, 2, 7)]);
        assert_eq!(parse_subnet("10.0.0.5/22").unwrap().len(), 1022);
        assert!(parse_subnet("10.0.0.0/16").is_err());
        assert!(parse_subnet("nope/24").is_err());
    }

    #[test]
    fn hub_channels_pair_main_and_sub_of_the_same_camera() {
        let p = |name: &str, w: u32, h: u32, uri: &str| StreamProfile {
            name: name.into(),
            token: name.into(),
            width: w,
            height: h,
            encoding: "H264".into(),
            has_ptz: false,
            uri: Some(uri.into()),
            source: None,
        };
        // The hub seen on the LAN: two cameras, the first one larger.
        let profiles = vec![
            p("000", 5120, 1440, "rtsp://h:554/Preview_01_main"),
            p("001", 1536, 432, "rtsp://h:554/Preview_01_sub"),
            p("010", 2560, 1920, "rtsp://h:554/Preview_02_main"),
            p("011", 640, 480, "rtsp://h:554/Preview_02_sub"),
        ];
        assert_eq!(channels(&profiles), vec![(Some(0), Some(1)), (Some(2), Some(3))]);
        // With source tokens reported, those decide.
        let mut q = profiles.clone();
        for (i, x) in q.iter_mut().enumerate() {
            x.source = Some(if i < 2 { "A".into() } else { "B".into() });
            x.uri = Some(format!("rtsp://h/stream{i}"));
        }
        assert_eq!(channels(&q), vec![(Some(0), Some(1)), (Some(2), Some(3))]);
    }

    const PROBE_A: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://www.w3.org/2003/05/soap-envelope" xmlns:wsa="http://schemas.xmlsoap.org/ws/2004/08/addressing" xmlns:d="http://schemas.xmlsoap.org/ws/2005/04/discovery" xmlns:dn="http://www.onvif.org/ver10/network/wsdl">
<SOAP-ENV:Header><wsa:MessageID>uuid:1</wsa:MessageID></SOAP-ENV:Header>
<SOAP-ENV:Body><d:ProbeMatches><d:ProbeMatch>
<wsa:EndpointReference><wsa:Address>urn:uuid:2419d68a-2dd2-21b2-a205-ec71dbaa1111</wsa:Address></wsa:EndpointReference>
<d:Types>dn:NetworkVideoTransmitter tds:Device</d:Types>
<d:Scopes>onvif://www.onvif.org/type/video_encoder onvif://www.onvif.org/name/Front%20Door onvif://www.onvif.org/hardware/DB-1 onvif://www.onvif.org/location/city/home</d:Scopes>
<d:XAddrs>http://192.168.1.22:8000/onvif/device_service</d:XAddrs>
<d:MetadataVersion>1</d:MetadataVersion>
</d:ProbeMatch></d:ProbeMatches></SOAP-ENV:Body></SOAP-ENV:Envelope>"#;

    const PROBE_B: &str = r#"<?xml version="1.0"?>
<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope" xmlns:a="http://schemas.xmlsoap.org/ws/2004/08/addressing">
<s:Body><ProbeMatches xmlns="http://schemas.xmlsoap.org/ws/2005/04/discovery"><ProbeMatch>
<a:EndpointReference><a:Address>uuid:fc8a0a5e-0000-1000-8000-00408c123456</a:Address></a:EndpointReference>
<Types xmlns:dn="http://www.onvif.org/ver10/network/wsdl">dn:NetworkVideoTransmitter</Types>
<Scopes>onvif://www.onvif.org/location/country/china onvif://www.onvif.org/name/IPC-PTZ onvif://www.onvif.org/hardware/PTZ-9</Scopes>
<XAddrs>http://169.254.12.3/onvif/device_service http://192.168.1.50/onvif/device_service</XAddrs>
</ProbeMatch></ProbeMatches></s:Body></s:Envelope>"#;

    #[test]
    fn parses_probe_matches_two_vendors() {
        let a = parse_probe_matches(PROBE_A);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].name, "Front Door");
        assert_eq!(a[0].hardware, "DB-1");
        assert_eq!(a[0].location, "city/home");
        assert_eq!(a[0].ip, "192.168.1.22");
        assert!(a[0].endpoint.starts_with("urn:uuid:2419"));
        assert_eq!(a[0].types.len(), 2);
        let b = parse_probe_matches(PROBE_B);
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].name, "IPC-PTZ");
        assert_eq!(b[0].xaddrs.len(), 2);
        assert_eq!(b[0].ip, "192.168.1.50", "link-local address must lose");
        assert!(parse_probe_matches("not xml").is_empty());
    }

    #[test]
    fn dedupes_by_endpoint() {
        let mut list = Vec::new();
        for d in parse_probe_matches(PROBE_A)
            .into_iter()
            .chain(parse_probe_matches(PROBE_A))
            .chain(parse_probe_matches(PROBE_B))
        {
            merge_device(&mut list, d);
        }
        assert_eq!(list.len(), 2);
        let mut extra = parse_probe_matches(PROBE_A).remove(0);
        extra.xaddrs = vec!["http://10.0.0.5:8000/onvif/device_service".into()];
        merge_device(&mut list, extra);
        assert_eq!(list.len(), 2);
        assert_eq!(list.iter().find(|d| d.name == "Front Door").unwrap().xaddrs.len(), 2);
    }

    #[test]
    fn probe_message_is_well_formed() {
        let m = probe_message("dn:NetworkVideoTransmitter");
        let doc = roxmltree::Document::parse(&m).unwrap();
        assert!(find_desc(&doc, "Probe").is_some());
        assert_eq!(find_text(doc.root_element(), "Types").unwrap(), "dn:NetworkVideoTransmitter");
    }

    const PROFILES: &str = r#"<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope"><env:Body>
<trt:GetProfilesResponse xmlns:trt="http://www.onvif.org/ver10/media/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema">
<trt:Profiles token="000" fixed="true"><tt:Name>mainStream</tt:Name>
<tt:VideoSourceConfiguration token="vs"><tt:Name>vs</tt:Name></tt:VideoSourceConfiguration>
<tt:VideoEncoderConfiguration token="ve0"><tt:Name>e0</tt:Name><tt:Encoding>H265</tt:Encoding><tt:Resolution><tt:Width>2560</tt:Width><tt:Height>1920</tt:Height></tt:Resolution></tt:VideoEncoderConfiguration>
<tt:PTZConfiguration token="ptz0"><tt:Name>PTZ</tt:Name></tt:PTZConfiguration></trt:Profiles>
<trt:Profiles token="001" fixed="true"><tt:Name>subStream</tt:Name>
<tt:VideoEncoderConfiguration token="ve1"><tt:Name>e1</tt:Name><tt:Encoding>H264</tt:Encoding><tt:Resolution><tt:Width>640</tt:Width><tt:Height>480</tt:Height></tt:Resolution></tt:VideoEncoderConfiguration>
<tt:PTZConfiguration token="ptz0"><tt:Name>PTZ</tt:Name></tt:PTZConfiguration></trt:Profiles>
</trt:GetProfilesResponse></env:Body></env:Envelope>"#;

    const PROFILES_NO_PTZ: &str = r#"<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope"><s:Body>
<GetProfilesResponse xmlns="http://www.onvif.org/ver10/media/wsdl" xmlns:t="http://www.onvif.org/ver10/schema">
<Profiles token="Profile_1"><t:Name>Profile_1</t:Name><t:VideoEncoderConfiguration token="v"><t:Name>v</t:Name><t:Encoding>H264</t:Encoding><t:Resolution><t:Width>1920</t:Width><t:Height>1080</t:Height></t:Resolution></t:VideoEncoderConfiguration></Profiles>
</GetProfilesResponse></s:Body></s:Envelope>"#;

    #[test]
    fn parses_profiles_with_and_without_ptz() {
        let p = parse_profiles(PROFILES);
        assert_eq!(p.len(), 2);
        assert_eq!((p[0].token.as_str(), p[0].width, p[0].height, p[0].encoding.as_str()), ("000", 2560, 1920, "H265"));
        assert!(p[0].has_ptz && p[1].has_ptz);
        let q = parse_profiles(PROFILES_NO_PTZ);
        assert_eq!(q.len(), 1);
        assert!(!q[0].has_ptz);
        assert_eq!(q[0].name, "Profile_1");
    }

    #[test]
    fn parses_stream_uri_and_strips_credentials() {
        let xml = r#"<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope"><s:Body><trt:GetStreamUriResponse xmlns:trt="http://www.onvif.org/ver10/media/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema"><trt:MediaUri><tt:Uri>rtsp://admin:secret@10.1.1.9:554/Preview_01_main</tt:Uri><tt:InvalidAfterConnect>false</tt:InvalidAfterConnect></trt:MediaUri></trt:GetStreamUriResponse></s:Body></s:Envelope>"#;
        let u = parse_stream_uri(xml).unwrap();
        let clean = clean_stream_uri(&u, "192.168.1.22").unwrap();
        assert_eq!(clean, "rtsp://192.168.1.22:554/Preview_01_main");
        assert!(!clean.contains("secret"));
        assert_eq!(clean_stream_uri("rtsp://192.168.1.22/x", "192.168.1.22").as_deref(), Some("rtsp://192.168.1.22/x"));
        for ok in ["rtsps://h/x", "http://h/x", "https://h/x"] {
            assert!(clean_stream_uri(ok, "h").is_some(), "{ok}");
        }
        for bad in ["file:///etc/passwd", "concat:a|b", "ftp://h/x", "not a url", ""] {
            assert_eq!(clean_stream_uri(bad, "h"), None, "{bad}");
        }
    }

    fn prof(token: &str, w: u32, h: u32, enc: &str, uri: bool) -> StreamProfile {
        StreamProfile {
            name: token.into(),
            token: token.into(),
            width: w,
            height: h,
            encoding: enc.into(),
            has_ptz: false,
            uri: uri.then(|| format!("rtsp://h/{token}")),
            source: None,
        }
    }

    #[test]
    fn main_sub_selection() {
        let p = [
            prof("a", 640, 480, "H264", true),
            prof("b", 2560, 1440, "H265", true),
            prof("c", 1280, 720, "H264", true),
            prof("d", 3840, 2160, "H264", false),
        ];
        assert_eq!(select_main_sub(&p), (Some(1), Some(0)));
        assert_eq!(select_main_sub(&[prof("a", 1920, 1080, "H264", true)]), (Some(0), None));
        let same = [prof("a", 1920, 1080, "H264", true), prof("b", 1920, 1080, "H264", true)];
        assert_eq!(select_main_sub(&same), (Some(0), None));
        let j = [prof("j", 3840, 2160, "JPEG", true), prof("v", 1280, 720, "H264", true)];
        assert_eq!(select_main_sub(&j), (Some(1), None));
        assert_eq!(select_main_sub(&[prof("j", 640, 480, "JPEG", true)]), (Some(0), None));
        assert_eq!(select_main_sub(&[]), (None, None));
    }

    #[test]
    fn parses_device_info_and_services() {
        let info = r#"<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope"><s:Body><tds:GetDeviceInformationResponse xmlns:tds="http://www.onvif.org/ver10/device/wsdl"><tds:Manufacturer>Acme</tds:Manufacturer><tds:Model>X1</tds:Model><tds:FirmwareVersion>v3.1</tds:FirmwareVersion><tds:SerialNumber>S123</tds:SerialNumber><tds:HardwareId>H1</tds:HardwareId></tds:GetDeviceInformationResponse></s:Body></s:Envelope>"#;
        let i = parse_device_information(info).unwrap();
        assert_eq!(
            (i.manufacturer.as_str(), i.model.as_str(), i.firmware.as_str(), i.serial.as_str()),
            ("Acme", "X1", "v3.1", "S123")
        );
        let caps = r#"<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope"><s:Body><tds:GetCapabilitiesResponse xmlns:tds="http://www.onvif.org/ver10/device/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema"><tds:Capabilities><tt:Media><tt:XAddr>http://1.2.3.4/onvif/media</tt:XAddr></tt:Media><tt:PTZ><tt:XAddr>http://1.2.3.4/onvif/ptz</tt:XAddr></tt:PTZ></tds:Capabilities></tds:GetCapabilitiesResponse></s:Body></s:Envelope>"#;
        assert_eq!(parse_service_xaddr(caps, "PTZ", "/ptz/wsdl").unwrap(), "http://1.2.3.4/onvif/ptz");
        let svcs = r#"<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope"><s:Body><tds:GetServicesResponse xmlns:tds="http://www.onvif.org/ver10/device/wsdl"><tds:Service><tds:Namespace>http://www.onvif.org/ver10/media/wsdl</tds:Namespace><tds:XAddr>http://1.2.3.4/m</tds:XAddr></tds:Service></tds:GetServicesResponse></s:Body></s:Envelope>"#;
        assert_eq!(parse_service_xaddr(svcs, "Media", "/media/wsdl").unwrap(), "http://1.2.3.4/m");
        assert!(parse_service_xaddr(svcs, "PTZ", "/ptz/wsdl").is_none());
    }

    #[test]
    fn parses_presets() {
        let xml = r#"<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope"><s:Body><tptz:GetPresetsResponse xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema">
<tptz:Preset token="1"><tt:Name>Gate</tt:Name><tt:PTZPosition><tt:PanTilt x="0.1" y="0.2"/></tt:PTZPosition></tptz:Preset>
<tptz:Preset token="2"><tt:Name>Driveway</tt:Name></tptz:Preset>
<tptz:Preset token="3"/></tptz:GetPresetsResponse></s:Body></s:Envelope>"#;
        let p = parse_presets(xml);
        assert_eq!(
            p,
            vec![
                Preset { token: "1".into(), name: "Gate".into() },
                Preset { token: "2".into(), name: "Driveway".into() },
                Preset { token: "3".into(), name: "3".into() },
            ]
        );
    }

    fn wrapped(body: &str) -> String {
        format!("<s:Envelope xmlns:s=\"http://www.w3.org/2003/05/soap-envelope\"><s:Body>{body}</s:Body></s:Envelope>")
    }

    #[test]
    fn ptz_envelopes_are_well_formed() {
        let m = body_continuous_move("Profile<1>", 2.0, -0.5, f64::NAN, Some(Duration::from_millis(500)));
        let xml = wrapped(&m);
        let doc = roxmltree::Document::parse(&xml).unwrap();
        let cm = find_desc(&doc, "ContinuousMove").unwrap();
        assert_eq!(cm.tag_name().namespace(), Some(NS_PTZ));
        assert_eq!(find_text(cm, "ProfileToken").unwrap(), "Profile<1>");
        assert_eq!(find_text(cm, "Timeout").unwrap(), "PT0.5S");
        let pt = find_desc(&doc, "PanTilt").unwrap();
        assert_eq!(pt.tag_name().namespace(), Some(NS_SCHEMA));
        assert_eq!((pt.attribute("x"), pt.attribute("y")), (Some("1.000"), Some("-0.500")));
        assert_eq!(find_desc(&doc, "Zoom").unwrap().attribute("x"), Some("0.000"));
        let no_to = wrapped(&body_continuous_move("p", 0.0, 0.0, 0.0, None));
        assert!(find_desc(&roxmltree::Document::parse(&no_to).unwrap(), "Timeout").is_none());
        let no_zoom = wrapped(&body_continuous("p", 0.3, 0.0, None, None));
        let doc = roxmltree::Document::parse(&no_zoom).unwrap();
        assert!(find_desc(&doc, "Zoom").is_none() && find_desc(&doc, "PanTilt").is_some());

        let g = wrapped(&body_goto_preset("p1", "7"));
        let doc = roxmltree::Document::parse(&g).unwrap();
        let n = find_desc(&doc, "GotoPreset").unwrap();
        assert_eq!(n.tag_name().namespace(), Some(NS_PTZ));
        assert_eq!(find_text(n, "PresetToken").unwrap(), "7");

        for body in [
            body_stop("p"),
            body_get_presets("p"),
            body_set_preset("p", "A & B"),
            body_remove_preset("p", "3"),
            body_get_status("p"),
            body_absolute_move("p", 0.1, 0.2, 0.3),
            body_get_stream_uri("p"),
            body_get_profiles(),
        ] {
            roxmltree::Document::parse(&wrapped(&body)).unwrap();
        }
        let s = wrapped(&body_set_preset("p", "A & B"));
        let doc = roxmltree::Document::parse(&s).unwrap();
        assert_eq!(find_text(doc.root_element(), "PresetName").unwrap(), "A & B");
    }

    #[test]
    fn target_uses_url_credentials_as_fallback() {
        let mut cfg: CameraConfig =
            toml::from_str("name = \"c\"\nurl = \"rtsp://u:p%40x@10.0.0.2:554/s\"\nonvif_port = 8000\n").unwrap();
        let t = target_from_config(&cfg).unwrap();
        assert_eq!((t.host.as_str(), t.port, t.username.as_str(), t.password.as_str()), ("10.0.0.2", 8000, "u", "p@x"));
        cfg.onvif_port = None;
        assert!(target_from_config(&cfg).is_err());
    }

    #[test]
    fn toml_block_has_no_real_password() {
        let v = serde_json::json!({"name":"Doorbell","url":"rtsp://h/main","sub_url":"rtsp://h/sub","onvif_port":8000,"username":"admin"});
        let t = toml_block(&v, "");
        assert!(t.contains("sub_url = \"rtsp://h/sub\"") && t.contains("onvif_port = 8000") && t.contains("CHANGE_ME"));
        toml::from_str::<toml::Value>(&t).unwrap();
    }

    const NODES_FULL: &str = r#"<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope"><s:Body><tptz:GetNodesResponse xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema"><tptz:PTZNode token="n1"><tt:Name>n</tt:Name><tt:SupportedPTZSpaces>
<tt:AbsolutePanTiltPositionSpace><tt:URI>http://www.onvif.org/ver10/tptz/PanTiltSpaces/PositionGenericSpace</tt:URI></tt:AbsolutePanTiltPositionSpace>
<tt:RelativePanTiltTranslationSpace><tt:URI>http://www.onvif.org/ver10/tptz/PanTiltSpaces/TranslationGenericSpace</tt:URI></tt:RelativePanTiltTranslationSpace>
<tt:RelativePanTiltTranslationSpace><tt:URI>http://www.onvif.org/ver10/tptz/PanTiltSpaces/TranslationSpaceFov</tt:URI><tt:XRange><tt:Min>-100</tt:Min><tt:Max>100</tt:Max></tt:XRange></tt:RelativePanTiltTranslationSpace>
<tt:RelativeZoomTranslationSpace><tt:URI>http://www.onvif.org/ver10/tptz/ZoomSpaces/TranslationGenericSpace</tt:URI></tt:RelativeZoomTranslationSpace>
<tt:ContinuousPanTiltVelocitySpace><tt:URI>http://www.onvif.org/ver10/tptz/PanTiltSpaces/VelocityGenericSpace</tt:URI></tt:ContinuousPanTiltVelocitySpace>
<tt:ContinuousZoomVelocitySpace><tt:URI>http://www.onvif.org/ver10/tptz/ZoomSpaces/VelocityGenericSpace</tt:URI></tt:ContinuousZoomVelocitySpace>
</tt:SupportedPTZSpaces></tptz:PTZNode></tptz:GetNodesResponse></s:Body></s:Envelope>"#;

    const NODES_PAN_ONLY: &str = r#"<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope"><s:Body><tptz:GetNodesResponse xmlns:tptz="http://www.onvif.org/ver20/ptz/wsdl" xmlns:tt="http://www.onvif.org/ver10/schema"><tptz:PTZNode token="n1"><tt:SupportedPTZSpaces>
<tt:ContinuousPanTiltVelocitySpace><tt:URI>http://www.onvif.org/ver10/tptz/PanTiltSpaces/VelocityGenericSpace</tt:URI></tt:ContinuousPanTiltVelocitySpace>
</tt:SupportedPTZSpaces></tptz:PTZNode></tptz:GetNodesResponse></s:Body></s:Envelope>"#;

    #[test]
    fn nodes_describe_capabilities() {
        let c = parse_nodes(NODES_FULL);
        assert!(c.ptz && c.pan_tilt && c.zoom && c.aim_zoom);
        assert_eq!(c.aim, Some(AimSpace::Fov { range: 100.0 }));
        let p = parse_nodes(NODES_PAN_ONLY);
        assert!(p.ptz && p.pan_tilt && !p.zoom && p.aim.is_none() && !p.aim_zoom);
        assert_eq!(parse_nodes("<x/>"), PtzCaps::default());
        assert_eq!(parse_nodes("not xml"), PtzCaps::default());
    }

    #[test]
    fn aim_point_and_box_math() {
        let c = parse_nodes(NODES_FULL);
        // Center: no move. Right of center: pan right. Above center: tilt up (positive).
        let m = aim_move(&c, 0.5, 0.5, None).unwrap();
        assert_eq!((m.pan, m.tilt, m.zoom), (0.0, 0.0, None));
        let m = aim_move(&c, 1.0, 0.0, None).unwrap();
        assert_eq!((m.pan, m.tilt), (50.0, 50.0));
        assert_eq!(m.space, FOV_SPACE);
        // A small box zooms in more than a large one.
        let small = aim_move(&c, 0.25, 0.25, Some((0.1, 0.1))).unwrap().zoom.unwrap();
        let big = aim_move(&c, 0.25, 0.25, Some((0.6, 0.4))).unwrap().zoom.unwrap();
        assert!(small > big && big > 0.0 && small <= 0.5);
        // Whole picture: no zoom.
        assert_eq!(aim_move(&c, 0.5, 0.5, Some((1.0, 1.0))).unwrap().zoom, None);
        // Bad input and unsupported cameras.
        assert!(aim_move(&c, 1.5, 0.5, None).is_err());
        assert!(aim_move(&c, f64::NAN, 0.5, None).is_err());
        assert!(aim_move(&c, 0.5, 0.5, Some((0.0, 0.2))).is_err());
        assert_eq!(aim_move(&parse_nodes(NODES_PAN_ONLY), 0.5, 0.5, None), Err("aim not supported"));
        // Generic space without zoom support: pan/tilt only.
        let g = PtzCaps { ptz: true, pan_tilt: true, aim: Some(AimSpace::Generic), ..Default::default() };
        let m = aim_move(&g, 0.0, 1.0, Some((0.1, 0.1))).unwrap();
        assert_eq!(m.zoom, None);
        assert!(m.pan < 0.0 && m.tilt < 0.0 && m.space == GENERIC_SPACE);
    }

    #[test]
    fn relative_move_body() {
        let m = AimMove { pan: 12.5, tilt: -3.0, zoom: Some(0.25), space: FOV_SPACE };
        let b = body_relative_move("tok<1>", &m);
        assert!(b.contains("<tptz:RelativeMove "));
        assert!(b.contains("<tptz:ProfileToken>tok&lt;1&gt;</tptz:ProfileToken>"));
        assert!(b.contains("<tt:PanTilt x=\"12.500\" y=\"-3.000\" space=\"http://www.onvif.org/ver10/tptz/PanTiltSpaces/TranslationSpaceFov\"/>"));
        assert!(b.contains("<tt:Zoom x=\"0.250\"/>"));
        let b2 = body_relative_move("t", &AimMove { zoom: None, ..m });
        assert!(!b2.contains("tt:Zoom"));
        assert!(roxmltree::Document::parse(&format!("<r>{}</r>", b)).is_ok());
    }

    fn test_cfg(url: &str) -> CameraConfig {
        serde_json::from_value(serde_json::json!({ "name": "a", "url": url })).unwrap()
    }

    #[test]
    fn find_wanted_only_for_network_cameras_without_port() {
        let mut c = test_cfg("rtsp://u:p@10.0.0.5:554/stream0");
        assert!(find_wanted(&c));
        c.onvif_port = Some(80);
        assert!(!find_wanted(&c));
        c.onvif_port = None;
        c.reolink_channel = Some(0);
        assert!(!find_wanted(&c));
        c.reolink_channel = None;
        c.url = "lavfi://testsrc".into();
        assert!(!find_wanted(&c));
    }

    #[test]
    fn find_backoff_and_retry_rules() {
        let t0 = Instant::now();
        let mk = |fp: &str, port, scanning, at| FindEntry { fingerprint: fp.into(), port, sure: true, at, scanning };
        assert!(find_due(None, "a", t0));
        // running: never start a second one
        assert!(!find_due(Some(&mk("a", None, true, t0)), "a", t0 + FIND_BACKOFF * 2));
        // found: done
        assert!(!find_due(Some(&mk("a", Some(80), false, t0)), "a", t0 + FIND_BACKOFF * 2));
        // nothing found: wait 6 h
        let none = mk("a", None, false, t0);
        assert!(!find_due(Some(&none), "a", t0 + Duration::from_secs(3600)));
        assert!(find_due(Some(&none), "a", t0 + FIND_BACKOFF));
        // settings changed: search again at once
        assert!(find_due(Some(&none), "b", t0));
        assert!(!find_due(Some(&mk("a", None, true, t0)), "b", t0));
    }

    #[test]
    fn port_order_is_common_first_and_unique() {
        assert_eq!(ONVIF_PORTS[0], 80);
        let mut v = ONVIF_PORTS.to_vec();
        v.sort();
        v.dedup();
        assert_eq!(v.len(), ONVIF_PORTS.len());
    }

    #[test]
    fn onvif_answers_are_told_from_other_web_servers() {
        assert!(looks_like_onvif(&Ok("<x><SystemDateAndTime/></x>".into())));
        assert!(looks_like_onvif(&Err("HTTP 401 unauthorized (check username/password)".into())));
        assert!(looks_like_onvif(&Err("Sender not authorized (HTTP 400)".into())));
        assert!(!looks_like_onvif(&Err("HTTP 404".into())));
        assert!(!looks_like_onvif(&Err("connect 10.0.0.5:80: refused".into())));
        assert!(!looks_like_onvif(&Ok("<html>router</html>".into())));
    }

    #[test]
    fn effective_cfg_uses_found_port_only_when_unset() {
        let mut c = test_cfg("rtsp://10.9.9.9:554/s");
        let id = 987_654;
        assert_eq!(effective_cfg(id, &c).onvif_port, None);
        find_cache().lock().unwrap().insert(id, FindEntry { fingerprint: find_fingerprint(&c), port: Some(8080), sure: true, at: Instant::now(), scanning: false });
        assert_eq!(effective_cfg(id, &c).onvif_port, Some(8080));
        c.onvif_port = Some(2020);
        assert_eq!(effective_cfg(id, &c).onvif_port, Some(2020));
        c.onvif_port = None;
        c.username = "other".into();
        assert_eq!(effective_cfg(id, &c).onvif_port, None);
    }

    #[test]
    fn probe_finds_a_listening_onvif_port() {
        use std::io::Write;
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for conn in l.incoming() {
                let Ok(mut s) = conn else { break };
                let _ = crate::test_ports::read_http_request(&mut s);
                let body = "<s:Envelope xmlns:s=\"http://www.w3.org/2003/05/soap-envelope\"><s:Body><tds:GetSystemDateAndTimeResponse xmlns:tds=\"x\"><tds:SystemDateAndTime/></tds:GetSystemDateAndTimeResponse></s:Body></s:Envelope>";
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/soap+xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body);
            }
        });
        assert_eq!(probe_ports("127.0.0.1", &[1, port]), Some(port));
        assert_eq!(probe_ports("127.0.0.1", &[1]), None);
    }

    /// A camera that echoes the WS-Security header in its faults: the PTZ
    /// error kept for admins (capabilities cache), a PTZ call's error and an
    /// inspection's error hold none of it.
    #[test]
    fn ptz_and_inspect_errors_hold_no_echoed_security_header() {
        use crate::onvif::echo_device;
        // Answers the lookups (with the header echoed in each), faults the rest.
        let (port, sent) = echo_device::start_with("400 Bad Request", |req, port| {
            if req.contains("GetCapabilities") {
                Some(format!("<tds:GetCapabilitiesResponse xmlns:tds=\"http://www.onvif.org/ver10/device/wsdl\" xmlns:tt=\"{NS_SCHEMA}\"><tds:Capabilities><tt:Media><tt:XAddr>http://127.0.0.1:{port}/onvif/media</tt:XAddr></tt:Media><tt:PTZ><tt:XAddr>http://127.0.0.1:{port}/onvif/ptz</tt:XAddr></tt:PTZ></tds:Capabilities></tds:GetCapabilitiesResponse>"))
            } else if req.contains("GetProfiles") {
                Some(format!("<trt:GetProfilesResponse xmlns:trt=\"{NS_MEDIA}\" xmlns:tt=\"{NS_SCHEMA}\"><trt:Profiles token=\"p1\"><tt:Name>main</tt:Name><tt:VideoEncoderConfiguration><tt:Encoding>H264</tt:Encoding><tt:Resolution><tt:Width>1920</tt:Width><tt:Height>1080</tt:Height></tt:Resolution></tt:VideoEncoderConfiguration><tt:PTZConfiguration token=\"z\"/></trt:Profiles></trt:GetProfilesResponse>"))
            } else if req.contains("GetDeviceInformation") {
                Some(format!("<tds:GetDeviceInformationResponse xmlns:tds=\"http://www.onvif.org/ver10/device/wsdl\"><tds:Manufacturer>Example</tds:Manufacturer><tds:Model>Cam 1</tds:Model><tds:FirmwareVersion>1.0</tds:FirmwareVersion><tds:SerialNumber>S1</tds:SerialNumber><tds:HardwareId>H1</tds:HardwareId></tds:GetDeviceInformationResponse>"))
            } else {
                None
            }
        });
        let mut c: CameraConfig = toml::from_str(&format!("name = \"c\"\nurl = \"rtsp://127.0.0.1:554/s\"\nonvif_port = {port}\n")).unwrap();
        c.username = echo_device::USER.into();
        c.password = echo_device::PASS.into();
        // The capabilities error kept for admins (GetNodes faults).
        let id = 9_000_123;
        let err = check_caps(id, &c).error.expect("an error is kept");
        assert!(err.contains("SOAP fault: Sender not Authorized"), "{err}");
        echo_device::assert_clean(&err, &sent);
        echo_device::assert_clean(&cached_any(id).unwrap().error.unwrap(), &sent);
        // A PTZ call's error (GetPresets faults), and the log lines meanwhile.
        let t = target_from_config(&c).unwrap();
        let (r, logs) = echo_device::capture_logs(|| ptz_presets(&t));
        let pe = r.unwrap_err();
        assert!(format!("{pe:#}").contains("SOAP fault: Sender not Authorized"), "{pe:#}");
        echo_device::assert_clean(&format!("{pe:#} / {pe:?}"), &sent);
        echo_device::assert_clean(&logs, &sent);
        // An inspection read from answers that carry the header (GetStreamUri faults:
        // logged), and what it gives the page.
        let (i, logs) = echo_device::capture_logs(|| inspect(&format!("http://127.0.0.1:{port}/onvif/device_service"), echo_device::USER, echo_device::PASS));
        let i = i.expect("the lookups answer");
        assert_eq!(i.info.model, "Cam 1");
        assert_eq!(i.profiles.len(), 1);
        // (The suggested camera carries the user name the admin typed, on purpose.)
        echo_device::assert_clean_but_user(&serde_json::to_string(&i).unwrap(), &sent);
        echo_device::assert_clean_but_user(&format!("{i:?}"), &sent);
        assert!(logs.contains("GetStreamUri"), "{logs}");
        echo_device::assert_clean(&logs, &sent);
    }

    /// A local port that answers every request with this.
    fn answering(status: &str, body: &str, extra: &str) -> u16 {
        use std::io::Write;
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let reply = format!("HTTP/1.1 {status}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        std::thread::spawn(move || {
            for conn in l.incoming() {
                let Ok(mut s) = conn else { break };
                let _ = crate::test_ports::read_http_request(&mut s);
                let _ = s.write_all(reply.as_bytes());
            }
        });
        port
    }

    /// A PTZ camera that hangs up, without a byte, on any ContinuousMove that
    /// `hangs_up` matches (as Tapo cameras do), and answers everything else.
    /// Returns the port and the moves and stops it was sent.
    fn picky_ptz_camera(hangs_up: fn(&str) -> bool) -> (u16, Arc<Mutex<Vec<String>>>) {
        picky_ptz_camera_with(hangs_up, "")
    }

    /// The same, with these SupportedPTZSpaces in its GetNodes answer.
    fn picky_ptz_camera_with(hangs_up: fn(&str) -> bool, spaces: &'static str) -> (u16, Arc<Mutex<Vec<String>>>) {
        picky_ptz_camera_full(hangs_up, |_| false, spaces)
    }

    /// The same, also answering a SOAP fault (HTTP 500) to any ContinuousMove
    /// that `faults` matches, and to a GotoPreset of preset "missing".
    fn picky_ptz_camera_full(hangs_up: fn(&str) -> bool, faults: fn(&str) -> bool, spaces: &'static str) -> (u16, Arc<Mutex<Vec<String>>>) {
        use std::io::Write;
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for conn in l.incoming() {
                let Ok(mut s) = conn else { break };
                let (_, body) = crate::test_ports::read_http_request(&mut s);
                let req = String::from_utf8_lossy(&body).into_owned();
                let inner = if req.contains("GetCapabilities") {
                    format!("<tds:GetCapabilitiesResponse xmlns:tds=\"http://www.onvif.org/ver10/device/wsdl\" xmlns:tt=\"{NS_SCHEMA}\"><tds:Capabilities><tt:Media><tt:XAddr>http://127.0.0.1:{port}/onvif/media</tt:XAddr></tt:Media><tt:PTZ><tt:XAddr>http://127.0.0.1:{port}/onvif/ptz</tt:XAddr></tt:PTZ></tds:Capabilities></tds:GetCapabilitiesResponse>")
                } else if req.contains("GetProfiles") {
                    format!("<trt:GetProfilesResponse xmlns:trt=\"{NS_MEDIA}\" xmlns:tt=\"{NS_SCHEMA}\"><trt:Profiles token=\"p1\"><tt:Name>main</tt:Name><tt:PTZConfiguration token=\"z\"/></trt:Profiles></trt:GetProfilesResponse>")
                } else if req.contains("GetNodes") {
                    let sp = if spaces.is_empty() { String::new() } else { format!("<tt:SupportedPTZSpaces>{spaces}</tt:SupportedPTZSpaces>") };
                    format!("<tptz:GetNodesResponse xmlns:tptz=\"{NS_PTZ}\" xmlns:tt=\"{NS_SCHEMA}\"><tptz:PTZNode token=\"n\">{sp}</tptz:PTZNode></tptz:GetNodesResponse>")
                } else if req.contains("ContinuousMove") || req.contains("RelativeMove") || req.contains("<tptz:Stop") {
                    let op = ["ContinuousMove", "RelativeMove", "Stop"].into_iter().find(|o| req.contains(o)).unwrap();
                    let mut what = op.to_string();
                    if req.contains("<tt:Zoom") {
                        what.push_str("+zoom");
                    }
                    if req.contains("Timeout") {
                        what.push_str("+timeout");
                    }
                    if op == "RelativeMove" {
                        // The step as sent: "x y space-name".
                        let doc = roxmltree::Document::parse(&req).unwrap();
                        let pt = find_desc(&doc, "PanTilt").unwrap();
                        let space = pt.attribute("space").unwrap_or("").rsplit('/').next().unwrap();
                        what.push_str(&format!(" {} {} {space}", pt.attribute("x").unwrap(), pt.attribute("y").unwrap()));
                    }
                    log.lock().unwrap().push(what);
                    if op == "ContinuousMove" && hangs_up(&req) {
                        continue; // drop the connection without a word
                    }
                    if op == "ContinuousMove" && faults(&req) {
                        let _ = write!(s, "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/soap+xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", PICKY_FAULT.len(), PICKY_FAULT);
                        continue;
                    }
                    format!("<tptz:{op}Response xmlns:tptz=\"{NS_PTZ}\"/>")
                } else if req.contains("GotoPreset") && req.contains(">missing<") {
                    log.lock().unwrap().push("GotoPreset missing".into());
                    let _ = write!(s, "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/soap+xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", PICKY_FAULT.len(), PICKY_FAULT);
                    continue;
                } else {
                    format!("<tds:GetSystemDateAndTimeResponse xmlns:tds=\"http://www.onvif.org/ver10/device/wsdl\"/>")
                };
                let body = format!("<s:Envelope xmlns:s=\"http://www.w3.org/2003/05/soap-envelope\"><s:Body>{inner}</s:Body></s:Envelope>");
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/soap+xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body);
            }
        });
        (port, seen)
    }

    const PICKY_FAULT: &str = "<s:Envelope xmlns:s=\"http://www.w3.org/2003/05/soap-envelope\"><s:Body><s:Fault><s:Code><s:Value>s:Receiver</s:Value></s:Code><s:Reason><s:Text>busy</s:Text></s:Reason></s:Fault></s:Body></s:Envelope>";

    fn picky_target(port: u16) -> PtzTarget {
        let c: CameraConfig = toml::from_str(&format!("name = \"c\"\nurl = \"rtsp://127.0.0.1:554/s\"\nonvif_port = {port}\nusername = \"u\"\npassword = \"p\"\n")).unwrap();
        target_from_config(&c).unwrap()
    }

    /// A camera's reply to `req`: its PTZ and media services to anyone, a
    /// refused sign-in (HTTP 401) to everything else (a wrong ONVIF password).
    fn lists_ptz_refuses_rest(req: &str, port: u16) -> String {
        if req.contains("GetCapabilities") {
            let b = format!("<s:Envelope xmlns:s=\"http://www.w3.org/2003/05/soap-envelope\"><s:Body><tds:GetCapabilitiesResponse xmlns:tds=\"http://www.onvif.org/ver10/device/wsdl\" xmlns:tt=\"{NS_SCHEMA}\"><tds:Capabilities><tt:Media><tt:XAddr>http://127.0.0.1:{port}/onvif/media</tt:XAddr></tt:Media><tt:PTZ><tt:XAddr>http://127.0.0.1:{port}/onvif/ptz</tt:XAddr></tt:PTZ></tds:Capabilities></tds:GetCapabilitiesResponse></s:Body></s:Envelope>");
            format!("HTTP/1.1 200 OK\r\nContent-Type: application/soap+xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len())
        } else {
            "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
        }
    }

    #[test]
    fn a_check_for_new_settings_is_not_held_up_or_undone_by_one_for_old_settings() {
        // The first question is answered slowly (the old settings' check),
        // everything else at once.
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let n = asked.clone();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let n = n.clone();
                std::thread::spawn(move || {
                    let mut s = s;
                    let (_, body) = crate::test_ports::read_http_request(&mut s);
                    if n.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                        std::thread::sleep(Duration::from_millis(6500));
                    }
                    let _ = std::io::Write::write_all(&mut s, lists_ptz_refuses_rest(&String::from_utf8_lossy(&body), port).as_bytes());
                });
            }
        });
        let cfg = |pw: &str| -> CameraConfig { toml::from_str(&format!("name = \"c\"\nurl = \"rtsp://127.0.0.1:554/s\"\nonvif_port = {port}\nusername = \"u\"\npassword = \"{pw}\"\n")).unwrap() };
        let (old, new) = (cfg("old"), cfg("new"));
        let first = check_caps(9_104, &old);
        assert!(first.error.is_some() && !first.refused, "gave up waiting: {first:?}");
        // New settings while the old check still runs: checked now.
        let e = check_caps(9_104, &new);
        assert!(e.refused && e.fingerprint == fingerprint(&new), "{e:?}");
        // The old check's late answer does not replace the new one.
        std::thread::sleep(Duration::from_millis(3000));
        let kept = cached_any(9_104).unwrap();
        assert_eq!(kept.fingerprint, fingerprint(&new), "{kept:?}");
    }

    #[test]
    fn a_refused_sign_in_is_asked_again_only_hours_later() {
        // A camera that lists its PTZ service to anyone but refuses the
        // sign-in for the rest (a wrong ONVIF password).
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let mut s = s;
                let (_, body) = crate::test_ports::read_http_request(&mut s);
                let _ = std::io::Write::write_all(&mut s, lists_ptz_refuses_rest(&String::from_utf8_lossy(&body), port).as_bytes());
            }
        });
        let cfg: CameraConfig = toml::from_str(&format!("name = \"c\"\nurl = \"rtsp://127.0.0.1:554/s\"\nonvif_port = {port}\nusername = \"u\"\npassword = \"wrong\"\n")).unwrap();
        let e = check_caps(9_101, &cfg);
        assert!(e.error.is_some() && e.refused, "{e:?}");
        assert!(!e.due_again(), "not asked again a minute later");
        assert!(e.at.elapsed() < FAILED_RETRY && REFUSED_RETRY >= Duration::from_secs(3600));
        // A camera that is off is not a refusal: asked again a minute later.
        let off = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let cfg_off: CameraConfig = toml::from_str(&format!("name = \"c\"\nurl = \"rtsp://127.0.0.1:554/s\"\nonvif_port = {off}\nusername = \"u\"\npassword = \"p\"\n")).unwrap();
        let e = check_caps(9_102, &cfg_off);
        assert!(e.error.is_some() && !e.refused, "{e:?}");
        // A slow camera: the check gives up waiting after 5 s, but its own
        // answer (refused) is kept when it comes, and no second check starts.
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let slow = l.local_addr().unwrap().port();
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let n = asked.clone();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                // (Each connection on its own thread: a second check would be
                // seen at once, not wait behind the slow first answer.)
                let n = n.clone();
                std::thread::spawn(move || {
                    let mut s = s;
                    let (_, body) = crate::test_ports::read_http_request(&mut s);
                    if n.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                        std::thread::sleep(Duration::from_millis(6500));
                    }
                    let _ = std::io::Write::write_all(&mut s, lists_ptz_refuses_rest(&String::from_utf8_lossy(&body), slow).as_bytes());
                });
            }
        });
        let cfg_slow: CameraConfig = toml::from_str(&format!("name = \"c\"\nurl = \"rtsp://127.0.0.1:554/s\"\nonvif_port = {slow}\nusername = \"u\"\npassword = \"p\"\n")).unwrap();
        let e = check_caps(9_103, &cfg_slow);
        assert!(e.error.is_some() && !e.refused, "gave up waiting: {e:?}");
        let again = check_caps(9_103, &cfg_slow);
        assert!(again.error.is_some(), "{again:?}");
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1, "no second check while one runs");
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(20) && !cached_any(9_103).is_some_and(|x| x.refused) {
            std::thread::sleep(Duration::from_millis(100));
        }
        let late = cached_any(9_103).unwrap();
        assert!(late.refused && !late.due_again(), "the late answer is kept: {late:?}");
        // Fixing the password (even one of the same length) is new settings.
        let mut fixed = cfg.clone();
        fixed.password = "right".into();
        assert_ne!(fingerprint(&cfg), fingerprint(&fixed));
    }

    #[test]
    fn a_port_found_only_by_its_401_is_no_ptz_not_a_wrong_password() {
        // A web page with a password (HTTP 401, no SOAP) on the port the search
        // found: a refusal there is not ONVIF saying the password is wrong.
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let n = asked.clone();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let mut s = s;
                let (_, body) = crate::test_ports::read_http_request(&mut s);
                if !String::from_utf8_lossy(&body).contains("GetSystemDateAndTime") {
                    n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                let _ = std::io::Write::write_all(&mut s, b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"x\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
        });
        // (No port of its own: the search found this one.)
        let c = test_cfg("rtsp://u:p@127.0.0.1:554/s");
        assert!(probe_ports_sure("127.0.0.1", &[port]) == Some((port, false)), "only a 401: not sure");
        for (id, sure) in [(9_106usize, false), (9_107usize, true)] {
            find_cache().lock().unwrap().insert(id, FindEntry { fingerprint: find_fingerprint(&c), port: Some(port), sure, at: Instant::now(), scanning: false });
            let eff = effective_cfg(id, &c);
            assert_eq!(eff.onvif_port, Some(port));
            assert_eq!(found_unsure(id, &eff), !sure);
            asked.store(0, std::sync::atomic::Ordering::SeqCst);
            let e = check_caps(id, &eff);
            if sure {
                // A port that gave a SOAP answer: its refusal is a wrong password.
                assert!(e.refused && e.error.is_some(), "{e:?}");
            } else {
                assert!(!e.refused && e.error.is_none() && !e.caps.ptz, "no PTZ, no note: {e:?}");
                assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1, "asked once, not again with a fresh session");
            }
        }
        // A port set by hand is never unsure, also when an old search found the
        // same port only by its 401: the camera's own port drops that answer.
        let mut own = c.clone();
        own.onvif_port = Some(port);
        find_cache().lock().unwrap().insert(9_108, FindEntry { fingerprint: find_fingerprint(&own), port: Some(port), sure: false, at: Instant::now(), scanning: false });
        // (First as found: "no PTZ" is kept for those settings.)
        let found = effective_cfg(9_108, &c);
        assert!(!check_caps(9_108, &found).refused);
        assert!(cached_caps(9_108, &fingerprint(&found)).is_some());
        let eff = effective_cfg(9_108, &own);
        assert_eq!(fingerprint(&eff), fingerprint(&found), "the same settings either way");
        assert!(cached_caps(9_108, &fingerprint(&eff)).is_none(), "the answer for the found port is not kept for the hand-set one");
        assert!(!found_unsure(9_108, &eff), "a hand-set port is never unsure");
        assert!(check_caps(9_108, &eff).refused, "its refusal is a wrong password");
    }

    #[test]
    fn a_ptz_camera_that_is_off_is_not_taken_for_one_without_ptz() {
        // A port nothing listens on: the camera is off or unreachable.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let e = ptz_probe_caps(&picky_target(port)).expect_err("no answer is an error, checked again later");
        assert!(e.downcast_ref::<NoPtz>().is_none(), "{e:#}");
        // A camera that refuses even the list of its services (wrong
        // password: HTTP 401 to everything) is a refused sign-in, not a
        // camera without PTZ: checked again hours later. Asked once only:
        // the other question would be one more wrong password.
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let n = asked.clone();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let mut s = s;
                let (_, body) = crate::test_ports::read_http_request(&mut s);
                // (The clock read carries no sign-in; it is not counted.)
                if !String::from_utf8_lossy(&body).contains("GetSystemDateAndTime") {
                    n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                let _ = std::io::Write::write_all(&mut s, b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
        });
        let e = ptz_probe_caps(&picky_target(port)).expect_err("a refusal is not a camera without PTZ");
        assert!(e.downcast_ref::<NoPtz>().is_none() && crate::onvif::sign_in_refused(&e), "{e:#}");
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1, "one refused question per probe");
        let cfg: CameraConfig = toml::from_str(&format!("name = \"c\"\nurl = \"rtsp://127.0.0.1:554/s\"\nonvif_port = {port}\nusername = \"u\"\npassword = \"wrong\"\n")).unwrap();
        let c = check_caps(9_105, &cfg);
        assert!(c.error.is_some() && c.refused && !c.due_again(), "waits its hours: {c:?}");
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 3, "a check: one probe, one more with a fresh session");
        // A camera that answers the list without PTZ, then refuses the other
        // question, has no PTZ: that is its answer. A refusal ends the
        // asking: the other question is not sent with the same login.
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let mut s = s;
                let (_, body) = crate::test_ports::read_http_request(&mut s);
                let reply = if String::from_utf8_lossy(&body).contains("GetCapabilities") {
                    let x = "<s:Envelope xmlns:s=\"http://www.w3.org/2003/05/soap-envelope\"><s:Body><tds:GetServicesResponse xmlns:tds=\"http://www.onvif.org/ver10/device/wsdl\"><tds:Service><tds:Namespace>http://www.onvif.org/ver10/media/wsdl</tds:Namespace><tds:XAddr>http://127.0.0.1/m</tds:XAddr></tds:Service></tds:GetServicesResponse></s:Body></s:Envelope>";
                    format!("HTTP/1.1 200 OK\r\nContent-Type: application/soap+xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{x}", x.len())
                } else {
                    "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
                };
                let _ = std::io::Write::write_all(&mut s, reply.as_bytes());
            }
        });
        assert_eq!(ptz_probe_caps(&picky_target(port)).expect("listed without PTZ"), PtzCaps::default());
        // Once it answers, its PTZ is found.
        let (port, _) = picky_ptz_camera(|_| false);
        assert!(ptz_probe_caps(&picky_target(port)).unwrap().ptz);
    }

    #[test]
    fn a_camera_that_takes_the_usual_move_sees_exactly_what_it_saw_before() {
        let (port, seen) = picky_ptz_camera(|_| false);
        let t = picky_target(port);
        ptz_move(&t, 0.5, 0.0, 0.0, Some(Duration::from_millis(1500))).unwrap();
        ptz_stop(&t).unwrap();
        assert_eq!(*seen.lock().unwrap(), ["ContinuousMove+zoom+timeout", "Stop"]);
    }

    #[test]
    fn a_camera_that_hangs_up_on_a_zoom_velocity_moves_without_one() {
        let (port, seen) = picky_ptz_camera(|req| req.contains("<tt:Zoom"));
        let t = picky_target(port);
        let to = Some(Duration::from_millis(1500));
        ptz_move(&t, 0.5, 0.0, 0.0, to).expect("the second form is taken");
        ptz_move(&t, 0.5, 0.0, 0.0, to).expect("and remembered");
        ptz_stop(&t).unwrap();
        // The camera's own timeout is kept; the Stop comes after a zero-speed move.
        assert_eq!(*seen.lock().unwrap(), ["ContinuousMove+zoom+timeout", "ContinuousMove+timeout", "ContinuousMove+timeout", "ContinuousMove+timeout", "Stop"]);
        // A zoom move still sends its zoom.
        seen.lock().unwrap().clear();
        assert!(ptz_move(&t, 0.0, 0.0, 0.5, to).is_err(), "this camera refuses any zoom velocity");
        assert_eq!(*seen.lock().unwrap(), ["ContinuousMove+zoom+timeout", "ContinuousMove+zoom"]);
    }

    #[test]
    fn a_camera_that_hangs_up_on_every_continuous_move_steps_instead() {
        let (port, seen) = picky_ptz_camera(|_| true);
        let t = picky_target(port);
        ptz_move(&t, 0.5, -0.5, 0.0, Some(Duration::from_millis(1500))).expect("a step is taken");
        // Released right away: no Stop, which would cut the step short.
        ptz_stop(&t).unwrap();
        assert_eq!(
            *seen.lock().unwrap(),
            ["ContinuousMove+zoom+timeout", "ContinuousMove+timeout", "ContinuousMove", "RelativeMove 0.060 -0.060 TranslationGenericSpace"]
        );
    }

    #[test]
    fn a_camera_listing_no_continuous_space_still_gets_the_usual_move_first() {
        let rel = "<tt:RelativePanTiltTranslationSpace><tt:URI>x</tt:URI></tt:RelativePanTiltTranslationSpace>";
        // Takes the usual move although it lists no continuous space: as before.
        let (port, seen) = picky_ptz_camera_with(|_| false, rel);
        ptz_move(&picky_target(port), 0.5, 0.0, 0.0, Some(Duration::from_millis(1500))).unwrap();
        assert_eq!(*seen.lock().unwrap(), ["ContinuousMove+zoom+timeout"]);
        // Refuses it: straight on to steps.
        let (port, seen) = picky_ptz_camera_with(|_| true, rel);
        ptz_move(&picky_target(port), 0.5, 0.0, 0.0, Some(Duration::from_millis(1500))).unwrap();
        assert_eq!(*seen.lock().unwrap(), ["ContinuousMove+zoom+timeout", "RelativeMove 0.060 0.000 TranslationGenericSpace"]);
    }

    #[test]
    fn a_camera_that_took_the_usual_move_never_changes_forms() {
        static REFUSE: AtomicBool = AtomicBool::new(false);
        let (port, seen) = picky_ptz_camera(|_| REFUSE.load(Ordering::SeqCst));
        let t = picky_target(port);
        let to = Some(Duration::from_millis(1500));
        ptz_move(&t, 0.5, 0.0, 0.0, to).unwrap();
        // Later it refuses one (at an end stop, busy): an error, not a new form.
        REFUSE.store(true, Ordering::SeqCst);
        assert!(ptz_move(&t, 0.5, 0.0, 0.0, to).is_err());
        REFUSE.store(false, Ordering::SeqCst);
        ptz_move(&t, 0.5, 0.0, 0.0, to).unwrap();
        ptz_stop(&t).unwrap();
        assert_eq!(*seen.lock().unwrap(), ["ContinuousMove+zoom+timeout", "ContinuousMove+zoom+timeout", "ContinuousMove+zoom+timeout", "Stop"]);
    }

    #[test]
    fn a_camera_that_took_the_usual_zoom_never_changes_zoom_forms() {
        static REFUSE: AtomicBool = AtomicBool::new(false);
        let (port, seen) = picky_ptz_camera_full(|_| false, |req| REFUSE.load(Ordering::SeqCst) && req.contains("Timeout"), "");
        let t = picky_target(port);
        let to = Some(Duration::from_millis(1500));
        ptz_move(&t, 0.0, 0.0, 0.5, to).unwrap();
        REFUSE.store(true, Ordering::SeqCst);
        assert!(ptz_move(&t, 0.0, 0.0, 0.5, to).is_err(), "a fault at the zoom limit is an error");
        assert_eq!(*seen.lock().unwrap(), ["ContinuousMove+zoom+timeout", "ContinuousMove+zoom+timeout"]);
    }

    #[test]
    fn a_fallback_form_is_checked_against_the_usual_one_again_later() {
        let (port, seen) = picky_ptz_camera(|req| req.contains("<tt:Zoom"));
        let t = picky_target(port);
        let to = Some(Duration::from_millis(1500));
        ptz_move(&t, 0.5, 0.0, 0.0, to).unwrap();
        assert!(move_state(&session_key(&t)).recheck_at.is_some_and(|at| at > Instant::now() + RELEARN_AFTER / 2));
        // Ten minutes on:
        with_move_state(&session_key(&t), |st| st.recheck_at = Some(Instant::now()));
        ptz_move(&t, 0.5, 0.0, 0.0, to).unwrap();
        ptz_move(&t, 0.5, 0.0, 0.0, to).unwrap();
        assert_eq!(*seen.lock().unwrap(), ["ContinuousMove+zoom+timeout", "ContinuousMove+timeout", "ContinuousMove+zoom+timeout", "ContinuousMove+timeout", "ContinuousMove+timeout"]);
    }

    /// Takes a ContinuousMove only with neither a zoom velocity nor a timeout.
    fn bare_only(req: &str) -> bool {
        req.contains("<tt:Zoom") || req.contains("Timeout")
    }

    #[test]
    fn a_move_without_a_timeout_is_stopped_by_us_when_it_runs_out() {
        let (port, seen) = picky_ptz_camera(bare_only);
        let t = picky_target(port);
        let to = Some(Duration::from_millis(1500));
        ptz_move(&t, 0.0, 0.5, 0.0, to).unwrap();
        // A newer move before the time runs out moves the stop on.
        ptz_move(&t, 0.0, 0.5, 0.0, to).unwrap();
        assert!(move_state(&session_key(&t)).timer, "one timer waits for the stop");
        let deadline = Instant::now() + Duration::from_secs(10);
        while move_state(&session_key(&t)).timer && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        // (The automatic stop is a zero-speed move, then the Stop.)
        assert_eq!(*seen.lock().unwrap(), ["ContinuousMove+zoom+timeout", "ContinuousMove+timeout", "ContinuousMove", "ContinuousMove", "ContinuousMove", "Stop"]);
    }

    #[test]
    fn another_ptz_command_cancels_our_pending_stop() {
        let (port, seen) = picky_ptz_camera(bare_only);
        let t = picky_target(port);
        ptz_move(&t, 0.0, 0.5, 0.0, Some(Duration::from_millis(300))).unwrap();
        ptz_goto(&t, "1").unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while move_state(&session_key(&t)).timer && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!seen.lock().unwrap().iter().any(|s| s == "Stop"), "the preset's travel is not cut short: {:?}", seen.lock().unwrap());
    }

    #[test]
    fn a_failed_preset_keeps_the_stop_we_owe() {
        let (port, seen) = picky_ptz_camera(bare_only);
        let t = picky_target(port);
        ptz_move(&t, 0.0, 0.5, 0.0, Some(Duration::from_millis(300))).unwrap();
        assert!(ptz_goto(&t, "missing").is_err());
        let deadline = Instant::now() + Duration::from_secs(10);
        while move_state(&session_key(&t)).timer && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(seen.lock().unwrap().last().map(String::as_str), Some("Stop"), "{:?}", seen.lock().unwrap());
    }

    #[test]
    fn a_fault_never_puts_a_camera_on_steps() {
        // Faults every continuous move (does not hang up), takes steps.
        let (port, seen) = picky_ptz_camera_full(|_| false, |_| true, "");
        let t = picky_target(port);
        assert!(ptz_move(&t, 0.5, 0.0, 0.0, Some(Duration::from_millis(1500))).is_err());
        assert_eq!(*seen.lock().unwrap(), ["ContinuousMove+zoom+timeout", "ContinuousMove+timeout", "ContinuousMove"]);
        assert_eq!(move_state(&session_key(&t)).form, 0);
    }

    #[test]
    fn a_shorter_new_stop_time_is_kept() {
        let (port, seen) = picky_ptz_camera(bare_only);
        let t = picky_target(port);
        ptz_move(&t, 0.0, 0.5, 0.0, Some(Duration::from_secs(10))).unwrap();
        ptz_stop(&t).unwrap();
        let started = Instant::now();
        ptz_move(&t, 0.0, 0.5, 0.0, Some(Duration::from_millis(100))).unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        while move_state(&session_key(&t)).timer && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(started.elapsed() < Duration::from_secs(5), "stopped after {:?}", started.elapsed());
        assert_eq!(seen.lock().unwrap().last().map(String::as_str), Some("Stop"));
    }

    #[test]
    fn a_failed_preset_on_a_camera_without_timeouts_owes_a_stop() {
        // Nothing was owed any more (a Stop went through), but the camera's moves
        // carry no timeout and the preset failed: it may still be moving.
        let (port, seen) = picky_ptz_camera(bare_only);
        let t = picky_target(port);
        ptz_move(&t, 0.0, 0.5, 0.0, Some(Duration::from_secs(10))).unwrap();
        // The owed stop is taken by a stop that went through; then a preset fails.
        ptz_stop(&t).unwrap();
        seen.lock().unwrap().clear();
        assert!(ptz_goto(&t, "missing").is_err());
        let deadline = Instant::now() + Duration::from_secs(10);
        while !seen.lock().unwrap().iter().any(|s| s == "Stop") && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(*seen.lock().unwrap(), ["GotoPreset missing", "ContinuousMove", "Stop"], "a failed preset on a camera without timeouts owes a stop");
    }

    #[test]
    fn the_cli_waits_for_the_stop_it_owes() {
        let (port, seen) = picky_ptz_camera(bare_only);
        let t = picky_target(port);
        ptz_move(&t, 0.0, 0.5, 0.0, Some(Duration::from_millis(200))).unwrap();
        wait_for_our_stop(&t);
        assert_eq!(seen.lock().unwrap().last().map(String::as_str), Some("Stop"));
    }

    #[test]
    fn a_node_without_a_continuous_space_takes_steps() {
        let node = |spaces: &str| format!("<tptz:GetNodesResponse xmlns:tptz=\"{NS_PTZ}\" xmlns:tt=\"{NS_SCHEMA}\"><tptz:PTZNode token=\"n\"><tt:SupportedPTZSpaces>{spaces}</tt:SupportedPTZSpaces></tptz:PTZNode></tptz:GetNodesResponse>");
        let rel = "<tt:RelativePanTiltTranslationSpace><tt:URI>x</tt:URI></tt:RelativePanTiltTranslationSpace>";
        let cont = "<tt:ContinuousPanTiltVelocitySpace><tt:URI>y</tt:URI></tt:ContinuousPanTiltVelocitySpace>";
        assert!(steps_only(&node(rel)));
        assert!(!steps_only(&node(&format!("{rel}{cont}"))));
        assert!(!steps_only(&node(cont)));
        assert!(!steps_only(&node("")), "no relative space either: try the usual way");
        assert!(!steps_only(&format!("<tptz:GetNodesResponse xmlns:tptz=\"{NS_PTZ}\"><tptz:PTZNode token=\"n\"/></tptz:GetNodesResponse>")), "no detail: try the usual way");
    }

    #[test]
    fn only_a_refusal_moves_on_to_another_form() {
        assert!(refused_form(&anyhow!(crate::onvif::NO_ANSWER).context("ContinuousMove")));
        assert!(refused_form(&anyhow!("truncated HTTP response (12 bytes)")));
        assert!(refused_form(&anyhow!("SOAP fault: Sender InvalidArgVal (HTTP 400)")));
        assert!(refused_form(&anyhow!("HTTP 500")));
        assert!(!refused_form(&anyhow!("HTTP 401 unauthorized (check username/password) [SOAP fault]")));
        assert!(!refused_form(&anyhow!("SOAP fault: Sender not Authorized ter:NotAuthorized (HTTP 400)")), "a refused login is never tried in other forms");
        assert!(!refused_form(&anyhow!("timed out waiting for 10.0.0.2")));
        assert!(!refused_form(&anyhow!("connect 10.0.0.2:2020")));
    }

    #[test]
    fn a_web_page_behind_a_password_does_not_beat_real_onvif() {
        let time = "<s:Envelope xmlns:s=\"http://www.w3.org/2003/05/soap-envelope\"><s:Body><tds:GetSystemDateAndTimeResponse xmlns:tds=\"x\"><tds:SystemDateAndTime/></tds:GetSystemDateAndTimeResponse></s:Body></s:Envelope>";
        let fault = "<s:Envelope xmlns:s=\"http://www.w3.org/2003/05/soap-envelope\"><s:Body><s:Fault><s:Code><s:Value>s:Sender</s:Value></s:Code><s:Reason><s:Text>Sender not authorized</s:Text></s:Reason></s:Fault></s:Body></s:Envelope>";
        let web = answering("401 Unauthorized", "<html>sign in</html>", "");
        let web2 = answering("401 Unauthorized", "<html>sign in</html>", "");
        let onvif = answering("200 OK", time, "Content-Type: application/soap+xml\r\n");
        let onvif_401 = answering("401 Unauthorized", fault, "Content-Type: application/soap+xml\r\n");
        let onvif_400 = answering("400 Bad Request", fault, "Content-Type: application/soap+xml\r\n");
        let closed = 1;
        assert_eq!(probe_ports("127.0.0.1", &[web, onvif]), Some(onvif), "the real answer wins, whatever the order");
        assert_eq!(probe_ports("127.0.0.1", &[onvif, web]), Some(onvif));
        assert_eq!(probe_ports("127.0.0.1", &[web, onvif_400]), Some(onvif_400), "a SOAP fault is a real answer");
        assert_eq!(probe_ports("127.0.0.1", &[web, onvif_401]), Some(onvif_401), "so is a 401 with a SOAP fault");
        assert_eq!(probe_ports("127.0.0.1", &[closed, web, web2]), Some(web), "only 401s: the first, as always");
        assert_eq!(probe_ports("127.0.0.1", &[closed]), None);
    }
}
