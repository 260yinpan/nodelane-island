use crate::Error;
use windows::{
    Win32::{Graphics::Gdi::*, UI::WindowsAndMessaging::*},
    core::Owned,
};

// Notification-area artwork: a 14 × 6 capsule within the 16px small icon.
// Snap the two flat edges to physical pixels to keep the 1px stroke intact at fractional DPI.
fn pixel(size: f32, x: usize, y: usize) -> u32 {
    let half_width = size * (7.0 / 16.0);
    let top = (size * (5.0 / 16.0)).round();
    let bottom = (size * (11.0 / 16.0)).round();
    let height = (bottom - top).max(1.0);
    let radius = height * 0.5;
    let dx = (x as f32 + 0.5 - size * 0.5).abs() - (half_width - radius);
    let dy = y as f32 + 0.5 - (top + radius);
    let distance = dx.max(0.0).hypot(dy) - radius;
    let coverage = (0.5 - distance).clamp(0.0, 1.0);
    if coverage == 0.0 {
        return 0;
    }
    let inside = (-0.5 - distance).clamp(0.0, 1.0);
    let from_top = ((y as f32 - top) / (height - 1.0).max(1.0)).clamp(0.0, 1.0);
    let highlight = 132.0 + (84.0 - 132.0) * from_top;
    // CreateIconIndirect takes straight BGRA. DrawIconEx applies coverage at composition.
    let gray = ((coverage - inside) / coverage * highlight).round() as u8;
    u32::from_le_bytes([gray, gray, gray, (coverage * 255.0).round() as u8])
}

pub(super) fn dib(width: i32, height: i32) -> Result<(Owned<HBITMAP>, *mut u32), Error> {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = std::ptr::null_mut();
    // SAFETY: The top-down 32-bit DIB allocates its own DWORD-aligned backing
    // store. Its address remains valid until the owned HBITMAP is deleted.
    let bitmap = unsafe {
        Owned::new(CreateDIBSection(
            None,
            &info,
            DIB_RGB_COLORS,
            &mut bits,
            None,
            0,
        )?)
    };
    Ok((bitmap, bits.cast()))
}

pub(super) fn create(size: i32) -> Result<Owned<HICON>, Error> {
    if !(1..=i32::from(u16::MAX)).contains(&size) {
        return Err(Error::Check("invalid notification icon size"));
    }
    let (color, pixels) = dib(size, size)?;
    let side = size as usize;
    // CreateBitmap requires WORD-aligned scanlines for the one-bit AND mask.
    let stride = side.div_ceil(16) * 2;
    let mut mask = vec![0u8; stride * side];
    for y in 0..side {
        for x in 0..side {
            let bgra = pixel(size as f32, x, y);
            // SAFETY: The DIB has exactly side rows of side writable DWORDs,
            // is not selected into a DC and stays owned throughout initialization.
            unsafe { pixels.add(y * side + x).write(bgra) };
            if bgra >> 24 == 0 {
                mask[y * stride + x / 8] |= 0x80 >> (x % 8);
            }
        }
    }
    // SAFETY: CreateBitmap copies all WORD-aligned rows. CreateIconIndirect
    // copies both bitmaps, so their guards can drop immediately and the returned
    // unique HICON is released by Owned<HICON> (DestroyIcon).
    unsafe {
        let mono = CreateBitmap(size, size, 1, 1, Some(mask.as_ptr().cast()));
        if mono.is_invalid() {
            return Err(Error::Check("failed to create notification icon mask"));
        }
        let mono = Owned::new(mono);
        Ok(Owned::new(CreateIconIndirect(&ICONINFO {
            fIcon: true.into(),
            hbmColor: *color,
            hbmMask: *mono,
            ..Default::default()
        })?))
    }
}
