use std::{
    env,
    ffi::OsString,
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
};

use jiguang_core::ports::{Snapshot, WorkControl};
use tempfile::TempDir;
use tokio::process::Command;

use crate::workspace::{Workspace, command_environment};

#[path = "bubblewrap.rs"]
mod bubblewrap;
pub(super) mod coverage;

const SANDBOX: &str = "/usr/bin/sandbox-exec";
const PROFILE_HEADER: &str = "(version 1)\n(allow default)\n";
const PROFILE: &str = r#"
(deny network*)
(deny file-read-data (subpath (param "JG_VERIFY_SOURCE")) (subpath (param "JG_VERIFY_STATE")))
(allow file-read-data (subpath (param "JG_VERIFY_INPUT")) (subpath (param "JG_VERIFY_OUTPUT")))
(deny file-write*)
(allow file-write* (subpath (param "JG_VERIFY_OUTPUT")) (literal "/dev/null"))
"#;

/// Extra read boundaries supplied by a trusted caller of isolated verification.
/// The isolated candidate input and temporary output remain governed by PROFILE.
pub struct IsolatedReadScope<'a> {
    pub private_roots: &'a [PathBuf],
    pub readable_roots: &'a [PathBuf],
}

impl IsolatedReadScope<'_> {
    fn append_profile(&self, profile: &mut String, command: &mut Command) {
        let groups = [("deny", self.private_roots), ("allow", self.readable_roots)];
        for (action, roots) in groups {
            for (index, path) in roots.iter().enumerate() {
                let name = format!("JG_VERIFY_READ_{action}_{index}");
                let mut parameter = OsString::from(format!("{name}="));
                parameter.push(path);
                command.arg("-D").arg(parameter);
                profile.push_str(&format!(
                    "({action} file-read-data (subpath (param \"{name}\")))\n"
                ));
            }
        }
    }
}

pub(super) struct IsolatedCheck {
    _directory: TempDir,
    input: PathBuf,
    output: PathBuf,
    pub(super) snapshot: Snapshot,
}

impl IsolatedCheck {
    pub(super) async fn prepare(
        workspace: &Workspace,
        expected: Option<&Snapshot>,
        work: &WorkControl,
    ) -> Result<Self, String> {
        if !(cfg!(target_os = "macos") && Path::new(SANDBOX).is_file()
            || cfg!(target_os = "linux") && Path::new(bubblewrap::PROGRAM).is_file())
        {
            return Err("This host cannot provide isolated verification. Requires macOS sandbox-exec or Linux /usr/bin/bwrap.".into());
        }
        let workspace = workspace.clone();
        let work = work.clone();
        let input = tokio::task::spawn_blocking(move || Self::capture(&workspace, &work))
            .await
            .map_err(|error| format!("Isolated verification worker: {error}"))??;
        if expected.is_some_and(|snapshot| snapshot != &input.snapshot) {
            return Err("Verification input differs from the broker request snapshot.".into());
        }
        Ok(input)
    }

    fn capture(workspace: &Workspace, work: &WorkControl) -> Result<Self, String> {
        work.check()?;
        let directory = tempfile::Builder::new()
            .prefix("verify-")
            .tempdir_in(&workspace.state)
            .map_err(|error| format!("Isolated verification directory: {error}"))?;
        let input = directory.path().join("input");
        let output = directory.path().join("output");
        for path in [&input, &output] {
            fs::create_dir(path)
                .map_err(|error| format!("Isolated verification directory: {error}"))?;
        }
        let cargo_home = output.join("cargo-home");
        prepare_cargo_home(&cargo_home)
            .map_err(|error| format!("Isolated verification Cargo directory: {error}"))?;
        let snapshot = workspace.scan_snapshot(Some(&input), work)?;
        Ok(Self {
            _directory: directory,
            input,
            output,
            snapshot,
        })
    }

    pub(super) fn command(
        &self,
        workspace: &Workspace,
        argv: &[String],
        read_scope: Option<&IsolatedReadScope<'_>>,
    ) -> Result<Command, String> {
        if cfg!(target_os = "linux") {
            let mut command = Command::new(bubblewrap::PROGRAM);
            command_environment(command.as_std_mut());
            let mut private = vec![workspace.root.as_path(), workspace.state.as_path()];
            if let Some(scope) = read_scope {
                if !scope.readable_roots.is_empty() {
                    return Err(
                        "Additional read grants are unsupported in the Linux verifier.".into(),
                    );
                }
                private.extend(scope.private_roots.iter().map(PathBuf::as_path));
            }
            bubblewrap::configure(
                command.as_std_mut(),
                &self.input,
                &self.output,
                &private,
                argv,
            )?;
            return Ok(command);
        }
        let mut command = Command::new(SANDBOX);
        command_environment(command.as_std_mut());
        let mut profile = PROFILE_HEADER.to_owned();
        if let Some(scope) = read_scope {
            scope.append_profile(&mut profile, &mut command);
        }
        profile.push_str(PROFILE);
        command.arg("-p").arg(profile);
        for (key, path) in [
            ("JG_VERIFY_SOURCE=", &workspace.root),
            ("JG_VERIFY_STATE=", &workspace.state),
            ("JG_VERIFY_INPUT=", &self.input),
            ("JG_VERIFY_OUTPUT=", &self.output),
        ] {
            let mut parameter = OsString::from(key);
            parameter.push(path);
            command.arg("-D").arg(parameter);
        }
        command
            .arg("--")
            .args(argv)
            .current_dir(&self.input)
            .env("TMPDIR", &self.output)
            .env("CARGO_HOME", self.output.join("cargo-home"))
            .env("CARGO_TARGET_DIR", self.output.join("target"))
            .env("CARGO_BUILD_BUILD_DIR", self.output.join("build"))
            .env("CARGO_NET_OFFLINE", "true");
        Ok(command)
    }
}

fn prepare_cargo_home(destination: &Path) -> std::io::Result<()> {
    fs::create_dir(destination)?;
    let source = env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".cargo")));
    if let Some(registry) = source
        .map(|home| home.join("registry"))
        .filter(|path| path.is_dir())
    {
        // Keep locks and build artifacts in the private output. The sandbox denies writes to the linked cache.
        symlink(registry.canonicalize()?, destination.join("registry"))?;
    }
    Ok(())
}
