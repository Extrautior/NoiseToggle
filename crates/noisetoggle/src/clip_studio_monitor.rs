//! Optional recording notifications while Clip Studio is closed.
//!
//! Clip Studio extends its existing lightweight preferences file with:
//!
//! ```json
//! {
//!   "recordingDirectories": ["C:\\Recordings"],
//!   "monitorWhileClosed": true,
//!   "notifyRecordings": true
//! }
//! ```
//!
//! Monitoring is enabled only when both booleans are true and at least one
//! directory is configured. A missing field, a false value, or an empty list
//! disables it. Recursive OS file watching is limited to these directories.
//! The module never starts Clip Studio, probes media, or writes to a recording.

use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use notify::event::{EventKind, ModifyKind, RenameMode};
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use serde_json::Value;

const INSTANCE_LOCK_FILE_NAME: &str = "instance.lock";
const EVENT_DEBOUNCE: Duration = Duration::from_millis(750);
const STABLE_FOR: Duration = Duration::from_millis(750);
const WATCHER_POLL_INTERVAL: Duration = Duration::from_millis(100);
/// When nothing is pending there is nothing to debounce or sample, so the
/// worker blocks up to a second (file events still wake it immediately). This
/// keeps an idle NoiseToggle from waking ten times a second just to re-check
/// an empty pending set.
const IDLE_POLL_INTERVAL: Duration = Duration::from_millis(1_000);
const EVENT_CAPACITY: usize = 512;
const PENDING_CAPACITY: usize = 512;
const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "mkv", "mov", "webm", "avi", "m4v", "mts", "m2ts", "wmv", "flv",
];

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RecordingPreferences {
    pub recording_directories: Vec<PathBuf>,
    pub monitor_while_closed: bool,
    pub notify_recordings: bool,
}

impl RecordingPreferences {
    pub fn from_json(json: &str) -> Result<Self, String> {
        let json = json.trim_start_matches('\u{feff}');
        let root: Value = serde_json::from_str(json)
            .map_err(|error| format!("Invalid Clip Studio preferences: {error}"))?;
        let object = root
            .as_object()
            .ok_or_else(|| "Clip Studio preferences must be a JSON object.".to_owned())?;

        let recording_directories = match object.get("recordingDirectories") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(values)) => values
                .iter()
                .map(|value| {
                    let path = value.as_str().ok_or_else(|| {
                        "recordingDirectories entries must be path strings.".to_owned()
                    })?;
                    if path.trim().is_empty() {
                        return Err("recordingDirectories cannot contain an empty path.".to_owned());
                    }
                    Ok(PathBuf::from(path))
                })
                .collect::<Result<Vec<_>, _>>()?,
            Some(_) => {
                return Err("recordingDirectories must be an array of paths.".to_owned());
            }
        };

        Ok(Self {
            recording_directories,
            monitor_while_closed: optional_bool(object, "monitorWhileClosed")?,
            notify_recordings: optional_bool(object, "notifyRecordings")?,
        })
    }

    pub fn is_enabled(&self) -> bool {
        self.monitor_while_closed
            && self.notify_recordings
            && !self.recording_directories.is_empty()
    }
}

fn optional_bool(object: &serde_json::Map<String, Value>, name: &str) -> Result<bool, String> {
    match object.get(name) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(format!("{name} must be true or false.")),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecordingNotification {
    path: PathBuf,
}

impl RecordingNotification {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn title(&self) -> &'static str {
        "New Clip Studio recording"
    }

    pub fn message(&self) -> String {
        let name = self
            .path
            .file_name()
            .map(|name| name.to_string_lossy())
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| "recording".into());
        format!("New recording: {name}")
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RecordingMonitorEvent {
    Discovered(RecordingNotification),
    Error(String),
}

/// Owns the optional watcher and stops it when monitoring is disabled or the
/// desktop closes. The discovery callback only queues a tray notice; the tray
/// API itself is called by the desktop's window thread.
pub struct ClipStudioRecordingMonitor {
    preferences_path: PathBuf,
    clip_studio_root: PathBuf,
    callback: Arc<dyn Fn(RecordingMonitorEvent) + Send + Sync>,
    active: Option<ActiveConfiguration>,
    session: Option<WatchSession>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ActiveConfiguration {
    preferences: RecordingPreferences,
    directories: Vec<PathBuf>,
}

impl ClipStudioRecordingMonitor {
    pub fn new(
        preferences_path: impl Into<PathBuf>,
        callback: impl Fn(RecordingMonitorEvent) + Send + Sync + 'static,
    ) -> Self {
        let preferences_path = preferences_path.into();
        let clip_studio_root = preferences_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        Self {
            preferences_path,
            clip_studio_root,
            callback: Arc::new(callback),
            active: None,
            session: None,
        }
    }

    /// Reloads the monitoring portion of the shared preferences file. A
    /// hotkey-only save leaves the existing watcher and its initial baseline
    /// untouched.
    pub fn reload(&mut self) -> Result<(), String> {
        let preferences = match fs::read_to_string(&self.preferences_path) {
            Ok(json) => match RecordingPreferences::from_json(&json) {
                Ok(preferences) => preferences,
                Err(error) => {
                    self.stop();
                    return Err(error);
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                RecordingPreferences::default()
            }
            Err(error) => {
                self.stop();
                return Err(format!(
                    "Could not read {}: {error}",
                    self.preferences_path.display()
                ));
            }
        };

        let directories = if preferences.is_enabled() {
            match normalize_directories(&preferences.recording_directories) {
                Ok(directories) => directories,
                Err(error) => {
                    self.stop();
                    return Err(error);
                }
            }
        } else {
            Vec::new()
        };
        let configuration = ActiveConfiguration {
            preferences,
            directories,
        };
        let worker_running = self
            .session
            .as_ref()
            .and_then(|session| session.worker.as_ref())
            .is_some_and(|worker| !worker.is_finished());
        if self.active.as_ref() == Some(&configuration)
            && (!configuration.preferences.is_enabled() || worker_running)
        {
            return Ok(());
        }

        self.stop();
        if !configuration.preferences.is_enabled() {
            self.active = Some(configuration);
            return Ok(());
        }

        let session = start_watcher(
            configuration.directories.clone(),
            self.clip_studio_root.join(INSTANCE_LOCK_FILE_NAME),
            Arc::clone(&self.callback),
        )?;
        self.session = Some(session);
        self.active = Some(configuration);
        Ok(())
    }

    fn stop(&mut self) {
        if let Some(mut session) = self.session.take() {
            session.stop.store(true, Ordering::Release);
            if let Some(worker) = session.worker.take() {
                let _ = worker.join();
            }
        }
        self.active = None;
    }
}

impl Drop for ClipStudioRecordingMonitor {
    fn drop(&mut self) {
        self.stop();
    }
}

fn normalize_directories(configured: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    let mut directories = Vec::new();
    let mut keys = HashSet::new();
    for directory in configured {
        if !directory.is_absolute() {
            return Err(format!(
                "Clip Studio recording directory must be absolute: {}",
                directory.display()
            ));
        }
        let directory = fs::canonicalize(directory).map_err(|error| {
            format!(
                "Clip Studio recording directory is unavailable ({}): {error}",
                directory.display()
            )
        })?;
        if !directory.is_dir() {
            return Err(format!(
                "Clip Studio recording path is not a directory: {}",
                directory.display()
            ));
        }
        if keys.insert(path_key(&directory)) {
            directories.push(directory);
        }
    }
    Ok(directories)
}

struct WatchSession {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

fn start_watcher(
    directories: Vec<PathBuf>,
    lock_path: PathBuf,
    callback: Arc<dyn Fn(RecordingMonitorEvent) + Send + Sync>,
) -> Result<WatchSession, String> {
    let (event_tx, event_rx) = mpsc::sync_channel::<notify::Result<Event>>(EVENT_CAPACITY);
    let mut watcher = RecommendedWatcher::new(
        move |event| {
            let _ = event_tx.try_send(event);
        },
        notify::Config::default(),
    )
    .map_err(|error| format!("Could not start Clip Studio recording monitoring: {error}"))?;

    for directory in &directories {
        watcher
            .watch(directory, RecursiveMode::Recursive)
            .map_err(|error| {
                format!(
                    "Could not monitor Clip Studio recordings in {}: {error}",
                    directory.display()
                )
            })?;
    }

    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = Arc::clone(&stop);
    let worker = thread::Builder::new()
        .name("NoiseToggle Clip Studio recordings".to_owned())
        .spawn(move || {
            let _watcher = watcher;
            run_worker(directories, lock_path, event_rx, worker_stop, callback);
        })
        .map_err(|error| {
            format!("Could not start the Clip Studio recording monitor thread: {error}")
        })?;

    Ok(WatchSession {
        stop,
        worker: Some(worker),
    })
}

/// Poll cadence for the watcher worker: fast while a candidate recording is
/// being debounced/sampled, slow when nothing is in flight.
fn poll_interval(pending: bool) -> Duration {
    if pending {
        WATCHER_POLL_INTERVAL
    } else {
        IDLE_POLL_INTERVAL
    }
}

fn run_worker(
    directories: Vec<PathBuf>,
    lock_path: PathBuf,
    events: Receiver<notify::Result<Event>>,
    stop: Arc<AtomicBool>,
    callback: Arc<dyn Fn(RecordingMonitorEvent) + Send + Sync>,
) {
    let initial = match scan_initial_video_files(&directories, &stop) {
        Ok(files) => files,
        Err(error) => {
            callback(RecordingMonitorEvent::Error(error));
            return;
        }
    };
    if stop.load(Ordering::Acquire) {
        return;
    }

    let mut engine = MonitorEngine::new(initial.into_iter().collect());
    loop {
        if stop.load(Ordering::Acquire) {
            return;
        }
        let timeout = poll_interval(!engine.pending.is_empty());
        match events.recv_timeout(timeout) {
            Ok(Ok(event)) => engine.observe(&event.kind, &event.paths, Instant::now()),
            Ok(Err(error)) => {
                callback(RecordingMonitorEvent::Error(format!(
                    "Clip Studio recording monitor error: {error}"
                )));
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }

        for event in events.try_iter().take(EVENT_CAPACITY) {
            if stop.load(Ordering::Acquire) {
                return;
            }
            match event {
                Ok(event) => engine.observe(&event.kind, &event.paths, Instant::now()),
                Err(error) => callback(RecordingMonitorEvent::Error(format!(
                    "Clip Studio recording monitor error: {error}"
                ))),
            }
        }

        let editor_running = !engine.pending.is_empty() && editor_lock_is_held(&lock_path);
        for path in engine.poll(Instant::now(), editor_running) {
            callback(RecordingMonitorEvent::Discovered(RecordingNotification {
                path,
            }));
        }
    }
}

fn scan_initial_video_files(
    directories: &[PathBuf],
    stop: &AtomicBool,
) -> Result<HashSet<String>, String> {
    let mut files = HashSet::new();
    let mut pending = directories.to_vec();
    while let Some(directory) = pending.pop() {
        if stop.load(Ordering::Acquire) {
            return Ok(files);
        }
        let entries = fs::read_dir(&directory).map_err(|error| {
            format!(
                "Could not scan Clip Studio recording directory {}: {error}",
                directory.display()
            )
        })?;
        for entry in entries {
            if stop.load(Ordering::Acquire) {
                return Ok(files);
            }
            let entry = entry.map_err(|error| {
                format!(
                    "Could not scan Clip Studio recording directory {}: {error}",
                    directory.display()
                )
            })?;
            let file_type = entry.file_type().map_err(|error| {
                format!(
                    "Could not inspect Clip Studio recording path {}: {error}",
                    entry.path().display()
                )
            })?;
            if file_type.is_dir() {
                pending.push(entry.path());
            } else if file_type.is_file() && is_video_file(&entry.path()) {
                files.insert(path_key(&entry.path()));
            }
        }
    }
    Ok(files)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    // Metadata is read without opening the recording itself or changing any
    // timestamps, contents, or writer access.
    let metadata = fs::metadata(path).ok()?;
    metadata.is_file().then(|| FileStamp {
        len: metadata.len(),
        modified: metadata.modified().ok(),
    })
}

fn editor_lock_is_held(lock_path: &Path) -> bool {
    let file = match OpenOptions::new().read(true).write(true).open(lock_path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return false,
        Err(_) => return true,
    };
    match file.try_lock() {
        Ok(()) => false,
        Err(std::fs::TryLockError::WouldBlock) => true,
        Err(std::fs::TryLockError::Error(_)) => true,
    }
}

fn is_video_file(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            VIDEO_EXTENSIONS
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        })
}

fn path_key(path: &Path) -> String {
    let path = path.to_string_lossy().replace('/', "\\");
    let path = if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else {
        path.strip_prefix(r"\\?\").unwrap_or(&path).to_owned()
    };
    path.to_ascii_lowercase()
}

#[derive(Debug)]
struct PendingRecording {
    last_event: Instant,
    stable_since: Option<Instant>,
    stamp: Option<FileStamp>,
}

struct MonitorEngine {
    known: HashSet<String>,
    pending: HashMap<String, (PathBuf, PendingRecording)>,
}

impl MonitorEngine {
    fn new(known: HashSet<String>) -> Self {
        Self {
            known,
            pending: HashMap::new(),
        }
    }

    fn observe(&mut self, kind: &EventKind, paths: &[PathBuf], now: Instant) {
        if matches!(kind, EventKind::Access(_)) {
            return;
        }

        let removed = matches!(kind, EventKind::Remove(_))
            || matches!(kind, EventKind::Modify(ModifyKind::Name(RenameMode::From)));
        let rename_both = matches!(kind, EventKind::Modify(ModifyKind::Name(RenameMode::Both)));
        for (index, path) in paths.iter().enumerate() {
            let path_key = path_key(path);
            if removed || (rename_both && index == 0) {
                self.known.remove(&path_key);
                self.pending.remove(&path_key);
                continue;
            }
            if !is_video_file(path) || self.known.contains(&path_key) {
                continue;
            }
            if self.pending.len() >= PENDING_CAPACITY && !self.pending.contains_key(&path_key) {
                continue;
            }
            let pending = self.pending.entry(path_key).or_insert_with(|| {
                (
                    path.clone(),
                    PendingRecording {
                        last_event: now,
                        stable_since: None,
                        stamp: None,
                    },
                )
            });
            pending.1.last_event = now;
            pending.1.stable_since = None;
            pending.1.stamp = None;
        }
    }

    fn poll(&mut self, now: Instant, editor_running: bool) -> Vec<PathBuf> {
        let mut ready = Vec::new();
        let mut finished = Vec::new();
        for (key, (path, pending)) in &mut self.pending {
            if now.saturating_duration_since(pending.last_event) < EVENT_DEBOUNCE {
                continue;
            }
            let Some(stamp) = file_stamp(path) else {
                if !path.is_file() {
                    finished.push((key.clone(), false));
                }
                continue;
            };
            if pending.stamp != Some(stamp) {
                pending.stamp = Some(stamp);
                pending.stable_since = Some(now);
                continue;
            }
            let stable = pending
                .stable_since
                .is_some_and(|since| now.saturating_duration_since(since) >= STABLE_FOR);
            if !stable {
                continue;
            }

            finished.push((key.clone(), true));
            if !editor_running {
                ready.push(path.clone());
            }
        }

        for (key, exists) in finished {
            self.pending.remove(&key);
            if exists {
                self.known.insert(key);
            }
        }
        ready
    }

    #[cfg(test)]
    fn cancel_all(&mut self) {
        self.pending.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::CreateKind;
    use std::io::Write;

    struct Fixture {
        root: PathBuf,
    }

    impl Fixture {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "noisetoggle-clip-monitor-{name}-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .expect("clock after epoch")
                    .as_nanos()
            ));
            fs::create_dir_all(&root).expect("fixture directory");
            Self { root }
        }

        fn path(&self, name: &str) -> PathBuf {
            self.root.join(name)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn write_fixture(path: &Path, bytes: &[u8]) {
        let mut file = fs::File::create(path).expect("fixture file");
        file.write_all(bytes).expect("fixture bytes");
        file.flush().expect("fixture flush");
    }

    #[test]
    fn wire_fields_are_optional_and_both_switches_are_required() {
        let disabled =
            RecordingPreferences::from_json(r#"{"recordingDirectories":["C:\\Recordings"]}"#)
                .expect("absent switches disable monitoring");
        assert!(!disabled.is_enabled());

        let enabled = RecordingPreferences::from_json(
            r#"{
                "recordingDirectories":["C:\\Recordings"],
                "monitorWhileClosed":true,
                "notifyRecordings":true
            }"#,
        )
        .expect("complete monitoring preferences");
        assert!(enabled.is_enabled());
        assert_eq!(
            enabled.recording_directories,
            [PathBuf::from(r"C:\Recordings")]
        );

        assert!(
            RecordingPreferences::from_json(r#"{"monitorWhileClosed":"yes"}"#).is_err(),
            "a malformed switch must not enable monitoring"
        );
    }

    #[test]
    fn fixture_initial_scan_is_silent_and_new_files_notify_once_after_stability() {
        let fixture = Fixture::new("stable");
        let existing = fixture.path("existing.mp4");
        write_fixture(&existing, b"already here");
        let mut engine = MonitorEngine::new([path_key(&existing)].into_iter().collect());
        let start = Instant::now();

        engine.observe(
            &EventKind::Modify(ModifyKind::Any),
            std::slice::from_ref(&existing),
            start,
        );
        let new_recording = fixture.path("new recording.MKV");
        write_fixture(&new_recording, b"fixture recording bytes");
        engine.observe(
            &EventKind::Create(CreateKind::File),
            std::slice::from_ref(&new_recording),
            start,
        );

        assert!(engine.poll(start + EVENT_DEBOUNCE / 2, false).is_empty());
        let after_debounce = start + EVENT_DEBOUNCE + Duration::from_millis(1);
        assert!(engine.poll(after_debounce, false).is_empty());
        let after_stability = after_debounce + STABLE_FOR + Duration::from_millis(1);
        assert_eq!(
            engine.poll(after_stability, false),
            vec![new_recording.clone()]
        );
        assert!(engine.poll(after_stability, false).is_empty());
        assert_eq!(
            fs::read(&new_recording).expect("fixture remains readable"),
            b"fixture recording bytes"
        );
    }

    #[test]
    fn fixture_cancel_discards_pending_events() {
        let fixture = Fixture::new("cancel");
        let recording = fixture.path("cancelled.mp4");
        write_fixture(&recording, b"fixture");
        let mut engine = MonitorEngine::new(HashSet::new());
        let start = Instant::now();
        engine.observe(
            &EventKind::Create(CreateKind::File),
            std::slice::from_ref(&recording),
            start,
        );
        engine.cancel_all();

        assert!(
            engine
                .poll(
                    start + EVENT_DEBOUNCE + STABLE_FOR + Duration::from_secs(1),
                    false
                )
                .is_empty()
        );
    }

    #[test]
    fn editor_lock_suppresses_duplicate_notifications() {
        let fixture = Fixture::new("editor-lock");
        let lock_path = fixture.path(INSTANCE_LOCK_FILE_NAME);
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_path)
            .expect("fixture lock");
        lock.try_lock().expect("fixture owns the instance lock");
        assert!(editor_lock_is_held(&lock_path));

        let recording = fixture.path("handled-by-editor.mp4");
        write_fixture(&recording, b"fixture");
        let mut engine = MonitorEngine::new(HashSet::new());
        let start = Instant::now();
        engine.observe(
            &EventKind::Create(CreateKind::File),
            std::slice::from_ref(&recording),
            start,
        );
        let after_debounce = start + EVENT_DEBOUNCE + Duration::from_millis(1);
        assert!(engine.poll(after_debounce, true).is_empty());
        let after_stability = after_debounce + STABLE_FOR + Duration::from_millis(1);
        assert!(engine.poll(after_stability, true).is_empty());
        assert!(engine.poll(after_stability, false).is_empty());

        drop(lock);
        assert!(!editor_lock_is_held(&lock_path));
    }

    #[test]
    fn fixture_watcher_dispatches_new_files_and_stops_cleanly() {
        let fixture = Fixture::new("watcher");
        let recordings = fixture.path("Recordings");
        let clip_studio = fixture.path("ClipStudio");
        fs::create_dir_all(&recordings).expect("recording fixture directory");
        fs::create_dir_all(&clip_studio).expect("Clip Studio fixture directory");
        write_fixture(&recordings.join("initial.mp4"), b"initial fixture");

        let preferences_path = clip_studio.join("hotkey-preferences.json");
        let preferences = serde_json::json!({
            "recordingDirectories": [recordings],
            "monitorWhileClosed": true,
            "notifyRecordings": true
        });
        write_fixture(
            &preferences_path,
            serde_json::to_string(&preferences)
                .expect("fixture preferences JSON")
                .as_bytes(),
        );

        let (event_tx, event_rx) = mpsc::channel();
        let mut monitor = ClipStudioRecordingMonitor::new(preferences_path, move |event| {
            let _ = event_tx.send(event);
        });
        monitor.reload().expect("start fixture recording monitor");
        assert!(
            event_rx.recv_timeout(Duration::from_millis(500)).is_err(),
            "the files present during the initial scan must stay silent"
        );

        let new_recording = recordings.join("new.mp4");
        write_fixture(&new_recording, b"new fixture recording");
        let event = event_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("fixture watcher discovery");
        let RecordingMonitorEvent::Discovered(notification) = event else {
            panic!("fixture watcher returned an unexpected event: {event:?}");
        };
        assert_eq!(path_key(notification.path()), path_key(&new_recording));
        assert_eq!(notification.message(), "New recording: new.mp4");
        assert_eq!(
            fs::read(&new_recording).expect("recording remains"),
            b"new fixture recording"
        );

        drop(monitor);
        write_fixture(&recordings.join("after-drop.mp4"), b"stop fixture");
        assert!(
            event_rx.recv_timeout(Duration::from_secs(2)).is_err(),
            "cancelling the monitor must stop future notifications"
        );
    }

    #[test]
    fn video_extensions_match_the_lightweight_editor_catalog() {
        for extension in VIDEO_EXTENSIONS {
            assert!(is_video_file(Path::new(&format!("recording.{extension}"))));
            assert!(is_video_file(Path::new(&format!(
                "recording.{}",
                extension.to_ascii_uppercase()
            ))));
        }
        assert!(!is_video_file(Path::new("notes.txt")));
    }

    #[test]
    fn idle_monitor_blocks_longer_than_an_in_flight_recording() {
        assert_eq!(poll_interval(true), WATCHER_POLL_INTERVAL);
        assert_eq!(poll_interval(false), IDLE_POLL_INTERVAL);
        assert!(
            IDLE_POLL_INTERVAL > WATCHER_POLL_INTERVAL,
            "an idle worker must not wake at the recording cadence"
        );
    }
}
