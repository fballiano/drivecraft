//! pixeldrain: the API key of the sign-in form, and the errors of the
//! sign-in.
//!
//! The account syncs the personal filesystem of pixeldrain (`root_folder_id`
//! "me", the default of rclone), not the free file sharing. The filesystem
//! needs the Prepaid plan or a Pro subscription.
//!
//! The user makes an API key on the website. pixeldrain has no session:
//! rclone sends the key with each request. So the key stays in DriveCraft's
//! rclone file, like the keys of S3. rclone keeps it in plain text there (it
//! is not a password option). Only the user can read the file
//! (`rclone::make_private`).
//!
//! rclone sets modification times (1 millisecond) on files and folders, and
//! reads SHA-256 hashes. So bisync can find the newer version.

use crate::i18n::later;

/// The page where the user makes an API key.
pub const API_KEYS_PAGE: &str = "https://pixeldrain.com/user/api_keys";

/// The error of rclone when pixeldrain refuses the API key: it does not
/// exist, or the user deleted it. rclone (v1.76.0) writes it as "failed to
/// get user data: pd api: authentication failed" when it connects, and as
/// "failed to read user info: …" when it reads the storage use.
pub const AUTH_FAILED: &str = "pd api: authentication failed";

/// True for an API key: not empty, with no white space and no control
/// characters.
pub fn api_key(input: &str) -> bool {
    let input = input.trim();
    !input.is_empty() && !input.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// A clear reason for an error of the check at the sign-in, in English (the
/// caller translates it). None for an error that DriveCraft does not know:
/// then the caller shows the error of rclone.
pub fn explain(error: &str) -> Option<&'static str> {
    if error.contains(AUTH_FAILED) {
        Some(later("pixeldrain does not accept this API key"))
    } else if error.contains("permission denied") {
        Some(later(
            "pixeldrain does not give access to the filesystem. The filesystem needs the \
             Prepaid plan or a Pro subscription",
        ))
    } else if error.contains("dial tcp") || error.contains("no such host") {
        Some(later("no connection to pixeldrain"))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_keys_are_checked() {
        assert!(api_key(" 0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0 "));
        assert!(!api_key(""));
        assert!(!api_key("  "));
        assert!(!api_key("abc def"));
    }

    #[test]
    fn sign_in_errors_get_a_reason() {
        // Errors of the pixeldrain backend of rclone v1.76.0.
        let reason = |e: &str| explain(e).unwrap_or_default();
        assert!(
            reason("failed to get user data: pd api: authentication failed").contains("API key")
        );
        assert!(reason("error in ListJSON: permission denied").contains("Prepaid"));
        assert!(
            reason(
                "failed to get user data: Get \"https://pixeldrain.com/api/user\": dial tcp: \
                 lookup pixeldrain.com: no such host"
            )
            .contains("no connection")
        );
        assert_eq!(explain("429 Too Many Requests"), None);
    }
}
