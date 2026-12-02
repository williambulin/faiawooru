//! `--demo`: made-up traffic from a few apps and one blocked newcomer, so the UI can be worked on without
//! admin rights or real traffic.

use crate::engine::Engine;
use faiawooru_api::{Action, AppId, Protocol};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

pub fn start(engine: Arc<Engine>) {
    engine.demo_enforce();
    std::thread::spawn(move || {
        let apps = [
            (AppId::exe(r"c:\program files\mozilla firefox\firefox.exe"), 900_000u64, 60_000u64, "151.101.1.140", "reddit.com"),
            (AppId::exe(r"c:\program files (x86)\steam\steam.exe"), 4_000_000, 90_000, "23.45.67.89", "steamcontent.com"),
            (
                AppId { path: r"c:\windows\system32\svchost.exe".into(), service: Some("dnscache".into()) },
                3_000,
                2_000,
                "1.1.1.1",
                "one.one.one.one",
            ),
            (AppId::exe(r"c:\users\me\appdata\local\discord\discord.exe"), 120_000, 40_000, "162.159.135.232", "discord.gg"),
        ];
        for (_, _, _, ip, host) in &apps {
            engine.dns(host, [ip.parse::<IpAddr>().unwrap()]);
        }
        let local: IpAddr = "192.168.1.124".parse().unwrap();
        let mut t = 0u64;
        loop {
            t += 1;
            for (i, (app, rx, tx, ip, _)) in apps.iter().enumerate() {
                // A wave per app, so the graphs move.
                let phase = ((t as f64 / (12.0 + i as f64 * 5.0)).sin() + 1.1) / 2.1;
                let burst = if (t / 40 + i as u64) % 5 == 0 { 3.0 } else { 1.0 };
                engine.record_traffic(app, Some(local), (*rx as f64 * phase * burst / 5.0) as u64, (*tx as f64 * phase / 5.0) as u64);
                if t % (25 + i as u64 * 7) == 0 {
                    engine.connection(app, Some(1000 + i as u32), Protocol::Tcp, Some(local), ip.parse().unwrap(), 443, Action::Allowed);
                }
            }
            if t % 50 == 3 {
                let newcomer = AppId::exe(r"c:\users\me\downloads\sketchy-updater.exe");
                engine.connection(&newcomer, Some(4242), Protocol::Tcp, Some(local), "203.0.113.7".parse().unwrap(), 8443, Action::Blocked);
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    });
}
