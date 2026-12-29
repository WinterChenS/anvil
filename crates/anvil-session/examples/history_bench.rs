//! Benchmark the history session list/search against a generated ledger.
//!
//! ```text
//! cargo run --release -p anvil-session --example history_bench -- \
//!     --database .tmp/bench/history.sqlite --generate 2000 500 --runs 5
//! ```
//!
//! `--generate` overwrites the target file with the pre-optimization schema
//! (no `message_count`, no FTS index), so opening it exercises the migration.
//! Never point this example at a real ledger.
//!
//! The baseline timings run the old `SESSION_SELECT` and `LIKE` predicates
//! verbatim; the optimized timings call `Store::sessions`. Both return rows
//! from the same generated database, so the numbers compare like for like.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use anvil_session::{SessionQuery, Store};
use rusqlite::{Connection, params};

const OLD_SESSION_SELECT: &str = "SELECT s.id, s.runtime_id, s.title, s.status, s.native_id, s.model,
        s.project_path, s.parent_id, s.branch_at, s.allow_tools, s.tools, s.pinned, s.archived,
        s.created_at, s.updated_at, s.preview, s.agent_id, s.thinking,
        (SELECT COUNT(*) FROM messages m WHERE m.session_id = s.id)
     FROM sessions s";

const OPTIMIZED_SESSION_SELECT: &str = "SELECT s.id, s.runtime_id, s.title, s.status, s.native_id, s.model,
        s.project_path, s.parent_id, s.branch_at, s.allow_tools, s.tools, s.pinned, s.archived,
        s.created_at, s.updated_at, s.preview, s.agent_id, s.thinking, s.message_count
     FROM sessions s";

const OLD_SEARCH_PREDICATE: &str = "(s.title LIKE ?1 OR s.preview LIKE ?1 OR EXISTS (
        SELECT 1 FROM messages m
        WHERE m.session_id = s.id AND m.text LIKE ?1))";

const NEW_SEARCH_PREDICATE: &str = "(s.title LIKE ?1 OR s.preview LIKE ?1 OR s.id IN (
        SELECT m.session_id FROM messages_fts
        JOIN messages m ON m.rowid = messages_fts.rowid
        WHERE messages_fts MATCH ?2))";

struct Options {
    database: PathBuf,
    generate: Option<(i64, i64)>,
    runs: usize,
    search: String,
    limit: usize,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("history_bench: {message}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<(), String> {
    let options = parse()?;
    if let Some((sessions, messages)) = options.generate {
        generate(&options.database, sessions, messages)?;
    }
    if !options.database.is_file() {
        return Err(format!(
            "database {} does not exist; pass --generate <sessions> <messages>",
            options.database.display()
        ));
    }

    let store = Store::open(&options.database).map_err(|error| error.to_string())?;
    let connection = store.raw();

    let baseline_ids = baseline_page(connection, None, options.limit)?;
    let baseline_total = baseline_count(connection, None)?;
    let optimized = store
        .sessions(&SessionQuery {
            limit: Some(options.limit),
            ..SessionQuery::default()
        })
        .map_err(|error| error.to_string())?;
    let optimized_ids: Vec<String> = optimized
        .sessions
        .iter()
        .map(|session| session.id.clone())
        .collect();
    if optimized_ids != baseline_ids || optimized.total != baseline_total {
        return Err(format!(
            "default list mismatch: baseline ids={baseline_ids:?} total={baseline_total} \
             optimized ids={optimized_ids:?} total={}",
            optimized.total
        ));
    }

    let search_query = SessionQuery {
        search: Some(options.search.clone()),
        limit: Some(options.limit),
        ..SessionQuery::default()
    };
    let baseline_search_ids = baseline_page(connection, Some(&options.search), options.limit)?;
    let baseline_search_total = baseline_count(connection, Some(&options.search))?;
    let optimized_search = store
        .sessions(&search_query)
        .map_err(|error| error.to_string())?;
    let optimized_search_ids: Vec<String> = optimized_search
        .sessions
        .iter()
        .map(|session| session.id.clone())
        .collect();
    if optimized_search_ids != baseline_search_ids
        || optimized_search.total != baseline_search_total
    {
        return Err(format!(
            "search mismatch for {:?}: baseline ids={baseline_search_ids:?} total={baseline_search_total} \
             optimized ids={optimized_search_ids:?} total={}",
            options.search, optimized_search.total
        ));
    }

    println!(
        "database={} sessions={} messages={} runs={} limit={} search={:?}",
        options.database.display(),
        scalar(connection, "SELECT COUNT(*) FROM sessions")?,
        scalar(connection, "SELECT COUNT(*) FROM messages")?,
        options.runs,
        options.limit,
        options.search
    );
    println!(
        "default list total={} first_page={} search total={} first_page={}",
        baseline_total,
        baseline_ids.len(),
        baseline_search_total,
        baseline_search_ids.len()
    );

    println!("\n-- query plans (optimized) --");
    let like = format!("%{}%", options.search);
    let phrase = fts_phrase(&options.search);
    let args: Vec<&str> = vec![like.as_str(), phrase.as_str()];
    print_plan(
        connection,
        "list",
        &format!(
            "{OPTIMIZED_SESSION_SELECT} WHERE s.archived = 0 ORDER BY s.pinned DESC, s.updated_at DESC, s.id DESC LIMIT {}",
            options.limit + 1
        ),
        &[],
    )?;
    print_plan(
        connection,
        "count",
        "SELECT COUNT(*) FROM sessions s WHERE s.archived = 0",
        &[],
    )?;
    print_plan(
        connection,
        "search page",
        &format!(
            "{OPTIMIZED_SESSION_SELECT} WHERE s.archived = 0 AND {NEW_SEARCH_PREDICATE} ORDER BY s.pinned DESC, s.updated_at DESC, s.id DESC LIMIT {}",
            options.limit + 1
        ),
        &args[..2],
    )?;
    print_plan(
        connection,
        "search count",
        &format!(
            "SELECT COUNT(*) FROM sessions s WHERE s.archived = 0 AND {NEW_SEARCH_PREDICATE}"
        ),
        &args[..2],
    )?;

    println!("\n-- query plans (baseline) --");
    print_plan(
        connection,
        "list",
        &format!(
            "{OLD_SESSION_SELECT} WHERE s.archived = 0 ORDER BY s.pinned DESC, s.updated_at DESC, s.id DESC LIMIT {}",
            options.limit + 1
        ),
        &[],
    )?;
    print_plan(
        connection,
        "search page",
        &format!(
            "{OLD_SESSION_SELECT} WHERE s.archived = 0 AND {OLD_SEARCH_PREDICATE} ORDER BY s.pinned DESC, s.updated_at DESC, s.id DESC LIMIT {}",
            options.limit + 1
        ),
        &args[..1],
    )?;

    println!("\n-- timings --");
    let old_list_page = time(options.runs, || {
        baseline_page(connection, None, options.limit).map(|_| ())
    })?;
    print_timing("baseline default list page", &old_list_page);
    let old_list_count = time(options.runs, || baseline_count(connection, None).map(|_| ()))?;
    print_timing("baseline default list count", &old_list_count);
    let old_list_total = time(options.runs, || {
        baseline_page(connection, None, options.limit)?;
        baseline_count(connection, None)?;
        Ok(())
    })?;
    print_timing("baseline default list (page+total)", &old_list_total);

    let new_list = time(options.runs, || {
        store
            .sessions(&SessionQuery {
                limit: Some(options.limit),
                ..SessionQuery::default()
            })
            .map(|_| ())
            .map_err(|error| error.to_string())
    })?;
    print_timing("optimized default list (page+total)", &new_list);

    let old_search_page = time(options.runs, || {
        baseline_page(connection, Some(&options.search), options.limit).map(|_| ())
    })?;
    print_timing("baseline search page", &old_search_page);
    let old_search_count = time(options.runs, || {
        baseline_count(connection, Some(&options.search)).map(|_| ())
    })?;
    print_timing("baseline search count", &old_search_count);
    let old_search_total = time(options.runs, || {
        baseline_page(connection, Some(&options.search), options.limit)?;
        baseline_count(connection, Some(&options.search))?;
        Ok(())
    })?;
    print_timing("baseline search (page+total)", &old_search_total);

    let new_search = time(options.runs, || {
        store
            .sessions(&SessionQuery {
                search: Some(options.search.clone()),
                limit: Some(options.limit),
                ..SessionQuery::default()
            })
            .map(|_| ())
            .map_err(|error| error.to_string())
    })?;
    print_timing("optimized search (page+total)", &new_search);

    let single = "s-000000";
    let old_session = time(options.runs, || {
        let mut statement = connection
            .prepare(&format!("{OLD_SESSION_SELECT} WHERE s.id = ?1"))
            .map_err(|error| error.to_string())?;
        let value: i64 = statement
            .query_row(params![single], |row| row.get(18))
            .map_err(|error| error.to_string())?;
        std::hint::black_box(value);
        Ok(())
    })?;
    print_timing("baseline session read", &old_session);
    let new_session = time(options.runs, || {
        let value = store
            .session(single)
            .map_err(|error| error.to_string())?
            .message_count;
        std::hint::black_box(value);
        Ok(())
    })?;
    print_timing("optimized session read", &new_session);

    Ok(())
}

fn parse() -> Result<Options, String> {
    let mut database: Option<PathBuf> = None;
    let mut generate = None;
    let mut runs = 3usize;
    let mut search = "unique-needle-42".to_string();
    let mut limit = 50usize;
    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--database" => {
                database = args.next().map(PathBuf::from);
            }
            "--generate" => {
                let sessions: i64 = args
                    .next()
                    .and_then(|raw| raw.parse().ok())
                    .ok_or("--generate needs <sessions> <messages>")?;
                let messages: i64 = args
                    .next()
                    .and_then(|raw| raw.parse().ok())
                    .ok_or("--generate needs <sessions> <messages>")?;
                generate = Some((sessions, messages));
            }
            "--runs" => {
                runs = args
                    .next()
                    .and_then(|raw| raw.parse().ok())
                    .filter(|value: &usize| *value > 0)
                    .ok_or("--runs needs a positive integer")?;
            }
            "--search" => {
                search = args.next().ok_or("--search needs a value")?;
            }
            "--limit" => {
                limit = args
                    .next()
                    .and_then(|raw| raw.parse().ok())
                    .filter(|value: &usize| *value > 0)
                    .ok_or("--limit needs a positive integer")?;
            }
            other => return Err(format!("unknown argument {other:?}")),
        }
    }
    let database = database.ok_or("--database is required")?;
    Ok(Options {
        database,
        generate,
        runs,
        search,
        limit,
    })
}

fn generate(path: &Path, sessions: i64, per_session: i64) -> Result<(), String> {
    if path.exists() {
        std::fs::remove_file(path).map_err(|error| error.to_string())?;
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let mut connection = Connection::open(path).map_err(|error| error.to_string())?;
    connection
        .execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE sessions (
                id TEXT PRIMARY KEY,
                runtime_id TEXT NOT NULL,
                title TEXT NOT NULL,
                status TEXT NOT NULL,
                native_id TEXT NOT NULL DEFAULT '',
                model TEXT NOT NULL DEFAULT '',
                project_path TEXT NOT NULL DEFAULT '',
                parent_id TEXT NOT NULL DEFAULT '',
                branch_at INTEGER NOT NULL DEFAULT 0,
                allow_tools INTEGER NOT NULL DEFAULT 0,
                tools TEXT NOT NULL DEFAULT '',
                agent_id TEXT NOT NULL DEFAULT '',
                thinking TEXT NOT NULL DEFAULT '',
                system_prompt TEXT NOT NULL DEFAULT '',
                append_prompt TEXT NOT NULL DEFAULT '',
                skills TEXT NOT NULL DEFAULT '',
                pinned INTEGER NOT NULL DEFAULT 0,
                archived INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                preview TEXT NOT NULL DEFAULT ''
            );
            CREATE TABLE messages (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                run_id TEXT,
                role TEXT NOT NULL,
                text TEXT NOT NULL,
                seq INTEGER NOT NULL,
                created_at TEXT NOT NULL,
                meta TEXT,
                UNIQUE (session_id, seq),
                FOREIGN KEY (session_id) REFERENCES sessions (id) ON DELETE CASCADE
            );
            CREATE INDEX sessions_order ON sessions (pinned DESC, updated_at DESC, id DESC);
            CREATE INDEX messages_order ON messages (session_id, seq);",
        )
        .map_err(|error| error.to_string())?;
    let transaction = connection.transaction().map_err(|error| error.to_string())?;
    {
        let mut insert_session = transaction
            .prepare(
                "INSERT INTO sessions (id, runtime_id, title, status, model, project_path,
                                       agent_id, pinned, archived, created_at, updated_at, preview)
                 VALUES (?1, 'pi', ?2, 'idle', 'auto/fast', ?3, ?4, ?5, ?6, ?7, ?7, ?8)",
            )
            .map_err(|error| error.to_string())?;
        let mut insert_message = transaction
            .prepare(
                "INSERT INTO messages (id, session_id, run_id, role, text, seq, created_at, meta)
                 VALUES (?1, ?2, NULL, ?3, ?4, ?5, ?6, NULL)",
            )
            .map_err(|error| error.to_string())?;
        for index in 0..sessions {
            let id = format!("s-{index:06}");
            let at = format!(
                "2026-11-01T{:02}:{:02}:{:02}Z",
                index / 3600,
                (index % 3600) / 60,
                index % 60
            );
            let project = format!("D:/work/project-{}", index % 20);
            let agent = format!("agent-{}", index % 7);
            insert_session
                .execute(params![
                    id,
                    format!("历史会话 {index}"),
                    project,
                    agent,
                    i64::from(index % 50 == 0),
                    i64::from(index % 10 == 9),
                    at,
                    format!("Preview text for session {index}"),
                ])
                .map_err(|error| error.to_string())?;
            for seq in 1..=per_session {
                let role = if seq % 2 == 0 { "assistant" } else { "user" };
                let mut text = format!(
                    "第 {seq} 条消息：generate history ledger content for session {index} with \
                     repeated filler text so message rows have a realistic length for scans."
                );
                if index % 200 == 0 && seq == per_session / 2 {
                    text.push_str(" unique-needle-42");
                }
                insert_message
                    .execute(params![
                        format!("{id}:m{seq:04}"),
                        id,
                        role,
                        text,
                        seq,
                        at,
                    ])
                    .map_err(|error| error.to_string())?;
            }
        }
    }
    transaction.commit().map_err(|error| error.to_string())?;
    connection
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
        .map_err(|error| error.to_string())?;
    Ok(())
}

fn baseline_page(
    connection: &Connection,
    search: Option<&str>,
    limit: usize,
) -> Result<Vec<String>, String> {
    let (where_clause, args) = match search {
        Some(search) => (
            format!(" WHERE s.archived = 0 AND {OLD_SEARCH_PREDICATE}"),
            vec![format!("%{search}%")],
        ),
        None => (" WHERE s.archived = 0".to_string(), Vec::new()),
    };
    let sql = format!(
        "{OLD_SESSION_SELECT}{where_clause} ORDER BY s.pinned DESC, s.updated_at DESC, s.id DESC LIMIT {}",
        limit + 1
    );
    let mut statement = connection.prepare(&sql).map_err(|error| error.to_string())?;
    let rows = statement
        .query_map(rusqlite::params_from_iter(args), |row| {
            // Read the correlated count too so SQLite evaluates the hot column.
            let _: i64 = row.get(18)?;
            row.get::<_, String>(0)
        })
        .map_err(|error| error.to_string())?;
    rows.take(limit)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())
}

fn baseline_count(connection: &Connection, search: Option<&str>) -> Result<i64, String> {
    let (where_clause, args) = match search {
        Some(search) => (
            format!(" WHERE s.archived = 0 AND {OLD_SEARCH_PREDICATE}"),
            vec![format!("%{search}%")],
        ),
        None => (" WHERE s.archived = 0".to_string(), Vec::new()),
    };
    let sql = format!("SELECT COUNT(*) FROM sessions s{where_clause}");
    connection
        .query_row(&sql, rusqlite::params_from_iter(args), |row| row.get(0))
        .map_err(|error| error.to_string())
}

fn fts_phrase(search: &str) -> String {
    format!("\"{}\"", search.replace('"', "\"\""))
}

fn scalar(connection: &Connection, sql: &str) -> Result<i64, String> {
    connection
        .query_row(sql, [], |row| row.get(0))
        .map_err(|error| error.to_string())
}

fn print_plan(
    connection: &Connection,
    label: &str,
    sql: &str,
    args: &[&str],
) -> Result<(), String> {
    let explain = format!("EXPLAIN QUERY PLAN {sql}");
    println!("{label}:");
    let mut statement = match connection.prepare(&explain) {
        Ok(statement) => statement,
        Err(error) => {
            println!("  (plan unavailable: {error})");
            return Ok(());
        }
    };
    let rows = match statement.query_map(rusqlite::params_from_iter(args.iter().copied()), |row| {
        row.get::<_, String>(3)
    }) {
        Ok(rows) => rows,
        Err(error) => {
            println!("  (plan unavailable: {error})");
            return Ok(());
        }
    };
    for row in rows {
        match row {
            Ok(detail) => println!("  {detail}"),
            Err(error) => {
                println!("  (plan unavailable: {error})");
                break;
            }
        }
    }
    Ok(())
}

fn time<F>(runs: usize, mut measure: F) -> Result<Vec<f64>, String>
where
    F: FnMut() -> Result<(), String>,
{
    // Warm the page cache and SQLite statement caches.
    measure()?;
    let mut samples = Vec::with_capacity(runs);
    for _ in 0..runs {
        let started = Instant::now();
        measure()?;
        samples.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    Ok(samples)
}

fn print_timing(label: &str, samples: &[f64]) {
    let mut sorted: Vec<f64> = samples.to_vec();
    sorted.sort_by(|left, right| left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal));
    let median = sorted[sorted.len() / 2];
    let min = sorted[0];
    let max = sorted[sorted.len() - 1];
    let mean: f64 = sorted.iter().sum::<f64>() / sorted.len() as f64;
    println!(
        "{label}: min={min:.2}ms median={median:.2}ms mean={mean:.2}ms max={max:.2}ms samples={:?}",
        samples
            .iter()
            .map(|sample| format!("{sample:.2}"))
            .collect::<Vec<_>>()
    );
}
