//! The portable layout and painter use identical font selection and shaping.
use crate::FontData;
use fontdb::{Database, Family, Query, Weight};
use harfrust::{GlyphBuffer, ShapeOptions, ShaperData, UnicodeBuffer};
use skrifa::{
    instance::{LocationRef, Size},
    FontRef, MetadataProvider,
};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

struct Face {
    bytes: Arc<[u8]>,
    index: u32,
    shaper: ShaperData,
}

impl Face {
    fn new(bytes: Arc<[u8]>, index: u32) -> Option<Self> {
        let font = FontRef::from_index(&bytes, index).ok()?;
        let shaper = ShaperData::new(&font);
        Some(Self {
            bytes,
            index,
            shaper,
        })
    }

    fn system(family: &str, weight: u16) -> Option<Self> {
        let preferred = match family {
            "serif" => [
                Family::Serif,
                Family::Name("DejaVu Serif"),
                Family::Name("Liberation Serif"),
            ],
            "monospace" | "ui-monospace" => [
                Family::Monospace,
                Family::Name("DejaVu Sans Mono"),
                Family::Name("Liberation Mono"),
            ],
            _ => [
                Family::Name(family),
                Family::SansSerif,
                Family::Name("DejaVu Sans"),
            ],
        };
        let fallback = [
            Family::SansSerif,
            Family::Name("Liberation Sans"),
            Family::Name("Noto Sans"),
            Family::Name("Helvetica"),
        ];
        // For generic Apple families, try fontdb's default faces first. A
        // missing face or a custom family falls back to full system discovery.
        #[cfg(target_os = "macos")]
        if matches!(
            family,
            "system-ui" | "sans-serif" | "monospace" | "ui-monospace" | "serif"
        ) {
            static GENERIC: OnceLock<Database> = OnceLock::new();
            let db = GENERIC.get_or_init(|| {
                let mut db = Database::new();
                let dir = std::path::Path::new("/System/Library/Fonts/Supplemental");
                for family in ["Arial", "Courier New", "Times New Roman"] {
                    for suffix in [".ttf", " Bold.ttf"] {
                        let _ = db.load_font_file(dir.join(format!("{family}{suffix}")));
                    }
                }
                db
            });
            if let Some(id) = db.query(&Query {
                families: &preferred,
                weight: Weight(weight),
                ..Default::default()
            }) {
                if let Some(face) = db
                    .with_face_data(id, |data, index| Self::new(Arc::from(data), index))
                    .flatten()
                {
                    return Some(face);
                }
            }
        }
        static SYSTEM: OnceLock<Database> = OnceLock::new();
        let db = SYSTEM.get_or_init(|| {
            let mut db = Database::new();
            db.load_system_fonts();
            db
        });
        let lookup = |families: &[Family<'_>]| {
            db.query(&Query {
                families,
                weight: Weight(weight),
                ..Query::default()
            })
        };
        let id = lookup(&preferred)
            .or_else(|| lookup(&fallback))
            .or_else(|| {
                db.faces()
                    .min_by_key(|face| &face.post_script_name)
                    .map(|face| face.id)
            })?;
        db.with_face_data(id, |bytes, index| Self::new(Arc::from(bytes), index))?
    }
}

#[derive(Default)]
pub struct Fonts {
    faces: HashMap<(String, u16, usize), Face>,
}

pub struct Metrics<'a> {
    pub font_bytes: &'a Arc<[u8]>,
    pub font_index: u32,
    pub width: f32,
    pub height: f32,
    pub ascent: f32,
    pub scale: f32,
    pub font: FontRef<'a>,
    pub glyphs: GlyphBuffer,
}

impl Fonts {
    pub fn measure(
        &mut self,
        text: &str,
        family: &str,
        size: f32,
        weight: u16,
        custom: Option<&FontData>,
    ) -> Option<Metrics<'_>> {
        if !size.is_finite() || size <= 0.0 {
            return None;
        }
        let key = (
            family.to_owned(),
            weight,
            custom.map_or(0, |f| f.bytes.as_ptr() as usize),
        );
        if !self.faces.contains_key(&key) {
            let face = custom
                .and_then(|f| Face::new(f.bytes.clone(), 0))
                .or_else(|| Face::system(family, weight))?;
            // Bound the frame-local cache even when CSS requests many families.
            if self.faces.len() >= 16
                || self.faces.values().map(|v| v.bytes.len()).sum::<usize>() + face.bytes.len()
                    > 32 * 1024 * 1024
            {
                self.faces.clear();
            }
            self.faces.insert(key.clone(), face);
        }
        let face = self.faces.get(&key)?;
        let font = FontRef::from_index(&face.bytes, face.index).ok()?;
        let metrics = font.metrics(Size::new(size), LocationRef::default());
        if metrics.units_per_em == 0 {
            return None;
        }
        let scale = size / metrics.units_per_em as f32;
        let mut buffer = UnicodeBuffer::new();
        buffer.push_str(text);
        buffer.guess_segment_properties();
        let glyphs = face
            .shaper
            .shaper(&font)
            .build()
            .shape(buffer, ShapeOptions::new());
        let width = glyphs
            .glyph_positions()
            .iter()
            .map(|p| p.x_advance as f32)
            .sum::<f32>()
            * scale;
        Some(Metrics {
            font_bytes: &face.bytes,
            font_index: face.index,
            width,
            height: (metrics.ascent - metrics.descent + metrics.leading)
                .round()
                .max(1.0),
            ascent: metrics.ascent,
            scale,
            font,
            glyphs,
        })
    }
}
