//! Git storage layer (`GasGitStore`) on Google Drive. World `git-storage`:
//! Drive, Properties, Cache, Logger and `wasi:clocks/system-clock` only.
#![deny(unsafe_code)]

/// WIT bindings of the `git-storage` world: Drive, Properties, Cache, Logger, system clock.
/// Everything this crate can call on the host is generated here; an interface the world does not import has no
/// Rust path, so using it is a compile error. (Interfaces of included worlds are shared with the crates that
/// generated them through `with`, so their types are identical across crates.)
#[allow(unsafe_code)]
pub mod wit {
    wit_bindgen::generate!({
        world: "git-storage",
        path: "../../wit",
        features: ["clocks-timezone"],
        generate_all
    });
}

pub mod pack;
mod store;
pub use pack::{EntryBase, ReceivedEntry, apply_git_delta, read_delta_byte, read_delta_varint};
pub use store::*;
