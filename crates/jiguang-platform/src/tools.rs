use std::path::{Path, PathBuf};

use jiguang_core::{
    ports::{
        CargoTestEvidence, CargoTestStatus, Effect, FileChange, FileEdit, FileReadDigest, Snapshot,
        ToolCall, ToolExecutor, ToolIntent, ToolResult, ToolStatus, VerificationEvidence,
        WorkControl,
    },
    task::{AcceptanceCriterion, Task},
    tool_validation::{DiagnosticCode, ToolDiagnostic},
};

use crate::{
    storage::artifacts::{ArtifactStore, CAPTURE_LIMIT, sha256},
    workspace::Workspace,
};

pub mod command;
pub mod files;
mod instructions;
mod isolated;
mod memory;
#[cfg(test)]
mod structured_recovery_tests;

pub use isolated::{
    IsolatedReadScope,
    coverage::{ConditionEdit, CoverageRun, measure_test},
};
pub use memory::register_documents;

struct VerificationBoundary<'a> {
    expected: &'a Snapshot,
    read_scope: &'a IsolatedReadScope<'a>,
}

pub struct WorkspaceTools<'a> {
    pub workspace: &'a Workspace,
    pub artifacts: &'a ArtifactStore,
    pub task: &'a Task,
    pub grants: &'a [Vec<String>],
}

impl ToolExecutor for WorkspaceTools<'_> {
    fn load_task_document(
        &self,
        reference: &jiguang_core::memory::DocumentReference,
        work: &WorkControl,
    ) -> Result<String, String> {
        memory::load_document(self.workspace, &self.task.id, reference, work)
    }

    fn publish_task_memory(
        &self,
        view: &jiguang_core::memory::TaskMemory<'_>,
    ) -> Result<(), String> {
        memory::write_view(self.workspace, view)
    }

    fn project_instructions(&self, work: &WorkControl) -> Result<Option<String>, String> {
        instructions::load(self.workspace, work)
    }

    fn file_is_missing(&self, path: &Path, work: &WorkControl) -> bool {
        work.check().is_ok() && files::is_missing(&self.workspace.root, path)
    }

    fn source_matches(
        &self,
        path: &Path,
        expected_sha256: &str,
        work: &WorkControl,
    ) -> Result<bool, String> {
        self.check_scope(path, work)
            .map_err(|result| result.output)?;
        let actual = files::current(&self.workspace.root, path)
            .map_err(|error| files::tool_io(path, error).output)?;
        Ok(actual.as_deref() == Some(expected_sha256))
    }

    async fn changes(
        &mut self,
        work: &WorkControl,
    ) -> Result<Option<jiguang_core::ports::Artifact>, String> {
        let (diff, truncated) = self.workspace.changes(work).await?;
        work.check()?;
        self.artifacts.save(&diff, truncated).map(Some)
    }

    async fn review_changes(&mut self, work: &WorkControl) -> Result<String, String> {
        let (diff, truncated) = self.workspace.changes(work).await?;
        work.check()?;
        let mut preview = String::from_utf8_lossy(&diff).into_owned();
        if truncated {
            preview.push_str("\n[Workspace diff was truncated during capture.]");
        }
        Ok(preview)
    }

    async fn snapshot(&mut self, work: &WorkControl) -> Result<Snapshot, String> {
        self.workspace.snapshot(work).await
    }

    fn prepare(&mut self, call: &ToolCall, work: &WorkControl) -> Result<Effect, ToolResult> {
        match call {
            ToolCall::RejectedCall { .. } => {
                Err(error("Rejected calls cannot be prepared for execution."))
            }
            ToolCall::WriteFile { .. } | ToolCall::ApplyPatch { .. } => Ok(Effect::Files(
                self.edits(call, work)?
                    .into_iter()
                    .map(|(change, _)| change)
                    .collect(),
            )),
            ToolCall::EditFile { .. } => Err(error("edit_file requires a resolved read version.")),
            ToolCall::EditLines { .. } | ToolCall::EditLineRanges { .. } => {
                Err(error("edit_lines requires an active focused source range."))
            }
            ToolCall::RunCommand { argv } | ToolCall::VerifyCommand { argv } => {
                self.prepare_command(argv)
            }
            ToolCall::Verify { criterion_id } => {
                self.criterion(criterion_id)?;
                Ok(Effect::Command)
            }
            _ => Ok(Effect::ReadOnly),
        }
    }

    async fn execute(&mut self, intent: &ToolIntent, work: &WorkControl) -> ToolResult {
        if let Err(reason) = work.check() {
            return error(reason);
        }
        self.execute_call(intent, work)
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
            Effect::Files(changes) => self.reconcile_file_edits(&intent.execution_id, changes),
        }
    }
}

type Edit = (FileChange, Vec<u8>);

impl WorkspaceTools<'_> {
    fn reconcile_file_edits(&self, execution_id: &str, changes: &[FileChange]) -> ToolResult {
        let recovery = self.workspace.recovery_dir();
        let mut before = Vec::new();
        let mut applied = Vec::new();
        let mut unknown = Vec::new();
        let mut retained = Vec::new();
        let mut fingerprints = String::new();
        for change in changes {
            let (state, backup) =
                files::reconcile(&self.workspace.root, &recovery, change, execution_id);
            retained.extend(backup);
            match state {
                files::Recovery::After => {
                    applied.push(change);
                    append_file_version(&mut fingerprints, change);
                }
                files::Recovery::Before => before.push(change.path.as_str()),
                files::Recovery::Uncertain => unknown.push(change.path.as_str()),
            }
        }
        let after: Vec<_> = applied.iter().map(|change| change.path.as_str()).collect();
        let mut result = if !unknown.is_empty() {
            ToolResult::new(
                ToolStatus::Uncertain,
                format!(
                    "Cannot confirm the recorded replacement for {unknown:?}. Applied: {after:?}. Unapplied: {before:?}. Inspect and resume with --acknowledge-uncertain.",
                ),
            )
        } else if before.is_empty() {
            ok(format!("Recovered recorded changes to {after:?}."))
        } else {
            let mut result = error(format!(
                "Interrupted edit reconciled. Applied: {after:?}. Unapplied: {before:?}."
            ));
            if !applied.is_empty() {
                result.record_recovered_file_edits(applied.into_iter().cloned());
            }
            result
        };
        result.output.push_str(&fingerprints);
        with_recovery_paths(result, &retained)
    }

    fn prepare_command(&self, argv: &[String]) -> Result<Effect, ToolResult> {
        validate_argv(argv)?;
        if self
            .task
            .allowed_commands
            .iter()
            .chain(self.grants)
            .any(|allowed| allowed == argv)
        {
            return Ok(Effect::Command);
        }
        let criterion_ids: Vec<_> = self
            .task
            .acceptance_criteria
            .iter()
            .filter(|criterion| criterion.argv == argv)
            .map(|criterion| criterion.id.as_str())
            .collect();
        if !criterion_ids.is_empty() {
            return Err(error(format!(
                "The command was rejected before execution. Call verify with criterion_id from {criterion_ids:?} to run the registered check and record acceptance evidence. If the task asks to reproduce a failure, call verify now, before editing, and inspect its result."
            )));
        }
        if let [program, id] = argv
            && program == "verify"
            && self.task.criterion(id).is_some()
        {
            let args = serde_json::json!({"criterion_id": id});
            return Err(error(format!(
                "Call the built-in verify tool directly with {args} to run the registered check and record acceptance evidence."
            )));
        }
        if let Some(alternative) = discovery_alternative(argv) {
            return Err(error(format!(
                "Command was rejected before execution. {alternative}"
            )));
        }
        Err(ToolResult::new(
            ToolStatus::NeedsApproval,
            format!(
                "Command approval required. Use resume --allow-command with this exact JSON argv: {}",
                serde_json::to_string(argv).unwrap_or_default(),
            ),
        ))
    }

    fn check_scope(&self, path: &Path, work: &WorkControl) -> Result<(), ToolResult> {
        files::validate_path(path).map_err(|error| files::tool_io(path, error))?;
        if self.workspace.ignored(path, work).map_err(error)? {
            return Err(error(format!("{} is ignored by Git.", path.display())));
        }
        Ok(())
    }

    fn criterion(&self, id: &str) -> Result<&[String], ToolResult> {
        let criterion = self
            .task
            .criterion(id)
            .ok_or_else(|| error(format!("Unknown acceptance criterion: {id}.")))?;
        validate_argv(&criterion.argv)?;
        Ok(&criterion.argv)
    }

    fn edits(&self, call: &ToolCall, work: &WorkControl) -> Result<Vec<Edit>, ToolResult> {
        let root = &self.workspace.root;
        let edits = match call {
            ToolCall::WriteFile {
                path,
                contents,
                expected_sha256,
            } => {
                self.check_scope(Path::new(path), work)?;
                if let Some(digest) = expected_sha256 {
                    validate_expected_sha256(path, digest).map_err(|mut result| {
                        let hint = " To create a new file, use the JSON value null for expected_sha256, without quotes.";
                        result.output.push_str(hint);
                        if let Some(issue) = result.diagnostics.first_mut() {
                            issue.message.push_str(hint);
                        }
                        result
                    })?;
                }
                let current = files::current(root, Path::new(path))
                    .map_err(|error| files::tool_io(Path::new(path), error))?;
                if current != *expected_sha256 {
                    return Err(version_conflict(path, "expected_sha256"));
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
                let mut groups: Vec<(&str, Vec<&FileEdit>)> = Vec::new();
                for edit in edits {
                    let path = Path::new(&edit.path);
                    if let Some((_, group)) =
                        groups.iter_mut().find(|(name, _)| Path::new(name) == path)
                    {
                        group.push(edit);
                    } else {
                        groups.push((&edit.path, vec![edit]));
                    }
                }
                let mut pending: Vec<Edit> = Vec::new();
                for (name, group) in groups {
                    let path = Path::new(name);
                    self.check_scope(path, work)?;
                    let expected = &group[0].expected_sha256;
                    validate_expected_sha256(name, expected)?;
                    if group.iter().any(|edit| edit.expected_sha256 != *expected) {
                        return Err(error(format!(
                            "All edits to {name} must use the same expected_sha256."
                        )));
                    }
                    let (bytes, _) =
                        files::read(root, path).map_err(|error| files::tool_io(path, error))?;
                    let hash = sha256(&bytes);
                    if hash != *expected {
                        return Err(version_conflict(name, "edits.expected_sha256"));
                    }
                    let text =
                        std::str::from_utf8(&bytes).map_err(|error| files::tool_io(path, error))?;
                    let changed = patch_file(text, &group)?.into_bytes();
                    if changed != bytes {
                        pending.push((file_change(name, Some(hash), &changed), changed));
                    }
                }
                if pending.is_empty() {
                    return Err(error(
                        "No changes applied. Supply a replacement that changes the file contents. You can reuse the same read version if the file has not changed.",
                    ));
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
        work: &WorkControl,
    ) -> Result<ToolResult, ToolResult> {
        match &intent.call {
            ToolCall::PlanChange { .. }
            | ToolCall::SubmitSolution { .. }
            | ToolCall::RejectedCall { .. }
            | ToolCall::SearchMemory { .. }
            | ToolCall::ReadMemory { .. } => Err(error("The task runner handles planning calls.")),
            ToolCall::ReadFile {
                path,
                start_line,
                end_line,
            } => {
                self.check_scope(Path::new(path), work)?;
                let (bytes, _) = files::read(&self.workspace.root, Path::new(path))
                    .map_err(|error| files::tool_io(Path::new(path), error))?;
                std::str::from_utf8(&bytes)
                    .map_err(|_| error("read_file expects a UTF-8 text file."))?;
                let lines = files::lines(&bytes, *start_line, *end_line).map_err(error)?;
                let digest = sha256(&bytes);
                let (preview, page) =
                    lines.read_preview(OBSERVATION_PREVIEW_BYTES, end_line.is_none());
                let mut result = self.captured_observation(
                    &format!("{path} sha256={digest}\n"),
                    &preview,
                    &lines.text,
                )?;
                result.file_read_sha256 = Some(Box::new(FileReadDigest(digest)));
                result.file_read_page = page.map(Box::new);
                Ok(result)
            }
            ToolCall::ReadArtifact {
                id,
                start_line,
                end_line,
            } => {
                let bytes = self.artifacts.read(id).map_err(error)?;
                let lines = files::lines(&bytes, *start_line, *end_line).map_err(error)?;
                let (preview, page) = lines.artifact_preview(16 * 1024);
                let mut result = ok(preview.into_owned());
                result.file_read_page = Some(Box::new(page));
                Ok(result)
            }
            ToolCall::Search { .. } | ToolCall::ListFiles { .. } => {
                let workspace = self.workspace.clone();
                let work = work.clone();
                let call = intent.call.clone();
                let (heading, output) = tokio::task::spawn_blocking(move || match call {
                    ToolCall::Search { query, path } => {
                        Self::search(&workspace, &query, path.as_deref(), &work)
                    }
                    ToolCall::ListFiles { path } => {
                        Self::list_files(&workspace, path.as_deref(), &work)
                    }
                    _ => unreachable!("scan tool"),
                })
                .await
                .map_err(|failure| error(format!("Workspace scan worker: {failure}")))??;
                self.observation(&heading, output)
            }
            ToolCall::WriteFile { .. } | ToolCall::ApplyPatch { .. } => {
                let edits = self.edits(&intent.call, work)?;
                let changes: Vec<_> = edits.iter().map(|(change, _)| change.clone()).collect();
                if intent.effect != Effect::Files(changes) {
                    return Err(ToolResult::new(
                        ToolStatus::Conflict,
                        "File edit changed after preparation.",
                    ));
                }
                let mut applied = Vec::new();
                let mut fingerprints = String::new();
                let recovery = self.workspace.recovery_dir();
                let mut retained = Vec::new();
                for (change, bytes) in edits {
                    if let Err(reason) = work.check() {
                        return Err(with_recovery_paths(
                            error(format!("{reason} Applied: {applied:?}.")),
                            &retained,
                        ));
                    }
                    match files::write(
                        &self.workspace.root,
                        &recovery,
                        &change,
                        &bytes,
                        &intent.execution_id,
                    ) {
                        Ok(backup) => retained.extend(backup),
                        Err(mut result) => {
                            result.output = format!("{} Applied: {applied:?}.", result.output);
                            return Err(with_recovery_paths(result, &retained));
                        }
                    }
                    append_file_version(&mut fingerprints, &change);
                    applied.push(change.path);
                }
                Ok(with_recovery_paths(
                    ok(format!("Updated {applied:?}.{fingerprints}")),
                    &retained,
                ))
            }
            ToolCall::RunCommand { argv } => self.run_command(argv, None, false, None, work).await,
            ToolCall::VerifyCommand { argv } => {
                self.run_command(argv, Some("solution-command"), true, None, work)
                    .await
            }
            ToolCall::EditFile { .. } => Err(error("edit_file requires a resolved read version.")),
            ToolCall::EditLines { .. } | ToolCall::EditLineRanges { .. } => {
                Err(error("edit_lines requires an active focused source range."))
            }
            ToolCall::Verify { criterion_id } => {
                self.run_command(
                    self.criterion(criterion_id)?,
                    Some(criterion_id),
                    false,
                    None,
                    work,
                )
                .await
            }
        }
    }

    fn list_files(
        workspace: &Workspace,
        scope: Option<&str>,
        work: &WorkControl,
    ) -> Result<(String, String), ToolResult> {
        let scope = scope
            .filter(|scope| !matches!(*scope, "" | "."))
            .map(Path::new);
        if let Some(scope) = scope {
            files::validate_path(scope).map_err(|error| files::tool_io(scope, error))?;
        }
        let mut paths = Vec::new();
        let mut limited = false;
        for path in workspace.files(work).map_err(error)? {
            work.check().map_err(error)?;
            if scope.is_some_and(|scope| !path.starts_with(scope))
                || files::validate_path(&path).is_err()
            {
                continue;
            }
            if let Some(path) = path.to_str() {
                if paths.len() == 120 {
                    limited = true;
                    break;
                }
                paths.push(path.to_owned());
            }
        }
        if let Some(scope) = scope.filter(|_| paths.is_empty()) {
            Self::check_empty_listing_scope(workspace, scope)?;
        }
        Ok((
            "Git workspace paths (untrusted names):\n".into(),
            serde_json::json!({
                "paths": paths, "limited": limited,
            })
            .to_string(),
        ))
    }

    fn check_empty_listing_scope(workspace: &Workspace, scope: &Path) -> Result<(), ToolResult> {
        if files::is_directory(&workspace.root, scope).map_err(|failure| {
            input_error(
                "path",
                format!(
                    "Cannot list workspace directory {scope:?}: {failure}. {LIST_FILES_GUIDANCE}"
                ),
            )
        })? {
            return Ok(());
        }
        Err(input_error(
            "path",
            format!("No workspace directory matches {scope:?}. {LIST_FILES_GUIDANCE}"),
        ))
    }

    fn search(
        workspace: &Workspace,
        query: &str,
        scope: Option<&str>,
        work: &WorkControl,
    ) -> Result<(String, String), ToolResult> {
        if query.is_empty() || query.contains('\n') {
            return Err(input_error(
                "query",
                "Search requires a non-empty, single-line literal.",
            ));
        }
        let scope = scope
            .filter(|scope| !matches!(*scope, "" | "."))
            .map(Path::new);
        if let Some(scope) = scope {
            Self::validate_search_scope(workspace, scope)?;
        }
        let mut output = String::new();
        let mut hits = 0;
        let mut skipped = 0;
        let mut truncated = false;
        for path in workspace.files(work).map_err(error)? {
            work.check().map_err(error)?;
            if scope.is_some_and(|scope| !path.starts_with(scope)) {
                continue;
            }
            let Ok((bytes, _)) = files::read(&workspace.root, &path) else {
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
            for (index, line) in text.lines().enumerate() {
                work.check().map_err(error)?;
                if !line.contains(query) {
                    continue;
                }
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
        Ok((
            format!(
                "Matches: {hits}. Unreadable, non-text or oversized files skipped: {skipped}. Limited: {truncated}.\n"
            ),
            output,
        ))
    }

    fn validate_search_scope(workspace: &Workspace, scope: &Path) -> Result<(), ToolResult> {
        let guidance = r#"Omit path or pass "path":null to search the workspace root. Otherwise pass a workspace-relative file or directory."#;
        match files::is_search_scope(&workspace.root, scope) {
            Ok(true) => Ok(()),
            Ok(false) => Err(input_error(
                "path",
                format!("No searchable workspace file or directory matches {scope:?}. {guidance}"),
            )),
            Err(error) => Err(input_error(
                "path",
                format!("Cannot search workspace path {scope:?}: {error}. {guidance}"),
            )),
        }
    }

    fn observation(&self, heading: &str, output: String) -> Result<ToolResult, ToolResult> {
        let shown = preview(&output, OBSERVATION_PREVIEW_BYTES);
        self.captured_observation(heading, &shown, &output)
    }

    fn captured_observation(
        &self,
        heading: &str,
        shown: &str,
        output: &str,
    ) -> Result<ToolResult, ToolResult> {
        let mut result = ok(format!("{heading}{shown}"));
        if output.len() > 1024 {
            let mut length = output.len().min(CAPTURE_LIMIT);
            while !output.is_char_boundary(length) {
                length -= 1;
            }
            let captured = &output.as_bytes()[..length];
            result.artifacts.push(
                self.artifacts
                    .save(captured, captured.len() < output.len())
                    .map_err(error)?,
            );
        }
        Ok(result)
    }

    /// Run an already registered isolated check for a trusted broker. This
    /// uses the same parser, sandbox, artifact handling, and proof as verify.
    pub async fn verify_isolated(
        &self,
        criterion_id: &str,
        expected: &Snapshot,
        read_scope: &IsolatedReadScope<'_>,
        work: &WorkControl,
    ) -> ToolResult {
        if !self
            .task
            .criterion(criterion_id)
            .is_some_and(AcceptanceCriterion::requires_isolation)
        {
            return error("The broker requires a registered isolated verification.");
        }
        let argv = match self.criterion(criterion_id) {
            Ok(argv) => argv,
            Err(result) => return result,
        };
        self.run_command(
            argv,
            Some(criterion_id),
            false,
            Some(VerificationBoundary {
                expected,
                read_scope,
            }),
            work,
        )
        .await
        .unwrap_or_else(|result| result)
    }

    async fn run_command(
        &self,
        argv: &[String],
        criterion_id: Option<&str>,
        declared_behavior: bool,
        boundary: Option<VerificationBoundary<'_>>,
        work: &WorkControl,
    ) -> Result<ToolResult, ToolResult> {
        let criterion = criterion_id.and_then(|id| self.task.criterion(id));
        let behavior = declared_behavior || criterion.is_some_and(AcceptanceCriterion::is_behavior);
        let required_test = criterion.and_then(AcceptanceCriterion::cargo_test_name);
        if behavior
            && let Some(message) = command::behavior_command_error(argv, required_test.is_some())
        {
            return Err(error(message));
        }
        let isolated = match criterion {
            Some(check) if check.requires_isolation() => Some(
                isolated::IsolatedCheck::prepare(
                    self.workspace,
                    boundary.as_ref().map(|options| options.expected),
                    work,
                )
                .await
                .map_err(error)?,
            ),
            _ => None,
        };
        let before = if let Some(environment) = &isolated {
            Some(environment.snapshot.clone())
        } else if criterion_id.is_some() {
            Some(self.workspace.snapshot(work).await.map_err(error)?)
        } else {
            None
        };
        work.check().map_err(error)?;
        let result = self
            .invoke_command(
                argv,
                required_test,
                isolated
                    .as_ref()
                    .map(|environment| {
                        environment.command(self.workspace, argv, boundary.map(|b| b.read_scope))
                    })
                    .transpose()
                    .map_err(error)?,
                criterion_id.is_some(),
                work,
            )
            .await?;
        if cfg!(target_os = "linux")
            && isolated.is_some()
            && !result.status.success()
            && result.stderr.bytes.starts_with(b"bwrap:")
        {
            return Err(error(format!(
                "Linux isolation failed: {}",
                String::from_utf8_lossy(&result.stderr.bytes)
            )));
        }
        let after_write = criterion
            .and_then(|check| check.after_write.as_deref())
            .map(Path::new);
        let no_tests_executed = result.no_tests_executed(argv, behavior, after_write);
        let cargo_test = required_test.map(|name| result.named_test_evidence(name));
        let missing_test = cargo_test.as_ref().and_then(named_test_diagnostic);
        let passed = result.status.success() && !no_tests_executed && missing_test.is_none();
        let mut observation = self.command_observation(
            if passed {
                ToolStatus::Ok
            } else {
                ToolStatus::Error
            },
            format!("Command {:?} exited with {}.", argv, result.status),
            result.stdout,
            result.stderr,
            match (passed, criterion_id) {
                (true, _) => CommandPreview::Head,
                (false, Some(id)) if id != "solution-command" => CommandPreview::Tail,
                (false, _) => CommandPreview::Diagnostic,
            },
        );
        if no_tests_executed {
            observation.output.push_str(
                "\nThe registered Cargo regression executed zero tests. Check the selection and ignored tests, then execute a test that exercises the required behavior.",
            );
        }
        if let Some(diagnostic) = missing_test {
            observation.output.push_str(&diagnostic);
        }
        if let Some((criterion_id, before)) = criterion_id.zip(before) {
            let after = self
                .snapshot_after_check(&before, &mut observation, work)
                .await;
            observation.verification_evidence = Some(Box::new(VerificationEvidence {
                task_revision: self.task.revision,
                criterion_id: criterion_id.into(),
                argv: argv.to_vec(),
                exit_code: result.status.code(),
                before,
                after,
                isolated_input: isolated
                    .as_ref()
                    .map(|environment| environment.snapshot.clone()),
                no_tests_executed,
                cargo_test,
                legacy: false,
            }));
        }
        Ok(observation)
    }

    async fn invoke_command(
        &self,
        argv: &[String],
        required_test: Option<&str>,
        isolated: Option<tokio::process::Command>,
        verify: bool,
        work: &WorkControl,
    ) -> Result<command::CommandResult, ToolResult> {
        let result = match isolated {
            Some(command) => {
                command::run_prepared(command, argv, required_test, verify, &work.cancel).await
            }
            None => {
                command::run(
                    &self.workspace.root,
                    argv,
                    required_test,
                    verify,
                    &work.cancel,
                )
                .await
            }
        };
        result.map_err(|failure| match failure {
            command::CommandError::Start(failure) => {
                error(format!("Command could not start: {failure}"))
            }
            command::CommandError::Uncertain {
                message,
                stdout,
                stderr,
            } => self.command_observation(
                ToolStatus::Uncertain,
                message,
                stdout,
                stderr,
                CommandPreview::Head,
            ),
        })
    }

    async fn snapshot_after_check(
        &self,
        before: &Snapshot,
        observation: &mut ToolResult,
        work: &WorkControl,
    ) -> Option<Snapshot> {
        match self.workspace.snapshot(work).await {
            Ok(after) => {
                if before != &after {
                    observation.status = ToolStatus::Error;
                    observation.output.push_str("\nVerification changed workspace inputs. Verify the resulting snapshot again.");
                }
                Some(after)
            }
            Err(error) => {
                observation.status = ToolStatus::Error;
                observation
                    .output
                    .push_str(&format!("\nVerification snapshot unavailable: {error}"));
                None
            }
        }
    }

    fn command_observation(
        &self,
        status: ToolStatus,
        message: String,
        stdout: command::Captured,
        stderr: command::Captured,
        preview_mode: CommandPreview,
    ) -> ToolResult {
        let mut result = ToolResult::new(
            status,
            format!(
                "{message}\nstdout:\n{}\nstderr:\n{}",
                command_preview(&stdout, preview_mode),
                command_preview(&stderr, preview_mode),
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
        preserve_displaced: before.is_some(),
        before,
        after: sha256(bytes),
    }
}

fn with_recovery_paths(mut result: ToolResult, paths: &[PathBuf]) -> ToolResult {
    if !paths.is_empty() {
        result
            .output
            .push_str(&format!(" Retained replacement entries: {paths:?}."));
    }
    result
}

fn patch_file(text: &str, edits: &[&FileEdit]) -> Result<String, ToolResult> {
    // An already read, zero-byte file has exactly one insertion point. The caller
    // has checked its digest. Never interpret an empty anchor as append/overwrite.
    if text.is_empty()
        && let [edit] = edits
        && edit.old.is_empty()
        && !edit.new.is_empty()
    {
        return Ok(edit.new.clone());
    }
    let mut replacements = Vec::with_capacity(edits.len());
    for edit in edits {
        let Some(first) = edit.old.chars().next() else {
            return Err(input_error(
                "edits.old",
                "Use exact non-empty original text. Only a zero-byte file accepts one insertion with empty old text.",
            ));
        };
        let offset = text.find(&edit.old).ok_or_else(|| {
            input_error(
                "edits.old",
                format!(
                    "Original text was not found in {}. Read the current source and use its exact text.",
                    edit.path
                ),
            )
        })?;
        if text[offset + first.len_utf8()..].contains(&edit.old) {
            return Err(diagnosed_input_error(
                DiagnosticCode::AmbiguousPatchAnchor,
                "edits.old",
                format!(
                    "Original text matches multiple locations in {}. Use enough observed source to select one.",
                    edit.path
                ),
            ));
        }
        replacements.push((offset, offset + edit.old.len(), &edit.new));
    }
    replacements.sort_unstable_by_key(|&(start, _, _)| start);
    let mut changed = String::with_capacity(text.len());
    let mut cursor = 0;
    for (start, end, replacement) in replacements {
        if start < cursor {
            return Err(error(format!(
                "Original fragments in {} overlap.",
                edits[0].path
            )));
        }
        changed.push_str(&text[cursor..start]);
        changed.push_str(replacement);
        cursor = end;
    }
    changed.push_str(&text[cursor..]);
    Ok(changed)
}

fn plain_discovery_path(arg: &str) -> bool {
    !arg.starts_with('-') && (arg == "." || files::validate_path(Path::new(arg)).is_ok())
}

fn ls_discovery_args(args: &[String]) -> bool {
    // Recognize only the leading long/all display flags. This routes to an
    // error with a built-in tool hint and never grants shell execution.
    args.iter()
        .skip_while(|arg| {
            arg.strip_prefix('-').is_some_and(|flags| {
                !flags.is_empty() && flags.bytes().all(|flag| matches!(flag, b'l' | b'a'))
            })
        })
        .all(|arg| plain_discovery_path(arg))
}

fn discovery_alternative(argv: &[String]) -> Option<&'static str> {
    let (program, args) = argv.split_first()?;
    match (program.as_str(), args) {
        ("ls", args) if ls_discovery_args(args) => Some(LIST_FILES_GUIDANCE),
        ("cat", [path]) if plain_discovery_path(path) => {
            Some("Use read_file with the workspace-relative path and an optional line range.")
        }
        ("git", [command]) if command == "status" => Some(DISCOVERY_WITHOUT_GIT),
        ("git", [command, flag])
            if command == "status" && matches!(flag.as_str(), "-s" | "--short") =>
        {
            Some(DISCOVERY_WITHOUT_GIT)
        }
        _ => None,
    }
}

const LIST_FILES_GUIDANCE: &str = r#"Call list_files with {} or {"path":null} for the workspace root. Use {"path":"crates"} for a workspace-relative subdirectory."#;
const DISCOVERY_WITHOUT_GIT: &str = "For repository discovery, use list_files, search, or read_file. If Git status itself is required, ask the user to authorize that exact command.";

fn input_error(field: &str, message: impl Into<String>) -> ToolResult {
    diagnosed_input_error(DiagnosticCode::InvalidArguments, field, message)
}

fn diagnosed_input_error(
    code: DiagnosticCode,
    field: &str,
    message: impl Into<String>,
) -> ToolResult {
    let message = message.into();
    let mut result = error(&message);
    result
        .diagnostics
        .push(ToolDiagnostic::new(code, field, message));
    result
}

fn version_conflict(path: &str, field: &str) -> ToolResult {
    let message = format!(
        "{path}: file differs from expected_sha256. Read the current file before preparing a replacement; for a new file, confirm it is still absent."
    );
    let mut result = ToolResult::new(ToolStatus::Conflict, &message);
    result.diagnostics.push(ToolDiagnostic::new(
        DiagnosticCode::FileVersionConflict,
        field,
        message,
    ));
    result
}

fn named_test_diagnostic(test: &CargoTestEvidence) -> Option<String> {
    let detail = match test.status {
        CargoTestStatus::Passed => return None,
        CargoTestStatus::NotPassed => {
            "The target did not pass. Inspect the exact name, test filters and ignored tests."
        }
        CargoTestStatus::Unknown => {
            "Execution could not be confirmed. Use one Cargo test target with named libtest output."
        }
    };
    Some(format!("\nRequired Cargo test {:?}: {detail}", test.name))
}

fn validate_expected_sha256(path: &str, digest: &str) -> Result<(), ToolResult> {
    if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(input_error(
            "expected_sha256",
            format!(
                "{path}: expected_sha256 must be a 64-character hexadecimal digest. Copy it exactly from read_file."
            ),
        ));
    }
    Ok(())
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

#[derive(Clone, Copy)]
enum CommandPreview {
    Head,
    Tail,
    Diagnostic,
}

fn command_preview(captured: &command::Captured, mode: CommandPreview) -> String {
    let text = String::from_utf8_lossy(&captured.bytes);
    const STREAM_PREVIEW: usize = 4096;
    if matches!(mode, CommandPreview::Head)
        || (!captured.truncated && captured.bytes.len() <= STREAM_PREVIEW)
    {
        return preview(&text, STREAM_PREVIEW);
    }
    match mode {
        CommandPreview::Head => preview(&text, STREAM_PREVIEW),
        CommandPreview::Tail if captured.truncated => preview(&text, STREAM_PREVIEW),
        CommandPreview::Tail => failure_tail(&text),
        CommandPreview::Diagnostic => {
            let tail = String::from_utf8_lossy(&captured.tail);
            failure_excerpt(&tail)
                .or_else(|| failure_excerpt(&text))
                .unwrap_or_else(|| {
                    if captured.truncated && !tail.is_empty() {
                        failure_tail(&tail)
                    } else {
                        failure_tail(&text)
                    }
                })
        }
    }
}

fn failure_tail(text: &str) -> String {
    const OMITTED_HEAD: &str = "[earlier output omitted]\n";
    let mut start = text.len().saturating_sub(2048 - OMITTED_HEAD.len());
    while !text.is_char_boundary(start) {
        start += 1;
    }
    format!("{OMITTED_HEAD}{}", &text[start..])
}

/// A failed suite can print many pages after an assertion. Keep the failing
/// location and values together while leaving the original stream in its artifact.
fn failure_excerpt(text: &str) -> Option<String> {
    let mut lines = text.lines().peekable();
    let mut excerpt = String::new();
    let mut blocks = 0;
    while let Some(line) = lines.next() {
        let line = line.trim();
        if !line.contains("panicked at ")
            && !line.starts_with("error[")
            && !line.starts_with("error: ")
        {
            continue;
        }
        // The unstructured tail remains the fallback for single diagnostics.
        if line.starts_with("error: ") && lines.peek().is_none() {
            continue;
        }
        blocks += 1;
        excerpt.push_str(line);
        excerpt.push('\n');
        for detail in lines
            .clone()
            .take(5)
            .take_while(|line| !line.trim().is_empty())
        {
            excerpt.push_str(detail);
            excerpt.push('\n');
        }
        if excerpt.len() >= 1900 || blocks == 3 {
            break;
        }
    }
    (!excerpt.is_empty()).then(|| format!("[failure excerpt]\n{}", preview(&excerpt, 2000)))
}

const OBSERVATION_PREVIEW_BYTES: usize = 12 * 1024;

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

fn append_file_version(output: &mut String, change: &FileChange) {
    output.push_str(&format!("\n{} sha256={}", change.path, change.after));
}

fn ok(output: impl Into<String>) -> ToolResult {
    ToolResult::new(ToolStatus::Ok, output)
}

fn error(output: impl Into<String>) -> ToolResult {
    ToolResult::new(ToolStatus::Error, output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn recovery_receipt_reports_the_version_only_when_the_write_is_confirmed() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        assert!(
            std::process::Command::new("git")
                .args(["init", "-q", "--template="])
                .current_dir(&root)
                .status()
                .unwrap()
                .success()
        );
        let work = WorkControl::default();
        let workspace = Workspace::discover(&root, Some(fixture.path()), &work).unwrap();
        let artifacts = ArtifactStore::open(fixture.path().join("artifacts")).unwrap();
        let task = Task {
            id: "fixture".into(),
            revision: 1,
            goal: "Create the fixture file".into(),
            constraints: vec![],
            acceptance_criteria: vec![],
            allowed_commands: vec![],
        };
        let mut tools = WorkspaceTools {
            workspace: &workspace,
            artifacts: &artifacts,
            task: &task,
            grants: &[],
        };
        let call = ToolCall::WriteFile {
            path: "fixture.rs".into(),
            contents: "expected contents\n".into(),
            expected_sha256: None,
        };
        let intent = ToolIntent {
            execution_id: "00000000-0000-4000-8000-000000000007".into(),
            batch_id: None,
            effect: tools.prepare(&call, &work).unwrap(),
            call,
            replay: None,
        };
        let written = tools.execute(&intent, &work).await;
        assert_eq!(written.status, ToolStatus::Ok, "{}", written.output);
        let version = format!("fixture.rs sha256={}", sha256(b"expected contents\n"));
        let recovered = tools.reconcile(&intent);
        assert_eq!(recovered.status, ToolStatus::Ok);
        assert!(recovered.output.contains(&version));

        let file = root.join("fixture.rs");
        std::fs::write(&file, "another writer\n").unwrap();
        let unreconciled = tools.reconcile(&intent);
        assert_eq!(unreconciled.status, ToolStatus::Uncertain);
        assert!(!unreconciled.output.contains(&version));
        assert_eq!(std::fs::read_to_string(file).unwrap(), "another writer\n");
    }

    #[test]
    fn ungranted_discovery_has_a_built_in_alternative() {
        for (argv, replacement) in [
            (&["ls"][..], "list_files"),
            (&["ls", "-la"], "list_files with {}"),
            (&["ls", "-a", "-l", "crates"], "list_files"),
            (&["ls", "crates/core", "crates/cli"], "list_files"),
            (&["cat", "docs/design.md"], "read_file"),
            (&["git", "status", "--short"], "search"),
        ] {
            let argv = argv.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
            assert!(discovery_alternative(&argv).unwrap().contains(replacement));
        }
        for argv in [
            &["ls", "..", "src"][..],
            &["ls", "-la", "../src"],
            &["ls", "-la", "/tmp"],
            &["ls", "-la", "--help"],
            &["ls", "-R"],
            &["cat", "/etc/hosts"],
            &["cat", "-n", "README.md"],
            &["sh", "-c", "ls > blocked"],
            &["git", "status", "--short", "--", "src"],
        ] {
            let argv = argv.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
            assert!(discovery_alternative(&argv).is_none());
        }
    }

    #[test]
    fn preparing_a_patch_keeps_only_edits_that_change_file_contents() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("work");
        std::fs::create_dir(&root).unwrap();
        assert!(
            std::process::Command::new("git")
                .args(["init", "-q", "--template="])
                .current_dir(&root)
                .status()
                .unwrap()
                .success()
        );
        let work = WorkControl::default();
        let workspace = Workspace::discover(&root, Some(fixture.path()), &work).unwrap();
        let artifacts = ArtifactStore::open(fixture.path().join("artifacts")).unwrap();
        let task = Task {
            id: "fixture".into(),
            revision: 1,
            goal: "Edit one file".into(),
            constraints: vec![],
            acceptance_criteria: vec![],
            allowed_commands: vec![],
        };
        let mut tools = WorkspaceTools {
            workspace: &workspace,
            artifacts: &artifacts,
            task: &task,
            grants: &[],
        };
        let edit = |path: &str, replacement: &str| FileEdit {
            path: path.into(),
            expected_sha256: sha256(b"original\n"),
            old: "original".into(),
            new: replacement.into(),
        };
        for path in ["kept.txt", "edited.txt"] {
            std::fs::write(root.join(path), "original\n").unwrap();
        }
        let unchanged = edit("kept.txt", "original");
        let failure = tools
            .prepare(
                &ToolCall::ApplyPatch {
                    edits: vec![unchanged.clone()],
                },
                &work,
            )
            .unwrap_err();
        assert_eq!(failure.status, ToolStatus::Error);
        assert!(failure.output.contains("No changes applied"));
        let effect = tools
            .prepare(
                &ToolCall::ApplyPatch {
                    edits: vec![unchanged, edit("edited.txt", "updated")],
                },
                &work,
            )
            .unwrap();
        let Effect::Files(changes) = effect else {
            panic!("Expected a file change");
        };
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].path, "edited.txt");
        assert_eq!(changes[0].after, sha256(b"updated\n"));
    }

    #[test]
    fn failed_verify_preview_surfaces_the_final_diagnostic_without_exceeding_its_limit() {
        let log = format!(
            "Compiling dependency\n{}\nerror: unexpected argument '--run-id' found\n",
            "编译中".repeat(1600)
        );
        let mut captured = command::Captured {
            bytes: log.as_bytes().to_vec(),
            truncated: false,
            tail: Vec::new(),
        };
        let diagnostic = command_preview(&captured, CommandPreview::Tail);
        assert!(diagnostic.len() <= 2048);
        assert!(diagnostic.starts_with("[earlier output omitted]\n"));
        assert!(diagnostic.ends_with("error: unexpected argument '--run-id' found\n"));
        assert_eq!(captured.bytes, log.as_bytes());
        assert!(
            command_preview(&captured, CommandPreview::Head).starts_with("Compiling dependency\n")
        );
        captured.truncated = true;
        assert!(
            command_preview(&captured, CommandPreview::Tail).starts_with("Compiling dependency\n")
        );
        captured.bytes = b"short diagnostic".to_vec();
        captured.truncated = false;
        assert_eq!(
            command_preview(&captured, CommandPreview::Tail),
            "short diagnostic"
        );
    }

    #[test]
    fn failed_command_preview_keeps_a_middle_assertion_and_its_artifact_unchanged() {
        let stream = format!(
            "{}\nthread 'projection' panicked at crates/jiguang-core/src/event/budget_projection.rs:432:9:\nassertion `left == right` failed\n  left: reserved_tokens_without_receipt: 120\n right: reserved_tokens_without_receipt: 0\n\n{}",
            "test unrelated ... ok\n".repeat(260),
            "test unrelated ... ok\n".repeat(200),
        );
        let captured = command::Captured {
            bytes: stream.as_bytes().to_vec(),
            ..Default::default()
        };
        let diagnostic = command_preview(&captured, CommandPreview::Diagnostic);
        assert!(diagnostic.contains("budget_projection.rs:432:9"));
        assert!(diagnostic.contains(
            "left: reserved_tokens_without_receipt: 120\n right: reserved_tokens_without_receipt: 0"
        ));
        assert!(diagnostic.len() <= 2048);
        assert!(!command_preview(&captured, CommandPreview::Head).contains("projection.rs"));
        assert_eq!(captured.bytes, stream.as_bytes());
    }

    #[test]
    fn lookup_tools_distinguish_missing_scopes_from_empty_results() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("work");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir(root.join("empty")).unwrap();
        let outside = fixture.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("private.rs"), "").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("linked")).unwrap();
        std::fs::write(root.join("src/lib.rs"), "pub fn target() {}").unwrap();
        std::fs::write(root.join("README.md"), "").unwrap();
        assert!(
            std::process::Command::new("git")
                .args(["init", "-q", "--template="])
                .current_dir(&root)
                .status()
                .unwrap()
                .success()
        );
        let work = WorkControl::default();
        let workspace =
            Workspace::discover(&root, Some(&fixture.path().join("state")), &work).unwrap();

        let root_listing = WorkspaceTools::list_files(&workspace, None, &work).unwrap();
        assert!(root_listing.1.contains("src/lib.rs"));
        assert!(root_listing.1.contains("README.md"));
        for alias in ["", "."] {
            assert_eq!(
                WorkspaceTools::list_files(&workspace, Some(alias), &work).unwrap(),
                root_listing
            );
        }

        let (_, source) = WorkspaceTools::list_files(&workspace, Some("src"), &work).unwrap();
        assert!(source.contains("src/lib.rs"));
        assert!(!source.contains("README.md"));
        let (_, empty) = WorkspaceTools::list_files(&workspace, Some("empty"), &work).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&empty).unwrap()["paths"],
            serde_json::json!([])
        );
        for missing in ["null", r#"{"path": "."}"#, "src/missing"] {
            let failure = WorkspaceTools::list_files(&workspace, Some(missing), &work).unwrap_err();
            assert_eq!(failure.status, ToolStatus::Error);
            assert!(failure.output.contains("No workspace directory matches"));
            assert!(failure.output.contains("list_files with {}"));
        }
        let bad = WorkspaceTools::list_files(&workspace, Some("linked/child"), &work).unwrap_err();
        assert!(!bad.output.contains("private.rs"));
        for invalid in ["/", "..", "src/../README.md", ".git"] {
            assert!(WorkspaceTools::list_files(&workspace, Some(invalid), &work).is_err());
        }
        for valid in [None, Some(""), Some("."), Some("src"), Some("src/lib.rs")] {
            let (summary, output) =
                WorkspaceTools::search(&workspace, "target", valid, &work).unwrap();
            assert!(summary.starts_with("Matches: 1."), "{valid:?}: {summary}");
            assert!(output.contains("src/lib.rs"));
        }
        for valid in ["empty", "src/lib.rs"] {
            let (summary, _) =
                WorkspaceTools::search(&workspace, "absent", Some(valid), &work).unwrap();
            assert!(summary.starts_with("Matches: 0."));
        }
        for invalid in [
            "null",
            "{}",
            "src/missing",
            "linked",
            "linked/child",
            "..",
            ".git",
        ] {
            let failure =
                WorkspaceTools::search(&workspace, "target", Some(invalid), &work).unwrap_err();
            assert_eq!(failure.status, ToolStatus::Error);
            assert_eq!(failure.diagnostics[0].field, "path");
            assert!(failure.output.contains(r#""path":null"#));
            assert!(!failure.output.contains("private.rs"));
        }
    }

    #[test]
    fn an_empty_anchor_only_initializes_one_empty_file_once() {
        let edit = FileEdit {
            path: "app.py".into(),
            expected_sha256: sha256(b""),
            old: String::new(),
            new: "ready".into(),
        };
        assert_eq!(patch_file("", &[&edit]).unwrap(), "ready");
        assert!(patch_file(" ", &[&edit]).is_err());
        assert!(patch_file("ready", &[&edit]).is_err());
        assert!(patch_file("", &[&edit, &edit]).is_err());
        let noop = FileEdit {
            new: String::new(),
            ..edit
        };
        assert!(patch_file("", &[&noop]).is_err());
    }

    #[test]
    fn exact_patch_reports_multiple_matches_separately_from_absent_text() {
        let edit = FileEdit {
            path: "src/lib.rs".into(),
            expected_sha256: "current".into(),
            old: "same".into(),
            new: "changed".into(),
        };
        let ambiguous = patch_file("same same", &[&edit]).unwrap_err();
        assert_eq!(
            ambiguous.diagnostics[0].code,
            DiagnosticCode::AmbiguousPatchAnchor
        );
        let absent = patch_file("different", &[&edit]).unwrap_err();
        assert_eq!(absent.diagnostics[0].code, DiagnosticCode::InvalidArguments);
        assert_eq!(patch_file("one same", &[&edit]).unwrap(), "one changed");
    }
}
