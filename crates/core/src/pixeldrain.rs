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

use std::time::Duration;

use anyhow::{Result, bail};
use base64::Engine as _;
use serde_json::Value;

use crate::i18n::{later, t, tf};

/// The user of an API key. rclone asks the same address when it connects.
const USER_URL: &str = "https://pixeldrain.com/api/user";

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

/// The user name of an API key. DriveCraft asks pixeldrain before it gives
/// the key to rclone: a key that does not work never replaces the key of an
/// account, and a sign-in again can check that the user is the same.
pub fn user(key: &str) -> Result<String> {
    // Basic authentication with an empty user name, like rclone.
    let auth = base64::engine::general_purpose::STANDARD.encode(format!(":{key}"));
    let agent = crate::rclone::http_agent(Duration::from_secs(30));
    let mut resp = match agent
        .get(USER_URL)
        .header("Authorization", &format!("Basic {auth}"))
        .call()
    {
        Ok(resp) => resp,
        Err(e) => bail!(tf(
            "no connection to pixeldrain: {error}",
            &[("error", &e.to_string())]
        )),
    };
    let status = resp.status().as_u16();
    let body: Value = resp.body_mut().read_json().unwrap_or(Value::Null);
    parse_user(status, &body)
}

/// The user name in an answer of `USER_URL`.
fn parse_user(status: u16, body: &Value) -> Result<String> {
    if status == 401 || body["value"] == "authentication_failed" {
        bail!(t("pixeldrain does not accept this API key"));
    }
    match body["username"].as_str().filter(|u| !u.is_empty()) {
        Some(user) if status == 200 => Ok(user.to_string()),
        _ => {
            let reason = body["message"]
                .as_str()
                .map_or_else(|| format!("HTTP {status}"), String::from);
            bail!(tf(
                "pixeldrain did not give the user of this API key: {error}",
                &[("error", &reason)]
            ))
        }
    }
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
    fn the_user_comes_from_the_answer() {
        use serde_json::json;
        let user = |status, body| parse_user(status, &body).map_err(|e| e.to_string());
        assert_eq!(
            user(
                200,
                json!({"username": "alice", "subscription": {"name": "Prepaid"}})
            ),
            Ok("alice".into())
        );
        let refused = json!({"success": false, "value": "authentication_failed"});
        assert!(user(401, refused.clone()).unwrap_err().contains("API key"));
        assert!(user(403, refused).unwrap_err().contains("API key"));
        assert!(user(200, json!({})).unwrap_err().contains("did not give"));
        assert!(
            user(500, json!({"message": "internal error"}))
                .unwrap_err()
                .contains("internal error")
        );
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
