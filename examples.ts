// GAS global functions of the API samples (world `examples`, see wit/examples.wit).
// Bundled only when the component is built with the `examples` feature (make EXAMPLES=1, the default).
//
// Web app visitors can call every global function through google.script.run, and these samples read script
// properties, create Drive / Spreadsheet files and fetch URLs as the owner. Each one therefore runs only for
// the owner signed in with their Google session (the GAS editor); deploy publicly with `make EXAMPLES=0`.
import {
    basicExamples,
    resourceExamples,
    driveExamples,
    spreadsheetExamples,
    urlfetchExamples,
    utilitiesExamples,
    htmlExamples,
    wasiExamples,
} from "./target/jco/GoogleAppsScript_in_rust_example.js";

import { GasHtmlOutput } from "./js/gas-html-service-output";

interface GasExamplesGlobal {
    aaa: () => void;
    resource_example: () => void;
    helloworldExample: () => void;
    get_script_properties_example: () => void;
    spreadsheet_example: () => void;
    fff: () => void;
    http_request_test: () => void;
    utilities_example: () => void;
    html_service_example: () => GoogleAppsScript.HTML.HtmlOutput;
    wasi_showcase_example: () => void;
}

declare const global: GasExamplesGlobal;

function requireOwner(): void {
    const active = Session.getActiveUser().getEmail();
    if (!active || active !== Session.getEffectiveUser().getEmail()) {
        throw new Error("GAS API samples can only be run by the script owner (from the GAS editor).");
    }
}

global.aaa = function(): void {
    requireOwner();
    const msg = basicExamples.scream("hello world");
    basicExamples.sayHello(msg);
};

global.resource_example = function(): void {
    requireOwner();
    resourceExamples.resourceExample();
};

global.helloworldExample = function(): void {
    requireOwner();
    basicExamples.helloworldExample();
};

global.get_script_properties_example = function(): void {
    requireOwner();
    driveExamples.getScriptPropertiesExample();
};

global.spreadsheet_example = function(): void {
    requireOwner();
    spreadsheetExamples.spreadsheetExample();
};

global.fff = function(): void {
    requireOwner();
    console.log(basicExamples.variantFunc00());
};

global.http_request_test = function(): void {
    requireOwner();
    urlfetchExamples.httpRequestTest();
};

global.utilities_example = function(): void {
    requireOwner();
    utilitiesExamples.utilitiesExample();
};

global.html_service_example = function(): GoogleAppsScript.HTML.HtmlOutput {
    requireOwner();
    const out = htmlExamples.htmlServiceExample() as unknown as GasHtmlOutput;
    return out.rawHtmlOutput;
};

global.wasi_showcase_example = function(): void {
    requireOwner();
    wasiExamples.wasiShowcaseExample();
};
