#!/usr/bin/env python3
"""Keep a self-hosted runner as a job found it (.github/actions/clean-runner).

Both phases, `start` and `end`: stop the processes whose program lies in the
job's checkout or temp folder, detach the disk images of those folders, empty
the temp folder, `git clean -ffdx` the checkout and its submodules, and empty
each shared cache that is over its limit. `start` then fails when less than the
minimum is free. Nothing else is deleted, and links are never followed
(docs/ci.md, "The runner stays clean").

Exit status: 0; 1 when the paths are unsafe, or at `start` when too little is
free. A part that cannot be cleaned is a warning, so that the clean-up never
hides what the job itself found. Runs on the runner's own python3 (3.9).
"""
import argparse
import ctypes
import os
import plistlib
import shutil
import signal
import stat
import subprocess
import sys
import time

GB = 1024 ** 3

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


def program_of(pid):
    """The executable of a process, or None when it cannot be told."""
    if sys.platform == "darwin":
        buffer = ctypes.create_string_buffer(4096)
        libproc = ctypes.CDLL("/usr/lib/libproc.dylib")
        length = libproc.proc_pidpath(pid, buffer, len(buffer))
        return os.fsdecode(buffer.raw[:length]) if length > 0 else None
    try:
        path = os.readlink(f"/proc/{pid}/exe")
    except OSError:
        return None
    return path[:-len(" (deleted)")] if path.endswith(" (deleted)") else path


def job_processes(roots):
    """pid -> program of every other process whose program lies under roots."""
    listed = subprocess.run(["ps", "-A", "-o", "pid=,ppid="], check=True,
                            capture_output=True, text=True).stdout
    parents = {int(p): int(pp) for p, pp in (line.split() for line in listed.splitlines())}
    own, pid = set(), os.getpid()
    while pid > 0 and pid not in own:
        own.add(pid)
        pid = parents.get(pid, 0)
    found = {}
    for pid in parents:
        program = None if pid in own else program_of(pid)
        if program and any(inside(os.path.realpath(program), root) for root in roots):
            found[pid] = program
    return found


def stop_processes(roots, grace=5.0):
    """SIGTERM, then SIGKILL to what is still the job's after the grace time."""
    for number in (signal.SIGTERM, signal.SIGKILL):
        # Looked up again before each signal: a pid may have been reused.
        found = job_processes(roots)
        if not found:
            return
        for pid, program in found.items():
            print(f"stopping {pid} {program} ({number.name})", flush=True)
            try:
                os.kill(pid, number)
            except ProcessLookupError:
                pass
            except OSError as error:
                warn(f"could not stop {pid} {program}: {error.strerror}")
        deadline = time.monotonic() + grace
        while job_processes(roots) and time.monotonic() < deadline:
            time.sleep(0.1)


def disk_images(info, roots):
    """The devices to detach: images that are, or are mounted, under roots."""
    devices = []
    for image in plistlib.loads(info).get("images", []):
        entities = image.get("system-entities", [])
        paths = [image.get("image-path")] + [e.get("mount-point") for e in entities]
        if not any(p and inside(os.path.realpath(p), root) for p in paths for root in roots):
            continue
        names = sorted((e["dev-entry"] for e in entities if e.get("dev-entry")), key=len)
        if names:
            devices.append(names[0])  # the whole disk takes its slices with it
    return devices


def detach_images(roots, run=subprocess.run):
    if run is subprocess.run and not shutil.which("hdiutil"):
        return
    info = run(["hdiutil", "info", "-plist"], check=True, capture_output=True).stdout
    for device in disk_images(info, roots):
        print(f"detaching {device}", flush=True)
        if run(["hdiutil", "detach", device, "-force"]).returncode:
            warn(f"could not detach {device}")


def empty_temp(temp, run=subprocess.run):
    """Everything in the temp folder that is not the runner's or checkout's."""
    device = os.lstat(temp).st_dev
    for name in os.listdir(temp):
        # `_...` is the runner's own (the files behind GITHUB_ENV, the event);
        # checkout removes its credentials file itself, after this step.
        if name.startswith("_") or name.startswith("git-credentials-"):
            continue
        path = os.path.join(temp, name)
        # A keychain a killed job left: also off the user's search list.
        if name.endswith(".keychain-db") and sys.platform == "darwin" and not os.path.islink(path):
            run(["security", "delete-keychain", path], capture_output=True)
        remove(path, device)


def git(folder, *args):
    env = {k: v for k, v in os.environ.items()
           if k not in ("GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR")}
    return subprocess.run(["git", "-C", folder, *args], check=True,
                          capture_output=True, env=env).stdout


def clean_checkout(checkout, folder=None):
    """`git clean -ffdx` of the checkout, then of each submodule in it."""
    folder = folder or checkout
    # Without a .git of its own, git would clean a repository further up.
    if not os.path.lexists(os.path.join(folder, ".git")):
        return
    try:
        top = os.fsdecode(git(folder, "rev-parse", "--show-toplevel")).rstrip("\n")
        if os.path.realpath(top) != folder:
            warn(f"left {folder}: it is not the top of its repository")
            return
        git(folder, "clean", "-ffdxq")
        staged = git(folder, "ls-files", "--stage", "-z")
    except subprocess.CalledProcessError as error:
        warn(f"git could not clean {folder}: {os.fsdecode(error.stderr).strip()}")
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
        print(f"{name} cache: {total / GB:.2f} GB of {limits[name] / GB:g} GB"
              + (", emptying" if over else ""), flush=True)
        if not over:
            continue
        for path in present:
            device = os.lstat(path).st_dev
            if whole:
                remove(path, device)
            else:
                for child in os.listdir(path):
                    remove(os.path.join(path, child), device)


def clean(phase, checkout, temp, home, limits, min_free, free=None):
    """One phase. False when the job must not start."""
    home = safe_home(home)
    checkout = safe_root("checkout", checkout, home)
    temp = safe_root("temp", temp, home)
    free = free or (lambda: shutil.disk_usage(checkout).free)
    roots = [checkout, temp]
    print(f"free before cleaning: {free() / GB:.1f} GB", flush=True)
    # In this order: a program is found by its file, and it holds its mounts.
    for what, step in (("stopping processes", lambda: stop_processes(roots)),
                       ("detaching disk images", lambda: detach_images(roots)),
                       ("emptying the temp folder", lambda: empty_temp(temp)),
                       ("cleaning the checkout", lambda: clean_checkout(checkout)),
                       ("trimming the caches", lambda: trim_caches(home, limits))):
        try:
            step()
        except Exception as error:  # the other parts still run
            warn(f"{what} failed: {error}")
    left = free()
    print(f"free after cleaning: {left / GB:.1f} GB", flush=True)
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
        ok = clean(args.phase, args.checkout, args.temp, args.home, limits, args.min_free_gb * GB)
    except Unsafe as error:
        print(f"::error::not cleaning: {error}")
        return 1
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
