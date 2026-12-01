//! Native custom-drawn tray popup (graphite redesign).
//!
//! Paints a native grouped popup using the shared `settings_general::palette`
//! tokens and `ui_icons` glyphs. The caller supplies the menu entries and
//! receives the selected [`Action`].
//!
//! ```ignore
//! let view = TrayPopupView::new(&entries, dpi);
//! let mut popup = TrayPopup::create(owner, view)?;
//! let action = popup.show();
//! ```
//!
//! One window holds the root panel and, while open, the submenu panel; the
//! window grows to the union of both so a single `WM_PAINT`/`WM_PRINTCLIENT`
//! renders everything. A one-shot timer opens a submenu on hover. Every timer
//! is killed by `begin`, `finish`, `take_result` and `Drop`, and every GDI
//! object created in the paint path is deleted in the same scope.

use std::cell::RefCell;
use std::marker::PhantomData;
use std::mem::size_of;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CombineRgn, CreateCompatibleBitmap,
    CreateCompatibleDC, CreateFontW, CreateRoundRectRgn, DEFAULT_CHARSET, DT_END_ELLIPSIS,
    DT_HIDEPREFIX, DT_SINGLELINE, DT_VCENTER, DeleteDC, DeleteObject, DrawTextW, EndPaint,
    GetMonitorInfoW, HDC, HFONT, HGDIOBJ, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromPoint, OUT_DEFAULT_PRECIS, PAINTSTRUCT, RGN_OR, RestoreDC, SRCCOPY, SaveDC,
    SelectObject, SetBkMode, SetTextColor, SetWindowRgn, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, GetDpiForSystem, GetDpiForWindow, MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_DOWN,
    VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_RETURN, VK_RIGHT, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_DROPSHADOW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_USERDATA,
    GetCursorPos, GetForegroundWindow, GetMessageW, GetWindowLongPtrW, HWND_TOPMOST, IDC_ARROW,
    IsWindow, KillTimer, LoadCursorW, MSG, PostMessageW, PostQuitMessage, RegisterClassW, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SetForegroundWindow, SetTimer, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, TranslateMessage, UnregisterClassW, WA_INACTIVE, WM_ACTIVATE,
    WM_CANCELMODE, WM_CLOSE, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_NCDESTROY, WM_NULL, WM_PAINT, WM_PRINTCLIENT, WM_SYSKEYDOWN, WM_TIMER, WNDCLASS_STYLES,
    WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{Error, PCWSTR, Result, w};

use crate::graphics_shapes::Graphics;
use crate::settings_general::{Rgb, palette, rect as ui_rect};
use crate::tray_items::{Action, MenuEntry, MenuItem, Submenu};
use crate::ui_icons::{Icon, draw_icon};

// ---- DIP layout constants -------------------------------------------------

const POPUP_WIDTH: i32 = 304;
const TOP_PADDING: i32 = 6;
const BOTTOM_PADDING: i32 = 6;
const STATUS_HEIGHT: i32 = 26;
const ROW_HEIGHT: i32 = 28;
const SEPARATOR_HEIGHT: i32 = 9;
const SUBMENU_WIDTH: i32 = 268;
const SUBMENU_GAP: i32 = 4;
const PANEL_RADIUS: f32 = 8.0;
const ROW_RADIUS: f32 = 6.0;
const ROW_INSET: i32 = 6;
const ICON_SIZE: i32 = 17;
const TEXT_LEFT: i32 = 38;
const ICON_LEFT: i32 = 14;
const SWITCH_WIDTH: i32 = 30;
const SWITCH_HEIGHT: i32 = 16;
const RIGHT_INSET: i32 = 12;
const HOVER_DELAY_MS: u32 = 300;
const FONT_NAME: &str = "Segoe UI Variable Text";
const FONT_WEIGHT_NORMAL: i32 = 400;

const CLASS_PREFIX: &str = "NoiseToggle.TraySurface";
const SUBMENU_TIMER_ID: usize = 1;
static CLASS_SEQUENCE: AtomicU32 = AtomicU32::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Row {
    top: i32,
    height: i32,
    kind: RowKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowKind {
    StatusMode,
    StatusWave,
    Action,
    Toggle,
    Submenu,
    Exit,
    Separator,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Panel {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WorkArea {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

impl WorkArea {
    fn width(self) -> i32 {
        self.right - self.left
    }

    fn height(self) -> i32 {
        self.bottom - self.top
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MonitorMetrics {
    area: WorkArea,
    dpi: u32,
}

/// Which row the pointer/focus is over. `Dead` is inside the window but on a
/// separator, padding or the gap between panels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hit {
    Root(usize),
    Sub(usize),
    Dead,
}

// ---- Immutable view -------------------------------------------------------

/// Immutable menu data and pixel layout for one root opening.
#[derive(Debug, Clone)]
pub struct TrayPopupView {
    entries: Vec<MenuEntry>,
    rows: Vec<Row>,
    dpi: u32,
    width: i32,
    height: i32,
}

impl TrayPopupView {
    pub fn new(entries: &[MenuEntry], dpi: u32) -> Self {
        let dpi = dpi.max(96);
        let width = dip(POPUP_WIDTH, dpi);
        let (rows, height) = layout(entries, dpi);
        Self {
            entries: entries.to_vec(),
            rows,
            dpi,
            width,
            height,
        }
    }

    pub fn for_owner(owner: HWND, entries: &[MenuEntry]) -> Self {
        let dpi = unsafe {
            if owner.is_invalid() || !IsWindow(Some(owner)).as_bool() {
                GetDpiForSystem()
            } else {
                GetDpiForWindow(owner)
            }
        };
        Self::new(entries, dpi)
    }

    pub fn dpi(&self) -> u32 {
        self.dpi
    }

    pub fn width(&self) -> i32 {
        self.width
    }

    pub fn height(&self) -> i32 {
        self.height
    }

    /// Centre of a top-level action row in client coordinates.
    pub fn action_center(&self, action: Action) -> Option<(i32, i32)> {
        self.entries
            .iter()
            .zip(&self.rows)
            .find_map(|(entry, row)| match entry {
                MenuEntry::Item(item) if item.action == Some(action) => {
                    Some((self.width / 2, row.top + row.height / 2))
                }
                _ => None,
            })
    }

    /// Centre of the first submenu row in client coordinates.
    pub fn submenu_center(&self) -> Option<(i32, i32)> {
        self.entries
            .iter()
            .zip(&self.rows)
            .find_map(|(entry, row)| match entry {
                MenuEntry::Submenu(_) => Some((self.width / 2, row.top + row.height / 2)),
                _ => None,
            })
    }

    fn row_at(&self, y: i32) -> Option<usize> {
        self.rows.iter().position(|row| {
            row.kind != RowKind::Separator && y >= row.top && y < row.top + row.height
        })
    }

    fn is_submenu(&self, index: usize) -> bool {
        matches!(self.entries.get(index), Some(MenuEntry::Submenu(_)))
    }

    fn submenu_items(&self, index: usize) -> Option<&[MenuItem]> {
        match self.entries.get(index) {
            Some(MenuEntry::Submenu(sub)) => Some(&sub.items),
            _ => None,
        }
    }

    fn is_selectable(&self, index: usize) -> bool {
        match self.entries.get(index) {
            Some(MenuEntry::Item(MenuItem {
                action: Some(_),
                enabled: true,
                ..
            })) => true,
            Some(MenuEntry::Submenu(sub)) => !sub.items.is_empty(),
            _ => false,
        }
    }

    fn action_at(&self, index: usize) -> Option<Action> {
        match self.entries.get(index) {
            Some(MenuEntry::Item(MenuItem {
                action,
                enabled: true,
                ..
            })) => *action,
            _ => None,
        }
    }
}

fn layout(entries: &[MenuEntry], dpi: u32) -> (Vec<Row>, i32) {
    let mut rows = vec![
        Row {
            top: 0,
            height: 0,
            kind: RowKind::Separator,
        };
        entries.len()
    ];
    let mut top = dip(TOP_PADDING, dpi);
    let mut index = 0;

    // The first two entries are the live status rows (mode + hotkey, Wave Link).
    if entries.len() >= 2 {
        rows[0] = Row {
            top,
            height: dip(STATUS_HEIGHT, dpi),
            kind: RowKind::StatusMode,
        };
        top += dip(STATUS_HEIGHT, dpi);
        rows[1] = Row {
            top,
            height: dip(STATUS_HEIGHT, dpi),
            kind: RowKind::StatusWave,
        };
        top += dip(STATUS_HEIGHT, dpi);
        index = 2;
    }

    while index < entries.len() {
        let (height, kind) = match &entries[index] {
            MenuEntry::Separator => (SEPARATOR_HEIGHT, RowKind::Separator),
            MenuEntry::Submenu(_) => (ROW_HEIGHT, RowKind::Submenu),
            MenuEntry::Item(item) => (
                ROW_HEIGHT,
                match item.action {
                    Some(Action::ToggleUseIcue | Action::ToggleStartup) => RowKind::Toggle,
                    Some(Action::Exit) => RowKind::Exit,
                    _ => RowKind::Action,
                },
            ),
        };
        rows[index] = Row {
            top,
            height: dip(height, dpi),
            kind,
        };
        top += dip(height, dpi);
        index += 1;
    }

    (rows, top + dip(BOTTOM_PADDING, dpi))
}

/// Second-level items: rows are uniform 28 DIP action rows.
#[derive(Debug, Clone)]
struct SubmenuView {
    items: Vec<MenuItem>,
    rows: Vec<Row>,
    width: i32,
    height: i32,
}

impl SubmenuView {
    fn new(items: &[MenuItem], dpi: u32) -> Self {
        let width = dip(SUBMENU_WIDTH, dpi);
        let height = dip(ROW_HEIGHT, dpi);
        let mut rows = Vec::with_capacity(items.len());
        let mut top = dip(TOP_PADDING, dpi);
        for _ in items {
            rows.push(Row {
                top,
                height,
                kind: RowKind::Action,
            });
            top += height;
        }
        Self {
            items: items.to_vec(),
            rows,
            width,
            height: top + dip(BOTTOM_PADDING, dpi),
        }
    }

    fn row_at(&self, y: i32) -> Option<usize> {
        self.rows
            .iter()
            .position(|row| y >= row.top && y < row.top + row.height)
    }

    fn is_selectable(&self, index: usize) -> bool {
        matches!(
            self.items.get(index),
            Some(MenuItem {
                action: Some(_),
                enabled: true,
                ..
            })
        )
    }

    fn action_at(&self, index: usize) -> Option<Action> {
        match self.items.get(index) {
            Some(MenuItem {
                action,
                enabled: true,
                ..
            }) => *action,
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct OpenSubmenu {
    parent: usize,
    origin: POINT,
    width: i32,
    height: i32,
}

// ---- State ----------------------------------------------------------------

struct PopupState {
    hwnd: HWND,
    view: TrayPopupView,
    owner: HWND,
    submenu_view: Option<SubmenuView>,
    submenu: Option<OpenSubmenu>,
    active_root: Option<usize>,
    active_sub: Option<usize>,
    focus_sub: bool,
    keyboard: bool,
    action: Option<Action>,
    finished: bool,
    activated: bool,
    tracking_leave: bool,
    mouse_down: Option<Hit>,
    pending_submenu: Option<usize>,
    timer_armed: bool,
    root_origin: POINT,
    root_client: POINT,
    sub_client: Option<POINT>,
    window_size: (i32, i32),
    fonts: Option<PaintFonts>,
    font_dpi: u32,
}

impl PopupState {
    fn begin(&mut self) {
        self.cancel_timer();
        self.active_root = None;
        self.active_sub = None;
        self.focus_sub = false;
        self.keyboard = false;
        self.action = None;
        self.finished = false;
        self.activated = false;
        self.tracking_leave = false;
        self.mouse_down = None;
        self.pending_submenu = None;
        self.submenu = None;
        self.submenu_view = None;
        self.root_origin = POINT { x: 0, y: 0 };
        self.root_client = POINT { x: 0, y: 0 };
        self.sub_client = None;
        self.window_size = (self.view.width, self.view.height);
        if self.fonts.is_none() || self.font_dpi != self.view.dpi {
            self.fonts = Some(PaintFonts::new(self.view.dpi));
            self.font_dpi = self.view.dpi;
        }
    }

    fn finish(&mut self, action: Option<Action>) {
        if self.finished {
            return;
        }
        self.cancel_timer();
        self.action = action;
        self.finished = true;
        self.active_root = None;
        self.active_sub = None;
        self.submenu = None;
        self.submenu_view = None;
        self.mouse_down = None;
        unsafe {
            let _ = ReleaseCapture();
            // Wake the modal GetMessage loop if a message finished the popup.
            let _ = PostMessageW(Some(self.hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        }
    }

    fn take_result(&mut self) -> Option<Action> {
        self.cancel_timer();
        self.finished = true;
        self.active_root = None;
        self.active_sub = None;
        self.submenu = None;
        self.submenu_view = None;
        self.action.take()
    }

    fn arm_timer(&mut self, parent: usize) {
        if self.timer_armed && self.pending_submenu == Some(parent) {
            return;
        }
        self.pending_submenu = Some(parent);
        self.timer_armed = true;
        unsafe {
            SetTimer(Some(self.hwnd), SUBMENU_TIMER_ID, HOVER_DELAY_MS, None);
        }
    }

    fn cancel_timer(&mut self) {
        self.pending_submenu = None;
        if self.timer_armed {
            self.timer_armed = false;
            let _ = unsafe { KillTimer(Some(self.hwnd), SUBMENU_TIMER_ID) };
        }
    }

    fn hit(&self, x: i32, y: i32) -> Hit {
        if let (Some(open), Some(origin), Some(view)) =
            (self.submenu, self.sub_client, self.submenu_view.as_ref())
        {
            let lx = x - origin.x;
            let ly = y - origin.y;
            if lx >= 0 && lx < open.width && ly >= 0 && ly < open.height {
                return match view.row_at(ly) {
                    Some(index) => Hit::Sub(index),
                    None => Hit::Dead,
                };
            }
        }
        let lx = x - self.root_client.x;
        let ly = y - self.root_client.y;
        if lx >= 0 && lx < self.view.width && ly >= 0 && ly < self.view.height {
            return match self.view.row_at(ly) {
                Some(index) => Hit::Root(index),
                None => Hit::Dead,
            };
        }
        Hit::Dead
    }

    fn open_submenu(&mut self, parent: usize, by_keyboard: bool) {
        let Some(items) = self.view.submenu_items(parent) else {
            return;
        };
        if items.is_empty() {
            return;
        }
        let Some(row) = self.view.rows.get(parent) else {
            return;
        };
        let sub = SubmenuView::new(items, self.view.dpi);
        let area = work_area_at(self.root_origin).unwrap_or(WorkArea {
            left: self.root_origin.x,
            top: self.root_origin.y,
            right: self.root_origin.x + self.view.width,
            bottom: self.root_origin.y + self.view.height,
        });
        let origin = place_submenu(
            self.root_origin,
            self.view.width,
            row.top,
            sub.width,
            sub.height,
            area,
        );
        self.active_sub = if by_keyboard {
            edge_selection(sub.items.len(), false, |index| sub.is_selectable(index))
        } else {
            None
        };
        self.active_root = Some(parent);
        self.focus_sub = true;
        self.submenu = Some(OpenSubmenu {
            parent,
            origin,
            width: sub.width,
            height: sub.height,
        });
        self.submenu_view = Some(sub);
        self.mouse_down = None;
        self.cancel_timer();
        self.relayout();
    }

    fn close_submenu(&mut self) {
        if self.submenu.take().is_some() {
            self.submenu_view = None;
            self.active_sub = None;
            self.focus_sub = false;
            self.relayout();
        }
    }

    /// Recompute the window rectangle and region for the current root/submenu
    /// panels and move the window without activating it.
    fn relayout(&mut self) {
        let root = self.root_origin;
        let mut min_x = root.x;
        let mut min_y = root.y;
        let mut max_x = root.x + self.view.width;
        let mut max_y = root.y + self.view.height;
        if let Some(sub) = self.submenu {
            min_x = min_x.min(sub.origin.x);
            min_y = min_y.min(sub.origin.y);
            max_x = max_x.max(sub.origin.x + sub.width);
            max_y = max_y.max(sub.origin.y + sub.height);
        }
        let width = (max_x - min_x).max(1);
        let height = (max_y - min_y).max(1);
        self.root_client = POINT {
            x: root.x - min_x,
            y: root.y - min_y,
        };
        self.sub_client = self.submenu.map(|sub| POINT {
            x: sub.origin.x - min_x,
            y: sub.origin.y - min_y,
        });
        self.window_size = (width, height);

        let region = build_region(
            self.root_client,
            self.view.width,
            self.view.height,
            self.sub_client.zip(self.submenu),
            self.view.dpi,
        );
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                min_x,
                min_y,
                width,
                height,
                SWP_NOACTIVATE,
            );
            if !region.is_invalid() && SetWindowRgn(self.hwnd, Some(region), true) == 0 {
                let _ = DeleteObject(HGDIOBJ(region.0));
            }
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn move_root(&mut self, direction: isize) {
        self.active_root = step_selection(
            self.view.entries.len(),
            self.active_root,
            direction,
            |index| self.view.is_selectable(index),
        );
    }

    fn move_sub(&mut self, direction: isize) {
        let Some(sub) = &self.submenu_view else {
            return;
        };
        self.active_sub = step_selection(sub.items.len(), self.active_sub, direction, |index| {
            sub.is_selectable(index)
        });
        self.focus_sub = true;
    }

    fn edge_root(&mut self, last: bool) {
        self.active_root = edge_selection(self.view.entries.len(), last, |index| {
            self.view.is_selectable(index)
        });
    }

    fn edge_sub(&mut self, last: bool) {
        let Some(sub) = &self.submenu_view else {
            return;
        };
        self.active_sub = edge_selection(sub.items.len(), last, |index| sub.is_selectable(index));
        self.focus_sub = true;
    }
}

fn step_selection(
    count: usize,
    current: Option<usize>,
    direction: isize,
    selectable: impl Fn(usize) -> bool,
) -> Option<usize> {
    if count == 0 {
        return None;
    }
    let count = count as isize;
    let start = match current {
        Some(index) => index as isize,
        None if direction > 0 => -1,
        None => count,
    };
    let mut candidate = start;
    for _ in 0..count {
        candidate = (candidate + direction).rem_euclid(count);
        if selectable(candidate as usize) {
            return Some(candidate as usize);
        }
    }
    None
}

fn edge_selection(count: usize, last: bool, selectable: impl Fn(usize) -> bool) -> Option<usize> {
    if last {
        (0..count).rev().find(|index| selectable(*index))
    } else {
        (0..count).find(|index| selectable(*index))
    }
}

// ---- Window ---------------------------------------------------------------

/// Owns one hidden top-level popup window for repeated `show` calls.
pub struct TrayPopup {
    hwnd: HWND,
    state: Box<RefCell<PopupState>>,
    _class: WindowClass,
    _thread_bound: PhantomData<Rc<()>>,
}

impl TrayPopup {
    pub fn create(owner: HWND, view: TrayPopupView) -> Result<Self> {
        let instance: HINSTANCE = unsafe { GetModuleHandleW(None) }?.into();
        let sequence = CLASS_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let class_name = wide(&format!("{CLASS_PREFIX}.{sequence}"));
        let cursor = unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default();
        let registration = unsafe {
            RegisterClassW(&WNDCLASSW {
                style: WNDCLASS_STYLES(CS_DROPSHADOW.0),
                lpfnWndProc: Some(wndproc),
                hInstance: instance,
                hCursor: cursor,
                lpszClassName: PCWSTR(class_name.as_ptr()),
                ..WNDCLASSW::default()
            })
        };
        if registration == 0 {
            return Err(Error::from_win32());
        }
        let class = WindowClass {
            instance,
            name: class_name,
        };

        let safe_owner = (!owner.is_invalid()).then_some(owner);
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                PCWSTR(class.name.as_ptr()),
                w!("NoiseToggle tray menu"),
                WS_POPUP,
                0,
                0,
                view.width,
                view.height,
                safe_owner,
                None,
                Some(instance),
                None,
            )
        }?;

        let state = Box::new(RefCell::new(PopupState {
            hwnd,
            view,
            owner,
            submenu_view: None,
            submenu: None,
            active_root: None,
            active_sub: None,
            focus_sub: false,
            keyboard: false,
            action: None,
            finished: true,
            activated: false,
            tracking_leave: false,
            mouse_down: None,
            pending_submenu: None,
            timer_armed: false,
            root_origin: POINT { x: 0, y: 0 },
            root_client: POINT { x: 0, y: 0 },
            sub_client: None,
            window_size: (0, 0),
            fonts: None,
            font_dpi: 0,
        }));
        unsafe {
            SetWindowLongPtrW(
                hwnd,
                GWLP_USERDATA,
                (&*state as *const RefCell<PopupState>) as isize,
            );
            configure_window(hwnd, &state.borrow().view);
        }

        Ok(Self {
            hwnd,
            state,
            _class: class,
            _thread_bound: PhantomData,
        })
    }

    /// Show the popup at the cursor and run its modal message loop.
    pub fn show(&mut self) -> Option<Action> {
        let mut cursor = POINT::default();
        unsafe { GetCursorPos(&mut cursor) }.ok()?;
        self.show_at(cursor)
    }

    /// Shows the same popup at a caller-supplied point in screen coordinates.
    pub fn show_at(&mut self, cursor: POINT) -> Option<Action> {
        if !unsafe { IsWindow(Some(self.hwnd)).as_bool() } {
            return None;
        }

        let metrics =
            monitor_metrics(unsafe { MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST) });
        {
            let mut state = self.state.borrow_mut();
            if let Some(metrics) = metrics
                && metrics.dpi != state.view.dpi
            {
                let entries = state.view.entries.clone();
                state.view = TrayPopupView::new(&entries, metrics.dpi);
            }
            state.begin();
        }

        let (width, height, owner) = {
            let state = self.state.borrow();
            (state.view.width, state.view.height, state.owner)
        };
        let (x, y) = match metrics {
            Some(metrics) => place_in_work_area(cursor, width, height, metrics.area),
            None => (cursor.x, cursor.y),
        };
        {
            let mut state = self.state.borrow_mut();
            state.root_origin = POINT { x, y };
            state.relayout();
        }
        let previous_foreground = unsafe { GetForegroundWindow() };

        unsafe {
            if is_valid_window(owner) {
                let _ = SetForegroundWindow(owner);
            }
        }
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            let _ = SetForegroundWindow(self.hwnd);
            let _ = SetFocus(Some(self.hwnd));
            let _ = windows::Win32::Graphics::Gdi::UpdateWindow(self.hwnd);
        }

        let mut message = MSG::default();
        let mut repost_quit = false;
        loop {
            if self.state.borrow().finished || !is_valid_window(self.hwnd) {
                break;
            }
            let result = unsafe { GetMessageW(&mut message, None, 0, 0) };
            if result.0 == -1 {
                break;
            }
            if result.0 == 0 {
                repost_quit = true;
                break;
            }
            let _ = unsafe { TranslateMessage(&message) };
            unsafe { DispatchMessageW(&message) };
        }

        unsafe {
            let restore_foreground = GetForegroundWindow() == self.hwnd;
            let _ = ShowWindow(self.hwnd, SW_HIDE);
            let restore = if is_valid_window(previous_foreground) {
                previous_foreground
            } else {
                owner
            };
            if restore_foreground && is_valid_window(restore) {
                let _ = SetForegroundWindow(restore);
            }
            if repost_quit {
                PostQuitMessage(message.wParam.0 as i32);
            }
        }
        self.state.borrow_mut().take_result()
    }
}

pub fn show(owner: HWND, entries: &[MenuEntry]) -> Option<Action> {
    let view = TrayPopupView::for_owner(owner, entries);
    match TrayPopup::create(owner, view) {
        Ok(mut menu) => menu.show(),
        Err(_) => crate::tray_popup::show(owner, entries),
    }
}

impl Drop for TrayPopup {
    fn drop(&mut self) {
        self.state.borrow_mut().cancel_timer();
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

struct WindowClass {
    instance: HINSTANCE,
    name: Vec<u16>,
}

impl Drop for WindowClass {
    fn drop(&mut self) {
        unsafe {
            let _ = UnregisterClassW(PCWSTR(self.name.as_ptr()), Some(self.instance));
        }
    }
}

// ---- Message handling -----------------------------------------------------

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let pointer = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<PopupState>;
    let Some(state) = (unsafe { pointer.as_ref() }) else {
        return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
    };

    match message {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            if let Ok(state) = state.try_borrow() {
                paint_window(hwnd, &state);
            } else {
                unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
            }
            LRESULT(0)
        }
        WM_PRINTCLIENT => {
            let target = HDC(wparam.0 as *mut _);
            if !target.is_invalid()
                && let Ok(state) = state.try_borrow()
            {
                paint_surface(target, &state);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = point_from_lparam(lparam);
            if let Ok(mut state) = state.try_borrow_mut() {
                if !state.tracking_leave {
                    state.tracking_leave = true;
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = unsafe { TrackMouseEvent(&mut track) };
                }
                if hover(&mut state, x, y) {
                    invalidate(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            if let Ok(mut state) = state.try_borrow_mut() {
                state.tracking_leave = false;
                state.cancel_timer();
                state.active_root = None;
                state.active_sub = None;
            }
            invalidate(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = point_from_lparam(lparam);
            if let Ok(mut state) = state.try_borrow_mut() {
                let _ = unsafe { SetFocus(Some(hwnd)) };
                unsafe { SetCapture(hwnd) };
                mouse_down(&mut state, x, y);
            }
            invalidate(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            unsafe {
                let _ = ReleaseCapture();
            }
            let (x, y) = point_from_lparam(lparam);
            if let Ok(mut state) = state.try_borrow_mut() {
                mouse_up(&mut state, x, y);
            }
            invalidate(hwnd);
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let key = wparam.0 as u16;
            if let Ok(mut state) = state.try_borrow_mut() {
                state.keyboard = true;
                key_down(&mut state, key);
            }
            let finished = state.borrow().finished;
            if !finished {
                invalidate(hwnd);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == SUBMENU_TIMER_ID
                && let Ok(mut state) = state.try_borrow_mut()
            {
                // SetTimer is periodic; kill it so nothing keeps running.
                state.timer_armed = false;
                let _ = unsafe { KillTimer(Some(hwnd), SUBMENU_TIMER_ID) };
                if let Some(parent) = state.pending_submenu.take()
                    && state.submenu.is_none()
                    && state.active_root == Some(parent)
                    && state.view.is_selectable(parent)
                    && state.view.is_submenu(parent)
                {
                    state.open_submenu(parent, false);
                    invalidate(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if let Ok(mut state) = state.try_borrow_mut() {
                if wparam.0 as u32 & 0xFFFF != WA_INACTIVE {
                    state.activated = true;
                } else if state.activated {
                    state.finish(None);
                }
            }
            LRESULT(0)
        }
        WM_CANCELMODE | WM_CLOSE => {
            if let Ok(mut state) = state.try_borrow_mut() {
                state.finish(None);
            }
            LRESULT(0)
        }
        WM_NCDESTROY => unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DefWindowProcW(hwnd, message, wparam, lparam)
        },
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

fn invalidate(hwnd: HWND) {
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(hwnd), None, false);
    }
}

fn hover(state: &mut PopupState, x: i32, y: i32) -> bool {
    let hit = state.hit(x, y);
    let mut changed = false;
    match hit {
        Hit::Root(index) => {
            state.keyboard = false;
            state.cancel_timer();
            let is_submenu = state.view.is_submenu(index);
            if state.active_root != Some(index) {
                state.active_root = Some(index);
                changed = true;
            }
            if is_submenu {
                state.active_sub = None;
                if state.submenu.map(|sub| sub.parent) != Some(index) {
                    state.close_submenu();
                    changed = true;
                }
                if state.submenu.is_none() && state.view.is_selectable(index) {
                    state.arm_timer(index);
                }
            } else {
                state.active_sub = None;
                if state.submenu.is_some() {
                    state.close_submenu();
                    changed = true;
                }
            }
            state.focus_sub = false;
        }
        Hit::Sub(index) => {
            state.keyboard = false;
            state.cancel_timer();
            if state.submenu.is_some() {
                state.focus_sub = true;
                if state.active_sub != Some(index) {
                    state.active_sub = Some(index);
                    changed = true;
                }
            }
        }
        Hit::Dead => {
            state.cancel_timer();
        }
    }
    changed
}

fn mouse_down(state: &mut PopupState, x: i32, y: i32) {
    let hit = state.hit(x, y);
    state.keyboard = false;
    state.mouse_down = Some(hit);
    match hit {
        Hit::Root(index) => {
            state.active_root = Some(index);
            state.active_sub = None;
            state.focus_sub = false;
            state.cancel_timer();
            // Open the submenu on the press so the release cannot also hit an
            // item of the menu that press opened.
            if state.view.is_submenu(index)
                && state.view.is_selectable(index)
                && state.submenu.map(|sub| sub.parent) != Some(index)
            {
                state.open_submenu(index, false);
            }
        }
        Hit::Sub(index) => {
            state.focus_sub = true;
            state.active_sub = Some(index);
            state.cancel_timer();
        }
        Hit::Dead => {
            state.cancel_timer();
        }
    }
}

fn mouse_up(state: &mut PopupState, x: i32, y: i32) {
    let hit = state.hit(x, y);
    let down = state.mouse_down.take();
    match hit {
        Hit::Root(index) => {
            if state.view.is_submenu(index) {
                if state.submenu.is_none() && state.view.is_selectable(index) {
                    state.open_submenu(index, false);
                }
                return;
            }
            if state.submenu.is_some_and(|sub| sub.parent != index) {
                state.close_submenu();
            }
            if down == Some(Hit::Root(index))
                && state.view.is_selectable(index)
                && let Some(action) = state.view.action_at(index)
            {
                state.finish(Some(action));
            }
        }
        Hit::Sub(index) => {
            state.focus_sub = true;
            state.active_sub = Some(index);
            if down == Some(Hit::Sub(index))
                && let Some(sub) = &state.submenu_view
                && sub.is_selectable(index)
                && let Some(action) = sub.action_at(index)
            {
                state.finish(Some(action));
            }
        }
        Hit::Dead => state.finish(None),
    }
}

fn key_down(state: &mut PopupState, key: u16) {
    if key == VK_ESCAPE.0 {
        if state.submenu.is_some() {
            state.close_submenu();
        } else {
            state.finish(None);
        }
        return;
    }
    if key == VK_LEFT.0 {
        state.close_submenu();
        return;
    }
    if key == VK_RIGHT.0 {
        if !state.focus_sub
            && let Some(index) = state.active_root
            && state.view.is_submenu(index)
            && state.view.is_selectable(index)
        {
            state.open_submenu(index, true);
        }
        return;
    }
    if key == VK_RETURN.0 {
        if state.submenu.is_some() {
            if let (Some(index), Some(sub)) = (state.active_sub, &state.submenu_view)
                && sub.is_selectable(index)
                && let Some(action) = sub.action_at(index)
            {
                state.finish(Some(action));
            }
            return;
        }
        if let Some(index) = state.active_root {
            if state.view.is_submenu(index) {
                if state.view.is_selectable(index) {
                    state.open_submenu(index, true);
                }
            } else if state.view.is_selectable(index)
                && let Some(action) = state.view.action_at(index)
            {
                state.finish(Some(action));
            }
        }
        return;
    }
    let direction = if key == VK_UP.0 {
        -1
    } else if key == VK_DOWN.0 {
        1
    } else if key == VK_HOME.0 || key == VK_END.0 {
        0
    } else {
        return;
    };
    if state.submenu.is_some() {
        if direction == 0 {
            state.edge_sub(key == VK_END.0);
        } else {
            state.move_sub(direction);
        }
    } else if direction == 0 {
        state.edge_root(key == VK_END.0);
    } else {
        state.move_root(direction);
    }
}

// ---- Placement ------------------------------------------------------------

fn monitor_metrics(monitor: HMONITOR) -> Option<MonitorMetrics> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..MONITORINFO::default()
    };
    if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        return None;
    }
    let mut dpi_x = 0u32;
    let mut dpi_y = 0u32;
    let dpi = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }
        .ok()
        .filter(|_| dpi_x > 0)
        .map(|_| dpi_x)
        .unwrap_or(96);
    Some(MonitorMetrics {
        area: WorkArea {
            left: info.rcWork.left,
            top: info.rcWork.top,
            right: info.rcWork.right,
            bottom: info.rcWork.bottom,
        },
        dpi,
    })
}

fn work_area_at(point: POINT) -> Option<WorkArea> {
    monitor_metrics(unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) }).map(|m| m.area)
}

fn place_in_work_area(cursor: POINT, width: i32, height: i32, area: WorkArea) -> (i32, i32) {
    let max_x = (area.left + (area.width() - width).max(0)).max(area.left);
    let max_y = (area.top + (area.height() - height).max(0)).max(area.top);
    // Slide along the work-area edge when the preferred rightward position
    // would overflow, whichever taskbar edge the tray icon is on.
    let x = cursor.x.clamp(area.left, max_x);
    let y = if cursor.y + height > area.bottom {
        cursor.y - height
    } else {
        cursor.y
    }
    .clamp(area.top, max_y);
    (x, y)
}

/// Place the submenu beside the parent row: right, else left, clamped to the
/// work area horizontally and vertically.
fn place_submenu(
    root: POINT,
    root_width: i32,
    parent_top: i32,
    width: i32,
    height: i32,
    area: WorkArea,
) -> POINT {
    let mut x = root.x + root_width + SUBMENU_GAP;
    if x + width > area.right {
        x = root.x - SUBMENU_GAP - width;
    }
    if x + width > area.right {
        x = (area.right - width).max(area.left);
    }
    if x < area.left {
        x = area.left;
    }
    let mut y = root.y + parent_top;
    let max_y = (area.bottom - height).max(area.top);
    if y > max_y {
        y = max_y;
    }
    if y < area.top {
        y = area.top;
    }
    POINT { x, y }
}

fn is_valid_window(hwnd: HWND) -> bool {
    !hwnd.is_invalid() && unsafe { IsWindow(Some(hwnd)).as_bool() }
}

fn point_from_lparam(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam.0 & 0xFFFF) as u16 as i16 as i32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
    (x, y)
}

// ---- Window configuration / regions --------------------------------------

fn configure_window(hwnd: HWND, view: &TrayPopupView) {
    let dark = 1i32;
    // The window region already rounds each panel and the panels paint their
    // own 1 px border. DWM rounding/border follow the whole window rectangle,
    // which spans root + submenu, and drew a ghost outline around the empty
    // part of that rectangle. Turn both off.
    let rounded = 1i32; // DWMWCP_DONOTROUND
    let no_border = 0xFFFF_FFFEu32; // DWMWA_COLOR_NONE
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            windows::Win32::Graphics::Dwm::DWMWA_BORDER_COLOR,
            (&no_border as *const u32).cast(),
            size_of::<u32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark as *const i32).cast(),
            size_of::<i32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&rounded as *const i32).cast(),
            size_of::<i32>() as u32,
        );
        let region = build_region(
            POINT { x: 0, y: 0 },
            view.width,
            view.height,
            None,
            view.dpi,
        );
        if !region.is_invalid() && SetWindowRgn(hwnd, Some(region), true) == 0 {
            let _ = DeleteObject(HGDIOBJ(region.0));
        }
    }
}

fn build_region(
    root: POINT,
    root_width: i32,
    root_height: i32,
    sub: Option<(POINT, OpenSubmenu)>,
    dpi: u32,
) -> windows::Win32::Graphics::Gdi::HRGN {
    let diameter = dip((PANEL_RADIUS * 2.0) as i32, dpi).max(1);
    let region = unsafe {
        CreateRoundRectRgn(
            root.x,
            root.y,
            root.x + root_width + 1,
            root.y + root_height + 1,
            diameter,
            diameter,
        )
    };
    if let Some((origin, submenu)) = sub {
        let part = unsafe {
            CreateRoundRectRgn(
                origin.x,
                origin.y,
                origin.x + submenu.width + 1,
                origin.y + submenu.height + 1,
                diameter,
                diameter,
            )
        };
        if !part.is_invalid() {
            unsafe {
                let _ = CombineRgn(Some(region), Some(region), Some(part), RGN_OR);
                let _ = DeleteObject(HGDIOBJ(part.0));
            }
        }
    }
    region
}

// ---- Painting -------------------------------------------------------------

struct PaintFonts {
    body: HFONT,
}

impl PaintFonts {
    fn new(dpi: u32) -> Self {
        Self {
            body: menu_font(dpi, 9.5, FONT_WEIGHT_NORMAL),
        }
    }
}

impl Drop for PaintFonts {
    fn drop(&mut self) {
        if !self.body.is_invalid() {
            let _ = unsafe { DeleteObject(HGDIOBJ(self.body.0)) };
        }
    }
}

fn menu_font(dpi: u32, points: f32, weight: i32) -> HFONT {
    let height = -((points * dpi as f32 / 72.0).round() as i32);
    let face = wide(FONT_NAME);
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

fn paint_window(hwnd: HWND, state: &PopupState) {
    unsafe {
        let mut paint = PAINTSTRUCT::default();
        let target = BeginPaint(hwnd, &mut paint);
        let (width, height) = state.window_size;
        let buffer = CreateCompatibleDC(Some(target));
        let bitmap = if !buffer.is_invalid() {
            CreateCompatibleBitmap(target, width.max(1), height.max(1))
        } else {
            Default::default()
        };

        if !buffer.is_invalid() && !bitmap.is_invalid() {
            let original = SelectObject(buffer, HGDIOBJ(bitmap.0));
            paint_surface(buffer, state);
            let _ = BitBlt(target, 0, 0, width, height, Some(buffer), 0, 0, SRCCOPY);
            SelectObject(buffer, original);
        } else {
            paint_surface(target, state);
        }

        if !bitmap.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
        }
        if !buffer.is_invalid() {
            let _ = DeleteDC(buffer);
        }
        let _ = EndPaint(hwnd, &paint);
    }
}

fn paint_surface(hdc: HDC, state: &PopupState) {
    let Ok(graphics) = (unsafe { Graphics::from_hdc(hdc) }) else {
        return;
    };
    let dpi = state.view.dpi;
    let _ = graphics.clear(argb(palette::BACKGROUND));

    let root = Panel {
        x: state.root_client.x,
        y: state.root_client.y,
        width: state.view.width,
        height: state.view.height,
    };
    draw_panel(&graphics, root, dpi);

    let fonts = state.fonts.as_ref();
    let Some(fonts) = fonts else {
        return;
    };

    let saved = unsafe { SaveDC(hdc) };
    if saved != 0 {
        unsafe {
            SetBkMode(hdc, TRANSPARENT);
        }
    }

    paint_status_row(hdc, &graphics, state, fonts, root, 0);
    paint_status_row(hdc, &graphics, state, fonts, root, 1);

    for index in 2..state.view.entries.len() {
        let row = state.view.rows[index];
        let top = root.y + row.top;
        match &state.view.entries[index] {
            MenuEntry::Separator => {
                let inset = dip(12, dpi);
                let _ = graphics.fill_rounded(
                    argb(palette::BORDER),
                    (root.x + inset) as f32,
                    (top + row.height / 2) as f32,
                    (root.width - inset * 2).max(1) as f32,
                    dip_f(1.0, dpi),
                    0.5,
                );
            }
            MenuEntry::Item(item) => {
                paint_action_row(hdc, &graphics, state, fonts, root, index, row, item);
            }
            MenuEntry::Submenu(sub) => {
                paint_submenu_row(hdc, &graphics, state, fonts, root, index, row, sub);
            }
        }
    }

    if let (Some(sub), Some(origin)) = (&state.submenu_view, state.sub_client) {
        let panel = Panel {
            x: origin.x,
            y: origin.y,
            width: sub.width,
            height: sub.height,
        };
        draw_panel(&graphics, panel, dpi);
        for index in 0..sub.items.len() {
            paint_sub_item(hdc, &graphics, state, fonts, panel, index, sub);
        }
    }

    if saved != 0 {
        let _ = unsafe { RestoreDC(hdc, saved) };
    }
}

fn draw_panel(graphics: &Graphics, panel: Panel, dpi: u32) {
    let _ = graphics.fill_rounded(
        argb(palette::CARD),
        panel.x as f32,
        panel.y as f32,
        panel.width as f32,
        panel.height as f32,
        dip_f(PANEL_RADIUS, dpi),
    );
    let inset = dip_f(0.5, dpi);
    let _ = graphics.stroke_rounded(
        argb(palette::BORDER),
        panel.x as f32 + inset,
        panel.y as f32 + inset,
        panel.width as f32 - inset * 2.0,
        panel.height as f32 - inset * 2.0,
        dip_f(PANEL_RADIUS, dpi),
    );
}

fn paint_status_row(
    hdc: HDC,
    _graphics: &Graphics,
    state: &PopupState,
    fonts: &PaintFonts,
    panel: Panel,
    index: usize,
) {
    let (Some(entry), Some(row)) = (state.view.entries.get(index), state.view.rows.get(index))
    else {
        return;
    };
    let MenuEntry::Item(item) = entry else {
        return;
    };
    let dpi = state.view.dpi;
    let icon_size = dip(ICON_SIZE, dpi);
    let icon_left = panel.x + dip(ICON_LEFT, dpi);
    let top = panel.y + row.top;
    let icon_top = top + (row.height - icon_size) / 2;
    let icon = if index == 1 {
        Icon::Wave
    } else {
        action_icon(item.action, &item.label)
    };
    draw_icon(
        hdc,
        ui_rect(icon_left, icon_top, icon_size, icon_size),
        icon,
        argb(palette::SECONDARY_TEXT),
    );
    let label = if index == 0 {
        item.label.strip_prefix("Mode: ").unwrap_or(&item.label)
    } else {
        &item.label
    };
    let color = if index == 0 {
        palette::PRIMARY_TEXT
    } else {
        palette::SECONDARY_TEXT
    };
    draw_text_line(
        hdc,
        fonts.body,
        label,
        RECT {
            left: panel.x + dip(TEXT_LEFT, dpi),
            top,
            right: panel.x + panel.width - dip(RIGHT_INSET, dpi),
            bottom: top + row.height,
        },
        color,
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_action_row(
    hdc: HDC,
    graphics: &Graphics,
    state: &PopupState,
    fonts: &PaintFonts,
    panel: Panel,
    index: usize,
    row: Row,
    item: &MenuItem,
) {
    let dpi = state.view.dpi;
    let selectable = item.enabled && item.action.is_some();
    let top = panel.y + row.top;
    draw_row_background(
        graphics,
        panel,
        row,
        dpi,
        selectable,
        state.mouse_down == Some(Hit::Root(index)),
        state.active_root == Some(index),
    );
    if selectable && state.keyboard && state.active_root == Some(index) {
        draw_focus(graphics, panel, row, dpi);
    }

    let icon_size = dip(ICON_SIZE, dpi);
    let icon_left = panel.x + dip(ICON_LEFT, dpi);
    let icon_top = top + (row.height - icon_size) / 2;
    let icon_color = if item.enabled {
        palette::SECONDARY_TEXT
    } else {
        palette::FAINT_TEXT
    };
    draw_icon(
        hdc,
        ui_rect(icon_left, icon_top, icon_size, icon_size),
        action_icon(item.action, &item.label),
        argb(icon_color),
    );

    let control = if row.kind == RowKind::Toggle {
        dip(SWITCH_WIDTH, dpi) + dip(16, dpi)
    } else {
        dip(8, dpi)
    };
    let text_right = panel.x + panel.width - dip(RIGHT_INSET, dpi) - control;
    draw_text_line(
        hdc,
        fonts.body,
        &item.label,
        RECT {
            left: panel.x + dip(TEXT_LEFT, dpi),
            top,
            right: text_right,
            bottom: top + row.height,
        },
        if item.enabled {
            palette::PRIMARY_TEXT
        } else {
            palette::FAINT_TEXT
        },
    );

    if row.kind == RowKind::Toggle {
        let switch_x = panel.x + panel.width - dip(RIGHT_INSET, dpi) - dip(SWITCH_WIDTH, dpi);
        let switch_y = top + (row.height - dip(SWITCH_HEIGHT, dpi)) / 2;
        draw_switch(
            graphics,
            dpi,
            switch_x,
            switch_y,
            item.checked,
            item.enabled,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_submenu_row(
    hdc: HDC,
    graphics: &Graphics,
    state: &PopupState,
    fonts: &PaintFonts,
    panel: Panel,
    index: usize,
    row: Row,
    sub: &Submenu,
) {
    let dpi = state.view.dpi;
    let selectable = state.view.is_selectable(index);
    let open = state.submenu.map(|submenu| submenu.parent) == Some(index);
    let top = panel.y + row.top;
    if selectable && open {
        draw_row_fill(
            graphics,
            panel,
            row,
            dpi,
            palette::SELECTED,
            dip_f(ROW_RADIUS, dpi),
        );
    } else {
        draw_row_background(
            graphics,
            panel,
            row,
            dpi,
            selectable,
            state.mouse_down == Some(Hit::Root(index)),
            state.active_root == Some(index) && !state.focus_sub,
        );
    }
    if selectable && state.keyboard && state.active_root == Some(index) && !state.focus_sub {
        draw_focus(graphics, panel, row, dpi);
    }

    let icon_size = dip(ICON_SIZE, dpi);
    let icon_top = top + (row.height - icon_size) / 2;
    draw_icon(
        hdc,
        ui_rect(
            panel.x + dip(ICON_LEFT, dpi),
            icon_top,
            icon_size,
            icon_size,
        ),
        Icon::Integrations,
        argb(palette::SECONDARY_TEXT),
    );
    let chevron = dip(ICON_SIZE, dpi);
    let chevron_x = panel.x + panel.width - dip(RIGHT_INSET, dpi) - chevron;
    draw_icon(
        hdc,
        ui_rect(chevron_x, icon_top, chevron, chevron),
        Icon::ChevronRight,
        argb(palette::SECONDARY_TEXT),
    );
    draw_text_line(
        hdc,
        fonts.body,
        &sub.label,
        RECT {
            left: panel.x + dip(TEXT_LEFT, dpi),
            top,
            right: chevron_x - dip(8, dpi),
            bottom: top + row.height,
        },
        palette::PRIMARY_TEXT,
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_sub_item(
    hdc: HDC,
    graphics: &Graphics,
    state: &PopupState,
    fonts: &PaintFonts,
    panel: Panel,
    index: usize,
    sub: &SubmenuView,
) {
    let dpi = state.view.dpi;
    let Some(item) = sub.items.get(index) else {
        return;
    };
    let row = sub.rows[index];
    let selectable = sub.is_selectable(index);
    let top = panel.y + row.top;
    draw_row_background(
        graphics,
        panel,
        row,
        dpi,
        selectable,
        state.mouse_down == Some(Hit::Sub(index)),
        state.active_sub == Some(index),
    );
    if selectable && state.keyboard && state.focus_sub && state.active_sub == Some(index) {
        draw_focus(graphics, panel, row, dpi);
    }

    let icon_size = dip(ICON_SIZE, dpi);
    let icon_top = top + (row.height - icon_size) / 2;
    draw_icon(
        hdc,
        ui_rect(
            panel.x + dip(ICON_LEFT, dpi),
            icon_top,
            icon_size,
            icon_size,
        ),
        action_icon(item.action, &item.label),
        argb(if item.enabled {
            palette::SECONDARY_TEXT
        } else {
            palette::FAINT_TEXT
        }),
    );
    draw_text_line(
        hdc,
        fonts.body,
        &item.label,
        RECT {
            left: panel.x + dip(TEXT_LEFT, dpi),
            top,
            right: panel.x + panel.width - dip(RIGHT_INSET, dpi),
            bottom: top + row.height,
        },
        if item.enabled {
            palette::PRIMARY_TEXT
        } else {
            palette::FAINT_TEXT
        },
    );
}

fn draw_row_background(
    graphics: &Graphics,
    panel: Panel,
    row: Row,
    dpi: u32,
    selectable: bool,
    pressed: bool,
    active: bool,
) {
    if !selectable || !(pressed || active) {
        return;
    }
    let color = if pressed {
        palette::SELECTED
    } else {
        palette::HOVER
    };
    draw_row_fill(graphics, panel, row, dpi, color, dip_f(ROW_RADIUS, dpi));
}

fn draw_row_fill(graphics: &Graphics, panel: Panel, row: Row, dpi: u32, color: Rgb, radius: f32) {
    let _ = graphics.fill_rounded(
        argb(color),
        (panel.x + dip(ROW_INSET, dpi)) as f32,
        (panel.y + row.top) as f32,
        (panel.width - dip(ROW_INSET * 2, dpi)) as f32,
        row.height as f32,
        radius,
    );
}

fn draw_focus(graphics: &Graphics, panel: Panel, row: Row, dpi: u32) {
    let inset = dip(ROW_INSET, dpi);
    let ring = dip_f(1.0, dpi);
    let _ = graphics.stroke_rounded(
        argb(palette::FOCUS),
        (panel.x + inset) as f32 + ring,
        (panel.y + row.top) as f32 + ring,
        (panel.width - inset * 2) as f32 - ring * 2.0,
        row.height as f32 - ring * 2.0,
        dip_f(ROW_RADIUS, dpi),
    );
}

fn draw_switch(graphics: &Graphics, dpi: u32, x: i32, y: i32, checked: bool, enabled: bool) {
    let width = dip(SWITCH_WIDTH, dpi);
    let height = dip(SWITCH_HEIGHT, dpi);
    let (track, knob) = if checked {
        (
            if enabled {
                palette::SWITCH_ON
            } else {
                blend(palette::SWITCH_ON, palette::CARD, 40)
            },
            if enabled {
                palette::ON_ACCENT
            } else {
                palette::FAINT_TEXT
            },
        )
    } else {
        (
            if enabled {
                palette::FIELD
            } else {
                blend(palette::FIELD, palette::CARD, 50)
            },
            if enabled {
                palette::SECONDARY_TEXT
            } else {
                palette::FAINT_TEXT
            },
        )
    };
    let radius = height as f32 / 2.0;
    let _ = graphics.fill_rounded(
        argb(track),
        x as f32,
        y as f32,
        width as f32,
        height as f32,
        radius,
    );
    let knob_size = dip(SWITCH_HEIGHT - 4, dpi);
    let knob_x = if checked {
        x + width - knob_size - dip(2, dpi)
    } else {
        x + dip(2, dpi)
    };
    let _ = graphics.fill_ellipse(
        argb(knob),
        knob_x as f32,
        (y + dip(2, dpi)) as f32,
        knob_size as f32,
        knob_size as f32,
    );
}

fn action_icon(action: Option<Action>, label: &str) -> Icon {
    match action {
        Some(Action::ToggleNow) => Icon::Power,
        Some(Action::ShowWaveLinkHud) => Icon::Hud,
        Some(Action::ShowSettings) => Icon::General,
        Some(Action::OpenClipStudio) => Icon::Studio,
        Some(Action::ToggleUseIcue) => Icon::Icue,
        Some(Action::ToggleStartup) => Icon::Windows,
        Some(Action::InstallUpdate) => Icon::Download,
        Some(Action::InstallDiscordBridge | Action::InstallNvidiaBroadcastBridge) => Icon::Download,
        Some(Action::RestoreNvidiaBroadcastBackup) => Icon::Restore,
        Some(Action::Exit) => Icon::Exit,
        None if label.contains("Krisp") => Icon::Krisp,
        None => Icon::Broadcast,
    }
}

fn draw_text_line(hdc: HDC, font: HFONT, text: &str, mut bounds: RECT, color: Rgb) {
    if font.is_invalid() {
        return;
    }
    let mut units: Vec<u16> = text.encode_utf16().collect();
    let old = unsafe { SelectObject(hdc, HGDIOBJ(font.0)) };
    unsafe {
        SetTextColor(hdc, colorref(color));
        DrawTextW(
            hdc,
            &mut units,
            &mut bounds,
            DT_SINGLELINE | DT_VCENTER | DT_HIDEPREFIX | DT_END_ELLIPSIS,
        );
        if !old.is_invalid() {
            SelectObject(hdc, old);
        }
    }
}

const fn colorref(color: Rgb) -> COLORREF {
    COLORREF(((color.2 as u32) << 16) | ((color.1 as u32) << 8) | color.0 as u32)
}

const fn argb(color: Rgb) -> u32 {
    0xFF00_0000 | ((color.0 as u32) << 16) | ((color.1 as u32) << 8) | color.2 as u32
}

const fn blend(foreground: Rgb, background: Rgb, foreground_percent: u32) -> Rgb {
    let background_percent = 100 - foreground_percent;
    Rgb(
        ((foreground.0 as u32 * foreground_percent + background.0 as u32 * background_percent)
            / 100) as u8,
        ((foreground.1 as u32 * foreground_percent + background.1 as u32 * background_percent)
            / 100) as u8,
        ((foreground.2 as u32 * foreground_percent + background.2 as u32 * background_percent)
            / 100) as u8,
    )
}

fn dip(value: i32, dpi: u32) -> i32 {
    let product = i64::from(value) * i64::from(dpi);
    if product >= 0 {
        ((product + 48) / 96) as i32
    } else {
        ((product - 48) / 96) as i32
    }
}

fn dip_f(value: f32, dpi: u32) -> f32 {
    value * dpi as f32 / 96.0
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}

// ---- Tests ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tray_items::{TraySnapshot, menu};

    fn view() -> TrayPopupView {
        TrayPopupView::new(&menu(&TraySnapshot::default()), 96)
    }

    #[test]
    fn compact_dimensions_and_row_offsets() {
        let view = view();
        assert_eq!(view.width, 304);
        assert_eq!(view.height, 324);
        assert_eq!(
            view.rows[0],
            Row {
                top: 6,
                height: 26,
                kind: RowKind::StatusMode
            }
        );
        assert_eq!(
            view.rows[1],
            Row {
                top: 32,
                height: 26,
                kind: RowKind::StatusWave
            }
        );
        assert_eq!(
            view.rows[2],
            Row {
                top: 58,
                height: 9,
                kind: RowKind::Separator
            }
        );
        assert_eq!(
            view.rows[3],
            Row {
                top: 67,
                height: 28,
                kind: RowKind::Action
            }
        );
        assert_eq!(
            view.rows[11],
            Row {
                top: 253,
                height: 28,
                kind: RowKind::Submenu
            }
        );
        assert_eq!(
            view.rows[13],
            Row {
                top: 290,
                height: 28,
                kind: RowKind::Exit
            }
        );
    }

    #[test]
    fn submenu_view_measures_three_rows() {
        let snapshot = TraySnapshot::default();
        let entries = menu(&snapshot);
        let sub = entries
            .iter()
            .find_map(|entry| match entry {
                MenuEntry::Submenu(sub) => Some(sub),
                _ => None,
            })
            .expect("Integrations submenu");
        let submenu = SubmenuView::new(&sub.items, 96);
        assert_eq!(submenu.width, 268);
        assert_eq!(submenu.height, 96);
        assert_eq!(submenu.rows[0].top, 6);
        assert_eq!(submenu.rows[2].top, 62);
    }

    #[test]
    fn width_and_height_stay_fixed_for_alternate_wave_link_statuses() {
        let size_for = |status: String| {
            let snapshot = TraySnapshot {
                mode: "Noise Removal".to_owned(),
                hotkey: "Ctrl+Alt+N".to_owned(),
                wave_link_status: status,
                ..TraySnapshot::default()
            };
            let view = TrayPopupView::new(&menu(&snapshot), 96);
            (view.width, view.height)
        };
        assert_eq!(size_for("Wave Link: ready".to_owned()), (304, 324));
        assert_eq!(
            size_for(format!("Wave Link: {}", "M".repeat(60))),
            (304, 324)
        );
    }

    #[test]
    fn keyboard_skips_status_separators_and_disabled_items() {
        let view = view();
        let (mut state, _) = test_state(view);
        state.move_root(1);
        assert_eq!(state.active_root, Some(3));
        state.move_root(-1);
        assert_eq!(state.active_root, Some(13));
        assert_eq!(state.view.action_at(13), Some(Action::Exit));
    }

    #[test]
    fn hover_arms_the_submenu_delay_only_for_the_submenu_row() {
        let view = view();
        let (mut state, _) = test_state(view);
        let (x, y) = state
            .view
            .submenu_center()
            .expect("the menu exposes a submenu row");
        assert!(hover(&mut state, x, y));
        assert_eq!(state.pending_submenu, Some(11));
        assert!(state.timer_armed);
        assert!(!state.finished, "hover must never activate anything");

        // Hovering a normal action row cancels the pending open.
        let (ax, ay) = state
            .view
            .action_center(Action::ToggleNow)
            .expect("Toggle now row");
        hover(&mut state, ax, ay);
        assert_eq!(state.pending_submenu, None);
        assert!(!state.timer_armed);
        assert!(!state.finished);
    }

    #[test]
    fn step_selection_wraps_and_skips() {
        let pattern = [false, true, false, true, true];
        assert_eq!(step_selection(5, None, 1, |i| pattern[i]), Some(1));
        assert_eq!(step_selection(5, Some(1), 1, |i| pattern[i]), Some(3));
        assert_eq!(step_selection(5, Some(1), -1, |i| pattern[i]), Some(4));
        assert_eq!(step_selection(5, None, -1, |i| pattern[i]), Some(4));
        assert_eq!(edge_selection(5, false, |i| pattern[i]), Some(1));
        assert_eq!(edge_selection(5, true, |i| pattern[i]), Some(4));
        assert_eq!(step_selection(3, None, 1, |_| false), None);
    }

    #[test]
    fn submenu_opens_beside_or_flips_inside_the_work_area() {
        let area = WorkArea {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        assert_eq!(
            place_submenu(POINT { x: 100, y: 200 }, 304, 50, 268, 96, area),
            POINT { x: 408, y: 250 }
        );
        // No room to the right: flip to the left of the root panel.
        assert_eq!(
            place_submenu(POINT { x: 1600, y: 200 }, 304, 50, 268, 96, area),
            POINT { x: 1328, y: 250 }
        );
        // Clamp to the bottom edge.
        assert_eq!(
            place_submenu(POINT { x: 100, y: 1000 }, 304, 50, 268, 96, area),
            POINT { x: 408, y: 984 }
        );
        // Clamp above the top edge.
        assert_eq!(
            place_submenu(POINT { x: 100, y: -20 }, 304, -10, 268, 96, area),
            POINT { x: 408, y: 0 }
        );
    }

    #[test]
    fn taskbar_edge_placement_stays_inside_the_work_area() {
        // Bottom taskbar at 1920x1040.
        let bottom = WorkArea {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        assert_eq!(
            place_in_work_area(POINT { x: 1900, y: 1030 }, 304, 324, bottom),
            (1616, 706)
        );
        // Top taskbar.
        let top = WorkArea {
            left: 0,
            top: 40,
            right: 1920,
            bottom: 1080,
        };
        assert_eq!(
            place_in_work_area(POINT { x: 500, y: 50 }, 304, 324, top),
            (500, 50)
        );
        // Left taskbar.
        let left = WorkArea {
            left: 60,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        assert_eq!(
            place_in_work_area(POINT { x: 70, y: 500 }, 304, 324, left),
            (70, 500)
        );
        // Right taskbar.
        let right = WorkArea {
            left: 0,
            top: 0,
            right: 1880,
            bottom: 1080,
        };
        assert_eq!(
            place_in_work_area(POINT { x: 1870, y: 500 }, 304, 324, right),
            (1576, 500)
        );
        // Secondary monitor with a negative origin.
        let secondary = WorkArea {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1080,
        };
        assert_eq!(
            place_in_work_area(POINT { x: -1900, y: 500 }, 304, 324, secondary),
            (-1900, 500)
        );
    }

    fn test_state(view: TrayPopupView) -> (PopupState, HWND) {
        let hwnd = HWND::default();
        let (width, height) = (view.width, view.height);
        (
            PopupState {
                hwnd,
                view,
                owner: HWND::default(),
                submenu_view: None,
                submenu: None,
                active_root: None,
                active_sub: None,
                focus_sub: false,
                keyboard: false,
                action: None,
                finished: false,
                activated: false,
                tracking_leave: false,
                mouse_down: None,
                pending_submenu: None,
                timer_armed: false,
                root_origin: POINT { x: 0, y: 0 },
                root_client: POINT { x: 0, y: 0 },
                sub_client: None,
                window_size: (width, height),
                fonts: None,
                font_dpi: 0,
            },
            hwnd,
        )
    }
}
