use std::cell::RefCell;
use std::rc::Rc;

use image::{imageops::FilterType, Rgba, RgbaImage};
use windows::Win32::Foundation::{HANDLE, HWND};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Source resolution used when rasterizing an HICON before Lanczos downscale.
/// Higher values produce smoother anti-aliased edges at the display size.
const RASTER_SIZE: i32 = 256;

/// Finished pixels for one window's icon at one display size.
struct IconArt {
    size: i32,
    /// True when the window was asked for its own icon, which it may change.
    asked_window: bool,
    /// None when no usable icon was found.
    pixels: Option<Rc<RgbaImage>>,
}

/// Keeps a window's finished icon so moving the selection does not rasterize
/// and resample every icon again. Clones share the same pixels, and holding
/// pixels (not an `HICON`) means nothing here can outlive a destroyed handle.
#[derive(Clone, Default)]
pub struct IconArtCache(Rc<RefCell<Option<IconArt>>>);

impl IconArtCache {
    /// The finished icon, prepared only on first use or when `size` changed.
    pub unsafe fn pixels(&self, cached: HICON, hwnd: HWND, size: i32) -> Option<Rc<RgbaImage>> {
        if let Some(art) = self.0.borrow().as_ref().filter(|art| art.size == size) {
            return art.pixels.clone();
        }

        // Not borrowed here: asking the window can run our hooks re-entrantly.
        let (icon, asked_window) = pick_icon_for_draw(cached, hwnd);
        let pixels = scaled_icon_pixels(icon, size).map(Rc::new);
        *self.0.borrow_mut() = Some(IconArt {
            size,
            asked_window,
            pixels: pixels.clone(),
        });
        pixels
    }

    /// Forget art that depended on the window's answer, so an app that changed
    /// its icon is asked again the next time the switcher opens.
    pub fn forget_window_answer(&self) {
        let mut art = self.0.borrow_mut();
        if art.as_ref().is_some_and(|a| a.asked_window) {
            *art = None;
        }
    }
}

/// Pick the sharpest icon source: high-res cached jumbo icons for normal apps,
/// small window-specific icons for games that would otherwise stamp tiny in a
/// corner. The flag is true when the window itself was asked for an icon.
unsafe fn pick_icon_for_draw(cached: HICON, hwnd: HWND) -> (HICON, bool) {
    if cached.0.is_null() {
        return (crate::windows_enum::get_window_icon_for_display(hwnd), true);
    }

    let cm = icon_max_dimension(cached);
    if cm == 0 {
        let window = crate::windows_enum::get_window_icon_for_display(hwnd);
        if window.0.is_null() || icon_max_dimension(window) == 0 {
            return (cached, true);
        }
        return (window, true);
    }

    // Only query WM_GETICON when we might actually prefer the window's own
    // icon (small cached handle, or tiny artwork stamped inside a jumbo icon).
    // Skipping WM_GETICON for normal sharp jumbo icons avoids cross-thread
    // stalls against fullscreen or busy windows.
    let need_window_icon = if cm > 128 {
        icon_content_is_tiny(cached, RASTER_SIZE)
    } else {
        cm <= 64
    };
    if !need_window_icon {
        return (cached, false);
    }

    let window = crate::windows_enum::get_window_icon_for_display(hwnd);
    if window.0.is_null() {
        return (cached, true);
    }

    let wm = icon_max_dimension(window);
    if wm == 0 {
        return (cached, true);
    }

    if wm <= 48 {
        return (window, true);
    }

    (cached, true)
}

/// Rasterize an HICON to RGBA, then resize with Lanczos to the display size.
unsafe fn scaled_icon_pixels(icon: HICON, size: i32) -> Option<RgbaImage> {
    if icon.0.is_null() || size <= 0 {
        return None;
    }

    let source = rasterize_icon(icon, size)?;
    if source.width() == size as u32 && source.height() == size as u32 {
        Some(source)
    } else {
        Some(image::imageops::resize(
            &source,
            size as u32,
            size as u32,
            FilterType::Lanczos3,
        ))
    }
}

/// Upscale only when the native handle is smaller than the raster target.
unsafe fn scaled_icon_handle(icon: HICON, target: i32) -> (HICON, bool) {
    let native = icon_max_dimension(icon) as i32;
    if native >= target {
        return (icon, false);
    }
    match CopyImage(
        HANDLE(icon.0 as *mut _),
        IMAGE_ICON,
        target,
        target,
        LR_DEFAULTCOLOR,
    ) {
        Ok(scaled) if !scaled.is_invalid() => (HICON(scaled.0 as *mut _), true),
        _ => (icon, false),
    }
}

unsafe fn rasterize_icon(icon: HICON, display_size: i32) -> Option<RgbaImage> {
    let native = icon_max_dimension(icon) as i32;
    let raster_size = if native >= RASTER_SIZE {
        RASTER_SIZE
    } else if native >= display_size {
        native.max(1)
    } else {
        display_size
    };

    let (draw_icon, owned) = scaled_icon_handle(icon, raster_size);
    let result = rasterize_icon_handle(draw_icon, raster_size);

    if owned {
        let _ = DestroyIcon(draw_icon);
    }

    result.map(|img| normalize_icon_content(&img, raster_size as u32))
}

unsafe fn icon_max_dimension(icon: HICON) -> u32 {
    if icon.0.is_null() {
        return 0;
    }
    let mut info = ICONINFO::default();
    if GetIconInfo(icon, &mut info).is_err() {
        return 0;
    }
    let dim = icon_bitmap_max_dimension(info.hbmColor).max(icon_bitmap_max_dimension(info.hbmMask));
    if !info.hbmColor.is_invalid() {
        let _ = DeleteObject(info.hbmColor.into());
    }
    if !info.hbmMask.is_invalid() {
        let _ = DeleteObject(info.hbmMask.into());
    }
    dim
}

unsafe fn icon_bitmap_max_dimension(hbm: HBITMAP) -> u32 {
    if hbm.is_invalid() {
        return 0;
    }
    let mut bm = BITMAP::default();
    let got = GetObjectW(
        hbm.into(),
        std::mem::size_of::<BITMAP>() as i32,
        Some(&mut bm as *mut _ as *mut _),
    );
    if got == 0 {
        return 0;
    }
    bm.bmWidth.unsigned_abs().max(bm.bmHeight.unsigned_abs())
}

unsafe fn icon_content_is_tiny(icon: HICON, raster: i32) -> bool {
    let Some(img) = rasterize_icon_handle(icon, raster) else {
        return false;
    };
    let (min_x, min_y, max_x, max_y) = content_bounds(&img);
    if max_x <= min_x {
        return true;
    }
    let w = max_x - min_x + 1;
    let h = max_y - min_y + 1;
    (w.max(h) as f32) < (raster as f32 * 0.45)
}

unsafe fn rasterize_icon_handle(icon: HICON, size: i32) -> Option<RgbaImage> {
    let screen = GetDC(None);
    if screen.is_invalid() {
        return None;
    }
    let mem_dc = CreateCompatibleDC(Some(screen));
    if mem_dc.is_invalid() {
        ReleaseDC(None, screen);
        return None;
    }

    let bi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            biHeight: -size,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let dib = CreateDIBSection(Some(mem_dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0);
    let dib = match dib {
        Ok(b) if !bits.is_null() => b,
        _ => {
            let _ = DeleteDC(mem_dc);
            ReleaseDC(None, screen);
            return None;
        }
    };

    let old = SelectObject(mem_dc, dib.into());
    std::ptr::write_bytes(bits as *mut u8, 0, (size as usize) * (size as usize) * 4);
    let _ = DrawIconEx(mem_dc, 0, 0, icon, size, size, 0, None, DI_NORMAL);
    let _ = GdiFlush();

    let pixel_count = (size as usize) * (size as usize);
    let raw = std::slice::from_raw_parts(bits as *const u32, pixel_count);
    let mut rgba = Vec::with_capacity(pixel_count * 4);
    for &p in raw {
        // GDI 32-bit DIB pixels are BGRA in memory (little-endian u32).
        rgba.push(((p >> 16) & 0xff) as u8); // R
        rgba.push(((p >> 8) & 0xff) as u8);  // G
        rgba.push((p & 0xff) as u8);         // B
        rgba.push(((p >> 24) & 0xff) as u8); // A
    }

    // GDI often leaves the alpha byte at 0 even for visible icon pixels.
    if !rgba.chunks_exact(4).any(|px| px[3] > 0) {
        for px in rgba.chunks_exact_mut(4) {
            if px[0] | px[1] | px[2] != 0 {
                px[3] = 255;
            }
        }
    }

    SelectObject(mem_dc, old);
    let _ = DeleteObject(dib.into());
    let _ = DeleteDC(mem_dc);
    ReleaseDC(None, screen);

    RgbaImage::from_raw(size as u32, size as u32, rgba)
}

/// Crop to visible pixels and scale the artwork to fill the square slot.
fn normalize_icon_content(img: &RgbaImage, size: u32) -> RgbaImage {
    let (min_x, min_y, max_x, max_y) = content_bounds(img);
    if max_x <= min_x || max_y <= min_y {
        return image::imageops::resize(img, size, size, FilterType::Lanczos3);
    }

    let w = max_x - min_x + 1;
    let h = max_y - min_y + 1;
    let content_max = w.max(h);
    let canvas_max = img.width().max(img.height());

    // Only upscale artwork that is genuinely tiny inside the raster (games).
    // Icons with normal padding should keep the high-res Lanczos downscale path.
    if content_max as f32 >= canvas_max as f32 * 0.45 {
        return img.clone();
    }

    let cropped = image::imageops::crop_imm(img, min_x, min_y, w, h).to_image();
    let side = w.max(h).max(1);
    let mut square = RgbaImage::new(side, side);
    let ox = ((side - w) / 2) as i64;
    let oy = ((side - h) / 2) as i64;
    image::imageops::overlay(&mut square, &cropped, ox, oy);

    let scaled = image::imageops::resize(&square, size, size, FilterType::Lanczos3);
    let mut canvas = RgbaImage::new(size, size);
    image::imageops::overlay(&mut canvas, &scaled, 0, 0);
    canvas
}

fn content_bounds(img: &RgbaImage) -> (u32, u32, u32, u32) {
    let mut min_x = u32::MAX;
    let mut min_y = u32::MAX;
    let mut max_x = 0u32;
    let mut max_y = 0u32;

    for y in 0..img.height() {
        for x in 0..img.width() {
            let Rgba([r, g, b, a]) = *img.get_pixel(x, y);
            if a > 16 || (r | g | b) > 16 {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }

    if max_x < min_x {
        (0, 0, 0, 0)
    } else {
        (min_x, min_y, max_x, max_y)
    }
}

/// Porter-Duff "over" composite of an unpremultiplied RGBA icon onto a
/// premultiplied-ARGB destination.
pub fn blend_rgba_over_premult(
    dest: &mut [u32],
    dest_w: i32,
    dest_h: i32,
    x: i32,
    y: i32,
    icon: &RgbaImage,
) {
    let iw = icon.width() as i32;
    let ih = icon.height() as i32;

    for dy in 0..ih {
        let dest_y = y + dy;
        if dest_y < 0 || dest_y >= dest_h {
            continue;
        }
        for dx in 0..iw {
            let dest_x = x + dx;
            if dest_x < 0 || dest_x >= dest_w {
                continue;
            }

            let Rgba([sr, sg, sb, sa]) = *icon.get_pixel(dx as u32, dy as u32);
            if sa == 0 {
                continue;
            }

            let idx = (dest_y * dest_w + dest_x) as usize;
            let dp = dest[idx];
            let da = ((dp >> 24) & 0xff) as f32 / 255.0;
            let dr = ((dp >> 16) & 0xff) as f32;
            let dg = ((dp >> 8) & 0xff) as f32;
            let db = (dp & 0xff) as f32;

            let sa_f = sa as f32 / 255.0;
            let inv_sa = 1.0 - sa_f;

            // Unpremultiply destination for the blend, then re-premultiply.
            let (dr_u, dg_u, db_u) = if da > 0.0 {
                (dr / da, dg / da, db / da)
            } else {
                (0.0, 0.0, 0.0)
            };

            let sr_f = sr as f32;
            let sg_f = sg as f32;
            let sb_f = sb as f32;

            let out_a = sa_f + da * inv_sa;
            if out_a <= 0.0 {
                continue;
            }

            let out_r = (sr_f * sa_f + dr_u * da * inv_sa) / out_a;
            let out_g = (sg_f * sa_f + dg_u * da * inv_sa) / out_a;
            let out_b = (sb_f * sa_f + db_u * da * inv_sa) / out_a;

            let a = (out_a * 255.0).round().clamp(0.0, 255.0) as u32;
            let r = (out_r * out_a).round().clamp(0.0, 255.0) as u32;
            let g = (out_g * out_a).round().clamp(0.0, 255.0) as u32;
            let b = (out_b * out_a).round().clamp(0.0, 255.0) as u32;

            dest[idx] = (a << 24) | (r << 16) | (g << 8) | b;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: i32 = 80;

    fn canvas() -> Vec<u32> {
        vec![0xEB1D_1D1D; (W * W) as usize]
    }

    #[test]
    fn cached_icon_draws_the_same_pixels_as_a_fresh_one() {
        unsafe {
            let icon = LoadIconW(None, IDI_APPLICATION).unwrap();
            let cache = IconArtCache::default();
            for size in [64, 48, 64] {
                let mut fresh = canvas();
                let pixels = scaled_icon_pixels(icon, size).unwrap();
                blend_rgba_over_premult(&mut fresh, W, W, 8, 8, &pixels);
                assert!(fresh != canvas());

                for _ in 0..2 {
                    let mut drawn = canvas();
                    let pixels = cache.pixels(icon, HWND::default(), size).unwrap();
                    blend_rgba_over_premult(&mut drawn, W, W, 8, 8, &pixels);
                    assert!(drawn == fresh);
                }
            }
        }
    }

    #[test]
    fn only_answers_from_the_window_are_forgotten() {
        for asked_window in [false, true] {
            let cache = IconArtCache::default();
            *cache.0.borrow_mut() = Some(IconArt {
                size: 64,
                asked_window,
                pixels: None,
            });
            cache.clone().forget_window_answer();
            assert_eq!(cache.0.borrow().is_none(), asked_window);
        }
    }
}
