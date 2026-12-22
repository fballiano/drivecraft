//! Koofr: the email and the app password of the sign-in form, and the
//! errors of the sign-in.
//!
//! The user makes an app password on the website of Koofr. Koofr has no
//! session: rclone sends the email and the app password with each request
//! (basic authentication). So the app password stays in DriveCraft's rclone
//! file, in its obscured form, like the app password of Nextcloud. The user
//! can revoke it on the website, and the password of the account does not
//! change.
//!
//! rclone sets modification times (1 millisecond) and reads MD5 hashes. So
//! bisync can find the newer version.

use crate::i18n::later;

/// The page where the user makes and revokes app passwords.
pub const APP_PASSWORDS_PAGE: &str = "https://app.koofr.net/app/admin/preferences/password";

/// The error of rclone (v1.76.0) when Koofr refuses the email or the app
/// password, for example after the user revoked it. It is in lower case, for
/// `signin::expired`. The text comes from the Koofr client of rclone.
pub const AUTH_FAILED: &str = "invalid response status! got 401,";

/// True when Koofr refuses to download a file because of its extension, for
/// example "exe", "bat", "jar", "html", or "bin" (tested with a free account
/// in December 2026: the content has no effect, and the upload works). The
/// answer is HTTP 403 with this code.
pub fn is_blocked(error: &str) -> bool {
    error.contains("\"FileBlocked\"")
}

/// The result of a test download (`Engine::download_refused`): Some(true) when
/// Koofr refuses the type of the file, Some(false) when the download works.
/// None for another error, for example no connection: it tells nothing about
/// the type. `error` is the error output of rclone.
pub fn refusal(success: bool, error: &str) -> Option<bool> {
    if success {
        Some(false)
    } else {
        is_blocked(error).then_some(true)
    }
}

/// The file types that Koofr does not let apps download (see `is_blocked`).
/// Koofr does not document them, and another plan can have other rules, so
/// `Engine::download_refused` tests a type before DriveCraft relies on it.
pub const BLOCKED_TYPES: &[&str] = &[
    "exe", "msi", "dll", "bat", "cmd", "com", "ps1", "vbs", "scr", "jar", "apk", "lnk", "reg",
    "htm", "html", "bin",
];

/// The file type of a path: its extension in lower case. None without an
/// extension, or with one that is not only letters and digits.
pub fn file_type(path: &str) -> Option<String> {
    let name = path.rsplit('/').next()?;
    let (_, extension) = name.rsplit_once('.')?;
    (!extension.is_empty() && extension.chars().all(char::is_alphanumeric))
        .then(|| extension.to_lowercase())
}

/// The key of a path for the results of the type tests: its file type. A file
/// without a type has its own key, with a "/" at the start, so that it is
/// never the same as a type.
pub fn type_key(path: &str) -> String {
    file_type(path).unwrap_or_else(|| format!("/{path}"))
}

/// The local version of an online file, for `needs_download`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Here {
    Missing,
    /// The same content as online.
    Same,
    /// Another content. `newer` compares the modification times.
    Different {
        newer: bool,
    },
}

/// True when the next bisync would download the online file, or a version of
/// it. Koofr refuses the download, and the bisync stops, so the file must
/// stay out of that sync. Else the file can sync: an upload and a delete
/// work.
///
/// `known` is true for a file that stayed out of the last sync
/// (`Account::no_download`): it stays out until both versions are the same,
/// so that no version overwrites the other one. `online_unchanged` compares
/// the online file with the last sync (None: it was not in that sync).
pub fn needs_download(
    here: Here,
    known: bool,
    resync: bool,
    online_unchanged: Option<bool>,
) -> bool {
    match here {
        Here::Same => false,
        _ if known => true,
        // The user deleted the file: a normal bisync deletes it online. A
        // resync never deletes: it downloads the file.
        Here::Missing => resync || online_unchanged != Some(true),
        // A resync keeps the newer version (`resyncMode`).
        Here::Different { newer } if resync => !newer || online_unchanged == Some(false),
        // An upload, when only the local file changed. Else a conflict: each
        // computer gets both versions.
        Here::Different { .. } => online_unchanged != Some(true),
    }
}

/// True for an email: one "@" with text on both sides, with no white space,
/// no control characters, and no colon (the separator of basic
/// authentication).
pub fn email(input: &str) -> bool {
    let input = input.trim();
    input
        .split_once('@')
        .is_some_and(|(user, host)| !user.is_empty() && !host.is_empty() && !host.contains('@'))
        && !input
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == ':')
}

/// True for an app password: not empty, with no control characters.
pub fn app_password(input: &str) -> bool {
    let input = input.trim();
    !input.is_empty() && !input.chars().any(char::is_control)
}

/// A clear reason for an error of the check at the sign-in, in English (the
/// caller translates it). None for an error that DriveCraft does not know:
/// then the caller shows the error of rclone.
pub fn explain(error: &str) -> Option<&'static str> {
    if error.to_lowercase().contains(AUTH_FAILED) {
        Some(later("Koofr does not accept this email or app password"))
    } else if error.contains("dial tcp") || error.contains("no such host") {
        Some(later("no connection to Koofr"))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_form_values_are_checked() {
        assert!(email(" alice@example.com "));
        for wrong in [
            "",
            "alice",
            "@example.com",
            "alice@",
            "a@b@c",
            "a b@c",
            "a:b@c",
        ] {
            assert!(!email(wrong), "{wrong}");
        }
        assert!(app_password(" abcd efgh "));
        assert!(!app_password("  "));
        assert!(!app_password("abcd\nefgh"));
    }

    #[test]
    fn blocked_downloads_are_detected() {
        assert!(is_blocked(
            "failed to open source object: Invalid response status! Got 403, expected [200 206]; \
             headers: map[], content: {\"error\":{\"code\":\"FileBlocked\",\"message\":\"File \
             download restricted due to possible dangerous content\"}}"
        ));
        assert!(!is_blocked(
            "Invalid response status! Got 403, expected [200 206]"
        ));
    }

    #[test]
    fn only_a_confirmed_refusal_counts() {
        assert_eq!(refusal(true, ""), Some(false));
        assert_eq!(
            refusal(
                false,
                "Got 403, content: {\"error\":{\"code\":\"FileBlocked\"}}"
            ),
            Some(true)
        );
        assert_eq!(refusal(false, "dial tcp: i/o timeout"), None);
    }

    #[test]
    fn file_types_are_extensions_in_lower_case() {
        assert_eq!(file_type("Docs/Setup.EXE").as_deref(), Some("exe"));
        assert_eq!(file_type("a.tar.gz").as_deref(), Some("gz"));
        for none in ["Docs.d/README", "name.", "a.{x}", ""] {
            assert_eq!(file_type(none), None, "{none}");
        }
    }

    #[test]
    fn only_a_file_that_needs_a_download_stays_out_of_the_sync() {
        let newer = Here::Different { newer: true };
        let older = Here::Different { newer: false };
        let normal = |here, online| needs_download(here, false, false, online);
        assert!(normal(Here::Missing, None), "a new online file");
        assert!(!normal(Here::Missing, Some(true)), "a local delete");
        assert!(normal(Here::Missing, Some(false)), "deleted here, changed");
        assert!(!normal(older, Some(true)), "a local change uploads");
        assert!(
            normal(newer, Some(false)),
            "an online change, or a conflict"
        );
        assert!(normal(newer, None), "new on both sides");

        let resync = |here, online| needs_download(here, false, true, online);
        assert!(resync(Here::Missing, Some(true)), "a resync never deletes");
        assert!(!resync(newer, Some(true)), "a local change uploads");
        assert!(resync(older, Some(true)), "the online version wins");
        assert!(resync(newer, Some(false)), "both changed");
        assert!(!resync(newer, None), "the newer local version wins");

        // A file that stayed out waits until both versions are the same.
        for resync in [false, true] {
            for here in [Here::Missing, newer, older] {
                assert!(needs_download(here, true, resync, None));
            }
            assert!(!needs_download(Here::Same, true, resync, None));
        }
    }

    #[test]
    fn sign_in_errors_get_a_reason() {
        // Errors of the Koofr backend of rclone v1.76.0.
        let reason = |e: &str| explain(e).unwrap_or_default();
        assert!(
            reason("Invalid response status! Got 401, expected [200]; headers: map[], content: ")
                .contains("app password")
        );
        assert!(
            reason(
                "Get \"https://app.koofr.net/api/v2/mounts\": dial tcp: lookup app.koofr.net: \
                 no such host"
            )
            .contains("no connection")
        );
        assert_eq!(
            explain("Invalid response status! Got 500, expected [200]; headers: map[]"),
            None
        );
    }
}
