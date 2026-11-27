//! Commands run by hand from the GAS editor (world `git-admin-command`, export `repo-admin`).
//! Host services: `git-storage` + `git-auth`.
//!
//! Every global function of a GAS project can also be called by web app visitors through `google.script.run`,
//! so each command first checks that the caller is the owner signed in with their Google session.
#![deny(unsafe_code)]

/// WIT bindings of the `git-admin-command` world: git-storage + git-auth.
/// Everything this crate can call on the host is generated here; an interface the world does not import has no
/// Rust path, so using it is a compile error. (Interfaces of included worlds are shared with the crates that
/// generated them through `with`, so their types are identical across crates.)
#[allow(unsafe_code)]
pub mod wit {
    wit_bindgen::generate!({
        world: "git-admin-command",
        path: "../../wit",
        features: ["clocks-timezone"],
        with: {
            "wasi:clocks/types@0.3.2": gas_git_storage::wit::wasi::clocks::types,
            "wasi:clocks/system-clock@0.3.2": gas_git_storage::wit::wasi::clocks::system_clock,
            "gas:logger/logger@0.1.0-alpha": gas_git_storage::wit::gas::logger::logger,
            "gas:property/properties@0.1.0-alpha": gas_git_storage::wit::gas::property::properties,
            "gas:property/properties-service@0.1.0-alpha": gas_git_storage::wit::gas::property::properties_service,
            "gas:drive-app/gas-blob@0.1.0-alpha": gas_git_storage::wit::gas::drive_app::gas_blob,
            "gas:drive-app/gas-access@0.1.0-alpha": gas_git_storage::wit::gas::drive_app::gas_access,
            "gas:drive-app/gas-file@0.1.0-alpha": gas_git_storage::wit::gas::drive_app::gas_file,
            "gas:drive-app/gas-drive-app@0.1.0-alpha": gas_git_storage::wit::gas::drive_app::gas_drive_app,
            "gas:cache-service/gas-cache@0.1.0-alpha": gas_git_storage::wit::gas::cache_service::gas_cache,
            "gas:cache-service/gas-cache-service@0.1.0-alpha": gas_git_storage::wit::gas::cache_service::gas_cache_service,
            "gas:session/gas-session@0.1.0-alpha": gas_git_auth::wit::gas::session::gas_session,
            "gas:utilities/gas-utilities@0.1.0-alpha": gas_git_auth::wit::gas::utilities::gas_utilities,
        },
        generate_all
    });
}

use crate::wit::exports::component::gas_git_server::repo_admin::Guest;
use gas_git_auth::{Access, Channel, issue_access_token};
use gas_git_storage::GasGitStore;
use gas_git_storage::wit::gas::logger::logger;

struct Component;

/// The caller, who must be the owner with their Google session (the GAS editor).
fn owner() -> Result<Access, String> {
    let access = Access::resolve(None, Channel::ScriptRun);
    access.check_owner_session()?;
    Ok(access)
}

impl Guest for Component {
    /// Create an empty repository in the Drive folder (no initial commit), e.g. `git_init_repo('my-project')`.
    fn init_repo(repo: Option<String>) -> String {
        let msg = match (owner(), repo.as_deref().filter(|s| !s.trim().is_empty())) {
            (Err(e), _) => e,
            (Ok(_), None) => "Repository name is required (e.g. git_init_repo('my-project'))".to_string(),
            (Ok(_), Some(repo_name)) => match GasGitStore::create_repository(repo_name, None) {
                Ok(summary) => format!(
                    "Created empty GAS Git repository '{}' in Google Drive (folder_id={})",
                    summary.folder_name, summary.folder_id
                ),
                Err(err) => format!("Failed to create GAS Git repository '{}': {}", repo_name, err),
            },
        };
        logger::log(&msg);
        msg
    }

    /// Issue an access token for the owner and write it to the execution log, e.g.
    /// `git_issue_owner_token('laptop')`. For deployments where the owner cannot be identified by the Google
    /// session in the web app (e.g. "Anyone, even anonymous"): sign in to the Web UI with this token.
    fn issue_owner_token(label: Option<String>) -> String {
        let msg = match owner() {
            Err(e) => e,
            Ok(mut access) => {
                let label = label.as_deref().map(str::trim).filter(|l| !l.is_empty()).unwrap_or("owner (editor)");
                let (email, now) = (access.owner().to_string(), access.now_ms());
                let days = access.acl.settings.token_lifetime_days(None);
                match issue_access_token(&mut access.acl, &email, label, days, &email, now) {
                    Ok(issued) => {
                        access.acl.audit(now, &email, "token.issue", &format!("{} for {email} ({label}, editor)", issued.id));
                        format!(
                            "Access token for {email} (label '{label}'; shown only here — revoke it from the admin screen \
                             when no longer needed): {}",
                            issued.token
                        )
                    }
                    Err(e) => format!("Failed to issue a token: {e}"),
                }
            }
        };
        logger::log(&msg);
        msg
    }
}

/// Registers [`Component`] as the implementation of this world's exports (the only `unsafe` besides [`wit`]).
#[allow(unsafe_code)]
mod export {
    use super::Component;
    crate::wit::export!(Component with_types_in crate::wit);
}
