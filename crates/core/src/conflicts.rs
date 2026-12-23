//! Files that changed on this computer and online between two syncs.
//!
//! bisync keeps both versions (`conflictResolve: newer`): the newer version
//! keeps the name, and the other one gets a conflict name on both sides,
//! for example "report.conflict1.docx". Without modification times
//! (`Provider::computer_wins`), both versions get a conflict name, and the
//! original name is free. DriveCraft records each conflict
//! (`Account::conflicts`), and the user chooses the version to keep
//! (`Command::ResolveConflict`): the other versions go to the Trash, and the
//! kept version gets the original name. The next sync sends the change
//! online.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::time::SystemTime;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::i18n::t;
use crate::settings::{is_safe_relative, link_on_path, nfc, nfd};

/// A file that changed on both sides, with the copies that bisync made.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Conflict {
    /// The original path, relative to the local folder, with "/" as the
    /// separator.
    pub path: String,
    /// The conflict copies, in the order that DriveCraft found them.
    pub copies: Vec<ConflictCopy>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ConflictCopy {
    pub path: String,
    /// The side that this version came from, when DriveCraft knows it:
    /// bisync uploads a copy that it renamed on this computer, and it
    /// downloads a copy that it renamed online.
    pub from: Option<Side>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Here,
    Online,
}

impl Side {
    fn other(self) -> Side {
        match self {
            Side::Here => Side::Online,
            Side::Online => Side::Here,
        }
    }
}

/// One version of a conflict that is on this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    /// The path, as `Conflict::path` or `ConflictCopy::path` gives it.
    pub path: String,
    pub from: Option<Side>,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

impl Conflict {
    /// The versions that are regular files on this computer: the original
    /// first (when it exists), then the copies.
    pub fn versions(&self, local_dir: &Path) -> Vec<Version> {
        let mut out = Vec::new();
        if let Some((_, meta)) = local_file(local_dir, &self.path) {
            out.push(Version {
                path: self.path.clone(),
                from: self.original_side(),
                size: meta.len(),
                modified: meta.modified().ok(),
            });
        }
        for copy in &self.copies {
            if let Some((_, meta)) = local_file(local_dir, &copy.path) {
                out.push(Version {
                    path: copy.path.clone(),
                    from: copy.from,
                    size: meta.len(),
                    modified: meta.modified().ok(),
                });
            }
        }
        out
    }

    /// The side of the version with the original name: bisync took it from
    /// the side that the only copy did not come from. With more copies (a
    /// second conflict on the same file), DriveCraft does not know it.
    fn original_side(&self) -> Option<Side> {
        match self.copies.as_slice() {
            [only] => only.from.map(Side::other),
            _ => None,
        }
    }

    /// Adds the copies of `other`, a conflict of the same file. A copy that
    /// is known already keeps its side, or gets the side of `other`.
    /// Returns true when something changed.
    pub fn merge(&mut self, other: &Conflict) -> bool {
        let mut changed = false;
        for copy in &other.copies {
            match self
                .copies
                .iter_mut()
                .find(|c| nfc(&c.path) == nfc(&copy.path))
            {
                Some(c) => {
                    if c.from.is_none() && copy.from.is_some() {
                        c.from = copy.from;
                        changed = true;
                    }
                }
                None => {
                    self.copies.push(copy.clone());
                    changed = true;
                }
            }
        }
        changed
    }
}

/// The form of `path` (NFC or NFD) that is a regular file in `local_dir`,
/// and its metadata. None for a missing file, a link on the path, a folder,
/// a placeholder, or an unsafe path.
fn local_file(local_dir: &Path, path: &str) -> Option<(String, fs::Metadata)> {
    if !is_safe_relative(path) || path.ends_with(crate::ondemand::SUFFIX) {
        return None;
    }
    crate::ondemand::disk_forms(path)
        .into_iter()
        .find_map(|form| {
            if link_on_path(local_dir, &form) {
                return None;
            }
            let meta = fs::symlink_metadata(local_dir.join(&form)).ok()?;
            meta.is_file().then_some((form, meta))
        })
}

/// True when nothing is at `path` in `local_dir`, in the NFC and the NFD
/// form. An entry that DriveCraft cannot read counts as something.
fn is_free(local_dir: &Path, path: &str) -> bool {
    let mut forms = vec![nfc(path), nfd(path)];
    forms.dedup();
    forms.iter().all(|form| {
        matches!(
            fs::symlink_metadata(local_dir.join(form)),
            Err(e) if e.kind() == ErrorKind::NotFound
        )
    })
}

/// Keeps the version at `keep` (a path of `Conflict::versions`) under the
/// original name of `conflict`. Each other version goes to the Trash with
/// `trash`; then the kept version gets the original name. Nothing is
/// deleted: the user can get the other versions back from the Trash. The
/// next sync deletes them online and sends the kept version.
pub fn resolve(
    local_dir: &Path,
    conflict: &Conflict,
    keep: &str,
    trash: impl Fn(&Path) -> Result<()>,
) -> Result<()> {
    let versions = conflict.versions(local_dir);
    if !versions.iter().any(|v| nfc(&v.path) == nfc(keep)) {
        bail!(t("This version is not on this computer any more."));
    }
    if !is_safe_relative(&conflict.path) {
        bail!(t("This version is not on this computer any more."));
    }
    let Some((kept, _)) = local_file(local_dir, keep) else {
        bail!(t("This version is not on this computer any more."));
    };
    for v in versions.iter().filter(|v| nfc(&v.path) != nfc(keep)) {
        // The file can have changed since `versions` read it. Read it again.
        if let Some((form, _)) = local_file(local_dir, &v.path) {
            trash(&local_dir.join(form))?;
        }
    }
    if nfc(keep) == nfc(&conflict.path) {
        return Ok(());
    }
    // Never overwrite: a file can have come back at the original name.
    if !is_free(local_dir, &conflict.path) {
        bail!(t(
            "A file with the original name is on this computer. Move it, then try again."
        ));
    }
    // The copy is in the same folder as the original. Keep the form of the
    // folder names that is on the disk.
    let name = conflict.path.rsplit('/').next().unwrap_or(&conflict.path);
    let target = match kept.rsplit_once('/') {
        Some((dir, _)) => format!("{dir}/{name}"),
        None => name.to_string(),
    };
    fs::rename(local_dir.join(&kept), local_dir.join(&target))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// An empty folder for one test.
    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "drivecraft-conflicts-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn copy(path: &str, from: Option<Side>) -> ConflictCopy {
        ConflictCopy {
            path: path.into(),
            from,
        }
    }

    fn write(dir: &Path, path: &str, text: &str) {
        let file = dir.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    /// A Trash that only moves the file to `bin`, to check what went there.
    fn bin(dir: &Path) -> impl Fn(&Path) -> Result<()> {
        let bin = dir.join("bin");
        fs::create_dir_all(&bin).unwrap();
        move |path: &Path| {
            fs::rename(path, bin.join(path.file_name().unwrap()))?;
            Ok(())
        }
    }

    #[test]
    fn the_original_comes_from_the_other_side_of_its_only_copy() {
        let dir = temp("side");
        let local = dir.join("local");
        write(&local, "Docs/report.docx", "online");
        write(&local, "Docs/report.conflict1.docx", "here");
        let c = Conflict {
            path: "Docs/report.docx".into(),
            copies: vec![copy("Docs/report.conflict1.docx", Some(Side::Here))],
        };
        let v = c.versions(&local);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].path, "Docs/report.docx");
        assert_eq!(v[0].from, Some(Side::Online));
        assert_eq!(v[0].size, 6);
        assert_eq!(v[1].from, Some(Side::Here));
    }

    #[test]
    fn missing_files_and_placeholders_are_not_versions() {
        let dir = temp("missing");
        write(&dir, "a.conflict1.txt", "x");
        write(&dir, "a.conflict2.txt.drivecraft", "");
        let c = Conflict {
            path: "a.txt".into(),
            copies: vec![
                copy("a.conflict1.txt", None),
                copy("a.conflict2.txt.drivecraft", None),
                copy("a.conflict3.txt", None),
            ],
        };
        let v = c.versions(&dir);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].path, "a.conflict1.txt");
    }

    #[test]
    fn keeping_the_original_trashes_the_copy() {
        let dir = temp("keep-original");
        let local = dir.join("local");
        write(&local, "Docs/report.docx", "new");
        write(&local, "Docs/report.conflict1.docx", "old");
        let c = Conflict {
            path: "Docs/report.docx".into(),
            copies: vec![copy("Docs/report.conflict1.docx", Some(Side::Here))],
        };
        resolve(&local, &c, "Docs/report.docx", bin(&dir)).unwrap();
        assert_eq!(
            fs::read_to_string(local.join("Docs/report.docx")).unwrap(),
            "new"
        );
        assert!(!local.join("Docs/report.conflict1.docx").exists());
        assert_eq!(
            fs::read_to_string(dir.join("bin/report.conflict1.docx")).unwrap(),
            "old"
        );
    }

    #[test]
    fn keeping_a_copy_gives_it_the_original_name() {
        let dir = temp("keep-copy");
        let local = dir.join("local");
        write(&local, "Docs/report.docx", "new");
        write(&local, "Docs/report.conflict1.docx", "old");
        let c = Conflict {
            path: "Docs/report.docx".into(),
            copies: vec![copy("Docs/report.conflict1.docx", Some(Side::Here))],
        };
        resolve(&local, &c, "Docs/report.conflict1.docx", bin(&dir)).unwrap();
        assert_eq!(
            fs::read_to_string(local.join("Docs/report.docx")).unwrap(),
            "old"
        );
        assert!(!local.join("Docs/report.conflict1.docx").exists());
        assert_eq!(
            fs::read_to_string(dir.join("bin/report.docx")).unwrap(),
            "new"
        );
    }

    /// `computer_wins`: bisync renamed both versions, so the original name
    /// is free.
    #[test]
    fn without_an_original_the_kept_copy_gets_the_free_name() {
        let dir = temp("free-name");
        let local = dir.join("local");
        write(&local, "x.conflict1.txt", "here");
        write(&local, "x.conflict2.txt", "online");
        let c = Conflict {
            path: "x.txt".into(),
            copies: vec![
                copy("x.conflict1.txt", Some(Side::Here)),
                copy("x.conflict2.txt", Some(Side::Online)),
            ],
        };
        assert_eq!(c.versions(&local)[0].from, Some(Side::Here));
        resolve(&local, &c, "x.conflict2.txt", bin(&dir)).unwrap();
        assert_eq!(fs::read_to_string(local.join("x.txt")).unwrap(), "online");
        assert!(!local.join("x.conflict1.txt").exists());
        assert!(!local.join("x.conflict2.txt").exists());
    }

    #[test]
    fn a_new_file_at_the_original_name_stays() {
        let dir = temp("new-file");
        let local = dir.join("local");
        write(&local, "x.conflict1.txt", "here");
        write(&local, "x.conflict2.txt", "online");
        let c = Conflict {
            path: "x.txt".into(),
            copies: vec![copy("x.conflict1.txt", None), copy("x.conflict2.txt", None)],
        };
        // The user made a folder with the original name after the sync.
        fs::create_dir_all(local.join("x.txt")).unwrap();
        assert!(resolve(&local, &c, "x.conflict1.txt", bin(&dir)).is_err());
        assert!(local.join("x.txt").is_dir());
        assert_eq!(
            fs::read_to_string(local.join("x.conflict1.txt")).unwrap(),
            "here"
        );
    }

    #[test]
    fn a_version_that_is_gone_changes_nothing() {
        let dir = temp("gone");
        let local = dir.join("local");
        write(&local, "x.txt", "new");
        let c = Conflict {
            path: "x.txt".into(),
            copies: vec![copy("x.conflict1.txt", None)],
        };
        assert!(resolve(&local, &c, "x.conflict1.txt", bin(&dir)).is_err());
        assert_eq!(fs::read_to_string(local.join("x.txt")).unwrap(), "new");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_on_the_path_is_not_a_version() {
        let dir = temp("link");
        let local = dir.join("local");
        let outside = dir.join("outside");
        write(&outside, "x.txt", "secret");
        write(&outside, "x.conflict1.txt", "secret");
        fs::create_dir_all(&local).unwrap();
        std::os::unix::fs::symlink(&outside, local.join("Docs")).unwrap();
        let c = Conflict {
            path: "Docs/x.txt".into(),
            copies: vec![copy("Docs/x.conflict1.txt", None)],
        };
        assert!(c.versions(&local).is_empty());
        assert!(resolve(&local, &c, "Docs/x.txt", bin(&dir)).is_err());
        assert!(outside.join("x.conflict1.txt").exists());
    }

    #[test]
    fn merge_adds_new_copies_and_known_sides() {
        let mut a = Conflict {
            path: "x.txt".into(),
            copies: vec![copy("x.conflict1.txt", None)],
        };
        let b = Conflict {
            path: "x.txt".into(),
            copies: vec![
                copy("x.conflict1.txt", Some(Side::Here)),
                copy("x.conflict2.txt", None),
            ],
        };
        assert!(a.merge(&b));
        assert_eq!(a.copies[0].from, Some(Side::Here));
        assert_eq!(a.copies.len(), 2);
        assert!(!a.merge(&b));
    }
}
