//! Gleam + Lustre Web UI page (`index` HTML file) served through HtmlService.



use crate::*;
use gas_git_repo_query::*;

use crate::wit::gas::html_service::{
    gas_html_output::{GasHtmlOutput, HtmlSource, SandboxMode, XFrameOptionsMode},
    gas_html_service,
};

/// Name of the GAS project HTML file holding the bundled Web UI (`dist/index.html`, uploaded by `clasp push`).
pub(crate) const WEB_UI_HTML_FILE: &str = "index";

/// Wrap an HTML string in a sandboxed `HtmlOutput`.
/// `XFrameOptionsMode::DefaultMode` keeps GAS's anti-clickjacking `X-Frame-Options` header, so third-party
/// sites cannot frame the Web UI (e.g. to trick the owner into clicking "Create repository").
pub(crate) fn sandboxed_html_output(html: String, title: &str) -> GasHtmlOutput {
    gas_html_service::create_html_output(Some(HtmlSource::Html(html)))
        .set_title(title)
        .set_sandbox_mode(SandboxMode::Iframe)
        .set_x_frame_options_mode(XFrameOptionsMode::DefaultMode)
}

/// Render the Gleam + Lustre Web UI HTML output with hydrated initial state.
///
/// The UI bundle is read from the GAS project's `index.html` file (pushed from `dist/index.html`) instead of
/// being embedded with `include_str!`: this keeps ~100 KB of HTML out of the Wasm binary (smaller Base64
/// payload and faster `WebAssembly.Module` compilation on *every* GAS request), and UI edits no longer force
/// a fat-LTO relink of the Rust crate.
///
/// The embedded initial state only lists what the caller may read (identified by the Google session: a page
/// load carries no token). Users signed in with a login code or token get their list from `git_list_repos`.
pub fn render_web_ui_html(access: &gas_git_auth::Access, selected_project: Option<String>) -> GasHtmlOutput {
    let template = gas_html_service::create_html_output_from_file(WEB_UI_HTML_FILE).get_content();
    if !template.contains("</head>") {
        let html = render_not_found_error_document(
            "Web UI is not deployed",
            "/",
            "The GAS project file 'index.html' is missing. Run `make push` to upload dist/index.html.",
            None,
        );
        return sandboxed_html_output(html, "GAS Git Server");
    }
    let state = visible_state(access, build_web_ui_state(selected_project, None));
    let initial_state_json = state_json(&state).replace("</", "<\\/");
    let state_script = format!(
        "<script>window.__GAS_GIT_INITIAL_STATE__ = {};</script>\n</head>",
        initial_state_json
    );
    let html_str = template.replacen("</head>", &state_script, 1);
    sandboxed_html_output(html_str, "GAS Git Server")
}

