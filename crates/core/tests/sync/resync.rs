//! A resync has no history: it keeps only the newer version of a file. So
//! DriveCraft first compares the files that changed here with the lists of
//! the last sync. Found by the generated cases.
//!
//! A resync never deletes: a deleted file comes back (README).

use crate::host::Cmd;
use crate::support::{Drive, Online};

fn drive() -> Drive {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    for file in ["Docs/a.txt", "Docs/b.txt", "Docs/c.txt", "Off/o.txt"] {
        d.put_online(file, "old", 10_000);
    }
    d.first_sync();
    d.put_here("Docs/a.txt", "edited here", 500);
    d.put_online("Docs/a.txt", "edited online", 100);
    d.put_here("Docs/n.txt", "new here", 500);
    d.put_online("Docs/n.txt", "new online", 100);
    // An older file replaces the file: the resync takes it as the old one.
    d.put_here("Docs/b.txt", "older file", 90_000);
    d.put_here("Docs/c.txt", "c here", 100);
    d
}

fn check(mut d: Drive, resync: bool) {
    d.check_versions("Docs/a.txt", &["edited here", "edited online"]);
    d.check_versions("Docs/n.txt", &["new here", "new online"]);
    let b = if resync {
        &["older file", "old"][..]
    } else {
        &["older file"]
    };
    d.check_versions("Docs/b.txt", b);
    d.check_versions("Docs/c.txt", &["c here"]);
    d.check_settled();
}

#[test]
fn off_to_on_demand_keeps_all_versions() {
    let mut d = drive();
    let id = d.id();
    d.sync_after(Cmd::SetOnlineOnly(id, "Off".into())).ok();
    assert!(d.placeholders().contains("Off/o.txt"));
    check(d, false);
}

#[test]
fn a_full_resync_keeps_all_versions() {
    let mut d = drive();
    let id = d.id();
    d.sync_after(Cmd::Resync(id)).ok();
    check(d, true);
}

/// A file that DriveCraft does not sync stays as it is in a full resync, also
/// when the two versions are different.
#[test]
fn a_full_resync_leaves_a_blocked_file() {
    let mut d = Drive::new(Online::OneDrive, |a| {
        a.blocked_files.insert("Docs/tool.exe".into());
    });
    d.put_online("Docs/a.txt", "old", 10_000);
    d.first_sync();
    d.put_online("Docs/tool.exe", "online", 90_000);
    d.put_here("Docs/tool.exe", "here", 100);
    let before = (d.here(), d.online());
    let id = d.id();
    d.sync_after(Cmd::Resync(id)).ok();
    assert_eq!((d.here(), d.online()), before);
}
