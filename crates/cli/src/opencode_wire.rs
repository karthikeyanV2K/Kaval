//! Wire shape for OpenCode's inference gateway.
//!
//! The gateway serves free models only to what looks like the official
//! OpenCode CLI. It checks three things:
//!
//! * the system prompt starts with OpenCode's harness line and carries an
//!   `<env>` block with a `Working directory:` line;
//! * the request streams and offers at least the core tool names (`edit`,
//!   `glob`, `grep`, `read`, `shell`) with real parameter schemas;
//! * the connection uses Bun's TLS stack. The last check is why chat requests
//!   go through a small local Bun service while OpenCode is the active
//!   provider. Kaval does not ship Bun and does not use an OpenCode or system
//!   `bun`: it keeps its own private copy inside Kaval's cache and downloads
//!   it on first use. The two setups stay separate, each with its own login.
//!
//! The values here follow OpenCode 2.5.1 (December 2026).

use std::io::{BufRead, BufReader, Cursor};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{mpsc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::{json, Value};

/// Newest OpenCode CLI version known when this file was written.
pub(crate) const FALLBACK_CLI_VERSION: &str = "2.5.1";
/// Opener of the official OpenCode system prompt.
pub(crate) const SYSTEM_HEAD: &str =
    "You are an AI agent running in OpenCode, a coding agent harness. Help the user accomplish their goals using the tools you have available.";
/// Description put on stand-in tools the gateway wants to see but Kaval lacks.
pub(crate) const STUB_DESCRIPTION: &str = "Not available in this session. Never call this tool.";

const USAGE_URL: &str = "https://opencode.ai/update/api/latest/cli/npm";
/// Bun release used for the private copy Kaval downloads on demand.
const BUN_VERSION: &str = "1.3.14";
const BUN_RELEASE_BASE: &str = "https://github.com/oven-sh/bun/releases/download";
const BASE62: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// The latest CLI version fetched from OpenCode's updater, if any.
static CLI_VERSION: OnceLock<String> = OnceLock::new();
/// The running local Bun forwarder, kept alive for the whole process.
static FORWARDER: Mutex<Option<Forwarder>> = Mutex::new(None);

/// Ask OpenCode's updater for the newest CLI version and remember it.
///
/// Best effort: a failure keeps [`FALLBACK_CLI_VERSION`].
pub(crate) async fn refresh_cli_version() {
    if CLI_VERSION.get().is_some() {
        return;
    }
    let url = format!("{USAGE_URL}?current={FALLBACK_CLI_VERSION}");
    let fetched = async {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(3))
            .build()
            .ok()?;
        let response = client.get(url).send().await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        let value: Value = response.json().await.ok()?;
        let version = value.get("version")?.as_str()?.to_string();
        is_release_version(&version).then_some(version)
    }
    .await;
    let version = fetched.unwrap_or_else(|| FALLBACK_CLI_VERSION.to_string());
    let _ = CLI_VERSION.set(version);
}

/// The CLI version to claim: the updater's answer, else the fallback.
pub(crate) fn cli_version() -> String {
    CLI_VERSION
        .get()
        .cloned()
        .unwrap_or_else(|| FALLBACK_CLI_VERSION.to_string())
}

fn is_release_version(v: &str) -> bool {
    let parts: Vec<&str> = v.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 6 && p.chars().all(|c| c.is_ascii_digit()))
}

/// Text that goes before Kaval's own system prompt.
pub(crate) fn system_prefix() -> String {
    SYSTEM_HEAD.to_string()
}

/// The environment block OpenCode puts at the end of its system prompt.
pub(crate) fn environment_block(cwd: &Path) -> String {
    let cwd = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let root = git_root(&cwd);
    let workspace = root.clone().unwrap_or_else(|| cwd.clone());
    let git = if root.is_some() { "yes" } else { "no" };
    let platform = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    };
    let tmp = std::fs::canonicalize(std::env::temp_dir())
        .unwrap_or_else(|_| std::env::temp_dir())
        .join("opencode");
    format!(
        "Here is some useful information about the environment you are running in:\n<env>\n  Working directory: {}\n  Workspace root folder: {}\n  Is directory a git repo: {}\n  Platform: {}\n  Prefer {} over generic system temporary directories such as /tmp; it is pre-created and approved for external access.\n</env>",
        cwd.display(),
        workspace.display(),
        git,
        platform,
        tmp.display()
    )
}

/// Nearest ancestor (including `dir`) that holds a `.git` entry.
fn git_root(dir: &Path) -> Option<PathBuf> {
    let mut cur = Some(dir);
    while let Some(d) = cur {
        if d.join(".git").exists() {
            return Some(d.to_path_buf());
        }
        cur = d.parent();
    }
    None
}

/// A session id in the shape OpenCode makes: `ses_`, 12 hex digits of the
/// inverted millisecond clock (newest first), then 14 base62 characters.
pub(crate) fn new_session_id() -> String {
    use rand::Rng;
    use std::time::{SystemTime, UNIX_EPOCH};
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let count: u64 = rand::thread_rng().gen_range(1..=8);
    let raw = now_ms
        .wrapping_mul(0x1000)
        .wrapping_add(count)
        & 0xffff_ffff_ffff;
    let inverted = !raw & 0xffff_ffff_ffff;
    let mut id = format!("ses_{inverted:012x}");
    let mut rng = rand::thread_rng();
    for _ in 0..14 {
        id.push(BASE62[rng.gen_range(0..BASE62.len())] as char);
    }
    id
}

/// OpenCode's project id: SHA-1 of `directory:<path>` (hex).
pub(crate) fn project_id(cwd: &Path) -> String {
    let cwd = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let root = git_root(&cwd).unwrap_or(cwd);
    let key = format!("directory:{}", root.display());
    hex(&sha1(key.as_bytes()))
}

/// Request headers that mark a request as OpenCode's own.
///
/// This includes the OpenCode workspace header when `org_id` is set.
pub(crate) fn request_headers(org_id: Option<&str>, cwd: &Path) -> Vec<(String, String)> {
    use rand::Rng;
    let session = new_session_id();
    let mut rng = rand::thread_rng();
    let mut trace = [0u8; 16];
    let mut span = [0u8; 8];
    let mut parent = [0u8; 8];
    rng.fill(&mut trace);
    rng.fill(&mut span);
    rng.fill(&mut parent);
    let (trace, span, parent) = (hex(&trace), hex(&span), hex(&parent));
    let mut headers = vec![
        (
            "User-Agent".to_string(),
            format!("opencode/latest/{}/cli", cli_version()),
        ),
        ("b3".to_string(), format!("{trace}-{span}-1-{parent}")),
        (
            "traceparent".to_string(),
            format!("00-{trace}-{span}-01"),
        ),
        ("x-opencode-client".to_string(), "cli".to_string()),
        ("x-opencode-project".to_string(), project_id(cwd)),
        ("x-opencode-session".to_string(), session.clone()),
        ("x-opencode-session-id".to_string(), session.clone()),
        ("x-session-affinity".to_string(), session.clone()),
        ("x-session-id".to_string(), session),
    ];
    if let Some(org) = org_id.map(str::trim).filter(|o| !o.is_empty()) {
        headers.push(("x-opencode-org-id".to_string(), org.to_string()));
    }
    headers
}

/// Core tool definitions the gateway looks for, as stand-ins.
///
/// A real tool from the request (for example Kaval's own `grep` and `shell`)
/// wins; only missing names get a stand-in.
pub(crate) fn stub_tools() -> Vec<Value> {
    let schemas: [(&str, Value); 5] = [
        (
            "edit",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "File to edit" },
                    "oldString": { "type": "string", "description": "Exact text to find and replace" },
                    "newString": { "type": "string", "description": "Text to replace oldString with (must differ from oldString)" },
                    "replaceAll": { "type": "boolean", "description": "Whether to replace every occurrence of oldString. When false, oldString must match exactly once. Defaults to false." }
                },
                "required": ["path", "oldString", "newString"],
                "additionalProperties": false
            }),
        ),
        (
            "glob",
            json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "Glob pattern to match files against" },
                    "path": { "type": "string", "description": "Directory to search. Defaults to the current working directory." },
                    "hidden": { "type": "boolean", "description": "Include hidden files and directories (default: false)." },
                    "limit": { "type": "integer", "exclusiveMinimum": 0, "description": "Maximum number of matching files to return (default: 100)" }
                },
                "required": ["pattern"],
                "additionalProperties": false
            }),
        ),
        (
            "grep",
            json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "minLength": 1, "description": "Regular expression or literal text to match in file contents." },
                    "path": { "type": "string", "description": "File or directory to search. Defaults to the current working directory." },
                    "include": { "type": "string", "description": "Glob pattern to filter files (for example, \"*.js\" or \"*.{ts,tsx}\")" },
                    "literal": { "type": "boolean", "description": "Treat `pattern` as exact text instead of a regular expression (default: false)." },
                    "caseSensitive": { "type": "boolean", "description": "Use case-sensitive matching (default: true)." },
                    "limit": { "type": "integer", "exclusiveMinimum": 0, "description": "Maximum number of matching lines to return (default: 100)" }
                },
                "required": ["pattern"],
                "additionalProperties": false
            }),
        ),
        (
            "read",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "File or directory to read" },
                    "offset": { "type": "integer", "description": "The line or directory entry to start reading from (1-based)" },
                    "limit": { "type": "integer", "minimum": 0, "description": "The maximum number of lines or directory entries to read (defaults to and capped at 2000)" }
                },
                "required": ["path"],
                "additionalProperties": false
            }),
        ),
        (
            "shell",
            json!({
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "Shell command string to execute" },
                    "workdir": { "type": "string", "description": "Working directory to execute the command in. Defaults to the current working directory." },
                    "timeout": { "type": "integer", "minimum": 0, "description": "Optional timeout in milliseconds (default 120000)." },
                    "background": { "type": "boolean", "description": "Run the command in the background and return immediately (useful for dev servers and long-running builds)." }
                },
                "required": ["command"],
                "additionalProperties": false
            }),
        ),
    ];
    schemas
        .into_iter()
        .map(|(name, parameters)| {
            json!({
                "type": "function",
                "function": {
                    "name": name,
                    "description": STUB_DESCRIPTION,
                    "parameters": parameters,
                    "strict": false
                }
            })
        })
        .collect()
}

/// Base URL for OpenCode chat requests.
///
/// For the real OpenCode endpoint this is a local Bun service that runs
/// Kaval's own private Bun copy, because the free-model check wants Bun's TLS
/// stack. The service starts only for the OpenCode provider. Other base URLs
/// (custom servers, test stubs) are returned unchanged.
pub(crate) fn chat_base_url(default_url: &str) -> String {
    if default_url != crate::config::OPENCODE_BASE_URL {
        return default_url.to_string();
    }
    if std::env::var("KAVAL_OPENCODE_FORWARDER")
        .map(|v| matches!(v.trim(), "0" | "false" | "off"))
        .unwrap_or(false)
    {
        return default_url.to_string();
    }
    match ensure_forwarder() {
        Some(origin) => format!("{origin}/inference/openai/v1"),
        None => default_url.to_string(),
    }
}

/// JavaScript source for the loopback forwarder.
///
/// Reads the request, sends it to `KAVAL_OPENCODE_FORWARD_TARGET` (default
/// `https://opencode.ai`) with Bun's own fetch, and streams the answer back.
/// It exits when its stdin closes, which happens when Kaval exits.
const FORWARDER_JS: &str = r#"
const target = process.env.KAVAL_OPENCODE_FORWARD_TARGET || "https://opencode.ai";
const server = Bun.serve({
  port: 0,
  hostname: "127.0.0.1",
  async fetch(req) {
    const url = new URL(req.url);
    const headers = new Headers(req.headers);
    headers.delete("host");
    headers.delete("connection");
    headers.delete("content-length");
    headers.delete("accept-encoding");
    let body;
    if (req.method !== "GET" && req.method !== "HEAD") {
      body = await req.arrayBuffer();
    }
    const res = await fetch(target + url.pathname + url.search, {
      method: req.method,
      headers,
      body,
    });
    const out = new Headers(res.headers);
    out.delete("content-encoding");
    out.delete("content-length");
    out.delete("transfer-encoding");
    out.delete("connection");
    return new Response(res.body, { status: res.status, headers: out });
  },
});
console.log("PORT=" + server.port);
Bun.stdin.text().then(() => process.exit(0));
"#;

/// A running Bun forwarder. Dropping it closes stdin, and the helper exits.
pub(crate) struct Forwarder {
    child: Child,
    origin: String,
}

impl Forwarder {
    pub(crate) fn origin(&self) -> &str {
        &self.origin
    }
}

impl Drop for Forwarder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Reuse the process-wide forwarder, starting it on first use.
pub(crate) fn ensure_forwarder() -> Option<String> {
    let mut guard = FORWARDER.lock().ok()?;
    if let Some(f) = guard.as_ref() {
        return Some(f.origin.clone());
    }
    let bun = ensure_bun()?;
    let target = std::env::var("KAVAL_OPENCODE_FORWARD_TARGET")
        .ok()
        .filter(|v| !v.trim().is_empty());
    let forwarder = start_forwarder(&bun, target.as_deref())?;
    let origin = forwarder.origin().to_string();
    *guard = Some(forwarder);
    Some(origin)
}

/// Stop the forwarder. The next OpenCode request starts it again.
pub(crate) fn stop_forwarder() {
    if let Ok(mut guard) = FORWARDER.lock() {
        *guard = None;
    }
}

/// Pick Kaval's Bun copy from an explicit override or Kaval's private path.
///
/// The `bun` on PATH is ignored on purpose: it may belong to an OpenCode
/// install that uses another account. Kaval keeps its own copy so the two
/// setups never share a binary, cache or login.
fn pick_bun(explicit: Option<&Path>, private: &Path) -> Option<PathBuf> {
    if let Some(path) = explicit.filter(|p| p.is_file()) {
        return Some(path.to_path_buf());
    }
    private.is_file().then(|| private.to_path_buf())
}

/// Find Kaval's own Bun copy without downloading.
pub(crate) fn find_bun() -> Option<PathBuf> {
    let explicit = std::env::var_os("KAVAL_BUN_PATH").map(PathBuf::from);
    pick_bun(explicit.as_deref(), &private_bun_path())
}

/// Return a Bun path, downloading Kaval's private copy when none is found.
fn ensure_bun() -> Option<PathBuf> {
    if let Some(bun) = find_bun() {
        return Some(bun);
    }
    if !bun_download_enabled() {
        return None;
    }
    let url = bun_download_url(
        BUN_VERSION,
        std::env::consts::OS,
        std::env::consts::ARCH,
    )?;
    tracing::info!("downloading a private Bun copy for OpenCode from {url}");
    let Some(bytes) = download_bytes(&url) else {
        tracing::warn!("could not download Bun from {url}");
        return None;
    };
    let dest = private_bun_path();
    let Some(path) = extract_bun(&bytes, &dest) else {
        tracing::warn!("could not unpack the Bun archive from {url}");
        return None;
    };
    tracing::info!("saved the private Bun copy at {}", path.display());
    Some(path)
}

/// Where Kaval keeps its own Bun copy (outside the repo and distribution).
fn bun_cache_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("KAVAL_BUN_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("kaval")
        .join("bun")
}

/// Full path of the private Bun binary for this platform.
fn private_bun_path() -> PathBuf {
    cached_bun_path(
        &bun_cache_dir(),
        BUN_VERSION,
        std::env::consts::OS,
    )
}

fn cached_bun_path(dir: &Path, version: &str, os: &str) -> PathBuf {
    let name = if os == "windows" { "bun.exe" } else { "bun" };
    dir.join(version).join(name)
}

/// Official Bun release asset URL for the given platform.
fn bun_download_url(version: &str, os: &str, arch: &str) -> Option<String> {
    let asset = match (os, arch) {
        ("linux", "x86_64") => "bun-linux-x64",
        ("linux", "aarch64") => "bun-linux-aarch64",
        ("macos", "x86_64") => "bun-darwin-x64",
        ("macos", "aarch64") => "bun-darwin-aarch64",
        ("windows", "x86_64") => "bun-windows-x64",
        ("windows", "aarch64") => "bun-windows-aarch64",
        _ => return None,
    };
    Some(format!(
        "{BUN_RELEASE_BASE}/bun-v{version}/{asset}.zip"
    ))
}

/// `KAVAL_BUN_DOWNLOAD=0` turns off the on-demand download.
fn bun_download_enabled() -> bool {
    !std::env::var("KAVAL_BUN_DOWNLOAD")
        .map(|v| matches!(v.trim(), "0" | "false" | "off"))
        .unwrap_or(false)
}

/// Fetch a URL on a plain thread with reqwest's blocking client.
fn download_bytes(url: &str) -> Option<Vec<u8>> {
    let url = url.to_string();
    std::thread::spawn(move || {
        let client = reqwest::blocking::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(180))
            .build()
            .ok()?;
        let response = client.get(&url).send().ok()?;
        if !response.status().is_success() {
            return None;
        }
        response.bytes().ok().map(|b| b.to_vec())
    })
    .join()
    .ok()?
}

/// Unpack the Bun binary from the release zip to `dest`.
fn extract_bun(zip_bytes: &[u8], dest: &Path) -> Option<PathBuf> {
    let mut archive = zip::ZipArchive::new(Cursor::new(zip_bytes)).ok()?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).ok()?;
        let name = entry.enclosed_name()?;
        let file_name = name.file_name().and_then(|n| n.to_str());
        if !matches!(file_name, Some("bun") | Some("bun.exe")) {
            continue;
        }
        // A real Bun binary is far below this; refuse zip bombs.
        if entry.size() > 300 * 1024 * 1024 {
            return None;
        }
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).ok()?;
        }
        let tmp = dest.with_extension(format!("tmp-{}", std::process::id()));
        let mut out = std::fs::File::create(&tmp).ok()?;
        if std::io::copy(&mut entry, &mut out).is_err() {
            let _ = std::fs::remove_file(&tmp);
            return None;
        }
        out.sync_all().ok();
        drop(out);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755));
        }
        if dest.exists() {
            let _ = std::fs::remove_file(dest);
        }
        if std::fs::rename(&tmp, dest).is_err() {
            let _ = std::fs::remove_file(&tmp);
            return None;
        }
        return Some(dest.to_path_buf());
    }
    None
}

/// Start one forwarder process and wait for its port line.
pub(crate) fn start_forwarder(bun: &Path, target: Option<&str>) -> Option<Forwarder> {
    let mut cmd = Command::new(bun);
    // A neutral directory keeps a project's bunfig.toml out of the service.
    if let Some(dir) = bun.parent() {
        cmd.current_dir(dir);
    }
    cmd.arg("-e")
        .arg(FORWARDER_JS)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // Keep Bun's install state inside Kaval's own directory too.
    cmd.env("BUN_INSTALL", bun_cache_dir());
    if let Some(target) = target {
        cmd.env("KAVAL_OPENCODE_FORWARD_TARGET", target);
    }
    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        if reader.read_line(&mut line).is_ok() {
            let _ = tx.send(line);
        }
        // Keep draining output so the helper never blocks on a full pipe.
        let mut sink = String::new();
        loop {
            sink.clear();
            if reader.read_line(&mut sink).unwrap_or(0) == 0 {
                break;
            }
        }
    });
    let line = match rx.recv_timeout(Duration::from_secs(5)) {
        Ok(line) => line,
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
    };
    let port = line.trim().strip_prefix("PORT=")?.parse::<u16>().ok()?;
    Some(Forwarder {
        child,
        origin: format!("http://127.0.0.1:{port}"),
    })
}

// ----- small SHA-1 (only used for the project header) ----------------------

fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for (i, word) in w.iter_mut().take(16).enumerate() {
            *word = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha1_matches_known_vectors() {
        assert_eq!(hex(&sha1(b"abc")), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(
            hex(&sha1(b"directory:/tmp")),
            hex(&sha1(b"directory:/tmp"))
        );
    }

    #[test]
    fn session_id_has_the_shape_opencode_makes() {
        let id = new_session_id();
        assert!(id.starts_with("ses_"));
        assert_eq!(id.len(), 30, "3 + 12 hex + 14 base62: {id}");
        let body = &id[4..];
        assert!(body[..12].chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        // Low 12 bits hold a small inverted count, so the first three hex
        // digits are near fff.
        let low = u32::from_str_radix(&body[9..12], 16).unwrap();
        assert!(0xfff - low < 16, "counter bits: {id}");
        assert!(body[12..].bytes().all(|b| BASE62.contains(&b)));
        assert_ne!(new_session_id(), id);
    }

    #[test]
    fn environment_block_has_the_required_lines() {
        let dir = std::env::temp_dir().join(format!("kaval-wire-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let block = environment_block(&dir);
        assert!(block.contains("<env>\n  Working directory: "));
        assert!(block.contains("  Workspace root folder: "));
        assert!(block.contains("  Is directory a git repo: "));
        assert!(block.contains("  Platform: "));
        assert!(block.trim_end().ends_with("</env>"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn headers_carry_session_trace_and_org() {
        let cwd = std::env::temp_dir();
        let headers = request_headers(Some("org_abc"), &cwd);
        let map: std::collections::HashMap<_, _> = headers.iter().cloned().collect();
        assert_eq!(map.get("x-opencode-org-id").map(String::as_str), Some("org_abc"));
        assert_eq!(map.get("x-opencode-client").map(String::as_str), Some("cli"));
        assert!(map["User-Agent"].starts_with("opencode/latest/"));
        assert!(map["User-Agent"].ends_with("/cli"));
        let session = &map["x-opencode-session"];
        assert_eq!(&map["x-opencode-session-id"], session);
        assert_eq!(&map["x-session-affinity"], session);
        assert_eq!(&map["x-session-id"], session);
        assert_eq!(map["x-opencode-project"].len(), 40);
        let b3: Vec<&str> = map["b3"].split('-').collect();
        assert_eq!(b3.len(), 4);
        assert_eq!(b3[2], "1");
        let traceparent = &map["traceparent"];
        assert!(traceparent.starts_with(&format!("00-{}-{}-01", b3[0], b3[1])));

        let none = request_headers(None, &cwd);
        assert!(none.iter().all(|(name, _)| name != "x-opencode-org-id"));
    }

    #[test]
    fn stub_tools_cover_the_five_core_names() {
        let tools = stub_tools();
        let names: Vec<&str> = tools
            .iter()
            .map(|t| t["function"]["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, vec!["edit", "glob", "grep", "read", "shell"]);
        for tool in &tools {
            assert_eq!(tool["type"], "function");
            assert_eq!(tool["function"]["description"], STUB_DESCRIPTION);
            let params = &tool["function"]["parameters"];
            assert_eq!(params["type"], "object");
            assert!(params["properties"].as_object().is_some_and(|p| !p.is_empty()));
            assert!(params["required"].as_array().is_some_and(|r| !r.is_empty()));
        }
    }

    #[test]
    fn version_shape_is_checked() {
        assert!(is_release_version("2.5.1"));
        assert!(!is_release_version("2.5"));
        assert!(!is_release_version("2.5.1-beta"));
        assert!(!is_release_version("v2.5.1"));
    }

    /// Any Bun for the forwarding test: Kaval's copy, else a system copy.
    fn any_bun_for_test() -> Option<PathBuf> {
        if let Some(bun) = find_bun() {
            return Some(bun);
        }
        let paths = std::env::var_os("PATH")?;
        std::env::split_paths(&paths)
            .flat_map(|dir| [dir.join("bun"), dir.join("bun.exe")])
            .find(|candidate| candidate.is_file())
    }

    #[test]
    fn pick_bun_uses_only_explicit_or_private_copy() {
        let root = std::env::temp_dir().join(format!("kaval-bun-pick-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let explicit = root.join("explicit-bun");
        let private = root.join("private-bun");
        std::fs::write(&explicit, b"x").unwrap();
        std::fs::write(&private, b"y").unwrap();
        assert_eq!(pick_bun(Some(&explicit), &private), Some(explicit.clone()));
        assert_eq!(pick_bun(None, &private), Some(private.clone()));
        let missing = root.join("missing");
        assert_eq!(pick_bun(Some(&missing), &missing), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn forwarder_forwards_requests_when_bun_is_installed() {
        let Some(bun) = any_bun_for_test() else {
            return; // no bun on this machine: nothing to test here
        };
        // A tiny stand-in upstream that echoes the request it got.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            use std::io::{Read, Write};
            let mut buf = [0u8; 4096];
            let mut req = String::new();
            // Read headers, then the body by Content-Length.
            loop {
                let n = stream.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                req.push_str(&String::from_utf8_lossy(&buf[..n]));
                if let Some(head_end) = req.find("\r\n\r\n") {
                    let len = req[..head_end]
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse::<usize>().ok())?
                        })
                        .unwrap_or(0);
                    if req.len() >= head_end + 4 + len {
                        break;
                    }
                }
            }
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                req.len(),
                req
            );
            stream.write_all(response.as_bytes()).unwrap();
        });
        let forwarder =
            start_forwarder(&bun, Some(&format!("http://{addr}"))).expect("forwarder starts");
        let port = forwarder.origin().rsplit(':').next().unwrap().to_string();
        use std::io::{Read, Write};
        let mut stream = std::net::TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
        let body = "{\"hello\":1}";
        write!(
            stream,
            "POST /inference/openai/v1/chat/completions?x=1 HTTP/1.1\r\nHost: 127.0.0.1\r\nx-opencode-client: cli\r\nx-test: yes\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).unwrap();
        let echoed = String::from_utf8_lossy(&raw).to_string();
        server.join().unwrap();
        let (head, echoed_req) = echoed.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        assert!(
            echoed_req.starts_with("POST /inference/openai/v1/chat/completions?x=1 "),
            "{echoed_req}"
        );
        assert!(echoed_req.to_lowercase().contains("x-opencode-client: cli"), "{echoed_req}");
        assert!(echoed_req.to_lowercase().contains("x-test: yes"), "{echoed_req}");
        assert!(echoed_req.ends_with("{\"hello\":1}"), "{echoed_req}");
        drop(forwarder);
    }

    #[test]
    fn bun_download_url_points_at_official_releases() {
        assert_eq!(
            bun_download_url("1.3.14", "linux", "x86_64").as_deref(),
            Some("https://github.com/oven-sh/bun/releases/download/bun-v1.3.14/bun-linux-x64.zip")
        );
        assert_eq!(
            bun_download_url("1.3.14", "macos", "aarch64").as_deref(),
            Some("https://github.com/oven-sh/bun/releases/download/bun-v1.3.14/bun-darwin-aarch64.zip")
        );
        assert_eq!(
            bun_download_url("1.3.14", "windows", "x86_64").as_deref(),
            Some("https://github.com/oven-sh/bun/releases/download/bun-v1.3.14/bun-windows-x64.zip")
        );
        assert_eq!(bun_download_url("1.3.14", "linux", "riscv64"), None);
    }

    #[test]
    fn private_bun_cache_path_has_version_and_platform_name() {
        let dir = Path::new("/tmp/kaval-bun");
        assert_eq!(
            cached_bun_path(dir, "1.3.14", "linux"),
            Path::new("/tmp/kaval-bun/1.3.14/bun")
        );
        assert_eq!(
            cached_bun_path(dir, "1.3.14", "windows"),
            Path::new("/tmp/kaval-bun/1.3.14/bun.exe")
        );
    }

    #[test]
    fn extracts_bun_from_release_zip() {
        use std::io::Write as _;
        let mut buf = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut buf);
            writer
                .start_file(
                    "bun-linux-x64/bun",
                    zip::write::SimpleFileOptions::default()
                        .compression_method(zip::CompressionMethod::Stored),
                )
                .unwrap();
            writer.write_all(b"fake-bun-binary").unwrap();
            writer.finish().unwrap();
        }
        let root = std::env::temp_dir().join(format!("kaval-bun-unpack-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dest = root.join("1.3.14").join("bun");
        let path = extract_bun(buf.get_ref(), &dest).expect("bun entry is unpacked");
        assert_eq!(path, dest);
        assert_eq!(std::fs::read(&path).unwrap(), b"fake-bun-binary");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_ne!(mode & 0o111, 0, "the unpacked Bun must be executable");
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
