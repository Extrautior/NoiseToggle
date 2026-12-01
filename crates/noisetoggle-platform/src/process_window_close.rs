use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId, IsWindowVisible, PostMessageW,
    WM_CLOSE,
};
use windows::core::{BOOL, Result};

struct Search {
    pid: u32,
    window: Option<HWND>,
}

unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let search = unsafe { &mut *(lparam.0 as *mut Search) };
    if search.window.is_some() {
        return BOOL(1);
    }

    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == search.pid
            && IsWindowVisible(hwnd).as_bool()
            && GetWindow(hwnd, GW_OWNER).is_err()
        {
            search.window = Some(hwnd);
        }
    }
    BOOL(1)
}

pub fn request_close(pid: u32) -> Result<bool> {
    let mut search = Search { pid, window: None };
    unsafe {
        EnumWindows(Some(enum_proc), LPARAM(&mut search as *mut Search as isize))?;
        if let Some(window) = search
            .window
            .filter(|window| IsWindowEnabled(*window).as_bool())
        {
            PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0))?;
            return Ok(true);
        }
    }
    Ok(false)
}
