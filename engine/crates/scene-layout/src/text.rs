#[derive(Debug, Clone)]
pub struct WrappedText {
    pub lines: Vec<String>,
    pub widths: Vec<f32>,
    pub total_height: f32,
    pub max_line_width: f32,
}

#[cfg(target_os = "macos")]
pub fn measure_text_width(text: &str, font_family: &str, font_size: f32, font_weight: u16) -> f32 {
    use core_foundation::attributed_string::CFMutableAttributedString;
    use core_foundation::base::{CFRange, TCFType};
    use core_foundation::string::CFString;
    use core_text::font::{new_from_name, CTFont};
    use core_text::line::CTLine;
    use core_text::string_attributes::kCTFontAttributeName;

    if text.is_empty() {
        return 0.0;
    }
    let resolved = resolve_macos_font_name(font_family, font_weight);
    let font: CTFont = new_from_name(&resolved, font_size as f64)
        .or_else(|_| new_from_name(".AppleSystemUIFont", font_size as f64))
        .unwrap_or_else(|_| new_from_name("Helvetica", font_size as f64).expect("Helvetica"));
    let mut attr = CFMutableAttributedString::new();
    let cf_text = CFString::new(text);
    attr.replace_str(&cf_text, CFRange::init(0, 0));
    let range = CFRange::init(0, cf_text.char_len());
    unsafe {
        attr.set_attribute(range, kCTFontAttributeName, &font);
    }
    let line = CTLine::new_with_attributed_string(attr.as_concrete_TypeRef());
    line.get_typographic_bounds().width as f32
}

#[cfg(target_os = "macos")]
pub fn resolve_macos_font_name(family: &str, weight: u16) -> String {
    let fam = family.trim().to_ascii_lowercase();
    let bold = weight >= 600;
    match fam.as_str() {
        "system-ui" | "-apple-system" | "sf pro" | "sf pro text" | "" => {
            if bold { ".AppleSystemUIFontBold".into() } else { ".AppleSystemUIFont".into() }
        }
        "monospace" | "ui-monospace" | "jetbrains mono" | "sf mono" => {
            if bold { "Menlo-Bold".into() } else { "Menlo-Regular".into() }
        }
        "serif" => {
            if bold { "Times-Bold".into() } else { "Times-Roman".into() }
        }
        _ => family.to_string(),
    }
}

#[cfg(not(target_os = "macos"))]
pub fn measure_text_width(text: &str, _font_family: &str, font_size: f32, font_weight: u16) -> f32 {
    let factor = if font_weight >= 600 { 0.58 } else { 0.53 };
    text.chars().count() as f32 * font_size * factor
}

pub fn wrap_text(
    text: &str,
    max_width: Option<f32>,
    font_family: &str,
    font_size: f32,
    font_weight: u16,
    line_height: f32,
) -> WrappedText {
    let mut lines = Vec::new();
    let mut widths = Vec::new();
    let limit = max_width.filter(|w| *w > 1.0 && w.is_finite());

    for raw_para in text.split('\n') {
        let para = raw_para.split_whitespace().collect::<Vec<_>>();
        if para.is_empty() {
            lines.push(String::new());
            widths.push(0.0);
            continue;
        }
        let mut current = String::new();
        for word in para {
            let candidate = if current.is_empty() {
                word.to_string()
            } else {
                format!("{current} {word}")
            };
            let w = measure_text_width(&candidate, font_family, font_size, font_weight);
            if let Some(lim) = limit {
                if !current.is_empty() && w > lim {
                    widths.push(measure_text_width(&current, font_family, font_size, font_weight));
                    lines.push(std::mem::take(&mut current));
                    current.push_str(word);
                    continue;
                }
            }
            current = candidate;
        }
        if !current.is_empty() {
            widths.push(measure_text_width(&current, font_family, font_size, font_weight));
            lines.push(current);
        }
    }
    if lines.is_empty() {
        lines.push(String::new());
        widths.push(0.0);
    }
    let max_line_width = widths.iter().copied().fold(0.0f32, f32::max);
    let total_height = lines.len() as f32 * line_height;
    WrappedText { lines, widths, total_height, max_line_width }
}
