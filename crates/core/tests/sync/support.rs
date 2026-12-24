//! A test account: a temporary home folder, an online side, and an engine.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command as Process, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime};

use drivecraft_core::settings::nfc;
use drivecraft_core::{Account, Settings};

use crate::accounts::Remote;
use crate::host::{Cmd, Ev, Host, MARKER};

/// What the online side can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Online {
    /// A folder through the `union` backend: times and hashes. A plain
    /// `alias` or `local` remote changes the name of the bisync lists. The
    /// account has the provider `onedrive`, which has an online trash.
    OneDrive,
    /// `rclone serve webdav` with `vendor = other`: no times and no hashes,
    /// as MEGA. The provider is `mega`, so this computer has priority.
    Mega,
    /// `rclone serve sftp`: times with whole seconds, no hashes, and no
    /// online trash.
    Sftp,
}

impl Online {
    fn id(self) -> &'static str {
        match self {
            Online::OneDrive => "onedrive",
            Online::Mega => "mega",
            Online::Sftp => "sftp",
        }
    }
}

/// The files of one side, by the NFC form of the path, with their text.
pub type Files = BTreeMap<String, String>;

pub struct Drive {
    pub account: Account,
    root: PathBuf,
    online: PathBuf,
    /// The folder in a real account that is the online side, in place of the
    /// folder `online`.
    remote: Option<Remote>,
    /// The disk image with the online side.
    image: Option<PathBuf>,
    host: Option<Host>,
    server: Option<Server>,
    /// The time of the start: the ages of all files count from here.
    now: SystemTime,
    events: Vec<Ev>,
    /// No output of the events: for a test with many syncs.
    pub quiet: bool,
}

/// The result of one sync, with the events since the last one.
#[derive(Debug)]
pub struct Synced {
    pub ok: bool,
    pub events: Vec<Ev>,
}

impl Synced {
    #[track_caller]
    pub fn ok(self) -> Synced {
        assert!(self.ok, "the sync failed: {self:#?}");
        self
    }

    /// The errors and the last message.
    pub fn errors(&self) -> Vec<String> {
        self.events
            .iter()
            .filter_map(|e| match e {
                Ev::Error(text) | Ev::Finished { message: text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    /// The paths that this sync reported for a kind of change.
    pub fn changed(&self, kind: &str) -> BTreeSet<String> {
        self.events
            .iter()
            .filter_map(|e| match e {
                Ev::Changed(changes) => Some(changes),
                _ => None,
            })
            .flatten()
            .filter(|(k, _)| k == kind)
            .map(|(_, path)| nfc(path))
            .collect()
    }
}

impl Drive {
    /// An account that did not sync yet. The folder `P` is on demand and the
    /// folder `Docs` is on. `change` changes the account before the start.
    pub fn new(kind: Online, change: impl FnOnce(&mut Account)) -> Drive {
        let root = test_folder();
        let online = root.join("online");
        fs::create_dir_all(&online).unwrap();
        Drive::on(root, online, kind, change)
    }

    /// The same, but the disk of the online side sees the letter case, as a
    /// server on Linux. The disk of this computer does not.
    #[cfg(target_os = "macos")]
    pub fn new_on_a_disk_with_letter_case(
        kind: Online,
        change: impl FnOnce(&mut Account),
    ) -> Drive {
        let root = test_folder();
        let (image, disk) = (root.join("disk.sparseimage"), root.join("disk"));
        let hdiutil = |args: &[&str]| {
            // macOS refuses some of many images at the same time.
            static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
            let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
            for last in [false, false, false, false, true] {
                let output = Process::new("hdiutil").args(args).output().unwrap();
                if output.status.success() {
                    return;
                }
                let error = String::from_utf8_lossy(&output.stderr);
                assert!(!last && error.contains("Resource busy"), "{output:?}");
                std::thread::sleep(Duration::from_secs(1));
            }
        };
        let (image, folder) = (image.to_str().unwrap(), disk.to_str().unwrap());
        let kind_of_disk = ["-type", "SPARSE", "-fs", "Case-sensitive APFS"];
        let create = ["create", "-size", "60m", "-volname", "online"];
        hdiutil(&[&create[..], &kind_of_disk, &[image]].concat());
        hdiutil(&["attach", image, "-nobrowse", "-mountpoint", folder]);
        // Not the root of the disk: macOS writes its own files there.
        let mut drive = Drive::on(root, disk.join("online"), kind, change);
        drive.image = Some(disk);
        drive
    }

    fn on(
        root: PathBuf,
        online: PathBuf,
        kind: Online,
        change: impl FnOnce(&mut Account),
    ) -> Drive {
        for dir in ["P", "Docs"] {
            fs::create_dir_all(online.join(dir)).unwrap();
        }
        let server = Server::start(kind, &root, &online);
        let remote = match &server {
            None => format!(
                "type = union\nupstreams = \"{}\" \"{}:ro\"\n",
                online.display(),
                root.join("empty").display()
            ),
            Some(server) => server.remote.clone(),
        };
        let config = format!("[{}]\n{remote}", kind.id());
        let mut drive = Drive::with(root, kind.id(), &config, change);
        drive.server = server;
        drive.online = online;
        drive
    }

    /// The same with a new folder in a real account as the online side.
    pub fn real(provider: &str, config: &str) -> Drive {
        let root = test_folder();
        let remote = Remote::new(provider, config, &root);
        let mut drive = Drive::with(root, provider, config, |a| {
            a.remote_path = remote.folder.clone();
        });
        drive.remote = Some(remote);
        drive
    }

    fn with(root: PathBuf, id: &str, remote: &str, change: impl FnOnce(&mut Account)) -> Drive {
        let online = root.join("online");
        for dir in ["online/P", "online/Docs", "empty", "DriveCraft/Acc"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        let mut account = Account {
            id: id.into(),
            name: "Acc".into(),
            provider: id.into(),
            local_dir: root.join("DriveCraft/Acc"),
            online_only: ["P".to_string()].into(),
            pinned: ["Docs".to_string()].into(),
            awaiting_selection: true,
            ..Default::default()
        };
        change(&mut account);
        let config = root.join("config/drivecraft");
        // It can have the sign-in of a real account.
        drivecraft_core::settings::create_private_dir(&config).unwrap();
        fs::write(config.join("rclone.conf"), remote).unwrap();
        let settings = Settings {
            accounts: vec![account.clone()],
            ..Default::default()
        };
        fs::write(
            config.join("settings.toml"),
            toml::to_string(&settings).unwrap(),
        )
        .unwrap();
        Drive {
            account,
            root,
            online,
            remote: None,
            image: None,
            host: None,
            server: None,
            now: SystemTime::now(),
            events: Vec::new(),
            quiet: false,
        }
    }

    /// The folder in a real account.
    pub fn remote(&self) -> Option<&Remote> {
        self.remote.as_ref()
    }

    // ----- files -----

    pub fn here_path(&self, path: &str) -> PathBuf {
        self.account.local_dir.join(path)
    }

    pub fn online_path(&self, path: &str) -> PathBuf {
        self.online.join(path)
    }

    /// Writes a file on this computer. Its time is `age` seconds before the
    /// start of the test (a negative age is later).
    pub fn put_here(&self, path: &str, text: &str, age: i64) {
        write(&self.here_path(path), text, self.time(age));
    }

    pub fn put_online(&self, path: &str, text: &str, age: i64) {
        self.put_all_online(&[(path, text)], age);
    }

    /// Writes many files online, with one upload for a real account.
    pub fn put_all_online(&self, files: &[(&str, &str)], age: i64) {
        let folder = match &self.remote {
            Some(_) => self.root.join("upload"),
            None => self.online.clone(),
        };
        for (path, text) in files {
            write(&folder.join(path), text, self.time(age));
        }
        if let Some(remote) = &self.remote {
            remote.upload(&folder);
            fs::remove_dir_all(folder).unwrap();
        }
    }

    pub fn time(&self, age: i64) -> SystemTime {
        let by = Duration::from_secs(age.unsigned_abs());
        if age >= 0 {
            self.now - by
        } else {
            self.now + by
        }
    }

    pub fn delete_here(&self, path: &str) {
        fs::remove_file(self.here_path(path)).unwrap();
    }

    pub fn delete_online(&self, path: &str) {
        match &self.remote {
            Some(remote) => remote.delete(path),
            None => fs::remove_file(self.online_path(path)).unwrap(),
        }
    }

    /// The real files on this computer.
    pub fn here(&self) -> Files {
        let mut files = tree(&self.account.local_dir);
        files.retain(|path, _| !path.ends_with(".drivecraft"));
        files
    }

    /// The paths that have a placeholder.
    pub fn placeholders(&self) -> BTreeSet<String> {
        tree(&self.account.local_dir)
            .into_iter()
            .filter_map(|(path, text)| {
                let path = path.strip_suffix(".drivecraft")?.to_string();
                assert_eq!(text, "", "the placeholder of {path} is not empty");
                Some(path)
            })
            .collect()
    }

    pub fn online(&self) -> Files {
        let Some(remote) = &self.remote else {
            return tree(&self.online);
        };
        let folder = self.root.join("download");
        remote.download(&folder);
        let mut files = tree(&folder);
        fs::remove_dir_all(folder).unwrap();
        // The disk here can have one file for two names online.
        let names = remote.names();
        if names.len() != files.len() {
            let text = |name: &String| (nfc(name), remote.read(name));
            files = names.iter().map(text).collect();
        }
        files
    }

    /// The files in the Trash of the test.
    pub fn trash(&self) -> Files {
        tree(&self.root.join("Trash"))
    }

    /// With `true`, no file can go to the Trash: a file is in its place.
    pub fn block_trash(&self, block: bool) {
        let trash = self.root.join("Trash");
        match block {
            true => fs::write(trash, "").unwrap(),
            false => fs::remove_file(trash).unwrap(),
        }
    }

    /// A path in the settings folder of DriveCraft.
    pub fn settings_path(&self, name: &str) -> PathBuf {
        self.root.join("config/drivecraft").join(name)
    }

    /// A path in the data folder of DriveCraft.
    pub fn data_path(&self, name: &str) -> PathBuf {
        self.root.join("data/drivecraft").join(name)
    }

    /// Checks both sides: `both` are the real files here and online,
    /// `only_online` have a placeholder here. No other file exists.
    #[track_caller]
    pub fn check(&self, both: &[(&str, &str)], only_online: &[(&str, &str)]) {
        let files = |list: &[(&str, &str)]| -> Files {
            list.iter()
                .map(|(path, text)| (nfc(path), text.to_string()))
                .collect()
        };
        let (both, only) = (files(both), files(only_online));
        let mut online = both.clone();
        online.extend(only.clone());
        assert_eq!(self.online(), online, "online");
        assert_eq!(self.here(), both, "on this computer");
        assert_eq!(
            self.placeholders(),
            only.into_keys().collect(),
            "placeholders"
        );
    }

    /// Checks that both sides have the same versions of `path`: the file and
    /// its conflict copies have exactly the texts `versions`.
    #[track_caller]
    pub fn check_versions(&self, path: &str, versions: &[&str]) {
        let of = |files: Files| -> Files {
            files
                .into_iter()
                .filter(|(p, _)| {
                    let original = drivecraft_core::snapshot::conflict_original(p);
                    *p == nfc(path) || original.as_deref() == Some(&nfc(path))
                })
                .collect()
        };
        let (here, online) = (of(self.here()), of(self.online()));
        assert_eq!(here, online, "here and online");
        let mut found: Vec<&str> = here.values().map(String::as_str).collect();
        let mut wanted = versions.to_vec();
        found.sort();
        wanted.sort();
        assert_eq!(found, wanted, "the versions of {path}: {here:?}");
    }

    /// The bisync list of a side ("path1" is this computer).
    pub fn list_path(&self, side: &str, ext: &str) -> PathBuf {
        let fs = self.account.remote_fs();
        let session = drivecraft_core::listings::session_name(&self.account.local_dir, &fs);
        let name = format!("{session}.{side}.{ext}");
        self.root.join("data/drivecraft/rclone/bisync").join(name)
    }

    // ----- engine -----

    pub fn start_engine(&mut self, env: &[(&str, &str)]) {
        assert!(self.host.is_none());
        let mut host = Host::start(&self.root, env);
        if self.remote.is_some() {
            host.timeout = Duration::from_secs(600);
        }
        self.host = Some(host);
    }

    pub fn host(&mut self) -> &mut Host {
        self.host.as_mut().expect("the engine runs")
    }

    pub fn stop_server(&mut self) {
        self.server.as_mut().expect("a server").stop();
    }

    pub fn take_host(&mut self) -> Host {
        self.host.take().expect("the engine runs")
    }

    pub fn send(&mut self, cmd: Cmd) {
        self.host().send(cmd);
    }

    pub fn id(&self) -> String {
        self.account.id.clone()
    }

    pub fn wait<T>(&mut self, what: &str, wanted: impl FnMut(&Ev) -> Option<T>) -> T {
        let mut events = std::mem::take(&mut self.events);
        let host = self.host.as_mut().expect("the engine runs");
        // The events stay for the output of a failed test.
        struct Keep<'a>(&'a mut Vec<Ev>, bool);
        impl Drop for Keep<'_> {
            fn drop(&mut self) {
                if !self.1 {
                    println!("events: {:#?}", self.0);
                }
            }
        }
        let mut keep = Keep(&mut events, false);
        let found = host.wait(what, keep.0, wanted);
        keep.1 = true;
        drop(keep);
        self.events = events;
        found
    }

    /// Waits for the end of the sync that a command started.
    pub fn wait_sync(&mut self) -> Synced {
        let (ok, message) = self.wait("end of the sync", |ev| match ev {
            Ev::Finished { ok, message } => Some((*ok, message.clone())),
            _ => None,
        });
        let events = std::mem::take(&mut self.events);
        if !self.quiet {
            println!("sync: ok={ok} {message}\n{events:#?}");
        }
        Synced { ok, events }
    }

    pub fn sync(&mut self) -> Synced {
        let id = self.id();
        self.sync_after(Cmd::Sync(id))
    }

    /// Waits until rclone copies a file.
    pub fn wait_transfer(&mut self) {
        let start = std::time::Instant::now();
        while !self.host().transfers() {
            assert!(start.elapsed().as_secs() < 60, "no transfer");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Waits until the file `path` is online with the content `text`.
    pub fn wait_online(&self, path: &str, text: &str) {
        let start = std::time::Instant::now();
        while self.online().get(path).is_none_or(|t| t != text) {
            assert!(start.elapsed().as_secs() < 60, "{path} is not online");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Waits until the engine handled an answer about many changes.
    pub fn wait_answer(&self) {
        let start = std::time::Instant::now();
        while !self.saved_account().pending_changes.is_empty() {
            assert!(start.elapsed().as_secs() < 60, "no answer");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The next `wait` sees only later events.
    pub fn forget_events(&mut self) {
        let mut events = Vec::new();
        self.host().drain(&mut events);
        self.events.clear();
    }

    /// Sends a command that starts a sync by itself, and waits for its end.
    pub fn sync_after(&mut self, cmd: Cmd) -> Synced {
        let mut events = std::mem::take(&mut self.events);
        self.host().drain(&mut events);
        self.events = events;
        self.send(cmd);
        self.wait_sync()
    }

    /// A second account on the same server, for its folder `folder`. The engine
    /// must not run. Gives its ID and its local folder.
    pub fn add_account(&mut self, folder: &str) -> (String, PathBuf) {
        let id = format!("{}2", self.account.id);
        let conf = self.settings_path("rclone.conf");
        let text = fs::read_to_string(&conf).unwrap();
        let section = drivecraft_core::rclone::config_section(&text, &self.account.id).unwrap();
        let header = format!("[{}]", self.account.id);
        let second = section.replacen(&header, &format!("[{id}]"), 1);
        fs::write(&conf, format!("{text}\n{second}")).unwrap();
        let file = self.settings_path("settings.toml");
        let mut settings: Settings = toml::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        let local_dir = self.root.join("DriveCraft/Second");
        settings.accounts.push(Account {
            id: id.clone(),
            name: "Second".into(),
            provider: self.account.provider.clone(),
            local_dir: local_dir.clone(),
            remote_path: folder.into(),
            pinned: ["Docs".to_string()].into(),
            ..Default::default()
        });
        fs::write(&file, toml::to_string(&settings).unwrap()).unwrap();
        (id, local_dir)
    }

    /// A OneDrive account with the drive `drive` and a false session. It never
    /// syncs. Gives its ID. The engine must not run. Start it with an
    /// `HTTPS_PROXY` that does not answer: no request must go to OneDrive.
    #[cfg(unix)] // The case that needs it replaces the browser.
    pub fn add_onedrive(&mut self, drive: &str) -> String {
        let id = "onedrive-test".to_string();
        let conf = self.settings_path("rclone.conf");
        let text = fs::read_to_string(&conf).unwrap();
        let token = r#"{"access_token":"a","refresh_token":"r","expiry":"2099-01-01T00:00:00Z"}"#;
        let section = format!(
            "[{id}]\ntype = onedrive\ntoken = {token}\n\
             drive_id = {drive}\ndrive_type = business\n"
        );
        fs::write(&conf, format!("{text}\n{section}")).unwrap();
        let file = self.settings_path("settings.toml");
        let mut settings: Settings = toml::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        settings.accounts.push(Account {
            id: id.clone(),
            name: "Work".into(),
            provider: "onedrive".into(),
            local_dir: self.root.join("DriveCraft/Work"),
            awaiting_selection: true,
            ..Default::default()
        });
        fs::write(&file, toml::to_string(&settings).unwrap()).unwrap();
        id
    }

    /// Starts the engine and makes the first sync.
    pub fn first_sync(&mut self) {
        self.start_engine(&[]);
        let id = self.id();
        self.send(Cmd::Confirm(id));
        self.wait_sync().ok();
    }

    /// Downloads the placeholders of `paths`, without a sync.
    pub fn download(&mut self, paths: &[&str]) {
        let files = paths
            .iter()
            .map(|p| self.here_path(&format!("{p}.drivecraft")))
            .collect();
        self.send(Cmd::Download(files));
        self.wait("end of the downloads", |ev| {
            (*ev == Ev::Downloads(0)).then_some(())
        });
        for path in paths {
            assert!(self.here().contains_key(&nfc(path)), "{path} is not here");
        }
    }

    /// Makes the first sync, downloads `paths`, and syncs again. Then `paths`
    /// are real files with a last version.
    pub fn ready(&mut self, paths: &[&str]) {
        self.first_sync();
        if !paths.is_empty() {
            self.download(paths);
            self.sync().ok();
        }
    }

    /// The deleted files that wait for the answer of the user.
    pub fn pending_deletes(&self) -> BTreeSet<String> {
        self.saved_account().pending_deletes
    }

    /// The account in the settings file.
    pub fn saved_account(&self) -> Account {
        let text = fs::read_to_string(self.root.join("config/drivecraft/settings.toml")).unwrap();
        let settings: Settings = toml::from_str(&text).unwrap();
        settings.accounts[0].clone()
    }

    /// Answers the question about deleted files, and syncs.
    pub fn answer(&mut self, paths: BTreeSet<String>, delete: bool) {
        let id = self.id();
        if delete {
            self.send(Cmd::ConfirmDeletes(id, paths, true));
            // The next command waits for the end of this one.
            self.sync().ok();
        } else {
            self.sync_after(Cmd::ConfirmDeletes(id, paths, false)).ok();
        }
    }

    /// Checks that one more sync succeeds and changes no file.
    #[track_caller]
    pub fn check_settled(&mut self) {
        let before = (self.here(), self.placeholders(), self.online());
        let synced = self.sync().ok();
        let after = (self.here(), self.placeholders(), self.online());
        assert_eq!(after, before, "one more sync changed files");
        for kind in ["Uploaded", "Downloaded", "DeletedHere", "DeletedOnline"] {
            assert_eq!(synced.changed(kind), BTreeSet::new(), "{kind}");
        }
    }
}

impl Drop for Drive {
    fn drop(&mut self) {
        drop(self.host.take());
        if let Some(server) = &mut self.server {
            server.stop();
        }
        let failed = std::thread::panicking();
        if let Some(disk) = &self.image {
            if failed {
                println!("online: {:#?}", self.online());
            }
            let detach = ["detach", "-force", disk.to_str().unwrap()];
            let _ = Process::new("hdiutil").args(detach).output();
        }
        // The folder in the account goes, and the test folder of a failed test
        // keeps no sign-in.
        let real = self.remote.take().is_some();
        if real {
            let _ = fs::remove_file(self.settings_path("rclone.conf"));
        }
        if failed && real {
            println!(
                "here: {:#?}\nplaceholders: {:#?}\nThe test folder stays: {}",
                self.here(),
                self.placeholders(),
                self.root.display()
            );
        } else if failed {
            println!(
                "here: {:#?}\nplaceholders: {:#?}\nonline: {:#?}\nThe test folder stays: {}",
                self.here(),
                self.placeholders(),
                self.online(),
                self.root.display()
            );
        } else {
            let _ = fs::remove_dir_all(&self.root);
        }
    }
}

/// `rclone serve` for the online side.
struct Server {
    child: Child,
    remote: String,
}

impl Server {
    fn start(kind: Online, root: &Path, online: &Path) -> Option<Server> {
        let protocol = match kind {
            Online::OneDrive => return None,
            Online::Mega => "webdav",
            Online::Sftp => "sftp",
        };
        let folder = online.to_str().unwrap();
        // The key of this computer, as the sign-in makes it.
        let key = root.join("ssh-key");
        let authorized = root.join("authorized_keys");
        if kind == Online::Sftp {
            fs::write(
                &authorized,
                drivecraft_core::sftp::device_key(&key).unwrap(),
            )
            .unwrap();
        }
        // The system selects a free port, and the log tells it.
        let mut args = vec!["serve", protocol, folder, "--addr", "127.0.0.1:0"];
        args.extend(["--dir-cache-time", "0s"]);
        if kind == Online::Sftp {
            args.extend(["--authorized-keys", authorized.to_str().unwrap()]);
        }
        let mut command = Process::new(drivecraft_rclone_bundle::path());
        // The user's own options of rclone must not change the server.
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("RCLONE_") {
                command.env_remove(name);
            }
        }
        let mut child = command
            .args(args)
            .arg("--config")
            .arg(root.join("no-rclone.conf"))
            .arg("--cache-dir")
            .arg(root.join("server-cache"))
            .env("HOME", root)
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let log = BufReader::new(child.stderr.take().unwrap());
        let (tx, port) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            // It reads to the end: a full pipe would stop the server.
            for line in log.lines().map_while(Result::ok) {
                if let Some((_, rest)) = line.split_once("127.0.0.1:") {
                    let digits = rest.split(|c: char| !c.is_ascii_digit()).next();
                    let _ = tx.send(digits.unwrap_or_default().to_string());
                }
            }
        });
        let port = port.recv_timeout(Duration::from_secs(30));
        let mut server = Server {
            child,
            remote: String::new(),
        };
        let Ok(port) = port else {
            server.stop();
            panic!("rclone serve did not start");
        };
        server.remote = if kind == Online::Mega {
            format!("type = webdav\nurl = http://127.0.0.1:{port}\nvendor = other\n")
        } else {
            format!(
                "type = sftp\nhost = 127.0.0.1\nport = {port}\nuser = u\n\
                 key_file = {}\ndisable_hashcheck = true\nshell_type = none\n",
                key.display()
            )
        };
        Some(server)
    }

    fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A new empty test folder in the target folder.
fn test_folder() -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let name = format!(
        "sync-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let base = Path::new(env!("CARGO_TARGET_TMPDIR"));
    fs::create_dir_all(base).unwrap();
    // The real path: DriveCraft refuses a folder behind a link.
    let base = base.canonicalize().unwrap();
    #[cfg(windows)] // Without "\\?\", as the user selects a folder.
    let base = PathBuf::from(base.to_str().unwrap().trim_start_matches(r"\\?\"));
    let folder = base.join(name);
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join(MARKER), "").unwrap();
    folder
}

fn write(file: &Path, text: &str, time: SystemTime) {
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
    let file = fs::File::options().write(true).open(file).unwrap();
    file.set_modified(time).unwrap();
}

/// All files under `root`, by the NFC form of the path. Two names that differ
/// only in the form keep both: the second one gets its real name.
fn tree(root: &Path) -> Files {
    fn walk(dir: &Path, prefix: &str, out: &mut Files) {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = entry.file_name().into_string().unwrap();
            let path = format!("{prefix}{name}");
            if entry.path().is_dir() {
                walk(&entry.path(), &format!("{path}/"), out);
            } else {
                let Ok(text) = fs::read(entry.path()) else {
                    continue; // rclone just renamed its temporary file.
                };
                let text = String::from_utf8_lossy(&text).into_owned();
                let key = match nfc(&path) {
                    key if out.contains_key(&key) => format!("{path} (NFD)"),
                    key => key,
                };
                out.insert(key, text);
            }
        }
    }
    let mut out = Files::new();
    walk(root, "", &mut out);
    out
}
