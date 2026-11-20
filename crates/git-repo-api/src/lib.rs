//! `google.script.run` API of the Web UI (world `git-repo-api-service`, export `repo-api`).
//! Host services: `git-repo-query` only. Every function returns JSON.
#![deny(unsafe_code)]

/// WIT bindings of the `git-repo-api-service` world: git-repo-query only.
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
        },
        generate_all
    });
}

use crate::wit::exports::component::gas_git_server::repo_api::Guest;
use gas_git_repo_query as query;

struct Component;

impl Guest for Component {
    /// All repositories in the Drive folder, as `WebUiStateResponse` JSON.
    fn list_repos() -> String {
        query::list_repos_json(None)
    }

    /// Create an empty repository and return the updated `WebUiStateResponse` JSON.
    fn create_repo(repo: String, description: Option<String>) -> String {
        query::create_repo_json(&repo, description.as_deref())
    }

    /// Commit log with ref decorations.
    fn get_commits(repo: String) -> String {
        query::get_commits_json(&repo)
    }

    /// Diff and tree snapshot of one commit.
    fn get_commit_detail(repo: String, commit_oid: String) -> String {
        query::get_commit_detail_json(&repo, &commit_oid)
    }
}

/// Registers [`Component`] as the implementation of this world's exports (the only `unsafe` besides [`wit`]).
#[allow(unsafe_code)]
mod export {
    use super::Component;
    crate::wit::export!(Component with_types_in crate::wit);
}
