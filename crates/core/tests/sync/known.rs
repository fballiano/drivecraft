//! Defects that are known and not repaired yet. Each test is the correct
//! behavior, and `should_panic` says that it fails today: when the repair
//! comes, the test fails until its mark goes.

use crate::host::Cmd;
use crate::support::{Drive, Online};

#[test]
#[should_panic(expected = "the earlier conflict copy")] // Issue #47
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

#[test]
#[should_panic(expected = "the change is gone")] // Issue #48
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
/// next sync. The resync takes the local file as the newer one. DriveCraft
/// compares only the files that changed here (`lost_in_resync`).
#[test]
#[should_panic(expected = "the older file is gone")]
fn a_resync_keeps_an_older_file_that_is_new_online() {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    d.put_online("Docs/a.txt", "old", 10_000);
    d.put_online("Off/o.txt", "old", 10_000);
    d.first_sync();
    d.put_online("Docs/a.txt", "older file", 90_000);
    let id = d.id();
    d.sync_after(Cmd::SetOnlineOnly(id, "Off".into())).ok();
    assert!(
        d.online().values().any(|t| t == "older file"),
        "the older file is gone"
    );
}

/// The user deletes a placeholder, and the file changes online before the
/// next sync. The user did not see the new version, so it must stay. The
/// state has no version of a file that is only online. Found by the generated
/// cases.
#[test]
#[should_panic(expected = "the new version is gone")]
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
/// in its online list. So `same_as_last_sync` does not take the two copies as
/// the same, and only a second **Keep only online** frees the file. Nothing
/// is lost.
#[test]
#[should_panic(expected = "the file is still here")]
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
#[should_panic(expected = "on this computer")] // Issue #49
fn a_folder_on_demand_with_a_name_in_the_nfd_form() {
    let mut d = Drive::new(Online::OneDrive, |a| {
        a.online_only = ["Cafe\u{301}".to_string()].into();
    });
    d.put_online("Cafe\u{301}/a.txt", "a", 10_000);
    d.first_sync();
    d.check(&[], &[("Cafe\u{301}/a.txt", "a")]);
}
