use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::{IAudioSessionControl2, IAudioSessionManager2, IMMDevice};
use windows::Win32::System::Com::CLSCTX_ALL;
use windows::core::{Interface, Result};

/// Enumerates the audio sessions of one endpoint and returns active sessions'
/// process ids paired with their peak sample values.
///
/// The caller is responsible for COM initialization. Any failure while
/// activating the session manager or walking the session list is returned so
/// the caller can scope recovery to the endpoint, matching the original
/// per-endpoint `try`/`catch`.
pub fn sessions(device: &IMMDevice, threshold: f32) -> Result<Vec<(u32, f32)>> {
    let manager: IAudioSessionManager2 = unsafe { device.Activate(CLSCTX_ALL, None)? };
    let enumerator = unsafe { manager.GetSessionEnumerator()? };
    let count = unsafe { enumerator.GetCount()? };

    let mut sessions = Vec::new();
    for index in 0..count {
        let control = unsafe { enumerator.GetSession(index)? };
        let meter: IAudioMeterInformation = control.cast()?;
        let peak = unsafe { meter.GetPeakValue()? };
        if peak < threshold {
            continue;
        }

        let control2: IAudioSessionControl2 = control.cast()?;
        let process_id = unsafe { control2.GetProcessId()? };
        if process_id == 0 || process_id > i32::MAX as u32 {
            continue;
        }

        sessions.push((process_id, peak));
    }

    Ok(sessions)
}
