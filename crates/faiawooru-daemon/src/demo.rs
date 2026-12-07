//! `--demo`: made-up traffic from a few apps (each reaching a few places, in every zone) and one blocked newcomer
//! that retries in bursts, so the UI can be worked on without admin rights or real traffic. Connections go through
//! the real rules (`Engine::verdict`), so rules set in the UI show up as allowed / blocked requests.
//!
//! Tailnet addresses only count as the tailnet when the machine has a Tailscale adapter (the demo uses the real
//! interface list); elsewhere they show up as internet.

use crate::engine::Engine;
use faiawooru_api::{Action, AppId, Decision, Protocol, ZoneRules};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

pub fn start(engine: Arc<Engine>) {
    engine.demo_enforce();
    std::thread::spawn(move || {
        let allow = Some(Decision::Allow);
        let deny = Some(Decision::Deny);
        // (app, bytes in / out per second at peak, destinations, rules seeded on a fresh demo)
        let apps: Vec<(AppId, u64, u64, Vec<(&str, &str)>, ZoneRules)> = vec![
            (
                AppId::exe(r"c:\program files\mozilla firefox\firefox.exe"),
                900_000,
                60_000,
                vec![
                    ("151.101.1.140", "reddit.com"),
                    ("142.250.74.110", "www.google.com"),
                    ("140.82.121.4", "github.com"),
                    ("34.107.221.82", "detectportal.firefox.com"),
                    ("192.168.1.1", "router.lan"),
                    ("100.101.12.7", "homeserver.tail1234.ts.net"),
                    // Also one of Discord's: a destination shared by two apps.
                    ("34.120.195.249", "sentry.io"),
                ],
                ZoneRules { lan: allow, tailnet: allow, internet: allow },
            ),
            (
                AppId::exe(r"c:\program files (x86)\steam\steam.exe"),
                4_000_000,
                90_000,
                vec![("23.45.67.89", "steamcontent.com"), ("104.70.83.120", "api.steampowered.com"), ("192.168.1.42", "steamdeck.lan")],
                ZoneRules { lan: allow, tailnet: None, internet: allow },
            ),
            (
                AppId { path: r"c:\windows\system32\svchost.exe".into(), service: Some("dnscache".into()) },
                3_000,
                2_000,
                vec![("1.1.1.1", "one.one.one.one"), ("100.100.100.100", "magicdns.tailscale")],
                ZoneRules::all(allow),
            ),
            (
                AppId::exe(r"c:\users\me\appdata\local\discord\discord.exe"),
                120_000,
                40_000,
                vec![
                    ("162.159.135.232", "discord.gg"),
                    ("162.159.130.234", "gateway.discord.gg"),
                    ("34.120.195.249", "sentry.io"),
                    ("192.168.1.255", "192.168.1.255"),
                ],
                // Internet only: no poking around the local network.
                ZoneRules { lan: deny, tailnet: deny, internet: allow },
            ),
            (
                AppId::exe(r"c:\program files\parsec\parsecd.exe"),
                2_500_000,
                300_000,
                vec![("100.106.42.18", "work-pc.tail1234.ts.net"), ("52.85.83.24", "kessel-api.parsec.app")],
                // Through the tailnet only.
                ZoneRules { lan: deny, tailnet: allow, internet: deny },
            ),
        ];
        for (_, _, _, destinations, _) in &apps {
            for (ip, host) in destinations {
                if ip != host {
                    engine.dns(host, [ip.parse::<IpAddr>().unwrap()]);
                }
            }
        }
        // A fresh demo: seed the regulars' rules (the UI changes them from there).
        if engine.rules().is_empty() {
            for (app, _, _, _, rules) in &apps {
                for zone in faiawooru_api::Zone::ALL {
                    if let Some(decision) = rules.get(zone) {
                        engine.set_rule(app.clone(), Some(zone), Some(decision));
                    }
                }
            }
        }
        let local: IpAddr = "192.168.1.124".parse().unwrap();
        let newcomer = AppId::exe(r"c:\users\me\downloads\sketchy-updater.exe");
        let newcomer_targets = [
            ("203.0.113.7", "telemetry.sketchy.example"),
            ("198.51.100.23", "cdn.sketchy.example"),
            ("192.168.1.20", "nas.lan"),
            ("185.199.108.153", "updates.sketchy.example"),
            ("100.88.1.5", "printer.tail1234.ts.net"),
            ("192.168.1.30", "192.168.1.30"),
            ("93.184.215.14", "ads.tracker.example"),
        ];
        for (ip, host) in newcomer_targets {
            if ip != host {
                engine.dns(host, [ip.parse::<IpAddr>().unwrap()]);
            }
        }
        let connect = |app: &AppId, pid: u32, ip: &str, port: u16| {
            let remote: IpAddr = ip.parse().unwrap();
            let action = if engine.verdict(app, remote) { Action::Allowed } else { Action::Blocked };
            engine.connection(app, Some(pid), Protocol::Tcp, Some(local), remote, port, action);
            action
        };
        let mut t = 0u64;
        loop {
            t += 1;
            for (i, (app, rx, tx, destinations, _)) in apps.iter().enumerate() {
                if t % (25 + i as u64 * 7) == 0 {
                    let (ip, _) = destinations[(t as usize / 7 + i) % destinations.len()];
                    if connect(app, 1000 + i as u32, ip, 443) == Action::Blocked {
                        continue;
                    }
                }
                // A wave per app, so the graphs move.
                let phase = ((t as f64 / (12.0 + i as f64 * 5.0)).sin() + 1.1) / 2.1;
                let burst = if (t / 40 + i as u64) % 5 == 0 { 3.0 } else { 1.0 };
                engine.record_traffic(app, Some(local), (*rx as f64 * phase * burst / 5.0) as u64, (*tx as f64 * phase / 5.0) as u64);
            }
            // The newcomer retries now and then, and in bursts every half minute or so.
            let bursting = t % 150 < 12;
            if t % 50 == 3 || (bursting && t % 2 == 0) {
                let (ip, _) = newcomer_targets[(t as usize / 3) % newcomer_targets.len()];
                connect(&newcomer, 4242, ip, 8443);
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    });
}
