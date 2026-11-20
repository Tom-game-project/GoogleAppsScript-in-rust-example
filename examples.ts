// GAS global functions of the API samples (world `examples`, see wit/examples.wit).
// Bundled only when the component is built with the `examples` feature (make EXAMPLES=1, the default).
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

global.aaa = function(): void {
    const msg = basicExamples.scream("hello world");
    basicExamples.sayHello(msg);
};

global.resource_example = function(): void {
    resourceExamples.resourceExample();
};

global.helloworldExample = function(): void {
    basicExamples.helloworldExample();
};

global.get_script_properties_example = function(): void {
    driveExamples.getScriptPropertiesExample();
};

global.spreadsheet_example = function(): void {
    spreadsheetExamples.spreadsheetExample();
};

global.fff = function(): void {
    console.log(basicExamples.variantFunc00());
};

global.http_request_test = function(): void {
    urlfetchExamples.httpRequestTest();
};

global.utilities_example = function(): void {
    utilitiesExamples.utilitiesExample();
};

global.html_service_example = function(): GoogleAppsScript.HTML.HtmlOutput {
    const out = htmlExamples.htmlServiceExample() as unknown as GasHtmlOutput;
    return out.rawHtmlOutput;
};

global.wasi_showcase_example = function(): void {
    wasiExamples.wasiShowcaseExample();
};
