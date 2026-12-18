//! Thai OpenType shaping (`harfrust` GSUB/GPOS) and embedded subset Type3 fonts for PDF export
//! and printing.
//!
//! Shaping with `harfrust::script::THAI` eliminates floating tone marks (วรรณยุกต์ลอย), applies
//! contextual `ccmp`/`mark`/`mkmk` positioning for ascender consonants (`ป ฝ ฟ`) and descender
//! consonants (`ญ ฐ`), and positions mixed Latin/punctuation/symbols on a consistent baseline.
//! `ActualText` and `/ToUnicode` preserve the exact logical UTF-8 Thai text for copy and search.

use std::{borrow::Cow, collections::BTreeMap, fmt::Write as _, sync::OnceLock};

use harfrust::{Direction, ShaperData, ShaperInstance, UnicodeBuffer};
use skrifa::{
    FontRef, MetadataProvider,
    instance::Size,
    outline::{DrawSettings, OutlinePen},
};

use crate::{CID_FONT, EXT_FONT, Error, FONT_COUNT, Font, Run, arabic::unicode_string, n, pdf_ext_string, pdf_string, pdf_utf16_string, run_kind};

include!(concat!(env!("OUT_DIR"), "/thai_fonts.rs"));

const MAX_TEXT_BYTES: usize = 128 * 1024;
const MAX_OUTLINE_BYTES: usize = 256 * 1024;
const MAX_SUBSET_BYTES: usize = 64 * 1024 * 1024;
const MAX_SUBSET_GLYPHS: usize = 16_384;
const SYNTHETIC_BOLD_STROKE: f32 = 30.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shaping {
    Plain,
    Shaped,
    NoFont,
}

pub(crate) fn needed(text: &str) -> bool {
    text.chars().any(|ch| matches!(ch as u32, 0x0E00..=0x0E7F))
}

pub(crate) fn shaping(font: Font, text: &str) -> Shaping {
    if font == Font::Symbol || !needed(text) {
        return Shaping::Plain;
    }
    match face(bold(font)) {
        Ok(None) => Shaping::NoFont,
        Ok(Some(_)) | Err(_) => Shaping::Shaped,
    }
}

pub(crate) fn shaped(font: Font, text: &str) -> bool {
    shaping(font, text) == Shaping::Shaped
}

fn bold(font: Font) -> bool {
    matches!(
        font,
        Font::HelveticaBold | Font::HelveticaBoldOblique | Font::TimesBold | Font::TimesBoldItalic | Font::CourierBold | Font::CourierBoldOblique
    )
}

fn italic(font: Font) -> bool {
    matches!(
        font,
        Font::HelveticaOblique
            | Font::HelveticaBoldOblique
            | Font::TimesItalic
            | Font::TimesBoldItalic
            | Font::CourierOblique
            | Font::CourierBoldOblique
    )
}

struct Face {
    bytes: Cow<'static, [u8]>,
    index: u32,
    data: ShaperData,
    instance: ShaperInstance,
    synthetic_bold: bool,
}

impl Face {
    fn new(bytes: Cow<'static, [u8]>, index: u32, is_bold: bool) -> Result<Self, Error> {
        let font = FontRef::from_index(&bytes, index).map_err(|e| Error(format!("Invalid Thai PDF font: {e}")))?;
        if !"กขคงจ่้๊๋ิีุู".chars().all(|ch| font.charmap().map(ch).is_some()) {
            return Err(Error("The PDF font lacks Thai glyphs".into()));
        }
        let hr_font = harfrust::FontRef::from_index(&bytes, index).map_err(|e| Error(format!("Invalid Thai PDF font: {e}")))?;
        let data = ShaperData::new(&hr_font);
        let instance = ShaperInstance::from_variations(&hr_font, [("wght", if is_bold { 700.0 } else { 400.0 })]);
        Ok(Self { bytes, index, data, instance, synthetic_bold: false })
    }

    fn font(&self) -> Result<FontRef<'_>, Error> {
        FontRef::from_index(&self.bytes, self.index).map_err(|e| Error(format!("Invalid Thai PDF font: {e}")))
    }

    fn harfrust_font(&self) -> Result<harfrust::FontRef<'_>, Error> {
        harfrust::FontRef::from_index(&self.bytes, self.index).map_err(|e| Error(format!("Invalid Thai PDF font: {e}")))
    }
}

/// Cached Thai face per weight (scanned once per process for fast PDF export and printing).
fn face(is_bold: bool) -> Result<Option<&'static Face>, Error> {
    static REGULAR: OnceLock<Result<Option<Face>, Error>> = OnceLock::new();
    static BOLD: OnceLock<Result<Option<Face>, Error>> = OnceLock::new();
    let cache = if is_bold { &BOLD } else { &REGULAR };
    cache.get_or_init(|| find_face(THAI_FONTS, &system_font_dirs(), is_bold)).as_ref().map(Option::as_ref).map_err(Error::clone)
}

fn loaded_face(font: Font) -> Result<&'static Face, Error> {
    face(bold(font))?.ok_or_else(|| Error("Thai PDF export needs a Thai font (e.g. TH Sarabun New, Sarabun, Leelawadee UI, or Noto Sans Thai)".into()))
}

fn bundled_match(fonts: &[(&str, u32, &'static [u8])], is_bold: bool) -> Option<(u32, &'static [u8])> {
    fonts
        .iter()
        .find(|(name, index, bytes)| if is_bold { name.ends_with(":Bold") || has_weight_axis(bytes, *index) } else { !name.ends_with(":Bold") })
        .map(|&(_, index, bytes)| (index, bytes))
}

fn bundled_fallback<'a>(fonts: &[(&'a str, u32, &'static [u8])], is_bold: bool) -> Option<(&'a str, u32, &'static [u8])> {
    fonts.iter().find(|(name, _, _)| is_bold || !name.ends_with(":Bold")).copied()
}

fn has_weight_axis(bytes: &[u8], index: u32) -> bool {
    FontRef::from_index(bytes, index).is_ok_and(|font| font.axes().iter().any(|axis| axis.tag() == skrifa::raw::types::Tag::new(b"wght")))
}

#[cfg(not(target_arch = "wasm32"))]
fn system_font_dirs() -> Vec<std::path::PathBuf> {
    use std::path::PathBuf;
    let mut dirs: Vec<PathBuf> = [
        "/usr/share/fonts/truetype/noto",
        "/usr/share/fonts/opentype/noto",
        "/usr/share/fonts/noto",
        "/usr/share/fonts/google-noto-vf",
        "/usr/share/fonts/truetype/tlwg",
        "/usr/share/fonts/thai-scalable",
        "/usr/share/fonts/TTF",
        "/usr/local/share/fonts",
        "/System/Library/Fonts/Supplemental",
        "/System/Library/Fonts",
        "/Library/Fonts",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        let home = PathBuf::from(home);
        dirs.extend([home.join(".local/share/fonts"), home.join(".fonts"), home.join("Library/Fonts")]);
    }
    if let Some(root) = std::env::var_os("WINDIR") {
        dirs.push(PathBuf::from(root).join("Fonts"));
    }
    if let Some(root) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(PathBuf::from(root).join("Microsoft/Windows/Fonts"));
    }
    dirs
}

#[cfg(target_arch = "wasm32")]
fn system_font_dirs() -> Vec<std::path::PathBuf> {
    Vec::new()
}

/// Official Thai and standard platform Thai font filenames in priority order.
const REGULAR_CANDIDATES: &[&str] = &[
    "THSarabunNew.ttf",
    "THSarabun.ttf",
    "Sarabun-Regular.ttf",
    "CSPrakas.otf",
    "Kanit-Regular.ttf",
    "NotoSansThai-Regular.ttf",
    "NotoSansThai.ttf",
    "NotoSansThai[wght].ttf",
    "LeelawUI.ttf",
    "Leelawad.ttf",
    "angsana.ttc",
    "cordia.ttc",
    "browalia.ttc",
    "tahoma.ttf",
    "Thonburi.ttc",
    "SukhumvitSet.ttc",
    "Garuda.ttf",
    "micross.ttf",
];

const BOLD_CANDIDATES: &[&str] = &[
    "THSarabunNew Bold.ttf",
    "THSarabunNew-Bold.ttf",
    "THSarabun Bold.ttf",
    "Sarabun-Bold.ttf",
    "CSPrakasBold.otf",
    "Kanit-Bold.ttf",
    "NotoSansThai-Bold.ttf",
    "NotoSansThai[wght].ttf",
    "LeelaUIb.ttf",
    "Leelawdb.ttf",
    "tahomabd.ttf",
    "Garuda-Bold.ttf",
];

fn read_font_bytes(path: &std::path::Path) -> Result<Option<Vec<u8>>, Error> {
    use std::io::Read as _;
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(Error(format!("Cannot read Thai PDF font {}: {e}", path.display()))),
    };
    let mut bytes = Vec::new();
    file.take((64 << 20) + 1).read_to_end(&mut bytes).map_err(|e| Error(format!("Cannot read Thai PDF font: {e}")))?;
    if bytes.len() > 64 << 20 {
        return Err(Error("Thai PDF font exceeds 64 MiB".into()));
    }
    Ok(Some(bytes))
}

fn find_face(bundled: &[(&str, u32, &'static [u8])], dirs: &[std::path::PathBuf], is_bold: bool) -> Result<Option<Face>, Error> {
    if let Some((index, bytes)) = bundled_match(bundled, is_bold) {
        return Face::new(Cow::Borrowed(bytes), index, is_bold).map(Some);
    }
    let candidates = if is_bold { BOLD_CANDIDATES } else { REGULAR_CANDIDATES };
    for name in candidates {
        for dir in dirs {
            let path = dir.join(name);
            let Some(bytes) = read_font_bytes(&path)? else { continue };
            if is_bold && name.contains("[wght]") && !has_weight_axis(&bytes, 0) {
                continue;
            }
            if let Ok(face) = Face::new(Cow::Owned(bytes), 0, is_bold) {
                return Ok(Some(face));
            }
        }
    }
    // If bold was requested and no dedicated bold Thai face exists, synthesize bold from regular.
    if is_bold {
        if let Some((name, index, bytes)) = bundled_fallback(bundled, true) {
            let mut face = Face::new(Cow::Borrowed(bytes), index, true)?;
            face.synthetic_bold = !name.ends_with(":Bold") && !has_weight_axis(bytes, index);
            return Ok(Some(face));
        }
        for name in REGULAR_CANDIDATES {
            for dir in dirs {
                let path = dir.join(name);
                let Some(bytes) = read_font_bytes(&path)? else { continue };
                let has_wght = has_weight_axis(&bytes, 0);
                if let Ok(mut face) = Face::new(Cow::Owned(bytes), 0, true) {
                    face.synthetic_bold = !has_wght;
                    return Ok(Some(face));
                }
            }
        }
    }
    Ok(None)
}

/// Normalizes malformed Thai combining-mark orders (floating tone marks) before shaping.
fn normalize_thai_order(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        let is_tone = matches!(ch, '\u{0E48}'..='\u{0E4B}');
        if is_tone
            && let Some(&next) = chars.get(i + 1)
            && matches!(next, '\u{0E31}' | '\u{0E34}'..='\u{0E3A}' | '\u{0E47}')
        {
            out.push(next);
            out.push(ch);
            i += 2;
            continue;
        }
        if ch == '\u{0E33}'
            && let Some(&next) = chars.get(i + 1)
            && matches!(next, '\u{0E48}'..='\u{0E4B}')
        {
            out.push(next);
            out.push(ch);
            i += 2;
            continue;
        }
        out.push(ch);
        i += 1;
    }
    out
}

fn is_line_break(ch: char) -> bool {
    matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

#[derive(Debug)]
pub(crate) enum Item {
    Glyph { id: u32, x: f32, y: f32, source: String },
    Latin { text: String, x: f32 },
    Ext { text: String, x: f32 },
    Cid { text: String, x: f32 },
}

pub(crate) struct Layout {
    pub items: Vec<Item>,
    pub width: f32,
}

/// Shapes `text` containing Thai with `harfrust::script::THAI` (GSUB+GPOS).
/// Positions are in 1/1000 em, matching the Type3 font matrix.
pub(crate) fn layout(font: Font, text: &str) -> Result<Layout, Error> {
    if text.len() > MAX_TEXT_BYTES {
        return Err(Error("Thai PDF text exceeds the 128 KiB per-line limit".into()));
    }
    let face = loaded_face(font)?;
    let raw = face.font()?;
    let hr_raw = face.harfrust_font()?;
    let shaper = face.data.shaper(&hr_raw).instance(Some(&face.instance)).build();
    let units = shaper.units_per_em();
    if units <= 0 {
        return Err(Error("Thai PDF font has invalid units per em".into()));
    }
    let scale = 1000.0 / units as f32;
    let normalized = normalize_thai_order(text);
    let single_line: String = normalized.chars().map(|ch| if is_line_break(ch) { ' ' } else { ch }).collect();
    let line = single_line.as_str();

    let mut spans = Vec::new();
    let mut start = 0;
    let mut embedded = None;
    for (i, ch) in line.char_indices() {
        let supported = raw.charmap().map(ch).is_some() && !is_line_break(ch);
        if embedded.is_some_and(|v| v != supported) {
            spans.push((start..i, embedded.unwrap_or(false)));
            start = i;
        }
        embedded = Some(supported);
    }
    if start < line.len() {
        spans.push((start..line.len(), embedded.unwrap_or(false)));
    }

    let mut out = Layout { items: Vec::new(), width: 0.0 };
    for (span, supported) in spans {
        let part = line.get(span.clone()).ok_or_else(|| Error("Invalid PDF text boundary".into()))?;
        if !supported {
            push_fallback_runs(font, part, &mut out);
            continue;
        }
        shape_thai_span(&shaper, line, span, part, scale, &mut out)?;
    }
    Ok(out)
}

fn push_fallback_runs(font: Font, part: &str, out: &mut Layout) {
    let chars: Vec<char> = part.chars().collect();
    for run in chars.chunk_by(|a, b| run_kind(*a) == run_kind(*b)) {
        let (text, x) = (run.iter().collect(), out.width);
        out.width += run.iter().map(|&ch| f32::from(font.char_width(ch))).sum::<f32>();
        out.items.push(match run.first().map(|&ch| run_kind(ch)) {
            Some(Run::Cid) => Item::Cid { text, x },
            Some(Run::Ext) => Item::Ext { text, x },
            _ => Item::Latin { text, x },
        });
    }
}

fn shape_thai_span(
    shaper: &harfrust::Shaper<'_>,
    full_line: &str,
    span: std::ops::Range<usize>,
    part: &str,
    scale: f32,
    out: &mut Layout,
) -> Result<(), Error> {
    let mut buffer = UnicodeBuffer::new();
    buffer.push_str(part);
    buffer.set_pre_context(full_line.get(..span.start).unwrap_or_default());
    buffer.set_post_context(full_line.get(span.end..).unwrap_or_default());
    buffer.set_direction(Direction::LeftToRight);
    buffer.set_flags(harfrust::BufferFlags::REMOVE_DEFAULT_IGNORABLES);
    if needed(part) {
        buffer.set_script(harfrust::script::THAI);
    }
    buffer.guess_segment_properties();
    let shaped = shaper.shape(buffer, harfrust::ShapeOptions::new());
    let mut clusters: Vec<_> = shaped.glyph_infos().iter().map(|g| g.cluster as usize).collect();
    clusters.push(part.len());
    clusters.sort_unstable();
    clusters.dedup();

    let mut previous_cluster = None;
    for (info, pos) in shaped.glyph_infos().iter().zip(shaped.glyph_positions()) {
        if info.glyph_id == 0 {
            return Err(Error("The Thai PDF font produced a missing glyph".into()));
        }
        let cluster = info.cluster as usize;
        let source = if previous_cluster == Some(cluster) {
            String::new()
        } else {
            let index = clusters.binary_search(&cluster).map_err(|_| Error("Invalid PDF glyph cluster".into()))?;
            let end = clusters.get(index + 1).copied().ok_or_else(|| Error("Invalid PDF glyph cluster".into()))?;
            part.get(cluster..end).ok_or_else(|| Error("Invalid PDF glyph cluster".into()))?.to_string()
        };
        previous_cluster = Some(cluster);
        out.items.push(Item::Glyph {
            id: info.glyph_id,
            x: out.width + pos.x_offset as f32 * scale,
            y: pos.y_offset as f32 * scale,
            source,
        });
        out.width += pos.x_advance as f32 * scale;
    }
    Ok(())
}

pub(crate) fn vertical_extents(font: Font, text: &str) -> Result<(f32, f32), Error> {
    let layout = layout(font, text)?;
    let face = loaded_face(font)?;
    let raw = face.font()?;
    let metrics = raw.glyph_metrics(Size::new(1000.0), skrifa::instance::LocationRef::new(face.instance.coords()));
    let (mut ascent, mut descent) = (0.0_f32, 0.0_f32);
    for item in layout.items {
        match item {
            Item::Glyph { id, y, .. } => {
                let (bottom, top) = if let Some(bounds) = metrics.bounds(id.into()) {
                    (bounds.y_min, bounds.y_max)
                } else {
                    let glyph = raw.outline_glyphs().get(id.into()).ok_or_else(|| Error("Missing Thai PDF glyph outline".into()))?;
                    let mut pen = Pen::default();
                    glyph
                        .draw(DrawSettings::unhinted(Size::new(1000.0), skrifa::instance::LocationRef::new(face.instance.coords())), &mut pen)
                        .map_err(|e| Error(format!("Cannot measure Thai PDF glyph: {e}")))?;
                    if pen.full {
                        return Err(Error("Thai PDF glyph exceeds the outline size limit".into()));
                    }
                    (pen.bounds[1], pen.bounds[3])
                };
                ascent = ascent.max(y + top);
                descent = descent.max(-y - bottom);
            }
            Item::Latin { .. } | Item::Ext { .. } | Item::Cid { .. } => {
                ascent = ascent.max(800.0);
                descent = descent.max(220.0);
            }
        }
    }
    Ok((ascent, descent))
}

#[derive(Default)]
pub(crate) struct Subset {
    keys: BTreeMap<(u32, bool, bool, String), usize>,
    glyphs: Vec<Glyph>,
    bytes: usize,
    pub(crate) uses_cid: bool,
    pub(crate) uses_ext: [bool; FONT_COUNT],
}

struct Glyph {
    path: String,
    width: f32,
    source: String,
    bounds: [f32; 4],
    emboldened: bool,
}

fn glyph_procedure(glyph: &Glyph) -> String {
    if glyph.emboldened {
        format!("{} 0 d0\n{} w 1 j\n{}B\n", n(glyph.width), n(SYNTHETIC_BOLD_STROKE), glyph.path)
    } else {
        format!("{} 0 d0\n{}f\n", n(glyph.width), glyph.path)
    }
}

impl Subset {
    fn insert(&mut self, font: Font, id: u32, source: String) -> Result<usize, Error> {
        let key = (id, bold(font), italic(font), source.clone());
        if let Some(index) = self.keys.get(&key) {
            return Ok(*index);
        }
        if self.glyphs.len() >= MAX_SUBSET_GLYPHS {
            return Err(Error("PDF page has too many distinct Thai glyphs".into()));
        }
        let face = loaded_face(font)?;
        let raw = face.font()?;
        let location = skrifa::instance::LocationRef::new(face.instance.coords());
        let glyph = raw.outline_glyphs().get(id.into()).ok_or_else(|| Error("Missing Thai PDF glyph outline".into()))?;
        let width =
            raw.glyph_metrics(Size::new(1000.0), location).advance_width(id.into()).ok_or_else(|| Error("Missing Thai PDF glyph width".into()))?;
        let mut pen = Pen { shear: if italic(font) { 0.212_556_56 } else { 0.0 }, ..Default::default() };
        glyph.draw(DrawSettings::unhinted(Size::new(1000.0), location), &mut pen).map_err(|e| Error(format!("Cannot draw Thai PDF glyph: {e}")))?;
        if pen.full || self.bytes.saturating_add(pen.path.len()).saturating_add(source.len().saturating_mul(2)) > MAX_SUBSET_BYTES {
            return Err(Error("Thai PDF outlines exceed the page size limit".into()));
        }
        let index = self.glyphs.len();
        self.bytes += pen.path.len() + source.len() * 2;
        let emboldened = face.synthetic_bold;
        let grow = if emboldened { SYNTHETIC_BOLD_STROKE / 2.0 } else { 0.0 };
        let [x0, y0, x1, y1] = pen.bounds;
        self.glyphs.push(Glyph { path: pen.path, width, source, bounds: [x0 - grow, y0 - grow, x1 + grow, y1 + grow], emboldened });
        self.keys.insert(key, index);
        Ok(index)
    }

    pub(crate) fn text(&mut self, font: Font, text: &str, size: f32) -> Result<String, Error> {
        let layout = layout(font, text)?;
        let mut out = format!("/Span << /ActualText {} >> BDC\nBT\n", unicode_string(text, true));
        for item in layout.items {
            match item {
                Item::Glyph { id, x, y, source } => {
                    let index = self.insert(font, id, source)?;
                    let _ = writeln!(
                        out,
                        "/T{} {} Tf 1 0 0 1 {} {} Tm <{:02X}> Tj",
                        index / 255 + 1,
                        n(size),
                        n(x * size / 1000.0),
                        n(y * size / 1000.0),
                        index % 255 + 1
                    );
                }
                Item::Latin { text, x } => {
                    let _ = writeln!(out, "/F{} {} Tf 1 0 0 1 {} 0 Tm {} Tj", font.index() + 1, n(size), n(x * size / 1000.0), pdf_string(&text));
                }
                Item::Ext { text, x } => {
                    if let Some(used) = self.uses_ext.get_mut(font.index()) {
                        *used = true;
                    }
                    let _ = writeln!(
                        out,
                        "/F{} {} Tf 1 0 0 1 {} 0 Tm {} Tj",
                        EXT_FONT + font.index() + 1,
                        n(size),
                        n(x * size / 1000.0),
                        pdf_ext_string(&text)
                    );
                }
                Item::Cid { text, x } => {
                    self.uses_cid = true;
                    let _ = writeln!(out, "/F{} {} Tf 1 0 0 1 {} 0 Tm {} Tj", CID_FONT + 1, n(size), n(x * size / 1000.0), pdf_utf16_string(&text));
                }
            }
        }
        out.push_str("ET\nEMC");
        Ok(out)
    }

    pub(crate) fn write_objects(&self, next: &mut u32, out: &mut craft_pdf::classic::Writer) -> Result<String, Error> {
        let mut resources = String::new();
        for (batch, glyphs) in self.glyphs.chunks(255).enumerate() {
            let id = *next;
            let cmap_id = id + 1;
            *next += 2;
            let mut procs = String::new();
            let mut names = String::new();
            let mut widths = String::new();
            let mut mappings = Vec::new();
            let mut bounds = [0.0_f32; 4];
            for (i, glyph) in glyphs.iter().enumerate() {
                let code = i + 1;
                let _ = write!(procs, "/g{code} {} 0 R ", *next);
                let _ = write!(names, "/g{code} ");
                let _ = write!(widths, "{} ", n(glyph.width));
                let body = glyph_procedure(glyph);
                out.stream(*next, "", body.as_bytes())?;
                *next += 1;
                bounds[0] = bounds[0].min(glyph.bounds[0]);
                bounds[1] = bounds[1].min(glyph.bounds[1]);
                bounds[2] = bounds[2].max(glyph.bounds[2]);
                bounds[3] = bounds[3].max(glyph.bounds[3]);
                if !glyph.source.is_empty() {
                    mappings.push(format!("<{code:02X}> {}\n", unicode_string(&glyph.source, false)));
                }
            }
            let mut cmap = "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n/CMapName /GridCraftThaiUnicode def\n/CMapType 2 def\n1 begincodespacerange\n<00> <FF>\nendcodespacerange\n".to_string();
            for group in mappings.chunks(100) {
                let _ = writeln!(cmap, "{} beginbfchar", group.len());
                for mapping in group {
                    cmap.push_str(mapping);
                }
                cmap.push_str("endbfchar\n");
            }
            cmap.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
            out.stream(cmap_id, "", cmap.as_bytes())?;
            out.object(
                id,
                &format!(
                    "<< /Type /Font /Subtype /Type3 /Name /GridCraftThai /FontBBox [{} {} {} {}] /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << {procs}>> /Encoding << /Type /Encoding /Differences [1 {names}] >> /FirstChar 1 /LastChar {} /Widths [{widths}] /Resources << >> /ToUnicode {cmap_id} 0 R >>",
                    n(bounds[0]),
                    n(bounds[1]),
                    n(bounds[2]),
                    n(bounds[3]),
                    glyphs.len()
                ),
            )?;
            let _ = write!(resources, "/T{} {id} 0 R ", batch + 1);
        }
        Ok(resources)
    }
}

#[derive(Default)]
struct Pen {
    path: String,
    point: [f32; 2],
    bounds: [f32; 4],
    shear: f32,
    full: bool,
}

impl Pen {
    fn point(&mut self, x: f32, y: f32) -> [f32; 2] {
        let x = x + self.shear * y;
        self.bounds[0] = self.bounds[0].min(x);
        self.bounds[1] = self.bounds[1].min(y);
        self.bounds[2] = self.bounds[2].max(x);
        self.bounds[3] = self.bounds[3].max(y);
        [x, y]
    }
    fn op(&mut self, value: &str) {
        if self.path.len().saturating_add(value.len()) > MAX_OUTLINE_BYTES {
            self.full = true;
        }
        if !self.full {
            self.path.push_str(value);
        }
    }
}

impl OutlinePen for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        let [px, py] = self.point(x, y);
        self.op(&format!("{} {} m\n", n(px), n(py)));
        self.point = [x, y];
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let [px, py] = self.point(x, y);
        self.op(&format!("{} {} l\n", n(px), n(py)));
        self.point = [x, y];
    }
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.curve_to(
            self.point[0] + (cx - self.point[0]) * 2.0 / 3.0,
            self.point[1] + (cy - self.point[1]) * 2.0 / 3.0,
            x + (cx - x) * 2.0 / 3.0,
            y + (cy - y) * 2.0 / 3.0,
            x,
            y,
        );
    }
    fn curve_to(&mut self, cx: f32, cy: f32, dx: f32, dy: f32, x: f32, y: f32) {
        let [cx, cy] = self.point(cx, cy);
        let [dx, dy] = self.point(dx, dy);
        let [px, py] = self.point(x, y);
        self.op(&format!("{} {} {} {} {} {} c\n", n(cx), n(cy), n(dx), n(dy), n(px), n(py)));
        self.point = [x, y];
    }
    fn close(&mut self) {
        self.op("h\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_thai_characters() {
        assert!(needed("สวัสดี"));
        assert!(needed("บริษัท ABC จำกัด."));
        assert!(!needed("Hello 123"));
        assert!(!needed("مرحبا"));
    }

    #[test]
    fn normalizes_floating_tone_marks_for_pdf() {
        assert_eq!(normalize_thai_order("กำ่"), "ก่ำ");
        assert_eq!(normalize_thai_order("ก่ิ"), "กิ่");
    }

    #[test]
    fn shapes_thai_text_when_system_font_is_available() {
        // On Windows (LeelawUI/Tahoma), macOS (Thonburi), or Linux with Noto Sans Thai,
        // shaping produces positioned Type3 glyphs and positive width.
        if shaped(Font::Helvetica, "ปี่พากย์ ญุ ฐู ก่ำ (1,250.50 บาท).") {
            let laid = layout(Font::Helvetica, "ปี่พากย์ ญุ ฐู ก่ำ (1,250.50 บาท).");
            assert!(laid.is_ok());
            if let Ok(laid) = laid {
                assert!(laid.width > 0.0);
                assert!(!laid.items.is_empty());
            }
        }
    }
}
