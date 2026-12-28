//! Двоичный PPT (PowerPoint 97–2003): слайды, фигуры, текст и картинки переводим в части PPTX.

use std::collections::HashMap;
use std::fmt::Write;

use super::art::{self, Rec, recs};
use super::doc::{Cfb, i32_at, stream, u16_at, u32_at};
use super::legacy::{cp1251, cp1252, esc};
use super::pkg::Pkg;

const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
/// Единица координат — 1/576 дюйма, в PPTX — 1/914400.
const EMU: f32 = 914_400.0 / 576.0;

#[derive(Clone, Default, Debug)]
struct Fmt {
    bold: bool,
    italic: bool,
    under: bool,
    font: Option<u16>,
    size: Option<u16>,
    color: Option<u32>,
    rise: i16,
}

#[derive(Clone, Default, Debug)]
struct Par {
    bullet: Option<bool>,
    ch: Option<u16>,
    al: Option<u16>,
    line: Option<i16>,
    before: Option<i16>,
    after: Option<i16>,
    left: Option<i16>,
    first: Option<i16>,
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn u16(&mut self) -> Option<u16> {
        self.at += 2;
        u16_at(self.b, self.at - 2)
    }

    fn u32(&mut self) -> Option<u32> {
        self.at += 4;
        u32_at(self.b, self.at - 4)
    }

    fn par(&mut self, p: &mut Par) -> Option<()> {
        let m = self.u32()?;
        if m & 15 != 0 {
            let f = self.u16()?;
            if m & 1 != 0 {
                p.bullet = Some(f & 1 != 0);
            }
        }
        if m & 0x80 != 0 {
            p.ch = Some(self.u16()?);
        }
        if m & 0x10 != 0 {
            self.u16()?;
        }
        if m & 0x40 != 0 {
            self.u16()?;
        }
        if m & 0x20 != 0 {
            self.u32()?;
        }
        if m & 0x800 != 0 {
            p.al = Some(self.u16()?);
        }
        for (bit, f) in
            [(0x1000, &mut p.line), (0x2000, &mut p.before), (0x4000, &mut p.after), (0x100, &mut p.left), (0x400, &mut p.first)]
        {
            if m & bit != 0 {
                *f = Some(self.u16()? as i16);
            }
        }
        if m & 0x8000 != 0 {
            self.u16()?;
        }
        if m & 0x10_0000 != 0 {
            self.at += self.u16()? as usize * 4;
        }
        for bit in [0x1_0000, 0xE_0000, 0x20_0000] {
            if m & bit != 0 {
                self.u16()?;
            }
        }
        Some(())
    }

    fn run(&mut self, r: &mut Fmt) -> Option<()> {
        let m = self.u32()?;
        if m & 0xFFFF != 0 {
            let f = self.u16()?;
            for (bit, v) in [(1, &mut r.bold), (2, &mut r.italic), (4, &mut r.under)] {
                if m & bit != 0 {
                    *v = f as u32 & bit != 0;
                }
            }
        }
        if m & 0x1_0000 != 0 {
            r.font = Some(self.u16()?);
        }
        for bit in [0x20_0000, 0x40_0000, 0x80_0000] {
            if m & bit != 0 {
                self.u16()?;
            }
        }
        if m & 0x2_0000 != 0 {
            r.size = Some(self.u16()?);
        }
        if m & 0x4_0000 != 0 {
            r.color = Some(self.u32()?);
        }
        if m & 0x8_0000 != 0 {
            r.rise = self.u16()? as i16;
        }
        Some(())
    }
}

type Styles = HashMap<u16, Vec<(Par, Fmt)>>;

/// Стили текста образца: по видам текста и уровням.
fn master_styles(list: &[Rec], base: &Styles) -> Styles {
    let mut out = base.clone();
    for s in list {
        let mut r = Reader { b: s.data, at: 0 };
        let mut v: Vec<(Par, Fmt)> = Vec::new();
        let n = r.u16().unwrap_or(0).min(5);
        for _ in 0..n {
            let (mut p, mut c) = v.last().cloned().unwrap_or_default();
            if s.inst >= 5 && r.u16().is_none() {
                break;
            }
            if r.par(&mut p).and_then(|_| r.run(&mut c)).is_none() {
                break;
            }
            v.push((p, c));
        }
        if !v.is_empty() {
            out.insert(s.inst, v);
        }
    }
    out
}

/// Текст фигуры: вид, знаки и записи с оформлением.
#[derive(Clone, Default)]
struct Body {
    kind: u16,
    text: String,
    style: Vec<u8>,
}

fn bodies<'a>(list: impl Iterator<Item = Rec<'a>>) -> Vec<Body> {
    let mut out: Vec<Body> = Vec::new();
    for r in list {
        match r.kind {
            3999 => out.push(Body { kind: u32_at(r.data, 0).unwrap_or(4) as u16, ..Default::default() }),
            4000 => {
                if let Some(b) = out.last_mut() {
                    b.text =
                        String::from_utf16_lossy(&r.data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>());
                }
            }
            4008 => {
                if let Some(b) = out.last_mut() {
                    b.text = r.data.iter().map(|c| cp1252(*c)).collect();
                }
            }
            4001 => {
                if let Some(b) = out.last_mut() {
                    b.style = r.data.to_vec();
                }
            }
            _ => {}
        }
    }
    out
}

struct Deck {
    fonts: Vec<String>,
    blips: Vec<Option<Vec<u8>>>,
}

/// Один лист: слайд или образец.
struct Page<'a> {
    scheme: [u32; 8],
    styles: &'a Styles,
    outline: Vec<Body>,
}

fn hex(v: u32) -> String {
    format!("{:02X}{:02X}{:02X}", v & 255, v >> 8 & 255, v >> 16 & 255)
}

impl Page<'_> {
    fn color(&self, v: u32) -> String {
        match v >> 24 {
            i @ 0..=7 => hex(self.scheme[i as usize]),
            _ => hex(v),
        }
    }

    /// Цвет фигуры: у схемы номер лежит в младшем байте.
    fn art_color(&self, v: u32) -> Option<String> {
        match v >> 24 {
            0 | 2 => Some(hex(v)),
            8 => Some(hex(self.scheme[(v & 7) as usize])),
            _ => None,
        }
    }

    fn text(&self, deck: &Deck, b: &Body, o: &mut String) {
        let units: Vec<u16> = b.text.encode_utf16().collect();
        let kind = match b.kind {
            5 | 7 | 8 => 1,
            6 => 0,
            k => k,
        };
        let base = self.styles.get(&b.kind).or_else(|| self.styles.get(&kind)).cloned().unwrap_or_default();
        let level = |i: u16| base.get(i as usize).or(base.last()).cloned().unwrap_or_default();
        // Оформление кусками: сначала абзацы, затем знаки.
        let mut r = Reader { b: &b.style, at: 0 };
        let mut pars: Vec<(usize, u16, Par)> = Vec::new();
        let mut done = 0;
        while !b.style.is_empty() && done < units.len() + 1 {
            let (Some(n), Some(l)) = (r.u32(), r.u16()) else { break };
            let mut p = level(l).0;
            if r.par(&mut p).is_none() {
                break;
            }
            done += (n as usize).max(1);
            pars.push((done, l, p));
        }
        let mut runs: Vec<(usize, Vec<u8>)> = Vec::new();
        done = 0;
        while !b.style.is_empty() && done < units.len() + 1 {
            let Some(n) = r.u32() else { break };
            let from = r.at;
            if r.run(&mut Fmt::default()).is_none() {
                break;
            }
            done += (n as usize).max(1);
            runs.push((done, b.style.get(from..r.at).unwrap_or(&[]).to_vec()));
        }
        let mut at = 0;
        for line in units.split(|c| *c == 13) {
            let (l, p) = pars.iter().find(|p| p.0 > at).map_or_else(|| (0, level(0).0), |p| (p.1, p.2.clone()));
            let base = level(l).1;
            let _ = write!(
                o,
                "<p><pPr lvl=\"{}\" algn=\"{}\"",
                l.min(8),
                ["l", "ctr", "r", "just"].get(p.al.unwrap_or(0) as usize).unwrap_or(&"l")
            );
            let (left, first) = (p.left.unwrap_or(0) as f32 * EMU, p.first.unwrap_or(0) as f32 * EMU);
            let _ = write!(o, " marL=\"{}\" indent=\"{}\">", left as i64, (first - left) as i64);
            for (tag, v) in [("lnSpc", p.line), ("spcBef", p.before), ("spcAft", p.after)] {
                if let Some(v) = v {
                    // Больше нуля — проценты строки, меньше — точные единицы.
                    if v >= 0 {
                        let _ = write!(o, "<{tag}><spcPct val=\"{}\"/></{tag}>", v as i32 * 1000);
                    } else {
                        let _ = write!(o, "<{tag}><spcPts val=\"{}\"/></{tag}>", -(v as i32) * 100 / 8);
                    }
                }
            }
            if p.bullet == Some(true) && !line.is_empty() {
                let c = p.ch.and_then(|c| char::from_u32(c as u32)).map_or('•', super::docx::bullet);
                let _ = write!(o, "<buChar char=\"{}\"/>", esc(&c.to_string()));
            } else {
                *o += "<buNone/>";
            }
            *o += "</pPr>";
            let mut i = 0;
            loop {
                let end = runs.iter().find(|r| r.0 > at + i).map_or(usize::MAX, |r| r.0);
                let to = end.saturating_sub(at).min(line.len()).max(i);
                let mut f = base.clone();
                if let Some(r) = runs.iter().find(|r| r.0 > at + i) {
                    let _ = Reader { b: &r.1, at: 0 }.run(&mut f);
                }
                let tag = if line.is_empty() { "endParaRPr" } else { "rPr" };
                let mut rp = format!(
                    "<{tag} sz=\"{}\" b=\"{}\" i=\"{}\" u=\"{}\"{}>",
                    f.size.unwrap_or(18).clamp(1, 400) as u32 * 100,
                    f.bold as u8,
                    f.italic as u8,
                    if f.under { "sng" } else { "none" },
                    if f.rise != 0 { format!(" baseline=\"{}\"", f.rise as i32 * 1000) } else { String::new() }
                );
                let _ = write!(rp, "<solidFill><srgbClr val=\"{}\"/></solidFill>", self.color(f.color.unwrap_or(0x0100_0000)));
                if let Some(n) = f.font.and_then(|i| deck.fonts.get(i as usize)) {
                    let _ = write!(rp, "<latin typeface=\"{}\"/>", esc(n));
                }
                let _ = write!(rp, "</{tag}>");
                if line.is_empty() {
                    *o += &rp;
                    break;
                }
                let s = String::from_utf16_lossy(&line[i..to]);
                for (k, part) in s.split('\u{B}').enumerate() {
                    if k > 0 {
                        *o += "<br/>";
                    }
                    if !part.is_empty() {
                        let _ = write!(o, "<r>{rp}<t>{}</t></r>", esc(part));
                    }
                }
                if to >= line.len() || to == i {
                    break;
                }
                i = to;
            }
            *o += "</p>";
            at += line.len() + 1;
        }
    }

    /// Фигуры группы. `m` переводит координаты группы в координаты листа.
    fn group(&self, deck: &Deck, g: &Rec, m: [f32; 4], master: bool, used: &mut Vec<usize>, o: &mut String, depth: u8) {
        for (i, r) in recs(g.data).enumerate() {
            if r.kind == 0xF003 && depth < 12 {
                let Some(head) = r.find(0xF004) else { continue };
                let Some(f) = head.find(0xF009) else { continue };
                let v = |i: usize| i32_at(f.data, i * 4).unwrap_or(0) as f32;
                let (x0, y0, x1, y1) = (v(0), v(1), v(2), v(3));
                let Some(a) = anchor(&head, m) else { continue };
                let (kx, ky) = (a[2] / (x1 - x0).max(1.0), a[3] / (y1 - y0).max(1.0));
                self.group(deck, &r, [a[0] - x0 * kx, a[1] - y0 * ky, kx, ky], master, used, o, depth + 1);
            } else if r.kind == 0xF004 && !(i == 0 && depth > 0) {
                self.shape(deck, &r, m, master, used, o);
            }
        }
    }

    fn shape(&self, deck: &Deck, sp: &Rec, m: [f32; 4], master: bool, used: &mut Vec<usize>, o: &mut String) {
        let Some(fsp) = sp.find(0xF00A) else { return };
        let flags = u32_at(fsp.data, 4).unwrap_or(0);
        // Удалённые фигуры и сам корень группы.
        if flags & (8 | 4 | 1) != 0 {
            return;
        }
        let ph = sp.find(0xF011).and_then(|c| c.find(3011)).is_some();
        if master && ph {
            return;
        }
        let Some([x, y, w, h]) = anchor(sp, m) else { return };
        let prop = |id| art::prop(sp, id).map(|v| v as u32);
        // Флажок действует, когда выставлен и бит «задан».
        let flag = |id, bit: u32, def: bool| match prop(id) {
            Some(v) if v >> (bit + 16) & 1 == 1 => v >> bit & 1 == 1,
            _ => def,
        };
        let geom = match fsp.inst {
            1 | 202 | 75 | 0 => "rect",
            2 => "roundRect",
            3 => "ellipse",
            4 => "diamond",
            5 => "triangle",
            6 => "rtTriangle",
            7 => "parallelogram",
            8 => "trapezoid",
            9 => "hexagon",
            13 => "rightArrow",
            20 | 32..=40 => "line",
            66 => "leftArrow",
            67 => "downArrow",
            68 => "upArrow",
            _ => "rect",
        };
        let line_only = geom == "line";
        let plain = matches!(fsp.inst, 202 | 75) || (ph && fsp.inst <= 1);
        let rot = prop(4).map_or(0, |v| (v as i32 as f32 / 65536.0 * 60_000.0) as i64);
        let xf = format!(
            "<xfrm rot=\"{rot}\" flipH=\"{}\" flipV=\"{}\"><off x=\"{}\" y=\"{}\"/><ext cx=\"{}\" cy=\"{}\"/></xfrm>",
            flags >> 6 & 1,
            flags >> 7 & 1,
            (x * EMU) as i64,
            (y * EMU) as i64,
            (w * EMU) as i64,
            (h * EMU) as i64
        );
        let mut fill = "<noFill/>".to_string();
        if flag(0x1BF, 4, !plain) && !line_only {
            let kind = prop(0x180).unwrap_or(0);
            if let Some(i) = prop(0x186).filter(|_| matches!(kind, 1..=3)) {
                let i = (i as usize).wrapping_sub(1);
                if deck.blips.get(i).is_some_and(|b| b.is_some()) {
                    used.push(i);
                    fill = format!("<blipFill><blip embed=\"b{i}\"/></blipFill>");
                }
            } else if let Some(c) = self.art_color(prop(0x181).unwrap_or(0x0800_0004)) {
                fill = format!("<solidFill><srgbClr val=\"{c}\"/></solidFill>");
                if let Some(a) = prop(0x182) {
                    fill =
                        format!("<solidFill><srgbClr val=\"{c}\"><alpha val=\"{}\"/></srgbClr></solidFill>", a as u64 * 100_000 / 65_536);
                }
            }
        }
        let mut ln = "<ln><noFill/></ln>".to_string();
        if flag(0x1FF, 3, !plain)
            && let Some(c) = self.art_color(prop(0x1C0).unwrap_or(0x0800_0001))
        {
            ln = format!("<ln w=\"{}\"><solidFill><srgbClr val=\"{c}\"/></solidFill></ln>", prop(0x1CB).unwrap_or(9525));
        }
        if let Some(i) = prop(0x104).map(|i| (i as usize).wrapping_sub(1)) {
            if deck.blips.get(i).is_some_and(|b| b.is_some()) {
                used.push(i);
                let cut = |id| (art::prop(sp, id).unwrap_or(0) as f32 / 65536.0 * 100_000.0) as i64;
                let _ = write!(
                    o,
                    "<pic><blipFill><blip embed=\"b{i}\"/><srcRect t=\"{}\" b=\"{}\" l=\"{}\" r=\"{}\"/></blipFill><spPr>{xf}<prstGeom prst=\"rect\"/>{ln}</spPr></pic>",
                    cut(0x100),
                    cut(0x101),
                    cut(0x102),
                    cut(0x103)
                );
            }
            return;
        }
        let _ = write!(o, "<sp><nvSpPr><nvPr/></nvSpPr><spPr>{xf}<prstGeom prst=\"{geom}\"/>{fill}{ln}</spPr>");
        if let Some(t) = sp.find(0xF00D) {
            let mut b = bodies(recs(t.data));
            if let Some(i) = recs(t.data).find(|r| r.kind == 3998).and_then(|r| u32_at(r.data, 0)) {
                b = self.outline.get(i as usize).cloned().into_iter().collect();
            }
            if let Some(b) = b.first().filter(|b| !b.text.is_empty()) {
                let side = |id, d: u32| prop(id).unwrap_or(d);
                // Заголовок по умолчанию стоит посередине, остальной текст — сверху.
                let an = prop(0x87).unwrap_or(if ph && matches!(b.kind, 0 | 6) { 1 } else { 0 });
                let _ = write!(
                    o,
                    "<txBody><bodyPr anchor=\"{}\" lIns=\"{}\" tIns=\"{}\" rIns=\"{}\" bIns=\"{}\" wrap=\"{}\"/>",
                    ["t", "ctr", "b"][(an % 3) as usize],
                    side(0x81, 91_440),
                    side(0x82, 45_720),
                    side(0x83, 91_440),
                    side(0x84, 45_720),
                    if prop(0x85) == Some(2) { "none" } else { "square" }
                );
                self.text(deck, b, o);
                *o += "</txBody>";
            }
        }
        *o += "</sp>";
    }
}

/// Место фигуры на листе: слева, сверху, ширина, высота.
fn anchor(sp: &Rec, m: [f32; 4]) -> Option<[f32; 4]> {
    if let Some(a) = sp.find(0xF010) {
        let v = |i: usize| {
            if a.data.len() >= 16 { i32_at(a.data, i * 4).map(|v| v as f32) } else { u16_at(a.data, i * 2).map(|v| v as i16 as f32) }
        };
        let (t, l, r, b) = (v(0)?, v(1)?, v(2)?, v(3)?);
        return Some([l, t, r - l, b - t]);
    }
    let a = sp.find(0xF00F)?;
    let v = |i: usize| i32_at(a.data, i * 4).map(|v| v as f32);
    let (l, t, r, b) = (v(0)?, v(1)?, v(2)?, v(3)?);
    Some([m[0] + l * m[2], m[1] + t * m[3], (r - l) * m[2], (b - t) * m[3]])
}

pub fn convert(c: &mut Cfb) -> Option<Pkg> {
    let user = stream(c, "Current User")?;
    let b = stream(c, "PowerPoint Document")?;
    let pics = stream(c, "Pictures").unwrap_or_default();
    // Особая метка означает файл под паролем.
    if u32_at(&user, 12)? == 0xF3D1_C4DF {
        return None;
    }
    // Правки файла идут цепочкой; действует последнее положение каждой части.
    let mut places: HashMap<u32, usize> = HashMap::new();
    let mut edit = u32_at(&user, 16)? as usize;
    let mut doc_id = 0;
    for _ in 0..1000 {
        let e = recs(b.get(edit..)?).next().filter(|r| r.kind == 4085)?;
        if doc_id == 0 {
            doc_id = u32_at(e.data, 16)?;
        }
        let dir = recs(b.get(u32_at(e.data, 12)? as usize..)?).next()?;
        let mut at = 0;
        while let Some(h) = u32_at(dir.data, at) {
            for k in 0..(h >> 20) as usize {
                if let Some(o) = u32_at(dir.data, at + 4 + k * 4) {
                    places.entry((h & 0xF_FFFF) + k as u32).or_insert(o as usize);
                }
            }
            at += 4 + (h >> 20) as usize * 4;
        }
        edit = u32_at(e.data, 8)? as usize;
        if edit == 0 {
            break;
        }
    }
    let part = |id: u32| recs(b.get(*places.get(&id)?..)?).next();
    let doc = part(doc_id)?;
    let da = doc.find(1001)?;
    let size = (i32_at(da.data, 0)?.clamp(100, 40_000), i32_at(da.data, 4)?.clamp(100, 40_000));
    let mut fonts = Vec::new();
    doc.all(4023, 4, &mut fonts);
    let env = doc.find(1010);
    let mut st = Vec::new();
    if let Some(e) = &env {
        e.all(4003, 2, &mut st);
    }
    let base = master_styles(&st, &Styles::new());
    let deck = Deck {
        fonts: fonts
            .iter()
            .map(|f| {
                let v: Vec<u16> = f
                    .data
                    .get(..64)
                    .unwrap_or(&[])
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .take_while(|c| *c != 0)
                    .collect();
                // Старые русские файлы хранят имя шрифта байтами.
                String::from_utf16_lossy(&v).chars().map(|c| if ('\u{80}'..='\u{FF}').contains(&c) { cp1251(c as u8) } else { c }).collect()
            })
            .collect(),
        blips: doc
            .find(1035)
            .and_then(|d| d.find(0xF000))
            .and_then(|d| d.find(0xF001))
            .map(|s| recs(s.data).map(|r| art::stored(&r, &pics)).collect())
            .unwrap_or_default(),
    };
    let scheme = |r: &Rec| -> Option<[u32; 8]> {
        let s = recs(r.data).find(|x| x.kind == 2032 && x.inst == 1)?;
        let mut v = [0; 8];
        for (i, v) in v.iter_mut().enumerate() {
            *v = u32_at(s.data, i * 4)?;
        }
        Some(v)
    };
    // Списки листов: у образцов вид 1, у слайдов — 0.
    let lists: Vec<Rec> = recs(doc.data).filter(|r| r.kind == 4080).collect();
    let mut masters: HashMap<u32, Rec> = HashMap::new();
    for l in lists.iter().filter(|l| l.inst == 1) {
        for p in recs(l.data).filter(|r| r.kind == 1011) {
            if let (Some(id), Some(r)) = (u32_at(p.data, 12), u32_at(p.data, 0).and_then(part)) {
                masters.insert(id, r);
            }
        }
    }
    let mut parts: HashMap<String, Vec<u8>> = HashMap::new();
    let (mut ids, mut rels) = (String::new(), String::new());
    let mut n = 0;
    for l in lists.iter().filter(|l| l.inst == 0) {
        let all: Vec<Rec> = recs(l.data).collect();
        for (i, p) in all.iter().enumerate().filter(|(_, r)| r.kind == 1011) {
            let Some(slide) = u32_at(p.data, 0).and_then(part) else { continue };
            let outline = bodies(all[i + 1..].iter().take_while(|r| r.kind != 1011).copied());
            let atom = slide.find(1007);
            let get = |o: usize| atom.and_then(|a| u32_at(a.data, o)).unwrap_or(0);
            let flags = atom.and_then(|a| u16_at(a.data, 20)).unwrap_or(7);
            // Слайд может стоять на образце заголовка, а тот — на основном.
            let master = masters.get(&get(12));
            let main = master.and_then(|m| {
                if m.kind == 1006 { m.find(1007).and_then(|a| u32_at(a.data, 12)).and_then(|i| masters.get(&i)) } else { Some(m) }
            });
            let mut st = Vec::new();
            if let Some(m) = main {
                st.extend(recs(m.data).filter(|r| r.kind == 4003));
            }
            let styles = master_styles(&st, &base);
            let own = scheme(&slide).filter(|_| flags & 2 == 0);
            let colors = own
                .or_else(|| master.and_then(scheme))
                .or_else(|| scheme(&slide))
                .unwrap_or([0xFF_FFFF, 0, 0x80_8080, 0, 0xE0_E3BB, 0x99_3333, 0x99_9900, 0x00_CC99]);
            let page = Page { scheme: colors, styles: &styles, outline };
            let mut used = Vec::new();
            let mut tree = String::new();
            fn dg<'a>(r: &Rec<'a>) -> Option<Rec<'a>> {
                r.find(1036)?.find(0xF002)
            }
            // Фон: свой или от образца.
            let from = if flags & 4 != 0 { master.unwrap_or(&slide) } else { &slide };
            let back = dg(from).and_then(|d| d.find(0xF004));
            let mut bg = format!("<solidFill><srgbClr val=\"{}\"/></solidFill>", hex(colors[0]));
            if let Some(s) = &back {
                let pic = art::prop(s, 0x186).filter(|_| matches!(art::prop(s, 0x180), Some(1..=3))).map(|i| (i as usize).wrapping_sub(1));
                if let Some(i) = pic.filter(|i| deck.blips.get(*i).is_some_and(|b| b.is_some())) {
                    used.push(i);
                    bg = format!("<blipFill><blip embed=\"b{i}\"/></blipFill>");
                } else if let Some(c) = art::prop(s, 0x181).and_then(|c| page.art_color(c as u32)) {
                    bg = format!("<solidFill><srgbClr val=\"{c}\"/></solidFill>");
                    // Плавный переход между двумя цветами.
                    if let (Some(4..=8), Some(c2)) = (art::prop(s, 0x180), art::prop(s, 0x183).and_then(|c| page.art_color(c as u32))) {
                        bg = format!(
                            "<gradFill><gsLst><gs pos=\"0\"><srgbClr val=\"{c}\"/></gs><gs pos=\"100000\"><srgbClr val=\"{c2}\"/></gs></gsLst></gradFill>"
                        );
                    }
                }
            }
            for (r, is_master) in [(master.filter(|_| flags & 1 != 0), true), (Some(&slide), false)] {
                if let Some(g) = r.and_then(dg).and_then(|d| d.find(0xF003)) {
                    page.group(&deck, &g, [0.0, 0.0, 1.0, 1.0], is_master, &mut used, &mut tree, 0);
                }
            }
            n += 1;
            let _ = write!(ids, "<sldId r:id=\"s{n}\"/>");
            let _ = write!(rels, "<Relationship Id=\"s{n}\" Type=\"{R}/slide\" Target=\"s{n}.xml\"/>");
            used.sort_unstable();
            used.dedup();
            let mut own = String::new();
            for i in used {
                let _ = write!(own, "<Relationship Id=\"b{i}\" Type=\"{R}/image\" Target=\"b{i}.img\"/>");
                if let Some(Some(d)) = deck.blips.get(i) {
                    parts.entry(format!("ppt/b{i}.img")).or_insert_with(|| d.clone());
                }
            }
            parts.insert(
                format!("ppt/s{n}.xml"),
                format!("<sld><cSld><bg><bgPr>{bg}</bgPr></bg><spTree>{tree}</spTree></cSld></sld>").into_bytes(),
            );
            parts.insert(format!("ppt/_rels/s{n}.xml.rels"), format!("<Relationships>{own}</Relationships>").into_bytes());
        }
    }
    let all = [
        (
            "_rels/.rels",
            format!("<Relationships><Relationship Id=\"a\" Type=\"{R}/officeDocument\" Target=\"ppt/p.xml\"/></Relationships>"),
        ),
        ("ppt/_rels/p.xml.rels", format!("<Relationships>{rels}</Relationships>")),
        (
            "ppt/p.xml",
            format!(
                "<presentation xmlns:r=\"{R}\"><sldIdLst>{ids}</sldIdLst><sldSz cx=\"{}\" cy=\"{}\"/></presentation>",
                (size.0 as f32 * EMU) as i64,
                (size.1 as f32 * EMU) as i64
            ),
        ),
    ];
    for (k, s) in all {
        parts.insert(k.into(), s.into_bytes());
    }
    Some(Pkg::from_parts(parts))
}
