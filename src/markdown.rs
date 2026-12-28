//! Разбор Markdown в простые блоки, которые рисует `view/md.rs`.

use std::path::{Path, PathBuf};

use pulldown_cmark::{Alignment, BlockQuoteKind, CodeBlockKind, Event, MetadataBlockKind, Options, Parser, Tag, TagEnd};

pub const EXT: &[&str] = &["md", "markdown", "mdown", "mkd"];
/// Глубже этого вложенность не рисуем — защита от нарочно запутанных файлов.
const MAX_DEPTH: usize = 24;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Piece {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub small: bool,
    pub link: Option<String>,
}

pub type Inline = Vec<Piece>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alert {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub task: Option<bool>,
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Heading { level: u8, text: Inline, slug: String },
    Para(Inline),
    Code { lang: String, text: String },
    Quote(Option<Alert>, Vec<Block>),
    List { start: Option<u64>, items: Vec<Item> },
    Table { sides: Vec<Side>, head: Vec<Inline>, rows: Vec<Vec<Inline>> },
    Image { src: String, alt: String, link: Option<String> },
    Rule,
}

/// Что открыто в данный момент разбора.
enum Open {
    Root,
    Quote(Option<Alert>),
    List(Option<u64>, Vec<Item>),
    Item(Option<bool>),
    Skip,
}

#[derive(Default)]
struct Style {
    bold: u32,
    italic: u32,
    strike: u32,
    small: u32,
    links: Vec<String>,
}

struct Build {
    /// Открытые блоки и то, что в них уже накоплено.
    stack: Vec<(Open, Vec<Block>)>,
    line: Inline,
    st: Style,
    slugs: Vec<String>,
}

impl Build {
    fn push(&mut self, b: Block) {
        if let Some(t) = self.stack.last_mut() {
            t.1.push(b);
        }
    }

    fn text(&mut self, t: &str, code: bool) {
        if t.is_empty() {
            return;
        }
        let s = &self.st;
        let p = Piece {
            text: t.to_string(),
            bold: s.bold > 0,
            italic: s.italic > 0,
            strike: s.strike > 0,
            small: s.small > 0,
            code,
            link: s.links.last().cloned(),
        };
        // Соседние куски одного вида склеиваем.
        if let Some(l) = self.line.last_mut()
            && (Piece { text: String::new(), ..l.clone() }) == (Piece { text: String::new(), ..p.clone() })
        {
            l.text += t;
            return;
        }
        self.line.push(p);
    }

    fn take_line(&mut self) -> Inline {
        std::mem::take(&mut self.line).into_iter().flat_map(autolink).collect()
    }

    /// Закончить абзац: накопленная строка становится блоком.
    fn flush(&mut self) {
        let l = self.take_line();
        if l.iter().any(|p| !p.text.trim().is_empty()) {
            self.push(Block::Para(l));
        }
    }

    fn image(&mut self, src: &str, alt: String) {
        self.flush();
        let link = self.st.links.last().cloned();
        self.push(Block::Image { src: src.to_string(), alt, link });
    }

    fn slug(&mut self, t: &str) -> String {
        let base: String = t
            .to_lowercase()
            .chars()
            .filter_map(|c| match c {
                ' ' | '-' => Some('-'),
                c if c.is_alphanumeric() || c == '_' => Some(c),
                _ => None,
            })
            .collect();
        let n = self.slugs.iter().filter(|s| **s == base).count();
        self.slugs.push(base.clone());
        if n == 0 { base } else { format!("{base}-{n}") }
    }

    /// Простые теги HTML, которые часто встречаются в README; остальные убираем, оставляя текст.
    fn html(&mut self, h: &str) {
        let mut rest = h;
        while let Some(i) = rest.find('<') {
            let raw = unescape(&rest[..i]);
            if !raw.trim().is_empty() {
                self.text(&raw.split_whitespace().collect::<Vec<_>>().join(" "), false);
            }
            rest = &rest[i..];
            if let Some(r) = rest.strip_prefix("<!--") {
                rest = r.find("-->").map_or("", |e| &r[e + 3..]);
                continue;
            }
            let Some(e) = rest.find('>') else { return };
            let tag = &rest[1..e];
            rest = &rest[e + 1..];
            let close = tag.starts_with('/');
            let name: String =
                tag.trim_start_matches('/').chars().take_while(|c| c.is_ascii_alphanumeric()).collect::<String>().to_lowercase();
            let step = |v: &mut u32| *v = if close { v.saturating_sub(1) } else { *v + 1 };
            match name.as_str() {
                "b" | "strong" | "summary" | "kbd" => step(&mut self.st.bold),
                "i" | "em" => step(&mut self.st.italic),
                "s" | "del" => step(&mut self.st.strike),
                "sub" | "sup" | "small" => step(&mut self.st.small),
                "a" if close => drop(self.st.links.pop()),
                "a" => self.st.links.push(attr(tag, "href").unwrap_or_default()),
                "img" => {
                    if let Some(s) = attr(tag, "src") {
                        self.image(&s, attr(tag, "alt").unwrap_or_default());
                    }
                }
                "br" => self.text("\n", false),
                _ => {}
            }
            if matches!(name.as_str(), "p" | "div" | "h1" | "h2" | "h3" | "h4" | "li" | "tr" | "summary" | "details" | "table") {
                self.flush();
            }
        }
        let raw = unescape(rest);
        if !raw.trim().is_empty() {
            self.text(raw.trim(), false);
        }
    }
}

/// Адреса сайтов, написанные просто текстом, тоже делаем ссылками.
fn autolink(p: Piece) -> Vec<Piece> {
    if p.code || p.link.is_some() || !p.text.contains("://") {
        return vec![p];
    }
    let mut out = Vec::new();
    let mut rest = p.text.as_str();
    while let Some(i) = [rest.find("https://"), rest.find("http://")].into_iter().flatten().min() {
        let tail = &rest[i..];
        let n = tail.find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '«' | '»')).unwrap_or(tail.len());
        let mut url = tail[..n].trim_end_matches(['.', ',', ';', ':', '!', '?', '\'', '*']);
        if url.ends_with(')') && !url.contains('(') {
            url = url.trim_end_matches(')');
        }
        if i > 0 {
            out.push(Piece { text: rest[..i].to_string(), ..p.clone() });
        }
        out.push(Piece { text: url.to_string(), link: Some(url.to_string()), ..p.clone() });
        rest = &tail[url.len()..];
    }
    if !rest.is_empty() {
        out.push(Piece { text: rest.to_string(), ..p });
    }
    out
}

fn attr(tag: &str, name: &str) -> Option<String> {
    let low = tag.to_ascii_lowercase();
    let at = low.find(&format!("{name}="))? + name.len() + 1;
    let v = tag.get(at..)?;
    let q = v.chars().next()?;
    let s = if q == '"' || q == '\'' { v[1..].split(q).next()? } else { v.split_whitespace().next()? };
    Some(unescape(s))
}

fn unescape(s: &str) -> String {
    s.replace("&nbsp;", "\u{a0}")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

pub fn parse(src: &str) -> Vec<Block> {
    let opt = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_GFM
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS;
    let mut b = Build { stack: vec![(Open::Root, Vec::new())], line: Vec::new(), st: Style::default(), slugs: Vec::new() };
    let mut code: Option<(String, String)> = None;
    type Grid = (Vec<Side>, Vec<Inline>, Vec<Vec<Inline>>);
    let mut table: Option<Grid> = None;
    let mut image: Option<(String, String)> = None;
    let mut html: Option<String> = None;
    for e in Parser::new_ext(src, opt) {
        if let Some((_, alt)) = &mut image
            && !matches!(e, Event::End(TagEnd::Image))
        {
            if let Event::Text(t) | Event::Code(t) = &e {
                *alt += t;
            }
            continue;
        }
        match e {
            Event::Start(t) => match t {
                Tag::Paragraph => {}
                Tag::Heading { .. } => b.flush(),
                Tag::BlockQuote(k) => {
                    b.flush();
                    let k = k.map(|k| match k {
                        BlockQuoteKind::Note => Alert::Note,
                        BlockQuoteKind::Tip => Alert::Tip,
                        BlockQuoteKind::Important => Alert::Important,
                        BlockQuoteKind::Warning => Alert::Warning,
                        BlockQuoteKind::Caution => Alert::Caution,
                    });
                    let deep = b.stack.len() >= MAX_DEPTH;
                    b.stack.push((if deep { Open::Skip } else { Open::Quote(k) }, Vec::new()));
                }
                Tag::CodeBlock(k) => {
                    b.flush();
                    let lang = match k {
                        CodeBlockKind::Fenced(l) => l.split([' ', ',', '{']).next().unwrap_or("").to_string(),
                        CodeBlockKind::Indented => String::new(),
                    };
                    code = Some((lang, String::new()));
                }
                Tag::MetadataBlock(MetadataBlockKind::YamlStyle | MetadataBlockKind::PlusesStyle) => {
                    code = Some(("yaml".into(), String::new()))
                }
                Tag::List(n) => {
                    b.flush();
                    let deep = b.stack.len() >= MAX_DEPTH;
                    b.stack.push((if deep { Open::Skip } else { Open::List(n, Vec::new()) }, Vec::new()));
                }
                Tag::Item => b.stack.push((Open::Item(None), Vec::new())),
                Tag::Table(a) => {
                    b.flush();
                    let sides = a
                        .iter()
                        .map(|a| match a {
                            Alignment::Center => Side::Center,
                            Alignment::Right => Side::Right,
                            _ => Side::Left,
                        })
                        .collect();
                    table = Some((sides, Vec::new(), Vec::new()));
                }
                Tag::TableRow => {
                    if let Some(t) = &mut table {
                        t.2.push(Vec::new());
                    }
                }
                Tag::Emphasis => b.st.italic += 1,
                Tag::Strong => b.st.bold += 1,
                Tag::Strikethrough => b.st.strike += 1,
                Tag::Link { dest_url, .. } => b.st.links.push(dest_url.to_string()),
                Tag::Image { dest_url, .. } => image = Some((dest_url.to_string(), String::new())),
                Tag::HtmlBlock => {
                    b.flush();
                    html = Some(String::new());
                }
                Tag::FootnoteDefinition(n) => {
                    b.flush();
                    b.st.bold += 1;
                    b.text(&format!("{n}. "), false);
                    b.st.bold -= 1;
                }
                _ => {}
            },
            Event::End(t) => match t {
                TagEnd::Paragraph => b.flush(),
                TagEnd::Heading(l) => {
                    let text = b.take_line();
                    let plain: String = text.iter().map(|p| p.text.as_str()).collect();
                    let slug = b.slug(&plain);
                    b.push(Block::Heading { level: l as u8, text, slug });
                }
                TagEnd::CodeBlock | TagEnd::MetadataBlock(_) => {
                    if let Some((lang, text)) = code.take() {
                        b.push(Block::Code { lang, text: text.trim_end_matches('\n').to_string() });
                    }
                }
                TagEnd::BlockQuote(_) | TagEnd::List(_) | TagEnd::Item => {
                    b.flush();
                    if b.stack.len() < 2 {
                        continue;
                    }
                    let Some((open, blocks)) = b.stack.pop() else { continue };
                    match open {
                        Open::Quote(k) => b.push(Block::Quote(k, blocks)),
                        Open::List(start, items) => b.push(Block::List { start, items }),
                        Open::Item(task) => {
                            if let Some((Open::List(_, items), _)) = b.stack.last_mut() {
                                items.push(Item { task, blocks });
                            }
                        }
                        Open::Root | Open::Skip => {}
                    }
                }
                TagEnd::TableCell => {
                    let c = b.take_line();
                    if let Some(t) = &mut table {
                        match t.2.last_mut() {
                            Some(r) => r.push(c),
                            None => t.1.push(c),
                        }
                    }
                }
                TagEnd::Table => {
                    if let Some((sides, head, rows)) = table.take() {
                        b.push(Block::Table { sides, head, rows });
                    }
                }
                TagEnd::Emphasis => b.st.italic = b.st.italic.saturating_sub(1),
                TagEnd::Strong => b.st.bold = b.st.bold.saturating_sub(1),
                TagEnd::Strikethrough => b.st.strike = b.st.strike.saturating_sub(1),
                TagEnd::Link => drop(b.st.links.pop()),
                TagEnd::Image => {
                    if let Some((src, alt)) = image.take() {
                        if table.is_some() {
                            b.text(if alt.is_empty() { "🖼" } else { &alt }, false);
                        } else {
                            b.image(&src, alt);
                        }
                    }
                }
                TagEnd::HtmlBlock => {
                    if let Some(h) = html.take() {
                        b.html(&h);
                        b.flush();
                    }
                }
                TagEnd::FootnoteDefinition => b.flush(),
                _ => {}
            },
            Event::Text(t) => match (&mut code, &mut html) {
                (Some(c), _) => c.1 += &t,
                (_, Some(h)) => *h += &t,
                _ => b.text(&t, false),
            },
            Event::Html(t) => match &mut html {
                Some(h) => *h += &t,
                None => b.html(&t),
            },
            Event::InlineHtml(t) => b.html(&t),
            Event::Code(t) => b.text(&t, true),
            Event::SoftBreak => b.text(" ", false),
            Event::HardBreak => b.text("\n", false),
            Event::Rule => {
                b.flush();
                b.push(Block::Rule);
            }
            Event::TaskListMarker(on) => {
                if let Some((Open::Item(t), _)) = b.stack.last_mut() {
                    *t = Some(on);
                }
            }
            Event::FootnoteReference(n) => {
                b.st.small += 1;
                b.text(&format!("[{n}]"), false);
                b.st.small -= 1;
            }
            _ => {}
        }
    }
    b.flush();
    // Незакрытого в конце не бывает, но на всякий случай собираем всё накопленное.
    b.stack.into_iter().flat_map(|s| s.1).collect()
}

/// Куда ведёт ссылка или картинка документа.
#[derive(Debug, PartialEq)]
pub enum Target {
    Web(String),
    Anchor(String),
    Local(PathBuf),
    /// Сетевые папки и незнакомые схемы не трогаем: одно обращение к чужому серверу
    /// из простого просмотра уже раскрывает имя пользователя Windows.
    Blocked,
}

pub fn target(link: &str, file: &Path) -> Target {
    let l = link.trim();
    let low = l.to_ascii_lowercase();
    if ["http://", "https://", "mailto:"].iter().any(|s| low.starts_with(s)) {
        return if l.contains(|c: char| c.is_control() || c == '"') { Target::Blocked } else { Target::Web(l.to_string()) };
    }
    if let Some(a) = l.strip_prefix('#') {
        return Target::Anchor(decode(a).to_lowercase());
    }
    let p = decode(l.split(['#', '?']).next().unwrap_or(""));
    if p.is_empty() || p.starts_with("//") || p.starts_with("\\\\") || p.starts_with("/\\") || p.starts_with("\\/") {
        return Target::Blocked;
    }
    // «C:\…» — диск, всё остальное с двоеточием — схема.
    let b = p.as_bytes();
    let drive = b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/');
    if p.contains(':') && !drive {
        return Target::Blocked;
    }
    let dir = file.parent().unwrap_or(Path::new(""));
    Target::Local(crate::app::normalize(if drive { PathBuf::from(p) } else { dir.join(p.trim_start_matches(['/', '\\'])) }))
}

/// Разворачивает %20 и подобное.
fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |k: usize| b.get(k).and_then(|c| (*c as char).to_digit(16));
        if b[i] == b'%'
            && let (Some(a), Some(c)) = (hex(i + 1), hex(i + 2))
        {
            out.push((a * 16 + c) as u8);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tok {
    Plain,
    Word,
    Text,
    Number,
    Note,
}

const WORDS: &[&str] = &[
    "fn",
    "let",
    "mut",
    "pub",
    "use",
    "mod",
    "struct",
    "enum",
    "impl",
    "trait",
    "match",
    "if",
    "else",
    "for",
    "while",
    "loop",
    "return",
    "break",
    "continue",
    "in",
    "as",
    "const",
    "static",
    "self",
    "Self",
    "true",
    "false",
    "def",
    "class",
    "import",
    "from",
    "try",
    "except",
    "finally",
    "with",
    "lambda",
    "None",
    "True",
    "False",
    "and",
    "or",
    "not",
    "is",
    "pass",
    "raise",
    "yield",
    "async",
    "await",
    "function",
    "var",
    "new",
    "this",
    "null",
    "undefined",
    "typeof",
    "switch",
    "case",
    "default",
    "export",
    "extends",
    "public",
    "private",
    "protected",
    "void",
    "int",
    "float",
    "double",
    "bool",
    "string",
    "char",
    "long",
    "namespace",
    "using",
    "foreach",
    "echo",
    "elif",
    "fi",
    "then",
    "do",
    "done",
    "esac",
    "sudo",
    "local",
    "end",
    "nil",
    "param",
    "Param",
    "SELECT",
    "FROM",
    "WHERE",
    "INSERT",
    "INTO",
    "VALUES",
    "UPDATE",
    "SET",
    "DELETE",
    "CREATE",
    "TABLE",
    "JOIN",
    "ON",
    "ORDER",
    "BY",
    "GROUP",
    "LIMIT",
    "AND",
    "OR",
    "NOT",
    "NULL",
    "PRIMARY",
    "KEY",
];

/// Грубая раскраска кода: слова языка, строки, числа и комментарии.
pub fn highlight(code: &str, lang: &str) -> Vec<(Tok, String)> {
    let l = lang.to_ascii_lowercase();
    if matches!(l.as_str(), "" | "text" | "txt" | "plain" | "console" | "output" | "markdown" | "md") {
        return vec![(Tok::Plain, code.to_string())];
    }
    let hash = matches!(
        l.as_str(),
        "py" | "python"
            | "sh"
            | "bash"
            | "zsh"
            | "shell"
            | "powershell"
            | "ps1"
            | "pwsh"
            | "yaml"
            | "yml"
            | "toml"
            | "ini"
            | "conf"
            | "rb"
            | "ruby"
            | "dockerfile"
            | "nginx"
            | "makefile"
            | "env"
    );
    let dash = matches!(l.as_str(), "sql" | "lua");
    let mut out: Vec<(Tok, String)> = Vec::new();
    let mut put = |t: Tok, s: &str| match out.last_mut() {
        Some(x) if x.0 == t => x.1 += s,
        _ => out.push((t, s.to_string())),
    };
    let mut rest = code;
    let mut start = true;
    while let Some(c) = rest.chars().next() {
        let line = || rest.find('\n').unwrap_or(rest.len());
        let note = (hash && c == '#' && start) || (!hash && !dash && rest.starts_with("//")) || (dash && rest.starts_with("--"));
        let (t, n) = if note {
            (Tok::Note, line())
        } else if rest.starts_with("/*") {
            (Tok::Note, rest.find("*/").map_or(rest.len(), |i| i + 2))
        } else if c == '"' || c == '\'' {
            // Строка не переходит на следующую строку: иначе апостроф закрасил бы полфайла.
            let mut esc = false;
            let mut end = None;
            for (i, x) in rest.char_indices().skip(1) {
                if x == '\n' {
                    break;
                }
                if !esc && x == c {
                    end = Some(i + 1);
                    break;
                }
                esc = !esc && x == '\\';
            }
            end.map_or((Tok::Plain, 1), |e| (Tok::Text, e))
        } else if c.is_alphabetic() || c == '_' {
            let n = rest.find(|x: char| !x.is_alphanumeric() && x != '_').unwrap_or(rest.len());
            (if WORDS.contains(&&rest[..n]) { Tok::Word } else { Tok::Plain }, n)
        } else if c.is_ascii_digit() {
            (Tok::Number, rest.find(|x: char| !x.is_ascii_alphanumeric() && x != '.' && x != '_').unwrap_or(rest.len()))
        } else {
            (Tok::Plain, c.len_utf8())
        };
        put(t, &rest[..n]);
        start = c.is_whitespace();
        rest = &rest[n..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(i: &Inline) -> String {
        i.iter().map(|p| p.text.as_str()).collect()
    }

    #[test]
    fn main_blocks() {
        let v = parse(
            "# Заголовок `x`\n\nТекст **жирный** и *курсив*, ~~нет~~ [ссылка](a.md).\n\n- один\n  - внутри\n- [x] готово\n- [ ] нет\n\n3. три\n4. четыре\n\n> [!WARNING]\n> Осторожно\n\n```rust\nfn main() {}\n```\n\n---\n\n| A | B |\n|---|--:|\n| 1 | **2** |\n\n![схема](pic.png)\n",
        );
        assert_eq!(v.len(), 9, "{v:#?}");
        assert!(
            matches!(&v[0], Block::Heading { level: 1, text, slug } if plain(text) == "Заголовок x" && slug == "заголовок-x" && text[1].code)
        );
        let Block::Para(p) = &v[1] else { panic!() };
        assert_eq!(plain(p), "Текст жирный и курсив, нет ссылка.");
        assert!(p.iter().any(|x| x.text == "жирный" && x.bold) && p.iter().any(|x| x.text == "нет" && x.strike));
        assert!(p.iter().any(|x| x.link.as_deref() == Some("a.md")));
        let Block::List { start: None, items } = &v[2] else { panic!() };
        assert_eq!(items.iter().map(|i| i.task).collect::<Vec<_>>(), [None, Some(true), Some(false)]);
        assert!(matches!(&items[0].blocks[..], [Block::Para(a), Block::List { .. }] if plain(a) == "один"));
        assert!(matches!(&v[3], Block::List { start: Some(3), items } if items.len() == 2));
        assert!(matches!(&v[4], Block::Quote(Some(Alert::Warning), b) if b.len() == 1));
        assert!(matches!(&v[5], Block::Code { lang, text } if lang == "rust" && text == "fn main() {}"));
        assert_eq!(v[6], Block::Rule);
        assert!(
            matches!(&v[7], Block::Table { sides, head, rows } if sides[1] == Side::Right && head.len() == 2 && plain(&rows[0][1]) == "2")
        );
        assert!(matches!(&v[8], Block::Image { src, alt, .. } if src == "pic.png" && alt == "схема"));
    }

    #[test]
    fn html_and_odd_input() {
        let v = parse(
            "<p align=\"center\"><img src=\"a%20b.png\" alt=\"Лого\"></p>\n\n<details><summary>Ещё</summary>Текст &amp; всё</details>\n\nНажмите <kbd>Ctrl</kbd><br>дальше",
        );
        assert!(v.iter().any(|b| matches!(b, Block::Image { src, .. } if src == "a%20b.png")));
        assert!(v.iter().any(|b| matches!(b, Block::Para(p) if plain(p).contains("Текст & всё"))));
        assert!(v.iter().any(|b| matches!(b, Block::Para(p) if plain(p) == "Нажмите Ctrl\nдальше")), "{v:#?}");
        // Повторы заголовков получают номера, глубокая вложенность не роняет.
        assert!(matches!(&parse("# A\n# A")[1], Block::Heading { slug, .. } if slug == "a-1"));
        parse(&"> ".repeat(3000));
        parse(&(0..400).map(|i| format!("{}- x\n", " ".repeat(i * 2))).collect::<String>());
        parse("<img src=");
        parse("<!-- незакрыт <b");
    }

    #[test]
    fn broken_input_never_panics() {
        let base = "# З `a\n\n> [!TIP]\n> - [x] **ж *к* <a href=\"x\">т</a>\n\n| a | b |\n|--|:-:|\n| 1 | ![p](q) |\n\n```rust\n\"é\\'/* 1.5\n```\n<img src='ю' alt=\"&amp;\"><br>[^1]\n\n[^1]: сн http://я.рф).\n---\n";
        let cs: Vec<char> = base.chars().collect();
        let bits: Vec<char> = "<>`*_[]()!|#-\\\n \"'&=/ж😀\u{0}".chars().collect();
        let mut s = 7u64;
        let mut rnd = |n: usize| {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (s >> 33) as usize % n
        };
        for _ in 0..4000 {
            let mut v = cs.clone();
            for _ in 0..1 + rnd(12) {
                let i = rnd(v.len());
                match rnd(3) {
                    0 => v[i] = bits[rnd(bits.len())],
                    1 => v.insert(i, bits[rnd(bits.len())]),
                    _ => drop(v.remove(i)),
                }
            }
            let t: String = v.into_iter().collect();
            parse(&t);
            for l in ["rust", "py", "sql"] {
                assert_eq!(highlight(&t, l).iter().map(|x| x.1.len()).sum::<usize>(), t.len());
            }
            target(&t, Path::new("/a/b.md"));
        }
    }

    #[test]
    fn bare_addresses() {
        let v = parse("Сайт (https://a.ru/x). И http://b.ru, `https://c.ru`");
        let Block::Para(p) = &v[0] else { panic!() };
        let l: Vec<_> = p.iter().filter_map(|x| x.link.as_deref()).collect();
        assert_eq!(l, ["https://a.ru/x", "http://b.ru"]);
        assert_eq!(plain(p), "Сайт (https://a.ru/x). И http://b.ru, https://c.ru");
    }

    #[test]
    fn links_are_safe() {
        let f = Path::new("/d/docs/a.md");
        assert_eq!(target("https://x.ru/a?b#c", f), Target::Web("https://x.ru/a?b#c".into()));
        assert_eq!(target("#Мой-раздел", f), Target::Anchor("мой-раздел".into()));
        assert_eq!(target("../img/a%20b.png?raw=true", f), Target::Local("/d/img/a b.png".into()));
        for bad in [
            r"\\evil\share\x.png",
            "//evil/x.png",
            "file:///c:/x.exe",
            "javascript:alert(1)",
            "ms-settings:about",
            "%5C%5Cevil%5Cx.png",
            "",
        ] {
            assert_eq!(target(bad, f), Target::Blocked, "{bad}");
        }
    }

    #[test]
    fn code_colors_keep_text() {
        for (l, s) in [
            ("rust", "fn a() { \"x\\\"y\"; 12.5 } // тест\nlet b = 'c';"),
            ("bash", "# привет\nsudo apt $# it's"),
            ("", "x"),
            ("sql", "SELECT 1 -- a"),
        ] {
            let h = highlight(s, l);
            assert_eq!(h.iter().map(|x| x.1.as_str()).collect::<String>(), s);
        }
        let h = highlight("fn x() // нет", "rust");
        assert_eq!((h[0].0, h.last().unwrap().0), (Tok::Word, Tok::Note));
    }
}
