# faiawooru (ファイアウォール)

A per-app firewall that lives in the tray / menu bar. Every app (system services included) can be cut off from
the network, and new apps are asked about the first time they try to connect.

- **Tray popup**, or the same view as a normal window (tray menu *Open in a window*, or the popup's expand button)
  with minimize / maximize / close: interface tabs (Ethernet, Wi-Fi, Tailscale, VPNs…), a 10-minute graph of the
  selected interface with the blocked attempts under it, and three tabs:
  - **Apps**: every app with network activity, with its icon, a 10-minute graph, its rate and everything it ever
    moved (kept across restarts). Search (Ctrl+F), filter (active / allowed / blocked) and sort by any column.
    Each app has a 4-way switch: block / local network only / follow the mode / allow. Clicking an app opens every
    destination it ever reached or tried, each with block / follow the app / allow.
  - **Requests**: recent connections across all apps (with host names when a DNS answer was seen). Search, filter
    (allowed / blocked / one process: click it) and sort by time, process, destination or status.
  - **Settings**: start at login; let blocked connections time out instead of failing at once (Linux).
- **Modes**: *Allow all* (the default: nothing is blocked unless switched off, apps are only recorded) and
  *Ask & block* (everything without an allow rule is blocked, a prompt asks about each new app).
- **Prompt window** when an app without a rule tries to connect while enforcing. Block or allow just that
  destination (the app stays undecided and is asked about again elsewhere), or decide for the whole app: block,
  LAN only (local network and Tailscale) or allow. Remembered. *Skip for now* decides nothing: the app stays
  blocked and isn't asked about again until the backend restarts.

### Rules

An app's rule is *allow*, *block* or *local network only* (private and link-local addresses, multicast, and
Tailscale's 100.64.0.0/10 and fd7a:115c:a1e0::/48); without one it follows the mode. Destination rules (allow / block
a host name, which covers its subdomains, or an address) win over the app's rule. Host names are matched through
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
| **macOS** | not yet: needs a signed Network Extension | `nettop` | – | menu bar |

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
- **Undo scripts**: `faiawooru-undo.ps1` on the Desktop (Windows) and `scripts/undo-linux.sh`.
- Quitting from the tray offers *Close the window only (keep the firewall)* or *Quit and remove all firewall rules*.

Heads-up for *Ask & block*: DNS on Windows goes through the **DNS Client** service (`svchost · dnscache`) and on
Linux usually through `systemd-resolved`. Until those are allowed, apps can't even resolve names, so allow them
first when the prompts start.

## Build and run

```sh
cargo build            # builds faiawooru and faiawooru-daemon next to each other
cargo run -p faiawooru # starts the tray app; it starts the daemon with a UAC / polkit prompt
```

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

State: `state.json` (mode, rules, destination rules) and `usage.json` (lifetime usage and destinations per app) in
`%ProgramData%aiawooru`, `/var/lib/faiawooru` or `/Library/Application Support/faiawooru`.

## Notes

- `patches/xattr` is `xattr 0.2.3` (pulled in by gpui) with one constant fixed so it builds against current
  `libc` on Linux.
