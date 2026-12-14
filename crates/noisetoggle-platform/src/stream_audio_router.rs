//! Discord screen-share audio router for Wave Link setups.
//!
//! Discord records a whole-screen share with one Windows process-loopback
//! capture that excludes only Discord's own process tree. With Wave Link, an
//! application's sound exists twice in that capture: once as the application's
//! own stream (into a Wave Link channel) and once inside the mix Wave Link
//! re-plays to the headset. Windows allows one excluded tree per capture, so
//! Discord cannot also skip Wave Link.
//!
//! The router rebuilds the share audio without Wave Link: it captures every
//! application that owns an audio session (except Discord, Wave Link and
//! NoiseToggle itself) with its own include-tree process loopback, mixes the
//! captures and renders the mix from this process into an otherwise unused
//! render endpoint that is muted while the router runs. Process loopback is
//! taken before endpoint volume, so the user hears nothing while Discord,
//! pointed at NoiseToggle's process by the Vencord bridge, records the mix.
//! Captured streams are the applications' own streams, so Wave Link channel
//! and mix volumes change only what the user hears, never the share.
//!
//! Two threads keep the audio clean while a game loads every core:
//! - the audio thread runs as an MMCSS "Pro Audio" task, is woken by the
//!   carrier endpoint's buffer events and only drains, mixes and renders;
//! - the control thread finds applications and opens their captures (which can
//!   block for a while) and hands finished captures to the audio thread.
//!
//! Every capture runs on its application's device clock, the carrier on its
//! own. Each source is therefore read through a resampler whose speed follows
//! the source's queue level (at most 0.3 % off, inaudible), so drift never
//! empties or overfills a queue. Starts, stalls and cuts are faded, and a peak
//! limiter replaces hard clipping when loud applications add up.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDIOCLIENT_ACTIVATION_PARAMS,
    AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
    AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, ActivateAudioInterfaceAsync, DEVICE_STATE_ACTIVE,
    IActivateAudioInterfaceAsyncOperation, IActivateAudioInterfaceCompletionHandler,
    IActivateAudioInterfaceCompletionHandler_Impl, IAudioCaptureClient, IAudioClient,
    IAudioRenderClient, IAudioSessionControl2, IAudioSessionManager2, IMMDevice,
    IMMDeviceEnumerator, MMDeviceEnumerator, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
    VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, WAVEFORMATEX, eCommunications, eConsole, eMultimedia,
    eRender,
};
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0_0, PropVariantClear, PropVariantToStringAlloc,
};
use windows::Win32::System::Com::{
    BLOB, CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoTaskMemFree, IAgileObject,
    IAgileObject_Impl, STGM_READ,
};
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW,
    GetCurrentProcessId, GetCurrentThread, GetProcessTimes, OpenProcess,
    PROCESS_QUERY_LIMITED_INFORMATION, SetEvent, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL,
    WaitForSingleObject,
};
use windows::Win32::System::Variant::VT_BLOB;
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::core::{HRESULT, Interface, Ref, Result, implement, w};

use crate::com::ComApartment;
use crate::processes::list_processes;

const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: usize = 2;

const fn frames_for_ms(ms: u32) -> usize {
    (SAMPLE_RATE * ms / 1000) as usize
}

/// Audio kept queued in the carrier endpoint (50 ms): the audio thread may be
/// held off this long before the share would hear a gap.
const RENDER_TARGET_FRAMES: u32 = (SAMPLE_RATE * 50) / 1000;
/// Queue level each source is steered toward (40 ms); a source starts playing
/// once this much is queued.
const SOURCE_TARGET_FRAMES: usize = frames_for_ms(40);
/// A source queue past this (after a long stall) is cut back to the target.
const SOURCE_MAX_FRAMES: usize = frames_for_ms(250);
/// Largest resampling speed change used to follow clock drift (0.3 %).
const MAX_DRIFT_CORRECTION: f64 = 0.003;
/// How quickly the measured queue level follows the real one, per mix call.
const LEVEL_SMOOTHING: f64 = 0.02;
/// Fade length when a source starts, runs dry or is cut (5 ms).
const FADE_FRAMES: usize = frames_for_ms(5);
/// Peak limiter ceiling and release (about 200 ms back to unity).
const LIMIT_CEILING: f32 = 0.95;
const LIMIT_RELEASE: f32 = 0.999_9;
/// The audio thread wakes on buffer events; this is the fallback interval.
const WAKE_TIMEOUT_MS: u32 = 20;
const SOURCE_REFRESH: Duration = Duration::from_secs(1);
const FAILED_SOURCE_RETRY: Duration = Duration::from_secs(2);
const ACTIVATION_TIMEOUT_MS: u32 = 3000;
/// Longest the control thread waits for a new capture's first audio.
const WARM_UP_LIMIT: Duration = Duration::from_secs(3);
/// 100 ns units: 200 ms shared-mode buffers.
const BUFFER_DURATION: i64 = 2_000_000;

/// Processes whose audio Discord's share must never contain: Discord's own
/// voice output would echo back to the call.
const ALWAYS_EXCLUDED: &[&str] = &[
    "discord",
    "discordptb",
    "discordcanary",
    "discorddevelopment",
    "audiodg",
    // Another NoiseToggle (a second router) would feed back into this one.
    "noisetoggle",
];

/// Wave Link's processes. Their output is the re-played duplicate of every
/// application routed through Wave Link; the applications themselves are
/// still captured directly.
const WAVE_LINK_PROCESSES: &[&str] = &["elgato.wavelink", "wavelinkseservice"];

/// What the router leaves out besides Discord. Shared with the owner so a
/// settings change applies on the next one-second source refresh.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Exclusions {
    pub wave_link: bool,
    /// Process names without ".exe", matched case-insensitively.
    pub apps: Vec<String>,
}

impl Exclusions {
    fn names(&self) -> HashSet<String> {
        let mut names: HashSet<String> = ALWAYS_EXCLUDED.iter().map(|n| n.to_string()).collect();
        if self.wave_link {
            names.extend(WAVE_LINK_PROCESSES.iter().map(|n| n.to_string()));
        }
        names.extend(self.apps.iter().map(|n| n.trim().to_ascii_lowercase()));
        names
    }
}

type SharedLog = Arc<Mutex<Box<dyn Fn(&str) + Send>>>;

fn write_log(log: &SharedLog, message: &str) {
    if let Ok(log) = log.lock() {
        log(message);
    }
}

/// Handle to a running router. Dropping it stops the router.
pub struct StreamAudioRouter {
    stop: Arc<AtomicBool>,
    audio: Option<JoinHandle<()>>,
    control: Option<JoinHandle<()>>,
}

impl StreamAudioRouter {
    /// Starts the router. `log` receives one-line status messages (carrier
    /// choice, captured applications, failures). Returns an error if no
    /// silent carrier endpoint or render stream could be opened.
    pub fn start(
        exclusions: Arc<Mutex<Exclusions>>,
        log: impl Fn(&str) + Send + 'static,
    ) -> std::io::Result<Self> {
        let log: SharedLog = Arc::new(Mutex::new(Box::new(log)));
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = channel::<std::result::Result<(), String>>();
        let (command_tx, command_rx) = channel::<Command>();
        let (closed_tx, closed_rx) = channel::<u32>();

        let audio_stop = Arc::clone(&stop);
        let audio_log = Arc::clone(&log);
        let audio = std::thread::Builder::new()
            .name("stream-audio-router".into())
            .spawn(move || {
                let _com = match ComApartment::initialize(COINIT_MULTITHREADED) {
                    Ok(com) => com,
                    Err(error) => {
                        let _ = ready_tx.send(Err(format!("COM initialization failed: {error}")));
                        return;
                    }
                };
                let mut mixer = match Mixer::open(&audio_log) {
                    Ok(mixer) => mixer,
                    Err(error) => {
                        let _ = ready_tx.send(Err(error));
                        return;
                    }
                };
                let _ = ready_tx.send(Ok(()));
                mixer.run(&audio_stop, &command_rx, &closed_tx, &audio_log);
                mixer.close();
            })?;

        match ready_rx.recv() {
            Ok(Ok(())) => {}
            Ok(Err(message)) => {
                let _ = audio.join();
                return Err(std::io::Error::other(message));
            }
            Err(_) => {
                let _ = audio.join();
                return Err(std::io::Error::other("stream audio router thread exited"));
            }
        }

        let control_stop = Arc::clone(&stop);
        let control = std::thread::Builder::new()
            .name("stream-audio-sources".into())
            .spawn(move || control(exclusions, &control_stop, command_tx, closed_rx, log));
        let control = match control {
            Ok(control) => control,
            Err(error) => {
                stop.store(true, Ordering::SeqCst);
                let _ = audio.join();
                return Err(error);
            }
        };

        Ok(Self {
            stop,
            audio: Some(audio),
            control: Some(control),
        })
    }

    /// Stops the router and waits for it to restore the carrier endpoint.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(control) = self.control.take() {
            let _ = control.join();
        }
        if let Some(audio) = self.audio.take() {
            let _ = audio.join();
        }
    }
}

impl Drop for StreamAudioRouter {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn mix_format() -> WAVEFORMATEX {
    WAVEFORMATEX {
        wFormatTag: 3, // WAVE_FORMAT_IEEE_FLOAT
        nChannels: CHANNELS as u16,
        nSamplesPerSec: SAMPLE_RATE,
        nAvgBytesPerSec: SAMPLE_RATE * (CHANNELS as u32) * 4,
        nBlockAlign: (CHANNELS as u16) * 4,
        wBitsPerSample: 32,
        cbSize: 0,
    }
}

/// Messages from the control thread to the audio thread.
enum Command {
    /// A newly opened capture.
    Add(u32, Source),
    /// The captures that should exist; every other one is closed.
    Keep(HashSet<u32>),
}

/// One application's capture: a process-loopback stream plus the queue and
/// drift-following resampler that feed it into the mix.
struct Source {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    stream: SourceStream,
}

// The capture interfaces are created in the multithreaded apartment, where
// they may be used from any of its threads; a source is used by one thread at
// a time (opened on the control thread, then owned by the audio thread).
unsafe impl Send for Source {}

impl Source {
    fn open(pid: u32) -> Result<Self> {
        let client = activate_process_loopback(pid)?;
        let format = mix_format();
        unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK
                    | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                    | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                BUFFER_DURATION,
                0,
                &format,
                None,
            )?;
            let capture: IAudioCaptureClient = client.GetService()?;
            client.Start()?;
            let mut source = Self {
                client,
                capture,
                stream: SourceStream::default(),
            };
            source.warm_up()?;
            Ok(source)
        }
    }

    /// Waits (on the control thread) until the new capture delivers audio or
    /// WARM_UP_LIMIT passes. The first calls into a fresh capture can wait
    /// for Windows to finish starting it, which on a loaded system takes
    /// seconds; that wait must never happen on the audio thread.
    fn warm_up(&mut self) -> Result<()> {
        let started = Instant::now();
        while started.elapsed() < WARM_UP_LIMIT {
            self.drain()?;
            if self.stream.frames() > 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }

    fn drain(&mut self) -> Result<()> {
        unsafe {
            loop {
                if self.capture.GetNextPacketSize()? == 0 {
                    break;
                }
                let mut data = std::ptr::null_mut();
                let mut frames = 0u32;
                let mut flags = 0u32;
                self.capture
                    .GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                let samples = frames as usize * CHANNELS;
                if flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data.is_null() {
                    self.stream.push_silence(samples);
                } else {
                    self.stream
                        .push(std::slice::from_raw_parts(data as *const f32, samples));
                }
                self.capture.ReleaseBuffer(frames)?;
            }
        }
        self.stream.settle();
        Ok(())
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

/// Queue and resampler of one source, independent of WASAPI so it can be
/// tested on its own. Samples are interleaved stereo.
#[derive(Default)]
struct SourceStream {
    queue: VecDeque<f32>,
    playing: bool,
    /// Fractional read position, in frames, from the queue's front.
    position: f64,
    /// Smoothed queue level in frames.
    level: f64,
    /// Fade-in gain, 0..=1.
    gain: f32,
}

impl SourceStream {
    fn frames(&self) -> usize {
        self.queue.len() / CHANNELS
    }

    fn push(&mut self, samples: &[f32]) {
        self.queue.extend(samples.iter().copied());
    }

    fn push_silence(&mut self, samples: usize) {
        self.queue.extend(std::iter::repeat_n(0.0, samples));
    }

    /// Starts playback once the target is queued, and cuts a queue that grew
    /// past the maximum (fading back in) so latency cannot build up.
    fn settle(&mut self) {
        if self.frames() > SOURCE_MAX_FRAMES {
            let excess = self.frames() - SOURCE_TARGET_FRAMES;
            self.queue.drain(..excess * CHANNELS);
            self.position = 0.0;
            self.level = SOURCE_TARGET_FRAMES as f64;
            self.gain = 0.0;
        }
        if !self.playing && self.frames() >= SOURCE_TARGET_FRAMES {
            self.playing = true;
            self.position = 0.0;
            self.level = self.frames() as f64;
            self.gain = 0.0;
        }
    }

    /// Adds this source's next `out.len() / CHANNELS` frames into `out`,
    /// resampled so the queue stays near its target. A source that runs dry
    /// fades out and waits for its target again.
    fn mix_into(&mut self, out: &mut [f32]) {
        if !self.playing {
            return;
        }
        let wanted = out.len() / CHANNELS;
        let available = self.frames() as f64;
        self.level += (available - self.level) * LEVEL_SMOOTHING;
        let error = ((self.level - SOURCE_TARGET_FRAMES as f64) / SOURCE_TARGET_FRAMES as f64)
            .clamp(-1.0, 1.0);
        let step = 1.0 + MAX_DRIFT_CORRECTION * error;

        // Interpolation reads one frame past the position.
        let readable = (available - 1.0 - self.position).max(0.0);
        let (produce, running_dry) = if step * wanted as f64 <= readable {
            (wanted, false)
        } else {
            (((readable / step).floor() as usize).min(wanted), true)
        };
        let fade_out = FADE_FRAMES.min(produce).max(1);
        let fade_in_step = 1.0 / FADE_FRAMES as f32;

        for frame in 0..produce {
            let index = self.position as usize;
            let fraction = (self.position - index as f64) as f32;
            self.gain = (self.gain + fade_in_step).min(1.0);
            let mut gain = self.gain;
            if running_dry {
                gain *= ((produce - frame) as f32 / fade_out as f32).min(1.0);
            }
            for channel in 0..CHANNELS {
                let a = self.queue[index * CHANNELS + channel];
                let b = self.queue[(index + 1) * CHANNELS + channel];
                out[frame * CHANNELS + channel] += (a + (b - a) * fraction) * gain;
            }
            self.position += step;
        }

        let consumed = (self.position as usize).min(self.frames());
        self.queue.drain(..consumed * CHANNELS);
        self.position -= consumed as f64;
        if running_dry {
            self.playing = false;
            self.gain = 0.0;
        }
    }
}

/// Peak limiter: instant attack, smooth release, so loud applications that
/// add up past full scale are turned down instead of clipped.
struct Limiter {
    envelope: f32,
}

impl Limiter {
    fn new() -> Self {
        Self {
            envelope: LIMIT_CEILING,
        }
    }

    fn process(&mut self, mix: &mut [f32]) {
        for frame in mix.as_chunks_mut::<CHANNELS>().0 {
            let peak = frame
                .iter()
                .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
            self.envelope = peak.max(self.envelope * LIMIT_RELEASE).max(LIMIT_CEILING);
            let gain = LIMIT_CEILING / self.envelope;
            for sample in frame {
                *sample = (*sample * gain).clamp(-1.0, 1.0);
            }
        }
    }
}

struct Sink {
    client: IAudioClient,
    render: IAudioRenderClient,
    buffer_frames: u32,
    event: HANDLE,
    volume: IAudioEndpointVolume,
    was_muted: bool,
}

/// Joins the MMCSS "Pro Audio" task for the life of the value, so the audio
/// thread keeps running on time while a game loads every core.
struct ProAudioTask(Option<HANDLE>);

impl ProAudioTask {
    fn join() -> Self {
        let mut index = 0u32;
        match unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut index) } {
            Ok(handle) => Self(Some(handle)),
            Err(_) => {
                unsafe {
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
                }
                Self(None)
            }
        }
    }
}

impl Drop for ProAudioTask {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            unsafe {
                let _ = AvRevertMmThreadCharacteristics(handle);
            }
        }
    }
}

/// The audio thread's state: the carrier endpoint and the open captures.
struct Mixer {
    sink: Sink,
    sources: HashMap<u32, Source>,
    limiter: Limiter,
}

impl Mixer {
    fn open(log: &SharedLog) -> std::result::Result<Self, String> {
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
                .map_err(|error| format!("audio device enumerator unavailable: {error}"))?;
        let (device, name) = choose_sink(&enumerator)
            .map_err(|error| format!("could not list output devices: {error}"))?
            .ok_or_else(|| {
                "no spare output device is available to carry the stream audio silently".to_string()
            })?;
        let sink = open_sink(&device).map_err(|error| format!("could not open {name}: {error}"))?;
        write_log(
            log,
            &format!("Stream audio router started; muted carrier output: {name}."),
        );
        Ok(Self {
            sink,
            sources: HashMap::new(),
            limiter: Limiter::new(),
        })
    }

    fn run(
        &mut self,
        stop: &AtomicBool,
        commands: &Receiver<Command>,
        closed: &Sender<u32>,
        log: &SharedLog,
    ) {
        let _task = ProAudioTask::join();
        let mut mix = Vec::<f32>::new();
        while !stop.load(Ordering::SeqCst) {
            unsafe {
                WaitForSingleObject(self.sink.event, WAKE_TIMEOUT_MS);
            }
            while let Ok(command) = commands.try_recv() {
                match command {
                    Command::Add(pid, source) => {
                        self.sources.insert(pid, source);
                    }
                    Command::Keep(pids) => self.sources.retain(|pid, _| pids.contains(pid)),
                }
            }
            self.sources.retain(|pid, source| {
                let alive = source.drain().is_ok();
                if !alive {
                    let _ = closed.send(*pid);
                }
                alive
            });
            if let Err(error) = self.render(&mut mix) {
                write_log(
                    log,
                    &format!("Stream audio router stopped: output failed ({error})."),
                );
                return;
            }
        }
    }

    fn render(&mut self, mix: &mut Vec<f32>) -> Result<()> {
        unsafe {
            let padding = self.sink.client.GetCurrentPadding()?;
            let target = RENDER_TARGET_FRAMES.min(self.sink.buffer_frames);
            if padding >= target {
                return Ok(());
            }
            let frames = target - padding;
            let samples = frames as usize * CHANNELS;
            mix.clear();
            mix.resize(samples, 0.0);
            for source in self.sources.values_mut() {
                source.stream.mix_into(mix);
            }
            self.limiter.process(mix);
            let buffer = self.sink.render.GetBuffer(frames)? as *mut f32;
            std::slice::from_raw_parts_mut(buffer, samples).copy_from_slice(mix);
            self.sink.render.ReleaseBuffer(frames, 0)?;
        }
        Ok(())
    }

    fn close(&mut self) {
        self.sources.clear();
        unsafe {
            let _ = self.sink.client.Stop();
            let _ = self
                .sink
                .volume
                .SetMute(self.sink.was_muted, std::ptr::null());
            let _ = CloseHandle(self.sink.event);
        }
    }
}

/// The control thread: once a second, works out which applications to capture,
/// opens new captures and tells the audio thread which ones to keep.
fn control(
    exclusions: Arc<Mutex<Exclusions>>,
    stop: &AtomicBool,
    commands: Sender<Command>,
    closed: Receiver<u32>,
    log: SharedLog,
) {
    let Ok(_com) = ComApartment::initialize(COINIT_MULTITHREADED) else {
        write_log(
            &log,
            "Stream audio router: application capture unavailable.",
        );
        return;
    };
    let Ok(enumerator) = (unsafe {
        CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
    }) else {
        write_log(
            &log,
            "Stream audio router: application capture unavailable.",
        );
        return;
    };
    let own_pid = unsafe { GetCurrentProcessId() };
    let mut open: HashSet<u32> = HashSet::new();
    let mut failed: HashMap<u32, Instant> = HashMap::new();

    while !stop.load(Ordering::SeqCst) {
        while let Ok(pid) = closed.try_recv() {
            open.remove(&pid);
        }
        let names = exclusions
            .lock()
            .map(|exclusions| exclusions.names())
            .unwrap_or_default();
        if let Ok(Targets { keep, add }) = capture_targets(&enumerator, own_pid, &names, &open) {
            open = keep;
            failed.retain(|pid, at| add.contains_key(pid) && at.elapsed() < FAILED_SOURCE_RETRY);
            if commands.send(Command::Keep(open.clone())).is_err() {
                return;
            }
            for (pid, name) in add {
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                if failed.contains_key(&pid) {
                    continue;
                }
                match Source::open(pid) {
                    Ok(source) => {
                        if commands.send(Command::Add(pid, source)).is_err() {
                            return;
                        }
                        open.insert(pid);
                        write_log(
                            &log,
                            &format!("Stream audio router: capturing {name} ({pid})."),
                        );
                    }
                    Err(error) => {
                        if failed.insert(pid, Instant::now()).is_none() {
                            write_log(
                                &log,
                                &format!(
                                    "Stream audio router: {name} ({pid}) not captured yet ({error})."
                                ),
                            );
                        }
                    }
                }
            }
        }

        let next = Instant::now() + SOURCE_REFRESH;
        while Instant::now() < next && !stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Result of one scan.
#[derive(Debug, PartialEq, Eq)]
struct Targets {
    /// Open captures to keep.
    keep: HashSet<u32>,
    /// Captures to open, with the process name.
    add: HashMap<u32, String>,
}

/// One scan: which captures to keep and which to open.
///
/// Candidates are owners of audio sessions on any active render endpoint,
/// minus excluded processes, anything inside their trees, and ancestors of
/// excluded processes (Explorer, for example, when it launched Discord). An
/// open capture is kept while its process may still be captured, even when a
/// scan misses its session, so a busy system cannot cut it. Each tree is
/// captured once, at its top-most open or candidate process: an include-tree
/// capture already contains the descendants.
fn capture_targets(
    enumerator: &IMMDeviceEnumerator,
    own_pid: u32,
    names: &HashSet<String>,
    open: &HashSet<u32>,
) -> Result<Targets> {
    let session_pids = session_process_ids(enumerator)?;
    let processes = list_processes().map_err(|_| windows::core::Error::from_win32())?;
    let started: HashMap<u32, u64> = processes
        .iter()
        .filter_map(|p| process_start_time(p.pid).map(|time| (p.pid, time)))
        .collect();
    // Windows reuses process ids: a parent id whose process started after the
    // child belongs to an unrelated process and is not the child's parent.
    let processes: Vec<(u32, u32, String)> = processes
        .into_iter()
        .map(|p| {
            let parent = match (started.get(&p.parent_pid), started.get(&p.pid)) {
                (Some(parent), Some(child)) if parent > child => 0,
                _ => p.parent_pid,
            };
            (p.pid, parent, p.name)
        })
        .collect();
    Ok(plan_targets(
        &processes,
        &session_pids,
        own_pid,
        names,
        open,
    ))
}

/// When a process started (FILETIME ticks), if it can be queried.
fn process_start_time(pid: u32) -> Option<u64> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut created = FILETIME::default();
        let mut exited = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        let result = GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user);
        let _ = CloseHandle(handle);
        result.ok()?;
        Some((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
    }
}

/// The process-tree part of [`capture_targets`]: `processes` holds
/// (pid, parent pid, name) for every running process.
fn plan_targets(
    processes: &[(u32, u32, String)],
    session_pids: &HashSet<u32>,
    own_pid: u32,
    names: &HashSet<String>,
    open: &HashSet<u32>,
) -> Targets {
    let parent: HashMap<u32, u32> = processes.iter().map(|(pid, up, _)| (*pid, *up)).collect();
    let alive: HashSet<u32> = processes.iter().map(|(pid, _, _)| *pid).collect();
    let excluded: HashSet<u32> = processes
        .iter()
        .filter(|(pid, _, name)| *pid == own_pid || names.contains(&name.to_ascii_lowercase()))
        .map(|(pid, _, _)| *pid)
        .collect();

    let ancestors = |pid: u32| {
        let mut chain = Vec::new();
        let mut current = pid;
        for _ in 0..64 {
            match parent.get(&current) {
                Some(&up) if up != 0 && up != current && alive.contains(&up) => {
                    chain.push(up);
                    current = up;
                }
                _ => break,
            }
        }
        chain
    };
    let unsafe_roots: HashSet<u32> = excluded.iter().flat_map(|&pid| ancestors(pid)).collect();
    let capturable = |pid: u32| {
        alive.contains(&pid)
            && !excluded.contains(&pid)
            && !unsafe_roots.contains(&pid)
            && !ancestors(pid).iter().any(|up| excluded.contains(up))
    };

    let roots: HashSet<u32> = open
        .iter()
        .chain(session_pids.iter())
        .copied()
        .filter(|&pid| capturable(pid))
        .collect();
    let top: HashSet<u32> = roots
        .iter()
        .copied()
        .filter(|&pid| !ancestors(pid).iter().any(|up| roots.contains(up)))
        .collect();

    let name_of: HashMap<u32, &str> = processes
        .iter()
        .map(|(pid, _, name)| (*pid, name.as_str()))
        .collect();
    Targets {
        keep: top
            .iter()
            .copied()
            .filter(|pid| open.contains(pid))
            .collect(),
        add: top
            .iter()
            .copied()
            .filter(|pid| !open.contains(pid))
            .map(|pid| (pid, name_of.get(&pid).copied().unwrap_or("?").to_owned()))
            .collect(),
    }
}

fn session_process_ids(enumerator: &IMMDeviceEnumerator) -> Result<HashSet<u32>> {
    let mut pids = HashSet::new();
    unsafe {
        let collection = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for index in 0..collection.GetCount()? {
            let Ok(device) = collection.Item(index) else {
                continue;
            };
            let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
                continue;
            };
            let Ok(sessions) = manager.GetSessionEnumerator() else {
                continue;
            };
            for session_index in 0..sessions.GetCount().unwrap_or(0) {
                let Ok(control) = sessions.GetSession(session_index) else {
                    continue;
                };
                let Ok(control2) = control.cast::<IAudioSessionControl2>() else {
                    continue;
                };
                if let Ok(pid) = control2.GetProcessId()
                    && pid != 0
                {
                    pids.insert(pid);
                }
            }
        }
    }
    Ok(pids)
}

fn device_id(device: &IMMDevice) -> Option<String> {
    unsafe {
        let id = device.GetId().ok()?;
        let text = String::from_utf16_lossy(id.as_wide());
        CoTaskMemFree(Some(id.0 as *const _));
        Some(text)
    }
}

fn friendly_name(device: &IMMDevice) -> Option<String> {
    unsafe {
        let store: IPropertyStore = device.OpenPropertyStore(STGM_READ).ok()?;
        let mut value = store.GetValue(&PKEY_Device_FriendlyName).ok()?;
        let name = PropVariantToStringAlloc(&value).ok().map(|wide| {
            let name = String::from_utf16_lossy(wide.as_wide());
            CoTaskMemFree(Some(wide.0 as *const _));
            name
        });
        let _ = PropVariantClear(&mut value);
        name
    }
}

/// Whether any process other than this one has an active stream on `device`.
fn device_in_use(device: &IMMDevice, own_pid: u32) -> bool {
    unsafe {
        let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
            return true;
        };
        let Ok(sessions) = manager.GetSessionEnumerator() else {
            return true;
        };
        for index in 0..sessions.GetCount().unwrap_or(0) {
            let Ok(control) = sessions.GetSession(index) else {
                continue;
            };
            let active = control
                .GetState()
                .map(|state| state.0 == 1)
                .unwrap_or(false);
            let pid = control
                .cast::<IAudioSessionControl2>()
                .and_then(|c| c.GetProcessId())
                .unwrap_or(0);
            if active && pid != own_pid {
                return true;
            }
        }
        false
    }
}

/// Picks the render endpoint that carries the mix: never a default device,
/// never a Wave Link channel, never a device another program is playing to.
/// Digital (S/PDIF) outputs are preferred because they rarely have speakers.
fn choose_sink(enumerator: &IMMDeviceEnumerator) -> Result<Option<(IMMDevice, String)>> {
    let own_pid = unsafe { GetCurrentProcessId() };
    let defaults: HashSet<String> = [eConsole, eMultimedia, eCommunications]
        .into_iter()
        .filter_map(|role| unsafe { enumerator.GetDefaultAudioEndpoint(eRender, role) }.ok())
        .filter_map(|device| device_id(&device))
        .collect();

    let mut ranked = Vec::new();
    unsafe {
        let collection = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for index in 0..collection.GetCount()? {
            let device = collection.Item(index)?;
            let (Some(id), Some(name)) = (device_id(&device), friendly_name(&device)) else {
                continue;
            };
            let lower = name.to_ascii_lowercase();
            if defaults.contains(&id)
                || lower.contains("elgato virtual audio")
                || lower.contains("wave link")
                || device_in_use(&device, own_pid)
            {
                continue;
            }
            let rank = if lower.contains("digital output")
                || lower.contains("spdif")
                || lower.contains("s/pdif")
                || lower.contains("optical")
            {
                0
            } else if lower.contains("hdmi")
                || lower.contains("displayport")
                || lower.contains("nvidia high definition")
                || lower.contains("amd high definition")
            {
                1
            } else {
                2
            };
            ranked.push((rank, device, name));
        }
    }
    ranked.sort_by_key(|(rank, _, _)| *rank);
    Ok(ranked
        .into_iter()
        .next()
        .map(|(_, device, name)| (device, name)))
}

fn open_sink(device: &IMMDevice) -> Result<Sink> {
    unsafe {
        let volume: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None)?;
        let was_muted = volume.GetMute()?.as_bool();
        volume.SetMute(true, std::ptr::null())?;
        let opened = (|| -> Result<Sink> {
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            let format = mix_format();
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                    | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                    | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                BUFFER_DURATION,
                0,
                &format,
                None,
            )?;
            let event = CreateEventW(None, false, false, None)?;
            if let Err(error) = client.SetEventHandle(event) {
                let _ = CloseHandle(event);
                return Err(error);
            }
            let render: IAudioRenderClient = client.GetService()?;
            let buffer_frames = client.GetBufferSize()?;
            client.Start()?;
            Ok(Sink {
                client,
                render,
                buffer_frames,
                event,
                volume: volume.clone(),
                was_muted,
            })
        })();
        if opened.is_err() {
            let _ = volume.SetMute(was_muted, std::ptr::null());
        }
        opened
    }
}

#[implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
struct ActivationDone(HANDLE);

impl IAgileObject_Impl for ActivationDone_Impl {}

impl IActivateAudioInterfaceCompletionHandler_Impl for ActivationDone_Impl {
    fn ActivateCompleted(
        &self,
        _operation: Ref<IActivateAudioInterfaceAsyncOperation>,
    ) -> Result<()> {
        unsafe { SetEvent(self.0) }
    }
}

fn activate_process_loopback(pid: u32) -> Result<IAudioClient> {
    unsafe {
        let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                    TargetProcessId: pid,
                    ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
                },
            },
        };
        // The PROPVARIANT only borrows `params`; it is never cleared, because
        // PropVariantClear would free the stack blob.
        let mut variant = PROPVARIANT::default();
        let raw = &mut variant as *mut PROPVARIANT as *mut PROPVARIANT_0_0;
        (*raw).vt = VT_BLOB;
        (*raw).Anonymous.blob = BLOB {
            cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
            pBlobData: &mut params as *mut _ as *mut u8,
        };

        let event = CreateEventW(None, false, false, None)?;
        let result = (|| -> Result<IAudioClient> {
            let handler: IActivateAudioInterfaceCompletionHandler = ActivationDone(event).into();
            let operation = ActivateAudioInterfaceAsync(
                VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
                &IAudioClient::IID,
                Some(&variant),
                &handler,
            )?;
            if WaitForSingleObject(event, ACTIVATION_TIMEOUT_MS) != WAIT_OBJECT_0 {
                return Err(windows::core::Error::from(HRESULT(0x8000_000Au32 as i32)));
            }
            let mut activation = HRESULT(0);
            let mut interface = None;
            operation.GetActivateResult(&mut activation, &mut interface)?;
            activation.ok()?;
            interface
                .ok_or_else(|| windows::core::Error::from(HRESULT(0x8000_4003u32 as i32)))?
                .cast()
        })();
        std::mem::forget(variant);
        let _ = CloseHandle(event);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn procs(list: &[(u32, u32, &str)]) -> Vec<(u32, u32, String)> {
        list.iter()
            .map(|(pid, up, name)| (*pid, *up, name.to_string()))
            .collect()
    }

    fn set(pids: &[u32]) -> HashSet<u32> {
        pids.iter().copied().collect()
    }

    fn names(extra: &[&str]) -> HashSet<String> {
        Exclusions {
            wave_link: true,
            apps: extra.iter().map(|n| n.to_string()).collect(),
        }
        .names()
    }

    // explorer(1) -> discord(2), brave(3) -> brave child(4), game(5); wave link(6)
    fn system() -> Vec<(u32, u32, String)> {
        procs(&[
            (1, 0, "explorer"),
            (2, 1, "Discord"),
            (3, 1, "brave"),
            (4, 3, "brave"),
            (5, 1, "game"),
            (6, 1, "Elgato.WaveLink"),
            (9, 1, "noisetoggle"),
        ])
    }

    #[test]
    fn captures_apps_but_not_discord_wave_link_or_explorer() {
        let plan = plan_targets(&system(), &set(&[1, 2, 4, 5, 6]), 9, &names(&[]), &set(&[]));
        assert_eq!(
            plan.add.keys().copied().collect::<HashSet<_>>(),
            set(&[4, 5])
        );
        assert!(plan.keep.is_empty());
    }

    #[test]
    fn keeps_open_capture_when_a_scan_misses_its_session() {
        let plan = plan_targets(&system(), &set(&[]), 9, &names(&[]), &set(&[4, 5]));
        assert_eq!(plan.keep, set(&[4, 5]));
        assert!(plan.add.is_empty());
    }

    #[test]
    fn parent_joining_replaces_child_capture_without_doubling() {
        // brave(3) starts a session while its child (4) is already captured.
        let plan = plan_targets(&system(), &set(&[3, 4]), 9, &names(&[]), &set(&[4]));
        assert!(plan.keep.is_empty());
        assert_eq!(plan.add.keys().copied().collect::<HashSet<_>>(), set(&[3]));
    }

    #[test]
    fn excluding_an_app_or_its_exit_closes_its_capture() {
        let plan = plan_targets(&system(), &set(&[5]), 9, &names(&["game"]), &set(&[5]));
        assert!(plan.keep.is_empty() && plan.add.is_empty());
        let gone = procs(&[(1, 0, "explorer"), (2, 1, "discord")]);
        let plan = plan_targets(&gone, &set(&[]), 9, &names(&[]), &set(&[5]));
        assert!(plan.keep.is_empty());
    }

    #[test]
    fn wave_link_is_captured_only_when_not_excluded() {
        let keep_wave_link = Exclusions::default().names();
        let plan = plan_targets(&system(), &set(&[6]), 9, &keep_wave_link, &set(&[]));
        assert_eq!(plan.add.keys().copied().collect::<HashSet<_>>(), set(&[6]));
    }

    fn sine(start: usize, frames: usize) -> Vec<f32> {
        (start..start + frames)
            .flat_map(|n| {
                let v = ((n as f64 * 0.05) % std::f64::consts::TAU).sin() as f32 * 0.5;
                [v, v]
            })
            .collect()
    }

    fn max_step(samples: &[f32]) -> f32 {
        samples
            .as_chunks::<CHANNELS>()
            .0
            .iter()
            .map(|frame| frame[0])
            .collect::<Vec<_>>()
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f32::max)
    }

    /// Feeds `in_per_block` frames per 10 ms block while the mixer takes 480:
    /// a source clock running fast or slow against the carrier.
    fn run_drift(in_per_block: usize, blocks: usize) -> (SourceStream, Vec<f32>) {
        let mut stream = SourceStream::default();
        let mut written = 0;
        let mut output = Vec::new();
        for _ in 0..blocks {
            stream.push(&sine(written, in_per_block));
            written += in_per_block;
            stream.settle();
            let mut block = vec![0.0; 480 * CHANNELS];
            stream.mix_into(&mut block);
            output.extend(block);
        }
        (stream, output)
    }

    #[test]
    fn follows_clock_drift_without_gaps() {
        // Sources 0.2 % fast and 0.2 % slow against the carrier (far more
        // than real clock drift) for 100 s.
        for in_per_block in [481usize, 479] {
            let (stream, output) = run_drift(in_per_block, 10_000);
            assert!(stream.playing, "source stopped for {in_per_block}");
            // Measured right after a 480-frame read.
            let queued = stream.frames() + 480;
            assert!(
                (SOURCE_TARGET_FRAMES / 4..SOURCE_MAX_FRAMES).contains(&queued),
                "queue drifted to {queued} frames for {in_per_block}"
            );
            // After start-up, the output is one continuous sine.
            let settled = &output[48_000 * CHANNELS..];
            assert!(max_step(settled) < 0.03, "discontinuity for {in_per_block}");
        }
    }

    #[test]
    fn running_dry_fades_out_instead_of_cutting() {
        let mut stream = SourceStream::default();
        stream.push(&vec![0.5; SOURCE_TARGET_FRAMES * CHANNELS]);
        stream.settle();
        let mut first = vec![0.0; 480 * CHANNELS];
        stream.mix_into(&mut first);
        let mut block = vec![0.0; (SOURCE_TARGET_FRAMES) * CHANNELS];
        stream.mix_into(&mut block);
        assert!(!stream.playing);
        let produced: Vec<f32> = block.as_chunks::<2>().0.iter().map(|f| f[0]).collect();
        let last_nonzero = produced.iter().rposition(|v| *v != 0.0).unwrap();
        assert!(produced[last_nonzero] < 0.5 / FADE_FRAMES as f32 * 2.0);
        assert!(max_step(&block) < 0.5 / FADE_FRAMES as f32 * 2.0);
    }

    #[test]
    fn limiter_turns_down_loud_mix_without_clipping() {
        let mut limiter = Limiter::new();
        let mut mix: Vec<f32> = (0..9600)
            .flat_map(|n| {
                let v = (n as f32 * 0.05).sin() * 1.6;
                [v, v]
            })
            .collect();
        limiter.process(&mut mix);
        assert!(mix.iter().all(|v| v.abs() <= LIMIT_CEILING + 1e-6));
        let mut quiet = vec![0.3f32; 960];
        Limiter::new().process(&mut quiet);
        assert!(quiet.iter().all(|v| (*v - 0.3).abs() < 1e-6));
    }
}
