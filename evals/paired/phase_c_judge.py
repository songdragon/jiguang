"""Hidden, clean-tree judging for the two frozen C-stage tasks."""
import json
import os
from pathlib import Path
import runpy
import subprocess
import tarfile
import tempfile

from phase_a import digest

INSTANCE = "pallets__flask-5014"
IMAGE = "swebench/sweb.eval.x86_64.pallets_1776_flask-5014:latest"


def git(root, *params):
    return subprocess.check_output(
        ["/usr/bin/git","-C",str(root),*params],
        env={"PATH":"/usr/bin:/bin","HOME":str(root),"GIT_CONFIG_NOSYSTEM":"1","GIT_CONFIG_GLOBAL":"/dev/null",
             "GIT_AUTHOR_NAME":"C fixture","GIT_AUTHOR_EMAIL":"fixture@example.invalid",
             "GIT_COMMITTER_NAME":"C fixture","GIT_COMMITTER_EMAIL":"fixture@example.invalid",
             "GIT_AUTHOR_DATE":"2026-12-06T00:00:00Z","GIT_COMMITTER_DATE":"2026-12-06T00:00:00Z"},
        stderr=subprocess.STDOUT, timeout=30,
    )


def checkout(source, destination):
    destination.mkdir(parents=True)
    with tarfile.open(source) as archive:
        archive.extractall(destination, filter="data")
    git(destination,"init","-q")
    git(destination,"add","-A")
    git(destination,"-c","commit.gpgsign=false","commit","-qm","Frozen coding fixture")


def capture_patch(root, case_id):
    git(root,"add","-A")
    return git(root,"diff","--cached","--no-ext-diff","--binary","HEAD")


def setup_from(config):
    return {key:Path(value) for key,value in config["setup"].items()}


def private_grading_root(config, case, arm):
    # Nested Cargo test workspaces must not discover the evaluator checkout's manifest.
    parent = setup_from(config)["private_root"]
    return Path(tempfile.mkdtemp(prefix=f"stage-c-{case.lower()}-{arm}-", dir=parent)) / "grade"


def image_digest():
    return subprocess.check_output(
        ["docker","image","inspect","--format","{{.Id}}",IMAGE],text=True,timeout=20,
    ).strip()


def verify_frozen(config, driver):
    for name, sha in config["files_sha256"].items():
        if digest(Path(name).read_bytes()) != sha:
            raise ValueError(f"Frozen file differs: {Path(name).name}")
    if digest(driver.read_bytes()) != config["driver_sha256"] or image_digest() != config["c1_image_id"]:
        raise ValueError("Frozen candidate binary or official C1 image has changed.")
    controls = config.get("offline_approved_paths", {})
    if not (controls.get("C1", {}).get("base_fails")
            and controls.get("C1", {}).get("reference_passes")
            and controls.get("C2", {}).get("reference", {}).get("passed")
            and controls.get("C2", {}).get("baseline", {}).get("switch-a") is False):
        raise ValueError("Frozen candidate needs positive and negative offline controls.")


def validate_patch(case, repo, patch):
    if not patch.strip():
        return "empty_patch"
    applied = subprocess.run(
        ["/usr/bin/git","-C",str(repo),"apply","--index","-"],input=patch,stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,timeout=30,
    )
    if applied.returncode:
        return "does_not_apply_to_frozen_tree"
    from phase_c import permitted_path
    files=git(repo,"diff","--cached","--name-only","-z").decode().strip("\0").split("\0")
    if not all(permitted_path(case,name) and not (repo/name).is_symlink() for name in files):
        return "patch_changes_outside_frozen_scope"
    return None


def official_c1(config, root, patch):
    setup = setup_from(config)
    if image_digest() != config["c1_image_id"]:
        raise ValueError("SWE-bench image differs from the freeze manifest.")
    (root/"prediction.json").write_text(json.dumps([{
        "instance_id":INSTANCE,"model_name_or_path":"candidate","model_patch":patch.decode(),
    }]))
    env = {key: os.environ[key] for key in ("PATH", "HOME", "TMPDIR", "DOCKER_HOST",
           "DOCKER_CONTEXT", "DOCKER_CONFIG", "DOCKER_TLS_VERIFY", "DOCKER_CERT_PATH") if key in os.environ}
    env.update(HF_HUB_OFFLINE="1",DATASETS_OFFLINE="1")
    command=[str(setup["official_python"]),str(setup["official_runner"]),
             "--dataset_name",str(setup["official_dataset"]),"--predictions_path",str(root/"prediction.json"),
             "--instance_ids",INSTANCE,"--max_workers","1","--run_id","jg-c1-arm","--namespace","swebench","--timeout","180"]
    with (root/"official.log").open("wb") as stream:
        result=subprocess.run(command,cwd=root,env=env,stdout=stream,stderr=subprocess.STDOUT,timeout=270)
    report=root/"logs"/"run_evaluation"/"jg-c1-arm"/"candidate"/INSTANCE/"report.json"
    if result.returncode or not report.exists():
        return {"passed":False,"outcome":"official_harness_error","exit":result.returncode}
    grade=json.loads(report.read_bytes())[INSTANCE]
    cases=grade.get("tests_status",{})
    return {"passed":bool(grade["resolved"]),"outcome":"official_swebench",
            "fail_to_pass_success":len(cases.get("FAIL_TO_PASS",{}).get("success",[])),
            "pass_to_pass_success":len(cases.get("PASS_TO_PASS",{}).get("success",[])),
            "report_sha256":digest(report.read_bytes())}


def run_bound(root,args,label,env,timeout):
    from phase_c import sandbox
    # Candidate and grading source are both untrusted. There is no outbound access.
    setup={"private_root":root.parent,"toolchain":Path(env["PATH"].split(":")[0]).parent,
           "registry":Path(env["CARGO_HOME"]).joinpath("registry").resolve()}
    wrapper=sandbox(root,Path(args[0]).resolve(),setup)
    with (root/(label+".log")).open("wb") as stream:
        cp=subprocess.run([*wrapper,*args[1:]],cwd=root/"repo",env=env,
                          stdout=stream,stderr=subprocess.STDOUT,timeout=timeout)
    return cp.returncode


def judge_binary(root, binary, baseline, config):
    fixture = Path(__file__).with_name(".private-v1") / "jg-0226-c-judge" / "phase_c_cases.py"
    return runpy.run_path(str(fixture))["judge_binary"](root, binary, baseline, config)


def grade(case,config,root,patch):
    root.mkdir(parents=True)
    if not patch.strip():
        return {"passed":False,"outcome":"empty_patch"}
    checkout(Path(config["cases"][case]["source"]),root/"repo")
    invalid=validate_patch(case,root/"repo",patch)
    if invalid:
        return {"passed":False,"outcome":invalid}
    if case=="C1":
        return official_c1(config,root,patch)
    from phase_c import environment
    setup=setup_from(config)
    env=environment(root,setup)
    cargo=str(setup["toolchain"]/"bin"/"cargo")
    steps={"format":["fmt","--all","--","--check"],
           "clippy":["clippy","--workspace","--all-targets","--offline","--locked","--","-D","warnings"],
           "regression":["test","--workspace","--offline","--locked"],
           "build":["build","--offline","--locked","-p","jiguang-cli"]}
    result={}
    for name,args in steps.items():
        try:
            result[name]=run_bound(root,[cargo,*args],name,env,360)==0
        except subprocess.TimeoutExpired:
            result[name]=False
    if result.get("build"):
        binary=root/"target"/"debug"/"jiguang"
        result["hidden_behavior"]=judge_binary(root,binary,setup["baseline_binary"],config)
    else:
        result["hidden_behavior"]={}
    declared=result["hidden_behavior"]
    passed=all(result[name] for name in steps) and bool(declared) and all(declared.values())
    return {"passed":passed,"outcome":"isolated_rust_judge","checks":result}
