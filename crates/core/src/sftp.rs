//! SFTP servers and the Hetzner Storage Box: the server address, the SSH
//! key of this computer, and the `authorized_keys` file on the server.
//!
//! The user types the password one time (`SignIn::SshKey`). DriveCraft gives
//! it to rclone through its local API, makes an ed25519 key for this
//! computer, and adds the public key to `.ssh/authorized_keys` on the server.
//! Then it removes the password from the rclone file, and rclone signs in
//! with the key (`key_file`). The private key stays in the settings folder.
//! The key is for this computer only, and the user can remove it on the
//! server, like the app password of Nextcloud.
//!
//! At the first connection, rclone keeps the host key of the server in the
//! remote (`pin_host_key`, then `host_keys`). A later connection to a server
//! with a different key fails. rclone sets the modification times (precision
//! 1 second), so bisync finds the newer version.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use ssh_key::{Algorithm, HashAlg, LineEnding, PrivateKey, PublicKey};

use crate::i18n::{t, tf};
use crate::rclone::{Rclone, write_private};

/// The domain of the Storage Boxes of Hetzner: the server of the user
/// `u123456` is `u123456.your-storagebox.de`.
const STORAGE_BOX_DOMAIN: &str = "your-storagebox.de";

/// The folder of `authorized_keys`, from the home folder of the user.
pub const SSH_DIR: &str = ".ssh";
const AUTHORIZED_KEYS: &str = "authorized_keys";

/// A shorter wait than the default of rclone (1 minute) for a server that
/// does not answer, because the engine waits during the sign-in.
const CONNECT_TIMEOUT: &str = "20s";

/// The host and the port of a server address: `host` or `host:port`.
/// The host is a name or an IPv4 address. None for a value that is not
/// a server address.
pub fn server(input: &str) -> Option<(String, Option<u16>)> {
    let input = input.trim();
    let input = input.strip_prefix("sftp://").unwrap_or(input);
    let (host, port) = match input.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (input, None),
    };
    let host = host.to_ascii_lowercase();
    let host_ok = !host.is_empty()
        && host.len() <= 253
        && !host.starts_with(['.', '-'])
        && !host.ends_with(['.', '-'])
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
    let port = match port {
        None => None,
        Some(p) if !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) => {
            Some(p.parse::<u16>().ok().filter(|p| *p > 0)?)
        }
        Some(_) => return None,
    };
    host_ok.then_some((host, port))
}

/// True for the server of a Hetzner Storage Box, for example
/// `u123456.your-storagebox.de`. A Storage Box is an SFTP server, but it
/// needs other settings (`Engine::sign_in_with_key`, `Engine::start_bisync`).
pub fn is_storage_box(host: &str) -> bool {
    host.strip_suffix(STORAGE_BOX_DOMAIN)
        .and_then(|rest| rest.strip_suffix('.'))
        .is_some_and(|name| !name.is_empty())
}

/// The private key of an account, in the settings folder.
pub fn key_file(settings_dir: &Path, account: &str) -> PathBuf {
    settings_dir.join(format!("ssh-key-{account}"))
}

/// The public key of the key in `path`, as an `authorized_keys` line. A new
/// ed25519 key is made when the file does not exist or is not a valid key.
/// The private key file is readable only by the user (0600 on Unix).
pub fn device_key(path: &Path) -> Result<String> {
    if let Ok(text) = fs::read_to_string(path)
        && let Ok(key) = PrivateKey::from_openssh(&text)
    {
        return public_line(key.public_key());
    }
    // The random source of the system. `UnwrapErr` panics when it fails,
    // as `OsRng` of ssh-key 0.6 did.
    let mut rng = ssh_key::rand_core::UnwrapErr(ssh_key::getrandom::SysRng);
    let mut key =
        PrivateKey::random(&mut rng, Algorithm::Ed25519).context(t("cannot make an SSH key"))?;
    key.set_comment(comment());
    let pem = key
        .to_openssh(LineEnding::LF)
        .context(t("cannot make an SSH key"))?;
    write_private(path, pem.as_bytes()).map_err(|e| {
        anyhow::anyhow!(tf(
            "cannot write {file}: {error}",
            &[
                ("file", &path.display().to_string()),
                ("error", &format!("{e:#}"))
            ],
        ))
    })?;
    public_line(key.public_key())
}

fn public_line(key: &PublicKey) -> Result<String> {
    key.to_openssh().context(t("cannot make an SSH key"))
}

/// The comment of the key on the server, so that the user knows the
/// computer: `drivecraft@<computer name>`.
fn comment() -> String {
    let host: String = gethostname::gethostname()
        .to_string_lossy()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .take(64)
        .collect();
    if host.is_empty() {
        "drivecraft".into()
    } else {
        format!("drivecraft@{host}")
    }
}

/// The key type and the key data of an `authorized_keys` line, without the
/// options and the comment. None for a line without a key (an empty line,
/// a comment, a line of an RFC 4716 block).
fn key_of(line: &str) -> Option<(&str, &str)> {
    // A key in a comment line does not work: it is not installed.
    if line.trim_start().starts_with('#') {
        return None;
    }
    let fields: Vec<&str> = line.split_whitespace().collect();
    // A line can start with options, for example `restrict ssh-ed25519 AAAA…`.
    fields.windows(2).find_map(|w| {
        let known =
            w[0].starts_with("ssh-") || w[0].starts_with("ecdsa-sha2-") || w[0].starts_with("sk-");
        (known && w[1].starts_with("AAAA")).then_some((w[0], w[1]))
    })
}

/// `authorized_keys` with the key of `line` added at the end. None when the
/// file has that key already. The other lines do not change.
pub fn add_key(authorized_keys: &str, line: &str) -> Option<String> {
    let key = key_of(line)?;
    if authorized_keys.lines().any(|l| key_of(l) == Some(key)) {
        return None;
    }
    let mut out = authorized_keys.to_string();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(line.trim());
    // Hetzner: "a new line should be at the end of the file".
    out.push('\n');
    Some(out)
}

/// `authorized_keys` without the lines that have the key of `line`. None
/// when the file does not have that key. The other lines do not change.
pub fn remove_key(authorized_keys: &str, line: &str) -> Option<String> {
    let key = key_of(line)?;
    let mut found = false;
    let mut out = String::with_capacity(authorized_keys.len());
    for l in authorized_keys.split_inclusive('\n') {
        if key_of(l) == Some(key) {
            found = true;
        } else {
            out.push_str(l);
        }
    }
    found.then_some(out)
}

/// The SHA256 fingerprint of the first host key in the `host_keys` option of
/// rclone ("algorithm base64,…"), as `ssh-keygen -l` shows it.
pub fn fingerprint(host_keys: &str) -> Option<String> {
    let first = host_keys.split(',').next()?.trim();
    let key = PublicKey::from_openssh(first).ok()?;
    Some(key.fingerprint(HashAlg::Sha256).to_string())
}

/// True when the server refused the user name, the password, or the key.
pub fn refused(error: &str) -> bool {
    let e = error.to_lowercase();
    // A wrong password gives "unexpected message type 51 (expected 60)"
    // (tested with rclone v1.76.0 and OpenSSH): 51 is "authentication
    // failed".
    e.contains("unable to authenticate") || e.contains("unexpected message type 51")
}

/// True when the server has a different host key than at the first
/// connection.
pub fn host_key_changed(error: &str) -> bool {
    error.to_lowercase().contains("host key mismatch")
}

/// An error of the sign-in that the user understands.
pub fn sign_in_error(error: &str) -> String {
    if refused(error) {
        t("the server did not accept the user name or the password").into()
    } else if host_key_changed(error) {
        t("the server has a different key than at the first sign-in. \
           Somebody can be between this computer and the server. \
           Ask the administrator of the server.")
        .into()
    } else {
        error.to_string()
    }
}

/// The rclone path of the `.ssh` folder of an account.
fn ssh_fs(account: &str) -> String {
    format!("{account}:{SSH_DIR}")
}

/// The options of an rclone call that connects to the server.
fn connect_config() -> Value {
    json!({ "ConnectTimeout": CONNECT_TIMEOUT })
}

/// Connects to the server and lists the root. At the first connection with
/// `pin_host_key`, rclone keeps the host key.
pub fn check_connection(rc: &Rclone, account: &str) -> Result<()> {
    rc.call(
        "operations/list",
        json!({
            "fs": format!("{account}:"),
            "remote": "",
            "opt": { "dirsOnly": true },
            "_config": connect_config(),
        }),
    )?;
    Ok(())
}

/// The content of `authorized_keys` on the server. Empty when the file does
/// not exist. `tmp` is an empty folder for the copy.
pub fn read_authorized_keys(rc: &Rclone, account: &str, tmp: &Path) -> Result<String> {
    let stat = rc.call(
        "operations/stat",
        json!({
            "fs": ssh_fs(account),
            "remote": AUTHORIZED_KEYS,
            "_config": connect_config(),
        }),
    )?;
    if stat["item"].is_null() {
        return Ok(String::new());
    }
    if stat["item"]["IsDir"].as_bool() == Some(true) {
        bail!(t("on the server, .ssh/authorized_keys is a folder"));
    }
    let local = tmp.join(AUTHORIZED_KEYS);
    let _ = fs::remove_file(&local);
    rc.call(
        "operations/copyfile",
        json!({
            "srcFs": ssh_fs(account),
            "srcRemote": AUTHORIZED_KEYS,
            "dstFs": tmp,
            "dstRemote": AUTHORIZED_KEYS,
            "_config": connect_config(),
        }),
    )?;
    let text = fs::read_to_string(&local)
        .with_context(|| t("cannot read .ssh/authorized_keys of the server"))?;
    let _ = fs::remove_file(&local);
    Ok(text)
}

/// Writes `authorized_keys` on the server, then reads it again to check it.
/// rclone uploads to a temporary file and renames it, so a failed upload
/// leaves the old file.
pub fn write_authorized_keys(rc: &Rclone, account: &str, text: &str, tmp: &Path) -> Result<()> {
    let local = tmp.join(AUTHORIZED_KEYS);
    fs::write(&local, text)?;
    let result = rc.call(
        "operations/copyfile",
        json!({
            "srcFs": tmp,
            "srcRemote": AUTHORIZED_KEYS,
            "dstFs": ssh_fs(account),
            "dstRemote": AUTHORIZED_KEYS,
            "_config": connect_config(),
        }),
    );
    let _ = fs::remove_file(&local);
    result?;
    if read_authorized_keys(rc, account, tmp)? != text {
        bail!(t(
            "the server has a different .ssh/authorized_keys than DriveCraft wrote"
        ));
    }
    Ok(())
}

/// The name of the test file of `hash_check_fails`, in the home folder.
const HASH_TEST_FILE: &str = ".drivecraft-hash-test";

/// True when the server reports hashes, but does not give the correct hash
/// of a test file. rclone reads hashes with `md5sum` (or `sha1sum`) in an
/// SSH shell, at the path of the SFTP server. Some servers show other paths
/// to SFTP than to the shell, for example a Synology NAS (`/home` against
/// `/volume1/homes/<user>`). There, the check after each upload fails, and
/// rclone stops the upload ("corrupted on transfer"). `tmp` is an empty
/// folder for the test file.
pub fn hash_check_fails(rc: &Rclone, account: &str, tmp: &Path) -> Result<bool> {
    let info = rc.call("operations/fsinfo", json!({ "fs": format!("{account}:") }))?;
    let types: Vec<String> = info["Hashes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|h| h.as_str().map(str::to_string))
        .collect();
    if types.is_empty() {
        // No shell, or no hash commands: rclone checks nothing.
        return Ok(false);
    }
    let local = tmp.join(HASH_TEST_FILE);
    fs::write(&local, "DriveCraft checks the hashes of this server.\n")?;
    let hashes = |fs: Value| -> Result<Value> {
        let stat = rc.call(
            "operations/stat",
            json!({
                "fs": fs,
                "remote": HASH_TEST_FILE,
                "opt": { "showHash": true, "hashTypes": types },
                "_config": connect_config(),
            }),
        )?;
        Ok(stat["item"]["Hashes"].clone())
    };
    let expected = hashes(json!(tmp));
    // No check after this upload: it is the check that fails.
    let uploaded = rc.call(
        "operations/copyfile",
        json!({
            "srcFs": tmp,
            "srcRemote": HASH_TEST_FILE,
            "dstFs": format!("{account}:"),
            "dstRemote": HASH_TEST_FILE,
            "_config": { "ConnectTimeout": CONNECT_TIMEOUT, "IgnoreChecksum": true },
        }),
    );
    let _ = fs::remove_file(&local);
    uploaded?;
    // rclone writes an error to its log and gives no hash.
    let on_server = hashes(json!(format!("{account}:")));
    let deleted = rc.call(
        "operations/deletefile",
        json!({
            "fs": format!("{account}:"),
            "remote": HASH_TEST_FILE,
            "_config": connect_config(),
        }),
    );
    let (expected, on_server) = (expected?, on_server?);
    deleted?;
    Ok(types.iter().any(|h| {
        let theirs = on_server[h.as_str()].as_str().unwrap_or_default();
        theirs.is_empty() || Some(theirs) != expected[h.as_str()].as_str()
    }))
}

/// An empty private folder for the copies of `authorized_keys`, in the
/// settings folder. It is removed when it is dropped.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(settings_dir: &Path, account: &str) -> Result<TempDir> {
        let dir = settings_dir.join(format!("ssh-{account}.tmp"));
        let _ = fs::remove_dir_all(&dir);
        crate::settings::create_private_dir(&dir)?;
        Ok(TempDir(dir))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Adds the key of this computer to `authorized_keys` on the server, if it
/// is not there. The connection uses the password (or a key that works).
pub fn install_key(rc: &Rclone, account: &str, public: &str, tmp: &Path) -> Result<bool> {
    edit_authorized_keys(rc, account, tmp, |old| add_key(old, public))
}

/// Changes `authorized_keys` on the server with `change` (None: no change).
/// Just before the write, DriveCraft reads the file again: when another
/// computer changed it after the first read, DriveCraft starts again from
/// the new file, so it does not write back an old copy.
fn edit_authorized_keys(
    rc: &Rclone,
    account: &str,
    tmp: &Path,
    change: impl Fn(&str) -> Option<String>,
) -> Result<bool> {
    let mut old = read_authorized_keys(rc, account, tmp)?;
    for _ in 0..3 {
        let Some(new) = change(&old) else {
            return Ok(false);
        };
        let now = read_authorized_keys(rc, account, tmp)?;
        if now == old {
            write_authorized_keys(rc, account, &new, tmp)?;
            return Ok(true);
        }
        old = now;
    }
    bail!(t(
        "another program changes .ssh/authorized_keys on the server now. Try again later."
    ))
}

/// Removes the key of this computer from `authorized_keys` on the server.
/// Only the lines with that key change. False when the file did not have it.
pub fn uninstall_key(rc: &Rclone, account: &str, public: &str, tmp: &Path) -> Result<bool> {
    edit_authorized_keys(rc, account, tmp, |old| remove_key(old, public))
}

/// The public key of an existing key file, without making a new key.
pub fn existing_public_key(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let key = PrivateKey::from_openssh(&text).ok()?;
    public_line(key.public_key()).ok()
}

/// The folder that a new account syncs, if the user does not change it.
pub const DEFAULT_FOLDER: &str = "DriveCraft";

/// The folder on the server that an account syncs (`Account::remote_path`):
/// a path in the home folder of the user ("Documents", "~/Documents"), or a
/// full path ("/srv/files"). None for an empty path and for "~": the whole
/// home folder would sync, with its configuration files. None also for "/",
/// for "." and ".." parts, and for the private folders of the home folder.
pub fn folder(input: &str) -> Option<String> {
    let input = input.trim();
    // "~/x" is in the home folder, also "~//x": decide before the strip.
    let (full, path) = match input.strip_prefix("~/") {
        Some(rest) => (false, rest),
        None => (input.starts_with('/'), input),
    };
    let path = path.trim_matches('/');
    let parts_ok = !path.is_empty()
        && path.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && part.trim() == part
                && !part.chars().any(|c| c.is_control() || c == '\\')
        });
    // The SSH keys never sync, also with a full path such as
    // "/home/someone/.ssh".
    let first = path.split('/').next().unwrap_or_default();
    let private = path.split('/').any(|part| part == SSH_DIR)
        || (!full && (first == "~" || crate::providers::private_folders("sftp").contains(&first)));
    (parts_ok && !private).then(|| {
        if full {
            format!("/{path}")
        } else {
            path.to_string()
        }
    })
}

/// Makes the folder of a new account on the server, with its parents, if
/// it does not exist. rclone does nothing for a folder that exists. The
/// folder goes in `fs`, not in `remote`: rclone ignores the "/" at the
/// start of `remote`, so a full path would go into the home folder.
/// Refuses a folder with `.ssh` in it: that is a home folder (a full path
/// such as "/home/alice"). The sign-in added the key to `.ssh` of the home
/// folder already, so the home folder always has it. Also refuses a folder
/// with `authorized_keys` in it: that is a `.ssh` folder, for example
/// through a symbolic link, and its private keys must not sync.
pub fn make_folder(rc: &Rclone, account: &str, folder: &str) -> Result<()> {
    let fs = crate::settings::remote_fs(account, folder);
    rc.call(
        "operations/mkdir",
        json!({ "fs": fs, "remote": "", "_config": connect_config() }),
    )?;
    for name in [SSH_DIR, AUTHORIZED_KEYS] {
        let item = rc.call(
            "operations/stat",
            json!({ "fs": fs, "remote": name, "_config": connect_config() }),
        )?;
        if !item["item"].is_null() {
            bail!(t(
                "the folder on the server is a home folder or a .ssh folder. Type another folder."
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl drivecraft@mac";
    const OTHER: &str = "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABAQC7 user@laptop";

    #[test]
    fn folders_on_the_server_are_checked() {
        for (input, wanted) in [
            ("DriveCraft", "DriveCraft"),
            (" Documents/Work/ ", "Documents/Work"),
            ("~/Documents", "Documents"),
            ("/srv/files/", "/srv/files"),
            ("~//Documents", "Documents"),
        ] {
            assert_eq!(folder(input).as_deref(), Some(wanted), "{input}");
        }
        for input in [
            "",
            " ",
            "/",
            "~",
            "~/",
            ".",
            "..",
            "a/../b",
            "a//b",
            "a/./b",
            ".ssh",
            ".ssh/keys",
            ".zfs",
            "~/.ssh",
            "/home/someone/.ssh",
            "Documents/.ssh/x",
            "a\\b",
            "a\nb",
        ] {
            assert_eq!(folder(input), None, "{input:?}");
        }
    }

    #[test]
    fn server_addresses_are_checked() {
        for (input, host, port) in [
            ("sftp.example.com", "sftp.example.com", None),
            (" SFTP.Example.com:2222 ", "sftp.example.com", Some(2222)),
            ("sftp://files.example.com:22", "files.example.com", Some(22)),
            ("192.168.1.10", "192.168.1.10", None),
            ("localhost:2222", "localhost", Some(2222)),
        ] {
            assert_eq!(server(input), Some((host.to_string(), port)), "{input}");
        }
        for input in [
            "",
            "-oProxyCommand=x",
            "host:",
            "host:0",
            "host:65536",
            "host:22x",
            "user@host",
            "host/path",
            "ho st",
            "https://host",
            ".host",
        ] {
            assert_eq!(server(input), None, "{input}");
        }
    }

    #[test]
    fn storage_box_servers_are_found() {
        assert!(is_storage_box("u123456.your-storagebox.de"));
        assert!(is_storage_box("u123456-sub1.your-storagebox.de"));
        for host in [
            "your-storagebox.de",
            ".your-storagebox.de",
            "evil-your-storagebox.de",
            "sftp.example.com",
        ] {
            assert!(!is_storage_box(host), "{host}");
        }
    }

    #[test]
    fn a_key_is_added_once_at_the_end() {
        assert_eq!(add_key("", KEY).unwrap(), format!("{KEY}\n"));
        let old = format!("{OTHER}\n# a comment\n");
        assert_eq!(add_key(&old, KEY).unwrap(), format!("{old}{KEY}\n"));
        // A file without a newline at the end.
        assert_eq!(add_key(OTHER, KEY).unwrap(), format!("{OTHER}\n{KEY}\n"));
        // The same key with options or another comment is there already.
        let same = "restrict ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl old";
        assert_eq!(add_key(&format!("{OTHER}\n{same}\n"), KEY), None);
        // A key in a comment is not installed, and stays as it is.
        let commented = format!("# {KEY}\n");
        assert_eq!(
            add_key(&commented, KEY).unwrap(),
            format!("{commented}{KEY}\n")
        );
        assert_eq!(remove_key(&commented, KEY), None);
    }

    #[test]
    fn only_the_lines_of_the_key_are_removed() {
        let rfc =
            "---- BEGIN SSH2 PUBLIC KEY ----\nAAAAB3NzaC1yc2E\n---- END SSH2 PUBLIC KEY ----\n";
        let file = format!("{OTHER}\n{KEY}\n{rfc}# end");
        assert_eq!(
            remove_key(&file, KEY).unwrap(),
            format!("{OTHER}\n{rfc}# end")
        );
        assert_eq!(remove_key(&format!("{OTHER}\n"), KEY), None);
        assert_eq!(remove_key(&format!("{KEY}\n"), KEY).unwrap(), "");
    }

    #[test]
    fn a_new_key_is_private_and_used_again() {
        let dir = std::env::temp_dir().join(format!("drivecraft-sftp-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = key_file(&dir, "sftp");
        let public = device_key(&path).unwrap();
        assert!(public.starts_with("ssh-ed25519 AAAA"), "{public}");
        assert!(public.contains(" drivecraft"), "{public}");
        assert_eq!(device_key(&path).unwrap(), public);
        assert_eq!(existing_public_key(&path).as_deref(), Some(public.as_str()));
        let pem = fs::read_to_string(&path).unwrap();
        assert!(pem.starts_with("-----BEGIN OPENSSH PRIVATE KEY-----"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_fingerprint_is_the_one_of_ssh_keygen() {
        // `ssh-keygen -lf` of this key gives this fingerprint.
        let keys =
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";
        assert_eq!(
            fingerprint(keys).as_deref(),
            Some("SHA256:+DiY3wvvV6TuJJhbpZisF/zLDA0zPMSvHdkr4UvCOqU")
        );
        assert_eq!(fingerprint("not a key"), None);
    }

    #[test]
    fn ssh_errors_are_explained() {
        let refused = "couldn't connect SSH: ssh: handshake failed: ssh: unable to \
                       authenticate, attempted methods [none publickey], no supported methods remain";
        assert!(super::refused(refused));
        assert!(super::refused(
            "ssh: handshake failed: ssh: unexpected message type 51 (expected 60)"
        ));
        let changed = "ssh: handshake failed: sftp: host key mismatch for localhost:2222";
        assert!(host_key_changed(changed));
        assert!(!super::refused(changed));
        assert!(!host_key_changed("dial tcp: connection refused"));
        assert_eq!(sign_in_error("dial tcp: x"), "dial tcp: x");
    }
}
