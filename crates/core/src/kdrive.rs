//! kDrive: the drives of the user.
//!
//! The kDrive backend of rclone needs the ID of the drive (`drive_id`).
//! The address of the kDrive web app has two numbers, the account and the
//! drive (`ksuite.infomaniak.com/<account>/kdrive/app/drive/<drive>/…`), and
//! users typed the account. With it, each request of rclone fails with
//! `not_authorized`. So DriveCraft asks Infomaniak for the drives of the user,
//! with the token of the sign-in, and the user types no number.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::i18n::{t, tf};

/// The drives of the user. The `drive` scope of rclone's token can read it.
const DRIVES_URL: &str = "https://api.infomaniak.com/2/drive/users/current/drives";

/// A drive that the user can sync.
#[derive(Debug, Clone, PartialEq)]
pub struct Drive {
    /// The value of the `drive_id` option of rclone.
    pub id: String,
    pub name: String,
}

/// The drives of the user. `token` is the `token` option of the rclone
/// remote: the JSON of the OAuth token.
pub fn drives(token: &str) -> Result<Vec<Drive>> {
    let token: Value = serde_json::from_str(token).context(t("the kDrive token is not valid"))?;
    let Some(access) = token["access_token"].as_str() else {
        bail!(t("the kDrive token is not valid"));
    };
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .into();
    let mut resp = agent
        .get(DRIVES_URL)
        .header("Authorization", &format!("Bearer {access}"))
        .call()
        .with_context(|| t("no connection to kDrive"))?;
    let status = resp.status().as_u16();
    let body: Value = resp.body_mut().read_json().unwrap_or(Value::Null);
    parse(status, &body)
}

/// The active drives in an answer of `DRIVES_URL`, in its order.
fn parse(status: u16, body: &Value) -> Result<Vec<Drive>> {
    if status != 200 || body["result"] != "success" {
        let reason = body["error"]["description"]
            .as_str()
            .map_or_else(|| format!("HTTP {status}"), String::from);
        bail!(tf(
            "kDrive did not give the list of your drives: {error}",
            &[("error", &reason)]
        ));
    }
    let mut drives: Vec<Drive> = Vec::new();
    for user in body["data"].as_array().into_iter().flatten() {
        // A drive where the user was removed, or that is not active (for
        // example, locked), does not sync.
        if user["status"] != "active" || !user["deleted_at"].is_null() {
            continue;
        }
        let Some(id) = user["drive_id"].as_u64().map(|id| id.to_string()) else {
            continue;
        };
        if drives.iter().any(|d| d.id == id) {
            continue;
        }
        let name = user["drive_name"]
            .as_str()
            .filter(|n| !n.trim().is_empty())
            .map_or_else(|| id.clone(), String::from);
        drives.push(Drive { id, name });
    }
    Ok(drives)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn user(drive_id: u64, name: &str, status: &str) -> Value {
        json!({
            "id": 3333333,
            "drive_id": drive_id,
            "drive_name": name,
            "account_id": 2222222,
            "status": status,
            "role": "admin",
            "type": "main",
            "deleted_at": null,
        })
    }

    #[test]
    fn active_drives_in_order() {
        // The shape of a real answer (a free "my kSuite" account), with
        // a second drive and a locked one.
        let body = json!({
            "result": "success",
            "data": [
                user(1111111, "someone@example.com", "active"),
                user(1234567, "Company", "active"),
                user(7654321, "Old", "locked"),
                user(1111111, "someone@example.com", "active"),
            ],
        });
        let drives = parse(200, &body).unwrap();
        assert_eq!(
            drives,
            vec![
                Drive {
                    id: "1111111".into(),
                    name: "someone@example.com".into()
                },
                Drive {
                    id: "1234567".into(),
                    name: "Company".into()
                },
            ]
        );
    }

    #[test]
    fn a_removed_user_or_no_name() {
        let mut removed = user(1, "Removed", "active");
        removed["deleted_at"] = json!(1796157795);
        let body = json!({ "result": "success", "data": [removed, user(2, " ", "active")] });
        let drives = parse(200, &body).unwrap();
        assert_eq!(
            drives,
            vec![Drive {
                id: "2".into(),
                name: "2".into()
            }]
        );
    }

    #[test]
    fn an_error_gives_its_description() {
        let body = json!({
            "result": "error",
            "error": { "code": "not_authorized", "description": "Not authorized" },
        });
        let e = parse(401, &body).unwrap_err().to_string();
        assert!(e.contains("Not authorized"), "{e}");
        let e = parse(502, &Value::Null).unwrap_err().to_string();
        assert!(e.contains("HTTP 502"), "{e}");
    }
}
