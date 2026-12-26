//! Optional compute renderer. Only PNG callers map a readback buffer.
//! Apple video and embedded views use a Metal texture backed by the destination IOSurface.
#[cfg(target_os = "macos")]
use super::macos::Fonts;
use super::*;
#[cfg(not(target_os = "macos"))]
use scene_ir::portable_text::Fonts;
use std::{collections::HashMap, num::NonZeroUsize, sync::Arc, time::Duration};
use vello::{
    kurbo::{Affine, Rect as Box2, RoundedRect, Shape, Stroke},
    peniko::{
        Blob, Color, Fill, Gradient, ImageAlphaType, ImageBrush, ImageData, ImageFormat, Mix,
    },
    util::RenderContext,
    AaConfig, RenderParams, Renderer, RendererOptions, Scene,
};
use wgpu::{Device, Queue, Texture, TextureFormat, TextureUsages};

// Sample masks avoid order-dependent floating-point coverage on glyph edges.
const AA: AaConfig = AaConfig::Msaa16;

// The Blob keeps its Arc alive, so the pointer key cannot be reused by another asset.
// Only assets used by the current frame survive each successful encode.
#[derive(Default)]
struct Resources {
    fonts: Fonts,
    blobs: HashMap<usize, (Blob<u8>, bool)>,
}

fn blob(
    cache: &mut HashMap<usize, (Blob<u8>, bool)>,
    key: usize,
    create: impl FnOnce() -> Blob<u8>,
) -> Blob<u8> {
    let (data, used) = cache.entry(key).or_insert_with(|| (create(), true));
    *used = true;
    data.clone()
}

struct Gpu {
    device: Device,
    queue: Queue,
    renderer: Renderer,
    resources: Resources,
    // Vello's image resolver keeps every drawn image until its atlas fills up.
    // Sticky, because a later image-free frame empties `resources` but not the resolver.
    has_images: bool,
    #[cfg(target_os = "macos")]
    blitter: wgpu::util::TextureBlitter,
}

// wgpu manages its own thread locals. A renderer in a TLS destructor can run
// after those have already been torn down. Drop it explicitly with the last tab.
static GPU: std::sync::Mutex<Option<Gpu>> = std::sync::Mutex::new(None);

fn lock_gpu() -> std::sync::MutexGuard<'static, Option<Gpu>> {
    GPU.lock().unwrap_or_else(|err| {
        // A panic interrupted the previous submission. Recreate the device and all caches.
        let mut slot = err.into_inner();
        *slot = None;
        GPU.clear_poison();
        slot
    })
}

pub fn shutdown() {
    *lock_gpu() = None;
}

/// Drop the renderer, and with it any decoded images of a discarded document.
/// Image-free sessions keep the warm device and pipelines.
pub fn discard_images() {
    let mut slot = lock_gpu();
    if slot.as_ref().is_some_and(|gpu| gpu.has_images) {
        *slot = None;
    }
}

fn ink(c: Rgba) -> Color {
    Color::from_rgba8(c.r, c.g, c.b, c.a)
}

fn bounds(r: Rect) -> Box2 {
    Box2::from_origin_size((r.x as f64, r.y as f64), (r.w as f64, r.h as f64))
}

fn rounded(r: Rect, radius: f32) -> RoundedRect {
    bounds(r).to_rounded_rect(radius as f64)
}

#[allow(clippy::too_many_arguments)]
#[cfg(target_os = "macos")]
fn draw_text(
    scene: &mut Scene,
    resources: &mut Resources,
    scale: Affine,
    text: &str,
    x: f32,
    y: f32,
    family: &str,
    size: f32,
    weight: u16,
    font: Option<&scene_ir::FontData>,
    color: Rgba,
) -> Result<(), String> {
    use core_foundation::string::CFString;
    use core_graphics::{geometry::CGAffineTransform, path::CGPathElementType::*};
    use core_text::{font::CTFont, font_descriptor::kCTFontColorGlyphsTrait};
    use std::cell::RefCell;
    use vello::kurbo::{BezPath, Point};

    if text.is_empty() || size <= 0. {
        return Ok(());
    }
    // CoreText resolves fallback faces and optical sizes. Use its actual glyphs and
    // advances so selecting Metal never changes wrapping, hit boxes or baselines.
    let line = macos::text_line(
        &mut resources.fonts,
        text,
        family,
        size,
        weight,
        color,
        font,
    );
    let baseline = y as f64 + line.get_typographic_bounds().ascent;
    let path = RefCell::new(BezPath::new());
    for run in line.glyph_runs().iter() {
        let face = run
            .attributes()
            .and_then(|attrs| attrs.find(CFString::new("NSFont"))?.downcast::<CTFont>())
            .ok_or("Missing CoreText run font")?;
        // ponytail: bitmap glyphs have no outline, so fail instead of dropping them.
        // Draw such runs through a Core Text bitmap if Vello must render emoji.
        if face.symbolic_traits() & kCTFontColorGlyphsTrait != 0 {
            return Err("Vello backend cannot draw colour glyphs".into());
        }
        for (&id, pos) in run.glyphs().iter().zip(run.positions().iter()) {
            let matrix =
                CGAffineTransform::new(1., 0., 0., -1., x as f64 + pos.x, baseline - pos.y);
            let Ok(outline) = face.create_path_for_glyph(id, &matrix) else {
                continue;
            };
            outline.apply(&|element| {
                let points = element.points();
                let p = |i: usize| Point::new(points[i].x, points[i].y);
                let mut path = path.borrow_mut();
                match element.element_type {
                    MoveToPoint => path.move_to(p(0)),
                    AddLineToPoint => path.line_to(p(0)),
                    AddQuadCurveToPoint => path.quad_to(p(0), p(1)),
                    AddCurveToPoint => path.curve_to(p(0), p(1), p(2)),
                    CloseSubpath => path.close_path(),
                }
            });
        }
    }
    scene.fill(Fill::NonZero, scale, ink(color), None, &path.into_inner());
    Ok(())
}

#[allow(clippy::too_many_arguments)]
#[cfg(not(target_os = "macos"))]
fn draw_text(
    scene: &mut Scene,
    resources: &mut Resources,
    scale: Affine,
    text: &str,
    mut x: f32,
    y: f32,
    family: &str,
    size: f32,
    weight: u16,
    font: Option<&scene_ir::FontData>,
    color: Rgba,
) -> Result<(), String> {
    if text.is_empty() || size <= 0. {
        return Ok(());
    }
    let run = resources
        .fonts
        .measure(text, family, size, weight, font)
        .ok_or("No usable font for GPU text")?;
    let data = blob(
        &mut resources.blobs,
        run.font_bytes.as_ptr() as usize,
        || Blob::new(Arc::new(run.font_bytes.clone())),
    );
    let face = vello::peniko::FontData::new(data, run.font_index);
    let glyphs = run
        .glyphs
        .glyph_infos()
        .iter()
        .zip(run.glyphs.glyph_positions())
        .map(|(glyph, p)| {
            let g = vello::Glyph {
                id: glyph.glyph_id,
                x: x + p.x_offset as f32 * run.scale,
                y: y + run.ascent - p.y_offset as f32 * run.scale,
            };
            x += p.x_advance as f32 * run.scale;
            g
        });
    scene
        .draw_glyphs(&face)
        .font_size(size)
        .transform(scale)
        .brush(ink(color))
        .draw(Fill::NonZero, glyphs);
    Ok(())
}

fn encode(
    list: &DisplayList,
    marks: &[SceneNode],
    resources: &mut Resources,
) -> Result<Scene, String> {
    let mut scene = Scene::new();
    // Custom font keys borrow this display list's asset identity.
    #[cfg(target_os = "macos")]
    resources.fonts.clear();
    let scale = Affine::scale(list.viewport.dpr as f64);
    let canvas = Box2::new(
        0.,
        0.,
        list.viewport.width as f64,
        list.viewport.height as f64,
    );
    for (_, used) in resources.blobs.values_mut() {
        *used = false;
    }
    for item in &list.items {
        match item {
            DisplayItem::PushClip { rect, radius } => {
                scene.push_clip_layer(Fill::NonZero, scale, &rounded(*rect, *radius))
            }
            DisplayItem::PushOpacity { alpha } => {
                scene.push_layer(Fill::NonZero, Mix::Normal, *alpha, scale, &canvas)
            }
            DisplayItem::PopClip | DisplayItem::PopOpacity => scene.pop_layer(),
            DisplayItem::FillRect {
                rect,
                color,
                radius,
                ..
            } => scene.fill(
                Fill::NonZero,
                scale,
                ink(*color),
                None,
                &rounded(*rect, *radius),
            ),
            DisplayItem::StrokeRect {
                rect,
                width,
                color,
                radius,
                ..
            } => {
                // Fill the ring like Core Graphics so square corners stay square.
                let mut ring = rounded(*rect, *radius).to_path(0.1);
                let inner = bounds(*rect).inset(-(*width as f64));
                if inner.width() > 0. && inner.height() > 0. {
                    ring.extend(
                        inner
                            .to_rounded_rect((*radius - *width).max(0.) as f64)
                            .path_elements(0.1),
                    );
                }
                scene.fill(Fill::EvenOdd, scale, ink(*color), None, &ring);
            }
            DisplayItem::GradientRect {
                rect,
                gradient,
                radius,
                ..
            } => {
                let angle = (gradient.angle_deg as f64).to_radians();
                let dir = vello::kurbo::Vec2::new(angle.sin(), -angle.cos());
                let b = bounds(*rect);
                let span = dir * ((b.width() * dir.x.abs() + b.height() * dir.y.abs()) * 0.5);
                let mut brush = Gradient::new_linear(b.center() - span, b.center() + span);
                brush.stops.extend(
                    gradient
                        .stops
                        .iter()
                        .map(|s| vello::peniko::ColorStop::from((s.position, ink(s.color)))),
                );
                scene.fill(Fill::NonZero, scale, &brush, None, &rounded(*rect, *radius));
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
                let shifted = Rect {
                    x: rect.x + dx,
                    y: rect.y + dy,
                    ..*rect
                };
                // A full-canvas clip per shadow silently overflows Vello's fixed tile buffer.
                // Cover only the blur kernel, plus 1px so the clip edge never meets the shadow's.
                let e = 2.5 * (*blur as f64 / 2.) + 1.;
                let mut outside = bounds(shifted)
                    .inflate(e, e)
                    .union(bounds(*rect))
                    .to_path(0.1);
                outside.extend(rounded(*rect, *radius).path_elements(0.1));
                scene.push_clip_layer(Fill::EvenOdd, scale, &outside);
                scene.draw_blurred_rounded_rect(
                    scale,
                    bounds(shifted),
                    ink(*color),
                    *radius as f64,
                    *blur as f64 / 2.,
                );
                scene.pop_layer();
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
                if *y < list.viewport.height {
                    draw_text(
                        &mut scene,
                        resources,
                        scale,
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
            DisplayItem::Image { rect, image, .. } => {
                if rect.w <= 0. || rect.h <= 0. {
                    continue;
                }
                let data = blob(&mut resources.blobs, Arc::as_ptr(image) as usize, || {
                    Blob::new(image.clone())
                });
                let brush = ImageBrush::new(ImageData {
                    data,
                    format: ImageFormat::Rgba8,
                    alpha_type: ImageAlphaType::Alpha,
                    width: image.width,
                    height: image.height,
                });
                let fit = Affine::translate((rect.x as f64, rect.y as f64))
                    * Affine::scale_non_uniform(
                        rect.w as f64 / image.width as f64,
                        rect.h as f64 / image.height as f64,
                    );
                scene.draw_image(&brush, scale * fit);
            }
        }
    }
    for node in marks {
        let Some(mark) = node.mark else { continue };
        let rect = node.box_rect;
        let badge =
            Box2::from_origin_size((rect.x as f64, (rect.y - 16.).max(0.) as f64), (22., 16.));
        let red = Color::from_rgb8(240, 40, 50);
        scene.stroke(&Stroke::new(1.5), scale, red, None, &bounds(rect));
        scene.fill(Fill::NonZero, scale, red, None, &badge);
        draw_text(
            &mut scene,
            resources,
            scale,
            &mark.to_string(),
            rect.x + 4.,
            badge.y0 as f32 + 2.,
            "system-ui",
            11.,
            700,
            None,
            Rgba::WHITE,
        )?;
    }
    resources.blobs.retain(|_, (_, used)| *used);
    Ok(scene)
}

impl Gpu {
    fn new() -> Result<Self, String> {
        let mut context = RenderContext::new();
        let index = pollster::block_on(context.device(None)).ok_or("No compatible wgpu device")?;
        let handle = context.devices.swap_remove(index);
        #[cfg(target_os = "macos")]
        if handle.adapter().get_info().backend != wgpu::Backend::Metal {
            return Err("Scene requires a Metal adapter".into());
        }
        let device = handle.device;
        let renderer = Renderer::new(
            &device,
            RendererOptions {
                use_cpu: false,
                antialiasing_support: [AA].into_iter().collect(),
                num_init_threads: NonZeroUsize::new(1),
                ..Default::default()
            },
        )
        .map_err(|e| e.to_string())?;
        #[cfg(target_os = "macos")]
        let blitter = wgpu::util::TextureBlitter::new(&device, TextureFormat::Bgra8Unorm);
        Ok(Self {
            device,
            renderer,
            queue: handle.queue,
            resources: Resources::default(),
            has_images: false,
            #[cfg(target_os = "macos")]
            blitter,
        })
    }
    fn finish(&self, encoder: wgpu::CommandEncoder) -> Result<(), String> {
        let submission = self.queue.submit([encoder.finish()]);
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(submission),
                timeout: Some(Duration::from_secs(10)),
            })
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    fn read(&self, texture: &Texture) -> Result<FrameBuffer, String> {
        let size = texture.size();
        let row = size.width * 4;
        let pitch = row.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(pitch) * u64::from(size.height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(pitch),
                    rows_per_image: None,
                },
            },
            size,
        );
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        self.queue.submit([encoder.finish()]);
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = tx.send(result);
            });
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(Duration::from_secs(10)),
            })
            .map_err(|e| e.to_string())?;
        rx.recv_timeout(Duration::from_secs(1))
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        let mapped = buffer
            .slice(..)
            .get_mapped_range()
            .map_err(|e| e.to_string())?;
        let mut rgba = Vec::with_capacity((row * size.height) as usize);
        for data in mapped.chunks_exact(pitch as usize) {
            rgba.extend_from_slice(&data[..row as usize]);
        }
        drop(mapped);
        buffer.unmap();
        Ok(FrameBuffer {
            width: size.width,
            height: size.height,
            rgba,
        })
    }

    #[cfg(target_os = "macos")]
    fn present(
        &self,
        texture: &Texture,
        surface: &objc2_io_surface::IOSurfaceRef,
    ) -> Result<(), String> {
        use objc2_metal::{
            MTLDevice, MTLPixelFormat, MTLStorageMode, MTLTextureDescriptor, MTLTextureType,
            MTLTextureUsage,
        };
        type Metal = wgpu::hal::api::Metal;
        let size = texture.size();
        let desc = wgpu::TextureDescriptor {
            label: None,
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: TextureFormat::Bgra8Unorm,
            usage: TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        };
        // The caller owns a fresh, unlocked, single-plane BGRA IOSurface matching
        // the render target. Both the imported texture and the surface stay live
        // until this queue submission finishes. Never reenter wgpu with the HAL guard.
        let target = unsafe {
            let native =
                MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                    MTLPixelFormat::BGRA8Unorm,
                    size.width as usize,
                    size.height as usize,
                    false,
                );
            native.setStorageMode(MTLStorageMode::Shared);
            native.setUsage(MTLTextureUsage::RenderTarget);
            let raw = {
                let hal = self.device.as_hal::<Metal>().ok_or("Missing Metal HAL")?;
                hal.raw_device()
                    .newTextureWithDescriptor_iosurface_plane(&native, surface, 0)
                    .ok_or("Cannot bind Metal IOSurface")?
            };
            let wrapped = wgpu::hal::metal::Device::texture_from_raw(
                raw,
                desc.format,
                MTLTextureType::Type2D,
                1,
                1,
                size.into(),
                None,
            );
            self.device.create_texture_from_hal::<Metal>(
                wrapped,
                &desc,
                wgpu::TextureUses::UNINITIALIZED,
            )
        };
        let mut encoder = self.device.create_command_encoder(&Default::default());
        self.blitter.copy(
            &self.device,
            &mut encoder,
            &texture.create_view(&Default::default()),
            &target.create_view(&Default::default()),
        );
        self.finish(encoder)
    }
}

fn render<T>(
    list: &DisplayList,
    marks: &[SceneNode],
    finish: impl FnOnce(&Gpu, &Texture) -> Result<T, String>,
) -> Result<T, String> {
    let (w, h) = backing_size(list)?;
    let mut slot = lock_gpu();
    if slot.is_none() {
        *slot = Some(Gpu::new()?);
    }
    let gpu = slot.as_mut().ok_or("Missing GPU context")?;
    let scene = encode(list, marks, &mut gpu.resources)?;
    gpu.has_images |= list
        .items
        .iter()
        .any(|item| matches!(item, DisplayItem::Image { .. }));
    let (width, height) = (w as u32, h as u32);
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: TextureFormat::Rgba8Unorm,
        usage: TextureUsages::STORAGE_BINDING
            | TextureUsages::TEXTURE_BINDING
            | TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    gpu.renderer
        .render_to_texture(
            &gpu.device,
            &gpu.queue,
            &scene,
            &texture.create_view(&Default::default()),
            &RenderParams {
                width,
                height,
                base_color: ink(list.background.over(Rgba::WHITE)),
                antialiasing_method: AA,
            },
        )
        .map_err(|e| e.to_string())?;
    finish(gpu, &texture)
}

pub fn rgba(list: &DisplayList, marks: &[SceneNode]) -> Result<FrameBuffer, String> {
    render(list, marks, Gpu::read)
}

#[cfg(target_os = "macos")]
pub fn surface(
    list: &DisplayList,
    marks: &[SceneNode],
    surface: &objc2_io_surface::IOSurfaceRef,
) -> Result<(), String> {
    render(list, marks, |gpu, texture| gpu.present(texture, surface))
}

#[cfg(test)]
mod tests {
    use super::*;
    use scene_ir::{GradientStop, Viewport};

    fn dashboard() -> DisplayList {
        let mut list = DisplayList {
            viewport: Viewport {
                width: 800.,
                height: 450.,
                dpr: 2.,
            },
            background: Rgba {
                r: 22,
                g: 38,
                b: 58,
                a: 255,
            },
            items: vec![],
        };
        let gradient = LinearGradient {
            angle_deg: 125.,
            stops: vec![
                GradientStop {
                    position: 0.,
                    color: Rgba {
                        r: 69,
                        g: 115,
                        b: 172,
                        a: 255,
                    },
                },
                GradientStop {
                    position: 1.,
                    color: Rgba {
                        r: 37,
                        g: 83,
                        b: 107,
                        a: 255,
                    },
                },
            ],
        };
        for i in 0..25 {
            let x = [8., 167., 326., 486., 645.][i % 5];
            let y = 91. + (i / 5) as f32 * 78.;
            let w = if i % 5 == 2 { 148. } else { 147. };
            list.items.push(DisplayItem::GradientRect {
                node_id: i,
                rect: Rect { x, y, w, h: 66. },
                gradient: gradient.clone(),
                radius: 8.,
            });
            for (offset, text) in [
                (12., format!("Sample {i}")),
                (33., format!("{}%", i * 31 % 100)),
            ] {
                list.items.push(DisplayItem::TextLine {
                    node_id: i,
                    text,
                    font: None,
                    font_family: "system-ui".into(),
                    x: x + 12.,
                    y: y + offset,
                    font_size: 18.,
                    font_weight: 400,
                    color: Rgba::WHITE,
                    max_width: w - 24.,
                });
            }
        }
        list
    }

    #[test]
    fn shared_resources_keep_their_ids() {
        use vello::low_level::vello_encoding::Patch;
        let mut display = dashboard();
        let image = Arc::new(scene_ir::ImageData {
            width: 1,
            height: 1,
            rgba: Arc::from([1, 2, 3, 255]),
        });
        for x in [3., 30.] {
            display.items.push(DisplayItem::Image {
                node_id: 100,
                rect: Rect {
                    x,
                    y: 0.,
                    w: 20.,
                    h: 20.,
                },
                image: image.clone(),
            });
        }
        let mut resources = Resources::default();
        let scene = encode(&display, &[], &mut resources).unwrap();
        let r = &scene.encoding().resources;
        let ids: Vec<_> = r
            .patches
            .iter()
            .filter_map(|p| match p {
                Patch::Image { image, .. } => Some(image.data.id()),
                _ => None,
            })
            .collect();
        assert_eq!(ids.len(), 2);
        assert_eq!(ids[0], ids[1]);
        let next = encode(&display, &[], &mut resources).unwrap();
        #[cfg(not(target_os = "macos"))]
        {
            let font = r.glyph_runs[0].font.data.id();
            assert!(r.glyph_runs.iter().all(|run| run.font.data.id() == font));
            assert_eq!(font, next.encoding().resources.glyph_runs[0].font.data.id());
        }
        #[cfg(target_os = "macos")]
        assert!(!resources.fonts.is_empty() && r.glyph_runs.is_empty());
        assert!(next
            .encoding()
            .resources
            .patches
            .iter()
            .any(|p| matches!(p,Patch::Image{image,..} if image.data.id()==ids[0])));
        display.items.clear();
        encode(&display, &[], &mut resources).unwrap();
        assert!(resources.blobs.is_empty());
    }

    #[test]
    fn interrupted_gpu_submission_recovers() {
        let _ = std::panic::catch_unwind(|| {
            let _guard = lock_gpu();
            panic!("interrupted");
        });
        shutdown();
        assert!(!GPU.is_poisoned());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn fresh_dashboard_renders_are_byte_identical() {
        let list = dashboard();
        let first = rgba(&list, &[]).unwrap();
        for i in 1..24 {
            let frame = rgba(&list, &[]).unwrap();
            if first.rgba != frame.rgba {
                let offset = first
                    .rgba
                    .iter()
                    .zip(&frame.rgba)
                    .position(|(a, b)| a != b)
                    .unwrap();
                panic!(
                    "frame {i}, pixel ({},{}), channel {}: {} != {}",
                    (offset / 4) % 1600,
                    offset / 6400,
                    offset % 4,
                    first.rgba[offset],
                    frame.rgba[offset]
                );
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn outer_shadow_preserves_transparent_interior() {
        let mut list = dashboard();
        list.background = Rgba::WHITE;
        list.items = vec![DisplayItem::ShadowRect {
            node_id: 1,
            rect: Rect {
                x: 5.,
                y: 5.,
                w: 20.,
                h: 12.,
            },
            color: Rgba::BLACK,
            radius: 1.,
            dx: 0.,
            dy: 3.,
            blur: 4.,
        }];
        let frame = rgba(&list, &[]).unwrap();
        let at = |y: usize| frame.rgba[(y * 1600 + 24) * 4];
        assert_eq!(at(24), 255);
        assert!(at(35) < at(40) && at(40) < at(45));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn many_shadows_keep_the_background() {
        // Full-canvas shadow clips need 600 * 5700 tiles, past Vello's 2^21 budget.
        let mut list = dashboard();
        list.items = (0..600)
            .map(|i| DisplayItem::ShadowRect {
                node_id: i,
                rect: Rect {
                    x: 10. + (i % 30) as f32 * 25.,
                    y: 10. + (i / 30) as f32 * 20.,
                    w: 4.,
                    h: 4.,
                },
                color: Rgba::BLACK,
                radius: 2.,
                dx: 0.,
                dy: 2.,
                blur: 4.,
            })
            .collect();
        let frame = rgba(&list, &[]).unwrap();
        // Every pixel in the untouched bottom strip must survive tile pressure.
        assert!(frame.rgba[880 * 1600 * 4..]
            .chunks_exact(4)
            .all(|pixel| pixel == [22, 38, 58, 255]));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn discarding_a_document_releases_drawn_images() {
        let mut list = dashboard();
        list.items.push(DisplayItem::Image {
            node_id: 100,
            rect: Rect {
                x: 0.,
                y: 0.,
                w: 20.,
                h: 20.,
            },
            image: Arc::new(scene_ir::ImageData {
                width: 1,
                height: 1,
                rgba: Arc::from([1, 2, 3, 255]),
            }),
        });
        assert!(render(&list, &[], |gpu, _| Ok(gpu.has_images)).unwrap());
        crate::discard_surfaces("closed");
        assert!(!lock_gpu().as_ref().is_some_and(|gpu| gpu.has_images));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn colour_glyphs_fail_and_keep_the_context() {
        let mut list = dashboard();
        list.items = vec![DisplayItem::TextLine {
            node_id: 1,
            text: "\u{1F680} Launch".into(),
            font: None,
            font_family: "system-ui".into(),
            x: 4.,
            y: 4.,
            font_size: 18.,
            font_weight: 400,
            color: Rgba::BLACK,
            max_width: 200.,
        }];
        let err = rgba(&list, &[]).unwrap_err();
        assert!(err.contains("colour glyphs"), "{err}");
        rgba(&dashboard(), &[]).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn square_borders_keep_square_corners() {
        let mut list = dashboard();
        list.background = Rgba::WHITE;
        list.items = vec![DisplayItem::StrokeRect {
            node_id: 1,
            rect: Rect {
                x: 10.,
                y: 10.,
                w: 100.,
                h: 60.,
            },
            color: Rgba::BLACK,
            width: 12.,
            radius: 0.,
        }];
        let frame = rgba(&list, &[]).unwrap();
        let at = |x: usize, y: usize| frame.rgba[(y * 1600 + x) * 4];
        assert!(at(20, 20) < 16);
        assert_eq!(at(60, 60), 255);
    }
}
