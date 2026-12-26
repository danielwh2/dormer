//! Offscreen CPU painter. CSS coordinates are top-down, and the backing store is premultiplied RGBA.
use super::*;
use scene_ir::{portable_text::Fonts, FontData};
use skrifa::{
    outline::{DrawSettings, OutlinePen},
    prelude::*,
};
use tiny_skia::{
    Color, FillRule, FilterQuality, GradientStop, Mask, Paint, Path, PathBuilder, Pixmap,
    PixmapPaint, PixmapRef, Point, Shader, SpreadMode, Transform,
};

fn color(c: Rgba) -> Color {
    Color::from_rgba8(c.r, c.g, c.b, c.a)
}

fn solid(c: Rgba) -> Paint<'static> {
    Paint {
        shader: Shader::SolidColor(color(c)),
        ..Paint::default()
    }
}

fn rounded(rect: Rect, radius: f32) -> Option<Path> {
    let Rect { x, y, w, h } = rect;
    if w <= 0. || h <= 0. {
        return None;
    }
    let r = radius.min(w * 0.5).min(h * 0.5);
    if r <= 0. {
        return Some(PathBuilder::from_rect(tiny_skia::Rect::from_xywh(
            x, y, w, h,
        )?));
    }
    // Cubic quarter circles, with the control point 4/3 tan(pi/8) radii from the endpoint.
    let k = 0.552_284_8 * r;
    let (right, bottom) = (x + w, y + h);
    let mut p = PathBuilder::new();
    p.move_to(x + r, y);
    p.line_to(right - r, y);
    p.cubic_to(right - r + k, y, right, y + r - k, right, y + r);
    p.line_to(right, bottom - r);
    p.cubic_to(
        right,
        bottom - r + k,
        right - r + k,
        bottom,
        right - r,
        bottom,
    );
    p.line_to(x + r, bottom);
    p.cubic_to(x + r - k, bottom, x, bottom - r + k, x, bottom - r);
    p.line_to(x, y + r);
    p.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    p.close();
    p.finish()
}

fn gradient_paint(rect: Rect, gradient: &LinearGradient) -> Option<Paint<'static>> {
    let (dx, cos) = gradient.angle_deg.to_radians().sin_cos();
    let dy = -cos;
    let half = (rect.w * dx.abs() + rect.h * dy.abs()) * 0.5;
    let (x, y) = rect.center();
    let stops = gradient
        .stops
        .iter()
        .map(|s| GradientStop::new(s.position, color(s.color)))
        .collect();
    let shader = tiny_skia::LinearGradient::new(
        Point::from_xy(x - dx * half, y - dy * half),
        Point::from_xy(x + dx * half, y + dy * half),
        stops,
        SpreadMode::Pad,
        Transform::identity(),
    )?;
    Some(Paint {
        shader,
        ..Paint::default()
    })
}

struct Pen(PathBuilder);
impl OutlinePen for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, y);
    }
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.0.quad_to(cx, cy, x, y);
    }
    fn curve_to(&mut self, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32) {
        self.0.cubic_to(a, b, c, d, x, y);
    }
    fn close(&mut self) {
        self.0.close();
    }
}

#[allow(clippy::too_many_arguments)]
fn text_line(
    canvas: &mut Pixmap,
    fonts: &mut Fonts,
    clip: Option<&Mask>,
    dpr: f32,
    text: &str,
    mut x: f32,
    y: f32,
    family: &str,
    size: f32,
    weight: u16,
    custom: Option<&FontData>,
    ink: Rgba,
) -> Result<(), String> {
    if text.is_empty() || size <= 0. || y * dpr >= canvas.height() as f32 {
        return Ok(());
    }
    let run = fonts
        .measure(text, family, size, weight, custom)
        .ok_or("No usable font for text")?;
    let outlines = run.font.outline_glyphs();
    let paint = solid(ink);
    for (glyph, pos) in run
        .glyphs
        .glyph_infos()
        .iter()
        .zip(run.glyphs.glyph_positions())
    {
        let left = x + pos.x_offset as f32 * run.scale;
        let baseline = y + run.ascent - pos.y_offset as f32 * run.scale;
        x += pos.x_advance as f32 * run.scale;
        let outline = outlines
            .get(GlyphId::new(glyph.glyph_id))
            .ok_or("Font contains no outline for glyph")?;
        let mut pen = Pen(PathBuilder::new());
        let settings = DrawSettings::unhinted(Size::new(size), LocationRef::default());
        outline
            .draw(settings, &mut pen)
            .map_err(|_| "Invalid glyph outline")?;
        if let Some(path) = pen.0.finish() {
            let transform = Transform::from_row(dpr, 0., 0., -dpr, left * dpr, baseline * dpr);
            canvas.fill_path(&path, &paint, FillRule::Winding, transform, clip);
        }
    }
    Ok(())
}

fn intersect(mask: &mut Mask, parent: &Mask) {
    for (a, b) in mask.data_mut().iter_mut().zip(parent.data()) {
        *a = ((*a as u16 * *b as u16 + 127) / 255) as u8;
    }
}

// Sliding horizontal average, transposed so the next pass blurs the other axis.
fn blur_pass(src: &[u8], dst: &mut [u8], w: usize, h: usize, radius: usize) {
    for (y, row) in src.chunks_exact(w).enumerate() {
        let mut sum: usize = row.iter().take(radius).map(|&v| v as usize).sum();
        for x in 0..w {
            if x + radius < w {
                sum += row[x + radius] as usize;
            }
            dst[x * h + y] = ((sum + radius) / (radius * 2 + 1)) as u8;
            if x >= radius {
                sum -= row[x - radius] as usize;
            }
        }
    }
}

pub fn render_rgba(list: &DisplayList, marks: &[SceneNode]) -> Result<FrameBuffer, String> {
    let (w, h) = backing_size(list)?;
    let (width, height) = (w as u32, h as u32);
    let dpr = list.viewport.dpr;
    let scale = Transform::from_scale(dpr, dpr);
    let new_canvas = || Pixmap::new(width, height).ok_or("Invalid portable surface size");
    let new_mask = || Mask::new(width, height).ok_or("Invalid portable mask size");
    let mut canvas = new_canvas()?;
    canvas.fill(color(list.background.over(Rgba::WHITE)));
    let mut fonts = Fonts::default();
    let mut clips = Vec::<Mask>::new();
    let mut groups = Vec::new();
    for item in &list.items {
        let clip = clips.last();
        match item {
            DisplayItem::PushClip { rect, radius } => {
                if (clips.len() + 1) * w * h > 256 * 1024 * 1024 {
                    return Err("Clip masks exceed the raster budget".into());
                }
                let mut mask = new_mask()?;
                if let Some(path) = rounded(*rect, *radius) {
                    mask.fill_path(&path, FillRule::Winding, true, scale);
                }
                if let Some(parent) = clip {
                    intersect(&mut mask, parent);
                }
                clips.push(mask);
            }
            DisplayItem::PopClip => {
                clips.pop();
            }
            DisplayItem::PushOpacity { alpha } => {
                groups.push((std::mem::replace(&mut canvas, new_canvas()?), *alpha));
            }
            DisplayItem::PopOpacity => {
                let (mut parent, opacity) = groups.pop().ok_or("Unbalanced opacity group")?;
                let paint = PixmapPaint {
                    opacity,
                    ..PixmapPaint::default()
                };
                parent.draw_pixmap(0, 0, canvas.as_ref(), &paint, Transform::identity(), None);
                canvas = parent;
            }
            DisplayItem::FillRect {
                rect,
                color,
                radius,
                ..
            } => {
                if let Some(path) = rounded(*rect, *radius) {
                    canvas.fill_path(&path, &solid(*color), FillRule::Winding, scale, clip);
                }
            }
            DisplayItem::GradientRect {
                rect,
                gradient,
                radius,
                ..
            } => {
                if let (Some(path), Some(paint)) =
                    (rounded(*rect, *radius), gradient_paint(*rect, gradient))
                {
                    canvas.fill_path(&path, &paint, FillRule::Winding, scale, clip);
                }
            }
            DisplayItem::StrokeRect {
                rect,
                color,
                width,
                radius,
                ..
            } => {
                let Some(outer) = rounded(*rect, *radius) else {
                    continue;
                };
                let mut border = PathBuilder::new();
                border.push_path(&outer);
                let inner = Rect {
                    x: rect.x + width,
                    y: rect.y + width,
                    w: rect.w - 2. * width,
                    h: rect.h - 2. * width,
                };
                if let Some(path) = rounded(inner, radius - width) {
                    border.push_path(&path);
                }
                if let Some(path) = border.finish() {
                    canvas.fill_path(&path, &solid(*color), FillRule::EvenOdd, scale, clip);
                }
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
                let Some(path) = rounded(*rect, *radius) else {
                    continue;
                };
                let mut shadow = new_mask()?;
                shadow.fill_path(
                    &path,
                    FillRule::Winding,
                    true,
                    scale.pre_translate(*dx, *dy),
                );
                let radius = ((blur * dpr / 2.).round() as usize).min(w.max(h));
                if radius > 0 {
                    let mut scratch = vec![0; w * h];
                    for _ in 0..3 {
                        blur_pass(shadow.data(), &mut scratch, w, h, radius);
                        blur_pass(&scratch, shadow.data_mut(), h, w, radius);
                    }
                }
                let mut outside = new_mask()?;
                outside.fill_path(&path, FillRule::Winding, true, scale);
                outside.invert();
                intersect(&mut shadow, &outside);
                if let Some(parent) = clip {
                    intersect(&mut shadow, parent);
                }
                let viewport = tiny_skia::Rect::from_xywh(0., 0., width as f32, height as f32)
                    .ok_or("Invalid viewport")?;
                canvas.fill_rect(
                    viewport,
                    &solid(*color),
                    Transform::identity(),
                    Some(&shadow),
                );
            }
            DisplayItem::Image { rect, image, .. } => {
                if rect.w <= 0. || rect.h <= 0. {
                    continue;
                }
                let mut pixels = image.rgba.to_vec();
                for px in pixels.chunks_exact_mut(4) {
                    let alpha = px[3] as u16;
                    for c in &mut px[..3] {
                        *c = ((*c as u16 * alpha + 127) / 255) as u8;
                    }
                }
                let source = PixmapRef::from_bytes(&pixels, image.width, image.height)
                    .ok_or("Invalid image")?;
                let image_scale = Transform::from_row(
                    rect.w * dpr / image.width as f32,
                    0.,
                    0.,
                    rect.h * dpr / image.height as f32,
                    rect.x * dpr,
                    rect.y * dpr,
                );
                let paint = PixmapPaint {
                    quality: FilterQuality::Bilinear,
                    ..PixmapPaint::default()
                };
                canvas.draw_pixmap(0, 0, source, &paint, image_scale, clip);
            }
            DisplayItem::TextLine {
                text,
                x,
                y,
                font_family,
                font_size,
                font_weight,
                color,
                font,
                ..
            } => {
                text_line(
                    &mut canvas,
                    &mut fonts,
                    clip,
                    dpr,
                    text,
                    *x,
                    *y,
                    font_family,
                    *font_size,
                    *font_weight,
                    font.as_deref(),
                    *color,
                )?;
            }
        }
    }
    let red = solid(Rgba {
        r: 242,
        g: 51,
        b: 51,
        a: 255,
    });
    for node in marks {
        let Some(mark) = node.mark else {
            continue;
        };
        let rect = node.box_rect;
        let Some(path) = rounded(rect, 0.) else {
            continue;
        };
        canvas.stroke_path(
            &path,
            &red,
            &tiny_skia::Stroke {
                width: 1.5,
                ..Default::default()
            },
            scale,
            None,
        );
        let y = (rect.y - 16.).max(0.);
        if let Some(badge) = tiny_skia::Rect::from_xywh(rect.x, y, 22., 16.) {
            canvas.fill_rect(badge, &red, scale, None);
            text_line(
                &mut canvas,
                &mut fonts,
                None,
                dpr,
                &mark.to_string(),
                rect.x + 4.,
                y + 2.,
                "sans-serif",
                11.,
                700,
                None,
                Rgba::WHITE,
            )?;
        }
    }
    Ok(FrameBuffer {
        width,
        height,
        rgba: canvas.take(),
    })
}
