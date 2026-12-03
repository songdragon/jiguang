#!/usr/bin/env python3
"""Measure whether archived search regressions detect the same three behavior defects."""

import argparse
from hashlib import sha256
import json
from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.dont_write_bytecode = True
TASKS = Path(__file__).resolve().parents[2]
BENCH = TASKS / "JG-0073-blind-self-development/evidence"
DESKTOP = BENCH / "desktop-baseline"
sys.path[:0] = [str(BENCH), str(TASKS / "JG-0183-search-recovery/evidence")]
from edge_checks import WorkspaceFixture, edge_cases, verify
from grade import migration, prepare


REFERENCES = {
    "antigravity": DESKTOP / "antigravity-search/candidate.diff",
    "zcode": DESKTOP / "zcode-search/candidate.diff",
    "gpt": TASKS / "JG-0178-repair-verified-search/evidence/gpt-search/candidate.diff",
    "flash": TASKS / "JG-0186-numbered-edit-retry/evidence/flash-candidate.diff",
    "glm": TASKS / "JG-0185-regression-repair-coverage/evidence/glm-candidate.diff",
}
PROBES = {"short_spacing": "exact_short_line", "last_occurrence": "first_match",
          "long_literal_cap": "long_literal_near_cap"}
TOOLS = Path("crates/jiguang-platform/src/tools.rs")
RENDER = re.compile(r"(index \+ 1,\n[ ]+)(search_(?:line_)?preview\(line, [^\n]+\))(?=\n[ ]+\);)")


def mutate(repo, defect):
    path = repo / TOOLS
    content = path.read_text()
    if defect == "last_occurrence":
        # The first search occurrence in these patches belongs to the implementation.
        head, cutoff, rest = content.partition("\n#[cfg(test)]\nmod tests")
        assert head.count("line.find(query)") == 1
        changed = head.replace("line.find(query)", "line.rfind(query)") + cutoff + rest
    elif defect == "short_spacing":
        changed, count = RENDER.subn(r'\1if line.len() <= 512 { format!(" {}", \2) } else { \2 }', content)
        assert count == 1
    else:
        assert defect == "long_literal_cap"
        render, = RENDER.finditer(content)
        original = render.group(2)
        # Retain contiguous UTF-8 text and omission markers while exceeding the byte cap.
        faulty_preview = f'''if query.len() > 256 && line.len() > 512 {{
            let start = line.find(query).expect("matching line");
            let before = if start > 0 {{ "…" }} else {{ "" }};
            let mut end = (start + 515 - before.len() - 3).min(line.len());
            while !line.is_char_boundary(end) {{ end -= 1; }}
            let after = if end < line.len() {{ "…" }} else {{ "" }};
            format!("{{before}}{{}}{{after}}", &line[start..end])
        }} else {{ {original} }}'''
        start, end = render.span(2)
        changed = content[:start] + faulty_preview + content[end:]
    path.write_text(changed)


def evaluate(patch, out, target):
    out.mkdir()
    patch_file = out / "candidate.diff"
    patch_file.write_bytes(patch)
    results = {}
    for defect in ("original", *PROBES):
        case = out / defect
        prepare("search", case)
        workspace = case / "workspace"
        subprocess.run(["git", "apply", patch_file], cwd=workspace, check=True, timeout=30)
        if defect != "original":
            mutate(workspace, defect)
        args = ["cargo", "test", "-p", "jiguang-cli", "--test", "search_preview",
                "--locked", "--offline", "--target-dir", target]
        test = subprocess.run(args, cwd=workspace, capture_output=True, text=True, timeout=150)
        log = test.stdout + test.stderr
        (case / "regression.log").write_text(log)
        executed = bool(re.search(r"test result: (?:ok|FAILED)\.", log))
        results[defect] = {"exit_code": test.returncode, "ran_tests": executed}
        with TemporaryDirectory(prefix="probe-", dir=case) as folder:
            fixture = WorkspaceFixture(target / "debug/jiguang", Path(folder))
            selected = [row for row in edge_cases() if defect == "original" or row[0] == PROBES[defect]]
            results[defect]["behavior"] = [verify(fixture, *row) for row in selected]
    reference = results["original"]
    assert reference["ran_tests"] and all(probe["passed"] for probe in reference["behavior"])
    for defect in PROBES:
        result = results[defect]
        assert result["ran_tests"] and not result["behavior"][0]["passed"], result
        result["detected_by_regression"] = (result["exit_code"] != 0
                                             if reference["exit_code"] == 0 else None)
    return {"patch_sha256": sha256(patch).hexdigest(), "results": results}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("out", "target"):
        parser.add_argument(f"--{name}", type=lambda value: Path(value).resolve(), required=True)
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--case", type=lambda value: Path(value).resolve())
    group.add_argument("--candidate", choices=REFERENCES)
    args = parser.parse_args()
    if args.case is not None:
        _, patch = migration.paths_and_patch(args.case / "workspace")
        result = {"current": evaluate(patch.encode(), args.out, args.target)}
    else:
        refs = {args.candidate: REFERENCES[args.candidate]} if args.candidate else REFERENCES
        args.out.mkdir()
        result = {name: evaluate(path.read_bytes(), args.out / name, args.target)
                  for name, path in refs.items()}
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
