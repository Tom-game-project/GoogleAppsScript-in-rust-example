//! GAS API sample `drive-examples`: PropertiesService + DriveApp. (world `drive-examples-command`).
#![deny(unsafe_code)]

/// WIT bindings of the `drive-examples-command` world: the only host services this sample can reach.
#[allow(unsafe_code)]
mod wit {
    wit_bindgen::generate!({
        world: "drive-examples-command",
        path: "../../../wit",
        features: ["clocks-timezone"],
        generate_all
    });
}

use crate::wit::exports::component::gas_git_server::drive_examples::*;
use crate::wit::gas::logger::logger;

struct Component;

/// `drive-examples`: PropertiesService + DriveApp.
impl Guest for Component {
    fn get_script_properties_example() {
        use crate::wit::gas::drive_app::gas_drive_app;
        use crate::wit::gas::property::properties_service;

        let key = "FILE_ID";
        let Some(value) = properties_service::get_script_properties().get_property(key) else {
            logger::log(&format!("no such key: {}", key));
            return;
        };
        logger::log(&format!("key - {} : value - {}", key, value));
        logger::log(&format!("storage used: {}", gas_drive_app::get_storage_used()));

        let Some(file) = gas_drive_app::get_file_by_id(&value) else {
            logger::log(&format!("no such file {}", value));
            return;
        };
        logger::log(&format!("file name: {}", &file.get_name()));

        let blob = file.get_blob();
        let mut buf = blob.get_bytes();
        logger::log(&format!("byte {:?}", buf));
        buf.push(10);
        blob.set_bytes(&buf);
        file.set_content(&blob.get_data_as_string(None));
        logger::log("Success to set file");
    }
}

#[allow(unsafe_code)]
mod export {
    use super::Component;
    crate::wit::export!(Component with_types_in crate::wit);
}
