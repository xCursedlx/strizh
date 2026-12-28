//! Чтение пакета Office (это ZIP с XML внутри) и короткие помощники для XML.

use std::collections::HashMap;
use std::io::{Cursor, Read};

pub use roxmltree::Node;

/// Распакованная часть не больше этого — защита от «архивных бомб».
const MAX_PART: u64 = 96 << 20;

pub struct Pkg {
    src: Src,
}

enum Src {
    Zip(zip::ZipArchive<Cursor<Vec<u8>>>),
    /// Документ другого формата, уже переведённый в части DOCX.
    Parts(HashMap<String, Vec<u8>>),
}

#[derive(Debug, Clone)]
pub struct Rel {
    pub target: String,
    pub kind: String,
}

pub type Rels = HashMap<String, Rel>;

impl Pkg {
    pub fn zip(b: Vec<u8>) -> Option<Pkg> {
        Some(Pkg { src: Src::Zip(zip::ZipArchive::new(Cursor::new(b)).ok()?) })
    }

    pub fn from_parts(parts: HashMap<String, Vec<u8>>) -> Pkg {
        Pkg { src: Src::Parts(parts) }
    }

    pub fn bytes(&mut self, name: &str) -> Option<Vec<u8>> {
        let name = name.trim_start_matches('/');
        let zip = match &mut self.src {
            Src::Zip(z) => z,
            Src::Parts(p) => return p.get(name).cloned(),
        };
        let f = zip.by_name(name).ok()?;
        let mut v = Vec::new();
        f.take(MAX_PART + 1).read_to_end(&mut v).ok()?;
        (v.len() as u64 <= MAX_PART).then_some(v)
    }

    pub fn names(&self) -> Vec<String> {
        let mut v: Vec<String> = match &self.src {
            Src::Zip(z) => z.file_names().flatten().map(|n| n.into_owned()).collect(),
            Src::Parts(p) => p.keys().cloned().collect(),
        };
        v.sort();
        v
    }

    pub fn text(&mut self, name: &str) -> Option<String> {
        let b = self.bytes(name)?;
        let s = String::from_utf8(b).ok()?;
        Some(s.trim_start_matches('\u{feff}').to_string())
    }

    /// Связи части: идентификатор → файл внутри пакета.
    pub fn rels(&mut self, part: &str) -> Rels {
        let (dir, name) = part.rsplit_once('/').unwrap_or(("", part));
        let mut out = Rels::new();
        let Some(x) = self.text(&format!("{dir}/_rels/{name}.rels")) else { return out };
        let Ok(d) = roxmltree::Document::parse(&x) else { return out };
        for r in d.root_element().children().filter(|n| n.is_element()) {
            if at(r, "TargetMode") == Some("External") {
                continue;
            }
            if let (Some(id), Some(t)) = (at(r, "Id"), at(r, "Target")) {
                let kind = at(r, "Type").and_then(|t| t.rsplit('/').next()).unwrap_or("").to_string();
                out.insert(id.to_string(), Rel { target: resolve(dir, t), kind });
            }
        }
        out
    }
}

pub fn of_kind<'a>(rels: &'a Rels, kind: &str) -> Option<&'a str> {
    rels.values().find(|r| r.kind == kind).map(|r| r.target.as_str())
}

fn resolve(dir: &str, target: &str) -> String {
    if let Some(t) = target.strip_prefix('/') {
        return t.to_string();
    }
    let mut parts: Vec<&str> = dir.split('/').filter(|s| !s.is_empty()).collect();
    for s in target.split('/') {
        match s {
            ".." => drop(parts.pop()),
            "." | "" => {}
            s => parts.push(s),
        }
    }
    parts.join("/")
}

/// Атрибут по имени без учёта пространства имён.
pub fn at<'a>(n: Node<'a, '_>, name: &str) -> Option<&'a str> {
    n.attributes().find(|a| a.name() == name).map(|a| a.value())
}

/// Ссылка `r:id` (рядом бывает обычный `id`).
pub fn rid<'a>(n: Node<'a, '_>) -> Option<&'a str> {
    n.attributes().find(|a| a.name() == "id" && a.namespace().is_some_and(|s| s.contains("elationships"))).map(|a| a.value())
}

pub fn num(n: Node, name: &str) -> Option<f32> {
    at(n, name)?.trim().parse::<f32>().ok().filter(|v| v.is_finite())
}

pub fn is(n: Node, name: &str) -> bool {
    n.is_element() && n.tag_name().name() == name
}

pub fn kid<'a, 'i>(n: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    n.children().find(|c| is(*c, name))
}

pub fn kids<'a, 'i: 'a>(n: Node<'a, 'i>, name: &'static str) -> impl Iterator<Item = Node<'a, 'i>> {
    n.children().filter(move |c| is(*c, name))
}

pub fn dig<'a, 'i>(mut n: Node<'a, 'i>, path: &[&str]) -> Option<Node<'a, 'i>> {
    for p in path {
        n = kid(n, p)?;
    }
    Some(n)
}

/// Первый потомок с таким именем на любой глубине.
pub fn find<'a, 'i>(n: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    n.descendants().find(|c| is(*c, name))
}

/// Флаг вида `<w:b/>` или `<w:b w:val="0"/>`.
pub fn flag(n: Node, name: &str) -> Option<bool> {
    kid(n, name).map(|b| !matches!(at(b, "val"), Some("0" | "false" | "off" | "none")))
}

pub fn hex(s: &str) -> Option<[u8; 3]> {
    let s = s.trim_start_matches('#');
    let s = if s.len() == 8 { s.get(2..)? } else { s };
    let v = u32::from_str_radix(s, 16).ok().filter(|_| s.len() == 6)?;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}
