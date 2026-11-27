//! Authentication and authorization layer (world `git-auth`): who is calling, and what they may do.
//!
//! - [`Access::resolve`] identifies the caller from a credential (access token `gast_…` / login session
//!   `gass_…`) or the Google session (`Session.getActiveUser()`, available for the owner and users of the same
//!   Workspace domain), and loads the access control list from Script Properties.
//! - [`Access`] answers per-repository read / write, repository creation and administration checks.
//! - [`policy`] is the pure permission logic (unit-tested on the host).
//!
//! Host services: Properties, Cache, Session, Utilities (SHA-256, random UUIDs), `wasi:clocks/system-clock`.
//! The crate depends on `gas-git-storage` only to share the bindings of those interfaces (`with`) and for
//! `parse_project_segment`; it does not use Drive.
#![deny(unsafe_code)]

/// WIT bindings of the `git-auth` world: Properties, Cache, Session, Utilities, system clock.
/// Everything this crate can call on the host is generated here; an interface the world does not import has no
/// Rust path, so using it is a compile error. (Interfaces of included worlds are shared with the crates that
/// generated them through `with`, so their types are identical across crates.)
#[allow(unsafe_code)]
pub mod wit {
    wit_bindgen::generate!({
        world: "git-auth",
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
        },
        generate_all
    });
}

mod access;
mod acl;
mod host;
pub mod policy;
mod secrets;

pub use access::*;
pub use acl::*;
pub use host::{now_ms, owner_email};
pub use policy::*;
pub use secrets::*;
