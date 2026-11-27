//! Web UI sign-in (world `git-login-service`, export `auth-api`): one-time login codes sent to the user's
//! Gmail, login sessions, and the caller's own access tokens. Host services: `git-auth` + MailApp.
#![deny(unsafe_code)]

/// WIT bindings of the `git-login-service` world: git-auth + MailApp.
/// Everything this crate can call on the host is generated here; an interface the world does not import has no
/// Rust path, so using it is a compile error. (Interfaces of included worlds are shared with the crates that
/// generated them through `with`, so their types are identical across crates.)
#[allow(unsafe_code)]
pub mod wit {
    wit_bindgen::generate!({
        world: "git-login-service",
        path: "../../wit",
        features: ["clocks-timezone"],
        with: {
            "wasi:clocks/types@0.3.2": gas_git_storage::wit::wasi::clocks::types,
            "wasi:clocks/system-clock@0.3.2": gas_git_storage::wit::wasi::clocks::system_clock,
            "gas:property/properties@0.1.0-alpha": gas_git_storage::wit::gas::property::properties,
            "gas:property/properties-service@0.1.0-alpha": gas_git_storage::wit::gas::property::properties_service,
            "gas:drive-app/gas-blob@0.1.0-alpha": gas_git_storage::wit::gas::drive_app::gas_blob,
            "gas:drive-app/gas-access@0.1.0-alpha": gas_git_storage::wit::gas::drive_app::gas_access,
            "gas:drive-app/gas-file@0.1.0-alpha": gas_git_storage::wit::gas::drive_app::gas_file,
            "gas:cache-service/gas-cache@0.1.0-alpha": gas_git_storage::wit::gas::cache_service::gas_cache,
            "gas:cache-service/gas-cache-service@0.1.0-alpha": gas_git_storage::wit::gas::cache_service::gas_cache_service,
            "gas:session/gas-session@0.1.0-alpha": gas_git_auth::wit::gas::session::gas_session,
            "gas:utilities/gas-utilities@0.1.0-alpha": gas_git_auth::wit::gas::utilities::gas_utilities,
        },
        generate_all
    });
}

use serde_json::{Value, json};

use crate::wit::exports::component::gas_git_server::auth_api::Guest;
use crate::wit::gas::mail_app::gas_mail_app::{self, MailAdvancedParameters, MailMessage};
use gas_git_auth::*;

struct Component;

fn reply(result: Result<Value, String>) -> String {
    match result {
        Ok(v) => v.to_string(),
        Err(e) => json!({ "ok": false, "error": e }).to_string(),
    }
}

/// Addresses that may sign in: the owner and enabled registered users.
fn may_sign_in(access: &Access, email: &str) -> bool {
    email == access.owner() || access.acl.users.get(email).is_some_and(|u| u.is_active())
}

fn send_login_code(email: &str, code: &str) {
    if gas_mail_app::get_remaining_daily_quota() <= 0 {
        return;
    }
    gas_mail_app::send_email(MailMessage {
        recipient: email.to_string(),
        subject: format!("GAS Git Server のログインコード: {code}"),
        body: format!(
            "GAS Git Server のログインコードです。\n\n    {code}\n\n             10 分間・1 回だけ有効です。\n             ログインを要求していない場合は、このメールを無視してください (コードを他人に教えないでください)。\n"
        ),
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
}

/// The caller, who must be signed in with the Google session or a login session (not an access token: a
/// token must not be able to mint further tokens that would outlive its revocation).
fn interactive_caller(access: &Access) -> Result<String, String> {
    match (access.email(), access.principal.source) {
        (Some(email), AuthSource::Google | AuthSource::Login) => Ok(email.to_string()),
        (Some(_), _) => {
            Err("Sign in (Google account or login code) to manage your tokens.".to_string())
        }
        (None, _) => Err(access
            .credential_error()
            .map(str::to_string)
            .unwrap_or_else(|| "Sign in first.".to_string())),
    }
}

fn my_tokens(access: &Access, email: &str) -> Vec<TokenInfo> {
    let now = access.now_ms();
    access
        .acl
        .tokens
        .values()
        .filter(|t| t.email == email)
        .map(|t| t.info(now))
        .collect()
}

impl Guest for Component {
    fn whoami(credential: Option<String>) -> String {
        let access = Access::resolve(credential.as_deref(), Channel::ScriptRun);
        let viewer = access.viewer(std::iter::empty());
        reply(Ok(json!({ "ok": true, "viewer": viewer })))
    }

    fn request_login_code(email: String) -> String {
        reply((|| {
            let access = Access::resolve(None, Channel::ScriptRun);
            if !access.acl.settings.login_code_enabled {
                return Err("Sign-in with login codes is disabled on this server.".to_string());
            }
            let email = normalize_email(&email)?;
            if may_sign_in(&access, &email)
                && let Some(code) = create_login_code(&email, access.now_ms())
            {
                send_login_code(&email, &code);
            }
            // Same answer whether or not the address is registered (no account enumeration).
            Ok(json!({
                "ok": true,
                "message": format!(
                    "{email} が登録済みなら、ログインコードを送りました (10 分間有効、再送は 1 分後から)。"
                ),
            }))
        })())
    }

    fn verify_login_code(email: String, code: String) -> String {
        reply((|| {
            let mut access = Access::resolve(None, Channel::ScriptRun);
            if !access.acl.settings.login_code_enabled {
                return Err("Sign-in with login codes is disabled on this server.".to_string());
            }
            let email = normalize_email(&email)?;
            if !may_sign_in(&access, &email) {
                return Err("The code is wrong or has expired. Request a new code.".to_string());
            }
            let now = access.now_ms();
            check_login_code(&email, &code, now)?;
            let session = start_login_session(&email, access.acl.settings.session_hours, now);
            access.acl.audit(now, &email, "login", "login code");
            Ok(json!({
                "ok": true,
                "credential": session.credential,
                "email": session.email,
                "expires_at_ms": session.expires_at_ms,
            }))
        })())
    }

    fn logout(credential: Option<String>) -> String {
        if let Some(c) = credential.as_deref() {
            end_login_session(c.trim());
        }
        reply(Ok(json!({ "ok": true })))
    }

    fn list_my_tokens(credential: Option<String>) -> String {
        reply((|| {
            let access = Access::resolve(credential.as_deref(), Channel::ScriptRun);
            let email = access.email().ok_or("Sign in first.")?.to_string();
            Ok(json!({ "ok": true, "tokens": my_tokens(&access, &email) }))
        })())
    }

    fn create_my_token(
        credential: Option<String>,
        label: String,
        expires_in_days: Option<u32>,
    ) -> String {
        reply((|| {
            let mut access = Access::resolve(credential.as_deref(), Channel::ScriptRun);
            let email = interactive_caller(&access)?;
            if !access.acl.settings.allow_user_tokens && !access.is_admin() {
                return Err(
                    "Only administrators can issue access tokens on this server.".to_string(),
                );
            }
            let label = label.trim();
            if label.is_empty() {
                return Err("Give the token a label (e.g. the machine it is for).".to_string());
            }
            let now = access.now_ms();
            let days = access.acl.settings.token_lifetime_days(expires_in_days);
            let issued = issue_access_token(&mut access.acl, &email, label, days, &email, now)?;
            access.acl.audit(
                now,
                &email,
                "token.create",
                &format!("{} ({label})", issued.id),
            );
            Ok(json!({ "ok": true, "issued": issued, "tokens": my_tokens(&access, &email) }))
        })())
    }

    fn revoke_my_token(credential: Option<String>, token_id: String) -> String {
        reply((|| {
            let mut access = Access::resolve(credential.as_deref(), Channel::ScriptRun);
            let email = access.email().ok_or("Sign in first.")?.to_string();
            let owned = access
                .acl
                .tokens
                .get(token_id.trim())
                .is_some_and(|t| t.email == email);
            if !owned || !access.acl.delete_token(token_id.trim()) {
                return Err("No such token.".to_string());
            }
            let now = access.now_ms();
            access
                .acl
                .audit(now, &email, "token.revoke", token_id.trim());
            Ok(json!({ "ok": true, "tokens": my_tokens(&access, &email) }))
        })())
    }
}

/// Registers [`Component`] as the implementation of this world's exports (the only `unsafe` besides [`wit`]).
#[allow(unsafe_code)]
mod export {
    use super::Component;
    crate::wit::export!(Component with_types_in crate::wit);
}
