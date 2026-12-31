//! The sign-in to an SMB share, with a real server (`scripts/test-servers.sh
//! smb`: Samba in Docker, or Windows itself in CI). The syncs are in
//! `accounts.rs`. Without `DRIVECRAFT_TEST_ACCOUNT_SMB`, these tests do
//! nothing.

use std::fs;

use drivecraft_core::Settings;

use crate::accounts::{SECRET, rclone};
use crate::host::{Cmd, Ev};
use crate::support::Drive;

/// A share that this user cannot read (`scripts/test-servers.sh`).
const CLOSED: &str = "drivecraft-ci-closed";

struct Share {
    d: Drive,
    /// `host:port`.
    server: String,
    user: String,
    password: String,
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
        self.d.wait_error(reason);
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
        ([&server, CLOSED, &user, &password], "no permission"),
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
    s.d.wait_error("does not accept the password");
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

/// The folder in the share is gone, for example after a new name. The sync
/// stops with the reason, and the files here stay.
#[test]
fn real_folder_is_gone() {
    let Some(mut s) = share() else { return };
    s.d.put_online("Docs/a.txt", "old", 10_000);
    s.d.first_sync();
    s.d.take_host().quit();
    s.d.change_saved_account(|a| a.remote_path += "/gone");
    s.d.start_engine(&[]);
    let synced = s.d.sync();
    let errors = synced.errors().join("\n");
    assert!(
        !synced.ok && errors.contains("the folder does not exist"),
        "{errors}"
    );
    assert_eq!(s.d.here()["Docs/a.txt"], "old");
}
