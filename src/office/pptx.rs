//! PPTX: слайд с фоном, фигурами, картинками, таблицами и текстом из образцов и макетов.

use std::collections::HashMap;
use std::rc::Rc;

use tiny_skia::{PathBuilder, Pixmap, Transform};

use super::docx::bullet;
use super::draw::{Al, Canvas, Fill, Line, Rgb, Span, Text, decode, round_rect};
use super::pkg::*;

const EMU: f32 = 12700.0;

/// Слайд, макет или образец: разобранный XML живёт рядом со своим текстом.
struct Part {
    xml: String,
    rels: Rels,
}

impl Part {
    fn load(pkg: &mut Pkg, name: &str) -> Option<Part> {
        Some(Part { xml: pkg.text(name)?, rels: pkg.rels(name) })
    }
}

struct Theme {
    colors: HashMap<String, Rgb>,
    /// bg1 → lt1 и так далее.
    map: HashMap<String, String>,
    major: String,
    minor: String,
}

type Col = (Rgb, f32);

impl Theme {
    fn color(&self, n: Node, ph: Option<Rgb>) -> Option<Col> {
        let c = n.children().find(|c| c.is_element())?;
        self.one(c, ph)
    }

    fn one(&self, c: Node, ph: Option<Rgb>) -> Option<Col> {
        let mut rgb = match c.tag_name().name() {
            "srgbClr" => at(c, "val").and_then(hex)?,
            "sysClr" => at(c, "lastClr").and_then(hex).unwrap_or([0, 0, 0]),
            "schemeClr" => {
                let v = at(c, "val")?;
                if v == "phClr" {
                    ph?
                } else {
                    let v = self.map.get(v).map_or(v, |s| s.as_str());
                    *self.colors.get(v)?
                }
            }
            "scrgbClr" => {
                let g = |k| (num(c, k).unwrap_or(0.0) / 100_000.0 * 255.0).clamp(0.0, 255.0) as u8;
                [g("r"), g("g"), g("b")]
            }
            "prstClr" => match at(c, "val")? {
                "white" => [255, 255, 255],
                "red" => [255, 0, 0],
                "green" => [0, 128, 0],
                "blue" => [0, 0, 255],
                "yellow" => [255, 255, 0],
                "gray" | "grey" => [128, 128, 128],
                "orange" => [255, 165, 0],
                _ => [0, 0, 0],
            },
            _ => return None,
        };
        let mut a = 1.0;
        for m in c.children().filter(|m| m.is_element()) {
            let v = num(m, "val").unwrap_or(100_000.0) / 100_000.0;
            let mix = |rgb: Rgb, to: f32, k: f32| rgb.map(|x| (x as f32 * k + to * (1.0 - k)).clamp(0.0, 255.0) as u8);
            match m.tag_name().name() {
                "alpha" => a = v.clamp(0.0, 1.0),
                "tint" => rgb = mix(rgb, 255.0, v),
                "shade" => rgb = mix(rgb, 0.0, v),
                "lumMod" => rgb = lum(rgb, |l| l * v),
                "lumOff" => rgb = lum(rgb, |l| l + v),
                _ => {}
            }
        }
        Some((rgb, a))
    }

    fn font(&self, f: &str) -> String {
        match f {
            _ if f.starts_with("+mj") => self.major.clone(),
            _ if f.starts_with("+mn") => self.minor.clone(),
            _ => f.to_string(),
        }
    }
}

/// Меняет светлоту цвета, сохраняя оттенок.
pub(super) fn lum(c: Rgb, f: impl Fn(f32) -> f32) -> Rgb {
    let [r, g, b] = c.map(|v| v as f32 / 255.0);
    let (hi, lo) = (r.max(g).max(b), r.min(g).min(b));
    let l = (hi + lo) / 2.0;
    let d = hi - lo;
    let s = if d < 1e-5 { 0.0 } else { d / (1.0 - (2.0 * l - 1.0).abs()).max(1e-5) };
    let h = match () {
        _ if d < 1e-5 => 0.0,
        _ if hi == r => ((g - b) / d).rem_euclid(6.0),
        _ if hi == g => (b - r) / d + 2.0,
        _ => (r - g) / d + 4.0,
    };
    let l = f(l).clamp(0.0, 1.0);
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [r, g, b].map(|v| ((v + l - c / 2.0).clamp(0.0, 1.0) * 255.0).round() as u8)
}

#[derive(Debug, Clone, Copy)]
struct Xf {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    rot: f32,
    flip_h: bool,
    flip_v: bool,
}

/// Перевод координат группы в координаты слайда.
#[derive(Debug, Clone, Copy)]
struct Map {
    dx: f32,
    dy: f32,
    sx: f32,
    sy: f32,
}

fn xfrm(n: Node) -> Option<Xf> {
    let o = kid(n, "off")?;
    let e = kid(n, "ext")?;
    let on = |k| matches!(at(n, k), Some("1" | "true"));
    Some(Xf {
        x: num(o, "x")? / EMU,
        y: num(o, "y")? / EMU,
        w: num(e, "cx")? / EMU,
        h: num(e, "cy")? / EMU,
        rot: num(n, "rot").unwrap_or(0.0) / 60_000.0,
        flip_h: on("flipH"),
        flip_v: on("flipV"),
    })
}

#[derive(Debug, Clone, Default)]
struct Lvl {
    al: Option<Al>,
    left: Option<f32>,
    first: Option<f32>,
    bullet: Option<Option<String>>,
    auto: Option<String>,
    before: Option<f32>,
    after: Option<f32>,
    /// Интервал до абзаца в долях кегля.
    before_pct: Option<f32>,
    line: Option<Line>,
    size: Option<f32>,
    bold: Option<bool>,
    italic: Option<bool>,
    under: Option<bool>,
    caps: Option<bool>,
    color: Option<Rgb>,
    font: Option<String>,
    rise: Option<i8>,
}

impl Lvl {
    fn over(&mut self, o: &Lvl) {
        macro_rules! take { ($($f:ident),*) => { $( if o.$f.is_some() { self.$f = o.$f.clone(); } )* } }
        take!(al, left, first, bullet, auto, before, after, before_pct, line, size, bold, italic, under, caps, color, font, rise);
    }

    fn runs(&mut self, r: Node, th: &Theme) {
        self.size = num(r, "sz").map(|s| s / 100.0).or(self.size);
        let f = |k| at(r, k).map(|v| v == "1" || v == "true");
        self.bold = f("b").or(self.bold);
        self.italic = f("i").or(self.italic);
        self.under = at(r, "u").map(|u| u != "none").or(self.under);
        self.rise = num(r, "baseline").map(|v| v.signum() as i8 * (v != 0.0) as i8).or(self.rise);
        self.caps = at(r, "cap").map(|c| c != "none").or(self.caps);
        if let Some(c) = kid(r, "solidFill").and_then(|f| th.color(f, None)) {
            self.color = Some(c.0);
        } else if let Some(g) = kid(r, "gradFill").and_then(|g| find(g, "gs")).and_then(|g| th.color(g, None)) {
            self.color = Some(g.0);
        }
        if let Some(l) = kid(r, "latin").and_then(|l| at(l, "typeface")) {
            self.font = Some(th.font(l));
        }
    }

    fn read(p: Node, th: &Theme) -> Lvl {
        let mut l = Lvl {
            al: at(p, "algn").map(|a| match a {
                "ctr" => Al::Center,
                "r" => Al::Right,
                "just" | "dist" => Al::Justify,
                _ => Al::Left,
            }),
            left: num(p, "marL").map(|v| v / EMU),
            first: num(p, "indent").map(|v| v / EMU),
            ..Default::default()
        };
        for c in p.children().filter(|c| c.is_element()) {
            let pts = || kid(c, "spcPts").and_then(|s| num(s, "val")).map(|v| v / 100.0);
            let pct = || kid(c, "spcPct").and_then(|s| num(s, "val")).map(|v| v / 100_000.0);
            match c.tag_name().name() {
                "buNone" => l.bullet = Some(None),
                "buChar" => l.bullet = Some(at(c, "char").map(|s| s.chars().map(bullet).collect())),
                "buAutoNum" => {
                    l.auto = at(c, "type").map(str::to_string);
                    l.bullet = Some(Some(String::new()));
                }
                "spcBef" => (l.before, l.before_pct) = (pts(), pct()),
                "spcAft" => l.after = pts(),
                "lnSpc" => l.line = pts().map(Line::Exact).or(pct().map(|v| Line::Mul(v.clamp(0.2, 5.0)))),
                "defRPr" => l.runs(c, th),
                _ => {}
            }
        }
        l
    }
}

/// Стили девяти уровней из `lstStyle`, `titleStyle` и подобных.
fn levels(n: Option<Node>, th: &Theme) -> Vec<Lvl> {
    let mut v = vec![Lvl::default(); 9];
    let Some(n) = n else { return v };
    if let Some(d) = kid(n, "defPPr") {
        let d = Lvl::read(d, th);
        v.iter_mut().for_each(|l| l.over(&d));
    }
    for c in n.children().filter(|c| c.is_element()) {
        let name = c.tag_name().name();
        if let Some(i) = name.strip_prefix("lvl").and_then(|s| s.strip_suffix("pPr")).and_then(|s| s.parse::<usize>().ok())
            && let Some(l) = v.get_mut(i.wrapping_sub(1))
        {
            l.over(&Lvl::read(c, th));
        }
    }
    v
}

#[derive(Clone, Copy, PartialEq)]
struct Ph<'a> {
    kind: &'a str,
    idx: Option<&'a str>,
}

fn placeholder<'a>(sp: Node<'a, '_>) -> Option<Ph<'a>> {
    let nv = sp.children().find(|c| c.is_element() && c.tag_name().name().starts_with("nv"))?;
    let p = dig(nv, &["nvPr", "ph"])?;
    Some(Ph { kind: at(p, "type").unwrap_or("body"), idx: at(p, "idx") })
}

/// Фигура-образец для заполнителя: сначала по номеру, потом по виду.
fn matching<'a, 'i>(tree: Option<Node<'a, 'i>>, ph: Ph, by_idx: bool) -> Option<Node<'a, 'i>> {
    let t = tree?;
    let base = |k: &str| match k {
        "ctrTitle" => "title".to_string(),
        "subTitle" | "obj" => "body".to_string(),
        k => k.to_string(),
    };
    let all = || t.children().filter(|s| s.is_element()).filter_map(|s| Some((s, placeholder(s)?)));
    if by_idx
        && ph.idx.is_some()
        && let Some(s) = all().find(|s| s.1.idx == ph.idx)
    {
        return Some(s.0);
    }
    all().find(|s| s.1.kind == ph.kind).or_else(|| all().find(|s| base(s.1.kind) == base(ph.kind))).map(|s| s.0)
}

struct Slide<'a, 'i> {
    layout: Option<Node<'a, 'i>>,
    master: Option<Node<'a, 'i>>,
    /// Стили текста образца: заголовок, основной текст, прочее.
    styles: [Vec<Lvl>; 3],
    default: Vec<Lvl>,
    th: Theme,
    number: usize,
}

struct Out<'p> {
    cv: Canvas,
    t: Text,
    pkg: &'p mut Pkg,
    images: HashMap<String, Option<Rc<Pixmap>>>,
}

impl Out<'_> {
    fn image(&mut self, part: &str) -> Option<Rc<Pixmap>> {
        let pkg = &mut *self.pkg;
        self.images.entry(part.to_string()).or_insert_with(|| pkg.bytes(part).and_then(|b| decode(&b))).clone()
    }
}

enum Paint {
    None,
    Solid(Col),
    Grad(Vec<(f32, Rgb)>, f32),
    Pic(String),
}

fn fill_of(n: Node, th: &Theme, rels: &Rels, ph: Option<Rgb>) -> Option<Paint> {
    for c in n.children().filter(|c| c.is_element()) {
        return Some(match c.tag_name().name() {
            "noFill" => Paint::None,
            "solidFill" => Paint::Solid(th.color(c, ph)?),
            "gradFill" => {
                let mut s: Vec<(f32, Rgb)> = kid(c, "gsLst")
                    .map(|l| kids(l, "gs").filter_map(|g| Some((num(g, "pos")? / 100_000.0, th.color(g, ph)?.0))).collect())
                    .unwrap_or_default();
                s.sort_by(|a, b| a.0.total_cmp(&b.0));
                if s.is_empty() {
                    return None;
                }
                Paint::Grad(s, kid(c, "lin").and_then(|l| num(l, "ang")).unwrap_or(5_400_000.0) / 60_000.0)
            }
            "blipFill" => Paint::Pic(kid(c, "blip").and_then(|b| at(b, "embed")).and_then(|r| rels.get(r))?.target.clone()),
            "pattFill" => Paint::Solid(kid(c, "fgClr").and_then(|f| th.color(f, ph))?),
            _ => continue,
        });
    }
    None
}

/// Контур фигуры в координатах слайда.
fn outline(sp: Node, r: [f32; 4]) -> Option<tiny_skia::Path> {
    let [x, y, w, h] = r;
    let poly = |pts: &[(f32, f32)]| {
        let mut p = PathBuilder::new();
        for (i, (a, b)) in pts.iter().enumerate() {
            let (a, b) = (x + a * w, y + b * h);
            if i == 0 { p.move_to(a, b) } else { p.line_to(a, b) }
        }
        p.close();
        p.finish()
    };
    if let Some(l) = dig(sp, &["custGeom", "pathLst"]) {
        let mut p = PathBuilder::new();
        for path in kids(l, "path") {
            let (pw, ph) = (num(path, "w").unwrap_or(0.0), num(path, "h").unwrap_or(0.0));
            let (kx, ky) = (if pw > 0.0 { w / pw } else { 1.0 / EMU }, if ph > 0.0 { h / ph } else { 1.0 / EMU });
            for c in path.children().filter(|c| c.is_element()) {
                let pt: Vec<(f32, f32)> = kids(c, "pt").filter_map(|q| Some((x + num(q, "x")? * kx, y + num(q, "y")? * ky))).collect();
                match (c.tag_name().name(), pt.as_slice()) {
                    ("moveTo", [a]) => p.move_to(a.0, a.1),
                    ("lnTo", [a]) => p.line_to(a.0, a.1),
                    ("cubicBezTo", [a, b, c]) => p.cubic_to(a.0, a.1, b.0, b.1, c.0, c.1),
                    ("quadBezTo", [a, b]) => p.quad_to(a.0, a.1, b.0, b.1),
                    ("close", _) => p.close(),
                    _ => {}
                }
            }
        }
        if let Some(p) = p.finish() {
            return Some(p);
        }
    }
    let g = kid(sp, "prstGeom");
    let kind = g.and_then(|g| at(g, "prst")).unwrap_or("rect");
    let adj = |d: f32| {
        g.and_then(|g| find(g, "gd"))
            .and_then(|v| at(v, "fmla"))
            .and_then(|f| f.strip_prefix("val "))
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(d)
            / 100_000.0
    };
    match kind {
        "ellipse" | "flowChartConnector" => PathBuilder::from_oval(tiny_skia::Rect::from_xywh(x, y, w.max(0.1), h.max(0.1))?),
        "roundRect" | "flowChartAlternateProcess" => round_rect(r, w.min(h) * adj(16_667.0)),
        "round2SameRect" | "round2DiagRect" | "round1Rect" => round_rect(r, w.min(h) * adj(16_667.0)),
        "flowChartTerminator" => round_rect(r, h / 2.0),
        "triangle" | "flowChartExtract" => poly(&[(0.5, 0.0), (1.0, 1.0), (0.0, 1.0)]),
        "rtTriangle" => poly(&[(0.0, 0.0), (1.0, 1.0), (0.0, 1.0)]),
        "diamond" | "flowChartDecision" => poly(&[(0.5, 0.0), (1.0, 0.5), (0.5, 1.0), (0.0, 0.5)]),
        "parallelogram" => poly(&[(0.25, 0.0), (1.0, 0.0), (0.75, 1.0), (0.0, 1.0)]),
        "trapezoid" => poly(&[(0.25, 0.0), (0.75, 0.0), (1.0, 1.0), (0.0, 1.0)]),
        "hexagon" => poly(&[(0.2, 0.0), (0.8, 0.0), (1.0, 0.5), (0.8, 1.0), (0.2, 1.0), (0.0, 0.5)]),
        "chevron" => {
            let k = (adj(50_000.0) * h / w.max(0.1)).min(1.0);
            poly(&[(0.0, 0.0), (1.0 - k, 0.0), (1.0, 0.5), (1.0 - k, 1.0), (0.0, 1.0), (k, 0.5)])
        }
        "homePlate" => {
            let k = (adj(50_000.0) * h / w.max(0.1)).min(1.0);
            poly(&[(0.0, 0.0), (1.0 - k, 0.0), (1.0, 0.5), (1.0 - k, 1.0), (0.0, 1.0)])
        }
        "rightArrow" => poly(&[(0.0, 0.25), (0.65, 0.25), (0.65, 0.0), (1.0, 0.5), (0.65, 1.0), (0.65, 0.75), (0.0, 0.75)]),
        "leftArrow" => poly(&[(1.0, 0.25), (0.35, 0.25), (0.35, 0.0), (0.0, 0.5), (0.35, 1.0), (0.35, 0.75), (1.0, 0.75)]),
        "downArrow" => poly(&[(0.25, 0.0), (0.75, 0.0), (0.75, 0.6), (1.0, 0.6), (0.5, 1.0), (0.0, 0.6), (0.25, 0.6)]),
        "upArrow" => poly(&[(0.25, 1.0), (0.75, 1.0), (0.75, 0.4), (1.0, 0.4), (0.5, 0.0), (0.0, 0.4), (0.25, 0.4)]),
        "star5" => {
            let p: Vec<(f32, f32)> = (0..10)
                .map(|i| {
                    let a = std::f32::consts::PI * (i as f32 / 5.0 - 0.5);
                    let q = if i % 2 == 0 { 0.5 } else { 0.2 };
                    (0.5 + a.cos() * q, 0.5 + a.sin() * q)
                })
                .collect();
            poly(&p)
        }
        "line" | "straightConnector1" | "bentConnector3" | "curvedConnector3" => {
            let mut p = PathBuilder::new();
            p.move_to(x, y);
            p.line_to(x + w.max(0.01), y + h);
            p.finish()
        }
        _ => round_rect(r, 0.0),
    }
}

impl Slide<'_, '_> {
    fn tree(&self, o: &mut Out, n: Node, rels: &Rels, m: Map, skip_ph: bool, depth: u8) {
        for s in n.children().filter(|c| c.is_element()) {
            let ph = placeholder(s);
            if skip_ph && ph.is_some() {
                continue;
            }
            match s.tag_name().name() {
                "sp" | "cxnSp" | "pic" => self.shape(o, s, ph, rels, m),
                "grpSp" if depth < 12 => {
                    let Some(x) = dig(s, &["grpSpPr", "xfrm"]) else {
                        self.tree(o, s, rels, m, skip_ph, depth + 1);
                        continue;
                    };
                    let g = |k, a| kid(x, k).and_then(|c| num(c, a)).map(|v| v / EMU);
                    let Some(f) = xfrm(x) else { continue };
                    let (cx, cy) = (g("chOff", "x").unwrap_or(f.x), g("chOff", "y").unwrap_or(f.y));
                    let (cw, ch) = (g("chExt", "cx").unwrap_or(f.w), g("chExt", "cy").unwrap_or(f.h));
                    let (kx, ky) = (if cw > 0.0 { f.w / cw } else { 1.0 }, if ch > 0.0 { f.h / ch } else { 1.0 });
                    let m2 = Map { sx: m.sx * kx, sy: m.sy * ky, dx: m.dx + m.sx * (f.x - cx * kx), dy: m.dy + m.sy * (f.y - cy * ky) };
                    self.tree(o, s, rels, m2, skip_ph, depth + 1);
                }
                "graphicFrame" => self.frame(o, s, rels, m),
                "AlternateContent" => {
                    if let Some(c) = kid(s, "Fallback").filter(|f| f.children().any(|c| c.is_element())).or_else(|| kid(s, "Choice")) {
                        self.tree(o, c, rels, m, skip_ph, depth);
                    }
                }
                _ => {}
            }
        }
    }

    fn shape(&self, o: &mut Out, s: Node, ph: Option<Ph>, rels: &Rels, m: Map) {
        let pr = kid(s, "spPr");
        let lay = ph.and_then(|p| matching(self.layout, p, true));
        let mas = ph.and_then(|p| matching(self.master, lay.and_then(placeholder).unwrap_or(p), false));
        let from = |n: Option<Node>| n.and_then(|n| dig(n, &["spPr", "xfrm"])).and_then(xfrm);
        let Some(f) = pr.and_then(|p| kid(p, "xfrm")).and_then(xfrm).or(from(lay)).or(from(mas)) else { return };
        let r = [m.dx + f.x * m.sx, m.dy + f.y * m.sy, f.w * m.sx, f.h * m.sy];
        let (cx, cy) = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        let turn = Transform::from_rotate_at(f.rot, cx, cy);
        let flip = |t: Transform| {
            let (a, b) = (if f.flip_h { -1.0 } else { 1.0 }, if f.flip_v { -1.0 } else { 1.0 });
            t.pre_translate(cx, cy).pre_scale(a, b).pre_translate(-cx, -cy)
        };
        let geom = pr.filter(|p| kid(*p, "prstGeom").is_some() || kid(*p, "custGeom").is_some());
        let geom = geom.or_else(|| lay.and_then(|l| kid(l, "spPr"))).or(pr);
        let path = geom.and_then(|g| outline(g, r));
        let style = kid(s, "style");
        let sref = |k| style.and_then(|s| kid(s, k)).filter(|x| at(*x, "idx") != Some("0")).and_then(|x| self.th.color(x, None));
        let is_line = is(s, "cxnSp") || geom.and_then(|g| kid(g, "prstGeom")).and_then(|g| at(g, "prst")).is_some_and(|p| p == "line");
        // Заливка: своя, из стиля, из макета.
        let mut fill = pr.and_then(|p| fill_of(p, &self.th, rels, None));
        if fill.is_none() {
            fill = sref("fillRef").map(Paint::Solid);
        }
        for up in [lay, mas].into_iter().flatten() {
            if fill.is_none() {
                fill = kid(up, "spPr").and_then(|p| fill_of(p, &self.th, &Rels::new(), None));
            }
        }
        let ln = pr.and_then(|p| kid(p, "ln")).or_else(|| lay.and_then(|l| dig(l, &["spPr", "ln"])));
        let line = match ln.map(|l| (l, fill_of(l, &self.th, rels, None))) {
            Some((_, Some(Paint::None))) => None,
            Some((l, Some(Paint::Solid(c)))) => Some((c.0, num(l, "w").unwrap_or(9525.0) / EMU, c.1)),
            Some((l, _)) => sref("lnRef").map(|c| (c.0, num(l, "w").unwrap_or(12700.0) / EMU, c.1)),
            None => sref("lnRef").map(|c| (c.0, 1.0, c.1)),
        };
        if let Some(p) = &path {
            let t = flip(turn);
            match (is_line, &fill) {
                (false, Some(Paint::Solid(c))) => o.cv.path(p, Some(&Fill::Solid(c.0, c.1)), None, t),
                (false, Some(Paint::Grad(g, a))) => o.cv.path(p, Some(&Fill::Linear(g, *a)), None, t),
                (false, Some(Paint::Pic(i))) => {
                    if let Some(i) = o.image(i) {
                        o.cv.image(&i, r, [0.0; 4], Some(p), t);
                    }
                }
                _ => {}
            }
            if is(s, "pic") {
                let b = kid(s, "blipFill");
                let part = b.and_then(|b| kid(b, "blip")).and_then(|b| at(b, "embed")).and_then(|e| rels.get(e));
                let img = part.and_then(|x| o.image(&x.target));
                let c = b.and_then(|b| kid(b, "srcRect"));
                let g = |k| c.and_then(|c| num(c, k)).unwrap_or(0.0) / 100_000.0;
                match img {
                    Some(i) => o.cv.image(&i, r, [g("l"), g("t"), g("r"), g("b")], Some(p), t),
                    None => o.cv.path(p, Some(&Fill::Solid([232, 234, 238], 1.0)), None, t),
                }
            }
            if line.is_some() {
                o.cv.path(p, None, line, t);
            }
        }
        let Some(tb) = kid(s, "txBody") else { return };
        // Пустые заполнители («Заголовок слайда») в показе не видны.
        if !tb.descendants().any(|d| is(d, "t") || is(d, "fld")) {
            return;
        }
        let kind = ph.map_or("", |p| p.kind);
        let group = match kind {
            "title" | "ctrTitle" => 0,
            "" | "dt" | "ftr" | "sldNum" => 2,
            _ => 1,
        };
        let mut lv = self.default.clone();
        let mut add = |v: &[Lvl]| lv.iter_mut().zip(v).for_each(|(a, b)| a.over(b));
        add(&self.styles[group]);
        for up in [mas, lay].into_iter().flatten() {
            add(&levels(dig(up, &["txBody", "lstStyle"]), &self.th));
        }
        if let Some(c) = style.and_then(|s| kid(s, "fontRef")).and_then(|x| self.th.color(x, None)) {
            add(&vec![Lvl { color: Some(c.0), ..Default::default() }; 9]);
        }
        add(&levels(kid(tb, "lstStyle"), &self.th));
        let bodies: Vec<Node> = [Some(tb), lay.and_then(|l| kid(l, "txBody")), mas.and_then(|m| kid(m, "txBody"))]
            .into_iter()
            .flatten()
            .filter_map(|b| kid(b, "bodyPr"))
            .collect();
        if turn.is_identity() {
            self.text(o, tb, &bodies, &lv, r);
        } else if let Some(l) = o.cv.layer() {
            let keep = std::mem::replace(&mut o.cv, l);
            self.text(o, tb, &bodies, &lv, r);
            let l = std::mem::replace(&mut o.cv, keep);
            o.cv.put(&l, turn);
        }
    }

    /// Текст в рамке. Возвращает высоту, которую он занял.
    fn text(&self, o: &mut Out, tb: Node, bodies: &[Node], lv: &[Lvl], r: [f32; 4]) -> f32 {
        let attr = |k: &str| bodies.iter().find_map(|b| at(*b, k));
        let inset = |k, d: f32| attr(k).and_then(|v| v.parse::<f32>().ok()).map_or(d, |v| v / EMU);
        let (l, t, rr, b) = (inset("lIns", 7.2), inset("tIns", 3.6), inset("rIns", 7.2), inset("bIns", 3.6));
        let auto = bodies.first().and_then(|b| kid(*b, "normAutofit"));
        let k = auto.and_then(|a| num(a, "fontScale")).map_or(1.0, |v| v / 100_000.0);
        let cut = auto.and_then(|a| num(a, "lnSpcReduction")).map_or(0.0, |v| v / 100_000.0);
        let wrap = attr("wrap") != Some("none");
        let w = if wrap { (r[2] - l - rr).max(8.0) } else { 4000.0 };
        let mut count = [0u32; 9];
        let mut done = Vec::new();
        let mut y = 0.0;
        for p in kids(tb, "p") {
            let pp = kid(p, "pPr");
            let i = pp.and_then(|p| num(p, "lvl")).unwrap_or(0.0).clamp(0.0, 8.0) as usize;
            let mut s = lv.get(i).cloned().unwrap_or_default();
            if let Some(p) = pp {
                s.over(&Lvl::read(p, &self.th));
            }
            let mut spans = Vec::new();
            let span = |s: &Lvl, text: String| Span {
                text: if s.caps == Some(true) { text.to_uppercase() } else { text },
                font: s.font.clone().unwrap_or_else(|| self.th.minor.clone()),
                size: (s.size.unwrap_or(18.0) * k).clamp(1.0, 600.0),
                bold: s.bold.unwrap_or(false),
                italic: s.italic.unwrap_or(false),
                underline: s.under.unwrap_or(false),
                color: s.color.unwrap_or([0, 0, 0]),
                rise: s.rise.unwrap_or(0),
                ..Default::default()
            };
            for c in p.children().filter(|c| c.is_element()) {
                let mut q = s.clone();
                if let Some(rp) = kid(c, "rPr") {
                    q.runs(rp, &self.th);
                    if let Some(h) = kid(rp, "hlinkClick")
                        && at(h, "action").is_none()
                        && kid(rp, "solidFill").is_none()
                    {
                        q.under = Some(true);
                        q.color = self.th.colors.get("hlink").copied().or(q.color);
                    }
                }
                let t = || kid(c, "t").and_then(|t| t.text()).unwrap_or("").to_string();
                match c.tag_name().name() {
                    "r" => spans.push(span(&q, t())),
                    "br" => spans.push(span(&q, "\n".into())),
                    "fld" => spans.push(span(&q, if at(c, "type") == Some("slidenum") { self.number.to_string() } else { t() })),
                    _ => {}
                }
            }
            let empty = spans.iter().all(|s| s.text.trim().is_empty());
            if spans.is_empty() {
                let mut q = s.clone();
                if let Some(e) = kid(p, "endParaRPr") {
                    q.runs(e, &self.th);
                }
                spans.push(span(&q, String::new()));
            }
            let line = match s.line.unwrap_or(Line::Mul(1.0)) {
                Line::Mul(m) => Line::Mul((m - cut).max(0.3)),
                x => x,
            };
            let left = s.left.unwrap_or(0.0).clamp(0.0, w * 0.7);
            let first = s.first.unwrap_or(0.0);
            let mut mark = None;
            if !empty && let Some(Some(b)) = &s.bullet {
                for c in &mut count[i + 1..] {
                    *c = 0;
                }
                count[i] += 1;
                let txt = match &s.auto {
                    Some(a) if b.is_empty() => {
                        let v = count[i];
                        let c = |base: u8| ((base + ((v - 1) % 26) as u8) as char).to_string();
                        let n = match () {
                            _ if a.starts_with("alphaLc") => c(b'a'),
                            _ if a.starts_with("alphaUc") => c(b'A'),
                            _ => v.to_string(),
                        };
                        if a.ends_with("ParenR") { format!("{n})") } else { format!("{n}.") }
                    }
                    _ => b.clone(),
                };
                let mut m = span(&s, txt);
                m.color = spans.first().map_or(m.color, |s| s.color);
                m.size = spans.first().map_or(m.size, |s| s.size);
                m.underline = false;
                mark = Some((o.t.shape(&[m], Al::Left, 0.0, 200.0, line), (left + first).max(0.0)));
            } else if s.bullet == Some(None) {
                count[i] = 0;
            }
            let lead = if mark.is_none() { first.max(0.0) } else { 0.0 };
            let size = spans.first().map_or(18.0, |s| s.size);
            let sh = o.t.shape(&spans, s.al.unwrap_or_default(), lead, w - left, line);
            if !done.is_empty() {
                y += s.before.or(s.before_pct.map(|p| p * size)).unwrap_or(0.0) * k;
            }
            let h = sh.height();
            done.push((sh, left, mark, y));
            y += h + s.after.unwrap_or(0.0) * k;
        }
        let top = match attr("anchor") {
            Some("ctr") => r[1] + t + (r[3] - t - b - y) / 2.0,
            Some("b") => r[1] + r[3] - b - y,
            _ => r[1] + t,
        };
        // Без переноса текст строится от рамки по выравниванию.
        let x0 = r[0] + l;
        for (sh, left, mark, py) in &done {
            let shift = if wrap { 0.0 } else { (r[2] - l - rr - w) / 2.0 * if sh.width > w - 1.0 { 1.0 } else { 0.0 } };
            if let Some((m, mx)) = mark {
                o.t.line(&mut o.cv, m, 0, x0 + mx, top + py);
            }
            o.t.block(&mut o.cv, sh, x0 + left + shift, top + py);
        }
        y + t + b
    }

    fn frame(&self, o: &mut Out, s: Node, rels: &Rels, m: Map) {
        let Some(f) = kid(s, "xfrm").and_then(xfrm) else { return };
        let (x, y) = (m.dx + f.x * m.sx, m.dy + f.y * m.sy);
        let Some(d) = dig(s, &["graphic", "graphicData"]) else { return };
        if let Some(t) = kid(d, "tbl") {
            return self.table(o, t, rels, x, y);
        }
        let r = [x, y, f.w * m.sx, f.h * m.sy];
        // SmartArt хранит готовый рисунок отдельной частью.
        if at(d, "uri").is_some_and(|u| u.ends_with("diagram")) {
            let part = rels.values().find(|r| r.kind == "diagramDrawing").map(|r| r.target.clone());
            if let Some(p) = part.and_then(|p| Part::load(o.pkg, &p))
                && let Ok(x) = roxmltree::Document::parse(&p.xml)
                && let Some(t) = kid(x.root_element(), "spTree")
            {
                return self.tree(o, t, &p.rels, Map { dx: r[0], dy: r[1], sx: m.sx, sy: m.sy }, false, 0);
            }
        }
        let name = if at(d, "uri").is_some_and(|u| u.contains("chart")) { "Диаграмма" } else { "Вложенный объект" };
        if let Some(p) = round_rect(r, 4.0) {
            o.cv.path(&p, Some(&Fill::Solid([240, 242, 245], 1.0)), Some(([200, 204, 210], 0.75, 1.0)), Transform::identity());
        }
        let sh = o.t.shape(
            &[Span { text: name.into(), size: 14.0, color: [120, 126, 134], ..Default::default() }],
            Al::Center,
            0.0,
            r[2],
            Line::Mul(1.0),
        );
        o.t.block(&mut o.cv, &sh, r[0], r[1] + r[3] / 2.0 - 9.0);
    }

    fn table(&self, o: &mut Out, t: Node, rels: &Rels, x: f32, mut y: f32) {
        let ws: Vec<f32> =
            kid(t, "tblGrid").map(|g| kids(g, "gridCol").map(|c| num(c, "w").unwrap_or(0.0) / EMU).collect()).unwrap_or_default();
        let pr = kid(t, "tblPr");
        let on = |k| pr.and_then(|p| at(p, k)) == Some("1");
        let styled = pr.and_then(|p| kid(p, "tableStyleId")).is_some();
        let accent = *self.th.colors.get("accent1").unwrap_or(&[79, 129, 189]);
        let pale = |k: f32| accent.map(|c| (c as f32 * k + 255.0 * (1.0 - k)) as u8);
        for (ri, tr) in kids(t, "tr").enumerate() {
            let mut h = num(tr, "h").unwrap_or(0.0) / EMU;
            let head = ri == 0 && on("firstRow") && styled;
            let mut lv = self.default.clone();
            if head {
                lv.iter_mut().for_each(|l| (l.bold, l.color) = (Some(true), Some([255, 255, 255])));
            }
            let mut cells = Vec::new();
            let mut cx = x;
            for (ci, c) in kids(tr, "tc").enumerate() {
                let span = num(c, "gridSpan").unwrap_or(1.0).max(1.0) as usize;
                let w: f32 = ws.iter().skip(ci).take(span).sum();
                let hidden = at(c, "hMerge").is_some() || at(c, "vMerge").is_some();
                let fill = kid(c, "tcPr").and_then(|p| fill_of(p, &self.th, rels, None));
                if !hidden {
                    if let Some(tb) = kid(c, "txBody") {
                        // Высоту строки узнаём, нарисовав текст за пределами слайда.
                        h = h.max(self.text(o, tb, &[], &lv, [-9000.0, -9000.0, w, 0.0]));
                    }
                    cells.push((c, cx, w, fill));
                }
                cx += ws.get(ci).copied().unwrap_or(0.0);
            }
            for (c, cx, w, fill) in cells {
                let col = match fill {
                    Some(Paint::Solid(c)) => Some(c.0),
                    Some(_) => None,
                    None if head => Some(accent),
                    None if styled && on("bandRow") => Some(pale(if ri % 2 == 1 { 0.35 } else { 0.17 })),
                    None => None,
                };
                if let Some(c) = col {
                    o.cv.rect(cx, y, w, h, c);
                }
                let lc = if styled { [255, 255, 255] } else { [120, 120, 120] };
                for (a, b, cw, ch) in [(cx, y, w, 0.7), (cx, y + h, w, 0.7), (cx, y, 0.7, h), (cx + w, y, 0.7, h)] {
                    o.cv.rect(a, b, cw, ch, lc);
                }
                if let Some(tb) = kid(c, "txBody") {
                    let body: Vec<Node> = kid(c, "tcPr").into_iter().collect();
                    self.text(o, tb, &body, &lv, [cx, y, w, h]);
                }
            }
            y += h;
        }
    }
}

fn background(o: &mut Out, n: Option<Node>, th: &Theme, rels: &Rels, size: (f32, f32)) -> bool {
    let Some(bg) = n.and_then(|n| dig(n, &["cSld", "bg"])) else { return false };
    let f = match kid(bg, "bgPr") {
        Some(p) => fill_of(p, th, rels, None),
        None => kid(bg, "bgRef").and_then(|r| th.color(r, None)).map(Paint::Solid),
    };
    let r = [0.0, 0.0, size.0, size.1];
    let Some(p) = round_rect(r, 0.0) else { return false };
    let id = Transform::identity();
    match f {
        Some(Paint::Solid(c)) => o.cv.path(&p, Some(&Fill::Solid(c.0, 1.0)), None, id),
        Some(Paint::Grad(g, a)) => o.cv.path(&p, Some(&Fill::Linear(&g, a)), None, id),
        Some(Paint::Pic(i)) => match o.image(&i) {
            Some(i) => o.cv.image(&i, r, [0.0; 4], None, id),
            None => return false,
        },
        _ => return false,
    }
    true
}

pub fn render(pkg: &mut Pkg, page: usize, max: f32) -> Option<super::Page> {
    let root = pkg.rels("").into_iter().map(|r| r.1).find(|r| r.kind == "officeDocument").map(|r| r.target);
    let main = Part::load(pkg, &root.unwrap_or_else(|| "ppt/presentation.xml".into()))?;
    let mx = roxmltree::Document::parse(&main.xml).ok()?;
    let mr = mx.root_element();
    let size = kid(mr, "sldSz").and_then(|s| Some((num(s, "cx")? / EMU, num(s, "cy")? / EMU))).unwrap_or((960.0, 540.0));
    let ids: Vec<String> = kid(mr, "sldIdLst")
        .map(|l| kids(l, "sldId").filter_map(|s| Some(main.rels.get(rid(s)?)?.target.clone())).collect())
        .unwrap_or_default();
    let slide = Part::load(pkg, ids.get(page)?)?;
    let sx = roxmltree::Document::parse(&slide.xml).ok()?;
    let layout = of_kind(&slide.rels, "slideLayout").map(str::to_string).and_then(|p| Part::load(pkg, &p));
    let lx = layout.as_ref().and_then(|p| roxmltree::Document::parse(&p.xml).ok());
    let master = layout.as_ref().and_then(|l| of_kind(&l.rels, "slideMaster")).map(str::to_string).and_then(|p| Part::load(pkg, &p));
    let ax = master.as_ref().and_then(|p| roxmltree::Document::parse(&p.xml).ok());
    let mut th = Theme { colors: HashMap::new(), map: HashMap::new(), major: "Calibri".into(), minor: "Calibri".into() };
    if let Some(x) = master.as_ref().and_then(|m| of_kind(&m.rels, "theme")).map(str::to_string).and_then(|p| pkg.text(&p))
        && let Ok(t) = roxmltree::Document::parse(&x)
    {
        let r = t.root_element();
        if let Some(c) = find(r, "clrScheme") {
            for n in c.children().filter(|n| n.is_element()) {
                if let Some(v) = th.color(n, None) {
                    th.colors.insert(n.tag_name().name().to_string(), v.0);
                }
            }
        }
        let face = |k| find(r, k).and_then(|f| kid(f, "latin")).and_then(|l| at(l, "typeface")).filter(|s| !s.is_empty());
        th.major = face("majorFont").unwrap_or("Calibri").to_string();
        th.minor = face("minorFont").unwrap_or("Calibri").to_string();
    }
    for (a, b) in [("bg1", "lt1"), ("tx1", "dk1"), ("bg2", "lt2"), ("tx2", "dk2")] {
        th.map.insert(a.into(), b.into());
    }
    let over = [
        ax.as_ref().and_then(|x| kid(x.root_element(), "clrMap")),
        lx.as_ref().and_then(|x| dig(x.root_element(), &["clrMapOvr", "overrideClrMapping"])),
        dig(sx.root_element(), &["clrMapOvr", "overrideClrMapping"]),
    ];
    for m in over.into_iter().flatten() {
        for a in m.attributes() {
            th.map.insert(a.name().to_string(), a.value().to_string());
        }
    }
    let base = Lvl { size: Some(18.0), color: th.map.get("tx1").and_then(|c| th.colors.get(c)).copied(), ..Default::default() };
    let mut default = vec![base; 9];
    for (a, b) in default.iter_mut().zip(levels(kid(mr, "defaultTextStyle"), &th)) {
        a.over(&b);
    }
    let ts = ax.as_ref().and_then(|x| kid(x.root_element(), "txStyles"));
    let styles = ["titleStyle", "bodyStyle", "otherStyle"].map(|k| levels(ts.and_then(|t| kid(t, k)), &th));
    let mut o = Out { cv: Canvas::new(size.0, size.1, max)?, t: Text::new(), pkg, images: HashMap::new() };
    let (sr, lr, ar) = (sx.root_element(), lx.as_ref().map(|x| x.root_element()), ax.as_ref().map(|x| x.root_element()));
    let none = Rels::new();
    let (lrel, arel) = (layout.as_ref().map_or(&none, |l| &l.rels), master.as_ref().map_or(&none, |m| &m.rels));
    if !background(&mut o, Some(sr), &th, &slide.rels, size) && !background(&mut o, lr, &th, lrel, size) {
        background(&mut o, ar, &th, arel, size);
    }
    let tree = |n: Option<Node<'_, '_>>| n.is_some();
    let _ = tree;
    let sl = Slide {
        layout: lr.and_then(|r| dig(r, &["cSld", "spTree"])),
        master: ar.and_then(|r| dig(r, &["cSld", "spTree"])),
        styles,
        default,
        th,
        number: page + 1,
    };
    let id = Map { dx: 0.0, dy: 0.0, sx: 1.0, sy: 1.0 };
    // Украшения образца и макета рисуются под содержимым слайда.
    let show = |n: Option<Node>| n.is_some_and(|n| at(n, "showMasterSp") != Some("0"));
    if show(Some(sr)) {
        if show(lr)
            && let Some(t) = sl.master
        {
            sl.tree(&mut o, t, arel, id, true, 0);
        }
        if let Some(t) = sl.layout {
            sl.tree(&mut o, t, lrel, id, true, 0);
        }
    }
    if let Some(t) = dig(sr, &["cSld", "spTree"]) {
        sl.tree(&mut o, t, &slide.rels, id, false, 0);
    }
    Some(o.cv.into_page(ids.len()))
}
