# faiawooru (ファイアウォール)

A per-app firewall that lives in the tray / menu bar. Every app (system services included) can be cut off from
the network, and new apps are asked about the first time they try to connect.

- **Tray popup**: interface tabs (Ethernet, Wi-Fi, Tailscale, VPNs…), a 10-minute graph of the selected interface,
  every app with network activity sorted by bandwidth with its own 10-minute graph and an on/off switch, and a
  **Requests** tab listing recent connections across all apps (with host names when a DNS answer was seen).
- **Modes**: *Allow all* (the default: nothing is blocked unless switched off, apps are only recorded) and
  *Ask & block* (everything without an allow rule is blocked, a prompt asks about each new app).
- **Prompt window** when an app without a rule tries to connect while enforcing: Allow / Block, remembered.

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
| **Windows** | WFP filters (outbound ALE connect, IPv4 + IPv6), service-aware for svchost | ETW Kernel-Network (TCP + UDP) | ETW DNS-Client | notification area |
| **Linux** | nftables → NFQUEUE, decided per new flow by owning process / systemd unit | sock_diag (TCP only) | DNS answers via NFQUEUE | StatusNotifierItem (KDE native) |
| **macOS** | not yet: needs a signed Network Extension | `nettop` | – | menu bar |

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
```

Start the daemon first; when the frontend finds no backend it launches the real one (UAC / polkit prompt).

## Notes

- `patches/xattr` is `xattr 0.2.3` (pulled in by gpui) with one constant fixed so it builds against current
  `libc` on Linux.
