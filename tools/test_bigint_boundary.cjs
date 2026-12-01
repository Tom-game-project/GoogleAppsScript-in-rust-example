// `make test-access`: 64-bit integers across the JS ⇄ Wasm boundary in the built bundle (dist/main.js).
// The bundle must use native BigInt (no JSBI): GAS's V8 has native BigInt and wasm i64 ⇄ BigInt integration,
// and mixing JSBI objects with the native BigInts that come out of Wasm throws or silently computes garbage.
"use strict";
const fs = require("fs");
const path = require("path");

const ROOT = process.argv[2] || process.cwd();
const bundle = fs.readFileSync(path.join(ROOT, "dist/main.js"), "utf8");
let failures = 0;
function check(name, cond, extra) {
  console.log((cond ? "ok   " : "FAIL ") + name + (cond || extra === undefined ? "" : "\n     " + String(extra).slice(0, 300)));
  if (!cond) failures++;
}

check("bundle has no JSBI", !/__fromString|__unsignedDigit|Convert JSBI instances/.test(bundle));

// GAS's save-time syntax check rejects BigInt literals (`1n`): tools/babel-plugin-bigint-literals.cjs rewrites
// them to `BigInt("1")`. Parse the bundle and look for any that survived (e.g. a new minifier optimization).
{
  const babelCore = require.resolve("@babel/core", { paths: [ROOT] });
  const parser = require(require.resolve("@babel/parser", { paths: [babelCore] }));
  const ast = parser.parse(bundle, { sourceType: "script", errorRecovery: false });
  const found = [];
  (function walk(node) {
    if (!node || typeof node.type !== "string") return;
    if (node.type === "BigIntLiteral") found.push(node.loc && node.loc.start.column);
    if (node.type === "NumericLiteral" && node.extra && /_/.test(node.extra.raw)) found.push("separator@" + (node.loc && node.loc.start.column));
    for (const k of Object.keys(node)) {
      const v = node[k];
      if (k === "loc" || k === "extra") continue;
      if (Array.isArray(v)) v.forEach(walk);
      else if (v && typeof v === "object") walk(v);
    }
  })(ast.program);
  check("bundle has no BigInt literals / numeric separators (GAS rejects them on save)", found.length === 0, "at columns " + found.slice(0, 5).join(", "));
}

const H = require("./test_access_control.cjs");
setTimeout(() => {
  const ctx = H.ctx;
  H.as(H.OWNER);
  // JS → Wasm: s64 results (Drive timestamps) and record fields (system clock) — exercised by the repo list.
  ctx.git_create_repo(null, "bigint-check", null);
  const list = H.J(ctx.git_list_repos(null));
  const repo = list.repositories.find((r) => r.name === "bigint-check");
  check("s64 result (Drive get-last-updated) reaches Rust", repo && repo.updated_at_ms > 1.5e12, JSON.stringify(repo));

  if (typeof ctx.wasi_showcase_example === "function") {
    // Wasm → JS and back: u64 results computed from native BigInt (random), tuple<u64,u64> (insecure seed),
    // s64 inside a record passed to JS (timezone utc-offset) with a negative offset.
    const logs = [];
    ctx.Logger.log = (m) => logs.push(String(m));
    ctx.Session.getScriptTimeZone = () => "America/New_York";
    ctx.Utilities.formatDate = (d, tz, f) => (f === "Z" ? "-0500" : d.toISOString());
    let err = null;
    try { ctx.wasi_showcase_example(); } catch (e) { err = e; }
    const out = logs.join("\n");
    check("wasi showcase runs", err === null, err && err.message);
    check("negative utc-offset (-5h)", /utc_offset_ns=Some\(-18000000000000\)/.test(out), out);
    check("random u64 + insecure seed", /WASI random u64=\d+, seed=\(\d+, \d+\)/.test(out), out);
  } else {
    console.log("skip wasi showcase (built with EXAMPLES=0)");
  }
  console.log(failures === 0 ? "\nBIGINT ALL PASSED" : `\n${failures} BIGINT FAILED`);
  process.exit(failures === 0 ? 0 : 1);
}, 60);
