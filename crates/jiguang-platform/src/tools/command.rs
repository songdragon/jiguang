use std::{
    io,
    path::Path,
    process::{ExitStatus, Stdio},
    time::Duration,
};

use jiguang_core::ports::{CargoTestEvidence, CargoTestStatus};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;

use crate::{storage::artifacts::CAPTURE_LIMIT, workspace::command_environment};

#[derive(Default)]
pub struct Captured {
    pub bytes: Vec<u8>,
    pub truncated: bool,
    pub tail: Vec<u8>,
}

impl Captured {
    fn retain_tail(&mut self, overflow: &[u8]) {
        const TAIL_BYTES: usize = 8192;
        if !self.truncated {
            let start = self.bytes.len().saturating_sub(TAIL_BYTES);
            self.tail.extend_from_slice(&self.bytes[start..]);
            self.truncated = true;
        }
        let overflow = &overflow[overflow.len().saturating_sub(TAIL_BYTES)..];
        let discard = (self.tail.len() + overflow.len()).saturating_sub(TAIL_BYTES);
        self.tail.drain(..discard);
        self.tail.extend_from_slice(overflow);
    }
}

pub struct CommandResult {
    pub status: ExitStatus,
    pub stdout: Captured,
    pub stderr: Captured,
    cargo_tests: Option<CargoTestSummaries>,
}

pub enum CommandError {
    Start(io::Error),
    Uncertain {
        message: String,
        stdout: Captured,
        stderr: Captured,
    },
}

fn cargo_test_args(argv: &[String]) -> Option<&[String]> {
    let [program, arguments @ ..] = argv else {
        return None;
    };
    if Path::new(program).file_name()? != "cargo" {
        return None;
    }
    let args = match arguments {
        [toolchain, rest @ ..] if toolchain.starts_with('+') => rest,
        other => other,
    };
    match args {
        [test, rest @ ..] if test == "test" => Some(rest),
        _ => None,
    }
}

pub(super) fn behavior_command_error(argv: &[String], named: bool) -> Option<&'static str> {
    let Some(args) = cargo_test_args(argv) else {
        return named.then_some("A named Cargo test requires a direct cargo test command.");
    };
    let mut parts = args.splitn(2, |arg| arg == "--");
    let cargo = parts.next().unwrap_or_default();
    if cargo.iter().any(|arg| arg == "--no-run") {
        return Some(
            "The registered Cargo behavior check only compiles tests (--no-run). Register a command that executes the required tests.",
        );
    }
    parts
        .next()
        .filter(|tests| tests.iter().any(|arg| arg == "--list"))
        .map(|_| "The registered Cargo behavior check only lists tests (--list). Register a command that executes the required tests.")
}

impl CommandResult {
    pub(super) fn named_test_evidence(&self, name: &str) -> CargoTestEvidence {
        let status = self
            .cargo_tests
            .as_ref()
            .map_or(CargoTestStatus::Unknown, CargoTestSummaries::named_status);
        CargoTestEvidence {
            name: name.into(),
            status,
        }
    }

    pub(super) fn no_tests_executed(
        &self,
        argv: &[String],
        behavior: bool,
        after_write: Option<&Path>,
    ) -> bool {
        if !self.status.success() {
            return false;
        }
        let Some(summaries) = &self.cargo_tests else {
            return false;
        };
        summaries.empty_only()
            && (behavior
                || (summaries.total == 1
                    && cargo_test_args(argv)
                        .zip(after_write)
                        .is_some_and(|(args, file)| matches_regression_target(args, file))))
    }
}

fn matches_regression_target(args: &[String], file: &Path) -> bool {
    let mut args = args.iter().take_while(|arg| arg.as_str() != "--");
    let mut targets = Vec::new();
    while let Some(arg) = args.next() {
        if arg == "--test" {
            targets.push(args.next().map(String::as_str));
        } else if let Some(target) = arg.strip_prefix("--test=") {
            targets.push(Some(target));
        }
    }
    file.extension().is_some_and(|extension| extension == "rs")
        && matches!(&targets[..], [Some(target)] if file.file_stem().is_some_and(|stem| stem == *target))
}

#[derive(Default)]
struct CargoTestSummaries {
    prefix: Vec<u8>,
    total: usize,
    empty: usize,
    expected_name: Option<String>,
    named_passes: usize,
    reported_passes: Option<usize>,
    expected_rows: usize,
    expected_passed: bool,
}

impl CargoTestSummaries {
    fn observe(&mut self, chunk: &[u8]) {
        const SUMMARY_PREFIX_LIMIT: usize = 256;
        for part in chunk.split_inclusive(|byte| *byte == b'\n') {
            let keep = part.len().min(SUMMARY_PREFIX_LIMIT - self.prefix.len());
            self.prefix.extend_from_slice(&part[..keep]);
            if part.ends_with(b"\n") {
                self.finish_line();
            }
        }
    }

    fn finish_line(&mut self) {
        if let Some(name) = self.expected_name.as_deref()
            && let Some((observed, status)) = named_test_row(&self.prefix)
        {
            self.named_passes += usize::from(status == "ok");
            if observed == name {
                self.expected_rows += 1;
                self.expected_passed = status == "ok";
            }
        }
        let summary = self
            .prefix
            .strip_prefix(b"test result: ok. ")
            .or_else(|| self.prefix.strip_prefix(b"test result: FAILED. "));
        if let Some(summary) = summary {
            self.total += 1;
            self.reported_passes = reported_passes(summary);
            let empty = summary.starts_with(b"0 passed; 0 failed;")
                && summary
                    .split(|byte| *byte == b';')
                    .any(|field| field.trim_ascii() == b"0 measured");
            self.empty += usize::from(empty);
        }
        self.prefix.clear();
    }

    fn named_status(&self) -> CargoTestStatus {
        if self.total != 1 || self.reported_passes != Some(self.named_passes) {
            return CargoTestStatus::Unknown;
        }
        match (self.expected_rows, self.expected_passed) {
            (1, true) => CargoTestStatus::Passed,
            (0 | 1, _) => CargoTestStatus::NotPassed,
            _ => CargoTestStatus::Unknown,
        }
    }

    fn empty_only(&self) -> bool {
        self.total > 0 && self.total == self.empty
    }
}

fn reported_passes(summary: &[u8]) -> Option<usize> {
    let field = summary.split(|byte| *byte == b';').next()?;
    std::str::from_utf8(field.strip_suffix(b" passed")?)
        .ok()?
        .parse()
        .ok()
}

fn named_test_row(bytes: &[u8]) -> Option<(&str, &str)> {
    let line = std::str::from_utf8(bytes.trim_ascii_end()).ok()?;
    let (name, status) = line.strip_prefix("test ")?.rsplit_once(" ... ")?;
    (matches!(status, "ok" | "FAILED" | "ignored") || status.starts_with("ignored, "))
        .then_some((name, status))
}

pub async fn run(
    root: &Path,
    argv: &[String],
    required_test: Option<&str>,
    verify: bool,
    cancel: &CancellationToken,
) -> Result<CommandResult, CommandError> {
    let mut command = Command::new(&argv[0]);
    command_environment(command.as_std_mut());
    command.args(&argv[1..]).current_dir(root);
    run_prepared(command, argv, required_test, verify, cancel).await
}

pub(super) async fn run_prepared(
    command: Command,
    argv: &[String],
    required_test: Option<&str>,
    verify: bool,
    cancel: &CancellationToken,
) -> Result<CommandResult, CommandError> {
    run_bounded(command, argv, required_test, verify, cancel, CAPTURE_LIMIT).await
}

/// Machine-readable LCOV includes zero counters for every instrumented line.
/// This separate bound never changes ordinary command or transcript limits.
pub(super) async fn run_lcov(
    command: Command,
    cancel: &CancellationToken,
) -> Result<CommandResult, CommandError> {
    run_bounded(command, &[], None, true, cancel, 16 * 1024 * 1024).await
}

async fn run_bounded(
    mut command: Command,
    argv: &[String],
    required_test: Option<&str>,
    verify: bool,
    cancel: &CancellationToken,
    stdout_limit: usize,
) -> Result<CommandResult, CommandError> {
    if cancel.is_cancelled() {
        return Err(CommandError::Start(io::Error::new(
            io::ErrorKind::Interrupted,
            "Cancelled before spawn",
        )));
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(CommandError::Start)?;
    let mut stdout = Captured::default();
    let mut stderr = Captured::default();
    let mut cargo_tests = cargo_test_args(argv).map(|_| CargoTestSummaries {
        expected_name: required_test.map(str::to_owned),
        ..CargoTestSummaries::default()
    });
    let Some(group) = child.id().map(|id| id as i32) else {
        return Err(CommandError::Uncertain {
            message: "Missing child process ID.".into(),
            stdout,
            stderr,
        });
    };
    let output = child.stdout.take().expect("piped");
    let errors = child.stderr.take().expect("piped");
    let wait = async {
        let (status, (), ()) = tokio::try_join!(
            child.wait(),
            capture(output, &mut stdout, cargo_tests.as_mut(), stdout_limit),
            capture(errors, &mut stderr, None, CAPTURE_LIMIT)
        )?;
        Ok::<_, io::Error>(status)
    };
    let message = tokio::select! {
        biased;
        _ = cancel.cancelled() => "Command stopped before its result was confirmed.".into(),
        result = wait => match result {
            Ok(status) => {
                if verify && let Err(message) = confirm_verification_exit(group) {
                    return Err(CommandError::Uncertain { message, stdout, stderr });
                }
                return Ok(CommandResult { status, stdout, stderr, cargo_tests });
            }
            Err(error) => format!("Command wait or output capture failed: {error}"),
        },
    };
    signal_group(group, libc::SIGTERM);
    sleep(Duration::from_millis(150)).await;
    signal_group(group, libc::SIGKILL);
    let stopped = matches!(
        timeout(Duration::from_secs(2), child.wait()).await,
        Ok(Ok(_))
    );
    let note = if stopped {
        "Direct child reaped."
    } else {
        "Direct child termination could not be confirmed."
    };
    stdout.truncated = true;
    stderr.truncated = true;
    Err(CommandError::Uncertain {
        message: format!("{message} {note} Inspect its effects before resuming."),
        stdout,
        stderr,
    })
}

fn confirm_verification_exit(group: i32) -> Result<(), String> {
    // The direct child has been reaped. Probe its group without sending a signal.
    if unsafe { libc::kill(-group, 0) } == 0 {
        return Err("A child is still present in the verification process group. Let the check finish its child processes before returning, and inspect its effects before resuming.".into());
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::ESRCH) {
        return Ok(());
    }
    Err(format!(
        "Could not confirm exit of the verification process group: {error}. Inspect its effects before resuming."
    ))
}

fn signal_group(group: i32, signal: i32) {
    // The child was spawned as leader of its own process group.
    unsafe {
        libc::kill(-group, signal);
    }
}

async fn capture(
    mut reader: impl AsyncRead + Unpin,
    captured: &mut Captured,
    mut cargo_tests: Option<&mut CargoTestSummaries>,
    limit: usize,
) -> io::Result<()> {
    let mut buffer = [0; 8192];
    loop {
        let read = reader.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        if let Some(summary) = cargo_tests.as_deref_mut() {
            summary.observe(&buffer[..read]);
        }
        let keep = read.min(limit - captured.bytes.len());
        captured.bytes.extend_from_slice(&buffer[..keep]);
        if keep < read {
            captured.retain_tail(&buffer[keep..read]);
        }
    }
    if let Some(summary) = cargo_tests {
        summary.finish_line();
    }
    Ok(())
}

#[cfg(test)]
mod regression_tests {
    use super::*;

    const IGNORED: &str =
        "test result: ok. 0 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out";
    const FILTERED: &str =
        "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 1 filtered out";
    const PASSED: &str =
        "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out";
    const MEASURED: &str =
        "test result: ok. 0 passed; 0 failed; 0 ignored; 1 measured; 0 filtered out";

    fn argv(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| (*arg).to_owned()).collect()
    }

    #[test]
    fn empty_summaries_require_neither_test_nor_benchmark_execution() {
        for (output, empty) in [
            (format!("running 1 test\n{IGNORED}\n"), true),
            (format!("{FILTERED}\n{IGNORED}\n"), true),
            (format!("{IGNORED}\n{PASSED}\n"), false),
            (format!("{MEASURED}\n"), false),
            ("custom runner completed\n".into(), false),
        ] {
            let mut summaries = CargoTestSummaries::default();
            summaries.observe(output.as_bytes());
            assert_eq!(summaries.empty_only(), empty, "{output}");
        }
    }

    #[tokio::test]
    async fn summary_is_read_across_chunks_and_after_log_truncation() {
        let mut output = vec![b'x'; CAPTURE_LIMIT + 8192 - 6];
        output.push(b'\n');
        output.extend_from_slice(IGNORED.as_bytes());
        let mut captured = Captured::default();
        let mut summaries = CargoTestSummaries::default();
        capture(
            output.as_slice(),
            &mut captured,
            Some(&mut summaries),
            CAPTURE_LIMIT,
        )
        .await
        .unwrap();
        assert!(captured.truncated);
        assert_eq!(captured.bytes.len(), CAPTURE_LIMIT);
        assert!(captured.tail.ends_with(IGNORED.as_bytes()));
        assert!(captured.tail.len() <= 8192);
        assert!(summaries.empty_only());
    }

    #[tokio::test]
    async fn named_test_proof_requires_one_complete_suite_and_exact_identity() {
        let mut parser = CargoTestSummaries {
            expected_name: Some("input::required".into()),
            ..CargoTestSummaries::default()
        };
        let mut data = vec![b'x'; CAPTURE_LIMIT + 8192 - 6];
        data.extend_from_slice(b"\ntest input::required ... ok\n");
        data.extend_from_slice(PASSED.as_bytes());
        data.push(b'\n');

        let mut captured = Captured::default();
        capture(&data[..], &mut captured, Some(&mut parser), CAPTURE_LIMIT)
            .await
            .unwrap();
        assert!(captured.truncated);
        assert_eq!(parser.named_status(), CargoTestStatus::Passed);

        parser.observe(b"test other::required ... ok\n");
        parser.observe(format!("{PASSED}\n").as_bytes());
        assert_eq!(parser.named_status(), CargoTestStatus::Unknown);
    }

    #[test]
    fn names_and_counts_must_agree() {
        for (rows, summary, expected) in [
            (
                "test other::required ... ok\n",
                PASSED,
                CargoTestStatus::NotPassed,
            ),
            (
                "test input::required ... ok\n",
                IGNORED,
                CargoTestStatus::Unknown,
            ),
            (".\n", PASSED, CargoTestStatus::Unknown),
            (
                "test input::required ... FAILED\n",
                "test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out",
                CargoTestStatus::NotPassed,
            ),
            ("", FILTERED, CargoTestStatus::NotPassed),
        ] {
            let mut parser = CargoTestSummaries {
                expected_name: Some("input::required".into()),
                ..CargoTestSummaries::default()
            };
            parser.observe(format!("{rows}{summary}\n").as_bytes());
            assert_eq!(
                parser.named_status(),
                expected,
                "rows: {rows:?}, summary: {summary}"
            );
        }
    }

    #[test]
    fn nonexecuting_modes_apply_to_direct_cargo_invocations() {
        assert!(
            behavior_command_error(
                &argv(&["/path/to/cargo", "+stable", "test", "--no-run"]),
                false
            )
            .is_some_and(|message| message.contains("only compiles"))
        );
        assert!(
            behavior_command_error(&argv(&["cargo", "test", "--quiet", "--", "--list"]), false)
                .is_some_and(|message| message.contains("only lists"))
        );
        assert!(
            behavior_command_error(&argv(&["cargo", "test", "--", "--ignored"]), false).is_none()
        );
        assert!(behavior_command_error(&argv(&["cargo", "check"]), false).is_none());
    }

    #[test]
    fn empty_results_must_name_the_registered_rust_target() {
        let file = Path::new("tests/regression.rs");
        assert!(matches_regression_target(
            &argv(&["--test=regression"]),
            file
        ));
        assert!(!matches_regression_target(
            &argv(&["--test", "other"]),
            file
        ));
        assert!(!matches_regression_target(
            &argv(&["--", "--test", "regression"]),
            file
        ));
        assert!(!matches_regression_target(
            &argv(&["--test", "regression", "--test", "other"]),
            file
        ));
    }
}
