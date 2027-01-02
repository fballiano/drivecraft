//! The DriveCraft desktop UI. This is a thin egui layer on top of
//! `drivecraft-core`. It holds no sync logic. It only sends commands.

// A release build on Windows opens no console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod about;
mod art;
mod autostart;
mod bidi;
#[cfg(target_os = "linux")]
mod bundled;
mod file_type;
#[cfg(target_os = "macos")]
mod finder_progress;
mod gpu;
mod icons;
mod instance;
#[cfg(target_os = "macos")]
mod open_documents;
mod pages;
mod theme;
mod tray;
mod wake;
mod widgets;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use drivecraft_core::i18n::{self, t, tf, tn};
use drivecraft_core::{
    Account, ChangeKind, Command, DownloadProgress, EngineHandle, Event, FileChange, Prefs,
    Settings, SignInStep, Transfer,
};
use eframe::egui::{self, ViewportCommand};

use crate::instance::FileAction;
use crate::tray::{Tray, TrayAction, TrayState};

/// The app ID: the macOS bundle, the Wayland app ID, the desktop file, and
/// the folder of the eframe storage.
const APP_ID: &str = "io.github.fballiano.drivecraft";

fn main() -> eframe::Result {
    // Before winit loads libxkbcommon.
    #[cfg(target_os = "linux")]
    bundled::load();
    let dir = Settings::dir();
    // The placeholders to open (`ondemand`): Windows and Linux give them as
    // arguments after a double-click. macOS sends an Apple Event instead
    // (`open_documents`). The right-click items of Windows give files after
    // `--free-up` or `--download`.
    let open = instance::files_of_args(std::env::args_os().skip(1));
    let (guard, show_request) = match instance::start(&dir, &open) {
        Ok(instance::Start::First(guard, request)) => (Some(guard), Some(request)),
        // The running DriveCraft shows its window.
        Ok(instance::Start::Other) => return Ok(()),
        Err(e) => {
            eprintln!("Cannot check for a running DriveCraft: {e}");
            (None, None)
        }
    };
    let gpu = gpu::choose(&dir);
    let backends = gpu.as_ref().map(gpu::Probe::backends);
    let start_again = gpu.as_ref().is_some_and(|p| !p.tried_all());
    // After a start at login, DriveCraft waits in the tray. On Wayland, it
    // opens no window: the tray opens one.
    let autostart = std::env::args().any(|a| a == autostart::ARG);
    // A start to open a placeholder opens the file, not the window.
    let background = autostart || !open.is_empty();
    let hidden = background && tray::hides_window();
    #[cfg(target_os = "macos")]
    open_documents::install();
    if let Err(e) = file_type::register() {
        eprintln!("Cannot register the file type of the placeholders: {e}");
    }

    // macOS icons keep the margin of the icon grid; on Windows and Linux the
    // tile fills the icon, as in the Crafting Apps.
    #[cfg(target_os = "macos")]
    let icon = art::render(art::APP_ICON, 256);
    #[cfg(not(target_os = "macos"))]
    let icon = art::render(&art::app_icon_tile(), 256);
    let icon = Arc::new(egui::IconData {
        rgba: icon.pixels,
        width: icon.size,
        height: icon.size,
    });
    let options = |visible: bool| eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("DriveCraft")
            // On Linux, the desktop file and the icon have this name.
            .with_app_id(APP_ID)
            .with_inner_size([980.0, 660.0])
            .with_min_inner_size([780.0, 540.0])
            .with_visible(visible)
            .with_icon(icon.clone()),
        wgpu_options: wgpu_options(backends),
        ..Default::default()
    };

    let wake = wake::Wake::new();
    let mut app = App::start(wake.clone(), show_request, gpu, background, open);
    // On Wayland, the tray opens the window, so it comes first. ksni needs
    // no event loop. macOS and Windows make the tray in `App::attach`.
    let mut window = true;
    if !tray::hides_window() {
        app.create_tray();
        window = !(background && app.tray.is_some());
    }
    // eframe keeps its event loop after a run, so a new run opens a new
    // window in the same process. Only on Wayland does a run end before Quit.
    let mut ran_without_window = false;
    let result = loop {
        if window {
            let later = app.windows > 0;
            let visible = !hidden || later;
            // eframe makes the GPU device before `attach`, and a driver can
            // crash there. On Wayland, `run_without_window` can confirm the
            // backend before any window, so each window starts unconfirmed.
            if let Some(gpu) = &mut app.gpu {
                gpu.unconfirm();
            }
            let result = eframe::run_native(
                "DriveCraft",
                options(visible),
                Box::new(|cc| {
                    app.attach(cc);
                    Ok(Box::new(Window(&mut app)))
                }),
            );
            wake.set_window(None);
            if !app.closed_to_tray() {
                break result;
            }
            if let Err(e) = result {
                // The first window: the GPU fallback below starts
                // DriveCraft again. A later one must not stop the sync.
                if !later {
                    break Err(e);
                }
                eprintln!("The window cannot open ({e}). DriveCraft continues in the tray.");
            }
        }
        ran_without_window = true;
        window = app.run_without_window();
        if !window {
            break Ok(());
        }
    };
    app.engine.shutdown();
    // Without a GPU device, eframe returns an error. gpu.txt has no
    // confirmation, so a new start takes the next backend. It needs the lock.
    if let Err(e) = &result
        && start_again
    {
        eprintln!(
            "The window cannot start ({e}). DriveCraft starts again with a different GPU backend."
        );
        drop(guard);
        // After a run without a window (Wayland), the engine has had the
        // files of the arguments for a while: the user can have changed
        // them since. The new start opens the window, with no arguments.
        let args: Vec<_> = if ran_without_window {
            Vec::new()
        } else {
            std::env::args_os().skip(1).collect()
        };
        // In an AppImage, the AppImage file: its mount goes away at this exit.
        if let Ok(exe) = autostart::exe() {
            let _ = std::process::Command::new(exe).args(args).spawn();
        }
    }
    result
}

/// The graphics setup of the window.
/// - `backends`: the choice of `gpu::choose`. None keeps the default of
///   egui-wgpu, which also reads `WGPU_BACKEND`.
/// - All systems: the GPU with the lower power use. An app in the tray must
///   not wake up the discrete GPU of a laptop. `WGPU_POWER_PREF` overrides it.
/// - No limit is higher than the limit of the GPU. egui-wgpu asks for fixed
///   limits, and wgpu then gives no device on a Raspberry Pi 5 (issue #70).
fn wgpu_options(backends: Option<eframe::wgpu::Backends>) -> eframe::WgpuConfiguration {
    use eframe::egui_wgpu::{WgpuSetup, WgpuSetupCreateNew};
    use eframe::wgpu::PowerPreference;

    let mut setup = WgpuSetupCreateNew::without_display_handle();
    if let Some(backends) = backends {
        setup.instance_descriptor.backends = backends;
    }
    if PowerPreference::from_env().is_none() {
        setup.power_preference = PowerPreference::LowPower;
    }
    let describe = setup.device_descriptor.clone();
    setup.device_descriptor = Arc::new(move |adapter| {
        let mut device = describe(adapter);
        device.required_limits = device
            .required_limits
            .or_worse_values_from(&adapter.limits());
        device
    });
    eframe::WgpuConfiguration {
        wgpu_setup: WgpuSetup::CreateNew(setup),
        ..Default::default()
    }
}

#[derive(Clone, PartialEq, Eq)]
enum Page {
    Overview,
    Activity,
    Settings,
    /// The page of one account, by its id.
    Account(String),
    AddAccount,
}

/// The tabs of an account page.
#[derive(Clone, Copy, PartialEq, Eq)]
enum AccountTab {
    Folders,
    Account,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Appearance {
    System,
    Light,
    Dark,
}

impl Appearance {
    fn key(self) -> &'static str {
        match self {
            Appearance::System => "system",
            Appearance::Light => "light",
            Appearance::Dark => "dark",
        }
    }

    fn from_key(key: &str) -> Self {
        match key {
            "light" => Appearance::Light,
            "dark" => Appearance::Dark,
            _ => Appearance::System,
        }
    }

    fn preference(self) -> egui::ThemePreference {
        match self {
            Appearance::System => egui::ThemePreference::System,
            Appearance::Light => egui::ThemePreference::Light,
            Appearance::Dark => egui::ThemePreference::Dark,
        }
    }
}

enum DirNode {
    Loading,
    Loaded(Vec<String>),
    Failed(String),
}

/// The folder tree of one account, as far as the user opened it.
#[derive(Default)]
struct Tree {
    nodes: HashMap<String, DirNode>,
    expanded: HashSet<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EntryKind {
    Success,
    Info,
    Error,
    File(ChangeKind),
}

struct Entry {
    kind: EntryKind,
    /// The id of the account, or None for a message about the app.
    account: Option<String>,
    /// The message, or the file name for a file entry.
    text: String,
    /// The folder of a file entry.
    folder: Option<String>,
    time: String,
}

/// The maximum number of file entries that one report adds to the activity.
const MAX_FILES_PER_SYNC: usize = 200;

/// What a status card and the tray icon show.
#[derive(Clone, PartialEq)]
enum Status {
    Starting,
    Syncing {
        text: String,
        fraction: Option<f32>,
    },
    Error(String),
    /// After a sign-in: the first sync waits for the folder selection.
    ChooseFolders,
    /// The provider ended the sign-in. The sync waits for a new one.
    SignIn,
    UpToDate,
}

/// The form of a sign-in with a password (`SignIn::Password`, and
/// `SignIn::SshKey`).
struct PasswordForm {
    provider: String,
    /// None for a new account, else the account that signs in again.
    account: Option<String>,
    /// The server address (`Provider::field` of an SFTP server), or empty.
    server: String,
    /// The folder on the server that a new SFTP account syncs, or empty.
    folder: String,
    user: String,
    password: String,
    /// The optional code (`SignIn::Password::code`).
    code: String,
}

/// The form of a sign-in with an access key (`SignIn::Keys`, S3), or with
/// an API key (`SignIn::ApiKey`, pixeldrain: only `secret`), or with an app
/// password (`SignIn::AppPassword`, Koofr: `key_id` is the email), or to a
/// network share (`SignIn::Share`, SMB: `endpoint` is the server, `bucket` is
/// the share, and `key_id` is the user name).
struct KeysForm {
    provider: String,
    /// None for a new account, else the account that signs in again. Then
    /// the form has only the keys: the server and the bucket stay.
    account: Option<String>,
    endpoint: String,
    region: String,
    /// The bucket, with an optional folder: "bucket/folder".
    bucket: String,
    key_id: String,
    secret: String,
}

impl KeysForm {
    fn new(provider: &str, account: Option<String>) -> KeysForm {
        KeysForm {
            provider: provider.to_string(),
            account,
            endpoint: String::new(),
            region: String::new(),
            bucket: String::new(),
            key_id: String::new(),
            secret: String::new(),
        }
    }
}

/// The state of the sign-out dialog.
struct SignOut {
    account: String,
    /// True: move the folder to the Trash after a last sync.
    trash: bool,
    /// The hidden folders with files (`Account::hidden_folders_with_files`),
    /// read once when the dialog opens. They go to the Trash too.
    hidden: Vec<String>,
}

/// The sync that runs now.
struct Syncing {
    account: String,
    text: String,
    fraction: Option<f32>,
    /// The files that transfer now.
    current: Vec<Transfer>,
}

/// The folder that a folder dialog changes.
#[derive(Clone, Debug, PartialEq)]
enum FolderFor {
    /// The local folder of the account with this id.
    Account(String),
    /// The parent folder of the folders of new accounts.
    NewAccounts,
}

struct App {
    engine: EngineHandle,
    /// The downloads of placeholders that run now.
    downloads: Vec<DownloadProgress>,
    /// The account folders of the right-click items (`file_type::register_menu`).
    menu_dirs: Option<Vec<PathBuf>>,
    /// Their progress bars in Finder.
    #[cfg(target_os = "macos")]
    finder_progress: finder_progress::FinderProgress,
    tray: Option<Tray>,
    tray_rx: Receiver<TrayAction>,
    /// The sender for the tray, until `create_tray` uses it.
    tray_tx: Option<Sender<TrayAction>>,
    /// Wakes the window, or `run_without_window`.
    wake: Arc<wake::Wake>,
    /// True after a start at login.
    autostart: bool,
    /// The windows that this run opened. On Wayland, each close of the
    /// window destroys it, and the tray opens a new one.
    windows: u32,
    quitting: bool,
    /// True while the window is on screen. On macOS, DriveCraft has a Dock
    /// icon only then. `dock_icon` is the state that macOS has now.
    window_visible: bool,
    /// True while the window has the focus, and the moment it lost it.
    /// A click on the tray icon can take the focus first, so the toggle
    /// looks a moment back.
    window_focused: bool,
    focus_lost: Option<std::time::Instant>,
    dock_icon: Option<bool>,
    app_icon: Option<egui::TextureHandle>,

    page: Page,
    account_tab: AccountTab,
    appearance: Appearance,

    fatal: Option<String>,
    rclone: Option<(String, PathBuf)>,
    settings: Option<Settings>,
    /// The step of the sign-in that runs.
    sign_in: SignInStep,
    /// The password form, while it is open.
    password_form: Option<PasswordForm>,
    /// The access key form (S3), while it is open.
    keys_form: Option<KeysForm>,
    /// The answer to `SignInStep::Question`, while the user types it.
    sign_in_answer: String,
    /// True from a sign-in command for a new account until its first
    /// error without an account, or until the account is added. Such an
    /// error in that time is about the sign-in.
    adding: bool,
    /// The last error of a sign-in to a new account. The welcome page has
    /// no Activity, so the provider buttons show it.
    add_error: Option<String>,
    /// A newer release, until the user selects "Not now".
    update: Option<drivecraft_core::update::Update>,
    /// Per account, by id.
    trees: HashMap<String, Tree>,
    storage: HashMap<String, (u64, u64)>,
    /// The accounts whose provider does not report the storage use.
    no_storage: HashSet<String>,
    /// The top-level local folders that do not sync yet. Overview asks
    /// if each one syncs.
    new_folders: HashMap<String, Vec<String>>,
    errors: HashMap<String, String>,
    last_sync: HashMap<String, String>,

    syncing: Option<Syncing>,
    /// The accounts that the user wants to sync now (`Command::SyncAccount`)
    /// while a different account syncs, until their sync starts or ends.
    sync_waiting: HashSet<String>,
    activity: VecDeque<Entry>,

    /// The settings that the engine has, with the last change of this page.
    /// Only the user changes them, so an older answer of the engine cannot
    /// bring an old value back.
    prefs: Prefs,
    /// The number field of Settings that the user edits (in the last frame).
    editing_number: Option<egui::Id>,

    // The forms.
    form_interval: u64,
    /// The upload and the download limit, in KiB for each second.
    form_limits: [u64; 2],
    /// The account name in the Account tab, while the user edits it.
    form_name: Option<(String, String)>,
    /// The account that waits for a second click on "Sign out".
    /// The sign-out dialog, while it is open.
    sign_out: Option<SignOut>,
    /// The tab of the About dialog, while it is open.
    about: Option<about::AboutTab>,
    /// The account whose conflict window is open (`Account::conflicts`).
    conflicts_open: Option<String>,
    /// A provider that needs a value before the sign-in, and the value.
    add_field: Option<(String, String)>,

    /// The requests of later starts to show the window. None in tests.
    show_request: Option<instance::ShowRequest>,
    /// The GPU backend of this run, until the window works with it.
    gpu: Option<gpu::Probe>,
    /// The frames since the window opened last.
    gpu_frames: u32,
    started: std::time::Instant,
    /// The GPU backend for the settings page, for example "DirectX 12".
    gpu_name: Option<&'static str>,
    /// True in the real app: it registers the start at login. Tests do not.
    manage_autostart: bool,
    /// The state of the start at login that this run registered last.
    autostart_applied: Option<bool>,
    /// The folder dialogs. Each request says which folder it changes.
    dialogs: craft_dialogs::Dialogs<FolderFor>,
}

impl App {
    /// Starts the engine. This runs once, before the first window.
    fn start(
        wake: Arc<wake::Wake>,
        show_request: Option<instance::ShowRequest>,
        gpu: Option<gpu::Probe>,
        autostart: bool,
        open: Vec<(FileAction, PathBuf)>,
    ) -> Self {
        let stored = stored_values();
        let appearance = stored
            .get("appearance")
            .map(|k| Appearance::from_key(k))
            .unwrap_or(Appearance::System);
        // Before the engine starts: it makes its messages in this language.
        if let Some(code) = stored.get("language") {
            i18n::set_language(code);
        }

        let build_rclone = drivecraft_rclone_bundle::path();
        let engine = drivecraft_core::spawn(wake.callback(), Some(build_rclone));
        send_files(&engine, open);

        let (tray_tx, tray_rx) = channel();
        let mut app = App::from_parts(engine, None, tray_rx, appearance);
        app.tray_tx = Some(tray_tx);
        app.autostart = autostart;
        app.show_request = show_request;
        app.gpu = gpu;
        app.manage_autostart = true;
        let dialogs_wake = wake.callback();
        app.dialogs = craft_dialogs::Dialogs::new(craft_dialogs::Wake::new(move || dialogs_wake()));
        app.wake = wake;
        app
    }

    /// Makes the tray icon, once. macOS and Windows need the event loop of
    /// the window for it; ksni on Linux runs on its own thread.
    fn create_tray(&mut self) {
        let Some(tx) = self.tray_tx.take() else {
            return;
        };
        #[cfg(target_os = "macos")]
        {
            let (tx, wake) = (tx.clone(), self.wake.callback());
            open_documents::on_about(move || {
                let _ = tx.send(TrayAction::About);
                wake();
            });
        }
        match tray::create(self.wake.callback(), tx) {
            Ok(t) => self.tray = Some(t),
            Err(e) => eprintln!("No tray icon: {e}"),
        }
    }

    /// Sets up a new window: its egui context is new.
    fn attach(&mut self, cc: &eframe::CreationContext<'_>) {
        theme::install(&cc.egui_ctx);
        cc.egui_ctx.set_theme(self.appearance.preference());
        self.wake.set_window(Some(cc.egui_ctx.clone()));
        self.app_icon = None;
        self.create_tray();
        let first = self.windows == 0;
        self.windows += 1;
        // macOS sent the placeholders of a double-click before the window
        // opened: as for a start at login, the window stays hidden.
        #[cfg(target_os = "macos")]
        let autostart = self.autostart || open_documents::pending();
        #[cfg(not(target_os = "macos"))]
        let autostart = self.autostart;
        // Without a tray icon, a hidden window cannot open again.
        let hidden = first && autostart && tray::hides_window() && self.tray.is_some();
        if !hidden {
            cc.egui_ctx
                .send_viewport_cmd(ViewportCommand::Visible(true));
        }
        self.window_visible = !hidden;
        self.window_focused = false;
        self.focus_lost = None;
        // The backend counts as confirmed only after some frames (`main`
        // unconfirms it before each window).
        self.gpu_frames = 0;
        self.gpu_name = cc
            .wgpu_render_state
            .as_ref()
            .map(|s| gpu::display_name(s.adapter.get_info().backend));
    }

    fn from_parts(
        engine: EngineHandle,
        tray: Option<Tray>,
        tray_rx: Receiver<TrayAction>,
        appearance: Appearance,
    ) -> Self {
        let prefs = Prefs::from_settings(&Settings::default());
        App {
            engine,
            downloads: Vec::new(),
            menu_dirs: None,
            #[cfg(target_os = "macos")]
            finder_progress: Default::default(),
            tray,
            tray_rx,
            tray_tx: None,
            wake: wake::Wake::new(),
            autostart: false,
            windows: 0,
            quitting: false,
            window_visible: true,
            window_focused: false,
            focus_lost: None,
            dock_icon: None,
            app_icon: None,
            page: Page::Overview,
            account_tab: AccountTab::Folders,
            appearance,
            fatal: None,
            rclone: None,
            settings: None,
            sign_in: SignInStep::Idle,
            password_form: None,
            keys_form: None,
            sign_in_answer: String::new(),
            adding: false,
            add_error: None,
            update: None,
            trees: HashMap::new(),
            storage: HashMap::new(),
            no_storage: HashSet::new(),
            new_folders: HashMap::new(),
            errors: HashMap::new(),
            last_sync: HashMap::new(),
            syncing: None,
            sync_waiting: HashSet::new(),
            activity: VecDeque::new(),
            form_interval: prefs.sync_interval_minutes,
            form_limits: [prefs.upload_limit_kib, prefs.download_limit_kib],
            prefs,
            editing_number: None,
            form_name: None,
            sign_out: None,
            about: None,
            conflicts_open: None,
            add_field: None,
            show_request: None,
            gpu: None,
            gpu_frames: 0,
            started: std::time::Instant::now(),
            gpu_name: None,
            manage_autostart: false,
            autostart_applied: None,
            dialogs: craft_dialogs::Dialogs::new(craft_dialogs::Wake::none()),
        }
    }

    fn app_icon(&mut self, ctx: &egui::Context) -> egui::TextureHandle {
        self.app_icon
            .get_or_insert_with(|| {
                let icon = art::render(art::APP_ICON, 192);
                let image =
                    egui::ColorImage::from_rgba_unmultiplied([icon.size as usize; 2], &icon.pixels);
                ctx.load_texture("app-icon", image, egui::TextureOptions::LINEAR)
            })
            .clone()
    }

    fn accounts(&self) -> &[Account] {
        self.settings
            .as_ref()
            .map(|s| s.accounts.as_slice())
            .unwrap_or_default()
    }

    fn account(&self, id: &str) -> Option<&Account> {
        self.accounts().iter().find(|a| a.id == id)
    }

    /// The name of an account for the UI. A removed account shows its id.
    fn account_name(&self, id: &str) -> String {
        self.account(id)
            .map_or_else(|| id.to_string(), |a| a.name.clone())
    }

    /// The answers of the folder dialogs of "Change…": in the Account tab,
    /// and for the folder of new accounts in Settings.
    fn handle_dialogs(&mut self) {
        for (target, answer) in self.dialogs.take_answers() {
            let id = match target {
                FolderFor::Account(id) => id,
                FolderFor::NewAccounts => {
                    match answer {
                        craft_dialogs::Answer::Paths(paths) => {
                            if let Some(dir) = paths.into_iter().next() {
                                self.engine.send(Command::SetAccountsFolder(Some(dir)));
                            }
                        }
                        craft_dialogs::Answer::Unavailable(error) => self.add_activity(
                            EntryKind::Error,
                            None,
                            tf(
                                "Cannot open the folder selection: {error}",
                                &[("error", &error)],
                            ),
                        ),
                        _ => {}
                    }
                    continue;
                }
            };
            match answer {
                craft_dialogs::Answer::Paths(paths) => {
                    // The account can be gone, or have a new name, since the
                    // dialog opened.
                    let account = self
                        .settings
                        .as_ref()
                        .and_then(|s| s.accounts.iter().find(|a| a.id == id));
                    if let (Some(account), Some(dir)) = (account, paths.into_iter().next()) {
                        self.engine.send(Command::UpdateAccount {
                            account: id,
                            name: account.name.clone(),
                            local_dir: dir,
                        });
                    }
                }
                craft_dialogs::Answer::Unavailable(error) => self.add_activity(
                    EntryKind::Error,
                    Some(id),
                    tf(
                        "Cannot open the folder selection: {error}",
                        &[("error", &error)],
                    ),
                ),
                _ => {}
            }
        }
    }

    fn add_activity(&mut self, kind: EntryKind, account: Option<String>, text: String) {
        self.push_entry(kind, account, text, None);
    }

    fn push_entry(
        &mut self,
        kind: EntryKind,
        account: Option<String>,
        text: String,
        folder: Option<String>,
    ) {
        let time = now_hhmm();
        // The same entry again only updates the time, so periodic syncs
        // do not fill the list.
        if let Some(last) = self.activity.front_mut()
            && last.kind == kind
            && last.account == account
            && last.text == text
            && last.folder == folder
        {
            last.time = time;
            return;
        }
        self.activity.push_front(Entry {
            kind,
            account,
            text,
            folder,
            time,
        });
        self.activity.truncate(1000);
    }

    /// Adds one entry for each changed file. The newest entry is on top,
    /// so the files go in reverse order to show them sorted by path.
    fn add_files(&mut self, account: &str, changes: Vec<FileChange>) {
        let extra = changes.len().saturating_sub(MAX_FILES_PER_SYNC);
        if extra > 0 {
            let text = tn(extra, "{n} more file changed.", "{n} more files changed.");
            self.add_activity(EntryKind::Info, Some(account.to_string()), text);
        }
        for change in changes.into_iter().take(MAX_FILES_PER_SYNC).rev() {
            let (folder, name) = match change.path.rsplit_once('/') {
                Some((folder, name)) => (folder.to_string(), name.to_string()),
                None => (String::new(), change.path),
            };
            self.push_entry(
                EntryKind::File(change.kind),
                Some(account.to_string()),
                name,
                Some(folder),
            );
        }
    }

    fn handle_events(&mut self) {
        while let Ok(ev) = self.engine.rx.try_recv() {
            match ev {
                Event::Started {
                    rclone_version,
                    rclone_path,
                } => self.rclone = Some((rclone_version, rclone_path)),
                Event::Fatal(e) => self.fatal = Some(e),
                Event::Settings(s) => self.apply_settings(s),
                Event::SignIn(step) => {
                    if !matches!(step, SignInStep::Question { .. }) {
                        self.sign_in_answer.clear();
                    }
                    // The login page of a Login Flow sign-in (Nextcloud). The
                    // engine sends it once.
                    if let SignInStep::Browser { url: Some(url), .. } = &step {
                        open_url(url);
                    }
                    // A new try of a sign-in to a new account.
                    if !step.is_idle() && step.account().is_none() {
                        self.add_error = None;
                    }
                    self.sign_in = step;
                }
                Event::Dir {
                    account,
                    path,
                    result,
                } => {
                    let node = match result {
                        Ok(children) => DirNode::Loaded(children),
                        Err(e) => DirNode::Failed(e),
                    };
                    self.trees
                        .entry(account)
                        .or_default()
                        .nodes
                        .insert(path, node);
                }
                Event::About {
                    account,
                    used,
                    total,
                } => match used.zip(total) {
                    Some(u) => {
                        self.no_storage.remove(&account);
                        self.storage.insert(account, u);
                    }
                    None => {
                        self.storage.remove(&account);
                        self.no_storage.insert(account);
                    }
                },
                Event::SyncProgress {
                    account,
                    text,
                    fraction,
                    current,
                } => {
                    self.sync_waiting.remove(&account);
                    self.syncing = Some(Syncing {
                        account,
                        text,
                        fraction,
                        current,
                    });
                }
                Event::SyncFinished {
                    account,
                    ok,
                    message,
                } => {
                    if self.syncing.as_ref().is_some_and(|s| s.account == account) {
                        self.syncing = None;
                    }
                    self.sync_waiting.remove(&account);
                    if ok {
                        self.errors.remove(&account);
                        self.last_sync.insert(account.clone(), now_hhmm());
                        self.add_activity(EntryKind::Success, Some(account), message);
                    } else {
                        self.errors.insert(account.clone(), message.clone());
                        self.add_activity(EntryKind::Error, Some(account), message);
                    }
                }
                Event::FilesChanged { account, changes } => self.add_files(&account, changes),
                Event::NewLocalFolders { account, names } => {
                    self.new_folders.insert(account, names);
                }
                Event::Log { account, text } => self.add_activity(EntryKind::Info, account, text),
                Event::UpdateAvailable(update) => self.update = Some(update),
                // The downloaded file opens with its default program; a
                // folder opens in the file manager.
                Event::PlaceholderOpened { path, .. } => open_in_file_manager(&path),
                Event::Downloads(list) => {
                    self.downloads = list;
                    #[cfg(target_os = "macos")]
                    {
                        let files: Vec<(PathBuf, u64, u64)> = self
                            .downloads
                            .iter()
                            .filter_map(|d| {
                                let a = self.account(&d.account)?;
                                let placeholder =
                                    format!("{}{}", d.path, drivecraft_core::ondemand::SUFFIX);
                                Some((a.local_dir.join(placeholder), d.done, d.total.unwrap_or(0)))
                            })
                            .collect();
                        self.finder_progress.update(&files);
                    }
                }
                Event::Error { account, text } => {
                    // Only the first one: a later error without an account
                    // (for example, from Settings) is not about the sign-in.
                    if self.adding && account.is_none() {
                        self.adding = false;
                        self.add_error = Some(text.clone());
                    }
                    self.add_activity(EntryKind::Error, account, text);
                }
            }
        }
    }

    /// New settings from the engine. A new account opens its page, so the
    /// user chooses its folders first.
    fn apply_settings(&mut self, s: Settings) {
        // The right-click items of Windows apply to the account folders.
        let dirs: Vec<PathBuf> = s.accounts.iter().map(|a| a.local_dir.clone()).collect();
        if self.menu_dirs.as_ref() != Some(&dirs) {
            if let Err(e) = file_type::register_menu(&dirs) {
                eprintln!("Cannot register the right-click items: {e}");
            }
            self.menu_dirs = Some(dirs);
        }
        let first = self.settings.is_none();
        let old: HashSet<String> = self.accounts().iter().map(|a| a.id.clone()).collect();
        let added = s
            .accounts
            .iter()
            .find(|a| !old.contains(&a.id) && (!first || a.awaiting_selection));
        if let Some(a) = added {
            self.adding = false;
            self.add_error = None;
            self.page = Page::Account(a.id.clone());
            self.account_tab = AccountTab::Folders;
        }
        if first {
            self.prefs = Prefs::from_settings(&s);
            self.reset_numbers();
        }
        // Forget the state of removed accounts.
        let ids: HashSet<String> = s.accounts.iter().map(|a| a.id.clone()).collect();
        self.trees.retain(|k, _| ids.contains(k));
        self.storage.retain(|k, _| ids.contains(k));
        self.no_storage.retain(|k| ids.contains(k));
        self.new_folders.retain(|k, _| ids.contains(k));
        self.errors.retain(|k, _| ids.contains(k));
        // The sign-in form of a removed account: it would block the forms of
        // the other accounts, and nothing could close it.
        let removed = |account: Option<&String>| account.is_some_and(|id| !ids.contains(id));
        if removed(self.password_form.as_ref().and_then(|f| f.account.as_ref())) {
            self.password_form = None;
        }
        if removed(self.keys_form.as_ref().and_then(|f| f.account.as_ref())) {
            self.keys_form = None;
        }
        if let Page::Account(id) = &self.page
            && !ids.contains(id)
        {
            self.page = Page::Overview;
        }
        self.settings = Some(s);
        self.apply_autostart();
    }

    /// Registers or removes the start at login. DriveCraft registers only
    /// while at least one account exists: without an account, a start at
    /// login has nothing to sync.
    fn apply_autostart(&mut self) {
        let Some(s) = &self.settings else {
            return;
        };
        if !self.manage_autostart || !autostart::supported() {
            return;
        }
        let wanted = s.start_at_login && !s.accounts.is_empty();
        if self.autostart_applied == Some(wanted) {
            return;
        }
        self.autostart_applied = Some(wanted);
        if let Err(e) = autostart::set(wanted) {
            let text = tf(
                "Cannot change the start at login: {error}",
                &[("error", &e)],
            );
            self.add_activity(EntryKind::Error, None, text);
        }
    }

    /// The status of one account.
    fn account_status(&self, id: &str) -> Status {
        if let Some(s) = self.syncing.as_ref().filter(|s| s.account == id) {
            return Status::Syncing {
                text: s.text.clone(),
                fraction: s.fraction,
            };
        }
        if self.account(id).is_some_and(|a| a.needs_sign_in) {
            return Status::SignIn;
        }
        if let Some(e) = self.errors.get(id) {
            return Status::Error(e.clone());
        }
        if self.account(id).is_some_and(|a| a.awaiting_selection) {
            return Status::ChooseFolders;
        }
        Status::UpToDate
    }

    /// Syncs one account now (issue #31). While a different account syncs,
    /// it waits for the end of that sync.
    fn sync_account(&mut self, id: &str) {
        if self.syncing.as_ref().is_some_and(|s| s.account != id) {
            self.sync_waiting.insert(id.to_string());
        }
        self.engine.send(Command::SyncAccount(id.to_string()));
    }

    /// The status of the app: a sync that runs, else the first problem.
    fn status(&self) -> Status {
        if self.settings.is_none() {
            return Status::Starting;
        }
        let all: Vec<Status> = self
            .accounts()
            .iter()
            .map(|a| self.account_status(&a.id))
            .collect();
        all.iter()
            .find(|s| matches!(s, Status::Syncing { .. }))
            .or_else(|| all.iter().find(|s| matches!(s, Status::SignIn)))
            .or_else(|| all.iter().find(|s| matches!(s, Status::Error(_))))
            .or_else(|| all.iter().find(|s| matches!(s, Status::ChooseFolders)))
            .cloned()
            .unwrap_or(Status::UpToDate)
    }

    /// The folder that "Open DriveCraft folder" opens: the folder of new
    /// accounts (`~/DriveCraft` by default), or the folder of the only
    /// account if it is somewhere else.
    fn drive_folder(&self) -> Option<PathBuf> {
        let root = self.settings.as_ref()?.accounts_root(&dirs_home()?);
        match self.accounts() {
            [] => None,
            [only] if !only.local_dir.starts_with(&root) => Some(only.local_dir.clone()),
            _ => Some(root),
        }
    }

    fn show_window(&mut self, ctx: &egui::Context) {
        // A driver can crash when the window draws, so the backend counts
        // as confirmed again only after some frames.
        if let Some(gpu) = &mut self.gpu {
            gpu.unconfirm();
        }
        self.gpu_frames = 0;
        self.window_visible = true;
        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(ViewportCommand::Focus);
        // On Wayland, winit cannot unminimize or focus a window. It can ask
        // the compositor for attention: the compositor shows the window, or
        // marks it in the taskbar.
        if !tray::hides_window() {
            ctx.send_viewport_cmd(ViewportCommand::RequestUserAttention(
                egui::UserAttentionType::Critical,
            ));
        }
    }

    /// Hides the window. DriveCraft continues in the tray. On Wayland, winit
    /// cannot hide a window, so there the window closes, and DriveCraft
    /// continues without it (`run_without_window`).
    fn hide_window(&mut self, ctx: &egui::Context) {
        self.save_numbers();
        if tray::hides_window() {
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            self.window_visible = false;
        } else {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    /// True when an end of the window is a close to the tray: on Wayland
    /// with a tray, until Quit. DriveCraft then continues without a window
    /// (`run_without_window`).
    fn closed_to_tray(&self) -> bool {
        !tray::hides_window() && self.tray.is_some() && !self.quitting
    }

    /// True when the window is on screen and in front.
    fn window_in_front(&self, ctx: &egui::Context) -> bool {
        let minimized = ctx.input(|i| i.viewport().minimized).unwrap_or(false);
        self.window_visible
            && !minimized
            && (self.window_focused
                || self
                    .focus_lost
                    .is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(1)))
    }

    fn handle_tray(&mut self, ctx: &egui::Context) {
        // A change of focus repaints, so this sees each change at once.
        let focused = ctx.input(|i| i.viewport().focused).unwrap_or(false);
        if self.window_focused && !focused {
            self.focus_lost = Some(std::time::Instant::now());
        }
        self.window_focused = focused;
        while let Ok(action) = self.tray_rx.try_recv() {
            match action {
                TrayAction::Toggle if self.window_in_front(ctx) => self.hide_window(ctx),
                TrayAction::Toggle | TrayAction::Open => self.show_window(ctx),
                TrayAction::About => {
                    self.about = Some(about::AboutTab::About);
                    self.show_window(ctx);
                }
                TrayAction::Quit => {
                    self.quitting = true;
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
                other => self.tray_command(other),
            }
        }

        // Closing the window hides it. DriveCraft continues in the tray. On
        // Wayland, the window closes, and DriveCraft continues without it
        // (`closed_to_tray`). Without a tray, closing it stops DriveCraft.
        if ctx.input(|i| i.viewport().close_requested())
            && self.tray.is_some()
            && !self.quitting
            && tray::hides_window()
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.hide_window(ctx);
        }
        if self.dock_icon != Some(self.window_visible) {
            set_dock_icon(self.window_visible);
            self.dock_icon = Some(self.window_visible);
        }
        self.update_tray();
    }

    /// The tray actions that need no window.
    fn tray_command(&mut self, action: TrayAction) {
        match action {
            TrayAction::SyncNow => self.engine.send(Command::SyncNow),
            TrayAction::OpenDrive => {
                if let Some(dir) = self.drive_folder() {
                    let _ = std::fs::create_dir_all(&dir);
                    open_in_file_manager(&dir);
                }
            }
            TrayAction::Toggle | TrayAction::Open | TrayAction::About | TrayAction::Quit => {}
        }
    }

    /// Shows the state of the sync on the tray icon.
    fn update_tray(&mut self) {
        let (state, text) = match self.status() {
            Status::Starting => (TrayState::Idle, t("Starting…")),
            Status::Syncing { .. } => (TrayState::Syncing, t("Syncing…")),
            Status::Error(_) => (TrayState::Error, t("Sync problem")),
            Status::ChooseFolders => (TrayState::Idle, t("Choose your folders")),
            Status::SignIn => (TrayState::Error, t("Sign in again")),
            Status::UpToDate => (TrayState::UpToDate, t("Up to date")),
        };
        // A placeholder download shows as a sync when nothing else does.
        let downloading = tn(
            self.downloads.len(),
            "Downloading {n} file",
            "Downloading {n} files",
        );
        let (state, text) = match state {
            TrayState::UpToDate | TrayState::Idle if !self.downloads.is_empty() => {
                (TrayState::Syncing, downloading.as_str())
            }
            _ => (state, text),
        };
        let state = if self.fatal.is_some() {
            TrayState::Error
        } else {
            state
        };
        if let Some(tray) = &mut self.tray {
            tray.set_state(state, text);
        }
    }

    /// Changes the settings of the app, and saves them.
    fn change_prefs(&mut self, change: impl FnOnce(&mut Prefs)) {
        change(&mut self.prefs);
        self.engine.send(Command::UpdatePrefs(self.prefs.clone()));
    }

    /// The number fields of Settings show the saved values again.
    fn reset_numbers(&mut self) {
        self.form_interval = self.prefs.sync_interval_minutes;
        self.form_limits = [self.prefs.upload_limit_kib, self.prefs.download_limit_kib];
    }

    /// Saves the number fields of Settings, if the user changed them.
    fn save_numbers(&mut self) {
        let (interval, [upload, download]) = (self.form_interval, self.form_limits);
        let mut new = self.prefs.clone();
        new.sync_interval_minutes = interval;
        new.upload_limit_kib = upload;
        new.download_limit_kib = download;
        if new != self.prefs {
            self.change_prefs(|p| *p = new);
        }
    }

    fn draw(&mut self, ui: &mut egui::Ui) {
        // The Settings page sets it again. So a number is saved when the
        // user leaves the field, and also when the page changes.
        let edited = self.editing_number.take();
        bidi::apply(ui);
        if let Some(err) = self.fatal.clone() {
            pages::fatal(self, ui, &err);
        } else if self
            .settings
            .as_ref()
            .is_some_and(|s| s.accounts.is_empty())
        {
            pages::welcome(self, ui);
        } else {
            pages::main_layout(self, ui);
        }
        about::dialog(self, ui);
        if self.editing_number.is_none() || (edited.is_some() && edited != self.editing_number) {
            self.save_numbers();
        }
    }

    fn set_appearance(&mut self, ctx: &egui::Context, a: Appearance) {
        self.appearance = a;
        ctx.set_theme(a.preference());
    }

    /// Runs DriveCraft without a window, after a close on Wayland: the
    /// engine and the tray continue. Returns true when the window must open
    /// again (the tray, or a second start), false at Quit.
    fn run_without_window(&mut self) -> bool {
        self.window_visible = false;
        loop {
            // The show requests of a second start come without a wake.
            self.wake.wait(std::time::Duration::from_secs(1));
            self.handle_events();
            self.handle_dialogs();
            let mut open = false;
            while let Ok(action) = self.tray_rx.try_recv() {
                match action {
                    TrayAction::Toggle | TrayAction::Open => open = true,
                    TrayAction::About => {
                        self.about = Some(about::AboutTab::About);
                        open = true;
                    }
                    TrayAction::Quit => {
                        self.quitting = true;
                        // A normal exit: the backend did not crash.
                        if let Some(gpu) = &mut self.gpu {
                            gpu.confirm();
                        }
                        return false;
                    }
                    other => self.tray_command(other),
                }
            }
            open |= self.take_show_request();
            self.confirm_hidden_gpu();
            self.update_tray();
            if open {
                return true;
            }
        }
    }

    /// The requests of a later start: its files go to the engine. True when
    /// it asks to show the window.
    fn take_show_request(&mut self) -> bool {
        let Some(request) = &mut self.show_request else {
            return false;
        };
        let show = request.take();
        send_files(&self.engine, request.take_open());
        show
    }

    /// A hidden window draws nothing. The GPU device works if the app runs
    /// for some seconds.
    fn confirm_hidden_gpu(&mut self) {
        if !self.window_visible
            && self.started.elapsed() > std::time::Duration::from_secs(5)
            && let Some(gpu) = &mut self.gpu
        {
            gpu.confirm();
        }
    }
}

/// The values that `App::save` keeps in the eframe storage. DriveCraft reads
/// them before the first window: the engine makes its messages in the
/// language, and on Wayland a start at login opens no window. eframe writes
/// the file with `ron`, as a map of strings.
fn stored_values() -> HashMap<String, String> {
    eframe::storage_dir(APP_ID)
        .and_then(|dir| std::fs::read_to_string(dir.join("app.ron")).ok())
        .and_then(|text| ron::from_str(&text).ok())
        .unwrap_or_default()
}

fn dirs_home() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from)
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_events();
        self.handle_dialogs();
        self.handle_tray(ctx);
        // A second start of DriveCraft asks this one to show its window.
        if self.show_request.is_some() {
            if self.take_show_request() {
                self.show_window(ctx);
            }
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }
        #[cfg(target_os = "macos")]
        {
            let opened = open_documents::take();
            if !opened.is_empty() && !self.window_visible {
                // macOS brings DriveCraft to the front with the event, but
                // its window is hidden: the focus goes back to Finder, which
                // shows the progress of the download.
                open_documents::give_focus_back();
            }
            send_files(&self.engine, opened);
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }
        self.confirm_hidden_gpu();
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        // eframe shows the window after its first frame. On X11, egui draws a
        // hidden window at the start (it knows no occlusion yet), so the
        // window would show after a start at login. eframe applies this
        // command after its own show, in the same frame.
        if !self.window_visible {
            ui.ctx().send_viewport_cmd(ViewportCommand::Visible(false));
        }
        self.draw(ui);
        // The dialogs that this frame asked for, with the window as parent.
        self.dialogs.show_pending(Some(&*frame));
        // The third frame on screen: the first two were drawn without a
        // crash of the driver.
        if self.window_visible
            && let Some(gpu) = &mut self.gpu
        {
            self.gpu_frames += 1;
            if self.gpu_frames >= 3 && !gpu.is_confirmed() {
                gpu.confirm();
            }
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        storage.set_string("appearance", self.appearance.key().to_string());
        storage.set_string("language", i18n::selected());
    }

    fn on_exit(&mut self) {
        // A normal exit: the backend did not crash.
        if let Some(gpu) = &mut self.gpu {
            gpu.confirm();
        }
        self.save_numbers();
        // On Wayland, a close ends only the window. On macOS, eframe does
        // not return after Command-Q, so the engine stops here.
        if !self.closed_to_tray() {
            self.engine.shutdown();
        }
    }
}

/// The eframe app of one window. The `App` lives longer: on Wayland, the
/// tray opens a new window after a close.
struct Window<'a>(&'a mut App);

impl eframe::App for Window<'_> {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        eframe::App::logic(self.0, ctx, frame);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        eframe::App::ui(self.0, ui, frame);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::App::save(self.0, storage);
    }

    fn on_exit(&mut self) {
        eframe::App::on_exit(self.0);
    }
}

/// On macOS, shows the Dock icon while the window is open, so the window
/// is in Command-Tab and has a menu bar. With the window closed,
/// DriveCraft is only in the menu bar, like OneDrive.
#[cfg(target_os = "macos")]
fn set_dock_icon(visible: bool) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
    // `logic` runs on the main thread, so this is always Some.
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let policy = if visible {
        NSApplicationActivationPolicy::Regular
    } else {
        NSApplicationActivationPolicy::Accessory
    };
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(policy);
    if visible {
        // After `open_documents::give_focus_back`, macOS keeps the app
        // hidden: its windows show only after `unhide:`.
        app.unhide(None);
    }
}

#[cfg(not(target_os = "macos"))]
fn set_dock_icon(_visible: bool) {}

/// Sends the files of a double-click or a right-click item to the engine.
fn send_files(engine: &EngineHandle, files: Vec<(FileAction, PathBuf)>) {
    let (mut free, mut download) = (Vec::new(), Vec::new());
    for (action, path) in files {
        match action {
            FileAction::Open => engine.send(Command::OpenPlaceholder(path)),
            FileAction::FreeUp => free.push(path),
            FileAction::Download => download.push(path),
        }
    }
    if !free.is_empty() {
        engine.send(Command::FreeUpFiles(free));
    }
    if !download.is_empty() {
        engine.send(Command::DownloadFiles(download));
    }
}

fn now_hhmm() -> String {
    jiff::ZonedDateTime::now().strftime("%H:%M").to_string()
}

pub fn file_manager_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "Finder"
    } else if cfg!(windows) {
        t("File Explorer")
    } else {
        t("Files")
    }
}

/// Opens a web page in the default browser.
pub fn open_url(url: &str) {
    let program = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(windows) {
        "explorer"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(program).arg(url).spawn();
}

pub fn open_in_file_manager(path: &Path) {
    let program = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(windows) {
        "explorer"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(program).arg(path).spawn();
}

/// Renders each page with demo data to `target/screenshots/*.png`.
/// Run it with `cargo test -p drivecraft screenshots -- --ignored`.
#[cfg(test)]
mod preview {
    use super::*;
    use drivecraft_core::engine::progress_text;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    /// The Add account page while a kDrive and a OneDrive sign-in wait for
    /// the choice of a drive.
    fn choose_drive_demos() -> Vec<(&'static str, App)> {
        let drive = |id: &str, name: &str| drivecraft_core::signin::Drive {
            id: id.into(),
            name: name.into(),
        };
        let choose = |provider: &str, drives| {
            let mut app = demo_app(Page::AddAccount);
            app.sign_in = SignInStep::Choose {
                account: None,
                provider: provider.into(),
                drives,
            };
            app
        };
        vec![
            (
                "add-account-kdrive",
                choose(
                    "kdrive",
                    vec![
                        drive("1111111", "someone@example.com"),
                        drive("1234567", "Example Company"),
                    ],
                ),
            ),
            (
                "add-account-onedrive-drives",
                choose(
                    "onedrive",
                    vec![
                        drive("b!mine", t("Your OneDrive")),
                        drive("b!team", "Team Documents"),
                    ],
                ),
            ),
        ]
    }

    /// The access key form of S3: a new account, a value that is not valid,
    /// and an account that signs in again. The API key form of pixeldrain,
    /// the app password form of Koofr, the share form of SMB,
    /// and the Google app form of Google Drive: a new account, and an
    /// account that signs in again.
    fn keys_form_demos() -> Vec<(&'static str, App)> {
        let mut new = demo_app(Page::AddAccount);
        new.keys_form = Some(KeysForm {
            endpoint: "s3.eu-central-1.amazonaws.com".into(),
            bucket: "photos/2026".into(),
            key_id: "AKIAIOSFODNN7EXAMPLE".into(),
            secret: "secret".into(),
            ..KeysForm::new("s3", None)
        });
        let mut invalid = demo_app(Page::AddAccount);
        invalid.keys_form = Some(KeysForm {
            endpoint: "http://s3.example.com".into(),
            ..KeysForm::new("s3", None)
        });
        let mut again = demo_app(Page::Account("s3".into()));
        if let Some(s) = &mut again.settings {
            s.accounts.push(Account {
                id: "s3".into(),
                name: "S3".into(),
                provider: "s3".into(),
                remote_path: "photos/2026".into(),
                local_dir: PathBuf::from("/home/demo/DriveCraft/S3"),
                needs_resync: false,
                needs_sign_in: true,
                ..Account::default()
            });
        }
        again.account_tab = AccountTab::Account;
        again.keys_form = Some(KeysForm::new("s3", Some("s3".into())));
        let mut api_key = demo_app(Page::AddAccount);
        api_key.keys_form = Some(KeysForm {
            secret: "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0".into(),
            ..KeysForm::new("pixeldrain", None)
        });
        let mut api_key_again = demo_app(Page::Account("pixeldrain".into()));
        if let Some(s) = &mut api_key_again.settings {
            s.accounts.push(Account {
                id: "pixeldrain".into(),
                name: "pixeldrain".into(),
                provider: "pixeldrain".into(),
                local_dir: PathBuf::from("/home/demo/DriveCraft/pixeldrain"),
                needs_resync: false,
                needs_sign_in: true,
                ..Account::default()
            });
        }
        api_key_again.account_tab = AccountTab::Account;
        api_key_again.keys_form = Some(KeysForm::new("pixeldrain", Some("pixeldrain".into())));
        let mut app_password = demo_app(Page::AddAccount);
        app_password.keys_form = Some(KeysForm {
            key_id: "alice@example.com".into(),
            secret: "secret".into(),
            ..KeysForm::new("koofr", None)
        });
        let mut app_password_again = demo_app(Page::Account("koofr".into()));
        if let Some(s) = &mut app_password_again.settings {
            s.accounts.push(Account {
                id: "koofr".into(),
                name: "Koofr".into(),
                provider: "koofr".into(),
                remote_user: "alice@example.com".into(),
                local_dir: PathBuf::from("/home/demo/DriveCraft/Koofr"),
                needs_resync: false,
                needs_sign_in: true,
                ..Account::default()
            });
        }
        app_password_again.account_tab = AccountTab::Account;
        app_password_again.keys_form = Some(KeysForm::new("koofr", Some("koofr".into())));
        let mut share = demo_app(Page::AddAccount);
        share.keys_form = Some(KeysForm {
            endpoint: "nas.local".into(),
            bucket: "documents/Work".into(),
            key_id: "drivecraft".into(),
            secret: "secret".into(),
            ..KeysForm::new("smb", None)
        });
        let mut share_invalid = demo_app(Page::AddAccount);
        share_invalid.keys_form = Some(KeysForm {
            endpoint: "smb://nas.local/documents".into(),
            bucket: r"documents\Work".into(),
            ..KeysForm::new("smb", None)
        });
        let mut share_again = demo_app(Page::Account("smb".into()));
        if let Some(s) = &mut share_again.settings {
            s.accounts.push(Account {
                id: "smb".into(),
                name: "SMB".into(),
                provider: "smb".into(),
                remote_path: "documents/Work".into(),
                remote_user: "drivecraft".into(),
                local_dir: PathBuf::from("/home/demo/DriveCraft/SMB"),
                needs_resync: false,
                needs_sign_in: true,
                ..Account::default()
            });
        }
        share_again.account_tab = AccountTab::Account;
        share_again.keys_form = Some(KeysForm::new("smb", Some("smb".into())));
        let mut client = demo_app(Page::AddAccount);
        client.keys_form = Some(KeysForm {
            key_id: "123456789012-abc123def456.apps.googleusercontent.com".into(),
            secret: "GOCSPX-secret".into(),
            ..KeysForm::new("drive", None)
        });
        let mut client_again = demo_app(Page::Account("drive".into()));
        if let Some(s) = &mut client_again.settings {
            s.accounts.push(Account {
                id: "drive".into(),
                name: "Google Drive".into(),
                provider: "drive".into(),
                local_dir: PathBuf::from("/home/demo/DriveCraft/Google Drive"),
                needs_resync: false,
                needs_sign_in: true,
                ..Account::default()
            });
        }
        client_again.account_tab = AccountTab::Account;
        client_again.keys_form = Some(KeysForm::new("drive", Some("drive".into())));
        vec![
            ("add-account-s3", new),
            ("add-account-s3-invalid", invalid),
            ("account-sign-in-s3", again),
            ("add-account-pixeldrain", api_key),
            ("account-sign-in-pixeldrain", api_key_again),
            ("add-account-koofr", app_password),
            ("account-sign-in-koofr", app_password_again),
            ("add-account-smb", share),
            ("add-account-smb-invalid", share_invalid),
            ("account-sign-in-smb", share_again),
            ("add-account-google-drive", client),
            ("account-sign-in-google-drive", client_again),
        ]
    }

    /// Two accounts: "Personal" syncs, "Work" waits for its folder selection.
    /// The tabs of the About dialog.
    fn about_demos() -> [(&'static str, about::AboutTab); 3] {
        [
            ("about", about::AboutTab::About),
            ("about-contributors", about::AboutTab::Contributors),
            ("about-licenses", about::AboutTab::Licenses),
        ]
    }

    fn demo_app(page: Page) -> App {
        let (engine, _events) = EngineHandle::detached();
        let (_tx, rx) = channel();
        let mut app = App::from_parts(engine, None, rx, Appearance::System);
        let home = PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/home/demo".into()));
        let personal = Account {
            id: "onedrive".into(),
            name: "Personal".into(),
            provider: "onedrive".into(),
            local_dir: home.join("DriveCraft/Personal"),
            pinned: ["Documents".to_string(), "Photos/2026".to_string()].into(),
            online_only: ["Music".to_string()].into(),
            pending_pin: ["Projects".to_string()].into(),
            local_only: ["Scratch".to_string()].into(),
            blocked_files: ["Mail/backup 1999.tar.gz".to_string()].into(),
            needs_resync: false,
            ..Account::default()
        };
        let work = Account {
            id: "onedrive-2".into(),
            name: "Work".into(),
            provider: "onedrive".into(),
            local_dir: home.join("DriveCraft/Work"),
            pending_pin: ["Clients".to_string(), "Templates".to_string()].into(),
            awaiting_selection: true,
            ..Account::default()
        };
        let dropbox = Account {
            id: "dropbox".into(),
            name: "Dropbox".into(),
            provider: "dropbox".into(),
            local_dir: home.join("DriveCraft/Dropbox"),
            pinned: ["Camera Uploads".to_string()].into(),
            needs_resync: false,
            ..Account::default()
        };
        app.settings = Some(Settings {
            accounts: vec![personal, work, dropbox],
            ..Settings::default()
        });
        app.page = page;
        app.storage.insert(
            "onedrive".into(),
            (16 * 1024u64.pow(3), 33 * 1024u64.pow(3)),
        );
        app.storage
            .insert("onedrive-2".into(), (2 * 1024u64.pow(3), 1024u64.pow(4)));
        app.storage.insert(
            "dropbox".into(),
            (1536 * 1024u64.pow(2), 2 * 1024u64.pow(3)),
        );
        app.last_sync.insert("dropbox".into(), "15:38".into());
        app.rclone = Some(("v1.76.0".into(), PathBuf::from("rclone")));
        app.last_sync.insert("onedrive".into(), "15:42".into());
        app.new_folders.insert(
            "onedrive".into(),
            vec!["Band photos".into(), "Recipes".into()],
        );
        let dirs = |v: &[&str]| DirNode::Loaded(v.iter().map(|s| s.to_string()).collect());
        let tree = app.trees.entry("onedrive".into()).or_default();
        tree.nodes.insert(
            "".into(),
            dirs(&[
                "Desktop",
                "Documents",
                "Music",
                "Photos",
                "Projects",
                "Shared with me",
            ]),
        );
        tree.nodes
            .insert("Photos".into(), dirs(&["2024", "2025", "2026"]));
        tree.nodes
            .insert("Documents".into(), dirs(&["Invoices", "Taxes"]));
        for p in [
            "Photos/2024",
            "Photos/2025",
            "Photos/2026",
            "Documents/Invoices",
            "Documents/Taxes",
        ] {
            tree.nodes.insert(p.into(), dirs(&[]));
        }
        tree.expanded = ["Photos".to_string(), "Documents".to_string()].into();
        let work_tree = app.trees.entry("onedrive-2".into()).or_default();
        work_tree
            .nodes
            .insert("".into(), dirs(&["Archive", "Clients", "Templates"]));
        for p in ["Archive", "Clients", "Templates"] {
            work_tree.nodes.insert(p.into(), dirs(&[]));
        }
        let personal_id = Some("onedrive".to_string());
        // Messages of the engine, in the language of the test.
        for (kind, account, text) in [
            (
                EntryKind::Info,
                None,
                tf(
                    "You signed out of \"{name}\". Its folder {folder} stays on this computer.",
                    &[("name", "School"), ("folder", "~/DriveCraft/School")],
                ),
            ),
            (
                EntryKind::Info,
                Some("onedrive-2".to_string()),
                tf("The account \"{name}\" is connected.", &[("name", "Work")]),
            ),
            (
                EntryKind::Info,
                personal_id.clone(),
                tf("\"{folder}\" is now only online.", &[("folder", "Music")]),
            ),
            (
                EntryKind::Error,
                personal_id.clone(),
                tf(
                    "The sync failed: {error}",
                    &[(
                        "error",
                        "a file in \"Photos/2026\" changed during the sync.",
                    )],
                ),
            ),
            (
                EntryKind::Success,
                personal_id.clone(),
                t("The sync is complete. Nothing changed.").to_string(),
            ),
        ] {
            app.add_activity(kind, account, text);
        }
        let change = |kind, path: &str| FileChange {
            kind,
            path: path.into(),
        };
        app.add_files(
            "onedrive",
            vec![
                change(ChangeKind::Downloaded, "Documents/Taxes/2025 return.pdf"),
                change(ChangeKind::Uploaded, "Documents/notes.md"),
                change(ChangeKind::DeletedHere, "Photos/2026/IMG_2041.HEIC"),
                change(ChangeKind::DeletedOnline, "Projects/old draft.docx"),
                change(ChangeKind::Downloaded, "budget.xlsx"),
                change(ChangeKind::Conflict, "Documents/plan.conflict1.docx"),
            ],
        );
        app.add_activity(
            EntryKind::Success,
            personal_id,
            tn(
                5,
                "The sync is complete. {n} file changed.",
                "The sync is complete. {n} files changed.",
            ),
        );
        app
    }

    /// The tests draw in English, also on a computer in a different language.
    fn english() {
        i18n::set_thread_language(Some("en"));
    }

    /// The demo without the "Work" account that waits for its folders.
    /// The states of files on demand: the files in the root are on demand
    /// and free their space, a placeholder downloads, and the user deleted
    /// placeholders (the question card).
    fn demo_on_demand(page: Page) -> App {
        let mut app = demo_synced(page);
        if let Some(s) = &mut app.settings {
            for a in s.accounts.iter_mut().filter(|a| a.id == "onedrive") {
                a.root_on_demand = true;
                a.pending_free = ["".to_string()].into();
                a.pending_deletes =
                    ["Music/Live 2019".to_string(), "Music/demo.mp3".to_string()].into();
            }
        }
        app.downloads = vec![DownloadProgress {
            account: "onedrive".into(),
            path: "Music/Live 2019/concert.flac".into(),
            done: 440 << 20,
            total: Some(1210 << 20),
        }];
        app
    }

    /// Many files on demand changed at the same time (the question card).
    fn demo_many_changes(page: Page) -> App {
        let mut app = demo_synced(page);
        app.new_folders.clear();
        if let Some(s) = &mut app.settings {
            for a in s.accounts.iter_mut().filter(|a| a.id == "onedrive") {
                a.pending_changes = (1..=24)
                    .map(|n| format!("Photos/Summer/IMG_{n:04}.jpg"))
                    .collect();
            }
        }
        app
    }

    /// Many deletes in a folder that is on stopped the sync (issue #68).
    fn demo_stopped(page: Page) -> App {
        use drivecraft_core::ondemand::SideChange;
        let mut app = demo_synced(page);
        app.new_folders.clear();
        if let Some(s) = &mut app.settings {
            for a in s.accounts.iter_mut().filter(|a| a.id == "onedrive") {
                let change = (SideChange::Gone, SideChange::Same);
                a.stopped_changes = (1..=401)
                    .map(|n| (format!("Photos/Summer/IMG_{n:04}.jpg"), change))
                    .collect();
            }
        }
        app
    }

    /// Files that changed on this computer and online. The versions are
    /// real files in a temporary folder, because the window reads their
    /// sizes and times.
    fn demo_conflicts(open: bool) -> App {
        use drivecraft_core::conflicts::{Conflict, ConflictCopy, Side};
        let dir = std::env::temp_dir().join("drivecraft-demo-conflicts");
        let _ = std::fs::remove_dir_all(&dir);
        let day = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_797_000_000);
        for (path, size, minutes) in [
            ("Documents/plan.docx", 48_200, 95),
            ("Documents/plan.conflict1.docx", 47_900, 20),
            ("budget.conflict1.xlsx", 12_400, 30),
            ("budget.conflict2.xlsx", 12_900, 70),
        ] {
            let file = dir.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, vec![0u8; size]).unwrap();
            let f = std::fs::File::options().write(true).open(&file).unwrap();
            f.set_modified(day + std::time::Duration::from_secs(minutes * 60))
                .unwrap();
        }
        let copy = |path: &str, from| ConflictCopy {
            path: path.into(),
            from: Some(from),
        };
        let mut app = demo_synced(Page::Overview);
        if let Some(s) = &mut app.settings {
            for a in s.accounts.iter_mut().filter(|a| a.id == "onedrive") {
                a.local_dir = dir.clone();
                a.conflicts = vec![
                    Conflict {
                        path: "Documents/plan.docx".into(),
                        copies: vec![copy("Documents/plan.conflict1.docx", Side::Here)],
                    },
                    // Without modification times (MEGA), both versions
                    // have a conflict name.
                    Conflict {
                        path: "budget.xlsx".into(),
                        copies: vec![
                            copy("budget.conflict1.xlsx", Side::Here),
                            copy("budget.conflict2.xlsx", Side::Online),
                        ],
                    },
                ];
            }
        }
        app.new_folders.clear();
        if open {
            app.conflicts_open = Some("onedrive".into());
        }
        app
    }

    fn demo_synced(page: Page) -> App {
        let mut app = demo_app(page);
        if let Some(s) = &mut app.settings {
            s.accounts.retain(|a| !a.awaiting_selection);
        }
        app
    }

    fn shoot(name: &str, app: App, dark: bool) {
        shoot_sized(name, app, dark, 1080.0);
    }

    fn shoot_sized(name: &str, app: App, dark: bool, width: f32) {
        let mode = if dark { "dark" } else { "light" };
        render(app, dark, width, "screenshots", &format!("{name}-{mode}"));
    }

    /// Renders `app` to `target/<dir>/<name>.png`.
    fn render(app: App, dark: bool, width: f32, dir: &str, name: &str) {
        render_at(app, dark, egui::vec2(width, 720.0), dir, name);
    }

    fn render_at(mut app: App, dark: bool, size: egui::Vec2, dir: &str, name: &str) {
        app.appearance = if dark {
            Appearance::Dark
        } else {
            Appearance::Light
        };
        let mut harness = Harness::builder()
            .with_size(size)
            .with_pixels_per_point(2.0)
            .build_ui_state(
                move |ui, (app, ready): &mut (App, bool)| {
                    // Fonts become active in the next pass, so the first pass only installs them.
                    if !*ready {
                        theme::install(ui.ctx());
                        ui.ctx().set_theme(if dark {
                            egui::Theme::Dark
                        } else {
                            egui::Theme::Light
                        });
                        *ready = true;
                        ui.ctx().request_repaint();
                        return;
                    }
                    app.draw(ui);
                },
                (app, false),
            );
        harness.run_steps(5);
        let image = harness.render().expect("render");
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(dir);
        std::fs::create_dir_all(&dir).unwrap();
        image.save(dir.join(format!("{name}.png"))).unwrap();
    }

    /// About in the tray menu opens the dialog, not only the window: with a
    /// window, and without one (Wayland, after a close).
    #[test]
    fn about_in_the_tray_opens_the_dialog() {
        let (tx, rx) = channel();
        let mut app = demo_app(Page::Overview);
        app.tray_rx = rx;
        app.window_visible = false;
        tx.send(TrayAction::About).unwrap();
        app.handle_tray(&egui::Context::default());
        assert_eq!(app.about, Some(about::AboutTab::About));
        assert!(app.window_visible);

        app.about = None;
        tx.send(TrayAction::About).unwrap();
        assert!(app.run_without_window(), "a new window opens");
        assert_eq!(app.about, Some(about::AboutTab::About));
    }

    /// Issue #7: on the welcome page, an open sign-in form is lower than
    /// the window. The mouse wheel must bring its buttons into view.
    #[test]
    fn welcome_page_scrolls() {
        english();
        let mut app = demo_app(Page::Overview);
        if let Some(s) = &mut app.settings {
            s.accounts.clear();
        }
        app.password_form = Some(PasswordForm {
            provider: "mega".into(),
            account: None,
            user: String::new(),
            password: String::new(),
            server: String::new(),
            folder: String::new(),
            code: String::new(),
        });
        // The default window size.
        let size = egui::vec2(980.0, 660.0);
        let mut harness = Harness::builder().with_size(size).build_ui_state(
            |ui, app: &mut App| {
                theme::install(ui.ctx());
                app.draw(ui);
            },
            app,
        );
        harness.run_steps(5);
        let bottom = || harness.get_by_label("Sign in").rect().bottom();
        assert!(bottom() > size.y, "the form must start below the window");
        harness.hover_at(egui::pos2(size.x / 2.0, size.y / 2.0));
        harness.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -2000.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::NONE,
        });
        harness.run_steps(30);
        let bottom = harness.get_by_label("Sign in").rect().bottom();
        assert!(
            bottom <= size.y,
            "the button is at {bottom}, below the window"
        );
    }

    /// The Settings page, and the commands that it sends.
    fn settings_page() -> (Harness<'static, App>, std::sync::mpsc::Receiver<Command>) {
        english();
        let mut app = demo_app(Page::Settings);
        let (tx, commands) = channel();
        app.engine.tx = tx;
        let mut harness = Harness::builder()
            .with_size(egui::vec2(980.0, 660.0))
            .build_ui_state(
                |ui, app: &mut App| {
                    theme::install(ui.ctx());
                    app.draw(ui);
                },
                app,
            );
        harness.run_steps(5);
        (harness, commands)
    }

    /// Clicks the switch of a speed limit.
    fn switch_limit(harness: &mut Harness<'_, App>, limit: &str) {
        harness
            .get_by_role_and_label(egui::accesskit::Role::Switch, limit)
            .click();
        harness.run_steps(3);
    }

    /// The switch sets a speed limit on or off, and saves it directly. The
    /// number field shows only while the limit is on.
    #[test]
    fn a_switch_sets_a_speed_limit() {
        let (mut harness, commands) = settings_page();
        let minutes = harness.state().prefs.sync_interval_minutes;
        let field = |harness: &Harness<'_, App>| {
            harness
                .query_by_role_and_label(egui::accesskit::Role::SpinButton, "Upload limit")
                .is_some()
        };
        assert!(!field(&harness), "a number field without a limit");
        switch_limit(&mut harness, "Upload limit");
        assert!(field(&harness), "no number field with a limit");
        assert_eq!(saved(&commands), [[minutes, 10 * 1024, 0]]);
        switch_limit(&mut harness, "Upload limit");
        assert!(!field(&harness));
        assert_eq!(saved(&commands), [[minutes, 0, 0]]);
    }

    /// Types `text` in a number field, and stays in the field.
    fn type_number(harness: &mut Harness<'_, App>, field: &str, text: &str) {
        harness
            .get_by_role_and_label(egui::accesskit::Role::SpinButton, field)
            .click();
        harness.run_steps(3);
        for key in text.chars() {
            harness.event(egui::Event::Text(key.into()));
            harness.run_steps(2);
        }
    }

    /// The saved interval, upload limit, and download limit of each command.
    fn saved(commands: &std::sync::mpsc::Receiver<Command>) -> Vec<[u64; 3]> {
        commands
            .try_iter()
            .filter_map(|c| match c {
                Command::UpdatePrefs(p) => Some([
                    p.sync_interval_minutes,
                    p.upload_limit_kib,
                    p.download_limit_kib,
                ]),
                _ => None,
            })
            .collect()
    }

    /// A number of Settings is saved one time, when the user leaves the
    /// field, and not at each key.
    #[test]
    fn a_number_is_saved_after_the_edit() {
        let (mut harness, commands) = settings_page();
        let minutes = harness.state().prefs.sync_interval_minutes;
        switch_limit(&mut harness, "Upload limit");
        assert_eq!(saved(&commands), [[minutes, 10 * 1024, 0]]);
        for (text, kib) in [
            ("0.5", 512),
            ("0", 102),
            ("9999", 1000 * 1024),
            ("0.01", 102),
        ] {
            type_number(&mut harness, "Upload limit", text);
            assert!(saved(&commands).is_empty(), "{text}: saved during the edit");
            harness.key_press(egui::Key::Enter);
            harness.run_steps(3);
            assert_eq!(saved(&commands), [[minutes, kib, 0]], "{text}");
        }

        // Escape brings the saved value back.
        type_number(&mut harness, "Upload limit", "7");
        harness.key_press(egui::Key::Escape);
        harness.run_steps(3);
        assert_eq!(harness.state().form_limits, [102, 0]);
        assert!(saved(&commands).is_empty(), "Escape saved the number");
        switch_limit(&mut harness, "Upload limit");
        switch_limit(&mut harness, "Download limit");
        assert_eq!(saved(&commands), [[minutes, 0, 0], [minutes, 0, 10 * 1024]]);

        // The next field, then a different page: both leave the field.
        type_number(&mut harness, "Sync every", "25");
        type_number(&mut harness, "Download limit", "15");
        assert_eq!(saved(&commands), [[25, 0, 10 * 1024]]);
        harness.key_press(egui::Key::Escape);
        harness.run_steps(3);
        assert_eq!(
            harness.state().form_interval,
            25,
            "Escape in the next field"
        );
        type_number(&mut harness, "Download limit", "15");
        harness.get_by_label("Activity").click();
        harness.run_steps(3);
        assert!(harness.state().page == Page::Activity);
        assert_eq!(saved(&commands), [[25, 0, 15 * 1024]]);
    }

    /// The close of the window and Quit save a number that the user edits.
    #[test]
    fn a_number_is_saved_at_the_close() {
        let (mut harness, commands) = settings_page();
        type_number(&mut harness, "Sync every", "25");
        assert!(saved(&commands).is_empty());
        let ctx = harness.ctx.clone();
        harness.state_mut().hide_window(&ctx);
        assert_eq!(saved(&commands), [[25, 0, 0]]);

        switch_limit(&mut harness, "Upload limit");
        assert_eq!(saved(&commands), [[25, 10 * 1024, 0]]);
        type_number(&mut harness, "Upload limit", "2");
        assert!(saved(&commands).is_empty());
        eframe::App::on_exit(harness.state_mut());
        assert_eq!(saved(&commands), [[25, 2048, 0]]);
    }

    /// A drag of a number field saves one time, at its end.
    #[test]
    fn a_number_is_saved_after_the_drag() {
        let (mut harness, commands) = settings_page();
        switch_limit(&mut harness, "Upload limit");
        saved(&commands);
        let start = harness
            .get_by_role_and_label(egui::accesskit::Role::SpinButton, "Upload limit")
            .rect()
            .center();
        harness.drag_at(start);
        harness.run_steps(2);
        for x in [20.0, 40.0, 60.0] {
            harness.hover_at(start + egui::vec2(x, 0.0));
            harness.run_steps(2);
        }
        let kib = harness.state().form_limits[0];
        assert!(kib > 10 * 1024, "the drag did not change the number");
        assert!(saved(&commands).is_empty(), "saved during the drag");
        harness.drop_at(start + egui::vec2(60.0, 0.0));
        harness.run_steps(3);
        let minutes = harness.state().prefs.sync_interval_minutes;
        assert_eq!(saved(&commands), [[minutes, kib, 0]]);
    }

    /// The frames of `docs/demo.gif`: one more account, from the sign-in to the end of its first sync.
    /// Run it with `cargo test -p drivecraft demo_frames -- --ignored`, then `scripts/demo-gif.sh`.
    #[test]
    #[ignore = "writes PNG files; run on demand"]
    fn demo_frames() {
        english();
        let work = || Page::Account("onedrive-2".into());
        let set_work = |app: &mut App, f: &dyn Fn(&mut Account)| {
            if let Some(s) = &mut app.settings {
                s.accounts
                    .iter_mut()
                    .filter(|a| a.id == "onedrive-2")
                    .for_each(f);
            }
        };
        let syncing = |fraction: f32, done: u32, current: Vec<Transfer>| Syncing {
            account: "onedrive-2".into(),
            text: progress_text(
                done.into(),
                418,
                (862e6 * fraction as f64) as u64,
                862_000_000,
            ),
            fraction: Some(fraction),
            current,
        };
        let mut frames = Vec::new();

        frames.push(demo_app(Page::AddAccount));
        frames.push(demo_app(work()));
        let mut archive = demo_app(work());
        set_work(&mut archive, &|a| {
            a.pending_pin.insert("Archive".into());
        });
        frames.push(archive);
        let mut overview = demo_app(Page::Overview);
        set_work(&mut overview, &|a| {
            a.awaiting_selection = false;
            a.pending_pin.insert("Archive".into());
        });
        overview.syncing = Some(syncing(0.18, 74, Vec::new()));
        frames.push(overview);
        let mut activity = demo_app(Page::Activity);
        set_work(&mut activity, &|a| a.awaiting_selection = false);
        activity.syncing = Some(syncing(
            0.62,
            259,
            vec![
                Transfer {
                    kind: ChangeKind::Downloaded,
                    path: "Clients/Acme/contract.pdf".into(),
                    fraction: Some(0.48),
                },
                Transfer {
                    kind: ChangeKind::Downloaded,
                    path: "Templates/invoice.xlsx".into(),
                    fraction: Some(0.81),
                },
            ],
        ));
        frames.push(activity);
        let mut done = demo_app(Page::Overview);
        set_work(&mut done, &|a| {
            a.awaiting_selection = false;
            a.pinned = ["Archive", "Clients", "Templates"].map(String::from).into();
            a.pending_pin.clear();
        });
        done.last_sync.insert("onedrive-2".into(), "15:47".into());
        frames.push(done);
        // Files on demand: "Clients" keeps its files online, and a file
        // downloads when the user opens its placeholder.
        let on_demand = |app: &mut App| {
            set_work(app, &|a| {
                a.awaiting_selection = false;
                a.pinned = ["Archive", "Templates"].map(String::from).into();
                a.online_only = ["Clients".to_string()].into();
                a.pending_pin.clear();
            });
            app.last_sync.insert("onedrive-2".into(), "15:52".into());
        };
        let mut folders = demo_app(work());
        on_demand(&mut folders);
        frames.push(folders);
        let mut opening = demo_app(Page::Overview);
        on_demand(&mut opening);
        opening.downloads = vec![DownloadProgress {
            account: "onedrive-2".into(),
            path: "Clients/Acme/presentation.key".into(),
            done: 38 << 20,
            total: Some(96 << 20),
        }];
        frames.push(opening);

        for (i, mut app) in frames.into_iter().enumerate() {
            app.new_folders.clear();
            render(app, false, 1080.0, "demo-frames", &format!("{i:02}"));
        }
    }

    #[test]
    #[ignore = "writes PNG files; run on demand"]
    fn screenshots() {
        english();
        let personal = || Page::Account("onedrive".into());
        for dark in [false, true] {
            shoot("overview", demo_synced(Page::Overview), dark);
            shoot("overview-first-sync", demo_app(Page::Overview), dark);
            let mut syncing = demo_synced(Page::Overview);
            syncing.syncing = Some(Syncing {
                account: "onedrive".into(),
                text: progress_text(128, 342, 1_210_400_000, 3_402_000_000),
                fraction: Some(0.37),
                current: Vec::new(),
            });
            shoot("overview-syncing", syncing, dark);
            // Issue #31: "Sync now" of one account while another account syncs.
            let mut waiting = demo_app(Page::Overview);
            if let Some(s) = &mut waiting.settings {
                s.accounts
                    .iter_mut()
                    .for_each(|a| a.awaiting_selection = false);
            }
            waiting.syncing = Some(Syncing {
                account: "onedrive".into(),
                text: progress_text(128, 342, 1_210_400_000, 3_402_000_000),
                fraction: Some(0.37),
                current: Vec::new(),
            });
            waiting.sync_waiting.insert("onedrive-2".into());
            shoot("overview-sync-waiting", waiting, dark);
            shoot("account-folders", demo_app(personal()), dark);
            shoot("overview-on-demand", demo_on_demand(Page::Overview), dark);
            shoot(
                "overview-many-changes",
                demo_many_changes(Page::Overview),
                dark,
            );
            shoot("overview-stopped", demo_stopped(Page::Overview), dark);
            shoot("overview-conflicts", demo_conflicts(false), dark);
            shoot("overview-conflict-window", demo_conflicts(true), dark);
            shoot(
                "account-folders-on-demand",
                demo_on_demand(personal()),
                dark,
            );
            let mut account = demo_app(personal());
            account.account_tab = AccountTab::Account;
            shoot("account-settings", account, dark);
            let mut confirm = demo_app(personal());
            confirm.account_tab = AccountTab::Account;
            confirm.sign_out = Some(SignOut {
                account: "onedrive".into(),
                trash: true,
                hidden: Vec::new(),
            });
            shoot("account-sign-out", confirm, dark);
            for (name, tab) in about_demos() {
                let mut about = demo_app(Page::Settings);
                about.about = Some(tab);
                shoot(name, about, dark);
            }
            shoot(
                "account-first-sync",
                demo_app(Page::Account("onedrive-2".into())),
                dark,
            );
            shoot("add-account", demo_app(Page::AddAccount), dark);
            // kDrive and OneDrive: an account with more than one drive.
            for (name, app) in choose_drive_demos() {
                shoot(name, app, dark);
            }
            shoot_sized(
                "add-account-narrow",
                demo_app(Page::AddAccount),
                dark,
                780.0,
            );
            shoot("activity", demo_app(Page::Activity), dark);
            let mut busy = demo_app(Page::Activity);
            busy.syncing = Some(Syncing {
                account: "onedrive".into(),
                text: progress_text(96, 2294, 376_000_000, 1_752_000_000),
                fraction: Some(0.21),
                current: vec![
                    Transfer {
                        kind: ChangeKind::Downloaded,
                        path: "Personali/2019/contract.zip".into(),
                        fraction: Some(0.64),
                    },
                    Transfer {
                        kind: ChangeKind::Uploaded,
                        path: "notes.md".into(),
                        fraction: None,
                    },
                ],
            });
            shoot("activity-syncing", busy, dark);
            shoot("settings", demo_app(Page::Settings), dark);
            let mut limits = demo_app(Page::Settings);
            limits.form_limits = [1536, 10 * 1024];
            shoot("settings-speed-limits", limits, dark);
            // A folder for new accounts on a second disk: "Use default"
            // shows next to "Change…".
            let mut custom_folder = demo_app(Page::Settings);
            if let Some(s) = &mut custom_folder.settings {
                s.accounts_folder = Some(PathBuf::from("/Volumes/Data/Cloud"));
            }
            shoot_sized(
                "settings-accounts-folder-narrow",
                custom_folder,
                dark,
                780.0,
            );
            let mut welcome = demo_app(Page::Overview);
            if let Some(s) = &mut welcome.settings {
                s.accounts.clear();
            }
            shoot("welcome", welcome, dark);
            // A sign-in to a new account failed: the error shows under the
            // provider buttons.
            let mut failed = demo_app(Page::Overview);
            if let Some(s) = &mut failed.settings {
                s.accounts.clear();
            }
            failed.add_error = Some(
                "Cannot connect the account: kDrive did not give the list of your drives: \
                 Not authorized"
                    .into(),
            );
            shoot_sized("welcome-sign-in-error", failed, dark, 780.0);
            // The narrowest window: text must wrap, never run under buttons.
            shoot_sized("overview-narrow", demo_app(Page::Overview), dark, 780.0);
            shoot_sized(
                "account-first-sync-narrow",
                demo_app(Page::Account("onedrive-2".into())),
                dark,
                780.0,
            );
            let mut narrow = demo_app(personal());
            narrow.account_tab = AccountTab::Account;
            shoot_sized("account-settings-narrow", narrow, dark, 780.0);
            // A provider ended the sign-in.
            let expired = |page: Page| {
                let mut app = demo_synced(page);
                if let Some(s) = &mut app.settings {
                    s.accounts[0].needs_sign_in = true;
                }
                app
            };
            shoot("overview-sign-in", expired(Page::Overview), dark);
            let mut update = demo_synced(Page::Overview);
            update.update = Some(drivecraft_core::update::Update {
                version: "1.0.0".into(),
                url: "https://github.com/fballiano/drivecraft/releases/latest".into(),
            });
            shoot("overview-update", update, dark);
            shoot("account-sign-in", expired(personal()), dark);
            let mut browser = expired(personal());
            browser.sign_in = SignInStep::Browser {
                account: Some("onedrive".into()),
                url: None,
            };
            shoot("account-sign-in-browser", browser, dark);
            // Nextcloud: the server address, then the Login Flow page.
            let mut nextcloud = demo_app(Page::AddAccount);
            nextcloud.add_field = Some(("nextcloud".into(), "cloud.example.com".into()));
            shoot("add-account-nextcloud", nextcloud, dark);
            let mut flow = demo_app(Page::AddAccount);
            flow.sign_in = SignInStep::Browser {
                account: None,
                url: Some("https://cloud.example.com/login/v2/flow/x".into()),
            };
            shoot("add-account-nextcloud-browser", flow, dark);
            // iCloud: the password form, then the code.
            let mut icloud = demo_app(Page::AddAccount);
            icloud.password_form = Some(PasswordForm {
                provider: "iclouddrive".into(),
                account: None,
                user: "someone@example.com".into(),
                password: "password".into(),
                server: String::new(),
                folder: String::new(),
                code: String::new(),
            });
            shoot("add-account-icloud", icloud, dark);
            let mut code = demo_app(Page::AddAccount);
            code.sign_in = SignInStep::Question {
                account: None,
                name: "config_2fa".into(),
                help: String::new(),
                error: "The code is not valid.".into(),
            };
            code.sign_in_answer = "1234".into();
            shoot("add-account-icloud-code", code, dark);
            let mut narrow_form = demo_app(Page::AddAccount);
            narrow_form.password_form = Some(PasswordForm {
                provider: "iclouddrive".into(),
                account: None,
                user: String::new(),
                password: String::new(),
                server: String::new(),
                folder: String::new(),
                code: String::new(),
            });
            shoot_sized("add-account-icloud-narrow", narrow_form, dark, 780.0);
            let mut mega = demo_app(Page::AddAccount);
            mega.password_form = Some(PasswordForm {
                provider: "mega".into(),
                account: None,
                user: "someone@example.com".into(),
                password: "password".into(),
                server: String::new(),
                folder: String::new(),
                code: String::new(),
            });
            shoot("add-account-mega", mega, dark);
            // Issue #7: the form is higher than the window, so the page scrolls.
            let mut welcome_mega = demo_app(Page::Overview);
            if let Some(s) = &mut welcome_mega.settings {
                s.accounts.clear();
            }
            welcome_mega.password_form = Some(PasswordForm {
                provider: "mega".into(),
                account: None,
                user: String::new(),
                password: String::new(),
                server: String::new(),
                folder: String::new(),
                code: String::new(),
            });
            shoot("welcome-mega", welcome_mega, dark);
            // SFTP: the server address, the user name, and the password.
            for (name, provider, server, user) in sftp_demos() {
                let mut sftp = demo_app(Page::AddAccount);
                sftp.password_form = Some(PasswordForm {
                    provider: provider.into(),
                    account: None,
                    server: server.into(),
                    folder: drivecraft_core::sftp::DEFAULT_FOLDER.into(),
                    user: user.into(),
                    password: "password".into(),
                    code: String::new(),
                });
                shoot(name, sftp, dark);
            }
            // The S3 form is long: a high window shows all of it.
            let mode = if dark { "dark" } else { "light" };
            for width in [1080.0, 780.0] {
                for (name, app) in keys_form_demos() {
                    let size = egui::vec2(width, 1300.0);
                    render_at(
                        app,
                        dark,
                        size,
                        "screenshots",
                        &format!("{name}-{width}-{mode}"),
                    );
                }
            }
        }
    }

    /// The sign-in form of SFTP: (screenshot, provider, server, user name).
    fn sftp_demos() -> [(&'static str, &'static str, &'static str, &'static str); 1] {
        [(
            "add-account-sftp",
            "sftp",
            "sftp.example.com:2222",
            "someone",
        )]
    }

    /// The pages with the longest text, in each language, at the default
    /// and at the smallest window width. Writes `target/screenshots/languages`.
    #[test]
    #[ignore = "writes PNG files; run on demand"]
    fn screenshots_languages() {
        let personal = || Page::Account("onedrive".into());
        // `SCREENSHOT_LANGUAGES=ar,de` renders only these languages.
        let only = std::env::var("SCREENSHOT_LANGUAGES").ok();
        let wanted = |code: &str| {
            only.as_deref()
                .is_none_or(|o| o.split(',').any(|c| c == code))
        };
        for (code, _) in i18n::languages().into_iter().filter(|(c, _)| wanted(c)) {
            i18n::set_thread_language(Some(&code));
            let shoot = |name: &str, app: App, width: f32| {
                let file = format!("{code}-{name}-{width}");
                // Higher than the window, so the Language card of Settings shows.
                let size = egui::vec2(width, 940.0);
                render_at(app, false, size, "screenshots/languages", &file);
            };
            for width in [1080.0, 780.0] {
                shoot("overview", demo_app(Page::Overview), width);
                shoot("overview-synced", demo_synced(Page::Overview), width);
                let mut account = demo_app(personal());
                account.account_tab = AccountTab::Account;
                shoot("account-settings", account, width);
                shoot("account-folders", demo_app(personal()), width);
                shoot("overview-on-demand", demo_on_demand(Page::Overview), width);
                shoot(
                    "overview-many-changes",
                    demo_many_changes(Page::Overview),
                    width,
                );
                shoot("overview-stopped", demo_stopped(Page::Overview), width);
                shoot(
                    "account-folders-on-demand",
                    demo_on_demand(personal()),
                    width,
                );
                let mut confirm = demo_app(personal());
                confirm.account_tab = AccountTab::Account;
                confirm.sign_out = Some(SignOut {
                    account: "onedrive".into(),
                    trash: true,
                    hidden: Vec::new(),
                });
                shoot("account-sign-out", confirm, width);
                shoot("overview-conflicts", demo_conflicts(false), width);
                shoot("overview-conflict-window", demo_conflicts(true), width);
                let mut settings = demo_app(Page::Settings);
                settings.form_limits = [1536, 0];
                shoot("settings", settings, width);
                let mut about = demo_app(Page::Settings);
                about.about = Some(about::AboutTab::About);
                shoot("about", about, width);
                let mut busy = demo_app(Page::Activity);
                busy.syncing = Some(Syncing {
                    account: "onedrive".into(),
                    text: progress_text(96, 2294, 376_000_000, 1_752_000_000),
                    fraction: Some(0.21),
                    current: vec![Transfer {
                        kind: ChangeKind::Downloaded,
                        path: "Personali/2019/contract.zip".into(),
                        fraction: Some(0.64),
                    }],
                });
                shoot("activity", busy, width);
                let mut mega = demo_app(Page::AddAccount);
                mega.password_form = Some(PasswordForm {
                    provider: "mega".into(),
                    account: None,
                    user: String::new(),
                    password: String::new(),
                    server: String::new(),
                    folder: String::new(),
                    code: String::new(),
                });
                shoot("add-account-mega", mega, width);
                for (name, app) in choose_drive_demos() {
                    shoot(name, app, width);
                }
                for (name, provider, server, user) in sftp_demos() {
                    let mut sftp = demo_app(Page::AddAccount);
                    sftp.password_form = Some(PasswordForm {
                        provider: provider.into(),
                        account: None,
                        server: server.into(),
                        folder: drivecraft_core::sftp::DEFAULT_FOLDER.into(),
                        user: user.into(),
                        password: String::new(),
                        code: String::new(),
                    });
                    shoot(name, sftp, width);
                }
                for (name, app) in keys_form_demos() {
                    let file = format!("{code}-{name}-{width}");
                    let size = egui::vec2(width, 1400.0);
                    render_at(app, false, size, "screenshots/languages", &file);
                }
                let mut welcome = demo_app(Page::Overview);
                if let Some(s) = &mut welcome.settings {
                    s.accounts.clear();
                }
                shoot("welcome", welcome, width);
            }
        }
        i18n::set_thread_language(None);
    }
}
