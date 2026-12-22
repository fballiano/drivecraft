//! Changes the files that bisync syncs, without a resync.
//!
//! bisync stops when the MD5 of its filter file is not the one of the last
//! resync, and a resync brings deleted files back. So DriveCraft changes the
//! file lists of bisync itself, then writes the new MD5, then the filter file
//! (tested with rclone v1.76.0):
//!
//! 1. The lines of the files that leave go from the path2 list, then from
//!    the path1 list. A folder leaves when it goes off or on demand.
//! 2. The lines of the files that join go into the path2 list, then into the
//!    path1 list: the files of a folder that was on demand and is on now.
//! 3. The MD5 of the new rules.
//! 4. The filter file.
//!
//! A file that joins without a line is new for bisync: it copies a file that
//! is on one side, and compares a file that is on both.
//!
//! **A crash after the first list is dangerous:** bisync then takes the lines
//! in the path1 list as local deletes, also for files that the filter
//! excludes, and deletes the files online (tested). So `prepare` runs before
//! each bisync, and an error stops the sync.

use std::fs;
use std::io::Result;
use std::path::Path;

use crate::listings;
use crate::settings::{filters_match_last_resync, rules_md5};

/// The files of bisync for one account.
pub struct Files<'a> {
    /// `Settings::bisync_dir`, and the session of the account.
    pub dir: &'a Path,
    pub session: &'a str,
    /// `Settings::filters_file`.
    pub filters: &'a Path,
}

/// Makes the lists, the MD5, and the filter file fit `rules`. `syncs` is true
/// for a path (NFC) that bisync syncs with these rules. `joining` are the
/// lines (path1, path2) of files that were the same on both sides after their
/// last sync. Without lists, `joining` makes them. Do not call it while a
/// bisync of the account runs.
pub fn prepare(
    files: &Files,
    rules: &str,
    syncs: impl Fn(&str) -> bool,
    joining: Vec<(String, String)>,
) -> Result<()> {
    listings::remove_lines_where(files.dir, files.session, |p| !syncs(p))?;
    let list = |side: &str| files.dir.join(format!("{}.{side}.lst", files.session));
    let known = listings::exist(files.dir, files.session);
    if !joining.is_empty() {
        // After a critical error, only the backups exist (`prior`).
        for (side, prior) in ["path1", "path2"]
            .iter()
            .zip(listings::prior(files.dir, files.session))
            .rev()
        {
            if known && prior != list(side) {
                craft_atomic::atomic_write(&list(side), &fs::read(prior)?)?;
            }
        }
        let (here, online): (Vec<String>, Vec<String>) = joining.into_iter().unzip();
        for (side, lines) in [("path2", online), ("path1", here)] {
            if !known {
                // Not an empty list: bisync refuses it, and so does DriveCraft.
                let text = format!("{}\n{}\n", listings::HEADER, lines.join("\n"));
                craft_atomic::atomic_write(&list(side), text.as_bytes())?;
            }
            listings::add_lines(&list(side), &lines)?;
        }
    }
    let mut md5_file = files.filters.as_os_str().to_owned();
    md5_file.push(".md5");
    let stored = fs::read_to_string(&md5_file).ok();
    if listings::exist(files.dir, files.session)
        && !filters_match_last_resync(rules, stored.as_deref())
    {
        craft_atomic::atomic_write(Path::new(&md5_file), rules_md5(rules).as_bytes())?;
    }
    craft_atomic::atomic_write(files.filters, rules.as_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const OLD: &str = "- .DS_Store\n+ /*\n+ /Docs/**\n+ /P/**\n- **\n";
    const NEW: &str = "- .DS_Store\n+ /*\n+ /Docs/**\n- **\n";

    struct Test {
        dir: PathBuf,
        filters: PathBuf,
    }

    impl Test {
        /// The files after a resync with the rules `OLD`.
        fn new(name: &str) -> Test {
            let dir = std::env::temp_dir().join(format!("drivecraft-handover-{name}"));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            let t = Test {
                filters: dir.join("filters.txt"),
                dir,
            };
            let list = format!("{}\n{}{}", listings::HEADER, line("Docs/a"), line("P/b"));
            for side in ["path1", "path2"] {
                fs::write(t.list(side), &list).unwrap();
            }
            fs::write(&t.filters, OLD).unwrap();
            fs::write(t.md5(), rules_md5(OLD)).unwrap();
            t
        }

        fn list(&self, side: &str) -> PathBuf {
            self.dir.join(format!("s.{side}.lst"))
        }

        fn md5(&self) -> PathBuf {
            self.dir.join("filters.txt.md5")
        }

        fn has(&self, side: &str, path: &str) -> bool {
            fs::read_to_string(self.list(side))
                .unwrap()
                .contains(&format!("\"{path}\""))
        }

        fn prepare(&self, rules: &str, joining: Vec<(String, String)>) {
            let files = Files {
                dir: &self.dir,
                session: "s",
                filters: &self.filters,
            };
            let syncs = |p: &str| !p.starts_with("P/") || rules.contains("/P/");
            prepare(&files, rules, syncs, joining).unwrap();
        }

        /// bisync would run without a resync, and it does not see `P`.
        fn check_left(&self) {
            for side in ["path1", "path2"] {
                assert!(self.has(side, "Docs/a") && !self.has(side, "P/b"), "{side}");
            }
            assert_eq!(fs::read_to_string(&self.filters).unwrap(), NEW);
            assert_eq!(fs::read_to_string(self.md5()).unwrap(), rules_md5(NEW));
        }
    }

    fn line(path: &str) -> String {
        let time = jiff::Timestamp::from_second(1_000).unwrap();
        listings::listing_line(4, time, path).unwrap() + "\n"
    }

    #[test]
    fn a_folder_leaves_bisync_without_a_resync() {
        let t = Test::new("leave");
        for _ in 0..2 {
            t.prepare(NEW, vec![]);
            t.check_left();
        }
    }

    /// The state after a crash behind each step. The next start repairs it
    /// before a bisync runs.
    #[test]
    fn a_crash_after_each_step_is_repaired() {
        for step in 1..=3 {
            let t = Test::new(&format!("crash{step}"));
            let without = format!("{}\n{}", listings::HEADER, line("Docs/a"));
            fs::write(t.list("path2"), &without).unwrap();
            if step >= 2 {
                fs::write(t.list("path1"), &without).unwrap();
            }
            if step >= 3 {
                fs::write(t.md5(), rules_md5(NEW)).unwrap();
            }
            t.prepare(NEW, vec![]);
            t.check_left();
        }
    }

    #[test]
    fn a_folder_joins_bisync_with_its_lines() {
        for lists in [true, false] {
            let t = Test::new(&format!("join-{lists}"));
            t.prepare(NEW, vec![]);
            if !lists {
                fs::remove_file(t.list("path1")).unwrap();
                fs::remove_file(t.list("path2")).unwrap();
            }
            let b = line("P/b").trim_end().to_string();
            t.prepare(OLD, vec![(b.clone(), b)]);
            for side in ["path1", "path2"] {
                assert_eq!(t.has(side, "Docs/a"), lists, "{side}");
                assert!(t.has(side, "P/b"), "{side}");
            }
            assert_eq!(fs::read_to_string(t.md5()).unwrap(), rules_md5(OLD));
        }
    }

    /// The first sync makes the lists and the MD5 itself.
    #[test]
    fn without_lists_only_the_filter_file_changes() {
        let t = Test::new("first");
        fs::remove_file(t.list("path1")).unwrap();
        t.prepare(NEW, vec![]);
        assert_eq!(fs::read_to_string(&t.filters).unwrap(), NEW);
        assert_eq!(fs::read_to_string(t.md5()).unwrap(), rules_md5(OLD));
        assert!(!t.list("path1").exists());
    }
}
