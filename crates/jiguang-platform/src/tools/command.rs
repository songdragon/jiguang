use std::{
    io,
    path::Path,
    process::{ExitStatus, Stdio},
    time::Duration,
};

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
}

pub struct CommandResult {
    pub status: ExitStatus,
    pub stdout: Captured,
    pub stderr: Captured,
}

pub enum CommandError {
    Start(io::Error),
    Uncertain {
        message: String,
        stdout: Captured,
        stderr: Captured,
    },
}

pub(super) fn empty_regression(argv: &[String], file: &Path, stdout: &Captured) -> bool {
    let [cargo, test, args @ ..] = argv else {
        return false;
    };
    if cargo != "cargo" || test != "test" || stdout.truncated {
        return false;
    }
    let mut args = args.iter().take_while(|arg| arg.as_str() != "--");
    let mut targets = Vec::new();
    while let Some(arg) = args.next() {
        if arg == "--test" {
            targets.push(args.next().map(String::as_str));
        } else if let Some(target) = arg.strip_prefix("--test=") {
            targets.push(Some(target));
        }
    }
    if file.extension().is_none_or(|extension| extension != "rs")
        || !matches!(&targets[..], [Some(target)] if file.file_stem().is_some_and(|stem| stem == *target))
    {
        return false;
    }
    let output = String::from_utf8_lossy(&stdout.bytes);
    let mut summaries = output
        .lines()
        .filter(|line| line.starts_with("test result: "));
    summaries
        .next()
        .is_some_and(|line| line.starts_with("test result: ok. 0 passed; 0 failed;"))
        && summaries.next().is_none()
        && output.lines().any(|line| line == "running 0 tests")
}

pub(super) fn empty_behavior_check(argv: &[String], stdout: &Captured) -> bool {
    if stdout.truncated || !matches!(argv, [cargo, test, ..] if cargo == "cargo" && test == "test")
    {
        return false;
    }
    let output = String::from_utf8_lossy(&stdout.bytes);
    let mut summaries = output
        .lines()
        .filter(|line| line.starts_with("test result: "));
    summaries.next().is_some_and(empty_summary)
        && summaries.all(empty_summary)
        && output.lines().any(|line| line == "running 0 tests")
}

fn empty_summary(line: &str) -> bool {
    line.starts_with("test result: ok. 0 passed; 0 failed;")
}

pub async fn run(
    root: &Path,
    argv: &[String],
    cancel: &CancellationToken,
) -> Result<CommandResult, CommandError> {
    if cancel.is_cancelled() {
        return Err(CommandError::Start(io::Error::new(
            io::ErrorKind::Interrupted,
            "Cancelled before spawn",
        )));
    }
    let mut command = Command::new(&argv[0]);
    command_environment(command.as_std_mut());
    command
        .args(&argv[1..])
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(CommandError::Start)?;
    let mut stdout = Captured::default();
    let mut stderr = Captured::default();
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
            capture(output, &mut stdout),
            capture(errors, &mut stderr)
        )?;
        Ok::<_, io::Error>(status)
    };
    let message = tokio::select! {
        biased;
        _ = cancel.cancelled() => "Command stopped before its result was confirmed.".into(),
        result = wait => match result {
            Ok(status) => return Ok(CommandResult { status, stdout, stderr }),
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

fn signal_group(group: i32, signal: i32) {
    // The child was spawned as leader of its own process group.
    unsafe {
        libc::kill(-group, signal);
    }
}

async fn capture(mut reader: impl AsyncRead + Unpin, captured: &mut Captured) -> io::Result<()> {
    let mut buffer = [0; 8192];
    loop {
        let read = reader.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        let keep = read.min(CAPTURE_LIMIT - captured.bytes.len());
        captured.truncated |= keep < read;
        captured.bytes.extend_from_slice(&buffer[..keep]);
    }
    Ok(())
}

#[cfg(test)]
mod regression_tests {
    use super::*;

    #[test]
    fn behavior_check_rejects_cargo_success_when_no_tests_executed() {
        let args = ["cargo".into(), "test".into(), "missing_filter".into()];
        let empty = "running 0 tests\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 1 filtered out\n";
        let output = |bytes: String| Captured {
            bytes: bytes.into_bytes(),
            truncated: false,
        };
        assert!(empty_behavior_check(&args, &output(empty.repeat(2))));
        assert!(!empty_behavior_check(
            &args,
            &output(format!("{empty}test result: ok. 1 passed; 0 failed;\n"))
        ));
        assert!(!empty_behavior_check(&args, &output("completed\n".into())));
    }

    #[test]
    fn empty_results_must_name_the_registered_rust_target() {
        let result = Captured {
            bytes: b"running 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n".to_vec(),
            truncated: false,
        };
        let file = Path::new("tests/regression.rs");
        let argv = |args: &[&str]| args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
        assert!(empty_regression(
            &argv(&["cargo", "test", "--test=regression"]),
            file,
            &result
        ));
        assert!(!empty_regression(
            &argv(&["cargo", "test", "--test", "other"]),
            file,
            &result
        ));
        assert!(!empty_regression(
            &argv(&["cargo", "test", "--", "--test", "regression"]),
            file,
            &result
        ));
        assert!(!empty_regression(
            &argv(&["cargo", "test", "--test", "regression", "--test", "other"]),
            file,
            &result
        ));
    }
}
