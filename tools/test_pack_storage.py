#!/usr/bin/env python3
"""
`make test-access`: pack storage (crates/git-storage/src/pack.rs) with real `git push` / `git clone` through
`git-remote-gas` against the built component (dist/main.js served by tools/test_access_control.cjs).

Pushes this repository's history in many small chunks (so the index files get merged), then checks what is on
the stand-in Drive (only pack / index files, stored byte-exact as Latin-1), that a clone is identical and passes
`git fsck`, that history / diffs are served with an empty CacheService, and that an incremental push works.
"""
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OWNER = "owner@gmail.com"
failures = 0


def check(name, cond, extra=""):
    global failures
    print(("ok   " if cond else "FAIL ") + name + ("" if cond or not extra else "\n     " + str(extra)[:600]))
    if not cond:
        failures += 1


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def main():
    tmp = Path(tempfile.mkdtemp(prefix="gas-pack-"))
    port = free_port()
    server = subprocess.Popen(
        ["node", str(ROOT / "tools/test_access_control.cjs"), str(ROOT), "serve", str(port)],
        env=dict(os.environ, OUT_DIR=str(tmp)), stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
    )
    try:
        server.stdout.readline()  # "listening"
        base = f"http://127.0.0.1:{port}"

        def http(path, data=None):
            req = urllib.request.Request(base + path, data=data, method="POST" if data is not None else "GET")
            return urllib.request.urlopen(req).read()

        def owner(fn, *args):
            return json.loads(http(f"/__call/{fn}?as={OWNER}", json.dumps([None, *args]).encode()))

        def drive_objects():
            files = json.loads(http("/__drive"))
            return [f for f in files if f["path"].startswith("alpha.git/objects/")]

        writer = json.loads((tmp / "tokens.json").read_text())["writer"]
        url = f"gas::{base}/macros/s/TEST/exec/alpha.git"
        genv = dict(os.environ, PATH=f"{ROOT / 'tools'}:{os.environ['PATH']}", HOME=str(tmp),
                    GIT_CONFIG_GLOBAL="/dev/null", GIT_CONFIG_NOSYSTEM="1", GAS_GIT_TIMEOUT="120",
                    GAS_GIT_ACCESS_TOKEN=writer,
                    GIT_AUTHOR_NAME="t", GIT_AUTHOR_EMAIL="t@x", GIT_COMMITTER_NAME="t", GIT_COMMITTER_EMAIL="t@x")

        def git(*args, cwd=None, env=None):
            p = subprocess.run(["git", *args], cwd=cwd, env=dict(genv, **(env or {})), capture_output=True,
                               text=True, stdin=subprocess.DEVNULL)
            return p.returncode, (p.stdout + p.stderr).strip()

        # Source: a bare copy of this repository's committed history (branch HEAD only).
        src = tmp / "src.git"
        rc, out = git("clone", "-q", "--bare", "--single-branch", str(ROOT), str(src))
        check("copy this repository's history", rc == 0, out)
        _, branch = git("symbolic-ref", "--short", "HEAD", cwd=src)
        _, objects = git("rev-list", "--objects", "--all", cwd=src)
        n_objects = len(objects.splitlines())
        git("remote", "add", "gas", url, cwd=src)

        # Small chunks: many pack chunks, so more than 16 index files get merged.
        rc, out = git("push", "-q", "gas", f"{branch}:main", cwd=src,
                      env={"GAS_GIT_CHUNK_OBJECTS": "40", "GAS_GIT_CHUNK_COMMITS": "4"})
        check(f"push {n_objects} objects in small chunks", rc == 0, out)

        objs = drive_objects()
        live = [f for f in objs if not f["trashed"]]
        names = [f["path"].rsplit("/", 1)[1] for f in live]
        packs = [f for f in live if f["path"].endswith(".pack")]
        check("objects/ holds only pack and index files",
              names and all(n.startswith(("pack-", "packs-")) and n.endswith((".pack", ".idx")) for n in names), names[:8])
        check("pack files are stored as binary (application/octet-stream)",
              all(f["mime"] == "application/octet-stream" for f in live), live[:2])
        check("commit, tree and blob packs are separate",
              all(any(n.endswith(f"-{k}.pack") for n in names) for k in ("commit", "tree", "blob")), names[:8])
        merged = [n for n in names if n.startswith("packs-")]
        unmerged = [n for n in names if n.startswith("pack-") and n.endswith(".idx")]
        trashed_idx = [f for f in objs if f["trashed"] and f["path"].endswith(".idx")]
        check("index files were merged (packs-*.idx) and the merged ones trashed",
              len(merged) >= 1 and len(unmerged) <= 16 and trashed_idx, (merged, len(unmerged), len(trashed_idx)))
        stored = sum(f["size"] for f in packs)
        _, sizes = git("count-objects", "-v", cwd=src)
        size_pack_kb = int(next(l.split()[1] for l in sizes.splitlines() if l.startswith("size-pack")))
        print(f"     stored packs: {stored / 1024:.0f} KB in {len(packs)} files "
              f"(source repository pack: {size_pack_kb} KB, {n_objects} objects)")

        # Clone with an empty CacheService: everything comes from the pack files on Drive.
        http("/__clear_cache", b"")
        clone = tmp / "clone"
        rc, out = git("clone", "-q", url, str(clone))
        check("clone from pack storage", rc == 0, out)
        rc, out = git("fsck", "--full", "--strict", cwd=clone)
        check("git fsck --full --strict on the clone", rc == 0, out)
        _, want = git("rev-parse", f"{branch}^{{tree}}", cwd=src)
        _, got = git("rev-parse", "HEAD^{tree}", cwd=clone)
        check("clone has the same tree", want == got, (want, got))
        _, want_n = git("rev-list", "--count", branch, cwd=src)
        _, got_n = git("rev-list", "--count", "HEAD", cwd=clone)
        check("clone has the same history", want_n == got_n, (want_n, got_n))

        # Web UI data with an empty cache (commit list and a commit's diff read packs).
        http("/__clear_cache", b"")
        commits = owner("git_get_commits", "alpha")
        listed = commits.get("commits") or commits.get("items") or []
        check("commit list from packs", len(listed) == int(want_n), {k: commits[k] for k in list(commits)[:4]})
        _, head = git("rev-parse", branch, cwd=src)
        http("/__clear_cache", b"")
        detail = owner("git_get_commit_detail", "alpha", head)
        check("commit detail (trees, blobs, diff) from packs", detail.get("ok", True) and not detail.get("error"),
              str(detail)[:300])

        # Incremental push on top (a new blob, tree and commit; deltas against stored objects).
        work = clone
        readme = work / "README.md"
        readme.write_text(readme.read_text() + "\nappended line\n")
        git("commit", "-q", "-am", "incremental", cwd=work)
        rc, out = git("push", "-q", "origin", "HEAD:main", cwd=work)
        check("incremental push", rc == 0, out)
        http("/__clear_cache", b"")
        clone2 = tmp / "clone2"
        rc, out = git("clone", "-q", url, str(clone2))
        _, a = git("rev-parse", "HEAD", cwd=work)
        _, b = git("rev-parse", "HEAD", cwd=clone2)
        rc2, fsck = git("fsck", "--full", cwd=clone2)
        check("clone after incremental push matches and passes fsck", rc == 0 and a == b and rc2 == 0, (out, a, b, fsck))
        rc, out = git("fetch", "-q", "origin", cwd=work)
        check("fetch into an up-to-date clone", rc == 0, out)
    finally:
        server.terminate()
        shutil.rmtree(tmp, ignore_errors=True)

    print("\nPACK STORAGE ALL PASSED" if failures == 0 else f"\n{failures} FAILED")
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
