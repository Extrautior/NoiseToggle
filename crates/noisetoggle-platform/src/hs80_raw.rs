//! Direct Windows RawInput port of NoiseToggle Hs80MaxWheel (v0.1.19, f852984).
//! Only the report path from `ReadInput` is ported: no volume tracking, flyout,
//! capture callbacks, message loop or fake input injection.

use core::ffi::c_void;
use core::mem::size_of;

use windows::Win32::Foundation::{HANDLE, HWND, LPARAM};
use windows::Win32::UI::Input::{
    GetRawInputData, GetRawInputDeviceInfoW, HRAWINPUT, RAWINPUTDEVICE, RID_INPUT, RIDEV_INPUTSINK,
    RIDEV_REMOVE, RIDI_DEVICENAME, RegisterRawInputDevices,
};
use windows::core::Result;

use crate::media_key_hook::MediaWheelAction;
use windows::Win32::UI::Input::RAWINPUTDEVICE_FLAGS;

/// `\\?\HID#VID_1B1C&PID_2A0F&MI_03&Col01#` compared case-insensitively.
const DEVICE_PATH_PREFIX: &[u16] = &[
    92, 92, 63, 92, 72, 73, 68, 35, 86, 73, 68, 95, 49, 66, 49, 67, 38, 80, 73, 68, 95, 50, 65, 48,
    70, 38, 77, 73, 95, 48, 51, 38, 67, 111, 108, 48, 49, 35,
];
const RIM_TYPEHID: u32 = 2;
const REPORT_ID_VOLUME: u8 = 0x0C;
const REPORT_SIZE: u32 = 2;
const DEVICE_NAME_CHARS: u32 = 512;

#[inline]
fn raw_header_size() -> u32 {
    (8 + 2 * size_of::<usize>()) as u32
}

#[inline]
fn le_u32(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
    ])
}

#[inline]
fn fold_ascii(c: u16) -> u16 {
    if (b'a' as u16..=b'z' as u16).contains(&c) {
        c - 32
    } else {
        c
    }
}

fn matches_device_prefix(name: &[u16]) -> bool {
    name.len() >= DEVICE_PATH_PREFIX.len()
        && DEVICE_PATH_PREFIX
            .iter()
            .zip(name)
            .all(|(p, n)| *p == fold_ascii(*n))
}

/// Pure payload decoder: 2-byte reports, `0x0C` with value 1 (up) or 2 (down).
pub fn decode_payload(
    payload: &[u8],
    report_size: u32,
    report_count: u32,
) -> Vec<MediaWheelAction> {
    if report_size != REPORT_SIZE || report_count > (payload.len() as u32) / 2 {
        return Vec::new();
    }
    let mut actions = Vec::new();
    for index in 0..report_count as usize {
        let offset = index * 2;
        if payload[offset] != REPORT_ID_VOLUME {
            continue;
        }
        match payload[offset + 1] {
            1 => actions.push(MediaWheelAction::Clockwise),
            2 => actions.push(MediaWheelAction::CounterClockwise),
            _ => {}
        }
    }
    actions
}

fn set_registration(flags: RAWINPUTDEVICE_FLAGS, target: HWND) -> Result<()> {
    let device = RAWINPUTDEVICE {
        usUsagePage: 0x0C,
        usUsage: 0x01,
        dwFlags: flags,
        hwndTarget: target,
    };
    unsafe { RegisterRawInputDevices(&[device], size_of::<RAWINPUTDEVICE>() as u32) }
}

pub struct RawWheel {
    _hwnd: HWND,
}

impl RawWheel {
    pub fn register(hwnd: HWND) -> Result<Self> {
        set_registration(RIDEV_INPUTSINK, hwnd)?;
        Ok(Self { _hwnd: hwnd })
    }

    /// Decode one `WM_INPUT` lparam (an `HRAWINPUT`); empty on any mismatch.
    pub fn turns(lparam: LPARAM) -> Vec<MediaWheelAction> {
        let header = raw_header_size();
        unsafe {
            let input = HRAWINPUT(lparam.0 as usize as *mut c_void);
            let mut size = 0u32;
            if GetRawInputData(input, RID_INPUT, None, &mut size, header) != 0 || size < header + 10
            {
                return Vec::new();
            }
            let mut data = vec![0u8; size as usize];
            let mut size2 = size;
            if GetRawInputData(
                input,
                RID_INPUT,
                Some(data.as_mut_ptr() as *mut c_void),
                &mut size2,
                header,
            ) != size
                || le_u32(&data, 0) != RIM_TYPEHID
            {
                return Vec::new();
            }
            let mut raw = [0u8; size_of::<usize>()];
            raw.copy_from_slice(&data[8..8 + size_of::<usize>()]);
            let device = HANDLE(usize::from_le_bytes(raw) as *mut c_void);
            let mut name_len = DEVICE_NAME_CHARS;
            let mut name = vec![0u16; DEVICE_NAME_CHARS as usize];
            let got = GetRawInputDeviceInfoW(
                Some(device),
                RIDI_DEVICENAME,
                Some(name.as_mut_ptr() as *mut c_void),
                &mut name_len,
            );
            if got == u32::MAX || !matches_device_prefix(&name) {
                return Vec::new();
            }
            let offset = header as usize + 8;
            let report_size = le_u32(&data, header as usize);
            let report_count = le_u32(&data, header as usize + 4);
            if report_size != REPORT_SIZE || (size as usize - offset) / 2 < report_count as usize {
                return Vec::new();
            }
            decode_payload(&data[offset..], report_size, report_count)
        }
    }
}

impl Drop for RawWheel {
    fn drop(&mut self) {
        let _ = set_registration(RIDEV_REMOVE, HWND::default());
    }
}
