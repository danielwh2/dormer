//! Local, descriptor-relative resources. A fork can replay only bytes its parent saw.
use super::{open_beneath, DomArena, File, MAX_DOCUMENT_BYTES};
use cssparser::{Parser, Token};
use scene_ir::{FontData, ImageData};
use std::{
    collections::{BTreeMap, HashSet},
    io::{Cursor, Read},
    sync::Arc,
};

const MAX_RESOURCES: usize = 256;
const MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_IMAGE_BYTES: usize = 64 * 1024 * 1024;
const ORIGIN: &str = "kit://app/";

#[derive(Clone)]
pub struct Script {
    pub url: String,
    pub source: Arc<str>,
    pub module: bool,
}

#[derive(Default, Clone)]
pub struct Assets {
    files: BTreeMap<String, Arc<[u8]>>,
    bitmaps: BTreeMap<String, Arc<ImageData>>,
    bytes: usize,
    decoded: usize,
    pub replaying: bool,
}

fn path(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or("")
}

fn resolve(base: &str, reference: &str) -> Result<String, String> {
    let name = path(reference.trim());
    if name.is_empty()
        || name.len() > 8192
        || name.starts_with("//")
        || name.contains(['\\', '%'])
        || name.chars().any(char::is_control)
    {
        return Err("Invalid local resource URL".into());
    }
    let mut parts = Vec::new();
    let relative = if let Some(local) = name.strip_prefix(ORIGIN) {
        local
    } else if let Some(local) = name.strip_prefix('/') {
        local
    } else {
        let source = path(base)
            .strip_prefix(ORIGIN)
            .ok_or("Missing local base")?;
        if let Some((dir, _)) = source.rsplit_once('/') {
            parts.extend(dir.split('/').filter(|s| !s.is_empty()));
        }
        name
    };
    for part in relative.split('/') {
        match part {
            "." | "" => (),
            ".." => {
                parts.pop().ok_or("Resource outside local root")?;
            }
            _ if part.contains(':') => return Err("Non-local resources require WebKit".into()),
            _ => parts.push(part),
        }
    }
    if parts.is_empty() || parts.len() > 128 {
        return Err("Invalid asset path".into());
    }
    Ok(format!("{ORIGIN}{}", parts.join("/")))
}

/// Whether a `unicode-range` takes in plain Latin letters. One face is kept per family, so a
/// subset for another script must not stand in for it.
fn covers_latin(ranges: &str) -> bool {
    let mut parsed = false;
    for range in ranges.split(',') {
        let Some(hex) = range.trim().strip_prefix(['U', 'u']) else {
            continue;
        };
        let hex = hex.trim_start_matches('+');
        let (low, high) = match hex.split_once('-') {
            Some((low, high)) => (low.to_owned(), high.to_owned()),
            None => (hex.replace('?', "0"), hex.replace('?', "F")),
        };
        let ends = (
            u32::from_str_radix(&low, 16),
            u32::from_str_radix(&high, 16),
        );
        if let (Ok(low), Ok(high)) = ends {
            if (low..=high).contains(&('a' as u32)) {
                return true;
            }
            parsed = true;
        }
    }
    // A range nobody can read limits nothing.
    !parsed
}

pub fn read_file(root: &File, relative: &str) -> Result<Vec<u8>, String> {
    let file = open_beneath(
        root.try_clone().map_err(|e| e.to_string())?,
        relative,
        false,
    )?;
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.len() > MAX_DOCUMENT_BYTES {
        return Err("Expected a regular asset up to 8 MiB".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_DOCUMENT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_DOCUMENT_BYTES {
        return Err("Asset exceeds 8 MiB limit".into());
    }
    Ok(bytes)
}

impl Assets {
    fn get(&mut self, root: &File, url: &str) -> Result<Arc<[u8]>, String> {
        if let Some(data) = self.files.get(url) {
            return Ok(data.clone());
        }
        if self.replaying {
            return Err("Unrecorded resource during replay".into());
        }
        if self.files.len() >= MAX_RESOURCES {
            return Err("Local resource count exceeded".into());
        }
        let data = read_file(
            root,
            url.strip_prefix(ORIGIN).ok_or("Invalid asset origin")?,
        )?;
        if self.bytes + data.len() > MAX_BYTES {
            return Err("Asset budget exceeds 32 MiB".into());
        }
        self.bytes += data.len();
        let data: Arc<[u8]> = data.into();
        self.files.insert(url.to_owned(), data.clone());
        Ok(data)
    }

    pub fn module(
        &mut self,
        root: &File,
        base: &str,
        name: &str,
    ) -> Result<(String, String), String> {
        if !name.starts_with("./")
            && !name.starts_with("../")
            && !name.starts_with('/')
            && !name.starts_with(ORIGIN)
        {
            return Err("Bare module specifiers require a local bundle".into());
        }
        let url = resolve(base, name)?;
        let data = self.get(root, &url)?;
        let source = std::str::from_utf8(&data).map_err(|_| "Expected UTF-8 module")?;
        Ok((url, source.to_owned()))
    }

    pub fn scripts(
        &mut self,
        dom: &DomArena,
        root: Option<&File>,
        base: &str,
    ) -> Result<Vec<Script>, String> {
        if let Some(dir) = root {
            for id in dom.collect_tags("link") {
                let preload = dom.attr(id, "rel").is_some_and(|rel| {
                    rel.split_ascii_whitespace()
                        .any(|v| v.eq_ignore_ascii_case("modulepreload"))
                });
                if let (true, Some(href)) = (preload, dom.attr(id, "href")) {
                    let bytes = self.get(dir, &resolve(base, href)?)?;
                    std::str::from_utf8(&bytes).map_err(|_| "Expected UTF-8 module preload")?;
                }
            }
        }
        let mut immediate = Vec::new();
        let mut deferred = Vec::new();
        let mut total = 0;
        let mut modules = HashSet::new();
        for id in dom.collect_tags("script") {
            let ty = dom
                .attr(id, "type")
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if !matches!(
                ty.as_str(),
                "" | "text/javascript" | "application/javascript" | "module"
            ) {
                continue;
            }
            let module = ty == "module";
            if !module && dom.attr(id, "nomodule").is_some() {
                continue;
            }
            let src = dom.attr(id, "src");
            let (url, source) = if let Some(name) = src {
                let url = resolve(base, name)?;
                let data = self.get(root.ok_or("External scripts require a local root")?, &url)?;
                (
                    url,
                    std::str::from_utf8(&data)
                        .map_err(|_| "Expected UTF-8 script")?
                        .to_string(),
                )
            } else {
                (format!("{base}#script-{id}"), dom.text_content(id))
            };
            if source.trim().is_empty() || (module && !modules.insert(url.clone())) {
                continue;
            }
            total += source.len();
            if total > MAX_BYTES {
                return Err("Script budget exceeded".into());
            }
            let script = Script {
                url,
                source: source.into(),
                module,
            };
            if module || (src.is_some() && dom.attr(id, "defer").is_some()) {
                deferred.push(script)
            } else {
                immediate.push(script)
            }
        }
        immediate.extend(deferred);
        Ok(immediate)
    }

    /// The address of each stylesheet link, in document order.
    pub fn sheet_links(dom: &DomArena) -> impl Iterator<Item = &String> {
        dom.collect_tags("link").into_iter().filter_map(|id| {
            let attrs = dom.attrs(id)?;
            let mut rel = attrs.get("rel")?.split_ascii_whitespace();
            attrs
                .get("href")
                .filter(|_| rel.any(|v| v.eq_ignore_ascii_case("stylesheet")))
        })
    }

    pub fn styles(
        &mut self,
        dom: &mut DomArena,
        root: &File,
        base: &str,
    ) -> Result<Vec<(String, String)>, String> {
        let mut sheets = Vec::new();
        let mut total = 0;
        for href in Self::sheet_links(dom).cloned().collect::<Vec<_>>() {
            let bytes = resolve(base, &href)
                .and_then(|url| Ok((self.get(root, &url)?, url)))
                .map_err(|e| format!("{href}: {e}"));
            let (bytes, url) = bytes?;
            total += bytes.len();
            if total > MAX_DOCUMENT_BYTES as usize {
                return Err("CSS budget exceeded".into());
            }
            let css = std::str::from_utf8(&bytes).map_err(|_| "Expected UTF-8 CSS")?;
            self.fonts(dom, root, &url, css)?;
            sheets.push((href, css.to_owned()));
        }
        for (_, css) in dom.stylesheets() {
            self.fonts(dom, root, base, &css)?;
        }
        Ok(sheets)
    }

    fn fonts(
        &mut self,
        dom: &mut DomArena,
        root: &File,
        base: &str,
        css: &str,
    ) -> Result<(), String> {
        if !css
            .as_bytes()
            .windows(10)
            .any(|w| w.eq_ignore_ascii_case(b"@font-face"))
        {
            return Ok(());
        }
        let mut parser = Parser::new(css);
        while let Ok(token) = parser.next() {
            if !matches!(token,Token::AtKeyword(k) if k.eq_ignore_ascii_case("font-face")) {
                continue;
            }
            if !matches!(parser.next(), Ok(Token::CurlyBracketBlock)) {
                continue;
            }
            let Ok(decls) = parser.parse_nested_block(|block| {
                let start = block.position();
                while block.next().is_ok() {}
                Ok::<_, cssparser::ParseError<()>>(scene_layout::css::parse_declarations(
                    block.slice_from(start),
                ))
            }) else {
                continue;
            };
            let value = |name: &str| {
                decls
                    .iter()
                    .find(|d| d.property == name)
                    .map(|d| d.value.as_str())
            };
            let (Some(family), Some(src)) = (value("font-family"), value("src")) else {
                continue;
            };
            let family = family.trim().trim_matches(['\'', '"']).to_ascii_lowercase();
            if family.is_empty()
                || dom.fonts.contains_key(&family)
                || value("font-style") == Some("italic")
            {
                continue;
            }
            if value("unicode-range").is_some_and(|ranges| !covers_latin(ranges)) {
                continue;
            }
            let mut input = Parser::new(src);
            let Ok(name) = input.expect_url() else {
                continue;
            };
            let url = resolve(base, &name)?;
            let data = self.get(root, &url)?;
            let decoded = if data.starts_with(b"wOF2") {
                let size = data
                    .get(16..20)
                    .and_then(|s| s.try_into().ok())
                    .map(u32::from_be_bytes)
                    .ok_or("Invalid WOFF2")?;
                if size > MAX_DOCUMENT_BYTES as u32 {
                    return Err("Font exceeds 8 MiB".into());
                }
                Arc::from(wuff::decompress_woff2(&data).map_err(|_| "Invalid WOFF2")?)
            } else {
                data
            };
            if decoded.len() > MAX_DOCUMENT_BYTES as usize
                || self.decoded + decoded.len() > MAX_IMAGE_BYTES
            {
                return Err("Decoded asset budget exceeded".into());
            }
            use read_fonts::TableProvider;
            let font = read_fonts::FontRef::from_index(&decoded, 0)
                .map_err(|_| "Invalid OpenType font")?;
            font.head().map_err(|_| "Invalid font header")?;
            font.cmap().map_err(|_| "Missing character map")?;
            self.decoded += decoded.len();
            dom.fonts.insert(
                family.clone(),
                Arc::new(FontData {
                    bytes: decoded,
                    family,
                }),
            );
        }
        Ok(())
    }

    pub fn images(&mut self, dom: &mut DomArena, root: &File, base: &str) -> Result<(), String> {
        for id in dom.collect_tags("img") {
            let Some(src) = dom.attr(id, "src").map(str::to_owned) else {
                continue;
            };
            if dom.images.contains_key(&src) {
                continue;
            }
            let url = resolve(base, &src)?;
            if let Some(bitmap) = self.bitmaps.get(&url) {
                dom.images.insert(src, bitmap.clone());
                continue;
            }
            let data = self.get(root, &url)?;
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(8192);
            limits.max_image_height = Some(8192);
            limits.max_alloc = Some((MAX_IMAGE_BYTES - self.decoded) as u64);
            let mut reader = image::ImageReader::new(Cursor::new(&data))
                .with_guessed_format()
                .map_err(|e| e.to_string())?;
            reader.limits(limits);
            let image = reader
                .decode()
                .map_err(|_| "Expected a bounded PNG or JPEG")?;
            let (width, height) = (image.width(), image.height());
            let size = width as usize * height as usize * 4;
            if size > MAX_IMAGE_BYTES - self.decoded {
                return Err("Decoded asset budget exceeded".into());
            }
            self.decoded += size;
            let bitmap = Arc::new(ImageData {
                width,
                height,
                rgba: image.into_rgba8().into_raw().into(),
            });
            self.bitmaps.insert(url, bitmap.clone());
            dom.images.insert(src, bitmap);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paths_are_canonical_and_stay_on_the_local_origin() {
        let base = "kit://app/page/nested/index.html";
        for bad in [
            "//example.org/a",
            "file:///tmp/a",
            "https://example.org/a",
            "../../../x",
            "/%2e%2e/x",
            "a\\b",
            "data:text/html,x",
            "kit://other/x",
        ] {
            assert!(resolve(base, bad).is_err(), "{bad}");
        }
        assert_eq!(
            resolve(base, "../app.js?v=2").unwrap(),
            "kit://app/page/app.js"
        );
        assert_eq!(resolve(base, "/app.js").unwrap(), "kit://app/app.js");
    }

    #[test]
    fn a_font_face_counts_only_when_its_range_has_latin_letters() {
        // The subsets a hosted font is split into.
        for (ranges, latin) in [
            (
                "U+0000-00FF, U+0131, U+0152-0153, U+02BB-02BC, U+2000-206F, U+FEFF, U+FFFD",
                true,
            ),
            (
                "U+0100-02BA, U+02BD-02C5, U+02C7-02CC, U+1E00-1E9F, U+A720-A7FF",
                false,
            ),
            (
                "U+0460-052F, U+1C80-1C8A, U+20B4, U+2DE0-2DFF, U+A640-A69F, U+FE2E-FE2F",
                false,
            ),
            (
                "U+0301, U+0400-045F, U+0490-0491, U+04B0-04B1, U+2116",
                false,
            ),
            ("U+0370-0377, U+037A-037F, U+0384-038A", false),
            ("u+0-7f", true),
            ("U+00??", true),
            ("U+4??", false),
            ("U+61", true),
            ("U+0041-005A", false),
            ("nonsense", true),
            ("", true),
        ] {
            assert_eq!(covers_latin(ranges), latin, "{ranges}");
        }
    }
}
