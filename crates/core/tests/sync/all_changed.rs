//! Accounts with only a few real files, all in a folder on demand. bisync
//! stops when all of its files changed, or when half of them are deleted.
//! These are the cases of the review of pull request #46.

use crate::host::Cmd;
use crate::support::{Drive, Online};

const Z: (&str, &str) = ("P/z.txt", "placeholder");

/// An account where only `files` (text "old") are on this computer, and
/// `P/z.txt` is only online.
fn drive(kind: Online, files: &[&str]) -> Drive {
    let mut d = Drive::new(kind, |_| {});
    for file in files {
        d.put_online(file, "old", 10_000);
    }
    d.put_online(Z.0, Z.1, 10_000);
    d.ready(files);
    d
}

#[test]
fn the_only_file_changes_here() {
    for_each(&[Online::OneDrive, Online::Sftp], |kind| {
        let mut d = drive(kind, &["P/a.txt"]);
        d.put_here("P/a.txt", "edited here", 0);
        let synced = d.sync().ok();
        assert!(synced.changed("Uploaded").contains("P/a.txt"));
        d.check(&[("P/a.txt", "edited here")], &[Z]);
        d.check_settled();
    });
}

#[test]
fn the_only_file_changes_online() {
    for_each(&[Online::OneDrive, Online::Sftp], |kind| {
        let mut d = drive(kind, &["P/a.txt"]);
        d.put_online("P/a.txt", "edited online", 0);
        let synced = d.sync().ok();
        assert!(synced.changed("Downloaded").contains("P/a.txt"));
        d.check(&[("P/a.txt", "edited online")], &[Z]);
        d.check_settled();
    });
}

#[test]
fn the_only_file_changes_on_both_sides() {
    // The ages of the two versions: here newer, then online newer.
    for_each(&[(100, 500), (500, 100)], |(here, online)| {
        let mut d = drive(Online::OneDrive, &["P/a.txt"]);
        d.put_here("P/a.txt", "edited here", here);
        d.put_online("P/a.txt", "edited online", online);
        d.sync().ok();
        d.check_versions("P/a.txt", &["edited here", "edited online"]);
        d.check_settled();
    });
}

/// The same size and the same time on both sides: only the content tells
/// that the versions are different. SFTP has no hashes here.
#[test]
fn both_versions_have_the_same_size_and_time() {
    for_each(&[Online::OneDrive, Online::Sftp], |kind| {
        let mut d = drive(kind, &["P/a.txt"]);
        d.put_here("P/a.txt", "LLLL", 100);
        d.put_online("P/a.txt", "RRRR", 100);
        d.sync().ok();
        d.check_versions("P/a.txt", &["LLLL", "RRRR"]);
        d.check_settled();
    });
}

#[test]
fn an_older_file_replaces_the_only_file() {
    for_each(&[true, false], |here| {
        let mut d = drive(Online::OneDrive, &["P/a.txt"]);
        if here {
            d.put_here("P/a.txt", "older file", 90_000);
        } else {
            d.put_online("P/a.txt", "older file", 90_000);
        }
        d.sync().ok();
        // Only this side changed since the last sync, so its version goes to
        // the other side, as bisync does.
        d.check(&[("P/a.txt", "older file")], &[Z]);
        d.check_settled();
    });
}

#[test]
fn three_files_change_and_two_are_deleted() {
    let files = ["P/a.txt", "P/b.txt", "P/c.txt", "P/d.txt", "P/e.txt"];
    let mut d = drive(Online::OneDrive, &files);
    for file in &files[..3] {
        d.put_here(file, "edited here", 0);
    }
    for file in &files[3..] {
        d.delete_here(file);
    }
    d.sync().ok();
    d.check(
        &[
            ("P/a.txt", "edited here"),
            ("P/b.txt", "edited here"),
            ("P/c.txt", "edited here"),
        ],
        &[Z],
    );
    d.check_settled();
}

#[test]
fn one_file_is_deleted_and_two_change() {
    let mut d = drive(Online::OneDrive, &["P/a.txt", "P/b.txt", "P/c.txt"]);
    d.delete_here("P/a.txt");
    d.put_here("P/b.txt", "b here", 0);
    d.put_here("P/c.txt", "c here", 0);
    d.sync().ok();
    d.check(&[("P/b.txt", "b here"), ("P/c.txt", "c here")], &[Z]);
    d.check_settled();
}

#[test]
fn one_file_is_deleted_and_the_other_changes_online() {
    let mut d = drive(Online::OneDrive, &["P/a.txt", "P/b.txt"]);
    d.delete_here("P/a.txt");
    d.put_online("P/b.txt", "edited online", 0);
    d.sync().ok();
    d.check(&[("P/b.txt", "edited online")], &[Z]);
    d.check_settled();
}

/// More than `DELETE_LIMIT` files, and most of them changed: DriveCraft asks
/// first, and they stay as they are on both sides. The other files sync.
#[test]
fn many_changes_wait_for_an_answer() {
    let files: Vec<String> = (0..25).map(|i| format!("P/m{i:02}.txt")).collect();
    let files: Vec<&str> = files.iter().map(String::as_str).collect();
    let many: std::collections::BTreeSet<String> = files.iter().map(|f| f.to_string()).collect();
    for_each(&["here", "online", "deleted"], |what| {
        let mut d = drive(Online::OneDrive, &files);
        for file in &files {
            match what {
                "here" => d.put_here(file, "edited here", 0),
                "online" => d.put_online(file, "edited online", 0),
                _ => d.delete_online(file),
            }
        }
        d.put_here("P/new.txt", "new", 0);
        let (here, online) = (d.here(), d.online());
        for _ in 0..2 {
            d.sync().ok();
            assert_eq!(d.saved_account().pending_changes, many);
            assert_eq!(d.here(), here);
            let mut now = d.online();
            assert_eq!(now.remove("P/new.txt").as_deref(), Some("new"));
            assert_eq!(now, online);
        }
        let id = d.id();
        d.sync_after(Cmd::ConfirmChanges(id, many.clone())).ok();
        let changed: Vec<(&str, &str)> = match what {
            "here" => files.iter().map(|f| (*f, "edited here")).collect(),
            "online" => files.iter().map(|f| (*f, "edited online")).collect(),
            _ => vec![],
        };
        d.check(&[&changed[..], &[("P/new.txt", "new")]].concat(), &[Z]);
        if what == "deleted" {
            assert_eq!(d.trash().len(), 25, "the local files are in the Trash");
        }
        assert!(d.saved_account().pending_changes.is_empty());
        d.check_settled();
    });
}

/// The folder `Docs` had no files, so its sync is a resync, which does not
/// know that the file is new on both sides.
#[test]
fn a_new_file_on_both_sides_in_a_folder_that_is_on() {
    let mut d = drive(Online::OneDrive, &["P/a.txt"]);
    d.put_here("P/a.txt", "edited here", 0);
    d.put_here("Docs/n.txt", "new here", 500);
    d.put_online("Docs/n.txt", "new online", 100);
    d.sync().ok();
    d.check_versions("Docs/n.txt", &["new here", "new online"]);
    d.check_versions("P/a.txt", &["edited here"]);
    d.check_settled();
}

#[test]
fn the_same_new_file_on_both_sides_gets_no_conflict_copy() {
    let mut d = drive(Online::OneDrive, &["P/a.txt"]);
    d.put_here("P/a.txt", "edited here", 0);
    d.put_here("Docs/n.txt", "the same", 500);
    d.put_online("Docs/n.txt", "the same", 100);
    d.sync().ok();
    d.check(
        &[("P/a.txt", "edited here"), ("Docs/n.txt", "the same")],
        &[Z],
    );
    d.check_settled();
}

#[test]
fn a_blocked_file_does_not_change() {
    let mut d = Drive::new(Online::OneDrive, |a| {
        a.blocked_files.insert("Docs/tool.exe".into());
    });
    d.put_online("P/a.txt", "old", 10_000);
    d.ready(&["P/a.txt"]);
    d.put_here("P/a.txt", "edited here", 0);
    d.put_here("Docs/tool.exe", "tool here", 500);
    d.put_online("Docs/tool.exe", "tool online", 100);
    d.sync().ok();
    for (files, tool) in [(d.here(), "tool here"), (d.online(), "tool online")] {
        assert_eq!(files["P/a.txt"], "edited here");
        assert_eq!(files["Docs/tool.exe"], tool);
        assert_eq!(files.len(), 2, "{files:?}");
    }
    d.check_settled();
}

#[test]
fn mega_a_change_here() {
    // A new size, and the same size as "old".
    for_each(&["edited here", "new"], |text| {
        let mut d = drive(Online::Mega, &["P/a.txt"]);
        d.put_here("P/a.txt", text, 0);
        d.sync().ok();
        d.check(&[("P/a.txt", text)], &[Z]);
        d.check_settled();
    });
}

#[test]
fn mega_a_change_with_the_same_size_next_to_other_files() {
    let mut d = drive(Online::Mega, &["P/a.txt", "P/b.txt", "P/c.txt"]);
    d.put_here("P/a.txt", "new", 0);
    d.sync().ok();
    d.check(
        &[("P/a.txt", "new"), ("P/b.txt", "old"), ("P/c.txt", "old")],
        &[Z],
    );
    d.check_settled();
}

/// The size online is not the one of the last sync, and the local file did
/// not change: the new version comes here.
#[test]
fn mega_a_change_online() {
    let mut d = drive(Online::Mega, &["P/a.txt"]);
    d.put_online("P/a.txt", "edited online", 0);
    d.sync().ok();
    d.check(&[("P/a.txt", "edited online")], &[Z]);
    d.check_settled();
}

const NFD_FILE: &str = "P/Cafe\u{301}.txt";

#[test]
fn a_file_name_in_the_nfd_form() {
    let mut d = drive(Online::OneDrive, &[NFD_FILE, "P/b.txt"]);
    d.put_here(NFD_FILE, "edited here", 500);
    d.put_online(NFD_FILE, "edited online", 100);
    d.put_here("P/b.txt", "b here", 0);
    d.sync().ok();
    d.check_versions(NFD_FILE, &["edited here", "edited online"]);
    d.check_settled();
}

/// Two files that differ only in the Unicode form. macOS and Windows (with
/// the names of this test on one side) see one file or refuse the pair.
#[cfg(target_os = "linux")]
#[test]
fn two_names_that_differ_only_in_the_unicode_form() {
    let mut d = drive(Online::OneDrive, &["P/a.txt"]);
    d.put_here("P/a.txt", "edited here", 0);
    d.put_here("Docs/Caf\u{e9}.txt", "nfc", 100);
    d.put_here("Docs/Cafe\u{301}.txt", "nfd", 100);
    let synced = d.sync();
    let texts: Vec<String> = d.here().into_values().collect();
    assert!(texts.contains(&"nfc".into()), "{synced:?}");
    assert!(texts.contains(&"nfd".into()), "{synced:?}");
}

/// Runs a case for each value, at the same time. Each one has its own
/// account and engine.
fn for_each<T: Copy + Send + Sync + std::fmt::Debug>(values: &[T], case: impl Fn(T) + Sync) {
    std::thread::scope(|scope| {
        let case = &case;
        let runs: Vec<_> = values
            .iter()
            .map(|&value| (value, scope.spawn(move || case(value))))
            .collect();
        let failed: Vec<T> = runs
            .into_iter()
            .filter_map(|(value, run)| run.join().is_err().then_some(value))
            .collect();
        assert!(failed.is_empty(), "failed for {failed:?}");
    });
}
