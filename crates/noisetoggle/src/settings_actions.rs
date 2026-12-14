use noisetoggle_config::{GameRule, normalize_process_name, ordinal_ignore_case_eq};
use noisetoggle_core::settings_draft::SettingsDraft;
use noisetoggle_platform::{
    game_scanner::scan_installed_shortcuts,
    hotkey::{HotkeyDefinition, KeyEventArgs},
    processes::running_process_choices,
};
use noisetoggle_presentation::{
    game_dialogs::{self, PickerText},
    game_scan_dialog,
    settings_apps_native::AppActions,
};
use windows::Win32::Foundation::HWND;

pub struct WindowsSettings;

/// Discord's own processes. The screen-share router always leaves them out
/// (`stream_audio_router::ALWAYS_EXCLUDED`), so the picker does not offer them.
const DISCORD_PROCESSES: &[&str] = &[
    "discord",
    "discordptb",
    "discordcanary",
    "discorddevelopment",
];

/// Running-app choices for the screen-share exclusion picker: Discord and
/// apps already listed are left out.
fn screen_share_choices(
    processes: impl IntoIterator<Item = (String, String)>,
    existing: &[String],
) -> Vec<(String, String)> {
    processes
        .into_iter()
        .filter(|(process_name, _)| {
            let name = SettingsDraft::screen_share_app_name(process_name);
            !DISCORD_PROCESSES
                .iter()
                .any(|discord| ordinal_ignore_case_eq(discord, &name))
                && !existing
                    .iter()
                    .any(|listed| ordinal_ignore_case_eq(listed, &name))
        })
        .collect()
}

impl AppActions for WindowsSettings {
    fn pick_screen_share_exclusion(&self, owner: HWND, existing: &[String]) -> Option<String> {
        let processes = running_process_choices().ok()?.into_iter().map(|process| {
            (
                normalize_process_name(&process.process_name),
                process.window_title,
            )
        });
        let choices = screen_share_choices(processes, existing);
        game_dialogs::pick_process_with_text(owner, &choices, &PickerText::SCREEN_SHARE_EXCLUSION)
            .map(|rule| SettingsDraft::screen_share_app_name(&rule.process_name))
    }

    fn running_process(&self, owner: HWND) -> Option<GameRule> {
        let processes = running_process_choices()
            .ok()?
            .into_iter()
            .map(|process| {
                (
                    normalize_process_name(&process.process_name),
                    process.window_title,
                )
            })
            .collect::<Vec<_>>();
        game_dialogs::pick_process(owner, &processes)
    }

    fn scan_games(&self, owner: HWND, existing: &[GameRule]) -> Vec<GameRule> {
        let scanned = match scan_progress::run(owner) {
            scan_progress::ScanResult::Scanned(games) => games,
            scan_progress::ScanResult::Closed => return Vec::new(),
            // A modal progress surface could not be created. Preserve the
            // pre-existing synchronous scan rather than losing the feature.
            scan_progress::ScanResult::Unavailable(_) => scan_installed_shortcuts(),
        };
        let games: Vec<_> = scanned
            .into_iter()
            .filter(|game| {
                !existing
                    .iter()
                    .any(|rule| ordinal_ignore_case_eq(&rule.process_name, &game.process_name))
            })
            .map(|game| {
                (
                    game.display_name,
                    game.process_name,
                    game.path.to_string_lossy().into_owned(),
                )
            })
            .collect();
        game_scan_dialog::show(owner, &games)
            .into_iter()
            .map(|process| SettingsDraft::rule_from_action(&process, 0))
            .collect()
    }

    fn format_hotkey(
        &self,
        vk: u32,
        ctrl: bool,
        alt: bool,
        shift: bool,
        win: bool,
    ) -> Result<String, String> {
        HotkeyDefinition::from_key_event(&KeyEventArgs {
            control: ctrl,
            alt,
            shift,
            modifiers: if win { 0x5b } else { 0 },
            key_code: vk,
        })
        .map(|definition| definition.display_text)
    }
}

/// Owner-modal scanning progress.
///
/// The filesystem/COM discovery still uses the unchanged
/// `scan_installed_shortcuts` pipeline, but it runs on a short-lived worker
/// thread with an STA COM apartment. The UI thread keeps pumping messages, so
/// the settings window stays responsive and the progress animation and
/// elapsed-time text keep moving while the scan runs.
mod scan_progress {
    use std::any::Any;
    use std::ffi::c_void;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::mpsc::{self, Receiver, TryRecvError};
    use std::time::Instant;

    use noisetoggle_platform::com::ComApartment;
    use noisetoggle_platform::game_launchers::GameCandidate;
    use noisetoggle_platform::game_scanner::scan_installed_shortcuts;
    use noisetoggle_presentation::settings_controls::SettingsControls;
    use noisetoggle_presentation::settings_general::{Rect, Rgb, palette};
    use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, GetStockObject, HBRUSH,
        HDC, HGDIOBJ, InvalidateRect, NULL_PEN, PAINTSTRUCT, RestoreDC, RoundRect, SaveDC,
        SelectObject, SetBkMode, SetTextColor, TRANSPARENT, UpdateWindow,
    };
    use windows::Win32::System::Com::COINIT_APARTMENTTHREADED;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Controls::DRAWITEMSTRUCT;
    use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        EnableWindow, GetFocus, IsWindowEnabled, SetFocus, VK_ESCAPE, VK_RETURN,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        BN_CLICKED, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
        GWLP_USERDATA, GetClientRect, GetMessageW, GetSystemMetrics, GetWindowLongPtrW,
        GetWindowRect, HMENU, ICON_BIG, ICON_SMALL, IDC_ARROW, IsDialogMessageW, IsWindow,
        KillTimer, LoadCursorW, MSG, PostMessageW, PostQuitMessage, RegisterClassW, SM_CXSCREEN,
        SM_CYSCREEN, SW_HIDE, SW_SHOW, SendMessageW, SetForegroundWindow, SetTimer,
        SetWindowLongPtrW, SetWindowTextW, ShowWindow, TranslateMessage, UnregisterClassW,
        WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE, WM_COMMAND, WM_CTLCOLORSTATIC, WM_DESTROY,
        WM_DRAWITEM, WM_ERASEBKGND, WM_GETICON, WM_KEYDOWN, WM_NCDESTROY, WM_PAINT, WM_SETICON,
        WM_TIMER, WNDCLASSW, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_POPUP, WS_VISIBLE,
    };
    use windows::core::{BOOL, PCWSTR, w};

    const CLIENT_WIDTH: i32 = 520;
    const CLIENT_HEIGHT: i32 = 212;
    const TIMER_ID: usize = 0x4E5A;
    const TIMER_INTERVAL_MS: u32 = 30;
    const WM_SCAN_DONE: u32 = WM_APP + 71;

    const ID_PROGRESS: i32 = 3104;
    const ID_RETRY: i32 = 3105;
    const ID_CLOSE: i32 = 3106;

    // SS_OWNERDRAW: the progress track is painted by the parent so it uses the
    // Settings palette instead of the system progress-bar theme.
    const SS_OWNERDRAW: u32 = 0x0000_000D;

    static CLASS_SEQUENCE: AtomicU32 = AtomicU32::new(0);

    type ScanOutcome = Result<Vec<GameCandidate>, String>;

    pub enum ScanResult {
        Scanned(Vec<GameCandidate>),
        Closed,
        Unavailable(#[allow(dead_code)] String),
    }

    enum Attempt {
        Scanned(Vec<GameCandidate>),
        Retry,
        Closed,
        Unavailable(String),
    }

    struct State {
        controls: SettingsControls,
        owner: HWND,
        title: HWND,
        status: HWND,
        detail: HWND,
        progress: HWND,
        retry: HWND,
        close: HWND,
        background: HBRUSH,
        track: HBRUSH,
        accent: HBRUSH,
        phase: f32,
        started: Instant,
        shown_seconds: u64,
        scanning: bool,
        failed: Option<String>,
        result: Option<Vec<GameCandidate>>,
        rx: Receiver<ScanOutcome>,
        retry_requested: bool,
    }

    impl Drop for State {
        fn drop(&mut self) {
            unsafe {
                for brush in [self.background, self.track, self.accent] {
                    if !brush.0.is_null() {
                        let _ = DeleteObject(HGDIOBJ(brush.0));
                    }
                }
            }
        }
    }

    struct WindowLifetime {
        hwnd: HWND,
    }

    impl Drop for WindowLifetime {
        fn drop(&mut self) {
            unsafe {
                if IsWindow(Some(self.hwnd)).as_bool() {
                    SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                    let _ = DestroyWindow(self.hwnd);
                }
            }
        }
    }

    struct ClassLifetime {
        instance: HINSTANCE,
        name: Vec<u16>,
    }

    impl Drop for ClassLifetime {
        fn drop(&mut self) {
            unsafe {
                let _ = UnregisterClassW(PCWSTR(self.name.as_ptr()), Some(self.instance));
            }
        }
    }

    struct OwnerDisable {
        owner: HWND,
        focus: HWND,
        disabled: bool,
    }

    impl OwnerDisable {
        unsafe fn new(owner: HWND) -> Self {
            let active = unsafe { IsWindow(Some(owner)).as_bool() }
                && unsafe { IsWindowEnabled(owner).as_bool() };
            let focus = if active {
                unsafe { GetFocus() }
            } else {
                HWND::default()
            };
            if active {
                let _ = unsafe { EnableWindow(owner, false) };
            }
            Self {
                owner,
                focus,
                disabled: active,
            }
        }
    }

    impl Drop for OwnerDisable {
        fn drop(&mut self) {
            if !self.disabled || !unsafe { IsWindow(Some(self.owner)).as_bool() } {
                return;
            }
            unsafe {
                let _ = EnableWindow(self.owner, true);
                let _ = SetForegroundWindow(self.owner);
                if IsWindow(Some(self.focus)).as_bool() {
                    let _ = SetFocus(Some(self.focus));
                } else {
                    let _ = SetFocus(Some(self.owner));
                }
            }
        }
    }

    /// Runs the scanner behind an owner-modal progress window.
    ///
    /// The worker is scoped to this call and joined before returning. Retry
    /// creates a fresh window and a fresh worker; the previous worker has
    /// already returned before the retry window exists.
    pub fn run(owner: HWND) -> ScanResult {
        loop {
            match unsafe { attempt(owner) } {
                Attempt::Scanned(games) => return ScanResult::Scanned(games),
                Attempt::Closed => return ScanResult::Closed,
                Attempt::Unavailable(error) => return ScanResult::Unavailable(error),
                Attempt::Retry => {}
            }
        }
    }

    unsafe fn attempt(owner: HWND) -> Attempt {
        let instance: HINSTANCE = match unsafe { GetModuleHandleW(None) } {
            Ok(module) => module.into(),
            Err(error) => {
                return Attempt::Unavailable(format!(
                    "Windows could not prepare the app scanner ({error})."
                ));
            }
        };
        let class_name_text = format!(
            "NoiseToggle.AppScanProgress.{}",
            CLASS_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        );
        let class_name = wide(&class_name_text);

        let style = WS_POPUP | WS_CAPTION | WS_CLIPCHILDREN;
        let ex_style = WINDOW_EX_STYLE(0x0000_0080 | 0x0001_0000); // DLGMODALFRAME | CONTROLPARENT
        let dpi = if unsafe { IsWindow(Some(owner)).as_bool() } {
            unsafe { GetDpiForWindow(owner) }.max(96)
        } else {
            unsafe { GetDpiForSystem() }.max(96)
        };

        let mut frame = RECT {
            left: 0,
            top: 0,
            right: scaled(CLIENT_WIDTH, dpi),
            bottom: scaled(CLIENT_HEIGHT, dpi),
        };
        if let Err(error) =
            unsafe { AdjustWindowRectExForDpi(&mut frame, style, false, ex_style, dpi) }
        {
            return Attempt::Unavailable(format!(
                "Windows could not size the scan progress window ({error})."
            ));
        }
        let width = frame.right - frame.left;
        let height = frame.bottom - frame.top;
        let (x, y) = unsafe { center_position(owner, width, height) };

        let window_class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(),
            ..Default::default()
        };
        if unsafe { RegisterClassW(&window_class) } == 0 {
            return Attempt::Unavailable(
                "Windows could not register the scan progress window.".to_owned(),
            );
        }
        let _class_lifetime = ClassLifetime {
            instance,
            name: class_name.clone(),
        };

        let caption = wide("Scanning installed apps");
        let parent = unsafe { IsWindow(Some(owner)).as_bool() }.then_some(owner);
        let hwnd = match unsafe {
            CreateWindowExW(
                ex_style,
                PCWSTR(class_name.as_ptr()),
                PCWSTR(caption.as_ptr()),
                style,
                x,
                y,
                width,
                height,
                parent,
                None,
                Some(instance),
                None,
            )
        } {
            Ok(hwnd) => hwnd,
            Err(error) => {
                return Attempt::Unavailable(format!(
                    "Windows could not create the scan progress window ({error})."
                ));
            }
        };
        let _window_lifetime = WindowLifetime { hwnd };
        unsafe { apply_dark_frame(hwnd) };

        let mut state = match unsafe { build(hwnd, dpi, owner) } {
            Ok(state) => Box::new(state),
            Err(error) => return Attempt::Unavailable(error),
        };
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&mut *state as *mut State) as isize);
            inherit_owner_icon(owner, hwnd);
        }

        let _owner_disable = unsafe { OwnerDisable::new(owner) };
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(Some(hwnd));
            let _ = UpdateWindow(hwnd);
            let _ = SetTimer(Some(hwnd), TIMER_ID, TIMER_INTERVAL_MS, None);
        }

        let result = std::thread::scope(|scope| {
            let (tx, rx) = mpsc::channel::<ScanOutcome>();
            state.rx = rx;
            let target = hwnd.0 as isize;
            let spawned = std::thread::Builder::new()
                .name("NoiseToggle app scan".to_owned())
                .spawn_scoped(scope, move || {
                    let outcome = match catch_unwind(AssertUnwindSafe(scan_on_worker)) {
                        Ok(outcome) => outcome,
                        Err(payload) => Err(panic_text(payload)),
                    };
                    if tx.send(outcome).is_ok() {
                        unsafe {
                            let _ = PostMessageW(
                                Some(HWND(target as *mut c_void)),
                                WM_SCAN_DONE,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    }
                });

            if let Err(error) = spawned {
                unsafe {
                    set_error(
                        hwnd,
                        &mut state,
                        "Windows could not start the background scanner.",
                        &error.to_string(),
                    );
                }
            }

            unsafe { run_message_loop(hwnd) };
            finish_attempt(&mut state)
        });

        drop(_owner_disable);
        drop(_window_lifetime);
        drop(state);
        drop(_class_lifetime);

        result
    }

    fn finish_attempt(state: &mut State) -> Attempt {
        if let Some(games) = state.result.take() {
            Attempt::Scanned(games)
        } else if state.retry_requested {
            Attempt::Retry
        } else {
            Attempt::Closed
        }
    }

    fn scan_on_worker() -> ScanOutcome {
        let _com = ComApartment::initialize(COINIT_APARTMENTTHREADED).map_err(|error| {
            format!(
                "Windows app discovery could not initialize COM ({}).",
                error.message()
            )
        })?;
        Ok(scan_installed_shortcuts())
    }

    fn panic_text(payload: Box<dyn Any + Send>) -> String {
        let detail = payload
            .downcast_ref::<&str>()
            .map(|value| (*value).to_owned())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_default();
        if detail.is_empty() {
            "The installed-app scan stopped unexpectedly.".to_owned()
        } else {
            format!("The installed-app scan stopped unexpectedly ({detail}).")
        }
    }

    unsafe fn build(hwnd: HWND, dpi: u32, owner: HWND) -> Result<State, String> {
        let mut controls = SettingsControls::new(hwnd, dpi);
        let title = controls.label_styled(
            "Scanning installed apps",
            r(24, 18, 472, 30),
            14.0,
            true,
            false,
        );
        let status = controls.label_styled(
            "Scanning installed apps…",
            r(26, 58, 468, 20),
            10.0,
            false,
            false,
        );
        let detail = controls.label_styled(
            "Checking shortcuts, installed programs, Steam, Epic and common game folders. This can take a moment on large drives.",
            r(26, 82, 468, 60),
            9.0,
            false,
            true,
        );
        let progress = match unsafe { create_progress(hwnd, dpi) } {
            Ok(progress) => progress,
            Err(error) => {
                let _ = unsafe { DestroyWindow(hwnd) };
                return Err(format!(
                    "Windows could not create the scan progress bar ({error})."
                ));
            }
        };
        let retry = controls.push_button(ID_RETRY, "Retry", r(302, 166, 100, 30), false);
        let close = controls.push_button(ID_CLOSE, "Close", r(410, 166, 84, 30), false);

        for control in [title, status, detail, progress, retry, close] {
            if control.is_invalid() {
                let _ = unsafe { DestroyWindow(hwnd) };
                return Err("Windows could not create the scan progress controls.".to_owned());
            }
        }
        unsafe {
            let _ = ShowWindow(retry, SW_HIDE);
            let _ = ShowWindow(close, SW_HIDE);
        }

        let background = unsafe { CreateSolidBrush(colorref(palette::BACKGROUND)) };
        let track = unsafe { CreateSolidBrush(colorref(palette::INPUT)) };
        let accent = unsafe { CreateSolidBrush(colorref(palette::ACCENT)) };
        if background.is_invalid() || track.is_invalid() || accent.is_invalid() {
            for brush in [background, track, accent] {
                if !brush.0.is_null() {
                    let _ = unsafe { DeleteObject(HGDIOBJ(brush.0)) };
                }
            }
            let _ = unsafe { DestroyWindow(hwnd) };
            return Err("Windows could not allocate the scan progress colours.".to_owned());
        }

        Ok(State {
            controls,
            owner,
            title,
            status,
            detail,
            progress,
            retry,
            close,
            background,
            track,
            accent,
            phase: 0.0,
            started: Instant::now(),
            shown_seconds: 0,
            scanning: true,
            failed: None,
            result: None,
            rx: mpsc::channel().1,
            retry_requested: false,
        })
    }

    unsafe fn create_progress(hwnd: HWND, dpi: u32) -> windows::core::Result<HWND> {
        let bounds = r(26, 148, 468, 10);
        let bounds = Rect {
            x: scaled(bounds.x, dpi),
            y: scaled(bounds.y, dpi),
            w: scaled(bounds.w, dpi),
            h: scaled(bounds.h, dpi),
        };
        unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!(""),
                WS_CHILD | WS_VISIBLE | WINDOW_STYLE(SS_OWNERDRAW),
                bounds.x,
                bounds.y,
                bounds.w,
                bounds.h,
                Some(hwnd),
                Some(HMENU(ID_PROGRESS as *mut c_void)),
                None,
                None,
            )
        }
    }

    unsafe fn run_message_loop(hwnd: HWND) {
        let mut message = MSG::default();
        while unsafe { IsWindow(Some(hwnd)).as_bool() } {
            let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
            if result.0 == -1 {
                let state = unsafe { state_ptr(hwnd) };
                if let Some(state) = unsafe { state.as_mut() } {
                    unsafe {
                        set_error(
                            hwnd,
                            state,
                            "Windows could not read the scan progress window.",
                            "",
                        );
                    }
                }
                break;
            }
            if result.0 == 0 {
                unsafe { PostQuitMessage(message.wParam.0 as i32) };
                break;
            }
            if unsafe { IsDialogMessageW(hwnd, &message) }.as_bool() {
                continue;
            }
            let _ = unsafe { TranslateMessage(&message) };
            unsafe { DispatchMessageW(&message) };
        }
    }

    unsafe fn poll_scan_result(hwnd: HWND, state: &mut State) -> bool {
        match state.rx.try_recv() {
            Ok(Ok(games)) => {
                state.scanning = false;
                state.result = Some(games);
                unsafe {
                    let _ = KillTimer(Some(hwnd), TIMER_ID);
                    let _ = DestroyWindow(hwnd);
                }
                true
            }
            Ok(Err(message)) => {
                unsafe { set_error(hwnd, state, &message, "") };
                true
            }
            Err(TryRecvError::Empty) => false,
            Err(TryRecvError::Disconnected) => {
                unsafe {
                    set_error(
                        hwnd,
                        state,
                        "The app scanner stopped before returning a result.",
                        "",
                    );
                }
                true
            }
        }
    }

    unsafe fn set_error(hwnd: HWND, state: &mut State, message: &str, detail: &str) {
        state.scanning = false;
        state.failed = Some(message.to_owned());
        let body = if detail.is_empty() {
            format!(
                "{message}

Choose Retry. If the scan keeps failing, restart NoiseToggle."
            )
        } else {
            format!(
                "{message} {detail}

Choose Retry. If the scan keeps failing, restart NoiseToggle."
            )
        };
        unsafe {
            let _ = KillTimer(Some(hwnd), TIMER_ID);
            let _ = ShowWindow(state.progress, SW_HIDE);
            let _ = ShowWindow(state.retry, SW_SHOW);
            let _ = ShowWindow(state.close, SW_SHOW);
            set_text(hwnd, "Installed-app scan failed");
            set_text(state.title, "Installed-app scan failed");
            set_text(state.status, "The scan could not finish.");
            set_text(state.detail, &body);
            let _ = InvalidateRect(Some(hwnd), None, true);
            let _ = SetFocus(Some(state.retry));
        }
    }

    fn scanning_label(seconds: u64) -> String {
        if seconds == 0 {
            "Scanning installed apps…".to_owned()
        } else if seconds < 60 {
            format!("Scanning installed apps… {seconds}s")
        } else {
            format!(
                "Scanning installed apps… {}m {:02}s",
                seconds / 60,
                seconds % 60
            )
        }
    }

    fn pill_span(width: f32, height: f32, phase: f32) -> (f32, f32) {
        if !width.is_finite() || !height.is_finite() || width <= 0.0 {
            return (0.0, 0.0);
        }
        let phase = if phase.is_finite() {
            phase.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let pill = (width * 0.28).max(height * 2.0).min(width);
        let position = -pill + phase * (width + pill);
        (position, position + pill)
    }

    unsafe fn paint_progress(item: &DRAWITEMSTRUCT, state: &State) {
        let bounds = item.rcItem;
        let width = bounds.right - bounds.left;
        let height = bounds.bottom - bounds.top;
        if width <= 0 || height <= 0 {
            return;
        }
        unsafe {
            let saved = SaveDC(item.hDC);
            if saved == 0 {
                return;
            }
            let _ = SelectObject(item.hDC, GetStockObject(NULL_PEN));
            let _ = SelectObject(item.hDC, HGDIOBJ(state.track.0));
            let _ = RoundRect(
                item.hDC,
                bounds.left,
                bounds.top,
                bounds.right,
                bounds.bottom,
                height,
                height,
            );
            if state.failed.is_none() {
                let (start, end) = pill_span(width as f32, height as f32, state.phase);
                let left = bounds.left + start.round() as i32;
                let right = bounds.left + end.round() as i32;
                if right > left {
                    let _ = SelectObject(item.hDC, HGDIOBJ(state.accent.0));
                    let _ = RoundRect(
                        item.hDC,
                        left,
                        bounds.top,
                        right,
                        bounds.bottom,
                        height,
                        height,
                    );
                }
            }
            let _ = RestoreDC(item.hDC, saved);
        }
    }

    unsafe fn center_position(owner: HWND, width: i32, height: i32) -> (i32, i32) {
        let mut bounds = RECT::default();
        if unsafe { IsWindow(Some(owner)).as_bool() }
            && unsafe { GetWindowRect(owner, &mut bounds) }.is_ok()
        {
            (
                bounds.left + (bounds.right - bounds.left - width) / 2,
                bounds.top + (bounds.bottom - bounds.top - height) / 2,
            )
        } else {
            unsafe {
                (
                    (GetSystemMetrics(SM_CXSCREEN) - width) / 2,
                    (GetSystemMetrics(SM_CYSCREEN) - height) / 2,
                )
            }
        }
    }

    unsafe fn apply_dark_frame(hwnd: HWND) {
        let dark = BOOL::from(true);
        let _ = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &dark as *const BOOL as *const c_void,
                std::mem::size_of::<BOOL>() as u32,
            )
        };
    }

    unsafe fn inherit_owner_icon(owner: HWND, hwnd: HWND) {
        if !unsafe { IsWindow(Some(owner)).as_bool() } {
            return;
        }
        for icon_kind in [ICON_BIG, ICON_SMALL] {
            let icon = unsafe {
                SendMessageW(
                    owner,
                    WM_GETICON,
                    Some(WPARAM(icon_kind as usize)),
                    Some(LPARAM(0)),
                )
            };
            if icon.0 != 0 {
                let _ = unsafe {
                    SendMessageW(
                        hwnd,
                        WM_SETICON,
                        Some(WPARAM(icon_kind as usize)),
                        Some(LPARAM(icon.0)),
                    )
                };
            }
        }
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(Some(0)).collect()
    }

    fn scaled(value: i32, dpi: u32) -> i32 {
        ((i64::from(value) * i64::from(dpi) + 48) / 96) as i32
    }

    fn r(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }

    fn colorref(color: Rgb) -> COLORREF {
        COLORREF(color.0 as u32 | ((color.1 as u32) << 8) | ((color.2 as u32) << 16))
    }

    unsafe fn state_ptr(hwnd: HWND) -> *mut State {
        unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State }
    }

    unsafe fn set_text(hwnd: HWND, text: &str) {
        unsafe {
            let _ = SetWindowTextW(hwnd, PCWSTR(wide(text).as_ptr()));
        }
    }

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        let state = unsafe { state_ptr(hwnd) };
        match msg {
            WM_ERASEBKGND => {
                let Some(state) = (unsafe { state.as_ref() }) else {
                    return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
                };
                let mut client = RECT::default();
                unsafe {
                    let _ = GetClientRect(hwnd, &mut client);
                    FillRect(HDC(wp.0 as *mut c_void), &client, state.background);
                }
                LRESULT(1)
            }
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let hdc = unsafe { BeginPaint(hwnd, &mut paint) };
                if let Some(state) = unsafe { state.as_ref() } {
                    let mut client = RECT::default();
                    unsafe {
                        let _ = GetClientRect(hwnd, &mut client);
                        FillRect(hdc, &client, state.background);
                    }
                }
                let _ = unsafe { EndPaint(hwnd, &paint) };
                LRESULT(0)
            }
            WM_CTLCOLORSTATIC => {
                let Some(state) = (unsafe { state.as_ref() }) else {
                    return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
                };
                let hdc = HDC(wp.0 as *mut c_void);
                let result = state.controls.handle_dark_ctl_color(hdc);
                let control = HWND(lp.0 as *mut c_void);
                let color = if control == state.detail {
                    palette::SECONDARY_TEXT
                } else if control == state.status && state.failed.is_some() {
                    palette::ERROR
                } else {
                    palette::PRIMARY_TEXT
                };
                unsafe {
                    let _ = SetBkMode(hdc, TRANSPARENT);
                    SetTextColor(hdc, colorref(color));
                }
                LRESULT(result.0)
            }
            WM_DRAWITEM => {
                let Some(state) = (unsafe { state.as_ref() }) else {
                    return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
                };
                if lp.0 != 0 {
                    let item = unsafe { &*(lp.0 as *const DRAWITEMSTRUCT) };
                    if item.CtlID == ID_PROGRESS as u32 {
                        unsafe { paint_progress(item, state) };
                        return LRESULT(1);
                    }
                }
                unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
            }
            WM_COMMAND => {
                let Some(state) = (unsafe { state.as_mut() }) else {
                    return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
                };
                let id = (wp.0 & 0xffff) as i32;
                let notification = ((wp.0 >> 16) & 0xffff) as u32;
                if notification == BN_CLICKED {
                    match id {
                        ID_RETRY => {
                            if state.failed.is_some() {
                                state.retry_requested = true;
                                let _ = unsafe { DestroyWindow(hwnd) };
                            }
                        }
                        ID_CLOSE => {
                            let _ = unsafe { DestroyWindow(hwnd) };
                        }
                        _ => {}
                    }
                }
                LRESULT(0)
            }
            WM_TIMER => {
                let Some(state) = (unsafe { state.as_mut() }) else {
                    return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
                };
                if wp.0 == TIMER_ID && state.scanning {
                    if unsafe { poll_scan_result(hwnd, state) } {
                        return LRESULT(0);
                    }
                    state.phase = (state.phase + 0.02).fract();
                    let _ = unsafe { InvalidateRect(Some(state.progress), None, false) };
                    let seconds = state.started.elapsed().as_secs();
                    if seconds != state.shown_seconds {
                        state.shown_seconds = seconds;
                        unsafe { set_text(state.status, &scanning_label(seconds)) };
                    }
                    if !state.owner.is_invalid()
                        && !unsafe { IsWindow(Some(state.owner)).as_bool() }
                    {
                        let _ = unsafe { DestroyWindow(hwnd) };
                    }
                }
                LRESULT(0)
            }
            WM_KEYDOWN => {
                let key = wp.0 as u16;
                let Some(state) = (unsafe { state.as_mut() }) else {
                    return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
                };
                if key == VK_ESCAPE.0 && state.failed.is_some() {
                    let _ = unsafe { DestroyWindow(hwnd) };
                    return LRESULT(0);
                }
                if key == VK_RETURN.0 && state.failed.is_some() {
                    state.retry_requested = true;
                    let _ = unsafe { DestroyWindow(hwnd) };
                    return LRESULT(0);
                }
                unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
            }
            WM_CLOSE => {
                let Some(state) = (unsafe { state.as_ref() }) else {
                    return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
                };
                // The scanner has no cancellation hook. Ignoring close keeps the
                // result attached to the still-visible Settings owner. Once a
                // failure is actionable, Close is available.
                if state.failed.is_some() {
                    let _ = unsafe { DestroyWindow(hwnd) };
                }
                LRESULT(0)
            }
            WM_SCAN_DONE => {
                let Some(state) = (unsafe { state.as_mut() }) else {
                    return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
                };
                let _ = unsafe { poll_scan_result(hwnd, state) };
                LRESULT(0)
            }
            WM_DESTROY => {
                let _ = unsafe { KillTimer(Some(hwnd), TIMER_ID) };
                LRESULT(0)
            }
            WM_NCDESTROY => {
                unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
                unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn elapsed_label_is_readable_at_each_scale() {
            assert_eq!(scanning_label(0), "Scanning installed apps…");
            assert_eq!(scanning_label(9), "Scanning installed apps… 9s");
            assert_eq!(scanning_label(65), "Scanning installed apps… 1m 05s");
        }

        #[test]
        fn progress_pill_stays_inside_the_track() {
            let (start, end) = pill_span(468.0, 10.0, 0.5);
            assert!(start >= -140.0);
            assert!(end - start <= 468.0);
            assert!(end - start >= 20.0);
        }

        #[test]
        fn progress_pill_clamps_invalid_phase() {
            let (start, end) = pill_span(200.0, 8.0, f32::NAN);
            assert!(start.is_finite());
            assert!(end.is_finite());
            assert!(end > start);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::screen_share_choices;

    #[test]
    fn screen_share_picker_hides_discord_and_listed_apps() {
        let processes = [
            ("Discord.exe", "Friends"),
            ("DiscordCanary.exe", "Canary"),
            ("obs64.exe", "OBS"),
            ("Spotify.exe", "Spotify"),
            ("game.exe", "Game"),
        ]
        .map(|(name, title)| (name.to_owned(), title.to_owned()));
        let choices = screen_share_choices(processes, &["spotify".to_owned()]);
        let names: Vec<_> = choices.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["obs64.exe", "game.exe"]);
    }
}
