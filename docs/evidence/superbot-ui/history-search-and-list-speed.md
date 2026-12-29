# HISTORY-SESSIONS-01 — blank `search_sessions`, faster history list/search

- Branch: `feature/history-sessions-search`, base `a1a3f20` (includes PR #1 TinyASR merge).
- Scope: Rust session ledger + Superbot action schema/host/tests + evidence/benchmark harness.
  No frontend changes, no new dependencies, no merge/push/tag/install.
- Isolation: all generated data lived under ignored `.tmp/bench/`; no real
  `/Applications/Anvil.app`, `~/.anvil`, `~/.pi` or user ledger was touched.
- Host used for measurements: Darwin 24.4.0 arm64 (Apple silicon), rustc 1.95.0,
  rusqlite 0.37 / libsqlite3-sys 0.35 bundled SQLite (`SQLITE_ENABLE_FTS5` compiled in).

## 1. Superbot `search_sessions` blank-query failure

### Root cause

- `src-tauri/src/superbot/actions/schema.rs` marked `query` as required for `search_sessions`.
- `prepare_search_sessions` in `src-tauri/src/superbot/actions/host.rs` used
  `required_text(map, "query", 200)`, and `execute_search_sessions` required it again.
  A missing or blank `query` (e.g. “列出历史会话”) therefore failed at prepare with
  `query must not be empty`, exactly the reported
  `动作 search_sessions 准备失败：query must not be empty`.

### Fix

- JSON schema (`schema.rs`): `query` is optional, still `maxLength: 200`, with description
  `关键字；为空或省略时列出最近会话`; action description now says
  `query 为空时列出最近会话`. `limit` remains `1..20`. Extra keys are still rejected.
- `prepare_search_sessions`: uses `optional_text(map, "query", 200)?.unwrap_or_default()`.
  Blank/missing/null/whitespace queries prepare with preview
  `只读列出最近会话，最多 {limit} 条。`; nonempty queries keep
  `只读检索历史会话，关键字“…”` .
- `execute_search_sessions`: blank/missing/null/whitespace query calls the same
  read-only `SessionQuery { search: None, limit: Some(limit), ..default() }`, i.e. the recent
  non-archived list with the existing `pinned DESC, updated_at DESC, id DESC` order and
  `limit` bound; summary is `最近会话：共 {total} 条` and the same bounded entries
  (`{}（N 条消息）`, first 5 shown, `truncated` when `next_cursor` exists). Nonempty queries
  still search title/preview/message text (`会话检索：匹配 {total} 条`).
- Tests updated: the old expectation that `{}` and `"   "` must error was removed;
  over-length `query` (>200), out-of-range `limit` and unknown keys still fail. New action
  assertions cover `{}`, `"   "`, `null`, empty and `limit: 2` on a populated ledger
  (total 6, bounded rows, truncation, recent-summary), plus schema optionality/maxLength.

## 2. History list/search performance

### Root causes (`crates/anvil-session/src/store.rs`)

1. `SESSION_SELECT` had a correlated subquery per session row:
   `(SELECT COUNT(*) FROM messages m WHERE m.session_id = s.id)`.
   Every list page (50 rows here) and every single `session()` read re-counted that
   session's messages through `messages_order`.
2. Search used `EXISTS (SELECT 1 FROM messages m WHERE m.session_id = s.id AND m.text LIKE ?)`
   per candidate session, scanning every message row's text; `count_sessions` then ran the
   same scan again for `total`, doubling the cost (about 120 ms + 120 ms on the benchmark
   ledger).
3. Default list/count filtered `archived = 0` and ordered by
   `pinned DESC, updated_at DESC, id DESC`, but the only index was
   `sessions_order (pinned DESC, updated_at DESC, id DESC)`; the count had no covering
   index (`SCAN s`).

### Implementation

- **Denormalized `message_count`** on `sessions`:
  - New leads create `message_count INTEGER NOT NULL DEFAULT 0`.
  - Existing ledgers: `column_exists` detects the missing column, `ensure_column` runs
    `ALTER TABLE sessions ADD COLUMN message_count INTEGER NOT NULL DEFAULT 0`, and a
    one-time backfill runs `UPDATE sessions SET message_count = (SELECT COUNT(*) FROM messages ...)`.
  - Maintained by SQLite triggers `AFTER INSERT`, `AFTER DELETE` and
    `AFTER UPDATE OF session_id` on `messages`, so `append_message`, `replace_messages`
    (delete + insert compaction), `fork` (new session + `replace_messages`), direct SQL
    writes and deletes all stay consistent.
  - `delete_session` now deletes that session's messages explicitly before deleting the
    session row, so the maintenance triggers always clean the FTS index regardless of how a
    given SQLite build applies the foreign-key cascade.
  - `SESSION_SELECT` reads `s.message_count` (same column position, so `map_session` and
    wire shape are unchanged).
- **Composite history index**:
  `sessions_archive_order ON sessions (archived, pinned DESC, updated_at DESC, id DESC)`.
  It covers the default list and the total count (`SEARCH s USING INDEX` /
  `USING COVERING INDEX`), while the old `sessions_order` remains for include-archived
  queries.
- **FTS5 trigram message index**:
  - `CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(text, content='messages', tokenize='trigram')`.
    External content means the `messages` table stays the source of truth and only message
    text is indexed.
  - On open, `table_exists("messages_fts")` tells whether the ledger predates the index;
    when missing, the virtual table is created and backfilled once with
    `INSERT INTO messages_fts(rowid, text) SELECT rowid, text FROM messages`. Reopening does
    not backfill again.
  - Maintained by `messages_fts_insert` (`INSERT ... VALUES (NEW.rowid, NEW.text)`),
    `messages_fts_delete` (`INSERT INTO messages_fts(messages_fts, rowid, text) VALUES('delete', OLD.rowid, OLD.text)`)
    and `messages_fts_update AFTER UPDATE OF text`.
  - Search predicate (`session_filters`):
    - Title and preview keep the exact old `LIKE` behaviour.
    - Message-text matching for queries with at least 3 Unicode characters uses a bound
      FTS5 `MATCH` phrase: the term is wrapped in double quotes with internal `"` doubled
      (`"…"`), so FTS syntax and SQL metacharacters stay literal. The subquery is
      `SELECT m.session_id FROM messages_fts JOIN messages m ON m.rowid = messages_fts.rowid WHERE messages_fts MATCH ?`,
      so stale/deleted message rowids cannot produce session hits.
    - Queries shorter than 3 characters (or containing NUL) use the original
      `EXISTS (... m.text LIKE ?)` fallback, because trigram tokens are 3 characters.
    - `sessions()` runs the page + count with the chosen plan and retries both with `LIKE`
      if the FTS query fails (e.g. missing/broken FTS table). Both page and `total` therefore
      use the same predicate.
    - `count_sessions` uses `session_filters(query, use_fts)` unchanged in semantics: the
      cursor is still part of the count predicate, so a page-2 `total` counts remaining rows
      ahead of the cursor exactly as before.
    - Ordering, cursor format, page bounds (`1..200`, default 50), archived/runtime/project
      filters and `projects()` are unchanged.

### Query plans

Before (pre-change run on the same old-schema benchmark ledger):

```text
list:
  SCAN s USING INDEX sessions_order
  CORRELATED SCALAR SUBQUERY 1
  SEARCH m USING COVERING INDEX messages_order (session_id=?)
count:
  SCAN s
search page:
  SCAN s USING INDEX sessions_order
  CORRELATED SCALAR SUBQUERY 2
  SEARCH m USING INDEX messages_order (session_id=?)
  CORRELATED SCALAR SUBQUERY 1
  SEARCH m USING COVERING INDEX messages_order (session_id=?)
```

After (migrated ledger, new code):

```text
list:
  SEARCH s USING INDEX sessions_archive_order (archived=?)
count:
  SEARCH s USING COVERING INDEX sessions_archive_order (archived=?)
search page:
  SEARCH s USING INDEX sessions_archive_order (archived=?)
  LIST SUBQUERY 1
  SCAN messages_fts VIRTUAL TABLE INDEX 0:M1
  SEARCH m USING INTEGER PRIMARY KEY (rowid=?)
  CREATE BLOOM FILTER
search count:
  SEARCH s USING INDEX sessions_archive_order (archived=?)
  LIST SUBQUERY 1
  SCAN messages_fts VIRTUAL TABLE INDEX 0:M1
  SEARCH m USING INTEGER PRIMARY KEY (rowid=?)
  CREATE BLOOM FILTER
```

The unit test `history_search_tests::history_list_and_count_query_plans_use_the_archive_order_index`
also asserts that the actual production list query uses `sessions_archive_order`, the count
uses `COVERING INDEX sessions_archive_order`, and a long search query uses `messages_fts`.

## 3. Benchmark (generated `.tmp` ledger, never a user DB)

Harness: `crates/anvil-session/examples/history_bench.rs` (release build). It writes the
pre-optimization schema (no `message_count`, no FTS), then opens the ledger with `Store::open`
so the first run exercises migration. Baseline timings execute the old `SESSION_SELECT` and
`LIKE` predicates verbatim; optimized timings call `Store::sessions`. The harness also checks
that baseline and optimized return identical first-page ids and totals before timing.

```text
CARGO_TARGET_DIR=/Volumes/work/anvil-target-history RUSTUP_AUTO_INSTALL=0 \
  cargo build --locked --offline --release -p anvil-session --example history_bench
/Volumes/work/anvil-target-history/release/examples/history_bench \
  --database .tmp/bench/history.sqlite --generate 2000 500 --runs 5
/Volumes/work/anvil-target-history/release/examples/history_bench \
  --database .tmp/bench/history.sqlite --runs 5
```

Dataset: 2,000 sessions × 500 messages = 1,000,000 messages, 1,800 non-archived sessions;
search term `unique-needle-42` appears in one message of every 200th session (10 sessions);
limit 50; page cache warmed; release build; generated DB `.tmp/bench/history.sqlite`
(672 MB after FTS; `.tmp` is gitignored).

### Before / after timings (median of 5 samples, milliseconds)

| Operation | Before (pre-change code) | After (new code) | After-run baseline old SQL |
|---|---:|---:|---:|
| Default list page+total (`archived=0`, limit 50) | 0.38 (samples 0.38/0.38/0.38) | **0.07** (0.07–0.08) | 0.35 |
| Search page (old LIKE EXISTS, limit 50) | 120.16 (119.31–120.57) | — | 125.47 |
| Search count (old LIKE EXISTS) | 117.35 (117.35–117.51) | — | 120.49 |
| Search page+total | 236.86 (235.75–237.62) | **0.89** (0.87–0.92) | 242.07 |
| Single `session(id)` read | 0.02 | **0.01** | 0.02 |

Same-run comparison on the migrated ledger (old baseline SQL vs new `Store::sessions`):
0.35 ms → 0.07 ms (~5×) for the default list and 242.07 ms → 0.89 ms (~270×) for search
page+total. The single-session read difference is small on this dataset because each session
has only 500 messages; the correlated count still scales with a session's message count.

One-time migration cost: the first run on the old-schema 1,000,000-message ledger
(open + `ALTER TABLE` + count backfill + FTS backfill + query plans + benchmark samples) took
15.7 s wall; a later run of the same binary on the already migrated ledger took ~2.5 s,
so the one-time backfill accounts for roughly 13 s on this dataset (release, warm cache).

Raw outputs (ignored, not committed):
`.tmp/bench/baseline-run.txt` (pre-change), `.tmp/bench/after-run.txt` (post-change),
`.tmp/bench/workspace-test.txt` and
`.tmp/bench/workspace-test-excluding-tinyasr.txt`.

## 4. Tests run

All commands used `CARGO_TARGET_DIR=/Volumes/work/anvil-target-history RUSTUP_AUTO_INSTALL=0`
and `--locked --offline`.

- `cargo test --locked --offline -p anvil-session --lib history_search_tests`
  → **11 passed, 0 failed** (`store::history_search_tests`):
  - `message_count_tracks_create_append_compaction_and_delete`
  - `old_ledger_migrates_message_counts_trigram_index_and_triggers` (raw old schema, backfill,
    reopen idempotence, trigger maintenance, FTS integrity check)
  - `trigram_search_matches_chinese_english_case_quotes_and_punctuation` (incl. FTS/SQL
    metacharacter terms and message-table intact check)
  - `short_search_terms_fall_back_to_like`
  - `search_matches_title_preview_and_message_text`
  - `empty_search_lists_recent_sessions_in_order`
  - `search_total_and_cursor_paging_stay_exact_with_fts`
  - `fts_and_counts_follow_replace_delete_and_text_update`
  - `search_falls_back_to_like_when_the_fts_table_is_missing`
  - `projects_are_unchanged_by_the_history_optimizations`
  - `history_list_and_count_query_plans_use_the_archive_order_index`
- `cargo test --locked --offline -p anvil-session --lib` → **376 passed, 0 failed**
  (365 pre-existing + 11 new; includes the enhanced fork test assertions in `service.rs`
  for branch/parent `message_count`).
- `cargo test --locked --offline -p anvil --lib superbot::actions::service_tests`
  → **16 passed, 0 failed** (includes updated `unknown_actions_and_invalid_arguments...`
  and `session_creation_reads_and_history_are_bounded_and_redacted` with blank/missing/
  null/whitespace recent-list checks and bounded `limit: 2` truncation, plus schema
  optional-query assertions in `capability_catalog_lists_every_action_and_no_privileged_surface`).
- `cargo test --locked --offline --workspace --no-fail-fast` → **1,860 passed, 1 failed,
  56 ignored** across workspace targets. The single failure is in the untouched
  `third_party/tinyasr` crate merged in base `a1a3f20`:
  `kernels::tests::threads_same_bits` panics `attempt to subtract with overflow` at
  `third_party/tinyasr/src/kernels.rs:1832` (`let o0 = (2 * p0 - r0) * stride - c0;`) on
  aarch64 in debug mode. `git diff a1a3f20 -- third_party/tinyasr` is empty; this is
  pre-existing and out of scope for HISTORY-SESSIONS-01, not fixed here.
  All `anvil`, `anvil-agent`, `anvil-browser-session`, `anvil-catalog`, `anvil-devtools`,
  `anvil-paths`, `anvil-session` unit/integration targets and doctests passed.
- `cargo test --locked --offline --workspace --no-fail-fast --exclude tinyasr`
  → **1,828 passed, 0 failed, 56 ignored** (exit 0), confirming every other workspace
  target passes.
- `cargo check --locked --offline -p anvil-session --examples` and the release example
  build passed; `git diff --cached --check` clean.

## 5. Limitations and notes

- Measurements are from one local macOS arm64 host, one generated dataset and a warm page
  cache; they are not production user-ledger measurements. Windows and Linux were **not**
  measured (in particular no real Windows 10 22H2 evidence for this task). No claim is made
  for those platforms.
- FTS5/trigram availability depends on the bundled SQLite build; rusqlite 0.37 `bundled`
  (`libsqlite3-sys` 0.35) compiles with `-DSQLITE_ENABLE_FTS5` and was verified offline in
  this worktree. `Store::open` creates the FTS table; if a ledger's FTS table is later
  missing/broken, search retries with the old `LIKE` predicate. A non-bundled SQLite build
  without FTS5 is not a supported configuration of this crate.
- Trigger maintenance adds one `sessions.message_count` update per message insert/delete and
  FTS index maintenance per message write; append throughput was not benchmarked. The
  one-time FTS backfill cost is proportional to message count (roughly 13 s for 1M rows on
  this host) and happens once per ledger when the index is first created.
- Search semantics for >=3-character terms use FTS5 trigram substring matching for message
  text. Trigram matching is case-insensitive (including Unicode case folding), whereas
  SQLite's `LIKE` folds only ASCII; non-ASCII case-variant queries could match differently
  than the old `LIKE`. For `%` and `_`, title/preview `LIKE` wildcard behaviour is unchanged;
  message text matching treats them literally in the FTS phrase for >=3-character queries
  (shorter queries still use `LIKE`). Normal title/preview/message substring searches,
  Chinese/English case variants, quotes and punctuation are covered by tests.
- Cursor/total behaviour is intentionally identical to the old code: the cursor remains part
  of `count_sessions`'s predicate, so `total` on later pages counts rows still ahead of the
  cursor. Paging order and cursor format are untouched.
- Frontend check: `ChatHistoryProvider.tsx` issues one `listSessions` call per `refresh`
  (alongside `listProjects` in one `Promise.all`, line ~303) and only polls while a session is
  running or a running hint is pending; no obvious duplicate-read issue was found, so no
  frontend code was changed.
