//! The sign-in to an SMB share, with a real server (`scripts/test-servers.sh
//! smb`: Samba in Docker, or Windows itself in CI). The syncs are in
//! `accounts.rs`. Without `DRIVECRAFT_TEST_ACCOUNT_SMB`, these tests do
//! nothing.

use std::fs;
use std::process::Command as Process;
use std::time::Instant;

use drivecraft_core::Settings;

use crate::accounts::SECRET;
use crate::host::{Cmd, Ev};
use crate::support::Drive;

struct Share {
    d: Drive,
    /// `host:port`.
    server: String,
    user: String,
    password: String,
}

fn rclone(args: &[&str]) -> String {
    let output = Process::new(drivecraft_rclone_bundle::path())
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "rclone {}", args[0]);
    let text = String::from_utf8(output.stdout).unwrap();
    text.trim_end().to_string()
}

fn share() -> Option<Share> {
    let config = std::env::var(format!("{SECRET}SMB")).unwrap_or_default();
    if config.trim().is_empty() {
        println!("{SECRET}SMB is not set: no test with a real server");
        return None;
    }
    let value = |key: &str| {
        let line = config.lines().find_map(|l| l.strip_prefix(key));
        line.unwrap().trim_start_matches([' ', '=']).to_string()
    };
    Some(Share {
        server: format!("{}:{}", value("host"), value("port")),
        user: value("user"),
        password: rclone(&["reveal", "--", &value("pass")]),
        d: Drive::real("smb", &config),
    })
}

impl Share {
    /// Signs in and waits for the error with `reason`.
    fn refused(&mut self, account: Option<String>, values: [&str; 4], reason: &str) {
        let values = values.map(String::from);
        self.d.send(Cmd::SignInToShare(account, values));
        self.d.wait(reason, |ev| match ev {
            Ev::Error(e) => e.contains(reason).then_some(()),
            _ => None,
        });
    }

    fn settings(&self) -> Settings {
        let text = fs::read_to_string(self.d.settings_path("settings.toml")).unwrap();
        toml::from_str(&text).unwrap()
    }

    fn rclone_conf(&self) -> String {
        fs::read_to_string(self.d.settings_path("rclone.conf")).unwrap()
    }
}

#[test]
fn real_sign_in() {
    let Some(mut s) = share() else { return };
    s.d.put_online("Docs/a.txt", "old", 10_000);
    s.d.put_online("#recycle/deleted.txt", "old", 10_000);
    s.d.start_engine(&[]);
    let folder = s.d.account.remote_path.clone();
    let (server, user, password) = (s.server.clone(), s.user.clone(), s.password.clone());
    let missing = format!("{folder}/missing");
    let refused = [
        ([&*server, &*folder, &*user, "wrong"], "is not correct"),
        ([&server, "no-share", &user, &password], "share does not"),
        ([&server, &missing, &user, &password], "folder does not"),
        (["localhost:1", &folder, &user, &password], "no connection"),
        ([&server, "a:b", &user, &password], "Check the server"),
        ([&server, &folder, &user, ""], "Type the user name"),
    ];
    for (values, reason) in refused {
        s.refused(None, values, reason);
    }
    assert_eq!(s.settings().accounts.len(), 1);
    assert_eq!(s.rclone_conf().matches('[').count(), 1, "no new remote");

    let user = format!("WORKGROUP\\{user}");
    let values = [server, folder.clone(), user.clone(), password.clone()];
    s.d.send(Cmd::SignInToShare(None, values));
    s.d.wait("the new account", |ev| {
        (*ev == Ev::Accounts(2)).then_some(())
    });
    let new = s.settings().accounts.pop().unwrap().id;
    s.d.sync_after(Cmd::Confirm(new)).ok();
    let account = s.settings().accounts.pop().unwrap();
    assert_eq!((account.remote_path, account.remote_user), (folder, user));
    // The folders of the server do not show.
    assert!(account.pinned.iter().eq(["Docs", "P"]));
    let file = account.local_dir.join("Docs/a.txt");
    assert_eq!(fs::read_to_string(file).unwrap(), "old");
    assert!(!s.rclone_conf().contains(&password), "obscured");
}

/// The password on the server changed. The sync waits for a new sign-in, and
/// a new password that does not work keeps the old one.
#[test]
fn real_password_changes() {
    let Some(mut s) = share() else { return };
    s.d.put_online("Docs/a.txt", "old", 10_000);
    s.d.put_online("Docs/b.txt", "old", 10_000);
    s.d.first_sync();
    s.d.take_host().quit();
    let old = rclone(&["obscure", "not the password"]);
    let conf = s.rclone_conf();
    let changed = conf.lines().map(|line| match line.starts_with("pass ") {
        true => format!("pass = {old}\n"),
        false => format!("{line}\n"),
    });
    fs::write(
        s.d.settings_path("rclone.conf"),
        changed.collect::<String>(),
    )
    .unwrap();
    s.d.put_here("Docs/a.txt", "edited here", 100);
    s.d.start_engine(&[]);
    let id = s.d.id();
    s.d.send(Cmd::Sync(id.clone()));
    s.d.wait("the request to sign in again", |ev| match ev {
        Ev::Error(e) => e.contains("does not accept the password").then_some(()),
        _ => None,
    });
    assert!(s.d.saved_account().needs_sign_in);

    s.refused(Some(id.clone()), ["", "", "", "wrong"], "is not correct");
    assert!(s.rclone_conf().contains(&old), "the old password is back");
    assert!(s.d.saved_account().needs_sign_in);

    let values = ["", "", "", &s.password].map(String::from);
    s.d.sync_after(Cmd::SignInToShare(Some(id), values)).ok();
    assert!(!s.d.saved_account().needs_sign_in);
    s.d.check(&[("Docs/a.txt", "edited here"), ("Docs/b.txt", "old")], &[]);
    s.d.check_settled();
}

/// The computer is away from the network of the server. The sync stops soon,
/// because it blocks the other accounts. rclone alone waits some minutes.
#[test]
fn real_server_does_not_answer() {
    let Some(mut s) = share() else { return };
    s.d.put_online("Docs/a.txt", "old", 10_000);
    s.d.first_sync();
    s.d.take_host().quit();
    let conf = s.rclone_conf();
    let host = s.server.split(':').next().unwrap();
    // An address of a private network that is not there.
    let away = conf.replace(&format!("host = {host}"), "host = 10.255.255.1");
    assert_ne!(away, conf);
    fs::write(s.d.settings_path("rclone.conf"), away).unwrap();
    s.d.start_engine(&[]);
    s.d.put_here("Docs/b.txt", "new here", 100);
    let start = Instant::now();
    let synced = s.d.sync();
    let time = start.elapsed();
    assert!(!synced.ok && time.as_secs() < 40, "{time:?}");
    let error = synced.errors().join("\n");
    assert!(error.contains("no connection to the server"), "{error}");
    assert!(!s.d.saved_account().needs_sign_in);

    s.d.take_host().quit();
    fs::write(s.d.settings_path("rclone.conf"), conf).unwrap();
    s.d.start_engine(&[]);
    s.d.sync().ok();
    s.d.check(&[("Docs/a.txt", "old"), ("Docs/b.txt", "new here")], &[]);
    s.d.check_settled();
}

/// The recycle bin and the other folders of the server never sync, also when
/// the settings have them.
#[test]
fn real_server_folders() {
    let Some(mut s) = share() else { return };
    let private = ["#recycle", "@eaDir", "$RECYCLE.BIN"];
    let id = s.d.id();
    s.d.put_online("Docs/a.txt", "old", 10_000);
    for folder in private {
        s.d.put_online(&format!("{folder}/x.txt"), "old", 10_000);
    }
    s.d.start_engine(&[]);
    for folder in private {
        s.d.send(Cmd::SetKeep(id.clone(), folder.into(), true));
    }
    s.d.send(Cmd::Confirm(id));
    s.d.wait_sync().ok();
    assert!(s.d.here().keys().eq(["Docs/a.txt"]));
    s.d.check_settled();
    assert_eq!(s.d.online().len(), 4);
}
