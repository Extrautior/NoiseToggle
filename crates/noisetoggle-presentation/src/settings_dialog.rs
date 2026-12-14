//! Native modal shell for the settings dialog.
//!
//! The initial 980 x 660 client keeps a 210 px branded rail, a 770 x 584 page
//! host and a 60 px footer. The window is resizable; the content column keeps
//! its 770 px logical width and the footer follows the lower-right edge. Page
//! implementations own their controls while this shell paints cards, status and
//! typography.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};

use noisetoggle_config::ui_state::{self, SettingsWindowState};
use noisetoggle_core::settings_draft::SettingsDraft;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreatePen, CreateSolidBrush,
    DEFAULT_CHARSET, DeleteObject, EndPaint, FillRect, GetMonitorInfoW, HBRUSH, HDC, HFONT,
    HGDIOBJ, InvalidateRect, LineTo, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect,
    MonitorFromWindow, MoveToEx, OPAQUE, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID,
    RDW_ALLCHILDREN, RDW_INVALIDATE, RedrawWindow, ScreenToClient, SelectObject, SetBkColor,
    SetBkMode, SetTextColor, TRANSPARENT, UpdateWindow,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{
    DRAWITEMSTRUCT, ODS_DISABLED, ODS_FOCUS, ODS_SELECTED, WM_MOUSELEAVE,
};
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetFocus, IsWindowEnabled, SetActiveWindow, SetFocus, TME_LEAVE, TME_NONCLIENT,
    TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT,
};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    BS_OWNERDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_ID,
    GWLP_USERDATA, GetClassNameW, GetClientRect, GetDesktopWindow, GetDlgCtrlID, GetDlgItem,
    GetMessageW, GetParent, GetWindowLongPtrW, GetWindowRect, HMENU, HTCAPTION, HTCLIENT, HTCLOSE,
    HTMAXBUTTON, HTMINBUTTON, HTTOP, HTTOPLEFT, HTTOPRIGHT, HWND_TOP, ICON_BIG, ICON_SMALL,
    IDC_ARROW, IDC_HAND, IsDialogMessageW, IsWindow, IsZoomed, LoadCursorW, MINMAXINFO, MSG,
    MoveWindow, NCCALCSIZE_PARAMS, PostMessageW, RegisterClassW, SM_CXFRAME, SM_CXPADDEDBORDER,
    SM_CYFRAME, SW_HIDE, SW_SHOW, SW_SHOWNORMAL, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOZORDER, SendMessageW, SetCursor, SetForegroundWindow, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, TranslateMessage, UIS_CLEAR, UIS_SET, UISF_HIDEFOCUS,
    UnregisterClassW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_ACTIVATE, WM_CLOSE, WM_COMMAND,
    WM_CTLCOLORBTN, WM_CTLCOLORDLG, WM_CTLCOLOREDIT, WM_CTLCOLORLISTBOX, WM_CTLCOLORSCROLLBAR,
    WM_CTLCOLORSTATIC, WM_DPICHANGED, WM_DRAWITEM, WM_ERASEBKGND, WM_GETDLGCODE, WM_GETMINMAXINFO,
    WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCALCSIZE,
    WM_NCDESTROY, WM_NCHITTEST, WM_NCLBUTTONDOWN, WM_NCLBUTTONUP, WM_NCMOUSELEAVE, WM_NCMOUSEMOVE,
    WM_NULL, WM_PAINT, WM_SETCURSOR, WM_SETFOCUS, WM_SETFONT, WM_SETICON, WM_SIZE, WM_SYSKEYDOWN,
    WM_UPDATEUISTATE, WNDCLASSW, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS,
    WS_EX_APPWINDOW, WS_EX_CONTROLPARENT, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU,
    WS_TABSTOP, WS_THICKFRAME, WS_VISIBLE,
};
use windows::core::{BOOL, PCWSTR, w};

use crate::graphics_shapes::Graphics;
use crate::icon::AppIcon;
use crate::settings_apps::AppsPageGeometry;
use crate::settings_apps_native::{
    AppActions, AppsPage, CARDS as APP_CARDS, DIVIDERS as APP_DIVIDERS, page_rect as app_rect,
};
use crate::settings_controls::{
    ID_CARD_SECONDARY_STATIC, ID_CARD_STATIC, attach_label, focus_cues_visible,
    set_focus_cues_visible, set_text,
};
use crate::settings_general::rect;
use crate::settings_general::{GENERAL_PAGE, Rect, Rgb, palette, scale};
use crate::settings_general_native::{DEFAULT_HOTKEY, GeneralPage, ID_HOTKEY};
use crate::settings_integrations::IntegrationActions;
use crate::settings_integrations_native::{
    CARDS as INTEGRATION_CARDS, ID_DOT_FAINT as ID_INT_DOT_FAINT,
    ID_DOT_SUCCESS as ID_INT_DOT_SUCCESS, ID_DOT_WARNING as ID_INT_DOT_WARNING,
    ID_INFO as ID_INT_INFO, ID_RESULT_ERROR as ID_INT_RESULT_ERROR,
    ID_RESULT_SUCCESS as ID_INT_RESULT_SUCCESS, IntegrationsPage,
    SUBTITLE as INTEGRATIONS_SUBTITLE, TITLE as INTEGRATIONS_TITLE,
};
use crate::settings_paint::{self, WidgetKind};
use crate::settings_updates::UpdateActions;
use crate::settings_updates_native::{
    CARDS as UPDATES_CARDS, ID_NOTES as ID_UPDATES_NOTES, ID_PENDING as ID_UPDATES_PENDING,
    ID_STATUS_ERROR as ID_UPDATES_STATUS_ERROR, SUBTITLE as UPDATES_SUBTITLE,
    TITLE as UPDATES_TITLE, UpdatesPage,
};
use crate::settings_wave::{PAGE_SUBTITLE as WAVE_SUBTITLE, PAGE_TITLE as WAVE_TITLE};
use crate::settings_wave_native::{
    CARDS as WAVE_CARDS, DIVIDERS as WAVE_DIVIDERS, NUMBER_FIELDS as WAVE_NUMBER_FIELDS, WavePage,
};
use crate::ui_icons::{Icon, draw_icon};

const CLIENT_WIDTH: i32 = 980;
// The Wave Link page adds a HUD theme section below the tuning rows; the
// default window grows to show it, while the minimum stays small enough for
// laptop work areas (the page simply clips rather than refusing to shrink).
const CLIENT_HEIGHT: i32 = 908;
const MIN_CLIENT_WIDTH: i32 = 980;
const MIN_CLIENT_HEIGHT: i32 = 760;
const TITLE_BAR_HEIGHT: i32 = 44;
const WINDOW_BUTTON_WIDTH: i32 = 46;
const SIDEBAR_WIDTH: i32 = 210;
const PAGE_X: i32 = 210;
const PAGE_Y: i32 = 60;
const PAGE_MIN_WIDTH: i32 = 770;
const PAGE_WIDTH: i32 = 770;
const PAGE_HEIGHT: i32 = 788;
const FOOTER_HEIGHT: i32 = 60;
const FOOTER_BUTTON_WIDTH: i32 = 88;
const FOOTER_BUTTON_HEIGHT: i32 = 38;
const FOOTER_GAP: i32 = 10;
const STATUS_X: i32 = 28;
const STATUS_Y: i32 = 100;
const STATUS_WIDTH: i32 = 714;
const STATUS_HEIGHT: i32 = 56;
const STATUS_TEXT_X: i32 = 96;
const STATUS_TITLE_Y: i32 = 108;
const STATUS_DETAIL_Y: i32 = 129;
const STATUS_TEXT_WIDTH: i32 = 620;

const ID_NAV_GENERAL: u16 = 3001;
const ID_NAV_APPS: u16 = 3002;
const ID_NAV_WAVE: u16 = 3003;
const ID_APPLY: u16 = 3004;
const ID_CANCEL: u16 = 3005;
const ID_NAV_INTEGRATIONS: u16 = 3006;
const ID_NAV_UPDATES: u16 = 3007;
const ID_ERROR: i32 = 3010;

const BN_CLICKED: u16 = 0;
const NAV_IDS: [u16; 5] = [
    ID_NAV_GENERAL,
    ID_NAV_APPS,
    ID_NAV_WAVE,
    ID_NAV_INTEGRATIONS,
    ID_NAV_UPDATES,
];
const NAV_LABELS: [&str; 5] = [
    "General",
    "App rules",
    "Wave Link",
    "Integrations",
    "Updates",
];
const PAGE_COUNT: usize = 5;

static CLASS_SEQUENCE: AtomicU32 = AtomicU32::new(0);

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn colorref(rgb: Rgb) -> COLORREF {
    COLORREF(rgb.0 as u32 | ((rgb.1 as u32) << 8) | ((rgb.2 as u32) << 16))
}

fn font(dpi: u32, tenths_points: i32, weight: i32) -> HFONT {
    create_font(dpi, tenths_points, weight, false)
}

fn create_font(dpi: u32, tenths_points: i32, weight: i32, ceiling: bool) -> HFONT {
    let face = wide("Segoe UI Variable Text");
    let numerator = tenths_points * dpi as i32;
    let pixels = if ceiling {
        (numerator + 719) / 720
    } else {
        (numerator + 360) / 720
    };
    let height = -pixels.max(1);
    unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            PCWSTR(face.as_ptr()),
        )
    }
}

struct Fonts {
    form: HFONT,
    nav: HFONT,
    button: HFONT,
    header_title: HFONT,
    header_subtitle: HFONT,
    page_title: HFONT,
    page_subtitle: HFONT,
    status_title: HFONT,
    status_detail: HFONT,
}

impl Fonts {
    fn new(dpi: u32) -> Self {
        Self {
            form: font(dpi, 95, 400),
            nav: font(dpi, 100, 400),
            button: font(dpi, 90, 400),
            header_title: font(dpi, 110, 600),
            header_subtitle: font(dpi, 95, 400),
            page_title: font(dpi, 150, 600),
            page_subtitle: font(dpi, 95, 400),
            status_title: font(dpi, 100, 600),
            status_detail: font(dpi, 90, 400),
        }
    }

    fn all(&self) -> [HFONT; 9] {
        [
            self.form,
            self.nav,
            self.button,
            self.header_title,
            self.header_subtitle,
            self.page_title,
            self.page_subtitle,
            self.status_title,
            self.status_detail,
        ]
    }
}

#[derive(Clone, Copy)]
struct Brushes {
    background: HBRUSH,
    sidebar: HBRUSH,
    card: HBRUSH,
    input: HBRUSH,
    border: HBRUSH,
    status: HBRUSH,
}

impl Brushes {
    fn new() -> Self {
        let brush = |rgb| unsafe { CreateSolidBrush(colorref(rgb)) };
        Self {
            background: brush(palette::BACKGROUND),
            sidebar: brush(palette::SIDEBAR),
            card: brush(palette::CARD),
            input: brush(palette::INPUT),
            border: brush(palette::BORDER),
            status: brush(palette::STATUS),
        }
    }

    fn all(&self) -> [HBRUSH; 6] {
        [
            self.background,
            self.sidebar,
            self.card,
            self.input,
            self.border,
            self.status,
        ]
    }
}

struct Assets {
    fonts: Fonts,
    brushes: Brushes,
}

impl Assets {
    fn new(dpi: u32) -> Self {
        Self {
            fonts: Fonts::new(dpi),
            brushes: Brushes::new(),
        }
    }
}

impl Drop for Assets {
    fn drop(&mut self) {
        unsafe {
            for font in self.fonts.all() {
                if !font.0.is_null() {
                    let _ = DeleteObject(HGDIOBJ(font.0));
                }
            }
            for brush in self.brushes.all() {
                if !brush.0.is_null() {
                    let _ = DeleteObject(HGDIOBJ(brush.0));
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsStatus {
    pub mode: String,
    pub hotkey: String,
    pub wave_link: String,
    pub audio_notice: String,
    /// The noise-removal provider is available on this machine.
    pub provider_available: bool,
    /// A toggle or apply operation is in flight.
    pub busy: bool,
    /// An app rule is currently active for this process.
    pub active_game_process: Option<String>,
    /// A saved rule is holding its transition state.
    pub pre_game_state: Option<String>,
}

impl Default for SettingsStatus {
    fn default() -> Self {
        Self {
            mode: String::new(),
            hotkey: String::new(),
            wave_link: String::new(),
            audio_notice: String::new(),
            // Without live host status the preference stays editable.
            provider_available: true,
            busy: false,
            active_game_process: None,
            pre_game_state: None,
        }
    }
}

impl SettingsStatus {
    /// Mirrors `tray_items::use_icue_enabled` plus provider availability.
    pub fn icue_enabled(&self) -> bool {
        self.provider_available
            && !self.busy
            && self.active_game_process.is_none()
            && self.pre_game_state.is_none()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WindowButton {
    Minimize,
    Maximize,
    Close,
}

#[derive(Clone, Copy)]
struct PageStatusControls {
    title: HWND,
    detail: HWND,
}

#[derive(Default)]
struct PageStatusCache {
    title: String,
    detail: String,
    icon: Option<Icon>,
}

#[derive(Default)]
struct StatusCache {
    pages: [PageStatusCache; 3],
}

struct State {
    draft: SettingsDraft,
    /// The last applied/initial snapshot; Apply is disabled while equal.
    baseline: SettingsDraft,
    actions: Rc<dyn AppActions>,
    general: GeneralPage,
    apps: AppsPage,
    wave: WavePage,
    integrations_page: IntegrationsPage,
    updates: UpdatesPage,
    on_dirty: Option<Rc<dyn Fn(bool)>>,
    dirty: bool,
    pages: [HWND; PAGE_COUNT],
    nav: [HWND; PAGE_COUNT],
    apply: HWND,
    cancel: HWND,
    error: HWND,
    selected: usize,
    hovered: Option<HWND>,
    pending_applies: Vec<SettingsDraft>,
    status_texts: [PageStatusControls; 3],
    status_cache: StatusCache,
    assets: Assets,
    _icon: AppIcon,
}

// Native child controls request colors synchronously, including during commands
// that hold a mutable borrow of State.
struct PaintContext {
    // The owning Assets in WindowState::state keep these handles alive.
    brushes: Brushes,
    pages: [HWND; PAGE_COUNT],
    error: HWND,
    header_title: HWND,
    header_subtitle: HWND,
    page_subtitles: Vec<HWND>,
    status_texts: [PageStatusControls; 3],
    status_icons: [Cell<Icon>; 3],
    window_hover: Cell<Option<WindowButton>>,
    window_pressed: Cell<Option<WindowButton>>,
    maximized: Cell<bool>,
}

struct WindowState {
    state: RefCell<State>,
    paint: PaintContext,
    status: RefCell<Box<dyn FnMut() -> SettingsStatus>>,
}

struct ClassRegistration {
    name: Vec<u16>,
    instance: HINSTANCE,
}

impl Drop for ClassRegistration {
    fn drop(&mut self) {
        unsafe {
            let _ = UnregisterClassW(PCWSTR(self.name.as_ptr()), Some(self.instance));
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

struct OwnerModalGuard {
    owner: HWND,
    active: bool,
    restore: bool,
}

impl OwnerModalGuard {
    fn new(owner: HWND) -> Self {
        let active = !owner.is_invalid() && unsafe { IsWindow(Some(owner)).as_bool() };
        let restore = active && unsafe { IsWindowEnabled(owner).as_bool() };
        if restore {
            unsafe {
                let _ = EnableWindow(owner, false);
            }
        }
        Self {
            owner,
            active,
            restore,
        }
    }
}

impl Drop for OwnerModalGuard {
    fn drop(&mut self) {
        if self.restore && unsafe { IsWindow(Some(self.owner)).as_bool() } {
            unsafe {
                let _ = EnableWindow(self.owner, true);
            }
        }
    }
}

fn register_class(
    instance: HINSTANCE,
    prefix: &str,
    proc: windows::Win32::UI::WindowsAndMessaging::WNDPROC,
) -> Result<ClassRegistration, String> {
    let sequence = CLASS_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let name = wide(&format!("NoiseToggle.{prefix}.{sequence}"));
    let class = WNDCLASSW {
        lpfnWndProc: proc,
        hInstance: instance,
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(),
        lpszClassName: PCWSTR(name.as_ptr()),
        ..Default::default()
    };
    if unsafe { RegisterClassW(&class) } == 0 {
        return Err(format!("unable to register the {prefix} window class"));
    }
    Ok(ClassRegistration { name, instance })
}

unsafe fn create_child(
    parent: HWND,
    class: PCWSTR,
    text: &str,
    style: WINDOW_STYLE,
    ex_style: WINDOW_EX_STYLE,
    bounds: Rect,
    id: Option<i32>,
) -> Result<HWND, String> {
    let bounds = bounds.at_dpi(unsafe { GetDpiForWindow(parent) }.max(96));
    let text = wide(text);
    let menu = id.map(|id| HMENU(id as isize as *mut c_void));
    unsafe {
        CreateWindowExW(
            ex_style,
            class,
            PCWSTR(text.as_ptr()),
            style,
            bounds.x,
            bounds.y,
            bounds.w,
            bounds.h,
            Some(parent),
            menu,
            None,
            None,
        )
        .map_err(|error| error.message())
    }
}

unsafe fn label(parent: HWND, text: &str, bounds: Rect, label_font: HFONT) -> Result<HWND, String> {
    let hwnd = unsafe {
        create_child(
            parent,
            w!("STATIC"),
            text,
            WS_CHILD | WS_VISIBLE,
            WINDOW_EX_STYLE(0),
            bounds,
            Some(-1),
        )
    }?;
    unsafe {
        SendMessageW(
            hwnd,
            WM_SETFONT,
            Some(WPARAM(label_font.0 as usize)),
            Some(LPARAM(1)),
        );
    }
    attach_label(hwnd);
    Ok(hwnd)
}

unsafe fn owner_draw_button(
    parent: HWND,
    text: &str,
    bounds: Rect,
    id: u16,
    button_font: HFONT,
) -> Result<HWND, String> {
    let hwnd = unsafe {
        create_child(
            parent,
            w!("BUTTON"),
            text,
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32),
            WINDOW_EX_STYLE(0),
            bounds,
            Some(id as i32),
        )
    }?;
    unsafe {
        SendMessageW(
            hwnd,
            WM_SETFONT,
            Some(WPARAM(button_font.0 as usize)),
            Some(LPARAM(1)),
        );
    }
    Ok(hwnd)
}

unsafe fn page_window(parent: HWND, class: PCWSTR, bounds: Rect) -> Result<HWND, String> {
    let bounds = bounds.at_dpi(unsafe { GetDpiForWindow(parent) }.max(96));
    unsafe {
        CreateWindowExW(
            WS_EX_CONTROLPARENT,
            class,
            w!(""),
            WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
            bounds.x,
            bounds.y,
            bounds.w,
            bounds.h,
            Some(parent),
            None,
            None,
            None,
        )
        .map_err(|error| error.message())
    }
}

fn fill(hdc: HDC, rect: RECT, brush: HBRUSH) {
    unsafe {
        let _ = FillRect(hdc, &rect, brush);
    }
}

fn shell_paint(hwnd: HWND, hdc: HDC, paint: &PaintContext) {
    let mut client = RECT::default();
    if unsafe { GetClientRect(hwnd, &mut client) }.is_err() {
        return;
    }
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let brushes = &paint.brushes;
    fill(hdc, client, brushes.background);
    fill(
        hdc,
        RECT {
            left: 0,
            top: 0,
            right: scale(SIDEBAR_WIDTH, dpi),
            bottom: client.bottom,
        },
        brushes.sidebar,
    );
    fill(
        hdc,
        RECT {
            left: scale(PAGE_X, dpi) - 1,
            top: 0,
            right: scale(PAGE_X, dpi),
            bottom: client.bottom,
        },
        brushes.border,
    );

    // Integrated title band: brand glyph and custom window buttons.
    let title_height = scale(TITLE_BAR_HEIGHT, dpi);
    fill(
        hdc,
        RECT {
            left: 0,
            top: 0,
            right: client.right,
            bottom: title_height,
        },
        brushes.background,
    );
    let mark = scale(20, dpi);
    draw_icon(
        hdc,
        rect(scale(14, dpi), (title_height - mark) / 2, mark, mark),
        Icon::Brand,
        palette::SECONDARY_TEXT.argb(),
    );

    let maximized = unsafe { IsZoomed(hwnd).as_bool() };
    paint.maximized.set(maximized);
    let button_width = scale(WINDOW_BUTTON_WIDTH, dpi);
    let hover = paint.window_hover.get();
    let pressed = paint.window_pressed.get();
    let mut right = client.right;
    for button in [
        WindowButton::Close,
        WindowButton::Maximize,
        WindowButton::Minimize,
    ] {
        let bounds = RECT {
            left: right - button_width,
            top: 0,
            right,
            bottom: title_height,
        };
        paint_window_button(hdc, bounds, button, maximized, hover, pressed, dpi);
        right -= button_width;
    }

    fill(
        hdc,
        RECT {
            left: 0,
            top: title_height - 1,
            right: client.right,
            bottom: title_height,
        },
        brushes.border,
    );
    fill(
        hdc,
        RECT {
            left: scale(SIDEBAR_WIDTH, dpi),
            top: client.bottom - scale(FOOTER_HEIGHT, dpi),
            right: client.right,
            bottom: client.bottom - scale(FOOTER_HEIGHT, dpi) + 1,
        },
        brushes.border,
    );
}

fn paint_window_button(
    hdc: HDC,
    bounds: RECT,
    button: WindowButton,
    maximized: bool,
    hover: Option<WindowButton>,
    pressed: Option<WindowButton>,
    dpi: u32,
) {
    let is_hover = hover == Some(button);
    let is_pressed = pressed == Some(button);
    if is_hover {
        let fill_colour = match (button, is_pressed) {
            (WindowButton::Close, true) => muted_colour(palette::CLOSE_HOVER, palette::WINDOW),
            (WindowButton::Close, false) => palette::CLOSE_HOVER,
            (_, true) => palette::SELECTED,
            (_, false) => palette::HOVER,
        };
        let brush = unsafe { CreateSolidBrush(colorref(fill_colour)) };
        if !brush.0.is_null() {
            unsafe {
                let _ = FillRect(hdc, &bounds, brush);
                let _ = DeleteObject(HGDIOBJ(brush.0));
            }
        }
    }
    let colour = if is_hover {
        palette::PRIMARY_TEXT
    } else {
        palette::SECONDARY_TEXT
    };
    let pen = unsafe { CreatePen(PS_SOLID, scale(1, dpi).max(1), colorref(colour)) };
    if pen.0.is_null() {
        return;
    }
    let previous = unsafe { SelectObject(hdc, HGDIOBJ(pen.0)) };
    let cx = (bounds.left + bounds.right) / 2;
    let cy = (bounds.top + bounds.bottom) / 2;
    let reach = scale(5, dpi);
    let glyph = |x1: i32, y1: i32, x2: i32, y2: i32| unsafe {
        let _ = MoveToEx(hdc, x1, y1, None);
        let _ = LineTo(hdc, x2, y2);
    };
    match button {
        WindowButton::Minimize => glyph(cx - reach, cy, cx + reach, cy),
        WindowButton::Maximize if maximized => {
            let off = scale(2, dpi);
            let size = scale(4, dpi);
            for (ox, oy, w, h) in [
                (-off, off, size * 2, size * 2),
                (off, -off, size * 2, size * 2),
            ] {
                let left = cx + ox - size;
                let top = cy + oy - size;
                let right = left + w;
                let bottom = top + h;
                glyph(left, top, right, top);
                glyph(right, top, right, bottom);
                glyph(right, bottom, left, bottom);
                glyph(left, bottom, left, top);
            }
        }
        WindowButton::Maximize => {
            let r = scale(5, dpi);
            glyph(cx - r, cy - r, cx + r, cy - r);
            glyph(cx + r, cy - r, cx + r, cy + r);
            glyph(cx + r, cy + r, cx - r, cy + r);
            glyph(cx - r, cy + r, cx - r, cy - r);
        }
        WindowButton::Close => {
            let r = scale(4, dpi);
            glyph(cx - r, cy - r, cx + r, cy + r);
            glyph(cx + r, cy - r, cx - r, cy + r);
        }
    }
    if !previous.is_invalid() {
        unsafe {
            SelectObject(hdc, previous);
        }
    }
    unsafe {
        let _ = DeleteObject(HGDIOBJ(pen.0));
    }
}

fn muted_colour(color: Rgb, toward: Rgb) -> Rgb {
    fn mix(high: u8, low: u8) -> u8 {
        ((u16::from(high) * 3 + u16::from(low)) / 4) as u8
    }
    Rgb(
        mix(color.0, toward.0),
        mix(color.1, toward.1),
        mix(color.2, toward.2),
    )
}

/// Left/right and bottom frame thickness for the integrated title bar. The
/// top frame is reclaimed as client space.
fn frame_metrics(hwnd: HWND) -> (i32, i32) {
    unsafe {
        let dpi = GetDpiForWindow(hwnd).max(96);
        let padded = GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
        (
            GetSystemMetricsForDpi(SM_CXFRAME, dpi) + padded,
            GetSystemMetricsForDpi(SM_CYFRAME, dpi) + padded,
        )
    }
}

fn frame_metrics_for_dpi(dpi: u32) -> (i32, i32) {
    unsafe {
        let dpi = dpi.max(96);
        let padded = GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
        (
            GetSystemMetricsForDpi(SM_CXFRAME, dpi) + padded,
            GetSystemMetricsForDpi(SM_CYFRAME, dpi) + padded,
        )
    }
}

fn window_button_from_hit(hit: isize) -> Option<WindowButton> {
    if hit == HTMINBUTTON as isize {
        Some(WindowButton::Minimize)
    } else if hit == HTMAXBUTTON as isize {
        Some(WindowButton::Maximize)
    } else if hit == HTCLOSE as isize {
        Some(WindowButton::Close)
    } else {
        None
    }
}

fn invalidate_title_bar(hwnd: HWND) {
    let mut client = RECT::default();
    if unsafe { GetClientRect(hwnd, &mut client) }.is_err() {
        return;
    }
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let bounds = RECT {
        left: 0,
        top: 0,
        right: client.right,
        bottom: scale(TITLE_BAR_HEIGHT, dpi),
    };
    unsafe {
        let _ = InvalidateRect(Some(hwnd), Some(&bounds), true);
    }
}

const HOVER_SUBCLASS_ID: usize = 1;

// `ModernButton` and `NavigationButton` repaint from `OnMouseEnter`/`OnMouseLeave`,
// so hover is tracked per control instead of being inferred from the pressed state
// that `WM_DRAWITEM` happens to report.
fn request_mouse_leave(hwnd: HWND) {
    let mut track = TRACKMOUSEEVENT {
        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_LEAVE,
        hwndTrack: hwnd,
        dwHoverTime: 0,
    };
    unsafe {
        let _ = TrackMouseEvent(&mut track);
    }
}

fn repaint(hwnd: HWND) {
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

/// Shows or hides focus cues for the window and all of its children.
fn set_focus_cues(hwnd: HWND, visible: bool) {
    set_focus_cues_visible(visible);
    let action = if visible { UIS_CLEAR } else { UIS_SET };
    let wparam = ((UISF_HIDEFOCUS as usize) << 16) | action as usize;
    unsafe {
        let _ = SendMessageW(
            hwnd,
            WM_UPDATEUISTATE,
            Some(WPARAM(wparam)),
            Some(LPARAM(0)),
        );
        let _ = RedrawWindow(Some(hwnd), None, None, RDW_INVALIDATE | RDW_ALLCHILDREN);
    }
}

fn hover_enter(root: HWND, button: HWND) {
    let Some(cell) = (unsafe { state_cell(root) }) else {
        return;
    };
    let Ok(mut state) = cell.try_borrow_mut() else {
        return;
    };
    if state.hovered == Some(button) {
        return;
    }
    let previous = state.hovered.replace(button);
    if let Some(previous) = previous {
        repaint(previous);
    }
    repaint(button);
}

fn hover_leave(root: HWND, button: HWND) {
    if let Some(cell) = unsafe { state_cell(root) }
        && let Ok(mut state) = cell.try_borrow_mut()
    {
        // A leave from the control that was just exited must not clear the hover
        // that the next control has already reported.
        if state.hovered == Some(button) {
            state.hovered = None;
        }
    }
    repaint(button);
}

unsafe extern "system" fn hover_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _id: usize,
    refdata: usize,
) -> LRESULT {
    let root = HWND(refdata as *mut c_void);
    match msg {
        WM_MOUSEMOVE => {
            request_mouse_leave(hwnd);
            hover_enter(root, hwnd);
        }
        WM_MOUSELEAVE => hover_leave(root, hwnd),
        WM_SETCURSOR => {
            if (lp.0 & 0xFFFF) as u32 == HTCLIENT
                && let Ok(hand) = unsafe { LoadCursorW(None, IDC_HAND) }
            {
                unsafe {
                    SetCursor(Some(hand));
                }
                return LRESULT(1);
            }
        }
        WM_NCDESTROY => unsafe {
            let _ = RemoveWindowSubclass(hwnd, Some(hover_subclass_proc), HOVER_SUBCLASS_ID);
        },
        _ => {}
    }
    unsafe { DefSubclassProc(hwnd, msg, wp, lp) }
}

unsafe fn track_hover(button: HWND, root: HWND) {
    unsafe {
        let _ = SetWindowSubclass(
            button,
            Some(hover_subclass_proc),
            HOVER_SUBCLASS_ID,
            root.0 as usize,
        );
    }
}

fn draw_item(item: &DRAWITEMSTRUCT, state: &State) {
    let bounds = Rect {
        x: item.rcItem.left,
        y: item.rcItem.top,
        w: item.rcItem.right - item.rcItem.left,
        h: item.rcItem.bottom - item.rcItem.top,
    };
    let interaction = settings_paint::InteractionState {
        hovered: state.hovered == Some(item.hwndItem),
        focused: (item.itemState.0 & ODS_FOCUS.0 != 0 || unsafe { GetFocus() } == item.hwndItem)
            && focus_cues_visible(item.hwndItem),
        pressed: item.itemState.0 & ODS_SELECTED.0 != 0,
        disabled: item.itemState.0 & ODS_DISABLED.0 != 0,
    };

    if item.hwndItem == state.apply || item.hwndItem == state.cancel {
        let primary = item.hwndItem == state.apply;
        // The source buttons inherit the footer's Background; the rounded fill
        // leaves those pixels visible at the corners.
        fill(item.hDC, item.rcItem, state.assets.brushes.background);
        let _ = settings_paint::draw_button(
            item.hDC,
            bounds,
            if primary { "Apply" } else { "Cancel" },
            primary,
            interaction,
        );
        return;
    }

    if let Some(index) = state.wave.theme_button_index(item.hwndItem) {
        state.wave.paint_theme_card(
            item.hDC,
            bounds,
            index,
            interaction,
            state.wave.is_selected(index),
        );
        return;
    }

    let Some(index) = state.nav.iter().position(|nav| *nav == item.hwndItem) else {
        return;
    };
    fill(item.hDC, item.rcItem, state.assets.brushes.sidebar);
    let _ = settings_paint::draw_navigation(
        item.hDC,
        bounds,
        NAV_LABELS[index],
        Some(page_icon(index)),
        state.selected == index,
        interaction,
    );
}

fn select_page(state: &mut State, index: usize) {
    if index >= state.pages.len() {
        return;
    }
    state.selected = index;
    unsafe {
        for (page_index, &page) in state.pages.iter().enumerate() {
            let _ = ShowWindow(
                page,
                if page_index == index {
                    SW_SHOW
                } else {
                    SW_HIDE
                },
            );
        }
        let _ = SetWindowPos(
            state.pages[index],
            Some(HWND_TOP),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        for &nav in &state.nav {
            let _ = InvalidateRect(Some(nav), None, true);
        }
    }
    // Detection runs when the page is shown, never on a timer.
    if index == 3 {
        state.integrations_page.on_shown();
    }
    if index == 4 {
        state.updates.on_shown();
    }
}

/// Reads every page into a copy of the draft without touching control text.
fn read_draft(state: &State) -> Result<SettingsDraft, String> {
    let mut next = state.draft.clone();
    state.general.read(&mut next)?;
    state.apps.read(&mut next)?;
    state.wave.read(&mut next)?;
    state.integrations_page.read(&mut next)?;
    Ok(next)
}

fn commit(state: &mut State) -> Result<SettingsDraft, String> {
    let next = read_draft(state)?;
    state.draft = next.clone();
    Ok(next)
}

/// Disables Apply until the edited draft differs from the last applied state.
fn sync_apply_enabled(state: &mut State) {
    let enabled = read_draft(state)
        .map(|draft| !settings_equal(&draft, &state.baseline))
        .unwrap_or(true);
    unsafe {
        if IsWindowEnabled(state.apply).as_bool() != enabled {
            let _ = EnableWindow(state.apply, enabled);
            // Owner-drawn: repaint so the silver primary / disabled look
            // follows the enabled state immediately.
            let _ = InvalidateRect(Some(state.apply), None, false);
        }
    }
    if state.dirty != enabled {
        state.dirty = enabled;
        if let Some(callback) = &state.on_dirty {
            callback(enabled);
        }
    }
}

/// True while another page holds edits that Apply has not saved yet.
///
/// The Updates page consults this before restarting for an update: an install
/// must never silently discard an unsaved draft.
pub(crate) fn has_unapplied_changes(root: HWND) -> bool {
    if root.is_invalid() {
        return false;
    }
    match unsafe { GetDlgItem(Some(root), ID_APPLY as i32) } {
        Ok(apply) => unsafe { IsWindowEnabled(apply).as_bool() },
        Err(_) => false,
    }
}

/// Compares only persisted values; the process/action editor text is UI state.
fn settings_equal(left: &SettingsDraft, right: &SettingsDraft) -> bool {
    left.hotkey == right.hotkey
        && left.start_with_windows == right.start_with_windows
        && left.use_icue_broadcast == right.use_icue_broadcast
        && left.auto_switch_for_games == right.auto_switch_for_games
        && left.rules == right.rules
        && left.wave_link == right.wave_link
        && left.screen_share == right.screen_share
}

fn request_apply(state: &mut State) {
    if !unsafe { IsWindowEnabled(state.apply).as_bool() } {
        return;
    }
    match commit(state) {
        Ok(next) => {
            state.baseline = next.clone();
            state.pending_applies.push(next);
            set_text(state.error, "");
            sync_apply_enabled(state);
            wake_dialog_loop();
        }
        Err(message) => set_text(state.error, &message),
    }
}

fn close_dialog(hwnd: HWND) {
    remember_window_state(hwnd);
    let _ = unsafe { DestroyWindow(hwnd) };
    wake_dialog_loop();
}

fn remember_window_state(hwnd: HWND) {
    let Some(path) = ui_state::default_path() else {
        return;
    };
    let mut bounds = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut bounds) }.is_err() {
        return;
    }
    let selected = unsafe { window_state(hwnd) }
        .and_then(|window| window.state.try_borrow().ok().map(|state| state.selected))
        .unwrap_or(0);
    let state = SettingsWindowState {
        left: bounds.left,
        top: bounds.top,
        width: bounds.right - bounds.left,
        height: bounds.bottom - bounds.top,
        last_page: selected,
    };
    let _ = state.save(&path);
}

fn wake_dialog_loop() {
    // Sent button messages can run while GetMessage is waiting. Post a thread
    // message that survives destruction of the settings window.
    let _ = unsafe { PostMessageW(None, WM_NULL, WPARAM(0), LPARAM(0)) };
}

unsafe fn state_cell(hwnd: HWND) -> Option<&'static RefCell<State>> {
    unsafe { window_state(hwnd) }.map(|window| &window.state)
}

unsafe fn window_state(hwnd: HWND) -> Option<&'static WindowState> {
    let pointer = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const WindowState;
    unsafe { pointer.as_ref() }
}

const GENERAL_CARDS: &[Rect] = &[
    rect(28, 172, 714, 88),
    rect(28, 276, 714, 84),
    rect(28, 376, 714, 104),
];

fn page_icon(index: usize) -> Icon {
    match index {
        1 => Icon::Rules,
        2 => Icon::Wave,
        3 => Icon::Download,
        4 => Icon::Restore,
        _ => Icon::General,
    }
}

fn page_status_texts(
    index: usize,
    status: &SettingsStatus,
    auto_switch: bool,
    draft_hotkey: &str,
) -> (String, String, Icon) {
    match index {
        1 => {
            let (title, detail) = if auto_switch {
                (
                    "Automatic switching enabled",
                    "Saved rules will be applied while matching apps are running.",
                )
            } else {
                (
                    "Automatic switching off",
                    "Switch modes from the tray or with the global hotkey.",
                )
            };
            (title.into(), detail.into(), Icon::Rules)
        }
        2 => {
            let title = if status.wave_link.trim().is_empty() {
                "Wave Link wheel status unavailable".to_owned()
            } else {
                status.wave_link.clone()
            };
            (title, String::new(), Icon::Broadcast)
        }
        _ => {
            let hotkey = if !status.hotkey.trim().is_empty() {
                status.hotkey.as_str()
            } else if !draft_hotkey.trim().is_empty() {
                draft_hotkey
            } else {
                DEFAULT_HOTKEY
            };
            let notice = status.audio_notice.trim();
            let (title, detail) = if let Some(process) = notice.strip_prefix("Game: ") {
                (format!("App rule active ({hotkey})"), process.to_owned())
            } else if status.mode.trim().is_empty() {
                (format!("Mode unavailable ({hotkey})"), notice.to_owned())
            } else {
                let detail = if notice.is_empty() {
                    format!("Using {} mode.", status.mode)
                } else {
                    notice.to_owned()
                };
                (format!("{} ({hotkey})", status.mode), detail)
            };
            let icon = if status.mode == "Krisp" {
                Icon::Krisp
            } else {
                Icon::Broadcast
            };
            (title, detail, icon)
        }
    }
}

fn refresh_status(window: &WindowState) {
    let status = (window.status.borrow_mut())();
    let Ok(mut state) = window.state.try_borrow_mut() else {
        return;
    };
    // The iCUE preference follows the tray gating regardless of the open page.
    state.general.set_icue_enabled(status.icue_enabled());
    let index = state.selected;
    if index >= 3 {
        return;
    }
    let auto_switch = state.apps.auto_switch_enabled();
    let (title, detail, icon) = page_status_texts(index, &status, auto_switch, &state.draft.hotkey);
    let handles = state.status_texts[index];
    let (title_changed, detail_changed, icon_changed) = {
        let cache = &state.status_cache.pages[index];
        (
            cache.title != title,
            cache.detail != detail,
            cache.icon != Some(icon),
        )
    };
    if title_changed {
        set_text(handles.title, &title);
        state.status_cache.pages[index].title = title;
    }
    if detail_changed {
        set_text(handles.detail, &detail);
        state.status_cache.pages[index].detail = detail;
    }
    if icon_changed {
        state.status_cache.pages[index].icon = Some(icon);
        window.paint.status_icons[index].set(icon);
    }
    if title_changed || detail_changed || icon_changed {
        repaint(state.pages[index]);
    }
}

/// Pulls a fresh updater snapshot while the Updates page is visible. Called
/// after updater wake-up messages and when the page is selected; never on a
/// timer.
fn refresh_updates(window: &WindowState) {
    let Ok(mut state) = window.state.try_borrow_mut() else {
        return;
    };
    if state.selected == 4 {
        state.updates.on_shown();
    }
}

fn paint_status_strip(hdc: HDC, dpi: u32, icon: Icon, _brushes: &Brushes) {
    let strip = rect(STATUS_X, STATUS_Y, STATUS_WIDTH, STATUS_HEIGHT).at_dpi(dpi);
    if let Ok(graphics) = unsafe { Graphics::from_hdc(hdc) } {
        let radius = 8.0 * dpi as f32 / 96.0;
        let _ = graphics.fill_rounded(
            palette::STATUS.argb(),
            strip.x as f32,
            strip.y as f32,
            strip.w as f32,
            strip.h as f32,
            radius,
        );
    }
    let icon_size = scale(22, dpi);
    draw_icon(
        hdc,
        rect(
            scale(46, dpi),
            strip.y + (strip.h - icon_size) / 2,
            icon_size,
            icon_size,
        ),
        icon,
        palette::SECONDARY_TEXT.argb(),
    );
}

fn paint_page(hwnd: HWND, parent: HWND, hdc: HDC) {
    let Some(window) = (unsafe { window_state(parent) }) else {
        return;
    };
    let Some(index) = window.paint.pages.iter().position(|&page| page == hwnd) else {
        return;
    };
    let mut bounds = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut bounds) };
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    fill(hdc, bounds, window.paint.brushes.background);
    if index < 3 {
        paint_status_strip(
            hdc,
            dpi,
            window.paint.status_icons[index].get(),
            &window.paint.brushes,
        );
    }
    match index {
        0 => {
            for &card in GENERAL_CARDS {
                let _ = settings_paint::draw(hdc, card.at_dpi(dpi), WidgetKind::SettingsCard);
            }
        }
        1 => {
            for &card in APP_CARDS {
                let _ =
                    settings_paint::draw(hdc, app_rect(card).at_dpi(dpi), WidgetKind::SettingsCard);
            }
            for &divider in APP_DIVIDERS {
                let divider = app_rect(divider).at_dpi(dpi);
                fill(
                    hdc,
                    RECT {
                        left: divider.x,
                        top: divider.y,
                        right: divider.x + divider.w,
                        bottom: divider.y + divider.h.max(1),
                    },
                    window.paint.brushes.border,
                );
            }
        }
        2 => {
            for &card in WAVE_CARDS {
                let _ = settings_paint::draw(hdc, card.at_dpi(dpi), WidgetKind::SettingsCard);
            }
            for &divider in WAVE_DIVIDERS {
                let divider = divider.at_dpi(dpi);
                fill(
                    hdc,
                    RECT {
                        left: divider.x,
                        top: divider.y,
                        right: divider.x + divider.w,
                        bottom: divider.y + divider.h.max(1),
                    },
                    window.paint.brushes.border,
                );
            }
            for &field in WAVE_NUMBER_FIELDS {
                let _ = settings_paint::draw(hdc, field.at_dpi(dpi), WidgetKind::NumberField);
            }
        }
        _ => {
            let cards = if index == 4 {
                UPDATES_CARDS
            } else {
                INTEGRATION_CARDS
            };
            for &card in cards {
                let _ = settings_paint::draw(hdc, card.at_dpi(dpi), WidgetKind::SettingsCard);
            }
        }
    }
}

fn layout_shell(hwnd: HWND) {
    let Some(cell) = (unsafe { state_cell(hwnd) }) else {
        return;
    };
    let Ok(state) = cell.try_borrow() else {
        return;
    };
    let mut client = RECT::default();
    if unsafe { GetClientRect(hwnd, &mut client) }.is_err() {
        return;
    }
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    let page_x = scale(PAGE_X, dpi);
    let page_y = scale(PAGE_Y, dpi);
    let page_width = (client.right - page_x).max(scale(PAGE_MIN_WIDTH, dpi));
    let page_height =
        (client.bottom - page_y - scale(FOOTER_HEIGHT, dpi)).max(scale(PAGE_HEIGHT, dpi));
    for &page in &state.pages {
        let _ = unsafe { MoveWindow(page, page_x, page_y, page_width, page_height, true) };
    }

    let button_width = scale(FOOTER_BUTTON_WIDTH, dpi);
    let button_height = scale(FOOTER_BUTTON_HEIGHT, dpi);
    let footer_top = client.bottom - scale(FOOTER_HEIGHT, dpi);
    let cancel_x = client.right - scale(24, dpi) - button_width;
    let button_y = footer_top + scale(11, dpi);
    let _ = unsafe {
        MoveWindow(
            state.cancel,
            cancel_x,
            button_y,
            button_width,
            button_height,
            true,
        )
    };
    let apply_x = cancel_x - scale(FOOTER_GAP, dpi) - button_width;
    let _ = unsafe {
        MoveWindow(
            state.apply,
            apply_x,
            button_y,
            button_width,
            button_height,
            true,
        )
    };
    let error_x = scale(238, dpi);
    let error_width = (apply_x - error_x - scale(12, dpi)).max(scale(180, dpi));
    let _ = unsafe {
        MoveWindow(
            state.error,
            error_x,
            footer_top + scale(19, dpi),
            error_width,
            scale(24, dpi),
            true,
        )
    };
}

unsafe extern "system" fn page_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let parent = unsafe { GetParent(hwnd) }.unwrap_or_default();
    match msg {
        WM_COMMAND | WM_DRAWITEM | WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX
        | WM_CTLCOLORBTN | WM_CTLCOLORSCROLLBAR => unsafe {
            SendMessageW(parent, msg, Some(wp), Some(lp))
        },
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => unsafe {
            let mut paint = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut paint);
            paint_page(hwnd, parent, hdc);
            let _ = EndPaint(hwnd, &paint);
            LRESULT(0)
        },
        WM_NCDESTROY => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

fn dark_control_colors(
    state: &PaintContext,
    msg: u32,
    control: HWND,
) -> (COLORREF, COLORREF, HBRUSH, bool) {
    let primary = colorref(palette::PRIMARY_TEXT);
    let control_id = unsafe { GetWindowLongPtrW(control, GWLP_ID) } as i32;
    let parent = unsafe { GetParent(control) }.unwrap_or_default();
    let card_child = state.pages.contains(&parent);
    if msg == WM_CTLCOLOREDIT || msg == WM_CTLCOLORLISTBOX || control_id == ID_HOTKEY {
        return (
            primary,
            colorref(palette::INPUT),
            state.brushes.input,
            false,
        );
    }
    if msg == WM_CTLCOLORBTN || msg == WM_CTLCOLORSCROLLBAR {
        let (color, brush) = if state.pages[2] == parent && WavePage::is_step_button(control_id) {
            (palette::INPUT, state.brushes.input)
        } else if card_child {
            (palette::CARD, state.brushes.card)
        } else {
            (palette::BACKGROUND, state.brushes.background)
        };
        return (primary, colorref(color), brush, false);
    }
    if control == state.header_title || control == state.header_subtitle {
        let text = if control == state.header_subtitle {
            colorref(palette::SECONDARY_TEXT)
        } else {
            primary
        };
        return (
            text,
            colorref(palette::WINDOW),
            state.brushes.background,
            true,
        );
    }
    if let Some(page) = state
        .status_texts
        .iter()
        .find(|page| page.title == control || page.detail == control)
    {
        let text = if page.detail == control {
            colorref(palette::SECONDARY_TEXT)
        } else {
            primary
        };
        return (text, colorref(palette::STATUS), state.brushes.status, true);
    }
    if control == state.error {
        return (
            colorref(palette::ERROR),
            colorref(palette::BACKGROUND),
            state.brushes.background,
            true,
        );
    }
    if control_id == ID_INT_DOT_SUCCESS {
        return (
            colorref(palette::SUCCESS),
            colorref(palette::CARD),
            state.brushes.card,
            true,
        );
    }
    if control_id == ID_INT_DOT_WARNING {
        return (
            colorref(palette::WARNING),
            colorref(palette::CARD),
            state.brushes.card,
            true,
        );
    }
    if control_id == ID_INT_DOT_FAINT {
        return (
            colorref(palette::FAINT_TEXT),
            colorref(palette::CARD),
            state.brushes.card,
            true,
        );
    }
    if control_id == ID_INT_RESULT_SUCCESS {
        return (
            colorref(palette::SUCCESS),
            colorref(palette::BACKGROUND),
            state.brushes.background,
            true,
        );
    }
    if control_id == ID_INT_RESULT_ERROR {
        return (
            colorref(palette::ERROR),
            colorref(palette::BACKGROUND),
            state.brushes.background,
            true,
        );
    }
    if control_id == ID_INT_INFO {
        return (
            colorref(palette::SECONDARY_TEXT),
            colorref(palette::BACKGROUND),
            state.brushes.background,
            true,
        );
    }
    if control_id == ID_UPDATES_NOTES {
        return (
            colorref(palette::SECONDARY_TEXT),
            colorref(palette::CARD),
            state.brushes.card,
            true,
        );
    }
    if control_id == ID_UPDATES_STATUS_ERROR {
        return (
            colorref(palette::ERROR),
            colorref(palette::CARD),
            state.brushes.card,
            true,
        );
    }
    if control_id == ID_UPDATES_PENDING {
        return (
            colorref(palette::WARNING),
            colorref(palette::CARD),
            state.brushes.card,
            true,
        );
    }
    if matches!(control_id, ID_CARD_STATIC | ID_CARD_SECONDARY_STATIC) {
        let text = if control_id == ID_CARD_SECONDARY_STATIC {
            colorref(palette::SECONDARY_TEXT)
        } else {
            primary
        };
        return (text, colorref(palette::CARD), state.brushes.card, true);
    }
    if state.page_subtitles.contains(&control) {
        return (
            colorref(palette::SECONDARY_TEXT),
            colorref(palette::BACKGROUND),
            state.brushes.background,
            true,
        );
    }
    if card_child && control_id == 0 {
        let mut bounds = RECT::default();
        if unsafe { GetWindowRect(control, &mut bounds) }.is_ok() {
            let width = bounds.right - bounds.left;
            let height = bounds.bottom - bounds.top;
            if width >= 640 && height >= 80 {
                return (primary, colorref(palette::CARD), state.brushes.card, false);
            }
            let dpi = unsafe { GetDpiForWindow(parent) }.max(96);
            if width >= scale(600, dpi) && height <= scale(2, dpi) {
                return (
                    primary,
                    colorref(palette::BORDER),
                    state.brushes.border,
                    true,
                );
            }
        }
    }
    (
        primary,
        colorref(palette::BACKGROUND),
        state.brushes.background,
        true,
    )
}

unsafe fn handle_command(hwnd: HWND, state: &mut State, id: u16, code: u16) {
    if code != BN_CLICKED {
        if code == windows::Win32::UI::WindowsAndMessaging::EN_KILLFOCUS as u16 {
            state.wave.commit_field(id as i32);
        }
        if state.selected == 1 {
            let State {
                apps,
                draft,
                actions,
                ..
            } = state;
            apps.on_command(id, code, hwnd, draft, actions.as_ref());
        }
        if state.selected == 3 {
            state.integrations_page.on_notify(id, code);
        }
        state.updates.on_command(id, code);
        sync_apply_enabled(state);
        return;
    }
    match id {
        ID_NAV_GENERAL => select_page(state, 0),
        ID_NAV_APPS => select_page(state, 1),
        ID_NAV_WAVE => select_page(state, 2),
        ID_NAV_INTEGRATIONS => select_page(state, 3),
        ID_NAV_UPDATES => select_page(state, 4),
        ID_APPLY => request_apply(state),
        ID_CANCEL => {
            close_dialog(hwnd);
            return;
        }
        _ => {
            if let Some(index) = WavePage::theme_index(id as i32) {
                state.wave.select_theme(index);
                sync_apply_enabled(state);
                return;
            }
            if WavePage::is_preview_button(id as i32) {
                // Preview reflects the unsaved draft but never applies it. The
                // host shows the real HUD; Cancel still drops every edit.
                let State {
                    wave,
                    actions,
                    draft,
                    ..
                } = state;
                let mut next = draft.clone();
                let _ = wave.read(&mut next);
                actions.preview_hud(&next.wave_link);
                return;
            }
            {
                let State {
                    apps,
                    draft,
                    actions,
                    ..
                } = state;
                apps.on_command(id, code, hwnd, draft, actions.as_ref());
            }
            {
                let State { wave, .. } = state;
                let _ = wave.on_command(id as i32);
            }
            // Update actions are immediate and independent of the draft.
            if state.updates.on_command(id, code) {
                sync_apply_enabled(state);
                return;
            }
            // Integrations maintenance runs immediately and never touches the
            // draft, so Cancel cannot undo it. The screen share list buttons
            // edit the draft like the App rules list.
            let handled = {
                let State {
                    integrations_page,
                    draft,
                    actions,
                    ..
                } = state;
                integrations_page.on_command(id, hwnd, draft, actions.as_ref())
            };
            if handled {
                sync_apply_enabled(state);
                return;
            }
        }
    }
    sync_apply_enabled(state);
}

unsafe extern "system" fn root_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCCALCSIZE => {
            if wp.0 == 0 {
                return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
            }
            // Keep the native frame and resize borders; reclaim the caption so
            // the title band is drawn in the client area.
            let params = unsafe { &mut *(lp.0 as *mut NCCALCSIZE_PARAMS) };
            let top = params.rgrc[0].top;
            let result = unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
            params.rgrc[0].top = top;
            if unsafe { IsZoomed(hwnd) }.as_bool() {
                params.rgrc[0].top += frame_metrics(hwnd).1;
            }
            result
        }
        WM_NCHITTEST => {
            let hit = unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
            if hit.0 != HTCLIENT as isize {
                return hit;
            }
            let mut point = POINT {
                x: (lp.0 & 0xFFFF) as u16 as i16 as i32,
                y: ((lp.0 >> 16) & 0xFFFF) as u16 as i16 as i32,
            };
            let _ = unsafe { ScreenToClient(hwnd, &mut point) };
            let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
            let (frame_x, frame_y) = frame_metrics(hwnd);
            let maximized = unsafe { IsZoomed(hwnd) }.as_bool();
            let mut client = RECT::default();
            let _ = unsafe { GetClientRect(hwnd, &mut client) };
            if !maximized && point.y >= 0 && point.y < frame_y {
                return LRESULT(if point.x < frame_x * 2 {
                    HTTOPLEFT
                } else if point.x >= client.right - frame_x * 2 {
                    HTTOPRIGHT
                } else {
                    HTTOP
                } as isize);
            }
            if point.y >= 0 && point.y < scale(TITLE_BAR_HEIGHT, dpi) {
                let button_width = scale(WINDOW_BUTTON_WIDTH, dpi);
                if point.x >= client.right - button_width * 3 {
                    return LRESULT(if point.x >= client.right - button_width {
                        HTCLOSE
                    } else if point.x >= client.right - button_width * 2 {
                        HTMAXBUTTON
                    } else {
                        HTMINBUTTON
                    } as isize);
                }
                return LRESULT(HTCAPTION as isize);
            }
            hit
        }
        WM_NCMOUSEMOVE => {
            if let Some(window) = unsafe { window_state(hwnd) } {
                let button = window_button_from_hit(wp.0 as isize);
                if window.paint.window_hover.get() != button {
                    window.paint.window_hover.set(button);
                    invalidate_title_bar(hwnd);
                }
                if button.is_some() {
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE | TME_NONCLIENT,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    unsafe {
                        let _ = TrackMouseEvent(&mut track);
                    }
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
        WM_NCMOUSELEAVE => {
            if let Some(window) = unsafe { window_state(hwnd) } {
                window.paint.window_hover.set(None);
                window.paint.window_pressed.set(None);
                invalidate_title_bar(hwnd);
            }
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
        WM_NCLBUTTONDOWN => {
            if let Some(window) = unsafe { window_state(hwnd) }
                && let Some(button) = window_button_from_hit(wp.0 as isize)
            {
                window.paint.window_pressed.set(Some(button));
                invalidate_title_bar(hwnd);
                // The caption buttons are custom-drawn: DefWindowProc's classic
                // button tracking would swallow the click (it never maximized).
                // Act on the matching WM_NCLBUTTONUP instead.
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
        WM_NCLBUTTONUP => {
            if let Some(window) = unsafe { window_state(hwnd) } {
                let pressed = window.paint.window_pressed.take();
                invalidate_title_bar(hwnd);
                let released = window_button_from_hit(wp.0 as isize);
                if let (Some(pressed), Some(released)) = (pressed, released)
                    && pressed == released
                {
                    use windows::Win32::UI::WindowsAndMessaging::{
                        PostMessageW, SC_CLOSE, SC_MAXIMIZE, SC_MINIMIZE, SC_RESTORE, WM_SYSCOMMAND,
                    };
                    let command = match released {
                        WindowButton::Minimize => SC_MINIMIZE,
                        WindowButton::Maximize if unsafe { IsZoomed(hwnd) }.as_bool() => SC_RESTORE,
                        WindowButton::Maximize => SC_MAXIMIZE,
                        WindowButton::Close => SC_CLOSE,
                    };
                    let _ = unsafe {
                        PostMessageW(
                            Some(hwnd),
                            WM_SYSCOMMAND,
                            WPARAM(command as usize),
                            LPARAM(0),
                        )
                    };
                    return LRESULT(0);
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
        WM_SIZE => {
            layout_shell(hwnd);
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            if let Some(info) = unsafe { (lp.0 as *mut MINMAXINFO).as_mut() } {
                let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
                let (frame_x, frame_y) = frame_metrics(hwnd);
                info.ptMinTrackSize = POINT {
                    x: scale(MIN_CLIENT_WIDTH, dpi) + frame_x * 2,
                    y: scale(MIN_CLIENT_HEIGHT, dpi) + frame_y,
                };
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            if let Some(suggested) = unsafe { (lp.0 as *const RECT).as_ref() } {
                let width = suggested.right - suggested.left;
                let height = suggested.bottom - suggested.top;
                let _ = unsafe {
                    SetWindowPos(
                        hwnd,
                        None,
                        suggested.left,
                        suggested.top,
                        width,
                        height,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    )
                };
            }
            layout_shell(hwnd);
            LRESULT(0)
        }
        WM_ACTIVATE | WM_SETFOCUS | WM_MOUSEMOVE => {
            if let Some(window) = unsafe { window_state(hwnd) } {
                refresh_status(window);
            }
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
        WM_ERASEBKGND => {
            if let Some(window) = unsafe { window_state(hwnd) } {
                shell_paint(hwnd, HDC(wp.0 as *mut c_void), &window.paint);
            }
            LRESULT(1)
        }
        WM_PAINT => unsafe {
            let mut paint = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut paint);
            if let Some(window) = window_state(hwnd) {
                refresh_status(window);
                shell_paint(hwnd, hdc, &window.paint);
            }
            let _ = EndPaint(hwnd, &paint);
            LRESULT(0)
        },
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX | WM_CTLCOLORBTN
        | WM_CTLCOLORSCROLLBAR => {
            let control = HWND(lp.0 as *mut c_void);
            let hdc = HDC(wp.0 as *mut c_void);
            if let Some(window) = unsafe { window_state(hwnd) } {
                let (text, background, brush, transparent) =
                    dark_control_colors(&window.paint, msg, control);
                unsafe {
                    SetBkColor(hdc, background);
                    SetTextColor(hdc, text);
                    SetBkMode(hdc, if transparent { TRANSPARENT } else { OPAQUE });
                }
                return LRESULT(brush.0 as isize);
            }
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
        WM_CTLCOLORDLG => {
            let hdc = HDC(wp.0 as *mut c_void);
            if let Some(window) = unsafe { window_state(hwnd) } {
                unsafe {
                    SetBkColor(hdc, colorref(palette::BACKGROUND));
                }
                return LRESULT(window.paint.brushes.background.0 as isize);
            }
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
        WM_DRAWITEM => {
            let item = lp.0 as *const DRAWITEMSTRUCT;
            if let Some(item) = unsafe { item.as_ref() }
                && !crate::settings_list_paint::draw_item(item)
                && let Some(cell) = unsafe { state_cell(hwnd) }
                && let Ok(state) = cell.try_borrow()
            {
                draw_item(item, &state);
            }
            LRESULT(1)
        }
        WM_COMMAND => {
            let id = wp.0 as u16;
            let code = (wp.0 >> 16) as u16;
            if let Some(cell) = unsafe { state_cell(hwnd) }
                && let Ok(mut state) = cell.try_borrow_mut()
            {
                unsafe { handle_command(hwnd, &mut state, id, code) };
            }
            if let Some(window) = unsafe { window_state(hwnd) } {
                refresh_status(window);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            close_dialog(hwnd);
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let key = wp.0 as u16;
            if let Some(cell) = unsafe { state_cell(hwnd) }
                && let Ok(mut state) = cell.try_borrow_mut()
            {
                if key == VK_ESCAPE.0 {
                    close_dialog(hwnd);
                } else if key == VK_RETURN.0 {
                    request_apply(&mut state);
                }
            }
            LRESULT(0)
        }
        WM_GETDLGCODE => LRESULT(0),
        WM_NCDESTROY => unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DefWindowProcW(hwnd, msg, wp, lp)
        },
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

fn focus_id() -> (HWND, i32, String) {
    let focus = unsafe { GetFocus() };
    if focus.is_invalid() {
        return (focus, 0, String::new());
    }
    let id = unsafe { GetDlgCtrlID(focus) };
    let mut class = [0u16; 64];
    let count = unsafe { GetClassNameW(focus, &mut class) }.max(0) as usize;
    (focus, id, String::from_utf16_lossy(&class[..count]))
}

fn handle_dialog_key(hwnd: HWND, message: &MSG) -> bool {
    if message.message != WM_KEYDOWN && message.message != WM_SYSKEYDOWN {
        return false;
    }
    let (_, id, class) = focus_id();
    if id == ID_HOTKEY {
        return false;
    }
    let key = message.wParam.0 as u16;
    if let Some(cell) = unsafe { state_cell(hwnd) }
        && let Ok(mut state) = cell.try_borrow_mut()
    {
        if let Some(index) = WavePage::theme_index(id) {
            if key == VK_LEFT.0 || key == VK_RIGHT.0 {
                let delta = if key == VK_LEFT.0 { -1 } else { 1 };
                let target = state.wave.focus_neighbor(index, delta);
                unsafe {
                    let _ = SetFocus(Some(target));
                }
                return true;
            }
            if key == VK_RETURN.0 {
                state.wave.select_theme(index);
                sync_apply_enabled(&mut state);
                return true;
            }
            // Space falls through so the focused owner-drawn button emits its
            // own BN_CLICKED and selects the card.
        }
        if WavePage::is_preview_button(id) && key == VK_RETURN.0 {
            unsafe {
                let _ = SendMessageW(hwnd, WM_COMMAND, Some(WPARAM(id as usize)), Some(LPARAM(0)));
            }
            return true;
        }
    }
    let command = if key == VK_ESCAPE.0 {
        ID_CANCEL
    } else if key == VK_RETURN.0 {
        if let Some(cell) = unsafe { state_cell(hwnd) }
            && let Ok(mut state) = cell.try_borrow_mut()
            && state.wave.commit_field(id)
        {
            return true;
        }
        if class.eq_ignore_ascii_case("ComboBox") {
            return false;
        }
        if NAV_IDS.contains(&(id as u16)) {
            id as u16
        } else if id == ID_CANCEL as i32 {
            ID_CANCEL
        } else {
            ID_APPLY
        }
    } else {
        return false;
    };
    unsafe {
        let _ = SendMessageW(
            hwnd,
            WM_COMMAND,
            Some(WPARAM(command as usize)),
            Some(LPARAM(0)),
        );
    }
    true
}

fn update_focus_cues(hwnd: HWND, message: &MSG, cues_visible: &mut bool) {
    match message.message {
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP if !*cues_visible => {
            *cues_visible = true;
            set_focus_cues(hwnd, true);
        }
        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_MOUSEWHEEL | WM_NCMOUSEMOVE
        | WM_NCLBUTTONDOWN
            if *cues_visible =>
        {
            *cues_visible = false;
            set_focus_cues(hwnd, false);
        }
        _ => {}
    }
}

fn run_message_loop(
    hwnd: HWND,
    window: &WindowState,
    mut on_apply: impl FnMut(SettingsDraft),
) -> Result<(), String> {
    let mut message = MSG::default();
    let mut cues_visible = false;
    loop {
        let drafts = std::mem::take(&mut window.state.borrow_mut().pending_applies);
        for draft in drafts {
            on_apply(draft);
            refresh_status(window);
        }
        if !unsafe { IsWindow(Some(hwnd)).as_bool() } {
            break;
        }
        let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
        if result.0 == -1 {
            return Err("unable to read the settings dialog message queue".into());
        }
        if result.0 == 0 {
            unsafe {
                windows::Win32::UI::WindowsAndMessaging::PostQuitMessage(message.wParam.0 as i32)
            };
            break;
        }
        update_focus_cues(hwnd, &message, &mut cues_visible);
        if handle_dialog_key(hwnd, &message) {
            continue;
        }
        if !unsafe { IsDialogMessageW(hwnd, &message).as_bool() } {
            let _ = unsafe { TranslateMessage(&message) };
            unsafe { DispatchMessageW(&message) };
            if message.message >= windows::Win32::UI::WindowsAndMessaging::WM_APP {
                refresh_status(window);
                refresh_updates(window);
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
unsafe fn build_state(
    hwnd: HWND,
    draft: SettingsDraft,
    actions: Rc<dyn AppActions>,
    integrations: Rc<dyn IntegrationActions>,
    updates: Rc<dyn UpdateActions>,
    on_dirty: Option<Rc<dyn Fn(bool)>>,
    page_class: PCWSTR,
    status: Box<dyn FnMut() -> SettingsStatus>,
    assets: Assets,
) -> Result<WindowState, String> {
    let page_bounds = Rect {
        x: PAGE_X,
        y: PAGE_Y,
        w: PAGE_WIDTH,
        h: PAGE_HEIGHT,
    };
    let pages = [
        unsafe { page_window(hwnd, page_class, page_bounds) }?,
        unsafe { page_window(hwnd, page_class, page_bounds) }?,
        unsafe { page_window(hwnd, page_class, page_bounds) }?,
        unsafe { page_window(hwnd, page_class, page_bounds) }?,
        unsafe { page_window(hwnd, page_class, page_bounds) }?,
    ];
    let apps = AppsPage::new(pages[1], &draft);
    let wave = WavePage::new(pages[2], &draft);
    for button in wave.hover_targets() {
        unsafe { track_hover(button, hwnd) };
    }
    let integrations_page = IntegrationsPage::new(pages[3], Rc::clone(&integrations), &draft);
    let updates_page = UpdatesPage::new(pages[4], Rc::clone(&updates));

    let header_title = unsafe {
        label(
            hwnd,
            "NoiseToggle",
            Rect {
                x: 44,
                y: 11,
                w: 110,
                h: 22,
            },
            assets.fonts.header_title,
        )
    }?;
    let header_subtitle = unsafe {
        label(
            hwnd,
            "Settings",
            Rect {
                x: 150,
                y: 14,
                w: 90,
                h: 18,
            },
            assets.fonts.header_subtitle,
        )
    }?;
    let nav = [
        unsafe {
            owner_draw_button(
                hwnd,
                NAV_LABELS[0],
                Rect {
                    x: 12,
                    y: 64,
                    w: 186,
                    h: 40,
                },
                ID_NAV_GENERAL,
                assets.fonts.nav,
            )
        }?,
        unsafe {
            owner_draw_button(
                hwnd,
                NAV_LABELS[1],
                Rect {
                    x: 12,
                    y: 112,
                    w: 186,
                    h: 40,
                },
                ID_NAV_APPS,
                assets.fonts.nav,
            )
        }?,
        unsafe {
            owner_draw_button(
                hwnd,
                NAV_LABELS[2],
                Rect {
                    x: 12,
                    y: 160,
                    w: 186,
                    h: 40,
                },
                ID_NAV_WAVE,
                assets.fonts.nav,
            )
        }?,
        unsafe {
            owner_draw_button(
                hwnd,
                NAV_LABELS[3],
                Rect {
                    x: 12,
                    y: 208,
                    w: 186,
                    h: 40,
                },
                ID_NAV_INTEGRATIONS,
                assets.fonts.nav,
            )
        }?,
        unsafe {
            owner_draw_button(
                hwnd,
                NAV_LABELS[4],
                Rect {
                    x: 12,
                    y: 256,
                    w: 186,
                    h: 40,
                },
                ID_NAV_UPDATES,
                assets.fonts.nav,
            )
        }?,
    ];

    let error = unsafe {
        create_child(
            hwnd,
            w!("STATIC"),
            "",
            WS_CHILD | WS_VISIBLE,
            WINDOW_EX_STYLE(0),
            Rect {
                x: 238,
                y: 699,
                w: 470,
                h: 24,
            },
            Some(ID_ERROR),
        )
    }?;
    let general = GeneralPage::new(pages[0], &draft, Rc::clone(&actions), error);
    unsafe {
        SendMessageW(
            error,
            WM_SETFONT,
            Some(WPARAM(assets.fonts.form.0 as usize)),
            Some(LPARAM(1)),
        );
    }
    let apply = unsafe {
        owner_draw_button(
            hwnd,
            "Apply",
            Rect {
                x: 770,
                y: 691,
                w: 88,
                h: 38,
            },
            ID_APPLY,
            assets.fonts.button,
        )
    }?;
    let cancel = unsafe {
        owner_draw_button(
            hwnd,
            "Cancel",
            Rect {
                x: 868,
                y: 691,
                w: 88,
                h: 38,
            },
            ID_CANCEL,
            assets.fonts.button,
        )
    }?;

    for button in nav.into_iter().chain([apply, cancel]) {
        unsafe { track_hover(button, hwnd) };
    }

    let headings = [
        (GENERAL_PAGE.header[0].text, GENERAL_PAGE.header[1].text),
        (AppsPageGeometry::TITLE, AppsPageGeometry::SUBTITLE),
        (WAVE_TITLE, WAVE_SUBTITLE),
        (INTEGRATIONS_TITLE, INTEGRATIONS_SUBTITLE),
        (UPDATES_TITLE, UPDATES_SUBTITLE),
    ];
    let mut page_subtitles = Vec::with_capacity(pages.len());
    for (&page, (title, subtitle)) in pages.iter().zip(headings) {
        let _ = unsafe {
            label(
                page,
                title,
                Rect {
                    x: 28,
                    y: 18,
                    w: 320,
                    h: 38,
                },
                assets.fonts.page_title,
            )
        }?;
        let subtitle = unsafe {
            label(
                page,
                subtitle,
                Rect {
                    x: 28,
                    y: 62,
                    w: 650,
                    h: 20,
                },
                assets.fonts.page_subtitle,
            )
        }?;
        page_subtitles.push(subtitle);
    }

    let mut status_texts = [PageStatusControls {
        title: HWND::default(),
        detail: HWND::default(),
    }; 3];
    for (index, &page) in pages.iter().take(3).enumerate() {
        let title = unsafe {
            create_child(
                page,
                w!("STATIC"),
                "",
                WS_CHILD | WS_VISIBLE,
                WINDOW_EX_STYLE(0),
                Rect {
                    x: STATUS_TEXT_X,
                    y: if index == 2 {
                        STATUS_TITLE_Y + 10
                    } else {
                        STATUS_TITLE_Y
                    },
                    w: STATUS_TEXT_WIDTH,
                    h: 20,
                },
                Some(-1),
            )
        }?;
        let detail = unsafe {
            create_child(
                page,
                w!("STATIC"),
                "",
                WS_CHILD | WS_VISIBLE,
                WINDOW_EX_STYLE(0),
                Rect {
                    x: STATUS_TEXT_X,
                    y: STATUS_DETAIL_Y,
                    w: STATUS_TEXT_WIDTH,
                    h: 18,
                },
                Some(-1),
            )
        }?;
        for (control, font) in [
            (title, assets.fonts.status_title),
            (detail, assets.fonts.status_detail),
        ] {
            unsafe {
                SendMessageW(
                    control,
                    WM_SETFONT,
                    Some(WPARAM(font.0 as usize)),
                    Some(LPARAM(1)),
                );
            }
        }
        if index == 2 {
            unsafe {
                let _ = ShowWindow(detail, SW_HIDE);
            }
        }
        status_texts[index] = PageStatusControls { title, detail };
    }

    let paint = PaintContext {
        brushes: assets.brushes,
        pages,
        error,
        header_title,
        header_subtitle,
        page_subtitles,
        status_texts,
        status_icons: [Icon::Broadcast, Icon::Rules, Icon::Broadcast].map(Cell::new),
        window_hover: Cell::new(None),
        window_pressed: Cell::new(None),
        maximized: Cell::new(false),
    };
    let baseline = draft.clone();
    let state = RefCell::new(State {
        draft,
        baseline,
        actions,
        general,
        apps,
        wave,
        integrations_page,
        updates: updates_page,
        on_dirty,
        dirty: false,
        pages,
        nav,
        apply,
        cancel,
        error,
        selected: 0,
        hovered: None,
        pending_applies: Vec::new(),
        status_texts,
        status_cache: StatusCache::default(),
        assets,
        _icon: AppIcon::load(include_bytes!("../../../assets/noisetoggle.ico")),
    });
    Ok(WindowState {
        state,
        paint,
        status: RefCell::new(status),
    })
}

#[allow(clippy::too_many_arguments)]
fn show_inner(
    owner: HWND,
    draft: SettingsDraft,
    actions: Rc<dyn AppActions>,
    integrations: Rc<dyn IntegrationActions>,
    updates: Rc<dyn UpdateActions>,
    status: Box<dyn FnMut() -> SettingsStatus>,
    on_dirty: Option<Rc<dyn Fn(bool)>>,
    on_apply: impl FnMut(SettingsDraft),
) -> Result<(), String> {
    unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None)
            .map_err(|error| error.message())?
            .into();
        let dpi = if owner.is_invalid() {
            GetDpiForSystem()
        } else {
            GetDpiForWindow(owner)
        }
        .max(96);
        let assets = Assets::new(dpi);
        let root_class = register_class(instance, "SettingsForm", Some(root_proc))?;
        let page_class = register_class(instance, "SettingsPage", Some(page_proc))?;
        let owner_guard = OwnerModalGuard::new(owner);

        let style = WS_POPUP
            | WS_CAPTION
            | WS_SYSMENU
            | WS_CLIPCHILDREN
            | WS_THICKFRAME
            | WS_MINIMIZEBOX
            | WS_MAXIMIZEBOX;
        let ex_style = WS_EX_CONTROLPARENT | WS_EX_APPWINDOW;
        let restored = ui_state::default_path()
            .map(|path| SettingsWindowState::load(&path))
            .unwrap_or_default();
        let (x, y, width, height) = resolved_start_rect(&restored, owner, dpi);
        let start_page = restored.last_page.min(PAGE_COUNT - 1);
        let caption = wide("NoiseToggle Settings");

        let window_state: Box<WindowState>;
        let hwnd = CreateWindowExW(
            ex_style,
            PCWSTR(root_class.name.as_ptr()),
            PCWSTR(caption.as_ptr()),
            style,
            x,
            y,
            width,
            height,
            (owner_guard.active).then_some(owner),
            None,
            Some(instance),
            None,
        )
        .map_err(|error| error.message())?;
        // Creation sends WM_NCCALCSIZE with wParam = FALSE, which leaves the
        // caption in the frame. Recalculate it now that the class procedure can
        // reclaim the title band as client space.
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
        let window = WindowLifetime { hwnd };

        let dark = BOOL::from(true);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const BOOL as *const c_void,
            std::mem::size_of::<BOOL>() as u32,
        );
        let rounded = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &rounded as *const _ as *const c_void,
            std::mem::size_of_val(&rounded) as u32,
        );
        for (attribute, color) in [
            (DWMWA_CAPTION_COLOR, palette::WINDOW),
            (DWMWA_BORDER_COLOR, palette::BORDER),
            (DWMWA_TEXT_COLOR, palette::PRIMARY_TEXT),
        ] {
            let color = colorref(color);
            let _ = DwmSetWindowAttribute(
                hwnd,
                attribute,
                (&color as *const COLORREF).cast(),
                std::mem::size_of_val(&color) as u32,
            );
        }

        let built = build_state(
            hwnd,
            draft,
            actions,
            integrations,
            updates,
            on_dirty,
            PCWSTR(page_class.name.as_ptr()),
            status,
            assets,
        )?;
        let icon = built.state.borrow()._icon.handle();
        SendMessageW(
            hwnd,
            WM_SETICON,
            Some(WPARAM(ICON_BIG as usize)),
            Some(LPARAM(icon.0 as isize)),
        );
        SendMessageW(
            hwnd,
            WM_SETICON,
            Some(WPARAM(ICON_SMALL as usize)),
            Some(LPARAM(icon.0 as isize)),
        );

        window_state = Box::new(built);
        let state_pointer = Box::as_ref(&window_state) as *const WindowState;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_pointer as isize);
        if let Ok(mut state) = window_state.state.try_borrow_mut() {
            select_page(&mut state, start_page);
            if let Ok(initial) = commit(&mut state) {
                state.baseline = initial.clone();
                state.draft = initial;
            }
            sync_apply_enabled(&mut state);
        }
        layout_shell(hwnd);
        refresh_status(&window_state);

        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = UpdateWindow(hwnd);
        let _ = SetActiveWindow(hwnd);
        let _ = SetForegroundWindow(hwnd);
        if let Ok(state) = window_state.state.try_borrow() {
            let _ = SetFocus(Some(state.nav[start_page]));
        }
        // Opening via the tray is mouse-driven: no visible focus ring until the
        // user reaches for the keyboard.
        set_focus_cues(hwnd, false);

        run_message_loop(hwnd, &window_state, on_apply)?;
        set_focus_cues_visible(true);

        drop(window);
        drop(window_state);
        drop(owner_guard);
        drop(page_class);
        drop(root_class);
        Ok(())
    }
}

/// Restores the saved outer rectangle clamped to a visible work area; otherwise
/// centres the default size on the owner's monitor.
fn resolved_start_rect(
    restored: &SettingsWindowState,
    owner: HWND,
    dpi: u32,
) -> (i32, i32, i32, i32) {
    let (frame_x, frame_y) = frame_metrics_for_dpi(dpi);
    let default_width = scale(CLIENT_WIDTH, dpi) + frame_x * 2;
    let default_height = scale(CLIENT_HEIGHT, dpi) + frame_y;
    let min_width = scale(MIN_CLIENT_WIDTH, dpi) + frame_x * 2;
    let min_height = scale(MIN_CLIENT_HEIGHT, dpi) + frame_y;

    if restored.has_rect() {
        let rect = RECT {
            left: restored.left,
            top: restored.top,
            right: restored.left.saturating_add(restored.width),
            bottom: restored.top.saturating_add(restored.height),
        };
        let monitor = unsafe { MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST) };
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..MONITORINFO::default()
        };
        if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
            let work = info.rcWork;
            let work_width = (work.right - work.left).max(1);
            let work_height = (work.bottom - work.top).max(1);
            let width = restored.width.clamp(min_width.min(work_width), work_width);
            // A height saved before the Wave Link page grew (HUD theme row)
            // opens at least at the default height where the screen allows,
            // so no page content starts hidden under the footer. Manual
            // resizing keeps the smaller minimum.
            let height = restored
                .height
                .max(default_height.min(work_height))
                .clamp(min_height.min(work_height), work_height);
            let left = restored
                .left
                .clamp(work.left, (work.right - width).max(work.left));
            let top = restored
                .top
                .clamp(work.top, (work.bottom - height).max(work.top));
            return (left, top, width, height);
        }
    }

    let monitor = unsafe {
        MonitorFromWindow(
            if owner.is_invalid() {
                GetDesktopWindow()
            } else {
                owner
            },
            MONITOR_DEFAULTTONEAREST,
        )
    };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..MONITORINFO::default()
    };
    let work = if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        info.rcWork
    } else {
        RECT {
            left: 0,
            top: 0,
            right: default_width,
            bottom: default_height,
        }
    };
    let x = work.left + ((work.right - work.left) - default_width).max(0) / 2;
    let y = work.top + ((work.bottom - work.top) - default_height).max(0) / 2;
    (x, y, default_width, default_height)
}

/// Shows the resizable modal settings form centred on the owner's monitor.
///
/// Each Apply submits the current draft to the host and leaves the dialog open.
/// The status callback is read when the form paints or receives focus; no timer
/// is used. Integration maintenance actions run immediately through
/// `integrations` and are never part of the draft. Callers that do not have live
/// status should use [`show`].
pub fn show_with_status(
    owner: HWND,
    draft: SettingsDraft,
    actions: Rc<dyn crate::settings_apps_native::AppActions>,
    integrations: Rc<dyn crate::settings_integrations::IntegrationActions>,
    status: impl FnMut() -> SettingsStatus + 'static,
    on_apply: impl FnMut(SettingsDraft),
) {
    show_with_updates(
        owner,
        draft,
        actions,
        integrations,
        Rc::new(NoopUpdateActions),
        status,
        on_apply,
        None,
    );
}

/// Shows the modal settings form with a live updater page.
///
/// `updates` backs the Updates page (status, check/download/install actions and
/// update preferences). `on_dirty` is called whenever the Apply draft gains or
/// loses unsaved changes, so the host can refuse to restart for an update while
/// another page still has unapplied edits.
#[allow(clippy::too_many_arguments)]
pub fn show_with_updates(
    owner: HWND,
    draft: SettingsDraft,
    actions: Rc<dyn crate::settings_apps_native::AppActions>,
    integrations: Rc<dyn crate::settings_integrations::IntegrationActions>,
    updates: Rc<dyn UpdateActions>,
    status: impl FnMut() -> SettingsStatus + 'static,
    on_apply: impl FnMut(SettingsDraft),
    on_dirty: Option<Rc<dyn Fn(bool)>>,
) {
    let _ = show_inner(
        owner,
        draft,
        actions,
        integrations,
        updates,
        Box::new(status),
        on_dirty,
        on_apply,
    );
}

/// Shows the modal settings form with a default (empty) status strip.
pub fn show(
    owner: HWND,
    draft: SettingsDraft,
    actions: Rc<dyn crate::settings_apps_native::AppActions>,
    integrations: Rc<dyn crate::settings_integrations::IntegrationActions>,
    on_apply: impl FnMut(SettingsDraft),
) {
    show_with_status(
        owner,
        draft,
        actions,
        integrations,
        SettingsStatus::default,
        on_apply,
    );
}

/// Update actions for embedders that do not own an updater (tests, previews).
struct NoopUpdateActions;

impl UpdateActions for NoopUpdateActions {
    fn status(&self) -> crate::settings_updates::UpdatesStatus {
        crate::settings_updates::UpdatesStatus::default()
    }

    fn check_now(&self) {}

    fn download_now(&self) {}

    fn install_now(&self) {}

    fn set_preferences(&self, _preferences: crate::settings_updates::UpdatePreferences) {}
}
