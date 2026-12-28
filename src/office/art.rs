//! Рисунки двоичных документов Office (OfficeArt): записи, картинки, свойства фигур.

use super::doc::{i32_at, u16_at, u32_at};

#[derive(Debug, Clone, Copy)]
pub struct Rec<'a> {
    pub ver: u16,
    pub inst: u16,
    pub kind: u16,
    pub data: &'a [u8],
}

/// Записи, идущие подряд. Обрезанная последняя запись берётся сколько есть.
pub fn recs(b: &[u8]) -> impl Iterator<Item = Rec<'_>> {
    let mut at = 0usize;
    std::iter::from_fn(move || {
        let h = u16_at(b, at)?;
        let kind = u16_at(b, at + 2)?;
        let len = u32_at(b, at + 4)? as usize;
        let from = at + 8;
        let to = from.saturating_add(len).min(b.len());
        at = to;
        Some(Rec { ver: h & 15, inst: h >> 4, kind, data: b.get(from..to)? })
    })
}

impl<'a> Rec<'a> {
    pub fn find(&self, kind: u16) -> Option<Rec<'a>> {
        recs(self.data).find(|r| r.kind == kind)
    }

    /// Все вложенные записи этого вида на любой глубине.
    pub fn all(&self, kind: u16, depth: u8, out: &mut Vec<Rec<'a>>) {
        for r in recs(self.data) {
            if r.kind == kind {
                out.push(r);
            } else if r.ver == 15 && depth > 0 {
                r.all(kind, depth - 1, out);
            }
        }
    }
}

/// Картинка из записи BLIP: PNG, JPEG или BMP. Векторные EMF и WMF не поддерживаются.
pub fn blip(r: &Rec) -> Option<Vec<u8>> {
    let two = r.inst & 1 == 1;
    let skip = if two { 33 } else { 17 };
    match r.kind {
        0xF01D | 0xF02A | 0xF01E => Some(r.data.get(skip..)?.to_vec()),
        0xF01F => {
            // DIB — это BMP без заголовка файла.
            let d = r.data.get(skip..)?;
            let head = u32_at(d, 0)?;
            let bits = u16_at(d, 14)? as u32;
            let used = u32_at(d, 32).unwrap_or(0);
            let colors = if bits <= 8 { if used == 0 { 1u32.checked_shl(bits)? } else { used.min(256) } } else { 0 };
            let mut o = b"BM".to_vec();
            o.extend((d.len() as u32 + 14).to_le_bytes());
            o.extend([0; 4]);
            o.extend((14 + head + colors * 4).to_le_bytes());
            o.extend(d);
            Some(o)
        }
        _ => None,
    }
}

/// Картинка из записи хранилища: сама запись внутри или по смещению в другом потоке.
pub fn stored(r: &Rec, delay: &[u8]) -> Option<Vec<u8>> {
    if r.kind != 0xF007 {
        return blip(r);
    }
    let name = *r.data.get(33)? as usize;
    if let Some(b) = r.data.get(36 + name..).and_then(|d| recs(d).next())
        && b.kind >= 0xF018
    {
        return blip(&b);
    }
    let at = u32_at(r.data, 28)? as usize;
    blip(&recs(delay.get(at..)?).next()?)
}

/// Свойство фигуры по номеру.
pub fn prop(sp: &Rec, id: u16) -> Option<i32> {
    recs(sp.data).filter(|r| matches!(r.kind, 0xF00B | 0xF121 | 0xF122)).find_map(|o| {
        (0..o.inst as usize).find_map(|i| {
            let p = u16_at(o.data, i * 6)?;
            (p & 0x3FFF == id).then(|| i32_at(o.data, i * 6 + 2)).flatten()
        })
    })
}
