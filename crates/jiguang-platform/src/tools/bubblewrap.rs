//! Mount an allowlist only. In particular never bind the host root, user home,
//! repository, daemon state or Docker socket into a verification namespace.
use std::{
    env,
    path::{Path, PathBuf},
    process::Command,
};

pub(super) const PROGRAM: &str = "/usr/bin/bwrap";

pub(super) fn configure(
    command: &mut Command,
    input: &Path,
    output: &Path,
    private: &[&Path],
    argv: &[String],
) -> Result<(), String> {
    command.args([
        "--unshare-all",
        "--die-with-parent",
        "--new-session",
        "--cap-drop",
        "ALL",
        "--dev",
        "/dev",
        "--proc",
        "/proc",
        "--tmpfs",
        "/tmp",
    ]);
    for system in ["/usr", "/bin", "/lib", "/lib64", "/sbin"] {
        let path = Path::new(system);
        if path.is_dir() {
            bind_runtime(command, path, private)?;
        }
    }
    if let Some(home) = env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        for path in [home.join(".rustup"), home.join(".cargo/bin")] {
            if path.is_dir() {
                bind_runtime(command, &path, private)?;
            }
        }
    }
    let registry = output.join("cargo-home/registry");
    if registry.is_dir() {
        let source = registry.canonicalize().map_err(|e| e.to_string())?;
        bind_runtime(command, &source, private)?;
    }
    command
        .arg("--ro-bind")
        .arg(input)
        .arg("/candidate")
        .arg("--bind")
        .arg(output)
        .arg("/output")
        .args(["--chdir", "/candidate", "--"])
        .args(argv)
        .current_dir(input)
        .env("TMPDIR", "/output")
        .env("CARGO_HOME", "/output/cargo-home")
        .env("CARGO_TARGET_DIR", "/output/target")
        .env("CARGO_BUILD_BUILD_DIR", "/output/build")
        .env("CARGO_NET_OFFLINE", "true");
    Ok(())
}

fn bind_runtime(command: &mut Command, path: &Path, private: &[&Path]) -> Result<(), String> {
    let source = path.canonicalize().map_err(|e| e.to_string())?;
    for denied in private {
        let denied = denied.canonicalize().map_err(|e| e.to_string())?;
        if source.starts_with(&denied) || denied.starts_with(&source) {
            return Err("A Linux toolchain mount overlaps a private verification root.".into());
        }
    }
    command.arg("--ro-bind").arg(source).arg(path);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn namespace_limits_hosts_and_keeps_literal_argv() {
        let dir = tempfile::tempdir().unwrap();
        let mut cmd = Command::new(PROGRAM);
        configure(
            &mut cmd,
            dir.path(),
            dir.path(),
            &[dir.path()],
            &["/usr/bin/test".into(), "-e".into(), "space and $var".into()],
        )
        .unwrap();
        let args = cmd
            .get_args()
            .map(|s| s.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        assert!(args.iter().any(|s| s == "--unshare-all"));
        assert!(args.ends_with(&[
            "--".into(),
            "/usr/bin/test".into(),
            "-e".into(),
            "space and $var".into()
        ]));
        assert!(
            args.windows(3)
                .any(|a| a[0] == "--ro-bind" && a[2] == "/candidate")
        );
        assert_eq!(args.iter().filter(|s| s.as_str() == "--bind").count(), 1);
        assert!(!args.iter().any(|s| s == "/"));
        assert!(bind_runtime(&mut cmd, dir.path(), &[dir.path()]).is_err());
    }
}
