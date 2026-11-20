//! GAS API sample `urlfetch-examples`: UrlFetchApp. (world `urlfetch-examples-command`).
#![deny(unsafe_code)]

/// WIT bindings of the `urlfetch-examples-command` world: the only host services this sample can reach.
#[allow(unsafe_code)]
mod wit {
    wit_bindgen::generate!({
        world: "urlfetch-examples-command",
        path: "../../../wit",
        features: ["clocks-timezone"],
        generate_all
    });
}

use crate::wit::exports::component::gas_git_server::urlfetch_examples::*;
use crate::wit::gas::logger::logger;

struct Component;

/// `urlfetch-examples`: UrlFetchApp.
impl Guest for Component {
    fn http_request_test() {
        use crate::wit::gas::urlfetchapp::gas_url_fetch_app;

        let res = gas_url_fetch_app::fetch("https://jsonplaceholder.typicode.com/posts/1", None);
        logger::log(&res.get_content_text(None));
    }
}

#[allow(unsafe_code)]
mod export {
    use super::Component;
    crate::wit::export!(Component with_types_in crate::wit);
}
