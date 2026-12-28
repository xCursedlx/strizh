//! Иконки: глифы Segoe Fluent Icons для панелей и векторная отрисовка
//! папок, файлов и дисков (чёткие на любом масштабе, без растровых ресурсов).

use std::sync::atomic::{AtomicBool, Ordering};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontFamily, FontId, Painter, Pos2, Rect, RichText, Shape, Stroke, StrokeKind, pos2, vec2,
};

use crate::fs_model::FileKind;

/// Загружен ли шрифт с иконками (Segoe Fluent Icons / Segoe MDL2 Assets).
pub static ICON_FONT: AtomicBool = AtomicBool::new(false);

pub mod glyph {
    pub const BACK: char = '\u{E72B}';
    pub const FORWARD: char = '\u{E72A}';
    pub const UP: char = '\u{E74A}';
    pub const REFRESH: char = '\u{E72C}';
    pub const SEARCH: char = '\u{E721}';
    pub const HOME: char = '\u{E80F}';
    pub const DESKTOP: char = '\u{E7F4}';
    pub const DOWNLOAD: char = '\u{E896}';
    pub const DOCUMENT: char = '\u{E8A5}';
    pub const PICTURE: char = '\u{E8B9}';
    pub const MUSIC: char = '\u{E8D6}';
    pub const VIDEO: char = '\u{E714}';
    pub const PIN: char = '\u{E718}';
    pub const UNPIN: char = '\u{E77A}';
    pub const DELETE: char = '\u{E74D}';
    pub const RENAME: char = '\u{E8AC}';
    pub const COPY: char = '\u{E8C8}';
    pub const CUT: char = '\u{E8C6}';
    pub const PASTE: char = '\u{E77F}';
    pub const NEW_FOLDER: char = '\u{E8F4}';
    pub const ADD: char = '\u{E710}';
    pub const SORT: char = '\u{E8CB}';
    pub const LIST: char = '\u{E8FD}';
    pub const GRID: char = '\u{ECA5}';
    pub const MORE: char = '\u{E712}';
    pub const CHEVRON_RIGHT: char = '\u{E76C}';
    pub const CHEVRON_DOWN: char = '\u{E70D}';
    pub const CLOSE: char = '\u{E711}';
    pub const DRIVE: char = '\u{EDA2}';
    pub const PC: char = '\u{E7F8}';
    pub const TERMINAL: char = '\u{E756}';
    pub const INFO: char = '\u{E946}';
    pub const PREVIEW: char = '\u{E8A1}';
    pub const EYE: char = '\u{E890}';
    pub const SUN: char = '\u{E706}';
    pub const MOON: char = '\u{E708}';
    pub const LINK: char = '\u{E71B}';
    pub const CHEVRON_LEFT: char = '\u{E76B}';
    pub const RECENT: char = '\u{E81C}';
    pub const PICTURE_FOLDER: char = '\u{E8DA}';
    pub const OPEN: char = '\u{E838}';
    pub const FOLDER: char = '\u{E8B7}';
    pub const OPEN_WITH: char = '\u{E7AC}';
    pub const NEW_TAB: char = '\u{E8A7}';
    pub const CHECK: char = '\u{E73E}';
    pub const STAR: char = '\u{E734}';
    pub const NEW_FILE: char = '\u{E8E5}';
    pub const WARNING: char = '\u{E7BA}';
    pub const ARROW_UP_SMALL: char = '\u{E70E}';
    pub const SETTINGS: char = '\u{E713}';
    pub const ADMIN: char = '\u{E7EF}';
    pub const MOVE_TO: char = '\u{E8DE}';
    pub const PACKAGE: char = '\u{E7B8}';
    pub const TAG: char = '\u{E8EC}';
    pub const PALETTE: char = '\u{E790}';
    pub const CODE: char = '\u{E943}';
    pub const FILTER: char = '\u{E71C}';
    pub const EJECT: char = '\u{F847}';
    pub const SPLIT: char = '\u{E89F}';
    pub const MAP: char = '\u{EB05}';
    pub const CLOUD: char = '\u{E753}';
    pub const KEYBOARD: char = '\u{E765}';
}

/// Запасные символы, если шрифт иконок недоступен (не Windows).
fn fallback(c: char) -> &'static str {
    use glyph::*;
    match c {
        BACK => "←",
        FORWARD => "→",
        UP => "↑",
        REFRESH => "⟳",
        SEARCH => "🔍",
        HOME => "⌂",
        DESKTOP => "▭",
        DOWNLOAD => "⇩",
        DOCUMENT | NEW_FILE => "▤",
        PICTURE => "▨",
        MUSIC => "♪",
        VIDEO => "▶",
        PIN | STAR => "★",
        UNPIN => "☆",
        DELETE => "🗑",
        RENAME => "✎",
        COPY => "⧉",
        CUT => "✂",
        PASTE => "📋",
        NEW_FOLDER | ADD => "+",
        SORT => "⇅",
        LIST => "☰",
        GRID => "▦",
        MORE => "⋯",
        CHEVRON_RIGHT => "›",
        CHEVRON_LEFT => "‹",
        CHEVRON_DOWN | ARROW_UP_SMALL => "⌄",
        CLOSE => "✕",
        DRIVE => "▬",
        PC => "🖥",
        TERMINAL => ">_",
        INFO => "ℹ",
        PREVIEW | EYE => "◫",
        SUN => "☀",
        MOON => "☾",
        LINK => "🔗",
        OPEN_WITH | OPEN => "↗",
        NEW_TAB => "+",
        CHECK => "✔",
        WARNING => "⚠",
        SETTINGS => "⚙",
        _ => "•",
    }
}

pub fn has_icon_font() -> bool {
    ICON_FONT.load(Ordering::Relaxed)
}

pub fn icon_font(size: f32) -> FontId {
    if has_icon_font() { FontId::new(size, FontFamily::Name("icons".into())) } else { FontId::proportional(size) }
}

pub fn icon_str(c: char) -> String {
    if has_icon_font() { c.to_string() } else { fallback(c).to_string() }
}

/// Глиф как RichText (для кнопок и пунктов меню).
pub fn icon(c: char, size: f32) -> RichText {
    RichText::new(icon_str(c)).font(icon_font(size))
}

pub fn paint_glyph(p: &Painter, center: Pos2, c: char, size: f32, color: Color32) {
    p.text(center, Align2::CENTER_CENTER, icon_str(c), icon_font(size), color);
}

/// Фирменный цвет категории файла.
pub fn kind_color(kind: FileKind) -> Color32 {
    match kind {
        FileKind::Folder => Color32::from_rgb(0xF5, 0xB8, 0x2E),
        FileKind::Image => Color32::from_rgb(0x12, 0xA1, 0x6B),
        FileKind::Video => Color32::from_rgb(0x8E, 0x44, 0xEC),
        FileKind::Audio => Color32::from_rgb(0xE0, 0x3E, 0x7A),
        FileKind::Archive => Color32::from_rgb(0xD9, 0x8A, 0x00),
        FileKind::Pdf => Color32::from_rgb(0xD9, 0x30, 0x25),
        FileKind::Document => Color32::from_rgb(0x1F, 0x6F, 0xEB),
        FileKind::Spreadsheet => Color32::from_rgb(0x10, 0x7C, 0x41),
        FileKind::Presentation => Color32::from_rgb(0xD3, 0x5B, 0x1E),
        FileKind::Code => Color32::from_rgb(0x5B, 0x5B, 0xD6),
        FileKind::Text => Color32::from_rgb(0x70, 0x78, 0x82),
        FileKind::Executable => Color32::from_rgb(0x00, 0x8C, 0xBA),
        FileKind::Font => Color32::from_rgb(0x4F, 0x7A, 0x28),
        FileKind::DiskImage => Color32::from_rgb(0x55, 0x5E, 0x6B),
        FileKind::Shortcut => Color32::from_rgb(0x3B, 0x82, 0xF6),
        FileKind::Other => Color32::from_rgb(0x8A, 0x93, 0x9E),
    }
}

fn square(rect: Rect) -> Rect {
    let s = rect.width().min(rect.height());
    Rect::from_center_size(rect.center(), vec2(s, s))
}

/// Цвет папок по умолчанию (0 — обычный жёлтый).
static FOLDER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

pub fn set_folder_color(c: Option<[u8; 3]>) {
    let v = c.map_or(0, |c| 0xFF00_0000 | (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32);
    FOLDER.store(v, Ordering::Relaxed);
}

pub fn paint_folder(p: &Painter, rect: Rect, open_hint: bool) {
    paint_folder_as(p, rect, open_hint, None, None)
}

/// Папка своего цвета и со значком на передней стенке.
pub fn paint_folder_as(p: &Painter, rect: Rect, open_hint: bool, color: Option<[u8; 3]>, mark: Option<char>) {
    let common = match FOLDER.load(Ordering::Relaxed) {
        0 => None,
        v => Some([(v >> 16) as u8, (v >> 8) as u8, v as u8]),
    };
    let r = square(rect);
    let s = r.width();
    let x0 = r.left();
    let x1 = r.right();
    let y0 = r.top() + s * 0.14;
    let y1 = r.bottom() - s * 0.12;
    let rad = (s * 0.08).clamp(1.0, 6.0);
    let (front, back) = match color.or(common) {
        Some([r, g, b]) => {
            let c = Color32::from_rgb(r, g, b);
            (c, crate::theme::mix(c, Color32::BLACK, 0.24))
        }
        None => (Color32::from_rgb(0xFF, 0xC8, 0x3D), Color32::from_rgb(0xE0, 0x9A, 0x12)),
    };
    // Ушко папки.
    p.rect_filled(Rect::from_min_max(pos2(x0, y0), pos2(x0 + s * 0.44, y0 + s * 0.22)), CornerRadius::same(rad as u8), back);
    // Задняя стенка.
    p.rect_filled(Rect::from_min_max(pos2(x0, y0 + s * 0.08), pos2(x1, y1)), CornerRadius::same(rad as u8), back);
    // Передняя стенка.
    let ft = y0 + if open_hint { s * 0.30 } else { s * 0.22 };
    p.rect_filled(Rect::from_min_max(pos2(x0, ft), pos2(x1, y1)), CornerRadius::same(rad as u8), front);
    if s >= 32.0 {
        p.line_segment(
            [pos2(x0 + rad, ft + 1.0), pos2(x1 - rad, ft + 1.0)],
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 110)),
        );
    }
    if let Some(m) = mark {
        let c = pos2(r.center().x, (ft + y1) / 2.0);
        // На мелкой папке значок занимает почти всю стенку — иначе его не разобрать.
        paint_glyph(p, c, m, if s < 28.0 { s * 0.5 } else { s * 0.36 }, crate::theme::mix(front, Color32::BLACK, 0.62));
    }
}

pub fn paint_file(p: &Painter, rect: Rect, kind: FileKind, ext: &str, large: bool) {
    let r = square(rect);
    let s = r.width();
    if kind == FileKind::Folder {
        return paint_folder(p, rect, false);
    }
    let w = s * 0.74;
    let h = s * 0.94;
    let l = r.center().x - w / 2.0;
    let t = r.center().y - h / 2.0;
    let rr = l + w;
    let b = t + h;
    let f = w * 0.30;
    let accent = kind_color(kind);
    let page = Color32::from_rgb(0xFB, 0xFB, 0xFB);
    let edge = Color32::from_rgb(0xB9, 0xBE, 0xC6);
    let body = vec![pos2(l, t), pos2(rr - f, t), pos2(rr, t + f), pos2(rr, b), pos2(l, b)];
    p.add(Shape::convex_polygon(body, page, Stroke::new((s / 40.0).clamp(0.8, 1.2), edge)));
    p.add(Shape::convex_polygon(
        vec![pos2(rr - f, t), pos2(rr - f, t + f), pos2(rr, t + f)],
        Color32::from_rgb(0xDD, 0xE1, 0xE6),
        Stroke::new((s / 40.0).clamp(0.8, 1.2), edge),
    ));

    if large && s >= 40.0 {
        // Цветная плашка с расширением — читается издалека.
        let label = if ext.is_empty() { "FILE".to_string() } else { ext.to_uppercase() };
        let label: String = label.chars().take(4).collect();
        let bh = s * 0.24;
        let badge = Rect::from_min_max(pos2(l - s * 0.06, b - bh - s * 0.12), pos2(rr - s * 0.06, b - s * 0.12));
        p.rect_filled(badge, CornerRadius::same((s * 0.05) as u8), accent);
        p.text(badge.center(), Align2::CENTER_CENTER, label, FontId::new(bh * 0.62, FontFamily::Name("semibold".into())), Color32::WHITE);
        // Декоративные «строки» текста.
        let lc = Color32::from_rgb(0xD5, 0xD9, 0xDF);
        for i in 0..3 {
            let y = t + f + s * 0.08 + i as f32 * s * 0.085;
            let x_end = if i == 2 { l + w * 0.5 } else { rr - w * 0.16 };
            p.line_segment([pos2(l + w * 0.16, y), pos2(x_end, y)], Stroke::new((s / 28.0).max(1.0), lc));
        }
    } else {
        // Маленький размер: цветная полоса внизу листа.
        let bar = Rect::from_min_max(pos2(l + w * 0.18, b - h * 0.34), pos2(rr - w * 0.18, b - h * 0.14));
        p.rect_filled(bar, CornerRadius::same(1), accent);
    }
    if kind == FileKind::Shortcut {
        let a = Rect::from_min_size(pos2(l - 1.0, b - s * 0.36), vec2(s * 0.36, s * 0.36));
        p.rect_filled(a, CornerRadius::same(2), Color32::WHITE);
        p.rect_stroke(a, CornerRadius::same(2), Stroke::new(1.0, edge), StrokeKind::Inside);
        p.arrow(
            pos2(a.left() + a.width() * 0.3, a.bottom() - a.height() * 0.3),
            vec2(a.width() * 0.4, -a.height() * 0.4),
            Stroke::new(1.4, Color32::from_rgb(0x1F, 0x6F, 0xEB)),
        );
    }
}

pub fn paint_entry_icon(p: &Painter, rect: Rect, kind: FileKind, ext: &str, large: bool) {
    if kind == FileKind::Folder { paint_folder(p, rect, false) } else { paint_file(p, rect, kind, ext, large) }
}

pub fn paint_drive(p: &Painter, rect: Rect, system: bool, removable: bool) {
    let r = square(rect);
    let s = r.width();
    let body = Rect::from_center_size(r.center() + vec2(0.0, s * 0.12), vec2(s * 0.92, s * 0.42));
    let rad = CornerRadius::same((s * 0.09) as u8);
    let top = Color32::from_rgb(0x9A, 0xA4, 0xB1);
    let bottom = Color32::from_rgb(0x6B, 0x75, 0x82);
    p.rect_filled(body, rad, bottom);
    p.rect_filled(Rect::from_min_max(body.min, pos2(body.right(), body.center().y)), rad, top);
    let led = if removable { Color32::from_rgb(0xFF, 0xB0, 0x20) } else { Color32::from_rgb(0x4A, 0xDE, 0x80) };
    p.circle_filled(pos2(body.right() - s * 0.14, body.center().y + s * 0.08), (s * 0.04).max(1.2), led);
    if system {
        // Логотип Windows из четырёх квадратов над диском.
        let q = s * 0.13;
        let g = s * 0.02;
        let o = pos2(r.center().x - q - g / 2.0, body.top() - 2.0 * q - g - s * 0.04);
        let c = Color32::from_rgb(0x00, 0x78, 0xD4);
        for (dx, dy) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
            p.rect_filled(Rect::from_min_size(pos2(o.x + dx * (q + g), o.y + dy * (q + g)), vec2(q, q)), CornerRadius::ZERO, c);
        }
    }
}

/// Иконка приложения для окна (рисуется один раз при старте в RGBA-буфер).
pub fn window_icon() -> egui::IconData {
    let bytes = include_bytes!("../assets/icon-256.png");
    eframe::icon_data::from_png_bytes(bytes).unwrap_or_default()
}
