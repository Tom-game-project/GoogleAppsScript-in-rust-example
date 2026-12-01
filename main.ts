// GAS global functions of the Git server (world `git-server`, see wit/git.wit).
// Each WIT export interface is a jco namespace: httpHandler (doGet/doPost), repoApi / authApi / accessAdmin
// (google.script.run from the Web UI), repoAdmin (GAS editor).
// The GAS API samples are registered separately by examples.ts (only built with EXAMPLES=1).
//
// Every global here can be called by any visitor of the web app through google.script.run, so none of them
// trusts its caller: the Rust side identifies the caller from `credential` (access token / login session) or the
// Google session, and checks permissions (docs/ACCESS_CONTROL.md).
import {
    accessAdmin,
    authApi,
    httpHandler,
    repoAdmin,
    repoApi,
} from "./target/jco/GoogleAppsScript_in_rust_example.js";
import "./textencoderdecoder";

import { GasTextOutput } from "./js/gas-content-service-text-output";
import { GasHtmlOutput } from "./js/gas-html-service-output";

type WitWebResponse =
    | { tag: "text"; val: GasTextOutput }
    | { tag: "html"; val: GasHtmlOutput };

interface GasGlobal {
    doGet: (
        e: GoogleAppsScript.Events.DoGet,
    ) => GoogleAppsScript.Content.TextOutput | GoogleAppsScript.HTML.HtmlOutput;
    do_get_test00: () => void;
    doPost: (e: GoogleAppsScript.Events.DoPost) => GoogleAppsScript.Content.TextOutput;
    git_init_repo: (repo?: string) => string;
    git_issue_owner_token: (label?: string) => string;
    git_list_repos: (credential?: string) => string;
    git_create_repo: (credential: string | undefined, repo: string, description?: string) => string;
    git_get_commits: (credential: string | undefined, repo: string) => string;
    git_get_commit_detail: (credential: string | undefined, repo: string, commitOid: string) => string;
    git_create_fork: (credential: string | undefined, repo: string) => string;
    git_delete_repo: (credential: string | undefined, repo: string, confirmName: string) => string;
    git_auth_whoami: (credential?: string) => string;
    git_auth_request_code: (email: string) => string;
    git_auth_verify_code: (email: string, code: string) => string;
    git_auth_logout: (credential?: string) => string;
    git_auth_list_my_tokens: (credential?: string) => string;
    git_auth_create_my_token: (credential: string | undefined, label: string, expiresInDays?: number) => string;
    git_auth_revoke_my_token: (credential: string | undefined, tokenId: string) => string;
    git_admin_get_config: (credential?: string) => string;
    git_admin_save_user: (credential: string | undefined, userJson: string, sendInvitation?: boolean) => string;
    git_admin_delete_user: (credential: string | undefined, email: string) => string;
    git_admin_save_repo_policy: (credential: string | undefined, repo: string, visibility: string) => string;
    git_admin_save_settings: (credential: string | undefined, settingsJson: string) => string;
    git_admin_save_branch_protection: (credential: string | undefined, repo: string, rulesJson: string) => string;
    git_admin_set_user_suspended: (credential: string | undefined, email: string, suspended: boolean) => string;
    git_admin_revoke_user_credentials: (credential: string | undefined, email: string) => string;
    git_admin_issue_token: (
        credential: string | undefined,
        email: string,
        label: string,
        expiresInDays?: number,
    ) => string;
    git_admin_revoke_token: (credential: string | undefined, tokenId: string) => string;
}

/// google.script.run passes `null` for omitted arguments; WIT `option<…>` wants `undefined`.
function opt<T>(v: T | null | undefined): T | undefined {
    return v === null || v === undefined || (v as unknown) === "" ? undefined : v;
}

function str(v: unknown): string {
    return v === null || v === undefined ? "" : String(v);
}

/// Days as `option<u32>` (invalid / non-positive → none = the server default).
function days(v: unknown): number | undefined {
    const n = Math.floor(Number(v));
    return Number.isFinite(n) && n > 0 ? Math.min(n, 0xffffffff) : undefined;
}

declare const global: GasGlobal;

global.doGet = function(
    e: GoogleAppsScript.Events.DoGet,
): GoogleAppsScript.Content.TextOutput | GoogleAppsScript.HTML.HtmlOutput {
    const r = httpHandler.doGet(JSON.stringify(e)) as unknown as WitWebResponse | GasTextOutput;
    if ("tag" in r) {
        if (r.tag === "html") {
            return r.val.rawHtmlOutput;
        }
        return r.val.rawTextOutput;
    }
    return r.rawTextOutput;
};

global.do_get_test00 = function(): void {
    const a = `
            {
               "parameter": {
                 "service": "git-upload-pack",
                 "git_path": "/sample.git/info/refs"
               },
               "contextPath": "",
               "contentLength": -1,
               "parameters": {
                 "service": [
                   "git-upload-pack"
                 ],
                 "git_path": [
                   "/sample.git/info/refs"
                 ]
               },
               "queryString": "service=git-upload-pack&git_path=/sample.git/info/refs"
             }
    `;
    const r = httpHandler.doGet(a) as unknown as WitWebResponse;
    if (r.tag === "text") {
        Logger.log(r.val.getContent());
    } else {
        Logger.log(r.val.getContent());
    }
};

global.doPost = function(e: GoogleAppsScript.Events.DoPost): GoogleAppsScript.Content.TextOutput {
    const r = httpHandler.doPost(JSON.stringify(e)) as unknown as GasTextOutput;
    return r.rawTextOutput;
};

global.git_init_repo = function(repo?: string): string {
    return repoAdmin.initRepo(opt(repo));
};

global.git_issue_owner_token = function(label?: string): string {
    return repoAdmin.issueOwnerToken(opt(label));
};

global.git_list_repos = function(credential?: string): string {
    return repoApi.listRepos(opt(credential));
};

global.git_create_repo = function(credential: string | undefined, repo: string, description?: string): string {
    return repoApi.createRepo(opt(credential), str(repo), opt(description));
};

global.git_get_commits = function(credential: string | undefined, repo: string): string {
    return repoApi.getCommits(opt(credential), str(repo));
};

global.git_get_commit_detail = function(credential: string | undefined, repo: string, commitOid: string): string {
    return repoApi.getCommitDetail(opt(credential), str(repo), str(commitOid));
};

global.git_create_fork = function(credential: string | undefined, repo: string): string {
    return repoApi.createFork(opt(credential), str(repo));
};

global.git_delete_repo = function(credential: string | undefined, repo: string, confirmName: string): string {
    return repoApi.deleteRepo(opt(credential), str(repo), str(confirmName));
};

global.git_auth_whoami = function(credential?: string): string {
    return authApi.whoami(opt(credential));
};

global.git_auth_request_code = function(email: string): string {
    return authApi.requestLoginCode(str(email));
};

global.git_auth_verify_code = function(email: string, code: string): string {
    return authApi.verifyLoginCode(str(email), str(code));
};

global.git_auth_logout = function(credential?: string): string {
    return authApi.logout(opt(credential));
};

global.git_auth_list_my_tokens = function(credential?: string): string {
    return authApi.listMyTokens(opt(credential));
};

global.git_auth_create_my_token = function(
    credential: string | undefined,
    label: string,
    expiresInDays?: number,
): string {
    return authApi.createMyToken(opt(credential), str(label), days(expiresInDays));
};

global.git_auth_revoke_my_token = function(credential: string | undefined, tokenId: string): string {
    return authApi.revokeMyToken(opt(credential), str(tokenId));
};

global.git_admin_get_config = function(credential?: string): string {
    return accessAdmin.getAccessConfig(opt(credential));
};

global.git_admin_save_user = function(
    credential: string | undefined,
    userJson: string,
    sendInvitation?: boolean,
): string {
    return accessAdmin.saveUser(opt(credential), str(userJson), Boolean(sendInvitation));
};

global.git_admin_delete_user = function(credential: string | undefined, email: string): string {
    return accessAdmin.deleteUser(opt(credential), str(email));
};

global.git_admin_save_repo_policy = function(
    credential: string | undefined,
    repo: string,
    visibility: string,
): string {
    return accessAdmin.saveRepoPolicy(opt(credential), str(repo), str(visibility));
};

global.git_admin_save_settings = function(credential: string | undefined, settingsJson: string): string {
    return accessAdmin.saveSettings(opt(credential), str(settingsJson));
};

global.git_admin_issue_token = function(
    credential: string | undefined,
    email: string,
    label: string,
    expiresInDays?: number,
): string {
    return accessAdmin.issueToken(opt(credential), str(email), str(label), days(expiresInDays));
};

global.git_admin_revoke_token = function(credential: string | undefined, tokenId: string): string {
    return accessAdmin.revokeToken(opt(credential), str(tokenId));
};

global.git_admin_save_branch_protection = function(
    credential: string | undefined,
    repo: string,
    rulesJson: string,
): string {
    return accessAdmin.saveBranchProtection(opt(credential), str(repo), str(rulesJson));
};

global.git_admin_set_user_suspended = function(
    credential: string | undefined,
    email: string,
    suspended: boolean,
): string {
    return accessAdmin.setUserSuspended(opt(credential), str(email), Boolean(suspended));
};

global.git_admin_revoke_user_credentials = function(credential: string | undefined, email: string): string {
    return accessAdmin.revokeUserCredentials(opt(credential), str(email));
};
