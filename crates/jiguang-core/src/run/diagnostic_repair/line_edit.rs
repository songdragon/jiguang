//! Resolve numbered source ranges into normal version-checked edits.

use std::collections::BTreeSet;

use serde_json::json;

use crate::{
    ports::{TextReplacement, ToolCall},
    tool_specs::{EDIT_LINE_RANGES_TOOL, EDIT_LINES_TOOL, ToolSpec},
};

use super::assertion::numbered_row;

const MAX_LINE_EDITS: usize = 8;

#[derive(Clone)]
pub(super) struct LineEdit<'a> {
    version: usize,
    first: usize,
    last: usize,
    source: &'a str,
    whole_range: bool,
    expected_replacement: Option<String>,
}

impl<'a> LineEdit<'a> {
    /// Use one uninterrupted source observation. The prompt and resolver share it.
    pub(super) fn new(version: usize, source: &'a str) -> Option<Self> {
        let mut rows = source.split_inclusive('\n');
        let (first, _) = numbered_row(rows.next()?)?;
        let last = rows.try_fold(first, |previous, row| {
            let (number, _) = numbered_row(row)?;
            (previous.checked_add(1) == Some(number)).then_some(number)
        })?;
        Some(Self {
            version,
            first,
            last,
            source,
            whole_range: false,
            expected_replacement: None,
        })
    }

    pub(super) fn source(&self) -> &'a str {
        self.source
    }

    pub(super) fn version(&self) -> usize {
        self.version
    }

    pub(super) fn expected_replacement(&self) -> Option<&str> {
        self.expected_replacement.as_deref()
    }

    pub(super) fn batch_tool(&self) -> ToolSpec {
        let line = json!({"type":"integer","minimum":self.first,"maximum":self.last});
        ToolSpec {
            name: EDIT_LINE_RANGES_TOOL,
            description: "In one edit, replace up to eight disjoint inclusive ranges shown in the observed file. Use original line numbers and supply only the new text for each range.",
            parameters: json!({
                "type":"object", "additionalProperties":false,
                "properties":{
                    "version_id":{"type":"integer","enum":[self.version]},
                    "edits":{"type":"array","minItems":1,"maxItems":MAX_LINE_EDITS,"items":{
                        "type":"object","additionalProperties":false,
                        "properties":{"start_line":line,"end_line":line,"new":{"type":"string"}},
                        "required":["start_line","end_line","new"]
                    }}
                },
                "required":["version_id","edits"]
            }),
        }
    }

    pub(super) fn combine(
        &self,
        call: &ToolCall,
        visible: &str,
    ) -> Result<TextReplacement, &'static str> {
        let ToolCall::EditLineRanges { version_id, edits } = call else {
            return Err("Use edit_line_ranges with the shown version and its edits array.");
        };
        if *version_id != self.version {
            return Err("Use the version_id shown for the numbered source.");
        }
        if edits.is_empty() {
            return Err(
                "The edits array is empty. Include each repair as an object with start_line, end_line and new text.",
            );
        }
        if edits.len() > MAX_LINE_EDITS {
            return Err("Supply at most eight ranges in one call.");
        }
        let seen: BTreeSet<_> = visible
            .lines()
            .filter_map(numbered_row)
            .map(|(line, _)| line)
            .collect();
        let lines: Vec<_> = self
            .source
            .split_inclusive('\n')
            .filter_map(numbered_row)
            .map(|(_, code)| code)
            .collect();
        let mut edits: Vec<_> = edits.iter().collect();
        edits.sort_unstable_by_key(|edit| edit.start_line);
        let mut cursor = 0;
        let mut changed = String::new();
        for edit in edits {
            if edit.start_line < self.first
                || edit.end_line > self.last
                || edit.start_line > edit.end_line
            {
                return Err("Each range must be inside the observed source.");
            }
            let start = edit.start_line - self.first;
            let end = edit.end_line - self.first + 1;
            if start < cursor {
                return Err("The requested line ranges overlap.");
            }
            if !(edit.start_line..=edit.end_line).all(|line| seen.contains(&line)) {
                return Err("Each edited line must be present in the displayed source.");
            }
            changed.extend(lines[cursor..start].iter().copied());
            changed.push_str(&edit.new);
            preserve_line_ending(&mut changed, &edit.new, lines[end - 1]);
            cursor = end;
        }
        changed.extend(lines[cursor..].iter().copied());
        let old: String = lines.into_iter().collect();
        if changed == old {
            return Err("Supply at least one line range that changes the file.");
        }
        Ok(TextReplacement { old, new: changed })
    }

    pub(super) fn whole_range(mut self) -> Self {
        self.whole_range = true;
        self
    }

    pub(super) fn with_expected_replacement(mut self, replacement: String) -> Self {
        self.expected_replacement = Some(replacement);
        self.whole_range = true;
        self
    }

    pub(super) fn tool(&self) -> ToolSpec {
        let line = json!({"type":"integer", "minimum":self.first, "maximum":self.last});
        let (start_line, end_line) = if self.whole_range {
            (
                json!({"type":"integer", "enum":[self.first]}),
                json!({"type":"integer", "enum":[self.last]}),
            )
        } else {
            (line.clone(), line)
        };
        ToolSpec {
            name: EDIT_LINES_TOOL,
            description: "Replace one inclusive numbered source range. Supply replacement bytes with indentation and line endings. An empty new string deletes the range.",
            parameters: json!({
                "type":"object", "additionalProperties":false,
                "properties":{
                    "version_id":{"type":"integer", "enum":[self.version]},
                    "start_line":start_line, "end_line":end_line, "new":{"type":"string"},
                },
                "required":["version_id","start_line","end_line","new"],
            }),
        }
    }

    pub(super) fn resolve(&self, call: &mut ToolCall, path: &str) -> Result<(), &'static str> {
        let ToolCall::EditLines {
            version_id,
            start_line,
            end_line,
            new,
        } = call
        else {
            return Err("Use edit_lines with the shown file version and one inclusive range.");
        };
        if *version_id != self.version {
            return Err("Use the version_id shown for the numbered source.");
        }
        if *start_line < self.first || *end_line > self.last || *start_line > *end_line {
            return Err("Choose an inclusive range wholly within the numbered source shown.");
        }
        if self.whole_range && (*start_line != self.first || *end_line != self.last) {
            return Err("Replace the complete numbered range shown for this function.");
        }
        if self
            .expected_replacement
            .as_ref()
            .is_some_and(|expected| new != expected)
        {
            return Err("Use the exact replacement from the observed formatter diagnostic.");
        }
        // new() checks that every row is numbered and no line is missing.
        let old: String = self
            .source
            .split_inclusive('\n')
            .skip(*start_line - self.first)
            .take(*end_line - *start_line + 1)
            .filter_map(numbered_row)
            .map(|(_, code)| code)
            .collect();
        let mut replacement = new.clone();
        if self.whole_range {
            preserve_line_ending(&mut replacement, new, &old);
        }
        if replacement == old {
            return Err(
                "The new text reproduces the original range. Supply replacement code that changes the displayed lines.",
            );
        }
        *call = ToolCall::EditFile {
            path: path.into(),
            version_id: self.version,
            edits: vec![TextReplacement {
                old,
                new: replacement,
            }],
        };
        Ok(())
    }
}

fn preserve_line_ending(output: &mut String, replacement: &str, old: &str) {
    if !replacement.is_empty() && !replacement.ends_with('\n') {
        output.push_str(line_ending(old));
    }
}

fn line_ending(source: &str) -> &str {
    if source.ends_with("\r\n") {
        "\r\n"
    } else if source.ends_with('\n') {
        "\n"
    } else {
        ""
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::LineReplacement;

    #[test]
    fn batch_combines_duplicate_lines_against_one_observation() {
        let text = "1 | duplicate\r\n2 | keep\r\n3 | duplicate";
        let scope = LineEdit::new(2, text).unwrap();
        let first = LineReplacement {
            start_line: 1,
            end_line: 1,
            new: "first".into(),
        };
        let last = LineReplacement {
            start_line: 3,
            end_line: 3,
            new: "last".into(),
        };
        let edits = vec![last.clone(), first.clone()];
        let result = scope
            .combine(
                &ToolCall::EditLineRanges {
                    version_id: 2,
                    edits: edits.clone(),
                },
                text,
            )
            .unwrap();
        assert_eq!(result.old, "duplicate\r\nkeep\r\nduplicate");
        assert_eq!(result.new, "first\r\nkeep\r\nlast");
        assert!(
            scope
                .combine(
                    &ToolCall::EditLineRanges {
                        version_id: 1,
                        edits: edits.clone()
                    },
                    text
                )
                .is_err()
        );
        assert!(
            scope
                .combine(
                    &ToolCall::EditLineRanges {
                        version_id: 2,
                        edits
                    },
                    "3 | duplicate"
                )
                .is_err()
        );

        let overlapping = LineReplacement {
            end_line: 2,
            ..first.clone()
        };
        let outside = LineReplacement {
            end_line: 4,
            ..last
        };
        assert!(
            scope
                .combine(
                    &ToolCall::EditLineRanges {
                        version_id: 2,
                        edits: vec![first, overlapping]
                    },
                    text
                )
                .is_err()
        );
        assert!(
            scope
                .combine(
                    &ToolCall::EditLineRanges {
                        version_id: 2,
                        edits: vec![outside]
                    },
                    text
                )
                .is_err()
        );
        assert!(
            serde_json::from_str::<ToolCall>(
                r#"{"tool":"edit_line_ranges","version_id":2,"path":"other.rs","edits":[]}"#
            )
            .is_err()
        );
    }

    #[test]
    fn empty_range_batch_explains_how_to_submit_a_fix() {
        let source = "1 | existing";
        let scope = LineEdit::new(1, source).unwrap();
        let error = scope
            .combine(
                &ToolCall::EditLineRanges {
                    version_id: 1,
                    edits: Vec::new(),
                },
                source,
            )
            .unwrap_err();
        assert!(error.contains("edits array is empty"));
        assert!(error.contains("start_line, end_line and new"));
    }

    fn edit(version_id: usize, start_line: usize, end_line: usize, new: &str) -> ToolCall {
        ToolCall::EditLines {
            version_id,
            start_line,
            end_line,
            new: new.into(),
        }
    }

    #[test]
    fn resolves_exact_read_bytes_and_preserves_replacement_bytes() {
        let source = LineEdit::new(3, "40 |     中文();\r\n41 | \r\n42 |     more();").unwrap();
        let mut remove = edit(3, 40, 41, "");
        source.resolve(&mut remove, "tests/check.rs").unwrap();
        assert_eq!(
            remove,
            ToolCall::EditFile {
                path: "tests/check.rs".into(),
                version_id: 3,
                edits: vec![TextReplacement {
                    old: "    中文();\r\n\r\n".into(),
                    new: "".into()
                }]
            }
        );
        let mut replace = edit(3, 42, 42, "    replacement();");
        source.resolve(&mut replace, "tests/check.rs").unwrap();
        assert_eq!(
            replace,
            ToolCall::EditFile {
                path: "tests/check.rs".into(),
                version_id: 3,
                edits: vec![TextReplacement {
                    old: "    more();".into(),
                    new: "    replacement();".into()
                }]
            }
        );
        assert_eq!(
            source.tool().parameters["properties"]["start_line"]["minimum"],
            40
        );
        assert_eq!(
            source.tool().parameters["properties"]["end_line"]["maximum"],
            42
        );
    }

    #[test]
    fn complete_function_edit_advertises_and_requires_its_exact_endpoints() {
        let scope = LineEdit::new(3, "40 | fn task() {\n41 |     old();\n42 | }\n")
            .unwrap()
            .whole_range();
        assert_eq!(
            scope.tool().parameters["properties"]["start_line"]["enum"],
            json!([40])
        );
        assert_eq!(
            scope.tool().parameters["properties"]["end_line"]["enum"],
            json!([42])
        );
        assert!(
            scope
                .resolve(&mut edit(3, 41, 42, ""), "tests/check.rs")
                .is_err()
        );
        let mut replace = edit(3, 40, 42, "fn task() { new(); }");
        assert!(scope.resolve(&mut replace, "tests/check.rs").is_ok());
        assert!(
            matches!(replace, ToolCall::EditFile { edits, .. } if edits[0].new.ends_with('\n'))
        );
    }

    #[test]
    fn rejects_reproducing_the_same_range_after_preserving_the_line_ending() {
        let scope = LineEdit::new(3, "40 |     original();\r\n")
            .unwrap()
            .whole_range();
        for text in ["    original();", "    original();\r\n"] {
            let mut call = edit(3, 40, 40, text);
            let original = call.clone();
            assert_eq!(
                scope.resolve(&mut call, "tests/check.rs"),
                Err(
                    "The new text reproduces the original range. Supply replacement code that changes the displayed lines."
                )
            );
            assert_eq!(call, original);
        }
        let mut change = edit(3, 40, 40, "    replacement();");
        scope.resolve(&mut change, "tests/check.rs").unwrap();
        assert!(matches!(
            change,
            ToolCall::EditFile { edits, .. } if edits[0].new == "    replacement();\r\n"
        ));
    }

    #[test]
    fn rejects_unobserved_gaps_stale_versions_and_out_of_range_proposals() {
        assert!(LineEdit::new(3, "40 | first\n42 | third\n").is_none());
        assert!(LineEdit::new(3, "40 | first\n42 last\n").is_none());
        let source = LineEdit::new(3, "40 | first\n41 | second\n").unwrap();
        for mut rejected in [
            edit(2, 40, 41, ""),
            edit(3, 39, 41, ""),
            edit(3, 40, 42, ""),
            edit(3, 41, 40, ""),
        ] {
            let before = rejected.clone();
            assert!(source.resolve(&mut rejected, "tests/check.rs").is_err());
            assert_eq!(rejected, before);
        }
    }
}
