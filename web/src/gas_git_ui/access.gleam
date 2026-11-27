//// Sign-in, the account page (own access tokens) and the admin screen (users, per-repository
//// permissions, repository visibility, settings, tokens, audit log). See docs/ACCESS_CONTROL.md.
////
//// A self-contained MVU part embedded by `page`: `update` returns an `Outcome` telling the page when the
//// signed-in user changed (so it reloads the repository list).

import gas_git_ui/api
import gas_git_ui/types.{
  type AccessSettings, type AdminConfig, type AdminUser, type AuditEntry,
  type BranchRule, type TokenInfo, type Viewer, AccessSettings, AdminUser,
  BranchRule,
}
import gleam/int
import gleam/list
import gleam/option.{type Option, None, Some}
import gleam/string
import lustre/attribute
import lustre/effect.{type Effect}
import lustre/element.{type Element, text}
import lustre/element/html
import lustre/event

// ============================================================================
// Model & Msg
// ============================================================================

pub type Model {
  Model(
    viewer: Viewer,
    busy: Bool,
    message: Option(String),
    error: Option(String),
    // Sign-in
    login_email: String,
    login_code: String,
    code_sent: Bool,
    token_input: String,
    // Account page
    my_tokens: List(TokenInfo),
    new_token_label: String,
    new_token_days: String,
    issued_token: Option(String),
    // Admin screen
    admin: Option(AdminConfig),
    edit_user: AdminUser,
    edit_is_new: Bool,
    invite: Bool,
    grant_repo: String,
    grant_level: String,
    settings_draft: Option(AccessSettings),
    issue_email: String,
    issue_label: String,
    issue_days: String,
    // Branch protection editor
    rule_repo: String,
    rule_draft: BranchRule,
    rule_pushers: String,
  )
}

pub type Outcome {
  Unchanged
  ViewerChanged
}

pub type Msg {
  ViewerLoaded(Result(Viewer, String))
  LoginEmailInput(String)
  LoginCodeInput(String)
  RequestCode
  CodeRequested(Result(String, String))
  VerifyCode
  SignedIn(Result(Viewer, String))
  TokenInput(String)
  SignInWithToken
  SignOut
  SignedOut(Result(Viewer, String))
  MyTokensLoaded(Result(List(TokenInfo), String))
  NewTokenLabel(String)
  NewTokenDays(String)
  CreateMyToken
  MyTokenCreated(Result(types.IssuedToken, String))
  RevokeMyToken(String)
  DismissIssued
  AdminLoaded(Result(AdminConfig, String))
  NewUser
  EditUser(String)
  EditEmail(String)
  EditRole(String)
  EditCanCreate(Bool)
  EditDisabled(Bool)
  EditNote(String)
  EditInvite(Bool)
  SetGrant(repo: String, level: String)
  GrantRepoInput(String)
  GrantLevelInput(String)
  AddGrant
  SaveUser
  DeleteUser(String)
  SetVisibility(repo: String, visibility: String)
  SettingsRequireToken(Bool)
  SettingsLoginCode(Bool)
  SettingsUserTokens(Bool)
  SettingsSessionHours(String)
  SettingsMaxDays(String)
  SaveSettings
  IssueEmail(String)
  IssueLabel(String)
  IssueDays(String)
  IssueToken
  RevokeToken(String)
  // Immediate revocation
  SuspendUser(email: String, suspended: Bool)
  ConfirmRevokeCredentials(String)
  RevokeCredentials(String)
  ConfirmDeleteUser(String)
  SettingsReadOnly(Bool)
  // Branch protection
  RuleRepo(String)
  RulePattern(String)
  RuleForce(Bool)
  RuleDeletion(Bool)
  RuleRestrict(Bool)
  RulePushers(String)
  RuleEnforceAdmins(Bool)
  AddRule
  RemoveRule(repo: String, pattern: String)
}

pub fn init() -> #(Model, Effect(Msg)) {
  #(
    Model(
      viewer: types.anonymous_viewer(),
      busy: False,
      message: None,
      error: None,
      login_email: "",
      login_code: "",
      code_sent: False,
      token_input: "",
      my_tokens: [],
      new_token_label: "",
      new_token_days: "",
      issued_token: None,
      admin: None,
      edit_user: types.empty_admin_user(),
      edit_is_new: True,
      invite: True,
      grant_repo: "",
      grant_level: "read",
      settings_draft: None,
      issue_email: "",
      issue_label: "",
      issue_days: "",
      rule_repo: "",
      rule_draft: types.empty_branch_rule(),
      rule_pushers: "",
    ),
    api.fetch_whoami(ViewerLoaded),
  )
}

/// Effects to run when the account page is opened.
pub fn load_account() -> Effect(Msg) {
  api.fetch_my_tokens(MyTokensLoaded)
}

/// Effects to run when the admin screen is opened.
pub fn load_admin() -> Effect(Msg) {
  api.admin_get_config(AdminLoaded)
}

/// The viewer from a repository list response (keeps the client in sync with what the server saw).
pub fn set_viewer(model: Model, viewer: Viewer) -> Model {
  Model(..model, viewer: viewer)
}

fn parse_days(raw: String) -> Int {
  case int.parse(string.trim(raw)) {
    Ok(n) if n > 0 -> n
    _ -> 0
  }
}

fn busy(model: Model) -> Model {
  Model(..model, busy: True, message: None, error: None)
}

fn failed(model: Model, err: String) -> Model {
  Model(..model, busy: False, error: Some(err))
}

fn with_admin(model: Model, config: AdminConfig) -> Model {
  Model(
    ..model,
    busy: False,
    admin: Some(config),
    settings_draft: Some(config.settings),
    issued_token: case config.issued_token {
      "" -> model.issued_token
      token -> Some(token)
    },
    message: case config.message {
      "" -> model.message
      m -> Some(m)
    },
  )
}

// ============================================================================
// Update
// ============================================================================

pub fn update(model: Model, msg: Msg) -> #(Model, Effect(Msg), Outcome) {
  case msg {
    ViewerLoaded(Ok(viewer)) -> #(
      Model(..model, viewer: viewer, error: case viewer.credential_error {
        "" -> model.error
        e -> Some("保存されていた資格情報は無効です: " <> e)
      }),
      effect.none(),
      Unchanged,
    )
    ViewerLoaded(Error(err)) -> #(failed(model, err), effect.none(), Unchanged)

    LoginEmailInput(v) -> #(
      Model(..model, login_email: v),
      effect.none(),
      Unchanged,
    )
    LoginCodeInput(v) -> #(
      Model(..model, login_code: v),
      effect.none(),
      Unchanged,
    )
    RequestCode -> #(
      busy(model),
      api.request_login_code(string.trim(model.login_email), CodeRequested),
      Unchanged,
    )
    CodeRequested(Ok(message)) -> #(
      Model(..model, busy: False, code_sent: True, message: Some(message)),
      effect.none(),
      Unchanged,
    )
    CodeRequested(Error(err)) -> #(failed(model, err), effect.none(), Unchanged)
    VerifyCode -> #(
      busy(model),
      api.verify_login_code(
        string.trim(model.login_email),
        string.trim(model.login_code),
        SignedIn,
      ),
      Unchanged,
    )
    TokenInput(v) -> #(Model(..model, token_input: v), effect.none(), Unchanged)
    SignInWithToken -> #(
      busy(model),
      api.sign_in_with_token(string.trim(model.token_input), SignedIn),
      Unchanged,
    )
    SignedIn(Ok(viewer)) -> #(
      Model(
        ..model,
        viewer: viewer,
        busy: False,
        login_code: "",
        code_sent: False,
        token_input: "",
        message: Some("ログインしました: " <> viewer.email),
      ),
      effect.none(),
      ViewerChanged,
    )
    SignedIn(Error(err)) -> #(failed(model, err), effect.none(), Unchanged)
    SignOut -> #(busy(model), api.sign_out(SignedOut), Unchanged)
    SignedOut(Ok(viewer)) -> #(
      Model(
        ..model,
        viewer: viewer,
        busy: False,
        admin: None,
        my_tokens: [],
        issued_token: None,
        message: Some("ログアウトしました。"),
      ),
      effect.none(),
      ViewerChanged,
    )
    SignedOut(Error(err)) -> #(failed(model, err), effect.none(), ViewerChanged)

    MyTokensLoaded(Ok(tokens)) -> #(
      Model(..model, busy: False, my_tokens: tokens),
      effect.none(),
      Unchanged,
    )
    MyTokensLoaded(Error(err)) -> #(
      failed(model, err),
      effect.none(),
      Unchanged,
    )
    NewTokenLabel(v) -> #(
      Model(..model, new_token_label: v),
      effect.none(),
      Unchanged,
    )
    NewTokenDays(v) -> #(
      Model(..model, new_token_days: v),
      effect.none(),
      Unchanged,
    )
    CreateMyToken -> #(
      busy(model),
      api.create_my_token(
        string.trim(model.new_token_label),
        parse_days(model.new_token_days),
        MyTokenCreated,
      ),
      Unchanged,
    )
    MyTokenCreated(Ok(issued)) -> #(
      Model(
        ..model,
        busy: False,
        my_tokens: issued.tokens,
        issued_token: Some(issued.token),
        new_token_label: "",
      ),
      effect.none(),
      Unchanged,
    )
    MyTokenCreated(Error(err)) -> #(
      failed(model, err),
      effect.none(),
      Unchanged,
    )
    RevokeMyToken(id) -> #(
      busy(model),
      api.revoke_my_token(id, MyTokensLoaded),
      Unchanged,
    )
    DismissIssued -> #(
      Model(..model, issued_token: None),
      effect.none(),
      Unchanged,
    )

    AdminLoaded(Ok(config)) -> #(
      with_admin(model, config),
      effect.none(),
      Unchanged,
    )
    AdminLoaded(Error(err)) -> #(failed(model, err), effect.none(), Unchanged)
    NewUser -> #(
      Model(
        ..model,
        edit_user: types.empty_admin_user(),
        edit_is_new: True,
        invite: True,
      ),
      effect.none(),
      Unchanged,
    )
    EditUser(email) -> {
      let found = case model.admin {
        Some(config) -> list.find(config.users, fn(u) { u.email == email })
        None -> Error(Nil)
      }
      case found {
        Ok(user) -> #(
          Model(..model, edit_user: user, edit_is_new: False, invite: False),
          effect.none(),
          Unchanged,
        )
        Error(Nil) -> #(model, effect.none(), Unchanged)
      }
    }
    EditEmail(v) -> edit(model, AdminUser(..model.edit_user, email: v))
    EditRole(v) -> edit(model, AdminUser(..model.edit_user, role: v))
    EditCanCreate(v) ->
      edit(model, AdminUser(..model.edit_user, can_create_repos: v))
    EditDisabled(v) -> edit(model, AdminUser(..model.edit_user, disabled: v))
    EditNote(v) -> edit(model, AdminUser(..model.edit_user, note: v))
    EditInvite(v) -> #(Model(..model, invite: v), effect.none(), Unchanged)
    SetGrant(repo, level) ->
      edit(
        model,
        AdminUser(
          ..model.edit_user,
          repos: types.set_grant(model.edit_user.repos, repo, level),
        ),
      )
    GrantRepoInput(v) -> #(
      Model(..model, grant_repo: v),
      effect.none(),
      Unchanged,
    )
    GrantLevelInput(v) -> #(
      Model(..model, grant_level: v),
      effect.none(),
      Unchanged,
    )
    AddGrant -> {
      let repo = types.normalize_repo_name(model.grant_repo)
      case repo {
        "" -> #(model, effect.none(), Unchanged)
        _ -> {
          let user =
            AdminUser(
              ..model.edit_user,
              repos: types.set_grant(
                model.edit_user.repos,
                repo,
                model.grant_level,
              ),
            )
          #(
            Model(..model, edit_user: user, grant_repo: ""),
            effect.none(),
            Unchanged,
          )
        }
      }
    }
    SaveUser -> #(
      busy(model),
      api.admin_save_user(
        AdminUser(..model.edit_user, email: string.trim(model.edit_user.email)),
        model.invite,
        AdminLoaded,
      ),
      Unchanged,
    )
    DeleteUser(email) -> #(
      Model(
        ..busy(model),
        edit_user: types.empty_admin_user(),
        edit_is_new: True,
      ),
      api.admin_delete_user(email, AdminLoaded),
      Unchanged,
    )
    ConfirmDeleteUser(email) -> #(
      model,
      api.confirm(
        email <> " を削除します。発行済みのトークンもすべて削除されます。よろしいですか?",
        DeleteUser(email),
      ),
      Unchanged,
    )
    SuspendUser(email, suspended) -> #(
      busy(model),
      api.admin_set_user_suspended(email, suspended, AdminLoaded),
      Unchanged,
    )
    ConfirmRevokeCredentials(email) -> #(
      model,
      api.confirm(
        email <> " のアクセストークンをすべて削除し、ログイン中のセッションを無効にします。よろしいですか?",
        RevokeCredentials(email),
      ),
      Unchanged,
    )
    RevokeCredentials(email) -> #(
      busy(model),
      api.admin_revoke_user_credentials(email, AdminLoaded),
      Unchanged,
    )
    SettingsReadOnly(v) ->
      settings(model, fn(s) { AccessSettings(..s, read_only: v) })
    RuleRepo(v) -> #(Model(..model, rule_repo: v), effect.none(), Unchanged)
    RulePattern(v) -> rule(model, BranchRule(..model.rule_draft, pattern: v))
    RuleForce(v) ->
      rule(model, BranchRule(..model.rule_draft, allow_force_push: v))
    RuleDeletion(v) ->
      rule(model, BranchRule(..model.rule_draft, allow_deletion: v))
    RuleRestrict(v) ->
      rule(model, BranchRule(..model.rule_draft, restrict_push: v))
    RuleEnforceAdmins(v) ->
      rule(model, BranchRule(..model.rule_draft, enforce_admins: v))
    RulePushers(v) -> #(
      Model(..model, rule_pushers: v),
      effect.none(),
      Unchanged,
    )
    AddRule ->
      case model.admin, types.normalize_repo_name(model.rule_repo) {
        Some(config), repo if repo != "" -> {
          let pushers =
            model.rule_pushers
            |> string.split(",")
            |> list.map(string.trim)
            |> list.filter(fn(e) { e != "" })
          let new_rule =
            BranchRule(
              ..model.rule_draft,
              pattern: string.trim(model.rule_draft.pattern),
              allowed_pushers: pushers,
            )
          let rules =
            types.branch_rules_of(config, repo)
            |> list.filter(fn(r) { r.pattern != new_rule.pattern })
            |> list.append([new_rule])
          #(
            Model(
              ..busy(model),
              rule_draft: types.empty_branch_rule(),
              rule_pushers: "",
            ),
            api.admin_save_branch_protection(repo, rules, AdminLoaded),
            Unchanged,
          )
        }
        _, _ -> #(
          Model(..model, error: Some("リポジトリを選んでください。")),
          effect.none(),
          Unchanged,
        )
      }
    RemoveRule(repo, pattern) ->
      case model.admin {
        Some(config) -> #(
          busy(model),
          api.admin_save_branch_protection(
            repo,
            list.filter(types.branch_rules_of(config, repo), fn(r) {
              r.pattern != pattern
            }),
            AdminLoaded,
          ),
          Unchanged,
        )
        None -> #(model, effect.none(), Unchanged)
      }
    SetVisibility(repo, visibility) -> #(
      busy(model),
      api.admin_save_repo_policy(repo, visibility, AdminLoaded),
      Unchanged,
    )
    SettingsRequireToken(v) ->
      settings(model, fn(s) {
        AccessSettings(..s, require_token_for_http_write: v)
      })
    SettingsLoginCode(v) ->
      settings(model, fn(s) { AccessSettings(..s, login_code_enabled: v) })
    SettingsUserTokens(v) ->
      settings(model, fn(s) { AccessSettings(..s, allow_user_tokens: v) })
    SettingsSessionHours(v) ->
      settings(model, fn(s) {
        AccessSettings(..s, session_hours: int.clamp(parse_days(v), 1, 6))
      })
    SettingsMaxDays(v) ->
      settings(model, fn(s) {
        AccessSettings(..s, max_token_days: parse_days(v))
      })
    SaveSettings ->
      case model.settings_draft {
        Some(draft) -> #(
          busy(model),
          api.admin_save_settings(draft, AdminLoaded),
          Unchanged,
        )
        None -> #(model, effect.none(), Unchanged)
      }
    IssueEmail(v) -> #(Model(..model, issue_email: v), effect.none(), Unchanged)
    IssueLabel(v) -> #(Model(..model, issue_label: v), effect.none(), Unchanged)
    IssueDays(v) -> #(Model(..model, issue_days: v), effect.none(), Unchanged)
    IssueToken -> #(
      Model(..busy(model), issued_token: None),
      api.admin_issue_token(
        string.trim(model.issue_email),
        string.trim(model.issue_label),
        parse_days(model.issue_days),
        AdminLoaded,
      ),
      Unchanged,
    )
    RevokeToken(id) -> #(
      busy(model),
      api.admin_revoke_token(id, AdminLoaded),
      Unchanged,
    )
  }
}

fn edit(model: Model, user: AdminUser) -> #(Model, Effect(Msg), Outcome) {
  #(Model(..model, edit_user: user), effect.none(), Unchanged)
}

fn rule(model: Model, draft: BranchRule) -> #(Model, Effect(Msg), Outcome) {
  #(Model(..model, rule_draft: draft), effect.none(), Unchanged)
}

fn settings(
  model: Model,
  change: fn(AccessSettings) -> AccessSettings,
) -> #(Model, Effect(Msg), Outcome) {
  case model.settings_draft {
    Some(s) -> #(
      Model(..model, settings_draft: Some(change(s))),
      effect.none(),
      Unchanged,
    )
    None -> #(model, effect.none(), Unchanged)
  }
}

// ============================================================================
// Views
// ============================================================================

fn button(label: String, disabled: Bool, msg: msg) -> Element(msg) {
  html.button(
    [
      attribute.type_("button"),
      attribute.disabled(disabled),
      event.on_click(msg),
    ],
    [text(label)],
  )
}

fn input(
  kind: String,
  placeholder: String,
  value: String,
  on_input: fn(String) -> msg,
) -> Element(msg) {
  html.input([
    attribute.type_(kind),
    attribute.placeholder(placeholder),
    attribute.value(value),
    event.on_input(on_input),
  ])
}

fn checkbox(
  label: String,
  checked: Bool,
  on_check: fn(Bool) -> msg,
) -> Element(msg) {
  html.label([], [
    html.input([
      attribute.type_("checkbox"),
      attribute.checked(checked),
      event.on_check(on_check),
    ]),
    text(" " <> label),
  ])
}

fn select(
  current: String,
  options: List(#(String, String)),
  on_change: fn(String) -> msg,
) -> Element(msg) {
  html.select(
    [event.on_change(on_change)],
    list.map(options, fn(o) {
      html.option(
        [attribute.value(o.0), attribute.selected(o.0 == current)],
        o.1,
      )
    }),
  )
}

fn format_ms(ms: Int) -> String {
  case ms <= 0 {
    True -> "無期限"
    False -> types.format_timestamp(ms / 1000)
  }
}

pub fn view_banners(model: Model) -> Element(msg) {
  html.div([], [
    case model.message {
      Some(m) ->
        html.p([attribute.attribute("role", "status")], [
          html.strong([], [text("OK: ")]),
          text(m),
        ])
      None -> text("")
    },
    case model.error {
      Some(e) ->
        html.p([attribute.attribute("role", "alert")], [
          html.strong([], [text("Error: ")]),
          text(e),
        ])
      None -> text("")
    },
  ])
}

/// Sign-in status bar (top of every page), with the sign-in form when signed out.
pub fn view_status(
  model: Model,
  to_msg: fn(Msg) -> page_msg,
  on_account: page_msg,
  on_admin: page_msg,
  on_home: page_msg,
) -> Element(page_msg) {
  let v = model.viewer
  html.section([attribute.id("gas-git-access-status")], [
    case v.authenticated {
      True ->
        html.p([], [
          text("ログイン中: "),
          html.strong([], [text(v.email)]),
          text(" (" <> types.source_label(v.source) <> ")"),
          case v.is_owner {
            True -> text(" — オーナー")
            False ->
              case v.is_admin {
                True -> text(" — 管理者")
                False -> text("")
              }
          },
          text(" "),
          button("リポジトリ一覧", False, on_home),
          text(" "),
          button("アカウント / トークン", False, on_account),
          case v.is_admin {
            True -> html.span([], [text(" "), button("管理画面", False, on_admin)])
            False -> text("")
          },
          case v.source {
            "login" | "token" ->
              html.span([], [
                text(" "),
                button("ログアウト", model.busy, to_msg(SignOut)),
              ])
            _ -> text("")
          },
        ])
      False -> element.map(view_sign_in(model), to_msg)
    },
    element.map(view_banners(model), to_msg),
  ])
}

fn view_sign_in(model: Model) -> Element(Msg) {
  let v = model.viewer
  html.details([], [
    html.summary([], [
      text("未ログイン — 公開 (public) のリポジトリだけが表示されています。ログインする"),
    ]),
    case v.login_code_enabled {
      True ->
        html.div([], [
          html.h3([], [text("Gmail でログイン")]),
          html.p([], [
            text("管理者に登録されたメールアドレスを入力すると、そのアドレスにログインコードが届きます。"),
          ]),
          input("email", "you@gmail.com", model.login_email, LoginEmailInput),
          text(" "),
          button("コードを送る", model.busy, RequestCode),
          case model.code_sent {
            True ->
              html.div([], [
                input("text", "6 桁のコード", model.login_code, LoginCodeInput),
                text(" "),
                button("ログイン", model.busy, VerifyCode),
              ])
            False -> text("")
          },
        ])
      False -> text("")
    },
    html.div([], [
      html.h3([], [text("アクセストークンでログイン")]),
      input("password", "gast_...", model.token_input, TokenInput),
      text(" "),
      button("ログイン", model.busy, SignInWithToken),
      html.p([], [
        html.small([], [
          text("トークンはこのタブの間だけ保持され (sessionStorage)、タブを閉じると消えます。"),
        ]),
      ]),
    ]),
  ])
}

fn view_tokens_table(
  tokens: List(TokenInfo),
  show_email: Bool,
  on_revoke: fn(String) -> msg,
  busy: Bool,
) -> Element(msg) {
  case tokens {
    [] -> html.p([], [text("発行済みのトークンはありません。")])
    _ ->
      html.table([attribute.attribute("border", "1")], [
        html.thead([], [
          html.tr(
            [],
            list.flatten([
              [html.th([], [text("ID")])],
              case show_email {
                True -> [html.th([], [text("ユーザー")])]
                False -> []
              },
              [
                html.th([], [text("ラベル")]),
                html.th([], [text("発行日時")]),
                html.th([], [text("有効期限")]),
                html.th([], [text("発行者")]),
                html.th([], [text("")]),
              ],
            ]),
          ),
        ]),
        html.tbody(
          [],
          list.map(tokens, fn(t) {
            html.tr(
              [],
              list.flatten([
                [html.td([], [html.code([], [text(t.id)])])],
                case show_email {
                  True -> [html.td([], [text(t.email)])]
                  False -> []
                },
                [
                  html.td([], [text(t.label)]),
                  html.td([], [text(format_ms(t.created_at_ms))]),
                  html.td([], [
                    text(format_ms(t.expires_at_ms)),
                    case t.expired {
                      True -> html.strong([], [text(" (期限切れ)")])
                      False -> text("")
                    },
                  ]),
                  html.td([], [text(t.created_by)]),
                  html.td([], [button("失効", busy, on_revoke(t.id))]),
                ],
              ]),
            )
          }),
        ),
      ])
  }
}

fn view_issued(model: Model, base_url: String) -> Element(Msg) {
  case model.issued_token {
    None -> text("")
    Some(token) ->
      html.div([attribute.attribute("role", "status")], [
        html.h3([], [text("新しいアクセストークン (この画面でしか表示されません)")]),
        html.pre([], [html.code([], [text(token)])]),
        html.p([], [text("git で使う設定 (どちらか):")]),
        html.pre([], [
          html.code([], [
            text(
              "git config --global gas.accessToken "
              <> token
              <> "\n# または\nexport GAS_GIT_ACCESS_TOKEN="
              <> token
              <> "\n\ngit clone gas::"
              <> base_url
              <> "/<repository>.git",
            ),
          ]),
        ]),
        button("閉じる (コピーしました)", False, DismissIssued),
      ])
  }
}

/// The account page: own permissions and access tokens.
pub fn view_account(model: Model, base_url: String) -> Element(Msg) {
  let v = model.viewer
  html.section([], [
    html.h2([], [text("アカウント")]),
    case v.authenticated {
      False -> html.p([], [text("ログインしてください。")])
      True ->
        html.div([], [
          html.p([], [
            text("メールアドレス: "),
            html.strong([], [text(v.email)]),
            text(" / ログイン方法: " <> types.source_label(v.source)),
          ]),
          html.p([], [
            text("リポジトリの作成: "),
            text(case v.can_create_repos {
              True -> "可"
              False -> "不可"
            }),
          ]),
          html.h3([], [text("アクセストークン (git-remote-gas / API 用)")]),
          view_issued(model, base_url),
          view_tokens_table(model.my_tokens, False, RevokeMyToken, model.busy),
          case v.allow_user_tokens || v.is_admin {
            False ->
              html.p([], [
                text("このサーバーではトークンは管理者だけが発行できます。"),
              ])
            True ->
              case v.source {
                "token" ->
                  html.p([], [
                    text(
                      "アクセストークンでログインしているときは、新しいトークンを発行できません (Google アカウントかログインコードでログインしてください)。",
                    ),
                  ])
                _ ->
                  html.div([], [
                    html.h4([], [text("新しいトークンを発行")]),
                    input(
                      "text",
                      "ラベル (例: laptop)",
                      model.new_token_label,
                      NewTokenLabel,
                    ),
                    text(" "),
                    input(
                      "number",
                      "有効日数 (空欄 = 上限)",
                      model.new_token_days,
                      NewTokenDays,
                    ),
                    text(" "),
                    button("発行", model.busy, CreateMyToken),
                  ])
              }
          },
        ])
    },
  ])
}

/// The admin screen. `repositories` = names of every repository (the admin sees all of them).
pub fn view_admin(
  model: Model,
  repositories: List(String),
  base_url: String,
) -> Element(Msg) {
  case model.admin {
    None ->
      html.section([], [
        html.h2([], [text("管理画面")]),
        html.p([], [text("読み込み中...")]),
      ])
    Some(config) ->
      html.section([], [
        html.h2([], [text("管理画面 — アクセス制御")]),
        html.p([], [
          text("オーナー (常にすべての権限): "),
          html.code([], [text(config.owner)]),
          text(
            " / 本日送信できるメール残数 (MailApp): " <> int.to_string(config.mail_quota),
          ),
        ]),
        view_users(model, config, repositories),
        html.hr([]),
        view_visibility(model, config, repositories),
        html.hr([]),
        view_branch_protection(model, config, repositories),
        html.hr([]),
        view_settings(model),
        html.hr([]),
        html.h3([], [text("アクセストークン")]),
        view_issued(model, base_url),
        view_tokens_table(config.tokens, True, RevokeToken, model.busy),
        html.h4([], [text("ユーザーにトークンを発行")]),
        html.p([], [
          html.small([], [
            text(
              "トークンはメールでは送りません。発行後に表示される値を安全な方法で渡すか、ユーザー自身に「アカウント」画面で発行してもらってください。",
            ),
          ]),
        ]),
        input("email", "user@gmail.com", model.issue_email, IssueEmail),
        text(" "),
        input("text", "ラベル", model.issue_label, IssueLabel),
        text(" "),
        input("number", "有効日数 (空欄 = 上限)", model.issue_days, IssueDays),
        text(" "),
        button("発行", model.busy, IssueToken),
        html.hr([]),
        view_audit(config.audit),
      ])
  }
}

fn grants_summary(user: AdminUser) -> String {
  case user.repos {
    [] -> "-"
    repos ->
      repos
      |> list.map(fn(entry) { entry.0 <> ":" <> entry.1 })
      |> string.join(", ")
  }
}

fn view_users(
  model: Model,
  config: AdminConfig,
  repositories: List(String),
) -> Element(Msg) {
  html.div([], [
    html.h3([], [text("ユーザー (Gmail / Google アカウント)")]),
    case config.users {
      [] ->
        html.p([], [
          text("まだユーザーはいません。オーナー以外は、public のリポジトリを読むことしかできません。"),
        ])
      users ->
        html.table([attribute.attribute("border", "1")], [
          html.thead([], [
            html.tr([], [
              html.th([], [text("メールアドレス")]),
              html.th([], [text("ロール")]),
              html.th([], [text("作成")]),
              html.th([], [text("状態")]),
              html.th([], [text("リポジトリ権限")]),
              html.th([], [text("メモ")]),
              html.th([], [text("")]),
            ]),
          ]),
          html.tbody(
            [],
            list.map(users, fn(u) {
              html.tr([], [
                html.td([], [text(u.email)]),
                html.td([], [
                  text(case u.role {
                    "admin" -> "管理者"
                    _ -> "ユーザー"
                  }),
                ]),
                html.td([], [
                  text(case u.can_create_repos {
                    True -> "可"
                    False -> "-"
                  }),
                ]),
                html.td([], [
                  text(case u.disabled {
                    True -> "無効"
                    False -> "有効"
                  }),
                ]),
                html.td([], [text(grants_summary(u))]),
                html.td([], [text(u.note)]),
                html.td([], [
                  button("編集", model.busy, EditUser(u.email)),
                  text(" "),
                  case u.disabled {
                    False ->
                      button("停止", model.busy, SuspendUser(u.email, True))
                    True ->
                      button("再開", model.busy, SuspendUser(u.email, False))
                  },
                  text(" "),
                  button(
                    "トークン・セッションを失効",
                    model.busy,
                    ConfirmRevokeCredentials(u.email),
                  ),
                  text(" "),
                  button("削除", model.busy, ConfirmDeleteUser(u.email)),
                ]),
              ])
            }),
          ),
        ])
    },
    view_user_form(model, repositories),
  ])
}

fn view_user_form(model: Model, repositories: List(String)) -> Element(Msg) {
  let u = model.edit_user
  let grant_options = [
    #("none", "なし"),
    #("read", "読み取り (clone / fetch / 閲覧)"),
    #("fork", "fork (読み取り + 自分の forks/<メール>/ にだけ push)"),
    #("write", "読み書き (push も可)"),
  ]
  // Every known repository, plus repositories only present in the grants (e.g. deleted ones).
  let repo_names =
    list.append(repositories, list.map(u.repos, fn(entry) { entry.0 }))
    |> list.unique
    |> list.sort(string.compare)
  html.div([], [
    html.h4([], [
      text(case model.edit_is_new {
        True -> "ユーザーを追加"
        False -> "ユーザーを編集: " <> u.email
      }),
      text(" "),
      button("新規入力に戻す", model.busy, NewUser),
    ]),
    html.p([], [
      text("メールアドレス: "),
      case model.edit_is_new {
        True -> input("email", "user@gmail.com", u.email, EditEmail)
        False -> html.code([], [text(u.email)])
      },
    ]),
    html.p([], [
      text("ロール: "),
      select(
        u.role,
        [#("user", "ユーザー"), #("admin", "管理者 (オーナーのみ付与可)")],
        EditRole,
      ),
      text(" "),
      checkbox("リポジトリを作成できる", u.can_create_repos, EditCanCreate),
      text(" "),
      checkbox("無効化 (すべてのアクセスを止める)", u.disabled, EditDisabled),
    ]),
    html.p([], [text("メモ: "), input("text", "", u.note, EditNote)]),
    html.table([attribute.attribute("border", "1")], [
      html.thead([], [
        html.tr([], [
          html.th([], [text("リポジトリ")]),
          html.th([], [text("権限")]),
        ]),
      ]),
      html.tbody(
        [],
        list.map(repo_names, fn(repo) {
          let current = case list.key_find(u.repos, repo) {
            Ok(g) -> g
            Error(Nil) -> "none"
          }
          html.tr([], [
            html.td([], [text(repo <> ".git")]),
            html.td([], [
              select(current, grant_options, fn(level) { SetGrant(repo, level) }),
            ]),
          ])
        }),
      ),
    ]),
    html.p([], [
      text("まだ作成していないリポジトリにも付与できます: "),
      input("text", "repository", model.grant_repo, GrantRepoInput),
      select(model.grant_level, list.drop(grant_options, 1), GrantLevelInput),
      button("追加", model.busy, AddGrant),
    ]),
    html.p([], [
      checkbox("保存時に招待メールを送る (Gmail 宛。トークンは含めません)", model.invite, EditInvite),
    ]),
    button("保存", model.busy, SaveUser),
  ])
}

fn view_visibility(
  model: Model,
  config: AdminConfig,
  repositories: List(String),
) -> Element(Msg) {
  let names =
    list.append(repositories, list.map(config.repo_policies, fn(p) { p.0 }))
    |> list.unique
    |> list.sort(string.compare)
  let options = [
    #("private", types.visibility_label("private")),
    #("internal", types.visibility_label("internal")),
    #("public", types.visibility_label("public")),
  ]
  html.div([], [
    html.h3([], [text("リポジトリの公開範囲")]),
    html.p([], [
      html.small([], [
        text("公開範囲で与えられるのは読み取りだけです。push には必ずユーザーごとの「読み書き」権限が必要です。"),
      ]),
    ]),
    case names {
      [] -> html.p([], [text("リポジトリがありません。")])
      _ ->
        html.table([attribute.attribute("border", "1")], [
          html.tbody(
            [],
            list.map(names, fn(repo) {
              html.tr([], [
                html.td([], [text(repo <> ".git")]),
                html.td([], [
                  select(types.visibility_of(config, repo), options, fn(v) {
                    SetVisibility(repo, v)
                  }),
                ]),
              ])
            }),
          ),
        ])
    },
    case model.busy {
      True -> html.p([], [text("保存中...")])
      False -> text("")
    },
  ])
}

fn yes_no(b: Bool) -> String {
  case b {
    True -> "可"
    False -> "不可"
  }
}

fn view_branch_protection(
  model: Model,
  config: AdminConfig,
  repositories: List(String),
) -> Element(Msg) {
  let d = model.rule_draft
  let names =
    list.append(repositories, list.map(config.branch_protection, fn(p) { p.0 }))
    |> list.unique
    |> list.sort(string.compare)
  html.div([], [
    html.h3([], [text("ブランチ保護")]),
    html.p([], [
      html.small([], [
        text(
          "パターン: main / release/* (* は / を含まない) / feature/** (** は何でも) / refs/tags/v* (refs/ から書くと ref 全体に一致)。管理者には「管理者にも適用」をオンにしたルールだけが効きます。fork (forks/<メール>/…) にはルールは効きません。",
        ),
      ]),
    ]),
    case config.branch_protection {
      [] -> html.p([], [text("保護されたブランチはありません。")])
      _ ->
        html.table([attribute.attribute("border", "1")], [
          html.thead([], [
            html.tr([], [
              html.th([], [text("リポジトリ")]),
              html.th([], [text("パターン")]),
              html.th([], [text("force push")]),
              html.th([], [text("削除")]),
              html.th([], [text("push できる人")]),
              html.th([], [text("管理者にも適用")]),
              html.th([], [text("")]),
            ]),
          ]),
          html.tbody(
            [],
            list.flat_map(config.branch_protection, fn(entry) {
              list.map(entry.1, fn(r) {
                html.tr([], [
                  html.td([], [text(entry.0 <> ".git")]),
                  html.td([], [html.code([], [text(r.pattern)])]),
                  html.td([], [text(yes_no(r.allow_force_push))]),
                  html.td([], [text(yes_no(r.allow_deletion))]),
                  html.td([], [
                    text(case r.restrict_push {
                      False -> "書き込み権限のある全員"
                      True ->
                        "管理者"
                        <> case r.allowed_pushers {
                          [] -> "のみ"
                          ps -> " + " <> string.join(ps, ", ")
                        }
                    }),
                  ]),
                  html.td([], [text(yes_no(r.enforce_admins))]),
                  html.td([], [
                    button("削除", model.busy, RemoveRule(entry.0, r.pattern)),
                  ]),
                ])
              })
            }),
          ),
        ])
    },
    html.h4([], [text("ルールを追加 (同じパターンは上書き)")]),
    html.p([], [
      text("リポジトリ: "),
      select(
        model.rule_repo,
        [#("", "選択してください"), ..list.map(names, fn(n) { #(n, n <> ".git") })],
        RuleRepo,
      ),
      text(" パターン: "),
      input("text", "main", d.pattern, RulePattern),
    ]),
    html.p([], [
      checkbox("force push を許可", d.allow_force_push, RuleForce),
      text(" "),
      checkbox("削除を許可", d.allow_deletion, RuleDeletion),
      text(" "),
      checkbox("管理者にも適用", d.enforce_admins, RuleEnforceAdmins),
    ]),
    html.p([], [
      checkbox("push できる人を限定する", d.restrict_push, RuleRestrict),
      text(" 許可するメール (カンマ区切り、管理者は常に可): "),
      input(
        "text",
        "alice@gmail.com, bob@gmail.com",
        model.rule_pushers,
        RulePushers,
      ),
    ]),
    button("ルールを保存", model.busy, AddRule),
  ])
}

fn view_settings(model: Model) -> Element(Msg) {
  case model.settings_draft {
    None -> text("")
    Some(s) ->
      html.div([], [
        html.h3([], [text("設定")]),
        html.p([], [
          checkbox(
            "読み取り専用モード (全員の push・リポジトリ作成・fork を停止。Drive の容量が足りないときなど)",
            s.read_only,
            SettingsReadOnly,
          ),
        ]),
        html.p([], [
          checkbox(
            "HTTP (git push / ?action=create_repo) の書き込みにアクセストークンを必須にする",
            s.require_token_for_http_write,
            SettingsRequireToken,
          ),
        ]),
        html.p([], [
          html.small([], [
            text(
              "GAS は、本人の操作と、他サイトがブラウザの Google ログインを使って送らせた POST を区別できません。オンにすると、Google ログインだけでの push を拒否します (オーナーも git にトークンの設定が必要になります)。",
            ),
          ]),
        ]),
        html.p([], [
          checkbox(
            "Gmail のログインコードでのログインを許可する",
            s.login_code_enabled,
            SettingsLoginCode,
          ),
        ]),
        html.p([], [
          checkbox(
            "ユーザーが自分のアクセストークンを発行できる",
            s.allow_user_tokens,
            SettingsUserTokens,
          ),
        ]),
        html.p([], [
          text("ログインセッションの長さ (時間, 1〜6): "),
          input(
            "number",
            "6",
            int.to_string(s.session_hours),
            SettingsSessionHours,
          ),
        ]),
        html.p([], [
          text("アクセストークンの最長有効日数 (0 = 無期限を許可): "),
          input(
            "number",
            "365",
            int.to_string(s.max_token_days),
            SettingsMaxDays,
          ),
        ]),
        button("設定を保存", model.busy, SaveSettings),
      ])
  }
}

fn view_audit(entries: List(AuditEntry)) -> Element(Msg) {
  html.div([], [
    html.h3([], [text("監査ログ (新しい順、最大 40 件)")]),
    case entries {
      [] -> html.p([], [text("まだ記録はありません。")])
      _ ->
        html.table([attribute.attribute("border", "1")], [
          html.tbody(
            [],
            list.map(entries, fn(a) {
              html.tr([], [
                html.td([], [text(format_ms(a.at_ms))]),
                html.td([], [text(a.actor)]),
                html.td([], [html.code([], [text(a.action)])]),
                html.td([], [text(a.detail)]),
              ])
            }),
          ),
        ])
    },
  ])
}
