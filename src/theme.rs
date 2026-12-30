//! Визуальный стиль в духе Fluent Design (Windows 11): палитра, шрифты, скругления.

use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Shadow, Stroke, TextStyle, Visuals,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ThemeChoice {
    #[default]
    System,
    Light,
    Dark,
}

/// Палитра интерфейса (Kometa 2). Основной текст — контраст не ниже WCAG AA.
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub interface: crate::look::Interface,
    pub dark: bool,
    /// Полоса вкладок (сливается с заголовком окна).
    pub chrome: Color32,
    /// Панель инструментов и активная вкладка.
    pub window: Color32,
    pub sidebar: Color32,
    pub content: Color32,
    pub field: Color32,
    pub card: Color32,
    pub card_border: Color32,
    pub hover: Color32,
    pub pressed: Color32,
    pub border: Color32,
    pub divider: Color32,
    pub text: Color32,
    pub text_dim: Color32,
    pub text_faint: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    pub on_accent: Color32,
    pub selection: Color32,
    pub selection_hover: Color32,
    pub selection_border: Color32,
    pub danger: Color32,
    pub success: Color32,
    pub drive_bar: Color32,
    pub drive_bar_low: Color32,
    pub menu: Color32,
}

impl Palette {
    pub fn dark() -> Self {
        let rgb = Color32::from_rgb;
        Palette {
            interface: crate::look::Interface::Personal,
            dark: true,
            chrome: rgb(0x0E, 0x0E, 0x10),
            window: rgb(0x1E, 0x1E, 0x22),
            sidebar: rgb(0x18, 0x18, 0x1B),
            content: rgb(0x14, 0x14, 0x17),
            field: rgb(0x14, 0x14, 0x17),
            card: rgb(0x1C, 0x1C, 0x20),
            card_border: rgb(0x2A, 0x2A, 0x30),
            hover: Color32::from_rgba_unmultiplied(255, 255, 255, 12),
            pressed: Color32::from_rgba_unmultiplied(255, 255, 255, 7),
            border: rgb(0x34, 0x34, 0x3B),
            divider: rgb(0x26, 0x26, 0x2B),
            text: rgb(0xF2, 0xF2, 0xF4),
            text_dim: rgb(0xA1, 0xA1, 0xAA),
            text_faint: rgb(0x8B, 0x8B, 0x94),
            accent: rgb(0x6C, 0xC4, 0xFF),
            accent_hover: rgb(0x8D, 0xD2, 0xFF),
            on_accent: rgb(0x06, 0x23, 0x3A),
            selection: Color32::from_rgba_unmultiplied(0x6C, 0xC4, 0xFF, 34),
            selection_hover: Color32::from_rgba_unmultiplied(0x6C, 0xC4, 0xFF, 48),
            selection_border: Color32::from_rgba_unmultiplied(0x6C, 0xC4, 0xFF, 107),
            danger: rgb(0xFF, 0x9B, 0x9B),
            success: rgb(0x6C, 0xCB, 0x5F),
            drive_bar: rgb(0x6C, 0xC4, 0xFF),
            drive_bar_low: rgb(0xFF, 0x8A, 0x8A),
            menu: rgb(0x26, 0x26, 0x2C),
        }
    }

    pub fn light() -> Self {
        let rgb = Color32::from_rgb;
        Palette {
            interface: crate::look::Interface::Personal,
            dark: false,
            chrome: rgb(0xE8, 0xEC, 0xF1),
            window: rgb(0xF9, 0xF9, 0xFB),
            sidebar: rgb(0xF7, 0xF7, 0xF9),
            content: rgb(0xFF, 0xFF, 0xFF),
            field: rgb(0xFF, 0xFF, 0xFF),
            card: rgb(0xFB, 0xFB, 0xFC),
            card_border: rgb(0xE6, 0xE6, 0xEA),
            hover: Color32::from_rgba_unmultiplied(0, 0, 0, 10),
            pressed: Color32::from_rgba_unmultiplied(0, 0, 0, 6),
            border: rgb(0xD9, 0xD9, 0xDE),
            divider: rgb(0xEC, 0xEC, 0xEF),
            text: rgb(0x1B, 0x1B, 0x1F),
            text_dim: rgb(0x52, 0x52, 0x5B),
            text_faint: rgb(0x6B, 0x6B, 0x74),
            accent: rgb(0x00, 0x5F, 0xB8),
            accent_hover: rgb(0x19, 0x6E, 0xBF),
            on_accent: Color32::WHITE,
            selection: Color32::from_rgba_unmultiplied(0x00, 0x5F, 0xB8, 26),
            selection_hover: Color32::from_rgba_unmultiplied(0x00, 0x5F, 0xB8, 38),
            selection_border: Color32::from_rgba_unmultiplied(0x00, 0x5F, 0xB8, 90),
            danger: rgb(0xC4, 0x2B, 0x1C),
            success: rgb(0x0F, 0x7B, 0x0F),
            drive_bar: rgb(0x00, 0x67, 0xC0),
            drive_bar_low: rgb(0xC4, 0x2B, 0x1C),
            menu: rgb(0xF9, 0xF9, 0xFB),
        }
    }

    /// Цвета плитки с расширением файла (фон, текст) для данной категории.
    pub fn kind_tile(&self, kind: crate::fs_model::FileKind) -> (Color32, Color32) {
        let c = crate::icons::kind_color(kind);
        if self.dark {
            (mix(self.content, c, 0.24), mix(c, Color32::WHITE, 0.45))
        } else {
            let bg = mix(Color32::WHITE, c, 0.13);
            (bg, readable(mix(c, Color32::BLACK, 0.18), bg, 4.5))
        }
    }

    /// Палитра с учётом личного вида: оттенок поверхностей и основной цвет.
    pub fn build(dark: bool, look: &crate::look::Look, system: Option<[u8; 3]>) -> Self {
        use crate::look::Accent;
        let mut p = if dark { Self::dark() } else { Self::light() };
        p.interface = look.interface;
        let base = look.base(dark);
        let plain = if dark { crate::look::DARK[0].1 } else { crate::look::LIGHT[0].1 };
        if base != plain {
            // Сдвиг яркости относительно области списка — как у стандартной палитры.
            let up = |d: f32| {
                let c = |v: u8| {
                    let v = v as f32;
                    let k = if dark { 1.0 + d * 0.022 } else { 1.0 };
                    (v * k + d * if dark { 0.75 } else { 1.0 }).clamp(0.0, 255.0) as u8
                };
                Color32::from_rgb(c(base[0]), c(base[1]), c(base[2]))
            };
            let d = |c: Color32| {
                let sum = |x: [u8; 3]| x.iter().map(|v| *v as f32).sum::<f32>() / 3.0;
                sum([c.r(), c.g(), c.b()]) - sum(plain)
            };
            for f in [
                &mut p.chrome,
                &mut p.window,
                &mut p.sidebar,
                &mut p.content,
                &mut p.field,
                &mut p.card,
                &mut p.card_border,
                &mut p.border,
                &mut p.divider,
                &mut p.menu,
            ] {
                *f = up(d(*f));
            }
        }
        // Use the least favourable surface, including sidebar, menu and title bar.
        let back = [p.content, p.chrome, p.menu, p.window, p.field, p.sidebar, p.card]
            .into_iter()
            .reduce(|a, b| if (luminance(a) > luminance(b)) == dark { a } else { b })
            .unwrap();
        let accent = match look.accent {
            Accent::Own => Some(if dark { DUSK_DARK } else { DUSK_LIGHT }),
            Accent::System => system.or(Some([p.accent.r(), p.accent.g(), p.accent.b()])),
            Accent::Custom(c) => Some(c),
        };
        if let Some([r, g, b]) = accent {
            let c = readable(Color32::from_rgb(r, g, b), back, 4.55);
            let a = |k: u8| Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), k);
            p.accent = c;
            p.accent_hover = mix(c, if dark { Color32::WHITE } else { Color32::BLACK }, 0.15);
            p.on_accent = if dark { Color32::BLACK } else { Color32::WHITE };
            (p.selection, p.selection_hover, p.selection_border) = if dark { (a(34), a(48), a(107)) } else { (a(26), a(38), a(90)) };
            p.drive_bar = c;
        }
        // На цветном фоне второстепенный текст тоже должен читаться.
        p.text_dim = readable(p.text_dim, back, 4.8);
        p.text_faint = readable(p.text_faint, back, 4.55);
        p
    }
}

/// Свой акцент — сумеречный, как поле знака: рядом с жёлтыми папками он не спорит с ними, а дополняет.
pub const DUSK_DARK: [u8; 3] = [0xA9, 0xAE, 0xFF];
pub const DUSK_LIGHT: [u8; 3] = [0x3D, 0x3F, 0xB5];

pub const RADIUS: u8 = 6;

fn luminance(c: Color32) -> f32 {
    let f = |v: u8| {
        let v = v as f32 / 255.0;
        if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
}

pub fn contrast(a: Color32, b: Color32) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Осветляет или затемняет цвет, пока он не станет различим на фоне.
pub fn readable(c: Color32, back: Color32, want: f32) -> Color32 {
    let to = if luminance(back) < 0.18 { Color32::WHITE } else { Color32::BLACK };
    (0..=20).map(|i| mix(c, to, i as f32 / 20.0)).find(|x| contrast(*x, back) >= want).unwrap_or(to)
}

static ROUND: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(100);

pub fn set_round(k: f32) {
    ROUND.store((k * 100.0) as u32, std::sync::atomic::Ordering::Relaxed);
}

/// Скругление с учётом личной настройки.
pub fn rad(n: u8) -> CornerRadius {
    let k = ROUND.load(std::sync::atomic::Ordering::Relaxed);
    CornerRadius::same((n as u32 * k / 100).min(28) as u8)
}

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

pub fn apply(ctx: &egui::Context, pal: &Palette) {
    let mut v = if pal.dark { Visuals::dark() } else { Visuals::light() };
    v.panel_fill = pal.content;
    v.window_fill = pal.menu;
    v.window_stroke = Stroke::new(1.0, pal.border);
    v.window_corner_radius = rad(8);
    v.menu_corner_radius = rad(10);
    v.window_shadow = Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(if pal.dark { 110 } else { 40 }) };
    v.popup_shadow = Shadow { offset: [0, 4], blur: 16, spread: 0, color: Color32::from_black_alpha(if pal.dark { 100 } else { 32 }) };
    v.extreme_bg_color = pal.field;
    v.faint_bg_color = pal.hover;
    v.hyperlink_color = pal.accent;
    v.selection.bg_fill = if pal.dark {
        Color32::from_rgba_unmultiplied(0x60, 0xCD, 0xFF, 90)
    } else {
        Color32::from_rgba_unmultiplied(0x00, 0x5F, 0xB8, 70)
    };
    v.selection.stroke = Stroke::new(1.0, pal.accent);
    v.text_cursor.stroke = Stroke::new(1.5, pal.text);
    v.override_text_color = Some(pal.text);
    v.weak_text_color = Some(pal.text_dim);
    v.error_fg_color = pal.danger;

    let rad = rad(RADIUS);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = pal.window;
    w.noninteractive.weak_bg_fill = pal.window;
    w.noninteractive.bg_stroke = Stroke::new(1.0, pal.divider);
    w.noninteractive.fg_stroke = Stroke::new(1.0, pal.text);
    w.noninteractive.corner_radius = rad;

    w.inactive.bg_fill = pal.field;
    w.inactive.weak_bg_fill = Color32::TRANSPARENT;
    w.inactive.bg_stroke = Stroke::NONE;
    w.inactive.fg_stroke = Stroke::new(1.0, pal.text);
    w.inactive.corner_radius = rad;

    w.hovered.bg_fill = pal.field;
    w.hovered.weak_bg_fill = pal.hover;
    w.hovered.bg_stroke = Stroke::NONE;
    w.hovered.fg_stroke = Stroke::new(1.0, pal.text);
    w.hovered.corner_radius = rad;
    w.hovered.expansion = 0.0;

    w.active.bg_fill = pal.field;
    w.active.weak_bg_fill = pal.pressed;
    w.active.bg_stroke = Stroke::NONE;
    w.active.fg_stroke = Stroke::new(1.0, pal.text_dim);
    w.active.corner_radius = rad;
    w.active.expansion = 0.0;

    w.open.bg_fill = pal.field;
    w.open.weak_bg_fill = pal.hover;
    w.open.bg_stroke = Stroke::NONE;
    w.open.corner_radius = rad;

    ctx.set_visuals(v);

    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(6.0, 4.0);
        s.spacing.button_padding = egui::vec2(10.0, 5.0);
        s.spacing.menu_margin = Margin::same(6);
        s.spacing.interact_size.y = 30.0;
        // Ползунок виден всегда, под курсором становится шире. Место под него выделено заранее,
        // поэтому он не закрывает содержимое.
        // «Резиновый» край — привычка macOS, в Windows списки останавливаются сразу.
        s.spacing.scroll.kinetic.rubber_band = false;
        let sc = &mut s.spacing.scroll;
        *sc = egui::style::ScrollStyle::floating();
        sc.bar_width = 11.0;
        sc.floating_width = 5.0;
        sc.floating_allocated_width = 12.0;
        sc.bar_outer_margin = 1.0;
        sc.handle_min_length = 44.0;
        sc.foreground_color = true;
        sc.dormant_handle_opacity = 0.26;
        sc.active_handle_opacity = 0.38;
        sc.interact_handle_opacity = 0.62;
        sc.dormant_background_opacity = 0.0;
        sc.active_background_opacity = 0.0;
        sc.interact_background_opacity = 0.5;
        s.text_styles = [
            (TextStyle::Small, FontId::proportional(12.0)),
            (TextStyle::Body, FontId::proportional(14.0)),
            (TextStyle::Button, FontId::proportional(14.0)),
            (TextStyle::Heading, FontId::new(20.0, FontFamily::Name("semibold".into()))),
            (TextStyle::Monospace, FontId::monospace(13.0)),
        ]
        .into();
        s.interaction.selectable_labels = false;
        s.interaction.tooltip_delay = 0.45;
        s.animation_time = 0.12;
    });
}

/// Подключает системные шрифты Windows (Segoe UI, Segoe Fluent Icons, Consolas),
/// оставляя встроенные шрифты egui как запасные.
/// Каких букв из `t` нет в Segoe UI: 1 — китайские и японские, 2 — корейские, 4 — тайские, 8 — индийские.
pub fn scripts_in(t: &str) -> u8 {
    // Every supported fallback range begins above U+07FF.
    if !t.as_bytes().iter().any(|&b| b >= 0xe0) {
        return 0;
    }
    t.chars().fold(0, |a, c| {
        a | match c as u32 {
            0x2E80..=0x31BF | 0x31F0..=0xA4CF | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFFEF | 0x20000..=0x3FFFF => 1,
            0x1100..=0x11FF | 0xA960..=0xA97F | 0xAC00..=0xD7FF => 2,
            0x0E00..=0x0EFF => 4,
            0x0900..=0x0DFF => 8,
            _ => 0,
        }
    })
}

/// Запасные шрифты Windows для `scripts_in`; из каждой строки берём первый найденный.
const SCRIPT_FONTS: &[(u8, &[&str])] = &[
    (1, &["YuGothM.ttc", "msgothic.ttc"]),
    (1, &["msyh.ttc", "simsun.ttc", "NotoSansCJK-Regular.ttc"]),
    (2, &["malgun.ttf", "NotoSansCJK-Regular.ttc"]),
    (4, &["LeelawUI.ttf", "tahoma.ttf"]),
    (8, &["Nirmala.ttc", "Nirmala.ttf"]),
];

/// `own` — личный шрифт, `scripts` — какие запасные наборы букв подключить (см. `scripts_in`).
pub fn install_fonts(ctx: &egui::Context, own: &str, scripts: u8) {
    let mut fonts = FontDefinitions::default();
    let fonts_dir = std::env::var_os("WINDIR")
        .map(|w| std::path::PathBuf::from(w).join("Fonts"))
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows\Fonts"));
    let load = |names: &[&str]| -> Option<Vec<u8>> { names.iter().find_map(|n| std::fs::read(fonts_dir.join(n)).ok()) };
    let defaults_prop = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let defaults_mono = fonts.families.get(&FontFamily::Monospace).cloned().unwrap_or_default();

    // Личный шрифт: из списка или файл пользователя. Segoe UI остаётся запасным.
    let pick = crate::look::FONTS.iter().find(|f| f.0 == own);
    let read = |n: &str| if std::path::Path::new(n).is_absolute() { std::fs::read(n).ok() } else { load(&[n]) };
    let (own_r, own_b) = match pick {
        Some(f) => (read(f.1), read(f.2)),
        None if own.is_empty() => (None, None),
        None => (read(own).filter(|d| valid_font(d)), None),
    };
    let mut prop = Vec::new();
    let regular = own_r.map(|d| Arc::new(FontData::from_owned(d)));
    if let Some(d) = regular.clone() {
        fonts.font_data.insert("own".into(), d);
        prop.push("own".to_string());
    }
    if let Some(d) = load(&["segoeui.ttf"]) {
        fonts.font_data.insert("segoe".into(), Arc::new(FontData::from_owned(d)));
        prop.push("segoe".to_string());
    }
    prop.extend(defaults_prop.iter().cloned());
    let mut extra = Vec::new();
    for (i, (bit, names)) in SCRIPT_FONTS.iter().enumerate() {
        if scripts & bit != 0
            && let Some(d) = load(names)
        {
            fonts.font_data.insert(format!("script-{i}"), Arc::new(FontData::from_owned(d)));
            extra.push(format!("script-{i}"));
        }
    }
    prop.extend(extra.iter().cloned());
    fonts.families.insert(FontFamily::Proportional, prop.clone());

    let mut semi = Vec::new();
    if let Some(d) = own_b.map(|d| Arc::new(FontData::from_owned(d))).or(regular) {
        fonts.font_data.insert("own-bold".into(), d);
        semi.push("own-bold".to_string());
    }
    if let Some(d) = load(&["seguisb.ttf", "segoeuib.ttf"]) {
        fonts.font_data.insert("segoe-semibold".into(), Arc::new(FontData::from_owned(d)));
        semi.push("segoe-semibold".to_string());
    }
    semi.extend(prop.iter().cloned());
    fonts.families.insert(FontFamily::Name("semibold".into()), semi);

    let mut mono = Vec::new();
    if let Some(d) = load(&["CascadiaMono.ttf", "consola.ttf"]) {
        fonts.font_data.insert("mono".into(), Arc::new(FontData::from_owned(d)));
        mono.push("mono".to_string());
    }
    mono.extend(defaults_mono);
    mono.extend(extra);
    fonts.families.insert(FontFamily::Monospace, mono);

    let mut icons = Vec::new();
    if let Some(d) = load(&["SegoeIcons.ttf", "segmdl2.ttf"]) {
        fonts.font_data.insert("icons".into(), Arc::new(FontData::from_owned(d)));
        icons.push("icons".to_string());
        crate::icons::ICON_FONT.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    icons.extend(prop);
    fonts.families.insert(FontFamily::Name("icons".into()), icons);

    ctx.set_fonts(fonts);
}

/// Чужой файл шрифта сначала проверяем: испорченный уронил бы программу при первом же тексте.
pub fn valid_font(d: &[u8]) -> bool {
    let mut db = cosmic_text::fontdb::Database::new();
    db.load_font_data(d.to_vec());
    db.faces().next().is_some_and(|f| f.index == 0)
}

#[cfg(test)]
mod tests {
    #[test]
    fn fallback_ranges() {
        assert_eq!(super::scripts_in("report Отчёт 123"), 0);
        assert_eq!(super::scripts_in("日한กक"), 15);
    }

    use super::*;
    use crate::look::{Accent, Look, presets};

    #[test]
    fn every_style_is_readable() {
        let mut all = presets();
        for (n, _) in crate::look::DARK {
            all.push((n, Some(true), Look { dark: n.to_string(), ..Default::default() }));
        }
        for (n, _) in crate::look::LIGHT {
            all.push((n, Some(false), Look { light: n.to_string(), ..Default::default() }));
        }
        for c in [[0, 0, 0], [255, 255, 255], [255, 0, 0], [0, 0, 255], [255, 255, 0]] {
            all.push((
                "свой",
                None,
                Look { accent: Accent::Custom(c), dark: "Свой".into(), light: "Свой".into(), tint: c, ..Default::default() },
            ));
        }
        for (n, _, l) in all {
            for dark in [true, false] {
                let p = Palette::build(dark, &l, None);
                for (what, c, back, min) in [
                    ("текст", p.text, p.content, 7.0),
                    ("подписи", p.text_dim, p.window, 4.5),
                    ("бледный", p.text_faint, p.window, 3.9),
                    ("акцент", p.accent, p.content, 3.9),
                    ("на кнопке", p.on_accent, p.accent, 3.9),
                ] {
                    assert!(contrast(c, back) >= min, "{n}, тёмная {dark}, {what}: {}", contrast(c, back));
                }
            }
        }
    }
}
