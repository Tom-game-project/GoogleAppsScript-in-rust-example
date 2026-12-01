//! nginx-autoindex-style commit / directory / file browser (`/<project>.git/<commit>/<path>`).


use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use gix_hash::ObjectId;
use gix_object::{Kind as ObjectKind, ObjectRef, bstr::ByteSlice};

use crate::*;
use gas_git_repo_query::*;
use gas_git_storage::*;

use crate::wit::gas::content_service::{
    gas_content_service,
    gas_text_output::MimeType,
};

/// Output produced by the nginx-autoindex-style commit/directory/file browser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitBrowserOutput {
    /// Standalone HTML page (directory listing, commit hash list, ambiguous candidate list, or 404 error page).
    Html {
        status: u16,
        title: String,
        html: String,
        redirect_to: Option<String>,
    },
    /// Raw file content (`exec/<project_name>.git/<commit hash>/<file path>`).
    /// When `is_binary` is true, GAS `ContentService.TextOutput.downloadAsFile(filename)` is used.
    RawFile {
        status: u16,
        filename: String,
        content: Vec<u8>,
        is_binary: bool,
    },
}

pub(crate) fn format_autoindex_link(
    exec_rel: &str,
    href: &str,
    display_text: &str,
    right_column: Option<&str>,
) -> String {
    let link_html = format!(
        r#"<a target="_top" data-exec-rel="{}" href="{}">{}</a>"#,
        escape_html(exec_rel),
        escape_html(href),
        escape_html(display_text),
    );
    match right_column {
        Some(col) => {
            let char_len = display_text.chars().count();
            let pad = if char_len < 62 { 64 - char_len } else { 2 };
            format!("{}{}{}", link_html, " ".repeat(pad), escape_html(col))
        }
        None => link_html,
    }
}

pub(crate) fn render_autoindex_html_document(
    title: &str,
    heading: &str,
    pre_lines: &[String],
    redirect_target: Option<(&str, &str)>,
) -> String {
    let mut head_extra = String::new();
    if let Some((redirect_href, redirect_rel)) = redirect_target {
        let json_href = serde_json::to_string(redirect_href)
            .unwrap_or_else(|_| "\"\"".to_string())
            .replace("</", "<\\/");
        let json_rel = serde_json::to_string(redirect_rel)
            .unwrap_or_else(|_| "\"\"".to_string())
            .replace("</", "<\\/");
        // Do NOT emit `<meta http-equiv="refresh">`! Inside GAS HtmlService's sandboxed iframe
        // (`*.googleusercontent.com`), `<meta http-equiv="refresh">` navigates the inner iframe
        // (`Sec-Fetch-Dest: iframe`, `Sec-Fetch-Site: cross-site`) to `script.google.com`, which
        // triggers a cross-site redirect to `accounts.google.com/ServiceLogin` and fails with 401.
        // Instead, in GAS HtmlService we update the top-level URL bar in-place via
        // `google.script.history.replace(null, params, "")` while Page 1 is already rendered in body.
        head_extra.push_str(&format!(
            r#"<script>
(function() {{
  var targetHref = {};
  var targetRel = {};
  try {{
    if (window.location.hostname.indexOf("googleusercontent.com") !== -1) {{
      if (window.google && window.google.script && window.google.script.history && typeof window.google.script.history.replace === "function") {{
        var qIdx = targetRel.indexOf("?");
        var params = {{ page: "1" }};
        if (qIdx !== -1) {{
          var pairs = targetRel.slice(qIdx + 1).split("&");
          for (var i = 0; i < pairs.length; i++) {{
            var kv = pairs[i].split("=");
            if (kv[0]) {{
              params[decodeURIComponent(kv[0])] = decodeURIComponent(kv[1] || "");
            }}
          }}
        }}
        window.google.script.history.replace(null, params, "");
      }}
    }} else {{
      window.location.replace(targetHref);
    }}
  }} catch (e) {{}}
}})();
</script>
"#,
            json_href,
            json_rel
        ));
    }

    head_extra.push_str(
        r#"<script>
document.addEventListener("DOMContentLoaded", function() {
  if (window.location.hostname.indexOf("googleusercontent.com") === -1) return;
  var refs = [];
  try { if (document.referrer) refs.push(document.referrer); } catch (e) {}
  try {
    if (window.parent && window.parent !== window && window.parent.document && window.parent.document.referrer) {
      refs.push(window.parent.document.referrer);
    }
  } catch (e) {}
  var base = null;
  for (var r = 0; r < refs.length; r++) {
    var m = refs[r].match(/^(https:\/\/script\.google\.com\/macros\/s\/[^\/?#]+\/(?:exec|dev))/);
    if (m) { base = m[1]; break; }
  }
  if (!base) return;
  var links = document.querySelectorAll("a[data-exec-rel]");
  for (var i = 0; i < links.length; i++) {
    var rel = links[i].getAttribute("data-exec-rel");
    if (rel !== null) links[i].setAttribute("href", base + "/" + rel);
  }
});
</script>
"#,
    );

    let body_pre = pre_lines.join("\n");
    format!(
        r#"<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8">
<base target="_top">
<title>{}</title>
{}</head>
<body>
<h1>{}</h1>
<hr>
<pre>
{}
</pre>
<hr>
</body>
</html>
"#,
        escape_html(title),
        head_extra,
        escape_html(heading),
        body_pre
    )
}

/// Render an unmistakable 404 / Invalid Path HTML error document so that even when Google Apps Script
/// cannot return an HTTP 404 status code, the user or client can clearly see that:
/// 1) The requested file or directory does NOT exist (or the URL path is invalid), and
/// 2) This response is an HTML error page and NOT the raw contents of a repository file.
pub fn render_not_found_error_document(
    title: &str,
    requested_path: &str,
    reason: &str,
    back_link: Option<(&str, &str, &str)>,
) -> String {
    let mut lines = vec![
        "================================================================================".to_string(),
        "[ERROR 404 / NOT A RAW FILE] 指定されたファイルまたはディレクトリは存在しません。".to_string(),
        "※ このレスポンスはエラー通知用の HTML ページであり、リポジトリ内の生のファイルではありません。".to_string(),
        "   (This response is an HTML error page, NOT a raw repository file.)".to_string(),
        "================================================================================".to_string(),
        String::new(),
        format!("Requested Path : {}", escape_html(requested_path)),
        format!("Error Detail   : {}", escape_html(reason)),
    ];
    if let Some((back_rel, back_href, back_label)) = back_link {
        lines.push(String::new());
        lines.push(format_autoindex_link(back_rel, back_href, back_label, None));
    }
    render_autoindex_html_document(title, "404 Not Found (File or Directory Does Not Exist)", &lines, None)
}

/// Core resolver for:
/// - `exec/<project_name>.git` (displays commit hash list for `<project_name>.git`)
/// - `exec/<project_name>.git/<commit hash>`
/// - `exec/<project_name>.git/<commit hash>/<dir path>`
/// - `exec/<project_name>.git/<commit hash>/<file path>`
/// Uses `?page=1`, `?page=2`, ... query parameters for commit list pagination so page numbers never
/// collide with directory or file names in the repository.
pub fn resolve_commit_browser_request(
    reader: &mut dyn GitObjectReader,
    project_name: &str,
    commit_ref: &str,
    subpath: &[String],
    trailing_slash: bool,
    page_param: Option<&str>,
    configured_base_url: Option<&str>,
    page_size: usize,
    custom_per_page: Option<usize>,
) -> CommitBrowserOutput {
    let effective_page_size = page_size.max(1);
    let repo_encoded = format!("{}.git", encode_uri_segment(project_name));
    let repo_prefix = format!("{}/", repo_encoded);

    let trimmed_commit_ref = commit_ref.trim();
    let seg_count = if trimmed_commit_ref.is_empty() {
        1
    } else {
        2 + subpath.len()
    };
    let up_levels = if trailing_slash {
        seg_count
    } else {
        seg_count.saturating_sub(1)
    };
    let rel_prefix = if up_levels == 0 {
        "./".to_string()
    } else {
        "../".repeat(up_levels)
    };

    let base_clean = configured_base_url
        .map(|s| s.trim().trim_end_matches('/'))
        .filter(|s| !s.is_empty() && !s.contains("<DEPLOYMENT_ID>"));

    let make_urls = |target_after_repo: &str| -> (String, String) {
        let exec_rel = format!("{}{}", repo_prefix, target_after_repo);
        let href = match base_clean {
            Some(b) => format!("{}/{}", b, exec_rel),
            None => format!("{}{}", rel_prefix, exec_rel),
        };
        (exec_rel, href)
    };

    let make_repo_root_urls = |query_suffix: &str| -> (String, String) {
        let exec_rel = format!("{}{}", repo_encoded, query_suffix);
        let href = match base_clean {
            Some(b) => format!("{}/{}", b, exec_rel),
            None => format!("{}{}", rel_prefix, exec_rel),
        };
        (exec_rel, href)
    };

    let make_page_query = |p: usize| -> String {
        match custom_per_page {
            Some(pp) => format!("?page={}&per_page={}", p, pp),
            None => format!("?page={}", p),
        }
    };

    let q = trimmed_commit_ref.to_ascii_lowercase();
    let is_hex = !q.is_empty() && q.len() <= 40 && q.chars().all(|c| c.is_ascii_hexdigit());

    // Fast path: when `commit_ref` is already a full 40-character SHA-1 commit hash,
    // read the commit object directly without walking all commits in the repository!
    let mut direct_exact_commit: Option<CommitItem> = None;
    if is_hex && q.len() == 40 {
        if let Ok(oid) = ObjectId::from_hex(q.as_bytes()) {
            if let Some(loose) = reader.read_loose(&oid) {
                if let Ok(ObjectRef::Commit(c)) = ObjectRef::from_loose(&loose) {
                    let parents: Vec<String> = c.parents().map(|p| p.to_hex().to_string()).collect();
                    let (author_name, author_email) = match c.author().or_else(|_| c.committer()) {
                        Ok(sig) => (
                            sig.name.to_str_lossy().into_owned(),
                            sig.email.to_str_lossy().into_owned(),
                        ),
                        Err(_) => ("Unknown".to_string(), String::new()),
                    };
                    let timestamp = match c.time() {
                        Ok(t) => t.seconds,
                        Err(_) => 0,
                    };
                    let full_msg = c.message.to_str_lossy();
                    let summary = full_msg.lines().next().unwrap_or("").to_string();
                    let body = full_msg.to_string();
                    let hex = oid.to_hex().to_string();
                    let short_oid = hex[..7.min(hex.len())].to_string();
                    direct_exact_commit = Some(CommitItem {
                        oid: hex,
                        short_oid,
                        parents,
                        author_name,
                        author_email,
                        timestamp,
                        summary,
                        body,
                        refs: Vec::new(),
                    });
                }
            }
        }
    }

    let all_commits: Vec<CommitItem> = if direct_exact_commit.is_some() {
        Vec::new()
    } else {
        reader.list_commits()
    };

    let render_404 = |req_display: &str,
                      reason: &str,
                      back_target_after_repo: Option<&str>,
                      back_label: &str|
     -> CommitBrowserOutput {
        let title = "404 Not Found - Path Does Not Exist (Not a Raw File)".to_string();
        let (back_rel, back_href) = match back_target_after_repo {
            Some(t) => make_urls(t),
            None => make_repo_root_urls(""),
        };
        let html = render_not_found_error_document(
            &title,
            req_display,
            reason,
            Some((&back_rel, &back_href, back_label)),
        );
        CommitBrowserOutput::Html {
            status: 404,
            title,
            html,
            redirect_to: None,
        }
    };

    let render_commit_list = |list: &[CommitItem],
                              heading_prefix: &str,
                              page: usize,
                              is_redirect: bool,
                              is_repo_root: bool|
     -> CommitBrowserOutput {
        let total = list.len();
        let total_pages = (total.max(1) + effective_page_size - 1) / effective_page_size;
        let enc_ref = encode_uri_segment(trimmed_commit_ref);

        let build_page_url = |p: usize| -> (String, String, String) {
            let qp = make_page_query(p);
            if is_repo_root {
                let (rel, href) = make_repo_root_urls(&qp);
                let label = format!("{}.git?page={}", project_name, p);
                (rel, href, label)
            } else {
                let (rel, href) = make_urls(&format!("{}{}", enc_ref, qp));
                let label = format!("{}?page={}", trimmed_commit_ref, p);
                (rel, href, label)
            }
        };

        let title = if total_pages > 1 {
            format!("{} (Page {}/{})", heading_prefix, page, total_pages)
        } else {
            heading_prefix.to_string()
        };

        let mut lines: Vec<String> = Vec::new();
        let redirect_pair = if is_redirect {
            let (r_rel, r_href, r_label) = build_page_url(1);
            lines.push(format!(
                "Redirecting to {} ...",
                format_autoindex_link(&r_rel, &r_href, &r_label, None)
            ));
            lines.push(String::new());
            Some((r_href, r_rel))
        } else {
            None
        };

        if list.is_empty() {
            lines.push("(no commits found)".to_string());
        } else {
            let start = (page - 1) * effective_page_size;
            let end = (start + effective_page_size).min(total);
            for c in &list[start..end] {
                let (c_rel, c_href) = make_urls(&encode_uri_segment(&c.oid));
                let ts_str = format_utc_timestamp(c.timestamp);
                let refs_suffix = if c.refs.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", c.refs.join(", "))
                };
                let meta = format!("{}  {}{}", ts_str, c.summary, refs_suffix);
                lines.push(format_autoindex_link(&c_rel, &c_href, &c.oid, Some(&meta)));
            }
        }

        if total_pages > 1 {
            lines.push(String::new());
            let mut page_links: Vec<String> = Vec::with_capacity(total_pages);
            for p in 1..=total_pages {
                let (p_rel, p_href, _) = build_page_url(p);
                let link = format_autoindex_link(&p_rel, &p_href, &p.to_string(), None);
                if p == page {
                    page_links.push(format!("[{}]", link));
                } else {
                    page_links.push(link);
                }
            }
            lines.push(format!("Pages: {}", page_links.join(" ")));
            for p in 1..=total_pages {
                let (p_rel, p_href, path_label) = build_page_url(p);
                let status_col = if p == page {
                    format!("page {} (current)", p)
                } else {
                    format!("page {}", p)
                };
                lines.push(format_autoindex_link(
                    &p_rel,
                    &p_href,
                    &path_label,
                    Some(&status_col),
                ));
            }
        }

        let html = match &redirect_pair {
            Some((r_href, r_rel)) => {
                render_autoindex_html_document(&title, &title, &lines, Some((r_href, r_rel)))
            }
            None => render_autoindex_html_document(&title, &title, &lines, None),
        };

        CommitBrowserOutput::Html {
            status: if is_redirect { 302 } else { 200 },
            title,
            html,
            redirect_to: redirect_pair.map(|(r_href, _)| r_href),
        }
    };

    // Case 0: Repository root `exec/<project_name>.git` (`commit_ref` is empty) -> render commit hash list
    if trimmed_commit_ref.is_empty() {
        let total = all_commits.len();
        let total_pages = (total.max(1) + effective_page_size - 1) / effective_page_size;
        let heading = format!("Index of /{}.git (commits)", project_name);

        if let Some(raw_p) = page_param {
            if let Ok(p) = raw_p.trim().parse::<usize>() {
                if p >= 1 && p <= total_pages {
                    return render_commit_list(&all_commits, &heading, p, false, true);
                }
            }
            return render_404(
                &format!("/{}.git?page={}", project_name, raw_p),
                &format!(
                    "Invalid page number '{}' (valid pages: 1..={})",
                    raw_p, total_pages
                ),
                None,
                &format!("{}.git", project_name),
            );
        }

        if total > effective_page_size {
            return render_commit_list(&all_commits, &heading, 1, true, true);
        } else {
            return render_commit_list(&all_commits, &heading, 1, false, true);
        }
    }

    let matched_commits: Vec<CommitItem> = if let Some(exact) = direct_exact_commit {
        vec![exact]
    } else if is_hex {
        all_commits
            .iter()
            .filter(|c| c.oid.to_ascii_lowercase().starts_with(&q))
            .cloned()
            .collect()
    } else {
        Vec::new()
    };

    // Case 1: Invalid commit hash (0 matches)
    if matched_commits.is_empty() {
        let total = all_commits.len();
        let total_pages = (total.max(1) + effective_page_size - 1) / effective_page_size;
        let heading = format!(
            "Index of /{}.git commits (invalid commit hash: {})",
            project_name, trimmed_commit_ref
        );

        if subpath.is_empty() {
            if let Some(raw_p) = page_param {
                if let Ok(p) = raw_p.trim().parse::<usize>() {
                    if p >= 1 && p <= total_pages {
                        return render_commit_list(&all_commits, &heading, p, false, false);
                    }
                }
                return render_404(
                    &format!("/{}.git/{}?page={}", project_name, trimmed_commit_ref, raw_p),
                    &format!(
                        "Invalid page number '{}' (valid pages: 1..={})",
                        raw_p, total_pages
                    ),
                    Some(&format!(
                        "{}{}",
                        encode_uri_segment(trimmed_commit_ref),
                        make_page_query(1)
                    )),
                    &format!("{}?page=1", trimmed_commit_ref),
                );
            }
            if total > effective_page_size {
                return render_commit_list(&all_commits, &heading, 1, true, false);
            } else {
                return render_commit_list(&all_commits, &heading, 1, false, false);
            }
        }

        let requested_full = format!(
            "/{}.git/{}/{}",
            project_name,
            trimmed_commit_ref,
            subpath.join("/")
        );
        return render_404(
            &requested_full,
            &format!(
                "Commit hash '{}' is invalid and path '{}' cannot be resolved.",
                trimmed_commit_ref, requested_full
            ),
            Some(&encode_uri_segment(trimmed_commit_ref)),
            &format!("View commit list ({})", trimmed_commit_ref),
        );
    }

    // Case 2: Ambiguous commit hash prefix (> 1 matches)
    if matched_commits.len() > 1 {
        let total = matched_commits.len();
        let total_pages = (total.max(1) + effective_page_size - 1) / effective_page_size;
        let heading = format!(
            "Index of candidate commits in /{}.git for prefix {} ({} matches)",
            project_name, trimmed_commit_ref, total
        );

        if subpath.is_empty() {
            if let Some(raw_p) = page_param {
                if let Ok(p) = raw_p.trim().parse::<usize>() {
                    if p >= 1 && p <= total_pages {
                        return render_commit_list(&matched_commits, &heading, p, false, false);
                    }
                }
                return render_404(
                    &format!("/{}.git/{}?page={}", project_name, trimmed_commit_ref, raw_p),
                    &format!(
                        "Invalid page number '{}' for candidate commits (valid pages: 1..={})",
                        raw_p, total_pages
                    ),
                    Some(&format!(
                        "{}{}",
                        encode_uri_segment(trimmed_commit_ref),
                        make_page_query(1)
                    )),
                    &format!("{}?page=1", trimmed_commit_ref),
                );
            }
            if total > effective_page_size {
                return render_commit_list(&matched_commits, &heading, 1, true, false);
            } else {
                return render_commit_list(&matched_commits, &heading, 1, false, false);
            }
        }

        let requested_full = format!(
            "/{}.git/{}/{}",
            project_name,
            trimmed_commit_ref,
            subpath.join("/")
        );
        return render_404(
            &requested_full,
            &format!(
                "Commit prefix '{}' is ambiguous ({} candidate commits) for path '{}'",
                trimmed_commit_ref, total, requested_full
            ),
            Some(&encode_uri_segment(trimmed_commit_ref)),
            &format!("View candidate commits for {}", trimmed_commit_ref),
        );
    }

    // Case 3: Uniquely resolved commit (`matched_commits.len() == 1`)
    // Always uses the resolved full 40-character commit hash (`resolved_oid_str`).
    let resolved_commit = &matched_commits[0];
    let resolved_oid_str = &resolved_commit.oid;
    let Ok(commit_oid) = ObjectId::from_hex(resolved_oid_str.as_bytes()) else {
        return render_404(
            &format!("/{}.git/{}", project_name, resolved_oid_str),
            &format!("Corrupt commit OID '{}'", resolved_oid_str),
            None,
            "../",
        );
    };
    let Some(commit_loose) = reader.read_loose(&commit_oid) else {
        return render_404(
            &format!("/{}.git/{}", project_name, resolved_oid_str),
            &format!("Commit object '{}' missing", resolved_oid_str),
            None,
            "../",
        );
    };
    let Ok(ObjectRef::Commit(commit_obj)) = ObjectRef::from_loose(&commit_loose) else {
        return render_404(
            &format!("/{}.git/{}", project_name, resolved_oid_str),
            &format!("Object '{}' is not a commit", resolved_oid_str),
            None,
            "../",
        );
    };
    let root_tree_oid = commit_obj.tree();

    let render_directory = |reader: &mut dyn GitObjectReader, tree_oid: ObjectId, dir_subpath: &[String]| -> CommitBrowserOutput {
        let Some(tree_loose) = reader.read_loose(&tree_oid) else {
            return render_404(
                &format!("/{}.git/{}", project_name, resolved_oid_str),
                &format!("Tree object '{}' missing", tree_oid.to_hex()),
                Some(&encode_uri_segment(resolved_oid_str)),
                resolved_oid_str,
            );
        };
        let Ok(ObjectRef::Tree(tree_ref)) = ObjectRef::from_loose(&tree_loose) else {
            return render_404(
                &format!("/{}.git/{}", project_name, resolved_oid_str),
                &format!("Object '{}' is not a directory tree", tree_oid.to_hex()),
                Some(&encode_uri_segment(resolved_oid_str)),
                resolved_oid_str,
            );
        };

        let mut dirs: Vec<String> = Vec::new();
        let mut files: Vec<(String, usize)> = Vec::new();

        let blob_oids: Vec<ObjectId> = tree_ref
            .entries
            .iter()
            .filter(|e| !e.mode.is_tree())
            .map(|e| e.oid.to_owned())
            .collect();
        reader.prefetch_objects(&blob_oids);

        for entry in &tree_ref.entries {
            let name = entry.filename.to_str_lossy().into_owned();
            let child_oid = entry.oid.to_owned();
            if entry.mode.is_tree() {
                dirs.push(name);
            } else if let Some(size) = reader.read_blob_size(&child_oid) {
                files.push((name, size));
            } else if let Some(child_loose) = reader.read_loose(&child_oid) {
                if let Ok((kind, size, _offset)) = gix_object::decode::loose_header(&child_loose) {
                    match kind {
                        ObjectKind::Tree => dirs.push(name),
                        ObjectKind::Blob => files.push((name, size as usize)),
                        _ => {}
                    }
                }
            }
        }

        dirs.sort();
        files.sort_by(|a, b| a.0.cmp(&b.0));

        let enc_oid = encode_uri_segment(resolved_oid_str);
        let dir_rel_display = dir_subpath.join("/");
        let dir_rel_encoded = dir_subpath
            .iter()
            .map(|s| encode_uri_segment(s))
            .collect::<Vec<_>>()
            .join("/");

        let title = if dir_subpath.is_empty() {
            format!("Index of /{}.git/{}/", project_name, resolved_oid_str)
        } else {
            format!(
                "Index of /{}.git/{}/{}/",
                project_name, resolved_oid_str, dir_rel_display
            )
        };

        let mut lines: Vec<String> = Vec::new();

        if dir_subpath.is_empty() {
            let (p_rel, p_href) = make_repo_root_urls("");
            lines.push(format_autoindex_link(&p_rel, &p_href, "../", None));
        } else {
            let parent_target = if dir_subpath.len() == 1 {
                enc_oid.clone()
            } else {
                let parent_enc = dir_subpath[..dir_subpath.len() - 1]
                    .iter()
                    .map(|s| encode_uri_segment(s))
                    .collect::<Vec<_>>()
                    .join("/");
                format!("{}/{}", enc_oid, parent_enc)
            };
            let (p_rel, p_href) = make_urls(&parent_target);
            lines.push(format_autoindex_link(&p_rel, &p_href, "../", None));
        }

        for d_name in dirs {
            let display_path = if dir_subpath.is_empty() {
                format!("{}/{}/", resolved_oid_str, d_name)
            } else {
                format!("{}/{}/{}/", resolved_oid_str, dir_rel_display, d_name)
            };
            let target_path = if dir_subpath.is_empty() {
                format!("{}/{}", enc_oid, encode_uri_segment(&d_name))
            } else {
                format!(
                    "{}/{}/{}",
                    enc_oid,
                    dir_rel_encoded,
                    encode_uri_segment(&d_name)
                )
            };
            let (d_rel, d_href) = make_urls(&target_path);
            lines.push(format_autoindex_link(
                &d_rel,
                &d_href,
                &display_path,
                Some("-"),
            ));
        }

        for (f_name, f_size) in files {
            let display_path = if dir_subpath.is_empty() {
                format!("{}/{}", resolved_oid_str, f_name)
            } else {
                format!("{}/{}/{}", resolved_oid_str, dir_rel_display, f_name)
            };
            let target_path = if dir_subpath.is_empty() {
                format!("{}/{}", enc_oid, encode_uri_segment(&f_name))
            } else {
                format!(
                    "{}/{}/{}",
                    enc_oid,
                    dir_rel_encoded,
                    encode_uri_segment(&f_name)
                )
            };
            let (f_rel, f_href) = make_urls(&target_path);
            lines.push(format_autoindex_link(
                &f_rel,
                &f_href,
                &display_path,
                Some(&f_size.to_string()),
            ));
        }

        let html = render_autoindex_html_document(&title, &title, &lines, None);
        CommitBrowserOutput::Html {
            status: 200,
            title,
            html,
            redirect_to: None,
        }
    };

    if subpath.is_empty() {
        return render_directory(reader, root_tree_oid, &[]);
    }

    let full_req_display = format!(
        "/{}.git/{}/{}",
        project_name,
        resolved_oid_str,
        subpath.join("/")
    );

    for seg in subpath {
        if seg.is_empty() || seg == "." || seg == ".." || seg.contains('/') || seg.contains('\0') {
            return render_404(
                &full_req_display,
                &format!("Invalid path segment '{}' in '{}'", seg, full_req_display),
                Some(&encode_uri_segment(resolved_oid_str)),
                &format!("{}/", resolved_oid_str),
            );
        }
    }

    let mut current_tree_oid = root_tree_oid;
    for seg in &subpath[..subpath.len() - 1] {
        let Some(tree_loose) = reader.read_loose(&current_tree_oid) else {
            return render_404(
                &full_req_display,
                &format!("Directory tree does not exist along '{}'", full_req_display),
                Some(&encode_uri_segment(resolved_oid_str)),
                &format!("{}/", resolved_oid_str),
            );
        };
        let Ok(ObjectRef::Tree(tree_ref)) = ObjectRef::from_loose(&tree_loose) else {
            return render_404(
                &full_req_display,
                &format!("Intermediate object is not a directory along '{}'", full_req_display),
                Some(&encode_uri_segment(resolved_oid_str)),
                &format!("{}/", resolved_oid_str),
            );
        };
        let Some(found_entry) = tree_ref
            .entries
            .iter()
            .find(|e| e.filename.to_str_lossy() == seg.as_str())
        else {
            return render_404(
                &full_req_display,
                &format!(
                    "Directory '{}' does not exist in commit {}",
                    seg, resolved_oid_str
                ),
                Some(&encode_uri_segment(resolved_oid_str)),
                &format!("{}/", resolved_oid_str),
            );
        };
        let child_oid = found_entry.oid.to_owned();
        let Some(child_loose) = reader.read_loose(&child_oid) else {
            return render_404(
                &full_req_display,
                &format!("Git object for '{}' not found", seg),
                Some(&encode_uri_segment(resolved_oid_str)),
                &format!("{}/", resolved_oid_str),
            );
        };
        let Ok((child_kind, _, _)) = gix_object::decode::loose_header(&child_loose) else {
            return render_404(
                &full_req_display,
                &format!("Corrupt Git object for '{}'", seg),
                Some(&encode_uri_segment(resolved_oid_str)),
                &format!("{}/", resolved_oid_str),
            );
        };
        if child_kind != ObjectKind::Tree {
            return render_404(
                &full_req_display,
                &format!(
                    "'{}' is a file, not a directory (cannot traverse '{}')",
                    seg, full_req_display
                ),
                Some(&encode_uri_segment(resolved_oid_str)),
                &format!("{}/", resolved_oid_str),
            );
        }
        current_tree_oid = child_oid;
    }

    let last_seg = &subpath[subpath.len() - 1];
    let Some(parent_tree_loose) = reader.read_loose(&current_tree_oid) else {
        return render_404(
            &full_req_display,
            &format!("Parent directory does not exist for '{}'", full_req_display),
            Some(&encode_uri_segment(resolved_oid_str)),
            &format!("{}/", resolved_oid_str),
        );
    };
    let Ok(ObjectRef::Tree(parent_tree_ref)) = ObjectRef::from_loose(&parent_tree_loose) else {
        return render_404(
            &full_req_display,
            &format!("Parent object is not a directory for '{}'", full_req_display),
            Some(&encode_uri_segment(resolved_oid_str)),
            &format!("{}/", resolved_oid_str),
        );
    };
    let Some(target_entry) = parent_tree_ref
        .entries
        .iter()
        .find(|e| e.filename.to_str_lossy() == last_seg.as_str())
    else {
        return render_404(
            &full_req_display,
            &format!(
                "File or directory '{}' does not exist in commit {}",
                subpath.join("/"),
                resolved_oid_str
            ),
            Some(&encode_uri_segment(resolved_oid_str)),
            &format!("{}/", resolved_oid_str),
        );
    };

    let target_oid = target_entry.oid.to_owned();
    let Some(target_loose) = reader.read_loose(&target_oid) else {
        return render_404(
            &full_req_display,
            &format!("Git object '{}' is missing", target_oid.to_hex()),
            Some(&encode_uri_segment(resolved_oid_str)),
            &format!("{}/", resolved_oid_str),
        );
    };
    let Ok((target_kind, target_size, target_offset)) =
        gix_object::decode::loose_header(&target_loose)
    else {
        return render_404(
            &full_req_display,
            &format!("Corrupt Git object for '{}'", full_req_display),
            Some(&encode_uri_segment(resolved_oid_str)),
            &format!("{}/", resolved_oid_str),
        );
    };

    match target_kind {
        ObjectKind::Tree => render_directory(reader, target_oid, subpath),
        ObjectKind::Blob => {
            if trailing_slash {
                return render_404(
                    &format!("{}/", full_req_display),
                    &format!(
                        "'{}' is a regular file, not a directory (trailing '/' is invalid)",
                        subpath.join("/")
                    ),
                    Some(&encode_uri_segment(resolved_oid_str)),
                    &format!("{}/", resolved_oid_str),
                );
            }
            let end = (target_offset + (target_size as usize)).min(target_loose.len());
            let body = target_loose[target_offset..end].to_vec();
            let is_binary = body.iter().take(4096).any(|&b| b == 0);
            CommitBrowserOutput::RawFile {
                status: 200,
                filename: last_seg.clone(),
                content: body,
                is_binary,
            }
        }
        _ => render_404(
            &full_req_display,
            &format!("Unsupported Git object kind at '{}'", full_req_display),
            Some(&encode_uri_segment(resolved_oid_str)),
            &format!("{}/", resolved_oid_str),
        ),
    }
}

pub(crate) fn handle_commit_browser_get(
    event: &GasDoGetEvent,
    project_name: &str,
    commit_ref: &str,
    subpath: &[String],
    trailing_slash: bool,
    encoding: &str,
    format: &str,
) -> WebResponse {
    let custom_per_page = event
        .parameter
        .get("per_page")
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|&n| n >= 1)
        .map(|n| n.min(MAX_PER_PAGE));

    let page_size = custom_per_page
        .or_else(|| {
            get_env_or_script_property(ENV_GIT_COMMIT_PAGE_SIZE)
                .and_then(|s| s.parse::<usize>().ok())
        })
        .unwrap_or(DEFAULT_COMMIT_PAGE_SIZE)
        .clamp(1, MAX_PER_PAGE);

    let page_param = event.parameter.get("page").map(|s| s.as_str());
    let configured_base = event
        .web_app_url
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(get_web_app_exec_url);

    let mut store = match GasGitStore::open(project_name) {
        Ok(s) => s,
        Err(err) => {
            let title = "404 Not Found - Repository Does Not Exist (Not a Raw File)";
            let req_display = if commit_ref.is_empty() {
                format!("/{}.git", project_name)
            } else {
                format!("/{}.git/{}", project_name, commit_ref)
            };
            let html = render_not_found_error_document(title, &req_display, &err, None);
            if format == "json" {
                let env = GasGitResponseEnvelope {
                    ok: false,
                    status: 404,
                    content_type: "text/html; charset=utf-8".to_string(),
                    body_base64: BASE64_STANDARD.encode(html.as_bytes()),
                    error: Some(err),
                };
                let json = serde_json::to_string(&env).unwrap_or_default();
                return WebResponse::Text(
                    gas_content_service::create_text_output(&json).set_mime_type(MimeType::Json),
                );
            }
            return WebResponse::Html(
                sandboxed_html_output(html, title),
            );
        }
    };

    let output = resolve_commit_browser_request(
        &mut store,
        project_name,
        commit_ref,
        subpath,
        trailing_slash,
        page_param,
        configured_base.as_deref(),
        page_size,
        custom_per_page,
    );

    match output {
        CommitBrowserOutput::Html {
            status,
            title,
            html,
            ..
        } => {
            if format == "json" {
                let env = GasGitResponseEnvelope {
                    ok: status < 400,
                    status,
                    content_type: "text/html; charset=utf-8".to_string(),
                    body_base64: BASE64_STANDARD.encode(html.as_bytes()),
                    error: if status >= 400 {
                        Some(title.clone())
                    } else {
                        None
                    },
                };
                let json = serde_json::to_string(&env).unwrap_or_default();
                WebResponse::Text(
                    gas_content_service::create_text_output(&json).set_mime_type(MimeType::Json),
                )
            } else {
                WebResponse::Html(
                    sandboxed_html_output(html, &title),
                )
            }
        }
        CommitBrowserOutput::RawFile {
            status,
            filename,
            content,
            is_binary,
        } => {
            if format == "json" {
                let ctype = if is_binary {
                    "application/octet-stream"
                } else {
                    "text/plain; charset=utf-8"
                };
                let env = GasGitResponseEnvelope {
                    ok: true,
                    status,
                    content_type: ctype.to_string(),
                    body_base64: BASE64_STANDARD.encode(&content),
                    error: None,
                };
                let json = serde_json::to_string(&env).unwrap_or_default();
                WebResponse::Text(
                    gas_content_service::create_text_output(&json).set_mime_type(MimeType::Json),
                )
            } else if encoding == "base64" {
                let b64 = BASE64_STANDARD.encode(&content);
                let out =
                    gas_content_service::create_text_output(&b64).set_mime_type(MimeType::Text);
                if is_binary {
                    WebResponse::Text(out.download_as_file(&filename))
                } else {
                    WebResponse::Text(out)
                }
            } else if is_binary {
                // Binary file: use GAS ContentService download feature (`downloadAsFile`)
                let text = String::from_utf8_lossy(&content);
                WebResponse::Text(
                    gas_content_service::create_text_output(&text)
                        .set_mime_type(MimeType::Text)
                        .download_as_file(&filename),
                )
            } else {
                let text = String::from_utf8_lossy(&content);
                WebResponse::Text(
                    gas_content_service::create_text_output(&text).set_mime_type(MimeType::Text),
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::*;
    use gas_git_storage::{CommitItem, GitObjectReader, parse_project_segment};
    use gix_hash::ObjectId;
    use std::collections::BTreeMap;

    #[test]
    fn test_parse_project_segment() {
        assert_eq!(
            parse_project_segment("my-project.git").unwrap(),
            "my-project"
        );
        assert_eq!(parse_project_segment("my_repo").unwrap(), "my_repo");
        assert!(parse_project_segment("").is_err());
        assert!(parse_project_segment(".git").is_err());
        assert!(parse_project_segment("../secret").is_err());
    }

    #[test]
    fn test_escape_and_percent_encoding() {
        assert_eq!(
            escape_html(r#"<script>alert("x" & 'y')</script>"#),
            "&lt;script&gt;alert(&quot;x&quot; &amp; &#39;y&#39;)&lt;/script&gt;"
        );
        let original = "hello world?#%&<>.txt";
        let encoded = encode_uri_segment(original);
        assert!(!encoded.contains('?'));
        assert!(!encoded.contains('#'));
        assert_eq!(percent_decode(&encoded), original);
    }

    #[test]
    fn test_parse_git_path_routes() {
        assert_eq!(parse_git_path("/").unwrap(), GitRoute::WebUiRoot);
        assert_eq!(parse_git_path("").unwrap(), GitRoute::WebUiRoot);
        assert_eq!(
            parse_git_path("/sample-repo.git").unwrap(),
            GitRoute::WebUiRepo {
                project_name: "sample-repo".to_string()
            }
        );
        assert_eq!(
            parse_git_path("/sample-repo.git/info/refs").unwrap(),
            GitRoute::InfoRefs {
                project_name: "sample-repo".to_string()
            }
        );
        assert_eq!(
            parse_git_path("sample-repo.git/git-upload-pack").unwrap(),
            GitRoute::UploadPack {
                project_name: "sample-repo".to_string()
            }
        );
        assert_eq!(
            parse_git_path("/macros/s/AKfycb123/exec/my_project.git/git-receive-pack").unwrap(),
            GitRoute::ReceivePack {
                project_name: "my_project".to_string()
            }
        );
        assert_eq!(
            parse_git_path("/macros/s/AKfycb123/exec/my_project.git/a1b2c3d4").unwrap(),
            GitRoute::CommitBrowser {
                project_name: "my_project".to_string(),
                commit_ref: "a1b2c3d4".to_string(),
                subpath: vec![],
                trailing_slash: false,
            }
        );
        assert_eq!(
            parse_git_path("/macros/s/AKfycb123/exec/my_project.git/a1b2c3d4/src/main.rs").unwrap(),
            GitRoute::CommitBrowser {
                project_name: "my_project".to_string(),
                commit_ref: "a1b2c3d4".to_string(),
                subpath: vec!["src".to_string(), "main.rs".to_string()],
                trailing_slash: false,
            }
        );
        // Direct `/exec/<commit_hash>` without `/<project_name>.git` is invalid
        assert!(parse_git_path("/macros/s/AKfycb123/exec/a1b2c3d4").is_err());
        assert!(parse_git_path("/a1b2c3d4").is_err());
        assert!(parse_git_path("/info/refs").is_err());
        assert!(parse_git_path("/git-upload-pack").is_err());
    }

    struct DummyReader {
        commits: Vec<CommitItem>,
        objects: BTreeMap<ObjectId, Vec<u8>>,
    }

    impl GitObjectReader for DummyReader {
        fn read_loose(&mut self, oid: &ObjectId) -> Option<Vec<u8>> {
            self.objects.get(oid).cloned()
        }

        fn list_commits(&mut self) -> Vec<CommitItem> {
            self.commits.clone()
        }
    }

    #[test]
    fn test_commit_browser_repo_root_and_full_exec_urls() {
        let commits = vec![
            CommitItem {
                oid: "a1b2c3d400000000000000000000000000000001".to_string(),
                short_oid: "a1b2c3d".to_string(),
                parents: vec![],
                author_name: "Alice".to_string(),
                author_email: "alice@example.com".to_string(),
                timestamp: 1700000002,
                summary: "Second commit".to_string(),
                body: "Second commit".to_string(),
                refs: vec!["HEAD -> main".to_string()],
            },
            CommitItem {
                oid: "a1b2f99900000000000000000000000000000002".to_string(),
                short_oid: "a1b2f99".to_string(),
                parents: vec![],
                author_name: "Bob".to_string(),
                author_email: "bob@example.com".to_string(),
                timestamp: 1700000001,
                summary: "First commit".to_string(),
                body: "First commit".to_string(),
                refs: vec![],
            },
        ];
        let mut reader = DummyReader {
            commits,
            objects: BTreeMap::new(),
        };

        let gas_exec_url = "https://script.google.com/macros/s/AKfycbyTestId/exec";

        // Accessing `exec/my-repo.git` (`commit_ref = ""`) renders commit hash list with full `https://script.google.com/.../exec/...` hrefs
        let repo_root_out = resolve_commit_browser_request(
            &mut reader,
            "my-repo",
            "",
            &[],
            false,
            None,
            Some(gas_exec_url),
            20,
            None,
        );
        match repo_root_out {
            CommitBrowserOutput::Html { status, html, .. } => {
                assert_eq!(status, 200);
                assert!(html.contains(
                    "href=\"https://script.google.com/macros/s/AKfycbyTestId/exec/my-repo.git/a1b2c3d400000000000000000000000000000001\""
                ));
            }
            _ => panic!("Expected Html output for repo root commit list"),
        }

        // Ambiguous prefix `a1b2` matches both commits (and redirects to `?page=1` when page_size=1)
        let ambig_redir = resolve_commit_browser_request(
            &mut reader,
            "my-repo",
            "a1b2",
            &[],
            false,
            None,
            Some(gas_exec_url),
            1,
            Some(1),
        );
        match ambig_redir {
            CommitBrowserOutput::Html {
                status,
                html,
                redirect_to,
                ..
            } => {
                assert_eq!(status, 302);
                assert_eq!(
                    redirect_to.as_deref(),
                    Some("https://script.google.com/macros/s/AKfycbyTestId/exec/my-repo.git/a1b2?page=1&per_page=1")
                );
                assert!(html.contains("a1b2?page=2"));
            }
            _ => panic!("Expected redirect Html output for ambiguous prefix with page_size=1"),
        }
    }

    // --- Hardened pack / delta parsing (malformed input must return Err, never panic or over-allocate) ---

    use gas_git_storage::{MAX_OBJECT_BYTES, inflate_pack_entry, read_delta_varint};
    use gix_zlib::Inflate;

    fn varint(mut v: usize) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let b = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                out.push(b);
                return out;
            }
            out.push(b | 0x80);
        }
    }

    #[test]
    fn test_apply_git_delta_valid_copy_and_insert() {
        let base = b"hello world";
        let mut delta = varint(base.len());
        delta.extend(varint(8));
        delta.extend([0x80 | 0x01 | 0x10, 0, 5]); // copy base[0..5] = "hello"
        delta.extend([3, b'!', b'!', b'!']); // insert "!!!"
        assert_eq!(apply_git_delta(base, &delta).unwrap(), b"hello!!!");
    }

    #[test]
    fn test_apply_git_delta_truncated_copy_instruction_is_error() {
        let base = b"abc";
        let mut delta = varint(3);
        delta.extend(varint(3));
        delta.push(0x80 | 0x01 | 0x02 | 0x10); // declares 3 operand bytes but none follow
        assert!(apply_git_delta(base, &delta).is_err());
    }

    #[test]
    fn test_apply_git_delta_overflowing_copy_is_error() {
        let base = b"abc";
        let mut delta = varint(3);
        delta.extend(varint(3));
        // cp_off = 0xFFFF_FFFF, cp_size = 0x10000 (would wrap on 32-bit targets)
        delta.extend([0x80 | 0x0f, 0xff, 0xff, 0xff, 0xff]);
        assert!(apply_git_delta(base, &delta).is_err());
    }

    #[test]
    fn test_apply_git_delta_rejects_huge_declared_result() {
        let base = b"abc";
        let mut delta = varint(3);
        delta.extend(varint(MAX_OBJECT_BYTES + 1));
        assert!(apply_git_delta(base, &delta).is_err());
    }

    #[test]
    fn test_read_delta_varint_overflow_is_error() {
        let data = [0xffu8; 16];
        let mut pos = 0;
        assert!(read_delta_varint(&data, &mut pos).is_err());
    }

    #[test]
    fn test_inflate_pack_entry_rejects_short_stream_and_huge_size() {
        use gix_zlib::{Compression, stream::deflate};
        use std::io::Write;
        let mut w = deflate::Write::new(Vec::new(), Compression::DEFAULT);
        w.write_all(b"abc").unwrap();
        w.flush().unwrap();
        let z = w.into_inner();
        let mut inflate = Inflate::default();
        let (out, _) = inflate_pack_entry(&mut inflate, &z, 3).unwrap();
        assert_eq!(out, b"abc");
        // Declared size larger than the stream: previously zero-padded silently.
        assert!(inflate_pack_entry(&mut inflate, &z, 10).is_err());
        assert!(inflate_pack_entry(&mut inflate, &z, MAX_OBJECT_BYTES + 1).is_err());
    }
}

