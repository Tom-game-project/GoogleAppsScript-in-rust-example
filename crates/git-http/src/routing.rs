//! URL routing, request envelopes and small HTML / URI helpers.


use serde::{Deserialize, Serialize};

use gas_git_storage::*;

use crate::args::GasDoGetEvent;

/// Escape a string for safe inclusion in HTML text or double/single-quoted attribute contexts.
pub fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// RFC 3986 percent-encode a single URL path segment so special characters (`?`, `#`, `%`, `/`, spaces, UTF-8)
/// never break link navigation.
pub fn encode_uri_segment(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for &b in segment.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char);
            }
            _ => {
                out.push_str(&format!("%{:02X}", b));
            }
        }
    }
    out
}

/// Percent-decode a URL path segment (`%XX` -> byte).
pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Format a Unix timestamp (seconds) as `YYYY-MM-DD HH:MM:SS UTC` for nginx autoindex listings.
pub fn format_utc_timestamp(ts: i64) -> String {
    if ts < 0 {
        return "1970-01-01 00:00:00 UTC".to_string();
    }
    let days = ts.div_euclid(86_400);
    let secs_of_day = ts.rem_euclid(86_400);
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };

    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC",
        year, m, d, hour, minute, second
    )
}

/// Parsed route from the incoming URL path (`/<project_name>.git/...`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitRoute {
    /// Root path (`/`) — renders the Gleam + Lustre Web UI dashboard.
    WebUiRoot,
    /// Repository root (`/<project_name>.git`) — renders the Web UI focused on `project_name`
    /// (or handles Git service if explicitly requested via query parameters).
    WebUiRepo { project_name: String },
    /// `GET /<project_name>.git/info/refs`
    InfoRefs { project_name: String },
    /// `POST /<project_name>.git/git-upload-pack`
    UploadPack { project_name: String },
    /// `POST /<project_name>.git/git-receive-pack`
    ReceivePack { project_name: String },
    /// Direct nginx-autoindex-style Commit / Directory / Raw-File Browser under `/<project_name>.git`:
    /// - `GET /<project_name>.git/<commit_hash>`
    /// - `GET /<project_name>.git/<commit_hash>/<dir_path>`
    /// - `GET /<project_name>.git/<commit_hash>/<file_path>`
    CommitBrowser {
        project_name: String,
        commit_ref: String,
        subpath: Vec<String>,
        trailing_slash: bool,
    },
}


/// Enforces `/<project_name>.git` as the base segment after `/exec/`; direct `/exec/<commit_hash>` is rejected.
pub fn parse_git_path(raw_path: &str) -> Result<GitRoute, String> {
    let without_query = raw_path.split('?').next().unwrap_or("");
    let trailing_slash = without_query.len() > 1 && without_query.ends_with('/');
    let segments: Vec<&str> = without_query
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();

    let slice: &[&str] = if segments.len() >= 4
        && segments[0] == "macros"
        && segments[1] == "s"
        && (segments[3] == "exec" || segments[3] == "dev")
    {
        &segments[4..]
    } else if !segments.is_empty() && (segments[0] == "exec" || segments[0] == "dev") {
        &segments[1..]
    } else {
        &segments[..]
    };

    match slice {
        [] => Ok(GitRoute::WebUiRoot),
        ["info", "refs"] | ["git-upload-pack"] | ["git-receive-pack"] => Err(
            "Missing repository name in URL path. Expected /<project_name>.git/info/refs, /<project_name>.git/git-upload-pack, or /<project_name>.git/git-receive-pack"
                .to_string(),
        ),
        [repo_seg, ..] if !repo_seg.ends_with(".git") => Err(format!(
            "Invalid URL path '/{}': path after /exec/ must start with /<project_name>.git (direct /exec/<commit_hash> is disabled)",
            slice.join("/")
        )),
        [repo_seg, "info", "refs"] => {
            let project_name = parse_project_segment(repo_seg)?;
            Ok(GitRoute::InfoRefs { project_name })
        }
        [repo_seg, "git-upload-pack"] => {
            let project_name = parse_project_segment(repo_seg)?;
            Ok(GitRoute::UploadPack { project_name })
        }
        [repo_seg, "git-receive-pack"] => {
            let project_name = parse_project_segment(repo_seg)?;
            Ok(GitRoute::ReceivePack { project_name })
        }
        [repo_seg] => {
            let project_name = parse_project_segment(repo_seg)?;
            Ok(GitRoute::WebUiRepo { project_name })
        }
        [repo_seg, commit_seg, rest @ ..] => {
            let project_name = parse_project_segment(repo_seg)?;
            Ok(GitRoute::CommitBrowser {
                project_name,
                commit_ref: percent_decode(commit_seg),
                subpath: rest.iter().map(|s| percent_decode(s)).collect(),
                trailing_slash,
            })
        }
    }
}

/// Combine GAS `e.pathInfo` and `git_path` query/envelope parameter into a single normalized request path.
pub fn extract_request_path(event: &GasDoGetEvent, envelope_git_path: Option<&str>) -> String {
    let git_path_param = envelope_git_path
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            event
                .parameter
                .get("git_path")
                .map(|s| s.as_str())
                .filter(|s| !s.trim().is_empty())
        });
    let raw_pi = event.path_info.as_deref().unwrap_or("");
    let raw_gp = git_path_param.unwrap_or("");
    let had_trailing_slash = (raw_gp.len() > 1 && raw_gp.ends_with('/'))
        || (raw_gp.is_empty() && !raw_pi.is_empty() && raw_pi.ends_with('/'));

    let path_info = event
        .path_info
        .as_deref()
        .map(|s| s.trim_matches('/'))
        .filter(|s| !s.is_empty());

    let mut combined = match (path_info, git_path_param) {
        (Some(pi), Some(gp)) => {
            let gp_trimmed = gp.trim_matches('/');
            if gp_trimmed.starts_with(pi) {
                format!("/{}", gp_trimmed)
            } else {
                format!("/{}/{}", pi, gp_trimmed)
            }
        }
        (None, Some(gp)) => format!("/{}", gp.trim_matches('/')),
        (Some(pi), None) => format!("/{}", pi),
        (None, None) => "/".to_string(),
    };
    if had_trailing_slash && combined != "/" && !combined.ends_with('/') {
        combined.push('/');
    }
    combined
}

/// JSON request payload sent by `git-remote-gas` or the Web UI to `doPost(e)`.
#[derive(Deserialize, Debug, Default)]
pub struct GasGitPostEnvelope {
    pub action: Option<String>,
    pub service: Option<String>,
    pub git_path: Option<String>,
    pub repo: Option<String>,
    pub project_name: Option<String>,
    pub commit_oid: Option<String>,
    pub description: Option<String>,
    pub encoding: Option<String>,
    pub body_base64: Option<String>,
    /// Access token (`gast_…`) or login session (`gass_…`) of the caller (see `gas_git_auth::Access`).
    pub access_token: Option<String>,
}

/// JSON response envelope returned when `format=json` is requested.
#[derive(Serialize, Debug)]
pub struct GasGitResponseEnvelope {
    pub ok: bool,
    pub status: u16,
    pub content_type: String,
    pub body_base64: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
