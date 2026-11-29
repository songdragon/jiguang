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
