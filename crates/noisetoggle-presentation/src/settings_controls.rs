//! Native Win32 settings common controls shared by the three Settings tabs.
//!
//! Ported from NoiseToggle/SettingsForm.cs (v0.1.19): StyledTextBox (292-300),
//! StyledComboBox (302-322), CreateLabel (278-290), button/toggle construction,
//! combo helpers (RefreshRuleList), and UiColors (426-439) / form font (line 46).
//!
//! Controls are children of the page HWND. Each control is inserted after the
//! previous one in Z order, so Win32 tab traversal matches WinForms creation
//! order. Layout data remains in `settings_general`.

use crate::settings_general::{Rect, Rgb, palette, scale};
use crate::settings_paint::{self, InteractionState, SwitchState};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BACKGROUND_MODE, BeginPaint, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreatePen,
    CreateRoundRectRgn, CreateSolidBrush, DEFAULT_CHARSET, DRAWTEXTPARAMS, DT_LEFT, DeleteObject,
    DrawTextExW, EndPaint, FillRect, GetDC, GetTextMetricsW, GetWindowDC, HBRUSH, HDC, HFONT,
    HGDIOBJ, InvalidateRect, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, Polyline, ReleaseDC,
    SelectObject, SetBkColor, SetBkMode, SetTextAlign, SetTextColor, SetWindowRgn,
    TEXT_ALIGN_OPTIONS, TEXTMETRICW, TRANSPARENT,
};
use windows::Win32::UI::Controls::{COMBOBOXINFO, EM_SETRECTNP, GetComboBoxInfo, WM_MOUSELEAVE};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, IsWindowEnabled, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_SPACE,
};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    BM_CLICK, BM_GETCHECK, BM_SETCHECK, BS_AUTOCHECKBOX, BS_DEFPUSHBUTTON, BS_OWNERDRAW,
    BS_PUSHBUTTON, CB_ADDSTRING, CB_GETCURSEL, CB_SETCURSEL, CB_SETITEMHEIGHT, CBS_DROPDOWNLIST,
    CBS_HASSTRINGS, CBS_OWNERDRAWFIXED, CreateWindowExW, ES_AUTOHSCROLL, ES_MULTILINE, ES_READONLY,
    GWLP_ID, GetClientRect, GetParent, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    HTCLIENT, IDC_HAND, KillTimer, LoadCursorW, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOZORDER, SendMessageW, SetCursor, SetTimer, SetWindowLongPtrW, SetWindowPos,
    SetWindowTextW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CAPTURECHANGED, WM_CTLCOLORBTN,
    WM_CTLCOLORSTATIC, WM_ENABLE, WM_ERASEBKGND, WM_GETFONT, WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCDESTROY, WM_NCPAINT, WM_PAINT, WM_PRINT,
    WM_PRINTCLIENT, WM_SETCURSOR, WM_SETFOCUS, WM_SETFONT, WM_SETTEXT, WM_SIZE, WM_TIMER, WS_CHILD,
    WS_TABSTOP, WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

pub type ControlId = i32;
pub const ID_STATIC: ControlId = -1;
pub(crate) const ID_CARD_SECONDARY_STATIC: ControlId = -7001;
pub(crate) const ID_CARD_STATIC: ControlId = -7002;

const WIDGET_SUBCLASS_ID: usize = 0x4E54;
const LABEL_SUBCLASS_ID: usize = 0x4E4C;
const FIELD_SUBCLASS_ID: usize = 0x4E46;
const ANIMATION_TIMER_ID: usize = 0x4E55;
const ANIMATION_INTERVAL_MS: u32 = 15;
const ANIMATION_FACTOR: f32 = 0.35;
const ANIMATION_SETTLE: f32 = 0.02;

enum WidgetState {
    Toggle {
        checked: bool,
        position: f32,
        animation_active: bool,
    },
    Button {
        text: String,
        primary: bool,
    },
}

struct ControlState {
    widget: WidgetState,
    hovered: bool,
    pressed: bool,
    destroyed: bool,
}

struct CustomControl {
    hwnd: HWND,
    state: *mut ControlState,
}

struct FieldControl {
    hwnd: HWND,
    state: *mut FieldState,
}

struct LabelState {
    left_margin: i32,
    right_margin: i32,
}

struct FieldState {
    combo: bool,
    hovered: bool,
    pressed: bool,
    dpi: u32,
    destroyed: bool,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn colorref(c: Rgb) -> COLORREF {
    COLORREF(c.0 as u32 | ((c.1 as u32) << 8) | ((c.2 as u32) << 16))
}

fn window_style(value: i32) -> WINDOW_STYLE {
    WINDOW_STYLE(value as u32)
}

/// UTF-16 SetWindowText wrapper (never panics on embedded NULs).
pub fn set_text(hwnd: HWND, text: &str) {
    let text = wide(text);
    unsafe {
        let _ = SetWindowTextW(hwnd, PCWSTR(text.as_ptr()));
    }
}

/// UTF-16 GetWindowText wrapper sized from GetWindowTextLength.
pub fn get_text(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd).max(0) as usize;
        let mut buffer = vec![0u16; len + 1];
        let read = GetWindowTextW(hwnd, &mut buffer).max(0) as usize;
        String::from_utf16_lossy(&buffer[..read])
    }
}

/// True while Windows wants focus cues (the user last used the keyboard).
///
/// The settings dialog owns the input transitions; owner-draw widgets consult
/// this shared flag so mouse navigation never leaves a ring behind.
pub(crate) fn focus_cues_visible(_hwnd: HWND) -> bool {
    FOCUS_CUES_VISIBLE.load(Ordering::Relaxed)
}

pub(crate) fn set_focus_cues_visible(visible: bool) {
    FOCUS_CUES_VISIBLE.store(visible, Ordering::Relaxed);
}

static FOCUS_CUES_VISIBLE: AtomicBool = AtomicBool::new(true);

/// Owns the page font/brush and creates native controls in tab order.
pub struct SettingsControls {
    parent: HWND,
    font: HFONT,
    label_fonts: Vec<HFONT>,
    dpi: u32,
    brush: HBRUSH,
    last: Option<HWND>,
    custom: Vec<CustomControl>,
    fields: Vec<FieldControl>,
}

impl SettingsControls {
    /// `dpi` is the page DPI; the form font is Segoe UI Variable Text 9.5pt.
    pub fn new(parent: HWND, dpi: u32) -> Self {
        let height = -((9.5f32 * dpi as f32 / 72.0).round() as i32);
        unsafe {
            // FW_NORMAL=400, DEFAULT_CHARSET=1, CLEARTYPE_QUALITY=5.
            let font = CreateFontW(
                height,
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                w!("Segoe UI Variable Text"),
            );
            let brush = CreateSolidBrush(colorref(palette::BACKGROUND));
            Self {
                parent,
                font,
                label_fonts: Vec::new(),
                dpi,
                brush,
                last: None,
                custom: Vec::new(),
                fields: Vec::new(),
            }
        }
    }

    pub fn font(&self) -> HFONT {
        self.font
    }

    /// WM_CTLCOLOREDIT / WM_CTLCOLORSTATIC / WM_CTLCOLORLISTBOX handler.
    pub fn handle_dark_ctl_color(&self, hdc: HDC) -> LRESULT {
        unsafe {
            let _ = SetBkColor(hdc, colorref(palette::BACKGROUND));
            let _ = SetTextColor(hdc, colorref(palette::PRIMARY_TEXT));
        }
        LRESULT(self.brush.0 as isize)
    }

    unsafe fn create(
        &mut self,
        id: ControlId,
        class: PCWSTR,
        text: &str,
        style: WINDOW_STYLE,
        ex: WINDOW_EX_STYLE,
        r: Rect,
    ) -> HWND {
        let text = wide(text);
        let r = r.at_dpi(self.dpi);
        let hwnd = unsafe {
            CreateWindowExW(
                ex,
                class,
                PCWSTR(text.as_ptr()),
                style | WS_CHILD | WS_VISIBLE,
                r.x,
                r.y,
                r.w,
                r.h,
                Some(self.parent),
                None,
                None,
                None,
            )
            .unwrap_or_default()
        };
        if hwnd == HWND::default() {
            return hwnd;
        }
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_ID, id as isize);
            let _ = SendMessageW(
                hwnd,
                WM_SETFONT,
                Some(WPARAM(self.font.0 as usize)),
                Some(LPARAM(1)),
            );
            if let Some(previous) = self.last {
                let _ = SetWindowPos(
                    hwnd,
                    Some(previous),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
        self.last = Some(hwnd);
        hwnd
    }

    fn attach_widget(&mut self, hwnd: HWND, widget: WidgetState) -> bool {
        if hwnd == HWND::default() {
            return false;
        }
        let state = Box::into_raw(Box::new(ControlState {
            widget,
            hovered: false,
            pressed: false,
            destroyed: false,
        }));
        let attached = unsafe {
            SetWindowSubclass(
                hwnd,
                Some(widget_subclass_proc),
                WIDGET_SUBCLASS_ID,
                state as usize,
            )
            .as_bool()
        };
        if attached {
            self.custom.push(CustomControl { hwnd, state });
        } else {
            unsafe {
                drop(Box::from_raw(state));
            }
        }
        attached
    }

    fn attach_field(&mut self, hwnd: HWND, combo: bool) -> bool {
        if hwnd == HWND::default() {
            return false;
        }
        let state = Box::into_raw(Box::new(FieldState {
            combo,
            hovered: false,
            pressed: false,
            dpi: self.dpi,
            destroyed: false,
        }));
        let attached = unsafe {
            SetWindowSubclass(
                hwnd,
                Some(field_subclass_proc),
                FIELD_SUBCLASS_ID,
                state as usize,
            )
            .as_bool()
        };
        if attached {
            unsafe {
                apply_field_region(hwnd, self.dpi);
            }
            self.fields.push(FieldControl { hwnd, state });
        } else {
            unsafe {
                drop(Box::from_raw(state));
            }
        }
        attached
    }

    pub fn label(&mut self, text: &str, r: Rect) -> HWND {
        let hwnd = unsafe {
            self.create(
                ID_STATIC,
                w!("STATIC"),
                text,
                WINDOW_STYLE(0),
                WINDOW_EX_STYLE(0),
                r,
            )
        };
        attach_label(hwnd);
        hwnd
    }

    pub fn label_styled(
        &mut self,
        text: &str,
        r: Rect,
        points: f32,
        bold: bool,
        secondary: bool,
    ) -> HWND {
        let id = if secondary {
            ID_CARD_SECONDARY_STATIC
        } else {
            ID_CARD_STATIC
        };
        self.label_id(id, text, r, points, bold)
    }

    /// A styled STATIC label with an explicit control id, so the shell can
    /// choose a semantic colour (for example an inline result message).
    pub fn label_id(
        &mut self,
        id: ControlId,
        text: &str,
        r: Rect,
        points: f32,
        bold: bool,
    ) -> HWND {
        let frame = unsafe {
            self.create(
                id,
                w!("STATIC"),
                text,
                WINDOW_STYLE(0),
                WINDOW_EX_STYLE(0),
                r,
            )
        };
        if frame.is_invalid() {
            return frame;
        }
        let height = -((points * self.dpi as f32 / 72.0).round() as i32);
        let font = unsafe {
            CreateFontW(
                height,
                0,
                0,
                0,
                if bold { 700 } else { 400 },
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                w!("Segoe UI Variable Text"),
            )
        };
        if !font.is_invalid() {
            self.label_fonts.push(font);
            unsafe {
                SendMessageW(
                    frame,
                    WM_SETFONT,
                    Some(WPARAM(font.0 as usize)),
                    Some(LPARAM(1)),
                )
            };
        }
        attach_label(frame);
        frame
    }

    pub fn push_button(&mut self, id: ControlId, text: &str, r: Rect, default: bool) -> HWND {
        let button_style = if default {
            BS_DEFPUSHBUTTON
        } else {
            BS_PUSHBUTTON
        };
        // `default` is the dialog keyboard default. In the pinned SettingsForm,
        // only Apply and the Apps-page "Add or update" button also use the
        // primary theme. All other SettingsControls buttons are secondary.
        let primary = matches!(text, "Apply" | "Add or update");
        let style = window_style(button_style) | WS_TABSTOP;
        let hwnd = unsafe { self.create(id, w!("BUTTON"), text, style, WINDOW_EX_STYLE(0), r) };
        self.attach_widget(
            hwnd,
            WidgetState::Button {
                text: text.to_string(),
                primary,
            },
        );
        hwnd
    }

    /// An owner-drawn button: the native control provides focus, Tab order,
    /// hover and click/keyboard notification, while the page paints it in
    /// `WM_DRAWITEM`. The text is kept as the accessible name.
    pub fn owner_draw_button(&mut self, id: ControlId, text: &str, r: Rect) -> HWND {
        let style = window_style(BS_OWNERDRAW) | WS_TABSTOP;
        unsafe { self.create(id, w!("BUTTON"), text, style, WINDOW_EX_STYLE(0), r) }
    }

    /// StyledTextBox: multiline; read-only for the hotkey field. The frame is
    /// painted by the field subclass, so the native `WS_BORDER` is omitted.
    pub fn edit(&mut self, id: ControlId, text: &str, r: Rect, read_only: bool) -> HWND {
        let mut style = WS_TABSTOP | window_style(ES_AUTOHSCROLL | ES_MULTILINE);
        if read_only {
            style |= window_style(ES_READONLY);
        }
        let hwnd = unsafe { self.create(id, w!("EDIT"), text, style, WINDOW_EX_STYLE(0), r) };
        self.attach_field(hwnd, false);
        align_edit_text(hwnd, self.font, self.dpi);
        hwnd
    }

    pub fn number_edit(&mut self, id: ControlId, text: &str, r: Rect) -> HWND {
        let style = WS_TABSTOP
            | window_style(ES_AUTOHSCROLL | windows::Win32::UI::WindowsAndMessaging::ES_CENTER);
        unsafe { self.create(id, w!("EDIT"), text, style, WINDOW_EX_STYLE(0), r) }
    }

    /// Native DropDownList with palette-aware drawing for its text and rows.
    pub fn combo(&mut self, id: ControlId, r: Rect) -> HWND {
        let style =
            window_style(CBS_DROPDOWNLIST | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS) | WS_TABSTOP;
        unsafe {
            let combo = self.create(id, w!("COMBOBOX"), "", style, WINDOW_EX_STYLE(0), r);
            // The default (light) visual style frames the selection area with a
            // bright edge that owner-draw cannot cover; use the dark combo theme.
            let _ = windows::Win32::UI::Controls::SetWindowTheme(
                combo,
                w!("DarkMode_CFD"),
                windows::core::PCWSTR::null(),
            );
            let item_height = scale(28, self.dpi) as isize;
            let selection_height = scale(30, self.dpi) as isize;
            let _ = SendMessageW(
                combo,
                CB_SETITEMHEIGHT,
                Some(WPARAM(usize::MAX)),
                Some(LPARAM(selection_height)),
            );
            let _ = SendMessageW(
                combo,
                CB_SETITEMHEIGHT,
                Some(WPARAM(0)),
                Some(LPARAM(item_height)),
            );
            self.attach_field(combo, true);
            combo
        }
    }

    /// ModernToggle keeps the native auto-checkbox message/keyboard behavior while
    /// its paint, timer, cursor and hover state are supplied by the settings widget.
    pub fn checkbox(&mut self, id: ControlId, text: &str, r: Rect, checked: bool) -> HWND {
        let hwnd = unsafe {
            self.create(
                id,
                w!("BUTTON"),
                text,
                window_style(BS_AUTOCHECKBOX) | WS_TABSTOP,
                WINDOW_EX_STYLE(0),
                r,
            )
        };
        self.attach_widget(
            hwnd,
            WidgetState::Toggle {
                checked,
                position: if checked { 1.0 } else { 0.0 },
                animation_active: false,
            },
        );
        self.set_checked(hwnd, checked);
        hwnd
    }

    pub fn add_combo_item(&self, combo: HWND, text: &str) {
        let text = wide(text);
        unsafe {
            SendMessageW(
                combo,
                CB_ADDSTRING,
                Some(WPARAM(0)),
                Some(LPARAM(text.as_ptr() as isize)),
            );
        }
    }

    pub fn select_combo(&self, combo: HWND, index: usize) {
        unsafe {
            SendMessageW(combo, CB_SETCURSEL, Some(WPARAM(index)), Some(LPARAM(0)));
        }
    }

    pub fn selected_combo(&self, combo: HWND) -> Option<usize> {
        let result = unsafe { SendMessageW(combo, CB_GETCURSEL, Some(WPARAM(0)), Some(LPARAM(0))) };
        if result.0 < 0 {
            None
        } else {
            Some(result.0 as usize)
        }
    }

    pub fn is_checked(&self, checkbox: HWND) -> bool {
        unsafe { SendMessageW(checkbox, BM_GETCHECK, Some(WPARAM(0)), Some(LPARAM(0))).0 == 1 }
    }

    pub fn set_checked(&self, checkbox: HWND, checked: bool) {
        unsafe {
            SendMessageW(
                checkbox,
                BM_SETCHECK,
                Some(WPARAM(checked as usize)),
                Some(LPARAM(0)),
            );
        }
    }
}

unsafe fn text_margins(font: HFONT) -> (i32, i32) {
    if font.is_invalid() {
        return (0, 0);
    }
    let hdc = unsafe { GetDC(None) };
    if hdc.is_invalid() {
        return (0, 0);
    }
    let previous = unsafe { SelectObject(hdc, HGDIOBJ(font.0)) };
    let mut metrics = TEXTMETRICW::default();
    let measured = unsafe { GetTextMetricsW(hdc, &mut metrics).as_bool() };
    unsafe {
        if !previous.is_invalid() {
            SelectObject(hdc, previous);
        }
        ReleaseDC(None, hdc);
    }
    if !measured {
        return (0, 0);
    }
    let height = metrics.tmHeight.max(0);
    ((height + 5) / 6, (height + 3) / 4)
}

/// Applies default WinForms TextRenderer glyph-overhang margins to a STATIC
/// label while retaining its native class, bounds, text, and message behavior.
pub(crate) fn attach_label(hwnd: HWND) {
    if hwnd.is_invalid() {
        return;
    }
    let font = HFONT(
        unsafe { SendMessageW(hwnd, WM_GETFONT, Some(WPARAM(0)), Some(LPARAM(0))) }.0
            as *mut c_void,
    );
    let (left_margin, right_margin) = unsafe { text_margins(font) };
    let state = Box::into_raw(Box::new(LabelState {
        left_margin,
        right_margin,
    }));
    let attached = unsafe {
        SetWindowSubclass(
            hwnd,
            Some(label_subclass_proc),
            LABEL_SUBCLASS_ID,
            state as usize,
        )
        .as_bool()
    };
    if !attached {
        unsafe {
            drop(Box::from_raw(state));
        }
    }
}

unsafe fn paint_label(hwnd: HWND, hdc: HDC, state: &LabelState) {
    let mut bounds = RECT::default();
    if unsafe { GetClientRect(hwnd, &mut bounds) }.is_err() {
        return;
    }

    let parent = unsafe { GetParent(hwnd) }.unwrap_or_default();
    if !parent.is_invalid() {
        let brush = unsafe {
            SendMessageW(
                parent,
                WM_CTLCOLORSTATIC,
                Some(WPARAM(hdc.0 as usize)),
                Some(LPARAM(hwnd.0 as isize)),
            )
        };
        if brush.0 != 0 {
            unsafe {
                FillRect(hdc, &bounds, HBRUSH(brush.0 as *mut c_void));
            }
        }
    }

    let font = HFONT(
        unsafe { SendMessageW(hwnd, WM_GETFONT, Some(WPARAM(0)), Some(LPARAM(0))) }.0
            as *mut c_void,
    );
    let previous = if font.is_invalid() {
        HGDIOBJ::default()
    } else {
        unsafe { SelectObject(hdc, HGDIOBJ(font.0)) }
    };
    let previous_background_mode = unsafe { SetBkMode(hdc, TRANSPARENT) };
    let previous_text_alignment = unsafe { SetTextAlign(hdc, TEXT_ALIGN_OPTIONS(0)) };

    let mut text: Vec<u16> = get_text(hwnd).encode_utf16().collect();
    let mut text_bounds = bounds;
    let margins = DRAWTEXTPARAMS {
        cbSize: std::mem::size_of::<DRAWTEXTPARAMS>() as u32,
        iLeftMargin: state.left_margin,
        iRightMargin: state.right_margin,
        ..Default::default()
    };
    if !text.is_empty() {
        unsafe {
            DrawTextExW(hdc, &mut text, &mut text_bounds, DT_LEFT, Some(&margins));
        }
    }

    if !previous.is_invalid() {
        unsafe {
            SelectObject(hdc, previous);
        }
    }
    unsafe {
        SetTextAlign(hdc, TEXT_ALIGN_OPTIONS(previous_text_alignment));
        SetBkMode(hdc, BACKGROUND_MODE(previous_background_mode as u32));
    }
}

unsafe extern "system" fn label_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    refdata: usize,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => unsafe {
            let mut paint = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut paint);
            if refdata != 0 {
                paint_label(hwnd, hdc, &*(refdata as *const LabelState));
            }
            let _ = EndPaint(hwnd, &paint);
            LRESULT(0)
        },
        WM_PRINT | WM_PRINTCLIENT => {
            if refdata != 0 {
                unsafe {
                    paint_label(
                        hwnd,
                        HDC(wparam.0 as *mut c_void),
                        &*(refdata as *const LabelState),
                    );
                }
            }
            LRESULT(0)
        }
        WM_SETFONT => {
            let result = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
            if refdata != 0 {
                let font = HFONT(
                    unsafe { SendMessageW(hwnd, WM_GETFONT, Some(WPARAM(0)), Some(LPARAM(0))) }.0
                        as *mut c_void,
                );
                let (left_margin, right_margin) = unsafe { text_margins(font) };
                let state = unsafe { &mut *(refdata as *mut LabelState) };
                state.left_margin = left_margin;
                state.right_margin = right_margin;
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            result
        }
        WM_NCDESTROY => unsafe {
            let _ = RemoveWindowSubclass(hwnd, Some(label_subclass_proc), LABEL_SUBCLASS_ID);
            if refdata != 0 {
                drop(Box::from_raw(refdata as *mut LabelState));
            }
            DefSubclassProc(hwnd, msg, wparam, lparam)
        },
        _ => unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) },
    }
}

impl Drop for SettingsControls {
    fn drop(&mut self) {
        for field in self.fields.drain(..) {
            let state = unsafe { &mut *field.state };
            let free_state = if state.destroyed {
                true
            } else {
                unsafe {
                    let removed = RemoveWindowSubclass(
                        field.hwnd,
                        Some(field_subclass_proc),
                        FIELD_SUBCLASS_ID,
                    )
                    .as_bool();
                    state.destroyed = removed;
                    removed
                }
            };
            if free_state {
                unsafe {
                    drop(Box::from_raw(field.state));
                }
            }
        }
        for control in self.custom.drain(..) {
            let state = unsafe { &mut *control.state };
            let free_state = if state.destroyed {
                true
            } else {
                unsafe {
                    let _ = KillTimer(Some(control.hwnd), ANIMATION_TIMER_ID);
                    let removed = RemoveWindowSubclass(
                        control.hwnd,
                        Some(widget_subclass_proc),
                        WIDGET_SUBCLASS_ID,
                    )
                    .as_bool();
                    state.destroyed = removed;
                    removed
                }
            };
            if free_state {
                unsafe {
                    drop(Box::from_raw(control.state));
                }
            }
        }
        // Callers destroy the page (and its children) before dropping this owner.
        unsafe {
            for font in self.label_fonts.drain(..) {
                let _ = DeleteObject(font.into());
            }
            let _ = DeleteObject(HGDIOBJ(self.font.0));
            let _ = DeleteObject(HGDIOBJ(self.brush.0));
        }
    }
}

unsafe fn native_checked(hwnd: HWND) -> bool {
    unsafe { SendMessageW(hwnd, BM_GETCHECK, Some(WPARAM(0)), Some(LPARAM(0))).0 == 1 }
}

unsafe fn start_toggle_animation(hwnd: HWND, state: &mut ControlState) {
    let WidgetState::Toggle {
        checked,
        position,
        animation_active,
    } = &mut state.widget
    else {
        return;
    };
    if !*animation_active {
        let timer =
            unsafe { SetTimer(Some(hwnd), ANIMATION_TIMER_ID, ANIMATION_INTERVAL_MS, None) };
        if timer == 0 {
            *position = if *checked { 1.0 } else { 0.0 };
        } else {
            *animation_active = true;
        }
    }
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

unsafe fn sync_user_toggle(hwnd: HWND, state: &mut ControlState) {
    let actual = unsafe { native_checked(hwnd) };
    let WidgetState::Toggle { checked, .. } = &mut state.widget else {
        return;
    };
    if *checked == actual {
        return;
    }
    *checked = actual;
    unsafe {
        start_toggle_animation(hwnd, state);
    }
}

unsafe fn sync_programmatic_check(hwnd: HWND, state: &mut ControlState) {
    let actual = unsafe { native_checked(hwnd) };
    let WidgetState::Toggle {
        checked,
        position,
        animation_active,
    } = &mut state.widget
    else {
        return;
    };
    *checked = actual;
    *position = if actual { 1.0 } else { 0.0 };
    if *animation_active {
        unsafe {
            let _ = KillTimer(Some(hwnd), ANIMATION_TIMER_ID);
        }
        *animation_active = false;
    }
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

unsafe fn animate_toggle(hwnd: HWND, state: &mut ControlState) {
    let WidgetState::Toggle {
        checked,
        position,
        animation_active,
    } = &mut state.widget
    else {
        return;
    };
    let target = if *checked { 1.0 } else { 0.0 };
    *position += (target - *position) * ANIMATION_FACTOR;
    if (target - *position).abs() < ANIMATION_SETTLE {
        *position = target;
        unsafe {
            let _ = KillTimer(Some(hwnd), ANIMATION_TIMER_ID);
        }
        *animation_active = false;
    }
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

unsafe fn fill_ambient_background(hwnd: HWND, hdc: HDC, bounds: &RECT) {
    let parent = unsafe { GetParent(hwnd) }.unwrap_or_default();
    if !parent.is_invalid() {
        let brush = unsafe {
            SendMessageW(
                parent,
                WM_CTLCOLORBTN,
                Some(WPARAM(hdc.0 as usize)),
                Some(LPARAM(hwnd.0 as isize)),
            )
        };
        if brush.0 != 0 {
            unsafe {
                let _ = FillRect(hdc, bounds, HBRUSH(brush.0 as *mut c_void));
            }
            return;
        }
    }

    let brush = unsafe { CreateSolidBrush(colorref(palette::BACKGROUND)) };
    if !brush.0.is_null() {
        unsafe {
            let _ = FillRect(hdc, bounds, brush);
            let _ = DeleteObject(HGDIOBJ(brush.0));
        }
    }
}

unsafe fn paint_widget(hwnd: HWND, hdc: HDC, state: &ControlState) {
    let mut client = RECT::default();
    if unsafe { GetClientRect(hwnd, &mut client) }.is_err() {
        return;
    }
    let bounds = Rect {
        x: 0,
        y: 0,
        w: client.right,
        h: client.bottom,
    };
    unsafe {
        fill_ambient_background(hwnd, hdc, &client);
    }

    let focused = unsafe { GetFocus() } == hwnd && focus_cues_visible(hwnd);
    let disabled = !unsafe { IsWindowEnabled(hwnd) }.as_bool();
    match &state.widget {
        WidgetState::Toggle {
            checked, position, ..
        } => {
            let _ = settings_paint::draw_switch(
                hdc,
                bounds,
                SwitchState {
                    checked: *checked,
                    position: *position,
                    hovered: state.hovered,
                    pressed: state.pressed,
                    focused,
                    disabled,
                },
            );
        }
        WidgetState::Button { text, primary } => {
            let _ = settings_paint::draw_button(
                hdc,
                bounds,
                text,
                *primary,
                InteractionState {
                    hovered: state.hovered,
                    pressed: state.pressed,
                    focused,
                    disabled,
                },
            );
        }
    }
}

unsafe fn cleanup_widget(hwnd: HWND, state: &mut ControlState) {
    unsafe {
        let _ = KillTimer(Some(hwnd), ANIMATION_TIMER_ID);
    }
    if let WidgetState::Toggle {
        animation_active, ..
    } = &mut state.widget
    {
        *animation_active = false;
    }
    state.destroyed = true;
    unsafe {
        let _ = RemoveWindowSubclass(hwnd, Some(widget_subclass_proc), WIDGET_SUBCLASS_ID);
    }
}

unsafe fn apply_field_region(hwnd: HWND, dpi: u32) {
    let mut window = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut window) }.is_err() {
        return;
    }
    let width = (window.right - window.left).max(1);
    let height = (window.bottom - window.top).max(1);
    let radius = scale(7, dpi);
    let region = unsafe { CreateRoundRectRgn(0, 0, width + 1, height + 1, radius * 2, radius * 2) };
    if !region.is_invalid() {
        unsafe {
            let _ = SetWindowRgn(hwnd, Some(region), true);
        }
    }
}

fn align_edit_text(hwnd: HWND, font: HFONT, dpi: u32) {
    let mut bounds = RECT::default();
    if unsafe { GetClientRect(hwnd, &mut bounds) }.is_err() {
        return;
    }
    let hdc = unsafe { GetDC(Some(hwnd)) };
    if hdc.is_invalid() {
        return;
    }
    let mut metrics = TEXTMETRICW::default();
    let measured = unsafe {
        let previous = SelectObject(hdc, font.into());
        let measured = GetTextMetricsW(hdc, &mut metrics).as_bool();
        SelectObject(hdc, previous);
        let _ = ReleaseDC(Some(hwnd), hdc);
        measured
    };
    if measured {
        bounds.top = ((bounds.bottom - metrics.tmHeight) / 2).max(0);
        bounds.left += scale(10, dpi);
        bounds.right -= scale(10, dpi);
        unsafe {
            let _ = SendMessageW(
                hwnd,
                EM_SETRECTNP,
                None,
                Some(LPARAM((&bounds as *const RECT) as isize)),
            );
        }
    }
}

fn paint_combo_button(hwnd: HWND, hdc: HDC, state: &FieldState) {
    let mut info = COMBOBOXINFO {
        cbSize: std::mem::size_of::<COMBOBOXINFO>() as u32,
        ..Default::default()
    };
    if hdc.is_invalid() || unsafe { GetComboBoxInfo(hwnd, &mut info) }.is_err() {
        return;
    }
    let bounds = info.rcButton;
    let enabled = unsafe { IsWindowEnabled(hwnd) }.as_bool();
    let background = if state.hovered && enabled {
        palette::HOVER
    } else {
        palette::FIELD
    };
    let foreground = if enabled {
        palette::PRIMARY_TEXT
    } else {
        palette::SECONDARY_TEXT
    };
    let center_x = (bounds.left + bounds.right) / 2;
    let center_y = (bounds.top + bounds.bottom) / 2;
    let half_width = scale(4, state.dpi);
    let half_height = scale(2, state.dpi);
    let points = [
        POINT {
            x: center_x - half_width,
            y: center_y - half_height,
        },
        POINT {
            x: center_x,
            y: center_y + half_height,
        },
        POINT {
            x: center_x + half_width,
            y: center_y - half_height,
        },
    ];
    unsafe {
        let brush = CreateSolidBrush(colorref(background));
        if !brush.is_invalid() {
            FillRect(hdc, &bounds, brush);
            let _ = DeleteObject(brush.into());
        }
        // The themed read-only combo frames its item area with a light
        // one-pixel focus/selection edge that ignores owner-draw. Cover the
        // ring just inside and just outside rcItem with the field surface.
        let field = CreateSolidBrush(colorref(palette::FIELD));
        if !field.is_invalid() {
            let item = info.rcItem;
            for inset in [-1, 0] {
                let ring = RECT {
                    left: item.left + inset,
                    top: item.top + inset,
                    right: item.right - inset,
                    bottom: item.bottom - inset,
                };
                let _ = windows::Win32::Graphics::Gdi::FrameRect(hdc, &ring, field);
            }
            let _ = DeleteObject(field.into());
        }
        let pen = CreatePen(PS_SOLID, scale(1, state.dpi).max(1), colorref(foreground));
        if !pen.is_invalid() {
            let previous = SelectObject(hdc, pen.into());
            let _ = Polyline(hdc, &points);
            SelectObject(hdc, previous);
            let _ = DeleteObject(pen.into());
        }
    }
}

fn paint_client_frame(hwnd: HWND, hdc: HDC, state: &FieldState) {
    let mut client = RECT::default();
    if hdc.is_invalid() || unsafe { GetClientRect(hwnd, &mut client) }.is_err() {
        return;
    }
    let focused = unsafe { GetFocus() } == hwnd && focus_cues_visible(hwnd);
    let disabled = !unsafe { IsWindowEnabled(hwnd) }.as_bool();
    if client.right <= client.left || client.bottom <= client.top {
        return;
    }
    // A themed ComboBox paints its own one-pixel edge even without WS_BORDER.
    // Cover the outer edge first so the field reads as one surface, then draw
    // the rounded frame.
    let edge = if focused && !disabled {
        palette::FOCUS
    } else if disabled {
        palette::BORDER
    } else {
        palette::FIELD_BORDER
    };
    let (width, height) = (client.right, client.bottom);
    for bounds in [
        RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: 1,
        },
        RECT {
            left: 0,
            top: height - 1,
            right: width,
            bottom: height,
        },
        RECT {
            left: 0,
            top: 0,
            right: 1,
            bottom: height,
        },
        RECT {
            left: width - 1,
            top: 0,
            right: width,
            bottom: height,
        },
    ] {
        fill_solid(hdc, &bounds, edge);
    }
    let _ = settings_paint::draw_field_frame(
        hdc,
        Rect {
            x: 0,
            y: 0,
            w: width,
            h: height,
        },
        InteractionState {
            hovered: state.hovered,
            pressed: state.pressed,
            focused,
            disabled,
        },
    );
}

fn fill_solid(hdc: HDC, bounds: &RECT, color: Rgb) {
    if hdc.is_invalid() || bounds.right <= bounds.left || bounds.bottom <= bounds.top {
        return;
    }
    let brush = unsafe { CreateSolidBrush(colorref(color)) };
    if brush.is_invalid() {
        return;
    }
    unsafe {
        let _ = FillRect(hdc, bounds, brush);
        let _ = DeleteObject(brush.into());
    }
}

unsafe fn paint_field(hwnd: HWND, state: &FieldState) {
    let mut window = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut window) }.is_err() {
        return;
    }
    let bounds = Rect {
        x: 0,
        y: 0,
        w: window.right - window.left,
        h: window.bottom - window.top,
    };
    let hdc = unsafe { GetWindowDC(Some(hwnd)) };
    if hdc.is_invalid() {
        return;
    }
    let focused = unsafe { GetFocus() } == hwnd && focus_cues_visible(hwnd);
    let disabled = !unsafe { IsWindowEnabled(hwnd) }.as_bool();
    let _ = settings_paint::draw_field_frame(
        hdc,
        bounds,
        InteractionState {
            hovered: state.hovered,
            pressed: state.pressed,
            focused,
            disabled,
        },
    );
    unsafe {
        let _ = ReleaseDC(Some(hwnd), hdc);
    }
}

fn repaint_field_frame(hwnd: HWND) {
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

unsafe extern "system" fn field_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    refdata: usize,
) -> LRESULT {
    match msg {
        WM_PAINT | WM_PRINTCLIENT if refdata != 0 => {
            let result = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
            let state = unsafe { &*(refdata as *const FieldState) };
            if state.combo {
                if msg == WM_PAINT {
                    let hdc = unsafe { GetDC(Some(hwnd)) };
                    paint_combo_button(hwnd, hdc, state);
                    unsafe {
                        let _ = ReleaseDC(Some(hwnd), hdc);
                    }
                } else {
                    paint_combo_button(hwnd, HDC(wparam.0 as *mut c_void), state);
                }
            }
            if msg == WM_PAINT {
                let hdc = unsafe { GetDC(Some(hwnd)) };
                paint_client_frame(hwnd, hdc, state);
                unsafe {
                    let _ = ReleaseDC(Some(hwnd), hdc);
                }
            } else {
                paint_client_frame(hwnd, HDC(wparam.0 as *mut c_void), state);
            }
            result
        }
        WM_NCPAINT => {
            if refdata != 0 {
                unsafe {
                    paint_field(hwnd, &*(refdata as *const FieldState));
                }
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if refdata != 0 {
                let state = unsafe { &mut *(refdata as *mut FieldState) };
                if !state.hovered {
                    state.hovered = true;
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    unsafe {
                        let _ = TrackMouseEvent(&mut track);
                    }
                    repaint_field_frame(hwnd);
                }
            }
            unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
        }
        WM_MOUSELEAVE => {
            if refdata != 0 {
                let state = unsafe { &mut *(refdata as *mut FieldState) };
                state.hovered = false;
                state.pressed = false;
                repaint_field_frame(hwnd);
            }
            unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
        }
        WM_LBUTTONDOWN => {
            if refdata != 0 {
                let state = unsafe { &mut *(refdata as *mut FieldState) };
                state.pressed = true;
            }
            unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
        }
        WM_LBUTTONUP | WM_CAPTURECHANGED => {
            if refdata != 0 {
                let state = unsafe { &mut *(refdata as *mut FieldState) };
                state.pressed = false;
            }
            unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
        }
        WM_SETFOCUS | WM_KILLFOCUS | WM_ENABLE => {
            let result = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
            repaint_field_frame(hwnd);
            result
        }
        WM_SIZE => {
            let result = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
            if refdata != 0 {
                let state = unsafe { &*(refdata as *const FieldState) };
                unsafe {
                    apply_field_region(hwnd, state.dpi);
                }
            }
            result
        }
        WM_NCDESTROY => unsafe {
            let _ = RemoveWindowSubclass(hwnd, Some(field_subclass_proc), FIELD_SUBCLASS_ID);
            if refdata != 0 {
                let state = &mut *(refdata as *mut FieldState);
                state.destroyed = true;
            }
            DefSubclassProc(hwnd, msg, wparam, lparam)
        },
        _ => unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) },
    }
}

unsafe extern "system" fn widget_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    refdata: usize,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => unsafe {
            let mut paint = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut paint);
            if refdata != 0 {
                let state = &*(refdata as *const ControlState);
                paint_widget(hwnd, hdc, state);
            }
            let _ = EndPaint(hwnd, &paint);
            LRESULT(0)
        },
        WM_PRINTCLIENT => {
            if refdata != 0 {
                let state = unsafe { &*(refdata as *const ControlState) };
                unsafe {
                    paint_widget(hwnd, HDC(wparam.0 as *mut c_void), state);
                }
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if refdata != 0 {
                let state = unsafe { &mut *(refdata as *mut ControlState) };
                if !state.hovered {
                    state.hovered = true;
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    unsafe {
                        let _ = TrackMouseEvent(&mut track);
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
            }
            unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
        }
        WM_MOUSELEAVE => {
            if refdata != 0 {
                let state = unsafe { &mut *(refdata as *mut ControlState) };
                state.hovered = false;
                state.pressed = false;
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
        }
        WM_SETCURSOR => {
            if (lparam.0 as u32 & 0xFFFF) == HTCLIENT
                && let Ok(cursor) = unsafe { LoadCursorW(None, IDC_HAND) }
            {
                unsafe {
                    SetCursor(Some(cursor));
                }
                return LRESULT(1);
            }
            unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
        }
        WM_SETFOCUS | WM_KILLFOCUS => {
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
        }
        WM_ENABLE => {
            let result = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, true);
            }
            result
        }
        WM_LBUTTONDOWN => {
            if refdata != 0 {
                let state = unsafe { &mut *(refdata as *mut ControlState) };
                state.pressed = true;
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
        }
        WM_CAPTURECHANGED => {
            if refdata != 0 {
                let state = unsafe { &mut *(refdata as *mut ControlState) };
                state.pressed = false;
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
        }
        WM_LBUTTONUP | BM_CLICK => {
            let result = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
            if refdata != 0 {
                let state = unsafe { &mut *(refdata as *mut ControlState) };
                state.pressed = false;
                unsafe {
                    sync_user_toggle(hwnd, state);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            result
        }
        WM_KEYDOWN | WM_KEYUP if wparam.0 == VK_SPACE.0 as usize => {
            let result = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
            if refdata != 0 {
                let state = unsafe { &mut *(refdata as *mut ControlState) };
                unsafe {
                    sync_user_toggle(hwnd, state);
                }
            }
            result
        }
        BM_SETCHECK => {
            let result = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
            if refdata != 0 {
                let state = unsafe { &mut *(refdata as *mut ControlState) };
                unsafe {
                    sync_programmatic_check(hwnd, state);
                }
            }
            result
        }
        WM_TIMER if wparam.0 == ANIMATION_TIMER_ID => {
            if refdata != 0 {
                let state = unsafe { &mut *(refdata as *mut ControlState) };
                unsafe {
                    animate_toggle(hwnd, state);
                }
            }
            LRESULT(0)
        }
        WM_SETTEXT => {
            let result = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
            if refdata != 0 {
                let state = unsafe { &mut *(refdata as *mut ControlState) };
                if let WidgetState::Button { text, .. } = &mut state.widget {
                    *text = get_text(hwnd);
                }
            }
            result
        }
        WM_NCDESTROY => {
            if refdata != 0 {
                let state = unsafe { &mut *(refdata as *mut ControlState) };
                unsafe {
                    cleanup_widget(hwnd, state);
                }
            }
            unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
        }
        _ => unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) },
    }
}
