//! `--demo`: made-up traffic from a few apps (each reaching a few places) and one blocked newcomer that retries
//! in bursts, so the UI can be worked on without admin rights or real traffic. Connections go through the real
//! rules (`Engine::verdict`), so rules set in the UI show up as allowed / blocked requests.

use crate::engine::Engine;
use faiawooru_api::{Action, AppId, Protocol};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

pub fn start(engine: Arc<Engine>) {
    engine.demo_enforce();
    std::thread::spawn(move || {
        let apps: Vec<(AppId, u64, u64, Vec<(&str, &str)>)> = vec![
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
                ],
            ),
            (
                AppId::exe(r"c:\program files (x86)\steam\steam.exe"),
                4_000_000,
                90_000,
                vec![("23.45.67.89", "steamcontent.com"), ("104.70.83.120", "api.steampowered.com")],
            ),
            (
                AppId { path: r"c:\windows\system32\svchost.exe".into(), service: Some("dnscache".into()) },
                3_000,
                2_000,
                vec![("1.1.1.1", "one.one.one.one"), ("100.100.100.100", "magicdns.tailscale")],
            ),
            (
                AppId::exe(r"c:\users\me\appdata\local\discord\discord.exe"),
                120_000,
                40_000,
                vec![("162.159.135.232", "discord.gg"), ("162.159.130.234", "gateway.discord.gg"), ("34.120.195.249", "sentry.io")],
            ),
        ];
        for (_, _, _, destinations) in &apps {
            for (ip, host) in destinations {
                engine.dns(host, [ip.parse::<IpAddr>().unwrap()]);
            }
        }
        // The demo enforces: let the regulars through unless the UI decided otherwise.
        if engine.rules().is_empty() {
            for (app, ..) in &apps {
                engine.set_rule(app.clone(), Some(faiawooru_api::Decision::Allow));
            }
        }
        let local: IpAddr = "192.168.1.124".parse().unwrap();
        let newcomer = AppId::exe(r"c:\users\me\downloads\sketchy-updater.exe");
        let newcomer_targets = [("203.0.113.7", "telemetry.sketchy.example"), ("198.51.100.23", "cdn.sketchy.example")];
        for (ip, host) in newcomer_targets {
            engine.dns(host, [ip.parse::<IpAddr>().unwrap()]);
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
            for (i, (app, rx, tx, destinations)) in apps.iter().enumerate() {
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
