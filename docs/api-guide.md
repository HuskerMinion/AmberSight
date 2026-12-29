# AmberSight API guide for viewer apps

> **Status: pre-1.0.** The API is not versioned and may change between releases. There is no
> `/v1/` prefix and no compatibility promise yet. `GET /api/status` reports the server's
> `version`; check it on connect and treat unknown JSON fields as normal (new ones get added).

AmberSight is a self-hosted NVR. It serves a web app and a JSON/HTTP API from the same port.
The web app uses only this API, so a phone app can do everything a viewer does in the browser:
list cameras, watch live video (fragmented MP4 over WebSocket, or lighter JPEG streams), browse
events with thumbnails, play event clips, scrub recordings, and (for admin and operator accounts)
control PTZ, arming, profiles and alert pauses. Sign-in uses a session cookie (password or one-time
pairing code). HTTP Basic auth also works. Android apps can get push notifications through
UnifiedPush (end-to-end encrypted, see "Push notifications for apps"); MQTT and the server-side
alert channels are there too.

All examples use the placeholder `https://nvr.example:8090`. 8090 is the default port.

---

## Quick reference

| Method | Path | Who | Purpose |
|---|---|---|---|
| GET | `/tls/ca.pem`, `/tls/ca.crt` | anyone (no auth) | Download the server's private CA certificate |
| POST | `/api/login` | anyone | Password sign-in; sets the `as_session` cookie, or asks for a two-step code |
| POST | `/api/login/totp` | anyone | The two-step code that goes with a password; sets the `as_session` cookie |
| POST | `/api/pair` | anyone | Sign in with a one-time pairing (QR) code |
| POST | `/api/demo/signin` | anyone (when the server has a demo account) | Sign in to the demo account, no password; 24-hour session |
| POST | `/api/display/start`, `/api/display/wait` | anyone | Display mode: get a display code, then the session once an admin approves it |
| POST | `/api/display/lookup`, `/api/display/approve` | **admin** | Find a waiting display by its code; let it sign in as a viewer account |
| GET | `/api/display/sessions` | **admin** | The signed-in displays |
| POST | `/api/display/sessions/:id/sign-out` | **admin** | Sign a display out |
| POST | `/api/display/renew` | viewer (a display session) | Keep a display session: it then ends 14 days after its last use |
| GET | `/api/whoami` | anyone | Who am I, is sign-in required |
| POST | `/api/logout` | anyone | End the session |
| GET | `/api/status` | viewer | Server name, version, armed state, active profile |
| GET | `/api/cameras` | viewer | Camera list (includes cameras from linked servers) |
| GET | `/api/live/:id/info` | viewer | Which live streams exist and their codecs (with `caps`: what this player will get) |
| GET (WS) | `/api/live/:id/ws?q=main\|sub` | viewer | Live fragmented MP4 over WebSocket |
| GET | `/api/live/:id/stream?q=main\|sub` | viewer | Live fragmented MP4 over plain HTTP |
| GET (WS) | `/api/live/:id/jpeg?fps=N` | viewer | Live JPEG frames over WebSocket (light) |
| GET | `/api/live/:id` | viewer | MJPEG (`multipart/x-mixed-replace`) |
| GET | `/api/snapshot/:id` | viewer | Latest JPEG |
| RTSP | `rtsp://host:8554/<camera>[/sub]` | account (Basic) | Shared camera streams for other apps (off by default; separate port) |
| GET / PUT | `/api/restream` | **admin** | Sharing settings (on/off, port, which cameras) and state |
| GET / PUT | `/api/homekit` | **admin** | Apple Home (HomeKit): settings, each accessory's pairing state, the pairing window; setup code while it is open |
| POST | `/api/homekit/pairing` | **admin** | Open, stop or restart the pairing window (Apple devices can pair only while it is open) |
| POST | `/api/homekit/unpair` | **admin** | One standalone camera forgets its paired Apple devices |
| POST | `/api/homekit/reset` | **admin** | Forget every paired Apple device; new setup code |
| POST | `/api/cameras/:id/wake` | viewer | Wake a battery/on-demand camera |
| GET | `/api/events` | viewer | Event (alert) list with filters and paging |
| GET | `/api/events/:id/thumb` | viewer | Event thumbnail (JPEG) |
| POST | `/api/events/:id/review` | **admin**, operator (`events`) | Mark an event a false alarm / OK, or clear the mark |
| DELETE | `/api/events/:id` | **admin**, operator (`delete_events`) | Delete one event with its clip and picture (recordings stay) |
| GET | `/api/clips/:id` | viewer | Event clip (MP4, Range supported) |
| GET | `/api/timeline/events` | viewer | Compact event marks for a timeline |
| GET | `/api/bookmarks` | viewer (their cameras) | Timeline bookmarks: moments with a note |
| POST / PUT / DELETE | `/api/bookmarks[/:id]` | **admin**, operator (`events`; their own) | Add / change / delete a bookmark |
| GET | `/api/events/:id/ai` | viewer | What the AI saw for an event |
| GET | `/api/plates`, `/api/plates/recent` | viewer (their cameras) | License plate readings / one line per plate seen |
| GET | `/api/plates/:id/img` | viewer (their cameras) | A reading's plate picture (JPEG) |
| GET | `/api/plates/known` | **admin** | The library of known plates |
| POST / PUT / DELETE | `/api/plates/known[/:id]` | **admin** | Add / change / remove a known plate |
| DELETE | `/api/plates/:id` | **admin** | Delete a reading |
| GET | `/api/smart/search` | viewer (their cameras) | Alert search: events whose pictures match words ("red truck") |
| GET | `/api/smart/pic/:pic` | viewer (their cameras) | A search result's picture (JPEG) |
| GET | `/api/smart/follow` | viewer (their cameras) | Follow a person or vehicle from an event to other cameras ("Where did they go?") |
| GET / POST | `/api/alert-rules` | **admin** | Alert rules in plain words: list / add or change |
| DELETE | `/api/alert-rules/:id` | **admin** | Delete a rule |
| POST | `/api/alert-rules/preview` | **admin** | Which recent events a rule's words would have matched, with scores |
| GET | `/api/recordings` | viewer | Recorded spans per camera |
| GET | `/api/playback` | viewer | Any stretch of recording as MP4 (Range supported) |
| GET | `/api/still`, `/api/preview` | viewer | Full-size / small JPEG at a moment |
| GET | `/api/seek` | viewer | Which recording covers a moment |
| GET | `/api/export` | viewer | ZIP of event clips + CSV (by filter or by event ids) |
| GET, POST | `/api/ai/model` | viewer / **admin** | Built-in AI models (`tiny`, `s`, `l`), the one loaded, and download progress; POST `{"model": "l"}` downloads (checksum-checked), loads and switches to it. `l` (Large, about 217 MB) is the most accurate and about five times slower per check than `s`; `ai.p50_ms` in `/api/stats` shows the real time |
| GET | `/api/stats` | viewer | Live machine, camera, storage, AI, network and GPU figures |
| GET | `/api/cameras/:id/ptz/caps`, `/ptz/presets` | viewer | PTZ capabilities and presets |
| POST | `/api/cameras/:id/ptz`, `/ptz/aim` | **admin**, operator (`ptz`) | Move / zoom / go to presets / tours (saving and deleting presets: admin) |
| GET / POST | `/api/cameras/:id/controls` | viewer / **admin**, operator (`lights`, `siren`) | A camera's spotlight, siren, infrared and status light: what it has and its state / an action (the siren never from a device token) |
| GET / POST / PUT | `/api/cameras/:id/siren-sound` | **admin** (password sign-in) | A Reolink camera's siren sound: which one it uses / send a sound of your own / switch between it and the built-in one. See [The siren's sound](#the-sirens-sound-apicamerasidsiren-sound) |
| POST | `/api/cameras/:id/reboot` | **admin**, operator (`reboot`) | Restart the camera now through its own interface (ONVIF, Reolink, Dahua/Amcrest or Hikvision): **200** `{"ok": true, "method": "..."}`, **502** with the reason, or **429** with `Retry-After` when it was restarted from here in the last minute (a failed restart doesn't count). Hide the button when the camera's `reboot_off` (`GET /api/cameras`) is `true`. The camera is offline for a minute or two and records nothing meanwhile. Never from a device token. Older servers (no feature `camera_reboot`): admins only |
| POST | `/api/cameras/:id/retry` | **admin** | A camera that stopped trying (the camera refused the user name or password; `stopped` is `true` in `GET /api/cameras`, admins only) tries once more with its saved settings, as after a settings change: **200** `{"ok": true, "retried": true}`. A camera that hasn't stopped, or is disabled (`enabled: false`), is left alone: `"retried": false`, as is one whose settings were saved meanwhile (that is already a new try). **429** with `Retry-After` when it was asked in the last minute (each wrong try counts toward the camera's own lockout). Useful from a script that puts the camera's password back. Never from a device token. Older servers: no such route (a settings change was the only way) |
| POST | `/api/shield` | **admin**, operator (`arm`) | Arm / disarm |
| GET / POST | `/api/profiles` / `/api/profile` | viewer / **admin**, operator (`arm`) | List / switch profiles |
| GET / POST | `/api/overlay` / `/api/overlay/:name` | viewer / **admin** | Named overlay variables shown in the camera text overlay as `{v:NAME}` (weather, a temperature, …). POST body is the plain value, or `{"value":"…","ttl":<seconds>}` to blank it after ttl; an empty body clears it. Also settable over MQTT (`<prefix>/overlay/<name>/set`), like the shield and profile. Live view only; not burned into recordings. Values live in memory: a restart clears them (a retained MQTT message sets them again) |
| POST | `/api/cameras/:id/pause` | **admin**, operator (`arm`) | Pause a camera's notifications |
| POST | `/api/cameras/:id/switch` | **admin**, operator (`switch_cameras`) | Switch a camera off (no recording, detection or alerts) or on |
| GET | `/api/noisy` | **admin** | Cameras that sent too many notifications in 24 h, with suggestions |
| POST | `/api/noisy/:id/dismiss` | **admin** | Hide that camera's suggestion for 7 days |
| POST | `/api/clips/record` | **admin**, operator (`talk_clip`) | Record a manual clip |
| GET | `/api/cameras/:id/tamper` | **admin** | Tamper detection state, reference pictures, recent alerts |
| POST | `/api/cameras/:id/tamper/reference` | **admin** | Take the camera's picture now as its reference |
| GET | `/api/cameras/:id/tamper/ref/:light`, `/tamper/incidents/:n/:which` | viewer | Reference (`day`/`night`) and alert pictures (JPEG) |
| GET / POST | `/api/cameras/:id/unusual`, `/unusual/refresh` | **admin** | Unusual-activity learning state and typical week |
| GET / POST | `/api/cameras/:id/spots`, `/spots/forget` | **admin** | How many fixed spots the camera's AI remembers; forget them |
| GET / POST | `/api/digest/preview`, `/api/digest/send` | **admin** | Morning summary: build one now / build and send it now |
| GET | `/api/digests`, `/api/digests/:id` | viewer | Summaries kept (`latest` for the newest), cut down to the cameras the account may see |
| GET (WS) | `/api/cameras/:id/talk?rate=N` | **admin**, operator (`talk_clip`) | Two-way audio (PCM up to the camera) |
| POST | `/api/events/:id/protect`, `/api/events/:id/review` | **admin**, operator (`events`) | Keep an event forever / mark it "not a real alert" or "looks fine" |
| PUT | `/api/cameras/:id` | **admin**, operator (`camera_detection`: detection and alert fields only) | Change a camera's settings (see "Operators") |
| GET / POST | `/api/links`, `/api/links/:id/open` | viewer | Linked servers / switch to one |
| POST | `/api/presence` | viewer (counted accounts) | This phone is at home / away (geofencing) |
| GET | `/api/presence` | viewer / **admin** | Own phones (and whether anyone is home, if the account counts) / every phone and the rule's state |
| DELETE | `/api/presence/:device_id[?user=]` | viewer (own) / **admin** (any) | Stop counting a phone |
| GET | `/api/push/key` | viewer | The server's VAPID public key (for UnifiedPush register) |
| POST | `/api/push/subscribe` | viewer | Get notifications on this app (`"kind": "app"`) or browser |
| POST | `/api/push/unsubscribe` | viewer (own) | Stop notifications on a device |
| GET | `/api/push/devices` | viewer (own) | The account's devices with notifications on |
| POST | `/api/push/test` | viewer (own) | Send a test notification to the account's devices |
| GET (WebSocket) | `/api/alerts/ws[?since=<id>]` | viewer (own; not device tokens) | The account's notifications over a connection the app keeps open, no push service needed |
| GET / POST | `/api/me/snooze` | viewer (own; device tokens too) | This account's snoozes / snooze one camera's push notifications for this account, 1–1440 minutes |
| GET | `/api/tls` | viewer | HTTPS mode, certificate names, CA fingerprint, expiry |
| GET / POST | `/api/settings` (`server` section) | **admin** | HTTPS on/off, extra certificate names, own certificate files |
| POST | `/api/system/restart` | **admin** | Restart AmberSight (only when it runs as a service) |
| GET | `/api/lang` | viewer | Languages: server default, your choice, installed packs, what can be installed, download state |
| GET | `/api/lang/server-default` | anyone (no auth) | The server's default language code |
| GET | `/api/lang/:code` | anyone (no auth) | A language pack (JSON); 404 when not installed |
| POST | `/api/lang/default`, `/api/lang/install`, `/api/lang/upload`, `/api/lang/remove` | **admin** | Set the default language; install a pack from the release; install a pack from a file; remove an installed pack |

"viewer" means any signed-in account (or anyone, when the server has no accounts). "admin" means
an admin account. "operator (`x`)" means an operator account whose right `x` is on (see "Roles and
camera restrictions").

The server also has many admin endpoints for configuration: cameras, users, settings, storage,
offsite backup, capture helpers, discovery, faces, logs, health, and so on. They are not for
viewer apps and are not covered here.
Updates (`GET /api/update`, `POST /api/update/check`, `POST /api/update/install`) and `/api/system/*` are admin-only for reading too (403 for viewers).
`/link/*`, `/helper/*` and `/push/:key` (no `/api`
prefix) are server-to-server or device-ingest endpoints, not for apps.

---

## 1. Connecting

### Base URL, ports, HTTP versions

- One port serves both the web app and the API. The default is **8090**; the owner may change it.
- API paths start with `/api/`.
- With HTTPS turned on (server setting `tls`), the same port accepts TLS and plain HTTP. A plain
  HTTP request gets a **307 redirect** (temporary, so the http:// address works again if HTTPS is
  turned off) to `https://<same host>:<port><path>`. The only exceptions
  are `GET /tls/ca.pem` and `GET /tls/ca.crt`, which are answered over plain HTTP so a device can
  fetch the CA before it trusts the server.
- With HTTPS off (the default when nothing is configured), the server speaks plain HTTP only.
  Session cookies and Basic credentials then travel unencrypted. Your app should warn the user.
- Over TLS the server offers HTTP/2 and HTTP/1.1 (ALPN `h2`, `http/1.1`). Plain HTTP is HTTP/1.1.
  For WebSockets, use an HTTP/1.1 connection (WebSocket over HTTP/2, RFC 8441, is not
  promised).

### Trusting the certificate

When HTTPS is on and no certificate files are configured, AmberSight creates its own
**private certificate authority** and issues the server certificate from it. The CA is
name-constrained to home-network names and addresses: private IPv4/IPv6 ranges, `localhost`,
`.local`, `.lan`, `.home.arpa`, `.internal`, the computer's name, its Tailscale network, and any
extra names the owner configured. A public DNS name that is not in that list will not validate
against this CA.

| Path | Content-Type | Body |
|---|---|---|
| `GET /tls/ca.pem` | `application/x-pem-file` | CA certificate, PEM |
| `GET /tls/ca.crt` | `application/x-x509-ca-cert` | CA certificate, DER |

Both return 404 when the server uses certificate files supplied by the owner. In that case the
certificate chains to whatever CA issued it, often a public one.

Suggested app flow:

1. Fetch `/tls/ca.pem` (over plain `http://` if needed).
2. Show the user its SHA-256 fingerprint. The server writes it as colon-separated uppercase hex
   (`AB:CD:...`). After sign-in, `GET /api/tls` returns `ca_fingerprint_sha256` in the same format,
   along with `mode` (`"private-ca"`, `"files"`, or `"off"`), `names`, `expires`, `secure` and
   `note` (usually `null`; text when the owner's own certificate could not be loaded at start and
   the private CA is used instead).
3. Pin that CA for this server: trust it only for this server's host, not system-wide.
   - **Android:** a custom `X509TrustManager` built from the PEM, scoped to this server's OkHttp
     client.
   - **iOS:** evaluate the challenge's `SecTrust` with `SecTrustSetAnchorCertificates` in
     `urlSession(_:didReceive:completionHandler:)`.

The server reissues its certificate automatically (same CA) when it nears expiry or its
addresses change. Pin the **CA**, not the leaf certificate.

#### Video players use the system trust store

A pinned CA only covers requests made through the client you pinned it in. A media player
that is given a URL opens its own connection and uses the **system** trust store. That covers
Android's ExoPlayer/Media3 and Flutter's `video_player`, which uses ExoPlayer, as well as
AVPlayer on iOS. So the rest of the app works over HTTPS, but `/api/playback`, `/api/clips` and
`/api/live/:id/stream` fail. ExoPlayer reports a "Source error", often seen as
`PlatformException(VideoError, ... Source error)`. Pick one of these fixes:

- **Feed the player yourself (recommended).** Fetch the bytes with the HTTP client that already
  trusts the CA, and hand them to the player:
  - **Android:** a custom ExoPlayer `DataSource`, or a small loopback HTTP proxy on `127.0.0.1`.
  - **iOS:** an `AVAssetResourceLoaderDelegate`.

  Nothing extra is needed on the phone, and the session cookie is sent the same way as for every
  other request.
- **Android: trust user-installed CAs.** Apps targeting API 24 and up ignore CAs the user
  installs unless the app opts in. Add `res/xml/network_security_config.xml`:
  ```xml
  <network-security-config>
    <base-config cleartextTrafficPermitted="true">
      <trust-anchors>
        <certificates src="system"/>
        <certificates src="user"/>
      </trust-anchors>
    </base-config>
  </network-security-config>
  ```
  Then point the `<application>` tag at it with
  `android:networkSecurityConfig="@xml/network_security_config"`. Keep
  `cleartextTrafficPermitted="true"` if the app also connects over plain `http://`. Once this file
  exists, the manifest's `usesCleartextTraffic` setting is ignored. Each user then installs the
  server's CA once:
  1. Download `/tls/ca.crt`.
  2. Open Settings → Security → Encryption & credentials → Install a certificate → CA certificate.

  This makes the app trust **every** CA the user has installed, not only AmberSight's. That is
  usually acceptable for a viewer app. To trust user CAs only for home-network addresses, put the
  `user` anchor in a `<domain-config>` for those hosts instead of in `base-config`.
- **iOS:** the user installs `/tls/ca.crt` as a profile, then turns on full trust for it in
  Settings → General → About → Certificate Trust Settings.

The player must also send the session: pass `Cookie: as_session=...` (or an HTTP Basic
`Authorization` header) in the player's request headers, or use the proxy approach above.

### Turning HTTPS on or off (admin)

The owner turns HTTPS on in **Settings > Users & security > HTTPS**. An admin app can do the same
through the `server` section of the settings:

`GET /api/settings` returns, under `server`:

| Field | Meaning |
|---|---|
| `port`, `rtmp_port` | Ports (read-only here) |
| `tls` | HTTPS as saved (what the next start uses) |
| `tls_names` | Extra names/addresses for the private-CA certificate |
| `tls_cert`, `tls_key` | Paths of the owner's own certificate files on the server (`""` = none) |
| `running` | `{"tls": bool, "mode": "private-ca" \| "files" \| "off", "note": string \| null}`: what the listener uses now |
| `restart_needed` | `true` when the saved HTTPS mode or certificate files differ from what is running (or own certificate files could not be loaded at start) |
| `linked_servers`, `paired_helpers` | How many linked servers and paired capture helpers there are (both pin the private CA) |
| `restarts_itself` | `true` when `POST /api/system/restart` can restart it (it runs as a service) |

`POST /api/settings` with `{"server": {"tls": true, "tls_names": ["nvr.lan"],
"tls_cert": "", "tls_key": ""}}` changes them. Fields left out keep their value; `port` and
`bind` cannot be changed this way (ignored). Checks (refused with `{"error": "HTTPS: ..."}`):

- `tls_names`: host names or IP addresses only (no `http://`, path, port or spaces), at most 50,
  each at most 253 characters. Stored lower-case without duplicates.
- `tls_cert` / `tls_key`: both empty or both set; both regular files (not a folder or a device),
  at most 1 MB each, readable on the server, a PEM certificate chain and the private key that
  belongs to it. `""` removes them.
- Turning HTTPS on with the private CA (no `tls_cert`): the server checks that it can make and
  write `<data_dir>/tls`, and refuses the save with a plain error if it cannot.

The answer is `{"result": "success", "restart_needed": bool}`, sometimes with a `warning` text
(the save still happened):

- a name the private CA cannot cover. The CA is limited to names ending in `.lan`, `.local`,
  `.home.arpa` or `.internal`, the computer's own name, private, link-local and Tailscale
  (`100.64.0.0/10`) addresses, and the names in `tls_names` when it was made (a `*.ts.net` name
  then covers its whole tailnet). Other names, such as a `*.ts.net` name added later, need the
  owner's own certificate.
- own certificate files saved on a server with linked servers or paired capture helpers: they pin
  the private CA, so they stop working after the restart and cannot be linked or paired again
  until the private CA is used again (it is kept, so switching back restores them).

New extra names apply at once; turning HTTPS on or off and changing the certificate files apply
after a restart. A renewed own certificate (new file contents at the same paths) is also only
loaded at a restart. If the own certificate files cannot be loaded at start, AmberSight starts with
the private CA instead (logged, and `note` in `GET /api/tls` and `running.note`).

`POST /api/system/restart` (admin, body `{}`): when AmberSight runs as a service (Windows service,
systemd, launchd), answers `{"ok": true}` and restarts about a second later; the service manager
starts it again, usually within 10 to 30 seconds. Otherwise **409**
`{"error": "AmberSight is not running as a service here, so it cannot restart itself; restart it by hand"}`,
and **409** `{"error": "an update is being installed; try again when it has finished"}` while an
update is downloading, being checked or installing.
After turning HTTPS on, the server answers at `https://` on the same port (plain `http://` gets a
redirect, and `GET /tls/ca.pem` over plain HTTP answers once it is up, which an app can poll).
Sessions may need a new sign-in at the new address. Before moving a browser from `https://` to
`http://`, sign out (`POST /api/logout`) over `https://`: the session cookie set over HTTPS is
`Secure`, and browsers do not let an `http://` answer replace or clear it, so sign-in on the
`http://` address would not stick. Browser notification subscriptions belong to an address
(origin): they must be turned on again at the new address.

### Security headers and CORS

Every response carries `X-Content-Type-Options: nosniff`, `X-Frame-Options: SAMEORIGIN`,
`Referrer-Policy: same-origin` and a strict `Content-Security-Policy`. The server sends **no
CORS headers**. A native HTTP client is unaffected. A web-view app served from another origin
cannot call the API from page scripts.

Every response also carries `x-ambersight-ui: <12 hex characters>`, a short name for the web
interface build the server has (it changes with every update, and is not a version number). The
web page compares it with the one it was loaded with to offer a reload after an update. An app
can do the same to notice that the server was updated, or ignore it.

---

## 2. Sign-in and sessions

### Modes

| Server state | Behavior |
|---|---|
| **No accounts configured** ("open" mode) | Every request is allowed with full admin rights, no credentials needed. The `Host` header must name the server: an IP address, `localhost`, the computer's name (or `<name>.local`), or one of its configured certificate names. Any other host name gets **403** "unknown host name". This guards against DNS rebinding and also affects apps that connect through a dynamic-DNS name. |
| **Accounts configured** | Every `/api/` request except the four sign-in endpoints needs a session cookie or HTTP Basic credentials. |

`GET /api/whoami` tells you which mode you are in:

```json
{ "signed_in": true, "user": "viewer1", "admin": false, "role": "viewer",
  "perms": { "ptz": false, "talk_clip": false, "arm": false, "events": false, "camera_detection": false },
  "auth_required": true, "session_cookie": true }
```

| Field | Meaning |
|---|---|
| `signed_in` | The request carried valid credentials, or the server has no accounts |
| `user` | Account name (`""` in open mode or when not signed in) |
| `admin` | Admin rights (always `true` in open mode). Operators are `false`: an app that reads only this flag shows them a viewer's buttons, and everything still works for them as for a viewer |
| `role` | `"viewer"`, `"operator"` or `"admin"` (`"admin"` in open mode); `null` when not signed in. Older servers do not send it: take `admin` then |
| `perms` | **What this session may do now**, beyond watching, each `true` or `false`: `ptz`, `talk_clip`, `arm` (arming, disarming, profiles), `pause` (pausing a camera's notifications), `events`, `camera_detection`, `lights`, `siren`, `reboot` (restarting a camera), `delete_events` (deleting an event), `switch_cameras` (switching a camera off and on). All `true` for an admin's session, all `false` for a viewer. They are the account's rights as they are now, less what this session cannot do: a camera-limited operator has `arm: false` (and `pause` as their right says); with a device token `talk_clip`, `camera_detection`, `siren`, `reboot` and `switch_cameras` are `false`, because those never work with a token; `POST /api/clips/record` still works with a device token of the `"admin"` (control) scope when the account has the right, so do not hide a record-clip button on `talk_clip` alone for a token. Show a control only when its right is on; the server checks again either way. `null` when not signed in |
| `limited` | The account sees only some cameras (never for an admin) |
| `auth_required` | `true` when the server has accounts |
| `session_cookie` | Whether any `as_session` cookie arrived (for troubleshooting) |
| `two_step_required` | The request had the right password in Basic, for an account that needs a device token instead |
| `by_token` | The request was let in by a device token |
| `features` | What this server can do, also before sign-in, e.g. `["caps", "operator", "event_copy"]`: `caps` = transcoding for players (see [Best quality on every device](#best-quality-on-every-device-caps)), `operator` = operator accounts, `event_copy` = event clips saved to a folder (`copy_events_*` camera settings, see section 6). `fit_recordings` = converted clips and playback carry their length in the MP4 header (mvhd, tkhd, mdhd and mvex/mehd), so players such as ExoPlayer show the right duration and position; older servers send 0 there. `alert_search` = `GET /api/smart/search` (section 5), `fit_download` = playback downloads made to fit the device (`download=1&caps`, section 6), `battery` = the `battery` field in `GET /api/cameras` (battery cameras behind a Reolink hub too, read while the camera is awake), `events_latest` = `GET /api/events?latest_per_camera=1` (the newest event per camera, section 5), `apple_plain_mp4` = to Apple's players (User-Agent `AppleCoreMedia`, or WebKit that is not Chrome or Android) a playback window or an event clip made from recordings is a plain MP4 (one `moov` with the whole sample table; converted answers stay fragmented), so AVFoundation starts without reading every fragment and long windows are fine, `alerts_ws` = notifications over `GET /api/alerts/ws` (section 5, Notifications over a WebSocket), `events_keyset` = keyset paging and the `cams` JSON camera list on `GET /api/events` (`after`, `before`, section 5), `alert_visits` / `alert_night` / `alert_sound` / `alert_popup` = the camera settings `alert_visit_secs` (one alert per visit), `alert_night` with `alert_labels_night` (other objects at night), `alert_sound` and `alert_popup` (see the changelog), `alert_service_rules` = `[alerts] service_rules`, each notification service's own objects and hours (`alerts.service_rules` in `GET`/`POST /api/settings`, AI review `alert.why` `service_rules`; see the changelog for 0.13.19), `siren_sound` = `/api/cameras/:id/siren-sound` (a Reolink camera's own siren sound, section 4), `camera_reboot` = operators with the `reboot` right may restart a camera (`POST /api/cameras/:id/reboot`; older servers: admins only), `event_delete` = `DELETE /api/events/:id` (one event deleted by hand, section 5), `caps_area` = `caps` may hold an `area:WxH` entry (sizes judged by area, see [Best quality on every device](#best-quality-on-every-device-caps)), `camera_switch` = `POST /api/cameras/:id/switch` (a camera switched off and on, section 7), the `switched_off` field in `GET /api/cameras`, and the operator right `switch_cameras`, `snapshot_no_wake` = `GET /api/snapshot/:id` never wakes a battery camera, a linked server's too: one asleep on an older linked server gets a 503 with `x-camera-asleep: 1` instead of a picture (older servers wake it for every picture request). Names may be added; ignore ones you do not know. Test for a feature here, not by the version string. |

### Password sign-in: `POST /api/login`

Request body (JSON, at most 64 KB):

```json
{ "username": "viewer1", "password": "••••••" }
```

Success: **200** with JSON `{"user": "viewer1", "admin": false, "role": "viewer", "perms": {...}, "limited": false}`
(`role`, `perms` and `limited` as in `GET /api/whoami` for the new session) and a cookie:

```
Set-Cookie: as_session=<64 hex chars>; HttpOnly; SameSite=Strict; Path=/; Max-Age=2592000; Secure
```

- Cookie name: **`as_session`**. `Secure` is set when this request arrived over HTTPS (not
  from the saved setting), the same for `/api/pair` and for the clearing cookie of `/api/logout`.
- Lifetime: **30 days** from sign-in. It is a fixed expiry; use does not extend it. Sessions
  survive server restarts.
- A session ends early when the account is deleted, its password or permissions change, or its
  role changes. You then get 401 and must sign in again.
- Store the cookie and send `Cookie: as_session=<token>` on every request, including WebSocket
  upgrades and media URLs.
- **Also keep the `as_device` cookie** (set by the same answers, about two years) and send it with
  every sign-in and request. It names this app or browser to the server. An app that signs in on each
  run without it looks like a new device every time: admins get an alert each time, and after 50
  such sign-ins the real browsers of the account are pushed out of the list of known devices (and
  alert again). An app that keeps its sign-in should keep both cookies; a script or home-automation
  program that signs in over and over should use a device token (`/api/me/tokens`) instead.
- A request that began before another device of the account was signed out, or before a password
  changed, can get **409** `this account changed meanwhile: try again`. Repeat it.

Failures:

| Status | Body (plain text) |
|---|---|
| 400 | `expected {"username", "password"}` |
| 401 | `wrong username or password` (or `...; too many tries, wait a few minutes`) |
| 429 | `too many failed sign-ins; try again in a few minutes` |

### Pairing codes (QR sign-in): `POST /api/pair`

An admin creates a one-time sign-in code for an account in the web app. The admin endpoint is
`POST /api/users/:name/pair`. The result is a QR code containing a URL of this shape:

```
https://nvr.example:8090/#pair=<code>
```

`<code>` is 64 hex characters. The code works **once**, expires after **10 minutes**, and creating
a new code for the same account cancels the previous one.

To redeem a code, your app scans the QR, takes the origin and the `pair=` value from the
fragment, trusts the CA (section 1), then sends:

```http
POST /api/pair
Content-Type: application/json

{ "code": "9f3c…e1" }
```

The body is limited to 4 KB. The response matches `/api/login`: **200** `{"user", "admin", "role", "perms", "limited"}` plus
the `as_session` cookie. An expired or already-used code returns **401**
`this sign-in code has expired or was already used; ask for a new one`. Lockout returns
**429**. The code itself grants the account's role. The server never asks for the password.

### Demo sign-in: `POST /api/demo/signin`

A server can offer a demo: visitors (an app's "Try the demo" button) sign in to one viewer account
with no password. The owner sets it up:

```toml
[server]
demo_user = "demo"   # an existing, enabled viewer (not an operator or admin)
```

If the account does not exist, is disabled, or is an operator or admin, the demo is off and the
server says why at startup. It is checked at every request, so promoting or disabling the account
turns the demo off at once.

**The account is reached only through demo sign-in.** Its password opens nothing while it is the
demo account: `POST /api/login` answers **403** `this is the demo account: it is signed in to with
demo sign-in only`; HTTP Basic, RTSP and its device tokens are refused as wrong; pairing (QR) codes
and linked servers cannot sign in to it. Demo sessions are kept in memory only, never in the
database: a restart ends them all (the app gets **401** and signs in again), and no other version
of the server, run on the same data, ever sees one. While the server runs, a change of the demo
account (`demo_user` changed or removed, the account disabled, deleted or made an operator or
admin) ends every session of the old and the new account: an old demo cookie never becomes a
viewer's session. The demo account never gets push notifications and its phones never count as
someone at home; push subscriptions, presence phones and snoozes it has (from when it was an
ordinary account) are removed when it becomes the demo account and at every start.

**Discovery.** `GET /api/whoami` (also before sign-in) has `"demo": true` when the demo is
available, and `"demo_account": true` when the caller is signed in with a demo session; `false`
otherwise. `features` lists `"demo"` on servers that know demo sign-in.

**Sign-in.** Send no body and no `Content-Type`:

```http
POST /api/demo/signin
```

**200**: the `as_session` cookie (as for a password sign-in: `HttpOnly`, `SameSite=Strict`,
`Secure` over HTTPS, also behind a trusted proxy) and the `GET /api/whoami` JSON for the new session
(`"demo_account": true`). An app without an `Origin` header is fine; a browser page of this server
is too; another site's page gets **403**, as for every sign-in. **404** when the demo is off.
**429** `too many demo sign-ins from here; wait a minute` past 10 a minute from one address (an
IPv4 address, or an IPv6 /48), past 20 a minute from one network (an IPv4 /24 or an IPv6 /48: a
third of the whole), or past 60 a minute from everywhere together.

- A demo session lasts **24 hours** (cookie `Max-Age=86400`), not 30 days. One network (IPv4 /24,
  IPv6 /48) holds at most 20 live: its next sign-in ends its own least recently used session,
  never another network's. At most 200 live in all; past that the least recently used ends. Many
  visitors may be signed in at the same time.
- Admins get no new-device alert for demo sign-ins, and the visitors' browsers are not written
  down. The audit log gets one line a minute at most, and one at shutdown, for the minute's
  sign-ins and refusals: `12 demo sign-ins, 7 refused (most from 203.0.113.0/24 (5), ...)` (up to
  three networks), so visitors cannot push everything else out of it.

**Behind a reverse proxy or tunnel** (nginx, Caddy, cloudflared, Tailscale Funnel), list the
proxy's own address in `[server] trusted_proxies`. Without it every visitor seems to come from the
proxy: they all share one limit (10 sign-ins a minute) and one network's 20 live demo sessions (each
new visitor ends the session used least recently), and the cookie lacks `Secure` when the proxy takes
the HTTPS.

**What the demo account may not do**, though it is a viewer: **403** `this is a demo account: it
can watch, but not change anything that would stay or reach other visitors` for

| Refused | Why |
|---|---|
| everything under `/api/me/` except `GET /api/me/snooze` (password, two-step, device tokens, `GET /api/me/account`, signing devices out, snooze writes) | The account is shared: its sessions would show other visitors |
| `POST /api/push/subscribe`, `POST /api/push/test`, `GET /api/alerts/ws` | Notifications |
| `POST /api/presence`, `DELETE /api/presence/:id` | Presence |
| `POST /api/signals` | Signals |
| `POST /api/links/:id/open` | Switching to a linked server |
| `GET /api/export` | Exports |
| `GET /api/playback?download=1&caps=…` (downloads fitted to the device) | The server converts two at a time for everyone |
| `POST /api/cameras/:id/wake` | It costs battery cameras power: nothing the demo account asks for wakes one (see below) |
| `PUT` / `PATCH /api/ui/prefs` | Layout every visitor would share |

Watching works as for any viewer of those cameras: live view, events, clips, recordings,
untouched downloads. Video is never converted for the demo account: with `caps`, live view, clips
and playback get the untouched stream (or the smaller one) that fits best, as when the encoders
are busy (`x-as-why: busy_fallback`); `/api/live/:id/info?caps=` says the same
(`transcoded: false`). Battery (on-demand) cameras are never woken for the demo account:
`/api/snapshot/:id` gives the last picture there is (**503** when there is none), and live view
plays one only while it is awake already (else **503**, or `waking` stays as it is in `/info`). Show the refused buttons grayed out (or hide them) when
`demo_account` is true.

### Display sign-in (wall TV, tablet): `/api/display/…`

The web app's display mode (`/display`) runs on a TV, a tablet or a spare monitor that has no
keyboard. It signs in with a **display code** that an admin approves elsewhere, never with a
password, and never as an admin. Apps for such devices can use the same flow.

1. The display asks for a code: `POST /api/display/start` (no body, not signed in). **200**
   `{"code": "ABCD-EFGH", "expires_in": 600}` and an `as_display_wait` cookie (HttpOnly,
   SameSite=Strict, `Path=/api/display`, 10 minutes) that holds the secret this code belongs to.
   The code is shown on screen; it signs nothing in by itself. Asking again with the cookie
   replaces the earlier code. A server without accounts answers `{"open": true}` (nothing to
   pair). **429** (with the reason as text, to show) when too many displays are waiting (4 per
   network, an IPv4 /24 or an IPv6 /48; 64 in all, of which addresses outside the home network
   get at most 16) or the address is locked out after failed sign-ins.
2. An admin enters the code: `POST /api/display/lookup {"code"}` → `{"code", "ip", "browser",
   "waiting_s", "approved"}` (where the request came from, to check it is the right device; 404
   when no display waits with that code), then `POST /api/display/approve {"code", "user",
   "name"}` → `{"ok": true, "user", "name"}`. `user` must be an enabled **viewer** account (400
   for an admin, an operator, a disabled or the demo account); make one just for displays,
   limited to the cameras they show. `name` (up to 40 characters) names the display in the lists
   of devices. For an account with two-step codes it takes the admin's own password
   (`my_password`, `my_code`), as the QR code does. A code is approved once (409, then 404).
3. The display asks every few seconds: `POST /api/display/wait` (with the cookie). **200**
   `{"pending": true, "code", "expires_in"}` while it waits; once approved **200**
   `{"signed_in": true, "user", "name"}` with the `as_session` cookie (Max-Age 14 days) and the
   wait cookie cleared. **410** when the code expired, was never there, is asked for from
   another network than the one that started it (the same /24 or /48 when both requests use the
   same address family; after a switch between IPv4 and IPv6 both must be home-network
   addresses), or the account changed after it was approved (`{"expired": true}`): ask for a
   new code.

A **display session** is a session of that viewer account with these differences:

- It only shows live cameras, whatever its account may do: no operator rights, and it may use
  only `GET /api/cameras`, `/api/status`, `/api/ui/prefs`, `/api/ui/orders`,
  `/api/snapshot/:id`, `/api/live/:id[/info|/ws|/jpeg|/stream]`, and `POST /api/display/renew`,
  `/api/ui/diag` (plus `/api/whoami` and `/api/logout`). Everything else, recordings, playback,
  clips, events, search, plates, bookmarks, exports and the account itself included, is **403**
  `this is a display: it only shows live cameras`. It is never an admin's session, even if the
  account is made an admin later. It sees the account's cameras only. `/` sends it to `/display`
  (302).
- It ends when it has not been used for **14 days**: `POST /api/display/renew` (every few hours
  while it runs; the web app does it at start and every 6 hours) moves its end 14 days ahead and
  gives the cookie again. Only from the browser it was paired in: the request must carry that
  browser's `as_device` cookie (set with the session). `{"display": true, "renewed": true,
  "expires", "pair_by", "idle_days"}`; from another browser `{"display": true, "renewed": false}`;
  for any other session `{"display": false}`; nothing changes in either case. The web app
  signs a display out and shows a new code when it gets `renewed: false`. What this does and
  does not do: a session cookie copied to another browser cannot keep itself alive there, so it
  ends within 14 days on its own; but it works there as long as the real display keeps renewing
  it (up to the 180 days). Anyone who can use the display's browser can copy its cookies: put a
  display where you would leave a signed-in phone, and sign it out from the Displays list if it
  is lost or stolen.
- However much it is used, it ends **180 days** after pairing (`pair_by`): the display shows a
  new code and an admin approves it again.
- Used from another network (IPv4 /24, IPv6 /48) than it was paired on, admins get a system
  alert, once per network (and at most hourly).
- `GET /api/whoami` has `"display": true`. In the account's own device list
  (`GET /api/me/account`) its label starts with `Display: `, e.g. `Display: Hall TV (Chrome on
  Android)`; the account's owner can sign it out there.
- Admins list every display with `GET /api/display/sessions` → `{"displays": [{"id", "user",
  "label", "ip", "signed_in", "last_seen", "expires", "pair_by"}], "idle_days"}` and sign one out with
  `POST /api/display/sessions/:id/sign-out` (its video stops at once). A password change, a role
  change, disabling or removing the account signs its displays out too, as all its sessions.

### Two-step codes (accounts with an authenticator app)

Any account can turn on six-digit codes from an authenticator app. **Your app must handle this:**
for such an account a right password to `POST /api/login` makes no session and sets no cookie:

```json
{ "totp_required": true, "ticket": "MTc4…Q.kP2x…w", "expires_in": 300, "recovery_only": false }
```

`recovery_only: true` means six-digit codes are locked for this address or account (someone is
trying): the ticket takes only a `recovery_code`, and your app must say so.

Check for `totp_required` before you treat a 200 as signed in. Then ask for the code and send:

```
POST /api/login/totp
{ "ticket": "MTc4…Q.kP2x…w", "code": "123456" }        (or "recovery_code": "abcd-efgh-jkmn")
```

| Answer | Meaning |
|---|---|
| **200** `{"user", "admin", "role", "perms", "limited"}` + `as_session` cookie | Signed in. With a recovery code also `"recovery_left": n`: tell the person how many are left. |
| **401** `that code is wrong` | Ask again. The ticket stays good. |
| **401** `this sign-in has expired; enter your password again` | The ticket is used, older than 5 minutes, or not valid, the account changed, or the server restarted. Start over at `/api/login`. Treat a ticket as an opaque string: it can be a few hundred characters. A ticket that was never given out or was altered counts as a failed sign-in for your address; a late or used one counts against nobody. |
| **409** `this code is still being checked` | The same ticket is being tried in another request (a form sent twice). Wait for that answer. |
| **400** `enter the code` | Nothing was typed. Counts against nobody. |
| **429** from `/api/login` `too many sign-ins from here` | More than 10 right passwords a minute for one account with two-step from one address (IPv6 by its /64). Other accounts behind the same address are not affected. Any number of tickets can be open at one time: giving one out stores nothing, so none is ever refused for being too many or pushed out by another. |
| **429** | Too many wrong six-digit codes at sign-in: for this account from this address, IPv6 by its /64 (5, then 10 minutes), or for this account from all addresses together (30 in an hour, then an hour). The same ticket still takes a `recovery_code`. Or, for a recovery code: 10 tries per account and address in 10 minutes. |
| **503** | The server could not check, or the recovery code did not get its turn: two are checked at one time and the rest wait in line, for up to 20 seconds. Allow for that wait in your timeout. Nothing was tried and the try does not count. Try again. The ticket stays good. |

A code is good once, ever (also across server restarts), and a code older than the newest one used
is refused too, so someone signing in twice within 30 seconds waits for the next code. Accept digits
only and use a numeric keyboard; on Android and iOS use autofill for one-time codes.

When codes lock, admins get a system alert saying that someone has the password (one per hour for an
address lock and one for an account lock). Those locks are for sign-in only. From a session that
already exists, a six-digit code has its own limit (5 in 10 minutes, 10 a day, **429**), so the owner
can always respond: `POST /api/me/password {current, new, code}`. A password change always needs the
current password, and the code when two-step is on. Any password change on such an account sends admins
a system alert, and turning two-step off does too.

The authenticator app shows the account as `AmberSight (server name)`.

The password alone gets nowhere else on such an account. HTTP Basic answers **401** `this account
uses two-step codes, so its password does not work here: use a device token ...` on `/api/` and on
RTSP, and `/api/whoami` answers `"signed_in": false, "two_step_required": true`. A wrong password
looks exactly as it does for any account, so `/api/login` only reveals two-step to someone who has
the password. Sign-in from a linked server is not carried over (`"code": null` from
`/api/links/:id/open`, even on a link set to `"all"`): open that server's own sign-in.

**Exception:** a phone sign-in QR code (`POST /api/users/:name/pair`, `POST /api/pair`) still signs
in without a password or code: an admin made it and vouches for that person. It is written in the
audit log, and one for an admin account takes the admin's own password to make.

Sessions that already exist stay valid when the account turns on two-step, except that its other
sessions end at that moment (the one turning it on stays).

### Device tokens (for programs that watch or do everyday things)

A device token is a long-lived credential for one program or device: no password stored in it, no
code to ask for, and the owner can revoke just that device. A person makes one in **Your account**
(user menu) and gives it to your program, or your app makes one after a sign-in (below). Use it as:

```
Authorization: Bearer ast_0123…(68 characters)
```

or, for clients that only do Basic (RTSP players, older programs), as the password: `user:ast_0123…`.
They start with `ast_` so they can be recognized. The server keeps only a hash: **a token is shown
once and can't be read again, by anyone.** There is no Argon2 on this path, so tokens are fast.

**Tokens can do only what is listed here.** Every other request, including any route added later,
gets **403** `sign in with a password for this`.

| Scope | Allowed |
|---|---|
| `"viewer"` (default) | `GET`: `/api/cameras`, `/status`, `/live/:id` and `/live/:id/info`, `/stream`, `/ws`, `/jpeg`, `/snapshot/:id`, `/events`, `/events/:id/thumb`, `/timeline/events`, `/bookmarks`, `/clips`, `/clips/:id`, `/recordings`, `/playback`, `/playback/picture`, `/seek`, `/still`, `/preview`, `/filmstrip`, `/smart/search`, `/smart/pic/:pic`. `POST`: `/cameras/:id/wake`, `/signals`. Also RTSP. |
| `"admin"` (only for an admin or operator account; "day-to-day control") | All of the above except RTSP, plus `POST`: `/shield`, `/profile`, `/cameras/:id/ptz` (moves and go-to-preset; **403** for `set_preset`, `remove_preset` and `tour`), `/cameras/:id/ptz/aim`, `/cameras/:id/pause`, `/clips/record`, `/events/:id/review`, `/events/:id/protect`; `DELETE /events/:id` (admins, and operators with the `delete_events` right, on their cameras). `GET`: `/profiles`, `/cameras/:id/ptz/presets`, `/cameras/:id/ptz/caps`. A token holds a profile or a pause for 24 hours at most, whatever it asks. Admins get a system alert when a token disarms, pauses or sets a profile, and the audit log names the token. An operator's token can do only what the operator's rights allow (**403** for the rest), on the operator's cameras. |

`GET /api/whoami` also answers a token (`"by_token": true`).

So no token, whatever its scope, can read or change settings, add or change cameras, reach accounts
(`/api/users…`, `/api/me…`), linked servers, helpers, discovery, updates, restart, logs, the audit
log, health, off-site backups, faces, or alert rules. The camera list a token gets has no camera
logins or addresses, as for a viewer.

**Tokens cannot use `/api/push/…` or `/api/presence`.** Nothing would remove a phone's notifications
or stop it counting as someone at home after its token was revoked. An app that needs notifications
or presence signs in with a session (password and code, or a QR code).

**RTSP is not encrypted**, so RTSP refuses a token with the `"admin"` scope (**403**). Use a
`"viewer"` token there, on a network you trust.

A token never does more than its account can do **now**: limits to some cameras apply as for the
account.

| What happens | The token |
|---|---|
| Revoked | **401** from then on. Video the account has open ends within seconds (the account's other video is cut too: reconnect, a session or other token is not affected). If it cannot be removed from the database the revoke fails (**500**) and it stays listed. |
| Password changed | **Keeps working**: that is what tokens are for. Revoke it to cut off a device. |
| Account demoted from admin, or from operator to viewer | Its `"admin"` tokens are deleted for good; being made an admin or operator again does not bring them back. `"viewer"` tokens stay. An operator whose rights are narrowed keeps its tokens, which then do less. |
| Account disabled or deleted | All its tokens are deleted for good. Enabling again does not bring them back. |
| Two-step turned on or off | Keeps working. |

A wrong token counts as a failed sign-in for the lockout (**401**); a live token is not stopped by a
lockout.

### Your account: `/api/me/…` (session or password only)

All need a signed-in person (a session, or Basic on an account without two-step). `password` is
always the account's password. `code` may be `recovery_code` instead wherever it appears.

| Request | What it does |
|---|---|
| `GET /api/me/account` | `{user, admin, two_step: {on, recovery_left, codes_locked}, tokens: [{id, name, scope, created, last_used}], token_limit, sessions: [{id, this, label, ip, signed_in, last_seen}]}` (`last_used` is updated at most once an hour). `sessions` are this account's signed-in devices, the most recently used first: `id` is `ses-…` (it is not the cookie and does not give it away), `this` marks the session of this request, `label` a fixed kind such as `Edge on Windows` (never the raw User-Agent), `ip` the address of its last request, `signed_in` and `last_seen` in epoch seconds. A session made before the list existed has `signed_in: null` and an empty `label`. |
| `POST /api/me/sessions/:id/sign-out` | Sign one of the account's own devices out: its session is gone at once (also from the database) and the account's open video and sockets end (they reconnect, for the devices that are still signed in). `{"ended": id, "this_device": bool}`; for this device the cookie is cleared, as for `/api/logout`. **404** for an id that is not one of this account's (someone else's too: the answers are the same). **500**: it could not be removed from the database and is still signed in. No body, no password. Another device's sign-out also forgets its browser (the next sign-in from it is told to admins again) and deletes the push subscriptions that were turned on from it (subscriptions made before the link was recorded cannot be matched). For an admin account, the devices losing alerts are told (from a list read before; the request does not wait for them) and the admins after. A second session of the browser making the request forgets nothing. Signing out *this* device keeps its browser known, like `/api/logout`. Open video on the account's other devices stops for a moment and reconnects. |
| `POST /api/me/sessions/sign-out-others` | Every device of the account but this one. `{"ended": N}`. Forgets the ended devices' browsers and push subscriptions as above. **500** `…could return at a restart…` if some could not be removed from the database. |
| `POST /api/me/tokens {name, scope?, password, code?}` | `{"token": "ast_…", "info": {...}}`. `code` is needed when two-step is on. At most 20 per account (400). |
| `DELETE /api/me/tokens/:id` | Revoke one |
| `GET /api/me/snooze`, `POST /api/me/snooze {camera, minutes}` | This account's snoozed cameras; snooze one (see "Snooze a camera for yourself"). Device tokens may use both. |
| `POST /api/me/two-step/start {password}` | `{secret, uri, svg, expires_in, setup_id}`: a new secret as text, `otpauth://` link and QR picture. Not on yet. 409 if it already is. |
| `POST /api/me/two-step/confirm {code}` | On. `{"on": true, "recovery_codes": [10 codes]}`, shown this once. Other sessions end. **403**: wrong code (limited like sign-in codes, **429**); **409**: nothing waiting (start again after 15 minutes). |
| `POST /api/me/two-step/cancel {setup_id}` | Forget the secret that start gave out (`setup_id` is in its answer), if it is still waiting for its first code. Never touches codes that are on, or a newer start. |
| `POST /api/me/two-step/off {password, code}` | Off; recovery codes gone; other sessions end |
| `POST /api/me/two-step/recovery {password, code}` | `{"recovery_codes": [...]}`: ten new ones, the old ones stop working |
| `POST /api/me/password {current, new, code?}` | Always `current`, and `code` when two-step is on. All known browsers except this one are forgotten (a password changed by an admin or from the command line forgets all of them), so each is told to admins once at its next sign-in; the list of networks a direct password was seen from starts again. The sessions it ends lose their push subscriptions too (a device with no session keeps its subscriptions). For an admin account those devices are told from a list read before the change (the request does not wait for their push service). **500** says whether other sessions or only the list of known browsers could not be cleared. **403** says which was wrong. **409**: the account changed meanwhile, try again. |

Admins, for others (`/api/users/:name/…`): `GET …/tokens` lists names and dates (never the values),
`DELETE …/tokens/:id` revokes, `POST …/two-step/off {my_password, my_code?}` turns codes off for someone
who lost their phone (not for yourself; it ends that account's sessions). All are audited. `GET /api/users` has `two_step`
(bool) and `tokens` (a count) per account.

An admin changing **their own** password through `POST /api/users` gets **403** while two-step is on:
it would skip the code.

**Changes that take the admin's own password.** A stolen admin session alone cannot do these. The
same request carries `my_password`, and `my_code` (or `my_recovery_code`) when that admin has two-step
on: they are checked like any other code, with the same limits and audit.

| Request | When |
|---|---|
| `POST /api/users` | Creating an admin (`"admin": true`) or an operator, making a viewer an admin or operator or an operator an admin, turning on a right of an operator, enabling a disabled admin or operator, or setting **another** account's `password`. |
| `POST /api/users/:name/two-step/off` | Always. |
| `POST /api/users/:name/pair` | When `:name` is an admin or operator account (also your own) or has two-step on. |
| `POST /api/settings` | When it sets or changes `alerts.action_command` or `odt.command` (programs this server runs; not when left out, unchanged, masked or being cleared), or changes where or whether alerts arrive: any alert destination, changed or cleared (webhook, image post, Telegram and its API address, Home Assistant, ntfy, Pushover, MQTT and its `mqtt_ca_file`, email); `alerts.link_url`, `alerts.system_alerts`, `alerts.system_alert_minutes`, `alerts.pushover_sound`, `alerts.webhook_body`, `alerts.service_rules`; `alerts.mqtt_siren` or `alerts.mqtt_camera_switch` turned on; `alerts.alert_picture` turned back on (turning it off needs nothing; a camera's own `alert_picture` making its pictures go out takes it too, on `PUT /api/cameras/:id` and `POST /api/cameras`); a server taken off `push.app_hosts` (adding one needs nothing); `digest.enabled` going off, `digest.channels`, `digest.cameras`; `watchdog.enabled` going on, or a higher `watchdog.minutes` or `watchdog.max_per_day` (the watchdog holds back the plain offline alert while it works on a camera). Masked and unchanged values and the defaults spelled out need nothing. The old destinations are told first. `alerts.link_url` must be `http://` or `https://` with no user name or password in it: otherwise `{"error": ...}`, before anything is asked. |
| `POST /api/offsite/test` | When it tries a destination other than the saved one. |
| `PUT /api/offsite` | When where backups go changes: kind, folder, S3 settings and keys, or passphrase. Not on/off or schedule. Fields go in the same object. |
| `POST /api/links`, `POST /api/links/code` | Always. |
| `PUT /api/links/:id` | When `signin` is set to `"all"`. |

A new account's `username` (`POST /api/users`, **400** otherwise): at most 64 characters, no control or
invisible characters, not starting with `(`, no `:`. An account that exists keeps working, whatever its
name. Admins are also told, with no password asked, when an admin device is added or removed
(`/api/push/subscribe`, `/api/push/unsubscribe`, naming the account and device) and when a restart is
asked for (`POST /api/system/restart`, naming who). The device of an admin being disabled, deleted or
demoted, or of one that is being removed, is told first.

Admins are also told of: a viewer made an admin; a device token with control rights being made; a
password changed on an admin account, by anyone; new recovery codes; a server being linked; and an
admin giving up their own rights.

Without them: **403** `this change needs your own password...`. Wrong: **403** `your password is wrong`
or `that two-step code is wrong`; too many tries at a code: **429**. If the account changed during the
check: **409**, or **401** if the caller can no longer do this. These and every `/api/me/…` that asks
for a password count wrong tries per session: after 5 in 10 minutes **403** `too many wrong tries:
this session has been signed out`, the session ends, and admins get a system alert.

`POST /api/users` refuses a `password` for your own name for everyone (**400**): use `/api/me/password`.
A QR code for a viewer gives a session that never gains admin rights, even if the account is promoted
later. Admins get a system alert when an admin is disabled, enabled, demoted or deleted by another admin,
when any account is created (a burst of new viewers in one message naming them all), when a recovery code
signs in, and when `reset-two-step` was used.

These need nothing extra: the first account of a server with none, creating or editing viewers
without setting an existing account's password, disabling anyone (an admin must be able to lock someone
out fast), enabling a viewer, and pair codes for viewers without two-step. Device tokens are refused on all of `/api/users…`. The
command line (`ambersight user ...`) is for someone with access to the computer and asks for neither.

What an admin can still do with this: make a phone sign-in QR code for another account (which skips
that account's password and code, and is written in the audit log), and create new admin accounts.
Keep admin accounts few, and turn two-step codes on for them.

### HTTP Basic auth

`Authorization: Basic base64(user:pass)` works on every `/api/` endpoint, including WebSocket
upgrades. Not with the password of an account that has two-step codes on: use a device token.

- The session cookie is checked first; Basic is used only if there is no valid cookie.
- The server checks passwords with Argon2, which is deliberately slow. A successful check is
  cached for **5 minutes**. Prefer the session cookie for apps.
- A wrong Basic password counts as a failed sign-in for the lockout.
- 401 responses carry **no `WWW-Authenticate` header**. Clients that wait for a challenge before
  sending credentials, such as some media players, will never send them. Send the header (or
  cookie) pre-emptively.

### Sign out: `POST /api/logout`

Ends every session named by the request's `as_session` cookie(s) and clears the cookie (with
`Secure` when the request came over HTTPS; a browser only clears a `Secure` cookie from an HTTPS
answer). It always returns **200** with body `{}`.

### Lockout (brute-force protection)

Five failed sign-ins (password, pairing code or Basic) from one IP address within 10 minutes lock
that address out for **10 minutes**. While locked out, `/api/login` and `/api/pair` return
**429**, and so do requests that carry an `Authorization` header but no valid session. A request
with a valid session cookie is never blocked.

### Roles and camera restrictions

| Role | Can do |
|---|---|
| **Admin** | Everything |
| **Operator** | What a viewer can, plus the day-to-day control their rights allow (below). Never settings, accounts, storage, automations or the rest of admin. |
| **Viewer** (non-admin) | All `GET` endpoints in this guide. The only writes allowed are waking a camera (`POST /api/cameras/:id/wake`), opening a linked server (`POST /api/links/:id/open`), reporting and removing their own phones' presence (`POST /api/presence`, `DELETE /api/presence/:device_id`), turning notifications on and off for their own devices and sending them a test (`POST /api/push/subscribe`, `POST /api/push/unsubscribe`, `POST /api/push/test`), sending a signal (`POST /api/signals`), and a few personal-settings endpoints. Every other `POST`/`PUT`/`DELETE`, including PTZ moves, arm/disarm, profile switching, alert pause and manual record, returns **403** `admin access required for changes`. Admin-only reads (settings, logs, health, users, faces, ...) return **403** `admin access required`. Talk (two-way audio) is for admins and operators. |

**Operators.** An operator account is a viewer with rights, each on unless an admin turns it off,
except `siren`, `reboot`, `delete_events` and `switch_cameras`, which are off unless an admin turns them on (`GET /api/whoami` `perms`):

| Right | Allows |
|---|---|
| `ptz` | `POST /api/cameras/:id/ptz` (move, stop, go to a preset, tours; `set_preset` and `remove_preset` get **403** `only an admin can save or delete presets`) and `POST /api/cameras/:id/ptz/aim` |
| `talk_clip` | Talk (`GET /api/cameras/:id/talk`, not with a device token) and `POST /api/clips/record` (also with an `"admin"`-scope device token, although `perms.talk_clip` is then `false`) |
| `arm` | `POST /api/cameras/:id/pause` (for a day at most: a pause with no `minutes`, or more than 1440, lasts a day, as with a device token); and `POST /api/shield`, `POST /api/profile` unless the account is limited to some cameras (they change every camera: **403** `an account limited to some cameras cannot arm, disarm or switch profiles ...`) |
| `events` | `POST /api/events/:id/protect` and `POST /api/events/:id/review`; adding bookmarks (`POST /api/bookmarks`) and changing or deleting their own |
| `lights` | `POST /api/cameras/:id/controls` `light_on`, `light_off`, `siren_stop` |
| `siren` | `POST /api/cameras/:id/controls` `siren` and `siren_stop`. **Off** unless an admin turns it on; never with a device token (`perms.siren` is then `false`) |
| `reboot` | `POST /api/cameras/:id/reboot` for a camera the account may see. **Off** unless an admin turns it on (the camera is offline for a minute or two and records nothing meanwhile); never with a device token (`perms.reboot` is then `false`). `POST /api/cameras/:id/powercycle` stays admin only |
| `delete_events` | `DELETE /api/events/:id` for an event of a camera the account may see. **Off** unless an admin turns it on. A device token with control rights may use it |
| `switch_cameras` | `POST /api/cameras/:id/switch` for a camera the account may see. **Off** unless an admin turns it on (a camera switched off records, detects and alerts nothing); admins are told when an operator switches a camera off; never with a device token (`perms.switch_cameras` is then `false`) |
| `camera_detection` | `PUT /api/cameras/:id` changing only these fields: `motion`, `sensitivity`, `min_object`, `max_object`, `contrast`, `min_travel`, `min_frames`, `break_time`, `motion_algorithm`, `schedule`, `zones`, `ignore_zones`, `zone_polys`, `ignore_polys`, `named_zones`, `alerts`, `alert_interval`, `alert_schedule`, `alert_labels`, `alert_visit_secs`, `alert_night`, `alert_labels_night`, `alert_sound`, `alert_popup`, `alert_ignore_polys`, `alert_priority`, `no_motion_minutes`, `no_motion_schedule`, `audio_trigger`, `audio_margin_db`, `audio_min_db`, `audio_sounds`, `ai`, `ai_labels`, `ai_min_score`, `ai_ignore_parked`, `ai_strict`, `ai_hide_unconfirmed`, `ai_confirm_camera`. Any other field sent with a different value than it has gets **403** `{"error": "only an admin can change these settings of a camera: url, ...", "fields": [...]}` and nothing is saved (the same value sent back is fine, but **send only the fields you change**: some values `GET /api/cameras` shows, such as `url` or the live `motion` flag, are not the stored ones). Also refused: turning `motion` off on a camera that records only on motion (**403**); a change that would restart the camera when operators' changes restarted it 3 times in the last 10 minutes (**429**, with `retry_after` in seconds; admins are told once); and **409** when the camera's settings changed while the request was checked (load and send again). A camera of a linked server: **403**. Every operator change is reported to admins (one message per camera every few minutes, naming the changed settings in plain words), as is marking an event "not a <object>"; the audit log names the fields. |

A device token follows its account's rights as they are now: a right given later also works on
tokens made earlier, and a right taken away stops working on them at once.

A change a right does not cover gets **403** `this account may not do that: an admin can allow it in
Settings, Users`; anything else an admin does gets **403** as for a viewer. Operators read what
viewers read (the trimmed camera list, no settings). `GET /api/camera-defaults` (any signed-in account)
gives the shared defaults a camera uses where it sets none of its own: `motion` (as in the
settings), `ai` (`enabled`, `labels`, `min_score`, `strict`, `ignore_parked`, `hide_unconfirmed`)
and `alerts` (`priority`, `min_interval`). An operator's actions are in the audit log like
an admin's; talking is logged when it starts.

An admin can limit a viewer or operator account to some cameras. For such a **restricted** account:

- `/api/cameras` lists only the allowed cameras, and **no linked-server (remote) cameras**.
- Any single-camera request for another camera (`/api/live/:id/...`, `/api/snapshot/:id`,
  `/api/cameras/:id/...`, `/api/events/:id/...`, `/api/clips/:id`, or a `camera=` query
  parameter naming it) returns **404 `not found`**, as if the camera did not exist. This covers an
  operator's changes too (PTZ, talk, pause, keep, review, camera settings); `POST /api/clips/record`
  for such a camera answers `{"error": "camera not found"}`.
- Lists (`/api/events`, `/api/recordings`, `/api/timeline/events`, `/api/clips`) are filtered to
  the allowed cameras.
- `/api/export` requires a `camera` the viewer may see (400 `choose a camera to export`
  otherwise).

Viewers also get a trimmed camera list. Credentials, storage folders and capture/watchdog
details are removed, and `url`/`sub_url` show only the kind of source (for example
`rtsp://(hidden)`), never the camera's address.

### Origin rule (CSRF protection)

If a request carries an `Origin` header, it must match the `Host` (`host:port`) the request was
sent to. This applies to every non-GET/HEAD request and to WebSocket upgrades. A mismatch returns
**403** `request from another web site refused`. Native HTTP and WebSocket clients usually send
no `Origin` header, which is accepted. If your WebSocket library adds one, set it to
`https://<host>:<port>` exactly as in the URL.

Exception: a request with `Authorization: Bearer <device token>` and no live session cookie is accepted
whatever its `Origin` (an app on another origin, such as a TV's packaged web app). It may do only
what device tokens may do. Basic sign-ins (even with a token as the password), cookies (also
together with a Bearer token) and the sign-in endpoints stay held to the Origin rule. Browsers
still apply their own cross-origin rules: AmberSight sends no CORS headers, so a page on another
web site cannot call it this way.

---

## 3. Cameras and server status

### `GET /api/cameras`

```json
{
  "cameras": [
    {
      "id": 0,
      "name": "Front Door",
      "short_name": "Door",
      "group": "Outside",
      "groups": ["Outside"],
      "enabled": true,
      "online": true,
      "audio": true,
      "ptz": false,
      "on_demand": false,
      "sleeping": false,
      "device_sleeping": null,
      "battery": null,
      "record": true,
      "motion": false,
      "alerts_paused": false,
      "alerts_paused_until": null,
      "switched_off": false,
      "packages": true,
      "overlay_text": "{name} {date} {time}",
      "overlay_pos": "bottom-left",
      "url": "rtsp://(hidden)"
    }
  ]
}
```

The list carries many more per-camera settings (zones, schedules, AI thresholds, and so on) that
a viewer app can ignore. The fields useful to a viewer:

| Field | Type | Meaning |
|---|---|---|
| `id` | int | Camera id used in URLs. **Not stable across server restarts or camera removal**: it is the camera's slot number. Key your local data (layouts, favorites) on `name`, and refresh ids from this list on every connect. |
| `name` | string | Display name; unique on this server. Events, recordings and playback refer to cameras **by name**. |
| `short_name` | string | Short label for dense layouts (may be `""`) |
| `groups` / `group` | string[] / string | Groups the camera is in / its first group (`""` if none). There is no separate groups endpoint: build the group list from these fields (a camera can be in several groups). |
| `enabled` | bool | Camera turned on |
| `online` | bool | Stream currently connected |
| `motion` | bool | Motion detected right now |
| `motion_enabled` | bool | The camera's motion-detection **setting** (`motion` above is motion happening now) |
| `switched_off` | bool | Switched off by hand (`POST /api/cameras/:id/switch` or MQTT `<prefix>/<cam>/enabled/set`): no recording, motion or AI detection and no alerts, while the camera stays connected (`online` and live view work; a recording camera's stream restarts once when it is switched off or on (a short gap in live view)). Not the same as `enabled` (which stops the camera altogether). Show it, e.g. "Switched off". |
| `ai_last` | object or null | The last wanted object the AI saw live: `{"label": "person", "score": 0.87, "age_ms": 1200}` (`age_ms` = how long ago). `null` until one is seen. |
| `zone_polys`, `ignore_polys` | arrays | Detection zones and ignore areas drawn as polygons (`{"points": [[x, y], ...]}`). Coordinates are fractions of the picture (0 to 1). A viewer app can ignore them. |
| `ffmpeg_why` | admin only; string or null | Why the camera is read by ffmpeg rather than the built-in reader, naming the setting to change where there is one (burned-in text, `ingest = "ffmpeg"`, a local device, or the built-in reader's automatic switch with its reason). `null` on the built-in reader. |
| `via` | string or null | How the built-in reader is connected when the camera's `connect` setting is `"baichuan"` or `"auto"`: `"RTSP"` or `"Baichuan"`. `null` on the default setting. |
| `via_note` | admin only; string or null | Why that way is in use (Auto's last switch, e.g. `"Baichuan failed 3 times: ...; using RTSP"`), a stop (a refused password), or that the Baichuan session is not AES-encrypted. |

Next to `cameras`, the reply has `overlay_vars`: the current overlay variables as `{"NAME": "value"}` (the same as `GET /api/overlay`).

### `GET /api/cameras/:id/netinfo[?refresh=1]` (admin)

The camera's network details, for a "Network" page in your app. Viewers get **403**; an unknown camera is **404**. Never contains a user name or password. Slow answers (maker/model
and MAC) are remembered for 5 minutes; `refresh=1` asks again. May take up to about 8 seconds
when the camera does not answer.

```json
{ "id": 1, "host": "10.0.0.5", "ip": "10.0.0.5", "mac": "aa:bb:cc:00:11:22",
  "scheme": "rtsp", "stream_port": 554, "onvif_port": 8000,
  "stream_path": "/live/ch0", "sub": { "port": 554, "path": "/live/ch1" },
  "ingest": "native", "online": true, "fps_setting": 10,
  "reachable": true, "connect_ms": 3, "error": null,
  "maker": "Acme", "model": "X100", "firmware": "1.2.3", "serial": "123" }
```

`host` is as configured, `ip` what it resolves to. `mac` is `null` unless the camera is on the
same network as the server. `maker`, `model`, `firmware` and `serial` are `null` unless
`onvif_port` is set and the camera answers. A camera that is not on the network (for example a
computer's camera) returns `host: null` and a `note`.

### `GET /api/cameras/:id/report` (admin)

The camera report: one text file (`text/plain; charset=utf-8`, `Content-Disposition: attachment`,
named `ambersight-camera-report-<camera>-<date>-<time>.txt`) to attach to a bug report about a
camera. Viewers, operators and device tokens get **403**; an unknown camera is **404**; while a
report for the same camera is being made, **429**. It takes up to about 20 seconds.

The file starts with a readable summary, followed by a line `=== JSON (the same, for tools) ===`
and the same facts as one JSON object:

| Key | What |
|---|---|
| `system` | `version`, `os`, `arch`, `install` (container, package or program files, and whether it runs as a service), `ffmpeg` |
| `camera` | its settings: `url` and `sub_url` without sign-in or secret query values, `username` and `password` as `"set"` / `"not set"`, `onvif_host`, `onvif_port`, recording and decoding settings |
| `state` | `ingest` (`native`, `ffmpeg`, `ffmpeg (fallback)`), `fallback_reason`, `online`, `last_error`, `reconnects` and their times |
| `stream_ends` | the last 10 reasons the stream ended, since the server started |
| `describe.main`, `describe.sub` | an RTSP DESCRIBE: the camera's `server`, its streams and the raw `sdp` |
| `probe.main`, `probe.sub` | `ffmpeg -i` on the stream: each stream's codec, size, fps, audio rate and channels, and ffmpeg's last lines |
| `onvif` | maker, model and firmware, and the ONVIF profiles (name, size, codec, stream address), when the camera has an ONVIF port |
| `baichuan` | the Reolink port 9000 session, for a camera that connects that way (else `null`): `signed_in`, `aes` (true for both AES modes; with AES, code 0xdd02, the camera's video itself is not encrypted, so `aes: true` covers its messages only), `encryption` (the mode with the camera's code, e.g. `"AES, 0xdd02"`, `"BC/XOR, 0xdd01"`), `device_type`, `firmware` and more |
| `log` | the last 50 log lines naming the camera |

Each of `describe`, `probe` and `onvif` is `{ "status": "ok" | "failed" | "timed out" | "skipped",
"ms", "note", "data" }`. Battery cameras that are asleep are not asked (that would wake them).
Cameras behind a hub or NVR (a Reolink channel, or another camera at the same address) get no
extra DESCRIBE or ffmpeg probe: `describe` shows the SDP of the session running now, or
`"skipped"` with "skipped for hub cameras".

User names, passwords, stream keys, UIDs and the values of `password`, `pwd`, `passwd`, `pass`,
`user`, `username`, `usr`, `token`, `key`, `apikey`, `api_key`, `auth`, `loginuse`, `loginpas`, `pw`,
`psw`, `pswd`, `access_token`, `secret`, `session`, `sid`, `sig`, `signature`, `loginpass`, `adminpass`,
`userpass`, `passkey` (also as the last part after `_` or `-`), and names ending in the word `pass`,
`pwd`, `token`, `key` or `secret` after `_`, `-` or a change of case (`x_pass`, `camToken`; not
`monkey` or `bypass`), in addresses and in `name=value` text, are removed from every part. A
password typed raw with a `/` in it (`rtsp://u:pa/ss@host/x`) counts as a password, unless the
address already starts with a host[:port] (`rtsp://camhost:554/live@2` keeps its `@` in the path). SDP `a=control`, `u=` and `o=` lines that hold an `@` are left out. The whole
file is checked for the camera's own sign-in (as typed, percent-encoded, with only spaces encoded,
JSON- and XML-escaped, base64, and base64 of `user:password`) before it is sent. At most two
reports are made at once (an ONVIF lookup that outlives its report counts), else **429**. A password or user name shorter than 6
characters is removed only inside addresses and key=value pairs (elsewhere "1234" is just a
number, and replacing it would also break the JSON); the summary then starts with a `WARNING:` line
and the JSON has `scrub_note`: review such a report before sharing it. It does contain the
camera's network address.

### `GET /api/status`

```json
{
  "app": "AmberSight",
  "name": "Home NVR",
  "version": "0.9.0",
  "uptime_seconds": 86400,
  "cameras": 6,
  "online": 6,
  "armed": true,
  "arming_until": null,
  "arm_delay": 30,
  "events": 1234,
  "webhook": false,
  "checking_recordings": false,
  "storage": { "…": "…" },
  "profile": { "…": "…" },
  "ffmpeg": { "…": "…" },
  "tailnet": {
    "name": "nvr.tail1234.ts.net",
    "addresses": ["100.101.102.103", "fd7a:115c:a1e0::9"],
    "urls": ["https://100.101.102.103:8090", "https://[fd7a:115c:a1e0::9]:8090"]
  }
}
```

`tailnet` is the server's Tailscale address, or null when it has none. It only lists addresses
the server listens on: with the default `bind = "0.0.0.0"` that means IPv4 only. An app can offer `urls[0]`
as the remote address after a sign-in at home. `urls` lists the addresses the app can use, best
first. `name` is the MagicDNS name. It goes in `urls` only when the server's HTTPS certificate
covers it. AmberSight's own certificate always covers the tailnet addresses. It covers the name
only when the name was in the HTTPS names before the certificate authority was made. With your
own certificate files, the name counts when the certificate lists it or a wildcard for it.
The server finds its addresses on its own network interfaces, and the name in the HTTPS names
or from `tailscale status` while Tailscale is running. On Docker it only sees them with host
networking, or a Tailscale sidecar in kernel (TUN) mode. The demo account and wall displays always get null.

`checking_recordings` is true while AmberSight checks its recordings after a start (the web app
shows a notice while it is, and playback and the timeline can be slow). `armed` is the global arm state ("shield"). `arming_until` is the epoch-seconds time an arm
delay will finish, or null. `profile` is the active profile. Viewers do not receive `data_dir`
or storage folder paths. The exact shapes of `storage`, `profile` and `ffmpeg` are internal and
not described here.

`GET /api/health` (cameras, disks, warnings) is **admin-only**. It returns
`{"ok", "warnings", "short", "fixes", "problems", "notes", "note_fixes", "cameras", "disks", "new_cameras"}`; `short` has a few words for each entry of `warnings` (same order, for a small badge); `warnings` are in plain words with no stream address, and each `cameras[]` entry has `last_error_plain` (the camera's last error in words, no address) beside the raw `last_error`; each `problems` entry is
`{"key", "text"}`. `new_cameras` lists what the hourly new-camera check (`[discovery] watch`)
found that is not a camera on this server yet and was not ignored: `{"ip", "kind"` (`onvif` or
`rtsp`)`, "name", "first_seen"}` (Unix seconds). It is information, not a problem. A folder that is full while the oldest recordings make room is not a
warning; disk warnings come when free space is below what the drive should keep (a problem
only when it cannot be freed, or under 2% free). Besides camera and disk problems, `warnings` may contain `AI object detection
is stalled: no check has worked for the last two minutes` (problem key `ai`), `curl is not installed, so AmberSight
cannot use these: webhook, the AI server. Install curl and this warning clears within a minute` (problem key `curl`, only while
something that sends with curl is set up and curl cannot be run), `the Intel graphics card
stopped responding to the AI; using the processor until AmberSight restarts` (problem key
`ai-card`, while the AI is on), and a camera whose
recording is re-encoded on the processor after it fell back to ffmpeg by itself. `notes` are
information, not problems (`ok` stays true): graphics cards that cannot decode (`Hardware
decoding unavailable on /dev/dri/renderD128 (…); /dev/dri/renderD129 is used instead`), hardware
decoders that failed while running, `<camera>: motion is decoding the full-size stream (3840x2160
H.265) on the processor; …` for a network camera (not a battery one) with no sub stream unless the
camera has `no_sub_ok`, and a recording re-encoded on the processor because of the camera's own
settings (burned-in text, Direct copy off). `note_fixes` gives a button for some
notes: `{"note": index into notes, "camera": id, "kind": "substream" or "settings"}`; both open
the camera's settings. Each `cameras[]` entry has `decode` (as in
`GET /api/cameras`) and `ffmpeg`: the ffmpeg processes the camera runs now, in words (for
example `["motion decoder (sub stream)", "live conversion"]`).

`GET /api/hwdecode` (**admin**): the Hardware decoding preference, the cards, what the start-up
test of hardware decoding found, and how each camera decodes now: `{"prefer": "auto", "nvidia",
"intel" or "off", "auto_supported": bool (Linux and Windows), "tested": bool, "nodes": [{"path",
"driver", "gen12": true (Intel Gen12 or newer; left out otherwise), "name", "tests": [{"kind": "vaapi",
"qsv" or "d3d11va", "device", "codec": "h264" or "hevc", "ok", "reason", "ms"}]}], "nvidia": {"present": bool,
"tests": [{"kind": "cuda", "device": "", ...}], "memory": {"free_mb", "total_mb", "used_mb"} or
null, "smi": "ok", "missing" (nvidia-smi not found: no memory check) or "unknown"},
"nvidia_min_free_mb": int (what Auto keeps free on the card), "order": ["NVIDIA (NVDEC)", "Intel Quick Sync on
/dev/dri/renderD128", ...] (what Auto tries, best first, for H.264), "auto": {"h264", "hevc"} (what
Auto uses, or null), "notes": […], "cameras": [{"id", "name", "decode"}]}` (`decode` as in
`GET /api/cameras`). On Linux a node is a render node (`path` "/dev/dri/renderD128", `driver` the
kernel's: "i915", "xe", "amdgpu" ...); on Windows each display adapter but an NVIDIA one is a node
with `driver` "d3d11", `path` its number in Windows' list and `name` its name (tested with
"d3d11va"). A camera's `hwaccel` may be `"d3d11va"` or `"d3d11va:<number>"` on Windows; a number
Windows does not have uses the processor, and `decode.note` says so.

The preference is the settings section `hwdecode`: `GET /api/settings` has `"hwdecode":
{"prefer": "auto", "nvidia_min_free_mb": 1536}`, and `POST /api/settings` with `{"hwdecode":
{"prefer": "intel"}}` changes it (other values get an error). `nvidia_min_free_mb` (0 to
1000000; 0 = off) is the video memory Auto keeps free on the NVIDIA card: a camera starts or
moves onto NVDEC only while that much, plus about 300 MB for the decoder, stays free; otherwise it
uses the next way and its `decode.note` says why. `prefer: "nvidia"` and a camera's own `hwaccel:
"cuda"` ignore it. It applies at once: decoders that follow Auto move to the new
choice at their next keyframe (a camera on the ffmpeg pipeline starts its session again).

`POST /api/cameras/:id/sub-suggest` (**admin**, no body): sub-stream addresses for a camera that
has none, from its ONVIF profiles and from the usual addresses of common cameras (Reolink,
Dahua / Amcrest, Hikvision). Each is tried: `{"suggestions": [{"url", "from": "onvif" or
"pattern", "works": bool}]}`. Nothing is saved; set `sub_url` with `PUT /api/cameras/:id`.

### `GET /api/stats`

Live figures for the web app's status panel. Available to viewers (restricted viewers see only
their cameras; folder `path` values are left out for non-admins). It is meant for that panel, so
treat the shapes as stable but not promised. Optional `since` asks for history from a sequence
number on. Main keys:

| Key | Contents |
|---|---|
| `cpu`, `mem`, `fps`, `uptime_s` | Machine and program load, frames per second, uptime |
| `cameras[]` | Per camera: `id`, `name`, `enabled`, `online`, `sleeping`, `fps_in` (frames per second arriving), `cfg_fps` (frames per second it is set to), `kbps` (measured video bit rate, 0 when offline; `null` when it is not measured: a camera on the ffmpeg pipeline that does not record all along. On the ffmpeg pipeline it is the bit rate of the continuous recording), `dropped_1m` (frames the decoder dropped in the last minute), `reconnects` (stream drops since start) |
| `storage[]` | Per recording folder: `name`, `used`, `cap`, `free`, `total` (bytes, for the drive), `tier` (`new` = where recordings land, `stored` = the archive), `write_bps` (bytes per second written), plus `pct`, `rolls`, `auto` (the cap is automatic: what the drive can spare while keeping `target_free` bytes free), `target_free`, and `level` (`""`, `info` = full and pruning keeps up, `warn`, `crit`) with its short `label` (e.g. `Full · keeping 9 days`) |
| `ai` | `state` (`off`, `idle`, `ok` or `stalled`), `device`, `checks_1m`, `errors_1m`, `p50_ms`, `p95_ms`, `last_ok_s` (seconds since the last good check; may be null) |
| `net` | `{"rx_bps", "tx_bps"}` bytes per second, or `null` where the machine cannot report it |
| `gpu` | `null` where unreadable, else `{"util", "adapters": [{"name", "util", "vram_used", "vram_total"}]}`; `util` is percent busy (the busiest card at the top level). The VRAM fields may be null. |
| `history`, `history_1h` | Recent samples. `history` is the short, fine-grained series; `history_1h` has one averaged point per minute for up to an hour (`step_s` is the spacing) with series `cpu`, `mem`, `fps`, `ai_p50`, `ai_checks`, `gpu`, `rx`, `tx` and `writes` (a map of folder name to bytes per second) |

---

## 4. Live video

### Choosing a method

| Method | Format | Best for | Notes |
|---|---|---|---|
| `/api/live/:id/ws` | fMP4 (H.264/H.265, optional audio) over WebSocket | Full-quality single view | Needs the camera on the native pipeline (see `/info`) |
| `/api/live/:id/stream` | Same fMP4 over one endless HTTP response | Players that take a URL | **Not available for linked-server cameras** (404) |
| `/api/live/:id/jpeg` | JPEG frames over WebSocket | Grids of many cameras | Analysis-size frames (about 640 px wide by default); works for every camera; does not wake battery cameras |
| `/api/live/:id` | MJPEG `multipart/x-mixed-replace; boundary=frame` | Simple image views | Polled at about 10 fps; wakes a battery camera (it counts as watching); for linked-server cameras it returns a single JPEG (not asked while one is asleep on an older server: 503) |
| `/api/snapshot/:id` | Single JPEG | Thumbnails, posters | Latest analysis frame; 503 `no frame captured yet` if none. Never wakes a battery camera: asleep, it is the last picture taken (`x-camera-asleep: 1`; `0` when the picture is current), or 503 (also with `x-camera-asleep: 1`) when there is none; wake one with `POST /api/cameras/:id/wake`. A linked server's camera: as that server's camera list last said (refreshed about every 20 s) |

### `GET /api/live/:id/info`

```json
{
  "main": { "mime": "video/mp4; codecs=\"avc1.640033, mp4a.40.2\"", "width": 2560, "height": 1440, "audio": true },
  "sub":  { "mime": "video/mp4; codecs=\"avc1.4d401f\"", "width": 640, "height": 360, "audio": false },
  "viewers": 1,
  "waking": false
}
```

- `main` / `sub` are `null` when that stream is not running. Both are `null` for cameras on the
  ffmpeg pipeline (no fMP4 live) and for offline cameras. Then use JPEG/MJPEG.
- `mime` contains RFC 6381 codec strings:
  - video: `avc1.*` (H.264) or `hvc1.*` (H.265)
  - audio, if present: `mp4a.40.*` (AAC), or `flac` (the server converts G.711 camera audio to FLAC)
- `video_mime` appears only for a stream with audio: the codecs of its picture-only form. Add
  `&audio=0` to `/ws` or `/stream` to get that form (no audio track, less data). Use it for muted
  views, and as the fallback when a player stops on the audio track: one audio frame a decoder
  rejects ends playback of the whole stream in most players. Use `video_mime` as the MIME type
  with `audio=0`. A stream without audio is the same either way.
- `waking: true` means a battery camera is still connecting. Asking for `/info` wakes it. Ask
  again in about 1 s.
- Unknown camera: 404.

### `GET /api/live/:id/ws?q=main|sub` (WebSocket)

- `q` defaults to `main`. If the requested stream is not running, the server falls back to the
  other one. Use `info[q] || info[other]` to know which codec you will get.
- Every message is **binary**. The first message is the **init segment** (`ftyp`+`moov`). Next
  come cached fragments starting at the latest keyframe, then one `moof`+`mdat` fragment per
  message as they arrive.
- The server ignores anything the client sends, apart from close.
- The server **closes** the socket when:
  - the camera's stream restarts (parameters may change)
  - the client falls too far behind (the server buffers about 256 fragments per viewer)
  - no stream is available
  - for linked-server cameras, when sharing is turned off

  Reconnect, and fetch `/info` again first. The web app retries with backoff from 0.5 s up to
  10 s.
- For on-demand (battery) cameras the server wakes the camera and waits **up to 60 s** for the
  stream before closing.

### `GET /api/live/:id/stream?q=main|sub`

The same bytes as the WebSocket, as one endless `Content-Type: video/mp4` body, with
`Cache-Control: no-store` and header `X-Live-Mime: <mime with codecs>`. The response ends when
the stream restarts or the client lags. Failure statuses: 404 for an unknown camera, 503
`no live stream (camera offline or on the ffmpeg pipeline)`.

### Best quality on every device: `caps`

A player can say what its decoders take. The server then sends the stream untouched when it
fits, and otherwise transcodes it to the largest size that fits. Use it when a device cannot
play a camera's main stream as it is (an Android TV whose hardware HEVC decoder stops at
4096x2304 and a 4608x1728 camera, for example), instead of falling back to the sub stream.

`caps` is taken by `GET /api/live/:id/stream`, `GET /api/live/:id/info`, `GET /api/playback`
and `GET /api/clips/:id`. Without `caps` nothing changes (same bytes as before). Fast playback
(`speed`), `reverse=1` and clip downloads ignore it. A playback download (`download=1`) with
`caps` is a file made to fit the device: see [Downloads that fit the device](#downloads-that-fit-the-device).

**Format.** A comma list of `codec:WxH[@fps]`:

```
caps=h264:4096x2304@56,hevc:4096x2176@60,hevc10:4096x2176@60
```

- Codecs: `h264`, `hevc` (8-bit only), `hevc10` (10-bit HEVC; also takes 8-bit). Unknown
  codecs (`av1`, ...) are skipped; a codec not listed means "can't decode it". At most 16
  entries.
- `WxH` is the largest frame that decoder takes, either way round: a landscape source must fit
  `max(W,H)` x `min(W,H)`, a portrait one the same box turned. So send the decoder's landscape
  limit (e.g. `4096x2304`); a portrait camera (`1728x4608`) is checked against `2304x4096`. If
  your decoder is not symmetric, check rotated sizes yourself. 16–16384.
- `@fps` (optional, 1–1000): the highest frame rate at that size.
- `area:WxH` (optional, anywhere in the list; its size is not used but must be well formed):
  judge each listed size as a limit on the picture's **area**, not on each side. A source then
  fits an entry when it has no more pixels than `W×H` and its longer side is at most
  `√(8·W·H)` (the bound H.264 and HEVC levels put on a picture), e.g. an iPhone that says
  `hevc:4096x2304` (9.4 MP, longest side 8689) gets a 4608x1728 camera (8.0 MP) untouched.
  A source converted only for its frame rate or codec keeps its own size when it fits by area.
  Send it only for decoders that really work by level, such as Apple's (VideoToolbox);
  Android's MediaCodec and browsers report per-side limits and should not. Check `features`
  for `"caps_area"`: an older server skips the entry as an unknown codec and judges per side.
- A malformed entry, or no codec the server can send, is `400` with the reason as text.
- Read the sizes from Android's `MediaCodecInfo.VideoCapabilities`
  (`getSupportedWidths()`/`getSupportedHeightsFor()` and `getSupportedFrameRatesFor()`) of the
  hardware decoders, or from the browser's `MediaCapabilities.decodingInfo()`.
- Check `GET /api/whoami` `features` for `"caps"` first: an older server ignores `caps` and
  sends the stream as it is.

**The rule.** Each codec is checked with its own size and fps:

1. The source codec (with its bit depth: 10-bit HEVC needs `hevc10`) is listed, the source size
   fits that entry's `WxH`, and its frame rate is at most that entry's fps (+0.5): **sent
   untouched**, exactly as without `caps`.
2. Otherwise **transcoded**, with the listed codec that gives the largest picture: for each
   entry, the largest size inside its `WxH` keeping the aspect (even sizes, never larger than
   the source); the largest of those wins, and on a tie `h264`, then `hevc`, then `hevc10`
   (always sent as 8-bit HEVC). Frame rate capped at that entry's fps (only once the source's
   rate is known: live, after its first ten frames; a cap above the source's rate changes
   nothing). Audio passed through unchanged. Bit rate: 0.08 bits per pixel per frame for H.264,
   0.05 for HEVC, between 0.3 and 40 Mbit/s (4096x1536 at 20 fps: about 10 Mbit/s H.264, 6.3
   Mbit/s HEVC). No B-frames; a keyframe every second live, every two seconds for recordings.
3. A transcode smaller than 128 px on its short side is not made: the player gets the best
   untouched stream instead (`transcoded: false`, `why` says why it did not fit).

Example: the camera is 4608x1728 HEVC at 20 fps; with the caps above, HEVC's 4096x2176 is too
small for it as it is. H.264 (4096x2304) and HEVC (4096x2176) both give 4096x1536, a tie, so it
is transcoded to H.264 4096x1536 (`why: "too_big"`).

**Encoders.** The server picks the best video encoder that worked in a short test encode at
start: NVIDIA NVENC, Intel Quick Sync (`qsv`), VAAPI (Linux Intel/AMD), VideoToolbox (Mac), AMF
(Windows AMD), decoding on the same graphics card where it can. Without one it encodes in
software (x264/x265), at most `max_software` at a time (default 1). When the graphics card will
not start one (consumer NVIDIA cards allow a limited number of encodes at a time, other
programs' included), it is made in software if a software place is free. Requests in the first
seconds after the server starts, before the test encode has finished, get `busy_fallback`.
Settings in `config.toml`:

```toml
[transcode]
encoder = "auto"      # or "nvenc", "qsv", "vaapi", "videotoolbox", "amf", "software", "off"
max_hardware = 6      # transcodes at a time on the graphics card (the whole server)
max_software = 1      # transcodes at a time in software
max_per_user = 4      # per account: transcoded streams watched, and live transcodes started
cache_seconds = 600   # a converted clip or playback is kept on disk this long after its last use
cache_entry_mb = 2048 # past this a copy leaves the cache (its conversion goes on for its players)
cache_total_mb = 4096 # all copies together; 0 keeps none
```

When decoding on the graphics card fails to start for a source while software decoding of the
same input with the same encoder then works, the server uses software decoding for that
encoder, card, source codec and bit depth for the next hour (one warning in the log), so the
next start does not lose seconds on the failed try. It is settled as soon as the software try
makes its first output. A start where both fail with that encoder (a damaged clip, or an encoder
that fails, even if another encoder then works), or one the viewer left, changes nothing.

Limits per account (on a server without sign-in all players count as one account):

- Each transcoded response (a live viewer, also one sharing a running transcode, or a
  recording) counts against `max_per_user` while it runs.
- A live transcode an account started also counts against its own `max_per_user` (separately)
  until it stops.
- An account starts at most 6 transcodes a minute.

Over a limit, the player gets `busy_fallback`.

**When it is not transcoded although it does not fit** (no place free, over a limit,
`encoder = "off"`, no encoder works, or too small): the player gets the largest untouched
stream that fits (live: the other stream, usually `sub`; recordings: the other stream's
recording, sub or main, if it was recorded), and when **none** fits, the smallest stream there
is (live) or the one asked for (recordings) as it is, which the player may not be able to
decode. `why` is `busy_fallback` or `off` (or the reason it did not fit). Check
`transcoded`/`why` (or the `X-AS-*` headers) and tell the user.

**Answers.** `GET /api/live/:id/info?caps=...` (with the same `q` and `audio` you will use)
adds these fields to its usual answer. It starts nothing; `encoder` is the one that would be
used (or the one running):

```json
{
  "main": {...}, "sub": {...}, "viewers": 0, "waking": false,
  "codec": "h264", "width": 4096, "height": 1536, "fps": 20.0,
  "transcoded": true, "bitrate_kbps": 10066,
  "source": { "codec": "hevc", "width": 4608, "height": 1728, "fps": 20.0, "bit_depth": 8 },
  "encoder": "nvenc",
  "why": "too_big"
}
```

| Field | Meaning |
|---|---|
| `codec`, `width`, `height`, `fps` | What you will receive (`fps` `null` when not known yet) |
| `transcoded` | `true`: re-encoded by the server |
| `bitrate_kbps` | Target bit rate when transcoded, else `null` |
| `source` | The stream as the camera sends it (`codec` `h264`, `hevc` or `other`) |
| `encoder` | `nvenc`, `qsv`, `vaapi`, `videotoolbox`, `amf`, `x264`, `x265`, or `null` (untouched) |
| `why` | `null` (untouched, it fits), `too_big`, `codec`, `fps` (why transcoded), `busy_fallback`, `off` (why not transcoded although it does not fit), `text` (a download converted for `burn_text=1`) |

The video responses carry `X-AS-Codec` (`h264`/`hevc`), `X-AS-Width`, `X-AS-Height`,
`X-AS-Transcoded` (`1`/`0`), and when they apply `X-AS-Encoder` and `X-AS-Why`.

**Live** (`/api/live/:id/stream?caps=...`): one transcode runs per camera stream and output
(codec, size, fps cap, with or without audio) and is shared by everyone watching it; it stops
about 5 s after the last viewer leaves (3 s after its first picture if nobody came), and ends
(the response ends; reconnect) when the camera's stream restarts. A viewer that takes nothing
for 10 s no longer keeps it running. The first picture takes about half a second longer than
untouched; then about 50 ms more delay. If no picture comes within 7 s the viewer gets the
untouched choice (`busy_fallback`) instead. Low-delay encoder settings, one fragment per frame.
`X-Live-Mime` has the transcoded codecs. `HEAD` with `caps` answers the headers only and starts
nothing. The response ends when the account is turned off. The WebSocket form (`/ws`) does not
take `caps`; linked-server cameras ignore it.

**Recordings and clips** with `caps`, when transcoded: a fragmented MP4 streamed as it is made
(`Content-Type: video/mp4`, no `Content-Length`, no byte ranges). To seek, ask again with
`start`:

- `/api/playback?camera=&from=&to=&caps=...&start=<ms>`: `start` is a moment (epoch ms) within
  `from..to`; a value no larger than the window's length (`to - from`) is taken as ms after
  `from`; any other moment before `from` is `from`. A transcode begins **exactly** at `start`
  (the frames before it in its group of pictures are decoded and dropped). Untouched answers
  with `caps` begin at the keyframe at or before `start` (as if `from` were `start`).
- `/api/clips/:id?caps=...&start=<ms>`: ms from the clip's start; a transcode begins exactly
  there. Untouched clips ignore it (use ranges as before). A `start` at or past the clip's end
  is `400 start is past the end of the clip`.
- Headers on a transcoded answer: `x-clip-start-ms` (epoch ms of the video's time 0, which is
  `start`), `x-clip-end-ms`, `x-clip-sub`, `x-clip-reverse` (`0`), `x-clip-frames` (`0`),
  `X-AS-Duration-Ms` (the whole clip or window) and `X-AS-Media-Duration-Ms` (what is sent).
  Untouched clips with `caps` also carry `x-clip-start-ms`, `x-clip-end-ms` and `x-clip-sub`.
- **Reading the headers only:** `Range: bytes=0-0` (or `HEAD`) with `caps`, when it would be
  transcoded, answers **200 with an empty body** (`Content-Length: 0`) and all the headers
  above; no transcode starts. (Untouched answers are as before: 206 with one byte.)
- **Range on a converted answer.** A conversion has no byte positions of its own, so the server
  keeps a copy of each converted answer on disk for a while (10 minutes after its last use, at
  most 2 GB each and 4 GB together; the `[transcode]` settings `cache_seconds`, `cache_entry_mb`
  and `cache_total_mb`, and `cache_total_mb = 0` turns it off). ExoPlayer reopens the same URL
  with `Range: bytes=N-` (N is often the first fragment's offset); that works:
  - The copy is found by account, recording, `caps`, `start` and `quality`, so send the same
    URL. A range from another account, or with other `caps` or `start`, is a different answer.
  - Answers read from the copy send `Accept-Ranges: bytes`. Answers streamed straight from the
    conversion (no copy is kept) send `Accept-Ranges: none`.
  - Once the conversion has finished: **206** with `Content-Range: bytes N-M/total` and
    `Content-Length`. A repeat of the request from the start is **200** with `Content-Length`.
  - While it is still running, the size is not known. A range whose first byte is already
    written is **206** with `Content-Range: bytes N-*/*` and no `Content-Length` (chunked); the
    body follows the conversion to its end. (`N-*/*` is not valid HTTP; players that read to the
    end of the body, as ExoPlayer does, take the length as unknown.) A range past what is written
    waits for it (see the waits below), then **416**; a far seek moves the conversion on to it. A repeat of the request from the start joins
    the running conversion; so does a second request made at the same moment as the first (one
    conversion, not two).
  - A bounded range (`bytes=N-M`) waits for byte M. When it comes in time: **206**
    `bytes N-M/*` with `Content-Length`; when not, **206** `bytes N-*/*` with no length, and the
    body still ends after byte M.
  - A range from byte 0 with an end (`bytes=0-1`, as AVPlayer sends, or `bytes=0-N`) starts the
    conversion like a request without a Range and is answered **206** from its new copy.
    `bytes=0-0` is still the headers-only request above (never read from a copy).
  - Waits: while nothing is written yet, a request waits as long as every way the conversion
    may try can take (when decoding or encoding on the graphics card fails to start, the next
    way is tried, each given 15 seconds); once bytes have come, up to 30 seconds for more. A
    request waiting for its bytes counts as a reader, so the conversion keeps running for it.
  - The conversion keeps running after the first connection closes, as long as someone is
    reading the copy, and stops about 10 seconds after the last reader goes (then its encoder
    place and account count are free). It runs at most about 64 MB ahead of the furthest
    reader.
  - A copy whose conversion failed or was stopped answers only a range inside what it wrote.
    A request from the start, or a range past what it wrote, drops it: from the start, a new
    conversion begins; a range from further in is **416**.
  - A copy that reaches `cache_entry_mb`, or the total when nothing older can be dropped, leaves
    the cache: its conversion goes on for the players reading it, but later requests do not find
    it. When the total is full of copies in use, a new answer is streamed without a copy.
  - Recordings that may still grow are not kept, since a later request would get more: a
    playback window whose `to`, or an event clip whose event end with its post-roll, is in the
    future or less than a recording segment's length (`segment_seconds`) plus 15 seconds ago.
    They are streamed. A Range from byte 0 on them (`bytes=0-1`) gets the whole answer as a
    **200** (the range is ignored); a Range from further in is **416**. A deleted event's copies
    are dropped.
  - No copy (expired, never made, not kept, caching off or full): **416**
    (`Content-Range: bytes */*`, `x-as-transcoded: 1`): ask again with `start=`. (0.9.0 sent the
    untouched file's bytes from that offset instead, which broke a player that began on the
    converted stream.)
  - All of these carry the same `x-as-*` and `x-clip-*` headers as the first answer. A range
    served from the copy needs no encoder place and counts against no account limit. When the
    answer would be untouched (the video already fits, or no encoder works), ranges work as
    usual. A server that was busy at the first request and sent the untouched file can answer a
    later range with 416 once it has room again; treat 416 the same way.
- `info=1` (with the same `caps`/`start`/`quality`; also without `caps`) answers JSON instead
  of video: the live fields above plus

  | Field | Meaning |
  |---|---|
  | `start_ms` | Epoch ms of the first frame of the whole clip or window (a saved clip file: the event's start minus pre-roll) |
  | `duration_ms` | Length of the whole clip or window, ms |
  | `media_start_ms` | Epoch ms of what the video's time 0 will show: `start` exactly when transcoded; the keyframe at or before it when untouched (a clip sent as it is: `start_ms`) |
  | `media_duration_ms` | Length of what will be sent, ms |

  Without `caps` it describes the recording as it is sent (`transcoded: false`).
- Each transcoded request runs its own ffmpeg until the player disconnects (or takes nothing
  for 45 s); it counts against the limits above.

Admins see running transcodes (camera, size, encoder, viewers, CPU) in Settings > System status
> Connections, from `GET /api/connections` `transcodes`.

### `GET /api/live/:id/jpeg?fps=N` (WebSocket)

Binary messages, one complete JPEG each, sent only when a new frame exists, at most `fps` per
second (default **6**, clamped to 1–15).

### Sharing streams with other apps (RTSP)

Home Assistant, Scrypted, VLC, another NVR or any RTSP client can use AmberSight as the video
source instead of connecting to each camera. This is a separate RTSP server (not part of
`/api`), **off by default**; the owner turns it on in **Settings > Connections > Share streams**.

- Address: `rtsp://USER:PASSWORD@host:8554/<camera>` is the main stream and
  `rtsp://.../<camera>/sub` the sub stream (only for cameras that have one). `<camera>` is the
  camera name in lower case with every character other than a letter or digit replaced by `_`
  (the `slug` in `GET /api/restream`; "Front Yard" is `front_yard`). The port is configurable
  (`[restream] port`, default 8554).
- Video (H.264 or H.265) is passed on exactly as the camera sends it, with no decoding or
  re-encoding, and no extra connection to the camera. A client starts at the latest keyframe
  (the parameter sets are sent in front of it). AAC audio is included when the camera has audio
  turned on; G.711 camera audio is not shared (video only). Cameras read by ffmpeg cannot be shared.
  The shared video is the camera's own picture, without drawn text.
- Transport is RTP interleaved on the RTSP TCP connection. A request for UDP is answered `461
  Unsupported Transport`, which makes common clients (ffmpeg, VLC, Home Assistant) use TCP.
- Sign-in is HTTP **Basic** with an AmberSight account (Digest is not possible: passwords are
  stored hashed). `DESCRIBE`, `SETUP` and `PLAY` get `401` with `WWW-Authenticate: Basic
  realm="AmberSight"` until the credentials are sent, so clients that wait for a challenge work.
  A wrong password counts toward the same lockout as web sign-in. Accounts limited to some
  cameras only see those; a camera that is not shared or not allowed answers `404`, as does
  a wrong path. It is not encrypted: use it on a trusted network or over a VPN. Without
  accounts, the streams need no sign-in.
- Several clients per stream are fine. A client that cannot keep up skips to the next keyframe,
  and one that stops reading is disconnected after 10 s; neither affects the camera, the
  recordings or other clients. `503` means the camera is not streaming yet (battery cameras are
  woken and waited for, up to 6 s).
- Audio and video are tied together with RTCP sender reports.

For Home Assistant's **Generic Camera**, use the main or sub RTSP address as the stream source
(RTSP transport TCP) and `GET /api/snapshot/:id` as the still image, or `GET /api/live/:id`
(MJPEG) as a stream source, with the account in the integration's user name and password
fields (basic authentication; it is sent with every request, as that integration does). No
extra token is needed: Basic works on every `/api/` endpoint (see "HTTP Basic auth"). Note
that the snapshot and MJPEG addresses use the camera `id` from `/api/cameras`.

#### `GET /api/restream` (admin)

```json
{
  "enabled": true, "port": 8554, "listening": true, "error": null, "auth": true,
  "cameras": [
    { "id": 0, "name": "Front Yard", "slug": "front_yard", "share": true, "has_sub": true,
      "blocked": null, "waiting": null,
      "main": { "live": true, "clients": 1, "codec": "H.264", "width": 2560, "height": 1920, "audio": true },
      "sub":  { "live": true, "clients": 0, "codec": "H.264", "width": 640, "height": 480, "audio": true } }
  ]
}
```

`listening` says whether the port is open; `error` explains why not (port in use). `auth` is
`false` when the server has no accounts. `blocked` is a reason a camera can never be shared (or
`null`). `waiting` is the reason
a shared camera is not served now (or `null`). `sub` is `null` for cameras without a sub stream; `live` is whether the stream is
currently being published (it is not while the camera is offline).

#### `PUT /api/restream` (admin)

`{"enabled": true, "port": 8554, "cameras": {"Front Yard": true, "Garage": false}}`.
All fields are optional; cameras left out keep their setting (`share` in the
camera's config). The answer is
the same as `GET`. `400` with `{"error": ...}` for an unknown camera name or a port that is 0 or
already used by the web page or the RTMP input. Turning sharing off, or a camera's share off,
ends its clients' sessions at once.

### Apple Home (HomeKit) (admin)

The cameras with `homekit = true` show in Apple's Home app with live video, a motion sensor and
snapshots. It is off by default (`[homekit] enabled`). It has been tested with an iPhone and a
HomePod mini hub; reports from other setups are welcome in GitHub Discussions. By default each camera is its own HomeKit
accessory (`[homekit] cameras = "standalone"`: own port from `port + 1` on, own pairing, the same
setup code for all); `"bridged"` puts them behind one bridge on `port` (default 51830). Apple
devices talk to them over HomeKit's own protocol, not over this API. These endpoints are for the
Settings page; they are admin-only, and device tokens get `403`. Everyone in the Apple Home they
are added to sees the cameras switched on: HomeKit does not know AmberSight's accounts.

Apple devices can pair (HomeKit pair-setup) only while an admin has opened the **pairing window**
for that accessory with `POST /api/homekit/pairing`: 5 minutes, for one accessory at a time. It
closes when a pairing succeeds, when it is stopped, or after 5 minutes. While it is closed the
accessory announces itself as not pairable (Bonjour `sf=0`, so Home does not list it) and refuses
pair-setup. This applies to pairing again after **Remove pairings**, reset, or removal in the Home
app too. A paired admin Apple device adding others (sharing the home in the Home app) does not
need it.

#### `GET /api/homekit` (admin)

```json
{
  "enabled": true, "port": 51830, "bind": "[::]", "mode": "standalone", "name": null, "bridge_name": "Home NVR",
  "listening": true, "error": null, "sessions": 1, "live_streams": 0, "paired": true,
  "setup_code": "482-91-305",
  "cameras": [ { "name": "Front Yard", "homekit": true }, { "name": "Garage", "homekit": true } ],
  "accessories": [
    { "kind": "camera", "camera": "Front Yard", "name": "Front Yard", "port": 51831, "paired": true,
      "too_many_tries": false, "controllers": [ { "id": "…", "admin": true } ], "streams": 0,
      "pairing_open": false },
    { "kind": "camera", "camera": "Garage", "name": "Garage", "port": 51832, "paired": false,
      "too_many_tries": false, "controllers": [], "streams": 0, "pairing_open": true,
      "setup_uri": "X-HM://…", "qr_svg": "<svg ...>" }
  ],
  "pairing": { "kind": "camera", "camera": "Garage", "name": "Garage", "seconds_left": 271,
               "pairing_from": "192.0.2.40", "pairing_for_seconds": 6, "pairing_from_this_device": false,
               "refused": [] }
}
```

`accessories` lists what is announced now: one per camera (`kind: "camera"`), or the bridge
(`kind: "bridge"`) when bridged. Each has its port, whether it is paired, the paired Apple devices
(`id`, `admin`) and its live views now (`streams`); `setup_uri` (what its QR code holds, with its
own category and setup id) and `qr_svg` are there **only** while the pairing window is open for
it (`pairing_open`). `setup_code` (the one code for all) is there only while the window is open
for an accessory that can still be paired. `pairing` is `null` while the window is closed; while
it is open: the accessory, the seconds left, the address of the Apple device pairing now
(`pairing_from`, `null` while nobody is) and since how long, whether that is the address the
request came from (`pairing_from_this_device`: the admin pairs the device the page is open on;
behind a trusted proxy, the visitor's address), and the addresses stopped in this window
(`refused`). `live_streams` counts live views in all. `name` is the configured bridge name (`null`: the
server's name, shown as `bridge_name`; Home gets names with only letters, digits, spaces and
apostrophes, at most 63 bytes). `bind` is the address HomeKit listens on, apart from the web page's
(`"[::]"`: IPv6 and IPv4). `listening` says whether the ports are open; `error` why not (a port in
use, or mDNS could not start). When the last admin device removes an accessory in the Home app, it
can be paired again with the same setup code (in a pairing window). `too_many_tries`: 100 wrong setup codes were tried,
and pairing it is closed until `POST /api/homekit/reset`.

#### `PUT /api/homekit` (admin)

`{"enabled": true, "name": "Home NVR", "port": 51830, "bind": "[::]", "mode": "standalone", "cameras": {"Front Yard": true}}`.
All fields are optional; cameras left out keep their setting (`homekit` in the camera's config).
`mode` is `"standalone"` or `"bridged"` (changing it means adding the cameras to Home again). An
empty `name` means the server's name. The answer is the same as `GET`. `400` with
`{"error": ...}` for an unknown field, mode or camera name, a name over 63 bytes, a `bind` that is
not an address, or a port that is 0 or used by AmberSight already (web page, RTMP input, RTSP
sharing, 5353; in standalone mode also any of the 64 ports after it). A port another program uses
shows in `error` once the listener tries it.

#### `POST /api/homekit/pairing` (admin)

The pairing window. The answer is the same as `GET`; each change is written to the audit log.

- `{"action": "open", "camera": "Garage"}`: open it for 5 minutes for that camera (standalone),
  or `{"action": "open"}` for the bridge (bridged). Opening it again for the same accessory while
  it is open sets the time left back to 5 minutes from now and keeps the same window: a pair-setup
  in progress goes on and the stopped addresses stay refused. Opening it after it closed (stopped,
  paired or past its 5 minutes) starts a new window: a pair-setup begun before cannot finish, and
  no address is refused. Opening it for another accessory closes it for the first one (one at a
  time), ending the first one's pair-setup in progress. `400` without a camera in
  standalone mode, or with one when bridged; `404` when no camera of that name is announced now;
  `409` when it is already paired (remove its pairings first) or after 100 wrong setup codes
  (reset first).
- `{"action": "stop"}`: close it now, ending a pair-setup in progress.
- `{"action": "restart", "address": "192.0.2.40"}` ("Stop and start again"): end the pair-setup
  from that address (`pairing_from`), refuse that address until the window closes, and set the
  time left back to 5 minutes from now. It is the same window: a pair-setup from another address
  (your own device, taking over) is not ended and can finish. For a device on the network that is
  not yours, pairing in your window. `409` when the window is closed; `400` without a valid
  address.

`409` while HomeKit is off. One pair-setup runs at a time; one that has not sent its proof within
30 s may be taken over by another device. After a wrong setup code everyone waits a little
(longer with each one); after 100, pairing is closed until reset.

#### `POST /api/homekit/unpair` (admin)

`{"camera": "Garage"}`: that standalone camera forgets its paired Apple devices and ends their
connections; it can be added again with the same setup code, in a pairing window. `404` when no camera of that name is
announced on its own now. The answer is the same as `GET`.

#### `POST /api/homekit/reset` (admin)

For a setup code that got out. Every accessory (each camera, and the bridge) forgets every paired
Apple device and ends their connections, and starts over with a new identity and one new setup
code. Apple Home sees new accessories: remove the old ones in the Home app, and set up their rooms,
scenes and automations again. The answer is the same as `GET`.

### Battery / on-demand cameras: `POST /api/cameras/:id/wake`

Any signed-in user who can see the camera may call this. The body is ignored. Response:

```json
{ "woken": true, "sleeping": true, "awake_until": 1762170000 }
```

The camera stays awake until `awake_until` (epoch seconds, at least the camera's idle timeout,
minimum 30 s). Opening `/info`, `/ws`, `/stream` or `/api/live/:id` (MJPEG) also wakes it; `/api/snapshot/:id`
does not (since 0.12.4). Call `wake` periodically while the user keeps watching (every 20 s or so is plenty).
Returns 404 for unknown cameras and for linked-server cameras. One account may wake one camera
once every 10 seconds: sooner is **429** with `Retry-After: 10` (the camera is awake already).

### Playing it on phones (suggestions only)

- **Android:** ExoPlayer/Media3 can play fragmented MP4 from a custom `DataSource` that feeds the
  WebSocket messages in order: the init segment first, then the fragments. The `/stream` URL also
  works directly with a progressive source, given the cookie header. Check `MediaCodecList` for
  HEVC before choosing `main` on H.265 cameras.
- **iOS:** AVPlayer does not play an endless fMP4 HTTP body. Options:
  - feed the fragments to a local HLS (fMP4) playlist served in-process
  - decode with VideoToolbox (`VTDecompressionSession`) from the `avcC`/`hvcC` in the init segment
  - for grids, show the JPEG WebSocket

  FLAC audio in MP4 may need a separate audio path.
- Grids of many cameras: use `/jpeg` or `q=sub` per tile, and `q=main` only for the enlarged
  view.

### Camera controls: `/api/cameras/:id/controls` (spotlight, siren, infrared, status light)

A camera's own spotlight (white light), siren, infrared lights and status light. Reolink cameras,
hubs and recorders so far (their documented web API, which needs HTTP or HTTPS on at the
camera), and Reolink cameras whose web interface is off over Reolink port 9000 (see below);
other brands may follow. What a camera has is asked of the camera and kept for a while:
only what it has is listed. Linked servers' cameras have no controls here.

`GET /api/cameras/:id/controls` (any account that sees the camera, also a device token):

```json
{ "supported": true, "brand": "reolink", "via": "web", "battery": false, "asleep": false,
  "light_unswitched": false,
  "probed_ms": 1795000000000, "error": null,
  "light": { "brightness": {"min": 0, "max": 100}, "modes": [], "smart": true, "keep_on": false,
             "schedule": true, "max_seconds": 3600, "default_seconds": 300 },
  "siren": { "max_seconds": 30, "default_seconds": 5 },
  "ir": { "states": ["Auto", "Off"] }, "status_led": { "states": ["On", "Off"] }, "doorbell_led": null,
  "state": { "light": "off", "brightness": 85, "mode": 1, "mode_label": null,
             "forced_until_ms": null, "siren": "unknown", "siren_until_ms": null,
             "ir": "Auto", "status_led": "On", "doorbell_led": "unknown", "read_error": null },
  "may": { "light": true, "siren": false, "settings": false } }
```

- `supported: false` comes with `why` (not a Reolink camera, controls turned off, no user name...).
- Any part the camera lacks is `null`. `light.brightness` is `null` when it cannot be set.
- `state.light` is `on`, `off` or `unknown`; `unknown` also for `ir` and `status_led` when they
  cannot be read. The siren's state cannot be read: `playing` while a siren started from
  AmberSight is in its time, otherwise `unknown`.
- `state.mode` is the camera's own light mode number as the camera reports it. Cameras do not
  name their modes, so `mode_label` is `null`: show it as "Camera's own setting". `light.modes`
  lists modes that may be picked (empty for the Reolink cameras seen so far).
- `forced_until_ms`: the spotlight is on from AmberSight until then, after which the camera gets
  back exactly the state, mode and brightness it had.
- `may` says what this caller may do (show only those buttons).
- One sign-in (a session or a device token) reads this at most 30 times in 10 seconds (**429**
  after that); others, of the same account too, are not held up by it, up to 120 reads in 10 seconds
  for all of one account's sign-ins together.
- Battery cameras are never woken and never asked for their state on a timer: `asleep: true`
  (and `why` until they have been asked once) while they sleep; actions answer **409**.
- `error`: what went wrong asking the camera ("Controls aren't available for this camera yet (it
  doesn't offer the web interface AmberSight uses)", a refused sign-in...). Controls connect over
  HTTPS; plain HTTP only when the admin picks `scheme = "http"` (the camera's password then
  crosses the network unencrypted).
- `via`: `web` (the camera's web API) or `port9000` (Reolink's own protocol on TCP port 9000).
  Port 9000 is used when the admin picks `scheme = "baichuan"`, when the camera's `connect` is
  `baichuan`, or, with `connect = "auto"`, when nothing answers on HTTPS. It shares the one
  session live video over port 9000 uses (Reolink cameras allow about two, and the Reolink app
  needs one). Over port 9000: the siren, the infrared lights (`Auto`, `Off`) and the status light
  (`On`, `Off`), as the camera says it has them. Not over port 9000 (yet): the spotlight
  (`light` is `null`; `light_unswitched: true` says the camera has one), the doorbell light,
  battery cameras (never woken: `supported: false`) and cameras behind a hub or recorder.
  Over port 9000 the siren is asked for rounds of up to 10 s each (at most 3), so it ends by
  itself even if its stop never arrives.
- A siren whose start got no clear answer (lost or late) may be sounding: the action answers
  **502** with "The siren may be sounding...", `state.siren` stays `playing` until its time is
  up, and it is stopped then like any other. A clear refusal from the camera clears it at once.

`POST /api/cameras/:id/controls` with one action (answers the same JSON as `GET`):

| Body | Who | What |
|---|---|---|
| `{"action": "light_on", "seconds": 300, "brightness": 80}` | admin, operator (`lights`), `"admin"`-scope device token | Spotlight on for `seconds` (default 300, 1 to 3600), then back to what it had. Again while on: the new time from now (and brightness) |
| `{"action": "light_off"}` | same | A light on from AmberSight gets its own setting back now; otherwise off |
| `{"action": "siren", "seconds": 5}` | admin, operator with `siren` (off unless an admin allows it); **never a device token** | Siren for `seconds` (default 5, 1 to 30). The camera stops it by itself; AmberSight also stops it when the time is up |
| `{"action": "siren_stop"}` | anyone allowed `lights` or `siren` | Stop now |
| `{"action": "ir", "state": "Off"}` | admin (password sign-in) | One of `ir.states` |
| `{"action": "status_led", "state": "Off"}` | admin (password sign-in) | One of `status_led.states` |
| `{"action": "doorbell_led", "state": "KeepOff"}` | admin (password sign-in) | A doorbell's light around the button: one of `doorbell_led.states` (as the doorbell lists them, for example `On`, `Off`, `KeepOn`, `KeepOff`; `null` when it has none to set) |
| `{"action": "light_mode", "mode": 1}` | admin (password sign-in) | Only modes the camera names (none so far: **400**) |
| `{"action": "redetect"}` | admin (password sign-in) | Ask the camera again what it has |

The spotlight is switched at most once a second per camera: a `light_on` or `light_off` within
that second answers at once with `"queued": true` and the state as it is, and the latest one asked
for is done when the second is over (a switch flipped on and off, or a slider dragged, ends where it
was left). A waiting one replaced by a later one is in the audit log of whoever asked for it, and in
`state.note` for a minute. Every change is read back from the camera; a camera that answers "done" and changes nothing gets
**502** `{"error": "... the camera answered that it was done, but nothing changed."}`. Other
answers: **403** (not allowed, with why), **404** (no such camera, or one the account may not
see), **409** (the camera has no such part, or a battery camera is asleep), **429** (the siren:
one camera's at most once per 10 seconds, one account's at most 6 in 10 minutes), **502** (the
camera did not answer or refused). The usual Origin rule applies. Every action (and its result)
is in the audit log as `camera control`, naming who: an account, `(mqtt)`, or `(action on person)`
for the actions next to alerts.

**Actions next to alerts** (admins set them per camera in `controls` of `PUT /api/cameras/:id`,
off by default): when the AI itself confirms a person (or `labels`) in a live look, turn the
spotlight on for `light_minutes` (default 2, at most 30; only at night unless `light_night_only`
is `false`; each new sighting pushes the end out), and/or sound the siren for `siren_seconds`
while armed (at most once per `siren_cooldown_minutes`, default 10, and 3 times an hour;
`siren_night_only` to limit it to the night). Night: between sunset and sunrise at the location
set for profiles, else 19:00 to 07:00.

### The siren's sound: `/api/cameras/:id/siren-sound`

Reolink cameras with a siren can play a sound of your own instead of their built-in one. This
endpoint sends one to the camera, switches between the two, and says which is in use. It always
goes over Reolink port 9000 (Baichuan), also for a camera whose other controls use its web
interface: port 9000 must be on in the camera's network settings. Other brands: not yet.

Who: **admins signed in with a password** (a setting kept on the camera, like the infrared
lights). Viewers, operators and device tokens get **403**. Servers that have it list
`siren_sound` in `GET /api/whoami` `features`; hide the feature unless that is there and `GET`
says `supported: true`.

`GET /api/cameras/:id/siren-sound` (asks the camera; read at most every 5 seconds, and limited per
sign-in like the controls' `GET`):

```json
{
  "supported": true,
  "why": null,
  "using": "custom",
  "custom_bytes": 39936,
  "hub": false,
  "max_seconds": 4.992,
  "max_upload_bytes": 10485760,
  "error": null
}
```

- `supported`: `true` when the camera has a siren and takes a sound of its own (it lists
  4-bit ADPCM at 16 kHz). `false` comes with `why` in words (not a Reolink camera, no siren, a
  battery camera asleep or reached without a hub, port 9000 did not answer...). When it is
  `false` the other fields may be missing; `"asleep": true` is added when a battery camera behind
  a hub is asleep (it is never woken for this: open its live view, then ask again).
- `using`: `"custom"`, `"built_in"` or `"unknown"` (the camera did not say).
- `custom_bytes`: the size of the custom sound stored on the camera (0: none). `null` behind a
  Reolink Home Hub, where the camera's answer is not reliable.
- `hub`: the camera is a channel of a hub.
- `max_seconds`: the longest sound the camera gets (longer uploads are cut).
- `max_upload_bytes`: the biggest upload taken (10 MB).
- `error`: set when the camera did not answer this time; the rest is then what was last read.

`POST /api/cameras/:id/siren-sound` sends a sound. The **request body is the sound file itself**
(not multipart, not JSON) with its `Content-Type`: `audio/wav`, `audio/mpeg`, `audio/mp4`
(M4A/AAC), `audio/aac`, `audio/webm` (a browser's recording), `audio/ogg`, `audio/flac`; any
`audio/*` type, `video/webm`, `video/mp4` and `application/octet-stream` are also taken (the
server reads the file itself to tell the format). At most **10 MB** (`max_upload_bytes`), refused
with **413** (JSON, as every error here) before anything reads it. The server decodes it, takes the first audio track's
first 4.99 seconds, mixes it to mono, brings it up to full loudness (the camera plays it as loud as
it is), converts it to what the camera takes, sends it, and switches the siren to it. It answers
the new state, in the same shape as `GET`. A send takes a few seconds (up to about a minute on a
slow link); one camera gets at most one in 10 seconds, one account at most 10 in 10 minutes, and
the server reads at most two uploads at once (a third gets **429**: try again in a moment).

`PUT /api/cameras/:id/siren-sound` with `{"use": "custom"}` or `{"use": "built_in"}` switches the
siren and answers the new state, in the same shape as `GET`. Only that setting is changed: the
camera's other sound settings (its volume, a doorbell's other volumes) are sent back as they were.
At most once in 2 seconds per camera.

While the camera's siren is sounding from AmberSight, or its stop is still due, a `POST` or `PUT`
is refused with **409** ("The siren is sounding: try again when it has stopped."): a send takes
the camera's port 9000 link for up to a minute, and the siren's stop must not wait behind it.

Errors (`{"error": "..."}` in words): **400** (the file could not be read as sound, has no
sound, is silent, or is shorter than a quarter of a second; a `PUT` without `use`), **403**
(not allowed), **404** (no such camera), **409** (the camera cannot: `supported` would be
`false`; or its siren is sounding), **413** (over 10 MB), **415** (not an audio `Content-Type`), **429** (too soon, or other uploads being read),
**502** (the camera did not answer, or refused: the words say which part, for example `part 3 of
20 of the sound`). Behind a Home Hub a battery camera may refuse while its own siren setting is
switched off; the words then say that this might be why (switch it on in the Reolink app). Every
send and switch is in the audit log as `camera control`.

The sound plays when the siren sounds (`POST /api/cameras/:id/controls` `siren`, the actions next
to alerts, or the camera's own alarm).

### Two-way talk: `GET /api/cameras/:id/talk?rate=48000` (WebSocket, admins and operators)

The client sends **binary messages of raw PCM, 16-bit little-endian, mono**, at `rate` Hz
(default 48000; 8000–96000 allowed, otherwise 400). The server resamples to 8 kHz G.711 and plays
it through the camera's ONVIF RTSP audio backchannel. Only one talker per camera is allowed;
others are closed with code **4409**. Camera errors close with **1011** and a reason. Viewers, and
operators without the `talk_clip` right, get 403; device tokens too. Whether a camera supports a backchannel is only discovered when the session opens.

Reolink cameras can also be talked to over their Baichuan session (TCP 9000): when the camera's
video comes that way (`connect = "baichuan"`, or `"auto"` while on Baichuan), or when a Reolink has
no RTSP backchannel. The client side is the same. The server then sends 16 kHz ADPCM, opens the
camera's talk on the first sound (silence opens nothing), and lets it go 2 s after the last sound.
A camera that refuses talk (its own app is talking) does not close the socket: the server tries
again every 5 s. Battery cameras only ever use the RTSP backchannel.

---

## 5. Events and alerts

An **event** is a stretch of motion, sound or a package change on one camera. AI may have
confirmed what was seen. Event times are **epoch seconds** (UTC).

### `GET /api/events`

| Param | Type | Default | Meaning |
|---|---|---|---|
| `camera` | string | all | Camera **name**, case-insensitive exact match |
| `since` | int (s) | 0 | Events that end at or after this time |
| `until` | int (s) | none | Events that start at or before this time |
| `object` | string | none | Events with a label containing this text (case-insensitive substring, e.g. `person`, `car`, `package`) |
| `limit` | int | 100 | Page size, at most 2000 (larger values are reduced to 2000) |
| `offset` | int | 0 | Skip this many (newest first) |
| `all` | bool | false | Also include events that AI looked at and found nothing that counts, on cameras set to hide those |
| `cameras` | string | none | Comma-separated camera **names** (up to 200). Names a restricted viewer may not see are dropped; if none are left the list is empty. |
| `protect` | bool | false | `1` (or `true`): only protected events |
| `objects` | string | none | Comma-separated labels (up to 20): events with **any** of them (substring match like `object`) |
| `review` | string | any | Comma-separated verdicts to include: `false_alarm`, `ok`, `none` (not reviewed yet). `any`, or leaving it out, means no filter. Unknown words are ignored. |
| `ids` | string | none | Comma-separated event ids: only these events (up to 200). Ids that cannot be event ids are skipped; with none left, no events are returned |
| `latest_per_camera` | bool | false | `1`: only the newest event of each camera, newest first, one per camera at most (camera names in any case count as one camera). Only events that **start** at or after `since`; `since` defaults to 24 hours ago and goes back at most 31 days. `limit` and `offset` are ignored; the other filters apply as usual. Same item shape as the ordinary list. Servers that have it list `events_latest` in `features`. |
| `cams` | JSON array | none | Camera **names** as a JSON array, URL-encoded, e.g. `cams=%5B%22Front%2C%20Door%22%2C%22Garage%22%5D` for `["Front, Door","Garage"]`: for names that hold a comma, which `cameras` would split. Names are kept as given (not trimmed) and matched as `cameras` matches them; up to 200, added to `cameras`. Dropped for a restricted viewer as `cameras` are. Not a JSON array of strings: 400; an empty array: no events. Servers that have it list `events_keyset` in `features`. |
| `after`, `after_id` | int (s), string | none | Keyset paging: only events **strictly after** the cursor (`after`, `after_id`) in (start, id) order, sorted **oldest first** (start, then id). See [Keyset paging](#keyset-paging-after-and-before). |
| `before`, `before_id` | int (s), string | none | Only events **strictly before** the cursor (`before`, `before_id`), sorted newest first (start, then id, both descending). |

All filters combine (AND). A restricted viewer who gives no camera gets their allowed cameras.

The list is sorted newest first (by start, then id), unless `after` is given. There is no "changed since" cursor. To poll for new events, ask
with `since=<newest start you have>` every 15–60 s while the app is in the foreground, and drop
duplicates by `id`.

#### Keyset paging: `after` and `before`

`offset` paging gets slower and shifts as events come in; to walk a long stretch event by event,
page from a cursor instead. The cursor is an event's (`start`, `id`): give the last event of the
page you have to get the next page. Ids are ASCII and compare bytewise (as JavaScript's `<` on
strings and SQLite do): `B` sorts before `a`. `after_id` / `before_id` default to `""`, which is
before every id, so `after=T` alone gives events that start at or after `T`, and `before=T` alone
those that start before `T`. A page is a lookup on the start index from the cursor on, however
many events lie before it.

- One of `after` and `before`, not both (400). Not with `latest_per_camera` (400). An id that
  cannot be an event id: 400. An id without its time: 400.
- `limit` is at most **500** here (a larger one gets 500); `offset` is ignored. A page shorter than `min(limit, 500)` is the last.
- Every other filter applies as usual (`camera`, `cameras`, `cams`, `since`, `until`, `object`,
  `objects`, `all`, ...), and a restricted viewer only gets the cameras they may see. Same item
  shape as the ordinary list.
- Servers that have it list `events_keyset` in `features`.

```
GET /api/events?after=1762166400&after_id=front_door-1762166400&limit=500&cams=%5B%22Front%2C%20Door%22%5D
```

```json
{
  "events": [
    {
      "id": "front_door-1762166400",
      "camera_id": 0,
      "camera": "Front Door",
      "start": 1762166400,
      "end": 1762166431,
      "score": 0.42,
      "clip": "/api/clips/front_door-1762166400",
      "thumb": "front_door-1762166400",
      "objects": ["person"],
      "protect": false,
      "review": null,
      "reviewed_at": null
    }
  ]
}
```

| Field | Meaning |
|---|---|
| `id` | Event id: `<camera slug>-<start>`, where the slug is the name lowercased with non-alphanumerics turned to `_`. Package events add a suffix: `-pkg` or `-pkgoff`. Treat it as opaque. |
| `camera` | Camera name (use this, not `camera_id`) |
| `camera_id` | Camera slot id when the event happened; may not match today's ids |
| `start`, `end` | Epoch seconds |
| `score` | Motion score |
| `clip` | Non-null means the event has video, playable at this address (always `/api/clips/{id}`). |
| `thumb` | Non-null means a thumbnail exists at `/api/events/{id}/thumb` |
| `objects` | Labels, e.g. `person`, `car`, `dog`, `package`, `package picked up`; may be empty |
| `protect` | Locked against automatic deletion |
| `review` | `"false_alarm"`, `"ok"`, or `null` (not reviewed). A person's verdict, not the AI's. |
| `reviewed_at` | Epoch seconds when the verdict was set, or `null` |
| `from_card` | `true` when the event was imported later from a battery camera's own card (AmberSight missed it live); absent otherwise |

### Alert zones: loitering and line crossing

A camera can have named **areas** and **lines** (set in the camera's zone editor; `named_zones` in
`GET /api/cameras`). They need AI object checks. While there is motion, the server follows the
objects the AI sees (a light tracker) and judges them by their feet (the bottom center of the box):

- **Area**: an object of the zone's `labels` that stays inside longer than `seconds` is
  loitering: one event per visit.
- **Line**: an object whose feet cross the line, in the zone's `direction`, is one event. The
  line has an arrow; walking from the first point (A) to the last (B), **in** is towards the
  right-hand side on the picture, **out** the other way. The feet must end a small distance past
  the line, so a wobbling box at the line crosses nothing.

Each event is an ordinary event (`GET /api/events`, the clip, the thumbnail, notifications) with
two labels in `objects`: a tag, then what it was. Tags are `loitering: <zone name>` and
`crossed: <zone name> (in)` or `(out)`. A tag is found only by a word that starts like one:
`objects=loitering`, `objects=crossed` or `object=loitering: Gate` find them, but `objects=Gate`
does not (a plain word matches what was seen, never a tag).
`start` is when the object came into the area (loitering) or the crossing; `end` is when it was
reported. A zone with `record: false` sends the notification but saves no event. Zone events are
not held back by the alert interval (they have their own cooldowns) and follow the arm state,
profiles and the camera's alert settings like other alerts.

### `POST /api/events/:id/review` (admin, operator with `events`)

Body `{"verdict": "false_alarm"}`, `{"verdict": "ok"}`, or `{"verdict": null}` to clear it.
Any other verdict is **400**. Success is **200** with
`{"id", "review", "reviewed_at", "found": true, "marked"}`; an unknown event is **404** with
`{"id", "found": false}`. Like other changes it needs an admin account, an operator with the
`events` right (or a device token with the `"admin"` scope of either), and a camera restriction applies (the event id names its camera; a camera
the account may not see is 404). The verdict labels the event for filtering; it does not delete anything.

`"false_alarm"` with a `"label"` ("not a person") also tells the AI it was wrong, e.g.
`{"verdict": "false_alarm", "label": "person"}` (any vehicle label means the vehicles; animals
likewise). The event's boxes of that kind that sat still (their center moved less than 3% of the
picture between the event's checks) are remembered on that camera as a fixed spot for 30 days: the same kind of object there does not
alert again unless it moves (see "Remembered spots" below). A box that moved between checks
(someone walking) is never remembered. With that kind seen in one check only, nothing is: too
little to tell what stood still. Without a `label`, nothing is remembered. `marked` is then
`{"camera": "Driveway", "label": "person", "spots": 1}`; with `spots` 0 it has `why`: `"one_look"`,
`"moved"` or `"none"`. It is `null` with no label or no AI review.
Sending `"false_alarm"` again with another `label` adds that one. `"ok"` or `null` takes the
event's marks back. A label that is not a plain object name is **400**. Each mark is written to
the audit log.

### `DELETE /api/events/:id` (admin, operator with `delete_events`)

Operators need the `delete_events` right, which is off unless an admin turns it on. An operator who has
it and the `events` right can stop keeping an event and then delete it: keeping an event protects it from
cleanup and from a delete by mistake, not from such an operator.

Deletes one event for good: its row, its picture, its saved clip file (kept events and older
recorders have one; other clips are cut from the recordings when played), the frames AI checked,
its AI review, its search fingerprints, and the faces and plate readings seen in it (except faces
someone named and readings of a known plate, as when retention deletes an event). The recordings
stay: the timeline still plays that time. Also left as they are:

- copies already made to the camera's copy folder (event copy);
- copies already sent off-site, until those off-site snapshots are pruned;
- notifications already sent, and digests that named the event;
- MQTT's retained messages: `<prefix>/<camera>/snapshot` keeps the event's picture (and the
  retained `objects`, `faces` and `plates` payloads what it saw) in Home Assistant and other
  subscribers until the camera's next event replaces them.

Admins, and operators with the `delete_events` right for events of their cameras; also with a
device token made with the `"admin"` (control) scope by such an account. Viewers, operators without
the right, display sessions, the demo account and other tokens get **403**, whether the event
exists or not. An event of a camera the caller may not see is **404**, as if it did not exist.
When an operator deletes an event, admins are told who deleted which camera's event and when (the
first at once, more by the same operator gathered into one message every few minutes).
Servers that have it list `event_delete` in `features`.

A deleted event's AI review goes with it, so it no longer counts on the AI review page, in the
noisy-camera suggestions or in the morning summary.

| Answer | When |
|---|---|
| **200** `{"result": "deleted", "id": "porch-1762166380", "files_left": []}` | Deleted |
| **404** `{"error": "no such event"}` | No such event (or a camera the caller may not see) |
| **409** `{"error": "this event is kept (Keep forever): ...", "code": "kept"}` | The event is kept: unkeep it first (`POST /api/events/:id/protect` with `{"protect": false}`), then delete it |
| **409** `{"error": "this event is still being finished: ...", "code": "finishing"}` | The event ended less than a minute ago, or is still being finished (its faces, plates and AI review may still be written; an event caught up from a battery camera's card too): try again in a minute |
| **400** `{"error": "bad event id"}` | Characters other than letters, digits, `_` and `-` |

The row is deleted even when a file cannot be removed (no permission, a folder that cannot be
reached): `files_left` then names those files (names only, no paths), and the server log says
why. File paths come from the data folder and the event id only, never from a path stored with the
event: a clip path an older recorder stored outside the clips folder is not removed and is named in
`files_left` instead. A link in the data folder is removed itself, never what it points to.
A leftover picture or clip file in the data folder has no event any more: the regular folder sweep
(every 6 hours) removes it once it is older than the retention age; leftover AI frames go within
the hour.

Each deletion is written to the audit log (`GET /api/audit`): action `event deleted`, with the
user, the address, and the event id, camera and time range in the detail. It is written as the
row goes, also when the caller hung up before the answer came. Pages and apps that
listed the event keep showing it until they load the list again; a `GET` of it is then **404**.

### `GET /api/events/:id/thumb`

Returns a JPEG. 404 `no thumbnail`, or 400 `bad event id` if the id has characters other than
letters, digits, `_` and `-`.

### `GET /api/clips/:id[?quality=low][&download=1][&burn_text=1]`

The event's video as `video/mp4`: from the event start minus pre-roll to the end plus post-roll.

- Supports `Range` requests (206 with `Content-Range`, 416 when unsatisfiable), `HEAD`, and
  `Accept-Ranges: bytes`. An open-ended range (`bytes=N-`) returns everything to the end
  (before 0.2.0 it stopped at 8 MB, which Android's ExoPlayer took as the end of the file:
  clips over 8 MB failed with "Source error").
- `quality=low` uses the sub stream where it was recorded (data saver).
- `download=1` adds `Content-Disposition: attachment`. A download is the clip as it is: one
  assembled from the recordings (no saved clip file) carries the time as a subtitle track (3GPP
  timed text, `tx3g`), with no conversion; one sent from the event's saved clip file is that file,
  **without** a subtitle track, as it was saved. One assembled from the recordings is a plain MP4;
  FLAC sound is converted to AAC in either (see
  [Downloads: plain MP4, AAC sound](#downloads-plain-mp4-aac-sound)).
- `burn_text=1` (with `download=1`): the camera's text is drawn into the picture too: its
  `overlay_text`, or `{short} {date} {time}` when it has none, with the recording's own date and
  time. This converts the clip (slower).
- `x-clip-start-ms`: when the clip's first picture was recorded (epoch ms), on every answer that
  plays the clip (also a `Range: bytes=0-0` probe; not on a converted
  download). For a saved clip file it is that file's real start (it begins at the keyframe
  before the pre-roll), not the event start less the pre-roll. The web app uses
  it for the time in the text on the picture. A clip assembled from the recordings also sends
  `x-clip-end-ms` and `x-clip-sub`.
- `caps` (with `start`, `info=1`): transcoded when the clip does not fit the player; see
  [Best quality on every device](#best-quality-on-every-device-caps).
- Errors: 404 `clip not found`, 500 `clip failed (details are in the server log)`.

`GET /api/clips` lists the latest 500 events that have video, as
`{"clips": [{"id", "camera", "start", "size"}]}`, newest first.

### `GET /api/timeline/events`

This is a compact form for drawing marks on a timeline. All three parameters below are needed.

| Param | Meaning |
|---|---|
| `since`, `until` | Epoch seconds (both required) |
| `cameras` | Comma-separated camera **names** (at most 200) |
| `bucket` | Optional slot size in seconds (0–604800). Events of one camera and kind in one slot come back as one row with a count. |

```json
{
  "cameras": ["Front Door", "Driveway"],
  "rows": [
    ["front_door-1762166400", 0, 1762166400, 1762166431, ["person"], true, 1]
  ],
  "more": false
}
```

Each row is `[event id, index into cameras, start, end, objects, has thumbnail, count]`.
When a bucket is used, events are grouped by camera and kind in each slot. Package and face events
now get their own rows instead of being folded into a person row.
Without a bucket, at most 20,000 rows come back, and `more: true` means there were more.
Unconfirmed events on cameras set to hide them are always left out here.

### Signal lanes: `/api/signals`

A signal is a named on/off state (a door, an alarm, a camera's input) shown as a lane under the timeline.

- `GET /api/signals?from=&to=` (ms; at most 31 days): `{"signals": [{"name", "on", "spans": [[from, to], ...], "camera"}]}`. `camera` is the name of the camera the signal belongs to, or `null`. The web timeline shows a signal with a camera only under that camera (and in views that include it); signals with `null` show under every camera. Apps can do the same. An account limited to some cameras does not get the lanes of cameras it may not see. Renaming a camera moves its lanes to the new name. Added after 0.11.0; older servers do not send `camera`, so treat a missing value as `null`.
- `POST /api/signals` with `{"name": "Garage door", "state": "on"}` (any signed-in account). Optional `"camera": "Side Yard"` ties the signal to that camera; it must be the name of an existing camera the account may see, else **400** `no such camera`. Leave it out for a signal that is not about one camera. A signal made by a camera (a battery camera's motion, a camera's digital input) has its camera set by the server. An account limited to some cameras may name a camera only for a new signal (not one named `<camera> motion` / `<camera> input` after a camera it may not see) or for one that already belongs to a camera it may see; moving any other existing signal (one of another camera, or one shown for every camera) returns **403**. Without `camera`, such an account may set a signal shown for every camera, or one of a camera it may see; a signal of a camera it may not see (saved with it, or named `<camera> motion` / `<camera> input` after it, even a new one) returns **403** `this signal belongs to another camera; ask an admin`, and nothing changes. At most 200 signals: a new one past that returns **400** `too many signals (limit 200); remove some first`. A bad name returns **400** `give a name of 1 to 60 characters`.
- `DELETE /api/signals/:name` (admin) removes a signal and its history.

### Timeline bookmarks: `/api/bookmarks`

A bookmark marks a moment with a note: on one camera, or on all of this server's cameras
(`camera: null`; never a linked server's). With `keep: true` the recordings from 2 minutes before
to 2 minutes after the moment (on that camera, or on every camera of this server) are held back
from automatic cleanup: age retention and the size caps skip them, as they skip a kept event's
clip. (They may still move to an archive folder.) Recording never stops for them: when a drive is
below its reserve and nothing else is left to delete, kept video goes too, oldest first, and the
admins get a system alert ("Kept bookmark video was deleted to keep recording: drive full", at
most every 6 hours). Unticking `keep`, deleting the bookmark or removing its camera lets them go
again (the note stays). `GET /api/status` `storage.kept_bookmarks` is `{"count", "bytes"}`: kept
bookmarks and the recordings they hold.

An older AmberSight (before 0.11.0) run on the same database ignores the bookmarks table: its
cleanup deletes kept video as usual.

| Who | May |
|---|---|
| Everyone signed in, device tokens (`viewer` scope) | Read the bookmarks of the cameras they may see, and the all-cameras ones (also accounts limited to some cameras: they read those notes) |
| Operators with the `events` right | Add; change or delete their own (once the account is deleted, only admins: a new account of the same name gets none) |
| Admins | Add; change or delete any |

An account limited to some cameras bookmarks one of its cameras at a time (**403** for
`camera: null`), and cannot change all-cameras bookmarks. A bookmark of a camera the caller may not
see is **404**. Device tokens never write (**403**; `can_add` and `can_edit` are `false` for them).
Adding, deleting and every change (note, camera, keep; an admin's change of someone else's
bookmark names whose it was) are in the audit log. A server keeps at most 20,000 bookmarks: past
that `POST` answers **507**. At most 200 of them may be kept (`keep: true`; **507** past that,
for `POST` and for a `PUT` that turns keep on), and keeping an all-cameras bookmark is for admins:
an operator gets **403** and keeps one camera's video instead.

`GET /api/bookmarks?from=&to=&camera=&q=&limit=`

| Param | Meaning |
|---|---|
| `from`, `to` | Epoch ms; moments in that range (both optional) |
| `camera` | A camera's name: its bookmarks **and** the all-cameras ones |
| `q` | Text in the note, any case (at most 200 characters) |
| `limit` | Default 200, at most 1000 |

```json
{
  "bookmarks": [
    {"id": 7, "camera": "Front Door", "camera_slug": "front_door", "at": 1762166400000,
     "note": "Courier left the box by the step", "user": "ann",
     "created": 1762166455000, "updated": 1762166455000, "keep": true, "can_edit": true}
  ],
  "can_add": true,
  "keep_window_ms": 120000
}
```

Newest moment first. `camera` is `null` for an all-cameras bookmark. `can_edit`: this caller may
change or delete it. The note is plain text as typed (up to 500 characters): escape it where you
show it.

`POST /api/bookmarks {"at": 1762166400000, "note": "...", "camera": "Front Door" | null, "keep": false}`
answers **201** with the bookmark. `at` is epoch ms, not in the future (a minute of slack);
leaving `camera` out means all cameras. **400** for an empty or too long note, **404** for a camera
that is not there, **413** for a body over 8 KB.

`PUT /api/bookmarks/:id {"note"?: "...", "keep"?: true, "camera"?: "Front Door" | null}` changes
what is sent and answers the bookmark. `DELETE /api/bookmarks/:id` answers `{"id": 7, "deleted": true}`.

### AI review: `GET /api/events/:id/ai`

```json
{
  "event": { "id": "front_door-1762166400", "camera": "Front Door", "start": 1762166400, "end": 1762166431, "objects": ["person"], "thumb": true },
  "summary": { "kind": "alerted", "best_wanted": { "label": "person", "score": 0.87 }, "best_other": null, "best_parked": null, "checks": 4, "camera_labels": [] },
  "review": { "…": "…" },
  "camera": { "…": "…" },
  "ai": { "enabled": true, "model": true, "server": false }
}
```

`summary.kind` is one of: `alerted`, `quiet_person`, `known_only` (the camera alerts only for strangers and everyone seen was known), `quiet_rule` (a quiet alert rule dropped the alert), `ai_failed`, `alerts_off`, `strict`, `parked`,
`fixed_spot`, `camera_only`, `near_miss`, `other_object`, `nothing`. Other values may exist for cases not traced here. The
frames the AI checked are at `/api/events/:id/ai/:n` (JPEG). `summary` and `review` are `null`
for events without an AI check. The full `review` structure is internal and may change.
A check that failed has `error`, one plain line ("the graphics card gave an error (CUDA)", "the
graphics card stopped responding (OpenVINO)", or the
first line of another error, cut short), and may have `error_detail`, the longer text; both have file
paths cut to the file name and no host name, also for reviews saved before.

An `ai_failed` event whose checks failed on the graphics card is looked at again later (after 1, 5 and 15
minutes at most): its `review` then changes (checks get `late: true`, `confirmed` and `labels` are
filled in, `alert.why` becomes `sent` or `ai_no_wanted`), the event may gain labels, and no alert is sent for it.

`fixed_spot`: what the AI saw stood in a spot where the same kind of object had been seen in
several earlier events, or where the owner marked an event "not a ..."; `summary.best_spot` is
`{"label", "score", "marked"}` (`marked` true for the owner's mark). In `review.checks[]`,
`parked[i]` is true for every detection that did not count because it sat still, and `spot[i]`
is `"remembered"`, `"marked"` or `null` for why.

`camera_only`: the camera itself reported a person, vehicle or animal (`review.camera_unconfirmed`
lists them) and the AI, looking at the same event, did not see that kind of object at all, down to the
review floor (0.25, also boxes a remembered spot held). With AI on for a camera, the
camera's own detection of a person, vehicle or animal confirms an event only when the AI agrees,
or when the AI could not look (no picture, the AI failing, no check that worked after the camera's
report). When the camera's report comes, the AI gets a fresh set of checks, and keeps checking up to
18 while it has not seen that kind. Doorbell presses, sounds, packages and
other labels confirm as before. The event keeps the camera's labels and is listed as before. A
camera's `ai_confirm_camera: true` turns this on; unset (or false) means off, and the camera's own
detection confirms on its own. It is off by default: the AI misses people and animals some cameras
see well themselves (a camera looking straight down, someone lying on a sofa).

#### Remembered spots

With "ignore objects that have not moved" on (`ai.ignore_parked`, or the camera's
`ai_ignore_parked`; on by default), each camera's AI remembers where it keeps seeing the same
kind of object: people; vehicles together; animals together. A spot is remembered after the
same kind has been seen there, at or above the camera's minimum, in 3 separate events within
24 hours (a person- or animal-shaped one must also have been seen there in 2 other events only
under the minimum, never surely). It lasts 24 hours from when it was learned, then has to be
learned again; checks that it holds back neither teach it nor keep it. Weak-only events count an
hour apart at least. A person box taller than 11% of the picture is never held (fixed things taken
for a person were smaller). A vehicle is held only if the spot was last seen occupied when the
event began (within 12 hours): last seen empty, it is an arrival and confirms. A detection on a remembered spot does not confirm the event; everything else is
unchanged: the event is recorded, keeps its labels (so `GET /api/events?objects=person` still
finds it) and is not "unconfirmed" for `ai.hide_unconfirmed`. Something in the spot that moves
between two looks, or is clearly bigger or smaller, counts as usual, as does anything elsewhere.
Spots not seen for 24 hours are forgotten. The owner's marks (above) work even with the setting off.

`GET /api/cameras/:id/spots` (admin) is `{"remembered": 2, "marked": 1, "learning": 7, "on": true}`
(`learning`: spots seen but not remembered yet; `on`: the camera's setting).
`POST /api/cameras/:id/spots/forget` (admin) forgets them all, the marks too: `{"forgot": 10}`.
Device tokens cannot use either.

### License plates: `GET /api/plates`

When license plate reading is on for a camera (Settings, License plates), each event with a
vehicle gets its plates read. The event's `objects` then hold labels such as
`plate ABC123 (Mom's car)` (a plate in the known list) or `unknown plate XYZ789`, so the
event list, search (`/api/events?objects=plate`) and the alert text show them. The readings
themselves, with a small picture each, are here. Viewers see readings of the cameras their
account may see; known-plate changes and deleting a reading are admin only.

`GET /api/plates` (newest first). Query: `event` (one event's readings), `camera` (name),
`q` (part of a plate, any case or spacing, or part of a known plate's name), `known` (`1` only
known plates, `0` only unknown), `since` / `until` (epoch milliseconds), `limit` (default 100,
at most 1000), `offset`.

```json
{
  "plates": [
    { "id": 41, "event": "driveway-1762166400", "camera": "driveway", "camera_name": "Driveway",
      "at_ms": 1762166412000, "text": "ABC123", "confidence": 0.97, "width": 112,
      "known": true, "known_id": 3, "name": "Mom's car", "notes": "blue sedan" }
  ],
  "known_plate": true,
  "unknown_plate": false
}
```

`text` is upper case letters and digits only. `confidence` is 0-1 (the reader's mean sureness
over the characters), `width` the plate's width in pixels in the full-size picture. `name` and
`notes` are `null` for an unknown plate. With `event=`, `known_plate` / `unknown_plate` say
whether a plate in / not in the known list was read in that event (a later rule can alert on
strangers only).

`GET /api/plates/recent` takes the same query and returns one line per plate text, most
recently seen first: `text`, `count`, `first_ms`, `last_ms`, `id` (a reading to take the picture
from), `confidence` (the best), `known`, `known_id`, `name`, `notes`, `cameras` (slugs) and
`camera_names`.

`GET /api/plates/:id/img` is the plate's picture (JPEG, about 240 px wide); 404 for a camera
the account may not see.

`GET /api/plates/known` (admin) is `{"known": [{"id", "text", "name", "notes", "created_ms", "seen",
"last_ms"}]}`. Admins change it: `POST /api/plates/known` with `{"text": "ABC 123", "name":
"Mom's car", "notes": ""}` (text is normalized; 2 to 12 letters and digits; name 1 to 60
characters; notes up to 300; 409 if the plate is already listed) answers `{"id": N}`;
`PUT /api/plates/known/:id` takes any of `text`, `name`, `notes`; `DELETE /api/plates/known/:id`
removes it (its earlier readings stay, as unknown). Naming a plate makes its earlier readings of
exactly that text known.

### Alert search: `GET /api/smart/search`

Find events by what their pictures show, in plain words ("red truck", "person with a dog",
"delivery van at night"). It needs smart search on (an admin turns it on in Settings; the server
then fingerprints every event's pictures in the background, newest first, so older events become
searchable over time). whoami feature `alert_search`.

Who: any signed-in account, and device tokens with the `viewer` scope. Results are only from
cameras the account may see.

Query:

| Param | Required | Meaning |
|---|---|---|
| `q` | yes | The words, 1 to 200 characters |
| `cameras` | no | Exact camera names, comma separated (`cameras=Front Door,Garage`): only those. Names the account may not see, or that do not exist, are left out (no error); if none is left, there are no results. Empty or missing: every camera the account may see. |
| `camera` | no | Cameras whose name contains this (any case). A name the account may not see is **404**, as elsewhere. Prefer `cameras`. |
| `since`, `until` | no | Epoch **seconds**, like `/api/events`: when the matching picture was taken |
| `limit` | no | Most results, 1 to 300 (default 60) |
| `mode`, `min_z` | no | For tuning only: `mode=plain` ranks by likeness alone; `min_z` changes how far a result must stand out (default 1.0) |

```json
{
  "results": [
    { "event_id": "garage-1762480900", "camera": "Garage", "camera_id": 2,
      "start_ms": 1762480900000, "at_ms": 1762480903500, "pic": 4711,
      "box": [0.41, 0.2, 0.18, 0.7], "label": "car", "score": 0.31, "z": 3.2 }
  ],
  "ms": 85
}
```

| Field | Meaning |
|---|---|
| `event_id` | The event (`/api/events`, `/api/clips/:id`, `/api/events/:id/thumb`) |
| `camera`, `camera_id` | Its camera's name, and its id today (as in `/api/cameras`). `camera_id` is `null` when no camera has that name now: the camera was removed, or renamed after the event (the event keeps the old name) |
| `start_ms` | When the event started (epoch ms) |
| `at_ms` | When the matching picture was taken (epoch ms): open the recording there (`/api/playback`) |
| `pic` | The matching picture: `GET /api/smart/pic/:pic` (JPEG; same access rules, 404 for a camera the account may not see) |
| `box`, `label` | Where in the picture, when the match is an object AI found (x, y, width, height as fractions of it; its label), else `null` |
| `score`, `z` | How well it matches, and how far it stands out from all pictures searched. Best first. |

One result per event, its best-matching picture. When 50 pictures or more were searched, results
that do not stand out (`z` under 1.0) are left out, so a search can have fewer results than
`limit`, or none. Matches are approximate (CLIP fingerprints of what things look like): show
them as suggestions.

Errors: **400** `{"error": "describe what to look for (up to 200 letters)"}`; **503**
`{"error": "smart search is off ..."}` when it is off, and `{"error": "smart search failed ..."}`
while its model is still loading or downloading (`GET /api/smart/status`, admin, tells which);
**404** for a `camera=` the account may not see.

### Follow across cameras: `GET /api/smart/follow`

"Where did they go?": from an event, find the same person or vehicle on other cameras around
that moment. It needs smart search on (503 otherwise) and uses the fingerprints smart search
keeps of the people and vehicles AI found (events not searched yet have none: 404). The score
is **approximate**: CLIP fingerprints tell what something looks like (shape, colors, clothes,
paint), not who or which it is. Someone dressed alike can match, and the same person from
another angle, in other light or far away can score low. The score is raised when the two events
show the same recognized face (+0.12, people) or the same plate (+0.25, vehicles; one misread
character allowed). Show it as a guide, hide weak matches by default (the web page starts at
0.80 and has a slider), and let people look.

Query: `event` (required), `pic` (the person or vehicle to follow: a picture id from `source` /
`others`; default the largest in the event), `before` / `after` (seconds around the moment,
default 600 each, at most 21600), `same_camera=1` (also sightings on the same camera),
`min` (weakest score returned, default 0.60), `limit` (default 80, at most 200).

```json
{
  "source": { "event_id": "front-door-1762166400", "camera": "Front Door", "at_ms": 1762166412000,
              "pic": 311, "box": [0.41, 0.2, 0.18, 0.7], "label": "person", "sim": 1.0, "boost": 0.0,
              "score": 1.0, "face": false, "plate": false, "source": true },
  "others": [ /* other people / vehicles in the same event, same fields */ ],
  "path": [ /* the matches in time order, the start included (source: true) */
    { "event_id": "side-yard-1762166500", "camera": "Side Yard", "at_ms": 1762166501000, "pic": 340,
      "box": [0.1, 0.3, 0.2, 0.6], "label": "person", "sim": 0.86, "boost": 0.12, "score": 0.98,
      "face": true, "plate": false, "source": false } ],
  "scanned": 57, "before": 600, "after": 600, "floor": 0.6, "default_threshold": 0.8
}
```

`score` is what results are ranked and cut by (`sim` + `boost`, at most 1); `pic` is fetched
with `GET /api/smart/pic/:pic` (JPEG; `box` is x, y, width, height as fractions of it). To play
the moment, open that camera's recording at `at_ms` (`/api/playback`). To carry on from a
sighting, call again with its `event_id` and `pic`. Viewers get only sightings on cameras their
account may see; an event on a camera they may not see answers 404. 422: no person or vehicle
was found in that event.

### Alert rules in plain words: `/api/alert-rules` (admin)

Rules like "a delivery truck stopped out front". Every new event's pictures are compared with
the rule's words (smart search must be on; rules do nothing otherwise). A match tags the event
`rule: <name>` and, by the action, sends an alert titled "<name> at <camera>" through the usual
channels (push, ntfy, Telegram, email, webhook ...). Rules look at events as they get their
pictures checked (a few seconds after the ordinary alert; events older than 15 minutes are
left alone), respect profiles, paused cameras and each camera's alert window, and alert again for
the same camera only after `cooldown_min`.

`GET /api/alert-rules` answers `{"rules": [...], "smart_enabled", "smart_loaded", "supported",
"default_threshold"}`. A rule:

```json
{ "id": "r18f3a", "name": "Delivery truck out front", "text": "a delivery truck stopped in front of the house",
  "kind": "alert", "cameras": ["Front Door"], "threshold": 0.03, "action": "alert_high",
  "schedule": "08:00-20:00", "enabled": true, "cooldown_min": 5, "hold_secs": 30 }
```

`kind`: `alert` or `quiet`. `action` (alert rules): `alert_high`, `alert`, `notice` (low
priority) or `tag` (only tag the event). `cameras`: names, empty = all. `schedule`: optional
`HH:MM-HH:MM` for when the event happened. `threshold` is the match score at which the rule
fires (-0.2 to 0.6; the score is how much more a picture looks like the words than like words
saying nothing in particular: about 0 for unrelated pictures, 0.03 to 0.10 for good matches).
`POST /api/alert-rules` with no `id` adds a rule (at most 40), with an `id` replaces it; it
answers `{"rule": {...}}` or 400 `{"error"}`. `DELETE /api/alert-rules/:id`.

`POST /api/alert-rules/preview` with `{"text", "cameras": [], "hours": 72}` (hours 1 to 720)
answers `{"scanned", "hours", "median", "items": [{"event_id", "camera", "at_ms", "pic",
"box", "label", "score"}]}`: the 60 recent events that score highest for the words, so a
threshold can be set between the events that should match and the ones that should not.

**Quiet rules** (`kind: "quiet"`, for example "my own car in the driveway") do the opposite: a
matching event is tagged `quiet: <name>` and its alerts are not sent, neither the ordinary one
nor another rule's. Because the pictures are checked after the event, ordinary alerts of the
cameras a quiet rule covers are held for up to `hold_secs` (5 to 90, default 30) until the
event is checked; if it is not checked in time the alert goes out as usual. Cameras no quiet
rule covers are never delayed, and nothing else is affected (recording, the event list, MQTT).
When a quiet rule drops an alert, the event's AI review says so (`alert.why` `quiet_rule`). An
alert rule's own alert is not sent for an event whose ordinary alert was kept quiet because the
person was known (a camera that alerts only for strangers, a person marked "no alerts", or the
object detector's "only known" setting). Renaming a camera renames it in the rules; removing it
takes it out of them (a rule that named only that camera is turned off). Object filters
(`object=`, `objects=`) match what was seen, not the names inside `rule:`, `quiet:`,
`loitering:`, `crossed:` and `plate` labels, unless the search word itself starts that way
(`object=loitering: Gate`).


How a reading counts as known: the same text, or at most `max_diff` characters different (default
1; plates under 5 characters must match exactly), with look-alike characters (O/0, I/1, B/8, S/5,
Z/2, G/6, D/0, Q/0) counting as equal when `confusions` is on. Both are in the `lpr` section of
`GET /api/settings` (admin), with `enabled`, `min_confidence`, `min_plate_px` and `cameras`
(a list of `{"name", "min_confidence", "min_plate_px", "full_frame"}` for the cameras plates are
read on; none = off) and `keep_days` (1 to 3650, default 180: readings older than that are
deleted, known plates' included). `GET /api/plates/status` (admin) says whether the models are ready
and loaded and the download's progress; `POST /api/plates/models` (admin) starts the download
of the plate reader (it also starts when plates are turned on without it). The plate finder is
AmberSight's own model, built into the program, so only the reader is downloaded.

### Getting notified

There are three ways to get alerts out of the server:

- **Push notifications for apps (UnifiedPush)**, below: end-to-end encrypted notifications to an
  Android app, per signed-in account, with no server-side setup beyond allowing the push server.
- **MQTT**, if the owner configured a broker (further down).
- **Server-side alert channels** the admin sets up (email, Telegram, ntfy, Pushover, webhook,
  Home Assistant and others). They carry the event picture unless `alerts.alert_picture` (or the
  camera's own `alert_picture`) is `false`; the webhook's body can be the admin's own
  (`alerts.webhook_body`, see the changelog for 0.13.13).

Browsers use the same push endpoints with their own push services (Web Push); the web app does
that itself and an app does not need to.

### Push notifications for apps (UnifiedPush)

[UnifiedPush](https://unifiedpush.org) delivers standard Web Push messages (RFC 8030, encrypted
with RFC 8291, signed with VAPID, RFC 8292) to Android apps. A **distributor** app on the phone,
usually [ntfy](https://ntfy.sh), keeps one connection to its push server and hands each message
to your app. Your app's connector library makes the encryption keys and decrypts. The push
server only ever sees ciphertext: the message is encrypted on the AmberSight server for the keys
on the phone.

- **Android only.** iOS has no UnifiedPush; an iOS app would need Apple's push service (APNs)
  through a relay run by the app's developer. AmberSight does not provide one. (Safari on
  iPhone can get browser notifications from the web app instead.)
- The server sends camera alerts to every account allowed to see that camera, and system
  problems to admin accounts, exactly as for browsers. A camera whose alert settings leave out
  "push" sends to neither browsers nor apps.
- Each account can have at most 25 devices (browsers and apps together).

#### Which push servers are allowed

The server only posts to push servers an admin allowed, so that a signed-in account cannot make
it send requests to other machines on the network. The admin edits the list under
**Settings > Detection & alerts > Alerts > Browser and phone push > Push servers for phone apps**
(`[push] app_hosts` in `config.toml`; default `["ntfy.sh"]`).

- Entries are exact host names, optionally with a port: `ntfy.sh`, `ntfy.example.com`,
  `ntfy.home.lan:8080`, `192.168.1.20:2586`. No wildcards; a subdomain must be listed itself. An
  entry without a port allows the normal port only (443 for https, 80 for http).
- The server may POST to **any path** on a listed host and port (the path is the app's topic).
  So list a self-hosted ntfy as `host:port` and give ntfy a host name or port of its own, not one
  shared with a router page, a NAS or another web app.
- The browsers' push services (Google, Mozilla, Apple, Microsoft) are always allowed, so a
  distributor built on one of them (for example Sunup, which uses Mozilla's) needs nothing listed.
- **https** is required, except that plain **http** works for a listed server on the home
  network, loopback or Tailscale (10/8, 172.16/12, 192.168/16, 127/8, 100.64/10, fc00::/7,
  ::1). For plain http only those private addresses of the name are used: a home name that also
  has a global IPv6 address works, and the message goes to its home address. A name with no
  private address is refused.
- A home-network address is only ever used for a host the admin listed. The public `ntfy.sh`
  (and the browsers' services) must resolve to public addresses; if one ever points at a private
  address the server refuses (that is what a DNS rebinding attack looks like). Link-local
  addresses (169.254.x.x, fe80::), multicast, reserved and special-purpose ranges (192.0.0.0/24,
  198.18.0.0/15, 192.88.99.0/24, Teredo 2001::/32, local NAT64 64:ff9b:1::/48) are never used;
  IPv6 forms that carry an IPv4 address (`::ffff:a.b.c.d`, `::a.b.c.d`, 6to4 `2002::/16`, NAT64
  `64:ff9b::/96`) are judged by that IPv4 address.
- The name is looked up at every send and the connection goes to the checked addresses only.
  Redirects are not followed.
- The certificate must be trusted publicly (webpki roots). For a self-hosted ntfy use a real
  certificate (Let's Encrypt, or `tailscale cert` for a `*.ts.net` name) or plain http on the
  home network.

**Self-hosted ntfy notes.** Set `base-url` in ntfy's `server.yml` to the address phones (and
AmberSight) reach it at: the push address your app receives is built from it. In the ntfy app,
choose that server for UnifiedPush (Settings, UnifiedPush / default server). If ntfy has
`auth-default-access: deny-all`, allow anonymous writes to UnifiedPush topics:
`ntfy access everyone 'up*' write-only`. That is safe because every message is end-to-end
encrypted for the phone and the topic names are long and random, so a stranger can neither read
the messages nor guess where to send one. Keep the ntfy server on the home network or Tailscale
and do not port-forward it to the internet. Then ask the AmberSight admin to add it as
`host:port` (for example `ntfy.home.lan:8080`, or the Tailscale name `ntfy.tail1234.ts.net`),
on a host name or port used only by ntfy. On Tailscale the AmberSight server must be on the
tailnet too.

#### Step by step (Flutter or native Android)

Use the [`unifiedpush`](https://pub.dev/packages/unifiedpush) Flutter package, or the
`org.unifiedpush.android:connector` library for Kotlin/Java. Names below follow those libraries
loosely; check their documentation for the version you use.

1. **Get the server's VAPID key** (any signed-in account):

   ```http
   GET /api/push/key
   ```

   ```json
   {"key": "BPx3...base64url, 65 bytes uncompressed P-256..."}
   ```

   It stays the same for the life of the server's database. If it changes (a restored or new
   server), register again.

2. **Register with the distributor**, passing that key as the VAPID key
   (`UnifiedPush.register(..., vapid: key)`). If the phone has no distributor, tell the user to
   install ntfy (or another distributor) and pick it.

3. **On a new endpoint** (`onNewEndpoint`): send it to AmberSight with the keys the library made:

   ```http
   POST /api/push/subscribe
   Content-Type: application/json

   {
     "subscription": {
       "endpoint": "https://ntfy.sh/upAbC123xyz?up=1",
       "keys": {"p256dh": "BNc...(65 bytes, base64url)", "auth": "q2...(16 bytes, base64url)"}
     },
     "kind": "app",
     "device": "Pixel 8"
   }
   ```

   ```json
   {"ok": true, "key": "3f9a0c1d2e4b5a69", "device": "Pixel 8", "kind": "app"}
   ```

   - `kind`: `"app"` for apps (default `"browser"`).
   - `device`: the name shown in the device list, up to 64 characters, no control or invisible
     characters (zero-width spaces and joiners, direction marks, soft hyphen, byte order mark).
     Without it the device is called "Phone app".
   - Sending the same endpoint again from the same account updates it (keys and name). An
     endpoint already registered to another account answers **409** `this push address belongs
     to another account`, unless the caller is an admin (an admin's request moves it to the
     admin's account). After signing in as another account, unsubscribe first (while still
     signed in as the old one) or register a new endpoint with the distributor. Send it on every
     new endpoint and once in a while (for example on app start) in case the server forgot it.
   - `key` is a short fingerprint of the endpoint; `GET /api/push/devices` lists the same value,
     so the app can find itself in the list.

4. **On unregistered** (`onUnregistered`), when the user turns notifications off in the app, or
   at sign-out:

   ```http
   POST /api/push/unsubscribe
   Content-Type: application/json

   {"endpoint": "https://ntfy.sh/upAbC123xyz?up=1"}
   ```

   Answers `{"removed": true}` (or `false` if it was not there). `{"id": 12}` works too, with an
   id from the device list. An account can only remove its own devices. If the push server says
   an endpoint is gone, the server removes it on its own: on 404 or 410 from the browsers'
   services and `ntfy.sh`, but only on **410** from a push server the admin listed (a
   self-hosted one). A 404 from such a server is logged and the device kept, so a misconfigured
   proxy or a changed ntfy `base-url` does not wipe every device.

5. **On a message** (`onMessage`): the library has already decrypted it (with the
   `org.unifiedpush.android:connector` library, check that the message is marked decrypted).
   Parse the JSON below and show a notification: `title` and `body` as text; group or replace by
   `tag`; a high-importance channel when `urgent` is true or `type` is `event` or `problem`.

6. **The picture**: if `thumb` is set, fetch it with the session (cookie or Basic auth), for
   example `GET https://nvr.example:8090/api/events/<id>/thumb`. Use the path as given; do not
   build it from `event_id`. The picture is never in the push message itself.

7. **On tap**: for `type` `event`, open the event: `GET /api/events?ids=<event_id>` gives the
   event, then play `/api/clips/<event_id>`. For other types, open the camera (`camera`) or the
   server status. `url` is the path the web app would open (`/?alert=...&cam=...&at=...`, or
   `/#settings/system/status`); an app can ignore it.

8. **Test**: `POST /api/push/test` (body `{}`) sends a test notification (`type` `test`) to all
   of the account's devices, browsers and apps (and apps connected over `/api/alerts/ws`), and answers
   `{"devices": 2, "sockets": 1, "sent": 3, "failed": 0, "removed": 0}` (`sockets`: those apps). The web app's **Send a test** button
   does the same. At most one test every 10 seconds per account: sooner gets **429** with
   `Retry-After` (seconds) and `a test notification was just sent; try again in N seconds`.

`GET /api/push/devices` lists the account's devices:

```json
{"devices": [
  {"id": 12, "device": "Pixel 8", "kind": "app", "key": "3f9a0c1d2e4b5a69",
   "added_ms": 1762400000000, "last_ok_ms": 1762430000000,
   "server": "ntfy.sh", "allowed": true},
  {"id": 9, "device": "Chrome on Windows", "kind": "browser", "key": "77b1...",
   "added_ms": 1762300000000, "last_ok_ms": null, "server": null, "allowed": true}
]}
```

`allowed: false` means the admin has since removed the app's push server from the list: nothing
is sent to it until the server is allowed again or the app registers through another one.

#### The message

What an app receives (UTF-8 JSON, at most 3,000 bytes before encryption):

```json
{
  "v": 1,
  "type": "event",
  "title": "Person at Front Door",
  "body": "Thu 9:01:12 PM · person, dog",
  "camera": "Front Door",
  "camera_id": 3,
  "actions": [{"action": "snooze", "minutes": 60, "title": "Snooze 1 h"},
              {"action": "ok", "title": "Mark OK"},
              {"action": "pause", "minutes": 60, "title": "Pause 1 h"}],
  "event_id": "front_door-1762480872",
  "labels": ["person", "dog"],
  "at_ms": 1762480872000,
  "sent_ms": 1762480874120,
  "thumb": "/api/events/front_door-1762480872/thumb",
  "url": "/?alert=3&cam=Front%20Door&at=1762480872000",
  "tag": "cam-front-door",
  "urgent": false
}
```

A system problem:

```json
{"v": 1, "type": "problem", "title": "Disk nearly full", "body": "Recordings: 97% used",
 "camera": null, "camera_id": null, "actions": [], "event_id": null, "labels": [], "at_ms": 1762480900000, "sent_ms": 1762480900000,
 "thumb": null, "url": "/#settings/system/status", "tag": "system", "urgent": true}
```

| Field | Meaning |
|---|---|
| `v` | Format version, `1`. A later format gets a new number; ignore fields you do not know. |
| `type` | `event` (a camera alert), `camera` (a note about one camera, e.g. it stopped sending or is back), `problem` (a system problem; also the system test from Settings), `notice` (other news: a problem cleared, new cameras found), `test` (the test button). Treat unknown types like `notice`. |
| `title`, `body` | Ready to show. Local server time is in `body`. |
| `camera` | Camera name (`event`, `camera`), else `null`. |
| `camera_id` | Camera id (`event` only), else `null`. Use it with `actions`. |
| `actions` | Buttons to show on an `event` notification: only what this device's account may do (`[]` for other types). Use your token or session for the call, then confirm in the app. Ignore actions you do not know. See the table below. |
| `event_id` | The event (`event` only), as in `/api/events`. |
| `labels` | What was seen, e.g. `["person"]` (`event`; may be empty). |
| `at_ms` | When it happened (epoch ms); for other types when it was sent. |
| `sent_ms` | When the server sent it (epoch ms). Compare with `at_ms` to spot a late delivery. |
| `thumb` | Path of the event picture on this server, or `null`. |
| `url` | Path the web app opens on tap. |
| `tag` | A newer notification with the same tag may replace the older one. |
| `urgent` | The camera's alert priority is high or urgent, or a system problem. |

The actions, in this order:

| `action` | Offered to | When tapped |
|---|---|---|
| `snooze` (`"minutes": 60`, "Snooze 1 h") | Everyone | `POST /api/me/snooze {"camera": <camera>, "minutes": 60}`. Only this account's notifications of that camera stop; e.g. "No notifications from Front Door on your devices for 1 hour." |
| `ok` ("Mark OK") | Admins, operators with `events`, everyone on a server without accounts | `POST /api/events/<event_id>/review {"verdict": "ok"}` |
| `pause` (`"minutes": 60`, "Pause 1 h") | Admins, operators with `arm`, everyone on a server without accounts | `POST /api/cameras/<camera_id>/pause {"minutes": 60}`. Every account's notifications of that camera stop, e.g. "Notifications from Front Door paused for 1 hour. It still records and detects." |

They come most useful first: snooze, ok, pause. Browsers get the same `actions` (and
`event_id`) in their payload; the web app shows as many as the browser allows, in that order
(often two: snooze and Mark OK).

Long messages are cut to fit: `body` first, then `labels` and `thumb` (`actions` stay). As a last resort every
field is still there, but `title` is shortened, `body` is empty, `labels` is `[]`, `camera`,
`event_id` and `thumb` are `null`, and `url` and `tag` are the fixed values `"/"` and
`"ambersight"` (`v`, `type`, `at_ms`, `sent_ms` and `urgent` are kept). Text fields can end in
`…`.

Delivery: a time to live of 24 hours (a phone that is off longer misses the message), and
`Urgency: high` for `event`, `camera`, `problem` and `test` (others `normal`). No `Topic` header
is sent, so queued messages are not collapsed.

#### Errors from `POST /api/push/subscribe`

All are plain-text messages you can show; they are **400** unless the table says otherwise:

| Message (examples) | Why |
|---|---|
| `this push server (push.example.org) is not allowed on this AmberSight; an admin can add it under Settings, Notifications, Browser and phone push` | The endpoint's host (and port) is not in the list |
| `this push server (ntfy.sh) needs an https:// address` | http to a public server |
| `plain http:// is only allowed for a push server on the home network or Tailscale, and ntfy.example.com is on the internet; use its https:// address` | http to a host that resolves to a public address |
| `ntfy.sh is a public push server but points to a home-network address; refused (...)` | Looks like DNS tampering |
| `could not look up ntfy.home.lan` | The server cannot resolve the host |
| `the app's keys are not valid (...)` | `p256dh` must be a 65-byte P-256 key and `auth` 16 bytes, base64url |
| `the device name is too long (at most 64 characters)`, `the device name must not hold control or invisible characters` | Bad `device` |
| `kind must be "browser" or "app"` | Bad `kind` |
| `too many devices; remove one first` | 25 devices on this account already |
| `expected {"subscription": ...}` | Body is not the JSON above (bodies over 8 KB get 413) |
| **409** `this push address belongs to another account` | The endpoint is registered to another account (an admin may take it over) |

`POST /api/push/test` answers **429** `a test notification was just sent; try again in N seconds`
(with `Retry-After`) when the account sent one less than 10 seconds ago.

A viewer account may use all of `/api/push/*` for its own devices. On a server without accounts
anyone on the network can.

#### Snooze a camera for yourself: `/api/me/snooze`

```http
POST /api/me/snooze
Content-Type: application/json

{"camera": "Front Door", "minutes": 60}
```

`minutes` is 1–1440 (a day at most); `0` clears the snooze. **200** `{"camera": "Front Door",
"until_ms": 1762484472000}` (`until_ms` is `null` after clearing). The camera is named as in
`GET /api/cameras` (case and spacing do not matter); one the account cannot see, or that does not
exist, is **404**; minutes over 1440 are **400**. Snoozing again replaces the end time.

`GET /api/me/snooze` → `{"snoozed": [{"camera": "Front Door", "until_ms": 1762484472000}]}`: the
snoozes still running, soonest end first.

While a camera is snoozed, **this account's** devices get no push notification about it: browser
push and app (UnifiedPush) alike. Every other account still gets them, and the camera records and
detects as before. The server-wide channels (ntfy, Pushover, email, Telegram, webhooks, MQTT and
the rest) are not per account and are not affected: to stop those, pause the camera (`POST
/api/cameras/:id/pause`). Snoozes are kept in the database, so a restart keeps them; deleting or
disabling the account removes them. Every role may snooze the cameras it can see, and device
tokens may too (the viewer scope is enough). On a server without accounts a snooze applies to
every device.

### Notifications over a WebSocket (no push service)

Feature `alerts_ws`. An app that can keep a connection open (on Android, a foreground service)
can get the account's notifications straight from the server, with no distributor app and no
push server: open a WebSocket to `GET /api/alerts/ws` and keep it open. Each message is the
same JSON an app gets through UnifiedPush ([The message](#the-message)), with an `id` added.

- **Who gets what** is exactly as for push devices, worked out by the same code at every
  message: camera alerts go to accounts that may see the camera, system messages to admins;
  a snoozed camera, a paused camera, alerts off, the alert schedule, notify-only objects,
  ignore areas, throttling and a camera whose alert settings leave out "push" all apply. The
  buttons in `actions` are those the account may use. `POST /api/push/test` reaches it too.
- **Sign in** as for the other calls: the session cookie (`as_session`) or a password in HTTP
  Basic. Device tokens are refused (**403**), and so are the demo account and displays.
  Without a valid sign-in the upgrade answers **401**: sign in again and reconnect.
- **When the session ends** (signed out, expired, or ended in Settings) the server closes the
  socket with close code **4401** (`session ended; sign in again`). When the account is
  disabled, deleted or changed, the connection is dropped. Either way, reconnect, and if that
  answers 401, sign in again.
- A socket is not a device: it does not count against the 25 devices of an account and is
  not listed in `GET /api/push/devices`. At most 25 sockets per account (**429** beyond that;
  when many are opened at once, the extra ones may instead be accepted and closed at once with
  code **4429**). On a server without accounts the 25 are for the whole server.
  AmberSight's own web page holds one too, in each open tab where Alert sounds or Pop up
  cameras on alerts is turned on, so many such tabs on one account leave fewer for its apps.
- **Keepalive:** the server sends a WebSocket ping every 30 seconds (clients answer pongs
  themselves). A connection the server hears nothing from (no pong, no message) for 75
  seconds is closed within about 10 seconds after that. The app may also send `{"type":"ping"}`; the server answers
  `{"type":"pong"}`. If you hear nothing for about 70 seconds, reconnect.
- An app that cannot keep up (64 messages waiting, or a frame not taken within 10 seconds) is
  disconnected; reconnect with `since`.

**Messages.** The first message after connecting is always:

```json
{"type": "hello", "v": 1, "last_id": 1763842211123, "replayed": 2, "complete": true, "ping_s": 30}
```

then the `replayed` messages sent again (see below), then each new message as it happens:

```json
{"id": 1763842211124, "v": 1, "type": "event", "title": "Porch: person", "body": "...",
 "camera": "Porch", "camera_id": 0, "event_id": "...", "labels": ["person"],
 "at_ms": 1763842210000, "sent_ms": 1763842211124, "thumb": "/api/events/.../thumb",
 "url": "/?alert=0&cam=Porch&at=1763842210000", "tag": "cam-porch", "urgent": true,
 "actions": [{"action": "snooze", "title": "Snooze 1 h", "minutes": 60}]}
```

`type` is `event`, `camera`, `problem`, `notice` or `test` as in UnifiedPush messages, plus
`hello` and `pong` on the socket only. Ignore types you do not know.

**Ids and missed messages.** `id` is a number that only grows, also across server restarts
(it is about the time in milliseconds). Keep the last `id` you handled and reconnect with
`GET /api/alerts/ws?since=<id>`: the server first sends again every message after it that
this account gets, from the last 10 minutes (at most 500 messages, across all accounts), with
their original `id`, `at_ms` and `sent_ms` (the time it was first sent). Ids arrive in
order on a connection, so the last one you handled is also the highest. Who gets a message
again is decided at the reconnect, with the account's access then. The test button's message
(`type` `test`) is not sent again. Drop any id you have
already shown (if the phone also has UnifiedPush registered, the same alert can come both ways:
the UnifiedPush copy has no `id`, so match on `event_id` and `tag`). `complete` is **false**
when messages after `since` may be gone: older than 10 minutes, sent while no app had been
connected for 10 minutes, or before the server restarted. Then fetch what you missed from
`GET /api/events` (newest first) since the last alert you showed. Without `since`, nothing is
sent again and `complete` is true.

### Unusual events

When a camera has unusual-activity flagging on and its history is long enough, an event that is
out of pattern for that hour of the week carries the extra label `unusual` in `objects` (alongside
the real labels such as `person`). Filter for it with `GET /api/events?object=unusual`. The
notification text for such an event reads "Unusual: person at Back Gate at 3:12 AM" (push
`title`; the `labels` field includes `unusual`). Apps that show the labels should show it as a
warning, not as an object. When a stranger alert is also unusual, the text is the stranger
headline and the priority is still raised (high in mode `alert`, low otherwise). Mode `alert`
alerts for an unusual event even on a camera that alerts only for strangers, and even for a
known person.

### Camera tampering

A camera with tamper detection on sends a normal-looking camera notification when it is covered,
blurred or moved ("Camera tampering: Garage looks covered or blacked out", with the current
picture), and "Camera view restored: Garage" later. Over push it arrives as a `camera` message
(no `event_id`; `image` is `/api/cameras/:id/tamper/incidents/:n/cur`). Tamper alerts are not
rows in `/api/events`; they are kept per camera (the last 30) and listed by the admin endpoint
below.

### `GET /api/cameras/:id/tamper` (admin)

```json
{
  "enabled": true,
  "state": "ok",
  "refs": { "day": { "set_at": 1762160000 }, "night": null },
  "score": { "covered": 0.03, "blurred": 0.2, "moved": 0.0 },
  "active": null,
  "bad_for": null,
  "light": "day",
  "incidents": [ { "id": 7, "at": 1762100000, "kind": "covered", "light": "night", "cleared_at": 1762100400 } ]
}
```

`state` is `off`, `learning` (no reference for the current light yet, nothing is judged), `ok`,
or the condition that is on: `covered`, `blurred`, `moved` (then `active` is
`{"since": ..., "kind": ...}`). `score` values at 1.0 or more mean the condition is met at the
camera's sensitivity (it must also last the camera's `tamper.seconds`). `bad_for` is how many
seconds the current wrong view has lasted.

`POST /api/cameras/:id/tamper/reference` (admin, no body) stores the camera's picture of this
moment as the reference for the light it shows and clears any active alert:
`{"ok": true, "light": "day"}`; 400 with `error` when there is no picture or it shows too
little. `GET /api/cameras/:id/tamper/ref/day` and `/night` return the reference JPEG (404 when
none). `GET /api/cameras/:id/tamper/incidents/:n/ref` and `/cur` return the reference and the
picture an alert was raised with. These pictures follow the camera access rules like snapshots.

Camera settings (`GET /api/cameras`, `PUT /api/cameras/:id`, admin): `tamper`:
`{"enabled": false, "sensitivity": 3, "seconds": 60}` (sensitivity 1 to 5, seconds 10 to 3600) or
`null`; `unusual`: `{"enabled": false, "sensitivity": 3, "labels": ["person"], "mode": "notice",
"min_days": 14}` or `null`. `labels` are AI labels or `motion` (an event with no label); `mode` is
`tag` (only the label), `notice` (low priority) or `alert` (high priority).

### `GET /api/cameras/:id/unusual` (admin)

```json
{
  "enabled": true,
  "state": "learning",
  "days": 6,
  "days_needed": 14,
  "active_hours": 41,
  "typical": { "person": [0.0, 0.0, "... 168 numbers, Monday 00:00 first ..."] },
  "seen": ["motion", "person", "car"]
}
```

`state` is `off`, `learning` or `ready`. `typical[label]` is, for each hour of the week (index 0 =
Monday 00:00, 167 = Sunday 23:00), the share (0 to 1) of days on which the label usually happens
in that hour (smoothed over the neighboring hours). `POST /api/cameras/:id/unusual/refresh`
reads the events not yet in the history now (this is also done hourly) and returns the same JSON.

### Stranger alerts

A camera can alert only for unknown people and vehicles. Camera setting `strangers` (`GET
/api/cameras`, `PUT /api/cameras/:id`, admin), or `null` for off:

```json
{ "enabled": true, "unidentified_is_unknown": true, "schedule": "22:00-06:00",
  "outside": "normal", "first_seen": false, "first_seen_days": 30 }
```

With `enabled`, an event with a person or vehicle sends an alert only when a face nobody named
was found, an unknown plate was read, or (`unidentified_is_unknown`) a person had no face seen /
a vehicle had no plate read. Events of known faces and known plates are still recorded and
labeled; they just send no alert. `schedule` ("HH:MM-HH:MM", may cross midnight; empty or
absent = all day) limits the filter to those hours; `outside` is what happens outside them:
`normal` (alerts as usual) or `quiet` (no alerts for people and vehicles). `first_seen` alerts
only the first time an unknown face or plate appears within `first_seen_days` (1 to 60) and
implies the unknown-only filter. The alert's title reads "Unknown person at Front Door" or
"Unknown car ABC123 in Driveway" (push `title`; the event's `objects` keep their usual labels).
The AI review (`GET /api/events/:id/ai`) says `known_only` when this filter kept an event quiet.

### Morning summary

One notification a day with what happened since the last summary, worked out from the server's
own events (no cloud). Settings section `digest` (`GET`/`POST /api/settings`, admin; sent only
when it differs from the defaults):

```json
{ "enabled": false, "time": "07:00", "period": "overnight", "night_start": "22:00",
  "channels": null, "cameras": [], "skip_if_empty": true }
```

`period` is `overnight` (from `night_start` to `time`), `24h`, or `since_last` (at most 48 hours).
`channels` is a list of service ids (`push`, `ntfy`, `telegram`, `email`, `pushover`,
`webhook`) or `null` for every service that is set up; `cameras` empty = all. It is sent within
3 hours after `time` (local time of the server, also past midnight), once a day. Events reviewed
as false alarms and unconfirmed events of cameras that hide them are left out. A scheduled summary
that cannot be saved is not sent.

`GET /api/digest/preview` (admin) builds the summary for now without sending it.
`POST /api/digest/send` (admin) builds and sends one now through the chosen services (also while
`enabled` is false) and answers like the preview plus `sent`: `[{"service": "ntfy", "ok": true}]`.
`GET /api/digests` lists the summaries kept (`id`, `created_ms`, `from_ms`, `to_ms`, `auto`,
`range`); `GET /api/digests/:id` (or `latest`) returns one, for the cameras the account may see
(404 when there is none; with `quiet=1`, 204 instead):

```json
{ "id": 7, "title": "Morning summary: 2 unknown people, 1 package delivered",
  "period_name": "Overnight", "range": "Sat Nov 7, 10:00 PM to 7:00 AM",
  "digest": { "from_ms": 0, "to_ms": 0, "period": "overnight", "overview": "...",
    "cameras": [ { "camera": "Front Door", "events": 4, "line": "People: Anna, 2 unknown; ...",
      "people_known": [{"name": "Anna", "count": 1}], "people_unknown": 2, "people_unidentified": 0,
      "vehicles_known": [], "plates_unknown": [], "vehicles_other": 0, "packages_delivered": 1,
      "packages_picked_up": 0, "loitering": 0, "crossings": 0, "unusual": 0, "tamper": 0,
      "offline_count": 0, "offline_minutes": 0,
      "highlights": [ { "kind": "person", "text": "Unknown person at 3:12 AM", "at_ms": 0,
        "event_id": "front-door-1700000000", "thumb": "front-door-1700000000",
        "url": "/?alert=1&cam=Front%20Door&at=1700000000000" } ] } ] } }
```

Counts are events. A highlight's `url` is a path on this server that opens the event (the same
form as in push messages); `thumb` is an event id for `GET /api/events/:id/thumb`. The push
message is short (title = the summary's one-line overview, body = one line per camera, cut to fit)
and its `url` is `/#digest?id=7`, the web app's page for the full summary; its `type` is
`notice`. Email gets an HTML version with the highlight pictures inline.

### MQTT

**MQTT** (if the owner configured a broker). The topic prefix defaults to `ambersight`.
`<cam>` is the camera slug (lowercase, non-alphanumerics → `_`).

| Topic | Payload | Retained |
|---|---|---|
| `<prefix>/status` | `online` | yes |
| `<prefix>/<cam>/event` | Event JSON (same fields as `/api/events`) | no |
| `<prefix>/<cam>/objects` | Comma-separated labels of the last event | yes |
| `<prefix>/<cam>/snapshot` | JPEG thumbnail of the last event | yes |
| `<prefix>/<cam>/snapshot/info` | What that thumbnail shows, as JSON: `taken` (the event's start, local time with its offset), `event_end`, `objects`, `camera`, `event_id`. Home Assistant shows `taken` as the camera's **Snapshot taken** timestamp sensor, with the rest as its attributes (the Snapshot image entity's own time is when Home Assistant received the picture, again after every restart or reconnect) | yes |
| `<prefix>/<cam>/motion`, `/online` | `ON` / `OFF` | yes |
| `<prefix>/<cam>/enabled` | `ON` / `OFF` (`OFF`: the camera is switched off, see `enabled/set`) | yes |
| `<prefix>/<cam>/person`, `/vehicle`, `/animal` | `ON` / `OFF` (what the camera itself reports) | yes |
| `<prefix>/<cam>/asleep` | `ON` / `OFF` (on-demand cameras) | yes |
| `<prefix>/<cam>/package` | `ON` / `OFF` (package present; package-detection cameras) | yes |
| `<prefix>/<cam>/tamper` | `ON` / `OFF` (covered, blurred or moved; cameras with tamper detection; Home Assistant `tamper` binary sensor) | yes |
| `<prefix>/<cam>/faces`, `/face`, `<prefix>/faces`, `<prefix>/faces/event` | Face recognition results (JSON) | mixed |
| `<prefix>/<cam>/zone/<zone>/state` | `ON` while someone is loitering in the area (one per alert area) | yes |
| `<prefix>/<cam>/zone/<zone>`, `<prefix>/<cam>/zone` | A zone event as JSON: `{"event_type": "loitering" \| "in" \| "out", "camera", "zone", "label", "event_id", "at"}` (the second topic carries every zone of the camera) | no |
| `<prefix>/<cam>/plates`, `/plate`, `<prefix>/plates`, `<prefix>/plates/event` | License plate readings (JSON: `state` = first plate with the known name if any, `plates` [{text, confidence, name, known}], `known`, `unknown`, `camera`, `event_id`, `time`; the `/plate` event types are `known` / `unknown`) | mixed |
| `<prefix>/<cam>/light/state`, `/light/brightness` | The spotlight: `ON` / `OFF` / `None` (unknown), its brightness (cameras with a spotlight) | yes |
| `<prefix>/<cam>/siren/state` | `ON` while a siren started from AmberSight is in its time, else `OFF` (only when sirens are offered over MQTT) | yes |
| `<prefix>/shield/state` | `ON` / `OFF` (armed) | yes |
| `<prefix>/profile/state`, `<prefix>/profile/active` | Manual profile (or `Auto`) / active profile | yes |
| `<prefix>/problems`, `<prefix>/problems/list` | `ON`/`OFF`, `{"problems": [...]}` | yes |

MQTT commands the server accepts:

| Topic | Payload |
|---|---|
| `<prefix>/shield/set` | `ON`/`OFF`/`ARM`/`DISARM`/`1`/`0` |
| `<prefix>/<cam>/trigger` | Seconds to record (default 20, 1–3600) |
| `<prefix>/<cam>/wake` | Wake an on-demand camera |
| `<prefix>/profile/set` | Profile name, or `Auto` |
| `<prefix>/signal/<name>/set` | `ON`/`OFF` |
| `<prefix>/<cam>/light/set` | `ON` (the spotlight on for 5 minutes, then back to the camera's own setting) / `OFF` |
| `<prefix>/<cam>/light/brightness/set` | A brightness in the camera's range (the light on at it for 5 minutes); `0` = off |
| `<prefix>/<cam>/enabled/set` | `ON` / `OFF`. `OFF` switches the camera off: no recording, motion or AI detection and no alerts (a battery camera is not woken for its motion), while the camera stays connected for live view (a recording camera's stream restarts once when it is switched off or on (a short gap in live view)). `ON` switches it on again; the shield, schedule and profile apply as before. Kept across restarts; in the audit log as `(mqtt)`. Only when the admin turned on `alerts.mqtt_camera_switch` (off by default: anyone who can publish to the broker could stop a camera recording); otherwise ignored. The state `<prefix>/<cam>/enabled` is published either way |
| `<prefix>/<cam>/siren/set` | `ON`, `OFF`, or `{"state": "ON", "duration": 10}`. Only when the admin turned on `alerts.mqtt_siren` (off by default: anyone who can publish to the broker could sound it); otherwise ignored |

Notes:

- The `event` topic is published for each event the server would alert on. That roughly means
  AI confirmed it (or AI is off) and the active profile allows alerts. It is published even
  while the camera's notifications are paused or throttled. Events that are kept but not
  alerted on are not published.
- Home Assistant discovery messages go under `homeassistant/...` when enabled. Cameras with a
  spotlight get a `light` entity "Spotlight"; with `alerts.mqtt_siren` on, cameras with a siren
  get a `siren` entity; with `alerts.mqtt_camera_switch` on, every camera gets a `switch` entity
  "Switched on" (`<prefix>/<cam>/enabled`). Entities a camera lacks, or that are not offered, are
  removed (an empty retained config).
- Camera controls over MQTT go through the same checks, limits and audit log (`(mqtt)`) as the API.
- Commands are acted on only when sent: a **retained** command message (shield, profile, signal,
  trigger, wake, light, siren, enabled) is ignored (it would be done again at every reconnect). Overlay
  values are the exception: a retained one sets the value again after a restart.
- TLS: `mqtts://host` (or `ssl://`), port 8883 unless given. The broker's certificate must be
  for the host in the URL and signed by a well-known authority (the same list AmberSight uses for
  its other connections). A broker with its own certificate authority: set `[alerts] mqtt_ca_file`
  to that authority's PEM file (it is then the only one trusted). There is no way to skip the check.
  With an IP address in the URL, the certificate must list that address. An IPv6 address cannot be
  used with `mqtts://` (use the host name). A broker certificate that is itself a self-signed CA
  certificate is refused (the log says so): give the broker a certificate signed by a CA, and set
  `mqtt_ca_file` to that CA.

**Server-side alert channels** are configured by the admin, not through this API: email,
Telegram, ntfy, Pushover, generic webhook, Home Assistant, image POST, and "action". A phone app
could, for example, have the user point ntfy or a webhook at the app's own push service.

---

### Too many notifications: `GET /api/noisy` (admin)

Once a camera has sent more than 30 notifications in 24 hours and one kind of object in one part
of the picture explains at least half of them (typically passing cars in the top strip of a
street-facing camera), the server suggests what to do. Nothing changes by itself.

```json
{ "suggestions": [ {
  "camera": "Front Door", "camera_id": 3, "sent": 295, "top": "car", "share": 0.8,
  "labels": [["car", 240], ["person", 40]],
  "region": [[0, 0], [1, 0], [1, 0.34], [0, 0.34]], "region_name": "top third",
  "examples": [ { "event_id": "front-door-1700000000" } ],
  "not_real": 4,
  "actions": ["people_only", "ignore_area", "not_now"],
  "text": "Front Door sent 295 notifications in the last 24 hours. 4 of 5 were cars in the top third of the picture, probably passing traffic." } ] }
```

`share` is the part of all notifications that were that object in that region (0..1); `region`
is the suggested area (corners, 0..1), `null` when they did not gather in one place;
`examples[].event_id` works with `GET /api/events/:id/thumb`; `not_real` counts "Not a real alert"
taps on those events; `held_back` counts the camera's events in the same 24 hours that did not
alert because of a remembered spot (AI review `fixed_spot`). The actions are applied with the normal camera call: `people_only` is
`PUT /api/cameras/:id {"alert_labels": ["person"]}`, `ignore_area` adds `region` to
`alert_ignore_polys` (send the old list plus the new one), and `not_now` is
`POST /api/noisy/:id/dismiss` (hides it for 7 days; apps should also call it after applying one of
the others). A skipped notification is recorded in the event's AI review: `alert.why` is
`notify_area` (inside an area that does not notify; never for doorbell presses, sounds or packages) or
`notify_objects` ("Notify me for" objects), and `summary.kind` says the same. `paused`, `alert_window`,
`alert_interval` and `service_rules` say a pause, the camera's alert window, the alert interval or the
services' own objects and hours (`[alerts] service_rules`: no service the camera uses took it) held it back
(`alert.sent` is false; `summary.kind` is `alerts_off`); with `alert_interval`, `alert.across` true means
the pause across all cameras (`group_interval`) held it because another camera had just alerted. Only notifications that were not held back count
in `sent` and in the AI review's `alerted`. The answer can be up to a minute old, unless a camera's
notification settings or a "Not now" changed it. The morning summary carries a `notes` list with the same text.

## 6. Recordings and playback

Recording times are **epoch milliseconds**. This differs from events, which use seconds.

### `GET /api/recordings?camera=&from=&to=`

| Param | Meaning |
|---|---|
| `camera` | Camera name. Without it, every camera the caller may see. |
| `from`, `to` | Epoch ms. Defaults: 0 / no end. |

With `camera`:

```json
{ "camera": "Front Door", "spans": [[1762160000000, 1762163600000], [1762163610000, 1762167200000]], "segments": 1440, "bytes": 2147483648 }
```

Without `camera`, the response is `{"cameras": [ <the object above>, ... ]}`. `spans` are
recorded stretches, with gaps of 1.5 s or less merged.

### Which days have recordings: `GET /api/recordings/days`

For a calendar. You send the days (in your own time zone, so daylight saving is yours to handle); the server only looks each one up.

| Param | Meaning |
|---|---|
| `starts` | Comma-separated epoch ms of the first moment of each day, rising, at most 62, no more than 2 days apart, none after tomorrow or so |
| `end` | Epoch ms where the last day ends (after the last start, within 2 days of it) |
| `cameras` | Optional comma-separated camera **names**. Without it, every camera the caller may see. Unknown names and cameras the caller may not see are ignored. |

```json
{ "days": [ { "start": 1762128000000, "rec": true, "alerts": 3 }, { "start": 1762214400000, "rec": false, "alerts": 0 } ], "oldest": 1759276800000 }
```

`rec` is true when any of those cameras has a recording that begins in that day or runs into it. `alerts` is the number of events that began in the day, counted up to 100 per camera (so a busy day reads as a large number, not an exact one); unconfirmed events on cameras set to hide them are not counted. `oldest` is the start of the oldest recording of those cameras, or `null`. A bad `starts` or `end` answers **400**. It is a few indexed look-ups per day and camera, so it is quick even with a million recordings.

### `GET /api/playback`

This returns any stretch of recording as one MP4. It is suitable for a plain video player URL;
the web app uses it directly as `<video src>`. Over HTTPS with the private CA, see
[Video players use the system trust store](#video-players-use-the-system-trust-store).

| Param | Required | Meaning |
|---|---|---|
| `camera` | yes | Camera name |
| `from`, `to` | yes | Epoch ms. `from >= 0` and `to > from`, otherwise 400. The window is capped at **2 hours** (normal) or **24 hours** (fast playback). |
| `quality` | no | `low` = sub stream where recorded |
| `speed` | no | 2–1024: fast playback (keyframes only, retimed) |
| `frame_ms` | no | Fast playback: ms each picture shows, 100–1000 (default 100) |
| `reverse` | no | `1`: the window played backwards. Capped at 10 s, scaled down to at most 960 px wide; `speed` is ignored. |
| `download` | no | `1`: attachment, exactly the window, with the camera name and time as captions (normal speed only). With `caps`: made to fit the device, see below. The file has a subtitle track with the wall-clock time. It is a plain MP4 (one `moov`, no fragments) for every browser and app; FLAC sound is converted to AAC (up to 1 GB or 20 minutes), see [Downloads: plain MP4, AAC sound](#downloads-plain-mp4-aac-sound). |
| `burn_text` | no | With `download=1`: `1` also draws the camera's text on the picture into the video (re-encoded; slower). |
| `caps`, `start`, `info` | no | What the player decodes: transcoded when the recording does not fit, from `start`; `info=1` answers JSON. See [Best quality on every device](#best-quality-on-every-device-caps). With `download=1`, see below (`start` and `info` are not used there). |
| `quiet` | no | `1`: when nothing is recorded in the window, answer `204` with the header `x-none: 1` instead of `404` (the web app uses this so a browser's console stays free of errors; `/api/filmstrip` and `/api/playback/picture` take it too) |

Response: `video/mp4`, with `Range`/206/416 and `HEAD` handled as for clips. Extra headers:

| Header | Meaning |
|---|---|
| `x-clip-start-ms` | Wall-clock time (epoch ms) of the clip's first frame. Keyframe-aligned, so it can be before `from`. For `reverse=1`, clip time 0 is the window's **end**. |
| `x-clip-end-ms` | Wall-clock end of the covered stretch |
| `x-clip-sub` | `1` if the clip is the sub stream |
| `x-clip-reverse` | `1` for reversed clips |

Map player time to wall-clock time as `x-clip-start-ms + position`. The web app sends a 1-byte
`Range: bytes=0-0` probe first to read these headers. It plays **10-minute** windows and loads
the next one before the current one ends. A clip may cover less than the requested window where
the recording has breaks.

**Cameras on the ffmpeg pipeline.** Where a window has no recording the server can read, but an
event's saved clip shows it, `GET /api/playback` answers with that clip file at normal speed
(`x-clip-event: 1`; `x-clip-end-ms` is where the recordings joined into the clip end, which can be
a little later than what the file really holds). Trick play (`speed` of 2 or more) and `reverse=1`
have no such fallback and answer `404` there, and `caps` and `info=1` do not see these windows
either (`404`): for them, use `GET /api/clips/<event id>`, which takes `caps` and `info=1`. With
`download=1` a range that the event clip shows less than half of is refused (`404`, with the
reason as text); add `check=1` to ask first: `204` when the download would work, nothing is made.

Errors:

| Status | Body or header |
|---|---|
| 400 | `camera, from and to are required` / `bad time window` |
| 404 | `no recording covers that window` |
| 503 | `busy, try again`, with `Retry-After: 1` |
| 500 | `playback failed (details are in the server log)` |

#### Downloads: plain MP4, AAC sound

A download assembled from the recordings (`/api/playback?download=1`, and
`/api/clips/:id?download=1` or `/api/export` for an event without a saved clip file) is a **plain
MP4** (one `moov` with the whole sample table, no `moof` fragments), whatever the User-Agent. A
saved clip file is sent as it was saved (it may be fragmented MP4: with H.264 or H.265 and AAC
sound that plays in QuickTime and Windows' players too).

Cameras with G.711 sound are recorded with **FLAC** sound, which QuickTime, Windows' own players
(Movies & TV, Media Player) and many phones do not play in MP4: in a download (also from a saved
clip file) that sound is converted to **AAC** (ffmpeg; the video and the time subtitle track are
copied, not re-encoded; a plain MP4 with the header at the start). Such an answer is `200` with
`Content-Length`, `Accept-Ranges: none`, `Cache-Control: no-store` and `x-as-audio: aac`; the
file name and the `x-clip-*` headers are as for any download. The file is made before anything is
sent (a few seconds for a typical window). Only a plain `GET` is converted: a `HEAD` answers the
headers that `GET` would send (`x-as-audio: aac` when it would be converted), without
`Content-Length` and without converting anything; a request with a `Range` header is answered
from the unconverted plain MP4 (FLAC header fixed, see below) with byte ranges (`206`), as before.
A reader that takes nothing for **2 minutes** is given up (the answer ends unfinished and the
server's copy is removed). Conversions share the server's two download places with
[fitted downloads](#downloads-that-fit-the-device) (a download waits up to 30 s for one).

Not converted (the server logs why at info level, or a warning when ffmpeg failed): a clip over
**1 GB** or a window over **20 minutes** (it is sent at once instead), too little free space in
the data folder's `tmp` (the conversion needs the clip's size plus 256 MB, without going into the
share of the drive the recordings keep free, `min_free_percent`), no ffmpeg, a failed conversion,
or no download place free. The download is then sent as it would be without the conversion, with
the FLAC sound and without `x-as-audio`: a clip assembled from the recordings, or a plain saved
clip file, has its FLAC header marked with one block size (as Apple's players get it for
playback), so QuickTime plays it; Windows' own players still play only the picture. Clips whose
sound is not FLAC (AAC, or none) are not converted. Playback (no `download`) is unchanged:
browsers other than Apple's get fragmented MP4 with the sound as recorded.

#### Downloads that fit the device

A download for a phone to keep and play: `GET /api/playback?camera=&from=&to=&download=1&caps=h264:1920x1080@30`.
`caps` is the same list as for playback (see [Best quality on every device](#best-quality-on-every-device-caps)),
and the target is picked the same way. whoami feature `fit_download`. Device tokens with the
`viewer` scope may use it.

- **The recording fits** the device: the same file as a download without `caps` (exact window,
  captions as a subtitle track), with `x-as-transcoded: 0` and the `x-as-codec`, `x-as-width`,
  `x-as-height` of what is sent.
- **It does not fit**: one encode makes the codec and size picked, at the playback bit rate
  (`x-as-*` headers as for converted playback, `x-as-transcoded: 1`), with the camera name and the
  date and time **burned into the picture** (bottom center). Exactly the window, at most 2 hours.
  It uses the server's video encoder (or software), within the same limits as converted playback.
  The sound is AAC (FLAC sound is converted). The file is fragmented MP4 sent as it is made: no `Content-Length`, `Accept-Ranges: none`,
  `Content-Disposition: attachment`. Headers `x-clip-start-ms`, `x-clip-end-ms` (the window
  covered) and `x-as-media-duration-ms`. `HEAD` or `Range: bytes=0-0` answers the headers and
  starts nothing; a Range from further in is **416** (a download cannot resume; ask again).
- **Conversion off** (`[transcode] encoder = "off"`, or no encoder works) or a target under 128
  px: the plain download, with `x-as-why` (`off`, `too_big` ...).
- Two fitted downloads are converted at a time on the server. Past that, and when the account or
  the encoders have no room, **503** with `Retry-After` (seconds; the body says why). Also 503
  with `Retry-After: 3` in the first seconds after a start, while the encoders are checked.
- A malformed `caps` is **400**.
- A converted download takes at most three times its length, plus a minute to start. One read
  more slowly than that (or not at all) is ended so it does not hold one of the two places: the
  response then ends with an error, never as a shorter file that looks whole. The same goes for any
  conversion that stops before its end (ffmpeg failed or was stopped, or the recording could not be
  read): a converted answer that ends without an error is complete.
- When the captions cannot be drawn (no font on the server) and nothing was sent yet, the
  download is made again without them. The Docker images include a font.

### Pictures from recordings

| Endpoint | Params | Returns |
|---|---|---|
| `GET /api/still` | `camera`, `at` (ms), `download=1` optional | Full-resolution JPEG at that moment. 404 `no recording at that time`. |
| `GET /api/preview` | `camera`, `at` (ms), `w` (px, default 320, clamped 64–640) | Small JPEG of the keyframe at or before `at`. Header `x-preview-ms` gives that keyframe's time. `Cache-Control: private, max-age=3600`. 503 with `Retry-After: 2` when busy. |
| `GET /api/filmstrip` | `camera`, `from` (ms), `step` (ms, clamped 1 s to 2 h), `n` (default 60, clamped 1–240), `w` (px, default 160, clamped 64–320) | One JPEG grid of `n` pictures. Headers `x-sprite-cols`, `x-sprite-w`, `x-sprite-h`, and `x-sprite-times` (comma-separated ms). Two are made at a time; 503 with `Retry-After: 2` when busy. |

### `GET /api/seek?camera=&at=`

`at` is in **seconds** here. It returns which recording file covers that moment:

```json
{ "found": true, "segment": "1762166400000.mp4", "start_ms": 1762166400000, "end_ms": 1762166700000, "offset_ms": 12000, "size": 52428800 }
```

or `{"found": false}`. Most apps will not need this; `/api/playback` does the work.

### `GET /api/export`

Uses the same `camera`, `since`, `until` (seconds) and `object` filters as `/api/events`. It
also takes the newer list filters `cameras`, `protect`, `objects` and `review` (same meaning as
there), or `ids=a,b,c` to export exactly those events (at most 200; none valid is **400**
`no event ids given`). When any of these is used, only events the account may see are included
and a camera name is not required. It returns `application/zip` (`ambersight-events.zip`): one MP4 per event plus `events.csv`.
Clips are as recorded: one assembled from the recordings carries the time as a subtitle track; a
saved clip file goes in without one, as it was saved. One assembled from the recordings is a plain
MP4; FLAC sound is converted to AAC in either (see
[Downloads: plain MP4, AAC sound](#downloads-plain-mp4-aac-sound)). The
export does not take `burn_text`.

- Unconfirmed events are included.
- At most **500** events (**200** when `ids` is used). After about **1 GB** of video, the remaining events are listed in the
  CSV without their video.
- The ZIP is prepared in full before the download starts (it then arrives with a
  `Content-Length`), so expect a wait for big ranges. Two exports run at a time; a third gets
  **503** with `Retry-After: 30`.
- Restricted viewers must name a camera, or use `cameras`, `ids` or the other list filters.

### Recordings whose files are gone: `/api/storage/missing` (admin)

For an admin tool: finds recordings the database lists whose files are no longer on disk and
removes them from the database (never a file). Admins only, also for reading (403 for viewers
and device tokens); the POSTs follow the origin rule.

- `GET /api/storage/missing`: `{detected, job, scan, applied}`. `detected` is what the start-up
  check noticed (`{at_ms, notes: [{name, label, path, state, sampled, missing, text}]}`, `state`
  `not_found`, `not_mounted`, `mostly_missing` or `not_configured`; checked again in the
  background when the folders change).
  `job` is `{state: idle|scanning|applying|failed, phase, done, total, error}`. `scan` is the
  last dry run: `{id, made_ms, took_ms, rows, missing, missing_bytes, events_no_video,
  protected_no_video, events_part_video, events_no_video_all, stale, folders: [{name, label,
  path, configured, exists, state, not_mounted, rows, bytes, missing, missing_bytes, unknown,
  case_differs, oldest_missing_ms, newest_missing_ms, absolute_paths, confirm_why,
  needs_confirm, whole_cameras, cameras: [{camera, rows, missing, missing_bytes}]}]}`. Folder
  `state` is `ok`, `some_missing`, `all_missing`, `not_found` or `not_configured`; `confirm_why`
  lists why it needs naming: `not_found`, `not_configured`, `all_missing`, `most_missing`,
  `cameras_all_missing` (see `whole_cameras`), `not_mounted` (Linux: on a drive that is set to be
  mounted there but is not). `events_no_video` counts the folders that need no naming, `events_no_video_all` all
  of them. `applied` is the last removal: `{scan_id, removed, removed_bytes, found_again, moved,
  case_differs, skipped_folders, skipped_rows, events_marked, backup, took_ms}` (`backup` is
  `null` when there was nothing to remove).
- `POST /api/storage/missing/scan`: start a dry run (reads only). **202**; **409** while one runs
  (here or `ambersight storage prune-missing` on the command line).
- `POST /api/storage/missing/apply` with `{"scan_id": "...", "include": ["stored"]}`: back up the
  database, then remove the missing recordings that dry run found (each is looked for again
  first). Folders with `needs_confirm` are left alone unless named in `include` (`""` = the data
  folder). **202**; **409** when `scan_id` is not the latest dry run, it is over an hour old, the
  folders changed since, or something is running. Poll `GET` for the result.

Events whose video was all in the removed recordings keep their row and picture; their `clip`
becomes `null` (shown as "No clip"). Protected events are not changed.

### Event clips saved to a folder (admin)

A camera can also save each event's clip as an .mp4 in a folder of the owner's choosing (for
example one that OneDrive, Google Drive or Dropbox syncs), while it keeps recording as set. Camera
settings (`PUT /api/cameras/:id`, `POST /api/cameras`, admin):

| Field | Type | Meaning |
|---|---|---|
| `copy_events_to` | string or null | The folder's full path; `null` or `""` = off. It must exist (it is never created). Refused (**400**, `error` starting "Also save event clips to:"): a relative path, `..`, `\\?\` or `\\.\` paths, a share on this computer (`\\localhost\...`), a whole system drive, system and program folders, temporary folders (`/tmp`, `/var/tmp`), a user's own top folder, AppData, and AmberSight's data folder, program folder or recording folders (inside them or holding them, also through links, on the same server and share for network paths); also two cameras whose names would give the same folder there. At each copy (and by the test below) a folder anyone on the computer may change (Unix) is refused. Checked on the disk only when it changes, at most 10 s. |
| `copy_events_keep_days` | int | Delete copies older than this many days, 0 = keep them (at most 3650). Only files with AmberSight's own names in its own date folders are deleted. |
| `copy_events_only_confirmed` | bool | Copy only the events that count by what was detected: an object AI confirmed, a sound, or the camera's own detection (with AI off: every event). Notification settings (alerts off, alert hours, pauses, limits, `alert_labels`, `alert_ignore_polys`) never leave a copy out. |

Files: `<folder>/<Camera>/<YYYY-MM-DD>/<HH-MM-SS> <labels>.mp4` (the server's local time of the
event's start; the camera name and labels with characters no file system allows replaced by `_`),
plus the event's picture as `.jpg`; a different file of that name already there gets ` (2)` and so
on. Each is written as `<name>.<8 hex>.part` and renamed when complete. A copy is made a few
seconds after the event and its post-roll end (a battery camera's: once its card's first seconds
are in, at most 10 minutes). While the folder is missing, cannot be written or its drive has less
than 2 GB (or 5%) free (10 GB or 10% on the system drive or the data folder's drive), copies wait
(and survive a restart) for up to 3 days, then are skipped; so are events whose recordings cannot be
read after 3 tries. Loitering, line-crossing and package events are not copied separately. Docker:
the local time is the container's (`TZ`).

`GET /api/cameras` (admins) adds the three fields and `copy_events_status` (`null` when off):
`{copied, last_ok, last_file, last_note, failing_since, failures, last_error, hint, skipped,
last_skip, trimmed, busy_since, waiting}` (`last_note`: e.g. only part of it was recorded;
`busy_since`: a copy running since then). `copied`, `skipped` and `trimmed` count since the server started; `last_ok` and
`failing_since` are epoch seconds (`failing_since` `null` while copies work); `last_file` is relative
to the folder; `last_error` and `hint` are plain words. While copies keep failing, `GET /api/health`
has a problem with key `copy:<camera name>` after two failures in a row or a minute (a system
alert after `[alerts] system_alert_minutes`), also when a copy has been running for 3 minutes (the
folder is not responding); it clears when a copy works again.

The folder is remembered by what it is (volume and file id), as of the last save that changed it or
the last test. A different folder at that path later (deleted and made again, swapped for a link or
another folder) gets `last_error` "the copy folder was replaced ..." and no copies until a test
accepts it.

`POST /api/event-copy/test {"path": "..."}` (admin): checks the folder the way saving does, then
writes and removes a test file there (at most 15 s; one check of a folder at a time, a second one
answers "still checking"), and accepts the folder now there as the copy folder. Answers `{ok, message}` (200 either way);
`message` says what is wrong and what to do, or how little space is free.

---

## 7. Control

Every write in this section is **admin-only** (403 for viewers). The exception is reading PTZ
capabilities and presets.

### PTZ

| Request | Body / params | Response |
|---|---|---|
| `GET /api/cameras/:id/ptz/caps[?refresh=1]` | none | `{"ptz": true, "zoom": true, "aim": false, "pan_tilt": true, "presets": [{"token": "1", "name": "Gate"}]}`, plus `"error": "…"` if something failed |
| `GET /api/cameras/:id/ptz/presets` | none | `{"presets": [{"token", "name"}]}` |
| `GET /api/cameras/:id/onvif` | none | **admin**. `{"state": "configured" or "found" or "searching" or "none" or "na", "configured": 80, "found": null}`. `found` is a port AmberSight located itself when none is saved (it is used for PTZ but not written to the config; save it by updating the camera with `onvif_port`). `none` = nothing answered (the camera does not offer ONVIF); `na` = not a network camera. A port with a real SOAP answer is preferred over one that only says 401. |
| `POST /api/cameras/:id/onvif/find` | none | **admin**. Searches the common ONVIF ports now (can take up to about 15 s) and returns the same as the GET. |
| `POST /api/cameras/:id/ptz` | JSON chosen by `action`, see below | `{"ok": true}` unless noted |
| `POST /api/cameras/:id/ptz/aim` | `{"x":0.7,"y":0.4}` or `{"x","y","w","h"}`: fractions of the picture (point, or box center and size) | `{"ok": true}`. Needs `aim` in caps. |

`POST /api/cameras/:id/ptz` actions:

```json
{ "action": "move", "pan": 0.5, "tilt": 0, "zoom": 0, "timeout_ms": 500 }
{ "action": "stop" }
{ "action": "absolute", "pan": 0.1, "tilt": -0.2, "zoom": 0 }
{ "action": "status" }
{ "action": "goto", "preset": "1" }
{ "action": "set_preset", "name": "Gate" }
{ "action": "remove_preset", "preset": "1" }
{ "action": "tour", "presets": ["1", "2"], "dwell_s": 10 }
{ "action": "stop_tour" }
```

- `move` is continuous velocity. Values are in the ONVIF -1..1 range (not range-checked by the
  server). The movement always stops on its own after `timeout_ms` (default 500, clamped
  100–10000), so send `move` repeatedly while the user holds a control.
- `status` returns `{"pan", "tilt", "zoom", "moving", "tour"}`.
- `set_preset` returns `{"ok": true, "token": "…"}`.
- `stop_tour` returns `{"ok": true, "was_running": bool}`.
- `tour` dwell is clamped 2–3600 s.
- Errors are JSON `{"error": "…"}`: 404 no such camera, 400 no PTZ / bad request, 502 camera
  error.
- PTZ is not available for linked-server cameras.

### Arm / disarm: `POST /api/shield`

| Body | Effect | Response |
|---|---|---|
| `{"armed": true}` | Arm now | `{"armed": true}` |
| `{"armed": false}` | Disarm (motion detection off; events stop) | `{"armed": false}` |
| `{"armed": true, "delay": true}` | Arm after the configured arm delay | `{"armed": false, "arming_until": <epoch s>}`, or `{"armed": true, "arming_until": null}` if there is no delay |

`armed` defaults to `true` when omitted. The current state is in `/api/status` (`armed`,
`arming_until`).

### Profiles

`GET /api/profiles` (viewers allowed):

```json
{
  "profiles": ["Home", "Away", "Night"],
  "active": "Home",
  "scheduled": "Home",
  "manual": null,
  "default_profile": "Home",
  "schedule": [],
  "sun": { "sunrise": "06:58", "sunset": "17:12" }
}
```

`manual` is `{"name", "until"}` (`until` in epoch seconds or `null`) while a profile is held by
hand. The structure of `schedule` entries is configuration and is not described here.

`POST /api/profile` (admin) takes `{"name": "Away", "minutes": 60}`. Omit `minutes` (or send
null) to hold the profile until it is changed. Send `{"name": null}` to return to the schedule.
`minutes` is clamped to 1–525600. The response is the same JSON as `GET /api/profiles`. An
unknown name returns 400 `unknown profile '…'`.

### Pause a camera's notifications: `POST /api/cameras/:id/pause` (admin, operator with `arm`)

Body `{"minutes": 60}`. `0` resumes; omitted or `null` pauses until resumed. Motion, recording
and events carry on; only notifications stop, for everyone. Event notifications offer this as a
"Pause 1 h" button to the accounts that may use it (see `actions` under "Push notifications for
apps"). To mute only your own devices, snooze instead (`POST /api/me/snooze`). `GET /api/cameras` shows the state in
`alerts_paused` and `alerts_paused_until`: show it as "Notifications paused" (never just "Paused":
the camera is still recording).

```json
{ "camera": "Front Door", "alerts_paused": true, "alerts_paused_until": 1762170000 }
```

### Switch a camera off or on: `POST /api/cameras/:id/switch` (admin, operator with `switch_cameras`)

Body `{"on": false}` switches the camera off, `{"on": true}` on again. Off: no recording, no
motion or AI detection and no alerts for that camera, whatever the shield, schedule or profile say;
the camera stays connected, so live view works and `online` tells the truth. A battery camera is
not woken for its own motion (or another camera's trigger) while off. On takes only this block away:
the shield, the schedule and the profile apply as before. The same switch as MQTT
`<prefix>/<cam>/enabled/set` (when the admin offered it to Home Assistant). Kept across restarts.
Operators need the `switch_cameras` right, which is off unless an admin turns it on; those limited to
some cameras may switch their own cameras. Device tokens may not (**403**). Written to the audit log
as `camera <name>: switched off` / `switched on`; when an operator switches a camera off, admins are
told (more by the same operator within minutes are gathered into one message). Switching changes the camera's recording mode, so a
camera that records starts its stream again once, off and on (as when a profile changes it): live
viewers see a short gap. An event already running when it is switched off still saves its clip.

```json
{ "camera": "Front Door", "switched_off": true }
```

### Record a clip now: `POST /api/clips/record` (admin)

Body `{"camera": 0, "seconds": 20}`. `camera` is the camera **id** and defaults to 0; `seconds`
defaults to 15, minimum 5. This forces motion on the camera for that long, so a normal event and
clip are made. Response: `{"recording": true, "camera": 0, "seconds": 20}`. An unknown camera
returns **200** with `{"error": "camera not found"}`, a camera switched off (nothing would be
recorded) **200** with `{"error": "camera is switched off"}`.

---

### Languages: `/api/lang`

The web app can show its screens in ten languages besides English (`de`, `es`, `fr`, `nl`, `it`,
`zh-CN`, `pl`, `pt-BR`, `sv`, `ru`). A language is a small **language pack** that AmberSight
downloads the first time someone picks it. English is built in and fills any gap. Phone apps
may ignore all of this; the Android app has its own language setting. The translations are
machine translated (`machine: true`); see `docs/translations.md` for how to send a fix.

A pack is accepted only if its SHA-256 is the one fixed into that release of AmberSight. A pack
therefore works only with the release it was built for, and a fix to a translation ships with
the next release, never on its own. A download is also checked against the release's signed
`SHA256SUMS`. After an update, the packs that no longer match are fetched again in the background.

**Which language is used.** The web app takes the user's own choice first, then the browser's
languages, then the server default, then English.

`GET /api/lang` (any signed-in user):

```json
{
  "default": "de",
  "user": null,
  "installed": ["de"],
  "available": [
    { "code": "de", "name": "German", "native": "Deutsch", "machine": true, "size": 81234 }
  ],
  "downloads": { "es": { "busy": false, "error": "Download failed" } },
  "can_download": true
}
```

- `default`: the server default code, or `null` (English).
- `user`: this account's own choice, or `null`.
- `installed`: codes whose pack is on the server and valid; the only ones `GET /api/lang/:code` serves.
- `available`: the languages this version can install (`name` in English, `native` in the language's
  own name, `size` in bytes).
- `downloads`: only languages with a download running (`busy`) or a failure (`error`). Admins see
  the detail of the failure; other accounts see the fixed text `Download failed`. After a
  failed download the same language is not tried again for 60 seconds: `POST /api/lang/install`
  (and the download a new default starts, in `note`) answers **409** `{"error": "the last download of this language failed; it can be tried again in N seconds"}`.
- `can_download`: `false` when downloads are turned off (`[update] check = false`); packs can
  then only be installed from a file.

`GET /api/lang/server-default` (no sign-in, for the sign-in page): `{"code": "de"}`, or
`{"code": null}`.

`GET /api/lang/:code` (no sign-in): the pack, `application/json`, `Cache-Control: no-cache`. The
`ETag` is the pack's SHA-256 in quotes; a matching `If-None-Match` (or `*`) is answered **304** with no body. **404** when the code is
unknown, the pack is not installed, or the file is not the one pinned for this release.

`POST /api/lang/default` (admin). Body `{"code": "de"}`, or `{"code": null}` for English.
Answer: `{"ok": true, "default": "de", "note": null}`. The choice is saved even when the pack
cannot be fetched now; `note` then says why (for example that downloads are turned off), and
the pages show English until the pack is there. Otherwise the download starts in the background.

`POST /api/lang/install` (admin). Body `{"code": "de"}`. Starts the download and answers at
once: `{"code": "de", "installed": false, "busy": true, "error": null}`. Follow the progress in
`downloads` of `GET /api/lang`.

`POST /api/lang/upload` (admin), for offline installs. The body is the raw pack file (up to
4 MB). The file says which language it is by being exactly one of the packs of this release.
Answer: `{"ok": true, "code": "de"}`.

`POST /api/lang/remove` (admin). Body `{"code": "de"}`. Removes an installed pack. Answer:
`{"ok": true, "code": "de", "removed": true}` (`false` when it wasn't installed). Accounts that
chose that language see the next one in line. Older servers: no such route.

```bash
curl -sS -b cookies.txt -X POST https://nvr.example:8090/api/lang/install \
     -H 'Content-Type: application/json' -d '{"code":"de"}'

curl -sS -b cookies.txt -X POST https://nvr.example:8090/api/lang/upload \
     --data-binary @de.json
```

Errors (JSON `{"error": "…"}`):

| Status | When |
|---|---|
| 400 | `unknown language` (a `code` that is not one of the ten); on upload, a file that is not a pack of this release |
| 403 | `admin access required` |
| 409 | `/api/lang/install`: the install is refused (for example downloads turned off, or this version has no pack for the language) or there is no data folder; `/api/lang/remove`: the pack is the server default's, or it is downloading |
| 413 | `/api/lang/upload`: `the pack is bigger than 4 MB` |

**Your own language.** Each account keeps its choice in the preference `lang`: send
`PATCH /api/ui/prefs` with `{"lang": "de"}`, or leave it out for no choice. Anything that is
not one of the ten codes reads back as `user: null`.

**Your own clock.** The preference `clock` is `"12"` or `"24"` (12-hour or 24-hour times), or left out
for the language's usual one. Dates and times in the web app follow the language either way.

---

## 8. Presence (geofencing)

A phone app can tell the server whether the phone is at home. When every phone is away, the
server arms (or switches to an "away" profile); when someone comes back, it switches back. This
is an alternative to Home Assistant presence (MQTT `select.ambersight_profile` / the shield
switch) for people without Home Assistant. **Any signed-in account can report**, viewers and
restricted accounts included; no admin needed, unless the admin limits which accounts count
(`accounts` below). Each account only reports, sees and removes its own phones.

The admin turns it on and picks the actions in Settings > Schedules & presence > Presence
(phones), or in `config.toml`:

```toml
[presence]
enabled = true
away_profile = ""          # profile when everyone has left ("" = none)
home_profile = ""          # profile when someone is back ("" = back to the schedule)
arm_when_away = true       # default: true when away_profile is ""
disarm_when_home = false
away_delay_minutes = 10    # 0-120
stale_hours = 12           # 1-168
accounts = []              # accounts whose phones count ([] = every account)
```

Phones keep reporting while `enabled` is false. Nothing acts until it is true. With `accounts`
set, only those accounts' phones count, and a report from any other account gets **403**
`this account does not report presence on this server` (nothing is stored). Apps should then
stop reporting and tell the user. On a server without accounts, `accounts` is ignored.

### `POST /api/presence`

```json
{ "device_id": "6f1c2a9e-3b7d-4a51-9e0f-2c8d4b7a1e55", "name": "Ann's Pixel", "home": true }
```

- `device_id`: 1–64 characters `A-Z a-z 0-9 - _`. Generate a random UUID on first run and keep
  it on the phone. It is per account: the same id under two accounts is two phones.
- `name`: shown to admins. Let the user choose it, defaulting to the phone's model. It is
  trimmed, up to 64 characters, and empty becomes `Phone`.
- `home`: `true` inside the home geofence, `false` outside. Required.

Response:

```json
{ "ok": true, "enabled": true, "home_now": false, "state": "away", "rule": "armed" }
```

`home_now` is whether anyone is home after this report (`null` when unknown). `rule` is what
leaving does: `"armed"`, `"profile:<name>"`, `"profile:<name>+armed"` or `"none"` (also when
presence is off). Errors: 400 bad `device_id` or `name`, 403 this account's phones do not
count (see `accounts`), 409 too many phones (20 per account, 200 per server). The text says
which. Sending the same `device_id` again only updates it.

This is a POST, so the [Origin rule](#origin-rule-csrf-protection) applies. Native HTTP clients
send no `Origin` header, which is fine. Sign in as usual, with the session cookie or HTTP Basic.

### `GET /api/presence`

Viewers get their own phones and, if their account's phones count, the overall state:

```json
{
  "enabled": true,
  "anyone_home": true,
  "state": "home",
  "stale_hours": 12,
  "devices": [
    { "user": "ann", "device_id": "6f1c…", "name": "Ann's Pixel", "home": true,
      "updated_ms": 1762430000000, "created_ms": 1762000000000, "stale": false, "counted": true }
  ]
}
```

A viewer whose account does not count gets no `anyone_home` or `state` (only their own phones,
if any). `counted` is false for a phone whose account does not count (not in `accounts`, or no
longer an account). Admins get every account's phones plus `"pending_away_at"` (epoch ms when
the away action is due, or `null`), `"last_action"` (`{"at_ms", "event": "away"|"home", "did",
"reason"}` or `null`), `"rule"` and `"accounts"`. Phones that have not reported for 30 days are
removed.

### `DELETE /api/presence/:device_id`

Removes one of your phones (do this when the user turns presence off in the app or signs out).
Admins may add `?user=<account>` to remove another account's phone. A viewer naming another
account gets 403. Response `{"ok": true, "deleted": "<device_id>"}`, or 404 if there was no
such phone. Deleting an account removes its phones.

### How the server decides

- **Who counts:** a phone of a counted account (every account, or those in `accounts`) that
  reported within `stale_hours` (default 12). Older reports are ignored. Someone is home if any
  counted phone says `home: true`, so any counted account's phone coming back triggers the home
  actions. If no phone counts, the state is **unknown**: nothing acts then, and a running away
  timer is called off.
- **Only changes act.** When the state goes from home to away, a timer of
  `away_delay_minutes` (default 10) starts. If someone comes back before it ends, nothing
  happens. When it ends, the server switches to `away_profile` (if set) and arms (if
  `arm_when_away`, which is the default when there is no away profile). Arming here is
  immediate: the shield's own arm delay does not apply.
- **Coming back** acts at once. The server switches to `home_profile` if one is set; it then
  holds that profile until it is changed by hand or the next away. If it is not set, and the
  away profile set by presence is still the one chosen, it goes back to the schedule. It
  disarms only if `disarm_when_home` is true. The away action replaces a profile chosen by
  hand.
- **A change by hand stays.** Reports that do not change the state (heartbeats) never repeat an
  action. So if the user disarms while everyone is away, it stays disarmed until the next
  away → home → away.
- **The last known state is remembered** through unknown spells and across restarts. A trip
  longer than `stale_hours` still ends with the home actions when the first phone reports home.
  An away timer that ran out while the server was down acts at the first check after the start,
  if everyone is still away. Only the very first state after presence is turned on is a
  starting point; turning presence off forgets it. Changing `away_delay_minutes` applies to a
  running timer.
- Every arm, disarm and profile change is in the audit log with who did it: `(presence)`,
  `(mqtt)`, `(schedule)`, `(startup)`, or the account name. Account names cannot start with
  `(`. Presence reports themselves are not audited.
- With MQTT on, the server publishes `<prefix>/presence/state` (`home`, `away` or `unknown`,
  retained). With discovery on and presence enabled, Home Assistant gets a binary sensor
  "Someone home" (device class presence). It is unavailable while the state is unknown.

### Client approach (suggestions)

Report on every geofence enter and exit, and send a heartbeat every few hours with the current
state, so the phone does not go stale. If a report fails, retry with backoff and send the
latest state, not a queue of old ones.

**Android**

- `GeofencingClient` (Google Play services location), with `ACCESS_FINE_LOCATION` and
  `ACCESS_BACKGROUND_LOCATION` ("Allow all the time"). Ask for background location in a
  separate step, after foreground location, as Android requires.
- One circular geofence around home, radius **150 m or more** (smaller ones fire late or not at
  all). Transitions `GEOFENCE_TRANSITION_ENTER | GEOFENCE_TRANSITION_EXIT`, with
  `setInitialTrigger(INITIAL_TRIGGER_ENTER)` so a phone already at home reports once.
- In the `BroadcastReceiver`, enqueue a `WorkManager` one-time job (network constraint) that
  POSTs the report. Do not do network work in the receiver itself.
- A `PeriodicWorkRequest` every 2–4 h as the heartbeat. It sends the last known state, or asks
  `getCurrentLocation` and compares it with the home point.
- Geofences are cleared on reboot, on app update, and when location is turned off. Register them
  again on `BOOT_COMPLETED` and `MY_PACKAGE_REPLACED`, and when the app starts.

**iOS**

- `CLLocationManager` region monitoring with a `CLCircularRegion` (radius 150 m or more,
  `notifyOnEntry` and `notifyOnExit`). Needs "Always" location permission and the
  `NSLocationAlwaysAndWhenInUseUsageDescription` string.
- Report in `locationManager(_:didEnterRegion:)` / `didExitRegion`. iOS wakes the app briefly,
  so start the request at once, inside a background task (`beginBackgroundTask`).
- Use `requestState(for:)` at launch to get the current state.
- Heartbeat: `startMonitoringSignificantLocationChanges()` and/or a `BGAppRefreshTask`. Either
  one sends the current state now and then. iOS decides how often, so a `stale_hours` of 12 or
  more suits iPhones.

**Both:** let the user choose the phone's name; keep `device_id` in app storage (a new install
means a new id, and the admin can remove the old one); offer "Stop reporting" that calls
`DELETE /api/presence/:device_id`. Location never leaves the phone: only `home: true/false` is
sent.

**Privacy:** explain the background-location use plainly before asking for it (what it is for,
that only home or away is sent, and to which server). Report only `home` true/false, never
coordinates. When the user turns reporting off, call `DELETE /api/presence/:device_id` so the
phone stops counting. Tell users that other signed-in accounts whose phones count can see
whether anyone is home (not who, or where).

---

## 9. Linked sites (remote cameras)

Two AmberSight servers can be linked by their admins. Each side then decides whether to share its
cameras and whether to show the other's. Shown cameras appear in this server's `/api/cameras`:

```json
{
  "id": 1010003,
  "name": "Doorbell (Cabin)",
  "short_name": "Bell",
  "remote": { "site": "Cabin", "link": "a1b2c3", "camera": "Doorbell" },
  "groups": [], "group": "",
  "online": true, "sleeping": false, "enabled": true, "on_demand": false, "audio": false,
  "overlay_text": null, "overlay_pos": null, "overlay": false,
  "ptz": false, "record": false, "motion": false, "clip_count": 0
}
```

- Remote camera ids are **1,000,000 and up**. The name has the site appended in parentheses.
  `remote.camera` is the name on the other server.
- **Works through this server:** `/api/live/:id/info`, `/api/live/:id/ws`, `/api/live/:id/jpeg`,
  `/api/snapshot/:id`, and `/api/live/:id` (which returns a single JPEG for remote cameras). The
  server fetches them from the other server only while someone watches.
- **Does not work:** `/api/live/:id/stream`, wake, PTZ, talk, events, recordings, playback and
  clips. Those stay on the server that owns the camera.
- Restricted viewers never see remote cameras.
- To see a remote camera's events and recordings, switch to its server:
  1. `GET /api/links` returns `{"name": "<this server>", "links": [{"id", "name", "online"}]}`.
  2. `POST /api/links/:id/open` (allowed for viewers) returns
     `{"url": "https://other.example:8090/#pair=<code>", "name": "Cabin"}`.
  3. Redeem the code on the other server with `POST /api/pair`, exactly as in section 2. The new
     session there gets the same account name, never admin unless the user is admin here too.
     The other server has its own CA, which your app must trust separately.
     Each server's admin chooses, per link, whether such sign-ins are allowed: for everyone,
     never as admin, or not at all. When they are off, `open` answers **403** and the user must
     sign in on the other server directly.

  If the other server has no accounts, the URL has no `#pair=` part.

---

## 10. Errors and limits

**Error bodies are not uniform.**

- Most errors are short **plain-text** messages (for example `authentication required`,
  `camera not found`).
- PTZ, AI review and a few other endpoints return JSON `{"error": "…"}`.
- A few older endpoints return **200** with `{"error": "…"}`, for example `/api/clips/record`.

Use the status code first, then show the text.

| Status | Meaning |
|---|---|
| 400 | Missing or bad parameter |
| 401 | Not signed in / session expired / wrong Basic password or token (`authentication required`); or the right password of a two-step account where only a device token works (`this account uses two-step codes...`) |
| 403 | Admin required, other-origin request, or unknown host name in open mode |
| 404 | Not found, **or** a camera the account may not see |
| 409 | Presence: too many phones (20 per account, 200 per server); push: the endpoint belongs to another account; restart: not running as a service, or an update is being installed |
| 416 | Range not satisfiable |
| 429 | Sign-in lockout (5 failures in 10 min → 10 min); push test sooner than 10 s after the last (`Retry-After`) |
| 502 / 504 | Camera (PTZ) or linked server did not answer properly |
| 503 | Busy (`Retry-After` given), no live stream, or no frame yet |

Limits:

| Item | Limit |
|---|---|
| `/api/login` body | 64 KB |
| `/api/pair` body | 4 KB |
| Pairing code lifetime | 10 min, single use |
| Session lifetime | 30 days |
| Basic-auth result cache | 5 min |
| Playback window | 2 h (normal), 24 h (fast), 10 s (reverse) |
| Downloads fitted to a device (`download=1&caps`) | 2 converted at a time (server), then 503 with `Retry-After` |
| Alert search | `q` up to 200 characters; up to 300 results (default 60) |
| Open-ended Range reply | to the end of the clip |
| JPEG live fps | 1–15 (default 6) |
| Timeline marks | 20,000 rows unbucketed; at most 200 cameras |
| Export | 500 events (200 by `ids`), about 1 GB of video |
| Live WebSocket backlog | about 256 fragments, then the socket is closed |
| `/api/events` page | 2,000 events |
| MJPEG (`/api/live/:id`) | a slow client skips pictures (none are queued) |
| Remote cameras per linked server | 256 |
| Presence phones | 20 per account, 200 per server; `device_id` and `name` up to 64 characters |
| Push devices | 25 per account (browsers and apps); `device` up to 64 characters; message 3,000 bytes before encryption |

There is no request-rate limiting apart from the sign-in lockout; please keep polling modest.

---

## 11. Minimal client walkthrough

```text
# 0. (HTTPS with private CA) fetch and pin the CA
GET  http://nvr.example:8090/tls/ca.pem

# 1. Sign in
POST https://nvr.example:8090/api/login
     Content-Type: application/json
     {"username":"viewer1","password":"…"}
  -> 200 {"user":"viewer1","admin":false}
     Set-Cookie: as_session=…   (send it as "Cookie: as_session=…" from now on)

# 2. List cameras; remember name -> id for this connection
GET  /api/cameras
  -> {"cameras":[{"id":0,"name":"Front Door","online":true,…}, …]}

# 3. Live view of one camera
GET  /api/live/0/info
  -> {"main":{"mime":"video/mp4; codecs=\"avc1.640033\"",…},"sub":{…},"waking":false}
WS   wss://nvr.example:8090/api/live/0/ws?q=main      (Cookie header on the upgrade)
  <- binary: init segment (ftyp+moov)
  <- binary: moof+mdat, moof+mdat, …                   (reconnect when closed)
  (if main and sub are both null: use WS /api/live/0/jpeg?fps=6 instead)

# 4. Today's events (epoch seconds)
GET  /api/events?since=1762128000&limit=50
  -> {"events":[{"id":"front_door-1762166400","camera":"Front Door","start":1762166400,
                 "end":1762166431,"clip":"/api/clips/front_door-1762166400",
                 "thumb":"front_door-1762166400","objects":["person"],…}]}
GET  /api/events/front_door-1762166400/thumb          -> image/jpeg

# 5. Play the event clip (player URL; send the cookie; Range requests work)
GET  /api/clips/front_door-1762166400                 (add ?quality=low on mobile data)
  -> 200/206 video/mp4

# 6. Optional: scrub around it in the full recording (epoch ms)
GET  /api/playback?camera=Front%20Door&from=1762166380000&to=1762166980000
     Range: bytes=0-0     -> read x-clip-start-ms, then play the same URL
```

---

## 12. Changelog

**New in 0.13.22**

- `GET /api/status` has `tailnet`: the server's Tailscale name, addresses and usable URLs, or null.
  See [`GET /api/status`](#get-apistatus).

**New in 0.13.20**

- `GET /api/health` (admin) has `drop_patterns`: stream losses that cluster at certain times of
  day. Only losses the camera or network caused are counted (not restarts, settings changes, a
  battery camera going to sleep or a move back to the sub stream), at most one a minute per camera.
  The server looks once an hour at the last 28 days (fewer while it has fewer days of data) and
  lists a camera only when it has at least 20 losses, at least half of them fall in a window of 1
  to 6 hours (that may cross midnight) that is at least 3 times its share of the day, on at least
  5 different days (a window past midnight counts each night once), with no one day holding more
  than a third of them:
  `[{"camera", "drops", "in_window", "from_hour", "to_hour", "ratio", "near"}]` (`from_hour` to
  `to_hour` in the server's local time, `to_hour` the hour the window ends at; `near` is `"dusk"`,
  `"dawn"` or null, set only when the location is set under automation). Each pattern also shows
  as a note in `notes` with a camera settings button in `note_fixes`; cameras with overlapping
  windows share one note. A note is not a warning and sends no notification.
- Each `cameras[]` entry of `GET /api/health` has `fps_usual`: the median frame rate the camera
  sent at this hour of the day over the last 7 days (null: fewer than 3 days of data, or the
  camera is asleep, on demand or was not online). A camera online for the last 10 minutes whose
  median rate is under 60% of a usual rate of at least 4 fps gets an entry in `warnings` (and
  `short`), cleared when it is back at 75%. It is not a `problems` entry, so it sends no
  notification.

**New in 0.13.19**

- Alert settings (`GET`/`POST /api/settings`, `alerts` section, admin): `service_rules`, each
  notification service's own objects and hours, e.g.
  `{"push": {"objects": ["person"]}, "email": {"hours": "22:00-06:00"}}`. Keys are the service ids
  of `alert_channels` (`push`, `email`, `telegram`, `ntfy`, `pushover`, `webhook`,
  `home_assistant`, `image_post`, `action`); `objects` is a list like a camera's `alert_labels`
  (`vehicle` and `animal` stand for their kinds; sounds, doorbell presses and packages always
  pass; empty or left out = every object), `hours` a `HH:MM-HH:MM` window that may cross midnight
  (left out = all day). The services without a rule take what they always did. They apply after
  the camera's settings (alerts off, alert window, "Notify me for", areas that do not notify): a
  service the camera uses and that would send (set up; image post only with the event's picture)
  sends the alert only when its rule takes it. Objects are judged as "Notify me for" judges them,
  so with AI off for the camera an event without an object is not left out. Alert rules and zone
  events are judged by the hours only. When no service takes it, nothing is sent and the event's
  AI review has `alert.why` `service_rules` (`alert.sent` false, `summary.kind` `alerts_off`); the
  alert interval and the visit are not used up. Each service with a rule has an alert interval of
  its own (`min_interval` or the camera's `alert_interval`, and `group_interval`), its own count for
  "+N more since the last alert", and its own visits for one alert per visit (`alert_visit_secs`);
  the services without a rule share one of each, as before. `alert.why` `alert_visit` means the
  visit had alerted for every service that took it, `alert_interval` that every service that took
  it was held; `alert.across` is true only when each was held by another camera's alert. The whole
  object is replaced when sent: send every rule (`{}` clears them). A rule added or changed with an
  unknown service id or hours that do not read is refused: `{"error": "service rules: ..."}`; rules
  left as they were are not checked again (one written into `config.toml` by hand that is wrong is
  logged at start: a rule for an unknown service does nothing, hours that do not read limit
  nothing). Objects are saved trimmed, lower case and once each; a rule with no objects and no
  hours is dropped. Changing them takes the caller's own password, like the alert destinations.
  Feature `alert_service_rules`.
- The action command (`[alerts] action_command`) now runs when it is a program alone, with no
  arguments (it never ran before), and runs of spaces in it part the arguments once (they gave
  empty arguments).
- PTZ capabilities (`GET /api/cameras/:id/ptz/caps`): new field `refused`, true when the camera
  turned down the ONVIF sign-in (a wrong password; then `ptz` is false and `error` is set). Such a
  camera is asked again after 6 hours, not every minute (failed sign-ins can lock a camera), or at
  once when its settings change; `?refresh=1` asks sooner only for admins. Until then
  `GET /api/cameras/:id/ptz/presets` answers 502 without asking the camera. A port the server found
  by itself only because it answered 401 (no ONVIF answer) is taken as no PTZ, not as a refusal.
  `error` holds the details (which can name the camera's address) for admins only; other accounts
  get a plain "the camera's PTZ could not be read".

**New in 0.13.16**

- Windows: Direct3D 11 hardware decoding on Intel and AMD graphics. `GET /api/hwdecode` lists each
  display adapter but an NVIDIA one as a node (`driver` "d3d11", `path` its number, new field `name`),
  tested with kind "d3d11va"; a camera's `hwaccel` may be `"d3d11va[:number]"`. See `GET /api/hwdecode`
  under [`GET /api/status`](#get-apistatus).
- Cameras read over Baichuan (Reolink) get a clock check from their live stream: `GET /api/health`
  warns when the camera's clock is off, as for cameras with RTSP sender reports. The `timesync`
  fix button (it sets the clock over ONVIF) is not offered for a channel of a hub or recorder,
  where it would set the hub's clock.

**New in 0.13.13**

- `caps` may hold an `area:WxH` entry (feature `caps_area`): each listed size is then a limit on
  the picture's area (and its longer side at most √(8·W·H)), not on each side, for decoders
  that work by level such as Apple's. See [Best quality on every device](#best-quality-on-every-device-caps).
- `POST /api/cameras/:id/switch` (admins, and operators with the new `switch_cameras` right, off by
  default; admins are told when an operator switches a camera off; feature `camera_switch`): switch a camera off (`{"on": false}`:
  no recording, detection or alerts; the camera stays connected for live view, a recording camera's
  stream restarts once when switched) or on again. `GET /api/cameras`
  has a new field `switched_off` (every role), and `GET /api/whoami` `perms` the new `switch_cameras`.
  The same over MQTT, when the admin turns on the new `[alerts] mqtt_camera_switch` (off by default;
  turning it on takes the caller's own password): `<prefix>/<cam>/enabled/set` (`ON`/`OFF`), and
  Home Assistant discovery adds a switch "Switched on" per camera. The retained state
  `<prefix>/<cam>/enabled` is published either way. Kept across restarts; in the audit log. AI
  review: `alert.why` `switched_off`. `POST /api/clips/record` for a switched-off camera answers
  `{"error": "camera is switched off"}`. See sections 3 and 7, and MQTT.
- Camera report (`GET /api/cameras/:id/report`): the `baichuan` part has a new field `encryption`,
  the mode the camera chose with its code (e.g. `"AES, 0xdd02"`, `"BC/XOR, 0xdd01"`). With code
  0xdd02 (Argus 2 firmware 0129) the camera's messages are AES-encrypted and its video is read as
  sent.
- MQTT over TLS: `mqtt_url` may start with `mqtts://` (or `ssl://`, port 8883 by default); the
  broker's certificate is checked. New `[alerts] mqtt_ca_file` for a broker with its own
  certificate authority.
- Alert settings (`GET`/`POST /api/settings`, `alerts` section, admin):
  - `alert_picture` (bool, unset = `true`): `false` sends alerts without the event picture. ntfy,
    Pushover, Telegram and email get text only, image post sends nothing, and the morning summary
    email leaves out the pictures of those cameras, and a camera's tampering alert sends ntfy and
    Pushover no picture. Push to browsers and apps is unchanged: its
    encrypted message carries only the picture's address on this server (`image`, `thumb`), which
    the device loads signed in. The webhook's JSON is unchanged (`thumb` is the picture's name, not
    the picture). MQTT still publishes the event snapshot to its broker. Turning it back on (from
    `false`) takes the caller's own password, like the alert destinations.
  - `webhook_body` (string, unset or blank = the event JSON as before, byte for byte): the
    webhook's POST body (still `Content-Type: application/json`), sent as written with `{id}`
    `{camera}` `{event}` (what was detected, e.g. `person`, or the alert rule's name) `{time}` (the
    event start in the server's local time, `YYYY-MM-DD HH:MM:SS`) `{score}` `{clip}` `{thumb}`
    filled in (`{clip}` and `{thumb}` are empty when the event has none). Each value is escaped for
    a JSON string (quotes, backslashes, control characters; other text kept as UTF-8); other
    `{words}` stay as written. At most 4000 characters. A body that is not JSON once filled in with
    sample values (a typical event, and one with every text empty and `{score}` as `null`) is
    refused: `{"error": "Webhook body is not valid JSON once the placeholders are
    filled in (...)..."}`. Changing it takes the caller's own password. One written into
    `config.toml` by hand that is not JSON is logged at start and the event JSON is sent instead;
    so is the event JSON for an event whose values would still make the body invalid. Not secret: `GET /api/settings` shows it (keep tokens in `webhook_url`, which stays masked).
- Camera settings (`GET /api/cameras`, `POST /api/cameras`, `PUT /api/cameras/:id`, admin only):
  `alert_picture` (bool or `null`): this camera's own choice; `null` follows `[alerts]
  alert_picture`. A change (or a new camera) that makes the camera's alerts carry the picture
  where they did not takes the caller's own password: **403** `this change needs your own
  password...`; send the same body again with `my_password` (and `my_code` or
  `my_recovery_code`) added. Turning it off needs nothing. Written to the audit log as `alert
  destinations changed`. Each such request needs its own full proof: a two-step code is good
  only once, so saving it on several cameras takes a new code for each.

**New in 0.13.12**

- `DELETE /api/events/:id` (admins, and operators with the new `delete_events` right, off by default): deletes one event with its picture, saved clip, AI review and
  AI frames; recordings, copies in the copy folder, copies sent off-site (until pruned) and MQTT's
  retained snapshot stay. **409** for a kept event (`code` `kept`) or one that ended less than a minute
  ago (`code` `finishing`), **404** for one of a camera the caller may not see. `files_left` names files that could not be removed. Written to the
  audit log as `event deleted`. Feature `event_delete`. See section 5.
- AI review: `alert.why` `alert_interval` may come with `alert.across: true` when the pause across all
  cameras (`[alerts] group_interval`) held the alert back because another camera had just alerted.
  Without it, the camera's own alert interval held it.

**New in 0.13.11**

- Camera settings (`GET /api/cameras`, `PUT /api/cameras/:id`; admins, and operators with `camera_detection`):
  - `alert_visit_secs` (0 to 86400, unset or 0 = off): one alert per visit. Per camera and object
    type (person, vehicle, animal, other labels; no object = `motion`), an alert goes out only if the
    camera had no event of that type in the last `alert_visit_secs` seconds. Every such event, alerted
    or not, extends the visit; another type alerts at once. Rule alerts, packages and zone events skip
    it. A held alert has `alert.why` = `alert_visit`. Feature `alert_visits`.
  - `alert_night` (`HH:MM-HH:MM`, may cross midnight, empty = unset) and `alert_labels_night`
    (list like `alert_labels`): inside the window the night list replaces `alert_labels`; an empty list
    means every object. Both must be set. Feature `alert_night`.
  - `alert_sound` (`"off"`, `"chime"` or `"voice"`) and `alert_popup` (bool): what screens may do on
    this camera's alerts. Both are in `GET /api/cameras` for every role (`alert_sound` is `"off"` and
    `alert_popup` `false` when unset); each device decides whether to play or show them. Features
    `alert_sound`, `alert_popup`.
  - Invalid values: **400** with a plain message.
- `GET /api/events/:id`: one event as the list shows it (`end` is when it ended), same camera
  restrictions as the other `/api/events/:id/...` routes; 404 if unknown.

**New in 0.13.10**

- A write or WebSocket upgrade with `Authorization: Bearer <device token>` (and no live session
  cookie) is no longer refused for its `Origin`; see [Origin rule](#origin-rule-csrf-protection).

**New in 0.13.9**

- `GET /api/events` keyset paging: `after` / `after_id` (oldest first) and `before` /
  `before_id` (newest first) page from an event's (start, id), at most 500 a page. `cams`: camera
  names as a JSON array, for names that hold a comma. Feature `events_keyset`. See
  [Keyset paging](#keyset-paging-after-and-before).

**New in 0.13.8**

- `GET`/`POST`/`PUT /api/cameras/:id/siren-sound`: a Reolink camera's siren sound (built-in or
  a sound of your own, sent as the request body). Feature `siren_sound`. See
  [The siren's sound](#the-sirens-sound-apicamerasidsiren-sound).
- `POST /api/cameras/:id/controls` `siren` refused by a battery camera behind a Home Hub: the
  error's words add that the camera's own siren setting might be off.

**New in 0.13.6**

- Downloads assembled from the recordings are plain MP4 for every browser and app
  (`/api/playback?download=1`, `/api/clips/:id?download=1`, the clips in `/api/export`), not only
  for Apple's players, and FLAC sound (cameras with G.711 sound) is converted to AAC, the video and
  the time subtitles copied: they play in QuickTime and Windows' own players. Not converted: over
  1 GB or 20 minutes, or too little free disk space (sent at once, FLAC header fixed). A converted download has `Content-Length`,
  `Accept-Ranges: none` and `x-as-audio: aac`; only a plain `GET` is converted (`HEAD` answers its
  headers without converting, a `Range` gets the unconverted file with byte ranges). Downloads converted for the device or to burn in
  the camera's text (`caps`, `burn_text`) have AAC sound too. See
  [Downloads: plain MP4, AAC sound](#downloads-plain-mp4-aac-sound).
- The plain Docker image (`:latest`, `amd64`) runs the AI on AMD graphics (it has Mesa's Vulkan
  driver; given `--device /dev/dri`), so `ai_status.gpus` lists the AMD chip there and
  `ai_status.running_api` can be `"WebGPU"`. In `:cuda` and `:openvino`
  `ai_status.gpu_note` points to the plain image instead of saying Docker cannot do it.

**New in 0.13.5**

- The built-in AI runs on AMD graphics on 64-bit Linux (through a helper program, WebGPU over
  Vulkan). In `GET /api/settings`, `ai_status.gpus` lists AMD chips too, with `api` `"WebGPU"`, and
  `ai_status.running_api` is `"WebGPU"` while the AI runs on one. NVIDIA is still preferred, then
  Intel, then AMD. When the AI picks the AMD chip itself and its checks are more than 1.5 times
  slower than the processor's, it stays on the processor and `ai_status.gpu_note` says so.
  When the card the AI picked itself cannot be used (not one chosen in Settings), the next kind
  is tried, AMD last (not while the first card's own add-on is being downloaded: the note says
  so and the AI waits on the processor; after a failed try it is tried while the download waits
  to try again); if none can be used, `ai_status.gpu_note` says why the first one was not, then
  `; <card> was tried instead: <why>` for each one tried after it. An AMD helper that stops
  twice within 10 minutes moves the AI to the processor for 5 minutes at once, with a
  `gpu_note` that says so.

**New in 0.13.4**

- Operator right `reboot` (off by default): `POST /api/cameras/:id/reboot` for operators who
  have it, on cameras they may see; never from a device token. In `GET /api/whoami` and sign-in
  `perms` (`false` with a device token). Feature `camera_reboot`. A camera is restarted at most
  once a minute: sooner gets `429` with `Retry-After` (seconds); a restart that failed doesn't
  count. `GET /api/cameras` gives every camera `reboot_off`: `true` when it can't be restarted
  from this server (set never to be, behind a hub, not a network camera, or a linked server's).

**New in 0.13.2**

- Battery cameras behind a Reolink hub: events AmberSight missed are imported from the hub's
  recordings (`from_card: true`, as for a battery camera's card); `GET /api/cameras` (admin) has
  `catch_up_from_card`, `catch_up_every` and `card_catchup_status` for them too, and
  `catch_up_source` (`"hub"` or `"card"`).

**New in 0.13.1**

- `GET /api/alerts/ws`: the account's notifications over a WebSocket the app keeps open, with
  replay after the last id seen, so an app needs no push service (feature `alerts_ws`; see
  [Notifications over a WebSocket](#notifications-over-a-websocket-no-push-service)).
  `POST /api/push/test` answers `sockets` too.

**New in 0.13.0**

- `GET /api/events?latest_per_camera=1`: the newest event of each camera in one short answer
  (for a camera grid's badges), instead of paging through a busy camera's events. Feature
  `events_latest`.
- Apple's players get playback windows and event clips made from recordings as a plain MP4
  (the same media; feature `apple_plain_mp4`), and FLAC sound marked with one block size.

**New in 0.12.5**

- No API change. `GET /api/playback/picture` finds the picture of every recorded moment of a
  camera recorded through ffmpeg (some moments answered 204 `x-none: 1`, or a picture from the
  start of the recording). Cameras recorded through ffmpeg (direct or motion-only) with Record
  audio off no longer record sound; recordings made before keep the sound they have.

**New in 0.12.4**

- `GET /api/snapshot/:id` no longer wakes a battery (on-demand) camera, for anyone: asleep, it is
  the last picture taken, with `x-camera-asleep: 1` (503 when there is none, with the same
  header; a current picture says `x-camera-asleep: 0`). Wake one with
  `POST /api/cameras/:id/wake` (or by watching it). Polling snapshots of a battery camera kept it
  awake and drained its battery. The same holds for a linked server's camera: one asleep on an
  older linked server (whose camera list does not say `snapshot_no_wake`) gets a 503 instead of
  being asked. `GET /api/live/:id` (MJPEG) still wakes a camera of this server: it is watching.
- `battery` in `GET /api/cameras` for battery cameras behind a Reolink Home Hub, read while the
  camera is awake (at most every 10 minutes).

**New in 0.12.3**

- No API change. Storage: when old recordings cannot be moved to the archive folder, they are
  deleted instead so the folders' size limits and the drive's free-space reserve hold; admins get a
  notification saying so.

**New in 0.12.2**

- `GET /api/playback`: a window asked for again (a browser's later byte ranges) is the same clip as
  before, also when the other stream's recording of it has arrived since; a byte range past its end
  no longer gets 416 for that reason.
- Camera controls, siren stop: cameras that refuse the usual stop while a timed siren plays are
  stopped another way. Requests and answers are unchanged.

**New in 0.12.1**

- `POST /api/cameras/:id/ptz` with `move`: a camera that refuses the usual ContinuousMove is tried
  with other forms of the move (no zoom velocity or no timeout, then small relative steps), and the
  form that worked is remembered. Requests and answers are unchanged. When the camera hangs up
  without answering, the 502 error says so and suggests a camera firmware update.

**New in 0.12.0**

- Languages: the web app can be shown in German, French, Dutch, Spanish, Italian, Chinese
  (Simplified), Polish, Portuguese (Brazil), Swedish and Russian. New `GET /api/lang`,
  `GET /api/lang/server-default`, `GET /api/lang/:code` and, for admins, `POST /api/lang/default`,
  `/api/lang/install` and `/api/lang/upload`; the per-user choice is the preference `lang`
  (see "Languages"), and the per-user 12/24-hour choice is the preference `clock`.

- Cameras can connect with Reolink's own protocol (Baichuan, TCP port 9000). New camera settings
  `connect` (`"rtsp"` default, `"baichuan"`, `"auto"`), `baichuan_port` and `baichuan_channel`
  (admins only, like `transport`; a PUT with another `connect` value is refused, and so is
  `"baichuan"`/`"auto"` on a battery camera). `GET /api/cameras` has `via` (`"RTSP"`,
  `"Baichuan"`, or `null` for a camera on the default setting) and, for admins, `via_note` (why
  Auto moved, or that the session is not AES-encrypted). The camera report has a `baichuan`
  part. Auto is Baichuan first, RTSP as the backup. `POST /api/discover/autologin` suggests
  `"connect": "auto"` for a single-channel Reolink that answers on port 9000.
- RTSP: a refused sign-in (401 after the digest/basic answer, or 403) is not asked again until
  the camera's settings are saved; `last_error` says so. Timeouts, refused connections and 5xx
  still retry as before.

- The built-in AI runs on Intel graphics on 64-bit Linux (OpenVINO; an NVIDIA card is still
  preferred). `GET /api/settings` `ai_status.gpus` lists Intel cards too; each card has `api`
  (`"CUDA"`, `"OpenVINO"`, `"DirectML"` or `"Core ML"`). New `ai_status.running_api` (what the card
  the AI runs on is used with, `null` on the processor) and `ai_status.auto_gpu` (the card
  "Automatic" picks, `null` when there is none).
- A graphics card that does not answer an AI check in time (20 times its usual time, 2 to 10
  seconds) moves the built-in AI to the processor for 5 minutes (`ai_status.gpu_note` says so);
  the check is done again on the processor. If that check has not come back by then, or on any
  OpenVINO error, the AI stays on the processor until AmberSight restarts: `GET /api/health` then
  warns (problem key
  `ai-card`: "the Intel graphics card stopped responding to the AI; using the processor until
  AmberSight restarts") and `ai_status.gpu_note` says the same. An AI review check that failed
  that way has `error` "the graphics card stopped responding (OpenVINO)" or "the graphics card
  gave an error (OpenVINO)".
- MQTT: retained command messages are ignored (overlay values excepted). The arm state is kept across restarts by the server itself (it used to come back only from a retained `shield/set`), and `<prefix>/shield/state` is published retained as before. A profile with an arm setting does not change it at start when that profile was also the active one when AmberSight stopped (a disarm or a running arm delay stays); it sets it when the schedule moved to it while AmberSight was stopped.
- Camera controls: `GET`/`POST /api/cameras/:id/controls` (a camera's spotlight, siren, infrared
  lights and status light; Reolink so far). See "Camera controls".
- Operator rights `lights` (on by default) and `siren` (off by default); both in `GET /api/whoami`
  `perms` (`siren` is `false` with a device token).
- `GET /api/cameras`: `controls` per camera (`null`, or `{light, brightness, siren, light_on,
  forced_until_ms, siren_until_ms, battery}` as last known; it asks the camera nothing) and, for
  admins, `controls_cfg` (the camera's `controls` settings).
- Camera controls over Reolink port 9000 (`scheme = "baichuan"`, or the camera's `connect`
  setting): `via` and `light_unswitched` in `GET /api/cameras/:id/controls`.
- Camera settings: `controls` (`kind`, `http_port`, `scheme` (`https`, `http`, `baichuan`), and the actions next to alerts:
  `light_on_detect`, `light_minutes`, `light_night_only`, `siren_on_detect`, `siren_seconds`,
  `siren_cooldown_minutes`, `siren_night_only`, `labels`).
- MQTT: `<prefix>/<cam>/light/...` and (opt-in `alerts.mqtt_siren`, which takes the admin's own
  password to turn on) `<prefix>/<cam>/siren/...`, with Home Assistant `light` and `siren` entities.
- Apple Home (HomeKit), off by default (tested with an iPhone and a HomePod mini hub): cameras with
  live video, a motion sensor and snapshots, each its own accessory or behind one bridge. New
  admin `GET` / `PUT /api/homekit`, `POST /api/homekit/pairing` (the pairing window: Apple
  devices can pair only for 5 minutes after an admin opens it), `POST /api/homekit/unpair` and
  `POST /api/homekit/reset` (see
  [Apple Home (HomeKit)](#apple-home-homekit-admin)); not for device tokens. New camera setting
  `homekit` (`GET /api/cameras` shows it to admins; `PUT /api/cameras/:id`), and a new
  `[homekit]` section in the settings file (`enabled`, `port` (default 51830), `bind`,
  `cameras` (`"standalone"` or `"bridged"`), `name`).

**New in 0.11.3**

- `GET /api/health`: may warn that curl is missing while alerts (webhook, Telegram, ntfy,
  Pushover, Home Assistant, picture posts) or the AI server option are set up (problem key
  `curl`). The Docker images, .deb and .rpm now include curl.

**New in 0.11.2**

- AmberSight no longer makes its own privacy masks; use the camera's own (Reolink, Dahua/Amcrest
  and Hikvision cameras have one). At upgrade each camera's `privacy_masks` were moved into
  `ignore_zones` (motion there still does not count) and, as 4-corner polygons, into
  `alert_ignore_polys` (objects there are still detected and searchable, but ordinary object
  alerts there are not sent). Masks with no size are dropped and the rest cut to the picture
  (0 to 1); a camera whose masks all hid nothing is only cleaned. Each list is filled on its own
  while it has room (32 `ignore_zones`, 12 `alert_ignore_polys`, so the camera keeps saving); a
  mask already in one list only needs the other. The Status note says how many masks had no room
  in each. `mask_mode` was cleared, and `overlay: true` on such a camera was set to `false` (the
  text is drawn on screen instead). Every camera with masks and `share: true` got
  `share: false`, whether or not sharing without the masks was confirmed in 0.11.1: its picture
  now includes what the masks hid, so turn `share` back on to share it. Linked servers and RTSP
  shares now get the full picture. Status has a note naming those cameras for 90 days.
- `GET /api/cameras` no longer has `privacy_masks`, `mask_mode` or `mask_rev`. Saving a camera
  (add or change) with a non-empty `privacy_masks` is **400**: `{"error": "Privacy masks:
  AmberSight no longer makes its own. Use the camera's privacy mask (Reolink, Dahua/Amcrest and
  Hikvision cameras have one): the area never leaves the camera. An ignore zone keeps motion
  there from counting"}`. `mask_mode` sent alone is ignored.
- `draws=masks` is accepted and ignored on every endpoint (apps that still send it keep
  working), and so is the `m=` mask revision on picture addresses.
- `GET /api/live/:id/info` has no `masked_needs_draw`; `main` and `sub` are no longer `null` for
  a camera that had masks; `/ws` and `/stream` no longer answer **409** for one.
- Playback (normal, fast and reverse), clips, `/api/playback/picture`, downloads, exports and
  event copies to a folder no longer burn masks or force a conversion for masks. Text is
  unchanged: `burn_text=1`, the subtitle track, `overlay: true` burning text into recordings, and
  text in snapshots, event pictures and time-lapses.
- RTSP sharing no longer needs a confirmation: `share_unmasked` (and `unmasked` in
  `PUT /api/restream`) is gone, and ignored when an app sends it. Older config files with
  `privacy_masks`, `mask_mode`, `share_unmasked` or `share_unmasked_rev` still load.
- A camera with burned-in text only (`overlay: true`, no masks) and `share: true`, held back in
  0.11.1 until sharing was confirmed, now shares: burned-in text hides nothing.
- `/link/cameras` no longer carries `privacy_masks` or `mask_mode`.
- Also gone: `masked`, `unmasked_ok` and `waiting` in `GET /api/restream`; `masks_old` in the
  time-lapse list (and its **409**); the `x-as-masked` header and the `masks` value of `why`;
  `privacy_masks` and `mask_mode` in the camera report.

**New in 0.11.1**

- Text on the picture: downloads (`download=1`, `/api/export`) carry a wall-clock subtitle track
  (`mov_text`; `tx3g` on a download assembled without conversion; none on a saved clip file sent
  unchanged); `burn_text=1` on `/api/playback?download=1` and `/api/clips/:id?download=1` draws the
  text in too. `/api/clips/:id` sends `x-clip-start-ms`. A camera with `overlay: true` and no
  privacy masks is set to `false` once (the text is drawn instead) and listed in a Status note. The
  web app draws `overlay_text` over playback too, with the recording's own time. 0.11.1 also had
  two privacy mask levels; they were removed in 0.11.2 (above).
- AI review (`GET /api/events/:id/ai`, also `POST .../ai/recheck`): a failed check's `error` is one
  plain line, with the longer text in `error_detail`; file paths are cut to the file name and
  `hostname=` parts taken out, older reviews included.
- Hardware decoding: a server-wide preference, settings section `hwdecode` (`{"prefer": "auto" |
  "nvidia" | "intel" | "off"}`, in `GET`/`POST /api/settings`), applied without a restart. Auto
  now uses NVIDIA NVDEC (camera `hwaccel` `"cuda"`, now also tested at start) and Intel Quick Sync
  on Gen12+ Intel, on Linux and (NVDEC) Windows. `GET /api/hwdecode` has `prefer`, `nvidia`,
  `order`, `nodes[].gen12` and `cameras`; `decode` (cameras, health) has `hw_setting`, and `gpu`
  says "NVIDIA (NVDEC)" or "Intel Quick Sync on ..." (was "Quick Sync on ..."). A way that fails
  while running is tried again by that camera after 15 minutes (longer each time, up to 4 hours);
  after a second failure in a row (no 30 minutes of good running in between) that camera leaves
  it until AmberSight restarts or `prefer` or `nvidia_min_free_mb` changes (the note says which).
  A failure because the card ran out of memory is only waited out, never given up for. The NVIDIA memory check covers "intel" as well as "auto".
- Battery cameras: events their card has that AmberSight missed are imported later. `GET
  /api/events` events carry `from_card: true` (absent otherwise). Camera settings
  `catch_up_from_card` (on by default for battery cameras) and `catch_up_every` (minutes, at least
  60; 0 = only after a start, a reconnect or a missed push); `GET /api/cameras` (admin, battery
  cameras only) has both as in effect plus `card_catchup_status` (`{state, text, last_check,
  last_import, last_imported, imported}`, times in epoch ms; `null` until the first look); `GET
  /api/health` cameras have `card_catchup`. An imported event older than 5 minutes sends no alert;
  its AI review's `alert.why` is `"from_card"`. Its recording files are named
  `<camera>-card-<ms>-rec-seg…` and count in `card_spans`. A battery camera behind a Reolink hub
  (Battery camera on, a hub channel) is caught up the same way from the hub's recordings: `GET
  /api/cameras` has `catch_up_source`: `"hub"` for it (`"card"` for a battery camera's own card).
- Cameras on the ffmpeg pipeline that record all the time: `GET /api/playback` (also fast,
  reverse and `/api/playback/picture`) and time-lapses now play their main-stream recordings.
  Before, those were only in `GET /api/recordings` spans and the calendar, so playback answered
  404 outside events (an event's clip file was played instead) and a time-lapse found "no
  recordings". Their recording files are now named `<camera>-<ms>-seg…` like the built-in
  reader's (`<camera>-<seconds>-seg…` before; such files keep their names and play the same).

- Signals: `POST /api/signals` takes an optional `"camera"` naming an existing camera the account
  may see (else **400** `no such camera`), and `GET /api/signals` lanes have `camera` and leave out
  lanes of cameras the account may not see. Accounts limited to some cameras may not move or set
  another camera's lane (**403**); past 200 signals a new one is **400** `too many signals (limit
  200); remove some first`. See [Signal lanes](#signal-lanes-apisignals).
- Camera report (`GET /api/cameras/:id/report`, admin): `camera.overlay`,
  `state.ffmpeg_reason` (why the camera is read by ffmpeg), `system.cpu_cores` and
  `system.process_limits` (Linux: cgroup `pids.max`/`pids.current`, `ulimit -u`). A camera that
  hits the system's process or thread limit says so in its note (`last_error`) in plain words.
- Recordings of cameras on the ffmpeg pipeline get a keyframe every 2 s (1 s for an odd segment
  length) instead of one per file. The folder sweep reads each camera folder in full about once a
  week (sooner after something to fix), with no API change.
- AI: a check that fails on the graphics card is done again after 1, 5 and 15 minutes; its AI
  review's checks get `late: true` and `alert.why` changes from `ai_failed` to the result. After
  three card errors in a row the AI runs on the processor for 5 minutes.
**New in 0.11.0**

- Display mode: `/display` is a full-screen page for a wall TV, a tablet or a spare monitor. New
  display sign-in, `POST /api/display/start`, `/wait`, `/lookup`, `/approve`, `/renew`, and
  `GET /api/display/sessions`, `POST /api/display/sessions/:id/sign-out`; see
  [Display sign-in](#display-sign-in-wall-tv-tablet-apidisplay). `GET /api/whoami` has
  `display`. Device tokens may use none of them. `GET /api/cameras` has `ai_active`: the AI
  checks this camera now (AI on, a detector, and on for the camera under the active profile).
- Timeline bookmarks: `GET`, `POST /api/bookmarks`, `PUT`, `DELETE /api/bookmarks/:id`. A moment
  with a note on one camera or all of this server's cameras; `keep: true` holds the recordings 2
  minutes either side back from automatic cleanup (a full drive deletes them last, with a system
  alert); at most 200 kept bookmarks, and only admins keep all-cameras ones. `GET /api/status` `storage.kept_bookmarks`. Operators with the `events` right add bookmarks and change or delete
  their own; admins any; device tokens read only. See
  [Timeline bookmarks](#timeline-bookmarks-apibookmarks).
- Filling gaps from a Reolink camera's SD card: camera setting `fill_from_card` (admin, off by
  default). New admin `GET /api/cameras/:id/card-fill` → `{offered, why?, card_mb?, stream?}`;
  `GET /api/cameras` (admin) has `card_fill_status`; `GET /api/recordings` has `card_spans`
  (stretches that came from the card); `GET /api/health` cameras have `card_fill`.
- Battery cameras: camera setting `uid` (admin; hidden from other roles like `username`). A `uid`
  in a `baichuan://…?uid=` address is used when the setting is empty, and `GET /api/cameras`
  (admin) shows the one in use. A battery camera's motion message now starts an event whatever
  `trigger` says.
- `GET /api/status` has `checking_recordings`: true while the start-up check of the recordings
  runs (playback may be slow until it is done).
- `POST /api/discover/autologin`: a camera whose ONVIF refuses the login is tried by its
  Dahua-style video stream when it answers like a Dahua-style camera; such a camera comes back
  signed in with stream addresses, no `onvif_port`, and a `note`.
- Updating: `ambersight update` asks first on a terminal (`--yes` skips it). When an update
  changes the database, a copy is saved in the data folder's `backups/pre-upgrade-v<old>-<time>/`
  first (if there is room; the two newest are kept). The database is now version 30.

**New in 0.10.3**

- `GET /api/health`: a missing sub stream and a recording re-encoded on the processor by the
  camera's own settings are `notes` now, not `warnings`, so `ok` stays true; new `note_fixes`
  (`{"note", "camera", "kind"}`). New camera setting `no_sub_ok`.
- The web app's camera form now enters a network camera's address in parts (address, port,
  protocol, user, password, main and sub stream paths). The API is unchanged: `url` and `sub_url`
  are still full addresses, and `username` / `password` stay separate fields.
- New `GET /api/cameras/:id/report` (admin, not for device tokens): the camera report, a text file
  with a JSON section for bug reports. See [the camera report](#get-apicamerasidreport-admin).
- Log lines and error texts now also hide `user=`, `username=` and `usr=` values in addresses (they
  read `user=***`).
- Hardware decoding for motion detection: camera setting `hwaccel` (Auto by default: VAAPI on a graphics card that passed a test decode at start, Linux only; `"off"`; `"vaapi[:device]"`; `"qsv[:device]"`). `GET /api/cameras` (admin) has `decode`; `GET /api/health` has `notes`, `cameras[].decode` and `cameras[].ffmpeg`, and notes a large main stream decoded on the processor for want of a sub stream (`note_fixes` kind `substream`; camera setting `no_sub_ok: true` turns the note off for a camera that has one stream). New admin `GET /api/hwdecode` and `POST /api/cameras/:id/sub-suggest`.

- Camera setting `transport` (`"auto"`, `"tcp"`, `"udp"`; `GET`/`PUT /api/cameras`, admin): RTSP over TCP or UDP. Auto uses TCP and asks a camera that answers 461 Unsupported Transport again over UDP (both the built-in reader and ffmpeg), so UDP-only cameras work.
- `GET /api/cameras` (admin) `ffmpeg_why` and `GET /api/health` `cameras[].ffmpeg_why`: why a camera is read by ffmpeg, with the setting to change.
- The ffmpeg pipeline re-encodes the full-size recording on a hardware encoder (NVENC, Quick Sync, VAAPI, ... that passed the start-up test encode, within `[transcode] max_hardware`) with decoding on the same card, and falls back to libx264. `decode.reencode`, `reencode_hw`, `encoder`, `encoder_note`. `GET /api/health`: a `notes` line per camera re-encoded on the processor by its own settings ("recordings are re-encoded to burn in the text ...", `note_fixes` kind `settings`) or on a hardware encoder; a warning only when a camera that fell back to ffmpeg by itself re-encodes on the processor.
- The ffmpeg pipeline decodes a camera's sub stream for motion when it has one (`decode.stream` = `"sub"`; ffmpeg processes `motion decoder (sub stream)` and `recorder (main stream)`), using the camera's `hwaccel`.
- `GET /api/stats` `cameras[].kbps`: measured from the continuous recording on the ffmpeg pipeline, and `null` (not 0) when it cannot be measured.
- `POST /api/cameras` and `PUT /api/cameras/:id` check the addresses: `url` needs a scheme (`rtsp://`, `http://`, ... or a local device), and `sub_url` must start with `rtsp://`, `rtsps://`, `http://`, `https://` or `rtmp://` and name a host (400 "Sub stream URL must start with rtsp:// ..."). A sub stream address already saved that cannot be opened is left out at run time: motion uses the main stream, the camera stays on the built-in reader, and `GET /api/health` `notes` says so.
- ffmpeg older than 5 (where `-timeout` on RTSP means "listen"): AmberSight uses `-stimeout` for it, and `GET /api/health` `notes` has "ffmpeg 4.x is old; some cameras may not work. Install ffmpeg 5 or newer."
- Camera report: a password or user name shorter than 6 characters is removed from addresses and key=value pairs only, and the report's header says so (JSON `scrub_note`); review such a report before sharing it. Cameras behind a hub or NVR get no extra DESCRIBE or ffmpeg probe: the running session's SDP is shown, or the parts say "skipped for hub cameras".

**New in 0.10.2**

- `GET /api/playback` falls back to an event's saved clip where only ffmpeg motion-only recordings exist (they are indexed but not played directly): the answer is the clip, with `x-clip-event: 1` and its own `x-clip-start-ms` / `x-clip-end-ms`. Fast playback, reverse, `caps` and `info=1` have no fallback there (404); apps use `/api/clips/<event id>` for those spans. See `GET /api/playback`.
- `download=1` answered by an event clip that shows less than half of the range is refused (404 with the reason as text). Add `check=1` to ask first: `204` when the download would work; nothing is made or converted.
- `GET /api/health`: a recording folder that can't be written is a problem `unwritable:<folder>` ("Folder X is not writable by AmberSight", or "… is on a read-only file system") with a warning that names the path and, where it applies, the user AmberSight runs as. ffmpeg-capture cameras also show it as their `last_error`.
- `last_error` of network cameras on ffmpeg capture gives ffmpeg's cause line (for example `Permission denied`, `401 Unauthorized`) rather than its generic last line.
- `GET /api/status` `storage.indexed_bytes`: the size of all indexed recordings.
- `GET /api/digests/latest?quiet=1` answers `204` when no summary has been made yet.
- Docker: an empty, root-owned `/recordings` (or folder in `RECORDINGS_DIRS`, colon separated) is handed to `PUID:PGID` on start; a folder with files is never re-owned.

**New in 0.10.1**

- Docker images are published per release: `ghcr.io/huskerminion/ambersight:<version>` and `:latest` (amd64, arm64), `:<version>-cuda` and `:cuda`.
- Network cameras on ffmpeg capture log why the stream ended (`stream ended (ffmpeg: …)`), with credentials removed.

**New in 0.10.0**

- Alert search is documented and open to device tokens with the `viewer` scope: `GET /api/smart/search` and `GET /api/smart/pic/:pic`. New `cameras=` (exact names, comma separated; names the account may not see are left out). Each result has `start_ms` (the event's start) and `camera_id`. 503 says when smart search is off. whoami feature `alert_search`. See "Alert search" in section 5.
- `GET /api/playback?download=1&caps=…`: a download made to fit the device (the codec and size playback would pick, captions burned in, one encode); 2 at a time, 503 with `Retry-After` past that. Without `caps`, or when the recording fits, the same download as before. whoami feature `fit_download`. See [Downloads that fit the device](#downloads-that-fit-the-device).
- `GET /api/cameras`: new `battery` (`{"percent", "charging", "at_ms"}` or `null`) for battery cameras. whoami feature `battery`.
- Docs: zone tags are found only by tag words (`objects=loitering`, `object=loitering: Gate`), not by the zone name alone; the filmstrip's limits (`n` 1–240, `w` 64–320, `step` 1 s–2 h, 2 at a time, 503 with `Retry-After: 2`).
- Per-account snooze: `POST /api/me/snooze {"camera", "minutes"}` (1–1440, `0` clears) and
  `GET /api/me/snooze`. Mutes that account's browser and app push notifications of one camera;
  other accounts and the server-wide channels are not affected. Every role, for the cameras it
  can see (others **404**); device tokens with the viewer scope too. Kept across restarts. whoami
  feature `snooze`. See [Snooze a camera for yourself](#snooze-a-camera-for-yourself-apimesnooze).
- Push `actions` list what the device's account may do: `snooze` for everyone, `pause` for admins
  and operators with `arm` (before, operators with `arm` could pause but were not offered the
  button), `ok` ("Mark OK", `POST /api/events/:id/review {"verdict":"ok"}`) for admins and
  operators with `events`. The browser payload carries the same `actions` and `event_id`; the web
  app's notifications show snooze and Mark OK too. In that order: snooze, ok, pause.
- Demo sign-in: `[server] demo_user` names an enabled viewer; `POST /api/demo/signin` (no body,
  no password) signs visitors in to it for 24 hours. whoami `demo` (offered) and `demo_account`
  (this caller is the demo account), feature `demo`. The demo account cannot change its account,
  get notifications, report presence, send signals, open linked servers, export, make fitted
  downloads, wake cameras or change prefs (**403**), and its video is never converted. It is
  reached only through demo sign-in (no password, Basic, token or pairing), and a change of the
  demo account ends its sessions. Demo sessions live in memory only (a restart ends them); the
  account gets no push and its phones never count for presence. See [Demo sign-in](#demo-sign-in-post-apidemosignin).
- `POST /api/cameras/:id/wake`: once per camera every 10 s per account, else **429**.
- Converted answers (`caps`) that stop before their end (ffmpeg failed or was stopped, or the
  recording could not be read) end with an error instead of looking complete. A fitted download
  takes at most three times its length plus a minute; one read more slowly is ended. Captions
  that cannot be drawn (no font) are left out instead of failing the download.
- Snoozes follow a renamed camera, and go with a removed one.
- Docs: reviewing events is for admins and operators with `events`, and pausing for admins and
  operators with `arm` (the reference table said admins only).

**New in 0.9.1**

- Converted (`caps`) clips and playback and `Range`: with no copy kept, a Range from further in
  is **416** (0.9.0 sent the untouched file's bytes there). A short-lived copy of each converted
  answer is kept on disk, and a Range is answered from it (**206**); `bytes=0-1` and `bytes=0-N`
  start the conversion and are answered from the copy. Answers from the copy send
  `Accept-Ranges: bytes`, answers streamed without one `Accept-Ranges: none`. Recordings that may
  still grow are not kept. See [Best quality on every device](#best-quality-on-every-device-caps).
- New `[transcode]` settings `cache_seconds`, `cache_entry_mb`, `cache_total_mb`.
- Converted clips and playback carry their length in the MP4 header (mvhd, tkhd, mdhd and a
  new mvex/mehd; ffmpeg's streamed header said 0, so ExoPlayer showed a 1 ms video), and no
  longer end with an `mfra` box. whoami feature `fit_recordings`.
- G.711 camera audio (served as FLAC): cameras whose RTP clock matches their audio are timed by
  their clock, as before, so silence and lost packets keep their place. Cameras whose clock does
  not match their audio (some step 600 for 320 samples, which made audio 1.875 times too long)
  are timed by their samples, and keep only clear gaps (a step of more than 8 times a packet).
  Recordings made before, where a fragment's samples last less than they hold or over 1.1
  times as long in all, are served with each FLAC sample lasting the samples it holds, in clips,
  playback and exports; real gaps (over half a second) stay, and fragments that last about what
  they hold (lost packets kept) are left as they are.
- Decoding on the graphics card that failed where software decoding with the same encoder then
  worked is remembered for an hour per encoder, card, source codec and bit depth (live and
  recordings), so the next start goes straight to software decoding.

**New in 0.9.0**

- `caps` (what the player can decode) on `GET /api/live/:id/stream`, `GET /api/live/:id/info`,
  `GET /api/playback` and `GET /api/clips/:id`: untouched when the stream fits, else transcoded on
  the server's video encoder (or in software, limited) to the largest size that fits. Info fields
  `codec`, `width`, `height`, `fps`, `transcoded`, `bitrate_kbps`, `source`, `encoder`, `why`;
  `start` and `info=1` on playback and clips (`start_ms`, `duration_ms`, `media_start_ms`,
  `media_duration_ms`); `Range: bytes=0-0` and `HEAD` answer headers only (with `x-clip-*` when
  transcoded) and never start a transcode; `X-AS-*` headers; `[transcode]` settings;
  `GET /api/connections` `transcodes` (admin). See "Best quality on every device" in section 4.
  `GET /api/whoami` `features` (e.g. `["caps", "operator", "event_copy"]`, also before sign-in).
- Event clips saved to a folder: camera settings `copy_events_to`, `copy_events_keep_days`,
  `copy_events_only_confirmed` (the old name `copy_events_only_alerts` is still read);
  `copy_events_status` in `GET /api/cameras` (admins); new admin `POST /api/event-copy/test`; health
  problem key `copy:<camera>`. See section 6.
- Gaps filled from the camera's card: camera setting `fill_from_card` (admin only, Reolink cameras
  with a card); `card_fill_status` in `GET /api/cameras` (admins); admin `GET /api/cameras/:id/card-fill`
  -> `{offered, why?, card_mb?, stream?}`; `GET /api/recordings` adds `card_spans` (the parts of
  `spans` that came from the card); `GET /api/health` cameras carry `card_fill`. Recording files
  from the card are named `<camera>-card-<ms>-seg…`.
- Operator accounts: a third role between viewer and admin. `GET /api/whoami` adds `role` and `perms`
  (`admin` stays `false` for operators); `GET /api/me/account` adds `role`. Operators may use PTZ,
  talk and manual clips, arm and profiles, notification pauses, keep and review events, and a
  camera's detection and alert fields in `PUT /api/cameras/:id`, as far as their rights go and only
  on their cameras. See "Roles and camera restrictions".
- `GET /api/users` adds `role` and `perms` per account; `POST /api/users` takes `"role": "viewer" |
  "operator" | "admin"` (or the old `admin`) and `"perms": {...}` (a right left out is on; a name
  that is not a right is **400**). Giving operator rights or more cameras takes the admin's own
  password, like making an admin. An admin made `"admin": false` with no `role` becomes a viewer.
- `GET /api/whoami` `perms` are what the session may do now (also `pause`), plus `limited`; the
  sign-in answers (`POST /api/login`, `/api/login/totp`, `/api/pair`) carry `role`, `perms` and
  `limited` too. Operators limited to some cameras cannot arm, disarm or switch profiles. New
  `GET /api/camera-defaults`.
- Camera settings have limits when saved (any account): at most 32 rectangles (inside the picture,
  not empty) or 32 polygons of each kind, 3 to 64 corners inside the picture, 32 alert zones, 64 AI
  objects, 20 sounds (each once); windows exactly `HH:MM-HH:MM`; `motion_algorithm` `objects` or
  `frame-diff`; `alert_priority` `low`, `normal`, `high` or `urgent`. A camera saved before keeps
  saving while those values stay unchanged.
- `POST /api/events/:id/protect` answers **503** when too many kept clips are waiting to be saved
  (nothing changes; try again later).
- Device tokens with the `"admin"` scope can be made by operators; they do what the operator may.

**New in 0.8.0**

- `[server] trusted_proxies`: requests from a listed reverse proxy are taken to come from the address it puts last in `X-Forwarded-For` (plain, with a port, or in brackets), and its `X-Forwarded-Proto: https` marks cookies `Secure`. Sign-in limits, `GET /api/me/account` `sessions` addresses, the audit log and new-device alerts then show each visitor rather than the proxy.
- `[ai] gpu_memory_mb` and the GPU on Linux (NVIDIA, CUDA 13) and Apple silicon: `GET /api/settings` `ai_status.gpu_note` says why the AI is not on the card (or `null`), and `ai_status.gpus` now lists NVIDIA cards on Linux and the Apple chip on Macs.
- New admin `GET /api/storage/missing`, `POST /api/storage/missing/scan` and `POST /api/storage/missing/apply`: find and remove recordings whose files are gone. An event whose video was all in them keeps its row with `clip: null`. See section 6.

**Since 0.6.0**

- New `GET /api/recordings/days?starts=&end=[&cameras=]` (device tokens may use it): which days hold recordings and alerts, for a calendar. See "Which days have recordings" under section 6.

**Since 0.5.0**

- **Remembered spots.** A fixed object that the AI keeps taking for a person (or a car parked between events) stops alerting after 3 events in one place; see "Remembered spots" under the AI review. AI review `summary.kind` can be `fixed_spot` (with `summary.best_spot`), and `review.checks[]` has `spot`. `GET /api/noisy` suggestions have `held_back`. New `GET /api/cameras/:id/spots` and `POST /api/cameras/:id/spots/forget` (admin).
- `POST /api/events/:id/review` with `"false_alarm"` and a `label` also remembers the event's boxes of that kind that sat still as a fixed spot for 30 days, and answers with `marked`. Without a label nothing is remembered.
- **The camera's own detection needs AI to agree.** With AI on, a person, vehicle or animal the camera reports confirms only when the AI sees that kind too (or cannot look). AI review `summary.kind` `camera_only`, `review.camera_unconfirmed`. Camera setting `ai_confirm_camera` (off unless set to `true`).
- `GET /api/ai/reviews` (admin) takes `kind`: only events with that `summary.kind` (or `noalert`, none that sent an alert) in `events`, looked for through the whole period rather than only the newest events, at most `list_limit` (300) of them. The answer has `list_limit` and `kind` (the kind used, or `null`). The `camera` object of `GET /api/events/:id/ai` has `confirm_camera` (the camera's `ai_confirm_camera` now). `GET /api/ai/model` `models[]` have `downloaded`. `GET /api/health` `cameras[]` have `last_error_at` (epoch seconds of `last_error`, or `null`).

**Since 0.3.0**

- **New device sign-in alerts and the list of signed-in devices.** A sign-in answer (`POST /api/login`, `/api/login/totp`, `/api/pair`) also sets a long-lived `as_device` cookie (HttpOnly, SameSite=Strict, about two years, Secure over TLS). It gives no access: it only lets the server say "this browser signed in to this account before". Keep your client's cookie jar if it has one; without it, each sign-in from a fresh jar is a new device and admins are told. `GET /api/me/account` has `sessions`, and `POST /api/me/sessions/:id/sign-out` and `POST /api/me/sessions/sign-out-others` sign devices out (session only; device tokens get 403). A password used directly in HTTP Basic or on RTSP is noted once per account and network (an IPv6 /64) without a cookie; behind a reverse proxy that is one network (unless the proxy is listed in `[server] trusted_proxies`). A client that signs in on every run, without sending `as_device` back, alerts admins every time: keep the cookie, or use a device token. Database schema 24; a build from before it still runs on the same database.
- **Doorbell presses, sounds and packages always notify**, whatever `alert_labels` and `alert_ignore_polys` say. `alert_labels` no longer silences a camera with AI off.
- AI review `alert.why` can be `paused`, `alert_window`, `alert_interval` or `alert_visit`, with `alert.sent` false; `summary.kind` is then `alerts_off`, and such events no longer count as sent in `GET /api/noisy` or `alerted`. Rows from before this keep what they say.
- `GET /api/noisy` is kept on the server for up to a minute. `GET /api/cameras/:id/onvif` is admin only. `GET /api/cameras/:id/netinfo` shows the maker and model with a port AmberSight found itself, and its `onvif_port` can be that port.
- `POST /api/discover/preview` with a saved login's username and a blank password uses the saved password, for a host that login signed in to through `POST /api/discover/autologin` in the last hour; for any other host it answers **403** and does not try the camera.
- Event push `actions` are `[]` on a viewer's devices. ONVIF stream addresses that are not rtsp, rtsps, http or https are dropped from `POST /api/discover/inspect` and `autologin`.
- `POST /api/settings`: everything is checked before a password is asked for or the old alert destinations are told, so a change that would be refused gets its refusal first.
- **Two-step codes.** `POST /api/login` can answer 200 with `{"totp_required": true, "ticket"}` and no cookie: finish at `POST /api/login/totp`. Check for it. The password of such an account no longer works in HTTP Basic or RTSP (401), and `/api/whoami` has `two_step_required`.
- **Some admin changes take the admin's own password**, in the same request (`my_password`, `my_code`): creating or promoting an admin and setting another account's password (`POST /api/users`), `POST /api/users/:name/two-step/off`, `POST /api/users/:name/pair` for an admin or two-step account, `POST /api/settings` changing a command or where or whether alerts arrive (including `alerts.link_url`, `alerts.system_alerts`, `alerts.system_alert_minutes`, `alerts.pushover_sound`, a server off `push.app_hosts`, and `digest` and `watchdog` settings that stop or delay delivery), `PUT /api/offsite` changing where backups go, `POST /api/links`, `POST /api/links/code`, and `PUT /api/links/:id` with `"signin": "all"`. **403** without them. See "Your account".
- **Password checks wait in line.** `POST /api/login`, a password in HTTP Basic, and `/api/whoami` with one can answer **503** `many sign-ins are being checked right now`: try again in a moment. It does not count as a wrong password. A Basic password checked in the last 5 minutes needs no check. RTSP answers 503 the same way.
- `POST /api/users` refuses your own password (400). `POST /api/clips/record` records an hour at most. `POST /api/login` can answer `"recovery_only": true`. `POST /api/login/totp` can take up to 20 seconds with a recovery code, and can answer **409** and **503**. New account names are limited (see "Changes that take the admin's own password").
- **Device tokens.** `Authorization: Bearer ast_…`, or as the password in Basic for RTSP (viewer scope only) and old clients. Per device, revocable, survive password changes. They may use only the listed routes, everything else is 403 `sign in with a password for this`, and that includes `/api/push/…` and `/api/presence`. `/api/whoami` has `by_token`. New `/api/me/account`, `/api/me/tokens`, `/api/me/two-step/…`, and for admins `/api/users/:name/tokens` and `/api/users/:name/two-step/off`. `POST /api/me/password` takes `code`. `GET /api/users` has `two_step` and `tokens`.
- Push payloads for events have `camera_id` and `actions` (a "Pause 1 h" button your app should show); see "Push notifications for apps".
- New camera field `alert_labels` ("Notify only for" objects).
- `GET /api/cameras/:id/netinfo` (admin): a camera's network details.
- `ptz` can turn true by itself: cameras with no `onvif_port` are searched for one. New `onvif_port` field, `GET /api/cameras/:id/onvif` and `POST /api/cameras/:id/onvif/find`.
- New camera field `alert_ignore_polys`; `GET /api/noisy`, `POST /api/noisy/:id/dismiss`; AI review `alert.why` and `summary.kind` can be `notify_area` or `notify_objects`; the morning summary has an optional `notes` list.

- `POST /api/discover/preview {url, sub_url?, username, password}` (admin): one JPEG frame from a camera that has not been added, RTSP addresses only.
- Accounts can be disabled: `POST /api/users {"username", "disabled": true}` (admin; `GET /api/users` lists `disabled`). A disabled account gets 401 everywhere, its sessions and sign-in codes end, running video stops within seconds, and it can only be enabled by an admin. Your app should treat 401 as "signed out". Any change to an account (password, role, cameras) also ends video that account has open: reconnect after it.
- A linked server's sign-in does not reach an account that is an admin here unless an admin set that link to `"signin": "all"` (default `"viewers"`): `/api/links/:id/open` then returns the address without a sign-in code. `GET /api/whoami` with a wrong Basic password now counts toward the lockout and answers 429 while locked.
- Recording folders in `GET/POST /api/settings` `storage.folders[]` have an optional `private` (true, false, or absent = never touched): only administrators and AmberSight can open the folder. It is applied in the background after the save. `GET /api/storage/privacy` (admin) returns `folders[]` with the real `state` of each (`private`, `open`, `applying`, `failed`, `refused`, `unsupported`, `missing`) and a `detail` for all but the first two; `program` and `data` are read-only lines for the program folder and the data folder, `{path, state, detail}`, where `state` can also be `skipped` (left alone, e.g. a program folder shared with other programs) or `na` (the program folder on Linux and macOS); `?path=` adds a `probe` for a folder not saved yet (`exists`, `empty`, `default_private`, `state`, `detail`). A folder added without `private` gets true when it is new or empty and false when it already holds files. Turning it off needs no password.
- `GET /api/storage/plan` is served from a one-minute cache (`age_seconds` says how old); add `?force=true` to recalculate. `GET /api/ai/reviews`: each camera's `total` and `alerted` now count the whole period; `sampled` is how many of its newest events (at most `per_camera_limit`) the other counts come from.
- Saving only notification settings of a camera (`alert_labels`, `alert_ignore_polys`, `alert_interval`, `alert_schedule`, `alert_channels`, `alert_priority`, groups) no longer restarts its stream.

**2026-11-09**

- `GET /api/health`: new `short` (a few words per warning) and `cameras[].last_error_plain`; warnings no longer contain stream addresses or the watchdog's technical wording.
- `GET /api/storage/plan`: new top-level `days_kept` (days kept counting each capped folder together with the archive it moves old recordings to, limited by `retention_days`) and `folders[].days_total` (that figure for one folder, with no retention limit).
- `GET /api/playback`, `/api/filmstrip`, `/api/playback/picture`: new `quiet=1` (nothing recorded answers `204` with `x-none: 1`, not `404`).
- Settings JSON no longer prints 32-bit numbers with extra digits (`ai.min_score` is `0.7`, not `0.699999988079071`; also `ai_min_score`, `audio_margin_db`, `audio_min_db`, faces `match_score`, plates `min_confidence`).
- A recording folder with no `private` value whose folder is closed by hand is opened again when `private` is set to `false`; one that is open is left as it is.
- `GET /api/ai/reviews`: answered from a small summary table (filled in the background after an upgrade); the same fields as before.

**0.2.1 (clips after an ffmpeg fallback)**

- `GET /api/clips/{id}` now has a clip for events a camera recorded through ffmpeg. When the requested stream's recordings cannot be used, the clip comes from the other stream, so its resolution (and whether it has audio) can differ from the usual one.

**2026-11-07 (review fixes)**

- AI review `alert.why` can be `quiet_rule` (and `summary.kind` `quiet_rule`) when a quiet alert rule drops a held alert.
- Camera rename/removal updates `alert_rules[].cameras` and `lpr.cameras`.
- `object` filters no longer match names inside rule, zone and plate labels; MQTT `objects` replaces commas inside a label with a space.

**2026-11-07 (clip ranges)**

- `GET /api/clips/:id` and recorded-video downloads: an open-ended `Range: bytes=N-` now answers
  with the whole rest of the clip instead of at most 8 MB. Android's ExoPlayer read only the
  first 8 MB of an assembled clip and failed with "Source error" on longer clips.

**2026-11-07 (follow, alert rules)**

- New `GET /api/smart/follow` (viewer, their cameras): the same person or vehicle on other cameras around an event, as a time-ordered path with scores.
- New `/api/alert-rules` (admin): rules in plain words with test preview, quiet rules; events get `rule: <name>` / `quiet: <name>` in `objects`. New `alert_rules` list in the settings file.

**2026-11-07 (sharing streams)**

- New RTSP server for other apps (Home Assistant, Scrypted, VLC, other NVRs): `rtsp://host:8554/<camera>[/sub]`, H.264/H.265 passed through, AAC audio, TCP interleaved, HTTP Basic with AmberSight accounts (see "Sharing streams with other apps"). Off by default: `[restream] enabled`, `port`, and `share = true` per camera.
- New `GET` / `PUT /api/restream` (admin) for the settings and state. `/restream` is admin-only like `/settings`.

**2026-11-07 (alert zones)**

- `GET /api/cameras`: new `named_zones` (loitering areas and crossing lines) and
  `zones_occupied`. Saving a camera accepts `named_zones` (checked: names, points, direction,
  seconds, labels, window). New `[ai]` settings `zone_interval_ms` and `zone_hold_seconds`.
- Zone events are normal events tagged `loitering: <name>` or `crossed: <name> (in|out)`.
- MQTT: `<prefix>/<cam>/zone/<zone>` and `/zone` (events) and `<prefix>/<cam>/zone/<zone>/state`
  (areas); Home Assistant discovery adds an occupancy sensor per area and an event entity per line.

**2026-11-07 (license plates)**

- New license plate reading (off by default; per camera): events with a vehicle get plate
  labels in `objects` (`plate ABC123 (Mom's car)`, `unknown plate XYZ789`), and the readings
  are in new `GET /api/plates`, `/api/plates/recent`, `/api/plates/:id/img` and
  `/api/plates/known` (admin; the other plate reads are for viewers, limited to their cameras); admins manage known plates and the
  `lpr` settings section. MQTT adds `<prefix>/<cam>/plates`, `/plate`, `<prefix>/plates`,
  `<prefix>/plates/event` and Home Assistant entities "Last plate" and "Plate".

**2026-11-07 (stranger alerts, morning summary)**

- New camera setting `strangers` (only alert for unknown faces / plates, optional hours, optional
  first-time-seen); alert titles "Unknown person at ..." / "Unknown car ABC123 in ...".
  `GET /api/events/:id/ai` can answer `known_only`.
- New morning summary: settings section `digest`, `GET /api/digest/preview`,
  `POST /api/digest/send`, `GET /api/digests`, `GET /api/digests/:id`. Push `url` of a summary is
  `/#digest?id=N`. Database schema 20.

**2026-11-07 (tamper detection, unusual activity)**

- New camera tamper detection: settings `tamper` per camera, `GET /api/cameras/:id/tamper`,
  `POST /api/cameras/:id/tamper/reference`, reference and alert pictures, MQTT
  `<prefix>/<cam>/tamper` and a Home Assistant sensor. Alerts go through the camera's usual
  notification services.
- New unusual-activity flagging: settings `unusual` per camera,
  `GET /api/cameras/:id/unusual`, `POST /api/cameras/:id/unusual/refresh`. Out-of-pattern events
  get the label `unusual` (filter with `object=unusual`) and "Unusual: ..." notification text.

**2026-11-06 (HTTPS settings)**

- `GET /api/settings`: the `server` section adds `tls_names`, `tls_cert`, `tls_key`, `running`
  (`tls`, `mode`), `restart_needed` and `restarts_itself`. `POST /api/settings` accepts
  `server` with `tls`, `tls_names`, `tls_cert`, `tls_key` (admin; checked, see "Turning HTTPS
  on or off"). `restart_needed` in the answer is now `true`/`false` (was an always-empty list).
- New `POST /api/system/restart` (admin): restarts AmberSight when it runs as a service; 409
  otherwise, and 409 while an update is being installed.
- The `as_session` cookie's `Secure` flag (sign-in, QR sign-in and sign-out) follows whether the
  request came over HTTPS, not the saved `tls` setting.
- Own certificate files: regular files of at most 1 MB; unreadable at start, the private CA is
  used instead (`note` in `GET /api/tls`, `running.note` in the settings). Turning HTTPS on with
  the private CA checks `<data_dir>/tls` first. Settings `server` adds `linked_servers` and
  `paired_helpers`; saving own certificate files with either warns (`warning`).
- Plain HTTP to an HTTPS server now gets a 307 (temporary) redirect instead of 308.

**2026-11-06**

- Push notifications for Android apps through UnifiedPush: `POST /api/push/subscribe` takes
  `"kind": "app"` and `"device"`; apps get their own JSON message (`v`, `type`, `camera`,
  `event_id`, `labels`, `at_ms`, `thumb`, ...); `GET /api/push/devices` adds `kind`, `server`
  and `allowed`; `GET /api/push/key` documented for apps. New setting `[push] app_hosts`
  (default `["ntfy.sh"]`): the push servers apps may use. An endpoint registered to another
  account gets 409 for non-admins; `POST /api/push/test` at most every 10 s per account (429);
  device names may not hold invisible characters; a self-hosted push server removes a device
  only on 410.
- New presence (geofencing): `POST /api/presence` (any signed-in account), `GET /api/presence`,
  `DELETE /api/presence/:device_id`; `[presence]` settings; MQTT `<prefix>/presence/state` and
  the Home Assistant binary sensor "Someone home".
- Arming, disarming and profile changes from the web page, the API, MQTT, the schedule and
  presence are now in the audit log, with who did it (`(presence)`, `(mqtt)`, `(schedule)`,
  `(startup)` or the account).
- Presence: `[presence] accounts` limits which accounts' phones count (others get 403); the
  last known home/away state is kept through unknown spells and restarts; `counted` on each
  phone; phones silent for 30 days are removed. New account names cannot start with `(`.

**2026-11-03**

- `GET /api/cameras`: new `ai_last`, `motion_enabled`, `zone_polys`, `ignore_polys`.
- `GET /api/events`: new fields `review` and `reviewed_at`; new filters `cameras`, `protect`,
  `objects`, `review`, `ids`.
- New `POST /api/events/:id/review` (admin).
- `GET /api/export`: same new filters, and `ids=` (up to 200 events).
- `GET /api/stats`: new `ai`, `net`, `gpu` and `history_1h`; per camera `fps_in`, `cfg_fps`,
  `kbps`, `dropped_1m`, `reconnects`; per folder `free`, `total`, `tier`, `write_bps`.
- `GET /api/health`: may warn that AI object detection is stalled (problem key `ai`).
- `GET /api/timeline/events`: with `bucket`, package and face events are grouped separately.
