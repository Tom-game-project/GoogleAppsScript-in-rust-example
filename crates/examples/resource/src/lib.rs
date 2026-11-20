//! GAS API sample `resource-examples`: a WIT resource implemented by the JS host. (world `resource-examples-command`).
#![deny(unsafe_code)]

/// WIT bindings of the `resource-examples-command` world: the only host services this sample can reach.
#[allow(unsafe_code)]
mod wit {
    wit_bindgen::generate!({
        world: "resource-examples-command",
        path: "../../../wit",
        features: ["clocks-timezone"],
        generate_all
    });
}

use crate::wit::exports::component::gas_git_server::resource_examples::*;
use crate::wit::gas::logger::logger;

struct Component;

/// `resource-examples`: a WIT resource implemented by the JS host.
impl Guest for Component {
    fn resource_example() {
        use crate::wit::example::resouceex::example_resource::ExampleList;

        let a = ExampleList::new();
        a.append("hello").append("world");
        logger::log(&format!("hello world {}", a.to_string()));
    }
}

#[allow(unsafe_code)]
mod export {
    use super::Component;
    crate::wit::export!(Component with_types_in crate::wit);
}
