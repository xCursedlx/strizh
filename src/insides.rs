//! Поиск текста внутри файлов. Простой текст читаем сами, а документы (PDF, Word, Excel, PowerPoint)
//! разбираем в отдельном процессе: повреждённый файл не уронит и не подвесит окно.

use std::io::Read;
use std::path::Path;
use std::time::Duration;

pub const FLAG: &str = "--file-has";
/// Текстовые файлы больше этого не читаем: журналы на гигабайты заняли бы весь поиск.
const MAX_TEXT: u64 = 64 << 20;
const TIMEOUT: Duration = Duration::from_secs(12);

/// Есть ли в файле `needle` (в нижнем регистре).
pub fn has(path: &Path, ext: &str, size: u64, needle: &str) -> bool {
    if size == 0 || needle.is_empty() {
        return false;
    }
    if ext == "pdf" || crate::office::supports(ext) {
        let max = if ext == "pdf" { crate::pdf::MAX_FILE } else { crate::office::MAX_FILE };
        return size <= max && document_has(path, needle);
    }
    size <= MAX_TEXT && text_has(path, needle)
}

fn text_has(path: &Path, needle: &str) -> bool {
    let Ok(mut f) = std::fs::File::open(path) else { return false };
    let mut b = vec![0u8; 8192];
    let Ok(n) = f.read(&mut b) else { return false };
    b.truncate(n);
    let wide = b.starts_with(&[0xFF, 0xFE]) || b.starts_with(&[0xFE, 0xFF]);
    // Нулевые байты бывают только в двоичных файлах — дальше не читаем.
    if !wide && b.contains(&0) {
        return false;
    }
    if f.read_to_end(&mut b).is_err() {
        return false;
    }
    decode(&b).to_lowercase().contains(needle)
}

/// Текст файла: UTF-8, UTF-16 с меткой или Windows-1251. Начало файла тоже годится.
pub fn decode(b: &[u8]) -> String {
    let utf16 = |f: fn([u8; 2]) -> u16| {
        let v: Vec<u16> = b[2..].chunks_exact(2).map(|c| f([c[0], c[1]])).collect();
        String::from_utf16_lossy(&v)
    };
    match b {
        [0xFF, 0xFE, ..] => utf16(u16::from_le_bytes),
        [0xFE, 0xFF, ..] => utf16(u16::from_be_bytes),
        _ => match std::str::from_utf8(b) {
            Ok(s) => s.to_string(),
            // Прочитали не до конца и разрезали букву — это всё ещё UTF-8.
            Err(e) if e.error_len().is_none() => String::from_utf8_lossy(&b[..e.valid_up_to()]).into_owned(),
            Err(_) => b.iter().map(|&x| crate::office::cp1251(x)).collect(),
        },
    }
}

fn document_has(path: &Path, needle: &str) -> bool {
    if cfg!(test) {
        return check(path, needle);
    }
    let Ok(exe) = std::env::current_exe() else { return false };
    let mut cmd = std::process::Command::new(exe);
    cmd.arg(FLAG).arg(path).arg(needle);
    crate::pdf::run(cmd, TIMEOUT).is_some_and(|b| b == b"1")
}

/// Режим помощника: `kometa --file-has <файл> <текст>`, ответ — «1» или «0».
pub fn child_main(args: &[std::ffi::OsString]) {
    let (Some(p), Some(q)) = (args.first(), args.get(1)) else { return };
    let (p, q) = (std::path::PathBuf::from(p), q.to_string_lossy().into_owned());
    let job = std::thread::Builder::new().stack_size(64 << 20).spawn(move || check(&p, &q));
    print!("{}", u8::from(matches!(job.map(|j| j.join()), Ok(Ok(true)))));
}

/// Без пробелов: в PDF слова часто разбиты на куски, а пробелы заменены сдвигом.
fn squeeze(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace() && *c != '\u{AD}').flat_map(char::to_lowercase).collect()
}

fn check(path: &Path, needle: &str) -> bool {
    let pdf = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf"));
    let q = squeeze(needle);
    if q.is_empty() {
        return false;
    }
    if pdf { pdf_has(path, &q).unwrap_or(false) } else { crate::office::text(path).is_some_and(|t| squeeze(&t).contains(&q)) }
}

fn pdf_has(path: &Path, q: &str) -> Option<bool> {
    use hayro::hayro_interpret as hi;
    use hayro::hayro_syntax::Pdf;
    use hayro::kurbo::{Affine, BezPath, Rect};
    #[derive(Default)]
    struct Text(String);
    impl<'a> hi::Device<'a> for Text {
        fn draw_path(&mut self, _: &BezPath, _: hi::DrawProps<'a>, _: &hi::DrawMode) {}
        fn push_clip_path(&mut self, _: &hi::ClipPath) {}
        fn push_transparency_group(&mut self, _: f32, _: Option<hi::SoftMask<'a>>, _: hi::BlendMode, _: bool, _: bool) {}
        fn draw_glyph_run(&mut self, run: &hi::font::GlyphRun<'_, 'a>, _: hi::DrawProps<'a>, _: &hi::DrawMode) {
            for g in run.glyphs() {
                match g.as_unicode() {
                    Some(hi::hayro_cmap::BfString::Char(c)) => self.0.push(c),
                    Some(hi::hayro_cmap::BfString::String(s)) => self.0.push_str(&s),
                    None => {}
                }
            }
        }
        fn draw_image(&mut self, _: hi::Image<'a, '_>, _: hi::ImageDrawProps<'a>) {}
        fn pop_clip(&mut self) {}
        fn pop_transparency_group(&mut self) {}
    }
    let pdf = Pdf::new(std::fs::read(path).ok()?).ok()?;
    let cache = hi::InterpreterCache::new();
    // Хвост прошлой страницы: фраза может начаться на одной странице и закончиться на другой.
    let mut tail = String::new();
    for page in pdf.pages().iter() {
        let settings = hi::InterpreterSettings::default();
        let mut ctx = hi::Context::new(Affine::IDENTITY, Rect::new(0.0, 0.0, 1.0, 1.0), &cache, pdf.xref(), settings);
        let mut out = Text::default();
        hi::interpret_page(page, &mut ctx, &mut out);
        tail.push_str(&squeeze(&out.0));
        if tail.contains(q) {
            return Some(true);
        }
        let cut = tail.floor_char_boundary(tail.len().saturating_sub(q.len()));
        tail.drain(..cut);
    }
    Some(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_in_encodings() {
        let t = tempfile::tempdir().unwrap();
        let put = |n: &str, b: &[u8]| {
            let p = t.path().join(n);
            std::fs::write(&p, b).unwrap();
            (p, b.len() as u64)
        };
        let utf16: Vec<u8> = [0xFF, 0xFE].into_iter().chain("Договор № 5".encode_utf16().flat_map(u16::to_le_bytes)).collect();
        let cp: Vec<u8> = vec![0xC4, 0xEE, 0xE3, 0xEE, 0xE2, 0xEE, 0xF0]; // «Договор» в Windows-1251
        for (n, b) in [("a.txt", "мой ДОГОВОР".as_bytes()), ("b.txt", &utf16), ("c.txt", &cp)] {
            let (p, s) = put(n, b);
            assert!(has(&p, "txt", s, "договор"), "{n}");
            assert!(!has(&p, "txt", s, "аренда"), "{n}");
        }
        let (p, s) = put("d.bin", "\0\0договор".as_bytes());
        assert!(!has(&p, "bin", s, "договор"), "двоичные файлы не читаем");
        assert!(!has(Path::new("/нет"), "txt", 5, "а"));
    }

    #[test]
    fn finds_in_documents() {
        let t = tempfile::tempdir().unwrap();
        let rtf = t.path().join("a.rtf");
        std::fs::write(&rtf, br"{\rtf1\ansi Hel{\b lo} World\par Second}").unwrap();
        assert!(has(&rtf, "rtf", 40, "hello world") && !has(&rtf, "rtf", 40, "привет"));
        // Слово разбито на куски разного оформления.
        let docx = t.path().join("a.docx");
        let mut z = zip::ZipWriter::new(std::fs::File::create(&docx).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        use std::io::Write;
        z.start_file("_rels/.rels", o).unwrap();
        z.write_all(
            br#"<Relationships xmlns="x"><Relationship Id="1" Type="a/officeDocument" Target="word/document.xml"/></Relationships>"#,
        )
        .unwrap();
        z.start_file("word/document.xml", o).unwrap();
        z.write_all(r#"<w:document xmlns:w="w"><w:body><w:p><w:r><w:t>Отч</w:t></w:r><w:r><w:t>ёт за</w:t></w:r></w:p><w:p><w:r><w:t>год</w:t></w:r></w:p></w:body></w:document>"#.as_bytes()).unwrap();
        z.finish().unwrap();
        assert!(has(&docx, "docx", 100, "отчёт за год") && !has(&docx, "docx", 100, "document"));
        std::fs::write(&docx, b"PK\x03\x04 broken").unwrap();
        assert!(!has(&docx, "docx", 100, "отчёт"));
    }
}
