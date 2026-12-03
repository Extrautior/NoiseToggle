use std::ptr::null_mut;

use windows::Win32::Graphics::Gdi::HDC;
use windows::Win32::Graphics::GdiPlus::{
    CompositingQualityHighQuality, FillModeAlternate, GdipAddPathArc, GdipClosePathFigure,
    GdipCreateBitmapFromScan0, GdipCreateFromHDC, GdipCreatePath, GdipCreatePen1,
    GdipCreateSolidFill, GdipDeleteBrush, GdipDeleteGraphics, GdipDeletePath, GdipDeletePen,
    GdipDisposeImage, GdipDrawArc, GdipDrawEllipse, GdipDrawLine, GdipDrawLines, GdipDrawPath,
    GdipDrawPolygon, GdipFillEllipse, GdipFillPath, GdipFillPolygon, GdipFillRectangle,
    GdipGetImageGraphicsContext, GdipSetCompositingQuality, GdipSetPenEndCap, GdipSetPenLineJoin,
    GdipSetPenStartCap, GdipSetPixelOffsetMode, GdipSetSmoothingMode, GdiplusShutdown,
    GdiplusStartup, GdiplusStartupInput, GpBitmap, GpBrush, GpGraphics, GpPath, GpPen, GpSolidFill,
    LineCapRound, LineJoinRound, Ok as GDIP_OK, PixelOffsetMode, PixelOffsetModeHighQuality,
    PointF, SmoothingModeAntiAlias, Status, UnitPixel,
};

fn check(st: Status) -> Result<(), Status> {
    if st == GDIP_OK { Ok(()) } else { Err(st) }
}

pub struct Graphics {
    token: usize,
    graphics: *mut GpGraphics,
    /// Backing GDI+ bitmap for `from_premultiplied_bits`; null for HDCs.
    image: *mut GpBitmap,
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

            Ok(Self {
                token,
                graphics,
                image: null_mut(),
            })
        }
    }

    /// Draws into caller-owned, top-down, premultiplied 32-bit BGRA pixels
    /// (`width * height * 4` bytes) with real per-pixel alpha, so shapes keep
    /// anti-aliased transparent edges (for `UpdateLayeredWindow`).
    ///
    /// # Safety
    /// `bits` must stay valid and unaliased until this context is dropped.
    pub unsafe fn from_premultiplied_bits(
        width: i32,
        height: i32,
        bits: *mut u8,
    ) -> Result<Self, Status> {
        // PixelFormat32bppPARGB.
        const PIXEL_FORMAT_32BPP_PARGB: i32 = 0x000E_200B;
        unsafe {
            let mut token = 0usize;
            let input = GdiplusStartupInput {
                GdiplusVersion: 1,
                ..Default::default()
            };
            check(GdiplusStartup(&mut token, &input, null_mut()))?;

            let mut image: *mut GpBitmap = null_mut();
            let st = GdipCreateBitmapFromScan0(
                width,
                height,
                width * 4,
                PIXEL_FORMAT_32BPP_PARGB,
                Some(bits),
                &mut image,
            );
            if st != GDIP_OK {
                GdiplusShutdown(token);
                return Err(st);
            }
            let mut graphics: *mut GpGraphics = null_mut();
            let st = check(GdipGetImageGraphicsContext(image.cast(), &mut graphics))
                .and_then(|_| check(GdipSetSmoothingMode(graphics, SmoothingModeAntiAlias)))
                .and_then(|_| check(GdipSetPixelOffsetMode(graphics, PixelOffsetModeHighQuality)));
            if let Err(e) = st {
                if !graphics.is_null() {
                    GdipDeleteGraphics(graphics);
                }
                GdipDisposeImage(image.cast());
                GdiplusShutdown(token);
                return Err(e);
            }
            Ok(Self {
                token,
                graphics,
                image,
            })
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

    /// Fills an axis-aligned rectangle.
    pub fn fill_rect(&self, argb: u32, x: f32, y: f32, w: f32, h: f32) -> Result<(), Status> {
        unsafe {
            let brush = solid_brush(argb)?;
            let st = GdipFillRectangle(self.graphics, brush, x, y, w, h);
            GdipDeleteBrush(brush);
            check(st)
        }
    }

    /// Strokes a single line with round caps at `width` pixels.
    pub fn stroke_line(
        &self,
        argb: u32,
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        width: f32,
    ) -> Result<(), Status> {
        unsafe {
            let pen = round_pen(argb, width)?;
            let st = GdipDrawLine(self.graphics, pen, x1, y1, x2, y2);
            GdipDeletePen(pen);
            check(st)
        }
    }

    /// Strokes an ellipse outline with round caps/joins at `width` pixels.
    pub fn stroke_ellipse(
        &self,
        argb: u32,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        width: f32,
    ) -> Result<(), Status> {
        unsafe {
            let pen = round_pen(argb, width)?;
            let st = GdipDrawEllipse(self.graphics, pen, x, y, w, h);
            GdipDeletePen(pen);
            check(st)
        }
    }

    /// Strokes an elliptical arc (`start`/`sweep` in degrees, clockwise from
    /// 3 o'clock) with round caps at `width` pixels.
    #[allow(clippy::too_many_arguments)]
    pub fn stroke_arc(
        &self,
        argb: u32,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        start: f32,
        sweep: f32,
        width: f32,
    ) -> Result<(), Status> {
        unsafe {
            let pen = round_pen(argb, width)?;
            let st = GdipDrawArc(self.graphics, pen, x, y, w, h, start, sweep);
            GdipDeletePen(pen);
            check(st)
        }
    }

    /// Strokes connected line segments (an open polyline) with round caps and
    /// joins. Fewer than two points is a no-op.
    pub fn stroke_polyline(
        &self,
        argb: u32,
        points: &[(f32, f32)],
        width: f32,
    ) -> Result<(), Status> {
        if points.len() < 2 {
            return Ok(());
        }
        unsafe {
            let mapped: Vec<PointF> = points.iter().map(|&(x, y)| PointF { X: x, Y: y }).collect();
            let pen = round_pen(argb, width)?;
            let st = GdipDrawLines(self.graphics, pen, mapped.as_ptr(), mapped.len() as i32);
            GdipDeletePen(pen);
            check(st)
        }
    }

    /// Strokes a closed polygon outline with round caps and joins. Fewer than
    /// three points is a no-op.
    pub fn stroke_polygon(
        &self,
        argb: u32,
        points: &[(f32, f32)],
        width: f32,
    ) -> Result<(), Status> {
        if points.len() < 3 {
            return Ok(());
        }
        unsafe {
            let mapped: Vec<PointF> = points.iter().map(|&(x, y)| PointF { X: x, Y: y }).collect();
            let pen = round_pen(argb, width)?;
            let st = GdipDrawPolygon(self.graphics, pen, mapped.as_ptr(), mapped.len() as i32);
            GdipDeletePen(pen);
            check(st)
        }
    }

    /// Fills a closed polygon. Fewer than three points is a no-op.
    pub fn fill_polygon(&self, argb: u32, points: &[(f32, f32)]) -> Result<(), Status> {
        if points.len() < 3 {
            return Ok(());
        }
        unsafe {
            let mapped: Vec<PointF> = points.iter().map(|&(x, y)| PointF { X: x, Y: y }).collect();
            let brush = solid_brush(argb)?;
            let st = GdipFillPolygon(
                self.graphics,
                brush,
                mapped.as_ptr(),
                mapped.len() as i32,
                FillModeAlternate,
            );
            GdipDeleteBrush(brush);
            check(st)
        }
    }

    /// Strokes a rounded rectangle outline at `width` pixels.
    #[allow(clippy::too_many_arguments)]
    pub fn stroke_rounded_with(
        &self,
        argb: u32,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        width: f32,
    ) -> Result<(), Status> {
        unsafe {
            let path = rounded_path(x, y, w, h, radius)?;
            let pen = match round_pen(argb, width) {
                Ok(pen) => pen,
                Err(e) => {
                    GdipDeletePath(path);
                    return Err(e);
                }
            };
            let st = GdipDrawPath(self.graphics, pen, path);
            GdipDeletePen(pen);
            GdipDeletePath(path);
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
            if !self.image.is_null() {
                GdipDisposeImage(self.image.cast());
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

unsafe fn round_pen(argb: u32, width: f32) -> Result<*mut GpPen, Status> {
    unsafe {
        let mut pen: *mut GpPen = null_mut();
        check(GdipCreatePen1(argb, width, UnitPixel, &mut pen))?;
        let _ = GdipSetPenStartCap(pen, LineCapRound);
        let _ = GdipSetPenEndCap(pen, LineCapRound);
        let _ = GdipSetPenLineJoin(pen, LineJoinRound);
        Ok(pen)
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
