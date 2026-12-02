Add bounded Run-specific event inspection to the existing CLI.

- In `jiguang status [TASK] --events`, add independent options
  `--run-id RUN` and `--limit N`. Both require `--events`.
  `--limit` accepts integers from 1 to 500 inclusive.
- Preserve today's JSON Lines event shape and the default task selection.
  Include only events for the selected task with `seq > --after`. If
  `--run-id` is set, include only envelopes with that exact run ID.
  Return the first N eligible events in ascending sequence order when a
  limit is supplied. With no limit return all eligible events. An unknown
  run or a cursor beyond the end returns success with no output, including
  any valid unsigned 64-bit cursor above SQLite's signed integer range.
- Read the selected page from storage without loading the whole ledger into
  memory. Keep the existing `EventStore::read` trait signature and event
  schema. Preserve existing status reports and unfiltered event output.
- Add a CLI integration regression with a real temporary SQLite ledger at
  `crates/jiguang-cli/tests/event_pages.rs`.

Change only `crates/jiguang-cli/src/{main,commands,inspection}.rs`,
`crates/jiguang-platform/src/storage/sqlite.rs`, and the named test file.
Keep strict workspace lints and existing tests intact. Reproduce with the
registered behavior check before editing, run it again after editing,
and finish by running all registered checks. Leave the candidate as a
working-tree diff.
