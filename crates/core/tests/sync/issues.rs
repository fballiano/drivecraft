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
