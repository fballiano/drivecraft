//! OneDrive: the drives of the user.
//!
//! Without a terminal, `rclone config create` takes the first drive of
//! `/me/drives` (the default answer). A work or school account can have
//! more drives there, for example a document library, in an order that
//! Microsoft does not guarantee. Then DriveCraft synced an empty library,
//! and the Folders tab showed no folders (issue #16). So, after the
//! sign-in, DriveCraft asks Microsoft Graph for the drives itself: the
//! OneDrive of the user (`/me/drive`, as in the official client) first,
//! then the other drives of `/me/drives`. With more than one, the user
//! selects one.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::i18n::t;

/// DriveCraft makes OneDrive remotes without the `region` option, so the
/// Graph address is the global one.
const MY_DRIVE_URL: &str = "https://graph.microsoft.com/v1.0/me/drive?$select=id,name,driveType";
const MY_DRIVES_URL: &str = "https://graph.microsoft.com/v1.0/me/drives?$select=id,name,driveType";

/// A hidden library of the OneDrive of a work account, where Office
/// keeps a cache. It has no files of the user.
const CACHE_LIBRARY: &str = "PersonalCacheLibrary";

/// A drive, with the values of the rclone options `drive_id` and
/// `drive_type`.
#[derive(Debug, Clone, PartialEq)]
pub struct Drive {
    pub id: String,
    pub name: String,
    pub drive_type: String,
}

/// The drives that the user can sync: the OneDrive of the user first
/// (named "Your OneDrive"), then the other drives. `token` is the `token`
/// option of the rclone remote: the JSON of the OAuth token.
pub fn drives(token: &str) -> Result<Vec<Drive>> {
    let token: Value = serde_json::from_str(token).context(t("the OneDrive token is not valid"))?;
    let Some(access) = token["access_token"].as_str() else {
        bail!(t("the OneDrive token is not valid"));
    };
    let agent = crate::rclone::http_agent(Duration::from_secs(30));
    let get = |url: &str| -> Result<(u16, Value)> {
        let mut resp = agent
            .get(url)
            .header("Authorization", &format!("Bearer {access}"))
            .call()?;
        let status = resp.status().as_u16();
        Ok((status, resp.body_mut().read_json().unwrap_or(Value::Null)))
    };
    let mine = get(MY_DRIVE_URL).and_then(|(status, body)| parse_drive(status, &body));
    let others = get(MY_DRIVES_URL).and_then(|(status, body)| parse_drives(status, &body));
    merge(mine, others)
}

/// The OneDrive of the user first, then the other drives, each one time.
/// An error of one request is ignored when the other gives drives: a work
/// account without a OneDrive license has no `/me/drive`, and `/me/drives`
/// can fail where `/me/drive` works (rclone issue #4068).
fn merge(mine: Result<Drive>, others: Result<Vec<Drive>>) -> Result<Vec<Drive>> {
    let mut drives = Vec::new();
    let mine_error = match mine {
        Ok(mut d) => {
            d.name = t("Your OneDrive").to_string();
            drives.push(d);
            None
        }
        Err(e) => Some(e),
    };
    let others_error = match others {
        Ok(others) => {
            for d in others {
                if d.name != CACHE_LIBRARY && !drives.iter().any(|o: &Drive| o.id == d.id) {
                    drives.push(d);
                }
            }
            None
        }
        Err(e) => Some(e),
    };
    if drives.is_empty() {
        match mine_error.or(others_error) {
            Some(e) => return Err(e),
            None => bail!("no drives"),
        }
    }
    Ok(drives)
}

/// The drive in an answer of `MY_DRIVE_URL`.
fn parse_drive(status: u16, body: &Value) -> Result<Drive> {
    if status != 200 {
        bail!(error(status, body));
    }
    drive(body).ok_or_else(|| anyhow::anyhow!(error(status, body)))
}

/// The drives in an answer of `MY_DRIVES_URL`, in its order.
fn parse_drives(status: u16, body: &Value) -> Result<Vec<Drive>> {
    if status != 200 {
        bail!(error(status, body));
    }
    Ok(body["value"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(drive)
        .collect())
}

fn drive(v: &Value) -> Option<Drive> {
    let id = v["id"].as_str().filter(|s| !s.is_empty())?;
    let drive_type = v["driveType"].as_str().filter(|s| !s.is_empty())?;
    let name = v["name"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(id);
    Some(Drive {
        id: id.to_string(),
        name: name.to_string(),
        drive_type: drive_type.to_string(),
    })
}

/// The message of a Graph error, or the HTTP status.
fn error(status: u16, body: &Value) -> String {
    body["error"]["message"]
        .as_str()
        .map_or_else(|| format!("HTTP {status}"), String::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn d(id: &str, name: &str, drive_type: &str) -> Drive {
        Drive {
            id: id.into(),
            name: name.into(),
            drive_type: drive_type.into(),
        }
    }

    #[test]
    fn the_drive_of_the_user() {
        // The shape of a real answer (a work account).
        let body = json!({
            "@odata.context": "https://graph.microsoft.com/v1.0/$metadata#drives/$entity",
            "id": "b!MbzCM-UoJ0SZ7WJLVKBet5AxlAzchqZGvVBm",
            "name": "Documents",
            "driveType": "business",
        });
        assert_eq!(
            parse_drive(200, &body).unwrap(),
            d(
                "b!MbzCM-UoJ0SZ7WJLVKBet5AxlAzchqZGvVBm",
                "Documents",
                "business"
            )
        );
        // A drive without a type is not usable.
        assert!(parse_drive(200, &json!({ "id": "abc" })).is_err());
    }

    #[test]
    fn the_drives_in_order() {
        let body = json!({ "value": [
            { "id": "b!lib", "name": "Team", "driveType": "documentLibrary" },
            { "id": "b!no-type", "name": "Broken" },
            { "id": "b!mine", "name": " ", "driveType": "business" },
        ]});
        assert_eq!(
            parse_drives(200, &body).unwrap(),
            vec![
                d("b!lib", "Team", "documentLibrary"),
                d("b!mine", "b!mine", "business"),
            ]
        );
    }

    #[test]
    fn an_error_gives_its_message() {
        let body = json!({
            "error": { "code": "itemNotFound", "message": "The user's OneDrive does not exist." },
        });
        let e = parse_drive(404, &body).unwrap_err().to_string();
        assert!(e.contains("does not exist"), "{e}");
        let e = parse_drives(502, &Value::Null).unwrap_err().to_string();
        assert!(e.contains("HTTP 502"), "{e}");
    }

    #[test]
    fn the_drive_of_the_user_comes_first() {
        // Microsoft gave a library first: rclone took it (issue #16).
        let others = vec![
            d("b!lib", "Team", "documentLibrary"),
            d("b!cache", CACHE_LIBRARY, "business"),
            d("b!mine", "Documents", "business"),
        ];
        let drives = merge(Ok(d("b!mine", "Documents", "business")), Ok(others)).unwrap();
        assert_eq!(
            drives,
            vec![
                d("b!mine", "Your OneDrive", "business"),
                d("b!lib", "Team", "documentLibrary"),
            ]
        );
    }

    #[test]
    fn one_request_can_fail() {
        // A personal account: /me/drives fails, /me/drive works.
        let drives = merge(
            Ok(d("A1", "OneDrive", "personal")),
            Err(anyhow::anyhow!("HTTP 500")),
        )
        .unwrap();
        assert_eq!(drives, vec![d("A1", "Your OneDrive", "personal")]);
        // No OneDrive license: only libraries.
        let drives = merge(
            Err(anyhow::anyhow!("HTTP 404")),
            Ok(vec![d("b!lib", "Team", "documentLibrary")]),
        )
        .unwrap();
        assert_eq!(drives, vec![d("b!lib", "Team", "documentLibrary")]);
        // Both fail: the error of /me/drive.
        let e = merge(
            Err(anyhow::anyhow!("HTTP 404")),
            Err(anyhow::anyhow!("HTTP 500")),
        )
        .unwrap_err();
        assert_eq!(e.to_string(), "HTTP 404");
        // Only the cache library.
        let e = merge(
            Err(anyhow::anyhow!("HTTP 404")),
            Ok(vec![d("b!cache", CACHE_LIBRARY, "business")]),
        )
        .unwrap_err();
        assert_eq!(e.to_string(), "HTTP 404");
    }
}
