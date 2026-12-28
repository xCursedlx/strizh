//! Двоичный DOC (Word 97–2003): текст, стили, списки, таблицы, картинки, колонтитулы.

use std::collections::HashMap;
use std::io::Read;

use super::art;
use super::legacy::{self, *};
use super::pkg::Pkg;

pub fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(i..i.checked_add(2)?)?.try_into().ok()?))
}

pub fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i.checked_add(4)?)?.try_into().ok()?))
}

pub fn i32_at(b: &[u8], i: usize) -> Option<i32> {
    u32_at(b, i).map(|v| v as i32)
}

pub type Cfb = cfb::CompoundFile<std::io::Cursor<Vec<u8>>>;

pub fn stream(c: &mut Cfb, name: &str) -> Option<Vec<u8>> {
    let mut v = Vec::new();
    c.open_stream(name).ok()?.take(200 << 20).read_to_end(&mut v).ok()?;
    Some(v)
}

/// Команды оформления: код и данные.
fn sprms(mut b: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    std::iter::from_fn(move || {
        let op = u16_at(b, 0)?;
        let (skip, n) = match op >> 13 {
            0 | 1 => (2, 1),
            2 | 4 | 5 => (2, 2),
            3 => (2, 4),
            7 => (2, 3),
            _ if op == 0xD608 => (4, (u16_at(b, 2)? as usize).saturating_sub(1)),
            _ => (3, *b.get(2)? as usize),
        };
        let d = b.get(skip..skip + n)?;
        b = &b[skip + n..];
        Some((op, d))
    })
}

const ICO: [[u8; 3]; 17] = [
    [0, 0, 0],
    [0, 0, 0],
    [0, 0, 255],
    [0, 255, 255],
    [0, 255, 0],
    [255, 0, 255],
    [255, 0, 0],
    [255, 255, 0],
    [255, 255, 255],
    [0, 0, 128],
    [0, 128, 128],
    [0, 128, 0],
    [128, 0, 128],
    [128, 0, 0],
    [128, 128, 0],
    [128, 128, 128],
    [192, 192, 192],
];

/// Цвет: четвёртый байт 0xFF означает «авто».
fn cv(d: &[u8]) -> Option<[u8; 3]> {
    (d.len() >= 4 && d[3] == 0).then(|| [d[0], d[1], d[2]])
}

/// Заливка: у сплошного узора берём цвет узора, иначе фон.
fn shd(d: &[u8]) -> Option<[u8; 3]> {
    if u16_at(d, 8)? == 1 { cv(d) } else { cv(&d[4..]) }
}

fn shd80(d: &[u8]) -> Option<[u8; 3]> {
    let v = u16_at(d, 0)?;
    let i = if v >> 10 == 1 { v & 31 } else { (v >> 5) & 31 };
    (i != 0 && v != 0xFFFF).then(|| ICO.get(i as usize).copied()).flatten()
}

#[derive(Clone, Default)]
struct Style {
    base: u16,
    papx: Vec<u8>,
    chpx: Vec<u8>,
}

/// Знак 0x01 — картинка, 0x08 — плавающая фигура, 0x28 — символ из особого шрифта.
#[derive(Clone, Default)]
struct Spec {
    on: bool,
    pic: Option<u32>,
    ole: bool,
    sym: Option<char>,
}

/// Состояние абзаца, которого нет в общем виде.
#[derive(Clone, Default)]
struct Place {
    depth: u32,
    ttp: bool,
    cell: bool,
}

struct Lvl {
    level: Level,
    papx: Vec<u8>,
}

struct Doc {
    word: Vec<u8>,
    data: Vec<u8>,
    table: Vec<u8>,
    /// Куски текста: первый знак, смещение в файле, по байту ли на знак, добавочные команды.
    pieces: Vec<(u32, u32, usize, bool, Vec<u8>)>,
    chpx: Vec<(u32, u32, Vec<u8>)>,
    papx: Vec<(u32, u32, u16, Vec<u8>)>,
    styles: Vec<Style>,
    fonts: Vec<String>,
    font: usize,
    lists: HashMap<i32, Vec<Lvl>>,
    /// Плавающие фигуры: где стоят, номер, размер.
    shapes: Vec<(u32, i32, f32, f32)>,
    blips: Vec<Option<Vec<u8>>>,
    boxes: Vec<u32>,
    box_at: u32,
    out: Out,
    pics: HashMap<u32, Option<String>>,
}

/// Пара «смещение, длина» из заголовка файла.
fn part<'a>(word: &[u8], table: &'a [u8], i: usize) -> &'a [u8] {
    let get = || {
        let (at, n) = (u32_at(word, 0x9A + i * 8)? as usize, u32_at(word, 0x9E + i * 8)? as usize);
        table.get(at..at.checked_add(n)?.min(table.len()))
    };
    get().unwrap_or(&[])
}

/// Таблица «позиции, затем записи по `n` байт».
fn plc(b: &[u8], n: usize) -> Vec<(u32, u32, &[u8])> {
    let c = b.len().saturating_sub(4) / (4 + n);
    (0..c)
        .filter_map(|i| Some((u32_at(b, i * 4)?, u32_at(b, i * 4 + 4)?, b.get((c + 1) * 4 + i * n..(c + 1) * 4 + (i + 1) * n)?)))
        .collect()
}

/// Страницы по 512 байт со свойствами текста (`para` — абзацев).
fn fkp(word: &[u8], b: &[u8], para: bool) -> Vec<(u32, u32, Vec<u8>)> {
    let mut out = Vec::new();
    for (_, _, pn) in plc(b, 4) {
        let at = (u32_at(pn, 0).unwrap_or(0) as usize & 0x3F_FFFF) * 512;
        let Some(p) = word.get(at..at + 512) else { continue };
        let n = p[511] as usize;
        for i in 0..n {
            let (Some(a), Some(z)) = (u32_at(p, i * 4), u32_at(p, i * 4 + 4)) else { continue };
            let o = p.get((n + 1) * 4 + i * if para { 13 } else { 1 }).map_or(0, |o| *o as usize * 2);
            let mut d: &[u8] = &[];
            if o != 0 {
                let cb = p[o] as usize;
                let (from, len) = match (para, cb) {
                    (false, _) => (o + 1, cb),
                    (true, 0) => (o + 2, p.get(o + 1).map_or(0, |c| *c as usize * 2)),
                    (true, _) => (o + 1, cb * 2 - 1),
                };
                d = p.get(from..(from + len).min(511)).unwrap_or(&[]);
            }
            out.push((a, z, d.to_vec()));
        }
    }
    out.sort_by_key(|x| x.0);
    out
}

fn span_at<T>(v: &[T], fc: u32, key: impl Fn(&T) -> (u32, u32)) -> Option<&T> {
    let i = v.partition_point(|x| key(x).0 <= fc);
    v.get(i.checked_sub(1)?).filter(|x| key(x).1 > fc)
}

impl Doc {
    fn styles(b: &[u8]) -> (Vec<Style>, usize) {
        let n0 = u16_at(b, 0).unwrap_or(0) as usize;
        let count = u16_at(b, 2).unwrap_or(0);
        let base = u16_at(b, 4).unwrap_or(10) as usize;
        let font = u16_at(b, 14).unwrap_or(0) as usize;
        let mut at = 2 + n0;
        let mut out = Vec::new();
        for _ in 0..count {
            let Some(cb) = u16_at(b, at) else { break };
            let std = b.get(at + 2..at + 2 + cb as usize).unwrap_or(&[]);
            at += 2 + cb as usize;
            let read = || -> Option<Style> {
                let k = u16_at(std, 2)?;
                let n = u16_at(std, 4)? & 15;
                let mut p = base + 2 + u16_at(std, base)? as usize * 2 + 2;
                let mut upx = Vec::new();
                for _ in 0..n {
                    let len = u16_at(std, p)? as usize;
                    upx.push(std.get(p + 2..p + 2 + len)?.to_vec());
                    p += 2 + len + (len & 1);
                }
                let mut s = Style { base: k >> 4, ..Default::default() };
                let mut it = upx.into_iter();
                match k & 15 {
                    1 => {
                        s.papx = it.next().and_then(|p| p.get(2..).map(|x| x.to_vec())).unwrap_or_default();
                        s.chpx = it.next().unwrap_or_default();
                    }
                    2 => s.chpx = it.next().unwrap_or_default(),
                    _ => {}
                }
                Some(s)
            };
            out.push(read().unwrap_or(Style { base: 0xFFF, ..Default::default() }));
        }
        (out, font)
    }

    fn chain(&self, istd: u16) -> Vec<&Style> {
        let mut v = Vec::new();
        let mut i = istd;
        while let Some(s) = self.styles.get(i as usize) {
            v.push(s);
            if s.base == 0xFFF || v.len() > 12 {
                break;
            }
            i = s.base;
        }
        v.reverse();
        v
    }

    fn lists(word: &[u8], table: &[u8]) -> HashMap<i32, Vec<Lvl>> {
        let mut out = HashMap::new();
        let (at, len) = (u32_at(word, 0x9A + 73 * 8).unwrap_or(0) as usize, u32_at(word, 0x9E + 73 * 8).unwrap_or(0) as usize);
        let Some(b) = table.get(at..).filter(|_| len > 2) else { return out };
        let n = u16_at(b, 0).unwrap_or(0) as usize;
        let mut p = len;
        let mut by_id: HashMap<i32, usize> = HashMap::new();
        let mut all: Vec<Vec<(Level, Vec<u8>)>> = Vec::new();
        for i in 0..n {
            let Some(id) = i32_at(b, 2 + i * 28) else { break };
            let simple = b.get(2 + i * 28 + 26).is_some_and(|f| f & 1 == 1);
            let mut v = Vec::new();
            for _ in 0..if simple { 1 } else { 9 } {
                let Some((l, used)) = Self::level(&b[p.min(b.len())..]) else { break };
                p += used;
                v.push(l);
            }
            by_id.insert(id, all.len());
            all.push(v);
        }
        let lfo = part(word, table, 74);
        for i in 0..u32_at(lfo, 0).unwrap_or(0).min(4000) as usize {
            let Some(id) = i32_at(lfo, 4 + i * 16) else { break };
            if let Some(v) = by_id.get(&id).and_then(|k| all.get(*k)) {
                out.insert(i as i32 + 1, v.iter().map(|(l, p)| Lvl { level: l.clone(), papx: p.clone() }).collect());
            }
        }
        out
    }

    fn level(b: &[u8]) -> Option<((Level, Vec<u8>), usize)> {
        let start = i32_at(b, 0)?;
        let nfc = *b.get(4)?;
        let (cc, cp) = (*b.get(24)? as usize, *b.get(25)? as usize);
        let papx = b.get(28..28 + cp)?.to_vec();
        let t = 28 + cp + cc;
        let n = u16_at(b, t)? as usize;
        let text = (0..n)
            .filter_map(|i| u16_at(b, t + 2 + i * 2))
            .map(|c| if c < 9 { format!("%{}", c + 1) } else { char::from_u32(c as u32).unwrap_or('•').to_string() })
            .collect();
        let fmt = match nfc {
            1 => "upperRoman",
            2 => "lowerRoman",
            3 => "upperLetter",
            4 => "lowerLetter",
            22 => "decimalZero",
            23 => "bullet",
            255 => "none",
            58 => "russianLower",
            59 => "russianUpper",
            _ => "decimal",
        };
        Some(((Level { fmt, text, start }, papx), t + 2 + n * 2))
    }

    fn char_props(&self, b: &[u8], base: &Run, r: &mut Run, sp: &mut Spec) {
        let tog = |d: &[u8], base: bool| match d.first() {
            Some(0) | None => false,
            Some(0x80) => base,
            Some(0x81) => !base,
            _ => true,
        };
        for (op, d) in sprms(b) {
            match op {
                0x0835 => r.bold = tog(d, base.bold),
                0x0836 => r.italic = tog(d, base.italic),
                0x0837 | 0x2A53 => r.strike = tog(d, base.strike),
                0x083A | 0x083B => r.caps = tog(d, base.caps),
                0x083C => r.hidden = tog(d, base.hidden),
                0x2A3E => r.underline = d[0] != 0,
                0x2A42 => r.color = ICO.get(d[0] as usize).copied().filter(|_| d[0] != 0),
                0x6870 => r.color = cv(d),
                0x4A43 => r.size = u16_at(d, 0).unwrap_or(20) as f32 / 2.0,
                0x4A4F | 0x4A51 => {
                    if let Some(f) = u16_at(d, 0).and_then(|i| self.fonts.get(i as usize)) {
                        r.font = f.clone();
                    }
                }
                0x2A48 => r.rise = [0, 1, -1].get(d[0] as usize).copied().unwrap_or(0),
                0x2A0C => r.back = ICO.get(d[0] as usize).copied().filter(|_| d[0] != 0),
                0xCA71 => r.back = shd(d),
                0x4866 => r.back = shd80(d),
                0x0855 => sp.on = d[0] != 0,
                0x6A03 => (sp.pic, sp.on) = (u32_at(d, 0), true),
                0x080A => sp.ole = d[0] != 0,
                0x6A09 => sp.sym = u16_at(d, 2).and_then(|c| char::from_u32(c as u32)),
                _ => {}
            }
        }
    }

    fn style_run(&self, istd: u16, base: Run) -> Run {
        let mut r = base;
        for s in self.chain(istd) {
            let b = r.clone();
            self.char_props(&s.chpx, &b, &mut r, &mut Spec::default());
        }
        r
    }

    fn par_props(&self, b: &[u8], p: &mut Par, at: &mut Place) {
        for (op, d) in sprms(b) {
            let v = || u16_at(d, 0).unwrap_or(0) as i16 as i32;
            match op {
                0x2403 | 0x2461 => p.al = if d[0] > 3 { 3 } else { d[0] },
                0x840F | 0x845E => p.left = v(),
                0x840E | 0x845D => p.right = v(),
                0x8411 | 0x8460 => p.first = v(),
                0xA413 => p.before = v(),
                0xA414 => p.after = v(),
                0x245B if d[0] != 0 => p.before = 280,
                0x245C if d[0] != 0 => p.after = 280,
                0x6412 => {
                    let (v, mul) = (v(), u16_at(d, 2) == Some(1));
                    p.gap = match v {
                        0 => Gap::Single,
                        v if mul => Gap::Mul(v as f32 / 240.0),
                        v if v < 0 => Gap::Exact(-v),
                        v => Gap::AtLeast(v),
                    };
                }
                0x2407 => p.new_page = d[0] != 0,
                0x246D => p.contextual = d[0] != 0,
                0xC64D => p.shade = shd(d),
                0x442D => p.shade = shd80(d),
                0x260A => p.list = Some((p.list.map_or(0, |l| l.0), d[0].min(8))),
                0x460B => p.list = Some((v(), p.list.map_or(0, |l| l.1))),
                0x2416 => at.depth = at.depth.max((d[0] != 0) as u32),
                0x6649 => at.depth = u32_at(d, 0).unwrap_or(0).min(8),
                0x2417 | 0x244C => at.ttp = d[0] != 0,
                0x244B => at.cell = d[0] != 0,
                _ => {}
            }
        }
    }

    /// Большие наборы команд Word выносит в поток данных.
    fn huge(&self, b: &[u8]) -> Option<Vec<u8>> {
        let at = sprms(b).find(|s| matches!(s.0, 0x6645 | 0x6646)).and_then(|s| u32_at(s.1, 0))? as usize;
        let n = u16_at(&self.data, at)? as usize;
        Some(self.data.get(at + 2..at + 2 + n)?.to_vec())
    }

    fn paragraph(&self, istd: u16, own: &[u8]) -> (Par, Place) {
        let chain = self.chain(istd);
        let run = |lists: Option<&[u8]>, over: bool| {
            let mut p = Par { style: istd.to_string(), ..Default::default() };
            let mut at = Place::default();
            if let Some(l) = lists.filter(|_| !over) {
                self.par_props(l, &mut p, &mut at);
            }
            for s in &chain {
                self.par_props(&s.papx, &mut p, &mut at);
            }
            if let Some(l) = lists.filter(|_| over) {
                self.par_props(l, &mut p, &mut at);
            }
            self.par_props(own, &mut p, &mut at);
            (p, at)
        };
        let (mut p, at) = run(None, false);
        let Some((id, lvl)) = p.list.filter(|l| l.0 > 0) else {
            p.list = None;
            return (p, at);
        };
        let Some(l) = self.lists.get(&id).and_then(|v| v.get(lvl as usize)) else {
            p.list = None;
            return (p, at);
        };
        // Отступы уровня списка слабее стиля, если список задан самим стилем.
        let direct = sprms(own).any(|s| s.0 == 0x460B);
        run(Some(&l.papx), direct)
    }

    /// Знак по позиции: сам знак, его место в файле и команды куска.
    fn piece(&self, cp: u32) -> Option<&(u32, u32, usize, bool, Vec<u8>)> {
        span_at(&self.pieces, cp, |p| (p.0, p.1))
    }

    fn picture(&mut self, at: u32) -> Option<String> {
        let b = self.data.get(at as usize..)?;
        let n = u32_at(b, 0)? as usize;
        let head = u16_at(b, 4)? as usize;
        let b = b.get(..n)?;
        let mm = u16_at(b, 6)?;
        let (w, h) = (u16_at(b, 28)? as f32 / 20.0, u16_at(b, 30)? as f32 / 20.0);
        let (kx, ky) = (u16_at(b, 32)? as f32 / 1000.0, u16_at(b, 34)? as f32 / 1000.0);
        let mut from = head;
        if mm == 0x66 {
            from += 1 + *b.get(head)? as usize;
        }
        let img = art::recs(b.get(from..)?).filter(|r| r.kind != 0xF004).find_map(|r| art::stored(&r, &[]));
        let one = |k: f32| if k > 0.0 { k } else { 1.0 };
        // Векторные картинки не рисуем, но место под них оставляем.
        let id = self.out.picture(img.unwrap_or_default());
        Some(pic_run(&id, w * one(kx), h * one(ky)))
    }

    /// Плавающая фигура: картинка или надпись.
    fn shape(&mut self, cp: u32, extra: &mut String, depth: u8) -> Option<String> {
        let (_, id, w, h) = *self.shapes.iter().find(|s| s.0 == cp)?;
        let dgg = part(&self.word, &self.table, 50).to_vec();
        let mut sps = Vec::new();
        // После общего раздела перед каждым рисунком стоит лишний байт.
        let first = 8 + u32_at(&dgg, 4)? as usize;
        let mut at = first + 1;
        while let Some(r) = dgg.get(at..).and_then(|b| art::recs(b).next()) {
            r.all(0xF004, 8, &mut sps);
            at += 9 + r.data.len();
        }
        let sp = sps.iter().find(|s| s.find(0xF00A).and_then(|f| i32_at(f.data, 0)) == Some(id))?;
        if let Some(t) = art::prop(sp, 0x80).filter(|_| depth == 0) {
            let i = (t as u32 >> 16) as usize;
            if let (Some(a), Some(z)) = (self.boxes.get(i.wrapping_sub(1)).copied(), self.boxes.get(i).copied()) {
                let b = self.story(self.box_at + a, self.box_at + z, &[], 1);
                *extra += &format!("<r><pict><txbxContent>{b}</txbxContent></pict></r>");
            }
        }
        let i = art::prop(sp, 0x104)? as usize;
        let img = self.blips.get(i.checked_sub(1)?)?.clone();
        let id = self.out.picture(img.unwrap_or_default());
        Some(pic_run(&id, w, h))
    }

    /// Строка таблицы по командам её последнего знака.
    fn row(&self, own: &[u8], cells: Vec<String>) -> Row {
        let mut r = Row { cells: cells.into_iter().map(|body| Cell { body, ..Default::default() }).collect(), ..Default::default() };
        let mut wide: Vec<bool> = Vec::new();
        for (op, d) in sprms(own) {
            match op {
                0x9407 => r.height = u16_at(d, 0).unwrap_or(0) as i16 as i32,
                0xD608 => {
                    let n = d.first().map_or(0, |n| *n as usize);
                    r.edges = (0..=n).filter_map(|i| u16_at(d, 1 + i * 2)).map(|v| v as i16 as i32).collect();
                    wide = vec![false; n];
                    for (i, w) in wide.iter_mut().enumerate() {
                        let Some(tc) = d.get(1 + (n + 1) * 2 + i * 20..1 + (n + 1) * 2 + (i + 1) * 20) else { break };
                        let g = u16_at(tc, 0).unwrap_or(0);
                        *w = g & 3 == 1;
                        if let Some(c) = r.cells.get_mut(i) {
                            (c.merged, c.restart) = ((g >> 5) & 3 == 1, (g >> 5) & 3 == 3);
                            c.center = (g >> 7) & 3 == 1;
                        }
                        r.borders |= (0..4).any(|k| !matches!(tc[4 + k * 4 + 1], 0 | 0xFF));
                    }
                }
                // Границы таблицы: старый вид по 4 байта, новый по 8.
                0xD605 => r.borders |= d.chunks_exact(4).any(|b| !matches!(b[1], 0 | 0xFF)),
                0xD613 => r.borders |= d.chunks_exact(8).any(|b| !matches!(b[5], 0 | 0xFF)),
                0xD612 | 0xD616 | 0xD60C => {
                    let from = [(0xD612, 0), (0xD616, 22), (0xD60C, 44)].iter().find(|x| x.0 == op).map_or(0, |x| x.1);
                    for (i, s) in d.chunks_exact(10).enumerate() {
                        if let Some(c) = r.cells.get_mut(from + i) {
                            c.shade = shd(s);
                        }
                    }
                }
                0xD609 => {
                    for (i, s) in d.chunks_exact(2).enumerate() {
                        if let Some(c) = r.cells.get_mut(i) {
                            c.shade = shd80(s);
                        }
                    }
                }
                0xD62B if d.len() >= 2 => {
                    if let Some(c) = r.cells.get_mut(d[0] as usize) {
                        (c.merged, c.restart) = (d[1] == 1, d[1] == 3);
                    }
                }
                0xD62C if d.len() >= 3 => {
                    for i in d[0]..d[1] {
                        if let Some(c) = r.cells.get_mut(i as usize) {
                            c.center = d[2] == 1;
                        }
                    }
                }
                _ => {}
            }
        }
        r.edges.truncate(r.cells.len() + 1);
        // Ячейки, слитые по горизонтали, — это одна широкая.
        for i in (1..wide.len().min(r.cells.len())).rev() {
            if wide[i] {
                r.cells.remove(i);
                r.edges.remove(i);
            }
        }
        r
    }

    /// Часть документа от знака `from` до `to`. Разделы — где кончаются и их описание.
    fn story(&mut self, from: u32, to: u32, sects: &[(u32, String)], depth: u8) -> String {
        struct Open {
            rows: Vec<Row>,
            cells: Vec<String>,
            cell: String,
        }
        let mut levels: Vec<Open> = Vec::new();
        let mut body = String::new();
        fn close(levels: &mut Vec<Open>, body: &mut String, to: usize) {
            while levels.len() > to {
                let Some(mut l) = levels.pop() else { return };
                if !l.cells.is_empty() || !l.cell.is_empty() {
                    let rest = l.cells.concat() + &l.cell;
                    l.cells.clear();
                    let x = if l.rows.is_empty() { rest } else { table(&l.rows, !levels.is_empty()) + &rest };
                    put(levels, body, &x);
                } else {
                    let x = table(&l.rows, !levels.is_empty());
                    put(levels, body, &x);
                }
            }
        }
        fn put(levels: &mut [Open], body: &mut String, x: &str) {
            match levels.last_mut() {
                Some(l) => l.cell += x,
                None => *body += x,
            }
        }
        let mut cp = from;
        let mut runs = String::new();
        let mut extra = String::new();
        let mut buf = String::new();
        // Кэш оформления: у соседних знаков оно почти всегда одно.
        let mut now: Option<(u32, u32, u16, Run, Spec)> = None;
        let mut cur: Option<(u32, u32, u16, Vec<u8>, Par, Place, Run)> = None;
        while cp < to {
            let Some(p) = self.piece(cp) else { break };
            let (p0, off, byte) = (p.0, p.2, p.3);
            let fc = (off + (cp - p0) as usize * if byte { 1 } else { 2 }) as u32;
            let c = if byte {
                self.word.get(fc as usize).map(|b| cp1252(*b) as u32)
            } else {
                u16_at(&self.word, fc as usize).map(|u| u as u32)
            };
            let Some(mut c) = c else { break };
            let mut step = 1;
            // Составные знаки (эмодзи) занимают две позиции.
            if (0xD800..0xDC00).contains(&c)
                && let Some(lo) = u16_at(&self.word, fc as usize + 2).filter(|l| (0xDC00..0xE000).contains(l))
            {
                c = 0x10000 + ((c - 0xD800) << 10) + (lo as u32 - 0xDC00);
                step = 2;
            }
            if cur.as_ref().is_none_or(|x| fc < x.0 || fc >= x.1) {
                let (a, z, istd, own) = match span_at(&self.papx, fc, |x| (x.0, x.1)) {
                    Some(x) => (x.0, x.1, x.2, x.3.clone()),
                    None => (fc, fc + 1, 0, Vec::new()),
                };
                let own = self.huge(&own).unwrap_or(own);
                let (par, at) = self.paragraph(istd, &own);
                let base =
                    Run { font: self.fonts.get(self.font).cloned().unwrap_or_else(|| "Times New Roman".into()), ..Default::default() };
                let run = self.style_run(istd, base);
                cur = Some((a, z, istd, own, par, at, run));
                now = None;
            }
            let Some((.., istd, own, par, at, base)) = &cur else { break };
            if now.as_ref().is_none_or(|n| fc < n.0 || fc >= n.1 || n.2 != *istd) {
                let hit = span_at(&self.chpx, fc, |x| (x.0, x.1));
                let (a, z, b) = hit.map_or((fc, fc + 1, &[][..]), |x| (x.0, x.1, &x.2[..]));
                let mut r = base.clone();
                if let Some(s) = sprms(b).filter(|s| s.0 == 0x4A30).last().and_then(|s| u16_at(s.1, 0)) {
                    r = self.style_run(s, r);
                }
                let style = r.clone();
                let mut sp = Spec::default();
                self.char_props(b, &style, &mut r, &mut sp);
                let extra = self.piece(cp).map(|p| p.4.clone()).unwrap_or_default();
                self.char_props(&extra, &style, &mut r, &mut sp);
                if let Some(n) = now.as_ref().filter(|n| n.3 != r && !buf.is_empty()) {
                    runs += &text_run(&n.3, &buf);
                    buf.clear();
                }
                now = Some((a, z, *istd, r, sp));
            }
            let Some((.., run, sp)) = now.clone() else { break };
            let (own, par, at) = (own.clone(), par.clone(), at.clone());
            let flush = |runs: &mut String, buf: &mut String| {
                if !buf.is_empty() {
                    *runs += &text_run(&run, buf);
                    buf.clear();
                }
            };
            let end = match c {
                0x0D | 0x07 => true,
                // Разрыв страницы или конец раздела.
                0x0C => {
                    if let Some(s) = sects.iter().find(|s| s.0 == cp + 1) {
                        flush(&mut runs, &mut buf);
                        close(&mut levels, &mut body, 0);
                        body += &format!("<p>{}{runs}{extra}</p>", par.xml(&s.1));
                        runs.clear();
                        extra.clear();
                    } else {
                        buf.push('\u{C}');
                    }
                    false
                }
                0x01 if sp.on => {
                    flush(&mut runs, &mut buf);
                    if let Some(at) = sp.pic.filter(|_| !sp.ole) {
                        let x = match self.pics.get(&at) {
                            Some(x) => x.clone(),
                            None => {
                                let x = self.picture(at);
                                self.pics.insert(at, x.clone());
                                x
                            }
                        };
                        runs += &x.unwrap_or_default();
                    }
                    false
                }
                0x08 if sp.on => {
                    flush(&mut runs, &mut buf);
                    if let Some(x) = self.shape(cp - if depth == 0 { from } else { 0 }, &mut extra, depth) {
                        runs += &x;
                    }
                    false
                }
                0x28 if sp.sym.is_some() => {
                    buf.push(super::docx::bullet(sp.sym.unwrap_or('•')));
                    false
                }
                0x13..=0x15 => {
                    flush(&mut runs, &mut buf);
                    runs += [
                        "<r><fldChar fldCharType=\"begin\"/></r>",
                        "<r><fldChar fldCharType=\"separate\"/></r>",
                        "<r><fldChar fldCharType=\"end\"/></r>",
                    ][c as usize - 0x13];
                    if c == 0x13 {
                        // Команда поля: из неё нужны только номера страниц.
                        let mut code = String::new();
                        let mut k = cp + 1;
                        while let Some(p) = self.piece(k).filter(|_| k < to && code.len() < 60) {
                            let i = p.2 + (k - p.0) as usize * if p.3 { 1 } else { 2 };
                            let u = if p.3 { self.word.get(i).map(|b| *b as u16) } else { u16_at(&self.word, i) };
                            match u {
                                Some(u) if u >= 0x20 => code.push(char::from_u32(u as u32).unwrap_or(' ')),
                                _ => break,
                            }
                            k += 1;
                        }
                        runs += &format!("<r>{}<instrText>{}</instrText></r>", run.xml(), esc(&code));
                    }
                    false
                }
                0x1E => {
                    buf.push('\u{2011}');
                    false
                }
                0x02 | 0x05 | 0x1F | 0 => false,
                0x03 | 0x04 if sp.on => false,
                c => {
                    buf.extend(char::from_u32(c));
                    false
                }
            };
            cp += step;
            if !end {
                continue;
            }
            flush(&mut runs, &mut buf);
            let deep = if c == 0x07 { at.depth.max(1) } else { at.depth } as usize;
            close(&mut levels, &mut body, deep);
            while levels.len() < deep {
                levels.push(Open { rows: Vec::new(), cells: Vec::new(), cell: String::new() });
            }
            if at.ttp && deep > 0 {
                let cells = levels.last_mut().map(|l| std::mem::take(&mut l.cells)).unwrap_or_default();
                let r = self.row(&own, cells);
                if let Some(l) = levels.last_mut().filter(|_| !r.cells.is_empty()) {
                    l.rows.push(r);
                    l.cell.clear();
                }
                runs.clear();
                extra.clear();
                continue;
            }
            // Оформление знака абзаца: им Word рисует номер списка и пустую строку.
            let mark = run.xml();
            put(&mut levels, &mut body, &format!("<p>{}{runs}{extra}</p>", par.xml(&mark)));
            runs.clear();
            extra.clear();
            if (c == 0x07 || at.cell)
                && let Some(l) = levels.last_mut()
            {
                let x = std::mem::take(&mut l.cell);
                l.cells.push(x);
            }
        }
        if !buf.is_empty()
            && let Some(n) = &now
        {
            runs += &text_run(&n.3, &buf);
        }
        close(&mut levels, &mut body, 0);
        if !runs.is_empty() {
            body += &format!("<p>{runs}{extra}</p>");
        }
        body
    }
}

pub fn convert(c: &mut Cfb) -> Option<Pkg> {
    let word = stream(c, "WordDocument")?;
    let flags = u16_at(&word, 10)?;
    // Зашифрованный файл или формат старше Word 97.
    if u16_at(&word, 0)? != 0xA5EC || flags & 0x100 != 0 || u16_at(&word, 2)? < 0xC1 {
        return None;
    }
    let table = stream(c, if flags & 0x200 != 0 { "1Table" } else { "0Table" })?;
    let data = stream(c, "Data").unwrap_or_default();

    // Куски текста.
    let clx = part(&word, &table, 33);
    let (mut at, mut prcs) = (0, Vec::new());
    while clx.get(at) == Some(&1) {
        let n = u16_at(clx, at + 1)? as usize;
        prcs.push(clx.get(at + 3..at + 3 + n)?.to_vec());
        at += 3 + n;
    }
    let pcd = clx.get(at + 5..)?;
    let pieces = plc(&pcd[..(u32_at(clx, at + 1)? as usize).min(pcd.len())], 8)
        .into_iter()
        .filter_map(|(a, z, d)| {
            let (fc, prm) = (u32_at(d, 2)?, u16_at(d, 6)?);
            let byte = fc & 0x4000_0000 != 0;
            let off = (fc & 0x3FFF_FFFF) as usize;
            let own = if prm & 1 == 1 { prcs.get(prm as usize >> 1).cloned().unwrap_or_default() } else { Vec::new() };
            Some((a, z, if byte { off / 2 } else { off }, byte, own))
        })
        .collect();

    let ffn = part(&word, &table, 15);
    let (mut fonts, mut at) = (Vec::new(), 4);
    while let Some(n) = ffn.get(at) {
        let f = ffn.get(at + 1..at + 1 + *n as usize).unwrap_or(&[]);
        let name: Vec<u16> =
            f.get(39..).unwrap_or(&[]).chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
        fonts.push(String::from_utf16_lossy(&name));
        at += 1 + *n as usize;
    }
    let (styles, font) = Doc::styles(part(&word, &table, 1));
    let ccp: Vec<u32> =
        [0x4C, 0x50, 0x54, 0x58, 0x5C, 0x60, 0x64, 0x68].iter().map(|i| u32_at(&word, *i).unwrap_or(0) & 0x7FFF_FFFF).collect();

    // Картинки, на которые ссылаются плавающие фигуры.
    let dgg = part(&word, &table, 50);
    let blips = art::recs(dgg)
        .next()
        .and_then(|d| d.find(0xF001))
        .map(|s| art::recs(s.data).map(|r| art::stored(&r, &word)).collect())
        .unwrap_or_default();
    let shapes = plc(part(&word, &table, 40), 26)
        .into_iter()
        .filter_map(|(cp, _, d)| {
            let v = |i| i32_at(d, i).map(|v| v as f32 / 20.0);
            Some((cp, i32_at(d, 0)?, v(12)? - v(4)?, v(16)? - v(8)?))
        })
        .collect();
    let boxes: Vec<u32> = {
        let v = plc(part(&word, &table, 56), 22);
        v.iter().map(|x| x.0).chain(v.last().map(|x| x.1)).collect()
    };
    let papx = fkp(&word, part(&word, &table, 13), true)
        .into_iter()
        .map(|(a, z, d)| (a, z, u16_at(&d, 0).unwrap_or(0), d.get(2..).unwrap_or(&[]).to_vec()))
        .collect();
    let chpx = fkp(&word, part(&word, &table, 12), false);
    let mut d = Doc {
        pieces,
        chpx,
        papx,
        styles,
        fonts,
        font,
        lists: Doc::lists(&word, &table),
        shapes,
        blips,
        boxes,
        box_at: ccp[..6].iter().fold(0, |a, b| a.saturating_add(*b)),
        out: Out::default(),
        pics: HashMap::new(),
        word,
        data,
        table,
    };
    for (id, v) in &d.lists {
        d.out.lists.push((*id, v.iter().map(|l| l.level.clone()).collect()));
    }

    // Разделы и колонтитулы.
    let heads: Vec<u32> = part(&d.word, &d.table, 11).chunks_exact(4).filter_map(|c| u32_at(c, 0)).collect();
    let hdr_at = ccp[0].saturating_add(ccp[1]);
    let mut sects = Vec::new();
    let sed: Vec<(u32, usize)> = plc(part(&d.word, &d.table, 6), 12).iter().map(|s| (s.1, u32_at(s.2, 2).unwrap_or(!0) as usize)).collect();
    for (i, (end, at)) in sed.iter().enumerate() {
        let mut s =
            Sheet { w: 12240, h: 15840, left: 1800, right: 1800, top: 1440, bottom: 1440, head: 720, foot: 720, ..Default::default() };
        let b = u16_at(&d.word, *at).and_then(|n| d.word.get(at + 2..at + 2 + n as usize)).unwrap_or(&[]).to_vec();
        for (op, x) in sprms(&b) {
            let v = || u16_at(x, 0).unwrap_or(0) as i16 as i32;
            match op {
                0xB01F => s.w = v(),
                0xB020 => s.h = v(),
                0xB021 => s.left = v(),
                0xB022 => s.right = v(),
                0x9023 => s.top = v(),
                0x9024 => s.bottom = v(),
                0xB017 => s.head = v(),
                0xB018 => s.foot = v(),
                0x3009 => s.continuous = x[0] == 0,
                0x300A => s.title = x[0] != 0,
                _ => {}
            }
        }
        let mut refs = String::new();
        // Шесть служебных частей, затем по шесть на раздел: чётные, обычные и для первой страницы.
        for (k, up, first) in [(1, true, false), (3, false, false), (4, true, true), (5, false, true)] {
            let n = 6 + i * 6 + k;
            if let (Some(a), Some(z)) = (heads.get(n), heads.get(n + 1))
                && z > a
            {
                let b = d.story(hdr_at.saturating_add(*a), hdr_at.saturating_add(*z - 1), &[], 1);
                refs += &d.out.story(up, first, &b);
            }
        }
        sects.push((*end, d.out.sect(&s, &refs)));
    }
    let last = sects.pop().map(|s| s.1).unwrap_or_else(|| d.out.sect(&legacy::Sheet::default(), ""));
    let body = d.story(0, ccp[0], &sects, 0);
    d.out.body = body + &last;
    Some(d.out.finish())
}
