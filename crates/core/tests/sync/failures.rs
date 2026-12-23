//! What a failed or stopped sync leaves: the backups of the bisync lists, the
//! lists that bisync put aside, and the files in its backup folder. The next
//! syncs must delete nothing because of them. Found in a review.

use std::fs;

use crate::host::{Cmd, Ev};
use crate::support::{Drive, Online};

const SIDES: [&str; 2] = ["path1", "path2"];

fn lists(d: &Drive) -> [String; 2] {
    SIDES.map(|side| fs::read_to_string(d.list_path(side, "lst")).unwrap())
}

/// The state after a sync that failed: bisync put the lists aside, and only
/// the backups `old` are left.
fn fail(d: &Drive, old: Option<&[String; 2]>) {
    for (i, side) in SIDES.into_iter().enumerate() {
        fs::rename(d.list_path(side, "lst"), d.list_path(side, "lst-err")).unwrap();
        match old {
            Some(old) => fs::write(d.list_path(side, "lst-old"), &old[i]).unwrap(),
            None => drop(fs::remove_file(d.list_path(side, "lst-old"))),
        }
    }
}

/// The backups still have the lines of the files that DriveCraft freed.
#[test]
fn a_failed_sync_after_keep_only_online() {
    std::thread::scope(|scope| {
        for kind in [Online::OneDrive, Online::Mega, Online::Sftp] {
            scope.spawn(move || {
                let mut d = Drive::new(kind, |_| {});
                for file in ["P/a.txt", "P/b.txt", "P/c.txt", "Docs/d.txt"] {
                    d.put_online(file, "old", 10_000);
                }
                d.ready(&["P/a.txt", "P/b.txt", "P/c.txt"]);
                let old = lists(&d);
                let id = d.id();
                d.sync_after(Cmd::FreeUp(id.clone(), "P/a.txt".into())).ok();
                fail(&d, Some(&old));
                d.send(Cmd::SetKeep(id, "P".into(), true));
                d.sync().ok();
                d.sync().ok();
                assert_eq!(d.online().len(), 4, "{kind:?}: {:?}", d.online());
                assert_eq!(d.here(), d.online());
            });
        }
    });
}

/// The first sync was complete, so there is no backup, and the second one
/// failed. MEGA: the change keeps the size.
#[test]
fn mega_a_change_after_the_lists_were_put_aside() {
    let mut d = Drive::new(Online::Mega, |_| {});
    d.put_online("P/a.txt", "aaaa", 10_000);
    d.put_online("Docs/b.txt", "aaaa", 10_000);
    d.ready(&["P/a.txt"]);
    d.put_here("P/a.txt", "bbbb", 100);
    d.put_here("Docs/b.txt", "bbbb", 100);
    fail(&d, None);
    d.sync().ok();
    assert_eq!(d.online()["P/a.txt"], "bbbb");
    assert_eq!(d.online()["Docs/b.txt"], "bbbb");
    d.check_settled();
}

/// The root is on demand and all folders are off, so the lists have no folder.
/// The last real file goes.
#[test]
fn the_last_file_of_the_root_goes() {
    std::thread::scope(|scope| {
        for free in [true, false] {
            scope.spawn(move || {
                let mut d = Drive::new(Online::OneDrive, |a| {
                    a.pinned.clear();
                    a.online_only.clear();
                    a.root_on_demand = true;
                });
                d.put_online("r.txt", "old", 10_000);
                d.put_online("s.txt", "old", 10_000);
                d.ready(&["r.txt"]);
                d.sync().ok();
                if free {
                    let id = d.id();
                    d.sync_after(Cmd::FreeUp(id, "r.txt".into())).ok();
                } else {
                    d.delete_here("r.txt");
                    d.sync().ok();
                }
                d.sync().ok();
                d.put_here("n.txt", "new", 100);
                d.sync().ok();
                assert_eq!(d.online()["n.txt"], "new");
                assert_eq!(d.online().contains_key("r.txt"), free);
                d.check_settled();
            });
        }
    });
}

/// A sync stopped after bisync moved a local file to its backup folder and
/// removed the empty folder.
#[test]
fn a_stop_after_a_delete_online() {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    for file in ["P/a.txt", "P/sub/x.txt", "Docs/d.txt"] {
        d.put_online(file, file, 10_000);
    }
    d.first_sync();
    d.send(Cmd::Open(d.here_path("P/sub.drivecraft")));
    d.wait("open folder", |ev| {
        matches!(ev, Ev::Opened(_)).then_some(())
    });
    d.download(&["P/a.txt", "P/sub/x.txt"]);
    d.sync().ok();
    d.take_host().quit();
    let replaced = d.data_path("replaced-onedrive");
    fs::create_dir_all(replaced.join("P/sub")).unwrap();
    fs::rename(d.here_path("P/sub/x.txt"), replaced.join("P/sub/x.txt")).unwrap();
    fs::remove_dir(d.here_path("P/sub")).unwrap();
    fs::remove_dir_all(d.online_path("P/sub")).unwrap();
    d.start_engine(&[]);
    d.wait_sync().ok();
    d.sync().ok();
    assert_eq!(d.here().len(), 2);
    assert_eq!(d.here(), d.online());
    assert_eq!(d.trash().into_values().collect::<Vec<_>>(), ["P/sub/x.txt"]);
    assert!(!replaced.exists());
}

/// The sync was complete, but DriveCraft stopped before it moved the deleted
/// file to the Trash. The file must not come back online.
#[test]
fn a_stop_before_the_trash() {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    d.put_online("P/a.txt", "old", 10_000);
    d.put_online("P/b.txt", "old", 10_000);
    d.ready(&["P/a.txt", "P/b.txt"]);
    d.block_trash(true);
    d.delete_online("P/a.txt");
    d.sync();
    d.sync();
    assert!(!d.online().contains_key("P/a.txt"), "it came back");
    d.block_trash(false);
    d.sync().ok();
    assert!(!d.online().contains_key("P/a.txt"), "it came back");
    assert_eq!(d.trash().into_values().collect::<Vec<_>>(), ["old"]);
    d.check_settled();
}

/// The folder goes on while the question about many changes waits.
#[test]
fn on_demand_to_on_while_many_changes_wait() {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    let files: Vec<String> = (0..25).map(|i| format!("P/m{i:02}.txt")).collect();
    for file in &files {
        d.put_online(file, "old", 10_000);
    }
    d.ready(&files.iter().map(String::as_str).collect::<Vec<_>>());
    for file in &files {
        d.put_online(file, "edited online", 100);
    }
    d.sync().ok();
    assert_eq!(d.saved_account().pending_changes.len(), 25);
    let id = d.id();
    d.send(Cmd::SetKeep(id, "P".into(), true));
    d.sync();
    d.sync().ok();
    assert!(d.saved_account().pending_changes.is_empty());
    assert_eq!(d.here().len(), 25, "no conflict copies: {:?}", d.here());
    assert!(d.online().values().all(|t| t == "edited online"));
    d.check_settled();
}
