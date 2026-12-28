//! RTF: текст с оформлением, таблицы и картинки.

use std::collections::HashMap;

use super::legacy::*;
use super::pkg::Pkg;

#[derive(Clone, Copy, PartialEq)]
enum Dest {
    Text,
    Skip,
    Fonts,
    Colors,
    Pict,
    /// Команда поля: важны только номера страниц.
    Field,
    Header(bool, bool),
}

#[derive(Clone)]
struct State {
    run: Run,
    par: Par,
    dest: Dest,
    table: bool,
    uc: usize,
    cyr: bool,
    /// Готовый номер или маркер списка.
    mark: bool,
}

#[derive(Default)]
struct Pict {
    hex: Vec<u8>,
    ok: bool,
    w: f32,
    h: f32,
    k: (f32, f32),
}

#[derive(Clone, Default)]
struct CellDef {
    edge: i32,
    shade: Option<[u8; 3]>,
    merged: bool,
    restart: bool,
}

pub fn convert(b: &[u8]) -> Option<Pkg> {
    let mut out = Out::default();
    let mut sheet = Sheet { left: 1800, right: 1800, top: 1440, bottom: 1440, w: 12240, h: 15840, ..Default::default() };
    let mut fonts: HashMap<i32, (String, bool)> = HashMap::new();
    let mut colors: Vec<Option<[u8; 3]>> = Vec::new();
    let mut rgb = [0u8; 3];
    let mut any = false;
    let mut font_id = 0;
    let mut font_name = String::new();
    let mut font_cyr = false;
    let base = Run { size: 12.0, ..Default::default() };
    let mut st = State { run: base.clone(), par: Par::default(), dest: Dest::Text, table: false, uc: 1, cyr: false, mark: false };
    let mut stack: Vec<State> = Vec::new();
    let mut ansi_cyr = false;
    let mut pict = Pict::default();
    let (mut body, mut para) = (String::new(), String::new());
    let mut saved: Vec<(usize, Dest, String, String)> = Vec::new();
    let mut refs = String::new();
    let mut buf = String::new();
    let (mut code, mut numbered) = (String::new(), false);
    let (mut rows, mut cells, mut cell): (Vec<Row>, Vec<String>, String) = Default::default();
    let mut defs: Vec<CellDef> = Vec::new();
    let mut def = CellDef::default();
    let (mut left, mut height, mut borders) = (0, 0, false);
    let mut skip = 0usize;
    let mut hi: Option<u32> = None;
    let mut i = 0;

    macro_rules! flush {
        () => {
            if !buf.is_empty() {
                para += &text_run(&st.run, &buf);
                buf.clear();
            }
        };
    }
    macro_rules! end_par {
        () => {{
            flush!();
            let p = format!("<p>{}{}</p>", st.par.xml(&st.run.xml()), std::mem::take(&mut para));
            if st.table {
                cell += &p;
            } else {
                if !rows.is_empty() {
                    body += &table(&std::mem::take(&mut rows), false);
                }
                body += &p;
            }
        }};
    }
    while i < b.len() {
        let c = b[i];
        i += 1;
        match c {
            b'{' => {
                flush!();
                if stack.len() > 400 {
                    return None;
                }
                stack.push(st.clone());
            }
            b'}' => {
                flush!();
                if st.dest == Dest::Pict && stack.last().is_none_or(|s| s.dest != Dest::Pict) {
                    let p = std::mem::take(&mut pict);
                    let id = out.picture(if p.ok { p.hex } else { Vec::new() });
                    if p.w > 0.0 && p.h > 0.0 {
                        para += &pic_run(&id, p.w * p.k.0 / 20.0, p.h * p.k.1 / 20.0);
                    }
                }
                if st.dest == Dest::Field && stack.last().is_none_or(|s| s.dest != Dest::Field) {
                    let c = std::mem::take(&mut code);
                    let f = c.split_whitespace().next().unwrap_or("");
                    numbered = matches!(f, "PAGE" | "NUMPAGES");
                    if numbered {
                        para += &format!("<r>{}<instrText> {f} </instrText></r><r><fldChar fldCharType=\"end\"/></r>", st.run.xml());
                    }
                }
                let Some(s) = stack.pop() else { break };
                // Закрылся колонтитул — возвращаемся к основному тексту.
                if let Dest::Header(up, first) = st.dest
                    && saved.last().is_some_and(|x| x.0 == stack.len())
                    && let Some((_, _, b0, p0)) = saved.pop()
                {
                    if !para.is_empty() {
                        body += &format!("<p>{}{}</p>", st.par.xml(""), std::mem::take(&mut para));
                    }
                    let h = std::mem::replace(&mut body, b0);
                    para = p0;
                    refs += &out.story(up, first, &h);
                }
                st = s;
            }
            b'\\' => {
                let Some(&n) = b.get(i) else { break };
                if !n.is_ascii_alphabetic() {
                    i += 1;
                    if skip > 0 && n == b'\'' {
                        skip -= 1;
                        i += 2;
                        continue;
                    }
                    match n {
                        b'\'' => {
                            let v = b.get(i..i + 2).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
                            i += 2;
                            if let Some(v) = v {
                                let ch = if st.cyr || ansi_cyr { cp1251(v) } else { cp1252(v) };
                                match st.dest {
                                    Dest::Text | Dest::Header(..) => buf.push(ch),
                                    Dest::Fonts => font_name.push(ch),
                                    _ => {}
                                }
                            }
                        }
                        b'~' => buf.push('\u{A0}'),
                        b'_' => buf.push('\u{2011}'),
                        b'*' => st.dest = Dest::Skip,
                        b'\\' | b'{' | b'}' if matches!(st.dest, Dest::Text | Dest::Header(..)) => buf.push(n as char),
                        b'\n' | b'\r' if matches!(st.dest, Dest::Text | Dest::Header(..)) => end_par!(),
                        _ => {}
                    }
                    continue;
                }
                let from = i;
                while b.get(i).is_some_and(|c| c.is_ascii_alphabetic()) && i - from < 40 {
                    i += 1;
                }
                let word = std::str::from_utf8(&b[from..i]).unwrap_or("");
                let nfrom = i;
                if b.get(i) == Some(&b'-') {
                    i += 1;
                }
                while b.get(i).is_some_and(|c| c.is_ascii_digit()) && i - nfrom < 12 {
                    i += 1;
                }
                let num = std::str::from_utf8(&b[nfrom..i])
                    .ok()
                    .and_then(|s| s.parse::<i64>().ok())
                    .map(|v| v.clamp(-0x7FFF_FFFF, 0x7FFF_FFFF) as i32);
                if b.get(i) == Some(&b' ') {
                    i += 1;
                }
                let v = num.unwrap_or(0);
                let on = num != Some(0);
                if word == "bin" {
                    i = i.saturating_add(v.max(0) as usize);
                    continue;
                }
                match st.dest {
                    Dest::Skip => {
                        // Картинки в новом виде лежат внутри «необязательной» группы.
                        if word == "fldinst" {
                            st.dest = Dest::Field;
                            code.clear();
                        }
                        if word == "shppict" {
                            st.dest = stack.last().map_or(Dest::Text, |s| s.dest);
                        }
                        continue;
                    }
                    Dest::Fonts => {
                        match word {
                            "f" => {
                                font_id = v;
                                font_name.clear();
                                font_cyr = false;
                            }
                            "fcharset" => font_cyr = v == 204,
                            "panose" | "falt" => st.dest = Dest::Skip,
                            _ => {}
                        }
                        continue;
                    }
                    Dest::Colors => {
                        any = true;
                        match word {
                            "red" => rgb[0] = v as u8,
                            "green" => rgb[1] = v as u8,
                            "blue" => rgb[2] = v as u8,
                            _ => {}
                        }
                        continue;
                    }
                    Dest::Pict => {
                        match word {
                            "pngblip" | "jpegblip" => pict.ok = true,
                            "picwgoal" => pict.w = v as f32,
                            "pichgoal" => pict.h = v as f32,
                            "picscalex" => pict.k.0 = v as f32 / 100.0,
                            "picscaley" => pict.k.1 = v as f32 / 100.0,
                            "blipuid" | "picprop" => st.dest = Dest::Skip,
                            _ => {}
                        }
                        continue;
                    }
                    _ => {}
                }
                if !matches!(word, "u") {
                    // Оформление меняется — дописываем уже набранный текст прежним.
                    if !matches!(
                        word,
                        "tab" | "line" | "emdash" | "endash" | "bullet" | "lquote" | "rquote" | "ldblquote" | "rdblquote" | "page" | "lang"
                    ) {
                        flush!();
                    }
                }
                match word {
                    "fonttbl" => st.dest = Dest::Fonts,
                    "colortbl" => st.dest = Dest::Colors,
                    "stylesheet" | "info" | "nonshppict" | "footnote" | "object" | "nesttableprops" | "themedata" | "datastore"
                    | "listtable" | "listoverridetable" | "xe" | "tc" | "bkmkstart" | "bkmkend" | "shpinst" | "annotation" | "headerl"
                    | "footerl" => st.dest = Dest::Skip,
                    "fldinst" => {
                        st.dest = Dest::Field;
                        code.clear();
                    }
                    // Номер страницы уже подставлен — старый результат не нужен.
                    "fldrslt" if std::mem::take(&mut numbered) => st.dest = Dest::Skip,
                    "listtext" | "pntext" => st.mark = true,
                    "pict" => {
                        st.dest = Dest::Pict;
                        pict = Pict { k: (1.0, 1.0), ..Default::default() };
                    }
                    "header" | "headerr" | "headerf" | "footer" | "footerr" | "footerf" => {
                        let d = Dest::Header(word.starts_with('h'), word.ends_with('f'));
                        st.dest = d;
                        saved.push((stack.len().saturating_sub(1), d, std::mem::take(&mut body), std::mem::take(&mut para)));
                    }
                    "ansicpg" => ansi_cyr = v == 1251,
                    "u" => {
                        let mut u = v as i16 as u16 as u32;
                        skip = st.uc;
                        if (0xD800..0xDC00).contains(&u) {
                            hi = Some(u);
                            continue;
                        }
                        if let Some(h) = hi.take()
                            && (0xDC00..0xE000).contains(&u)
                        {
                            u = 0x10000 + ((h - 0xD800) << 10) + (u - 0xDC00);
                        }
                        buf.extend(char::from_u32(u).map(super::docx::bullet));
                        continue;
                    }
                    "uc" => st.uc = v.clamp(0, 8) as usize,
                    "par" => end_par!(),
                    "sect" => {
                        end_par!();
                        body += "<p><r><br type=\"page\"/></r></p>";
                    }
                    "tab" => buf.push_str(if st.mark { "\u{A0}\u{A0}" } else { "\t" }),
                    "line" => buf.push('\n'),
                    "page" => buf.push('\u{C}'),
                    "emdash" => buf.push('—'),
                    "endash" => buf.push('–'),
                    "bullet" => buf.push('•'),
                    "lquote" => buf.push('‘'),
                    "rquote" => buf.push('’'),
                    "ldblquote" => buf.push('“'),
                    "rdblquote" => buf.push('”'),
                    "chpgn" => para += "<r><instrText> PAGE </instrText></r><r><fldChar fldCharType=\"end\"/></r>",
                    "pard" => {
                        st.par = Par::default();
                        st.table = false;
                    }
                    "plain" => {
                        st.run = base.clone();
                        st.cyr = false;
                    }
                    "ql" => st.par.al = 0,
                    "qc" => st.par.al = 1,
                    "qr" => st.par.al = 2,
                    "qj" => st.par.al = 3,
                    "li" | "lin" => st.par.left = v,
                    "ri" | "rin" => st.par.right = v,
                    "fi" => st.par.first = v,
                    "sb" => st.par.before = v,
                    "sa" => st.par.after = v,
                    "pagebb" => st.par.new_page = on,
                    "sl" => {
                        st.par.gap = match v {
                            0 => Gap::Single,
                            v if v < 0 => Gap::Exact(-v),
                            v => Gap::AtLeast(v),
                        }
                    }
                    "slmult" if v == 1 => {
                        if let Gap::AtLeast(x) = st.par.gap {
                            st.par.gap = Gap::Mul(x as f32 / 240.0);
                        }
                    }
                    "b" => st.run.bold = on,
                    "i" => st.run.italic = on,
                    "ul" | "uld" | "uldb" | "ulw" => st.run.underline = on,
                    "ulnone" => st.run.underline = false,
                    "strike" => st.run.strike = on,
                    "caps" | "scaps" => st.run.caps = on,
                    "v" => st.run.hidden = on,
                    "super" => st.run.rise = on as i8,
                    "sub" => st.run.rise = -(on as i8),
                    "nosupersub" => st.run.rise = 0,
                    "fs" => st.run.size = (v as f32 / 2.0).clamp(1.0, 400.0),
                    "f" => {
                        if let Some((n, cyr)) = fonts.get(&v) {
                            st.run.font = n.clone();
                            st.cyr = *cyr;
                        }
                    }
                    "cf" => st.run.color = colors.get(v.max(0) as usize).copied().flatten(),
                    "highlight" | "cb" | "chcbpat" => st.run.back = colors.get(v.max(0) as usize).copied().flatten(),
                    "cbpat" => st.par.shade = colors.get(v.max(0) as usize).copied().flatten(),
                    "intbl" => st.table = true,
                    "trowd" => {
                        defs.clear();
                        def = CellDef::default();
                        (left, height, borders) = (0, 0, false);
                    }
                    "trleft" => left = v,
                    "trrh" => height = v,
                    "clvmgf" => def.restart = true,
                    "clvmrg" => def.merged = true,
                    "clcbpat" => def.shade = colors.get(v.max(0) as usize).copied().flatten(),
                    "brdrs" | "brdrth" | "brdrdb" if !st.table => borders = true,
                    "cellx" => {
                        def.edge = v;
                        if defs.len() < 64 {
                            defs.push(std::mem::take(&mut def));
                        }
                    }
                    "cell" => {
                        st.table = true;
                        end_par!();
                        cells.push(std::mem::take(&mut cell));
                    }
                    "nestcell" => buf.push('\t'),
                    "nestrow" => end_par!(),
                    "row" => {
                        let list = std::mem::take(&mut cells);
                        let mut r = Row { edges: vec![left], height, borders, ..Default::default() };
                        for (k, body) in list.into_iter().enumerate() {
                            let d = defs.get(k).cloned().unwrap_or_default();
                            let last = r.edges.last().copied().unwrap_or(0);
                            r.edges.push(if d.edge > last { d.edge } else { last + 1000 });
                            r.cells.push(Cell { body, shade: d.shade, merged: d.merged, restart: d.restart, center: false });
                        }
                        rows.push(r);
                    }
                    "paperw" => sheet.w = v,
                    "paperh" => sheet.h = v,
                    "margl" => sheet.left = v,
                    "margr" => sheet.right = v,
                    "margt" => sheet.top = v,
                    "margb" => sheet.bottom = v,
                    "titlepg" => sheet.title = true,
                    _ => {}
                }
            }
            b'\r' | b'\n' => {}
            c => {
                if skip > 0 {
                    skip -= 1;
                    continue;
                }
                match st.dest {
                    Dest::Text | Dest::Header(..) => buf.push(if c < 0x80 { c as char } else { cp1251(c) }),
                    Dest::Field if code.len() < 200 => code.push(c as char),
                    Dest::Fonts if c == b';' => {
                        fonts.insert(font_id, (font_name.trim().trim_end_matches(" Cyr").to_string(), font_cyr));
                    }
                    Dest::Fonts => font_name.push(c as char),
                    Dest::Colors if c == b';' => {
                        colors.push(any.then_some(rgb));
                        (any, rgb) = (false, [0; 3]);
                    }
                    Dest::Pict => {
                        // Две шестнадцатеричные цифры — один байт.
                        let d = (c as char).to_digit(16);
                        let e = b.get(i).and_then(|c| (*c as char).to_digit(16));
                        if let (Some(d), Some(e)) = (d, e) {
                            pict.hex.push((d * 16 + e) as u8);
                            i += 1;
                        }
                    }
                    _ => {}
                }
            }
        }
        if c != b'\\' && c != b'\r' && c != b'\n' {
            skip = skip.min(8);
        }
    }
    flush!();
    if !rows.is_empty() {
        body += &table(&rows, false);
    }
    if !para.is_empty() {
        body += &format!("<p>{}{para}</p>", st.par.xml(""));
    }
    out.body = body + &out.sect(&sheet, &refs);
    Some(out.finish())
}
