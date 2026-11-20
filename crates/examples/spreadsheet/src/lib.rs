//! GAS API sample `spreadsheet-examples`: PropertiesService + SpreadsheetApp. (world `spreadsheet-examples-command`).
#![deny(unsafe_code)]

/// WIT bindings of the `spreadsheet-examples-command` world: the only host services this sample can reach.
#[allow(unsafe_code)]
mod wit {
    wit_bindgen::generate!({
        world: "spreadsheet-examples-command",
        path: "../../../wit",
        features: ["clocks-timezone"],
        generate_all
    });
}

use crate::wit::exports::component::gas_git_server::spreadsheet_examples::*;
use crate::wit::gas::logger::logger;

struct Component;

/// `spreadsheet-examples`: PropertiesService + SpreadsheetApp.
impl Guest for Component {
    fn spreadsheet_example() {
        use crate::wit::gas::property::properties_service;
        use crate::wit::gas::spreadsheet_app::{gas_range::CellValue, gas_spreadsheet_app};

        let key = "SPREADSHEET_ID";
        let Some(value) = properties_service::get_script_properties().get_property(key) else {
            logger::log(&format!("no such key: {}", key));
            return;
        };
        let Some(spreadsheet) = gas_spreadsheet_app::open_by_id(&value) else {
            logger::log("no such spreadsheet");
            return;
        };
        logger::log(&format!("spreadsheet opened! spreadsheet id:{}", value));

        let sheet_name = "sheet1";
        let Some(sheet) = spreadsheet.get_sheet_by_name(sheet_name) else {
            logger::log(&format!("no such sheet name {}", sheet_name));
            return;
        };
        logger::log("sheet opened!");
        for row in sheet.get_data_range().get_values() {
            for cell in row {
                match cell {
                    CellValue::Empty => logger::log("Empty"),
                    CellValue::StringValue(s) => logger::log(&format!("string {}", s)),
                    CellValue::NumberValue(n) => logger::log(&format!("number {}", n)),
                    CellValue::BooleanValue(b) => logger::log(&format!("boolean {:?}", b)),
                    CellValue::DateValue(d) => logger::log(&format!("date {:?}", d)),
                    #[allow(unreachable_patterns)]
                    _ => logger::log("otherwise"),
                }
            }
        }
    }
}

#[allow(unsafe_code)]
mod export {
    use super::Component;
    crate::wit::export!(Component with_types_in crate::wit);
}
