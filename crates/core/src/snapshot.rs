//! Lists of the synced local files, to show which files a sync changed.
//!
//! rclone records copies with their direction, but not on which side a
//! delete happened. So DriveCraft compares lists of the local files:
//!
//! - your changes: the list after the last sync against the list before
//!   this sync (uploaded, or deleted from OneDrive);
//! - changes from OneDrive: the lists before and after this sync
//!   (downloaded, or deleted on this computer).

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::conflicts::{Conflict, ConflictCopy, Side};

/// Size, modification seconds, and nanoseconds of one file.
type Stamp = (u64, i64, u32);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub remote: String,
    pub local_dir: PathBuf,
    /// Paths relative to `local_dir`, with "/" as the separator.
    pub files: HashMap<String, Stamp>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    /// From the cloud to this computer: new or changed.
    Downloaded,
    /// From this computer to the cloud: new or changed.
    Uploaded,
    /// Deleted on this computer, because it was deleted online.
    DeletedHere,
    /// Deleted online, because it was deleted on this computer.
    DeletedOnline,
    /// A file changed on both sides. Bisync keeps the newer version under
    /// the old name, and this copy with the other version (on both sides).
    Conflict,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChange {
    pub kind: ChangeKind,
    pub path: String,
}

/// System files that DriveCraft never syncs. The filter rules exclude them too.
pub const JUNK: &[&str] = &[
    ".DS_Store",
    "._*",
    "Thumbs.db",
    "desktop.ini",
    "~$*",
    ".~lock.*",
];

pub fn is_junk(name: &str) -> bool {
    JUNK.iter().any(|pattern| match pattern.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix),
        None => name == *pattern,
    })
}

/// More names of system files that never sync with this provider, in lower
/// case. Dropbox refuses them in each letter case, and rclone then stops the
/// whole sync (issue #62, `ignoredFiles` in the Dropbox backend of rclone).
/// Other providers accept them. `.dropbox` is a file of the Dropbox app, and
/// `Icon\r` is the icon of a folder on macOS, in the form of rclone.
pub fn refused_names(provider: &str) -> &'static [&'static str] {
    if provider == "dropbox" {
        &[
            ".dropbox",
            ".dropbox.attr",
            ".ds_store",
            "desktop.ini",
            "icon\u{240d}",
            "thumbs.db",
        ]
    } else {
        &[]
    }
}

/// True for the path of a file whose name is one of `refused_names`.
pub fn is_refused(provider: &str, path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    refused_names(provider).contains(&name.as_str())
}

impl Snapshot {
    /// The files in the folder `from` are in the folder `to` now.
    pub fn rename_folder(&mut self, from: &str, to: &str) {
        let files = std::mem::take(&mut self.files).into_iter();
        let renamed = |path: String| match path.strip_prefix(from) {
            Some(rest) if rest.starts_with('/') => format!("{to}{rest}"),
            _ => path,
        };
        self.files = files.map(|(path, stamp)| (renamed(path), stamp)).collect();
    }

    /// Lists the files under `local_dir` for which `include` is true.
    /// Symbolic links and system files are not listed (rclone skips them too).
    pub fn take(remote: &str, local_dir: &Path, include: impl Fn(&str) -> bool) -> Snapshot {
        let mut files = HashMap::new();
        walk(local_dir, "", &include, &mut files);
        Snapshot {
            remote: remote.to_string(),
            local_dir: local_dir.to_path_buf(),
            files,
        }
    }

    pub fn load(path: &Path) -> Option<Snapshot> {
        let mut list: Snapshot = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
        // Older versions wrote the names of the disk.
        let files = std::mem::take(&mut list.files).into_iter();
        list.files = files
            .map(|(path, stamp)| (crate::ondemand::rclone_path(&path), stamp))
            .collect();
        Some(list)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        craft_atomic::atomic_write(path, &serde_json::to_vec(self)?)?;
        Ok(())
    }

    /// True when this list belongs to the same account and folder.
    pub fn matches(&self, remote: &str, local_dir: &Path) -> bool {
        self.remote == remote && self.local_dir == local_dir
    }
}

fn walk(
    dir: &Path,
    prefix: &str,
    include: &impl Fn(&str) -> bool,
    out: &mut HashMap<String, Stamp>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = crate::ondemand::synced_name(&entry.file_name()).0;
        if is_junk(&name) {
            continue;
        }
        let rel = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let Ok(meta) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if meta.is_dir() {
            walk(&entry.path(), &rel, include, out);
        } else if meta.is_file() && include(&rel) {
            let (secs, nanos) = match meta.modified().map(|t| t.duration_since(UNIX_EPOCH)) {
                Ok(Ok(d)) => (d.as_secs() as i64, d.subsec_nanos()),
                Ok(Err(e)) => (
                    -(e.duration().as_secs() as i64),
                    e.duration().subsec_nanos(),
                ),
                Err(_) => (0, 0),
            };
            out.insert(rel, (meta.len(), secs, nanos));
        }
    }
}

/// The files that are new or changed in `new`, and the files that are not
/// in `new` any more. The result is sorted by path.
pub fn diff(
    old: &Snapshot,
    new: &Snapshot,
    changed: ChangeKind,
    removed: ChangeKind,
) -> Vec<FileChange> {
    let mut out: Vec<FileChange> = new
        .files
        .iter()
        .filter(|(path, stamp)| old.files.get(*path) != Some(stamp))
        .map(|(path, _)| FileChange {
            kind: changed,
            path: path.clone(),
        })
        .chain(
            old.files
                .keys()
                .filter(|path| !new.files.contains_key(*path))
                .map(|path| FileChange {
                    kind: removed,
                    path: path.clone(),
                }),
        )
        .collect();
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// Only the files that are in `new` and not in `old`, sorted by path.
pub fn added(old: &Snapshot, new: &Snapshot, kind: ChangeKind) -> Vec<FileChange> {
    let mut out: Vec<FileChange> = new
        .files
        .keys()
        .filter(|path| !old.files.contains_key(*path))
        .map(|path| FileChange {
            kind,
            path: path.clone(),
        })
        .collect();
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// The original path of a conflict copy that bisync made, for example
/// "Docs/report.docx" for "Docs/report.conflict1.docx" (with
/// `--suffix-keep-extension`) or "Docs/report.docx.conflict1" (without).
pub fn conflict_original(path: &str) -> Option<String> {
    let (dir, name) = match path.rsplit_once('/') {
        Some((dir, name)) => (Some(dir), name),
        None => (None, path),
    };
    let at = name.rfind(".conflict")?;
    let rest = &name[at + ".conflict".len()..];
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    let after = &rest[digits..];
    if digits == 0 || !(after.is_empty() || after.starts_with('.')) || at == 0 {
        return None;
    }
    let original = format!("{}{after}", &name[..at]);
    Some(match dir {
        Some(dir) => format!("{dir}/{original}"),
        None => original,
    })
}

/// Marks the conflict copies in `changes` as `ChangeKind::Conflict`, and
/// records them in `found`, by the NFC form of their original path. A
/// delete of such an original is not a real delete: when neither side was
/// newer, bisync renamed both versions. Those deletes go away.
///
/// With `live`, the changes are copies that rclone reported
/// (`core/transferred`), so their direction gives the side of each version:
/// bisync uploads the copy that it renamed on this computer and downloads
/// the copy that it renamed online. The file lists cannot tell it: a local
/// rename looks like a download there.
pub fn mark_conflicts(
    changes: &mut Vec<FileChange>,
    found: &mut BTreeMap<String, Conflict>,
    live: bool,
) {
    for c in changes.iter_mut() {
        if let Some(original) = conflict_original(&c.path) {
            let from = match c.kind {
                ChangeKind::Uploaded if live => Some(Side::Here),
                ChangeKind::Downloaded if live => Some(Side::Online),
                _ => None,
            };
            c.kind = ChangeKind::Conflict;
            let conflict = found
                .entry(crate::settings::nfc(&original))
                .or_insert_with(|| Conflict {
                    path: original,
                    copies: Vec::new(),
                });
            conflict.merge(&Conflict {
                path: conflict.path.clone(),
                copies: vec![ConflictCopy {
                    path: c.path.clone(),
                    from,
                }],
            });
        }
    }
    changes.retain(|c| {
        !(matches!(c.kind, ChangeKind::DeletedHere | ChangeKind::DeletedOnline)
            && found.contains_key(&crate::settings::nfc(&c.path)))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflict_copies_name_their_original() {
        assert_eq!(
            conflict_original("Docs/report.conflict1.docx").as_deref(),
            Some("Docs/report.docx")
        );
        assert_eq!(
            conflict_original("report.docx.conflict2").as_deref(),
            Some("report.docx")
        );
        assert_eq!(
            conflict_original("notes.conflict12").as_deref(),
            Some("notes")
        );
        assert_eq!(
            conflict_original("a/archive.tar.conflict1.gz").as_deref(),
            Some("a/archive.tar.gz")
        );
        assert_eq!(conflict_original("report.docx"), None);
        assert_eq!(conflict_original("my.conflicts.txt"), None);
        assert_eq!(conflict_original("x.conflict.txt"), None);
        assert_eq!(conflict_original(".conflict1"), None);
    }

    #[test]
    fn conflicts_replace_the_false_delete() {
        let c = |kind, path: &str| FileChange {
            kind,
            path: path.into(),
        };
        let mut found = BTreeMap::new();
        // Live: the winner downloads, the copy of the other version uploads.
        let mut live = vec![
            c(ChangeKind::Downloaded, "Docs/report.docx"),
            c(ChangeKind::Uploaded, "Docs/report.conflict1.docx"),
        ];
        mark_conflicts(&mut live, &mut found, true);
        assert_eq!(
            live,
            vec![
                c(ChangeKind::Downloaded, "Docs/report.docx"),
                c(ChangeKind::Conflict, "Docs/report.conflict1.docx"),
            ]
        );
        // Later, from the file lists: no winner, so the original is gone.
        let mut listed = vec![
            c(ChangeKind::DeletedHere, "Docs/report.docx"),
            c(ChangeKind::DeletedHere, "Docs/other.txt"),
            c(ChangeKind::Downloaded, "Docs/report.conflict2.docx"),
        ];
        mark_conflicts(&mut listed, &mut found, false);
        assert_eq!(
            listed,
            vec![
                c(ChangeKind::DeletedHere, "Docs/other.txt"),
                c(ChangeKind::Conflict, "Docs/report.conflict2.docx"),
            ]
        );
        // One conflict with both copies. Only the live copy has a side.
        let copy = |path: &str, from| ConflictCopy {
            path: path.into(),
            from,
        };
        assert_eq!(
            found.into_values().collect::<Vec<_>>(),
            vec![Conflict {
                path: "Docs/report.docx".into(),
                copies: vec![
                    copy("Docs/report.conflict1.docx", Some(Side::Here)),
                    copy("Docs/report.conflict2.docx", None),
                ],
            }]
        );
    }

    fn snap(files: &[(&str, u64)]) -> Snapshot {
        Snapshot {
            files: files
                .iter()
                .map(|(p, s)| (p.to_string(), (*s, 0, 0)))
                .collect(),
            ..Snapshot::default()
        }
    }

    #[test]
    fn diff_finds_new_changed_and_removed_files() {
        let old = snap(&[("a.txt", 1), ("b.txt", 2), ("c.txt", 3)]);
        let new = snap(&[("a.txt", 1), ("b.txt", 20), ("d.txt", 4)]);
        let changes = diff(&old, &new, ChangeKind::Downloaded, ChangeKind::DeletedHere);
        assert_eq!(
            changes,
            vec![
                FileChange {
                    kind: ChangeKind::Downloaded,
                    path: "b.txt".into()
                },
                FileChange {
                    kind: ChangeKind::DeletedHere,
                    path: "c.txt".into()
                },
                FileChange {
                    kind: ChangeKind::Downloaded,
                    path: "d.txt".into()
                },
            ]
        );
    }

    #[test]
    fn added_ignores_changed_and_removed_files() {
        let old = snap(&[("a.txt", 1), ("b.txt", 2)]);
        let new = snap(&[("a.txt", 10), ("New/c.txt", 3)]);
        assert_eq!(
            added(&old, &new, ChangeKind::Uploaded),
            vec![FileChange {
                kind: ChangeKind::Uploaded,
                path: "New/c.txt".into()
            }]
        );
    }

    #[test]
    fn junk_names_are_recognized() {
        for name in [
            ".DS_Store",
            "._photo.jpg",
            "Thumbs.db",
            "desktop.ini",
            "~$report.docx",
            ".~lock.a.odt#",
        ] {
            assert!(is_junk(name), "{name}");
        }
        for name in ["photo.jpg", "DS_Store", "report.docx"] {
            assert!(!is_junk(name), "{name}");
        }
    }

    #[test]
    fn only_dropbox_refuses_its_names() {
        for path in [".dropbox", "Docs/Desktop.ini", "Docs/Icon\u{240d}"] {
            assert!(is_refused("dropbox", path), "{path}");
            assert!(!is_refused("onedrive", path), "{path}");
        }
        for path in ["my.dropbox", ".dropbox/a.txt", "Icon", "Docs/.dropbox2"] {
            assert!(!is_refused("dropbox", path), "{path}");
        }
    }

    #[test]
    fn take_lists_included_files_and_skips_junk() {
        let dir = std::env::temp_dir().join("drivecraft-snapshot-test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("Docs/Sub")).unwrap();
        fs::create_dir_all(dir.join("Other")).unwrap();
        fs::write(dir.join("root.txt"), "1").unwrap();
        fs::write(dir.join("Docs/Sub/a.txt"), "22").unwrap();
        fs::write(dir.join("Docs/.DS_Store"), "x").unwrap();
        fs::write(dir.join("Other/b.txt"), "3").unwrap();
        let s = Snapshot::take("r", &dir, |p| !p.contains('/') || p.starts_with("Docs/"));
        let mut paths: Vec<_> = s.files.keys().cloned().collect();
        paths.sort();
        assert_eq!(paths, vec!["Docs/Sub/a.txt", "root.txt"]);
        assert_eq!(s.files["Docs/Sub/a.txt"].0, 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_replaces_the_list_and_leaves_no_temporary_file() {
        let dir = std::env::temp_dir().join("drivecraft-snapshot-save-test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("local")).unwrap();
        fs::write(dir.join("local/a.txt"), "1").unwrap();
        let path = dir.join("snapshot-r.json");
        let first = Snapshot::take("r", &dir.join("local"), |_| true);
        first.save(&path).unwrap();
        fs::write(dir.join("local/b.txt"), "22").unwrap();
        let second = Snapshot::take("r", &dir.join("local"), |_| true);
        second.save(&path).unwrap();
        let loaded = Snapshot::load(&path).unwrap();
        assert_eq!(loaded.files, second.files);
        let names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 2, "{names:?}");
        let _ = fs::remove_dir_all(&dir);
    }
}
