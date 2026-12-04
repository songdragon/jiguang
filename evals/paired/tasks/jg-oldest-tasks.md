Add `jiguang tasks --oldest-first` to the existing CLI. It must return matching tasks
by ascending last-update time, then by ascending insertion row ID for equal timestamps.
Apply filtering and ordering before `--limit` at the SQLite query. Preserve the default
newest-first order, case-sensitive literal `--query`, and the current JSON fields. Keep the
existing public `SqliteStore::recent_tasks` entry point with its current behavior for callers.
Cover the CLI flag, ascending tie order, and default compatibility with a regression.
