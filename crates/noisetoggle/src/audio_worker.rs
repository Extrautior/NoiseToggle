//! Owns audio transitions and settings actions on a dedicated thread.
//!
//! Async toggles and game polls are raced against owner shutdown so dropping
//! an in-flight transition also drops its retry loops and borrowed state.
//! Settings-only actions remain synchronous and keep their existing ordering
//! and persistence behavior while the worker is running.
//!
//! The NVIDIA Broadcast UI-automation fallback observes `BroadcastCancellation`
//! cooperatively in its waits and before its final UIA toggle. An OS or COM call
//! that is already executing can still outlive the runtime shutdown grace, which
//! bounds the worker join but cannot terminate a detached blocking call.
//!
//! Settings commits are acknowledged individually. Shutdown persists settings
//! actions that were already accepted by the bounded queue before it stops the
//! cancellable audio work, so an Exit cannot discard a completed dialog Apply.
use std::future::Future;
use std::io;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::thread::JoinHandle;
use std::time::Duration;

use noisetoggle_config::{AppLog, AppSettings, SettingsStore, ToggleMode};
use noisetoggle_core::audio::{AudioCoordinator, AudioEvent, AudioObserver};
use tokio::sync::Notify;

use crate::audio_adapters::WindowsAudioPort;
use crate::session::Session;

pub enum AudioAction {
    Toggle,
    GamePoll,
    ApplySettings(Box<AppSettings>),
    SetUseIcueBroadcast(bool),
    SetStartWithWindows(bool),
    RecordCurrentGame,
    Exit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsChange {
    Dialog,
    UseIcueBroadcast { enabled: bool },
    StartWithWindows { enabled: bool },
}

pub struct SettingsFailure {
    pub message: String,
    pub current: Box<AppSettings>,
}

pub enum AudioNotice {
    Event(AudioEvent),
    ModeChanged(ToggleMode),
    SettingsApplied {
        change: SettingsChange,
        result: Result<Box<AppSettings>, SettingsFailure>,
    },
    ProviderAvailable(bool),
}

pub struct AudioWorker {
    tx: SyncSender<AudioAction>,
    busy: Arc<AtomicBool>,
    shutdown: Shutdown,
    thread: Option<JoinHandle<()>>,
}

/// Bounds the final Tokio shutdown. Normal cancellation completes without
/// waiting for this timeout; it covers work that has moved to `spawn_blocking`.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(1);

#[derive(Clone)]
struct Shutdown {
    cancelled: Arc<AtomicBool>,
    wake: Arc<Notify>,
}

impl Shutdown {
    fn new() -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
            wake: Arc::new(Notify::new()),
        }
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.wake.notify_one();
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    async fn cancelled(&self) {
        if !self.is_cancelled() {
            self.wake.notified().await;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct OwnerShutdown;

/// Polls the operation and the owner's cancellation signal together. Returning
/// early drops `future`, which drops any in-flight retry loop and releases the
/// state borrowed by that operation before the caller continues.
async fn until_cancelled<T>(
    shutdown: &Shutdown,
    future: impl Future<Output = T>,
) -> Result<T, OwnerShutdown> {
    let mut future = pin!(future);
    let mut cancelled = pin!(shutdown.cancelled());
    std::future::poll_fn(move |context| {
        if shutdown.is_cancelled() {
            return std::task::Poll::Ready(Err(OwnerShutdown));
        }
        if let std::task::Poll::Ready(value) = future.as_mut().poll(context) {
            return std::task::Poll::Ready(Ok(value));
        }
        if cancelled.as_mut().poll(context).is_ready() || shutdown.is_cancelled() {
            return std::task::Poll::Ready(Err(OwnerShutdown));
        }
        std::task::Poll::Pending
    })
    .await
}

struct Observer<'a> {
    store: &'a SettingsStore,
    log: &'a AppLog,
    emit: &'a mut dyn FnMut(AudioNotice),
}

impl AudioObserver for Observer<'_> {
    fn event(&mut self, event: AudioEvent) {
        if let AudioEvent::Log { message, error } = &event {
            if let Some(error) = error {
                self.log
                    .error(message, Some(&io::Error::other(error.clone())));
            } else {
                self.log.info(message);
            }
        }
        (self.emit)(AudioNotice::Event(event));
    }

    fn save_settings(&mut self, settings: &mut AppSettings) -> Result<(), String> {
        self.store.save(settings).map_err(|err| err.to_string())?;
        (self.emit)(AudioNotice::ModeChanged(settings.last_mode));
        Ok(())
    }
}

impl AudioWorker {
    pub fn start(
        session: Session,
        mut callback: impl Fn(AudioNotice) + Send + 'static,
    ) -> io::Result<Self> {
        let (tx, rx) = sync_channel::<AudioAction>(64);
        let busy = Arc::new(AtomicBool::new(false));
        let shutdown = Shutdown::new();
        let worker_busy = Arc::clone(&busy);
        let worker_shutdown = shutdown.clone();
        let thread = std::thread::Builder::new()
            .name("noisetoggle-audio".to_string())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(_) => {
                        callback(AudioNotice::ProviderAvailable(false));
                        return;
                    }
                };
                let mut session = session;
                let mut coordinator = AudioCoordinator::default();
                if !worker_shutdown.is_cancelled() {
                    callback(AudioNotice::ProviderAvailable(true));
                }
                while let Ok(action) = rx.recv() {
                    if matches!(
                        action,
                        AudioAction::ApplySettings(_)
                            | AudioAction::SetUseIcueBroadcast(_)
                            | AudioAction::SetStartWithWindows(_)
                    ) {
                        if let Some(notice) = commit_settings_action(&mut session, &action) {
                            callback(notice);
                        }
                        if worker_shutdown.is_cancelled() {
                            persist_queued_settings(&rx, &mut session, &mut callback);
                            break;
                        }
                        continue;
                    }
                    if worker_shutdown.is_cancelled() {
                        persist_queued_settings(&rx, &mut session, &mut callback);
                        break;
                    }
                    match action {
                        AudioAction::Exit => break,
                        AudioAction::ApplySettings(_)
                        | AudioAction::SetUseIcueBroadcast(_)
                        | AudioAction::SetStartWithWindows(_) => unreachable!(),
                        AudioAction::RecordCurrentGame => {
                            match process_names() {
                                Ok(names) => {
                                    if let Err(error) =
                                        coordinator.record_current_game(&session.settings, names)
                                    {
                                        session.log.error(
                                            "Could not read the active game rule.",
                                            Some(&error),
                                        );
                                    }
                                }
                                Err(error) => session
                                    .log
                                    .error("Could not enumerate running games.", Some(&error)),
                            }
                            callback(AudioNotice::ProviderAvailable(
                                coordinator.can_select_broadcast_provider(),
                            ));
                        }
                        AudioAction::Toggle => {
                            if run_toggle(
                                &rt,
                                &worker_shutdown,
                                &mut coordinator,
                                &mut session,
                                &mut callback,
                            )
                            .is_err()
                            {
                                persist_queued_settings(&rx, &mut session, &mut callback);
                                break;
                            }
                            worker_busy.store(false, Ordering::SeqCst);
                            callback(AudioNotice::ProviderAvailable(
                                coordinator.can_select_broadcast_provider(),
                            ));
                        }
                        AudioAction::GamePoll => {
                            if run_poll(
                                &rt,
                                &worker_shutdown,
                                &mut coordinator,
                                &mut session,
                                &mut callback,
                            )
                            .is_err()
                            {
                                persist_queued_settings(&rx, &mut session, &mut callback);
                                break;
                            }
                            worker_busy.store(false, Ordering::SeqCst);
                            callback(AudioNotice::ProviderAvailable(
                                coordinator.can_select_broadcast_provider(),
                            ));
                        }
                    }
                }
                rt.shutdown_timeout(SHUTDOWN_GRACE);
            })?;
        Ok(Self {
            tx,
            busy,
            shutdown,
            thread: Some(thread),
        })
    }

    pub fn post(&self, action: AudioAction) -> bool {
        if self.shutdown.is_cancelled() {
            return false;
        }
        let exclusive = matches!(action, AudioAction::Toggle | AudioAction::GamePoll);
        if exclusive
            && self
                .busy
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
        {
            return false;
        }
        match self.tx.try_send(action) {
            Ok(()) => true,
            Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {
                if exclusive {
                    self.busy.store(false, Ordering::SeqCst);
                }
                false
            }
        }
    }

    pub fn request_shutdown(&self) {
        request_shutdown(&self.tx, &self.shutdown);
    }
}

impl Drop for AudioWorker {
    fn drop(&mut self) {
        stop_audio_thread(&self.tx, &self.shutdown, &mut self.thread);
    }
}

fn stop_audio_thread(
    tx: &SyncSender<AudioAction>,
    shutdown: &Shutdown,
    thread: &mut Option<JoinHandle<()>>,
) {
    request_shutdown(tx, shutdown);
    if let Some(thread) = thread.take() {
        let _ = thread.join();
    }
}

fn request_shutdown(tx: &SyncSender<AudioAction>, shutdown: &Shutdown) {
    shutdown.cancel();
    // Wake an idle receiver. A full queue already guarantees a wakeup.
    let _ = tx.try_send(AudioAction::Exit);
}

fn save_settings(
    session: &mut Session,
    mut updated: AppSettings,
) -> Result<Box<AppSettings>, SettingsFailure> {
    updated.last_mode = session.settings.last_mode;
    if let Err(error) = session.store.save(&mut updated) {
        session
            .log
            .error("Failed to save NoiseToggle settings.", Some(&error));
        return Err(SettingsFailure {
            message: error.to_string(),
            current: Box::new(session.settings.clone()),
        });
    }
    session.settings = updated;
    Ok(Box::new(session.settings.clone()))
}

fn settings_update(
    current: &AppSettings,
    action: &AudioAction,
) -> Option<(SettingsChange, AppSettings)> {
    match action {
        AudioAction::ApplySettings(next) => Some((SettingsChange::Dialog, (**next).clone())),
        AudioAction::SetUseIcueBroadcast(enabled) => {
            let mut updated = current.clone();
            updated.use_icue_broadcast = *enabled;
            Some((
                SettingsChange::UseIcueBroadcast { enabled: *enabled },
                updated,
            ))
        }
        AudioAction::SetStartWithWindows(enabled) => {
            let mut updated = current.clone();
            updated.start_with_windows = *enabled;
            Some((
                SettingsChange::StartWithWindows { enabled: *enabled },
                updated,
            ))
        }
        AudioAction::Toggle
        | AudioAction::GamePoll
        | AudioAction::RecordCurrentGame
        | AudioAction::Exit => None,
    }
}

fn commit_settings_action(session: &mut Session, action: &AudioAction) -> Option<AudioNotice> {
    let (change, updated) = settings_update(&session.settings, action)?;
    let result = save_settings(session, updated);
    Some(AudioNotice::SettingsApplied { change, result })
}

/// Settings actions are bounded and accepted before shutdown starts. Drain them
/// without waiting for new work so a completed dialog Apply is not discarded.
fn persist_queued_settings(
    rx: &std::sync::mpsc::Receiver<AudioAction>,
    session: &mut Session,
    callback: &mut dyn FnMut(AudioNotice),
) {
    while let Ok(action) = rx.try_recv() {
        if let Some(notice) = commit_settings_action(session, &action) {
            callback(notice);
        }
    }
}

fn process_names() -> io::Result<impl Iterator<Item = String>> {
    Ok(noisetoggle_platform::processes::list_processes()?
        .into_iter()
        .map(|process| process.name))
}

fn run_toggle(
    rt: &tokio::runtime::Runtime,
    shutdown: &Shutdown,
    coordinator: &mut AudioCoordinator,
    session: &mut Session,
    callback: &mut dyn FnMut(AudioNotice),
) -> Result<(), OwnerShutdown> {
    let port = WindowsAudioPort::new(&session.settings, session);
    let mut observer = Observer {
        store: &session.store,
        log: &session.log,
        emit: callback,
    };
    rt.block_on(until_cancelled(
        shutdown,
        coordinator.toggle(&mut session.settings, &port, &mut observer),
    ))
}

/// A five-second game poll only has an observable effect when it can apply a
/// rule or when it still owes a pre-game restore. Building the audio port in the
/// meantime would construct a fresh HTTP client and enumerate processes for
/// nothing. Mirrors `CheckGameMonitorAsync`'s early return.
fn poll_is_needed(settings: &AppSettings, has_pre_game_state: bool) -> bool {
    (settings.auto_switch_for_games && !settings.game_rules.is_empty()) || has_pre_game_state
}

fn run_poll(
    rt: &tokio::runtime::Runtime,
    shutdown: &Shutdown,
    coordinator: &mut AudioCoordinator,
    session: &mut Session,
    callback: &mut dyn FnMut(AudioNotice),
) -> Result<(), OwnerShutdown> {
    if !poll_is_needed(&session.settings, coordinator.has_pre_game_state()) {
        return Ok(());
    }
    let processes =
        if session.settings.auto_switch_for_games && !session.settings.game_rules.is_empty() {
            match process_names() {
                Ok(processes) => Some(processes),
                Err(error) => {
                    session
                        .log
                        .error("Could not enumerate running games.", Some(&error));
                    return Ok(());
                }
            }
        } else {
            None
        };
    let port = WindowsAudioPort::new(&session.settings, session);
    let mut observer = Observer {
        store: &session.store,
        log: &session.log,
        emit: callback,
    };
    let outcome = rt.block_on(until_cancelled(
        shutdown,
        coordinator.poll_games(
            &session.settings,
            &port,
            &mut observer,
            processes.into_iter().flatten(),
        ),
    ))?;
    if let Err(error) = outcome {
        session
            .log
            .error("Could not apply the active game rule.", Some(&error));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    static NEXT_TEST_DIRECTORY: AtomicUsize = AtomicUsize::new(0);

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new(label: &str) -> Self {
            let sequence = NEXT_TEST_DIRECTORY.fetch_add(1, Ordering::SeqCst);
            let path = std::env::temp_dir().join(format!(
                "noisetoggle-{label}-{}-{sequence}",
                std::process::id()
            ));
            std::fs::create_dir_all(&path).expect("test directory");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn session(&self) -> Session {
            Session {
                settings: AppSettings::default(),
                store: SettingsStore::new(self.0.join("settings.json")),
                log: AppLog::new(self.0.join("NoiseToggle.log")),
                roaming: self.0.join("roaming"),
                local: self.0.join("local"),
            }
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct DropProbe(Arc<AtomicUsize>);

    impl Drop for DropProbe {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn shutdown_drops_in_flight_work_and_releases_its_owner() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let shutdown = Shutdown::new();
        let canceller = shutdown.clone();
        let signal = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            canceller.cancel();
        });

        let attempts = Arc::new(AtomicUsize::new(0));
        let drops = Arc::new(AtomicUsize::new(0));
        let owned = Arc::new(());
        let owned_after = Arc::clone(&owned);
        let future_attempts = Arc::clone(&attempts);
        let future_drops = Arc::clone(&drops);

        let result = runtime.block_on(async move {
            tokio::time::timeout(
                Duration::from_secs(2),
                until_cancelled(&shutdown, async move {
                    let _owned = owned;
                    let _probe = DropProbe(future_drops);
                    loop {
                        future_attempts.fetch_add(1, Ordering::SeqCst);
                        tokio::task::yield_now().await;
                    }
                }),
            )
            .await
        });
        signal.join().expect("cancellation signal");

        assert!(matches!(result, Ok(Err(OwnerShutdown))));
        assert_eq!(drops.load(Ordering::SeqCst), 1);
        assert_eq!(Arc::strong_count(&owned_after), 1);
        let attempts_at_shutdown = attempts.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(attempts.load(Ordering::SeqCst), attempts_at_shutdown);
    }

    #[test]
    fn completed_work_is_returned_unchanged() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let shutdown = Shutdown::new();

        let result = runtime.block_on(until_cancelled(&shutdown, async { 42 }));

        assert_eq!(result, Ok(42));
        assert!(!shutdown.is_cancelled());
    }

    #[test]
    #[allow(clippy::field_reassign_with_default)]
    fn poll_is_skipped_only_when_it_can_have_no_effect() {
        let mut settings = AppSettings::default();
        settings.auto_switch_for_games = false;
        settings.game_rules = Vec::new();
        assert!(!poll_is_needed(&settings, false));

        // A pending pre-game restore must still run even with rules disabled.
        assert!(poll_is_needed(&settings, true));

        // Rules without the enable flag are inert.
        settings.game_rules = vec![noisetoggle_config::GameRule {
            process_name: "game.exe".to_owned(),
            ..Default::default()
        }];
        assert!(!poll_is_needed(&settings, false));

        settings.auto_switch_for_games = true;
        assert!(poll_is_needed(&settings, false));
    }

    #[test]
    fn worker_stop_joins_an_in_flight_future_promptly() {
        let (tx, _rx) = sync_channel(0);
        let shutdown = Shutdown::new();
        let worker_shutdown = shutdown.clone();
        let attempts = Arc::new(AtomicUsize::new(0));
        let drops = Arc::new(AtomicUsize::new(0));
        let worker_attempts = Arc::clone(&attempts);
        let worker_drops = Arc::clone(&drops);
        let thread = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime");
            let result = runtime.block_on(until_cancelled(&worker_shutdown, async move {
                let _probe = DropProbe(worker_drops);
                loop {
                    worker_attempts.fetch_add(1, Ordering::SeqCst);
                    tokio::task::yield_now().await;
                }
            }));
            assert!(matches!(result, Err(OwnerShutdown)));
            runtime.shutdown_timeout(SHUTDOWN_GRACE);
        });
        let startup_deadline = std::time::Instant::now() + Duration::from_secs(2);
        while attempts.load(Ordering::SeqCst) == 0 && std::time::Instant::now() < startup_deadline {
            std::thread::yield_now();
        }
        assert!(attempts.load(Ordering::SeqCst) > 0);

        let started = std::time::Instant::now();
        let mut thread = Some(thread);
        stop_audio_thread(&tx, &shutdown, &mut thread);

        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn dialog_apply_then_tray_mutation_preserves_dialog_fields_mode_and_tray_value() {
        let directory = TestDirectory::new("settings-order");
        let mut session = directory.session();
        session.settings.last_mode = ToggleMode::KRISP;

        let mut dialog = session.settings.clone();
        dialog.hotkey = Some("Ctrl+Alt+J".to_owned());
        dialog.wave_link.step_percent = 9;
        dialog.use_icue_broadcast = false;
        dialog.last_mode = ToggleMode::BROADCAST;

        let applied =
            commit_settings_action(&mut session, &AudioAction::ApplySettings(Box::new(dialog)));
        assert!(applied.is_some());
        let changed = commit_settings_action(&mut session, &AudioAction::SetUseIcueBroadcast(true));
        assert!(changed.is_some());

        let persisted = session.store.load().expect("persisted settings");
        assert_eq!(persisted.hotkey.as_deref(), Some("Ctrl+Alt+J"));
        assert_eq!(persisted.wave_link.step_percent, 9);
        assert!(persisted.use_icue_broadcast);
        assert_eq!(persisted.last_mode, ToggleMode::KRISP);
    }

    #[test]
    fn failed_tray_commit_reports_the_unchanged_worker_state() {
        let directory = TestDirectory::new("settings-failure");
        let mut session = directory.session();
        let blocked_parent = directory.path().join("blocked");
        std::fs::write(&blocked_parent, b"not a directory").expect("blocking file");
        session.store = SettingsStore::new(blocked_parent.join("settings.json"));
        session.settings.use_icue_broadcast = false;

        let notice = commit_settings_action(&mut session, &AudioAction::SetUseIcueBroadcast(true))
            .expect("settings notice");
        let AudioNotice::SettingsApplied { change, result } = notice else {
            panic!("expected settings acknowledgement");
        };
        assert_eq!(change, SettingsChange::UseIcueBroadcast { enabled: true });
        let failure = result.expect_err("write must fail");
        assert!(!failure.message.is_empty());
        assert!(!failure.current.use_icue_broadcast);
        assert!(!session.settings.use_icue_broadcast);
    }

    #[test]
    fn shutdown_drain_persists_settings_already_accepted_by_the_queue() {
        let directory = TestDirectory::new("settings-shutdown");
        let mut session = directory.session();
        session.settings.last_mode = ToggleMode::KRISP;
        let mut dialog = session.settings.clone();
        dialog.hotkey = Some("Ctrl+Alt+J".to_owned());
        dialog.wave_link.step_percent = 9;

        let (tx, rx) = sync_channel(4);
        tx.try_send(AudioAction::ApplySettings(Box::new(dialog)))
            .expect("queued dialog apply");
        tx.try_send(AudioAction::SetUseIcueBroadcast(true))
            .expect("queued tray change");
        tx.try_send(AudioAction::Exit).expect("queued exit");

        let mut notices = Vec::new();
        persist_queued_settings(&rx, &mut session, &mut |notice| notices.push(notice));
        assert!(matches!(
            notices.as_slice(),
            [
                AudioNotice::SettingsApplied {
                    change: SettingsChange::Dialog,
                    result: Ok(_)
                },
                AudioNotice::SettingsApplied {
                    change: SettingsChange::UseIcueBroadcast { enabled: true },
                    result: Ok(_)
                }
            ]
        ));

        let persisted = session.store.load().expect("persisted settings");
        assert_eq!(persisted.hotkey.as_deref(), Some("Ctrl+Alt+J"));
        assert_eq!(persisted.wave_link.step_percent, 9);
        assert!(persisted.use_icue_broadcast);
        assert_eq!(persisted.last_mode, ToggleMode::KRISP);
    }
}
