//! Credentials: access tokens (`gast_…`), login sessions (`gass_…`) and Gmail login codes.
//!
//! Secrets are never stored: access tokens are kept as SHA-256 in Script Properties, login sessions and
//! codes as SHA-256 keys / values in the script cache (CacheService), which also expires them.

use serde::{Deserialize, Serialize};

use crate::acl::{Acl, TokenRecord};
use crate::host::{constant_time_eq, random_below, random_hex, sha256_hex};
use gas_git_storage::wit::gas::cache_service::gas_cache_service;

pub const ACCESS_TOKEN_PREFIX: &str = "gast_";
pub const LOGIN_SESSION_PREFIX: &str = "gass_";

/// Login codes expire after 10 minutes; a new one can be requested after 60 seconds.
const LOGIN_CODE_TTL_SECS: i32 = 600;
const LOGIN_CODE_RESEND_MS: i64 = 60_000;
/// Wrong codes allowed per code, and per address within the lockout window (6 hours).
const LOGIN_CODE_MAX_ATTEMPTS: u32 = 5;
const LOGIN_FAILURES_MAX: u32 = 10;
const LOGIN_LOCKOUT_SECS: i32 = 21_600;

const CACHE_SESSION_PREFIX: &str = "acl:sess:";
const CACHE_CODE_PREFIX: &str = "acl:code:";
const CACHE_FAIL_PREFIX: &str = "acl:fail:";

/// A newly issued access token. `token` is shown once and never stored.
#[derive(Serialize, Debug)]
pub struct IssuedToken {
    pub token: String,
    pub id: String,
    pub expires_at_ms: Option<i64>,
}

/// Issue an access token for `email` and store its digest.
pub fn issue_access_token(
    acl: &mut Acl,
    email: &str,
    label: &str,
    lifetime_days: Option<u32>,
    created_by: &str,
    now_ms: i64,
) -> Result<IssuedToken, String> {
    let id = random_hex(6);
    let token = format!("{ACCESS_TOKEN_PREFIX}{id}_{}", random_hex(24));
    let expires_at_ms = lifetime_days.map(|d| now_ms + i64::from(d) * 86_400_000);
    acl.save_token(TokenRecord {
        id: id.clone(),
        email: email.to_string(),
        label: label.trim().chars().take(80).collect(),
        sha256: sha256_hex(&token),
        created_at_ms: now_ms,
        expires_at_ms,
        created_by: created_by.to_string(),
    })?;
    Ok(IssuedToken {
        token,
        id,
        expires_at_ms,
    })
}

/// The id part of `gast_<id>_<secret>`.
pub fn access_token_id(token: &str) -> Option<&str> {
    let rest = token.strip_prefix(ACCESS_TOKEN_PREFIX)?;
    let (id, secret) = rest.split_once('_')?;
    let hex = |s: &str| s.chars().all(|c| c.is_ascii_hexdigit());
    (id.len() == 12 && secret.len() == 48 && hex(id) && hex(secret)).then_some(id)
}

/// Look up and verify an access token; returns its record.
pub fn verify_access_token<'a>(
    acl: &'a Acl,
    token: &str,
    now_ms: i64,
) -> Result<&'a TokenRecord, String> {
    let invalid = || "Invalid or revoked access token".to_string();
    let id = access_token_id(token).ok_or_else(invalid)?;
    let record = acl.tokens.get(id).ok_or_else(invalid)?;
    if !constant_time_eq(&record.sha256, &sha256_hex(token)) {
        return Err(invalid());
    }
    if record.is_expired(now_ms) {
        return Err(format!("Access token '{}' has expired", record.label));
    }
    Ok(record)
}

#[derive(Serialize, Deserialize)]
struct SessionEntry {
    email: String,
    expires_at_ms: i64,
    #[serde(default)]
    created_at_ms: i64,
}

/// A live login session: who, and when it started (for "revoke all credentials").
pub struct SessionInfo {
    pub email: String,
    pub created_at_ms: i64,
}

/// A newly started login session. `credential` is held by the browser only.
#[derive(Serialize, Debug)]
pub struct LoginSession {
    pub credential: String,
    pub email: String,
    pub expires_at_ms: i64,
}

fn session_cache_key(credential: &str) -> String {
    format!("{CACHE_SESSION_PREFIX}{}", sha256_hex(credential))
}

/// Start a login session for `email` lasting `hours` (1..=6).
pub fn start_login_session(email: &str, hours: u32, now_ms: i64) -> LoginSession {
    let hours = hours.clamp(1, 6);
    let credential = format!("{LOGIN_SESSION_PREFIX}{}", random_hex(32));
    let expires_at_ms = now_ms + i64::from(hours) * 3_600_000;
    let entry = SessionEntry {
        email: email.to_string(),
        expires_at_ms,
        created_at_ms: now_ms,
    };
    gas_cache_service::get_script_cache().put(
        &session_cache_key(&credential),
        &serde_json::to_string(&entry).unwrap_or_default(),
        Some((hours * 3600) as i32),
    );
    LoginSession {
        credential,
        email: email.to_string(),
        expires_at_ms,
    }
}

/// The email of a live login session.
pub fn login_session(credential: &str, now_ms: i64) -> Result<SessionInfo, String> {
    let expired = || "Login session has expired; sign in again".to_string();
    if credential.len() != LOGIN_SESSION_PREFIX.len() + 64 {
        return Err(expired());
    }
    let raw = gas_cache_service::get_script_cache()
        .get(&session_cache_key(credential))
        .ok_or_else(expired)?;
    let entry: SessionEntry = serde_json::from_str(&raw).map_err(|_| expired())?;
    if entry.expires_at_ms <= now_ms {
        return Err(expired());
    }
    Ok(SessionInfo {
        email: entry.email,
        created_at_ms: entry.created_at_ms,
    })
}

pub fn end_login_session(credential: &str) {
    if credential.starts_with(LOGIN_SESSION_PREFIX) {
        gas_cache_service::get_script_cache().remove(&session_cache_key(credential));
    }
}

#[derive(Serialize, Deserialize)]
struct CodeEntry {
    sha256: String,
    attempts: u32,
    sent_at_ms: i64,
}

fn code_digest(email: &str, code: &str) -> String {
    sha256_hex(&format!("login-code:{email}:{code}"))
}

fn failures(email_key: &str) -> u32 {
    gas_cache_service::get_script_cache()
        .get(&format!("{CACHE_FAIL_PREFIX}{email_key}"))
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

/// Create a 6-digit login code for `email`. `Ok(None)` when one was sent less than a minute ago or the
/// address is locked out after too many wrong codes (the caller answers the same way in every case).
pub fn create_login_code(email: &str, now_ms: i64) -> Option<String> {
    let cache = gas_cache_service::get_script_cache();
    let email_key = sha256_hex(email);
    if failures(&email_key) >= LOGIN_FAILURES_MAX {
        return None;
    }
    let key = format!("{CACHE_CODE_PREFIX}{email_key}");
    if let Some(prev) = cache
        .get(&key)
        .and_then(|v| serde_json::from_str::<CodeEntry>(&v).ok())
        && now_ms - prev.sent_at_ms < LOGIN_CODE_RESEND_MS
    {
        return None;
    }
    let code = format!("{:06}", random_below(1_000_000));
    let entry = CodeEntry {
        sha256: code_digest(email, &code),
        attempts: 0,
        sent_at_ms: now_ms,
    };
    cache.put(
        &key,
        &serde_json::to_string(&entry).unwrap_or_default(),
        Some(LOGIN_CODE_TTL_SECS),
    );
    Some(code)
}

/// Check a login code; a code is single-use and dies after [`LOGIN_CODE_MAX_ATTEMPTS`] wrong tries.
pub fn check_login_code(email: &str, code: &str, now_ms: i64) -> Result<(), String> {
    let invalid = || "The code is wrong or has expired. Request a new code.".to_string();
    let cache = gas_cache_service::get_script_cache();
    let email_key = sha256_hex(email);
    let fail_key = format!("{CACHE_FAIL_PREFIX}{email_key}");
    let failed = failures(&email_key);
    if failed >= LOGIN_FAILURES_MAX {
        return Err("Too many wrong codes. Try again later.".to_string());
    }
    let key = format!("{CACHE_CODE_PREFIX}{email_key}");
    let mut entry: CodeEntry = cache
        .get(&key)
        .and_then(|v| serde_json::from_str(&v).ok())
        .ok_or_else(invalid)?;
    let code = code.trim();
    if code.len() == 6
        && code.chars().all(|c| c.is_ascii_digit())
        && constant_time_eq(&entry.sha256, &code_digest(email, code))
    {
        cache.remove(&key);
        return Ok(());
    }
    cache.put(
        &fail_key,
        &(failed + 1).to_string(),
        Some(LOGIN_LOCKOUT_SECS),
    );
    entry.attempts += 1;
    if entry.attempts >= LOGIN_CODE_MAX_ATTEMPTS {
        cache.remove(&key);
    } else {
        let remaining = LOGIN_CODE_TTL_SECS as i64 - (now_ms - entry.sent_at_ms) / 1000;
        if remaining > 0 {
            cache.put(
                &key,
                &serde_json::to_string(&entry).unwrap_or_default(),
                Some(remaining as i32),
            );
        }
    }
    Err(invalid())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn access_token_id_requires_exact_shape() {
        let ok = format!("gast_{}_{}", "a".repeat(12), "0".repeat(48));
        assert_eq!(access_token_id(&ok), Some("aaaaaaaaaaaa"));
        for bad in [
            "gast_".to_string(),
            format!("gast_{}_{}", "a".repeat(11), "0".repeat(48)),
            format!("gast_{}_{}", "a".repeat(12), "0".repeat(47)),
            format!("gast_{}_{}", "g".repeat(12), "0".repeat(48)),
            format!("gass_{}_{}", "a".repeat(12), "0".repeat(48)),
            format!("gast_{}-{}", "a".repeat(12), "0".repeat(48)),
        ] {
            assert_eq!(access_token_id(&bad), None, "{bad}");
        }
    }
}
