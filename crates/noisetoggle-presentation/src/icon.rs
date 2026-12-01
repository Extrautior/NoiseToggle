//! Win32 ICO loader: resolution-aware HICON creation with C# application-icon fallback.
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, DestroyIcon, GetSystemMetrics, HICON, IDI_APPLICATION, IMAGE_FLAGS,
    LoadIconW, SM_CXSMICON, SM_CYSMICON,
};

#[derive(Clone, Copy)]
struct Entry {
    width: u32,
    height: u32,
    offset: u32,
    size: u32,
}

fn rd16(b: &[u8], o: usize) -> Option<u16> {
    let s = b.get(o..o.checked_add(2)?)?;
    Some(u16::from_le_bytes([s[0], s[1]]))
}
fn rd32(b: &[u8], o: usize) -> Option<u32> {
    let s = b.get(o..o.checked_add(4)?)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn parse_dir(bytes: &[u8]) -> Option<Vec<Entry>> {
    if rd16(bytes, 0)? != 0 || rd16(bytes, 2)? != 1 {
        return None;
    }
    let count = rd16(bytes, 4)? as usize;
    if count == 0 {
        return None;
    }
    if 6usize.checked_add(count.checked_mul(16)?)? > bytes.len() {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let base = 6 + i * 16;
        let w = if bytes[base] == 0 {
            256
        } else {
            bytes[base] as u32
        };
        let h = if bytes[base + 1] == 0 {
            256
        } else {
            bytes[base + 1] as u32
        };
        let (size, offset) = (rd32(bytes, base + 8)?, rd32(bytes, base + 12)?);
        let stop = (offset as usize).checked_add(size as usize)?;
        if size != 0 && stop <= bytes.len() {
            out.push(Entry {
                width: w,
                height: h,
                offset,
                size,
            });
        }
    }
    if out.is_empty() { None } else { Some(out) }
}

fn select_closest(entries: &[Entry], target: u32) -> Option<usize> {
    let mut best: Option<(u64, usize)> = None;
    for (i, e) in entries.iter().enumerate() {
        let d = (e.width as i64 - target as i64).unsigned_abs()
            + (e.height as i64 - target as i64).unsigned_abs();
        if best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, i));
        }
    }
    best.map(|(_, i)| i)
}

pub struct AppIcon {
    hicon: HICON,
    owned: bool,
}

impl AppIcon {
    pub fn load(bytes: &[u8]) -> Self {
        Self::from_ico(bytes).unwrap_or_else(Self::fallback)
    }
    fn from_ico(bytes: &[u8]) -> Option<Self> {
        let entries = parse_dir(bytes)?;
        let (sx, sy) = unsafe { (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON)) };
        let target = if sx > 0 { sx as u32 } else { 16 };
        let e = entries[select_closest(&entries, target)?];
        let cx = if sx > 0 { sx } else { e.width as i32 };
        let cy = if sy > 0 { sy } else { e.height as i32 };
        let start = e.offset as usize;
        let data = bytes.get(start..start.checked_add(e.size as usize)?)?;
        let hicon =
            unsafe { CreateIconFromResourceEx(data, true, 0x0003_0000, cx, cy, IMAGE_FLAGS(0)) }
                .ok()?;
        Some(Self { hicon, owned: true })
    }
    fn fallback() -> Self {
        let hicon = unsafe { LoadIconW(None, IDI_APPLICATION) }.unwrap_or_default();
        Self {
            hicon,
            owned: false,
        }
    }
    pub fn handle(&self) -> HICON {
        self.hicon
    }
}

impl Drop for AppIcon {
    fn drop(&mut self) {
        if self.owned && !self.hicon.is_invalid() {
            unsafe {
                let _ = DestroyIcon(self.hicon);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const fn e(w: u32, h: u32) -> Entry {
        Entry {
            width: w,
            height: h,
            offset: 0,
            size: 1,
        }
    }

    #[test]
    fn selects_closest_to_small() {
        let v = [e(32, 32), e(16, 16), e(48, 48), e(256, 256)];
        assert_eq!(select_closest(&v, 16), Some(1));
        assert_eq!(select_closest(&v, 24), Some(0));
    }

    #[test]
    fn handles_empty_and_ties() {
        assert_eq!(select_closest(&[], 16), None);
        let v = [e(10, 10), e(100, 100)];
        assert_eq!(select_closest(&v, 50), Some(0));
    }
}
