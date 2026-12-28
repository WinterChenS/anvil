//! R0-RS02 host contract tests.
//!
//! These tests exercise the behaviour the retired Go host provided
//! (`cmd/anvil/main.go`, `theme.go`, `theme_system_windows.go`) without opening a
//! window: preflight, preferences, logging, initial injection, window options,
//! capability whitelist and the runtime asset provider.
//!
//! `HostConfig::prepare` is the only path that creates the data/WebView2/log
//! directories, and `desktop::run` only builds the Tauri app after it returns
//! `Ok`, so a rejected configuration can never create a window.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use anvil::assets::DiskAssets;
use anvil::host::{
    DATA_DIR_ENV, FRONTEND_DIST_ENV, HostConfig, HostError, INITIAL_URL_ENV, WEBVIEW_DIR_ENV,
    WINDOW_HEIGHT_ENV, WINDOW_WIDTH_ENV, preferences_path, resolve_frontend_dist,
};
use anvil::inject::{InitialState, initialization_script, render_index};
use anvil::log::{HostLog, utc_timestamp};
use anvil::options::{
    DEFAULT_HEIGHT, DEFAULT_WIDTH, MIN_HEIGHT, MIN_WIDTH, initial_url, parse_window_size,
};
use anvil::prefs::{
    LANGUAGE_EN_US, LANGUAGE_ZH_CN, PREFERENCES_FILE, PreferenceStore, Preferences, THEME_DARK,
    THEME_LIGHT, THEME_SYSTEM, normalize_language, normalize_theme, preferences_json,
    resolve_theme,
};
use anvil::state::{HostState, sanitize_probe};
use anvil::system_theme;
use tauri::utils::assets::AssetKey;

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

static UNIQUE: AtomicU64 = AtomicU64::new(0);

fn volume_of(path: &Path) -> String {
    let text = path.to_string_lossy();
    if text.len() >= 2 && text.as_bytes()[1] == b':' {
        text[..2].to_ascii_uppercase()
    } else {
        String::from("<none>")
    }
}

struct TestDir {
    path: PathBuf,
    junctions: Vec<PathBuf>,
}

impl TestDir {
    fn new(tag: &str) -> Self {
        let base = std::env::temp_dir();
        // "Everything a Windows run writes goes to D:" is a house rule for this
        // repository's Windows hosts (AGENTS.md), not a property of the code:
        // other platforms have no second volume, and asserting it there made the
        // whole contract suite unrunnable on the macOS build this branch exists
        // for.
        if cfg!(windows) {
            assert_eq!(
                volume_of(&base),
                "D:",
                "test TEMP {} is not on D:; load scripts/env-rs.ps1",
                base.display()
            );
        }
        let unique = UNIQUE.fetch_add(1, Ordering::SeqCst);
        let path = base.join(format!("anvil-rs02-{tag}-{}-{unique}", std::process::id()));
        fs::create_dir_all(&path).expect("create fixture");
        Self {
            path,
            junctions: Vec::new(),
        }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    fn junction(&mut self, name: &str, target: &Path) -> PathBuf {
        let link = self.path.join(name);
        let output = Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&link)
            .arg(target)
            .output()
            .expect("run mklink /J");
        assert!(
            output.status.success(),
            "mklink /J {} {} failed: {}{}",
            link.display(),
            target.display(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        self.junctions.push(link.clone());
        link
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        for junction in &self.junctions {
            let _ = fs::remove_dir(junction);
        }
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn env_from(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + 'static {
    let map: BTreeMap<String, String> = pairs
        .iter()
        .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
        .collect();
    move |name: &str| map.get(name).cloned()
}

fn make_dist(dir: &Path) {
    fs::create_dir_all(dir.join("assets")).expect("create dist assets");
    fs::write(
        dir.join("index.html"),
        "<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><title>Anvil</title></head><body><div id=\"root\"></div></body></html>",
    )
    .expect("write index.html");
    fs::write(dir.join("assets/app.js"), "console.log('anvil');").expect("write asset");
}

fn read_log(path: &Path) -> String {
    fs::read_to_string(path).expect("read host log")
}

fn host_error(result: Result<HostConfig, HostError>) -> HostError {
    match result {
        Ok(_) => panic!("expected a preflight error"),
        Err(error) => error,
    }
}

// ---------------------------------------------------------------------------
// Window size options (Go: parseWindowSize)
// ---------------------------------------------------------------------------

#[test]
fn window_size_defaults_match_the_frozen_geometry() {
    let (size, warnings) = parse_window_size("", "");
    assert_eq!((size.width, size.height), (DEFAULT_WIDTH, DEFAULT_HEIGHT));
    assert_eq!((size.width, size.height), (1180, 820));
    assert_eq!((MIN_WIDTH, MIN_HEIGHT), (360, 560));
    assert!(warnings.is_empty());
}

#[test]
fn window_size_accepts_valid_overrides() {
    let (size, warnings) = parse_window_size(" 1000 ", "700");
    assert_eq!((size.width, size.height), (1000, 700));
    assert!(warnings.is_empty());
}

#[test]
fn window_size_rejects_invalid_and_out_of_range_values() {
    let (size, warnings) = parse_window_size("100", "5000");
    assert_eq!((size.width, size.height), (DEFAULT_WIDTH, DEFAULT_HEIGHT));
    assert_eq!(warnings.len(), 2);
    assert_eq!(
        warnings[0],
        "ANVIL_WINDOW_WIDTH=\"100\" is invalid or outside 360..3840; using 1180"
    );
    assert_eq!(
        warnings[1],
        "ANVIL_WINDOW_HEIGHT=\"5000\" is invalid or outside 560..2160; using 820"
    );

    let (_, warnings) = parse_window_size("abc", "");
    assert_eq!(warnings.len(), 1);
    let (_, warnings) = parse_window_size("1180", "2161");
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("ANVIL_WINDOW_HEIGHT"));
}

// ---------------------------------------------------------------------------
// Initial route (Go: initialURLFromEnv)
// ---------------------------------------------------------------------------

#[test]
fn initial_url_accepts_same_origin_paths() {
    assert_eq!(initial_url(""), ("/".to_string(), None));
    assert_eq!(initial_url("   "), ("/".to_string(), None));
    assert_eq!(initial_url("/chat"), ("/chat".to_string(), None));
    assert_eq!(initial_url(" /settings "), ("/settings".to_string(), None));
}

#[test]
fn initial_url_rejects_external_and_malformed_values() {
    for raw in ["https://evil.example/", "//evil.example/x", "chat", "/a b"] {
        let (value, warning) = initial_url(raw);
        assert_eq!(value, "/", "raw {raw:?}");
        let warning = warning.expect("warning");
        assert!(
            warning.starts_with("window-options: invalid ANVIL_INITIAL_URL"),
            "raw {raw:?}: {warning}"
        );
    }
}

// ---------------------------------------------------------------------------
// Preferences (Go: themeState load/normalize/write)
// ---------------------------------------------------------------------------

fn log_in(dir: &Path) -> HostLog {
    HostLog::open(&dir.join("logs")).expect("open host log")
}

#[test]
fn preferences_default_to_system_and_zh_cn_when_the_file_is_missing() {
    let dir = TestDir::new("prefs-missing");
    let log = log_in(dir.path());
    let store = PreferenceStore::load(dir.path(), &log);
    assert_eq!(
        store.snapshot(),
        Preferences {
            theme: THEME_SYSTEM.to_string(),
            language: LANGUAGE_ZH_CN.to_string(),
            close_to_background: true,
            notify_on_completion: true,
        }
    );
    assert!(!read_log(log.path()).contains("theme-options:"));
}

#[test]
fn preferences_fall_back_and_log_on_invalid_json() {
    let dir = TestDir::new("prefs-invalid");
    let log = log_in(dir.path());
    fs::write(dir.join(PREFERENCES_FILE), b"{ not json").expect("write invalid prefs");
    let store = PreferenceStore::load(dir.path(), &log);
    assert_eq!(store.snapshot().theme, THEME_SYSTEM);
    assert_eq!(store.snapshot().language, LANGUAGE_ZH_CN);
    assert!(store.snapshot().close_to_background);
    assert!(read_log(log.path()).contains("theme-options: invalid preferences file"));
}

#[test]
fn preferences_normalize_unknown_values_and_log_them() {
    let dir = TestDir::new("prefs-unknown");
    let log = log_in(dir.path());
    fs::write(
        dir.join(PREFERENCES_FILE),
        br#"{"theme":"neon","language":"fr-FR"}"#,
    )
    .expect("write prefs");
    let store = PreferenceStore::load(dir.path(), &log);
    assert_eq!(store.snapshot().theme, THEME_SYSTEM);
    assert_eq!(store.snapshot().language, LANGUAGE_ZH_CN);
    let log_text = read_log(log.path());
    assert!(log_text.contains("theme-options: unknown theme \"neon\"; using system"));
    assert!(log_text.contains("i18n-options: unknown language \"fr-FR\"; using zh-CN"));
}

#[test]
fn preferences_accept_valid_values_and_case_insensitive_theme() {
    let dir = TestDir::new("prefs-valid");
    let log = log_in(dir.path());
    fs::write(
        dir.join(PREFERENCES_FILE),
        br#"{"theme":" DARK ","language":"en-US"}"#,
    )
    .expect("write prefs");
    let store = PreferenceStore::load(dir.path(), &log);
    assert_eq!(store.snapshot().theme, THEME_DARK);
    assert_eq!(store.snapshot().language, LANGUAGE_EN_US);
    assert!(!read_log(log.path()).contains("unknown"));
}

#[test]
fn legacy_preferences_without_notify_field_default_to_enabled() {
    let dir = TestDir::new("prefs-legacy-notify");
    let log = log_in(dir.path());
    fs::write(
        dir.join(PREFERENCES_FILE),
        br#"{"theme":"light","language":"zh-CN","closeToBackground":false}"#,
    )
    .expect("write legacy prefs");
    let store = PreferenceStore::load(dir.path(), &log);
    assert_eq!(store.snapshot().theme, THEME_LIGHT);
    assert!(!store.snapshot().close_to_background);
    assert!(
        store.snapshot().notify_on_completion,
        "a file from before the field existed must default to notifications on"
    );
}

#[test]
fn preferences_response_exposes_notify_on_completion_and_validates_patch() {
    let fixture = EnvFixture::new("state-prefs");
    let config = fixture.prepare(&[]).expect("valid preflight");
    let state = HostState::new(
        config,
        false,
        std::sync::Arc::new(std::sync::Mutex::new(None)),
    );
    let snapshot = state.snapshot();
    assert!(snapshot.notify_on_completion);
    let value = serde_json::to_value(&snapshot).expect("serialize response");
    assert_eq!(value["notifyOnCompletion"], true);

    let error = state
        .set_preferences(None, None, None, None)
        .expect_err("empty patch must be rejected");
    assert!(error.contains("notifyOnCompletion"), "{error}");

    let changed = state
        .set_preferences(None, None, None, Some(false))
        .expect("set notifyOnCompletion");
    assert!(!changed.notify_on_completion);
    let body = fs::read_to_string(fixture.data().join(PREFERENCES_FILE))
        .expect("read persisted preferences");
    let persisted: serde_json::Value = serde_json::from_str(&body).expect("parse preferences");
    assert_eq!(persisted["notifyOnCompletion"], false);
    assert!(body.ends_with('\n'), "trailing newline kept: {body:?}");
}

#[test]
fn preferences_write_is_two_space_json_with_trailing_newline_and_atomic_replace() {
    let dir = TestDir::new("prefs-write");
    let log = log_in(dir.path());
    let store = PreferenceStore::load(dir.path(), &log);

    store.set_theme("dark").expect("set theme");
    let path = dir.join(PREFERENCES_FILE);
    let body = fs::read_to_string(&path).expect("read preferences");
    assert_eq!(
        body,
        "{\n  \"theme\": \"dark\",\n  \"language\": \"zh-CN\",\n  \"closeToBackground\": true,\n  \"notifyOnCompletion\": true\n}\n"
    );
    assert!(
        !path.with_extension("json.tmp").exists(),
        "tmp file left behind"
    );
    assert_eq!(store.snapshot().theme, THEME_DARK);

    store.set_language("en-US", &log).expect("set language");
    let body = fs::read_to_string(&path).expect("read preferences");
    assert_eq!(
        body,
        "{\n  \"theme\": \"dark\",\n  \"language\": \"en-US\",\n  \"closeToBackground\": true,\n  \"notifyOnCompletion\": true\n}\n"
    );
    assert!(read_log(log.path()).contains("i18n-options: language=en-US"));
    assert_eq!(
        preferences_json(&store.snapshot()),
        "{\n  \"theme\": \"dark\",\n  \"language\": \"en-US\",\n  \"closeToBackground\": true,\n  \"notifyOnCompletion\": true\n}\n"
    );
    store
        .set_close_to_background(false)
        .expect("set close to background");
    assert!(!store.snapshot().close_to_background);
    let body = fs::read_to_string(&path).expect("read preferences");
    assert!(body.contains("\"closeToBackground\": false"), "{body}");

    store
        .set_notify_on_completion(false)
        .expect("set notify on completion");
    assert!(!store.snapshot().notify_on_completion);
    assert_eq!(
        preferences_json(&store.snapshot()),
        "{\n  \"theme\": \"dark\",\n  \"language\": \"en-US\",\n  \"closeToBackground\": false,\n  \"notifyOnCompletion\": false\n}\n"
    );
}

#[test]
fn preferences_reject_unknown_values_without_writing() {
    let dir = TestDir::new("prefs-reject");
    let log = log_in(dir.path());
    let store = PreferenceStore::load(dir.path(), &log);
    let error = store.set_theme("neon").expect_err("unknown theme");
    assert!(error.contains("unknown theme"), "{error}");
    assert!(
        !dir.join(PREFERENCES_FILE).exists(),
        "invalid value was written"
    );
    let error = store
        .set_language("fr-FR", &log)
        .expect_err("unknown language");
    assert!(error.contains("unknown language"), "{error}");
    assert_eq!(normalize_theme("Light"), Some(THEME_LIGHT));
    assert_eq!(normalize_theme("SYSTEM"), Some(THEME_SYSTEM));
    assert_eq!(normalize_theme("neon"), None);
    assert_eq!(normalize_language("zh-CN"), Some(LANGUAGE_ZH_CN));
    assert_eq!(normalize_language("en-GB"), None);
}

#[test]
fn theme_resolution_matches_the_host() {
    assert_eq!(resolve_theme(THEME_SYSTEM, true), THEME_DARK);
    assert_eq!(resolve_theme(THEME_SYSTEM, false), THEME_LIGHT);
    assert_eq!(resolve_theme(THEME_LIGHT, true), THEME_LIGHT);
    assert_eq!(resolve_theme(THEME_DARK, false), THEME_DARK);
}

// ---------------------------------------------------------------------------
// Log format and prefixes
// ---------------------------------------------------------------------------

#[test]
fn log_timestamp_is_utc_and_go_compatible() {
    let epoch = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    assert_eq!(utc_timestamp(epoch), "2023/11/14 22:13:20");
    let epoch = std::time::UNIX_EPOCH;
    assert_eq!(utc_timestamp(epoch), "1970/01/01 00:00:00");
}

#[test]
fn host_log_appends_timestamped_lines_to_the_data_directory() {
    let dir = TestDir::new("log");
    let log = log_in(dir.path());
    assert!(log.path().ends_with(Path::new("logs").join("anvil.log")));
    log.info("theme: mode=dark resolved=dark bg=rgb(0, 0, 0)");
    log.info("layout-probe: viewport=1180x820");
    let text = read_log(log.path());
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2);
    assert!(lines[0].starts_with("20"), "line: {}", lines[0]);
    assert!(lines[0].contains(" theme: mode=dark resolved=dark bg=rgb(0, 0, 0)"));
    assert!(lines[1].contains(" layout-probe: viewport=1180x820"));
}

#[test]
fn probe_sanitizing_collapses_newlines_and_caps_length() {
    assert_eq!(sanitize_probe("a\r\nb\tc"), "a  b\tc");
    assert_eq!(sanitize_probe("   "), "");
    let long = "x".repeat(600);
    assert_eq!(sanitize_probe(&long).chars().count(), 512);
}

/// The native runner tails `anvil.log` while the client runs, so the log handle
/// must not lock the file. Go's `os.OpenFile` shares read/write/delete; the
/// default `std::fs` mode does not, and the R0-RS02 acceptance hit exactly that
/// ("file is being used by another process") when reading the live log.
#[test]
fn host_log_stays_readable_while_the_host_holds_it() {
    let dir = TestDir::new("log-sharing");
    let log = log_in(dir.path());
    log.info("starting: data=D:\\probe");

    let text = std::fs::read_to_string(log.path()).expect("the live log must be readable");
    assert!(text.contains("starting: data=D:\\probe"));

    // A plain write-mode reader (like `Get-Content`) must work too.
    let mut file = std::fs::File::open(log.path()).expect("open the live log for reading");
    let mut buffer = String::new();
    use std::io::Read as _;
    file.read_to_string(&mut buffer).expect("read the live log");
    assert!(buffer.contains("starting:"));

    log.info("theme-options: mode=system resolved=dark");
    let after = std::fs::read_to_string(log.path()).expect("still readable after append");
    assert_eq!(after.lines().count(), 2);
}

// ---------------------------------------------------------------------------
// First-frame injection
// ---------------------------------------------------------------------------

#[test]
fn initialization_script_contains_the_persisted_state() {
    let state = InitialState::new(
        &Preferences {
            theme: THEME_DARK.to_string(),
            language: LANGUAGE_EN_US.to_string(),
            close_to_background: true,
            notify_on_completion: true,
        },
        true,
    );
    let script = initialization_script(&state);
    assert!(script.contains("window.__ANVIL_INITIAL_THEME__={mode:state.mode,resolved:state.resolved,systemDark:state.systemDark};"));
    assert!(script.contains("\"mode\":\"dark\""));
    assert!(script.contains("\"resolved\":\"dark\""));
    assert!(script.contains("\"language\":\"en-US\""));
    assert!(script.contains("\"systemDark\":true"));
    assert!(script.contains("el.dataset.theme=state.resolved"));
    assert!(script.contains("el.style.colorScheme=state.resolved"));
    assert!(script.contains("el.lang=state.language"));
    // No whitespace/newline before the first frame work: a single-line script.
    assert!(!script.contains('\n'));
}

#[test]
fn render_index_injects_before_head_and_sets_the_language() {
    let state = InitialState::new(
        &Preferences {
            theme: THEME_SYSTEM.to_string(),
            language: LANGUAGE_EN_US.to_string(),
            close_to_background: true,
            notify_on_completion: true,
        },
        false,
    );
    let html =
        "<!doctype html><html lang=\"zh-CN\"><head><title>Anvil</title></head><body></body></html>";
    let rendered = render_index(html, &state);
    assert!(rendered.contains("<html lang=\"en-US\">"));
    let script_index = rendered.find("<script>").expect("script");
    let head_end = rendered.find("</head>").expect("head end");
    assert!(script_index < head_end, "script must be inside head");
    assert!(rendered.contains("\"resolved\":\"light\""));
    assert!(rendered.contains("__ANVIL_INITIAL_LANGUAGE__"));
}

#[test]
fn render_index_prepends_when_no_head_exists() {
    let state = InitialState::new(&Preferences::default(), false);
    let rendered = render_index("<html><body>hi</body></html>", &state);
    assert!(rendered.starts_with("<script>"));
    assert!(rendered.ends_with("</body></html>"));
}

// ---------------------------------------------------------------------------
// Preflight (Go: appDataDir/EnsureDir/routes)
// ---------------------------------------------------------------------------

struct EnvFixture {
    dir: TestDir,
}

impl EnvFixture {
    fn new(tag: &str) -> Self {
        let dir = TestDir::new(tag);
        let dist = dir.join("dist");
        make_dist(&dist);
        Self { dir }
    }

    fn data(&self) -> PathBuf {
        self.dir.join("data")
    }

    fn dist(&self) -> PathBuf {
        self.dir.join("dist")
    }

    fn pairs(&self) -> Vec<(&'static str, String)> {
        vec![
            (DATA_DIR_ENV, self.data().to_string_lossy().into_owned()),
            (
                FRONTEND_DIST_ENV,
                self.dist().to_string_lossy().into_owned(),
            ),
        ]
    }

    fn prepare(&self, extra: &[(&str, &str)]) -> Result<HostConfig, HostError> {
        let mut pairs = self.pairs();
        for (key, value) in extra {
            pairs.push((*key, (*value).to_string()));
        }
        let refs: Vec<(&str, &str)> = pairs.iter().map(|(k, v)| (*k, v.as_str())).collect();
        HostConfig::prepare(&env_from(&refs))
    }
}

#[test]
fn preflight_rejects_missing_empty_and_relative_data_directory() {
    let fixture = EnvFixture::new("preflight-invalid");
    let dist = fixture.dist().to_string_lossy().into_owned();
    let env = env_from(&[(FRONTEND_DIST_ENV, &dist)]);
    let error = host_error(HostConfig::prepare(&env));
    assert!(
        matches!(error, HostError::DataDirectory(_)),
        "got {error:?}"
    );
    assert!(error.to_string().contains("ANVIL_DATA_DIR is required"));

    for raw in ["   ", r"relative\data"] {
        let env = env_from(&[(DATA_DIR_ENV, raw), (FRONTEND_DIST_ENV, &dist)]);
        let error = host_error(HostConfig::prepare(&env));
        assert!(
            matches!(error, HostError::DataDirectory(_)),
            "{raw:?} gave {error:?}"
        );
    }
}

#[test]
fn preflight_accepts_a_writable_directory_on_any_volume() {
    let fixture = EnvFixture::new("preflight-any-volume");
    let dist = fixture.dist().to_string_lossy().into_owned();
    // The per-user data dir (%USERPROFILE%\.anvil) lives on the profile drive,
    // typically C:. The old D:-only rule rejected it; it must be accepted now.
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let target = std::env::temp_dir().join(format!("anvil-any-volume-{}-{seq}", std::process::id()));
    let _ = fs::remove_dir_all(&target);
    let target_text = target.to_string_lossy().into_owned();

    let env = env_from(&[(DATA_DIR_ENV, &target_text), (FRONTEND_DIST_ENV, &dist)]);
    let config = HostConfig::prepare(&env).expect("a writable non-D: data directory must be accepted");
    assert!(config.data_dir.is_dir(), "data dir was not created");
    assert!(config.log.path().is_file(), "log was not created");
    drop(config);
    let _ = fs::remove_dir_all(&target);
}

/// NTFS junctions have no macOS or Linux equivalent, and the `mklink` call this
/// drives only exists on Windows.
#[cfg(windows)]
#[test]
fn preflight_resolves_a_junction_to_its_real_target() {
    let mut fixture = EnvFixture::new("preflight-junction");
    // A junction is a reparse point. The host must resolve it and operate on the
    // real target rather than the link's own spelling. Cross-volume junctions are
    // now legal because the data dir may live on any drive.
    let target = std::env::temp_dir().join(format!("anvil-junction-{}", std::process::id()));
    let _ = fs::remove_dir_all(&target);
    fs::create_dir_all(&target).expect("create junction target");
    let link = fixture.dir.junction("to-target", &target);
    let nested = link.join("nested");
    let dist = fixture.dist().to_string_lossy().into_owned();
    let nested_text = nested.to_string_lossy().into_owned();

    let env = env_from(&[(DATA_DIR_ENV, &nested_text), (FRONTEND_DIST_ENV, &dist)]);
    let config = HostConfig::prepare(&env).expect("a junction to a writable target must resolve");
    assert!(
        config.data_dir.ends_with("nested"),
        "data dir was not resolved: {}",
        config.data_dir.display()
    );
    assert!(
        target.join("nested").is_dir(),
        "the host did not write into the junction target"
    );
    drop(config);
    let _ = fs::remove_dir_all(&target);
}

/// The D:-only data directory is a rule for this repository's Windows hosts
/// (AGENTS.md), not behaviour of the code: on macOS the same assertion would be
/// asking for a volume that does not exist.
#[cfg(windows)]
#[test]
fn preflight_creates_missing_data_webview_and_log_directories_on_d() {
    let fixture = EnvFixture::new("preflight-ok");
    let config = fixture.prepare(&[]).expect("valid preflight");
    assert_eq!(volume_of(&config.data_dir), "D:");
    assert!(config.data_dir.is_dir());
    assert_eq!(
        config.data_dir,
        anvil_paths::final_path(&fixture.data()).expect("final path")
    );
    assert_eq!(config.webview_dir, config.data_dir.join("webview2"));
    assert!(config.webview_dir.is_dir());
    assert_eq!(config.log_dir, config.data_dir.join("logs"));
    assert!(config.log.path().is_file());
    assert_eq!(config.size.width, DEFAULT_WIDTH);
    assert_eq!(config.size.height, DEFAULT_HEIGHT);
    assert_eq!(config.initial_url, "/");
    assert_eq!(config.initial_path(), "index.html");
    assert_eq!(
        preferences_path(&config.data_dir),
        config.data_dir.join(PREFERENCES_FILE)
    );
}

#[test]
fn preflight_honours_the_webview_override_and_initial_route() {
    let fixture = EnvFixture::new("preflight-override");
    let webview = fixture.dir.join("webview-custom");
    let webview_text = webview.to_string_lossy().into_owned();
    let config = fixture
        .prepare(&[
            (WEBVIEW_DIR_ENV, &webview_text),
            (INITIAL_URL_ENV, "/chat"),
            (WINDOW_WIDTH_ENV, "1000"),
            (WINDOW_HEIGHT_ENV, "700"),
        ])
        .expect("valid preflight");
    assert_eq!(
        config.webview_dir,
        anvil_paths::final_path(&webview).expect("final path")
    );
    assert!(config.webview_dir.is_dir());
    assert_eq!(config.initial_url, "/chat");
    assert_eq!(config.initial_path(), "chat");
    assert_eq!((config.size.width, config.size.height), (1000, 700));
    assert!(config.size_warnings.is_empty());
    assert!(config.initial_url_warning.is_none());
}

#[test]
fn preflight_loads_persisted_preferences_and_logs_startup_lines() {
    let fixture = EnvFixture::new("preflight-startup");
    fs::create_dir_all(fixture.data()).expect("create data dir");
    fs::write(
        fixture.data().join(PREFERENCES_FILE),
        "{\"theme\": \"dark\", \"language\": \"en-US\"}\n",
    )
    .expect("write prefs");
    let config = fixture
        .prepare(&[
            (WINDOW_WIDTH_ENV, "100"),
            (INITIAL_URL_ENV, "https://evil.example/x"),
        ])
        .expect("valid preflight");
    assert_eq!(config.preferences.snapshot().theme, THEME_DARK);
    assert_eq!(config.preferences.snapshot().language, LANGUAGE_EN_US);
    assert_eq!(config.size_warnings.len(), 1);
    assert!(config.initial_url_warning.is_some());

    config.log_startup(false);
    let log_text = read_log(config.log.path());
    assert!(
        log_text.contains("theme-options: mode=dark resolved=dark"),
        "{log_text}"
    );
    assert!(
        log_text.contains("i18n-options: language=en-US"),
        "{log_text}"
    );
    assert!(
        log_text.contains(
            "window-options: ANVIL_WINDOW_WIDTH=\"100\" is invalid or outside 360..3840; using 1180"
        ),
        "{log_text}"
    );
    assert!(
        log_text.contains(&format!(
            "starting: dist={} data={} webview={}",
            config.dist_dir.display(),
            config.data_dir.display(),
            config.webview_dir.display()
        )),
        "{log_text}"
    );
    assert!(
        log_text.contains("window-options: requested=1180x820 min=360x560"),
        "{log_text}"
    );
    assert!(
        log_text.contains(
            "window-options: invalid ANVIL_INITIAL_URL \"https://evil.example/x\"; using /"
        ),
        "{log_text}"
    );
    assert!(
        log_text.contains("window-options: initialURL=/"),
        "{log_text}"
    );
}

#[test]
fn frontend_dist_resolution_uses_the_override_then_falls_back() {
    let dir = TestDir::new("dist");
    let dist = dir.join("dist");
    make_dist(&dist);
    let text = dist.to_string_lossy().into_owned();
    let env = env_from(&[(FRONTEND_DIST_ENV, &text)]);
    let resolved = resolve_frontend_dist(&env, None, None).expect("override");
    assert_eq!(resolved, dist.canonicalize().expect("canonical"));

    let cwd = dir.join("cwd");
    let fallback = cwd.join("frontend").join("dist");
    make_dist(&fallback);
    let env = env_from(&[]);
    let resolved = resolve_frontend_dist(&env, Some(cwd.as_path()), None).expect("cwd fallback");
    assert_eq!(resolved, fallback.canonicalize().expect("canonical"));

    let empty = TestDir::new("dist-missing");
    let env = env_from(&[]);
    let error = resolve_frontend_dist(&env, Some(empty.path()), None).expect_err("missing dist");
    assert!(matches!(error, HostError::FrontendDist(_)), "{error:?}");
    assert!(error.to_string().contains("index.html"), "{error}");
}

// ---------------------------------------------------------------------------
// Runtime asset provider (serves the built frontend from disk)
// ---------------------------------------------------------------------------

#[test]
fn asset_provider_serves_the_frontend_and_rewrites_index() {
    let dir = TestDir::new("assets");
    let dist = dir.join("dist");
    make_dist(&dist);
    let assets = DiskAssets::load(&dist).expect("load assets");
    assert_eq!(assets.asset_count(), 2);
    assert_eq!(assets.dist(), dist.canonicalize().expect("canonical"));

    let key = AssetKey::from("index.html");
    let initial = <DiskAssets as tauri::Assets<tauri::Wry>>::get(&assets, &key)
        .expect("index.html served")
        .into_owned();
    let initial = String::from_utf8(initial).expect("utf8 html");
    assert!(
        !initial.contains("__ANVIL_INITIAL_THEME__"),
        "no injection before it is set"
    );

    assets.set_injection(InitialState::new(
        &Preferences {
            theme: THEME_DARK.to_string(),
            language: LANGUAGE_EN_US.to_string(),
            close_to_background: true,
            notify_on_completion: true,
        },
        true,
    ));
    let injected = <DiskAssets as tauri::Assets<tauri::Wry>>::get(&assets, &key)
        .expect("index.html served")
        .into_owned();
    let injected = String::from_utf8(injected).expect("utf8 html");
    assert!(injected.contains("<html lang=\"en-US\">"));
    assert!(injected.contains("\"mode\":\"dark\""));
    assert!(injected.contains("\"resolved\":\"dark\""));
    assert!(injected.contains("__ANVIL_INITIAL_LANGUAGE__"));

    let asset_key = AssetKey::from("assets/app.js");
    let script = <DiskAssets as tauri::Assets<tauri::Wry>>::get(&assets, &asset_key)
        .expect("asset served")
        .into_owned();
    assert_eq!(script, b"console.log('anvil');");

    let keys: Vec<String> = <DiskAssets as tauri::Assets<tauri::Wry>>::iter(&assets)
        .map(|(key, _)| key.into_owned())
        .collect();
    assert_eq!(
        keys,
        vec!["/assets/app.js".to_string(), "/index.html".to_string()]
    );
}

#[test]
fn asset_provider_requires_index_html() {
    let dir = TestDir::new("assets-empty");
    let dist = dir.join("dist");
    fs::create_dir_all(&dist).expect("create dist");
    fs::write(dist.join("app.js"), "x").expect("write file");
    let error = match DiskAssets::load(&dist) {
        Ok(_) => panic!("missing index.html must fail"),
        Err(error) => error,
    };
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    assert!(error.to_string().contains("index.html"));
}

// ---------------------------------------------------------------------------
// Capability whitelist + Tauri configuration
// ---------------------------------------------------------------------------

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn capability_grants_only_the_main_window_and_the_host_commands() {
    let capability =
        fs::read_to_string(manifest_dir().join("capabilities/main.json")).expect("read capability");
    let value: serde_json::Value = serde_json::from_str(&capability).expect("parse capability");
    // Scoped by webview, not by window: a window-scoped capability also covers
    // every child webview of that window, and the pane's webview renders
    // whatever external page the user opened.
    assert!(
        value.get("windows").is_none(),
        "the main capability must not be window-scoped; that would also grant the browser pane"
    );
    let webviews = value["webviews"].as_array().expect("webviews array");
    assert_eq!(
        webviews
            .iter()
            .map(|item| item.as_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["main"]
    );
    assert!(
        !permissions_include(&value, "allow-browser-page-reply"),
        "the pane's reply command must not be granted to the app's own webview"
    );
    let permissions: Vec<&str> = value["permissions"]
        .as_array()
        .expect("permissions array")
        .iter()
        .map(|item| item.as_str().expect("string permission"))
        .collect();
    assert_eq!(
        permissions,
        vec![
            "core:event:default",
            "core:window:allow-start-dragging",
            "core:window:allow-internal-toggle-maximize",
            "core:window:allow-minimize",
            "core:window:allow-toggle-maximize",
            "core:window:allow-close",
            "allow-get-preferences",
            "allow-set-preferences",
            "allow-notification-test",
            "allow-log-event",
            "allow-open-external",
            "allow-read-image-preview",
            "allow-save-pasted-image",
            "allow-read-clipboard-text",
            "allow-catalog-snapshot",
            "allow-catalog-refresh",
            "allow-catalog-sync",
            "allow-catalog-sync-inventory",
            "allow-catalog-add-model",
            "allow-catalog-verify-model",
            "allow-catalog-set-default-model",
            "allow-catalog-set-model-enabled",
            "allow-catalog-mark-setup-done",
            "allow-catalog-save-agent",
            "allow-catalog-delete-agent",
            "allow-subagent-overview",
            "allow-catalog-probe-mcp",
            "allow-catalog-add-mcp",
            "allow-catalog-test-mcp",
            "allow-catalog-remove-mcp",
            "allow-session-list",
            "allow-session-detail",
            "allow-session-events",
            "allow-session-latest-seq",
            "allow-session-open",
            "allow-session-send",
            "allow-session-abort",
            "allow-session-steer",
            "allow-session-context",
            "allow-session-rename",
            "allow-session-set-model",
            "allow-session-set-project",
            "allow-file-preview",
            "allow-path-preview",
            "allow-path-open",
            "allow-path-reveal",
            "allow-path-copy",
            "allow-path-download",
            "allow-worker-overview",
            "allow-browser-open",
            "allow-browser-open-path",
            "allow-browser-tabs",
            "allow-browser-tab-new",
            "allow-browser-tab-select",
            "allow-browser-tab-close",
            "allow-browser-bounds",
            "allow-browser-close",
            "allow-browser-status",
            "allow-browser-action",
            "allow-browser-scroll",
            "allow-session-pin",
            "allow-session-archive",
            "allow-session-delete",
            "allow-session-projects",
            "allow-session-unbind-project",
            "allow-session-fork",
            "allow-session-compact",
            "allow-session-approve",
            "allow-session-extension-ui",
            "allow-session-context-list",
            "allow-session-rail",
            "allow-session-export",
            "allow-session-audit",
            "allow-session-audit-export",
            "allow-workbench-overview",
            "allow-memory-overview",
            "allow-memory-save",
            "allow-memory-update",
            "allow-memory-delete",
            "allow-memory-clear",
            "allow-memory-set-switches",
            "allow-agent-runs",
            "allow-workspace-defaults",
            "allow-workspace-ensure",
            "allow-workspace-create",
            "allow-workspace-pick",
            "allow-workspace-pick-file",
            "allow-workspace-pick-files",
            "allow-pi-subagent-status",
            "allow-pi-subagent-install",
            "allow-pi-subagent-update",
            "allow-native-subagents-status",
            "allow-native-subagents-control",
            "allow-pi-extensions",
            "allow-app-update-check",
            "allow-app-update-install",
            "allow-runtime-install",
            "allow-runtime-update-check",
            "allow-pi-providers",
            "allow-pi-provider-set-key",
            "allow-pi-provider-logout",
            "allow-pi-provider-models-fetch",
            "allow-pi-provider-models",
            "allow-pi-provider-models-import",
            "allow-pi-provider-custom-save",
            "allow-pi-provider-model-limits",
            "allow-pi-provider-custom-remove",
            "allow-pi-provider-login",
            "allow-pi-provider-login-submit",
            "allow-pi-provider-login-cancel",
            "allow-schedule-overview",
            "allow-schedule-save",
            "allow-schedule-delete",
            "allow-schedule-toggle",
            "allow-schedule-run-now",
            "allow-schedule-calendar",
            "allow-library-overview",
            "allow-library-import",
            "allow-library-export",
            "allow-library-preview",
            "allow-library-reveal",
            "allow-connectors-overview",
            "allow-connector-save",
            "allow-connector-delete",
            "allow-connector-toggle",
            "allow-connector-probe",
            "allow-channels-overview",
            "allow-channel-save",
            "allow-channel-delete",
            "allow-channel-toggle",
            "allow-channel-restart",
            "allow-channel-peers",
            "allow-channel-rename-peer",
            "allow-channel-push",
            "allow-skill-detail",
            "allow-skill-read-file",
            "allow-skill-save-file",
            "allow-skill-create",
            "allow-skill-import",
            "allow-skill-remove",
            "allow-pi-runtime-status",
            "allow-pi-import-plan",
            "allow-pi-import-run",
            "allow-meeting-capabilities",
            // The microphone status, the one-time request and the privacy pane:
            // the recording page asks before anything is recorded, and a denial
            // needs somewhere to send the reader.
            "allow-meeting-permission",
            "allow-meeting-request-permission",
            "allow-meeting-open-privacy-settings",
            "allow-meeting-devices",
            "allow-meeting-list",
            "allow-meeting-detail",
            "allow-meeting-recording-snapshot",
            "allow-meeting-start",
            "allow-meeting-pause",
            "allow-meeting-resume",
            "allow-meeting-stop",
            "allow-meeting-rename",
            "allow-meeting-delete",
            "allow-meeting-pick-audio",
            "allow-meeting-import",
            "allow-meeting-cancel-import",
            "allow-meeting-exit-choice",
            "allow-meeting-exit-prompt",
            "allow-meeting-mark-deletion",
            "allow-meeting-pending-deletions",
            "allow-meeting-delete-line",
            "allow-meeting-delete-lines",
            "allow-meeting-delete-selection",
            "allow-meeting-artifacts",
            "allow-meeting-adopt-title",
            "allow-meeting-open-artifact",
            "allow-meeting-artifact-text",
            "allow-meeting-summary-requested",
            "allow-meeting-set-summary-requested",
            "allow-meeting-levels",
            "allow-meeting-live-preview",
            "allow-meeting-set-live-preview",
            "allow-meeting-live-transcript",
            "allow-meeting-overlay",
            "allow-meeting-overlay-set-pinned",
            "allow-meeting-overlay-show",
            "allow-meeting-overlay-focus",
            "allow-meeting-overlay-set-collapsed",
            "allow-meeting-playback",
            "allow-meeting-transcript",
            "allow-meeting-language",
            "allow-meeting-set-language",
            "allow-meeting-models",
            "allow-meeting-model-status",
            "allow-meeting-model-install",
            "allow-meeting-model-cancel",
            "allow-meeting-model-select",
            "allow-meeting-model-delete",
            "allow-meeting-transcribe",
            "allow-meeting-cancel-transcription",
            "allow-meeting-prepare-chat",
            "allow-meeting-export-audio",
            "allow-meeting-install-skill",
            "allow-superbot-snapshot",
            "allow-superbot-command",
            "allow-superbot-submit-credential",
            "allow-anvi-ui-snapshot",
            "allow-anvi-ui-command"
        ]
    );
    // The window chrome is granted one verb at a time: the page draws its own
    // controls and needs exactly these. Anything else under `core:window` (or any
    // `core:webview` permission) would let a compromised page move, resize or
    // script something the app never asked for.
    const WINDOW_VERBS: [&str; 5] = [
        "core:window:allow-start-dragging",
        "core:window:allow-internal-toggle-maximize",
        "core:window:allow-minimize",
        "core:window:allow-toggle-maximize",
        "core:window:allow-close",
    ];
    for permission in &permissions {
        if permission.starts_with("core:window") {
            assert!(
                WINDOW_VERBS.contains(permission),
                "unexpected broad permission {permission}"
            );
        }
        assert!(
            !permission.starts_with("core:webview"),
            "unexpected broad permission {permission}"
        );
    }

    let permissions_file = fs::read_to_string(manifest_dir().join("permissions/anvil.toml"))
        .expect("read permissions");
    for command in anvil::APP_COMMANDS {
        let slug = command.replace('_', "-");
        let expected = format!("allow-{slug}");
        assert!(
            permissions.iter().any(|permission| *permission == expected),
            "capability misses {expected}"
        );
        assert!(
            permissions_file.contains(&format!("commands.allow = [\"{command}\"]")),
            "permission file misses {command}"
        );
    }
    assert!(
        permissions_file.contains("\"allow-catalog-snapshot\"")
            && permissions_file.contains("\"allow-catalog-probe-mcp\""),
        "default permission set must list every host command"
    );
}

/// Every command the app registers must be listed in [`anvil::APP_COMMANDS`].
///
/// That list is what the capability test walks, so a command that is registered
/// and callable but missing from it gets no `allow-*` permission at all, and the
/// webview's call fails at runtime with "Command ... not allowed by ACL".
/// Nothing else notices: the command compiles, the page's unit tests mock the
/// host, and the capability test only checks the entries the list already has.
/// That is exactly how `pi_provider_models` (and its import step) shipped
/// unreachable instead of failing a test.
#[test]
fn every_registered_command_is_listed_in_the_acl_table() {
    let desktop = fs::read_to_string(manifest_dir().join("src/desktop.rs")).expect("read desktop");
    let start = desktop
        .find("generate_handler![")
        .expect("the invoke_handler list")
        + "generate_handler![".len();
    let end = start + desktop[start..].find(']').expect("the end of the handler list");
    let registered: Vec<&str> = desktop[start..end]
        .lines()
        .filter_map(|line| line.trim().strip_suffix(','))
        .filter(|line| !line.is_empty())
        .map(|line| line.rsplit("::").next().expect("a command path"))
        .collect();
    assert!(
        registered.len() > 100,
        "parsed only {} handlers; the list moved or changed shape",
        registered.len()
    );

    // The pane's reply is granted by its own capability, deliberately not by the
    // app's: the pane's webview renders arbitrary external pages.
    const PANE_ONLY: &[&str] = &["browser_page_reply"];

    let missing: Vec<&&str> = registered
        .iter()
        .filter(|command| !PANE_ONLY.contains(command) && !anvil::APP_COMMANDS.contains(command))
        .collect();
    assert!(
        missing.is_empty(),
        "registered but not in APP_COMMANDS (so no ACL permission exists): {missing:?}"
    );
}

fn permissions_include(value: &serde_json::Value, permission: &str) -> bool {
    value["permissions"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .any(|item| item.as_str() == Some(permission))
        })
        .unwrap_or(false)
}

/// The pane answers over the app's IPC, so the page needs exactly one command.
///
/// It is a separate capability on purpose: the pane's webview shows arbitrary
/// external pages, so anything granted to it is granted to them. The reply is
/// the only thing a page may do, and it can only complete a command the host
/// itself started.
#[test]
fn the_browser_pane_may_only_report_an_answer() {
    let capability = fs::read_to_string(manifest_dir().join("capabilities/browser-pane.json"))
        .expect("read pane capability");
    let value: serde_json::Value = serde_json::from_str(&capability).expect("parse capability");
    let webviews: Vec<&str> = value["webviews"]
        .as_array()
        .expect("webviews array")
        .iter()
        .map(|item| item.as_str().expect("string webview"))
        .collect();
    assert_eq!(webviews, vec!["anvil-browser-*"]);
    let permissions: Vec<&str> = value["permissions"]
        .as_array()
        .expect("permissions array")
        .iter()
        .map(|item| item.as_str().expect("string permission"))
        .collect();
    assert_eq!(permissions, vec!["allow-browser-page-reply"]);
    // Any origin: the pane opens whatever address the user asks for, and a
    // reply channel that only worked on some origins would be the same timeout
    // in a different disguise.
    let urls: Vec<&str> = value["remote"]["urls"]
        .as_array()
        .expect("remote urls")
        .iter()
        .map(|item| item.as_str().expect("string url"))
        .collect();
    // `*:*` covers both "no port" and "any port": `https://*/*` alone does not
    // match `https://example.com:8443/`, and a pattern that misses the page the
    // user is on fails silently — as a timeout.
    assert_eq!(urls, vec!["https://*:*", "http://*:*", "file://*"]);
    // The grant is only worth what it matches. A pattern Tauri parses is not
    // the same claim as a pattern that matches the pages the pane opens, and a
    // wrong one fails at runtime as the same silent timeout this fixes.
    let patterns: Vec<tauri::utils::acl::RemoteUrlPattern> = urls
        .iter()
        .map(|url| url.parse().expect("valid url pattern"))
        .collect();
    for page in [
        "https://example.com/",
        "https://test-aiimarketing-view.dajiaok.com/#/auth/login",
        "http://127.0.0.1:3425/v1",
        "file:///D:/work/out/form.html",
    ] {
        let parsed: tauri::Url = page.parse().expect("url");
        assert!(
            patterns.iter().any(|pattern| pattern.test(&parsed)),
            "{page} must be allowed to answer"
        );
    }

    let permissions_file = fs::read_to_string(manifest_dir().join("permissions/anvil.toml"))
        .expect("read permissions");
    assert!(
        permissions_file.contains("\"allow-browser-page-reply\"")
            && permissions_file.contains("commands.allow = [\"browser_page_reply\"]"),
        "the pane's reply permission must exist"
    );
}

/// Close-to-background hide/show must look the main window up as a window, not
/// as a webview window.
///
/// Tauri's `get_webview_window("main")` returns `None` as soon as the main
/// window owns another webview — every browser-pane tab is a child webview of
/// that window — because `Window::is_webview_window` requires all webviews of
/// the window to share the window's own label. With a kept handoff tab open, a
/// close with the default `closeToBackground=true` then logged `tray: the main
/// window is unavailable to hide` and left the window visible instead of
/// hiding it.
#[test]
fn tray_window_controls_use_the_window_handle_not_the_webview_window() {
    let tray = fs::read_to_string(manifest_dir().join("src/tray.rs")).expect("read tray");
    let code: Vec<&str> = tray
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect();
    assert!(
        code.iter().all(|line| !line.contains("get_webview_window")),
        "tray window controls must not use get_webview_window: it answers None once the browser pane adds a child webview"
    );
    assert!(
        code.iter().any(|line| line.contains("app.get_window(\"main\")")),
        "the main window lookup must stay window-level so it survives browser tabs"
    );
}

fn rust_sources_under(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("read source directory") {
        let path = entry.expect("read source entry").path();
        if path.is_dir() {
            rust_sources_under(&path, out);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

/// No host code may look the main window up as a webview window.
///
/// `get_webview_window("main")` answers `None` once the main window owns a
/// second webview, which is the normal state while a browser-pane tab is open.
/// Window-level calls (file dialogs, the meeting overlay focus and its focus
/// poller) must use `crate::tray::main_window`, a plain `get_window("main")`;
/// the one call that needs to run script in the main page itself (the macOS
/// fullscreen title-bar inset refresh) uses `get_webview("main")`, which keeps
/// its own label next to the browser child webviews.
#[test]
fn main_window_lookups_survive_child_browser_webviews() {
    let mut sources = Vec::new();
    rust_sources_under(&manifest_dir().join("src"), &mut sources);
    assert!(
        sources.len() > 20,
        "the source walk must reach the host modules, found {}",
        sources.len()
    );
    let mut offenders = Vec::new();
    for path in &sources {
        let source = fs::read_to_string(path).expect("read rust source");
        for (index, line) in source.lines().enumerate() {
            if line.trim_start().starts_with("//") {
                continue;
            }
            if line.contains("get_webview_window(\"main\")") {
                offenders.push(format!("{}:{}", path.display(), index + 1));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "get_webview_window(\"main\") returns None with a child browser webview; use tray::main_window or get_webview(\"main\"): {offenders:?}"
    );

    let tray = fs::read_to_string(manifest_dir().join("src/tray.rs")).expect("read tray");
    assert!(
        tray.contains("pub(crate) fn main_window(app: &AppHandle) -> Option<tauri::Window>"),
        "the shared main window helper must stay crate-visible for the other call sites"
    );
}

// ---------------------------------------------------------------------------
// System theme
// ---------------------------------------------------------------------------

#[test]
fn system_theme_probe_returns_a_bool_without_panicking() {
    let _ = system_theme::system_dark();
    assert_eq!(system_theme::SYSTEM_THEME_EVENT, "anvil://system-theme");
    assert!(system_theme::SYSTEM_THEME_POLL_INTERVAL.as_millis() >= 1000);
}
