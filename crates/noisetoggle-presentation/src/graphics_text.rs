use windows::Win32::Graphics::GdiPlus::{
    FontStyleBold, FontStyleRegular, GdipCreateFont, GdipCreateFontFamilyFromName,
    GdipCreateSolidFill, GdipCreateStringFormat, GdipDeleteBrush, GdipDeleteFont,
    GdipDeleteFontFamily, GdipDeleteStringFormat, GdipDrawString, GdipMeasureString,
    GdipSetStringFormatAlign, GdipSetStringFormatFlags, GdipSetStringFormatLineAlign,
    GdipSetStringFormatTrimming, GdipSetTextRenderingHint, GpBrush, GpFont, GpFontFamily,
    GpGraphics, GpSolidFill, GpStringFormat, RectF, StringAlignment,
    StringFormatFlagsMeasureTrailingSpaces, StringFormatFlagsNoFitBlackBox,
    StringFormatFlagsNoWrap, StringTrimmingEllipsisCharacter, TextRenderingHintAntiAliasGridFit,
    UnitPoint,
};
use windows::core::PCWSTR;

fn create_family(name: &str) -> Option<*mut GpFontFamily> {
    let mut candidates: [&str; 5] = [
        "",
        "Segoe UI Variable Display",
        "Segoe UI",
        "Arial",
        "Sans Serif",
    ];
    candidates[0] = name;
    for cand in candidates.iter().filter(|c| !c.is_empty()) {
        let wide: Vec<u16> = cand.encode_utf16().chain(std::iter::once(0)).collect();
        let mut fam: *mut GpFontFamily = std::ptr::null_mut();
        let status = unsafe {
            GdipCreateFontFamilyFromName(PCWSTR(wide.as_ptr()), std::ptr::null_mut(), &mut fam)
        };
        if status.0 == 0 {
            return Some(fam);
        }
    }
    None
}

pub struct Text<'a> {
    pub content: &'a str,
    pub font: &'a str,
    pub points: f32,
    pub bold: bool,
    pub argb: u32,
    pub bounds: RectF,
    pub horizontal: StringAlignment,
    pub vertical: StringAlignment,
}

pub(crate) enum TextLayout {
    Rectangle,
    EllipsizedRectangle,
    Point { right_aligned: bool },
}

pub(crate) unsafe fn draw_text(g: *mut GpGraphics, text: Text<'_>, layout: TextLayout) -> bool {
    if g.is_null() || text.points <= 0.0 {
        return false;
    }
    unsafe {
        let family = match create_family(text.font) {
            Some(f) => f,
            None => return false,
        };
        let style = if text.bold {
            FontStyleBold
        } else {
            FontStyleRegular
        };
        let mut fnt: *mut GpFont = std::ptr::null_mut();
        if GdipCreateFont(family, text.points, style.0, UnitPoint, &mut fnt).0 != 0 {
            GdipDeleteFontFamily(family);
            return false;
        }
        let wide: Vec<u16> = text.content.encode_utf16().collect();
        let value = PCWSTR(wide.as_ptr());
        let len = wide.len() as i32;
        let mut bounds = text.bounds;
        let mut sf: *mut GpStringFormat = std::ptr::null_mut();
        let _ = GdipSetTextRenderingHint(g, TextRenderingHintAntiAliasGridFit);
        match layout {
            TextLayout::Point { right_aligned } => {
                bounds.Width = 0.0;
                bounds.Height = 0.0;
                if right_aligned {
                    let mut measured = RectF::default();
                    if GdipMeasureString(
                        g,
                        value,
                        len,
                        fnt,
                        &RectF::default(),
                        std::ptr::null(),
                        &mut measured,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    )
                    .0 == 0
                    {
                        bounds.X -= measured.Width;
                    }
                }
            }
            TextLayout::Rectangle | TextLayout::EllipsizedRectangle => {
                if GdipCreateStringFormat(0, 0, &mut sf).0 == 0 {
                    let flags = if matches!(layout, TextLayout::EllipsizedRectangle) {
                        let _ = GdipSetStringFormatTrimming(sf, StringTrimmingEllipsisCharacter);
                        StringFormatFlagsNoWrap.0
                    } else {
                        StringFormatFlagsNoWrap.0
                            | StringFormatFlagsNoFitBlackBox.0
                            | StringFormatFlagsMeasureTrailingSpaces.0
                    };
                    let _ = GdipSetStringFormatFlags(sf, flags);
                    let _ = GdipSetStringFormatAlign(sf, text.horizontal);
                    let _ = GdipSetStringFormatLineAlign(sf, text.vertical);
                }
            }
        }

        let mut ok = false;
        let mut brush: *mut GpSolidFill = std::ptr::null_mut();
        if GdipCreateSolidFill(text.argb, &mut brush).0 == 0 {
            ok = GdipDrawString(g, value, len, fnt, &bounds, sf, brush as *mut GpBrush).0 == 0;
            GdipDeleteBrush(brush as *mut GpBrush);
        }
        if !sf.is_null() {
            GdipDeleteStringFormat(sf);
        }
        GdipDeleteFont(fnt);
        GdipDeleteFontFamily(family);
        ok
    }
}
