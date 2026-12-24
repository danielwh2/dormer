use scene_ir::{DisplayList, SceneNode};
#[cfg(target_os = "macos")]
use scene_ir::{DisplayItem, LinearGradient, Rect, Rgba};

#[derive(Debug, Clone)]
pub struct FrameBuffer {
    pub width: u32,
    pub height: u32,
    /// Tight RGBA bytes (width * height * 4).
    pub rgba: Vec<u8>,
}

pub fn pixel_diff_ratio(a: &FrameBuffer, b: &FrameBuffer, threshold: f32) -> f32 {
    if a.width != b.width || a.height != b.height || a.rgba.len() != b.rgba.len() || a.rgba.is_empty() {
        return 1.0;
    }
    let tol = (threshold.clamp(0.0, 1.0) * 255.0) as i32;
    let total = (a.width as usize) * (a.height as usize);
    let mut diff = 0usize;
    for i in (0..a.rgba.len()).step_by(4) {
        let dr = (a.rgba[i] as i32 - b.rgba[i] as i32).abs();
        let dg = (a.rgba[i + 1] as i32 - b.rgba[i + 1] as i32).abs();
        let db = (a.rgba[i + 2] as i32 - b.rgba[i + 2] as i32).abs();
        let da = (a.rgba[i + 3] as i32 - b.rgba[i + 3] as i32).abs();
        if dr > tol || dg > tol || db > tol || da > tol {
            diff += 1;
        }
    }
    (diff as f32 / total as f32 * 10000.0).round() / 10000.0
}

#[cfg(feature = "raster")]
pub fn encode_png(buf: &FrameBuffer) -> Result<Vec<u8>, String> {
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write;

    let w = buf.width as usize;
    let h = buf.height as usize;
    let mut raw = Vec::with_capacity(h * (1 + w * 3));
    for y in 0..h {
        raw.push(0); // PNG filter None for fastest encoding
        let row = &buf.rgba[y * w * 4..(y + 1) * w * 4];
        for px in row.chunks_exact(4) {
            raw.push(px[0]);
            raw.push(px[1]);
            raw.push(px[2]);
        }
    }
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
    enc.write_all(&raw).map_err(|e| e.to_string())?;
    let idat = enc.finish().map_err(|e| e.to_string())?;

    let mut out = Vec::with_capacity(idat.len() + 64);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&buf.width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&buf.height.to_be_bytes());
    ihdr[8] = 8;
    ihdr[9] = 2; // RGB8
    write_chunk(&mut out, b"IHDR", &ihdr);
    write_chunk(&mut out, b"sRGB", &[0]);
    write_chunk(&mut out, b"IDAT", &idat);
    write_chunk(&mut out, b"IEND", &[]);
    Ok(out)
}

#[cfg(feature = "raster")]
fn write_chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(tag);
    out.extend_from_slice(data);
    let mut crc: u32 = 0xffff_ffff;
    for &b in tag.iter().chain(data.iter()) {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
        }
    }
    out.extend_from_slice(&(!crc).to_be_bytes());
}

#[cfg(target_os = "macos")]
mod macos {
    use super::*;
    use core_foundation::attributed_string::CFMutableAttributedString;
    use core_foundation::base::{CFRange, TCFType};
    use core_foundation::string::CFString;
    use core_graphics::base::kCGImageAlphaPremultipliedLast;
    use core_graphics::color_space::CGColorSpace;
    use core_graphics::context::{CGContext, CGTextDrawingMode};
    use core_graphics::geometry::{CGPoint, CGRect, CGSize};
    use core_graphics::gradient::{CGGradient, CGGradientDrawingOptions};
    use core_graphics::path::CGPath;
    use core_text::font::new_from_name;
    use core_text::line::CTLine;
    use core_text::string_attributes::{kCTFontAttributeName, kCTForegroundColorAttributeName};
    use foreign_types::ForeignType;

    const BGRA_FORMAT: i32 = 0x42475241; // 'BGRA'
    const RGBA_ORDER: u32 = kCGImageAlphaPremultipliedLast | (2 << 12); // kCGBitmapByteOrder32Big
    const BGRA_ORDER: u32 = 2 /* kCGImageAlphaPremultipliedFirst */ | (2 << 12) /* 32Little */;

    fn resolve_font(family: &str, weight: u16) -> String {
        let fam = family.trim().to_ascii_lowercase();
        let bold = weight >= 600;
        match fam.as_str() {
            "system-ui" | "-apple-system" | "sf pro" | "sf pro text" | "" => {
                if bold { ".AppleSystemUIFontBold".into() } else { ".AppleSystemUIFont".into() }
            }
            "monospace" | "ui-monospace" | "jetbrains mono" | "sf mono" => {
                if bold { "Menlo-Bold".into() } else { "Menlo-Regular".into() }
            }
            "serif" => if bold { "Times-Bold".into() } else { "Times-Roman".into() },
            _ => family.to_string(),
        }
    }

    fn rounded_path(rect: Rect, radius: f32) -> CGPath {
        let r = radius.min(rect.w * 0.5).min(rect.h * 0.5).max(0.0) as f64;
        let x = rect.x as f64;
        let y = rect.y as f64;
        let w = rect.w as f64;
        let h = rect.h as f64;
        if r <= 0.1 {
            return CGPath::from_rect(CGRect::new(&CGPoint::new(x, y), &CGSize::new(w, h)), None);
        }
        extern "C" {
            fn CGPathCreateWithRoundedRect(rect: CGRect, rx: f64, ry: f64, transform: *const core_graphics::geometry::CGAffineTransform) -> core_graphics::sys::CGPathRef;
        }
        let bounds = CGRect::new(&CGPoint::new(x, y), &CGSize::new(w, h));
        // The create rule gives the path wrapper one owned reference.
        let raw = unsafe { CGPathCreateWithRoundedRect(bounds, r, r, std::ptr::null()) };
        if raw.is_null() { return CGPath::from_rect(bounds, None); }
        unsafe { CGPath::from_ptr(raw) }
    }

    fn cg_rgba(c: Rgba) -> [f64; 4] {
        [c.r as f64 / 255.0, c.g as f64 / 255.0, c.b as f64 / 255.0, c.a as f64 / 255.0]
    }

    fn paint_display_list(ctx: &mut CGContext, list: &DisplayList, marks: &[SceneNode]) {
        let dpr = list.viewport.dpr.max(1.0) as f64;
        let h = list.viewport.height as f64;
        // Top-left CSS coordinate system scaled to Retina backing pixels.
        ctx.scale(dpr, dpr);
        ctx.translate(0.0, h);
        ctx.scale(1.0, -1.0);

        let bg = cg_rgba(list.background);
        ctx.set_rgb_fill_color(bg[0], bg[1], bg[2], bg[3]);
        ctx.fill_rect(CGRect::new(&CGPoint::new(0.0, 0.0), &CGSize::new(list.viewport.width as f64, h)));

        let cs = CGColorSpace::create_device_rgb();
        let mut depth_clip = 0usize;
        let mut depth_alpha = 0usize;

        for item in &list.items {
            match item {
                DisplayItem::PushClip { rect, radius } => {
                    ctx.save();
                    let path = rounded_path(*rect, *radius);
                    ctx.add_path(&path);
                    ctx.clip();
                    depth_clip += 1;
                }
                DisplayItem::PopClip => {
                    if depth_clip > 0 { ctx.restore(); depth_clip -= 1; }
                }
                DisplayItem::PushOpacity { alpha } => {
                    ctx.save();
                    ctx.set_alpha(*alpha as f64);
                    depth_alpha += 1;
                }
                DisplayItem::PopOpacity => {
                    if depth_alpha > 0 { ctx.restore(); depth_alpha -= 1; }
                }
                DisplayItem::ShadowRect { rect, color, radius, dx, dy, blur, .. } => {
                    ctx.save();
                    let sr = Rect { x: rect.x + *dx, y: rect.y + *dy, w: rect.w, h: rect.h };
                    let path = rounded_path(sr, *radius);
                    let sc = cg_rgba(*color);
                    ctx.set_rgb_fill_color(sc[0], sc[1], sc[2], sc[3] * if *blur > 0.0 { 0.45 } else { 1.0 });
                    ctx.add_path(&path);
                    ctx.fill_path();
                    ctx.restore();
                }
                DisplayItem::FillRect { rect, color, radius, .. } => {
                    let path = rounded_path(*rect, *radius);
                    let c = cg_rgba(*color);
                    ctx.set_rgb_fill_color(c[0], c[1], c[2], c.get(3).copied().unwrap_or(1.0));
                    ctx.add_path(&path);
                    ctx.fill_path();
                }
                DisplayItem::GradientRect { rect, gradient, radius, .. } => {
                    draw_gradient(ctx, &cs, *rect, gradient, *radius);
                }
                DisplayItem::StrokeRect { rect, color, width, radius, .. } => {
                    let path = rounded_path(*rect, *radius);
                    let c = cg_rgba(*color);
                    ctx.set_rgb_stroke_color(c[0], c[1], c[2], c[3]);
                    ctx.set_line_width(*width as f64);
                    ctx.add_path(&path);
                    ctx.stroke_path();
                }
                DisplayItem::TextLine { text, x, y, font_family, font_size, font_weight, color, .. } => {
                    draw_text(ctx, &cs, text, *x, *y, font_family, *font_size, *font_weight, *color);
                }
            }
        }
        while depth_clip > 0 || depth_alpha > 0 {
            ctx.restore();
            if depth_alpha > 0 { depth_alpha -= 1; } else { depth_clip -= 1; }
        }

        if !marks.is_empty() {
            for n in marks {
                let Some(m) = n.mark else { continue };
                let r = CGRect::new(&CGPoint::new(n.box_rect.x as f64, n.box_rect.y as f64), &CGSize::new(n.box_rect.w as f64, n.box_rect.h as f64));
                ctx.set_rgb_stroke_color(0.95, 0.2, 0.2, 1.0);
                ctx.set_line_width(1.5);
                ctx.stroke_rect(r);
                let badge = CGRect::new(&CGPoint::new(n.box_rect.x as f64, (n.box_rect.y - 16.0).max(0.0) as f64), &CGSize::new(22.0, 16.0));
                ctx.set_rgb_fill_color(0.95, 0.2, 0.2, 1.0);
                ctx.fill_rect(badge);
                draw_text(ctx, &cs, &m.to_string(), badge.origin.x as f32 + 4.0, badge.origin.y as f32 + 2.0, "system-ui", 11.0, 700, Rgba::WHITE);
            }
        }
    }

    fn draw_gradient(ctx: &mut CGContext, cs: &CGColorSpace, rect: Rect, grad: &LinearGradient, radius: f32) {
        if grad.stops.is_empty() { return; }
        let path = rounded_path(rect, radius);
        ctx.save();
        ctx.add_path(&path);
        ctx.clip();
        let mut components = Vec::with_capacity(grad.stops.len() * 4);
        let mut locations = Vec::with_capacity(grad.stops.len());
        for s in &grad.stops {
            components.extend_from_slice(&cg_rgba(s.color));
            locations.push(s.position as f64);
        }
        let cg_grad = CGGradient::create_with_color_components(cs, &components, &locations, grad.stops.len());
        // CSS angle: 0deg = bottom->top, 90deg = left->right, 180deg = top->bottom.
        let rad = (grad.angle_deg as f64).to_radians();
        let dx = rad.sin();
        let dy = -rad.cos();
        let cx = rect.x as f64 + rect.w as f64 * 0.5;
        let cy = rect.y as f64 + rect.h as f64 * 0.5;
        let half_len = 0.5 * ((rect.w as f64 * dx.abs()) + (rect.h as f64 * dy.abs()));
        let start = CGPoint::new(cx - dx * half_len, cy - dy * half_len);
        let end = CGPoint::new(cx + dx * half_len, cy + dy * half_len);
        ctx.draw_linear_gradient(
            &cg_grad,
            start,
            end,
            CGGradientDrawingOptions::CGGradientDrawsBeforeStartLocation | CGGradientDrawingOptions::CGGradientDrawsAfterEndLocation,
        );
        ctx.restore();
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_text(
        ctx: &mut CGContext,
        cs: &CGColorSpace,
        text: &str,
        x: f32,
        y: f32,
        family: &str,
        size: f32,
        weight: u16,
        color: Rgba,
    ) {
        if text.is_empty() { return; }
        let name = resolve_font(family, weight);
        let font = new_from_name(&name, size as f64)
            .or_else(|_| new_from_name(".AppleSystemUIFont", size as f64))
            .unwrap_or_else(|_| new_from_name("Helvetica", size as f64).expect("Helvetica"));
        let cg_color = core_graphics::color::CGColor::srgb(
            color.r as f64 / 255.0,
            color.g as f64 / 255.0,
            color.b as f64 / 255.0,
            color.a as f64 / 255.0,
        );
        let _ = cs;
        let mut attr = CFMutableAttributedString::new();
        let cf_text = CFString::new(text);
        attr.replace_str(&cf_text, CFRange::init(0, 0));
        let range = CFRange::init(0, cf_text.char_len());
        unsafe {
            attr.set_attribute(range, kCTFontAttributeName, &font);
            attr.set_attribute(range, kCTForegroundColorAttributeName, &cg_color);
        }
        let line = CTLine::new_with_attributed_string(attr.as_concrete_TypeRef());
        let ascent = line.get_typographic_bounds().ascent;
        // CoreText draws upright in +Y-up coordinates, so flip locally around the baseline.
        ctx.save();
        ctx.set_text_drawing_mode(CGTextDrawingMode::CGTextFill);
        ctx.translate(x as f64, y as f64 + ascent);
        ctx.scale(1.0, -1.0);
        ctx.set_text_position(0.0, 0.0);
        line.draw(ctx);
        ctx.restore();
    }

    pub fn render_rgba(list: &DisplayList, marks: &[SceneNode]) -> Result<FrameBuffer, String> {
        let dpr = list.viewport.dpr.max(1.0);
        let w = (list.viewport.width * dpr).round().max(1.0) as usize;
        let h = (list.viewport.height * dpr).round().max(1.0) as usize;
        let cs = CGColorSpace::create_device_rgb();
        let mut ctx = CGContext::create_bitmap_context(None, w, h, 8, w * 4, &cs, RGBA_ORDER);
        paint_display_list(&mut ctx, list, marks);
        let data = ctx.data().to_vec();
        Ok(FrameBuffer { width: w as u32, height: h as u32, rgba: data })
    }

    // Keep io-surface's deprecated bindings local to the native handoff.
    #[allow(deprecated)]
    pub(super) mod surfaces {
    use super::*;
    use core_foundation::dictionary::CFDictionary;
    use core_foundation::number::CFNumber;
    use io_surface::*;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::ptr::null_mut;

    thread_local! {
        static SURFACES: RefCell<VecDeque<(u32, IOSurface)>> = const { RefCell::new(VecDeque::new()) };
    }

    pub fn take_surface(surface_id: u32) -> Option<IOSurfaceRef> {
        SURFACES.with_borrow_mut(|queue| {
            let index = queue.iter().position(|(id, _)| *id == surface_id)?;
            let (_, surface) = queue.remove(index)?;
            Some(std::mem::ManuallyDrop::new(surface).as_concrete_TypeRef())
        })
    }

    pub fn render_iosurface(list: &DisplayList, marks: &[SceneNode]) -> Result<(u32, u32, u32), String> {
        let dpr = list.viewport.dpr.max(1.0);
        let w = (list.viewport.width * dpr).round().max(1.0) as i32;
        let h = (list.viewport.height * dpr).round().max(1.0) as i32;
        let bpr = ((w * 4 + 63) / 64) * 64;
        let keys = unsafe { [kIOSurfaceWidth, kIOSurfaceHeight, kIOSurfaceBytesPerElement, kIOSurfaceBytesPerRow, kIOSurfacePixelFormat] };
        let values = [w, h, 4, bpr, BGRA_FORMAT];
        let props = CFDictionary::from_CFType_pairs(&std::array::from_fn::<_, 5, _>(|i| {
            (unsafe { CFString::wrap_under_get_rule(keys[i]) }, CFNumber::from(values[i]))
        }));
        let raw = unsafe { IOSurfaceCreate(props.as_concrete_TypeRef()) };
        if raw.is_null() { return Err("IOSurface allocation failed".into()); }
        let surface = unsafe { IOSurface::wrap_under_create_rule(raw) };
        unsafe {
            if IOSurfaceLock(raw, 0, null_mut()) != 0 { return Err("IOSurface lock failed".into()); }
            let base = IOSurfaceGetBaseAddress(raw);
            let cs = CGColorSpace::create_device_rgb();
            let mut ctx = CGContext::create_bitmap_context(
                Some(base),
                w as usize,
                h as usize,
                8,
                bpr as usize,
                &cs,
                BGRA_ORDER,
            );
            paint_display_list(&mut ctx, list, marks);
            drop(ctx);
            IOSurfaceUnlock(raw, 0, null_mut());
        }
        let id = surface.get_id();
        SURFACES.with_borrow_mut(|queue| queue.push_back((id, surface)));
        Ok((id, w as u32, h as u32))
    }
    }
}

#[cfg(target_os = "macos")]
pub fn render_rgba(list: &DisplayList, marks: &[SceneNode]) -> Result<FrameBuffer, String> {
    macos::render_rgba(list, marks)
}

#[cfg(target_os = "macos")]
pub fn render_iosurface(list: &DisplayList, marks: &[SceneNode]) -> Result<(u32, u32, u32), String> {
    macos::surfaces::render_iosurface(list, marks)
}

#[cfg(target_os = "macos")]
pub fn take_iosurface_raw(surface_id: u32) -> *mut core::ffi::c_void {
    macos::surfaces::take_surface(surface_id).map(|p| p as *mut _).unwrap_or(core::ptr::null_mut())
}

#[cfg(not(target_os = "macos"))]
pub fn render_rgba(list: &DisplayList, _marks: &[SceneNode]) -> Result<FrameBuffer, String> {
    let dpr = list.viewport.dpr.max(1.0);
    let w = (list.viewport.width * dpr).round().max(1.0) as u32;
    let h = (list.viewport.height * dpr).round().max(1.0) as u32;
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for _ in 0..(w * h) {
        rgba.extend_from_slice(&[list.background.r, list.background.g, list.background.b, list.background.a]);
    }
    Ok(FrameBuffer { width: w, height: h, rgba })
}

#[cfg(not(target_os = "macos"))]
pub fn render_iosurface(_list: &DisplayList, _marks: &[SceneNode]) -> Result<(u32, u32, u32), String> {
    Err("IOSurface requires macOS".into())
}

#[cfg(not(target_os = "macos"))]
pub fn take_iosurface_raw(_surface_id: u32) -> *mut core::ffi::c_void {
    core::ptr::null_mut()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_handles_incomplete_buffers_and_single_pixel_changes() {
        let a = FrameBuffer { width: 2, height: 1, rgba: vec![0; 7] };
        assert_eq!(pixel_diff_ratio(&a, &a, 0.0), 1.0);
        #[cfg(feature = "raster")]
        assert!(encode_png(&a).is_err());
        let a = FrameBuffer { width: 200, height: 200, rgba: vec![0; 160_000] };
        let mut b = a.clone();
        b.rgba[4] = 255;
        assert_eq!(pixel_diff_ratio(&a, &b, 0.01), 1.0 / 40_000.0);
    }

    #[cfg(target_os = "macos")]
    fn list() -> DisplayList {
        DisplayList {
            viewport: scene_ir::Viewport { width: 32.0, height: 32.0, dpr: 2.0 },
            background: Rgba::WHITE,
            items: vec![DisplayItem::GradientRect {
                node_id: 0,
                rect: Rect { x: 0.0, y: 0.0, w: 32.0, h: 16.0 },
                radius: 2.0,
                gradient: LinearGradient {
                    angle_deg: 180.0,
                    stops: vec![
                        scene_ir::GradientStop { position: 0.0, color: Rgba { r: 255, g: 0, b: 0, a: 255 } },
                        scene_ir::GradientStop { position: 1.0, color: Rgba { r: 0, g: 0, b: 255, a: 255 } },
                    ],
                },
            }],
        }
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn retina_color_orientation_and_text() {
        let mut list = list();
        list.items.push(DisplayItem::TextLine {
            node_id: 1, text: "F".into(), x: 3.0, y: 17.0, max_width: 20.0,
            font_size: 14.0, font_family: "Helvetica".into(), font_weight: 400, color: Rgba::BLACK,
        });
        let frame = render_rgba(&list, &[]).unwrap();
        assert_eq!((frame.width, frame.height), (64, 64));
        let pixel = |x: usize, y: usize| &frame.rgba[(y * 64 + x) * 4..][..4];
        assert!(pixel(24, 1)[0] > 220 && pixel(24, 1)[2] < 35);
        assert!(pixel(24, 30)[2] > 220 && pixel(24, 30)[0] < 35);
        assert_eq!(pixel(0, 0), &[255; 4]);
        // An upright F has more ink across its upper half than its stem.
        let ink = |y| (0..32).filter(|&x| pixel(x, y)[0] < 128).count();
        let rows: Vec<_> = (32..64).map(ink).filter(|&n| n > 0).collect();
        assert!(rows.len() > 12);
        let (upper, lower) = rows.split_at(rows.len() / 2);
        assert!(upper.iter().sum::<usize>() > lower.iter().sum::<usize>());
    }

    #[test]
    #[cfg(target_os = "macos")]
    #[allow(deprecated)]
    fn surfaces_are_bounded_single_use_and_bgra() {
        use core_foundation::base::TCFType;
        let list = list();
        let ids: Vec<_> = (0..25).map(|_| render_iosurface(&list, &[]).unwrap().0).collect();
        assert!(take_iosurface_raw(ids[0]).is_null());
        for &id in &ids[1..] {
            let raw = take_iosurface_raw(id);
            assert!(!raw.is_null());
            assert!(take_iosurface_raw(id).is_null());
            unsafe {
                let surface = io_surface::IOSurface::wrap_under_create_rule(raw.cast());
                let ptr = surface.as_concrete_TypeRef();
                assert_eq!(io_surface::IOSurfaceLock(ptr, 1, std::ptr::null_mut()), 0);
                let base = io_surface::IOSurfaceGetBaseAddress(ptr).cast::<u8>();
                let offset = io_surface::IOSurfaceGetBytesPerRow(ptr) + 24 * 4;
                let pixel = std::slice::from_raw_parts(base.add(offset), 4);
                assert!(pixel[0] < 35 && pixel[2] > 220 && pixel[3] == 255);
                assert_eq!(io_surface::IOSurfaceUnlock(ptr, 1, std::ptr::null_mut()), 0);
            }
        }
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn invalid_backing_dimensions_are_rejected_before_allocation() {
        let mut list = list();
        for width in [0.0, f32::NAN, f32::INFINITY, 4097.0] {
            list.viewport.width = width;
            assert!(render_rgba(&list, &[]).is_err());
            assert!(render_iosurface(&list, &[]).is_err());
        }
    }
}
