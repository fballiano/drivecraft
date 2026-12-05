//! Google Drive: the client ID and the client secret of the sign-in form.
//!
//! rclone's shared Google client ID stops working during 2026, and rclone
//! 1.76 refuses it by default. DriveCraft has no client ID of its own: the
//! "drive" scope is restricted, and a public app needs Google's review. So
//! each user makes a Google Cloud app of their own (a "Desktop app" OAuth
//! client, `SignIn::OwnClient`), and gives its client ID and secret to
//! DriveCraft. Only the user signs in with that app, so Google does not
//! review it. The README has the steps.
//!
//! The client ID and the secret go to rclone through its local API
//! (`config/create` with `nonInteractive`), never on a command line. Then
//! `config reconnect` signs in in the browser with them. They stay in the
//! rclone file: rclone needs them each time it gets a new access token. The
//! secret of a desktop app is not secret for Google (each copy of the app
//! has it), and without a token of the user it gives no access to files.
//!
//! An app in the "Testing" state gets tokens that end after 7 days. Then
//! rclone gets `invalid_grant`, and the account needs a sign-in again
//! (`signin::expired`). The README tells the user to publish the app. A
//! deleted app gives `invalid_client`: a sign-in again with a new app fixes
//! it.

/// The page with the steps to make the Google app.
pub const GUIDE_PAGE: &str = "https://github.com/fballiano/drivecraft#google-drive";

/// The end of each Google client ID.
const CLIENT_ID_END: &str = ".apps.googleusercontent.com";

/// True for a Google OAuth client ID, for example
/// "123456789012-abc123.apps.googleusercontent.com". White space at the
/// ends is ignored.
pub fn client_id(input: &str) -> bool {
    let input = input.trim();
    let Some(start) = input.strip_suffix(CLIENT_ID_END) else {
        return false;
    };
    let Some((number, name)) = start.split_once('-') else {
        return false;
    };
    !number.is_empty()
        && number.chars().all(|c| c.is_ascii_digit())
        && !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric())
}

/// True for a client secret: not empty, with no white space and no control
/// characters. White space at the ends is ignored. Older secrets do not
/// start with "GOCSPX-", so DriveCraft does not check the start.
pub fn client_secret(input: &str) -> bool {
    let input = input.trim();
    !input.is_empty()
        && input.len() <= 256
        && !input.chars().any(|c| c.is_whitespace() || c.is_control())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_ids_are_checked() {
        assert!(client_id(
            " 123456789012-abc123def456.apps.googleusercontent.com "
        ));
        assert!(!client_id(""));
        assert!(!client_id(".apps.googleusercontent.com"));
        assert!(!client_id("123456789012.apps.googleusercontent.com"));
        assert!(!client_id("-abc.apps.googleusercontent.com"));
        assert!(!client_id("12a-abc.apps.googleusercontent.com"));
        assert!(!client_id("123-ab c.apps.googleusercontent.com"));
        assert!(!client_id("123-abc.example.com"));
        assert!(!client_id("--config=/etc/x"));
    }

    #[test]
    fn client_secrets_are_checked() {
        assert!(client_secret(" GOCSPX-abcDEF_123-xyz "));
        assert!(!client_secret(""));
        assert!(!client_secret("   "));
        assert!(!client_secret("abc def"));
        assert!(!client_secret(&"a".repeat(257)));
    }
}
