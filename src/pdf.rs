//! Страницы PDF. Рисуются в отдельном процессе (та же программа с ключом `--pdf-page`):
//! повреждённый или очень тяжёлый файл не может ни уронить, ни подвесить окно Kometa.

use std::io::{Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const FLAG: &str = "--pdf-page";
const MAGIC: &[u8; 4] = b"KPDF";
const TIMEOUT: Duration = Duration::from_secs(20);
/// Больше этого PDF не открываем: файл целиком читается в память.
pub const MAX_FILE: u64 = 400 << 20;

pub struct Page {
    pub w: usize,
    pub h: usize,
    /// Сколько страниц в документе.
    pub pages: u32,
    pub rgba: Vec<u8>,
}

/// Рисует страницу здесь же. `max` — длинная сторона в пикселях.
fn render(path: &Path, page: usize, max: u32) -> Option<Page> {
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if crate::office::supports(&ext) {
        return crate::office::render(path, page, max);
    }
    use hayro::hayro_interpret::InterpreterSettings;
    use hayro::hayro_interpret::font::FontQuery;
    use hayro::hayro_syntax::Pdf;
    use hayro::vello_cpu::color::palette::css::WHITE;
    use hayro::{PixmapSettings, RenderCache, RenderSettings};
    let pdf = Pdf::new(std::fs::read(path).ok()?).ok()?;
    let pages = pdf.pages();
    let p = pages.get(page)?;
    let (w, h) = p.render_dimensions();
    if !(w.is_finite() && h.is_finite()) || w < 1.0 || h < 1.0 {
        return None;
    }
    let k = max.clamp(16, 4000) as f32 / w.max(h);
    if (w.min(h) * k) < 1.0 {
        return None;
    }
    let settings = InterpreterSettings {
        // Шрифты, не вложенные в файл, берём из Windows: во встроенных заменах нет кириллицы.
        font_resolver: Arc::new(|q| {
            let std = match q {
                FontQuery::Standard(s) => *s,
                FontQuery::Fallback(f) => f.pick_standard_font(),
            };
            system_font(&std).or_else(|| Some(std.get_font_data()))
        }),
        ..Default::default()
    };
    let out = hayro::render(
        p,
        &RenderCache::new(),
        &settings,
        &RenderSettings::default(),
        &PixmapSettings { x_scale: k, y_scale: k, bg_color: WHITE },
    );
    Some(Page { w: out.width() as usize, h: out.height() as usize, pages: pages.len() as u32, rgba: out.data_as_u8_slice().to_vec() })
}

fn system_font(f: &hayro::hayro_interpret::font::StandardFont) -> Option<(hayro::hayro_interpret::font::FontData, u32)> {
    use hayro::hayro_interpret::font::StandardFont as F;
    let name = match f {
        F::Helvetica => "arial.ttf",
        F::HelveticaBold => "arialbd.ttf",
        F::HelveticaOblique => "ariali.ttf",
        F::HelveticaBoldOblique => "arialbi.ttf",
        F::Courier => "cour.ttf",
        F::CourierBold => "courbd.ttf",
        F::CourierOblique => "couri.ttf",
        F::CourierBoldOblique => "courbi.ttf",
        F::TimesRoman => "times.ttf",
        F::TimesBold => "timesbd.ttf",
        F::TimesItalic => "timesi.ttf",
        F::TimesBoldItalic => "timesbi.ttf",
        _ => return None,
    };
    let dir = std::env::var_os("WINDIR")?;
    let data = std::fs::read(Path::new(&dir).join("Fonts").join(name)).ok()?;
    Some((Arc::new(data), 0))
}

/// Режим помощника: `kometa --pdf-page <файл> <страница> <размер>`, результат — в stdout.
pub fn child_main(args: &[std::ffi::OsString]) {
    let num = |i: usize| args.get(i).and_then(|a| a.to_str()).and_then(|s| s.parse::<u32>().ok());
    let (Some(path), Some(page), Some(max)) = (args.first(), num(1), num(2)) else { return };
    // Сложные документы рекурсивно вложены — берём стек с запасом.
    let path = std::path::PathBuf::from(path);
    let job = std::thread::Builder::new().stack_size(64 << 20).spawn(move || render(&path, page as usize, max));
    let Ok(Ok(Some(p))) = job.map(|j| j.join()) else { return };
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(MAGIC);
    for v in [p.w as u32, p.h as u32, p.pages] {
        let _ = out.write_all(&v.to_le_bytes());
    }
    let _ = out.write_all(&p.rgba);
    let _ = out.flush();
}

fn parse(b: &[u8]) -> Option<Page> {
    let rest = b.strip_prefix(MAGIC)?;
    let n = |i: usize| rest.get(i * 4..i * 4 + 4).map(|x| u32::from_le_bytes(x.try_into().unwrap()));
    let (w, h, pages) = (n(0)? as usize, n(1)? as usize, n(2)?);
    let rgba = rest.get(12..)?.to_vec();
    (w > 0 && h > 0 && rgba.len() == w.checked_mul(h)?.checked_mul(4)?).then_some(Page { w, h, pages, rgba })
}

/// Страница PDF, нарисованная в отдельном процессе. Вызывать из фонового потока.
pub fn page(path: &Path, page: u32, max: u32) -> Option<Page> {
    if std::fs::metadata(path).ok()?.len() > MAX_FILE {
        return None;
    }
    if cfg!(test) {
        return render(path, page as usize, max);
    }
    let mut cmd = std::process::Command::new(std::env::current_exe().ok()?);
    cmd.arg(FLAG).arg(path).arg(page.to_string()).arg(max.to_string());
    let bytes = run(cmd, TIMEOUT)?;
    parse(&bytes)
}

/// Запускает помощника, собирает его вывод и останавливает, если он не уложился во время.
pub fn run(mut cmd: std::process::Command, timeout: Duration) -> Option<Vec<u8>> {
    use std::process::Stdio;
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000 | 0x4000); // без консоли, приоритет ниже обычного
    }
    let mut child = cmd.spawn().ok()?;
    let mut pipe = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut v = Vec::new();
        pipe.read_to_end(&mut v).map(|_| v).ok()
    });
    let start = Instant::now();
    while !reader.is_finished() && start.elapsed() < timeout {
        std::thread::sleep(Duration::from_millis(4));
    }
    let late = !reader.is_finished();
    if late {
        let _ = child.kill();
        crate::log::write("помощник работал слишком долго, остановлен");
    }
    let _ = child.wait();
    let out = reader.join().ok()??;
    (!late).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Наименьший настоящий PDF: две страницы с закрашенным прямоугольником.
    pub fn tiny_pdf() -> Vec<u8> {
        let draw = "1 0 0 rg 0 0 100 100 re f";
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 400] /Contents 5 0 R >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 200] >>".to_string(),
            format!("<< /Length {} >>\nstream\n{draw}\nendstream", draw.len()),
        ];
        let mut s = String::from("%PDF-1.4\n");
        let mut at = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            at.push(s.len());
            s += &format!("{} 0 obj\n{o}\nendobj\n", i + 1);
        }
        let x = s.len();
        s += &format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1);
        for a in at {
            s += &format!("{a:010} 00000 n \n");
        }
        s += &format!("trailer << /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF", objs.len() + 1);
        s.into_bytes()
    }

    #[test]
    fn renders_pages() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("Документ с пробелом.pdf");
        std::fs::write(&f, tiny_pdf()).unwrap();
        let a = page(&f, 0, 400).unwrap();
        assert_eq!((a.w, a.h, a.pages), (200, 400, 2));
        // Слева внизу красный прямоугольник, справа вверху — белый лист.
        let px = |x: usize, y: usize| &a.rgba[(y * a.w + x) * 4..][..4];
        assert_eq!(px(20, 380), [255, 0, 0, 255]);
        assert_eq!(px(180, 20), [255, 255, 255, 255]);
        let b = page(&f, 1, 100).unwrap();
        assert_eq!((b.w, b.h), (100, 50));
        assert!(page(&f, 2, 100).is_none(), "страницы 3 нет");
    }

    #[test]
    fn garbage_is_none() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("x.pdf");
        std::fs::write(&f, b"%PDF-1.4 \xff\xfe broken").unwrap();
        assert!(page(&f, 0, 100).is_none());
        assert!(parse(b"KPDF\x01\0\0\0").is_none());
        assert!(parse(&[]).is_none());
    }

    #[test]
    fn slow_helper_is_stopped() {
        if cfg!(unix) {
            let mut c = std::process::Command::new("sleep");
            c.arg("30");
            let t = Instant::now();
            assert!(run(c, Duration::from_millis(100)).is_none());
            assert!(t.elapsed() < Duration::from_secs(5));
        }
    }
}
