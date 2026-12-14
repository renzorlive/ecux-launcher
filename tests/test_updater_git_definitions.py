"""Definitions update in a git clone that can't fast-forward (ocm/updater.py, git_definitions): with local commits
the clone gets only names/, definitions/, data/ and definitions.json from origin/main, and keeps its own code and
history. Runs on temporary git repositories; GitHub is never contacted."""
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(os.path.dirname(HERE), "ocm"))
import config  # noqa: E402
import defs_manifest as dm  # noqa: E402
import updater as U  # noqa: E402


def git(cwd, *args):
    return subprocess.run(["git", "-C", cwd, "-c", "user.name=t", "-c", "user.email=t@t", "-c", "core.autocrlf=false"]
                          + list(args), check=True, capture_output=True, text=True).stdout.strip()


def write(root, rel, text):
    p = os.path.join(root, *rel.split("/"))
    os.makedirs(os.path.dirname(p), exist_ok=True)
    with open(p, "w", encoding="utf-8", newline="\n") as f:
        f.write(text)


def publish(root, version):
    """Write definitions.json for the shared files as they are, like the definitions bot does."""
    files = {}
    for folder in dm.FOLDERS:
        for d, _, names in os.walk(os.path.join(root, folder)):
            for n in names:
                p = os.path.join(d, n)
                with open(p, "rb") as f:
                    files[os.path.relpath(p, root).replace(os.sep, "/")] = hashlib.sha256(f.read()).hexdigest()
    with open(os.path.join(root, "definitions.json"), "w", encoding="utf-8", newline="\n") as f:
        json.dump({"version": version, "files": dict(sorted(files.items()))}, f)


@unittest.skipUnless(shutil.which("git"), "git not on PATH")
class GitDefinitions(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        self.up, self.clone, self.ws = (os.path.join(self.tmp, n) for n in ("up", "clone", "ws"))
        os.makedirs(self.up)
        git(self.up, "init", "-q", "-b", "main")
        write(self.up, ".gitattributes", "* -text\n")
        write(self.up, "ocm/tool.py", "v1\n")
        write(self.up, "names/BDC.tsv", "old name\n")
        write(self.up, "names/GONE.tsv", "removed upstream later\n")
        write(self.up, "data/x.tsv", "data v1\n")
        publish(self.up, "2026.01.01.1")
        git(self.up, "add", "-A")
        git(self.up, "commit", "-q", "-m", "v1")
        subprocess.run(["git", "clone", "-q", self.up, self.clone], check=True, capture_output=True)
        # local work in the clone: a commit upstream doesn't have
        write(self.clone, "ocm/tool.py", "my local change\n")
        git(self.clone, "commit", "-q", "-am", "local")
        # upstream moves on: new names, a removed file, a code change
        write(self.up, "names/BDC.tsv", "new name\n")
        write(self.up, "definitions/new.xml", "<x/>\n")
        os.remove(os.path.join(self.up, "names", "GONE.tsv"))
        write(self.up, "ocm/tool.py", "v2 upstream code\n")
        publish(self.up, "2026.01.02.1")
        git(self.up, "add", "-A")
        git(self.up, "commit", "-q", "-m", "v2")
        scan, load = dm.scan, dm.load
        for p in (mock.patch.object(config, "ROOT", self.clone),
                  mock.patch.object(dm, "MANIFEST", os.path.join(self.clone, "definitions.json")),
                  mock.patch.object(dm, "scan", lambda root=None: scan(self.clone)),
                  mock.patch.object(dm, "load", lambda path=None: load(os.path.join(self.clone, "definitions.json"))),
                  mock.patch.object(config, "paths", lambda cfg=None: mock.Mock(workspace=self.ws)),
                  mock.patch.object(U, "defs_url", lambda: self.up),
                  mock.patch.object(U, "check", return_value=("2026.01.01.1", "2026.01.02.1", True))):
            p.start()
            self.addCleanup(p.stop)

    def read(self, rel):
        with open(os.path.join(self.clone, *rel.split("/")), encoding="utf-8") as f:
            return f.read()

    def test_diverged_clone_gets_only_the_definitions(self):
        head = git(self.clone, "rev-parse", "HEAD")
        out = []
        self.assertEqual(U.update({}, out.append), "2026.01.02.1")
        self.assertEqual(self.read("names/BDC.tsv"), "new name\n")
        self.assertEqual(self.read("definitions/new.xml"), "<x/>\n")
        self.assertFalse(os.path.exists(os.path.join(self.clone, "names", "GONE.tsv")))
        self.assertEqual(self.read("ocm/tool.py"), "my local change\n")          # code untouched
        self.assertEqual(git(self.clone, "rev-parse", "HEAD"), head)            # history untouched
        self.assertTrue(any("code and history unchanged" in str(m) for m in out))
        # a later merge of upstream brings no conflict in the shared folders
        git(self.clone, "commit", "-q", "-m", "definitions")
        git(self.clone, "merge", "-q", "-X", "ours", "--no-edit", "origin/main")
        self.assertEqual(self.read("names/BDC.tsv"), "new name\n")

    def test_own_edits_are_backed_up_first(self):
        write(self.clone, "names/BDC.tsv", "my own row\n")
        out = []
        U.update({}, out.append)
        self.assertEqual(self.read("names/BDC.tsv"), "new name\n")
        backups = os.listdir(os.path.join(self.ws, "backups"))
        self.assertEqual(len(backups), 1)
        with open(os.path.join(self.ws, "backups", backups[0], "names", "BDC.tsv"), encoding="utf-8") as f:
            self.assertEqual(f.read(), "my own row\n")

    def test_fast_forward_clone_still_pulls(self):
        git(self.clone, "reset", "-q", "--hard", "origin/main")                 # no local commit: pull works
        self.assertEqual(U.update({}, lambda m: None), "2026.01.02.1")
        self.assertEqual(self.read("ocm/tool.py"), "v2 upstream code\n")        # a real pull brings the code too

    def test_fork_behind_on_definitions_takes_them_from_the_definitions_repo(self):
        """A fork (the clone's origin) can pull fine but still have older definitions than DEFS_REPO."""
        fork = os.path.join(self.tmp, "fork")
        subprocess.run(["git", "clone", "-q", "--bare", self.clone, fork], check=True, capture_output=True)
        git(self.clone, "remote", "set-url", "origin", fork)
        git(self.clone, "fetch", "-q", "origin")
        git(self.clone, "branch", "-q", "--set-upstream-to=origin/main", "main")
        out = []
        self.assertEqual(U.update({}, out.append), "2026.01.02.1")
        self.assertEqual(self.read("names/BDC.tsv"), "new name\n")             # from the definitions repo
        self.assertEqual(self.read("ocm/tool.py"), "my local change\n")        # the fork's code
        self.assertTrue(any("taking those" in str(m) for m in out))


if __name__ == "__main__":
    unittest.main()
