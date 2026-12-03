//! Turn a single numbered source range into a normal version-checked edit.

use serde_json::json;

use crate::{
    ports::{TextReplacement, ToolCall},
    tool_specs::{EDIT_LINES_TOOL, ToolSpec},
};

use super::assertion::numbered_row;

pub(super) struct LineEdit<'a> {
    version: usize,
    first: usize,
    last: usize,
    source: &'a str,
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
        })
    }

    pub(super) fn source(&self) -> &'a str {
        self.source
    }

    pub(super) fn tool(&self) -> ToolSpec {
        let line = json!({"type":"integer", "minimum":self.first, "maximum":self.last});
        ToolSpec {
            name: EDIT_LINES_TOOL,
            description: "Replace one inclusive numbered source range. Supply replacement bytes with indentation and line endings. An empty new string deletes the range.",
            parameters: json!({
                "type":"object", "additionalProperties":false,
                "properties":{
                    "version_id":{"type":"integer", "enum":[self.version]},
                    "start_line":line, "end_line":line, "new":{"type":"string"},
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
        // new() checks that every row is numbered and no line is missing.
        let old = self
            .source
            .split_inclusive('\n')
            .skip(*start_line - self.first)
            .take(*end_line - *start_line + 1)
            .filter_map(numbered_row)
            .map(|(_, code)| code)
            .collect();
        *call = ToolCall::EditFile {
            path: path.into(),
            version_id: self.version,
            edits: vec![TextReplacement {
                old,
                new: std::mem::take(new),
            }],
        };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
