//! The speed limits of Settings: the running rclone gets a change at once, and
//! each new rclone starts with them.

use std::time::{Duration, Instant};

use crate::host::Cmd;
use crate::support::{Drive, Online};

#[track_caller]
fn wait_limit(d: &mut Drive, wanted: &str) {
    let start = Instant::now();
    loop {
        let limit = d.host().speed_limit();
        if limit.as_deref() == Some(wanted) {
            return;
        }
        assert!(start.elapsed().as_secs() < 20, "{limit:?}, not {wanted}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn each_rclone_has_the_speed_limits() {
    let mut d = Drive::new(Online::Mega, |_| {});
    d.put_online("Docs/a.txt", "a", 10_000);
    d.first_sync();
    wait_limit(&mut d, "off");
    d.send(Cmd::SetLimits(512, 0));
    wait_limit(&mut d, "512Ki:off");

    // An upload to MEGA starts a new rclone (`new_rclone`).
    let old = d.host().rclone_pid();
    d.put_here("Docs/b.txt", "b", 0);
    d.sync().ok();
    assert_ne!(d.host().rclone_pid(), old, "the same rclone");
    assert_eq!(d.host().speed_limit().as_deref(), Some("512Ki:off"));

    // The next start of DriveCraft reads them from the settings.
    d.take_host().quit();
    d.start_engine(&[]);
    wait_limit(&mut d, "512Ki:off");

    d.send(Cmd::SetLimits(0, 0));
    wait_limit(&mut d, "off");
}

/// Without a limit in Settings, rclone keeps the limit of the environment.
#[test]
fn a_limit_of_the_environment_stays() {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    d.put_online("Docs/a.txt", "a", 10_000);
    d.first_sync();
    d.take_host().quit();
    d.start_engine(&[("RCLONE_BWLIMIT", "300k")]);
    d.wait_sync().ok(); // The sync of the start.
    wait_limit(&mut d, "300Ki");
}
