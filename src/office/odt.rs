//! ODT (LibreOffice Writer): тоже ZIP с XML, но со своими именами и стилями.

use std::collections::HashMap;

use super::legacy::*;
use super::pkg::{self, Node, at, dig, is, kid, kids};

#[derive(Default, Clone)]
struct Style {
    parent: Option<String>,
    run: Vec<(String, String)>,
    par: Vec<(String, String)>,
    cell: Vec<(String, String)>,
    list: Option<String>,
    page: Option<String>,
    col: Option<i32>,
}

struct Doc<'a> {
    styles: HashMap<(String, String), Style>,
    /// Списки: уровни с отступами (слева, первая строка).
    lists: HashMap<String, (i32, Vec<(Level, i32, i32)>)>,
    pkg: &'a mut pkg::Pkg,
    out: Out,
    pics: HashMap<String, String>,
}

/// Размер вида «2.5cm» в двадцатых долях пункта.
fn len(s: &str) -> Option<i32> {
    let s = s.trim();
    let n = s.find(|c: char| c.is_ascii_alphabetic() || c == '%')?;
    let v: f32 = s[..n].parse().ok()?;
    let k = match &s[n..] {
        "cm" => 566.93,
        "mm" => 56.693,
        "in" => 1440.0,
        "pt" => 20.0,
        "pc" => 240.0,
        "px" => 15.0,
        _ => return None,
    };
    Some((v * k).round().clamp(-60_000.0, 60_000.0) as i32)
}

fn attrs(n: Option<Node>) -> Vec<(String, String)> {
    n.map(|n| n.attributes().map(|a| (a.name().to_string(), a.value().to_string())).collect()).unwrap_or_default()
}

impl Doc<'_> {
    fn load(&mut self, root: Node) {
        for part in root.children().filter(|c| is(*c, "styles") || is(*c, "automatic-styles") || is(*c, "font-face-decls")) {
            for s in part.children().filter(|c| c.is_element()) {
                if is(s, "style") || is(s, "default-style") {
                    let fam = at(s, "family").unwrap_or("").to_string();
                    let name = if is(s, "style") { at(s, "name").unwrap_or("").to_string() } else { "*".into() };
                    let st = Style {
                        parent: at(s, "parent-style-name").map(str::to_string),
                        run: attrs(kid(s, "text-properties")),
                        par: attrs(kid(s, "paragraph-properties")),
                        cell: attrs(kid(s, "table-cell-properties")),
                        list: at(s, "list-style-name").filter(|l| !l.is_empty()).map(str::to_string),
                        page: at(s, "master-page-name").filter(|l| !l.is_empty()).map(str::to_string),
                        col: kid(s, "table-column-properties").and_then(|c| at(c, "column-width")).and_then(len),
                    };
                    self.styles.insert((fam, name), st);
                } else if is(s, "list-style") {
                    let mut v = Vec::new();
                    for l in s.children().filter(|c| c.is_element()).take(10) {
                        let suffix = at(l, "num-suffix").unwrap_or("");
                        let pre = at(l, "num-prefix").unwrap_or("");
                        let show = at(l, "display-levels").and_then(|d| d.parse::<usize>().ok()).unwrap_or(1);
                        let k = v.len() + 1;
                        let level = if is(l, "list-level-style-bullet") {
                            Level { fmt: "bullet", text: at(l, "bullet-char").unwrap_or("•").into(), start: 1 }
                        } else {
                            let fmt = match at(l, "num-format") {
                                Some("") => "none",
                                Some("a") => "lowerLetter",
                                Some("A") => "upperLetter",
                                Some("i") => "lowerRoman",
                                Some("I") => "upperRoman",
                                Some(f) if f.starts_with('а') => "russianLower",
                                _ => "decimal",
                            };
                            let nums: Vec<String> = (k.saturating_sub(show) + 1..=k).map(|i| format!("%{i}")).collect();
                            let start = at(l, "start-value").and_then(|s| s.parse().ok()).unwrap_or(1);
                            Level { fmt, text: format!("{pre}{}{suffix}", nums.join(".")), start }
                        };
                        let p = kid(l, "list-level-properties");
                        let al = p.and_then(|p| kid(p, "list-level-label-alignment"));
                        let g = |n: Option<Node>, a: &str| n.and_then(|n| at(n, a)).and_then(len);
                        let (left, first) = match g(al, "margin-left") {
                            Some(m) => (m, g(al, "text-indent").unwrap_or(0)),
                            None => {
                                let w = g(p, "min-label-width").unwrap_or(360);
                                (g(p, "space-before").unwrap_or(0) + w, -w)
                            }
                        };
                        v.push((level, left, first));
                    }
                    let id = self.lists.len() as i32 + 1;
                    self.lists.insert(at(s, "name").unwrap_or("").to_string(), (id, v));
                }
            }
        }
    }

    fn chain(&self, fam: &str, name: &str) -> Vec<&Style> {
        let mut v = Vec::new();
        let mut cur = Some(name.to_string());
        while let Some(s) = cur.and_then(|n| self.styles.get(&(fam.to_string(), n))) {
            v.push(s);
            if v.len() > 12 {
                break;
            }
            cur = s.parent.clone();
        }
        v.extend(self.styles.get(&(fam.to_string(), "*".to_string())));
        v.reverse();
        v
    }

    fn run(&self, fam: &str, name: &str, base: &Run) -> Run {
        let mut r = base.clone();
        for s in self
            .chain(fam, name)
            .into_iter()
            .skip((fam == "text") as usize * self.styles.contains_key(&("text".into(), "*".into())) as usize)
        {
            for (k, v) in &s.run {
                match k.as_str() {
                    "font-name" | "font-family" => r.font = v.trim_matches('\'').trim_end_matches(|c: char| c.is_ascii_digit()).to_string(),
                    "font-size" => {
                        if let Some(p) = v.strip_suffix('%').and_then(|p| p.parse::<f32>().ok()) {
                            r.size = (r.size * p / 100.0).clamp(1.0, 400.0);
                        } else if let Some(l) = len(v) {
                            r.size = (l as f32 / 20.0).clamp(1.0, 400.0);
                        }
                    }
                    "font-weight" => r.bold = v == "bold" || v.parse::<u32>().is_ok_and(|w| w >= 600),
                    "font-style" => r.italic = v == "italic" || v == "oblique",
                    "text-underline-style" => r.underline = v != "none",
                    "text-line-through-style" => r.strike = v != "none",
                    "text-transform" => r.caps = v == "uppercase",
                    "color" => r.color = pkg::hex(v),
                    "background-color" => r.back = pkg::hex(v),
                    "text-position" => {
                        r.rise = if v.starts_with("super") {
                            1
                        } else if v.starts_with("sub") {
                            -1
                        } else {
                            0
                        }
                    }
                    "display" => r.hidden = v == "none",
                    _ => {}
                }
            }
        }
        r
    }

    fn par(&self, name: &str) -> Par {
        let mut p = Par { style: name.into(), ..Default::default() };
        for s in self.chain("paragraph", name) {
            for (k, v) in &s.par {
                let l = len(v);
                match k.as_str() {
                    "text-align" => {
                        p.al =
                            ["start", "center", "end", "justify"].iter().position(|x| x == v).unwrap_or((v == "right") as usize * 2) as u8
                    }
                    "margin-left" => p.left = l.unwrap_or(p.left),
                    "margin-right" => p.right = l.unwrap_or(p.right),
                    "margin-top" => p.before = l.unwrap_or(p.before),
                    "margin-bottom" => p.after = l.unwrap_or(p.after),
                    "margin" => (p.left, p.right, p.before, p.after) = l.map_or((p.left, p.right, p.before, p.after), |l| (l, l, l, l)),
                    "text-indent" => p.first = l.unwrap_or(p.first),
                    "line-height" => {
                        p.gap = match v.strip_suffix('%').and_then(|x| x.parse::<f32>().ok()) {
                            Some(k) => Gap::Mul(k / 100.0),
                            None => l.map_or(Gap::Single, Gap::Exact),
                        }
                    }
                    "line-height-at-least" => p.gap = l.map_or(p.gap, Gap::AtLeast),
                    "break-before" => p.new_page = v == "page",
                    "background-color" => p.shade = pkg::hex(v),
                    _ => {}
                }
            }
        }
        p
    }

    fn inline(&mut self, n: Node, r: &Run, o: &mut String, tail: &mut String) {
        for c in n.children() {
            if c.is_text() {
                // Переводы строк и повторные пробелы в самом файле ничего не значат.
                let t = c.text().unwrap_or("");
                let mut s = String::new();
                for ch in t.chars() {
                    let ch = if matches!(ch, '\n' | '\r' | '\t') { ' ' } else { ch };
                    if ch != ' ' || !s.ends_with(' ') {
                        s.push(ch);
                    }
                }
                if !s.is_empty() {
                    *o += &text_run(r, &s);
                }
                continue;
            }
            match c.tag_name().name() {
                "span" => {
                    let x = self.run("text", at(c, "style-name").unwrap_or(""), r);
                    self.inline(c, &x, o, tail);
                }
                "s" => *o += &text_run(r, &"\u{A0}".repeat(at(c, "c").and_then(|v| v.parse().ok()).unwrap_or(1usize).min(400))),
                "tab" => *o += &text_run(r, "\t"),
                "line-break" => *o += &text_run(r, "\n"),
                "page-number" | "page-count" => {
                    let f = if is(c, "page-number") { "PAGE" } else { "NUMPAGES" };
                    *o += &format!("<r>{}<instrText> {f} </instrText></r><r><fldChar fldCharType=\"end\"/></r>", r.xml());
                }
                "frame" => {
                    let g = |a: &str| at(c, a).and_then(len).map(|v| v as f32 / 20.0);
                    let (w, h) = (g("width").unwrap_or(200.0), g("height").unwrap_or(120.0));
                    if let Some(href) = kids(c, "image").find_map(|i| at(i, "href")) {
                        let id = match self.pics.get(href) {
                            Some(id) => id.clone(),
                            None => {
                                let b = self.pkg.bytes(href.trim_start_matches("./")).unwrap_or_default();
                                let id = self.out.picture(b);
                                self.pics.insert(href.to_string(), id.clone());
                                id
                            }
                        };
                        *o += &pic_run(&id, w, h);
                    } else if let Some(t) = kid(c, "text-box") {
                        self.blocks(t, tail, None, 0);
                    }
                }
                "note" | "annotation" | "tracked-changes" | "bookmark" | "soft-page-break" => {}
                _ => self.inline(c, r, o, tail),
            }
        }
    }

    fn blocks(&mut self, n: Node, o: &mut String, list: Option<(&str, u8)>, depth: u8) {
        if depth > 40 {
            return;
        }
        for c in n.children().filter(|c| c.is_element()) {
            match c.tag_name().name() {
                "p" | "h" => self.paragraph(c, o, list),
                "list" => {
                    let lvl = list.map_or(0, |l| l.1 + 1).min(8);
                    let name = at(c, "style-name").or(list.map(|l| l.0)).unwrap_or("").to_string();
                    for i in c.children().filter(|c| is(*c, "list-item") || is(*c, "list-header")) {
                        // Номер ставится только у первого абзаца пункта.
                        let mut first = is(i, "list-item");
                        for b in i.children().filter(|c| c.is_element()) {
                            if is(b, "p") || is(b, "h") {
                                let own = at(b, "style-name")
                                    .and_then(|s| self.styles.get(&("paragraph".into(), s.into())))
                                    .and_then(|s| s.list.clone());
                                let name = if name.is_empty() { own.unwrap_or_default() } else { name.clone() };
                                self.paragraph(b, o, first.then_some((name.as_str(), lvl)));
                                first = false;
                            } else {
                                let mut x = String::new();
                                self.one(b, &mut x, Some((&name, lvl)), depth + 1);
                                *o += &x;
                            }
                        }
                    }
                }
                "table" => self.table(c, o, depth),
                "section" | "table-of-content" | "index-body" | "illustration-index" | "alphabetical-index" | "bibliography"
                | "user-index" => self.blocks(c, o, list, depth + 1),
                _ => {}
            }
        }
    }

    /// Один вложенный блок: список или таблица внутри пункта списка.
    fn one(&mut self, b: Node, o: &mut String, list: Option<(&str, u8)>, depth: u8) {
        if is(b, "table") {
            self.table(b, o, depth);
        } else if is(b, "list") && depth < 40 {
            let (name, lvl) = list.map_or(("", 0), |l| (l.0, (l.1 + 1).min(8)));
            for i in b.children().filter(|c| is(*c, "list-item") || is(*c, "list-header")) {
                let mut first = is(i, "list-item");
                for x in i.children().filter(|c| c.is_element()) {
                    if is(x, "p") || is(x, "h") {
                        self.paragraph(x, o, first.then_some((name, lvl)));
                        first = false;
                    } else {
                        self.one(x, o, Some((name, lvl)), depth + 1);
                    }
                }
            }
        }
    }

    fn paragraph(&mut self, c: Node, o: &mut String, list: Option<(&str, u8)>) {
        let name = at(c, "style-name").unwrap_or("Standard").to_string();
        let mut p = self.par(&name);
        let r = self.run("paragraph", &name, &Run { font: "Liberation Serif".into(), size: 12.0, ..Default::default() });
        if let Some((id, v)) = list.and_then(|l| self.lists.get(l.0))
            && let Some((_, left, first)) = list.and_then(|l| v.get(l.1 as usize))
        {
            p.list = Some((*id, list.map_or(0, |l| l.1)));
            if p.left == 0 {
                (p.left, p.first) = (*left, *first);
            }
        }
        let (mut runs, mut tail) = (String::new(), String::new());
        self.inline(c, &r, &mut runs, &mut tail);
        *o += &format!("<p>{}{runs}</p>{tail}", p.xml(&r.xml()));
    }

    fn table(&mut self, t: Node, o: &mut String, depth: u8) {
        let mut edges = vec![0];
        let all: Vec<Node> =
            t.descendants().filter(|c| is(*c, "table-column") && c.ancestors().find(|a| is(*a, "table")) == Some(t)).collect();
        for c in all {
            let w =
                at(c, "style-name").and_then(|s| self.styles.get(&("table-column".into(), s.into()))).and_then(|s| s.col).unwrap_or(1500);
            for _ in 0..at(c, "number-columns-repeated").and_then(|v| v.parse::<usize>().ok()).unwrap_or(1).min(64) {
                edges.push(edges.last().copied().unwrap_or(0) + w.max(20));
            }
        }
        let trs: Vec<Node> =
            t.descendants().filter(|c| is(*c, "table-row") && c.ancestors().find(|a| is(*a, "table")) == Some(t)).collect();
        let mut rows = Vec::new();
        // Сколько ещё строк занимает ячейка, начатая выше.
        let mut hold = vec![0usize; edges.len() + 64];
        for tr in trs.into_iter().take(5000) {
            let mut row = Row { edges: vec![0], ..Default::default() };
            let mut col = 0usize;
            for c in tr.children().filter(|c| is(*c, "table-cell") || is(*c, "covered-table-cell")) {
                let g = |a: &str| at(c, a).and_then(|v| v.parse::<usize>().ok()).unwrap_or(1).clamp(1, 64);
                let covered = is(c, "covered-table-cell");
                if covered && hold.get(col).is_none_or(|h| *h == 0) {
                    // Продолжение широкой ячейки: место уже учтено.
                    continue;
                }
                let span = if covered { 1 } else { g("number-columns-spanned") };
                let mut cell = Cell { merged: covered, ..Default::default() };
                if covered {
                    hold[col] -= 1;
                } else {
                    let down = g("number-rows-spanned");
                    if down > 1 {
                        cell.restart = true;
                        for h in hold.iter_mut().skip(col).take(span) {
                            *h = down - 1;
                        }
                    }
                    for s in self.chain("table-cell", at(c, "style-name").unwrap_or("")) {
                        for (k, v) in &s.cell {
                            match k.as_str() {
                                "background-color" => cell.shade = pkg::hex(v),
                                "vertical-align" => cell.center = v == "middle",
                                k if k.starts_with("border") => row.borders |= v != "none" && !v.starts_with("0") || v.contains("solid"),
                                _ => {}
                            }
                        }
                    }
                    self.blocks(c, &mut cell.body, None, depth + 1);
                }
                col += span;
                let last = row.edges.last().copied().unwrap_or(0);
                row.edges.push(edges.get(col).copied().unwrap_or(last + 1500));
                row.cells.push(cell);
                if col > edges.len() + 60 {
                    break;
                }
            }
            if !row.cells.is_empty() {
                rows.push(row);
            }
        }
        *o += &table(&rows, depth > 0);
    }
}

pub fn convert(p: &mut pkg::Pkg) -> Option<pkg::Pkg> {
    let content = p.text("content.xml")?;
    let styles = p.text("styles.xml").unwrap_or_default();
    let cx = roxmltree::Document::parse(&content).ok()?;
    let sx = roxmltree::Document::parse(&styles).ok();
    let body = dig(cx.root_element(), &["body", "text"])?;
    let mut d = Doc { styles: HashMap::new(), lists: HashMap::new(), pkg: p, out: Out::default(), pics: HashMap::new() };
    if let Some(s) = &sx {
        d.load(s.root_element());
    }
    d.load(cx.root_element());
    d.out.lists = d.lists.values().map(|(id, v)| (*id, v.iter().map(|l| l.0.clone()).collect())).collect();
    // Лист и колонтитулы описаны образцом страницы.
    let mut sheet = Sheet { left: 1134, right: 1134, ..Default::default() };
    let mut refs = String::new();
    if let Some(root) = sx.as_ref().map(|s| s.root_element()) {
        let first = body.descendants().find(|c| is(*c, "p") || is(*c, "h")).and_then(|c| at(c, "style-name"));
        let want = first.and_then(|s| d.styles.get(&("paragraph".into(), s.into()))).and_then(|s| s.page.clone());
        let masters: Vec<Node> = kid(root, "master-styles").map(|m| kids(m, "master-page").collect()).unwrap_or_default();
        let m = masters.iter().find(|m| at(**m, "name") == want.as_deref().or(Some("Standard"))).or(masters.first());
        if let Some(m) = m {
            let l = root.descendants().find(|n| is(*n, "page-layout") && at(*n, "name") == at(*m, "page-layout-name"));
            if let Some(l) = l.and_then(|l| kid(l, "page-layout-properties")) {
                let g = |a: &str, v: i32| at(l, a).and_then(len).unwrap_or(v);
                sheet.w = g("page-width", sheet.w);
                sheet.h = g("page-height", sheet.h);
                sheet.left = g("margin-left", sheet.left);
                sheet.right = g("margin-right", sheet.right);
                sheet.top = g("margin-top", sheet.top);
                sheet.bottom = g("margin-bottom", sheet.bottom);
            }
            for (tag, up) in [("header", true), ("footer", false)] {
                if let Some(h) = kid(*m, tag) {
                    let mut x = String::new();
                    d.blocks(h, &mut x, None, 0);
                    refs += &d.out.story(up, false, &x);
                    // В ODT колонтитул стоит внутри поля, а текст — ниже него.
                    if up {
                        sheet.head = sheet.top;
                        sheet.top += 500;
                    } else {
                        sheet.foot = sheet.bottom;
                        sheet.bottom += 500;
                    }
                }
            }
        }
    }
    let mut o = String::new();
    d.blocks(body, &mut o, None, 0);
    d.out.body = o + &d.out.sect(&sheet, &refs);
    Some(d.out.finish())
}
