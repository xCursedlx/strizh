//! Просмотр документов Office без Office: страницы рисует сама Kometa.
//! Как и PDF, всё работает в отдельном процессе (см. `pdf.rs`), поэтому испорченный файл
//! не может навредить окну. Цель — узнаваемый вид, а не точная копия Word.

#![allow(clippy::type_complexity, clippy::too_many_arguments)]

mod art;
mod doc;
mod docx;
mod draw;
mod legacy;
mod odt;
mod pkg;
mod ppt;
mod pptx;
mod rtf;
mod xls;
mod xlsx;

use std::path::Path;

pub use crate::pdf::Page;

const EXT: &[&str] = &[
    "docx", "docm", "dotx", "doc", "dot", "rtf", "odt", "ott", "ppt", "pps", "pot", "pptx", "pptm", "ppsx", "potx", "xls", "xlt", "xlsx",
    "xlsm", "xltx",
];
/// Документы больше этого не разбираем.
pub const MAX_FILE: u64 = 200 << 20;

pub fn supports(ext: &str) -> bool {
    EXT.contains(&ext)
}

/// Рисует страницу документа. `max` — длинная сторона в пикселях.
pub fn render(path: &Path, page: usize, max: u32) -> Option<Page> {
    if std::fs::metadata(path).ok()?.len() > MAX_FILE {
        return None;
    }
    let b = std::fs::read(path).ok()?;
    let max = max.clamp(16, 4000) as f32;
    // Смотрим на содержимое, а не на имя: под «.doc» бывает и DOCX, и RTF, и просто текст.
    let mut pkg = match b.get(..4)? {
        [0xD0, 0xCF, 0x11, 0xE0] => {
            let mut c = cfb::CompoundFile::open(std::io::Cursor::new(b)).ok()?;
            if c.is_stream("PowerPoint Document") {
                return pptx::render(&mut ppt::convert(&mut c)?, page, max);
            }
            if c.is_stream("Workbook") || c.is_stream("Book") {
                return xlsx::render(&mut xls::convert(&mut c)?, page, max);
            }
            doc::convert(&mut c)?
        }
        [b'P', b'K', 3, 4] => {
            let mut pkg = pkg::Pkg::zip(b)?;
            if pkg.bytes("content.xml").is_some() {
                return docx::render(&mut odt::convert(&mut pkg)?, page, max);
            }
            let kind = pkg.rels("").into_iter().map(|r| r.1).find(|r| r.kind == "officeDocument").map(|r| r.target).unwrap_or_default();
            return match kind.split('/').next() {
                Some("ppt") => pptx::render(&mut pkg, page, max),
                Some("xl") => xlsx::render(&mut pkg, page, max),
                _ => docx::render(&mut pkg, page, max),
            };
        }
        [b'{', b'\\', b'r', b't'] => rtf::convert(&b)?,
        _ => legacy::plain(&b)?,
    };
    docx::render(&mut pkg, page, max)
}

pub use legacy::cp1251;

/// Весь текст документа, без оформления: для поиска по содержимому.
pub fn text(path: &Path) -> Option<String> {
    let b = std::fs::read(path).ok()?;
    let mut pkg = match b.get(..4)? {
        [0xD0, 0xCF, 0x11, 0xE0] => {
            let mut c = cfb::CompoundFile::open(std::io::Cursor::new(b)).ok()?;
            if c.is_stream("PowerPoint Document") {
                ppt::convert(&mut c)?
            } else if c.is_stream("Workbook") || c.is_stream("Book") {
                xls::convert(&mut c)?
            } else {
                doc::convert(&mut c)?
            }
        }
        [b'P', b'K', 3, 4] => pkg::Pkg::zip(b)?,
        [b'{', b'\\', b'r', b't'] => rtf::convert(&b)?,
        _ => legacy::plain(&b)?,
    };
    let mut out = String::new();
    for name in pkg.names() {
        let part = ["word/", "ppt/slides/", "ppt/notesSlides/", "xl/sharedStrings", "xl/worksheets/", "content.xml"];
        if !name.ends_with(".xml") || !part.iter().any(|p| name.starts_with(p)) {
            continue;
        }
        let Some(x) = pkg.text(&name) else { continue };
        let Ok(d) = roxmltree::Document::parse(&x) else { continue };
        let odt = name == "content.xml";
        for n in d.descendants() {
            if n.is_text() {
                // В таблицах и слайдах текст лежит в <t>, числа ячеек — в <v>.
                let tag = n.parent().map(|p| p.tag_name().name()).unwrap_or_default();
                if odt || matches!(tag, "t" | "v" | "delText") {
                    out.push_str(n.text().unwrap_or_default());
                }
            } else if matches!(n.tag_name().name(), "p" | "si" | "c" | "h" | "tab" | "br") {
                out.push('\n');
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests;
