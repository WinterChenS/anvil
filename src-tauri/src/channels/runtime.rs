//! Channel runtime supervision and status reporting.

//! Channel runtime supervision, lifecycle commands and status reporting.
//!
//! One supervisor owns the running channel threads. Configuration changes are
//! serialized through a small command queue so a channel is never started
//! twice and an old Stream connection is stopped before its replacement starts.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::thread::{self, JoinHandle};

use anvil_catalog::channel::{
    ChannelRecord, STATUS_ERROR, STATUS_RECONNECTING, STATUS_RUNNING, STATUS_STARTING,
    STATUS_STOPPED,
};
use serde_json::json;
use tauri::{AppHandle, Emitter, Manager};

use crate::catalog::CatalogState;
use crate::channels::CHANNELS_EVENT;
use crate::channels::bridge::{CatalogEvents, ChannelSessionBridge, DingTalkReplier};
use crate::channels::dingtalk::api::{DingTalkApi, DingTalkConfig};
use crate::channels::dingtalk::stream::{StreamObserver, StreamUpdate, run_stream};
use crate::channels::engine::ChannelEngine;

/// Catalog and status operations the supervisor needs.
pub trait ChannelControl: Send + Sync {
    fn channels(&self) -> Result<Vec<ChannelRecord>, String>;
    fn channel(&self, id: &str) -> Result<Option<ChannelRecord>, String>;
    fn set_status(
        &self,
        id: &str,
        status: &str,
        error: Option<&str>,
        connected_at: Option<&str>,
    ) -> Result<(), String>;
}

/// How to validate and run one channel kind.
pub trait ChannelDriver: Send + Sync {
    fn preflight(&self, channel: &ChannelRecord) -> Result<(), String>;
    fn spawn(&self, channel: ChannelRecord, stop: Arc<AtomicBool>) -> std::thread::JoinHandle<()>;
}

struct RunningChannel {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<()>,
}

/// Owns one thread per running channel for the process lifetime.
pub struct ChannelSupervisor {
    control: Arc<dyn ChannelControl>,
    driver: Arc<dyn ChannelDriver>,
    running: HashMap<String, RunningChannel>,
}

impl ChannelSupervisor {
    pub fn new(control: Arc<dyn ChannelControl>, driver: Arc<dyn ChannelDriver>) -> Self {
        Self {
            control,
            driver,
            running: HashMap::new(),
        }
    }

    fn set_status(&self, id: &str, status: &str, error: Option<&str>, connected_at: Option<&str>) {
        if let Err(message) = self.control.set_status(id, status, error, connected_at) {
            eprintln!("anvil: channel {id}: update status {status} failed: {message}");
        }
    }

    /// Reset disabled rows and start every enabled channel.
    pub fn start_all(&mut self) {
        let channels = match self.control.channels() {
            Ok(channels) => channels,
            Err(error) => {
                eprintln!("anvil: channels: load channels failed: {error}");
                return;
            }
        };
        for channel in channels {
            if channel.enabled {
                self.reload(&channel.id);
            } else if channel.status != STATUS_STOPPED {
                self.set_status(&channel.id, STATUS_STOPPED, None, None);
            }
        }
    }

    /// Stop any old thread, validate the current config and start it again.
    pub fn reload(&mut self, id: &str) {
        self.stop_running(id);
        let channel = match self.control.channel(id) {
            Ok(Some(channel)) if channel.enabled => channel,
            Ok(_) => {
                self.set_status(id, STATUS_STOPPED, None, None);
                return;
            }
            Err(error) => {
                self.set_status(id, STATUS_ERROR, Some(&error), None);
                return;
            }
        };
        if let Err(error) = self.driver.preflight(&channel) {
            self.set_status(id, STATUS_ERROR, Some(&error), None);
            return;
        }
        self.set_status(id, STATUS_STARTING, None, None);
        let stop = Arc::new(AtomicBool::new(false));
        let handle = self.driver.spawn(channel, Arc::clone(&stop));
        self.running
            .insert(id.to_string(), RunningChannel { stop, handle });
    }

    /// Stop one channel and mark it stopped.
    pub fn stop(&mut self, id: &str) {
        self.stop_running(id);
        self.set_status(id, STATUS_STOPPED, None, None);
    }

    /// Stop every running channel; called on app exit.
    pub fn shutdown(&mut self) {
        let running: Vec<RunningChannel> = self.running.drain().map(|(_, row)| row).collect();
        for row in &running {
            row.stop.store(true, Ordering::SeqCst);
        }
        for row in running {
            let _ = row.handle.join();
        }
    }

    /// Stop and join one thread without holding any outer lock.
    fn stop_running(&mut self, id: &str) {
        if let Some(running) = self.running.remove(id) {
            running.stop.store(true, Ordering::SeqCst);
            let _ = running.handle.join();
        }
    }
}

/// Production control backed by `catalog.sqlite` and Tauri events.
pub struct CatalogControl {
    app: AppHandle,
}

impl CatalogControl {
    pub fn new(app: AppHandle) -> Self {
        Self { app }
    }
}

impl ChannelControl for CatalogControl {
    fn channels(&self) -> Result<Vec<ChannelRecord>, String> {
        let state = self.app.state::<CatalogState>();
        state.with_service(|service| service.store().channels().map_err(|error| error.to_wire()))
    }

    fn channel(&self, id: &str) -> Result<Option<ChannelRecord>, String> {
        let state = self.app.state::<CatalogState>();
        state.with_service(|service| service.store().channel(id).map_err(|error| error.to_wire()))
    }

    fn set_status(
        &self,
        id: &str,
        status: &str,
        error: Option<&str>,
        connected_at: Option<&str>,
    ) -> Result<(), String> {
        let at = anvil_catalog::clock::now_rfc3339();
        let state = self.app.state::<CatalogState>();
        state.with_service(|service| {
            service
                .store()
                .set_channel_status(id, status, error, connected_at, &at)
                .map_err(|error| error.to_wire())
        })?;
        if let Err(emit_error) = self
            .app
            .emit(CHANNELS_EVENT, json!({"channelId": id, "status": status}))
        {
            eprintln!("anvil: channel {id}: emit status failed: {emit_error}");
        }
        Ok(())
    }
}

/// Maps Stream connection updates to persisted channel status.
pub struct ChannelStatusObserver {
    control: Arc<dyn ChannelControl>,
}

impl ChannelStatusObserver {
    pub fn new(control: Arc<dyn ChannelControl>) -> Self {
        Self { control }
    }
}

impl StreamObserver for ChannelStatusObserver {
    fn update(&self, channel_id: &str, update: StreamUpdate) {
        let result = match update {
            StreamUpdate::Connected => self.control.set_status(
                channel_id,
                STATUS_RUNNING,
                None,
                Some(&anvil_catalog::clock::now_rfc3339()),
            ),
            StreamUpdate::Reconnecting(error) => {
                self.control
                    .set_status(channel_id, STATUS_RECONNECTING, Some(&error), None)
            }
        };
        if let Err(error) = result {
            eprintln!("anvil: channel {channel_id}: status update failed: {error}");
        }
    }
}

/// Production DingTalk driver: preflight via accessToken, run Stream per thread.
pub struct DingTalkDriver {
    app: AppHandle,
    control: Arc<dyn ChannelControl>,
}

impl DingTalkDriver {
    pub fn new(app: AppHandle, control: Arc<dyn ChannelControl>) -> Self {
        Self { app, control }
    }
}

fn safe_thread_part(id: &str) -> String {
    id.chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '-' || character == '_' {
                character
            } else {
                '_'
            }
        })
        .collect()
}

fn spawn_error_thread(
    control: Arc<dyn ChannelControl>,
    channel_id: String,
    error: String,
) -> JoinHandle<()> {
    eprintln!("anvil: channel {channel_id}: {error}");
    let name = format!("anvil-channel-error-{}", safe_thread_part(&channel_id));
    match thread::Builder::new().name(name).spawn(move || {
        if let Err(status_error) = control.set_status(&channel_id, STATUS_ERROR, Some(&error), None)
        {
            eprintln!("anvil: channel {channel_id}: set error status failed: {status_error}");
        }
    }) {
        Ok(handle) => handle,
        Err(spawn_error) => {
            eprintln!("anvil: channels: spawn error reporter failed: {spawn_error}");
            thread::spawn(|| {})
        }
    }
}

impl ChannelDriver for DingTalkDriver {
    fn preflight(&self, channel: &ChannelRecord) -> Result<(), String> {
        let config = DingTalkConfig::from_channel(channel)?;
        DingTalkApi::new(config).preflight()
    }

    fn spawn(&self, channel: ChannelRecord, stop: Arc<AtomicBool>) -> JoinHandle<()> {
        let channel_id = channel.id.clone();
        let config = match DingTalkConfig::from_channel(&channel) {
            Ok(config) => config,
            Err(error) => {
                return spawn_error_thread(self.control.clone(), channel_id, error);
            }
        };
        let app = self.app.clone();
        let control = self.control.clone();
        let thread_name = format!("anvil-channel-{}", safe_thread_part(&channel_id));
        let spawned = thread::Builder::new().name(thread_name).spawn(move || {
            let api = Arc::new(DingTalkApi::new(config));
            let events = Arc::new(CatalogEvents::new(app.clone()));
            let sessions = Arc::new(ChannelSessionBridge::new(app.clone(), api.clone()));
            let replier = Arc::new(DingTalkReplier::new(api.clone()));
            let clock: Arc<dyn Fn() -> String + Send + Sync> =
                Arc::new(|| anvil_catalog::clock::now_rfc3339());
            let engine = Arc::new(ChannelEngine::new(
                channel.clone(),
                events,
                sessions,
                replier,
                clock,
            ));
            let observer: Arc<dyn StreamObserver> = Arc::new(ChannelStatusObserver::new(control));
            run_stream(channel, api, engine, observer, stop);
        });
        match spawned {
            Ok(handle) => handle,
            Err(error) => spawn_error_thread(
                self.control.clone(),
                channel_id,
                format!("创建钉钉渠道线程失败：{error}"),
            ),
        }
    }
}

enum RuntimeCommand {
    Reload(String),
    Stop(String),
    Shutdown,
}

struct RuntimeHandle {
    tx: mpsc::Sender<RuntimeCommand>,
    join: JoinHandle<()>,
}

fn runtime_slot() -> &'static Mutex<Option<RuntimeHandle>> {
    static RUNTIME: OnceLock<Mutex<Option<RuntimeHandle>>> = OnceLock::new();
    RUNTIME.get_or_init(|| Mutex::new(None))
}

fn prune_channel_events(app: &AppHandle) {
    let before = anvil_catalog::clock::rfc3339(anvil_catalog::clock::unix_now() - 86_400);
    let state = app.state::<CatalogState>();
    if let Err(error) = state.with_service(|service| {
        service
            .store()
            .prune_channel_events(&before)
            .map(|_| ())
            .map_err(|error| error.to_wire())
    }) {
        eprintln!("anvil: channels: prune channel events failed: {error}");
    }
}

/// Start the channel supervisor once. A second call is a no-op.
pub fn start(app: AppHandle) {
    static STARTED: OnceLock<()> = OnceLock::new();
    if STARTED.set(()).is_err() {
        return;
    }
    let control: Arc<dyn ChannelControl> = Arc::new(CatalogControl::new(app.clone()));
    let driver: Arc<dyn ChannelDriver> =
        Arc::new(DingTalkDriver::new(app.clone(), control.clone()));
    let mut supervisor = ChannelSupervisor::new(control, driver);
    let (tx, rx) = mpsc::channel::<RuntimeCommand>();
    let prune_app = app.clone();
    let spawned = thread::Builder::new()
        .name("anvil-channels".into())
        .spawn(move || {
            prune_channel_events(&prune_app);
            supervisor.start_all();
            while let Ok(command) = rx.recv() {
                match command {
                    RuntimeCommand::Reload(id) => supervisor.reload(&id),
                    RuntimeCommand::Stop(id) => supervisor.stop(&id),
                    RuntimeCommand::Shutdown => break,
                }
            }
            supervisor.shutdown();
        });
    match spawned {
        Ok(join) => {
            let mut slot = runtime_slot()
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            *slot = Some(RuntimeHandle { tx, join });
        }
        Err(error) => {
            eprintln!("anvil: channels: failed to start runtime: {error}");
        }
    }
}

fn send_command(command: RuntimeCommand) {
    let slot = runtime_slot()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if let Some(handle) = slot.as_ref() {
        let _ = handle.tx.send(command);
    }
}

/// Queue a reload for one channel. No-op before startup or after shutdown.
pub fn reload(_app: &AppHandle, channel_id: &str) {
    send_command(RuntimeCommand::Reload(channel_id.to_string()));
}

/// Queue a stop for one channel. No-op before startup or after shutdown.
pub fn stop_channel(_app: &AppHandle, channel_id: &str) {
    send_command(RuntimeCommand::Stop(channel_id.to_string()));
}

/// Stop every channel thread and join the supervisor. Idempotent.
pub fn shutdown() {
    let handle = {
        let mut slot = runtime_slot()
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        slot.take()
    };
    let Some(handle) = handle else {
        return;
    };
    let _ = handle.tx.send(RuntimeCommand::Shutdown);
    if !crate::main_thread::join_bounded(handle.join, std::time::Duration::from_millis(2_000)) {
        eprintln!("anvil: channels shutdown: supervisor thread did not stop within the bound");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anvil_catalog::channel::{ChannelRecord, KIND_DINGTALK_BOT};
    use serde_json::Map;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    type StatusCall = (String, String, Option<String>, Option<String>);

    #[derive(Default)]
    struct FakeControl {
        channels: Mutex<Vec<ChannelRecord>>,
        statuses: Mutex<Vec<StatusCall>>,
    }

    impl FakeControl {
        fn with_channels(rows: Vec<ChannelRecord>) -> Arc<Self> {
            Arc::new(Self {
                channels: Mutex::new(rows),
                statuses: Mutex::new(Vec::new()),
            })
        }

        fn statuses_for(&self, id: &str) -> Vec<(String, Option<String>, Option<String>)> {
            self.statuses
                .lock()
                .unwrap()
                .iter()
                .filter(|(channel_id, ..)| channel_id == id)
                .map(|(_, status, error, connected)| {
                    (status.clone(), error.clone(), connected.clone())
                })
                .collect()
        }
    }

    impl ChannelControl for FakeControl {
        fn channels(&self) -> Result<Vec<ChannelRecord>, String> {
            Ok(self.channels.lock().unwrap().clone())
        }

        fn channel(&self, id: &str) -> Result<Option<ChannelRecord>, String> {
            Ok(self
                .channels
                .lock()
                .unwrap()
                .iter()
                .find(|row| row.id == id)
                .cloned())
        }

        fn set_status(
            &self,
            id: &str,
            status: &str,
            error: Option<&str>,
            connected_at: Option<&str>,
        ) -> Result<(), String> {
            self.statuses.lock().unwrap().push((
                id.to_string(),
                status.to_string(),
                error.map(str::to_string),
                connected_at.map(str::to_string),
            ));
            if let Some(row) = self
                .channels
                .lock()
                .unwrap()
                .iter_mut()
                .find(|row| row.id == id)
            {
                row.status = status.to_string();
                row.last_error = error.map(str::to_string);
                if connected_at.is_some() {
                    row.last_connected_at = connected_at.map(str::to_string);
                }
            }
            Ok(())
        }
    }

    struct FakeDriver {
        preflight_failures: Mutex<HashMap<String, String>>,
        preflight_calls: Mutex<Vec<String>>,
        spawn_calls: Mutex<Vec<String>>,
        stop_flags: Mutex<Vec<Arc<AtomicBool>>>,
        active: Arc<AtomicUsize>,
        max_active: Arc<AtomicUsize>,
    }

    impl Default for FakeDriver {
        fn default() -> Self {
            Self {
                preflight_failures: Mutex::new(HashMap::new()),
                preflight_calls: Mutex::new(Vec::new()),
                spawn_calls: Mutex::new(Vec::new()),
                stop_flags: Mutex::new(Vec::new()),
                active: Arc::new(AtomicUsize::new(0)),
                max_active: Arc::new(AtomicUsize::new(0)),
            }
        }
    }

    impl FakeDriver {
        fn fail_preflight(&self, id: &str, message: &str) {
            self.preflight_failures
                .lock()
                .unwrap()
                .insert(id.to_string(), message.to_string());
        }

        fn spawn_calls(&self) -> Vec<String> {
            self.spawn_calls.lock().unwrap().clone()
        }

        fn stop_flags(&self) -> Vec<Arc<AtomicBool>> {
            self.stop_flags.lock().unwrap().clone()
        }

        fn active(&self) -> usize {
            self.active.load(Ordering::SeqCst)
        }

        fn max_active(&self) -> usize {
            self.max_active.load(Ordering::SeqCst)
        }
    }

    impl ChannelDriver for FakeDriver {
        fn preflight(&self, channel: &ChannelRecord) -> Result<(), String> {
            self.preflight_calls
                .lock()
                .unwrap()
                .push(channel.id.clone());
            match self
                .preflight_failures
                .lock()
                .unwrap()
                .get(&channel.id)
                .cloned()
            {
                Some(message) => Err(message),
                None => Ok(()),
            }
        }

        fn spawn(&self, channel: ChannelRecord, stop: Arc<AtomicBool>) -> JoinHandle<()> {
            self.spawn_calls.lock().unwrap().push(channel.id.clone());
            self.stop_flags.lock().unwrap().push(stop.clone());
            let now_active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_active.fetch_max(now_active, Ordering::SeqCst);
            let active = Arc::clone(&self.active);
            let name = format!("test-channel-{}", channel.id);
            thread::Builder::new()
                .name(name)
                .spawn(move || {
                    while !stop.load(Ordering::SeqCst) {
                        thread::sleep(Duration::from_millis(2));
                    }
                    active.fetch_sub(1, Ordering::SeqCst);
                })
                .expect("spawn fake channel thread")
        }
    }

    fn channel(id: &str, enabled: bool, status: &str) -> ChannelRecord {
        ChannelRecord {
            id: id.to_string(),
            kind: KIND_DINGTALK_BOT.to_string(),
            name: id.to_string(),
            agent_id: "agent-1".to_string(),
            config: Map::new(),
            enabled,
            status: status.to_string(),
            last_error: None,
            last_connected_at: None,
            created_at: "2026-01-01T00:00:00Z".to_string(),
            updated_at: "2026-01-01T00:00:00Z".to_string(),
        }
    }

    #[test]
    fn enabled_channels_start_and_disabled_are_reset() {
        let control = FakeControl::with_channels(vec![
            channel("ch_enabled", true, "stopped"),
            channel("ch_disabled", false, "running"),
        ]);
        let driver = Arc::new(FakeDriver::default());
        let mut supervisor = ChannelSupervisor::new(control.clone(), driver.clone());

        supervisor.start_all();

        assert_eq!(driver.spawn_calls(), vec!["ch_enabled".to_string()]);
        assert_eq!(driver.active(), 1);
        assert_eq!(
            control.statuses_for("ch_disabled"),
            vec![("stopped".to_string(), None, None)]
        );
        assert_eq!(
            control.statuses_for("ch_enabled"),
            vec![("starting".to_string(), None, None)]
        );
        assert_eq!(
            driver.preflight_calls.lock().unwrap().clone(),
            vec!["ch_enabled".to_string()]
        );

        supervisor.shutdown();
        assert_eq!(driver.active(), 0);
    }

    #[test]
    fn preflight_failure_sets_error_with_real_message_and_does_not_spawn() {
        let control = FakeControl::with_channels(vec![channel("ch_bad", true, "stopped")]);
        let driver = Arc::new(FakeDriver::default());
        driver.fail_preflight("ch_bad", "invalidClientIdOrSecret");
        let mut supervisor = ChannelSupervisor::new(control.clone(), driver.clone());

        supervisor.start_all();

        assert!(driver.spawn_calls().is_empty());
        assert_eq!(driver.active(), 0);
        let statuses = control.statuses_for("ch_bad");
        assert_eq!(
            statuses,
            vec![(
                "error".to_string(),
                Some("invalidClientIdOrSecret".to_string()),
                None
            )]
        );
        let row = control.channel("ch_bad").unwrap().unwrap();
        assert_eq!(row.status, "error");
        assert_eq!(row.last_error.as_deref(), Some("invalidClientIdOrSecret"));
    }

    #[test]
    fn reload_stops_old_thread_before_spawning_new_one() {
        let control = FakeControl::with_channels(vec![channel("ch_a", true, "stopped")]);
        let driver = Arc::new(FakeDriver::default());
        let mut supervisor = ChannelSupervisor::new(control.clone(), driver.clone());

        supervisor.start_all();
        assert_eq!(driver.spawn_calls().len(), 1);
        assert_eq!(driver.active(), 1);

        supervisor.reload("ch_a");

        assert_eq!(driver.spawn_calls().len(), 2);
        let flags = driver.stop_flags();
        assert_eq!(flags.len(), 2);
        assert!(
            flags[0].load(Ordering::SeqCst),
            "old channel thread must be stopped"
        );
        assert!(
            !flags[1].load(Ordering::SeqCst),
            "new channel thread must run"
        );
        assert_eq!(driver.active(), 1);
        assert_eq!(
            driver.max_active(),
            1,
            "new thread must spawn only after old thread exited"
        );
        let statuses = control.statuses_for("ch_a");
        assert_eq!(
            statuses,
            vec![
                ("starting".to_string(), None, None),
                ("starting".to_string(), None, None)
            ]
        );

        supervisor.shutdown();
        assert_eq!(driver.active(), 0);
    }

    #[test]
    fn stop_and_shutdown_clear_running_threads() {
        let control = FakeControl::with_channels(vec![
            channel("ch_a", true, "stopped"),
            channel("ch_b", true, "stopped"),
        ]);
        let driver = Arc::new(FakeDriver::default());
        let mut supervisor = ChannelSupervisor::new(control.clone(), driver.clone());

        supervisor.start_all();
        assert_eq!(driver.active(), 2);
        assert_eq!(driver.spawn_calls(), vec!["ch_a", "ch_b"]);

        supervisor.stop("ch_a");
        let flags = driver.stop_flags();
        assert!(flags[0].load(Ordering::SeqCst));
        assert!(!flags[1].load(Ordering::SeqCst));
        assert_eq!(driver.active(), 1);
        assert_eq!(
            control.statuses_for("ch_a"),
            vec![
                ("starting".to_string(), None, None),
                ("stopped".to_string(), None, None)
            ]
        );

        supervisor.shutdown();
        assert!(flags[1].load(Ordering::SeqCst));
        assert_eq!(driver.active(), 0);

        // Shutdown is safe to call again.
        supervisor.shutdown();
        assert_eq!(driver.active(), 0);
    }

    #[test]
    fn observer_maps_stream_updates_to_channel_statuses() {
        let control = FakeControl::with_channels(vec![channel("ch_obs", true, "starting")]);
        let observer = ChannelStatusObserver::new(control.clone());

        observer.update("ch_obs", StreamUpdate::Connected);
        observer.update("ch_obs", StreamUpdate::Reconnecting("连接失败".to_string()));

        let statuses = control.statuses_for("ch_obs");
        assert_eq!(statuses.len(), 2);
        assert_eq!(statuses[0].0, "running");
        assert_eq!(statuses[0].1, None);
        assert!(
            statuses[0]
                .2
                .as_deref()
                .is_some_and(|value| !value.is_empty()),
            "connected_at must be stamped"
        );
        assert_eq!(
            statuses[1],
            (
                "reconnecting".to_string(),
                Some("连接失败".to_string()),
                None
            )
        );
    }
}
