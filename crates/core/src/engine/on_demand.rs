//! The sync of the folders on demand, without bisync.
//!
//! 1. `start_on_demand` does online what the user did to placeholders
//!    (moves), lists each open folder online, then reads the local folder.
//! 2. `reconcile::decide` gives one action for each file.
//! 3. The limits for deletes and for many changes check the full plan. They
//!    can hold files back until the user answers.
//! 4. The actions that need the provider run as jobs (`transfers`), a few at
//!    a time, while the engine still handles commands (`poll_on_demand`).
//! 5. The state file gets the last versions of a file only after its action
//!    succeeded. So a crash loses nothing: the next sync compares again.
//!
//! Then bisync syncs the other folders (`Engine::start_bisync`).

use std::collections::VecDeque;

use super::transfers::{self, Job, Outcome, Work, Worker};
use super::*;
use crate::ondemand::{LastFile, LocalEntry, Lookup, SUFFIX, Stamp};
use crate::reconcile::Side;

/// The jobs that run at the same time. rclone itself runs 4 transfers.
const JOBS: usize = 4;
/// The time between two writes of the state file while jobs run. A crash
/// between them loses nothing.
const SAVE_INTERVAL: Duration = Duration::from_secs(2);

/// The part of a sync that DriveCraft does itself.
pub(super) struct OnDemandRun {
    queue: VecDeque<Job>,
    worker: Arc<Worker>,
    running: usize,
    done_tx: Sender<(Job, Outcome)>,
    done: Receiver<(Job, Outcome)>,
    /// The results that are not in the state file yet.
    outcomes: Vec<Outcome>,
    saved: Instant,
    shown: Instant,
    /// The names that a conflict copy must not take (`fold`).
    taken: HashSet<String>,
}

impl Drop for OnDemandRun {
    fn drop(&mut self) {
        self.worker.stop.store(true, Ordering::Relaxed);
    }
}

/// A file in the plan.
struct Planned {
    /// The path with the name of the provider, or the name on the disk for a
    /// file that is only here.
    path: String,
    here: Option<String>,
    /// The name of the placeholder here, without the suffix.
    placeholder: Option<String>,
    /// The name online, when it differs from `path` (a new letter case).
    old_name: Option<String>,
    /// The path in the state until now.
    known: Option<String>,
    stamp: Option<Stamp>,
    online: Option<SizeTime>,
    was_here: bool,
    action: Action,
}

/// What a listing of a folder on demand gives.
enum Folder {
    Listed(Vec<Listed>),
    /// The folder is not online any more, or not yet.
    Gone,
}

#[derive(Default)]
struct Plan {
    files: Vec<Planned>,
    /// The folders that get one placeholder.
    close: Vec<String>,
    /// The folders whose content syncs.
    open: Vec<String>,
    /// The known folders that are not online any more.
    gone: Vec<String>,
    /// The answers that are of no use any more (`Account::pending_deletes`).
    answered: BTreeSet<String>,
    taken: HashSet<String>,
}

impl Engine {
    /// Syncs the folders on demand up to the jobs that need the provider.
    /// With `resync`, nothing counts as deleted. With `new_folder`,
    /// DriveCraft just made the account folder.
    pub(super) fn start_on_demand(
        &mut self,
        a: &Account,
        resync: bool,
        new_folder: bool,
    ) -> Result<()> {
        let file = OnDemand::file(&a.id);
        let mut state = self.load_on_demand(a)?;
        let roots = a.ondemand_roots();
        state.keep_roots(&roots);
        // The user deleted nothing in a folder that is missing. This is saved
        // before the folder comes back: then the folder is only empty.
        let missing: BTreeSet<String> = roots
            .iter()
            .filter(|root| {
                new_folder
                    || (!root.is_empty()
                        && ondemand::local_kind(&a.local_dir, root) != Local::Folder)
            })
            .cloned()
            .collect();
        if !missing.is_empty() {
            state.keep_online(&missing);
        }
        state.save(&file)?;
        let found = state.detect(&a.local_dir, &roots);
        let (deleted, moved): (Vec<Found>, Vec<Found>) = found
            .into_iter()
            .partition(|f| matches!(f, Found::Deleted { .. }));
        if !moved.is_empty() {
            for f in moved {
                match f {
                    Found::Moved { from, to, folder } => {
                        self.move_online(a, &mut state, &from, &to, folder)
                    }
                    Found::Unsuffixed { from, to } => self.unsuffixed(a, &mut state, &from, &to),
                    Found::Deleted { .. } => {}
                }
            }
            state.save(&file)?;
        }
        let deleted: HashMap<String, (String, bool)> = deleted
            .into_iter()
            .filter_map(|f| match f {
                Found::Deleted { path, folder } if !resync => Some((nfc(&path), (path, folder))),
                _ => None,
            })
            .collect();
        for root in &a.online_only {
            if ondemand::local_kind(&a.local_dir, root) == Local::Missing {
                fs::create_dir_all(a.local_dir.join(root))?;
            }
        }
        let mut plan = self.plan_on_demand(a, &state, &deleted, resync);
        self.hold_back(a, &mut plan, &deleted);
        let jobs = self.apply_plan(a, &mut state, plan)?;
        self.queue_jobs(a, jobs);
        Ok(())
    }

    pub(super) fn load_on_demand(&self, a: &Account) -> Result<OnDemand> {
        OnDemand::load(&OnDemand::file(&a.id))
            .with_context(|| t("cannot read the list of the files that are only online"))
    }

    /// Compares each open folder with its online listing. It changes nothing.
    fn plan_on_demand(
        &mut self,
        a: &Account,
        state: &OnDemand,
        deleted: &HashMap<String, (String, bool)>,
        resync: bool,
    ) -> Plan {
        let look = Lookup::new(state);
        let waiting: HashSet<String> = a.pending_deletes.iter().map(|p| nfc(p)).collect();
        let downloading: HashSet<String> = self
            .downloads
            .iter()
            .filter(|d| d.account == a.id)
            .map(|d| nfc(&d.path))
            .collect();
        let provider = abilities(a);
        let keys =
            |set: &BTreeSet<String>| -> HashSet<String> { set.iter().map(|p| nfc(p)).collect() };
        let (closed, open) = (keys(&state.closed_folders), keys(&state.open_folders));
        // The known files and folders in each folder.
        let mut children: HashMap<String, (Vec<&String>, Vec<&String>)> = HashMap::new();
        let folder_of = |p: &str| nfc(ondemand::parent(p));
        for path in state.files.keys().chain(&state.online_files) {
            children.entry(folder_of(path)).or_default().0.push(path);
        }
        for path in state.closed_folders.iter().chain(&state.open_folders) {
            children.entry(folder_of(path)).or_default().1.push(path);
        }
        let roots = a.ondemand_roots();
        let mut plan = Plan::default();
        // The folder, and true when it is not online.
        let mut queue: VecDeque<(String, bool)> =
            roots.iter().map(|r| (r.clone(), false)).collect();
        while let Some((folder, gone)) = queue.pop_front() {
            let listed = if gone {
                Ok(Folder::Gone)
            } else {
                self.list_folder(a, &folder)
            };
            // The local files after the online request, not before it.
            let local = listed
                .and_then(|listed| Ok((listed, ondemand::local_entries(&a.local_dir, &folder)?)));
            let (listed, local) = match local {
                Ok((listed, Some(local))) => (listed, local),
                // Deleted since the start: the next sync handles it.
                Ok((_, None)) => continue,
                Err(e) => {
                    self.on_demand_error(tf(
                        "Cannot read the folder \"{folder}\", so DriveCraft changes nothing in it: {error}",
                        &[("folder", &folder), ("error", &format!("{e:#}"))],
                    ));
                    continue;
                }
            };
            let listed = match listed {
                Folder::Listed(listed) => listed,
                Folder::Gone => {
                    if open.contains(&nfc(&folder)) && !roots.contains(&folder) {
                        plan.gone.push(folder.clone());
                    }
                    Vec::new()
                }
            };
            let (local, bad): (Vec<LocalEntry>, Vec<LocalEntry>) =
                local.into_iter().partition(|e| e.can_sync);
            for e in bad {
                self.on_demand_error(tf(
                    "Cannot sync \"{file}\": {error}",
                    &[
                        ("file", &format!("{folder}/{}", e.name)),
                        (
                            "error",
                            t("rename it: the name has a character that cannot sync"),
                        ),
                    ],
                ));
            }
            let path = |name: &str| match folder.as_str() {
                "" => name.to_string(),
                folder => format!("{folder}/{name}"),
            };
            for name in listed
                .iter()
                .map(|e| e.name.as_str())
                .chain(local.iter().map(|e| e.name.trim_end_matches(SUFFIX)))
            {
                plan.taken.insert(fold(&path(name)));
            }
            let (dirs, files): (Vec<Listed>, Vec<Listed>) = listed
                .into_iter()
                // A name with a separator, a placeholder online, or a system
                // file does not sync.
                .filter(|e| {
                    !e.name.contains('/')
                        && !e.name.ends_with(SUFFIX)
                        && !(ondemand::is_unfinished_upload(&e.name)
                            && !state.files.contains_key(&nfc(&path(&e.name)))
                            && !local.iter().any(|l| nfc(&l.name) == nfc(&e.name)))
                        && !crate::snapshot::is_junk(&e.name)
                        && is_safe_relative(&path(&e.name))
                })
                .partition(|e| e.is_dir);

            let (known_files, known_folders) = children.remove(&nfc(&folder)).unwrap_or_default();

            // ----- the folders in this folder -----
            let mut online_dirs: HashSet<String> = HashSet::new();
            let mut placeholders: Vec<&LocalEntry> = Vec::new();
            for e in &local {
                if e.kind == Local::Placeholder {
                    placeholders.push(e);
                }
            }
            let has_placeholder = |name: &str| {
                let wanted = nfc(&format!("{name}{SUFFIX}"));
                placeholders.iter().any(|e| nfc(&e.name) == wanted)
            };
            if !folder.is_empty() {
                for dir in &dirs {
                    let path = path(&dir.name);
                    let key = nfc(&path);
                    let here = ondemand::local_kind(&a.local_dir, &path);
                    online_dirs.insert(key.clone());
                    // The disk can ignore the letter case.
                    if here == Local::Folder {
                        online_dirs.extend(
                            local
                                .iter()
                                .filter(|e| {
                                    e.kind == Local::Folder && fold(&e.name) == fold(&dir.name)
                                })
                                .filter(|e| {
                                    let other = format!("{folder}/{}", e.name);
                                    nfc(&other) == key
                                        || ondemand::file_id(&a.local_dir, &other)
                                            == ondemand::file_id(&a.local_dir, &path)
                                })
                                .map(|e| nfc(&format!("{folder}/{}", e.name))),
                        );
                    }
                    if waiting.contains(&key) || deleted.get(&key).is_some_and(|d| d.1) {
                        if here != Local::Folder && !has_placeholder(&dir.name) {
                            continue; // It waits for the answer.
                        }
                        plan.answered.insert(key.clone());
                    }
                    match here {
                        Local::Folder => {
                            plan.open.push(path.clone());
                            queue.push_back((path, false));
                        }
                        Local::Missing => {
                            if !has_placeholder(&dir.name) || !closed.contains(&key) {
                                plan.close.push(path);
                            }
                        }
                        _ => self.on_demand_error(tf(
                            "Cannot sync \"{file}\": {error}",
                            &[
                                ("file", &path),
                                ("error", t("online it is a folder, but here it is a file")),
                            ],
                        )),
                    }
                }
                for e in local.iter().filter(|e| e.kind == Local::Folder) {
                    let path = path(&e.name);
                    if !online_dirs.contains(&nfc(&path)) {
                        if waiting.contains(&nfc(&path)) {
                            plan.answered.insert(nfc(&path));
                        }
                        queue.push_back((path, true));
                    }
                }
                // The known folders that are on no side, or that have only a
                // placeholder here.
                for known in &known_folders {
                    let key = nfc(known);
                    if !online_dirs.contains(&key)
                        && ondemand::local_kind(&a.local_dir, known) != Local::Folder
                    {
                        plan.answered.insert(key);
                        plan.gone.push(known.to_string());
                    }
                }
            }

            // ----- the files in this folder -----
            let real: Vec<&LocalEntry> = local
                .iter()
                .filter(|e| match e.kind {
                    Local::File | Local::Other => !e.name.ends_with(SUFFIX),
                    _ => false,
                })
                .collect();
            for e in local.iter().filter(|e| ondemand::is_partial(&e.name)) {
                // A download that a stop left.
                let name = e.name[1..]
                    .trim_end_matches(SUFFIX)
                    .trim_end_matches(".partial");
                if !downloading.contains(&nfc(&path(name))) {
                    ondemand::remove_partial(&a.local_dir, &path(name));
                }
            }
            let online_names: Vec<&str> = files.iter().map(|e| e.name.as_str()).collect();
            let here_names: Vec<&str> = real
                .iter()
                .map(|e| e.name.as_str())
                .chain(
                    placeholders
                        .iter()
                        .map(|e| e.name.strip_suffix(SUFFIX).unwrap_or(&e.name)),
                )
                .collect();
            let keys = Keys::new(&here_names, &online_names);
            let mut all: BTreeMap<String, [Option<usize>; 3]> = BTreeMap::new();
            for (i, name) in here_names.iter().enumerate() {
                let slot = usize::from(i >= real.len());
                let index = if slot == 0 { i } else { i - real.len() };
                all.entry(keys.of(name)).or_default()[slot] = Some(index);
            }
            for (i, name) in online_names.iter().enumerate() {
                all.entry(keys.of(name)).or_default()[2] = Some(i);
            }
            // The known files that are on no side any more.
            let names: HashSet<String> = here_names
                .iter()
                .chain(&online_names)
                .map(|n| nfc(&path(n)))
                .collect();
            // A new letter case: nothing has the old name now, and the old
            // folder is this one.
            let renamed = |old: &str| {
                let parent = ondemand::parent(old);
                !names.contains(old)
                    && (nfc(parent) == nfc(&folder)
                        || ondemand::file_id(&a.local_dir, parent)
                            .is_some_and(|id| ondemand::file_id(&a.local_dir, &folder) == Some(id)))
            };
            let present: HashSet<&String> = here_names
                .iter()
                .chain(&online_names)
                .filter_map(|n| look.known(&path(n), renamed))
                .collect();
            for known in known_files {
                let key = nfc(known);
                if !present.contains(&key) && !names.contains(&key) {
                    plan.answered.insert(nfc(known));
                    plan.files.push(Planned {
                        path: known.clone(),
                        here: None,
                        placeholder: None,
                        old_name: None,
                        known: Some(nfc(known)),
                        stamp: None,
                        online: None,
                        was_here: false,
                        action: Action::Forget,
                    });
                }
            }
            for [real_at, placeholder, online_at] in all.into_values() {
                let real = real_at.map(|i| real[i]);
                let placeholder = placeholder.map(|i| {
                    let name = &placeholders[i].name;
                    path(name.strip_suffix(SUFFIX).unwrap_or(name))
                });
                let online = online_at.map(|i| &files[i]);
                let here_path = real.map(|e| path(&e.name)).or_else(|| placeholder.clone());
                let online_path = online.map(|e| path(&e.name));
                let Some(main) = online_path.clone().or_else(|| here_path.clone()) else {
                    continue;
                };
                // A placeholder of a folder: handled above.
                if real.is_none() && online.is_none() && closed.contains(&nfc(&main)) {
                    continue;
                }
                if online.is_none() && online_dirs.contains(&nfc(&main)) {
                    continue;
                }
                if downloading.contains(&nfc(&main)) {
                    continue;
                }
                let known = here_path
                    .iter()
                    .chain(&online_path)
                    .find_map(|p| look.known(p, |_| false))
                    .or_else(|| look.known(&main, renamed))
                    .cloned();
                let key = known.clone().unwrap_or_else(|| nfc(&main));
                let last = look.last(
                    &key,
                    placeholder.is_some(),
                    deleted.get(&key).is_some_and(|d| !d.1),
                    real.is_some(),
                );
                let here = match (real, &placeholder) {
                    (Some(e), _) => e
                        .stamp
                        .and_then(|s| s.version())
                        .map_or(Here::Unknown, Here::File),
                    (None, Some(_)) => Here::Placeholder,
                    (None, None) => Here::Missing,
                };
                let version = online.map(|e| {
                    // A file without a size can only have a placeholder.
                    e.version.unwrap_or((u64::MAX, jiff::Timestamp::UNIX_EPOCH))
                });
                let mut action = reconcile::decide(here, version, last, provider);
                if online.is_some_and(|e| e.version.is_none())
                    && !matches!(
                        action,
                        Action::Nothing | Action::Record | Action::MakePlaceholder
                    )
                {
                    action = Action::Nothing;
                }
                // A resync deletes nothing: the files come back.
                if resync {
                    action = match action {
                        Action::DeleteOnline => Action::MakePlaceholder,
                        Action::DeleteHere => Action::Upload,
                        action => action,
                    };
                }
                if waiting.contains(&key) {
                    let unchanged = version
                        .zip(last.online)
                        .is_some_and(|(now, last)| !reconcile::changed_online(now, last, provider));
                    if here == Here::Missing && unchanged {
                        continue; // It waits for the answer.
                    }
                    plan.answered.insert(key.clone());
                }
                // A new letter case: the side that did not change follows.
                let mut old_name = None;
                let mut path = main;
                if real.is_some()
                    && let (Some(here), Some(online)) = (&here_path, &online_path)
                    && nfc(here) != nfc(online)
                    && known.as_ref().is_some_and(|k| *k == nfc(online))
                {
                    old_name = Some(online.clone());
                    path = here.clone();
                }
                plan.files.push(Planned {
                    path,
                    here: real.map(|_| here_path.unwrap_or_default()),
                    placeholder,
                    old_name,
                    known,
                    stamp: real.and_then(|e| e.stamp),
                    online: version,
                    was_here: matches!(last.here, Some(LastHere::File(_))),
                    action,
                });
            }
        }
        plan
    }

    /// Lists a folder online. An error can mean that the folder is not
    /// online: only the listing of its parent folder tells it.
    fn list_folder(&self, a: &Account, folder: &str) -> Result<Folder> {
        let error = match self.list_entries(a, folder) {
            Ok(listed) => return Ok(Folder::Listed(listed)),
            Err(e) => e,
        };
        let parent = ondemand::parent(folder);
        if folder.is_empty() {
            return Err(error);
        }
        match self.list_folder(a, parent) {
            Ok(Folder::Listed(listed)) => {
                let name = folder.rsplit('/').next().unwrap_or(folder);
                match listed
                    .iter()
                    .any(|e| e.is_dir && fold(&e.name) == fold(name))
                {
                    true => Err(error),
                    false => Ok(Folder::Gone),
                }
            }
            Ok(Folder::Gone) => Ok(Folder::Gone),
            Err(_) => Err(error),
        }
    }

    /// The limits for the full plan: DriveCraft asks before it deletes online
    /// (`Account::pending_deletes`), and before it changes most of the files
    /// (`Account::pending_changes`). The other files sync.
    fn hold_back(
        &mut self,
        a: &Account,
        plan: &mut Plan,
        deleted: &HashMap<String, (String, bool)>,
    ) {
        // ----- files that the provider or a rule keeps out -----
        let download_blocked = self.settings.download_blocked_files;
        let blocked = a.blocked_files.iter().filter(|_| !download_blocked);
        let skipped: HashSet<String> = a
            .skipped_files
            .iter()
            .chain(blocked)
            .map(|p| nfc(p))
            .collect();
        let mut refused = BTreeSet::new();
        for f in &mut plan.files {
            let content = matches!(
                f.action,
                Action::Upload
                    | Action::Download
                    | Action::DeleteHere
                    | Action::DeleteOnline
                    | Action::CompareContent { .. }
                    | Action::KeepBoth { .. }
            );
            if content && skipped.contains(&nfc(&f.path)) {
                f.action = Action::Nothing;
            }
            let downloads = matches!(
                f.action,
                Action::Download | Action::CompareContent { .. } | Action::KeepBoth { .. }
            );
            if a.provider != "koofr" || !downloads {
                continue;
            }
            // Without the online content, no version may replace the other.
            match self.download_refused(a, &f.path) {
                Ok(false) => {}
                Ok(true) => {
                    f.action = Action::Nothing;
                    refused.insert(f.path.clone());
                }
                Err(e) => {
                    f.action = Action::Nothing;
                    self.on_demand_error(tf(
                        "Cannot sync \"{file}\": {error}",
                        &[("file", &f.path), ("error", &format!("{e:#}"))],
                    ));
                }
            }
        }
        for path in refused.difference(&a.no_download) {
            self.log(Some(&a.id), no_download_message(path, true));
        }

        // ----- deletes online -----
        let folders: BTreeSet<String> = deleted
            .iter()
            .filter(|(key, (_, folder))| *folder && !plan.answered.contains(*key))
            .map(|(_, (path, _))| path.clone())
            .collect();
        let mut pending: BTreeSet<String> = a
            .pending_deletes
            .iter()
            .filter(|p| !plan.answered.contains(&nfc(p)))
            .cloned()
            .collect();
        let files = plan
            .files
            .iter()
            .filter(|f| f.action == Action::DeleteOnline);
        let files: Vec<String> = files.map(|f| f.path.clone()).collect();
        let backend = crate::providers::provider(&a.provider).map_or("", |p| p.backend);
        let ask = !ondemand::has_online_trash(backend)
            || !pending.is_empty()
            || files.len() + folders.len() > DELETE_LIMIT
            || !folders.is_empty();
        if ask {
            let new: BTreeSet<String> = files
                .into_iter()
                .chain(folders)
                .filter(|p| !pending.contains(p))
                .collect();
            if !new.is_empty() {
                self.log(
                    Some(&a.id),
                    tn(
                        new.len(),
                        "You deleted {n} item. DriveCraft asks before it deletes it online.",
                        "You deleted {n} items. DriveCraft asks before it deletes them online.",
                    ),
                );
            }
            pending.extend(new);
            plan.files.retain(|f| f.action != Action::DeleteOnline);
        }

        // ----- many changes -----
        let replaces = |f: &Planned| {
            f.was_here
                && match f.action {
                    Action::DeleteHere | Action::DeleteOnline | Action::Download => true,
                    Action::Upload => f.online.is_some(),
                    _ => false,
                }
        };
        let changes: BTreeSet<String> = plan
            .files
            .iter()
            .filter(|f| replaces(f))
            .map(|f| f.path.clone())
            .collect();
        let downloaded = plan.files.iter().filter(|f| f.was_here).count();
        let approved = self
            .runtimes
            .get_mut(&a.id)
            .map(|r| std::mem::take(&mut r.approved_changes))
            .unwrap_or_default();
        let many = changes.len() > DELETE_LIMIT
            && changes.len() * 2 > downloaded
            && !changes.is_subset(&approved);
        let held = if many { changes } else { BTreeSet::new() };
        if many {
            plan.files.retain(|f| !replaces(f));
            if held != a.pending_changes {
                self.log(
                    Some(&a.id),
                    tn(
                        held.len(),
                        "{n} file changed at the same time. DriveCraft asks before it syncs it.",
                        "{n} files changed at the same time. DriveCraft asks before it syncs them.",
                    ),
                );
            }
        }

        let Some(account) = self.settings.account_mut(&a.id) else {
            return;
        };
        let mut no_download = refused;
        no_download.extend(
            a.no_download
                .iter()
                .filter(|p| !a.is_on_demand_file(p))
                .cloned(),
        );
        if account.pending_deletes != pending
            || account.pending_changes != held
            || account.no_download != no_download
        {
            account.pending_deletes = pending;
            account.pending_changes = held;
            account.no_download = no_download;
            self.save();
        }
    }

    /// Does the actions that need no request, and saves the state. Returns
    /// the jobs for the other ones.
    fn apply_plan(&mut self, a: &Account, state: &mut OnDemand, plan: Plan) -> Result<Vec<Job>> {
        let file = OnDemand::file(&a.id);
        let dir = &a.local_dir;
        let mut failed: Vec<(String, std::io::Error)> = Vec::new();
        let mut attempt = |path: &str, result: std::io::Result<()>| match result {
            Ok(()) => true,
            Err(e) => {
                failed.push((path.to_string(), e));
                false
            }
        };
        let mut jobs = Vec::new();
        let mut trash = Vec::new();
        // What goes comes first: after a new letter case of a name, the old
        // and the new placeholder are one file on macOS and Windows.
        for f in &plan.files {
            let old = match (&f.placeholder, f.action) {
                (Some(p), Action::RemovePlaceholder | Action::Forget) => p,
                // A real file is here too, or the name online changed.
                (Some(p), _) if f.here.is_some() || nfc(p) != nfc(&f.path) => p,
                _ => continue,
            };
            attempt(old, ondemand::remove_placeholder(dir, old));
        }
        for path in &plan.gone {
            if attempt(path, ondemand::remove_placeholder(dir, path))
                && ondemand::local_kind(dir, path) != Local::Folder
            {
                state.forget(path);
            }
        }
        for path in plan.close {
            if attempt(&path, ondemand::make_placeholder(dir, &path)) {
                state.forget(&path);
                state.closed_folders.insert(path);
            }
        }
        for path in plan.open {
            attempt(&path, ondemand::remove_placeholder(dir, &path));
            let key = nfc(&path);
            state.closed_folders.retain(|p| nfc(p) != key);
            if !state.is_open(&path) {
                state.open_folders.insert(path);
            }
        }
        let mut taken = plan.taken;
        for f in plan.files {
            let online_only = LastFile {
                here: None,
                online: f.online,
            };
            // The state has one entry for the file, with its new name.
            if let Some(known) = &f.known
                && *known != nfc(&f.path)
                && let Some(last) = state.files.get(known).copied()
            {
                state.remove_file(known);
                state.record(&f.path, last);
            }
            // The local name follows the name online.
            let mut here = f.here.clone().unwrap_or_else(|| f.path.clone());
            if f.online.is_some() && nfc(&here) != nfc(&f.path) {
                if !attempt(&here, ondemand::rename_here(dir, &here, &f.path)) {
                    continue;
                }
                here = f.path.clone();
            }
            let make = |work: Work| Job {
                path: f.path.clone(),
                here: here.clone(),
                rename: f.old_name.clone(),
                stamp: f.stamp,
                online: f.online,
                work,
                conflict: None,
                on_demand: true,
            };
            match f.action {
                Action::Nothing | Action::Record if f.old_name.is_some() => {
                    jobs.push(make(Work::Rename));
                }
                // The placeholder is there, with the right name.
                Action::Nothing
                    if f.placeholder
                        .as_ref()
                        .is_none_or(|p| nfc(p) == nfc(&f.path)) => {}
                Action::Nothing | Action::Record | Action::MakePlaceholder => {
                    if let Some(stamp) = f.stamp {
                        if f.action == Action::Record {
                            let last = LastFile {
                                here: stamp.version(),
                                online: f.online,
                            };
                            state.record(&f.path, last);
                        }
                    } else if attempt(&f.path, ondemand::make_placeholder(dir, &f.path)) {
                        state.record(&f.path, online_only);
                    }
                }
                Action::Forget | Action::RemovePlaceholder => {
                    if ondemand::local_kind(dir, &format!("{}{SUFFIX}", f.path)) == Local::Missing {
                        state.remove_file(&f.path);
                    }
                }
                Action::Upload => jobs.push(make(Work::Upload)),
                Action::Download => jobs.push(make(Work::Download)),
                Action::DeleteOnline => jobs.push(make(Work::DeleteOnline)),
                Action::DeleteHere => trash.extend(f.stamp.map(|stamp| (stamp, here))),
                Action::CompareContent { keeps_name } => {
                    jobs.push(make(Work::Compare { keeps_name }));
                }
                Action::KeepBoth { keeps_name } => {
                    let job = make(Work::Upload);
                    match keep_both(&file, dir, state, &mut taken, job, keeps_name) {
                        Ok(new) => jobs.extend(new),
                        Err(e) => {
                            attempt(&f.path, Err(std::io::Error::other(e)));
                        }
                    }
                }
                // A link or another special entry: it does not sync, and
                // nothing replaces it.
                Action::Stop(_) => {}
            }
        }
        for (path, e) in failed {
            self.on_demand_error(tf(
                "Cannot sync \"{file}\": {error}",
                &[("file", &path), ("error", &e.to_string())],
            ));
        }
        self.delete_here(a, state, trash);
        for path in plan.gone {
            // Only empty folders and placeholders go.
            let _ = ondemand::remove_placeholders_under(dir, &path);
            if ondemand::local_kind(dir, &path) == Local::Missing {
                state.forget(&path);
            }
        }
        state.record_ids(dir, &a.ondemand_roots());
        state.save(&file)?;
        if let Some(sync) = self.sync.as_mut() {
            sync.taken = taken;
        }
        Ok(jobs)
    }

    /// The files that are deleted online go to the Trash here.
    fn delete_here(&mut self, a: &Account, state: &mut OnDemand, files: Vec<(Stamp, String)>) {
        let mut changes = Vec::new();
        for (stamp, path) in files {
            if ondemand::stamp(&a.local_dir, &path) != Some(stamp) {
                continue; // It changed just now: the next sync uploads it.
            }
            match move_to_trash(&ondemand::disk_path(&a.local_dir, &path)) {
                Ok(()) => {
                    state.remove_file(&path);
                    changes.push(FileChange {
                        kind: ChangeKind::DeletedHere,
                        path,
                    });
                }
                Err(e) => self.on_demand_error(tf(
                    "Cannot move \"{file}\" to the Trash: {error}",
                    &[("file", &path), ("error", &format!("{e:#}"))],
                )),
            }
        }
        self.on_demand_changes(&a.id, changes);
    }

    /// Queues jobs in the sync that runs. `poll_on_demand` starts them.
    pub(super) fn queue_jobs(&mut self, a: &Account, jobs: Vec<Job>) {
        let client = self.rc.client();
        let Some(sync) = self.sync.as_mut() else {
            return;
        };
        if jobs.is_empty() {
            return;
        }
        let taken = std::mem::take(&mut sync.taken);
        let run = sync.on_demand.get_or_insert_with(|| {
            let (done_tx, done) = channel();
            OnDemandRun {
                queue: VecDeque::new(),
                worker: Arc::new(Worker {
                    client,
                    remote_fs: a.remote_fs(),
                    local_dir: a.local_dir.clone(),
                    provider: abilities(a),
                    group: format!("on-demand-{}-{}", a.id, crate::rclone::random_token()),
                    stop: Arc::new(AtomicBool::new(false)),
                }),
                running: 0,
                done_tx,
                done,
                outcomes: Vec::new(),
                saved: Instant::now(),
                shown: Instant::now() - Duration::from_secs(60),
                taken: HashSet::new(),
            }
        });
        run.taken.extend(taken);
        run.queue.extend(jobs);
    }

    /// Starts the next jobs and handles the ones that ended. Returns true
    /// when all of them ended.
    pub(super) fn poll_on_demand(&mut self) -> bool {
        let Some(sync) = self.sync.as_mut() else {
            return true;
        };
        let id = sync.account.clone();
        let Some(run) = sync.on_demand.as_mut() else {
            return true;
        };
        let mut ended = Vec::new();
        while let Ok(done) = run.done.try_recv() {
            run.running -= 1;
            ended.push(done);
        }
        while run.running < JOBS
            && let Some(job) = run.queue.pop_front()
        {
            run.running += 1;
            let (worker, done) = (run.worker.clone(), run.done_tx.clone());
            thread::spawn(move || {
                let outcome = worker.run(&job);
                let _ = done.send((job, outcome));
            });
        }
        let show = run.shown.elapsed() >= Duration::from_millis(500);
        if show {
            run.shown = Instant::now();
        }
        let group = run.worker.group.clone();
        for (job, outcome) in ended {
            self.job_ended(&id, job, outcome);
        }
        if show && let Ok(st) = self.rc.call("core/stats", json!({ "group": group })) {
            let remote = self
                .settings
                .account(&id)
                .map(Account::remote_fs)
                .unwrap_or_default();
            let (text, fraction, current) = progress(&st, &remote);
            self.emit.send(Event::SyncProgress {
                account: id.clone(),
                text,
                fraction,
                current,
            });
        }
        let Some(run) = self.sync.as_mut().and_then(|s| s.on_demand.as_mut()) else {
            return true;
        };
        let ended = run.running == 0 && run.queue.is_empty();
        let save = ended || run.saved.elapsed() >= SAVE_INTERVAL;
        if save && !run.outcomes.is_empty() {
            run.saved = Instant::now();
            let outcomes = std::mem::take(&mut run.outcomes);
            self.save_outcomes(&id, &outcomes);
        }
        if ended && let Some(sync) = self.sync.as_mut() {
            sync.on_demand = None;
        }
        ended
    }

    fn job_ended(&mut self, id: &str, job: Job, mut outcome: Outcome) {
        let Some(a) = self.settings.account(id).cloned() else {
            return;
        };
        if let Some(e) = outcome.error.take() {
            self.job_failed(&a, &job, &e);
        }
        if let Some(keeps_name) = outcome.different {
            // The same as for two versions with different sizes.
            let mut taken = std::mem::take(match self.on_demand_run() {
                Some(run) => &mut run.taken,
                None => return,
            });
            let path = job.path.clone();
            let jobs = self.load_on_demand(&a).and_then(|mut state| {
                keep_both(
                    &OnDemand::file(&a.id),
                    &a.local_dir,
                    &mut state,
                    &mut taken,
                    job,
                    keeps_name,
                )
            });
            if let Some(run) = self.on_demand_run() {
                run.taken = taken;
            }
            match jobs {
                Ok(jobs) => self.queue_jobs(&a, jobs),
                Err(e) => self.on_demand_error(tf(
                    "Cannot sync \"{file}\": {error}",
                    &[("file", &path), ("error", &format!("{e:#}"))],
                )),
            }
        } else if !job.on_demand {
            outcome.synced.clear();
        }
        for path in &outcome.gone {
            self.log(
                Some(id),
                tf("\"{file}\" is deleted online too.", &[("file", path)]),
            );
        }
        self.on_demand_changes(id, std::mem::take(&mut outcome.changes));
        if let Some(conflict) = outcome.conflict.take()
            && let Some(account) = self.settings.account_mut(id)
            && account.add_conflicts(&[conflict])
        {
            self.save();
        }
        if let Some(run) = self.on_demand_run() {
            run.outcomes.push(outcome);
        }
    }

    /// A file that the provider blocks stays out of the next syncs, and is no
    /// error. Each other error fails the sync at its end.
    fn job_failed(&mut self, a: &Account, job: &Job, error: &str) {
        let account = self.settings.accounts.iter_mut().find(|x| x.id == a.id);
        let message =
            account.and_then(|a| note_blocked(a, &mut self.refused_types, &job.path, error));
        match message {
            Some(message) => {
                self.save();
                self.log(Some(&a.id), message);
            }
            None if is_blocked(a, error) => {}
            None => self.on_demand_error(match transfer_limit_hint(error) {
                Some(hint) => tf("The sync stopped: {reason}", &[("reason", t(hint))]),
                None => tf(
                    "Cannot sync \"{file}\": {error}",
                    &[("file", &job.path), ("error", error)],
                ),
            }),
        }
    }

    fn on_demand_run(&mut self) -> Option<&mut OnDemandRun> {
        self.sync.as_mut()?.on_demand.as_mut()
    }

    /// Shows an error. The sync goes on, and fails at its end.
    fn on_demand_error(&mut self, message: String) {
        let Some(sync) = self.sync.as_mut() else {
            return;
        };
        let id = sync.account.clone();
        let new = sync.live_errors.insert(message.clone());
        sync.on_demand_error.get_or_insert(message.clone());
        if new {
            self.error(Some(&id), message);
        }
    }

    fn on_demand_changes(&mut self, id: &str, changes: Vec<FileChange>) {
        if changes.is_empty() {
            return;
        }
        if let Some(sync) = self.sync.as_mut() {
            sync.changed_count += changes.len();
        }
        self.emit.send(Event::FilesChanged {
            account: id.to_string(),
            changes,
        });
    }

    /// Writes the last versions of the files whose action succeeded. It reads
    /// the state file again: a download by the user can have changed it.
    fn save_outcomes(&mut self, id: &str, outcomes: &[Outcome]) {
        let Some(a) = self.settings.account(id).cloned() else {
            return;
        };
        let saved = self.load_on_demand(&a).and_then(|mut state| {
            for outcome in outcomes {
                for path in &outcome.gone {
                    state.remove_file(path);
                }
                for (path, last) in &outcome.synced {
                    state.record(path, *last);
                }
            }
            state.save(&OnDemand::file(id))
        });
        if let Err(e) = saved {
            self.on_demand_error(tf(
                "Cannot save the file list: {error}",
                &[("error", &format!("{e:#}"))],
            ));
        }
    }

    /// The local files (names on the disk) of bisync that changed and kept
    /// their size, for a provider without times and hashes: a resync skips
    /// them, and the change stays only here (issue #48). They upload before
    /// the resync.
    pub(super) fn upload_before_resync(&mut self, a: &Account) -> Result<()> {
        let [listed_here, _] = listed_files(a);
        if !abilities(a).computer_wins || listed_here.is_empty() {
            return Ok(());
        }
        let blocked = self.settings.download_blocked_files;
        let mut jobs = Vec::new();
        for path in take_files(a, blocked).files.into_keys() {
            let Some(stamp) = ondemand::stamp(&a.local_dir, &path) else {
                continue;
            };
            let changed = listed_here
                .get(&nfc(&path))
                .zip(stamp.version())
                .is_some_and(|(last, now)| now.0 == last.0 && reconcile::changed_here(now, *last));
            if !changed {
                continue;
            }
            let online = transfers::stat(&self.rc.client(), &a.remote_fs(), &path)?;
            if online.is_some_and(|online| online.0 == stamp.len) {
                jobs.push(Job {
                    here: path.clone(),
                    path,
                    rename: None,
                    stamp: Some(stamp),
                    online,
                    work: Work::Upload,
                    conflict: None,
                    on_demand: false,
                });
            }
        }
        self.queue_jobs(a, jobs);
        Ok(())
    }

    /// A real file of a folder on demand that did not reach the online side:
    /// it is not the last version that a sync recorded.
    pub(super) fn not_synced_on_demand(&self, a: &Account, folder: &str) -> Option<String> {
        let state = self.load_on_demand(a).unwrap_or_default();
        let roots = a.ondemand_roots();
        let inside = |root: &&String| {
            folder.is_empty() || *root == folder || settings::is_strictly_under(root, folder)
        };
        roots
            .iter()
            .filter(inside)
            .flat_map(|root| ondemand::local_files_under(&a.local_dir, root))
            .find(|path| {
                let last = state.files.get(&nfc(path)).and_then(|f| f.here);
                let now = ondemand::stamp(&a.local_dir, path).and_then(|s| s.version());
                last.zip(now)
                    .is_none_or(|(last, now)| reconcile::changed_here(now, last))
            })
    }
}

/// The key of each name in a folder: without the letter case when only one
/// name on each side has it, else the NFC form.
struct Keys(HashSet<String>);

impl Keys {
    fn new(here: &[&str], online: &[&str]) -> Keys {
        let mut double = HashSet::new();
        for side in [here, online] {
            let mut seen: HashMap<String, String> = HashMap::new();
            for name in side {
                let key = nfc(name);
                if seen
                    .insert(fold(name), key.clone())
                    .is_some_and(|k| k != key)
                {
                    double.insert(fold(name));
                }
            }
        }
        Keys(double)
    }

    fn of(&self, name: &str) -> String {
        let folded = fold(name);
        match self.0.contains(&folded) {
            true => nfc(name),
            false => folded,
        }
    }
}

/// Keeps both versions of the file of `job`. The conflict name is free here
/// and online (issue #47).
fn keep_both(
    file: &Path,
    dir: &Path,
    state: &mut OnDemand,
    taken: &mut HashSet<String>,
    job: Job,
    keeps_name: Side,
) -> Result<Vec<Job>> {
    let (parent, name) = match job.here.rsplit_once('/') {
        Some((parent, name)) => (format!("{parent}/"), name),
        None => (String::new(), job.here.as_str()),
    };
    let copy = (1..1000)
        .map(|n| format!("{parent}{}", ondemand::conflict_name(name, n)))
        .find(|p| !taken.contains(&fold(p)))
        .ok_or(std::io::Error::from(std::io::ErrorKind::AlreadyExists))?;
    taken.insert(fold(&copy));
    if keeps_name == Side::Here {
        return Ok(vec![Job {
            work: Work::KeepBoth { copy },
            ..job
        }]);
    }
    if ondemand::stamp(dir, &job.here) != job.stamp {
        return Ok(Vec::new()); // It changed just now.
    }
    // The state first: after a crash, the missing name is not a delete.
    state.record(
        &job.path,
        LastFile {
            here: None,
            online: job.online,
        },
    );
    state.save(file)?;
    ondemand::rename_here(dir, &job.here, &copy)?;
    ondemand::make_placeholder(dir, &job.path)?;
    let upload = Job {
        path: copy.clone(),
        here: copy,
        rename: None,
        online: None,
        work: Work::Upload,
        conflict: Some(job.here.clone()),
        ..job.clone()
    };
    let download = Job {
        stamp: None,
        work: Work::Download,
        ..job
    };
    Ok(vec![upload, download])
}
