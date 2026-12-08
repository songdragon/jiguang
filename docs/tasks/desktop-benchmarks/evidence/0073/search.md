Keep the matching text visible when the search tool finds a literal on a long line.

- Keep the existing single-literal, case-sensitive search arguments,
  scope, path and line number output, counting and skipped-file semantics.
  Keep output for lines up to 512 UTF-8 bytes unchanged.
- Each longer matching line still produces one line of output. The rendered
  line text after the path and line number is at most 512 UTF-8 bytes,
  including any omission markers. Show the first occurrence of the literal
  in that line. If the literal is at most 256 bytes, include it in full.
  For a longer literal, include at least its first 128 bytes rounded down
  to a UTF-8 boundary. Preserve original contiguous source text inside the
  excerpt. Mark an omitted prefix or suffix with a single ellipsis
  character (…); use no marker on a side with no omission. Never break a
  UTF-8 character. A literal longer than the preview remains valid input.
- Update the search tool description to explain the preview. No wire schema
  or new tool is needed. Add a regression in
  `crates/jiguang-cli/tests/search_preview.rs` exercising the search tool
  through the Fake model and verifying the durable tool output.

Change only `crates/jiguang-core/src/tool_specs.rs`,
`crates/jiguang-platform/src/tools.rs` and the named test file. Keep strict
workspace lints and existing tests intact. Reproduce with the registered
behavior check before editing, run it again after editing, and finish by
running all registered checks. Leave the candidate as a working-tree diff.
