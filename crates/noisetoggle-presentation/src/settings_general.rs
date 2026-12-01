//! Physical layout + data for the Settings "General" page.
//! Ported from NoiseToggle/SettingsForm.cs (v0.1.19): BuildGeneralPage (136-158),
//! CreatePage (249-255), CreateLabel (278-290), StyledTextBox (292-300), UiColors (426-439).
//! Data only: no behavior, no control construction, no window shown.
//! Coordinates are WinForms client pixels, relative to the owning parent.

/// Mirrors System.Drawing.Color.FromArgb(r, g, b).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    /// Opaque GDI+ colour value in `0xAARRGGBB` form.
    pub const fn argb(self) -> u32 {
        0xFF00_0000 | ((self.0 as u32) << 16) | ((self.1 as u32) << 8) | self.2 as u32
    }
}

/// Semantic settings colours from DESIGN.md.
///
/// The original names remain as aliases because settings pages and dialogs use
/// them across independent modules. New paint code should use the semantic name
/// that describes the role rather than the historical control name.
pub mod palette {
    use super::Rgb;

    // Graphite tokens shared with Clip Studio (`clip-studio/src/ui/theme.rs`).
    // Surfaces separate by tone, not borders. Silver is the only accent; any
    // text or glyph drawn on ACCENT / PRIMARY_FILL / SWITCH_ON uses ON_ACCENT.
    pub const WINDOW: Rgb = Rgb(0x11, 0x12, 0x14); // BG
    pub const SIDEBAR: Rgb = Rgb(0x17, 0x18, 0x1B); // PANEL
    pub const CARD: Rgb = Rgb(0x1E, 0x1F, 0x23); // RAISED
    pub const FIELD: Rgb = Rgb(0x25, 0x26, 0x2A); // CONTROL
    pub const HOVER: Rgb = Rgb(0x2E, 0x30, 0x34); // CONTROL_HOVER
    pub const SELECTED: Rgb = Rgb(0x38, 0x3A, 0x3F); // CONTROL_ACTIVE
    pub const BORDER: Rgb = Rgb(0x25, 0x26, 0x2B); // LINE
    pub const FIELD_BORDER: Rgb = Rgb(0x34, 0x36, 0x3B); // LINE_STRONG
    pub const STATUS: Rgb = Rgb(0x1E, 0x1F, 0x23); // neutral status strip
    pub const ICON_WELL: Rgb = Rgb(0x2A, 0x2C, 0x30);
    pub const PRIMARY_TEXT: Rgb = Rgb(0xEC, 0xED, 0xEF); // TEXT
    pub const SECONDARY_TEXT: Rgb = Rgb(0xA1, 0xA4, 0xAB); // TEXT_MUTED
    pub const FAINT_TEXT: Rgb = Rgb(0x6E, 0x71, 0x78); // TEXT_FAINT: disabled only
    pub const PRIMARY_FILL: Rgb = Rgb(0xDA, 0xDD, 0xE2); // silver primary button
    pub const PRIMARY_FILL_HOVER: Rgb = Rgb(0xF2, 0xF3, 0xF5);
    pub const ACCENT: Rgb = Rgb(0xDA, 0xDD, 0xE2);
    pub const ON_ACCENT: Rgb = Rgb(0x12, 0x13, 0x15);
    pub const FOCUS: Rgb = Rgb(0xC8, 0xCC, 0xD2);
    pub const SWITCH_ON: Rgb = Rgb(0xDA, 0xDD, 0xE2);
    pub const ERROR: Rgb = Rgb(0xE0, 0x79, 0x6F); // DANGER
    pub const DANGER_FILL: Rgb = Rgb(0x3A, 0x20, 0x22);
    pub const SUCCESS: Rgb = Rgb(0x86, 0xB8, 0x94); // verified success only
    pub const WARNING: Rgb = Rgb(0xD6, 0xB5, 0x6E);
    pub const CLOSE_HOVER: Rgb = Rgb(0xB8, 0x3B, 0x32);

    /// Existing settings call sites use these names for the window and field
    /// surfaces. Keep them as semantic aliases while the redesign lands.
    pub const BACKGROUND: Rgb = WINDOW;
    pub const HEADER: Rgb = WINDOW;
    pub const INPUT: Rgb = FIELD;
}

pub const FONT_FAMILY: &str = "Segoe UI Variable Text";

#[derive(Clone, Copy, Debug)]
pub struct Font {
    pub family: &'static str,
    pub size_pt: f32,
    pub bold: bool,
}

impl Font {
    pub const fn new(size_pt: f32, bold: bool) -> Self {
        Self {
            family: FONT_FAMILY,
            size_pt,
            bold,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

pub(crate) fn scale(pixels: i32, dpi: u32) -> i32 {
    let scaled = i64::from(pixels) * i64::from(dpi);
    ((scaled + 48 * scaled.signum()) / 96) as i32
}

impl Rect {
    pub(crate) fn at_dpi(self, dpi: u32) -> Self {
        let x = scale(self.x, dpi);
        let y = scale(self.y, dpi);
        Self {
            x,
            y,
            w: scale(self.x + self.w, dpi) - x,
            h: scale(self.y + self.h, dpi) - y,
        }
    }
}

pub const fn at(x: i32, y: i32) -> Point {
    Point { x, y }
}

pub const fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect { x, y, w, h }
}

/// CreateLabel: AutoSize = true, BackColor = Transparent, ForeColor defaulted to primary text.
#[derive(Clone, Copy, Debug)]
pub struct LabelSpec {
    pub text: &'static str,
    pub at: Point,
    pub font: Font,
    pub color: Rgb,
    pub auto_size: bool,
    pub transparent_back: bool,
}

impl LabelSpec {
    const fn new(text: &'static str, x: i32, y: i32, size_pt: f32, bold: bool, color: Rgb) -> Self {
        Self {
            text,
            at: at(x, y),
            font: Font::new(size_pt, bold),
            color,
            auto_size: true,
            transparent_back: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BorderStyle {
    FixedSingle,
}

/// StyledTextBox appearance (used for the hotkey field).
#[derive(Clone, Copy, Debug)]
pub struct TextInputStyle {
    pub back: Rgb,
    pub fore: Rgb,
    pub border: BorderStyle,
    pub font: Font,
    pub multiline: bool,
    pub padding: [i32; 4],
}

pub const STYLED_TEXT_BOX: TextInputStyle = TextInputStyle {
    back: palette::INPUT,
    fore: palette::PRIMARY_TEXT,
    border: BorderStyle::FixedSingle,
    font: Font::new(10.0, false),
    multiline: true,
    padding: [8, 6, 8, 6],
};

#[derive(Clone, Copy, Debug)]
pub enum ControlSpec {
    /// _hotkeyBox: ReadOnly = true, Text = _capturedHotkey.DisplayText, KeyDown -> HotkeyBoxOnKeyDown.
    ReadOnlyKeyField {
        rect: Rect,
        read_only: bool,
        style: TextInputStyle,
        text_from: &'static str,
        key_down_handler: &'static str,
    },
    /// ModernToggle; source sets Location and Checked only (no explicit Size).
    Toggle {
        at: Point,
        checked_from: &'static str,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct CardSpec {
    pub rect: Rect,
    pub back: Rgb,
    pub labels: &'static [LabelSpec],
    pub control: ControlSpec,
}

#[derive(Clone, Copy, Debug)]
pub struct PageSpec {
    pub dock_fill: bool,
    pub visible: bool,
    pub back: Rgb,
    pub header: &'static [LabelSpec],
    pub cards: &'static [CardSpec],
}

pub const GENERAL_PAGE: PageSpec = PageSpec {
    dock_fill: true,
    visible: false,
    back: palette::BACKGROUND,
    header: &[
        LabelSpec::new("General", 28, 18, 20.0, true, palette::PRIMARY_TEXT),
        LabelSpec::new(
            "Shortcuts, startup and NVIDIA noise removal routing.",
            30,
            62,
            9.5,
            false,
            palette::SECONDARY_TEXT,
        ),
    ],
    cards: &[
        CardSpec {
            rect: rect(28, 172, 714, 88),
            back: palette::CARD,
            labels: &[
                LabelSpec::new("Global hotkey", 24, 18, 11.0, true, palette::PRIMARY_TEXT),
                LabelSpec::new(
                    "Click the field, then press any key combination.",
                    24,
                    44,
                    9.0,
                    false,
                    palette::SECONDARY_TEXT,
                ),
            ],
            control: ControlSpec::ReadOnlyKeyField {
                rect: rect(444, 24, 246, 36),
                read_only: true,
                style: STYLED_TEXT_BOX,
                text_from: "capturedHotkey.DisplayText",
                key_down_handler: "HotkeyBoxOnKeyDown",
            },
        },
        CardSpec {
            rect: rect(28, 276, 714, 84),
            back: palette::CARD,
            labels: &[
                LabelSpec::new(
                    "Start with Windows",
                    24,
                    16,
                    11.0,
                    true,
                    palette::PRIMARY_TEXT,
                ),
                LabelSpec::new(
                    "Keep NoiseToggle available in the system tray after sign-in.",
                    24,
                    42,
                    9.0,
                    false,
                    palette::SECONDARY_TEXT,
                ),
            ],
            control: ControlSpec::Toggle {
                at: at(644, 29),
                checked_from: "settings.StartWithWindows",
            },
        },
        CardSpec {
            rect: rect(28, 376, 714, 104),
            back: palette::CARD,
            labels: &[
                LabelSpec::new(
                    "Use iCUE for NVIDIA noise removal",
                    24,
                    16,
                    11.0,
                    true,
                    palette::PRIMARY_TEXT,
                ),
                LabelSpec::new(
                    "Send Broadcast noise removal through Corsair iCUE.",
                    24,
                    42,
                    9.0,
                    false,
                    palette::SECONDARY_TEXT,
                ),
                LabelSpec::new(
                    "Available when no app rule is active and the provider is available.",
                    24,
                    64,
                    9.0,
                    false,
                    palette::SECONDARY_TEXT,
                ),
            ],
            control: ControlSpec::Toggle {
                at: at(644, 29),
                checked_from: "settings.UseIcueBroadcast",
            },
        },
    ],
};
