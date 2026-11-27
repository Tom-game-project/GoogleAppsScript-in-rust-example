//// Domain types and pure helper functions for the GAS Git Server Web UI.

import gleam/int
import gleam/list
import gleam/option.{type Option, None, Some}
import gleam/string

/// Controls whether the repository history page displays the SVG Tree Graph or the Commit Log table.
pub type HistoryTab {
  TabGraph
  TabCommitLog
}

/// Controls whether the Commit Inspector displays file diffs or the directory/file tree browser.
pub type CommitInspectorTab {
  InspectorChanges
  InspectorDirectoryTree
}

/// Metadata for a single Git repository stored in Google Drive (`<GIT_DRIVE_FOLDER_ID>/<name>.git`).
pub type RepoSummary {
  RepoSummary(
    name: String,
    folder_name: String,
    folder_id: String,
    folder_url: String,
    description: String,
    default_branch: String,
    head_oid: String,
    branch_count: Int,
  )
}

/// Payload returned from the GAS Git Server (`git_list_repos` / `git_create_repo`).
pub type ServerState {
  ServerState(
    ok: Bool,
    drive_folder_configured: Bool,
    drive_folder_id: String,
    drive_folder_url: String,
    base_url: String,
    selected_project: String,
    repositories: List(RepoSummary),
    message: String,
    error: String,
    viewer: Viewer,
  )
}

// ============================================================================
// Access control (docs/ACCESS_CONTROL.md)
// ============================================================================

/// The signed-in caller as seen by the server (`git_auth_whoami` / `viewer` of the repository list).
pub type Viewer {
  Viewer(
    authenticated: Bool,
    email: String,
    /// "anonymous" | "google" | "token" | "login"
    source: String,
    is_owner: Bool,
    is_admin: Bool,
    can_create_repos: Bool,
    /// Repository -> "none" | "read" | "write" | "admin"
    permissions: List(#(String, String)),
    login_code_enabled: Bool,
    allow_user_tokens: Bool,
    credential_error: String,
  )
}

pub fn anonymous_viewer() -> Viewer {
  Viewer(
    authenticated: False,
    email: "",
    source: "anonymous",
    is_owner: False,
    is_admin: False,
    can_create_repos: False,
    permissions: [],
    login_code_enabled: True,
    allow_user_tokens: True,
    credential_error: "",
  )
}

/// Human-readable sign-in method.
pub fn source_label(source: String) -> String {
  case source {
    "google" -> "Google アカウント"
    "token" -> "アクセストークン"
    "login" -> "ログインコード"
    _ -> "未ログイン"
  }
}

/// Permission of the viewer on a repository ("none" when unknown).
pub fn permission_of(viewer: Viewer, repo: String) -> String {
  case list.key_find(viewer.permissions, repo) {
    Ok(p) -> p
    Error(Nil) -> "none"
  }
}

pub fn permission_label(permission: String) -> String {
  case permission {
    "admin" -> "管理者"
    "write" -> "読み書き"
    "fork" -> "読み取り + fork"
    "read" -> "読み取り"
    _ -> "なし"
  }
}

/// An issued access token (the secret itself is never listed).
pub type TokenInfo {
  TokenInfo(
    id: String,
    email: String,
    label: String,
    created_at_ms: Int,
    /// 0 = never expires
    expires_at_ms: Int,
    created_by: String,
    expired: Bool,
  )
}

/// A newly issued token (shown once) and the updated token list.
pub type IssuedToken {
  IssuedToken(token: String, tokens: List(TokenInfo))
}

/// A registered user as edited on the admin screen.
pub type AdminUser {
  AdminUser(
    email: String,
    /// "user" | "admin"
    role: String,
    can_create_repos: Bool,
    disabled: Bool,
    /// Repository -> "read" | "write"
    repos: List(#(String, String)),
    note: String,
  )
}

pub fn empty_admin_user() -> AdminUser {
  AdminUser(
    email: "",
    role: "user",
    can_create_repos: False,
    disabled: False,
    repos: [],
    note: "",
  )
}

pub type AccessSettings {
  AccessSettings(
    require_token_for_http_write: Bool,
    login_code_enabled: Bool,
    allow_user_tokens: Bool,
    session_hours: Int,
    max_token_days: Int,
    /// Emergency switch: refuse every push / creation / fork.
    read_only: Bool,
  )
}

/// A branch protection rule of a repository.
pub type BranchRule {
  BranchRule(
    /// `main`, `release/*`, `feature/**`, or a full ref pattern `refs/tags/v*`
    pattern: String,
    allow_force_push: Bool,
    allow_deletion: Bool,
    restrict_push: Bool,
    allowed_pushers: List(String),
    enforce_admins: Bool,
  )
}

pub fn empty_branch_rule() -> BranchRule {
  BranchRule(
    pattern: "",
    allow_force_push: False,
    allow_deletion: False,
    restrict_push: False,
    allowed_pushers: [],
    enforce_admins: False,
  )
}

/// Result of creating a fork: its branch (`forks/<email>/main`) and a message.
pub type ForkResult {
  ForkResult(repo: String, branch: String, message: String)
}

/// Whether a permission allows creating a fork.
pub fn can_fork(permission: String) -> Bool {
  permission == "fork" || permission == "write" || permission == "admin"
}

pub type AuditEntry {
  AuditEntry(at_ms: Int, actor: String, action: String, detail: String)
}

/// Everything the admin screen shows (`git_admin_get_config` and the result of every admin change).
pub type AdminConfig {
  AdminConfig(
    owner: String,
    users: List(AdminUser),
    /// Repository -> "internal" | "public" (repositories not listed are private)
    repo_policies: List(#(String, String)),
    /// Repository -> its branch protection rules (repositories without rules are not listed)
    branch_protection: List(#(String, List(BranchRule))),
    settings: AccessSettings,
    tokens: List(TokenInfo),
    audit: List(AuditEntry),
    mail_quota: Int,
    /// Token issued by this call (shown once), or "".
    issued_token: String,
    message: String,
  )
}

pub fn visibility_of(config: AdminConfig, repo: String) -> String {
  case list.key_find(config.repo_policies, repo) {
    Ok(v) -> v
    Error(Nil) -> "private"
  }
}

pub fn visibility_label(visibility: String) -> String {
  case visibility {
    "public" -> "public (誰でも読める・匿名含む)"
    "internal" -> "internal (登録ユーザー全員が読める)"
    _ -> "private (許可したユーザーのみ)"
  }
}

/// Set (or with "none", remove) a repository grant.
pub fn set_grant(
  repos: List(#(String, String)),
  repo: String,
  grant: String,
) -> List(#(String, String)) {
  let rest = list.filter(repos, fn(entry) { entry.0 != repo })
  case grant {
    "read" | "write" -> list.append(rest, [#(repo, grant)])
    _ -> rest
  }
}

/// Single commit entry in a repository's history.
pub type Commit {
  Commit(
    oid: String,
    short_oid: String,
    parents: List(String),
    author_name: String,
    author_email: String,
    timestamp: Int,
    summary: String,
    body: String,
    refs: List(String),
  )
}

/// Response containing commit history for a repository, including persistent browser cache status.
pub type RepoCommits {
  RepoCommits(
    ok: Bool,
    project_name: String,
    head_oid: String,
    default_branch: String,
    commits: List(Commit),
    from_cache: Bool,
    cache_backend: String,
    error: String,
  )
}

/// Single file change entry (diff) in a specific commit compared to its first parent.
pub type CommitFileChange {
  CommitFileChange(
    path: String,
    status: String,
    old_oid: String,
    new_oid: String,
    additions: Int,
    deletions: Int,
    patch: String,
  )
}

/// Single directory (`"tree"`) or file (`"blob"`) entry in a commit's full tree snapshot.
pub type CommitTreeEntry {
  CommitTreeEntry(
    path: String,
    name: String,
    parent_dir: String,
    kind: String,
    oid: String,
    size: Int,
    content: String,
    is_binary: Bool,
  )
}

/// Detailed commit snapshot containing both file changes (diff) and the full directory/file tree.
pub type CommitDetail {
  CommitDetail(
    ok: Bool,
    project_name: String,
    oid: String,
    short_oid: String,
    tree_oid: String,
    parents: List(String),
    author_name: String,
    author_email: String,
    timestamp: Int,
    summary: String,
    body: String,
    refs: List(String),
    changes: List(CommitFileChange),
    tree_entries: List(CommitTreeEntry),
    from_cache: Bool,
    cache_backend: String,
    error: String,
  )
}

/// Convert a possibly empty string into an `Option(String)`.
pub fn non_empty_option(value: String) -> Option(String) {
  let trimmed = string.trim(value)
  case trimmed {
    "" -> None
    _ -> Some(trimmed)
  }
}

/// Normalize a user-entered repository name by trimming whitespace and stripping a trailing `.git` suffix.
pub fn normalize_repo_name(raw_name: String) -> String {
  let trimmed = string.trim(raw_name)
  case string.ends_with(trimmed, ".git") {
    True -> string.drop_end(trimmed, 4)
    False -> trimmed
  }
}

/// Build the `gas::` Git remote URL for a given base `/exec` URL and project name.
pub fn format_remote_url(base_url: String, project_name: String) -> String {
  let clean_name = case normalize_repo_name(project_name) {
    "" -> "project_name"
    name -> name
  }
  "gas::" <> base_url <> "/" <> clean_name <> ".git"
}

/// Format the status summary string for a repository row.
pub fn format_repo_status(repo: RepoSummary) -> String {
  case string.trim(repo.head_oid) {
    "" -> "Empty repository (0 commits)"
    oid -> repo.default_branch <> " (" <> string.slice(oid, 0, 7) <> ")"
  }
}

/// Compute the parent directory path of a given slash-separated directory path.
pub fn parent_directory(dir_path: String) -> String {
  let trimmed = string.trim(dir_path)
  case trimmed {
    "" -> ""
    _ -> {
      let parts = string.split(trimmed, "/")
      let count = count_items(parts, 0)
      case count <= 1 {
        True -> ""
        False -> join_first_n(parts, count - 1, "")
      }
    }
  }
}

fn count_items(items: List(a), acc: Int) -> Int {
  case items {
    [] -> acc
    [_, ..rest] -> count_items(rest, acc + 1)
  }
}

fn join_first_n(items: List(String), remaining: Int, acc: String) -> String {
  case remaining <= 0, items {
    True, _ -> acc
    False, [] -> acc
    False, [head, ..tail] -> {
      let next_acc = case acc {
        "" -> head
        _ -> acc <> "/" <> head
      }
      join_first_n(tail, remaining - 1, next_acc)
    }
  }
}

/// Format a Unix timestamp (seconds since 1970-01-01T00:00:00Z) as `YYYY-MM-DD HH:MM:SS UTC`.
pub fn format_timestamp(ts: Int) -> String {
  case ts <= 0 {
    True -> "-"
    False -> {
      let days = ts / 86_400
      let rem_sec = ts % 86_400
      let hour = rem_sec / 3600
      let minute = { rem_sec % 3600 } / 60
      let second = rem_sec % 60

      let z = days + 719_468
      let era = z / 146_097
      let doe = z - era * 146_097
      let yoe = { doe - doe / 1460 + doe / 36_524 - doe / 146_096 } / 365
      let y = yoe + era * 400
      let doy = doe - { 365 * yoe + yoe / 4 - yoe / 100 }
      let mp = { 5 * doy + 2 } / 153
      let d = doy - { 153 * mp + 2 } / 5 + 1
      let m = case mp < 10 {
        True -> mp + 3
        False -> mp - 9
      }
      let year = case m <= 2 {
        True -> y + 1
        False -> y
      }

      int.to_string(year)
      <> "-"
      <> pad2(m)
      <> "-"
      <> pad2(d)
      <> " "
      <> pad2(hour)
      <> ":"
      <> pad2(minute)
      <> ":"
      <> pad2(second)
      <> " UTC"
    }
  }
}

fn pad2(n: Int) -> String {
  case n < 10 {
    True -> "0" <> int.to_string(n)
    False -> int.to_string(n)
  }
}

/// Generate the GitHub-style command block for initializing a brand-new local repository and pushing to GAS.
pub fn new_repo_setup_commands(
  base_url: String,
  project_name: String,
) -> String {
  let remote_url = format_remote_url(base_url, project_name)
  "echo \"# "
  <> project_name
  <> "\" >> README.md\n"
  <> "git init\n"
  <> "git add README.md\n"
  <> "git commit -m \"first commit\"\n"
  <> "git branch -M main\n"
  <> "git remote add origin "
  <> remote_url
  <> "\n"
  <> "git push -u origin main"
}

/// Generate the GitHub-style command block for pushing an existing local repository to GAS.
pub fn existing_repo_setup_commands(
  base_url: String,
  project_name: String,
) -> String {
  let remote_url = format_remote_url(base_url, project_name)
  "git remote add origin "
  <> remote_url
  <> "\n"
  <> "git branch -M main\n"
  <> "git push -u origin main"
}

pub fn branch_rules_of(config: AdminConfig, repo: String) -> List(BranchRule) {
  case list.key_find(config.branch_protection, repo) {
    Ok(rules) -> rules
    Error(Nil) -> []
  }
}

/// Commands to start working in a fork branch.
pub fn fork_commands(base_url: String, fork: ForkResult) -> String {
  let remote = format_remote_url(base_url, fork.repo)
  "# まだ clone していなければ\ngit clone "
  <> remote
  <> "\ncd "
  <> fork.repo
  <> "\n\n# fork のブランチで作業する\ngit fetch origin\ngit switch -c "
  <> fork.branch
  <> " origin/"
  <> fork.branch
  <> "\n# ... commit ...\ngit push origin HEAD:"
  <> fork.branch
  <> "\n\n# 別の作業ブランチを fork 内に作るときは forks/<メール>/ の下に push\n# git push origin HEAD:"
  <> string.replace(fork.branch, each: "/main", with: "/topic")
}
