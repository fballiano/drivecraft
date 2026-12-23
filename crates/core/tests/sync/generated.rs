//! Random changes on both sides, and rules that are always true.
//!
//! One seed gives one account, and some rounds: random changes here and
//! online, then a sync. The same seed gives the same steps. A failure prints
//! the seed and the shortest list of steps that still fails.
//!
//! The rules, checked after each sync:
//!
//! 1. No content disappears (`State::must_survive`). Each content is a
//!    unique text, so the test can follow it.
//! 2. Both sides have the same real files, and each other online file has
//!    one placeholder (`check_sides`).
//! 3. One more sync changes nothing.
//! 4. No sync stops with an error.
//!
//! `DRIVECRAFT_SYNC_SEEDS=1000..2000` runs other seeds than the fixed ones.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use drivecraft_core::settings::nfc;

use crate::host::Cmd;
use crate::support::{Drive, Files, Online};

/// The seeds of a normal test run and of CI.
const FIXED_SEEDS: std::ops::Range<u64> = 0..60;
/// The seeds that run at the same time. A run mostly waits for the engine.
const WORKERS: usize = 12;
/// The time to find a short list of steps for one failure.
const SHORTEN_TIME: Duration = Duration::from_secs(15);

// What the generator does not do, and why. Do not add a limit to hide a
// failure (AGENTS.md).
//
// - MEGA: an online change that keeps the size. MEGA has no times and no
//   hashes, so nothing shows this change.
// - A change that keeps the size and the time. No sync program finds it
//   without reading all files. Each write here has its own second.
// - A change of most files of the folders that are on: the stop of bisync
//   protects them on purpose. The files `keep*.txt` in each folder never
//   change, because each folder can go on.
// - MEGA: a full resync after an online change. The README says that the
//   version on this computer wins then.

/// The generator of the steps (SplitMix64).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[(self.next() % from.len() as u64) as usize]
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Side {
    /// This computer.
    Here,
    /// The online side.
    There,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum What {
    New(Side),
    /// A new size and a new time.
    Change(Side),
    /// The same size and a new time.
    SameSize(Side),
    /// A file with an older time replaces the file.
    Older(Side),
    Delete(Side),
    Rename(Side),
    LetterCase(Side),
    Download,
    MovePlaceholder,
    DeletePlaceholder,
    /// The ends of a round: each one makes a sync.
    Sync,
    FullResync,
    FreeUp,
    FolderOn,
    FolderOnDemand,
    FolderOff,
}

/// One step. `n` selects the file and the values, so a step stays the same
/// when the steps before it go (`shorten`).
#[derive(Clone, Copy, Debug)]
struct Step {
    what: What,
    n: u64,
}

fn steps(seed: u64) -> (Online, Vec<Step>) {
    let mut rng = Rng(seed);
    let kind = rng.pick(&[
        Online::OneDrive,
        Online::OneDrive,
        Online::Mega,
        Online::Sftp,
    ]);
    use Side::*;
    use What::*;
    let changes = [
        New(Here),
        New(There),
        Change(Here),
        Change(Here),
        Change(There),
        Change(There),
        SameSize(Here),
        SameSize(There),
        Older(Here),
        Older(There),
        Delete(Here),
        Delete(There),
        Rename(Here),
        Rename(There),
        LetterCase(Here),
        LetterCase(There),
        MovePlaceholder,
        DeletePlaceholder,
    ];
    let ends = [
        Sync,
        Sync,
        Sync,
        FullResync,
        FreeUp,
        FolderOn,
        FolderOnDemand,
        FolderOff,
    ];
    let mut out = Vec::new();
    for _ in 0..3 {
        for _ in 0..rng.next() % 3 {
            out.push(Step {
                what: Download,
                n: rng.next(),
            });
        }
        for _ in 0..1 + rng.next() % 5 {
            out.push(Step {
                what: rng.pick(&changes),
                n: rng.next(),
            });
        }
        out.push(Step {
            what: rng.pick(&ends),
            n: rng.next(),
        });
    }
    // The test servers for MEGA and SFTP are on the disk of this computer.
    // The real MEGA and most SFTP servers see the letter case; the disks of
    // macOS and Windows do not, and rclone does not know it.
    if kind != Online::OneDrive && !cfg!(target_os = "linux") {
        out.retain(|s| !matches!(s.what, LetterCase(_)));
    }
    (kind, out)
}

/// The state of a folder of the account.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Keep {
    Off,
    OnDemand,
    On,
}

const NAMES: [&str; 8] = [
    "a.txt",
    "b.txt",
    "c.txt",
    "Cafe\u{301}.txt",
    // A file with the name of a conflict copy.
    "a.conflict1.txt",
    "no extension",
    // rclone writes the tab differently. Windows has no such names.
    if cfg!(windows) { "tab.txt" } else { "a\tb.txt" },
    "sub/s.txt",
];

struct State {
    d: Drive,
    kind: Online,
    folders: BTreeMap<&'static str, Keep>,
    /// The online files after the last sync.
    last: Files,
    /// The text that each placeholder stands for, by its path. For the
    /// placeholder of a closed folder, the texts of all files in it.
    placeholders: BTreeMap<String, Vec<String>>,
    /// The number of the last text and time.
    count: u32,
    log: Vec<String>,
}

impl State {
    fn start(kind: Online) -> State {
        let mut d = Drive::new(kind, |_| {});
        d.quiet = true;
        let mut state = State {
            kind,
            folders: [
                ("P", Keep::OnDemand),
                ("Docs", Keep::On),
                ("Off", Keep::Off),
            ]
            .into(),
            last: Files::new(),
            placeholders: BTreeMap::new(),
            count: 0,
            log: Vec::new(),
            d,
        };
        for folder in ["P", "Docs", "Off"] {
            for i in 0..8 {
                state.write(Side::There, &format!("{folder}/keep{i}.txt"), 0, false);
            }
            for name in &NAMES[..2] {
                state.write(Side::There, &format!("{folder}/{name}"), 0, false);
            }
        }
        state.write(Side::There, "P/sub/s.txt", 0, false);
        state.log.clear();
        state.d.first_sync();
        state.record();
        state
    }

    /// Writes a new unique text. `extra` changes the size. `older` gives a
    /// time before all others.
    fn write(&mut self, side: Side, path: &str, extra: usize, older: bool) {
        self.count += 1;
        let text = format!("text {:04}{}", self.count, "+".repeat(extra));
        // Each write has its own time, three seconds apart.
        let age = 50_000 - 3 * i64::from(self.count);
        let age = if older { 200_000 - age } else { age };
        self.log
            .push(format!("{side:?}: write {path:?} = {text:?}, age {age}"));
        match side {
            Side::Here => self.d.put_here(path, &text, age),
            Side::There => self.d.put_online(path, &text, age),
        }
    }

    fn keep(&self, path: &str) -> Keep {
        let folder = path.split('/').next().unwrap();
        self.folders.get(folder).copied().unwrap_or(Keep::On)
    }

    fn files(&self, side: Side) -> Files {
        let mut files = match side {
            Side::Here => self.d.here(),
            Side::There => self.d.online(),
        };
        files.retain(|p, _| !p.contains("/keep"));
        files
    }

    /// The name on the disk of a path in the NFC form.
    fn on_disk(&self, side: Side, path: &str) -> std::path::PathBuf {
        let full = |p: &str| match side {
            Side::Here => self.d.here_path(p),
            Side::There => self.d.online_path(p),
        };
        let nfd = full(&drivecraft_core::settings::nfd(path));
        if nfd.exists() { nfd } else { full(path) }
    }

    /// A full resync after an online change, for MEGA (see above).
    fn resync_loses(&self) -> bool {
        self.kind == Online::Mega && self.files(Side::There) != self.last
    }

    fn change(&mut self, step: Step) {
        let mut rng = Rng(step.n);
        use What::*;
        let side = match step.what {
            New(s) | Change(s) | SameSize(s) | Older(s) | Delete(s) | Rename(s) | LetterCase(s) => {
                s
            }
            _ => Side::Here,
        };
        let files: Vec<(String, String)> = self.files(side).into_iter().collect();
        let folders: Vec<&str> = self
            .folders
            .iter()
            .filter(|(_, keep)| side == Side::There || **keep != Keep::Off)
            .map(|(f, _)| *f)
            .collect();
        if folders.is_empty() {
            return; // All folders are off.
        }
        let kind = self.kind;
        let new_path = |rng: &mut Rng| {
            let folder = rng.pick(&folders);
            let mut name = rng.pick(&NAMES);
            // The test server for SFTP loses a file with a tab in its name:
            // `rclone serve sftp --dir-cache-time 0s` looks for the other form
            // of the name. OpenSSH does not (tested with rclone alone).
            if kind == Online::Sftp && name.contains('\t') {
                name = "tab.txt";
            }
            format!("{folder}/{name}")
        };
        // Nothing is at the path, on this side.
        let free = |s: &State, path: &str| {
            !s.on_disk(side, path).exists()
                && (side == Side::There
                    || !(s.on_disk(side, &format!("{path}.drivecraft")).exists()
                        || path.contains("/sub/")
                            && s.on_disk(side, &format!("{}.drivecraft", parent(path)))
                                .exists()))
        };
        match step.what {
            Download => {
                let files = self.file_placeholders();
                if !files.is_empty() {
                    let path = files[rng.next() as usize % files.len()].clone();
                    self.log.push(format!("download {path:?}"));
                    self.d.download(&[&path]);
                    self.placeholders.remove(&path);
                }
            }
            New(_) => {
                let path = new_path(&mut rng);
                if free(self, &path) {
                    // For MEGA, a new file online with the size of the last
                    // one is a change that keeps the size (see above).
                    let last = self.last.get(&nfc(&path));
                    let last = last.map_or(0, |t| t.matches('+').count() + 1);
                    let mega = self.kind == Online::Mega && side == Side::There;
                    self.write(side, &path, if mega { last } else { 0 }, false);
                }
            }
            MovePlaceholder | DeletePlaceholder => {
                let all: Vec<String> = self.placeholders.keys().cloned().collect();
                if all.is_empty() {
                    return;
                }
                let from = all[rng.next() as usize % all.len()].clone();
                let file = self.on_disk(side, &format!("{from}.drivecraft"));
                if step.what == DeletePlaceholder {
                    self.log.push(format!("delete the placeholder of {from:?}"));
                    fs::remove_file(file).unwrap();
                    self.placeholders.remove(&from);
                    return;
                }
                let to = format!("{}/moved{}", parent(&from), rng.next() % 3);
                if free(self, &to) {
                    self.log
                        .push(format!("move the placeholder of {from:?} to {to:?}"));
                    fs::rename(file, self.d.here_path(&format!("{to}.drivecraft"))).unwrap();
                    let texts = self.placeholders.remove(&from).unwrap();
                    self.placeholders.insert(to, texts);
                }
            }
            _ => {
                if files.is_empty() {
                    return;
                }
                let (path, text) = files[rng.next() as usize % files.len()].clone();
                let disk = self.on_disk(side, &path);
                // The write keeps the Unicode form of the name.
                let name = |d: &Drive| -> String {
                    let root = match side {
                        Side::Here => d.here_path(""),
                        Side::There => d.online_path(""),
                    };
                    let rel = disk.strip_prefix(root).unwrap();
                    rel.to_str().unwrap().replace('\\', "/")
                };
                let pluses = text.matches('+').count();
                match step.what {
                    Change(_) => {
                        let name = name(&self.d);
                        self.write(side, &name, pluses + 1, false);
                    }
                    SameSize(Side::There) if self.kind == Online::Mega => {}
                    SameSize(_) => {
                        let name = name(&self.d);
                        self.write(side, &name, pluses, false);
                    }
                    Older(_) => {
                        let name = name(&self.d);
                        self.write(side, &name, pluses + 1, true);
                    }
                    Delete(_) => {
                        self.log.push(format!("{side:?}: delete {path:?}"));
                        fs::remove_file(disk).unwrap();
                    }
                    Rename(_) | LetterCase(_) => {
                        let to = if step.what == Rename(side) {
                            new_path(&mut rng)
                        } else {
                            let (dir, file) = path.rsplit_once('/').unwrap();
                            format!("{dir}/{}", swap_case(file))
                        };
                        let same_file = nfc(&to).to_lowercase() == path.to_lowercase();
                        // For MEGA, another file with the size of the last one at
                        // this path is a change that keeps the size (see above).
                        let last = self
                            .last
                            .iter()
                            .find(|(p, _)| p.to_lowercase() == nfc(&to).to_lowercase());
                        let unseen = self.kind == Online::Mega
                            && side == Side::There
                            && !same_file
                            && last.is_some_and(|(_, last)| last.len() == text.len());
                        if to != path
                            && !unseen
                            && (free(self, &to) || same_file && !cfg!(target_os = "linux"))
                        {
                            self.log
                                .push(format!("{side:?}: rename {path:?} to {to:?}"));
                            let to = match side {
                                Side::Here => self.d.here_path(&to),
                                Side::There => self.d.online_path(&to),
                            };
                            fs::create_dir_all(to.parent().unwrap()).unwrap();
                            fs::rename(disk, to).unwrap();
                        }
                    }
                    _ => unreachable!(),
                }
            }
        }
    }

    /// The placeholders that stand for a file.
    fn file_placeholders(&self) -> Vec<String> {
        let mut out: Vec<String> = self.placeholders.keys().cloned().collect();
        out.retain(|p| self.last.contains_key(p));
        out
    }

    /// Rule 1: the texts that must be on at least one side after the sync.
    fn must_survive(&self) -> BTreeSet<String> {
        let (here, online) = (self.files(Side::Here), self.files(Side::There));
        let closed = |path: &str| {
            path.match_indices('/')
                .any(|(i, _)| self.placeholders.contains_key(&path[..i]))
        };
        let mut out = BTreeSet::new();
        // A placeholder that moved: its content is at the new path, unless
        // the user replaced or deleted the file online at the same time.
        for (path, texts) in &self.placeholders {
            let known = |t: &String| {
                self.last
                    .iter()
                    .any(|(p, text)| text == t && (p == path || p.starts_with(&format!("{path}/"))))
            };
            let is_online = |t: &String| online.values().any(|text| text == t);
            let moved = texts.iter().filter(|t| !known(t) && is_online(t));
            out.extend(moved.cloned());
        }
        // This computer did not change the files that are only online.
        let mut here = here;
        for (path, text) in &self.last {
            if self.keep(path) == Keep::Off || self.placeholders.contains_key(path) || closed(path)
            {
                here.insert(path.clone(), text.clone());
            }
        }
        // Without the letter case, `a.txt` and `A.txt` are one file.
        let fold = |files: &Files| -> Files {
            let sees_case = cfg!(target_os = "linux");
            files
                .iter()
                .map(|(p, t)| match sees_case {
                    true => (p.clone(), t.clone()),
                    false => (p.to_lowercase(), t.clone()),
                })
                .collect()
        };
        let (here, online, last) = (fold(&here), fold(&online), fold(&self.last));
        let paths: BTreeSet<&String> = here
            .keys()
            .chain(online.keys())
            .chain(last.keys())
            .collect();
        for path in paths {
            let (here, online, last) = (here.get(path), online.get(path), last.get(path));
            for now in [here, online] {
                if now != last {
                    out.extend(now.cloned()); // New on this side.
                }
            }
            if here == last && online == last {
                out.extend(last.cloned());
            }
        }
        // Linux: one side only got a new letter case, and the other side has a
        // new content, or deleted the file. It is one file with one history,
        // as on macOS and Windows, so the change of the content wins.
        for (renamed, edited) in [(&online, &here), (&here, &online)] {
            for (path, text) in renamed {
                let replaced = |old: &String| {
                    old != path
                        && old.to_lowercase() == path.to_lowercase()
                        && last.get(old) == Some(text)
                        && !edited.contains_key(path)
                        && !renamed.contains_key(old)
                        && edited.get(old) != Some(text)
                };
                if last.keys().any(replaced) {
                    out.remove(text);
                }
            }
        }
        out
    }

    /// The end of a round: a sync, or a change that makes one.
    fn sync(&mut self, step: Step) {
        let mut rng = Rng(step.n);
        let mut must = self.must_survive();
        let id = self.d.id();
        let folder = rng.pick(&["P", "Docs", "Off"]);
        let state = self.folders[folder];
        let mut synced = None;
        match step.what {
            What::FreeUp if state == Keep::OnDemand => {
                self.log.push(format!("keep {folder:?} only online"));
                synced = Some(self.d.sync_after(Cmd::FreeUp(id, folder.into())));
            }
            What::FolderOn if state != Keep::On => {
                self.log.push(format!("{folder:?}: {state:?} to On"));
                let cmd = Cmd::SetKeep(id, folder.into(), true);
                self.folders.insert(folder, Keep::On);
                if state == Keep::Off {
                    synced = Some(self.d.sync_after(cmd));
                } else {
                    self.d.send(cmd);
                }
            }
            What::FullResync if !self.resync_loses() => {
                self.log.push("full resync".into());
                synced = Some(self.d.sync_after(Cmd::Resync(id)));
            }
            What::FolderOnDemand if state != Keep::OnDemand => {
                self.log.push(format!("{folder:?}: {state:?} to On demand"));
                self.folders.insert(folder, Keep::OnDemand);
                synced = Some(self.d.sync_after(Cmd::SetOnlineOnly(id, folder.into())));
            }
            What::FolderOff if state != Keep::Off => {
                self.log.push(format!("{folder:?}: {state:?} to Off"));
                self.folders.insert(folder, Keep::Off);
                synced = Some(self.d.sync_after(Cmd::SetKeep(id, folder.into(), false)));
            }
            _ => {}
        }
        self.log.push("sync".into());
        let synced = synced.unwrap_or_else(|| self.d.sync());
        self.check_survivors(&must);
        assert!(synced.ok, "rule 4: the sync failed: {:?}", synced.errors());
        // The question about deleted files.
        let asked = self.d.pending_deletes();
        if !asked.is_empty() {
            let delete = rng.next().is_multiple_of(2);
            self.log.push(format!("delete {asked:?} online: {delete}"));
            if delete {
                // The user confirmed it for all content of a folder.
                for (path, text) in self.d.online() {
                    if asked.iter().any(|a| path.starts_with(&format!("{a}/"))) {
                        must.remove(&text);
                    }
                }
            }
            self.d.answer(asked, delete);
            self.check_survivors(&must);
        }
        self.check_sides();
        // Rule 3.
        let before = (self.d.here(), self.d.placeholders(), self.d.online());
        let again = self.d.sync();
        assert!(
            again.ok,
            "rule 4: the next sync failed: {:?}",
            again.errors()
        );
        let after = (self.d.here(), self.d.placeholders(), self.d.online());
        assert_eq!(after, before, "rule 3: one more sync changed files");
        self.record();
    }

    fn check_survivors(&self, must: &BTreeSet<String>) {
        let mut found: BTreeSet<String> = self.d.here().into_values().collect();
        found.extend(self.d.online().into_values());
        let lost: Vec<_> = must.difference(&found).collect();
        assert!(lost.is_empty(), "rule 1: this content is gone: {lost:?}");
    }

    /// Rule 2.
    fn check_sides(&self) {
        let (here, online) = (self.d.here(), self.d.online());
        let placeholders = self.d.placeholders();
        for (path, text) in &here {
            assert_eq!(online.get(path), Some(text), "rule 2: {path} online");
        }
        for path in online.keys() {
            let real = here.contains_key(path);
            let count = placeholders
                .iter()
                .filter(|p| *p == path || path.starts_with(&format!("{p}/")))
                .count();
            let wanted = match self.keep(path) {
                Keep::Off => (false, 0),
                Keep::On => (true, 0),
                Keep::OnDemand => (real, usize::from(!real)),
            };
            assert_eq!((real, count), wanted, "rule 2: {path} on this computer");
        }
        for p in &placeholders {
            let stands = |path: &String| path == p || path.starts_with(&format!("{p}/"));
            // An empty folder online has a placeholder too.
            assert!(
                online.keys().any(stands) || self.on_disk(Side::There, p).is_dir(),
                "rule 2: the placeholder of {p} stands for nothing"
            );
        }
    }

    /// Records both sides after a sync, for the next round.
    fn record(&mut self) {
        self.last = self.files(Side::There);
        self.placeholders = self
            .d
            .placeholders()
            .into_iter()
            .filter(|p| !p.contains("/keep"))
            .map(|p| {
                let inside = format!("{p}/");
                let texts = self
                    .last
                    .iter()
                    .filter(|(path, _)| **path == p || path.starts_with(&inside))
                    .map(|(_, text)| text.clone())
                    .collect();
                (p, texts)
            })
            .collect();
    }
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

fn swap_case(name: &str) -> String {
    let mut chars = name.chars();
    let first = chars.next().unwrap();
    let first: String = if first.is_uppercase() {
        first.to_lowercase().collect()
    } else {
        first.to_uppercase().collect()
    };
    first + chars.as_str()
}

/// Runs the steps. Returns the failure and the steps with their real names.
fn run(kind: Online, steps: &[Step]) -> Result<(), (String, Vec<String>)> {
    let mut state = State::start(kind);
    let result = catch_unwind(AssertUnwindSafe(|| {
        for step in steps {
            use What::*;
            match step.what {
                Sync | FullResync | FreeUp | FolderOn | FolderOnDemand | FolderOff => {
                    state.sync(*step)
                }
                _ => state.change(*step),
            }
        }
    }));
    result.map_err(|e| {
        let text = e
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
            .unwrap_or_default();
        (text, std::mem::take(&mut state.log))
    })
}

/// Removes steps while the same rule still fails. Each round tries to remove
/// each step, all at the same time. It stops after `SHORTEN_TIME`: then the
/// list is perhaps not the shortest one.
fn shorten(kind: Online, steps: &[Step], rule: &str) -> Vec<Step> {
    let mut steps = steps.to_vec();
    let start = Instant::now();
    while start.elapsed() < SHORTEN_TIME {
        let fewer = std::thread::scope(|scope| {
            let tries: Vec<_> = (0..steps.len())
                .map(|i| {
                    let mut fewer = steps.clone();
                    fewer.remove(i);
                    scope.spawn(move || match run(kind, &fewer) {
                        Err((e, _)) if e.contains(rule) => Some(fewer),
                        _ => None,
                    })
                })
                .collect();
            // All threads end before the next round starts.
            let done: Vec<_> = tries.into_iter().map(|t| t.join().unwrap()).collect();
            done.into_iter().flatten().next()
        });
        match fewer {
            Some(fewer) => steps = fewer,
            None => break,
        }
    }
    steps
}

#[test]
fn random_changes_keep_the_rules() {
    let seeds: Vec<u64> = match std::env::var("DRIVECRAFT_SYNC_SEEDS") {
        Ok(range) => {
            let (from, to) = range.split_once("..").expect("for example 1000..2000");
            (from.parse().unwrap()..to.parse().unwrap()).collect()
        }
        Err(_) => FIXED_SEEDS.collect(),
    };
    let next = AtomicU64::new(0);
    let failures = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..WORKERS {
            scope.spawn(|| {
                while let Some(&seed) = seeds.get(next.fetch_add(1, Ordering::Relaxed) as usize) {
                    let (kind, steps) = steps(seed);
                    if let Err((error, log)) = run(kind, &steps) {
                        failures
                            .lock()
                            .unwrap()
                            .push((seed, kind, steps, error, log));
                    }
                }
            });
        }
    });
    let mut failures = failures.into_inner().unwrap();
    failures.sort_by_key(|f| f.0);
    let mut report = String::new();
    for (i, (seed, kind, steps, error, log)) in failures.iter().enumerate() {
        // A short list for the first failures only: each try is a full run.
        let short = (i < 3).then(|| {
            let rule = error.find("rule ").map_or("", |at| &error[at..at + 6]);
            run(*kind, &shorten(*kind, steps, rule)).err()
        });
        let (error, log) = short.flatten().unwrap_or((error.clone(), log.clone()));
        report += &format!(
            "\nseed {seed} ({kind:?}): {error}\n  {}\n",
            log.join("\n  ")
        );
    }
    assert!(
        failures.is_empty(),
        "{} of {} seeds failed\n{report}",
        failures.len(),
        seeds.len()
    );
    println!("{} seeds passed", seeds.len());
}
