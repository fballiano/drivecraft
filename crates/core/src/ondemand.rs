//! Files on demand: the folders that are "Online only".
//!
//! In such a folder, each online file that is not on this computer is an
//! empty placeholder file with the suffix `.drivecraft` (`report.pdf` is
//! `report.pdf.drivecraft`). A subfolder that the user did not open is one
//! placeholder too (`2019.drivecraft`), and DriveCraft does not list it
//! online until the user opens it ("lazy folders").
//!
//! The folder itself is in the sync, as a folder that is on. Each file that
//! is not on this computer has an exclude rule, and each folder that the user
//! did not open has one rule for all of its content. So bisync never sees
//! them, and a new file that the user saves in the folder syncs as in any
//! other folder. A rule that is lost makes bisync download the file; it never
//! deletes one.
//!
//! The rules go to bisync in `_filter` (`exclude_rules`), not in the filter
//! file: bisync stores the MD5 of the filter file and asks for a resync when
//! it changes, but not for `_filter`. Through the rc API, the `_filter` rules
//! come before the rules of the filter file (tested with rclone v1.76.0), so
//! the `+ /folder/**` rule of the selection does not include the files first.
//!
//! The paths of this module are relative to the root of the account, with
//! "/" separators, in the form that the provider listed them. The local
//! names can be in the other Unicode form, so all comparisons use NFC.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{ErrorKind, Result};
use std::path::{Path, PathBuf};

use cap_std::ambient_authority;
use cap_std::fs::{Dir, OpenOptions};
use serde::{Deserialize, Serialize};

use crate::listings::fold;
use crate::reconcile::SizeTime;
use crate::settings::{
    Settings, escape_glob, is_safe_relative, is_strictly_under, link_on_path, nfc, nfd,
    open_dir_nofollow,
};

/// The suffix of a placeholder file. The file type of DriveCraft: a
/// double-click opens it with DriveCraft (`Command::OpenPlaceholder`).
pub const SUFFIX: &str = ".drivecraft";

/// The end of the name of a download that is not complete. It ends with
/// `SUFFIX`, so the rule for placeholders excludes it from the sync too, and
/// the dot at the start hides it: `.report.pdf.partial.drivecraft`.
const PARTIAL: &str = ".partial";

/// The size and the modification time (RFC 3339) of an online file.
pub type Version = (u64, String);

/// The placeholders of one account. DriveCraft writes it with
/// `craft-atomic`, so a crash never leaves an empty file: without it, the
/// rules are lost, and bisync downloads all files.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct OnDemand {
    /// The folders whose content DriveCraft lists online before each sync:
    /// the Online only folders of the selection, and each subfolder that the
    /// user opened.
    pub open_folders: BTreeSet<String>,
    /// The files that are only online: each has a placeholder and a rule.
    pub online_files: BTreeSet<String>,
    /// The folders that the user did not open: each has a placeholder and
    /// one rule for all of its content.
    pub closed_folders: BTreeSet<String>,
    /// The file system ID of each placeholder, and of each open folder that
    /// is not a root (`record_ids`). A rename or a move keeps it, so
    /// DriveCraft can do the same online (`detect`). An entry without an ID
    /// is never taken as deleted.
    pub ids: BTreeMap<String, FileId>,
    /// The ID of the account folder (`is_other_folder`).
    pub root_id: Option<FileId>,
    /// The online version of each file that
    /// downloaded and is not in the lists of bisync yet, and of each deleted
    /// real file that waits for the answer. They show a later change online.
    pub online_versions: BTreeMap<String, Version>,
    /// The lines (path1, path2) of `Account::pending_changes` in the lists of
    /// bisync. They are not in the lists while the files wait: bisync takes a
    /// line of an excluded file as a delete.
    pub held_lines: [Vec<String>; 2],
    /// The changes of the last question about many changes, and the changes
    /// that the user approved, until a sync with them is complete.
    pub asked: BTreeMap<String, FileChanges>,
    pub approved: BTreeMap<String, FileChanges>,
}

/// What happened to a file on one side since the last sync.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum SideChange {
    Same,
    Changed,
    Gone,
}

impl SideChange {
    /// `same` is None for a file that is not there.
    pub fn of(same: Option<bool>) -> SideChange {
        match same {
            Some(true) => SideChange::Same,
            Some(false) => SideChange::Changed,
            None => SideChange::Gone,
        }
    }
}

/// The changes here and online.
pub type FileChanges = (SideChange, SideChange);

/// The ID of a file or folder on its disk: the device and the inode (the
/// volume and the file index on Windows), and the creation time when the
/// system has one. A rename on the same disk keeps it. The creation time
/// makes a reused inode of a deleted file different.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct FileId {
    pub dev: u64,
    pub ino: u64,
    pub created: Option<i128>,
}

/// What `detect` found for a known entry that is not at its place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    /// The user renamed or moved it: `to` is the new path of the file or
    /// folder (without the suffix).
    Moved {
        from: String,
        to: String,
        folder: bool,
    },
    /// The user removed the suffix of a file placeholder (and perhaps moved
    /// it): the file at `to` is empty, and the user wants the file there.
    Unsuffixed { from: String, to: String },
    /// The user deleted it.
    Deleted { path: String, folder: bool },
}

/// What a placeholder stands for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Placeholder {
    File(String),
    Folder(String),
}

/// One entry of an online listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub name: String,
    pub is_dir: bool,
    /// The size and the modification time of a file.
    pub version: Option<(u64, jiff::Timestamp)>,
}

/// What is at a local path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Local {
    Missing,
    /// A placeholder: an empty file whose name ends with `SUFFIX`.
    Placeholder,
    File,
    Folder,
    /// A link, another kind of entry, or an entry that DriveCraft cannot
    /// read. DriveCraft does not change it.
    Other,
}

/// One change that makes the placeholders of a folder match its online
/// listing (`plan_folder`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// A new online file: a placeholder and a rule.
    AddFile(String),
    /// A new online folder: a placeholder and a rule for its content.
    AddFolder(String),
    /// The placeholder of a known file or folder is missing: make it again.
    /// DriveCraft does not delete the online file.
    Restore(String),
    /// A real local folder that DriveCraft did not know, or that has the name
    /// of a closed folder: its content is listed too.
    Open(String),
    /// The user removed a folder that was open: it becomes a placeholder
    /// again. DriveCraft does not delete the online folder.
    Close(String),
    /// The file or folder is not online any more: its rule and its
    /// placeholder go.
    Gone(String),
    /// A real local file at the path of a file that is only online, for
    /// example a file that a program saved there. The rule excludes it, so
    /// it does not sync, and a download would overwrite it: it gets a
    /// conflict name, and syncs.
    RealFile(String),
}

impl Change {
    /// The path that the change is about.
    pub fn path(&self) -> &str {
        match self {
            Change::AddFile(p)
            | Change::AddFolder(p)
            | Change::Restore(p)
            | Change::Open(p)
            | Change::Close(p)
            | Change::Gone(p)
            | Change::RealFile(p) => p,
        }
    }
}

impl OnDemand {
    /// The file of an account in the settings folder.
    pub fn file(account: &str) -> PathBuf {
        Settings::dir().join(format!("ondemand-{account}.json"))
    }

    /// Reads the placeholders of an account. A missing file is no error: the
    /// account has no placeholders yet. A file that DriveCraft cannot read
    /// gives an error, so that the sync stops: without the rules, bisync
    /// would download all files.
    pub fn load(path: &Path) -> anyhow::Result<OnDemand> {
        match fs::read(path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(OnDemand::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        craft_atomic::atomic_write(path, &serde_json::to_vec_pretty(self)?)?;
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.open_folders.is_empty()
            && self.online_files.is_empty()
            && self.closed_folders.is_empty()
    }

    /// Records the file system ID of each placeholder and of each open
    /// folder that is not one of the `roots`. The IDs of other paths go.
    pub fn record_ids(&mut self, local_dir: &Path, roots: &BTreeSet<String>) {
        let roots: HashSet<String> = roots.iter().map(|r| nfc(r)).collect();
        let mut ids = BTreeMap::new();
        for path in self.online_files.iter().chain(&self.closed_folders) {
            if let Some(id) = file_id(local_dir, &format!("{path}{SUFFIX}")) {
                ids.insert(path.clone(), id);
            }
        }
        for path in &self.open_folders {
            if !roots.contains(&nfc(path))
                && let Some(id) = file_id(local_dir, path)
            {
                ids.insert(path.clone(), id);
            }
        }
        self.ids = ids;
        self.root_id = id_of(local_dir);
    }

    /// True when another folder is at the path of the account folder, for
    /// example the folder of a disk that is not mounted: it has another ID,
    /// and none of the known files and placeholders. `last` are the files of
    /// the last sync. The device number can change after a restart.
    pub fn is_other_folder(&self, local_dir: &Path, last: &HashSet<String>) -> bool {
        let (Some(old), Some(new)) = (self.root_id, id_of(local_dir)) else {
            return false;
        };
        if (old.ino, old.created) == (new.ino, new.created) {
            return false;
        }
        let placeholders = self.online_files.iter().chain(&self.closed_folders);
        let mut known = last
            .iter()
            .cloned()
            .chain(placeholders.map(|p| format!("{p}{SUFFIX}")))
            .peekable();
        known.peek().is_some() && known.all(|p| local_kind(local_dir, &p) == Local::Missing)
    }

    /// Keeps the content of the missing `roots` online: their files of the
    /// last sync (`last`) become files that are only online, and no entry
    /// there keeps an ID, so `detect` finds no delete.
    pub fn keep_online(&mut self, roots: &BTreeSet<String>, last: &HashSet<String>) {
        let inside = |p: &str| roots.iter().any(|r| in_root(&nfc(p), &nfc(r)));
        self.ids.retain(|p, _| !inside(p));
        self.online_files
            .extend(last.iter().filter(|p| inside(p)).cloned());
    }

    /// A test for paths that are only online: a file with a placeholder, or
    /// a path in a folder that the user did not open.
    pub fn only_online(&self) -> impl Fn(&str) -> bool + use<> {
        let keys =
            |set: &BTreeSet<String>| -> HashSet<String> { set.iter().map(|p| nfc(p)).collect() };
        let (files, closed) = (keys(&self.online_files), keys(&self.closed_folders));
        move |path| {
            let path = nfc(path);
            files.contains(&path)
                || path
                    .match_indices('/')
                    .any(|(end, _)| closed.contains(&path[..end]))
        }
    }

    /// Renames `from` to `to` in the state: the entry, everything under it,
    /// and their IDs.
    pub fn rename(&mut self, from: &str, to: &str) {
        let key = nfc(from);
        let moved = |p: &String| -> Option<String> {
            let n = nfc(p);
            if n == key {
                Some(to.to_string())
            } else if is_strictly_under(&n, &key) {
                Some(format!("{to}{}", &n[key.len()..]))
            } else {
                None
            }
        };
        for set in [
            &mut self.open_folders,
            &mut self.online_files,
            &mut self.closed_folders,
        ] {
            let old: Vec<String> = set.iter().cloned().collect();
            *set = old
                .iter()
                .map(|p| moved(p).unwrap_or_else(|| p.clone()))
                .collect();
        }
        let ids = std::mem::take(&mut self.ids);
        self.ids = ids
            .into_iter()
            .map(|(p, id)| (moved(&p).unwrap_or(p), id))
            .collect();
        let versions = std::mem::take(&mut self.online_versions);
        self.online_versions = versions
            .into_iter()
            .map(|(p, version)| (moved(&p).unwrap_or(p), version))
            .collect();
    }

    /// The known entries that are not at their place, and what happened to
    /// them: a search by file system ID in the local folder. Only an entry
    /// with an ID counts. An entry in a folder that moved or went is part of
    /// that folder. A root that is missing (an unmounted disk, a deleted
    /// folder) is skipped: its placeholders come back, nothing is deleted.
    pub fn detect(&self, local_dir: &Path, roots: &BTreeSet<String>) -> Vec<Found> {
        let roots: Vec<String> = roots.iter().map(|r| nfc(r)).collect();
        let root_of = |p: &str| {
            let p = nfc(p);
            // A folder root first: the root "" holds only the files in the
            // root of the account.
            roots
                .iter()
                .filter(|r| !r.is_empty())
                .find(|r| in_root(&p, r))
                .or_else(|| roots.iter().find(|r| r.is_empty() && in_root(&p, r)))
                .cloned()
        };
        let mut missing: Vec<(String, bool, FileId)> = Vec::new();
        // The entries with another real file, folder, or placeholder at their
        // path: they can only count as moved.
        let mut replaced: HashSet<String> = HashSet::new();
        let known: HashSet<&FileId> = self.ids.values().collect();
        for (path, id) in &self.ids {
            let Some(root) = root_of(path) else { continue };
            let root_here = if root.is_empty() {
                fs::symlink_metadata(local_dir).is_ok_and(|m| m.is_dir())
            } else {
                local_kind(local_dir, &root) == Local::Folder
            };
            if !root_here {
                continue;
            }
            let open = self.is_open(path);
            let placeholder = self.placeholder(path);
            // Only an entry that is still a placeholder or an open folder
            // counts: an old ID (a file that downloaded) is never a delete.
            if !open && placeholder.is_none() {
                continue;
            }
            // Another real file at the path: the user has the file, not a
            // placeholder (for example a download that ended). The same ID
            // on an empty file is the placeholder without its suffix. A file
            // with content is never a placeholder, also with the same ID:
            // Linux file systems give a new file the inode number of a file
            // that was just deleted.
            // But the placeholder can be at a new path, and the user then
            // put a new file at the old one. A real folder there is not a
            // delete either: the folder opens (`plan_folder`).
            let other = match local_kind(local_dir, path) {
                Local::Folder => true,
                Local::File => {
                    file_id(local_dir, path) != Some(*id)
                        || has_content(&disk_path(local_dir, path))
                }
                _ => false,
            };
            if !open && other {
                replaced.insert(path.clone());
            }
            let folder = open || matches!(placeholder, Some(Placeholder::Folder(_)));
            let here = if open {
                file_id(local_dir, path)
            } else {
                file_id(local_dir, &format!("{path}{SUFFIX}"))
            };
            // The placeholder of another entry has this name now.
            let taken = !open && here.is_some_and(|here| here != *id && known.contains(&here));
            if taken {
                replaced.insert(path.clone());
            }
            if here.is_none() || taken {
                missing.push((path.clone(), folder, *id));
            }
        }
        if missing.is_empty() {
            return Vec::new();
        }
        missing.sort_by(|a, b| a.0.cmp(&b.0));
        let index = index_ids(local_dir);
        let mut out: Vec<Found> = Vec::new();
        let mut done: Vec<String> = Vec::new();
        for (path, folder, id) in missing {
            let key = nfc(&path);
            if done.iter().any(|d| is_strictly_under(&key, d)) {
                continue; // It moved or went with its folder.
            }
            let open = self.is_open(&path);
            let found = index.get(&id).filter(|(_, is_dir)| *is_dir == open);
            if replaced.contains(&path) {
                // A known placeholder at the new path has its own entry: a
                // file system can use an inode number again. But with another
                // ID in that entry, its placeholder moved or went too.
                let free = |to: &str| {
                    let mut ids = self.ids.iter().filter(|(p, _)| nfc(p) == nfc(to));
                    self.placeholder(to).is_none() || ids.next().is_some_and(|(_, i)| *i != id)
                };
                if let Some(to) = found.and_then(|(rel, _)| rel.strip_suffix(SUFFIX))
                    && !to.is_empty()
                    && nfc(to) != key
                    && free(to)
                {
                    out.push(Found::Moved {
                        from: path.clone(),
                        to: to.to_string(),
                        folder,
                    });
                }
                continue;
            }
            match found {
                Some((rel, _)) if open => out.push(Found::Moved {
                    from: path.clone(),
                    to: rel.clone(),
                    folder: true,
                }),
                Some((rel, _)) => match rel.strip_suffix(SUFFIX) {
                    Some(to) if !to.is_empty() => out.push(Found::Moved {
                        from: path.clone(),
                        to: to.to_string(),
                        folder,
                    }),
                    _ if !folder => out.push(Found::Unsuffixed {
                        from: path.clone(),
                        to: rel.clone(),
                    }),
                    // A folder placeholder without its suffix is a plain
                    // empty file: the folder went.
                    _ => out.push(Found::Deleted {
                        path: path.clone(),
                        folder,
                    }),
                },
                None => out.push(Found::Deleted {
                    path: path.clone(),
                    folder,
                }),
            }
            if folder {
                done.push(key);
            }
        }
        in_order(out)
    }

    /// The exclude rules for `_filter` of bisync: the placeholders, and each
    /// file and folder that is not on this computer. A name with two Unicode
    /// forms gets a rule for each form, as in `Account::filter_rules`.
    pub fn exclude_rules(&self) -> Vec<String> {
        let mut out = vec![format!("*{SUFFIX}")];
        out.extend(self.online_files.iter().flat_map(|p| file_rules(p)));
        out.extend(self.closed_folders.iter().flat_map(|p| folder_rules(p)));
        out
    }

    /// What the placeholder of `path` stands for, if DriveCraft knows it.
    /// Returns the path in the form of the provider.
    pub fn placeholder(&self, path: &str) -> Option<Placeholder> {
        let key = nfc(path);
        let find = |set: &BTreeSet<String>| set.iter().find(|p| nfc(p) == key).cloned();
        find(&self.online_files)
            .map(Placeholder::File)
            .or_else(|| find(&self.closed_folders).map(Placeholder::Folder))
    }

    /// True when `path` is in an open folder, or is one.
    pub fn is_open(&self, path: &str) -> bool {
        let key = nfc(path);
        self.open_folders.iter().any(|p| nfc(p) == key)
    }

    /// Removes `folder` and everything under it from the state.
    pub fn forget(&mut self, folder: &str) {
        let key = nfc(folder);
        let inside = |p: &String| {
            let p = nfc(p);
            p == key || is_strictly_under(&p, &key)
        };
        self.open_folders.retain(|p| !inside(p));
        self.online_files.retain(|p| !inside(p));
        self.closed_folders.retain(|p| !inside(p));
        self.ids.retain(|p, _| !inside(p));
        self.online_versions.retain(|p, _| !inside(p));
    }

    /// Keeps only the state under the `roots` (the Online only folders of the
    /// selection), and adds each root as an open folder.
    ///
    /// The root "" keeps only the files in the root of the account: it is
    /// never an open folder.
    pub fn keep_roots(&mut self, roots: &BTreeSet<String>) {
        let names = roots;
        let roots: Vec<String> = roots.iter().map(|r| nfc(r)).collect();
        let folders: Vec<&String> = roots.iter().filter(|r| !r.is_empty()).collect();
        let root_files = roots.iter().any(|r| r.is_empty());
        let under = |p: &String| {
            let p = nfc(p);
            folders.iter().any(|r| in_root(&p, r))
        };
        let file_under = |p: &String| under(p) || (root_files && !p.contains('/'));
        self.open_folders.retain(under);
        self.online_files.retain(file_under);
        self.closed_folders.retain(under);
        self.ids.retain(|p, _| file_under(p));
        // With the Unicode form of the provider: its listing needs it (#49).
        for root in names.iter().filter(|r| !r.is_empty()) {
            self.open_folders.retain(|p| nfc(p) != nfc(root));
            self.open_folders.insert(root.clone());
        }
    }

    /// Applies one change of `plan_folder` to the state and to the local
    /// folder. A change that fails leaves the state as it was for that path.
    pub fn apply(&mut self, local_dir: &Path, change: &Change) -> Result<()> {
        match change {
            Change::AddFile(path) => {
                make_placeholder(local_dir, path)?;
                self.online_files.insert(path.clone());
            }
            Change::AddFolder(path) => {
                make_placeholder(local_dir, path)?;
                self.closed_folders.insert(path.clone());
            }
            Change::Restore(path) => {
                make_placeholder(local_dir, path)?;
                // A download needs the Unicode form of the provider.
                let key = nfc(path);
                let known = self.online_files.len();
                self.online_files.retain(|p| nfc(p) != key);
                if self.online_files.len() < known {
                    self.online_files.insert(path.clone());
                }
            }
            Change::Open(path) => {
                remove_placeholder(local_dir, path)?;
                let key = nfc(path);
                self.closed_folders.retain(|p| nfc(p) != key);
                self.open_folders.insert(path.clone());
            }
            Change::Close(path) => {
                make_placeholder(local_dir, path)?;
                self.forget(path);
                self.closed_folders.insert(path.clone());
            }
            Change::Gone(path) => {
                remove_placeholder(local_dir, path)?;
                remove_placeholders_under(local_dir, path)?;
                self.forget(path);
            }
            Change::RealFile(path) => {
                let names: HashSet<String> = self.online_files.iter().map(|p| fold(p)).collect();
                conflict_rename(local_dir, path, |p| names.contains(&fold(p)))?;
                make_placeholder(local_dir, path)?;
            }
        }
        Ok(())
    }
}

/// Puts the renames in an order that works online: a name must be free before
/// another entry gets it. When names change places, no order works: the check
/// of the target then stops these renames (`Engine::move_online`).
fn in_order(found: Vec<Found>) -> Vec<Found> {
    let paths = |f: &Found| match f {
        Found::Moved { from, to, .. } | Found::Unsuffixed { from, to } => (nfc(from), nfc(to)),
        Found::Deleted { path, .. } => (nfc(path), String::new()),
    };
    let is_move = |f: &Found| !matches!(f, Found::Deleted { .. });
    let moves = found.iter().filter(|f| is_move(f));
    let mut used: HashSet<String> = moves.map(|f| paths(f).0).collect();
    let mut queue: std::collections::VecDeque<Found> = found.into();
    let mut out = Vec::new();
    // The entries that wait since the last one that did not.
    let mut waited = 0;
    while let Some(next) = queue.pop_front() {
        let (from, to) = paths(&next);
        let mut names = std::iter::successors(Some(to.as_str()), |p| Some(parent(p)))
            .take_while(|p| !p.is_empty());
        if waited < queue.len() && names.any(|name| name != from && used.contains(name)) {
            waited += 1;
            queue.push_back(next);
            continue;
        }
        waited = 0;
        if is_move(&next) {
            used.remove(&from);
        }
        out.push(next);
    }
    out
}

/// The filter rules for the file `path`, one for each Unicode form.
pub fn file_rules(path: &str) -> Vec<String> {
    let mut rules = [nfc(path), nfd(path)]
        .map(|p| format!("/{}", escape_glob(&p)))
        .to_vec();
    rules.dedup();
    rules
}

/// The filter rules for all content of the folder `path`.
pub fn folder_rules(path: &str) -> Vec<String> {
    let rules = file_rules(path);
    rules.into_iter().map(|rule| format!("{rule}/**")).collect()
}

/// True when `path` (NFC) is the folder `root` (NFC) or is in it. The root
/// "" holds the top-level paths: the files in the root of the account.
fn in_root(path: &str, root: &str) -> bool {
    if root.is_empty() {
        !path.is_empty() && !path.contains('/')
    } else {
        path == root || is_strictly_under(path, root)
    }
}

/// The parent folder of `path` ("" for a top-level path).
pub fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

/// The changes that make the placeholders of the open `folder` match its
/// online listing `listed`. `local` tells what is at a local path (any
/// Unicode form). `was_local` is true for a file that was on this computer
/// after the last sync: when it is missing now, the user deleted it, and
/// bisync deletes it online, so it gets no placeholder.
pub fn plan_folder(
    state: &OnDemand,
    folder: &str,
    listed: &[Listed],
    local: impl Fn(&str) -> Local,
    was_local: impl Fn(&str) -> bool,
) -> Vec<Change> {
    let keys = |set: &BTreeSet<String>| -> HashSet<String> { set.iter().map(|p| nfc(p)).collect() };
    let online = keys(&state.online_files);
    let closed = keys(&state.closed_folders);
    let open = keys(&state.open_folders);
    // The root of the account: only its files are on demand. Its folders
    // have their own state, and get no placeholders.
    let files_only = folder.is_empty();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for entry in listed {
        let name = entry.name.as_str();
        if files_only && entry.is_dir {
            continue;
        }
        // A name with a separator, a placeholder online, or a system file is
        // not shown. The filter rules exclude the last two too.
        if name.is_empty()
            || name.contains('/')
            || name.ends_with(SUFFIX)
            || crate::snapshot::is_junk(name)
        {
            continue;
        }
        let path = if files_only {
            name.to_string()
        } else {
            format!("{folder}/{name}")
        };
        if !is_safe_relative(&path) {
            continue;
        }
        let key = nfc(&path);
        seen.insert(key.clone());
        let placeholder = format!("{path}{SUFFIX}");
        if entry.is_dir {
            if closed.contains(&key) {
                match local(&path) {
                    // Its files must sync, so its exclude rule goes.
                    Local::Folder => out.push(Change::Open(path)),
                    Local::Missing if local(&placeholder) == Local::Missing => {
                        out.push(Change::Restore(path))
                    }
                    _ => {}
                }
            } else if open.contains(&key) {
                if local(&path) == Local::Missing {
                    out.push(Change::Close(path));
                }
            } else {
                match local(&path) {
                    Local::Folder => out.push(Change::Open(path)),
                    Local::Missing => out.push(Change::AddFolder(path)),
                    // A file where the folder is: bisync reports it.
                    _ => {}
                }
            }
        } else if online.contains(&key) {
            match local(&path) {
                Local::File => out.push(Change::RealFile(path)),
                Local::Missing if local(&placeholder) == Local::Missing => {
                    out.push(Change::Restore(path))
                }
                _ => {}
            }
        } else if local(&path) == Local::Missing && !was_local(&path) {
            out.push(Change::AddFile(path));
        }
    }
    // The known entries of this folder that are not online any more.
    let folder_key = nfc(folder);
    let folders = state.closed_folders.iter().chain(&state.open_folders);
    let mut gone: Vec<&String> = state
        .online_files
        .iter()
        .chain(folders.filter(|_| !files_only))
        .filter(|p| nfc(parent(p)) == folder_key && !seen.contains(&nfc(p)))
        .collect();
    gone.sort();
    gone.dedup();
    // First: after a new letter case of a name, the old and the new placeholder
    // are one file on macOS and Windows.
    out.splice(0..0, gone.into_iter().map(|p| Change::Gone(p.clone())));
    out
}

/// The characters that rclone writes differently in the names on the disk of
/// this computer: (on the disk, in rclone). rclone gives and takes only the
/// second form, for example "Icon\u{240d}" for "Icon\r" (tested with v1.76.0,
/// `lib/encoder`). DriveCraft uses the form of rclone in each path, and
/// changes it only to open a file.
fn other_character(c: char, windows: bool) -> Option<char> {
    if windows {
        let at = "<>:\"|?*\\".chars().position(|x| x == c)?;
        return "＜＞：＂｜？＊＼".chars().nth(at);
    }
    match c {
        '\u{7f}' => Some('\u{2421}'),
        c if (c as u32) < 0x20 => char::from_u32(0x2400 + c as u32),
        _ => None,
    }
}

/// The name on the disk for a name of rclone. A name of the disk stays.
fn disk_name(name: &str, windows: bool) -> String {
    let (base, suffix) = match name.strip_suffix(SUFFIX) {
        Some(base) => (base, SUFFIX),
        None => (name, ""),
    };
    let mut out: String = base
        .chars()
        .map(|c| match c {
            _ if windows => other_character(c, true).unwrap_or(c),
            '\u{2421}' => '\u{7f}',
            '\u{2400}'..='\u{241f}' => char::from_u32(c as u32 - 0x2400).unwrap_or(c),
            c => c,
        })
        .collect();
    // Windows removes a space or a point at the end of a name.
    if windows && suffix.is_empty() {
        let end = match out.chars().last() {
            Some(' ') => Some('␠'),
            Some('.') => Some('．'),
            _ => None,
        };
        if let Some(end) = end {
            out.pop();
            out.push(end);
        }
    }
    out + suffix
}

/// The name in rclone for a name on the disk. None for a name that has the
/// second form of a character already: rclone writes it with a quote, and
/// DriveCraft does not sync it.
fn rclone_name(name: &str, windows: bool) -> Option<String> {
    let (base, suffix) = match name.strip_suffix(SUFFIX) {
        Some(base) => (base, SUFFIX),
        None => (name, ""),
    };
    if windows {
        let special = "＜＞：＂｜？＊＼";
        let mut out: String = base
            .chars()
            .map(|c| match special.chars().position(|x| x == c) {
                Some(at) => "<>:\"|?*\\".chars().nth(at).unwrap_or(c),
                None => c,
            })
            .collect();
        for (disk, rclone) in [('␠', ' '), ('．', '.')] {
            if suffix.is_empty() && out.ends_with(disk) {
                out.pop();
                out.push(rclone);
            }
        }
        return Some(out + suffix);
    }
    if base
        .chars()
        .any(|c| matches!(c, '\u{2400}'..='\u{241f}' | '\u{2421}' | '\u{ff0f}'))
    {
        return None;
    }
    let out: String = base
        .chars()
        .map(|c| other_character(c, false).unwrap_or(c))
        .collect();
    Some(out + suffix)
}

/// A path of the disk in the form of rclone. A name that cannot change stays.
pub(crate) fn rclone_path(path: &str) -> String {
    let names = path.split('/');
    let names: Vec<String> = names
        .map(|n| rclone_name(n, cfg!(windows)).unwrap_or_else(|| n.to_string()))
        .collect();
    names.join("/")
}

/// The names for a rename online from `from` to `to`, one after the other.
/// When the letter case and the Unicode form change in one step, rclone takes
/// the new name for an equal second file, and deletes the only file (tested
/// with v1.76.0 on macOS). So each step changes one of them.
pub(crate) fn rename_steps(from: &str, to: &str) -> Vec<String> {
    let mut steps = Vec::new();
    if fold(from) == fold(to) {
        steps.extend([nfc(from), nfc(to)]);
    }
    steps.push(to.to_string());
    let mut last = from.to_string();
    steps.retain(|step| std::mem::replace(&mut last, step.clone()) != *step);
    steps
}

/// The forms of `path` that can be on the disk: NFC and NFD.
pub(crate) fn disk_forms(path: &str) -> Vec<String> {
    let disk = |path: String| -> String {
        let names: Vec<String> = path
            .split('/')
            .map(|n| disk_name(n, cfg!(windows)))
            .collect();
        names.join("/")
    };
    let mut forms = vec![disk(nfc(path)), disk(nfd(path))];
    forms.dedup();
    forms
}

/// True when the disk has one file for two names that differ only in the letter
/// case, as macOS and Windows have. It asks the disk about an entry in `folder`,
/// not about the folder: that can be a different disk.
pub fn ignores_letter_case(folder: &Path) -> bool {
    // Only A to Z: "ß" has the capital form "SS", which is another name.
    let same = |name: &str| {
        let other = match name.to_ascii_uppercase() {
            upper if upper != name => upper,
            _ => name.to_ascii_lowercase(),
        };
        let this = id_of(&folder.join(name)).filter(|_| other != name)?;
        Some(id_of(&folder.join(other)) == Some(this))
    };
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    let names: Vec<String> = entries
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    // Two entries whose names differ only in the letter case. They can be hard
    // links with one ID.
    let different: HashSet<String> = names.iter().map(|n| n.to_ascii_uppercase()).collect();
    if different.len() < names.len() {
        return false;
    }
    if let Some(same) = names.iter().find_map(|name| same(name)) {
        return same;
    }
    // No entry with letters. A name that never syncs (`is_partial`).
    let name = format!(".letter-case{PARTIAL}{SUFFIX}");
    let file = folder.join(&name);
    let made = fs::File::create_new(&file).is_ok();
    let same = same(&name);
    if made {
        let _ = fs::remove_file(&file);
    }
    same.unwrap_or(!cfg!(target_os = "linux"))
}

/// The name of the entry on the disk for `path`, with its letter case. None
/// when nothing is there.
pub fn name_here(local_dir: &Path, path: &str) -> Option<String> {
    let name = path.rsplit('/').next()?;
    let entries = fs::read_dir(disk_path(local_dir, parent(path))).ok()?;
    let names = entries.flatten().map(|e| synced_name(&e.file_name()).0);
    let same: Vec<String> = names.filter(|n| fold(n) == fold(name)).collect();
    let exact = same.iter().find(|n| nfc(n) == nfc(name));
    exact.or(same.first()).cloned()
}

/// The path of an existing entry on the disk.
pub fn disk_path(local_dir: &Path, path: &str) -> PathBuf {
    let forms = disk_forms(path);
    let found = forms
        .iter()
        .map(|form| local_dir.join(form))
        .find(|p| fs::symlink_metadata(p).is_ok());
    found.unwrap_or_else(|| local_dir.join(path))
}

/// The name of an entry of the disk in the form of rclone. False with a name
/// that cannot sync: it is not Unicode, or `rclone_name` does not accept it.
pub(crate) fn synced_name(name: &std::ffi::OsStr) -> (String, bool) {
    let known = name.to_str().and_then(|n| rclone_name(n, cfg!(windows)));
    match known {
        Some(name) => (name, true),
        None => (name.to_string_lossy().into_owned(), false),
    }
}

/// The name of the file of a download that is not complete, from the name of
/// its hidden file. Versions until 0.30 let rclone add its own ending too
/// (`.a.txt.partial.drivecraft.a23951e3.partial`).
pub fn partial_of(name: &str) -> Option<&str> {
    let ours = match is_unfinished_upload(name) {
        true => name.strip_suffix(PARTIAL)?.rsplit_once('.')?.0,
        false => name,
    };
    ours.strip_prefix('.')?
        .strip_suffix(SUFFIX)?
        .strip_suffix(PARTIAL)
}

/// True for the name that rclone gives an upload that is not complete, on a
/// provider that can rename files (`a.txt.a474d44a.partial`). A stop leaves
/// such a file, and the next upload of the same file uses it again.
pub fn is_unfinished_upload(name: &str) -> bool {
    name.strip_suffix(PARTIAL)
        .and_then(|name| name.rsplit_once('.'))
        .is_some_and(|(name, id)| {
            !name.is_empty() && id.len() == 8 && id.bytes().all(|b| b.is_ascii_hexdigit())
        })
}

/// Removes the hidden file at `path` of a download that a stop left
/// (`partial_of`).
pub fn remove_old_partial(local_dir: &Path, path: &str) {
    if let Ok((dir, name)) = open_parent(local_dir, path)
        && partial_of(&name).is_some()
    {
        let _ = dir.remove_file(name);
    }
}

/// Moves the file `from` to its path in the account, also from another disk,
/// and makes its folder again. It never goes through a link, and never
/// replaces a file.
pub fn put_back(from: &Path, local_dir: &Path, path: &str) -> Result<()> {
    let form = disk_forms(path).swap_remove(0);
    if link_on_path(local_dir, &form) || !local_dir.is_dir() {
        return Err(ErrorKind::NotFound.into());
    }
    let to = local_dir.join(&form);
    if let Some(folder) = to.parent() {
        fs::create_dir_all(folder)?;
    }
    match move_to_free_name(from, &to) {
        Err(e) if e.kind() == ErrorKind::CrossesDevices => {}
        result => return result,
    }
    // Another disk. The time stays: a new time would be a change.
    let modified = fs::metadata(from)?.modified()?;
    let partial = local_dir.join(partial_path(&form));
    fs::copy(from, &partial)?;
    fs::OpenOptions::new()
        .write(true)
        .open(&partial)?
        .set_modified(modified)?;
    if let Err(e) = move_to_free_name(&partial, &to) {
        let _ = fs::remove_file(&partial);
        return Err(e);
    }
    fs::remove_file(from)
}

/// Renames a file, but never replaces one that another program just made: a
/// hard link fails when the name exists. Some disks (exFAT) have no hard
/// links. There, only a check before the rename is possible.
fn move_to_free_name(from: &Path, to: &Path) -> Result<()> {
    match fs::hard_link(from, to) {
        Ok(()) => fs::remove_file(from),
        Err(e)
            if matches!(
                e.kind(),
                ErrorKind::AlreadyExists | ErrorKind::CrossesDevices
            ) =>
        {
            Err(e)
        }
        Err(_) if fs::symlink_metadata(to).is_ok() => Err(ErrorKind::AlreadyExists.into()),
        Err(_) => fs::rename(from, to),
    }
}

/// Gives an open folder its known name back when only the letter case is new
/// on the disk. For bisync, a new letter case of a folder is a delete.
pub fn keep_letter_case(local_dir: &Path, folder: &str) -> Result<()> {
    let name = folder.rsplit('/').next().unwrap_or(folder);
    let mut other = None;
    let Ok(entries) = fs::read_dir(disk_path(local_dir, parent(folder))) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let (found, _) = synced_name(&entry.file_name());
        if nfc(&found) == nfc(name) {
            return Ok(());
        }
        if fold(&found) == fold(name) && entry.file_type()?.is_dir() {
            other = Some(found);
        }
    }
    match (other, parent(folder)) {
        (Some(other), "") => rename_here(local_dir, &other, folder),
        (Some(other), parent) => rename_here(local_dir, &format!("{parent}/{other}"), folder),
        (None, _) => Ok(()),
    }
}

/// Gives the local entry at `from` the name `to`, in the same folder, when
/// no other entry has it. For a new letter case, `to` can be the same entry.
pub fn rename_here(local_dir: &Path, from: &str, to: &str) -> Result<()> {
    let (dir, old) = open_parent(local_dir, from)?;
    let old = existing_name(&dir, &old).ok_or(ErrorKind::NotFound)?;
    let new = disk_name(
        to.rsplit_once('/').map_or(to, |(_, name)| name),
        cfg!(windows),
    );
    if fold(&old) != fold(&new) && existing_name(&dir, &new).is_some() {
        return Err(ErrorKind::AlreadyExists.into());
    }
    dir.rename(&old, &dir, &new)
}

/// What is at `path` in `local_dir`, in the NFC or the NFD form of its name.
/// A link on the path gives `Local::Other`: DriveCraft does not follow it.
pub fn local_kind(local_dir: &Path, path: &str) -> Local {
    if !is_safe_relative(path) {
        return Local::Other;
    }
    for form in disk_forms(path) {
        if link_on_path(local_dir, &form) {
            return Local::Other;
        }
        match fs::symlink_metadata(local_dir.join(&form)) {
            Ok(meta) if meta.is_dir() => return Local::Folder,
            Ok(meta) if meta.is_file() && meta.len() == 0 && form.ends_with(SUFFIX) => {
                return Local::Placeholder;
            }
            Ok(meta) if meta.is_file() => return Local::File,
            Ok(_) => return Local::Other,
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(_) => return Local::Other,
        }
    }
    Local::Missing
}

/// The files in the root of `local_dir`, without system files and
/// placeholders. Links are not followed.
pub fn local_root_files(local_dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(local_dir) else {
        return Vec::new();
    };
    let mut out: Vec<String> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| synced_name(&e.file_name()).0)
        .filter(|name| !name.ends_with(SUFFIX) && !crate::snapshot::is_junk(name))
        .collect();
    out.sort();
    out
}

/// True when the folder `path` (or the root, for "") holds a real file on
/// this computer: a file that downloaded, or a new file. Placeholders,
/// system files, and links do not count. It stops at the first file.
pub fn has_real_files(local_dir: &Path, path: &str) -> bool {
    if path.is_empty() {
        return !local_root_files(local_dir).is_empty();
    }
    fn walk(dir: &Path) -> bool {
        let Ok(entries) = fs::read_dir(dir) else {
            return false;
        };
        entries.flatten().any(|e| {
            let Ok(kind) = e.file_type() else {
                return false;
            };
            let name = e.file_name();
            let name = name.to_string_lossy();
            if kind.is_dir() {
                walk(&e.path())
            } else {
                kind.is_file() && !name.ends_with(SUFFIX) && !crate::snapshot::is_junk(&name)
            }
        })
    }
    is_safe_relative(path)
        && disk_forms(path)
            .iter()
            .any(|form| !link_on_path(local_dir, form) && walk(&local_dir.join(form)))
}

/// True when the entry at `path` is not an empty file. An entry that
/// DriveCraft cannot read counts as one with content.
fn has_content(path: &Path) -> bool {
    !fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() == 0)
}

/// The file system ID of the entry at `path`, without following a link.
pub fn file_id(local_dir: &Path, path: &str) -> Option<FileId> {
    if !is_safe_relative(path) {
        return None;
    }
    disk_forms(path).into_iter().find_map(|form| {
        if link_on_path(local_dir, &form) {
            return None;
        }
        id_of(&local_dir.join(form))
    })
}

fn created(meta: &fs::Metadata) -> Option<i128> {
    let time = meta.created().ok()?;
    let since = time.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(since.as_nanos() as i128)
}

#[cfg(unix)]
fn id_of(path: &Path) -> Option<FileId> {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() {
        return None;
    }
    Some(FileId {
        dev: meta.dev(),
        ino: meta.ino(),
        created: created(&meta),
    })
}

#[cfg(windows)]
fn id_of(path: &Path) -> Option<FileId> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() {
        return None;
    }
    let handle = winapi_util::Handle::from_path_any(path).ok()?;
    let info = winapi_util::file::information(&handle).ok()?;
    Some(FileId {
        dev: info.volume_serial_number(),
        ino: info.file_index(),
        created: created(&meta),
    })
}

#[cfg(not(any(unix, windows)))]
fn id_of(_path: &Path) -> Option<FileId> {
    None
}

/// The file system IDs of the folders and of the empty files in
/// `local_dir`, with their paths and if they are folders. Links are not
/// followed.
fn index_ids(local_dir: &Path) -> HashMap<FileId, (String, bool)> {
    fn walk(dir: &Path, prefix: &str, out: &mut HashMap<FileId, (String, bool)>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let (name, true) = synced_name(&entry.file_name()) else {
                continue;
            };
            let rel = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            if kind.is_dir() {
                if let Some(id) = id_of(&entry.path()) {
                    out.insert(id, (rel.clone(), true));
                }
                walk(&entry.path(), &rel, out);
            } else if kind.is_file()
                && entry.metadata().is_ok_and(|m| m.len() == 0)
                && let Some(id) = id_of(&entry.path())
            {
                out.insert(id, (rel, false));
            }
        }
    }
    let mut out = HashMap::new();
    walk(local_dir, "", &mut out);
    out
}

/// Removes the empty file at `path` (a placeholder without its suffix),
/// when it is still empty. Another file stays and gives an error.
pub fn remove_empty_file(local_dir: &Path, path: &str) -> Result<()> {
    let (dir, name) = open_parent(local_dir, path)?;
    let existing = existing_name(&dir, &name).ok_or(ErrorKind::NotFound)?;
    let meta = dir.symlink_metadata(&existing)?;
    if !meta.is_file() || meta.len() != 0 {
        return Err(ErrorKind::AlreadyExists.into());
    }
    dir.remove_file(&existing)
}

/// True for a provider whose deletes go to an online trash, so that the
/// user can get a file back: there, DriveCraft deletes a few files online
/// without a question. Others (SFTP, S3, and the providers that DriveCraft
/// does not know well) always ask.
pub fn has_online_trash(backend: &str) -> bool {
    matches!(
        backend,
        "onedrive" | "drive" | "dropbox" | "box" | "pcloud" | "kdrive" | "yandex" | "mega"
    )
}

/// Opens the parent folder of `path` in `local_dir`, from the local folder
/// down, without following a link. A folder on the path can have the NFC or the
/// NFD form of its name. Returns the folder handle and the name.
fn open_parent(local_dir: &Path, path: &str) -> Result<(Dir, String)> {
    if !is_safe_relative(path) {
        return Err(ErrorKind::InvalidInput.into());
    }
    let mut dir = Dir::open_ambient_dir(local_dir, ambient_authority())?;
    let parts: Vec<&str> = path.split('/').collect();
    let (name, parents) = parts.split_last().ok_or(ErrorKind::InvalidInput)?;
    for part in parents {
        let part = existing_name(&dir, part).unwrap_or_else(|| disk_name(part, cfg!(windows)));
        dir = open_dir_nofollow(&dir, part.as_ref())?;
    }
    Ok((dir, disk_name(name, cfg!(windows))))
}

/// The name of an existing local entry in `dir`: `name` in the NFC or the
/// NFD form.
fn existing_name(dir: &Dir, name: &str) -> Option<String> {
    disk_forms(name)
        .into_iter()
        .find(|form| dir.symlink_metadata(form).is_ok())
}

/// Makes the placeholder of `path` (an empty file `path.drivecraft`). An
/// existing placeholder is no error; another entry with that name is.
pub fn make_placeholder(local_dir: &Path, path: &str) -> Result<()> {
    // With the suffix: Windows changes only the end of a name.
    let (dir, placeholder) = open_parent(local_dir, &format!("{path}{SUFFIX}"))?;
    if let Some(existing) = existing_name(&dir, &placeholder) {
        let meta = dir.symlink_metadata(&existing)?;
        return if meta.is_file() && meta.len() == 0 {
            Ok(())
        } else {
            Err(ErrorKind::AlreadyExists.into())
        };
    }
    dir.open_with(
        &placeholder,
        OpenOptions::new().write(true).create_new(true),
    )?;
    Ok(())
}

/// Removes the placeholder of `path`, if it is one: an empty file. A
/// missing placeholder is no error. Another entry stays and gives an error.
pub fn remove_placeholder(local_dir: &Path, path: &str) -> Result<()> {
    let (dir, name) = match open_parent(local_dir, &format!("{path}{SUFFIX}")) {
        Ok(found) => found,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let Some(placeholder) = existing_name(&dir, &name) else {
        return Ok(());
    };
    let meta = dir.symlink_metadata(&placeholder)?;
    if !meta.is_file() || meta.len() != 0 {
        return Err(ErrorKind::AlreadyExists.into());
    }
    dir.remove_file(&placeholder)
}

/// Removes the placeholders (empty `*.drivecraft` files) in the folder
/// `path` and in its subfolders, and then the folders that are empty. Any
/// other file stays, and a link is not followed. A missing folder is no
/// error.
pub fn remove_placeholders_under(local_dir: &Path, path: &str) -> Result<()> {
    let (parent, name) = match open_parent(local_dir, path) {
        Ok(found) => found,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let Some(name) = existing_name(&parent, &name) else {
        return Ok(());
    };
    if !parent.symlink_metadata(&name)?.is_dir() {
        return Ok(());
    }
    fn clean(parent: &Dir, name: &str) -> Result<()> {
        {
            let dir = open_dir_nofollow(parent, name.as_ref())?;
            for entry in dir.entries()? {
                let entry = entry?;
                let kind = entry.file_type()?;
                let Ok(child) = entry.file_name().into_string() else {
                    continue;
                };
                if kind.is_dir() {
                    clean(&dir, &child)?;
                } else if kind.is_file()
                    && child.ends_with(SUFFIX)
                    && dir.symlink_metadata(&child)?.len() == 0
                {
                    dir.remove_file(&child)?;
                }
            }
        }
        // Only an empty folder goes. A folder with other files stays.
        let _ = parent.remove_dir(name);
        Ok(())
    }
    clean(&parent, &name)
}

/// The name of the conflict copy of `name`, number `n`: `report.pdf` gives
/// `report.conflict1.pdf`, as bisync names its conflict copies.
pub fn conflict_name(name: &str, n: u32) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{stem}.conflict{n}.{ext}"),
        _ => format!("{name}.conflict{n}"),
    }
}

/// Gives the local file at `path` the first free conflict name, so that it
/// syncs as a new file. `taken` is true for a path that is not free online.
/// Returns the new path.
pub fn conflict_rename(
    local_dir: &Path,
    path: &str,
    taken: impl Fn(&str) -> bool,
) -> Result<String> {
    let (dir, name) = open_parent(local_dir, path)?;
    let existing = existing_name(&dir, &name).ok_or(ErrorKind::NotFound)?;
    let free = (1..1000)
        .map(|n| conflict_name(&existing, n))
        .find(|candidate| {
            existing_name(&dir, candidate).is_none()
                && !taken(&rclone_path(&match parent(path) {
                    "" => candidate.clone(),
                    parent => format!("{parent}/{candidate}"),
                }))
        })
        .ok_or(ErrorKind::AlreadyExists)?;
    dir.rename(&existing, &dir, &free)?;
    let parent = parent(path);
    Ok(if parent.is_empty() {
        free
    } else {
        format!("{parent}/{free}")
    })
}

/// `path` for rclone, with the Unicode form that each folder on it has on
/// this disk. rclone would make a second folder for the other form.
pub fn path_here(local_dir: &Path, path: &str) -> String {
    let mut found = String::new();
    for part in path.split('/') {
        let join = |part: String| match found.as_str() {
            "" => part,
            parent => format!("{parent}/{part}"),
        };
        let on_disk = |path: &String| {
            let names = path.split('/').map(|n| disk_name(n, cfg!(windows)));
            local_dir.join(names.collect::<PathBuf>()).is_dir()
        };
        let mut forms = [part.to_string(), nfc(part), nfd(part)]
            .map(join)
            .into_iter();
        let same = forms.clone().next().unwrap_or_default();
        found = forms.find(on_disk).unwrap_or(same);
    }
    found
}

/// The local path of the download of `path` before it is complete.
pub fn partial_path(path: &str) -> String {
    let name = path.rsplit_once('/').map_or(path, |(_, name)| name);
    let partial = format!(".{name}{PARTIAL}{SUFFIX}");
    match parent(path) {
        "" => partial,
        parent => format!("{parent}/{partial}"),
    }
}

/// Moves a complete download (`partial_path`) to `path`, and removes the
/// placeholder. A real local file at `path` first gets a conflict name, so
/// the download never overwrites a local file.
pub fn finish_download(local_dir: &Path, path: &str) -> Result<()> {
    if local_kind(local_dir, path) == Local::File {
        conflict_rename(local_dir, path, |_| false)?;
    }
    let (dir, name) = open_parent(local_dir, path)?;
    if existing_name(&dir, &name).is_some() {
        return Err(ErrorKind::AlreadyExists.into());
    }
    // rclone made it with its own name: on Windows, only the end of the
    // complete name changes.
    let (_, partial) = open_parent(local_dir, &partial_path(path))?;
    dir.rename(&partial, &dir, &name)?;
    remove_placeholder(local_dir, path)
}

/// Removes a download that did not complete. A missing file is no error.
pub fn remove_partial(local_dir: &Path, path: &str) {
    if let Ok((dir, partial)) = open_parent(local_dir, &partial_path(path)) {
        let _ = dir.remove_file(partial);
    }
}

/// Makes the real folder of a closed folder. An existing folder is no
/// error (a crash after an earlier open); another entry with the name is.
pub fn make_folder(local_dir: &Path, path: &str) -> Result<()> {
    let (dir, name) = open_parent(local_dir, path)?;
    match existing_name(&dir, &name) {
        Some(existing) if dir.symlink_metadata(&existing)?.is_dir() => Ok(()),
        Some(_) => Err(ErrorKind::AlreadyExists.into()),
        None => dir.create_dir(&name),
    }
}

/// The size and the modification time of a local file. "Free up space"
/// compares them just before the delete, so a file that changed after the
/// hash check stays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub len: u64,
    pub modified: Option<std::time::SystemTime>,
}

impl Stamp {
    /// The version for `reconcile`. None without a usable time.
    pub fn version(&self) -> Option<SizeTime> {
        let time = jiff::Timestamp::try_from(self.modified?).ok()?;
        Some((self.len, time))
    }
}

/// The stamp of the regular file at `path`, or None for a missing path,
/// another kind of entry, or a link on the path.
pub fn stamp(local_dir: &Path, path: &str) -> Option<Stamp> {
    let (dir, name) = open_parent(local_dir, path).ok()?;
    let name = existing_name(&dir, &name)?;
    let meta = dir.symlink_metadata(&name).ok()?;
    meta.is_file().then(|| Stamp {
        len: meta.len(),
        modified: meta.modified().ok().map(|t| t.into_std()),
    })
}

/// The real files at `path`: the file itself, or each file in the folder
/// and its subfolders. Placeholders, system files, links, and entries that
/// DriveCraft cannot read are not listed. The paths have the local names.
pub fn local_files_under(local_dir: &Path, path: &str) -> Vec<String> {
    let mut out = Vec::new();
    if path.is_empty() {
        return local_root_files(local_dir);
    }
    match local_kind(local_dir, path) {
        Local::File => out.push(path.to_string()),
        Local::Folder => {
            fn walk(local_dir: &Path, path: &str, out: &mut Vec<String>) {
                let Ok((parent, name)) = open_parent(local_dir, path) else {
                    return;
                };
                let Some(name) = existing_name(&parent, &name) else {
                    return;
                };
                let Ok(dir) = open_dir_nofollow(&parent, name.as_ref()) else {
                    return;
                };
                let Ok(entries) = dir.entries() else {
                    return;
                };
                let mut names: Vec<(String, bool)> = entries
                    .flatten()
                    .filter_map(|entry| {
                        let kind = entry.file_type().ok()?;
                        let child = synced_name(&entry.file_name()).0;
                        if kind.is_symlink() || crate::snapshot::is_junk(&child) {
                            return None;
                        }
                        if kind.is_dir() {
                            Some((child, true))
                        } else if kind.is_file() && !child.ends_with(SUFFIX) {
                            Some((child, false))
                        } else {
                            None
                        }
                    })
                    .collect();
                names.sort();
                for (child, is_dir) in names {
                    let child = format!("{path}/{child}");
                    if is_dir {
                        walk(local_dir, &child, out);
                    } else {
                        out.push(child);
                    }
                }
            }
            walk(local_dir, path, &mut out);
        }
        _ => {}
    }
    out
}

/// Replaces the local file at `path` with its placeholder, when its stamp
/// is still `expected`. Returns false, and changes nothing, when the file
/// changed. The caller must add the rule of the file first: a crash after
/// the delete then leaves a file that is only online, not a local delete
/// that the next sync copies online.
pub fn free_file(local_dir: &Path, path: &str, expected: Stamp) -> Result<bool> {
    if stamp(local_dir, path) != Some(expected) {
        return Ok(false);
    }
    let (dir, name) = open_parent(local_dir, path)?;
    let existing = existing_name(&dir, &name).ok_or(ErrorKind::NotFound)?;
    dir.remove_file(&existing)?;
    make_placeholder(local_dir, path)?;
    Ok(true)
}

/// The path from the root of an account to `file`, a local path in
/// `local_dir`, with "/" separators. None when the file is not in the folder.
pub fn relative(local_dir: &Path, file: &Path) -> Option<String> {
    let base: Vec<String> = local_dir
        .components()
        .map(|c| nfc(&c.as_os_str().to_string_lossy()))
        .collect();
    let parts: Vec<String> = file
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    if parts.len() <= base.len()
        || parts
            .iter()
            .zip(&base)
            .any(|(part, base)| nfc(part) != *base)
    {
        return None;
    }
    let names = parts[base.len()..].iter();
    let names: Option<Vec<String>> = names.map(|n| rclone_name(n, cfg!(windows))).collect();
    let rel = names?.join("/");
    is_safe_relative(&rel).then_some(rel)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_disk_tells_if_it_sees_the_letter_case() {
        let dir = std::env::temp_dir().join(format!("drivecraft-case-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("probe"), "").unwrap();
        let ignores = dir.join("PROBE").exists();
        fs::remove_file(dir.join("probe")).unwrap();
        // An empty folder, and names without a letter from A to Z.
        assert_eq!(ignores_letter_case(&dir), ignores);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0, "nothing stays");
        for name in ["2026", "ß", "é.1", "a.txt"] {
            fs::write(dir.join(name), "").unwrap();
            assert_eq!(ignores_letter_case(&dir), ignores, "{name}");
        }
        if !ignores {
            // Hard links have one ID.
            fs::hard_link(dir.join("a.txt"), dir.join("A.TXT")).unwrap();
            assert!(!ignores_letter_case(&dir));
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_missing_root_keeps_its_files_online() {
        let id = FileId {
            dev: 1,
            ino: 2,
            created: None,
        };
        let mut s = OnDemand {
            online_files: ["Photos/p.jpg".to_string(), "Work/w.txt".to_string()].into(),
            ids: [
                ("Photos/p.jpg".to_string(), id),
                ("Work/w.txt".to_string(), id),
            ]
            .into(),
            ..OnDemand::default()
        };
        let last = ["Photos/a.jpg", "Photos2/b.jpg", "c.txt"]
            .map(String::from)
            .into();
        s.keep_online(&["Photos".to_string()].into(), &last);
        // No online listing ran, and bisync sees no delete.
        let rules = s.exclude_rules();
        assert!(rules.contains(&"/Photos/a.jpg".to_string()), "{rules:?}");
        assert!(
            !rules
                .iter()
                .any(|r| r.contains("b.jpg") || r.contains("c.txt"))
        );
        assert_eq!(s.ids.keys().collect::<Vec<_>>(), ["Work/w.txt"]);
        // The root "": only the files in the root of the account.
        s.keep_online(&[String::new()].into(), &last);
        assert!(s.online_files.contains("c.txt"));
        assert!(!s.online_files.contains("Photos2/b.jpg"));
    }

    #[test]
    fn a_restored_placeholder_has_the_name_of_the_provider() {
        let dir = temp("restore-nfd");
        let mut s = state(&[], &["Caf\u{e9}.txt"], &["Work"]);
        for path in ["Cafe\u{301}.txt", "Work"] {
            s.apply(&dir, &Change::Restore(path.into())).unwrap();
        }
        let files: Vec<&String> = s.online_files.iter().collect();
        assert_eq!(files, ["Cafe\u{301}.txt"], "no folder in the files");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_online_finds_files_in_closed_folders() {
        let s = OnDemand {
            online_files: ["Work/Caf\u{e9}.txt".to_string()].into(),
            closed_folders: ["Work/2019".to_string()].into(),
            ..OnDemand::default()
        };
        let only_online = s.only_online();
        assert!(only_online("Work/Cafe\u{301}.txt"), "the NFD form");
        assert!(only_online("Work/2019/a/x.pdf"));
        assert!(!only_online("Work/2019b/x.pdf"));
        assert!(!only_online("Work/x.pdf"));
    }

    #[test]
    fn another_folder_at_the_path_is_found() {
        let dir = temp("other-folder");
        let (old, account) = (dir.join("old"), dir.join("account"));
        fs::create_dir_all(&account).unwrap();
        fs::write(account.join("a.txt"), "x").unwrap();
        let last: HashSet<String> = ["a.txt".to_string()].into();
        let mut s = OnDemand::default();
        assert!(!s.is_other_folder(&account, &last), "no ID yet");
        s.record_ids(&account, &BTreeSet::new());
        fs::remove_file(account.join("a.txt")).unwrap();
        assert!(
            !s.is_other_folder(&account, &last),
            "the user deleted the file"
        );
        s.root_id.as_mut().unwrap().dev ^= 1;
        assert!(!s.is_other_folder(&account, &last), "a new device number");
        fs::rename(&account, &old).unwrap();
        fs::create_dir(&account).unwrap();
        // The mount point can have an empty folder with a known name.
        s.open_folders.insert("Photos".into());
        fs::create_dir(account.join("Photos")).unwrap();
        assert!(
            !s.is_other_folder(&account, &HashSet::new()),
            "no known file"
        );
        assert!(
            s.is_other_folder(&account, &last),
            "a disk that is not mounted"
        );
        fs::write(account.join("a.txt"), "x").unwrap();
        assert!(!s.is_other_folder(&account, &last), "a copy of the folder");
        fs::remove_file(account.join("a.txt")).unwrap();
        s.online_files.insert("b.txt".into());
        assert!(s.is_other_folder(&account, &last), "empty again");
        make_placeholder(&account, "b.txt").unwrap();
        assert!(!s.is_other_folder(&account, &last), "only placeholders");
        let _ = fs::remove_dir_all(&dir);
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("drivecraft-ondemand-{name}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn file(name: &str) -> Listed {
        Listed {
            name: name.into(),
            is_dir: false,
            version: None,
        }
    }

    fn folder(name: &str) -> Listed {
        Listed {
            name: name.into(),
            is_dir: true,
            version: None,
        }
    }

    fn state(open: &[&str], online: &[&str], closed: &[&str]) -> OnDemand {
        let set = |items: &[&str]| items.iter().map(|s| s.to_string()).collect();
        OnDemand {
            open_folders: set(open),
            online_files: set(online),
            closed_folders: set(closed),
            ..OnDemand::default()
        }
    }

    fn roots(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    /// A local folder with the placeholders and open folders of `s`, and
    /// their IDs recorded.
    fn folder_of(name: &str, s: &mut OnDemand) -> PathBuf {
        let dir = temp(name);
        for open in &s.open_folders {
            fs::create_dir_all(dir.join(open)).unwrap();
        }
        for path in s.online_files.iter().chain(&s.closed_folders) {
            make_placeholder(&dir, path).unwrap();
        }
        let r = s
            .open_folders
            .iter()
            .filter(|p| !p.contains('/'))
            .cloned()
            .collect();
        s.record_ids(&dir, &r);
        dir
    }

    #[test]
    fn a_renamed_or_moved_placeholder_is_found_by_its_id() {
        let mut s = state(
            &["Photos", "Photos/2019"],
            &["Photos/a.jpg", "Photos/b.jpg"],
            &["Photos/Old"],
        );
        let dir = folder_of("detect-move", &mut s);
        fs::rename(
            dir.join("Photos/a.jpg.drivecraft"),
            dir.join("Photos/2019/beach.jpg.drivecraft"),
        )
        .unwrap();
        fs::rename(
            dir.join("Photos/Old.drivecraft"),
            dir.join("Photos/Older.drivecraft"),
        )
        .unwrap();
        fs::rename(
            dir.join("Photos/b.jpg.drivecraft"),
            dir.join("Photos/b.jpg"),
        )
        .unwrap();
        assert_eq!(
            s.detect(&dir, &roots(&["Photos"])),
            vec![
                Found::Moved {
                    from: "Photos/Old".into(),
                    to: "Photos/Older".into(),
                    folder: true
                },
                Found::Moved {
                    from: "Photos/a.jpg".into(),
                    to: "Photos/2019/beach.jpg".into(),
                    folder: false
                },
                Found::Unsuffixed {
                    from: "Photos/b.jpg".into(),
                    to: "Photos/b.jpg".into()
                },
            ]
        );
    }

    #[test]
    fn a_renamed_open_folder_moves_with_its_content() {
        let mut s = state(&["Photos", "Photos/2019"], &["Photos/2019/x.jpg"], &[]);
        let dir = folder_of("detect-folder", &mut s);
        fs::rename(dir.join("Photos/2019"), dir.join("Photos/Summer")).unwrap();
        assert_eq!(
            s.detect(&dir, &roots(&["Photos"])),
            vec![Found::Moved {
                from: "Photos/2019".into(),
                to: "Photos/Summer".into(),
                folder: true
            }]
        );
        let version = (5, "2026-12-01T10:00:00Z".to_string());
        s.online_versions
            .insert("Photos/2019/y.jpg".into(), version.clone());
        s.rename("Photos/2019", "Photos/Summer");
        let versions = std::mem::take(&mut s.online_versions);
        assert_eq!(versions, [("Photos/Summer/y.jpg".into(), version)].into());
        assert_eq!(s, {
            let mut expected = state(&["Photos", "Photos/Summer"], &["Photos/Summer/x.jpg"], &[]);
            expected.ids = s.ids.clone();
            expected.root_id = s.root_id;
            expected
        });
        assert!(s.ids.contains_key("Photos/Summer/x.jpg"));
    }

    #[test]
    fn only_a_placeholder_with_an_id_counts_as_deleted() {
        let mut s = state(&["Photos"], &["Photos/a.jpg"], &["Photos/Old"]);
        let dir = folder_of("detect-delete", &mut s);
        s.online_files.insert("Photos/new.jpg".into()); // No ID yet.
        fs::remove_file(dir.join("Photos/a.jpg.drivecraft")).unwrap();
        fs::remove_file(dir.join("Photos/Old.drivecraft")).unwrap();
        assert_eq!(
            s.detect(&dir, &roots(&["Photos"])),
            vec![
                Found::Deleted {
                    path: "Photos/Old".into(),
                    folder: true
                },
                Found::Deleted {
                    path: "Photos/a.jpg".into(),
                    folder: false
                },
            ]
        );
    }

    #[test]
    fn an_old_id_or_a_real_file_is_never_a_delete() {
        let mut s = state(
            &["Photos"],
            &["Photos/a.jpg", "Photos/b.jpg", "Photos/c.jpg"],
            &[],
        );
        let dir = folder_of("detect-old-id", &mut s);
        // a.jpg downloaded: its rule went, but its ID stayed.
        fs::remove_file(dir.join("Photos/a.jpg.drivecraft")).unwrap();
        fs::write(dir.join("Photos/a.jpg"), b"downloaded").unwrap();
        s.online_files.remove("Photos/a.jpg");
        // b.jpg downloaded while its rule is still there.
        fs::remove_file(dir.join("Photos/b.jpg.drivecraft")).unwrap();
        fs::write(dir.join("Photos/b.jpg"), b"downloaded").unwrap();
        // c.jpg has the ID of its placeholder (on Linux, a new file can get
        // the inode number of a deleted one), but it has content.
        fs::rename(
            dir.join("Photos/c.jpg.drivecraft"),
            dir.join("Photos/c.jpg"),
        )
        .unwrap();
        fs::write(dir.join("Photos/c.jpg"), b"downloaded").unwrap();
        assert_eq!(
            file_id(&dir, "Photos/c.jpg"),
            s.ids.get("Photos/c.jpg").copied()
        );
        assert!(s.detect(&dir, &roots(&["Photos"])).is_empty());
    }

    #[test]
    fn the_root_plans_only_its_files() {
        let s = state(&["Photos"], &["old.txt", "Photos/a.jpg"], &[]);
        let listed = [
            Listed {
                name: "Photos".into(),
                is_dir: true,
                version: None,
            },
            Listed {
                name: "Music".into(),
                is_dir: true,
                version: None,
            },
            Listed {
                name: "new.zip".into(),
                is_dir: false,
                version: None,
            },
        ];
        let plan = plan_folder(&s, "", &listed, |_| Local::Missing, |_| false);
        assert_eq!(
            plan,
            vec![
                Change::Gone("old.txt".into()),
                Change::AddFile("new.zip".into())
            ]
        );
    }

    #[test]
    fn the_root_keeps_its_files_and_finds_their_renames() {
        let mut s = state(&["Photos"], &["a.zip", "Photos/b.jpg", "Docs/c.txt"], &[]);
        s.keep_roots(&roots(&["", "Photos"]));
        assert_eq!(s, state(&["Photos"], &["Photos/b.jpg", "a.zip"], &[]));
        let dir = folder_of("root-files", &mut s);
        s.record_ids(&dir, &roots(&["", "Photos"]));
        fs::rename(
            dir.join("a.zip.drivecraft"),
            dir.join("Photos/a.zip.drivecraft"),
        )
        .unwrap();
        assert_eq!(
            s.detect(&dir, &roots(&["", "Photos"])),
            vec![Found::Moved {
                from: "a.zip".into(),
                to: "Photos/a.zip".into(),
                folder: false
            }]
        );
        // Without the root, the files in the root go from the state.
        s.keep_roots(&roots(&["Photos"]));
        assert_eq!(s.placeholder("a.zip"), None);
    }

    #[test]
    fn real_files_count_and_placeholders_do_not() {
        let dir = temp("real-files");
        fs::create_dir_all(dir.join("Photos/2019")).unwrap();
        make_placeholder(&dir, "Photos/a.jpg").unwrap();
        make_placeholder(&dir, "b.zip").unwrap();
        fs::write(dir.join(".DS_Store"), b"junk").unwrap();
        assert!(!has_real_files(&dir, "Photos"));
        assert!(!has_real_files(&dir, ""));
        fs::write(dir.join("Photos/2019/c.jpg"), b"c").unwrap();
        fs::write(dir.join("d.txt"), b"d").unwrap();
        assert!(has_real_files(&dir, "Photos"));
        assert!(has_real_files(&dir, ""));
        assert_eq!(local_files_under(&dir, ""), vec!["d.txt".to_string()]);
    }

    #[test]
    fn a_missing_root_deletes_nothing() {
        let mut s = state(&["Photos"], &["Photos/a.jpg"], &[]);
        let dir = folder_of("detect-root", &mut s);
        fs::remove_dir_all(dir.join("Photos")).unwrap();
        assert!(s.detect(&dir, &roots(&["Photos"])).is_empty());
    }

    #[test]
    fn free_file_keeps_a_file_that_changed() {
        let dir = temp("free");
        fs::create_dir(dir.join("Photos")).unwrap();
        fs::write(dir.join("Photos/a.jpg"), b"photo").unwrap();
        let before = stamp(&dir, "Photos/a.jpg").unwrap();
        fs::write(dir.join("Photos/a.jpg"), b"changed photo").unwrap();
        assert!(!free_file(&dir, "Photos/a.jpg", before).unwrap());
        assert!(dir.join("Photos/a.jpg").exists());
        let now = stamp(&dir, "Photos/a.jpg").unwrap();
        assert!(free_file(&dir, "Photos/a.jpg", now).unwrap());
        assert!(!dir.join("Photos/a.jpg").exists());
        assert_eq!(
            local_kind(&dir, "Photos/a.jpg.drivecraft"),
            Local::Placeholder
        );
    }

    #[test]
    fn local_files_under_lists_real_files_only() {
        let dir = temp("under");
        fs::create_dir_all(dir.join("Photos/2019")).unwrap();
        fs::write(dir.join("Photos/a.jpg"), b"a").unwrap();
        fs::write(dir.join("Photos/2019/b.jpg"), b"b").unwrap();
        fs::write(dir.join("Photos/.DS_Store"), b"junk").unwrap();
        make_placeholder(&dir, "Photos/c.jpg").unwrap();
        assert_eq!(
            local_files_under(&dir, "Photos"),
            vec!["Photos/2019/b.jpg".to_string(), "Photos/a.jpg".into()]
        );
        assert_eq!(
            local_files_under(&dir, "Photos/a.jpg"),
            vec!["Photos/a.jpg".to_string()]
        );
    }

    #[test]
    fn rules_exclude_placeholders_files_and_closed_folders_in_both_forms() {
        let s = state(
            &["Photos"],
            &["Photos/a [1].jpg", "Photos/è.jpg"],
            &["Photos/2019"],
        );
        assert_eq!(
            s.exclude_rules(),
            vec![
                "*.drivecraft".to_string(),
                "/Photos/a \\[1\\].jpg".into(),
                "/Photos/è.jpg".into(),
                format!("/Photos/{}", nfd("è.jpg")),
                "/Photos/2019/**".into(),
            ]
        );
    }

    #[test]
    fn a_new_online_entry_gets_a_placeholder() {
        let s = state(&["Photos"], &[], &[]);
        let plan = plan_folder(
            &s,
            "Photos",
            &[file("a.jpg"), folder("2019")],
            |_| Local::Missing,
            |_| false,
        );
        assert_eq!(
            plan,
            vec![
                Change::AddFile("Photos/a.jpg".into()),
                Change::AddFolder("Photos/2019".into())
            ]
        );
    }

    #[test]
    fn a_synced_file_or_a_local_folder_gets_no_placeholder() {
        let s = state(&["Photos"], &[], &[]);
        let local = |p: &str| match p {
            "Photos/a.jpg" => Local::File,
            "Photos/Work" => Local::Folder,
            _ => Local::Missing,
        };
        let plan = plan_folder(
            &s,
            "Photos",
            &[file("a.jpg"), folder("Work"), file("deleted.jpg")],
            local,
            |p| p == "Photos/deleted.jpg",
        );
        // A file that the user deleted after the last sync gets no
        // placeholder: bisync deletes it online.
        assert_eq!(plan, vec![Change::Open("Photos/Work".into())]);
    }

    #[test]
    fn a_real_file_at_an_excluded_path_gets_a_conflict_name() {
        let s = state(&["Photos"], &["Photos/a.jpg"], &[]);
        let local = |p: &str| match p {
            "Photos/a.jpg" => Local::File,
            _ => Local::Placeholder,
        };
        let plan = plan_folder(&s, "Photos", &[file("a.jpg")], local, |_| false);
        assert_eq!(plan, vec![Change::RealFile("Photos/a.jpg".into())]);
    }

    #[test]
    fn a_missing_placeholder_comes_back_and_nothing_is_deleted_online() {
        let s = state(&["Photos"], &["Photos/a.jpg"], &["Photos/2019"]);
        let plan = plan_folder(
            &s,
            "Photos",
            &[file("a.jpg"), folder("2019")],
            |_| Local::Missing,
            |_| false,
        );
        assert_eq!(
            plan,
            vec![
                Change::Restore("Photos/a.jpg".into()),
                Change::Restore("Photos/2019".into())
            ]
        );
    }

    #[test]
    fn an_open_folder_that_the_user_removed_closes() {
        let s = state(&["Photos", "Photos/2019"], &[], &[]);
        let plan = plan_folder(
            &s,
            "Photos",
            &[folder("2019")],
            |_| Local::Missing,
            |_| false,
        );
        assert_eq!(plan, vec![Change::Close("Photos/2019".into())]);
    }

    #[test]
    fn entries_that_are_gone_online_lose_their_placeholder() {
        let s = state(
            &["Photos", "Photos/Old"],
            &["Photos/a.jpg", "Photos/Old/b.jpg", "Other/c.jpg"],
            &["Photos/2019"],
        );
        let plan = plan_folder(&s, "Photos", &[], |_| Local::Placeholder, |_| false);
        assert_eq!(
            plan,
            vec![
                Change::Gone("Photos/2019".into()),
                Change::Gone("Photos/Old".into()),
                Change::Gone("Photos/a.jpg".into()),
            ]
        );
    }

    #[test]
    fn names_compare_in_nfc() {
        let s = state(&["Photos"], &[&nfd("Photos/è.jpg")], &[]);
        let plan = plan_folder(
            &s,
            "Photos",
            &[file("è.jpg")],
            |_| Local::Placeholder,
            |_| false,
        );
        assert!(plan.is_empty(), "{plan:?}");
        assert_eq!(
            s.placeholder("Photos/è.jpg"),
            Some(Placeholder::File(nfd("Photos/è.jpg")))
        );
    }

    #[test]
    fn unsafe_and_special_online_names_are_skipped() {
        let s = state(&["Photos"], &[], &[]);
        let plan = plan_folder(
            &s,
            "Photos",
            &[
                file(".."),
                file("x.drivecraft"),
                file(".DS_Store"),
                file(""),
            ],
            |_| Local::Missing,
            |_| false,
        );
        assert!(plan.is_empty(), "{plan:?}");
    }

    #[test]
    fn placeholders_are_made_and_removed_only_when_empty() {
        let dir = temp("placeholders");
        fs::create_dir(dir.join("Photos")).unwrap();
        make_placeholder(&dir, "Photos/a.jpg").unwrap();
        make_placeholder(&dir, "Photos/a.jpg").unwrap(); // It exists: no error.
        assert_eq!(
            local_kind(&dir, "Photos/a.jpg.drivecraft"),
            Local::Placeholder
        );
        fs::write(dir.join("Photos/b.jpg.drivecraft"), b"data").unwrap();
        assert!(make_placeholder(&dir, "Photos/b.jpg").is_err());
        assert!(remove_placeholder(&dir, "Photos/b.jpg").is_err());
        assert!(dir.join("Photos/b.jpg.drivecraft").exists());
        remove_placeholder(&dir, "Photos/a.jpg").unwrap();
        assert_eq!(local_kind(&dir, "Photos/a.jpg.drivecraft"), Local::Missing);
        remove_placeholder(&dir, "Photos/missing.jpg").unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn no_operation_follows_a_link() {
        let dir = temp("links");
        let outside = temp("links-outside");
        std::os::unix::fs::symlink(&outside, dir.join("Photos")).unwrap();
        assert!(make_placeholder(&dir, "Photos/a.jpg").is_err());
        assert_eq!(local_kind(&dir, "Photos/a.jpg"), Local::Other);
        fs::write(outside.join("a.jpg.drivecraft"), b"").unwrap();
        assert!(remove_placeholder(&dir, "Photos/a.jpg").is_err());
        assert!(outside.join("a.jpg.drivecraft").exists());
    }

    #[test]
    fn a_download_never_overwrites_a_local_file() {
        let dir = temp("download");
        fs::create_dir(dir.join("Photos")).unwrap();
        make_placeholder(&dir, "Photos/a.jpg").unwrap();
        fs::write(dir.join("Photos/a.jpg"), b"saved here").unwrap();
        fs::write(dir.join(partial_path("Photos/a.jpg")), b"online").unwrap();
        finish_download(&dir, "Photos/a.jpg").unwrap();
        assert_eq!(fs::read(dir.join("Photos/a.jpg")).unwrap(), b"online");
        assert_eq!(
            fs::read(dir.join("Photos/a.conflict1.jpg")).unwrap(),
            b"saved here"
        );
        assert_eq!(local_kind(&dir, "Photos/a.jpg.drivecraft"), Local::Missing);
        assert_eq!(
            local_kind(&dir, &partial_path("Photos/a.jpg")),
            Local::Missing
        );
    }

    /// Windows cannot have a point or a space at the end of a name. The name
    /// of the partial file has an ending, so there it stays.
    #[test]
    fn a_download_of_a_name_with_a_point_at_its_end() {
        let dir = temp("point");
        fs::create_dir_all(dir.join("P")).unwrap();
        for path in ["P/notes.", "P/space ", "notes."] {
            make_placeholder(&dir, path).unwrap();
            fs::write(dir.join(partial_path(path)), b"online").unwrap();
            finish_download(&dir, path).unwrap();
            assert_eq!(fs::read(disk_path(&dir, path)).unwrap(), b"online");
            fs::write(dir.join(partial_path(path)), b"stopped").unwrap();
            remove_partial(&dir, path);
            assert!(!dir.join(partial_path(path)).exists(), "{path}");
        }
    }

    #[test]
    fn removing_placeholders_keeps_other_files() {
        let dir = temp("clean");
        fs::create_dir_all(dir.join("Photos/Old/Deep")).unwrap();
        make_placeholder(&dir, "Photos/Old/a.jpg").unwrap();
        make_placeholder(&dir, "Photos/Old/Deep/b.jpg").unwrap();
        fs::create_dir_all(dir.join("Photos/Empty")).unwrap();
        make_placeholder(&dir, "Photos/Empty/c.jpg").unwrap();
        fs::write(dir.join("Photos/Old/mine.txt"), b"mine").unwrap();
        remove_placeholders_under(&dir, "Photos/Old").unwrap();
        remove_placeholders_under(&dir, "Photos/Empty").unwrap();
        assert!(dir.join("Photos/Old/mine.txt").exists());
        assert!(!dir.join("Photos/Old/a.jpg.drivecraft").exists());
        assert!(!dir.join("Photos/Old/Deep").exists());
        assert!(!dir.join("Photos/Empty").exists());
    }

    #[test]
    fn apply_updates_the_state_and_the_folder() {
        let dir = temp("apply");
        fs::create_dir(dir.join("Photos")).unwrap();
        let mut s = state(&["Photos"], &[], &[]);
        for change in [
            Change::AddFile("Photos/a.jpg".into()),
            Change::AddFolder("Photos/2019".into()),
        ] {
            s.apply(&dir, &change).unwrap();
        }
        assert_eq!(s, state(&["Photos"], &["Photos/a.jpg"], &["Photos/2019"]));
        assert!(dir.join("Photos/2019.drivecraft").exists());
        s.apply(&dir, &Change::Gone("Photos/2019".into())).unwrap();
        assert!(!dir.join("Photos/2019.drivecraft").exists());
        assert_eq!(s, state(&["Photos"], &["Photos/a.jpg"], &[]));
    }

    #[test]
    fn keep_roots_drops_other_folders_and_opens_the_roots() {
        let mut s = state(&["Old"], &["Old/a.jpg", "Photos/b.jpg"], &[]);
        s.keep_roots(&["Photos".to_string()].into());
        assert_eq!(s, state(&["Photos"], &["Photos/b.jpg"], &[]));
    }

    #[test]
    fn a_path_in_the_folder_is_relative_to_it() {
        let base = Path::new("/home/me/DriveCraft/OneDrive");
        assert_eq!(
            relative(
                base,
                Path::new("/home/me/DriveCraft/OneDrive/Photos/a.jpg.drivecraft")
            ),
            Some("Photos/a.jpg.drivecraft".into())
        );
        assert_eq!(relative(base, Path::new("/home/me/Other/a.jpg")), None);
        assert_eq!(relative(base, base), None);
    }

    /// Windows writes a point at the end of a name differently, but not the
    /// one before the suffix. "notes." must give the same name everywhere.
    #[test]
    fn a_placeholder_has_one_name_everywhere() {
        let dir = std::env::temp_dir().join(format!("drivecraft-names-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("P")).unwrap();
        for name in ["P/notes.", "P/space ", "P/a?.txt", "P/report.txt"] {
            make_placeholder(&dir, name).unwrap();
            assert!(
                file_id(&dir, &format!("{name}{SUFFIX}")).is_some(),
                "{name}"
            );
            let kind = local_kind(&dir, &format!("{name}{SUFFIX}"));
            assert_eq!(kind, Local::Placeholder, "{name}");
            remove_placeholder(&dir, name).unwrap();
        }
        assert_eq!(fs::read_dir(dir.join("P")).unwrap().count(), 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_conflict_name_is_free_online_too() {
        let dir = std::env::temp_dir().join(format!("drivecraft-taken-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("report\r.txt"), "x").unwrap();
        let online = "report\u{240d}.conflict1.txt";
        conflict_rename(&dir, "report\u{240d}.txt", |p| p == online).unwrap();
        assert!(dir.join("report\r.conflict2.txt").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn conflict_names_keep_the_extension() {
        assert_eq!(conflict_name("report.pdf", 1), "report.conflict1.pdf");
        assert_eq!(conflict_name("README", 2), "README.conflict2");
        assert_eq!(conflict_name(".bashrc", 1), ".bashrc.conflict1");
        assert_eq!(
            partial_path("Photos/a.jpg"),
            "Photos/.a.jpg.partial.drivecraft"
        );
    }

    #[test]
    fn a_file_that_comes_back_replaces_nothing() {
        let dir = std::env::temp_dir().join(format!("drivecraft-back-{}", std::process::id()));
        fs::create_dir_all(dir.join("here/P")).unwrap();
        let backup = dir.join("backup.txt");
        fs::write(&backup, "old").unwrap();
        let file = dir.join("here/P/sub/a.txt");
        put_back(&backup, &dir.join("here"), "P/sub/a.txt").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "old");
        assert!(!backup.exists());

        fs::write(&backup, "older").unwrap();
        assert!(put_back(&backup, &dir.join("here"), "P/sub/a.txt").is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "old");
        assert_eq!(fs::read_to_string(&backup).unwrap(), "older");
        fs::remove_dir_all(&dir).unwrap();
    }
}
