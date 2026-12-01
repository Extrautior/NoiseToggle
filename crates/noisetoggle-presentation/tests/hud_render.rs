#![cfg(windows)]

use std::env;
use std::ffi::c_void;
use std::fs;
use std::mem::size_of;
use std::path::PathBuf;
use std::ptr::null_mut;
use std::slice;

use noisetoggle_presentation::graphics_shapes::Graphics;
use noisetoggle_presentation::hud_paint;
use noisetoggle_presentation::hud_window::{HUD_HEIGHT, HUD_WIDTH, HudModel};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, GdiFlush, HBITMAP, HDC, HGDIOBJ, SelectObject,
};

const SURFACE: [u8; 3] = [30, 30, 32];
const ACCENT: [u8; 3] = [96, 205, 255];
const QUIET: [u8; 3] = [64, 64, 68];
const RENDER_DIR_ENV: &str = "NOISETOGGLE_TEST_RENDER_DIR";

struct Raster {
    // Top-down, 32-bit BGRA pixels, one DWORD per pixel.
    pixels: Vec<u8>,
}

impl Raster {
    fn paint(model: &HudModel) -> Self {
        unsafe {
            let dc = CreateCompatibleDC(None);
            assert!(!dc.is_invalid(), "CreateCompatibleDC failed");

            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: HUD_WIDTH,
                    biHeight: -HUD_HEIGHT,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    biSizeImage: (HUD_WIDTH * HUD_HEIGHT * 4) as u32,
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
            hud_paint::paint(&graphics, model);
            drop(graphics);

            let _ = GdiFlush();
            let pixels =
                slice::from_raw_parts(dib.bits, (HUD_WIDTH * HUD_HEIGHT * 4) as usize).to_vec();
            Self { pixels }
        }
    }

    fn rgb(&self, x: i32, y: i32) -> [u8; 3] {
        assert!(
            (0..HUD_WIDTH).contains(&x) && (0..HUD_HEIGHT).contains(&y),
            "pixel coordinate ({x}, {y}) is outside the HUD"
        );
        let offset = ((y * HUD_WIDTH + x) * 4) as usize;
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

struct Case {
    name: &'static str,
    model: HudModel,
    volume_color: [u8; 3],
    signal_color: [u8; 3],
}

#[test]
fn painted_hud_has_expected_colors_for_browsing_adjusting_and_no_channels() {
    let cases = [
        Case {
            name: "browsing",
            model: HudModel {
                channel: "Game".into(),
                mix: "Personal Mix".into(),
                volume: rust_decimal::Decimal::new(50, 2),
                peak: 0.5,
                adjusting: false,
                selected_index: 0,
                channel_count: 3,
                active_count: 2,
                status: String::new(),
            },
            volume_color: ACCENT,
            signal_color: ACCENT,
        },
        Case {
            name: "adjusting",
            model: HudModel {
                channel: "Mic".into(),
                mix: "Personal Mix".into(),
                volume: rust_decimal::Decimal::new(64, 2),
                peak: 0.75,
                adjusting: true,
                selected_index: 1,
                channel_count: 3,
                active_count: 2,
                status: String::new(),
            },
            volume_color: ACCENT,
            signal_color: ACCENT,
        },
        Case {
            name: "no_channels",
            model: HudModel::default(),
            volume_color: QUIET,
            signal_color: QUIET,
        },
    ];

    for case in cases {
        let raster = Raster::paint(&case.model);
        assert_sample(&raster, case.name, "background", 16, 90, SURFACE);
        assert_sample(&raster, case.name, "accent strip", 1, 82, ACCENT);
        assert_sample(
            &raster,
            case.name,
            "volume track",
            40,
            97,
            case.volume_color,
        );
        assert_sample(
            &raster,
            case.name,
            "signal meter",
            100,
            121,
            case.signal_color,
        );
        dump_ppm_if_requested(case.name, &raster);
    }
}

fn assert_sample(raster: &Raster, case: &str, sample: &str, x: i32, y: i32, expected: [u8; 3]) {
    let actual = raster.rgb(x, y);
    assert_eq!(actual, expected, "{case}: {sample} pixel at ({x}, {y})");
}

fn dump_ppm_if_requested(case: &str, raster: &Raster) {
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

    let path = dir.join(format!("hud_{case}.ppm"));
    let header = format!("P6\n{HUD_WIDTH} {HUD_HEIGHT}\n255\n");
    let mut ppm = Vec::with_capacity(header.len() + (HUD_WIDTH * HUD_HEIGHT * 3) as usize);
    ppm.extend_from_slice(header.as_bytes());
    for pixel in raster.pixels.as_chunks::<4>().0 {
        ppm.extend_from_slice(&[pixel[2], pixel[1], pixel[0]]);
    }
    fs::write(&path, ppm)
        .unwrap_or_else(|error| panic!("could not write {}: {error}", path.display()));
}
