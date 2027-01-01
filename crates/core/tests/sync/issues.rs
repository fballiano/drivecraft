//! Defects that lost data, or that a user reported. Each case failed before
//! DriveCraft synced the folders on demand itself.

use crate::host::Cmd;
use crate::support::{Drive, Online};

/// Issue #47.
#[test]
fn a_conflict_copy_keeps_a_file_that_is_only_online() {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    d.put_online("P/a.txt", "old", 10_000);
    d.put_online("P/b.txt", "old", 10_000);
    d.put_online("P/a.conflict1.txt", "earlier", 10_000);
    d.ready(&["P/a.txt", "P/b.txt"]);
    d.put_here("P/a.txt", "edited here", 100);
    d.put_online("P/a.txt", "edited online", 500);
    d.sync().ok();
    let texts: Vec<String> = d.online().into_values().collect();
    assert!(
        texts.contains(&"earlier".into()),
        "the earlier conflict copy is gone: {texts:?}"
    );
    for text in ["edited here", "edited online"] {
        assert!(texts.contains(&text.into()), "{text}: {texts:?}");
    }
    d.check_settled();
}

/// Issue #48.
#[test]
fn mega_a_full_resync_keeps_a_change_with_the_same_size() {
    let mut d = Drive::new(Online::Mega, |_| {});
    d.put_online("P/a.txt", "aaaa", 10_000);
    d.put_online("P/b.txt", "bbbb", 10_000);
    d.ready(&["P/a.txt", "P/b.txt"]);
    d.put_here("P/a.txt", "AAAA", 0);
    let id = d.id();
    d.sync_after(Cmd::Resync(id.clone())).ok();
    d.sync_after(Cmd::FreeUp(id, "P/a.txt".into())).ok();
    let (here, online) = (d.here(), d.online());
    assert!(
        here.values().chain(online.values()).any(|t| t == "AAAA"),
        "the change is gone: {here:?} {online:?}"
    );
}

/// An older file replaces the file online, and the folders change before the
/// next sync, or a full resync runs. A resync alone takes the local file as
/// the newer one.
#[test]
fn a_resync_keeps_an_older_file_that_is_new_online() {
    let changes: [fn(String) -> Cmd; 2] = [|id| Cmd::SetOnlineOnly(id, "Off".into()), Cmd::Resync];
    for cmd in changes {
        let mut d = Drive::new(Online::OneDrive, |_| {});
        d.put_online("Docs/a.txt", "old", 10_000);
        d.put_online("Off/o.txt", "old", 10_000);
        d.first_sync();
        d.put_online("Docs/a.txt", "older file", 90_000);
        let id = d.id();
        d.sync_after(cmd(id)).ok();
        assert!(
            d.online().values().any(|t| t == "older file"),
            "the older file is gone"
        );
    }
}

/// Issue #48, for a folder that is on: bisync syncs it.
#[test]
fn mega_a_full_resync_uploads_a_change_with_the_same_size() {
    let mut d = Drive::new(Online::Mega, |_| {});
    d.put_online("Docs/a.txt", "aaaa", 10_000);
    d.put_online("Docs/b.txt", "bbbb", 10_000);
    d.first_sync();
    d.put_here("Docs/a.txt", "AAAA", 0);
    let id = d.id();
    d.sync_after(Cmd::Resync(id)).ok();
    d.check(&[("Docs/a.txt", "AAAA"), ("Docs/b.txt", "bbbb")], &[]);
    d.check_settled();
}

/// The user deletes a placeholder, and the file changes online before the
/// next sync. The user did not see the new version, so it must stay. Found
/// by the generated cases.
#[test]
fn a_deleted_placeholder_keeps_a_file_that_changed_online() {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    d.put_online("P/a.txt", "old", 10_000);
    d.first_sync();
    d.delete_here("P/a.txt.drivecraft");
    d.put_online("P/a.txt", "edited online", 100);
    d.sync().ok();
    assert!(
        d.online().contains_key("P/a.txt"),
        "the new version is gone"
    );
    assert!(d.placeholders().contains("P/a.txt"));
}

/// After an upload to a provider without times, bisync writes the local time
/// in its online list. So only a second **Keep only online** freed the file.
#[test]
fn mega_keep_only_online_frees_a_file_that_just_uploaded() {
    let mut d = Drive::new(Online::Mega, |_| {});
    d.put_online("P/a.txt", "old", 10_000);
    d.ready(&["P/a.txt"]);
    d.put_here("P/a.txt", "edited here", 0);
    let id = d.id();
    d.sync_after(Cmd::FreeUp(id, "P/a.txt".into())).ok();
    assert_eq!(d.online()["P/a.txt"], "edited here");
    assert!(d.here().is_empty(), "the file is still here");
}

/// macOS finds a name in each Unicode form, so this fails only on Linux.
#[cfg(target_os = "linux")]
#[test]
fn a_folder_on_demand_with_a_name_in_the_nfd_form() {
    let mut d = Drive::new(Online::OneDrive, |a| {
        a.online_only = ["Cafe\u{301}".to_string()].into();
    });
    d.put_online("Cafe\u{301}/a.txt", "a", 10_000);
    d.first_sync();
    d.check(&[], &[("Cafe\u{301}/a.txt", "a")]);
}

/// A full resync just after a download and a change that keeps the size: no
/// sync wrote the last version yet (seed 70133).
#[test]
fn mega_a_full_resync_after_a_download_and_a_change() {
    let mut d = Drive::new(Online::Mega, |_| {});
    for file in ["P/a.txt", "P/b.txt", "Docs/c.txt"] {
        d.put_online(file, "aaaa", 10_000);
    }
    d.ready(&["P/a.txt"]);
    d.download(&["P/b.txt"]);
    d.put_here("P/b.txt", "bbbb", 100);
    let id = d.id();
    d.sync_after(Cmd::Resync(id)).ok();
    assert_eq!(d.here()["P/b.txt"], "bbbb");
    assert_eq!(d.online()["P/b.txt"], "bbbb");
    d.check_settled();
}

/// The upload before the resync runs in the background: the engine answers
/// during a large file (issue #48).
#[test]
fn mega_the_upload_before_a_full_resync_does_not_block() {
    let mut d = Drive::new(Online::Mega, |_| {});
    let (old, new) = ("a".repeat(1_500_000), "b".repeat(1_500_000));
    d.put_online("Docs/a.txt", &old, 10_000);
    d.put_online("Docs/b.txt", "b", 10_000);
    d.first_sync();
    d.take_host().quit();
    // The upload needs about 5 seconds.
    d.start_engine(&[("RCLONE_BWLIMIT", "300k")]);
    d.wait_sync().ok();
    d.put_here("Docs/a.txt", &new, 100);
    let id = d.id();
    d.send(Cmd::Resync(id.clone()));
    d.wait_transfer();
    d.forget_events();
    let start = std::time::Instant::now();
    d.send(Cmd::SetOnlineOnly(id, "Off".into()));
    // The engine saves the settings when it handles the command.
    while !d.saved_account().online_only.contains("Off") {
        assert!(start.elapsed().as_secs() < 30, "no answer");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(start.elapsed().as_millis() < 1_500, "{:?}", start.elapsed());
    d.wait_sync().ok();
    assert!(d.online()["Docs/a.txt"] == new, "the change is online");
}

/// Issue #62: Dropbox refuses some names of system files, in each letter case.
/// The old Dropbox app leaves `.dropbox` in its folder, and one such file
/// stopped each sync.
#[test]
fn dropbox_the_names_that_it_refuses_stay_out() {
    let mut d = Drive::new(Online::OneDrive, |a| a.provider = "dropbox".into());
    d.put_online("Docs/a.txt", "old", 10_000);
    d.put_online("P/b.txt", "old", 10_000);
    d.put_here(".dropbox", "app", 100);
    d.first_sync();
    let mut refused = vec![
        ".dropbox",
        "Docs/.dropbox",
        "Docs/.dropbox.attr",
        "Docs/Desktop.ini",
        "Docs/sub/thumbs.db",
        "P/.dropbox",
    ];
    if cfg!(unix) {
        refused.push("Docs/Icon\r"); // The icon of a folder on macOS.
    }
    for name in &refused {
        d.put_here(name, "system", 100);
    }
    d.put_here("Docs/my.dropbox", "new here", 100);
    d.delete_here("Docs/a.txt");
    let synced = d.sync().ok();
    let uploaded: Vec<String> = synced.changed("Uploaded").into_iter().collect();
    assert_eq!(uploaded, ["Docs/my.dropbox"]);
    let online: Vec<String> = d.online().into_keys().collect();
    assert_eq!(online, ["Docs/my.dropbox", "P/b.txt"]);
    for name in &refused {
        assert!(d.here_path(name).exists(), "{name} is gone");
    }
    d.check_settled();
}

/// Issue #68: the user deletes a folder that is on, and copies a new version
/// of it. Most files are deleted or changed, so bisync stops. DriveCraft asks,
/// and the answer syncs them.
#[test]
fn many_deletes_in_a_folder_that_is_on_sync_after_the_answer() {
    for kind in [Online::OneDrive, Online::Mega] {
        let mut d = Drive::new(kind, |_| {});
        let names: Vec<String> = (0..30).map(|i| format!("Docs/m{i:02}.txt")).collect();
        let files: Vec<(&str, &str)> = names.iter().map(|p| (p.as_str(), "old")).collect();
        d.put_all_online(&files, 10_000);
        d.first_sync();
        for name in &names[..25] {
            d.delete_here(name);
        }
        d.put_here(&names[25], "edited here", 0);
        d.put_here("Docs/new.txt", "new", 0);
        let online = d.online();
        // The question stays, and nothing changes without an answer.
        for _ in 0..2 {
            let synced = d.sync();
            assert!(!synced.ok, "no answer yet");
            assert_eq!(d.online(), online);
            let asked = d.saved_account().stopped_changes;
            assert!(asked.keys().eq(&names[..26]), "{asked:?}");
        }
        let (id, asked) = (d.id(), d.saved_account().stopped_changes);
        d.sync_after(Cmd::SyncStopped(id, asked)).ok();
        let mut wanted: Vec<(&str, &str)> = files[26..].to_vec();
        wanted.extend([(files[25].0, "edited here"), ("Docs/new.txt", "new")]);
        d.check(&wanted, &[]);
        let a = d.saved_account();
        assert!(a.stopped_changes.is_empty() && a.approved_changes.is_empty());
        d.check_settled();
    }
}

/// The answer is only for the changes that the user saw: more deletes, or a
/// new change of these files, ask again.
#[test]
fn an_answer_about_a_stop_is_only_for_its_changes() {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    let names: Vec<String> = (0..90).map(|i| format!("Docs/m{i:02}.txt")).collect();
    let files: Vec<(&str, &str)> = names.iter().map(|p| (p.as_str(), "old")).collect();
    d.put_all_online(&files, 10_000);
    d.first_sync();
    for name in &names[..50] {
        d.delete_here(name);
    }
    assert!(!d.sync().ok);
    let asked = d.saved_account().stopped_changes;
    assert_eq!(asked.len(), 50);
    for name in &names[50..80] {
        d.delete_here(name);
    }
    let (id, online) = (d.id(), d.online());
    assert!(!d.sync_after(Cmd::SyncStopped(id.clone(), asked)).ok);
    assert_eq!(d.online(), online, "the user did not see all deletes");
    let asked = d.saved_account().stopped_changes;
    assert_eq!(asked.len(), 80);
    d.sync_after(Cmd::SyncStopped(id, asked)).ok();
    d.check(&files[80..], &[]);
    d.check_settled();
}

/// The files come back before the answer: the sync works, and the question
/// goes. The same for a full resync, which brings the files back.
#[test]
fn a_question_about_a_stop_goes_when_the_files_are_back() {
    for resync in [false, true] {
        let mut d = Drive::new(Online::OneDrive, |_| {});
        let names: Vec<String> = (0..30).map(|i| format!("Docs/m{i:02}.txt")).collect();
        let files: Vec<(&str, &str)> = names.iter().map(|p| (p.as_str(), "old")).collect();
        d.put_all_online(&files, 10_000);
        d.first_sync();
        for name in &names[..25] {
            d.delete_here(name);
        }
        assert!(!d.sync().ok);
        assert_eq!(d.saved_account().stopped_changes.len(), 25);
        let id = d.id();
        if resync {
            d.sync_after(Cmd::Resync(id)).ok();
        } else {
            for name in &names[..25] {
                d.put_here(name, "old", 10_000);
            }
            d.sync().ok();
        }
        d.check(&files, &[]);
        assert!(d.saved_account().stopped_changes.is_empty());
        d.check_settled();
    }
}

/// Most files are deleted online: the same question, and the local files go
/// only after the answer.
#[test]
fn many_deletes_online_in_a_folder_that_is_on_sync_after_the_answer() {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    let names: Vec<String> = (0..30).map(|i| format!("Docs/m{i:02}.txt")).collect();
    let files: Vec<(&str, &str)> = names.iter().map(|p| (p.as_str(), "old")).collect();
    d.put_all_online(&files, 10_000);
    d.first_sync();
    for name in &names[..25] {
        d.delete_online(name);
    }
    let here = d.here();
    assert!(!d.sync().ok);
    assert_eq!(d.here(), here);
    let (id, asked) = (d.id(), d.saved_account().stopped_changes);
    assert!(asked.keys().eq(&names[..25]), "{asked:?}");
    d.sync_after(Cmd::SyncStopped(id, asked)).ok();
    d.check(&files[25..], &[]);
    d.check_settled();
}

/// Most files in a folder that is on were edited here. bisync does not stop
/// at edits, so DriveCraft asks first: a program can have damaged the files.
/// A full resync asks too, because it uploads the edits.
#[test]
fn many_edits_in_a_folder_that_is_on_wait_for_an_answer() {
    for (kind, resync) in [
        (Online::OneDrive, false),
        (Online::OneDrive, true),
        (Online::Mega, false),
        (Online::Mega, true),
    ] {
        let mut d = Drive::new(kind, |_| {});
        let names: Vec<String> = (0..30).map(|i| format!("Docs/m{i:02}.txt")).collect();
        let files: Vec<(&str, &str)> = names.iter().map(|p| (p.as_str(), "old")).collect();
        d.put_all_online(&files, 10_000);
        d.first_sync();
        // At most 20 files: no question.
        for name in &names[..20] {
            d.put_here(name, "edited", 1_000);
        }
        d.sync().ok();
        // The same size: only the time shows these edits.
        for name in &names[..25] {
            d.put_here(name, "damage", 0);
        }
        d.put_here("Docs/new.txt", "new", 0);
        let online = d.online();
        let id = d.id();
        for _ in 0..2 {
            let cmd = if resync { Cmd::Resync } else { Cmd::Sync };
            assert!(!d.sync_after(cmd(id.clone())).ok, "no answer yet");
            assert_eq!(d.online(), online);
        }
        let asked = d.saved_account().stopped_changes;
        assert!(asked.keys().eq(&names[..25]), "{asked:?}");
        d.sync_after(Cmd::SyncStopped(id, asked)).ok();
        let mut wanted: Vec<(&str, &str)> = files[25..].to_vec();
        wanted.extend(names[..25].iter().map(|p| (p.as_str(), "damage")));
        wanted.push(("Docs/new.txt", "new"));
        d.check(&wanted, &[]);
        d.check_settled();
    }
}
