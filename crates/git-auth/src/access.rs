//! The caller of one request ([`Access`]) and the checks every service makes before acting.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::acl::Acl;
use crate::host::{google_session_email, now_ms, owner_email};
use crate::policy::*;
use crate::secrets::*;

/// Message for a repository the caller may not read. Deliberately the same as for a missing repository, so
/// private repositories cannot be discovered by probing names.
pub fn not_found_or_denied(repo: &str) -> String {
    format!(
        "Repository '{}.git' was not found, or you do not have access to it (sign in or pass an access token).",
        repo
    )
}

/// Identity, permissions and settings of the current caller.
pub struct Access {
    pub principal: Principal,
    pub channel: Channel,
    pub acl: Acl,
    owner: String,
    now_ms: i64,
    /// Why the presented credential was rejected (the caller then falls back to the Google session).
    credential_error: Option<String>,
}

/// What the Web UI needs to know about the caller (`whoami`, and `viewer` in the repository list).
#[derive(Serialize, Debug)]
pub struct Viewer {
    pub authenticated: bool,
    pub email: Option<String>,
    pub source: AuthSource,
    pub is_owner: bool,
    pub is_admin: bool,
    pub can_create_repos: bool,
    /// Repository -> permission, for the repositories in the response.
    pub permissions: BTreeMap<String, Permission>,
    pub login_code_enabled: bool,
    pub allow_user_tokens: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential_error: Option<String>,
}

impl Access {
    /// Identify the caller.
    ///
    /// 1. `credential` = access token (`gast_…`) or login session (`gass_…`): its user, who must still be
    ///    registered and enabled (or be the owner).
    /// 2. Otherwise — or when the credential is rejected — the Google session (`Session.getActiveUser()`).
    /// 3. Otherwise anonymous.
    pub fn resolve(credential: Option<&str>, channel: Channel) -> Self {
        let acl = Acl::load();
        let mut access = Access {
            principal: Principal::anonymous(),
            channel,
            acl,
            owner: owner_email(),
            now_ms: now_ms(),
            credential_error: None,
        };
        match credential.map(str::trim).filter(|c| !c.is_empty()) {
            Some(c) => match access.from_credential(c) {
                Ok(p) => access.principal = p,
                Err(e) => access.credential_error = Some(e),
            },
            None => {}
        }
        if access.principal.email.is_none()
            && let Some(email) = google_session_email()
        {
            access.principal = Principal {
                email: Some(email),
                source: AuthSource::Google,
                token_id: None,
            };
        }
        access
    }

    fn from_credential(&self, credential: &str) -> Result<Principal, String> {
        let (email, source, token_id) = if credential.starts_with(ACCESS_TOKEN_PREFIX) {
            let t = verify_access_token(&self.acl, credential, self.now_ms)?;
            (t.email.clone(), AuthSource::Token, Some(t.id.clone()))
        } else if credential.starts_with(LOGIN_SESSION_PREFIX) {
            let session = login_session(credential, self.now_ms)?;
            let revoked = self
                .acl
                .users
                .get(&session.email)
                .map(|u| u.sessions_revoked_at_ms)
                .unwrap_or(0);
            if session.created_at_ms <= revoked {
                return Err("Login session was revoked by an administrator; sign in again".into());
            }
            (session.email, AuthSource::Login, None)
        } else {
            return Err(
                "Unrecognized credential (expected an access token gast_… or a login session)"
                    .into(),
            );
        };
        let registered = self.acl.users.get(&email).is_some_and(|u| u.is_active());
        if email != self.owner && !registered {
            return Err(format!(
                "User '{}' is not registered or has been disabled",
                email
            ));
        }
        Ok(Principal {
            email: Some(email),
            source,
            token_id,
        })
    }

    pub fn now_ms(&self) -> i64 {
        self.now_ms
    }

    pub fn owner(&self) -> &str {
        &self.owner
    }

    pub fn email(&self) -> Option<&str> {
        self.principal.email.as_deref()
    }

    /// Email for audit entries.
    pub fn actor(&self) -> String {
        self.email().unwrap_or("anonymous").to_string()
    }

    pub fn credential_error(&self) -> Option<&str> {
        self.credential_error.as_deref()
    }

    pub fn is_owner(&self) -> bool {
        !self.owner.is_empty() && self.email() == Some(self.owner.as_str())
    }

    /// The caller's registered user record.
    pub fn user(&self) -> Option<&UserRecord> {
        self.email().and_then(|e| self.acl.users.get(e))
    }

    pub fn is_admin(&self) -> bool {
        is_admin(self.is_owner(), self.user())
    }

    pub fn permission(&self, repo: &str) -> Permission {
        repo_permission(
            self.is_owner(),
            self.user(),
            repo,
            self.acl.visibility(repo),
        )
    }

    pub fn can_read(&self, repo: &str) -> bool {
        self.permission(repo) >= Permission::Read
    }

    fn denied(&self, what: &str) -> String {
        match self.email() {
            Some(e) => format!(
                "Permission denied: {} ({}) may not {}.",
                e,
                self.source_label(),
                what
            ),
            None => format!(
                "Permission denied: sign in or pass an access token to {}.",
                what
            ),
        }
    }

    fn source_label(&self) -> &'static str {
        match self.principal.source {
            AuthSource::Anonymous => "anonymous",
            AuthSource::Google => "Google session",
            AuthSource::Token => "access token",
            AuthSource::Login => "login session",
        }
    }

    fn check_http_write(&self) -> Result<(), String> {
        if self.acl.settings.read_only {
            return Err(
                "The server is in read-only mode (set by an administrator): pushes, repository \
                        creation and forks are refused."
                    .to_string(),
            );
        }
        if http_write_needs_token(&self.acl.settings, self.channel, self.principal.source) {
            return Err(
                "This server requires an access token for pushes and repository creation over HTTP \
                 (set GAS_GIT_ACCESS_TOKEN or `git config gas.accessToken`)."
                    .to_string(),
            );
        }
        Ok(())
    }

    /// Read access (clone / fetch / browse / commit log).
    pub fn check_read(&self, repo: &str) -> Result<(), String> {
        if self.can_read(repo) {
            Ok(())
        } else {
            Err(not_found_or_denied(repo))
        }
    }

    /// Push access to the repository at all (`write`, or `fork` for the caller's fork namespace). Each pushed
    /// ref is then checked with [`Access::check_ref_update`].
    pub fn check_write(&self, repo: &str) -> Result<(), String> {
        let perm = self.permission(repo);
        if perm < Permission::Read {
            return Err(not_found_or_denied(repo));
        }
        if perm < Permission::Fork || self.email().is_none() {
            return Err(self.denied(&format!("push to '{}.git' (read-only access)", repo)));
        }
        self.check_http_write()
    }

    /// One pushed ref update: fork namespaces and branch protection ([`check_ref_update`]).
    pub fn check_ref_update(
        &self,
        repo: &str,
        ref_name: &str,
        change: RefChange,
    ) -> Result<(), String> {
        let rules = self
            .acl
            .repos
            .get(repo)
            .map(|p| p.protected_branches.as_slice())
            .unwrap_or(&[]);
        check_ref_update(self.permission(repo), self.email(), rules, ref_name, change)
    }

    /// Branch protection rules of a repository.
    pub fn branch_rules(&self, repo: &str) -> &[BranchRule] {
        self.acl
            .repos
            .get(repo)
            .map(|p| p.protected_branches.as_slice())
            .unwrap_or(&[])
    }

    /// Creating the caller's fork of `repo` (needs `fork` and a signed-in caller).
    pub fn check_fork(&self, repo: &str) -> Result<String, String> {
        let perm = self.permission(repo);
        if perm < Permission::Read {
            return Err(not_found_or_denied(repo));
        }
        let email = self
            .email()
            .ok_or_else(|| self.denied("fork repositories"))?;
        if perm < Permission::Fork {
            return Err(self.denied(&format!("fork '{}.git' (read-only access)", repo)));
        }
        self.check_http_write()?;
        Ok(email.to_string())
    }

    /// Repository creation.
    pub fn check_create(&self) -> Result<(), String> {
        if !can_create_repos(self.is_owner(), self.user()) {
            return Err(self.denied("create repositories"));
        }
        self.check_http_write()
    }

    /// Administration (access control).
    pub fn check_admin(&self) -> Result<(), String> {
        if self.is_admin() {
            Ok(())
        } else {
            Err(self.denied("manage access control"))
        }
    }

    /// The owner, identified by the Google session (commands run from the GAS editor). Tokens and login
    /// sessions are not enough: these commands bypass the access control list.
    pub fn check_owner_session(&self) -> Result<(), String> {
        if self.is_owner() && self.principal.source == AuthSource::Google {
            Ok(())
        } else {
            Err("Only the script owner can run this command (from the GAS editor).".to_string())
        }
    }

    /// Give the creator of a repository write access to it (administrators already have it).
    pub fn grant_creator(&mut self, repo: &str) -> Result<(), String> {
        if self.is_admin() {
            return Ok(());
        }
        let Some(mut user) = self.user().cloned() else {
            return Ok(());
        };
        user.repos.insert(repo.to_string(), Grant::Write);
        user.updated_at_ms = self.now_ms;
        self.acl.save_user(user)?;
        let (now, actor) = (self.now_ms, self.actor());
        self.acl.audit(
            now,
            &actor,
            "repo.create",
            &format!("{repo} (creator granted write)"),
        );
        Ok(())
    }

    /// Caller description for the Web UI, with permissions for `repos`.
    pub fn viewer<'a>(&self, repos: impl IntoIterator<Item = &'a str>) -> Viewer {
        Viewer {
            authenticated: self.email().is_some(),
            email: self.principal.email.clone(),
            source: self.principal.source,
            is_owner: self.is_owner(),
            is_admin: self.is_admin(),
            can_create_repos: can_create_repos(self.is_owner(), self.user()),
            permissions: repos
                .into_iter()
                .map(|r| (r.to_string(), self.permission(r)))
                .collect(),
            login_code_enabled: self.acl.settings.login_code_enabled,
            allow_user_tokens: self.acl.settings.allow_user_tokens,
            credential_error: self.credential_error.clone(),
        }
    }
}
