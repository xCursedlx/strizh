//! XLSX: листы таблицей — значения, форматы чисел и дат, заливка, объединённые ячейки.

use std::collections::HashMap;

use super::draw::{Al, Canvas, Line, Rgb, Span, Text};
use super::pkg::*;

const ROWS: usize = 60;
const MAX_ROWS: usize = 3000;
const MAX_COLS: usize = 26;
const HEAD: f32 = 16.0;
const GUTTER: f32 = 34.0;

#[derive(Clone, Default)]
struct Xf {
    format: String,
    bold: bool,
    italic: bool,
    color: Option<Rgb>,
    size: f32,
    fill: Option<Rgb>,
    al: Option<Al>,
    wrap: bool,
}

#[derive(Default)]
struct Sheet {
    /// (строка, столбец) → текст, число ли, стиль.
    cells: HashMap<(usize, usize), (String, bool, usize)>,
    widths: HashMap<usize, f32>,
    heights: HashMap<usize, f32>,
    merges: Vec<[usize; 4]>,
    rows: usize,
    cols: usize,
    /// Ширина столбцов, для которых своей не задано.
    width: Option<f32>,
}

/// «BC12» → (строка 11, столбец 54).
fn cell_ref(s: &str) -> Option<(usize, usize)> {
    let n = s.find(|c: char| c.is_ascii_digit())?;
    let mut col = 0usize;
    for c in s[..n].chars().filter(|c| *c != '$') {
        col = col.checked_mul(26)? + (c.to_ascii_uppercase() as usize).checked_sub(64)?;
    }
    Some((s[n..].trim_start_matches('$').parse::<usize>().ok()?.checked_sub(1)?, col.checked_sub(1)?))
}

fn col_name(mut c: usize) -> String {
    let mut s = String::new();
    loop {
        s.insert(0, (b'A' + (c % 26) as u8) as char);
        if c < 26 {
            return s;
        }
        c = c / 26 - 1;
    }
}

fn builtin(id: u32) -> &'static str {
    match id {
        1 => "0",
        2 => "0.00",
        3 => "#,##0",
        4 => "#,##0.00",
        9 => "0%",
        10 => "0.00%",
        14 => "dd.mm.yyyy",
        15..=17 => "d-mmm-yy",
        18..=21 => "h:mm",
        22 => "dd.mm.yyyy h:mm",
        37..=40 => "#,##0.00",
        45..=47 => "h:mm",
        _ => "",
    }
}

/// Число так, как его показал бы Excel (основные форматы).
pub(super) fn format_number(v: f64, code: &str) -> String {
    let code = code.split(';').next().unwrap_or("");
    let mut plain = String::new();
    let (mut quoted, mut bracket) = (false, false);
    let mut prefix = String::new();
    let mut suffix = String::new();
    let mut it = code.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '"' => quoted = !quoted,
            _ if quoted => {
                if plain.contains(['0', '#']) {
                    suffix.push(c)
                } else {
                    prefix.push(c)
                }
            }
            '[' => {
                bracket = true;
                // [$₽-419] — знак валюты.
                if it.peek() == Some(&'$') {
                    it.next();
                    let s: String = std::iter::from_fn(|| it.next_if(|c| *c != ']' && *c != '-')).collect();
                    if plain.contains(['0', '#']) { suffix += &s } else { prefix += &s }
                }
            }
            ']' => bracket = false,
            _ if bracket => {}
            '\\' | '_' | '*' => {
                if let Some(n) = it.next()
                    && c == '\\'
                {
                    if plain.contains(['0', '#']) { suffix.push(n) } else { prefix.push(n) }
                }
            }
            '₽' | '$' | '€' | ' ' => {
                if plain.contains(['0', '#']) {
                    suffix.push(c)
                } else {
                    prefix.push(c)
                }
            }
            c => plain.push(c),
        }
    }
    let low = plain.to_lowercase();
    if low.contains(['y', 'd', 'h', 's', 'г', 'д', 'ч']) && !low.contains("general") {
        return date(v, &low);
    }
    if low.is_empty() || low.contains("general") || low == "@" {
        return general(v);
    }
    let pct = low.contains('%');
    let v = if pct { v * 100.0 } else { v };
    let frac = low.split('.').nth(1).map_or(0, |f| f.chars().filter(|c| matches!(c, '0' | '#' | '?')).count()).min(12);
    let mut s = format!("{:.*}", frac, v.abs());
    if low.contains(',') {
        let (a, b) = s.split_once('.').map_or((s.clone(), None), |(a, b)| (a.to_string(), Some(b.to_string())));
        let mut g = String::new();
        for (i, c) in a.chars().enumerate() {
            if i > 0 && (a.len() - i).is_multiple_of(3) {
                g.push('\u{a0}');
            }
            g.push(c);
        }
        s = b.map_or(g.clone(), |b| format!("{g}.{b}"));
    }
    let sign = if v < 0.0 && s.contains(|c: char| ('1'..='9').contains(&c)) { "-" } else { "" };
    format!("{sign}{prefix}{}{suffix}{}", s.replace('.', ","), if pct { "%" } else { "" })
}

fn general(v: f64) -> String {
    if v == v.trunc() && v.abs() < 1e15 {
        return format!("{v:.0}");
    }
    let s = format!("{v:.9}");
    s.trim_end_matches('0').trim_end_matches('.').replace('.', ",")
}

fn date(v: f64, code: &str) -> String {
    let day =
        chrono::NaiveDate::from_ymd_opt(1899, 12, 30).and_then(|d| d.checked_add_signed(chrono::Duration::try_days(v.floor() as i64)?));
    let Some(d) = day.filter(|_| (0.0..2_958_466.0).contains(&v)) else { return general(v) };
    let secs = (v.fract() * 86_400.0).round() as u32;
    let time = format!("{}:{:02}", secs / 3600, secs / 60 % 60);
    let has_date = code.contains(['y', 'd', 'г', 'д']);
    let has_time = code.contains(['h', 'ч']) || !has_date;
    let ds = if code.contains(['d', 'д']) { d.format("%d.%m.%Y").to_string() } else { d.format("%m.%Y").to_string() };
    match (has_date, has_time) {
        (true, true) => format!("{ds} {time}"),
        (true, false) => ds,
        _ => time,
    }
}

/// Цвета темы в том порядке, в каком на них ссылаются ячейки: светлый и тёмный переставлены.
fn theme_colors(x: &str) -> Option<Vec<Rgb>> {
    let d = roxmltree::Document::parse(x).ok()?;
    let s = find(d.root_element(), "clrScheme")?;
    ["lt1", "dk1", "lt2", "dk2", "accent1", "accent2", "accent3", "accent4", "accent5", "accent6", "hlink", "folHlink"]
        .iter()
        .map(|k| {
            let c = kid(s, k)?.children().find(|c| c.is_element())?;
            at(c, "lastClr").or(at(c, "val")).and_then(hex)
        })
        .collect()
}

fn styles(x: &str, theme: &[Rgb]) -> Option<Vec<Xf>> {
    let d = roxmltree::Document::parse(x).ok()?;
    let r = d.root_element();
    let color = |n: Node| {
        let own = at(n, "rgb").and_then(hex);
        let c = own.or_else(|| theme.get(at(n, "theme")?.parse::<usize>().ok()?).copied())?;
        // Оттенок: больше нуля — светлее, меньше — темнее.
        let t = num(n, "tint").unwrap_or(0.0).clamp(-1.0, 1.0);
        Some(super::pptx::lum(c, |l| if t < 0.0 { l * (1.0 + t) } else { l + (1.0 - l) * t }))
    };
    let formats: HashMap<u32, String> = kid(r, "numFmts")
        .map(|f| kids(f, "numFmt").filter_map(|n| Some((at(n, "numFmtId")?.parse().ok()?, at(n, "formatCode")?.to_string()))).collect())
        .unwrap_or_default();
    let fonts: Vec<Node> = kid(r, "fonts").map(|f| kids(f, "font").collect()).unwrap_or_default();
    let fills: Vec<Option<Rgb>> = kid(r, "fills")
        .map(|f| {
            kids(f, "fill")
                .map(|f| {
                    let p = kid(f, "patternFill").filter(|p| at(*p, "patternType") == Some("solid"))?;
                    let c = kid(p, "fgColor")?;
                    color(c)
                })
                .collect()
        })
        .unwrap_or_default();
    let n = |x: Node, k: &str| at(x, k).and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
    let xf = |x: Node| {
        let f = fonts.get(n(x, "fontId"));
        let id = n(x, "numFmtId") as u32;
        let al = kid(x, "alignment");
        Xf {
            format: formats.get(&id).cloned().unwrap_or_else(|| builtin(id).to_string()),
            bold: f.is_some_and(|f| flag(*f, "b") == Some(true)),
            italic: f.is_some_and(|f| flag(*f, "i") == Some(true)),
            color: f.and_then(|f| kid(*f, "color")).and_then(color),
            size: f.and_then(|f| kid(*f, "sz")).and_then(|s| num(s, "val")).unwrap_or(11.0).clamp(4.0, 72.0),
            fill: fills.get(n(x, "fillId")).copied().flatten(),
            al: al.and_then(|a| at(a, "horizontal")).and_then(|h| match h {
                "center" | "centerContinuous" => Some(Al::Center),
                "right" => Some(Al::Right),
                "left" => Some(Al::Left),
                _ => None,
            }),
            wrap: al.and_then(|a| at(a, "wrapText")) == Some("1"),
        }
    };
    Some(kid(r, "cellXfs").map(|c| kids(c, "xf").map(xf).collect()).unwrap_or_default())
}

fn all_text(n: Node) -> String {
    // Фонетические подсказки (rPh) — не часть текста.
    n.descendants().filter(|t| is(*t, "t") && !t.ancestors().any(|a| is(a, "rPh"))).filter_map(|t| t.text()).collect()
}

fn sheet(x: &str, strings: &[String], xfs: &[Xf]) -> Option<Sheet> {
    let d = roxmltree::Document::parse(x).ok()?;
    let r = d.root_element();
    let width = kid(r, "sheetFormatPr").and_then(|f| num(f, "defaultColWidth")).map(|w| (w * 5.25 + 3.75).clamp(8.0, 600.0));
    let mut s = Sheet { width, ..Default::default() };
    for c in kid(r, "cols").into_iter().flat_map(|c| kids(c, "col")) {
        let hidden = at(c, "hidden") == Some("1");
        let (a, b) = (num(c, "min").unwrap_or(1.0) as usize, num(c, "max").unwrap_or(1.0) as usize);
        for i in a..=b.min(MAX_COLS + 1) {
            s.widths.insert(i.wrapping_sub(1), if hidden { 0.0 } else { num(c, "width").unwrap_or(8.43) * 5.25 + 3.75 });
        }
    }
    let mut next = 0;
    for row in kid(r, "sheetData").into_iter().flat_map(|c| kids(c, "row")) {
        let ri = at(row, "r").and_then(|v| v.parse::<usize>().ok()).map_or(next, |v| v.saturating_sub(1));
        next = ri + 1;
        if ri >= MAX_ROWS {
            break;
        }
        if at(row, "hidden") == Some("1") {
            s.heights.insert(ri, 0.0);
        } else if let Some(h) = num(row, "ht") {
            s.heights.insert(ri, h.clamp(0.0, 400.0));
        }
        let mut nc = 0;
        for c in kids(row, "c") {
            let ci = at(c, "r").and_then(cell_ref).map_or(nc, |p| p.1);
            nc = ci + 1;
            if ci >= MAX_COLS {
                continue;
            }
            let st = at(c, "s").and_then(|v| v.parse().ok()).unwrap_or(0);
            let v = kid(c, "v").and_then(|v| v.text()).unwrap_or("");
            let (text, number) = match at(c, "t") {
                Some("s") => (v.trim().parse::<usize>().ok().and_then(|i| strings.get(i)).cloned().unwrap_or_default(), false),
                Some("inlineStr") => (all_text(c), false),
                Some("b") => (if v == "1" { "ИСТИНА" } else { "ЛОЖЬ" }.to_string(), false),
                Some("str" | "e") => (v.to_string(), false),
                _ => match v.trim().parse::<f64>() {
                    Ok(n) => (format_number(n, xfs.get(st).map_or("", |x| &x.format)), true),
                    Err(_) => (v.to_string(), false),
                },
            };
            if !text.is_empty() || xfs.get(st).is_some_and(|x| x.fill.is_some()) {
                s.rows = s.rows.max(ri + 1);
                s.cols = s.cols.max(ci + 1);
                s.cells.insert((ri, ci), (text, number, st));
            }
        }
    }
    for m in kid(r, "mergeCells").into_iter().flat_map(|c| kids(c, "mergeCell")) {
        if let Some((a, b)) = at(m, "ref").and_then(|r| r.split_once(':'))
            && let (Some(a), Some(b)) = (cell_ref(a), cell_ref(b))
        {
            s.merges.push([a.0, a.1, b.0, b.1]);
        }
    }
    Some(s)
}

pub fn render(pkg: &mut Pkg, page: usize, max: f32) -> Option<super::Page> {
    let root = pkg.rels("").into_iter().map(|r| r.1).find(|r| r.kind == "officeDocument").map(|r| r.target);
    let part = root.unwrap_or_else(|| "xl/workbook.xml".into());
    let rels = pkg.rels(&part);
    let x = pkg.text(&part)?;
    let wb = roxmltree::Document::parse(&x).ok()?;
    let sheets: Vec<(String, String)> = kids(kid(wb.root_element(), "sheets")?, "sheet")
        .filter(|s| at(*s, "state").is_none_or(|v| v == "visible"))
        .filter_map(|s| Some((at(s, "name")?.to_string(), rels.get(rid(s)?)?.target.clone())))
        .take(40)
        .collect();
    let strings: Vec<String> = of_kind(&rels, "sharedStrings")
        .and_then(|p| pkg.text(p))
        .and_then(|x| roxmltree::Document::parse(&x).ok().map(|d| kids(d.root_element(), "si").map(all_text).collect()))
        .unwrap_or_default();
    let theme = of_kind(&rels, "theme").and_then(|p| pkg.text(p)).and_then(|x| theme_colors(&x)).unwrap_or_default();
    let xfs = of_kind(&rels, "styles").and_then(|p| pkg.text(p)).and_then(|x| styles(&x, &theme)).unwrap_or_default();
    // Длинный лист занимает несколько страниц; пустые листы — одну.
    let mut pages = 0;
    let mut found = None;
    for (name, part) in &sheets {
        let Some(s) = pkg.text(part).and_then(|x| sheet(&x, &strings, &xfs)) else { continue };
        let n = s.rows.div_ceil(ROWS).max(1);
        if (pages..pages + n).contains(&page) {
            found = Some((name.clone(), s, page - pages));
        }
        pages += n;
    }
    let (name, s, chunk) = found?;
    let from = chunk * ROWS;
    let to = (from + ROWS).min(s.rows).max(from + 12);
    let cols = s.cols.max(8);
    let w = |c: usize| s.widths.get(&c).copied().or(s.width).unwrap_or(48.0);
    let h = |r: usize| s.heights.get(&r).copied().unwrap_or(15.0);
    let xs: Vec<f32> = std::iter::once(GUTTER)
        .chain((0..cols).scan(GUTTER, |a, c| {
            *a += w(c);
            Some(*a)
        }))
        .collect();
    let top = 30.0 + HEAD;
    let ys: Vec<f32> = std::iter::once(top)
        .chain((from..to).scan(top, |a, r| {
            *a += h(r);
            Some(*a)
        }))
        .collect();
    let (pw, ph) = (xs[cols] + 1.0, ys[to - from] + 1.0);
    let mut cv = Canvas::new(pw, ph, max)?;
    let mut t = Text::new();
    let grid = [218, 221, 226];
    cv.rect(0.0, 0.0, pw, 30.0, [33, 115, 70]);
    let title = Span { text: name, size: 13.0, bold: true, color: [255, 255, 255], ..Default::default() };
    let sh = t.shape(&[title], Al::Left, 0.0, pw - 20.0, Line::Mul(1.0));
    t.line(&mut cv, &sh, 0, 10.0, 7.0);
    cv.rect(0.0, 30.0, pw, HEAD, [243, 244, 246]);
    cv.rect(0.0, 30.0, GUTTER, ph, [243, 244, 246]);
    let label = |t: &mut Text, cv: &mut Canvas, s: String, x: f32, y: f32, w: f32| {
        let sh = t.shape(&[Span { text: s, size: 8.5, color: [110, 116, 124], ..Default::default() }], Al::Center, 0.0, w, Line::Mul(1.0));
        t.line(cv, &sh, 0, x, y);
    };
    for c in 0..cols {
        if w(c) > 6.0 {
            label(&mut t, &mut cv, col_name(c), xs[c], 32.5, w(c));
        }
        cv.rect(xs[c + 1], 30.0, 0.4, ph, grid);
    }
    for r in from..to {
        let y = ys[r - from];
        if h(r) > 6.0 {
            label(&mut t, &mut cv, (r + 1).to_string(), 0.0, y + (h(r) - 10.5) / 2.0, GUTTER);
        }
        cv.rect(0.0, y + h(r), pw, 0.4, grid);
    }
    cv.rect(GUTTER, 30.0, 0.4, ph, grid);
    // Заливка и объединения — раньше текста: длинный текст заходит на соседние пустые ячейки.
    let area = |r: usize, c: usize| {
        let m = s.merges.iter().find(|m| m[0] == r && m[1] == c);
        let (r2, c2) = m.map_or((r, c), |m| (m[2].clamp(r, to - 1), m[3].clamp(c, cols - 1)));
        (xs[c], ys[r - from], xs[c2 + 1] - xs[c], ys[r2 + 1 - from] - ys[r - from], m.is_some())
    };
    for r in from..to {
        for c in 0..cols {
            let fill = s.cells.get(&(r, c)).and_then(|x| xfs.get(x.2)).and_then(|x| x.fill);
            let (x, y, cw, ch, merged) = area(r, c);
            if fill.is_some() || merged {
                cv.rect(x + 0.4, y + 0.4, cw - 0.4, ch - 0.4, fill.unwrap_or([255, 255, 255]));
            }
        }
    }
    for r in from..to {
        for c in 0..cols {
            let Some((text, number, st)) = s.cells.get(&(r, c)).filter(|x| !x.0.is_empty()) else { continue };
            let (x, y, mut cw, ch, merged) = area(r, c);
            if cw < 4.0 || ch < 4.0 {
                continue;
            }
            let xf = xfs.get(*st).cloned().unwrap_or(Xf { size: 11.0, ..Default::default() });
            let al = xf.al.unwrap_or(if *number { Al::Right } else { Al::Left });
            let wrap = xf.wrap || text.contains('\n');
            if !wrap && !merged && al == Al::Left && !*number {
                let mut k = c + 1;
                while k < cols && s.cells.get(&(r, k)).is_none_or(|x| x.0.is_empty()) {
                    cw += w(k);
                    k += 1;
                }
            }
            let text: String = text.chars().take(600).collect();
            let sp =
                Span { text, size: xf.size, bold: xf.bold, italic: xf.italic, color: xf.color.unwrap_or([0, 0, 0]), ..Default::default() };
            let sh = t.shape(&[sp], al, 0.0, cw - 4.0, Line::Mul(1.0));
            let n = if wrap { sh.lines.iter().take_while(|l| l.0 + l.1 <= ch + 3.0).count().max(1) } else { 1 };
            let used: f32 = sh.lines.iter().take(n).map(|l| l.1).sum();
            let y0 = y + (ch - used - if n > 1 { 0.0 } else { 0.5 }).max(-2.0) * if n > 1 { 0.5 } else { 1.0 };
            for i in 0..n {
                t.line(&mut cv, &sh, i, x + 2.0, y0 + sh.lines[i].0);
            }
        }
    }
    Some(cv.into_page(pages))
}
