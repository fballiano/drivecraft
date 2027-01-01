//! The main uses of an account, with a local test server and, when its
//! sign-in is there, with a real account.
//!
//! `DRIVECRAFT_TEST_ACCOUNT_<PROVIDER>` has the rclone configuration of a test
//! account (`scripts/test-account.sh`, `scripts/test-accounts.sh`) or of a
//! server in Docker (`scripts/test-servers.sh`). Without it, a `real_` test
//! does nothing. Run one of them at a time for a real account
//! (`--test-threads=1`): a provider limits the requests.
//!
//! A test never leaves its own folder: the engine gets it as the
//! `remote_path` of the account, and `Remote` puts it before each path. The
//! folder `drivecraft-ci` must be there. It shows that this is a test account.

use std::fs;
use std::hash::{BuildHasher, RandomState};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command as Process, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use drivecraft_core::signin::NO_CONNECTION;
use drivecraft_core::{koofr, snapshot};

use crate::host::{Cmd, Ev};
use crate::support::{Drive, Online};

/// The start of the names of the variables with a sign-in.
pub const SECRET: &str = "DRIVECRAFT_TEST_ACCOUNT_";
const PARENT: &str = "drivecraft-ci";
const DAY: u64 = 24 * 60 * 60;

/// The output of the bundled rclone, for a command without a remote.
pub fn rclone(args: &[&str]) -> String {
    let output = Process::new(drivecraft_rclone_bundle::path())
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "rclone {}", args[0]);
    let text = String::from_utf8(output.stdout).unwrap();
    text.trim_end().to_string()
}

/// The folder of one test in a real account, through the bundled rclone.
pub struct Remote {
    provider: String,
    /// The folder in the account: `drivecraft-ci/run-<time>-<random>`. Tests on
    /// several computers use one account at the same time.
    pub folder: String,
    config: PathBuf,
}

impl Remote {
    pub fn new(provider: &str, config: &str, root: &Path) -> Remote {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let now = now.as_secs();
        // A copy of its own: the engine renews the token in the other one.
        let dir = root.join("account");
        drivecraft_core::settings::create_private_dir(&dir).unwrap();
        let file = dir.join("rclone.conf");
        fs::write(&file, config).unwrap();
        // The keys of a new `RandomState` are random.
        let random = RandomState::new().hash_one(std::process::id());
        let remote = Remote {
            provider: provider.into(),
            folder: format!("{PARENT}/run-{now}-{random:016x}"),
            config: file,
        };
        // The folders of runs that stopped before their end.
        let folders = remote.rclone(&["lsf", "--dirs-only", &format!("{provider}:{PARENT}")]);
        for old in folders.lines().map(|line| line.trim_end_matches('/')) {
            if is_old_run(old, now) {
                // Another test can remove it at the same time.
                let old = format!("{provider}:{PARENT}/{old}");
                remote.purge(&old);
            }
        }
        for folder in ["P", "Docs"] {
            remote.rclone(&["mkdir", &remote.path(folder)]);
        }
        remote
    }

    /// A failure is no failure of the test, but CI shows it: the next run tries
    /// again after one day.
    fn purge(&self, folder: &str) {
        let done = self.command(&["purge", folder]).output();
        if !done.is_ok_and(|output| output.status.success()) {
            // Not `println!`: the output of a test that passes does not show.
            let mut err = std::io::stderr();
            let _ = writeln!(
                err,
                "::warning::Cannot delete a test folder of {}.",
                self.provider
            );
        }
    }

    fn path(&self, path: &str) -> String {
        format!("{}:{}/{path}", self.provider, self.folder)
    }

    /// Uploads all files in `from`. A provider without times does not see a
    /// change that keeps the size, so each file goes.
    pub fn upload(&self, from: &Path) {
        let from = from.to_str().unwrap();
        self.rclone(&["copy", "--ignore-times", from, &self.path("")]);
    }

    /// The error of a command that the provider refuses. None when it works.
    fn refusal(&self, args: &[&str]) -> Option<String> {
        let output = self.command(args).args(["--retries", "1"]).output();
        let output = output.unwrap();
        let error = String::from_utf8_lossy(&output.stderr).into_owned();
        (!output.status.success()).then_some(error)
    }

    pub fn download(&self, to: &Path) {
        fs::create_dir_all(to).unwrap();
        self.rclone(&["copy", &self.path(""), to.to_str().unwrap()]);
    }

    /// The names of all files, as the provider has them.
    pub fn names(&self) -> Vec<String> {
        let names = self.rclone(&["lsf", "-R", "--files-only", &self.path("")]);
        names.lines().map(String::from).collect()
    }

    pub fn read(&self, path: &str) -> String {
        self.rclone(&["cat", &self.path(path)])
    }

    pub fn delete(&self, path: &str) {
        self.rclone(&["deletefile", &self.path(path)]);
    }

    fn rclone(&self, args: &[&str]) -> String {
        let output = self.command(args).output().unwrap();
        assert!(
            output.status.success(),
            "rclone {}: {}",
            args[0],
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn command(&self, args: &[&str]) -> Process {
        let mut command = Process::new(drivecraft_rclone_bundle::path());
        for (name, _) in std::env::vars_os() {
            let name = name.to_string_lossy().into_owned();
            if name.starts_with("RCLONE_") || name.starts_with(SECRET) {
                command.env_remove(name);
            }
        }
        command
            .args(args)
            .arg("--config")
            .arg(&self.config)
            // As in the engine: rclone does not try a refused batch again, and
            // other jobs write in the same Dropbox account.
            .env("RCLONE_DROPBOX_BATCH_MODE", "off")
            .stdin(Stdio::null());
        command
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        // Also after a failure. The next run removes what stays.
        self.purge(&self.path(""));
        let _ = fs::remove_file(&self.config);
    }
}

/// True for the folder of a test that started more than one day ago.
fn is_old_run(folder: &str, now: u64) -> bool {
    let time = folder.strip_prefix("run-").and_then(|r| r.split_once('-'));
    time.and_then(|(time, _)| time.parse::<u64>().ok())
        .is_some_and(|time| time.saturating_add(DAY) < now)
}

#[test]
fn only_old_runs_go() {
    let now = 10 * DAY;
    assert!(is_old_run("run-100-7-0", now));
    let recent = format!("run-{}-7-0", now - 100);
    for other in [&recent, "run-x-7-0", "run-100", "Photos", "", "100-7-0"] {
        assert!(!is_old_run(other, now), "{other}");
    }
}

/// What a scenario must know about its account.
struct Case {
    d: Drive,
    /// The provider gives times: the newer version keeps the name.
    times: bool,
    /// Deletes go online without a question.
    trash: bool,
    /// The online side handles a new letter case as it says. A local server on
    /// macOS or Windows does not: its disk has one file for both names.
    letter_case: bool,
    /// The online side can have `a.txt` and `A.txt` in one folder.
    two_names: bool,
    /// The provider accepts a name with an emoji (`known_limits`).
    emoji: bool,
    /// The provider gives each name the NFC form (`known_limits`).
    changes_form: bool,
}

type Scenario = fn(Case);

fn local(kind: Online, scenario: Scenario) {
    let d = Drive::new(kind, |_| {});
    // The local server has the letter case of the disk.
    let two_names = !drivecraft_core::ondemand::ignores_letter_case(&d.online_path(""));
    scenario(Case {
        d,
        times: kind != Online::Mega,
        trash: kind != Online::Sftp,
        letter_case: kind == Online::OneDrive || two_names,
        two_names,
        emoji: true,
        changes_form: false,
    });
}

fn real(provider: &str, scenario: Scenario) {
    let name = format!("{SECRET}{}", provider.to_uppercase());
    let config = std::env::var(&name).unwrap_or_default();
    if config.trim().is_empty() {
        println!("{name} is not set: no test with a real account");
        return;
    }
    scenario(Case {
        d: Drive::real(provider, &config),
        times: provider != "mega",
        trash: matches!(provider, "onedrive" | "dropbox" | "mega"),
        letter_case: true,
        two_names: !matches!(provider, "onedrive" | "dropbox" | "koofr" | "smb"),
        emoji: provider != "koofr",
        changes_form: matches!(provider, "dropbox" | "koofr" | "nextcloud"),
    });
}

macro_rules! scenarios {
    ($($name:ident),+ $(,)?) => {
        mod local {
            use super::Online;
            $(#[test]
            fn $name() {
                std::thread::scope(|scope| {
                    for kind in [Online::OneDrive, Online::Mega, Online::Sftp] {
                        scope.spawn(move || super::local(kind, super::$name));
                    }
                });
            })+
        }
        mod real_onedrive {
            $(#[test]
            fn $name() {
                super::real("onedrive", super::$name);
            })+
        }
        mod real_dropbox {
            $(#[test]
            fn $name() {
                super::real("dropbox", super::$name);
            })+
        }
        mod real_mega {
            $(#[test]
            fn $name() {
                super::real("mega", super::$name);
            })+
        }
        mod real_koofr {
            $(#[test]
            fn $name() {
                super::real("koofr", super::$name);
            })+
        }
        mod real_nextcloud {
            $(#[test]
            fn $name() {
                super::real("nextcloud", super::$name);
            })+
        }
        mod real_sftp {
            $(#[test]
            fn $name() {
                super::real("sftp", super::$name);
            })+
        }
        mod real_s3 {
            $(#[test]
            fn $name() {
                super::real("s3", super::$name);
            })+
        }
        mod real_smb {
            $(#[test]
            fn $name() {
                super::real("smb", super::$name);
            })+
        }
    };
}

scenarios!(
    changes_in_both_directions,
    both_sides_change,
    placeholders,
    many_changes_ask,
    a_replaced_folder_asks,
    special_names,
    a_full_resync,
    two_names_online,
    an_old_version_goes,
    refused_names,
    known_limits,
    private_folders,
    a_refused_sign_in,
    a_server_that_does_not_answer,
);

/// New files, edits, and deletes, in a folder that is on.
fn changes_in_both_directions(Case { mut d, .. }: Case) {
    let old = ["a", "b", "c", "d", "e"].map(|name| format!("Docs/{name}.txt"));
    let files: Vec<(&str, &str)> = old.iter().map(|p| (p.as_str(), "old")).collect();
    d.put_all_online(&files, 10_000);
    d.first_sync();
    d.check(&files, &[]);
    d.put_here("Docs/a.txt", "edited here", 100);
    d.put_here("Docs/new/here.txt", "new here", 100);
    d.delete_here("Docs/b.txt");
    d.put_all_online(
        &[
            ("Docs/c.txt", "edited online"),
            ("Docs/new/online.txt", "new online"),
        ],
        100,
    );
    d.delete_online("Docs/d.txt");
    d.sync().ok();
    d.check(
        &[
            ("Docs/a.txt", "edited here"),
            ("Docs/c.txt", "edited online"),
            ("Docs/e.txt", "old"),
            ("Docs/new/here.txt", "new here"),
            ("Docs/new/online.txt", "new online"),
        ],
        &[],
    );
    d.check_settled();
}

/// Both versions stay. The newer one keeps the name. Without times, both get a
/// conflict name.
fn both_sides_change(Case { mut d, times, .. }: Case) {
    d.put_all_online(&[("Docs/a.txt", "old"), ("Docs/b.txt", "old")], 10_000);
    d.first_sync();
    d.put_here("Docs/a.txt", "here, older", 2_000);
    d.put_online("Docs/a.txt", "online, newer version", 100);
    d.sync().ok();
    d.check_versions("Docs/a.txt", &["here, older", "online, newer version"]);
    let keeps = times.then_some("online, newer version");
    assert_eq!(d.here().get("Docs/a.txt").map(String::as_str), keeps);
    d.check_settled();
}

/// Files on demand: a download, an edit, a rename, and deletes on each side.
fn placeholders(Case { mut d, trash, .. }: Case) {
    let old = ["a", "b", "c", "d", "sub/e"].map(|name| format!("P/{name}.txt"));
    let files: Vec<(&str, &str)> = old.iter().map(|p| (p.as_str(), "old")).collect();
    d.put_all_online(&files, 10_000);
    d.first_sync();
    assert_eq!(d.here().len(), 0);
    let names = ["P/a.txt", "P/b.txt", "P/c.txt", "P/d.txt", "P/sub"];
    assert!(d.placeholders().iter().eq(names.iter()));
    d.download(&["P/a.txt", "P/b.txt"]);
    d.sync().ok();
    d.put_here("P/a.txt", "edited here", 100);
    d.delete_online("P/b.txt");
    fs::remove_file(d.here_path("P/c.txt.drivecraft")).unwrap();
    let path = |name: &str| d.here_path(&format!("P/{name}.drivecraft"));
    fs::rename(path("d.txt"), path("renamed.txt")).unwrap();
    d.sync().ok();
    let waiting = d.pending_deletes();
    assert_eq!(waiting.is_empty(), trash, "{waiting:?}");
    if !trash {
        d.answer(waiting, true);
    }
    let online = d.online();
    let online: Vec<(&str, &str)> = online.iter().map(|(p, t)| (&**p, &**t)).collect();
    let wanted = [
        ("P/a.txt", "edited here"),
        ("P/renamed.txt", "old"),
        ("P/sub/e.txt", "old"),
    ];
    assert_eq!(online, wanted);
    assert_eq!(d.trash().into_values().collect::<Vec<_>>(), ["old"]);
    d.check_settled();
    // The local copy goes, and the file stays online.
    let id = d.id();
    d.sync_after(Cmd::FreeUp(id, "P".into())).ok();
    d.sync().ok();
    assert_eq!(d.here().len(), 0);
    assert_eq!(d.online()["P/a.txt"], "edited here");
}

/// Most of many downloaded files change: DriveCraft asks first.
fn many_changes_ask(Case { mut d, .. }: Case) {
    let names: Vec<String> = (0..25).map(|i| format!("P/m{i:02}.txt")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let files: Vec<(&str, &str)> = names.iter().map(|p| (*p, "old")).collect();
    d.put_all_online(&files, 10_000);
    d.ready(&names);
    for name in &names {
        d.put_here(name, "edited here", 100);
    }
    d.sync().ok();
    let waiting = d.saved_account().pending_changes;
    assert_eq!(waiting.len(), 25);
    assert!(d.online().values().all(|t| t == "old"), "no answer yet");
    let id = d.id();
    d.sync_after(Cmd::ConfirmChanges(id, waiting)).ok();
    let online = d.online();
    assert_eq!(online.len(), 25);
    assert!(online.values().all(|t| t == "edited here"), "{online:?}");
    d.check_settled();
}

/// The user replaces a folder that is on with a newer version: most files are
/// gone, one has an edit, and one is new. DriveCraft asks first (issue #68).
fn a_replaced_folder_asks(Case { mut d, .. }: Case) {
    let names: Vec<String> = (0..25).map(|i| format!("Docs/m{i:02}.txt")).collect();
    let files: Vec<(&str, &str)> = names.iter().map(|p| (p.as_str(), "old")).collect();
    d.put_all_online(&files, 10_000);
    d.first_sync();
    for name in &names[..20] {
        d.delete_here(name);
    }
    d.put_here(&names[20], "edited here", 100);
    d.put_here("Docs/new.txt", "new here", 100);
    assert!(!d.sync().ok, "no answer yet");
    let waiting = d.saved_account().stopped_changes;
    assert!(waiting.keys().eq(&names[..21]), "{waiting:?}");
    let online = d.online();
    assert_eq!(online.len(), 25);
    assert!(online.values().all(|t| t == "old"), "{online:?}");
    let id = d.id();
    d.sync_after(Cmd::SyncStopped(id, waiting)).ok();
    let mut wanted = files[21..].to_vec();
    wanted.extend([(files[20].0, "edited here"), ("Docs/new.txt", "new here")]);
    d.check(&wanted, &[]);
    d.check_settled();
}

/// Names with other letters and characters, and a new letter case.
fn special_names(case: Case) {
    let Case {
        mut d,
        letter_case,
        emoji,
        changes_form,
        ..
    } = case;
    let names = [
        "Docs/Caf\u{e9} #1 & 50%.txt",
        "Docs/\u{65e5}\u{672c}\u{8a9e}.txt",
        "Docs/two  spaces/[x] 'q'.txt",
        "Docs/Upper.txt",
        if emoji {
            "P/\u{dc}ber \u{1f600}.txt"
        } else {
            "P/\u{dc}ber.txt"
        },
    ];
    let files = names.map(|name| (name, "old"));
    d.put_all_online(&files, 10_000);
    d.first_sync();
    d.download(&[names[4]]);
    d.sync().ok();
    d.check(&files, &[]);
    for name in &names[..3] {
        d.put_here(name, "edited here", 100);
    }
    let renamed = if letter_case {
        "Docs/upper.txt"
    } else {
        names[3]
    };
    fs::rename(d.here_path(names[3]), d.here_path(renamed)).unwrap();
    d.put_here("Docs/Cafe\u{301}/nfd.txt", "nfd", 100);
    d.sync().ok();
    let online = d.online();
    assert_eq!(online, d.here());
    assert_eq!(online[renamed], "old");
    assert_eq!(online["Docs/Caf\u{e9}/nfd.txt"], "nfd");
    assert_eq!(online.len(), 6);
    if changes_form && cfg!(target_os = "macos") {
        // bisync renames the folder here (`Engine::name_new_folders`), and
        // changes nothing else.
        let synced = d.sync().ok();
        for kind in ["Uploaded", "DeletedOnline"] {
            assert!(synced.changed(kind).is_empty(), "{kind}: {synced:?}");
        }
        for kind in ["Downloaded", "DeletedHere"] {
            let mut paths = synced.changed(kind).into_iter();
            assert!(
                paths.all(|p| p == "Docs/Caf\u{e9}/nfd.txt"),
                "{kind}: {synced:?}"
            );
        }
        assert!(d.placeholders().is_empty());
        assert_eq!((d.here(), d.online()), (online.clone(), online));
    }
    d.check_settled();
}

/// Two files online whose names differ only in the letter case. macOS and
/// Windows can have only one of them. No version may be lost online.
fn two_names_online(
    Case {
        mut d, two_names, ..
    }: Case,
) {
    let files = [("Docs/a.txt", "small"), ("P/a.txt", "small")];
    d.put_all_online(&files, 10_000);
    d.put_online("Docs/x.txt", "x", 10_000);
    d.first_sync();
    d.put_online("Docs/A.txt", "CAPITAL", 5_000);
    d.put_online("P/A.txt", "CAPITAL", 5_000);
    let before = d.online();
    // Without this check, the test passes and tests nothing.
    assert_eq!(before.len() == 5, two_names, "two names: {before:?}");
    if !two_names {
        return; // The provider has one file for both names.
    }
    let texts = |d: &Drive| {
        let mut texts: Vec<_> = d.online().into_iter().collect();
        texts.sort();
        texts
    };
    let wanted = texts(&d);
    for _ in 0..3 {
        d.sync();
        println!(
            "HERE {:?} PH {:?} ONLINE {:?}",
            d.here(),
            d.placeholders(),
            d.online()
        );
    }
    assert_eq!(texts(&d), wanted, "changed online");
    d.check_settled();
}

/// A full resync keeps an edit of the same size (issue #48).
fn a_full_resync(Case { mut d, .. }: Case) {
    d.put_all_online(&[("Docs/a.txt", "one"), ("Docs/b.txt", "bbb")], 10_000);
    d.first_sync();
    d.put_here("Docs/a.txt", "two", 100);
    let id = d.id();
    d.sync_after(Cmd::Resync(id)).ok();
    d.check(&[("Docs/a.txt", "two"), ("Docs/b.txt", "bbb")], &[]);
    d.check_settled();
}

/// MEGA has two files with one name after it refused the delete of an old
/// version (go-mega issue #67). Two uploads at the same time do that too. An
/// edit replaces only one of them, and the other one must go.
fn an_old_version_goes(Case { mut d, .. }: Case) {
    let Some(remote) = d.remote().filter(|r| r.provider == "mega") else {
        return;
    };
    let (slow, fast) = (d.settings_path("slow"), d.settings_path("fast"));
    fs::write(&slow, "a".repeat(20_000)).unwrap();
    fs::write(&fast, "b").unwrap();
    let (slow, fast) = (slow.to_str().unwrap(), fast.to_str().unwrap());
    let to = remote.path("Docs/a.txt");
    let mut upload = remote.command(&["copyto", slow, &to, "--bwlimit-file", "1k"]);
    let mut upload = upload.spawn().unwrap();
    std::thread::sleep(std::time::Duration::from_secs(8));
    remote.rclone(&["copyto", fast, &to]);
    assert!(upload.wait().unwrap().success());
    // Without this check, the test passes and tests nothing.
    assert_eq!(remote.names(), ["Docs/a.txt", "Docs/a.txt"]);
    d.first_sync();
    d.put_here("Docs/a.txt", "edited here", 100);
    d.sync().ok();
    assert_eq!(d.remote().unwrap().names(), ["Docs/a.txt"]);
    d.check(&[("Docs/a.txt", "edited here")], &[]);
    d.check_settled();
}

/// Dropbox refuses some names of system files, and one of them stopped each
/// sync (issue #62, `snapshot::refused_names`). They stay on this computer.
fn refused_names(Case { mut d, .. }: Case) {
    if d.remote().is_none_or(|r| r.provider != "dropbox") {
        return; // `issues.rs` has the case without an account.
    }
    d.put_all_online(&[("Docs/a.txt", "old"), ("Docs/b.txt", "old")], 10_000);
    d.put_here(".dropbox", "app", 100);
    d.first_sync();
    let mut names = vec!["Docs/.dropbox", "Docs/Desktop.ini", "P/.dropbox.attr"];
    if cfg!(unix) {
        names.push("Docs/Icon\r");
    }
    for name in &names {
        d.put_here(name, "system", 100);
    }
    d.put_here("Docs/new.txt", "new here", 100);
    d.delete_here("Docs/a.txt");
    d.sync().ok();
    let online: Vec<String> = d.online().into_keys().collect();
    assert_eq!(online, ["Docs/b.txt", "Docs/new.txt"]);
    for name in names.iter().chain(&[".dropbox"]) {
        assert!(d.here_path(name).exists(), "{name} is gone");
    }
    d.check_settled();
}

/// The limits of the providers that DriveCraft or these tests work around. A
/// failure here is perhaps good news: the provider changed, and the special
/// handling can go. Then change the texts for the user too.
fn known_limits(case: Case) {
    let Case {
        d,
        times,
        emoji,
        changes_form,
        ..
    } = case;
    let Some(remote) = d.remote() else {
        return; // A local server has only the limits that the tests give it.
    };
    let file = d.settings_path("limit");
    fs::write(&file, "x").unwrap();
    let old = SystemTime::now() - std::time::Duration::from_secs(10_000);
    let handle = fs::File::options().write(true).open(&file).unwrap();
    handle.set_modified(old).unwrap();
    let file = file.to_str().unwrap();
    // MEGA (`Provider::computer_wins`): no modification times.
    remote.rclone(&["copyto", file, &remote.path("time.txt")]);
    let listed = remote.rclone(&["lsjson", &remote.path("time.txt")]);
    let listed: serde_json::Value = serde_json::from_str(&listed).unwrap();
    let time = listed[0]["ModTime"].as_str().unwrap();
    let time: jiff::Timestamp = time.parse().unwrap();
    let old = jiff::Timestamp::try_from(old).unwrap();
    let keeps = time.as_second().abs_diff(old.as_second()) <= 2;
    assert_eq!(keeps, times, "the provider keeps the modification times");
    // Koofr: error 400 for an emoji (December 2026).
    let refused = remote.refusal(&["copyto", file, &remote.path("\u{1f600}.txt")]);
    assert_eq!(refused.is_none(), emoji, "an emoji in a name: {refused:?}");
    if let Some(error) = refused {
        assert!(error.contains("Got 400"), "another error: {error}");
    }
    // Dropbox, Koofr, and Nextcloud: a name gets the NFC form.
    remote.rclone(&["copyto", file, &remote.path("Cafe\u{301}.txt")]);
    let names = remote.rclone(&["lsf", &remote.path("")]);
    let kept = names.lines().any(|name| name == "Cafe\u{301}.txt");
    let changed = names.lines().any(|name| name == "Caf\u{e9}.txt");
    assert_eq!((kept, changed), (!changes_form, changes_form), "{names}");
    // Dropbox: no system files (`snapshot::refused_names`).
    for name in snapshot::refused_names(&remote.provider) {
        let refused = remote.refusal(&["copyto", file, &remote.path(name)]);
        let refused = refused.unwrap_or_default();
        assert!(refused.contains("disallowed"), "{name}: {refused}");
    }
    // Koofr: no download of some file types (`koofr::BLOCKED_TYPES`).
    if remote.provider == "koofr" {
        let folder = d.settings_path("types");
        fs::create_dir(&folder).unwrap();
        for kind in koofr::BLOCKED_TYPES.iter().chain(&["txt"]) {
            fs::write(folder.join(format!("a.{kind}")), "x").unwrap();
        }
        remote.rclone(&["copy", folder.to_str().unwrap(), &remote.path("types")]);
        let blocked = |kind: &str| {
            let error = remote.refusal(&["cat", &remote.path(&format!("types/a.{kind}"))]);
            error.is_some_and(|error| koofr::is_blocked(&error))
        };
        assert!(!blocked("txt"));
        let free: Vec<_> = koofr::BLOCKED_TYPES
            .iter()
            .filter(|kind| !blocked(kind))
            .collect();
        assert!(free.is_empty(), "Koofr lets these types download: {free:?}");
    }
}

/// The recycle bins and the other folders of a server never sync, also when
/// the settings have them. DriveCraft does not offer to sync a local folder
/// with such a name, and the sign-out window lists it: its files are only here.
fn private_folders(Case { mut d, .. }: Case) {
    let mut private = d.account.private_folders().to_vec();
    // Two letter cases of one name are one folder on some disks.
    private.dedup_by_key(|name| name.to_lowercase());
    d.put_online("Docs/a.txt", "old", 10_000);
    d.put_here("Mine/new.txt", "here", 100);
    d.put_here(".hidden/new.txt", "here", 100);
    for folder in &private {
        d.put_online(&format!("{folder}/online.txt"), "old", 10_000);
        d.put_here(&format!("{folder}/here.txt"), "here", 100);
    }
    let online = d.online();
    assert_eq!(online.len(), 1 + private.len());
    d.first_sync();
    let account = d.saved_account();
    assert_eq!(account.new_local_folders(), ["Mine"]);
    let mut wanted = [&private[..], &["Mine", ".hidden"]].concat();
    let mut only_here = account.folders_only_here().unwrap();
    wanted.sort();
    only_here.sort();
    assert_eq!(only_here, wanted);
    let id = d.id();
    for folder in &private {
        d.send(Cmd::SetKeep(id.clone(), folder.to_string(), true));
    }
    d.sync().ok();
    assert_eq!(d.online(), online);
    for folder in &private {
        assert!(d.here_path(folder).join("here.txt").exists());
        assert!(!d.here_path(folder).join("online.txt").exists());
    }
}

/// The rclone configuration with a sign-in that the provider refuses.
fn refused_sign_in(conf: &str, other_key: &Path) -> String {
    let token = r#"{"access_token":"x","token_type":"Bearer","refresh_token":"x","expiry":"2020-01-01T00:00:00Z"}"#;
    let mut changed = false;
    let lines = conf.lines().map(|line| {
        let name = line.split_once(" = ").map_or("", |(name, _)| name);
        let value = match name {
            "pass" | "password" => rclone(&["obscure", "not the password"]),
            "secret_access_key" => "not-the-secret-key".into(),
            "key_file" => {
                drivecraft_core::sftp::device_key(other_key).unwrap();
                other_key.display().to_string()
            }
            "token" => token.into(),
            _ => return format!("{line}\n"),
        };
        changed = true;
        format!("{name} = {value}\n")
    });
    let conf = lines.collect();
    assert!(changed, "no sign-in in the configuration");
    conf
}

/// The provider refuses the sign-in: the user changed the password, or removed
/// the key. DriveCraft finds it at the start (S3: at the sync). No sync runs
/// until a new sign-in, a file on demand gives an error, and no change of this
/// time is lost.
fn a_refused_sign_in(Case { mut d, .. }: Case) {
    let provider = d.account.provider.as_str();
    if provider == "mega" || (provider == "onedrive" && d.remote().is_none()) {
        return; // MEGA is frozen, and the local folder has no sign-in.
    }
    let files = [("Docs/a.txt", "old"), ("Docs/b.txt", "old")];
    d.put_all_online(&[files[0], files[1], ("P/c.txt", "old")], 10_000);
    d.first_sync();
    d.take_host().quit();
    let file = d.settings_path("rclone.conf");
    let conf = fs::read_to_string(&file).unwrap();
    let refused = refused_sign_in(&conf, &d.settings_path("other-key"));
    fs::write(&file, refused).unwrap();
    d.put_here("Docs/a.txt", "edited here", 100);
    d.delete_here("Docs/b.txt");
    d.start_engine(&[]);
    let id = d.id();
    d.send(Cmd::Sync(id));
    d.wait_error("Sign in again");
    assert!(d.saved_account().needs_sign_in);
    d.send(Cmd::Open(d.here_path("P/c.txt.drivecraft")));
    d.wait_error("c.txt");
    d.take_host().quit();
    assert!(d.placeholders().contains("P/c.txt"));
    assert_eq!(d.online().len(), 3);
    assert_eq!(d.online()["Docs/a.txt"], "old");
    // The new sign-in. The one of SMB is in `smb.rs`.
    fs::write(&file, conf).unwrap();
    d.change_saved_account(|a| a.needs_sign_in = false);
    d.start_engine(&[]);
    d.sync().ok();
    d.check(&[("Docs/a.txt", "edited here")], &[("P/c.txt", "old")]);
    d.check_settled();
}

/// The computer is away from the network of the server. A sync and a file on
/// demand stop soon, because they block the other accounts, and no change is
/// lost.
fn a_server_that_does_not_answer(Case { mut d, .. }: Case) {
    let servers = ["nextcloud", "sftp", "s3", "smb"];
    // Not in each local run: it waits for more than one minute.
    if !servers.contains(&d.account.provider.as_str()) || d.remote().is_none() {
        return;
    }
    d.put_all_online(&[("Docs/a.txt", "old"), ("P/c.txt", "old")], 10_000);
    d.first_sync();
    d.take_host().quit();
    let file = d.settings_path("rclone.conf");
    let conf = fs::read_to_string(&file).unwrap();
    // An address of a private network that is not there.
    let away = conf
        .replace("localhost", "10.255.255.1")
        .replace("127.0.0.1", "10.255.255.1");
    // Not `assert_ne`: it prints the configuration.
    assert!(away != conf, "the server is not on this computer");
    fs::write(&file, away).unwrap();
    d.start_engine(&[]);
    // rclone alone waits some minutes in each step.
    d.host().timeout = Duration::from_secs(60);
    d.send(Cmd::Open(d.here_path("P/c.txt.drivecraft")));
    let error = d.wait_error("c.txt");
    assert!(error.ends_with(&format!(": {NO_CONNECTION}")), "{error}");
    assert!(!error.contains("The sync stopped"), "{error}");
    d.put_here("Docs/b.txt", "new here", 100);
    let synced = d.sync();
    assert!(!synced.ok && !d.saved_account().needs_sign_in);
    let errors = synced.errors();
    let wanted = format!("The sync stopped: {NO_CONNECTION}");
    assert_eq!(errors.last(), Some(&wanted), "{errors:?}");
    // S3 never reports the storage use, so nothing asks the server for it.
    let storage = |ev: &Ev| matches!(ev, Ev::Log(text) if text.contains("storage use"));
    let asked = synced.events.iter().any(storage);
    assert_eq!(asked, d.account.provider != "s3");
    d.take_host().quit();
    fs::write(&file, conf).unwrap();
    d.start_engine(&[]);
    d.sync().ok();
    let both = [("Docs/a.txt", "old"), ("Docs/b.txt", "new here")];
    d.check(&both, &[("P/c.txt", "old")]);
    d.check_settled();
}
