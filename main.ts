// GAS global functions of the Git server (world `git-server`, see wit/git.wit).
// Each WIT export interface is a jco namespace: httpHandler (doGet/doPost), repoApi (google.script.run), repoAdmin.
// The GAS API samples are registered separately by examples.ts (only built with EXAMPLES=1).
import { httpHandler, repoApi, repoAdmin } from "./target/jco/GoogleAppsScript_in_rust_example.js";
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
    git_list_repos: () => string;
    git_create_repo: (repo: string, description?: string) => string;
    git_get_commits: (repo: string) => string;
    git_get_commit_detail: (repo: string, commitOid: string) => string;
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
    return repoAdmin.initRepo(repo);
};

global.git_list_repos = function(): string {
    return repoApi.listRepos();
};

global.git_create_repo = function(repo: string, description?: string): string {
    return repoApi.createRepo(repo, description);
};

global.git_get_commits = function(repo: string): string {
    return repoApi.getCommits(repo);
};

global.git_get_commit_detail = function(repo: string, commitOid: string): string {
    return repoApi.getCommitDetail(repo, commitOid);
};
