//! Owner-draw painting shared by the settings rule list, action combo box and
//! the task-oriented picker list. The module draws from `DRAWITEMSTRUCT::rcItem`
//! and owns no control, font, brush or text storage.

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateSolidBrush, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER,
    DT_WORDBREAK, DeleteObject, DrawTextW, FillRect, HDC, HFONT, HGDIOBJ, RestoreDC, SaveDC,
    SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::UI::Controls::{
    DRAWITEMSTRUCT, ODS_COMBOBOXEDIT, ODS_SELECTED, ODT_COMBOBOX, ODT_LISTBOX,
};
use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
use windows::Win32::UI::WindowsAndMessaging::{
    CB_GETLBTEXT, CB_GETLBTEXTLEN, GetClientRect, LB_GETCOUNT, LB_GETTEXT, LB_GETTEXTLEN,
    SendMessageW, WM_GETFONT,
};

use crate::settings_controls::focus_cues_visible;
use crate::settings_general::{Rgb, palette};

const INPUT_BACKGROUND: COLORREF = color(palette::FIELD);
const PRIMARY_TEXT: COLORREF = color(palette::PRIMARY_TEXT);
const SECONDARY_TEXT: COLORREF = color(palette::SECONDARY_TEXT);
const SELECTED_BACKGROUND: COLORREF = color(palette::SELECTED);
const LIST_BORDER: COLORREF = color(palette::FIELD_BORDER);
const FOCUS_BORDER: COLORREF = color(palette::FOCUS);
const SELECTED_MARKER: COLORREF = color(palette::ACCENT);

// DarkListBox.OnDrawItem uses +10 on the left and four pixels less than the
// item width, so its right inset is four pixels. The native DropDownList's text
// begins three pixels inside COMBOBOXINFO.rcItem at the source DPI.
const LIST_TEXT_LEFT_INSET: i32 = 12;
const LIST_TEXT_RIGHT_INSET: i32 = 10;
const COMBO_TEXT_LEFT_INSET: i32 = 3;
const COMBO_TEXT_RIGHT_INSET: i32 = 3;

// A Win32 list text length is an int. Capping the allocation keeps a corrupt or
// unexpectedly large item from forcing an unbounded buffer.
const MAX_ITEM_TEXT_UTF16: usize = 32_768;

#[derive(Clone, Copy, PartialEq, Eq)]
enum OwnerDrawKind {
    ListBox,
    ComboBox,
}

/// Draws one `WM_DRAWITEM` request for the settings list or combo box.
///
/// Returns `true` when the control type is handled, whether or not the text
/// happened to be available. The caller can therefore return one from
/// `WM_DRAWITEM` for exactly these two control types and let every other
/// owner-draw request continue through normal message handling.
pub(crate) fn draw_item(item: &DRAWITEMSTRUCT) -> bool {
    let kind = match item.CtlType {
        ODT_LISTBOX => OwnerDrawKind::ListBox,
        ODT_COMBOBOX => OwnerDrawKind::ComboBox,
        _ => return false,
    };

    let item_index = (item.itemID != u32::MAX).then_some(item.itemID as usize);
    let is_combo_edit = item.itemState.0 & ODS_COMBOBOXEDIT.0 != 0;
    let selected = item.itemState.0 & ODS_SELECTED.0 != 0
        && !(kind == OwnerDrawKind::ComboBox && is_combo_edit);

    // A list box reports -1 for an empty draw request. DarkListBox returns
    // without painting it. The combo's edit field still needs a background when
    // no item is selected.
    if kind == OwnerDrawKind::ListBox && item_index.is_none() {
        return true;
    }

    let saved = unsafe { SaveDC(item.hDC) };
    if saved == 0 {
        return true;
    }

    paint_item(item, kind, item_index, selected);

    unsafe {
        let _ = RestoreDC(item.hDC, saved);
    }
    true
}

/// Paints the settings rule-list frame and its empty state after the native
/// listbox has completed its own paint pass.
pub(crate) fn draw_list_chrome(hwnd: HWND, hdc: HDC, empty_text: &str) {
    if hwnd.is_invalid() || hdc.is_invalid() {
        return;
    }

    let mut bounds = RECT::default();
    if unsafe { GetClientRect(hwnd, &mut bounds) }.is_err()
        || bounds.right <= bounds.left
        || bounds.bottom <= bounds.top
    {
        return;
    }

    let count = unsafe { SendMessageW(hwnd, LB_GETCOUNT, Some(WPARAM(0)), Some(LPARAM(0))) }.0;
    if count == 0 {
        fill(hdc, &bounds, INPUT_BACKGROUND);

        let saved = unsafe { SaveDC(hdc) };
        if saved != 0 {
            select_control_font(hwnd, hdc);
            unsafe {
                let _ = SetBkMode(hdc, TRANSPARENT);
                let _ = SetTextColor(hdc, SECONDARY_TEXT);
            }
            let mut text: Vec<u16> = empty_text.encode_utf16().chain(Some(0)).collect();
            let mut text_bounds = RECT {
                left: bounds.left + 16,
                top: bounds.top + 14,
                right: bounds.right - 16,
                bottom: bounds.bottom - 12,
            };
            unsafe {
                let _ = DrawTextW(
                    hdc,
                    &mut text,
                    &mut text_bounds,
                    DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
                );
                let _ = RestoreDC(hdc, saved);
            }
        }
    }

    draw_frame(hwnd, hdc, &bounds);
}

fn draw_frame(hwnd: HWND, hdc: HDC, bounds: &RECT) {
    let color = if unsafe { GetFocus() } == hwnd && focus_cues_visible(hwnd) {
        FOCUS_BORDER
    } else {
        LIST_BORDER
    };
    let edges = [
        RECT {
            left: bounds.left,
            top: bounds.top,
            right: bounds.right,
            bottom: bounds.top + 1,
        },
        RECT {
            left: bounds.left,
            top: bounds.bottom - 1,
            right: bounds.right,
            bottom: bounds.bottom,
        },
        RECT {
            left: bounds.left,
            top: bounds.top,
            right: bounds.left + 1,
            bottom: bounds.bottom,
        },
        RECT {
            left: bounds.right - 1,
            top: bounds.top,
            right: bounds.right,
            bottom: bounds.bottom,
        },
    ];
    for edge in edges {
        fill(hdc, &edge, color);
    }
}

fn paint_item(
    item: &DRAWITEMSTRUCT,
    kind: OwnerDrawKind,
    item_index: Option<usize>,
    selected: bool,
) {
    let background = if selected {
        SELECTED_BACKGROUND
    } else {
        INPUT_BACKGROUND
    };
    fill(item.hDC, &item.rcItem, background);

    if selected && item_index.is_some() {
        // Silver marker for the selected rule; the fill alone is too quiet.
        let bar = RECT {
            left: item.rcItem.left,
            top: item.rcItem.top,
            right: item.rcItem.left + 3,
            bottom: item.rcItem.bottom,
        };
        fill(item.hDC, &bar, SELECTED_MARKER);
    }

    let Some(item_index) = item_index else {
        return;
    };
    let Some(mut text) = item_text(item.hwndItem, kind, item_index) else {
        return;
    };

    select_control_font(item.hwndItem, item.hDC);
    unsafe {
        let _ = SetBkMode(item.hDC, TRANSPARENT);
        let _ = SetTextColor(item.hDC, PRIMARY_TEXT);
    }

    let (left_inset, right_inset) = match kind {
        OwnerDrawKind::ListBox => (LIST_TEXT_LEFT_INSET + 3, LIST_TEXT_RIGHT_INSET),
        OwnerDrawKind::ComboBox => (COMBO_TEXT_LEFT_INSET, COMBO_TEXT_RIGHT_INSET),
    };
    let content_left = item.rcItem.left.saturating_add(left_inset);
    let content_right = item.rcItem.right.saturating_sub(right_inset);
    if content_right <= content_left || item.rcItem.bottom <= item.rcItem.top {
        return;
    }

    // Rule rows carry "primary\nmuted detail"; the combo box is one line.
    if kind == OwnerDrawKind::ListBox
        && let Some(split) = text.iter().position(|unit| *unit == 0x0A)
    {
        let mut primary = text[..split].to_vec();
        while primary.last() == Some(&0x0D) {
            primary.pop();
        }
        let mut detail = text[split + 1..].to_vec();
        while detail.last() == Some(&0x0D) {
            detail.pop();
        }
        let middle = item.rcItem.top + (item.rcItem.bottom - item.rcItem.top) / 2;
        let mut primary_bounds = RECT {
            left: content_left,
            top: item.rcItem.top + 5,
            right: content_right,
            bottom: middle,
        };
        let mut detail_bounds = RECT {
            left: content_left,
            top: middle,
            right: content_right,
            bottom: item.rcItem.bottom - 5,
        };
        let flags = DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX;
        unsafe {
            let _ = SetTextColor(item.hDC, PRIMARY_TEXT);
            let _ = DrawTextW(item.hDC, &mut primary, &mut primary_bounds, flags);
            let _ = SetTextColor(item.hDC, SECONDARY_TEXT);
            let _ = DrawTextW(item.hDC, &mut detail, &mut detail_bounds, flags);
        }
        return;
    }

    let mut text_bounds = RECT {
        left: content_left,
        top: item.rcItem.top,
        right: content_right,
        bottom: item.rcItem.bottom,
    };
    let flags = DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX;
    unsafe {
        let _ = DrawTextW(item.hDC, &mut text, &mut text_bounds, flags);
    }
}

fn fill(hdc: HDC, bounds: &RECT, color: COLORREF) {
    if hdc.is_invalid() || bounds.right <= bounds.left || bounds.bottom <= bounds.top {
        return;
    }

    let brush = unsafe { CreateSolidBrush(color) };
    if brush.is_invalid() {
        return;
    }
    unsafe {
        let _ = FillRect(hdc, bounds, brush);
        let _ = DeleteObject(HGDIOBJ(brush.0));
    }
}

fn select_control_font(hwnd: HWND, hdc: HDC) {
    if hwnd.is_invalid() || hdc.is_invalid() {
        return;
    }

    let result = unsafe { SendMessageW(hwnd, WM_GETFONT, Some(WPARAM(0)), Some(LPARAM(0))) };
    let font = HFONT(result.0 as *mut _);
    if !font.is_invalid() {
        unsafe {
            let _ = SelectObject(hdc, HGDIOBJ(font.0));
        }
    }
}

fn item_text(hwnd: HWND, kind: OwnerDrawKind, index: usize) -> Option<Vec<u16>> {
    if hwnd.is_invalid() {
        return None;
    }

    let length_message = match kind {
        OwnerDrawKind::ListBox => LB_GETTEXTLEN,
        OwnerDrawKind::ComboBox => CB_GETLBTEXTLEN,
    };
    let text_message = match kind {
        OwnerDrawKind::ListBox => LB_GETTEXT,
        OwnerDrawKind::ComboBox => CB_GETLBTEXT,
    };

    let length =
        unsafe { SendMessageW(hwnd, length_message, Some(WPARAM(index)), Some(LPARAM(0))).0 };
    let length = usize::try_from(length).ok()?;
    if length >= MAX_ITEM_TEXT_UTF16 {
        return None;
    }

    let mut buffer = vec![0u16; length + 1];
    let copied = unsafe {
        SendMessageW(
            hwnd,
            text_message,
            Some(WPARAM(index)),
            Some(LPARAM(buffer.as_mut_ptr() as isize)),
        )
        .0
    };
    let copied = usize::try_from(copied).ok()?.min(length);
    buffer.truncate(copied);
    Some(buffer)
}

const fn color(rgb: Rgb) -> COLORREF {
    COLORREF(rgb.0 as u32 | ((rgb.1 as u32) << 8) | ((rgb.2 as u32) << 16))
}
