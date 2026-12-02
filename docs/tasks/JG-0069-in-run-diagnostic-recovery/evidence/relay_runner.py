#!/usr/bin/env python3
"""Build an isolated evaluator binary whose official bindings use a local relay."""
import argparse
import shutil
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]
TRANSPORT = Path("crates/jiguang-platform/src/providers/protocol.rs")
NEEDLE = '    let url = Url::parse(endpoint).map_err(|error| format!("{protocol} endpoint: {error}"))?;'
SHIM = '''
    let redirected = std::env::var("JIGUANG_EVAL_RELAY_PORT")
        .ok()
        .and_then(|value| value.parse::<u16>().ok())
        .map(|port| format!("http://127.0.0.1:{port}/model"));
    let endpoint = redirected.as_deref().unwrap_or(endpoint);
'''


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--revision", help="Git revision, default is the current build inputs")
    args = parser.parse_args()
    case = args.out.resolve()
    case.mkdir()
    source = case / "source"
    if args.revision:
        subprocess.run(["git", "clone", "--quiet", "--shared", "--no-checkout", ROOT, source],
                       check=True)
        subprocess.run(["git", "checkout", "--quiet", "--detach", args.revision],
                       cwd=source, check=True)
    else:
        source.mkdir()
        for name in ("Cargo.toml", "Cargo.lock"):
            shutil.copyfile(ROOT / name, source / name)
        shutil.copytree(ROOT / "crates", source / "crates")
    transport = source / TRANSPORT
    original = transport.read_text()
    assert original.count(NEEDLE) == 1
    transport.write_text(original.replace(NEEDLE, SHIM + NEEDLE))
    target = case / "target"
    subprocess.run(["cargo", "build", "--offline", "--locked", "-p", "jiguang-cli",
                    "--target-dir", target], cwd=source, check=True)
    shutil.copy2(target / "debug" / "jiguang", case / "jiguang")


if __name__ == "__main__":
    main()
