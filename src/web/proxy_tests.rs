use super::*;

#[test]
fn a_check_says_yes_for_recordings_or_a_good_clip_and_why_not_otherwise() {
    use crate::engine::playback::EventClipAt;
    let c = EventClipAt { path: "x".into(), start_ms: 0, end_ms: 20_000 };
    assert!(download_check_verdict(true, None, 0, 100_000).is_ok());
    assert!(download_check_verdict(false, Some(&c), 0, 30_000).is_ok());
    assert!(download_check_verdict(false, Some(&c), 0, 100_000).is_err());
    assert_eq!(download_check_verdict(false, None, 0, 1000).unwrap_err(), "no recording covers that window");
}

#[test]
fn an_export_is_refused_when_the_event_clip_shows_under_half() {
    use crate::engine::playback::EventClipAt;
    let c = |a: i64, b: i64| EventClipAt { path: "x".into(), start_ms: a, end_ms: b };
    // The clip covers 20 s of a 30 s window: fine. Of a 100 s window: refused.
    assert!(event_clip_export_problem(&c(0, 20_000), 0, 30_000).is_none());
    let why = event_clip_export_problem(&c(0, 20_000), 0, 100_000).unwrap();
    assert!(why.contains("saved event clips"), "{why}");
    // A clip outside the window shows nothing.
    assert!(event_clip_export_problem(&c(0, 10_000), 50_000, 100_000).is_some());
}

#[test]
fn visitor_address_only_from_a_trusted_proxy() {
    let ip = |s: &str| s.parse::<std::net::IpAddr>().unwrap();
    let mut h = axum::http::HeaderMap::new();
    h.insert("x-forwarded-for", "203.0.113.9, 198.51.100.7".parse().unwrap());
    let docker = vec!["172.17.0.0/16".to_string()];
    // The proxy's own entry is the last one.
    assert_eq!(forwarded_client(ip("172.17.0.1"), &docker, &h), Some(ip("198.51.100.7")));
    // Not a trusted proxy, or none configured: the header is ignored.
    assert_eq!(forwarded_client(ip("192.0.2.5"), &docker, &h), None);
    assert_eq!(forwarded_client(ip("172.17.0.1"), &[], &h), None);
    // No header, or junk in it.
    assert_eq!(forwarded_client(ip("172.17.0.1"), &docker, &axum::http::HeaderMap::new()), None);
    let mut bad = axum::http::HeaderMap::new();
    bad.insert("x-forwarded-for", "not-an-ip".parse().unwrap());
    assert_eq!(forwarded_client(ip("172.17.0.1"), &docker, &bad), None);
    for (h, want) in [("1.2.3.4:5678", "1.2.3.4"), ("[2001:db8::1]", "2001:db8::1"), ("[2001:db8::1]:443", "2001:db8::1"), ("2001:db8::2", "2001:db8::2")] {
        let mut x = axum::http::HeaderMap::new();
        x.insert("x-forwarded-for", h.parse().unwrap());
        assert_eq!(forwarded_client(ip("172.17.0.1"), &docker, &x), Some(ip(want)), "{h}");
    }
    let mut p = axum::http::HeaderMap::new();
    p.insert("x-forwarded-proto", "https".parse().unwrap());
    assert!(forwarded_https(&p));
    p.insert("x-forwarded-proto", "http".parse().unwrap());
    assert!(!forwarded_https(&p));
    assert!(!forwarded_https(&axum::http::HeaderMap::new()));
    // Single addresses, IPv6 and IPv4-mapped forms.
    assert!(ip_in(ip("127.0.0.1"), "127.0.0.1"));
    assert!(!ip_in(ip("127.0.0.2"), "127.0.0.1"));
    assert!(ip_in(ip("::ffff:172.17.0.1"), "172.17.0.0/16"));
    assert!(ip_in(ip("fd7a:115c:a1e0::5"), "fd7a:115c:a1e0::/48"));
    assert!(!ip_in(ip("10.0.0.1"), "garbage"));
    assert!(ip_in(ip("10.1.2.3"), "0.0.0.0/0"));
    let w = |l: &[&str]| trusted_proxy_warnings(&l.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    assert!(w(&["127.0.0.1", "172.17.0.1", "172.17.0.0/16", "fd7a:115c:a1e0::/48"]).is_empty());
    assert!(w(&["0.0.0.0/0"])[0].contains("very wide"));
    assert!(w(&["::/0"])[0].contains("very wide"));
    assert!(w(&["10.0.0.0/8"])[0].contains("very wide"));
    assert!(w(&["proxy.lan"])[0].contains("not an address"));
    assert!(w(&["10.0.0.1/abc"])[0].contains("bad range"));
}
