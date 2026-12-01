use std::sync::Arc;

use windows::Win32::Foundation::ERROR_NOT_FOUND;
use windows::Win32::Media::Audio::Endpoints::{
    IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
};
use windows::Win32::Media::Audio::{
    AUDIO_VOLUME_NOTIFICATION_DATA, DEVICE_STATE_ACTIVE, IMMDevice,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateGuid};
use windows::core::{Error, GUID, HRESULT, Result};

const HS80_FRIENDLY_NAME: &str = "corsair hs80 max wireless gaming headset";

#[windows::core::implement(IAudioEndpointVolumeCallback)]
struct VolumeCallback {
    deliver: Arc<dyn Fn(GUID, f32) + Send + Sync>,
}

impl IAudioEndpointVolumeCallback_Impl for VolumeCallback_Impl {
    fn OnNotify(&self, pnotify: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> Result<()> {
        if !pnotify.is_null() {
            let data = unsafe { &*pnotify };
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                (self.deliver)(data.guidEventContext, data.fMasterVolume);
            }));
        }
        Ok(())
    }
}

struct EndpointRegistration {
    endpoint: IAudioEndpointVolume,
    callback: IAudioEndpointVolumeCallback,
}

impl EndpointRegistration {
    fn new(endpoint: IAudioEndpointVolume, callback: IAudioEndpointVolumeCallback) -> Result<Self> {
        unsafe { endpoint.RegisterControlChangeNotify(&callback)? };
        Ok(Self { endpoint, callback })
    }
}

impl Drop for EndpointRegistration {
    fn drop(&mut self) {
        let _ = unsafe { self.endpoint.UnregisterControlChangeNotify(&self.callback) };
    }
}

pub struct Hs80EndpointVolume {
    registration: EndpointRegistration,
    device: IMMDevice,
    pub restore_context: GUID,
    pub baseline_volume: f32,
}

impl Hs80EndpointVolume {
    pub fn open<F>(deliver: F) -> Result<Self>
    where
        F: Fn(GUID, f32) + Send + Sync + 'static,
    {
        let (device, endpoint) = find_hs80_endpoint()?;
        let restore_context = unsafe { CoCreateGuid()? };
        let baseline_volume = unsafe { endpoint.GetMasterVolumeLevelScalar()? };
        let callback: IAudioEndpointVolumeCallback = VolumeCallback {
            deliver: Arc::new(deliver),
        }
        .into();
        let registration = EndpointRegistration::new(endpoint, callback)?;

        Ok(Self {
            registration,
            device,
            restore_context,
            baseline_volume,
        })
    }

    pub fn endpoint(&self) -> &IAudioEndpointVolume {
        &self.registration.endpoint
    }

    pub fn master_volume(&self) -> Result<f32> {
        unsafe { self.endpoint().GetMasterVolumeLevelScalar() }
    }

    pub fn is_active(&self) -> Result<bool> {
        Ok(unsafe { self.device.GetState()? } == DEVICE_STATE_ACTIVE)
    }

    pub fn set_master_volume(&self, volume: f32) -> Result<()> {
        unsafe {
            self.endpoint()
                .SetMasterVolumeLevelScalar(volume, &self.restore_context)
        }
    }
}

fn find_hs80_endpoint() -> Result<(IMMDevice, IAudioEndpointVolume)> {
    let endpoints = crate::audio_devices::active_render_endpoints()?;
    let entry = endpoints
        .into_iter()
        .find(|endpoint| {
            endpoint
                .friendly_name
                .to_lowercase()
                .contains(HS80_FRIENDLY_NAME)
        })
        .ok_or_else(|| Error::from_hresult(HRESULT::from_win32(ERROR_NOT_FOUND.0)))?;

    let device = entry.device;
    let endpoint: IAudioEndpointVolume = unsafe { device.Activate(CLSCTX_ALL, None)? };
    Ok((device, endpoint))
}
