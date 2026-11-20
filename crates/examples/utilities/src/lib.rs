//! GAS API sample `utilities-examples`: Utilities (UUID / Base64 / digest). (world `utilities-examples-command`).
#![deny(unsafe_code)]

/// WIT bindings of the `utilities-examples-command` world: the only host services this sample can reach.
#[allow(unsafe_code)]
mod wit {
    wit_bindgen::generate!({
        world: "utilities-examples-command",
        path: "../../../wit",
        features: ["clocks-timezone"],
        generate_all
    });
}

use crate::wit::exports::component::gas_git_server::utilities_examples::*;
use crate::wit::gas::logger::logger;

struct Component;

/// `utilities-examples`: Utilities (UUID / Base64 / digest).
impl Guest for Component {
    fn utilities_example() {
        use crate::wit::gas::utilities::gas_utilities::{
            self, BinaryOrStringInput, DigestAlgorithm,
        };

        let uuid = gas_utilities::get_uuid();
        let encoded = gas_utilities::base64_encode(&BinaryOrStringInput::Text(
            "Hello GAS from Rust!".to_string(),
        ));
        let decoded = gas_utilities::base64_decode(&encoded, None);
        let digest = gas_utilities::compute_digest(
            DigestAlgorithm::Sha256,
            &BinaryOrStringInput::Bytes(decoded),
        );
        logger::log(&format!(
            "uuid={}, base64={}, sha256_len={}",
            uuid,
            encoded,
            digest.len()
        ));
    }
}

#[allow(unsafe_code)]
mod export {
    use super::Component;
    crate::wit::export!(Component with_types_in crate::wit);
}
