use std::cell::RefCell;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT};
use windows::Win32::Graphics::Gdi::{
    CreatePen, CreateSolidBrush, DeleteObject, FillRect, HDC, HGDIOBJ, LineTo, MoveToEx, PS_SOLID,
    SelectObject,
};
use windows::Win32::Graphics::GdiPlus::{RectF, StringAlignmentCenter, StringAlignmentNear};
use windows::Win32::UI::Controls::{
    DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODS_DISABLED, ODS_GRAYED, ODS_SELECTED, ODT_MENU,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DestroyMenu, GetCursorPos, InsertMenuItemW, MENUINFO, MENUITEMINFOW,
    MFS_DISABLED, MFS_ENABLED, MFT_OWNERDRAW, MIIM_DATA, MIIM_FTYPE, MIIM_ID, MIIM_STATE,
    MIIM_STRING, MIM_BACKGROUND, SetMenuInfo, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    TPM_TOPALIGN, TrackPopupMenuEx, WM_DRAWITEM, WM_MEASUREITEM,
};
use windows::core::PWSTR;

use crate::graphics_shapes::Graphics;
use crate::graphics_text::Text;
use crate::tray_items::{MenuEntry, MenuItem};

// ModernContextMenuStrip / ModernMenuRenderer values from upstream v0.1.19.
const ITEM_WIDTH: u32 = 304;
const ITEM_HEIGHT: u32 = 34;
const SEPARATOR_HEIGHT: u32 = 9;
const ITEM_RADIUS: f32 = 6.0;
const CHECK_RADIUS: f32 = 4.0;
const CHECK_SIZE: f32 = 18.0;
const CHECK_LEFT: f32 = 12.0;
const TEXT_LEFT: f32 = 32.0;
const TEXT_RIGHT_PAD: f32 = 8.0;
const FONT_NAME: &str = "Segoe UI Variable Text";
const FONT_POINTS: f32 = 9.5;

// UiColors.cs values used by the pinned menu renderer.
const CARD: u32 = 0xFF2B2B2B;
const PRIMARY_TEXT: u32 = 0xFFF7F7F7;
const SECONDARY_TEXT: u32 = 0xFFB7B7BD;
const HOVER: u32 = 0xFF383838;
const BORDER: u32 = 0xFF3F3F3F;
const ACCENT: u32 = 0xFF60CDFF;
const CHECK_INK: u32 = 0xFF113746;

thread_local! {
    static ENTRIES: RefCell<Vec<MenuEntry>> = const { RefCell::new(Vec::new()) };
}

fn item(id: usize) -> Option<MenuEntry> {
    ENTRIES.with_borrow(|entries| entries.get(id.checked_sub(1)?).cloned())
}

const fn rgb(argb: u32) -> COLORREF {
    COLORREF(((argb & 0x0000_00FF) << 16) | (argb & 0x0000_FF00) | ((argb & 0x00FF_0000) >> 16))
}

fn item_height(entry: &MenuEntry) -> u32 {
    match entry {
        MenuEntry::Separator => SEPARATOR_HEIGHT,
        MenuEntry::Item(_) => ITEM_HEIGHT,
        // Submenus are flattened before this fallback renders them.
        MenuEntry::Submenu(_) => ITEM_HEIGHT,
    }
}

/// Fallback only: the native `TrackPopupMenuEx` path has no custom submenu, so
/// a submenu becomes a disabled header row followed by its items.
fn flatten(entries: &[MenuEntry]) -> Vec<MenuEntry> {
    let mut flat = Vec::with_capacity(entries.len());
    for entry in entries {
        match entry {
            MenuEntry::Submenu(sub) => {
                flat.push(MenuEntry::Item(MenuItem {
                    action: None,
                    label: sub.label.clone(),
                    enabled: false,
                    checked: false,
                }));
                flat.extend(sub.items.iter().cloned().map(MenuEntry::Item));
            }
            other => flat.push(other.clone()),
        }
    }
    flat
}

fn draw_check(hdc: HDC, x: i32, y: i32) {
    unsafe {
        let pen = CreatePen(PS_SOLID, 2, rgb(CHECK_INK));
        let old = SelectObject(hdc, HGDIOBJ(pen.0));
        let _ = MoveToEx(hdc, x + 4, y + 9, None);
        let _ = LineTo(hdc, x + 8, y + 13);
        let _ = LineTo(hdc, x + 15, y + 5);
        SelectObject(hdc, old);
        let _ = DeleteObject(HGDIOBJ(pen.0));
    }
}

pub fn show(
    owner: HWND,
    entries: &[crate::tray_items::MenuEntry],
) -> Option<crate::tray_items::Action> {
    let entries = flatten(entries);
    let menu = unsafe { CreatePopupMenu() }.ok()?;
    let brush = unsafe { CreateSolidBrush(rgb(CARD)) };
    let info = MENUINFO {
        cbSize: std::mem::size_of::<MENUINFO>() as u32,
        fMask: MIM_BACKGROUND,
        dwStyle: Default::default(),
        cyMax: 0,
        hbrBack: brush,
        dwContextHelpID: 0,
        dwMenuData: 0,
    };
    let _ = unsafe { SetMenuInfo(menu, &info) };

    let mut strings: Vec<Vec<u16>> = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        let label = match entry {
            MenuEntry::Separator => String::new(),
            MenuEntry::Item(MenuItem { label, .. }) => label.clone(),
            // Flattened away before this loop; kept exhaustive.
            MenuEntry::Submenu(sub) => sub.label.clone(),
        };
        strings.push(label.encode_utf16().chain(std::iter::once(0)).collect());
        let wide = strings.last().expect("just pushed");

        let (enabled, action_less) = match entry {
            MenuEntry::Separator => (false, true),
            MenuEntry::Item(item) => (item.enabled, item.action.is_none()),
            MenuEntry::Submenu(_) => (false, true),
        };

        let mii = MENUITEMINFOW {
            cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_FTYPE | MIIM_ID | MIIM_STATE | MIIM_STRING | MIIM_DATA,
            fType: MFT_OWNERDRAW,
            fState: if enabled && !action_less {
                MFS_ENABLED
            } else {
                MFS_DISABLED
            },
            wID: (index + 1) as u32,
            hSubMenu: Default::default(),
            hbmpChecked: Default::default(),
            hbmpUnchecked: Default::default(),
            dwItemData: index + 1,
            dwTypeData: PWSTR(wide.as_ptr() as *mut u16),
            cch: 0,
            hbmpItem: Default::default(),
        };

        if unsafe { InsertMenuItemW(menu, index as u32, true, &mii) }.is_err() {
            unsafe {
                let _ = DestroyMenu(menu);
                let _ = DeleteObject(HGDIOBJ(brush.0));
            }
            return None;
        }
    }

    let mut pt = POINT::default();
    if unsafe { GetCursorPos(&mut pt) }.is_err() {
        unsafe {
            let _ = DestroyMenu(menu);
            let _ = DeleteObject(HGDIOBJ(brush.0));
        }
        return None;
    }

    ENTRIES.with_borrow_mut(|active| active.extend_from_slice(&entries));
    let command = unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(owner);
        TrackPopupMenuEx(
            menu,
            (TPM_RETURNCMD | TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RIGHTBUTTON).0,
            pt.x,
            pt.y,
            owner,
            None,
        )
    };

    unsafe {
        let _ = DestroyMenu(menu);
        let _ = DeleteObject(HGDIOBJ(brush.0));
        let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
            Some(owner),
            0,
            Default::default(),
            Default::default(),
        );
    }
    ENTRIES.with_borrow_mut(Vec::clear);

    if command.0 <= 0 {
        return None;
    }

    let index = command.0 as usize - 1;
    match entries.get(index) {
        Some(MenuEntry::Item(item)) => item.action,
        _ => None,
    }
}

/// The operating system must supply the corresponding event struct in the message.
pub(crate) unsafe fn handle_message(msg: u32, l: LPARAM) -> Option<LRESULT> {
    match msg {
        WM_MEASUREITEM => {
            let mis = unsafe { (l.0 as *mut MEASUREITEMSTRUCT).as_mut()? };
            if mis.CtlType != ODT_MENU {
                return None;
            }
            let entry = item(mis.itemData);
            let height = entry.as_ref().map(item_height).unwrap_or(ITEM_HEIGHT);
            mis.itemWidth = ITEM_WIDTH;
            mis.itemHeight = height;
            Some(LRESULT(1))
        }
        WM_DRAWITEM => {
            let dis = unsafe { (l.0 as *const DRAWITEMSTRUCT).as_ref()? };
            if dis.CtlType != ODT_MENU {
                return None;
            }
            let Some(entry) = item(dis.itemData) else {
                return Some(LRESULT(1));
            };

            let x = dis.rcItem.left as f32;
            let y = dis.rcItem.top as f32;
            let w = (dis.rcItem.right - dis.rcItem.left) as f32;
            let h = (dis.rcItem.bottom - dis.rcItem.top) as f32;

            let Ok(g) = (unsafe { Graphics::from_hdc(dis.hDC) }) else {
                return Some(LRESULT(1));
            };
            unsafe {
                let brush = CreateSolidBrush(rgb(CARD));
                FillRect(dis.hDC, &dis.rcItem, brush);
                let _ = DeleteObject(brush.into());
            }

            if matches!(entry, MenuEntry::Separator) {
                let _ = g.fill_rounded(BORDER, x + 14.0, y + h / 2.0, w - 28.0, 1.0, 0.5);
                return Some(LRESULT(1));
            }

            let MenuEntry::Item(item) = entry else {
                return Some(LRESULT(1));
            };

            let selected = dis.itemState.0 & ODS_SELECTED.0 != 0;
            let enabled = dis.itemState.0 & (ODS_DISABLED.0 | ODS_GRAYED.0) == 0 && item.enabled;
            if selected && enabled {
                let _ = g.fill_rounded(HOVER, x + 3.0, y + 2.0, w - 6.0, h - 4.0, ITEM_RADIUS);
            }

            let check_x = x + CHECK_LEFT;
            let check_y = y + (h - CHECK_SIZE) / 2.0;
            if item.checked {
                let _ = g.fill_rounded(
                    ACCENT,
                    check_x,
                    check_y,
                    CHECK_SIZE,
                    CHECK_SIZE,
                    CHECK_RADIUS,
                );
            }

            let _ = g.text_ellipsized(Text {
                content: &item.label,
                font: FONT_NAME,
                points: FONT_POINTS,
                bold: false,
                argb: if enabled {
                    PRIMARY_TEXT
                } else {
                    SECONDARY_TEXT
                },
                bounds: RectF {
                    X: x + TEXT_LEFT,
                    Y: y,
                    Width: w - TEXT_LEFT - TEXT_RIGHT_PAD,
                    Height: h,
                },
                horizontal: StringAlignmentNear,
                vertical: StringAlignmentCenter,
            });

            drop(g);

            if item.checked {
                draw_check(dis.hDC, check_x as i32, check_y as i32);
            }

            Some(LRESULT(1))
        }
        _ => None,
    }
}
