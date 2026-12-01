// Pure Effect boundary FFI for `web/src/gas_git_ui/api.gleam`.
// Used exclusively inside `lustre/effect.from` to communicate with Google Apps Script
// (`google.script.run` in HtmlService or HTTP `?action=list_repos` / `?action=create_repo`
// / `?action=get_commits` / `?action=get_commit_detail`).
//
// Persistent Non-Memory Browser Cache Architecture:
//   - Avoids holding cache dictionaries in Gleam `Model` or JS heap variables.
//   - Tier 1 (Primary): `IndexedDB` (`GasGitServerCacheDB` v1) with two object stores:
//       1) `repo_commits` (keyPath: `project_name`) — stores the latest commit graph/log
//          validated against `head_oid`, atomically overwritten on new push or force refresh.
//       2) `commit_details` (keyPath: `cache_key` = `${project_name}:${commit_oid}`) —
//          content-addressable store for each commit's file diffs and full directory/file tree.
//   - Tier 2 (Secondary fallback): `window.caches` (Cache Storage API `gas-git-cache-v1`)
//   - Tier 3 (Tertiary fallback): `window.localStorage`
//
// Written using standard `function` declarations and Promise `.then()` chains (no `async`/`await`)
// for maximum compatibility with all bundlers and Google Apps Script HtmlService environments.

import { toList } from "../gleam.mjs";
import {
  AccessSettings,
  AdminConfig,
  AdminUser,
  AuditEntry,
  BranchRule,
  Commit,
  CommitDetail,
  CommitFileChange,
  CommitTreeEntry,
  ForkResult,
  IssuedToken,
  RepoCommits,
  RepoSummary,
  ServerState,
  TokenInfo,
  Viewer,
} from "./types.mjs";

const IDB_NAME = "GasGitServerCacheDB";
const IDB_VERSION = 3;
const STORE_REPO_COMMITS = "repo_commits_v3";
const STORE_COMMIT_DETAILS = "commit_details";
const CACHE_STORAGE_NAME = "gas-git-cache-v3";

// ============================================================================
// Credential (access token `gast_…` / login session `gass_…`), see docs/ACCESS_CONTROL.md
// ============================================================================
//
// Kept in `sessionStorage` (cleared when the tab closes) and passed as the first argument of every
// `google.script.run` call; the server identifies the caller from it, or else from the Google session.

const CREDENTIAL_KEY = "gas_git_credential";
let memoryCredential = "";

function getCredential() {
  try {
    if (typeof window !== "undefined" && window.sessionStorage) {
      return window.sessionStorage.getItem(CREDENTIAL_KEY) || memoryCredential;
    }
  } catch (_e) {
    // Storage may be blocked in the sandboxed iframe; fall back to memory.
  }
  return memoryCredential;
}

function setCredential(credential) {
  memoryCredential = credential || "";
  try {
    if (typeof window !== "undefined" && window.sessionStorage) {
      if (memoryCredential) {
        window.sessionStorage.setItem(CREDENTIAL_KEY, memoryCredential);
      } else {
        window.sessionStorage.removeItem(CREDENTIAL_KEY);
      }
    }
  } catch (_e) {
    // ignore
  }
}

/// Credential argument for google.script.run (`null` = none).
function credentialArg() {
  return getCredential() || null;
}

/// `&access_token=…` for the HTTP fallback (outside HtmlService).
function credentialQuery() {
  const c = getCredential();
  return c ? "&access_token=" + encodeURIComponent(c) : "";
}

function hasScriptRun() {
  return (
    typeof window !== "undefined" &&
    window.google &&
    window.google.script &&
    window.google.script.run
  );
}

/// Call a GAS global through google.script.run; JSON `{ ok: false, error }` answers go to `onError`.
function runServer(name, args, onSuccess, onError) {
  if (!hasScriptRun()) {
    onError("google.script.run is not available (open the Web UI from the web app URL)");
    return;
  }
  const runner = window.google.script.run
    .withSuccessHandler(function (res) {
      let data;
      try {
        data = typeof res === "string" ? JSON.parse(res) : res;
      } catch (e) {
        onError(String(e));
        return;
      }
      if (!data || data.ok === false) {
        onError(String((data && data.error) || "Request failed"));
        return;
      }
      try {
        onSuccess(data);
      } catch (e) {
        onError(String(e));
      }
    })
    .withFailureHandler(function (err) {
      onError(String((err && err.message) || err));
    });
  runner[name].apply(runner, args);
}

/// Remove every cached commit log / commit detail (on sign-out, so the next user of this browser cannot
/// read repositories they have no access to from the cache).
function clearPersistentCaches() {
  try {
    if (typeof window !== "undefined" && window.localStorage) {
      const keys = [];
      for (let i = 0; i < window.localStorage.length; i++) {
        const k = window.localStorage.key(i);
        if (k && k.indexOf("gas_git_") === 0) keys.push(k);
      }
      keys.forEach(function (k) {
        window.localStorage.removeItem(k);
      });
    }
  } catch (_e) {
    // ignore
  }
  try {
    if (typeof window !== "undefined" && window.indexedDB) {
      window.indexedDB.deleteDatabase(IDB_NAME);
    }
  } catch (_e) {
    // ignore
  }
  try {
    if (typeof window !== "undefined" && window.caches) {
      window.caches.delete(CACHE_STORAGE_NAME);
    }
  } catch (_e) {
    // ignore
  }
}

function isCommitPayloadGraphComplete(data, cleanHead) {
  if (!data || !data.ok || !Array.isArray(data.commits)) {
    return false;
  }
  const commits = data.commits;
  const actualHead = String(data.head_oid || cleanHead || "").trim();
  if (!actualHead) {
    return true;
  }
  if (commits.length === 0) {
    return false;
  }
  const oidSet = new Set();
  for (let i = 0; i < commits.length; i++) {
    const c = commits[i];
    if (c && c.oid) {
      oidSet.add(String(c.oid).trim());
    }
  }
  if (!oidSet.has(actualHead)) {
    return false;
  }
  for (let i = 0; i < commits.length; i++) {
    const c = commits[i];
    const parents = Array.isArray(c && c.parents) ? c.parents : [];
    for (let j = 0; j < parents.length; j++) {
      const p = String(parents[j] || "").trim();
      if (p && !oidSet.has(p)) {
        return false;
      }
    }
  }
  return true;
}

function detectDefaultBaseUrl() {
  if (typeof window === "undefined" || !window.location) {
    return "https://script.google.com/macros/s/<DEPLOYMENT_ID>/exec";
  }
  const href = window.location.href.split("?")[0].split("#")[0];
  const execIdx = href.indexOf("/exec");
  if (execIdx !== -1) {
    return href.slice(0, execIdx + 5);
  }
  const devIdx = href.indexOf("/dev");
  if (devIdx !== -1) {
    return href.slice(0, devIdx + 4);
  }
  return href.replace(/\/+$/, "");
}

// ============================================================================
// Tiered Persistent Browser Cache Engine (IndexedDB -> CacheStorage -> localStorage)
// ============================================================================

function openCacheIndexedDB() {
  return new Promise(function (resolve, reject) {
    if (typeof window === "undefined" || !window.indexedDB) {
      reject(new Error("IndexedDB not supported"));
      return;
    }
    try {
      const req = window.indexedDB.open(IDB_NAME, IDB_VERSION);
      req.onupgradeneeded = function (event) {
        const db = event.target.result;
        if (!db.objectStoreNames.contains(STORE_REPO_COMMITS)) {
          db.createObjectStore(STORE_REPO_COMMITS, { keyPath: "project_name" });
        }
        if (!db.objectStoreNames.contains(STORE_COMMIT_DETAILS)) {
          db.createObjectStore(STORE_COMMIT_DETAILS, { keyPath: "cache_key" });
        }
      };
      req.onsuccess = function () {
        resolve(req.result);
      };
      req.onerror = function () {
        reject(req.error || new Error("IndexedDB open failed"));
      };
    } catch (err) {
      reject(err);
    }
  });
}

function idbGet(storeName, key) {
  return openCacheIndexedDB().then(function (db) {
    return new Promise(function (resolve, reject) {
      try {
        const tx = db.transaction(storeName, "readonly");
        const store = tx.objectStore(storeName);
        const req = store.get(key);
        req.onsuccess = function () {
          db.close();
          resolve(req.result || null);
        };
        req.onerror = function () {
          db.close();
          reject(req.error);
        };
      } catch (err) {
        db.close();
        reject(err);
      }
    });
  });
}

function idbPut(storeName, value) {
  return openCacheIndexedDB().then(function (db) {
    return new Promise(function (resolve, reject) {
      try {
        const tx = db.transaction(storeName, "readwrite");
        const store = tx.objectStore(storeName);
        const req = store.put(value);
        req.onsuccess = function () {
          db.close();
          resolve(true);
        };
        req.onerror = function () {
          db.close();
          reject(req.error);
        };
      } catch (err) {
        db.close();
        reject(err);
      }
    });
  });
}

function cacheApiGet(urlKey) {
  if (typeof window === "undefined" || !window.caches) {
    return Promise.reject(new Error("CacheStorage API not available"));
  }
  return window.caches
    .open(CACHE_STORAGE_NAME)
    .then(function (cache) {
      return cache.match(urlKey);
    })
    .then(function (resp) {
      if (!resp) return null;
      return resp.json();
    });
}

function cacheApiPut(urlKey, record) {
  if (typeof window === "undefined" || !window.caches) {
    return Promise.reject(new Error("CacheStorage API not available"));
  }
  return window.caches.open(CACHE_STORAGE_NAME).then(function (cache) {
    const resp = new Response(JSON.stringify(record), {
      headers: { "Content-Type": "application/json" },
    });
    return cache.put(urlKey, resp);
  });
}

function readRepoCommitsFromLocalStorage(projectName, cleanHead) {
  try {
    if (typeof window !== "undefined" && window.localStorage) {
      if (cleanHead) {
        const rawByHead = window.localStorage.getItem(
          "gas_git_commits_v3_" + projectName + "_" + cleanHead,
        );
        if (rawByHead) {
          const parsedByHead = JSON.parse(rawByHead);
          if (isCommitPayloadGraphComplete(parsedByHead, cleanHead)) {
            return { data: parsedByHead, backend: "localStorage" };
          }
        }
      }
      const rawLatest = window.localStorage.getItem(
        "gas_git_commits_v3_latest_" + projectName,
      );
      if (rawLatest) {
        const parsed = JSON.parse(rawLatest);
        const cachedHead = String((parsed && parsed.head_oid) || "").trim();
        if (
          (!cleanHead || cachedHead === cleanHead) &&
          isCommitPayloadGraphComplete(parsed, cleanHead)
        ) {
          return { data: parsed, backend: "localStorage" };
        }
      }
    }
  } catch (err) {}
  return null;
}

function readRepoCommitsPersistent(projectName, cleanHead) {
  // 1. Try IndexedDB primary store
  return idbGet(STORE_REPO_COMMITS, projectName)
    .then(function (record) {
      if (record && record.payload) {
        const cachedHead = String(record.head_oid || "").trim();
        if (
          (!cleanHead || cachedHead === cleanHead) &&
          isCommitPayloadGraphComplete(record.payload, cleanHead)
        ) {
          return { data: record.payload, backend: "IndexedDB" };
        }
      }
      return null;
    })
    .catch(function () {
      return null;
    })
    .then(function (idbHit) {
      if (idbHit) return idbHit;
      // 2. Try window.caches (Cache Storage API)
      const urlKey =
        "https://gas-git-cache.local/repo-commits-v3/" +
        encodeURIComponent(projectName);
      return cacheApiGet(urlKey)
        .then(function (record) {
          if (record && record.payload) {
            const cachedHead = String(record.head_oid || "").trim();
            if (
              (!cleanHead || cachedHead === cleanHead) &&
              isCommitPayloadGraphComplete(record.payload, cleanHead)
            ) {
              return { data: record.payload, backend: "CacheStorage" };
            }
          }
          return null;
        })
        .catch(function () {
          return null;
        });
    })
    .then(function (cacheHit) {
      if (cacheHit) return cacheHit;
      // 3. Try localStorage fallback
      return readRepoCommitsFromLocalStorage(projectName, cleanHead);
    });
}

function writeRepoCommitsPersistent(projectName, requestedHead, data) {
  if (!isCommitPayloadGraphComplete(data, requestedHead)) {
    return Promise.resolve(false);
  }
  const actualHead = String(data.head_oid || requestedHead || "").trim();
  const record = {
    project_name: projectName,
    head_oid: actualHead,
    payload: data,
    updated_at: Date.now(),
  };

  // Write to localStorage fallback synchronously (purging stale keys for this project)
  try {
    if (typeof window !== "undefined" && window.localStorage) {
      const prefix = "gas_git_commits_v3_" + projectName + "_";
      const legacyPrefix = "gas_git_commits_" + projectName + "_";
      const keysToRemove = [];
      for (let i = 0; i < window.localStorage.length; i++) {
        const k = window.localStorage.key(i);
        if (k && (k.startsWith(prefix) || k.startsWith(legacyPrefix))) {
          keysToRemove.push(k);
        }
      }
      for (let j = 0; j < keysToRemove.length; j++) {
        window.localStorage.removeItem(keysToRemove[j]);
      }
      window.localStorage.removeItem("gas_git_commits_latest_" + projectName);
      const serialized = JSON.stringify(data);
      if (actualHead) {
        window.localStorage.setItem(prefix + actualHead, serialized);
      }
      window.localStorage.setItem(
        "gas_git_commits_v3_latest_" + projectName,
        serialized,
      );
    }
  } catch (err) {}

  const urlKey =
    "https://gas-git-cache.local/repo-commits-v3/" +
    encodeURIComponent(projectName);

  return idbPut(STORE_REPO_COMMITS, record)
    .catch(function () {
      return false;
    })
    .then(function () {
      return cacheApiPut(urlKey, record).catch(function () {
        return false;
      });
    });
}

function readCommitDetailPersistent(projectName, commitOid) {
  const cleanOid = String(commitOid || "").trim();
  if (!cleanOid) {
    return Promise.resolve(null);
  }
  const cacheKey = projectName + ":" + cleanOid;

  return idbGet(STORE_COMMIT_DETAILS, cacheKey)
    .then(function (record) {
      if (record && record.payload) {
        return { data: record.payload, backend: "IndexedDB" };
      }
      return null;
    })
    .catch(function () {
      return null;
    })
    .then(function (idbHit) {
      if (idbHit) return idbHit;
      const urlKey =
        "https://gas-git-cache.local/commit-detail/" +
        encodeURIComponent(projectName) +
        "/" +
        encodeURIComponent(cleanOid);
      return cacheApiGet(urlKey)
        .then(function (record) {
          if (record && record.payload) {
            return { data: record.payload, backend: "CacheStorage" };
          }
          return null;
        })
        .catch(function () {
          return null;
        });
    })
    .then(function (cacheHit) {
      if (cacheHit) return cacheHit;
      try {
        if (typeof window !== "undefined" && window.localStorage) {
          const raw = window.localStorage.getItem(
            "gas_git_detail_" + projectName + "_" + cleanOid,
          );
          if (raw) {
            return { data: JSON.parse(raw), backend: "localStorage" };
          }
        }
      } catch (err) {}
      return null;
    });
}

function writeCommitDetailPersistent(projectName, requestedOid, data) {
  if (!data || !data.ok) {
    return Promise.resolve(false);
  }
  const actualOid = String(data.oid || requestedOid || "").trim();
  if (!actualOid) {
    return Promise.resolve(false);
  }
  const cacheKey = projectName + ":" + actualOid;
  const record = {
    cache_key: cacheKey,
    project_name: projectName,
    oid: actualOid,
    payload: data,
    updated_at: Date.now(),
  };

  try {
    if (typeof window !== "undefined" && window.localStorage) {
      window.localStorage.setItem(
        "gas_git_detail_" + projectName + "_" + actualOid,
        JSON.stringify(data),
      );
    }
  } catch (err) {}

  const urlKey =
    "https://gas-git-cache.local/commit-detail/" +
    encodeURIComponent(projectName) +
    "/" +
    encodeURIComponent(actualOid);

  return idbPut(STORE_COMMIT_DETAILS, record)
    .catch(function () {
      return false;
    })
    .then(function () {
      return cacheApiPut(urlKey, record).catch(function () {
        return false;
      });
    });
}

// ============================================================================
// Decoders
// ============================================================================

function decodeServerState(rawPayload) {
  const data = typeof rawPayload === "string" ? JSON.parse(rawPayload) : rawPayload;
  const rawRepos = Array.isArray(data && data.repositories) ? data.repositories : [];
  const repoItems = rawRepos.map(function (r) {
    const rName = String((r && r.name) || "");
    return new RepoSummary(
      rName,
      String((r && r.folder_name) || rName + ".git"),
      String((r && r.folder_id) || ""),
      String((r && r.folder_url) || ""),
      String((r && r.description) || ""),
      String((r && r.default_branch) || "refs/heads/main"),
      String((r && r.head_oid) || ""),
      Number((r && r.branch_count) || 0),
    );
  });

  let baseUrl = String((data && data.base_url) || "");
  if (!baseUrl || baseUrl.includes("<DEPLOYMENT_ID>")) {
    const detected = detectDefaultBaseUrl();
    if (detected && !detected.includes("googleusercontent.com")) {
      baseUrl = detected;
    }
  }

  return new ServerState(
    Boolean(data && data.ok !== undefined ? data.ok : true),
    Boolean(data && data.drive_folder_configured),
    String((data && data.drive_folder_id) || ""),
    String((data && data.drive_folder_url) || ""),
    baseUrl || "https://script.google.com/macros/s/<DEPLOYMENT_ID>/exec",
    String((data && data.selected_project) || ""),
    toList(repoItems),
    String((data && data.message) || ""),
    String((data && data.error) || ""),
    decodeViewer(data && data.viewer),
  );
}

function decodeViewer(v) {
  const perms = v && v.permissions && typeof v.permissions === "object" ? v.permissions : {};
  return new Viewer(
    Boolean(v && v.authenticated),
    String((v && v.email) || ""),
    String((v && v.source) || "anonymous"),
    Boolean(v && v.is_owner),
    Boolean(v && v.is_admin),
    Boolean(v && v.can_create_repos),
    toList(
      Object.keys(perms).map(function (k) {
        return [k, String(perms[k])];
      }),
    ),
    Boolean(v ? v.login_code_enabled !== false : true),
    Boolean(v ? v.allow_user_tokens !== false : true),
    String((v && v.credential_error) || ""),
  );
}

function decodeTokens(list) {
  return toList(
    (Array.isArray(list) ? list : []).map(function (t) {
      return new TokenInfo(
        String(t.id || ""),
        String(t.email || ""),
        String(t.label || ""),
        Number(t.created_at_ms || 0),
        Number(t.expires_at_ms || 0),
        String(t.created_by || ""),
        Boolean(t.expired),
      );
    }),
  );
}

function decodeAdminConfig(data) {
  const users = (Array.isArray(data.users) ? data.users : []).map(function (u) {
    const repos = u.repos && typeof u.repos === "object" ? u.repos : {};
    return new AdminUser(
      String(u.email || ""),
      String(u.role || "user"),
      Boolean(u.can_create_repos),
      Boolean(u.disabled),
      toList(
        Object.keys(repos).map(function (k) {
          return [k, String(repos[k])];
        }),
      ),
      String(u.note || ""),
    );
  });
  const policies = data.repo_policies && typeof data.repo_policies === "object" ? data.repo_policies : {};
  const protection = data.branch_protection && typeof data.branch_protection === "object" ? data.branch_protection : {};
  const st = data.settings || {};
  const audit = (Array.isArray(data.audit) ? data.audit : []).map(function (a) {
    return new AuditEntry(
      Number(a.at_ms || 0),
      String(a.actor || ""),
      String(a.action || ""),
      String(a.detail || ""),
    );
  });
  return new AdminConfig(
    String(data.owner || ""),
    toList(users),
    toList(
      Object.keys(policies).map(function (k) {
        return [k, String(policies[k])];
      }),
    ),
    toList(
      Object.keys(protection).map(function (repo) {
        const rules = Array.isArray(protection[repo]) ? protection[repo] : [];
        return [
          repo,
          toList(
            rules.map(function (r) {
              return new BranchRule(
                String(r.pattern || ""),
                Boolean(r.allow_force_push),
                Boolean(r.allow_deletion),
                Boolean(r.restrict_push),
                toList((Array.isArray(r.allowed_pushers) ? r.allowed_pushers : []).map(String)),
                Boolean(r.enforce_admins),
              );
            }),
          ),
        ];
      }),
    ),
    new AccessSettings(
      Boolean(st.require_token_for_http_write),
      st.login_code_enabled !== false,
      st.allow_user_tokens !== false,
      Number(st.session_hours || 6),
      Number(st.max_token_days === undefined ? 365 : st.max_token_days),
      Boolean(st.read_only),
    ),
    decodeTokens(data.tokens),
    toList(audit),
    Number(data.mail_quota || 0),
    String((data.issued && data.issued.token) || ""),
    String(data.message || (data.invitation_sent ? "招待メールを送信しました。" : "")),
  );
}

function topologicalSortRawCommits(rawCommits, headOid) {
  if (!Array.isArray(rawCommits) || rawCommits.length <= 1) {
    return rawCommits || [];
  }
  const byOid = new Map();
  const inDegree = new Map();
  for (let i = 0; i < rawCommits.length; i++) {
    const c = rawCommits[i];
    const oid = String((c && c.oid) || "");
    if (oid) {
      byOid.set(oid, c);
      inDegree.set(oid, 0);
    }
  }
  byOid.forEach(function (c) {
    const parents = Array.isArray(c && c.parents) ? c.parents : [];
    const seen = new Set();
    for (let i = 0; i < parents.length; i++) {
      const p = String(parents[i] || "");
      if (p && !seen.has(p) && inDegree.has(p)) {
        seen.add(p);
        inDegree.set(p, inDegree.get(p) + 1);
      }
    }
  });

  function compareCommitPriority(aOid, bOid) {
    const aHead = headOid && aOid === headOid ? 1 : 0;
    const bHead = headOid && bOid === headOid ? 1 : 0;
    if (aHead !== bHead) return bHead - aHead;
    const ac = byOid.get(aOid);
    const bc = byOid.get(bOid);
    const ats = Number((ac && ac.timestamp) || 0);
    const bts = Number((bc && bc.timestamp) || 0);
    if (ats !== bts) return bts - ats;
    return aOid < bOid ? 1 : aOid > bOid ? -1 : 0;
  }

  const ready = [];
  inDegree.forEach(function (deg, oid) {
    if (deg === 0) ready.push(oid);
  });
  ready.sort(compareCommitPriority);

  const result = [];
  const emitted = new Set();
  let preferredNext = null;

  while (result.length < byOid.size) {
    let nextOid = null;
    if (preferredNext && !emitted.has(preferredNext) && inDegree.get(preferredNext) === 0) {
      nextOid = preferredNext;
    }
    preferredNext = null;

    if (!nextOid) {
      while (ready.length > 0) {
        const cand = ready.shift();
        if (!emitted.has(cand)) {
          nextOid = cand;
          break;
        }
      }
    }

    if (!nextOid) {
      let bestFallback = null;
      byOid.forEach(function (_c, oid) {
        if (!emitted.has(oid)) {
          if (!bestFallback || compareCommitPriority(oid, bestFallback) < 0) {
            bestFallback = oid;
          }
        }
      });
      nextOid = bestFallback;
    }

    if (!nextOid) break;
    emitted.add(nextOid);
    const commit = byOid.get(nextOid);
    if (!commit) continue;

    const parents = Array.isArray(commit.parents) ? commit.parents : [];
    const newlyReady = [];
    const seen = new Set();
    for (let i = 0; i < parents.length; i++) {
      const p = String(parents[i] || "");
      if (p && !seen.has(p) && inDegree.has(p)) {
        seen.add(p);
        const deg = inDegree.get(p) - 1;
        inDegree.set(p, deg);
        if (deg === 0) newlyReady.push(p);
      }
    }

    if (parents.length > 0) {
      const firstParent = String(parents[0] || "");
      if (newlyReady.indexOf(firstParent) !== -1) {
        preferredNext = firstParent;
      }
    }

    if (newlyReady.length > 0) {
      for (let i = 0; i < newlyReady.length; i++) {
        ready.push(newlyReady[i]);
      }
      ready.sort(compareCommitPriority);
    }

    result.push(commit);
  }

  return result;
}

function decodeRepoCommits(rawPayload, fromCache, cacheBackend) {
  const data = typeof rawPayload === "string" ? JSON.parse(rawPayload) : rawPayload;
  const unsortedCommits = Array.isArray(data && data.commits) ? data.commits : [];
  const headOid = String((data && data.head_oid) || "").trim();
  const rawCommits = topologicalSortRawCommits(unsortedCommits, headOid);
  const commitItems = rawCommits.map(function (c) {
    const oid = String((c && c.oid) || "");
    return new Commit(
      oid,
      String((c && c.short_oid) || oid.slice(0, 7)),
      toList(Array.isArray(c && c.parents) ? c.parents.map(String) : []),
      String((c && c.author_name) || ""),
      String((c && c.author_email) || ""),
      Number((c && c.timestamp) || 0),
      String((c && c.summary) || ""),
      String((c && c.body) || ""),
      toList(Array.isArray(c && c.refs) ? c.refs.map(String) : []),
    );
  });

  return new RepoCommits(
    Boolean(data && data.ok !== undefined ? data.ok : true),
    String((data && data.project_name) || ""),
    String((data && data.head_oid) || ""),
    String((data && data.default_branch) || "refs/heads/main"),
    toList(commitItems),
    Boolean(fromCache),
    String(cacheBackend || (fromCache ? "IndexedDB" : "GAS Server")),
    String((data && data.error) || ""),
  );
}

function decodeCommitDetail(rawPayload, fromCache, cacheBackend) {
  const data = typeof rawPayload === "string" ? JSON.parse(rawPayload) : rawPayload;
  const rawChanges = Array.isArray(data && data.changes) ? data.changes : [];
  const changes = rawChanges.map(function (ch) {
    return new CommitFileChange(
      String((ch && ch.path) || ""),
      String((ch && ch.status) || "modified"),
      String((ch && ch.old_oid) || ""),
      String((ch && ch.new_oid) || ""),
      Number((ch && ch.additions) || 0),
      Number((ch && ch.deletions) || 0),
      String((ch && ch.patch) || ""),
    );
  });

  const rawEntries = Array.isArray(data && data.tree_entries) ? data.tree_entries : [];
  const treeEntries = rawEntries.map(function (te) {
    return new CommitTreeEntry(
      String((te && te.path) || ""),
      String((te && te.name) || ""),
      String((te && te.parent_dir) || ""),
      String((te && te.kind) || "blob"),
      String((te && te.oid) || ""),
      Number((te && te.size) || 0),
      String((te && te.content) || ""),
      Boolean(te && te.is_binary),
    );
  });

  const oid = String((data && data.oid) || "");
  return new CommitDetail(
    Boolean(data && data.ok !== undefined ? data.ok : true),
    String((data && data.project_name) || ""),
    oid,
    String((data && data.short_oid) || oid.slice(0, 7)),
    String((data && data.tree_oid) || ""),
    toList(Array.isArray(data && data.parents) ? data.parents.map(String) : []),
    String((data && data.author_name) || ""),
    String((data && data.author_email) || ""),
    Number((data && data.timestamp) || 0),
    String((data && data.summary) || ""),
    String((data && data.body) || ""),
    toList(Array.isArray(data && data.refs) ? data.refs.map(String) : []),
    toList(changes),
    toList(treeEntries),
    Boolean(fromCache),
    String(cacheBackend || (fromCache ? "IndexedDB" : "GAS Server")),
    String((data && data.error) || ""),
  );
}

// ============================================================================
// Exported FFI Operations
// ============================================================================

export function loadInitialOrRemoteState(onSuccess, onError) {
  try {
    if (
      typeof window !== "undefined" &&
      window.__GAS_GIT_INITIAL_STATE__ &&
      typeof window.__GAS_GIT_INITIAL_STATE__ === "object"
    ) {
      const initial = window.__GAS_GIT_INITIAL_STATE__;
      window.__GAS_GIT_INITIAL_STATE__ = null;
      // The embedded state reflects the Google session only; with a stored credential (login session /
      // token) the list may differ, so fetch it with the credential instead.
      if (!getCredential()) {
        onSuccess(decodeServerState(initial));
        return;
      }
    }
  } catch (err) {
    onError(String(err));
    return;
  }
  fetchRepositories(onSuccess, onError);
}

export function fetchRepositories(onSuccess, onError) {
  if (
    typeof window !== "undefined" &&
    window.google &&
    window.google.script &&
    window.google.script.run
  ) {
    window.google.script.run
      .withSuccessHandler(function (res) {
        try {
          onSuccess(decodeServerState(res));
        } catch (e) {
          onError(String(e));
        }
      })
      .withFailureHandler(function (err) {
        onError(String((err && err.message) || err));
      })
      .git_list_repos(credentialArg());
    return;
  }

  fetch("?action=list_repos" + credentialQuery(), { headers: { Accept: "application/json" } })
    .then(function (resp) {
      return resp.json();
    })
    .then(function (json) {
      onSuccess(decodeServerState(json));
    })
    .catch(function (err) {
      onError(String(err));
    });
}

export function createRepository(projectName, description, onSuccess, onError) {
  if (
    typeof window !== "undefined" &&
    window.google &&
    window.google.script &&
    window.google.script.run
  ) {
    window.google.script.run
      .withSuccessHandler(function (res) {
        try {
          onSuccess(decodeServerState(res));
        } catch (e) {
          onError(String(e));
        }
      })
      .withFailureHandler(function (err) {
        onError(String((err && err.message) || err));
      })
      .git_create_repo(credentialArg(), projectName, description || null);
    return;
  }

  fetch("?action=create_repo", {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      Accept: "application/json",
    },
    body: JSON.stringify({
      action: "create_repo",
      project_name: projectName,
      description: description,
      access_token: getCredential() || undefined,
    }),
  })
    .then(function (resp) {
      return resp.json();
    })
    .then(function (json) {
      onSuccess(decodeServerState(json));
    })
    .catch(function (err) {
      onError(String(err));
    });
}

export function fetchRepoCommits(projectName, headOid, forceRefresh, onSuccess, onError) {
  const cleanHead = (headOid || "").trim();

  function runServerFetch() {
    if (
      typeof window !== "undefined" &&
      window.google &&
      window.google.script &&
      window.google.script.run
    ) {
      window.google.script.run
        .withSuccessHandler(function (res) {
          try {
            const data = typeof res === "string" ? JSON.parse(res) : res;
            writeRepoCommitsPersistent(projectName, cleanHead, data).then(
              function () {
                onSuccess(decodeRepoCommits(data, false, "GAS Server"));
              },
              function () {
                onSuccess(decodeRepoCommits(data, false, "GAS Server"));
              },
            );
          } catch (e) {
            onError(String(e));
          }
        })
        .withFailureHandler(function (err) {
          onError(String((err && err.message) || err));
        })
        .git_get_commits(credentialArg(), projectName);
      return;
    }

    fetch("?action=get_commits&repo=" + encodeURIComponent(projectName) + credentialQuery(), {
      headers: { Accept: "application/json" },
    })
      .then(function (resp) {
        return resp.json();
      })
      .then(function (data) {
        writeRepoCommitsPersistent(projectName, cleanHead, data).then(
          function () {
            onSuccess(decodeRepoCommits(data, false, "GAS Server"));
          },
          function () {
            onSuccess(decodeRepoCommits(data, false, "GAS Server"));
          },
        );
      })
      .catch(function (err) {
        onError(String(err));
      });
  }

  if (forceRefresh) {
    runServerFetch();
    return;
  }

  readRepoCommitsPersistent(projectName, cleanHead).then(
    function (hit) {
      if (hit && hit.data) {
        onSuccess(decodeRepoCommits(hit.data, true, hit.backend));
        return;
      }
      if (!cleanHead) {
        onSuccess(
          new RepoCommits(
            true,
            projectName,
            "",
            "refs/heads/main",
            toList([]),
            true,
            "EmptyRepoShortCircuit",
            "",
          ),
        );
        return;
      }
      runServerFetch();
    },
    function () {
      runServerFetch();
    },
  );
}

export function fetchCommitDetail(projectName, commitOid, forceRefresh, onSuccess, onError) {
  const cleanOid = (commitOid || "").trim();
  if (!cleanOid) {
    onError("Commit OID is required");
    return;
  }

  function runServerFetch() {
    if (
      typeof window !== "undefined" &&
      window.google &&
      window.google.script &&
      window.google.script.run
    ) {
      window.google.script.run
        .withSuccessHandler(function (res) {
          try {
            const data = typeof res === "string" ? JSON.parse(res) : res;
            writeCommitDetailPersistent(projectName, cleanOid, data).then(
              function () {
                onSuccess(decodeCommitDetail(data, false, "GAS Server"));
              },
              function () {
                onSuccess(decodeCommitDetail(data, false, "GAS Server"));
              },
            );
          } catch (e) {
            onError(String(e));
          }
        })
        .withFailureHandler(function (err) {
          onError(String((err && err.message) || err));
        })
        .git_get_commit_detail(credentialArg(), projectName, cleanOid);
      return;
    }

    fetch(
      "?action=get_commit_detail&repo=" +
        encodeURIComponent(projectName) +
        "&commit=" +
        encodeURIComponent(cleanOid) +
        credentialQuery(),
      {
        headers: { Accept: "application/json" },
      },
    )
      .then(function (resp) {
        return resp.json();
      })
      .then(function (data) {
        writeCommitDetailPersistent(projectName, cleanOid, data).then(
          function () {
            onSuccess(decodeCommitDetail(data, false, "GAS Server"));
          },
          function () {
            onSuccess(decodeCommitDetail(data, false, "GAS Server"));
          },
        );
      })
      .catch(function (err) {
        onError(String(err));
      });
  }

  if (forceRefresh) {
    runServerFetch();
    return;
  }

  readCommitDetailPersistent(projectName, cleanOid).then(
    function (hit) {
      if (hit && hit.data) {
        onSuccess(decodeCommitDetail(hit.data, true, hit.backend));
        return;
      }
      runServerFetch();
    },
    function () {
      runServerFetch();
    },
  );
}

// ============================================================================
// Sign-in and access tokens (`auth-api`)
// ============================================================================

function whoamiThen(onSuccess, onError) {
  runServer(
    "git_auth_whoami",
    [credentialArg()],
    function (data) {
      const viewer = decodeViewer(data.viewer);
      if (viewer.credential_error) {
        // The stored credential was rejected (expired / revoked): forget it.
        setCredential("");
      }
      onSuccess(viewer);
    },
    onError,
  );
}

export function fetchWhoami(onSuccess, onError) {
  whoamiThen(onSuccess, onError);
}

export function requestLoginCode(email, onSuccess, onError) {
  runServer(
    "git_auth_request_code",
    [email],
    function (data) {
      onSuccess(String(data.message || ""));
    },
    onError,
  );
}

export function verifyLoginCode(email, code, onSuccess, onError) {
  runServer(
    "git_auth_verify_code",
    [email, code],
    function (data) {
      clearPersistentCaches();
      setCredential(String(data.credential || ""));
      whoamiThen(onSuccess, onError);
    },
    onError,
  );
}

export function signInWithToken(token, onSuccess, onError) {
  const clean = String(token || "").trim();
  if (clean.indexOf("gast_") !== 0) {
    onError("アクセストークンは gast_ で始まります。");
    return;
  }
  const previous = getCredential();
  setCredential(clean);
  whoamiThen(
    function (viewer) {
      if (viewer.credential_error) {
        setCredential(previous);
        onError(viewer.credential_error);
        return;
      }
      clearPersistentCaches();
      onSuccess(viewer);
    },
    function (err) {
      setCredential(previous);
      onError(err);
    },
  );
}

export function signOut(onSuccess, onError) {
  const credential = credentialArg();
  setCredential("");
  clearPersistentCaches();
  runServer(
    "git_auth_logout",
    [credential],
    function () {
      whoamiThen(onSuccess, onError);
    },
    onError,
  );
}

export function fetchMyTokens(onSuccess, onError) {
  runServer(
    "git_auth_list_my_tokens",
    [credentialArg()],
    function (data) {
      onSuccess(decodeTokens(data.tokens));
    },
    onError,
  );
}

export function createMyToken(label, days, onSuccess, onError) {
  runServer(
    "git_auth_create_my_token",
    [credentialArg(), label, days > 0 ? days : null],
    function (data) {
      onSuccess(new IssuedToken(String((data.issued && data.issued.token) || ""), decodeTokens(data.tokens)));
    },
    onError,
  );
}

export function revokeMyToken(tokenId, onSuccess, onError) {
  runServer(
    "git_auth_revoke_my_token",
    [credentialArg(), tokenId],
    function (data) {
      onSuccess(decodeTokens(data.tokens));
    },
    onError,
  );
}

// ============================================================================
// Admin screen (`access-admin`)
// ============================================================================

function adminCall(name, args, onSuccess, onError) {
  runServer(
    name,
    [credentialArg()].concat(args),
    function (data) {
      onSuccess(decodeAdminConfig(data));
    },
    onError,
  );
}

export function adminGetConfig(onSuccess, onError) {
  adminCall("git_admin_get_config", [], onSuccess, onError);
}

export function adminSaveUser(user, invite, onSuccess, onError) {
  const repos = {};
  user.repos.toArray().forEach(function (entry) {
    repos[entry[0]] = entry[1];
  });
  const json = JSON.stringify({
    email: user.email,
    role: user.role,
    can_create_repos: user.can_create_repos,
    disabled: user.disabled,
    repos: repos,
    note: user.note,
  });
  adminCall("git_admin_save_user", [json, Boolean(invite)], onSuccess, onError);
}

export function adminDeleteUser(email, onSuccess, onError) {
  adminCall("git_admin_delete_user", [email], onSuccess, onError);
}

export function adminSaveRepoPolicy(repo, visibility, onSuccess, onError) {
  adminCall("git_admin_save_repo_policy", [repo, visibility], onSuccess, onError);
}

export function adminSaveSettings(settings, onSuccess, onError) {
  const json = JSON.stringify({
    require_token_for_http_write: settings.require_token_for_http_write,
    login_code_enabled: settings.login_code_enabled,
    allow_user_tokens: settings.allow_user_tokens,
    session_hours: settings.session_hours,
    max_token_days: settings.max_token_days,
    read_only: settings.read_only,
  });
  adminCall("git_admin_save_settings", [json], onSuccess, onError);
}

export function adminIssueToken(email, label, days, onSuccess, onError) {
  adminCall("git_admin_issue_token", [email, label, days > 0 ? days : null], onSuccess, onError);
}

export function adminRevokeToken(tokenId, onSuccess, onError) {
  adminCall("git_admin_revoke_token", [tokenId], onSuccess, onError);
}

export function adminSaveBranchProtection(repo, rules, onSuccess, onError) {
  const json = JSON.stringify(
    rules.toArray().map(function (r) {
      return {
        pattern: r.pattern,
        allow_force_push: r.allow_force_push,
        allow_deletion: r.allow_deletion,
        restrict_push: r.restrict_push,
        allowed_pushers: r.allowed_pushers.toArray(),
        enforce_admins: r.enforce_admins,
      };
    }),
  );
  adminCall("git_admin_save_branch_protection", [repo, json], onSuccess, onError);
}

export function adminSetUserSuspended(email, suspended, onSuccess, onError) {
  adminCall("git_admin_set_user_suspended", [email, Boolean(suspended)], onSuccess, onError);
}

export function adminRevokeUserCredentials(email, onSuccess, onError) {
  adminCall("git_admin_revoke_user_credentials", [email], onSuccess, onError);
}

// ============================================================================
// Forks (`repo-api.create-fork`)
// ============================================================================

export function createFork(repo, onSuccess, onError) {
  runServer(
    "git_create_fork",
    [credentialArg(), repo],
    function (data) {
      onSuccess(new ForkResult(String(data.repo || repo), String(data.branch || ""), String(data.message || "")));
    },
    onError,
  );
}

export function deleteRepository(repo, confirmName, onSuccess, onError) {
  runServer(
    "git_delete_repo",
    [credentialArg(), repo, confirmName],
    function (data) {
      onSuccess(decodeServerState(data));
    },
    onError,
  );
}

/// `window.confirm` (true where dialogs are unavailable).
export function confirmAction(message) {
  try {
    if (typeof window !== "undefined" && typeof window.confirm === "function") {
      return Boolean(window.confirm(message));
    }
  } catch (_e) {
    // ignore
  }
  return true;
}
