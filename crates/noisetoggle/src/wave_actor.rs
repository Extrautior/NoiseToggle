//! Owns the Wave Link connection, wheel actions, and native audio activity.
use std::io;
use std::path::PathBuf;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;

use noisetoggle_config::{AppLog, WaveLinkSettings};
use noisetoggle_presentation::hud_window::HudModel;

use noisetoggle_integrations::{
    wave_actions::{Channel, Mix, WheelAction, WheelCommand, WheelSettings, WheelState, WheelView},
    wave_activity_policy::{ChannelName, POLL_INTERVAL, WaveActivitySnapshot},
    wave_client::WaveLinkClient,
    wave_codec::WaveChannel,
    wave_connect::start_async,
    wave_selection::resolve_configured_channels,
    wave_supervisor::{REFRESH_TICK, RefreshTransition, WaveLinkLifecycle},
};
use noisetoggle_platform::processes::{foreground_process, process_tree};
use tokio::sync::Notify;

use crate::wave_activity::ActivityWorker;

pub enum WaveEvent {
    Status(String),
    Hud(HudModel),
    Show(Option<u64>),
    Capture { media: bool, headset: bool },
}

enum Command {
    Turn(WheelAction),
    Configure(WaveLinkSettings),
    Stop,
}

#[derive(Clone)]
pub struct ActionHandle(Sender<Command>);

impl ActionHandle {
    pub fn turn(&self, action: WheelAction) {
        let _ = self.0.send(Command::Turn(action));
    }
}

pub struct WaveActor {
    tx: Sender<Command>,
    shutdown: Shutdown,
    worker: Option<JoinHandle<()>>,
}

impl WaveActor {
    /// Starts the worker with the given discovery root and shared application log.
    pub fn start(
        settings: WaveLinkSettings,
        home: PathBuf,
        log: Option<AppLog>,
        notify: impl Fn(WaveEvent) + Send + 'static,
    ) -> io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let shutdown = Shutdown::new();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let worker_shutdown = shutdown.clone();
        let worker = std::thread::Builder::new()
            .name("wave-link-wheel".into())
            .spawn(move || {
                Worker::new(settings, Box::new(notify), rt, home, log, worker_shutdown).run(rx)
            })?;
        Ok(Self {
            tx,
            shutdown,
            worker: Some(worker),
        })
    }

    pub fn handle(&self) -> ActionHandle {
        ActionHandle(self.tx.clone())
    }

    pub fn turn(&self, action: WheelAction) {
        let _ = self.tx.send(Command::Turn(action));
    }

    pub fn configure(&self, settings: WaveLinkSettings) {
        let _ = self.tx.send(Command::Configure(settings));
    }

    pub fn shutdown(&mut self) {
        self.shutdown.cancel();
        let _ = self.tx.send(Command::Stop);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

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

async fn until_cancelled<T>(
    shutdown: &Shutdown,
    future: impl std::future::Future<Output = T>,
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

impl Drop for WaveActor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct Worker {
    settings: WaveLinkSettings,
    notify: Box<dyn Fn(WaveEvent) + Send>,
    rt: tokio::runtime::Runtime,
    shutdown: Shutdown,
    home: PathBuf,
    log: Option<AppLog>,
    client: Option<WaveLinkClient>,
    activity: Option<ActivityWorker>,
    activity_state: WaveActivitySnapshot,
    next_activity: Instant,
    mix_id: String,
    channels: Vec<WaveChannel>,
    wheel: WheelState,
    life: WaveLinkLifecycle,
    epoch: Instant,
    next_refresh: Instant,
    selection: Option<String>,
}

impl Worker {
    fn new(
        settings: WaveLinkSettings,
        notify: Box<dyn Fn(WaveEvent) + Send>,
        rt: tokio::runtime::Runtime,
        home: PathBuf,
        log: Option<AppLog>,
        shutdown: Shutdown,
    ) -> Self {
        Self {
            settings,
            notify,
            rt,
            shutdown,
            home,
            log,
            client: None,
            activity: None,
            activity_state: WaveActivitySnapshot::default(),
            next_activity: Instant::now(),
            mix_id: String::new(),
            channels: Vec::new(),
            wheel: WheelState::new(),
            life: WaveLinkLifecycle::new(),
            epoch: Instant::now(),
            next_refresh: Instant::now(),
            selection: None,
        }
    }

    fn run(mut self, rx: Receiver<Command>) {
        if !self.shutdown.is_cancelled() {
            self.reconnect();
        }
        loop {
            if self.shutdown.is_cancelled() {
                break;
            }
            // Wake on the activity cadence only while connected. During a
            // reconnect backoff, sleep exactly until the retry is due instead
            // of waking every poll interval to discover nothing has changed.
            let wait = if !self.settings.enabled {
                Duration::from_secs(3600)
            } else if self.client.is_some() {
                POLL_INTERVAL
            } else {
                self.life.until_due(Instant::now()).unwrap_or(POLL_INTERVAL)
            };
            match rx.recv_timeout(wait.max(Duration::from_millis(1))) {
                Ok(Command::Turn(action)) => self.turn(action),
                Ok(Command::Configure(settings)) => {
                    self.settings = settings;
                    self.disconnect(false);
                    self.life.reset();
                    self.reconnect();
                }
                Ok(Command::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {}
            }
            self.tick();
        }
        self.disconnect(false);
    }

    fn tick(&mut self) {
        if !self.settings.enabled {
            return;
        }
        if self.client.is_some() {
            let now = Instant::now();
            if now >= self.next_activity
                && let Some(activity) = &self.activity
            {
                self.activity_state = activity.latest();
                self.next_activity = now + POLL_INTERVAL;
                self.render("");
            }
            if now >= self.next_refresh {
                self.refresh();
            }
        } else if self.life.due(Instant::now()) {
            self.reconnect();
        }
    }

    fn reconnect(&mut self) {
        if self.shutdown.is_cancelled() {
            return;
        }
        if !self.settings.enabled {
            (self.notify)(WaveEvent::Capture {
                media: false,
                headset: false,
            });
            self.status("Wave Link wheel: disabled");
            return;
        }
        self.status("Wave Link: connecting...");
        self.render("Connecting to Wave Link…");
        (self.notify)(WaveEvent::Capture {
            media: self.settings.capture_wheel,
            headset: false,
        });
        match self.rt.block_on(until_cancelled(
            &self.shutdown,
            start_async(&self.settings, &self.home),
        )) {
            Ok(Ok(started)) => {
                self.client = Some(started.client);
                self.mix_id = started.mix.id.clone();
                self.channels = started.all_channels;
                self.selection = None;
                self.wheel =
                    WheelState::for_foreground_follow(self.settings.select_foreground_on_press);
                if self.settings.select_foreground_on_press || self.settings.only_active_channels {
                    let activity = ActivityWorker::start(
                        self.channel_names(),
                        self.settings.activity_threshold,
                        self.settings.active_hold_milliseconds as u64,
                    );
                    match activity {
                        Ok(activity) => self.activity = Some(activity),
                        Err(error) => {
                            self.start_failed(&error);
                            return;
                        }
                    }
                } else {
                    self.activity = None;
                }
                (self.notify)(WaveEvent::Capture {
                    media: self.settings.capture_wheel,
                    headset: self.settings.capture_wheel,
                });
                self.life.reset();
                self.life.on_refresh_success();
                self.next_refresh = Instant::now() + REFRESH_TICK;
                self.log_info(&format!(
                    "Wave Link wheel connected to {} with {} channels.",
                    self.settings.mix,
                    self.channels.len()
                ));
                self.status("Wave Link wheel: ready");
                self.render("");
            }
            Ok(Err(error)) => self.start_failed(&error),
            Err(OwnerShutdown) => {}
        }
    }

    fn refresh(&mut self) {
        let Some(client) = self.client.as_ref() else {
            return;
        };
        match self
            .rt
            .block_on(until_cancelled(&self.shutdown, client.get_state()))
        {
            Ok(Ok(state)) => {
                let Some(mix) = state
                    .mixes
                    .iter()
                    .find(|m| m.name.eq_ignore_ascii_case(&self.settings.mix))
                else {
                    let error = io::Error::other(format!(
                        "Wave Link mix '{}' was not found during refresh.",
                        self.settings.mix
                    ));
                    self.refresh_failed(&error);
                    return;
                };
                let mix_id = mix.id.clone();
                let resolved =
                    resolve_configured_channels(&state.channels, &self.settings.channels);
                if resolved.is_empty() {
                    self.refresh_succeeded();
                    self.next_refresh = Instant::now() + REFRESH_TICK;
                    return;
                }

                self.refresh_succeeded();
                let changed = channels_changed(&self.channels, &resolved);
                self.mix_id = mix_id;
                if let Some(activity) = &self.activity {
                    activity.replace_channels(resolved.iter().map(|c| c.name.clone()).collect());
                }
                self.channels = resolved;
                self.normalize_selection();
                self.next_refresh = Instant::now() + REFRESH_TICK;
                if changed {
                    self.log_info(&format!(
                        "Wave Link channel list refreshed: {} channels.",
                        self.channels.len()
                    ));
                }
                self.render("");
            }
            Ok(Err(error)) if error.kind() == io::ErrorKind::TimedOut => {
                match self.life.on_refresh_timeout() {
                    RefreshTransition::Delayed {
                        failures,
                        threshold,
                    } => {
                        self.log_info(&format!(
                            "Wave Link state refresh was delayed ({failures}/{threshold}); keeping the connection alive. {error}"
                        ));
                        self.next_refresh = Instant::now() + REFRESH_TICK;
                    }
                    RefreshTransition::Lost { failures } => {
                        let error = io::Error::new(
                            io::ErrorKind::TimedOut,
                            format!(
                                "Wave Link did not answer {failures} consecutive state refreshes. {error}"
                            ),
                        );
                        self.refresh_failed(&error);
                    }
                }
            }
            Ok(Err(error)) => self.refresh_failed(&error),
            Err(OwnerShutdown) => {}
        }
    }

    fn start_failed(&mut self, error: &(dyn std::error::Error + 'static)) {
        self.render("Wave Link is temporarily unavailable");
        self.status("Wave Link wheel: unavailable");
        self.log_error("Wave Link wheel failed to start.", error);
        self.schedule_retry(false);
    }

    fn refresh_succeeded(&mut self) {
        let recovered = self.life.on_refresh_success();
        if recovered > 0 {
            self.log_info(&format!(
                "Wave Link state refresh recovered after {recovered} delayed request(s)."
            ));
        }
    }

    fn refresh_failed(&mut self, error: &(dyn std::error::Error + 'static)) {
        self.status("Wave Link wheel: reconnecting...");
        self.log_error(
            "Wave Link state refresh failed; the connection will be restarted.",
            error,
        );
        // Do not reset the backoff here: upstream only resets it on a
        // reconnect that actually succeeds (or on an explicit settings apply).
        // Keeping the attempt count lets repeated failures escalate 5/10/20/30/60s
        // instead of retrying every 5s forever.
        self.schedule_retry(false);
    }

    fn schedule_retry(&mut self, reset_backoff: bool) {
        // The reference keeps the media-key hook installed during retry backoff.
        // HS80 endpoint restoration still depends on a ready Wave Link session.
        self.disconnect(self.settings.enabled && self.settings.capture_wheel);
        if reset_backoff {
            self.life.reset();
        }
        let delay = self.life.update_fail(Instant::now());
        self.status(format!(
            "Wave Link wheel: reconnecting in {}s",
            delay.as_secs()
        ));
        self.log_info(&format!(
            "Wave Link wheel will retry quietly in {} seconds (attempt {}).",
            delay.as_secs(),
            self.life.retry_failures()
        ));
    }

    fn disconnect(&mut self, capture_media: bool) {
        self.activity = None;
        self.activity_state = WaveActivitySnapshot::default();
        (self.notify)(WaveEvent::Capture {
            media: capture_media,
            headset: false,
        });
        if let Some(client) = self.client.take() {
            let _ = self
                .rt
                .block_on(until_cancelled(&self.shutdown, client.close()));
        }
    }

    fn channel_names(&self) -> Vec<String> {
        self.channels
            .iter()
            .map(|channel| channel.name.clone())
            .collect()
    }

    fn turn(&mut self, action: WheelAction) {
        if self.client.is_none() {
            return;
        }
        if let Some(activity) = &self.activity {
            self.activity_state = activity.latest();
            self.next_activity = Instant::now() + POLL_INTERVAL;
        }
        (self.notify)(WaveEvent::Show(None));
        // Upstream reads the foreground window and walks the process tree only
        // when it is following the focused app. In classic mode (or a locked
        // manual selection) that Toolhelp snapshot is pure overhead on every
        // wheel tick, so skip it entirely.
        let foreground = foreground_for_view(self.settings.select_foreground_on_press);
        let (view, indices) = self.view(foreground);
        let selected = self.selected_index(&indices);
        self.wheel.select(selected);
        let settings = self.wheel_settings();
        let commands = self
            .wheel
            .process(action, self.epoch.elapsed(), &settings, &view);
        self.selection = indices
            .get(self.wheel.selected())
            .map(|&index| self.channels[index].id.clone());
        let mut pending_levels = Vec::new();
        for command in commands {
            if let WheelCommand::SetVolume { channel, level, .. } = command {
                let index = channel as usize;
                self.apply_level(index, level);
                pending_levels.push((index, level));
            }
        }
        self.render("");

        for (index, level) in pending_levels {
            let error = match self.set_level(index, level) {
                Ok(()) => continue,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => break,
                Err(error) => error,
            };
            if error.kind() == io::ErrorKind::TimedOut {
                self.log_info(&format!(
                    "Wave Link volume reply was delayed; keeping the connection alive. {error}"
                ));
                continue;
            }
            self.status("Wave Link wheel: error");
            self.render(&error.to_string());
            self.log_error("Wave Link wheel action failed.", &error);
            self.schedule_retry(true);
            break;
        }
    }

    fn selected_index(&self, indices: &[usize]) -> usize {
        self.selection
            .as_ref()
            .and_then(|id| {
                indices
                    .iter()
                    .position(|&index| self.channels[index].id == *id)
            })
            .unwrap_or_default()
    }

    fn normalize_selection(&mut self) {
        let (_, indices) = self.view(0);
        let selected = indices
            .get(self.selected_index(&indices))
            .map(|&index| self.channels[index].id.clone());
        self.selection = selected;
    }

    fn wheel_settings(&self) -> WheelSettings {
        WheelSettings {
            select_foreground_on_press: self.settings.select_foreground_on_press,
            hud_auto_hide_milliseconds: self.settings.hud_auto_hide_milliseconds as u64,
            step_percent: Decimal::from(self.settings.step_percent),
        }
    }

    fn view(&self, foreground: u32) -> (WheelView, Vec<usize>) {
        let session_pids = if foreground == 0 || self.activity_state.active().len() < 2 {
            Default::default()
        } else {
            process_tree(foreground)
        };
        let sessions = self.activity_state.process_channels();
        let current_index = self
            .selection
            .as_ref()
            .and_then(|id| self.channels.iter().position(|channel| channel.id == *id))
            .or_else(|| (!self.channels.is_empty()).then_some(0));
        let retain_inactive = self.settings.only_active_channels
            && self
                .wheel
                .retains_inactive_selection(&self.wheel_settings());
        let wheel_channel = |index: usize| {
            let channel = &self.channels[index];
            let name = ChannelName::new(&channel.name);
            Channel {
                id: index as u64,
                active: self.activity.is_none() || self.activity_state.is_active(&name),
                session_channel: session_pids.iter().any(|pid| {
                    sessions
                        .get(&(*pid as i32))
                        .is_some_and(|names| names.contains(&name))
                }),
                peak: Decimal::from_f32_retain(self.activity_state.peak(&name).unwrap_or_default())
                    .unwrap_or_default(),
                mix: level(channel, &self.mix_id).map(|level| Mix { id: 0, level }),
            }
        };
        let mut indices = Vec::new();
        let mut channels = Vec::new();
        for index in 0..self.channels.len() {
            let wheel_channel = wheel_channel(index);
            if self.settings.only_active_channels && !wheel_channel.active {
                continue;
            }
            indices.push(index);
            channels.push(wheel_channel);
        }
        if retain_inactive
            && let Some(index) = current_index
            && !indices.contains(&index)
        {
            indices.insert(0, index);
            channels.insert(0, wheel_channel(index));
        }
        (
            WheelView {
                foreground_process_id: foreground,
                channels,
            },
            indices,
        )
    }

    fn apply_level(&mut self, index: usize, level: Decimal) {
        if let Some(channel) = self.channels.get_mut(index)
            && let Some(entry) = channel.mixes.iter_mut().find(|m| m.id == self.mix_id)
        {
            entry.level = level;
        }
    }

    fn set_level(&mut self, index: usize, level: Decimal) -> io::Result<()> {
        if let (Some(client), Some(channel)) = (&self.client, self.channels.get(index)) {
            match self.rt.block_on(until_cancelled(
                &self.shutdown,
                client.set_channel_mix_level(&channel.id, &self.mix_id, level),
            )) {
                Ok(result) => result?,
                Err(OwnerShutdown) => {
                    return Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "Wave Link owner shut down.",
                    ));
                }
            }
        }
        Ok(())
    }

    fn render(&self, status: &str) {
        let (view, indices) = self.view(0);
        let selected = self.selected_index(&indices);
        let channel = indices.get(selected).map(|&index| &self.channels[index]);
        let reading = view.channels.get(selected);
        let volume = channel
            .and_then(|c| level(c, &self.mix_id))
            .unwrap_or_default();
        let status = hud_status(
            status,
            self.settings.only_active_channels,
            channel.is_some(),
        );
        let model = HudModel {
            channel: channel
                .map(|c| c.name.clone())
                .unwrap_or_else(|| "Listening…".into()),
            mix: self.settings.mix.clone(),
            volume,
            peak: reading.and_then(|c| c.peak.to_f32()).unwrap_or_default(),
            adjusting: self.wheel.adjusting(),
            selected_index: selected,
            channel_count: view.channels.len(),
            active_count: if self.activity.is_some() {
                view.channels.iter().filter(|c| c.active).count()
            } else {
                0
            },
            status: status.into(),
        };
        (self.notify)(WaveEvent::Hud(model));
    }

    fn status(&self, text: impl Into<String>) {
        (self.notify)(WaveEvent::Status(text.into()));
    }

    fn log_info(&self, message: &str) {
        if let Some(log) = &self.log {
            log.info(message);
        }
    }

    fn log_error(&self, message: &str, error: &(dyn std::error::Error + 'static)) {
        if let Some(log) = &self.log {
            log.error(message, Some(error));
        }
    }
}

fn channels_changed(left: &[WaveChannel], right: &[WaveChannel]) -> bool {
    left.len() != right.len()
        || left.iter().zip(right).any(|(left, right)| {
            !left.id.eq_ignore_ascii_case(&right.id) || !left.name.eq_ignore_ascii_case(&right.name)
        })
}

fn level(channel: &WaveChannel, mix_id: &str) -> Option<Decimal> {
    channel
        .mixes
        .iter()
        .find(|m| m.id == mix_id)
        .map(|m| m.level)
}

fn hud_status(requested: &str, only_active_channels: bool, has_channel: bool) -> &str {
    if requested.is_empty() && only_active_channels && !has_channel {
        "No channel is producing audio"
    } else {
        requested
    }
}

/// The foreground process id is only meaningful for `SelectForegroundOnPress`.
/// Returning 0 for classic mode keeps the per-turn view free of a Toolhelp
/// process snapshot and a foreground lookup.
fn foreground_for_view(select_foreground_on_press: bool) -> u32 {
    if select_foreground_on_press {
        foreground_process()
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_active_filter_uses_the_pinned_hud_status() {
        assert_eq!(hud_status("", true, false), "No channel is producing audio");
        assert_eq!(hud_status("error", true, false), "error");
        assert_eq!(hud_status("", false, false), "");
    }

    #[test]
    fn classic_mode_skips_the_foreground_lookup() {
        assert_eq!(
            foreground_for_view(false),
            0,
            "classic mode must not read the foreground window"
        );
    }

    #[test]
    fn retries_keep_configured_media_capture_until_shutdown() {
        for capture_wheel in [false, true] {
            let (tx, rx) = mpsc::channel();
            let mut worker = Worker::new(
                WaveLinkSettings {
                    enabled: true,
                    capture_wheel,
                    ..WaveLinkSettings::default()
                },
                Box::new(move |event| {
                    let _ = tx.send(event);
                }),
                tokio::runtime::Builder::new_current_thread()
                    .build()
                    .unwrap(),
                PathBuf::new(),
                None,
                Shutdown::new(),
            );

            worker.schedule_retry(false);
            assert!(
                matches!(rx.try_recv(), Ok(WaveEvent::Capture { media, headset: false }) if media == capture_wheel)
            );
            worker.disconnect(false);
            let last = rx.try_iter().last();
            assert!(matches!(
                last,
                Some(WaveEvent::Capture {
                    media: false,
                    headset: false
                })
            ));
        }
    }

    #[test]
    fn owner_shutdown_interrupts_a_pending_network_wait() {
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

        let result = runtime.block_on(async {
            tokio::time::timeout(
                Duration::from_secs(2),
                until_cancelled(&shutdown, std::future::pending::<()>()),
            )
            .await
        });
        signal.join().expect("canceller");

        assert!(matches!(result, Ok(Err(OwnerShutdown))));
    }
}
