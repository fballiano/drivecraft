//! A new letter case of a name (`a.txt` to `A.txt`). macOS, Windows, and
//! providers such as OneDrive see one file; bisync sees a delete and a new
//! file. Found by the generated cases.

use std::fs;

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
                if folder == "P" && cfg!(target_os = "linux") {
                    // Linux sees another file. It is new online, so it gets a
                    // placeholder, and the old one goes.
                    assert!(d.placeholders().contains("P/A.txt"));
                    assert!(!d.here().contains_key("P/a.txt"));
                    d.check_settled();
                } else {
                    check(d, folder, "old");
                }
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
