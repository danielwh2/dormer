#[cfg(feature = "vello")]
mod vector;

pub fn shutdown() {
    #[cfg(feature = "vello")]
    vector::shutdown();
}
use scene_ir::{DisplayItem, DisplayList, LinearGradient, Rect, Rgba, SceneNode};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Rasterizer {
    Platform,
    #[cfg(feature = "vello")]
    Vello,
}

fn selected_renderer() -> Result<Rasterizer, String> {
    if std::env::var_os("DORMER_SCENE_RENDERER").is_some_and(|s| s == "vello") {
        #[cfg(feature = "vello")]
        return Ok(Rasterizer::Vello);
        #[cfg(not(feature = "vello"))]
        return Err("Vello requested but this build lacks GPU support".into());
    }
    Ok(Rasterizer::Platform)
}

#[derive(Debug, Clone)]
pub struct FrameBuffer {
    pub width: u32,
    pub height: u32,
    /// Tight RGBA bytes (width * height * 4).
    pub rgba: Vec<u8>,
}

// The host accepts viewports up to 4096 CSS pixels at 2x.
const MAX_EDGE: u32 = 8192;

impl FrameBuffer {
    fn valid(&self) -> bool {
        valid_rgba(self.width, self.height, &self.rgba)
    }
}

fn valid_rgba(width: u32, height: u32, rgba: &[u8]) -> bool {
    (1..=MAX_EDGE).contains(&width)
        && (1..=MAX_EDGE).contains(&height)
        && rgba.len() == (width * height * 4) as usize
}

pub fn pixel_diff_ratio(a: &FrameBuffer, b: &FrameBuffer, threshold: f32) -> f32 {
    if a.width != b.width || a.height != b.height || !a.valid() || !b.valid() {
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
    diff as f32 / total as f32
}

#[cfg(target_os = "macos")]
pub type PngEncoder =
    unsafe extern "C" fn(*const u8, usize, usize) -> core_foundation::data::CFDataRef;

#[cfg(target_os = "macos")]
static ENCODER: std::sync::OnceLock<PngEncoder> = std::sync::OnceLock::new();

/// # Safety
/// The process-lifetime callback must borrow exactly width*height*4 bytes,
/// synchronously returning an owned CFData or null to select the Rust fallback.
#[cfg(target_os = "macos")]
#[no_mangle]
pub unsafe extern "C" fn dormer_scene_set_png_encoder(encoder: Option<PngEncoder>) {
    if let Some(encode) = encoder {
        let _ = ENCODER.set(encode);
    }
}

#[cfg(feature = "raster")]
pub fn encode_png(buf: &FrameBuffer) -> Result<Vec<u8>, String> {
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write;

    if !buf.valid() {
        return Err("Invalid RGBA buffer dimensions".into());
    }
    #[cfg(target_os = "macos")]
    if let Some(encode) = ENCODER.get() {
        use core_foundation::{base::TCFType, data::CFData};
        // Dimensions and buffer size were checked above.
        let raw = unsafe { encode(buf.rgba.as_ptr(), buf.width as usize, buf.height as usize) };
        if !raw.is_null() {
            let data = unsafe { CFData::wrap_under_create_rule(raw) };
            return Ok(data.bytes().to_vec());
        }
    }
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
    for row in buf.rgba.chunks_exact(buf.width as usize * 4) {
        enc.write_all(&[0])
            .and_then(|_| enc.write_all(row))
            .map_err(|e| e.to_string())?;
    }
    let idat = enc.finish().map_err(|e| e.to_string())?;

    let mut out = Vec::with_capacity(idat.len() + 64);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&buf.width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&buf.height.to_be_bytes());
    ihdr[8] = 8;
    ihdr[9] = 6; // RGBA8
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
    let mut crc = flate2::Crc::new();
    crc.update(tag);
    crc.update(data);
    out.extend_from_slice(&crc.sum().to_be_bytes());
}

fn backing_size(list: &DisplayList) -> Result<(usize, usize), String> {
    let vp = list.viewport;
    let width = (vp.width * vp.dpr).round();
    let height = (vp.height * vp.dpr).round();
    let valid = 1.0..=MAX_EDGE as f32;
    if !valid.contains(&width) || !valid.contains(&height) || vp.dpr < 1.0 {
        return Err("Invalid scene backing size".into());
    }
    // Each renderer allocates a separate backing store per nested opacity group.
    let layer_limit = 256 * 1024 * 1024 / (width as usize * height as usize * 4);
    let mut layers = 0;
    let mut stack = Vec::new();
    for item in &list.items {
        match item {
            DisplayItem::Image { image, .. }
                if !valid_rgba(image.width, image.height, &image.rgba) =>
            {
                return Err("Invalid image size or RGBA length".into());
            }
            DisplayItem::PushClip { .. } => stack.push(DisplayItem::PopClip),
            DisplayItem::PushOpacity { alpha } => {
                if !(0.0..=1.0).contains(alpha) || layers >= layer_limit {
                    return Err("Invalid or oversized opacity group".into());
                }
                layers += 1;
                stack.push(DisplayItem::PopOpacity);
            }
            DisplayItem::PopClip | DisplayItem::PopOpacity => {
                if stack.pop().as_ref() != Some(item) {
                    return Err("Unbalanced paint stack".into());
                }
                if matches!(item, DisplayItem::PopOpacity) {
                    layers -= 1;
                }
            }
            _ => {}
        }
    }
    if !stack.is_empty() {
        return Err("Unbalanced paint stack".into());
    }
    Ok((width as usize, height as usize))
}

#[cfg(any(test, not(target_os = "macos")))]
mod portable;

#[cfg(target_os = "macos")]
mod macos {
    use super::*;
    use core_foundation::attributed_string::CFMutableAttributedString;
    use core_foundation::base::{CFRange, TCFType};
    use core_foundation::string::CFString;
    use core_graphics::base::{
        kCGBitmapByteOrder32Big, kCGBitmapByteOrder32Little, kCGImageAlphaPremultipliedFirst,
        kCGImageAlphaPremultipliedLast,
    };
    use core_graphics::color_space::{kCGColorSpaceSRGB, CGColorSpace};
    use core_graphics::context::{CGContext, CGTextDrawingMode};
    use core_graphics::geometry::{CGPoint, CGRect, CGSize};
    use core_graphics::gradient::{CGGradient, CGGradientDrawingOptions};
    use core_graphics::path::CGPath;
    use core_graphics::sys::CGContextRef;
    use core_text::font::{new_from_name, CTFont};
    use core_text::line::CTLine;
    use core_text::string_attributes::{kCTFontAttributeName, kCTForegroundColorAttributeName};
    use foreign_types::ForeignType;
    use std::collections::HashMap;

    pub(super) type Fonts = HashMap<(String, u32, usize), CTFont>;

    extern "C" {
        fn CGContextBeginTransparencyLayer(
            ctx: CGContextRef,
            info: core_foundation::dictionary::CFDictionaryRef,
        );
        fn CGContextEndTransparencyLayer(ctx: CGContextRef);
    }

    const BGRA_FORMAT: i32 = 0x42475241; // 'BGRA'
    const RGBA_ORDER: u32 = kCGImageAlphaPremultipliedLast | kCGBitmapByteOrder32Big;
    const BGRA_ORDER: u32 = kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Little;

    fn srgb() -> Result<CGColorSpace, String> {
        CGColorSpace::create_with_name(unsafe { kCGColorSpaceSRGB })
            .ok_or_else(|| "sRGB unavailable".into())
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
            fn CGPathCreateWithRoundedRect(
                rect: CGRect,
                rx: f64,
                ry: f64,
                transform: *const core_graphics::geometry::CGAffineTransform,
            ) -> core_graphics::sys::CGPathRef;
        }
        let bounds = CGRect::new(&CGPoint::new(x, y), &CGSize::new(w, h));
        // The create rule gives the path wrapper one owned reference.
        let raw = unsafe { CGPathCreateWithRoundedRect(bounds, r, r, std::ptr::null()) };
        if raw.is_null() {
            return CGPath::from_rect(bounds, None);
        }
        unsafe { CGPath::from_ptr(raw) }
    }

    fn cg_rgba(c: Rgba) -> [f64; 4] {
        [
            c.r as f64 / 255.0,
            c.g as f64 / 255.0,
            c.b as f64 / 255.0,
            c.a as f64 / 255.0,
        ]
    }

    fn paint_display_list(
        ctx: &mut CGContext,
        cs: &CGColorSpace,
        list: &DisplayList,
        marks: &[SceneNode],
    ) {
        let dpr = list.viewport.dpr.max(1.0) as f64;
        let h = list.viewport.height as f64;
        // Top-left CSS coordinate system scaled to Retina backing pixels.
        ctx.scale(dpr, dpr);
        ctx.translate(0.0, h);
        ctx.scale(1.0, -1.0);

        let bg = cg_rgba(list.background.over(Rgba::WHITE));
        ctx.set_rgb_fill_color(bg[0], bg[1], bg[2], bg[3]);
        ctx.fill_rect(CGRect::new(
            &CGPoint::new(0.0, 0.0),
            &CGSize::new(list.viewport.width as f64, h),
        ));

        let mut fonts = Fonts::new();
        // Reuse pixel-aligned gradient tiles within this frame. Drawing them at
        // the origin also keeps Quartz dithering stable as a card moves.
        let mut tiles = Vec::new();
        for item in &list.items {
            match item {
                DisplayItem::PushClip { rect, radius } => {
                    ctx.save();
                    let path = rounded_path(*rect, *radius);
                    ctx.add_path(&path);
                    ctx.clip();
                }
                DisplayItem::PopClip => ctx.restore(),
                DisplayItem::PushOpacity { alpha } => {
                    ctx.save();
                    ctx.set_alpha(*alpha as f64);
                    unsafe {
                        CGContextBeginTransparencyLayer(ctx.as_ptr(), std::ptr::null());
                    }
                }
                DisplayItem::PopOpacity => {
                    unsafe {
                        CGContextEndTransparencyLayer(ctx.as_ptr());
                    }
                    ctx.restore();
                }
                DisplayItem::ShadowRect {
                    rect,
                    color,
                    radius,
                    dx,
                    dy,
                    blur,
                    ..
                } => {
                    ctx.save();
                    let path = rounded_path(*rect, *radius);
                    // The shadow is outside the border box. Quartz offsets are in base-space.
                    ctx.add_path(&CGPath::from_rect(ctx.clip_bounding_box(), None));
                    ctx.add_path(&path);
                    ctx.eo_clip();
                    let [r, g, b, a] = cg_rgba(*color);
                    let shadow = core_graphics::color::CGColor::srgb(r, g, b, a);
                    let offset = CGSize::new(*dx as f64 * dpr, -*dy as f64 * dpr);
                    ctx.set_shadow_with_color(offset, blur.max(0.0) as f64 * dpr, &shadow);
                    ctx.set_rgb_fill_color(0.0, 0.0, 0.0, 1.0);
                    ctx.add_path(&path);
                    ctx.fill_path();
                    ctx.restore();
                }
                DisplayItem::FillRect {
                    rect,
                    color,
                    radius,
                    ..
                } => {
                    let path = rounded_path(*rect, *radius);
                    let c = cg_rgba(*color);
                    ctx.set_rgb_fill_color(c[0], c[1], c[2], c[3]);
                    ctx.add_path(&path);
                    ctx.fill_path();
                }
                DisplayItem::GradientRect {
                    rect,
                    gradient,
                    radius,
                    ..
                } => {
                    if rect.y >= list.viewport.height
                        || rect.x >= list.viewport.width
                        || rect.x + rect.w <= 0.0
                        || rect.y + rect.h <= 0.0
                    {
                        continue;
                    }
                    let [x, y, w, h] = [rect.x, rect.y, rect.w, rect.h].map(|v| v as f64 * dpr);
                    if w >= 1.0
                        && h >= 1.0
                        && w * h <= 262144.0
                        && [x, y, w, h].iter().all(|n| n.fract() == 0.0)
                    {
                        let key = (w as usize, h as usize, radius, gradient);
                        let mut index = tiles.iter().position(|(other, _)| *other == key);
                        if index.is_none() && tiles.len() < 4 {
                            let mut tile = CGContext::create_bitmap_context(
                                None,
                                key.0,
                                key.1,
                                8,
                                key.0 * 4,
                                cs,
                                RGBA_ORDER,
                            );
                            tile.scale(dpr, dpr);
                            draw_gradient(
                                &mut tile,
                                cs,
                                Rect {
                                    x: 0.,
                                    y: 0.,
                                    ..*rect
                                },
                                gradient,
                                *radius,
                            );
                            if let Some(image) = tile.create_image() {
                                index = Some(tiles.len());
                                tiles.push((key, image));
                            }
                        }
                        if let Some(i) = index {
                            let bounds = CGRect::new(
                                &CGPoint::new(rect.x as f64, rect.y as f64),
                                &CGSize::new(rect.w as f64, rect.h as f64),
                            );
                            ctx.draw_image(bounds, &tiles[i].1);
                            continue;
                        }
                    }
                    draw_gradient(ctx, cs, *rect, gradient, *radius);
                }
                DisplayItem::StrokeRect {
                    rect,
                    color,
                    width,
                    radius,
                    ..
                } => {
                    let [r, g, b, a] = cg_rgba(*color);
                    ctx.set_rgb_fill_color(r, g, b, a);
                    ctx.add_path(&rounded_path(*rect, *radius));
                    let inner = Rect {
                        x: rect.x + width,
                        y: rect.y + width,
                        w: rect.w - 2.0 * width,
                        h: rect.h - 2.0 * width,
                    };
                    if inner.w > 0.0 && inner.h > 0.0 {
                        ctx.add_path(&rounded_path(inner, radius - width));
                    }
                    ctx.eo_fill_path();
                }
                DisplayItem::Image { rect, image, .. } => {
                    use core_graphics::base::{kCGImageAlphaLast, kCGRenderingIntentDefault};
                    use core_graphics::data_provider::CGDataProvider;
                    use core_graphics::image::CGImage;
                    if rect.w <= 0.0 || rect.h <= 0.0 {
                        continue;
                    }
                    let pixels = CGDataProvider::from_buffer(image.clone());
                    let bitmap = CGImage::new(
                        image.width as usize,
                        image.height as usize,
                        8,
                        32,
                        image.width as usize * 4,
                        cs,
                        kCGBitmapByteOrder32Big | kCGImageAlphaLast,
                        &pixels,
                        true,
                        kCGRenderingIntentDefault,
                    );
                    ctx.save();
                    ctx.translate(rect.x as f64, (rect.y + rect.h) as f64);
                    ctx.scale(1., -1.);
                    ctx.draw_image(
                        CGRect::new(
                            &CGPoint::new(0., 0.),
                            &CGSize::new(rect.w as f64, rect.h as f64),
                        ),
                        &bitmap,
                    );
                    ctx.restore();
                }
                DisplayItem::TextLine {
                    font,
                    text,
                    x,
                    y,
                    font_family,
                    font_size,
                    font_weight,
                    color,
                    ..
                } => {
                    // Avoid shaping lines entirely below the viewport.
                    if *y >= list.viewport.height {
                        continue;
                    }
                    draw_text(
                        ctx,
                        &mut fonts,
                        text,
                        *x,
                        *y,
                        font_family,
                        *font_size,
                        *font_weight,
                        *color,
                        font.as_deref(),
                    );
                }
            }
        }
        if !marks.is_empty() {
            for n in marks {
                let Some(m) = n.mark else { continue };
                let r = CGRect::new(
                    &CGPoint::new(n.box_rect.x as f64, n.box_rect.y as f64),
                    &CGSize::new(n.box_rect.w as f64, n.box_rect.h as f64),
                );
                ctx.set_rgb_stroke_color(0.95, 0.2, 0.2, 1.0);
                ctx.set_line_width(1.5);
                ctx.stroke_rect(r);
                let badge = CGRect::new(
                    &CGPoint::new(n.box_rect.x as f64, (n.box_rect.y - 16.0).max(0.0) as f64),
                    &CGSize::new(22.0, 16.0),
                );
                ctx.set_rgb_fill_color(0.95, 0.2, 0.2, 1.0);
                ctx.fill_rect(badge);
                draw_text(
                    ctx,
                    &mut fonts,
                    &m.to_string(),
                    badge.origin.x as f32 + 4.0,
                    badge.origin.y as f32 + 2.0,
                    "system-ui",
                    11.0,
                    700,
                    Rgba::WHITE,
                    None,
                );
            }
        }
    }

    fn draw_gradient(
        ctx: &mut CGContext,
        cs: &CGColorSpace,
        rect: Rect,
        grad: &LinearGradient,
        radius: f32,
    ) {
        if grad.stops.is_empty() {
            return;
        }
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
        let cg_grad =
            CGGradient::create_with_color_components(cs, &components, &locations, grad.stops.len());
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
            CGGradientDrawingOptions::CGGradientDrawsBeforeStartLocation
                | CGGradientDrawingOptions::CGGradientDrawsAfterEndLocation,
        );
        ctx.restore();
    }

    pub(super) fn text_line(
        fonts: &mut Fonts,
        text: &str,
        family: &str,
        size: f32,
        weight: u16,
        color: Rgba,
        custom: Option<&scene_ir::FontData>,
    ) -> CTLine {
        let name = scene_ir::resolve_macos_font_name(family, weight);
        let font = fonts
            .entry((
                name,
                size.to_bits(),
                custom.map_or(0, |f| f.bytes.as_ptr() as usize),
            ))
            .or_insert_with_key(|(name, _, _)| {
                if let Some(font) =
                    custom.and_then(|f| core_text::font::new_from_buffer(&f.bytes).ok())
                {
                    return font.clone_with_font_size(size as f64);
                }
                new_from_name(name, size as f64)
                    .or_else(|_| new_from_name(".AppleSystemUIFont", size as f64))
                    .unwrap_or_else(|_| new_from_name("Helvetica", size as f64).expect("Helvetica"))
            });
        let cg_color = core_graphics::color::CGColor::srgb(
            color.r as f64 / 255.0,
            color.g as f64 / 255.0,
            color.b as f64 / 255.0,
            color.a as f64 / 255.0,
        );
        let mut attr = CFMutableAttributedString::new();
        let cf_text = CFString::new(text);
        attr.replace_str(&cf_text, CFRange::init(0, 0));
        let range = CFRange::init(0, cf_text.char_len());
        unsafe {
            attr.set_attribute(range, kCTFontAttributeName, font);
            attr.set_attribute(range, kCTForegroundColorAttributeName, &cg_color);
        }
        CTLine::new_with_attributed_string(attr.as_concrete_TypeRef())
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_text(
        ctx: &mut CGContext,
        fonts: &mut Fonts,
        text: &str,
        x: f32,
        y: f32,
        family: &str,
        size: f32,
        weight: u16,
        color: Rgba,
        custom: Option<&scene_ir::FontData>,
    ) {
        if text.is_empty() {
            return;
        }
        let line = text_line(fonts, text, family, size, weight, color, custom);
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
        let (w, h) = backing_size(list)?;
        let cs = srgb()?;
        let mut rgba = Vec::<u8>::new();
        rgba.try_reserve_exact(w * h * 4)
            .map_err(|_| "Failed to allocate frame")?;
        rgba.resize(w * h * 4, 0);
        let mut ctx = CGContext::create_bitmap_context(
            Some(rgba.as_mut_ptr().cast()),
            w,
            h,
            8,
            w * 4,
            &cs,
            RGBA_ORDER,
        );
        paint_display_list(&mut ctx, &cs, list, marks);
        drop(ctx);
        Ok(FrameBuffer {
            width: w as u32,
            height: h as u32,
            rgba,
        })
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
        use std::mem::ManuallyDrop;
        use std::ptr::null_mut;
        use std::sync::atomic::{AtomicU32, Ordering};

        const MAX_SURFACES: usize = 24;
        const MAX_BYTES: usize = 256 * 1024 * 1024;
        static NEXT_ID: AtomicU32 = AtomicU32::new(1);

        struct PendingSurface {
            owner: String,
            id: u32,
            surface: IOSurface,
        }

        thread_local! {
            static SURFACES: RefCell<VecDeque<PendingSurface>> = const { RefCell::new(VecDeque::new()) };
        }

        pub fn discard_surfaces(tab: &str) {
            SURFACES.with_borrow_mut(|queue| queue.retain(|entry| entry.owner != tab));
            #[cfg(feature = "vello")]
            crate::vector::discard_images();
        }

        fn transfer(surface: IOSurface) -> *mut core::ffi::c_void {
            // Transfer the create-rule reference to the host without a second retain.
            ManuallyDrop::new(surface).as_concrete_TypeRef() as *mut _
        }

        pub fn take_surface(surface_id: u32) -> Option<*mut core::ffi::c_void> {
            SURFACES.with_borrow_mut(|queue| {
                let index = queue.iter().position(|entry| entry.id == surface_id)?;
                Some(transfer(queue.remove(index)?.surface))
            })
        }

        struct WriteLock(IOSurfaceRef);

        impl Drop for WriteLock {
            fn drop(&mut self) {
                unsafe {
                    IOSurfaceUnlock(self.0, 0, null_mut());
                }
            }
        }

        pub(crate) fn paint_surface(
            list: &DisplayList,
            marks: &[SceneNode],
            _renderer: Rasterizer,
        ) -> Result<(IOSurface, u32, u32), String> {
            let (w, h) = backing_size(list)?;
            let cs = srgb()?;
            let props = CFDictionary::from_CFType_pairs(
                &unsafe {
                    [
                        (kIOSurfaceWidth, w as i32),
                        (kIOSurfaceHeight, h as i32),
                        (kIOSurfaceBytesPerElement, 4),
                        (kIOSurfaceBytesPerRow, (w * 4).next_multiple_of(64) as i32),
                        (kIOSurfacePixelFormat, BGRA_FORMAT),
                    ]
                }
                .map(|(key, value)| {
                    (
                        unsafe { CFString::wrap_under_get_rule(key) },
                        CFNumber::from(value),
                    )
                }),
            );
            let raw = unsafe { IOSurfaceCreate(props.as_concrete_TypeRef()) };
            if raw.is_null() {
                return Err("IOSurface allocation failed".into());
            }
            let surface = unsafe { IOSurface::wrap_under_create_rule(raw) };
            let bytes = unsafe { IOSurfaceGetAllocSize(raw) };
            let stride = unsafe { IOSurfaceGetBytesPerRow(raw) };
            if bytes > MAX_BYTES || stride < w * 4 || stride > bytes / h {
                return Err("Invalid IOSurface allocation size".into());
            }
            #[cfg(feature = "vello")]
            if _renderer == Rasterizer::Vello {
                // Both declarations represent the same native IOSurfaceRef.
                let shared = unsafe { &*raw.cast::<objc2_io_surface::IOSurfaceRef>() };
                crate::vector::surface(list, marks, shared)?;
                return Ok((surface, w as u32, h as u32));
            }
            if unsafe { IOSurfaceLock(raw, 0, null_mut()) } != 0 {
                return Err("IOSurface lock failed".into());
            }
            let lock = WriteLock(raw);
            let base = unsafe { IOSurfaceGetBaseAddress(raw) };
            if base.is_null() {
                return Err("IOSurface has no base address".into());
            }
            let mut ctx =
                CGContext::create_bitmap_context(Some(base), w, h, 8, stride, &cs, BGRA_ORDER);
            paint_display_list(&mut ctx, &cs, list, marks);
            drop(ctx);
            if unsafe { IOSurfaceUnlock(ManuallyDrop::new(lock).0, 0, null_mut()) } != 0 {
                return Err("IOSurface unlock failed".into());
            }
            Ok((surface, w as u32, h as u32))
        }

        /// Paint directly for a native host without reserving or evicting a media handle.
        /// The returned non-null IOSurfaceRef is unlocked. The caller owns one CFRelease.
        pub fn render_owned_iosurface(
            list: &DisplayList,
            marks: &[SceneNode],
        ) -> Result<*mut core::ffi::c_void, String> {
            let (surface, _, _) = paint_surface(list, marks, selected_renderer()?)?;
            Ok(transfer(surface))
        }

        pub fn render_tab_iosurface(
            tab: &str,
            list: &DisplayList,
            marks: &[SceneNode],
        ) -> Result<(u32, u32, u32), String> {
            let (surface, w, h) = paint_surface(list, marks, selected_renderer()?)?;
            // A process-local token cannot accidentally claim a recycled system surface ID.
            let id = NEXT_ID
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| {
                    (id <= i32::MAX as u32).then_some(id + 1)
                })
                .map_err(|_| "Surface handles exhausted")?;
            SURFACES.with_borrow_mut(|queue| {
                let allocated =
                    |s: &IOSurface| unsafe { IOSurfaceGetAllocSize(s.as_concrete_TypeRef()) };
                let mut total = allocated(&surface)
                    + queue
                        .iter()
                        .map(|entry| allocated(&entry.surface))
                        .sum::<usize>();
                while queue.len() >= MAX_SURFACES || total > MAX_BYTES {
                    let Some(oldest) = queue.pop_front() else {
                        break;
                    };
                    total -= allocated(&oldest.surface);
                }
                queue.push_back(PendingSurface {
                    owner: tab.to_owned(),
                    id,
                    surface,
                });
            });
            Ok((id, w, h))
        }
    }
}

pub fn render_rgba(list: &DisplayList, marks: &[SceneNode]) -> Result<FrameBuffer, String> {
    match selected_renderer()? {
        #[cfg(feature = "vello")]
        Rasterizer::Vello => vector::rgba(list, marks),
        #[cfg(target_os = "macos")]
        Rasterizer::Platform => macos::render_rgba(list, marks),
        #[cfg(not(target_os = "macos"))]
        Rasterizer::Platform => portable::render_rgba(list, marks),
    }
}

#[cfg(target_os = "macos")]
pub use macos::surfaces::{discard_surfaces, render_owned_iosurface, render_tab_iosurface};

pub fn render_iosurface(
    list: &DisplayList,
    marks: &[SceneNode],
) -> Result<(u32, u32, u32), String> {
    render_tab_iosurface("", list, marks)
}

#[cfg(target_os = "macos")]
/// Claim one surface on the rendering thread. The caller must CFRelease a non-null result.
pub fn take_iosurface_raw(surface_id: u32) -> *mut core::ffi::c_void {
    macos::surfaces::take_surface(surface_id).unwrap_or(core::ptr::null_mut())
}

#[cfg(not(target_os = "macos"))]
pub fn discard_surfaces(_tab: &str) {
    #[cfg(feature = "vello")]
    vector::discard_images();
}

#[cfg(not(target_os = "macos"))]
pub fn render_tab_iosurface(
    _tab: &str,
    _list: &DisplayList,
    _marks: &[SceneNode],
) -> Result<(u32, u32, u32), String> {
    Err("IOSurface requires macOS".into())
}

#[cfg(not(target_os = "macos"))]
pub fn take_iosurface_raw(_surface_id: u32) -> *mut core::ffi::c_void {
    core::ptr::null_mut()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(target_os = "macos", feature = "vello"))]
    #[test]
    fn metal_surface_matches_vello_readback() {
        use core_foundation::base::TCFType;
        #[allow(deprecated)]
        use io_surface::*;
        let mut scene = list();
        scene.viewport.width = 41.0;
        scene.items.push(DisplayItem::TextLine {
            node_id: 1,
            text: "Hi".into(),
            x: 2.,
            y: 16.,
            max_width: 39.,
            font_family: "system-ui".into(),
            font_size: 13.,
            font_weight: 400,
            color: Rgba::BLACK,
            font: None,
        });
        let fb = vector::rgba(&scene, &[]).unwrap();
        assert!(fb
            .rgba
            .chunks_exact(82 * 4)
            .skip(34)
            .flatten()
            .any(|b| *b < 50));
        let (surf, _, _) = macos::surfaces::paint_surface(&scene, &[], Rasterizer::Vello).unwrap();
        #[allow(deprecated)]
        unsafe {
            let ptr = surf.as_concrete_TypeRef();
            assert_eq!(IOSurfaceLock(ptr, 1, std::ptr::null_mut()), 0);
            let stride = IOSurfaceGetBytesPerRow(ptr);
            let pixels =
                std::slice::from_raw_parts(IOSurfaceGetBaseAddress(ptr).cast::<u8>(), stride * 64);
            for (src, dst) in fb
                .rgba
                .chunks_exact(82 * 4)
                .zip(pixels.chunks_exact(stride))
            {
                for (a, b) in src.chunks_exact(4).zip(dst.chunks_exact(4)) {
                    assert_eq!([a[2], a[1], a[0], a[3]], b);
                }
            }
            assert_eq!(IOSurfaceUnlock(ptr, 1, std::ptr::null_mut()), 0);
        }
    }

    #[test]
    fn portable_renders_real_boxes_gradient_clip_and_group_opacity() {
        let mut display = list();
        let rect = Rect {
            x: 0.,
            y: 16.,
            w: 16.,
            h: 16.,
        };
        let fill = DisplayItem::FillRect {
            node_id: 1,
            rect,
            color: Rgba::BLACK,
            radius: 0.,
        };
        display.items.extend([
            DisplayItem::PushClip { rect, radius: 8. },
            DisplayItem::PushOpacity { alpha: 0.5 },
            fill.clone(),
            fill,
            DisplayItem::PopOpacity,
            DisplayItem::PopClip,
        ]);
        let frame = portable::render_rgba(&display, &[]).unwrap();
        let pixel = |x: usize, y: usize| &frame.rgba[(y * 64 + x) * 4..][..4];
        assert!(pixel(24, 1)[0] > 220 && pixel(24, 1)[2] < 35);
        assert!(pixel(24, 30)[2] > 220 && pixel(24, 30)[0] < 35);
        assert_eq!(pixel(0, 32), [255; 4]);
        assert!(matches!(pixel(16, 48)[0], 126..=129));
    }

    #[test]
    fn portable_shapes_font_outlines_and_measures_proportional_text() {
        let mut fonts = scene_ir::portable_text::Fonts::default();
        let narrow = fonts
            .measure("iiii", "sans-serif", 16., 400, None)
            .unwrap()
            .width;
        let wide = fonts
            .measure("WWWW", "sans-serif", 16., 400, None)
            .unwrap()
            .width;
        assert!(wide > narrow * 1.5);
        let mut display = list();
        display.items = vec![DisplayItem::TextLine {
            node_id: 1,
            font: None,
            text: "F".into(),
            x: 2.,
            y: 1.,
            max_width: 32.,
            font_size: 22.,
            font_family: "sans-serif".into(),
            font_weight: 400,
            color: Rgba::BLACK,
        }];
        let frame = portable::render_rgba(&display, &[]).unwrap();
        let ink: Vec<_> = frame
            .rgba
            .chunks_exact(64 * 4)
            .map(|row| row.chunks_exact(4).filter(|p| p[0] < 128).count())
            .filter(|&count| count > 0)
            .collect();
        assert!(ink.len() >= 24);
        let (top, bottom) = ink.split_at(ink.len() / 2);
        assert!(top.iter().sum::<usize>() > bottom.iter().sum::<usize>());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn custom_font_is_used_for_layout_and_paint_without_global_registration() {
        let custom = std::sync::Arc::new(scene_ir::FontData {
            family: "LocalFace".to_owned(),
            bytes: std::fs::read("/System/Library/Fonts/Supplemental/Courier New.ttf")
                .unwrap()
                .into(),
        });
        let mut fonts = scene_ir::portable_text::Fonts::default();
        let mut width = |text| {
            fonts
                .measure(text, "LocalFace", 16., 400, Some(&custom))
                .unwrap()
                .width
        };
        assert_eq!(width("iiii"), width("WWWW"));
        for render in [render_rgba, portable::render_rgba] {
            let mut display = list();
            display.viewport.width = 80.;
            display.items = vec![DisplayItem::TextLine {
                node_id: 1,
                font: None,
                text: "iiiii".into(),
                x: 2.,
                y: 1.,
                max_width: 80.,
                font_size: 16.,
                font_family: "Helvetica".into(),
                font_weight: 400,
                color: Rgba::BLACK,
            }];
            let ink_right = |display: &DisplayList| {
                render(display, &[])
                    .unwrap()
                    .rgba
                    .chunks_exact(4)
                    .enumerate()
                    .filter(|(_, p)| p[0] < 128)
                    .map(|(i, _)| i % 160)
                    .max()
                    .unwrap()
            };
            let default_width = ink_right(&display);
            if let DisplayItem::TextLine { font, .. } = &mut display.items[0] {
                *font = Some(custom.clone());
            }
            assert!(ink_right(&display) > default_width + 20);
            if let DisplayItem::TextLine { font, .. } = &mut display.items[0] {
                *font = None;
            }
            assert_eq!(ink_right(&display), default_width);
        }
    }

    #[test]
    fn images_are_upright_and_straight_alpha_blends_once() {
        let mut display = list();
        let image = scene_ir::ImageData {
            width: 2,
            height: 2,
            rgba: std::sync::Arc::from([
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 0, 0, 128,
            ]),
        };
        display.items = vec![DisplayItem::Image {
            node_id: 0,
            rect: Rect {
                x: 3.,
                y: 5.,
                w: 8.,
                h: 8.,
            },
            image: image.into(),
        }];
        for render in [render_rgba, portable::render_rgba] {
            let frame = render(&display, &[]).unwrap();
            let pixel = |x: usize, y: usize| &frame.rgba[(y * 64 + x) * 4..][..4];
            assert_eq!(pixel(7, 11), [255, 0, 0, 255]);
            assert_eq!(pixel(20, 11), [0, 255, 0, 255]);
            assert_eq!(pixel(7, 24), [0, 0, 255, 255]);
            assert_eq!(pixel(20, 24), [255, 127, 127, 255]);
            assert_eq!(pixel(22, 24), [255; 4]);
        }
        if let DisplayItem::Image { image, .. } = &mut display.items[0] {
            std::sync::Arc::make_mut(image).width = 3;
        }
        assert!(render_rgba(&display, &[]).is_err());
        assert!(portable::render_rgba(&display, &[]).is_err());
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn repeated_gradients_are_translation_invariant() {
        let mut display = list();
        display.viewport.width = 96.0;
        let mut duplicate = display.items[0].clone();
        if let DisplayItem::GradientRect { rect, .. } = &mut duplicate {
            rect.x = 41.0;
        }
        display.items.push(duplicate);
        let fb = render_rgba(&display, &[]).unwrap();
        for row in fb.rgba.chunks_exact(192 * 4).take(32) {
            assert!(row[..64 * 4] == row[82 * 4..146 * 4]);
        }
    }

    #[test]
    #[cfg(feature = "raster")]
    fn png_keeps_rgba_channels_and_scanline_order() {
        use std::io::Read;
        let data = FrameBuffer {
            width: 1,
            height: 2,
            rgba: vec![245, 10, 5, 255, 0, 180, 13, 127],
        };
        let png = encode_png(&data).unwrap();
        assert_eq!(&png[16..26], &[0, 0, 0, 1, 0, 0, 0, 2, 8, 6]);
        let start = png.windows(4).position(|b| b == b"IDAT").unwrap() + 4;
        let mut raw = Vec::new();
        flate2::read::ZlibDecoder::new(&png[start..])
            .read_to_end(&mut raw)
            .unwrap();
        assert_eq!(raw, [0, 245, 10, 5, 255, 0, 0, 180, 13, 127]);
        assert_eq!(&png[png.len() - 4..], &[174, 66, 96, 130]);
    }

    #[test]
    fn diff_handles_incomplete_buffers_and_single_pixel_changes() {
        let a = FrameBuffer {
            width: 2,
            height: 1,
            rgba: vec![0; 7],
        };
        assert_eq!(pixel_diff_ratio(&a, &a, 0.0), 1.0);
        #[cfg(feature = "raster")]
        assert!(encode_png(&a).is_err());
        let a = FrameBuffer {
            width: 200,
            height: 200,
            rgba: vec![0; 160_000],
        };
        let mut b = a.clone();
        b.rgba[4] = 255;
        assert_eq!(pixel_diff_ratio(&a, &b, 0.01), 1.0 / 40_000.0);
    }

    fn list() -> DisplayList {
        DisplayList {
            viewport: scene_ir::Viewport {
                width: 32.0,
                height: 32.0,
                dpr: 2.0,
            },
            background: Rgba::WHITE,
            items: vec![DisplayItem::GradientRect {
                node_id: 0,
                rect: Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 32.0,
                    h: 16.0,
                },
                radius: 2.0,
                gradient: LinearGradient {
                    angle_deg: 180.0,
                    stops: vec![
                        scene_ir::GradientStop {
                            position: 0.0,
                            color: Rgba {
                                r: 255,
                                g: 0,
                                b: 0,
                                a: 255,
                            },
                        },
                        scene_ir::GradientStop {
                            position: 1.0,
                            color: Rgba {
                                r: 0,
                                g: 0,
                                b: 255,
                                a: 255,
                            },
                        },
                    ],
                },
            }],
        }
    }

    #[test]
    fn malformed_groups_are_rejected_before_native_drawing() {
        let mut list = list();
        list.items = vec![
            DisplayItem::PushOpacity { alpha: 0.5 },
            DisplayItem::PopClip,
        ];
        assert!(render_rgba(&list, &[]).is_err());
    }

    #[test]
    fn group_opacity_composites_overlapping_children_once() {
        let mut list = list();
        let fill = DisplayItem::FillRect {
            node_id: 1,
            rect: Rect {
                x: 2.0,
                y: 2.0,
                w: 12.0,
                h: 12.0,
            },
            radius: 0.0,
            color: Rgba::BLACK,
        };
        list.items = vec![
            DisplayItem::PushOpacity { alpha: 0.5 },
            DisplayItem::PushOpacity { alpha: 0.5 },
            fill.clone(),
            fill,
            DisplayItem::PopOpacity,
            DisplayItem::PopOpacity,
        ];
        for render in [render_rgba, portable::render_rgba] {
            let frame = render(&list, &[]).unwrap();
            assert!(matches!(frame.rgba[(10 * 64 + 10) * 4], 190..=192));
        }
    }

    #[test]
    fn borders_stay_inside_the_layout_box() {
        let mut list = list();
        list.items = vec![DisplayItem::StrokeRect {
            node_id: 1,
            rect: Rect {
                x: 5.0,
                y: 5.0,
                w: 20.0,
                h: 20.0,
            },
            color: Rgba::BLACK,
            width: 2.0,
            radius: 3.0,
        }];
        for render in [render_rgba, portable::render_rgba] {
            let frame = render(&list, &[]).unwrap();
            let at = |x: usize| frame.rgba[(24 * 64 + x) * 4];
            assert_eq!([at(9), at(10), at(13), at(14)], [255, 0, 0, 255]);
        }
    }

    #[test]
    fn outer_shadow_fades_below_the_box_and_leaves_its_interior_clear() {
        let mut list = list();
        list.items = vec![DisplayItem::ShadowRect {
            node_id: 1,
            rect: Rect {
                x: 5.0,
                y: 5.0,
                w: 20.0,
                h: 12.0,
            },
            color: Rgba::BLACK,
            radius: 0.0,
            dx: 0.0,
            dy: 3.0,
            blur: 4.0,
        }];
        for render in [render_rgba, portable::render_rgba] {
            let frame = render(&list, &[]).unwrap();
            let at = |y: usize| frame.rgba[(y * 64 + 24) * 4];
            assert_eq!(at(24), 255);
            assert!(at(35) < at(40) && at(40) < at(45));
            assert!(at(35) < at(8));
        }
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn retina_color_orientation_and_text() {
        let mut list = list();
        list.items.push(DisplayItem::TextLine {
            font: None,
            node_id: 1,
            text: "F".into(),
            x: 3.0,
            y: 17.0,
            max_width: 20.0,
            font_size: 14.0,
            font_family: "Helvetica".into(),
            font_weight: 400,
            color: Rgba::BLACK,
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
        let ids: Vec<_> = (0..25)
            .map(|_| render_iosurface(&list, &[]).unwrap().0)
            .collect();
        assert!(take_iosurface_raw(ids[0]).is_null());
        // A direct host draw must leave the 24 outstanding media handles alone.
        let raw = render_owned_iosurface(&list, &[]).unwrap();
        assert!(!raw.is_null());
        unsafe {
            let surface = io_surface::IOSurface::wrap_under_create_rule(raw.cast());
            assert_eq!(
                io_surface::IOSurfaceGetWidth(surface.as_concrete_TypeRef()),
                64
            );
        }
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
    fn invalid_backing_dimensions_are_rejected_before_allocation() {
        let mut list = list();
        for width in [0.0, f32::NAN, f32::INFINITY, 4097.0] {
            list.viewport.width = width;
            assert!(render_rgba(&list, &[]).is_err());
            assert!(render_iosurface(&list, &[]).is_err());
        }
    }
}
