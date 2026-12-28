//! Старые и «чужие» документы (DOC, RTF, ODT, текст) переводим в тот же вид, что внутри DOCX,
//! и рисуем одним общим кодом из `docx.rs`. Здесь — общий сборщик такого документа.

use std::collections::HashMap;
use std::fmt::Write;

use super::pkg::Pkg;

const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// Оформление текста; размеры — в пунктах.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub font: String,
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub caps: bool,
    pub hidden: bool,
    pub rise: i8,
    pub color: Option<[u8; 3]>,
    pub back: Option<[u8; 3]>,
}

impl Default for Run {
    fn default() -> Self {
        Run {
            font: "Times New Roman".into(),
            size: 10.0,
            bold: false,
            italic: false,
            underline: false,
            strike: false,
            caps: false,
            hidden: false,
            rise: 0,
            color: None,
            back: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Gap {
    #[default]
    Single,
    Mul(f32),
    AtLeast(i32),
    Exact(i32),
}

/// Оформление абзаца; размеры — в двадцатых долях пункта.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Par {
    /// 0 — влево, 1 — по центру, 2 — вправо, 3 — по ширине.
    pub al: u8,
    pub left: i32,
    pub right: i32,
    pub first: i32,
    pub before: i32,
    pub after: i32,
    pub gap: Gap,
    pub list: Option<(i32, u8)>,
    pub new_page: bool,
    pub contextual: bool,
    pub shade: Option<[u8; 3]>,
    pub style: String,
}

pub fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '&' => o += "&amp;",
            '<' => o += "&lt;",
            '>' => o += "&gt;",
            '"' => o += "&quot;",
            '\t' | '\n' => o.push(c),
            // Управляющие знаки в XML недопустимы.
            c if c < ' ' || matches!(c, '\u{FFFE}' | '\u{FFFF}') => {}
            c => o.push(c),
        }
    }
    o
}

fn hx(c: [u8; 3]) -> String {
    format!("{:02X}{:02X}{:02X}", c[0], c[1], c[2])
}

impl Run {
    pub fn xml(&self) -> String {
        let mut o = format!("<rPr><rFonts ascii=\"{}\"/><sz val=\"{}\"/>", esc(&self.font), (self.size * 2.0).round().clamp(2.0, 800.0));
        for (on, t) in [
            (self.bold, "<b/>"),
            (self.italic, "<i/>"),
            (self.underline, "<u val=\"single\"/>"),
            (self.strike, "<strike/>"),
            (self.caps, "<caps/>"),
            (self.hidden, "<vanish/>"),
        ] {
            if on {
                o += t;
            }
        }
        if self.rise != 0 {
            o += if self.rise > 0 { "<vertAlign val=\"superscript\"/>" } else { "<vertAlign val=\"subscript\"/>" };
        }
        if let Some(c) = self.color {
            let _ = write!(o, "<color val=\"{}\"/>", hx(c));
        }
        if let Some(c) = self.back {
            let _ = write!(o, "<shd fill=\"{}\"/>", hx(c));
        }
        o + "</rPr>"
    }
}

impl Par {
    pub fn xml(&self, tail: &str) -> String {
        let mut o = format!("<pPr><pStyle val=\"s{}\"/>", esc(&self.style));
        let _ = write!(o, "<jc val=\"{}\"/>", ["left", "center", "right", "both"][self.al.min(3) as usize]);
        let first = if self.first < 0 { format!("hanging=\"{}\"", -self.first) } else { format!("firstLine=\"{}\"", self.first) };
        let _ = write!(o, "<ind left=\"{}\" right=\"{}\" {first}/>", self.left, self.right);
        let line = match self.gap {
            Gap::Single => "line=\"240\" lineRule=\"auto\"".to_string(),
            Gap::Mul(k) => format!("line=\"{}\" lineRule=\"auto\"", (k * 240.0).round()),
            Gap::AtLeast(v) => format!("line=\"{v}\" lineRule=\"atLeast\""),
            Gap::Exact(v) => format!("line=\"{v}\" lineRule=\"exact\""),
        };
        let _ = write!(o, "<spacing before=\"{}\" after=\"{}\" {line}/>", self.before, self.after);
        if let Some((id, lvl)) = self.list {
            let _ = write!(o, "<numPr><ilvl val=\"{lvl}\"/><numId val=\"{id}\"/></numPr>");
        }
        if self.new_page {
            o += "<pageBreakBefore/>";
        }
        if self.contextual {
            o += "<contextualSpacing/>";
        }
        if let Some(c) = self.shade {
            let _ = write!(o, "<shd fill=\"{}\"/>", hx(c));
        }
        o + tail + "</pPr>"
    }
}

/// Текст с оформлением: табуляции, переносы и разрывы страниц — отдельными метками.
pub fn text_run(run: &Run, s: &str) -> String {
    let mut o = format!("<r>{}", run.xml());
    let mut buf = String::new();
    let flush = |o: &mut String, buf: &mut String| {
        if !buf.is_empty() {
            let _ = write!(o, "<t>{}</t>", esc(buf));
            buf.clear();
        }
    };
    for c in s.chars() {
        let tag = match c {
            '\t' => "<tab/>",
            '\n' | '\u{B}' => "<br/>",
            '\u{C}' => "<br type=\"page\"/>",
            c => {
                buf.push(c);
                continue;
            }
        };
        flush(&mut o, &mut buf);
        o += tag;
    }
    flush(&mut o, &mut buf);
    o + "</r>"
}

/// Картинка по имени связи; размеры в пунктах.
pub fn pic_run(id: &str, w: f32, h: f32) -> String {
    let e = |v: f32| (v.clamp(1.0, 4000.0) * 12700.0) as i64;
    format!("<r><drawing><inline><extent cx=\"{}\" cy=\"{}\"/><blip embed=\"{id}\"/></inline></drawing></r>", e(w), e(h))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sheet {
    pub w: i32,
    pub h: i32,
    pub left: i32,
    pub right: i32,
    pub top: i32,
    pub bottom: i32,
    pub head: i32,
    pub foot: i32,
    pub title: bool,
    pub continuous: bool,
}

impl Default for Sheet {
    fn default() -> Self {
        Sheet { w: 11906, h: 16838, left: 1701, right: 850, top: 1134, bottom: 1134, head: 708, foot: 708, title: false, continuous: false }
    }
}

/// Ячейка таблицы.
#[derive(Debug, Clone, Default)]
pub struct Cell {
    pub body: String,
    pub shade: Option<[u8; 3]>,
    /// Продолжение ячейки, объединённой по вертикали, и её начало.
    pub merged: bool,
    pub restart: bool,
    pub center: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Row {
    /// Границы ячеек по горизонтали, на одну больше числа ячеек.
    pub edges: Vec<i32>,
    pub cells: Vec<Cell>,
    /// Высота: больше нуля — не меньше, меньше нуля — ровно.
    pub height: i32,
    pub borders: bool,
}

/// Таблица целиком: у строк могут быть разные границы, поэтому сетка общая для всех.
/// Вложенная таблица не ужимается по ячейке, в которой стоит, — так делает и Word.
pub fn table(rows: &[Row], nested: bool) -> String {
    let mut grid: Vec<i32> = rows.iter().flat_map(|r| r.edges.iter().copied()).collect();
    grid.sort_unstable();
    // Границы, отличающиеся на волосок, — одна и та же граница.
    grid.dedup_by(|a, b| (*a - *b).abs() <= 20);
    if grid.len() < 2 {
        return rows.iter().flat_map(|r| r.cells.iter().map(|c| c.body.as_str())).collect();
    }
    let near = |x: i32| (0..grid.len()).min_by_key(|i| (grid[*i] - x).abs()).unwrap_or(0);
    let mut o = format!("<tbl><tblPr><tblInd w=\"{}\"/>{}<tblBorders>", grid[0], if nested { "<asIs/>" } else { "" });
    let _ = write!(o, "<top val=\"{}\"/>", if rows.iter().any(|r| r.borders) { "single" } else { "none" });
    o += "</tblBorders></tblPr><tblGrid>";
    for g in grid.windows(2) {
        let _ = write!(o, "<gridCol w=\"{}\"/>", g[1] - g[0]);
    }
    o += "</tblGrid>";
    for r in rows {
        o += "<tr>";
        if r.height != 0 {
            let _ = write!(
                o,
                "<trPr><trHeight val=\"{}\" hRule=\"{}\"/></trPr>",
                r.height.abs(),
                if r.height < 0 { "exact" } else { "atLeast" }
            );
        }
        for (i, c) in r.cells.iter().enumerate() {
            let (a, b) = (r.edges.get(i).copied().unwrap_or(0), r.edges.get(i + 1).copied().unwrap_or(0));
            let _ = write!(o, "<tc><tcPr><gridSpan val=\"{}\"/>", near(b).saturating_sub(near(a)).max(1));
            if c.merged {
                o += "<vMerge/>";
            } else if c.restart {
                o += "<vMerge val=\"restart\"/>";
            }
            if let Some(s) = c.shade {
                let _ = write!(o, "<shd fill=\"{}\"/>", hx(s));
            }
            if c.center {
                o += "<vAlign val=\"center\"/>";
            }
            let _ = write!(o, "</tcPr>{}</tc>", if c.body.is_empty() { "<p/>" } else { &c.body });
        }
        o += "</tr>";
    }
    // Между двумя таблицами подряд Word всегда держит абзац, у нас он не нужен.
    o + "</tbl>"
}

#[derive(Debug, Clone)]
pub struct Level {
    pub fmt: &'static str,
    /// Вид номера: «%1.%2.» или знак маркера.
    pub text: String,
    pub start: i32,
}

/// Собираемый документ.
#[derive(Default)]
pub struct Out {
    pub body: String,
    pub lists: Vec<(i32, Vec<Level>)>,
    rels: String,
    parts: HashMap<String, Vec<u8>>,
    n: usize,
}

impl Out {
    /// Добавляет картинку и возвращает имя связи.
    pub fn picture(&mut self, data: Vec<u8>) -> String {
        self.n += 1;
        let id = format!("p{}", self.n);
        let _ = write!(self.rels, "<Relationship Id=\"{id}\" Type=\"{R}/image\" Target=\"{id}.img\"/>");
        self.parts.insert(format!("word/{id}.img"), data);
        id
    }

    /// Колонтитул: возвращает ссылку для свойств раздела.
    pub fn story(&mut self, header: bool, first: bool, body: &str) -> String {
        self.n += 1;
        let id = format!("h{}", self.n);
        let tag = if header { "header" } else { "footer" };
        let _ = write!(self.rels, "<Relationship Id=\"{id}\" Type=\"{R}/{tag}\" Target=\"{id}.xml\"/>");
        self.parts.insert(format!("word/{id}.xml"), format!("<hdr xmlns:r=\"{R}\">{body}</hdr>").into_bytes());
        format!("<{tag}Reference type=\"{}\" r:id=\"{id}\"/>", if first { "first" } else { "default" })
    }

    pub fn sect(&self, s: &Sheet, refs: &str) -> String {
        format!(
            "<sectPr>{refs}{}{}<pgSz w=\"{}\" h=\"{}\"/><pgMar top=\"{}\" bottom=\"{}\" left=\"{}\" right=\"{}\" header=\"{}\" footer=\"{}\"/></sectPr>",
            if s.continuous { "<type val=\"continuous\"/>" } else { "" },
            if s.title { "<titlePg/>" } else { "" },
            s.w,
            s.h,
            s.top,
            s.bottom,
            s.left,
            s.right,
            s.head,
            s.foot
        )
    }

    pub fn finish(mut self) -> Pkg {
        let mut num = String::from("<numbering>");
        for (id, levels) in &self.lists {
            let _ = write!(num, "<abstractNum abstractNumId=\"{id}\">");
            for (i, l) in levels.iter().enumerate() {
                let _ = write!(
                    num,
                    "<lvl ilvl=\"{i}\"><start val=\"{}\"/><numFmt val=\"{}\"/><lvlText val=\"{}\"/></lvl>",
                    l.start,
                    l.fmt,
                    esc(&l.text)
                );
            }
            num += "</abstractNum>";
        }
        for (id, _) in &self.lists {
            let _ = write!(num, "<num numId=\"{id}\"><abstractNumId val=\"{id}\"/></num>");
        }
        num += "</numbering>";
        let _ = write!(self.rels, "<Relationship Id=\"num\" Type=\"{R}/numbering\" Target=\"numbering.xml\"/>");
        let all = [
            ("word/numbering.xml", num),
            ("word/document.xml", format!("<document xmlns:r=\"{R}\"><body>{}</body></document>", self.body)),
            ("word/_rels/document.xml.rels", format!("<Relationships>{}</Relationships>", self.rels)),
        ];
        for (n, s) in all {
            self.parts.insert(n.into(), s.into_bytes());
        }
        Pkg::from_parts(self.parts)
    }
}

/// Обычный текст (или HTML), сохранённый под именем документа.
pub fn plain(b: &[u8]) -> Option<Pkg> {
    let b = &b[..b.len().min(4 << 20)];
    let s = match b {
        [0xFF, 0xFE, r @ ..] => String::from_utf16_lossy(&r.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>()),
        _ if b.contains(&0) => return None,
        _ => match std::str::from_utf8(b) {
            Ok(s) => s.to_string(),
            Err(e) if e.valid_up_to() + 4 > b.len() => String::from_utf8_lossy(b).into_owned(),
            Err(_) => b.iter().map(|c| cp1251(*c)).collect(),
        },
    };
    let s = s.trim_start_matches('\u{feff}');
    let low = s.get(..s.floor_char_boundary(2000))?.to_ascii_lowercase();
    let html = low.contains("<html") || low.contains("<!doctype html");
    let text = if html { strip_html(s) } else { s.to_string() };
    if text.trim().is_empty() {
        return None;
    }
    let run = Run { font: if html { "Times New Roman" } else { "Calibri" }.into(), size: 11.0, ..Default::default() };
    let par = Par { after: 60, ..Default::default() };
    let mut o = Out::default();
    for l in text.lines().take(20_000) {
        o.body += &format!("<p>{}{}</p>", par.xml(""), text_run(&run, l));
    }
    o.body += &o.sect(&Sheet::default(), "");
    Some(o.finish())
}

fn strip_html(s: &str) -> String {
    let mut o = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('<') {
        o += &rest[..i].split_whitespace().collect::<Vec<_>>().join(" ");
        rest = &rest[i..];
        let low = rest.get(..rest.floor_char_boundary(12)).unwrap_or("").to_ascii_lowercase();
        // Стили и скрипты пропускаем целиком.
        if let Some(end) =
            [("<style", "</style"), ("<script", "</script"), ("<!--", "-->")].iter().find(|t| low.starts_with(t.0)).map(|t| t.1)
        {
            let Some(e) = rest.to_ascii_lowercase().find(end) else { break };
            rest = &rest[e..];
        }
        let Some(e) = rest.find('>') else { break };
        if ["<p", "<br", "<div", "<tr", "<h", "<li", "</table"].iter().any(|t| low.starts_with(t)) {
            o.push('\n');
        } else if low.starts_with("<td") || low.starts_with("<th") {
            o.push('\t');
        } else if !o.ends_with(char::is_whitespace) {
            o.push(' ');
        }
        rest = &rest[e + 1..];
    }
    o.replace("&nbsp;", " ").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&amp;", "&")
}

pub fn cp1251(b: u8) -> char {
    const HI: &str = "ЂЃ‚ѓ„…†‡€‰Љ‹ЊЌЋЏђ‘’“”•–—\u{98}™љ›њќћџ\u{A0}ЎўЈ¤Ґ¦§Ё©Є«¬\u{AD}®Ї°±Ііґµ¶·ё№є»јЅѕї";
    match b {
        0..=0x7F => b as char,
        0x80..=0xBF => HI.chars().nth(b as usize - 0x80).unwrap_or('?'),
        _ => char::from_u32(0x410 + b as u32 - 0xC0).unwrap_or('?'),
    }
}

pub fn cp1252(b: u8) -> char {
    const HI: &str = "€\u{81}‚ƒ„…†‡ˆ‰Š‹Œ\u{8D}Ž\u{8F}\u{90}‘’“”•–—˜™š›œ\u{9D}žŸ";
    match b {
        0x80..=0x9F => HI.chars().nth(b as usize - 0x80).unwrap_or('?'),
        _ => b as char,
    }
}
