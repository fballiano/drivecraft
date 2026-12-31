//! SMB network shares (a NAS, Windows, Samba): the values of the sign-in
//! form, and the errors of the sign-in.
//!
//! The user types the server address, the share (with an optional folder in
//! it), a user name, and a password. The account syncs the share, or the
//! folder in it (`Account::remote_path`). Both must exist: DriveCraft makes
//! no share and no folder.
//!
//! SMB has no token and no app password: rclone needs the password at each
//! connection. So it stays in DriveCraft's rclone file, in its obscured form.
//! The form tells the user to make a separate user on the server, who can be
//! removed at any time.
//!
//! rclone sets the modification times, so bisync finds the newer version. SMB
//! has no hashes. The API of rclone gives the times rounded to 1 millisecond,
//! but the bisync lists have 100 nanoseconds (`Engine::same_as_last_sync`).

use crate::i18n::later;

/// The port of a server address without a port.
const PORT: u16 = 445;

/// The highest number of characters of a share name in Windows.
const MAX_SHARE: usize = 80;

/// The error of rclone (v1.76.0) when the server refuses the user name or
/// the password. It is in lower case, for `signin::expired`.
pub const AUTH_FAILED: &str = "the attempted logon is invalid";

/// The host and the port of a server address: `host` or `host:port`, also
/// with `smb://` before it. None for a value that is not a server address, or
/// that has a path: the share is a field of its own.
pub fn server(input: &str) -> Option<(String, u16)> {
    let input = input.trim();
    let input = match input.get(..6) {
        Some(start) if start.eq_ignore_ascii_case("smb://") => &input[6..],
        _ => input,
    };
    let (host, port) = crate::sftp::server(input.strip_suffix('/').unwrap_or(input))?;
    Some((host, port.unwrap_or(PORT)))
}

/// The share and an optional folder in it, as `share` or `share/folder/sub`,
/// without slashes at the ends. The share name has no character that Windows
/// refuses. `IPC$` is not a share with files. None for a value that is not
/// valid.
pub fn share_path(input: &str) -> Option<String> {
    let path = input.trim().trim_matches('/');
    let (share, folder) = path.split_once('/').unwrap_or((path, ""));
    let share_ok = !share.is_empty()
        && share.chars().count() <= MAX_SHARE
        && share.trim() == share
        && !matches!(share, "." | "..")
        && !share.eq_ignore_ascii_case("IPC$")
        && !share
            .chars()
            .any(|c| c.is_control() || "\"\\[]:|<>+=;,?*".contains(c));
    (share_ok && crate::s3::folder_in_bucket(folder)).then(|| path.to_string())
}

/// The domain and the user name of `DOMAIN\user`, or of `user` without a
/// domain. None for a value that is not valid.
pub fn user(input: &str) -> Option<(Option<&str>, &str)> {
    let input = input.trim();
    let (domain, name) = match input.split_once('\\') {
        Some((domain, name)) => (Some(domain), name),
        None => (None, input),
    };
    let ok = |s: &str| !s.is_empty() && !s.chars().any(|c| c.is_control() || c == '\\');
    (ok(name) && domain.is_none_or(ok)).then_some((domain, name))
}

/// True for a password that DriveCraft can send. It can start or end with a
/// space, so nothing removes them. An empty password is a guest, and the
/// connection of a guest has no signature.
pub fn password(input: &str) -> bool {
    !input.is_empty() && !input.chars().any(char::is_control)
}

/// A clear reason for an error of the check at the sign-in, in English (the
/// caller translates it). None for an error that DriveCraft does not know:
/// then the caller shows the error of rclone.
pub fn explain(error: &str) -> Option<&'static str> {
    let e = error.to_lowercase();
    if e.contains(AUTH_FAILED) {
        Some(later("the user name or the password is not correct"))
    } else if e.contains("{network name not found}") {
        Some(later("the share does not exist on the server"))
    } else if e.contains("directory not found") {
        Some(later(
            "the folder does not exist in the share. DriveCraft does not make it",
        ))
    } else if e.contains("{access denied}") {
        Some(later("this user has no permission to read the share"))
    } else if e.contains("couldn't connect smb: dial tcp") {
        Some(later(
            "no connection to the server. Check the server address",
        ))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_are_checked() {
        for (input, host, port) in [
            ("nas.local", "nas.local", 445),
            (" smb://NAS/ ", "nas", 445),
            ("SMB://192.168.1.20:1445", "192.168.1.20", 1445),
        ] {
            assert_eq!(server(input), Some((host.to_string(), port)), "{input}");
        }
        for input in ["", "smb://", "smb://nas/data", r"\\nas", "nas:0", "a@nas"] {
            assert_eq!(server(input), None, "{input}");
        }
    }

    #[test]
    fn shares_and_folders_are_checked() {
        for (input, expected) in [
            ("data", "data"),
            (" /My Files/Work/2026/ ", "My Files/Work/2026"),
            ("home$", "home$"),
            ("Büro", "Büro"),
        ] {
            assert_eq!(share_path(input).as_deref(), Some(expected), "{input}");
        }
        for input in [
            "",
            "..",
            "ipc$",
            r"data\work",
            "data:x",
            "data//x",
            "data/../other",
            "data/ x",
            &"s".repeat(81),
        ] {
            assert_eq!(share_path(input), None, "{input}");
        }
    }

    #[test]
    fn users_and_passwords_are_checked() {
        assert_eq!(user(" drivecraft "), Some((None, "drivecraft")));
        assert_eq!(user(r"OFFICE\Jo Doe"), Some((Some("OFFICE"), "Jo Doe")));
        for input in ["", r"\jo", r"OFFICE\", r"A\B\c"] {
            assert_eq!(user(input), None, "{input}");
        }
        assert!(password(" with spaces "));
        assert!(!password(""));
        assert!(!password("two\nlines"));
    }

    #[test]
    fn sign_in_errors_get_a_reason() {
        // Errors of rclone v1.76.0 with Samba.
        for (error, reason) in [
            (
                "error in ListJSON: couldn't connect SMB: response error: The attempted logon \
                 is invalid. This is either due to a bad username or authentication information.",
                "password is not correct",
            ),
            (
                "error in ListJSON: couldn't initialize SMB: response error: {Network Name Not \
                 Found} The specified share name cannot be found on the remote server.",
                "share does not exist",
            ),
            (
                "error in ListJSON: directory not found",
                "folder does not exist",
            ),
            (
                "error in ListJSON: couldn't initialize SMB: response error: {Access Denied} A \
                 process has requested access to an object but has not been granted those access \
                 rights.",
                "no permission",
            ),
            (
                "error in ListJSON: couldn't connect SMB: dial tcp [::1]:1: connect: connection \
                 refused",
                "no connection",
            ),
        ] {
            let found = explain(error).unwrap_or_default();
            assert!(found.contains(reason), "{error}: {found}");
        }
        assert_eq!(explain("429 Too Many Requests"), None);
    }
}
