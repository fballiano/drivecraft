//! What the user does to placeholders and to their folders.

use std::fs;

use crate::host::{Cmd, Ev};
use crate::support::{Drive, Online};

/// `P/a.txt` and `P/sub/s.txt`, both only online.
fn drive(kind: Online) -> Drive {
    let mut d = Drive::new(kind, |_| {});
    d.put_online("P/a.txt", "a", 10_000);
    d.put_online("P/sub/s.txt", "s", 10_000);
    d.first_sync();
    // A folder that the user did not open is one placeholder.
    assert_eq!(d.here().len(), 0);
    assert_eq!(
        d.placeholders(),
        ["P/a.txt".to_string(), "P/sub".to_string()].into()
    );
    d
}

fn rename(d: &Drive, from: &str, to: &str) {
    let to = d.here_path(to);
    fs::create_dir_all(to.parent().unwrap()).unwrap();
    fs::rename(d.here_path(from), to).unwrap();
}

#[test]
fn a_double_click_downloads_a_file_and_opens_a_folder() {
    let mut d = drive(Online::OneDrive);
    for (placeholder, opened) in [("P/a.txt", "P/a.txt"), ("P/sub", "P/sub")] {
        let file = d.here_path(&format!("{placeholder}.drivecraft"));
        d.send(Cmd::Open(file));
        let opened = d.here_path(opened);
        d.wait("open file", |ev| {
            (*ev == Ev::Opened(opened.clone())).then_some(())
        });
    }
    d.check(&[("P/a.txt", "a")], &[("P/sub/s.txt", "s")]);
    d.sync().ok();
    d.check(&[("P/a.txt", "a")], &[("P/sub/s.txt", "s")]);
    d.check_settled();
}

#[test]
fn a_new_file_in_a_folder_on_demand_uploads() {
    let mut d = drive(Online::OneDrive);
    d.put_here("P/new.txt", "new", 100);
    d.sync().ok();
    assert_eq!(d.online()["P/new.txt"], "new");
    assert_eq!(d.here().len(), 1);
    d.check_settled();
}

#[test]
fn a_new_file_online_gets_a_placeholder() {
    let mut d = drive(Online::OneDrive);
    d.put_online("P/new.txt", "new", 100);
    d.sync().ok();
    assert!(d.placeholders().contains("P/new.txt"));
    assert_eq!(d.here().len(), 0);
    d.check_settled();
}

#[test]
fn a_renamed_and_a_moved_placeholder() {
    let mut d = drive(Online::OneDrive);
    d.put_online("P/b.txt", "b", 10_000);
    d.sync().ok();
    rename(&d, "P/a.txt.drivecraft", "P/renamed.txt.drivecraft");
    rename(&d, "P/b.txt.drivecraft", "P/new folder/b.txt.drivecraft");
    d.sync().ok();
    let online = d.online();
    assert_eq!(online["P/renamed.txt"], "a");
    assert_eq!(online["P/new folder/b.txt"], "b");
    assert_eq!(online.len(), 3, "{online:?}");
    assert_eq!(d.here().len(), 0);
    d.check_settled();
}

/// The placeholder moved, so its file moves online. The new file uploads.
#[test]
fn a_new_file_takes_the_name_of_a_moved_placeholder() {
    let mut d = drive(Online::OneDrive);
    rename(&d, "P/a.txt.drivecraft", "P/moved.txt.drivecraft");
    d.put_here("P/a.txt", "new", 100);
    d.sync().ok();
    assert_eq!(d.online()["P/moved.txt"], "a");
    assert_eq!(d.online()["P/a.txt"], "new");
    assert_eq!(
        d.placeholders(),
        ["P/moved.txt".to_string(), "P/sub".to_string()].into()
    );
    assert_eq!(d.here()["P/a.txt"], "new");
    d.check_settled();
}

/// The user makes a real folder with the name of a folder that is only
/// online, next to its placeholder or in its place. Then the folder is open:
/// its files sync, and nothing is deleted.
#[test]
fn a_real_folder_takes_the_name_of_a_folder_placeholder() {
    for delete in [false, true] {
        let mut d = drive(Online::OneDrive);
        if delete {
            d.delete_here("P/sub.drivecraft");
        }
        d.put_here("P/sub/new.txt", "new", 100);
        d.sync().ok();
        d.check(
            &[("P/sub/new.txt", "new")],
            &[("P/a.txt", "a"), ("P/sub/s.txt", "s")],
        );
        d.check_settled();
    }
}

/// Out of the folders on demand: the file downloads there.
#[test]
fn a_placeholder_moves_to_a_folder_that_is_on() {
    let mut d = drive(Online::OneDrive);
    rename(&d, "P/a.txt.drivecraft", "Docs/a.txt.drivecraft");
    d.sync().ok();
    assert_eq!(d.here()["Docs/a.txt"], "a");
    assert_eq!(d.online()["Docs/a.txt"], "a");
    assert!(!d.online().contains_key("P/a.txt"));
    d.check_settled();
}

#[test]
fn a_placeholder_without_its_suffix_downloads() {
    let mut d = drive(Online::OneDrive);
    rename(&d, "P/a.txt.drivecraft", "P/a.txt");
    d.send(Cmd::Sync("onedrive".into()));
    // The download can end before or after this sync.
    let (mut downloaded, mut synced) = (false, false);
    d.wait("download and sync", |ev| {
        downloaded |= *ev == Ev::Downloads(0);
        synced |= matches!(ev, Ev::Finished { .. });
        (downloaded && synced).then_some(())
    });
    d.sync().ok();
    assert_eq!(d.here()["P/a.txt"], "a");
    assert_eq!(d.online()["P/a.txt"], "a");
    d.check_settled();
}

/// OneDrive has an online trash, so a few files go at once.
#[test]
fn a_deleted_placeholder_deletes_the_file_online() {
    let mut d = drive(Online::OneDrive);
    d.delete_here("P/a.txt.drivecraft");
    d.sync().ok();
    assert_eq!(d.online().into_keys().collect::<Vec<_>>(), ["P/sub/s.txt"]);
    assert_eq!(d.placeholders(), ["P/sub".to_string()].into());
    d.check_settled();
}

/// A folder always needs an answer.
#[test]
fn a_deleted_folder_placeholder_asks_first() {
    for delete in [true, false] {
        let mut d = drive(Online::OneDrive);
        d.delete_here("P/sub.drivecraft");
        d.sync().ok();
        assert_eq!(d.online()["P/sub/s.txt"], "s");
        assert!(!d.placeholders().contains("P/sub"));
        d.answer(["P/sub".to_string()].into(), delete);
        assert_eq!(d.online().contains_key("P/sub/s.txt"), !delete);
        assert_eq!(d.placeholders().contains("P/sub"), !delete);
        d.check_settled();
    }
}

/// SFTP has no online trash, so each delete needs an answer. The same for a
/// placeholder and for a real file.
#[test]
fn a_delete_without_an_online_trash_asks_first() {
    std::thread::scope(|scope| {
        for real in [true, false] {
            for delete in [true, false] {
                scope.spawn(move || {
                    let mut d = drive(Online::Sftp);
                    if real {
                        d.download(&["P/a.txt"]);
                        d.sync().ok();
                        d.delete_here("P/a.txt");
                    } else {
                        d.delete_here("P/a.txt.drivecraft");
                    }
                    d.sync().ok();
                    assert_eq!(d.online()["P/a.txt"], "a");
                    assert!(!d.placeholders().contains("P/a.txt"));
                    d.answer(["P/a.txt".to_string()].into(), delete);
                    assert_eq!(d.online().contains_key("P/a.txt"), !delete);
                    assert_eq!(d.placeholders().contains("P/a.txt"), !delete);
                    assert_eq!(d.here().len(), 0);
                    d.check_settled();
                });
            }
        }
    });
}

#[test]
fn keep_only_online_frees_a_file() {
    let mut d = drive(Online::OneDrive);
    d.download(&["P/a.txt"]);
    d.sync().ok();
    // The last change goes online first.
    d.put_here("P/a.txt", "edited here", 0);
    let id = d.id();
    d.sync_after(Cmd::FreeUp(id, "P/a.txt".into())).ok();
    assert_eq!(d.online()["P/a.txt"], "edited here");
    assert_eq!(d.here().len(), 0);
    assert!(d.placeholders().contains("P/a.txt"));
    d.check_settled();
}

/// A file that goes online also goes here. A file that changed here since
/// the last sync uploads again.
#[test]
fn a_file_is_deleted_online() {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    let files = ["P/a.txt", "P/b.txt", "P/c.txt", "P/d.txt", "P/e.txt"];
    for file in files {
        d.put_online(file, "old", 10_000);
    }
    d.ready(&files[..4]);
    d.put_here("P/b.txt", "edited here", 100);
    for file in ["P/a.txt", "P/b.txt", "P/e.txt"] {
        d.delete_online(file);
    }
    d.sync().ok();
    d.check(
        &[
            ("P/b.txt", "edited here"),
            ("P/c.txt", "old"),
            ("P/d.txt", "old"),
        ],
        &[],
    );
    d.check_settled();
}

/// A folder on demand that is missing deletes nothing online.
#[test]
fn a_missing_folder_on_demand_deletes_nothing() {
    let mut d = drive(Online::OneDrive);
    d.download(&["P/a.txt"]);
    d.sync().ok();
    fs::remove_dir_all(d.here_path("P")).unwrap();
    let online = d.online();
    d.sync().ok();
    assert_eq!(d.online(), online);
    assert_eq!(
        d.placeholders(),
        ["P/a.txt".to_string(), "P/sub".to_string()].into()
    );
    d.check_settled();
}

/// A missing account folder stops the sync.
#[test]
fn a_missing_account_folder_stops_the_sync() {
    let mut d = drive(Online::OneDrive);
    let online = d.online();
    fs::rename(d.here_path(""), d.here_path("../moved")).unwrap();
    assert!(!d.sync().ok);
    assert_eq!(d.online(), online);
    assert!(!d.here_path("").exists());
}

/// A link in place of a folder on demand stops the sync.
#[cfg(unix)]
#[test]
fn a_link_in_place_of_a_folder_stops_the_sync() {
    let mut d = drive(Online::OneDrive);
    let online = d.online();
    fs::rename(d.here_path("P"), d.here_path("../other")).unwrap();
    std::os::unix::fs::symlink(d.here_path("../other"), d.here_path("P")).unwrap();
    assert!(!d.sync().ok);
    assert_eq!(d.online(), online);
}

/// Folders that are deleted online: an open folder in a folder on demand,
/// and the folder on demand itself. The local files go to the Trash, and a
/// file that changed here uploads again.
#[test]
fn a_folder_is_deleted_online() {
    for path in ["P/sub", "P"] {
        let mut d = Drive::new(Online::OneDrive, |_| {});
        for file in ["P/a.txt", "P/sub/s.txt", "P/sub/t.txt", "P/sub/u.txt"] {
            d.put_online(file, "old", 10_000);
        }
        d.first_sync();
        d.send(Cmd::Open(d.here_path("P/sub.drivecraft")));
        d.wait("open folder", |ev| {
            matches!(ev, Ev::Opened(_)).then_some(())
        });
        d.download(&["P/sub/s.txt", "P/sub/t.txt"]);
        d.sync().ok();
        d.put_here("P/sub/t.txt", "edited here", 100);
        fs::remove_dir_all(d.online_path(path)).unwrap();
        d.sync().ok();
        let left: &[(&str, &str)] = if path == "P" {
            &[]
        } else {
            &[("P/a.txt", "old")]
        };
        d.check(&[("P/sub/t.txt", "edited here")], left);
        assert_eq!(d.trash().into_values().collect::<Vec<_>>(), ["old"]);
        d.check_settled();
    }
}

/// A folder on demand goes off while a file did not upload: the folder and
/// the file stay.
#[test]
fn a_folder_with_a_change_that_waits_does_not_go_off() {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    let files: Vec<String> = (0..25).map(|i| format!("P/m{i:02}.txt")).collect();
    let files: Vec<&str> = files.iter().map(String::as_str).collect();
    for file in &files {
        d.put_online(file, "old", 10_000);
    }
    d.ready(&files);
    for file in &files {
        d.put_here(file, "edited here", 100);
    }
    let id = d.id();
    d.sync_after(Cmd::SetKeep(id, "P".into(), false));
    assert_eq!(d.here().len(), 25, "the changes are only here");
    assert!(d.here().values().all(|t| t == "edited here"));
}

/// The server does not answer: nothing changes here, and the sync says so.
#[test]
fn a_failed_listing_changes_nothing() {
    let mut d = drive(Online::Sftp);
    d.download(&["P/a.txt"]);
    d.sync().ok();
    // Without them, rclone tries again for 40 seconds.
    d.take_host().quit();
    d.start_engine(&[("RCLONE_LOW_LEVEL_RETRIES", "1")]);
    d.wait_sync().ok();
    d.put_here("P/n.txt", "new here", 100);
    d.stop_server();
    let (here, placeholders, online) = (d.here(), d.placeholders(), d.online());
    let synced = d.sync();
    assert!(!synced.ok, "{synced:?}");
    assert_eq!(
        (d.here(), d.placeholders(), d.online()),
        (here, placeholders, online)
    );
}

/// A link to a file does not sync, and is no error.
#[cfg(unix)]
#[test]
fn a_link_in_a_folder_on_demand_does_not_sync() {
    let mut d = drive(Online::OneDrive);
    fs::write(d.here_path("../target.txt"), "outside").unwrap();
    std::os::unix::fs::symlink(d.here_path("../target.txt"), d.here_path("P/link.txt")).unwrap();
    d.sync().ok();
    d.sync().ok();
    assert_eq!(d.online().len(), 2);
}

/// rclone writes some characters of a name differently ("Icon\r" is
/// "Icon\u{240d}"). macOS makes such a file for a folder with an icon.
#[cfg(unix)]
#[test]
fn names_that_rclone_writes_differently() {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    for name in ["Docs/Icon\r", "Docs/a\tb.txt", "P/c\td.txt", "P/e.txt"] {
        d.put_online(name, "old", 10_000);
    }
    d.first_sync();
    let id = d.id();
    d.sync_after(Cmd::SetOnlineOnly(id, "Docs".into())).ok();
    let names = ["Docs/Icon\r", "Docs/a\tb.txt", "P/c\td.txt"];
    assert!(names.iter().all(|n| d.placeholders().contains(*n)));
    d.check_settled();
    d.download(&names);
    d.put_here("P/n\tn.txt", "new here", 100);
    d.sync().ok();
    d.put_here("Docs/Icon\r", "edited here", 100);
    d.delete_online("P/c\td.txt");
    d.sync().ok();
    d.check(
        &[
            ("Docs/Icon\r", "edited here"),
            ("Docs/a\tb.txt", "old"),
            ("P/n\tn.txt", "new here"),
        ],
        &[("P/e.txt", "old")],
    );
    d.check_settled();
}

/// The same in a folder that bisync syncs, before a full resync: the older
/// version online would go.
#[cfg(unix)]
#[test]
fn a_full_resync_with_a_name_that_rclone_writes_differently() {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    d.put_online("Docs/a\tb.txt", "old", 10_000);
    d.put_online("Docs/c.txt", "c", 10_000);
    d.first_sync();
    d.put_online("Docs/a\tb.txt", "older file", 90_000);
    let id = d.id();
    d.sync_after(Cmd::Resync(id)).ok();
    assert!(d.online().values().any(|t| t == "older file"));
    d.check_settled();
}

/// The name looks like an upload of rclone that did not end.
#[test]
fn a_file_with_the_name_of_an_unfinished_upload() {
    let mut d = drive(Online::OneDrive);
    d.put_here("P/x.a474d44a.partial", "mine", 100);
    d.sync().ok();
    d.sync().ok();
    assert_eq!(d.here()["P/x.a474d44a.partial"], "mine");
    assert_eq!(d.online()["P/x.a474d44a.partial"], "mine");
    d.check_settled();
}

/// SFTP has no online trash, so DriveCraft asks before a delete. A rename is
/// no delete: the file goes online with its new name first.
#[test]
fn a_rename_without_an_online_trash_does_not_ask() {
    let mut d = Drive::new(Online::Sftp, |_| {});
    for file in ["P/a.txt", "P/b.txt", "P/c.txt"] {
        d.put_online(file, file, 10_000);
    }
    d.ready(&["P/a.txt", "P/b.txt", "P/c.txt"]);
    std::fs::rename(d.here_path("P/a.txt"), d.here_path("P/new name.txt")).unwrap();
    d.sync().ok();
    assert!(d.pending_deletes().is_empty());
    let files = [("P/new name.txt", "P/a.txt"), ("P/b.txt", "P/b.txt")];
    d.check(&[&files[..], &[("P/c.txt", "P/c.txt")]].concat(), &[]);
    // A real delete still asks, also next to a new file.
    d.delete_here("P/b.txt");
    d.put_here("P/other.txt", "other", 100);
    d.sync().ok();
    assert_eq!(d.pending_deletes(), ["P/b.txt".to_string()].into());
    assert!(d.online().contains_key("P/b.txt"));
}

/// The upload of the new name fails: the old file stays online.
#[cfg(unix)]
#[test]
fn a_rename_that_cannot_upload_keeps_the_old_file() {
    use std::os::unix::fs::PermissionsExt;
    let mut d = Drive::new(Online::Sftp, |_| {});
    d.put_online("P/a.txt", "a", 10_000);
    d.put_online("P/Sub/b.txt", "b", 10_000);
    d.ready(&["P/a.txt"]);
    std::fs::rename(d.here_path("P/a.txt"), d.here_path("P/new.txt")).unwrap();
    let locked = d.here_path("P/new.txt");
    std::fs::set_permissions(&locked, PermissionsExt::from_mode(0o000)).unwrap();
    assert!(
        std::fs::read(&locked).is_err(),
        "run this test as a user that cannot read each file"
    );
    let synced = d.sync();
    assert!(!synced.ok);
    assert_eq!(d.online()["P/a.txt"], "a");
    std::fs::set_permissions(&locked, PermissionsExt::from_mode(0o600)).unwrap();
    d.sync().ok();
    assert_eq!(d.online()["P/new.txt"], "a");
    assert!(!d.online().contains_key("P/a.txt") && d.pending_deletes().is_empty());
}

/// Placeholders get new names, and a name that became free goes to another
/// one. All renames go online. The names sort in the wrong order, so the order
/// of the renames counts. Found by seed 190078.
#[test]
fn a_placeholder_gets_a_name_that_became_free() {
    let chains: [&[&str]; 3] = [
        &["b.txt", "one", "two"],
        &["a.txt", "b.txt", "one", "two", "zero"],
        &["two", "one", "b.txt", "a.new"],
    ];
    std::thread::scope(|scope| {
        for online in [Online::OneDrive, Online::Mega, Online::Sftp] {
            for chain in chains {
                scope.spawn(move || chain_of_renames(online, chain));
            }
        }
    });
}

/// Each name of `chain` goes to the next one. The last name is free.
fn chain_of_renames(online: Online, chain: &[&str]) {
    let mut d = Drive::new(online, |_| {});
    let old = [
        ("a.txt", "", "a"),
        ("b.txt", "", "b"),
        ("one", "/s.txt", "1"),
        ("two", "/s.txt", "2"),
        ("real.txt", "", "real"),
    ];
    let used = |name: &str| chain[..chain.len() - 1].contains(&name) || name == "real.txt";
    for (name, file, text) in old.into_iter().filter(|(name, ..)| used(name)) {
        d.put_online(&format!("P/{name}{file}"), text, 10_000);
    }
    d.ready(&["P/real.txt"]);
    for names in chain.windows(2).rev() {
        let path = |name: &str| d.here_path(&format!("P/{name}.drivecraft"));
        fs::rename(path(names[0]), path(names[1])).unwrap();
    }
    d.sync().ok();
    for names in chain.windows(2) {
        let (_, file, text) = old.iter().find(|(name, ..)| *name == names[0]).unwrap();
        let path = format!("P/{}{file}", names[1]);
        let now = d.online().get(&path).cloned();
        assert_eq!(now.as_deref(), Some(*text), "{online:?} {chain:?} {path}");
    }
    assert_eq!(d.online().len(), chain.len());
    assert_eq!(d.placeholders().len(), chain.len() - 1);
    d.check_settled();
}

/// Two placeholders change places. No order of the renames works, so nothing
/// changes online, and the placeholders get their names back.
#[test]
fn two_placeholders_change_places() {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    d.put_online("P/a.txt", "a", 10_000);
    d.put_online("P/dir/s.txt", "s", 10_000);
    d.first_sync();
    let (before, here) = (d.online(), d.placeholders());
    let path = |name: &str| d.here_path(&format!("P/{name}.drivecraft"));
    for (from, to) in [("a.txt", "x"), ("dir", "a.txt"), ("x", "dir")] {
        fs::rename(path(from), path(to)).unwrap();
    }
    let synced = d.sync().ok();
    assert_eq!(
        synced
            .errors()
            .iter()
            .filter(|e| e.contains("exists"))
            .count(),
        2
    );
    assert_eq!(d.online(), before);
    assert_eq!(d.placeholders(), here);
    d.check_settled();
    d.download(&["P/a.txt"]);
    assert_eq!(d.here()["P/a.txt"], "a");
}
