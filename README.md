# faiawooru (ファイアウォール)

A per-app firewall that lives in the tray / menu bar. Every app (system services included) can be cut off from
the network, and new apps are asked about the first time they try to connect.

- **Tray popup**, or the same view as a normal window (tray menu *Open in a window*, or the popup's expand button)
  with minimize / maximize / close: interface tabs (Ethernet, Wi-Fi, Tailscale, VPNs…), a 10-minute graph of the
  selected interface with the blocked attempts under it, and three tabs:
  - **Apps**: every app with network activity, with its icon, a 10-minute graph, its rate and everything it ever
    moved (kept across restarts). Search (Ctrl+F), filter (active / allowed / blocked) and sort by any column.
    Each app has one chip per zone (LAN, Tailnet, Internet) showing what happens there; a click cycles follow the
    zone → allow → block. Clicking an app opens its block / follow the zone / allow switch per zone and every
    destination it ever reached or tried (with its zone), each with block / follow the app / allow.
  - **Requests**: recent connections across all apps, with their zone (and host names when a DNS answer was seen). Search, filter
    (allowed / blocked / one process: click it) and sort by time, process, destination or status.
  - **Settings**: the zone modes; start at login; let blocked connections time out instead of failing at once
    (Linux).
- **Zone modes** (also in the title bar): per zone, what happens to apps without a rule there: *Allow* (the
  default: nothing is blocked, apps are only recorded), *Ask* (blocked, and a prompt asks about it) or *Block*.
- **Prompt window** when an app without a rule for a zone set to *Ask* tries to connect there. It says which zone
  the destination is in. Block or allow just that destination (the app stays undecided and is asked about again
  elsewhere), or set the app's rule per zone: block / follow the zone / allow for each, with *Block on {zone}* /
  *Allow on {zone}* for the asked zone. Deciding the asked zone answers the prompt; after changing only other zones,
  *Skip for now* reads *Continue*. Skip decides nothing more: the asked zone stays blocked and the app isn't asked
  about again until the backend restarts. The window stays on top and takes the focus for each new prompt.

### Rules

Every destination falls in one zone:

| zone | addresses |
|---|---|
| **Tailnet** | Tailscale's 100.64.0.0/10 and fd7a:115c:a1e0::/48, while a Tailscale adapter is up (otherwise they count as Internet) |
| **LAN** | private, link-local, multicast and broadcast addresses, fc00::/7, fe80::/10, ff00::/8 |
| **Internet** | everything else |

Loopback is always allowed. A connection is decided by, in order: a destination rule (allow / block a host name,
which covers its subdomains, or an address); the app's rule for the zone (*allow* or *block*); the zone's mode.
Traffic through a Tailscale exit node goes to internet addresses, so it counts as Internet.

Rules from before zones convert on load: *allow* / *block* apply to every zone, *local network only* becomes LAN and
Tailnet allowed, Internet blocked; *Ask & block* sets every zone to *Ask*. Host names are matched through
the DNS answers the backend sees, so an app doing its own DNS-over-HTTPS can't be matched by name, only by
address; and on Windows a name rule covers the addresses seen for it, so several sites behind one shared CDN address
share that rule for the app.

## Layout

| crate               | what                                                                                   |
|---------------------|----------------------------------------------------------------------------------------|
| `faiawooru-api`     | JSON types + blocking HTTP client for the backend API (endpoint table in `lib.rs`)     |
| `faiawooru-daemon`  | the privileged backend: firewall, traffic monitor, API on `127.0.0.1:47390`             |
| `faiawooru`         | the GPUI frontend (tray, popup, prompt); a client of the API like any other              |

The API is token-authenticated (`Authorization: Bearer …`, token in `%LOCALAPPDATA%\faiawooru\api-token` /
`~/.config/faiawooru/api-token`) and **loopback only for now**: the daemon binds 127.0.0.1 and also rejects any
non-loopback peer. Managing another machine later means relaxing that in `crates/faiawooru-daemon/src/server.rs`.

## Platforms

| | blocking | per-app traffic | host names | tray |
|---|---|---|---|---|
| **Windows** | WFP filters (outbound ALE connect, IPv4 + IPv6), service-aware for svchost; blocked connections fail at once | ETW Kernel-Network (TCP + UDP) | ETW DNS-Client | notification area |
| **Linux** | nftables → NFQUEUE, decided per new flow by owning process / systemd unit; refused at once (TCP reset / ICMP) or, with *time out*, dropped | sock_diag (TCP only) | DNS answers via NFQUEUE | StatusNotifierItem (KDE native) |
| **macOS** | content filter system extension in Faiawooru.app, asking the daemon over XPC per new flow; blocked connections fail at once | `nettop` | host names apps connected by | menu bar |

*Time out instead of refusing* isn't possible on Windows without a kernel driver: user-mode WFP filters can only
refuse a connection (`WSAEACCES`), not drop it silently.

### Start at login

The switch in Settings adds a login item for the frontend (Windows: the `Run` key; Linux: `~/.config/autostart`;
macOS: a LaunchAgent) and asks the backend to install its own: a scheduled task `faiawooru-daemon` run at logon
with the highest privileges (Windows; the frontend also uses it to start the backend without a UAC prompt), a
systemd unit `faiawooru-daemon.service` (Linux), or a LaunchDaemon (macOS).

## Safety: you can't get stuck offline

- **Windows**: every filter lives in a *dynamic* WFP session, so Windows deletes them the moment the daemon exits,
  crashes or is killed. Rebooting always clears everything.
- **Linux**: the NFQUEUE rule has `bypass`: with no daemon listening, packets pass. The table is deleted on exit.
- **macOS**: the filter extension lets everything through while no daemon is connected, and a flow the daemon
  doesn't answer within 3 seconds goes through too. `Faiawooru.app/Contents/MacOS/faiawooru-app --uninstall`
  removes the extension.
- **Undo scripts**: `faiawooru-undo.ps1` on the Desktop (Windows) and `scripts/undo-linux.sh`.
- Quitting from the tray offers *Close the window only (keep the firewall)* or *Quit and remove all firewall rules*.

Heads-up for *Ask* / *Block* on the Internet (or LAN, for a local resolver): DNS on Windows goes through the **DNS Client** service (`svchost · dnscache`), on
Linux usually through `systemd-resolved` and on macOS through `mDNSResponder`. Until those are allowed, apps can't even resolve names, so allow them
first when the prompts start.

## Build and run

```sh
cargo build            # builds faiawooru and faiawooru-daemon next to each other
cargo run -p faiawooru # starts the tray app; it starts the daemon with a UAC / polkit prompt
```

Blocking on macOS needs the app bundle: `scripts/macos-app.sh` builds `Faiawooru.app` (the two Rust binaries,
the `faiawooru-app` launcher and the content filter system extension, from `macos/`) and installs it to
`/Applications`. It needs Xcode signed in to the team in `macos/project.yml` and `xcodegen`; the first build
registers the App IDs `com.williambulin.faiawooru` and `com.williambulin.faiawooru.filter` and development
profiles for the Mac. Open the app once and allow the filter (System Settings → General → Login Items &
Extensions → Network Extensions, then the "filter network content" prompt). The daemon only talks to the extension
when it is signed by the same team as `com.williambulin.faiawooru-daemon`, so `cargo run` builds only monitor.

Linux needs `nftables` and a polkit agent (`pkexec`), plus GPUI's usual build deps (on Arch / CachyOS:
`sudo pacman -S --needed nftables libxkbcommon wayland vulkan-icd-loader fontconfig freetype2 pkgconf`).

### Working on the UI without admin rights

```sh
faiawooru-daemon --token-file <token> --dry-run   # API + interfaces only, no firewall
faiawooru-daemon --token-file <token> --demo      # same, plus made-up traffic and a prompt
FAIAWOORU_SHOW=1 cargo run -p faiawooru           # opens the popup at start and keeps it open
FAIAWOORU_WINDOW=1 cargo run -p faiawooru         # opens the window at start
FAIAWOORU_PORT=47391 cargo run -p faiawooru       # talks to a backend on another port, never starts one
```

Start the daemon first; when the frontend finds no backend it launches the real one (UAC / polkit prompt). `--demo`
keeps its rules and usage in a temporary folder unless `--state` is given, so it never touches the real ones; a demo
backend on another port (`--port 47391`) can run next to the real one.

State: `state.json` (zone modes, rules per zone, destination rules) and `usage.json` (lifetime usage and destinations per app) in
`%ProgramData%\faiawooru`, `/var/lib/faiawooru` or `/Library/Application Support/faiawooru`.

### CI and releases

Every push to `master` and every pull request builds the workspace on Windows, Linux and macOS
(`.github/workflows/ci.yml`; clippy runs too, its warnings don't fail the build). A release is a tag matching the
workspace version in `Cargo.toml`:

```sh
git tag v0.1.0 && git push origin v0.1.0
```

`.github/workflows/release.yml` then builds release binaries and publishes them on GitHub: a zip for Windows
(x86_64), tarballs for Linux (x86_64, with `undo-linux.sh`) and macOS (arm64), and `Faiawooru.app` signed with
Developer ID and notarized, in a disk image (`…-macos-arm64.dmg`, to drag to Applications), which anyone can run. The bare macOS binaries only monitor.
Re-running the workflow for a released tag replaces its files.

The app is only built once the signing secrets are set up, one time. They aren't specific to faiawooru: the same
certificate and key sign and notarize any of the team's apps.

1. **Certificate**: Xcode → Settings → Accounts → your team → Manage Certificates → + → *Developer ID
   Application* (only the Account Holder can; if Xcode refuses, make it in
   [Certificates](https://developer.apple.com/account/resources/certificates/add) from a signing request). Then
   Keychain Access → My Certificates → *Developer ID Application: …* → Export as `.p12`, with a password.
2. **Notarization key**: in [App Store Connect → Users and Access → Integrations](https://appstoreconnect.apple.com/access/integrations/api),
   a team key with the *Developer* role. Download the `.p8` once, and note its key ID and the issuer ID.
3. Store them as repository secrets (asks for the `.p12` password):

   ```sh
   scripts/macos-release-secrets.sh cert.p12 AuthKey_XXXX.p8 <key id> <issuer id>
   ```

The app's Developer ID provisioning profiles are in `macos/profiles`, one for `com.williambulin.faiawooru` and one
for `com.williambulin.faiawooru.filter`: they hold nothing secret (every release contains them). They are tied to
the certificate, so a new certificate needs new ones: in
[Profiles](https://developer.apple.com/account/resources/profiles/add) → *Developer ID*, one per bundle ID, with the
new certificate; download them over the two files.

Locally, `SIGNING=developer-id scripts/macos-app.sh --no-install` builds the same
Developer ID app, and `scripts/macos-notarize.sh` notarizes it and makes the disk image.

## Notes

- `patches/xattr` is `xattr 0.2.3` (pulled in by gpui) with one constant fixed so it builds against current
  `libc` on Linux.
