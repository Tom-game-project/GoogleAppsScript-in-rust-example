#!/usr/bin/env python3
"""
`make test-access`: branch protection, forks and immediate revocation with real `git push` / `git clone`
through `git-remote-gas` against the built component (dist/main.js served by tools/test_access_control.cjs).
"""
import json
import os
import socket
import subprocess
import sys
import tempfile
import time
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OWNER = "owner@gmail.com"
failures = 0


def check(name, cond, extra=""):
    global failures
    print(("ok   " if cond else "FAIL ") + name + ("" if cond or not extra else "\n     " + str(extra)[:400]))
    if not cond:
        failures += 1


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def main():
    tmp = Path(tempfile.mkdtemp(prefix="gas-bp-"))
    port = free_port()
    env = dict(os.environ, OUT_DIR=str(tmp))
    server = subprocess.Popen(
        ["node", str(ROOT / "tools/test_access_control.cjs"), str(ROOT), "serve", str(port)],
        env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
    )
    try:
        server.stdout.readline()  # "listening"
        base = f"http://127.0.0.1:{port}"

        def call(fn, *args, as_user=""):
            req = urllib.request.Request(f"{base}/__call/{fn}?as={as_user}", data=json.dumps(list(args)).encode(), method="POST")
            return json.loads(urllib.request.urlopen(req).read())

        owner = lambda fn, *a: call(fn, None, *a, as_user=OWNER)
        # writer@ (write on alpha) and reader@ (read) come from the serve setup; add a fork user.
        owner("git_admin_save_user", json.dumps({"email": "forker@gmail.com", "repos": {"alpha": "fork"}}), False)
        tokens = json.loads((tmp / "tokens.json").read_text())
        forker = owner("git_admin_issue_token", "forker@gmail.com", "f", None)["issued"]["token"]
        writer = tokens["writer"]

        url = f"gas::{base}/macros/s/TEST/exec/alpha.git"
        genv = dict(os.environ, PATH=f"{ROOT / 'tools'}:{os.environ['PATH']}", HOME=str(tmp),
                    GIT_CONFIG_GLOBAL="/dev/null", GIT_CONFIG_NOSYSTEM="1", GAS_GIT_TIMEOUT="60",
                    GIT_AUTHOR_NAME="t", GIT_AUTHOR_EMAIL="t@x", GIT_COMMITTER_NAME="t", GIT_COMMITTER_EMAIL="t@x")

        def git(*args, token=None, cwd=None):
            e = dict(genv)
            if token:
                e["GAS_GIT_ACCESS_TOKEN"] = token
            p = subprocess.run(["git", *args], cwd=cwd, env=e, capture_output=True, text=True, stdin=subprocess.DEVNULL)
            return p.returncode, p.stdout + p.stderr

        work = tmp / "work"
        git("init", "-q", "-b", "main", str(work))
        git("commit", "-q", "--allow-empty", "-m", "c1", cwd=work)
        git("remote", "add", "origin", url, cwd=work)
        rc, out = git("push", "-q", "origin", "main", "main:dev", token=writer, cwd=work)
        check("writer pushes main and dev", rc == 0, out)

        # Protect main: no force push, no deletion.
        cfg = owner("git_admin_save_branch_protection", "alpha", json.dumps([{"pattern": "main"}]))
        check("protect main", cfg["ok"] and cfg["branch_protection"]["alpha"][0]["pattern"] == "main", cfg)

        git("commit", "-q", "--allow-empty", "-m", "c2", cwd=work)
        rc, out = git("push", "-q", "origin", "main", token=writer, cwd=work)
        check("fast-forward to protected main allowed", rc == 0, out)

        git("reset", "-q", "--hard", "HEAD~1", cwd=work)
        git("commit", "-q", "--allow-empty", "-m", "rewritten", cwd=work)
        rc, out = git("push", "-q", "--force", "origin", "main", token=writer, cwd=work)
        check("force push to protected main refused", rc != 0 and "force push is not allowed" in out, out)
        rc, out = git("push", "-q", "--force", "origin", "main:dev", token=writer, cwd=work)
        check("force push to unprotected dev allowed", rc == 0, out)
        rc, out = git("push", "-q", "origin", ":main", token=writer, cwd=work)
        check("deleting protected main refused", rc != 0 and ("deletion is not allowed" in out or "current branch" in out), out)
        rc, out = git("push", "-q", "origin", ":dev", token=writer, cwd=work)
        check("deleting unprotected dev allowed", rc == 0, out)

        # Restrict who may push to release/*.
        owner("git_admin_save_branch_protection", "alpha", json.dumps([
            {"pattern": "main"},
            {"pattern": "release/*", "restrict_push": True, "allowed_pushers": ["someone@gmail.com"]},
        ]))
        rc, out = git("push", "-q", "origin", "HEAD:release/1.0", token=writer, cwd=work)
        check("restricted release/* refuses writer", rc != 0 and "not allowed to push" in out, out)
        owner("git_admin_save_branch_protection", "alpha", json.dumps([
            {"pattern": "main"},
            {"pattern": "release/*", "restrict_push": True, "allowed_pushers": ["writer@gmail.com"]},
        ]))
        rc, out = git("push", "-q", "origin", "HEAD:release/1.0", token=writer, cwd=work)
        check("restricted release/* accepts listed writer", rc == 0, out)

        # Forks.
        fork = call("git_create_fork", forker, "alpha")
        check("forker creates fork branch", fork.get("ok") and fork["branch"] == "forks/forker@gmail.com/main", fork)
        check("fork creation is idempotent", call("git_create_fork", forker, "alpha").get("created") is False)
        check("reader cannot fork", call("git_create_fork", tokens["reader"], "alpha").get("ok") is False)
        clone = tmp / "fclone"
        rc, out = git("clone", "-q", url, str(clone), token=forker)
        check("forker clones (sees fork branch)", rc == 0 and "forks/forker@gmail.com/main" in git("branch", "-r", cwd=clone)[1], out)
        git("switch", "-q", "-c", "topic", "origin/forks/forker@gmail.com/main", cwd=clone)
        git("commit", "-q", "--allow-empty", "-m", "fork work", cwd=clone)
        rc, out = git("push", "-q", "origin", "HEAD:forks/forker@gmail.com/main", token=forker, cwd=clone)
        check("forker pushes to own fork", rc == 0, out)
        rc, out = git("push", "-q", "--force", "origin", "HEAD~1:forks/forker@gmail.com/main", token=forker, cwd=clone)
        check("forker may force push own fork", rc == 0, out)
        rc, out = git("push", "-q", "origin", "HEAD:main", token=forker, cwd=clone)
        check("forker cannot push main", rc != 0 and "only push to your fork" in out, out)
        rc, out = git("push", "-q", "origin", "HEAD:forks/writer@gmail.com/x", token=forker, cwd=clone)
        check("forker cannot push someone else's fork", rc != 0 and "is the fork of writer@gmail.com" in out, out)
        rc, out = git("push", "-q", "origin", "HEAD:forks/forker@gmail.com/main", token=writer, cwd=clone)
        check("writer cannot push into forker's fork", rc != 0 and "is the fork of forker@gmail.com" in out, out)
        rc, out = git("push", "-q", "origin", "HEAD:forks/writer@gmail.com/main", token=writer, cwd=clone)
        check("writer uses own fork namespace", rc == 0, out)

        # Immediate revocation.
        owner("git_admin_set_user_suspended", "forker@gmail.com", True)
        rc, out = git("ls-remote", url, token=forker)
        check("suspended user's token refused immediately", rc != 0, out)
        owner("git_admin_set_user_suspended", "forker@gmail.com", False)
        rc, out = git("ls-remote", url, token=forker)
        check("resumed user works again", rc == 0, out)
        cfg = owner("git_admin_revoke_user_credentials", "forker@gmail.com")
        rc, out = git("ls-remote", url, token=forker)
        check("revoked credentials: token gone", rc != 0 and not any(t["email"] == "forker@gmail.com" for t in cfg["tokens"]), out)

        # Read-only mode (local main was rewritten above: realign it with the protected remote main first).
        git("fetch", "-q", "origin", token=writer, cwd=work)
        git("reset", "-q", "--hard", "origin/main", cwd=work)
        owner("git_admin_save_settings", json.dumps({"read_only": True}))
        git("commit", "-q", "--allow-empty", "-m", "c3", cwd=work)
        rc, out = git("push", "-q", "origin", "main", token=writer, cwd=work)
        check("read-only mode refuses pushes", rc != 0 and "read-only mode" in out, out)
        rc, out = git("ls-remote", url, token=writer)
        check("read-only mode still serves reads", rc == 0, out)
        check("read-only mode refuses forks", call("git_create_fork", writer, "alpha").get("ok") is False)
        owner("git_admin_save_settings", json.dumps({"read_only": False}))
        rc, out = git("push", "-q", "origin", "main", token=writer, cwd=work)
        check("pushes work again after read-only mode", rc == 0, out)

        # Delete and re-push (the migration path): the old objects must not leak into the new repository.
        res = owner("git_delete_repo", "alpha", "alpha")
        check("owner deletes alpha", res.get("ok") is True, res)
        rc, out = git("ls-remote", url, token=writer)
        check("deleted repository is gone", rc != 0, out)
        owner("git_create_repo", "alpha", None)
        rc, out = git("ls-remote", url, token=writer)
        check("re-created repository is empty and writer lost access", rc != 0 and "not found, or you do not have access" in out, out)
        owner("git_admin_save_user", json.dumps({"email": "writer@gmail.com", "repos": {"alpha": "write"}}), False)
        rc, out = git("push", "-q", "origin", "--all", token=writer, cwd=work)
        check("re-push all branches into the re-created repository", rc == 0, out)
        fresh = tmp / "fresh"
        rc, out = git("clone", "-q", url, str(fresh), token=writer)
        check("clone after re-push has the same history",
              rc == 0 and git("rev-parse", "HEAD", cwd=fresh)[1].strip() == git("rev-parse", "main", cwd=work)[1].strip(), out)

        audit = owner("git_admin_get_config")["audit"]
        actions = {a["action"] for a in audit}
        check("audit records protection / fork / suspend / revoke / delete", {"repo.protection", "repo.fork", "user.suspend", "user.revoke", "repo.delete"} <= actions, actions)
    finally:
        server.terminate()
    print("\nBRANCH/FORK ALL PASSED" if failures == 0 else f"\n{failures} BRANCH/FORK FAILED")
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
