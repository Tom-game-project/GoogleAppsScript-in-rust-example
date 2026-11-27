//! The deployed GAS component (world `gas-app`, or `git-server` without the `examples` feature).
//!
//! This crate has no WIT bindings and no logic of its own: every exported interface is implemented — and
//! registered with `export!` — by the crate of its world (`crates/`), and linking them here composes the
//! component. Its imports are therefore exactly the union of what those crates use.
//!
//! | world                      | crate                    |
//! | :------------------------- | :----------------------- |
//! | `git-storage`              | `gas-git-storage`        |
//! | `git-auth`                 | `gas-git-auth`           |
//! | `git-repo-query`           | `gas-git-repo-query`     |
//! | `git-http-service`         | `gas-git-http`           |
//! | `git-repo-api-service`     | `gas-git-repo-api`       |
//! | `git-admin-command`        | `gas-git-admin`          |
//! | `git-login-service`        | `gas-git-login`          |
//! | `git-access-admin-service` | `gas-git-access-admin`   |
//! | `*-examples-command`       | `gas-example-*`          |
#![forbid(unsafe_code)]

use gas_git_access_admin as _;
use gas_git_admin as _;
use gas_git_http as _;
use gas_git_login as _;
use gas_git_repo_api as _;

#[cfg(feature = "examples")]
mod examples {
    use gas_example_basic as _;
    use gas_example_drive as _;
    use gas_example_html as _;
    use gas_example_resource as _;
    use gas_example_spreadsheet as _;
    use gas_example_urlfetch as _;
    use gas_example_utilities as _;
    use gas_example_wasi as _;
}
