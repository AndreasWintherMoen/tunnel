"""Prompt before rebuilding a tagged version, or explicitly bump the patch."""

import fcntl
from pathlib import Path
import re
import subprocess
import sys


MANIFEST = Path("Cargo.toml")
LOCKFILE = Path("Cargo.lock")
WORKSPACE_SECTION = re.compile(r"(?ms)^\[workspace\.package\][^\n]*\n.*?(?=^\[|\Z)")
VERSION_FIELD = re.compile(r"""(?m)^[ \t]*version[ \t]*=[ \t]*["']([^"']+)["']""")


def version_match(manifest):
    section = WORKSPACE_SECTION.search(manifest)
    match = section and VERSION_FIELD.search(manifest, section.start(), section.end())
    if not match:
        raise SystemExit("Missing version in Cargo.toml [workspace.package]")
    return match


def next_patch(version):
    core = version.split("+", 1)[0].split("-", 1)[0]
    major_minor, patch = core.rsplit(".", 1)
    return f"{major_minor}.{int(patch) + 1}"


def bump_patch(expected=None):
    # Two release prompts can be answered in separate terminals.
    with MANIFEST.open() as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        original = lock.read()
        match = version_match(original)
        version = match[1]
        if expected is not None and version != expected:
            print(f"Version already changed to {version}. Building that version.")
            return
        new = next_patch(version)
        original_lock = LOCKFILE.read_bytes()
        try:
            MANIFEST.write_text(original[:match.start(1)] + new + original[match.end(1):])
            subprocess.run(["cargo", "update", "--workspace"], check=True)
        except (OSError, subprocess.CalledProcessError, KeyboardInterrupt):
            MANIFEST.write_text(original)
            if not LOCKFILE.exists() or LOCKFILE.read_bytes() != original_lock:
                LOCKFILE.write_bytes(original_lock)
            raise
        print(f"Bumped Tunnel from {version} to {new}.")


def changed_since_tag(tag, targets):
    # Source archives and shallow clones may lack the release tag.
    ref = f"refs/tags/{tag}"
    try:
        tag_check = subprocess.run(["git", "rev-parse", "--verify", "--quiet", ref],
                                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    except FileNotFoundError:
        return False
    if tag_check.returncode:
        return False
    crates = {"protocol"}
    if not targets or "release" in targets or "release-client" in targets:
        crates.add("client")
    if not targets or "release" in targets or "release-server" in targets:
        crates.add("server")
    paths = ["Cargo.toml", "Cargo.lock", ".cargo/config", ".cargo/config.toml", "rust-toolchain",
             "rust-toolchain.toml"]
    for crate in sorted(crates):
        paths.extend([f"{crate}/Cargo.toml", f"{crate}/build.rs", f"{crate}/src"])
    if "server" in crates:
        paths.append("server/static")
    tracked = subprocess.check_output(["git", "diff", "--name-only", "-z", ref, "--", *paths])
    if tracked:
        return True
    return bool(subprocess.check_output([
        "git", "ls-files", "--others", "--exclude-standard", "-z", "--", *paths,
    ]))


def prompt(targets):
    version = version_match(MANIFEST.read_text())[1]
    if not changed_since_tag(f"v{version}", targets):
        return
    question = f"Tunnel has changed since v{version}. Bump to {next_patch(version)} before building? [Y/n] "
    while True:
        try:
            answer = input(question).strip().lower()
        except EOFError:
            print(f"No reply. Building version {version}.")
            return
        if answer in ("", "y", "yes"):
            bump_patch(expected=version)
            return
        if answer in ("n", "no"):
            return
        print("Please enter y or n.")


if __name__ == "__main__":
    if sys.argv[1:] == ["bump-patch"]:
        bump_patch()
    else:
        prompt(sys.argv[1:])
