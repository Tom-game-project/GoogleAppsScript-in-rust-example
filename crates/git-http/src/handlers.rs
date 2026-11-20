//! Git Smart HTTP v1 Server on Google Apps Script powered by `gitoxide`,
//! with Google Drive multi-repository storage and Gleam + Lustre Web UI backend APIs.
//!
//! Supported Git Smart HTTP v1 endpoints (GitHub-style path routing without username):
//! - `GET  /<project_name>.git/info/refs?service=git-upload-pack`  (`git ls-remote`, `git fetch`, `git clone`, `git pull`)
//! - `GET  /<project_name>.git/info/refs?service=git-receive-pack` (`git push` ref discovery)
//! - `POST /<project_name>.git/git-upload-pack`                    (packfile negotiation & transfer)
//! - `POST /<project_name>.git/git-receive-pack`                   (packfile unpack & reference updates)
//!
//! Supported Web UI endpoints (Browser & JSON API):
//! - `GET  /` or `GET /<project_name>.git`                         (Gleam + Lustre Web UI via `HtmlService`)
//! - `GET  ?action=list_repos`                                     (JSON list of repositories in `GIT_DRIVE_FOLDER_ID`)
//! - `POST ?action=create_repo`                                    (Create a new empty `<project_name>.git` repository in Drive)


use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use gix_packetline::blocking_io::encode as pkt_encode;

use crate::*;
use gas_git_repo_query::*;

use crate::args::{GasDoGetEvent, GasDoPostEvent};
use crate::wit::exports::component::gas_git_server::http_handler::WebResponse;
use crate::wit::gas::content_service::{
    gas_content_service,
    gas_text_output::{GasTextOutput, MimeType},
};

pub(crate) fn format_info_refs_output(
    service: &str,
    project_name: &str,
    encoding: &str,
    format: &str,
) -> GasTextOutput {
    let content_type = format!("application/x-{}-advertisement", service);
    match handle_info_refs(service, project_name) {
        Ok(bytes) => {
            if format == "json" {
                let b64 = BASE64_STANDARD.encode(&bytes);
                let env = GasGitResponseEnvelope {
                    ok: true,
                    status: 200,
                    content_type,
                    body_base64: b64,
                    error: None,
                };
                let json = serde_json::to_string(&env).unwrap_or_default();
                gas_content_service::create_text_output(&json).set_mime_type(MimeType::Json)
            } else if encoding == "base64" {
                let b64 = BASE64_STANDARD.encode(&bytes);
                gas_content_service::create_text_output(&b64).set_mime_type(MimeType::Text)
            } else {
                let text = String::from_utf8_lossy(&bytes);
                gas_content_service::create_text_output(&text).set_mime_type(MimeType::Text)
            }
        }
        Err(err) => {
            if format == "json" {
                let env = GasGitResponseEnvelope {
                    ok: false,
                    status: 404,
                    content_type,
                    body_base64: String::new(),
                    error: Some(err),
                };
                let json = serde_json::to_string(&env).unwrap_or_default();
                gas_content_service::create_text_output(&json).set_mime_type(MimeType::Json)
            } else {
                gas_content_service::create_text_output(&format!("ERR {}", err))
                    .set_mime_type(MimeType::Text)
            }
        }
    }
}

/// Handle GAS `doGet(e)` requests.
pub fn handle_do_get(event: &GasDoGetEvent) -> WebResponse {
    if let Some(action) = event.parameter.get("action").map(|s| s.as_str()) {
        match action {
            "list_repos" => {
                let selected = event.parameter.get("repo").cloned();
                let json = list_repos_json(selected);
                return WebResponse::Text(
                    gas_content_service::create_text_output(&json).set_mime_type(MimeType::Json),
                );
            }
            "get_commits" => {
                let repo = event
                    .parameter
                    .get("repo")
                    .or_else(|| event.parameter.get("project_name"))
                    .map(|s| s.as_str())
                    .unwrap_or("");
                let json = get_commits_json(repo);
                return WebResponse::Text(
                    gas_content_service::create_text_output(&json).set_mime_type(MimeType::Json),
                );
            }
            "get_commit_detail" => {
                let repo = event
                    .parameter
                    .get("repo")
                    .or_else(|| event.parameter.get("project_name"))
                    .map(|s| s.as_str())
                    .unwrap_or("");
                let commit_oid = event
                    .parameter
                    .get("commit")
                    .or_else(|| event.parameter.get("commit_oid"))
                    .or_else(|| event.parameter.get("oid"))
                    .map(|s| s.as_str())
                    .unwrap_or("");
                let json = get_commit_detail_json(repo, commit_oid);
                return WebResponse::Text(
                    gas_content_service::create_text_output(&json).set_mime_type(MimeType::Json),
                );
            }
            "create_repo" => {
                // State-changing operations are never accepted over GET: a cross-site `<img src=...>`
                // would otherwise create repositories with the deploying user's credentials (CSRF).
                // The Web UI uses `google.script.run.git_create_repo` or `POST ?action=create_repo`.
                return WebResponse::Text(
                    gas_content_service::create_text_output(
                        r#"{"ok":false,"error":"create_repo requires POST"}"#,
                    )
                    .set_mime_type(MimeType::Json),
                );
            }
            _ => {}
        }
    }

    let req_path = extract_request_path(event, None);
    let encoding = event
        .parameter
        .get("encoding")
        .map(|s| s.as_str())
        .unwrap_or("raw");
    let format = event
        .parameter
        .get("format")
        .map(|s| s.as_str())
        .unwrap_or("text");
    let explicit_service = event.parameter.get("service").map(|s| s.as_str());

    match parse_git_path(&req_path) {
        Ok(GitRoute::InfoRefs { project_name }) => {
            let service = explicit_service.unwrap_or("git-upload-pack");
            WebResponse::Text(format_info_refs_output(
                service,
                &project_name,
                encoding,
                format,
            ))
        }
        Ok(GitRoute::UploadPack { project_name }) => WebResponse::Text(format_info_refs_output(
            "git-upload-pack",
            &project_name,
            encoding,
            format,
        )),
        Ok(GitRoute::ReceivePack { project_name }) => WebResponse::Text(format_info_refs_output(
            "git-receive-pack",
            &project_name,
            encoding,
            format,
        )),
        Ok(GitRoute::WebUiRepo { project_name }) => {
            if let Some(service) = explicit_service {
                WebResponse::Text(format_info_refs_output(
                    service,
                    &project_name,
                    encoding,
                    format,
                ))
            } else {
                let trailing_slash = req_path.len() > 1 && req_path.ends_with('/');
                handle_commit_browser_get(
                    event,
                    &project_name,
                    "",
                    &[],
                    trailing_slash,
                    encoding,
                    format,
                )
            }
        }
        Ok(GitRoute::CommitBrowser {
            project_name,
            commit_ref,
            subpath,
            trailing_slash,
        }) => handle_commit_browser_get(
            event,
            &project_name,
            &commit_ref,
            &subpath,
            trailing_slash,
            encoding,
            format,
        ),
        Ok(GitRoute::WebUiRoot) => {
            if let Some(service) = explicit_service {
                let msg = format!(
                    "ERR Missing repository name in URL path for service '{}'. Use gas::https://script.google.com/macros/s/<ID>/exec/<project_name>.git",
                    service
                );
                WebResponse::Text(
                    gas_content_service::create_text_output(&msg).set_mime_type(MimeType::Text),
                )
            } else {
                WebResponse::Html(render_web_ui_html(None))
            }
        }
        Err(err) => {
            if explicit_service.is_some() || format == "json" {
                WebResponse::Text(
                    gas_content_service::create_text_output(&format!("ERR {}", err))
                        .set_mime_type(MimeType::Text),
                )
            } else {
                let title = "404 Not Found - Invalid URL Path (Not a Raw File)";
                let html = render_not_found_error_document(
                    title,
                    &req_path,
                    &err,
                    None,
                );
                WebResponse::Html(
                    sandboxed_html_output(html, title),
                )
            }
        }
    }
}

/// Handle a GAS `doPost(e)` event for Web UI APIs and Git Smart HTTP v1 (`git-upload-pack` / `git-receive-pack`).
pub fn handle_do_post(event: &mut GasDoPostEvent) -> GasTextOutput {
    let raw_contents = event
        .post_data
        .take()
        .map(|p| p.contents)
        .unwrap_or_default();

    let is_direct_req_encoding = event
        .parameter
        .get("req_encoding")
        .map(|s| s == "base64" || s == "raw")
        .unwrap_or(false);

    let parsed_env: Option<GasGitPostEnvelope> = if !is_direct_req_encoding
        && raw_contents.trim_start().starts_with('{')
    {
        serde_json::from_str(&raw_contents).ok()
    } else {
        None
    };

    let action = parsed_env
        .as_ref()
        .and_then(|e| e.action.as_deref())
        .or_else(|| event.parameter.get("action").map(|s| s.as_str()));

    if let Some(act) = action {
        match act {
            "list_repos" => {
                let json = list_repos_json(None);
                return gas_content_service::create_text_output(&json)
                    .set_mime_type(MimeType::Json);
            }
            "get_commits" => {
                let repo = parsed_env
                    .as_ref()
                    .and_then(|e| e.project_name.as_deref().or(e.repo.as_deref()))
                    .or_else(|| {
                        event
                            .parameter
                            .get("project_name")
                            .or_else(|| event.parameter.get("repo"))
                            .map(|s| s.as_str())
                    })
                    .unwrap_or("");
                let json = get_commits_json(repo);
                return gas_content_service::create_text_output(&json)
                    .set_mime_type(MimeType::Json);
            }
            "get_commit_detail" => {
                let repo = parsed_env
                    .as_ref()
                    .and_then(|e| e.project_name.as_deref().or(e.repo.as_deref()))
                    .or_else(|| {
                        event
                            .parameter
                            .get("project_name")
                            .or_else(|| event.parameter.get("repo"))
                            .map(|s| s.as_str())
                    })
                    .unwrap_or("");
                let commit_oid = parsed_env
                    .as_ref()
                    .and_then(|e| e.commit_oid.as_deref())
                    .or_else(|| {
                        event
                            .parameter
                            .get("commit")
                            .or_else(|| event.parameter.get("commit_oid"))
                            .or_else(|| event.parameter.get("oid"))
                            .map(|s| s.as_str())
                    })
                    .unwrap_or("");
                let json = get_commit_detail_json(repo, commit_oid);
                return gas_content_service::create_text_output(&json)
                    .set_mime_type(MimeType::Json);
            }
            "create_repo" => {
                let repo_name = parsed_env
                    .as_ref()
                    .and_then(|e| e.project_name.as_deref().or(e.repo.as_deref()))
                    .or_else(|| {
                        event
                            .parameter
                            .get("project_name")
                            .or_else(|| event.parameter.get("repo"))
                            .map(|s| s.as_str())
                    })
                    .unwrap_or("");
                let description = parsed_env
                    .as_ref()
                    .and_then(|e| e.description.as_deref())
                    .or_else(|| event.parameter.get("description").map(|s| s.as_str()));
                let json = create_repo_json(repo_name, description);
                return gas_content_service::create_text_output(&json)
                    .set_mime_type(MimeType::Json);
            }
            _ => {}
        }
    }

    let req_path = extract_request_path(
        event,
        parsed_env.as_ref().and_then(|e| e.git_path.as_deref()),
    );
    let explicit_service: Option<String> = parsed_env
        .as_ref()
        .and_then(|e| e.service.clone())
        .or_else(|| event.parameter.get("service").cloned());

    let response_encoding: String = parsed_env
        .as_ref()
        .and_then(|e| e.encoding.clone())
        .or_else(|| event.parameter.get("encoding").cloned())
        .unwrap_or_else(|| "base64".to_string());

    let format: String = event
        .parameter
        .get("format")
        .cloned()
        .unwrap_or_else(|| "text".to_string());

    let req_bytes: Vec<u8> =
        if let Some(mut env) = parsed_env {
            let b64 = env.body_base64.take().unwrap_or_default();
            drop(env);
            drop(raw_contents);
            BASE64_STANDARD.decode(b64.trim().as_bytes()).unwrap_or_default()
        } else if event.parameter.get("req_encoding").map(|s| s.as_str()) == Some("raw") {
            raw_contents.into_bytes()
        } else if event.parameter.get("req_encoding").map(|s| s.as_str()) == Some("base64") {
            let decoded = BASE64_STANDARD
                .decode(raw_contents.trim().as_bytes())
                .unwrap_or_default();
            drop(raw_contents);
            decoded
        } else {
            let trimmed = raw_contents.trim();
            if !trimmed.is_empty() && !trimmed.starts_with("00") {
                let decoded = BASE64_STANDARD
                    .decode(trimmed.as_bytes())
                    .unwrap_or_else(|_| raw_contents.as_bytes().to_vec());
                drop(raw_contents);
                decoded
            } else {
                raw_contents.into_bytes()
            }
        };

    let explicit_svc_str = explicit_service.as_deref();
    let (service, result) = match parse_git_path(&req_path) {
        Ok(GitRoute::UploadPack { project_name }) => (
            "git-upload-pack",
            handle_upload_pack(&req_bytes, &project_name),
        ),
        Ok(GitRoute::ReceivePack { project_name }) => (
            "git-receive-pack",
            handle_receive_pack(&req_bytes, &project_name),
        ),
        Ok(GitRoute::WebUiRepo { project_name }) | Ok(GitRoute::InfoRefs { project_name }) => {
            let svc = explicit_svc_str.unwrap_or("git-upload-pack");
            let res = match svc {
                "git-upload-pack" => handle_upload_pack(&req_bytes, &project_name),
                "git-receive-pack" => handle_receive_pack(&req_bytes, &project_name),
                other => Err(format!("Unsupported POST service '{}'", other)),
            };
            (svc, res)
        }
        Ok(GitRoute::CommitBrowser { .. }) => (
            explicit_svc_str.unwrap_or("git-upload-pack"),
            Err("Unsupported Git POST path".to_string()),
        ),
        Ok(GitRoute::WebUiRoot) => (
            explicit_svc_str.unwrap_or("git-upload-pack"),
            Err(
                "Missing repository name in URL path. Expected /<project_name>.git/git-upload-pack or /<project_name>.git/git-receive-pack"
                    .to_string(),
            ),
        ),
        Err(err) => (explicit_svc_str.unwrap_or("git-upload-pack"), Err(err)),
    };
    drop(req_bytes);

    let content_type = format!("application/x-{}-result", service);
    match result {
        Ok(res_bytes) => {
            let b64 = BASE64_STANDARD.encode(&res_bytes);
            if format == "json" {
                let env = GasGitResponseEnvelope {
                    ok: true,
                    status: 200,
                    content_type,
                    body_base64: b64,
                    error: None,
                };
                let json = serde_json::to_string(&env).unwrap_or_default();
                gas_content_service::create_text_output(&json).set_mime_type(MimeType::Json)
            } else if response_encoding == "raw" {
                let text = String::from_utf8_lossy(&res_bytes);
                gas_content_service::create_text_output(&text).set_mime_type(MimeType::Text)
            } else {
                gas_content_service::create_text_output(&b64).set_mime_type(MimeType::Text)
            }
        }
        Err(err) => {
            let mut err_pkt = Vec::new();
            let _ = pkt_encode::error_to_write(err.as_bytes(), &mut err_pkt);
            let b64 = BASE64_STANDARD.encode(&err_pkt);
            if format == "json" {
                let env = GasGitResponseEnvelope {
                    ok: false,
                    status: 500,
                    content_type,
                    body_base64: b64,
                    error: Some(err),
                };
                let json = serde_json::to_string(&env).unwrap_or_default();
                gas_content_service::create_text_output(&json).set_mime_type(MimeType::Json)
            } else {
                gas_content_service::create_text_output(&b64).set_mime_type(MimeType::Text)
            }
        }
    }
}

