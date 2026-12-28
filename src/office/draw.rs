//! Рисование: шрифты Windows, абзацы, фигуры и картинки. Координаты — в пунктах.

use std::collections::HashMap;
use std::rc::Rc;

use cosmic_text::{Align, Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, Style, SwashCache, Weight, Wrap};
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, PixmapPaint, Rect, Stroke, Transform};

pub type Rgb = [u8; 3];

#[derive(Debug, Clone, PartialEq)]
pub struct Span {
    pub text: String,
    pub font: String,
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub color: Rgb,
    pub back: Option<Rgb>,
    /// 1 — верхний индекс, -1 — нижний.
    pub rise: i8,
}

impl Default for Span {
    fn default() -> Self {
        Span {
            text: String::new(),
            font: "Calibri".into(),
            size: 11.0,
            bold: false,
            italic: false,
            underline: false,
            strike: false,
            color: [0, 0, 0],
            back: None,
            rise: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Al {
    #[default]
    Left,
    Center,
    Right,
    Justify,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Line {
    /// Множитель одинарного интервала.
    Mul(f32),
    Exact(f32),
    AtLeast(f32),
}

/// Абзац, разбитый на строки.
pub struct Shaped {
    buf: Buffer,
    marks: Vec<Mark>,
    /// Верх и высота каждой строки.
    pub lines: Vec<(f32, f32)>,
    pub width: f32,
}

struct Mark {
    underline: bool,
    strike: bool,
    back: Option<Rgb>,
    color: Rgb,
    size: f32,
    rise: f32,
}

impl Shaped {
    pub fn height(&self) -> f32 {
        self.lines.last().map_or(0.0, |l| l.0 + l.1)
    }
}

pub struct Text {
    fs: FontSystem,
    sc: SwashCache,
    /// Запрошенное имя → что нашлось: семейство и насыщенность, если она в имени.
    known: HashMap<String, (String, Option<u16>)>,
    /// Установленные шрифты: имя в нижнем регистре → файл.
    installed: Vec<(String, std::path::PathBuf)>,
}

/// Высота строки относительно кегля — как у Word для этих шрифтов.
fn natural(font: &str) -> f32 {
    let f = font.to_lowercase();
    match () {
        _ if f.starts_with("calibri") || f.starts_with("carlito") => 1.22,
        _ if f.starts_with("segoe") => 1.33,
        _ if f.starts_with("cambria") || f.starts_with("consolas") => 1.17,
        _ if f.starts_with("verdana") || f.starts_with("tahoma") => 1.21,
        _ if f.starts_with("aptos") => 1.28,
        _ => 1.15,
    }
}

impl Text {
    pub fn new() -> Text {
        #[allow(unused_mut)]
        let mut db = cosmic_text::fontdb::Database::new();
        let installed = installed_fonts();
        if installed.is_empty() {
            db.load_system_fonts();
        }
        let mut t =
            Text { fs: FontSystem::new_with_locale_and_db("ru".into(), db), sc: SwashCache::new(), known: HashMap::new(), installed };
        // Запасные шрифты для символов, которых нет в основном.
        for f in ["Arial", "Segoe UI Symbol", "Segoe UI Emoji"] {
            t.family(f);
        }
        t
    }

    fn has(&self, name: &str) -> Option<String> {
        self.fs.db().faces().flat_map(|f| f.families.iter()).find(|f| f.0.eq_ignore_ascii_case(name)).map(|f| f.0.clone())
    }

    /// Загружает семейство с диска (только его — весь список шрифтов читался бы долго).
    fn load(&mut self, name: &str) -> Option<String> {
        if let Some(f) = self.has(name) {
            return Some(f);
        }
        let low = name.to_lowercase();
        let files: Vec<_> = self.installed.iter().filter(|f| f.0.starts_with(&low)).map(|f| f.1.clone()).take(24).collect();
        for f in files {
            let _ = self.fs.db_mut().load_font_file(f);
        }
        self.has(name)
    }

    fn family(&mut self, name: &str) -> (String, Option<u16>) {
        if let Some(k) = self.known.get(name) {
            return k.clone();
        }
        let mut found = self.load(name).map(|f| (f, None));
        if found.is_none() {
            // «Montserrat SemiBold» — это семейство Montserrat с насыщенностью 600.
            for (tail, w) in [
                (" thin", 100),
                (" extralight", 200),
                (" light", 300),
                (" medium", 500),
                (" semibold", 600),
                (" extrabold", 800),
                (" black", 900),
            ] {
                let cut = name.len().saturating_sub(tail.len());
                if name.is_char_boundary(cut) && name[cut..].eq_ignore_ascii_case(tail) {
                    found = self.load(&name[..cut]).map(|f| (f, Some(w)));
                }
            }
        }
        let low = name.to_lowercase();
        let serif = ["times", "cambria", "georgia", "garamond", "book", "serif", "pt serif", "roman"].iter().any(|s| low.contains(s))
            && !low.contains("sans");
        let mono = ["courier", "consolas", "mono", "code"].iter().any(|s| low.contains(s));
        let subst: &[&str] = if mono {
            &["Consolas", "Courier New", "DejaVu Sans Mono"]
        } else if serif {
            &["Times New Roman", "Liberation Serif", "FreeSerif", "DejaVu Serif"]
        } else {
            &["Calibri", "Carlito", "Arial", "Liberation Sans", "DejaVu Sans"]
        };
        for s in subst {
            if found.is_none() {
                found = self.load(s).map(|f| (f, None));
            }
        }
        let r = found.unwrap_or_else(|| ("Arial".into(), None));
        self.known.insert(name.to_string(), r.clone());
        r
    }

    /// Разбивает абзац на строки шириной `width`. `first` — отступ первой строки.
    pub fn shape(&mut self, spans: &[Span], al: Al, first: f32, width: f32, line: Line) -> Shaped {
        let width = width.max(4.0);
        let base = spans.iter().map(|s| s.size).fold(0.0f32, f32::max).clamp(1.0, 800.0);
        let base = if spans.is_empty() { 11.0 } else { base };
        let lh = |s: &Span, size: f32| match line {
            Line::Mul(m) => (size * natural(&s.font) * m).max(0.5),
            Line::Exact(h) => h.max(0.5),
            Line::AtLeast(h) => (size * natural(&s.font)).max(h).max(0.5),
        };
        let mut buf = Buffer::new_empty(Metrics::new(base, base * 1.2));
        buf.set_wrap(Wrap::WordOrGlyph);
        buf.set_size(Some(width), None);
        let mut fam: Vec<(String, Option<u16>)> = Vec::new();
        for s in spans {
            fam.push(self.family(&s.font));
        }
        let mut parts: Vec<(String, usize)> = Vec::new();
        if first > 0.5
            && let Some(s) = spans.first()
        {
            // Отступ красной строки набираем неразрывными пробелами: их ширина — четверть кегля.
            let n = (first / (s.size.max(1.0) * 0.25)).round().clamp(0.0, 200.0) as usize;
            parts.push(("\u{a0}".repeat(n), 0));
        }
        for (i, s) in spans.iter().enumerate() {
            parts.push((s.text.clone(), i));
        }
        if parts.iter().all(|p| p.0.is_empty()) {
            parts.push(("\u{a0}".into(), 0));
        }
        let default = Attrs::new();
        let rich: Vec<(&str, Attrs)> = parts
            .iter()
            .map(|(t, i)| {
                let Some(s) = spans.get(*i) else { return (t.as_str(), default.clone()) };
                let size = s.size.clamp(1.0, 800.0) * if s.rise != 0 { 0.62 } else { 1.0 };
                let w = if s.bold { 700 } else { fam[*i].1.unwrap_or(400) };
                let a = Attrs::new()
                    .family(Family::Name(&fam[*i].0))
                    .weight(Weight(w))
                    .style(if s.italic { Style::Italic } else { Style::Normal })
                    .color(Color::rgb(s.color[0], s.color[1], s.color[2]))
                    .metrics(Metrics::new(size, lh(s, s.size.clamp(1.0, 800.0))))
                    .metadata(*i);
                (t.as_str(), a)
            })
            .collect();
        let align = match al {
            Al::Left => Align::Left,
            Al::Center => Align::Center,
            Al::Right => Align::Right,
            Al::Justify => Align::Justified,
        };
        buf.set_rich_text(rich, &default, Shaping::Advanced, Some(align));
        buf.shape_until_scroll(&mut self.fs, false);
        let mut lines = Vec::new();
        let mut w = 0.0f32;
        for r in buf.layout_runs() {
            lines.push((r.line_top, r.line_height));
            w = w.max(r.line_w);
        }
        let marks = spans
            .iter()
            .map(|s| Mark {
                underline: s.underline,
                strike: s.strike,
                back: s.back,
                color: s.color,
                size: s.size,
                rise: s.rise as f32 * if s.rise > 0 { 0.34 } else { 0.14 } * s.size,
            })
            .collect();
        Shaped { buf, marks, lines, width: w }
    }

    /// Рисует строку `n` так, чтобы её верх был в точке (x, y).
    pub fn line(&mut self, cv: &mut Canvas, sh: &Shaped, n: usize, x: f32, y: f32) {
        let Some(r) = sh.buf.layout_runs().nth(n) else { return };
        let base = y + (r.line_y - r.line_top);
        let k = cv.scale;
        // Подложка и подчёркивание — сплошными отрезками по стилю.
        let mut i = 0;
        let mut under = Vec::new();
        while i < r.glyphs.len() {
            let m = r.glyphs[i].metadata;
            let mut j = i;
            while j < r.glyphs.len() && r.glyphs[j].metadata == m {
                j += 1;
            }
            if let Some(mk) = sh.marks.get(m) {
                let x0 = x + r.glyphs[i].x;
                let x1 = x + r.glyphs[j - 1].x + r.glyphs[j - 1].w;
                if let Some(b) = mk.back {
                    cv.rect(x0, y, x1 - x0, r.line_height, b);
                }
                let th = (mk.size / 16.0).max(0.5);
                if mk.underline {
                    under.push((x0, base + mk.size * 0.1, x1 - x0, th, mk.color));
                }
                if mk.strike {
                    under.push((x0, base - mk.size * 0.28, x1 - x0, th, mk.color));
                }
            }
            i = j;
        }
        for g in r.glyphs {
            let rise = sh.marks.get(g.metadata).map_or(0.0, |m| m.rise);
            let ph = g.physical((x * k, (base - rise) * k), k);
            let col = g.color_opt.unwrap_or(Color::rgb(0, 0, 0));
            let pm = &mut cv.pm;
            self.sc.with_pixels(&mut self.fs, ph.cache_key, col, |px, py, c| blend(pm, ph.x + px, ph.y + py, c));
        }
        for (x, y, w, h, c) in under {
            cv.rect(x, y, w, h, c);
        }
    }

    pub fn block(&mut self, cv: &mut Canvas, sh: &Shaped, x: f32, y: f32) {
        for (i, l) in sh.lines.iter().enumerate() {
            self.line(cv, sh, i, x, y + l.0);
        }
    }
}

fn blend(pm: &mut Pixmap, x: i32, y: i32, c: Color) {
    let (w, h) = (pm.width() as i32, pm.height() as i32);
    let a = c.a() as u32;
    if x < 0 || y < 0 || x >= w || y >= h || a == 0 {
        return;
    }
    let i = ((y * w + x) * 4) as usize;
    if let Some(d) = pm.data_mut().get_mut(i..i + 4) {
        for (k, s) in [c.r(), c.g(), c.b(), 255].into_iter().enumerate() {
            d[k] = ((s as u32 * a + d[k] as u32 * (255 - a) + 127) / 255) as u8;
        }
    }
}

pub struct Canvas {
    pub pm: Pixmap,
    pub scale: f32,
}

pub enum Fill<'a> {
    Solid(Rgb, f32),
    /// Цвета с положениями 0..1 и угол в градусах.
    Linear(&'a [(f32, Rgb)], f32),
}

impl Canvas {
    pub fn new(w: f32, h: f32, max: f32) -> Option<Canvas> {
        if !(w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite()) {
            return None;
        }
        let scale = max / w.max(h);
        let mut pm = Pixmap::new(((w * scale).round() as u32).max(1), ((h * scale).round() as u32).max(1))?;
        pm.fill(tiny_skia::Color::WHITE);
        Some(Canvas { pm, scale })
    }

    fn t(&self) -> Transform {
        Transform::from_scale(self.scale, self.scale)
    }

    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, c: Rgb) {
        // Тонкие линии не должны пропадать при мелком масштабе.
        let min = 0.7 / self.scale;
        let Some(r) = Rect::from_xywh(x, y, w.max(min), h.max(min)) else { return };
        self.pm.fill_rect(r, &paint(&Fill::Solid(c, 1.0), r), self.t(), None);
    }

    pub fn path(&mut self, p: &tiny_skia::Path, fill: Option<&Fill>, line: Option<(Rgb, f32, f32)>, tf: Transform) {
        let t = tf.post_concat(self.t());
        if let Some(f) = fill {
            self.pm.fill_path(p, &paint(f, p.bounds()), FillRule::EvenOdd, t, None);
        }
        if let Some((c, w, a)) = line {
            let st = Stroke { width: w.max(0.6 / self.scale), ..Default::default() };
            self.pm.stroke_path(p, &paint(&Fill::Solid(c, a), p.bounds()), &st, t, None);
        }
    }

    /// Картинка в прямоугольник; `crop` — доли, отрезанные слева, сверху, справа, снизу.
    pub fn image(&mut self, img: &Pixmap, r: [f32; 4], crop: [f32; 4], clip: Option<&tiny_skia::Path>, tf: Transform) {
        let (iw, ih) = (img.width() as f32, img.height() as f32);
        let (cw, ch) = (iw * (1.0 - crop[0] - crop[2]), ih * (1.0 - crop[1] - crop[3]));
        if cw < 1.0 || ch < 1.0 || r[2] <= 0.0 || r[3] <= 0.0 {
            return;
        }
        let Some(rect) = Rect::from_xywh(r[0], r[1], r[2], r[3]) else { return };
        let own;
        let path = match clip {
            Some(p) => p,
            None => {
                own = PathBuilder::from_rect(rect);
                &own
            }
        };
        let (sx, sy) = (r[2] / cw, r[3] / ch);
        let to = Transform::from_row(sx, 0.0, 0.0, sy, r[0] - crop[0] * iw * sx, r[1] - crop[1] * ih * sy);
        // Сильно уменьшаемую картинку сначала усредняем, иначе появится рябь.
        let k = sx * self.scale;
        let small = (k < 0.5).then(|| shrink(img, k * 1.5)).flatten();
        let (src, to) = match &small {
            Some(s) => (s, to.pre_scale(iw / s.width() as f32, ih / s.height() as f32)),
            None => (img, to),
        };
        let pt = Paint {
            shader: tiny_skia::Pattern::new(src.as_ref(), tiny_skia::SpreadMode::Pad, tiny_skia::FilterQuality::Bilinear, 1.0, to),
            anti_alias: true,
            ..Default::default()
        };
        self.pm.fill_path(path, &pt, FillRule::Winding, tf.post_concat(self.t()), None);
    }

    /// Пустой прозрачный слой такого же размера (для повёрнутых надписей).
    pub fn layer(&self) -> Option<Canvas> {
        Some(Canvas { pm: Pixmap::new(self.pm.width(), self.pm.height())?, scale: self.scale })
    }

    pub fn put(&mut self, l: &Canvas, tf: Transform) {
        let k = self.scale;
        let t = Transform::from_row(tf.sx, tf.ky, tf.kx, tf.sy, tf.tx * k, tf.ty * k);
        let q = PixmapPaint { quality: tiny_skia::FilterQuality::Bilinear, ..Default::default() };
        self.pm.draw_pixmap(0, 0, l.pm.as_ref(), &q, t, None);
    }

    pub fn into_page(self, pages: usize) -> super::Page {
        super::Page { w: self.pm.width() as usize, h: self.pm.height() as usize, pages: pages as u32, rgba: self.pm.take() }
    }
}

fn paint<'a>(f: &Fill, b: Rect) -> Paint<'a> {
    let col = |c: Rgb, a: f32| tiny_skia::Color::from_rgba8(c[0], c[1], c[2], (a.clamp(0.0, 1.0) * 255.0) as u8);
    let mut p = Paint { anti_alias: true, ..Default::default() };
    match f {
        Fill::Solid(c, a) => p.set_color(col(*c, *a)),
        Fill::Linear(stops, deg) => {
            let (s, c) = deg.to_radians().sin_cos();
            let (cx, cy) = (b.left() + b.width() / 2.0, b.top() + b.height() / 2.0);
            let l = (b.width() * c.abs() + b.height() * s.abs()) / 2.0;
            let g: Vec<_> = stops.iter().map(|(at, c)| tiny_skia::GradientStop::new(*at, col(*c, 1.0))).collect();
            match tiny_skia::LinearGradient::new(
                (cx - c * l, cy - s * l).into(),
                (cx + c * l, cy + s * l).into(),
                g,
                tiny_skia::SpreadMode::Pad,
                Transform::identity(),
            ) {
                Some(s) => p.shader = s,
                None => p.set_color(col(stops.first().map_or([200, 200, 200], |s| s.1), 1.0)),
            }
        }
    }
    p
}

fn shrink(p: &Pixmap, k: f32) -> Option<Pixmap> {
    let (w, h) = ((p.width() as f32 * k).max(1.0) as u32, (p.height() as f32 * k).max(1.0) as u32);
    let i = image::RgbaImage::from_raw(p.width(), p.height(), p.data().to_vec())?;
    let s = image::imageops::thumbnail(&i, w, h);
    Pixmap::from_vec(s.into_raw(), tiny_skia::IntSize::from_wh(w, h)?)
}

/// Декодирует картинку документа (PNG, JPEG, GIF, BMP, WebP). EMF и WMF не поддерживаются.
pub fn decode(b: &[u8]) -> Option<Rc<Pixmap>> {
    let mut r = image::ImageReader::new(std::io::Cursor::new(b)).with_guessed_format().ok()?;
    let mut lim = image::Limits::default();
    lim.max_alloc = Some(400 << 20);
    r.limits(lim);
    let i = r.decode().ok()?;
    let i = if i.width().max(i.height()) > 3000 { i.thumbnail(3000, 3000) } else { i };
    let mut i = i.to_rgba8();
    for p in i.pixels_mut() {
        let a = p.0[3] as u32;
        for c in &mut p.0[..3] {
            *c = ((*c as u32 * a + 127) / 255) as u8;
        }
    }
    let size = tiny_skia::IntSize::from_wh(i.width(), i.height())?;
    Pixmap::from_vec(i.into_raw(), size).map(Rc::new)
}

pub fn round_rect(r: [f32; 4], rad: f32) -> Option<tiny_skia::Path> {
    let [x, y, w, h] = r;
    let q = rad.min(w / 2.0).min(h / 2.0).max(0.0);
    if q < 0.1 {
        return Some(PathBuilder::from_rect(Rect::from_xywh(x, y, w.max(0.01), h.max(0.01))?));
    }
    let k = q * 0.5523;
    let mut p = PathBuilder::new();
    p.move_to(x + q, y);
    p.line_to(x + w - q, y);
    p.cubic_to(x + w - q + k, y, x + w, y + q - k, x + w, y + q);
    p.line_to(x + w, y + h - q);
    p.cubic_to(x + w, y + h - q + k, x + w - q + k, y + h, x + w - q, y + h);
    p.line_to(x + q, y + h);
    p.cubic_to(x + q - k, y + h, x, y + h - q + k, x, y + h - q);
    p.line_to(x, y + q);
    p.cubic_to(x, y + q - k, x + q - k, y, x + q, y);
    p.close();
    p.finish()
}

#[cfg(not(windows))]
fn installed_fonts() -> Vec<(String, std::path::PathBuf)> {
    Vec::new()
}

/// Список шрифтов из реестра: имя → файл. Сами файлы не читаем.
#[cfg(windows)]
fn installed_fonts() -> Vec<(String, std::path::PathBuf)> {
    use std::path::PathBuf;
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, RegCloseKey, RegEnumValueW, RegOpenKeyExW,
    };
    let dir = std::env::var_os("WINDIR").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from).join("Fonts");
    let key: Vec<u16> = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Fonts\0".encode_utf16().collect();
    let mut out = Vec::new();
    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        unsafe {
            let mut h = std::ptr::null_mut();
            if RegOpenKeyExW(root, key.as_ptr(), 0, KEY_READ, &mut h) != 0 {
                continue;
            }
            for i in 0..8000 {
                let mut name = [0u16; 512];
                let mut data = [0u16; 1024];
                let (mut nl, mut dl) = (name.len() as u32, (data.len() * 2) as u32);
                let r = RegEnumValueW(
                    h,
                    i,
                    name.as_mut_ptr(),
                    &mut nl,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    data.as_mut_ptr() as *mut u8,
                    &mut dl,
                );
                if r == 259 {
                    break; // больше нет
                }
                if r != 0 {
                    continue;
                }
                let n = String::from_utf16_lossy(&name[..(nl as usize).min(name.len())]).to_lowercase();
                let d = String::from_utf16_lossy(&data[..(dl as usize / 2).min(data.len())]);
                let f = PathBuf::from(d.trim_end_matches('\0'));
                out.push((n, if f.is_absolute() { f } else { dir.join(f) }));
            }
            RegCloseKey(h);
        }
    }
    out
}
