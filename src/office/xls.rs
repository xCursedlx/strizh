//! Двоичный XLS (Excel 97–2003): значения и основное оформление переводим в части XLSX.

use std::collections::HashMap;
use std::fmt::Write;

use super::doc::{Cfb, stream, u16_at, u32_at};
use super::legacy::{cp1251, esc};
use super::pkg::Pkg;

const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// Стандартные цвета, начиная с номера 8.
const PALETTE: [u32; 56] = [
    0x000000, 0xFFFFFF, 0xFF0000, 0x00FF00, 0x0000FF, 0xFFFF00, 0xFF00FF, 0x00FFFF, 0x800000, 0x008000, 0x000080, 0x808000, 0x800080,
    0x008080, 0xC0C0C0, 0x808080, 0x9999FF, 0x993366, 0xFFFFCC, 0xCCFFFF, 0x660066, 0xFF8080, 0x0066CC, 0xCCCCFF, 0x000080, 0xFF00FF,
    0xFFFF00, 0x00FFFF, 0x800080, 0x800000, 0x008080, 0x0000FF, 0x00CCFF, 0xCCFFFF, 0xCCFFCC, 0xFFFF99, 0x99CCFF, 0xFF99CC, 0xCC99FF,
    0xFFCC99, 0x3366FF, 0x33CCCC, 0x99CC00, 0xFFCC00, 0xFF9900, 0xFF6600, 0x666699, 0x969696, 0x003366, 0x339966, 0x003300, 0x333300,
    0x993300, 0x993366, 0x333399, 0x333333,
];

/// Записи книги: вид, данные и продолжения (они идут отдельными записями).
fn records(b: &[u8], from: usize) -> impl Iterator<Item = (u16, Vec<&[u8]>)> {
    let mut at = from;
    std::iter::from_fn(move || {
        let one = |at: usize| Some((u16_at(b, at)?, b.get(at + 4..at + 4 + u16_at(b, at + 2)? as usize)?));
        let (k, d) = one(at)?;
        at += 4 + d.len();
        let mut v = vec![d];
        while let Some((0x3C, d)) = one(at) {
            at += 4 + d.len();
            v.push(d);
        }
        Some((k, v))
    })
}

/// Чтение строк, которые могут переходить из записи в запись посреди слова.
struct Reader<'a> {
    parts: Vec<&'a [u8]>,
    i: usize,
    at: usize,
}

impl Reader<'_> {
    fn byte(&mut self) -> Option<u8> {
        while self.at >= self.parts.get(self.i)?.len() {
            self.i += 1;
            self.at = 0;
        }
        self.at += 1;
        self.parts[self.i].get(self.at - 1).copied()
    }

    fn u16(&mut self) -> Option<u16> {
        Some(self.byte()? as u16 | (self.byte()? as u16) << 8)
    }

    fn skip(&mut self, n: usize) -> Option<()> {
        for _ in 0..n {
            self.byte()?;
        }
        Some(())
    }

    /// Строка BIFF8: длина уже известна.
    fn text(&mut self, n: usize) -> Option<String> {
        let f = self.byte()?;
        let mut wide = f & 1 == 1;
        let runs = if f & 8 != 0 { self.u16()? as usize } else { 0 };
        let ext = if f & 4 != 0 { self.u16()? as usize | (self.u16()? as usize) << 16 } else { 0 };
        let mut v = Vec::with_capacity(n.min(4096));
        for _ in 0..n {
            // На границе записей ширина знака задаётся заново.
            if self.at >= self.parts.get(self.i)?.len() {
                self.i += 1;
                self.at = 1;
                wide = self.parts.get(self.i)?.first()? & 1 == 1;
            }
            v.push(if wide { self.u16()? } else { self.byte()? as u16 });
        }
        self.skip(runs * 4 + ext)?;
        Some(String::from_utf16_lossy(&v))
    }
}

fn rk(v: u32) -> f64 {
    let x = if v & 2 != 0 { (v as i32 >> 2) as f64 } else { f64::from_bits(((v & !3) as u64) << 32) };
    if v & 1 != 0 { x / 100.0 } else { x }
}

fn cell_name(r: usize, mut c: usize) -> String {
    let mut s = String::new();
    loop {
        s.insert(0, (b'A' + (c % 26) as u8) as char);
        if c < 26 {
            break;
        }
        c = c / 26 - 1;
    }
    format!("{s}{}", r + 1)
}

enum Val {
    Num(f64),
    Str(String),
    Bool(bool),
    Err,
    None,
}

pub fn convert(c: &mut Cfb) -> Option<Pkg> {
    let b = stream(c, "Workbook").or_else(|| stream(c, "Book"))?;
    let old = u16_at(&b, 4)? < 0x600;
    let mut colors = PALETTE;
    let (mut sheets, mut strings) = (Vec::new(), Vec::new());
    let (mut fonts, mut fills, mut xfs, mut formats) = (String::new(), String::from("<fill/>"), String::new(), String::new());
    let mut fill_n = 1;
    let mut font_raw: Vec<(f32, u16, bool, bool)> = Vec::new();
    let mut xf_raw: Vec<Vec<u8>> = Vec::new();
    for (k, v) in records(&b, 0) {
        let d = v[0];
        match k {
            // Книга под паролем.
            0x2F => return None,
            0x85 => {
                let n = *d.get(6)? as usize;
                let name = if old {
                    d.get(7..7 + n)?.iter().map(|b| cp1251(*b)).collect()
                } else {
                    Reader { parts: vec![d], i: 0, at: 7 }.text(n).unwrap_or_default()
                };
                // Скрытые листы и листы-диаграммы не показываем.
                if d[4] & 3 == 0 && d[5] == 0 {
                    sheets.push((u32_at(d, 0)? as usize, name));
                }
            }
            0xFC => {
                let n = u32_at(d, 4)?;
                let mut r = Reader { parts: v, i: 0, at: 8 };
                for _ in 0..n {
                    let Some(s) = r.u16().and_then(|n| r.text(n as usize)) else { break };
                    strings.push(s);
                }
            }
            0x92 => {
                for (i, own) in colors.iter_mut().enumerate().take(u16_at(d, 0)? as usize) {
                    if let Some(c) = d.get(2 + i * 4..5 + i * 4) {
                        *own = (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32;
                    }
                }
            }
            0x31 => {
                let fl = u16_at(d, 2)?;
                font_raw.push((u16_at(d, 0)? as f32 / 20.0, u16_at(d, 4)?, u16_at(d, 6)? >= 600, fl & 2 != 0));
                // Шрифта с номером 4 в файле не бывает: счёт идёт мимо него.
                if font_raw.len() == 4 {
                    font_raw.push((10.0, 0x7FFF, false, false));
                }
            }
            0x41E if !old => {
                let n = u16_at(d, 2)? as usize;
                if let Some(s) = (Reader { parts: vec![d], i: 0, at: 4 }).text(n) {
                    let _ = write!(formats, "<numFmt numFmtId=\"{}\" formatCode=\"{}\"/>", u16_at(d, 0)?, esc(&s));
                }
            }
            0xE0 => xf_raw.push(d.to_vec()),
            0x0A => break,
            _ => {}
        }
    }
    let color = |i: u16| (8..64).contains(&i).then(|| format!("{:06X}", colors[i as usize - 8]));
    for (size, col, bold, italic) in &font_raw {
        let _ = write!(fonts, "<font><sz val=\"{size}\"/>");
        for (on, t) in [(*bold, "<b/>"), (*italic, "<i/>")] {
            if on {
                fonts += t;
            }
        }
        if let Some(c) = color(*col) {
            let _ = write!(fonts, "<color rgb=\"FF{c}\"/>");
        }
        fonts += "</font>";
    }
    for d in &xf_raw {
        let (font, fmt) = (u16_at(d, 0)?, u16_at(d, 2)?);
        let al = d.get(6).copied().unwrap_or(0);
        let mut fill = 0;
        let look = if old { (0, 0) } else { (u32_at(d, 14).unwrap_or(0) >> 26, u16_at(d, 18).unwrap_or(0) & 0x7F) };
        if look.0 == 1
            && let Some(c) = color(look.1)
        {
            let _ = write!(fills, "<fill><patternFill patternType=\"solid\"><fgColor rgb=\"FF{c}\"/></patternFill></fill>");
            fill = fill_n;
            fill_n += 1;
        }
        let h = ["", "left", "center", "right"].get((al & 7) as usize).copied().unwrap_or("");
        let _ = write!(
            xfs,
            "<xf numFmtId=\"{fmt}\" fontId=\"{font}\" fillId=\"{fill}\" applyFill=\"1\" applyFont=\"1\"><alignment{} wrapText=\"{}\"/></xf>",
            if h.is_empty() { String::new() } else { format!(" horizontal=\"{h}\"") },
            al >> 3 & 1
        );
    }
    let mut parts: HashMap<String, Vec<u8>> = HashMap::new();
    let (mut list, mut rels) = (String::new(), String::new());
    for (i, (at, name)) in sheets.iter().enumerate() {
        let _ = write!(list, "<sheet name=\"{}\" r:id=\"s{i}\"/>", esc(name));
        let _ = write!(rels, "<Relationship Id=\"s{i}\" Type=\"{R}/worksheet\" Target=\"s{i}.xml\"/>");
        parts.insert(format!("xl/s{i}.xml"), sheet(&b, *at, old, &strings).into_bytes());
    }
    let _ = write!(rels, "<Relationship Id=\"st\" Type=\"{R}/styles\" Target=\"styles.xml\"/>");
    let all = [
        (
            "_rels/.rels",
            format!("<Relationships><Relationship Id=\"a\" Type=\"{R}/officeDocument\" Target=\"xl/workbook.xml\"/></Relationships>"),
        ),
        ("xl/workbook.xml", format!("<workbook xmlns:r=\"{R}\"><sheets>{list}</sheets></workbook>")),
        ("xl/_rels/workbook.xml.rels", format!("<Relationships>{rels}</Relationships>")),
        (
            "xl/styles.xml",
            format!(
                "<styleSheet><numFmts>{formats}</numFmts><fonts>{fonts}</fonts><fills>{fills}</fills><cellXfs>{xfs}</cellXfs></styleSheet>"
            ),
        ),
    ];
    for (n, s) in all {
        parts.insert(n.into(), s.into_bytes());
    }
    Some(Pkg::from_parts(parts))
}

fn sheet(b: &[u8], at: usize, old: bool, strings: &[String]) -> String {
    let (mut cols, mut merges) = (String::new(), String::new());
    let mut rows: std::collections::BTreeMap<usize, (Option<f32>, bool, std::collections::BTreeMap<usize, (u16, Val)>)> =
        Default::default();
    // Формула с текстовым ответом: сам текст лежит в следующей записи.
    let mut wait: Option<(usize, usize, u16)> = None;
    let mut depth = 0;
    for (k, v) in records(b, at) {
        let d = v[0];
        // Внутри листа бывают вложенные диаграммы со своими записями.
        if matches!(k, 0x809 | 0x409 | 0x209) {
            depth += 1;
        }
        if k == 0x0A {
            depth -= 1;
            if depth <= 0 {
                break;
            }
        }
        if depth > 1 {
            continue;
        }
        let place = || Some((u16_at(d, 0)? as usize, u16_at(d, 2)? as usize, u16_at(d, 4)?));
        let mut size: Option<(usize, Option<f32>, bool)> = None;
        let mut put = |r: usize, c: usize, xf: u16, v: Val| {
            if c < 256 {
                rows.entry(r).or_default().2.insert(c, (xf, v));
            }
        };
        let mut read = || -> Option<()> {
            match k {
                0x7D => {
                    let (a, z, w) = (u16_at(d, 0)?, u16_at(d, 2)?.min(255), u16_at(d, 4)?);
                    let hidden = u16_at(d, 8)? & 1;
                    let _ = write!(
                        cols,
                        "<col min=\"{}\" max=\"{}\" width=\"{}\" hidden=\"{hidden}\" customWidth=\"1\"/>",
                        a + 1,
                        z + 1,
                        w as f32 / 256.0
                    );
                }
                0x208 => {
                    let (h, f) = (u16_at(d, 6)?, u16_at(d, 12)?);
                    size = Some((u16_at(d, 0)? as usize, (h & 0x8000 == 0).then_some((h & 0x7FFF) as f32 / 20.0), f & 0x20 != 0));
                }
                0xFD => {
                    let (r, c, x) = place()?;
                    put(r, c, x, Val::Str(strings.get(u32_at(d, 6)? as usize)?.clone()));
                }
                0x203 => {
                    let (r, c, x) = place()?;
                    put(r, c, x, Val::Num(f64::from_le_bytes(d.get(6..14)?.try_into().ok()?)));
                }
                0x27E => {
                    let (r, c, x) = place()?;
                    put(r, c, x, Val::Num(rk(u32_at(d, 6)?)));
                }
                0xBD => {
                    let (r, c, _) = place()?;
                    for (i, x) in d.get(4..d.len() - 2)?.chunks_exact(6).enumerate() {
                        put(r, c + i, u16_at(x, 0)?, Val::Num(rk(u32_at(x, 2)?)));
                    }
                }
                0x204 => {
                    let (r, c, x) = place()?;
                    let n = u16_at(d, 6)? as usize;
                    let s = if old {
                        d.get(8..8 + n)?.iter().map(|b| cp1251(*b)).collect()
                    } else {
                        Reader { parts: v.clone(), i: 0, at: 8 }.text(n)?
                    };
                    put(r, c, x, Val::Str(s));
                }
                0x205 => {
                    let (r, c, x) = place()?;
                    put(r, c, x, if *d.get(7)? == 0 { Val::Bool(d[6] != 0) } else { Val::Err });
                }
                0x201 => {
                    let (r, c, x) = place()?;
                    put(r, c, x, Val::None);
                }
                0xBE => {
                    let (r, c, _) = place()?;
                    for (i, x) in d.get(4..d.len() - 2)?.chunks_exact(2).enumerate() {
                        put(r, c + i, u16_at(x, 0)?, Val::None);
                    }
                }
                0x06 | 0x206 | 0x406 => {
                    let (r, c, x) = place()?;
                    let v = d.get(6..14)?;
                    if v[6..] == [0xFF, 0xFF] {
                        match v[0] {
                            0 => wait = Some((r, c, x)),
                            1 => put(r, c, x, Val::Bool(v[2] != 0)),
                            2 => put(r, c, x, Val::Err),
                            _ => put(r, c, x, Val::None),
                        }
                    } else {
                        put(r, c, x, Val::Num(f64::from_le_bytes(v.try_into().ok()?)));
                    }
                }
                0x207 => {
                    let (r, c, x) = wait.take()?;
                    let n = u16_at(d, 0)? as usize;
                    let s = if old {
                        d.get(2..2 + n)?.iter().map(|b| cp1251(*b)).collect()
                    } else {
                        Reader { parts: v.clone(), i: 0, at: 2 }.text(n)?
                    };
                    put(r, c, x, Val::Str(s));
                }
                0xE5 => {
                    for m in d.get(2..)?.chunks_exact(8) {
                        let g = |i: usize| u16_at(m, i).unwrap_or(0) as usize;
                        let _ = write!(merges, "<mergeCell ref=\"{}:{}\"/>", cell_name(g(0), g(4)), cell_name(g(2), g(6)));
                    }
                }
                _ => {}
            }
            Some(())
        };
        let _ = read();
        if let Some((r, h, hidden)) = size {
            let r = rows.entry(r).or_default();
            (r.0, r.1) = (h, hidden);
        }
    }
    let mut o = format!("<worksheet>{}<sheetData>", if cols.is_empty() { String::new() } else { format!("<cols>{cols}</cols>") });
    for (r, (h, hidden, cells)) in &rows {
        let _ = write!(o, "<row r=\"{}\"", r + 1);
        if let Some(h) = h {
            let _ = write!(o, " ht=\"{h}\"");
        }
        o += if *hidden { " hidden=\"1\">" } else { ">" };
        for (c, (x, v)) in cells {
            let at = cell_name(*r, *c);
            let _ = match v {
                Val::Num(n) => write!(o, "<c r=\"{at}\" s=\"{x}\"><v>{n}</v></c>"),
                Val::Str(s) => write!(o, "<c r=\"{at}\" s=\"{x}\" t=\"inlineStr\"><is><t>{}</t></is></c>", esc(s)),
                Val::Bool(b) => {
                    write!(o, "<c r=\"{at}\" s=\"{x}\" t=\"inlineStr\"><is><t>{}</t></is></c>", if *b { "ИСТИНА" } else { "ЛОЖЬ" })
                }
                Val::Err => write!(o, "<c r=\"{at}\" s=\"{x}\" t=\"inlineStr\"><is><t>#ОШИБКА</t></is></c>"),
                Val::None => write!(o, "<c r=\"{at}\" s=\"{x}\"/>"),
            };
        }
        o += "</row>";
    }
    o += "</sheetData>";
    if !merges.is_empty() {
        let _ = write!(o, "<mergeCells>{merges}</mergeCells>");
    }
    o + "</worksheet>"
}
