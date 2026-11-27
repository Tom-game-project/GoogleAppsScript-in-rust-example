//! Permission model and its pure evaluation (no host calls, unit-tested on the host).
//!
//! - A **user** is a Gmail / Google account address registered by an administrator ([`UserRecord`]).
//!   Users have a role (`user` / `admin`), may be allowed to create repositories, and hold per-repository
//!   grants (`read` / `fork` / `write`). A disabled user has no permission at all (not even through a token).
//! - A **repository** has a visibility ([`Visibility`]): `private` (only users granted on it),
//!   `internal` (every enabled user may read) or `public` (anyone, including anonymous visitors, may read).
//!   Repositories without a policy are `private`. Writing always needs an explicit `write` grant.
//! - **Forks** are per-user branch namespaces inside the repository, `refs/heads/forks/<email>/…`
//!   ([`FORK_REF_PREFIX`]): a `fork` grant may push only there, and only the user (or an administrator) may
//!   update their namespace. Objects are shared with the repository, so a fork costs no Drive space beyond
//!   what is actually pushed to it.
//! - **Branch protection** ([`BranchRule`]): per-repository rules on branch name patterns that forbid
//!   force pushes and deletions, and can restrict who may push. Rules do not apply inside fork namespaces.
//! - The **owner** (the account the web app executes as) and users with the `admin` role may do everything
//!   (branch protection applies to them only with `enforce_admins`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// What a caller may do with one repository (ordered: a higher level includes the lower ones).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Default)]
#[serde(rename_all = "lowercase")]
pub enum Permission {
    #[default]
    None,
    Read,
    /// Read, plus push to the caller's own fork namespace (`refs/heads/forks/<email>/…`).
    Fork,
    Write,
    /// Owner / administrator: every operation, including access control.
    Admin,
}

/// Per-repository grant stored on a user.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Grant {
    Read,
    Fork,
    Write,
}

impl From<Grant> for Permission {
    fn from(g: Grant) -> Self {
        match g {
            Grant::Read => Permission::Read,
            Grant::Fork => Permission::Fork,
            Grant::Write => Permission::Write,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    #[default]
    User,
    Admin,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Visibility {
    /// Only users granted on the repository (and administrators).
    #[default]
    Private,
    /// Every enabled registered user may read.
    Internal,
    /// Anyone who can reach the web app may read (clone / fetch / browse), even anonymously.
    Public,
}

impl Visibility {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim() {
            "private" => Ok(Self::Private),
            "internal" => Ok(Self::Internal),
            "public" => Ok(Self::Public),
            other => Err(format!(
                "Unknown visibility '{}' (expected private, internal or public)",
                other
            )),
        }
    }
}

/// A registered user (Script Property `acl:user:<email>`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct UserRecord {
    pub email: String,
    #[serde(default)]
    pub role: Role,
    #[serde(default)]
    pub can_create_repos: bool,
    #[serde(default)]
    pub disabled: bool,
    /// Repository name (without `.git`) -> grant.
    #[serde(default)]
    pub repos: BTreeMap<String, Grant>,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub created_at_ms: i64,
    #[serde(default)]
    pub updated_at_ms: i64,
    /// Login sessions started at or before this time are rejected ("revoke all credentials").
    #[serde(default)]
    pub sessions_revoked_at_ms: i64,
}

impl UserRecord {
    pub fn is_active(&self) -> bool {
        !self.disabled
    }
}

/// Visibility of one repository (Script Property `acl:repo:<name>`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct RepoPolicy {
    #[serde(default)]
    pub visibility: Visibility,
    #[serde(default)]
    pub protected_branches: Vec<BranchRule>,
    #[serde(default)]
    pub updated_at_ms: i64,
}

impl RepoPolicy {
    /// Whether this is the default policy (nothing needs to be stored).
    pub fn is_default(&self) -> bool {
        self.visibility == Visibility::Private && self.protected_branches.is_empty()
    }
}

/// A branch protection rule (like GitHub's).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
#[serde(deny_unknown_fields)]
pub struct BranchRule {
    /// Branch name pattern: `main`, `release/*` (`*` = any characters except `/`), `feature/**` (`**` = any
    /// characters). A pattern starting with `refs/` matches the full ref name instead (e.g. `refs/tags/v*`).
    pub pattern: String,
    /// Allow non-fast-forward updates (`git push --force`).
    #[serde(default)]
    pub allow_force_push: bool,
    /// Allow deleting matching branches.
    #[serde(default)]
    pub allow_deletion: bool,
    /// Only administrators and `allowed_pushers` may push (create / update) matching branches.
    #[serde(default)]
    pub restrict_push: bool,
    #[serde(default)]
    pub allowed_pushers: Vec<String>,
    /// Apply this rule to the owner and administrators too.
    #[serde(default)]
    pub enforce_admins: bool,
}

/// Namespace of per-user forks: `refs/heads/forks/<email>/<branch>`.
pub const FORK_REF_PREFIX: &str = "refs/heads/forks/";

/// The owner of a fork ref (`refs/heads/forks/<email>/<branch…>` → `<email>`).
pub fn fork_owner(ref_name: &str) -> Option<&str> {
    let rest = ref_name.strip_prefix(FORK_REF_PREFIX)?;
    let (owner, branch) = rest.split_once('/')?;
    (!owner.is_empty() && !branch.is_empty()).then_some(owner)
}

/// The first branch of `email`'s fork: `refs/heads/forks/<email>/<branch>`.
pub fn fork_ref(email: &str, branch: &str) -> String {
    format!("{FORK_REF_PREFIX}{email}/{branch}")
}

/// Glob match: `**` = any characters, `*` = any characters except `/`, `?` = one character except `/`.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    fn go(p: &[u8], t: &[u8]) -> bool {
        match p.first() {
            None => t.is_empty(),
            Some(b'*') if p.get(1) == Some(&b'*') => (0..=t.len()).any(|i| go(&p[2..], &t[i..])),
            Some(b'*') => {
                let mut i = 0;
                loop {
                    if go(&p[1..], &t[i..]) {
                        return true;
                    }
                    if i == t.len() || t[i] == b'/' {
                        return false;
                    }
                    i += 1;
                }
            }
            Some(b'?') => !t.is_empty() && t[0] != b'/' && go(&p[1..], &t[1..]),
            Some(c) => t.first() == Some(c) && go(&p[1..], &t[1..]),
        }
    }
    go(pattern.as_bytes(), text.as_bytes())
}

impl BranchRule {
    pub fn matches(&self, ref_name: &str) -> bool {
        let pattern = self.pattern.trim();
        if pattern.starts_with("refs/") {
            glob_match(pattern, ref_name)
        } else {
            ref_name
                .strip_prefix("refs/heads/")
                .is_some_and(|b| glob_match(pattern, b))
        }
    }

    /// Validate and normalize (trimmed pattern, normalized pusher emails).
    pub fn normalized(mut self) -> Result<Self, String> {
        self.pattern = self.pattern.trim().to_string();
        if self.pattern.is_empty()
            || self.pattern.contains(char::is_whitespace)
            || self.pattern.contains("..")
        {
            return Err(format!("Invalid branch pattern '{}'", self.pattern));
        }
        let mut pushers = Vec::new();
        for e in &self.allowed_pushers {
            if !e.trim().is_empty() {
                pushers.push(normalize_email(e)?);
            }
        }
        pushers.sort();
        pushers.dedup();
        self.allowed_pushers = pushers;
        Ok(self)
    }
}

/// What a pushed ref update does (computed by the receive-pack handler).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefChange {
    Create,
    FastForward,
    /// Non-fast-forward (the old commit is not an ancestor of the new one).
    Force,
    Delete,
}

/// Check one pushed ref update.
///
/// - Inside a fork namespace, only its owner (with at least `fork`) or an administrator may update it, and
///   branch protection does not apply.
/// - Elsewhere the caller needs `write`, and every matching [`BranchRule`] must allow the change.
pub fn check_ref_update(
    permission: Permission,
    email: Option<&str>,
    rules: &[BranchRule],
    ref_name: &str,
    change: RefChange,
) -> Result<(), String> {
    let is_admin = permission >= Permission::Admin;
    if let Some(owner) = fork_owner(ref_name) {
        if is_admin || (email == Some(owner) && permission >= Permission::Fork) {
            return Ok(());
        }
        return Err(format!("{FORK_REF_PREFIX}{owner}/ is the fork of {owner}"));
    }
    if permission < Permission::Write {
        return Err(match (permission, email) {
            (Permission::Fork, Some(e)) => format!(
                "you may only push to your fork: {FORK_REF_PREFIX}{e}/<branch> (e.g. git push origin HEAD:forks/{e}/topic)"
            ),
            _ => "read-only access".to_string(),
        });
    }
    for rule in rules.iter().filter(|r| r.matches(ref_name)) {
        if is_admin && !rule.enforce_admins {
            continue;
        }
        let pattern = &rule.pattern;
        match change {
            RefChange::Delete if !rule.allow_deletion => {
                return Err(format!(
                    "protected branch ({pattern}): deletion is not allowed"
                ));
            }
            RefChange::Force if !rule.allow_force_push => {
                return Err(format!(
                    "protected branch ({pattern}): force push is not allowed"
                ));
            }
            _ => {}
        }
        if rule.restrict_push
            && !is_admin
            && !email.is_some_and(|e| rule.allowed_pushers.iter().any(|p| p == e))
        {
            return Err(format!(
                "protected branch ({pattern}): you are not allowed to push"
            ));
        }
    }
    Ok(())
}

fn default_true() -> bool {
    true
}
fn default_session_hours() -> u32 {
    6
}
fn default_max_token_days() -> u32 {
    365
}

/// Server-wide settings (Script Property `acl:settings`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Emergency switch: refuse every push, repository creation and fork for everyone (including the owner),
    /// e.g. while the Drive is running out of space. Reading keeps working.
    #[serde(default)]
    pub read_only: bool,
    /// Reject pushes and repository creation over HTTP (`doGet` / `doPost`) that are authenticated only by the
    /// Google session (cookies / OAuth of the browser or `git-remote-gas`): an access token is then required.
    /// GAS cannot tell a request the user made from a cross-site form post the browser sent with the user's
    /// cookies, so this closes that hole at the cost of requiring a token for `git push` (also for the owner).
    #[serde(default)]
    pub require_token_for_http_write: bool,
    /// Allow signing in to the Web UI with a one-time code sent to the user's Gmail.
    #[serde(default = "default_true")]
    pub login_code_enabled: bool,
    /// Allow users to issue access tokens for themselves (otherwise only administrators issue them).
    #[serde(default = "default_true")]
    pub allow_user_tokens: bool,
    /// Lifetime of a login session (1..=6 hours; CacheService keeps entries for at most 6 hours).
    #[serde(default = "default_session_hours")]
    pub session_hours: u32,
    /// Longest lifetime of an access token in days (`0` = tokens may never expire).
    #[serde(default = "default_max_token_days")]
    pub max_token_days: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            read_only: false,
            require_token_for_http_write: false,
            login_code_enabled: true,
            allow_user_tokens: true,
            session_hours: default_session_hours(),
            max_token_days: default_max_token_days(),
        }
    }
}

impl Settings {
    /// Clamp values into their valid ranges.
    pub fn normalized(mut self) -> Self {
        self.session_hours = self.session_hours.clamp(1, 6);
        self
    }

    /// Resolve the requested lifetime of a new token against `max_token_days` (`None` = never expires).
    pub fn token_lifetime_days(&self, requested: Option<u32>) -> Option<u32> {
        let requested = requested.filter(|d| *d > 0);
        match (self.max_token_days, requested) {
            (0, r) => r,
            (max, Some(r)) => Some(r.min(max)),
            (max, None) => Some(max),
        }
    }
}

/// How the caller was identified.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AuthSource {
    Anonymous,
    /// `Session.getActiveUser()` (the owner, or a user of the same Workspace domain).
    Google,
    /// Access token (`gast_…`).
    Token,
    /// Login session from a Gmail login code (`gass_…`).
    Login,
}

/// Where a request came from. Only [`Channel::Http`] can be triggered cross-site with the user's cookies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    /// `doGet` / `doPost` (Git Smart HTTP, `?action=` API, HTML pages).
    Http,
    /// `google.script.run` from the Web UI (same-origin only).
    ScriptRun,
}

/// The identified caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Principal {
    /// Lower-cased email address (`None` = anonymous).
    pub email: Option<String>,
    pub source: AuthSource,
    /// Id of the access token used, if any.
    pub token_id: Option<String>,
}

impl Principal {
    pub fn anonymous() -> Self {
        Self {
            email: None,
            source: AuthSource::Anonymous,
            token_id: None,
        }
    }
}

/// Validate and normalize an email address (trimmed, lower-cased).
pub fn normalize_email(raw: &str) -> Result<String, String> {
    let email = raw.trim().to_ascii_lowercase();
    let invalid = || format!("Invalid email address '{}'", raw.trim());
    if email.is_empty() || email.len() > 254 {
        return Err(invalid());
    }
    let (local, domain) = email.split_once('@').ok_or_else(invalid)?;
    if local.is_empty()
        || domain.len() < 3
        || !domain.contains('.')
        || domain.starts_with('.')
        || domain.ends_with('.')
        || domain.contains('@')
    {
        return Err(invalid());
    }
    let ok_char = |c: char| c.is_ascii_alphanumeric() || "._%+-'".contains(c);
    if !local.chars().all(ok_char)
        || !domain
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
    {
        return Err(invalid());
    }
    Ok(email)
}

/// Whether the caller is an administrator: the owner, or an enabled user with the `admin` role.
pub fn is_admin(is_owner: bool, user: Option<&UserRecord>) -> bool {
    is_owner || user.is_some_and(|u| u.is_active() && u.role == Role::Admin)
}

/// The caller's permission on `repo` (normalized name, without `.git`).
pub fn repo_permission(
    is_owner: bool,
    user: Option<&UserRecord>,
    repo: &str,
    visibility: Visibility,
) -> Permission {
    if is_admin(is_owner, user) {
        return Permission::Admin;
    }
    let active = user.filter(|u| u.is_active());
    let granted = active
        .and_then(|u| u.repos.get(repo))
        .map(|g| Permission::from(*g))
        .unwrap_or_default();
    let by_visibility = match visibility {
        Visibility::Public => Permission::Read,
        Visibility::Internal if active.is_some() => Permission::Read,
        _ => Permission::None,
    };
    granted.max(by_visibility)
}

/// Whether the caller may create repositories.
pub fn can_create_repos(is_owner: bool, user: Option<&UserRecord>) -> bool {
    is_admin(is_owner, user) || user.is_some_and(|u| u.is_active() && u.can_create_repos)
}

/// Whether a state-changing HTTP request must be refused because it is authenticated only by the Google
/// session while `require_token_for_http_write` is on.
pub fn http_write_needs_token(settings: &Settings, channel: Channel, source: AuthSource) -> bool {
    settings.require_token_for_http_write
        && channel == Channel::Http
        && source == AuthSource::Google
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(email: &str) -> UserRecord {
        UserRecord {
            email: email.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn normalize_email_accepts_gmail_and_rejects_garbage() {
        assert_eq!(
            normalize_email("  Alice.B+git@Gmail.COM ").unwrap(),
            "alice.b+git@gmail.com"
        );
        for bad in [
            "",
            "alice",
            "@gmail.com",
            "alice@",
            "alice@com",
            "a@b@c.com",
            "a b@gmail.com",
            "a@gmail..com.",
            "<a>@x.com",
            "a@x,y.com",
        ] {
            assert!(normalize_email(bad).is_err(), "{bad:?} should be rejected");
        }
    }

    #[test]
    fn owner_and_admin_role_have_admin_on_everything() {
        assert_eq!(
            repo_permission(true, None, "r", Visibility::Private),
            Permission::Admin
        );
        let mut u = user("a@gmail.com");
        u.role = Role::Admin;
        assert_eq!(
            repo_permission(false, Some(&u), "r", Visibility::Private),
            Permission::Admin
        );
        assert!(can_create_repos(false, Some(&u)));
        u.disabled = true;
        assert_eq!(
            repo_permission(false, Some(&u), "r", Visibility::Private),
            Permission::None
        );
        assert!(!is_admin(false, Some(&u)));
    }

    #[test]
    fn private_repos_need_a_grant() {
        let mut u = user("a@gmail.com");
        assert_eq!(
            repo_permission(false, None, "r", Visibility::Private),
            Permission::None
        );
        assert_eq!(
            repo_permission(false, Some(&u), "r", Visibility::Private),
            Permission::None
        );
        u.repos.insert("r".into(), Grant::Read);
        assert_eq!(
            repo_permission(false, Some(&u), "r", Visibility::Private),
            Permission::Read
        );
        assert_eq!(
            repo_permission(false, Some(&u), "other", Visibility::Private),
            Permission::None
        );
        u.repos.insert("r".into(), Grant::Write);
        assert_eq!(
            repo_permission(false, Some(&u), "r", Visibility::Private),
            Permission::Write
        );
        u.disabled = true;
        assert_eq!(
            repo_permission(false, Some(&u), "r", Visibility::Private),
            Permission::None
        );
    }

    #[test]
    fn visibility_only_ever_grants_read() {
        let u = user("a@gmail.com");
        assert_eq!(
            repo_permission(false, None, "r", Visibility::Internal),
            Permission::None
        );
        assert_eq!(
            repo_permission(false, Some(&u), "r", Visibility::Internal),
            Permission::Read
        );
        assert_eq!(
            repo_permission(false, None, "r", Visibility::Public),
            Permission::Read
        );
        let mut w = u.clone();
        w.repos.insert("r".into(), Grant::Write);
        assert_eq!(
            repo_permission(false, Some(&w), "r", Visibility::Public),
            Permission::Write
        );
        let mut d = u;
        d.disabled = true;
        assert_eq!(
            repo_permission(false, Some(&d), "r", Visibility::Internal),
            Permission::None
        );
        assert_eq!(
            repo_permission(false, Some(&d), "r", Visibility::Public),
            Permission::Read
        );
    }

    #[test]
    fn repository_creation_needs_flag_or_admin() {
        let mut u = user("a@gmail.com");
        assert!(!can_create_repos(false, None));
        assert!(!can_create_repos(false, Some(&u)));
        u.can_create_repos = true;
        assert!(can_create_repos(false, Some(&u)));
        assert!(can_create_repos(true, None));
    }

    #[test]
    fn http_write_token_requirement_only_hits_google_sessions_over_http() {
        let mut s = Settings::default();
        assert!(!http_write_needs_token(
            &s,
            Channel::Http,
            AuthSource::Google
        ));
        s.require_token_for_http_write = true;
        assert!(http_write_needs_token(
            &s,
            Channel::Http,
            AuthSource::Google
        ));
        assert!(!http_write_needs_token(
            &s,
            Channel::Http,
            AuthSource::Token
        ));
        assert!(!http_write_needs_token(
            &s,
            Channel::ScriptRun,
            AuthSource::Google
        ));
    }

    #[test]
    fn settings_defaults_and_token_lifetime() {
        let s: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(s, Settings::default());
        assert_eq!(s.token_lifetime_days(None), Some(365));
        assert_eq!(s.token_lifetime_days(Some(30)), Some(30));
        assert_eq!(s.token_lifetime_days(Some(9999)), Some(365));
        let unlimited = Settings {
            max_token_days: 0,
            ..Settings::default()
        };
        assert_eq!(unlimited.token_lifetime_days(None), None);
        assert_eq!(unlimited.token_lifetime_days(Some(0)), None);
        assert_eq!(
            Settings {
                session_hours: 99,
                ..Settings::default()
            }
            .normalized()
            .session_hours,
            6
        );
    }

    #[test]
    fn glob_patterns() {
        assert!(glob_match("main", "main"));
        assert!(!glob_match("main", "main2"));
        assert!(glob_match("release/*", "release/1.0"));
        assert!(!glob_match("release/*", "release/1.0/hotfix"));
        assert!(glob_match("release/**", "release/1.0/hotfix"));
        assert!(glob_match("*", "main"));
        assert!(!glob_match("*", "feature/x"));
        assert!(glob_match("v?.*", "v1.2"));
        let tag = BranchRule {
            pattern: "refs/tags/v*".into(),
            ..Default::default()
        };
        assert!(tag.matches("refs/tags/v1"));
        let branch = BranchRule {
            pattern: "v*".into(),
            ..Default::default()
        };
        assert!(!branch.matches("refs/tags/v1"));
        assert!(branch.matches("refs/heads/v1"));
    }

    #[test]
    fn fork_namespace() {
        assert_eq!(
            fork_owner("refs/heads/forks/a@gmail.com/topic"),
            Some("a@gmail.com")
        );
        assert_eq!(
            fork_owner("refs/heads/forks/a@gmail.com/x/y"),
            Some("a@gmail.com")
        );
        assert_eq!(fork_owner("refs/heads/forks/a@gmail.com"), None);
        assert_eq!(fork_owner("refs/heads/main"), None);
        let me = Some("a@gmail.com");
        let mine = "refs/heads/forks/a@gmail.com/topic";
        let theirs = "refs/heads/forks/b@gmail.com/topic";
        // A fork grant pushes (even force / delete) only into its own namespace.
        assert!(check_ref_update(Permission::Fork, me, &[], mine, RefChange::Force).is_ok());
        assert!(check_ref_update(Permission::Fork, me, &[], mine, RefChange::Delete).is_ok());
        assert!(
            check_ref_update(
                Permission::Fork,
                me,
                &[],
                "refs/heads/main",
                RefChange::FastForward
            )
            .unwrap_err()
            .contains("forks/a@gmail.com/")
        );
        assert!(check_ref_update(Permission::Read, me, &[], mine, RefChange::Create).is_err());
        // Writers cannot touch other people's forks; administrators can.
        assert!(check_ref_update(Permission::Write, me, &[], theirs, RefChange::Create).is_err());
        assert!(check_ref_update(Permission::Admin, me, &[], theirs, RefChange::Delete).is_ok());
        // Protection rules do not apply inside forks.
        let all = [BranchRule {
            pattern: "**".into(),
            ..Default::default()
        }];
        assert!(check_ref_update(Permission::Fork, me, &all, mine, RefChange::Force).is_ok());
    }

    #[test]
    fn branch_protection_rules() {
        let me = Some("a@gmail.com");
        let main = "refs/heads/main";
        let rules = [BranchRule {
            pattern: "main".into(),
            ..Default::default()
        }];
        assert!(
            check_ref_update(Permission::Write, me, &rules, main, RefChange::FastForward).is_ok()
        );
        assert!(
            check_ref_update(Permission::Write, me, &rules, main, RefChange::Force)
                .unwrap_err()
                .contains("force")
        );
        assert!(
            check_ref_update(Permission::Write, me, &rules, main, RefChange::Delete)
                .unwrap_err()
                .contains("deletion")
        );
        assert!(
            check_ref_update(
                Permission::Write,
                me,
                &rules,
                "refs/heads/dev",
                RefChange::Force
            )
            .is_ok()
        );
        // Administrators bypass unless enforce_admins.
        assert!(check_ref_update(Permission::Admin, me, &rules, main, RefChange::Force).is_ok());
        let enforced = [BranchRule {
            pattern: "main".into(),
            enforce_admins: true,
            ..Default::default()
        }];
        assert!(
            check_ref_update(Permission::Admin, me, &enforced, main, RefChange::Force).is_err()
        );
        // Restricted pushers.
        let restricted = [BranchRule {
            pattern: "main".into(),
            restrict_push: true,
            allowed_pushers: vec!["b@gmail.com".into()],
            ..Default::default()
        }];
        assert!(
            check_ref_update(
                Permission::Write,
                me,
                &restricted,
                main,
                RefChange::FastForward
            )
            .is_err()
        );
        assert!(
            check_ref_update(
                Permission::Write,
                Some("b@gmail.com"),
                &restricted,
                main,
                RefChange::FastForward
            )
            .is_ok()
        );
        assert!(
            check_ref_update(Permission::Admin, me, &restricted, main, RefChange::Create).is_ok()
        );
        let allowed = [BranchRule {
            pattern: "main".into(),
            allow_force_push: true,
            allow_deletion: true,
            ..Default::default()
        }];
        assert!(check_ref_update(Permission::Write, me, &allowed, main, RefChange::Force).is_ok());
        assert!(check_ref_update(Permission::Write, me, &allowed, main, RefChange::Delete).is_ok());
        assert!(check_ref_update(Permission::Read, me, &[], main, RefChange::Create).is_err());
    }

    #[test]
    fn branch_rule_normalization() {
        let r = BranchRule {
            pattern: " main ".into(),
            allowed_pushers: vec!["B@Gmail.com".into(), "".into(), "b@gmail.com".into()],
            ..Default::default()
        }
        .normalized()
        .unwrap();
        assert_eq!(r.pattern, "main");
        assert_eq!(r.allowed_pushers, vec!["b@gmail.com".to_string()]);
        assert!(
            BranchRule {
                pattern: "a b".into(),
                ..Default::default()
            }
            .normalized()
            .is_err()
        );
        assert!(
            BranchRule {
                pattern: "".into(),
                ..Default::default()
            }
            .normalized()
            .is_err()
        );
    }

    #[test]
    fn user_record_json_is_lenient() {
        let u: UserRecord =
            serde_json::from_str(r#"{"email":"a@gmail.com","repos":{"r":"write"}}"#).unwrap();
        assert_eq!(u.role, Role::User);
        assert_eq!(u.repos.get("r"), Some(&Grant::Write));
        assert!(
            serde_json::from_str::<UserRecord>(r#"{"email":"a@gmail.com","repos":{"r":"admin"}}"#)
                .is_err()
        );
    }
}
