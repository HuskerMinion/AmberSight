//! The server's Tailscale (tailnet) address, for the app's remote-access
//! setup: `/api/status` reports it so the app can fill in the remote address
//! after a sign-in at home.
//!
//! Addresses come from this computer's network interfaces (100.64.0.0/10 and
//! fd7a:115c:a1e0::/48). The MagicDNS name comes from a `*.ts.net` entry in
//! the HTTPS names, else from `tailscale status --json` when the Tailscale
//! command is installed. That runs in the background at most every 5 minutes,
//! so a status request never waits for it.

use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const REFRESH: Duration = Duration::from_secs(300);
const CLI_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone, Default, Debug, PartialEq)]
struct CliInfo {
    name: Option<String>,
    addresses: Vec<IpAddr>,
}

static CLI: Mutex<Option<(Instant, CliInfo)>> = Mutex::new(None);
/// The address and port the web listener was started on (changes apply after a restart).
static LISTENER: std::sync::OnceLock<(String, u16)> = std::sync::OnceLock::new();

/// Remember what the web listener is started with.
pub fn record_listener(server: &crate::config::ServerConfig) {
    let _ = LISTENER.set((server.bind.clone(), server.port));
    // Ask Tailscale now, so the first status after a start has the name.
    let _ = status(server);
}
static REFRESHING: AtomicBool = AtomicBool::new(false);

/// Whether `a` is a Tailscale address.
pub fn is_tailnet(a: &IpAddr) -> bool {
    match a {
        IpAddr::V4(v) => {
            let o = v.octets();
            o[0] == 100 && (o[1] & 0xc0) == 64
        }
        IpAddr::V6(v) => {
            let s = v.segments();
            s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0
        }
    }
}

/// `{"name", "addresses", "urls"}` for this server on its tailnet, or None
/// when it has no tailnet address it listens on. `urls` are the ones the app
/// can use, best first; `name` is the MagicDNS name even when it is not usable.
pub fn status(server: &crate::config::ServerConfig) -> Option<serde_json::Value> {
    let mut addrs: Vec<IpAddr> = crate::tls::interface_addresses().into_iter().filter(is_tailnet).collect();
    // Linux and macOS list every interface: with no tailnet address and no
    // installed Tailscale command there is nothing to ask. (Windows may miss
    // an address; Tailscale in userspace mode has no interface.)
    let cli = if addrs.is_empty() && cfg!(unix) && !cli_installed() { CliInfo::default() } else { cached_cli() };
    addrs.extend(cli.addresses.iter().copied());
    let name = server.tls_names.iter().filter_map(|n| ts_name(n)).next().or(cli.name.clone());
    // What is served now: HTTPS mode, address and port only change at a restart.
    let https = crate::tls::current().is_some();
    // The name is only offered when the certificate covers it.
    let usable = name.as_deref().is_some_and(|n| crate::tls::covers_name(n).unwrap_or(true));
    let (bind, port) = LISTENER.get().cloned().unwrap_or_else(|| (server.bind.clone(), server.port));
    let l = Listen { bind, port, https, v6only: cfg!(windows) };
    build(&l, &mut addrs, name, usable)
}

/// A MagicDNS name, cleaned (lowercase, no trailing dot), or None.
fn ts_name(n: &str) -> Option<String> {
    let n = n.trim().trim_end_matches('.').to_ascii_lowercase();
    (n.ends_with(".ts.net") && crate::tls::valid_dns_name(&n)).then_some(n)
}

/// The web listener: its address, port, scheme, and whether a `::` socket
/// takes IPv6 only (Windows).
struct Listen {
    bind: String,
    port: u16,
    https: bool,
    v6only: bool,
}

/// Whether the listener accepts connections to `a`.
fn reaches(l: &Listen, a: &IpAddr) -> bool {
    match l.bind.trim().trim_matches(|c| c == '[' || c == ']').parse::<IpAddr>() {
        Ok(IpAddr::V4(b)) if b.is_unspecified() => a.is_ipv4(),
        Ok(IpAddr::V6(b)) if b.is_unspecified() => a.is_ipv6() || !l.v6only,
        Ok(b) => b == *a,
        // A host name: not worth guessing what it resolves to.
        Err(_) => false,
    }
}

/// `name_usable`: the name may go in `urls` (the certificate covers it).
fn build(l: &Listen, addrs: &mut Vec<IpAddr>, name: Option<String>, name_usable: bool) -> Option<serde_json::Value> {
    addrs.sort_by_key(|a| (a.is_ipv6(), *a));
    addrs.dedup();
    addrs.retain(|a| reaches(l, a));
    if addrs.is_empty() {
        return None;
    }
    let scheme = if l.https { "https" } else { "http" };
    let port = l.port;
    let host = |h: String| if h.contains(':') { format!("[{h}]") } else { h };
    let urls: Vec<String> = name.iter().filter(|_| name_usable).cloned().chain(addrs.iter().map(|a| a.to_string())).map(|h| format!("{scheme}://{}:{port}", host(h))).collect();
    Some(serde_json::json!({ "name": name, "addresses": addrs.iter().map(|a| a.to_string()).collect::<Vec<_>>(), "urls": urls }))
}

/// The last `tailscale status` answer; starts a background refresh when it is
/// older than 5 minutes.
fn cached_cli() -> CliInfo {
    let g = CLI.lock().unwrap();
    let fresh = g.as_ref().is_some_and(|(t, _)| t.elapsed() < REFRESH);
    let info = g.as_ref().map(|(_, i)| i.clone()).unwrap_or_default();
    drop(g);
    if !fresh && !REFRESHING.swap(true, Ordering::SeqCst) {
        let spawned = std::thread::Builder::new().name("tailnet".into()).spawn(|| {
            // Timed out: keep the last answer. (Not running or not installed: none.)
            let i = ask_cli().or_else(|| CLI.lock().unwrap().as_ref().map(|(_, i)| i.clone())).unwrap_or_default();
            *CLI.lock().unwrap() = Some((Instant::now(), i));
            REFRESHING.store(false, Ordering::SeqCst);
        });
        if spawned.is_err() {
            REFRESHING.store(false, Ordering::SeqCst);
        }
    }
    info
}

/// Where the Tailscale command is installed, the usual places first and a
/// search of PATH last.
fn cli_paths() -> Vec<std::path::PathBuf> {
    let mut v: Vec<std::path::PathBuf> = Vec::new();
    #[cfg(target_os = "linux")]
    v.extend(["/usr/bin/tailscale", "/usr/local/bin/tailscale", "/usr/sbin/tailscale", "/snap/bin/tailscale"].map(Into::into));
    #[cfg(target_os = "macos")]
    v.extend(["/Applications/Tailscale.app/Contents/MacOS/Tailscale", "/usr/local/bin/tailscale", "/opt/homebrew/bin/tailscale"].map(Into::into));
    #[cfg(windows)]
    if let Ok(pf) = std::env::var("ProgramFiles") {
        v.push(std::path::Path::new(&pf).join("Tailscale").join("tailscale.exe"));
    }
    v.retain(|p| p.is_file());
    v.push("tailscale".into());
    v
}

/// Whether the Tailscale command is in one of its usual places.
fn cli_installed() -> bool {
    cli_paths().len() > 1
}

/// The Tailscale command's answer; None only when it timed out (keep the
/// last answer then). Not installed or not running: an empty answer.
fn ask_cli() -> Option<CliInfo> {
    for p in cli_paths() {
        let mut cmd = std::process::Command::new(&p);
        cmd.args(["status", "--json"]).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let Ok(mut child) = cmd.spawn() else { continue };
        // Read while it runs: a large answer would otherwise fill the pipe and stall it.
        let reader = child.stdout.take().map(|s| {
            std::thread::spawn(move || {
                use std::io::Read;
                let mut out = Vec::new();
                let _ = s.take(4 << 20).read_to_end(&mut out);
                out
            })
        });
        let start = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if start.elapsed() < CLI_TIMEOUT => std::thread::sleep(Duration::from_millis(50)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
        }
        let out = reader.and_then(|r| r.join().ok()).unwrap_or_default();
        // (A command that runs but cannot answer, e.g. a CLI without its app: try the next.)
        if let Some(i) = parse_status(&out) {
            return Some(i);
        }
    }
    Some(CliInfo::default())
}

fn parse_status(out: &[u8]) -> Option<CliInfo> {
    let v: serde_json::Value = serde_json::from_slice(out).ok()?;
    // Stopped or signed out: the addresses it still lists are not reachable.
    if v.get("BackendState").and_then(|s| s.as_str()) != Some("Running") {
        return Some(CliInfo::default());
    }
    let me = v.get("Self")?;
    let name = me
        .get("DNSName")
        .and_then(|n| n.as_str())
        .and_then(ts_name);
    let addresses = me
        .get("TailscaleIPs")
        .and_then(|a| a.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str()?.parse().ok()).filter(is_tailnet).collect())
        .unwrap_or_default();
    Some(CliInfo { name, addresses })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listen(bind: &str, https: bool, v6only: bool) -> Listen {
        Listen { bind: bind.into(), port: 8090, https, v6only }
    }

    #[test]
    fn only_tailscale_ranges_count() {
        for yes in ["100.64.0.1", "100.100.1.2", "100.127.255.254", "fd7a:115c:a1e0::5"] {
            assert!(is_tailnet(&yes.parse().unwrap()), "{yes}");
        }
        for no in ["100.63.255.255", "100.128.0.1", "10.0.0.1", "198.51.100.2", "fd7a:115c:a1e1::5", "fd00::1"] {
            assert!(!is_tailnet(&no.parse().unwrap()), "{no}");
        }
    }

    #[test]
    fn urls_put_the_name_first_and_only_list_what_the_listener_takes() {
        let ip = |s: &str| -> IpAddr { s.parse().unwrap() };
        let both = || vec![ip("fd7a:115c:a1e0::9"), ip("100.101.102.103")];
        let name = || Some("nvr.tail1.ts.net".to_string());
        // The default 0.0.0.0 socket takes IPv4 only.
        let v = build(&listen("0.0.0.0", true, false), &mut both(), name(), true).unwrap();
        assert_eq!(v["urls"], serde_json::json!(["https://nvr.tail1.ts.net:8090", "https://100.101.102.103:8090"]));
        assert_eq!(v["addresses"], serde_json::json!(["100.101.102.103"]));
        // "::" takes both, except on Windows (IPv6 only); any spelling of it counts.
        let v = build(&listen("::0", true, false), &mut both(), None, false).unwrap();
        assert_eq!(v["urls"], serde_json::json!(["https://100.101.102.103:8090", "https://[fd7a:115c:a1e0::9]:8090"]));
        let v = build(&listen("[::]", true, true), &mut both(), None, false).unwrap();
        assert_eq!(v["urls"], serde_json::json!(["https://[fd7a:115c:a1e0::9]:8090"]));
        // Bound to one address: only that one.
        let v = build(&listen("100.101.102.103", false, false), &mut both(), None, false).unwrap();
        assert_eq!(v["urls"], serde_json::json!(["http://100.101.102.103:8090"]));
        assert!(build(&listen("198.51.100.5", true, false), &mut vec![ip("100.101.102.103")], None, false).is_none());
        assert!(build(&listen("nvr.lan", true, false), &mut both(), None, false).is_none());
        assert!(build(&listen("0.0.0.0", true, false), &mut vec![], name(), true).is_none());
        // A name the certificate does not cover is reported but not offered as a URL.
        let v = build(&listen("0.0.0.0", true, false), &mut both(), name(), false).unwrap();
        assert_eq!(v["name"], "nvr.tail1.ts.net");
        assert_eq!(v["urls"], serde_json::json!(["https://100.101.102.103:8090"]));
    }

    #[test]
    fn https_names_count_when_they_are_magicdns_names() {
        assert_eq!(ts_name(" NVR.tail1.ts.net. ").as_deref(), Some("nvr.tail1.ts.net"));
        assert_eq!(ts_name("*.tail1.ts.net"), None);
        assert_eq!(ts_name("nvr.lan"), None);
    }

    #[test]
    fn reads_the_tailscale_status_answer() {
        let out = br#"{"BackendState":"Running","Self":{"DNSName":"NVR.tail1.ts.net.","TailscaleIPs":["100.101.102.103","fd7a:115c:a1e0::9","8.8.8.8"]}}"#;
        let i = parse_status(out).unwrap();
        assert_eq!(i.name.as_deref(), Some("nvr.tail1.ts.net"));
        assert_eq!(i.addresses, vec!["100.101.102.103".parse::<IpAddr>().unwrap(), "fd7a:115c:a1e0::9".parse().unwrap()]);
        assert_eq!(parse_status(br#"{"BackendState":"Running","Self":{"DNSName":"evil.example.com."}}"#).unwrap().name, None);
        // Stopped or signed out: nothing it lists counts.
        let stopped = br#"{"BackendState":"Stopped","Self":{"DNSName":"nvr.tail1.ts.net.","TailscaleIPs":["100.101.102.103"]}}"#;
        assert_eq!(parse_status(stopped), Some(CliInfo::default()));
        assert!(parse_status(b"not json").is_none());
    }
}
