//! The engine of one test, in its own process.
//!
//! The engine reads its folders from the environment, and one process has one
//! environment. So each test starts this test binary again with only the test
//! `engine_host`, which runs the engine. Then the tests run at the same time,
//! and a test can stop its engine at any moment, as a crash does.
//!
//! The protocol is one JSON value on each line: commands on the standard
//! input, events (after `MARK`) on the standard output. When the input ends,
//! also because the test process stopped, the host stops the engine and its
//! rclone.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command as Process, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use drivecraft_core::base_dirs::TEST_HOME;
use drivecraft_core::ondemand::FileChanges;
use drivecraft_core::{Command, Event, Prefs, Settings};
use serde::{Deserialize, Serialize};

/// The file that makes a folder a test folder. The host refuses any other.
pub const MARKER: &str = ".drivecraft-test-home";
const MARK: &str = "@event ";
/// The path of this test program from an older version, for the tests of
/// `update.rs` that start two versions. Without it, they do nothing.
pub const OLD_ENGINE: &str = "DRIVECRAFT_OLD_ENGINE";
/// No step of a test takes so long, also not on a slow CI computer.
const TIMEOUT: Duration = Duration::from_secs(60);

/// The commands that the tests use.
#[derive(Debug, Serialize, Deserialize)]
pub enum Cmd {
    Confirm(String),
    Sync(String),
    Resync(String),
    Download(Vec<PathBuf>),
    Open(PathBuf),
    FreeUp(String, String),
    ConfirmDeletes(String, BTreeSet<String>, bool),
    ConfirmChanges(String, BTreeSet<String>),
    SyncStopped(String, BTreeMap<String, FileChanges>),
    SetKeep(String, String, bool),
    SetOnlineOnly(String, String),
    SetRootOnDemand(String, bool),
    ResolveConflict(String, String, Option<String>),
    SignOut(String, Vec<String>),
    /// Sign out, and keep the folder.
    SignOutKeep(String),
    /// Another folder for the account.
    SetFolder(String, PathBuf),
    SignInAgain(String),
    CancelSignIn,
    /// The account (None: a new one), the server, the share, the user, and the
    /// password of an SMB share.
    SignInToShare(Option<String>, [String; 4]),
    /// The upload and the download limit, in KiB for each second.
    SetLimits(u64, u64),
}

impl From<Cmd> for Command {
    fn from(cmd: Cmd) -> Command {
        match cmd {
            Cmd::Confirm(id) => Command::ConfirmSelection(id),
            Cmd::Sync(id) => Command::SyncAccount(id),
            Cmd::SignInAgain(id) => Command::SignInAgain(id),
            Cmd::CancelSignIn => Command::CancelSignIn,
            Cmd::SignInToShare(account, [server, share, user, password]) => {
                Command::SignInToShare {
                    provider: "smb".into(),
                    account,
                    server,
                    share,
                    user,
                    password,
                }
            }
            Cmd::SetLimits(upload, download) => Command::UpdatePrefs(Prefs {
                upload_limit_kib: upload,
                download_limit_kib: download,
                ..Prefs::from_settings(&Settings::default())
            }),
            Cmd::Resync(id) => Command::ForceResync(id),
            Cmd::Download(files) => Command::DownloadFiles(files),
            Cmd::Open(file) => Command::OpenPlaceholder(file),
            Cmd::FreeUp(account, path) => Command::FreeUp { account, path },
            Cmd::ConfirmDeletes(account, paths, delete) => Command::ConfirmDeletes {
                account,
                paths,
                delete,
            },
            Cmd::ConfirmChanges(account, paths) => Command::ConfirmChanges { account, paths },
            Cmd::SyncStopped(account, changes) => Command::SyncStopped { account, changes },
            Cmd::SetKeep(account, path, keep) => Command::SetKeep {
                account,
                path,
                keep,
            },
            Cmd::SetOnlineOnly(account, path) => Command::SetOnlineOnly { account, path },
            Cmd::SetRootOnDemand(account, on) => Command::SetRootOnDemand { account, on },
            Cmd::ResolveConflict(account, path, keep) => Command::ResolveConflict {
                account,
                path,
                keep,
            },
            Cmd::SetFolder(account, local_dir) => Command::UpdateAccount {
                account,
                name: String::new(),
                local_dir,
            },
            Cmd::SignOutKeep(account) => Command::RemoveAccount {
                account,
                trash_folder: false,
                only_here: Vec::new(),
            },
            Cmd::SignOut(account, only_here) => Command::RemoveAccount {
                account,
                trash_folder: true,
                only_here,
            },
        }
    }
}

/// The events that the tests wait for or show after a failure.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Ev {
    Started,
    Fatal(String),
    Finished {
        ok: bool,
        message: String,
    },
    Log(String),
    Error(String),
    /// The number of downloads that run.
    Downloads(usize),
    Opened(PathBuf),
    /// Files that a sync changed: the kind and the path.
    Changed(Vec<(String, String)>),
    /// The number of accounts after a change of the settings.
    Accounts(usize),
}

fn event(ev: Event) -> Option<Ev> {
    Some(match ev {
        Event::Started { .. } => Ev::Started,
        Event::Fatal(e) => Ev::Fatal(e),
        Event::SyncFinished { ok, message, .. } => Ev::Finished { ok, message },
        Event::Log { text, .. } => Ev::Log(text),
        Event::Error { text, .. } => Ev::Error(text),
        Event::Downloads(running) => Ev::Downloads(running.len()),
        Event::PlaceholderOpened { path, .. } => Ev::Opened(path),
        Event::FilesChanged { changes, .. } => Ev::Changed(
            changes
                .into_iter()
                .map(|c| (format!("{:?}", c.kind), c.path))
                .collect(),
        ),
        Event::Settings(s) => Ev::Accounts(s.accounts.len()),
        _ => return None,
    })
}

/// Not a test: the process that `Host::start` starts. In a normal test run,
/// `TEST_HOME` is not set, and it does nothing.
#[test]
fn engine_host() {
    let Some(home) = std::env::var_os(TEST_HOME).map(PathBuf::from) else {
        return;
    };
    assert!(
        home.join(MARKER).is_file() && std::env::var_os("HOME").is_some_and(|h| h == *home),
        "{} is not a test folder",
        home.display()
    );
    // A release build does not use the test folder, but the real settings.
    assert_eq!(
        drivecraft_core::base_dirs::test_home().as_ref(),
        Some(&home),
        "the sync tests need a debug build"
    );
    let mut engine = drivecraft_core::spawn(
        std::sync::Arc::new(|| {}),
        Some(drivecraft_rclone_bundle::path()),
    );
    let (closed_tx, closed) = channel();
    let commands = engine.tx.clone();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            let Ok(line) = line else { break };
            let cmd: Cmd = serde_json::from_str(&line).expect("a command");
            let _ = commands.send(cmd.into());
        }
        let _ = closed_tx.send(());
    });
    while closed.try_recv().is_err() {
        match engine.rx.recv_timeout(Duration::from_millis(100)) {
            Ok(ev) => {
                if let Some(ev) = event(ev) {
                    // A failed write means that the test process stopped. Then
                    // the input ends too.
                    let line = serde_json::to_string(&ev).unwrap();
                    let _ = writeln!(std::io::stdout(), "\n{MARK}{line}");
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    engine.shutdown();
}

/// The running engine process of a test.
pub struct Host {
    child: Child,
    input: Option<ChildStdin>,
    events: Receiver<Ev>,
    session_file: PathBuf,
    /// The longest time of one step.
    pub timeout: Duration,
}

impl Host {
    /// Starts the engine in the test folder `home`. `env` are more variables,
    /// for example an option of rclone.
    ///
    /// With `OLD_ENGINE` in `env`, its value is the program to start.
    pub fn start(home: &Path, env: &[(&str, &str)]) -> Host {
        let old = env.iter().find(|(name, _)| *name == OLD_ENGINE);
        let program = old.map_or(std::env::current_exe().unwrap(), |(_, path)| path.into());
        let mut command = Process::new(program);
        command
            .args(["--exact", "host::engine_host", "--nocapture"])
            .env("HOME", home)
            .env(TEST_HOME, home)
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        // The user's own options of rclone must not change a test.
        for (name, _) in std::env::vars_os() {
            let name = name.to_string_lossy().into_owned();
            let ours = ["RCLONE_", "XDG_", crate::accounts::SECRET];
            if ours.iter().any(|start| name.starts_with(start)) {
                command.env_remove(name);
            }
        }
        command.envs(env.iter().copied());
        let mut child = command.spawn().unwrap();
        let (tx, events) = channel();
        let output = BufReader::new(child.stdout.take().unwrap());
        std::thread::spawn(move || {
            for line in output.lines() {
                let Ok(line) = line else { break };
                if let Some(json) = line.strip_prefix(MARK) {
                    let _ = tx.send(serde_json::from_str(json).expect("an event"));
                }
            }
        });
        Host {
            input: child.stdin.take(),
            child,
            events,
            session_file: home.join("config/drivecraft/rclone-session.json"),
            timeout: TIMEOUT,
        }
    }

    pub fn send(&mut self, cmd: Cmd) {
        let input = self.input.as_mut().unwrap();
        writeln!(input, "{}", serde_json::to_string(&cmd).unwrap()).unwrap();
        input.flush().unwrap();
    }

    /// Waits for an event for which `wanted` gives a value. `seen` gets all
    /// events until then.
    pub fn wait<T>(
        &mut self,
        what: &str,
        seen: &mut Vec<Ev>,
        mut wanted: impl FnMut(&Ev) -> Option<T>,
    ) -> T {
        let deadline = Instant::now() + self.timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.events.recv_timeout(left) {
                Ok(ev) => {
                    let found = wanted(&ev);
                    seen.push(ev.clone());
                    if let Some(found) = found {
                        return found;
                    }
                    if let Ev::Fatal(e) = ev {
                        panic!("the engine cannot start: {e}");
                    }
                }
                Err(e) => panic!("no {what}: {e}"),
            }
        }
    }

    /// Takes the events that are here already.
    pub fn drain(&mut self, seen: &mut Vec<Ev>) {
        seen.extend(self.events.try_iter());
    }

    /// The process ID of the rclone of this engine.
    pub fn rclone_pid(&self) -> Option<u32> {
        let v = self.rclone_call("core/pid")?;
        v["pid"].as_u64().map(|pid| pid as u32)
    }

    /// The speed limits that rclone uses, for example "512Ki:off".
    pub fn speed_limit(&self) -> Option<String> {
        let v = self.rclone_call("core/bwlimit")?;
        v["rate"].as_str().map(str::to_string)
    }

    /// True while rclone copies a file.
    pub fn transfers(&self) -> bool {
        let stats = self.rclone_call("core/stats");
        stats.is_some_and(|s| s["transferring"].as_array().is_some_and(|t| !t.is_empty()))
    }

    fn rclone_call(&self, method: &str) -> Option<serde_json::Value> {
        use base64::Engine as _;
        let session: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&self.session_file).ok()?).ok()?;
        let login = format!("drivecraft:{}", session["pass"].as_str()?);
        let login = base64::engine::general_purpose::STANDARD.encode(login);
        ureq::post(format!("http://127.0.0.1:{}/{method}", session["port"]))
            .header("Authorization", format!("Basic {login}"))
            .send_json(serde_json::json!({}))
            .ok()?
            .body_mut()
            .read_json()
            .ok()
    }

    /// Stops the engine process at once, as a crash does. Its rclone still
    /// runs: the next start stops it, as after a crash of DriveCraft.
    pub fn crash(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        std::mem::forget(self);
    }

    /// Stops the engine as **Quit** does.
    pub fn quit(self) {
        drop(self);
    }
}

impl Drop for Host {
    /// Stops the engine and its rclone, also after a failed test.
    fn drop(&mut self) {
        drop(self.input.take()); // The host stops the engine and rclone.
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        // After a normal end, the session file is gone, and this does nothing.
        let _ = self.rclone_call("core/quit");
    }
}

/// Stops a process that the test started, by its ID.
pub fn kill(pid: u32) {
    let status = if cfg!(windows) {
        Process::new("taskkill")
            .args(["/F", "/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .status()
    } else {
        Process::new("kill").args(["-9", &pid.to_string()]).status()
    };
    assert!(status.unwrap().success(), "cannot stop the process {pid}");
}
