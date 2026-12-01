use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_USERDATA,
    GetMessageW, GetWindowLongPtrW, MSG, PostQuitMessage, RegisterClassW, SetWindowLongPtrW,
    TranslateMessage, WINDOW_EX_STYLE, WM_CLOSE, WM_DESTROY, WM_NCCREATE, WM_NCDESTROY, WNDCLASSW,
    WS_OVERLAPPED,
};
use windows::core::w;

pub type HiddenWndProc = Box<dyn FnMut(HWND, u32, WPARAM, LPARAM) -> Option<LRESULT>>;

pub struct HiddenMessageWindow {
    hwnd: HWND,
    _callback: Rc<RefCell<HiddenWndProc>>,
}

impl HiddenMessageWindow {
    pub fn new(callback: HiddenWndProc) -> Result<Self, windows::core::Error> {
        unsafe {
            let hinstance: HINSTANCE = GetModuleHandleW(None)?.into();
            let class_name = w!("NoiseToggle.HiddenMessageWindow");

            let wc = WNDCLASSW {
                lpfnWndProc: Some(hidden_wnd_proc),
                hInstance: hinstance,
                lpszClassName: class_name,
                ..Default::default()
            };
            RegisterClassW(&wc);

            let callback = Rc::new(RefCell::new(callback));
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class_name,
                w!("NoiseToggle"),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(hinstance),
                Some(Rc::as_ptr(&callback).cast()),
            )?;
            Ok(Self {
                hwnd,
                _callback: callback,
            })
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn run(&self, mut after_dispatch: impl FnMut()) -> i32 {
        unsafe {
            let mut msg = MSG::default();
            loop {
                let r = GetMessageW(&mut msg, None, 0, 0);
                match r.0 {
                    -1 => return -1,
                    0 => return msg.wParam.0 as i32,
                    _ => {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                        after_dispatch();
                    }
                }
            }
        }
    }

    pub fn post_quit(&self, code: i32) {
        unsafe { PostQuitMessage(code) }
    }

    pub fn destroy(&self) -> bool {
        unsafe { DestroyWindow(self.hwnd).is_ok() }
    }
}

impl Drop for HiddenMessageWindow {
    fn drop(&mut self) {
        unsafe {
            if !self.hwnd.is_invalid() {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

unsafe extern "system" fn hidden_wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if let Some(result) = unsafe { crate::tray_popup::handle_message(msg, lp) } {
        return result;
    }
    match msg {
        WM_NCCREATE => {
            let cs = unsafe { &*(lp.0 as *const CREATESTRUCTW) };
            unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize) };
            return LRESULT(1);
        }
        WM_NCDESTROY => unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            return DefWindowProcW(hwnd, msg, wp, lp);
        },
        _ => {}
    }

    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<HiddenWndProc>;
    if !ptr.is_null() {
        let cell = unsafe {
            Rc::increment_strong_count(ptr);
            Rc::from_raw(ptr)
        };
        let result = catch_unwind(AssertUnwindSafe(|| {
            cell.try_borrow_mut().ok()?.as_mut()(hwnd, msg, wp, lp)
        }));
        if let Ok(Some(lr)) = result {
            return lr;
        }
    }

    match msg {
        WM_CLOSE => {
            let _ = unsafe { DestroyWindow(hwnd) };
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, SendMessageW, WM_APP};

    #[test]
    fn deferred_modal_work_can_dispatch_back_to_the_receiver() {
        let window = HiddenMessageWindow::new(Box::new(|_, message, _, _| match message {
            WM_APP => Some(LRESULT(1)),
            value if value == WM_APP + 1 => Some(LRESULT(42)),
            _ => None,
        }))
        .unwrap();
        unsafe { PostMessageW(Some(window.hwnd()), WM_APP, WPARAM(0), LPARAM(0)).unwrap() };
        let mut reply = 0;
        let exit = window.run(|| {
            reply = unsafe { SendMessageW(window.hwnd(), WM_APP + 1, None, None) }.0;
            window.post_quit(0);
        });
        assert_eq!((exit, reply), (0, 42));
    }
}
