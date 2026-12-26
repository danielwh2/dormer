use crate::css::WhiteSpace;
#[cfg(target_os = "macos")]
use core_text::font::{new_from_name, CTFont};
use scene_ir::FontData;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct WrappedText {
    pub lines: Vec<String>,
    pub widths: Vec<f32>,
    pub total_height: f32,
    pub max_line_width: f32,
    pub last_line_wrapped: bool,
    /// Some line ended because the next word did not fit.
    pub soft_wrapped: bool,
}

// Measure and paint share this cache for one frame. No page text survives the layout call.
pub(crate) struct TextMeasurer<'a> {
    custom: &'a BTreeMap<String, Arc<FontData>>,
    #[cfg(not(target_os = "macos"))]
    portable: scene_ir::portable_text::Fonts,
    #[cfg(target_os = "macos")]
    fonts: HashMap<(String, u32), CTFont>,
    widths: HashMap<(String, u32, u16, String), f32>,
}

impl<'a> TextMeasurer<'a> {
    pub fn new(custom: &'a BTreeMap<String, Arc<FontData>>) -> Self {
        Self {
            custom,
            #[cfg(target_os = "macos")]
            fonts: HashMap::new(),
            #[cfg(not(target_os = "macos"))]
            portable: scene_ir::portable_text::Fonts::default(),
            widths: HashMap::new(),
        }
    }

    pub fn custom_font(&self, family: &str) -> Option<&'a Arc<FontData>> {
        if self.custom.is_empty() {
            return None;
        }
        self.custom.get(&family.to_ascii_lowercase())
    }

    #[cfg(target_os = "macos")]
    fn font(&mut self, family: &str, size: f32, weight: u16) -> &CTFont {
        let custom = self.custom_font(family);
        let name = custom
            .map(|f| f.family.clone())
            .unwrap_or_else(|| scene_ir::resolve_macos_font_name(family, weight));
        self.fonts
            .entry((name, size.to_bits()))
            .or_insert_with_key(|(name, _)| {
                if let Some(ct) =
                    custom.and_then(|f| core_text::font::new_from_buffer(&f.bytes).ok())
                {
                    return ct.clone_with_font_size(size as f64);
                }
                new_from_name(name, size as f64)
                    .or_else(|_| new_from_name(".AppleSystemUIFont", size as f64))
                    .unwrap_or_else(|_| new_from_name("Helvetica", size as f64).expect("Helvetica"))
            })
    }

    pub fn normal_height(&mut self, family: &str, size: f32, weight: u16) -> f32 {
        #[cfg(not(target_os = "macos"))]
        {
            let font = self.custom_font(family).map(Arc::as_ref);
            if let Some(metrics) = self.portable.measure("", family, size, weight, font) {
                return metrics.height;
            }
        }
        #[cfg(target_os = "macos")]
        {
            let font = self.font(family, size, weight);
            (font.ascent().round() + font.descent().round() + font.leading().round()).max(1.0)
                as f32
        }
        #[cfg(not(target_os = "macos"))]
        {
            (size * 1.2).round().max(1.0)
        }
    }

    #[cfg(target_os = "macos")]
    fn measure_native(&mut self, text: &str, family: &str, size: f32, weight: u16) -> f32 {
        use core_foundation::attributed_string::CFMutableAttributedString;
        use core_foundation::base::{CFRange, TCFType};
        use core_foundation::string::CFString;
        use core_text::line::CTLine;
        use core_text::string_attributes::kCTFontAttributeName;

        let font = self.font(family, size, weight);
        let mut attr = CFMutableAttributedString::new();
        let cf_text = CFString::new(text);
        attr.replace_str(&cf_text, CFRange::init(0, 0));
        let range = CFRange::init(0, cf_text.char_len());
        // CoreText exports its attribute key as an extern static.
        attr.set_attribute(range, unsafe { kCTFontAttributeName }, font);
        CTLine::new_with_attributed_string(attr.as_concrete_TypeRef())
            .get_typographic_bounds()
            .width as f32
    }

    fn measure(&mut self, text: &str, family: &str, size: f32, weight: u16) -> f32 {
        #[cfg(not(target_os = "macos"))]
        {
            let font = self.custom_font(family).map(Arc::as_ref);
            if let Some(metrics) = self.portable.measure(text, family, size, weight, font) {
                return metrics.width;
            }
        }
        #[cfg(target_os = "macos")]
        {
            self.measure_native(text, family, size, weight)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let factor = if weight >= 600 { 0.58 } else { 0.53 };
            text.chars().count() as f32 * size * factor
        }
    }

    fn width(&mut self, text: &str, family: &str, size: f32, weight: u16) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        if text.len() > 512 || family.len() > 128 {
            return self.measure(text, family, size, weight);
        }
        let key = (family.to_owned(), size.to_bits(), weight, text.to_owned());
        if let Some(&width) = self.widths.get(&key) {
            return width;
        }
        let width = self.measure(text, family, size, weight);
        if self.widths.len() < 4096 {
            self.widths.insert(key, width);
        }
        width
    }

    /// Lay `text` out in lines. A `\n` always ends a line. The style decides whether runs of
    /// spaces keep their width and whether a long line wraps.
    #[allow(clippy::too_many_arguments)]
    pub fn wrap_text(
        &mut self,
        text: &str,
        white_space: WhiteSpace,
        max_width: Option<f32>,
        family: &str,
        size: f32,
        weight: u16,
        line_height: f32,
    ) -> WrappedText {
        let mut lines = Vec::new();
        let mut widths = Vec::new();
        let mut last_line_wrapped = false;
        let mut soft_wrapped = false;
        let limit = max_width.filter(|_| white_space.wraps());
        let limit = limit.unwrap_or(f32::INFINITY).max(0.0);
        let mut measure = |s: &str| self.width(s, family, size, weight);
        // A line end before the end of the block starts no new line.
        for raw in text.strip_suffix('\n').unwrap_or(text).split('\n') {
            last_line_wrapped = false;
            let para = if white_space.keeps_spaces() {
                raw.to_owned()
            } else {
                raw.split_whitespace().collect::<Vec<_>>().join(" ")
            };
            let width = measure(&para);
            if width <= limit || !para.contains([' ', '-']) {
                lines.push(para);
                widths.push(width);
                continue;
            }
            // Use word advances to choose breaks. Shape each emitted line as a unit.
            // With kept spaces, a run of them is a row of empty words and breaks like one.
            let space = measure(" ");
            let mut current = String::new();
            let mut used = 0.0;
            let mut gap = false;
            for piece in para.split_inclusive([' ', '-']) {
                // A visible hyphen stays on the first line. A space at a break does not.
                let word = piece.strip_suffix(' ').unwrap_or(piece);
                let w = measure(word);
                if !current.is_empty()
                    && !word.is_empty()
                    && used + (if gap { space } else { 0.0 }) + w > limit
                {
                    last_line_wrapped = true;
                    soft_wrapped = true;
                    let line = current.trim_end_matches(' ');
                    widths.push(measure(line));
                    lines.push(line.to_owned());
                    current.clear();
                    used = 0.0;
                } else if gap {
                    current.push(' ');
                    used += space;
                }
                current.push_str(word);
                used += w;
                gap = piece.ends_with(' ');
            }
            if gap {
                current.push(' ');
            }
            widths.push(measure(&current));
            lines.push(current);
        }
        let max_line_width = widths.iter().copied().fold(0.0f32, f32::max);
        let total_height = lines.len() as f32 * line_height;
        WrappedText {
            lines,
            widths,
            total_height,
            max_line_width,
            last_line_wrapped,
            soft_wrapped,
        }
    }
}
