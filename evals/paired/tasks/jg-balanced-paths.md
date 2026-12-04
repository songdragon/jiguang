Fix path references used for coding-task scope in `crates/jiguang-core/src/task.rs`.
A backslash-escaped backtick is ordinary text. Only a balanced pair of unescaped
backticks on the same line introduces a reference. Ignore an unmatched opening delimiter
at end of line or input without losing valid references on later lines. Count the parity
of immediately preceding backslashes when deciding whether a delimiter is escaped.
Preserve exact file matching and brace alternatives such as `src/{a,b}.rs`. Apply the
same rule to the goal and every constraint. Keep the existing Task API and serialization.
Add a small regression for escaped and unmatched backticks and a positive reference.
