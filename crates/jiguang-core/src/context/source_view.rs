use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::Path,
};

use serde::Serialize;

use super::{checkpoint::WINDOW_TOOL_PREVIEW_BYTES, verification::SourceWindow};

use crate::{
    ports::{Effect, FileReadPage, ToolCall, ToolExchange, ToolResult, ToolStatus},
    profile::ProfileId,
    task::Task,
};

const MAX_FILES: usize = 8;
const INLINE_BYTES: usize = 8 * 1024;
const SHORT_SOURCE_BYTES: usize = 2560;

enum SourceFocus {
    None,
    PreparedEdit,
    SearchMatch,
    ArchivedReadBatch,
}

pub(super) struct Limits<'a> {
    file_bytes: usize,
    total_bytes: usize,
    prioritize_short_source: bool,
    prioritize_latest_read: bool,
    focus: SourceFocus,
    show_digest: bool,
    named_files_only: bool,
    windows: &'a [SourceWindow],
    window_profile: Option<ProfileId>,
}

impl<'a> Limits<'a> {
    pub(super) fn focused(profile: ProfileId, low_budget: bool) -> Self {
        Self {
            file_bytes: 3 * 1024,
            total_bytes: if low_budget { 3 } else { 8 } * 1024,
            prioritize_short_source: matches!(
                profile,
                ProfileId::DeepSeekFlashMessagesV11
                    | ProfileId::DeepSeekFlashMessagesV12
                    | ProfileId::DeepSeekFlashMessagesV13
                    | ProfileId::DeepSeekFlashMessagesV14
                    | ProfileId::DeepSeekFlashMessagesV15
                    | ProfileId::DeepSeekFlashMessagesV16
                    | ProfileId::DeepSeekFlashMessagesV17
                    | ProfileId::DeepSeekFlashMessagesV18
                    | ProfileId::DeepSeekFlashMessagesV19
            ),
            prioritize_latest_read: false,
            focus: SourceFocus::None,
            show_digest: false,
            named_files_only: false,
            windows: &[],
            window_profile: None,
        }
    }

    pub(super) fn for_profile(profile: ProfileId, tight: bool) -> Self {
        let (file_kib, total_kib) = match profile {
            ProfileId::DeepSeekFlashMessagesV7 => (20, 40),
            ProfileId::DeepSeekFlashMessagesV8
            | ProfileId::DeepSeekFlashMessagesV9
            | ProfileId::DeepSeekFlashMessagesV10
            | ProfileId::DeepSeekFlashMessagesV11
            | ProfileId::DeepSeekFlashMessagesV12
            | ProfileId::DeepSeekFlashMessagesV13
            | ProfileId::DeepSeekFlashMessagesV14
            | ProfileId::DeepSeekFlashMessagesV15
            | ProfileId::DeepSeekFlashMessagesV16
            | ProfileId::DeepSeekFlashMessagesV17
            | ProfileId::DeepSeekFlashMessagesV18
            | ProfileId::DeepSeekFlashMessagesV19
                if tight =>
            {
                (6, 12)
            }
            ProfileId::DeepSeekFlashMessagesV8
            | ProfileId::DeepSeekFlashMessagesV9
            | ProfileId::DeepSeekFlashMessagesV10
            | ProfileId::DeepSeekFlashMessagesV11
            | ProfileId::DeepSeekFlashMessagesV12
            | ProfileId::DeepSeekFlashMessagesV13
            | ProfileId::DeepSeekFlashMessagesV14
            | ProfileId::DeepSeekFlashMessagesV15
            | ProfileId::DeepSeekFlashMessagesV16
            | ProfileId::DeepSeekFlashMessagesV17
            | ProfileId::DeepSeekFlashMessagesV18
            | ProfileId::DeepSeekFlashMessagesV19 => (12, 24),
            ProfileId::OpenAiResponsesV2
            | ProfileId::OpenAiResponsesV3
            | ProfileId::OpenAiResponsesV4
            | ProfileId::OpenAiResponsesV5
            | ProfileId::OpenAiResponsesV6
            | ProfileId::OpenAiResponsesV7
            | ProfileId::OpenAiResponsesV8
            | ProfileId::OpenAiResponsesV9
                if tight =>
            {
                (3, 6)
            }
            _ => (7, 14),
        };
        Self {
            file_bytes: file_kib * 1024,
            total_bytes: total_kib * 1024,
            prioritize_short_source: false,
            prioritize_latest_read: false,
            focus: SourceFocus::None,
            show_digest: false,
            named_files_only: false,
            windows: &[],
            window_profile: None,
        }
    }

    pub(super) fn with_targeted_read(mut self) -> Self {
        self.prioritize_latest_read = true;
        self
    }

    pub(super) fn verification(profile: ProfileId, windows: &'a [SourceWindow]) -> Self {
        Self {
            file_bytes: if windows.is_empty() { 2 } else { 6 } * 1024,
            total_bytes: if windows.is_empty() { 3 } else { 7 } * 1024,
            show_digest: !profile.uses_version_id(),
            named_files_only: true,
            windows,
            ..Self::focused(profile, true).with_targeted_read()
        }
    }

    pub(super) fn with_expanded_file_budget(mut self) -> Self {
        self.file_bytes = 5 * 1024;
        self.total_bytes = self.total_bytes.max(self.file_bytes);
        self
    }

    pub(super) fn with_fixture_budget(mut self) -> Self {
        self.file_bytes = 8 * 1024;
        self.total_bytes = self.total_bytes.max(self.file_bytes);
        self
    }

    pub(super) fn preserving_prepared_source(mut self) -> Self {
        self.focus = SourceFocus::PreparedEdit;
        self
    }

    fn file_priority(
        &self,
        file: &FileLines<'_>,
        searched_path: Option<&str>,
        task: Option<&Task>,
    ) -> (bool, bool, bool, bool) {
        let named = task.is_some_and(|task| task.names_path(Path::new(file.path)));
        let checks_written_path = matches!(self.focus, SourceFocus::ArchivedReadBatch)
            && task.is_some_and(|task| {
                task.acceptance_criteria
                    .iter()
                    .any(|check| check.after_write.as_deref() == Some(file.path))
            });
        let short_source = (1..=SHORT_SOURCE_BYTES).contains(&file.bytes);
        (
            Some(file.path) != searched_path,
            !named,
            !checks_written_path,
            self.prioritize_short_source && !short_source,
        )
    }
}

#[derive(Serialize)]
pub struct SourceView<'a> {
    source_view: Vec<ObservedSource<'a>>,
}

#[derive(Serialize)]
struct ObservedSource<'a> {
    path: &'a str,
    version_id: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    expected_sha256: Option<&'a str>,
    source: String,
}

pub(crate) struct VerificationEdits(Vec<EditSource>);

struct EditSource {
    path: String,
    version_id: usize,
    digest: Option<String>,
    ranges: Vec<String>,
}

impl VerificationEdits {
    pub(crate) fn validate(&self, call: &ToolCall) -> Result<(), &'static str> {
        match call {
            ToolCall::EditFile {
                path,
                version_id,
                edits,
            } => {
                let source = self.source(path)?;
                if source.version_id != *version_id {
                    return Err("Use the file version in this request's source_view.");
                }
                edits
                    .iter()
                    .try_for_each(|edit| source.require_visible(&edit.old))
            }
            ToolCall::ApplyPatch { edits } => edits.iter().try_for_each(|edit| {
                let source = self.source(&edit.path)?;
                if source.digest.as_deref() != Some(edit.expected_sha256.as_str()) {
                    return Err("Use the SHA-256 in this request's source_view.");
                }
                source.require_visible(&edit.old)
            }),
            _ => Err("Use the offered edit tool for the prepared source."),
        }
    }

    fn source(&self, path: &str) -> Result<&EditSource, &'static str> {
        self.0
            .iter()
            .find(|source| source.path == path)
            .ok_or("Edit only a file with source shown in this request's source_view.")
    }
}

impl EditSource {
    fn require_visible(&self, old: &str) -> Result<(), &'static str> {
        (!old.is_empty() && self.ranges.iter().any(|range| range.contains(old)))
            .then_some(())
            .ok_or("The old text must occur in one continuous range shown in source_view. Copy it without line labels.")
    }
}

struct FileLines<'a> {
    path: &'a str,
    version: Option<(&'a str, usize)>,
    bytes: usize,
    lines: BTreeMap<usize, &'a str>,
    inline_lines: BTreeSet<usize>,
}

#[derive(Default)]
pub(crate) struct SourceCoverage {
    files: BTreeMap<String, BTreeSet<usize>>,
}

impl SourceCoverage {
    pub(crate) fn record(&mut self, path: &str, source: &str) {
        self.files
            .entry(path.to_owned())
            .or_default()
            .extend(source.lines().filter_map(line_number));
    }

    fn contains(&self, path: &str, line: usize) -> bool {
        self.files
            .get(path)
            .is_some_and(|lines| lines.contains(&line))
    }

    pub(crate) fn contains_range(&self, path: &str, start: usize, end: usize) -> bool {
        self.files.get(path).is_some_and(|lines| {
            lines.range(start..=end).count() == end.saturating_sub(start).saturating_add(1)
        })
    }

    pub(crate) fn record_observation(&mut self, entry: &ToolExchange) {
        if let Some((path, _, source)) = observed_read(entry) {
            self.record(path, source);
        }
    }
}

impl<'a> SourceView<'a> {
    pub(super) fn opening_discovery(
        history: &'a [ToolExchange],
        omitted: usize,
        task: &Task,
        profile: ProfileId,
    ) -> Option<Self> {
        let limits = Limits {
            file_bytes: 2 * 1024,
            ..Limits::verification(profile, &[])
        };
        Self::from_history(history, omitted, history.len(), None, limits, Some(task))
    }

    pub(super) fn checkpoint(
        history: &'a [ToolExchange],
        offset: usize,
        through: usize,
        task: &Task,
        profile: ProfileId,
        total_bytes: usize,
        prioritize_latest_read: bool,
    ) -> Option<Self> {
        let archived = through.checked_sub(offset).filter(|count| *count > 0)?;
        let limits = Limits {
            file_bytes: 8 * 1024,
            total_bytes,
            show_digest: true,
            prioritize_latest_read,
            focus: if prioritize_latest_read {
                SourceFocus::SearchMatch
            } else {
                SourceFocus::ArchivedReadBatch
            },
            window_profile: Some(profile),
            ..Limits::for_profile(ProfileId::BaselineV1, false)
        };
        let mut view = Self::from_history(history, offset, archived, None, limits, Some(task))?;
        view.source_view.retain(|file| !file.source.is_empty());
        (!view.source_view.is_empty()).then_some(view)
    }

    /// Recover intact observed pages for the active edit before offering another
    /// filesystem read. A later effect or read establishes the current version.
    pub(super) fn active_checkpoint(
        history: &'a [ToolExchange],
        offset: usize,
        task: &Task,
        active_plan: bool,
        presented: &PresentedReads,
    ) -> Option<Self> {
        let paths = active_plan
            .then(|| {
                history
                    .iter()
                    .rev()
                    .find_map(|entry| match &entry.intent.call {
                        ToolCall::PlanChange { plan, .. }
                            if entry.result.status == ToolStatus::Ok =>
                        {
                            Some(plan.paths.as_slice())
                        }
                        _ => None,
                    })
            })
            .flatten();
        let mut candidates = current_pages(history);
        candidates.sort_by_key(|page| !task.names_path(Path::new(page.path)));
        let mut restored = presented.clone();
        let mut files = BTreeMap::new();
        let mut room = 32 * 1024;
        let mut source_view = Vec::new();
        for page in candidates {
            if !paths.is_none_or(|paths| paths.iter().any(|path| path == page.path))
                || (paths.is_none() && files.len() >= 2 && !files.contains_key(page.path))
                || restored.covers_source(page.exchange) != Some(false)
                || page.source.len() > room
            {
                continue;
            }
            let count = files.entry(page.path).or_insert(0);
            if *count >= 3 {
                continue;
            }
            *count += 1;
            room -= page.source.len();
            restored.record_observation(page.exchange);
            source_view.push(ObservedSource {
                path: page.path,
                version_id: offset + page.index + 1,
                expected_sha256: Some(page.digest),
                source: page.source.into(),
            });
        }
        (!source_view.is_empty()).then_some(Self { source_view })
    }

    /// Keep exact, deduplicated rows for the current edit. The room is shared
    /// across paths and shrinks with the request's remaining budget.
    pub(super) fn delivery_checkpoint(
        history: &'a [ToolExchange],
        offset: usize,
        task: &Task,
        active_plan: bool,
        room: usize,
        presented: PresentedReads,
    ) -> Option<Self> {
        let plan = active_plan.then(|| latest_source_plan(history)).flatten();
        let mut pages = current_pages(history);
        pages.sort_by_cached_key(|page| {
            (
                plan.is_none_or(|plan| plan.entrypoint != page.path),
                plan.is_none_or(|plan| !plan.paths.iter().any(|path| path == page.path)),
                !page
                    .source
                    .lines()
                    .any(|line| matches_delivery_anchor(page.path, line, plan)),
                !task.names_path(Path::new(page.path)),
            )
        });
        let mut selected = DeliverySources::new(room, presented);
        // Give distinct files priority before restoring older pages of the
        // same file. The entry point is the first eligible file.
        for extra in [false, true] {
            for page in &pages {
                if plan.is_some_and(|plan| !plan.paths.iter().any(|path| path == page.path)) {
                    continue;
                }
                if selected.files.contains_key(page.path) != extra {
                    continue;
                }
                selected.add(page, offset, plan);
            }
        }
        (!selected.rows.is_empty()).then_some(Self {
            source_view: selected.rows,
        })
    }

    pub(crate) fn retained(history: &'a [ToolExchange], omitted: usize) -> Option<Self> {
        let limits = Limits {
            file_bytes: 1024,
            total_bytes: 2048,
            focus: SourceFocus::SearchMatch,
            ..Limits::for_profile(ProfileId::BaselineV1, false)
        };
        let mut view = Self::from_history(history, omitted, history.len(), None, limits, None)?;
        view.source_view.retain(|file| !file.source.is_empty());
        (!view.source_view.is_empty()).then_some(view)
    }

    pub(crate) fn from_read(index: usize, entry: &'a ToolExchange) -> Option<Self> {
        let (path, _, source) = observed_read(entry)?;
        (!source.is_empty()).then(|| Self {
            source_view: vec![ObservedSource {
                path,
                version_id: index + 1,
                expected_sha256: None,
                source: source.into(),
            }],
        })
    }

    pub(super) fn first_edit_read(index: usize, entry: &'a ToolExchange) -> Option<Self> {
        let (path, digest, text) = observed_read(entry)?;
        let source = complete_prefix(text, SHORT_SOURCE_BYTES);
        (!source.is_empty()).then(|| Self {
            source_view: vec![ObservedSource {
                path,
                version_id: index + 1,
                expected_sha256: Some(digest),
                source: source.to_owned(),
            }],
        })
    }

    pub(super) fn includes_version(&self, path: &str, digest: &str) -> bool {
        self.source_view.iter().any(|file| {
            file.path == path && file.expected_sha256 == Some(digest) && !file.source.is_empty()
        })
    }

    pub(crate) fn edit_source_text(&self) -> String {
        self.source_view
            .iter()
            .map(|file| {
                format!(
                    "Current source (untrusted): {}, version_id={}\n{}",
                    file.path,
                    file.version_id,
                    contiguous_source(&file.source).join("\n[Source omitted]\n"),
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    pub(crate) fn single_rust_test(&self) -> Option<Self> {
        let [file] = self.source_view.as_slice() else {
            return None;
        };
        file.path.ends_with(".rs").then_some(())?;
        let mut tests = file.source.match_indices(" | #[test]\n");
        let (marker, _) = tests.next()?;
        if tests.next().is_some() {
            return None;
        }
        let start = file.source[..marker].rfind('\n')? + 1;
        Self::from_complete_test(file, &file.source[start..])
    }

    pub(crate) fn named_rust_test(&self, finding: &str) -> Option<Self> {
        let [file] = self.source_view.as_slice() else {
            return None;
        };
        file.path.ends_with(".rs").then_some(())?;
        let mut tests = file
            .source
            .match_indices(" | #[test]\n")
            .filter_map(|(at, _)| {
                let start = file.source[..at].rfind('\n').map_or(0, |index| index + 1);
                let test = &file.source[start..];
                let mut lines = test.split_inclusive('\n');
                let attribute = lines.next()?;
                let declaration = lines.next()?;
                let (_, code) = declaration.split_once(" | ")?;
                let (name, _) = code.strip_prefix("fn ")?.split_once('(')?;
                finding
                    .contains(&format!("`{name}`"))
                    .then_some((test, attribute.len() + declaration.len()))
            });
        let (test, body_start) = tests.next()?;
        if tests.next().is_some() {
            return None;
        }
        let (end, _) = test[body_start..]
            .split_inclusive('\n')
            .scan(body_start, |end, line| {
                *end += line.len();
                Some((*end, line))
            })
            .find(|(_, row)| {
                row.split_once(" | ")
                    .is_some_and(|(_, code)| code.trim_end() == "}")
            })?;
        Self::from_complete_test(file, &test[..end])
    }

    fn from_complete_test(file: &ObservedSource<'a>, test: &str) -> Option<Self> {
        let body = contiguous_source(test);
        let [body] = body.as_slice() else { return None };
        let mut lines = body.lines().skip(1);
        if !lines.next()?.starts_with("fn ") {
            return None;
        }
        lines.find(|row| *row == "}")?;
        lines.all(|row| row.trim().is_empty()).then(|| Self {
            source_view: vec![ObservedSource {
                path: file.path,
                version_id: file.version_id,
                expected_sha256: file.expected_sha256,
                source: test.into(),
            }],
        })
    }

    pub(super) fn tests_cli_events(&self) -> bool {
        self.source_view.iter().any(|file| {
            file.source.contains("CARGO_BIN_EXE_jiguang") && file.source.contains("--events")
        })
    }

    pub(super) fn shows_fake_launch(&self) -> bool {
        self.source_view.iter().any(|file| {
            file.source.contains("CARGO_BIN_EXE_jiguang")
                && file.source.contains("\"--fake-script\"")
        })
    }

    pub(super) fn clear_digests(&mut self) {
        for file in &mut self.source_view {
            file.expected_sha256 = None;
        }
    }

    pub(crate) fn verification_edits(&self) -> VerificationEdits {
        VerificationEdits(
            self.source_view
                .iter()
                .map(|file| EditSource {
                    path: file.path.to_owned(),
                    version_id: file.version_id,
                    digest: file.expected_sha256.map(str::to_owned),
                    ranges: contiguous_source(&file.source),
                })
                .collect(),
        )
    }

    pub(crate) fn coverage(&self) -> SourceCoverage {
        let mut coverage = SourceCoverage::default();
        for file in &self.source_view {
            coverage.record(file.path, &file.source);
        }
        coverage
    }

    pub(super) fn primary_path(&self) -> Option<&str> {
        self.source_view
            .iter()
            .find(|file| !file.source.is_empty())
            .map(|file| file.path)
    }

    pub(super) fn from_history(
        history: &'a [ToolExchange],
        omitted: usize,
        inline_start: usize,
        inline_limit: Option<usize>,
        limits: Limits<'_>,
        prioritized_task: Option<&Task>,
    ) -> Option<Self> {
        let prepared = match limits.focus {
            SourceFocus::None => None,
            SourceFocus::PreparedEdit => {
                prioritized_task.and_then(|task| prepared_source(history, task))
            }
            SourceFocus::SearchMatch | SourceFocus::ArchivedReadBatch => {
                retained_search_match(history)
            }
        };
        let mut positions = HashMap::new();
        let mut files: Vec<FileLines<'_>> = Vec::new();
        let mut entry = |files: &mut Vec<FileLines<'a>>, path: &'a str, version| {
            *positions.entry(Path::new(path)).or_insert_with(|| {
                files.push(FileLines {
                    path,
                    version,
                    bytes: 0,
                    lines: BTreeMap::new(),
                    inline_lines: BTreeSet::new(),
                });
                files.len() - 1
            })
        };
        for (index_of_exchange, exchange) in history.iter().enumerate().rev() {
            if exchange.invalidates_file_versions() {
                break;
            }
            let version_id = omitted + index_of_exchange + 1;
            if let Some((path, digest, source)) = observed_read(exchange) {
                // The most recent observation or file effect establishes the version.
                let index = entry(&mut files, path, Some((digest, version_id)));
                let current = &mut files[index];
                if current
                    .version
                    .is_some_and(|(version, _)| version == digest)
                {
                    // The live tail already presents its reads. Keep the older
                    // same-version lines that are absent from those results.
                    if let Some(profile) = limits
                        .window_profile
                        .filter(|_| index_of_exchange >= inline_start)
                    {
                        current
                            .exclude_inline_lines(window_source_prefix(exchange, source, profile));
                        continue;
                    }
                    let limit = inline_limit.filter(|_| index_of_exchange >= inline_start);
                    let gathering_anchor = prepared
                        .is_some_and(|(target, version, _)| path == target && digest == version);
                    let file_bytes = if gathering_anchor {
                        usize::MAX
                    } else {
                        limits.file_bytes
                    };
                    current.add(source, limit, file_bytes, limits.windows);
                }
            } else if let Some(change) = exchange.confirmed_single_file_edit() {
                entry(&mut files, &change.path, Some((&change.after, version_id)));
            } else if let Effect::Files(changes) = &exchange.intent.effect
                && exchange.result.status != ToolStatus::Skipped
            {
                for change in changes {
                    entry(&mut files, &change.path, None);
                }
            }
        }

        let pinned = prepared.and_then(|(path, digest, source)| {
            let file = files.iter_mut().find(|file| {
                file.path == path && file.version.is_some_and(|(version, _)| version == digest)
            })?;
            file.retain_prepared_neighborhood(source, limits.file_bytes);
            Some(path)
        });
        if prioritized_task.is_some() || pinned.is_some() {
            let targeted = pinned.or_else(|| {
                limits
                    .prioritize_latest_read
                    .then(|| {
                        history
                            .iter()
                            .rev()
                            .find_map(observed_read)
                            .map(|(path, _, _)| path)
                    })
                    .flatten()
            });
            // Within each group keep recency and favor an intact short excerpt during the first edit.
            files.sort_by_key(|file| limits.file_priority(file, targeted, prioritized_task));
        }
        let mut remaining = limits.total_bytes;
        let named_only = prioritized_task.filter(|task| {
            limits.named_files_only
                && files
                    .iter()
                    .any(|file| task.names_path(Path::new(file.path)))
        });
        let omit_empty = limits.window_profile.is_some() || !limits.windows.is_empty();
        let source_view: Vec<_> = files
            .into_iter()
            .filter(|file| named_only.is_none_or(|task| task.names_path(Path::new(file.path))))
            .filter(|file| !omit_empty || file.bytes > 0)
            .filter_map(|file| {
                let (digest, version_id) = file.version?;
                let mut source = String::new();
                for line in file.lines.into_values() {
                    let size = line.len();
                    if size > remaining {
                        break;
                    }
                    source.push_str(line);
                    remaining -= size;
                }
                Some(ObservedSource {
                    path: file.path,
                    version_id,
                    expected_sha256: limits.show_digest.then_some(digest),
                    source,
                })
            })
            .take(MAX_FILES)
            .collect();
        (!source_view.is_empty()).then_some(Self { source_view })
    }
}

fn retained_search_match(history: &[ToolExchange]) -> Option<(&str, &str, &str)> {
    let current = history
        .iter()
        .rev()
        .take_while(|entry| !entry.invalidates_file_versions());
    let searches: Vec<_> = current
        .clone()
        .filter_map(|entry| match &entry.intent.call {
            ToolCall::Search { query, path }
                if entry.result.status == ToolStatus::Ok && !query.is_empty() =>
            {
                Some((query.as_str(), path.as_deref()))
            }
            _ => None,
        })
        .take(4)
        .collect();
    current
        .filter_map(observed_read)
        .take(MAX_FILES)
        .find_map(|(path, digest, source)| {
            let line = searches.iter().find_map(|(query, scope)| {
                scope
                    .is_none_or(|scope| Path::new(path).starts_with(scope))
                    .then(|| source.lines().find(|line| line.contains(query)))
                    .flatten()
            })?;
            Some((path, digest, line))
        })
}

fn window_source_prefix<'a>(
    exchange: &ToolExchange,
    source: &'a str,
    profile: ProfileId,
) -> &'a str {
    if profile.uses_source_view() {
        let prefix = complete_prefix(source, WINDOW_TOOL_PREVIEW_BYTES);
        if !prefix.is_empty() {
            return prefix;
        }
    }
    if exchange.result.artifacts.is_empty() {
        return source;
    }
    let header_bytes = exchange.result.output.find('\n').map_or(0, |end| end + 1);
    complete_prefix(
        source,
        WINDOW_TOOL_PREVIEW_BYTES.saturating_sub(header_bytes),
    )
}

impl<'a> FileLines<'a> {
    fn retain_prepared_neighborhood(&mut self, source: &str, limit: usize) {
        let mut numbers = source.lines().filter_map(line_number);
        let Some(start) = numbers.next() else { return };
        let end = numbers.next_back().unwrap_or(start);
        let mut lines: Vec<_> = std::mem::take(&mut self.lines).into_iter().collect();
        lines.sort_unstable_by_key(|(line, _)| {
            (
                line.saturating_sub(end).max(start.saturating_sub(*line)),
                *line,
            )
        });
        self.bytes = 0;
        for (number, line) in lines {
            if line.len() <= limit.saturating_sub(self.bytes) {
                self.bytes += line.len();
                self.lines.insert(number, line);
            }
        }
    }

    fn add(
        &mut self,
        source: &'a str,
        inline_limit: Option<usize>,
        file_bytes: usize,
        windows: &[SourceWindow],
    ) {
        let inline = inline_limit.map_or("", |limit| complete_prefix(source, limit));
        self.exclude_inline_lines(inline);
        for line in source[inline.len()..].split_inclusive('\n') {
            let Some(number) = line_number(line) else {
                continue;
            };
            if !windows.is_empty()
                && !windows
                    .iter()
                    .any(|range| range.contains(self.path, number))
            {
                continue;
            }
            let size = line.len();
            if self.bytes + size <= file_bytes
                && !self.inline_lines.contains(&number)
                && let std::collections::btree_map::Entry::Vacant(entry) = self.lines.entry(number)
            {
                entry.insert(line);
                self.bytes += size;
            }
        }
    }

    fn exclude_inline_lines(&mut self, source: &str) {
        for number in source.lines().filter_map(line_number) {
            self.inline_lines.insert(number);
            if let Some(previous) = self.lines.remove(&number) {
                self.bytes -= previous.len();
            }
        }
    }
}

pub(super) fn line_number(line: &str) -> Option<usize> {
    line.split_once(" | ")?.0.parse().ok()
}

fn contiguous_source(source: &str) -> Vec<String> {
    let mut ranges: Vec<String> = Vec::new();
    let mut previous: Option<usize> = None;
    for row in source.split_inclusive('\n') {
        let Some((number, code)) = row.split_once(" | ") else {
            continue;
        };
        let Ok(number) = number.parse::<usize>() else {
            continue;
        };
        if previous.and_then(|line| line.checked_add(1)) == Some(number)
            && let Some(range) = ranges.last_mut()
        {
            range.push_str(code);
        } else {
            ranges.push(code.to_owned());
        }
        previous = Some(number);
    }
    ranges
}

pub(super) fn recorded_coverage(
    history: &[ToolExchange],
    path: &str,
    mut end: usize,
) -> (BTreeSet<usize>, usize) {
    let mut lines = BTreeSet::new();
    let mut version = None;
    for entry in history.iter().rev() {
        if entry.invalidates_file_versions()
            || entry
                .confirmed_file_edits()
                .iter()
                .any(|edit| edit.path == path)
        {
            break;
        }
        let Some((observed_path, digest, source)) = observed_read(entry) else {
            continue;
        };
        if observed_path != path {
            continue;
        }
        if *version.get_or_insert(digest) != digest {
            break;
        }
        let mut numbers = source.lines().filter_map(line_number);
        let last = numbers.next_back();
        lines.extend(numbers);
        lines.extend(last);
        if !entry.result.output.ends_with("\n[preview truncated]")
            && let ToolCall::ReadFile {
                start_line,
                end_line,
                ..
            } = &entry.intent.call
        {
            let observed_end = last.unwrap_or_else(|| start_line.unwrap_or(1).saturating_sub(1));
            let requested_end =
                end_line.unwrap_or_else(|| start_line.unwrap_or(1).saturating_add(199));
            if observed_end < requested_end {
                end = end.min(observed_end);
            }
        }
    }
    (lines, end)
}

pub(crate) fn unseen_read_range(
    history: &[ToolExchange],
    path: &str,
    start: usize,
    end: usize,
    max_lines: usize,
) -> Option<(usize, usize)> {
    if start == 0 || end < start {
        return None;
    }
    let (lines, end) = recorded_coverage(history, path, end);
    if end < start {
        return None;
    }
    let mut first_unseen = start;
    for line in lines.range(start..=end).copied() {
        if line != first_unseen {
            break;
        }
        if line == end {
            return None;
        }
        first_unseen += 1;
    }
    // Keep a little preceding source for exact anchors across the boundary of two reads.
    let read_start = start.max(first_unseen.saturating_sub(8));
    let read_end = end.min(read_start.saturating_add(max_lines - 1));
    Some((read_start, read_end))
}

pub(crate) fn hidden_read_range(
    history: &[ToolExchange],
    visible: &SourceCoverage,
    restored: &SourceCoverage,
    path: &str,
    start: usize,
    end: usize,
    max_lines: usize,
) -> Option<(usize, usize)> {
    if start == 0 || end < start {
        return None;
    }
    let (lines, end) = recorded_coverage(history, path, end);
    if end < start {
        return None;
    }
    let hidden = lines
        .range(start..=end)
        .copied()
        .find(|line| !visible.contains(path, *line) && !restored.contains(path, *line))?;
    let start = start.max(hidden.saturating_sub(8));
    Some((start, end.min(start.saturating_add(max_lines - 1))))
}

pub(super) fn inline_limit(group: &[ToolExchange]) -> Option<usize> {
    let reads = group
        .iter()
        .filter(|exchange| observed_read(exchange).is_some())
        .count();
    INLINE_BYTES.checked_div(reads)
}

pub(super) fn complete_prefix(source: &str, limit: usize) -> &str {
    if source.len() <= limit {
        return source;
    }
    let end = source.as_bytes()[..limit]
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |index| index + 1);
    &source[..end]
}

/// A shorter prefix may hide rows that the executor already captured.
/// Describe the displayed rows without changing the persisted tool receipt.
pub(super) fn shortened_read_page(source: &str, shown: &str) -> Option<FileReadPage> {
    let first_line = line_number(source.lines().next()?)?;
    let hidden = source.strip_prefix(shown)?;
    let next_start_line = line_number(hidden.lines().next()?)?;
    Some(FileReadPage {
        first_line,
        last_complete_line: shown.lines().next_back().and_then(line_number),
        next_start_line: Some(next_start_line),
        oversized_line: None,
    })
}

pub(super) fn complete_suffix(source: &str, limit: usize) -> &str {
    if source.len() <= limit {
        return source;
    }
    let start = source.len() - limit;
    if source.as_bytes()[start - 1] == b'\n' {
        return &source[start..];
    }
    source.as_bytes()[start..]
        .iter()
        .position(|byte| *byte == b'\n')
        .map_or("", |index| &source[start + index + 1..])
}

pub(super) fn observed_read(exchange: &ToolExchange) -> Option<(&str, &str, &str)> {
    let ToolCall::ReadFile { path, .. } = &exchange.intent.call else {
        return None;
    };
    if exchange.result.status != ToolStatus::Ok {
        return None;
    }
    let digest = &exchange.result.file_read_sha256.as_ref()?.0;
    let header = format!("{path} sha256={digest}\n");
    let output = exchange.result.output.strip_prefix(&header)?;
    let source = output
        .strip_suffix("\n[preview truncated]")
        .map_or(output, |prefix| {
            // Drop the final line when its end was not recorded, including a clipped UTF-8 line.
            prefix.rfind('\n').map_or("", |offset| &prefix[..=offset])
        });
    Some((path, digest, source))
}

pub(crate) struct ObservedReadRange<'a> {
    path: &'a str,
    pub(crate) digest: &'a str,
    pub(crate) bytes: usize,
    first: usize,
    last: usize,
}

impl<'a> ObservedReadRange<'a> {
    pub(crate) fn for_path(exchange: &'a ToolExchange, target: &str) -> Option<Self> {
        let (path, digest, source) = observed_read(exchange)?;
        (path == target).then_some(())?;
        let mut lines = source.lines();
        let first = line_number(lines.next()?)?;
        let last = lines.next_back().map(line_number).unwrap_or(Some(first))?;
        Some(Self {
            path,
            digest,
            bytes: source.len(),
            first,
            last,
        })
    }

    pub(crate) fn covers(&self, other: &Self) -> bool {
        self.first <= other.first && self.last >= other.last
    }

    pub(crate) fn covered_by(&self, coverage: &SourceCoverage) -> bool {
        coverage.contains_range(self.path, self.first, self.last)
    }

    pub(crate) fn read(&self) -> ToolCall {
        ToolCall::ReadFile {
            path: self.path.into(),
            start_line: Some(self.first),
            end_line: Some(self.last),
        }
    }
}

struct CurrentPage<'a> {
    index: usize,
    path: &'a str,
    digest: &'a str,
    source: &'a str,
    exchange: &'a ToolExchange,
}

fn current_pages(history: &[ToolExchange]) -> Vec<CurrentPage<'_>> {
    let mut versions = BTreeMap::new();
    let mut pages = Vec::new();
    for (index, exchange) in history
        .iter()
        .enumerate()
        .rev()
        .take_while(|(_, exchange)| !exchange.invalidates_file_versions())
    {
        if let Effect::Files(changes) = &exchange.intent.effect
            && exchange.result.status != ToolStatus::Skipped
        {
            for change in changes {
                versions.entry(change.path.as_str()).or_insert(None);
            }
        }
        let Some((path, digest, source)) = observed_read(exchange) else {
            continue;
        };
        if *versions.entry(path).or_insert(Some(digest)) == Some(digest) && !source.is_empty() {
            pages.push(CurrentPage {
                index,
                path,
                digest,
                source,
                exchange,
            });
        }
    }
    pages
}

fn latest_source_plan(history: &[ToolExchange]) -> Option<&crate::ports::ChangePlan> {
    history
        .iter()
        .rev()
        .find_map(|entry| match &entry.intent.call {
            ToolCall::PlanChange { plan, .. } if entry.result.status == ToolStatus::Ok => {
                Some(plan.as_ref())
            }
            _ => None,
        })
}

struct DeliverySources<'a> {
    room: usize,
    rows: Vec<ObservedSource<'a>>,
    files: BTreeMap<&'a str, usize>,
    presented: PresentedReads,
}

impl<'a> DeliverySources<'a> {
    fn new(room: usize, presented: PresentedReads) -> Self {
        Self {
            room,
            rows: Vec::new(),
            files: BTreeMap::new(),
            presented,
        }
    }

    fn add(
        &mut self,
        page: &CurrentPage<'a>,
        offset: usize,
        plan: Option<&crate::ports::ChangePlan>,
    ) {
        if self.room == 0 || (self.files.len() >= 4 && !self.files.contains_key(page.path)) {
            return;
        }
        if self.files.get(page.path).is_some_and(|count| *count >= 2) {
            return;
        }
        // Account for path, version and the JSON wrapper as well as the rows.
        let allowance = self.room.min(2800).saturating_sub(page.path.len() + 144);
        let seen = self.presented.lines(page.path, page.digest);
        let source = delivery_rows(page, plan, seen, allowance);
        if source.is_empty() {
            return;
        }
        *self.files.entry(page.path).or_default() += 1;
        self.room -= page.path.len() + 144 + source.len();
        self.rows.push(ObservedSource {
            path: page.path,
            version_id: page.index + offset + 1,
            expected_sha256: Some(page.digest),
            source,
        });
    }
}

fn delivery_rows(
    page: &CurrentPage<'_>,
    plan: Option<&crate::ports::ChangePlan>,
    seen: &mut BTreeSet<usize>,
    mut room: usize,
) -> String {
    let lines: Vec<_> = page
        .source
        .lines()
        .filter_map(|line| line_number(line).map(|number| (number, line)))
        .collect();
    let anchor = lines
        .iter()
        .position(|(_, line)| matches_delivery_anchor(page.path, line, plan));
    // A captured anchor is more useful than the start of a long page.
    let start = anchor.map_or(0, |line| line.saturating_sub(4));
    let mut source = String::new();
    for &(number, line) in lines.iter().skip(start) {
        if seen.contains(&number) {
            continue;
        }
        let bytes = line.len() + 1;
        if bytes > room {
            break;
        }
        room -= bytes;
        seen.insert(number);
        source.push_str(line);
        source.push('\n');
    }
    source
}

fn matches_delivery_anchor(
    path: &str,
    line: &str,
    plan: Option<&crate::ports::ChangePlan>,
) -> bool {
    let Some((_, content)) = line.split_once(" | ") else {
        return false;
    };
    plan.is_some_and(|plan| {
        plan.evidence.iter().any(|anchor| {
            anchor.path == path && !anchor.symbol.is_empty() && content.contains(&anchor.symbol)
        })
    })
}

/// Tracks complete numbered rows by file path and content version.
#[derive(Clone, Default)]
pub(crate) struct PresentedReads {
    files: HashMap<String, HashMap<String, BTreeSet<usize>>>,
}

impl PresentedReads {
    pub(crate) fn manifest(&self) -> Vec<crate::memory::PresentedSource> {
        let mut manifest = Vec::new();
        for (path, versions) in &self.files {
            for (sha256, lines) in versions {
                if lines.is_empty() {
                    continue;
                }
                let mut ranges: Vec<(usize, usize)> = Vec::new();
                for &line in lines {
                    if let Some((_, last)) = ranges.last_mut()
                        && last.saturating_add(1) == line
                    {
                        *last = line;
                    } else {
                        ranges.push((line, line));
                    }
                }
                manifest.push(crate::memory::PresentedSource {
                    path: path.clone(),
                    sha256: sha256.clone(),
                    ranges,
                });
            }
        }
        manifest.sort_by(|a, b| (&a.path, &a.sha256).cmp(&(&b.path, &b.sha256)));
        manifest
    }

    pub(super) fn compact_repeat(&mut self, entry: &ToolExchange) -> Option<ToolResult> {
        if entry.may_change_workspace() {
            self.files.clear();
            return None;
        }
        let (path, digest, source) = observed_read(entry)?;
        let lines = source
            .lines()
            .map(line_number)
            .collect::<Option<Vec<_>>>()?;
        let (first, last) = (lines.first()?, lines.last()?);
        let earlier = self.lines(path, digest);
        if !lines.iter().all(|line| earlier.contains(line)) {
            earlier.extend(lines);
            return None;
        }
        let mut result = entry.result.clone();
        result.output = format!(
            "{path} sha256={digest}\nLines {first}–{last} are already shown for this SHA-256 above. Use the earlier source to edit, or request only a missing range."
        );
        result.file_read_sha256 = None;
        Some(result)
    }

    fn lines(&mut self, path: &str, digest: &str) -> &mut BTreeSet<usize> {
        self.files
            .entry(path.to_owned())
            .or_default()
            .entry(digest.to_owned())
            .or_default()
    }

    pub(crate) fn record_observation(&mut self, entry: &ToolExchange) {
        self.record_receipt(entry, &entry.result);
    }

    pub(crate) fn clear(&mut self) {
        self.files.clear();
    }

    pub(crate) fn covers_source(&self, entry: &ToolExchange) -> Option<bool> {
        let (path, digest, source) = observed_read(entry)?;
        let rows: Vec<_> = source.lines().map(line_number).collect::<Option<_>>()?;
        (!rows.is_empty()).then(|| {
            self.files
                .get(path)
                .and_then(|versions| versions.get(digest))
                .is_some_and(|seen| rows.iter().all(|row| seen.contains(row)))
        })
    }

    pub(super) fn record_receipt(&mut self, entry: &ToolExchange, projected: &ToolResult) {
        let Some((path, digest, source)) = observed_read(entry) else {
            return;
        };
        if std::ptr::eq(projected, &entry.result) {
            self.lines(path, digest)
                .extend(source.lines().filter_map(line_number));
            return;
        }
        // A cursor or a reference to an omitted range is not presented source.
        let shown: HashSet<_> = projected
            .output
            .lines()
            .filter(|line| line_number(line).is_some())
            .collect();
        self.lines(path, digest).extend(
            source
                .lines()
                .filter(|line| shown.contains(line))
                .filter_map(line_number),
        );
    }

    pub(super) fn record_view(
        &mut self,
        view: &SourceView<'_>,
        history: &[ToolExchange],
        omitted: usize,
    ) {
        for file in &view.source_view {
            let digest = file.expected_sha256.or_else(|| {
                let index = file.version_id.checked_sub(omitted + 1)?;
                let (path, digest) = history.get(index)?.file_version()?;
                (path == file.path).then_some(digest)
            });
            if let Some(digest) = digest {
                self.lines(file.path, digest)
                    .extend(file.source.lines().filter_map(line_number));
            }
        }
    }

    /// Returns None when the receipt has no complete versioned source rows.
    pub(crate) fn covers(&self, entry: &ToolExchange) -> Option<bool> {
        let (path, digest, source) = observed_read(entry)?;
        let mut rows = source.lines().map(line_number);
        let first = rows.next()??;
        // A default or shortened read can also establish an EOF or continuation.
        // Leave those observations to the exact-receipt comparison.
        let last = rows.next_back().unwrap_or(Some(first))?;
        if entry.result.file_read_page.is_some()
            || !matches!(entry.intent.call, ToolCall::ReadFile { end_line: Some(end), .. } if end == last)
        {
            return Some(false);
        }
        Some(
            self.files
                .get(path)
                .and_then(|versions| versions.get(digest))
                .is_some_and(|shown| {
                    shown.contains(&first)
                        && shown.contains(&last)
                        && rows.all(|line| line.is_some_and(|line| shown.contains(&line)))
                }),
        )
    }
}

pub(super) fn prepared_source<'a>(
    history: &'a [ToolExchange],
    task: &Task,
) -> Option<(&'a str, &'a str, &'a str)> {
    history
        .iter()
        .rev()
        .take_while(|entry| !entry.may_change_workspace())
        .filter(|entry| entry.intent.replay.is_none())
        .filter_map(observed_read)
        .filter(|(path, _, source)| !source.is_empty() && task.names_path(Path::new(path)))
        .last()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::{
        FileChange, FileEdit, FileReadDigest, TextReplacement, ToolIntent, ToolResult,
    };

    #[test]
    fn shown_source_requires_complete_rows_and_the_same_version() {
        let receipt = |digest: &str, source: &str| {
            let mut result = ToolResult::new(
                ToolStatus::Ok,
                format!("notes.txt sha256={digest}\n{source}"),
            );
            result.file_read_sha256 = Some(Box::new(FileReadDigest(digest.into())));
            ToolExchange {
                intent: ToolIntent {
                    execution_id: "read".into(),
                    batch_id: None,
                    call: ToolCall::ReadFile {
                        path: "notes.txt".into(),
                        start_line: Some(7),
                        end_line: Some(6 + source.lines().count()),
                    },
                    effect: Effect::ReadOnly,
                    replay: None,
                },
                result,
            }
        };
        let full = receipt("one", "7 | alpha\n8 | beta\n");
        let refresh = ObservedReadRange::for_path(&full, "notes.txt").unwrap();
        assert_eq!(refresh.read(), full.intent.call);
        assert_eq!(refresh.bytes, "7 | alpha\n8 | beta\n".len());
        assert!(ObservedReadRange::for_path(&full, "elsewhere.txt").is_none());
        let shown = ToolResult::new(ToolStatus::Ok, "version_id=42\n7 | alpha\n8 | be");
        let mut reads = PresentedReads::default();
        reads.record_receipt(&full, &shown);
        assert_eq!(reads.covers(&receipt("one", "7 | alpha\n")), Some(true));
        assert_eq!(reads.covers(&full), Some(false));
        let source_view = SourceView::from_read(41, &full).unwrap();
        reads.record_view(&source_view, std::slice::from_ref(&full), 41);
        assert_eq!(reads.covers(&full), Some(true));
        assert_eq!(reads.covers(&receipt("two", "7 | alpha\n")), Some(false));
        let mut eof = full.clone();
        eof.intent.call = ToolCall::ReadFile {
            path: "notes.txt".into(),
            start_line: Some(7),
            end_line: Some(9),
        };
        assert_eq!(reads.covers(&eof), Some(false));
    }

    #[test]
    fn narrowed_test_keeps_the_current_version_and_rejects_edits_outside_its_body() {
        let make_view = |source: &str| SourceView {
            source_view: vec![ObservedSource {
                path: "tests/tool.rs",
                version_id: 8,
                expected_sha256: None,
                source: source.into(),
            }],
        };
        let prefix = "1 | fn fixture() {}\n2 | #[test]\n3 | fn example() {\n4 |     fixture();\n";
        let full = make_view(&format!("{prefix}5 | }}\n"));
        let focused = full.single_rust_test().unwrap();
        let scope = focused.verification_edits();
        let edit = |version, old: &str| ToolCall::EditFile {
            path: "tests/tool.rs".into(),
            version_id: version,
            edits: vec![TextReplacement {
                old: old.into(),
                new: "assert!(true);".into(),
            }],
        };
        assert!(scope.validate(&edit(8, "    fixture();")).is_ok());
        assert!(scope.validate(&edit(7, "    fixture();")).is_err());
        assert!(scope.validate(&edit(8, "fn fixture() {}")).is_err());
        assert!(make_view(prefix).single_rust_test().is_none());
        assert!(
            make_view(&format!(
                "{prefix}5 | }}\n6 | #[test]\n7 | fn other() {{}}\n"
            ))
            .single_rust_test()
            .is_none()
        );
    }

    #[test]
    fn named_review_focus_keeps_only_the_complete_requested_test() {
        let view = SourceView {
            source_view: vec![ObservedSource {
                path: "tests/regression.rs",
                version_id: 17,
                expected_sha256: Some("current-digest"),
                source: concat!(
                    "9 | #[test]\n",
                    "10 | fn first_match() {\n",
                    "11 |     check_first();\n",
                    "12 | }\n",
                    "13 | \n",
                    "14 | #[test]\n",
                    "15 | fn long_match() {\n",
                    "16 |     check_long();\n",
                    "17 | }\n",
                    "18 | #[test]\n",
                    "19 | fn incomplete() {\n",
                )
                .into(),
            }],
        };
        let focused = view
            .named_rust_test("Extend `first_match` to use two occurrences.")
            .unwrap();
        assert_eq!(focused.source_view[0].version_id, 17);
        assert_eq!(
            focused.source_view[0].expected_sha256,
            Some("current-digest")
        );
        assert_eq!(
            focused.source_view[0].source,
            "9 | #[test]\n10 | fn first_match() {\n11 |     check_first();\n12 | }\n"
        );
        for finding in [
            "`first_match` and `long_match`",
            "`incomplete`",
            "unknown test",
            "`first_match",
        ] {
            assert!(view.named_rust_test(finding).is_none());
        }
    }

    #[test]
    fn verification_edits_require_matching_preconditions_and_continuous_visible_text() {
        let mut view = SourceView {
            source_view: vec![ObservedSource {
                path: "src/lib.rs",
                version_id: 8,
                expected_sha256: Some("named-digest"),
                source: "2 | let left = 2;\r\n3 | let right = 3;\r\n41 | let total = 4;\n".into(),
            }],
        };
        let scope = view.verification_edits();
        let patch = |path: &str, digest: &str, old: &str| ToolCall::ApplyPatch {
            edits: vec![FileEdit {
                path: path.into(),
                expected_sha256: digest.into(),
                old: old.into(),
                new: "changed".into(),
            }],
        };
        let edit = |version| ToolCall::EditFile {
            path: "src/lib.rs".into(),
            version_id: version,
            edits: vec![TextReplacement {
                old: "let left = 2;".into(),
                new: "let left = 4;".into(),
            }],
        };
        assert!(scope.validate(&edit(8)).is_ok());
        assert!(scope.validate(&edit(7)).is_err());
        for invalid_path in ["/workspace/src/lib.rs", "src/../src/lib.rs"] {
            let ToolCall::EditFile {
                version_id, edits, ..
            } = edit(8)
            else {
                unreachable!();
            };
            assert!(
                scope
                    .validate(&ToolCall::EditFile {
                        path: invalid_path.into(),
                        version_id,
                        edits,
                    })
                    .is_err()
            );
        }
        assert!(
            scope
                .validate(&patch(
                    "src/lib.rs",
                    "named-digest",
                    "let left = 2;\r\nlet right = 3;"
                ))
                .is_ok()
        );
        assert!(
            scope
                .validate(&patch(
                    "src/lib.rs",
                    "named-digest",
                    "let right = 3;\r\nlet total = 4;"
                ))
                .is_err()
        );
        assert!(
            scope
                .validate(&patch("src/lib.rs", "named-digest", "fn observation"))
                .is_err()
        );
        assert!(
            scope
                .validate(&patch("src/lib.rs", "other-digest", "let left = 2;"))
                .is_err()
        );
        assert!(
            scope
                .validate(&patch("src/other.rs", "named-digest", "let left = 2;"))
                .is_err()
        );
        view.clear_digests();
        let version_only = view.verification_edits();
        assert!(version_only.validate(&edit(8)).is_ok());
        assert!(
            version_only
                .validate(&patch("src/lib.rs", "named-digest", "let left = 2;"))
                .is_err()
        );
    }

    fn exchange(call: ToolCall, effect: Effect, output: impl Into<String>) -> ToolExchange {
        ToolExchange {
            intent: ToolIntent {
                execution_id: "fixture".into(),
                batch_id: None,
                call,
                effect,
                replay: None,
            },
            result: ToolResult::new(ToolStatus::Ok, output),
        }
    }

    #[test]
    fn only_replays_already_shown_lines_of_the_same_file_version_in_compact_form() {
        let mut reads = PresentedReads::default();
        let first = read("src/file.rs", "a", "1 | start\n2 | existing line\n");
        let repeat = read("src/file.rs", "a", "2 | existing line\n");
        let partial = read("src/file.rs", "a", "2 | existing line\n3 | new line\n");
        let changed = read("src/file.rs", "b", "2 | updated line\n");
        let mut boundary = repeat.clone();
        boundary.result.status = ToolStatus::Uncertain;

        assert!(reads.compact_repeat(&first).is_none());
        let compact = reads.compact_repeat(&repeat).unwrap();
        assert!(compact.output.starts_with("src/file.rs sha256=a\n"));
        assert!(!compact.output.contains("existing line"));
        assert_eq!(compact.artifacts, repeat.result.artifacts);
        assert!(reads.compact_repeat(&partial).is_none());
        assert!(reads.compact_repeat(&changed).is_none());
        assert!(reads.compact_repeat(&boundary).is_none());
        assert!(reads.compact_repeat(&repeat).is_none());
    }

    fn read(path: &str, digest: &str, source: &str) -> ToolExchange {
        let mut observation = exchange(
            ToolCall::ReadFile {
                path: path.into(),
                start_line: None,
                end_line: None,
            },
            Effect::ReadOnly,
            format!("{path} sha256={digest}\n{source}"),
        );
        observation.result.file_read_sha256 = Some(Box::new(FileReadDigest(digest.into())));
        observation
    }

    #[test]
    fn retained_view_keeps_a_search_match_as_current_versioned_source() {
        let path = "src/file.rs";
        let search = exchange(
            ToolCall::Search {
                query: "matched diagnostic".into(),
                path: Some("src".into()),
            },
            Effect::ReadOnly,
            "src/file.rs:41:matched diagnostic",
        );
        let mut source: String = (1..=40)
            .map(|row| format!("{row} | {}\n", "earlier source ".repeat(6)))
            .collect();
        source.push_str("41 | matched diagnostic\n42 | current context\n");
        let mut history = vec![search, read(path, "before", &source)];
        let view = SourceView::retained(&history, 5).unwrap();
        assert_eq!(view.source_view[0].version_id, 7);
        assert!(view.coverage().contains_range(path, 41, 42));
        assert!(!view.coverage().contains(path, 1));

        history.push(read(path, "after", "1 | current file contents\n"));
        let updated = SourceView::retained(&history, 5).unwrap();
        assert_eq!(updated.source_view[0].version_id, 8);
        assert!(updated.coverage().contains(path, 1));
        assert!(!updated.coverage().contains(path, 41));

        let mut uncertain = read(path, "after", "");
        uncertain.result.status = ToolStatus::Uncertain;
        history.push(uncertain);
        assert!(SourceView::retained(&history, 5).is_none());
    }

    #[test]
    fn unseen_read_distinguishes_eof_from_a_clipped_tool_preview() {
        let path = "src/code.rs";
        let eof = read(
            path,
            "version",
            "1 | first
2 | last
",
        );
        assert_eq!(
            unseen_read_range(std::slice::from_ref(&eof), path, 1, 20, 96),
            None
        );
        let clipped = read(
            path,
            "version",
            "1 | first
2 | clipped
[preview truncated]",
        );
        assert_eq!(
            unseen_read_range(&[clipped], path, 1, 20, 96),
            Some((1, 20))
        );
        let different_version = read(
            path,
            "new",
            "1 | first
2 | another
3 | live
",
        );
        assert_eq!(
            unseen_read_range(&[eof, different_version], path, 1, 4, 96),
            None
        );
    }

    #[test]
    fn hidden_read_requires_both_recorded_source_and_absence_from_the_current_projection() {
        let path = "src/inspection.rs";
        let entry = read(
            path,
            "version",
            "1 | first
2 | next
",
        );
        let mut visible = SourceCoverage::default();
        let mut restored = SourceCoverage::default();
        let history = std::slice::from_ref(&entry);
        assert_eq!(
            hidden_read_range(history, &visible, &restored, path, 1, 20, 96),
            Some((1, 2))
        );
        visible.record_observation(&entry);
        assert_eq!(
            hidden_read_range(history, &visible, &restored, path, 1, 2, 96),
            None
        );
        restored.record_observation(&entry);
        visible = SourceCoverage::default();
        assert_eq!(
            hidden_read_range(history, &visible, &restored, path, 1, 2, 96),
            None
        );
    }

    #[test]
    fn named_files_take_precedence_without_resurrecting_an_older_version() {
        let history = [
            read("src/edit.rs", "before", "1 | hidden\n"),
            read("src/stays.rs", "a", "1 | stable\n"),
            read("src/edit.rs", "after", "1 | edited\n"),
            read("src/other.rs", "b", "1 | other\n"),
        ];
        let task = Task {
            id: "fixture".into(),
            revision: 1,
            goal: "Edit `src/{edit,stays}.rs`".into(),
            constraints: vec![],
            acceptance_criteria: vec![],
            allowed_commands: vec![],
        };
        let view = SourceView::from_history(
            &history,
            8,
            history.len(),
            None,
            Limits {
                file_bytes: 40,
                total_bytes: 22,
                prioritize_short_source: false,
                prioritize_latest_read: false,
                focus: SourceFocus::None,
                show_digest: false,
                named_files_only: false,
                windows: &[],
                window_profile: None,
            },
            Some(&task),
        )
        .unwrap();
        assert_eq!(view.source_view[0].path, "src/edit.rs");
        assert_eq!(view.source_view[0].version_id, 11);
        assert_eq!(view.source_view[0].source, "1 | edited\n");
        assert_eq!(view.source_view[1].path, "src/stays.rs");
        assert_eq!(view.source_view[1].source, "1 | stable\n");
        assert!(view.source_view[2].source.is_empty());
    }

    #[test]
    fn expanded_first_edit_keeps_both_ranges_from_the_current_file_version() {
        let path = "src/target.rs";
        let source = |range: std::ops::RangeInclusive<usize>| {
            range
                .map(|line| format!("{line} | {}\n", "a".repeat(32)))
                .collect::<String>()
        };
        let history = [
            read(path, "obsolete", &source(1..=10)),
            read(path, "current", &source(400..=480)),
            read(path, "current", &source(640..=675)),
        ];
        let view = |limits| {
            SourceView::from_history(&history, 0, history.len(), None, limits, None)
                .unwrap()
                .coverage()
        };
        let compact = Limits::focused(ProfileId::DeepSeekFlashMessagesV19, true);
        assert!(!view(compact).contains(path, 475));
        let expanded =
            Limits::focused(ProfileId::DeepSeekFlashMessagesV19, true).with_expanded_file_budget();
        let coverage = view(expanded);
        assert!((400..=480).all(|line| coverage.contains(path, line)));
        assert!((640..=675).all(|line| coverage.contains(path, line)));
        assert!(!coverage.contains(path, 1));
    }

    #[test]
    fn focused_view_keeps_the_prepared_range_and_nearest_same_version_lines() {
        let path = "src/target.rs";
        let source = |range: std::ops::RangeInclusive<usize>| {
            range
                .map(|line| format!("{line} | {}\n", "a".repeat(36)))
                .collect::<String>()
        };
        let mut history = vec![
            read(path, "current", &source(416..=492)),
            read(path, "current", &source(330..=416)),
            read(path, "current", &source(485..=540)),
            read(path, "current", &source(300..=360)),
        ];
        let task = Task {
            id: "fixture".into(),
            revision: 1,
            goal: "Fix `src/target.rs`".into(),
            constraints: vec![],
            acceptance_criteria: vec![],
            allowed_commands: vec![],
        };
        let view = |history: &[ToolExchange]| {
            SourceView::from_history(
                history,
                0,
                history.len(),
                None,
                Limits::focused(ProfileId::DeepSeekFlashMessagesV19, true)
                    .with_expanded_file_budget()
                    .preserving_prepared_source(),
                Some(&task),
            )
            .unwrap()
            .coverage()
        };
        let pinned = view(&history);
        assert!((416..=492).all(|line| pinned.contains(path, line)));
        assert!(pinned.contains(path, 399));
        assert!(!pinned.contains(path, 330));
        history.push(read(path, "new", "1 | current contents\n"));
        let changed = view(&history);
        assert!(changed.contains(path, 1));
        assert!(!changed.contains(path, 444));
    }

    #[test]
    fn first_edit_retains_an_intact_short_excerpt_ahead_of_a_newer_large_file() {
        let large: String = (1..90)
            .map(|line| format!("{line} | {}\n", "a".repeat(90)))
            .collect();
        let history = [
            read("src/small.rs", "old", "1 | stale\n"),
            read("src/small.rs", "current", "1 | first\n2 | second\n"),
            read("src/large.rs", "large", &large),
        ];
        let task = Task {
            id: "fixture".into(),
            revision: 1,
            goal: "Edit `src/{large,small}.rs`".into(),
            constraints: vec![],
            acceptance_criteria: vec![],
            allowed_commands: vec![],
        };
        let view = |profile| {
            SourceView::from_history(
                &history,
                0,
                history.len(),
                None,
                Limits::focused(profile, true),
                Some(&task),
            )
            .unwrap()
            .source_view
        };
        let original = view(ProfileId::DeepSeekFlashMessagesV10);
        assert!(original[1].source.is_empty());
        let compact = view(ProfileId::DeepSeekFlashMessagesV11);
        assert_eq!(compact[0].path, "src/small.rs");
        assert_eq!(compact[0].version_id, 2);
        assert_eq!(compact[0].source, "1 | first\n2 | second\n");
        let targeted = SourceView::from_history(
            &history,
            0,
            history.len(),
            None,
            Limits::focused(ProfileId::DeepSeekFlashMessagesV13, true).with_targeted_read(),
            Some(&task),
        )
        .unwrap();
        assert_eq!(targeted.source_view[0].path, "src/large.rs");
        assert_eq!(targeted.source_view[0].version_id, 3);
    }

    #[test]
    fn flash_keeps_an_older_fragment_beyond_the_standard_per_file_window() {
        let recent: String = (2..130)
            .map(|line| format!("{line} | {}\n", "a".repeat(64)))
            .collect();
        let history = [
            read("src/a.rs", "a", "1 | older target\n"),
            read("src/a.rs", "a", &recent),
            read("src/b.rs", "b", "1 | current read\n"),
        ];
        let source = |profile| {
            SourceView::from_history(
                &history,
                0,
                2,
                Some(100),
                Limits::for_profile(profile, false),
                None,
            )
            .unwrap()
            .source_view
            .into_iter()
            .find(|file| file.path == "src/a.rs")
            .unwrap()
        };
        let standard = source(ProfileId::OpenAiResponsesV2);
        let expanded = source(ProfileId::DeepSeekFlashMessagesV7);
        assert!(!standard.source.contains("129 |"));
        assert!(expanded.source.contains("129 |"));
        assert!(expanded.source.contains("1 | older target"));
        assert_eq!(standard.version_id, expanded.version_id);
    }

    #[test]
    fn coalesces_complete_lines_of_one_version_under_the_latest_receipt() {
        let history = [
            read("src/a.rs", "a", "1 | first\n2 | second\n"),
            read("src/b.rs", "before", "1 | obsolete\n"),
            read("src/b.rs", "after", "1 | latest\n"),
            read(
                "src/a.rs",
                "a",
                "2 | second\n3 | third\n4 | cut\n[preview truncated]",
            ),
        ];
        let view = SourceView::from_history(
            &history,
            8,
            history.len(),
            None,
            Limits::for_profile(ProfileId::BaselineV1, false),
            None,
        )
        .unwrap();
        assert_eq!(view.source_view.len(), 2);
        assert_eq!(view.source_view[0].version_id, 12);
        assert_eq!(
            view.source_view[0].source,
            "1 | first\n2 | second\n3 | third\n"
        );
        assert_eq!(view.source_view[1].version_id, 11);
        assert_eq!(view.source_view[1].source, "1 | latest\n");
        let inline = SourceView::from_history(
            &history,
            8,
            3,
            Some(100),
            Limits::for_profile(ProfileId::BaselineV1, false),
            None,
        )
        .unwrap();
        assert_eq!(inline.source_view[0].source, "1 | first\n");
    }

    fn checkpoint_task() -> Task {
        Task {
            id: "checkpoint".into(),
            revision: 1,
            goal: "Edit src/a.rs".into(),
            constraints: vec![],
            acceptance_criteria: vec![],
            allowed_commands: vec![],
        }
    }

    #[test]
    fn checkpoint_keeps_archived_lines_missing_from_a_later_read_of_the_same_version() {
        let history = [
            read("src/a.rs", "current", "42 | old_left\n43 | shared\n"),
            read("src/a.rs", "current", "43 | shared\n91 | new_right\n"),
        ];
        for profile in [
            ProfileId::BaselineV4,
            ProfileId::OpenAiResponsesV9,
            ProfileId::DeepSeekFlashMessagesV19,
        ] {
            let view = SourceView::checkpoint(
                &history,
                8,
                9,
                &checkpoint_task(),
                profile,
                crate::context::checkpoint::CHECKPOINT_SOURCE_BYTES,
                true,
            )
            .unwrap_or_else(|| panic!("{profile:?} omitted the archived source"));
            assert_eq!(view.source_view.len(), 1);
            let file = &view.source_view[0];
            assert_eq!(file.expected_sha256, Some("current"));
            assert_eq!(file.source, "42 | old_left\n");
        }
    }

    #[test]
    fn checkpoint_does_not_show_source_superseded_by_a_later_version() {
        let history = [
            read("src/a.rs", "earlier", "42 | stale_left\n"),
            read("src/a.rs", "current", "91 | new_right\n"),
        ];
        let task = checkpoint_task();
        let profile = ProfileId::BaselineV4;
        assert!(
            SourceView::checkpoint(
                &history,
                8,
                9,
                &task,
                profile,
                crate::context::checkpoint::CHECKPOINT_SOURCE_BYTES,
                true,
            )
            .is_none()
        );
        assert!(
            SourceView::checkpoint(
                &history,
                8,
                8,
                &task,
                profile,
                crate::context::checkpoint::CHECKPOINT_SOURCE_BYTES,
                true,
            )
            .is_none()
        );
        let uncertain = exchange(
            ToolCall::RunCommand {
                argv: vec!["fixture".into()],
            },
            Effect::Command,
            "Unknown side effects",
        );
        let after_command = [history[0].clone(), uncertain];
        assert!(
            SourceView::checkpoint(
                &after_command,
                8,
                9,
                &task,
                profile,
                crate::context::checkpoint::CHECKPOINT_SOURCE_BYTES,
                true,
            )
            .is_none()
        );
    }

    #[test]
    fn checkpoint_keeps_archived_lines_beyond_a_live_preview() {
        let retained = read("src/a.rs", "current", "2 | still needed\n");
        let mut live = read(
            "src/a.rs",
            "current",
            &format!(
                "1 | {}\n2 | still needed\n",
                "x".repeat(WINDOW_TOOL_PREVIEW_BYTES)
            ),
        );
        let task = checkpoint_task();
        let profile = ProfileId::BaselineV4;
        assert!(
            SourceView::checkpoint(
                &[retained.clone(), live.clone()],
                0,
                1,
                &task,
                profile,
                crate::context::checkpoint::CHECKPOINT_SOURCE_BYTES,
                true,
            )
            .is_none()
        );

        live.result.artifacts.push(crate::ports::Artifact {
            id: "fixture".into(),
            bytes: live.result.output.len(),
            truncated: false,
        });
        let history = [retained, live];
        let view = SourceView::checkpoint(
            &history,
            0,
            1,
            &task,
            profile,
            crate::context::checkpoint::CHECKPOINT_SOURCE_BYTES,
            true,
        )
        .unwrap();
        assert_eq!(view.source_view[0].source, "2 | still needed\n");
    }

    #[test]
    fn recent_only_files_do_not_use_the_archive_file_limit() {
        let mut task = checkpoint_task();
        task.goal = "Preserve the active task source".into();
        let mut history = vec![read("src/a.rs", "current", "42 | archived\n")];
        history.extend(
            (0..MAX_FILES)
                .map(|index| read(&format!("src/recent-{index}.rs"), "current", "1 | live\n")),
        );
        let view = SourceView::checkpoint(
            &history,
            0,
            1,
            &task,
            ProfileId::BaselineV4,
            crate::context::checkpoint::CHECKPOINT_SOURCE_BYTES,
            true,
        )
        .unwrap();
        assert_eq!(view.source_view.len(), 1);
        assert_eq!(view.source_view[0].source, "42 | archived\n");
    }

    #[test]
    fn file_edits_and_unobserved_command_effects_stop_older_source_replay() {
        let history = [
            read("src/a.rs", "a", "1 | obsolete\n"),
            exchange(
                ToolCall::EditFile {
                    path: "src/a.rs".into(),
                    version_id: 1,
                    edits: vec![],
                },
                Effect::Files(vec![FileChange {
                    path: "src/a.rs".into(),
                    before: Some("a".into()),
                    after: "b".into(),
                    preserve_displaced: true,
                }]),
                "Changed",
            ),
            exchange(
                ToolCall::RunCommand {
                    argv: vec!["fixture".into()],
                },
                Effect::Command,
                "Exited",
            ),
            read("src/b.rs", "c", "1 | latest\n"),
        ];
        let edited = SourceView::from_history(
            &history[..2],
            0,
            2,
            None,
            Limits::for_profile(ProfileId::BaselineV1, false),
            None,
        )
        .unwrap();
        assert_eq!(edited.source_view[0].version_id, 2);
        assert!(edited.source_view[0].source.is_empty());
        let current = SourceView::from_history(
            &history,
            0,
            history.len(),
            None,
            Limits::for_profile(ProfileId::BaselineV1, false),
            None,
        )
        .unwrap();
        assert_eq!(current.source_view.len(), 1);
        assert_eq!(current.source_view[0].path, "src/b.rs");
    }
}

#[cfg(test)]
mod active_checkpoint_tests {
    use super::*;
    use crate::ports::{FileChange, FileReadDigest, ToolIntent};

    fn exchange(call: ToolCall, effect: Effect, result: ToolResult) -> ToolExchange {
        ToolExchange {
            intent: ToolIntent {
                execution_id: "receipt".into(),
                batch_id: None,
                call,
                effect,
                replay: None,
            },
            result,
        }
    }

    #[test]
    fn presented_manifest_groups_adjacent_lines_without_filling_gaps() {
        let mut reads = PresentedReads::default();
        reads.lines("src/lib.rs", "known").extend([1, 2, 5, 6, 10]);
        reads.lines("src/main.rs", "unseen");
        assert_eq!(
            reads.manifest(),
            vec![crate::memory::PresentedSource {
                path: "src/lib.rs".into(),
                sha256: "known".into(),
                ranges: vec![(1, 2), (5, 6), (10, 10)],
            }]
        );
    }

    #[test]
    fn delivery_checkpoint_prioritizes_exact_entrypoint_and_late_anchor_under_pressure() {
        let path = "src/main.rs";
        let digest = "current";
        let rows = (1..=25)
            .map(|index| {
                format!(
                    "{index} | {}\n",
                    "very long nearby implementation ".repeat(4)
                )
            })
            .collect::<String>();
        let tool_read = |path: &str, digest: &str, source: &str| {
            let mut result =
                ToolResult::new(ToolStatus::Ok, format!("{path} sha256={digest}\n{source}"));
            result.file_read_sha256 = Some(Box::new(FileReadDigest(digest.into())));
            exchange(
                ToolCall::ReadFile {
                    path: path.into(),
                    start_line: None,
                    end_line: None,
                },
                Effect::ReadOnly,
                result,
            )
        };
        let entrypoint = tool_read(
            path,
            digest,
            &format!("{rows}26 | fn entry() {{ budget_json(); }}\n27 | fn next() {{}}\n"),
        );
        let history = [
            tool_read(path, "old", "26 | old budget_json()\n"),
            entrypoint,
            tool_read(path, digest, "51 | other branch\n"),
            tool_read(
                "src/irrelevant.rs",
                digest,
                "1 | recent but not in the current plan\n",
            ),
            exchange(
                ToolCall::PlanChange {
                    solution_step: None,
                    plan: Box::new(crate::ports::ChangePlan {
                        behavior: "Expose budget report".into(),
                        entrypoint: path.into(),
                        paths: vec![path.into()],
                        criterion_id: "verify".into(),
                        gap: None,
                        evidence: vec![crate::ports::SourceAnchor {
                            path: path.into(),
                            sha256: digest.into(),
                            symbol: "budget_json".into(),
                        }],
                    }),
                },
                Effect::ReadOnly,
                ToolResult::new(ToolStatus::Ok, ""),
            ),
        ];
        let task = Task {
            id: "task".into(),
            revision: 1,
            goal: "Expose budget report".into(),
            constraints: vec![],
            acceptance_criteria: vec![],
            allowed_commands: vec![],
        };
        let view = SourceView::delivery_checkpoint(
            &history,
            0,
            &task,
            true,
            1024,
            PresentedReads::default(),
        )
        .unwrap();
        assert!(view.coverage().contains(path, 26));
        assert!(
            view.source_view
                .iter()
                .all(|file| file.path == path && file.expected_sha256 == Some(digest))
        );
        assert!(
            view.source_view
                .iter()
                .map(|file| file.source.len())
                .sum::<usize>()
                < 1024
        );
        assert!(!view.coverage().contains(path, 1));
    }

    #[test]
    fn current_pages_retain_distinct_active_ranges_and_ignore_superseded_source() {
        let read = |digest: &str, line: usize| {
            let path = "src/cli.rs";
            let mut result = ToolResult::new(
                ToolStatus::Ok,
                format!("{path} sha256={digest}\n{line} | observed\n"),
            );
            result.file_read_sha256 = Some(Box::new(FileReadDigest(digest.into())));
            exchange(
                ToolCall::ReadFile {
                    path: path.into(),
                    start_line: Some(line),
                    end_line: Some(line),
                },
                Effect::ReadOnly,
                result,
            )
        };
        let history = [read("old", 7), read("current", 1), read("current", 200)];
        let task = Task {
            id: "handoff".into(),
            revision: 1,
            goal: "Wire src/cli.rs".into(),
            constraints: vec![],
            acceptance_criteria: vec![],
            allowed_commands: vec![],
        };
        let mut presented = PresentedReads::default();
        let restored =
            SourceView::active_checkpoint(&history, 0, &task, false, &presented).unwrap();
        assert_eq!(restored.source_view.len(), 2);
        assert!(restored.coverage().contains("src/cli.rs", 1));
        assert!(restored.coverage().contains("src/cli.rs", 200));
        assert!(!restored.coverage().contains("src/cli.rs", 7));
        presented.record_observation(&history[2]);
        let restored =
            SourceView::active_checkpoint(&history, 0, &task, false, &presented).unwrap();
        assert_eq!(restored.source_view.len(), 1);
        assert!(restored.coverage().contains("src/cli.rs", 1));
    }

    #[test]
    fn active_checkpoint_restores_the_full_observed_page_and_drops_stale_bytes() {
        let mut result = ToolResult::new(
            ToolStatus::Ok,
            "src/lib.rs sha256=old\n401 | first\n402 | last\n",
        );
        result.file_read_sha256 = Some(Box::new(FileReadDigest("old".into())));
        let read = exchange(
            ToolCall::ReadFile {
                path: "src/lib.rs".into(),
                start_line: Some(401),
                end_line: Some(402),
            },
            Effect::ReadOnly,
            result,
        );
        let task = Task {
            id: "checkpoint".into(),
            revision: 1,
            goal: "Update src/lib.rs".into(),
            constraints: vec![],
            acceptance_criteria: vec![],
            allowed_commands: vec![],
        };
        let mut shown = PresentedReads::default();
        let history = std::slice::from_ref(&read);
        let recovered = SourceView::active_checkpoint(history, 0, &task, false, &shown).unwrap();
        assert_eq!(recovered.source_view[0].expected_sha256, Some("old"));
        assert_eq!(recovered.source_view[0].source, "401 | first\n402 | last\n");
        shown.record_observation(&read);
        assert!(SourceView::active_checkpoint(history, 0, &task, false, &shown).is_none());

        let write = exchange(
            ToolCall::WriteFile {
                path: "src/lib.rs".into(),
                expected_sha256: Some("old".into()),
                contents: "different".into(),
            },
            Effect::Files(vec![FileChange {
                path: "src/lib.rs".into(),
                before: Some("old".into()),
                after: "new".into(),
                preserve_displaced: false,
            }]),
            ToolResult::new(ToolStatus::Ok, "confirmed write"),
        );
        assert!(
            SourceView::active_checkpoint(
                &[read, write],
                0,
                &task,
                false,
                &PresentedReads::default()
            )
            .is_none()
        );
    }
}
