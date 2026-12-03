# Local patches to rumqttc 0.25.1 (Apache-2.0)

Upstream: https://github.com/bytebeamio/rumqtt (crate `rumqttc` 0.25.1, unchanged
except as listed here). Used for `mqtts://` brokers (src/mqtt.rs), with the
`use-rustls-no-provider` feature: AmberSight passes its own rustls
`ClientConfig` (ring provider, webpki-roots or the admin's CA file), so none of
the crate's own TLS setup runs.

What changed, and why:

- `Cargo.toml`: the feature `use-rustls-no-provider` brings only
  `tokio-rustls`. Upstream it also brings `rustls-webpki` 0.102 (only used for
  one error type here, and carrying advisories RUSTSEC-2026-0049, -0098, -0099,
  -0104, -0382), `rustls-pemfile` (unmaintained, RUSTSEC-2025-0134) and
  `rustls-native-certs` (the platform store, plus Windows/macOS system crates).
  Examples, tests, benches and dev-dependencies are left out.
- `src/tls.rs`: the `WebPki` error variant is gone; PEM certificates and keys
  of `TlsConfiguration::Simple` are read with `rustls-pki-types` (`PemObject`)
  instead of `rustls-pemfile`.
- `src/lib.rs`: `TlsConfiguration::default()` starts with an empty root store
  instead of the platform store (AmberSight never uses it).

Drop this copy once upstream releases a version without those dependencies.
