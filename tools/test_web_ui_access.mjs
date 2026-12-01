// `make test-access`: drives the compiled Gleam Web UI (page.init / update / view) in Node against the real component:
// window.google.script.run is bridged to the GAS globals of dist/main.js (auth_e2e.js harness).
import { createRequire } from "module";
const require = createRequire(import.meta.url);
const ROOT = process.argv[2];
const H = require("./test_access_control.cjs");
const BUILD = ROOT + "/web/build/dev/javascript";

function memStorage() {
  const m = new Map();
  return { getItem: (k) => (m.has(k) ? m.get(k) : null), setItem: (k, v) => m.set(k, String(v)), removeItem: (k) => m.delete(k), key: (i) => [...m.keys()][i] ?? null, get length() { return m.size; } };
}
let pending = 0;
function runner() {
  let ok = () => {}, fail = () => {};
  const r = new Proxy({}, {
    get(_, name) {
      if (name === "withSuccessHandler") return (f) => { ok = f; return r; };
      if (name === "withFailureHandler") return (f) => { fail = f; return r; };
      return (...args) => {
        pending++;
        setTimeout(() => {
          pending--;
          let res;
          try { res = H.ctx[name](...args.map((a) => (a === null ? undefined : a))); } catch (e) { fail(e); return; }
          ok(res);
        }, 0);
      };
    },
  });
  return r;
}
globalThis.window = { google: { script: { get run() { return runner(); } } }, sessionStorage: memStorage(), localStorage: memStorage(), location: { href: "https://script.google.com/macros/s/TEST/exec" } };

const page = await import(BUILD + "/gas_git_ui/gas_git_ui/page.mjs");
const access = await import(BUILD + "/gas_git_ui/gas_git_ui/access.mjs");
const effect = await import(BUILD + "/lustre/lustre/effect.mjs");
const element = await import(BUILD + "/lustre/lustre/element.mjs");

let model;
const noop = () => undefined;
function dispatch(msg) {
  const [m, eff] = page.update(model, msg);
  model = m;
  effect.perform(eff, dispatch, noop, noop, noop, noop, noop, noop);
}
async function settle() {
  for (let i = 0; i < 50; i++) { await new Promise((r) => setTimeout(r, 1)); if (pending === 0) { await new Promise((r) => setTimeout(r, 1)); if (pending === 0) return; } }
}
const html = () => element.to_string(page.view(model));
const A = (m) => new page.AccessMsg(m);
let failures = 0;
function check(name, cond, extra) {
  console.log((cond ? "ok   " : "FAIL ") + name + (cond || extra === undefined ? "" : "\n     " + String(extra).slice(0, 300)));
  if (!cond) failures++;
}

await new Promise((r) => setTimeout(r, 60)); // $init
// Owner prepares data.
H.as(H.OWNER);
H.ctx.git_create_repo(null, "alpha", null);
H.ctx.git_create_repo(null, "beta", null);
H.ctx.git_admin_save_user(null, JSON.stringify({ email: "alice@gmail.com", repos: { alpha: "read" } }), false);

// 1. Anonymous Gmail visitor
H.as("");
let [m0, e0] = page.init(undefined);
model = m0;
effect.perform(e0, dispatch, noop, noop, noop, noop, noop, noop);
await settle();
let out = html();
check("anonymous: sign-in form shown", out.includes("Gmail でログイン") && out.includes("アクセストークンでログイン"), out.slice(0, 500));
check("anonymous: no repositories, no create form, no drive id", !out.includes("alpha.git") && !out.includes("新規リポジトリ作成") && !out.includes("GIT_DRIVE_FOLDER_ID"));

// 2. Login with a Gmail code
H.S.mails = [];
dispatch(A(new access.LoginEmailInput("alice@gmail.com")));
dispatch(A(new access.RequestCode()));
await settle();
check("login: code mailed", H.S.mails.length === 1 && html().includes("6 桁のコード"));
const code = H.S.mails[0].body.match(/\b(\d{6})\b/)[1];
dispatch(A(new access.LoginCodeInput(code)));
dispatch(A(new access.VerifyCode()));
await settle();
out = html();
check("login: signed in as alice", out.includes("alice@gmail.com") && out.includes("ログインコード"), out.slice(0, 600));
check("login: credential stored in sessionStorage", /^gass_/.test(window.sessionStorage.getItem("gas_git_credential") || ""));
check("login: alpha listed with read permission, beta hidden", out.includes("alpha.git") && out.includes("読み取り") && !out.includes("beta.git"));
check("login: no create form for alice", !out.includes("新規リポジトリ作成"));
check("login: no admin button for alice", !out.includes("管理画面"));

// 3. Account page: issue own token
dispatch(new page.OpenAccount());
await settle();
dispatch(A(new access.NewTokenLabel("laptop")));
dispatch(A(new access.CreateMyToken()));
await settle();
out = html();
check("account: issued token shown once with git config hint", /gast_[0-9a-f]{12}_[0-9a-f]{48}/.test(out) && out.includes("git config --global gas.accessToken"), out.slice(0, 800));
const aliceToken = out.match(/gast_[0-9a-f]{12}_[0-9a-f]{48}/)[0];
dispatch(A(new access.DismissIssued()));
check("account: token hidden after dismiss, listed by label", !html().includes(aliceToken) && html().includes("laptop"));

// 4. Logout clears credential and caches
window.localStorage.setItem("gas_git_detail_alpha_x", "{}");
dispatch(A(new access.SignOut()));
await settle();
out = html();
check("logout: back to anonymous", out.includes("Gmail でログイン") && !out.includes("alpha.git"));
check("logout: credential and cached commit data removed", !window.sessionStorage.getItem("gas_git_credential") && window.localStorage.getItem("gas_git_detail_alpha_x") === null);

// 5. Sign in with the token
dispatch(A(new access.TokenInput(aliceToken)));
dispatch(A(new access.SignInWithToken()));
await settle();
check("token sign-in works", html().includes("alice@gmail.com") && html().includes("アクセストークン"));
dispatch(A(new access.TokenInput("gast_bad")));
dispatch(A(new access.SignOut()));
await settle();

// 6. Owner: admin screen
H.as(H.OWNER);
window.sessionStorage.removeItem("gas_git_credential");
[m0, e0] = page.init(undefined);
model = m0;
effect.perform(e0, dispatch, noop, noop, noop, noop, noop, noop);
await settle();
out = html();
check("owner: admin button + drive folder shown + create form", out.includes("管理画面") && out.includes("GIT_DRIVE_FOLDER_ID") && out.includes("新規リポジトリ作成"));
dispatch(new page.OpenAdmin());
await settle();
out = html();
check("admin: users table lists alice", out.includes("alice@gmail.com") && out.includes("alpha:read"), out.slice(0, 500));
check("admin: visibility table lists repos", out.includes("リポジトリの公開範囲") && out.includes("beta.git"));
dispatch(A(new access.EditUser("alice@gmail.com")));
dispatch(A(new access.SetGrant("beta", "write")));
dispatch(A(new access.EditCanCreate(true)));
dispatch(A(new access.SaveUser()));
await settle();
let cfg = H.J(H.ctx.git_admin_get_config(null));
const alice = cfg.users.find((u) => u.email === "alice@gmail.com");
check("admin: edit saved (beta write, alpha read, can create)", alice.repos.beta === "write" && alice.repos.alpha === "read" && alice.can_create_repos === true, JSON.stringify(alice));
dispatch(A(new access.NewUser()));
dispatch(A(new access.EditEmail("bob@gmail.com")));
dispatch(A(new access.GrantRepoInput("future-repo.git")));
dispatch(A(new access.AddGrant()));
H.S.mails = [];
dispatch(A(new access.SaveUser()));
await settle();
cfg = H.J(H.ctx.git_admin_get_config(null));
check("admin: new user with grant on a not-yet-created repo + invitation", cfg.users.some((u) => u.email === "bob@gmail.com" && u.repos["future-repo"] === "read") && H.S.mails.length === 1, JSON.stringify(cfg.users));
check("admin: invitation message shown", html().includes("招待メールを送信しました"));
dispatch(A(new access.SetVisibility("beta", "public")));
await settle();
check("admin: visibility saved", H.J(H.ctx.git_admin_get_config(null)).repo_policies.beta === "public");
dispatch(A(new access.SettingsRequireToken(true)));
dispatch(A(new access.SettingsSessionHours("3")));
dispatch(A(new access.SaveSettings()));
await settle();
const st = H.J(H.ctx.git_admin_get_config(null)).settings;
check("admin: settings saved", st.require_token_for_http_write === true && st.session_hours === 3, JSON.stringify(st));
dispatch(A(new access.IssueEmail("bob@gmail.com")));
dispatch(A(new access.IssueLabel("ci")));
dispatch(A(new access.IssueToken()));
await settle();
out = html();
check("admin: issued token displayed", /gast_[0-9a-f]{12}_/.test(out) && out.includes("ci"));
const bobTokenId = H.J(H.ctx.git_admin_get_config(null)).tokens.find((t) => t.label === "ci").id;
dispatch(A(new access.RevokeToken(bobTokenId)));
await settle();
check("admin: token revoked", !H.J(H.ctx.git_admin_get_config(null)).tokens.some((t) => t.id === bobTokenId));
check("admin: audit log rendered", html().includes("監査ログ") && html().includes("token.revoke"));
dispatch(A(new access.DeleteUser("bob@gmail.com")));
await settle();
check("admin: user deleted", !H.J(H.ctx.git_admin_get_config(null)).users.some((u) => u.email === "bob@gmail.com"));
// error path is shown
dispatch(A(new access.NewUser()));
dispatch(A(new access.EditEmail("not-an-email")));
dispatch(A(new access.SaveUser()));
await settle();
check("admin: server error displayed", html().includes("Invalid email address"));

// 7. Immediate revocation, branch protection, read-only mode, forks (admin screen)
H.ctx.git_admin_save_user(null, JSON.stringify({ email: "frank@gmail.com", repos: { alpha: "fork" } }), false);
dispatch(new page.OpenAdmin());
await settle();
check("admin: fork grant shown", html().includes("alpha:fork") && html().includes("停止") && html().includes("トークン・セッションを失効"));
dispatch(A(new access.SuspendUser("frank@gmail.com", true)));
await settle();
check("admin: suspend is one click", H.J(H.ctx.git_admin_get_config(null)).users.find((u) => u.email === "frank@gmail.com").disabled === true && html().includes("再開"));
dispatch(A(new access.SuspendUser("frank@gmail.com", false)));
await settle();
H.ctx.git_admin_issue_token(null, "frank@gmail.com", "f", null);
dispatch(A(new access.ConfirmRevokeCredentials("frank@gmail.com")));
await settle();
check("admin: revoke deletes tokens", !H.J(H.ctx.git_admin_get_config(null)).tokens.some((t) => t.email === "frank@gmail.com"));
dispatch(A(new access.RuleRepo("alpha")));
dispatch(A(new access.RulePattern("release/*")));
dispatch(A(new access.RuleRestrict(true)));
dispatch(A(new access.RulePushers("Frank@gmail.com, ")));
dispatch(A(new access.AddRule()));
await settle();
let rules = H.J(H.ctx.git_admin_get_config(null)).branch_protection.alpha || [];
check("admin: branch rule saved", rules.length === 1 && rules[0].pattern === "release/*" && rules[0].restrict_push && rules[0].allowed_pushers[0] === "frank@gmail.com", JSON.stringify(rules));
check("admin: branch rule listed", html().includes("release/*") && html().includes("管理者 + frank@gmail.com"));
dispatch(A(new access.RemoveRule("alpha", "release/*")));
await settle();
check("admin: branch rule removed", !H.J(H.ctx.git_admin_get_config(null)).branch_protection.alpha);
dispatch(A(new access.SettingsReadOnly(true)));
dispatch(A(new access.SaveSettings()));
await settle();
check("admin: read-only mode saved", H.J(H.ctx.git_admin_get_config(null)).settings.read_only === true);
dispatch(A(new access.SettingsReadOnly(false)));
dispatch(A(new access.SaveSettings()));
await settle();
dispatch(new page.BackToOverview());
dispatch(new page.CreateFork("alpha"));
await settle();
check("fork of an empty repository explains why it failed", html().includes("push a first commit before forking"));

// 8. Repository deletion from the admin screen
dispatch(new page.OpenAdmin());
await settle();
check("admin: delete section shown", html().includes("リポジトリの削除"));
dispatch(new page.DeleteRepoSelect("beta"));
dispatch(new page.DeleteRepoConfirmInput("bet"));
check("admin: delete button disabled until the name matches", /<button[^>]*disabled[^>]*>削除する</.test(html()));
dispatch(new page.DeleteRepoConfirmInput("beta"));
check("admin: delete button enabled after typing the name", !/<button[^>]*disabled[^>]*>削除する</.test(html()));
dispatch(new page.RequestDeleteRepo());
await settle();
check("admin: repository deleted", !H.J(H.ctx.git_list_repos(null)).repositories.some((r) => r.name === "beta") && html().includes("was deleted"), html().slice(0, 300));

console.log(failures === 0 ? "\nUI ALL PASSED" : `\n${failures} UI FAILED`);
process.exit(failures === 0 ? 0 : 1);
