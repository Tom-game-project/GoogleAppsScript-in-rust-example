//! `google.script.run` API of the Web UI (world `git-repo-api-service`, export `repo-api`).
//! Host services: `git-repo-query` + `git-auth` + LockService (creating forks). Every function returns JSON, and checks the caller's
//! permission on the repository first (`credential`: see `gas_git_auth::Access::resolve`).
#![deny(unsafe_code)]

/// WIT bindings of the `git-repo-api-service` world: git-repo-query + git-auth + LockService.
/// Everything this crate can call on the host is generated here; an interface the world does not import has no
/// Rust path, so using it is a compile error. (Interfaces of included worlds are shared with the crates that
/// generated them through `with`, so their types are identical across crates.)
#[allow(unsafe_code)]
pub mod wit {
    wit_bindgen::generate!({
        world: "git-repo-api-service",
        path: "../../wit",
        features: ["clocks-timezone"],
        with: {
            "wasi:clocks/types@0.3.2": gas_git_repo_query::storage_wit::wasi::clocks::types,
            "wasi:clocks/system-clock@0.3.2": gas_git_repo_query::storage_wit::wasi::clocks::system_clock,
            "gas:logger/logger@0.1.0-alpha": gas_git_repo_query::storage_wit::gas::logger::logger,
            "gas:property/properties@0.1.0-alpha": gas_git_repo_query::storage_wit::gas::property::properties,
            "gas:property/properties-service@0.1.0-alpha": gas_git_repo_query::storage_wit::gas::property::properties_service,
            "gas:drive-app/gas-blob@0.1.0-alpha": gas_git_repo_query::storage_wit::gas::drive_app::gas_blob,
            "gas:drive-app/gas-access@0.1.0-alpha": gas_git_repo_query::storage_wit::gas::drive_app::gas_access,
            "gas:drive-app/gas-file@0.1.0-alpha": gas_git_repo_query::storage_wit::gas::drive_app::gas_file,
            "gas:drive-app/gas-drive-app@0.1.0-alpha": gas_git_repo_query::storage_wit::gas::drive_app::gas_drive_app,
            "gas:cache-service/gas-cache@0.1.0-alpha": gas_git_repo_query::storage_wit::gas::cache_service::gas_cache,
            "gas:cache-service/gas-cache-service@0.1.0-alpha": gas_git_repo_query::storage_wit::gas::cache_service::gas_cache_service,
            "gas:script-app/gas-script-types@0.1.0-alpha": gas_git_repo_query::wit::gas::script_app::gas_script_types,
            "gas:script-app/gas-script-app@0.1.0-alpha": gas_git_repo_query::wit::gas::script_app::gas_script_app,
            "gas:session/gas-session@0.1.0-alpha": gas_git_auth::wit::gas::session::gas_session,
            "gas:utilities/gas-utilities@0.1.0-alpha": gas_git_auth::wit::gas::utilities::gas_utilities,
        },
        generate_all
    });
}

use serde_json::json;

use crate::wit::exports::component::gas_git_server::repo_api::Guest;
use crate::wit::gas::lock_service::gas_lock_service;
use gas_git_auth::{Access, Channel, fork_ref};
use gas_git_storage::{DEFAULT_BRANCH, GasGitStore, parse_project_segment};
use gas_git_repo_query as query;

struct Component;

fn access(credential: Option<String>) -> Access {
    Access::resolve(credential.as_deref(), Channel::ScriptRun)
}

/// Script lock held while refs are rewritten (the same lock `git push` takes), released on drop.
struct RefLock(crate::wit::gas::lock_service::gas_lock::GasLock);

impl RefLock {
    fn acquire() -> Result<Self, String> {
        let lock = gas_lock_service::get_script_lock();
        if lock.try_lock(30_000) {
            Ok(Self(lock))
        } else {
            Err("A push is in progress; please retry".to_string())
        }
    }
}

impl Drop for RefLock {
    fn drop(&mut self) {
        self.0.release_lock();
    }
}

/// Create (or find) the caller's fork branch of `repo`.
fn create_fork(access: &mut Access, repo: &str) -> Result<serde_json::Value, String> {
    let repo = parse_project_segment(repo)?;
    let email = access.check_fork(&repo)?;
    let _lock = RefLock::acquire()?;
    let mut store = GasGitStore::open(&repo)?;
    let head_ref = store.head_symref().unwrap_or_else(|| DEFAULT_BRANCH.to_string());
    let head_oid = store
        .resolve_ref(&head_ref)
        .ok_or("The repository is empty: push a first commit before forking.")?;
    let branch = head_ref.strip_prefix("refs/heads/").unwrap_or("main");
    let fork = fork_ref(&email, branch);
    let created = store.resolve_ref(&fork).is_none();
    if created {
        store.apply_ref_updates(&[(fork.clone(), head_oid)])?;
        let now = access.now_ms();
        access.acl.audit(now, &email, "repo.fork", &format!("{repo}: {fork}"));
    }
    let short = fork.strip_prefix("refs/heads/").unwrap_or(&fork).to_string();
    Ok(json!({
        "ok": true,
        "repo": repo,
        "ref": fork,
        "branch": short,
        "created": created,
        "head_oid": head_oid.to_string(),
        "message": if created {
            format!("Fork '{short}' を作成しました ({repo}.git の {branch} から)。")
        } else {
            format!("Fork '{short}' はすでにあります。")
        },
    }))
}

/// Delete a repository (administrators only, with the name typed again as confirmation).
fn delete_repo(access: &mut Access, repo: &str, confirm_name: &str) -> Result<query::WebUiStateResponse, String> {
    access.check_admin()?;
    let repo = parse_project_segment(repo)?;
    let confirmed = parse_project_segment(confirm_name).map(|c| c == repo).unwrap_or(false);
    if !confirmed {
        return Err(format!("Type the repository name '{repo}' to confirm the deletion."));
    }
    let folder_id = {
        let _lock = RefLock::acquire()?;
        GasGitStore::delete_repository(&repo)?
    };
    let now = access.now_ms();
    let users = access.acl.forget_repo(&repo, now)?;
    let actor = access.actor();
    access.acl.audit(
        now,
        &actor,
        "repo.delete",
        &format!("{repo} (Drive folder {folder_id} moved to trash; grants removed from {} user(s))", users.len()),
    );
    Ok(query::build_web_ui_state(
        None,
        Some(format!(
            "Repository '{repo}.git' was deleted (moved to the Drive trash; it can be restored from Drive within 30 days)."
        )),
    ))
}

fn denied(error: String) -> String {
    json!({ "ok": false, "error": error }).to_string()
}

/// The repository list as the caller may see it, with their permissions (`viewer`).
fn visible_state(access: &Access, mut state: query::WebUiStateResponse) -> String {
    query::restrict_state(&mut state, |r| access.can_read(r), access.is_admin());
    let viewer = access.viewer(state.repositories.iter().map(|r| r.name.as_str()));
    state.viewer = serde_json::to_value(viewer).ok();
    query::state_json(&state)
}

impl Guest for Component {
    /// The repositories the caller may read, as `WebUiStateResponse` JSON (with `viewer`).
    fn list_repos(credential: Option<String>) -> String {
        let access = access(credential);
        visible_state(&access, query::build_web_ui_state(None, None))
    }

    /// Create an empty repository (needs the create permission) and return the updated state.
    fn create_repo(credential: Option<String>, repo: String, description: Option<String>) -> String {
        let mut access = access(credential);
        if let Err(e) = access.check_create() {
            let mut state = query::build_web_ui_state(None, None);
            state.ok = false;
            state.error = Some(e);
            return visible_state(&access, state);
        }
        let (mut state, created) = query::create_repo_state(&repo, description.as_deref());
        if let Some(name) = created
            && let Err(e) = access.grant_creator(&name)
        {
            state.error = Some(format!("Repository created, but granting you access failed: {e}"));
        }
        visible_state(&access, state)
    }

    /// Commit log with ref decorations (needs read).
    fn get_commits(credential: Option<String>, repo: String) -> String {
        let access = access(credential);
        match gas_git_storage::parse_project_segment(&repo).and_then(|r| access.check_read(&r)) {
            Ok(()) => query::get_commits_json(&repo),
            Err(e) => denied(e),
        }
    }

    /// Create the caller's fork branch (`refs/heads/forks/<email>/<default branch>`), needs `fork`.
    fn create_fork(credential: Option<String>, repo: String) -> String {
        let mut access = access(credential);
        match create_fork(&mut access, &repo) {
            Ok(v) => v.to_string(),
            Err(e) => denied(e),
        }
    }

    /// Delete a repository (administrators only; `confirm_name` must repeat the name).
    fn delete_repo(credential: Option<String>, repo: String, confirm_name: String) -> String {
        let mut access = access(credential);
        match delete_repo(&mut access, &repo, &confirm_name) {
            Ok(state) => visible_state(&access, state),
            Err(e) => {
                let mut state = query::build_web_ui_state(None, None);
                state.ok = false;
                state.error = Some(e);
                visible_state(&access, state)
            }
        }
    }

    /// Diff and tree snapshot of one commit (needs read).
    fn get_commit_detail(credential: Option<String>, repo: String, commit_oid: String) -> String {
        let access = access(credential);
        match gas_git_storage::parse_project_segment(&repo).and_then(|r| access.check_read(&r)) {
            Ok(()) => query::get_commit_detail_json(&repo, &commit_oid),
            Err(e) => denied(e),
        }
    }
}

/// Registers [`Component`] as the implementation of this world's exports (the only `unsafe` besides [`wit`]).
#[allow(unsafe_code)]
mod export {
    use super::Component;
    crate::wit::export!(Component with_types_in crate::wit);
}
