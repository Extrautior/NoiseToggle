use std::ptr::null_mut;

use windows::Win32::Graphics::Gdi::HDC;
use windows::Win32::Graphics::GdiPlus::{
    CompositingQualityHighQuality, FillModeAlternate, GdipAddPathArc, GdipClosePathFigure,
    GdipCreateFromHDC, GdipCreatePath, GdipCreatePen1, GdipCreateSolidFill, GdipDeleteBrush,
    GdipDeleteGraphics, GdipDeletePath, GdipDeletePen, GdipDrawPath, GdipFillEllipse, GdipFillPath,
    GdipSetCompositingQuality, GdipSetPixelOffsetMode, GdipSetSmoothingMode, GdiplusShutdown,
    GdiplusStartup, GdiplusStartupInput, GpBrush, GpGraphics, GpPath, GpPen, GpSolidFill,
    Ok as GDIP_OK, PixelOffsetMode, PixelOffsetModeHighQuality, SmoothingModeAntiAlias, Status,
    UnitPixel,
};

fn check(st: Status) -> Result<(), Status> {
    if st == GDIP_OK { Ok(()) } else { Err(st) }
}

pub struct Graphics {
    token: usize,
    graphics: *mut GpGraphics,
}

impl Graphics {
    pub fn clear(&self, argb: u32) -> Result<(), Status> {
        check(unsafe { windows::Win32::Graphics::GdiPlus::GdipGraphicsClear(self.graphics, argb) })
    }

    pub fn high_quality_compositing(&self) -> Result<(), Status> {
        check(unsafe { GdipSetCompositingQuality(self.graphics, CompositingQualityHighQuality) })
    }

    /// # Safety
    /// The HDC must remain valid and in scope until this graphics context is dropped.
    pub unsafe fn from_hdc(hdc: HDC) -> Result<Self, Status> {
        unsafe { Self::from_hdc_with_pixel_offset(hdc, PixelOffsetModeHighQuality) }
    }

    /// The HDC must remain valid until this graphics context is dropped.
    pub(crate) unsafe fn from_hdc_with_pixel_offset(
        hdc: HDC,
        pixel_offset: PixelOffsetMode,
    ) -> Result<Self, Status> {
        unsafe {
            let mut token = 0usize;
            let input = GdiplusStartupInput {
                GdiplusVersion: 1,
                ..Default::default()
            };
            check(GdiplusStartup(&mut token, &input, null_mut()))?;

            let mut graphics: *mut GpGraphics = null_mut();
            let st = GdipCreateFromHDC(hdc, &mut graphics);
            if st != GDIP_OK {
                GdiplusShutdown(token);
                return Err(st);
            }

            let st = check(GdipSetSmoothingMode(graphics, SmoothingModeAntiAlias))
                .and_then(|_| check(GdipSetPixelOffsetMode(graphics, pixel_offset)));

            if let Err(e) = st {
                GdipDeleteGraphics(graphics);
                GdiplusShutdown(token);
                return Err(e);
            }

            Ok(Self { token, graphics })
        }
    }

    pub fn text(&self, text: crate::graphics_text::Text<'_>) -> bool {
        use crate::graphics_text::{TextLayout, draw_text};
        unsafe { draw_text(self.graphics, text, TextLayout::Rectangle) }
    }

    pub fn text_ellipsized(&self, text: crate::graphics_text::Text<'_>) -> bool {
        use crate::graphics_text::{TextLayout, draw_text};
        unsafe { draw_text(self.graphics, text, TextLayout::EllipsizedRectangle) }
    }

    pub(crate) fn text_at_point(
        &self,
        text: crate::graphics_text::Text<'_>,
        right_aligned: bool,
    ) -> bool {
        use crate::graphics_text::{TextLayout, draw_text};
        unsafe { draw_text(self.graphics, text, TextLayout::Point { right_aligned }) }
    }

    pub fn fill_rounded(
        &self,
        argb: u32,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
    ) -> Result<(), Status> {
        unsafe {
            let path = rounded_path(x, y, w, h, radius)?;
            let brush = match solid_brush(argb) {
                Ok(brush) => brush,
                Err(e) => {
                    GdipDeletePath(path);
                    return Err(e);
                }
            };

            let st = GdipFillPath(self.graphics, brush, path);
            GdipDeleteBrush(brush);
            GdipDeletePath(path);
            check(st)
        }
    }

    pub fn stroke_rounded(
        &self,
        argb: u32,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
    ) -> Result<(), Status> {
        unsafe {
            let path = rounded_path(x, y, w, h, radius)?;
            let mut pen: *mut GpPen = null_mut();
            if let Err(e) = check(GdipCreatePen1(argb, 1.0, UnitPixel, &mut pen)) {
                GdipDeletePath(path);
                return Err(e);
            }

            let st = GdipDrawPath(self.graphics, pen, path);
            GdipDeletePen(pen);
            GdipDeletePath(path);
            check(st)
        }
    }

    pub fn fill_ellipse(&self, argb: u32, x: f32, y: f32, w: f32, h: f32) -> Result<(), Status> {
        unsafe {
            let brush = solid_brush(argb)?;
            let st = GdipFillEllipse(self.graphics, brush, x, y, w, h);
            GdipDeleteBrush(brush);
            check(st)
        }
    }
}

impl Drop for Graphics {
    fn drop(&mut self) {
        unsafe {
            if !self.graphics.is_null() {
                GdipDeleteGraphics(self.graphics);
            }
            GdiplusShutdown(self.token);
        }
    }
}

unsafe fn solid_brush(argb: u32) -> Result<*mut GpBrush, Status> {
    unsafe {
        let mut brush: *mut GpSolidFill = null_mut();
        check(GdipCreateSolidFill(argb, &mut brush))?;
        Ok(brush.cast())
    }
}

unsafe fn rounded_path(x: f32, y: f32, w: f32, h: f32, radius: f32) -> Result<*mut GpPath, Status> {
    unsafe {
        let mut path: *mut GpPath = null_mut();
        check(GdipCreatePath(FillModeAlternate, &mut path))?;

        let d = radius * 2.0;
        let right = x + w;
        let bottom = y + h;
        let arcs = [
            (x, y, 180.0f32),
            (right - d, y, 270.0f32),
            (right - d, bottom - d, 0.0f32),
            (x, bottom - d, 90.0f32),
        ];

        for (ax, ay, start) in arcs {
            if let Err(e) = check(GdipAddPathArc(path, ax, ay, d, d, start, 90.0)) {
                GdipDeletePath(path);
                return Err(e);
            }
        }

        if let Err(e) = check(GdipClosePathFigure(path)) {
            GdipDeletePath(path);
            return Err(e);
        }

        Ok(path)
    }
}
