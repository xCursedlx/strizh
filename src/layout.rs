//! Геометрия списка: строки, карточки папок, плитки и заголовки групп.
//! Всё считается в координатах содержимого (y от начала прокрутки), без egui-состояния,
//! поэтому легко тестируется. Отрисовываются только элементы, попавшие в видимую область.

use std::time::SystemTime;

use eframe::egui::{Rect, pos2, vec2};

use std::borrow::Cow;

use crate::app::ViewMode;
use crate::fs_model::{Entry, SortKey, date_bucket, size_bucket};

#[cfg(test)]
pub const ROW_H: f32 = 44.0;
pub const ROW_GAP: f32 = 2.0;
pub const CARD_H: f32 = 62.0;
pub const CARD_MIN_W: f32 = 220.0;
pub const SECTION_H: f32 = 34.0;
pub const TABLE_HEADER_H: f32 = 32.0;
pub const GAP: f32 = 10.0;
pub const PAD_X: f32 = 20.0;
/// Папки показываются карточками, если их немного.
pub const MAX_FOLDER_CARDS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Row,
    Card,
    Tile,
    /// Короткая строка: значок и имя, в несколько столбцов.
    Line,
    /// Квадрат во всю картинку.
    Photo,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Params {
    pub width: f32,
    pub mode: ViewMode,
    /// Папки вперемешку с файлами.
    pub mixed: bool,
    /// Разделы по тому же признаку, по которому отсортировано.
    pub group: Option<SortKey>,
    pub folder_cards: bool,
    pub row_h: f32,
    /// Размер плиток относительно обычного.
    pub tile: f32,
}

/// Размер плитки: значок растёт, место под имя — почти нет.
pub fn tile_size(k: f32) -> (f32, f32) {
    (48.0 + 76.0 * k, 66.0 + 76.0 * k)
}

/// Ячейка сетки для вида: ширина, высота (0 — квадрат) и отступ до соседней.
fn cell(mode: ViewMode, tile: f32) -> Option<(Style, f32, f32, f32)> {
    let (tw, th) = tile_size(tile);
    match mode {
        ViewMode::Details => None,
        ViewMode::Tiles => Some((Style::Tile, tw, th, 6.0)),
        ViewMode::List => Some((Style::Line, 250.0, 34.0, 4.0)),
        ViewMode::Cards => Some((Style::Card, 260.0, CARD_H + GAP, GAP)),
        ViewMode::Gallery => Some((Style::Photo, 60.0 + 110.0 * tile, 0.0, 8.0)),
    }
}

#[derive(Debug, Clone, Default)]
pub struct Layout {
    // A uniform suffix needs one cell, even for millions of files.
    uniform: Option<Grid>,
    /// Прямоугольник каждого элемента — в том же порядке, что и `view`.
    items: Vec<Rect>,
    styles: Vec<Style>,
    /// Заголовки разделов: прямоугольник, текст, число элементов.
    pub headers: Vec<(Rect, String, usize)>,
    /// Где рисовать шапку таблицы (y), если она нужна.
    pub table_header: Option<f32>,
    pub height: f32,
    pub cols: usize,
}

/// Раздел элемента при группировке: папки — отдельно, файлы — по дате.
/// Папки всегда идут первыми, поэтому общие разделы по датам повторялись бы дважды.
fn group_of(e: &Entry, key: SortKey, mixed: bool, now: SystemTime) -> Cow<'static, str> {
    match key {
        _ if e.is_dir && (!mixed || key == SortKey::Size) => "Папки".into(),
        SortKey::Modified => date_bucket(e.modified, now).into(),
        SortKey::Created => date_bucket(e.created, now).into(),
        SortKey::Size => size_bucket(e.size).into(),
        SortKey::Kind => e.kind_label().into(),
        SortKey::Name => match e.name.chars().next() {
            Some(c) if c.is_ascii_digit() => "0–9".into(),
            Some(c) if c.is_alphabetic() => c.to_uppercase().to_string().into(),
            _ => "Другие".into(),
        },
    }
}

pub fn build(entries: &[Entry], view: &[usize], p: Params, now: SystemTime) -> Layout {
    let uniform = p.group.is_none() && view.len() >= 256;
    let cap = if uniform { 0 } else { view.len() };
    let mut l = Layout { items: Vec::with_capacity(cap), styles: Vec::with_capacity(cap), cols: 1, ..Default::default() };
    let inner_w = (p.width - PAD_X * 2.0).max(120.0);
    let mut y = 8.0;
    let mut i = 0;

    // Карточки папок (только в таблице и когда папок немного).
    let n_folders = view.iter().take(MAX_FOLDER_CARDS + 1).take_while(|&&k| entries[k].is_dir).count();
    let cards = p.mode == ViewMode::Details
        && p.folder_cards
        && !p.mixed
        && n_folders > 0
        && n_folders <= MAX_FOLDER_CARDS
        && n_folders < view.len().max(1) + 1;
    if cards {
        l.headers.push((Rect::from_min_size(pos2(PAD_X, y), vec2(inner_w, SECTION_H)), "Папки".into(), n_folders));
        y += SECTION_H;
        let cols = (((inner_w + GAP) / (CARD_MIN_W + GAP)).floor() as usize).clamp(1, 4);
        let cw = (inner_w - GAP * (cols as f32 - 1.0)) / cols as f32;
        for k in 0..n_folders {
            let (r, c) = (k / cols, k % cols);
            l.items.push(Rect::from_min_size(pos2(PAD_X + c as f32 * (cw + GAP), y + r as f32 * (CARD_H + GAP)), vec2(cw, CARD_H)));
            l.styles.push(Style::Card);
        }
        y += n_folders.div_ceil(cols) as f32 * (CARD_H + GAP) + 6.0;
        i = n_folders;
        if i < view.len() {
            l.headers.push((Rect::from_min_size(pos2(PAD_X, y), vec2(inner_w, SECTION_H)), "Файлы".into(), view.len() - i));
            y += SECTION_H;
        }
    }

    if let Some((style, tw, th, gap)) = cell(p.mode, p.tile) {
        let cols = ((inner_w / tw).floor() as usize).max(1);
        l.cols = cols;
        // Плитки растягиваются на всю ширину, чтобы справа не оставалось пустой полосы.
        let step = if view.len() - i >= cols { inner_w / cols as f32 } else { (inner_w / cols as f32).min(tw + 20.0) };
        let th = if th > 0.0 { th } else { step };
        if uniform {
            l.uniform = Some(Grid {
                end: view.len(),
                first: Rect::from_min_size(pos2(PAD_X, y), vec2(step - gap, th - gap)),
                step: vec2(step, th),
                style,
            });
            l.height = y + (view.len() - i).div_ceil(cols) as f32 * th + 90.;
            return l;
        }
        let mut col = 0;
        let mut group = Cow::Borrowed("");
        while i < view.len() {
            let e = &entries[view[i]];
            if let Some(key) = p.group {
                let g = group_of(e, key, p.mixed, now);
                if g != group || i == 0 {
                    if col != 0 {
                        y += th;
                        col = 0;
                    }
                    let count = view[i..].iter().take_while(|&&k| group_of(&entries[k], key, p.mixed, now) == g).count();
                    l.headers.push((Rect::from_min_size(pos2(PAD_X, y), vec2(inner_w, SECTION_H)), g.to_string(), count));
                    y += SECTION_H;
                    group = g;
                }
            }
            l.items.push(Rect::from_min_size(pos2(PAD_X + col as f32 * step, y), vec2(step - gap, th - gap)));
            l.styles.push(style);
            col += 1;
            if col == cols {
                col = 0;
                y += th;
            }
            i += 1;
        }
        if col != 0 {
            y += th;
        }
    } else if i < view.len() {
        l.table_header = Some(y);
        y += TABLE_HEADER_H + 4.0;
        let mut group = Cow::Borrowed("");
        if uniform {
            l.uniform = Some(Grid {
                end: view.len(),
                first: Rect::from_min_size(pos2(PAD_X - 4., y), vec2(inner_w + 8., p.row_h)),
                step: vec2(0., p.row_h + ROW_GAP),
                style: Style::Row,
            });
            l.height = y + (view.len() - i) as f32 * (p.row_h + ROW_GAP) + 90.;
            return l;
        }
        let start = i;
        while i < view.len() {
            let e = &entries[view[i]];
            if let Some(key) = p.group {
                let g = group_of(e, key, p.mixed, now);
                if g != group || i == start {
                    let count = view[i..].iter().take_while(|&&k| group_of(&entries[k], key, p.mixed, now) == g).count();
                    l.headers.push((Rect::from_min_size(pos2(PAD_X, y), vec2(inner_w, SECTION_H)), g.to_string(), count));
                    y += SECTION_H;
                    group = g;
                }
            }
            l.items.push(Rect::from_min_size(pos2(PAD_X - 4.0, y), vec2(inner_w + 8.0, p.row_h)));
            l.styles.push(Style::Row);
            y += p.row_h + ROW_GAP;
            i += 1;
        }
    }
    l.height = y + 90.0; // запас снизу под плашку действий
    l
}

#[derive(Debug, Clone)]
struct Grid {
    end: usize,
    first: Rect,
    step: eframe::egui::Vec2,
    style: Style,
}
impl Layout {
    pub fn len(&self) -> usize {
        self.uniform.as_ref().map_or(self.items.len(), |g| g.end)
    }
    pub fn rect(&self, i: usize) -> Rect {
        if i < self.items.len() {
            return self.items[i];
        }
        let grid = self.uniform.as_ref().expect("missing cell");
        debug_assert!(i < grid.end);
        let k = i - self.items.len();
        grid.first.translate(vec2((k % self.cols) as f32 * grid.step.x, (k / self.cols) as f32 * grid.step.y))
    }
    pub fn style(&self, i: usize) -> Style {
        self.styles.get(i).copied().unwrap_or_else(|| self.uniform.as_ref().unwrap().style)
    }
    fn partition(&self, pred: impl Fn(Rect) -> bool) -> usize {
        let (mut lo, mut hi) = (0, self.len());
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if pred(self.rect(mid)) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    }

    /// Индексы элементов, пересекающих видимую полосу [top, bottom] (элементы упорядочены по y).
    pub fn visible(&self, top: f32, bottom: f32) -> std::ops::Range<usize> {
        let start = self.partition(|r| r.bottom() < top);
        let end = self.partition(|r| r.top() <= bottom).max(start);
        start..end
    }

    /// Соседний элемент при навигации стрелками.
    pub fn neighbor(&self, cur: usize, dx: i32, dy: i32) -> usize {
        let n = self.len();
        if n == 0 {
            return 0;
        }
        let cur = cur.min(n - 1);
        if dx != 0 {
            return (cur as i64 + dx as i64).clamp(0, n as i64 - 1) as usize;
        }
        let c = self.rect(cur);
        let candidates: Box<dyn Iterator<Item = usize>> = if dy > 0 { Box::new(cur + 1..n) } else { Box::new((0..cur).rev()) };
        let mut row_y: Option<f32> = None;
        let mut best: Option<(f32, usize)> = None;
        for k in candidates {
            let r = self.rect(k);
            let same_line = (r.top() - c.top()).abs() < 1.0;
            if same_line {
                continue;
            }
            match row_y {
                None => row_y = Some(r.top()),
                Some(y) if (r.top() - y).abs() > 1.0 => break,
                _ => {}
            }
            let d = (r.center().x - c.center().x).abs();
            if best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, k));
            }
        }
        best.map(|b| b.1).unwrap_or(cur)
    }

    /// Элемент на «странице» ниже/выше.
    pub fn page(&self, cur: usize, down: bool, viewport_h: f32) -> usize {
        let n = self.len();
        if n == 0 {
            return 0;
        }
        let y = self.rect(cur.min(n - 1)).top() + if down { viewport_h } else { -viewport_h };
        if down { self.partition(|r| r.top() < y).min(n - 1) } else { self.partition(|r| r.top() <= y).saturating_sub(1) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_model::FileKind;
    use std::path::PathBuf;
    use std::time::Duration;

    fn ent(name: &str, dir: bool, age_days: u64) -> Entry {
        let m = SystemTime::now() - Duration::from_secs(age_days * 86_400);
        Entry {
            from: None,
            name: name.into(),
            name_lc: name.to_lowercase(),
            path: PathBuf::from(name),
            is_dir: dir,
            size: 1,
            modified: Some(m),
            created: None,
            hidden: false,
            is_link: false,
            cloud: false,
            attrs: 0,
            ext: Default::default(),
            kind: if dir { FileKind::Folder } else { FileKind::Other },
        }
    }

    fn params(tiles: bool, group: bool) -> Params {
        Params {
            width: 1000.0,
            mode: if tiles { ViewMode::Tiles } else { ViewMode::Details },
            mixed: false,
            group: group.then_some(SortKey::Modified),
            folder_cards: true,
            row_h: ROW_H,
            tile: 1.0,
        }
    }

    #[test]
    fn cards_then_rows() {
        let e = vec![ent("a", true, 0), ent("b", true, 0), ent("c", false, 0), ent("d", false, 0)];
        let v: Vec<usize> = (0..4).collect();
        let l = build(&e, &v, params(false, false), SystemTime::now());
        assert_eq!(l.styles, [Style::Card, Style::Card, Style::Row, Style::Row]);
        assert_eq!(l.headers.len(), 2);
        assert!(l.table_header.is_some());
        assert!(l.items[2].top() > l.items[0].bottom());
        // Карточки в одной строке.
        assert_eq!(l.items[0].top(), l.items[1].top());
    }

    #[test]
    fn date_groups_never_repeat() {
        let e = vec![ent("a", true, 0), ent("b", true, 3), ent("c", false, 0), ent("d", false, 3), ent("e", false, 400)];
        let v: Vec<usize> = (0..5).collect();
        let l = build(&e, &v, params(true, true), SystemTime::now());
        let names: Vec<&str> = l.headers.iter().map(|h| h.1.as_str()).collect();
        let uniq: std::collections::HashSet<_> = names.iter().collect();
        assert_eq!(names[0], "Папки");
        assert_eq!(uniq.len(), names.len(), "{names:?}");
    }

    #[test]
    fn many_folders_become_rows() {
        let e: Vec<Entry> = (0..20).map(|i| ent(&format!("f{i}"), true, 0)).collect();
        let v: Vec<usize> = (0..20).collect();
        let l = build(&e, &v, params(false, false), SystemTime::now());
        assert!(l.styles.iter().all(|s| *s == Style::Row));
    }

    #[test]
    fn tiles_grid_and_navigation() {
        let e: Vec<Entry> = (0..20).map(|i| ent(&format!("f{i}"), false, 0)).collect();
        let v: Vec<usize> = (0..20).collect();
        let l = build(&e, &v, params(true, false), SystemTime::now());
        let cols = l.cols;
        assert!(cols >= 6);
        assert_eq!(l.neighbor(0, 0, 1), cols);
        assert_eq!(l.neighbor(cols, 0, -1), 0);
        assert_eq!(l.neighbor(0, 1, 0), 1);
        assert_eq!(l.neighbor(0, -1, 0), 0);
        // Последняя строка неполная — вниз с конца остаёмся на месте.
        assert_eq!(l.neighbor(19, 0, 1), 19);
    }

    #[test]
    fn grouping_by_date_adds_headers() {
        let e = vec![ent("a", false, 0), ent("b", false, 0), ent("c", false, 900)];
        let v: Vec<usize> = (0..3).collect();
        let l = build(&e, &v, params(false, true), SystemTime::now());
        let titles: Vec<&str> = l.headers.iter().map(|h| h.1.as_str()).collect();
        assert_eq!(titles, ["Сегодня", "Давно"]);
        assert_eq!(l.headers[0].2, 2);
        let lt = build(&e, &v, params(true, true), SystemTime::now());
        assert_eq!(lt.headers.len(), 2);
        assert!(lt.items[2].top() > lt.items[0].bottom(), "новая группа — с новой строки");
    }

    #[test]
    fn every_view_fits_and_keeps_order() {
        let e: Vec<Entry> = (0..40).map(|i| ent(&format!("f{i}"), i < 3, 0)).collect();
        let v: Vec<usize> = (0..40).collect();
        for mode in [ViewMode::Tiles, ViewMode::List, ViewMode::Cards, ViewMode::Gallery, ViewMode::Details] {
            for width in [260.0, 700.0, 1900.0] {
                let l = build(&e, &v, Params { mode, width, ..params(false, false) }, SystemTime::now());
                assert_eq!(l.items.len(), 40);
                assert!(l.items.iter().all(|r| r.right() <= width && r.width() > 40.0 && r.height() > 20.0), "{mode:?} {width}");
                assert!(l.items.windows(2).all(|w| w[1].top() >= w[0].top() && !w[0].shrink(0.5).intersects(w[1].shrink(0.5))));
                assert_eq!(l.table_header.is_some(), mode == ViewMode::Details);
            }
        }
        let l = build(&e, &v, Params { mode: ViewMode::Gallery, ..params(false, false) }, SystemTime::now());
        assert!((l.items[0].width() - l.items[0].height()).abs() < 0.1, "в галерее — квадраты");
    }

    #[test]
    fn mixed_folders_share_groups() {
        let e = vec![ent("a", true, 0), ent("b", false, 0), ent("c", true, 900)];
        let v: Vec<usize> = (0..3).collect();
        let l = build(&e, &v, Params { mixed: true, ..params(false, true) }, SystemTime::now());
        let titles: Vec<&str> = l.headers.iter().map(|h| h.1.as_str()).collect();
        assert_eq!(titles, ["Сегодня", "Давно"]);
        assert!(l.styles.iter().all(|s| *s == Style::Row), "карточек папок нет");
    }

    #[test]
    fn groups_by_other_keys() {
        let mut e = vec![ent("2.txt", false, 0), ent("арбуз", false, 0), ent("Ананас", false, 0), ent("_x", false, 0)];
        e[1].size = 5;
        e[2].size = 3 << 20;
        let v: Vec<usize> = (0..4).collect();
        let names = |k| {
            let l = build(&e, &v, Params { group: Some(k), ..params(false, false) }, SystemTime::now());
            l.headers.into_iter().map(|h| h.1).collect::<Vec<_>>()
        };
        assert_eq!(names(SortKey::Name), ["0–9", "А", "Другие"]);
        assert_eq!(names(SortKey::Size)[1..3], ["Средние, до 100 МБ", "Маленькие, до 1 МБ"]);
    }

    #[test]
    fn virtual_cells_match_dense_prefix() {
        let e: Vec<Entry> = (0..1000).map(|i| ent(&format!("f{i}"), i < 3, 0)).collect();
        let v: Vec<usize> = (0..1000).collect();
        for mode in [ViewMode::Details, ViewMode::Tiles, ViewMode::Cards, ViewMode::List, ViewMode::Gallery] {
            let mut p = params(false, false);
            p.mode = mode;
            let a = build(&e, &v[..240], p, SystemTime::now());
            let b = build(&e, &v, p, SystemTime::now());
            assert!(b.uniform.is_some() && b.items.len() <= 3);
            for i in 0..240 {
                assert_eq!(a.style(i), b.style(i));
                assert!((a.rect(i).min - b.rect(i).min).length() < 0.1);
                assert!(b.visible(b.rect(i).top(), b.rect(i).bottom()).contains(&i));
            }
            assert!(b.visible(b.rect(999).center().y, b.height).contains(&999));
            assert_eq!(b.page(999, true, 700.), 999);
            assert_eq!(b.neighbor(999, 1, 0), 999);
        }
    }

    #[test]
    fn visible_range_and_page() {
        let e: Vec<Entry> = (0..1000).map(|i| ent(&format!("f{i}"), false, 0)).collect();
        let v: Vec<usize> = (0..1000).collect();
        let l = build(&e, &v, params(false, false), SystemTime::now());
        let r = l.visible(1000.0, 1500.0);
        assert!(r.len() >= 10 && r.len() <= 14, "{r:?}");
        assert!(l.page(0, true, 460.0) >= 9);
        assert_eq!(l.page(5, false, 10_000.0), 0);
    }
}
