//! WASAPI Wave Link activity thread.
//!
//! Port of upstream `NoiseToggle/WaveLinkActivityMonitor.cs` built from the
//! platform COM readers (`audio_devices`, `audio_sessions`) and the pure
//! `wave_activity_policy` engine. A dedicated MTA thread polls active render
//! endpoints every 100 ms, refreshes audio sessions every 250 ms and
//! re-discovers endpoints every 10 s (or immediately after
//! [`ActivityWorker::replace_channels`] and after any peak read failure),
//! publishing immutable snapshots through [`ActivityWorker::latest`].

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use noisetoggle_platform::audio_devices::{AudioDevice, EndpointEnumerator, find_named};
use noisetoggle_platform::{audio_sessions, com::ComApartment};
use windows::Win32::System::Com::COINIT_MULTITHREADED;

use noisetoggle_integrations::wave_activity_policy::{
    ChannelName, ENDPOINT_REFRESH_INTERVAL, EndpointReading, POLL_INTERVAL,
    SESSION_REFRESH_INTERVAL, SessionReading, WaveActivityMonitor, WaveActivitySnapshot,
    WaveReading,
};

/// State shared between `ActivityWorker` and its COM MTA thread.
struct Shared {
    channels: Mutex<Vec<String>>,
    snapshot: Mutex<WaveActivitySnapshot>,
    refresh_endpoints: AtomicBool,
    stop: AtomicBool,
}

/// Handle to the running Wave Link activity monitor thread.
pub struct ActivityWorker {
    shared: Arc<Shared>,
    handle: Option<JoinHandle<()>>,
    wake: thread::Thread,
}

impl ActivityWorker {
    /// Start the dedicated MTA polling thread. The returned worker owns the
    /// thread; dropping it cancels the poll loop and joins the thread.
    pub fn start(names: Vec<String>, threshold: f32, hold_ms: u64) -> io::Result<Self> {
        let shared = Arc::new(Shared {
            channels: Mutex::new(names),
            snapshot: Mutex::new(WaveActivitySnapshot::default()),
            refresh_endpoints: AtomicBool::new(false),
            stop: AtomicBool::new(false),
        });

        let (ready_tx, ready_rx) = mpsc::channel();
        let worker_shared = Arc::clone(&shared);
        let handle = thread::Builder::new()
            .name("wave-activity".into())
            .spawn(move || {
                run(
                    worker_shared,
                    threshold,
                    Duration::from_millis(hold_ms),
                    ready_tx,
                )
            })?;
        let wake = handle.thread().clone();

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                shared,
                handle: Some(handle),
                wake,
            }),
            Ok(Err(error)) => Err(error),
            Err(_) => Err(io::Error::other("wave activity thread exited during start")),
        }
    }

    /// Replace the configured channel aliases and force endpoint re-discovery,
    /// mirroring upstream `UpdateChannels`.
    pub fn replace_channels(&self, names: Vec<String>) {
        let mut channels = self
            .shared
            .channels
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *channels = names;
        self.shared.refresh_endpoints.store(true, Ordering::SeqCst);
        self.wake.unpark();
    }

    /// Latest published snapshot (default until the first poll completes).
    pub fn latest(&self) -> WaveActivitySnapshot {
        self.shared
            .snapshot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

impl Drop for ActivityWorker {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        self.wake.unpark();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Worker loop. COM is initialized once on this thread (MTA) and torn down when
/// the loop exits; the caller never touches this apartment.
fn run(shared: Arc<Shared>, threshold: f32, hold: Duration, ready: mpsc::Sender<io::Result<()>>) {
    let _com = match ComApartment::initialize(COINIT_MULTITHREADED) {
        Ok(com) => com,
        Err(error) => {
            let _ = ready.send(Err(io::Error::other(error)));
            return;
        }
    };
    let _ = ready.send(Ok(()));

    let mut monitor = WaveActivityMonitor::new(Vec::<ChannelName>::new(), threshold, hold);
    let mut endpoints: Vec<(String, AudioDevice)> = Vec::new();
    // One enumerator per thread, reused by every 10 s refresh. It is dropped
    // and recreated only after a failed enumeration.
    let mut enumerator: Option<EndpointEnumerator> = None;
    let mut sessions: Vec<SessionReading> = Vec::new();
    let start = Instant::now();
    let mut next_endpoint_refresh = Duration::ZERO;
    let mut next_session_refresh = Duration::ZERO;

    while !shared.stop.load(Ordering::SeqCst) {
        let now = start.elapsed();
        let requested = shared.refresh_endpoints.swap(false, Ordering::SeqCst);

        if requested || now >= next_endpoint_refresh {
            let channels = shared
                .channels
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            monitor.update_channels(channels.iter().map(|name| ChannelName::new(name.as_str())));

            let (found, ok) = discover_endpoints(&mut enumerator, &channels);
            endpoints = found;
            next_endpoint_refresh = if ok {
                now + ENDPOINT_REFRESH_INTERVAL
            } else {
                Duration::ZERO
            };
            // Upstream reset the session clock on every endpoint refresh.
            next_session_refresh = Duration::ZERO;
        }

        if now >= next_session_refresh {
            sessions.clear();
            for (channel, device) in &endpoints {
                // Session enumeration failures stay scoped to their endpoint.
                let Ok(found) = audio_sessions::sessions(&device.device, threshold) else {
                    continue;
                };
                for (process_id, peak) in found {
                    // Upstream keeps only 32-bit, non-zero process ids.
                    if process_id == 0 || process_id > i32::MAX as u32 {
                        continue;
                    }
                    sessions.push(SessionReading {
                        endpoint_name: channel.clone(),
                        process_id: process_id as i32,
                        peak,
                    });
                }
            }
            next_session_refresh = now + SESSION_REFRESH_INTERVAL;
        }

        let mut reading = WaveReading {
            endpoints: Vec::new(),
            // Upstream kept the last per-process channel map between refreshes.
            sessions: sessions.clone(),
        };
        for (channel, device) in &mut endpoints {
            match device.peak() {
                Ok(peak) => reading.endpoints.push(EndpointReading {
                    endpoint_name: channel.clone(),
                    peak,
                }),
                // A failing meter requests an endpoint refresh next iteration.
                Err(_) => next_endpoint_refresh = Duration::ZERO,
            }
        }

        let snapshot = monitor.process(&reading, now);
        *shared
            .snapshot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = snapshot;

        thread::park_timeout(POLL_INTERVAL);
    }
}

/// Enumerate active render endpoints and keep the first configured channel
/// alias matching each friendly name, like upstream `DiscoverEndpoints`.
/// Unmatched devices are released immediately.
///
/// The enumerator is created once and reused; a failure drops it so the next
/// refresh rebuilds it (after an audio-server restart, for example).
fn discover_endpoints(
    enumerator: &mut Option<EndpointEnumerator>,
    channels: &[String],
) -> (Vec<(String, AudioDevice)>, bool) {
    let mut matched = Vec::new();
    let result = reuse(enumerator, EndpointEnumerator::new, |enumerator| {
        for device in enumerator.active_render_endpoints()? {
            let Some(channel) = find_named(&device.friendly_name, channels).map(str::to_owned)
            else {
                continue;
            };
            matched.push((channel, device));
        }
        Ok(())
    });
    match result {
        Ok(()) => (matched, true),
        Err(_) => (Vec::new(), false),
    }
}

/// Lazily create `slot` once and reuse it. A failed *use* clears the slot so
/// the next call re-creates it, while a failed *creation* leaves it empty.
fn reuse<T, E>(
    slot: &mut Option<T>,
    create: impl FnOnce() -> Result<T, E>,
    use_value: impl FnOnce(&T) -> Result<(), E>,
) -> Result<(), E> {
    if slot.is_none() {
        *slot = Some(create()?);
    }
    let result = use_value(slot.as_ref().expect("created above"));
    if result.is_err() {
        *slot = None;
    }
    result
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::reuse;

    #[test]
    fn reuses_the_enumerator_until_a_use_fails() {
        let mut slot: Option<u32> = None;
        let mut created = 0;
        let mut used = 0;

        for _ in 0..3 {
            reuse(
                &mut slot,
                || {
                    created += 1;
                    Ok::<u32, io::Error>(created)
                },
                |_| {
                    used += 1;
                    Ok(())
                },
            )
            .unwrap();
        }
        assert_eq!(created, 1, "one enumerator for all successful refreshes");
        assert_eq!(used, 3);
        assert_eq!(slot, Some(1));

        // A failed enumeration drops the enumerator ...
        reuse(
            &mut slot,
            || {
                created += 1;
                Ok::<u32, io::Error>(created)
            },
            |_| Err(io::Error::other("enumeration failed")),
        )
        .unwrap_err();
        assert_eq!(slot, None);
        assert_eq!(created, 1, "a failed use does not create a replacement");

        // ... so the next refresh creates a new one.
        reuse(
            &mut slot,
            || {
                created += 1;
                Ok::<u32, io::Error>(created)
            },
            |_| Ok(()),
        )
        .unwrap();
        assert_eq!(created, 2);
        assert_eq!(slot, Some(2));
    }

    #[test]
    fn a_failed_creation_leaves_the_slot_empty_for_a_retry() {
        let mut slot: Option<u32> = None;
        reuse(
            &mut slot,
            || Err::<u32, _>(io::Error::other("COM not available")),
            |_| Ok(()),
        )
        .unwrap_err();
        assert_eq!(slot, None);

        reuse(&mut slot, || Ok::<u32, io::Error>(7), |_| Ok(())).unwrap();
        assert_eq!(slot, Some(7));
    }
}
