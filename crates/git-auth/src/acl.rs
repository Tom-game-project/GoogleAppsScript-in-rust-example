//! Access control list persisted in Script Properties (one property per user / repository / token).
//!
//! | key                    | value                                  |
//! | :--------------------- | :------------------------------------- |
//! | `acl:user:<email>`     | [`UserRecord`] JSON                    |
//! | `acl:repo:<name>`      | [`RepoPolicy`] JSON                    |
//! | `acl:token:<id>`       | [`TokenRecord`] JSON (SHA-256 only)    |
//! | `acl:settings`         | [`Settings`] JSON                      |
//! | `acl:audit`            | [`AuditEntry`] JSON array (newest last) |
//!
//! Script Properties are only readable by the script's editors, and each request loads them with a single
//! `getProperties()` call. One property per record keeps every value far below the 9 KB per-value limit.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::policy::*;
use gas_git_storage::wit::gas::property::properties_service;

pub const KEY_USER_PREFIX: &str = "acl:user:";
pub const KEY_REPO_PREFIX: &str = "acl:repo:";
pub const KEY_TOKEN_PREFIX: &str = "acl:token:";
pub const KEY_SETTINGS: &str = "acl:settings";
pub const KEY_AUDIT: &str = "acl:audit";

/// Audit log entries kept (bounded so the property stays under the 9 KB value limit).
const AUDIT_MAX_ENTRIES: usize = 40;
const AUDIT_MAX_BYTES: usize = 8000;

/// An issued access token. Only the SHA-256 of the token is stored.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct TokenRecord {
    pub id: String,
    pub email: String,
    #[serde(default)]
    pub label: String,
    pub sha256: String,
    pub created_at_ms: i64,
    #[serde(default)]
    pub expires_at_ms: Option<i64>,
    #[serde(default)]
    pub created_by: String,
}

/// A token as shown to users and administrators (no digest).
#[derive(Serialize, Clone, Debug)]
pub struct TokenInfo {
    pub id: String,
    pub email: String,
    pub label: String,
    pub created_at_ms: i64,
    pub expires_at_ms: Option<i64>,
    pub created_by: String,
    pub expired: bool,
}

impl TokenRecord {
    pub fn is_expired(&self, now_ms: i64) -> bool {
        self.expires_at_ms.is_some_and(|t| t <= now_ms)
    }

    pub fn info(&self, now_ms: i64) -> TokenInfo {
        TokenInfo {
            id: self.id.clone(),
            email: self.email.clone(),
            label: self.label.clone(),
            created_at_ms: self.created_at_ms,
            expires_at_ms: self.expires_at_ms,
            created_by: self.created_by.clone(),
            expired: self.is_expired(now_ms),
        }
    }
}

/// One administrative or security-relevant event.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AuditEntry {
    pub at_ms: i64,
    pub actor: String,
    pub action: String,
    pub detail: String,
}

/// Snapshot of the access control list.
#[derive(Clone, Debug, Default)]
pub struct Acl {
    pub users: BTreeMap<String, UserRecord>,
    pub repos: BTreeMap<String, RepoPolicy>,
    pub tokens: BTreeMap<String, TokenRecord>,
    pub settings: Settings,
    pub audit: Vec<AuditEntry>,
}

fn props() -> gas_git_storage::wit::gas::property::properties::Properties {
    properties_service::get_script_properties()
}

impl Acl {
    /// Load the ACL with one `getProperties()` call.
    pub fn load() -> Self {
        Self::from_properties(props().get_properties())
    }

    /// Build the ACL from `(key, value)` pairs; malformed records are skipped (fail closed).
    pub fn from_properties(pairs: impl IntoIterator<Item = (String, String)>) -> Self {
        let mut acl = Acl::default();
        for (key, value) in pairs {
            if let Some(email) = key.strip_prefix(KEY_USER_PREFIX) {
                if let Ok(mut u) = serde_json::from_str::<UserRecord>(&value) {
                    u.email = email.to_string();
                    acl.users.insert(email.to_string(), u);
                }
            } else if let Some(repo) = key.strip_prefix(KEY_REPO_PREFIX) {
                if let Ok(p) = serde_json::from_str::<RepoPolicy>(&value) {
                    acl.repos.insert(repo.to_string(), p);
                }
            } else if let Some(id) = key.strip_prefix(KEY_TOKEN_PREFIX) {
                if let Ok(t) = serde_json::from_str::<TokenRecord>(&value)
                    && t.id == id
                {
                    acl.tokens.insert(id.to_string(), t);
                }
            } else if key == KEY_SETTINGS {
                if let Ok(s) = serde_json::from_str::<Settings>(&value) {
                    acl.settings = s.normalized();
                }
            } else if key == KEY_AUDIT
                && let Ok(a) = serde_json::from_str::<Vec<AuditEntry>>(&value)
            {
                acl.audit = a;
            }
        }
        acl
    }

    pub fn visibility(&self, repo: &str) -> Visibility {
        self.repos
            .get(repo)
            .map(|p| p.visibility)
            .unwrap_or_default()
    }

    pub fn save_user(&mut self, user: UserRecord) -> Result<(), String> {
        let json = serde_json::to_string(&user).map_err(|e| e.to_string())?;
        props().set_property(&format!("{KEY_USER_PREFIX}{}", user.email), &json);
        self.users.insert(user.email.clone(), user);
        Ok(())
    }

    /// Delete a user and every token issued to them.
    pub fn delete_user(&mut self, email: &str) {
        let p = props();
        p.delete_property(&format!("{KEY_USER_PREFIX}{email}"));
        self.users.remove(email);
        let ids: Vec<String> = self
            .tokens
            .values()
            .filter(|t| t.email == email)
            .map(|t| t.id.clone())
            .collect();
        for id in ids {
            p.delete_property(&format!("{KEY_TOKEN_PREFIX}{id}"));
            self.tokens.remove(&id);
        }
    }

    pub fn save_repo_policy(&mut self, repo: &str, policy: RepoPolicy) -> Result<(), String> {
        if policy.is_default() {
            // Private without protection rules is the default: drop the record instead of storing it.
            props().delete_property(&format!("{KEY_REPO_PREFIX}{repo}"));
            self.repos.remove(repo);
            return Ok(());
        }
        let json = serde_json::to_string(&policy).map_err(|e| e.to_string())?;
        props().set_property(&format!("{KEY_REPO_PREFIX}{repo}"), &json);
        self.repos.insert(repo.to_string(), policy);
        Ok(())
    }

    /// Forget a deleted repository: its visibility / branch protection and every user's grant on it, so a
    /// repository later created under the same name starts private with no grants. Returns the users changed.
    pub fn forget_repo(&mut self, repo: &str, now_ms: i64) -> Result<Vec<String>, String> {
        self.save_repo_policy(repo, RepoPolicy::default())?;
        let affected: Vec<UserRecord> = self
            .users
            .values()
            .filter(|u| u.repos.contains_key(repo))
            .cloned()
            .collect();
        let mut emails = Vec::new();
        for mut user in affected {
            user.repos.remove(repo);
            user.updated_at_ms = now_ms;
            emails.push(user.email.clone());
            self.save_user(user)?;
        }
        Ok(emails)
    }

    pub fn save_settings(&mut self, settings: Settings) -> Result<(), String> {
        let settings = settings.normalized();
        let json = serde_json::to_string(&settings).map_err(|e| e.to_string())?;
        props().set_property(KEY_SETTINGS, &json);
        self.settings = settings;
        Ok(())
    }

    pub fn save_token(&mut self, token: TokenRecord) -> Result<(), String> {
        let json = serde_json::to_string(&token).map_err(|e| e.to_string())?;
        props().set_property(&format!("{KEY_TOKEN_PREFIX}{}", token.id), &json);
        self.tokens.insert(token.id.clone(), token);
        Ok(())
    }

    pub fn delete_token(&mut self, id: &str) -> bool {
        if self.tokens.remove(id).is_none() {
            return false;
        }
        props().delete_property(&format!("{KEY_TOKEN_PREFIX}{id}"));
        true
    }

    /// Append an audit entry (best effort: oldest entries are dropped to stay within the property limit).
    pub fn audit(&mut self, at_ms: i64, actor: &str, action: &str, detail: &str) {
        self.audit.push(AuditEntry {
            at_ms,
            actor: actor.to_string(),
            action: action.to_string(),
            detail: detail.chars().take(300).collect(),
        });
        let json = trim_audit(&mut self.audit);
        props().set_property(KEY_AUDIT, &json);
    }
}

/// Drop the oldest entries until the log fits; returns its JSON.
fn trim_audit(audit: &mut Vec<AuditEntry>) -> String {
    if audit.len() > AUDIT_MAX_ENTRIES {
        let excess = audit.len() - AUDIT_MAX_ENTRIES;
        audit.drain(..excess);
    }
    loop {
        let json = serde_json::to_string(&*audit).unwrap_or_else(|_| "[]".to_string());
        if json.len() <= AUDIT_MAX_BYTES || audit.is_empty() {
            return json;
        }
        audit.remove(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_properties_reads_records_and_ignores_others() {
        let pairs = vec![
            ("GIT_DRIVE_FOLDER_ID".to_string(), "abc".to_string()),
            (
                "acl:user:a@gmail.com".to_string(),
                r#"{"email":"spoofed@x.com","repos":{"r":"read"}}"#.to_string(),
            ),
            (
                "acl:user:broken@gmail.com".to_string(),
                "{not json".to_string(),
            ),
            (
                "acl:repo:r".to_string(),
                r#"{"visibility":"public"}"#.to_string(),
            ),
            (
                "acl:token:t1".to_string(),
                r#"{"id":"t1","email":"a@gmail.com","sha256":"x","created_at_ms":1}"#.to_string(),
            ),
            (
                "acl:token:t2".to_string(),
                r#"{"id":"other","email":"a@gmail.com","sha256":"x","created_at_ms":1}"#
                    .to_string(),
            ),
            (
                "acl:settings".to_string(),
                r#"{"session_hours":0}"#.to_string(),
            ),
        ];
        let acl = Acl::from_properties(pairs);
        assert_eq!(acl.users.len(), 1);
        // The key, not the stored JSON, decides whose record it is.
        assert_eq!(acl.users["a@gmail.com"].email, "a@gmail.com");
        assert_eq!(acl.visibility("r"), Visibility::Public);
        assert_eq!(acl.visibility("missing"), Visibility::Private);
        assert_eq!(acl.tokens.keys().collect::<Vec<_>>(), vec!["t1"]);
        assert_eq!(acl.settings.session_hours, 1);
    }

    #[test]
    fn audit_log_is_bounded() {
        let mut log = Vec::new();
        for i in 0..100 {
            log.push(AuditEntry {
                at_ms: i,
                actor: "a@gmail.com".into(),
                action: "x".into(),
                detail: "y".repeat(250),
            });
        }
        let json = trim_audit(&mut log);
        assert!(json.len() <= AUDIT_MAX_BYTES);
        assert!(log.len() <= AUDIT_MAX_ENTRIES);
        assert_eq!(log.last().unwrap().at_ms, 99);
    }
}
