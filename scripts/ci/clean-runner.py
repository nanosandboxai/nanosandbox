#!/usr/bin/env python3
"""Keep a self-hosted runner as a job found it (.github/actions/clean-runner).

Both phases, `start` and `end`: empty the job's temp folder, remove from
$TMPDIR the folders our own scripts left, `git clean -ffdx` the checkout and its
submodules, and empty each shared cache that is over its limit. When `start`
then finds less than the minimum free, it empties every named cache and fails if
that was not enough. Nothing else is deleted, and links are never followed
(docs/ci.md, "The runner stays clean"). A folder with something still mounted
under it is left as it is. It stops no process and detaches no disk image: a job
that starts VMs or mounts images ends its own.

Exit status: 0; 1 when the paths are unsafe, or at `start` when too little is
free. A part that cannot be cleaned is a warning, so that the clean-up never
hides what the job itself found. Runs on the runner's own python3 (3.9).
"""
import argparse
import os
import re
import shutil
import stat
import subprocess
import sys

GB = 1024 ** 3
# When set (the tests set it), nothing outside this folder is deleted.
FENCE = "CLEAN_RUNNER_FENCE"
# The folders our own scripts make with `mktemp -d` in $TMPDIR; a killed job
# leaves them.
OWN_TMP_PREFIXES = (
    "nanosb-ci-bundle.",  # scripts/sdk/build-runtime-bundle.sh, scripts/desktop/bundle-sidecars.sh
    "nanosb-desktop.",    # scripts/desktop/install-desktop.sh
    "guest-test.",        # scripts/guest-test.sh
    "nanosb-imgbuild.",   # scripts/dev/build-docker-test-image.sh
    "nanosb-fwbuild.",    # scripts/dev/build-netfilter-firmware-macos.sh
    "nsb-e2e.",           # .github/workflows/e2e.yml
)
# Seconds. No call may hang a job.
QUERY_TIMEOUT = 60
GIT_TIMEOUT = 600

# name -> (folders under HOME, remove the folders themselves). Only cache
# content: never ~/.cargo/bin, a config or credentials.
CACHES = {
    "cargo": ((".cargo/registry/cache", ".cargo/registry/src", ".cargo/registry/index",
               ".cargo/git/db", ".cargo/git/checkouts"), False),
    "npm": ((".npm/_cacache", ".npm/_npx", ".npm/_logs"), False),
    "go": (("go/pkg/mod", "Library/Caches/go-build", ".cache/go-build"), False),
    # runtime/scripts/build-libkrun.sh; it clones again when the folder is gone,
    # not when it is empty.
    "libkrun": ((".cache/nanosandbox/libkrun",), True),
}


class Unsafe(Exception):
    pass


def warn(message):
    print(f"::warning::{message}", flush=True)


def inside(path, root):
    return path == root or path.startswith(root.rstrip(os.sep) + os.sep)


def fenced(path):
    """Refuse a path outside the fence, when there is one. The last part of the
    path is not followed."""
    fence = os.environ.get(FENCE)
    if fence is None:
        return
    real = os.path.join(os.path.realpath(os.path.dirname(path)), os.path.basename(path))
    if not fence or not inside(real, os.path.realpath(fence)):
        raise Unsafe(f'"{path}" is outside the folder of {FENCE}')


def mount_points():
    """Where something is mounted now."""
    listed = subprocess.run(["mount"], check=True, capture_output=True,
                            timeout=QUERY_TIMEOUT).stdout
    return [os.fsdecode(point) for point in
            re.findall(rb"(?m)^.*? on (.+?)(?: type \S+)? \([^()]*\)$", listed)]


def mounted_under(folder):
    """True, with a warning, when something is mounted below folder."""
    found = [p for p in mount_points() if p != folder and inside(p, folder)]
    if found:
        warn(f"left {folder} as it is: still mounted under it: {', '.join(found)}")
    return bool(found)


def safe_root(what, path, home):
    """The real path of a folder whose content may be deleted."""
    if not path or not os.path.isabs(path):
        raise Unsafe(f'the {what} path "{path}" is empty or not absolute')
    real = os.path.realpath(path)
    if real == os.sep or inside(home, real):
        raise Unsafe(f'the {what} path "{path}" is "/", the home folder or holds it')
    if not os.path.isdir(real):
        raise Unsafe(f'the {what} folder "{path}" does not exist')
    return real


def safe_home(path):
    if not path or not os.path.isabs(path) or os.path.realpath(path) == os.sep:
        raise Unsafe(f'the home path "{path}" is empty, relative or "/"')
    return os.path.realpath(path)


def remove(path, device):
    """Delete a file, link or folder tree; never through a link or into a mount."""
    fenced(path)
    try:
        info = os.lstat(path)
        if not stat.S_ISDIR(info.st_mode):
            os.unlink(path)
            return
        if info.st_dev != device:
            warn(f"left {path}: something is still mounted there")
            return
        if info.st_mode & stat.S_IRWXU != stat.S_IRWXU:  # Go's read-only modules
            os.chmod(path, stat.S_IMODE(info.st_mode) | stat.S_IRWXU)
        for name in os.listdir(path):
            remove(os.path.join(path, name), device)
        os.rmdir(path)
    except FileNotFoundError:
        pass
    except OSError as error:
        warn(f"could not remove {path}: {error.strerror}")


def size_of(path):
    """Bytes on disk under path, links not followed."""
    try:
        info = os.lstat(path)
    except OSError:
        return 0
    total = info.st_blocks * 512
    if stat.S_ISDIR(info.st_mode):
        try:
            with os.scandir(path) as entries:
                total += sum(size_of(entry.path) for entry in entries)
        except OSError:
            pass
    return total


def empty_temp(temp):
    """Everything in the temp folder that is not the runner's or checkout's."""
    fenced(temp)
    if mounted_under(temp):
        return
    device = os.lstat(temp).st_dev
    for name in os.listdir(temp):
        # `_...` is the runner's own (the files behind GITHUB_ENV, the event);
        # checkout removes its credentials file itself, after this step.
        if name.startswith("_") or name.startswith("git-credentials-"):
            continue
        path = os.path.join(temp, name)
        remove(path, device)


def remove_own_tmp(tmpdir, home):
    """The folders in $TMPDIR with a name our own scripts give; nothing else."""
    if not tmpdir:
        return
    tmpdir = safe_root("TMPDIR", tmpdir, home)
    fenced(tmpdir)
    if mounted_under(tmpdir):
        return
    for name in os.listdir(tmpdir):
        if not name.startswith(OWN_TMP_PREFIXES):
            continue
        path = os.path.join(tmpdir, name)
        info = os.lstat(path)
        if stat.S_ISDIR(info.st_mode) and info.st_uid == os.getuid():
            remove(path, os.lstat(tmpdir).st_dev)


def git(folder, *args):
    env = {k: v for k, v in os.environ.items()
           if k not in ("GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR")}
    return subprocess.run(["git", "-C", folder, *args], check=True,
                          capture_output=True, env=env, timeout=GIT_TIMEOUT).stdout


def git_failed(folder, error):
    detail = getattr(error, "stderr", None)
    warn(f"git could not clean {folder}: {os.fsdecode(detail).strip() if detail else error}")


def clean_checkout(checkout, folder=None):
    """`git clean -ffdx` of the checkout, then of each submodule in it."""
    top_level = folder is None
    folder = folder or checkout
    fenced(folder)
    # `git clean` would delete what is in a mounted volume.
    if top_level and mounted_under(checkout):
        return
    # Without a .git of its own, git would clean a repository further up.
    if not os.path.lexists(os.path.join(folder, ".git")):
        if top_level:
            warn(f"left {folder}: it has no .git")
        return
    failures = (subprocess.CalledProcessError, subprocess.TimeoutExpired)
    try:
        top = os.fsdecode(git(folder, "rev-parse", "--show-toplevel")).rstrip("\n")
    except failures as error:
        git_failed(folder, error)
        return
    if os.path.realpath(top) != folder:
        warn(f"left {folder}: it is not the top of its repository")
        return
    try:
        git(folder, "clean", "-ffdxq")
    except failures as error:
        git_failed(folder, error)  # the submodules are still cleaned
    try:
        staged = git(folder, "ls-files", "--stage", "-z")
    except failures as error:
        git_failed(folder, error)
        return
    for entry in staged.split(b"\0"):
        if entry.startswith(b"160000 "):
            sub = os.path.join(folder, os.fsdecode(entry.split(b"\t", 1)[1]))
            if os.path.realpath(sub) == sub and inside(sub, checkout):
                clean_checkout(checkout, sub)


def trim_caches(home, limits):
    """Empty each cache whose folders together are over its limit (bytes)."""
    for name, (folders, whole) in CACHES.items():
        present = []
        for relative in folders:
            path = os.path.join(home, relative)
            if not os.path.isdir(path):
                continue
            if os.path.realpath(path) != path:
                warn(f"left the {name} cache folder {path}: a link leads elsewhere")
                continue
            present.append(path)
        total = sum(size_of(path) for path in present)
        over = total > limits[name]
        of = f" of {limits[name] / GB:g} GB" if limits[name] >= 0 else ""
        print(f"{name} cache: {total / GB:.2f} GB{of}" + (", emptying" if over else ""),
              flush=True)
        if not over:
            continue
        for path in present:
            device = os.lstat(path).st_dev
            if whole:
                remove(path, device)
            else:
                for child in os.listdir(path):
                    remove(os.path.join(path, child), device)


def attempt(what, step):
    try:
        step()
    except Exception as error:  # the other parts still run
        warn(f"{what} failed: {error}")


def clean(phase, checkout, temp, home, limits, min_free, free=None, tmpdir=""):
    """One phase. False when the job must not start."""
    home = safe_home(home)
    checkout = safe_root("checkout", checkout, home)
    temp = safe_root("temp", temp, home)
    for path in (home, checkout, temp):
        fenced(path)
    free = free or (lambda: shutil.disk_usage(checkout).free)
    print(f"free before cleaning: {free() / GB:.1f} GB", flush=True)
    for what, step in (("emptying the temp folder", lambda: empty_temp(temp)),
                       ("cleaning $TMPDIR", lambda: remove_own_tmp(tmpdir, home)),
                       ("cleaning the checkout", lambda: clean_checkout(checkout)),
                       ("trimming the caches", lambda: trim_caches(home, limits))):
        attempt(what, step)
    left = free()
    print(f"free after cleaning: {left / GB:.1f} GB", flush=True)
    if phase == "start" and left < min_free:
        print("under the minimum: emptying every named cache", flush=True)
        everything = {name: -1 for name in CACHES}
        attempt("emptying the caches", lambda: trim_caches(home, everything))
        left = free()
        print(f"free after emptying them: {left / GB:.1f} GB", flush=True)
    if phase == "start" and left < min_free:
        print(f"::error::Only {left / GB:.1f} GB is free on this runner and a job needs at least "
              f"{min_free / GB:g} GB. Free some space on the machine, then run the job again "
              "(docs/ci.md, \"The runner stays clean\").", flush=True)
        return False
    return True


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("phase", choices=("start", "end"))
    for name in ("checkout", "temp", "home"):
        parser.add_argument(f"--{name}", required=True)
    parser.add_argument("--tmpdir", default="")
    parser.add_argument("--min-free-gb", type=float, required=True)
    for name in CACHES:
        parser.add_argument(f"--{name}-limit-gb", type=float, required=True)
    args = parser.parse_args(argv)
    # `git clean -ffdx` in somebody's own checkout would destroy their work.
    if os.environ.get("GITHUB_ACTIONS") != "true":
        print("error: this cleans a CI runner; it runs only in GitHub Actions")
        return 1
    limits = {name: getattr(args, f"{name}_limit_gb") * GB for name in CACHES}
    try:
        ok = clean(args.phase, args.checkout, args.temp, args.home, limits,
                   args.min_free_gb * GB, tmpdir=args.tmpdir)
    except Unsafe as error:
        print(f"::error::not cleaning: {error}")
        return 1
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
