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

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
    AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
    AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
    ActivateAudioInterfaceAsync, DEVICE_STATE_ACTIVE, IActivateAudioInterfaceAsyncOperation,
    IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
    IAudioCaptureClient, IAudioClient, IAudioRenderClient, IAudioSessionControl2,
    IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
    WAVEFORMATEX, eCommunications, eConsole, eMultimedia, eRender,
};
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0_0, PropVariantClear, PropVariantToStringAlloc,
};
use windows::Win32::System::Com::{
    BLOB, CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoTaskMemFree, IAgileObject,
    IAgileObject_Impl, STGM_READ,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcessId, SetEvent, WaitForSingleObject,
};
use windows::Win32::System::Variant::VT_BLOB;
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::core::{HRESULT, Interface, Ref, Result, implement};

use crate::com::ComApartment;
use crate::processes::list_processes;

const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: usize = 2;
/// Render-side queue the mixer keeps filled (40 ms): two 10 ms ticks of slack.
const RENDER_TARGET_FRAMES: u32 = SAMPLE_RATE * 40 / 1000;
/// A source joins the mix once this much audio is queued (15 ms).
const PRIME_FRAMES: usize = (SAMPLE_RATE as usize) * 15 / 1000;
/// Queued audio beyond this (150 ms) is dropped so latency cannot grow.
const MAX_QUEUED_FRAMES: usize = (SAMPLE_RATE as usize) * 150 / 1000;
const TICK: Duration = Duration::from_millis(10);
const SOURCE_REFRESH: Duration = Duration::from_secs(1);
const FAILED_SOURCE_RETRY: Duration = Duration::from_secs(10);
const ACTIVATION_TIMEOUT_MS: u32 = 3000;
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

/// Handle to a running router. Dropping it stops the router.
pub struct StreamAudioRouter {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl StreamAudioRouter {
    /// Starts the router on its own thread. `log` receives one-line status
    /// messages (sink choice, failures). Returns an error if no silent sink
    /// endpoint or render stream could be opened.
    pub fn start(
        exclusions: Arc<Mutex<Exclusions>>,
        log: impl Fn(&str) + Send + 'static,
    ) -> std::io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<std::result::Result<(), String>>();
        let thread_stop = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("stream-audio-router".into())
            .spawn(move || {
                let _com = match ComApartment::initialize(COINIT_MULTITHREADED) {
                    Ok(com) => com,
                    Err(error) => {
                        let _ = ready_tx.send(Err(format!("COM initialization failed: {error}")));
                        return;
                    }
                };
                let mut router = match Router::open(exclusions, &log) {
                    Ok(router) => router,
                    Err(error) => {
                        let _ = ready_tx.send(Err(error));
                        return;
                    }
                };
                let _ = ready_tx.send(Ok(()));
                router.run(&thread_stop, &log);
                router.close();
            })?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                stop,
                thread: Some(thread),
            }),
            Ok(Err(message)) => {
                let _ = thread.join();
                Err(std::io::Error::other(message))
            }
            Err(_) => {
                let _ = thread.join();
                Err(std::io::Error::other("stream audio router thread exited"))
            }
        }
    }

    /// Stops the router and waits for it to restore the sink endpoint.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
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

struct Source {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    queue: VecDeque<f32>,
    primed: bool,
}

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
            Ok(Self {
                client,
                capture,
                queue: VecDeque::new(),
                primed: false,
            })
        }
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
                    self.queue.extend(std::iter::repeat_n(0.0, samples));
                } else {
                    let slice = std::slice::from_raw_parts(data as *const f32, samples);
                    self.queue.extend(slice.iter().copied());
                }
                self.capture.ReleaseBuffer(frames)?;
            }
        }
        let max = MAX_QUEUED_FRAMES * CHANNELS;
        if self.queue.len() > max {
            let excess = self.queue.len() - max;
            self.queue.drain(..excess);
        }
        if !self.primed && self.queue.len() >= PRIME_FRAMES * CHANNELS {
            self.primed = true;
        }
        Ok(())
    }

    /// Adds up to `out.len()` samples into `out`. Unprimes on underrun so the
    /// source re-buffers instead of crackling.
    fn mix_into(&mut self, out: &mut [f32]) {
        if !self.primed {
            return;
        }
        let available = self.queue.len().min(out.len());
        for (slot, sample) in out.iter_mut().zip(self.queue.drain(..available)) {
            *slot += sample;
        }
        if available < out.len() {
            self.primed = false;
        }
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

struct Sink {
    client: IAudioClient,
    render: IAudioRenderClient,
    buffer_frames: u32,
    volume: IAudioEndpointVolume,
    was_muted: bool,
}

struct Router {
    own_pid: u32,
    exclusions: Arc<Mutex<Exclusions>>,
    sink: Sink,
    sources: HashMap<u32, Source>,
    failed: HashMap<u32, Instant>,
    enumerator: IMMDeviceEnumerator,
}

impl Router {
    fn open(
        exclusions: Arc<Mutex<Exclusions>>,
        log: &dyn Fn(&str),
    ) -> std::result::Result<Self, String> {
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
                .map_err(|error| format!("audio device enumerator unavailable: {error}"))?;
        let (device, name) = choose_sink(&enumerator)
            .map_err(|error| format!("could not list output devices: {error}"))?
            .ok_or_else(|| {
                "no spare output device is available to carry the stream audio silently".to_string()
            })?;
        let sink = open_sink(&device).map_err(|error| format!("could not open {name}: {error}"))?;
        log(&format!(
            "Stream audio router started; muted carrier output: {name}."
        ));
        Ok(Self {
            own_pid: unsafe { GetCurrentProcessId() },
            exclusions,
            sink,
            sources: HashMap::new(),
            failed: HashMap::new(),
            enumerator,
        })
    }

    fn run(&mut self, stop: &AtomicBool, log: &dyn Fn(&str)) {
        let mut last_refresh: Option<Instant> = None;
        let mut mix = Vec::<f32>::new();
        while !stop.load(Ordering::SeqCst) {
            if last_refresh.is_none_or(|at| at.elapsed() >= SOURCE_REFRESH) {
                self.refresh_sources(log);
                last_refresh = Some(Instant::now());
            }

            self.sources.retain(|_, source| source.drain().is_ok());

            if let Err(error) = self.render(&mut mix) {
                log(&format!(
                    "Stream audio router stopped: output failed ({error})."
                ));
                return;
            }
            std::thread::sleep(TICK);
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
                source.mix_into(mix);
            }
            let buffer = self.sink.render.GetBuffer(frames)? as *mut f32;
            let out = std::slice::from_raw_parts_mut(buffer, samples);
            for (slot, sample) in out.iter_mut().zip(mix.iter()) {
                *slot = sample.clamp(-1.0, 1.0);
            }
            self.sink.render.ReleaseBuffer(frames, 0)?;
        }
        Ok(())
    }

    fn refresh_sources(&mut self, log: &dyn Fn(&str)) {
        let wanted = match self.capture_targets() {
            Ok(wanted) => wanted,
            Err(_) => return,
        };
        self.sources.retain(|pid, _| wanted.contains_key(pid));
        self.failed
            .retain(|pid, at| wanted.contains_key(pid) && at.elapsed() < FAILED_SOURCE_RETRY);
        for (pid, name) in wanted {
            if self.sources.contains_key(&pid) || self.failed.contains_key(&pid) {
                continue;
            }
            match Source::open(pid) {
                Ok(source) => {
                    log(&format!("Stream audio router: capturing {name} ({pid})."));
                    self.sources.insert(pid, source);
                }
                Err(_) => {
                    self.failed.insert(pid, Instant::now());
                }
            }
        }
    }

    /// Process ids to capture: owners of audio sessions on any active render
    /// endpoint, minus excluded processes and anything inside their trees,
    /// reduced to the top-most process of each tree (an include-tree capture
    /// already contains the descendants).
    fn capture_targets(&self) -> Result<HashMap<u32, String>> {
        let session_pids = session_process_ids(&self.enumerator)?;
        let names = self
            .exclusions
            .lock()
            .map(|exclusions| exclusions.names())
            .unwrap_or_default();
        let processes = list_processes().map_err(|_| windows::core::Error::from_win32())?;
        let parent: HashMap<u32, u32> = processes.iter().map(|p| (p.pid, p.parent_pid)).collect();
        let excluded: HashSet<u32> = processes
            .iter()
            .filter(|p| p.pid == self.own_pid || names.contains(&p.name.to_ascii_lowercase()))
            .map(|p| p.pid)
            .collect();
        let alive: HashSet<u32> = processes.iter().map(|p| p.pid).collect();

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

        let candidates: HashSet<u32> = session_pids
            .into_iter()
            .filter(|pid| alive.contains(pid))
            .filter(|pid| !excluded.contains(pid))
            .filter(|&pid| !ancestors(pid).iter().any(|up| excluded.contains(up)))
            .collect();

        // A candidate whose tree holds an excluded process (for example
        // Explorer, the parent of a Discord launched from the Start menu) must
        // not be captured as a tree; its children are captured individually.
        let unsafe_roots: HashSet<u32> = excluded.iter().flat_map(|&pid| ancestors(pid)).collect();
        let safe: HashSet<u32> = candidates
            .iter()
            .copied()
            .filter(|pid| !unsafe_roots.contains(pid))
            .collect();

        let name_of: HashMap<u32, &str> =
            processes.iter().map(|p| (p.pid, p.name.as_str())).collect();
        Ok(safe
            .iter()
            .copied()
            .filter(|&pid| !ancestors(pid).iter().any(|up| safe.contains(up)))
            .map(|pid| (pid, name_of.get(&pid).copied().unwrap_or("?").to_owned()))
            .collect())
    }

    fn close(&mut self) {
        self.sources.clear();
        unsafe {
            let _ = self.sink.client.Stop();
            let _ = self
                .sink
                .volume
                .SetMute(self.sink.was_muted, std::ptr::null());
        }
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
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                BUFFER_DURATION,
                0,
                &format,
                None,
            )?;
            let render: IAudioRenderClient = client.GetService()?;
            let buffer_frames = client.GetBufferSize()?;
            client.Start()?;
            Ok(Sink {
                client,
                render,
                buffer_frames,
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
