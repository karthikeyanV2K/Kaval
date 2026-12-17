//! OpenCode Console browser login (OAuth device code flow).
//!
//! The flow matches the OpenCode CLI:
//! 1. `POST {console}/auth/device/code` returns a device code, a short user
//!    code, and a relative `verification_uri_complete`.
//! 2. The user opens the link in a browser and approves the login.
//! 3. `POST {console}/auth/device/token` is polled until it returns an access
//!    token and the workspace (`org_id`) the login is bound to.
//!
//! The access token is stored in the vault under `opencode`; the workspace id
//! is stored under `opencode_org` and sent as `x-opencode-org-id` on
//! inference requests.

use serde::Deserialize;
use std::time::Duration;

/// Console API base for the device login.
pub const CONSOLE_BASE: &str = "https://opencode.ai/console";
/// OAuth client id used by the OpenCode CLI.
pub const CLIENT_ID: &str = "opencode-cli";
/// Vault key that stores the workspace id of a browser login.
pub const ORG_VAULT_KEY: &str = "opencode_org";
/// Request header that names the workspace on the inference gateway.
pub const ORG_HEADER: &str = "x-opencode-org-id";

/// A started device login: the link to show and the code to poll with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceLogin {
    /// Code the client polls with (never shown to the user).
    pub device_code: String,
    /// Short code the user confirms on the login page.
    pub user_code: String,
    /// Full login link to open in the browser.
    pub url: String,
    /// Seconds to wait between token polls.
    pub interval_secs: u64,
    /// Seconds until the code expires.
    pub expires_in: u64,
}

/// One answer from the token endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceToken {
    /// The user has not approved the login yet.
    Pending,
    /// The server asks the client to poll less often.
    SlowDown,
    /// The login is approved.
    Ready {
        /// Bearer token for the Console and inference API.
        access_token: String,
        /// Workspace the login is bound to, when the account has one.
        org_id: Option<String>,
    },
}

/// Console base to use. `OPENCODE_CONSOLE_URL` overrides it (tests use this).
pub fn console_base() -> String {
    std::env::var("OPENCODE_CONSOLE_URL")
        .ok()
        .map(|v| v.trim().trim_end_matches('/').to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| CONSOLE_BASE.to_string())
}

/// The origin (`scheme://host[:port]`) of a base URL.
fn origin_of(base: &str) -> String {
    match base.find("://") {
        Some(i) => {
            let rest = &base[i + 3..];
            let end = rest.find('/').map(|j| i + 3 + j).unwrap_or(base.len());
            base[..end].to_string()
        }
        None => base.to_string(),
    }
}

/// Turn `verification_uri_complete` into a full link.
///
/// The Console answers with a path relative to its origin
/// (`/console/device?user_code=...`); an absolute URL is kept as is.
pub fn verification_url(console_origin: &str, verification_uri_complete: &str) -> String {
    let uri = verification_uri_complete.trim();
    if uri.starts_with("https://") || uri.starts_with("http://") {
        uri.to_string()
    } else if uri.starts_with('/') {
        format!("{console_origin}{uri}")
    } else {
        format!("{console_origin}/{uri}")
    }
}

#[derive(Deserialize)]
struct CodeResponse {
    device_code: String,
    user_code: String,
    verification_uri_complete: String,
    expires_in: u64,
    interval: Option<u64>,
}

/// Ask the Console for a device code and login link.
pub async fn start_device_login(console_base: &str) -> anyhow::Result<DeviceLogin> {
    let response = reqwest::Client::new()
        .post(format!("{console_base}/auth/device/code"))
        .header("Accept", "application/json")
        .json(&serde_json::json!({ "client_id": CLIENT_ID, "supports_org_scope": true }))
        .send()
        .await?;
    let status = response.status();
    if !status.is_success() {
        anyhow::bail!("the login service answered HTTP {}", status.as_u16());
    }
    let code: CodeResponse = response.json().await?;
    Ok(DeviceLogin {
        url: verification_url(&origin_of(console_base), &code.verification_uri_complete),
        interval_secs: code.interval.unwrap_or(5).max(1),
        expires_in: code.expires_in,
        device_code: code.device_code,
        user_code: code.user_code,
    })
}

/// Poll the token endpoint once.
pub async fn poll_device_token(
    console_base: &str,
    device_code: &str,
) -> anyhow::Result<DeviceToken> {
    let response = reqwest::Client::new()
        .post(format!("{console_base}/auth/device/token"))
        .header("Accept", "application/json")
        .json(&serde_json::json!({
            "grant_type": "urn:ietf:params:oauth:grant-type:device_code",
            "device_code": device_code,
            "client_id": CLIENT_ID,
        }))
        .send()
        .await?;
    let status = response.status();
    let value: serde_json::Value = response.json().await.unwrap_or(serde_json::Value::Null);
    if status.is_success() {
        if let Some(token) = value.get("access_token").and_then(|v| v.as_str()) {
            let org_id = value
                .get("org_id")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            return Ok(DeviceToken::Ready {
                access_token: token.to_string(),
                org_id,
            });
        }
    }
    match value.get("error").and_then(|v| v.as_str()) {
        Some("authorization_pending") => Ok(DeviceToken::Pending),
        Some("slow_down") => Ok(DeviceToken::SlowDown),
        Some(other) => anyhow::bail!("the login was refused: {other}"),
        None => anyhow::bail!("the token request answered HTTP {}", status.as_u16()),
    }
}

/// Poll until the user approves the login in the browser or the code expires.
pub async fn wait_for_token(
    console_base: &str,
    login: &DeviceLogin,
) -> anyhow::Result<(String, Option<String>)> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(login.expires_in.max(1));
    let mut wait = Duration::from_secs(login.interval_secs);
    loop {
        tokio::time::sleep(wait).await;
        if tokio::time::Instant::now() >= deadline {
            anyhow::bail!("the login code expired; run the login again");
        }
        match poll_device_token(console_base, &login.device_code).await? {
            DeviceToken::Pending => {}
            DeviceToken::SlowDown => wait += Duration::from_secs(5),
            DeviceToken::Ready {
                access_token,
                org_id,
            } => return Ok((access_token, org_id)),
        }
    }
}

/// Save a browser login in the vault: token under `opencode`, workspace id
/// under `opencode_org` (removed when the login has no workspace).
pub fn save_oauth_credential(access_token: &str, org_id: Option<&str>) -> anyhow::Result<()> {
    let vault = kaval_vault::Vault::open()?;
    vault.set("opencode", access_token)?;
    match org_id {
        Some(org) => vault.set(ORG_VAULT_KEY, org)?,
        None => vault.delete(ORG_VAULT_KEY)?,
    }
    Ok(())
}

/// Workspace id of a stored browser login, if any.
pub fn vault_org_id() -> Option<String> {
    let vault = kaval_vault::Vault::open().ok()?;
    vault
        .get(ORG_VAULT_KEY)
        .ok()
        .flatten()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    /// Read one HTTP request (headers + body) from `stream`.
    fn read_request(stream: &mut std::net::TcpStream) -> String {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 1024];
        let header_end = loop {
            let n = stream.read(&mut chunk).unwrap_or(0);
            if n == 0 {
                return String::from_utf8_lossy(&buf).to_string();
            }
            buf.extend_from_slice(&chunk[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let headers = String::from_utf8_lossy(&buf[..header_end]).to_string();
        let len = headers
            .lines()
            .find_map(|l| {
                let lower = l.to_ascii_lowercase();
                lower.strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0))
            })
            .unwrap_or(0);
        while buf.len() < header_end + len {
            let n = stream.read(&mut chunk).unwrap_or(0);
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        String::from_utf8_lossy(&buf).to_string()
    }

    fn respond(stream: &mut std::net::TcpStream, status: &str, body: &str) {
        let resp = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(resp.as_bytes());
    }

    #[test]
    fn verification_url_joins_relative_path_onto_origin() {
        assert_eq!(
            verification_url(
                "https://opencode.ai",
                "/console/device?user_code=ABCD-EFGH&client_id=opencode-cli"
            ),
            "https://opencode.ai/console/device?user_code=ABCD-EFGH&client_id=opencode-cli"
        );
        assert_eq!(
            verification_url("https://opencode.ai", "https://example.test/x"),
            "https://example.test/x"
        );
        assert_eq!(
            verification_url("https://opencode.ai", "console/device"),
            "https://opencode.ai/console/device"
        );
        assert_eq!(origin_of("https://opencode.ai/console"), "https://opencode.ai");
        assert_eq!(origin_of("http://127.0.0.1:8787/console"), "http://127.0.0.1:8787");
    }

    #[tokio::test]
    async fn device_login_returns_link_and_waits_for_token() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub");
        let addr = listener.local_addr().expect("addr");
        let server = std::thread::spawn(move || {
            let mut seen = Vec::new();
            // code, pending token, ready token
            for i in 0..3 {
                let (mut stream, _) = listener.accept().expect("accept");
                let req = read_request(&mut stream);
                seen.push(req);
                match i {
                    0 => respond(&mut stream, "200 OK", r#"{"device_code":"dev-1","user_code":"ABCD-EFGH","verification_uri_complete":"/console/device?user_code=ABCD-EFGH&client_id=opencode-cli","expires_in":60,"interval":1}"#),
                    1 => respond(&mut stream, "400 Bad Request", r#"{"error":"authorization_pending"}"#),
                    _ => respond(&mut stream, "200 OK", r#"{"access_token":"st_real","refresh_token":"rt_1","expires_in":2592000,"org_id":"org_1"}"#),
                }
            }
            seen
        });
        let base = format!("http://{addr}/console");
        let login = start_device_login(&base).await.expect("start");
        assert_eq!(
            login.url,
            format!("http://{addr}/console/device?user_code=ABCD-EFGH&client_id=opencode-cli")
        );
        assert_eq!(login.user_code, "ABCD-EFGH");
        let (token, org) = wait_for_token(&base, &login).await.expect("token");
        assert_eq!(token, "st_real");
        assert_eq!(org.as_deref(), Some("org_1"));
        let seen = server.join().expect("server");
        assert!(seen[0].starts_with("POST /console/auth/device/code "), "{:?}", seen[0]);
        assert!(seen[0].contains("\"client_id\":\"opencode-cli\""), "{:?}", seen[0]);
        assert!(seen[0].contains("\"supports_org_scope\":true"), "{:?}", seen[0]);
        assert!(seen[1].starts_with("POST /console/auth/device/token "), "{:?}", seen[1]);
        assert!(
            seen[1].contains("urn:ietf:params:oauth:grant-type:device_code"),
            "{:?}",
            seen[1]
        );
        assert!(seen[1].contains("\"device_code\":\"dev-1\""), "{:?}", seen[1]);
    }
}
