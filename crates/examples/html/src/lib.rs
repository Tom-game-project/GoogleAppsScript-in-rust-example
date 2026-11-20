//! GAS API sample `html-examples`: HtmlService. (world `html-examples-command`).
#![deny(unsafe_code)]

/// WIT bindings of the `html-examples-command` world: the only host services this sample can reach.
#[allow(unsafe_code)]
mod wit {
    wit_bindgen::generate!({
        world: "html-examples-command",
        path: "../../../wit",
        features: ["clocks-timezone"],
        generate_all
    });
}

use crate::wit::exports::component::gas_git_server::html_examples::*;

struct Component;

/// `html-examples`: HtmlService.
impl Guest for Component {
    fn html_service_example() -> GasHtmlOutput {
        use crate::wit::gas::html_service::{
            gas_html_output::{HtmlSource, SandboxMode},
            gas_html_service,
        };

        let html = HtmlSource::Html("<h1>Hello from Rust Wasm Component</h1>".to_string());
        gas_html_service::create_html_output(Some(html))
            .set_title("Rust GAS App")
            .set_sandbox_mode(SandboxMode::Iframe)
    }
}

#[allow(unsafe_code)]
mod export {
    use super::Component;
    crate::wit::export!(Component with_types_in crate::wit);
}
