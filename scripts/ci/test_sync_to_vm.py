"""windows/scripts/vm/sync-to-vm.sh: the commit it has the VM check out, and that
it fails when the VM ends up with other files. No VM: a stub stands for `az`."""
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

VM = Path(__file__).resolve().parents[2] / "windows/scripts/vm"
ENV = {**os.environ, "GIT_CONFIG_GLOBAL": os.devnull, "GIT_AUTHOR_NAME": "t", "GIT_COMMITTER_NAME": "t",
       "GIT_AUTHOR_EMAIL": "t@localhost", "GIT_COMMITTER_EMAIL": "t@localhost"}
ENV.pop("BASE", None)


class SyncToVm(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.clone = self.root / "clone"
        subprocess.run(["git", "init", "-q", "--bare", "-b", "main", self.root / "origin.git"], env=ENV, check=True)
        subprocess.run(["git", "clone", "-q", self.root / "origin.git", self.clone], env=ENV, check=True,
                       stderr=subprocess.DEVNULL)
        self.git("checkout", "-q", "-B", "main")
        self.commit("base")
        self.git("push", "-q", "origin", "main")

    def git(self, *args):
        return subprocess.run(["git", "-C", self.clone, *args], env=ENV, check=True, text=True,
                              stdout=subprocess.PIPE).stdout.strip()

    def commit(self, name):
        (self.clone / name).write_text(name)
        self.git("add", "-A")
        self.git("commit", "-q", "-m", name)

    def base(self):
        return subprocess.run(["bash", "-c", '. "$1/_common.sh"; resolve_base "$2"', "_", VM, self.clone],
                              env=ENV, text=True, capture_output=True)

    def sync(self, answer):
        """Run the script; the VM answers with `answer`."""
        stub = self.root / "bin/az"
        stub.parent.mkdir(exist_ok=True)
        stub.write_text('#!/bin/sh\nprintf "%s\\n" "$ANSWER"\n')
        stub.chmod(0o755)
        env = {**ENV, "PATH": f"{stub.parent}:{ENV['PATH']}", "SRC": str(self.clone), "ANSWER": answer}
        return subprocess.run(["bash", VM / "sync-to-vm.sh"], env=env, text=True, capture_output=True)

    def test_a_pushed_head_is_its_own_base_also_after_a_merge(self):
        self.git("checkout", "-q", "-b", "pushed")
        self.commit("one")
        self.git("checkout", "-q", "main")
        self.commit("two")
        self.git("checkout", "-q", "pushed")
        self.git("merge", "-q", "--no-ff", "-m", "merge", "main")
        self.git("push", "-q", "origin", "pushed")
        self.assertEqual(self.base().stdout.strip(), self.git("rev-parse", "HEAD"))

    def test_local_commits_go_on_the_last_pushed_one(self):
        self.git("checkout", "-q", "-b", "pushed")
        self.commit("one")
        self.git("push", "-q", "origin", "pushed")
        pushed = self.git("rev-parse", "HEAD")
        self.commit("two")
        self.assertEqual(self.base().stdout.strip(), pushed)

    def test_a_branch_that_is_gone_from_the_remote_is_no_base(self):
        self.git("checkout", "-q", "-b", "gone")
        self.commit("one")
        self.git("push", "-q", "origin", "gone")
        subprocess.run(["git", "-C", self.root / "origin.git", "branch", "-q", "-D", "gone"], env=ENV, check=True)
        self.assertEqual(self.base().stdout.strip(), self.git("rev-parse", "main"))

    def test_a_merge_that_is_not_pushed_is_refused(self):
        self.git("checkout", "-q", "-b", "side")
        self.commit("one")
        self.git("checkout", "-q", "-b", "local", "main")
        self.commit("two")
        self.git("merge", "-q", "--no-ff", "-m", "merge", "side")
        result = self.base()
        self.assertEqual((result.returncode, result.stdout), (1, ""))
        self.assertIn("push the branch", result.stderr)

    def test_the_vm_must_have_the_same_files_staged_ones_too(self):
        self.commit("one")
        (self.clone / "staged").write_text("staged")
        self.git("add", "-A")
        result = self.sync("SYNCED " + self.git("write-tree"))
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_other_files_or_an_error_on_the_vm_fail(self):
        self.commit("one")
        for answer in ("SYNCED " + self.git("rev-parse", "origin/main^{tree}"), "fatal: bad object", ""):
            with self.subTest(answer=answer):
                result = self.sync(answer)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("does not have", result.stderr)


if __name__ == "__main__":
    unittest.main()
