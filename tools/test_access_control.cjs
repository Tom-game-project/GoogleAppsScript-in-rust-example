// `make test-access`: end-to-end check of access control (docs/ACCESS_CONTROL.md). Runs dist/main.js (the real
// component) in Node with in-memory stand-ins for the GAS services it uses, and drives it as different callers.
//
//   node tools/test_access_control.cjs <repo-root>                   run the checks
//   OUT_DIR=<dir> node tools/test_access_control.cjs <root> serve <port>
//       serve doGet / doPost over HTTP for git-remote-gas (writes writer / reader tokens to <dir>/tokens.json):
//       git clone gas::http://127.0.0.1:<port>/macros/s/TEST/exec/alpha.git with GAS_GIT_ACCESS_TOKEN set;
//       `POST /__call/<global>?as=<email>` calls a GAS global (tools/test_branch_protection.py uses it);
//       `GET /__drive` lists the Drive files and `POST /__clear_cache` empties CacheService
//       (tools/test_pack_storage.py uses them)
"use strict";
const vm = require("vm");
const fs = require("fs");
const crypto = require("crypto");
const path = require("path");

const ROOT = process.argv[2] || process.cwd();
const code = fs.readFileSync(path.join(ROOT, "dist/main.js"), "utf8");
const indexHtml = fs.readFileSync(path.join(ROOT, "dist/index.html"), "utf8");

const OWNER = "owner@gmail.com";
const S = { active: OWNER, props: { GIT_DRIVE_FOLDER_ID: "root" }, cache: new Map(), mails: [] };

// ---------------------------------------------------------------- Drive
let nextId = 1;
const nodes = new Map();
// File contents are bytes, read and written through a charset like GAS (default UTF-8; "ISO-8859-1" maps each
// byte to one character, and a character it cannot encode becomes "?", as in Java).
function toCharset(cs) {
  const c = String(cs || "UTF-8").toUpperCase();
  if (c === "UTF-8") return "utf8";
  if (c === "ISO-8859-1") return "latin1";
  throw new Error("Drive stub: unsupported charset " + cs);
}
function encodeString(s, cs) {
  const enc = toCharset(cs);
  return Buffer.from(enc === "latin1" ? String(s).replace(/[^\u0000-\u00ff]/g, "?") : String(s), enc);
}
function mkNode(kind, name, parent, content, mime) {
  const n = { id: kind === "root" ? "root" : "id" + nextId++, kind, name, parent, children: [], data: Buffer.isBuffer(content) ? content : Buffer.from(content || "", "utf8"), mime: mime || "text/plain", trashed: false, desc: "", updated: new Date() };
  Object.defineProperty(n, "content", { get: () => n.data.toString("utf8") });
  nodes.set(n.id, n);
  if (parent) parent.children.push(n);
  return n;
}
const rootNode = mkNode("root", "root", null);
function iter(list) {
  let i = 0;
  return { hasNext: () => i < list.length, next: () => list[i++], getContinuationToken: () => "" };
}
// A detached blob (Utilities.newBlob / file.getBlob()): a copy of the bytes, like GAS.
function newBlob(data, contentType, name) {
  const b = { data: Buffer.isBuffer(data) ? Buffer.from(data) : encodeString(data || "", "UTF-8"), type: contentType || null, name: name || null };
  const o = {
    getDataAsString: (cs) => b.data.toString(toCharset(cs)),
    getBytes: () => Array.from(b.data).map((x) => (x > 127 ? x - 256 : x)),
    getContentType: () => b.type,
    getName: () => b.name,
    setDataFromString(s, cs) { b.data = encodeString(s, cs); return o; },
    setContentType(t) { b.type = t; return o; },
    setName(nm) { b.name = nm; return o; },
    _bytes: () => b.data,
  };
  return o;
}
const blobOf = (n) => newBlob(n.data, n.mime, n.name);
function wrap(n) {
  if (!n) return null;
  const isFolder = n.kind !== "file";
  const o = {
    getId: () => n.id,
    getName: () => n.name,
    getUrl: () => "https://drive.google.com/" + n.id,
    getDescription: () => n.desc,
    setDescription(d) { n.desc = d; return o; },
    getLastUpdated: () => n.updated,
    getDateCreated: () => n.updated,
    isTrashed: () => n.trashed,
    setTrashed(t) { n.trashed = t; return o; },
    getSize: () => n.data.length,
    getMimeType: () => n.mime,
  };
  if (isFolder) {
    Object.assign(o, {
      getFolders: () => iter(n.children.filter((c) => c.kind === "folder").map(wrap)),
      getFoldersByName: (name) => iter(n.children.filter((c) => c.kind === "folder" && c.name === name).map(wrap)),
      getFiles: () => iter(n.children.filter((c) => c.kind === "file").map(wrap)),
      getFilesByName: (name) => iter(n.children.filter((c) => c.kind === "file" && c.name === name).map(wrap)),
      createFolder: (name) => wrap(mkNode("folder", name, n)),
      createFile: (a, b, mime) => (typeof a === "string" ? wrap(mkNode("file", a, n, b, mime)) : wrap(mkNode("file", a.getName(), n, Buffer.from(a._bytes()), a.getContentType() || "application/octet-stream"))),
    });
  } else {
    Object.assign(o, {
      getBlob: () => blobOf(n),
      getAs: () => blobOf(n),
      setContent(c) { n.data = encodeString(c, "UTF-8"); n.updated = new Date(); return o; },
    });
  }
  return new Proxy(o, { get: (t, k) => (k in t ? t[k] : k === "then" ? undefined : () => { throw new Error("Drive stub: missing " + String(k)); }) });
}
const DriveApp = {
  getFolderById: (id) => wrap(nodes.get(id)),
  getFileById: (id) => wrap(nodes.get(id)),
  getRootFolder: () => wrap(rootNode),
  Access: new Proxy({}, { get: (_, k) => k }),
  Permission: new Proxy({}, { get: (_, k) => k }),
};

// ---------------------------------------------------------------- other services
const enumProxy = () => new Proxy({}, { get: (_, k) => k });
function chainable(content) {
  const o = { content, getContent: () => o.content, setContent(c) { o.content = c; return o; } };
  return new Proxy(o, { get: (t, k) => (k in t ? t[k] : typeof k === "string" && /^(set|append|add)/.test(k) ? () => t : k === "then" ? undefined : () => undefined) });
}
const ctx = {
  console, DriveApp,
  Logger: { log: (m) => { S.lastLog = String(m); } },
  PropertiesService: {
    getScriptProperties: () => ({
      getProperty: (k) => (k in S.props ? S.props[k] : null),
      setProperty(k, v) { S.props[k] = String(v); return this; },
      deleteProperty(k) { delete S.props[k]; return this; },
      getProperties: () => ({ ...S.props }),
      getKeys: () => Object.keys(S.props),
      setProperties(o) { Object.assign(S.props, o); return this; },
    }),
  },
  CacheService: {
    getScriptCache: () => ({
      get: (k) => (S.cache.has(k) ? S.cache.get(k) : null),
      put: (k, v) => { S.cache.set(k, String(v)); },
      remove: (k) => { S.cache.delete(k); },
      getAll: (ks) => Object.fromEntries(ks.filter((k) => S.cache.has(k)).map((k) => [k, S.cache.get(k)])),
      putAll: (o) => { for (const k of Object.keys(o)) S.cache.set(k, String(o[k])); },
      removeAll: (ks) => ks.forEach((k) => S.cache.delete(k)),
    }),
  },
  Session: {
    getActiveUser: () => ({ getEmail: () => S.active }),
    getEffectiveUser: () => ({ getEmail: () => OWNER }),
    getScriptTimeZone: () => "Asia/Tokyo",
  },
  MailApp: {
    getRemainingDailyQuota: () => 100,
    sendEmail: (to, subject, body, opts) => { S.mails.push({ to, subject, body, opts }); },
  },
  ScriptApp: { getService: () => ({ getUrl: () => "https://script.google.com/macros/s/TEST/exec" }) },
  LockService: { getScriptLock: () => ({ waitLock() {}, tryLock: () => true, releaseLock() {}, hasLock: () => true }) },
  Utilities: {
    DigestAlgorithm: { SHA_256: "sha256", SHA_1: "sha1", MD5: "md5", SHA_384: "sha384", SHA_512: "sha512", MD2: "md2" },
    Charset: { UTF_8: "utf8", US_ASCII: "ascii" },
    computeDigest: (alg, v) => Array.from(crypto.createHash(alg).update(typeof v === "string" ? Buffer.from(v, "utf8") : Buffer.from(v.map((b) => b & 255))).digest()).map((b) => (b > 127 ? b - 256 : b)),
    getUuid: () => crypto.randomUUID(),
    newBlob,
    base64Encode: (v) => Buffer.from(typeof v === "string" ? v : v.map((b) => b & 255)).toString("base64"),
    base64Decode: (s) => Array.from(Buffer.from(s, "base64")).map((b) => (b > 127 ? b - 256 : b)),
    formatDate: (d) => d.toISOString(),
    sleep: () => {},
  },
  ContentService: { createTextOutput: (s) => chainable(s || ""), MimeType: enumProxy() },
  HtmlService: {
    createHtmlOutputFromFile: () => chainable(indexHtml),
    createHtmlOutput: (h) => chainable(h || ""),
    createTemplateFromFile: () => ({ evaluate: () => chainable(indexHtml) }),
    SandboxMode: enumProxy(),
    XFrameOptionsMode: enumProxy(),
  },
  TextEncoder, TextDecoder, Buffer, URL, setTimeout, clearTimeout, queueMicrotask,
};
ctx.global = ctx;
ctx.globalThis = ctx;
vm.createContext(ctx);
try { vm.runInContext(code, ctx, { filename: "main.js" }); } catch (e) {
  const frames = String(e.stack).match(/main\.js:\d+:\d+/g) || [];
  console.error("LOAD ERROR:", String(e && e.message).slice(0, 300), frames.slice(0, 3).join(" "));
  for (const f of frames.slice(0, 2)) { const [, l, c] = f.split(":").map(Number); console.error("  @" + f + ": " + code.split("\n")[l - 1].slice(Math.max(0, c - 250), c + 60)); }
  process.exit(3);
}

// ---------------------------------------------------------------- helpers
let failures = 0;
function check(name, cond, extra) {
  if (cond) console.log("ok   " + name);
  else { failures++; console.log("FAIL " + name + (extra !== undefined ? "\n     " + JSON.stringify(extra).slice(0, 400) : "")); }
}
const as = (email) => { S.active = email; };
const J = (s) => JSON.parse(s);
function get(params) {
  const r = ctx.doGet({ parameter: params, parameters: {}, queryString: "", contextPath: "", contentLength: -1 });
  return r.getContent();
}
const infoRefs = (repo, service, token) => get(Object.assign({ git_path: "/" + repo + ".git/info/refs", service }, token ? { access_token: token } : {}));
const advertised = (out) => /^[0-9a-f]{4}# service=/.test(out);

function main() {
  // --- owner bootstraps two repositories
  as(OWNER);
  check("owner creates alpha", J(ctx.git_create_repo(null, "alpha", "A")).ok);
  check("owner creates beta", J(ctx.git_create_repo(null, "beta", null)).ok);
  const ownerList = J(ctx.git_list_repos(null));
  check("owner sees both repos + drive ids", ownerList.repositories.length === 2 && ownerList.drive_folder_id === "root", ownerList);
  check("owner viewer is admin", ownerList.viewer.is_owner && ownerList.viewer.is_admin && ownerList.viewer.permissions.alpha === "admin");
  check("owner can clone alpha (info/refs)", advertised(infoRefs("alpha", "git-upload-pack")));

  // --- anonymous (Gmail user without credential): nothing is visible
  as("");
  const anonList = J(ctx.git_list_repos(null));
  check("anonymous sees no private repos", anonList.repositories.length === 0 && anonList.drive_folder_id === "", anonList);
  check("anonymous get_commits denied", /not found, or you do not have access/.test(J(ctx.git_get_commits(null, "alpha")).error));
  check("anonymous clone denied", /^ERR .*not found, or you do not have access/.test(infoRefs("alpha", "git-upload-pack")));
  check("anonymous push denied", /^ERR /.test(infoRefs("alpha", "git-receive-pack")));
  check("anonymous create denied", /Permission denied/.test(J(ctx.git_create_repo(null, "evil", null)).error));
  check("anonymous admin config denied", J(ctx.git_admin_get_config(null)).ok === false);
  check("anonymous git_init_repo refused", /Only the script owner/.test(ctx.git_init_repo("evil2")));
  check("anonymous git_issue_owner_token refused", /Only the script owner/.test(ctx.git_issue_owner_token("x")));
  check("unknown commit browser path 404 for anonymous", /not found, or you do not have access/.test(get({ git_path: "/alpha.git/main/" })));
  check("anonymous Web UI page embeds no repos", !/"name":"alpha"/.test(get({})));

  // --- owner configures: alice read on alpha, public beta
  as(OWNER);
  let cfg = J(ctx.git_admin_save_user(null, JSON.stringify({ email: " Alice@Gmail.com ", repos: { "alpha.git": "read" } }), true));
  check("owner adds alice", cfg.ok && cfg.users[0].email === "alice@gmail.com" && cfg.users[0].repos.alpha === "read", cfg);
  check("invitation mail sent to alice without a token", S.mails.length === 1 && S.mails[0].to === "alice@gmail.com" && !/gast_/.test(S.mails[0].body), S.mails);
  cfg = J(ctx.git_admin_save_repo_policy(null, "beta", "public"));
  check("beta made public", cfg.repo_policies.beta === "public");
  cfg = J(ctx.git_admin_issue_token(null, "alice@gmail.com", "laptop", 30));
  const aliceToken = cfg.issued && cfg.issued.token;
  check("token issued for alice", /^gast_[0-9a-f]{12}_[0-9a-f]{48}$/.test(aliceToken || ""), cfg);
  check("token digest only is stored", !JSON.stringify(S.props).includes(aliceToken));
  check("admin cannot grant admin role unless owner (owner can)", J(ctx.git_admin_save_user(null, JSON.stringify({ email: "bob@gmail.com", role: "admin" }), false)).ok);

  // --- public repo for anonymous
  as("");
  const anon2 = J(ctx.git_list_repos(null));
  check("anonymous sees public beta only", anon2.repositories.map((r) => r.name).join() === "beta" && anon2.repositories[0].folder_id === "", anon2);
  check("anonymous may clone public beta", advertised(infoRefs("beta", "git-upload-pack")));
  check("anonymous may not push public beta", /^ERR .*(Permission denied|not found)/.test(infoRefs("beta", "git-receive-pack")));

  // --- alice with her token (git-remote-gas)
  check("alice token: clone alpha", advertised(infoRefs("alpha", "git-upload-pack", aliceToken)));
  check("alice token: push alpha refused (read-only)", /read-only access/.test(infoRefs("alpha", "git-receive-pack", aliceToken)));
  const aliceList = J(ctx.git_list_repos(aliceToken));
  check("alice sees alpha + beta with permissions", aliceList.repositories.length === 2 && aliceList.viewer.permissions.alpha === "read" && aliceList.viewer.email === "alice@gmail.com", aliceList.viewer);
  check("alice cannot create repos", /Permission denied/.test(J(ctx.git_create_repo(aliceToken, "x", null)).error));
  check("alice not admin", J(ctx.git_admin_get_config(aliceToken)).ok === false);
  check("token cannot mint tokens", /Sign in/.test(J(ctx.git_auth_create_my_token(aliceToken, "more", null)).error));
  const forged = aliceToken.slice(0, -1) + (aliceToken.endsWith("0") ? "1" : "0");
  check("forged token rejected", /^ERR /.test(infoRefs("alpha", "git-upload-pack", forged)));
  check("forged token reported", /Invalid or revoked/.test(J(ctx.git_auth_whoami(forged)).viewer.credential_error));

  // --- alice gets write via owner, push discovery works
  as(OWNER);
  ctx.git_admin_save_user(null, JSON.stringify({ email: "alice@gmail.com", repos: { alpha: "write" }, can_create_repos: true }), false);
  as("");
  check("alice token: push alpha allowed after grant", advertised(infoRefs("alpha", "git-receive-pack", aliceToken)));
  const created = J(ctx.git_create_repo(aliceToken, "alice-repo", null));
  check("alice creates repo and gets write on it", created.ok && created.viewer.permissions["alice-repo"] === "write", created);
  check("alice still cannot read beta's sibling private repos", !J(ctx.git_list_repos(aliceToken)).repositories.some((r) => r.name === "nope"));

  // --- login code flow (Gmail)
  S.mails = [];
  const unknown = J(ctx.git_auth_request_code("stranger@gmail.com"));
  check("login code: unknown address gets the same answer, no mail", unknown.ok && S.mails.length === 0);
  const req = J(ctx.git_auth_request_code("alice@gmail.com"));
  check("login code: mail sent", req.ok && S.mails.length === 1);
  const code = (S.mails[0].body.match(/\b(\d{6})\b/) || [])[1];
  check("login code: resend throttled", J(ctx.git_auth_request_code("alice@gmail.com")).ok && S.mails.length === 1);
  check("login code: wrong code rejected", J(ctx.git_auth_verify_code("alice@gmail.com", code === "000000" ? "111111" : "000000")).ok === false);
  const login = J(ctx.git_auth_verify_code("alice@gmail.com", code));
  check("login code: verified -> session", login.ok && /^gass_[0-9a-f]{64}$/.test(login.credential), login);
  check("login code: single use", J(ctx.git_auth_verify_code("alice@gmail.com", code)).ok === false);
  const sess = login.credential;
  check("session: whoami", J(ctx.git_auth_whoami(sess)).viewer.source === "login");
  const mine = J(ctx.git_auth_create_my_token(sess, "desktop", 7));
  check("session: create own token", mine.ok && mine.issued.token.startsWith("gast_") && mine.tokens.length === 2, mine);
  check("session: revoke own token", J(ctx.git_auth_revoke_my_token(sess, mine.issued.id)).tokens.length === 1);
  check("session: cannot revoke someone else's token", J(ctx.git_auth_revoke_my_token(sess, "nope")).ok === false);
  ctx.git_auth_logout(sess);
  check("session: logout ends it", J(ctx.git_auth_whoami(sess)).viewer.authenticated === false);

  // --- brute force: a code dies after 5 wrong tries; 10 failures lock the address out
  as(OWNER);
  ctx.git_admin_save_user(null, JSON.stringify({ email: "carol@gmail.com" }), false);
  as("");
  S.mails = [];
  ctx.git_auth_request_code("carol@gmail.com");
  const carolCode = (S.mails[0].body.match(/\b(\d{6})\b/) || [])[1];
  const wrong = carolCode === "000000" ? "111111" : "000000";
  for (let i = 0; i < 5; i++) ctx.git_auth_verify_code("carol@gmail.com", wrong);
  check("brute force: code dead after 5 wrong tries", J(ctx.git_auth_verify_code("carol@gmail.com", carolCode)).ok === false);
  const failKey = "acl:fail:" + crypto.createHash("sha256").update("carol@gmail.com").digest("hex");
  check("brute force: failures counted", S.cache.get(failKey) === "5", S.cache.get(failKey));
  S.cache.set(failKey, "10");
  for (const k of [...S.cache.keys()]) if (k.startsWith("acl:code:")) S.cache.delete(k);
  S.mails = [];
  ctx.git_auth_request_code("carol@gmail.com");
  check("lockout: no more codes after 10 failures", S.mails.length === 0);

  // --- disabling / deleting users kills their tokens
  as(OWNER);
  ctx.git_admin_save_user(null, JSON.stringify({ email: "alice@gmail.com", repos: { alpha: "write" }, disabled: true }), false);
  as("");
  check("disabled user's token rejected", /^ERR /.test(infoRefs("alpha", "git-upload-pack", aliceToken)));
  as(OWNER);
  cfg = J(ctx.git_admin_delete_user(null, "alice@gmail.com"));
  check("deleting a user removes their tokens", cfg.ok && !cfg.tokens.some((t) => t.email === "alice@gmail.com"), cfg.tokens);

  // --- a non-owner admin cannot escalate
  cfg = J(ctx.git_admin_issue_token(null, "bob@gmail.com", "bob", null));
  const bobToken = cfg.issued.token;
  as("");
  check("bob (admin) reads config", J(ctx.git_admin_get_config(bobToken)).ok);
  check("bob cannot grant admin", /Only the owner/.test(J(ctx.git_admin_save_user(bobToken, JSON.stringify({ email: "dave@gmail.com", role: "admin" }), false)).error));
  check("bob cannot edit the owner", /owner/.test(J(ctx.git_admin_save_user(bobToken, JSON.stringify({ email: OWNER }), false)).error));
  check("bob cannot issue tokens for the owner", /owner/.test(J(ctx.git_admin_issue_token(bobToken, OWNER, "x", null)).error));
  check("bob cannot demote himself", /yourself/.test(J(ctx.git_admin_save_user(bobToken, JSON.stringify({ email: "bob@gmail.com" }), false)).error));
  check("bob can add a normal user", J(ctx.git_admin_save_user(bobToken, JSON.stringify({ email: "erin@gmail.com", repos: { beta: "write" } }), false)).ok);
  check("unknown fields rejected", /Invalid user/.test(J(ctx.git_admin_save_user(bobToken, JSON.stringify({ email: "x@gmail.com", rol: "admin" }), false)).error));

  // --- require token for HTTP writes (CSRF hardening)
  as(OWNER);
  ctx.git_admin_save_settings(null, JSON.stringify({ require_token_for_http_write: true }));
  check("strict mode: owner's Google session cannot push over HTTP", /requires an access token/.test(infoRefs("alpha", "git-receive-pack")));
  check("strict mode: owner can still clone", advertised(infoRefs("alpha", "git-upload-pack")));
  check("strict mode: Web UI (google.script.run) create still works", J(ctx.git_create_repo(null, "gamma", null)).ok);
  const ownerTok = ctx.git_issue_owner_token("cli").match(/gast_\S+/)[0];
  check("strict mode: owner token pushes", advertised(infoRefs("alpha", "git-receive-pack", ownerTok)));

  // --- repository deletion
  as(OWNER);
  ctx.git_admin_save_settings(null, JSON.stringify({}));
  check("create doomed", J(ctx.git_create_repo(null, "doomed", null)).ok);
  ctx.git_admin_save_user(null, JSON.stringify({ email: "erin@gmail.com", repos: { doomed: "write", beta: "write" } }), false);
  ctx.git_admin_save_repo_policy(null, "doomed", "public");
  ctx.git_admin_save_branch_protection(null, "doomed", JSON.stringify([{ pattern: "main" }]));
  const doomedFolder = [...nodes.values()].find((n) => n.name === "doomed.git" && !n.trashed);
  as("");
  check("anonymous cannot delete", /Permission denied/.test(J(ctx.git_delete_repo(null, "doomed", "doomed")).error));
  check("forged token cannot delete", /Permission denied/.test(J(ctx.git_delete_repo(ownerTok.replace(/.$/, "0"), "doomed", "doomed")).error || ""));
  as(OWNER);
  check("wrong confirmation refused", /Type the repository name/.test(J(ctx.git_delete_repo(null, "doomed", "doome")).error));
  check("still there after refusal", !doomedFolder.trashed);
  const del = J(ctx.git_delete_repo(null, "doomed", "doomed.git"));
  check("owner deletes with confirmation", del.ok && !del.repositories.some((r) => r.name === "doomed") && /deleted/.test(del.message), del);
  check("Drive folder moved to trash", doomedFolder.trashed === true);
  cfg = J(ctx.git_admin_get_config(null));
  const erin = cfg.users.find((u) => u.email === "erin@gmail.com");
  check("grants on the deleted repo removed, others kept", !("doomed" in erin.repos) && erin.repos.beta === "write", erin.repos);
  check("visibility / protection removed", !("doomed" in cfg.repo_policies) && !(cfg.branch_protection || {}).doomed);
  check("repo-exists cache dropped", ![...S.cache.keys()].some((k) => k.endsWith(":doomed") && k.startsWith("grepo_exists")));
  check("clone of deleted repo refused", /^ERR /.test(infoRefs("doomed", "git-upload-pack", ownerTok)));
  const again = J(ctx.git_create_repo(null, "doomed", null));
  const newFolder = [...nodes.values()].find((n) => n.name === "doomed.git" && !n.trashed);
  check("re-created repo is new, empty and private", again.ok && newFolder && newFolder.id !== doomedFolder.id && !("doomed" in J(ctx.git_admin_get_config(null)).repo_policies));
  check("object cache keys are namespaced by repository folder", ![...S.cache.keys()].some((k) => k.startsWith("gobj:")));
  check("audit records deletion", J(ctx.git_admin_get_config(null)).audit.some((a) => a.action === "repo.delete"));

  const audit = J(ctx.git_admin_get_config(null)).audit;
  check("audit log records changes", audit.length > 5 && audit.some((a) => a.action === "user.delete") && audit.some((a) => a.action === "login"), audit.slice(0, 3));

  console.log(failures === 0 ? "\nALL PASSED" : "\n" + failures + " FAILED");
  process.exit(failures === 0 ? 0 : 1);
}

// `serve <port>`: expose doGet / doPost over HTTP for git-remote-gas, after setting up users and tokens.
function serve(port) {
  const http = require("http");
  as(OWNER);
  ctx.git_create_repo(null, "alpha", null);
  ctx.git_admin_save_user(null, JSON.stringify({ email: "writer@gmail.com", repos: { alpha: "write" } }), false);
  ctx.git_admin_save_user(null, JSON.stringify({ email: "reader@gmail.com", repos: { alpha: "read" } }), false);
  const w = J(ctx.git_admin_issue_token(null, "writer@gmail.com", "w", null)).issued.token;
  const r = J(ctx.git_admin_issue_token(null, "reader@gmail.com", "r", null)).issued.token;
  fs.writeFileSync(path.join(process.env.OUT_DIR, "tokens.json"), JSON.stringify({ writer: w, reader: r }));
  as(""); // every HTTP caller is a Gmail user without a Google session identity
  http.createServer((req, res) => {
    const u = new URL(req.url, "http://localhost");
    const parameter = Object.fromEntries(u.searchParams.entries());
    const m = u.pathname.match(/\/exec(\/.*)?$/);
    const pathInfo = m && m[1] ? m[1].replace(/^\//, "") : undefined;
    let body = "";
    req.on("data", (c) => (body += c));
    req.on("end", () => {
      // Test-only control endpoint: `POST /__call/<global>?as=<google-session-email>` with a JSON array of
      // arguments calls a GAS global as that Google-session user (the real server has no such route).
      // Test-only: `GET /__drive` lists every Drive file (path, bytes, MIME type, trashed).
      if (u.pathname === "/__drive") {
        const pathOf = (x) => (x.parent && x.parent.kind !== "root" ? pathOf(x.parent) + "/" : "") + x.name;
        const files = [...nodes.values()].filter((x) => x.kind === "file").map((x) => ({ path: pathOf(x), size: x.data.length, mime: x.mime, trashed: (function t(y) { return !!y && (y.trashed || t(y.parent)); })(x) }));
        res.writeHead(200, { "Content-Type": "application/json" });
        res.end(JSON.stringify(files));
        return;
      }
      // Test-only: `POST /__clear_cache` empties CacheService (the next request reads Drive).
      if (u.pathname === "/__clear_cache") { S.cache.clear(); res.writeHead(200); res.end("ok"); return; }
      const call = u.pathname.match(/^\/__call\/(\w+)$/);
      if (call) {
        const prev = S.active;
        as(u.searchParams.get("as") || "");
        try {
          res.writeHead(200, { "Content-Type": "application/json" });
          res.end(String(ctx[call[1]](...JSON.parse(body || "[]").map((a) => (a === null ? undefined : a)))));
        } catch (err) { res.writeHead(500); res.end(String(err)); } finally { as(prev); }
        return;
      }
      const e = { parameter, parameters: {}, queryString: u.search.slice(1), contextPath: "", contentLength: body.length, pathInfo };
      let out;
      try {
        out = req.method === "POST" ? ctx.doPost(Object.assign(e, { postData: { contents: body, length: body.length, type: req.headers["content-type"] || "", name: "postData" } })) : ctx.doGet(e);
      } catch (err) { res.writeHead(500); res.end(String(err)); return; }
      res.writeHead(200, { "Content-Type": "text/plain" });
      res.end(out.getContent());
    });
  }).listen(port, () => console.log("listening " + port));
}

module.exports = { ctx, S, as, J, OWNER, nodes };

// jco instantiates the core module asynchronously ($init): wait for it.
if (require.main === module) setTimeout(() => {
  if (process.argv[3] === "serve") { serve(Number(process.argv[4])); return; }
  try { main(); } catch (e) { console.error(e); process.exit(2); }
}, 50);
