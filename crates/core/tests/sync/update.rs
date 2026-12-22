//! The first start after an update from a version that synced the folders on
//! demand with bisync, and changes of the folders between the two engines.
//! No full resync runs, because it would bring deleted files back.

use std::fs;

use drivecraft_core::listings::{add_lines, listing_line};
use drivecraft_core::ondemand::OnDemand;
use drivecraft_core::settings::rules_md5;

use crate::host::{Cmd, OLD_ENGINE};
use crate::support::{Drive, Online};

/// The account as the older version left it: the real files of `P` are in the
/// lists of bisync, `P` is in the filter file, and the state has no versions.
fn older_version(kind: Online) -> Drive {
    let mut d = Drive::new(kind, |_| {});
    for folder in ["P", "Docs"] {
        for name in ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"] {
            d.put_online(&format!("{folder}/{name}"), "old", 10_000);
        }
    }
    d.ready(&["P/a.txt", "P/b.txt", "P/c.txt", "P/d.txt"]);
    d.take_host().quit();
    let id = d.id();
    let file = d.config_path(&format!("ondemand-{id}.json"));
    let mut state = OnDemand::load(&file).unwrap();
    let files = std::mem::take(&mut state.files);
    state.save(&file).unwrap();
    for (side, online) in [("path1", false), ("path2", true)] {
        let lines: Vec<String> = files
            .iter()
            .filter(|(_, last)| last.here.is_some())
            .map(|(path, last)| {
                let (size, time) = if online { last.online } else { last.here }.unwrap();
                listing_line(size, time, path).unwrap()
            })
            .collect();
        assert_eq!(add_lines(&d.list_path(side, "lst"), &lines).unwrap(), 4);
    }
    let filters = d.config_path(&format!("filters-{id}.txt"));
    let rules = fs::read_to_string(&filters).unwrap();
    let rules = rules.replace("- **\n", "+ /P/**\n- **\n");
    fs::write(&filters, &rules).unwrap();
    fs::write(filters.with_extension("txt.md5"), rules_md5(&rules)).unwrap();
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

/// A crash of the update after each of its steps.
#[test]
fn a_crash_during_the_update() {
    std::thread::scope(|scope| {
        for step in 1..=4 {
            scope.spawn(move || {
                let mut d = older_version(Online::OneDrive);
                let id = d.id();
                // 1: the state has the versions.
                let file = d.config_path(&format!("ondemand-{id}.json"));
                let mut state = OnDemand::load(&file).unwrap();
                let lists = ["path1", "path2"].map(|side| d.list_path(side, "lst"));
                let entries = [0, 1].map(|i| drivecraft_core::listings::entries(&lists[i]));
                state.import(entries, |p| p.starts_with("P/"));
                assert_eq!(state.real_files().count(), 4);
                state.save(&file).unwrap();
                // 2: the lines left the online list, 3: both lists.
                for list in lists.iter().rev().take(step - 1) {
                    let text = fs::read_to_string(list).unwrap();
                    let kept: Vec<&str> = text.lines().filter(|l| !l.contains("\"P/")).collect();
                    fs::write(list, kept.join("\n") + "\n").unwrap();
                }
                // 4: the MD5 is the one of the new rules.
                if step == 4 {
                    let filters = d.config_path(&format!("filters-{id}.txt"));
                    let rules = fs::read_to_string(&filters).unwrap();
                    let rules = rules.replace("+ /P/**\n", "");
                    fs::write(filters.with_extension("txt.md5"), rules_md5(&rules)).unwrap();
                }
                change(&d);
                start(&mut d);
                check(d, true);
            });
        }
    });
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

/// All folders and the root are on demand: bisync does not run, and a stop
/// in the middle loses nothing. Then a folder goes on.
#[test]
fn an_account_without_bisync() {
    let mut d = Drive::new(Online::OneDrive, |a| {
        a.pinned.clear();
        a.root_on_demand = true;
        a.online_only.insert("Docs".into());
    });
    for file in ["r.txt", "s.txt", "P/a.txt", "P/b.txt", "Docs/d.txt"] {
        d.put_online(file, "old", 10_000);
    }
    d.ready(&["r.txt", "P/a.txt"]);
    assert!(!d.list_path("path1", "lst").exists());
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

    // The older version: nothing is deleted online, and no version goes.
    d.put_here("P/c.txt", "c here", 50);
    d.put_online("P/d.txt", "d online", 50);
    d.delete_here("P/n.txt");
    d.delete_here("Docs/d.txt");
    d.start_engine(old);
    d.wait_sync().ok();
    // It does not know the last versions of `P`, so a file can get a conflict
    // copy, and a deleted file comes back.
    for file in ["P/c.txt", "P/d.txt", "P/n.txt", "Docs/d.txt"] {
        assert!(d.online().contains_key(file), "{file} is deleted online");
    }
    for text in ["c here", "c online", "d online", "new here"] {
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
