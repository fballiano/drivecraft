//! A stop in the middle of a sync, and a start after it. No content goes.

use std::time::{Duration, Instant};

use crate::host::{Cmd, kill};
use crate::support::{Drive, Online};

/// Slow transfers: a big file needs some seconds.
const SLOW: &[(&str, &str)] = &[("RCLONE_BWLIMIT", "300k")];

/// An account with changes on both sides in both kinds of folders, whose sync
/// runs and transfers the big files.
fn syncing() -> (Drive, String, String) {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    for file in ["P/a.txt", "P/b.txt", "P/c.txt", "Docs/d.txt"] {
        d.put_online(file, "old", 10_000);
    }
    d.ready(&["P/a.txt", "P/b.txt", "P/c.txt"]);
    d.take_host().quit();
    let (big_here, big_online) = ("here ".repeat(300_000), "online ".repeat(200_000));
    d.start_engine(SLOW);
    d.wait_sync().ok(); // The sync of the start.
    d.put_here("P/a.txt", &big_here, 100);
    d.put_online("P/b.txt", &big_online, 100);
    d.put_here("Docs/d.txt", "edited here", 100);
    d.put_here("Docs/n.txt", "new here", 100);
    let id = d.id();
    d.send(Cmd::Sync(id));
    // rclone writes a download and an upload to a partial file first.
    let deadline = Instant::now() + Duration::from_secs(30);
    let partial = |files: crate::support::Files| files.keys().any(|p| p.contains("partial"));
    while !partial(d.here()) && !partial(d.online()) {
        assert!(Instant::now() < deadline, "no transfer started");
        std::thread::sleep(Duration::from_millis(20));
    }
    (d, big_here, big_online)
}

/// The next start and its syncs bring both sides to the same state.
fn check_after_restart(mut d: Drive, big_here: &str, big_online: &str) {
    d.start_engine(&[]);
    // The first sync can stop at the lock of the stopped sync.
    let first = d.wait_sync();
    if !first.ok {
        d.sync().ok();
    }
    for (path, text) in [
        ("P/a.txt", big_here),
        ("P/b.txt", big_online),
        ("P/c.txt", "old"),
        ("Docs/d.txt", "edited here"),
        ("Docs/n.txt", "new here"),
    ] {
        assert!(d.here().get(path).is_some_and(|t| t == text), "{path}");
        assert!(d.online().get(path).is_some_and(|t| t == text), "{path}");
    }
    d.check_settled();
}

#[test]
fn the_engine_crashes() {
    let (mut d, here, online) = syncing();
    d.take_host().crash();
    check_after_restart(d, &here, &online);
}

#[test]
fn the_user_quits() {
    let (mut d, here, online) = syncing();
    d.take_host().quit();
    check_after_restart(d, &here, &online);
}

/// rclone stops, and the engine starts it again.
#[test]
fn rclone_stops() {
    let (mut d, here, online) = syncing();
    kill(d.host().rclone_pid().unwrap());
    assert!(!d.wait_sync().ok);
    d.take_host().quit();
    check_after_restart(d, &here, &online);
}

/// rclone stopped during a download (also of an older DriveCraft). Its
/// temporary file is no file of the user: it goes, and it never goes online.
#[test]
fn a_download_that_stopped_does_not_go_online() {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    d.put_online("P/b.txt", "old", 10_000);
    d.first_sync();
    let name = "P/.b.txt.partial.drivecraft.a23951e3.partial";
    d.put_here(name, "part", 100);
    let synced = d.sync().ok();
    assert!(!d.online().contains_key(name) && !d.here().contains_key(name));
    assert!(synced.changed("Uploaded").is_empty());
    assert!(d.trash().is_empty());
    d.check(&[], &[("P/b.txt", "old")]);
    d.check_settled();
}

/// A download makes only the temporary file of DriveCraft.
#[test]
fn a_download_has_one_temporary_file() {
    let (d, ..) = syncing();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let folder = std::fs::read_dir(d.here_path("P")).unwrap();
        let names = folder.map(|e| e.unwrap().file_name().into_string().unwrap());
        let names: Vec<String> = names.filter(|n| n.contains("partial")).collect();
        if !names.is_empty() {
            assert_eq!(names, [".b.txt.partial.drivecraft"]);
            break;
        }
        assert!(Instant::now() < deadline, "no download started");
        std::thread::sleep(Duration::from_millis(20));
    }
}
