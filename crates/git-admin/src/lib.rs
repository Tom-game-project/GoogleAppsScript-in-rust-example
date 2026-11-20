//! Commands run by hand from the GAS editor (world `git-admin-command`, export `repo-admin`).
//! Host services: `git-storage` only.
#![deny(unsafe_code)]

/// WIT bindings of the `git-admin-command` world: git-storage only.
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
        },
        generate_all
    });
}

use crate::wit::exports::component::gas_git_server::repo_admin::Guest;
use gas_git_storage::GasGitStore;
use gas_git_storage::wit::gas::logger::logger;

struct Component;

impl Guest for Component {
    /// Create an empty repository in the Drive folder (no initial commit), e.g. `git_init_repo('my-project')`.
    fn init_repo(repo: Option<String>) -> String {
        let msg = match repo.as_deref().filter(|s| !s.trim().is_empty()) {
            None => "Repository name is required (e.g. git_init_repo('my-project'))".to_string(),
            Some(repo_name) => match GasGitStore::create_repository(repo_name, None) {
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
}

/// Registers [`Component`] as the implementation of this world's exports (the only `unsafe` besides [`wit`]).
#[allow(unsafe_code)]
mod export {
    use super::Component;
    crate::wit::export!(Component with_types_in crate::wit);
}
