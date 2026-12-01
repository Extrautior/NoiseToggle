//! COM render endpoint enumeration: active render devices, friendly names and peak meters.
//!
//! Ported from NoiseToggle/WaveLinkActivityMonitor.cs (endpoint matching) and
//! NoiseToggle/Hs80MaxWheel.cs (active render enumeration). The caller must
//! initialize COM (CoInitializeEx) on the calling thread before use.

use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::{
    DEVICE_STATE_ACTIVE, IMMDevice, IMMDeviceCollection, IMMDeviceEnumerator, MMDeviceEnumerator,
    eRender,
};
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToStringAlloc};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::core::Result;

/// An active render endpoint: its friendly name, the open device and a cached
/// activation of its peak meter.
///
/// COM interfaces have apartment/thread affinity, so the meter is activated
/// and used only on the thread that owns the device (the wave activity
/// thread). The cached meter is never shared across threads.
#[derive(Clone)]
pub struct AudioDevice {
    pub friendly_name: String,
    pub device: IMMDevice,
    meter: Option<IAudioMeterInformation>,
}

impl AudioDevice {
    /// Peak sample value (0.0..=1.0) for this endpoint.
    ///
    /// The meter is activated on first use and reused for every later read
    /// (the previous code re-activated it on every 10 Hz poll). A failed read,
    /// for example `AUDCLNT_E_DEVICE_INVALIDATED` after the endpoint changed,
    /// drops the cached interface so the next read re-activates it.
    pub fn peak(&mut self) -> Result<f32> {
        if self.meter.is_none() {
            self.meter = Some(unsafe { self.device.Activate(CLSCTX_ALL, None)? });
        }
        // SAFETY: the meter was just activated when it was `None`.
        let result = unsafe {
            self.meter
                .as_ref()
                .expect("meter activated above")
                .GetPeakValue()
        };
        if result.is_err() {
            self.meter = None;
        }
        result
    }
}

/// One `IMMDeviceEnumerator` kept alive across repeated discovery calls.
///
/// The activity thread previously created a fresh enumerator every 10 s
/// refresh. Create and use this on a single thread (COM apartment affinity).
pub struct EndpointEnumerator {
    enumerator: IMMDeviceEnumerator,
}

impl EndpointEnumerator {
    pub fn new() -> windows::core::Result<Self> {
        Ok(Self {
            enumerator: unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? },
        })
    }

    /// Enumerate active render endpoints and read each friendly name.
    pub fn active_render_endpoints(&self) -> windows::core::Result<Vec<AudioDevice>> {
        unsafe {
            let collection: IMMDeviceCollection = self
                .enumerator
                .EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
            let count = collection.GetCount()?;
            let mut devices = Vec::new();
            for index in 0..count {
                let device: IMMDevice = collection.Item(index)?;
                if let Ok(name) = read_friendly_name(&device) {
                    devices.push(AudioDevice {
                        friendly_name: name,
                        device,
                        meter: None,
                    });
                }
            }
            Ok(devices)
        }
    }
}

/// Enumerate active render endpoints and read each friendly name.
///
/// One-shot callers (HS80 endpoint lookup, live probes) use this; the activity
/// thread keeps an [`EndpointEnumerator`] instead of recreating one.
pub fn active_render_endpoints() -> windows::core::Result<Vec<AudioDevice>> {
    EndpointEnumerator::new()?.active_render_endpoints()
}

/// Port of WaveLinkActivityMonitor.Matches (ordinal, case-insensitive):
/// exact name, or a `" (..."` / `" - ..."` suffix variant.
pub fn matches(endpoint_name: &str, channel_name: &str) -> bool {
    let endpoint = endpoint_name.to_lowercase();
    let channel = channel_name.to_lowercase();
    endpoint == channel
        || endpoint.starts_with(&format!("{channel} ("))
        || endpoint.starts_with(&format!("{channel} - "))
}

/// First configured channel name matching the endpoint, preserving input order.
pub fn find_named<'a>(endpoint_name: &str, channel_names: &'a [String]) -> Option<&'a str> {
    channel_names
        .iter()
        .find(|name| matches(endpoint_name, name))
        .map(String::as_str)
}

fn read_friendly_name(device: &IMMDevice) -> Result<String> {
    unsafe {
        let store: IPropertyStore = device.OpenPropertyStore(STGM_READ)?;
        let mut value = store.GetValue(&PKEY_Device_FriendlyName)?;
        let name = PropVariantToStringAlloc(&value).map(|wide| {
            let name = String::from_utf16_lossy(wide.as_wide());
            CoTaskMemFree(Some(wide.0 as *const _));
            name
        });
        PropVariantClear(&mut value)?;
        name
    }
}
