//! `doGet` / `doPost` service (world `git-http-service`, export `http-handler`):
//! Git Smart HTTP (info/refs, upload-pack, receive-pack), the Web UI page, the commit browser and the
//! `?action=` JSON API. Host services: `git-repo-query` + `git-auth` + ContentService, HtmlService, LockService.
//! Every route checks the caller's permission (`gas_git_auth::Access`) before touching a repository.
#![deny(unsafe_code)]

/// WIT bindings of the `git-http-service` world: git-repo-query + git-auth + ContentService, HtmlService,
/// LockService.
/// Everything this crate can call on the host is generated here; an interface the world does not import has no
/// Rust path, so using it is a compile error. (Interfaces of included worlds are shared with the crates that
/// generated them through `with`, so their types are identical across crates.)
#[allow(unsafe_code)]
pub mod wit {
    wit_bindgen::generate!({
        world: "git-http-service",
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
            "gas:script-app/gas-script-types@0.1.0-alpha": gas_git_repo_query::wit::gas::script_app::gas_script_types,
            "gas:script-app/gas-script-app@0.1.0-alpha": gas_git_repo_query::wit::gas::script_app::gas_script_app,
            "gas:session/gas-session@0.1.0-alpha": gas_git_auth::wit::gas::session::gas_session,
            "gas:utilities/gas-utilities@0.1.0-alpha": gas_git_auth::wit::gas::utilities::gas_utilities,
        },
        generate_all
    });
}

/// GAS `doGet(e)` / `doPost(e)` event payloads (public: part of this crate's request API).
pub mod args;
mod commit_browser;
mod handlers;
mod routing;
mod smart_http;
pub mod upload_pack;
mod web_ui;

pub(crate) use commit_browser::*;
pub(crate) use handlers::*;
pub(crate) use routing::*;
pub(crate) use smart_http::*;
pub(crate) use web_ui::*;

use crate::args::{GasDoGetEvent, GasDoPostEvent};
use crate::wit::exports::component::gas_git_server::http_handler::{Guest, WebResponse};
use crate::wit::gas::content_service::{
    gas_content_service,
    gas_text_output::{GasTextOutput, MimeType},
};

struct Component;

fn plain_text(msg: &str) -> GasTextOutput {
    gas_content_service::create_text_output(msg).set_mime_type(MimeType::Text)
}

impl Guest for Component {
    fn do_get(event_json: String) -> WebResponse {
        let event = match serde_json::from_str::<GasDoGetEvent>(&event_json) {
            Ok(ev) => ev,
            Err(e) => return WebResponse::Text(plain_text(&format!("failed to parse: {}", e))),
        };
        drop(event_json);
        handle_do_get(&event)
    }

    fn do_post(event_json: String) -> GasTextOutput {
        let mut event = match serde_json::from_str::<GasDoPostEvent>(&event_json) {
            Ok(ev) => ev,
            Err(e) => return plain_text(&format!("failed to parse post: {}", e)),
        };
        drop(event_json);
        handle_do_post(&mut event)
    }
}

/// Registers [`Component`] as the implementation of this world's exports (the only `unsafe` besides [`wit`]).
#[allow(unsafe_code)]
mod export {
    use super::Component;
    crate::wit::export!(Component with_types_in crate::wit);
}
