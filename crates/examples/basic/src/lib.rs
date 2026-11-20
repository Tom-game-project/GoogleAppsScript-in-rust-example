//! GAS API sample `basic-examples`: Logger only. (world `basic-examples-command`).
#![deny(unsafe_code)]

/// WIT bindings of the `basic-examples-command` world: the only host services this sample can reach.
#[allow(unsafe_code)]
mod wit {
    wit_bindgen::generate!({
        world: "basic-examples-command",
        path: "../../../wit",
        features: ["clocks-timezone"],
        generate_all
    });
}

use crate::wit::exports::component::gas_git_server::basic_examples::*;
use crate::wit::gas::logger::logger;

struct Component;

/// `basic-examples`: Logger only.
impl Guest for Component {
    fn scream(input: String) -> String {
        let mut s = input.to_uppercase();
        s.push_str("!!1!");
        s
    }

    fn say_hello(s: String) {
        logger::log(&format!("+++ {} +++", &s));
        logger::log(&logger::get_log());
    }

    fn helloworld_example() {
        logger::log("hello world");
    }

    fn variant_func00() -> CellValue {
        CellValue::StringValue("hello world".to_string())
    }
}

#[allow(unsafe_code)]
mod export {
    use super::Component;
    crate::wit::export!(Component with_types_in crate::wit);
}
