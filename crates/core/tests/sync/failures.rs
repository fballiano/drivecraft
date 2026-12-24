//! What a failed or stopped sync leaves: the backups of the bisync lists, the
//! lists that bisync put aside, and the files in its backup folder. The next
//! syncs must delete nothing because of them. Found in a review.

use std::fs;

use crate::host::{Cmd, Ev, kill};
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

/// The process ID of rclone. An rclone that does not answer is no new one.
fn pid(d: &mut Drive) -> u32 {
    d.host().rclone_pid().expect("rclone answers")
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

/// The same stop, and a program then writes a new file at the path. The old
/// content still goes to the Trash.
#[test]
fn a_new_file_after_a_stop() {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    d.put_online("P/a.txt", "old", 10_000);
    d.put_online("P/b.txt", "b", 10_000);
    d.ready(&["P/a.txt", "P/b.txt"]);
    d.take_host().quit();
    let replaced = d.data_path("replaced-onedrive");
    fs::create_dir_all(replaced.join("P")).unwrap();
    fs::rename(d.here_path("P/a.txt"), replaced.join("P/a.txt")).unwrap();
    d.delete_online("P/a.txt");
    d.put_here("P/a.txt", "another file", 10);
    d.start_engine(&[]);
    d.wait_sync().ok();
    d.sync().ok();
    assert_eq!(d.trash().into_values().collect::<Vec<_>>(), ["old"]);
    assert_eq!(d.online()["P/a.txt"], "another file");
    d.check_settled();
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

/// A program writes a new file at the path of a file that bisync just deleted.
/// The deleted content still goes to the Trash.
#[test]
fn a_new_file_before_the_trash() {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    d.put_online("P/a.txt", "old", 10_000);
    d.put_online("P/b.txt", "old b", 10_000);
    d.ready(&["P/a.txt", "P/b.txt"]);
    d.delete_online("P/a.txt");
    d.put_online("P/b.txt", "new b", 100);
    let id = d.id();
    d.forget_events();
    d.send(Cmd::Sync(id));
    let start = std::time::Instant::now();
    while d.here_path("P/a.txt").exists() {
        assert!(start.elapsed().as_secs() < 60, "not deleted");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    d.put_here("P/a.txt", "another file", 10);
    d.wait_sync().ok();
    assert_eq!(d.trash().into_values().collect::<Vec<_>>(), ["old"]);
    d.sync().ok();
    assert_eq!(d.online()["P/a.txt"], "another file");
    assert_eq!(d.online()["P/b.txt"], "new b");
}

/// The folder goes on while the question about many changes waits. That is no
/// answer: the changes still wait. After the answer, they sync.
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
    let id = d.id();
    d.send(Cmd::SetKeep(id.clone(), "P".into(), true));
    for _ in 0..2 {
        d.sync().ok();
        assert_eq!(d.saved_account().pending_changes.len(), 25);
        assert!(d.here().values().all(|t| t == "old"), "no answer yet");
    }
    let waiting = d.saved_account().pending_changes;
    d.sync_after(Cmd::ConfirmChanges(id, waiting)).ok();
    assert_eq!(d.here().len(), 25, "no conflict copies: {:?}", d.here());
    assert!(d.here().values().all(|t| t == "edited online"));
    assert!(d.saved_account().pending_changes.is_empty());
    d.check_settled();
}

/// The user reads the question about changed files, and then the files are
/// deleted online. The answer was not about a delete, so the question comes
/// again.
#[test]
fn an_answer_about_changes_is_no_answer_about_deletes() {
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
    for file in &files {
        d.delete_online(file);
    }
    let (id, waiting) = (d.id(), d.saved_account().pending_changes);
    d.sync_after(Cmd::ConfirmChanges(id.clone(), waiting)).ok();
    assert_eq!(d.here().len(), 25, "deleted without a question");
    let waiting = d.saved_account().pending_changes;
    assert_eq!(waiting.len(), 25);
    d.sync_after(Cmd::ConfirmChanges(id, waiting)).ok();
    assert!(d.here().is_empty() && d.online().is_empty());
    assert_eq!(d.trash().len(), 25);
    d.check_settled();
}

/// A sync stopped, and then the account gets another folder: the files that
/// bisync moved away go back to the old folder, not to the new one.
#[test]
fn a_new_account_folder_after_a_stop() {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    for file in ["P/a.txt", "Docs/x.txt", "Docs/y.txt"] {
        d.put_online(file, file, 10_000);
    }
    d.ready(&["P/a.txt"]);
    let replaced = d.data_path("replaced-onedrive");
    fs::create_dir_all(replaced.join("Docs")).unwrap();
    fs::rename(d.here_path("Docs/x.txt"), replaced.join("Docs/x.txt")).unwrap();
    d.delete_online("Docs/x.txt");
    let new = d.here_path("").with_file_name("Another folder");
    fs::create_dir_all(&new).unwrap();
    let id = d.id();
    d.send(Cmd::SetFolder(id, new.clone()));
    d.sync().ok();
    assert!(
        d.here_path("Docs/x.txt").exists(),
        "it is not in the old folder"
    );
    assert!(
        !d.online().contains_key("Docs/x.txt"),
        "it came back online"
    );
    assert!(new.join("Docs/y.txt").exists() && !new.join("Docs/x.txt").exists());
}

/// The user confirmed many changes, and that sync failed. The backups need the
/// lines of these files too: else each file counts as new.
#[cfg(unix)]
#[test]
fn a_failed_sync_after_the_answer_about_many_changes() {
    use std::os::unix::fs::PermissionsExt;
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
    // The online side refuses the uploads.
    let folder = d.online_path("P");
    let writable = |mode| fs::set_permissions(&folder, PermissionsExt::from_mode(mode)).unwrap();
    writable(0o555);
    let id = d.id();
    let failed = d.sync_after(Cmd::ConfirmChanges(id.clone(), waiting.clone()));
    assert!(!failed.ok, "{failed:?}");
    writable(0o755);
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
    d.wait("sign-out", |ev| matches!(ev, Ev::Accounts(0)).then_some(()));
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

/// The sync was complete, but the backup folder of bisync stayed (for example,
/// another program had a file open). A deleted file has no line in the lists,
/// so it goes to the Trash and does not come back.
#[test]
fn the_backup_folder_stays_after_a_complete_sync() {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    d.put_online("P/a.txt", "deleted online", 10_000);
    d.put_online("P/b.txt", "old", 10_000);
    d.ready(&["P/a.txt", "P/b.txt"]);
    d.delete_online("P/a.txt");
    d.sync().ok();
    let replaced = d.data_path("replaced-onedrive");
    fs::create_dir_all(replaced.join("P")).unwrap();
    fs::remove_dir_all(d.data_path("../../Trash")).unwrap();
    fs::write(replaced.join("P/a.txt"), "deleted online").unwrap();
    d.sync().ok();
    d.sync().ok();
    d.check(&[("P/b.txt", "old")], &[]);
    assert_eq!(
        d.trash().into_values().collect::<Vec<_>>(),
        ["deleted online"]
    );
    d.check_settled();
}

/// Many files change here at the same time: some are deleted, and some are
/// edited. Each part alone is small, but together they need an answer.
#[test]
fn many_changes_of_two_kinds() {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    let files: Vec<String> = (0..30).map(|i| format!("P/m{i:02}.txt")).collect();
    for file in &files {
        d.put_online(file, "old", 10_000);
    }
    d.ready(&files.iter().map(String::as_str).collect::<Vec<_>>());
    let (deleted, edited) = files.split_at(15);
    for (gone, edit) in deleted.iter().zip(edited) {
        d.delete_here(gone);
        d.put_here(edit, "edited here", 100);
    }
    for _ in 0..2 {
        d.sync().ok();
        assert_eq!(d.online().len(), 30, "deleted without an answer");
        assert!(d.online().values().all(|t| t == "old"), "no answer yet");
        assert_eq!(d.pending_deletes().len(), 15);
        assert_eq!(d.saved_account().pending_changes.len(), 15);
    }
    let (id, waiting) = (d.id(), d.saved_account().pending_changes);
    d.sync_after(Cmd::ConfirmChanges(id, waiting)).ok();
    assert_eq!(
        d.online().values().filter(|t| *t == "edited here").count(),
        15
    );
    let waiting = d.pending_deletes();
    d.answer(waiting, true);
    d.sync().ok();
    assert_eq!(d.online().len(), 15);
    assert_eq!(d.here(), d.online());
}

/// The same with edits online: DriveCraft asks before it deletes online.
#[test]
fn deletes_here_and_edits_online() {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    let files: Vec<String> = (0..30).map(|i| format!("P/m{i:02}.txt")).collect();
    for file in &files {
        d.put_online(file, "old", 10_000);
    }
    d.ready(&files.iter().map(String::as_str).collect::<Vec<_>>());
    let (deleted, edited) = files.split_at(15);
    for (gone, edit) in deleted.iter().zip(edited) {
        d.delete_here(gone);
        d.put_online(edit, "edited online", 100);
    }
    d.sync().ok();
    assert_eq!(d.online().len(), 30, "deleted without an answer");
    assert_eq!(d.pending_deletes().len(), 15);
    assert_eq!(d.saved_account().pending_changes.len(), 15);
}

/// 25 downloaded files in `P`.
fn many_files(kind: Online, env: &[(&str, &str)]) -> (Drive, Vec<String>) {
    let mut d = Drive::new(kind, |_| {});
    let files: Vec<String> = (0..25).map(|i| format!("P/m{i:02}.txt")).collect();
    for file in &files {
        d.put_online(file, "old", 10_000);
    }
    d.ready(&files.iter().map(String::as_str).collect::<Vec<_>>());
    if !env.is_empty() {
        d.take_host().quit();
        d.start_engine(env);
        d.wait_sync().ok();
    }
    (d, files)
}

/// The folder goes on, the files are deleted online, and only then the user
/// answers the question about the edits.
#[test]
fn an_answer_about_changes_after_on() {
    let (mut d, files) = many_files(Online::OneDrive, &[]);
    for file in &files {
        d.put_online(file, "edited online", 100);
    }
    d.sync().ok();
    let id = d.id();
    d.send(Cmd::SetKeep(id.clone(), "P".into(), true));
    d.sync().ok();
    let waiting = d.saved_account().pending_changes;
    assert_eq!(waiting.len(), 25);
    for file in &files {
        d.delete_online(file);
    }
    d.sync_after(Cmd::ConfirmChanges(id, waiting)).ok();
    assert_eq!(d.here().len(), 25, "deleted without a question");
    assert_eq!(d.saved_account().pending_changes.len(), 25);
}

/// Both sides have other content with the same size and time: that does not
/// show that a sync sent it.
#[test]
fn many_changes_with_the_same_size_and_time() {
    let (mut d, files) = many_files(Online::OneDrive, &[]);
    for file in &files {
        d.put_here(file, "edited here", 100);
        d.put_online(file, "edited away", 100);
    }
    d.sync().ok();
    assert_eq!(d.saved_account().pending_changes.len(), 25);
}

/// MEGA: the answer comes during the upload before a full resync. The changes
/// keep the size, so the resync does not find them.
#[test]
fn mega_an_answer_during_the_upload_before_a_resync() {
    let (mut d, files) = many_files(Online::Mega, &[("RCLONE_BWLIMIT", "300k")]);
    d.put_online("Docs/big.txt", &"a".repeat(1_500_000), 10_000);
    d.sync().ok();
    for file in &files {
        d.put_here(file, "new", 100);
    }
    d.sync().ok();
    let waiting = d.saved_account().pending_changes;
    assert_eq!(waiting.len(), 25);
    d.put_here("Docs/big.txt", &"b".repeat(1_500_000), 100);
    let id = d.id();
    d.send(Cmd::Resync(id.clone()));
    d.wait_transfer();
    d.forget_events();
    d.send(Cmd::ConfirmChanges(id, waiting));
    d.wait_answer();
    let big = &d.online()["Docs/big.txt"];
    assert!(*big != d.here()["Docs/big.txt"], "the upload ended before");
    d.wait_sync().ok();
    d.sync().ok();
    for file in &files {
        assert_eq!(d.online()[file], "new", "{file}");
    }
    d.check_settled();
}

/// MEGA: a file that uploaded before a full resync changes again during the
/// upload of a large file, and keeps its size.
#[test]
fn mega_an_edit_during_the_upload_before_a_resync() {
    let mut d = Drive::new(Online::Mega, |_| {});
    let (old, new) = ("a".repeat(1_500_000), "b".repeat(1_500_000));
    d.put_online("Docs/a.txt", "one", 10_000);
    d.put_online("Docs/big.txt", &old, 10_000);
    d.first_sync();
    d.take_host().quit();
    d.start_engine(&[("RCLONE_BWLIMIT", "300k")]);
    d.wait_sync().ok();
    d.put_here("Docs/a.txt", "two", 200);
    d.put_here("Docs/big.txt", &new, 100);
    let id = d.id();
    d.forget_events();
    d.send(Cmd::Resync(id));
    d.wait_online("Docs/a.txt", "two");
    d.put_here("Docs/a.txt", "six", 50);
    assert!(d.online()["Docs/big.txt"] != new, "the upload ended");
    d.wait_sync().ok();
    // The edit during the sync is a local change for the next one.
    let before = pid(&mut d);
    d.sync().ok();
    assert_ne!(pid(&mut d), before);
    assert_eq!(d.online()["Docs/a.txt"], "six");
    assert!(d.online()["Docs/big.txt"] == new);
    d.check_settled();
}

/// The same, but DriveCraft cannot correct the list after the resync. The sync
/// must not end as complete: the list then has the time of the new edit.
#[test]
fn mega_the_list_correction_fails() {
    let mut d = Drive::new(Online::Mega, |_| {});
    let text = |c: &str| c.repeat(1_500_000);
    d.put_online("Docs/a.txt", "000", 10_000);
    d.put_online("Docs/big.txt", &text("z"), 10_000);
    d.first_sync();
    d.take_host().quit();
    d.start_engine(&[("RCLONE_BWLIMIT", "300k")]);
    d.wait_sync().ok();
    let list = d.list_path("path1", "lst");
    let lock = list.to_string_lossy().replace(".path1.lst", ".lck");
    let lock = std::path::PathBuf::from(lock);
    let aside = list.with_extension("aside");
    let mut last = String::new();
    // DriveCraft can read the list before the test moves it: then again.
    let failed = (1..=5).any(|n| {
        d.put_here("Docs/a.txt", &format!("{n}aa"), 1000 - n * 100);
        d.put_here("Docs/big.txt", &text(&n.to_string()), 1000 - n * 100);
        let id = d.id();
        d.forget_events();
        d.send(Cmd::Resync(id));
        d.wait_online("Docs/a.txt", &format!("{n}aa"));
        last = format!("{n}bb");
        d.put_here("Docs/a.txt", &last, 950 - n * 100);
        for there in [true, false] {
            let start = std::time::Instant::now();
            while lock.exists() != there {
                assert!(start.elapsed().as_secs() < 60, "no resync");
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
        fs::rename(&list, &aside).unwrap();
        let ok = d.wait_sync().ok;
        fs::rename(&aside, &list).unwrap();
        !ok
    });
    assert!(failed, "the sync ended as complete");
    d.sync().ok();
    assert_eq!(d.online()["Docs/a.txt"], last);
    d.check_settled();
}

/// The approved changes are online, and another sync starts at once. They are
/// no changes any more, so one new edit gives no question.
#[test]
fn one_edit_after_an_answer() {
    let (mut d, files) = many_files(Online::OneDrive, &[("RCLONE_BWLIMIT", "300k")]);
    d.put_online("P/z.txt", "old", 10_000);
    d.sync().ok();
    d.download(&["P/z.txt"]);
    d.sync().ok();
    for file in &files {
        d.put_here(file, "edited here", 100);
    }
    d.sync().ok();
    let waiting = d.saved_account().pending_changes;
    assert_eq!(waiting.len(), 25);
    d.put_here("Docs/big.txt", &"b".repeat(1_500_000), 100);
    let id = d.id();
    d.forget_events();
    d.send(Cmd::ConfirmChanges(id.clone(), waiting));
    d.wait_transfer();
    d.put_here("P/z.txt", "one edit", 50);
    d.send(Cmd::Sync(id));
    d.wait_sync().ok();
    d.wait_sync().ok();
    assert!(
        d.saved_account().pending_changes.is_empty(),
        "a new question"
    );
    assert_eq!(d.online()["P/z.txt"], "one edit");
    d.check_settled();
}

/// MEGA: the answer comes while the lists are aside without a backup. The
/// edits keep the size, so only the held lines show them.
#[test]
fn mega_an_answer_while_the_lists_are_put_aside() {
    let (mut d, files) = many_files(Online::Mega, &[]);
    for file in &files {
        d.put_here(file, "new", 100);
    }
    d.sync().ok();
    let waiting = d.saved_account().pending_changes;
    assert_eq!(waiting.len(), 25);
    fail(&d, None);
    let id = d.id();
    d.sync_after(Cmd::ConfirmChanges(id, waiting)).ok();
    d.sync().ok();
    assert!(d.online().values().all(|t| t == "new"), "{:?}", d.online());
    d.check_settled();
}

/// A sign-out removes the state of the files on demand: the next account can
/// have the same ID.
#[test]
fn a_sign_out_while_many_changes_wait() {
    let (mut d, files) = many_files(Online::OneDrive, &[]);
    for file in &files {
        d.delete_online(file);
    }
    d.sync().ok();
    assert_eq!(d.saved_account().pending_changes.len(), 25);
    let state = d.settings_path("ondemand-onedrive.json");
    assert!(state.exists());
    let id = d.id();
    d.forget_events();
    d.send(Cmd::SignOutKeep(id));
    d.wait("sign-out", |ev| matches!(ev, Ev::Accounts(0)).then_some(()));
    assert!(!state.exists());
    assert_eq!(d.here().len(), 25);
}

/// The server does not answer: that is no change of the files.
#[test]
fn no_question_without_a_connection() {
    let quick = [("RCLONE_LOW_LEVEL_RETRIES", "1"), ("RCLONE_RETRIES", "1")];
    let (mut d, _) = many_files(Online::Sftp, &quick);
    d.stop_server();
    assert!(!d.sync().ok);
    assert!(d.saved_account().pending_changes.is_empty());
}

/// Many files change after an error put the lists aside. The question stays
/// after the full resync too.
#[test]
fn many_changes_after_the_lists_were_put_aside() {
    let (mut d, files) = many_files(Online::OneDrive, &[]);
    fail(&d, None);
    for file in &files {
        d.put_here(file, "edited here", 100);
    }
    for _ in 0..3 {
        d.sync().ok();
        assert_eq!(d.saved_account().pending_changes.len(), 25);
        assert!(d.online().values().all(|t| t == "old"), "no answer yet");
    }
    let (id, waiting) = (d.id(), d.saved_account().pending_changes);
    d.sync_after(Cmd::ConfirmChanges(id, waiting)).ok();
    assert_eq!(d.online().len(), 25, "{:?}", d.online());
    assert!(d.online().values().all(|t| t == "edited here"));
    d.check_settled();
}

/// The user answers and quits before the end of that sync. The folder is on,
/// so bisync stops at many deletes without the answer.
#[test]
fn a_quit_after_the_answer() {
    let (mut d, files) = many_files(Online::OneDrive, &[]);
    for file in &files {
        d.delete_online(file);
    }
    d.sync().ok();
    let id = d.id();
    d.send(Cmd::SetKeep(id.clone(), "P".into(), true));
    d.sync().ok();
    let waiting = d.saved_account().pending_changes;
    assert_eq!(waiting.len(), 25);
    d.send(Cmd::ConfirmChanges(id, waiting));
    d.wait_answer();
    d.take_host().quit();
    d.start_engine(&[]);
    d.wait_sync();
    d.sync().ok();
    assert!(d.here().is_empty(), "{:?}", d.here());
    assert!(d.online().is_empty(), "{:?}", d.online());
}

/// MEGA: a program writes a file of a fixed size all the time. A full resync
/// ends anyway, and the last version goes online. The program does not empty
/// the file first: the WebDAV client of rclone (the real MEGA does not use it)
/// then waits for its time limit of 5 minutes, also without DriveCraft.
#[test]
fn mega_a_file_that_changes_all_the_time() {
    let mut d = Drive::new(Online::Mega, |_| {});
    d.put_online("Docs/state.txt", "0000", 10_000);
    d.put_online("Docs/other.txt", "old", 10_000);
    d.first_sync();
    let path = d.here_path("Docs/state.txt");
    fs::write(&path, "0001").unwrap();
    let stop = std::sync::atomic::AtomicBool::new(false);
    let ordering = std::sync::atomic::Ordering::Relaxed;
    let write = |text: String| {
        use std::io::Write;
        let file = fs::OpenOptions::new().write(true).open(&path);
        file.unwrap().write_all(text.as_bytes()).unwrap();
    };
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for n in 2.. {
                if stop.load(ordering) || n > 3_000 {
                    break;
                }
                write(format!("{n:04}"));
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        });
        let start = std::time::Instant::now();
        let id = d.id();
        let synced = d.sync_after(Cmd::Resync(id));
        stop.store(true, ordering);
        assert!(start.elapsed().as_secs() < 30, "the program stopped first");
        synced.ok();
    });
    d.sync().ok();
    assert_eq!(d.online(), d.here());
    d.check_settled();
}

/// A rename of a folder with many downloaded files is no question.
#[test]
fn a_rename_of_a_folder_with_many_files() {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    let files: Vec<String> = (0..25).map(|i| format!("P/Old/m{i:02}.txt")).collect();
    for file in &files {
        d.put_online(file, "old", 10_000);
    }
    d.first_sync();
    d.send(Cmd::Open(d.here_path("P/Old.drivecraft")));
    d.wait("open folder", |ev| {
        matches!(ev, Ev::Opened(_)).then_some(())
    });
    d.download(&files.iter().map(String::as_str).collect::<Vec<_>>());
    d.sync().ok();
    fs::rename(d.here_path("P/Old"), d.here_path("P/New")).unwrap();
    d.sync().ok();
    assert!(d.saved_account().pending_changes.is_empty());
    d.sync().ok();
    assert_eq!(d.online().len(), 25);
    assert!(d.online().keys().all(|p| p.starts_with("P/New/")));
    assert_eq!(d.here(), d.online());
}

/// The approved changes are online. When a later sync fails, bisync reads its
/// backups, and they must not be older than the last complete sync.
#[test]
fn a_failed_sync_after_approved_changes() {
    let (mut d, files) = many_files(Online::OneDrive, &[]);
    for file in &files {
        d.put_here(file, "edited here", 100);
    }
    d.sync().ok();
    let (id, waiting) = (d.id(), d.saved_account().pending_changes);
    d.sync_after(Cmd::ConfirmChanges(id, waiting)).ok();
    let old = SIDES.map(|s| fs::read_to_string(d.list_path(s, "lst-old")).unwrap());
    fail(&d, Some(&old));
    d.sync().ok();
    assert!(d.saved_account().pending_changes.is_empty(), "asked again");
    d.check_settled();
}

/// The question waits, and the user selects another folder: first the answer.
#[test]
fn a_new_account_folder_while_many_changes_wait() {
    let (mut d, files) = many_files(Online::OneDrive, &[]);
    for file in &files {
        d.put_here(file, "edited here", 100);
    }
    d.sync().ok();
    let folder = d.saved_account().local_dir;
    let new = d.here_path("").with_file_name("Another folder");
    fs::create_dir_all(&new).unwrap();
    let id = d.id();
    d.send(Cmd::SetFolder(id, new));
    d.sync().ok();
    assert_eq!(d.saved_account().local_dir, folder);
    assert_eq!(d.saved_account().pending_changes.len(), 25);
    assert!(d.online().values().all(|t| t == "old"));
}

/// The folder goes off, and the user answers during the sync before that. The
/// approved edits did not sync yet, so their files must stay.
#[test]
fn an_answer_while_the_folder_goes_off() {
    let (mut d, files) = many_files(Online::OneDrive, &[("RCLONE_BWLIMIT", "300k")]);
    for file in &files {
        d.put_here(file, "edited here", 100);
    }
    d.sync().ok();
    let waiting = d.saved_account().pending_changes;
    assert_eq!(waiting.len(), 25);
    d.put_here("Docs/big.txt", &"b".repeat(1_500_000), 100);
    let id = d.id();
    d.forget_events();
    d.send(Cmd::SetKeep(id.clone(), "P".into(), false));
    d.send(Cmd::Sync(id.clone()));
    d.wait_transfer();
    d.send(Cmd::ConfirmChanges(id, waiting));
    d.wait_answer();
    d.wait_sync();
    d.sync();
    d.sync().ok();
    for file in &files {
        assert_eq!(d.online()[file], "edited here", "{file}");
    }
}

/// Linux: an open folder gets a new letter case, or a new Unicode form,
/// online. The server then does not know the old name, and the next syncs
/// must not stop at it.
#[cfg(target_os = "linux")]
#[test]
fn an_open_folder_with_many_files_gets_another_form_online() {
    std::thread::scope(|scope| {
        for (old, new) in [("sub", "SUB"), ("Caf\u{e9}", "Cafe\u{301}")] {
            scope.spawn(move || {
                let mut d = Drive::new(Online::OneDrive, |_| {});
                let mut files: Vec<String> = (0..25).map(|i| format!("P/m{i:02}.txt")).collect();
                files.push(format!("P/{old}/s.txt"));
                for file in &files {
                    d.put_online(file, "old", 10_000);
                }
                d.first_sync();
                d.send(Cmd::Open(d.here_path(&format!("P/{old}.drivecraft"))));
                d.wait("open folder", |ev| {
                    matches!(ev, Ev::Opened(_)).then_some(())
                });
                d.download(&files.iter().map(String::as_str).collect::<Vec<_>>());
                d.sync().ok();
                let path = |name: &str| d.online_path("P").join(name);
                fs::rename(path(old), path(new)).unwrap();
                d.put_here("P/m00.txt", "edited here", 100);
                // bisync stops one time at a new Unicode form of a folder.
                d.sync();
                d.sync().ok();
                d.sync().ok();
                assert_eq!(d.online().len(), 26, "{:?}", d.online());
                assert_eq!(d.online()["P/m00.txt"], "edited here");
                assert!(d.pending_deletes().is_empty());
            });
        }
    });
}

/// Linux: the names of the folder and its subfolder have the NFD form online. The question waits,
/// and the folder goes on.
#[cfg(target_os = "linux")]
#[test]
fn many_changes_in_a_folder_with_an_nfd_name() {
    let name = "Cafe\u{301}";
    let mut d = Drive::new(Online::OneDrive, |a| {
        a.online_only.insert(name.into());
    });
    let sub = "de\u{301}tails";
    let files: Vec<String> = (0..25)
        .map(|i| match i % 2 {
            0 => format!("{name}/m{i:02}.txt"),
            _ => format!("{name}/{sub}/m{i:02}.txt"),
        })
        .collect();
    for file in &files {
        d.put_online(file, "old", 10_000);
    }
    d.first_sync();
    d.send(Cmd::Open(d.here_path(&format!("{name}/{sub}.drivecraft"))));
    d.wait("open folder", |ev| {
        matches!(ev, Ev::Opened(_)).then_some(())
    });
    d.download(&files.iter().map(String::as_str).collect::<Vec<_>>());
    d.sync().ok();
    for file in &files {
        d.put_online(file, "edited online", 100);
    }
    d.sync().ok();
    assert_eq!(d.saved_account().pending_changes.len(), 25);
    let id = d.id();
    d.send(Cmd::SetKeep(id.clone(), name.into(), true));
    d.sync().ok();
    let waiting = d.saved_account().pending_changes;
    assert_eq!(waiting.len(), 25);
    d.sync_after(Cmd::ConfirmChanges(id, waiting)).ok();
    assert_eq!(d.here().len(), 25);
    assert!(d.here().values().all(|t| t == "edited online"));
}

/// Linux: an open folder gets another Unicode form online, and then new files.
/// Their placeholders must download, and a delete must go online.
#[cfg(target_os = "linux")]
#[test]
fn new_files_in_a_folder_with_another_form_online() {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    d.put_online("P/Caf\u{e9}/a.txt", "a", 10_000);
    d.first_sync();
    d.send(Cmd::Open(d.here_path("P/Caf\u{e9}.drivecraft")));
    d.wait("open folder", |ev| {
        matches!(ev, Ev::Opened(_)).then_some(())
    });
    let path = |name: &str| d.online_path("P").join(name);
    fs::rename(path("Caf\u{e9}"), path("Cafe\u{301}")).unwrap();
    for name in ["new", "gone"] {
        d.put_online(&format!("P/Cafe\u{301}/{name}.txt"), name, 1000);
    }
    // bisync stops one time at a new Unicode form of a folder.
    d.sync();
    d.sync().ok();
    d.download(&["P/Caf\u{e9}/new.txt"]);
    assert_eq!(d.here()["P/Caf\u{e9}/new.txt"], "new");
    assert_eq!(fs::read_dir(d.here_path("P")).unwrap().count(), 1);
    // The new name of the folder is on this computer too.
    fs::remove_file(d.here_path("P/Cafe\u{301}/gone.txt.drivecraft")).unwrap();
    d.sync().ok();
    assert!(!d.online().contains_key("P/Caf\u{e9}/gone.txt"));
}

/// rclone keeps the file tree of MEGA in memory, and sees a change online a few
/// seconds late (measured with a real account). A sync that uploads then
/// overwrites a newer file. So such a sync gets a new rclone, which reads the
/// tree again; a sync without local changes does not.
#[test]
fn mega_reads_the_file_tree_again_before_an_upload() {
    for (kind, new) in [(Online::Mega, true), (Online::Sftp, false)] {
        let mut d = Drive::new(kind, |_| {});
        d.put_online("P/a.txt", "a", 10_000);
        d.put_online("Docs/b.txt", "b", 10_000);
        d.first_sync();
        d.sync().ok();
        let first = pid(&mut d);
        d.put_online("Docs/c.txt", "c", 5_000);
        d.sync().ok();
        assert_eq!(pid(&mut d), first, "{kind:?}: no local change");
        d.put_here("Docs/b.txt", "edited", 100);
        d.sync().ok();
        let second = pid(&mut d);
        assert_eq!(first != second, new, "{kind:?}: an edit");
        assert_eq!(d.online()["Docs/b.txt"], "edited");
        d.delete_here("Docs/c.txt");
        d.sync().ok();
        let third = pid(&mut d);
        assert_eq!(second != third, new, "{kind:?}: a delete");
        d.download(&["P/a.txt"]);
        d.sync().ok();
        assert_eq!(pid(&mut d), third, "{kind:?}: a download");
        d.check_settled();
    }
}

/// The same for the other local changes: a deleted placeholder, and a folder
/// with files that the user switches on.
#[test]
fn mega_other_local_changes_get_a_new_rclone() {
    let mut d = Drive::new(Online::Mega, |_| {});
    for file in ["P/a.txt", "P/b.txt", "Docs/c.txt", "Off/d.txt"] {
        d.put_online(file, "old", 10_000);
    }
    d.put_online("P/e.txt", "e", 10_000);
    d.first_sync();
    d.sync().ok();
    let mut last = pid(&mut d);
    d.sync().ok();
    assert_eq!(pid(&mut d), last, "no change");
    fs::remove_file(d.here_path("P/a.txt.drivecraft")).unwrap();
    d.sync().ok();
    assert_ne!(pid(&mut d), last, "a deleted placeholder");
    assert!(!d.online().contains_key("P/a.txt"));
    d.sync().ok();
    // Two placeholders change places. Nothing changes online, but DriveCraft
    // must see that with the current tree.
    last = pid(&mut d);
    let path = |name: &str| d.here_path(&format!("P/{name}.txt.drivecraft"));
    let (b, e, other) = (path("b"), path("e"), path("other"));
    fs::rename(&b, &other).unwrap();
    fs::rename(&e, &b).unwrap();
    fs::rename(&other, &e).unwrap();
    d.sync().ok();
    assert_ne!(pid(&mut d), last, "two placeholders");
    assert_eq!(d.online()["P/e.txt"], "e");
    // An empty folder that the user opened gets another name.
    fs::create_dir_all(d.online_path("P/open")).unwrap();
    d.sync().ok();
    let folder = d.here_path("P/open.drivecraft");
    d.send(Cmd::Open(folder));
    d.sync().ok();
    d.sync().ok();
    assert!(d.here_path("P/open").is_dir());
    last = pid(&mut d);
    d.sync().ok();
    assert_eq!(pid(&mut d), last, "an open folder");
    fs::rename(d.here_path("P/open"), d.here_path("P/renamed")).unwrap();
    d.sync().ok();
    assert_ne!(pid(&mut d), last, "a renamed folder");
    assert!(d.online_path("P/renamed").is_dir());
    d.sync().ok();
    last = pid(&mut d);
    // Empty folders.
    fs::create_dir(d.here_path("Docs/empty")).unwrap();
    d.sync().ok();
    assert_ne!(pid(&mut d), last, "a new empty folder");
    assert!(d.online_path("Docs/empty").is_dir());
    last = pid(&mut d);
    d.sync().ok();
    assert_eq!(pid(&mut d), last, "the same empty folder");
    fs::remove_dir(d.here_path("Docs/empty")).unwrap();
    d.sync().ok();
    assert_ne!(pid(&mut d), last, "a deleted empty folder");
    assert!(!d.online_path("Docs/empty").exists());
    d.sync().ok();
    last = pid(&mut d);
    d.put_here("Off/new.txt", "new", 100);
    let id = d.id();
    d.sync_after(Cmd::SetKeep(id, "Off".into(), true)).ok();
    assert_ne!(pid(&mut d), last, "a folder with files");
    d.sync().ok();
    assert_eq!(d.online()["Off/new.txt"], "new");
    assert_eq!(d.here()["Off/d.txt"], "old");
    d.check_settled();
}

/// Only a folder in a folder syncs. Without a change, rclone stays.
#[test]
fn mega_a_selected_folder_in_a_folder() {
    let mut d = Drive::new(Online::Mega, |a| {
        a.pinned = ["Docs/sub".to_string()].into();
        a.online_only = [].into();
    });
    d.put_online("Docs/sub/a.txt", "a", 10_000);
    d.put_online("Docs/other/b.txt", "b", 10_000);
    d.first_sync();
    d.sync().ok();
    let last = pid(&mut d);
    d.sync().ok();
    assert_eq!(pid(&mut d), last, "no change");
    // An empty folder in a folder whose name has two Unicode forms.
    let folder = "Docs/sub/Caf\u{e9}/Re\u{301}sume\u{301}";
    fs::create_dir_all(d.here_path(folder)).unwrap();
    d.sync().ok();
    d.sync().ok();
    d.sync().ok();
    let last = pid(&mut d);
    fs::create_dir(d.here_path(folder).join("new")).unwrap();
    d.sync().ok();
    assert_ne!(pid(&mut d), last, "a new folder");
    d.sync().ok();
    d.check_settled();
}

/// A sync of MEGA that needs a new rclone waits for the end of a running
/// download, and then starts.
#[test]
fn a_mega_sync_waits_for_a_download() {
    let mut d = Drive::new(Online::Mega, |_| {});
    d.put_online("P/big.bin", &"x".repeat(4_000_000), 10_000);
    d.put_online("Docs/b.txt", "b", 10_000);
    d.first_sync();
    drop(d.take_host());
    // About eight seconds.
    d.start_engine(&[("RCLONE_BWLIMIT", "500k")]);
    d.sync().ok();
    d.sync().ok();
    let last = pid(&mut d);
    let id = d.id();
    let file = d.here_path("P/big.bin.drivecraft");
    d.send(Cmd::Download(vec![file]));
    // Without a local change, it does not wait.
    d.sync_after(Cmd::Sync(id.clone())).ok();
    assert_eq!(pid(&mut d), last);
    assert!(!d.here().contains_key("P/big.bin"), "the download ended");
    d.put_here("Docs/b.txt", "edited", 100);
    d.sync_after(Cmd::Sync(id)).ok();
    assert_eq!(d.here()["P/big.bin"].len(), 4_000_000);
    assert_ne!(pid(&mut d), last);
    assert_eq!(d.online()["Docs/b.txt"], "edited");
    d.sync().ok();
    d.check_settled();
}

/// The last sync before a sign-out waits for a download. The folder of the
/// account cannot change then: another folder would go to the Trash.
#[test]
fn the_folder_stays_while_a_sign_out_waits() {
    let mut d = Drive::new(Online::Mega, |_| {});
    d.put_online("P/big.bin", &"x".repeat(20_000_000), 10_000);
    d.put_online("Docs/b.txt", "b", 10_000);
    d.first_sync();
    drop(d.take_host());
    d.start_engine(&[("RCLONE_BWLIMIT", "200k")]);
    d.sync().ok();
    let id = d.id();
    let old = d.here_path("");
    let other = old.with_file_name("Other");
    fs::create_dir(&other).unwrap();
    d.put_here("Docs/b.txt", "edited", 100);
    let file = d.here_path("P/big.bin.drivecraft");
    d.send(Cmd::Download(vec![file]));
    d.send(Cmd::SignOut(id.clone(), vec![]));
    d.send(Cmd::SetFolder(id, other.clone()));
    d.wait("the refusal", |ev| match ev {
        Ev::Error(e) => e
            .starts_with("Wait until the sync is complete")
            .then_some(()),
        _ => None,
    });
    d.host().lift_transfer_limit();
    d.wait("end of the sign-out", |ev| {
        matches!(ev, Ev::Accounts(0)).then_some(())
    });
    assert!(other.exists());
    assert!(!old.exists());
    assert_eq!(d.online()["Docs/b.txt"], "edited");
}

/// Two accounts sign out, one just after the other. The second request does
/// not replace the first one.
#[test]
fn two_accounts_sign_out() {
    let mut d = Drive::new(Online::Mega, |_| {});
    d.put_online("Docs/b.txt", "b", 10_000);
    d.put_online("Second/Docs/x.txt", "x", 10_000);
    d.first_sync();
    drop(d.take_host());
    let (second, folder) = d.add_account("Second");
    d.start_engine(&[]);
    d.wait_sync().ok();
    d.wait_sync().ok();
    d.sync_after(Cmd::Sync(second.clone())).ok();
    let first = d.id();
    let old = d.here_path("");
    d.put_here("Docs/b.txt", "edited", 100);
    fs::write(folder.join("Docs/x.txt"), "edited too").unwrap();
    d.send(Cmd::SignOut(first, vec![]));
    d.send(Cmd::SignOut(second, vec![]));
    d.wait("end of both sign-outs", |ev| {
        matches!(ev, Ev::Accounts(0)).then_some(())
    });
    assert!(!old.exists());
    assert!(!folder.exists());
    assert_eq!(d.online()["Docs/b.txt"], "edited");
    assert_eq!(d.online()["Second/Docs/x.txt"], "edited too");
}

/// Only the account that needs a new rclone waits for the download. Another
/// MEGA account without a local change syncs in that time.
#[test]
fn another_mega_account_does_not_wait() {
    let mut d = Drive::new(Online::Mega, |_| {});
    d.put_online("P/big.bin", &"x".repeat(20_000_000), 10_000);
    d.put_online("Docs/b.txt", "b", 10_000);
    d.put_online("Second/Docs/x.txt", "x", 10_000);
    d.first_sync();
    drop(d.take_host());
    let (second, folder) = d.add_account("Second");
    // The download needs more than a minute, until the case lifts the limit.
    d.start_engine(&[("RCLONE_BWLIMIT", "200k")]);
    d.wait_sync().ok();
    d.wait_sync().ok();
    d.sync().ok();
    assert!(folder.join("Docs/x.txt").exists());
    let first = d.id();
    d.sync_after(Cmd::Sync(second.clone())).ok();
    d.forget_events();
    let file = d.here_path("P/big.bin.drivecraft");
    d.send(Cmd::Download(vec![file]));
    d.put_here("Docs/b.txt", "edited", 100);
    d.put_online("Second/Docs/y.txt", "y", 100);
    d.send(Cmd::Sync(first));
    d.send(Cmd::Sync(second));
    d.wait_sync().ok();
    assert!(folder.join("Docs/y.txt").exists());
    assert_eq!(d.online()["Docs/b.txt"], "b");
    assert!(!d.here().contains_key("P/big.bin"), "the download ended");
    d.host().lift_transfer_limit();
    d.wait_sync().ok();
    assert_eq!(d.online()["Docs/b.txt"], "edited");
    assert_eq!(d.here()["P/big.bin"].len(), 20_000_000);
}

/// No browser opens in a test: these programs only show that rclone waits for
/// it. Gives the `PATH` for the engine, and the file that they make.
#[cfg(unix)]
fn no_browser(d: &Drive) -> (String, std::path::PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let bin = d.settings_path("bin");
    let opened = d.settings_path("opened");
    fs::create_dir(&bin).unwrap();
    for name in ["open", "xdg-open", "x-www-browser", "www-browser"] {
        let file = bin.join(name);
        fs::write(&file, format!("#!/bin/sh\n: > '{}'\n", opened.display())).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = std::env::var("PATH").unwrap();
    (format!("{}:{path}", bin.display()), opened)
}

/// A sign-in again does not end, but rclone wrote another drive before. With
/// that drive, the next sync deletes the local copies.
#[cfg(unix)]
#[test]
fn a_sign_in_that_does_not_end_keeps_the_drive() {
    use std::process::Command;
    use std::time::{Duration, Instant};
    fn wait(what: &str, done: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(30);
        while !done() {
            assert!(Instant::now() < end, "no end: {what}");
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    let mut d = Drive::new(Online::OneDrive, |_| {});
    d.first_sync();
    drop(d.take_host());
    let id = d.add_onedrive("old-drive");
    let (path, opened) = no_browser(&d);
    let env = [
        ("PATH", path.as_str()),
        ("HTTPS_PROXY", "http://127.0.0.1:9"),
        ("NO_PROXY", "127.0.0.1,localhost"),
    ];
    let conf = d.settings_path("rclone.conf");
    let has = |drive: &str| fs::read_to_string(&conf).unwrap().contains(drive);
    // The rclone of the sign-in, of this test only.
    let sign_in = format!("{}.*config reconnect", conf.display());
    let runs = || {
        let found = Command::new("pgrep").args(["-f", &sign_in]).output();
        !found.unwrap().stdout.is_empty()
    };
    // Without the old drive on the disk, no sign-in starts.
    let settings = d.settings_path("settings.toml");
    let text = fs::read_to_string(&settings).unwrap();
    d.start_engine(&env);
    d.sync().ok(); // The engine writes nothing more by itself.
    fs::remove_file(&settings).unwrap();
    fs::create_dir(&settings).unwrap();
    d.send(Cmd::SignInAgain(id.clone()));
    d.wait("the error", |e| match e {
        Ev::Error(e) => e.starts_with("Cannot sign in again").then_some(()),
        _ => None,
    });
    assert!(!runs(), "no sign-in");
    d.take_host().quit();
    fs::remove_dir(&settings).unwrap();
    fs::write(&settings, text).unwrap();
    for end in ["cancel", "quit", "crash"] {
        // rclone can still use the account: only a crash changes that.
        let text = fs::read_to_string(&settings).unwrap();
        assert!(!text.contains("needs_sign_in = true"), "{end}");
        d.start_engine(&env);
        d.send(Cmd::SignInAgain(id.clone()));
        wait("rclone waits for the browser", || opened.exists());
        fs::remove_file(&opened).unwrap();
        assert!(runs(), "{end}");
        // As `config reconnect` does just before its end.
        let text = fs::read_to_string(&conf).unwrap();
        assert!(text.contains("old-drive"), "{end}");
        fs::write(&conf, text.replace("old-drive", "other-drive")).unwrap();
        match end {
            "cancel" => {
                d.send(Cmd::CancelSignIn);
                wait("the old drive is back", || has("old-drive"));
                d.take_host().quit();
            }
            "quit" => d.take_host().quit(),
            _ => {
                d.take_host().crash();
                let stop = Command::new("pkill").args(["-f", &sign_in]).status();
                assert!(stop.unwrap().success());
                assert!(has("other-drive"));
                // That rclone could still write: no sync before a new sign-in,
                // which knows the old drive.
                d.start_engine(&env);
                d.sync().ok();
                let text = fs::read_to_string(&settings).unwrap();
                assert!(text.contains("old-drive"), "still saved");
                assert!(text.contains("needs_sign_in = true"));
                d.send(Cmd::SignInAgain(id.clone()));
                wait("rclone waits for the browser", || opened.exists());
                fs::remove_file(&opened).unwrap();
                d.send(Cmd::CancelSignIn);
                wait("the old drive is back", || has("old-drive"));
                d.take_host().quit();
            }
        }
        assert!(has("old-drive"), "{end}");
        wait("the rclone of the sign-in stops", || !runs());
    }
    // A sign-out waits for the sign-in. When that fails and the account needs
    // a new one, the sign-out ends with a message, and the folder stays.
    let folder = d.here_path("").with_file_name("Work");
    fs::create_dir_all(&folder).unwrap();
    let text = fs::read_to_string(&settings).unwrap();
    let mut new: drivecraft_core::settings::Settings = toml::from_str(&text).unwrap();
    let work = new.accounts.iter_mut().find(|a| a.id == id).unwrap();
    work.awaiting_selection = false;
    work.needs_sign_in = false;
    work.kept_drive.clear();
    fs::write(&settings, toml::to_string(&new).unwrap()).unwrap();
    d.start_engine(&env);
    d.send(Cmd::SignInAgain(id.clone()));
    d.send(Cmd::SignOut(id.clone(), vec![]));
    wait("rclone waits for the browser", || opened.exists());
    // rclone cannot write the drive back.
    let text = fs::read_to_string(&conf).unwrap();
    let section = drivecraft_core::rclone::config_section(&text, &id).unwrap();
    fs::write(&conf, text.replace(section.trim_end(), "")).unwrap();
    d.send(Cmd::CancelSignIn);
    d.wait("the message", |e| match e {
        Ev::Error(e) => e
            .starts_with("Sign in to \"Work\" again first")
            .then_some(()),
        _ => None,
    });
    assert!(folder.exists());
}

/// DriveCraft crashed during a sign-in again, so the account can use another
/// drive. It does not sync, delete, or download there.
#[test]
fn an_account_with_an_open_drive_does_nothing_online() {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    d.put_online("P/a.txt", "a", 10_000);
    d.put_online("P/sub/x.txt", "x", 10_000);
    d.put_online("P/other/y.txt", "y", 10_000);
    d.put_online("Docs/b.txt", "b", 10_000);
    d.first_sync();
    d.sync().ok();
    d.delete_here("P/sub.drivecraft");
    d.sync().ok();
    let waiting = d.saved_account().pending_deletes;
    assert_eq!(waiting.len(), 1);
    drop(d.take_host());
    let settings = d.settings_path("settings.toml");
    let text = fs::read_to_string(&settings).unwrap();
    let mut new: drivecraft_core::settings::Settings = toml::from_str(&text).unwrap();
    let kept = ("drive_id".to_string(), "old-drive".to_string());
    new.accounts[0].kept_drive = [kept].into();
    fs::write(&settings, toml::to_string(&new).unwrap()).unwrap();
    d.put_online("Docs/new.txt", "new", 100);

    d.start_engine(&[]);
    let id = d.id();
    d.send(Cmd::Sync(id.clone()));
    let file = d.here_path("P/a.txt.drivecraft");
    let folder = d.here_path("P/other.drivecraft");
    assert!(folder.exists());
    for cmd in [
        Cmd::ConfirmDeletes(id, waiting, true),
        Cmd::Download(vec![file]),
        Cmd::Open(folder),
    ] {
        d.send(cmd);
        d.wait("the refusal", |e| match e {
            Ev::Error(e) => e.contains("Sign in again. The sync waits.").then_some(()),
            _ => None,
        });
    }
    // The engine looks for due accounts two times in each second.
    std::thread::sleep(std::time::Duration::from_secs(3));
    assert!(!d.here().contains_key("Docs/new.txt"), "a sync");
    assert!(d.online().contains_key("P/sub/x.txt"), "a delete");
    assert!(!d.here().contains_key("P/a.txt"), "a download");
    assert_eq!(d.saved_account().pending_deletes.len(), 1);
}

/// The new rclone for MEGA does not start (it cannot write its session file).
/// Only that sync fails: the old rclone still runs, and the next sync works.
#[test]
fn a_new_rclone_does_not_start() {
    let mut d = Drive::new(Online::Mega, |_| {});
    d.put_online("Docs/a.txt", "old", 10_000);
    d.first_sync();
    let session = d.settings_path("rclone-session-next.json");
    fs::create_dir_all(session.join("in the way")).unwrap();
    let old = pid(&mut d);
    d.put_here("Docs/a.txt", "edited", 100);
    let synced = d.sync();
    assert!(!synced.ok, "{synced:?}");
    assert_eq!(d.online()["Docs/a.txt"], "old");
    assert_eq!(pid(&mut d), old);
    fs::remove_dir_all(&session).unwrap();
    d.sync().ok();
    assert_ne!(pid(&mut d), old);
    assert!(!session.exists());
    assert_eq!(d.online()["Docs/a.txt"], "edited");
    d.sync().ok();
    d.check_settled();
}

/// The new rclone could not take the usual session file. The next new one must
/// not take the file of the running one: that stops it, before the new one runs.
#[test]
fn a_new_rclone_keeps_the_session_file_of_the_old_one() {
    let mut d = Drive::new(Online::Mega, |_| {});
    d.put_online("Docs/a.txt", "old", 10_000);
    d.first_sync();
    let usual = d.settings_path("rclone-session.json");
    let next = d.settings_path("rclone-session-next.json");
    fs::remove_file(&usual).unwrap();
    fs::create_dir_all(usual.join("in the way")).unwrap();
    d.put_here("Docs/a.txt", "one", 300);
    d.sync().ok();
    let running = fs::read(&next).unwrap();
    d.put_here("Docs/a.txt", "two", 200);
    assert!(!d.sync().ok);
    assert_eq!(fs::read(&next).unwrap(), running);
    fs::remove_dir_all(&usual).unwrap();
    d.sync().ok();
    assert!(usual.is_file() && !next.exists());
    assert_eq!(d.online()["Docs/a.txt"], "two");
    d.sync().ok();
    d.check_settled();
}

/// Many edits waited for an answer, and then the user deleted the files. The
/// lines of these files are not in the lists.
#[test]
fn mega_deletes_after_the_answer_get_a_new_rclone() {
    let mut d = Drive::new(Online::Mega, |_| {});
    let names: Vec<String> = (0..25).map(|i| format!("P/m{i:02}.txt")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    for name in &names {
        d.put_online(name, "old", 10_000);
    }
    d.ready(&names);
    for name in &names {
        d.put_here(name, "edited here", 100);
    }
    d.sync().ok();
    let waiting = d.saved_account().pending_changes;
    assert_eq!(waiting.len(), 25);
    d.sync().ok();
    let last = pid(&mut d);
    d.sync().ok();
    assert_eq!(pid(&mut d), last, "it waits");
    for name in &names {
        d.delete_here(name);
    }
    let id = d.id();
    d.sync_after(Cmd::ConfirmChanges(id, waiting)).ok();
    assert_ne!(pid(&mut d), last);
}

/// rclone stops too often, and DriveCraft shows its error page. Behind it, a
/// sync of MEGA must not start a new rclone.
#[test]
fn no_sync_runs_after_a_fatal_error() {
    let mut d = Drive::new(Online::Mega, |_| {});
    d.put_online("Docs/a.txt", "old", 10_000);
    d.first_sync();
    for _ in 0..3 {
        kill(d.host().rclone_pid().unwrap());
        // DriveCraft starts it again, and syncs.
        d.wait_sync().ok();
    }
    d.forget_events();
    kill(d.host().rclone_pid().unwrap());
    d.wait("fatal error", |e| matches!(e, Ev::Fatal(_)).then_some(()));
    d.put_here("Docs/a.txt", "edited", 100);
    let id = d.id();
    // The engine can have ended already.
    let _ = d.host().try_send(Cmd::Sync(id));
    std::thread::sleep(std::time::Duration::from_secs(3));
    assert_eq!(d.online()["Docs/a.txt"], "old");
    assert_eq!(d.host().rclone_pid(), None);
}
