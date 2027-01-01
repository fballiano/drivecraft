//! User settings and the selective sync rules.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};
use cap_std::ambient_authority;
use cap_std::fs::Dir;

use crate::i18n::{t, tf};
use crate::ondemand::FileChanges;
use serde::{Deserialize, Serialize};

/// The age of a temporary file of `craft_atomic` that a crash left in the
/// settings folder. No write takes so long.
const STALE_TEMP_FILE: std::time::Duration = std::time::Duration::from_secs(3600);

/// The app-wide settings, and the accounts.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// An rclone binary to use instead of the bundled one, for tests only.
    /// Empty means the bundled binary.
    pub rclone_path: String,
    pub sync_interval_minutes: u64,
    /// Download files that the provider blocks as infected with a virus
    /// (OneDrive `av_override`, Google Drive `acknowledge_abuse`).
    pub download_blocked_files: bool,
    /// Starts DriveCraft when the user signs in to the computer. The app
    /// registers itself only while at least one account exists. Settings
    /// from an older version get the default, true.
    pub start_at_login: bool,
    /// Asks GitHub once a day for a new version, when no package manager
    /// updates DriveCraft (`update::wanted`). On by default.
    pub check_updates: bool,
    /// The parent folder of the folders of new accounts (issue #41), for
    /// example on a second disk. None means `~/DriveCraft`. A change does
    /// not move the folders of the accounts that exist.
    pub accounts_folder: Option<PathBuf>,
    /// The highest upload speed in KiB for each second, for all accounts
    /// together: one rclone does all transfers. 0 is no limit.
    pub upload_limit_kib: u64,
    /// The highest download speed, as `upload_limit_kib`.
    pub download_limit_kib: u64,
    /// The accounts, in the order of the sidebar.
    pub accounts: Vec<Account>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            rclone_path: String::new(),
            sync_interval_minutes: 10,
            download_blocked_files: false,
            start_at_login: true,
            check_updates: true,
            accounts_folder: None,
            upload_limit_kib: 0,
            download_limit_kib: 0,
            accounts: Vec::new(),
        }
    }
}

/// The highest value of a speed limit (1000 MB/s).
pub const MAX_SPEED_LIMIT_KIB: u64 = 1000 * 1024;

impl Settings {
    /// The speed limits in the format of rclone (`--bwlimit`, and the `rate`
    /// of `core/bwlimit`): "upload:download".
    pub fn speed_limit(&self) -> String {
        let rate = |kib: u64| match kib.min(MAX_SPEED_LIMIT_KIB) {
            0 => "off".to_string(),
            kib => format!("{kib}Ki"),
        };
        format!(
            "{}:{}",
            rate(self.upload_limit_kib),
            rate(self.download_limit_kib)
        )
    }
}

/// One cloud account with its own local folder and folder selection.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Account {
    /// The rclone remote, without the colon. It never changes, and it names
    /// the files of the account in the settings folder.
    pub id: String,
    /// The name that the user sees, for example "Personal".
    pub name: String,
    /// The rclone backend, for example "onedrive".
    pub provider: String,
    /// The folder of the remote that syncs: for S3, the bucket and an
    /// optional folder in it ("bucket/folder"), and for SMB, the share in the
    /// same way ("share/folder"). Empty for the root of the remote. It never
    /// changes, also not at a sign-in again: a different path makes bisync see
    /// different files and delete the local copies.
    pub remote_path: String,
    /// The local folder. It holds real copies of the synced folders and of
    /// the files in the root of the account.
    pub local_dir: PathBuf,
    /// The folders that sync to this computer, as paths from the root.
    pub pinned: BTreeSet<String>,
    /// The folders that are "Online only" (`ondemand`): they are in the sync
    /// like `pinned`, but a file is on this computer only after the user
    /// opens its placeholder. The placeholders and their rules are in
    /// `ondemand-<id>.json`. A folder that is Online only goes off through
    /// `pending_unpin`, as a pinned folder.
    pub online_only: BTreeSet<String>,
    /// True when the files in the root of the account are on demand, as the
    /// files of an Online only folder. The folders in the root keep their
    /// own state. False: the files in the root sync (the default). The root
    /// has no "off": its files are always in the sync.
    pub root_on_demand: bool,
    /// Files and folders in Online only folders whose local copies the next
    /// sync removes ("Free up space"): after a normal sync, only a file that
    /// is the same as online becomes a placeholder (`Engine::free_up`).
    pub pending_free: BTreeSet<String>,
    /// Placeholders and files on demand that the user deleted, and whose online delete waits
    /// for the answer of the user (`Command::ConfirmDeletes`): too many at
    /// once, a folder, or a provider without an online trash. Until then,
    /// they stay online, and their rules stay.
    pub pending_deletes: BTreeSet<String>,
    /// Changes that the next sync applies.
    pub pending_pin: BTreeSet<String>,
    pub pending_unpin: BTreeSet<String>,
    /// Top-level local folders that the user keeps only on this computer.
    /// They do not sync, and DriveCraft does not ask about them again.
    pub local_only: BTreeSet<String>,
    /// True when the next bisync must use --resync.
    pub needs_resync: bool,
    /// Files on demand that wait for the answer of the user
    /// (`Command::ConfirmChanges`): more than half of the files on this
    /// computer, and more than 20, were changed or deleted at the same time.
    /// Until then, neither version changes. The other files sync.
    pub pending_changes: BTreeSet<String>,
    /// The changes in the folders that are on, when bisync stopped because
    /// most files changed or were deleted (`Engine::may_force`). The
    /// account does not sync until the user answers (`Command::SyncStopped`),
    /// or until a sync works again, for example with the files back.
    pub stopped_changes: BTreeMap<String, FileChanges>,
    /// The `stopped_changes` that the user wants to sync, until a sync with
    /// them is complete.
    pub approved_changes: BTreeMap<String, FileChanges>,
    /// True after a sign-in, until the user confirms the folder selection.
    /// DriveCraft does not sync before that, so it downloads only the
    /// folders that the user wants.
    pub awaiting_selection: bool,
    /// The files that the provider blocked. While the app-wide switch
    /// `download_blocked_files` is off, the filter rules exclude them, so a
    /// sync does not stop at them again.
    pub blocked_files: BTreeSet<String>,
    /// The files that cannot sync at all, and that the filter rules always
    /// exclude: macOS packages in iCloud Drive (for example GarageBand or
    /// Logic projects). iCloud lists a package as one file, but gives only
    /// an archive of another size, so each sync would stop at it.
    pub skipped_files: BTreeSet<String>,
    /// The online files that Koofr does not let apps download
    /// (`koofr::is_blocked`), and that the last sync skipped because it
    /// needed that download. Uploads and deletes work, so the engine makes
    /// this list again before each sync (`plan_no_download`). Its rules go in
    /// `_filter`, not in the filter file: a change needs no resync.
    pub no_download: BTreeSet<String>,
    /// The online files and folders (with a slash at the end) that this
    /// computer cannot have, because another one has the same name in another
    /// letter case (`a.txt` and `A.txt`). They do not sync
    /// (`Engine::find_same_names`).
    pub same_names: BTreeSet<String>,
    /// The top-level folders that the provider does not let rclone read,
    /// for example the Personal Vault of OneDrive (issue #26). Each sync
    /// stopped at them. DriveCraft switched them off; the folder list shows
    /// them as off, and the user can switch them on again to try once more
    /// (`set_keep`). Their name depends on the language of the account, so
    /// DriveCraft finds them from an error (`unreadable_folder`). The names
    /// are in the NFC form.
    pub unreadable: BTreeSet<String>,
    /// True when the provider ended the sign-in, for example after a
    /// password change or after 30 days for iCloud. DriveCraft does not
    /// sync the account until the user signs in again.
    pub needs_sign_in: bool,
    /// The user name at the provider, for a provider where a sign-in again
    /// with a key of a different user is possible (pixeldrain). A sign-in
    /// again must give the same user: a different user has different files,
    /// and bisync would delete the local copies or upload them to the wrong
    /// account. For Koofr, it is the email, and for SMB, the user name: a
    /// sign-in again changes only the password. Empty for the other providers.
    pub remote_user: String,
    /// The files that changed on this computer and online, whose versions
    /// all stay until the user chooses one (`Command::ResolveConflict`).
    /// `prune_conflicts` removes a conflict when fewer than two versions
    /// are on this computer.
    pub conflicts: Vec<crate::conflicts::Conflict>,
}

impl Default for Account {
    fn default() -> Self {
        let home = crate::base_dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        Account {
            id: String::new(),
            name: String::new(),
            provider: "onedrive".into(),
            remote_path: String::new(),
            local_dir: accounts_root(&home).join("OneDrive"),
            pinned: BTreeSet::new(),
            online_only: BTreeSet::new(),
            root_on_demand: false,
            pending_free: BTreeSet::new(),
            pending_deletes: BTreeSet::new(),
            pending_pin: BTreeSet::new(),
            pending_unpin: BTreeSet::new(),
            local_only: BTreeSet::new(),
            needs_resync: true,
            pending_changes: BTreeSet::new(),
            stopped_changes: BTreeMap::new(),
            approved_changes: BTreeMap::new(),
            awaiting_selection: false,
            blocked_files: BTreeSet::new(),
            skipped_files: BTreeSet::new(),
            no_download: BTreeSet::new(),
            same_names: BTreeSet::new(),
            unreadable: BTreeSet::new(),
            needs_sign_in: false,
            remote_user: String::new(),
            conflicts: Vec::new(),
        }
    }
}

/// The settings before more accounts: the one account was at the top level.
#[derive(Deserialize, Default)]
#[serde(default)]
struct OneAccountSettings {
    remote: Option<String>,
    local_dir: Option<PathBuf>,
    pinned: BTreeSet<String>,
    pending_pin: BTreeSet<String>,
    pending_unpin: BTreeSet<String>,
    local_only: BTreeSet<String>,
    needs_resync: Option<bool>,
    awaiting_selection: bool,
    blocked_files: BTreeSet<String>,
}

/// The parent folder of the account folders: `~/DriveCraft`. No other
/// client uses this name, so the default folders never collide with
/// them. Each account gets its own folder in it, for example
/// `~/DriveCraft/OneDrive`. The parent folder itself does not sync.
pub fn accounts_root(home: &Path) -> PathBuf {
    home.join("DriveCraft")
}

/// The folder for a new account: `<root>/<name>`, where `root` is
/// `Settings::accounts_root`. If that folder is in use (on disk or by an
/// account), the name gets a number: "Work 2".
pub fn new_account_dir(root: &Path, name: &str, taken: &[PathBuf]) -> PathBuf {
    (1..)
        .map(|n| match n {
            1 => root.join(name),
            n => root.join(format!("{name} {n}")),
        })
        .find(|dir| !taken.contains(dir) && fs::symlink_metadata(dir).is_err())
        .expect("an unused folder name exists")
}

/// Refuses a parent folder for new accounts (`Settings::accounts_folder`)
/// that is not a folder, or that is in a folder where an account folder
/// must not be: in macOS CloudStorage, in the settings or data folder of
/// DriveCraft, in the folder of a different cloud app, or in the folder of
/// an account (`account_dirs`). The home folder and the root of a disk are
/// correct: the account folders are inside them.
pub fn check_accounts_folder(dir: &Path, home: &Path, account_dirs: &[PathBuf]) -> Result<()> {
    check_accounts_folder_with(
        dir,
        home,
        &crate::other_clients::folders(home),
        account_dirs,
    )
}

/// `check_accounts_folder` with the folders of other clients as a parameter.
fn check_accounts_folder_with(
    dir: &Path,
    home: &Path,
    other_clients: &[PathBuf],
    account_dirs: &[PathBuf],
) -> Result<()> {
    if !dir.is_absolute() {
        bail!(t("Select a full folder path."));
    }
    if !dir.is_dir() {
        bail!(tf(
            "{folder} does not exist. Connect its disk, or select a different folder for new \
             accounts in Settings.",
            &[("folder", &dir.display().to_string())]
        ));
    }
    let real = resolve(dir);
    if real.starts_with(resolve(home).join("Library/CloudStorage")) {
        bail!(tf(
            "{folder} belongs to a different cloud app (macOS CloudStorage). Select a different folder.",
            &[("folder", &dir.display().to_string())]
        ));
    }
    if real.starts_with(resolve(&Settings::dir()))
        || real.starts_with(resolve(&Settings::data_dir()))
    {
        bail!(t("Select a folder outside the DriveCraft settings folder."));
    }
    for other in other_clients {
        if real.starts_with(resolve(other)) {
            bail!(tf(
                "A different cloud app syncs {folder}. Two apps must not sync the same folder. \
                 Select a different folder, or sign out of the other app first.",
                &[("folder", &other.display().to_string())]
            ));
        }
    }
    for account in account_dirs {
        if real.starts_with(resolve(account)) {
            bail!(tf(
                "An account syncs {folder}. Select a folder that is not in the folder of an account.",
                &[("folder", &account.display().to_string())]
            ));
        }
    }
    Ok(())
}

/// Refuses local folders that must not hold a synced copy. `other_accounts`
/// are the folders of the other DriveCraft accounts.
pub fn check_local_dir(dir: &Path, home: &Path, other_accounts: &[PathBuf]) -> Result<()> {
    // `folders` has the folder of the Koofr app only when it exists.
    let real = resolve(dir);
    for other in crate::other_clients::koofr_folders(home) {
        if real.starts_with(resolve(&other)) {
            bail!(tf(
                "A different cloud app syncs {folder}. Two apps must not sync the same folder. \
                 Select a different folder, or sign out of the other app first.",
                &[("folder", &other.display().to_string())]
            ));
        }
    }
    check_local_dir_with(
        dir,
        home,
        &crate::other_clients::folders(home),
        other_accounts,
    )
}

/// `check_local_dir` with the folders of other clients as a parameter.
fn check_local_dir_with(
    dir: &Path,
    home: &Path,
    other_clients: &[PathBuf],
    other_accounts: &[PathBuf],
) -> Result<()> {
    if !dir.is_absolute() {
        bail!(t("Select a full folder path."));
    }
    let real = resolve(dir);
    let real_home = resolve(home);
    if real.parent().is_none() || real == real_home {
        bail!(tf(
            "Select a folder inside your home folder, not {folder}.",
            &[("folder", &dir.display().to_string())]
        ));
    }
    if real == resolve(&accounts_root(home)) {
        bail!(tf(
            "{folder} holds one folder for each account. Select a folder inside it, for example {example}.",
            &[
                ("folder", &dir.display().to_string()),
                (
                    "example",
                    &accounts_root(home).join("OneDrive").display().to_string()
                ),
            ]
        ));
    }
    if real.starts_with(real_home.join("Library/CloudStorage")) {
        bail!(tf(
            "{folder} belongs to a different cloud app (macOS CloudStorage). Select a different folder.",
            &[("folder", &dir.display().to_string())]
        ));
    }
    if real.starts_with(resolve(&Settings::dir()))
        || real.starts_with(resolve(&Settings::data_dir()))
    {
        bail!(t("Select a folder outside the DriveCraft settings folder."));
    }
    for other in other_clients {
        let other_real = resolve(other);
        if real.starts_with(&other_real) || other_real.starts_with(&real) {
            bail!(tf(
                "A different cloud app syncs {folder}. Two apps must not sync the same folder. \
                 Select a different folder, or sign out of the other app first.",
                &[("folder", &other.display().to_string())]
            ));
        }
    }
    for other in other_accounts {
        let other_real = resolve(other);
        if real.starts_with(&other_real) || other_real.starts_with(&real) {
            bail!(tf(
                "A different account syncs {folder}. Each account needs a folder of its own, \
                 and one folder must not be inside the other.",
                &[("folder", &other.display().to_string())]
            ));
        }
    }
    Ok(())
}

/// The real path, with symbolic links resolved, also if the end of the
/// path does not exist yet.
fn resolve(path: &Path) -> PathBuf {
    let mut existing = path.to_path_buf();
    let mut rest = Vec::new();
    while fs::symlink_metadata(&existing).is_err() {
        match (existing.file_name(), existing.parent()) {
            (Some(name), Some(parent)) => {
                rest.push(name.to_os_string());
                existing = parent.to_path_buf();
            }
            _ => break,
        }
    }
    let mut real = fs::canonicalize(&existing).unwrap_or(existing);
    for name in rest.into_iter().rev() {
        real.push(name);
    }
    real.components()
        .filter(|c| !matches!(c, Component::CurDir))
        .collect()
}

/// How the UI shows the sync switch of one folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeepState {
    NotKept,
    Kept,
    /// A parent folder syncs, so this folder syncs too.
    Inherited,
    /// The user changed the switch. The next sync applies the change.
    Pending {
        keep: bool,
    },
    /// The folder is Online only (`Account::online_only`): its files are
    /// placeholders until the user opens them. `inherited` is true for a
    /// folder in an Online only folder.
    OnlineOnly {
        inherited: bool,
    },
}

impl KeepState {
    pub fn is_on(self) -> bool {
        matches!(
            self,
            KeepState::Kept | KeepState::Inherited | KeepState::Pending { keep: true }
        )
    }
}

/// The rclone remote of an account (`Account::remote_fs`).
pub fn remote_fs(id: &str, remote_path: &str) -> String {
    match remote_path {
        "" => format!("{id}:"),
        path => format!("{id}:{path}/"),
    }
}

/// Creates `dir` (the settings folder) that only the current user can open.
/// It also corrects an existing folder from an older version. The folder
/// holds the rclone file, the log, and the lists of the synced files.
pub fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if fs::metadata(dir)?.permissions().mode() & 0o777 != 0o700 {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

impl Settings {
    pub fn dir() -> PathBuf {
        crate::base_dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("drivecraft")
    }

    /// The local data folder of DriveCraft. On Windows it is in
    /// `%LOCALAPPDATA%`, not in `%APPDATA%` with the settings: a roaming
    /// profile copies `%APPDATA%` to other computers, and the data holds
    /// large file lists with local paths. On macOS it is `Settings::dir`.
    pub fn data_dir() -> PathBuf {
        crate::base_dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("drivecraft")
    }

    /// The cache folder of DriveCraft's rclone (`--cache-dir`), so that no
    /// rclone cache of DriveCraft is outside its own folders.
    pub fn rclone_cache_dir() -> PathBuf {
        Self::data_dir().join("rclone")
    }

    /// The folder of the bisync files: the file lists of each account
    /// (`listings.rs`). Each bisync call gives it as `workdir`.
    pub fn bisync_dir() -> PathBuf {
        Self::rclone_cache_dir().join("bisync")
    }

    fn file() -> PathBuf {
        Self::dir().join("settings.toml")
    }

    /// The filter rules of one account.
    pub fn filters_file(account: &str) -> PathBuf {
        Self::dir().join(format!("filters-{account}.txt"))
    }

    pub fn session_file() -> PathBuf {
        Self::dir().join("rclone-session.json")
    }

    /// The list of the synced local files of one account after its last sync.
    pub fn snapshot_file(account: &str) -> PathBuf {
        Self::dir().join(format!("snapshot-{account}.json"))
    }

    /// The rclone configuration file of DriveCraft. It holds the accounts.
    /// DriveCraft does not use the default file of the user's own rclone.
    pub fn rclone_config_file() -> PathBuf {
        Self::dir().join("rclone.conf")
    }

    /// The rclone configuration file of a sign-in again in the browser. It
    /// exists only during the sign-in, so that rclone cannot change the
    /// drive of the account in `rclone_config_file`.
    pub fn sign_in_config_file() -> PathBuf {
        Self::dir().join("sign-in.conf")
    }

    pub fn log_file() -> PathBuf {
        Self::dir().join("rclone.log")
    }

    /// Loads the settings. Settings from before more accounts become one
    /// account, and the files of that account get their new names.
    pub fn load() -> Result<Settings> {
        let path = Self::file();
        if !path.exists() {
            return Ok(Settings::default());
        }
        // A crash during a write leaves the temporary file of craft_atomic.
        // The age limit keeps the file of a write that runs now.
        let _ = craft_atomic::sweep_temp_files(&Self::dir(), STALE_TEMP_FILE);
        let text = fs::read_to_string(&path)?;
        let (settings, migrated) = Self::parse(&text).with_context(|| {
            tf(
                "cannot read {file}",
                &[("file", &path.display().to_string())],
            )
        })?;
        if let Some(id) = migrated {
            rename_one_account_files(&Self::dir(), &id);
            settings.save()?;
        }
        Ok(settings)
    }

    /// Parses settings.toml. Returns the id of the account that it made from
    /// settings with one account at the top level, if any.
    fn parse(text: &str) -> Result<(Settings, Option<String>)> {
        let mut settings: Settings = toml::from_str(text)?;
        if !settings.accounts.is_empty() {
            return Ok((settings, None));
        }
        let old: OneAccountSettings = toml::from_str(text)?;
        let Some(id) = old.remote else {
            return Ok((settings, None));
        };
        let mut account = Account {
            id: id.clone(),
            name: "OneDrive".into(),
            provider: "onedrive".into(),
            pinned: old.pinned,
            pending_pin: old.pending_pin,
            pending_unpin: old.pending_unpin,
            local_only: old.local_only,
            needs_resync: old.needs_resync.unwrap_or(true),
            awaiting_selection: old.awaiting_selection,
            blocked_files: old.blocked_files,
            ..Account::default()
        };
        if let Some(dir) = old.local_dir {
            account.local_dir = dir;
        }
        settings.accounts.push(account);
        Ok((settings, Some(id)))
    }

    pub fn account(&self, id: &str) -> Option<&Account> {
        self.accounts.iter().find(|a| a.id == id)
    }

    pub fn account_mut(&mut self, id: &str) -> Option<&mut Account> {
        self.accounts.iter_mut().find(|a| a.id == id)
    }

    /// The local folders of all accounts except `id`.
    /// The parent folder of the folders of new accounts: the folder that
    /// the user selected (`accounts_folder`), else `~/DriveCraft`.
    pub fn accounts_root(&self, home: &Path) -> PathBuf {
        self.accounts_folder
            .clone()
            .unwrap_or_else(|| accounts_root(home))
    }

    /// Refuses the folder that the user selected for new accounts as the
    /// folder of an account: it holds the folders of the new accounts, as
    /// `~/DriveCraft` does (which `check_local_dir` refuses).
    pub fn check_not_accounts_folder(&self, dir: &Path) -> Result<()> {
        if let Some(root) = &self.accounts_folder
            && resolve(dir) == resolve(root)
        {
            bail!(tf(
                "{folder} holds one folder for each account. Select a folder inside it, for example {example}.",
                &[
                    ("folder", &dir.display().to_string()),
                    ("example", &root.join("OneDrive").display().to_string()),
                ]
            ));
        }
        Ok(())
    }

    pub fn other_account_dirs(&self, id: &str) -> Vec<PathBuf> {
        self.accounts
            .iter()
            .filter(|a| a.id != id)
            .map(|a| a.local_dir.clone())
            .collect()
    }

    /// Writes settings.toml with `craft_atomic`: a crash or a power loss
    /// leaves the old file or the new one, never an empty file (an empty file
    /// loses all the accounts).
    pub fn save(&self) -> Result<()> {
        create_private_dir(&Self::dir())?;
        craft_atomic::WriteOptions::default()
            .with_new_file_permissions(craft_atomic::NewFilePermissions::Private)
            .atomic_write(&Self::file(), toml::to_string_pretty(self)?.as_bytes())?;
        Ok(())
    }
}

impl Account {
    /// The rclone path of the account root, for example "onedrive:".
    /// The remote for rclone, for example "onedrive:" or
    /// "s3:bucket/folder/" (`remote_path`). A path ends with a slash: then
    /// rclone does not first check if the path is a file. With S3, that
    /// check turns the error of a revoked key into "is a file not a
    /// directory", and DriveCraft cannot ask for a new sign-in.
    pub fn remote_fs(&self) -> String {
        remote_fs(&self.id, &self.remote_path)
    }

    pub fn keep_state(&self, path: &str) -> KeepState {
        let parent_kept = self
            .pinned
            .iter()
            .filter(|p| !self.pending_unpin.contains(*p))
            .chain(self.pending_pin.iter())
            .any(|p| is_strictly_under(path, p));
        let parent_online_only = self
            .online_only
            .iter()
            .filter(|p| !self.pending_unpin.contains(*p))
            .any(|p| is_strictly_under(path, p));
        if parent_kept {
            KeepState::Inherited
        } else if parent_online_only {
            KeepState::OnlineOnly { inherited: true }
        } else if self.pending_unpin.contains(path) {
            KeepState::Pending { keep: false }
        } else if self.pending_pin.contains(path) {
            KeepState::Pending { keep: true }
        } else if self.pinned.contains(path) {
            KeepState::Kept
        } else if self.online_only.contains(path) {
            KeepState::OnlineOnly { inherited: false }
        } else {
            KeepState::NotKept
        }
    }

    /// Makes a folder Online only.
    ///
    /// - A folder that is off: its files stay online, so no sync is necessary
    ///   before. The new filter rule makes the next sync a resync, which
    ///   deletes nothing.
    /// - A folder that syncs (pinned): the filter rules stay the same, and
    ///   the next sync frees the space of its files (`pending_free`).
    ///
    /// Returns false for another state, or when a folder in it syncs (its new
    /// files would get placeholders): then nothing changes.
    pub fn set_online_only(&mut self, path: &str) -> bool {
        if !self.can_be_online_only(path) {
            return false;
        }
        let state = self.keep_state(path);
        self.unreadable.remove(&nfc(path));
        self.local_only.remove(path);
        // An Online only folder in it is part of this one now.
        self.online_only.retain(|p| !is_strictly_under(p, path));
        self.pending_unpin.retain(|p| !is_strictly_under(p, path));
        self.online_only.insert(path.to_string());
        if state == KeepState::Kept {
            self.pinned.remove(path);
            self.pending_free.insert(path.to_string());
        }
        true
    }

    /// True when `path` can become an Online only folder: it is off or
    /// syncs, no change waits for the next sync, a parent does not decide
    /// its state, and no folder in it syncs.
    pub fn can_be_online_only(&self, path: &str) -> bool {
        let below = |p: &String| is_strictly_under(p, path);
        is_safe_relative(path)
            && matches!(self.keep_state(path), KeepState::NotKept | KeepState::Kept)
            && !self.pinned.iter().chain(&self.pending_pin).any(below)
    }

    /// True when "Free up space" of `path` waits for the next sync.
    pub fn frees_up(&self, path: &str) -> bool {
        let path = nfc(path);
        self.pending_free.iter().any(|p| {
            let p = nfc(p);
            path == p || is_strictly_under(&path, &p)
        })
    }

    /// True when `path` is an Online only folder, or is in one, and the
    /// folder does not wait to go off.
    ///
    /// The root ("") is Online only when its files are on demand
    /// (`root_on_demand`).
    pub fn is_online_only(&self, path: &str) -> bool {
        if path.is_empty() {
            return self.root_on_demand;
        }
        let path = nfc(path);
        self.online_only
            .iter()
            .filter(|p| !self.pending_unpin.contains(*p))
            .any(|p| {
                let p = nfc(p);
                path == p || is_strictly_under(&path, &p)
            })
    }

    /// Records "Free up space" for a file or folder in an Online only folder.
    /// The next sync applies it. Returns false for another path.
    /// The root ("") stands for the files in the root of the account. A
    /// top-level path that is not an Online only folder counts as a file
    /// in the root (the engine frees only a file there).
    pub fn free_up(&mut self, path: &str) -> bool {
        if !(path.is_empty() || is_safe_relative(path)) || !self.in_ondemand_area(path) {
            return false;
        }
        self.pending_free.insert(path.to_string())
    }

    /// True for a file of `is_synced_path` in a folder on demand, also while
    /// that folder waits to go off (`in_ondemand_area` does not count it).
    pub fn is_on_demand_file(&self, rel: &str) -> bool {
        if !rel.contains('/') {
            return self.root_on_demand;
        }
        let rel = nfc(rel);
        self.online_only
            .iter()
            .any(|p| is_strictly_under(&rel, &nfc(p)))
    }

    /// True when `path` can have files on demand: it is in an Online only
    /// folder, or it is the root (""), or a top-level path while the files
    /// in the root are on demand. The caller checks that such a top-level
    /// path is a file: a folder in the root has its own state.
    pub fn in_ondemand_area(&self, path: &str) -> bool {
        self.is_online_only(path) || (self.root_on_demand && !path.contains('/'))
    }

    /// Makes the files in the root of the account on demand, or makes them
    /// sync again. No resync: the filter rules stay the same. On demand
    /// frees the space of the files in the root after the next sync. Returns
    /// true when the state changed.
    pub fn set_root_on_demand(&mut self, on: bool) -> bool {
        if self.root_on_demand == on {
            return false;
        }
        self.root_on_demand = on;
        if on {
            self.pending_free.insert(String::new());
        } else {
            self.pending_free.remove("");
        }
        true
    }

    /// The roots of the files on demand: the Online only folders, and ""
    /// when the files in the root are on demand.
    pub fn ondemand_roots(&self) -> BTreeSet<String> {
        let mut roots = self.online_only.clone();
        if self.root_on_demand {
            roots.insert(String::new());
        }
        roots
    }

    /// Records a switch change. The next sync applies it. An Online only
    /// folder that the user switches on becomes a pinned folder at once:
    /// the filter rules stay the same, and the next sync downloads its files
    /// when DriveCraft removes their exclude rules.
    pub fn set_keep(&mut self, path: &str, keep: bool) {
        if keep && self.online_only.contains(path) && !self.pending_unpin.contains(path) {
            self.online_only.remove(path);
            self.pinned.insert(path.to_string());
            // Nothing is freed or deleted in a folder that syncs. A deleted
            // placeholder loses its rule, so its file downloads again.
            let key = nfc(path);
            let inside = |p: &String| {
                let p = nfc(p);
                p == key || is_strictly_under(&p, &key)
            };
            self.pending_free.retain(|p| !inside(p));
            self.pending_deletes.retain(|p| !inside(p));
            return;
        }
        if !keep && self.online_only.contains(path) {
            self.pending_unpin.insert(path.to_string());
            return;
        }
        if keep {
            // The user tries again a folder that DriveCraft switched off. If
            // it still gives the error, DriveCraft switches it off again.
            self.unreadable.remove(&nfc(path));
            self.local_only.remove(path);
            if !self.pending_unpin.remove(path) && !self.pinned.contains(path) {
                self.pending_pin.insert(path.to_string());
            }
        } else if !self.pending_pin.remove(path) && self.pinned.contains(path) {
            self.pending_unpin.insert(path.to_string());
        }
    }

    pub fn has_pending(&self) -> bool {
        !self.pending_pin.is_empty() || !self.pending_unpin.is_empty()
    }

    /// Moves the pending changes into `pinned`. Returns the folders that no
    /// longer sync, so that the caller can remove their local copies.
    pub fn apply_pending(&mut self) -> Vec<String> {
        let removed: Vec<String> = std::mem::take(&mut self.pending_unpin)
            .into_iter()
            .collect();
        for p in &removed {
            self.pinned.remove(p);
            self.online_only.remove(p);
        }
        // Nothing waits in a folder that is not Online only any more.
        let free: Vec<String> = self.pending_free.iter().cloned().collect();
        for p in free {
            if !self.in_ondemand_area(&p) {
                self.pending_free.remove(&p);
            }
        }
        let deletes: Vec<String> = self.pending_deletes.iter().cloned().collect();
        for p in deletes {
            if !self.in_ondemand_area(&p) {
                self.pending_deletes.remove(&p);
            }
        }
        self.pinned.append(&mut self.pending_pin);
        // A folder inside a kept folder needs no entry of its own.
        let all = self.pinned.clone();
        self.pinned
            .retain(|p| !all.iter().any(|a| is_strictly_under(p, a)));
        // The same for a folder on demand in it: all of its files sync now.
        self.online_only
            .retain(|p| !all.iter().any(|a| p == a || is_strictly_under(p, a)));
        removed
    }

    /// Records a top-level folder that the provider does not let rclone
    /// read, and switches it off. Nothing is deleted. The caller marks only
    /// a folder without local files (`has_local_files`). The folder list
    /// still shows it, and `set_keep` can switch it on again. The next sync
    /// is a resync, because the filter rules change. Returns false when the
    /// folder was known already (in any Unicode form).
    pub fn mark_unreadable(&mut self, folder: &str) -> bool {
        if !self.unreadable.insert(nfc(folder)) {
            return false;
        }
        // The name in the error and the name in the selection can be in
        // different Unicode forms. The filter rules match both forms. A
        // selected folder inside it (`Docs/Work` of `Docs`) goes too: else
        // its rule stays, and the next sync stops at the folder again.
        let name = nfc(folder);
        let inside = |path: &String| {
            let path = nfc(path);
            path == name || is_strictly_under(&path, &name)
        };
        self.pinned.retain(|p| !inside(p));
        self.pending_pin.retain(|p| !inside(p));
        self.pending_unpin.retain(|p| !inside(p));
        true
    }

    /// The files under `folder` that are on this computer but do not sync,
    /// because a rule excludes them: the online version cannot download.
    /// Their local changes are perhaps only here. An empty `folder` gives the
    /// files of all the folders that sync.
    pub fn local_files_not_in_sync(
        &self,
        folder: &str,
        download_blocked_files: bool,
    ) -> Vec<String> {
        use crate::ondemand::{Local, local_kind};
        let folder = nfc(folder);
        let inside = |p: &str| {
            if folder.is_empty() {
                self.is_synced_path(p)
            } else {
                is_strictly_under(&nfc(p), &folder)
            }
        };
        let blocked = self
            .blocked_files
            .iter()
            .filter(|_| !download_blocked_files);
        self.no_download
            .iter()
            .chain(&self.skipped_files)
            .chain(blocked)
            .filter(|p| inside(p))
            .filter(|p| matches!(local_kind(&self.local_dir, p), Local::File | Local::Other))
            .cloned()
            .collect()
    }

    /// True when the top-level or nested `folder` holds a file on this
    /// computer (`holds_files`), in the NFC or the NFD form of its name.
    /// An unsafe path counts as one with files.
    pub fn has_local_files(&self, folder: &str) -> bool {
        !is_safe_relative(folder)
            || [nfc(folder), nfd(folder)].iter().any(|form| {
                link_on_path(&self.local_dir, form) || holds_files(&self.local_dir.join(form))
            })
    }

    /// Removes the local copy of `folder`, in the NFC and the NFD form of
    /// its name, when it holds no files: only system files and empty
    /// folders go (`remove_without_files`). A missing copy is no error.
    ///
    /// Each operation goes through the handle of a folder that DriveCraft
    /// opened, from the local folder down, and no link is followed (`cap-std`
    /// keeps each operation in its folder). So the removal stays in the local
    /// folder, also when another process changes a path during the removal.
    pub fn remove_copy_without_files(&self, folder: &str) -> std::io::Result<()> {
        use std::io::ErrorKind;
        if !is_safe_relative(folder) {
            return Ok(());
        }
        let root = match Dir::open_ambient_dir(&self.local_dir, ambient_authority()) {
            Ok(root) => root,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        'forms: for form in [nfc(folder), nfd(folder)] {
            let parts: Vec<&str> = form.split('/').collect();
            let Some((last, parents)) = parts.split_last() else {
                continue;
            };
            // A link in a parent folder (`Docs` of `Docs/Old`) gives an
            // error. `has_local_files` refuses such a path before, so this
            // is only a second guard.
            let mut parent = root.try_clone()?;
            for part in parents {
                let next = open_dir_nofollow(&parent, part.as_ref());
                parent = match next {
                    Ok(next) => next,
                    Err(e) if e.kind() == ErrorKind::NotFound => continue 'forms,
                    Err(e) => return Err(e),
                };
            }
            // Only a missing copy is no error. A file or a link in the place
            // of the folder, or a path that DriveCraft cannot read, stays,
            // and the folder waits for the sync with the old selection.
            match parent.symlink_metadata(last) {
                Ok(meta) if meta.is_dir() => remove_without_files(&parent, last.as_ref())?,
                Ok(_) => return Err(ErrorKind::AlreadyExists.into()),
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// The folders that wait to be switched off and have no files on this
    /// computer (no local copy, or only empty folders and system files).
    /// They need no sync with the old selection before the change: it
    /// protects only local files. That sync can fail at the folder itself,
    /// and then the change never applied (issue #26).
    pub fn unpins_without_files(&self) -> Vec<String> {
        self.pending_unpin
            .iter()
            .filter(|p| !self.has_local_files(p))
            .cloned()
            .collect()
    }

    /// `unpins_without_files`, but only when the local folder exists and
    /// `check_local_dir` accepts it (`home`, `other_accounts`). Switching
    /// them off makes the next sync a resync, and a resync creates a
    /// missing folder: the missing-folder check must stop that sync.
    pub fn unpins_to_drop(&self, home: &Path, other_accounts: &[PathBuf]) -> Vec<String> {
        if !self.local_dir.is_dir()
            || check_local_dir(&self.local_dir, home, other_accounts).is_err()
        {
            return Vec::new();
        }
        self.unpins_without_files()
    }

    /// Switches off the `folders` at once, without a sync before. Only for
    /// the folders of `unpins_to_drop`. It checks again that each folder has
    /// no local files, because a file can have come since the first check,
    /// and removes the local copy first (`remove_copy_without_files`). Only
    /// a folder whose copy is gone leaves the selection. A folder with files
    /// or a failed removal stays in `pending_unpin`: the sync with the old
    /// selection runs for it. Returns the result of each removal.
    pub fn drop_unpins(&mut self, folders: &[String]) -> Vec<(String, std::io::Result<()>)> {
        let mut results = Vec::new();
        for folder in folders {
            if !self.pending_unpin.contains(folder) || self.has_local_files(folder) {
                continue;
            }
            let removed = self.remove_copy_without_files(folder);
            if removed.is_ok() {
                self.pending_unpin.remove(folder);
                self.pinned.remove(folder);
                self.online_only.remove(folder);
            }
            results.push((folder.clone(), removed));
        }
        results
    }

    /// The top-level folders whose files are only on this computer: the
    /// `local_only` folders that exist, and `new_local_folders`. The
    /// sign-out window lists them, because they go to the Trash too.
    /// Unlike `new_local_folders`, a folder or an entry that DriveCraft
    /// cannot read gives an error, so that the caller does not take it as
    /// "no folders".
    /// Hidden folders and folders with a system-file name count too, when
    /// they hold files (`hidden_folders_with_files`).
    pub fn folders_only_here(&self) -> std::io::Result<Vec<String>> {
        let (new, hidden) = self.local_folders(true)?;
        let mut out: Vec<String> = self
            .local_only
            .iter()
            .filter(|name| self.local_dir.join(name).is_dir())
            .cloned()
            .chain(new)
            .chain(hidden)
            .collect();
        out.sort_by_key(|n| n.to_lowercase());
        out.dedup();
        Ok(out)
    }

    /// The top-level folders in the local folder that do not sync and are
    /// not in `local_only`. The user made them on this computer, so the UI
    /// asks if they sync. Hidden folders and system files are not included.
    pub fn new_local_folders(&self) -> Vec<String> {
        self.local_folders(false)
            .map(|(new, _)| new)
            .unwrap_or_default()
    }

    /// The top-level folders that do not sync, have a hidden name (".…"), a
    /// system-file name, or the name of a private folder, and hold files. The
    /// new-folder prompt does not ask about them, but their files go to the
    /// Trash at a sign-out with the Trash, so the sign-out window lists them.
    pub fn hidden_folders_with_files(&self) -> Vec<String> {
        self.local_folders(false)
            .map(|(_, hidden)| hidden)
            .unwrap_or_default()
    }

    /// `new_local_folders`, and `hidden_folders_with_files`. With `strict`,
    /// a folder, an entry, or a name that DriveCraft cannot read gives an
    /// error; else it is skipped.
    fn local_folders(&self, strict: bool) -> std::io::Result<(Vec<String>, Vec<String>)> {
        let entries = fs::read_dir(&self.local_dir)?;
        // macOS can store a name in NFD and OneDrive in NFC, so compare in NFC.
        let known: BTreeSet<String> = self
            .pinned
            .iter()
            .chain(&self.online_only)
            .chain(&self.pending_pin)
            .chain(&self.pending_unpin)
            .map(|p| p.split('/').next().unwrap_or(p))
            .chain(self.local_only.iter().map(String::as_str))
            // A switched-off unreadable folder with files on this computer
            // shows: its files are not online.
            .chain(
                self.unreadable
                    .iter()
                    .filter(|name| !self.has_local_files(name))
                    .map(String::as_str),
            )
            .map(nfc)
            .collect();
        let private = self.private_folders();
        let mut out = Vec::new();
        let mut hidden = Vec::new();
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) if strict => return Err(e),
                Err(_) => continue,
            };
            let name = match entry.file_name().into_string() {
                Ok(name) => name,
                Err(_) if strict => return Err(std::io::ErrorKind::InvalidData.into()),
                Err(_) => continue,
            };
            // Links are not followed.
            let is_dir = match entry.file_type() {
                Ok(kind) => kind.is_dir(),
                Err(e) if strict => return Err(e),
                Err(_) => continue,
            };
            if !is_dir || known.contains(&nfc(&name)) {
                continue;
            }
            if !name.starts_with('.')
                && !crate::snapshot::is_junk(&name)
                && !private.contains(&name.as_str())
            {
                out.push(name);
            } else if holds_files(&entry.path()) {
                hidden.push(name);
            }
        }
        out.sort_by_key(|n| n.to_lowercase());
        hidden.sort_by_key(|n| n.to_lowercase());
        Ok((out, hidden))
    }

    /// The folders in the root that never sync (`providers::private_folders`).
    pub fn private_folders(&self) -> &'static [&'static str] {
        crate::providers::provider(&self.provider)
            .map_or(&[], |p| crate::providers::private_folders(p.backend))
    }

    /// Removes the `local_only` entries whose local folder no longer exists.
    /// Returns true when an entry was removed.
    pub fn prune_local_only(&mut self) -> bool {
        let before = self.local_only.len();
        let dir = self.local_dir.clone();
        self.local_only.retain(|name| dir.join(name).is_dir());
        self.local_only.len() != before
    }

    /// Records the conflicts of a sync. A conflict of a file that is known
    /// already adds its new copies to it. Returns true when something
    /// changed.
    pub fn add_conflicts<'a>(
        &mut self,
        found: impl IntoIterator<Item = &'a crate::conflicts::Conflict>,
    ) -> bool {
        let mut changed = false;
        for c in found {
            match self
                .conflicts
                .iter_mut()
                .find(|known| nfc(&known.path) == nfc(&c.path))
            {
                Some(known) => changed |= known.merge(c),
                None => {
                    self.conflicts.push(c.clone());
                    changed = true;
                }
            }
        }
        changed
    }

    /// Removes the conflicts that need no choice any more: fewer than two
    /// versions are on this computer (the user deleted or renamed one), or
    /// the file does not sync any more. Returns true when one was removed.
    /// Do not call it while the account syncs: bisync renames the versions.
    pub fn prune_conflicts(&mut self) -> bool {
        let before = self.conflicts.len();
        let dir = self.local_dir.clone();
        let mut conflicts = std::mem::take(&mut self.conflicts);
        conflicts.retain(|c| self.is_synced_path(&c.path) && c.versions(&dir).len() >= 2);
        self.conflicts = conflicts;
        self.conflicts.len() != before
    }

    /// True for a local file path (relative, "/" separators) that syncs:
    /// a file in the root, or a file in a synced or Online only folder. A
    /// placeholder does not sync, and a name that the provider refuses.
    pub fn is_synced_path(&self, rel: &str) -> bool {
        if rel.ends_with(crate::ondemand::SUFFIX)
            || crate::snapshot::is_refused(&self.provider, rel)
        {
            return false;
        }
        if !rel.contains('/') {
            return true;
        }
        let rel = nfc(rel);
        self.pinned
            .iter()
            .chain(&self.online_only)
            .any(|p| is_strictly_under(&rel, &nfc(p)))
    }

    /// The rclone filter rules: no system files, no files that cannot sync,
    /// no blocked files (unless `download_blocked_files`), then the files in
    /// the root and the synced folders.
    pub fn filter_rules(&self, download_blocked_files: bool) -> String {
        let mut out = String::from("# Generated by DriveCraft. Do not edit.\n");
        for junk in crate::snapshot::JUNK {
            out.push_str(&format!("- {junk}\n"));
        }
        for name in crate::snapshot::refused_names(&self.provider) {
            // A regular expression, for each letter case.
            let name = name.replace('.', r"\.");
            out.push_str(&format!("- {{{{(?i){name}}}}}\n"));
        }
        for folder in self.private_folders() {
            out.push_str(&format!("- /{folder}/**\n"));
        }
        let blocked = self
            .blocked_files
            .iter()
            .filter(|_| !download_blocked_files);
        for path in self.skipped_files.iter().chain(blocked) {
            let mut forms = vec![nfc(path), nfd(path)];
            forms.dedup();
            for form in forms {
                out.push_str(&format!("- /{}\n", escape_glob(&form)));
            }
        }
        out.push_str("+ /*\n");
        // A name can be NFC on one side and NFD on the other, so a name
        // that has two forms gets a rule for each form. An Online only
        // folder is in the sync too; the exclude rules of its placeholders
        // go to bisync separately (`OnDemand::exclude_rules`). One sorted
        // list: an Online only folder that becomes pinned keeps the same
        // rules, so it needs no resync.
        let included: BTreeSet<&String> = self.pinned.iter().chain(&self.online_only).collect();
        for p in included {
            let mut forms = vec![nfc(p), nfd(p)];
            forms.dedup();
            for form in forms {
                out.push_str(&format!("+ /{}/**\n", escape_glob(&form)));
            }
        }
        out.push_str("- **\n");
        out
    }
}

/// True when `rules` are the filter rules of the last resync. At each
/// resync, bisync stores the MD5 of the filter file in `<filter file>.md5`.
/// Later, bisync stops if the file has a different MD5, until the next
/// resync. `stored_md5` is the content of that file, if it exists.
pub fn filters_match_last_resync(rules: &str, stored_md5: Option<&str>) -> bool {
    let current = rules_md5(rules);
    stored_md5.is_some_and(|stored| stored.trim().eq_ignore_ascii_case(&current))
}

/// The MD5 of the filter rules, as bisync writes it in `<filter file>.md5`.
pub fn rules_md5(rules: &str) -> String {
    use md5::{Digest, Md5};
    let digest = Md5::digest(rules.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Gives the files of a settings folder from before more accounts the names
/// of account `id`. The MD5 of the filter rules moves with them, so the next
/// sync needs no resync. A file that has its new name already stays.
fn rename_one_account_files(dir: &Path, id: &str) {
    for (old, new) in [
        ("filters.txt".to_string(), format!("filters-{id}.txt")),
        (
            "filters.txt.md5".to_string(),
            format!("filters-{id}.txt.md5"),
        ),
        ("snapshot.json".to_string(), format!("snapshot-{id}.json")),
    ] {
        let (old, new) = (dir.join(old), dir.join(new));
        if old.exists() && !new.exists() {
            let _ = fs::rename(old, new);
        }
    }
}

pub fn nfc(s: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    s.nfc().collect()
}

pub fn nfd(s: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    s.nfd().collect()
}

/// True when `path` holds a file that a sync can upload: any entry that is
/// not a folder or a system file (`snapshot::JUNK`), in any subfolder. A
/// link counts as a file, and is not followed. A path or a folder that
/// DriveCraft cannot read counts as one with files, so that nothing is
/// deleted that DriveCraft did not see. A missing path holds no files.
pub(crate) fn holds_files(path: &Path) -> bool {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) => return e.kind() != std::io::ErrorKind::NotFound,
    };
    if !meta.is_dir() {
        return true;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return true;
    };
    entries.into_iter().any(|entry| {
        let Ok(entry) = entry else {
            return true;
        };
        let junk = entry
            .file_name()
            .to_str()
            .is_some_and(crate::snapshot::is_junk);
        let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
        if is_dir {
            holds_files(&entry.path())
        } else {
            !junk
        }
    })
}

/// Removes the folder `name` in `parent` when it holds no files: it
/// deletes the system files (`snapshot::JUNK`) and then each empty folder,
/// from the bottom up. It deletes no other file: a folder that is not empty
/// gives an error, also when a file comes during the removal. A link is not
/// followed, and each operation goes through a folder handle.
fn remove_without_files(parent: &Dir, name: &std::ffi::OsStr) -> std::io::Result<()> {
    {
        let dir = open_dir_nofollow(parent, name.as_ref())?;
        for entry in dir.entries()? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let child = entry.file_name();
            if kind.is_dir() {
                remove_without_files(&dir, &child)?;
            } else if !kind.is_symlink() && child.to_str().is_some_and(crate::snapshot::is_junk) {
                writable(&dir, &child)?;
                dir.remove_file(&child)?;
            }
        }
    } // The handle of the folder closes before its removal (Windows).
    // `remove_dir` fails when the folder is not empty.
    writable(parent, name)?;
    parent.remove_dir(name)
}

/// Opens the folder `name` in `dir`. A link gives an error: it is not
/// followed, also not to a folder in `dir`.
pub(crate) fn open_dir_nofollow(dir: &Dir, name: &Path) -> std::io::Result<Dir> {
    let file = dir.try_clone()?.into_std_file();
    cap_primitives::fs::open_dir_nofollow(&file, name).map(Dir::from_std_file)
}

/// On Windows, clears the read-only attribute of `name` in `dir`, so that
/// a delete works. A folder with a custom icon has it, and `desktop.ini`
/// often has it too. `remove_dir_all` does the same. Other systems need
/// nothing.
#[cfg(windows)]
fn writable(dir: &Dir, name: &std::ffi::OsStr) -> std::io::Result<()> {
    let mut permissions = dir.symlink_metadata(name)?.permissions();
    if permissions.readonly() {
        permissions.set_readonly(false);
        dir.set_permissions(name, permissions)?;
    }
    Ok(())
}

#[cfg(not(windows))]
fn writable(_dir: &Dir, _name: &std::ffi::OsStr) -> std::io::Result<()> {
    Ok(())
}

/// True when a part of `relative` in `base` is a link, from the first part
/// to the last one. A missing part ends the check: nothing is below it.
pub(crate) fn link_on_path(base: &Path, relative: &str) -> bool {
    let mut path = base.to_path_buf();
    for part in Path::new(relative).components() {
        path.push(part);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() => return true,
            Ok(_) => {}
            Err(_) => return false,
        }
    }
    false
}

pub(crate) fn is_strictly_under(path: &str, ancestor: &str) -> bool {
    path.len() > ancestor.len() + 1
        && path.starts_with(ancestor)
        && path.as_bytes()[ancestor.len()] == b'/'
}

pub(crate) fn escape_glob(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '*' | '?' | '[' | ']' | '{' | '}' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// True when the path is a safe relative path inside the local folder of
/// the account. On Windows, `\` is a separator too, and a drive (`C:`) or a
/// root makes `local_dir.join(path)` leave the folder, so each part must be
/// a plain name. A provider can give such a name (S3, SFTP): `\` and `:`
/// are valid there. On macOS and Linux, `\` and `:` are plain characters.
pub fn is_safe_relative(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && path
            .split('/')
            .all(|c| !c.is_empty() && c != "." && c != "..")
        && Path::new(path)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(pinned: &[&str]) -> Account {
        Account {
            id: "onedrive".into(),
            pinned: pinned.iter().map(|s| s.to_string()).collect(),
            ..Account::default()
        }
    }

    #[test]
    fn only_a_folder_that_is_off_becomes_online_only() {
        let mut s = settings(&["Docs", "Photos/Kept"]);
        assert!(
            !s.set_online_only("Docs/Old"),
            "a folder in a folder that syncs"
        );
        assert!(!s.set_online_only("Photos"), "a folder in it syncs");
        assert!(!s.set_online_only("../x"));
        s.needs_resync = false;
        assert!(s.set_online_only("Music"));
        assert!(!s.needs_resync, "`handover` changes the lists of bisync");
        assert_eq!(
            s.keep_state("Music"),
            KeepState::OnlineOnly { inherited: false }
        );
        assert_eq!(
            s.keep_state("Music/Live"),
            KeepState::OnlineOnly { inherited: true }
        );
        assert!(!s.set_online_only("Music/Live"), "it is inside one already");
        // A parent takes the place of an Online only folder in it.
        assert!(s.set_online_only("Video/2019") && s.set_online_only("Video"));
        assert_eq!(
            s.online_only,
            ["Music".to_string(), "Video".to_string()].into()
        );
    }

    #[test]
    fn a_synced_folder_becomes_online_only_and_frees_its_space() {
        let mut s = settings(&["Music"]);
        s.needs_resync = false;
        assert!(s.set_online_only("Music"));
        assert!(!s.needs_resync, "the filter rules stay the same");
        assert!(s.pinned.is_empty());
        assert_eq!(s.pending_free, ["Music".to_string()].into());
        assert!(s.free_up("Music/Live/a.mp3"));
        assert!(!s.free_up("Docs/a.txt"), "not in an Online only folder");
        // Switching it on again: nothing is freed.
        s.set_keep("Music", true);
        assert!(s.pending_free.is_empty());
    }

    #[test]
    fn the_files_in_the_root_go_on_demand_without_a_resync() {
        let mut s = settings(&["Music"]);
        s.needs_resync = false;
        let rules = s.filter_rules(false);
        assert!(!s.is_online_only(""));
        assert!(!s.free_up(""));
        assert!(s.set_root_on_demand(true));
        assert!(!s.set_root_on_demand(true));
        assert!(s.is_online_only(""));
        assert!(!s.is_online_only("Music"), "a folder keeps its own state");
        assert_eq!(s.pending_free, ["".to_string()].into());
        assert_eq!(s.ondemand_roots(), ["".to_string()].into());
        assert_eq!(s.filter_rules(false), rules);
        assert!(!s.needs_resync);
        assert!(s.free_up("a.zip"), "a file in the root");
        s.apply_pending();
        assert!(s.pending_free.contains("a.zip"), "it stays at a sync");
        assert!(s.set_root_on_demand(false));
        s.apply_pending();
        assert!(!s.pending_free.contains("a.zip"));
        assert!(!s.pending_free.contains(""));
        assert!(s.ondemand_roots().is_empty());
    }

    #[test]
    fn an_online_only_folder_goes_on_at_once_and_off_at_the_next_sync() {
        let mut s = settings(&[]);
        assert!(s.set_online_only("Music"));
        s.set_keep("Music", false);
        assert_eq!(s.keep_state("Music"), KeepState::Pending { keep: false });
        s.set_keep("Music", true);
        assert_eq!(
            s.keep_state("Music"),
            KeepState::OnlineOnly { inherited: false },
            "switching on again cancels the pending switch-off"
        );
        s.set_keep("Music", true);
        assert_eq!(s.keep_state("Music"), KeepState::Kept);
        assert!(s.online_only.is_empty());
        assert!(s.set_online_only("Video"));
        s.set_keep("Video", false);
        assert_eq!(s.apply_pending(), vec!["Video".to_string()]);
        assert!(s.online_only.is_empty());
        assert_eq!(s.keep_state("Video"), KeepState::NotKept);
    }

    #[test]
    fn online_only_folders_are_in_the_filter_rules_and_placeholders_never_sync() {
        let mut s = settings(&["Docs"]);
        let before = s.filter_rules(false);
        s.online_only.insert("Music".into());
        let rules = s.filter_rules(false);
        assert!(rules.contains("+ /Docs/**\n+ /Music/**\n- **\n"), "{rules}");
        // Switching an Online only folder on keeps the same rules: no resync.
        s.set_keep("Music", true);
        assert_eq!(s.filter_rules(false), rules);
        assert_ne!(before, rules);
        s.online_only.insert("Video".into());
        assert!(s.is_synced_path("Video/a.jpg"));
        assert!(!s.is_synced_path("Video/b.jpg.drivecraft"));
        assert!(!s.is_synced_path("root.txt.drivecraft"));
    }

    #[test]
    fn the_remote_has_the_path_of_the_account() {
        assert_eq!(settings(&[]).remote_fs(), "onedrive:");
        let s3 = Account {
            id: "s3".into(),
            remote_path: "bucket/Mein Ordner".into(),
            ..Account::default()
        };
        assert_eq!(s3.remote_fs(), "s3:bucket/Mein Ordner/");
        // Settings without the value (all accounts before S3) keep the root.
        let old: Account = toml::from_str("id = \"onedrive\"").unwrap();
        assert_eq!(old.remote_fs(), "onedrive:");
    }

    #[test]
    fn keep_state_of_child_of_kept_folder_is_inherited() {
        let s = settings(&["Docs"]);
        assert_eq!(s.keep_state("Docs"), KeepState::Kept);
        assert_eq!(s.keep_state("Docs/Work"), KeepState::Inherited);
        assert_eq!(s.keep_state("Docs2"), KeepState::NotKept);
    }

    #[test]
    fn set_keep_and_undo_leaves_no_pending_change() {
        let mut s = settings(&["Docs"]);
        s.set_keep("Photos", true);
        s.set_keep("Photos", false);
        s.set_keep("Docs", false);
        s.set_keep("Docs", true);
        assert!(!s.has_pending());
    }

    #[test]
    fn an_unreadable_folder_leaves_the_selection() {
        // Issue #26: a new OneDrive account selects all top-level folders,
        // also the Personal Vault.
        let mut s = settings(&["Docs", "Personal Vault"]);
        s.needs_resync = false;
        s.set_keep("Personal Vault", false);
        assert!(s.mark_unreadable("Personal Vault"));
        assert!(!s.mark_unreadable("Personal Vault"));
        assert!(!s.has_pending());
        assert_eq!(s.pinned.iter().collect::<Vec<_>>(), vec!["Docs"]);
        assert!(!s.needs_resync);
        // The user can switch it on again to try once more. If it still
        // gives the error, DriveCraft switches it off again.
        s.set_keep("Personal Vault", true);
        assert!(s.unreadable.is_empty());
        assert!(s.pending_pin.contains("Personal Vault"));
        assert!(s.mark_unreadable("Personal Vault"));
        assert!(!s.has_pending());
        let mut new = settings(&[]);
        new.pending_pin.insert("Persönlicher Tresor".into());
        new.mark_unreadable("Persönlicher Tresor");
        assert!(!new.has_pending());
        // The error can give the name in another Unicode form.
        let mut nfd_pinned = settings(&["Perso\u{308}nlicher Tresor"]);
        assert!(nfd_pinned.mark_unreadable("Pers\u{f6}nlicher Tresor"));
        assert!(nfd_pinned.pinned.is_empty());
        // A selected folder inside it goes too, but not a folder with a
        // similar name.
        let mut nested = settings(&["Docs/Work", "Docs2", "Photos"]);
        nested.pending_pin.insert("Docs/New".into());
        assert!(nested.mark_unreadable("Docs"));
        assert_eq!(
            nested.pinned.iter().collect::<Vec<_>>(),
            vec!["Docs2", "Photos"]
        );
        assert!(nested.pending_pin.is_empty());
        // The name is stored in NFC, so the other form is known too.
        assert!(!nfd_pinned.mark_unreadable("Perso\u{308}nlicher Tresor"));
        nfd_pinned.set_keep("Perso\u{308}nlicher Tresor", true);
        assert!(nfd_pinned.unreadable.is_empty());
    }

    #[test]
    fn no_fast_switch_off_without_a_usable_local_folder() {
        let base = std::env::temp_dir().join(format!("dc-unpin-guard-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let home = base.join("home");
        let dir = home.join("DriveCraft/OneDrive");
        let mut s = Account {
            local_dir: dir.clone(),
            ..settings(&["Empty", "Docs"])
        };
        s.set_keep("Empty", false);
        // A moved or deleted folder: a resync would create it again.
        assert!(s.unpins_to_drop(&home, &[]).is_empty());
        fs::create_dir_all(&dir).unwrap();
        assert_eq!(s.unpins_to_drop(&home, &[]), vec!["Empty".to_string()]);
        // A folder that `check_local_dir` refuses.
        assert!(
            s.unpins_to_drop(&home, std::slice::from_ref(&dir))
                .is_empty()
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn remove_copy_without_files_deletes_only_system_files() {
        let dir = std::env::temp_dir().join(format!("dc-remove-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("Empty/Sub")).unwrap();
        fs::write(dir.join("Empty/Sub/.DS_Store"), "x").unwrap();
        fs::create_dir_all(dir.join("Full/Sub")).unwrap();
        fs::write(dir.join("Full/Sub/report.pdf"), "x").unwrap();
        fs::write(dir.join("Full/Thumbs.db"), "x").unwrap();
        // macOS can store a name in NFD; the selection has NFC.
        fs::create_dir_all(dir.join("Cafe\u{301}/Sub")).unwrap();
        let s = Account {
            local_dir: dir.clone(),
            ..settings(&[])
        };
        s.remove_copy_without_files("Empty").unwrap();
        assert!(!dir.join("Empty").exists());
        s.remove_copy_without_files("Caf\u{e9}").unwrap();
        assert!(!dir.join("Cafe\u{301}").exists());
        s.remove_copy_without_files("Missing").unwrap();
        // A file that came after the check stays: the removal fails.
        assert!(s.remove_copy_without_files("Full").is_err());
        // A file in the place of the folder is not a removed copy.
        fs::write(dir.join("Plain"), "x").unwrap();
        assert!(s.remove_copy_without_files("Plain").is_err());
        assert!(dir.join("Plain").exists());
        assert!(dir.join("Full/Sub/report.pdf").exists());
        #[cfg(unix)]
        {
            // A link is not followed, also when it is a parent folder.
            fs::create_dir_all(dir.join("Target/Old")).unwrap();
            fs::write(dir.join("Target/.DS_Store"), "x").unwrap();
            fs::write(dir.join("Target/Old/.DS_Store"), "x").unwrap();
            std::os::unix::fs::symlink(dir.join("Target"), dir.join("Link")).unwrap();
            assert!(s.has_local_files("Link"));
            assert!(s.remove_copy_without_files("Link").is_err());
            assert!(dir.join("Target/.DS_Store").exists());
            assert!(s.has_local_files("Link/Old"));
            assert!(s.remove_copy_without_files("Link/Old").is_err());
            assert!(dir.join("Target/Old/.DS_Store").exists());
        }
        #[cfg(windows)]
        {
            // A folder with a custom icon: the folder and desktop.ini are
            // read-only.
            fs::create_dir_all(dir.join("Icon")).unwrap();
            fs::write(dir.join("Icon/desktop.ini"), "x").unwrap();
            for path in [dir.join("Icon/desktop.ini"), dir.join("Icon")] {
                let mut permissions = fs::metadata(&path).unwrap().permissions();
                permissions.set_readonly(true);
                fs::set_permissions(&path, permissions).unwrap();
            }
            s.remove_copy_without_files("Icon").unwrap();
            assert!(!dir.join("Icon").exists());
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_folder_without_local_files_needs_no_sync_before_the_switch_off() {
        let dir = std::env::temp_dir().join(format!("dc-unpin-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("Empty/Sub")).unwrap();
        fs::write(dir.join("Empty/Sub/.DS_Store"), "x").unwrap();
        fs::create_dir_all(dir.join("Full/Sub")).unwrap();
        fs::write(dir.join("Full/Sub/report.pdf"), "x").unwrap();
        // macOS can store a name in NFD: the files are in that form.
        fs::create_dir_all(dir.join("Cafe\u{301}")).unwrap();
        fs::write(dir.join("Cafe\u{301}/menu.txt"), "x").unwrap();
        let mut s = Account {
            local_dir: dir.clone(),
            ..settings(&["Empty", "Full", "Missing", "Caf\u{e9}", "Docs"])
        };
        for folder in ["Empty", "Full", "Missing", "Caf\u{e9}"] {
            s.set_keep(folder, false);
        }
        s.needs_resync = false;
        let empty = s.unpins_without_files();
        assert_eq!(empty, vec!["Empty".to_string(), "Missing".to_string()]);
        // A file came in "Empty/Sub" after the first check: the folder
        // waits for the sync with the old selection, and the file stays.
        fs::write(dir.join("Empty/Sub/new.txt"), "x").unwrap();
        assert!(
            s.drop_unpins(&empty)
                .iter()
                .all(|(f, r)| f == "Missing" && r.is_ok())
        );
        assert!(s.pending_unpin.contains("Empty"));
        assert!(dir.join("Empty/Sub/new.txt").exists());
        fs::remove_file(dir.join("Empty/Sub/new.txt")).unwrap();
        let results = s.drop_unpins(&empty);
        assert_eq!(results.len(), 1);
        assert!(!dir.join("Empty").exists());
        assert_eq!(
            s.pending_unpin.iter().collect::<Vec<_>>(),
            vec!["Caf\u{e9}", "Full"]
        );
        assert_eq!(
            s.pinned.iter().collect::<Vec<_>>(),
            vec!["Caf\u{e9}", "Docs", "Full"]
        );
        assert!(!s.needs_resync);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_pending_removes_nested_entries_and_returns_removed() {
        let mut s = settings(&["Docs/Work", "Music"]);
        s.needs_resync = false;
        s.set_keep("Docs", true);
        s.set_keep("Music", false);
        let removed = s.apply_pending();
        assert_eq!(removed, vec!["Music".to_string()]);
        assert_eq!(s.pinned.iter().collect::<Vec<_>>(), vec!["Docs"]);
        assert!(!s.needs_resync);
    }

    #[test]
    fn filter_rules_escape_glob_characters() {
        let s = settings(&["A [1]", "B*"]);
        assert_eq!(
            s.filter_rules(false),
            "# Generated by DriveCraft. Do not edit.\n\
             - .DS_Store\n- ._*\n- Thumbs.db\n- desktop.ini\n- ~$*\n- .~lock.*\n\
             + /*\n+ /A \\[1\\]/**\n+ /B\\*/**\n- **\n"
        );
    }

    #[test]
    fn check_local_dir_refuses_dangerous_folders() {
        let home = std::env::temp_dir().join("drivecraft-test-home");
        fs::create_dir_all(home.join("Library/CloudStorage/OneDrive-Personal")).unwrap();
        let link = home.join("OneDrive");
        let _ = fs::remove_file(&link);
        #[cfg(unix)]
        std::os::unix::fs::symlink(home.join("Library/CloudStorage/OneDrive-Personal"), &link)
            .unwrap();

        let check = |d: &Path| check_local_dir(d, &home, &[]);
        assert!(check(&home.join("Synced")).is_ok());
        assert!(check(&home.join("DriveCraft/OneDrive")).is_ok());
        assert!(
            check(&home.join("DriveCraft")).is_err(),
            "the parent folder of the account folders"
        );
        assert!(check(&home.join("new/deeper/folder")).is_ok());
        assert!(check(&home).is_err());
        assert!(
            check(&Settings::data_dir().join("rclone/bisync")).is_err(),
            "the data folder of DriveCraft"
        );
        assert!(check(Path::new("/")).is_err());
        assert!(check(Path::new("relative")).is_err());
        assert!(check(&home.join("Library/CloudStorage/X")).is_err());
        let accounts = [home.join("DriveCraft/Work")];
        let with_account = |d: &Path| check_local_dir(d, &home, &accounts);
        assert!(
            with_account(&home.join("DriveCraft/Work")).is_err(),
            "same folder"
        );
        assert!(
            with_account(&home.join("DriveCraft/Work/Sub")).is_err(),
            "inside"
        );
        assert!(with_account(&home.join("DriveCraft/Personal")).is_ok());
        let others = [home.join("OneDrive")];
        let with = |d: &Path| check_local_dir_with(d, &home, &others, &[]);
        assert!(
            with(&home.join("OneDrive")).is_err(),
            "the folder of a different app"
        );
        assert!(
            with(&home.join("OneDrive/Sub")).is_err(),
            "inside that folder"
        );
        assert!(with(&home.join("Data")).is_ok());
        #[cfg(unix)]
        assert!(
            check(&link.join("sub")).is_err(),
            "a link into CloudStorage"
        );
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn synced_paths_are_root_files_and_files_in_synced_folders() {
        let s = settings(&["Docs"]);
        assert!(s.is_synced_path("root.txt"));
        assert!(s.is_synced_path("Docs/a.txt"));
        assert!(s.is_synced_path("Docs/Sub/b.txt"));
        assert!(!s.is_synced_path("Docs2/a.txt"));
        assert!(!s.is_synced_path("Music/song.mp3"));
    }

    #[test]
    fn new_local_folders_are_top_level_folders_that_do_not_sync() {
        let dir = std::env::temp_dir().join("drivecraft-new-local-folders");
        let _ = fs::remove_dir_all(&dir);
        for d in [
            "Docs",
            "Photos/2026",
            "Mine",
            "Fresh",
            "Caf\u{65}\u{301}",
            ".hidden",
            "Kept here",
            "Leaving",
            "Coming",
        ] {
            fs::create_dir_all(dir.join(d)).unwrap();
        }
        fs::write(dir.join("file.txt"), "1").unwrap();
        let mut s = settings(&["Docs", "Photos/2026", "Leaving", "Caf\u{e9}"]);
        s.local_dir = dir.clone();
        s.local_only = ["Kept here".to_string(), "Gone".to_string()].into();
        s.set_keep("Leaving", false);
        s.set_keep("Coming", true);
        assert_eq!(s.new_local_folders(), vec!["Fresh", "Mine"]);
        // A switched-off unreadable folder shows only when it has files:
        // they are not online.
        s.unreadable.insert("Fresh".into());
        assert_eq!(s.new_local_folders(), vec!["Mine"]);
        fs::write(dir.join("Fresh/notes.txt"), "1").unwrap();
        assert_eq!(s.new_local_folders(), vec!["Fresh", "Mine"]);
        s.unreadable.clear();
        // The sign-out window lists these folders: they go to the Trash
        // too. "Gone" is local only, but it does not exist.
        assert_eq!(
            s.folders_only_here().unwrap(),
            vec!["Fresh", "Kept here", "Mine"]
        );
        // A hidden folder counts only when it holds files. The prompt does
        // not ask about it.
        assert!(s.hidden_folders_with_files().is_empty());
        fs::write(dir.join(".hidden/notes.txt"), "1").unwrap();
        assert_eq!(s.hidden_folders_with_files(), vec![".hidden"]);
        assert_eq!(
            s.folders_only_here().unwrap(),
            vec![".hidden", "Fresh", "Kept here", "Mine"]
        );
        assert_eq!(s.new_local_folders(), vec!["Fresh", "Mine"]);
        // The recycle bin of an SMB server never syncs, so its local copy is
        // only here.
        fs::create_dir(dir.join("#recycle")).unwrap();
        fs::write(dir.join("#recycle/notes.txt"), "1").unwrap();
        s.provider = "smb".into();
        assert_eq!(s.new_local_folders(), vec!["Fresh", "Mine"]);
        assert_eq!(s.hidden_folders_with_files(), vec!["#recycle", ".hidden"]);
        fs::remove_dir_all(dir.join("#recycle")).unwrap();
        #[cfg(target_os = "linux")]
        {
            // A name that is not UTF-8: the strict scan cannot list it.
            use std::os::unix::ffi::OsStrExt;
            let name = std::ffi::OsStr::from_bytes(b"bad\xff");
            fs::create_dir(dir.join(name)).unwrap();
            assert!(s.folders_only_here().is_err());
            assert_eq!(s.new_local_folders(), vec!["Fresh", "Mine"]);
            fs::remove_dir(dir.join(name)).unwrap();
        }
        // A folder that DriveCraft cannot read is an error, not "no folders".
        let missing = Account {
            local_dir: dir.join("no such folder"),
            ..settings(&[])
        };
        assert!(missing.folders_only_here().is_err());
        assert!(missing.new_local_folders().is_empty());

        assert!(s.prune_local_only());
        assert_eq!(s.local_only.iter().collect::<Vec<_>>(), vec!["Kept here"]);
        s.set_keep("Kept here", true);
        assert!(
            s.local_only.is_empty(),
            "a folder that syncs is not local only"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn names_match_in_nfc_and_nfd() {
        let s = settings(&["Caf\u{e9}"]);
        assert!(s.is_synced_path("Caf\u{65}\u{301}/menu.pdf"));
        let rules = s.filter_rules(false);
        assert!(rules.contains("+ /Caf\u{e9}/**\n"));
        assert!(rules.contains("+ /Caf\u{65}\u{301}/**\n"));
    }

    #[test]
    fn skipped_files_are_always_excluded() {
        let mut s = settings(&["Music"]);
        let before = s.filter_rules(false);
        s.skipped_files = ["Music/Il mio brano.band".to_string()].into();
        for switch in [false, true] {
            let rules = s.filter_rules(switch);
            let exclude = "- /Music/Il mio brano.band\n";
            assert!(rules.contains(exclude), "{rules}");
            assert!(rules.find(exclude) < rules.find("+ /*"));
        }
        s.skipped_files.clear();
        assert_eq!(
            s.filter_rules(false),
            before,
            "no change without skipped files"
        );
    }

    #[test]
    fn local_files_that_do_not_sync_are_found() {
        let dir = std::env::temp_dir().join("drivecraft-not-in-sync-test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("Docs")).unwrap();
        fs::write(dir.join("Docs/page.html"), "edit").unwrap();
        fs::write(dir.join("Docs/virus.zip"), "x").unwrap();
        let mut s = settings(&["Docs"]);
        s.local_dir = dir.clone();
        s.no_download = ["Docs/page.html", "Docs/only-online.exe", "Docs2/a.html"]
            .map(String::from)
            .into();
        s.blocked_files = ["Docs/virus.zip".to_string()].into();
        assert_eq!(
            s.local_files_not_in_sync("Docs", false),
            ["Docs/page.html", "Docs/virus.zip"]
        );
        assert_eq!(s.local_files_not_in_sync("Docs", true), ["Docs/page.html"]);
        assert!(s.local_files_not_in_sync("Docs2", false).is_empty());
        // All the folders that sync, for the sign-out.
        assert_eq!(
            s.local_files_not_in_sync("", false),
            ["Docs/page.html", "Docs/virus.zip"]
        );
        assert!(
            !s.filter_rules(false).contains("page.html"),
            "its rule goes in `_filter`"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn blocked_files_are_excluded_until_the_switch_is_on() {
        let mut s = settings(&[]);
        s.blocked_files = ["Mail/backup [1].tar.gz".to_string()].into();
        let rules = s.filter_rules(false);
        let exclude = "- /Mail/backup \\[1\\].tar.gz\n";
        assert!(rules.contains(exclude), "{rules}");
        assert!(
            rules.find(exclude) < rules.find("+ /*"),
            "the exclusion comes first"
        );
        assert!(!s.filter_rules(true).contains("backup"));
    }

    #[test]
    fn filters_match_the_md5_that_bisync_stores() {
        let rules = "+ /*\n- **\n";
        // The MD5 that rclone 1.76 stored for this file in a test resync.
        let stored = "229bc1c4fbb1f42fdf8fefdb146df559";
        assert!(filters_match_last_resync(rules, Some(stored)));
        assert!(filters_match_last_resync(
            rules,
            Some("229BC1C4FBB1F42FDF8FEFDB146DF559\n")
        ));
        assert!(!filters_match_last_resync(
            "+ /*\n+ /Docs/**\n- **\n",
            Some(stored)
        ));
        assert!(
            !filters_match_last_resync(rules, None),
            "no resync with a filter file yet"
        );
    }

    #[test]
    fn start_at_login_is_on_unless_the_file_turns_it_off() {
        let (old, _) = Settings::parse("sync_interval_minutes = 10\n").unwrap();
        assert!(old.start_at_login, "settings of an older version");
        let (off, _) = Settings::parse("start_at_login = false\n").unwrap();
        assert!(!off.start_at_login);
    }

    #[test]
    fn the_speed_limit_is_off_unless_the_file_sets_it() {
        let (old, _) = Settings::parse("sync_interval_minutes = 10\n").unwrap();
        assert_eq!(old.speed_limit(), "off:off", "settings of an older version");
        let (up, _) = Settings::parse("upload_limit_kib = 1536\n").unwrap();
        assert_eq!(up.speed_limit(), "1536Ki:off");
        let (down, _) = Settings::parse("download_limit_kib = 512\n").unwrap();
        assert_eq!(down.speed_limit(), "off:512Ki");
    }

    #[test]
    fn settings_with_one_account_become_an_account_list() {
        let old = "rclone_path = \"\"\nremote = \"onedrive\"\n\
                   local_dir = \"/Users/demo/DriveCraft/OneDrive\"\n\
                   sync_interval_minutes = 15\npinned = [\"Docs\"]\n\
                   needs_resync = false\ndownload_blocked_files = true\n\
                   blocked_files = [\"Mail/x.tar.gz\"]\n";
        let (s, migrated) = Settings::parse(old).unwrap();
        assert_eq!(migrated.as_deref(), Some("onedrive"));
        assert_eq!(s.sync_interval_minutes, 15);
        assert!(s.download_blocked_files);
        assert_eq!(s.accounts.len(), 1);
        let a = &s.accounts[0];
        assert_eq!((a.id.as_str(), a.name.as_str()), ("onedrive", "OneDrive"));
        assert_eq!(
            a.local_dir,
            PathBuf::from("/Users/demo/DriveCraft/OneDrive")
        );
        assert_eq!(a.pinned.iter().collect::<Vec<_>>(), vec!["Docs"]);
        assert!(!a.needs_resync, "no new full sync");
        assert!(a.blocked_files.contains("Mail/x.tar.gz"));

        // The new format loads as it is.
        let text = toml::to_string_pretty(&s).unwrap();
        let (again, migrated) = Settings::parse(&text).unwrap();
        assert_eq!((again, migrated), (s, None));
        // No account at all: nothing to migrate.
        assert_eq!(Settings::parse("").unwrap(), (Settings::default(), None));
    }

    #[cfg(unix)]
    #[test]
    fn settings_dir_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join("drivecraft-private-dir");
        let _ = fs::remove_dir_all(&dir);
        let mode = |d: &Path| fs::metadata(d).unwrap().permissions().mode() & 0o777;
        create_private_dir(&dir).unwrap();
        assert_eq!(mode(&dir), 0o700);
        // A folder from an older version becomes private.
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        create_private_dir(&dir).unwrap();
        assert_eq!(mode(&dir), 0o700);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn one_account_files_get_account_names() {
        let dir = std::env::temp_dir().join("drivecraft-migrate-files");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        for f in ["filters.txt", "filters.txt.md5", "snapshot.json"] {
            fs::write(dir.join(f), f).unwrap();
        }
        rename_one_account_files(&dir, "onedrive");
        for (f, content) in [
            ("filters-onedrive.txt", "filters.txt"),
            ("filters-onedrive.txt.md5", "filters.txt.md5"),
            ("snapshot-onedrive.json", "snapshot.json"),
        ] {
            assert_eq!(fs::read_to_string(dir.join(f)).unwrap(), content);
        }
        assert!(!dir.join("filters.txt").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn new_account_dirs_do_not_collide() {
        let home = std::env::temp_dir().join("drivecraft-new-account-dir");
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(home.join("DriveCraft/Work")).unwrap();
        let taken = [home.join("DriveCraft/Work 2")];
        let root = Settings::default().accounts_root(&home);
        assert_eq!(root, home.join("DriveCraft"));
        assert_eq!(
            new_account_dir(&root, "Work", &taken),
            home.join("DriveCraft/Work 3")
        );
        assert_eq!(
            new_account_dir(&root, "Personal", &taken),
            home.join("DriveCraft/Personal")
        );
        // A folder that the user selected for new accounts (issue #41).
        let settings = Settings {
            accounts_folder: Some(home.join("Data")),
            ..Settings::default()
        };
        let root = settings.accounts_root(&home);
        assert_eq!(
            new_account_dir(&root, "Work", &taken),
            home.join("Data/Work")
        );
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn accounts_folder_check() {
        let home = std::env::temp_dir().join("drivecraft-accounts-folder");
        let _ = fs::remove_dir_all(&home);
        for dir in [
            "Data",
            "DriveCraft/Work/Sub",
            "Library/CloudStorage/OneDrive-Personal",
            "Dropbox/Sub",
        ] {
            fs::create_dir_all(home.join(dir)).unwrap();
        }
        let clients = [home.join("Dropbox")];
        let accounts = [home.join("DriveCraft/Work")];
        let check = |d: &Path| check_accounts_folder_with(d, &home, &clients, &accounts);
        assert!(check(&home.join("Data")).is_ok());
        assert!(check(&home).is_ok(), "the account folders are in it");
        assert!(check(&home.join("DriveCraft")).is_ok(), "around an account");
        assert!(check(&home.join("Missing")).is_err(), "not on disk");
        assert!(check(Path::new("relative")).is_err());
        assert!(check(&home.join("DriveCraft/Work")).is_err(), "an account");
        assert!(check(&home.join("DriveCraft/Work/Sub")).is_err());
        assert!(check(&home.join("Dropbox/Sub")).is_err(), "another app");
        assert!(check(&home.join("Library/CloudStorage/OneDrive-Personal")).is_err());

        let settings = Settings {
            accounts_folder: Some(home.join("Data")),
            ..Settings::default()
        };
        assert!(
            settings
                .check_not_accounts_folder(&home.join("Data"))
                .is_err()
        );
        assert!(
            settings
                .check_not_accounts_folder(&home.join("Data/OneDrive"))
                .is_ok()
        );
        assert!(
            Settings::default()
                .check_not_accounts_folder(&home.join("Data"))
                .is_ok()
        );
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn safe_relative_rejects_parent_components() {
        assert!(is_safe_relative("Docs/Work"));
        assert!(!is_safe_relative("../etc"));
        assert!(!is_safe_relative("Docs/../.."));
        assert!(!is_safe_relative("/abs"));
        assert!(!is_safe_relative(""));
        // On Windows, these leave the local folder. Elsewhere, `\` and `:`
        // are plain characters of a name.
        for path in [
            r"..\etc",
            r"Docs\..\..",
            r"C:\Windows",
            r"\\server\share",
            "C:x",
        ] {
            assert_eq!(is_safe_relative(path), cfg!(not(windows)), "{path}");
        }
    }
}
