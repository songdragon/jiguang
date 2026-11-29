use std::{collections::HashSet, path::Path};

use jiguang_core::{
    ports::{
        Effect, FileChange, Snapshot, ToolCall, ToolExecutor, ToolIntent, ToolResult, ToolStatus,
    },
    task::Task,
};
use tokio_util::sync::CancellationToken;

use crate::{
    storage::artifacts::{ArtifactStore, CAPTURE_LIMIT, sha256},
    workspace::Workspace,
};

pub mod command;
pub mod files;

pub struct WorkspaceTools<'a> {
    pub workspace: &'a Workspace,
    pub artifacts: &'a ArtifactStore,
    pub task: &'a Task,
    pub grants: &'a [Vec<String>],
}

impl ToolExecutor for WorkspaceTools<'_> {
    fn project_instructions(&self) -> Result<Option<String>, String> {
        let path = Path::new("AGENTS.md");
        if self.workspace.ignored(path)? {
            return Ok(None);
        }
        let bytes = match files::read(&self.workspace.root, path) {
            Ok((bytes, _)) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(format!("Read AGENTS.md: {error}")),
        };
        let text = String::from_utf8(bytes).map_err(|_| "AGENTS.md must be UTF-8.")?;
        Ok(Some(text))
    }

    fn changes(&mut self) -> Result<Option<jiguang_core::ports::Artifact>, String> {
        let (diff, truncated) = self.workspace.changes()?;
        self.artifacts.save(&diff, truncated).map(Some)
    }

    fn snapshot(&mut self) -> Result<Snapshot, String> {
        self.workspace.snapshot()
    }

    fn prepare(&mut self, call: &ToolCall) -> Result<Effect, ToolResult> {
        match call {
            ToolCall::WriteFile { .. } | ToolCall::ApplyPatch { .. } => Ok(Effect::Files(
                self.edits(call)?
                    .into_iter()
                    .map(|(change, _)| change)
                    .collect(),
            )),
            ToolCall::RunCommand { argv } => {
                validate_argv(argv)?;
                if !self.task.allowed_commands.contains(argv) && !self.grants.contains(argv) {
                    return Err(ToolResult::new(
                        ToolStatus::NeedsApproval,
                        format!(
                            "Command approval required. Use resume --allow-command with this exact JSON argv: {}",
                            serde_json::to_string(argv).unwrap_or_default(),
                        ),
                    ));
                }
                Ok(Effect::Command)
            }
            ToolCall::Verify { criterion_id } => {
                self.criterion(criterion_id)?;
                Ok(Effect::Command)
            }
            _ => Ok(Effect::ReadOnly),
        }
    }

    async fn execute(&mut self, intent: &ToolIntent, cancel: &CancellationToken) -> ToolResult {
        if cancel.is_cancelled() {
            return error("Tool cancelled before execution.");
        }
        self.execute_call(intent, cancel)
            .await
            .unwrap_or_else(|result| result)
    }

    fn reconcile(&mut self, intent: &ToolIntent) -> ToolResult {
        match &intent.effect {
            Effect::ReadOnly => error("Read-only tool was interrupted."),
            Effect::Command => ToolResult::new(
                ToolStatus::Uncertain,
                "An interrupted command may have side effects. Inspect it and resume with --acknowledge-uncertain.",
            ),
            Effect::Files(changes) => {
                let mut before = Vec::new();
                let mut after = Vec::new();
                let mut unknown = Vec::new();
                for change in changes {
                    let path = Path::new(&change.path);
                    let observed =
                        files::discard_staging(&self.workspace.root, path, &intent.execution_id)
                            .and_then(|()| files::current(&self.workspace.root, path));
                    match observed {
                        Ok(current) if current.as_deref() == Some(change.after.as_str()) => {
                            after.push(change.path.as_str())
                        }
                        Ok(current) if current == change.before => {
                            before.push(change.path.as_str())
                        }
                        _ => unknown.push(change.path.as_str()),
                    }
                }
                if !unknown.is_empty() {
                    ToolResult::new(
                        ToolStatus::Uncertain,
                        format!(
                            "Files differ from both recorded states: {unknown:?}. Applied: {after:?}. Unapplied: {before:?}. Inspect and resume with --acknowledge-uncertain.",
                        ),
                    )
                } else if before.is_empty() {
                    ok(format!("Recovered recorded changes to {after:?}."))
                } else {
                    error(format!(
                        "Interrupted edit reconciled. Applied: {after:?}. Unapplied: {before:?}."
                    ))
                }
            }
        }
    }
}

type Edit = (FileChange, Vec<u8>);

impl WorkspaceTools<'_> {
    fn check_scope(&self, path: &Path) -> Result<(), ToolResult> {
        files::validate_path(path).map_err(|error| files::tool_io(path, error))?;
        if self.workspace.ignored(path).map_err(error)? {
            return Err(error(format!("{} is ignored by Git.", path.display())));
        }
        Ok(())
    }

    fn criterion(&self, id: &str) -> Result<&[String], ToolResult> {
        let criterion = self
            .task
            .acceptance_criteria
            .iter()
            .find(|check| check.id == id)
            .ok_or_else(|| error(format!("Unknown acceptance criterion: {id}.")))?;
        validate_argv(&criterion.argv)?;
        Ok(&criterion.argv)
    }

    fn edits(&self, call: &ToolCall) -> Result<Vec<Edit>, ToolResult> {
        let root = &self.workspace.root;
        let edits = match call {
            ToolCall::WriteFile {
                path,
                contents,
                expected_sha256,
            } => {
                self.check_scope(Path::new(path))?;
                let current = files::current(root, Path::new(path))
                    .map_err(|error| files::tool_io(Path::new(path), error))?;
                if current != *expected_sha256 {
                    return Err(files::conflict(
                        Path::new(path),
                        "file differs from expected_sha256",
                    ));
                }
                vec![(
                    file_change(path, current, contents.as_bytes()),
                    contents.as_bytes().to_vec(),
                )]
            }
            ToolCall::ApplyPatch { edits } => {
                if edits.is_empty() || edits.len() > 32 {
                    return Err(error("Supply between 1 and 32 edits."));
                }
                let mut seen = HashSet::new();
                let mut pending: Vec<Edit> = Vec::new();
                for edit in edits {
                    let path = Path::new(&edit.path);
                    self.check_scope(path)?;
                    if edit.old.is_empty() {
                        return Err(error("Patch edits require non-empty original text."));
                    }
                    if !seen.insert(path) {
                        return Err(error("Use one edit per file within an apply_patch call."));
                    }
                    let (bytes, _) =
                        files::read(root, path).map_err(|error| files::tool_io(path, error))?;
                    let hash = sha256(&bytes);
                    if hash != edit.expected_sha256 {
                        return Err(files::conflict(path, "file differs from expected_sha256"));
                    }
                    let text =
                        std::str::from_utf8(&bytes).map_err(|error| files::tool_io(path, error))?;
                    if text.match_indices(edit.old.as_str()).count() != 1 {
                        return Err(error(format!(
                            "Original text must occur exactly once in {}.",
                            edit.path
                        )));
                    }
                    let changed = text.replacen(&edit.old, &edit.new, 1).into_bytes();
                    pending.push((file_change(&edit.path, Some(hash), &changed), changed));
                }
                pending
            }
            _ => unreachable!("file edits only"),
        };
        if edits
            .iter()
            .any(|(_, bytes)| bytes.len() > files::FILE_LIMIT)
        {
            return Err(error("Edited file exceeds the 1 MiB tool limit."));
        }
        Ok(edits)
    }

    async fn execute_call(
        &self,
        intent: &ToolIntent,
        cancel: &CancellationToken,
    ) -> Result<ToolResult, ToolResult> {
        match &intent.call {
            ToolCall::ReadFile {
                path,
                start_line,
                end_line,
            } => {
                self.check_scope(Path::new(path))?;
                let (bytes, _) = files::read(&self.workspace.root, Path::new(path))
                    .map_err(|error| files::tool_io(Path::new(path), error))?;
                std::str::from_utf8(&bytes)
                    .map_err(|_| error("read_file expects a UTF-8 text file."))?;
                let text = files::lines(&bytes, *start_line, *end_line).map_err(error)?;
                self.observation(&format!("{path} sha256={}\n", sha256(&bytes)), text)
            }
            ToolCall::ReadArtifact {
                id,
                start_line,
                end_line,
            } => {
                let bytes = self.artifacts.read(id).map_err(error)?;
                let text = files::lines(&bytes, *start_line, *end_line).map_err(error)?;
                Ok(ok(preview(&text, 16 * 1024)))
            }
            ToolCall::Search { query, path } => self.search(query, path.as_deref()),
            ToolCall::WriteFile { .. } | ToolCall::ApplyPatch { .. } => {
                let edits = self.edits(&intent.call)?;
                let changes: Vec<_> = edits.iter().map(|(change, _)| change.clone()).collect();
                if intent.effect != Effect::Files(changes) {
                    return Err(ToolResult::new(
                        ToolStatus::Conflict,
                        "File edit changed after preparation.",
                    ));
                }
                let mut applied = Vec::new();
                for (change, bytes) in edits {
                    if cancel.is_cancelled() {
                        return Err(error(format!("Edit cancelled. Applied: {applied:?}.")));
                    }
                    if let Err(mut result) =
                        files::write(&self.workspace.root, &change, &bytes, &intent.execution_id)
                    {
                        result.output = format!("{}. Applied: {applied:?}.", result.output);
                        return Err(result);
                    }
                    applied.push(change.path);
                }
                Ok(ok(format!("Updated {applied:?}.")))
            }
            ToolCall::RunCommand { argv } => self.run_command(argv, false, cancel).await,
            ToolCall::Verify { criterion_id } => {
                self.run_command(self.criterion(criterion_id)?, true, cancel)
                    .await
            }
        }
    }

    fn search(&self, query: &str, scope: Option<&str>) -> Result<ToolResult, ToolResult> {
        if query.is_empty() || query.contains('\n') {
            return Err(error("Search requires a non-empty, single-line literal."));
        }
        let scope = scope.map(Path::new);
        if let Some(scope) = scope {
            files::validate_path(scope).map_err(|error| files::tool_io(scope, error))?;
        }
        let mut output = String::new();
        let mut hits = 0;
        let mut skipped = 0;
        let mut truncated = false;
        for path in self.workspace.files().map_err(error)? {
            if scope.is_some_and(|scope| !path.starts_with(scope)) {
                continue;
            }
            let Ok((bytes, _)) = files::read(&self.workspace.root, &path) else {
                skipped += 1;
                continue;
            };
            let Ok(text) = std::str::from_utf8(&bytes) else {
                skipped += 1;
                continue;
            };
            if bytes.contains(&0) {
                skipped += 1;
                continue;
            }
            for (index, line) in text
                .lines()
                .enumerate()
                .filter(|(_, line)| line.contains(query))
            {
                use std::fmt::Write;
                let _ = writeln!(
                    &mut output,
                    "{}:{}:{}",
                    path.display(),
                    index + 1,
                    preview(line, 512)
                );
                hits += 1;
                if hits == 200 {
                    truncated = true;
                    break;
                }
            }
            if truncated {
                break;
            }
        }
        self.observation(&format!("Matches: {hits}. Unreadable, non-text or oversized files skipped: {skipped}. Limited: {truncated}.\n"), output)
    }

    fn observation(&self, heading: &str, output: String) -> Result<ToolResult, ToolResult> {
        let mut result = ok(format!("{heading}{}", preview(&output, 12 * 1024)));
        if output.len() > 12 * 1024 {
            let captured = &output.as_bytes()[..output.len().min(CAPTURE_LIMIT)];
            result.artifacts.push(
                self.artifacts
                    .save(captured, captured.len() < output.len())
                    .map_err(error)?,
            );
        }
        Ok(result)
    }

    async fn run_command(
        &self,
        argv: &[String],
        verify: bool,
        cancel: &CancellationToken,
    ) -> Result<ToolResult, ToolResult> {
        let before = if verify {
            Some(self.workspace.snapshot().map_err(error)?)
        } else {
            None
        };
        let result = match command::run(&self.workspace.root, argv, cancel).await {
            Ok(result) => result,
            Err(command::CommandError::Start(failure)) => {
                return Err(error(format!("Command could not start: {failure}")));
            }
            Err(command::CommandError::Uncertain {
                message,
                stdout,
                stderr,
            }) => {
                return Err(self.command_observation(
                    ToolStatus::Uncertain,
                    message,
                    stdout,
                    stderr,
                ));
            }
        };
        let mut observation = self.command_observation(
            if result.status.success() {
                ToolStatus::Ok
            } else {
                ToolStatus::Error
            },
            format!("Command {:?} exited with {}.", argv, result.status),
            result.stdout,
            result.stderr,
        );
        if let Some(before) = before {
            match self.workspace.snapshot() {
                Ok(after) if before != after => {
                    observation.status = ToolStatus::Error;
                    observation.output.push_str("\nVerification changed workspace inputs. Verify the resulting snapshot again.");
                }
                Ok(after) if observation.status == ToolStatus::Ok => {
                    observation.verification = Some(after)
                }
                Ok(_) => {}
                Err(error) => {
                    observation.status = ToolStatus::Error;
                    observation
                        .output
                        .push_str(&format!("\nVerification snapshot unavailable: {error}"));
                }
            }
        }
        Ok(observation)
    }

    fn command_observation(
        &self,
        status: ToolStatus,
        message: String,
        stdout: command::Captured,
        stderr: command::Captured,
    ) -> ToolResult {
        let mut result = ToolResult::new(
            status,
            format!(
                "{message}\nstdout:\n{}\nstderr:\n{}",
                preview(&String::from_utf8_lossy(&stdout.bytes), 4096),
                preview(&String::from_utf8_lossy(&stderr.bytes), 4096),
            ),
        );
        for stream in [stdout, stderr] {
            match self.artifacts.save(&stream.bytes, stream.truncated) {
                Ok(artifact) => result.artifacts.push(artifact),
                Err(error) => {
                    if result.status != ToolStatus::Uncertain {
                        result.status = ToolStatus::Error;
                    }
                    result
                        .output
                        .push_str(&format!("\nLog persistence failed: {error}"));
                }
            }
        }
        result
    }
}

fn file_change(path: &str, before: Option<String>, bytes: &[u8]) -> FileChange {
    FileChange {
        path: path.to_owned(),
        before,
        after: sha256(bytes),
    }
}

pub fn validate_argv(argv: &[String]) -> Result<(), ToolResult> {
    if argv.first().is_none_or(|program| program.is_empty())
        || argv.iter().any(|arg| arg.contains('\0'))
    {
        return Err(error(
            "Supply a nonempty program and arguments without NUL bytes.",
        ));
    }
    Ok(())
}

fn preview(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n[preview truncated]", &text[..end])
}

fn ok(output: impl Into<String>) -> ToolResult {
    ToolResult::new(ToolStatus::Ok, output)
}

fn error(output: impl Into<String>) -> ToolResult {
    ToolResult::new(ToolStatus::Error, output)
}
