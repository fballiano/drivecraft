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

/// The user confirmed many changes, and that sync failed. The backups need the
/// lines of these files too: else each file counts as new.
#[test]
fn a_failed_sync_after_the_answer_about_many_changes() {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    let files: Vec<String> = (0..25).map(|i| format!("P/m{i:02}.txt")).collect();
    for file in &files {
        d.put_online(file, "old", 10_000);
    }
    d.ready(&files.iter().map(String::as_str).collect::<Vec<_>>());
    for file in &files {
        d.put_here(file, "edited here", 100);
    }
    d.sync().ok();
    let waiting = d.saved_account().pending_changes;
    assert_eq!(waiting.len(), 25);
    d.sync().ok();
    // The online side does not answer.
    let (online, away) = (d.online_path(""), d.data_path("away"));
    fs::rename(&online, &away).unwrap();
    let id = d.id();
    let failed = d.sync_after(Cmd::ConfirmChanges(id.clone(), waiting.clone()));
    assert!(!failed.ok, "{failed:?}");
    fs::rename(&away, &online).unwrap();
    if d.list_path("path1", "lst").exists() {
        let old = SIDES.map(|s| fs::read_to_string(d.list_path(s, "lst-old")).unwrap());
        fail(&d, Some(&old));
    }
    d.sync_after(Cmd::ConfirmChanges(id, waiting));
    d.sync().ok();
    assert_eq!(d.here().len(), 25, "no conflict copies: {:?}", d.here());
    assert!(d.online().values().all(|t| t == "edited here"));
    d.check_settled();
}

/// A lock file that expired, with the ID of a process that runs now: bisync
/// starts, so the checks of DriveCraft must run too. SFTP has no online trash.
#[test]
fn an_expired_lock_with_the_id_of_another_process() {
    let mut d = Drive::new(Online::Sftp, |_| {});
    for file in ["P/a.txt", "P/b.txt", "P/c.txt"] {
        d.put_online(file, "old", 10_000);
    }
    d.ready(&["P/a.txt", "P/b.txt", "P/c.txt"]);
    let list = d.list_path("path1", "lst");
    let lock = list.to_string_lossy().replace(".path1.lst", ".lck");
    let text = format!(
        r#"{{"Session":"","PID":"{}","TimeRenewed":"2026-01-01T00:00:00Z","TimeExpires":"2026-01-01T00:02:00Z"}}"#,
        std::process::id()
    );
    fs::write(lock, text).unwrap();
    d.delete_here("P/a.txt");
    d.sync().ok();
    assert!(
        d.online().contains_key("P/a.txt"),
        "deleted without a question"
    );
    assert_eq!(d.pending_deletes(), ["P/a.txt".to_string()].into());
}

/// A sync stopped, and then the user signs out: no file waits for the next
/// account with the same ID.
#[test]
fn a_sign_out_after_a_stop() {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    for file in ["P/a.txt", "Docs/x.txt"] {
        d.put_online(file, file, 10_000);
    }
    d.ready(&["P/a.txt"]);
    let replaced = d.data_path("replaced-onedrive");
    let deleted = d.data_path("deleted-onedrive");
    for (file, to) in [
        ("Docs/x.txt", replaced.join("Docs/x.txt")),
        ("P/a.txt", deleted.join("0/P/a.txt")),
    ] {
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::rename(d.here_path(file), to).unwrap();
    }
    let id = d.id();
    d.forget_events();
    d.send(Cmd::SignOutKeep(id));
    d.wait("sign-out", |ev| {
        matches!(ev, Ev::Accounts(0, _)).then_some(())
    });
    assert_eq!(d.here()["Docs/x.txt"], "Docs/x.txt");
    assert_eq!(d.trash().into_values().collect::<Vec<_>>(), ["P/a.txt"]);
    assert!(!replaced.exists() && !deleted.exists());
}

/// A deleted file waits for the Trash, and the state of its path changes.
#[test]
fn the_trash_after_a_change_at_the_same_path() {
    std::thread::scope(|scope| {
        for new_file in [true, false] {
            scope.spawn(move || {
                let mut d = Drive::new(Online::OneDrive, |_| {});
                d.put_online("P/a.txt", "old", 10_000);
                d.put_online("P/b.txt", "other", 10_000);
                d.ready(&["P/a.txt", "P/b.txt"]);
                d.block_trash(true);
                d.delete_online("P/a.txt");
                d.sync();
                d.block_trash(false);
                if new_file {
                    d.put_here("P/a.txt", "new", 100);
                    d.sync().ok();
                } else {
                    let id = d.id();
                    d.send(Cmd::SetKeep(id, "P".into(), true));
                    d.sync().ok();
                }
                assert_eq!(d.trash().into_values().collect::<Vec<_>>(), ["old"]);
                assert_eq!(d.online().contains_key("P/a.txt"), new_file);
                d.check_settled();
            });
        }
    });
}

/// The failed sync uploaded a change, and the lists are older than it. Without
/// hashes, the same size and time on both sides is no conflict.
#[test]
fn an_upload_before_the_lists_were_put_aside() {
    let mut d = Drive::new(Online::Sftp, |_| {});
    d.put_online("P/a.txt", "old", 10_000);
    d.put_online("Docs/b.txt", "old", 10_000);
    d.ready(&["P/a.txt"]);
    for file in ["P/a.txt", "Docs/b.txt"] {
        d.put_here(file, "edited", 100);
        d.put_online(file, "edited", 100);
    }
    fail(&d, None);
    d.sync().ok();
    d.check(&[("P/a.txt", "edited"), ("Docs/b.txt", "edited")], &[]);
    d.check_settled();
}

/// The question about many changes waits, and an error puts the lists aside
/// without a backup. The question stays, and nothing uploads before the answer.
#[test]
fn many_changes_wait_while_the_lists_are_put_aside() {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    let files: Vec<String> = (0..25).map(|i| format!("P/m{i:02}.txt")).collect();
    for file in &files {
        d.put_online(file, "old", 10_000);
    }
    d.ready(&files.iter().map(String::as_str).collect::<Vec<_>>());
    for file in &files {
        d.put_here(file, "edited here", 100);
    }
    d.sync().ok();
    fail(&d, None);
    for _ in 0..2 {
        d.sync().ok();
        assert_eq!(d.saved_account().pending_changes.len(), 25);
        assert!(d.online().values().all(|t| t == "old"), "no answer yet");
    }
    let (id, waiting) = (d.id(), d.saved_account().pending_changes);
    d.sync_after(Cmd::ConfirmChanges(id, waiting)).ok();
    assert_eq!(d.here().len(), 25, "no conflict copies: {:?}", d.here());
    assert!(d.online().values().all(|t| t == "edited here"));
    d.check_settled();
}
