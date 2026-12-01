//! OneDrive: the drive of the user.
//!
//! Without a terminal, `rclone config create` takes the first drive of
//! `/me/drives` (the default answer). A work or school account can have
//! more drives there, for example a document library or
//! "PersonalCacheLibrary", in an order that Microsoft does not guarantee.
//! Then DriveCraft synced an empty library, and the Folders tab showed no
//! folders (issue #16). So, after the sign-in, DriveCraft asks Microsoft
//! Graph for `/me/drive`: the OneDrive of the user, as in the official
//! client.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::i18n::t;

/// The drive of the user. DriveCraft makes OneDrive remotes without the
/// `region` option, so the Graph address is the global one.
const MY_DRIVE_URL: &str = "https://graph.microsoft.com/v1.0/me/drive?$select=id,driveType";

/// The values of the rclone options `drive_id` and `drive_type`.
#[derive(Debug, Clone, PartialEq)]
pub struct Drive {
    pub id: String,
    pub drive_type: String,
}

/// The OneDrive of the user. `token` is the `token` option of the rclone
/// remote: the JSON of the OAuth token.
pub fn my_drive(token: &str) -> Result<Drive> {
    let token: Value = serde_json::from_str(token).context(t("the OneDrive token is not valid"))?;
    let Some(access) = token["access_token"].as_str() else {
        bail!(t("the OneDrive token is not valid"));
    };
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .into();
    let mut resp = agent
        .get(MY_DRIVE_URL)
        .header("Authorization", &format!("Bearer {access}"))
        .call()?;
    let status = resp.status().as_u16();
    let body: Value = resp.body_mut().read_json().unwrap_or(Value::Null);
    parse(status, &body)
}

/// The drive in an answer of `MY_DRIVE_URL`.
fn parse(status: u16, body: &Value) -> Result<Drive> {
    let id = body["id"].as_str().filter(|id| !id.is_empty());
    let drive_type = body["driveType"].as_str().filter(|d| !d.is_empty());
    match (status, id, drive_type) {
        (200, Some(id), Some(drive_type)) => Ok(Drive {
            id: id.to_string(),
            drive_type: drive_type.to_string(),
        }),
        // For example, a work account without a OneDrive license.
        _ => bail!(
            "{}",
            body["error"]["message"]
                .as_str()
                .map_or_else(|| format!("HTTP {status}"), String::from)
        ),
    }
}

/// True when the remote does not use `drive`.
pub fn differs(remote: &Value, drive: &Drive) -> bool {
    remote["drive_id"].as_str() != Some(drive.id.as_str())
        || remote["drive_type"].as_str() != Some(drive.drive_type.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_drive_of_the_user() {
        // The shape of a real answer (a work account).
        let body = json!({
            "@odata.context": "https://graph.microsoft.com/v1.0/$metadata#drives/$entity",
            "id": "b!MbzCM-UoJ0SZ7WJLVKBet5AxlAzchqZGvVBm",
            "driveType": "business",
        });
        assert_eq!(
            parse(200, &body).unwrap(),
            Drive {
                id: "b!MbzCM-UoJ0SZ7WJLVKBet5AxlAzchqZGvVBm".into(),
                drive_type: "business".into(),
            }
        );
    }

    #[test]
    fn an_error_gives_its_message() {
        let body = json!({
            "error": { "code": "itemNotFound", "message": "The user's OneDrive does not exist." },
        });
        let e = parse(404, &body).unwrap_err().to_string();
        assert!(e.contains("does not exist"), "{e}");
        let e = parse(502, &Value::Null).unwrap_err().to_string();
        assert!(e.contains("HTTP 502"), "{e}");
        // A drive without a type is not usable.
        assert!(parse(200, &json!({ "id": "abc" })).is_err());
    }

    #[test]
    fn a_remote_on_another_drive_differs() {
        let mine = Drive {
            id: "b!mine".into(),
            drive_type: "business".into(),
        };
        // rclone took the first drive of `/me/drives`: a library.
        let library = json!({ "drive_id": "b!library", "drive_type": "documentLibrary" });
        assert!(differs(&library, &mine));
        let same = json!({ "drive_id": "b!mine", "drive_type": "business" });
        assert!(!differs(&same, &mine));
        assert!(differs(&json!({}), &mine));
    }
}
