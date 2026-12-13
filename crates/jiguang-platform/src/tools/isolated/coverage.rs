//! An opt-in, single-test observation. Never creates a VerificationEvidence.
//! Cargo, the test and the LLVM readers all operate inside the existing sandbox.
use super::{IsolatedCheck, Path, PathBuf, Snapshot, WorkControl, Workspace};
use crate::tools::{
    command::{self, CommandError, CommandResult},
    validate_argv,
};
use jiguang_core::task::AcceptanceCriterion;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
};
use tokio::process::Command;

#[derive(Debug)]
pub struct CoverageRun {
    pub passed: bool,
    pub host: String,
    /// A failing test alone cannot attribute the failure to a new assertion.
    pub panic_location: Option<(String, usize)>,
    pub lines: BTreeMap<String, BTreeSet<usize>>,
}

/// A span selected by the project syntax walker, relative to the original input.
pub struct ConditionEdit<'a> {
    pub path: &'a str,
    pub digest: &'a str,
    pub start: usize,
    pub before: &'a str,
    pub after: &'a str,
}

impl ConditionEdit<'_> {
    fn validate(&self, source: &str) -> Result<std::ops::Range<usize>, String> {
        if !self.path.ends_with(".rs") || self.before.is_empty() || self.before == self.after {
            return Err("Expected one Rust predicate change.".into());
        }
        let end = self
            .start
            .checked_add(self.before.len())
            .ok_or("Invalid change span.")?;
        if crate::storage::artifacts::sha256(source.as_bytes()) != self.digest
            || source.get(self.start..end) != Some(self.before)
        {
            return Err("Mutation precondition does not match isolated source.".into());
        }
        Ok(self.start..end)
    }

    /// Publish only an insertion before a test's closing brace. The project
    /// layer owns the test binding, explicit opt-in and the three controls.
    pub fn publish_assertion(&self, ws: &Workspace, id: &str) -> Result<Option<PathBuf>, String> {
        if self.before != "}" || !self.after.ends_with('}') {
            return Err("Expected a test insertion.".into());
        }
        let mut source = ws.project_text(Path::new(self.path))?;
        source.replace_range(self.validate(&source)?, self.after);
        let change = jiguang_core::ports::FileChange {
            path: self.path.into(),
            before: Some(self.digest.into()),
            after: crate::storage::artifacts::sha256(source.as_bytes()),
            preserve_displaced: true,
        };
        crate::tools::files::write(&ws.root, &ws.recovery_dir(), &change, source.as_bytes(), id)
            .map_err(|e| e.output)
    }

    #[cfg(test)]
    fn apply(&self, input: &Path) -> Result<(), String> {
        apply_edits(input, &[self])
    }
}

// Check both spans against the original bytes even for inline unit tests.
// No command runs until every edit in this disposable copy has succeeded.
fn apply_edits(input: &Path, edits: &[&ConditionEdit<'_>]) -> Result<(), String> {
    let mut by_path = BTreeMap::<_, Vec<_>>::new();
    for &edit in edits {
        by_path.entry(edit.path).or_default().push(edit);
    }
    for (path, mut changes) in by_path {
        let (bytes, _) =
            crate::tools::files::read(input, Path::new(path)).map_err(|e| e.to_string())?;
        let mut source = String::from_utf8(bytes).map_err(|e| e.to_string())?;
        changes.sort_by_key(|e| std::cmp::Reverse(e.start));
        let mut end = source.len();
        for edit in &changes {
            if edit.validate(&source)?.end > end {
                return Err("Overlapping test and predicate spans.".into());
            }
            end = edit.start;
        }
        for edit in changes {
            source.replace_range(edit.start..edit.start + edit.before.len(), edit.after);
        }
        fs::write(input.join(path), source).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// The project layer checks the exact package, target and selector against its
/// index. Reject broad or non-Cargo checks here too, before spawning anything.
pub async fn measure_test(
    ws: &Workspace,
    expected: &Snapshot,
    criterion: &AcceptanceCriterion,
    edits: &[&ConditionEdit<'_>],
    work: &WorkControl,
) -> Result<CoverageRun, String> {
    let argv = &criterion.argv;
    let name = criterion
        .cargo_test_name()
        .ok_or("Coverage requires a named Cargo test.")?;
    validate_argv(argv).map_err(|e| e.output)?;
    if !criterion.requires_isolation()
        || !argv.starts_with(&["cargo".into(), "test".into()])
        || !argv.ends_with(&[name.into(), "--".into(), "--exact".into()])
    {
        return Err("Coverage requires one isolated, exact Cargo test.".into());
    }
    let sandbox = IsolatedCheck::prepare(ws, Some(expected), work).await?;
    apply_edits(&sandbox.input, edits)?;
    let session = Session {
        sandbox: &sandbox,
        ws,
        work,
    };
    let llvm = session.toolchain().await?;
    let mut test = sandbox.command(ws, argv, None)?;
    // Build scripts must not contribute profiles. Only Cargo's test runner
    // sets the per-process path. A subprocess that also writes data is ambiguous.
    test.env("CARGO_ENCODED_RUSTFLAGS", "-Cinstrument-coverage")
        .env("LLVM_PROFILE_FILE", "/dev/null")
        .env(
            llvm.runner(),
            "/usr/bin/env LLVM_PROFILE_FILE=%t/jg-test-%p.profraw",
        );
    let output = session.run(test, false).await?;
    let passed = exact_result(&output, name)?;
    let binary = test_binary(&output.stderr.bytes, &session.output()?)?;
    let lines = session.export(&llvm, &binary).await?;
    Ok(CoverageRun {
        passed,
        host: llvm.host,
        panic_location: panic_location(&output.stdout.bytes),
        lines,
    })
}

struct Session<'a> {
    sandbox: &'a IsolatedCheck,
    ws: &'a Workspace,
    work: &'a WorkControl,
}
struct Toolchain {
    host: String,
    bin: PathBuf,
}
impl Toolchain {
    fn runner(&self) -> String {
        format!(
            "CARGO_TARGET_{}_RUNNER",
            self.host.replace('-', "_").to_ascii_uppercase()
        )
    }
    fn tool(&self, name: &str) -> Result<String, String> {
        let path = self.bin.join(name);
        if !path.is_file() {
            return Err(format!(
                "Missing {name}. Install the matching Rust llvm-tools-preview component."
            ));
        }
        text(&path)
    }
}

impl Session<'_> {
    fn output(&self) -> Result<PathBuf, String> {
        if cfg!(target_os = "linux") {
            Ok("/output".into())
        } else {
            self.sandbox
                .output
                .canonicalize()
                .map_err(|e| e.to_string())
        }
    }

    async fn run(&self, child: Command, lcov: bool) -> Result<CommandResult, String> {
        self.work.check()?;
        let result = if lcov {
            command::run_lcov(child, &self.work.cancel).await
        } else {
            command::run_prepared(child, &[], None, true, &self.work.cancel).await
        }
        .map_err(|e| match e {
            CommandError::Start(e) => e.to_string(),
            CommandError::Uncertain { message, .. } => message,
        })?;
        if result.stdout.truncated || result.stderr.truncated {
            return Err(
                "Coverage output exceeded the capture limit. Discarding partial data.".into(),
            );
        }
        self.work.check()?;
        Ok(result)
    }

    async fn read(&self, argv: &[String]) -> Result<String, String> {
        let child = self.sandbox.command(self.ws, argv, None)?;
        let result = self
            .run(child, argv.get(1).is_some_and(|arg| arg == "export"))
            .await?;
        if !result.status.success() {
            return Err(failure(&result));
        }
        String::from_utf8(result.stdout.bytes).map_err(|e| e.to_string())
    }

    async fn toolchain(&self) -> Result<Toolchain, String> {
        let root = self
            .read(&["rustc".into(), "--print".into(), "target-libdir".into()])
            .await?;
        let parent = Path::new(root.trim())
            .parent()
            .filter(|p| p.is_absolute())
            .ok_or("No Rust target library directory.")?;
        let host = parent
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("Missing Rust host.")?
            .to_owned();
        let llvm = Toolchain {
            host,
            bin: parent.join("bin"),
        };
        // A missing reader should not cost a full test build.
        llvm.tool("llvm-profdata")?;
        llvm.tool("llvm-cov")?;
        Ok(llvm)
    }

    async fn export(
        &self,
        llvm: &Toolchain,
        binary: &str,
    ) -> Result<BTreeMap<String, BTreeSet<usize>>, String> {
        let root = if cfg!(target_os = "linux") {
            PathBuf::from("/candidate")
        } else {
            self.sandbox
                .input
                .canonicalize()
                .map_err(|e| e.to_string())?
        };
        let out = self.output()?;
        let raw = single_profile(&self.sandbox.output)?;
        let merged = text(&out.join("test.profdata"))?;
        self.read(&[
            llvm.tool("llvm-profdata")?,
            "merge".into(),
            "-sparse".into(),
            text(&out.join(raw))?,
            "-o".into(),
            merged.clone(),
        ])
        .await?;
        let lcov = self
            .read(&[
                llvm.tool("llvm-cov")?,
                "export".into(),
                binary.into(),
                format!("-instr-profile={merged}"),
                "-format=lcov".into(),
                "-skip-functions".into(),
                "-skip-branches".into(),
                "--sources".into(),
                text(&root)?,
            ])
            .await?;
        parse_lcov(&lcov, &root)
    }
}

fn text(path: &Path) -> Result<String, String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| "Coverage requires UTF-8 paths.".into())
}

fn failure(result: &CommandResult) -> String {
    let bytes = &result.stderr.bytes;
    format!(
        "Coverage command {}. {}",
        result.status,
        String::from_utf8_lossy(&bytes[bytes.len().saturating_sub(1024)..])
    )
}

// Do not turn a green suite, ignored test or a zero-test summary into attribution.
fn exact_result(result: &CommandResult, name: &str) -> Result<bool, String> {
    let stdout = String::from_utf8_lossy(&result.stdout.bytes);
    single_result(&stdout, result.status.success(), name).ok_or_else(|| {
        format!(
            "No unambiguous single-test result for {name}. {}",
            failure(result)
        )
    })
}

fn panic_location(stdout: &[u8]) -> Option<(String, usize)> {
    let text = String::from_utf8_lossy(stdout);
    let mut locations = text
        .lines()
        .filter_map(|s| s.split_once(" panicked at ").map(|(_, loc)| loc));
    let line = locations.next()?.strip_suffix(':')?;
    let (path, col) = line.rsplit_once(':')?;
    col.parse::<usize>().ok()?;
    let (file, line) = path.rsplit_once(':')?;
    locations
        .next()
        .is_none()
        .then_some((file.to_owned(), line.parse().ok()?))
}

fn single_result(stdout: &str, success: bool, name: &str) -> Option<bool> {
    let rows: Vec<_> = stdout.lines().filter(|s| s.starts_with("test ")).collect();
    let [row, summary] = rows.as_slice() else {
        return None;
    };
    match success {
        true if **row == format!("test {name} ... ok")
            && summary
                .starts_with("test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured;") =>
        {
            Some(true)
        }
        false
            if **row == format!("test {name} ... FAILED")
                && summary.starts_with(
                    "test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured;",
                ) =>
        {
            Some(false)
        }
        _ => None,
    }
}

fn single_profile(dir: &Path) -> Result<String, String> {
    let mut found = None;
    for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = text(Path::new(&entry.file_name()))?;
        let Some(pid) = name
            .strip_prefix("jg-test-")
            .and_then(|v| v.strip_suffix(".profraw"))
        else {
            continue;
        };
        if pid.parse::<u32>().is_err()
            || !entry.file_type().map_err(|e| e.to_string())?.is_file()
            || found.is_some()
        {
            return Err("Ambiguous test profiles. Cannot attribute subprocess data.".into());
        }
        found = Some(name);
    }
    found.ok_or_else(|| "No test profile was produced.".into())
}

fn test_binary(stderr: &[u8], out: &Path) -> Result<String, String> {
    let log = String::from_utf8_lossy(stderr);
    let mut running = log
        .lines()
        .filter_map(|s| s.trim_start().strip_prefix("Running "));
    let line = running.next().ok_or("Missing Cargo test executable.")?;
    let (_, binary) = line
        .strip_suffix(')')
        .and_then(|s| s.rsplit_once(" ("))
        .ok_or("Unknown Cargo test executable.")?;
    if running.next().is_some()
        || !["target/debug/deps", "build/debug/deps"]
            .iter()
            .any(|sub| Path::new(binary).parent() == Some(&out.join(sub)))
    {
        return Err("Expected one test executable from the isolated target directory.".into());
    }
    Ok(binary.into())
}

fn parse_lcov(data: &str, root: &Path) -> Result<BTreeMap<String, BTreeSet<usize>>, String> {
    let mut hit = BTreeMap::<String, BTreeSet<usize>>::new();
    let mut file = None;
    for line in data.lines() {
        if let Some(path) = line.strip_prefix("SF:") {
            file = Path::new(path)
                .strip_prefix(root)
                .ok()
                .filter(|p| {
                    p.components()
                        .all(|c| matches!(c, std::path::Component::Normal(_)))
                })
                .and_then(|p| p.to_str())
                .filter(|p| p.ends_with(".rs"));
        } else if line == "end_of_record" {
            file = None;
        } else if let (Some(path), Some(counts)) = (file, line.strip_prefix("DA:")) {
            let (line, count) = counts.split_once(',').ok_or("Invalid LCOV line.")?;
            let number = line
                .parse::<usize>()
                .map_err(|_| "Invalid LCOV line number.")?;
            if count.parse::<u64>().map_err(|_| "Invalid LCOV counter.")? > 0 {
                hit.entry(path.to_owned()).or_default().insert(number);
            }
        }
    }
    if file.is_some() || hit.is_empty() {
        return Err("Incomplete coverage or no workspace lines.".into());
    }
    Ok(hit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_requires_regular_source_exact_bytes_and_a_matching_digest() {
        let temp = tempfile::tempdir().unwrap();
        let candidate = temp.path().join("sample.rs");
        let initial = "fn test() { let _ = 1 >= 0; }";
        fs::write(&candidate, initial).unwrap();
        let digest = crate::storage::artifacts::sha256(initial.as_bytes());
        let mut edit = ConditionEdit {
            path: "sample.rs",
            start: initial.find(">=").unwrap(),
            digest: &digest,
            before: ">=",
            after: ">",
        };
        let root = temp.path();
        edit.path = "../sample.rs";
        assert!(edit.apply(root).is_err());
        std::os::unix::fs::symlink(&candidate, root.join("link.rs")).unwrap();
        edit.path = "link.rs";
        assert!(edit.apply(root).is_err());
        edit.path = "sample.rs";
        edit.start += 1;
        assert!(edit.apply(root).is_err());
        edit.start -= 1;
        assert_eq!(fs::read_to_string(&candidate).unwrap(), initial);
        edit.apply(root).unwrap();
        assert_eq!(
            fs::read_to_string(&candidate).unwrap(),
            initial.replace(">=", ">")
        );
        assert!(edit.apply(root).is_err());
    }

    #[test]
    fn inline_edits_use_original_offsets_and_reject_overlap_before_writing() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("unit.rs");
        let source = "fn check() {} fn bound(n:i32)->bool { n>=1 }";
        fs::write(&path, source).unwrap();
        let digest = crate::storage::artifacts::sha256(source.as_bytes());
        let test = ConditionEdit {
            path: "unit.rs",
            start: source.find('}').unwrap(),
            before: "}",
            after: "assert!(bound(1));}",
            digest: &digest,
        };
        let mutation = ConditionEdit {
            start: source.find(">=").unwrap(),
            before: ">=",
            after: ">",
            ..test
        };
        assert!(apply_edits(temp.path(), &[&mutation, &mutation]).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), source);
        apply_edits(temp.path(), &[&test, &mutation]).unwrap();
        assert_eq!(
            fs::read_to_string(path).unwrap(),
            "fn check() {assert!(bound(1));} fn bound(n:i32)->bool { n>1 }"
        );
    }

    #[test]
    fn failure_location_requires_one_parseable_panic() {
        let output = b"thread 'test' panicked at src/lib.rs:23:8:\nfailed";
        assert_eq!(panic_location(output), Some(("src/lib.rs".into(), 23)));
        assert_eq!(panic_location(b"test name ... FAILED"), None);
        assert_eq!(
            panic_location(&[output.as_slice(), b"\n", output].concat()),
            None
        );
    }

    #[test]
    fn only_positive_candidate_rust_lines_survive_and_truncation_is_fatal() {
        let root = Path::new("/candidate");
        let data = "SF:/candidate/src/lib.rs\nDA:2,0\nDA:4,3\nend_of_record\nSF:/candidate-other/src/lib.rs\nDA:3,1\nend_of_record\nSF:/candidate/../private.rs\nDA:2,3\nend_of_record\n";
        let hits = parse_lcov(data, root).unwrap();
        assert_eq!(
            hits,
            BTreeMap::from([("src/lib.rs".to_string(), BTreeSet::from([4]))])
        );
        for invalid in ["DA:4,1", "DA:4,0\nend_of_record", "DA:3,?\nend_of_record"] {
            assert!(parse_lcov(&format!("SF:/candidate/src/lib.rs\n{invalid}"), root).is_err());
        }
    }

    #[test]
    fn test_results_require_one_exact_row_and_matching_summary() {
        let ok = "test api::limit ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1 filtered out";
        let fail = "test api::limit ... FAILED\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 1 filtered out";
        assert_eq!(single_result(ok, true, "api::limit"), Some(true));
        assert_eq!(single_result(fail, false, "api::limit"), Some(false));
        for other in [
            ok.replace("1 passed", "0 passed"),
            ok.replace("0 ignored", "1 ignored"),
            format!("test other ... ok\n{ok}"),
            ok.replace("api::limit", "other"),
        ] {
            assert_eq!(single_result(&other, true, "api::limit"), None);
        }
        assert_eq!(single_result(ok, false, "api::limit"), None);
    }

    #[test]
    fn reject_foreign_or_multiple_binaries_and_ambiguous_profiles() {
        let out = Path::new("/output");
        let one = "Running tests/api.rs (/output/build/debug/deps/api-123)";
        assert_eq!(
            test_binary(one.as_bytes(), out).unwrap(),
            "/output/build/debug/deps/api-123"
        );
        assert!(test_binary(format!("{one}\n{one}").as_bytes(), out).is_err());
        assert!(test_binary(one.replace("output", "other").as_bytes(), out).is_err());
        let dir = tempfile::tempdir().unwrap();
        assert!(single_profile(dir.path()).is_err());
        let path = dir.path().join("jg-test-1.profraw");
        std::os::unix::fs::symlink("/dev/null", &path).unwrap();
        assert!(single_profile(dir.path()).is_err());
        fs::remove_file(&path).unwrap();
        fs::write(path, "profile").unwrap();
        assert_eq!(single_profile(dir.path()).unwrap(), "jg-test-1.profraw");
        fs::write(dir.path().join("jg-test-2.profraw"), "other").unwrap();
        assert!(single_profile(dir.path()).is_err());
    }
}
