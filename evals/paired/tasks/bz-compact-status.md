Add `baize status [PATH] --compact`. With the flag, stdout is one line of compact JSON
followed by a single newline; without it the existing human-readable pretty JSON stays
unchanged. Both formats must serialize the same WorkspaceStatus for a requested path.
The flag works with the default current directory and with an explicit path. Preserve
errors and exit code for a nonexistent workspace. Do not change status fields or contact
the daemon. Cover argument dispatch and both output formats.
