//! The first start after an update from an older version, and changes of the
//! folders. No full resync runs, because it would bring deleted files back.

use std::fs;

use crate::host::{Cmd, OLD_ENGINE};
use crate::support::{Drive, Online};

/// The account as the older version left it: its bisync lists have no lines
/// for the folders (`createEmptySrcDirs`).
fn older_version(kind: Online) -> Drive {
    let mut d = Drive::new(kind, |_| {});
    for folder in ["P", "Docs"] {
        for name in ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"] {
            d.put_online(&format!("{folder}/{name}"), "old", 10_000);
        }
    }
    d.ready(&["P/a.txt", "P/b.txt", "P/c.txt", "P/d.txt"]);
    d.take_host().quit();
    for side in ["path1", "path2"] {
        let list = d.list_path(side, "lst");
        let text = fs::read_to_string(&list).unwrap();
        let files: Vec<&str> = text.lines().filter(|l| !l.starts_with('d')).collect();
        assert_eq!(files.len() + 2, text.lines().count());
        fs::write(&list, files.join("\n") + "\n").unwrap();
    }
    d
}

/// A change, a delete, and a conflict that wait in both kinds of folders.
fn change(d: &Drive) {
    for folder in ["P", "Docs"] {
        d.put_here(&format!("{folder}/a.txt"), "edited here", 500);
        d.put_online(&format!("{folder}/a.txt"), "edited online", 100);
        d.delete_here(&format!("{folder}/b.txt"));
        d.put_online(&format!("{folder}/c.txt"), "c online", 100);
        d.put_here(&format!("{folder}/n.txt"), "new here", 100);
    }
}

fn check(mut d: Drive, deleted: bool) {
    for folder in ["P", "Docs"] {
        let path = |name: &str| format!("{folder}/{name}");
        d.check_versions(&path("a.txt"), &["edited here", "edited online"]);
        assert_eq!(
            d.online().contains_key(&path("b.txt")),
            !deleted,
            "{folder}"
        );
        assert_eq!(d.here()[&path("c.txt")], "c online");
        assert_eq!(d.online()[&path("n.txt")], "new here");
        assert_eq!(d.here()[&path("d.txt")], "old");
    }
    assert!(d.placeholders().contains("P/e.txt"));
    d.check_settled();
}

/// The first start and its sync. It can need a second one.
fn start(d: &mut Drive) {
    d.start_engine(&[]);
    if !d.wait_sync().ok {
        d.sync().ok();
    }
}

#[test]
fn the_changes_that_wait_sync_after_the_update() {
    let mut d = older_version(Online::OneDrive);
    change(&d);
    start(&mut d);
    // The delete goes online, so no full resync ran.
    check(d, true);
}

#[test]
fn nothing_changes_after_the_update() {
    std::thread::scope(|scope| {
        for kind in [Online::OneDrive, Online::Mega, Online::Sftp] {
            scope.spawn(move || {
                let mut d = older_version(kind);
                let before = (d.here(), d.placeholders(), d.online());
                start(&mut d);
                assert_eq!((d.here(), d.placeholders(), d.online()), before);
                d.check_settled();
            });
        }
    });
}

/// The older version stopped during a sync: its lock file is there.
#[test]
fn a_lock_file_of_the_older_version() {
    let mut d = older_version(Online::OneDrive);
    change(&d);
    let lock = d
        .list_path("path1", "lst")
        .to_string_lossy()
        .replace(".path1.lst", ".lck");
    fs::write(
        lock,
        r#"{"Session":"","PID":"999999999","TimeRenewed":"2026-01-01T00:00:00Z","TimeExpires":"2099-01-01T00:00:00Z"}"#,
    )
    .unwrap();
    start(&mut d);
    check(d, true);
}

/// A critical error of the older version put the lists aside. DriveCraft does
/// not know the last versions, so deleted files come back, and no version is
/// lost.
#[test]
fn the_lists_were_put_aside() {
    let mut d = older_version(Online::OneDrive);
    change(&d);
    for side in ["path1", "path2"] {
        fs::rename(d.list_path(side, "lst"), d.list_path(side, "lst-err")).unwrap();
        let _ = fs::remove_file(d.list_path(side, "lst-old"));
    }
    start(&mut d);
    assert!(d.placeholders().contains("P/b.txt"));
    d.check_versions("P/a.txt", &["edited here", "edited online"]);
    d.check_versions("Docs/a.txt", &["edited here", "edited online"]);
    d.check_settled();
}

/// Off, On demand, and On: a delete that waits in another folder goes online.
/// A full resync would bring the file back.
#[test]
fn a_change_of_a_folder_needs_no_full_resync() {
    let changes: [fn(String) -> Cmd; 6] = [
        |id| Cmd::SetKeep(id, "P".into(), true),
        |id| Cmd::SetKeep(id, "P".into(), false),
        |id| Cmd::SetOnlineOnly(id, "Docs".into()),
        |id| Cmd::SetOnlineOnly(id, "Off".into()),
        |id| Cmd::SetKeep(id, "Off".into(), true),
        |id| Cmd::SetKeep(id, "Docs".into(), false),
    ];
    std::thread::scope(|scope| {
        for (i, change) in changes.into_iter().enumerate() {
            scope.spawn(move || {
                let mut d = Drive::new(Online::OneDrive, |a| {
                    a.pinned.insert("Music".into());
                });
                for folder in ["P", "Docs", "Music", "Off"] {
                    for name in ["a.txt", "b.txt", "c.txt"] {
                        d.put_online(&format!("{folder}/{name}"), "old", 10_000);
                    }
                }
                d.ready(&["P/a.txt", "P/b.txt", "P/c.txt"]);
                for folder in ["P", "Docs", "Music"] {
                    d.delete_here(&format!("{folder}/a.txt"));
                }
                let id = d.id();
                d.send(change(id));
                d.sync().ok();
                let online = d.online();
                for folder in ["P", "Docs", "Music"] {
                    let path = format!("{folder}/a.txt");
                    assert!(!online.contains_key(&path), "change {i}: {path} came back");
                }
                assert_eq!(online.len(), 9, "change {i}: {online:?}");
                d.check_settled();
            });
        }
    });
}

/// All folders and the root are on demand. Then the root goes on.
#[test]
fn everything_is_on_demand() {
    let mut d = Drive::new(Online::OneDrive, |a| {
        a.pinned.clear();
        a.root_on_demand = true;
        a.online_only.insert("Docs".into());
    });
    for file in ["r.txt", "s.txt", "P/a.txt", "P/b.txt", "Docs/d.txt"] {
        d.put_online(file, "old", 10_000);
    }
    d.ready(&["r.txt", "P/a.txt"]);
    d.put_here("r.txt", "edited here", 100);
    d.delete_here("P/a.txt");
    d.put_online("P/b.txt", "edited online", 100);
    d.sync().ok();
    d.check(
        &[("r.txt", "edited here")],
        &[
            ("s.txt", "old"),
            ("P/b.txt", "edited online"),
            ("Docs/d.txt", "old"),
        ],
    );
    d.check_settled();
    let id = d.id();
    d.put_here("r.txt", "edited again", 50);
    d.sync_after(Cmd::SetRootOnDemand(id, false)).ok();
    d.check(
        &[("r.txt", "edited again"), ("s.txt", "old")],
        &[("P/b.txt", "edited online"), ("Docs/d.txt", "old")],
    );
    d.check_settled();
}

/// The real older version makes the account and syncs it, then this version
/// starts, then the older one again, and this one. Only with `OLD_ENGINE`.
#[test]
fn two_versions_take_turns() {
    let Ok(old) = std::env::var(OLD_ENGINE) else {
        return;
    };
    let old: &[(&str, &str)] = &[(OLD_ENGINE, &old)];
    let mut d = Drive::new(Online::OneDrive, |_| {});
    for folder in ["P", "Docs"] {
        for name in ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"] {
            d.put_online(&format!("{folder}/{name}"), "old", 10_000);
        }
    }
    d.start_engine(old);
    d.send(Cmd::Confirm("onedrive".into()));
    d.wait_sync().ok();
    d.download(&["P/a.txt", "P/b.txt", "P/c.txt", "P/d.txt"]);
    d.sync().ok();
    d.take_host().quit();
    change(&d);
    start(&mut d);
    assert!(
        !d.online().contains_key("P/b.txt"),
        "the delete goes online"
    );
    d.check_versions("P/a.txt", &["edited here", "edited online"]);
    d.check_settled();
    d.take_host().quit();

    // The older version.
    d.put_here("P/c.txt", "c here", 50);
    d.put_online("P/d.txt", "d online", 50);
    d.delete_here("P/n.txt");
    d.delete_here("Docs/d.txt");
    d.start_engine(old);
    d.wait_sync().ok();
    // It knows the lists, so it sends the deletes and the changes.
    for file in ["P/n.txt", "Docs/d.txt"] {
        assert!(!d.online().contains_key(file), "{file} came back");
    }
    for text in ["c here", "d online"] {
        assert!(d.online().values().any(|t| t == text), "{text} is gone");
    }
    assert!(d.placeholders().contains("P/e.txt"), "no download");
    d.take_host().quit();

    d.put_here("P/c.txt", "c again", 20);
    d.delete_here("Docs/c.txt");
    start(&mut d);
    assert_eq!(d.online()["P/c.txt"], "c again");
    assert!(!d.online().contains_key("Docs/c.txt"));
    d.check_settled();
}
