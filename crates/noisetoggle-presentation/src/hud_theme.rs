//! Theme selection for the one Wave Link HUD window: per-theme size and
//! the paint dispatch. Themes change presentation only; the window, model,
//! timers and animation in `hud_native`/`hud_window` are shared.
//!
//! OWNER: worker A (HUD window/infrastructure). Interface is fixed by
//! HUD-THEMES-DESIGN.md; do not change the signatures below.

pub use noisetoggle_config::HudTheme;

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use std::slice;

use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, GdiFlush, SelectObject,
};
use windows::Win32::UI::HiDpi::GetDpiForSystem;

use crate::graphics_shapes::Graphics;
use crate::hud_window::{HUD_HEIGHT, HUD_WIDTH, HudModel};

/// Window size in device pixels for a theme at a DPI scale (1.0 = 96 DPI).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HudLayout {
    pub width: i32,
    pub height: i32,
    /// Corner radius in device pixels (window region uses 2 * radius).
    pub corner_radius: i32,
}

/// Classic is always 468 x 178 px with radius 15 (unchanged). Modern and
/// Minimal scale with `scale`.
pub fn layout(theme: HudTheme, scale: f32) -> HudLayout {
    match theme {
        HudTheme::Classic => HudLayout {
            width: HUD_WIDTH,
            height: HUD_HEIGHT,
            corner_radius: 15,
        },
        HudTheme::Modern => HudLayout {
            width: scaled(crate::hud_paint_modern::WIDTH_DIP, scale),
            height: scaled(crate::hud_paint_modern::HEIGHT_DIP, scale),
            corner_radius: scaled(crate::hud_paint_modern::RADIUS_DIP, scale),
        },
        HudTheme::Minimal => HudLayout {
            width: scaled(crate::hud_paint_minimal::WIDTH_DIP, scale),
            height: scaled(crate::hud_paint_minimal::HEIGHT_DIP, scale),
            corner_radius: scaled(crate::hud_paint_minimal::RADIUS_DIP, scale),
        },
    }
}

fn scaled(dip: f32, scale: f32) -> i32 {
    (dip * scale).round().max(1.0) as i32
}

/// The process is system-DPI-aware; scale is the system DPI over 96, clamped
/// to a sane 1.0..=4.0 so a bogus DPI never produces a huge or invisible HUD.
pub fn system_scale() -> f32 {
    let dpi = unsafe { GetDpiForSystem() };
    (dpi as f32 / 96.0).clamp(1.0, 4.0)
}

/// The DPI scale GDI+ applies when it converts point sizes on a screen or
/// memory DC (the system DPI, unclamped). Modern and Minimal divide it out of
/// their font sizes so text follows their own `scale` exactly.
pub fn device_text_scale() -> f32 {
    (unsafe { GetDpiForSystem() } as f32 / 96.0).max(0.5)
}

/// Paint `model` for `theme`. Classic calls `hud_paint::paint` unchanged.
pub fn paint(graphics: &Graphics, model: &HudModel, theme: HudTheme, scale: f32) {
    match theme {
        HudTheme::Classic => crate::hud_paint::paint(graphics, model),
        HudTheme::Modern => crate::hud_paint_modern::paint(graphics, model, scale),
        HudTheme::Minimal => crate::hud_paint_minimal::paint(graphics, model, scale),
    }
}

/// Modern and Minimal are shown with per-pixel alpha (`UpdateLayeredWindow`)
/// so their rounded edges are anti-aliased and transparent. Classic keeps its
/// v1.0.1 window region, constant opacity and system drop shadow.
pub fn uses_per_pixel_alpha(theme: HudTheme) -> bool {
    theme != HudTheme::Classic
}

/// Offscreen render (no window) into top-down 32-bit BGRA pixels,
/// `(width, height, pixels)`. Classic pixels are opaque; Modern and Minimal
/// pixels are premultiplied with transparent corners (see `flatten_onto`).
/// Used by the HUD window, Settings previews and tests.
pub fn render_bgra(theme: HudTheme, model: &HudModel, scale: f32) -> Option<(i32, i32, Vec<u8>)> {
    let layout = layout(theme, scale);
    if layout.width <= 0 || layout.height <= 0 {
        return None;
    }
    let (width, height) = (layout.width, layout.height);

    if uses_per_pixel_alpha(theme) {
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        let graphics =
            unsafe { Graphics::from_premultiplied_bits(width, height, pixels.as_mut_ptr()) }
                .ok()?;
        paint(&graphics, model, theme, scale);
        drop(graphics);
        return Some((width, height, pixels));
    }

    unsafe {
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return None;
        }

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
        let bitmap = match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(bitmap) => bitmap,
            Err(_) => {
                let _ = DeleteDC(dc);
                return None;
            }
        };
        if bits.is_null() {
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(dc);
            return None;
        }

        let previous = SelectObject(dc, bitmap.into());
        if previous.is_invalid() {
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(dc);
            return None;
        }

        let graphics = match Graphics::from_hdc(dc) {
            Ok(graphics) => graphics,
            Err(_) => {
                SelectObject(dc, previous);
                let _ = DeleteObject(bitmap.into());
                let _ = DeleteDC(dc);
                return None;
            }
        };
        paint(&graphics, model, theme, scale);
        drop(graphics);

        let _ = GdiFlush();
        let mut pixels =
            slice::from_raw_parts(bits.cast::<u8>(), (width * height * 4) as usize).to_vec();
        // GDI+ on an HDC leaves the alpha byte undefined; Classic is opaque.
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel[3] = 255;
        }

        SelectObject(dc, previous);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(dc);

        Some((width, height, pixels))
    }
}

/// Composites premultiplied BGRA pixels over an opaque `0xAARRGGBB` colour
/// in place (result fully opaque), for surfaces that ignore alpha.
pub fn flatten_onto(pixels: &mut [u8], argb: u32) {
    let background = [argb as u8, (argb >> 8) as u8, (argb >> 16) as u8];
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let keep = 255 - u32::from(pixel[3]);
        for (channel, &under) in pixel[..3].iter_mut().zip(&background) {
            let blended = u32::from(*channel) + (u32::from(under) * keep + 127) / 255;
            *channel = blended.min(255) as u8;
        }
        pixel[3] = 255;
    }
}

/// A representative model for previews ("Games", 64 %, browsing, 3 of 7).
pub fn sample_model() -> HudModel {
    HudModel {
        channel: "Games".into(),
        mix: "Personal Mix".into(),
        volume: rust_decimal::Decimal::new(64, 2),
        peak: 0.55,
        adjusting: true,
        selected_index: 2,
        channel_count: 7,
        active_count: 2,
        status: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha_at(frame: &(i32, i32, Vec<u8>), x: i32, y: i32) -> u8 {
        frame.2[((y * frame.0 + x) * 4 + 3) as usize]
    }

    #[test]
    fn per_pixel_themes_have_transparent_anti_aliased_edges() {
        for theme in [HudTheme::Modern, HudTheme::Minimal] {
            let frame = render_bgra(theme, &sample_model(), 1.0).expect("render");
            let (w, h) = (frame.0, frame.1);
            assert_eq!(alpha_at(&frame, 0, 0), 0, "{theme:?} corner is transparent");
            assert_eq!(alpha_at(&frame, w - 1, h - 1), 0, "{theme:?} corner");
            assert_eq!(alpha_at(&frame, w / 2, h / 2), 255, "{theme:?} body opaque");
            // Somewhere along the rounded edge alpha is partial: smooth, not
            // a hard stair-stepped region.
            let partial = (0..w).any(|x| {
                (0..h).any(|y| {
                    let a = alpha_at(&frame, x, y);
                    a > 0 && a < 255
                })
            });
            assert!(partial, "{theme:?} edge is anti-aliased");
        }
        let classic = render_bgra(HudTheme::Classic, &sample_model(), 1.0).expect("render");
        assert!(classic.2.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
    }

    #[test]
    fn flattening_composites_premultiplied_pixels_over_a_colour() {
        // Transparent, opaque white, and 50 % premultiplied white over #102030.
        let mut pixels = vec![0, 0, 0, 0, 255, 255, 255, 255, 128, 128, 128, 128];
        flatten_onto(&mut pixels, 0xFF10_2030);
        assert_eq!(&pixels[0..4], &[0x30, 0x20, 0x10, 255]);
        assert_eq!(&pixels[4..8], &[255, 255, 255, 255]);
        assert_eq!(&pixels[8..12], &[128 + 24, 128 + 16, 128 + 8, 255]);
    }

    #[test]
    fn classic_layout_is_fixed_and_ignores_scale() {
        let expected = HudLayout {
            width: 468,
            height: 178,
            corner_radius: 15,
        };
        assert_eq!(layout(HudTheme::Classic, 1.0), expected);
        assert_eq!(
            layout(HudTheme::Classic, 1.5),
            expected,
            "Classic must stay byte-identical at every DPI"
        );
    }

    #[test]
    fn modern_layout_scales_dip_by_scale() {
        assert_eq!(
            layout(HudTheme::Modern, 1.0),
            HudLayout {
                width: 372,
                height: 120,
                corner_radius: 10,
            }
        );
        assert_eq!(
            layout(HudTheme::Modern, 1.5),
            HudLayout {
                width: 558,
                height: 180,
                corner_radius: 15,
            }
        );
    }

    #[test]
    fn minimal_layout_scales_dip_by_scale() {
        assert_eq!(
            layout(HudTheme::Minimal, 1.0),
            HudLayout {
                width: 248,
                height: 44,
                corner_radius: 22,
            }
        );
        assert_eq!(
            layout(HudTheme::Minimal, 1.5),
            HudLayout {
                width: 372,
                height: 66,
                corner_radius: 33,
            }
        );
    }
}
