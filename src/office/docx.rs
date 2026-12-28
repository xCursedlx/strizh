//! DOCX: стили, списки, таблицы, картинки, разбивка на страницы.

use std::collections::HashMap;
use std::rc::Rc;

use super::draw::{Al, Canvas, Line, Rgb, Shaped, Span, Text, decode};
use super::pkg::*;

/// Номер страницы и число страниц — подставляются в колонтитулы при выводе.
const PAGE: char = '\u{E000}';
const PAGES: char = '\u{E001}';
const MAX_PAGES: u32 = 3000;

#[derive(Debug, Clone, Default)]
struct RPr {
    font: Option<String>,
    size: Option<f32>,
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
    strike: Option<bool>,
    color: Option<Rgb>,
    back: Option<Rgb>,
    caps: Option<bool>,
    hidden: Option<bool>,
    rise: Option<i8>,
}

impl RPr {
    fn over(&mut self, o: &RPr) {
        macro_rules! take { ($($f:ident),*) => { $( if o.$f.is_some() { self.$f = o.$f.clone(); } )* } }
        take!(font, size, bold, italic, underline, strike, color, back, caps, hidden, rise);
    }

    fn span(&self, text: String) -> Span {
        Span {
            text: if self.caps == Some(true) { text.to_uppercase() } else { text },
            font: self.font.clone().unwrap_or_else(|| "Times New Roman".into()),
            size: self.size.unwrap_or(10.0),
            bold: self.bold.unwrap_or(false),
            italic: self.italic.unwrap_or(false),
            underline: self.underline.unwrap_or(false),
            strike: self.strike.unwrap_or(false),
            color: self.color.unwrap_or([0, 0, 0]),
            back: self.back,
            rise: self.rise.unwrap_or(0),
        }
    }
}

#[derive(Debug, Clone, Default)]
struct PPr {
    al: Option<Al>,
    left: Option<f32>,
    right: Option<f32>,
    first: Option<f32>,
    before: Option<f32>,
    after: Option<f32>,
    line: Option<Line>,
    num: Option<(String, usize)>,
    level: Option<usize>,
    new_page: Option<bool>,
    shade: Option<Rgb>,
    contextual: Option<bool>,
}

impl PPr {
    fn over(&mut self, o: &PPr) {
        macro_rules! take { ($($f:ident),*) => { $( if o.$f.is_some() { self.$f = o.$f.clone(); } )* } }
        take!(al, left, right, first, before, after, line, num, level, new_page, shade, contextual);
    }
}

#[derive(Debug, Clone, Default)]
struct Style {
    based: Option<String>,
    ppr: PPr,
    rpr: RPr,
    borders: Option<bool>,
    head: Option<(Option<Rgb>, RPr)>,
    band: Option<Rgb>,
    first_col: Option<RPr>,
}

#[derive(Debug, Clone)]
struct Level {
    fmt: String,
    text: String,
    start: u32,
    ppr: PPr,
    rpr: RPr,
}

enum Block {
    Para { ppr: PPr, style: String, items: Vec<Inline>, marker: Option<Span> },
    Table { widths: Vec<f32>, rows: Vec<Row>, borders: bool, indent: f32, as_is: bool },
    PageBreak,
}

enum Inline {
    Text(Span),
    Pic { part: String, w: f32, h: f32, at: Option<[f32; 2]> },
}

struct Row {
    min: f32,
    exact: bool,
    cells: Vec<Cell>,
}

struct Cell {
    span: usize,
    skip: bool,
    shade: Option<Rgb>,
    center: bool,
    blocks: Vec<Block>,
}

#[derive(Debug, Clone)]
struct Sect {
    w: f32,
    h: f32,
    top: f32,
    bottom: f32,
    left: f32,
    right: f32,
    head: f32,
    foot: f32,
    title: bool,
    continuous: bool,
    /// Колонтитулы: (верхний ли, для первой страницы ли, часть пакета).
    parts: Vec<(bool, bool, String)>,
}

impl Default for Sect {
    fn default() -> Self {
        Sect {
            w: 595.0,
            h: 842.0,
            top: 56.7,
            bottom: 56.7,
            left: 85.0,
            right: 42.5,
            head: 35.0,
            foot: 35.0,
            title: false,
            continuous: false,
            parts: Vec::new(),
        }
    }
}

struct Doc {
    styles: HashMap<String, Style>,
    def_p: PPr,
    def_r: RPr,
    normal: String,
    nums: HashMap<String, Vec<Level>>,
    count: HashMap<String, Vec<u32>>,
    major: String,
    minor: String,
    rels: Rels,
}

fn tw(n: Node, name: &str) -> Option<f32> {
    num(n, name).map(|v| v / 20.0)
}

impl Doc {
    fn rpr(&self, n: Node) -> RPr {
        let color = |c: Node| at(c, "val").and_then(hex);
        let font = kid(n, "rFonts").and_then(|f| {
            for a in ["asciiTheme", "hAnsiTheme", "cstheme"] {
                if let Some(t) = at(f, a) {
                    return Some(if t.starts_with("major") { self.major.clone() } else { self.minor.clone() });
                }
            }
            at(f, "ascii").or(at(f, "hAnsi")).or(at(f, "cs")).map(str::to_string)
        });
        RPr {
            font,
            size: kid(n, "sz").and_then(|s| num(s, "val")).map(|v| v / 2.0),
            bold: flag(n, "b"),
            italic: flag(n, "i"),
            underline: flag(n, "u"),
            strike: flag(n, "strike").or(flag(n, "dstrike")),
            color: kid(n, "color").and_then(color),
            back: kid(n, "highlight")
                .and_then(|h| at(h, "val"))
                .and_then(named)
                .or_else(|| kid(n, "shd").and_then(|s| at(s, "fill")).and_then(hex)),
            caps: flag(n, "caps").or(flag(n, "smallCaps")),
            hidden: flag(n, "vanish"),
            rise: kid(n, "vertAlign").and_then(|v| at(v, "val")).map(|v| match v {
                "superscript" => 1,
                "subscript" => -1,
                _ => 0,
            }),
        }
    }

    fn ppr(&self, n: Node) -> PPr {
        let ind = kid(n, "ind");
        let sp = kid(n, "spacing");
        let np = kid(n, "numPr");
        PPr {
            al: kid(n, "jc").and_then(|j| at(j, "val")).map(|v| match v {
                "center" => Al::Center,
                "right" | "end" => Al::Right,
                "both" | "distribute" => Al::Justify,
                _ => Al::Left,
            }),
            left: ind.and_then(|i| tw(i, "left").or(tw(i, "start"))),
            right: ind.and_then(|i| tw(i, "right").or(tw(i, "end"))),
            first: ind.and_then(|i| tw(i, "hanging").filter(|h| *h != 0.0).map(|h| -h).or(tw(i, "firstLine"))),
            before: sp.and_then(|s| tw(s, "before")),
            after: sp.and_then(|s| tw(s, "after")),
            line: sp.and_then(|s| {
                let v = num(s, "line")?;
                Some(match at(s, "lineRule") {
                    Some("exact") => Line::Exact(v / 20.0),
                    Some("atLeast") => Line::AtLeast(v / 20.0),
                    _ => Line::Mul((v / 240.0).clamp(0.3, 10.0)),
                })
            }),
            num: np.and_then(|p| kid(p, "numId")).and_then(|i| at(i, "val")).map(|i| (i.to_string(), 0)),
            level: np.and_then(|p| kid(p, "ilvl")).and_then(|i| num(i, "val")).map(|v| v as usize),
            new_page: flag(n, "pageBreakBefore"),
            shade: kid(n, "shd").and_then(|s| at(s, "fill")).and_then(hex),
            contextual: flag(n, "contextualSpacing"),
        }
    }

    /// Свойства стиля вместе со всеми, на которых он основан. Третье — только то, что задано
    /// не раньше стиля со списком: отступы списка сильнее унаследованных, но слабее этих.
    fn style(&self, id: &str) -> (PPr, RPr, PPr) {
        let mut chain = Vec::new();
        let mut cur = Some(id.to_string());
        while let Some(s) = cur.as_ref().and_then(|c| self.styles.get(c)) {
            chain.push(s);
            if chain.len() > 20 {
                break;
            }
            cur = s.based.clone();
        }
        let (mut p, mut r, mut tail) = (PPr::default(), RPr::default(), PPr::default());
        for s in chain.into_iter().rev() {
            if s.ppr.num.is_some() {
                tail = PPr::default();
            }
            tail.over(&s.ppr);
            p.over(&s.ppr);
            r.over(&s.rpr);
        }
        (p, r, tail)
    }

    fn load_styles(&mut self, x: &str) -> Option<()> {
        let d = roxmltree::Document::parse(x).ok()?;
        let root = d.root_element();
        if let Some(r) = dig(root, &["docDefaults", "rPrDefault", "rPr"]) {
            self.def_r = self.rpr(r);
        }
        if let Some(p) = dig(root, &["docDefaults", "pPrDefault", "pPr"]) {
            self.def_p = self.ppr(p);
        }
        for s in kids(root, "style") {
            let Some(id) = at(s, "styleId") else { continue };
            if at(s, "type") == Some("paragraph") && at(s, "default") == Some("1") {
                self.normal = id.to_string();
            }
            let part = |name| {
                let t = kids(s, "tblStylePr").find(|t| at(*t, "type") == Some(name))?;
                let shade = dig(t, &["tcPr", "shd"]).and_then(|s| at(s, "fill")).and_then(hex);
                Some((shade, kid(t, "rPr").map(|r| self.rpr(r)).unwrap_or_default()))
            };
            let head = part("firstRow");
            let st = Style {
                based: kid(s, "basedOn").and_then(|b| at(b, "val")).map(str::to_string),
                ppr: kid(s, "pPr").map(|p| self.ppr(p)).unwrap_or_default(),
                rpr: kid(s, "rPr").map(|r| self.rpr(r)).unwrap_or_default(),
                borders: dig(s, &["tblPr", "tblBorders"]).map(visible_borders),
                head,
                band: part("band1Horz").and_then(|b| b.0),
                first_col: part("firstCol").map(|b| b.1),
            };
            self.styles.insert(id.to_string(), st);
        }
        Some(())
    }

    fn load_numbering(&mut self, x: &str) -> Option<()> {
        let d = roxmltree::Document::parse(x).ok()?;
        let root = d.root_element();
        let mut abs: HashMap<&str, Vec<Level>> = HashMap::new();
        for a in kids(root, "abstractNum") {
            let Some(id) = at(a, "abstractNumId") else { continue };
            let levels = kids(a, "lvl")
                .map(|l| Level {
                    fmt: kid(l, "numFmt").and_then(|f| at(f, "val")).unwrap_or("decimal").to_string(),
                    text: kid(l, "lvlText").and_then(|t| at(t, "val")).unwrap_or("").to_string(),
                    start: kid(l, "start").and_then(|s| num(s, "val")).unwrap_or(1.0) as u32,
                    ppr: kid(l, "pPr").map(|p| self.ppr(p)).unwrap_or_default(),
                    rpr: kid(l, "rPr").map(|r| self.rpr(r)).unwrap_or_default(),
                })
                .collect();
            abs.insert(id, levels);
        }
        for n in kids(root, "num") {
            let (Some(id), Some(a)) = (at(n, "numId"), kid(n, "abstractNumId").and_then(|a| at(a, "val"))) else { continue };
            if let Some(l) = abs.get(a) {
                self.nums.insert(id.to_string(), l.clone());
            }
        }
        Some(())
    }

    /// Следующий номер списка: текст маркера и оформление уровня.
    fn marker(&mut self, id: &str, lvl: usize, base: &RPr) -> Option<(Span, PPr)> {
        let levels = self.nums.get(id)?;
        let l = levels.get(lvl)?.clone();
        let c = self.count.entry(id.to_string()).or_insert_with(|| vec![0; 10]);
        if c.len() <= lvl {
            return None;
        }
        c[lvl] = if c[lvl] == 0 { l.start } else { c[lvl] + 1 };
        for x in &mut c[lvl + 1..] {
            *x = 0;
        }
        let text = if l.fmt == "bullet" {
            l.text.chars().map(bullet).collect()
        } else if l.fmt == "none" {
            String::new()
        } else {
            let mut t = l.text.clone();
            for (i, lv) in levels.iter().enumerate().take(9) {
                let v = if c[i] == 0 { lv.start } else { c[i] };
                t = t.replace(&format!("%{}", i + 1), &number(v, &lv.fmt));
            }
            t
        };
        let mut r = base.clone();
        r.over(&l.rpr);
        r.underline = None;
        if l.fmt == "bullet" {
            r.font = Some("Arial".into());
        }
        Some((r.span(text), l.ppr))
    }

    fn blocks(&mut self, n: Node, out: &mut Vec<Block>, sects: &mut Vec<(usize, Sect)>, tr: &RPr) {
        for c in n.children().filter(|c| c.is_element()) {
            match c.tag_name().name() {
                "p" => self.para(c, out, sects, tr),
                "tbl" => self.table(c, out),
                "sdt" => {
                    if let Some(x) = kid(c, "sdtContent") {
                        self.blocks(x, out, sects, tr);
                    }
                }
                "ins" | "customXml" | "smartTag" => self.blocks(c, out, sects, tr),
                _ => {}
            }
        }
    }

    fn para(&mut self, n: Node, out: &mut Vec<Block>, sects: &mut Vec<(usize, Sect)>, tr: &RPr) {
        let pp = kid(n, "pPr");
        let style = pp.and_then(|p| kid(p, "pStyle")).and_then(|s| at(s, "val")).unwrap_or(&self.normal).to_string();
        let (sp, sr, tail) = self.style(&style);
        let own = pp.map(|p| self.ppr(p)).unwrap_or_default();
        let mut ppr = self.def_p.clone();
        let mut rpr = self.def_r.clone();
        rpr.over(tr);
        rpr.over(&sr);
        ppr.over(&sp);
        let mut list = ppr.clone();
        list.over(&own);
        let mut marker = None;
        // Номер списка оформлен как знак конца абзаца.
        let mut mark = rpr.clone();
        if let Some(x) = pp.and_then(|p| kid(p, "rPr")) {
            mark.over(&self.rpr(x));
        }
        if let Some((id, _)) = list.num.clone().filter(|x| x.0 != "0")
            && let Some((m, lp)) = self.marker(&id, list.level.unwrap_or(0).min(8), &mark)
        {
            ppr.over(&lp);
            // Номер задан стилем, а не самим абзацем — отступы этого стиля важнее.
            if own.num.is_none() {
                ppr.over(&tail);
            }
            marker = Some(m);
        }
        ppr.over(&own);
        let mut items = Vec::new();
        let mut field = 0;
        let mut extra = Vec::new();
        self.runs(n, &rpr, &mut items, &mut field, &mut extra);
        // Разрыв страницы делит абзац надвое.
        let mut part = Vec::new();
        let mut first = true;
        for it in items {
            if let Inline::Text(s) = &it
                && s.text == "\u{c}"
            {
                let rest = std::mem::take(&mut part);
                if !rest.is_empty() || !first {
                    out.push(Block::Para { ppr: ppr.clone(), style: style.clone(), items: rest, marker: marker.take() });
                }
                out.push(Block::PageBreak);
                first = false;
                continue;
            }
            part.push(it);
        }
        if first || !part.is_empty() {
            if part.is_empty() {
                let mut r = rpr.clone();
                if let Some(x) = pp.and_then(|p| kid(p, "rPr")) {
                    r.over(&self.rpr(x));
                }
                part.push(Inline::Text(r.span(String::new())));
            }
            out.push(Block::Para { ppr, style, items: part, marker });
        }
        out.append(&mut extra);
        if let Some(s) = pp.and_then(|p| kid(p, "sectPr")) {
            let s = self.sect(s);
            sects.push((out.len(), s));
        }
    }

    fn runs(&mut self, n: Node, base: &RPr, out: &mut Vec<Inline>, field: &mut u8, extra: &mut Vec<Block>) {
        for c in n.children().filter(|c| c.is_element()) {
            match c.tag_name().name() {
                "r" => self.run(c, base, out, field, extra),
                "hyperlink" | "ins" | "smartTag" | "sdt" | "sdtContent" | "customXml" | "fldSimple" | "dir" | "bdo" => {
                    if c.tag_name().name() == "fldSimple"
                        && let Some(s) = at(c, "instr").and_then(page_field)
                    {
                        out.push(Inline::Text(base.span(s.to_string())));
                        continue;
                    }
                    self.runs(c, base, out, field, extra)
                }
                "oMath" | "oMathPara" => {
                    let t: String = c.descendants().filter(|d| is(*d, "t")).filter_map(|d| d.text()).collect();
                    let mut r = base.clone();
                    r.italic = Some(true);
                    r.font = Some("Cambria".into());
                    out.push(Inline::Text(r.span(t)));
                }
                _ => {}
            }
        }
    }

    fn run(&mut self, n: Node, base: &RPr, out: &mut Vec<Inline>, field: &mut u8, extra: &mut Vec<Block>) {
        let mut r = base.clone();
        if let Some(p) = kid(n, "rPr") {
            if let Some(s) = kid(p, "rStyle").and_then(|s| at(s, "val")) {
                let sr = self.style(s).1;
                r.over(&sr);
            }
            r.over(&self.rpr(p));
        }
        if r.hidden == Some(true) {
            return;
        }
        for c in n.children().filter(|c| c.is_element()) {
            let mut push = |t: String| out.push(Inline::Text(r.span(t)));
            match c.tag_name().name() {
                // field: 0 — обычный текст, 1 — код поля, 2 — результат, 3 — результат уже подставлен.
                "fldChar" => {
                    *field = match at(c, "fldCharType") {
                        Some("begin") => 1,
                        Some("separate") => {
                            if *field == 3 {
                                3
                            } else {
                                2
                            }
                        }
                        _ => 0,
                    }
                }
                "instrText" => {
                    if let Some(p) = c.text().and_then(page_field) {
                        push(p.to_string());
                        *field = 3;
                    }
                }
                _ if *field == 1 || *field == 3 => {}
                "t" => push(c.text().unwrap_or("").to_string()),
                "tab" => push("\t".into()),
                "cr" => push("\n".into()),
                "br" => push(if at(c, "type") == Some("page") { "\u{c}".into() } else { "\n".into() }),
                "noBreakHyphen" => push("\u{2011}".into()),
                "sym" => {
                    if let Some(ch) = at(c, "char").and_then(|h| u32::from_str_radix(h, 16).ok()).and_then(char::from_u32) {
                        push(bullet(ch).to_string());
                    }
                }
                "drawing" | "pict" | "object" => self.drawing(c, &r, out, extra),
                "AlternateContent" => {
                    let pick = kid(c, "Choice").filter(|x| find(*x, "blip").is_some() || find(*x, "txbxContent").is_some());
                    if let Some(x) = pick.or_else(|| kid(c, "Fallback")) {
                        for d in x.children().filter(|d| is(*d, "drawing") || is(*d, "pict")) {
                            self.drawing(d, &r, out, extra);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn drawing(&mut self, n: Node, r: &RPr, out: &mut Vec<Inline>, extra: &mut Vec<Block>) {
        let ext = find(n, "extent").and_then(|e| Some((num(e, "cx")? / 12700.0, num(e, "cy")? / 12700.0)));
        let blip = find(n, "blip").and_then(|b| at(b, "embed")).or_else(|| find(n, "imagedata").and_then(rid));
        if let Some(rel) = blip.and_then(|b| self.rels.get(b)) {
            let (w, h) = ext.or_else(|| n.descendants().find_map(|d| vml_size(at(d, "style")?))).unwrap_or((200.0, 150.0));
            // Картинка «поверх» или «за текстом» с точным положением на странице.
            let anchor = kid(n, "anchor").filter(|a| kid(*a, "wrapNone").is_some());
            let pos = anchor.and_then(|a| {
                let one = |name| {
                    let p = kid(a, name)?;
                    let v = kid(p, "posOffset")?.text()?.parse::<f32>().ok()? / 12700.0;
                    Some((v, at(p, "relativeFrom") == Some("page")))
                };
                let (x, y) = (one("positionH")?, one("positionV")?);
                (x.1 && y.1).then_some([x.0, y.0])
            });
            out.push(Inline::Pic { part: rel.target.clone(), w, h, at: pos });
        }
        if let Some(t) = find(n, "txbxContent") {
            let mut none = Vec::new();
            self.blocks(t, extra, &mut none, &RPr { size: r.size, font: r.font.clone(), ..Default::default() });
        }
    }

    fn table(&mut self, n: Node, out: &mut Vec<Block>) {
        let pr = kid(n, "tblPr");
        let sid = pr.and_then(|p| kid(p, "tblStyle")).and_then(|s| at(s, "val")).map(str::to_string);
        let mut borders = None;
        let (mut head, mut band, mut col) = (None, None, None);
        let mut cur = sid.clone();
        for _ in 0..10 {
            let Some(s) = cur.as_ref().and_then(|c| self.styles.get(c)) else { break };
            borders = borders.or(s.borders);
            head = head.or_else(|| s.head.clone());
            band = band.or(s.band);
            col = col.or_else(|| s.first_col.clone());
            cur = s.based.clone();
        }
        if let Some(b) = pr.and_then(|p| kid(p, "tblBorders")) {
            borders = Some(visible_borders(b));
        }
        let look = pr.and_then(|p| kid(p, "tblLook"));
        if look.is_some_and(|l| at(l, "firstRow") == Some("0")) {
            head = None;
        }
        if look.is_some_and(|l| at(l, "noHBand") == Some("1")) {
            band = None;
        }
        if look.is_some_and(|l| at(l, "firstColumn") == Some("0")) {
            col = None;
        }
        let widths: Vec<f32> =
            kid(n, "tblGrid").map(|g| kids(g, "gridCol").map(|c| tw(c, "w").unwrap_or(60.0).max(4.0)).collect()).unwrap_or_default();
        let base = sid.map(|s| self.style(&s).1).unwrap_or_default();
        let mut rows = Vec::new();
        let mut cell_lines = false;
        let trs: Vec<Node> = n
            .children()
            .flat_map(|c| if is(c, "sdt") { kid(c, "sdtContent").map(|x| x.children().collect()).unwrap_or_default() } else { vec![c] })
            .filter(|c| is(*c, "tr"))
            .collect();
        for (ri, t) in trs.into_iter().enumerate() {
            let hh = dig(t, &["trPr", "trHeight"]);
            let mut row = Row {
                min: hh.and_then(|h| tw(h, "val")).unwrap_or(0.0),
                exact: hh.is_some_and(|h| at(h, "hRule") == Some("exact")),
                cells: Vec::new(),
            };
            for c in kids(t, "tc") {
                let p = kid(c, "tcPr");
                let merge = p.and_then(|p| kid(p, "vMerge"));
                cell_lines |= p.and_then(|p| kid(p, "tcBorders")).is_some_and(visible_borders);
                let mut shade = p.and_then(|p| kid(p, "shd")).and_then(|s| at(s, "fill")).and_then(hex);
                let mut r = base.clone();
                if ri == 0
                    && let Some((s, hr)) = &head
                {
                    shade = shade.or(*s);
                    r.over(hr);
                } else if (ri + head.is_none() as usize) % 2 == 1 {
                    shade = shade.or(band);
                }
                if row.cells.is_empty()
                    && let Some(c) = &col
                {
                    r.over(c);
                }
                let mut blocks = Vec::new();
                self.blocks(c, &mut blocks, &mut Vec::new(), &r);
                row.cells.push(Cell {
                    span: p.and_then(|p| kid(p, "gridSpan")).and_then(|g| num(g, "val")).unwrap_or(1.0).clamp(1.0, 63.0) as usize,
                    skip: merge.is_some_and(|m| at(m, "val") != Some("restart")),
                    shade,
                    center: p.and_then(|p| kid(p, "vAlign")).and_then(|v| at(v, "val")) == Some("center"),
                    blocks,
                });
            }
            rows.push(row);
        }
        let indent = pr.and_then(|p| kid(p, "tblInd")).and_then(|i| tw(i, "w")).unwrap_or(0.0);
        out.push(Block::Table {
            widths,
            rows,
            borders: borders.unwrap_or(false) || cell_lines,
            indent,
            as_is: pr.is_some_and(|p| kid(p, "asIs").is_some()),
        });
    }

    fn sect(&self, n: Node) -> Sect {
        let mut s = Sect::default();
        if let Some(p) = kid(n, "pgSz") {
            s.w = tw(p, "w").unwrap_or(s.w).clamp(50.0, 5000.0);
            s.h = tw(p, "h").unwrap_or(s.h).clamp(50.0, 5000.0);
        }
        if let Some(m) = kid(n, "pgMar") {
            let g = |a, d: f32| tw(m, a).map_or(d, f32::abs);
            (s.top, s.bottom, s.left, s.right) = (g("top", s.top), g("bottom", s.bottom), g("left", s.left), g("right", s.right));
            (s.head, s.foot) = (g("header", s.head), g("footer", s.foot));
        }
        // Поля шире листа — признак испорченного файла.
        if s.left + s.right > s.w - 20.0 {
            (s.left, s.right) = (s.w * 0.1, s.w * 0.1);
        }
        if s.top + s.bottom > s.h - 40.0 {
            (s.top, s.bottom) = (s.h * 0.1, s.h * 0.1);
        }
        s.title = flag(n, "titlePg").unwrap_or(false);
        s.continuous = kid(n, "type").and_then(|t| at(t, "val")) == Some("continuous");
        for c in n.children() {
            let up = is(c, "headerReference");
            if (up || is(c, "footerReference"))
                && let Some(r) = rid(c).and_then(|i| self.rels.get(i))
                && matches!(at(c, "type"), Some("default" | "first"))
            {
                s.parts.push((up, at(c, "type") == Some("first"), r.target.clone()));
            }
        }
        s
    }
}

fn page_field(s: &str) -> Option<char> {
    match s.split_whitespace().next()? {
        "PAGE" => Some(PAGE),
        "NUMPAGES" | "SECTIONPAGES" => Some(PAGES),
        _ => None,
    }
}

fn vml_size(style: &str) -> Option<(f32, f32)> {
    let get = |k: &str| {
        let v = style.split(';').find_map(|p| p.trim().strip_prefix(k)?.trim().strip_prefix(':'))?.trim();
        let n: f32 = v.trim_end_matches(char::is_alphabetic).parse().ok()?;
        Some(if v.ends_with("in") { n * 72.0 } else { n })
    };
    Some((get("width")?, get("height")?))
}

fn visible_borders(n: Node) -> bool {
    n.children().filter(|c| c.is_element()).any(|c| !matches!(at(c, "val"), None | Some("nil" | "none")))
}

fn named(s: &str) -> Option<Rgb> {
    Some(match s {
        "yellow" => [255, 255, 0],
        "green" => [0, 255, 0],
        "cyan" => [0, 255, 255],
        "magenta" => [255, 0, 255],
        "blue" => [0, 0, 255],
        "red" => [255, 0, 0],
        "darkBlue" => [0, 0, 139],
        "darkCyan" => [0, 139, 139],
        "darkGreen" => [0, 100, 0],
        "darkMagenta" => [139, 0, 139],
        "darkRed" => [139, 0, 0],
        "darkYellow" => [128, 128, 0],
        "darkGray" => [169, 169, 169],
        "lightGray" => [211, 211, 211],
        "black" => [0, 0, 0],
        _ => return None,
    })
}

/// Маркеры из шрифтов Symbol и Wingdings — обычными символами.
pub(super) fn bullet(c: char) -> char {
    match c {
        '\u{F0B7}' | '\u{F06C}' | '\u{B7}' => '•',
        '\u{F0A7}' | '\u{F06E}' => '▪',
        '\u{F0D8}' => '➢',
        '\u{F0FC}' => '✓',
        '\u{F0FE}' => '☑',
        '\u{F0A8}' | '\u{F06F}' => '☐',
        '\u{F02D}' => '–',
        '\u{F0E0}' => '→',
        '\u{F000}'..='\u{F0FF}' => '•',
        c => c,
    }
}

fn number(v: u32, fmt: &str) -> String {
    let letters = |a: &[char]| {
        let n = v.max(1) as usize - 1;
        a[n % a.len()].to_string().repeat((n / a.len()).min(10) + 1)
    };
    let lat: Vec<char> = ('a'..='z').collect();
    let rus: Vec<char> = "абвгдежзиклмнопрстуфхцчшщэюя".chars().collect();
    match fmt {
        "lowerLetter" => letters(&lat),
        "upperLetter" => letters(&lat).to_uppercase(),
        "russianLower" => letters(&rus),
        "russianUpper" => letters(&rus).to_uppercase(),
        "lowerRoman" => roman(v),
        "upperRoman" => roman(v).to_uppercase(),
        "decimalZero" => format!("{v:02}"),
        _ => v.to_string(),
    }
}

fn roman(mut v: u32) -> String {
    let mut s = String::new();
    v = v.min(3999);
    for (n, r) in [
        (1000, "m"),
        (900, "cm"),
        (500, "d"),
        (400, "cd"),
        (100, "c"),
        (90, "xc"),
        (50, "l"),
        (40, "xl"),
        (10, "x"),
        (9, "ix"),
        (5, "v"),
        (4, "iv"),
        (1, "i"),
    ] {
        while v >= n {
            s += r;
            v -= n;
        }
    }
    s
}

// ---------- вёрстка ----------

enum Laid {
    Lines { sh: Rc<Shaped>, x: f32, before: f32, after: f32, marker: Option<(Rc<Shaped>, f32)>, shade: Option<(Rgb, f32, f32)> },
    Pic { part: String, x: f32, w: f32, h: f32 },
    Fixed { part: String, r: [f32; 4] },
    Table { rows: Vec<LRow>, borders: bool },
    Break,
}

struct LRow {
    h: f32,
    cells: Vec<LCell>,
}

struct LCell {
    x: f32,
    w: f32,
    shade: Option<Rgb>,
    skip: bool,
    center: bool,
    body: Vec<Laid>,
}

fn height(v: &[Laid]) -> f32 {
    v.iter()
        .map(|l| match l {
            Laid::Lines { sh, before, after, .. } => before + sh.height() + after,
            Laid::Pic { h, .. } => *h,
            Laid::Table { rows, .. } => rows.iter().map(|r| r.h).sum(),
            _ => 0.0,
        })
        .sum()
}

const PAD: f32 = 5.4;

fn lay(t: &mut Text, blocks: &[Block], x: f32, w: f32, sub: Option<(&str, &str)>, out: &mut Vec<Laid>) {
    let mut prev: Option<&str> = None;
    for (bi, b) in blocks.iter().enumerate() {
        match b {
            Block::PageBreak => out.push(Laid::Break),
            Block::Para { ppr, style, items, marker } => {
                if ppr.new_page == Some(true) && !out.is_empty() {
                    out.push(Laid::Break);
                }
                let left = ppr.left.unwrap_or(0.0).clamp(-60.0, w * 0.8);
                let right = ppr.right.unwrap_or(0.0).clamp(-60.0, w * 0.5);
                let first = ppr.first.unwrap_or(0.0).clamp(-200.0, w * 0.8);
                let tw = (w - left - right).max(20.0);
                let same = ppr.contextual == Some(true);
                let next = blocks.get(bi + 1).and_then(|n| if let Block::Para { style, .. } = n { Some(style.as_str()) } else { None });
                let before = if same && prev == Some(style.as_str()) { 0.0 } else { ppr.before.unwrap_or(0.0) };
                let after = if same && next == Some(style.as_str()) { 0.0 } else { ppr.after.unwrap_or(0.0) };
                let line = ppr.line.unwrap_or(Line::Mul(1.0));
                let al = ppr.al.unwrap_or_default();
                let mut m = marker.as_ref().map(|s| {
                    let sh = t.shape(std::slice::from_ref(s), Al::Left, 0.0, 300.0, line);
                    // Без висячего отступа номер стоит в начале строки.
                    (Rc::new(sh), x + left + first)
                });
                let mut lead = if first < 0.0 && marker.is_none() { 0.0 } else { first.max(0.0) };
                let mut dx = 0.0;
                if let Some((sh, _)) = &m
                    && first > -sh.width
                {
                    lead = 0.0;
                    dx = sh.width + first + 6.0;
                }
                // Висячий отступ без списка: первая строка начинается левее остальных.
                let hang = if first < 0.0 && marker.is_none() { first } else { 0.0 };
                let mut spans: Vec<Span> = Vec::new();
                let mut top = before;
                let start = out.len();
                let mut flush = |spans: &mut Vec<Span>, t: &mut Text, top: &mut f32, lead: &mut f32, out: &mut Vec<Laid>| {
                    if spans.is_empty() {
                        return;
                    }
                    let lx = x + left + dx + hang;
                    let sh = t.shape(spans, al, *lead, tw - dx - hang, line);
                    *lead = 0.0;
                    spans.clear();
                    out.push(Laid::Lines {
                        sh: Rc::new(sh),
                        x: lx,
                        before: std::mem::take(top),
                        after: 0.0,
                        marker: m.take(),
                        shade: ppr.shade.map(|c| (c, x + left, tw)),
                    });
                };
                for it in items {
                    match it {
                        Inline::Text(s) => {
                            let mut s = s.clone();
                            if let Some((p, n)) = sub {
                                s.text = s.text.replace(PAGE, p).replace(PAGES, n);
                            }
                            spans.push(s);
                        }
                        Inline::Pic { part, w: pw, h: ph, at: Some(p) } => {
                            out.push(Laid::Fixed { part: part.clone(), r: [p[0], p[1], *pw, *ph] })
                        }
                        Inline::Pic { part, w: pw, h: ph, at: None } => {
                            if spans.iter().all(|s| s.text.trim().is_empty()) {
                                spans.clear();
                            }
                            flush(&mut spans, t, &mut top, &mut lead, out);
                            let k = (tw / pw.max(1.0)).min(1.0);
                            let (pw, ph) = (pw * k, ph * k);
                            let px = match al {
                                Al::Center => (tw - pw) / 2.0,
                                Al::Right => tw - pw,
                                _ => 0.0,
                            };
                            out.push(Laid::Pic { part: part.clone(), x: x + left + px, w: pw, h: ph });
                        }
                    }
                }
                if out.len() == start || spans.iter().any(|s| !s.text.trim().is_empty()) {
                    flush(&mut spans, t, &mut top, &mut lead, out);
                }
                match out.last_mut() {
                    Some(Laid::Lines { after: a, .. }) => *a = after,
                    Some(Laid::Pic { h, .. }) => *h += after,
                    _ => {}
                }
                prev = Some(style);
            }
            Block::Table { widths, rows, borders, indent, as_is } => {
                prev = None;
                let cols = rows.iter().map(|r| r.cells.iter().map(|c| c.span).sum::<usize>()).max().unwrap_or(0).max(1);
                let mut ws = widths.clone();
                ws.resize(cols.max(ws.len()), 60.0);
                let total: f32 = ws.iter().sum();
                if widths.is_empty() || (total > w + 12.0 && !as_is) {
                    let k = w / total;
                    ws.iter_mut().for_each(|x| *x *= k);
                }
                let left = x + indent.clamp(-40.0, w * 0.5) - if *borders { 0.0 } else { PAD };
                let mut lrows = Vec::new();
                for r in rows {
                    let (mut cx, mut ci) = (left, 0);
                    let mut cells = Vec::new();
                    let mut h: f32 = 0.0;
                    for c in &r.cells {
                        let cw: f32 = ws.iter().skip(ci).take(c.span).sum();
                        let mut body = Vec::new();
                        if !c.skip {
                            lay(t, &c.blocks, cx + PAD, (cw - PAD * 2.0).max(8.0), sub, &mut body);
                        }
                        h = h.max(height(&body));
                        cells.push(LCell { x: cx, w: cw, shade: c.shade, skip: c.skip, center: c.center, body });
                        cx += cw;
                        ci += c.span;
                    }
                    let h = if r.exact { r.min } else { h.max(r.min) + 1.0 };
                    lrows.push(LRow { h, cells });
                }
                out.push(Laid::Table { rows: lrows, borders: *borders });
            }
        }
    }
}

enum Op {
    Fill([f32; 4], Rgb),
    Text(Rc<Shaped>, usize, f32, f32),
    Image(String, [f32; 4]),
}

/// Раскладывает готовые блоки по страницам, запоминая рисунок только нужной.
struct Flow {
    target: u32,
    page: u32,
    y: f32,
    top: f32,
    bottom: f32,
    ops: Vec<Op>,
}

impl Flow {
    fn op(&mut self, o: Op) {
        if self.page == self.target {
            self.ops.push(o);
        }
    }

    fn next(&mut self) {
        self.page = (self.page + 1).min(MAX_PAGES);
        self.y = self.top;
    }

    fn need(&mut self, h: f32) {
        if self.y + h > self.bottom + 0.5 && self.y > self.top + 0.5 {
            self.next();
        }
    }

    fn place(&mut self, v: &[Laid]) {
        for l in v {
            match l {
                Laid::Break => {
                    if self.y > self.top + 0.5 || self.page == 0 {
                        self.next();
                    }
                }
                Laid::Fixed { part, r } => self.op(Op::Image(part.clone(), *r)),
                Laid::Pic { part, x, w, h } => {
                    let k = ((self.bottom - self.top) / h.max(1.0)).min(1.0);
                    self.need(h * k);
                    self.op(Op::Image(part.clone(), [*x, self.y, w * k, h * k]));
                    self.y += h * k;
                }
                Laid::Lines { sh, x, before, after, marker, shade } => {
                    // Отступ сверху в начале страницы Word не делает.
                    if self.y > self.top + 0.5 {
                        self.y += before;
                    }
                    for (i, (_, h)) in sh.lines.iter().enumerate() {
                        self.need(*h);
                        let y = self.y;
                        if let Some((c, sx, sw)) = shade {
                            self.op(Op::Fill([*sx, y, *sw, *h + 0.3], *c));
                        }
                        if i == 0
                            && let Some((m, mx)) = marker
                        {
                            self.op(Op::Text(m.clone(), 0, *mx, y));
                        }
                        self.op(Op::Text(sh.clone(), i, *x, y));
                        self.y += h;
                    }
                    self.y += after;
                }
                Laid::Table { rows, borders } => {
                    for r in rows {
                        self.row(r, *borders);
                    }
                }
            }
        }
    }

    fn row(&mut self, r: &LRow, borders: bool) {
        self.need(r.h.min(self.bottom - self.top));
        let (p0, y0) = (self.page, self.y);
        let split = r.h > self.bottom - self.top;
        for c in &r.cells {
            if let Some(s) = c.shade.filter(|_| !split) {
                self.op(Op::Fill([c.x, y0, c.w, r.h], s));
            }
        }
        let (mut ep, mut ey) = (p0, y0 + if split { 0.0 } else { r.h });
        for c in &r.cells {
            (self.page, self.y) = (p0, y0);
            if c.center && !split {
                self.y += ((r.h - height(&c.body)) / 2.0).max(0.0);
            }
            self.place(&c.body);
            if self.page > ep {
                (ep, ey) = (self.page, self.y);
            } else if self.page == ep {
                ey = ey.max(self.y);
            }
        }
        if borders {
            let col = [90, 90, 90];
            for p in p0..=ep {
                self.page = p;
                let a = if p == p0 { y0 } else { self.top };
                let b = if p == ep { ey } else { self.bottom };
                for c in &r.cells {
                    if !c.skip {
                        self.op(Op::Fill([c.x, a, c.w, 0.5], col));
                    }
                    self.op(Op::Fill([c.x, a, 0.5, b - a], col));
                    self.op(Op::Fill([c.x + c.w, a, 0.5, b - a], col));
                }
                if let (Some(f), Some(l)) = (r.cells.first(), r.cells.last()) {
                    // Нижняя линия; следующая строка перекроет её своей верхней.
                    if r.cells.iter().all(|c| !c.skip) {
                        self.op(Op::Fill([f.x, b, l.x + l.w - f.x, 0.5], col));
                    }
                }
            }
        }
        (self.page, self.y) = (ep, ey);
    }
}

pub fn render(pkg: &mut Pkg, page: usize, max: f32) -> Option<super::Page> {
    let root = pkg.rels("").into_iter().map(|r| r.1).find(|r| r.kind == "officeDocument").map(|r| r.target);
    let part = root.unwrap_or_else(|| "word/document.xml".into());
    let rels = pkg.rels(&part);
    let mut d = Doc {
        styles: HashMap::new(),
        def_p: PPr::default(),
        def_r: RPr::default(),
        normal: "Normal".into(),
        nums: HashMap::new(),
        count: HashMap::new(),
        major: "Calibri Light".into(),
        minor: "Calibri".into(),
        rels,
    };
    if let Some(x) = of_kind(&d.rels, "theme").map(str::to_string).and_then(|p| pkg.text(&p))
        && let Ok(t) = roxmltree::Document::parse(&x)
    {
        let face = |n| find(t.root_element(), n).and_then(|f| kid(f, "latin")).and_then(|l| at(l, "typeface")).filter(|s| !s.is_empty());
        d.major = face("majorFont").unwrap_or("Calibri Light").to_string();
        d.minor = face("minorFont").unwrap_or("Calibri").to_string();
    }
    if let Some(x) = of_kind(&d.rels, "styles").map(str::to_string).and_then(|p| pkg.text(&p)) {
        d.load_styles(&x);
    }
    if let Some(x) = of_kind(&d.rels, "numbering").map(str::to_string).and_then(|p| pkg.text(&p)) {
        d.load_numbering(&x);
    }
    let x = pkg.text(&part)?;
    let xml = roxmltree::Document::parse(&x).ok()?;
    let body = kid(xml.root_element(), "body")?;
    let mut blocks = Vec::new();
    let mut sects = Vec::new();
    d.blocks(body, &mut blocks, &mut sects, &RPr::default());
    let last = kid(body, "sectPr").map(|s| d.sect(s)).unwrap_or_default();
    sects.push((blocks.len(), last));

    let mut t = Text::new();
    let mut f = Flow { target: page as u32, page: 0, y: 0.0, top: 0.0, bottom: 0.0, ops: Vec::new() };
    let mut from = 0;
    let mut here: Option<(Sect, bool)> = None;
    let mut parts: Vec<(bool, bool, String)> = Vec::new();
    for (i, (to, mut s)) in sects.into_iter().enumerate() {
        // Колонтитулы переходят из раздела в раздел, пока их не заменят.
        for p in &parts {
            if !s.parts.iter().any(|q| q.0 == p.0 && q.1 == p.1) {
                s.parts.push(p.clone());
            }
        }
        parts = s.parts.clone();
        (f.top, f.bottom) = (s.top, s.h - s.bottom);
        if i == 0 {
            f.y = f.top;
        } else if !s.continuous {
            f.next();
        }
        let start = f.page;
        let mut laid = Vec::new();
        lay(&mut t, &blocks[from..to], s.left, s.w - s.left - s.right, None, &mut laid);
        f.place(&laid);
        from = to;
        if f.target >= start && f.target <= f.page && here.is_none() {
            here = Some((s, f.target == start));
        }
    }
    let pages = f.page as usize + 1;
    let (s, is_first) = here?;
    let mut cv = Canvas::new(s.w, s.h, max)?;
    let mut ops = std::mem::take(&mut f.ops);
    // Колонтитулы этой страницы.
    for up in [true, false] {
        let first = is_first && s.title;
        let Some((_, _, part)) = s.parts.iter().find(|p| p.0 == up && p.1 == first) else { continue };
        let Some(x) = pkg.text(part) else { continue };
        let Ok(h) = roxmltree::Document::parse(&x) else { continue };
        d.rels = pkg.rels(part);
        let mut b = Vec::new();
        d.blocks(h.root_element(), &mut b, &mut Vec::new(), &RPr::default());
        let mut laid = Vec::new();
        lay(&mut t, &b, s.left, s.w - s.left - s.right, Some((&(page + 1).to_string(), &pages.to_string())), &mut laid);
        let y = if up { s.head } else { (s.h - s.foot - height(&laid)).max(0.0) };
        let mut g = Flow { target: 0, page: 0, y, top: 0.0, bottom: s.h * 4.0, ops: Vec::new() };
        g.place(&laid);
        ops.append(&mut g.ops);
    }
    let mut cache: HashMap<String, Option<Rc<tiny_skia::Pixmap>>> = HashMap::new();
    for o in &ops {
        match o {
            Op::Fill(r, c) => cv.rect(r[0], r[1], r[2], r[3], *c),
            Op::Text(sh, i, x, y) => t.line(&mut cv, sh, *i, *x, *y),
            Op::Image(p, r) => match cache.entry(p.clone()).or_insert_with(|| pkg.bytes(p).and_then(|b| decode(&b))) {
                Some(i) => cv.image(i, *r, [0.0; 4], None, tiny_skia::Transform::identity()),
                // Формулы и схемы в EMF нарисовать нельзя — показываем место под них.
                None => cv.rect(r[0], r[1], r[2], r[3], [238, 240, 243]),
            },
        }
    }
    Some(cv.into_page(pages))
}
