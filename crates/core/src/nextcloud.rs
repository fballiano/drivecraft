//! Nextcloud: the sign-in with Login Flow v2, and the WebDAV address.
//!
//! https://docs.nextcloud.com/server/latest/developer_manual/client_apis/LoginFlow/
//!
//! DriveCraft asks the server for a login page and opens it in the browser.
//! The user signs in there (with 2FA or SSO, if the server uses them) and
//! approves DriveCraft. The server then gives an app password for this
//! device. The user never types the main password into DriveCraft, and can
//! revoke the app password in Nextcloud (Settings > Security > Devices &
//! sessions). WebDAV has no session: rclone sends the app password with each
//! request. So it stays in the rclone file, obscured, like the OAuth tokens
//! of the other providers.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use base64::Engine as _;
use serde_json::Value;

use crate::i18n::{t, tf};

/// The name of the device in the Nextcloud settings.
const USER_AGENT: &str = "DriveCraft";

/// The time between two questions to the server during the sign-in.
const POLL_INTERVAL: Duration = Duration::from_secs(2);

/// The part of the WebDAV address after the server.
const FILES: &str = "/remote.php/dav/files/";

/// The address of a Nextcloud server, as `https://host[:port][/path]`
/// without a slash at the end. An address without `https://` gets it.
/// Plain `http` is accepted only for this computer (a test server).
/// None for a value that is not a server address.
pub fn server(input: &str) -> Option<String> {
    let input = input.trim().trim_end_matches('/');
    let (scheme, rest) = match input.split_once("://") {
        Some((scheme, rest)) => (scheme.to_ascii_lowercase(), rest),
        None => ("https".to_string(), input),
    };
    let (host_port, path) = match rest.find('/') {
        Some(i) => rest.split_at(i),
        None => (rest, ""),
    };
    let (host, port) = match host_port.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (host_port, None),
    };
    let host = host.to_ascii_lowercase();
    let host_ok = !host.is_empty()
        && !host.starts_with(['.', '-'])
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
    let port_ok =
        port.is_none_or(|p| !p.is_empty() && p.len() <= 5 && p.chars().all(|c| c.is_ascii_digit()));
    let path_ok = path.split('/').all(|segment| {
        segment != ".."
            && segment
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "._~-".contains(c))
    });
    let local = host == "localhost" || host == "127.0.0.1";
    let scheme_ok = scheme == "https" || (scheme == "http" && local);
    (host_ok && port_ok && path_ok && scheme_ok).then(|| {
        let port = port.map(|p| format!(":{p}")).unwrap_or_default();
        format!("{scheme}://{host}{port}{path}")
    })
}

/// The WebDAV address of the files of a user, for rclone.
pub fn webdav_url(server: &str, user_id: &str) -> String {
    format!("{server}{FILES}{}", encode(user_id))
}

/// The server of a WebDAV address that `webdav_url` made.
pub fn server_of(webdav_url: &str) -> Option<String> {
    let (server, _) = webdav_url.split_once(FILES)?;
    self::server(server)
}

/// Percent-encodes everything except the unreserved characters of a URL.
fn encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            b => format!("%{b:02X}"),
        })
        .collect()
}

/// A sign-in that waits for the user in the browser.
pub struct Flow {
    /// The page that the user opens.
    pub login: String,
    endpoint: String,
    token: String,
}

/// The result of the sign-in.
pub struct Login {
    pub server: String,
    /// The login name: the name that the user typed. It can be different
    /// from the user ID in the WebDAV address (an email, LDAP).
    pub user: String,
    pub app_password: String,
}

impl std::fmt::Debug for Login {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Login")
            .field("server", &self.server)
            .field("user", &self.user)
            .finish_non_exhaustive()
    }
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(30)))
        .tls_config(crate::rclone::tls())
        .build()
        .into()
}

/// Asks the server for a login page.
pub fn start(server: &str) -> Result<Flow> {
    let mut resp = agent()
        .post(format!("{server}/index.php/login/v2"))
        .header("User-Agent", USER_AGENT)
        .send_empty()
        .with_context(|| tf("no connection to {server}", &[("server", server)]))?;
    let status = resp.status().as_u16();
    if status != 200 {
        bail!(tf(
            "{server} is not a Nextcloud server (HTTP {status})",
            &[("server", server), ("status", &status.to_string())]
        ));
    }
    let body: Value = resp
        .body_mut()
        .read_json()
        .with_context(|| tf("{server} is not a Nextcloud server", &[("server", server)]))?;
    flow(&body, server)
        .with_context(|| tf("{server} is not a Nextcloud server", &[("server", server)]))
}

/// Reads the answer of `POST /index.php/login/v2`.
fn flow(body: &Value, server: &str) -> Option<Flow> {
    let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(String::from);
    let flow = Flow {
        login: text(&body["login"])?,
        endpoint: text(&body["poll"]["endpoint"])?,
        token: text(&body["poll"]["token"])?,
    };
    // The login page goes to the browser, and a different program can
    // open other values (a path, a command). So only web addresses.
    (safe_url(&flow.login, server) && safe_url(&flow.endpoint, server)).then_some(flow)
}

/// True for an `https` address, or for an address on the same server.
fn safe_url(url: &str, server: &str) -> bool {
    url.starts_with("https://") || url.starts_with(&format!("{server}/"))
}

/// Waits until the user approves DriveCraft in the browser, until `limit`,
/// or until `stop` is true.
pub fn wait(flow: &Flow, limit: Duration, stop: &AtomicBool) -> Result<Login> {
    let begin = Instant::now();
    loop {
        if let Some(login) = poll(flow)? {
            return Ok(login);
        }
        let next = Instant::now() + POLL_INTERVAL;
        while Instant::now() < next {
            if stop.load(Ordering::Relaxed) {
                bail!(t("You stopped the sign-in."));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if begin.elapsed() > limit {
            bail!(t("the sign-in took too long. Try again."));
        }
    }
}

/// The login, after the user approved DriveCraft. None while the server
/// waits for the user (HTTP 404).
fn poll(flow: &Flow) -> Result<Option<Login>> {
    let mut resp = agent()
        .post(&flow.endpoint)
        .header("User-Agent", USER_AGENT)
        .send_form([("token", flow.token.as_str())])
        .with_context(|| t("no connection to the Nextcloud server"))?;
    match resp.status().as_u16() {
        404 => Ok(None),
        200 => {
            let body: Value = resp.body_mut().read_json()?;
            login(&body)
                .map(Some)
                .with_context(|| t("the Nextcloud server sent an unexpected answer"))
        }
        status => bail!(tf(
            "the Nextcloud server answered with HTTP {status}",
            &[("status", &status.to_string())]
        )),
    }
}

/// Reads the answer of the poll endpoint after the approval.
fn login(body: &Value) -> Option<Login> {
    let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(String::from);
    Some(Login {
        server: server(&text(&body["server"])?)?,
        user: text(&body["loginName"])?,
        app_password: text(&body["appPassword"])?,
    })
}

/// The user ID, for the WebDAV address. It can be different from the
/// login name.
pub fn user_id(login: &Login) -> Result<String> {
    let auth = base64::engine::general_purpose::STANDARD
        .encode(format!("{}:{}", login.user, login.app_password));
    let mut resp = agent()
        .get(format!(
            "{}/ocs/v2.php/cloud/user?format=json",
            login.server
        ))
        .header("User-Agent", USER_AGENT)
        .header("OCS-APIRequest", "true")
        .header("Authorization", &format!("Basic {auth}"))
        .call()
        .with_context(|| t("no connection to the Nextcloud server"))?;
    let status = resp.status().as_u16();
    if status != 200 {
        bail!(tf(
            "cannot read the user of the Nextcloud account (HTTP {status})",
            &[("status", &status.to_string())]
        ));
    }
    let body: Value = resp.body_mut().read_json()?;
    body["ocs"]["data"]["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .map(String::from)
        .with_context(|| t("cannot read the user of the Nextcloud account"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn server_addresses_are_checked() {
        for (input, expected) in [
            ("cloud.example.com", "https://cloud.example.com"),
            (" https://Cloud.Example.com/ ", "https://cloud.example.com"),
            (
                "https://example.com:8443/nextcloud",
                "https://example.com:8443/nextcloud",
            ),
            ("http://localhost:8080", "http://localhost:8080"),
            ("http://127.0.0.1", "http://127.0.0.1"),
        ] {
            assert_eq!(server(input).as_deref(), Some(expected), "{input}");
        }
        for input in [
            "",
            "http://cloud.example.com",
            "ftp://cloud.example.com",
            "https://user:pw@cloud.example.com",
            "https://cloud.example.com/a?b=c",
            "https://cloud.example.com/../x",
            "https://cloud example.com",
            "https://cloud.example.com:port",
            "--config=/etc/x",
            "https://-x.example.com",
        ] {
            assert_eq!(server(input), None, "{input}");
        }
    }

    #[test]
    fn the_webdav_address_uses_the_user_id() {
        let url = webdav_url("https://cloud.example.com", "Jane Doe@example");
        assert_eq!(
            url,
            "https://cloud.example.com/remote.php/dav/files/Jane%20Doe%40example"
        );
        assert_eq!(
            server_of(&url).as_deref(),
            Some("https://cloud.example.com")
        );
        assert_eq!(server_of("https://cloud.example.com/dav"), None);
    }

    #[test]
    fn the_flow_accepts_only_web_addresses() {
        let server = "http://localhost:8080";
        let body = json!({
            "poll": {"token": "t", "endpoint": "http://localhost:8080/login/v2/poll"},
            "login": "http://localhost:8080/login/v2/flow/abc"
        });
        let f = flow(&body, server).unwrap();
        assert_eq!(f.login, "http://localhost:8080/login/v2/flow/abc");
        let https = json!({
            "poll": {"token": "t", "endpoint": "https://cloud.example.com/login/v2/poll"},
            "login": "https://cloud.example.com/login/v2/flow/abc"
        });
        assert!(flow(&https, "https://cloud.example.com").is_some());
        for login in [
            "C:\\Windows\\System32\\calc.exe",
            "file:///etc",
            "http://other/x",
        ] {
            let bad = json!({
                "poll": {"token": "t", "endpoint": "http://localhost:8080/login/v2/poll"},
                "login": login
            });
            assert!(flow(&bad, server).is_none(), "{login}");
        }
        assert!(flow(&json!({}), server).is_none());
    }

    #[test]
    fn the_login_comes_from_the_poll_answer() {
        let l = login(&json!({
            "server": "https://cloud.example.com",
            "loginName": "jane@example.com",
            "appPassword": "secret"
        }))
        .unwrap();
        assert_eq!(l.server, "https://cloud.example.com");
        assert_eq!(l.user, "jane@example.com");
        assert!(!format!("{l:?}").contains("secret"));
        assert!(login(&json!({"server": "https://x.example", "loginName": "a"})).is_none());
    }
}
