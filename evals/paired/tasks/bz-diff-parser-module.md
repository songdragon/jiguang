Extract the unified Git diff parsing from `crates/baize-workspace/src/lib.rs` into a
private `crates/baize-workspace/src/diff.rs` module. Keep the public `diff_hunks` API,
`DiffHunk` shape, and Git invocation in lib.rs. Put hunk section and range parsing
in the new module, and keep the existing parser-focused tests with the parser. Existing
behavior for multiple files and hunks, default one-line ranges, and empty diff is
unchanged. Preserve the integration tests for real Git diffs.
