//! Moves folders between bisync and the sync of DriveCraft (files on
//! demand), without a resync of the other folders.
//!
//! bisync stops when the MD5 of its filter file is not the one of the last
//! resync, and a resync brings deleted files back. So DriveCraft changes the
//! file lists of bisync itself, then writes the new MD5, then the filter file
//! (tested with rclone v1.76.0):
//!
//! 1. The lines of the folders that leave go from the path2 list, then from
//!    the path1 list.
//! 2. The lines of the folders that join go into the path2 list, then into
//!    the path1 list.
//! 3. The MD5 of the new rules.
//! 4. The filter file. DriveCraft writes it before each bisync.
//!
//! **A crash after the first list is dangerous:** bisync then takes the lines
//! in the path1 list as local deletes, also for files that the filter
//! excludes, and deletes the files online (tested). So `prepare` runs before
//! each bisync, and an error stops the sync.

use std::collections::BTreeSet;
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

/// What changes between the two engines.
#[derive(Default)]
pub struct Moves {
    /// The include rules ("+ /Photos/**") of the folders that DriveCraft
    /// syncs itself.
    pub on_demand: BTreeSet<String>,
    /// The include rules of the folders that were on demand and that bisync
    /// syncs from now on. All their files are the same on both sides.
    pub joining: BTreeSet<String>,
    /// The lines of their files for the lists (path1, path2).
    pub lines: Vec<(String, String)>,
}

/// Makes the lists, the MD5, and the filter file fit `rules`. `leaves` is
/// true for a path (NFC) that bisync must not see. Returns true when the next
/// bisync must be a resync, because other rules changed too.
pub fn prepare(
    files: &Files,
    rules: &str,
    moves: &Moves,
    leaves: impl Fn(&str) -> bool,
) -> Result<bool> {
    if listings::locked(files.dir, files.session) {
        return Ok(false); // bisync stops at the lock, and reads no list.
    }
    listings::remove_lines_where(files.dir, files.session, leaves)?;
    let mut md5_file = files.filters.as_os_str().to_owned();
    md5_file.push(".md5");
    let stored = fs::read_to_string(&md5_file).ok();
    let same = |rules: &str| filters_match_last_resync(rules, stored.as_deref());
    let mut resync = false;
    if !same(rules) {
        let old = fs::read_to_string(files.filters).unwrap_or_default();
        if same(&old) && only_moves(&old, rules, moves) {
            let (here, online): (Vec<String>, Vec<String>) = moves.lines.iter().cloned().unzip();
            let list = |side: &str| files.dir.join(format!("{}.{side}.lst", files.session));
            listings::add_lines(&list("path2"), &online)?;
            listings::add_lines(&list("path1"), &here)?;
            craft_atomic::atomic_write(Path::new(&md5_file), rules_md5(rules).as_bytes())?;
        } else {
            resync = true;
        }
    }
    craft_atomic::atomic_write(files.filters, rules.as_bytes())?;
    Ok(resync)
}

/// True when the two rule sets differ only by the folders of `moves`.
fn only_moves(old: &str, new: &str, moves: &Moves) -> bool {
    let includes = |text: &str| -> BTreeSet<String> {
        let lines = text.lines().filter(|l| l.starts_with("+ "));
        lines.map(String::from).collect()
    };
    let others = |text: &str| -> Vec<String> {
        let lines = text.lines().filter(|l| !l.starts_with("+ "));
        lines.map(String::from).collect()
    };
    let (before, after) = (includes(old), includes(new));
    others(old) == others(new)
        && before
            .difference(&after)
            .all(|r| moves.on_demand.contains(r))
        && after.difference(&before).all(|r| moves.joining.contains(r))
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
            let list = "# bisync listing v1\n".to_string() + &line("Docs/a") + &line("P/b");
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

        fn prepare(&self, rules: &str, moves: &Moves) -> bool {
            let files = Files {
                dir: &self.dir,
                session: "s",
                filters: &self.filters,
            };
            let leaves = |p: &str| p.starts_with("P/") && !moves.on_demand.is_empty();
            prepare(&files, rules, moves, leaves).unwrap()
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

    fn leaving() -> Moves {
        Moves {
            on_demand: ["+ /P/**".to_string()].into(),
            ..Default::default()
        }
    }

    #[test]
    fn a_folder_leaves_bisync_without_a_resync() {
        let t = Test::new("leave");
        assert!(!t.prepare(NEW, &leaving()));
        t.check_left();
        assert!(!t.prepare(NEW, &leaving()), "a second time");
        t.check_left();
    }

    /// The state after a crash behind each step. The next start repairs it
    /// before a bisync runs.
    #[test]
    fn a_crash_after_each_step_is_repaired() {
        for step in 1..=3 {
            let t = Test::new(&format!("crash{step}"));
            let without = "# bisync listing v1\n".to_string() + &line("Docs/a");
            fs::write(t.list("path2"), &without).unwrap();
            if step >= 2 {
                fs::write(t.list("path1"), &without).unwrap();
            }
            if step >= 3 {
                fs::write(t.md5(), rules_md5(NEW)).unwrap();
            }
            assert!(!t.prepare(NEW, &leaving()), "step {step}");
            t.check_left();
        }
    }

    #[test]
    fn a_folder_joins_bisync_with_its_lines() {
        let t = Test::new("join");
        assert!(!t.prepare(NEW, &leaving()));
        let joining = Moves {
            joining: ["+ /P/**".to_string()].into(),
            lines: vec![(line("P/b").trim().into(), line("P/b").trim().into())],
            ..Default::default()
        };
        assert!(!t.prepare(OLD, &joining));
        for side in ["path1", "path2"] {
            assert!(t.has(side, "Docs/a") && t.has(side, "P/b"), "{side}");
        }
        assert_eq!(fs::read_to_string(t.md5()).unwrap(), rules_md5(OLD));
    }

    /// Only bisync itself may accept other new rules, at a resync.
    #[test]
    fn other_changes_need_a_resync() {
        let blocked = NEW.replace("+ /*", "- /tool.exe\n+ /*");
        let more = NEW.replace("- **", "+ /Music/**\n- **");
        for (name, rules) in [("blocked", blocked), ("more", more)] {
            let t = Test::new(name);
            assert!(t.prepare(&rules, &leaving()), "{name}");
            assert_eq!(fs::read_to_string(t.md5()).unwrap(), rules_md5(OLD));
            assert!(!t.has("path1", "P/b"), "the lines go anyway");
        }
        // The filter file is not the one of the last resync.
        let t = Test::new("unknown");
        fs::write(&t.filters, "+ /P/**\n").unwrap();
        assert!(t.prepare(NEW, &leaving()));
    }

    #[test]
    fn a_lock_file_changes_nothing() {
        let t = Test::new("lock");
        fs::write(t.dir.join("s.lck"), "").unwrap();
        assert!(!t.prepare(NEW, &leaving()));
        assert!(t.has("path1", "P/b") && t.has("path2", "P/b"));
        assert_eq!(fs::read_to_string(&t.filters).unwrap(), OLD);
    }
}
