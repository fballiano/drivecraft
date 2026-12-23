//! Changes of a folder between Off, On demand, and On, with changes that did
//! not sync yet, and the sign-out.

use crate::host::Cmd;
use crate::support::{Drive, Online};

/// `P` is on demand with the real file `P/a.txt`, `Docs` is on, `Off` is off.
/// Then the real files here and a file in `Off` online change.
fn drive() -> Drive {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    for file in [
        "P/a.txt",
        "P/b.txt",
        "Docs/d.txt",
        "Docs/e.txt",
        "Off/o.txt",
    ] {
        d.put_online(file, "old", 10_000);
    }
    d.ready(&["P/a.txt"]);
    d.put_here("P/a.txt", "edited here", 100);
    d.put_here("P/n.txt", "new here", 100);
    d.put_here("Docs/d.txt", "edited here", 100);
    d.put_online("Docs/e.txt", "edited online", 100);
    d
}

const P_ONLINE: [(&str, &str); 3] = [
    ("P/a.txt", "edited here"),
    ("P/b.txt", "old"),
    ("P/n.txt", "new here"),
];
const DOCS: [(&str, &str); 2] = [
    ("Docs/d.txt", "edited here"),
    ("Docs/e.txt", "edited online"),
];
const OFF: (&str, &str) = ("Off/o.txt", "old");

/// Checks the real files, the placeholders, and the files in folders that
/// are off.
fn check(d: &mut Drive, both: &[&[(&str, &str)]], only: &[(&str, &str)], off: &[(&str, &str)]) {
    let both = both.concat();
    let find = |list: &[(&str, &str)]| -> crate::support::Files {
        list.iter()
            .map(|(p, t)| (p.to_string(), t.to_string()))
            .collect()
    };
    assert_eq!(d.here(), find(&both), "on this computer");
    assert_eq!(d.placeholders(), find(only).into_keys().collect());
    let mut online = find(&both);
    online.extend(find(only));
    online.extend(find(off));
    assert_eq!(d.online(), online, "online");
    d.check_settled();
}

#[test]
fn on_demand_to_on() {
    let mut d = drive();
    let id = d.id();
    d.send(Cmd::SetKeep(id, "P".into(), true));
    d.sync().ok();
    check(&mut d, &[&P_ONLINE, &DOCS], &[], &[OFF]);
}

/// Only two files were downloaded, and the user deleted or renamed one of
/// them. For bisync, this is half of its files or more.
#[test]
fn on_demand_to_on_after_a_delete() {
    for rename in [false, true] {
        if rename && cfg!(target_os = "linux") {
            continue; // Two files there: the old one comes back.
        }
        let mut d = Drive::new(Online::OneDrive, |a| a.pinned.clear());
        for file in ["P/a.txt", "P/b.txt", "P/c.txt"] {
            d.put_online(file, "old", 10_000);
        }
        let files: &[&str] = if rename {
            &["P/a.txt"]
        } else {
            &["P/a.txt", "P/b.txt"]
        };
        d.ready(files);
        if rename {
            std::fs::rename(d.here_path("P/a.txt"), d.here_path("P/A.txt")).unwrap();
        } else {
            d.delete_here("P/a.txt");
        }
        let id = d.id();
        d.send(Cmd::SetKeep(id, "P".into(), true));
        d.sync().ok();
        if rename {
            // The sync is a resync, so the old letter case can come back.
            assert_eq!(d.here(), d.online());
            assert_eq!(d.here().len(), 3, "{:?}", d.here());
        } else {
            d.check(&[("P/b.txt", "old"), ("P/c.txt", "old")], &[]);
        }
        d.check_settled();
    }
}

#[test]
fn on_demand_to_off() {
    let mut d = drive();
    let id = d.id();
    d.sync_after(Cmd::SetKeep(id, "P".into(), false)).ok();
    assert!(!d.here_path("P").exists());
    check(&mut d, &[&DOCS], &[], &[&P_ONLINE[..], &[OFF]].concat());
}

#[test]
fn on_to_on_demand() {
    let mut d = drive();
    let id = d.id();
    d.sync_after(Cmd::SetOnlineOnly(id, "Docs".into())).ok();
    let p = [P_ONLINE[0], P_ONLINE[2]];
    check(
        &mut d,
        &[&p],
        &[&DOCS[..], &P_ONLINE[1..2]].concat(),
        &[OFF],
    );
}

#[test]
fn on_to_off() {
    let mut d = drive();
    let id = d.id();
    d.sync_after(Cmd::SetKeep(id, "Docs".into(), false)).ok();
    assert!(!d.here_path("Docs").exists());
    let p = [P_ONLINE[0], P_ONLINE[2]];
    check(
        &mut d,
        &[&p],
        &P_ONLINE[1..2],
        &[&DOCS[..], &[OFF]].concat(),
    );
}

#[test]
fn off_to_on() {
    let mut d = drive();
    let id = d.id();
    d.sync_after(Cmd::SetKeep(id, "Off".into(), true)).ok();
    let p = [P_ONLINE[0], P_ONLINE[2], OFF];
    check(&mut d, &[&p, &DOCS], &P_ONLINE[1..2], &[]);
}

#[test]
fn off_to_on_demand() {
    let mut d = drive();
    let id = d.id();
    d.sync_after(Cmd::SetOnlineOnly(id, "Off".into())).ok();
    let p = [P_ONLINE[0], P_ONLINE[2]];
    check(&mut d, &[&p, &DOCS], &[P_ONLINE[1], OFF], &[]);
}

/// All folders are off, and the root has no files: nothing syncs, and that
/// is no error. A folder can go on again.
#[test]
fn all_folders_off() {
    let mut d = Drive::new(Online::OneDrive, |a| a.online_only.clear());
    d.put_online("Docs/d.txt", "old", 10_000);
    d.first_sync();
    let id = d.id();
    d.sync_after(Cmd::SetKeep(id.clone(), "Docs".into(), false))
        .ok();
    d.sync().ok();
    d.sync().ok();
    d.put_online("r.txt", "new in the root", 100);
    d.sync().ok();
    assert_eq!(d.here()["r.txt"], "new in the root");
    d.sync_after(Cmd::SetKeep(id, "Docs".into(), true)).ok();
    d.check(&[("Docs/d.txt", "old"), ("r.txt", "new in the root")], &[]);
    d.check_settled();
}

/// The files in the root of the account: On, On demand, and On again.
#[test]
fn the_files_in_the_root() {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    d.put_online("r.txt", "old", 10_000);
    d.put_online("s.txt", "old", 10_000);
    d.first_sync();
    d.check(&[("r.txt", "old"), ("s.txt", "old")], &[]);
    d.put_here("r.txt", "edited here", 100);
    let id = d.id();
    d.sync_after(Cmd::SetRootOnDemand(id.clone(), true)).ok();
    d.check(&[], &[("r.txt", "edited here"), ("s.txt", "old")]);
    d.check_settled();
    d.put_online("s.txt", "edited online", 50);
    d.sync_after(Cmd::SetRootOnDemand(id, false)).ok();
    d.check(&[("r.txt", "edited here"), ("s.txt", "edited online")], &[]);
    d.check_settled();
}

/// The last sync uploads the changes. Then the folder goes to the Trash (a
/// folder of the test, `base_dirs::test_trash`).
#[test]
fn a_sign_out_moves_the_folder_to_the_trash() {
    let mut d = drive();
    let id = d.id();
    d.sync_after(Cmd::SignOut(id, vec![])).ok();
    d.wait("end of the sign-out", |ev| {
        matches!(ev, crate::host::Ev::Accounts(0, _)).then_some(())
    });
    assert!(!d.here_path("").exists());
    let mut online = P_ONLINE.to_vec();
    online.extend(DOCS);
    online.push(OFF);
    let online: crate::support::Files = online
        .iter()
        .map(|(p, t)| (p.to_string(), t.to_string()))
        .collect();
    assert_eq!(d.online(), online);
    assert_eq!(d.trash()["0-Acc/P/a.txt"], "edited here");
    assert_eq!(d.trash()["0-Acc/Docs/d.txt"], "edited here");
}

/// The user deletes a file, and the question about it waits. Then the folder
/// goes on. The user did not answer, so the file stays and downloads again.
#[test]
fn on_demand_to_on_while_a_delete_waits() {
    for folder in [false, true] {
        let mut d = Drive::new(Online::Sftp, |_| {});
        for file in ["P/a.txt", "P/b.txt", "Docs/d.txt"] {
            d.put_online(file, "old", 10_000);
        }
        d.ready(&["P/a.txt", "P/b.txt"]);
        if folder {
            std::fs::remove_dir_all(d.here_path("P")).unwrap();
        } else {
            d.delete_here("P/a.txt");
            d.sync().ok();
            assert_eq!(d.pending_deletes(), ["P/a.txt".to_string()].into());
        }
        let id = d.id();
        d.send(Cmd::SetKeep(id, "P".into(), true));
        d.sync().ok();
        d.check(
            &[
                ("P/a.txt", "old"),
                ("P/b.txt", "old"),
                ("Docs/d.txt", "old"),
            ],
            &[],
        );
        assert!(d.pending_deletes().is_empty());
        d.check_settled();
    }
}

/// After a critical error, bisync has only the backups of its lists.
#[test]
fn on_demand_to_on_after_a_critical_error() {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    for file in ["P/a.txt", "P/b.txt", "Docs/d.txt"] {
        d.put_online(file, "old", 10_000);
    }
    d.ready(&["P/a.txt"]);
    for side in ["path1", "path2"] {
        std::fs::copy(d.list_path(side, "lst"), d.list_path(side, "lst-old")).unwrap();
        std::fs::rename(d.list_path(side, "lst"), d.list_path(side, "lst-err")).unwrap();
    }
    let id = d.id();
    d.send(Cmd::SetKeep(id, "P".into(), true));
    d.sync().ok();
    d.check(
        &[
            ("P/a.txt", "old"),
            ("P/b.txt", "old"),
            ("Docs/d.txt", "old"),
        ],
        &[],
    );
    d.check_settled();
}

/// The account had only files on demand, so bisync has no lists. The name has
/// two Unicode forms, so the file gets no line in them.
#[test]
fn the_first_bisync_keeps_both_versions() {
    let mut d = Drive::new(Online::OneDrive, |a| {
        a.pinned.clear();
        a.root_on_demand = true;
        a.online_only = ["Caf\u{e9}".to_string()].into();
    });
    d.put_online("Caf\u{e9}/a.txt", "old", 10_000);
    d.ready(&["Caf\u{e9}/a.txt"]);
    d.put_here("Caf\u{e9}/a.txt", "edited here", 500);
    d.put_online("Caf\u{e9}/a.txt", "edited online", 100);
    let id = d.id();
    d.send(Cmd::SetKeep(id, "Caf\u{e9}".into(), true));
    d.sync().ok();
    d.check_versions("Caf\u{e9}/a.txt", &["edited here", "edited online"]);
    d.check_settled();
}

/// Files of a folder on demand are deleted online, and the folder goes on
/// before the next sync. bisync must not stop at "too many deletes".
#[test]
fn on_demand_to_on_after_a_delete_online() {
    std::thread::scope(|scope| {
        for kind in [Online::OneDrive, Online::Mega, Online::Sftp] {
            scope.spawn(move || {
                let mut d = Drive::new(kind, |a| a.pinned.clear());
                for file in ["P/a.txt", "P/b.txt", "P/c.txt"] {
                    d.put_online(file, "old", 10_000);
                }
                d.ready(&["P/a.txt", "P/b.txt", "P/c.txt"]);
                d.delete_online("P/a.txt");
                d.delete_online("P/b.txt");
                let id = d.id();
                d.send(Cmd::SetKeep(id, "P".into(), true));
                d.sync().ok();
                d.check(&[("P/c.txt", "old")], &[]);
                d.check_settled();
            });
        }
    });
}

/// The same, but the only downloaded file is deleted online. bisync knows no
/// other file, so the sync is a resync: it brings the file back, and it does
/// not stop.
#[test]
fn on_demand_to_on_after_a_delete_of_the_only_file() {
    std::thread::scope(|scope| {
        for kind in [Online::OneDrive, Online::Mega, Online::Sftp] {
            scope.spawn(move || {
                let mut d = Drive::new(kind, |a| a.pinned.clear());
                for file in ["P/a.txt", "P/b.txt"] {
                    d.put_online(file, "old", 10_000);
                }
                d.ready(&["P/a.txt"]);
                d.delete_online("P/a.txt");
                let id = d.id();
                d.send(Cmd::SetKeep(id, "P".into(), true));
                d.sync().ok();
                assert_eq!(d.here()["P/b.txt"], "old");
                assert_eq!(d.here(), d.online());
                d.check_settled();
            });
        }
    });
}

/// MEGA: the file has two Unicode forms, so it gets no line in the lists, and
/// the first bisync is a resync, in which this computer wins.
#[test]
fn mega_the_first_bisync_keeps_a_change_online() {
    std::thread::scope(|scope| {
        for changed_here in [true, false] {
            scope.spawn(move || {
                let mut d = Drive::new(Online::Mega, |a| {
                    a.pinned.clear();
                    a.online_only = ["P".to_string()].into();
                });
                d.put_online("P/Caf\u{e9}.txt", "old", 10_000);
                d.ready(&["P/Caf\u{e9}.txt"]);
                if changed_here {
                    d.put_here("P/Caf\u{e9}.txt", "edited here", 100);
                }
                d.put_online("P/Caf\u{e9}.txt", "edited online!", 500);
                let id = d.id();
                d.send(Cmd::SetKeep(id, "P".into(), true));
                d.sync().ok();
                let online: Vec<String> = d.online().into_values().collect();
                assert!(online.contains(&"edited online!".into()), "{online:?}");
                if changed_here {
                    assert!(online.contains(&"edited here".into()), "{online:?}");
                }
                d.check_settled();
            });
        }
    });
}

/// Most files of a small folder that is on are deleted: this is normal, so
/// bisync does not stop. With more files, its stop protects them.
#[test]
fn most_files_of_a_small_folder_are_deleted() {
    std::thread::scope(|scope| {
        for kind in [Online::OneDrive, Online::Mega, Online::Sftp] {
            for (count, here) in [(4, true), (4, false), (25, true)] {
                scope.spawn(move || {
                    let mut d = Drive::new(kind, |_| {});
                    let names: Vec<String> =
                        (0..count).map(|i| format!("Docs/{i:02}.txt")).collect();
                    for name in &names {
                        d.put_online(name, "text", 10_000);
                    }
                    d.first_sync();
                    for name in &names[1..] {
                        if here {
                            d.delete_here(name);
                        } else {
                            d.delete_online(name);
                        }
                    }
                    let synced = d.sync();
                    if count > 20 {
                        assert!(!synced.ok, "the stop protects the files");
                        assert_eq!(d.online().len(), count);
                        return;
                    }
                    synced.ok();
                    d.check(&[("Docs/00.txt", "text")], &[]);
                    d.check_settled();
                });
            }
        }
    });
}
