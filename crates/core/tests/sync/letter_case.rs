//! A new letter case of a name (`a.txt` to `A.txt`). macOS, Windows, and
//! providers such as OneDrive see one file; bisync sees a delete and a new
//! file. Found by the generated cases.

use std::fs;

#[cfg(target_os = "macos")]
use crate::host::Cmd;
use crate::support::{Drive, Online};

fn drive() -> Drive {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    for folder in ["Docs", "P"] {
        for name in ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"] {
            d.put_online(&format!("{folder}/{name}"), "old", 10_000);
        }
    }
    d.ready(&["P/a.txt", "P/b.txt", "P/c.txt", "P/d.txt"]);
    d
}

/// The files with the names that the disk shows, in both letter cases.
fn check(mut d: Drive, folder: &str, text: &str) {
    for files in [d.here(), d.online()] {
        assert_eq!(
            files.get(&format!("{folder}/A.txt")).map(String::as_str),
            Some(text),
            "{files:?}"
        );
        assert!(!files.contains_key(&format!("{folder}/a.txt")), "{files:?}");
    }
    d.check_settled();
}

#[test]
fn a_new_letter_case_here() {
    std::thread::scope(|scope| {
        for folder in ["Docs", "P"] {
            for edit in [false, true] {
                scope.spawn(move || {
                    let mut d = drive();
                    let (from, to) = (format!("{folder}/a.txt"), format!("{folder}/A.txt"));
                    fs::rename(d.here_path(&from), d.here_path(&to)).unwrap();
                    if edit {
                        d.put_here(&to, "edited here", 100);
                    }
                    d.sync().ok();
                    check(d, folder, if edit { "edited here" } else { "old" });
                });
            }
        }
    });
}

#[test]
fn a_new_letter_case_online() {
    std::thread::scope(|scope| {
        for folder in ["Docs", "P"] {
            scope.spawn(move || {
                let mut d = drive();
                let (from, to) = (format!("{folder}/a.txt"), format!("{folder}/A.txt"));
                fs::rename(d.online_path(&from), d.online_path(&to)).unwrap();
                d.sync().ok();
                check(d, folder, "old");
            });
        }
    });
}

/// The rename here and an edit online: no version goes.
#[test]
fn a_new_letter_case_here_and_an_edit_online() {
    let mut d = drive();
    fs::rename(d.here_path("Docs/a.txt"), d.here_path("Docs/A.txt")).unwrap();
    d.put_online("Docs/a.txt", "edited online", 100);
    d.sync().ok();
    assert_eq!(
        d.here(),
        d.online()
            .into_iter()
            .filter(|(p, _)| p != "P/e.txt")
            .collect()
    );
    assert!(d.online().values().any(|t| t == "edited online"));
    d.check_settled();
}

/// The placeholder follows the name of the file online.
#[test]
fn a_new_letter_case_of_a_file_that_is_only_online() {
    let mut d = drive();
    fs::rename(d.online_path("P/e.txt"), d.online_path("P/E.txt")).unwrap();
    d.sync().ok();
    assert_eq!(d.placeholders(), ["P/E.txt".to_string()].into());
    d.check_settled();
}

/// Two edits, and a new letter case on one side: both versions stay.
#[test]
fn a_new_letter_case_and_two_edits() {
    std::thread::scope(|scope| {
        for folder in ["Docs", "P"] {
            for (here, resync) in [(true, false), (false, false), (true, true)] {
                scope.spawn(move || {
                    let mut d = drive();
                    let (from, to) = (format!("{folder}/a.txt"), format!("{folder}/A.txt"));
                    let (new_here, new_online) = if here { (&to, &from) } else { (&from, &to) };
                    if here {
                        fs::rename(d.here_path(&from), d.here_path(&to)).unwrap();
                    } else {
                        fs::rename(d.online_path(&from), d.online_path(&to)).unwrap();
                    }
                    d.put_here(new_here, "edited here", 100);
                    d.put_online(new_online, "edited online", 500);
                    if resync {
                        let id = d.id();
                        d.sync_after(crate::host::Cmd::Resync(id)).ok();
                    }
                    d.sync().ok();
                    for text in ["edited here", "edited online"] {
                        assert!(
                            d.online().values().any(|t| t == text),
                            "{folder}, renamed here: {here}, resync: {resync}: {text} is gone"
                        );
                    }
                    d.check_settled();
                });
            }
        }
    });
}

/// An older file and a new letter case on one side, then a full resync, which
/// would keep only the newer version.
#[test]
fn a_full_resync_after_a_new_letter_case_and_an_older_file() {
    std::thread::scope(|scope| {
        for here in [true, false] {
            scope.spawn(move || {
                let mut d = drive();
                let path = |p: &str| {
                    if here {
                        d.here_path(p)
                    } else {
                        d.online_path(p)
                    }
                };
                fs::rename(path("Docs/a.txt"), path("Docs/A.txt")).unwrap();
                if here {
                    d.put_here("Docs/A.txt", "older file", 90_000);
                } else {
                    d.put_online("Docs/A.txt", "older file", 90_000);
                }
                let id = d.id();
                d.sync_after(crate::host::Cmd::Resync(id)).ok();
                assert!(
                    d.online().values().any(|t| t == "older file"),
                    "changed here: {here}: the older file is gone"
                );
                d.check_settled();
            });
        }
    });
}

/// Linux and MEGA see two files.
#[cfg(target_os = "linux")]
#[test]
fn two_files_that_differ_only_in_the_letter_case() {
    let mut d = Drive::new(Online::Mega, |_| {});
    d.put_online("P/a.txt", "aaaa", 10_000);
    d.put_online("P/b.txt", "bbbb", 10_000);
    d.ready(&["P/a.txt", "P/b.txt"]);
    d.put_online("P/A.txt", "AAAA", 100);
    // The same size and time as the file next to it.
    d.put_here("P/B.txt", "bbbb", 10_000);
    d.sync().ok();
    d.check(
        &[
            ("P/a.txt", "aaaa"),
            ("P/b.txt", "bbbb"),
            ("P/B.txt", "bbbb"),
        ],
        &[("P/A.txt", "AAAA")],
    );
    d.check_settled();
}

/// The user changes the letter case of an open folder: nothing goes to the
/// Trash, and nothing is deleted online.
#[test]
fn a_new_letter_case_of_an_open_folder() {
    for kind in [Online::OneDrive, Online::Mega] {
        let mut d = Drive::new(kind, |_| {});
        for file in ["P/Sub/a.txt", "P/Sub/b.txt"] {
            d.put_online(file, "old", 10_000);
        }
        d.first_sync();
        d.send(crate::host::Cmd::Open(d.here_path("P/Sub.drivecraft")));
        d.wait("open folder", |ev| {
            matches!(ev, crate::host::Ev::Opened(_)).then_some(())
        });
        d.download(&["P/Sub/a.txt"]);
        d.sync().ok();
        fs::rename(d.here_path("P/Sub"), d.here_path("P/sub")).unwrap();
        d.sync().ok();
        d.sync().ok();
        assert_eq!(d.here().into_values().collect::<Vec<_>>(), ["old"]);
        assert_eq!(d.placeholders().len(), 1);
        assert_eq!(d.online().len(), 2, "{:?}", d.online());
        assert!(d.trash().is_empty());
        d.check_settled();
    }
}

/// The names have different Unicode forms, and the user changes the letter
/// case here: of a file on demand, of a placeholder, and of a file in a folder
/// that is on. rclone deletes a file when both change in one step.
#[test]
fn a_new_letter_case_of_a_name_with_an_accent() {
    std::thread::scope(|scope| {
        for (old, new) in [
            ("Cafe\u{301}.txt", "caf\u{e9}.txt"),
            ("Caf\u{e9}.txt", "cafe\u{301}.txt"),
        ] {
            for (folder, placeholder) in [("P", false), ("P", true), ("Docs", false)] {
                scope.spawn(move || {
                    let mut d = Drive::new(Online::OneDrive, |_| {});
                    d.put_online(&format!("{folder}/{old}"), "text", 10_000);
                    d.put_online("Docs/keep.txt", "keep", 10_000);
                    d.first_sync();
                    if folder == "P" && !placeholder {
                        d.download(&[&format!("P/{old}")]);
                        d.sync().ok();
                    }
                    let end = if placeholder { ".drivecraft" } else { "" };
                    let path = |name: &str| d.here_path(&format!("{folder}/{name}{end}"));
                    // The name on the disk can have the other form.
                    let from = [old, "Cafe\u{301}.txt", "Caf\u{e9}.txt"];
                    let from = from.iter().find(|n| path(n).exists()).unwrap();
                    fs::rename(path(from), path(new)).unwrap();
                    d.sync().ok();
                    d.sync().ok();
                    let online = d.online();
                    assert_eq!(online.len(), 2, "{folder} {placeholder}: {online:?}");
                    let new = online.get(&format!("{folder}/caf\u{e9}.txt"));
                    // Without the letter case on the disk, the placeholder gets
                    // the name online back.
                    let old = online.get(&format!("{folder}/Caf\u{e9}.txt"));
                    let found = if placeholder { new.or(old) } else { new };
                    assert_eq!(found.map(String::as_str), Some("text"), "{online:?}");
                    d.check_settled();
                });
            }
        }
    });
}

/// The placeholder of a folder gets a new letter case. Also with a name that
/// has another Unicode form, and with a second folder of that name.
#[test]
fn a_new_letter_case_of_the_placeholder_of_a_folder() {
    std::thread::scope(|scope| {
        for kind in [Online::OneDrive, Online::Mega, Online::Sftp] {
            for (old, new) in [("Sub", "sub"), ("Cafe\u{301}", "caf\u{e9}")] {
                scope.spawn(move || {
                    let mut d = Drive::new(kind, |_| {});
                    for file in ["a.txt", "Deep/b.txt"] {
                        d.put_online(&format!("P/{old}/{file}"), file, 10_000);
                    }
                    d.first_sync();
                    let path = |name: &str| d.here_path(&format!("P/{name}.drivecraft"));
                    let from = [old, "Caf\u{e9}"];
                    let from = from.iter().find(|n| path(n).exists()).unwrap();
                    fs::rename(path(from), path(new)).unwrap();
                    d.sync().ok();
                    d.sync().ok();
                    let mut online: Vec<String> = d.online().into_values().collect();
                    online.sort();
                    assert_eq!(online, ["Deep/b.txt", "a.txt"], "{kind:?} {old}");
                    assert_eq!(d.placeholders().len(), 1, "{:?}", d.placeholders());
                    assert!(d.here().is_empty() && d.trash().is_empty());
                    d.check_settled();
                });
            }
        }
    });
}

/// A new letter case of a folder in a folder that is on: no file goes.
#[test]
fn a_new_letter_case_of_a_folder_that_is_on() {
    for (kind, here) in [
        (Online::OneDrive, true),
        (Online::OneDrive, false),
        (Online::Mega, true),
        (Online::Sftp, true),
    ] {
        if kind != Online::OneDrive && !cfg!(target_os = "linux") {
            continue; // MEGA sees the letter case, but the disk of the server does not.
        }
        let mut d = Drive::new(kind, |_| {});
        let all = ["Docs/Sub/a.txt", "Docs/Sub/b.txt", "Docs/c.txt"];
        for file in all {
            d.put_online(file, file, 10_000);
        }
        d.first_sync();
        let path = |p: &str| {
            if here {
                d.here_path(p)
            } else {
                d.online_path(p)
            }
        };
        fs::rename(path("Docs/Sub"), path("Docs/sub")).unwrap();
        d.sync().ok();
        d.sync().ok();
        for (side, files) in [("here", d.here()), ("online", d.online())] {
            let mut texts: Vec<String> = files.into_values().collect();
            texts.sort();
            assert_eq!(texts, all, "{kind:?}, renamed here: {here}, {side}");
        }
    }
}

/// A conflict copy exists, and the file gets a new letter case and changes on
/// both sides: the new copy must not replace the old one (seed 70925).
#[test]
fn a_new_letter_case_and_an_older_conflict_copy() {
    std::thread::scope(|scope| {
        for folder in ["P", "Docs"] {
            scope.spawn(move || {
                let mut d = drive();
                let path = |name: &str| format!("{folder}/{name}");
                d.put_here(&path("a.conflict1.txt"), "older copy", 500);
                d.put_here(&path("a.txt"), "edited here", 90_000);
                fs::rename(d.online_path(&path("a.txt")), d.online_path(&path("A.txt"))).unwrap();
                d.put_online(&path("A.txt"), "edited online", 100);
                d.sync().ok();
                for text in ["older copy", "edited here", "edited online"] {
                    let online = d.online();
                    assert!(online.values().any(|t| t == text), "{text}: {online:?}");
                }
                d.check_settled();
            });
        }
    });
}

/// Linux: two files that differ only in the letter case are here, and one of
/// them is deleted online. The other one must not change.
#[cfg(target_os = "linux")]
#[test]
fn one_of_two_names_is_deleted_online() {
    let mut d = Drive::new(Online::Mega, |_| {});
    d.put_online("P/a.txt", "small", 10_000);
    d.put_online("P/A.txt", "large!", 10_000);
    d.ready(&["P/a.txt", "P/A.txt"]);
    d.delete_online("P/a.txt");
    d.sync().ok();
    d.check(&[("P/A.txt", "large!")], &[]);
    assert_eq!(d.trash().into_values().collect::<Vec<_>>(), ["small"]);
    d.check_settled();
}

/// Linux: two files that differ only in the letter case are here, and online a
/// third form takes their place. Only one of them can get the new name.
#[cfg(target_os = "linux")]
#[test]
fn two_names_get_one_new_name_online() {
    let mut d = Drive::new(Online::Mega, |_| {});
    d.put_online("P/a.txt", "first", 10_000);
    d.put_online("P/a.TXT", "second!", 10_000);
    d.ready(&["P/a.txt", "P/a.TXT"]);
    d.delete_online("P/a.txt");
    d.delete_online("P/a.TXT");
    d.put_online("P/A.TXT", "third online", 100);
    d.sync().ok();
    let all: Vec<String> = d
        .trash()
        .into_values()
        .chain(d.here().into_values())
        .collect();
    let kept = |text: &str| all.iter().any(|t| t == text);
    assert!(kept("first") && kept("second!"), "one is gone: {all:?}");
    d.check_settled();
}

/// A new file online has the name of the next conflict copy, with another
/// letter case. The folder is on, so only the listing shows it (seed 110854).
#[test]
fn a_new_file_online_with_the_name_of_the_copy() {
    std::thread::scope(|scope| {
        for name in ["Docs/a.conflict1.txt", "Docs/A.CONFLICT1.txt"] {
            scope.spawn(move || {
                let mut d = Drive::new(Online::OneDrive, |_| {});
                d.put_online("Docs/A.txt", "old", 10_000);
                d.first_sync();
                d.put_here("Docs/A.txt", "here", 100);
                d.put_online("Docs/A.txt", "online", 200);
                d.put_online(name, "a file of the user", 90);
                d.sync().ok();
                d.sync().ok();
                for text in ["here", "online", "a file of the user"] {
                    assert!(
                        d.online().values().any(|t| t == text),
                        "{text}: {:?}",
                        d.online()
                    );
                }
                d.check_settled();
            });
        }
    });
}

/// The same with a file that is only online (issue #47).
#[test]
fn a_placeholder_with_the_name_of_the_copy_in_capitals() {
    let mut d = Drive::new(Online::OneDrive, |_| {});
    d.put_online("P/a.txt", "old", 10_000);
    d.put_online("P/a.CONFLICT1.txt", "a file of the user", 10_000);
    d.ready(&["P/a.txt"]);
    d.put_here("P/a.txt", "here", 100);
    d.put_online("P/a.txt", "online", 200);
    d.sync().ok();
    d.sync().ok();
    assert_eq!(d.online()["P/a.CONFLICT1.txt"], "a file of the user");
    assert_eq!(d.online().len(), 3, "{:?}", d.online());
    assert!(d.placeholders().contains("P/a.CONFLICT1.txt"));
}

/// The user deletes a placeholder. Before the sync, the file online gets a new
/// letter case and new content. The user did not see that version, so it
/// stays (seed 160736). With and without the question.
#[test]
fn a_deleted_placeholder_has_another_letter_case_online() {
    std::thread::scope(|scope| {
        for asks in [false, true] {
            scope.spawn(move || {
                let mut d = Drive::new(Online::OneDrive, |_| {});
                let count = if asks { 21 } else { 1 };
                let files: Vec<String> = (0..count).map(|i| format!("P/a{i:02}.txt")).collect();
                for file in &files {
                    d.put_online(file, "old", 10_000);
                }
                d.first_sync();
                d.sync().ok();
                for file in &files {
                    std::fs::remove_file(d.here_path(&format!("{file}.drivecraft"))).unwrap();
                }
                if asks {
                    d.sync().ok();
                    assert_eq!(d.pending_deletes().len(), 21);
                }
                d.delete_online("P/a00.txt");
                d.put_online("P/A00.txt", "new online", 100);
                if asks {
                    let waiting = d.pending_deletes();
                    d.answer(waiting, true);
                }
                d.sync().ok();
                d.sync().ok();
                assert_eq!(d.online()["P/A00.txt"], "new online");
                assert_eq!(d.online().len(), 1);
            });
        }
    });
}

/// The same folder is new on both sides, but the letter case or the Unicode
/// form of its name differs. bisync then stopped at each sync.
#[test]
fn a_new_folder_on_both_sides() {
    std::thread::scope(|scope| {
        for online in [Online::OneDrive, Online::Mega, Online::Sftp] {
            for root in ["Docs", "P"] {
                scope.spawn(move || {
                    let mut d = Drive::new(online, |_| {});
                    d.put_online(&format!("{root}/x.txt"), "x", 10_000);
                    d.first_sync();
                    let names = [("Work", "work"), ("Caf\u{e9}", "Cafe\u{301}")];
                    for (here, there) in names {
                        d.put_here(&format!("{root}/{here}/Sub/a.txt"), "here", 100);
                        d.put_online(&format!("{root}/{there}/SUB/b.txt"), "online", 100);
                        std::fs::create_dir_all(d.here_path(&format!("{root}/{here}/Empty")))
                            .unwrap();
                        std::fs::create_dir_all(d.online_path(&format!("{root}/{there}/EMPTY")))
                            .unwrap();
                    }
                    d.sync().ok();
                    d.sync().ok();
                    for (_, there) in names {
                        let there = drivecraft_core::settings::nfc(there);
                        let file = |name: &str| format!("{root}/{there}/SUB/{name}.txt");
                        assert_eq!(d.online()[&file("a")], "here", "{online:?}");
                        assert_eq!(d.online()[&file("b")], "online", "{online:?}");
                    }
                });
            }
        }
    });
}

/// Linux: Koofr and Nextcloud give each name the NFC form. A new folder with
/// an NFD name (from a Mac) has another name online after its first sync. bisync
/// then stopped, and many files must not count as deleted.
#[cfg(target_os = "linux")]
#[test]
fn the_provider_changes_the_form_of_a_folder() {
    std::thread::scope(|scope| {
        for (root, count) in [("Docs", 1), ("P", 1), ("Docs", 30)] {
            scope.spawn(move || {
                let mut d = Drive::new(Online::OneDrive, |_| {});
                d.put_online("Docs/x.txt", "x", 10_000);
                d.first_sync();
                let (nfd, nfc) = ("Cafe\u{301}", "Caf\u{e9}");
                for i in 0..count {
                    let file = format!("{root}/{nfd}/Sub {nfd}/{i}.txt");
                    d.put_here(&file, "here", 1000);
                }
                // A file has such a name too.
                d.put_here(&format!("{root}/{nfd}.txt"), "file", 1000);
                d.sync().ok();
                let path = |name: &str| d.online_path(root).join(name);
                let file = |name: &str| path(&format!("{name}.txt"));
                fs::rename(file(nfd), file(nfc)).unwrap();
                let sub = format!("{nfd}/Sub ");
                fs::rename(path(&format!("{sub}{nfd}")), path(&format!("{sub}{nfc}"))).unwrap();
                fs::rename(path(nfd), path(nfc)).unwrap();
                let first = format!("{root}/{nfc}/Sub {nfc}/0.txt");
                d.put_here(&format!("{root}/{nfd}/Sub {nfd}/0.txt"), "edited", 100);
                let synced = d.sync().ok();
                let sent = synced.changed("Uploaded");
                assert!(sent.len() <= 2 && sent.contains(&first), "{sent:?}");
                assert_eq!(d.here_path(&first).metadata().unwrap().len(), 6);
                assert_eq!(d.online()[&first], "edited");
                assert_eq!(d.here().len(), count + 2);
                assert_eq!(d.online(), d.here());
                assert!(d.trash().is_empty());
                d.check_settled();
            });
        }
    });
}

/// Two files online whose names differ only in the letter case, and a disk
/// here that has one file for both. One version was overwritten online, or each
/// sync made a new conflict copy.
#[cfg(target_os = "macos")]
#[test]
fn two_names_online_and_one_file_here() {
    std::thread::scope(|scope| {
        for online in [Online::Mega, Online::Sftp] {
            for edit in [None, Some("edited here")] {
                for same_size in [false, true] {
                    scope.spawn(move || two_names(online, edit, same_size));
                }
            }
        }
    });
}

#[cfg(target_os = "macos")]
fn two_names(online: Online, edit: Option<&str>, same_size: bool) {
    let capital = if same_size { "SMALL" } else { "CAPITAL" };
    let mut d = Drive::new_on_a_disk_with_letter_case(online, |_| {});
    d.put_online("Docs/a.txt", "small", 10_000);
    d.put_online("Docs/x.txt", "x", 10_000);
    d.first_sync();
    d.put_online("Docs/A.txt", capital, 5_000);
    d.sync().ok();
    // The next sync starts by itself, and corrects the file here.
    if let Some(text) = edit {
        d.put_here("Docs/a.txt", text, 100);
    }
    d.sync().ok();
    d.sync().ok();
    d.sync().ok();
    let files = d.online();
    assert_eq!(files["Docs/a.txt"], "small", "{files:?}");
    assert_eq!(files["Docs/A.txt"], capital, "{files:?}");
    if let Some(text) = edit {
        assert!(files.values().any(|t| t == text), "{files:?}");
    }
    assert_eq!(d.here()["Docs/a.txt"], "small");
    let names = d.saved_account().same_names;
    assert_eq!(names, ["Docs/A.txt".to_string()].into());
    d.check_settled();
    // An edit goes to the right one.
    d.put_here("Docs/a.txt", "edit of small", 50);
    d.sync().ok();
    assert_eq!(d.online()["Docs/a.txt"], "edit of small");
    assert_eq!(d.online()["Docs/A.txt"], capital);
    // The user renames the other one online: both sync.
    fs::rename(d.online_path("Docs/A.txt"), d.online_path("Docs/other.txt")).unwrap();
    d.sync().ok();
    d.sync().ok();
    assert_eq!(d.here()["Docs/other.txt"], capital);
    assert_eq!(d.saved_account().same_names, [].into());
    assert_eq!(d.here(), d.online());
    d.check_settled();
}

/// The same on demand, for files and folders: only one of the two has a
/// placeholder, and a delete of that one must not delete the other one online.
#[cfg(target_os = "macos")]
#[test]
fn two_names_on_demand_and_one_placeholder() {
    std::thread::scope(|scope| {
        for online in [Online::Mega, Online::Sftp] {
            scope.spawn(move || {
                let mut d = Drive::new_on_a_disk_with_letter_case(online, |_| {});
                d.put_online("P/a.txt", "small", 10_000);
                d.put_online("P/dir/s.txt", "dir", 10_000);
                d.first_sync();
                d.put_online("P/A.txt", "CAPITAL", 5_000);
                d.put_online("P/DIR/s.txt", "DIR", 5_000);
                d.sync().ok();
                let (a, dir) = ("P/a.txt".to_string(), "P/dir".to_string());
                assert_eq!(d.placeholders(), [a.clone(), dir.clone()].into());
                let names = d.saved_account().same_names;
                assert_eq!(names, ["P/A.txt", "P/DIR/"].map(String::from).into());
                d.check_settled();
                d.download(&["P/a.txt"]);
                assert_eq!(d.here()["P/a.txt"], "small");
                d.sync().ok();
                d.put_here("P/a.txt", "edited", 100);
                d.sync().ok();
                assert_eq!(d.online()["P/a.txt"], "edited");
                d.delete_here("P/a.txt");
                fs::remove_file(d.here_path("P/dir.drivecraft")).unwrap();
                d.sync().ok();
                let waiting = d.pending_deletes();
                assert!(waiting.iter().all(|p| *p == a || *p == dir), "{waiting:?}");
                d.answer(waiting, true);
                let left = [("P/A.txt", "CAPITAL"), ("P/DIR/s.txt", "DIR")];
                let left = left.map(|(p, t)| (p.to_string(), t.to_string()));
                assert_eq!(d.online(), left.into());
                // The other ones have the names now.
                d.sync().ok();
                let names = ["P/A.txt", "P/DIR"].map(String::from);
                assert_eq!(d.placeholders(), names.into());
                assert_eq!(d.saved_account().same_names, [].into());
                d.check_settled();
            });
        }
    });
}

/// The file or folder that syncs goes away. The other one takes its place, and
/// no sync deletes it online.
#[cfg(target_os = "macos")]
#[test]
fn two_names_online_and_the_first_one_goes_away() {
    std::thread::scope(|scope| {
        for online in [Online::Mega, Online::Sftp] {
            for here in [false, true] {
                scope.spawn(move || {
                    let mut d = Drive::new_on_a_disk_with_letter_case(online, |_| {});
                    d.put_online("Docs/a.txt", "small", 10_000);
                    d.put_online("Docs/x.txt", "x", 10_000);
                    d.put_online("Docs/y.txt", "y", 10_000);
                    d.first_sync();
                    d.put_online("Docs/A.txt", "CAPITAL", 5_000);
                    for _ in 0..3 {
                        d.sync().ok();
                    }
                    assert_eq!(d.here()["Docs/a.txt"], "small");
                    if here {
                        d.delete_here("Docs/a.txt");
                    } else {
                        fs::rename(d.online_path("Docs/a.txt"), d.online_path("Docs/b.txt"))
                            .unwrap();
                    }
                    for _ in 0..3 {
                        d.sync().ok();
                        assert_eq!(d.online()["Docs/A.txt"], "CAPITAL");
                    }
                    assert!(!d.online().contains_key("Docs/a.txt"), "{:?}", d.online());
                    assert_eq!(d.here(), d.online());
                    assert_eq!(d.saved_account().same_names, [].into());
                    d.check_settled();
                });
            }
        }
    });
}

/// A folder that stays online because of its name, and then its parent folder
/// changes from On demand to On. It must sync when the other one is gone.
#[cfg(target_os = "macos")]
#[test]
fn two_folders_online_and_the_parent_changes_to_on() {
    std::thread::scope(|scope| {
        for online in [Online::Mega, Online::Sftp] {
            scope.spawn(move || {
                let mut d = Drive::new_on_a_disk_with_letter_case(online, |_| {});
                d.put_online("P/dir/s.txt", "dir", 10_000);
                d.put_online("P/x.txt", "x", 10_000);
                d.first_sync();
                d.put_online("P/DIR/s.txt", "DIR", 5_000);
                d.sync().ok();
                let names = ["P/DIR/".to_string()].into();
                assert_eq!(d.saved_account().same_names, names);
                let id = d.id();
                d.send(Cmd::SetKeep(id, "P".into(), true));
                d.sync().ok();
                assert_eq!(d.saved_account().same_names, names);
                assert_eq!(d.here()["P/dir/s.txt"], "dir");
                fs::rename(d.online_path("P/dir"), d.online_path("P/other")).unwrap();
                for _ in 0..3 {
                    d.sync().ok();
                    assert_eq!(d.online()["P/DIR/s.txt"], "DIR");
                }
                assert_eq!(d.saved_account().same_names, [].into());
                assert_eq!(d.here(), d.online());
                d.check_settled();
            });
        }
    });
}

/// An edit here with the size of the other file is no copy of it: it does not
/// go to the Trash. MEGA has no times.
#[cfg(target_os = "macos")]
#[test]
fn two_names_online_and_an_edit_of_the_same_size() {
    for online in [Online::Mega, Online::Sftp] {
        two_names(online, Some("CHANGED"), false);
    }
}
