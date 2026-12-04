Fix `baize_workspace::inspect` in `crates/baize-workspace/src/lib.rs` so `changed_files`
contains the actual repository-relative paths from Git, including spaces, tabs, and
Unicode, and reports the destination exactly once on a staged rename or copy. Unrelated
changes and untracked files must still be reported individually. Use Git's machine-readable
NUL-delimited output rather than parsing quoted or arrow-formatted names. Preserve branch,
HEAD, dirty status and plain-directory behavior. Add a regression using a real temp Git repository.
