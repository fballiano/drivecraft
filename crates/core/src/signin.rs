//! The sign-in rules that do not need rclone: when an error means that the
//! provider ended the sign-in, and what an answer of the rclone config API
//! asks for.

use serde_json::Value;

use crate::i18n::later;

/// The step of a sign-in that the UI shows. `account` is None for a new
/// account, else the account that signs in again.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum SignInStep {
    /// No sign-in runs.
    #[default]
    Idle,
    /// The sign-in waits on the website, in the browser. rclone opens the
    /// browser itself. With `url` (Nextcloud Login Flow), the UI opens that
    /// page, and the user can stop the sign-in (`Command::CancelSignIn`).
    Browser {
        account: Option<String>,
        url: Option<String>,
    },
    /// DriveCraft sends the password or the code to the provider.
    Working { account: Option<String> },
    /// The provider asks for a value, for example the code that it sent.
    Question {
        account: Option<String>,
        /// The rclone option, for example "config_2fa".
        name: String,
        /// The question of rclone.
        help: String,
        /// The problem with the last answer, if any.
        error: String,
    },
    /// The account has more than one drive (kDrive, OneDrive). The user
    /// selects one (`Command::SignInChoice` with its `id`).
    Choose {
        account: Option<String>,
        /// The ID of the provider, for example "onedrive".
        provider: String,
        drives: Vec<Drive>,
    },
}

/// A drive that the user can sync, in `SignInStep::Choose`.
#[derive(Debug, Clone, PartialEq)]
pub struct Drive {
    /// The value of the `drive_id` option of rclone.
    pub id: String,
    pub name: String,
}

impl SignInStep {
    /// The account of the sign-in that runs, or None.
    pub fn account(&self) -> Option<&str> {
        match self {
            SignInStep::Idle => None,
            SignInStep::Browser { account, .. }
            | SignInStep::Working { account }
            | SignInStep::Question { account, .. }
            | SignInStep::Choose { account, .. } => account.as_deref(),
        }
    }

    pub fn is_idle(&self) -> bool {
        *self == SignInStep::Idle
    }
}

/// True when an rclone error means that the provider ended the sign-in.
/// Then a new sign-in is necessary, not a resync.
///
/// - Most OAuth providers: rclone cannot refresh the token, and its error
///   says `try refreshing with "rclone config reconnect <remote>:"`, often
///   with `invalid_grant`.
/// - Dropbox: `expired_access_token`, `invalid_access_token`.
/// - pCloud: `Invalid 'access_token' provided`. Yandex: `UnauthorizedError`.
/// - iCloud: the trust token ended ("trust token expired, please reauth"),
///   or Apple refused the sign-in without the password ("sign in failed").
/// - MEGA: the session ended ("login with previous auth keys failed").
/// - Nextcloud: the user revoked the app password, or it is not valid
///   ("Username or password was incorrect").
/// - SFTP: the server refuses the key of this computer, for example after
///   the user removed it from `.ssh/authorized_keys` ("ssh: unable to
///   authenticate").
/// - S3: the key was deleted or disabled (`InvalidAccessKeyId`), the secret
///   key changed (`SignatureDoesNotMatch`), or the key cannot list the
///   bucket any more (`AccessDenied` on `ListObjects`). An `AccessDenied` on
///   one file is not a sign-in problem.
/// - pixeldrain: the API key does not exist any more
///   (`pixeldrain::AUTH_FAILED`).
/// - Koofr: the user revoked the app password (`koofr::AUTH_FAILED`).
/// - SMB: the password changed, or the server has no such user any more
///   (`smb::AUTH_FAILED`). More tries can make the server lock the user.
/// - Google Drive: the Google app of the user does not exist any more
///   (`invalid_client`), the token comes from a different app
///   (`unauthorized_client`), or the app is in the "Testing" state and its
///   token ended after 7 days (`invalid_grant`).
pub fn expired(error: &str) -> bool {
    let e = error.to_lowercase();
    if e.contains("api error accessdenied") && e.contains("listobjects") {
        return true;
    }
    [
        "config reconnect",
        "invalid_grant",
        // The OAuth app of the user does not exist anymore (Google Drive,
        // `SignIn::OwnClient`), or the token comes from a different app (a
        // crash during a sign-in again with a new app). A sign-in again
        // fixes it.
        "invalid_client",
        "unauthorized_client",
        "expired_access_token",
        "invalid_access_token",
        "invalid 'access_token'",
        "unauthorizederror",
        "trust token",
        "please reauth",
        "sign in failed:",
        "previous auth keys failed",
        "username or password was incorrect",
        "ssh: unable to authenticate",
        "api error invalidaccesskeyid",
        "api error signaturedoesnotmatch",
        crate::pixeldrain::AUTH_FAILED,
        crate::koofr::AUTH_FAILED,
        crate::smb::AUTH_FAILED,
    ]
    .iter()
    .any(|p| e.contains(p))
}

/// The reason for a server that does not answer.
pub const NO_CONNECTION: &str = later("no connection to the server. Check the server address");

/// What an answer of `config/create` or `config/update` (with
/// `nonInteractive`) asks for next.
#[derive(Debug, PartialEq)]
pub enum ConfigStep {
    /// The configuration is complete.
    Done,
    /// rclone continues without a question: send `result` for `state`.
    Next { state: String, result: String },
    /// rclone asks the user. The answer goes with `state`.
    Ask {
        state: String,
        name: String,
        help: String,
        error: String,
    },
}

/// Reads an `fs.ConfigOut` answer: `{"State", "Option", "Result", "Error"}`.
pub fn config_step(out: &Value) -> ConfigStep {
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let state = text(&out["State"]);
    if state.is_empty() {
        return ConfigStep::Done;
    }
    let option = &out["Option"];
    if option.is_object() {
        ConfigStep::Ask {
            state,
            name: text(&option["Name"]),
            help: text(&option["Help"]),
            error: text(&out["Error"]),
        }
    } else {
        ConfigStep::Next {
            state,
            result: text(&out["Result"]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ended_sign_ins_are_detected() {
        for e in [
            "couldn't fetch token: invalid_grant: maybe token expired? - try refreshing with \"rclone config reconnect onedrive:\"",
            "path/to/x: expired_access_token/",
            "pcloud error: Invalid 'access_token' provided. (2094)",
            "[401 - UnauthorizedError]",
            "trust token expired, please reauth",
            "missing icloud trust token: try refreshing it with \"rclone config reconnect iclouddrive:\"",
            "sign in failed: incorrect username or password",
            "couldn't login: login with previous auth keys failed: EEXPIRED",
            "about call failed: No public access to this resource., AppAPIAuth has not passed, \
             This request is not for a federated calendar, Username or password was incorrect, \
             No 'Authorization: Bearer' header found.",
            "NewFs: couldn't connect SSH: ssh: handshake failed: ssh: unable to authenticate, \
             attempted methods [none publickey], no supported methods remain",
            "error in ListJSON: operation error S3: ListObjects, https response error \
             StatusCode: 403, api error InvalidAccessKeyId: Your account is disabled; please \
             contact your administrator.",
            "operation error S3: ListObjects, https response error StatusCode: 403, api error \
             SignatureDoesNotMatch: The request signature we calculated does not match",
            "operation error S3: ListObjectsV2, https response error StatusCode: 403, api error \
             AccessDenied: Access Denied.",
            "failed to get user data: pd api: authentication failed",
            "about failed: failed to read user info: pd api: authentication failed",
            "Invalid response status! Got 401, expected [200]; headers: map[], content: ",
            "couldn't connect SMB: response error: The attempted logon is invalid. This is either \
             due to a bad username or authentication information.",
            "couldn't fetch token: invalid_client: maybe token expired? - try refreshing with \
             \"rclone config reconnect drive:\"",
            "oauth2: \"invalid_client\" \"The OAuth client was not found.\"",
            "couldn't fetch token: unauthorized_client: maybe token expired? - try refreshing \
             with \"rclone config reconnect drive:\"",
        ] {
            assert!(expired(e), "{e}");
        }
        for e in [
            "bisync aborted: must run --resync",
            "dial tcp: lookup graph.microsoft.com: no such host",
            "429 Too Many Requests",
            "file is blocked: malwareDetected",
            "ssh: handshake failed: sftp: host key mismatch for localhost:2222",
            "operation error S3: PutObject, https response error StatusCode: 403, api error \
             AccessDenied: Access Denied.",
            "accessDenied: Access denied",
            "pd api: node already exists",
            "couldn't connect SMB: dial tcp 192.168.1.20:445: i/o timeout",
            "error in ListJSON: couldn't initialize SMB: permission denied",
            "Invalid response status! Got 404, expected [200]; headers: map[], content: ",
        ] {
            assert!(!expired(e), "{e}");
        }
    }

    #[test]
    fn config_answers_become_steps() {
        assert_eq!(config_step(&json!({})), ConfigStep::Done);
        assert_eq!(
            config_step(&json!({"State": "", "Option": null})),
            ConfigStep::Done
        );
        assert_eq!(
            config_step(&json!({
                "State": "2fa_do",
                "Option": {"Name": "config_2fa", "Help": "Two-factor authentication"},
                "Error": ""
            })),
            ConfigStep::Ask {
                state: "2fa_do".into(),
                name: "config_2fa".into(),
                help: "Two-factor authentication".into(),
                error: String::new(),
            }
        );
        assert_eq!(
            config_step(&json!({"State": "next", "Option": null, "Result": "x"})),
            ConfigStep::Next {
                state: "next".into(),
                result: "x".into()
            }
        );
    }
}
