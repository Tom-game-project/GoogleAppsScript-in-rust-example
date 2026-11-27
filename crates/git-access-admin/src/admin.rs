//! `access-admin` implementation. Every function checks [`Access::check_admin`] first and returns the whole
//! updated configuration, so the admin screen can redraw from one response.
//!
//! Safeguards beyond "administrators only":
//! - the owner always has full access: their record cannot be edited, and nobody can lock them out;
//! - only the owner grants or removes the `admin` role, and only the owner edits, deletes or issues tokens for
//!   other administrators (an administrator cannot take over another administrator's account);
//! - an administrator cannot disable or delete themselves.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::wit::exports::component::gas_git_server::access_admin::Guest;
use crate::wit::gas::mail_app::gas_mail_app::{self, MailAdvancedParameters, MailMessage};
use crate::wit::gas::script_app::gas_script_app;
use gas_git_auth::*;
use gas_git_storage::parse_project_segment;

pub(crate) struct Component;

/// `user-json` of `save-user`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UserInput {
    email: String,
    #[serde(default)]
    role: Role,
    #[serde(default)]
    can_create_repos: bool,
    #[serde(default)]
    disabled: bool,
    #[serde(default)]
    repos: BTreeMap<String, Grant>,
    #[serde(default)]
    note: String,
}

fn reply(result: Result<Value, String>) -> String {
    match result {
        Ok(v) => v.to_string(),
        Err(e) => json!({ "ok": false, "error": e }).to_string(),
    }
}

fn admin(credential: Option<String>) -> Result<Access, String> {
    let access = Access::resolve(credential.as_deref(), Channel::ScriptRun);
    access.check_admin()?;
    Ok(access)
}

fn config(access: &Access, extra: Value) -> Value {
    let now = access.now_ms();
    let repo_policies: BTreeMap<&str, Visibility> = access
        .acl
        .repos
        .iter()
        .map(|(k, v)| (k.as_str(), v.visibility))
        .collect();
    let branch_protection: BTreeMap<&str, &Vec<BranchRule>> = access
        .acl
        .repos
        .iter()
        .filter(|(_, v)| !v.protected_branches.is_empty())
        .map(|(k, v)| (k.as_str(), &v.protected_branches))
        .collect();
    let tokens: Vec<TokenInfo> = access.acl.tokens.values().map(|t| t.info(now)).collect();
    let audit: Vec<&AuditEntry> = access.acl.audit.iter().rev().collect();
    let mut v = json!({
        "ok": true,
        "owner": access.owner(),
        "viewer": access.viewer(std::iter::empty()),
        "users": access.acl.users.values().collect::<Vec<_>>(),
        "repo_policies": repo_policies,
        "branch_protection": branch_protection,
        "settings": access.acl.settings,
        "tokens": tokens,
        "audit": audit,
        "mail_quota": gas_mail_app::get_remaining_daily_quota(),
    });
    if let (Value::Object(m), Value::Object(e)) = (&mut v, extra) {
        m.extend(e);
    }
    v
}

/// Whether the caller may manage `target` (an existing administrator needs the owner).
fn check_manage(access: &Access, target: Option<&UserRecord>) -> Result<(), String> {
    if !access.is_owner() && target.is_some_and(|u| u.role == Role::Admin) {
        return Err("Only the owner can manage other administrators.".to_string());
    }
    Ok(())
}

fn grant_name(g: Grant) -> &'static str {
    match g {
        Grant::Read => "read",
        Grant::Fork => "fork",
        Grant::Write => "write",
    }
}

fn describe(user: &UserRecord) -> String {
    let repos: Vec<String> = user
        .repos
        .iter()
        .map(|(r, g)| format!("{r}:{}", grant_name(*g)))
        .collect();
    format!(
        "{} role={} create={} disabled={} repos=[{}]",
        user.email,
        if user.role == Role::Admin {
            "admin"
        } else {
            "user"
        },
        user.can_create_repos,
        user.disabled,
        repos.join(",")
    )
}

fn send_invitation(access: &Access, user: &UserRecord) -> Result<(), String> {
    if gas_mail_app::get_remaining_daily_quota() <= 0 {
        return Err(
            "MailApp daily quota is exhausted; the user was saved but not invited.".to_string(),
        );
    }
    let url = gas_script_app::get_service()
        .get_url()
        .map(|u| u.trim().trim_end_matches('/').to_string())
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| "(Web アプリの URL は管理者に確認してください)".to_string());
    let mut grants: Vec<String> = user
        .repos
        .iter()
        .map(|(r, g)| {
            let what = match g {
                Grant::Write => "読み書き (push 可)".to_string(),
                Grant::Fork => format!("読み取り + 自分の fork (forks/{}/…) への push", user.email),
                Grant::Read => "読み取り".to_string(),
            };
            format!("  - {r}.git: {what}")
        })
        .collect();
    if user.role == Role::Admin {
        grants.insert(0, "  - 管理者 (すべてのリポジトリと権限の管理)".to_string());
    }
    if user.can_create_repos {
        grants.push("  - リポジトリの作成".to_string());
    }
    if grants.is_empty() {
        grants.push("  - (公開範囲が internal / public のリポジトリの閲覧のみ)".to_string());
    }
    let fork_hint = if user.repos.values().any(|g| *g == Grant::Fork) {
        format!(
            "\nfork の権限があるリポジトリでは、Web UI の「Fork を作成」で自分用のブランチ領域 forks/{}/ を作り、\n\
             そこへ push して作業します (例: git push origin HEAD:forks/{}/topic)。\n",
            user.email, user.email
        )
    } else {
        String::new()
    };
    let login = if access.acl.settings.login_code_enabled {
        "Web UI の「ログイン」にこのメールアドレスを入力すると、ログインコードがこのアドレス (Gmail) に届きます。"
    } else {
        "ログインには管理者が発行するアクセストークンが必要です。"
    };
    let body = format!(
        "{actor} さんが GAS Git Server へのアクセスを許可しました。\n\n\
         Web UI: {url}\n\n権限:\n{grants}\n{fork_hint}\n{login}\n\n\
         git から使うには、ログイン後「アカウント」でアクセストークンを発行し、次のように設定します:\n\
         \x20 git config --global gas.accessToken <発行したトークン>\n\
         \x20 git clone gas::{url}/<repository>.git\n\n\
         心当たりがない場合は、このメールを無視してください。\n",
        actor = access.actor(),
        grants = grants.join("\n"),
    );
    gas_mail_app::send_email(MailMessage {
        recipient: user.email.clone(),
        subject: "GAS Git Server への招待".to_string(),
        body,
        options: Some(MailAdvancedParameters {
            attachments: None,
            bcc: None,
            cc: None,
            html_body: None,
            name: Some("GAS Git Server".to_string()),
            no_reply: None,
            reply_to: None,
        }),
    });
    Ok(())
}

impl Guest for Component {
    fn get_access_config(credential: Option<String>) -> String {
        reply(admin(credential).map(|a| config(&a, json!({}))))
    }

    fn save_user(
        credential: Option<String>,
        user_json: String,
        send_invitation_mail: bool,
    ) -> String {
        reply((|| {
            let mut access = admin(credential)?;
            let input: UserInput =
                serde_json::from_str(&user_json).map_err(|e| format!("Invalid user: {e}"))?;
            let email = normalize_email(&input.email)?;
            if email == access.owner() {
                return Err(
                    "The owner always has full access; their record cannot be edited.".to_string(),
                );
            }
            let existing = access.acl.users.get(&email).cloned();
            let is_self = access.email() == Some(email.as_str());
            if is_self && (input.disabled || input.role != Role::Admin) {
                return Err(
                    "You cannot disable yourself or remove your own admin role.".to_string()
                );
            }
            if !is_self {
                check_manage(&access, existing.as_ref())?;
            }
            if input.role == Role::Admin && !access.is_owner() && !is_self {
                return Err("Only the owner can grant the admin role.".to_string());
            }
            let mut repos = BTreeMap::new();
            for (repo, grant) in input.repos {
                repos.insert(parse_project_segment(&repo)?, grant);
            }
            let now = access.now_ms();
            let user = UserRecord {
                email: email.clone(),
                role: input.role,
                can_create_repos: input.can_create_repos,
                disabled: input.disabled,
                repos,
                note: input.note.trim().chars().take(200).collect(),
                created_at_ms: existing.as_ref().map(|u| u.created_at_ms).unwrap_or(now),
                updated_at_ms: now,
                sessions_revoked_at_ms: existing
                    .as_ref()
                    .map(|u| u.sessions_revoked_at_ms)
                    .unwrap_or(0),
            };
            let summary = describe(&user);
            access.acl.save_user(user.clone())?;
            let actor = access.actor();
            let action = if existing.is_some() {
                "user.update"
            } else {
                "user.add"
            };
            access.acl.audit(now, &actor, action, &summary);
            let invitation = if send_invitation_mail && !user.disabled {
                match send_invitation(&access, &user) {
                    Ok(()) => {
                        access.acl.audit(now, &actor, "user.invite", &email);
                        json!({ "invitation_sent": true })
                    }
                    Err(e) => json!({ "invitation_sent": false, "message": e }),
                }
            } else {
                json!({ "invitation_sent": false })
            };
            Ok(config(&access, invitation))
        })())
    }

    fn delete_user(credential: Option<String>, email: String) -> String {
        reply((|| {
            let mut access = admin(credential)?;
            let email = normalize_email(&email)?;
            if access.email() == Some(email.as_str()) {
                return Err("You cannot delete yourself.".to_string());
            }
            let existing = access
                .acl
                .users
                .get(&email)
                .cloned()
                .ok_or("No such user.")?;
            check_manage(&access, Some(&existing))?;
            access.acl.delete_user(&email);
            let (now, actor) = (access.now_ms(), access.actor());
            access.acl.audit(
                now,
                &actor,
                "user.delete",
                &format!("{email} (and their tokens)"),
            );
            Ok(config(&access, json!({})))
        })())
    }

    fn save_repo_policy(credential: Option<String>, repo: String, visibility: String) -> String {
        reply((|| {
            let mut access = admin(credential)?;
            let repo = parse_project_segment(&repo)?;
            let visibility = Visibility::parse(&visibility)?;
            let now = access.now_ms();
            let mut policy = access.acl.repos.get(&repo).cloned().unwrap_or_default();
            policy.visibility = visibility;
            policy.updated_at_ms = now;
            access.acl.save_repo_policy(&repo, policy)?;
            let actor = access.actor();
            access.acl.audit(
                now,
                &actor,
                "repo.visibility",
                &format!("{repo}: {visibility:?}"),
            );
            Ok(config(&access, json!({})))
        })())
    }

    fn save_branch_protection(
        credential: Option<String>,
        repo: String,
        rules_json: String,
    ) -> String {
        reply((|| {
            let mut access = admin(credential)?;
            let repo = parse_project_segment(&repo)?;
            let rules: Vec<BranchRule> = serde_json::from_str(&rules_json)
                .map_err(|e| format!("Invalid branch rules: {e}"))?;
            let mut normalized = Vec::with_capacity(rules.len());
            for rule in rules {
                let rule = rule.normalized()?;
                if normalized
                    .iter()
                    .any(|r: &BranchRule| r.pattern == rule.pattern)
                {
                    return Err(format!("Duplicate branch pattern '{}'", rule.pattern));
                }
                normalized.push(rule);
            }
            let now = access.now_ms();
            let mut policy = access.acl.repos.get(&repo).cloned().unwrap_or_default();
            let summary: Vec<String> = normalized.iter().map(|r| r.pattern.clone()).collect();
            policy.protected_branches = normalized;
            policy.updated_at_ms = now;
            access.acl.save_repo_policy(&repo, policy)?;
            let actor = access.actor();
            access.acl.audit(
                now,
                &actor,
                "repo.protection",
                &format!("{repo}: [{}]", summary.join(", ")),
            );
            Ok(config(&access, json!({})))
        })())
    }

    fn set_user_suspended(credential: Option<String>, email: String, suspended: bool) -> String {
        reply((|| {
            let mut access = admin(credential)?;
            let email = normalize_email(&email)?;
            if access.email() == Some(email.as_str()) {
                return Err("You cannot suspend yourself.".to_string());
            }
            let mut user = access
                .acl
                .users
                .get(&email)
                .cloned()
                .ok_or("No such user.")?;
            check_manage(&access, Some(&user))?;
            let now = access.now_ms();
            user.disabled = suspended;
            user.updated_at_ms = now;
            access.acl.save_user(user)?;
            let actor = access.actor();
            access.acl.audit(
                now,
                &actor,
                if suspended {
                    "user.suspend"
                } else {
                    "user.resume"
                },
                &email,
            );
            Ok(config(&access, json!({})))
        })())
    }

    fn revoke_user_credentials(credential: Option<String>, email: String) -> String {
        reply((|| {
            let mut access = admin(credential)?;
            let email = normalize_email(&email)?;
            let mut user = access
                .acl
                .users
                .get(&email)
                .cloned()
                .ok_or("No such user.")?;
            check_manage(&access, Some(&user))?;
            let now = access.now_ms();
            let ids: Vec<String> = access
                .acl
                .tokens
                .values()
                .filter(|t| t.email == email)
                .map(|t| t.id.clone())
                .collect();
            for id in &ids {
                access.acl.delete_token(id);
            }
            user.sessions_revoked_at_ms = now;
            user.updated_at_ms = now;
            access.acl.save_user(user)?;
            let actor = access.actor();
            access.acl.audit(
                now,
                &actor,
                "user.revoke",
                &format!(
                    "{email}: {} token(s) deleted, login sessions invalidated",
                    ids.len()
                ),
            );
            Ok(config(&access, json!({})))
        })())
    }

    fn save_settings(credential: Option<String>, settings_json: String) -> String {
        reply((|| {
            let mut access = admin(credential)?;
            let settings: Settings = serde_json::from_str(&settings_json)
                .map_err(|e| format!("Invalid settings: {e}"))?;
            access.acl.save_settings(settings)?;
            let (now, actor) = (access.now_ms(), access.actor());
            let detail = serde_json::to_string(&access.acl.settings).unwrap_or_default();
            access.acl.audit(now, &actor, "settings", &detail);
            Ok(config(&access, json!({})))
        })())
    }

    fn issue_token(
        credential: Option<String>,
        email: String,
        label: String,
        expires_in_days: Option<u32>,
    ) -> String {
        reply((|| {
            let mut access = admin(credential)?;
            let email = normalize_email(&email)?;
            let target = access.acl.users.get(&email).cloned();
            if email == access.owner() {
                if !access.is_owner() {
                    return Err("Only the owner can issue tokens for the owner.".to_string());
                }
            } else {
                let user = target
                    .as_ref()
                    .ok_or("Register the user before issuing a token.")?;
                if !user.is_active() {
                    return Err("The user is disabled.".to_string());
                }
                if access.email() != Some(email.as_str()) {
                    check_manage(&access, Some(user))?;
                }
            }
            let label = label.trim();
            if label.is_empty() {
                return Err("Give the token a label.".to_string());
            }
            let now = access.now_ms();
            let actor = access.actor();
            let days = access.acl.settings.token_lifetime_days(expires_in_days);
            let issued = issue_access_token(&mut access.acl, &email, label, days, &actor, now)?;
            access.acl.audit(
                now,
                &actor,
                "token.issue",
                &format!("{} for {email} ({label})", issued.id),
            );
            Ok(config(&access, json!({ "issued": issued })))
        })())
    }

    fn revoke_token(credential: Option<String>, token_id: String) -> String {
        reply((|| {
            let mut access = admin(credential)?;
            let id = token_id.trim();
            let token = access.acl.tokens.get(id).cloned().ok_or("No such token.")?;
            if token.email != access.actor() {
                if token.email == access.owner() && !access.is_owner() {
                    return Err("Only the owner can revoke the owner's tokens.".to_string());
                }
                let target = access.acl.users.get(&token.email).cloned();
                check_manage(&access, target.as_ref())?;
            }
            access.acl.delete_token(id);
            let (now, actor) = (access.now_ms(), access.actor());
            access.acl.audit(
                now,
                &actor,
                "token.revoke",
                &format!("{id} of {}", token.email),
            );
            Ok(config(&access, json!({})))
        })())
    }
}
