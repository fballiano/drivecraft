//! The engine runs on its own thread. It owns rclone and the settings.
//! The UI sends `Command`s and receives `Event`s. The UI never calls rclone.
//!
//! Each account syncs on its own, but only one sync runs at a time: the
//! accounts take turns.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};

use crate::conflicts::{self, Conflict};
use crate::i18n::{later, t, tf, tn, tnf};
use crate::koofr;
use crate::listings::{fold, move_old_listings, remove_listings, session_name};
use crate::nextcloud::Login;
use crate::ondemand::{
    self, Change, FileChanges, Found, Listed, Local, OnDemand, Placeholder, SideChange, Version,
};
use crate::providers::{Provider, SignIn, provider_label, provider_of_remote};
use crate::rclone::{
    Rclone, command as rclone_command, config_section, default_config_file, find_binary,
    make_private, write_private,
};
use crate::reconcile::{
    self, Abilities, Action, BeforeResync, FileNow, Here, Last, LastHere, SizeTime,
};
use crate::settings;
use crate::settings::{
    Account, Settings, check_accounts_folder, check_local_dir, is_safe_relative, link_on_path,
    new_account_dir, nfc,
};
use crate::signin::{ConfigStep, Drive, NO_CONNECTION, SignInStep, config_step, expired};
use crate::snapshot::{ChangeKind, FileChange, Snapshot, added, diff, mark_conflicts};

#[derive(Debug)]
pub enum Command {
    /// Signs in to a new account of `provider` (for example "onedrive").
    /// rclone (or, for `SignIn::LoginFlow`, the UI) opens the login page in
    /// the browser. `value` is the value of `Provider::field`, if the
    /// provider has one. For a provider with `SignIn::Password`, use
    /// `SignInWithPassword`.
    AddAccount {
        provider: String,
        value: Option<String>,
    },
    /// Signs out: removes the account and its rclone remote. With
    /// `trash_folder`, a last sync runs first; only after it succeeds does
    /// the local folder go to the Trash. Otherwise the folder stays.
    RemoveAccount {
        account: String,
        trash_folder: bool,
        /// The folders that the sign-out window showed as "only on this
        /// computer" (`Account::folders_only_here`). With `trash_folder`,
        /// another such folder just before the Trash move stops the
        /// sign-out: the user did not see that its files go too.
        only_here: Vec<String>,
    },
    UpdatePrefs(Prefs),
    /// Sets the parent folder of the folders of new accounts
    /// (`Settings::accounts_folder`). None means `~/DriveCraft`.
    SetAccountsFolder(Option<PathBuf>),
    /// Renames an account, or gives it a different local folder.
    UpdateAccount {
        account: String,
        name: String,
        local_dir: PathBuf,
    },
    /// Lists the subfolders of a folder of an account. "" is the root.
    ListDir {
        account: String,
        path: String,
    },
    SetKeep {
        account: String,
        path: String,
        keep: bool,
    },
    /// Makes a folder that is off Online only (`Account::set_online_only`).
    /// To switch it on or off again, use `SetKeep`.
    SetOnlineOnly {
        account: String,
        path: String,
    },
    /// "Free up space" for files and folders that the user selected in the
    /// file manager (the right-click item). Each one must be in a folder
    /// with files on demand; a placeholder is free already. The sync of
    /// each account starts at once.
    FreeUpFiles(Vec<PathBuf>),
    /// "Download" for placeholders that the user selected in the file
    /// manager: each file downloads in the background and does not open.
    DownloadFiles(Vec<PathBuf>),
    /// Makes the files in the root of an account on demand, or makes them
    /// sync again (`Account::set_root_on_demand`). The folders in the root
    /// keep their own state.
    SetRootOnDemand {
        account: String,
        on: bool,
    },
    /// The answer to the question about items that the user deleted
    /// (`Account::pending_deletes`): with `delete`, DriveCraft deletes the
    /// files online; else their placeholders come back. `paths` are the
    /// items that the user saw: an item that came later waits for its own
    /// answer.
    ConfirmDeletes {
        account: String,
        paths: BTreeSet<String>,
        delete: bool,
    },
    /// Syncs the many changes that wait for an answer
    /// (`Account::pending_changes`). `paths` are the files that the user saw.
    ConfirmChanges {
        account: String,
        paths: BTreeSet<String>,
    },
    /// Syncs the changes that stopped bisync (`Account::stopped_changes`).
    /// `changes` are the ones that the user saw: another change asks again.
    SyncStopped {
        account: String,
        changes: BTreeMap<String, FileChanges>,
    },
    /// The answer to a conflict (`Account::conflicts`): `path` is its
    /// original path. With `keep`, the path of a version, the other
    /// versions go to the Trash and the kept version gets the original
    /// name; the next sync sends the change online. Without it, all
    /// versions stay, and DriveCraft forgets the conflict.
    ResolveConflict {
        account: String,
        path: String,
        keep: Option<String>,
    },
    /// Frees the space of a file or folder in an Online only folder: after
    /// the next sync, each file that is the same as online becomes a
    /// placeholder (`Account::free_up`).
    FreeUp {
        account: String,
        path: String,
    },
    /// Opens a placeholder (`ondemand`), a local path that the system gave
    /// DriveCraft after a double-click. A file downloads; a folder gets its
    /// real folder with placeholders. Then `Event::PlaceholderOpened` tells
    /// the UI what to open.
    OpenPlaceholder(PathBuf),
    /// Keeps a new top-level local folder only on this computer.
    /// See `Event::NewLocalFolders`.
    KeepLocalOnly {
        account: String,
        name: String,
    },
    /// Syncs all accounts now, one after the other.
    SyncNow,
    /// Syncs one account now. It starts before the other accounts that
    /// wait, after the sync that runs now (issue #31).
    SyncAccount(String),
    /// Reads the used and total storage of all accounts.
    RefreshAbout,
    /// Makes the next sync of an account a full resync. Use this after a
    /// sync error.
    ForceResync(String),
    /// The user confirmed the folder selection of a new account. Its first
    /// sync can start. See `Account::awaiting_selection`.
    ConfirmSelection(String),
    /// Signs in to an account again: after the provider ended the sign-in
    /// (`Account::needs_sign_in`), or when the user wants to. A browser
    /// provider opens the browser. A password provider needs
    /// `SignInWithPassword` instead.
    SignInAgain(String),
    /// Signs in with a password (`SignIn::Password`). `account` is None for
    /// a new account, else the account that signs in again. For an account
    /// that signs in again, an empty `user` keeps its user name. `code` is
    /// the optional code of `SignIn::Password::code`, or empty.
    SignInWithPassword {
        provider: String,
        account: Option<String>,
        user: String,
        password: String,
        code: String,
    },
    /// Signs in to an SFTP server with a password one time, and adds a key
    /// of this computer to the server (`SignIn::SshKey`). `account` is None
    /// for a new account, else the account that signs in again: then only
    /// `password` is used. `server` is the value of `Provider::field`, or
    /// empty.
    SignInWithKey {
        provider: String,
        account: Option<String>,
        server: String,
        user: String,
        password: String,
        /// The folder on the server that the account syncs (`sftp::folder`).
        /// Only for a new account.
        folder: String,
    },
    /// Signs in to S3 storage with an access key (`SignIn::Keys`).
    /// `account` is None for a new account, else the account that signs in
    /// again: then only the keys change, and DriveCraft ignores `endpoint`,
    /// `region`, and `bucket` (the account keeps its server and bucket).
    /// `bucket` can have a folder: "bucket/folder".
    SignInWithKeys {
        provider: String,
        account: Option<String>,
        endpoint: String,
        region: String,
        bucket: String,
        key_id: String,
        secret: String,
    },
    /// Signs in with an API key (`SignIn::ApiKey`, pixeldrain). `account`
    /// is None for a new account, else the account that signs in again.
    SignInWithApiKey {
        provider: String,
        account: Option<String>,
        key: String,
    },
    /// Signs in with an app password (`SignIn::AppPassword`, Koofr).
    /// `account` is None for a new account, else the account that signs in
    /// again: then DriveCraft ignores `user` (the account keeps its user).
    SignInWithAppPassword {
        provider: String,
        account: Option<String>,
        user: String,
        password: String,
    },
    /// Signs in to a network share (`SignIn::Share`, SMB). `account` is None
    /// for a new account, else the account that signs in again: then only the
    /// password changes, and DriveCraft ignores `server`, `share`, and `user`.
    /// `share` can have a folder: "share/folder".
    SignInToShare {
        provider: String,
        account: Option<String>,
        server: String,
        share: String,
        user: String,
        password: String,
    },
    /// Signs in in the browser with an OAuth app of the user
    /// (`SignIn::OwnClient`, Google Drive). `account` is None for a new
    /// account, else the account that signs in again: then two empty values
    /// keep the app of the account.
    SignInWithClient {
        provider: String,
        account: Option<String>,
        client_id: String,
        client_secret: String,
    },
    /// The answer to `SignInStep::Question`, for example the code.
    SignInAnswer(String),
    /// The drive that the user selected in `SignInStep::Choose`: its `id`.
    SignInChoice(String),
    /// Stops a sign-in that waits for an answer, or a Login Flow sign-in.
    CancelSignIn,
    Shutdown,
    #[doc(hidden)]
    BrowserSignInResult(Result<(), String>),
    /// The login page of a Login Flow sign-in.
    #[doc(hidden)]
    LoginFlowOpen(String),
    /// The login and the user ID of a Login Flow sign-in.
    #[doc(hidden)]
    LoginFlowResult(Result<(Login, String), String>),
}

/// The app-wide settings that the user edits in Settings.
#[derive(Clone, Debug, PartialEq)]
pub struct Prefs {
    pub sync_interval_minutes: u64,
    pub download_blocked_files: bool,
    pub start_at_login: bool,
    pub check_updates: bool,
    pub upload_limit_kib: u64,
    pub download_limit_kib: u64,
}

impl Prefs {
    pub fn from_settings(s: &Settings) -> Prefs {
        Prefs {
            sync_interval_minutes: s.sync_interval_minutes,
            download_blocked_files: s.download_blocked_files,
            start_at_login: s.start_at_login,
            check_updates: s.check_updates,
            upload_limit_kib: s.upload_limit_kib,
            download_limit_kib: s.download_limit_kib,
        }
    }
}

#[derive(Debug, Clone)]
pub enum Event {
    Started {
        rclone_version: String,
        rclone_path: PathBuf,
    },
    /// rclone cannot start. The engine stops.
    Fatal(String),
    Settings(Settings),
    /// The step of the sign-in. `SignInStep::Idle` when it ends.
    SignIn(SignInStep),
    Dir {
        account: String,
        path: String,
        result: Result<Vec<String>, String>,
    },
    SyncProgress {
        account: String,
        text: String,
        fraction: Option<f32>,
        /// The files that are transferring now.
        current: Vec<Transfer>,
    },
    /// The storage of an account, in bytes. None when the provider does
    /// not report it.
    About {
        account: String,
        used: Option<u64>,
        total: Option<u64>,
    },
    /// Files that a sync changed, sorted by path.
    FilesChanged {
        account: String,
        changes: Vec<FileChange>,
    },
    /// The top-level folders that the user made on this computer and that
    /// do not sync yet. The UI asks if each one syncs (`SetKeep`) or stays
    /// only on this computer (`KeepLocalOnly`).
    NewLocalFolders {
        account: String,
        names: Vec<String>,
    },
    SyncFinished {
        account: String,
        ok: bool,
        message: String,
    },
    /// A message. `account` is None for a message about the app.
    Log {
        account: Option<String>,
        text: String,
    },
    Error {
        account: Option<String>,
        text: String,
    },
    /// A newer release of DriveCraft exists (`update::check`).
    UpdateAvailable(crate::update::Update),
    /// A placeholder is open (`Command::OpenPlaceholder`): `path` is the
    /// downloaded file or the new folder. The UI opens it with the default
    /// program, or in the file manager.
    PlaceholderOpened {
        account: String,
        path: PathBuf,
    },
    /// The downloads of placeholders that run now (`Command::OpenPlaceholder`),
    /// about twice a second. An empty list when the last one ends.
    Downloads(Vec<DownloadProgress>),
}

pub type Notify = Arc<dyn Fn() + Send + Sync>;

pub struct EngineHandle {
    pub tx: Sender<Command>,
    pub rx: Receiver<Event>,
    thread: Option<thread::JoinHandle<()>>,
}

impl EngineHandle {
    /// A handle with no engine behind it, for UI previews and tests.
    /// Commands go nowhere. `events` sends events to the UI.
    pub fn detached() -> (EngineHandle, Sender<Event>) {
        let (tx, _rx) = channel();
        let (events, rx) = channel();
        (
            EngineHandle {
                tx,
                rx,
                thread: None,
            },
            events,
        )
    }

    pub fn send(&self, cmd: Command) {
        let _ = self.tx.send(cmd);
    }

    /// Stops the engine. This stops a running sync and rclone.
    pub fn shutdown(&mut self) {
        let _ = self.tx.send(Command::Shutdown);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Starts the engine thread. `notify` is called after each event,
/// so that the UI can repaint. `build_rclone` is the rclone binary that
/// the build downloaded. See `rclone::find_binary`.
pub fn spawn(notify: Notify, build_rclone: Option<PathBuf>) -> EngineHandle {
    let (cmd_tx, cmd_rx) = channel();
    let (ev_tx, ev_rx) = channel();
    let self_tx = cmd_tx.clone();
    let thread = thread::Builder::new()
        .name("drivecraft-engine".into())
        .spawn(move || {
            let emit = Emitter { tx: ev_tx, notify };
            match Engine::start(emit.clone(), self_tx, build_rclone) {
                Ok(mut engine) => engine.run(cmd_rx),
                Err(e) => emit.send(Event::Fatal(format!("{e:#}"))),
            }
        })
        .expect("cannot start the engine thread");
    EngineHandle {
        tx: cmd_tx,
        rx: ev_rx,
        thread: Some(thread),
    }
}

#[derive(Clone)]
struct Emitter {
    tx: Sender<Event>,
    notify: Notify,
}

impl Emitter {
    fn send(&self, ev: Event) {
        let _ = self.tx.send(ev);
        (self.notify)();
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Phase {
    /// A normal sync before pending switch changes are applied, so that no
    /// local change is lost when a folder no longer syncs.
    Pre,
    Main {
        resync: bool,
    },
}

/// The state of an account between syncs.
struct Runtime {
    /// The local files after the last successful sync.
    last_files: Option<Snapshot>,
    last_sync: Option<Instant>,
    /// False after a failed sync. Then pending changes wait for the interval.
    last_ok: bool,
    /// The new local folders that the UI shows. See `check_local_folders`.
    new_folders: Option<Vec<String>>,
    /// True after DriveCraft released a stale bisync lock, until a sync
    /// succeeds. It releases a lock only once in a row.
    lock_released: bool,
    /// True after a failed `job/status` request, until a sync succeeds or
    /// rclone starts again: the job can still run without a lock file that
    /// DriveCraft sees, so no fast switch-off (`drop_unpins`) runs.
    job_lost: bool,
    /// True after `Command::SyncAccount`, until its sync starts. `tick`
    /// starts such an account before the other accounts that are due.
    requested: bool,
    /// The lines of the file lists of bisync (path1, path2) for the
    /// placeholders that downloaded since the last sync started
    /// (`Engine::listing_lines`, `Engine::add_downloads_to_listings`).
    downloaded: Vec<(String, String)>,
    /// The times that the list of this computer still needs
    /// (`Engine::correct_lists`). They stay until the list has them.
    list_times: HashMap<String, SizeTime>,
}

impl Runtime {
    fn new(account: &str) -> Runtime {
        Runtime {
            last_files: Snapshot::load(&Settings::snapshot_file(account)),
            last_sync: None,
            last_ok: true,
            new_folders: None,
            lock_released: false,
            job_lost: false,
            requested: false,
            downloaded: Vec::new(),
            list_times: HashMap::new(),
        }
    }
}

/// The account whose sync starts next, if one is due. One sync runs at a
/// time: an account that the user wants to sync now (`Command::SyncAccount`)
/// starts first, else the first account that is due. `waits` is true for an
/// account that must not sync now, for example while it signs in again.
fn next_due<'a>(
    accounts: &'a [Account],
    runtimes: &HashMap<String, Runtime>,
    interval: Duration,
    waits: impl Fn(&str) -> bool,
) -> Option<&'a Account> {
    let ready = |a: &&Account| {
        runtimes.contains_key(&a.id) && !a.awaiting_selection && !a.needs_sign_in && !waits(&a.id)
    };
    accounts
        .iter()
        .filter(ready)
        .find(|a| runtimes[&a.id].requested)
        .or_else(|| {
            accounts.iter().filter(ready).find(|a| {
                let r = &runtimes[&a.id];
                r.last_sync.is_none_or(|t| t.elapsed() >= interval)
                    || ((a.has_pending() || !a.pending_free.is_empty()) && r.last_ok)
            })
        })
}

/// The sync that runs now. It has one or two rclone jobs: an optional
/// `Phase::Pre`, then `Phase::Main`.
struct RunningSync {
    account: String,
    job: i64,
    phase: Phase,
    /// The local files when the running job started.
    files_before: Option<Snapshot>,
    /// The account when the running job started.
    account_before: Option<Account>,
    /// True when this sync already reported the local changes (uploads).
    uploads_reported: bool,
    /// The number of files that this sync changed.
    changed_count: usize,
    /// Live reports (`report_transfers`): the transfers seen, the paths
    /// reported (NFC), and the files with an error reported.
    live_seen: HashSet<String>,
    live_paths: HashSet<String>,
    live_errors: HashSet<String>,
    /// The files that this sync found blocked for the first time.
    newly_blocked: usize,
    /// The conflicts of this sync, by the NFC form of the original path.
    conflicts: BTreeMap<String, Conflict>,
    /// True when the provider stopped a transfer at the transfer limit of
    /// the account (`transfer_limit_hint`).
    transfer_limit: bool,
    /// True for the second try after a stop of bisync at many changes
    /// (`Engine::may_force`).
    forced: bool,
    /// True after `Engine::ask_first` found no question: an upload before a
    /// resync changes the online side, and must not ask again.
    checked: bool,
    /// True while the job is the one of `Engine::upload_before_resync`.
    uploading: bool,
    /// The versions that it uploaded. More files can come in that time: the
    /// user can answer the question about many changes.
    uploaded: HashMap<String, SizeTime>,
    /// Before a resync of a provider without times and hashes: the last
    /// versions here that are online too (`Engine::correct_lists`).
    resync_from: HashMap<String, SizeTime>,
    /// The files with an edit here before the job, for `delete_old_versions`.
    edited: Vec<String>,
}

impl RunningSync {
    fn new(account: &str) -> RunningSync {
        RunningSync {
            account: account.to_string(),
            job: 0,
            phase: Phase::Main { resync: false },
            files_before: None,
            account_before: None,
            uploads_reported: false,
            changed_count: 0,
            live_seen: HashSet::new(),
            live_paths: HashSet::new(),
            live_errors: HashSet::new(),
            newly_blocked: 0,
            conflicts: BTreeMap::new(),
            transfer_limit: false,
            forced: false,
            checked: false,
            uploading: false,
            uploaded: HashMap::new(),
            resync_from: HashMap::new(),
            edited: Vec::new(),
        }
    }
}

/// A download of a placeholder that runs in the background (`_async`).
struct Download {
    account: String,
    /// The path of the file in the account.
    path: String,
    job: i64,
    /// True when the file opens after the download (a double-click).
    open: bool,
    /// The online file before the download: its size and modification
    /// time, for `listing_lines` and `OnDemand::online_versions`.
    before: Option<(u64, String)>,
}

/// The number of placeholders that DriveCraft deletes online at once,
/// without a question, on a provider with an online trash. More, a folder,
/// or a provider without a trash: DriveCraft asks first. Also the largest
/// number of files for `may_force`, and of changes without a question
/// (`hold_many_changes`).
const DELETE_LIMIT: usize = 20;

/// The sync waits for the answer about `Account::stopped_changes`.
const MANY_CHANGES: &str = later(
    "Many files were changed or deleted at the same time. The sync waits for your answer in \
     Overview.",
);

struct Engine {
    /// The downloads of placeholders that run (`poll_downloads`).
    downloads: Vec<Download>,
    rc: Rclone,
    binary: PathBuf,
    settings: Settings,
    emit: Emitter,
    self_tx: Sender<Command>,
    sync: Option<RunningSync>,
    runtimes: HashMap<String, Runtime>,
    /// True when rclone must restart with new options (`rclone_env`),
    /// as soon as no sync runs.
    restart_rclone: bool,
    last_folder_check: Instant,
    /// The account that signs out after its last sync, and moves its folder
    /// to the Trash. See `Command::RemoveAccount`.
    removing: Option<String>,
    /// The `only_here` folders of the sign-out of `removing`. Only that
    /// sign-out sets them, so a command for another account cannot change
    /// them.
    removing_seen: Vec<String>,
    /// The sign-in that runs. Only one runs at a time.
    signing_in: Option<SignInRun>,
    /// When rclone stopped by itself, in the last `RCLONE_EXIT_WINDOW`.
    rclone_exits: Vec<Instant>,
    /// The result of the test of each file type (`koofr::refusal`), by the
    /// account and the type (`koofr::type_key`). DriveCraft tests a type once after each start.
    refused_types: HashMap<(String, String), bool>,
    /// True when this install checks for updates (`update::wanted`).
    update_wanted: bool,
    last_update_check: Option<Instant>,
}

/// The time between two update checks.
const UPDATE_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

/// rclone can stop by itself, for example when security software ends the
/// process. DriveCraft starts it again, but not more than
/// `MAX_RCLONE_EXITS` times in `RCLONE_EXIT_WINDOW`.
const MAX_RCLONE_EXITS: usize = 3;
const RCLONE_EXIT_WINDOW: Duration = Duration::from_secs(10 * 60);

/// The rclone options that select the drive of a remote (OneDrive, kDrive).
const KEPT_OPTIONS: &[&str] = &["drive_id", "drive_type"];

/// The rclone options of the OAuth app of the user (`SignIn::OwnClient`).
const CLIENT_OPTIONS: [&str; 2] = ["client_id", "client_secret"];

/// A drive in `SignInStep::Choose`, with the rclone options that select it:
/// `drive_id` (kDrive), and also `drive_type` (OneDrive).
struct DriveChoice {
    drive: Drive,
    options: Vec<(&'static str, String)>,
}

/// A sign-in that runs.
struct SignInRun {
    /// The rclone remote. For a new account, it exists only after the
    /// sign-in.
    id: String,
    provider: String,
    /// True for an account that signs in again.
    again: bool,
    /// The rclone options that the sign-in removes at its end: the
    /// password and the code (`SignIn::Password`). Empty for a sign-in in
    /// the browser.
    forget: Vec<&'static str>,
    /// True when rclone must start again before it uses the new session.
    restart: bool,
    /// The config state that waits for the answer of the user.
    state: Option<String>,
    /// Stops the thread of a sign-in in the browser (`SignIn::Browser`,
    /// `SignIn::OwnClient`, and `SignIn::LoginFlow`). None for a password
    /// sign-in.
    stop: Option<Arc<AtomicBool>>,
    /// The WebDAV address of a Nextcloud account that signs in again. A
    /// sign-in as a different user must not change it: bisync would see
    /// different files and delete the local copies.
    webdav_url: Option<String>,
    /// True for a sign-in again in the browser: rclone signs in with a
    /// configuration file of its own (`Settings::sign_in_config_file`).
    /// `config reconnect` answers the drive question again with the first
    /// drive of the list (OneDrive for work or school can have more). In
    /// `rclone.conf`, another drive makes bisync see different files and
    /// delete the local copies, also after a crash.
    own_config: bool,
    /// The drives in `SignInStep::Choose`, while the sign-in waits for the
    /// choice of the user. Else empty.
    drives: Vec<DriveChoice>,
    /// The folder of the remote that a new account syncs
    /// (`Account::remote_path`): the bucket of S3, the folder on an SFTP
    /// server, or the SMB share. Else empty.
    remote_path: String,
    /// The keys of an S3, pixeldrain, Koofr, or SMB account that signs in again,
    /// before the sign-in. If the new keys do not work, the old keys come back.
    old_keys: Vec<(&'static str, String)>,
    /// The user of a pixeldrain key, or the email of a new Koofr account, or
    /// the user name of a new SMB account (`Account::remote_user`). Else empty.
    remote_user: String,
}

impl SignInRun {
    fn account(&self) -> Option<String> {
        self.again.then(|| self.id.clone())
    }
}

impl Engine {
    fn start(
        emit: Emitter,
        self_tx: Sender<Command>,
        build_rclone: Option<PathBuf>,
    ) -> Result<Engine> {
        let settings = Settings::load()?;
        crate::settings::create_private_dir(&Settings::dir())?;
        let binary = find_binary(&settings.rclone_path, build_rclone.as_deref())?;
        let config = Settings::rclone_config_file();
        let copied = copy_old_accounts(&binary, &settings, &config);
        let private = make_private(&config);
        // A crash during a sign-in again leaves this file, with a token.
        let _ = fs::remove_file(Settings::sign_in_config_file());
        crate::settings::create_private_dir(&Settings::data_dir())?;
        let move_listings = !Settings::bisync_dir().exists();
        let rc = Rclone::start(
            &binary,
            &config,
            &Settings::rclone_cache_dir(),
            &Settings::log_file(),
            &Settings::session_file(),
            &rclone_env(&settings),
        )?;
        let version = rc.version()?;
        emit.send(Event::Started {
            rclone_version: version,
            rclone_path: binary.clone(),
        });
        if let Err(e) = private {
            emit.send(Event::Log {
                account: None,
                text: tf(
                    "Cannot limit the access to the rclone file {file}: {error}",
                    &[
                        ("file", &config.display().to_string()),
                        ("error", &format!("{e:#}")),
                    ],
                ),
            });
        }
        // After the start: it stops an rclone that a crash left running, and
        // that rclone could still write to the old folder.
        if move_listings {
            let moved = move_listings_from_rclone_cache(&settings)?;
            if moved > 0 {
                emit.send(Event::Log {
                    account: None,
                    text: tnf(
                        moved,
                        "DriveCraft moved the file lists of the sync ({n} file) into its own \
                         folder {folder}.",
                        "DriveCraft moved the file lists of the sync ({n} files) into its own \
                         folder {folder}.",
                        &[("folder", &Settings::bisync_dir().display().to_string())],
                    ),
                });
            }
        }
        if !copied.is_empty() {
            emit.send(Event::Log {
                account: None,
                text: tf(
                    "DriveCraft now has its own rclone configuration file. \
                     It copied these accounts into it: {accounts}.",
                    &[("accounts", &copied.join(", "))],
                ),
            });
        }
        let runtimes = settings
            .accounts
            .iter()
            .map(|a| (a.id.clone(), Runtime::new(&a.id)))
            .collect();
        Ok(Engine {
            rc,
            binary,
            settings,
            emit,
            self_tx,
            sync: None,
            downloads: Vec::new(),
            runtimes,
            restart_rclone: false,
            last_folder_check: Instant::now(),
            removing: None,
            removing_seen: Vec::new(),
            signing_in: None,
            rclone_exits: Vec::new(),
            refused_types: HashMap::new(),
            update_wanted: crate::update::wanted(),
            last_update_check: None,
        })
    }

    fn run(&mut self, rx: Receiver<Command>) {
        self.emit.send(Event::Settings(self.settings.clone()));
        if let Some(remotes) = self.list_remotes() {
            // An account whose remote is not in the rclone file of DriveCraft
            // cannot sync. The user signs in again; the folder stays.
            let missing: Vec<Account> = self
                .settings
                .accounts
                .iter()
                .filter(|a| !remotes.contains(&a.id))
                .cloned()
                .collect();
            for a in missing {
                self.error(
                    None,
                    tf(
                        "The account \"{name}\" is not set up in DriveCraft. Sign in again. \
                         Its folder {folder} stays on this computer.",
                        &[
                            ("name", &a.name),
                            ("folder", &a.local_dir.display().to_string()),
                        ],
                    ),
                );
                self.settings.accounts.retain(|x| x.id != a.id);
                self.runtimes.remove(&a.id);
            }
            self.save();
        }
        self.forget_stale_passwords();
        self.refresh_about_all();
        self.check_all_local_folders();
        loop {
            match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(Command::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(cmd) => self.handle(cmd),
                Err(RecvTimeoutError::Timeout) => {}
            }
            self.tick();
        }
        if let Some(sync) = &self.sync {
            let _ = self.rc.call("job/stop", json!({ "jobid": sync.job }));
        }
        // Dropping `self.rc` stops rclone.
    }

    fn handle(&mut self, cmd: Command) {
        match cmd {
            Command::AddAccount { provider, value } => self.connect_account(provider, value),
            Command::SignInAgain(id) => self.sign_in_again(&id, None),
            Command::SignInWithPassword {
                provider,
                account,
                user,
                password,
                code,
            } => self.sign_in_with_password(provider, account, user, password, code),
            Command::SignInWithKey {
                provider,
                account,
                server,
                user,
                password,
                folder,
            } => self.sign_in_with_key(provider, account, [server, folder], user, password),
            Command::SignInWithKeys {
                provider,
                account,
                endpoint,
                region,
                bucket,
                key_id,
                secret,
            } => self.sign_in_with_keys(
                provider,
                account,
                [endpoint, region, bucket],
                key_id,
                secret,
            ),
            Command::SignInWithApiKey {
                provider,
                account,
                key,
            } => self.sign_in_with_api_key(provider, account, key),
            Command::SignInWithAppPassword {
                provider,
                account,
                user,
                password,
            } => self.sign_in_with_app_password(provider, account, user, password),
            Command::SignInToShare {
                provider,
                account,
                server,
                share,
                user,
                password,
            } => self.sign_in_to_share(provider, account, [server, share, user], password),
            Command::SignInWithClient {
                provider,
                account,
                client_id,
                client_secret,
            } => self.sign_in_with_client(provider, account, [client_id, client_secret]),
            Command::SignInAnswer(answer) => self.answer_sign_in(answer),
            Command::SignInChoice(drive) => self.choose_drive(drive),
            Command::CancelSignIn => self.cancel_sign_in(),
            Command::BrowserSignInResult(Ok(())) => self.sign_in_complete(),
            Command::BrowserSignInResult(Err(e)) => {
                if self.token_survived() {
                    self.sign_in_complete();
                } else {
                    self.sign_in_failed(e);
                }
            }
            Command::LoginFlowOpen(url) => self.login_flow_open(url),
            Command::LoginFlowResult(Ok((login, user_id))) => self.login_flow_done(login, user_id),
            Command::LoginFlowResult(Err(e)) => self.sign_in_failed(e),
            Command::RemoveAccount {
                account,
                trash_folder,
                only_here,
            } => self.report(|s| s.sign_out(&account, trash_folder, only_here)),
            Command::UpdatePrefs(p) => self.update_prefs(p),
            Command::SetAccountsFolder(folder) => self.report(|s| s.set_accounts_folder(folder)),
            Command::UpdateAccount {
                account,
                name,
                local_dir,
            } => self.report(|s| s.update_account(&account, name, local_dir)),
            Command::ListDir { account, path } => {
                let result = self
                    .check_connection(&account)
                    .and_then(|()| self.list_dir(&account, &path))
                    .map_err(|e| format!("{e:#}"));
                if let Err(e) = &result {
                    self.check_sign_in(&account, e);
                }
                self.emit.send(Event::Dir {
                    account,
                    path,
                    result,
                });
            }
            Command::SetKeep {
                account,
                path,
                keep,
            } => {
                if let Some(a) = self.settings.account_mut(&account) {
                    let was_online_only = a.online_only.contains(&path);
                    a.set_keep(&path, keep);
                    let pinned = was_online_only && a.pinned.contains(&path);
                    self.save();
                    if pinned {
                        self.remove_placeholders(&account, &path);
                    }
                    self.check_local_folders(&account);
                }
            }
            Command::SetOnlineOnly { account, path } => {
                if let Some(a) = self.settings.account_mut(&account)
                    && a.set_online_only(&path)
                {
                    self.save();
                    self.check_local_folders(&account);
                    self.mark_due(&account);
                }
            }
            Command::SetRootOnDemand { account, on } => {
                if let Some(a) = self.settings.account_mut(&account)
                    && a.set_root_on_demand(on)
                {
                    self.save();
                    if !on {
                        self.remove_root_placeholders(&account);
                    }
                    self.mark_due(&account);
                }
            }
            Command::FreeUp { account, path } => {
                if let Some(a) = self.settings.account_mut(&account)
                    && a.free_up(&path)
                {
                    self.save();
                    self.mark_due(&account);
                }
            }
            Command::FreeUpFiles(files) => self.free_up_files(&files),
            Command::DownloadFiles(files) => self.download_files(&files),
            Command::OpenPlaceholder(file) => match self.open_placeholder(&file) {
                Ok(Some((account, path))) => {
                    self.emit.send(Event::PlaceholderOpened { account, path })
                }
                Ok(None) => {}
                Err(e) => self.error(
                    None,
                    tf(
                        "Cannot open {file}: {error}",
                        &[
                            ("file", &file.display().to_string()),
                            ("error", &format!("{e:#}")),
                        ],
                    ),
                ),
            },
            Command::ConfirmDeletes {
                account,
                paths,
                delete,
            } => self.confirm_deletes(&account, &paths, delete),
            Command::ConfirmChanges { account, paths } => {
                if let Some(a) = self.settings.account_mut(&account)
                    && let Some(r) = self.runtimes.get_mut(&account)
                {
                    // Another file, or another change, asks again. The answer
                    // is on the disk before the question goes.
                    let file = OnDemand::file(&account);
                    let saved = OnDemand::load(&file).and_then(|mut state| {
                        state.approved = state.asked.clone();
                        state.approved.retain(|p, _| paths.contains(p));
                        state.save(&file)
                    });
                    if let Err(e) = saved {
                        return self.error(Some(&account), format!("{e:#}"));
                    }
                    // Also after a sync that runs now: it did not see the answer.
                    r.requested = true;
                    a.pending_changes.clear();
                    self.save();
                    self.mark_due(&account);
                }
            }
            Command::SyncStopped { account, changes } => {
                if let Some(a) = self.settings.account_mut(&account)
                    && let Some(r) = self.runtimes.get_mut(&account)
                {
                    a.approved_changes = changes;
                    a.stopped_changes.clear();
                    // Also after a sync that runs now: it did not see the answer.
                    r.requested = true;
                    self.save();
                    self.mark_due(&account);
                }
            }
            Command::ResolveConflict {
                account,
                path,
                keep,
            } => self.resolve_conflict(&account, &path, keep.as_deref()),
            Command::KeepLocalOnly { account, name } => {
                if is_safe_relative(&name)
                    && !name.contains('/')
                    && let Some(a) = self.settings.account_mut(&account)
                {
                    a.local_only.insert(name);
                    self.save();
                    self.check_local_folders(&account);
                }
            }
            Command::SyncNow => {
                for r in self.runtimes.values_mut() {
                    r.last_sync = None;
                }
            }
            Command::SyncAccount(id) => {
                if let Some(r) = self.runtimes.get_mut(&id) {
                    r.last_sync = None;
                    r.requested = true;
                }
            }
            Command::RefreshAbout => self.refresh_about_all(),
            Command::ForceResync(id) => {
                if let Some(a) = self.settings.account_mut(&id) {
                    a.needs_resync = true;
                    self.save();
                    self.mark_due(&id);
                }
            }
            Command::ConfirmSelection(id) => {
                if let Some(a) = self.settings.account_mut(&id) {
                    a.awaiting_selection = false;
                    self.save();
                    self.mark_due(&id);
                }
            }
            Command::Shutdown => {}
        }
    }

    // ----- accounts -----

    /// The remotes in the rclone file of DriveCraft, or None if rclone fails.
    fn list_remotes(&mut self) -> Option<Vec<String>> {
        match self.rc.call("config/listremotes", json!({})) {
            Ok(v) => {
                let remotes: Vec<String> = v["remotes"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|r| r.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                Some(remotes)
            }
            Err(e) => {
                self.error(None, format!("{e:#}"));
                None
            }
        }
    }

    fn connect_account(&mut self, provider: String, value: Option<String>) {
        let Some(p) = crate::providers::provider(&provider).filter(|p| p.available) else {
            self.error(
                None,
                tf(
                    "DriveCraft does not support \"{provider}\".",
                    &[("provider", &provider)],
                ),
            );
            return;
        };
        if !matches!(p.sign_in, SignIn::Browser | SignIn::LoginFlow) {
            self.error(
                None,
                tf(
                    "Cannot connect the account: {provider} needs a password.",
                    &[("provider", p.label)],
                ),
            );
            return;
        }
        if self.sign_in_runs() {
            return;
        }
        let mut accepted = None;
        let mut options: Vec<(String, String)> = p
            .options
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        if let Some(field) = &p.field {
            // The value goes to the rclone command line, so only a value
            // that passes the check of the field.
            let Some(v) = value.as_deref().and_then(|v| field.accept(v)) else {
                self.error(
                    None,
                    tf(
                        "Cannot connect the account. This value is not valid: {field}.",
                        &[("field", t(field.label))],
                    ),
                );
                return;
            };
            accepted = Some(v.clone());
            options.push((field.key.to_string(), v));
        }
        let id = self.unused_remote(&provider);
        let run = SignInRun {
            id,
            provider,
            again: false,
            forget: Vec::new(),
            restart: false,
            state: None,
            stop: None,
            webdav_url: None,
            own_config: false,
            drives: Vec::new(),
            remote_path: String::new(),
            old_keys: Vec::new(),
            remote_user: String::new(),
        };
        if matches!(p.sign_in, SignIn::LoginFlow) {
            // The value of the field is the server address.
            match accepted.as_deref().and_then(crate::nextcloud::server) {
                Some(server) => self.login_flow(run, server),
                None => self.error(
                    None,
                    t("Cannot connect the account. The server address is not valid.").into(),
                ),
            }
            return;
        }
        self.browser_sign_in(run, Some(options));
    }

    /// A remote name that no remote and no account has. It never shows in
    /// the UI: "onedrive", "onedrive-2", …
    fn unused_remote(&mut self, provider: &str) -> String {
        let remotes = self.list_remotes().unwrap_or_default();
        (1..)
            .map(|n| match n {
                1 => provider.to_string(),
                n => format!("{provider}-{n}"),
            })
            .find(|id| !remotes.contains(id) && self.settings.account(id).is_none())
            .expect("an unused remote name exists")
    }

    /// True, with an error message, while a different sign-in runs.
    fn sign_in_runs(&mut self) -> bool {
        if self.signing_in.is_some() {
            self.error(None, t("Finish the sign-in that runs now first.").into());
        }
        self.signing_in.is_some()
    }

    /// Starts rclone for a sign-in in the browser: `config create` with
    /// `options` for a new account, else `config reconnect`. The sign-in
    /// can take minutes, so it runs on its own thread.
    fn browser_sign_in(&mut self, mut run: SignInRun, options: Option<Vec<(String, String)>>) {
        let stop = Arc::new(AtomicBool::new(false));
        run.stop = Some(stop.clone());
        self.emit.send(Event::SignIn(SignInStep::Browser {
            account: run.account(),
            url: None,
        }));
        let backend = crate::providers::provider(&run.provider).map_or("", |p| p.backend);
        self.log(
            run.account().as_deref(),
            tf(
                "Sign in to {provider} in the browser window that opens.",
                &[("provider", provider_label(&run.provider))],
            ),
        );
        let mut args: Vec<String> = match options {
            // `--no-output`: else rclone writes the new remote, with its
            // token, to stdout, where `config_errors` reads errors.
            Some(options) => ["config", "create", "--no-output", &run.id, backend]
                .map(String::from)
                .into_iter()
                .chain(options.into_iter().flat_map(|(k, v)| [k, v]))
                .collect(),
            // Without a terminal, rclone takes the default answers, as for
            // `config create`. The other values of the remote stay.
            None => vec![
                "--auto-confirm".into(),
                "config".into(),
                "reconnect".into(),
                format!("{}:", run.id),
            ],
        };
        let config = if run.own_config {
            Settings::sign_in_config_file()
        } else {
            Settings::rclone_config_file()
        };
        // The log file shows where a sign-in stops, for example at a proxy
        // server. Not DEBUG: users attach the log to public issues, and the
        // debug lines of a sign-in can contain the token.
        let mut all: Vec<String> = vec![
            "--config".into(),
            config.display().to_string(),
            "--cache-dir".into(),
            Settings::rclone_cache_dir().display().to_string(),
            "--log-file".into(),
            Settings::log_file().display().to_string(),
            "--log-level=INFO".into(),
        ];
        all.append(&mut args);
        let binary = self.binary.clone();
        let tx = self.self_tx.clone();
        self.signing_in = Some(run);
        thread::spawn(move || {
            let result = rclone_command(&binary)
                .args(&all)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| e.to_string())
                .and_then(|child| {
                    wait_for_sign_in(child, SIGN_IN_TIMEOUT, &stop, &Settings::log_file())
                });
            let _ = tx.send(Command::BrowserSignInResult(result));
        });
    }

    /// Signs in to an account again in the browser. `client` is a new
    /// client ID and secret for `SignIn::OwnClient`, else the remote keeps
    /// its own.
    fn sign_in_again(&mut self, id: &str, client: Option<[String; 2]>) {
        let Some(account) = self.settings.account(id).cloned() else {
            return;
        };
        let Some(p) = crate::providers::provider(&account.provider) else {
            return;
        };
        if !matches!(
            p.sign_in,
            SignIn::Browser | SignIn::LoginFlow | SignIn::OwnClient { .. }
        ) {
            self.error(
                Some(id),
                tf(
                    "Type your password to sign in to {provider} again.",
                    &[("provider", p.label)],
                ),
            );
            return;
        }
        if self.sign_in_runs() {
            return;
        }
        let mut run = SignInRun {
            id: id.to_string(),
            provider: account.provider.clone(),
            again: true,
            forget: Vec::new(),
            restart: false,
            state: None,
            stop: None,
            webdav_url: None,
            own_config: false,
            drives: Vec::new(),
            remote_path: String::new(),
            old_keys: Vec::new(),
            remote_user: String::new(),
        };
        if matches!(p.sign_in, SignIn::LoginFlow) {
            // The same server and the same user as before.
            let url = self
                .rc
                .call("config/get", json!({ "name": id }))
                .ok()
                .and_then(|v| v["url"].as_str().map(String::from));
            let Some(server) = url.as_deref().and_then(crate::nextcloud::server_of) else {
                self.error(
                    Some(id),
                    t(
                        "Cannot sign in again: the rclone file has no valid server address \
                       for this account.",
                    )
                    .into(),
                );
                return;
            };
            run.webdav_url = url;
            return self.login_flow(run, server);
        }
        run.own_config = true;
        if let Err(e) = self.write_sign_in_config(id, client) {
            let _ = fs::remove_file(Settings::sign_in_config_file());
            self.error(
                Some(id),
                tf(
                    "Cannot sign in again: {error}",
                    &[("error", &format!("{e:#}"))],
                ),
            );
            return;
        }
        self.browser_sign_in(run, None);
    }

    /// Writes the file for a sign-in again (`SignInRun::own_config`): only
    /// the remote of the account, with the new `client`, if any.
    fn write_sign_in_config(&self, id: &str, client: Option<[String; 2]>) -> Result<()> {
        let mut remote = self.rc.call("config/get", json!({ "name": id }))?;
        for (k, v) in CLIENT_OPTIONS.iter().zip(client.into_iter().flatten()) {
            remote[*k] = v.into();
        }
        let file = Settings::sign_in_config_file();
        // `write_private` keeps the mode of a file that exists.
        let _ = fs::remove_file(&file);
        write_private(&file, remote_section(id, &remote).as_bytes())
    }

    /// Copies the result of a sign-in again (`SignInRun::own_config`) to the
    /// remote of the account, without another drive (`signed_in_options`).
    fn take_sign_in_config(&self, run: &mut SignInRun) -> Result<()> {
        let file = Settings::sign_in_config_file();
        let out = rclone_command(&self.binary)
            .arg("--config")
            .arg(&file)
            .args(["config", "dump"])
            .stdin(Stdio::null())
            .output();
        let _ = fs::remove_file(&file);
        let new: Value = serde_json::from_slice(&out?.stdout)?;
        let old = self.rc.call("config/get", json!({ "name": run.id }))?;
        let options = signed_in_options(&old, &new[&run.id]);
        // A token works only with the app that got it. If the new app cannot
        // read the files, the old one comes back with its token
        // (`restore_keys`).
        if options.iter().any(|(k, _)| CLIENT_OPTIONS.contains(k)) {
            run.old_keys = CLIENT_OPTIONS
                .into_iter()
                .chain(["token"])
                .map(|k| (k, old[k].as_str().unwrap_or_default().to_string()))
                .collect();
        }
        if options.is_empty() {
            return Ok(());
        }
        self.set_options(&run.id, &options)
    }

    /// Signs in with an OAuth app of the user (`SignIn::OwnClient`). A new
    /// account gets its rclone remote with the client ID and secret first,
    /// through the local API of rclone. That stops at the question of the
    /// browser sign-in, so `config reconnect` then signs in, as for a
    /// sign-in again.
    fn sign_in_with_client(
        &mut self,
        provider: String,
        account: Option<String>,
        [client_id, client_secret]: [String; 2],
    ) {
        let Some(p) = crate::providers::provider(&provider)
            .filter(|p| matches!(p.sign_in, SignIn::OwnClient { .. }))
        else {
            self.error(
                account.as_deref(),
                tf(
                    "DriveCraft does not support \"{provider}\".",
                    &[("provider", &provider)],
                ),
            );
            return;
        };
        let (client_id, client_secret) = (client_id.trim(), client_secret.trim());
        let keep = client_id.is_empty() && client_secret.is_empty();
        if let Some(id) = &account
            && keep
        {
            return self.sign_in_again(id, None);
        }
        if !crate::google::client_id(client_id) || !crate::google::client_secret(client_secret) {
            let text = t("The client ID or the client secret is not valid.");
            match &account {
                Some(id) => self.error(
                    Some(id),
                    tf("Cannot sign in again: {error}", &[("error", text)]),
                ),
                None => self.error(
                    None,
                    tf("Cannot connect the account: {error}", &[("error", text)]),
                ),
            }
            return;
        }
        let client = [client_id.to_string(), client_secret.to_string()];
        if let Some(id) = &account {
            // Only an account of this provider gets a new app.
            if self.settings.account(id).map(|a| a.provider.as_str()) != Some(p.id) {
                return;
            }
            return self.sign_in_again(id, Some(client));
        }
        if !p.available || self.sign_in_runs() {
            return;
        }
        let id = self.unused_remote(p.id);
        let mut parameters: serde_json::Map<String, Value> = p
            .options
            .iter()
            .map(|(k, v)| (k.to_string(), Value::from(*v)))
            .collect();
        for (k, v) in CLIENT_OPTIONS.iter().zip(client) {
            parameters.insert(k.to_string(), Value::from(v));
        }
        // Without a terminal, rclone stops at the first question ("Use web
        // browser to automatically authenticate?"), after it saved the
        // remote. DriveCraft does not answer it here: rclone would wait for
        // the browser in the rc server.
        let created = self.rc.call(
            "config/create",
            json!({
                "name": id,
                "type": p.backend,
                "parameters": parameters,
                "opt": { "nonInteractive": true },
            }),
        );
        let error = match &created {
            Ok(out) => out["Error"]
                .as_str()
                .filter(|e| !e.is_empty())
                .map(String::from),
            Err(e) => Some(format!("{e:#}")),
        };
        if let Some(e) = error {
            let _ = self.rc.call("config/delete", json!({ "name": id }));
            self.error(
                None,
                tf("Cannot connect the account: {error}", &[("error", &e)]),
            );
            return;
        }
        let run = SignInRun {
            id,
            provider,
            again: false,
            forget: Vec::new(),
            restart: false,
            state: None,
            stop: None,
            webdav_url: None,
            own_config: false,
            drives: Vec::new(),
            remote_path: String::new(),
            old_keys: Vec::new(),
            remote_user: String::new(),
        };
        self.browser_sign_in(run, None);
    }

    /// Starts a Login Flow sign-in (`SignIn::LoginFlow`). It can take
    /// minutes, so it runs on its own thread. `Command::LoginFlowOpen`
    /// gives the login page to the UI; `Command::LoginFlowResult` ends it.
    fn login_flow(&mut self, mut run: SignInRun, server: String) {
        let stop = Arc::new(AtomicBool::new(false));
        run.stop = Some(stop.clone());
        self.emit.send(Event::SignIn(SignInStep::Browser {
            account: run.account(),
            url: None,
        }));
        self.log(
            run.account().as_deref(),
            tf(
                "Sign in to {provider} in the browser window that opens.",
                &[("provider", provider_label(&run.provider))],
            ),
        );
        self.signing_in = Some(run);
        let tx = self.self_tx.clone();
        thread::spawn(move || {
            let result = (|| -> Result<(Login, String)> {
                let flow = crate::nextcloud::start(&server)?;
                let _ = tx.send(Command::LoginFlowOpen(flow.login.clone()));
                let login = crate::nextcloud::wait(&flow, SIGN_IN_TIMEOUT, &stop)?;
                let user_id = crate::nextcloud::user_id(&login)?;
                Ok((login, user_id))
            })()
            .map_err(|e| format!("{e:#}"));
            let _ = tx.send(Command::LoginFlowResult(result));
        });
    }

    fn login_flow_open(&mut self, url: String) {
        let Some(run) = self.signing_in.as_ref().filter(|r| r.stop.is_some()) else {
            return;
        };
        self.emit.send(Event::SignIn(SignInStep::Browser {
            account: run.account(),
            url: Some(url),
        }));
    }

    /// The user approved DriveCraft: the app password goes to rclone,
    /// through its API (never on a command line), in its obscured form.
    fn login_flow_done(&mut self, login: Login, user_id: String) {
        let Some(run) = self.signing_in.as_ref() else {
            return;
        };
        let Some(p) = crate::providers::provider(&run.provider) else {
            return;
        };
        let url = crate::nextcloud::webdav_url(&login.server, &user_id);
        if run.webdav_url.as_ref().is_some_and(|old| *old != url) {
            return self.sign_in_failed(
                "this is a different Nextcloud account. Sign in with the account that you \
                 used before."
                    .into(),
            );
        }
        let mut parameters = serde_json::Map::new();
        for (k, v) in p.options {
            parameters.insert(k.to_string(), json!(v));
        }
        parameters.insert("url".into(), json!(url));
        parameters.insert("user".into(), json!(login.user));
        parameters.insert("pass".into(), json!(login.app_password));
        let (id, again) = (run.id.clone(), run.again);
        self.emit.send(Event::SignIn(SignInStep::Working {
            account: run.account(),
        }));
        let opt = json!({ "nonInteractive": true, "obscure": true });
        let out = if again {
            self.rc.call(
                "config/update",
                json!({ "name": id, "parameters": parameters, "opt": opt }),
            )
        } else {
            self.rc.call(
                "config/create",
                json!({ "name": id, "type": p.backend, "parameters": parameters, "opt": opt }),
            )
        };
        self.config_answer(out);
    }

    /// Signs in with a password through the rclone config API. The answer
    /// of rclone can ask for a code (`answer_sign_in`).
    fn sign_in_with_password(
        &mut self,
        provider: String,
        account: Option<String>,
        user: String,
        password: String,
        code: String,
    ) {
        let Some(p) =
            crate::providers::provider(&provider).filter(|p| p.available || account.is_some())
        else {
            self.error(
                None,
                tf(
                    "DriveCraft does not support \"{provider}\".",
                    &[("provider", &provider)],
                ),
            );
            return;
        };
        let SignIn::Password {
            user_key,
            password_key,
            user_label,
            code: code_option,
            session_keys,
            ..
        } = p.sign_in
        else {
            self.error(
                None,
                tf(
                    "{provider} does not use a password.",
                    &[("provider", p.label)],
                ),
            );
            return;
        };
        if account
            .as_deref()
            .is_some_and(|id| self.settings.account(id).is_none())
        {
            return;
        }
        // A sync that runs uses the old sign-in. Its error would stop the
        // account again after a new sign-in that works.
        if account
            .as_deref()
            .is_some_and(|id| self.sync.as_ref().is_some_and(|s| s.account == id))
        {
            self.error(
                account.as_deref(),
                t("Wait until the sync is complete, then sign in again.").into(),
            );
            return;
        }
        let user = user.trim();
        if (account.is_none() && user.is_empty()) || password.is_empty() {
            self.error(
                account.as_deref(),
                tf(
                    "Type the password, and this value: {field}.",
                    &[("field", t(user_label))],
                ),
            );
            return;
        }
        let restart = !session_keys.is_empty() && account.is_some();
        if restart && self.sync.is_some() {
            // The new session needs a new rclone, and a sync uses it now.
            self.error(
                account.as_deref(),
                t("Wait until the sync is complete, then sign in again.").into(),
            );
            return;
        }
        if self.sign_in_runs() {
            return;
        }
        let mut parameters = serde_json::Map::new();
        for (k, v) in p.options {
            parameters.insert(k.to_string(), json!(v));
        }
        if !user.is_empty() {
            parameters.insert(user_key.into(), json!(user));
        }
        parameters.insert(password_key.into(), json!(password));
        let mut forget = vec![password_key];
        if let Some((key, _)) = code_option {
            forget.push(key);
            let code = code.trim();
            if !code.is_empty() {
                parameters.insert(key.into(), json!(code));
            }
        }
        let again = account.is_some();
        let id = match account {
            Some(id) => id,
            None => self.unused_remote(&provider),
        };
        let run = SignInRun {
            id: id.clone(),
            provider: provider.clone(),
            again,
            forget,
            restart,
            state: None,
            stop: None,
            webdav_url: None,
            own_config: false,
            drives: Vec::new(),
            remote_path: String::new(),
            old_keys: Vec::new(),
            remote_user: String::new(),
        };
        if again && !session_keys.is_empty() {
            // Without the old session, rclone signs in with the password.
            if let Err(e) = self
                .rc
                .call("config/unset", json!({ "name": id, "keys": session_keys }))
            {
                self.error(
                    Some(&id),
                    tf(
                        "Cannot remove the old session: {error}",
                        &[("error", &format!("{e:#}"))],
                    ),
                );
            }
        }
        self.emit.send(Event::SignIn(SignInStep::Working {
            account: run.account(),
        }));
        self.signing_in = Some(run);
        // `obscure`: rclone stores the password only in its obscured form.
        let opt = json!({ "nonInteractive": true, "obscure": true });
        let out = if again {
            self.rc.call(
                "config/update",
                json!({ "name": id, "parameters": parameters, "opt": opt }),
            )
        } else {
            self.rc.call(
                "config/create",
                json!({ "name": id, "type": p.backend, "parameters": parameters, "opt": opt }),
            )
        };
        self.config_answer(out);
    }

    /// True for an SFTP account on a Hetzner Storage Box.
    fn on_storage_box(&self, id: &str) -> bool {
        self.rc
            .call("config/get", json!({ "name": id }))
            .is_ok_and(|v| v["host"].as_str().is_some_and(crate::sftp::is_storage_box))
    }

    /// Signs in to an SFTP server (`SignIn::SshKey`): rclone connects with
    /// the password and keeps the host key, DriveCraft adds the key of this
    /// computer to the server, and rclone continues with the key only.
    fn sign_in_with_key(
        &mut self,
        provider: String,
        account: Option<String>,
        [server, folder]: [String; 2],
        user: String,
        password: String,
    ) {
        let Some(p) =
            crate::providers::provider(&provider).filter(|p| p.available || account.is_some())
        else {
            self.error(
                None,
                tf(
                    "DriveCraft does not support \"{provider}\".",
                    &[("provider", &provider)],
                ),
            );
            return;
        };
        let SignIn::SshKey { user_label, .. } = p.sign_in else {
            self.error(
                None,
                tf(
                    "{provider} does not use a password.",
                    &[("provider", p.label)],
                ),
            );
            return;
        };
        if account
            .as_deref()
            .is_some_and(|id| self.settings.account(id).is_none())
        {
            return;
        }
        // A sync that runs uses the old sign-in. Its error would stop the
        // account again after a new sign-in that works.
        if account
            .as_deref()
            .is_some_and(|id| self.sync.as_ref().is_some_and(|s| s.account == id))
        {
            self.error(
                account.as_deref(),
                t("Wait until the sync is complete, then sign in again.").into(),
            );
            return;
        }
        let user = user.trim();
        if (account.is_none() && user.is_empty()) || password.is_empty() {
            self.error(
                account.as_deref(),
                tf(
                    "Type the password, and this value: {field}.",
                    &[("field", t(user_label))],
                ),
            );
            return;
        }
        let mut parameters = serde_json::Map::new();
        let mut remote_path = String::new();
        if account.is_none() {
            // Only one folder syncs, never the whole home folder.
            let Some(folder) = crate::sftp::folder(&folder) else {
                self.error(
                    None,
                    t("Cannot connect the account. The folder on the server is not valid.").into(),
                );
                return;
            };
            remote_path = folder;
            // An account that signs in again keeps its server.
            let address = p.field.as_ref().and_then(|f| f.accept(&server));
            let Some((host, port)) = address.as_deref().and_then(crate::sftp::server) else {
                self.error(
                    None,
                    t("Cannot connect the account. The server address is not valid.").into(),
                );
                return;
            };
            // A Hetzner Storage Box: port 23 reads keys in the OpenSSH format
            // (port 22 needs RFC 4716). No `md5sum` after each upload: Hetzner
            // reports checksum errors at its limit of 10 connections, and
            // bisync needs only sizes and modification times.
            let storage_box = crate::sftp::is_storage_box(&host);
            let port = match port {
                None | Some(22) if storage_box => Some(23),
                port => port,
            };
            if storage_box {
                parameters.insert("disable_hashcheck".into(), json!("true"));
            }
            for (k, v) in p.options {
                parameters.insert(k.to_string(), json!(v));
            }
            parameters.insert("host".into(), json!(host));
            if let Some(port) = port {
                parameters.insert("port".into(), json!(port.to_string()));
            }
            parameters.insert("user".into(), json!(user));
            // rclone keeps the host key of the first connection in
            // `host_keys`, and refuses a different key later.
            parameters.insert("pin_host_key".into(), json!("true"));
        }
        parameters.insert("pass".into(), json!(password));
        if self.sign_in_runs() {
            return;
        }
        let again = account.is_some();
        let id = match account {
            Some(id) => id,
            None => self.unused_remote(&provider),
        };
        if !again {
            // A key file of an old account with the same remote name.
            let _ = fs::remove_file(crate::sftp::key_file(&Settings::dir(), &id));
        }
        let run = SignInRun {
            id: id.clone(),
            provider,
            again,
            forget: vec!["pass"],
            restart: false,
            state: None,
            stop: None,
            webdav_url: None,
            own_config: false,
            drives: Vec::new(),
            remote_path: remote_path.clone(),
            old_keys: Vec::new(),
            remote_user: String::new(),
        };
        self.emit.send(Event::SignIn(SignInStep::Working {
            account: run.account(),
        }));
        self.signing_in = Some(run);
        if again {
            // rclone reads the key file before it tries the password: a
            // missing or broken key file would stop each try. Until the key
            // works again, rclone signs in with the password only.
            let _ = self
                .rc
                .call("config/unset", json!({ "name": id, "keys": ["key_file"] }));
        }
        // `obscure`: rclone stores the password only in its obscured form,
        // until `add_device_key` removes it.
        let opt = json!({ "nonInteractive": true, "obscure": true });
        let out = if again {
            self.rc.call(
                "config/update",
                json!({ "name": id, "parameters": parameters, "opt": opt }),
            )
        } else {
            self.rc.call(
                "config/create",
                json!({ "name": id, "type": p.backend, "parameters": parameters, "opt": opt }),
            )
        };
        let made = match out.and_then(|_| self.add_device_key(&id, again)) {
            Err(e) => Err(e),
            Ok(_) if again => Ok(()),
            // A new account: its folder must exist before the first sync.
            Ok(added) => {
                let made = crate::sftp::make_folder(&self.rc, &id, &remote_path);
                // The account does not come: its key must not stay on the
                // server.
                if made.is_err()
                    && let Some(public) = added
                {
                    self.remove_new_key(&id, &public);
                }
                made
            }
        };
        match made {
            Ok(()) => {
                // `add_device_key` removed the password already.
                if let Some(run) = self.signing_in.as_mut() {
                    run.forget.clear();
                }
                self.sign_in_complete();
            }
            Err(e) => {
                let key_file = crate::sftp::key_file(&Settings::dir(), &id);
                if again && key_file.exists() {
                    // The key of the account before this sign-in.
                    let _ = self.set_options(&id, &[("key_file", key_file.display().to_string())]);
                }
                self.sign_in_failed(crate::sftp::sign_in_error(&format!("{e:#}")));
            }
        }
    }

    /// Removes the key that a failed sign-in of a new account added to the
    /// server. The key of this computer still works for that.
    fn remove_new_key(&mut self, id: &str, public: &str) {
        let host = self
            .rc
            .call("config/get", json!({ "name": id }))
            .ok()
            .and_then(|v| v["host"].as_str().map(String::from))
            .unwrap_or_default();
        let result = crate::sftp::TempDir::new(&Settings::dir(), id)
            .and_then(|tmp| crate::sftp::uninstall_key(&self.rc, id, public, tmp.path()));
        if let Err(e) = result {
            self.error(
                None,
                tf(
                    "Cannot remove the key of this computer from .ssh/authorized_keys on the \
                     server of \"{name}\": {error}",
                    &[
                        ("name", &host),
                        ("error", &crate::sftp::sign_in_error(&format!("{e:#}"))),
                    ],
                ),
            );
        }
    }

    /// Connects with the password, adds the key of this computer to
    /// `.ssh/authorized_keys` on the server, removes the password, and
    /// connects with the key. Gives the public key when this sign-in added
    /// it to the server.
    fn add_device_key(&mut self, id: &str, again: bool) -> Result<Option<String>> {
        // A cached remote of an account that signs in again has no password.
        let _ = self.rc.call("fscache/clear", json!({}));
        crate::sftp::check_connection(&self.rc, id)?;
        let remote = self.rc.call("config/get", json!({ "name": id }))?;
        let host = remote["host"].as_str().unwrap_or_default().to_string();
        if !again {
            let keys = remote["host_keys"].as_str().unwrap_or_default();
            let Some(fingerprint) = crate::sftp::fingerprint(keys) else {
                bail!(t("rclone did not keep the key of the server"));
            };
            self.rc.call(
                "config/unset",
                json!({ "name": id, "keys": ["pin_host_key"] }),
            )?;
            self.log(
                None,
                tf(
                    "The key of the server {server} is {fingerprint}. DriveCraft refuses a \
                     different key later.",
                    &[("server", &host), ("fingerprint", &fingerprint)],
                ),
            );
        }
        let tmp = crate::sftp::TempDir::new(&Settings::dir(), id)?;
        // Before the first upload (`authorized_keys`). A Storage Box has no
        // hash check already. An account that signs in again keeps its
        // settings.
        if !again
            && remote["disable_hashcheck"].as_str() != Some("true")
            && crate::sftp::hash_check_fails(&self.rc, id, tmp.path())?
        {
            self.set_options(id, &[("disable_hashcheck", "true".to_string())])?;
            let _ = self.rc.call("fscache/clear", json!({}));
            self.log(
                None,
                tf(
                    "The server {server} does not give the correct hashes of its files. \
                     DriveCraft compares only sizes and modification times.",
                    &[("server", &host)],
                ),
            );
        }
        let key_file = crate::sftp::key_file(&Settings::dir(), id);
        let public = crate::sftp::device_key(&key_file)?;
        let added = crate::sftp::install_key(&self.rc, id, &public, tmp.path())?;
        if added {
            self.log(
                again.then_some(id),
                tf(
                    "DriveCraft added a key for this computer to .ssh/authorized_keys on {server}.",
                    &[("server", &host)],
                ),
            );
        }
        // From now on, rclone signs in with the key only.
        let key_only = self
            .set_options(id, &[("key_file", key_file.display().to_string())])
            .and_then(|()| {
                self.rc
                    .call("config/unset", json!({ "name": id, "keys": ["pass"] }))
            })
            .and_then(|_| {
                let _ = self.rc.call("fscache/clear", json!({}));
                crate::sftp::check_connection(&self.rc, id)
            });
        if let Err(e) = key_only {
            // A new account does not come, and the sign-in deletes the key
            // file: remove the key from the server with the password (rclone
            // keeps it obscured, and takes the obscured value back).
            if added && !again {
                let _ = self
                    .rc
                    .call("config/unset", json!({ "name": id, "keys": ["key_file"] }));
                if let Some(pass) = remote["pass"].as_str() {
                    let _ = self.set_options(id, &[("pass", pass.to_string())]);
                }
                self.remove_new_key(id, &public);
            }
            return Err(if crate::sftp::refused(&format!("{e:#}")) {
                anyhow!(t(
                    "the server did not accept the key of this computer. Make sure that the \
                     server allows SSH keys."
                ))
            } else {
                e
            });
        }
        Ok(added.then_some(public))
    }

    /// Signs in to S3 storage with an access key (`SignIn::Keys`). The keys
    /// go to rclone through its API, never on a command line. A new account
    /// gets the server, the region, and the bucket; an account that signs in
    /// again gets only new keys. `sign_in_complete` then checks the bucket.
    fn sign_in_with_keys(
        &mut self,
        provider: String,
        account: Option<String>,
        [endpoint, region, bucket]: [String; 3],
        key_id: String,
        secret: String,
    ) {
        let Some(p) =
            crate::providers::provider(&provider).filter(|p| p.available || account.is_some())
        else {
            self.error(
                None,
                tf(
                    "DriveCraft does not support \"{provider}\".",
                    &[("provider", &provider)],
                ),
            );
            return;
        };
        if !matches!(p.sign_in, SignIn::Keys) {
            self.error(
                None,
                tf(
                    "{provider} does not use an access key.",
                    &[("provider", p.label)],
                ),
            );
            return;
        }
        if !self.may_sign_in_with_keys(account.as_deref()) {
            return;
        }
        let key_id = key_id.trim();
        if !crate::s3::key_id(key_id) || secret.trim().is_empty() {
            self.error(
                account.as_deref(),
                t("Type the access key ID and the secret access key.").into(),
            );
            return;
        }
        let mut parameters = serde_json::Map::new();
        let mut remote_path = String::new();
        if account.is_none() {
            let place = crate::s3::endpoint(&endpoint).zip(crate::s3::region(&region));
            let Some(((endpoint, region), bucket)) = place.zip(crate::s3::bucket_path(&bucket))
            else {
                self.error(
                    None,
                    t(
                        "Cannot connect the account. Check the server address, the region, \
                       and the bucket.",
                    )
                    .into(),
                );
                return;
            };
            let region = if region.is_empty() {
                crate::s3::region_of(&endpoint).unwrap_or_default()
            } else {
                region
            };
            for (k, v) in p.options {
                parameters.insert(k.to_string(), json!(v));
            }
            parameters.insert("provider".into(), json!(crate::s3::vendor(&endpoint)));
            parameters.insert("endpoint".into(), json!(endpoint));
            if !region.is_empty() {
                parameters.insert("region".into(), json!(region));
            }
            remote_path = bucket;
        }
        parameters.insert("access_key_id".into(), json!(key_id));
        parameters.insert("secret_access_key".into(), json!(secret.trim()));
        self.start_key_sign_in(
            p,
            account,
            parameters,
            [remote_path, String::new()],
            &["access_key_id", "secret_access_key"],
        );
    }

    /// Signs in with an API key (`SignIn::ApiKey`, pixeldrain). The key goes
    /// to rclone through its API, never on a command line.
    /// `sign_in_complete` then lists the root with it.
    fn sign_in_with_api_key(&mut self, provider: String, account: Option<String>, key: String) {
        let Some(p) =
            crate::providers::provider(&provider).filter(|p| p.available || account.is_some())
        else {
            self.error(
                None,
                tf(
                    "DriveCraft does not support \"{provider}\".",
                    &[("provider", &provider)],
                ),
            );
            return;
        };
        let SignIn::ApiKey { key: option, .. } = p.sign_in else {
            self.error(
                None,
                tf(
                    "{provider} does not use an API key.",
                    &[("provider", p.label)],
                ),
            );
            return;
        };
        if !self.may_sign_in_with_keys(account.as_deref()) {
            return;
        }
        let key = key.trim();
        if !crate::pixeldrain::api_key(key) {
            self.error(account.as_deref(), t("Type the API key.").into());
            return;
        }
        if self.sign_in_runs() {
            return;
        }
        // Ask pixeldrain first: a key that does not work never goes to the
        // rclone file, and a sign-in again must give the same user.
        self.emit.send(Event::SignIn(SignInStep::Working {
            account: account.clone(),
        }));
        let user = crate::pixeldrain::user(key);
        self.emit.send(Event::SignIn(SignInStep::Idle));
        let user = match user {
            Ok(user) => user,
            Err(e) => {
                let e = format!("{e:#}");
                let text = match account {
                    Some(_) => tf("Cannot sign in again: {error}", &[("error", &e)]),
                    None => tf("Cannot connect the account: {error}", &[("error", &e)]),
                };
                self.error(account.as_deref(), text);
                return;
            }
        };
        let old_user = account
            .as_deref()
            .and_then(|id| self.settings.account(id))
            .map(|a| a.remote_user.clone())
            .unwrap_or_default();
        if !old_user.is_empty() && old_user != user {
            self.error(
                account.as_deref(),
                tf(
                    "This API key is of the pixeldrain user \"{user}\", not of \"{old}\". \
                     Sign in again with a key of \"{old}\". To sync the files of \"{user}\", \
                     add a new account.",
                    &[("user", &user), ("old", &old_user)],
                ),
            );
            return;
        }
        let mut parameters = serde_json::Map::new();
        if account.is_none() {
            for (k, v) in p.options {
                parameters.insert(k.to_string(), json!(v));
            }
        }
        parameters.insert(option.into(), json!(key));
        self.start_key_sign_in(p, account, parameters, [String::new(), user], &[option]);
    }

    /// Signs in with an app password (`SignIn::AppPassword`, Koofr). It goes
    /// to rclone through its API, never on a command line, and rclone stores
    /// it obscured. `sign_in_complete` then lists the root with it. An
    /// account that signs in again keeps its user: a different user has
    /// different files.
    fn sign_in_with_app_password(
        &mut self,
        provider: String,
        account: Option<String>,
        user: String,
        password: String,
    ) {
        let Some(p) =
            crate::providers::provider(&provider).filter(|p| p.available || account.is_some())
        else {
            self.error(
                None,
                tf(
                    "DriveCraft does not support \"{provider}\".",
                    &[("provider", &provider)],
                ),
            );
            return;
        };
        let SignIn::AppPassword {
            user_key,
            password_key,
            ..
        } = p.sign_in
        else {
            self.error(
                None,
                tf(
                    "{provider} does not use an app password.",
                    &[("provider", p.label)],
                ),
            );
            return;
        };
        if !self.may_sign_in_with_keys(account.as_deref()) {
            return;
        }
        let (user, password) = (user.trim(), password.trim());
        if (account.is_none() && !crate::koofr::email(user))
            || !crate::koofr::app_password(password)
        {
            self.error(
                account.as_deref(),
                t("Type the email and the app password.").into(),
            );
            return;
        }
        let mut parameters = serde_json::Map::new();
        let mut remote_user = String::new();
        if account.is_none() {
            for (k, v) in p.options {
                parameters.insert(k.to_string(), json!(v));
            }
            parameters.insert(user_key.into(), json!(user));
            remote_user = user.to_string();
        }
        parameters.insert(password_key.into(), json!(password));
        self.start_key_sign_in(
            p,
            account,
            parameters,
            [String::new(), remote_user],
            &[password_key],
        );
    }

    /// Signs in to a network share (`SignIn::Share`, SMB). The password goes
    /// to rclone through its API, never on a command line, and rclone stores
    /// it obscured. `sign_in_complete` then lists the share with it.
    fn sign_in_to_share(
        &mut self,
        provider: String,
        account: Option<String>,
        [server, share, user]: [String; 3],
        password: String,
    ) {
        let Some(p) = crate::providers::provider(&provider).filter(|p| {
            matches!(p.sign_in, SignIn::Share { .. }) && (p.available || account.is_some())
        }) else {
            self.error(
                None,
                tf(
                    "DriveCraft does not support \"{provider}\".",
                    &[("provider", &provider)],
                ),
            );
            return;
        };
        if !self.may_sign_in_with_keys(account.as_deref()) {
            return;
        }
        let new_user = crate::smb::user(&user);
        if (account.is_none() && new_user.is_none()) || !crate::smb::password(&password) {
            self.error(
                account.as_deref(),
                t("Type the user name and the password.").into(),
            );
            return;
        }
        let mut parameters = serde_json::Map::new();
        let mut place = [String::new(), String::new()];
        if account.is_none()
            && let Some((domain, name)) = new_user
        {
            let Some(((host, port), share)) =
                crate::smb::server(&server).zip(crate::smb::share_path(&share))
            else {
                self.error(
                    None,
                    t("Cannot connect the account. Check the server address and the share.").into(),
                );
                return;
            };
            for (k, v) in p.options {
                parameters.insert(k.to_string(), json!(v));
            }
            parameters.insert("host".into(), json!(host));
            parameters.insert("port".into(), json!(port.to_string()));
            parameters.insert("user".into(), json!(name));
            if let Some(domain) = domain {
                parameters.insert("domain".into(), json!(domain));
            }
            place = [share, user.trim().to_string()];
        }
        parameters.insert("pass".into(), json!(password));
        self.start_key_sign_in(p, account, parameters, place, &["pass"]);
    }

    /// False when a sign-in with keys cannot start for `account` (None for a
    /// new account): the account does not exist, or it syncs now.
    fn may_sign_in_with_keys(&mut self, account: Option<&str>) -> bool {
        if account.is_some_and(|id| self.settings.account(id).is_none()) {
            return false;
        }
        // A sync that runs uses the old sign-in. Its error would stop the
        // account again after a new sign-in that works.
        if account.is_some_and(|id| self.sync.as_ref().is_some_and(|s| s.account == id)) {
            self.error(
                account,
                t("Wait until the sync is complete, then sign in again.").into(),
            );
            return false;
        }
        true
    }

    /// Sends the keys of a sign-in with keys (`SignIn::Keys`,
    /// `SignIn::ApiKey`, `SignIn::AppPassword`, `SignIn::Share`) to rclone,
    /// with the `Account::remote_path` and the `Account::remote_user` of a new
    /// account. `key_names` are the rclone
    /// options of the keys: an account that signs in again gets the old
    /// values back if the new keys do not work (`restore_keys`).
    fn start_key_sign_in(
        &mut self,
        p: &Provider,
        account: Option<String>,
        parameters: serde_json::Map<String, Value>,
        [remote_path, remote_user]: [String; 2],
        key_names: &[&'static str],
    ) {
        if self.sign_in_runs() {
            return;
        }
        let again = account.is_some();
        let id = match account {
            Some(id) => id,
            None => self.unused_remote(p.id),
        };
        // The keys before a sign-in again: they come back if the new keys
        // cannot read the remote (`restore_keys`).
        let mut old_keys = Vec::new();
        if again {
            match self.rc.call("config/get", json!({ "name": id })) {
                Ok(remote) => {
                    old_keys = key_names
                        .iter()
                        .filter_map(|&k| remote[k].as_str().map(|v| (k, v.to_string())))
                        .collect();
                }
                Err(e) => {
                    self.error(
                        Some(&id),
                        tf(
                            "Cannot sign in again: {error}",
                            &[("error", &format!("{e:#}"))],
                        ),
                    );
                    return;
                }
            }
        }
        let run = SignInRun {
            id: id.clone(),
            provider: p.id.to_string(),
            again,
            forget: Vec::new(),
            restart: false,
            state: None,
            stop: None,
            webdav_url: None,
            own_config: false,
            drives: Vec::new(),
            remote_path,
            old_keys,
            remote_user,
        };
        self.emit.send(Event::SignIn(SignInStep::Working {
            account: run.account(),
        }));
        self.signing_in = Some(run);
        // `obscure` changes only the password options of rclone (Koofr, SMB).
        // Without it, rclone keeps a password that looks obscured as it is.
        let opt = json!({ "nonInteractive": true, "obscure": true });
        let out = if again {
            self.rc.call(
                "config/update",
                json!({ "name": id, "parameters": parameters, "opt": opt }),
            )
        } else {
            self.rc.call(
                "config/create",
                json!({ "name": id, "type": p.backend, "parameters": parameters, "opt": opt }),
            )
        };
        self.config_answer(out);
    }

    /// Lists the remote of a sign-in with keys, so that a wrong key stops the
    /// sign-in with a clear reason. S3: the bucket (or the folder in it), so
    /// that a wrong region or a missing bucket stops it too. A folder that
    /// does not exist yet is accepted: S3 has no real folders, and the first
    /// upload makes it. SMB: the share, or the folder in it, which must exist.
    /// pixeldrain and Koofr: the root.
    fn check_keys(&mut self, run: &SignInRun) -> Result<(), String> {
        let remote_path = if run.again {
            self.settings
                .account(&run.id)
                .map(|a| a.remote_path.clone())
                .unwrap_or_default()
        } else {
            run.remote_path.clone()
        };
        // One try only, with a time limit: a wrong server address must not
        // keep the engine waiting for minutes.
        let fs = crate::settings::remote_fs(&run.id, &remote_path);
        let deadline = Instant::now() + KEY_CHECK_TIME;
        let request = json!({
            "fs": fs,
            "remote": "",
            "opt": { "dirsOnly": true },
            "_config": { "LowLevelRetries": 1 },
        });
        let result = self.call_before("operations/list", request, deadline);
        // rclone keeps this remote in memory, and the syncs need more tries.
        let _ = self.rc.call("fscache/clear", json!({}));
        let explain = match crate::providers::provider(&run.provider).map(|p| &p.sign_in) {
            Some(SignIn::ApiKey { .. }) => crate::pixeldrain::explain,
            Some(SignIn::AppPassword { .. }) => crate::koofr::explain,
            Some(SignIn::Share { .. }) => crate::smb::explain,
            _ => crate::s3::explain,
        };
        match result {
            None => {
                // Koofr and pixeldrain have a text of their own.
                let reason = explain("dial tcp").unwrap_or(NO_CONNECTION);
                Err(t(reason).into())
            }
            Some(result) => result.map_err(|e| explain(&e).map_or(e, |r| t(r).into())),
        }
    }

    /// Writes back the keys of an account that signed in again with keys
    /// that do not work (`SignInRun::old_keys`).
    fn restore_keys(&mut self, run: &SignInRun) {
        if run.old_keys.is_empty() {
            return;
        }
        if let Err(e) = self.set_options(&run.id, &run.old_keys) {
            self.error(
                Some(&run.id),
                tf(
                    "Cannot restore the old keys: {error}",
                    &[("error", &format!("{e:#}"))],
                ),
            );
        }
    }

    /// Sends the answer of the user to the question of rclone.
    fn answer_sign_in(&mut self, answer: String) {
        let Some(run) = self.signing_in.as_mut() else {
            return;
        };
        let Some(state) = run.state.take() else {
            return;
        };
        let account = run.account();
        self.emit
            .send(Event::SignIn(SignInStep::Working { account }));
        let out = self.config_continue(&state, answer.trim());
        self.config_answer(out);
    }

    fn config_continue(&mut self, state: &str, result: &str) -> Result<Value> {
        let id = self
            .signing_in
            .as_ref()
            .map(|r| r.id.clone())
            .unwrap_or_default();
        self.rc.call(
            "config/update",
            json!({
                "name": id,
                "parameters": {},
                "opt": { "nonInteractive": true, "continue": true, "state": state, "result": result },
            }),
        )
    }

    /// Follows the answers of rclone until it asks the user, or until the
    /// configuration is complete.
    fn config_answer(&mut self, mut out: Result<Value>) {
        // A limit, so that an unexpected loop of rclone cannot hang.
        for _ in 0..10 {
            let step = match &out {
                Ok(v) => config_step(v),
                Err(e) => return self.sign_in_failed(format!("{e:#}")),
            };
            match step {
                ConfigStep::Done => return self.sign_in_complete(),
                ConfigStep::Next { state, result } => out = self.config_continue(&state, &result),
                ConfigStep::Ask {
                    state,
                    name,
                    help,
                    error,
                } => {
                    let Some(run) = self.signing_in.as_mut() else {
                        return;
                    };
                    run.state = Some(state);
                    let account = run.account();
                    self.emit.send(Event::SignIn(SignInStep::Question {
                        account,
                        name,
                        help,
                        error,
                    }));
                    return;
                }
            }
        }
        self.sign_in_failed(t("rclone did not finish the sign-in.").into());
    }

    fn cancel_sign_in(&mut self) {
        // The thread of a sign-in in the browser stops (and stops rclone),
        // and its result ends the sign-in.
        if let Some(stop) = self.signing_in.as_ref().and_then(|r| r.stop.as_ref()) {
            stop.store(true, Ordering::Relaxed);
            return;
        }
        if self
            .signing_in
            .as_ref()
            .is_some_and(|r| r.state.is_some() || !r.drives.is_empty())
        {
            self.sign_in_failed(t("You stopped the sign-in.").into());
        }
    }

    fn sign_in_failed(&mut self, e: String) {
        let Some(run) = self.signing_in.take() else {
            return;
        };
        self.emit.send(Event::SignIn(SignInStep::Idle));
        if run.again {
            self.restore_keys(&run);
            if run.own_config {
                let _ = fs::remove_file(Settings::sign_in_config_file());
            }
            self.forget_password(&run);
            self.error(
                Some(&run.id),
                tf("Cannot sign in again: {error}", &[("error", &e)]),
            );
        } else {
            // No remote without an account: the next sign-in starts clean.
            let _ = self.rc.call("config/delete", json!({ "name": run.id }));
            let _ = fs::remove_file(crate::sftp::key_file(&Settings::dir(), &run.id));
            self.error(
                None,
                tf("Cannot connect the account: {error}", &[("error", &e)]),
            );
        }
    }

    /// True when a new OneDrive sign-in stopped at a config error after the
    /// user approved it, and the remote already has its token. Without a
    /// terminal, rclone takes the first drive of `/me/drives`. When that drive
    /// fails ("Failed to query root for drive"), rclone stops. The token is
    /// saved (each value goes to `rclone.conf` at once), but `drive_id` and
    /// `drive_type` are not (the source of rclone v1.76.0). Then
    /// `find_drives` gives the drives, and the remote must get one of them
    /// (`has_drive`).
    fn token_survived(&mut self) -> bool {
        let Some(run) = self.signing_in.as_ref() else {
            return false;
        };
        let stopped = run.stop.as_ref().is_some_and(|s| s.load(Ordering::Relaxed));
        if !may_find_drive_after_error(&run.provider, run.again, stopped) {
            return false;
        }
        // The error is already in the rclone log (`config_error`).
        self.rc
            .call("config/get", json!({ "name": run.id }))
            .ok()
            .is_some_and(|v| v["token"].as_str().is_some_and(|t| !t.is_empty()))
    }

    /// The provider accepted the sign-in.
    fn sign_in_complete(&mut self) {
        let Some(run) = self.signing_in.take() else {
            return;
        };
        // S3: the keys must read the bucket. DriveCraft never makes one.
        // pixeldrain: the API key must read the filesystem. Koofr: the app
        // password must read the root. SMB: the user must read the share.
        if crate::providers::provider(&run.provider).is_some_and(|p| {
            matches!(
                p.sign_in,
                SignIn::Keys
                    | SignIn::ApiKey { .. }
                    | SignIn::AppPassword { .. }
                    | SignIn::Share { .. }
            )
        }) && let Err(e) = self.check_keys(&run)
        {
            self.signing_in = Some(run);
            return self.sign_in_failed(e);
        }
        // A new kDrive or OneDrive account needs its drive first. A sign-in
        // again keeps the drive of the account (`signed_in_options`).
        if !run.again && matches!(run.provider.as_str(), "kdrive" | "onedrive") {
            return self.find_drives(run);
        }
        self.sign_in_accepted(run);
    }

    /// Asks the provider for the drives of a new account (`kdrive.rs`,
    /// `onedrive.rs`). One drive: the account uses it. More: the user
    /// selects one.
    fn find_drives(&mut self, mut run: SignInRun) {
        self.emit.send(Event::SignIn(SignInStep::Working {
            account: run.account(),
        }));
        let remote = self
            .rc
            .call("config/get", json!({ "name": run.id }))
            .unwrap_or(Value::Null);
        let token = remote["token"].as_str().map(String::from);
        let onedrive = run.provider == "onedrive";
        let drives: Result<Vec<DriveChoice>> = match (token, onedrive) {
            (Some(token), true) => crate::onedrive::drives(&token).map(|drives| {
                drives
                    .into_iter()
                    .map(|d| DriveChoice {
                        options: vec![("drive_id", d.id.clone()), ("drive_type", d.drive_type)],
                        drive: Drive {
                            id: d.id,
                            name: d.name,
                        },
                    })
                    .collect()
            }),
            (Some(token), false) => crate::kdrive::drives(&token).map(|drives| {
                drives
                    .into_iter()
                    .map(|d| DriveChoice {
                        options: vec![("drive_id", d.id.clone())],
                        drive: d,
                    })
                    .collect()
            }),
            (None, true) => Err(anyhow!(t("the OneDrive token is not valid"))),
            (None, false) => Err(anyhow!(t("the kDrive token is not valid"))),
        };
        // The thread of the browser sign-in ended: Cancel must not wait for
        // it (`cancel_sign_in`).
        run.stop = None;
        match drives {
            // rclone selected a drive already: the first one of the list.
            // After a config error (`token_survived`), the remote can have
            // no drive, and the account cannot sync: the sign-in fails.
            Err(e) if onedrive && has_drive(&remote) => {
                self.log(
                    None,
                    tf(
                        "Cannot read the drives of your OneDrive: {error}. DriveCraft uses \
                       the first drive of the account.",
                        &[("error", &format!("{e:#}"))],
                    ),
                );
                self.sign_in_accepted(run);
            }
            Err(e) => {
                self.signing_in = Some(run);
                self.sign_in_failed(format!("{e:#}"));
            }
            Ok(drives) if drives.is_empty() => {
                self.signing_in = Some(run);
                self.sign_in_failed(t("this Infomaniak account has no kDrive").into());
            }
            Ok(mut drives) if drives.len() == 1 => {
                let options = drives.remove(0).options;
                self.set_drive(run, &options);
            }
            Ok(drives) => {
                let account = run.account();
                let provider = run.provider.clone();
                let list = drives.iter().map(|c| c.drive.clone()).collect();
                run.drives = drives;
                self.signing_in = Some(run);
                self.emit.send(Event::SignIn(SignInStep::Choose {
                    account,
                    provider,
                    drives: list,
                }));
            }
        }
    }

    /// The user selected a drive in `SignInStep::Choose`.
    fn choose_drive(&mut self, drive: String) {
        let Some(run) = self.signing_in.take() else {
            return;
        };
        let Some(options) = run
            .drives
            .iter()
            .find(|c| c.drive.id == drive)
            .map(|c| c.options.clone())
        else {
            self.signing_in = Some(run);
            return;
        };
        self.emit.send(Event::SignIn(SignInStep::Working {
            account: run.account(),
        }));
        self.set_drive(run, &options);
    }

    /// Writes the drive to the remote, then the sign-in continues.
    fn set_drive(&mut self, mut run: SignInRun, options: &[(&'static str, String)]) {
        run.drives.clear();
        if let Err(e) = self.set_options(&run.id, options) {
            self.signing_in = Some(run);
            return self.sign_in_failed(format!("{e:#}"));
        }
        self.sign_in_accepted(run);
    }

    /// The sign-in is complete: a new account is added, or the account
    /// that signed in again continues to sync.
    fn sign_in_accepted(&mut self, run: SignInRun) {
        if run.provider == "iclouddrive" {
            self.log(
                run.account().as_deref(),
                t(
                    "If your iPhone asks for access to your iCloud data on the web, select \
                   \"Allow\" one time. Then wait: Apple can take a minute.",
                )
                .into(),
            );
        }
        // The spinner stays until the first folder list works: with
        // Advanced Data Protection, it waits for the iPhone.
        self.emit.send(Event::SignIn(SignInStep::Working {
            account: run.account(),
        }));
        self.sign_in_finish(run);
        self.emit.send(Event::SignIn(SignInStep::Idle));
    }

    /// Writes options to the remote. Non-interactive: rclone saves the
    /// values, then returns its next question about the token (OneDrive:
    /// "Already have a token - refresh?", kDrive: "Token already
    /// configured - replace it?"). DriveCraft ignores the question, so the
    /// token stays (tested with v1.76.0).
    fn set_options(&self, id: &str, options: &[(&str, String)]) -> Result<()> {
        let parameters: serde_json::Map<String, Value> = options
            .iter()
            .map(|(k, v)| (k.to_string(), Value::from(v.as_str())))
            .collect();
        self.rc.call(
            "config/update",
            json!({ "name": id, "parameters": parameters, "opt": { "nonInteractive": true } }),
        )?;
        let _ = self.rc.call("fscache/clear", json!({}));
        Ok(())
    }

    fn sign_in_finish(&mut self, mut run: SignInRun) {
        if !run.again {
            if let Err(e) = self.add_account(
                run.id.clone(),
                run.provider.clone(),
                run.remote_path.clone(),
            ) {
                let _ = self.rc.call("config/delete", json!({ "name": run.id }));
                self.error(
                    None,
                    tf(
                        "Cannot connect the account: {error}",
                        &[("error", &format!("{e:#}"))],
                    ),
                );
                return;
            }
            if !run.remote_user.is_empty()
                && let Some(a) = self.settings.account_mut(&run.id)
            {
                a.remote_user = run.remote_user.clone();
                self.save();
            }
            self.forget_password(&run);
            return;
        }
        // A cached remote can still have the old session. rclone keeps the
        // session of some providers in memory, so it starts again (no sync
        // runs: `sign_in_with_password` checks that).
        if run.restart && self.sync.is_none() {
            self.restart_rclone();
        }
        if run.own_config
            && let Err(e) = self.take_sign_in_config(&mut run)
        {
            // The update can fail after it wrote a part of the values.
            self.restore_keys(&run);
            self.forget_password(&run);
            self.error(
                Some(&run.id),
                tf(
                    "Cannot sign in again: {error}",
                    &[("error", &format!("{e:#}"))],
                ),
            );
            return;
        }
        let _ = self.rc.call("fscache/clear", json!({}));
        if let Err(e) = self.list_dir(&run.id, "") {
            self.restore_keys(&run);
            self.forget_password(&run);
            self.error(
                Some(&run.id),
                tf(
                    "Cannot sign in again: {error}",
                    &[("error", &format!("{e:#}"))],
                ),
            );
            return;
        }
        self.forget_password(&run);
        let Some(a) = self.settings.account_mut(&run.id) else {
            return;
        };
        a.needs_sign_in = false;
        if !run.remote_user.is_empty() {
            a.remote_user = run.remote_user.clone();
        }
        let name = a.name.clone();
        self.save();
        self.log(
            Some(&run.id),
            tf(
                "You signed in to \"{name}\" again. The sync continues.",
                &[("name", &name)],
            ),
        );
        self.mark_due(&run.id);
        self.refresh_about(&run.id);
    }

    /// Removes the password from the rclone file. rclone continues with
    /// the session of the provider (see `SignIn::Password`).
    fn forget_password(&mut self, run: &SignInRun) {
        if run.forget.is_empty() {
            return;
        }
        if let Err(e) = self.rc.call(
            "config/unset",
            json!({ "name": run.id, "keys": run.forget }),
        ) {
            self.error(
                None,
                tf(
                    "Cannot remove the password from the rclone file: {error}",
                    &[("error", &format!("{e:#}"))],
                ),
            );
        }
    }

    /// A sign-in that did not end (DriveCraft quit or crashed during it) can
    /// leave a password in the rclone file. At each start, DriveCraft
    /// removes it, and removes the remote of a new account that never
    /// connected. So the promise "DriveCraft does not save your password"
    /// holds also after a crash.
    fn forget_stale_passwords(&mut self) {
        let Ok(dump) = self.rc.call("config/dump", json!({})) else {
            return;
        };
        let Some(remotes) = dump.as_object() else {
            return;
        };
        for (name, values) in remotes {
            let Some(p) = values["type"]
                .as_str()
                .and_then(|t| provider_of_remote(t, values["vendor"].as_str()))
            else {
                continue;
            };
            // The S3 or pixeldrain keys, the Koofr app password, the SMB
            // password, or the Google app, of a new account that never
            // connected.
            if matches!(
                p.sign_in,
                SignIn::Keys
                    | SignIn::ApiKey { .. }
                    | SignIn::AppPassword { .. }
                    | SignIn::Share { .. }
                    | SignIn::OwnClient { .. }
            ) {
                if self.settings.account(name).is_none()
                    && let Err(e) = self.rc.call("config/delete", json!({ "name": name }))
                {
                    self.error(
                        None,
                        tf(
                            "Cannot remove the rclone remote: {error}",
                            &[("error", &format!("{e:#}"))],
                        ),
                    );
                }
                continue;
            }
            let candidates = match p.sign_in {
                SignIn::Password {
                    password_key, code, ..
                } => vec![Some(password_key), code.map(|(key, _)| key)],
                SignIn::SshKey { .. } => vec![Some("pass"), Some("pin_host_key")],
                _ => continue,
            };
            let keys: Vec<&str> = candidates
                .into_iter()
                .flatten()
                .filter(|k| values.get(*k).is_some())
                .collect();
            if keys.is_empty() {
                continue;
            }
            let result = if self.settings.account(name).is_some() {
                self.rc
                    .call("config/unset", json!({ "name": name, "keys": keys }))
            } else {
                self.rc.call("config/delete", json!({ "name": name }))
            };
            if let Err(e) = result {
                self.error(
                    None,
                    tf(
                        "Cannot remove the password from the rclone file: {error}",
                        &[("error", &format!("{e:#}"))],
                    ),
                );
            }
        }
    }

    /// Marks an account that needs a new sign-in, when `error` says that
    /// the provider ended the sign-in. Its syncs stop until then.
    fn check_sign_in(&mut self, id: &str, error: &str) {
        if !expired(error) {
            return;
        }
        let Some(a) = self.settings.account_mut(id) else {
            return;
        };
        if a.needs_sign_in {
            return;
        }
        a.needs_sign_in = true;
        let (name, provider) = (a.name.clone(), a.provider.clone());
        self.save();
        let sign_in = crate::providers::provider(&provider).map(|p| &p.sign_in);
        let text = match sign_in {
            Some(SignIn::Keys) => tf(
                "The access key of \"{name}\" does not work. Sign in again with a new key to \
                 continue the sync.",
                &[("name", &name)],
            ),
            Some(SignIn::SshKey { .. }) => tf(
                "The server of \"{name}\" does not accept the key of this computer. Sign in \
                 again to continue the sync.",
                &[("name", &name)],
            ),
            Some(SignIn::ApiKey { .. }) => tf(
                "The API key of \"{name}\" does not work. Sign in again with a new key to \
                 continue the sync.",
                &[("name", &name)],
            ),
            Some(SignIn::AppPassword { .. }) => tf(
                "The app password of \"{name}\" does not work. Sign in again with a new app \
                 password to continue the sync.",
                &[("name", &name)],
            ),
            Some(SignIn::Share { .. }) => tf(
                "The server of \"{name}\" does not accept the password. Sign in again to \
                 continue the sync.",
                &[("name", &name)],
            ),
            _ => tf(
                "{provider} ended the sign-in of \"{name}\". Sign in again to continue the sync.",
                &[("provider", provider_label(&provider)), ("name", &name)],
            ),
        };
        self.error(Some(id), text);
    }

    /// Adds an account for the rclone remote `id`. Like the official
    /// client, a new account starts with all top-level folders on, but it
    /// does not sync before the user confirms the selection.
    fn add_account(&mut self, id: String, provider: String, remote_path: String) -> Result<()> {
        if self.settings.account(&id).is_some() {
            return Ok(());
        }
        let label = provider_label(&provider).to_string();
        let name = (1..)
            .map(|n| match n {
                1 => label.clone(),
                n => format!("{label} {n}"),
            })
            .find(|name| !self.settings.accounts.iter().any(|a| &a.name == name))
            .expect("an unused account name exists");
        let taken = self.settings.other_account_dirs(&id);
        let root = self.settings.accounts_root(&home());
        // A folder that the user selected can be on a disk that is not
        // connected. The first sync would make the folder on a different
        // disk, so the sign-in stops.
        if self.settings.accounts_folder.is_some() {
            check_accounts_folder(&root, &home(), &taken)?;
        }
        // Not the folder of the Koofr app, also when it does not exist.
        let mut in_use = taken.clone();
        in_use.extend(crate::other_clients::koofr_folders(&home()));
        let local_dir = new_account_dir(&root, &name, &in_use);
        check_local_dir(&local_dir, &home(), &taken)?;
        let mut account = Account {
            id: id.clone(),
            name: name.clone(),
            provider,
            remote_path,
            local_dir,
            needs_resync: true,
            awaiting_selection: true,
            ..Account::default()
        };
        // An earlier account with the same remote can have left a file list.
        let _ = fs::remove_file(Settings::snapshot_file(&id));
        self.settings.accounts.push(account.clone());
        self.runtimes.insert(id.clone(), Runtime::new(&id));
        let mut top = self.list_dir(&id, "");
        if top
            .as_ref()
            .is_err_and(|e| format!("{e:#}").contains("requestPCS"))
        {
            // iCloud with Advanced Data Protection: the iPhone approved the
            // access, but Apple did not give the cookies yet. A second try
            // gets them without a new question on the iPhone.
            top = self.list_dir(&id, "");
        }
        match top {
            Ok(top) => {
                let unreadable = match account.provider.as_str() {
                    "onedrive" => self.unlistable_folders(&id, &top),
                    _ => Vec::new(),
                };
                account.pending_pin.extend(top);
                let provider = provider_label(&account.provider).to_string();
                for folder in unreadable {
                    account.mark_unreadable(&folder);
                    self.log(
                        Some(&id),
                        tf(
                            "{provider} does not let DriveCraft read \"{folder}\" (for example, \
                           the Personal Vault). DriveCraft does not sync this folder.",
                            &[("provider", &provider), ("folder", &folder)],
                        ),
                    );
                }
            }
            Err(e) => self.error(
                Some(&id),
                tf(
                    "Cannot list the folders of \"{name}\": {error}",
                    &[("name", &name), ("error", &format!("{e:#}"))],
                ),
            ),
        }
        if let Some(a) = self.settings.account_mut(&id) {
            *a = account;
        }
        self.log(
            Some(&id),
            tf("The account \"{name}\" is connected.", &[("name", &name)]),
        );
        self.save();
        self.refresh_about(&id);
        self.check_local_folders(&id);
        Ok(())
    }

    /// The top-level `folders` of a new OneDrive account that OneDrive does
    /// not let rclone list: the Personal Vault (issue #26). Its name depends
    /// on the language of the account, and Graph has no property that marks
    /// it (rclone issue #8736), so DriveCraft lists each folder once. Only
    /// the error of the vault (`VAULT_ERROR`) counts. Any other error keeps
    /// the folder: then the first sync finds the vault (`unreadable_folder`).
    fn unlistable_folders(&self, id: &str, folders: &[String]) -> Vec<String> {
        let Some(fs) = self.settings.account(id).map(Account::remote_fs) else {
            return Vec::new();
        };
        // The sign-in waits for this, so it has a total time limit. The
        // folders after the limit stay selected: the first sync finds the
        // vault then.
        let deadline = Instant::now() + UNLISTABLE_CHECK_TIME;
        folders
            .iter()
            .filter(|folder| {
                let request = json!({
                    "fs": fs,
                    "remote": folder,
                    "opt": { "dirsOnly": true },
                });
                self.call_before("operations/list", request, deadline)
                    .is_some_and(|r| r.is_err_and(|e| e.contains(VAULT_ERROR)))
            })
            .cloned()
            .collect()
    }

    /// The result of an rclone call, or None when it does not end before
    /// `deadline`. It runs as an rc job, so that DriveCraft can stop it at the
    /// deadline: a single call waits up to the time limit of the rc client.
    /// Never put a time limit in `_config`: rclone keeps the one of its first
    /// HTTP call for all remotes.
    fn call_before(
        &self,
        method: &str,
        mut request: Value,
        deadline: Instant,
    ) -> Option<Result<(), String>> {
        if Instant::now() >= deadline {
            return None;
        }
        request["_async"] = json!(true);
        let started = self.rc.call(method, request);
        let job = match started {
            Ok(v) => v["jobid"].as_i64()?,
            Err(e) => return Some(Err(format!("{e:#}"))),
        };
        loop {
            let Ok(status) = self.rc.call("job/status", json!({ "jobid": job })) else {
                let _ = self.rc.call("job/stop", json!({ "jobid": job }));
                return None;
            };
            if status["finished"].as_bool().unwrap_or(false) {
                let error = status["error"].as_str().unwrap_or_default();
                return Some(match error {
                    "" => Ok(()),
                    _ => Err(error.to_string()),
                });
            }
            if Instant::now() >= deadline {
                let _ = self.rc.call("job/stop", json!({ "jobid": job }));
                return None;
            }
            thread::sleep(Duration::from_millis(100));
        }
    }

    /// Signs out of an account at once, or after a last sync when the
    /// folder goes to the Trash.
    /// `only_here`: the folders that the sign-out window listed as only on
    /// this computer (`Command::RemoveAccount`).
    fn sign_out(&mut self, id: &str, trash_folder: bool, only_here: Vec<String>) -> Result<()> {
        let Some(account) = self.settings.account(id).cloned() else {
            return Ok(());
        };
        if !trash_folder {
            return self.remove_account(id, false, &[]);
        }
        if account.needs_sign_in && !account.awaiting_selection {
            bail!(tf(
                "Sign in to \"{name}\" again first: the last sync before the sign-out needs it. \
                 Or keep the folder on this computer when you sign out.",
                &[("name", &account.name)]
            ));
        }
        if account.awaiting_selection {
            // Never synced: files in the folder are not online.
            let empty = fs::read_dir(&account.local_dir).map_or(true, |mut d| d.next().is_none());
            if !empty {
                bail!(tf(
                    "\"{name}\" never synced, so the files in {folder} are not online. \
                     DriveCraft keeps the folder. Keep the folder on this computer when you sign out.",
                    &[
                        ("name", &account.name),
                        ("folder", &account.local_dir.display().to_string())
                    ]
                ));
            }
            return self.remove_account(id, true, &only_here);
        }
        self.removing = Some(id.to_string());
        self.removing_seen = only_here;
        self.log(
            Some(id),
            tf(
                "DriveCraft syncs \"{name}\" one last time. Then it signs out and moves the \
                 folder to the Trash.",
                &[("name", &account.name)],
            ),
        );
        self.mark_due(id);
        Ok(())
    }

    /// Removes an account. Its folder stays, or goes to the Trash.
    /// `seen`: with `trash_folder`, the folders that the sign-out window
    /// listed as only on this computer.
    fn remove_account(&mut self, id: &str, trash_folder: bool, seen: &[String]) -> Result<()> {
        if self.sync.as_ref().is_some_and(|s| s.account == id) {
            bail!(t(
                "Wait until the sync of this account is complete, then sign out."
            ));
        }
        let Some(account) = self.settings.account(id).cloned() else {
            return Ok(());
        };
        // A new account can get the same ID, and must not get these files.
        let wait = t("Wait until the sync of this account is complete, then sign out.");
        self.empty_backup_folders(&account, wait.into())?;
        let trashed = trash_folder && account.local_dir.exists();
        if trashed {
            // The same checks as before each sync: never the home folder,
            // the disk root, or a folder of a different app or account.
            check_local_dir(
                &account.local_dir,
                &home(),
                &self.settings.other_account_dirs(id),
            )?;
            // The folders that are only on this computer go to the Trash
            // too. The sign-out window listed them, but the last sync can
            // take time, and a folder can come or stop syncing meanwhile.
            // A folder that DriveCraft cannot read stops the Trash move:
            // DriveCraft does not know what it holds.
            let seen: HashSet<String> = seen.iter().map(|f| nfc(f)).collect();
            let unseen: Vec<String> = account
                .folders_only_here()
                .with_context(|| {
                    tf(
                        "cannot read {file}",
                        &[("file", &account.local_dir.display().to_string())],
                    )
                })?
                .into_iter()
                .filter(|f| !seen.contains(&nfc(f)))
                .collect();
            if !unseen.is_empty() {
                bail!(tf(
                    "DriveCraft did not sign out of \"{name}\". These folders are only on this \
                     computer, and the sign-out window did not show them: {folders}. Sign out \
                     again to see them.",
                    &[("name", &account.name), ("folders", &unseen.join(", "))]
                ));
            }
            // The last sync succeeds also when it skips files.
            if let Some(file) = self.change_only_here(&account, "") {
                bail!(tf(
                    "DriveCraft did not sign out of \"{name}\", because \"{file}\" does not sync \
                     and is not the same as the online file. Move this file to a different \
                     folder, then sign out again.",
                    &[("name", &account.name), ("file", &file)]
                ));
            }
            move_to_trash(&account.local_dir).with_context(|| {
                tf(
                    "Cannot move {folder} to the Trash. DriveCraft did not sign out",
                    &[("folder", &account.local_dir.display().to_string())],
                )
            })?;
        }
        self.remove_device_key(&account);
        self.settings.accounts.retain(|a| a.id != id);
        self.runtimes.remove(id);
        let filters = Settings::filters_file(id);
        let mut md5 = filters.clone().into_os_string();
        md5.push(".md5");
        let on_demand = OnDemand::file(id);
        for file in [
            filters,
            PathBuf::from(md5),
            Settings::snapshot_file(id),
            on_demand,
        ] {
            let _ = fs::remove_file(file);
        }
        remove_listings(
            &Settings::bisync_dir(),
            &session_name(&account.local_dir, &account.remote_fs()),
        );
        if let Err(e) = self.rc.call("config/delete", json!({ "name": id })) {
            self.error(
                None,
                tf(
                    "Cannot remove the rclone remote: {error}",
                    &[("error", &format!("{e:#}"))],
                ),
            );
        }
        self.save();
        let folder = account.local_dir.display().to_string();
        let args = [("name", account.name.as_str()), ("folder", &folder)];
        let text = if trashed {
            tf(
                "You signed out of \"{name}\". Its folder {folder} is in the Trash.",
                &args,
            )
        } else {
            tf(
                "You signed out of \"{name}\". Its folder {folder} stays on this computer.",
                &args,
            )
        };
        self.log(None, text);
        Ok(())
    }

    /// Checks that the server of an account answers, with one try, before the
    /// calls that the engine waits for. Alone, rclone tries each call 10
    /// times. A server that does not answer (a laptop away from home) then
    /// stops the syncs of all accounts for some minutes, and a wrong password
    /// can make the server lock the user. So an account that needs a new
    /// sign-in gets no more tries.
    fn check_connection(&mut self, id: &str) -> Result<()> {
        let servers = ["nextcloud", "sftp", "s3", "smb"];
        let Some(a) = self
            .settings
            .account(id)
            .filter(|a| servers.contains(&a.provider.as_str()))
        else {
            return Ok(());
        };
        if a.needs_sign_in {
            bail!(t("Sign in again"));
        }
        let provider = a.provider.clone();
        // rclone keeps a remote with its limits in memory. With an option in
        // its name, this is a remote of its own, and the syncs keep theirs.
        let fs = crate::settings::remote_fs(&format!("{id},idle_timeout=10s"), &a.remote_path);
        // SMB: the list finds a missing folder too. Not for the others: S3 gives
        // 1000 names at a time, so a list can need minutes. A name that is not
        // there is no error.
        let (method, name, only) = match provider.as_str() {
            "smb" => ("operations/list", "", "dirsOnly"),
            _ => ("operations/stat", ".drivecraft-check", "filesOnly"),
        };
        let request = json!({
            "fs": fs,
            "remote": name,
            "opt": { only: true },
            "_config": { "LowLevelRetries": 1 },
        });
        let deadline = Instant::now() + CONNECTION_CHECK_TIME;
        let text = match self.call_before(method, request, deadline) {
            Some(Ok(())) => return Ok(()),
            Some(Err(text)) if !text.contains("dial tcp") => text,
            _ => bail!(t(NO_CONNECTION)),
        };
        if expired(&text) {
            self.check_sign_in(id, &text);
            bail!(t("Sign in again"));
        }
        match provider.as_str() {
            "smb" => bail!(crate::smb::explain(&text).map_or(text, |reason| t(reason).into())),
            "sftp" if crate::sftp::host_key_changed(&text) => {
                bail!(crate::sftp::sign_in_error(&text))
            }
            _ => Ok(()), // The next call finds the other errors.
        }
    }

    /// Removes the key of this computer from an SFTP server (only its own
    /// lines in `.ssh/authorized_keys`), and the private key file.
    fn remove_device_key(&mut self, account: &Account) {
        let key_file = crate::sftp::key_file(&Settings::dir(), &account.id);
        if !key_file.exists() {
            return;
        }
        // Also after a refused key: the administrator can have restored it.
        // If the server refuses it, the error tells the user.
        if let Some(public) = crate::sftp::existing_public_key(&key_file) {
            let result = crate::sftp::TempDir::new(&Settings::dir(), &account.id).and_then(|tmp| {
                crate::sftp::uninstall_key(&self.rc, &account.id, &public, tmp.path())
            });
            match result {
                Ok(true) => self.log(
                    None,
                    tf(
                        "DriveCraft removed the key of this computer from the server of \"{name}\".",
                        &[("name", &account.name)],
                    ),
                ),
                Ok(false) => {}
                Err(e) => self.error(
                    None,
                    tf(
                        "Cannot remove the key of this computer from .ssh/authorized_keys on the \
                         server of \"{name}\": {error}",
                        &[
                            ("name", &account.name),
                            ("error", &crate::sftp::sign_in_error(&format!("{e:#}"))),
                        ],
                    ),
                ),
            }
        }
        // A key file that stays could still sign in, if its line comes back
        // on the server.
        if let Err(e) = fs::remove_file(&key_file) {
            self.error(
                None,
                tf(
                    "Cannot remove {folder}: {error}",
                    &[
                        ("folder", &key_file.display().to_string()),
                        ("error", &e.to_string()),
                    ],
                ),
            );
        }
    }

    fn update_prefs(&mut self, p: Prefs) {
        self.settings.sync_interval_minutes = p.sync_interval_minutes.max(1);
        self.settings.start_at_login = p.start_at_login;
        if p.check_updates && !self.settings.check_updates {
            self.last_update_check = None;
        }
        self.settings.check_updates = p.check_updates;
        if self.settings.download_blocked_files != p.download_blocked_files {
            // The filter rules change too, so the next syncs are resyncs.
            // Turned on, they download the blocked files.
            self.settings.download_blocked_files = p.download_blocked_files;
            self.restart_rclone = true;
        }
        let old = self.settings.speed_limit();
        self.settings.upload_limit_kib = p.upload_limit_kib.min(settings::MAX_SPEED_LIMIT_KIB);
        self.settings.download_limit_kib = p.download_limit_kib.min(settings::MAX_SPEED_LIMIT_KIB);
        let new = self.settings.speed_limit();
        // The transfers that run change their speed at once. A new rclone
        // gets the limits at its start (`rclone_env`).
        if new != old
            && let Err(e) = self.rc.call("core/bwlimit", json!({ "rate": new }))
        {
            self.error(
                None,
                tf(
                    "Cannot set the speed limit: {error}",
                    &[("error", &format!("{e:#}"))],
                ),
            );
        }
        self.save();
    }

    /// Sets the parent folder of the folders of new accounts. The folders
    /// of the accounts that exist do not move. `~/DriveCraft` is the
    /// default, so it is stored as None.
    fn set_accounts_folder(&mut self, folder: Option<PathBuf>) -> Result<()> {
        let folder = folder.filter(|f| *f != settings::accounts_root(&home()));
        if let Some(folder) = &folder {
            let accounts: Vec<PathBuf> = self
                .settings
                .accounts
                .iter()
                .map(|a| a.local_dir.clone())
                .collect();
            check_accounts_folder(folder, &home(), &accounts)?;
        }
        if self.settings.accounts_folder == folder {
            return Ok(());
        }
        self.settings.accounts_folder = folder;
        let root = self.settings.accounts_root(&home());
        self.log(
            None,
            tf(
                "New accounts get a folder in {folder}.",
                &[("folder", &root.display().to_string())],
            ),
        );
        self.save();
        Ok(())
    }

    fn update_account(&mut self, id: &str, name: String, local_dir: PathBuf) -> Result<()> {
        let others = self.settings.other_account_dirs(id);
        let syncing = self.sync.as_ref().is_some_and(|s| s.account == id);
        let Some(account) = self.settings.account(id).cloned() else {
            return Ok(());
        };
        let name = name.trim().to_string();
        if !name.is_empty()
            && name != account.name
            && let Some(a) = self.settings.account_mut(id)
        {
            a.name = name;
        }
        if account.local_dir != local_dir {
            if syncing {
                bail!(t(
                    "Wait until the sync is complete, then change the folder."
                ));
            }
            check_local_dir(&local_dir, &home(), &others)?;
            self.settings.check_not_accounts_folder(&local_dir)?;
            // The new folder has no history, so the changes would sync.
            if !account.pending_changes.is_empty() {
                bail!(t(
                    "Answer the question about the changed files in Overview, then change the folder."
                ));
            }
            let wait = t("Wait until the sync is complete, then change the folder.");
            self.empty_backup_folders(&account, wait.into())?;
            // The changes that wait for an answer were in the old folder.
            let file = OnDemand::file(id);
            let mut state = OnDemand::load(&file)?;
            state.held_lines = Default::default();
            state.save(&file)?;
            // The old folder stays as it is. The next sync fills the new folder.
            if let Some(a) = self.settings.account_mut(id) {
                a.local_dir = local_dir.clone();
                a.local_only.clear();
                a.needs_resync = true;
                // They were in the old folder. A resync deletes nothing.
                a.stopped_changes.clear();
                a.approved_changes.clear();
            }
            self.forget_files(id);
            // The file lists of the old folder are of no use now.
            remove_listings(
                &Settings::bisync_dir(),
                &session_name(&account.local_dir, &account.remote_fs()),
            );
            self.check_local_folders(id);
            self.log(
                Some(id),
                tf(
                    "The folder of this account is now {folder}.",
                    &[("folder", &local_dir.display().to_string())],
                ),
            );
        }
        self.save();
        Ok(())
    }

    /// Asks GitHub for a new version, once a day, on a thread of its own.
    /// A failed check stays quiet: it tries again the next day.
    fn check_update(&mut self) {
        if !self.update_wanted
            || !self.settings.check_updates
            || self
                .last_update_check
                .is_some_and(|t| t.elapsed() < UPDATE_INTERVAL)
        {
            return;
        }
        self.last_update_check = Some(Instant::now());
        let emit = self.emit.clone();
        thread::spawn(move || {
            if let Ok(Some(update)) = crate::update::check() {
                emit.send(Event::UpdateAvailable(update));
            }
        });
    }

    /// Finds an rclone that stopped by itself, and starts it again (after
    /// the running sync fails), or stops the engine when it stops too often.
    fn check_rclone(&mut self) {
        // After too many stops, the engine reported a fatal error once.
        if self.restart_rclone || self.rclone_exits.len() > MAX_RCLONE_EXITS {
            return;
        }
        let Some(status) = self.rc.exited() else {
            return;
        };
        let log = Settings::log_file();
        self.rclone_exits
            .retain(|t| t.elapsed() < RCLONE_EXIT_WINDOW);
        self.rclone_exits.push(Instant::now());
        if self.rclone_exits.len() > MAX_RCLONE_EXITS {
            self.emit.send(Event::Fatal(tnf(
                self.rclone_exits.len(),
                "rclone stopped {n} time in 10 minutes ({status}). Security software can \
                 stop it. The details are in {file}.",
                "rclone stopped {n} times in 10 minutes ({status}). Security software can \
                 stop it. The details are in {file}.",
                &[
                    ("status", &status.to_string()),
                    ("file", &log.display().to_string()),
                ],
            )));
            return;
        }
        self.error(
            None,
            tf(
                "rclone stopped ({status}). DriveCraft starts it again. The details are in {file}.",
                &[
                    ("status", &status.to_string()),
                    ("file", &log.display().to_string()),
                ],
            ),
        );
        self.restart_rclone = true;
    }

    /// True when no bisync of the account runs, so its lock file is old.
    fn lock_is_stale(&self, id: &str) -> bool {
        let Some(a) = self.settings.account(id) else {
            return false;
        };
        let session = session_name(&a.local_dir, &a.remote_fs());
        let lost = self.runtimes.get(id).is_some_and(|r| r.job_lost);
        let ours = self.rc.pid();
        let lock = Settings::bisync_dir().join(format!("{session}.lck"));
        // bisync ignores an expired lock, also when a process has the ID.
        lock_expired(&lock)
            || lock_pid(&lock).is_some_and(|pid| {
                pid.is_none_or(|pid| {
                    if pid == ours {
                        !lost
                    } else {
                        !process_runs(pid)
                    }
                })
            })
    }

    /// True while a bisync of the account can read and write its lists.
    fn locked(&self, a: &Account) -> bool {
        let session = session_name(&a.local_dir, &a.remote_fs());
        crate::listings::locked(&Settings::bisync_dir(), &session) && !self.lock_is_stale(&a.id)
    }

    /// bisync refuses to start when an earlier run left its lock file, for
    /// example after a crash or a quit during a sync. Only one DriveCraft
    /// runs, and it runs one sync at a time, so the lock is stale unless its
    /// process still runs. DriveCraft writes an expired time into the lock:
    /// then bisync recovers with its own rules (`recover`). Returns true
    /// when the sync can start again.
    fn release_stale_lock(&mut self, id: &str, error: &str) -> bool {
        let Some(lock) = stale_lock_path(error) else {
            return false;
        };
        let Some(runtime) = self.runtimes.get_mut(id) else {
            return false;
        };
        // A lost job can still run in our rclone.
        if runtime.lock_released || runtime.job_lost {
            return false;
        }
        let Ok(text) = fs::read_to_string(&lock) else {
            return false;
        };
        let pid = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v["PID"].as_str().and_then(|p| p.parse::<u32>().ok()));
        if pid.is_some_and(|pid| pid != self.rc.pid() && process_runs(pid)) {
            return false;
        }
        let expired = json!({
            "Session": "",
            "PID": pid.map(|p| p.to_string()).unwrap_or_default(),
            "TimeRenewed": "2000-01-01T00:00:00Z",
            "TimeExpires": "2000-01-01T00:00:00Z",
        });
        if fs::write(&lock, expired.to_string()).is_err() {
            return false;
        }
        runtime.lock_released = true;
        self.log(
            Some(id),
            "An earlier sync stopped before its end and left a lock. DriveCraft releases \
             it and syncs again."
                .into(),
        );
        true
    }

    /// Starts rclone again with the options of the settings, and then syncs all
    /// accounts. Only call it while no sync runs.
    fn restart_rclone(&mut self) {
        if self.new_rclone() {
            for r in self.runtimes.values_mut() {
                r.last_sync = None;
            }
        }
    }

    /// Stops rclone and starts a new one. False when it does not start: the
    /// engine then stops.
    fn new_rclone(&mut self) -> bool {
        self.restart_rclone = false;
        self.rc.stop();
        match Rclone::start(
            &self.binary,
            &Settings::rclone_config_file(),
            &Settings::rclone_cache_dir(),
            &Settings::log_file(),
            &Settings::session_file(),
            &rclone_env(&self.settings),
        ) {
            Ok(rc) => {
                self.rc = rc;
                // The old rclone and its jobs stopped.
                for r in self.runtimes.values_mut() {
                    r.job_lost = false;
                }
                true
            }
            Err(e) => {
                self.emit.send(Event::Fatal(format!("{e:#}")));
                false
            }
        }
    }

    fn refresh_about_all(&mut self) {
        let ids: Vec<String> = self
            .settings
            .accounts
            .iter()
            .map(|a| a.id.clone())
            .collect();
        for id in ids {
            self.refresh_about(&id);
        }
    }

    fn refresh_about(&mut self, id: &str) {
        let Some(account) = self.settings.account(id).cloned() else {
            return;
        };
        let connected = match account.provider.as_str() {
            "s3" => Ok(()), // rclone answers without a connection.
            _ => self.check_connection(id),
        };
        let about = connected.and_then(|()| {
            self.rc
                .call("operations/about", json!({ "fs": account.remote_fs() }))
        });
        let e = match about {
            Ok(v) => {
                return self.emit.send(Event::About {
                    account: id.to_string(),
                    used: v["used"].as_u64(),
                    total: v["total"].as_u64(),
                });
            }
            Err(e) => format!("{e:#}"),
        };
        // rclone cannot read the storage of iCloud: DriveCraft asks Apple
        // with the saved session, on a thread of its own.
        if account.provider == "iclouddrive"
            && e.contains("doesn't support about")
            && let Ok(v) = self.rc.call("config/get", json!({ "name": id }))
            && let Some(cookies) = v["cookies"].as_str().filter(|c| !c.is_empty())
        {
            let cookies = cookies.to_string();
            let emit = self.emit.clone();
            let id = id.to_string();
            thread::spawn(move || {
                let result = crate::icloud::storage(&cookies);
                if let Err(e) = &result {
                    emit.send(Event::Log {
                        account: Some(id.clone()),
                        text: tf(
                            "Cannot read the storage use: {error}",
                            &[("error", &format!("{e:#}"))],
                        ),
                    });
                }
                let (used, total) = result.ok().unzip();
                emit.send(Event::About {
                    account: id,
                    used,
                    total,
                });
            });
            return;
        }
        // Some providers do not report it. The UI says so.
        self.emit.send(Event::About {
            account: id.to_string(),
            used: None,
            total: None,
        });
        // S3 has no storage limit: no error, and no log line after each sync.
        if e.contains("doesn't support about") {
            return;
        }
        self.check_sign_in(id, &e);
        self.log(
            Some(id),
            tf("Cannot read the storage use: {error}", &[("error", &e)]),
        );
    }

    // ----- folders -----

    fn list_dir(&self, id: &str, path: &str) -> Result<Vec<String>> {
        let Some(account) = self.settings.account(id) else {
            bail!(t("This account does not exist any more."));
        };
        let v = self.rc.call(
            "operations/list",
            json!({ "fs": account.remote_fs(), "remote": path, "opt": { "dirsOnly": true } }),
        )?;
        // Some folders of a server never sync (`providers::private_folders`).
        let private = match path {
            "" => account.private_folders(),
            _ => &[],
        };
        let mut names: Vec<String> = v["list"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|e| e["Name"].as_str().map(String::from))
                    .filter(|name| !private.contains(&name.as_str()))
                    .collect()
            })
            .unwrap_or_default();
        names.sort_by_key(|n| n.to_lowercase());
        Ok(names)
    }

    // ----- files on demand -----

    /// The files and folders in `folder` online, for `ondemand::plan_folder`.
    fn list_entries(&self, a: &Account, folder: &str) -> Result<Vec<Listed>> {
        self.list_exact(a, folder).or_else(|error| {
            match self.name_online(a, folder).filter(|name| name != folder) {
                Some(name) => self.list_exact(a, &name),
                None => Err(error),
            }
        })
    }

    /// The path of a folder as the provider has it: each part can have the
    /// other Unicode form there.
    fn name_online(&self, a: &Account, folder: &str) -> Option<String> {
        if nfc(folder) == settings::nfd(folder) {
            return None; // Only one form.
        }
        let mut path = String::new();
        for part in folder.split('/') {
            let listed = self.list_exact(a, &path).ok()?;
            let same = |e: &&Listed| e.is_dir && nfc(&e.name) == nfc(part);
            let exact = listed.iter().filter(same).find(|e| e.name == part);
            let name = &exact.or_else(|| listed.iter().find(same))?.name;
            path = match path.as_str() {
                "" => name.clone(),
                parent => format!("{parent}/{name}"),
            };
        }
        Some(path)
    }

    /// The path of a file as the provider has it, when its folder has the other
    /// Unicode form there. The file itself has the name of its listing.
    fn file_online(&self, a: &Account, path: &str) -> String {
        let name = path.rsplit('/').next().unwrap_or(path);
        self.name_online(a, ondemand::parent(path))
            .map_or_else(|| path.to_string(), |folder| format!("{folder}/{name}"))
    }

    fn list_exact(&self, a: &Account, folder: &str) -> Result<Vec<Listed>> {
        let v = self.rc.call(
            "operations/list",
            json!({ "fs": a.remote_fs(), "remote": folder, "opt": {} }),
        )?;
        Ok(v["list"]
            .as_array()
            .map(|list| {
                list.iter()
                    .filter_map(|e| {
                        Some(Listed {
                            name: e["Name"].as_str()?.to_string(),
                            is_dir: e["IsDir"].as_bool().unwrap_or(false),
                            version: online_version(e),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Makes the placeholders of an account match its files online, before a
    /// sync. First it finds the placeholders that the user renamed, moved,
    /// or deleted (`OnDemand::detect`) and does the same online. Then it
    /// lists each open folder of the Online only folders, and makes or
    /// removes placeholders (`ondemand::plan_folder`). A folder that
    /// DriveCraft cannot list keeps its placeholders and rules. Returns the
    /// exclude rules for the sync. A state file that DriveCraft cannot
    /// read stops the sync: without the rules, bisync would download all
    /// files.
    ///
    /// `last` are the files of the last sync.
    /// With `resync`, no real file counts as deleted: a resync never
    /// deletes. With `new_folder`, DriveCraft just made the account folder,
    /// so the user deleted nothing in it.
    fn refresh_placeholders(
        &mut self,
        a: &Account,
        last: &HashSet<String>,
        resync: bool,
        new_folder: bool,
    ) -> Result<Vec<String>> {
        let file = OnDemand::file(&a.id);
        let mut state = OnDemand::load(&file)
            .with_context(|| t("cannot read the list of the files that are only online"))?;
        let roots = a.ondemand_roots();
        if roots.is_empty() {
            if !state.is_empty() {
                state = OnDemand {
                    held_lines: std::mem::take(&mut state.held_lines),
                    asked: std::mem::take(&mut state.asked),
                    approved: std::mem::take(&mut state.approved),
                    ..Default::default()
                };
                state.save(&file)?;
            }
            self.hold_many_changes(a, &mut state, &[], Vec::new(), 0)?;
            state.save(&file)?;
            return Ok(self.waiting_rules(&a.id));
        }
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
            state.keep_online(&missing, last);
            state.save(&file)?;
        }
        // These files do not sync, so they have no line in the lists of bisync.
        let mut skipped: HashSet<String> = a.no_download.iter().map(|p| nfc(p)).collect();
        if !self.settings.download_blocked_files {
            skipped.extend(a.blocked_files.iter().map(|p| nfc(p)));
        }
        let last: HashSet<String> = if resync {
            HashSet::new()
        } else {
            last.difference(&skipped).cloned().collect()
        };
        for folder in &state.open_folders {
            if let Err(e) = ondemand::keep_letter_case(&a.local_dir, folder) {
                self.error(Some(&a.id), format!("{folder}: {e}"));
            }
        }
        let found = state.detect(&a.local_dir, &roots);
        if !found.is_empty() {
            self.apply_found(a, &mut state, found, false);
            state.save(&file)?;
        }
        let a = self
            .settings
            .account(&a.id)
            .cloned()
            .unwrap_or_else(|| a.clone());
        for root in &a.online_only {
            if ondemand::local_kind(&a.local_dir, root) == Local::Missing
                && !link_on_path(&a.local_dir, root)
            {
                fs::create_dir_all(a.local_dir.join(root))?;
            }
        }
        let here: HashSet<String> = if last.is_empty() {
            HashSet::new()
        } else {
            let files = take_files(&a).files;
            let names = files.keys().map(|p| nfc(p));
            names.filter(|p| !skipped.contains(p)).collect()
        };
        // bisync does not ask before a delete, so the deletes in the folders
        // on demand follow the rules of the placeholders.
        let mut deleted = 0;
        if last.difference(&here).next().is_some() {
            deleted = self.delete_without_bisync(&a, &mut state, &last, &here)?;
            state.save(&file)?;
        }
        let a = self.settings.account(&a.id).cloned().unwrap_or(a);
        // The user deleted a file that is missing now and that has a line in
        // the list of bisync: bisync deletes it online, so it gets no
        // placeholder. Without a line, bisync would download it again.
        let [_, listed] = listed_files(&a);
        let was_local: HashSet<String> = last
            .into_iter()
            .filter(|p| listed.contains_key(p))
            .collect();
        // The deletes that wait for the answer of the user keep their state:
        // no placeholder comes back for them.
        let waiting: Vec<String> = a.pending_deletes.iter().map(|p| nfc(p)).collect();
        let only_online: HashSet<String> = state.online_files.iter().map(|p| nfc(p)).collect();
        state.online_versions.retain(|p, _| {
            let key = nfc(p);
            waiting.contains(&key)
                || only_online.contains(&key)
                || (!listed.contains_key(&key)
                    && ondemand::local_kind(&a.local_dir, p) == Local::File)
        });
        let waits = |path: &str| {
            let path = nfc(path);
            waiting
                .iter()
                .any(|w| path == *w || settings::is_strictly_under(&path, w))
        };
        let mut queue: std::collections::VecDeque<String> =
            state.open_folders.iter().cloned().collect();
        // The root "" plans only the files in the root of the account.
        if a.root_on_demand {
            queue.push_back(String::new());
        }
        let mut done = HashSet::new();
        let mut versions: Vec<(String, Version)> = Vec::new();
        let mut not_listed: Vec<String> = Vec::new();
        let one_name = ondemand::ignores_letter_case(&a.local_dir);
        let mut left_out = a.same_names.clone();
        while let Some(folder) = queue.pop_front() {
            let open = folder.is_empty() || state.is_open(&folder);
            if !done.insert(nfc(&folder)) || !open || (!folder.is_empty() && waits(&folder)) {
                continue;
            }
            let listed = match self.list_entries(&a, &folder) {
                Ok(listed) => listed,
                // Deleted online: its placeholders go.
                Err(_) if self.is_gone_online(&a, &folder) => Vec::new(),
                Err(e) => {
                    self.log(
                        Some(&a.id),
                        tf(
                            "Cannot list \"{folder}\" online, so its placeholders stay as they are: {error}",
                            &[("folder", &folder), ("error", &format!("{e:#}"))],
                        ),
                    );
                    not_listed.push(folder);
                    continue;
                }
            };
            let listed = match one_name {
                true => self.without_same_names(&a, &folder, listed, &mut left_out),
                false => listed,
            };
            self.remove_old_partials(&a, &folder);
            self.follow_letter_case(&a, &folder, &listed);
            versions.extend(listed.iter().filter_map(|e| {
                let (size, time) = e.version.filter(|_| !e.is_dir)?;
                let path = match folder.as_str() {
                    "" => e.name.clone(),
                    folder => format!("{folder}/{}", e.name),
                };
                Some((nfc(&path), (size, time.to_string())))
            }));
            let plan = ondemand::plan_folder(
                &state,
                &folder,
                &listed,
                |p| ondemand::local_kind(&a.local_dir, p),
                |p| was_local.contains(&nfc(p)),
            );
            for change in plan {
                if matches!(change, Change::Restore(_) | Change::Close(_)) && waits(change.path()) {
                    continue;
                }
                if let Change::Open(path) = &change {
                    queue.push_back(path.clone());
                }
                if let Change::RealFile(path) = &change {
                    // The user put the same file back, for example from the
                    // Trash: it keeps its name, and is not deleted any more.
                    if let Some(local) = ondemand::stamp(&a.local_dir, path)
                        && self.same_online(&a, path, local).unwrap_or_else(|_| {
                            // Without a hash and a time, bisync compares a
                            // file of the same size that the user put back.
                            waits(path)
                                && self
                                    .stat_file(&a.remote_fs(), path)
                                    .is_some_and(|(_, size, _)| size == local.len)
                        })
                    {
                        let _ = ondemand::remove_placeholder(&a.local_dir, path);
                        state.forget(path);
                        if let Some(account) = self.settings.account_mut(&a.id) {
                            account.pending_deletes.retain(|p| nfc(p) != nfc(path));
                        }
                        self.save();
                        continue;
                    }
                    self.log(
                        Some(&a.id),
                        tf(
                            "\"{file}\" is only online, but a file with this name is on this \
                             computer. DriveCraft gives the local file a conflict name, and \
                             syncs it.",
                            &[("file", path)],
                        ),
                    );
                }
                if let Err(e) = state.apply(&a.local_dir, &change) {
                    self.error(
                        Some(&a.id),
                        tf(
                            "Cannot update the placeholder of {path}: {error}",
                            &[
                                (
                                    "path",
                                    &a.local_dir.join(change.path()).display().to_string(),
                                ),
                                ("error", &e.to_string()),
                            ],
                        ),
                    );
                }
            }
        }
        // An entry of these would have the ID of the other placeholder: a
        // delete here would delete both online.
        for path in &left_out {
            state.forget(path.trim_end_matches('/'));
        }
        self.set_same_names(&a, left_out)?;
        let checked = self.hold_many_changes(&a, &mut state, &versions, not_listed, deleted);
        // The versions of the files that are only online, for their delete.
        for (path, version) in versions {
            if let Some(name) = state.online_files.iter().find(|p| nfc(p) == path) {
                state.online_versions.insert(name.clone(), version);
            }
        }
        state.record_ids(&a.local_dir, &a.ondemand_roots());
        state.save(&file)?;
        // The placeholders changed already, so the state is on the disk first:
        // else the next sync takes a placeholder that went as a delete.
        checked?;
        let mut rules = state.exclude_rules();
        // The real files of a deleted folder stay online until the answer.
        for folder in &waiting {
            if state.is_open(folder) && ondemand::local_kind(&a.local_dir, folder) == Local::Missing
            {
                rules.extend(ondemand::folder_rules(folder));
            }
        }
        rules.extend(self.waiting_rules(&a.id));
        Ok(rules)
    }

    /// After a successful sync: the lists of bisync, and the answer about many
    /// changes. An error stops the sync: with a wrong time in the list, an
    /// edit looks as if it is online.
    fn correct_lists(&mut self, id: &str) -> Result<()> {
        let from = self
            .sync
            .as_mut()
            .map(|s| std::mem::take(&mut s.resync_from));
        if let Some(r) = self.runtimes.get_mut(id) {
            r.list_times.extend(from.unwrap_or_default());
        }
        self.correct_times(id)?;
        let Some(a) = self.settings.account(id) else {
            return Ok(());
        };
        // An answer that came during this sync is for the next one.
        let answered = self.runtimes.get(id).is_some_and(|r| r.requested);
        let (dir, session) = (
            Settings::bisync_dir(),
            session_name(&a.local_dir, &a.remote_fs()),
        );
        let file = OnDemand::file(id);
        crate::listings::refresh_backups(&dir, &session)?;
        let mut state = OnDemand::load(&file)?;
        let before = state.clone();
        if !answered {
            state.approved.clear();
        }
        let waits = |p: &String| a.pending_changes.contains(p) || state.approved.contains_key(p);
        for lines in &mut state.held_lines {
            crate::listings::keep_lines(lines, waits);
        }
        if state != before {
            state.save(&file)?;
        }
        Ok(())
    }

    /// An edit just before a resync that kept the size: the resync did not
    /// copy it, but the list has its time. With the time of the version
    /// online, the next sync uploads it.
    fn correct_times(&mut self, id: &str) -> Result<()> {
        let (Some(a), Some(r)) = (self.settings.account(id), self.runtimes.get_mut(id)) else {
            return Ok(());
        };
        if !r.list_times.is_empty() {
            let session = session_name(&a.local_dir, &a.remote_fs());
            crate::listings::set_times(&Settings::bisync_dir(), &session, &r.list_times)?;
            r.list_times.clear();
        }
        Ok(())
    }

    /// The exclude rules of the files that wait for the answer about many
    /// changes, and of the files that this computer cannot have
    /// (`Account::same_names`).
    fn waiting_rules(&self, id: &str) -> Vec<String> {
        let Some(a) = self.settings.account(id) else {
            return Vec::new();
        };
        let paths = a.pending_changes.iter().chain(&a.same_names);
        paths
            .flat_map(|p| match p.strip_suffix('/') {
                Some(folder) => ondemand::folder_rules(folder),
                None => ondemand::file_rules(p),
            })
            .collect()
    }

    /// Two online files whose names differ only in the letter case, on a
    /// computer that has one file for both names. bisync takes them as two
    /// files: it downloads both to the same file, and then one version
    /// overwrites the other one online, or each sync makes a new conflict copy
    /// (tested with S3 and SFTP from a Mac). So only one of them syncs, and the
    /// other one stays online (`Account::same_names`).
    ///
    /// The lists of the last sync show such files, so this needs no listing.
    /// The local file can have the content of the wrong one: then it goes to
    /// the Trash, and the right one downloads. A file that the user changed
    /// since then gets a conflict name. `refresh_placeholders` does the same
    /// for the folders on demand, from their listing.
    fn find_same_names(&mut self, a: &Account) -> Result<()> {
        if !ondemand::ignores_letter_case(&a.local_dir) {
            return self.set_same_names(a, BTreeSet::new());
        }
        let on_demand = |p: &String| a.is_on_demand_file(p.trim_end_matches('/'));
        let (mut left_out, mut known): (BTreeSet<String>, BTreeSet<String>) =
            a.same_names.iter().cloned().partition(on_demand);
        known.retain(|p| a.is_synced_path(p.trim_end_matches('/')));
        let [_, listed] = listed_files(a);
        // The entries online with the name of a known one, in any letter case:
        // the lists do not have to show both.
        let mut folders: HashMap<String, Vec<Listed>> = HashMap::new();
        let mut names_online: BTreeSet<String> = BTreeSet::new();
        for path in &known {
            let path = path.trim_end_matches('/');
            let folder = ondemand::parent(path);
            if !folders.contains_key(folder) {
                let entries = self.list_entries(a, folder).or_else(|e| {
                    match format!("{e:#}").contains("directory not found") {
                        true => Ok(Vec::new()),
                        false => Err(e),
                    }
                })?;
                folders.insert(folder.to_string(), entries);
            }
            for entry in &folders[folder] {
                let end = if entry.is_dir { "/" } else { "" };
                let name = match folder {
                    "" => format!("{}{end}", nfc(&entry.name)),
                    folder => format!("{folder}/{}{end}", nfc(&entry.name)),
                };
                if fold(name.trim_end_matches('/')) == fold(path) {
                    names_online.insert(name);
                }
            }
        }
        // A known one stays out while the other one is online. It also stays out
        // while the lists still have the other one: this sync deletes that file
        // here, and with one file for both names, it would delete the new one.
        for path in known.iter().filter(|p| names_online.contains(*p)) {
            let bare = path.trim_end_matches('/');
            let is_same = |other: &str| other != bare && fold(other) == fold(bare);
            let online = names_online
                .iter()
                .any(|p| is_same(p.trim_end_matches('/')));
            let in_lists = || {
                let start = |p: &String| p.get(..bare.len()).map(str::to_string);
                listed.keys().any(|p| match path.ends_with('/') {
                    true => start(p).is_some_and(|s| is_same(&s) && p[s.len()..].starts_with('/')),
                    false => is_same(p),
                })
            };
            if (path.ends_with('/') && online) || (!online && in_lists()) {
                left_out.insert(path.clone());
            }
        }
        let files = names_online.iter().filter(|p| !p.ends_with('/'));
        let mut groups = same_names(listed.keys().chain(files).filter(|p| !on_demand(p)));
        groups.retain(|names| names.iter().all(|p| a.is_synced_path(p)));
        // An error stops this sync: without the versions, a file can be lost.
        let online = self.stat_online(a, groups.iter().flatten())?;
        let version = |p: &String| size_time(&online.get(p)?.1);
        let here: HashMap<String, String> = match groups.is_empty() {
            true => HashMap::new(),
            false => {
                let files = take_files(a).files.into_keys();
                files.map(|p| (fold(&p), nfc(&p))).collect()
            }
        };
        let mut fix = Vec::new();
        for mut names in groups {
            names.retain(|p| online.contains_key(p));
            if names.len() < 2 {
                continue; // The other one is gone, or has another name.
            }
            // Without a local file: the one that synced until now, so that a
            // delete here goes online.
            let local = here.get(&fold(&names[0]));
            let keep = local.filter(|p| names.contains(p));
            let keep = keep.or_else(|| names.iter().find(|p| !known.contains(*p)));
            let keep = keep.unwrap_or(&names[0]).clone();
            let others: Vec<String> = names.iter().filter(|p| **p != keep).cloned().collect();
            // The lists lose the others at the end, so a stop repeats this.
            let new = others.iter().any(|p| listed.contains_key(p));
            left_out.extend(others);
            fix.push((names, keep, new));
        }
        // Saved before the lists change: after a stop, nothing else shows that
        // these files must stay out.
        self.set_same_names(a, left_out.clone())?;
        for (names, keep, new) in fix {
            let now = ondemand::stamp(&a.local_dir, &keep).and_then(|s| s.version());
            let Some(now) = now.filter(|_| new) else {
                continue;
            };
            let same = |p: &&String| {
                version(p).is_some_and(|v| match abilities(a).computer_wins {
                    true => v.0 == now.0,
                    false => reconcile::same_size_and_time(v, now),
                })
            };
            let copies: Vec<&String> = names.iter().filter(same).collect();
            if copies == [&keep] {
                continue;
            }
            // Without times, only the size is the same: an edit can have it too.
            // The file is a copy when nothing changed it after the last sync.
            let from_sync = || {
                let last = self.runtimes.get(&a.id).and_then(|r| r.last_files.as_ref());
                let stamp = |files: &Snapshot| {
                    let mut files = files.files.iter();
                    files.find(|(p, _)| nfc(p) == keep).map(|(_, s)| *s)
                };
                let last = last.and_then(stamp);
                last.is_some() && last == stamp(&take_files(a))
            };
            let is_copy = !abilities(a).computer_wins || from_sync();
            if copies.is_empty() || copies.contains(&&keep) || !is_copy {
                let versions = names.iter().filter_map(|p| Some((p.clone(), version(p)?)));
                self.give_conflict_names(a, std::slice::from_ref(&keep), &versions.collect())?;
            } else {
                // A copy of the other one, which stays online.
                remove_from_listings(a, &names)?;
                move_to_trash(&ondemand::disk_path(&a.local_dir, &keep))?;
            }
        }
        remove_from_listings(a, &left_out)
    }

    /// Saves `Account::same_names`, and tells the user about each new one. An
    /// error must stop the sync: after a restart, both files would sync.
    fn set_same_names(&mut self, a: &Account, names: BTreeSet<String>) -> Result<()> {
        let Some(account) = self.settings.account_mut(&a.id) else {
            return Ok(());
        };
        if account.same_names == names {
            return Ok(());
        }
        let old = std::mem::replace(&mut account.same_names, names.clone());
        if let Err(e) = self.settings.save() {
            if let Some(account) = self.settings.account_mut(&a.id) {
                account.same_names = old;
            }
            anyhow::bail!(tf(
                "Cannot save the settings: {error}",
                &[("error", &format!("{e:#}"))],
            ));
        }
        self.emit.send(Event::Settings(self.settings.clone()));
        for path in names.difference(&old) {
            let path = path.trim_end_matches('/');
            let folder = ondemand::parent(path);
            let here = ondemand::name_here(&a.local_dir, path)
                .or_else(|| {
                    let name = format!("{path}{}", ondemand::SUFFIX);
                    let name = ondemand::name_here(&a.local_dir, &name)?;
                    Some(name.strip_suffix(ondemand::SUFFIX)?.to_string())
                })
                .unwrap_or_else(|| path.rsplit('/').next().unwrap_or(path).to_string());
            let here = match folder {
                "" => here,
                folder => format!("{folder}/{here}"),
            };
            self.error(
                Some(&a.id),
                tf(
                    "\"{file}\" stays only online. This computer already has \"{other}\", and \
                     only the letter case of the two names is different. To sync both, rename \
                     one of them online.",
                    &[("file", path), ("other", &here)],
                ),
            );
        }
        Ok(())
    }

    /// The entries of the open `folder` without the ones that this computer
    /// cannot have, because another entry has the same name in another letter
    /// case. The one that is here already stays. `left_out` gets the others.
    fn without_same_names(
        &self,
        a: &Account,
        folder: &str,
        mut listed: Vec<Listed>,
        left_out: &mut BTreeSet<String>,
    ) -> Vec<Listed> {
        let path = |name: &str| match folder {
            "" => name.to_string(),
            folder => format!("{folder}/{name}"),
        };
        left_out.retain(|p| ondemand::parent(p.trim_end_matches('/')) != folder);
        let names: Vec<String> = listed.iter().map(|e| nfc(&e.name)).collect();
        for group in same_names(names.iter()) {
            let first = path(&group[0]);
            let here = [String::new(), ondemand::SUFFIX.to_string()]
                .iter()
                .filter_map(|end| {
                    let name = ondemand::name_here(&a.local_dir, &format!("{first}{end}"))?;
                    Some(nfc(name.strip_suffix(end.as_str())?))
                })
                .find(|name| group.contains(name));
            let known = |name: &&String| {
                let path = path(name);
                !a.same_names.contains(&path) && !a.same_names.contains(&format!("{path}/"))
            };
            let keep = here
                .or_else(|| group.iter().find(known).cloned())
                .unwrap_or_else(|| group[0].clone());
            listed.retain(|e| {
                let name = nfc(&e.name);
                let stays = name == keep || !group.contains(&name);
                if !stays {
                    let end = if e.is_dir { "/" } else { "" };
                    left_out.insert(format!("{}{end}", path(&name)));
                }
                stays
            });
        }
        listed
    }

    /// The files (NFC) that were on this computer after the last successful
    /// sync of the account.
    fn files_of_last_sync(&self, a: &Account) -> HashSet<String> {
        self.runtimes
            .get(&a.id)
            .and_then(|r| r.last_files.as_ref())
            .filter(|s| s.matches(&a.id, &a.local_dir))
            .map(|s| s.files.keys().map(|p| nfc(p)).collect())
            .unwrap_or_default()
    }

    /// Gives the local version of each file (`lost_in_resync`) a conflict
    /// name that is free on both sides. The resync then uploads it, and
    /// downloads the online version. First the files leave the lists of the
    /// last sync: if this sync fails, the next one must not take the missing
    /// name as a delete.
    fn give_conflict_names(
        &mut self,
        a: &Account,
        paths: &[String],
        online: &HashMap<String, SizeTime>,
    ) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let keys: HashSet<String> = paths.iter().map(|p| nfc(p)).collect();
        if let Some(files) = self
            .runtimes
            .get_mut(&a.id)
            .and_then(|r| r.last_files.as_mut())
        {
            files.files.retain(|p, _| !keys.contains(&nfc(p)));
            files.save(&Settings::snapshot_file(&a.id))?;
        }
        remove_from_listings(a, paths)?;
        let taken: HashSet<String> = online.keys().map(|p| fold(p)).collect();
        for path in paths {
            ondemand::conflict_rename(&a.local_dir, path, |p| taken.contains(&fold(p)))?;
        }
        Ok(())
    }

    /// The files that changed here and kept their size, for a provider without
    /// times and hashes: a resync skips them, and the change stays only here
    /// (issue #48). They upload before the resync, in the background. Returns
    /// the job, or None without such a file.
    fn upload_before_resync(
        &self,
        a: &Account,
        files: &Snapshot,
        done: &HashMap<String, SizeTime>,
    ) -> Result<Option<(i64, HashMap<String, SizeTime>)>> {
        let [listed_here, _] = last_files_known(a);
        if !abilities(a).computer_wins || listed_here.is_empty() {
            return Ok(None);
        }
        // A file goes only one time, also when a program writes it all the
        // time. `correct_lists` handles a later change.
        let changed = files.files.keys().filter_map(|path| {
            let now = ondemand::stamp(&a.local_dir, path)?.version()?;
            let last = listed_here.get(&nfc(path))?;
            let changed = now.0 == last.0 && reconcile::changed_here(now, *last);
            (changed && !done.contains_key(&nfc(path))).then(|| (path.clone(), now))
        });
        let changed: HashMap<String, SizeTime> = changed.collect();
        let rules: Vec<String> = changed
            .keys()
            .flat_map(|p| ondemand::file_rules(p))
            .collect();
        if rules.is_empty() {
            return Ok(None); // Without rules, rclone copies all files.
        }
        let v = self.rc.call(
            "sync/copy",
            json!({
                "srcFs": a.local_dir,
                "dstFs": a.remote_fs(),
                "_async": true,
                "_config": { "IgnoreTimes": true },
                "_filter": { "IncludeRule": rules },
            }),
        )?;
        let job = v["jobid"].as_i64();
        let job = job.with_context(|| t("rclone did not return a job id"))?;
        let changed = changed.into_iter().map(|(p, v)| (nfc(&p), v));
        Ok(Some((job, changed.collect())))
    }

    /// True for a path (NFC) that can have a line in the lists of bisync. A
    /// folder has a slash at its end.
    fn has_line(&self, a: &Account, path: &str) -> bool {
        let blocked = a.blocked_files.iter();
        let blocked = blocked.filter(|_| !self.settings.download_blocked_files);
        let inside = match path.ends_with('/') {
            true => format!("{path}a"),
            false => path.to_string(),
        };
        a.is_synced_path(&inside)
            && !path.split('/').any(crate::snapshot::is_junk)
            && !a
                .skipped_files
                .iter()
                .chain(blocked)
                .any(|p| nfc(p) == path)
    }

    /// Before the lists change: the lines of the files that waited come back
    /// (`hold_many_changes` holds them again). And a file that is missing in a
    /// folder that goes from on demand to on is no delete, when the user had
    /// no question about it yet: it downloads again.
    fn keep_undecided(&mut self, a: &Account) -> Result<()> {
        let file = OnDemand::file(&a.id);
        let mut state = OnDemand::load(&file)?;
        let (dir, session) = (
            Settings::bisync_dir(),
            session_name(&a.local_dir, &a.remote_fs()),
        );
        if !state.held_lines.iter().all(Vec::is_empty) {
            // After an error, there can be no list for them. Then the lines
            // wait for the lists of the next resync (`hold_many_changes`).
            if crate::listings::add_lines_everywhere(&dir, &session, &state.held_lines)? {
                state.held_lines = Default::default();
                state.save(&file)?;
            }
        }
        let joins = |p: &str| a.is_synced_path(p) && !a.is_on_demand_file(p);
        let missing = |p: &str| ondemand::local_kind(&a.local_dir, p) == Local::Missing;
        let folders = state.open_folders.iter();
        let folders: Vec<String> = folders
            .filter(|f| joins(&format!("{f}/a")))
            .map(|f| nfc(f))
            .collect();
        // A file that was only online has no local version, so a line of an
        // earlier sync would be a delete.
        let only_online: HashSet<String> = state
            .online_files
            .iter()
            .filter(|p| joins(p))
            .map(|p| nfc(p))
            .collect();
        if folders.is_empty() && only_online.is_empty() {
            return Ok(());
        }
        let backend = crate::providers::provider(&a.provider).map_or("", |p| p.backend);
        let asks = !ondemand::has_online_trash(backend);
        let gone: Vec<&String> = folders.iter().filter(|f| missing(f)).collect();
        crate::listings::remove_lines_where(&dir, &session, |p| {
            let path = p.strip_suffix('/').unwrap_or(p);
            let inside = |f: &&String| path == *f || settings::is_strictly_under(path, f);
            only_online.contains(p)
                || gone.iter().any(&inside)
                || (asks && folders.iter().any(|f| inside(&f)) && missing(path))
        })?;
        Ok(())
    }

    /// Asks before a sync that changes most of the downloaded files on demand
    /// (`Account::pending_changes`): a program can have damaged them, here or
    /// online. `online` has the versions in the open folders.
    fn hold_many_changes(
        &mut self,
        a: &Account,
        state: &mut OnDemand,
        online: &[(String, Version)],
        mut not_listed: Vec<String>,
        deleted: usize,
    ) -> Result<()> {
        let [listed_here, listed_online] = last_files_known(a);
        let mut online: HashMap<String, SizeTime> = online
            .iter()
            .filter_map(|(p, v)| Some((p.clone(), size_time(v)?)))
            .collect();
        // A folder that goes from on demand to on is no answer: its files
        // still wait. The answer is for one change, so DriveCraft compares
        // the files with it too.
        let approved = &state.approved;
        let asked_about: HashSet<&String> =
            a.pending_changes.iter().chain(approved.keys()).collect();
        let waits_in_on =
            |p: &String| asked_about.contains(p) && a.is_synced_path(p) && !a.is_on_demand_file(p);
        let waiting = asked_about.iter().filter(|p| waits_in_on(p));
        let folders: BTreeSet<&str> = waiting.map(|p| ondemand::parent(p)).collect();
        for folder in folders {
            let entries = match self.list_entries(a, folder) {
                Err(_) if !self.is_gone_online(a, folder) => {
                    not_listed.push(folder.to_string());
                    continue;
                }
                entries => entries.unwrap_or_default(),
            };
            for entry in entries {
                if let Some(version) = entry.version.filter(|_| !entry.is_dir) {
                    let path = match folder {
                        "" => entry.name,
                        folder => format!("{folder}/{}", entry.name),
                    };
                    online.insert(nfc(&path), version);
                }
            }
        }
        let only_online: HashSet<String> = state.online_files.iter().map(|p| nfc(p)).collect();
        let known = listed_here
            .iter()
            .filter(|(p, _)| a.is_on_demand_file(p) || waits_in_on(p))
            .filter(|(p, _)| !only_online.contains(*p));
        let provider = abilities(a);
        let (mut count, mut changes) = (deleted, BTreeMap::new());
        let mut unknown = BTreeSet::new();
        for (path, last) in known {
            count += 1;
            let here = ondemand::stamp(&a.local_dir, path).and_then(|s| s.version());
            let online = online.get(path).copied();
            let same_here = |now| !reconcile::changed_here(now, *last);
            let same_online = |now| {
                let last = listed_online.get(path);
                last.is_some_and(|last| !reconcile::changed_online(now, *last, provider))
            };
            let mut change = (
                SideChange::of(here.map(same_here)),
                SideChange::of(online.map(same_online)),
            );
            let in_folder = |f: &String| {
                ondemand::parent(path) == nfc(f)
                    || (!f.is_empty() && settings::is_strictly_under(path, &nfc(f)))
            };
            if let Some(folder) = not_listed.iter().find(|f| in_folder(f))
                && online.is_none()
            {
                // A question that waits stays as it is.
                let last = state.asked.get(path).map(|(_, online)| *online);
                change.1 = last.unwrap_or(SideChange::Same);
                unknown.insert(folder.clone());
            }
            // The user deleted it on both sides, or moved its folder.
            if change == (SideChange::Gone, SideChange::Gone) {
                count -= 1;
                continue;
            }
            // A sync that failed can have sent an approved change already.
            let same = |(a, b)| reconcile::same_size_and_time(a, b);
            if change != (SideChange::Same, SideChange::Same)
                && let Some(answer) = approved.get(path)
                && here.zip(online).is_some_and(same)
            {
                change = *answer;
            }
            if change != (SideChange::Same, SideChange::Same) {
                changes.insert(path.clone(), change);
            }
        }
        // bisync could find many changes there after this check.
        if count > DELETE_LIMIT
            && let Some(folder) = unknown.first()
        {
            bail!(tf("cannot read {file}", &[("file", folder)]));
        }
        let same = |(p, change)| approved.get(p) == Some(change);
        let approved = changes.iter().all(same);
        state.asked = changes.clone();
        // A question stays until the answer, also when fewer files are left.
        let waits = changes.keys().any(|p| a.pending_changes.contains(p));
        let many = !approved && (waits || many_changes(changes.len() + deleted, count));
        let held: BTreeSet<String> = changes.into_keys().filter(|_| many).collect();
        if many && held != a.pending_changes {
            self.log(
                Some(&a.id),
                tn(
                    held.len(),
                    "{n} file changed at the same time. DriveCraft asks before it syncs it.",
                    "{n} files changed at the same time. DriveCraft asks before it syncs them.",
                ),
            );
        }
        if many {
            // Saved before the lines leave the lists (`start_bisync`).
            let paths = held.iter().cloned().collect();
            let session = session_name(&a.local_dir, &a.remote_fs());
            let lines = crate::listings::lines_of(&Settings::bisync_dir(), &session, &paths);
            for (held, lines) in state.held_lines.iter_mut().zip(lines) {
                crate::listings::replace_lines(held, lines);
            }
        }
        if let Some(account) = self.settings.account_mut(&a.id)
            && account.pending_changes != held
        {
            account.pending_changes = held;
            self.save();
        }
        Ok(())
    }

    /// The versions after the last sync in the folders that are on. The files
    /// on demand have their own check (`hold_many_changes`).
    fn last_files_on(a: &Account) -> Result<[HashMap<String, SizeTime>; 2]> {
        // The user approved these files (`Command::ConfirmChanges`).
        let state = OnDemand::load(&OnDemand::file(&a.id))?;
        Ok(last_files_known(a).map(|mut files| {
            files.retain(|p, _| {
                a.is_synced_path(p)
                    && !a.is_on_demand_file(p)
                    && !a.pending_changes.contains(p)
                    && !state.approved.contains_key(p)
            });
            files
        }))
    }

    /// The changes in the folders that are on that the user must approve
    /// (`Account::stopped_changes`), or nothing when the sync can run, also
    /// with `force`. With at most `DELETE_LIMIT` files there, many changes are
    /// normal. A resync sends no delete, so only edits count. An error is no
    /// permission.
    fn changes_to_approve(
        &self,
        a: &Account,
        now_here: &HashMap<String, SizeTime>,
        resync: bool,
    ) -> Result<BTreeMap<String, FileChanges>> {
        let [here, online] = Self::last_files_on(a)?;
        if here.len() <= DELETE_LIMIT && online.len() <= DELETE_LIMIT {
            return Ok(BTreeMap::new());
        }
        let rules = a.filter_rules(self.settings.download_blocked_files);
        let rules: Vec<&str> = rules.lines().filter(|l| !l.starts_with('#')).collect();
        let now_online = self.list_online(a, json!({ "FilterRule": rules }))?;
        let files = here.keys().chain(online.keys()).collect::<BTreeSet<_>>();
        let files = files.into_iter().map(|p| FileNow {
            path: p,
            last: [here.get(p).copied(), online.get(p).copied()],
            now: [now_here.get(p).copied(), now_online.get(p).copied()],
        });
        let files = files.filter(|f| !resync || f.now.iter().all(Option::is_some));
        Ok(reconcile::to_approve(
            files,
            &a.approved_changes,
            abilities(a),
            DELETE_LIMIT,
        ))
    }

    /// Before bisync: an error when most files in the folders that are on
    /// changed or were deleted on this computer, until the user answers.
    /// bisync stops only at deletes: with `createEmptySrcDirs`, it counts the
    /// folders as files that did not change.
    ///
    /// It does not look for edits online: that needs one more list of all
    /// online files before each sync.
    fn ask_first(&mut self, a: &Account, files: &Snapshot, resync: bool) -> Result<()> {
        let [last, _] = Self::last_files_on(a)?;
        let now = versions_here(files);
        let changed = last.iter().filter(|(p, last)| match now.get(*p) {
            Some(now) => reconcile::changed_here(*now, **last),
            None => !resync,
        });
        if !many_changes(changed.count(), last.len()) {
            return Ok(());
        }
        let changes = self.changes_to_approve(a, &now, resync)?;
        if changes.is_empty() {
            return Ok(());
        }
        self.ask_about(&a.id, changes);
        bail!(t(MANY_CHANGES))
    }

    /// Records the question about `changes` (`Account::stopped_changes`).
    fn ask_about(&mut self, id: &str, changes: BTreeMap<String, FileChanges>) {
        if let Some(a) = self.settings.account_mut(id) {
            a.stopped_changes = changes;
            // The question has these changes too.
            a.approved_changes.clear();
        }
        self.save();
    }

    /// After a stop of bisync at many changes: true when the sync can run
    /// again with `force`. Else it records the question for the user, if
    /// there is one.
    fn may_force(&mut self, id: &str) -> bool {
        let Some(a) = self.settings.account(id).cloned() else {
            return false;
        };
        let now = versions_here(&take_files(&a));
        match self.changes_to_approve(&a, &now, false) {
            Ok(changes) if changes.is_empty() => true,
            Ok(changes) => {
                self.ask_about(id, changes);
                false
            }
            Err(e) => {
                self.log(Some(id), format!("{e:#}"));
                false
            }
        }
    }

    /// A sync is complete, so no change waits for an answer after a stop.
    fn forget_stop(&mut self, id: &str) {
        if let Some(a) = self.settings.account_mut(id)
            && !(a.stopped_changes.is_empty() && a.approved_changes.is_empty())
        {
            a.stopped_changes.clear();
            a.approved_changes.clear();
            self.save();
        }
    }

    /// Before the account goes or gets another folder: no file of this folder
    /// waits for its next sync, and no lost job adds one.
    fn empty_backup_folders(&mut self, a: &Account, wait: String) -> Result<()> {
        if self.runtimes.get(&a.id).is_some_and(|r| r.job_lost) {
            if self.sync.is_some() {
                bail!(wait);
            }
            self.restart_rclone();
        }
        restore_replaced(a)?;
        self.deleted_to_trash(&a.id);
        Ok(())
    }

    /// After a successful sync: the local files that bisync deleted wait in
    /// their own folder, so that `restore_replaced` does not bring them back,
    /// and then go to the Trash.
    fn replaced_to_trash(&self, a: &Account) {
        let (from, to) = (replaced_dir(&a.id), deleted_dir(&a.id));
        if from.is_dir() {
            // Not a file outside the folders on demand, and not the old
            // version of a file that bisync replaced with the one online: that
            // one is in the new list. A file without a line there is another
            // one, which came after the delete.
            let [_, online] = listed_files(a);
            for path in Snapshot::take(&a.id, &from, |_| true).files.into_keys() {
                let deleted = a.is_on_demand_file(&path)
                    && (!online.contains_key(&nfc(&path))
                        || ondemand::local_kind(&a.local_dir, &path) == Local::Missing);
                if !deleted {
                    let _ = fs::remove_file(ondemand::disk_path(&from, &path));
                }
            }
            let free = (0..).map(|n| to.join(n.to_string())).find(|p| !p.exists());
            let moved = fs::create_dir_all(&to)
                .and_then(|()| fs::rename(&from, free.unwrap_or_else(|| to.join("last"))));
            if let Err(e) = moved {
                self.error(Some(&a.id), format!("{}: {e}", from.display()));
            }
        }
        self.deleted_to_trash(&a.id);
    }

    /// The files that `replaced_to_trash` left go to the Trash, whatever is at
    /// their path now. After an error, the next sync tries again.
    fn deleted_to_trash(&self, id: &str) {
        let dir = deleted_dir(id);
        for sync in fs::read_dir(&dir).into_iter().flatten().flatten() {
            for path in Snapshot::take(id, &sync.path(), |_| true).files.into_keys() {
                if let Err(e) = move_to_trash(&ondemand::disk_path(&sync.path(), &path)) {
                    self.error(
                        Some(id),
                        tf(
                            "Cannot move \"{file}\" to the Trash: {error}",
                            &[("file", &path), ("error", &format!("{e:#}"))],
                        ),
                    );
                    return;
                }
            }
            let _ = fs::remove_dir_all(sync.path());
        }
        let _ = fs::remove_dir(&dir);
    }

    /// True when `folder` is not online. An error of its own listing does not
    /// tell it: only the listing of a parent folder does.
    fn is_gone_online(&self, a: &Account, folder: &str) -> bool {
        if folder.is_empty() {
            return false;
        }
        let parent = ondemand::parent(folder);
        let name = folder.rsplit('/').next().unwrap_or(folder);
        match self.list_entries(a, parent) {
            // A provider that does not see the letter case lists the old name
            // too. Else, a new letter case is another folder.
            Ok(listed) => !listed.iter().any(|e| e.is_dir && nfc(&e.name) == nfc(name)),
            Err(_) => self.is_gone_online(a, parent),
        }
    }

    /// A downloaded file gets the new letter case of its name online. Linux
    /// would see a deleted file and a new one.
    fn follow_letter_case(&self, a: &Account, folder: &str, listed: &[Listed]) {
        let path = |name: &str| match folder {
            "" => name.to_string(),
            folder => format!("{folder}/{name}"),
        };
        let names: HashSet<String> = listed.iter().map(|e| nfc(&e.name)).collect();
        let Ok(entries) = fs::read_dir(ondemand::disk_path(&a.local_dir, folder)) else {
            return;
        };
        let entries: Vec<_> = entries.flatten().collect();
        let name_here = |e: &fs::DirEntry| nfc(&ondemand::synced_name(&e.file_name()).0);
        // Two files here: the other one keeps its name and its content.
        let mut names_here: HashSet<String> = entries.iter().map(name_here).collect();
        for entry in entries {
            let (old, _) = ondemand::synced_name(&entry.file_name());
            if names.contains(&nfc(&old)) || !entry.file_type().is_ok_and(|t| t.is_file()) {
                continue;
            }
            let mut same = listed
                .iter()
                .filter(|e| !e.is_dir && fold(&e.name) == fold(&old));
            if let (Some(new), None) = (same.next(), same.next())
                && !names_here.contains(&nfc(&new.name))
                && listed_files(a)[1].contains_key(&nfc(&path(&old)))
            {
                names_here.insert(nfc(&new.name));
                if let Err(e) = ondemand::rename_here(&a.local_dir, &path(&old), &path(&new.name)) {
                    self.error(Some(&a.id), format!("{old}: {e}"));
                }
            }
        }
    }

    /// Removes the temporary files of downloads that a stop left in `folder`.
    fn remove_old_partials(&self, a: &Account, folder: &str) {
        let Ok(entries) = fs::read_dir(ondemand::disk_path(&a.local_dir, folder)) else {
            return;
        };
        for entry in entries.flatten() {
            let (name, _) = ondemand::synced_name(&entry.file_name());
            let path = |name: &str| match folder {
                "" => name.to_string(),
                folder => format!("{folder}/{name}"),
            };
            if let Some(file) = ondemand::partial_of(&name)
                && !self
                    .downloads
                    .iter()
                    .any(|d| d.account == a.id && nfc(&d.path) == nfc(&path(file)))
            {
                ondemand::remove_old_partial(&a.local_dir, &path(&name));
            }
        }
    }

    /// The local files (names on the disk) that need a conflict name before a
    /// resync, for example a full resync: the resync would overwrite one of
    /// two versions, because it has no history. Empty for the first sync, and
    /// for a provider where this computer always wins. Also gives the files online.
    fn lost_in_resync(
        &self,
        a: &Account,
        files: &Snapshot,
    ) -> Result<(Vec<String>, HashMap<String, SizeTime>)> {
        let [listed_here, listed_online] = last_files_known(a);
        let provider = abilities(a);
        let dir = Settings::bisync_dir();
        let session = session_name(&a.local_dir, &a.remote_fs());
        let first =
            !crate::listings::exist(&dir, &session) && !crate::listings::aborted(&dir, &session);
        // Then the lists are older than the changes that the failed sync sent.
        let old_lists = crate::listings::aborted(&dir, &session);
        if first || provider.computer_wins {
            return Ok(Default::default());
        }
        let rules = a.filter_rules(self.settings.download_blocked_files);
        let rules: Vec<&str> = rules.lines().filter(|l| !l.starts_with('#')).collect();
        let online = self.list_online(a, json!({ "FilterRule": rules }))?;
        // The name can have a new letter case on one side. Then most disks and
        // providers have one file, and the resync overwrites one version.
        let here: HashSet<String> = files.files.keys().map(|p| nfc(p)).collect();
        let folded = |list: &HashMap<String, SizeTime>| -> HashMap<String, String> {
            list.keys().map(|p| (fold(p), p.clone())).collect()
        };
        let (names_online, names_here, names_listed) = (
            folded(&online),
            folded(&listed_here),
            folded(&listed_online),
        );
        let find =
            |list: &HashMap<String, SizeTime>, names: &HashMap<String, String>, key: &str| {
                let other = || list.get(names.get(&fold(key))?);
                list.get(key).or_else(other).copied()
            };
        let mut out = Vec::new();
        for name in files.files.keys() {
            let key = nfc(name);
            let exact = online.contains_key(&key);
            if !exact
                && names_online
                    .get(&fold(&key))
                    .is_none_or(|other| here.contains(other))
            {
                continue; // Only here: the resync uploads it.
            }
            let Some(online) = &find(&online, &names_online, &key) else {
                continue;
            };
            let Some((stamp, here)) = ondemand::stamp(&a.local_dir, name)
                .and_then(|stamp| Some((stamp, stamp.version()?)))
            else {
                bail!(tf(
                    "cannot read {file}",
                    &[("file", &a.local_dir.join(name).display().to_string())],
                ));
            };
            // Without a line in both lists, nobody knows the last version.
            let last = match (
                find(&listed_here, &names_here, &key),
                find(&listed_online, &names_listed, &key),
            ) {
                (Some(here), Some(online)) => Last {
                    here: Some(LastHere::File(here)),
                    online: Some(online),
                },
                _ => Last::default(),
            };
            let safe =
                reconcile::before_resync(here, *online, last, provider) == BeforeResync::Nothing;
            if safe {
                continue;
            }
            let same = self.same_hash(a, name, stamp)?.0;
            let sent = || old_lists && reconcile::same_size_and_time(here, *online);
            if !same.unwrap_or_else(sent) {
                out.push(name.clone());
            }
        }
        out.sort();
        Ok((out, online))
    }

    /// The version of each online file that `filter` includes.
    fn list_online(&self, a: &Account, filter: Value) -> Result<HashMap<String, SizeTime>> {
        let v = self.rc.call(
            "operations/list",
            json!({
                "fs": a.remote_fs(),
                "remote": "",
                "opt": { "recurse": true, "filesOnly": true },
                "_filter": filter,
            }),
        )?;
        let list = v["list"].as_array().into_iter().flatten();
        Ok(list
            .filter_map(|e| Some((nfc(e["Path"].as_str()?), online_version(e)?)))
            .collect())
    }

    /// A folder that is new on both sides, with another letter case or Unicode
    /// form in its name, gets the name that it has online. With two names,
    /// rclone stops at each sync ("nil pointer dereference" with
    /// `createEmptySrcDirs`, tested with v1.76.0).
    ///
    /// Nextcloud, Koofr, and Dropbox give each name the NFC form. So a folder with an NFD
    /// name (from a Mac) has another name online after its first sync, and
    /// bisync stops ("bisync aborted"). It gets the name online too, also in
    /// the lists: then nothing counts as deleted. The disk of a Mac sees one
    /// name in both forms, and bisync works.
    ///
    /// It lists only the folders that hold a folder of these two kinds.
    fn name_new_folders(&mut self, a: &Account) -> Result<()> {
        let session = session_name(&a.local_dir, &a.remote_fs());
        let [known_here, known_online] = crate::listings::prior(&Settings::bisync_dir(), &session)
            .map(|list| crate::listings::folders(&list));
        let mut queue = vec![String::new()];
        while let Some(parent) = queue.pop() {
            let path = |name: &str| match parent.as_str() {
                "" => name.to_string(),
                parent => format!("{parent}/{name}"),
            };
            let entries = fs::read_dir(ondemand::disk_path(&a.local_dir, &parent));
            // `file_type` does not follow a link.
            let names: Vec<String> = entries
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .map(|e| ondemand::synced_name(&e.file_name()))
                .filter(|(name, syncs)| *syncs && self.has_line(a, &format!("{}/", path(name))))
                .map(|(name, _)| name)
                .collect();
            let is_new = |name: &&String| !known_here.contains(&nfc(&path(name)));
            // A parent folder that is not online gives an error: no name there.
            let is_nfd = |name: &String| !cfg!(target_os = "macos") && nfc(name) != *name;
            let entries = match names.iter().any(|n| is_new(&n) || is_nfd(n)) {
                true => self.list_entries(a, &parent).unwrap_or_default(),
                false => Vec::new(),
            };
            let is_online = |name: &str| entries.iter().any(|e| e.is_dir && e.name == name);
            let online: Vec<&String> = entries
                .iter()
                .filter(|e| e.is_dir && !known_online.contains(&nfc(&path(&e.name))))
                .map(|e| &e.name)
                .collect();
            for name in &names {
                let other = nfc(name);
                if is_nfd(name) && is_online(&other) && !is_online(name) && !names.contains(&other)
                {
                    let (from, to) = (path(name), path(&other));
                    // The lists first: after a stop, the next sync does it again.
                    let dir = Settings::bisync_dir();
                    let old = crate::listings::rename_folder(&dir, &session, &from, &to)?;
                    match ondemand::rename_here(&a.local_dir, &from, &to) {
                        Ok(()) => {
                            // No change for Activity.
                            if let Some(r) = self.runtimes.get_mut(&a.id)
                                && let Some(last) = &mut r.last_files
                            {
                                last.rename_folder(&from, &to);
                            }
                            queue.push(to);
                        }
                        Err(e) => {
                            // The lists must have the name that the disk has.
                            crate::listings::undo_rename(&old)?;
                            self.error(Some(&a.id), format!("{from}: {e}"));
                        }
                    }
                    continue;
                }
                let mut same = online.iter().filter(|other| fold(other) == fold(name));
                let mut name = name;
                if is_new(&name)
                    && let (Some(other), None) = (same.next(), same.next())
                    && !names.contains(other)
                {
                    match ondemand::rename_here(&a.local_dir, &path(name), &path(other)) {
                        Ok(()) => name = other,
                        Err(e) => self.error(Some(&a.id), format!("{}: {e}", path(name))),
                    }
                }
                queue.push(path(name));
            }
        }
        Ok(())
    }

    /// Adds to `conflicts` the local files that changed here, and whose name
    /// differs from a file that changed online only in the letter case
    /// (`a.txt` and `A.txt`). bisync takes them as two files, but most disks
    /// and providers have only one: the upload would overwrite the online
    /// version (tested with v1.76.0). It lists only the folders of files that
    /// changed here, and adds what it lists to `online`.
    fn letter_case_conflicts(
        &self,
        a: &Account,
        files: &Snapshot,
        conflicts: &mut Vec<String>,
        online: &mut HashMap<String, SizeTime>,
    ) -> Result<()> {
        let [listed_here, listed_online] = listed_files(a);
        if listed_here.is_empty() {
            return Ok(()); // The first sync.
        }
        let mut folders: BTreeMap<&str, Vec<&String>> = BTreeMap::new();
        for name in files.files.keys().filter(|n| !conflicts.contains(n)) {
            let changed = listed_here.get(&nfc(name)).is_none_or(|last| {
                ondemand::stamp(&a.local_dir, name)
                    .and_then(|s| s.version())
                    .is_none_or(|now| reconcile::changed_here(now, *last))
            });
            if changed {
                folders
                    .entry(ondemand::parent(name))
                    .or_default()
                    .push(name);
            }
        }
        let known: HashMap<String, &SizeTime> = listed_online
            .iter()
            .map(|(p, last)| (fold(p), last))
            .collect();
        let here: HashSet<String> = files.files.keys().map(|p| nfc(p)).collect();
        let mut found = Vec::new();
        for (folder, names) in folders {
            // A folder that is not online yet gives an error: no conflict.
            for entry in self.list_entries(a, folder).unwrap_or_default() {
                let Some(version) = entry.version.filter(|_| !entry.is_dir) else {
                    continue;
                };
                let path = match folder {
                    "" => entry.name,
                    folder => format!("{folder}/{}", entry.name),
                };
                let key = nfc(&path);
                online.insert(key.clone(), version);
                if a.same_names.contains(&key) {
                    continue; // It does not sync.
                }
                let changed = known
                    .get(&fold(&path))
                    .is_none_or(|last| reconcile::changed_online(version, **last, abilities(a)));
                // With both names here, the disk sees the letter case.
                if !changed || here.contains(&key) {
                    continue;
                }
                let other = |n: &&&String| fold(n) == fold(&path);
                found.extend(names.iter().find(other).map(|n| n.to_string()));
            }
        }
        if !found.is_empty() {
            let info = self
                .rc
                .call("operations/fsinfo", json!({ "fs": a.remote_fs() }))?;
            let one_file = info["Features"]["CaseInsensitive"].as_bool() == Some(true);
            if one_file || !cfg!(target_os = "linux") {
                conflicts.extend(found);
            }
        }
        Ok(())
    }

    /// The name, and the size and modification time (RFC 3339) online of each
    /// of `paths`, by the NFC form, with one request. The name has the form of
    /// the provider. A file that is not online is not in the result.
    fn stat_online<'a>(
        &self,
        a: &Account,
        paths: impl Iterator<Item = &'a String>,
    ) -> Result<HashMap<String, (String, Version)>> {
        self.list_rules(a, paths.flat_map(|p| ondemand::file_rules(p)).collect())
    }

    /// `stat_online` for all files that the include `rules` give.
    fn list_rules(
        &self,
        a: &Account,
        rules: Vec<String>,
    ) -> Result<HashMap<String, (String, Version)>> {
        if rules.is_empty() {
            return Ok(HashMap::new()); // Without rules, rclone lists all files.
        }
        let v = self.rc.call(
            "operations/list",
            json!({
                "fs": a.remote_fs(),
                "remote": "",
                "opt": { "recurse": true, "filesOnly": true },
                "_filter": { "IncludeRule": rules },
            }),
        )?;
        Ok(v["list"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|e| {
                let path = e["Path"].as_str()?;
                let version = (e["Size"].as_u64()?, e["ModTime"].as_str()?.to_string());
                Some((nfc(path), (path.to_string(), version)))
            })
            .collect())
    }

    /// Handles the real files that the user deleted in the folders on demand:
    /// bisync does not ask before a delete.
    ///
    /// A file that did not change online since the last sync becomes a
    /// placeholder that the user deleted, with the same rules
    /// (`apply_found`): DriveCraft deletes it online, or asks first. A file
    /// that changed online gets a placeholder. All of them leave the lists of
    /// bisync, so they do not count as deletes.
    fn delete_without_bisync(
        &mut self,
        a: &Account,
        state: &mut OnDemand,
        last: &HashSet<String>,
        here: &HashSet<String>,
    ) -> Result<usize> {
        if self.locked(a) {
            return Ok(0);
        }
        let [_, listed] = listed_files(a);
        // A new letter case is a rename: for some providers, the old name is
        // the same file, so a delete would remove the renamed file.
        let new_names: HashSet<String> = here.difference(last).map(|p| fold(p)).collect();
        // A rename is no delete: bisync sends it without a question.
        let [listed_here, _] = listed_files(a);
        let mut new_versions: Vec<SizeTime> = here
            .difference(last)
            .filter_map(|p| ondemand::stamp(&a.local_dir, p)?.version())
            .collect();
        let renamed: HashSet<&String> = last
            .difference(here)
            .filter(|p| {
                let version = listed_here.get(*p);
                let at = new_versions.iter().position(|v| Some(v) == version);
                at.map(|at| new_versions.swap_remove(at)).is_some()
            })
            .collect();
        let gone: HashSet<String> = last
            .difference(here)
            .filter(|p| {
                !renamed.contains(p)
                    && a.is_on_demand_file(p)
                    && !new_names.contains(&fold(p))
                    && ondemand::local_kind(&a.local_dir, p) == Local::Missing
            })
            .cloned()
            .collect();
        let only_online = state.only_online();
        let candidates: Vec<&String> = gone.iter().filter(|p| !only_online(p)).collect();
        // An error stops this sync: the next one tries again.
        let online = self.stat_online(a, candidates.iter().copied())?;
        // The other files, for the count of the changes below. With one rule
        // for each folder, also many files are fast.
        let known: Vec<(&String, &SizeTime)> = listed_here
            .iter()
            .filter(|(p, _)| a.is_on_demand_file(p) && !only_online(p))
            .collect();
        let others = if online.is_empty() || known.len() <= DELETE_LIMIT {
            None
        } else {
            let folders: BTreeSet<&str> = known.iter().map(|(p, _)| ondemand::parent(p)).collect();
            let rules = folders.into_iter().flat_map(|folder| match folder {
                "" => vec!["/*".to_string()],
                folder => {
                    let rules = ondemand::file_rules(folder).into_iter();
                    rules.map(|rule| format!("{rule}/*")).collect()
                }
            });
            Some(self.list_rules(a, rules.collect())?)
        };
        // By the name of the provider: a delete needs that Unicode form.
        let deleted: BTreeMap<String, Version> = candidates
            .into_iter()
            .filter_map(|p| {
                let (name, version) = online.get(p)?;
                // It was here after the last sync (`last`).
                let known = *listed.get(p)?;
                let last = last_versions(Some(known), Some(known));
                let now = size_time(version)?;
                (reconcile::decide(Here::Missing, Some(now), last, abilities(a))
                    == Action::DeleteOnline)
                    .then(|| (name.clone(), version.clone()))
            })
            .collect();
        // With an entry, "Keep online" gives the placeholder back. It is
        // saved before the lines go: after a crash, the file stays online.
        state.online_files.extend(deleted.keys().cloned());
        state.online_versions.extend(deleted.clone());
        state.save(&OnDemand::file(&a.id))?;
        // An error stops this sync (`remove_lines`).
        remove_from_listings(a, &gone)?;
        // Changes at the same time count too (`hold_many_changes`).
        let changed_online = |p: &String| {
            let now = |all: &HashMap<_, (_, Version)>| size_time(&all.get(p)?.1);
            others.as_ref().is_some_and(|all| {
                now(all)
                    .zip(listed.get(p))
                    .is_none_or(|(now, last)| reconcile::changed_online(now, *last, abilities(a)))
            })
        };
        let changed = |(p, last): &&(&String, &SizeTime)| {
            ondemand::stamp(&a.local_dir, p)
                .and_then(|s| s.version())
                .is_some_and(|now| reconcile::changed_here(now, **last) || changed_online(p))
        };
        let count = deleted.len();
        let changes = known.iter().filter(changed).count() + count;
        let ask = many_changes(changes, known.len());
        let found = deleted
            .into_keys()
            .map(|path| Found::Deleted {
                path,
                folder: false,
            })
            .collect();
        self.apply_found(a, state, found, ask);
        Ok(count)
    }

    /// The rclone path of `path` in the account, for a call that takes only
    /// `fs` (a folder move).
    fn remote_path(a: &Account, path: &str) -> String {
        format!("{}{path}", a.remote_fs())
    }

    /// True when `path` exists online. An error counts as true, so that no
    /// move overwrites a file that DriveCraft did not see.
    fn exists_online(&self, a: &Account, path: &str) -> bool {
        self.rc
            .call(
                "operations/stat",
                json!({ "fs": a.remote_fs(), "remote": path }),
            )
            .map_or(true, |v| !v["item"].is_null())
    }

    /// Does online what the user did to placeholders (`OnDemand::detect`),
    /// or to real files (`delete_without_bisync`, only deletes):
    /// renames and moves at once; a removed suffix downloads the file; deletes
    /// at once only for a few files on a provider with an online trash, else
    /// after a question (`Account::pending_deletes`).
    fn apply_found(&mut self, a: &Account, state: &mut OnDemand, found: Vec<Found>, ask: bool) {
        let mut deletes = Vec::new();
        for f in found {
            match f {
                Found::Moved { from, to, folder } => self.move_online(a, state, &from, &to, folder),
                Found::Unsuffixed { from, to } => self.unsuffixed(a, state, &from, &to),
                Found::Deleted { path, folder } => deletes.push((path, folder)),
            }
        }
        deletes.retain(|(p, _)| !a.pending_deletes.contains(p));
        // The user did not see a version that is new online, so it stays. A
        // name that is not online can be another file for the provider (`A.txt`
        // for `a.txt`), so no delete goes there. After an error, nothing is
        // deleted, and the placeholders come back.
        let files = deletes.iter().filter(|(_, folder)| !folder);
        let online = match self.stat_online(a, files.map(|(p, _)| p)) {
            Ok(online) => online,
            Err(e) => {
                return self.error(
                    Some(&a.id),
                    tf(
                        "Cannot delete the files online: {error}",
                        &[("error", &format!("{e:#}"))],
                    ),
                );
            }
        };
        deletes.retain(|(p, folder)| {
            let last = state.online_versions.get(p).and_then(size_time);
            let now = online.get(&nfc(p)).and_then(|(_, v)| size_time(v));
            *folder
                || now.is_some_and(|now| {
                    last.is_none_or(|last| !reconcile::changed_online(now, last, abilities(a)))
                })
        });
        if deletes.is_empty() {
            return;
        }
        let backend = crate::providers::provider(&a.provider).map_or("", |p| p.backend);
        let ask = ask
            || !ondemand::has_online_trash(backend)
            || !a.pending_deletes.is_empty()
            || deletes.len() > DELETE_LIMIT
            || deletes.iter().any(|(_, folder)| *folder);
        if ask {
            let count = deletes.len();
            if let Some(account) = self.settings.account_mut(&a.id) {
                account
                    .pending_deletes
                    .extend(deletes.into_iter().map(|(p, _)| p));
            }
            self.save();
            self.log(
                Some(&a.id),
                tn(
                    count,
                    "You deleted {n} item. DriveCraft asks before it deletes it online.",
                    "You deleted {n} items. DriveCraft asks before it deletes them online.",
                ),
            );
            return;
        }
        for (path, folder) in deletes {
            self.delete_online(a, state, &path, folder);
        }
    }

    /// Deletes a file or folder online, and forgets it. An error keeps it:
    /// its placeholder comes back at the next sync.
    fn delete_online(&mut self, a: &Account, state: &mut OnDemand, path: &str, folder: bool) {
        let (call, online) = if folder {
            ("operations/purge", path.to_string())
        } else {
            ("operations/deletefile", self.file_online(a, path))
        };
        match self
            .rc
            .call(call, json!({ "fs": a.remote_fs(), "remote": online }))
        {
            Ok(_) => {
                state.forget(path);
                let _ = ondemand::remove_placeholders_under(&a.local_dir, path);
                self.log(
                    Some(&a.id),
                    tf("\"{file}\" is deleted online too.", &[("file", path)]),
                );
            }
            Err(e) => self.error(
                Some(&a.id),
                tf(
                    "Cannot delete {file} online: {error}",
                    &[("file", path), ("error", &format!("{e:#}"))],
                ),
            ),
        }
    }

    /// Renames or moves a file or folder online, as the user did with its
    /// placeholder or open folder. A path that exists online stops the move:
    /// the moved placeholder goes, and the old one comes back. Outside the
    /// Online only folders, the entry leaves the state: the sync downloads
    /// it there.
    fn move_online(
        &mut self,
        a: &Account,
        state: &mut OnDemand,
        from: &str,
        to: &str,
        folder: bool,
    ) {
        let open = state.is_open(from);
        if !is_safe_relative(to) || nfc(to) == nfc(from) {
            return;
        }
        // A new letter case: many providers find the old name too.
        let same = fold(to) == fold(from);
        if same && folder && open {
            // The disk or the provider perhaps finds both names, and bisync
            // does not. So the folder gets its name online back.
            if let Err(e) = ondemand::rename_here(&a.local_dir, to, from) {
                self.error(Some(&a.id), format!("{to}: {e}"));
            }
            return;
        }
        if same && folder {
            // The placeholder: a move of the folder to itself is not safe.
            state.rename(from, to);
            return;
        }
        if !same && self.exists_online(a, to) {
            self.error(
                Some(&a.id),
                tf(
                    "Cannot move {file} to {target} online, because {target} exists online.",
                    &[("file", from), ("target", to)],
                ),
            );
            if !open {
                let _ = ondemand::remove_placeholder(&a.local_dir, to);
            }
            return;
        }
        let moved = if folder {
            self.rc.call(
                "sync/move",
                json!({
                    "srcFs": Self::remote_path(a, from),
                    "dstFs": Self::remote_path(a, to),
                    "deleteEmptySrcDirs": true,
                }),
            )
        } else {
            let mut last = from.to_string();
            let steps = ondemand::rename_steps(from, to).into_iter();
            steps
                .map(|step| {
                    let source = std::mem::replace(&mut last, step.clone());
                    self.rc.call(
                        "operations/movefile",
                        json!({
                            "srcFs": a.remote_fs(),
                            "srcRemote": source,
                            "dstFs": a.remote_fs(),
                            "dstRemote": step,
                        }),
                    )
                })
                .collect::<Result<Vec<_>>>()
                .map(|_| Value::Null)
        };
        if let Err(e) = moved {
            self.error(
                Some(&a.id),
                tf(
                    "Cannot move {file} to {target} online: {error}",
                    &[("file", from), ("target", to), ("error", &format!("{e:#}"))],
                ),
            );
            if !open {
                let _ = ondemand::remove_placeholder(&a.local_dir, to);
            } else if same {
                let _ = ondemand::rename_here(&a.local_dir, to, from);
            }
            return;
        }
        if a.in_ondemand_area(to) {
            state.rename(from, to);
        } else {
            state.forget(from);
            if open {
                let _ = ondemand::remove_placeholders_under(&a.local_dir, to);
            } else {
                let _ = ondemand::remove_placeholder(&a.local_dir, to);
            }
        }
        self.log(
            Some(&a.id),
            tf(
                "\"{file}\" is now \"{target}\" online too.",
                &[("file", from), ("target", to)],
            ),
        );
    }

    /// The user removed the suffix of a placeholder: the file downloads to
    /// that name (after a move online, if the name changed).
    fn unsuffixed(&mut self, a: &Account, state: &mut OnDemand, from: &str, to: &str) {
        if nfc(from) != nfc(to) {
            if !is_safe_relative(to) || self.exists_online(a, to) {
                let _ = ondemand::remove_empty_file(&a.local_dir, to);
                return;
            }
            self.move_online(a, state, from, to, false);
        }
        if let Err(e) = ondemand::remove_empty_file(&a.local_dir, to) {
            self.error(
                Some(&a.id),
                tf(
                    "Cannot download {file}: {error}",
                    &[("file", to), ("error", &e.to_string())],
                ),
            );
            return;
        }
        if state.placeholder(to).is_some()
            && let Err(e) = self.start_download(a, to, false)
        {
            self.error(
                Some(&a.id),
                tf(
                    "Cannot download {file}: {error}",
                    &[("file", to), ("error", &format!("{e:#}"))],
                ),
            );
        }
    }

    /// The answer to a conflict (`Command::ResolveConflict`).
    fn resolve_conflict(&mut self, id: &str, path: &str, keep: Option<&str>) {
        if self.sync.as_ref().is_some_and(|s| s.account == id) {
            self.error(
                Some(id),
                t("This account syncs now. Wait until the sync is complete.").into(),
            );
            return;
        }
        let Some(a) = self.settings.account(id) else {
            return;
        };
        let Some(conflict) = a.conflicts.iter().find(|c| c.path == path).cloned() else {
            return;
        };
        let local_dir = a.local_dir.clone();
        // The same checks as before a sync: never change files in a folder
        // that DriveCraft must not touch.
        if let Err(e) = check_local_dir(&local_dir, &home(), &self.settings.other_account_dirs(id))
        {
            self.error(Some(id), format!("{e:#}"));
            return;
        }
        if let Some(keep) = keep {
            if let Err(e) = conflicts::resolve(&local_dir, &conflict, keep, move_to_trash) {
                self.error(
                    Some(id),
                    tf(
                        "Cannot keep the version of \"{file}\": {error}",
                        &[("file", path), ("error", &format!("{e:#}"))],
                    ),
                );
                return;
            }
            self.log(
                Some(id),
                tf(
                    "DriveCraft keeps one version of \"{file}\". The other versions are in \
                     the Trash. The next sync sends the change online.",
                    &[("file", path)],
                ),
            );
            // Send the change online soon.
            self.mark_due(id);
        } else {
            self.log(
                Some(id),
                tf(
                    "DriveCraft keeps all versions of \"{file}\".",
                    &[("file", path)],
                ),
            );
        }
        if let Some(a) = self.settings.account_mut(id) {
            a.conflicts.retain(|c| c.path != path);
        }
        self.save();
    }

    /// The answer to the delete question (`Command::ConfirmDeletes`). With
    /// `delete`, each of `paths` that is still missing is deleted online, but
    /// not a real file that changed online while the question waited. Without
    /// it, the placeholders come back at the next sync.
    fn confirm_deletes(&mut self, id: &str, paths: &BTreeSet<String>, delete: bool) {
        let Some(a) = self.settings.account(id).cloned() else {
            return;
        };
        let paths: Vec<&String> = a.pending_deletes.intersection(paths).collect();
        let file = OnDemand::file(id);
        let loaded = OnDemand::load(&file).and_then(|state| {
            if delete {
                self.check_connection(id)?;
            }
            let known = paths
                .iter()
                .copied()
                .filter(|p| delete && state.online_versions.contains_key(*p));
            let online = self.stat_online(&a, known)?;
            Ok((state, online))
        });
        // After an error, the question stays.
        let (mut state, online) = match loaded {
            Ok(loaded) => loaded,
            Err(e) => {
                self.error(
                    Some(id),
                    tf(
                        "Cannot delete the files online: {error}",
                        &[("error", &format!("{e:#}"))],
                    ),
                );
                return;
            }
        };
        if !delete {
            // The real files of a deleted folder stay online too.
            let missing = paths
                .iter()
                .filter(|p| ondemand::local_kind(&a.local_dir, p) == Local::Missing)
                .map(|p| p.to_string())
                .collect();
            state.keep_online(&missing, &self.files_of_last_sync(&a));
            if let Err(e) = state.save(&file) {
                self.error(Some(id), format!("{e:#}"));
                return; // The question stays.
            }
        }
        if let Some(account) = self.settings.account_mut(id) {
            account.pending_deletes.retain(|p| !paths.contains(&p));
        }
        self.save();
        if !delete {
            self.log(
                Some(id),
                t("The files stay online. Their placeholders come back at the next sync.").into(),
            );
            self.mark_due(id);
            return;
        }
        for path in paths {
            if let Some(version) = state.online_versions.get(path)
                && !online
                    .get(&nfc(path))
                    .is_some_and(|(_, now)| same_version(version, now))
            {
                continue; // It changed online: its placeholder comes back.
            }
            let open = state.is_open(path);
            let folder = open || matches!(state.placeholder(path), Some(Placeholder::Folder(_)));
            let local = if open {
                path.clone()
            } else {
                format!("{path}{}", ondemand::SUFFIX)
            };
            // The user can have made the placeholder again since then, or
            // put the real file back.
            if (open || state.placeholder(path).is_some())
                && ondemand::local_kind(&a.local_dir, path) != Local::File
                && ondemand::local_kind(&a.local_dir, &local) == Local::Missing
            {
                self.delete_online(&a, &mut state, path, folder);
            }
        }
        if let Err(e) = state.save(&file) {
            self.error(
                Some(id),
                tf(
                    "Cannot delete the files online: {error}",
                    &[("error", &format!("{e:#}"))],
                ),
            );
        }
    }

    /// Starts the download of `path` in the background (an `_async` rclone
    /// job, `poll_downloads`), to a hidden partial file. With `open`, the
    /// file opens when it is complete.
    fn start_download(&mut self, a: &Account, path: &str, open: bool) -> Result<()> {
        if self
            .downloads
            .iter()
            .any(|d| d.account == a.id && nfc(&d.path) == nfc(path))
        {
            return Ok(());
        }
        let online = self.file_online(a, path);
        let before = self
            .stat_file(&a.remote_fs(), &online)
            .map(|(_, size, time)| (size, time));
        let v = self.rc.call(
            "operations/copyfile",
            json!({
                "srcFs": a.remote_fs(),
                "srcRemote": online,
                "dstFs": a.local_dir,
                "dstRemote": ondemand::partial_path(&ondemand::path_here(&a.local_dir, path)),
                "_async": true,
                // The target is a temporary file already.
                "_config": { "Inplace": true },
            }),
        )?;
        let job = v["jobid"]
            .as_i64()
            .with_context(|| t("rclone did not return a job id"))?;
        self.downloads.push(Download {
            account: a.id.clone(),
            path: path.to_string(),
            job,
            open,
            before,
        });
        self.log(
            Some(&a.id),
            tf("Downloading \"{file}\"…", &[("file", path)]),
        );
        Ok(())
    }

    /// Finishes the downloads whose rclone job ended.
    fn poll_downloads(&mut self) {
        let mut i = 0;
        let mut running = Vec::new();
        while i < self.downloads.len() {
            let job = self.downloads[i].job;
            let status = self.rc.call("job/status", json!({ "jobid": job }));
            let finished = status
                .as_ref()
                .map_or(true, |s| s["finished"].as_bool().unwrap_or(false));
            if !finished {
                let st = self
                    .rc
                    .call("core/stats", json!({ "group": format!("job/{job}") }))
                    .unwrap_or_default();
                let total = st["totalBytes"].as_u64().filter(|n| *n > 0);
                running.push(DownloadProgress {
                    account: self.downloads[i].account.clone(),
                    path: self.downloads[i].path.clone(),
                    done: st["bytes"].as_u64().unwrap_or(0),
                    total,
                });
                i += 1;
                continue;
            }
            let d = self.downloads.remove(i);
            let result = match status {
                Ok(s) if s["success"].as_bool().unwrap_or(false) => Ok(()),
                Ok(s) => Err(s["error"].as_str().unwrap_or("unknown error").to_string()),
                Err(e) => Err(format!("{e:#}")),
            };
            self.download_done(d, result);
        }
        self.emit.send(Event::Downloads(running));
    }

    /// The end of a download: the file gets its name and loses its rule, or
    /// the partial file goes and the placeholder stays.
    fn download_done(&mut self, d: Download, result: Result<(), String>) {
        let Some(a) = self.settings.account(&d.account).cloned() else {
            return;
        };
        let file = OnDemand::file(&a.id);
        let partial = ondemand::partial_path(&d.path);
        let downloaded = ondemand::stamp(&a.local_dir, &partial).and_then(|s| s.version());
        let finished = result.and_then(|()| {
            ondemand::finish_download(&a.local_dir, &d.path).map_err(|e| e.to_string())?;
            // The rule goes: the next sync finds the file on both sides, the
            // same, and copies nothing.
            let mut state = OnDemand::load(&file).map_err(|e| format!("{e:#}"))?;
            // `forget` removes the ID too: an old ID must never make the
            // next refresh take the missing placeholder as a delete.
            state.forget(&d.path);
            if let Some(before) = &d.before {
                state.online_versions.insert(d.path.clone(), before.clone());
            }
            state.save(&file).map_err(|e| format!("{e:#}"))
        });
        match finished {
            Ok(()) => {
                self.log(
                    Some(&a.id),
                    tf("\"{file}\" is now on this computer.", &[("file", &d.path)]),
                );
                if let Some(lines) = self.listing_lines(&a, &d)
                    // An edit just after the download is a change.
                    && ondemand::stamp(&a.local_dir, &d.path).and_then(|s| s.version()) == downloaded
                    && let Some(r) = self.runtimes.get_mut(&a.id)
                {
                    r.downloaded.push(lines);
                }
                if d.open {
                    self.emit.send(Event::PlaceholderOpened {
                        account: a.id.clone(),
                        path: a.local_dir.join(&d.path),
                    });
                }
            }
            Err(e) => {
                ondemand::remove_partial(&a.local_dir, &d.path);
                let _ = ondemand::make_placeholder(&a.local_dir, &d.path);
                let message = if a.provider == "koofr" && koofr::is_blocked(&e) {
                    no_download_message(&d.path, false)
                } else {
                    tf(
                        "Cannot download {file}: {error}",
                        &[("file", &d.path), ("error", &e)],
                    )
                };
                self.error(Some(&a.id), message);
            }
        }
    }

    /// Opens the placeholder `file` (`Command::OpenPlaceholder`). A file
    /// starts to download in the background and returns None:
    /// `download_done` opens it. A folder opens at once: it returns the
    /// account and the local folder.
    /// The account of a file that the user selected in the file manager,
    /// and the path of the file in the account.
    fn account_of_file(&self, file: &Path) -> Result<(Account, String)> {
        let (a, rel) = self
            .settings
            .accounts
            .iter()
            .find_map(|a| ondemand::relative(&a.local_dir, file).map(|rel| (a.clone(), rel)))
            .with_context(|| t("this file is not in the folder of an account"))?;
        check_local_dir(
            &a.local_dir,
            &home(),
            &self.settings.other_account_dirs(&a.id),
        )?;
        Ok((a, rel))
    }

    fn free_up_files(&mut self, files: &[PathBuf]) {
        let mut due: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for file in files {
            let (a, rel) = match self.account_of_file(file) {
                Ok(found) => found,
                Err(e) => {
                    self.error(None, format!("{}: {e:#}", file.display()));
                    continue;
                }
            };
            if ondemand::local_kind(&a.local_dir, &rel) == Local::Placeholder {
                continue; // Its space is free already.
            }
            let kind = ondemand::local_kind(&a.local_dir, &rel);
            let allowed = a.is_online_only(&rel)
                || (a.root_on_demand && !rel.contains('/') && kind == Local::File);
            if allowed
                && let Some(account) = self.settings.account_mut(&a.id)
                && account.free_up(&rel)
            {
                due.insert(a.id.clone());
            } else if !allowed {
                self.log(
                    Some(&a.id),
                    tf(
                        "\"{file}\" stays on this computer, because its folder does not have files on demand. Set the folder to On demand first.",
                        &[("file", &rel)],
                    ),
                );
            }
        }
        if !due.is_empty() {
            self.save();
            for id in due {
                self.mark_due(&id);
            }
        }
    }

    fn download_files(&mut self, files: &[PathBuf]) {
        // One connection check for all files of an account.
        let mut connected = BTreeMap::new();
        for file in files {
            let result = self.account_of_file(file).and_then(|(a, rel)| {
                let Some(target) = rel
                    .strip_suffix(ondemand::SUFFIX)
                    .filter(|_| ondemand::local_kind(&a.local_dir, &rel) == Local::Placeholder)
                else {
                    return Ok(()); // A real file is here already.
                };
                let state = OnDemand::load(&OnDemand::file(&a.id))
                    .with_context(|| t("cannot read the list of the files that are only online"))?;
                match state.placeholder(target) {
                    Some(Placeholder::File(online)) => {
                        if !connected.contains_key(&a.id) {
                            let result = self.check_connection(&a.id);
                            connected.insert(a.id.clone(), result.is_ok());
                            result?;
                        }
                        match connected[&a.id] {
                            true => self.start_download(&a, &online, false),
                            false => Ok(()), // The first file has the error.
                        }
                    }
                    Some(Placeholder::Folder(_)) => {
                        self.log(
                            Some(&a.id),
                            tf(
                                "\"{folder}\" is a folder. To download all its files, set it to On in DriveCraft.",
                                &[("folder", target)],
                            ),
                        );
                        Ok(())
                    }
                    None => bail!(t("this is not a placeholder of DriveCraft")),
                }
            });
            if let Err(e) = result {
                self.error(None, format!("{}: {e:#}", file.display()));
            }
        }
    }

    fn open_placeholder(&mut self, file: &Path) -> Result<Option<(String, PathBuf)>> {
        let (id, rel) = self
            .settings
            .accounts
            .iter()
            .find_map(|a| ondemand::relative(&a.local_dir, file).map(|rel| (a.id.clone(), rel)))
            .with_context(|| t("this file is not in the folder of an account"))?;
        let a = self
            .settings
            .account(&id)
            .cloned()
            .with_context(|| t("the account does not exist any more"))?;
        check_local_dir(
            &a.local_dir,
            &home(),
            &self.settings.other_account_dirs(&id),
        )?;
        let target = rel
            .strip_suffix(ondemand::SUFFIX)
            .filter(|_| ondemand::local_kind(&a.local_dir, &rel) == Local::Placeholder)
            .with_context(|| t("this is not a placeholder of DriveCraft"))?;
        let state_file = OnDemand::file(&id);
        let mut state = OnDemand::load(&state_file)
            .with_context(|| t("cannot read the list of the files that are only online"))?;
        self.check_connection(&id)?;
        match state.placeholder(target) {
            Some(Placeholder::File(online)) => {
                self.start_download(&a, &online, true)?;
                Ok(None)
            }
            Some(Placeholder::Folder(online)) => {
                let listed = self.list_entries(&a, &online)?;
                ondemand::make_folder(&a.local_dir, &online)?;
                state.closed_folders.remove(&online);
                state.open_folders.insert(online.clone());
                let plan = ondemand::plan_folder(
                    &state,
                    &online,
                    &listed,
                    |p| ondemand::local_kind(&a.local_dir, p),
                    |_| false,
                );
                for change in plan {
                    state.apply(&a.local_dir, &change)?;
                }
                // The rules change before the placeholder goes: a crash
                // between the two leaves the placeholder of an open folder,
                // which the next sync removes as unknown.
                ondemand::remove_placeholder(&a.local_dir, &online)?;
                state.record_ids(&a.local_dir, &a.ondemand_roots());
                state.save(&state_file)?;
                Ok(Some((id, a.local_dir.join(&online))))
            }
            None => bail!(t(
                "DriveCraft does not know this placeholder. The next sync updates the placeholders."
            )),
        }
    }

    /// True when the local file `path` with `local` is the same as the
    /// online file: the same size, and the same hash when the provider has
    /// one, else the same modification time. An error tells why DriveCraft
    /// cannot compare them. A file that is not online is not the same.
    fn same_online(&self, a: &Account, path: &str, local: ondemand::Stamp) -> Result<bool> {
        let (same, info, item) = self.same_hash(a, path, local)?;
        if let Some(same) = same {
            return Ok(same);
        }
        // Without a hash: the file lists of the last sync, which just ended
        // with success. bisync made the two copies the same, or compared
        // them byte by byte ("check --download"), so a file that has its
        // listed size and time on both sides is the same on both sides.
        if let Some(same) = self.same_as_last_sync(a, path, local, &item) {
            return Ok(same);
        }
        // Else the modification time, when the provider keeps it. rclone
        // gives `ModTimeNotSupported` (100 years) as the precision of a
        // provider without times.
        let precision_ns = info["Precision"].as_u64().unwrap_or(u64::MAX);
        if precision_ns >= 24 * 60 * 60 * 1_000_000_000 {
            bail!(t(
                "the provider has no hash and no modification time for this file, so DriveCraft cannot compare it"
            ));
        }
        let online: jiff::Timestamp = item["ModTime"]
            .as_str()
            .unwrap_or_default()
            .parse()
            .with_context(|| t("the provider gave no modification time"))?;
        let Some(here) = local
            .modified
            .and_then(|m| jiff::Timestamp::try_from(m).ok())
        else {
            return Ok(false);
        };
        let difference = online.as_nanosecond().abs_diff(here.as_nanosecond());
        Ok(difference <= u128::from(precision_ns.max(1_000_000_000)))
    }

    /// The part of `same_online` that compares the size and the hash. None
    /// when the online file has no hash. Also gives the answers of
    /// `operations/fsinfo` and `operations/stat` (its item).
    fn same_hash(
        &self,
        a: &Account,
        path: &str,
        local: ondemand::Stamp,
    ) -> Result<(Option<bool>, Value, Value)> {
        let info = self
            .rc
            .call("operations/fsinfo", json!({ "fs": a.remote_fs() }))?;
        let mut stat = self.rc.call(
            "operations/stat",
            json!({ "fs": a.remote_fs(), "remote": path, "opt": { "showHash": true } }),
        )?;
        let item = stat["item"].take();
        if item.is_null()
            || item["IsDir"].as_bool() == Some(true)
            || item["Size"].as_u64() != Some(local.len)
        {
            return Ok((Some(false), info, item));
        }
        let online_hash = info["Hashes"]
            .as_array()
            .into_iter()
            .flatten()
            .find_map(|h| {
                let kind = h.as_str()?;
                let value = item["Hashes"][kind].as_str().filter(|v| !v.is_empty())?;
                Some((kind.to_string(), value.to_string()))
            });
        if let Some((kind, online)) = online_hash {
            let here = self.rc.call(
                "operations/hashsumfile",
                json!({ "fs": a.local_dir, "remote": path, "hashType": kind }),
            )?;
            let here = here["hash"].as_str().unwrap_or_default();
            let same = !here.is_empty() && here.eq_ignore_ascii_case(&online);
            return Ok((Some(same), info, item));
        }
        Ok((None, info, item))
    }

    /// True when the local file (`local`) and the online file (`online`, an
    /// `operations/stat` item) have the size and the modification time of
    /// their lines in the bisync file lists. None when a list has no line
    /// for the file, or when a bisync runs.
    fn same_as_last_sync(
        &self,
        a: &Account,
        path: &str,
        local: ondemand::Stamp,
        online: &Value,
    ) -> Option<bool> {
        let dir = Settings::bisync_dir();
        let session = session_name(&a.local_dir, &a.remote_fs());
        if crate::listings::locked(&dir, &session) {
            return None;
        }
        let file = |side: &str| dir.join(format!("{session}.{side}.lst"));
        let listed_here = crate::listings::entry(&file("path1"), path)?;
        let listed_online = crate::listings::entry(&file("path2"), path)?;
        let time = online["ModTime"]
            .as_str()
            .and_then(|t| t.parse::<jiff::Timestamp>().ok());
        let provider = abilities(a);
        let time = time.or(provider.computer_wins.then_some(listed_online.1));
        let (Some(here), Some(online)) = (local.version(), online["Size"].as_u64().zip(time))
        else {
            return Some(false);
        };
        Some(reconcile::same_as_listed(
            (here, online),
            (listed_here, listed_online),
            provider,
        ))
    }

    /// "Free up space" (`Account::pending_free`): after a successful sync,
    /// each file that is the same as online becomes a placeholder. The rule
    /// of each file is saved before its local copy goes. A file that changed
    /// after the comparison stays. A sync with freed files is a resync: bisync
    /// sees them as deleted on both sides, and stops when there are many
    /// (`--max-delete`); the resync right after the sync deletes nothing.
    fn free_up(&mut self, id: &str) {
        let Some(a) = self.settings.account(id).cloned() else {
            return;
        };
        if a.pending_free.is_empty() {
            return;
        }
        if let Some(account) = self.settings.account_mut(id) {
            account.pending_free.clear();
        }
        self.save();
        let file = OnDemand::file(id);
        let failed = |e: &dyn std::fmt::Display| {
            tf(
                "Cannot free up space: {error}",
                &[("error", &e.to_string())],
            )
        };
        let mut state = match OnDemand::load(&file) {
            Ok(state) => state,
            Err(e) => {
                self.error(Some(id), failed(&format!("{e:#}")));
                return;
            }
        };
        let mut candidates = Vec::new();
        let mut kept = 0;
        // The files that could not download again.
        let mut no_download = 0;
        let files: Vec<String> = a
            .pending_free
            .iter()
            .filter(|path| {
                // A top-level path outside the Online only folders counts
                // only as a file in the root: a folder there has its state.
                a.is_online_only(path)
                    || (a.root_on_demand
                        && !path.contains('/')
                        && ondemand::local_kind(&a.local_dir, path) == Local::File)
            })
            .flat_map(|path| ondemand::local_files_under(&a.local_dir, path))
            .filter(|path| !crate::snapshot::is_refused(&a.provider, path))
            .collect();
        for (done, local) in files.iter().enumerate() {
            // The comparison reads each file (a hash), so it can take long.
            self.emit.send(Event::SyncProgress {
                account: id.to_string(),
                text: tnf(
                    files.len(),
                    "Freeing up space: {done} of {n} file",
                    "Freeing up space: {done} of {n} files",
                    &[("done", &crate::i18n::integer(done as u64))],
                ),
                fraction: Some(done as f32 / files.len() as f32),
                current: Vec::new(),
            });
            let Some(stamp) = ondemand::stamp(&a.local_dir, local) else {
                continue;
            };
            // Koofr does not document the types that it refuses, so DriveCraft
            // tests each type. It looks only at the extension.
            let test = a.provider == "koofr" && koofr::file_type(local).is_some();
            let refused = match self.same_online(&a, local, stamp) {
                Ok(true) if test => self.download_refused(&a, local).map(Some),
                Ok(true) => Ok(Some(false)),
                Ok(false) => Ok(None),
                Err(e) => Err(e),
            };
            match refused {
                Ok(Some(true)) => no_download += 1,
                Ok(Some(false)) => candidates.push((local.clone(), stamp)),
                Ok(None) => kept += 1,
                Err(e) => {
                    kept += 1;
                    self.log(
                        Some(id),
                        tf(
                            "\"{file}\" stays on this computer, because DriveCraft cannot compare it with the online file: {error}",
                            &[("file", local), ("error", &format!("{e:#}"))],
                        ),
                    );
                }
            }
        }
        // The rules first: a crash after a delete must not leave a local
        // delete that the next sync copies online.
        for (path, _) in &candidates {
            state.online_files.insert(path.clone());
        }
        if let Err(e) = state.save(&file) {
            self.error(Some(id), failed(&format!("{e:#}")));
            return;
        }
        let mut freed = 0;
        for (path, stamp) in candidates {
            match ondemand::free_file(&a.local_dir, &path, stamp) {
                Ok(true) => freed += 1,
                result => {
                    // The file is still here: its rule goes, so it syncs.
                    if ondemand::stamp(&a.local_dir, &path).is_some() {
                        state.online_files.remove(&path);
                        kept += 1;
                    }
                    if let Err(e) = result {
                        self.error(
                            Some(id),
                            tf(
                                "Cannot free the space of {file}: {error}",
                                &[("file", &path), ("error", &e.to_string())],
                            ),
                        );
                    }
                }
            }
        }
        if let Err(e) = state.save(&file) {
            self.error(Some(id), failed(&format!("{e:#}")));
        }
        if freed > 0 {
            self.log(
                Some(id),
                tn(
                    freed,
                    "The space of {n} file is free. The file is only online now.",
                    "The space of {n} files is free. The files are only online now.",
                ),
            );
        }
        if no_download > 0 {
            self.log(
                Some(id),
                tn(
                    no_download,
                    "{n} file stays on this computer, because Koofr does not let apps download this type of file.",
                    "{n} files stay on this computer, because Koofr does not let apps download these types of files.",
                ),
            );
        }
        if kept > 0 {
            self.log(
                Some(id),
                tn(
                    kept,
                    "{n} file stays on this computer, because it is not the same as the online file.",
                    "{n} files stay on this computer, because they are not the same as the online files.",
                ),
            );
        }
    }

    /// Removes the placeholders of an Online only folder that is now on:
    /// the next sync downloads its files.
    /// True when the remote of `a` has hashes, or when DriveCraft cannot
    /// tell (`operations/fsinfo` fails).
    fn remote_has_hashes(&self, a: &Account) -> bool {
        self.rc
            .call("operations/fsinfo", json!({ "fs": a.remote_fs() }))
            .map_or(true, |v| {
                v["Hashes"].as_array().is_none_or(|h| !h.is_empty())
            })
    }

    /// The name, size, and modification time (RFC 3339) of the file `path`
    /// in `fs`, as rclone sees them.
    fn stat_file(&self, fs: &str, path: &str) -> Option<(String, u64, String)> {
        let v = self
            .rc
            .call(
                "operations/stat",
                json!({ "fs": fs, "remote": path, "opt": { "filesOnly": true } }),
            )
            .ok()?;
        let item = &v["item"];
        Some((
            item["Path"].as_str()?.to_string(),
            item["Size"].as_u64()?,
            item["ModTime"].as_str()?.to_string(),
        ))
    }

    /// The lines of the bisync file lists (path1, path2) for a placeholder
    /// that just downloaded, on a remote without hashes. Without them, bisync
    /// finds the file new on both sides, and without a common hash it
    /// downloads the file again to compare it ("check --download").
    ///
    /// The lines show the two files as they are at the end of the download,
    /// so a later change on either side differs from them and syncs. None
    /// (bisync then compares the file as before) when: the remote has hashes,
    /// the online file changed during the download, the
    /// sizes differ, the name has two Unicode forms (a name in the lists that
    /// does not match the name on the disk would count as a delete), or
    /// `listing_line` does not accept the name.
    fn listing_lines(&self, a: &Account, d: &Download) -> Option<(String, String)> {
        let before = d.before.as_ref()?;
        if nfc(&d.path) != settings::nfd(&d.path) || self.remote_has_hashes(a) {
            return None;
        }
        let online = self.stat_file(&a.remote_fs(), &d.path)?;
        let local = self.stat_file(&a.local_dir.to_string_lossy(), &d.path)?;
        if (online.1, &online.2) != (before.0, &before.1) || local.1 != online.1 {
            return None;
        }
        let line = |(name, size, time): (String, u64, String)| {
            crate::listings::listing_line(size, time.parse().ok()?, &name)
        };
        Some((line(local)?, line(online)?))
    }

    /// Adds the lines of `listing_lines` to the file lists of bisync, just
    /// before a normal sync, when no bisync runs. An error skips them:
    /// bisync then compares the files as before. A line on one side only
    /// makes bisync copy the file again; it never deletes.
    fn add_downloads_to_listings(&mut self, a: &Account, lines: &[(String, String)]) {
        let dir = Settings::bisync_dir();
        let session = session_name(&a.local_dir, &a.remote_fs());
        if self.locked(a) {
            return;
        }
        let file = |side: &str| dir.join(format!("{session}.{side}.lst"));
        let (lines1, lines2): (Vec<String>, Vec<String>) = lines.iter().cloned().unzip();
        let result = crate::listings::add_lines(&file("path2"), &lines2)
            .and_then(|_| crate::listings::add_lines(&file("path1"), &lines1));
        if let Err(e) = result {
            eprintln!("DriveCraft: cannot add downloaded files to the bisync lists: {e}");
        }
    }

    /// Removes the placeholders of the files in the root of an account, and
    /// their state: the files in the root sync again, and the next sync
    /// downloads them. Only placeholders that DriveCraft knows go.
    fn remove_root_placeholders(&mut self, id: &str) {
        let Some(a) = self.settings.account(id).cloned() else {
            return;
        };
        let file = OnDemand::file(id);
        let result = OnDemand::load(&file).and_then(|mut state| {
            let root_files: Vec<String> = state
                .online_files
                .iter()
                .filter(|p| !p.contains('/'))
                .cloned()
                .collect();
            for path in &root_files {
                // The next sync needs `online_files` (`keep_undecided`).
                state.ids.remove(path);
            }
            state.save(&file)?;
            for path in &root_files {
                ondemand::remove_placeholder(&a.local_dir, path)?;
            }
            Ok(())
        });
        if let Err(e) = result {
            self.error(
                Some(id),
                tf(
                    "Cannot remove the placeholders of {folder}: {error}",
                    &[("folder", "/"), ("error", &format!("{e:#}"))],
                ),
            );
        }
    }

    fn remove_placeholders(&mut self, id: &str, folder: &str) {
        let Some(a) = self.settings.account(id).cloned() else {
            return;
        };
        let file = OnDemand::file(id);
        let result = OnDemand::load(&file).and_then(|mut state| {
            let online_files = state.online_files.clone();
            state.forget(folder);
            // The next sync handles its missing files (`keep_undecided`), and
            // then this state goes (`OnDemand::keep_roots`).
            state.online_files = online_files;
            state.open_folders.insert(folder.to_string());
            state.save(&file)?;
            ondemand::remove_placeholders_under(&a.local_dir, folder)?;
            Ok(())
        });
        if let Err(e) = result {
            self.error(
                Some(id),
                tf(
                    "Cannot remove the placeholders of {folder}: {error}",
                    &[("folder", folder), ("error", &format!("{e:#}"))],
                ),
            );
        }
    }

    // ----- sync -----

    fn mark_due(&mut self, id: &str) {
        if let Some(r) = self.runtimes.get_mut(id) {
            r.last_sync = None;
        }
    }

    fn tick(&mut self) {
        self.check_rclone();
        self.check_update();
        if !self.downloads.is_empty() {
            self.poll_downloads();
        }
        if self.sync.is_some() {
            self.poll_job();
            return;
        }
        if self.restart_rclone {
            self.restart_rclone();
            return;
        }
        if self.last_folder_check.elapsed() >= Duration::from_secs(5) {
            self.check_all_local_folders();
        }
        // An account that signs out syncs first, before the others.
        if let Some(id) = self.removing.clone() {
            // start_sync does nothing for these, so do not wait for ever.
            if self
                .settings
                .account(&id)
                .is_none_or(|a| a.awaiting_selection || a.needs_sign_in)
            {
                self.removing = None;
            } else if self.signs_in_again(&id) || self.waits_for_download(&id) {
                return; // It waits for the end of the sign-in or download.
            } else {
                self.start_sync(&id);
                return;
            }
        }
        let interval = Duration::from_secs(self.settings.sync_interval_minutes.max(1) * 60);
        let due = next_due(&self.settings.accounts, &self.runtimes, interval, |id| {
            self.signs_in_again(id) || self.waits_for_download(id)
        });
        if let Some(id) = due.map(|a| a.id.clone()) {
            self.start_sync(&id);
        }
    }

    /// True while the account signs in again. Its remote can change then, so
    /// no sync starts.
    fn signs_in_again(&self, id: &str) -> bool {
        self.signing_in
            .as_ref()
            .is_some_and(|r| r.again && r.id == id)
    }

    /// True when the next sync of the account needs a new rclone. rclone keeps
    /// the file tree of MEGA in memory, and gets the later changes as messages.
    /// With more than one client they came up to a few seconds late (measured
    /// with a real account), and a sync that uploads in that time overwrites a
    /// newer file online. A new rclone reads the tree again; `fscache/clear`
    /// does not clear it. For a large account that is much data, so only a sync
    /// with local changes does it. An edit during the last sync is one too, so
    /// this compares with the lists of bisync, not with `last_files`.
    fn needs_new_rclone(&self, id: &str) -> bool {
        let Some(a) = self.settings.account(id).filter(|a| keeps_tree(a)) else {
            return false;
        };
        let [mut listed, _] = last_files_known(a);
        let changed = take_files(a).files.iter().any(|(path, version)| {
            let (size, secs, nanos) = *version;
            let now = jiff::Timestamp::new(secs, nanos as i32);
            match (listed.remove(&nfc(path)), now) {
                (Some(last), Ok(now)) => reconcile::changed_here((size, now), last),
                _ => true,
            }
        });
        changed || listed.keys().any(|path| a.is_synced_path(path))
    }

    /// After an edit, rclone uploads the new version to MEGA and deletes the
    /// old one. When MEGA refuses that delete, rclone does not see it (go-mega
    /// issue #67). Then two files have one name, and the next sync can replace
    /// the edit with the old one. `rclone dedupe` keeps only the newest one.
    /// This can go when the bundled rclone has a repair (AGENTS.md: MEGA is frozen).
    fn delete_old_versions(&self, a: &Account, edited: &[String]) -> Result<()> {
        if edited.is_empty() || !keeps_tree(a) {
            return Ok(());
        }
        let rules = edited.iter().flat_map(|p| ondemand::file_rules(p));
        let list = Settings::data_dir().join(format!("edited-{}.txt", a.id));
        fs::write(&list, rules.collect::<Vec<_>>().join("\n"))?;
        let done = rclone_command(&self.binary)
            .args(["dedupe", "newest"])
            .arg(a.remote_fs())
            .arg("--include-from")
            .arg(&list)
            .arg("--config")
            .arg(Settings::rclone_config_file())
            .args(["--contimeout", "10s", "--timeout", "60s"])
            .stdin(Stdio::null())
            .output();
        let _ = fs::remove_file(list);
        let done = done?;
        if !done.status.success() {
            let error = String::from_utf8_lossy(&done.stderr);
            bail!(error.lines().last().unwrap_or("rclone dedupe").to_string());
        }
        Ok(())
    }

    /// True while a download runs that a new rclone for this account would
    /// stop.
    fn waits_for_download(&self, id: &str) -> bool {
        !self.downloads.is_empty() && self.settings.account(id).is_some_and(keeps_tree)
    }

    fn start_sync(&mut self, id: &str) {
        if self.sync.is_some() {
            return; // The running sync sees the new settings when it ends.
        }
        let Some(a) = self.settings.account(id) else {
            return;
        };
        if a.awaiting_selection {
            return; // The first sync waits for `Command::ConfirmSelection`.
        }
        if a.needs_sign_in || self.signs_in_again(id) || self.waits_for_download(id) {
            return; // It waits for `Command::SignInAgain`, or for an end.
        }
        if self.needs_new_rclone(id) && !self.new_rclone() {
            return;
        }
        if let Err(e) = self.check_connection(id) {
            if let Some(r) = self.runtimes.get_mut(id) {
                r.requested = false;
                r.last_sync = Some(Instant::now());
            }
            let message = tf(
                "The sync stopped: {reason}",
                &[("reason", &format!("{e:#}"))],
            );
            self.finish(id, false, message);
            return;
        }
        let Some(a) = self.settings.account(id) else {
            return;
        };
        // A folder without local files needs no sync before the switch-off,
        // when that sync is a resync: a resync uploads no deletes, so the
        // change loses nothing. That sync can fail at the folder itself, and
        // the change never applied (issue #26).
        let resync_due = a.needs_resync
            || crate::listings::aborted(
                &Settings::bisync_dir(),
                &session_name(&a.local_dir, &a.remote_fs()),
            );
        // A bisync lock means that a job can still run (for example after
        // a failed `job/status`): the switch-off waits for the normal path.
        let session = session_name(&a.local_dir, &a.remote_fs());
        let locked = crate::listings::locked(&Settings::bisync_dir(), &session)
            || self.runtimes.get(id).is_some_and(|r| r.job_lost);
        let empty = a.unpins_to_drop(&home(), &self.settings.other_account_dirs(id));
        if resync_due && !locked && !empty.is_empty() {
            self.drop_unpins(id, &empty);
        }
        let Some(a) = self.settings.account(id) else {
            return;
        };
        // Before a switch change, sync once with the old selection, so that no
        // local change is lost. Without a previous sync (needs_resync) this is
        // only needed when a folder gets removed from this computer.
        // "Free up space" also waits for a sync before: it uploads the local
        // changes, so that the files are the same as online.
        let free = !a.pending_free.is_empty();
        let phase = if (a.has_pending() || free) && (!a.needs_resync || !a.pending_unpin.is_empty())
        {
            Phase::Pre
        } else {
            if a.has_pending() {
                self.apply_pending(id);
            }
            if free {
                self.free_up(id);
            }
            Phase::Main {
                resync: self.settings.account(id).is_some_and(|a| a.needs_resync),
            }
        };
        self.sync = Some(RunningSync::new(id));
        if let Some(r) = self.runtimes.get_mut(id) {
            r.requested = false;
        }
        if let Err(e) = self.start_bisync(phase) {
            self.sync = None;
            if let Some(r) = self.runtimes.get_mut(id) {
                r.last_sync = Some(Instant::now());
            }
            self.finish(id, false, format!("{e:#}"));
        }
    }

    fn start_bisync(&mut self, phase: Phase) -> Result<()> {
        let id = self
            .sync
            .as_ref()
            .with_context(|| t("no sync runs"))?
            .account
            .clone();
        let a = self
            .settings
            .account(&id)
            .cloned()
            .with_context(|| t("the account does not exist any more"))?;
        let resync = match phase {
            Phase::Pre => a.needs_resync,
            Phase::Main { resync } => resync,
        };
        check_local_dir(
            &a.local_dir,
            &home(),
            &self.settings.other_account_dirs(&id),
        )?;
        let ondemand = !a.ondemand_roots().is_empty();
        let last = if ondemand {
            self.files_of_last_sync(&a)
        } else {
            HashSet::new()
        };
        if ondemand && let Some(folder) = link_in_ondemand(&a, &last) {
            // A resync writes through the link, and bisync deletes the files
            // behind it online.
            bail!(tf(
                "{folder} is a link. DriveCraft does not sync this account until a real \
                 folder is there again.",
                &[("folder", &a.local_dir.join(folder).display().to_string())]
            ));
        }
        // Another folder at the same path (a disk that is not mounted) counts
        // as missing too.
        let new_folder = !a.local_dir.is_dir()
            || (ondemand
                && OnDemand::load(&OnDemand::file(&id))
                    .is_ok_and(|state| state.is_other_folder(&a.local_dir, &last)));
        if new_folder {
            // After a previous sync, a missing folder was moved, renamed, or
            // deleted. A new empty folder would make bisync delete all files
            // online. A resync never deletes, so it can create the folder.
            if !resync {
                bail!(tf(
                    "The folder {folder} is missing. If you moved or renamed it, select it \
                     again in the settings of this account. DriveCraft does not sync it until then.",
                    &[("folder", &a.local_dir.display().to_string())]
                ));
            }
            fs::create_dir_all(&a.local_dir).with_context(|| {
                tf(
                    "cannot create {folder}",
                    &[("folder", &a.local_dir.display().to_string())],
                )
            })?;
        }
        let rules = a.filter_rules(self.settings.download_blocked_files);
        let filters = Settings::filters_file(&id);
        let (dir, session) = (
            Settings::bisync_dir(),
            session_name(&a.local_dir, &a.remote_fs()),
        );
        let locked = self.locked(&a);
        if !locked {
            restore_replaced(&a)?;
            crate::listings::restore(&dir, &session)?;
            // Again after an error (`correct_lists`). Without a list, there
            // is nothing to correct.
            if crate::listings::exist(&dir, &session) {
                self.correct_times(&id)?;
            } else if let Some(r) = self.runtimes.get_mut(&id) {
                r.list_times.clear();
            }
            self.keep_undecided(&a)?;
            let files = crate::handover::Files {
                dir: &dir,
                session: &session,
                filters: &filters,
            };
            crate::handover::prepare(&files, &rules, |p| self.has_line(&a, p), Vec::new())?;
        }
        self.deleted_to_trash(&id);
        let resync = resync || !(locked || crate::listings::exist(&dir, &session));
        // A bisync that stopped with a critical error (for example a revoked
        // key) put its file lists aside. Without them, bisync only says
        // "must run --resync", also after a restart of DriveCraft.
        let resync = if !resync
            && crate::listings::aborted(
                &Settings::bisync_dir(),
                &session_name(&a.local_dir, &a.remote_fs()),
            ) {
            self.log(
                Some(&id),
                t(
                    "DriveCraft compares all files again (full resync), because the earlier \
                   sync stopped before its end.",
                )
                .into(),
            );
            true
        } else {
            resync
        };
        // Lists without files have no history, so no delete is lost. bisync
        // refuses them, so this sync must be a resync: for example, all
        // folders are off, and the root has no files.
        let no_history = || crate::listings::empty(&dir, &session);
        // Again after `remove_from_listings`: the last line can go there.
        let resync = resync || no_history();
        let downloaded = self
            .runtimes
            .get_mut(&id)
            .map(|r| std::mem::take(&mut r.downloaded))
            .unwrap_or_default();
        if !downloaded.is_empty() {
            self.add_downloads_to_listings(&a, &downloaded);
        }
        let a = if locked {
            a
        } else {
            self.find_same_names(&a)?;
            self.settings.account(&id).cloned().unwrap_or(a)
        };
        if !locked && !resync {
            self.name_new_folders(&a)?;
        }
        // The placeholders change before the sync, and their rules go in
        // `_filter`: bisync does not compare them with the last resync.
        let ondemand_rules = self.refresh_placeholders(&a, &last, resync, new_folder)?;
        let a = self.settings.account(&id).cloned().unwrap_or(a);
        if !locked {
            // The files that are only online now: they are no deletes.
            let state = OnDemand::load(&OnDemand::file(&id))?;
            remove_from_listings(&a, state.online_files.iter().chain(&a.pending_changes))?;
        }
        let resync = resync || no_history();
        let mut files_before = take_files(&a);
        if !self.sync.as_ref().is_some_and(|s| s.checked || s.forced) {
            self.ask_first(&a, &files_before, resync)?;
            if let Some(sync) = self.sync.as_mut() {
                sync.checked = true;
            }
        }
        // The files that bisync sees: no version of the other ones changes.
        let no_download: HashSet<String> = a.no_download.iter().map(|p| nfc(p)).collect();
        let mut synced = files_before.clone();
        synced.files.retain(|p, _| {
            let key = nfc(p);
            self.has_line(&a, &key)
                && !no_download.contains(&key)
                && !a.pending_changes.contains(&key)
        });
        let (mut conflicts, mut online) = if resync && !new_folder {
            let done = self.sync.as_ref().map(|s| s.uploaded.clone());
            let done = done.unwrap_or_default();
            let upload = self
                .upload_before_resync(&a, &synced, &done)
                .inspect_err(|_| {
                    // rclone can have started the job anyway.
                    if let Some(r) = self.runtimes.get_mut(&id) {
                        r.job_lost = true;
                    }
                })?;
            if let Some((job, paths)) = upload {
                // `poll_job` starts the resync after it.
                if let Some(sync) = self.sync.as_mut() {
                    sync.job = job;
                    sync.phase = phase;
                    sync.uploading = true;
                    sync.uploaded.extend(paths);
                }
                return Ok(());
            }
            if abilities(&a).computer_wins {
                let [mut last, _] = last_files_known(&a);
                last.extend(done);
                if let Some(sync) = self.sync.as_mut() {
                    sync.resync_from = last;
                }
            }
            self.lost_in_resync(&a, &synced)?
        } else {
            Default::default()
        };
        self.letter_case_conflicts(&a, &synced, &mut conflicts, &mut online)?;
        if !conflicts.is_empty() {
            self.give_conflict_names(&a, &conflicts, &online)?;
            files_before = take_files(&a);
        }
        let no_download = self.plan_no_download(&a, resync, &ondemand_rules)?;
        // Without the files that Koofr refuses, the lists can be empty. Bisync
        // refuses empty lists at each sync, but not in a resync. The lists have
        // no history, so the resync loses no delete.
        let resync = resync
            || (a.provider == "koofr"
                && crate::listings::empty(
                    &Settings::bisync_dir(),
                    &session_name(&a.local_dir, &a.remote_fs()),
                ));
        let mut params = json!({
            "path1": a.local_dir,
            "path2": a.remote_fs(),
            "filtersFile": filters,
            // Without it, bisync uses the default cache folder of rclone,
            // also with `--cache-dir` on rcd (tested with v1.76.0).
            "workdir": Settings::bisync_dir(),
            "resync": resync,
            "_async": true,
            // bisync renews its lock file every minute while it runs. After
            // an interruption (a crash, a quit during a sync), the lock is
            // expired after 2 minutes, and `recover` continues from the last
            // good file lists, without a resync.
            "maxLock": "2m",
            "recover": true,
            // bisync stops when most files changed. With only a few files, this
            // is normal: then DriveCraft tries again (`may_force`).
            "force": self.sync.as_ref().is_some_and(|s| s.forced),
            // With the folders in the lists, a side without files is not
            // empty. bisync stops for ever at an empty side.
            "createEmptySrcDirs": true,
            // The local files that bisync deletes or replaces go there first
            // (`replaced_to_trash`).
            "backupDir1": replaced_dir(&a.id),
            // A new letter case (`a.txt` to `A.txt`): without it, bisync stops
            // with "path1 and path2 are out of sync" when the disk or the
            // provider does not see the letter case (tested with v1.76.0).
            "_config": { "FixCase": true },
        });
        // Without modification times on the provider, bisync cannot find the
        // newer version: this computer is the master (`computer_wins`).
        let computer_wins =
            crate::providers::provider(&a.provider).is_some_and(|p| p.computer_wins);
        if resync {
            // Without a mode, a resync prefers path1: an old local copy
            // overwrites a newer file online. Keep the newer version.
            params["resyncMode"] = json!(if computer_wins { "path1" } else { "newer" });
        } else {
            // A file that changed on both sides: the newer version keeps the
            // name, the other one becomes "name.conflict1.ext" on both
            // sides. Nothing is lost, and the copy keeps its extension.
            // Without times, both versions get a conflict name.
            params["conflictResolve"] = json!(if computer_wins { "none" } else { "newer" });
            params["conflictLoser"] = json!("num");
            params["_config"]["SuffixKeepExtension"] = json!(true);
            params["conflictSuffix"] = json!(free_conflict_suffix(
                &ondemand_rules,
                &files_before,
                &online
            ));
        }
        if computer_wins && !resync {
            // This provider has no times and no hashes, so rclone skips a
            // changed file that keeps its size. Another resync has no list of
            // the changed files: it would upload all files again.
            params["_config"]["IgnoreTimes"] = json!(true);
        }
        let mut exclude = no_download;
        exclude.extend(ondemand_rules);
        if !exclude.is_empty() {
            // Through the rc API, these rules come before the rules of the
            // filter file (tested with v1.76.0), so `+ /folder/**` does not
            // include the files that are only online.
            params["_filter"] = json!({ "ExcludeRule": exclude });
        }
        if a.provider == "sftp" && self.on_storage_box(&a.id) {
            // A Storage Box accepts 10 connections. rclone opens one for each
            // checker and each transfer (8 + 4). Hetzner advises fewer.
            params["_config"]["Checkers"] = json!(4);
        }
        if let Some(sync) = self.sync.as_mut() {
            let [last, _] = last_files_known(&a);
            sync.edited = edited(&synced, &last);
        }
        // Without a job ID, rclone can have started the job anyway (for
        // example, the answer did not arrive): the same as a lost job.
        let job = match self.rc.call("sync/bisync", params) {
            Ok(v) => v["jobid"]
                .as_i64()
                .with_context(|| t("rclone did not return a job id")),
            Err(e) => Err(e),
        };
        let job = match job {
            Ok(job) => job,
            Err(e) => {
                if let Some(r) = self.runtimes.get_mut(&id) {
                    r.job_lost = true;
                }
                return Err(e);
            }
        };
        if let Some(sync) = self.sync.as_mut() {
            sync.job = job;
            sync.phase = phase;
            sync.files_before = Some(files_before);
            sync.account_before = Some(a);
        }
        let text = if resync {
            t("Preparing a full sync…")
        } else {
            t("Checking for changes…")
        };
        self.emit.send(Event::SyncProgress {
            account: id,
            text: text.into(),
            fraction: None,
            current: Vec::new(),
        });
        Ok(())
    }

    /// Finds the files that Koofr does not let apps download, and that this
    /// sync would download (`koofr::needs_download`). Such a download stops
    /// the bisync before it sends the local deletes, and the resync after it
    /// brings the deleted files back. So the files stay out of this sync:
    /// returns their exclude rules for `_filter`, and records them in
    /// `Account::no_download`. All other files of these types sync.
    /// `resync` is true when this sync is a resync, and `ondemand_rules` are
    /// the rules of the placeholders. Does nothing for other providers.
    fn plan_no_download(
        &mut self,
        a: &Account,
        resync: bool,
        ondemand_rules: &[String],
    ) -> Result<Vec<String>> {
        if a.provider != "koofr" {
            return Ok(Vec::new());
        }
        let v = self.rc.call(
            "operations/list",
            json!({
                "fs": a.remote_fs(),
                "remote": "",
                "opt": { "recurse": true, "filesOnly": true, "showHash": true },
                "_filter": {
                    "IgnoreCase": true,
                    "FilterRule": no_download_list_rules(
                        a,
                        &learned_types(&self.refused_types, &a.id),
                        ondemand_rules,
                    ),
                },
            }),
        )?;
        let dir = Settings::bisync_dir();
        let session = session_name(&a.local_dir, &a.remote_fs());
        let [listed_here, listed_online] = listed_files(a);
        let known: HashSet<String> = a.no_download.iter().map(|p| fold(p)).collect();
        // Koofr does not see the letter case of a name, but bisync does.
        let mut names_here: HashMap<String, Vec<String>> = HashMap::new();
        for path in take_files(a).files.into_keys() {
            names_here.entry(fold(&path)).or_default().push(path);
        }
        let last_here: HashSet<String> = self
            .runtimes
            .get(&a.id)
            .and_then(|r| r.last_files.as_ref())
            .map(|s| s.files.keys().map(|p| fold(p)).collect())
            .unwrap_or_default();
        let time = |t: Option<std::time::SystemTime>| {
            t.and_then(|t| jiff::Timestamp::try_from(t).ok())
                .map(jiff::Timestamp::as_nanosecond)
        };
        // The precision of Koofr is 1 millisecond.
        const PRECISION_NS: i128 = 1_000_000;
        let unchanged = |listed: Option<&(u64, jiff::Timestamp)>, size, time: Option<i128>| {
            listed.map(|(listed_size, listed_time)| {
                *listed_size == size
                    && time.is_some_and(|t| (t - listed_time.as_nanosecond()).abs() <= PRECISION_NS)
            })
        };
        let mut found = std::collections::BTreeSet::new();
        for item in v["list"].as_array().into_iter().flatten() {
            let (Some(path), Some(size)) = (item["Path"].as_str(), item["Size"].as_u64()) else {
                continue;
            };
            if !is_safe_relative(path) || !a.is_synced_path(path) {
                continue;
            }
            let key = nfc(path);
            let online_time = item["ModTime"]
                .as_str()
                .and_then(|t| t.parse::<jiff::Timestamp>().ok())
                .map(jiff::Timestamp::as_nanosecond);
            let online_unchanged = unchanged(listed_online.get(&key), size, online_time);
            let here = match ondemand::stamp(&a.local_dir, path) {
                None => koofr::Here::Missing,
                Some(stamp) => {
                    let here_time = time(stamp.modified);
                    let synced = online_unchanged == Some(true)
                        && unchanged(listed_here.get(&key), stamp.len, here_time) == Some(true);
                    if synced || (stamp.len == size && self.same_md5(a, path, item)) {
                        koofr::Here::Same
                    } else {
                        koofr::Here::Different {
                            newer: here_time
                                .zip(online_time)
                                .is_some_and(|(here, online)| here > online + PRECISION_NS),
                        }
                    }
                }
            };
            // The names on this computer with a different letter case. Bisync
            // takes them as other files, and an upload would overwrite the
            // online file. They stay out until the names are the same.
            let folded = fold(path);
            let other_case: Vec<&String> = names_here
                .get(&folded)
                .into_iter()
                .flatten()
                .filter(|p| nfc(p) != key)
                .collect();
            let is_known = known.contains(&folded);
            if other_case.is_empty()
                && !koofr::needs_download(here, is_known, resync, online_unchanged)
            {
                continue;
            }
            // After another error, this sync stops: without the file, bisync
            // loses its history, and the next sync makes a conflict copy.
            let refused = self.download_refused(a, path).map_err(|e| {
                anyhow::anyhow!(tf(
                    "Cannot sync \"{file}\": {error}",
                    &[("file", path), ("error", &format!("{e:#}"))],
                ))
            })?;
            if !refused {
                continue;
            }
            // One message for each file, and one more when a local version
            // comes later: it does not upload.
            let on_disk = here != koofr::Here::Missing || !other_case.is_empty();
            if !is_known || (on_disk && !last_here.contains(&folded)) {
                self.log(Some(&a.id), no_download_message(path, on_disk));
            }
            found.insert(path.to_string());
            found.extend(other_case.into_iter().cloned());
        }
        // The files leave the lists of bisync too: else they count as deletes.
        if !resync && !found.is_empty() && !crate::listings::locked(&dir, &session) {
            // An error stops this sync (`remove_lines`).
            remove_from_listings(a, &found)?;
        }
        let rules = found
            .iter()
            .flat_map(|p| ondemand::file_rules(p))
            .collect::<Vec<String>>();
        if found != a.no_download
            && let Some(account) = self.settings.account_mut(&a.id)
        {
            account.no_download = found;
            self.save();
        }
        Ok(rules)
    }

    /// True when the local file `path` has the MD5 of `item`, an entry of
    /// `operations/list` with hashes.
    fn same_md5(&self, a: &Account, path: &str, item: &Value) -> bool {
        let Some(online) = item["Hashes"]["md5"].as_str().filter(|h| !h.is_empty()) else {
            return false;
        };
        self.rc
            .call(
                "operations/hashsumfile",
                json!({ "fs": a.local_dir, "remote": path, "hashType": "md5" }),
            )
            .is_ok_and(|v| {
                v["hash"]
                    .as_str()
                    .is_some_and(|h| h.eq_ignore_ascii_case(online))
            })
    }

    /// True when Koofr does not let DriveCraft download files of the type of
    /// `path`, an online file. It reads the first byte of the file, once for
    /// each type after each start: the types are not documented, and another
    /// plan can have other rules. Any other error tells nothing about the
    /// type: the caller must not download, exclude, or free the file.
    fn download_refused(&mut self, a: &Account, path: &str) -> Result<bool> {
        let kind = koofr::type_key(path);
        let key = (a.id.clone(), kind);
        if let Some(refused) = self.refused_types.get(&key) {
            return Ok(*refused);
        }
        let read = rclone_command(&self.binary)
            .arg("cat")
            .arg(Self::remote_path(a, path))
            .arg("--config")
            .arg(Settings::rclone_config_file())
            .arg("--cache-dir")
            .arg(Settings::rclone_cache_dir())
            .args(["--count", "1", "--retries", "1", "--low-level-retries", "1"])
            .args(["--contimeout", "10s", "--timeout", "20s"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()?;
        let error = String::from_utf8_lossy(&read.stderr);
        let Some(refused) = koofr::refusal(read.status.success(), &error) else {
            let last = error.lines().rev().find(|l| !l.trim().is_empty());
            bail!(last.unwrap_or("rclone cat").trim().to_string());
        };
        self.refused_types.insert(key, refused);
        Ok(refused)
    }

    fn poll_job(&mut self) {
        let Some(sync) = &self.sync else { return };
        let (id, job, phase) = (sync.account.clone(), sync.job, sync.phase);
        let status = match self.rc.call("job/status", json!({ "jobid": job })) {
            Ok(v) => v,
            Err(e) => {
                if let Some(r) = self.runtimes.get_mut(&id) {
                    r.job_lost = true;
                }
                self.sync = None;
                self.finish(&id, false, format!("{e:#}"));
                return;
            }
        };
        let finished = status["finished"].as_bool().unwrap_or(false);
        self.report_transfers();
        let remote = self
            .settings
            .account(&id)
            .map(Account::remote_fs)
            .unwrap_or_default();
        if !finished {
            if let Ok(st) = self
                .rc
                .call("core/stats", json!({ "group": format!("job/{job}") }))
            {
                let (text, fraction, current) = progress(&st, &remote);
                self.emit.send(Event::SyncProgress {
                    account: id,
                    text,
                    fraction,
                    current,
                });
            }
            return;
        }
        if let Some(r) = self.runtimes.get_mut(&id) {
            r.last_sync = Some(Instant::now());
        }
        if !status["success"].as_bool().unwrap_or(false) {
            let error = status["error"].as_str().unwrap_or_default();
            let many =
                error.contains("too many deletes") || error.contains("all files were changed");
            if many && self.sync.as_ref().is_some_and(|s| !s.forced) && self.may_force(&id) {
                if let Some(sync) = self.sync.as_mut() {
                    sync.forced = true;
                }
                if let Err(e) = self.start_bisync(phase) {
                    self.sync = None;
                    self.finish(&id, false, format!("{e:#}"));
                }
                return;
            }
            let asks = |a: &Account| !a.stopped_changes.is_empty();
            if many && self.settings.account(&id).is_some_and(asks) {
                self.sync = None;
                self.finish(&id, false, t(MANY_CHANGES).into());
                return;
            }
            let transfer_limit = self.sync.as_ref().is_some_and(|s| s.transfer_limit);
            let newly_blocked = self.sync.take().map_or(0, |s| s.newly_blocked);
            if newly_blocked > 0 {
                // The filter rules exclude the new blocked files now. Their
                // number is finite, so this cannot repeat for ever.
                self.log(
                    Some(&id),
                    t(
                        "The sync stopped at files that DriveCraft cannot sync. DriveCraft \
                       starts it again and skips these files.",
                    )
                    .into(),
                );
                self.start_sync(&id);
                return;
            }
            // A folder that the provider does not let rclone read stops each
            // sync, for example the Personal Vault of OneDrive (issue #26).
            // DriveCraft switches it off, and the sync starts again. It does
            // not start again for a folder that is known already
            // (`mark_unreadable` gives false), so this cannot repeat for ever.
            // The user can switch the folder on to try once more.
            // A folder with files on this computer stays: the error can come
            // from a folder that synced before, and its local changes must
            // not stop syncing without a word. The user moves the files.
            if let Some(folder) = unreadable_folder(&status)
                && let Some(a) = self.settings.account(&id)
                && a.provider == "onedrive"
                && !a.unreadable.contains(&nfc(&folder))
                && a.has_local_files(&folder)
            {
                let provider = provider_label(&a.provider).to_string();
                // The account page shows the message of `finish`.
                let message = tf(
                    "{provider} does not let DriveCraft read \"{folder}\", so the sync stops. \
                       The folder on this computer has files. To stop the sync of this folder, \
                       move the files to a different folder.",
                    &[("provider", &provider), ("folder", &folder)],
                );
                self.finish(&id, false, message);
                return;
            } else if let Some(folder) = unreadable_folder(&status)
                && let Some(a) = self.settings.account_mut(&id)
                && a.provider == "onedrive"
                && a.mark_unreadable(&folder)
            {
                let provider = provider_label(&a.provider).to_string();
                self.save();
                self.log(
                    Some(&id),
                    tf(
                        "{provider} does not let DriveCraft read \"{folder}\" (for example, \
                       the Personal Vault). DriveCraft does not sync this folder.",
                        &[("provider", &provider), ("folder", &folder)],
                    ),
                );
                self.start_sync(&id);
                return;
            }
            let err = status["error"].as_str().unwrap_or("unknown error");
            if self.release_stale_lock(&id, err) {
                self.start_sync(&id);
                return;
            }
            // After a released lock, bisync recovers from its backup lists.
            // Without them (an account that synced only once), it asks for
            // a resync.
            let released = self.runtimes.get(&id).is_some_and(|r| r.lock_released);
            if released
                && err.to_lowercase().contains("must run --resync")
                && let Some(a) = self.settings.account_mut(&id)
                && !a.needs_resync
            {
                a.needs_resync = true;
                self.save();
                self.log(
                    Some(&id),
                    t(
                        "DriveCraft compares all files again (full resync), because the earlier \
                       sync stopped before its end.",
                    )
                    .into(),
                );
                self.start_sync(&id);
                return;
            }
            // The job error is only "bisync aborted". The cause is in the
            // output of bisync, for example a revoked S3 key.
            if let Some(cause) = critical_error(&status) {
                self.check_sign_in(&id, cause);
            }
            let hint =
                (transfer_limit || transfer_limit_hint(err).is_some()).then_some(TRANSFER_LIMIT);
            let message = match hint {
                Some(hint) => tf("The sync stopped: {reason}", &[("reason", t(hint))]),
                None => tf("The sync failed: {error}", &[("error", err)]),
            };
            self.finish(&id, false, message);
            return;
        }
        if let Some(sync) = self.sync.as_mut()
            && sync.uploading
        {
            sync.uploading = false;
            if let Err(e) = self.start_bisync(phase) {
                self.sync = None;
                self.finish(&id, false, format!("{e:#}"));
            }
            return;
        }
        if let Some(r) = self.runtimes.get_mut(&id) {
            r.lock_released = false;
        }
        self.report_changes();
        self.forget_stop(&id);
        let corrected = self.correct_lists(&id);
        if let Some(a) = self.settings.account(&id).cloned() {
            // The user can change the folders during the sync.
            let before = self.sync.as_mut().and_then(|s| s.account_before.take());
            self.replaced_to_trash(&before.unwrap_or(a));
        }
        // Nothing may remove a local copy now, and a resync runs again.
        if let Err(e) = corrected {
            self.sync = None;
            let error = format!("{e:#}");
            self.finish(
                &id,
                false,
                tf("The sync failed: {error}", &[("error", &error)]),
            );
            return;
        }
        let edited = self.sync.as_mut().map(|s| std::mem::take(&mut s.edited));
        if let Some(a) = self.settings.account(&id).cloned()
            && let Err(e) = self.delete_old_versions(&a, &edited.unwrap_or_default())
        {
            // In a resync, this computer has priority: the edit stays.
            if let Some(a) = self.settings.account_mut(&id) {
                a.needs_resync = true;
            }
            self.save();
            self.sync = None;
            self.finish(&id, false, format!("{e:#}"));
            return;
        }
        match phase {
            Phase::Pre => {
                if let Some(a) = self.settings.account_mut(&id) {
                    a.needs_resync = false;
                }
                if self.settings.account(&id).is_some_and(Account::has_pending) {
                    self.apply_pending(&id);
                }
                self.free_up(&id);
                self.check_local_folders(&id);
                let resync = self.settings.account(&id).is_some_and(|a| a.needs_resync);
                if let Some(sync) = self.sync.as_mut() {
                    // The files can be different now: `may_force` looks again.
                    sync.forced = false;
                    sync.uploading = false;
                    sync.uploaded.clear();
                }
                if let Err(e) = self.start_bisync(Phase::Main { resync }) {
                    self.sync = None;
                    self.finish(&id, false, format!("{e:#}"));
                }
            }
            Phase::Main { resync } => {
                if resync {
                    if let Some(a) = self.settings.account_mut(&id) {
                        a.needs_resync = false;
                    }
                    self.save();
                }
                let changed = self.sync.take().map_or(0, |s| s.changed_count);
                let message = match changed {
                    0 => t("The sync is complete. Nothing changed.").to_string(),
                    n => tn(
                        n,
                        "The sync is complete. {n} file changed.",
                        "The sync is complete. {n} files changed.",
                    ),
                };
                self.finish(&id, true, message);
                // This sync downloaded two online files to one file here
                // (`find_same_names`): the next one corrects it at once. Then
                // the lists have only one of them, so this cannot repeat.
                let one_file = self.settings.account(&id).is_some_and(|a| {
                    let listed = &listed_files(a)[1];
                    let on = listed.keys().filter(|p| !a.is_on_demand_file(p));
                    !same_names(on).is_empty() && ondemand::ignores_letter_case(&a.local_dir)
                });
                if one_file {
                    self.mark_due(&id);
                }
            }
        }
    }

    /// Switches off the `folders` of an account at once, without a sync
    /// before. They have no files on this computer
    /// (`Account::unpins_to_drop`), so the empty local folders go.
    fn drop_unpins(&mut self, id: &str, folders: &[String]) {
        let Some(a) = self.settings.account_mut(id) else {
            return;
        };
        let results = a.drop_unpins(folders);
        let dir = a.local_dir.clone();
        for (folder, result) in results {
            match result {
                Ok(()) => self.log(
                    Some(id),
                    tf("\"{folder}\" is now only online.", &[("folder", &folder)]),
                ),
                // The folder still waits for the sync with the old selection.
                Err(e) => self.error(
                    Some(id),
                    tf(
                        "Cannot remove {folder}: {error}",
                        &[
                            ("folder", &dir.join(&folder).display().to_string()),
                            ("error", &e.to_string()),
                        ],
                    ),
                ),
            }
        }
        self.save();
    }

    /// A file in `folder` ("" for the account) that does not sync
    /// (`Account::local_files_not_in_sync`) and is not the same as online, or
    /// that DriveCraft cannot compare: its changes are perhaps only here.
    fn change_only_here(&self, a: &Account, folder: &str) -> Option<String> {
        let key = nfc(folder);
        let waits = |p: &&String| folder.is_empty() || settings::is_strictly_under(&nfc(p), &key);
        if let Some(path) = a.pending_changes.iter().find(waits) {
            return Some(path.clone());
        }
        // The user approved these files after the start of the last sync.
        let held = match OnDemand::load(&OnDemand::file(&a.id)) {
            Ok(state) => state.held_lines.concat().join("\n"),
            Err(_) => return Some(folder.to_string()),
        };
        let held = crate::listings::entries_of(&held);
        if let Some(path) = held.keys().find(waits) {
            return Some(path.clone());
        }
        a.local_files_not_in_sync(folder, self.settings.download_blocked_files)
            .into_iter()
            .find(|file| {
                !ondemand::stamp(&a.local_dir, file)
                    .is_some_and(|stamp| self.same_online(a, file, stamp).unwrap_or(false))
            })
    }

    /// Applies the switch changes of an account. The local copies of
    /// folders that no longer sync are deleted. A successful sync ran
    /// before this, so the files are also online.
    ///
    /// The exception is a file that did not sync, because its online version
    /// cannot download (`Account::local_files_not_in_sync`). When it is not
    /// the same as online, its changes are only here, so its folder stays on.
    fn apply_pending(&mut self, id: &str) {
        let Some(a) = self.settings.account(id).cloned() else {
            return;
        };
        for folder in &a.pending_unpin {
            if let Some(file) = &self.change_only_here(&a, folder) {
                if let Some(account) = self.settings.account_mut(id) {
                    account.pending_unpin.remove(folder);
                }
                self.error(
                    Some(id),
                    tf(
                        "\"{folder}\" stays on this computer, because \"{file}\" does not sync \
                         and is not the same as the online file. Move this file to a different \
                         folder, then switch the folder off again.",
                        &[("folder", folder), ("file", file)],
                    ),
                );
            }
        }
        if !self.settings.account(id).is_some_and(Account::has_pending) {
            self.save();
            return;
        }
        let Some(a) = self.settings.account_mut(id) else {
            return;
        };
        let removed = a.apply_pending();
        let dir = a.local_dir.clone();
        for path in removed {
            if !is_safe_relative(&path) {
                continue;
            }
            let local = dir.join(&path);
            if local.exists() {
                match fs::remove_dir_all(&local) {
                    Ok(()) => self.log(
                        Some(id),
                        tf("\"{folder}\" is now only online.", &[("folder", &path)]),
                    ),
                    Err(e) => self.error(
                        Some(id),
                        tf(
                            "Cannot remove {folder}: {error}",
                            &[
                                ("folder", &local.display().to_string()),
                                ("error", &e.to_string()),
                            ],
                        ),
                    ),
                }
            }
        }
        self.save();
    }

    // ----- file changes -----

    /// Reports the files that the running job copied since the last call,
    /// and the files that it could not copy. rclone names the source and the
    /// destination of each copy, so the direction is known. Deletes come
    /// only from the file lists, in `report_changes`.
    fn report_transfers(&mut self) {
        let Some(sync) = self.sync.as_mut() else {
            return;
        };
        let id = sync.account.clone();
        let Ok(v) = self.rc.call(
            "core/transferred",
            json!({ "group": format!("job/{}", sync.job) }),
        ) else {
            return;
        };
        let remote = self
            .settings
            .account(&id)
            .map(Account::remote_fs)
            .unwrap_or_default();
        let live = live_transfers(&v, &remote, &mut sync.live_seen);
        let mut messages = Vec::new();
        let mut errors = Vec::new();
        let mut settings_changed = false;
        let download_blocked = self.settings.download_blocked_files;
        let Some(account) = self.settings.accounts.iter_mut().find(|a| a.id == id) else {
            return;
        };
        let provider = provider_label(&account.provider).to_string();
        for (name, err) in live.errors {
            if is_blocked_error(&err) {
                // Reported once. Later syncs skip the file (filter rules).
                if account.blocked_files.insert(name.clone()) {
                    sync.newly_blocked += 1;
                    settings_changed = true;
                    messages.push(tf(
                        "{provider} blocks \"{file}\": it marks the file as infected with a \
                         virus. DriveCraft skips this file. To download blocked files, turn on \
                         \"Download blocked files\" in Settings.",
                        &[("provider", &provider), ("file", &name)],
                    ));
                }
            } else if account.provider == "iclouddrive" && is_package_error(&err) {
                // Always skipped, also by later syncs (filter rules).
                if account.skipped_files.insert(name.clone()) {
                    sync.newly_blocked += 1;
                    settings_changed = true;
                    messages.push(tf(
                        "iCloud gives \"{file}\" only as an archive: it is a macOS package, for \
                         example a GarageBand or Logic project. DriveCraft skips it. It stays \
                         in iCloud.",
                        &[("file", &name)],
                    ));
                }
            } else if account.provider == "koofr" && koofr::is_blocked(&err) {
                // A type that `plan_no_download` does not know yet. It knows
                // the type from now on, and excludes the file.
                let kind = koofr::type_key(&name);
                let new_type = self.refused_types.insert((id.clone(), kind), true) != Some(true);
                if account.no_download.insert(name.clone()) || new_type {
                    sync.newly_blocked += 1;
                    settings_changed = true;
                    let on_disk = ondemand::stamp(&account.local_dir, &name).is_some();
                    messages.push(no_download_message(&name, on_disk));
                }
            } else if let Some(hint) = transfer_limit_hint(&err) {
                if !sync.transfer_limit {
                    sync.transfer_limit = true;
                    errors.push(tf(
                        "Cannot copy \"{file}\": {reason}",
                        &[("file", &name), ("reason", t(hint))],
                    ));
                }
            } else if sync.live_errors.insert(name.clone()) {
                errors.push(tf(
                    "Cannot sync \"{file}\": {error}",
                    &[("file", &name), ("error", &err)],
                ));
            }
        }
        // A blocked file that downloads now (the switch is on) is not
        // blocked any more.
        if download_blocked {
            for c in &live.changes {
                settings_changed |= account.blocked_files.remove(&c.path);
            }
        }
        let mut changes: Vec<FileChange> = live
            .changes
            .into_iter()
            .filter(|c| sync.live_paths.insert(nfc(&c.path)))
            .collect();
        mark_conflicts(&mut changes, &mut sync.conflicts, true);
        settings_changed |= account.add_conflicts(sync.conflicts.values());
        sync.changed_count += changes.len();
        for m in messages {
            self.log(Some(&id), m);
        }
        for e in errors {
            self.error(Some(&id), e);
        }
        if settings_changed {
            self.save();
        }
        if !changes.is_empty() {
            changes.sort_by(|a, b| a.path.cmp(&b.path));
            self.emit.send(Event::FilesChanged {
                account: id,
                changes,
            });
        }
    }

    /// Reports the files that the finished job changed, and keeps the new
    /// list for the next sync.
    fn report_changes(&mut self) {
        let Some(sync) = self.sync.as_mut() else {
            return;
        };
        let id = sync.account.clone();
        let Some(before) = sync.files_before.take() else {
            return;
        };
        let Some(account) = self.settings.account(&id) else {
            return;
        };
        let after = take_files(account);
        let Some(runtime) = self.runtimes.get_mut(&id) else {
            return;
        };
        let mut changes = Vec::new();
        // The local changes since the last sync. Only the first job of a
        // sync reports all of them. A later job has a new folder selection:
        // it reports only the local files that the new selection added,
        // because they upload. The files of a folder that no longer syncs
        // are not "deleted online".
        if let Some(last) = &runtime.last_files
            && last.matches(&before.remote, &before.local_dir)
        {
            if sync.uploads_reported {
                changes.extend(added(last, &before, ChangeKind::Uploaded));
            } else {
                // A folder that `drop_unpins` switched off before this job
                // is not in `before`. Its files were not deleted online:
                // the folder no longer syncs.
                changes.extend(
                    diff(
                        last,
                        &before,
                        ChangeKind::Uploaded,
                        ChangeKind::DeletedOnline,
                    )
                    .into_iter()
                    .filter(|c| {
                        c.kind != ChangeKind::DeletedOnline || account.is_synced_path(&c.path)
                    }),
                );
            }
        }
        sync.uploads_reported = true;
        changes.extend(diff(
            &before,
            &after,
            ChangeKind::Downloaded,
            ChangeKind::DeletedHere,
        ));
        // A file with a placeholder, a file whose delete waits for an answer,
        // and a file that this sync downloaded again are still online.
        if let Ok(state) = OnDemand::load(&OnDemand::file(&id)) {
            let only_online = state.only_online();
            let here: HashSet<String> = after.files.keys().map(|p| nfc(p)).collect();
            changes.retain(|c| {
                c.kind != ChangeKind::DeletedOnline
                    || !(only_online(&c.path)
                        || here.contains(&nfc(&c.path))
                        || account
                            .pending_deletes
                            .iter()
                            .any(|p| settings::is_strictly_under(&nfc(&c.path), &nfc(p))))
            });
        }
        // The copies that `report_transfers` reported already.
        changes.retain(|c| {
            matches!(c.kind, ChangeKind::DeletedHere | ChangeKind::DeletedOnline)
                || !sync.live_paths.contains(&nfc(&c.path))
        });
        // A local change of a file that this sync skipped did not upload.
        let skipped: HashSet<String> = account.no_download.iter().map(|p| nfc(p)).collect();
        changes.retain(|c| !skipped.contains(&nfc(&c.path)));
        mark_conflicts(&mut changes, &mut sync.conflicts, false);
        let found: Vec<Conflict> = sync.conflicts.values().cloned().collect();
        sync.changed_count += changes.len();
        let saved = after.save(&Settings::snapshot_file(&id));
        runtime.last_files = Some(after);
        if let Err(e) = saved {
            self.error(
                Some(&id),
                tf(
                    "Cannot save the file list: {error}",
                    &[("error", &format!("{e:#}"))],
                ),
            );
        }
        if self
            .settings
            .account_mut(&id)
            .is_some_and(|a| a.add_conflicts(&found))
        {
            self.save();
        }
        if !changes.is_empty() {
            self.emit.send(Event::FilesChanged {
                account: id,
                changes,
            });
        }
    }

    /// The account or its folder changed, so the old file list is not valid.
    fn forget_files(&mut self, id: &str) {
        if let Some(r) = self.runtimes.get_mut(id) {
            r.last_files = None;
        }
        let _ = fs::remove_file(Settings::snapshot_file(id));
    }

    // ----- helpers -----

    fn finish(&mut self, id: &str, ok: bool, message: String) {
        if let Some(r) = self.runtimes.get_mut(id) {
            r.last_ok = ok;
            // A successful sync owned the session, so no lost job runs.
            r.job_lost &= !ok;
        }
        if !ok {
            self.check_sign_in(id, &message);
        }
        self.emit.send(Event::SyncFinished {
            account: id.to_string(),
            ok,
            message,
        });
        self.emit.send(Event::Settings(self.settings.clone()));
        if self.removing.as_deref() == Some(id) {
            self.removing = None;
            let seen = std::mem::take(&mut self.removing_seen);
            let name = self
                .settings
                .account(id)
                .map(|a| a.name.clone())
                .unwrap_or_default();
            if ok {
                self.report(|s| s.remove_account(id, true, &seen));
                return;
            }
            self.error(
                Some(id),
                tf(
                    "DriveCraft did not sign out of \"{name}\", because the last sync \
                     failed. The account and its folder stay.",
                    &[("name", &name)],
                ),
            );
        }
        if ok {
            self.refresh_about(id);
        }
        self.check_local_folders(id);
    }

    fn check_all_local_folders(&mut self) {
        self.last_folder_check = Instant::now();
        let ids: Vec<String> = self
            .settings
            .accounts
            .iter()
            .map(|a| a.id.clone())
            .collect();
        for id in ids {
            self.check_local_folders(&id);
        }
    }

    /// Finds the top-level local folders of an account that do not sync,
    /// and sends them to the UI when the list changes. Each new folder gets
    /// one log entry.
    fn check_local_folders(&mut self, id: &str) {
        // bisync renames the versions of a conflict while it runs.
        let syncing = self.sync.as_ref().is_some_and(|s| s.account == id);
        let Some(a) = self.settings.account_mut(id) else {
            return;
        };
        let mut pruned = a.prune_local_only();
        if !syncing {
            pruned |= a.prune_conflicts();
        }
        let found = a.new_local_folders();
        if pruned {
            self.save();
        }
        let Some(r) = self.runtimes.get_mut(id) else {
            return;
        };
        if r.new_folders.as_ref() == Some(&found) {
            return;
        }
        let shown = r.new_folders.replace(found.clone()).unwrap_or_default();
        for name in found.iter().filter(|n| !shown.contains(n)) {
            self.log(
                Some(id),
                tf(
                    "\"{name}\" is a new folder on this computer. It does not sync until \
                     you select it in Overview.",
                    &[("name", name)],
                ),
            );
        }
        self.emit.send(Event::NewLocalFolders {
            account: id.to_string(),
            names: found,
        });
    }

    fn save(&mut self) {
        if let Err(e) = self.settings.save() {
            self.error(
                None,
                tf(
                    "Cannot save the settings: {error}",
                    &[("error", &format!("{e:#}"))],
                ),
            );
        }
        self.emit.send(Event::Settings(self.settings.clone()));
    }

    fn report(&mut self, f: impl FnOnce(&mut Self) -> Result<()>) {
        if let Err(e) = f(self) {
            self.error(None, format!("{e:#}"));
        }
    }

    fn log(&self, account: Option<&str>, text: String) {
        self.emit.send(Event::Log {
            account: account.map(String::from),
            text,
        });
    }

    fn error(&self, account: Option<&str>, text: String) {
        self.emit.send(Event::Error {
            account: account.map(String::from),
            text,
        });
    }
}

/// Moves a file or folder to the Trash (the Recycle Bin on Windows).
fn move_to_trash(path: &Path) -> Result<()> {
    if let Some(trash) = crate::base_dirs::test_trash() {
        // A sync test never uses the Trash of the user.
        fs::create_dir_all(&trash)?;
        let name = path.file_name().context("no file name")?.to_string_lossy();
        let free = (0..)
            .map(|n| trash.join(format!("{n}-{name}")))
            .find(|p| !p.exists())
            .context("no free name")?;
        fs::rename(path, free)?;
        return Ok(());
    }
    if cfg!(target_os = "linux") && crate::flatpak::is_sandboxed() {
        return crate::flatpak::trash(path);
    }
    #[allow(unused_mut)]
    let mut ctx = trash::TrashContext::default();
    // The default asks Finder through AppleScript, and macOS then asks the
    // user for a permission. NSFileManager needs no permission.
    #[cfg(target_os = "macos")]
    {
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        ctx.set_delete_method(DeleteMethod::NsFileManager);
    }
    ctx.delete(path)?;
    Ok(())
}

/// The file types that Koofr perhaps does not let apps download: the types
/// that DriveCraft knows, the types of the files that a sync skipped, and
/// `learned` (from `learned_types`).
fn no_download_types(a: &Account, learned: &[String]) -> std::collections::BTreeSet<String> {
    koofr::BLOCKED_TYPES
        .iter()
        .map(|kind| kind.to_string())
        .chain(a.no_download.iter().filter_map(|p| koofr::file_type(p)))
        .chain(learned.iter().cloned())
        .collect()
}

/// The file types that Koofr refused for the account `id` since the start.
/// They stay in the list of `Engine::plan_no_download` also when no skipped
/// file has the type any more: else the next online file of the type stops a
/// sync. The key of a file without a type is a path, not a type.
fn learned_types(refused: &HashMap<(String, String), bool>, id: &str) -> Vec<String> {
    refused
        .iter()
        .filter(|((account, kind), refused)| **refused && account == id && !kind.starts_with('/'))
        .map(|((_, kind), _)| kind.clone())
        .collect()
}

/// The rules for the list of `Engine::plan_no_download`: only the files of
/// `no_download_types` and the files of the last list, in the root and in the
/// folders that sync, without the placeholders. rclone does not read the
/// other folders.
fn no_download_list_rules(
    a: &Account,
    learned: &[String],
    ondemand_rules: &[String],
) -> Vec<String> {
    let types: Vec<String> = no_download_types(a, learned).into_iter().collect();
    let types = types.join(",");
    let mut rules: Vec<String> = ondemand_rules.iter().map(|r| format!("- {r}")).collect();
    for path in &a.no_download {
        rules.extend(ondemand::file_rules(path).iter().map(|r| format!("+ {r}")));
    }
    rules.push(format!("+ /*.{{{types}}}"));
    for folder in a.pinned.iter().chain(&a.online_only) {
        for rule in ondemand::file_rules(folder) {
            rules.push(format!("+ {rule}/**.{{{types}}}"));
        }
    }
    rules.push("- **".into());
    rules
}

/// The message for a file that Koofr does not let DriveCraft download.
/// `on_disk` is true when this computer has another version of it.
fn no_download_message(file: &str, on_disk: bool) -> String {
    if on_disk {
        tf(
            "\"{file}\" is not the same on this computer and in Koofr, and Koofr does not let \
             apps download it. DriveCraft does not sync it. To sync it, rename the file on this \
             computer, or delete it in Koofr.",
            &[("file", file)],
        )
    } else {
        tf(
            "Koofr does not let apps download \"{file}\", because its file type can be \
             dangerous. DriveCraft skips it. It stays in Koofr.",
            &[("file", file)],
        )
    }
}

/// The synced local files of an account.
fn take_files(a: &Account) -> Snapshot {
    Snapshot::take(&a.id, &a.local_dir, |rel| a.is_synced_path(rel))
}

/// The files of this computer (path1) and of the online side (path2) in the
/// lists of the last bisync, by the NFC form of the path (`listings::entries`).
fn listed_files(a: &Account) -> [HashMap<String, SizeTime>; 2] {
    let session = session_name(&a.local_dir, &a.remote_fs());
    crate::listings::prior(&Settings::bisync_dir(), &session)
        .map(|list| crate::listings::entries(&list))
}

/// True when two versions of an online file (size, modification time) are the
/// same. The text of one time can differ: for SFTP, rclone writes it in the
/// time zone of the computer.
fn same_version(a: &Version, b: &Version) -> bool {
    let time = |text: &str| text.parse::<jiff::Timestamp>().ok();
    a.0 == b.0 && time(&a.1).is_some() && time(&a.1) == time(&b.1)
}

/// The version of an online file for `reconcile`. None without a time.
fn size_time(version: &Version) -> Option<SizeTime> {
    Some((version.0, version.1.parse().ok()?))
}

/// The version in an entry of `operations/list` or `operations/stat`.
fn online_version(item: &Value) -> Option<SizeTime> {
    Some((
        item["Size"].as_u64()?,
        item["ModTime"].as_str()?.parse().ok()?,
    ))
}

/// The backup folder of bisync for the local files of an account.
fn replaced_dir(account: &str) -> PathBuf {
    Settings::data_dir().join(format!("replaced-{account}"))
}

/// The local files that bisync deleted in a sync that was complete, until they
/// are in the Trash (`Engine::deleted_to_trash`).
fn deleted_dir(account: &str) -> PathBuf {
    Settings::data_dir().join(format!("deleted-{account}"))
}

/// After a stop in the middle of a sync, the files that bisync moved to its
/// backup folder come back, when nothing is at their path: bisync did not
/// write the new version yet. The next bisync then does it again. A file that
/// cannot come back goes to the Trash. So does a file on demand with another
/// file at its path: that one is perhaps not the new version from bisync. An
/// error stops the sync, because bisync would use the folder again.
fn restore_replaced(a: &Account) -> Result<()> {
    let dir = replaced_dir(&a.id);
    if !dir.is_dir() {
        return Ok(());
    }
    let session = session_name(&a.local_dir, &a.remote_fs());
    let lists = crate::listings::exist(&Settings::bisync_dir(), &session);
    let [listed, _] = last_files_known(a);
    for path in Snapshot::take(&a.id, &dir, |_| true).files.into_keys() {
        let free = ondemand::local_kind(&a.local_dir, &path) == Local::Missing;
        if !free && !a.is_on_demand_file(&path) {
            continue;
        }
        let from = ondemand::disk_path(&dir, &path);
        // Without a line, the sync that deleted it was complete.
        let deleted = lists && !listed.contains_key(&nfc(&path));
        if !free || deleted || ondemand::put_back(&from, &a.local_dir, &path).is_err() {
            move_to_trash(&from).map_err(|e| {
                anyhow::anyhow!(tf(
                    "Cannot move \"{file}\" to the Trash: {error}",
                    &[("file", &path), ("error", &format!("{e:#}"))],
                ))
            })?;
        }
    }
    fs::remove_dir_all(&dir)?;
    Ok(())
}

/// The process in a bisync lock file, if it names one. None when DriveCraft
/// cannot read the file.
fn lock_pid(lock: &Path) -> Option<Option<u32>> {
    let text = fs::read_to_string(lock).ok()?;
    let v = serde_json::from_str::<Value>(&text).ok();
    Some(v.and_then(|v| v["PID"].as_str()?.parse().ok()))
}

/// True when the time of a bisync lock file is over. A bisync that runs renews
/// it.
fn lock_expired(lock: &Path) -> bool {
    let text = fs::read_to_string(lock).unwrap_or_default();
    let v = serde_json::from_str::<Value>(&text).unwrap_or_default();
    let expires = v["TimeExpires"].as_str().and_then(|t| t.parse().ok());
    expires.is_some_and(|t: jiff::Timestamp| t < jiff::Timestamp::now())
}

/// More than `DELETE_LIMIT` files, and more than half of them: a program can
/// have damaged the files, so DriveCraft asks.
fn many_changes(changes: usize, files: usize) -> bool {
    reconcile::many_changes(changes, files, DELETE_LIMIT)
}

/// The conflict suffix for bisync, whose numbers start at 1 for each file.
/// bisync does not see two kinds of names that its copy could replace:
/// - a file that is only online (`rules`, issue #47),
/// - a copy whose name differs only in the letter case (`a.conflict1.txt` for
///   `A.txt`), here or `online` (the folders with a change here): most disks
///   and providers have one file for both.
///
/// Then the numbers get a zero at the start.
fn free_conflict_suffix(
    rules: &[String],
    files: &Snapshot,
    online: &HashMap<String, SizeTime>,
) -> String {
    let here: HashSet<String> = files.files.keys().map(|p| nfc(p)).collect();
    let folded: HashSet<String> = here.iter().map(|p| fold(p)).collect();
    let original = |name: &str| crate::snapshot::conflict_original(name);
    let other_case = |name: &&String| {
        let bisync_sees_it = original(name).is_some_and(|o| here.contains(&o));
        !bisync_sees_it && original(&fold(name)).is_some_and(|o| folded.contains(&o))
    };
    let names = here.iter().chain(online.keys()).filter(other_case);
    let taken: Vec<String> = names.chain(rules).map(|n| fold(n)).collect();
    let mut suffix = "conflict".to_string();
    while taken.iter().any(|n| n.contains(&format!(".{suffix}"))) {
        suffix.push('0');
    }
    suffix
}

/// The versions after the last sync, also when bisync put its lists aside
/// (`listings::last_entries`). Only to compare versions before a resync.
///
/// With the lines that no list has (`Engine::keep_undecided`).
fn last_files_known(a: &Account) -> [HashMap<String, SizeTime>; 2] {
    let session = session_name(&a.local_dir, &a.remote_fs());
    let mut files = crate::listings::last_entries(&Settings::bisync_dir(), &session);
    let state = OnDemand::load(&OnDemand::file(&a.id)).unwrap_or_default();
    for (files, held) in files.iter_mut().zip(&state.held_lines) {
        for (path, version) in crate::listings::entries_of(&held.join("\n")) {
            files.entry(path).or_insert(version);
        }
    }
    files
}

/// The version in an entry of a `Snapshot`.
fn snapshot_version((size, secs, nanos): (u64, i64, u32)) -> Option<SizeTime> {
    Some((size, jiff::Timestamp::new(secs, nanos as i32).ok()?))
}

/// The versions of the local files, by the NFC form of the path.
fn versions_here(files: &Snapshot) -> HashMap<String, SizeTime> {
    let files = files.files.iter();
    files
        .filter_map(|(p, v)| Some((nfc(p), snapshot_version(*v)?)))
        .collect()
}

/// The files that changed here since the `last` versions, without new files.
fn edited(files: &Snapshot, last: &HashMap<String, SizeTime>) -> Vec<String> {
    let changed = |(path, version): &(&String, &(u64, i64, u32))| {
        let now = snapshot_version(**version);
        last.get(&nfc(path))
            .is_some_and(|last| now.is_some_and(|now| reconcile::changed_here(now, *last)))
    };
    let files = files.files.iter().filter(changed);
    files.map(|(path, _)| path.clone()).collect()
}

/// True when rclone keeps the online files of this account in memory.
fn keeps_tree(a: &Account) -> bool {
    a.provider == "mega"
}

/// The groups of `paths` whose names differ only in the letter case.
fn same_names<'a>(paths: impl Iterator<Item = &'a String>) -> Vec<Vec<String>> {
    let mut groups: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for path in paths {
        groups.entry(fold(path)).or_default().insert(path.clone());
    }
    let groups = groups.into_values().filter(|names| names.len() > 1);
    groups.map(|names| names.into_iter().collect()).collect()
}

/// What the provider of an account can do, for `reconcile`.
fn abilities(a: &Account) -> Abilities {
    Abilities {
        computer_wins: crate::providers::provider(&a.provider).is_some_and(|p| p.computer_wins),
    }
}

/// The last versions of a file that was real on this computer.
fn last_versions(here: Option<SizeTime>, online: Option<SizeTime>) -> Last {
    Last {
        here: here.map(LastHere::File),
        online,
    }
}

/// A link in place of a folder on demand, or of a folder that had files of
/// the last sync (`last`).
fn link_in_ondemand(a: &Account, last: &HashSet<String>) -> Option<String> {
    let parents: BTreeSet<&str> = last
        .iter()
        .filter(|p| a.in_ondemand_area(p))
        .map(|p| ondemand::parent(p))
        .collect();
    a.online_only
        .iter()
        .map(String::as_str)
        .chain(parents)
        .find(|folder| {
            [nfc(folder), settings::nfd(folder)]
                .iter()
                .any(|form| link_on_path(&a.local_dir, form))
        })
        .map(String::from)
}

/// Removes the lines of `paths` from the bisync lists of the account
/// (`listings::remove_lines`).
fn remove_from_listings<'a>(
    a: &Account,
    paths: impl IntoIterator<Item = &'a String>,
) -> Result<()> {
    let paths = paths.into_iter().cloned().collect();
    let session = session_name(&a.local_dir, &a.remote_fs());
    // Koofr does not see the letter case of a name.
    let ignore_case = a.provider == "koofr";
    let dir = Settings::bisync_dir();
    crate::listings::remove_lines(&dir, &session, &paths, ignore_case).map_err(|e| {
        anyhow::anyhow!(tf(
            "Cannot save the file list: {error}",
            &[("error", &e.to_string())],
        ))
    })
}

/// Before DriveCraft had its own rclone configuration file, the accounts
/// were in the default rclone file. On the first start with the new file,
/// this copies the accounts into it. The default file does not change.
/// Returns the names of the copied accounts.
fn copy_old_accounts(binary: &Path, settings: &Settings, config: &Path) -> Vec<String> {
    if config.exists() || settings.accounts.is_empty() {
        return Vec::new();
    }
    let Some(text) = default_config_file(binary).and_then(|f| fs::read_to_string(f).ok()) else {
        return Vec::new();
    };
    let mut out = String::new();
    let mut names = Vec::new();
    for a in &settings.accounts {
        if let Some(section) = config_section(&text, &a.id) {
            out.push_str(&section);
            names.push(a.name.clone());
        }
    }
    if names.is_empty() || write_private(config, out.as_bytes()).is_err() {
        return Vec::new();
    }
    names
}

fn home() -> PathBuf {
    crate::base_dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

/// A placeholder download that runs now (`Event::Downloads`).
#[derive(Debug, Clone, PartialEq)]
pub struct DownloadProgress {
    pub account: String,
    /// The path of the file in the account.
    pub path: String,
    /// The bytes that are on this computer now.
    pub done: u64,
    /// The size of the file, when rclone knows it.
    pub total: Option<u64>,
}

/// A file that is transferring now.
#[derive(Debug, Clone, PartialEq)]
pub struct Transfer {
    /// `Downloaded` for a download, `Uploaded` for an upload.
    pub kind: ChangeKind,
    pub path: String,
    /// Done, from 0 to 1, when rclone knows it.
    pub fraction: Option<f32>,
}

/// The line of the cause in the output of a bisync job that stopped
/// ("Bisync critical error: …"), if any.
fn critical_error(status: &Value) -> Option<&str> {
    status["output"]["output"]
        .as_str()?
        .lines()
        .find(|l| l.contains("Bisync critical error:"))
}

/// The error of OneDrive when rclone lists the Personal Vault (rclone issue
/// #8736), for example "couldn't list files: invalidRequest:
/// invalidResourceId: ObjectHandle is Invalid".
const VAULT_ERROR: &str = "invalidResourceId: ObjectHandle is Invalid";

/// The total time of the vault check at the sign-in (`unlistable_folders`).
/// A large folder needs many pages, and the sign-in waits.
const UNLISTABLE_CHECK_TIME: Duration = Duration::from_secs(15);

/// The time of the check that a server answers (`check_connection`). The
/// disks of a NAS can need some seconds to start.
const CONNECTION_CHECK_TIME: Duration = Duration::from_secs(20);

/// The time of the first list at a sign-in with keys (`check_keys`). A bucket
/// can have many files in its root.
const KEY_CHECK_TIME: Duration = Duration::from_secs(60);

/// The top-level folder that stopped a failed bisync because OneDrive
/// does not let rclone list it: the Personal Vault (rclone issue #8736).
/// Its name depends on the language of the account, so DriveCraft reads it
/// from the output, for example
/// "ERROR : Personal Vault: error reading source directory: couldn't list
/// files: invalidRequest: invalidResourceId: ObjectHandle is Invalid".
/// A folder in a folder gives None: the user decides about its parent.
fn unreadable_folder(status: &Value) -> Option<String> {
    status["output"]["output"]
        .as_str()?
        .lines()
        .find_map(|line| {
            if !line.contains(VAULT_ERROR) {
                return None;
            }
            let (_, rest) = line.split_once("ERROR : ")?;
            let (folder, _) = rest
                .split_once(": error reading source directory:")
                .or_else(|| rest.split_once(": error listing:"))?;
            let ok = is_safe_relative(folder) && !folder.contains('/');
            ok.then(|| folder.to_string())
        })
}

/// True when rclone's name of a remote (`srcFs` of a transfer, without a
/// slash at the end) is `remote_fs` (`Account::remote_fs`, maybe with one).
fn same_fs(name: Option<&str>, remote_fs: &str) -> bool {
    name.is_some_and(|n| n.trim_end_matches('/') == remote_fs.trim_end_matches('/'))
}

/// The copies and the failed copies in an rclone `core/transferred` answer.
#[derive(Debug, Default, PartialEq)]
struct LiveTransfers {
    changes: Vec<FileChange>,
    /// The path and the rclone error of each failed copy.
    errors: Vec<(String, String)>,
}

/// Reads the transfers that are not in `seen`, and adds them to it. A copy
/// from `remote_fs` (for example "onedrive:") is a download.
fn live_transfers(v: &Value, remote_fs: &str, seen: &mut HashSet<String>) -> LiveTransfers {
    let mut out = LiveTransfers::default();
    for t in v["transferred"].as_array().into_iter().flatten() {
        // `checked` entries compare files; they copy nothing.
        if t["checked"].as_bool().unwrap_or(false) {
            continue;
        }
        let Some(name) = t["name"].as_str() else {
            continue;
        };
        let key = format!("{}|{}|{}", t["group"], name, t["started_at"]);
        if !seen.insert(key) {
            continue;
        }
        let error = t["error"].as_str().unwrap_or_default();
        if !error.is_empty() {
            out.errors.push((name.to_string(), error.to_string()));
            continue;
        }
        // A read that only compares the content has no destination: bisync
        // reads both versions when a hash is missing (Nextcloud has no hash
        // for a file that a different client uploaded without one). It
        // copies nothing.
        if t["dstFs"].as_str().is_none_or(str::is_empty) {
            continue;
        }
        // A move on one side, for example the conflict name that bisync
        // gives a version (tested with v1.76.0). rclone names the old path.
        // It copies nothing between the two sides.
        if same_fs(t["srcFs"].as_str(), t["dstFs"].as_str().unwrap_or_default()) {
            continue;
        }
        let kind = if same_fs(t["srcFs"].as_str(), remote_fs) {
            ChangeKind::Downloaded
        } else {
            ChangeKind::Uploaded
        };
        out.changes.push(FileChange {
            kind,
            path: name.to_string(),
        });
    }
    out
}

/// True when the provider refuses a download because it marks the file as
/// infected (OneDrive `malwareDetected`, Google Drive
/// `cannotDownloadAbusiveFile`).
fn is_blocked_error(error: &str) -> bool {
    error.contains("malwareDetected") || error.contains("cannotDownloadAbusiveFile")
}

/// A clear text for a provider that stopped the transfers because the
/// transfer limit of the account is used up (MEGA: HTTP 509).
fn transfer_limit_hint(error: &str) -> Option<&'static str> {
    error
        .contains("509 Bandwidth Limit Exceeded")
        .then_some(TRANSFER_LIMIT)
}

/// English: the messages translate it (`t`).
const TRANSFER_LIMIT: &str = later(
    "the provider stopped the download, because the transfer limit of \
     your account is used up. A free MEGA account gets more transfer after some hours. \
     DriveCraft tries again at each sync, and continues where it stopped.",
);

/// Moves the bisync files of the accounts from `<system cache folder>/rclone/bisync`
/// into `Settings::bisync_dir`, which it creates, so this runs only once.
fn move_listings_from_rclone_cache(settings: &Settings) -> Result<usize> {
    let new = Settings::bisync_dir();
    fs::create_dir_all(&new)?;
    let Some(cache) = crate::base_dirs::cache_dir() else {
        return Ok(0);
    };
    let sessions: Vec<String> = settings
        .accounts
        .iter()
        .map(|a| session_name(&a.local_dir, &a.remote_fs()))
        .collect();
    Ok(move_old_listings(
        &cache.join("rclone").join("bisync"),
        &new,
        &sessions,
    ))
}

/// The lock file in a bisync error "prior lock file found: <path>". Only a
/// `.lck` file in a `bisync` folder.
fn stale_lock_path(error: &str) -> Option<PathBuf> {
    let (_, rest) = error.split_once("prior lock file found:")?;
    let path = PathBuf::from(rest.lines().next()?.trim());
    let in_bisync = path
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|n| n == "bisync");
    (path.is_absolute() && in_bisync && path.extension().is_some_and(|e| e == "lck"))
        .then_some(path)
}

/// True when the process `pid` runs. On Windows, DriveCraft cannot ask
/// without a console window, and a lock of an earlier rclone of DriveCraft
/// is stale anyway (DriveCraft stops its old rclone at each start).
fn process_runs(pid: u32) -> bool {
    if cfg!(unix) {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    } else {
        false
    }
}

/// The error of a macOS package in iCloud Drive: the download (an archive)
/// has a different size than the listed file.
fn is_package_error(error: &str) -> bool {
    error.contains("corrupted on transfer: sizes differ")
}

/// True for a sign-in that can continue to `find_drives` after a config
/// error of rclone when the remote has its token: a new OneDrive account
/// that the user did not cancel (`token_survived`).
fn may_find_drive_after_error(provider: &str, again: bool, stopped: bool) -> bool {
    provider == "onedrive" && !again && !stopped
}

/// The section of a remote (the answer of `config/get`) in the format of
/// `rclone.conf`.
fn remote_section(id: &str, remote: &Value) -> String {
    let mut text = format!("[{id}]\n");
    for (k, v) in remote.as_object().into_iter().flatten() {
        if let Some(v) = v.as_str() {
            text.push_str(&format!("{k} = {v}\n"));
        }
    }
    text
}

/// The options that a sign-in again changed, for the remote of the account.
/// The account keeps its drive: rclone selects the first one of the list,
/// and with another drive, bisync deletes the local copies.
fn signed_in_options<'a>(old: &Value, new: &'a Value) -> Vec<(&'a str, String)> {
    let kept = |k: &str| KEPT_OPTIONS.contains(&k) && old[k].is_string();
    new.as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| Some((k.as_str(), v.as_str()?)))
        .filter(|(k, v)| *k != "type" && !kept(k) && old[*k].as_str() != Some(*v))
        .map(|(k, v)| (k, v.to_string()))
        .collect()
}

/// True when the rclone remote (the answer of `config/get`) has a drive.
/// rclone writes `drive_id` only after it checks the drive.
fn has_drive(remote: &Value) -> bool {
    remote["drive_id"].as_str().is_some_and(|id| !id.is_empty())
}

/// A sign-in that takes longer stops. Without a limit, a hanging rclone
/// (for example behind a proxy) shows "Finish the sign-in" forever.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// rclone can exit with success after a config error. If rclone still
/// runs this long after an error, DriveCraft stops it.
const CONFIG_ERROR_GRACE: Duration = Duration::from_secs(10);

/// Waits for `rclone config create` or `config reconnect`. Its log goes
/// to `log`, so the error text points there. `stop` (the user cancels)
/// stops rclone. A config error on its stdout (`config_errors`) stops
/// rclone when the same error comes again (the loop of rclone), or when
/// rclone still runs `CONFIG_ERROR_GRACE` after the error.
fn wait_for_sign_in(
    mut child: std::process::Child,
    limit: Duration,
    stop: &AtomicBool,
    log: &Path,
) -> Result<(), String> {
    let errors = child.stdout.take().map(config_errors);
    let start = Instant::now();
    // The first config error, and when it came.
    let mut first: Option<(String, Instant)> = None;
    let error = 'wait: loop {
        if stop.load(Ordering::Relaxed) {
            break t("You stopped the sign-in.").to_string();
        }
        for error in errors.iter().flat_map(|e| e.try_iter()) {
            match &first {
                None => first = Some((error, Instant::now())),
                Some((seen, _)) if short_error(seen) == short_error(&error) => {
                    break 'wait config_error(seen, log);
                }
                Some(_) => {}
            }
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                // rclone has ended, so its stdout closes, and the reader
                // sends its last error at once.
                let error = first.map(|(e, _)| e).or_else(|| {
                    errors
                        .as_ref()
                        .and_then(|e| e.recv_timeout(Duration::from_secs(2)).ok())
                });
                if status.success() {
                    if let Some(error) = error {
                        log_config_error(log, "NOTICE", "the sign-in finished after", &error);
                    }
                    return Ok(());
                }
                return Err(match error {
                    Some(error) => config_error(&error, log),
                    None => tf(
                        "rclone could not finish the sign-in. The details are in {file}.",
                        &[("file", &log.display().to_string())],
                    ),
                });
            }
            Ok(None)
                if let Some((error, at)) = &first
                    && at.elapsed() > CONFIG_ERROR_GRACE =>
            {
                break config_error(error, log);
            }
            Ok(None) if start.elapsed() > limit => {
                break tnf(
                    (limit.as_secs() / 60) as usize,
                    "The sign-in did not finish in {n} minute. A proxy server or a firewall can block rclone. The details are in {file}.",
                    "The sign-in did not finish in {n} minutes. A proxy server or a firewall can block rclone. The details are in {file}.",
                    &[("file", &log.display().to_string())],
                );
            }
            Ok(None) => thread::sleep(Duration::from_millis(500)),
            Err(e) => return Err(e.to_string()),
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    Err(error)
}

/// Adds a config error to the log, and gives the text for the UI.
fn config_error(error: &str, log: &Path) -> String {
    log_config_error(log, "ERROR", "the sign-in stopped at", error);
    tf(
        "rclone stopped at this error: \"{error}\". The details are in {file}.",
        &[
            ("error", &short_error(error)),
            ("file", &log.display().to_string()),
        ],
    )
}

/// Sends each block of text that rclone writes to stdout. Without a
/// terminal, rclone writes only config errors there, each with an empty
/// line after it. The reader reads bytes, because an error can be in an
/// encoding that is not UTF-8.
fn config_errors(stdout: impl std::io::Read + Send + 'static) -> Receiver<String> {
    use std::io::BufRead;
    let (tx, rx) = channel();
    thread::spawn(move || {
        let mut reader = std::io::BufReader::new(stdout);
        let mut block: Vec<String> = Vec::new();
        let mut bytes = Vec::new();
        loop {
            bytes.clear();
            let end = !matches!(reader.read_until(b'\n', &mut bytes), Ok(n) if n > 0);
            let line = String::from_utf8_lossy(&bytes);
            let line = line.trim_end();
            if !line.is_empty() {
                block.push(line.to_string());
            }
            if (line.is_empty() || end) && !block.is_empty() {
                if tx.send(block.join("\n")).is_err() {
                    break;
                }
                block.clear();
            }
            if end {
                break;
            }
        }
    });
    rx
}

/// The first line of an rclone config error, short enough for the UI,
/// without the answer of the provider (often a long JSON text).
fn short_error(error: &str) -> String {
    const MAX: usize = 200;
    let line = error.lines().next().unwrap_or_default();
    let line = line
        .split(" returned body:")
        .next()
        .unwrap_or_default()
        .trim();
    match line.char_indices().nth(MAX) {
        Some((i, _)) => format!("{}…", &line[..i]),
        None => line.to_string(),
    }
}

/// Adds the full error to the log file. rclone writes these errors only to
/// stdout, so its log does not show them. The first line has the time and
/// the level in the format of rclone, so it sorts with the rclone lines.
fn log_config_error(log: &Path, level: &str, what: &str, error: &str) {
    use std::io::Write;
    if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(log) {
        let time = jiff::ZonedDateTime::now().strftime("%Y/%m/%d %H:%M:%S");
        let _ = writeln!(
            file,
            "{time} {level:<6}: DriveCraft: {what} an rclone config error:\n{error}"
        );
    }
}

/// The rclone options for all accounts, also from the settings, as
/// environment variables. One switch covers each provider that can block files.
fn rclone_env(settings: &Settings) -> Vec<(&'static str, String)> {
    // Dropbox refuses single files of a batch while something else writes in
    // the account (`too_many_write_operations`). rclone v1.76.0 does not try
    // them again, and bisync stops. Without batches, it tries again.
    let mut env = vec![("RCLONE_DROPBOX_BATCH_MODE", "off".to_string())];
    // DriveCraft starts rclone again in some cases (`new_rclone`), and the new
    // one must not transfer without the limits. Without a limit in Settings,
    // a value of the environment stays.
    if settings.upload_limit_kib > 0 || settings.download_limit_kib > 0 {
        env.push(("RCLONE_BWLIMIT", settings.speed_limit()));
    }
    if settings.download_blocked_files {
        env.push(("RCLONE_ONEDRIVE_AV_OVERRIDE", "true".to_string()));
        env.push(("RCLONE_DRIVE_ACKNOWLEDGE_ABUSE", "true".to_string()));
    }
    env
}

/// The progress text of a sync: `done` of `files` files, `size` of `total` bytes.
pub fn progress_text(done: u64, files: u64, size: u64, total: u64) -> String {
    tnf(
        files as usize,
        "{done} of {n} file · {size} of {total}",
        "{done} of {n} files · {size} of {total}",
        &[
            ("done", &crate::i18n::integer(done)),
            ("size", &crate::i18n::bytes(size)),
            ("total", &crate::i18n::bytes(total)),
        ],
    )
}

/// The text, the done fraction, and the current transfers of a sync, from
/// an rclone `core/stats` answer.
fn progress(st: &Value, remote_fs: &str) -> (String, Option<f32>, Vec<Transfer>) {
    let n = |k: &str| st[k].as_u64().unwrap_or(0);
    let (done, total) = (n("bytes"), n("totalBytes"));
    let files = n("totalTransfers");
    let text = if files == 0 {
        t("Checking for changes…").to_string()
    } else {
        progress_text(n("transfers"), files, done, total)
    };
    let fraction = (total > 0).then(|| (done as f64 / total as f64).clamp(0.0, 1.0) as f32);
    let current = st["transferring"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| {
            Some(Transfer {
                kind: if same_fs(t["srcFs"].as_str(), remote_fs) {
                    ChangeKind::Downloaded
                } else {
                    ChangeKind::Uploaded
                },
                path: t["name"].as_str()?.to_string(),
                fraction: t["percentage"]
                    .as_f64()
                    .map(|p| (p / 100.0).clamp(0.0, 1.0) as f32),
            })
        })
        .collect();
    (text, fraction, current)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The runtime of an account that synced `ago` before now.
    fn synced(ago: Duration) -> Runtime {
        Runtime {
            last_files: None,
            last_sync: Instant::now().checked_sub(ago),
            last_ok: true,
            new_folders: None,
            lock_released: false,
            job_lost: false,
            requested: false,
            downloaded: Vec::new(),
            list_times: HashMap::new(),
        }
    }

    /// Issue #31: "Sync now" on one account syncs that account first, and
    /// not the other accounts.
    #[test]
    fn a_sync_of_one_account_starts_before_the_other_accounts() {
        let interval = Duration::from_secs(600);
        let account = |id: &str| Account {
            id: id.into(),
            ..Account::default()
        };
        let accounts = vec![account("a"), account("b"), account("c")];
        let mut runtimes: HashMap<String, Runtime> = ["a", "b", "c"]
            .iter()
            .map(|id| (id.to_string(), synced(Duration::from_secs(60))))
            .collect();
        let next = |runtimes: &HashMap<String, Runtime>, again: &str| {
            next_due(&accounts, runtimes, interval, |id| id == again).map(|a| a.id.clone())
        };
        assert_eq!(next(&runtimes, ""), None);

        // "a" is due at the interval, but the user wants "c" now.
        runtimes.get_mut("a").unwrap().last_sync = None;
        let c = runtimes.get_mut("c").unwrap();
        c.last_sync = None;
        c.requested = true;
        assert_eq!(next(&runtimes, "").as_deref(), Some("c"));

        // An account that signs in again waits; the others go on.
        assert_eq!(next(&runtimes, "c").as_deref(), Some("a"));

        // Only "c" is due: "b" does not sync.
        runtimes.get_mut("a").unwrap().last_sync = Some(Instant::now());
        runtimes.get_mut("c").unwrap().requested = false;
        assert_eq!(next(&runtimes, "").as_deref(), Some("c"));
        runtimes.get_mut("c").unwrap().last_sync = Some(Instant::now());
        assert_eq!(next(&runtimes, ""), None);
    }

    #[test]
    fn only_a_new_onedrive_sign_in_continues_after_a_config_error() {
        assert!(may_find_drive_after_error("onedrive", false, false));
        // The user cancelled.
        assert!(!may_find_drive_after_error("onedrive", false, true));
        // A sign-in again keeps its drive (`signed_in_options`).
        assert!(!may_find_drive_after_error("onedrive", true, false));
        // Other providers.
        assert!(!may_find_drive_after_error("dropbox", false, false));
        assert!(!may_find_drive_after_error("kdrive", false, false));
    }

    #[test]
    fn a_sign_in_again_keeps_the_drive() {
        let old = json!({
            "type": "onedrive", "token": "old", "drive_id": "mine", "drive_type": "business",
        });
        let new = json!({
            "type": "onedrive", "token": "new", "drive_id": "first", "drive_type": "personal",
            "hostname": "new.example",
        });
        let mut options = signed_in_options(&old, &new);
        options.sort();
        let expected = [("hostname", "new.example"), ("token", "new")];
        assert_eq!(options, expected.map(|(k, v)| (k, v.to_string())));
        // A remote without a drive takes the one of rclone.
        let options = signed_in_options(&json!({ "token": "new" }), &new);
        assert!(options.contains(&("drive_id", "first".into())));
        assert!(signed_in_options(&old, &Value::Null).is_empty());
    }

    /// After a config error, the remote has a token but no drive. If
    /// DriveCraft then cannot read the drives, the sign-in must fail: it
    /// must not add an account that cannot sync.
    #[test]
    fn only_a_remote_with_a_drive_keeps_the_drive_of_rclone() {
        assert!(has_drive(
            &json!({ "token": "{}", "drive_id": "b!abc", "drive_type": "business" })
        ));
        assert!(!has_drive(&json!({ "token": "{}" })));
        assert!(!has_drive(&json!({ "token": "{}", "drive_id": "" })));
        assert!(!has_drive(&Value::Null));
    }

    /// A new, empty log file for one test, not the log of the user.
    #[cfg(unix)]
    fn test_log(name: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("drivecraft-test-{}-{name}.log", std::process::id()));
        let _ = fs::remove_file(&path);
        path
    }

    /// A shell that writes `script` to its stdout, as rclone does.
    #[cfg(unix)]
    fn fake_rclone(script: &str) -> std::process::Child {
        std::process::Command::new("sh")
            .args(["-c", script])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap()
    }

    /// Cancel stops the rclone of a sign-in in the browser at once, not
    /// after the time limit.
    #[cfg(unix)]
    #[test]
    fn a_stopped_sign_in_ends_its_process() {
        let child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let stop = AtomicBool::new(true);
        let start = Instant::now();
        let log = test_log("stopped");
        let result = wait_for_sign_in(child, SIGN_IN_TIMEOUT, &stop, &log);
        assert_eq!(result, Err("You stopped the sign-in.".into()));
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    /// A config error stops the sign-in at once: rclone repeats the failed
    /// step without end. The output has the shape of rclone 1.76: each try
    /// gets an answer with another request ID from the provider.
    #[cfg(unix)]
    #[test]
    fn a_config_error_ends_the_sign_in() {
        let child = fake_rclone(
            "i=0; while true; do i=$((i+1)); printf 'Failed to query available drives: \
             /me/drives: HTTP error 401 returned body: \"id %s\"\\nEnter the drive ID \
             manually instead\\n\\n' $i; sleep 1; done",
        );
        let log = test_log("loop");
        let start = Instant::now();
        let result = wait_for_sign_in(child, SIGN_IN_TIMEOUT, &AtomicBool::new(false), &log);
        let error = result.unwrap_err();
        assert!(
            error.starts_with(
                "rclone stopped at this error: \"Failed to query available drives: \
                 /me/drives: HTTP error 401\". "
            ),
            "{error}"
        );
        assert!(start.elapsed() < Duration::from_secs(5));

        // The log has the full error, after a line in the format of rclone.
        let text = fs::read_to_string(&log).unwrap();
        let (time, rest) = text.split_at(19);
        assert!(
            time.chars().enumerate().all(|(i, c)| match i {
                4 | 7 => c == '/',
                10 => c == ' ',
                13 | 16 => c == ':',
                _ => c.is_ascii_digit(),
            }),
            "{text}"
        );
        assert!(
            rest.starts_with(
                " ERROR : DriveCraft: the sign-in stopped at an rclone config error:\n"
            ),
            "{text}"
        );
        assert!(
            text.contains("Enter the drive ID manually instead"),
            "{text}"
        );
        let _ = fs::remove_file(&log);
    }

    /// An error that is not UTF-8 (for example a Latin-1 body from a
    /// proxy) does not stop the reader.
    #[cfg(unix)]
    #[test]
    fn a_config_error_that_is_not_utf8_ends_the_sign_in() {
        let child =
            fake_rclone("while true; do printf 'Failed: caf\\351 \\377\\n\\n'; sleep 1; done");
        let log = test_log("latin1");
        let start = Instant::now();
        let result = wait_for_sign_in(child, SIGN_IN_TIMEOUT, &AtomicBool::new(false), &log);
        let error = result.unwrap_err();
        assert!(
            error.starts_with("rclone stopped at this error: \"Failed: caf\u{fffd} \u{fffd}\". "),
            "{error}"
        );
        assert!(start.elapsed() < Duration::from_secs(5));
        let _ = fs::remove_file(&log);
    }

    /// rclone writes an error and then exits with a failure, before the
    /// next check. The UI and the log still get the error, also without
    /// the empty line after it.
    #[cfg(unix)]
    #[test]
    fn a_config_error_before_a_failed_exit_is_shown() {
        let mut child = fake_rclone("printf 'Failed to configure: boom'; exit 1");
        child.wait().unwrap();
        let log = test_log("exit");
        let result = wait_for_sign_in(child, SIGN_IN_TIMEOUT, &AtomicBool::new(false), &log);
        let error = result.unwrap_err();
        assert!(
            error.starts_with("rclone stopped at this error: \"Failed to configure: boom\". "),
            "{error}"
        );
        assert!(fs::read_to_string(&log).unwrap().contains("boom"));
        let _ = fs::remove_file(&log);
    }

    /// An error with no next step ends the rclone setup with success (for
    /// example "No Shared Drives found" of Google Drive). The sign-in
    /// succeeds, and the log keeps the message. rclone writes no empty line
    /// after such an error.
    #[cfg(unix)]
    #[test]
    fn a_config_error_before_a_successful_exit_is_not_fatal() {
        let mut child = fake_rclone("printf 'No Shared Drives found in your account\\n'");
        child.wait().unwrap();
        let log = test_log("notice");
        let result = wait_for_sign_in(child, SIGN_IN_TIMEOUT, &AtomicBool::new(false), &log);
        assert_eq!(result, Ok(()));
        let text = fs::read_to_string(&log).unwrap();
        assert!(
            text.contains(" NOTICE: DriveCraft: the sign-in finished after"),
            "{text}"
        );
        assert!(text.contains("No Shared Drives found"), "{text}");
        let _ = fs::remove_file(&log);
    }

    /// An error that does not come again, while rclone still runs, stops
    /// the sign-in after `CONFIG_ERROR_GRACE`.
    #[cfg(unix)]
    #[test]
    fn a_config_error_that_does_not_come_again_ends_the_sign_in() {
        let child = fake_rclone("printf 'Failed once\\n\\n'; exec sleep 60");
        let log = test_log("grace");
        let start = Instant::now();
        let result = wait_for_sign_in(child, SIGN_IN_TIMEOUT, &AtomicBool::new(false), &log);
        let error = result.unwrap_err();
        assert!(
            error.starts_with("rclone stopped at this error: \"Failed once\". "),
            "{error}"
        );
        assert!(start.elapsed() < Duration::from_secs(20));
        let _ = fs::remove_file(&log);
    }

    #[cfg(unix)]
    #[test]
    fn a_sign_in_without_errors_succeeds() {
        let child = fake_rclone("sleep 1");
        let log = test_log("success");
        assert_eq!(
            wait_for_sign_in(child, SIGN_IN_TIMEOUT, &AtomicBool::new(false), &log),
            Ok(())
        );
        assert!(!log.exists());
    }

    #[test]
    fn a_long_config_error_is_short_in_the_ui() {
        let error = format!("Failed: {}\nmore", "x".repeat(300));
        let short = short_error(&error);
        assert_eq!(short.chars().count(), 201);
        assert!(short.ends_with('…') && !short.contains("more"));
        assert_eq!(short_error("No drives found"), "No drives found");
        assert_eq!(
            short_error(
                "Failed to query available drives: /me/drives: HTTP error 401 (401 \
                 Unauthorized) returned body: \"{\\\"error\\\":{}}\"\nEnter the drive ID"
            ),
            "Failed to query available drives: /me/drives: HTTP error 401 (401 Unauthorized)"
        );
    }

    /// The shape of a real rclone 1.76 answer during a bisync.
    #[test]
    fn a_stale_lock_path_comes_from_the_bisync_error() {
        // An absolute path on each system, with a space in it.
        let lock = std::env::temp_dir()
            .join("bisync")
            .join("Users_me_DriveCraft_iCloud Drive..iclouddrive_.lck");
        let error = format!(
            "prior lock file found: {} \nTip: this indicates",
            lock.display()
        );
        assert_eq!(stale_lock_path(&error), Some(lock));
        assert_eq!(
            stale_lock_path("prior lock file found: /etc/passwd\n"),
            None
        );
        assert_eq!(stale_lock_path("bisync aborted"), None);
        assert!(
            transfer_limit_hint("failed to write chunk: Http Status: 509 Bandwidth Limit Exceeded")
                .is_some()
        );
        assert!(transfer_limit_hint("HTTP error 500").is_none());
        assert!(process_runs(std::process::id()) || cfg!(windows));
    }

    #[test]
    fn live_transfers_reads_direction_errors_and_skips_seen_entries() {
        let v = json!({ "transferred": [
            { "name": "Docs/a.pdf", "error": "", "checked": false, "group": "job/6",
              "started_at": "2026-11-18T23:08:42Z", "srcFs": "onedrive:",
              "dstFs": "/Users/demo/DriveCraft/OneDrive", "what": "transferring" },
            { "name": "notes.md", "error": "", "checked": false, "group": "job/6",
              "started_at": "2026-11-18T23:08:43Z", "srcFs": "/Users/demo/DriveCraft/OneDrive",
              "dstFs": "onedrive:", "what": "transferring" },
            { "name": "bad.exe", "checked": false, "group": "job/6",
              "started_at": "2026-11-18T23:08:44Z", "srcFs": "onedrive:",
              "error": "failed to open source object: {\"code\":\"malwareDetected\"}" },
            { "name": "same.txt", "error": "", "checked": true, "group": "job/6",
              "started_at": "2026-11-18T23:08:45Z" },
            // A comparison that reads the file (no hash): no destination.
            { "name": "Readme.md", "error": "", "checked": false, "group": "job/6",
              "started_at": "2026-11-18T23:08:46Z", "srcFs": "onedrive:",
              "what": "transferring" },
            { "name": "Readme.md", "error": "", "checked": false, "group": "job/6",
              "started_at": "2026-11-18T23:08:46Z", "srcFs": "onedrive:", "dstFs": "",
              "what": "transferring" },
            // The conflict names of bisync: a move on one side, with the
            // old name (tested with v1.76.0).
            { "name": "plan.docx", "error": "", "checked": false, "group": "job/6",
              "started_at": "2026-11-18T23:08:47Z", "srcFs": "/Users/demo/DriveCraft/OneDrive",
              "dstFs": "/Users/demo/DriveCraft/OneDrive", "what": "transferring" },
            { "name": "budget.xlsx", "error": "", "checked": false, "group": "job/6",
              "started_at": "2026-11-18T23:08:48Z", "srcFs": "onedrive:",
              "dstFs": "onedrive:", "what": "transferring" }
        ]});
        let mut seen = HashSet::new();
        let live = live_transfers(&v, "onedrive:", &mut seen);
        assert_eq!(
            live.changes,
            vec![
                FileChange {
                    kind: ChangeKind::Downloaded,
                    path: "Docs/a.pdf".into()
                },
                FileChange {
                    kind: ChangeKind::Uploaded,
                    path: "notes.md".into()
                },
            ]
        );
        assert_eq!(live.errors.len(), 1);
        assert!(is_blocked_error(&live.errors[0].1));
        assert!(!is_blocked_error("HTTP error 500"));
        assert!(is_package_error(
            "corrupted on transfer: sizes differ src() 906126 vs dst(Local file system at /x) 493140"
        ));
        assert!(!is_package_error("HTTP error 500"));
        // The next poll returns the same entries: nothing is new.
        assert_eq!(
            live_transfers(&v, "onedrive:", &mut seen),
            LiveTransfers::default()
        );
    }

    #[test]
    fn a_bucket_remote_matches_without_its_slash() {
        // rclone v1.76.0 names "s3:bucket/folder/" as "s3:bucket/folder".
        assert!(same_fs(
            Some("s3:dc-bucket/DriveCraft"),
            "s3:dc-bucket/DriveCraft/"
        ));
        assert!(same_fs(Some("onedrive:"), "onedrive:"));
        assert!(!same_fs(
            Some("/Users/demo/DriveCraft/S3"),
            "s3:dc-bucket/DriveCraft/"
        ));
        assert!(!same_fs(None, "onedrive:"));
    }

    #[test]
    fn the_cause_of_an_aborted_bisync_is_in_its_output() {
        // The job status of rclone v1.76.0 after the key was disabled.
        let status = json!({
            "error": "bisync aborted",
            "output": { "output": "2026/12/02 10:48:43 INFO  : Bisyncing\n\
                2026/12/02 10:48:43 ERROR : Bisync critical error: operation error S3: \
                ListObjects, https response error StatusCode: 403, api error \
                InvalidAccessKeyId: Your account is disabled\n\
                2026/12/02 10:48:43 ERROR : Bisync aborted. Must run --resync to recover.\n" }
        });
        let cause = critical_error(&status).unwrap();
        assert!(expired(cause), "{cause}");
        assert_eq!(critical_error(&json!({ "error": "bisync aborted" })), None);
    }

    #[test]
    fn the_koofr_list_has_only_blocked_types_in_the_synced_folders() {
        let a = Account {
            pinned: ["Docs [1]".to_string()].into(),
            online_only: ["Web".to_string()].into(),
            no_download: ["Docs [1]/new.XYZ".to_string()].into(),
            ..Account::default()
        };
        let rules = no_download_list_rules(&a, &[], &["/Web/old/**".to_string()]);
        assert_eq!(rules.first().unwrap(), "- /Web/old/**");
        assert_eq!(rules.last().unwrap(), "- **");
        let has = |start: &str| {
            rules
                .iter()
                .any(|r| r.starts_with(start) && r.contains("html") && r.contains("xyz"))
        };
        assert!(has("+ /*.{"));
        assert!(has("+ /Docs \\[1\\]/**.{"));
        assert!(has("+ /Web/**.{"));
        assert!(rules.contains(&"+ /Docs \\[1\\]/new.XYZ".to_string()));
    }

    #[test]
    fn a_type_that_koofr_refused_stays_in_the_list() {
        let key = |id: &str, path: &str| (id.to_string(), koofr::type_key(path));
        let refused = HashMap::from([
            (key("koofr", "Docs/tool.ZZZ"), true),
            (key("koofr", "Docs/works.bin"), false),
            (key("koofr", "makefile"), true),
            (key("koofr2", "other.yyy"), true),
        ]);
        let learned = learned_types(&refused, "koofr");
        assert_eq!(learned, ["zzz"]);
        // No skipped file has the type any more.
        let a = Account {
            pinned: ["Docs".to_string()].into(),
            ..Account::default()
        };
        let rules = no_download_list_rules(&a, &learned, &[]);
        for start in ["+ /*.{", "+ /Docs/**.{"] {
            assert!(
                rules
                    .iter()
                    .any(|r| r.starts_with(start) && r.contains("zzz")),
                "{rules:?}"
            );
        }
    }

    #[test]
    fn the_personal_vault_is_found_in_the_output() {
        // The output of rclone v1.76.0 in issue #26 (the first resync).
        let output = |folder: &str| {
            json!({ "error": "bisync aborted", "output": { "output": format!(
                "2026/12/01 09:12:03 INFO  : Bisyncing\n\
                 2026/12/01 09:12:04 ERROR : {folder}: error reading source directory: \
                 couldn't list files: invalidRequest: invalidResourceId: ObjectHandle is Invalid\n\
                 2026/12/01 09:12:04 ERROR : Bisync critical error: couldn't list files: \
                 invalidRequest: invalidResourceId: ObjectHandle is Invalid\n\
                 2026/12/01 09:12:04 ERROR : Bisync aborted. Must run --resync to recover.\n"
            ) } })
        };
        assert_eq!(
            unreadable_folder(&output("Personal Vault")).as_deref(),
            Some("Personal Vault")
        );
        // The name depends on the language of the account.
        assert_eq!(
            unreadable_folder(&output("Cofre Pessoal")).as_deref(),
            Some("Cofre Pessoal")
        );
        // The form of `rclone lsf` and of a normal sync.
        let listing = json!({ "output": { "output": "ERROR : Personal Vault: error listing: \
            couldn't list files: invalidRequest: invalidResourceId: ObjectHandle is Invalid" } });
        assert_eq!(
            unreadable_folder(&listing).as_deref(),
            Some("Personal Vault")
        );
        // A folder in a folder: the user decides about its parent.
        assert_eq!(unreadable_folder(&output("Docs/Vault")), None);
        // Other errors.
        assert_eq!(
            unreadable_folder(&json!({ "error": "bisync aborted" })),
            None
        );
        let other = json!({ "output": { "output": "ERROR : Docs: error reading source \
            directory: couldn't list files: accessDenied: Access denied" } });
        assert_eq!(unreadable_folder(&other), None);
    }

    #[test]
    fn a_version_is_the_same_in_another_time_zone() {
        let version = |size, time: &str| (size, time.to_string());
        let rome = version(3, "2026-12-22T11:44:02+01:00");
        assert!(same_version(
            &rome,
            &version(3, "2026-12-22T05:44:02-05:00")
        ));
        assert!(!same_version(
            &rome,
            &version(3, "2026-12-22T11:44:02-05:00")
        ));
        assert!(!same_version(
            &rome,
            &version(4, "2026-12-22T11:44:02+01:00")
        ));
        assert!(!same_version(&version(3, ""), &version(3, "")), "no time");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_place_of_a_folder_on_demand_is_found() {
        let dir = std::env::temp_dir().join("drivecraft-ondemand-link-test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("Photos/2019")).unwrap();
        fs::create_dir_all(dir.join("Docs")).unwrap();
        fs::create_dir_all(dir.join("elsewhere")).unwrap();
        let a = Account {
            local_dir: dir.clone(),
            online_only: ["Photos".to_string()].into(),
            ..Account::default()
        };
        let last = ["Photos/2019/a.jpg", "Docs/b.txt"].map(String::from).into();
        let link = |path: &str| {
            fs::remove_dir(dir.join(path)).unwrap();
            std::os::unix::fs::symlink(dir.join("elsewhere"), dir.join(path)).unwrap();
        };
        link("Docs");
        assert_eq!(link_in_ondemand(&a, &last), None, "not on demand");
        link("Photos/2019");
        assert_eq!(link_in_ondemand(&a, &last), Some("Photos/2019".into()));
        fs::remove_file(dir.join("Photos/2019")).unwrap();
        link("Photos");
        assert_eq!(link_in_ondemand(&a, &last), Some("Photos".into()));
        let _ = fs::remove_dir_all(&dir);
    }
}
