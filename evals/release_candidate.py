#!/usr/bin/env python3
"""Build the locked direct CLI in clean directories and record release evidence."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

if sys.version_info < (3, 11):
    raise SystemExit("release_candidate.py requires Python 3.11 or newer.")

import tomllib


CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"
INPUTS = ("Cargo.toml", "Cargo.lock", "crates")


def sha256(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def snapshot(repo, destination):
    paths = subprocess.check_output(
        ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard", "--", *INPUTS],
        cwd=repo,
    ).split(b"\0")
    files = {}
    for name in sorted({os.fsdecode(path) for path in paths if path}):
        source = repo / name
        if source.is_symlink():
            raise SystemExit(f"Build input must be a regular file: {name}")
        if not source.exists():
            continue  # Include deletions in the working-tree snapshot.
        if not source.is_file() or not source.resolve().is_relative_to(repo):
            raise SystemExit(f"Invalid build input: {name}")
        target = destination / name
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source, target)
        files[name] = sha256(target)
    return files


def seed_registry(registry, destination, lock):
    indexes = sorted((registry / "index").glob("index.crates.io-*"))
    if not indexes:
        raise SystemExit("The input registry has no local crates.io sparse index.")
    for index in indexes:
        shutil.copytree(index, destination / "index" / index.name)
    verified = {}
    for package in tomllib.loads(lock.read_text())["package"]:
        source = package.get("source")
        if source is None:
            continue
        if source != CRATES_IO or not package.get("checksum"):
            raise SystemExit(f"Cannot verify locked source: {package['name']} at {source}")
        archive = f"{package['name']}-{package['version']}.crate"
        if Path(archive).name != archive:
            raise SystemExit("Invalid locked crate name or version.")
        for index in indexes:
            cached = registry / "cache" / index.name / archive
            if not cached.is_file():
                continue
            target = destination / "cache" / index.name / archive
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(cached, target)
            if sha256(target) != package["checksum"]:
                raise SystemExit(f"Lock checksum mismatch for {archive}")
            verified[archive] = package["checksum"]
    return verified


def build(args, target, root, source, registry, base_env):
    root.mkdir()
    working = root / "source"
    target_dir = root / "target"
    cargo_home = root / "cargo-home"
    shutil.copytree(source, working)
    shutil.copytree(registry, cargo_home / "registry")
    flags = [f"--remap-path-prefix={working}=/jiguang-source", f"--remap-path-prefix={root}=/jiguang-build"]
    env = {**base_env, "CARGO_HOME": str(cargo_home), "RUSTC": str(args.rustc),
           "CARGO_ENCODED_RUSTFLAGS": "\x1f".join(flags)}
    if args.linker:
        cargo_target = target.upper().replace("-", "_")
        env[f"CARGO_TARGET_{cargo_target}_LINKER"] = str(args.linker)
    for name in ("cc", "cxx", "ar"):
        if executable := getattr(args, name):
            env[f"{name.upper()}_{target.replace('-', '_')}"] = str(executable)
    if args.linker:
        env["ZIG_LOCAL_CACHE_DIR"] = str(root / "zig-local")
        env["ZIG_GLOBAL_CACHE_DIR"] = str(root / "zig-global")
    common = ["--locked", "--offline", "--target", target, "-p", "jiguang-cli"]
    graph = subprocess.check_output(
        [str(args.cargo), "tree", *common, "--edges", "normal,build,features", "--charset", "ascii"],
        cwd=working, env=env, text=True,
    ).replace(str(working), "/jiguang-source")
    (root / "dependency-tree.txt").write_text(graph)
    command = [str(args.cargo), "build", *common, "--release", "--jobs", str(args.jobs),
               "--target-dir", str(target_dir), "--message-format", "json"]
    with (root / "cargo.jsonl").open("w") as stdout, (root / "build.log").open("w") as stderr:
        subprocess.run(command, cwd=working, env=env, stdout=stdout, stderr=stderr, check=True)
    components = {}
    for line in (root / "cargo.jsonl").read_text().splitlines():
        event = json.loads(line)
        if event["reason"] == "compiler-artifact":
            package = event["package_id"].replace(working.as_uri(), "file:///jiguang-source")
            kinds = components.setdefault(package, set())
            kinds.update(event["target"]["kind"])
    binary = target_dir / target / "release" / "jiguang"
    shutil.copy2(binary, root / "jiguang")
    return {
        "argv": command, "rustflags": flags, "binary_sha256": sha256(root / "jiguang"),
        "dependency_tree_sha256": sha256(root / "dependency-tree.txt"),
        "built_packages": {package: sorted(kinds) for package, kinds in sorted(components.items())},
    }


def absolute(path):
    return Path(path).expanduser().resolve(strict=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    for name in ("cargo", "rustc", "registry"):
        parser.add_argument(f"--{name}", type=absolute, required=True)
    for name in ("linker", "cc", "cxx", "ar"):
        parser.add_argument(f"--{name}", type=absolute)
    parser.add_argument("--target")
    parser.add_argument("--jobs", type=int, default=4)
    args = parser.parse_args()

    repo = Path(__file__).resolve().parents[1]
    output = args.out.resolve()
    output.mkdir(mode=0o700)
    environment = {key: os.environ[key] for key in ("PATH", "TMPDIR") if key in os.environ}
    environment["LC_ALL"] = "C"
    rustc = subprocess.check_output([args.rustc, "-vV"], env=environment, text=True)
    host = next(line.removeprefix("host: ") for line in rustc.splitlines() if line.startswith("host: "))
    target = args.target or host
    source = output / "input-source"
    source_head = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=repo, text=True).strip()
    files = snapshot(repo, source)
    registry = output / "input-registry"
    archives = seed_registry(args.registry, registry, source / "Cargo.lock")
    builds = [build(args, target, output / label, source, registry, environment) for label in ("first", "second")]
    report = {
        "source_head": source_head,
        "source_snapshot": "working_tree",
        "source_files": files,
        "cargo_lock_sha256": files["Cargo.lock"],
        "verified_registry_archives": archives,
        "cargo": subprocess.check_output([args.cargo, "-V"], env=environment, text=True).strip(),
        "rustc": rustc.strip(), "host": host, "target": target,
        "toolchain_overrides": {name: {"path": str(path), "sha256": sha256(path)}
                                for name in ("linker", "cc", "cxx", "ar") if (path := getattr(args, name))},
        "builds": builds,
        "dependency_graphs_match": all(builds[0][key] == builds[1][key] for key in ("dependency_tree_sha256", "built_packages")),
        "binaries_match": builds[0]["binary_sha256"] == builds[1]["binary_sha256"],
    }
    (output / "manifest.json").write_text(json.dumps(report, indent=2) + "\n")
    print(f"Dependency graphs match: {report['dependency_graphs_match']}. Binaries match: {report['binaries_match']}.")
    return 0 if report["dependency_graphs_match"] and report["binaries_match"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
