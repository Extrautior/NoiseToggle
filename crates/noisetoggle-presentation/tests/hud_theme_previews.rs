#![cfg(windows)]

//! Offscreen renders of all three HUD themes. No windows are ever created:
//! each theme is painted into a top-down 32-bit DIB through GDI+.
//!
//! Pixel samples pin the token colours in the adjusting/browsing/muted
//! states. With `NOISETOGGLE_TEST_RENDER_DIR` set, every case is also saved
//! as a PNG (GDI+) so the layouts can be reviewed by eye.

use std::env;
use std::ffi::c_void;
use std::fs;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::slice;

use noisetoggle_presentation::graphics_shapes::Graphics;
use noisetoggle_presentation::hud_icons::{self, ChannelGlyph};
use noisetoggle_presentation::hud_paint;
use noisetoggle_presentation::hud_paint_minimal;
use noisetoggle_presentation::hud_paint_modern;
use noisetoggle_presentation::hud_theme::{self, HudTheme};
use noisetoggle_presentation::hud_window::HudModel;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, GdiFlush, HBITMAP, HDC, HGDIOBJ, SelectObject,
};
use windows::Win32::Graphics::GdiPlus::{
    GdipCreateBitmapFromScan0, GdipDisposeImage, GdipSaveImageToFile, GdiplusShutdown,
    GdiplusStartup, GdiplusStartupInput, GpBitmap, GpImage,
};
use windows::core::{GUID, PCWSTR};

const PANEL: [u8; 3] = [0x17, 0x18, 0x1B];
const WINDOW: [u8; 3] = [0x11, 0x12, 0x14];
const CONTROL: [u8; 3] = [0x25, 0x26, 0x2A];
const HOVER: [u8; 3] = [0x2E, 0x30, 0x34];
const MUTED: [u8; 3] = [0xA1, 0xA4, 0xAB];
const ACCENT: [u8; 3] = [0xDA, 0xDD, 0xE2];
const PANEL_ARGB: u32 = 0xFF17_181B;
const TEXT_ARGB: u32 = 0xFFEC_EDEF;

const RENDER_DIR_ENV: &str = "NOISETOGGLE_TEST_RENDER_DIR";

/// `PixelFormat32bppARGB`.
const PIXEL_FORMAT_32BPP_ARGB: i32 = 0x0026_200A;

/// PNG encoder, `{557CF406-1A04-11D3-9A73-0000F81EF32E}`.
const PNG_CLSID: GUID = GUID::from_u128(0x557C_F406_1A04_11D3_9A73_0000_F81E_F32E);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Theme {
    Classic,
    Modern,
    Minimal,
}

impl Theme {
    fn slug(self) -> &'static str {
        match self {
            Theme::Classic => "classic",
            Theme::Modern => "modern",
            Theme::Minimal => "minimal",
        }
    }

    fn dimensions(self, scale: f32) -> (i32, i32) {
        match self {
            Theme::Classic => (
                noisetoggle_presentation::hud_window::HUD_WIDTH,
                noisetoggle_presentation::hud_window::HUD_HEIGHT,
            ),
            Theme::Modern => (
                (hud_paint_modern::WIDTH_DIP * scale).round() as i32,
                (hud_paint_modern::HEIGHT_DIP * scale).round() as i32,
            ),
            Theme::Minimal => (
                (hud_paint_minimal::WIDTH_DIP * scale).round() as i32,
                (hud_paint_minimal::HEIGHT_DIP * scale).round() as i32,
            ),
        }
    }

    fn paint(self, graphics: &Graphics, model: &HudModel, scale: f32) {
        match self {
            Theme::Classic => hud_paint::paint(graphics, model),
            Theme::Modern => hud_paint_modern::paint(graphics, model, scale),
            Theme::Minimal => hud_paint_minimal::paint(graphics, model, scale),
        }
    }
}

struct Raster {
    width: i32,
    height: i32,
    // Top-down, 32-bit BGRA pixels, one DWORD per pixel.
    pixels: Vec<u8>,
}

impl Raster {
    fn paint(theme: Theme, model: &HudModel, scale: f32) -> Self {
        let (width, height) = theme.dimensions(scale);
        Self::paint_raw(width, height, |graphics| {
            theme.paint(graphics, model, scale)
        })
    }

    fn paint_raw(width: i32, height: i32, painter: impl FnOnce(&Graphics)) -> Self {
        unsafe {
            let dc = CreateCompatibleDC(None);
            assert!(!dc.is_invalid(), "CreateCompatibleDC failed");

            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    biSizeImage: (width * height * 4) as u32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = null_mut();
            let bitmap = match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0)
            {
                Ok(bitmap) => bitmap,
                Err(error) => {
                    let _ = DeleteDC(dc);
                    panic!("CreateDIBSection failed: {error}");
                }
            };
            assert!(!bits.is_null(), "CreateDIBSection returned no pixels");

            let previous = SelectObject(dc, bitmap.into());
            if previous.is_invalid() {
                let _ = DeleteObject(bitmap.into());
                let _ = DeleteDC(dc);
                panic!("SelectObject failed for the HUD DIB");
            }

            let dib = Dib {
                dc,
                bitmap,
                previous,
                bits: bits.cast::<u8>(),
            };
            let graphics = Graphics::from_hdc(dib.dc).expect("Graphics::from_hdc failed");
            painter(&graphics);
            drop(graphics);

            let _ = GdiFlush();
            let pixels = slice::from_raw_parts(dib.bits, (width * height * 4) as usize).to_vec();
            Self {
                width,
                height,
                pixels,
            }
        }
    }

    fn rgb(&self, x: i32, y: i32) -> [u8; 3] {
        assert!(
            (0..self.width).contains(&x) && (0..self.height).contains(&y),
            "pixel coordinate ({x}, {y}) is outside the {}x{} render",
            self.width,
            self.height
        );
        let offset = ((y * self.width + x) * 4) as usize;
        let pixel = &self.pixels[offset..offset + 4];
        [pixel[2], pixel[1], pixel[0]]
    }
}

struct Dib {
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    bits: *mut u8,
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

fn base_model(volume: Decimal, adjusting: bool) -> HudModel {
    HudModel {
        channel: "Game".into(),
        mix: "Personal Mix".into(),
        volume,
        peak: 0.55,
        adjusting,
        selected_index: 2,
        channel_count: 7,
        active_count: 2,
        status: String::new(),
    }
}

fn status_model() -> HudModel {
    HudModel {
        channel: "Listening…".into(),
        mix: "Personal Mix".into(),
        volume: Decimal::ZERO,
        peak: 0.0,
        adjusting: false,
        selected_index: 0,
        channel_count: 0,
        active_count: 0,
        status: "Connecting to Wave Link…".into(),
    }
}

#[test]
fn surfaces_and_level_colours_match_the_tokens() {
    let adjusting = base_model(Decimal::new(64, 2), true);
    let browsing = base_model(Decimal::new(30, 2), false);
    let muted = base_model(Decimal::ZERO, false);

    let modern = Raster::paint(Theme::Modern, &adjusting, 1.0);
    assert_eq!(modern.rgb(200, 78), PANEL, "modern surface");
    assert_eq!(modern.rgb(92, 92), ACCENT, "modern adjusting segment");
    assert_eq!(modern.rgb(318, 92), HOVER, "modern unfilled segment");

    let modern = Raster::paint(Theme::Modern, &browsing, 1.0);
    assert_eq!(modern.rgb(92, 92), MUTED, "modern browsing segment");

    let modern = Raster::paint(Theme::Modern, &muted, 1.0);
    assert_eq!(modern.rgb(92, 92), HOVER, "modern muted segment");

    let minimal = Raster::paint(Theme::Minimal, &adjusting, 1.0);
    assert_eq!(minimal.rgb(124, 8), WINDOW, "minimal surface");
    assert_eq!(minimal.rgb(40, 39), ACCENT, "minimal adjusting hairline");

    let minimal = Raster::paint(Theme::Minimal, &browsing, 1.0);
    assert_eq!(minimal.rgb(40, 39), MUTED, "minimal browsing hairline");

    let minimal = Raster::paint(Theme::Minimal, &muted, 1.0);
    assert_eq!(minimal.rgb(40, 39), CONTROL, "minimal muted hairline track");
}

const GLYPH_SHEET: [ChannelGlyph; 9] = [
    ChannelGlyph::Game,
    ChannelGlyph::Browser,
    ChannelGlyph::Music,
    ChannelGlyph::Chat,
    ChannelGlyph::System,
    ChannelGlyph::Microphone,
    ChannelGlyph::Media,
    ChannelGlyph::Effects,
    ChannelGlyph::Generic,
];

#[test]
fn every_glyph_paints_at_modern_and_minimal_sizes() {
    let cell = 56;
    let width = 16 + cell * GLYPH_SHEET.len() as i32;
    let height = 116;
    let raster = Raster::paint_raw(width, height, |graphics| {
        let _ = graphics.clear(PANEL_ARGB);
        for (index, glyph) in GLYPH_SHEET.iter().enumerate() {
            let left = 16 + index as i32 * cell;
            hud_icons::draw(
                graphics,
                *glyph,
                left as f32 + 15.0,
                16.0,
                26.0,
                1.75,
                TEXT_ARGB,
            );
            hud_icons::draw(
                graphics,
                *glyph,
                left as f32 + 19.0,
                72.0,
                18.0,
                1.5,
                TEXT_ARGB,
            );
        }
    });

    for index in 0..GLYPH_SHEET.len() {
        let x0 = 16 + index as i32 * cell;
        for (top, bottom) in [(16, 42), (72, 90)] {
            let mut ink = 0;
            for y in top..bottom {
                for x in x0..x0 + cell {
                    if raster.rgb(x, y) != PANEL {
                        ink += 1;
                    }
                }
            }
            assert!(
                ink > 20,
                "glyph {index} in rows {top}..{bottom} painted only {ink} ink pixels"
            );
        }
    }

    if let Some(dir) = env::var_os(RENDER_DIR_ENV) {
        let dir = PathBuf::from(dir);
        fs::create_dir_all(&dir).expect("could not create render directory");
        save_png(&dir.join("glyphs.png"), &raster);
    }
}

#[test]
fn preview_pngs_are_written_when_requested() {
    let Some(dir) = env::var_os(RENDER_DIR_ENV) else {
        return;
    };
    let dir = PathBuf::from(dir);
    fs::create_dir_all(&dir).unwrap_or_else(|error| {
        panic!(
            "could not create {RENDER_DIR_ENV} directory {}: {error}",
            dir.display()
        )
    });

    let cases: [(&str, HudModel); 7] = [
        ("adjusting-64", base_model(Decimal::new(64, 2), true)),
        ("browsing-30", base_model(Decimal::new(30, 2), false)),
        ("muted-0", base_model(Decimal::ZERO, false)),
        ("full-100", base_model(Decimal::ONE, true)),
        (
            "long-name-64",
            HudModel {
                channel: "Discord Voice Chat and Game Party Audio".into(),
                ..base_model(Decimal::new(64, 2), true)
            },
        ),
        ("status", status_model()),
        (
            "twelve-channels-55",
            HudModel {
                selected_index: 4,
                channel_count: 12,
                active_count: 3,
                ..base_model(Decimal::new(55, 2), false)
            },
        ),
    ];

    for (theme, scale) in [
        (Theme::Classic, 1.0),
        (Theme::Modern, 1.0),
        (Theme::Minimal, 1.0),
        (Theme::Modern, 1.5),
        (Theme::Minimal, 1.5),
    ] {
        for (case, model) in &cases {
            // The shipping path: real alpha for Modern/Minimal (transparent PNG corners).
            let hud_theme = match theme {
                Theme::Classic => HudTheme::Classic,
                Theme::Modern => HudTheme::Modern,
                Theme::Minimal => HudTheme::Minimal,
            };
            let (width, height, pixels) =
                hud_theme::render_bgra(hud_theme, model, scale).expect("render_bgra failed");
            let percentage = (model.volume.clamp(Decimal::ZERO, Decimal::ONE) * Decimal::from(100))
                .round()
                .to_u32()
                .unwrap_or(0);
            let scale_suffix = if (scale - 1.0).abs() < f32::EPSILON {
                String::new()
            } else {
                format!("-{scale}x")
            };
            let name = format!(
                "{}-{}-{percentage}pct{}.png",
                theme.slug(),
                case,
                scale_suffix
            );
            let path = dir.join(name);
            save_bgra_png(&path, width, height, &pixels, true);
            assert!(path.is_file(), "{} was not written", path.display());
        }
    }
}

fn save_png(path: &Path, raster: &Raster) {
    save_bgra_png(path, raster.width, raster.height, &raster.pixels, false);
}

/// `premultiplied`: pixels carry real (premultiplied) alpha, saved as a
/// transparent PNG. Otherwise the HDC-painted alpha byte is undefined and the
/// image is saved opaque.
fn save_bgra_png(path: &Path, width: i32, height: i32, source: &[u8], premultiplied: bool) {
    // `PixelFormat32bppPARGB`.
    const PIXEL_FORMAT_32BPP_PARGB: i32 = 0x000E_200B;
    let mut pixels = source.to_vec();
    if !premultiplied {
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel[3] = 255;
        }
    }
    let format = if premultiplied {
        PIXEL_FORMAT_32BPP_PARGB
    } else {
        PIXEL_FORMAT_32BPP_ARGB
    };

    let wide: Vec<u16> = {
        use std::os::windows::ffi::OsStrExt;
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    };

    unsafe {
        let mut token = 0usize;
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            ..Default::default()
        };
        let status = GdiplusStartup(&mut token, &input, null_mut());
        assert_eq!(status.0, 0, "GdiplusStartup failed");

        let mut bitmap: *mut GpBitmap = null_mut();
        let status = GdipCreateBitmapFromScan0(
            width,
            height,
            width * 4,
            format,
            Some(pixels.as_ptr()),
            &mut bitmap,
        );
        assert_eq!(status.0, 0, "GdipCreateBitmapFromScan0 failed");
        assert!(!bitmap.is_null(), "GdipCreateBitmapFromScan0 returned null");

        let status = GdipSaveImageToFile(
            bitmap.cast::<GpImage>(),
            PCWSTR(wide.as_ptr()),
            &PNG_CLSID,
            std::ptr::null(),
        );
        GdipDisposeImage(bitmap.cast::<GpImage>());
        GdiplusShutdown(token);
        assert_eq!(
            status.0,
            0,
            "GdipSaveImageToFile failed for {}",
            path.display()
        );
    }
}
