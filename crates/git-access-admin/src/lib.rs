//! Access control administration (world `git-access-admin-service`, export `access-admin`): users and their
//! per-repository permissions, repository visibility, server settings, access tokens and the audit log.
//! Administrators only. Host services: `git-auth` + MailApp (invitations) + ScriptApp (URL in invitations).
#![deny(unsafe_code)]

/// WIT bindings of the `git-access-admin-service` world: git-auth + MailApp + ScriptApp.
/// Everything this crate can call on the host is generated here; an interface the world does not import has no
/// Rust path, so using it is a compile error. (Interfaces of included worlds are shared with the crates that
/// generated them through `with`, so their types are identical across crates.)
#[allow(unsafe_code)]
pub mod wit {
    wit_bindgen::generate!({
        world: "git-access-admin-service",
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

mod admin;

/// Registers [`admin::Component`] as the implementation of this world's exports (the only `unsafe` besides
/// [`wit`]).
#[allow(unsafe_code)]
mod export {
    use crate::admin::Component;
    crate::wit::export!(Component with_types_in crate::wit);
}
