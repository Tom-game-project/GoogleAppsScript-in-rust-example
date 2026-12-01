//// Controlled Lustre `Effect` bindings for communicating with the GAS backend
//// and non-memory persistent browser storage (`IndexedDB` / `CacheStorage` / `localStorage`).
////
//// All external communication is wrapped in `lustre/effect.from` without using
//// `lustre/event.emit` or impure side effects in `update` / `view`.

import gas_git_ui/types.{
  type AccessSettings, type AdminConfig, type AdminUser, type BranchRule,
  type CommitDetail, type ForkResult, type IssuedToken, type RepoCommits,
  type ServerState, type TokenInfo, type Viewer,
}
import lustre/effect.{type Effect}

@external(javascript, "./gas_git_ffi.mjs", "loadInitialOrRemoteState")
fn ffi_load_initial_or_remote_state(
  on_success: fn(ServerState) -> Nil,
  on_error: fn(String) -> Nil,
) -> Nil

@external(javascript, "./gas_git_ffi.mjs", "fetchRepositories")
fn ffi_fetch_repositories(
  on_success: fn(ServerState) -> Nil,
  on_error: fn(String) -> Nil,
) -> Nil

@external(javascript, "./gas_git_ffi.mjs", "createRepository")
fn ffi_create_repository(
  project_name: String,
  description: String,
  on_success: fn(ServerState) -> Nil,
  on_error: fn(String) -> Nil,
) -> Nil

@external(javascript, "./gas_git_ffi.mjs", "fetchRepoCommits")
fn ffi_fetch_repo_commits(
  project_name: String,
  head_oid: String,
  force_refresh: Bool,
  on_success: fn(RepoCommits) -> Nil,
  on_error: fn(String) -> Nil,
) -> Nil

@external(javascript, "./gas_git_ffi.mjs", "fetchCommitDetail")
fn ffi_fetch_commit_detail(
  project_name: String,
  commit_oid: String,
  force_refresh: Bool,
  on_success: fn(CommitDetail) -> Nil,
  on_error: fn(String) -> Nil,
) -> Nil

/// Load hydrated initial state if available, or fetch the repository list from the server.
pub fn load_initial_state(
  to_msg: fn(Result(ServerState, String)) -> msg,
) -> Effect(msg) {
  effect.from(fn(dispatch) {
    ffi_load_initial_or_remote_state(
      fn(state) { dispatch(to_msg(Ok(state))) },
      fn(err) { dispatch(to_msg(Error(err))) },
    )
  })
}

/// Fetch the current list of Git repositories in the configured Google Drive folder (`GIT_DRIVE_FOLDER_ID`).
pub fn fetch_repositories(
  to_msg: fn(Result(ServerState, String)) -> msg,
) -> Effect(msg) {
  effect.from(fn(dispatch) {
    ffi_fetch_repositories(fn(state) { dispatch(to_msg(Ok(state))) }, fn(err) {
      dispatch(to_msg(Error(err)))
    })
  })
}

/// Request creation of a new empty Git repository (`<project_name>.git`) in Google Drive.
pub fn create_repository(
  project_name: String,
  description: String,
  to_msg: fn(Result(ServerState, String)) -> msg,
) -> Effect(msg) {
  effect.from(fn(dispatch) {
    ffi_create_repository(
      project_name,
      description,
      fn(state) { dispatch(to_msg(Ok(state))) },
      fn(err) { dispatch(to_msg(Error(err))) },
    )
  })
}

/// Fetch commit history and decoration for a repository using persistent browser storage
/// (`IndexedDB` -> `window.caches` -> `localStorage`) keyed by `${project_name}` and validated by `${head_oid}`.
pub fn fetch_repo_commits(
  project_name: String,
  head_oid: String,
  force_refresh: Bool,
  to_msg: fn(Result(RepoCommits, String)) -> msg,
) -> Effect(msg) {
  effect.from(fn(dispatch) {
    ffi_fetch_repo_commits(
      project_name,
      head_oid,
      force_refresh,
      fn(commits) { dispatch(to_msg(Ok(commits))) },
      fn(err) { dispatch(to_msg(Error(err))) },
    )
  })
}

/// Fetch detailed diff changes and full directory/file tree for a specific commit (`commit_oid`),
/// backed by immutable content-addressable persistent browser storage (`IndexedDB` -> `window.caches` -> `localStorage`).
pub fn fetch_commit_detail(
  project_name: String,
  commit_oid: String,
  force_refresh: Bool,
  to_msg: fn(Result(CommitDetail, String)) -> msg,
) -> Effect(msg) {
  effect.from(fn(dispatch) {
    ffi_fetch_commit_detail(
      project_name,
      commit_oid,
      force_refresh,
      fn(detail) { dispatch(to_msg(Ok(detail))) },
      fn(err) { dispatch(to_msg(Error(err))) },
    )
  })
}

// ============================================================================
// Sign-in and access tokens (`auth-api`) / admin screen (`access-admin`)
// ============================================================================
//
// The FFI keeps the credential (login session / access token) in sessionStorage and passes it with every
// call, so these effects do not take it as an argument.

@external(javascript, "./gas_git_ffi.mjs", "fetchWhoami")
fn ffi_fetch_whoami(
  on_success: fn(Viewer) -> Nil,
  on_error: fn(String) -> Nil,
) -> Nil

@external(javascript, "./gas_git_ffi.mjs", "requestLoginCode")
fn ffi_request_login_code(
  email: String,
  on_success: fn(String) -> Nil,
  on_error: fn(String) -> Nil,
) -> Nil

@external(javascript, "./gas_git_ffi.mjs", "verifyLoginCode")
fn ffi_verify_login_code(
  email: String,
  code: String,
  on_success: fn(Viewer) -> Nil,
  on_error: fn(String) -> Nil,
) -> Nil

@external(javascript, "./gas_git_ffi.mjs", "signInWithToken")
fn ffi_sign_in_with_token(
  token: String,
  on_success: fn(Viewer) -> Nil,
  on_error: fn(String) -> Nil,
) -> Nil

@external(javascript, "./gas_git_ffi.mjs", "signOut")
fn ffi_sign_out(
  on_success: fn(Viewer) -> Nil,
  on_error: fn(String) -> Nil,
) -> Nil

@external(javascript, "./gas_git_ffi.mjs", "fetchMyTokens")
fn ffi_fetch_my_tokens(
  on_success: fn(List(TokenInfo)) -> Nil,
  on_error: fn(String) -> Nil,
) -> Nil

@external(javascript, "./gas_git_ffi.mjs", "createMyToken")
fn ffi_create_my_token(
  label: String,
  days: Int,
  on_success: fn(IssuedToken) -> Nil,
  on_error: fn(String) -> Nil,
) -> Nil

@external(javascript, "./gas_git_ffi.mjs", "revokeMyToken")
fn ffi_revoke_my_token(
  token_id: String,
  on_success: fn(List(TokenInfo)) -> Nil,
  on_error: fn(String) -> Nil,
) -> Nil

@external(javascript, "./gas_git_ffi.mjs", "adminGetConfig")
fn ffi_admin_get_config(
  on_success: fn(AdminConfig) -> Nil,
  on_error: fn(String) -> Nil,
) -> Nil

@external(javascript, "./gas_git_ffi.mjs", "adminSaveUser")
fn ffi_admin_save_user(
  user: AdminUser,
  invite: Bool,
  on_success: fn(AdminConfig) -> Nil,
  on_error: fn(String) -> Nil,
) -> Nil

@external(javascript, "./gas_git_ffi.mjs", "adminDeleteUser")
fn ffi_admin_delete_user(
  email: String,
  on_success: fn(AdminConfig) -> Nil,
  on_error: fn(String) -> Nil,
) -> Nil

@external(javascript, "./gas_git_ffi.mjs", "adminSaveRepoPolicy")
fn ffi_admin_save_repo_policy(
  repo: String,
  visibility: String,
  on_success: fn(AdminConfig) -> Nil,
  on_error: fn(String) -> Nil,
) -> Nil

@external(javascript, "./gas_git_ffi.mjs", "adminSaveSettings")
fn ffi_admin_save_settings(
  settings: AccessSettings,
  on_success: fn(AdminConfig) -> Nil,
  on_error: fn(String) -> Nil,
) -> Nil

@external(javascript, "./gas_git_ffi.mjs", "adminIssueToken")
fn ffi_admin_issue_token(
  email: String,
  label: String,
  days: Int,
  on_success: fn(AdminConfig) -> Nil,
  on_error: fn(String) -> Nil,
) -> Nil

@external(javascript, "./gas_git_ffi.mjs", "adminRevokeToken")
fn ffi_admin_revoke_token(
  token_id: String,
  on_success: fn(AdminConfig) -> Nil,
  on_error: fn(String) -> Nil,
) -> Nil

/// Wrap a callback-style FFI call into an `Effect`.
fn call(
  run: fn(fn(a) -> Nil, fn(String) -> Nil) -> Nil,
  to_msg: fn(Result(a, String)) -> msg,
) -> Effect(msg) {
  effect.from(fn(dispatch) {
    run(fn(value) { dispatch(to_msg(Ok(value))) }, fn(err) {
      dispatch(to_msg(Error(err)))
    })
  })
}

pub fn fetch_whoami(to_msg: fn(Result(Viewer, String)) -> msg) -> Effect(msg) {
  call(ffi_fetch_whoami, to_msg)
}

pub fn request_login_code(
  email: String,
  to_msg: fn(Result(String, String)) -> msg,
) -> Effect(msg) {
  call(fn(ok, err) { ffi_request_login_code(email, ok, err) }, to_msg)
}

pub fn verify_login_code(
  email: String,
  code: String,
  to_msg: fn(Result(Viewer, String)) -> msg,
) -> Effect(msg) {
  call(fn(ok, err) { ffi_verify_login_code(email, code, ok, err) }, to_msg)
}

pub fn sign_in_with_token(
  token: String,
  to_msg: fn(Result(Viewer, String)) -> msg,
) -> Effect(msg) {
  call(fn(ok, err) { ffi_sign_in_with_token(token, ok, err) }, to_msg)
}

pub fn sign_out(to_msg: fn(Result(Viewer, String)) -> msg) -> Effect(msg) {
  call(ffi_sign_out, to_msg)
}

pub fn fetch_my_tokens(
  to_msg: fn(Result(List(TokenInfo), String)) -> msg,
) -> Effect(msg) {
  call(ffi_fetch_my_tokens, to_msg)
}

pub fn create_my_token(
  label: String,
  days: Int,
  to_msg: fn(Result(IssuedToken, String)) -> msg,
) -> Effect(msg) {
  call(fn(ok, err) { ffi_create_my_token(label, days, ok, err) }, to_msg)
}

pub fn revoke_my_token(
  token_id: String,
  to_msg: fn(Result(List(TokenInfo), String)) -> msg,
) -> Effect(msg) {
  call(fn(ok, err) { ffi_revoke_my_token(token_id, ok, err) }, to_msg)
}

pub fn admin_get_config(
  to_msg: fn(Result(AdminConfig, String)) -> msg,
) -> Effect(msg) {
  call(ffi_admin_get_config, to_msg)
}

pub fn admin_save_user(
  user: AdminUser,
  invite: Bool,
  to_msg: fn(Result(AdminConfig, String)) -> msg,
) -> Effect(msg) {
  call(fn(ok, err) { ffi_admin_save_user(user, invite, ok, err) }, to_msg)
}

pub fn admin_delete_user(
  email: String,
  to_msg: fn(Result(AdminConfig, String)) -> msg,
) -> Effect(msg) {
  call(fn(ok, err) { ffi_admin_delete_user(email, ok, err) }, to_msg)
}

pub fn admin_save_repo_policy(
  repo: String,
  visibility: String,
  to_msg: fn(Result(AdminConfig, String)) -> msg,
) -> Effect(msg) {
  call(
    fn(ok, err) { ffi_admin_save_repo_policy(repo, visibility, ok, err) },
    to_msg,
  )
}

pub fn admin_save_settings(
  settings: AccessSettings,
  to_msg: fn(Result(AdminConfig, String)) -> msg,
) -> Effect(msg) {
  call(fn(ok, err) { ffi_admin_save_settings(settings, ok, err) }, to_msg)
}

pub fn admin_issue_token(
  email: String,
  label: String,
  days: Int,
  to_msg: fn(Result(AdminConfig, String)) -> msg,
) -> Effect(msg) {
  call(
    fn(ok, err) { ffi_admin_issue_token(email, label, days, ok, err) },
    to_msg,
  )
}

pub fn admin_revoke_token(
  token_id: String,
  to_msg: fn(Result(AdminConfig, String)) -> msg,
) -> Effect(msg) {
  call(fn(ok, err) { ffi_admin_revoke_token(token_id, ok, err) }, to_msg)
}

@external(javascript, "./gas_git_ffi.mjs", "adminSaveBranchProtection")
fn ffi_admin_save_branch_protection(
  repo: String,
  rules: List(BranchRule),
  on_success: fn(AdminConfig) -> Nil,
  on_error: fn(String) -> Nil,
) -> Nil

@external(javascript, "./gas_git_ffi.mjs", "adminSetUserSuspended")
fn ffi_admin_set_user_suspended(
  email: String,
  suspended: Bool,
  on_success: fn(AdminConfig) -> Nil,
  on_error: fn(String) -> Nil,
) -> Nil

@external(javascript, "./gas_git_ffi.mjs", "adminRevokeUserCredentials")
fn ffi_admin_revoke_user_credentials(
  email: String,
  on_success: fn(AdminConfig) -> Nil,
  on_error: fn(String) -> Nil,
) -> Nil

@external(javascript, "./gas_git_ffi.mjs", "createFork")
fn ffi_create_fork(
  repo: String,
  on_success: fn(ForkResult) -> Nil,
  on_error: fn(String) -> Nil,
) -> Nil

@external(javascript, "./gas_git_ffi.mjs", "confirmAction")
fn ffi_confirm(message: String) -> Bool

pub fn admin_save_branch_protection(
  repo: String,
  rules: List(BranchRule),
  to_msg: fn(Result(AdminConfig, String)) -> msg,
) -> Effect(msg) {
  call(
    fn(ok, err) { ffi_admin_save_branch_protection(repo, rules, ok, err) },
    to_msg,
  )
}

pub fn admin_set_user_suspended(
  email: String,
  suspended: Bool,
  to_msg: fn(Result(AdminConfig, String)) -> msg,
) -> Effect(msg) {
  call(
    fn(ok, err) { ffi_admin_set_user_suspended(email, suspended, ok, err) },
    to_msg,
  )
}

pub fn admin_revoke_user_credentials(
  email: String,
  to_msg: fn(Result(AdminConfig, String)) -> msg,
) -> Effect(msg) {
  call(
    fn(ok, err) { ffi_admin_revoke_user_credentials(email, ok, err) },
    to_msg,
  )
}

pub fn create_fork(
  repo: String,
  to_msg: fn(Result(ForkResult, String)) -> msg,
) -> Effect(msg) {
  call(fn(ok, err) { ffi_create_fork(repo, ok, err) }, to_msg)
}

/// Ask the user to confirm (`window.confirm`), then dispatch `on_yes`.
pub fn confirm(message: String, on_yes: msg) -> Effect(msg) {
  effect.from(fn(dispatch) {
    case ffi_confirm(message) {
      True -> dispatch(on_yes)
      False -> Nil
    }
  })
}

@external(javascript, "./gas_git_ffi.mjs", "deleteRepository")
fn ffi_delete_repository(
  repo: String,
  confirm_name: String,
  on_success: fn(ServerState) -> Nil,
  on_error: fn(String) -> Nil,
) -> Nil

/// Delete a repository (administrators only; `confirm_name` must repeat its name).
pub fn delete_repository(
  repo: String,
  confirm_name: String,
  to_msg: fn(Result(ServerState, String)) -> msg,
) -> Effect(msg) {
  call(
    fn(ok, err) { ffi_delete_repository(repo, confirm_name, ok, err) },
    to_msg,
  )
}
