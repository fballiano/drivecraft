//! **Sign in again** in the browser. rclone selects the first drive of the
//! account, and with another drive the next sync deletes the local copies. So
//! `rclone.conf` must keep the drive, whatever stops the sign-in (issue #56).

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::host::Cmd;
use crate::support::{Drive, Online};

/// Each sign-in of rclone waits for the browser at this port.
const PORT: u16 = 53682;
static ONE_SIGN_IN: Mutex<()> = Mutex::new(());

/// A sign-in again that waits for the browser. rclone already selected
/// another drive.
struct SignIn {
    d: Drive,
    conf: PathBuf,
    own_conf: PathBuf,
    /// The process ID of the rclone that signs in.
    rclone: String,
    /// The address that rclone opens in the browser.
    url: String,
    _one: MutexGuard<'static, ()>,
}

fn wait(what: &str, done: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(30);
    while !done() {
        assert!(Instant::now() < end, "no end: {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn sign_in(provider: &str, options: &str) -> SignIn {
    let one = ONE_SIGN_IN.lock().unwrap_or_else(|e| e.into_inner());
    let mut d = Drive::new(Online::OneDrive, |_| {});
    d.first_sync();
    drop(d.take_host());
    let id = d.add_browser_account(provider, options);
    // No browser opens: these programs only write who started them, and with
    // which address.
    let bin = d.settings_path("bin");
    let opened = d.settings_path("opened");
    fs::create_dir(&bin).unwrap();
    for name in ["open", "xdg-open", "x-www-browser", "www-browser"] {
        let file = bin.join(name);
        let to = opened.display();
        let script = format!("#!/bin/sh\necho \"$PPID $1\" > '{to}.new'\nmv '{to}.new' '{to}'\n");
        fs::write(&file, script).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    // No request goes to a real provider.
    let proxy = [
        ("HTTPS_PROXY", "http://127.0.0.1:9"),
        ("NO_PROXY", "127.0.0.1"),
    ];
    d.start_engine(&[("PATH", &path), proxy[0], proxy[1]]);
    d.send(Cmd::SignInAgain(id));
    wait("rclone waits for the browser", || opened.exists());
    let text = fs::read_to_string(&opened).unwrap();
    let (rclone, url) = text.trim().split_once(' ').unwrap();

    let s = SignIn {
        conf: d.settings_path("rclone.conf"),
        own_conf: d.settings_path("sign-in.conf"),
        rclone: rclone.into(),
        url: url.into(),
        d,
        _one: one,
    };
    // As `config reconnect` does just before its end.
    let text = fs::read_to_string(&s.own_conf).unwrap();
    assert!(text.contains("old-drive"));
    assert_eq!(text.matches('[').count(), 1, "only this account");
    let mode = fs::metadata(&s.own_conf).unwrap().permissions().mode();
    assert_eq!(mode & 0o077, 0, "only this user can read it");
    fs::write(&s.own_conf, text.replace("old-drive", "other-drive")).unwrap();
    s
}

/// Stops the rclone of the sign-in, also after a failed test: else it keeps
/// the port.
impl Drop for SignIn {
    fn drop(&mut self) {
        let _ = Command::new("kill")
            .args(["-9", &self.rclone])
            .stderr(Stdio::null())
            .status();
    }
}

impl SignIn {
    fn check_drive(&self) {
        let text = fs::read_to_string(&self.conf).unwrap();
        assert!(text.contains("old-drive") && !text.contains("other-drive"));
    }
}

#[test]
fn a_cancelled_sign_in_keeps_the_drive() {
    let mut s = sign_in("onedrive", "drive_type = business");
    s.d.send(Cmd::CancelSignIn);
    wait("the file of the sign-in is gone", || !s.own_conf.exists());
    s.check_drive();
}

#[test]
fn a_crash_during_a_sign_in_keeps_the_drive() {
    let mut s = sign_in("onedrive", "drive_type = business");
    s.d.take_host().crash();
    // The rclone of the sign-in still runs, also after the next start.
    s.d.start_engine(&[]);
    wait("the file of the sign-in is gone", || !s.own_conf.exists());
    assert!(TcpStream::connect(("127.0.0.1", PORT)).is_ok());
    s.check_drive();
}

/// The user approves the sign-in: the account gets the new token, and keeps
/// its drive.
#[test]
fn a_sign_in_again_takes_the_token_and_not_the_drive() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    // The provider: it gives a token for the code.
    std::thread::spawn(move || {
        for stream in server.incoming() {
            let mut stream = stream.unwrap();
            let _ = stream.read(&mut [0; 4096]);
            let body = r#"{"access_token":"new-token","token_type":"bearer","expires_in":3600}"#;
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    let s = sign_in(
        "dropbox",
        &format!("token_url = http://127.0.0.1:{port}/token"),
    );
    // The browser comes back to rclone with the code.
    let state = s.url.split_once("state=").unwrap().1;
    let mut browser = TcpStream::connect(("127.0.0.1", PORT)).unwrap();
    write!(
        browser,
        "GET /?code=code&state={state} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let _ = browser.read_to_end(&mut Vec::new());
    wait("the account has the new token", || {
        fs::read_to_string(&s.conf).unwrap().contains("new-token")
    });
    s.check_drive();
    assert!(!s.own_conf.exists());
}
