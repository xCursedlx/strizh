#![allow(deprecated)]
//! Отрисовка интерфейса Kometa 2. Каждый кадр собирает список `Action`, которые затем
//! применяются в `App::apply` — так UI-код не держит изменяемых заимствований состояния.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Area, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Frame, Galley, Id, Key, Margin, Order, Painter,
    Panel, Popup, Rect, Response, RichText, ScrollArea, Sense, Shape, Stroke, StrokeKind, TextEdit, Ui, UiBuilder, pos2,
    text::{CCursor, CCursorRange, LayoutJob, TextFormat, TextWrapping},
    vec2,
};

use crate::anim;
use crate::app::{Action, App, DropMode, LABEL_COLORS, Preview, ViewMode, label_color};
use crate::archive;
use crate::fs_model::{self, Cat, Entry, FileKind, SortKey, SortSpec, format_size, format_time, plural};
use crate::history;
use crate::icons::{self, glyph, kind_color, paint_drive, paint_entry_icon, paint_folder, paint_glyph};
use crate::layout::{self, Style};
use crate::palette::Target;
use crate::platform::{self, Drive, DriveKind};
use crate::theme::{Palette, ThemeChoice, mix, rad};

#[cfg(test)]
mod audit;
mod dialogs;
mod journal;
mod md;
mod picker;
pub mod reach;
mod settings;
mod sidebar;
mod tools;

use egui::WidgetType as Wt;
use reach::Say;

use crate::look::Interface;
#[derive(Clone, Copy)]
struct Navigation {
    height: f32,
    tab_max: f32,
    padding: i8,
    place: f32,
    tree: f32,
    gap: f32,
}
impl Interface {
    fn navigation(self) -> Navigation {
        match self {
            Self::Personal => Navigation { height: 36., tab_max: 230., padding: 9, place: 31., tree: 28., gap: 8. },
            Self::Fluent => Navigation { height: 40., tab_max: 246., padding: 9, place: 36., tree: 32., gap: 8. },
            Self::Minimal => Navigation { height: 30., tab_max: 172., padding: 4, place: 26., tree: 24., gap: 4. },
            Self::Pro => Navigation { height: 34., tab_max: 206., padding: 6, place: 30., tree: 27., gap: 5. },
        }
    }
}
#[derive(Clone, Copy)]
struct FilePanel {
    status: f32,
    preview_pad: i8,
    property: f32,
    picture: f32,
    selection: f32,
}
impl Interface {
    fn files(self) -> FilePanel {
        match self {
            Self::Personal => FilePanel { status: 30., preview_pad: 18, property: 32., picture: 180., selection: 48. },
            Self::Fluent => FilePanel { status: 34., preview_pad: 18, property: 34., picture: 232., selection: 52. },
            Self::Minimal => FilePanel { status: 26., preview_pad: 10, property: 24., picture: 132., selection: 38. },
            Self::Pro => FilePanel { status: 30., preview_pad: 12, property: 26., picture: 164., selection: 42. },
        }
    }
}

fn selection_width(width: f32, badge: f32, size: f32, buttons: &mut [f32], mode: Interface) -> (f32, bool, bool, bool) {
    let limit = (width - 16.).max(0.);
    let base = 64. + badge;
    let compact = mode == Interface::Minimal || base + size + buttons.iter().sum::<f32>() > limit;
    if compact {
        buttons.fill(match mode {
            Interface::Minimal => 30.,
            Interface::Pro => 34.,
            _ => 38.,
        });
    }
    let mut body = base + buttons.iter().sum::<f32>();
    let overflow = body > limit;
    if overflow {
        body = base + 36.;
    }
    let with_size = size > 0. && body + size <= limit;
    (body + if with_size { size } else { 0. }, compact, with_size, overflow)
}

fn search_badge(mode: Interface, count: usize, pending: bool, running: bool, truncated: bool) -> String {
    if pending {
        return "Enter".into();
    }
    let suffix = if truncated {
        "+"
    } else if running {
        "…"
    } else {
        ""
    };
    let count = fs_model::format_count(count);
    match mode {
        Interface::Fluent => format!("Найдено {count}{suffix}"),
        Interface::Pro => format!("Σ {count}{suffix}"),
        _ => format!("{count}{suffix}"),
    }
}

fn job_percent(pr: &crate::ops::Progress) -> Option<u32> {
    if pr.total_bytes == 0 && pr.total_files == 0 {
        return None;
    }
    let pct = (pr.fraction().clamp(0., 1.) * 100.).floor() as u32;
    Some(if pr.done_bytes < pr.total_bytes || pr.done_files < pr.total_files { pct.min(99) } else { pct })
}

fn draw_job(ui: &mut Ui, pal: &Palette, j: &crate::app::Job, thickness: f32, actions: &mut Vec<Action>) {
    let ctx = ui.ctx().clone();
    let pr = j
        .progress
        .lock()
        .map(|p| crate::ops::Progress {
            total_bytes: p.total_bytes,
            done_bytes: p.done_bytes,
            total_files: p.total_files,
            done_files: p.done_files,
            paused: p.paused,
            current: p.current.clone(),
            ask: p.ask.clone(),
            ..Default::default()
        })
        .unwrap_or_default();
    let tint = if pr.ask.is_some() {
        pal.danger
    } else if pr.paused {
        pal.text_dim
    } else {
        pal.accent
    };
    let percent = job_percent(&pr);
    let pro = pal.interface == Interface::Pro;
    let minimal = pal.interface == Interface::Minimal;
    let transfer = matches!(j.kind, crate::app::JobKind::Copy | crate::app::JobKind::Move);
    ui.horizontal(|ui| {
        if let Some(pct) = percent {
            ui.label(RichText::new(format!("{pct}%")).font(semibold(13.)).color(tint));
        }
        let label_width = (ui.available_width() - 68.).max(1.);
        ui.allocate_ui_with_layout(vec2(label_width, 22.), egui::Layout::left_to_right(Align::Center), |ui| {
            ui.add(egui::Label::new(RichText::new(&j.label).font(semibold(13.0))).truncate()).on_hover_text(&j.label);
        });
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            let (r, resp) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
            ui.painter().rect_filled(r, rad(5), hover_fill(ui, resp.id, resp.hovered(), pal));
            paint_glyph(ui.painter(), r.center(), glyph::CLOSE, 9.0, pal.text_dim);
            if resp.on_hover_text("Отменить").say(Wt::Button, format!("Отменить: {}", j.label)).clicked() {
                actions.push(Action::CancelJob(j.id));
            }
            if pr.total_bytes > 0 {
                let (r, resp) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
                ui.painter().rect_filled(r, rad(5), hover_fill(ui, resp.id, resp.hovered(), pal));
                let c = r.center();
                if pr.paused {
                    let pts = vec![c + vec2(-3.0, -4.5), c + vec2(4.5, 0.0), c + vec2(-3.0, 4.5)];
                    ui.painter().add(Shape::convex_polygon(pts, pal.accent, Stroke::NONE));
                } else {
                    for x in [-2.5, 2.5] {
                        ui.painter().rect_filled(Rect::from_center_size(c + vec2(x, 0.0), vec2(2.4, 9.0)), 1.0, pal.text_dim);
                    }
                }
                let tip = if pr.paused { "Продолжить" } else { "Пауза" };
                if resp.on_hover_text(tip).say(Wt::Button, format!("{tip}: {}", j.label)).clicked() {
                    actions.push(Action::PauseJob(j.id));
                }
            }
        });
    });
    let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), thickness), Sense::hover());
    ui.painter().rect_filled(bar, rad(2), pal.divider);
    let f = anim::value(&ctx, Id::new(("job-p", j.id)), pr.fraction().clamp(0.0, if percent == Some(99) { 0.99 } else { 1.0 }), 0.25);
    ui.painter().rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * f, bar.height())), rad(2), tint);
    let detail = if pr.total_bytes > 0 {
        let speed = j.meter.borrow_mut().tick(pr.done_bytes, pr.paused, Instant::now());
        let pace = match speed {
            _ if pr.ask.is_some() => " · ждёт ответа".to_string(),
            _ if pr.paused => " · пауза".to_string(),
            Some(v) => {
                let left = crate::app::time_left(pr.total_bytes.saturating_sub(pr.done_bytes), v);
                format!(" · {}/с · {left}", format_size(v as u64))
            }
            None => String::new(),
        };
        format!("{} из {}{pace}", format_size(pr.done_bytes), format_size(pr.total_bytes))
    } else {
        if pr.ask.is_some() {
            "Ожидается ответ".to_string()
        } else if pr.paused {
            "Пауза".to_string()
        } else if pr.total_files > 0 {
            format!("Файлы: {} из {}", pr.done_files, pr.total_files)
        } else if pr.current.is_empty() {
            "Подготовка…".to_string()
        } else {
            pr.current.clone()
        }
    };
    ui.add(egui::Label::new(RichText::new(&detail).size(12.0).color(pal.text_dim)).truncate()).on_hover_text(&detail);
    if pro && transfer {
        if pr.total_files > 0 && pr.total_bytes > 0 {
            ui.label(RichText::new(format!("Файлы: {} / {}", pr.done_files, pr.total_files)).monospace().size(12.).color(pal.text_dim));
        }
        if !j.dest.as_os_str().is_empty() {
            let dest = format!("→ {}", j.dest.display());
            ui.add(egui::Label::new(RichText::new(&dest).size(12.).color(pal.text_dim)).truncate()).on_hover_text(&dest);
        }
    }
    if (pr.total_bytes > 0 || pr.total_files > 0) && !pr.current.is_empty() && !minimal {
        ui.add(egui::Label::new(RichText::new(&pr.current).size(12.0).color(pal.text_faint)).truncate()).on_hover_text(&pr.current);
    }
    ui.add_space(if minimal { 2. } else { 6. });
}

fn status_summary(mode: Interface, total: usize, selected: usize, bytes: u64, details: &str) -> String {
    if selected == 0 {
        return if mode == Interface::Minimal {
            plural(total, "элемент", "элемента", "элементов")
        } else {
            details.to_owned()
        };
    }
    let mut info = match mode {
        Interface::Minimal => format!("{selected} / {total}"),
        Interface::Pro => format!("Выбрано {selected} из {total}"),
        _ => format!("Выбрано {}", plural(selected, "элемент", "элемента", "элементов")),
    };
    if bytes > 0 {
        info.push_str(&format!(" · {}", format_size(bytes)));
    }
    info
}

impl Palette {
    fn menu_height(&self) -> f32 {
        match self.interface {
            Interface::Minimal => 26.,
            Interface::Pro => 29.,
            Interface::Fluent => 34.,
            Interface::Personal => 32.,
        }
    }
}
const MENU_W: f32 = 272.0;

/// Нажат Enter, и он относится к окну целиком, а не к кнопке, выбранной по Tab.
fn enter_free(ui: &Ui) -> bool {
    let button = !reach::at_root(ui.ctx()) && ui.memory(|m| m.focused()).is_some_and(|id| TextEdit::load_state(ui.ctx(), id).is_none());
    !button && ui.input(|i| i.key_pressed(Key::Enter))
}

/// Под этим номером хранится набранный текст при правке имени.
pub fn rename_id(serial: u64) -> Id {
    Id::new(("rename-field", serial))
}

fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}

fn elided(p: &Painter, text: &str, font: FontId, color: Color32, max_w: f32) -> Arc<Galley> {
    let mut job = LayoutJob::single_section(text.to_owned(), TextFormat::simple(font, color));
    job.wrap = TextWrapping { max_width: max_w.max(8.0), max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
    p.layout_job(job)
}

// Сохраняем номер копии и расширение, если имя не помещается.
fn file_name_label(p: &Painter, name: &str, font: FontId, color: Color32, width: f32) -> (Arc<Galley>, bool) {
    let full = elided(p, name, font.clone(), color, width);
    if !full.elided {
        return (full, false);
    }
    let chars: Vec<_> = name.char_indices().map(|(i, _)| i).collect();
    if chars.len() < 4 {
        return (full, true);
    }
    let mut best = full;
    let (mut lo, mut hi) = (2, chars.len() - 1);
    while lo <= hi {
        let n = (lo + hi) / 2;
        let tail = (n / 2).min(14);
        let short = format!("{}…{}", &name[..chars[n - tail]], &name[chars[chars.len() - tail]..]);
        let g = elided(p, &short, font.clone(), color, width);
        if g.elided {
            hi = n - 1;
        } else {
            best = g;
            lo = n + 1;
        }
    }
    (best, true)
}

/// Полный путь целиком, в несколько строк; щелчок копирует его.
fn path_row(ui: &mut Ui, pal: &Palette, title: &str, path: &str, actions: &mut Vec<Action>) {
    let w = ui.available_width();
    let mut job = LayoutJob::single_section(path.to_owned(), TextFormat::simple(FontId::proportional(13.0), pal.text));
    job.wrap = TextWrapping { max_width: w, max_rows: 5, break_anywhere: false, overflow_character: Some('…') };
    let g = ui.painter().layout_job(job);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 30.0 + g.size().y + 8.0), Sense::click());
    let p = ui.painter();
    let back = rect.expand2(vec2(8.0, 0.0)).shrink2(vec2(0.0, 2.0));
    p.rect_filled(back, rad(7), hover_fill(ui, resp.id, resp.hovered(), pal));
    let y = rect.top() + 16.0;
    p.text(pos2(rect.left(), y), Align2::LEFT_CENTER, title, FontId::proportional(13.0), pal.text_dim);
    let ink = if resp.hovered() { pal.accent } else { pal.text_dim };
    let t = p.text(pos2(rect.right(), y), Align2::RIGHT_CENTER, "Копировать", FontId::proportional(12.0), ink);
    paint_glyph(p, pos2(t.left() - 12.0, y), glyph::COPY, 12.0, ink);
    p.galley(pos2(rect.left(), rect.top() + 28.0), g, pal.text);
    let resp = resp.say(Wt::Button, format!("Копировать путь {path}"));
    if resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(path).clicked() {
        actions.push(Action::CopyText(path.to_owned()));
    }
}

fn wrapped(p: &Painter, text: &str, font: FontId, color: Color32, max_w: f32, rows: usize, center: bool) -> Arc<Galley> {
    let mut job = LayoutJob::single_section(text.to_owned(), TextFormat::simple(font, color));
    job.wrap = TextWrapping { max_width: max_w, max_rows: rows, break_anywhere: false, overflow_character: Some('…') };
    if center {
        job.halign = Align::Center;
    }
    p.layout_job(job)
}

/// Подсветка, плавно появляющаяся при наведении.
fn hover_fill(ui: &Ui, id: Id, hovered: bool, pal: &Palette) -> Color32 {
    let k = anim::flag(ui.ctx(), id.with("hv"), hovered, 0.1);
    pal.hover.gamma_multiply(k)
}

/// Подсказка с клавишами: «Обновить (F5)». Если сочетание поменяли в настройках, показывает новое.
fn keyed(tip: &str) -> String {
    let Some((a, b)) = tip.split_once('(').and_then(|(a, x)| x.split_once(')').map(|(k, b)| (format!("{a}({}", crate::keys::label(k)), b)))
    else {
        return tip.to_string();
    };
    format!("{a}){b}")
}

fn icon_button(ui: &mut Ui, pal: &Palette, g: char, tip: &str, enabled: bool) -> Response {
    icon_control(ui, pal, g, tip, enabled, Interface::Personal)
}
fn nav_button(ui: &mut Ui, pal: &Palette, g: char, tip: &str, enabled: bool) -> Response {
    icon_control(ui, pal, g, tip, enabled, pal.interface)
}
fn icon_control(ui: &mut Ui, pal: &Palette, g: char, tip: &str, enabled: bool, mode: Interface) -> Response {
    let (rect, resp) = ui.allocate_exact_size(
        vec2(mode.navigation().height, mode.navigation().height - 2.),
        if enabled { Sense::click() } else { reach::TAP },
    );
    let resp = resp.say(Wt::Button, if enabled { keyed(tip) } else { format!("{} недоступно", keyed(tip)) });
    let p = ui.painter();
    if enabled {
        let fill = if resp.is_pointer_button_down_on() { pal.pressed } else { hover_fill(ui, resp.id, resp.hovered(), pal) };
        let fill = if mode == Interface::Fluent && !resp.hovered() && !resp.has_focus() { pal.field } else { fill };
        p.rect_filled(rect, rad(8), fill);
    }
    let col = if enabled { pal.text } else { pal.text_faint.gamma_multiply(0.55) };
    paint_glyph(p, rect.center(), g, 16.0, col);
    let resp = resp.on_hover_text(keyed(tip));
    if enabled { resp } else { resp.with_new_rect(Rect::NOTHING) }
}

fn text_button(ui: &mut Ui, pal: &Palette, g: Option<char>, label: &str, dropdown: bool, primary: bool) -> Response {
    button_body(ui, pal, g, label, dropdown, primary, 36.)
}

fn folder_button(ui: &mut Ui, pal: &Palette, g: Option<char>, label: &str, dropdown: bool, primary: bool) -> Response {
    button_body(ui, pal, g, label, dropdown, primary, pal.interface.navigation().height)
}

fn button_body(ui: &mut Ui, pal: &Palette, g: Option<char>, label: &str, dropdown: bool, primary: bool, height: f32) -> Response {
    let font = if primary { semibold(14.0) } else { FontId::proportional(14.0) };
    let fg = if primary { pal.on_accent } else { pal.text };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, fg);
    let w = 12.0 + g.map_or(0.0, |_| 24.0) + galley.size().x + if dropdown { 22.0 } else { 0.0 } + 12.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(w, height), Sense::click());
    let row = row_title(ui);
    let resp = resp.say(Wt::Button, if row.is_empty() { label.to_string() } else { format!("{row}: {label}") });
    let p = ui.painter();
    if primary {
        let k = anim::flag(ui.ctx(), resp.id.with("hv"), resp.hovered(), 0.1);
        p.rect_filled(rect, rad(9), mix(pal.accent, pal.accent_hover, k));
    } else {
        p.rect(rect, rad(9), hover_fill(ui, resp.id, resp.hovered(), pal), Stroke::new(1.0, pal.border), StrokeKind::Inside);
    }
    let mut x = rect.left() + 12.0;
    if let Some(g) = g {
        paint_glyph(p, pos2(x + 8.0, rect.center().y), g, 15.0, fg);
        x += 24.0;
    }
    p.galley(pos2(x, rect.center().y - galley.size().y / 2.0), galley.clone(), fg);
    x += galley.size().x;
    if dropdown {
        paint_glyph(p, pos2(x + 12.0, rect.center().y + 1.0), glyph::CHEVRON_DOWN, 10.0, if primary { fg } else { pal.text_dim });
    }
    resp
}

fn menu_item(ui: &mut Ui, pal: &Palette, g: Option<char>, label: &str, shortcut: &str, enabled: bool) -> bool {
    menu_item_ex(ui, pal, g, label, shortcut, enabled, false, None)
}

#[allow(clippy::too_many_arguments)]
fn menu_item_ex(
    ui: &mut Ui,
    pal: &Palette,
    g: Option<char>,
    label: &str,
    shortcut: &str,
    enabled: bool,
    bold: bool,
    dot: Option<Color32>,
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(MENU_W, pal.menu_height()), if enabled { Sense::click() } else { Sense::hover() });
    let resp = if g == Some(glyph::CHECK) {
        resp.say_on(Wt::ListBoxOption, true, label)
    } else {
        let key = if shortcut.is_empty() { String::new() } else { format!(", {}", crate::keys::label(shortcut)) };
        resp.say(Wt::Button, format!("{label}{key}"))
    };
    if enabled {
        reach::menu_stop(&resp);
    }
    let p = ui.painter();
    if enabled && (resp.hovered() || resp.has_focus()) {
        p.rect_filled(rect, rad(6), pal.hover);
    }
    let col = if !enabled {
        pal.text_faint
    } else if g == Some(glyph::DELETE) {
        pal.danger
    } else {
        pal.text
    };
    if let Some(c) = dot {
        p.circle_filled(pos2(rect.left() + 18.0, rect.center().y), 5.0, c);
    } else if let Some(g) = g {
        paint_glyph(p, pos2(rect.left() + 18.0, rect.center().y), g, 15.0, col);
    }
    let font = if bold { semibold(14.0) } else { FontId::proportional(14.0) };
    p.text(pos2(rect.left() + 40.0, rect.center().y), Align2::LEFT_CENTER, label, font, col);
    if !shortcut.is_empty() {
        p.text(
            pos2(rect.right() - 12.0, rect.center().y),
            Align2::RIGHT_CENTER,
            crate::keys::label(shortcut),
            FontId::proportional(12.0),
            pal.text_faint,
        );
    }
    let clicked = enabled && resp.clicked();
    if clicked {
        ui.close();
    }
    clicked
}

/// Строка значков в верхней части контекстного меню. Возвращает номер нажатого.
fn menu_icon_row(ui: &mut Ui, pal: &Palette, items: &[(char, &str, bool)]) -> Option<usize> {
    let height = match pal.interface {
        Interface::Fluent => 54.,
        Interface::Minimal => 32.,
        Interface::Pro => 48.,
        Interface::Personal => 40.,
    };
    let (row, _) = ui.allocate_exact_size(vec2(MENU_W, height), Sense::hover());
    let w = (MENU_W - 4.) / items.len() as f32 - 4.;
    let mut hit = None;
    for (i, (g, tip, enabled)) in items.iter().enumerate() {
        let r = Rect::from_min_size(pos2(row.left() + 4.0 + i as f32 * (w + 4.0), row.top() + 2.0), vec2(w, height - 4.));
        let resp = ui.interact(r, ui.id().with(("icon-row", i)), if *enabled { Sense::click() } else { Sense::hover() });
        let resp = resp.say(Wt::Button, keyed(tip));
        if *enabled {
            reach::menu_stop(&resp);
        }
        if *enabled && (resp.hovered() || resp.has_focus()) {
            ui.painter().rect_filled(r, rad(7), pal.hover);
        }
        let col = if !enabled {
            pal.text_faint
        } else if i == items.len() - 1 && resp.hovered() {
            pal.danger
        } else {
            pal.text
        };
        let tip_text = keyed(tip);
        let caption = match pal.interface {
            Interface::Fluent => match *g {
                glyph::CUT => "Вырезать",
                glyph::COPY => "Копия",
                glyph::RENAME => "Имя",
                glyph::DELETE => "В корзину",
                _ => "",
            },
            Interface::Pro => tip_text.rsplit_once('(').map_or("", |(_, key)| key.trim_end_matches(')')),
            _ => "",
        };
        let mut center = r.center();
        if !caption.is_empty() {
            center.y -= 8.;
            let label = elided(ui.painter(), caption, FontId::proportional(11.), col, w - 2.);
            ui.painter().galley(pos2(r.center().x - label.size().x / 2., r.bottom() - 18.), label, col);
        }
        paint_glyph(ui.painter(), center, *g, 16.0, col);
        if resp.on_hover_text(tip_text).clicked() && *enabled {
            hit = Some(i);
        }
    }
    if hit.is_some() {
        ui.close();
    }
    hit
}

fn menu_check(ui: &mut Ui, pal: &Palette, checked: bool, label: &str, shortcut: &str) -> bool {
    menu_item(ui, pal, checked.then_some(glyph::CHECK), label, shortcut, true)
}

fn menu_note(ui: &mut Ui, pal: &Palette, text: &str) {
    let (r, _) = ui.allocate_exact_size(vec2(MENU_W, pal.menu_height()), Sense::hover());
    ui.painter().text(pos2(r.left() + 40.0, r.center().y), Align2::LEFT_CENTER, text, FontId::proportional(13.0), pal.text_faint);
}

fn menu_sep(ui: &mut Ui, pal: &Palette) {
    let (rect, _) = ui.allocate_exact_size(vec2(MENU_W, 9.0), Sense::hover());
    ui.painter()
        .line_segment([pos2(rect.left() + 4.0, rect.center().y), pos2(rect.right() - 4.0, rect.center().y)], Stroke::new(1.0, pal.divider));
}

fn menu_frame_style(pal: &Palette, style: &egui::Style) -> Frame {
    Frame::popup(style).inner_margin(Margin::same(5)).fill(pal.menu).corner_radius(rad(10))
}

/// Меню выше окна прокручивается, а не обрезается краем.
fn menu_body(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let room = (ui.ctx().content_rect().height() - 28.0).max(160.0);
    ui.spacing_mut().item_spacing.y = 0.0;
    ScrollArea::vertical().max_height(room).min_scrolled_height(room).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        reach::menu_keys(ui, add);
    });
}

fn dropdown(ui: &Ui, resp: &Response, pal: &Palette, add: impl FnOnce(&mut Ui)) {
    reach::opens_menu(resp);
    Popup::menu(resp).frame(menu_frame_style(pal, ui.style())).gap(6.0).show(|ui| menu_body(ui, add));
}

fn with_context_menu(resp: &Response, pal: &Palette, add: impl FnOnce(&mut Ui)) {
    let frame = menu_frame_style(pal, &resp.ctx.global_style());
    let (asked, at) = reach::asked_menu(resp);
    let mut menu = Popup::context_menu(resp).frame(frame);
    if asked {
        menu = menu.open_memory(Some(egui::SetOpenCommand::Bool(true)));
    }
    if let Some(p) = at {
        menu = menu.at_position(p);
    }
    menu.show(|ui| menu_body(ui, add));
}

/// Пункт меню с вложенным подменю (стрелка справа, открывается при наведении).
fn submenu(ui: &mut Ui, pal: &Palette, g: Option<char>, label: &str, enabled: bool, add: impl FnOnce(&mut Ui)) {
    let (rect, resp) = ui.allocate_exact_size(vec2(MENU_W, pal.menu_height()), if enabled { Sense::click() } else { Sense::hover() });
    let resp = resp.say(Wt::Button, format!("{label}, вложенное меню"));
    if enabled {
        reach::menu_stop(&resp);
    }
    let p = ui.painter();
    let col = if enabled { pal.text } else { pal.text_faint };
    let open = egui::containers::menu::MenuState::from_ui(ui, |st, _| {
        st.open_item == Some(egui::containers::menu::SubMenu::id_from_widget_id(resp.id))
    });
    if enabled && (resp.hovered() || resp.has_focus() || open) {
        p.rect_filled(rect, rad(6), pal.hover);
    }
    if let Some(g) = g {
        paint_glyph(p, pos2(rect.left() + 18.0, rect.center().y), g, 15.0, col);
    }
    p.text(pos2(rect.left() + 40.0, rect.center().y), Align2::LEFT_CENTER, label, FontId::proportional(14.0), col);
    paint_glyph(p, pos2(rect.right() - 16.0, rect.center().y), glyph::CHEVRON_RIGHT, 10.0, pal.text_faint);
    if enabled {
        // Стрелки у пункта заперты, поэтому «вправо» передаём подменю сами.
        if resp.has_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowRight)) {
            ui.memory_mut(|m| m.move_focus(egui::FocusDirection::Right));
        }
        egui::containers::menu::SubMenu::new().show(ui, &resp, |ui| menu_body(ui, add));
    }
}

/// Меню «Создать»: свои документы, личные шаблоны и пункты установленных программ.
fn create_items(ui: &mut Ui, pal: &Palette, actions: &mut Vec<Action>) {
    use crate::create;
    if menu_item(ui, pal, Some(glyph::NEW_FOLDER), "Папку", "Ctrl+Shift+N", true) {
        actions.push(Action::NewFolder);
    }
    menu_sep(ui, pal);
    let mut file = |ui: &mut Ui, title: &str, f: create::NewFile| {
        let ext = f.name.rsplit_once('.').map_or(String::new(), |x| x.1.to_lowercase());
        if new_item(ui, pal, title, &ext) {
            actions.push(Action::NewFile(f));
        }
    };
    for k in create::MAIN {
        file(ui, k.0, create::of(k));
    }
    menu_sep(ui, pal);
    submenu(ui, pal, Some(glyph::NEW_FILE), "Другие файлы", true, |ui| {
        for k in create::MORE {
            file(ui, k.0, create::of(k));
        }
        file(ui, "Файл с любым расширением…", create::blank());
    });
    let sys = create::system();
    if !sys.is_empty() {
        submenu(ui, pal, Some(glyph::OPEN_WITH), "Из других программ", true, |ui| {
            ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                for (title, f) in sys {
                    file(ui, &short(title, 30), f.clone());
                }
            });
        });
    }
    let mut open = false;
    submenu(ui, pal, Some(glyph::PIN), "Мои шаблоны", true, |ui| {
        for f in create::templates() {
            let title = short(&f.name, 30);
            file(ui, &title, f);
        }
        open = menu_item(ui, pal, Some(glyph::FOLDER), "Папка шаблонов…", "", true);
    });
    if open {
        actions.push(Action::OpenTemplates);
    }
}

/// Пункт со значком файла нужного типа.
fn new_item(ui: &mut Ui, pal: &Palette, title: &str, ext: &str) -> bool {
    let hit = menu_item(ui, pal, None, title, "", true);
    let r = ui.min_rect();
    let at = Rect::from_center_size(pos2(r.left() + 18.0, ui.cursor().top() - 16.0), vec2(20.0, 20.0));
    paint_entry_icon(ui.painter(), at, FileKind::from_ext(ext), ext, false);
    hit
}

fn sort_items(ui: &mut Ui, pal: &Palette, sort: SortSpec, actions: &mut Vec<Action>) {
    for (k, label) in [
        (SortKey::Name, "Имя"),
        (SortKey::Modified, "Дата изменения"),
        (SortKey::Created, "Дата создания"),
        (SortKey::Kind, "Тип"),
        (SortKey::Size, "Размер"),
    ] {
        if menu_check(ui, pal, sort.key == k, label, "") && sort.key != k {
            actions.push(Action::SetSort(sort.toggled(k)));
        }
    }
    menu_sep(ui, pal);
    for asc in [matches!(sort.key, SortKey::Name | SortKey::Kind), !matches!(sort.key, SortKey::Name | SortKey::Kind)] {
        if menu_check(ui, pal, sort.ascending == asc, fs_model::order_name(sort.key, asc), "") {
            actions.push(Action::SetSort(SortSpec { ascending: asc, ..sort }));
        }
    }
    menu_sep(ui, pal);
    let by = match sort.key {
        SortKey::Name => "Разделы по буквам",
        SortKey::Modified | SortKey::Created => "Разделы по датам",
        SortKey::Kind => "Разделы по типам",
        SortKey::Size => "Разделы по размеру",
    };
    if menu_check(ui, pal, sort.grouped, by, "") {
        actions.push(Action::SetSort(SortSpec { grouped: !sort.grouped, ..sort }));
    }
    if menu_check(ui, pal, !sort.mixed, "Папки всегда сверху", "") {
        actions.push(Action::SetSort(SortSpec { mixed: !sort.mixed, ..sort }));
    }
}

/// Рисунок вида: так отличить «Плитку» от «Списка» проще, чем по названию.
fn paint_view(p: &Painter, c: egui::Pos2, preset: usize, col: Color32) {
    let bar = |x: f32, y: f32, w: f32, h: f32| p.rect_filled(Rect::from_min_size(c + vec2(x, y), vec2(w, h)), rad(1), col);
    let grid = |n: i32, side: f32, gap: f32| {
        let all = n as f32 * side + (n - 1) as f32 * gap;
        for i in 0..n * n {
            let (x, y) = ((i % n) as f32, (i / n) as f32);
            bar(x * (side + gap) - all / 2.0, y * (side + gap) - all / 2.0, side, side);
        }
    };
    match preset {
        0 => {
            p.rect_stroke(Rect::from_center_size(c, vec2(13.0, 13.0)), rad(2), Stroke::new(1.4, col), StrokeKind::Inside);
            bar(-3.0, -3.0, 6.0, 6.0);
        }
        1 => grid(2, 5.5, 2.0),
        2 => grid(3, 3.2, 1.7),
        3 => grid(4, 1.9, 1.7),
        4 => {
            for (x, y) in [(-6.5, -5.5), (-6.5, -1.0), (-6.5, 3.5), (1.0, -5.5), (1.0, -1.0), (1.0, 3.5)] {
                bar(x, y, 2.0, 2.0);
                bar(x + 3.0, y + 0.3, 2.8, 1.4);
            }
        }
        5 => {
            for y in [-5.5, -1.7, 2.1, 5.0].into_iter().take(3) {
                bar(-6.5, y + 0.8, 13.0, 1.6);
            }
            bar(-6.5, 5.4, 13.0, 1.6);
        }
        6 => {
            for (x, y) in [(-6.5, -5.0), (1.0, -5.0), (-6.5, 1.0), (1.0, 1.0)] {
                p.rect_stroke(Rect::from_min_size(c + vec2(x, y), vec2(6.0, 4.6)), rad(1), Stroke::new(1.2, col), StrokeKind::Inside);
            }
        }
        _ => {
            p.rect_stroke(Rect::from_center_size(c, vec2(14.0, 11.0)), rad(2), Stroke::new(1.3, col), StrokeKind::Inside);
            p.add(egui::Shape::convex_polygon(vec![c + vec2(-5.0, 3.5), c + vec2(-1.0, -1.5), c + vec2(3.0, 3.5)], col, Stroke::NONE));
            p.circle_filled(c + vec2(3.0, -2.0), 1.3, col);
        }
    }
}

/// Меню «Вид»: все раскладки с рисунками и размер значков.
fn view_items(ui: &mut Ui, pal: &Palette, mode: ViewMode, look: &crate::look::Look, actions: &mut Vec<Action>) {
    let now = crate::app::preset_of(mode, look.tile);
    for (i, v) in crate::app::PRESETS.iter().enumerate() {
        let on = i == now;
        let top = ui.cursor().top();
        if on {
            let r = Rect::from_min_size(pos2(ui.cursor().left(), top), vec2(MENU_W, pal.menu_height()));
            ui.painter().rect_filled(r, rad(6), pal.selection);
        }
        let hit = menu_item(ui, pal, None, v.name, v.key, true);
        paint_view(ui.painter(), pos2(ui.min_rect().left() + 18.0, top + 16.0), i, if on { pal.accent } else { pal.text_dim });
        if hit {
            actions.push(Action::Preset(i));
        }
    }
    if matches!(mode, ViewMode::Tiles | ViewMode::Gallery) {
        menu_sep(ui, pal);
        let (r, _) = ui.allocate_exact_size(vec2(MENU_W, 34.0), Sense::hover());
        ui.painter().text(pos2(r.left() + 12.0, r.center().y), Align2::LEFT_CENTER, "Размер", FontId::proportional(13.0), pal.text_dim);
        let at = Rect::from_min_max(pos2(r.left() + 76.0, r.top() + 6.0), pos2(r.right() - 8.0, r.bottom() - 6.0));
        let mut inner = ui.new_child(UiBuilder::new().max_rect(at));
        let mut k = look.tile;
        if slider(&mut inner, pal, "tile-menu", &mut k, 0.6..=3.0, at.width()).changed() {
            actions.push(Action::SetLook(Box::new(crate::look::Look { tile: k, ..look.clone() })));
        }
    }
}

/// Пункты «в эту папку»: метки, закреплённые и стандартные папки.
/// Меню фильтра: дата, размер, поиск внутри файлов.
fn want_items(ui: &mut Ui, pal: &Palette, w: fs_model::Want, folder: bool, actions: &mut Vec<Action>) {
    menu_note(ui, pal, "Изменён");
    for (k, l) in fs_model::When::LIST {
        if menu_check(ui, pal, w.when == k, l, "") {
            actions.push(Action::SetWant(fs_model::Want { when: k, ..w }));
        }
    }
    menu_sep(ui, pal);
    menu_note(ui, pal, "Размер");
    for (k, l) in fs_model::Big::LIST {
        if menu_check(ui, pal, w.big == k, l, "") {
            actions.push(Action::SetWant(fs_model::Want { big: k, ..w }));
        }
    }
    menu_sep(ui, pal);
    if menu_check(ui, pal, w.inside, "Искать и внутри файлов", "") {
        actions.push(Action::SetWant(fs_model::Want { inside: !w.inside, ..w }));
    }
    if folder && w.narrows() && menu_item(ui, pal, Some(glyph::SEARCH), "Отобрать и во вложенных папках", "", true)
    {
        actions.push(Action::StartSearch);
    }
}

fn destination_items(ui: &mut Ui, pal: &Palette, app: &App, paths: &[PathBuf], mode: DropMode, actions: &mut Vec<Action>) {
    if menu_item(ui, pal, Some(glyph::PICTURE_FOLDER), "Выбрать папку…", "", true) {
        actions.push(Action::PickFolder(crate::app::PickFor::Transfer { paths: paths.to_vec(), mode }));
    }
    menu_sep(ui, pal);
    for (name, g, dot, target) in app.destinations() {
        if menu_item_ex(ui, pal, g, &name, "", true, false, dot) {
            actions.push(Action::TransferTo { paths: paths.to_vec(), target, mode });
        }
    }
}

/// Сколько знаков имени стоит до расширения; «архив.tar.gz» — это «архив».
fn stem_len(name: &str) -> usize {
    let n = name.chars().count();
    let Some(i) = name.rfind('.').filter(|i| *i > 0) else { return n };
    let base = &name[..i];
    let base = if base.to_lowercase().ends_with(".tar") && base.len() > 4 { &base[..base.len() - 4] } else { base };
    base.chars().count()
}

fn color_items(ui: &mut Ui, pal: &Palette, current: Option<u8>, mut pick: impl FnMut(u8)) {
    for (i, (name, _)) in LABEL_COLORS.iter().enumerate() {
        let label = if current == Some(i as u8) { format!("{name}  ✓") } else { (*name).to_string() };
        if menu_item_ex(ui, pal, None, &label, "", true, false, Some(label_color(i as u8))) {
            pick(i as u8);
        }
    }
}

/// Картинка на всю область с сохранением пропорций: лишнее обрезается.
fn paint_cover(p: &Painter, t: &egui::TextureHandle, r: Rect) {
    let s = t.size_vec2();
    if s.x < 1.0 || s.y < 1.0 || !r.is_positive() {
        return;
    }
    let k = (r.width() / s.x).max(r.height() / s.y);
    let (u, v) = (r.width() / (s.x * k), r.height() / (s.y * k));
    let uv = Rect::from_center_size(pos2(0.5, 0.5), vec2(u, v));
    p.image(t.id(), r, uv, Color32::WHITE);
}

/// Обрезает длинное имя для пункта меню.
fn short(s: &str, max: usize) -> String {
    if s.chars().count() <= max { s.to_string() } else { s.chars().take(max - 1).collect::<String>() + "…" }
}

/// Сокращает середину: у «Добавить к "Длинное имя.7z"» важнее всего конец.
fn short_mid(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        return s.to_string();
    }
    let tail = max * 2 / 5;
    let head: String = s.chars().take(max - tail - 1).collect();
    format!("{}…{}", head.trim_end(), s.chars().skip(n - tail).collect::<String>().trim_start())
}

fn cat_dot(c: Cat) -> Color32 {
    match c {
        Cat::All => Color32::from_rgb(0xA1, 0xA1, 0xAA),
        Cat::Folders => kind_color(FileKind::Folder),
        Cat::Docs => Color32::from_rgb(0x60, 0xA5, 0xFA),
        Cat::Images => Color32::from_rgb(0x34, 0xD3, 0x99),
        Cat::Video => Color32::from_rgb(0xA7, 0x8B, 0xFA),
        Cat::Audio => Color32::from_rgb(0xF4, 0x72, 0xB6),
        Cat::Archives => Color32::from_rgb(0xFB, 0xBF, 0x24),
        Cat::Code => Color32::from_rgb(0xFB, 0x92, 0x3C),
    }
}

/// Короткая подпись расширения для плитки: «DOCX» → «DOC», без расширения — «•».
fn ext_label(e: &Entry) -> String {
    if e.ext.is_empty() {
        return "•".into();
    }
    let up = e.ext.to_uppercase();
    up.chars().take(if up.chars().count() > 4 { 3 } else { 4 }).collect()
}

fn paint_ext_tile(p: &Painter, rect: Rect, e: &Entry, pal: &Palette) {
    if e.is_dir {
        let (bg, _) = pal.kind_tile(FileKind::Folder);
        p.rect_filled(rect, rad(8), bg);
        paint_folder(p, rect.shrink(rect.width() * 0.2), false);
        return;
    }
    let (bg, fg) = pal.kind_tile(e.kind);
    p.rect_filled(rect, rad(8), bg);
    let label = ext_label(e);
    let size = if label.chars().count() >= 4 { rect.height() * 0.27 } else { rect.height() * 0.31 };
    p.text(rect.center(), Align2::CENTER_CENTER, label, semibold(size), fg);
}

fn sidebar_tile(p: &Painter, rect: Rect, color: Color32, g: char) {
    p.rect_filled(rect, rad(7), color);
    paint_glyph(p, rect.center(), g, 13.0, Color32::WHITE);
}

/// Уже этой ширины окна (в точках) панель сведений прячется сама, чтобы не теснить список.
const PREVIEW_MIN_WINDOW: f32 = 980.0;

/// Цвета плиток: Главная, затем разделы быстрого доступа по порядку.
const QUICK_COLORS: [Color32; 7] = [
    Color32::from_rgb(0x25, 0x63, 0xEB),
    Color32::from_rgb(0x02, 0x84, 0xC7),
    Color32::from_rgb(0x16, 0xA3, 0x4A),
    Color32::from_rgb(0xD9, 0x77, 0x06),
    Color32::from_rgb(0x0D, 0x94, 0x88),
    Color32::from_rgb(0xDB, 0x27, 0x77),
    Color32::from_rgb(0x7C, 0x3A, 0xED),
];

/// Действие для Главной: текст, когда, вид, номер для отмены.
type Activity = (String, String, history::ActKind, Option<u64>);

/// Два адреса помещаются в прежнюю строку навигации. Даже при сильном
/// смещении разделителя у короткого поля остаётся место для ввода.
fn navigation_widths(width: f32) -> (f32, f32) {
    // Отступ между полями и два интервала горизонтальной раскладки.
    let available = (width - 12.).max(1.);
    let search = (available * 0.27).clamp(150., 320.).min(available * 0.46);
    (available - search, search)
}
fn pane_addresses(area: Rect, ratio: f32) -> [Rect; 2] {
    let gap = 8.0;
    let available = (area.width() - gap).max(0.);
    let min = 150.0_f32.min(available * 0.5);
    let ratio = if ratio.is_finite() { ratio.clamp(0.25, 0.75) } else { 0.5 };
    let left = (available * ratio).clamp(min, available - min);
    let edge = area.left() + left;
    [Rect::from_min_max(area.min, pos2(edge, area.bottom())), Rect::from_min_max(pos2(edge + gap, area.top()), area.max)]
}

impl App {
    pub fn draw(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let pal = self.pal;
        let mut actions: Vec<Action> = Vec::new();
        self.follow_tab();
        self.drop_zones.clear();
        self.text_focus_at_start = reach::busy(&ctx);
        reach::set_list(&ctx, None);

        // Своя картинка под всем окном: панели над ней полупрозрачные.
        let picture = self.picture.clone();
        let under_all = picture.is_some() && self.settings.look.under_all;
        let dim = self.settings.look.dim.clamp(0.0, 1.0);
        // Тёмный текст на пёстрой картинке читается хуже — светлую тему приглушаем сильнее.
        let dim = if pal.dark { dim } else { dim + (1.0 - dim) * 0.45 };
        let veil = |c: Color32, on: bool| if on { c.gamma_multiply(dim) } else { c };
        if let Some(t) = picture.as_ref().filter(|_| under_all) {
            paint_cover(ui.painter(), t, ctx.content_rect());
        }
        let look = self.settings.look.clone();
        let nav = pal.interface.navigation();
        Panel::top("tabs")
            .exact_size(nav.height + 8.)
            .show_separator_line(false)
            .frame(Frame::NONE.fill(veil(pal.chrome, under_all)).inner_margin(Margin { left: 8, right: 8, top: 8, bottom: 0 }))
            .show(ui, |ui| self.tab_strip(ui, &mut actions));

        if self.tool.as_ref().is_some_and(|t| t.center) {
            if actions.iter().any(|a|matches!(a,Action::SwitchTab(_)|Action::NewTab|Action::OpenInNewTab(_))) {actions.insert(0,Action::HideTool);}
            egui::CentralPanel::default().frame(Frame::NONE.fill(pal.content).inner_margin(12)).show(ui,|ui|{
                self.cleanup_tab(ui,&mut actions);
            });
            for a in actions {self.apply(a,&ctx);}
            return;
        }

        Panel::top("nav")
            .show_separator_line(false)
            .frame(Frame::NONE.fill(veil(pal.window, under_all)).inner_margin(Margin {
                left: 10,
                right: 12,
                top: nav.padding,
                bottom: nav.padding,
            }))
            .show(ui, |ui| {
                self.nav_bar(ui, &mut actions);
                let r = ui.max_rect();
                ui.painter().line_segment(
                    [
                        pos2(r.left() - 10.0, r.bottom() + f32::from(nav.padding)),
                        pos2(r.right() + 12.0, r.bottom() + f32::from(nav.padding)),
                    ],
                    Stroke::new(1.0, pal.divider),
                );
            });

        if look.shown("status") {
            Panel::bottom("status")
                .exact_size(pal.interface.files().status)
                .show_separator_line(false)
                .frame(Frame::NONE.fill(veil(pal.content, under_all)).inner_margin(Margin { left: 16, right: 10, top: 0, bottom: 0 }))
                .show(ui, |ui| self.status_bar(ui, &mut actions));
        }

        // Ширина панелей подстраивается под окно: на узком экране — уже, панель сведений прячется.
        let win_w = ctx.content_rect().width();
        let side_max = (win_w * 0.3).clamp(180.0, 380.0);
        let side_min: f32 = if win_w < 900.0 { 168.0f32 } else { 200.0 };
        let side_min = side_min.min(side_max);
        if look.shown("side") {
            Panel::left("side")
                .resizable(true)
                .default_size((win_w * 0.2).clamp(side_min, 256.0))
                .size_range(side_min..=side_max)
                .show_separator_line(false)
                .frame(Frame::NONE.fill(veil(pal.sidebar, under_all)).inner_margin(Margin { left: 10, right: 10, top: 10, bottom: 10 }))
                .show(ui, |ui| {
                    let r = ui.max_rect();
                    ui.painter().line_segment(
                        [pos2(r.right() + 10.0, r.top() - 10.0), pos2(r.right() + 10.0, r.bottom() + 10.0)],
                        Stroke::new(1.0, pal.divider),
                    );
                    self.sidebar(ui, &mut actions)
                });
        }

        self.preview_auto_hidden = self.settings.preview && win_w < PREVIEW_MIN_WINDOW;
        // Двум панелям нужно место: сведения показываем, только если окно широкое.
        self.preview_auto_hidden |= self.settings.preview
            && self.split.is_some()
            && win_w
                < if matches!(self.settings.look.interface, crate::look::Interface::Minimal | crate::look::Interface::Pro) {
                    1900.0
                } else {
                    1500.0
                };
        let show_preview = self.settings.preview && !self.tab().is_home() && !self.preview_auto_hidden;
        if show_preview {
            let pad = pal.interface.files().preview_pad;
            let inset = f32::from(pad);
            let pv_max = (win_w * 0.34).clamp(250.0, 560.0);
            Panel::right("preview")
                .resizable(true)
                .default_size((win_w * 0.24).clamp(250.0, 330.0))
                .size_range(250.0..=pv_max)
                .show_separator_line(false)
                .frame(Frame::NONE.fill(veil(pal.sidebar, under_all)).inner_margin(Margin::same(pad)))
                .show(ui, |ui| {
                    let r = ui.max_rect();
                    ui.painter().line_segment(
                        [pos2(r.left() - inset, r.top() - inset), pos2(r.left() - inset, r.bottom() + inset)],
                        Stroke::new(1.0, pal.divider),
                    );
                    // Содержимое — в области точного размера: иначе широкий блок понемногу раздвигал бы панель.
                    let mut c = ui.new_child(UiBuilder::new().max_rect(r));
                    self.preview_pane(&mut c, &mut actions);
                    ui.allocate_rect(r, Sense::hover());
                });
        }

        egui::CentralPanel::default().frame(Frame::NONE.fill(veil(pal.content, under_all))).show(ui, |ui| {
            if let Some(t) = picture.as_ref().filter(|_| !under_all) {
                let r = ui.max_rect();
                paint_cover(&ui.painter().with_clip_rect(r), t, r);
                ui.painter().rect_filled(r, CornerRadius::ZERO, pal.content.gamma_multiply(dim));
            }
            ctx.data_mut(|d| d.insert_temp(Id::new("content-left"), ui.max_rect().left()));
            match self.panes() {
                Some(p) => self.two_panes(ui, p, &mut actions),
                None => self.content(ui, &mut actions),
            }
        });

        for (panel, text) in [("side", "Ширина боковой панели"), ("preview", "Ширина панели сведений")]
        {
            ctx.accesskit_node_builder(Id::new(panel).with("__resize"), |n| n.set_label(text));
        }
        self.shelf(&ctx, &mut actions);
        self.overlays(&ctx, &mut actions);
        self.palette_overlay(&ctx, &mut actions);
        self.focus_ring(&ctx);
        self.settle_focus(&ctx);
        self.handle_drag_and_drop(&ctx, &mut actions);
        self.keyboard(&ctx, &mut actions);
        for a in actions {
            self.apply(a, &ctx);
        }
        self.follow_tab();
    }

    /// Две папки рядом. Щелчок или любое действие в неактивной панели делает её активной.
    fn two_panes(&mut self, ui: &mut Ui, panes: [usize; 2], actions: &mut Vec<Action>) {
        let pal = self.pal;
        let full = ui.max_rect();
        let k = self.settings.pane_split.clamp(0.25, 0.75);
        let x = (full.left() + full.width() * k).round();
        let grip = Rect::from_center_size(pos2(x, full.center().y), vec2(8.0, full.height()));
        let sides = [Rect::from_min_max(full.min, pos2(x - 1.0, full.bottom())), Rect::from_min_max(pos2(x + 1.0, full.top()), full.max)];
        let focused = self.active;
        let pressed = ui.input(|i| i.pointer.any_pressed());
        for (side, (rect, tab)) in sides.into_iter().zip(panes).enumerate() {
            let mine = tab == focused;
            self.active = tab;
            self.drawing_other = !mine;
            if self.tab().is_folder() {
                self.drop_zones.push((rect, self.tab().path.clone()));
            }
            let mut c = ui.new_child(UiBuilder::new().max_rect(rect).id_salt(("pane", side)));
            c.set_clip_rect(rect.intersect(ui.clip_rect()));
            let hit = pressed && c.rect_contains_pointer(rect);
            let mut own = Vec::new();
            let was = (!mine).then(|| self.borrow_view(&self.tab().path.clone()));
            self.content(&mut c, &mut own);
            if let Some(v) = was {
                (self.settings.view, self.settings.sort) = v;
            }
            self.active = focused;
            self.drawing_other = false;
            if self.drag.is_some() && ui.rect_contains_pointer(rect) && !mine {
                ui.painter().rect_stroke(rect.shrink(2.0), rad(8), Stroke::new(2.0, pal.accent), StrokeKind::Inside);
            }
            if mine {
                ui.painter().rect_filled(Rect::from_min_size(rect.min, vec2(rect.width(), 4.0)), CornerRadius::ZERO, pal.accent);
                ui.painter().rect_stroke(rect.shrink(1.0), CornerRadius::ZERO, Stroke::new(1.5, pal.selection_border), StrokeKind::Inside);
                actions.append(&mut own);
            } else if hit || !own.is_empty() {
                actions.push(Action::FocusPane(tab));
                actions.append(&mut own);
            }
        }
        // Граница: её можно двигать, двойной щелчок делит поровну.
        let resp = ui.interact(grip, Id::new("pane-grip"), Sense::CLICK | Sense::DRAG);
        let hot = resp.hovered() || resp.dragged();
        let line = Stroke::new(if hot { 3.0 } else { 1.0 }, if hot { pal.accent } else { pal.divider });
        ui.painter().line_segment([pos2(x, full.top()), pos2(x, full.bottom())], line);
        if hot {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
        }
        if resp.double_clicked() {
            self.settings.pane_split = 0.5;
        } else if resp.dragged()
            && let Some(p) = resp.interact_pointer_pos()
        {
            self.settings.pane_split = ((p.x - full.left()) / full.width()).clamp(0.25, 0.75);
        }
    }

    /// Столбцы таблицы для строки: ключ, левый край, ширина. Если тесно, крайние прячутся — имя важнее.
    fn columns(&self, r: Rect) -> Vec<(SortKey, f32, f32)> {
        let mut list = self.settings.columns.clone();
        list.iter_mut().for_each(|c| c.1 = if c.1.is_finite() { c.1.clamp(70.0, 320.0) } else { 150.0 });
        while !list.is_empty() && r.width() - list.iter().map(|c| c.1).sum::<f32>() < 230.0 {
            // Последними уходят размер и дата изменения.
            let rank = |k: SortKey| [SortKey::Created, SortKey::Kind, SortKey::Modified, SortKey::Size].iter().position(|x| *x == k);
            let worst = list.iter().enumerate().min_by_key(|(_, c)| rank(c.0)).map(|x| x.0).unwrap_or(0);
            list.remove(worst);
        }
        let mut x = r.right();
        let mut out: Vec<_> = list
            .iter()
            .rev()
            .map(|(k, w)| {
                x -= w;
                (*k, x, *w)
            })
            .collect();
        out.reverse();
        out
    }

    // ---------------- вкладки ----------------

    fn tab_strip(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let pal = self.pal;
        let ctx = ui.ctx().clone();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let cleaning=self.tool.as_ref().is_some_and(|t|t.center);
            if cleaning||self.tool.is_none()&&self.parked_maps.iter().any(|t|t.center){
                if ui.selectable_label(cleaning,RichText::new("Очистка").strong()).on_hover_text("Центр освобождения места").clicked()&&!cleaning
                    &&let Some(t)=self.parked_maps.iter().rev().find(|t|t.center){actions.push(Action::Center(t.root.clone()));}
            }
            let n = self.tabs.len();
            let nav = pal.interface.navigation();
            let avail = (ui.available_width() - nav.height - 8.).max(1.);
            let target_w = ((avail + 2.) / n as f32 - 2.).clamp(110.0, nav.tab_max);
            let mut animating = false;
            // Вкладок больше, чем помещается: полоса прокручивается колесом, а открытая вкладка всегда видна.
            let cur = self.tab().id;
            let seen = Id::new("tab-seen");
            let since = match ctx.data(|d| d.get_temp::<(u64, Interface, Instant)>(seen)) {
                Some((id, mode, at)) if id == cur && mode == pal.interface => at,
                _ => {
                    let now = Instant::now();
                    ctx.data_mut(|d| d.insert_temp(seen, (cur, pal.interface, now)));
                    now
                }
            };
            ui.style_mut().always_scroll_the_only_direction = true;
            let strip = ScrollArea::horizontal()
                .id_salt("tab-strip")
                .max_width(avail)
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
            strip.show(ui, |ui| {
                ui.horizontal(|ui| {
                    for (i, t) in self.tabs.iter().enumerate() {
                        let grow = anim::progress(t.opened_at, 0.0, 160.0);
                        animating |= grow < 1.0;
                        let w = anim::value(&ctx, Id::new(("tab-w", t.id)), target_w, 0.16) * grow;
                        let (rect, resp) = ui.allocate_exact_size(vec2(w.max(1.0), nav.height), Sense::click());
                        if w < 30.0 {
                            continue;
                        }
                        let active = !cleaning && i == self.active;
                        let resp = resp.say_on(Wt::Tab, active, format!("Вкладка {}", self.tab_title(t)));
                        if resp.has_focus() && ui.input_mut(|x| x.consume_key(egui::Modifiers::NONE, Key::Delete)) {
                            actions.push(Action::CloseTab(i));
                        }
                        if active && since.elapsed() < Duration::from_millis(300) {
                            ui.scroll_to_rect(rect, None);
                        }
                        let clip = rect.intersect(ui.clip_rect());
                        let p = ui.painter().with_clip_rect(clip);
                        // Наведение — по месту, а не по отклику: над крестиком сама вкладка «не наведена», и он бы мерцал.
                        let hovered = ui.rect_contains_pointer(rect) && self.drag.is_none();
                        if active {
                            match pal.interface {
                                Interface::Fluent => {
                                    p.rect_filled(rect.shrink2(vec2(1., 2.)), rad(12), pal.selection);
                                }
                                Interface::Minimal => {
                                    p.rect_filled(
                                        Rect::from_min_size(rect.left_bottom() + vec2(6., -2.), vec2(w - 12., 2.)),
                                        rad(1),
                                        pal.accent,
                                    );
                                }
                                Interface::Pro => {
                                    p.rect_filled(rect, rad(4), pal.window);
                                    p.rect_filled(Rect::from_min_size(rect.min, vec2(w, 3.)), rad(1), pal.accent);
                                }
                                Interface::Personal => {
                                    p.rect_filled(rect, CornerRadius { nw: 10, ne: 10, sw: 0, se: 0 }, pal.window);
                                }
                            }
                        } else {
                            p.rect_filled(
                                rect.shrink2(vec2(2.0, 4.0)).translate(vec2(0.0, -2.0)),
                                rad(7),
                                hover_fill(ui, resp.id, hovered, &pal),
                            );
                        }
                        if !active && self.split.is_some_and(|s| s.contains(&t.id)) {
                            // Открыта рядом, во второй панели.
                            let line = Rect::from_min_max(
                                pos2(rect.left() + 10.0, rect.bottom() - 3.0),
                                pos2(rect.right() - 10.0, rect.bottom() - 1.0),
                            );
                            p.rect_filled(line, 1.0, pal.accent.gamma_multiply(0.7));
                        }
                        let cy = rect.center().y - 1.0;
                        let icon_rect = Rect::from_center_size(pos2(rect.left() + 20.0, cy), vec2(16.0, 16.0));
                        if t.is_home() {
                            paint_glyph(&p, icon_rect.center(), glyph::HOME, 14.0, pal.accent);
                        } else if t.search.is_some() {
                            paint_glyph(&p, icon_rect.center(), glyph::SEARCH, 14.0, pal.accent);
                        } else if let Some(l) = self.label_for(&t.path) {
                            p.circle_filled(icon_rect.center(), 5.0, label_color(l.color));
                        } else {
                            self.place_icon(&p, icon_rect, &t.path);
                        }
                        let show_close = w >= 82. && (active || hovered);
                        let text_w = w - 40.0 - if show_close { 30.0 } else { 8.0 };
                        let col = if active { pal.text } else { pal.text_dim };
                        let g = elided(
                            &p,
                            &self.tab_title(t),
                            if active && pal.interface != Interface::Personal { semibold(13.) } else { FontId::proportional(13.0) },
                            col,
                            text_w.max(1.),
                        );
                        p.galley(pos2(rect.left() + 36.0, cy - g.size().y / 2.0), g, col);
                        if show_close {
                            let cr = Rect::from_center_size(pos2(rect.right() - 18.0, cy), vec2(24.0, 24.0));
                            let cresp = ui.interact(cr, Id::new(("tab-close", t.id)), reach::TAP).say(Wt::Button, "Закрыть вкладку");
                            if cresp.hovered() {
                                ui.painter().rect_filled(cr, rad(5), pal.hover);
                            }
                            paint_glyph(ui.painter(), cr.center(), glyph::CLOSE, 10.0, pal.text_dim);
                            if cresp.clicked() {
                                actions.push(Action::CloseTab(i));
                                continue;
                            }
                        }
                        if resp.clicked() {
                            actions.push(Action::SwitchTab(i));
                        }
                        if resp.middle_clicked() {
                            actions.push(Action::CloseTab(i));
                        }
                        if t.is_folder() {
                            self.drop_zones.push((clip, t.path.clone()));
                            if self.drag.is_some() && ui.rect_contains_pointer(rect) {
                                ui.painter().rect_stroke(rect.shrink(2.0), rad(7), Stroke::new(1.5, pal.accent), StrokeKind::Inside);
                            }
                        }
                        let tip = if t.is_folder() { t.path.display().to_string() } else { t.title() };
                        let resp = resp.on_hover_text(tip);
                        with_context_menu(&resp, &pal, |ui| {
                            if menu_item(ui, &pal, Some(glyph::COPY), "Дублировать вкладку", "", true) {
                                actions.push(Action::OpenInNewTab(t.path.clone()));
                            }
                            if menu_item(ui, &pal, Some(glyph::RECENT), "Вернуть закрытую", "Ctrl+Shift+T", true) {
                                actions.push(Action::ReopenTab);
                            }
                            menu_sep(ui, &pal);
                            if menu_item(ui, &pal, Some(glyph::CLOSE), "Закрыть", "Ctrl+W", true) {
                                actions.push(Action::CloseTab(i));
                            }
                            if menu_item(ui, &pal, None, "Закрыть остальные", "", n > 1) {
                                actions.push(Action::CloseOtherTabs(i));
                            }
                        });
                    }
                })
            });
            if animating {
                ctx.request_repaint();
            }
            ui.add_space(4.0);
            if nav_button(ui, &pal, glyph::ADD, "Новая вкладка (Ctrl+T)", true).clicked() {
                actions.push(Action::NewTab);
            }
        });
    }

    // ---------------- адрес и поиск ----------------

    fn nav_bar(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let pal = self.pal;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let t = self.tab();
            let (can_back, can_fwd, can_up) = (!t.back.is_empty(), !t.fwd.is_empty(), !t.is_home());
            let back = nav_button(ui, &pal, glyph::BACK, "Назад (Alt+←). Правая кнопка — список", can_back);
            if back.clicked() {
                actions.push(Action::Back);
            }
            let fwd = nav_button(ui, &pal, glyph::FORWARD, "Вперёд (Alt+→). Правая кнопка — список", can_fwd);
            if fwd.clicked() {
                actions.push(Action::Forward);
            }
            for (resp, list, sign) in [(&back, &t.back, -1), (&fwd, &t.fwd, 1)] {
                if list.is_empty() {
                    continue;
                }
                with_context_menu(resp, &pal, |ui| {
                    for (i, p) in list.iter().rev().take(15).enumerate() {
                        let (name, g) = if p.as_os_str().is_empty() {
                            ("Главная".to_string(), glyph::HOME)
                        } else {
                            (self.folder_title(p), glyph::FOLDER)
                        };
                        if menu_item(ui, &pal, Some(g), &short(&name, 30), "", true) {
                            actions.push(Action::Jump(sign * (i as i32 + 1)));
                        }
                    }
                    menu_sep(ui, &pal);
                    if menu_item(ui, &pal, Some(glyph::RECENT), "Вся история", "Ctrl+Shift+H", true) {
                        actions.push(Action::OpenJournal(crate::app::JournalTab::Folders));
                    }
                });
            }
            if nav_button(ui, &pal, glyph::UP, "Вверх (Alt+↑)", can_up).clicked() {
                actions.push(Action::NavigateUp);
            }
            let again = nav_button(ui, &pal, glyph::REFRESH, "Обновить (F5)", true);
            reach::zone(ui.ctx(), "head", ui.max_rect(), if can_back { back.id } else { again.id });
            if again.clicked() {
                actions.push(Action::Refresh);
            }
            if nav_button(ui, &pal, glyph::RECENT, "История (Ctrl+Shift+H)", true).clicked() {
                actions.push(Action::OpenJournal(crate::app::JournalTab::Folders));
            }
            ui.add_space(6.0);
            let nav = pal.interface.navigation();
            let (addr_w, search_w) = navigation_widths(ui.available_width());
            let (addr_rect, _) = ui.allocate_exact_size(vec2(addr_w, nav.height), Sense::hover());
            if let Some(panes) = self.panes() {
                let active = self.active;
                let areas = pane_addresses(addr_rect, self.settings.pane_split);
                for (side, tab) in panes.into_iter().enumerate() {
                    let rect = areas[side];
                    let mine = tab == active;
                    self.active = tab;
                    let mut own = Vec::new();
                    let mut bar = ui.new_child(UiBuilder::new().id_salt(("pane-path", side)).max_rect(rect));
                    self.address_bar(&mut bar, rect, mine, &mut own);
                    self.active = active;
                    if mine {
                        ui.painter().rect_stroke(rect, rad(10), Stroke::new(1.5, pal.accent), StrokeKind::Inside);
                    } else if !own.is_empty() || (ui.rect_contains_pointer(rect) && ui.input(|i| i.pointer.primary_pressed())) {
                        actions.push(Action::FocusPane(tab));
                    }
                    actions.append(&mut own);
                }
            } else {
                self.address_bar(ui, addr_rect, true, actions);
            }
            ui.add_space(8.0);
            let (search_rect, _) = ui.allocate_exact_size(vec2(search_w, nav.height), Sense::hover());
            self.search_box(ui, search_rect, actions);
        });
    }

    fn drive_title_for(&self, root: &Path) -> Option<String> {
        self.drives.iter().find(|d| d.path == root).map(|d| d.title())
    }

    fn address_bar(&mut self, ui: &mut Ui, rect: Rect, active: bool, actions: &mut Vec<Action>) {
        let pal = self.pal;
        let editing = active && self.addr_edit.is_some();
        ui.painter().rect(rect, rad(10), pal.field, Stroke::new(1.0, if editing { pal.accent } else { pal.border }), StrokeKind::Inside);
        if editing {
            let id = Id::new("address-edit");
            let mut text = self.addr_edit.take().unwrap_or_default();
            let resp = ui.put(
                rect.shrink2(vec2(12.0, 0.0)),
                TextEdit::singleline(&mut text)
                    .id(id)
                    .frame(Frame::NONE)
                    .vertical_align(Align::Center)
                    .lock_focus(true)
                    .hint_text("Введите путь, например C:\\Users или %APPDATA%")
                    .desired_width(f32::INFINITY),
            );
            if self.addr_focus {
                resp.request_focus();
                if let Some(mut st) = TextEdit::load_state(ui.ctx(), id) {
                    st.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(text.chars().count()))));
                    TextEdit::store_state(ui.ctx(), id, st);
                }
                self.addr_focus = false;
            }
            if std::mem::take(&mut self.addr_end) {
                resp.request_focus();
                let mut st = TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
                st.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(text.chars().count()))));
                TextEdit::store_state(ui.ctx(), id, st);
            }
            let enter = ui.input(|i| i.key_pressed(Key::Enter));
            self.addr_edit = Some(text.clone());
            if let Some(p) = self.address_hints(&ui.ctx().clone(), rect, &text) {
                self.addr_edit = None;
                actions.push(Action::GoTyped(p));
                return;
            }
            // Щелчок по подсказке отбирает фокус раньше, чем сработает: правку не закрываем.
            let over = ui
                .input(|i| i.pointer.interact_pos())
                .zip(ui.data(|d| d.get_temp::<Rect>(Id::new("addr-pop"))))
                .is_some_and(|(p, r)| r.contains(p));
            if resp.lost_focus() && over && !enter && !ui.input(|i| i.key_pressed(Key::Escape)) {
                resp.request_focus();
            } else if resp.lost_focus() {
                if enter && !text.trim().is_empty() {
                    actions.push(Action::GoTyped(fs_model::expand_user_path(&text)));
                }
                self.addr_edit = None;
                ui.data_mut(|d| d.remove::<Rect>(Id::new("addr-pop")));
            }
            return;
        }
        let t = self.tab();
        let mut rect = rect;
        if pal.interface == Interface::Pro && rect.width() >= 182. && !t.is_home() && !t.is_bin() && !t.path.as_os_str().is_empty() {
            let copy = Rect::from_center_size(rect.right_center() - vec2(17., 0.), vec2(28., 28.));
            let resp =
                ui.interact(copy, ui.make_persistent_id("copy-folder-path"), Sense::click()).say(Wt::Button, "Копировать путь папки");
            ui.painter().rect_filled(copy, rad(5), hover_fill(ui, resp.id, resp.hovered(), &pal));
            paint_glyph(ui.painter(), copy.center(), glyph::COPY, 14., pal.text_dim);
            if resp.on_hover_text(format!("Копировать путь папки\n{}", t.path.display())).clicked() {
                actions.push(Action::CopyPath(vec![t.path.clone()]));
            }
            rect.max.x = copy.left() - 2.;
        }
        let bg = ui.interact(rect, ui.make_persistent_id("address-bg"), reach::TAP);
        if bg.clicked() {
            actions.push(Action::EditAddress);
        }
        bg.on_hover_cursor(CursorIcon::Text);

        let mut segs: Vec<(String, PathBuf)> = vec![("Этот компьютер".into(), PathBuf::new())];
        if t.is_bin() {
            segs.push(("Корзина".into(), t.path.clone()));
        } else if t.path.as_os_str().is_empty() {
            segs = vec![("Главная".into(), PathBuf::new())];
        } else {
            for (i, (label, p)) in fs_model::breadcrumbs(&t.path).into_iter().enumerate() {
                let label = if i == 0 { self.drive_title_for(&p).unwrap_or(label) } else { label };
                segs.push((label, p));
            }
        }
        let extra = t.search.as_ref().map(|s| format!("Поиск «{}»", s.query));
        let virtual_view = extra.is_some();
        if let Some(x) = extra {
            segs.push((x, t.path.clone()));
        }
        let font = FontId::proportional(14.0);
        let widths: Vec<f32> = segs
            .iter()
            .map(|(l, _)| ui.painter().layout_no_wrap(l.clone(), font.clone(), pal.text).size().x.min(220.0) + 16.0 + 20.0)
            .collect();
        let inner = rect.shrink2(vec2(6.0, 4.0));
        let avail = inner.width() - 10.0;
        let mut first = 0;
        let mut total: f32 = widths.iter().sum();
        while total + if first > 0 { 22.0 } else { 0.0 } > avail && first + 1 < segs.len() {
            total -= widths[first];
            first += 1;
        }
        let mut x = inner.left();
        let p = ui.painter().clone();
        if first > 0 {
            p.text(pos2(x + 6.0, inner.center().y), Align2::LEFT_CENTER, "…", font.clone(), pal.text_dim);
            x += 22.0;
        }
        let last = segs.len() - 1;
        for (i, (label, path)) in segs.iter().enumerate().skip(first) {
            let is_last = i == last;
            let col = if is_last && pal.interface == Interface::Pro {
                pal.accent
            } else if is_last {
                pal.text
            } else {
                pal.text_dim
            };
            let g = elided(&p, label, font.clone(), col, (inner.right() - x - 36.0).clamp(8., 220.));
            let r = Rect::from_min_size(pos2(x, inner.top()), vec2(g.size().x + 16.0, inner.height()));
            let resp = ui.interact(r, ui.make_persistent_id(("crumb", i, path)), Sense::click()).say(Wt::Button, format!("Папка {label}"));
            let fill = match (is_last, pal.interface) {
                (true, Interface::Fluent) => pal.selection,
                (true, Interface::Personal) => pal.hover,
                _ => hover_fill(ui, resp.id, resp.hovered(), &pal),
            };
            p.rect_filled(r, rad(7), fill);
            p.galley(pos2(r.left() + 8.0, r.center().y - g.size().y / 2.0), g, col);
            if is_last && !virtual_view && resp.clicked() {
                actions.push(Action::EditAddress);
            }
            if is_last {
                resp.clone().on_hover_text(if path.as_os_str().is_empty() { label.clone() } else { path.display().to_string() });
            }
            if resp.clicked() && !(is_last && !virtual_view) {
                if path.as_os_str().is_empty() && segs[0].0 == "Этот компьютер" {
                    actions.push(Action::Home)
                } else {
                    actions.push(Action::Navigate(path.clone()))
                }
            }
            if resp.middle_clicked() {
                actions.push(Action::OpenInNewTab(path.clone()));
            }
            if !path.as_os_str().is_empty() {
                self.drop_zones.push((r, path.clone()));
            }
            x = r.right();
            if is_last && virtual_view {
                break;
            }
            let cr = Rect::from_min_size(pos2(x, inner.top()), vec2(20.0, inner.height()));
            let cresp = ui.interact(cr, ui.make_persistent_id(("crumb-chev", i, path)), Sense::click());
            let cresp = cresp.say(Wt::Button, format!("Папки внутри «{label}»"));
            reach::opens_menu(&cresp);
            p.rect_filled(cr, rad(6), hover_fill(ui, cresp.id, cresp.hovered(), &pal));
            paint_glyph(&p, cr.center(), glyph::CHEVRON_RIGHT, 9.0, pal.text_faint);
            let popup_path = path.clone();
            let drives = self.drives.clone();
            let show_hidden = self.settings.show_hidden;
            Popup::menu(&cresp).frame(menu_frame_style(&pal, ui.style())).gap(6.0).show(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                    reach::menu_keys(ui, |ui| {
                        if popup_path.as_os_str().is_empty() {
                            for d in &drives {
                                if menu_item(ui, &pal, Some(glyph::DRIVE), &d.title(), "", true) {
                                    actions.push(Action::Navigate(d.path.clone()));
                                }
                            }
                        } else {
                            let (subs, pending) = subfolders_cached(ui, &popup_path, show_hidden);
                            if subs.is_empty() {
                                menu_item(ui, &pal, None, if pending { "Читаем папки…" } else { "Нет вложенных папок" }, "", false);
                            }
                            for (name, sp) in subs {
                                if menu_item(ui, &pal, None, &name, "", true) {
                                    actions.push(Action::Navigate(sp));
                                }
                            }
                        }
                    })
                });
            });
            x = cr.right();
        }
    }

    fn search_box(&mut self, ui: &mut Ui, rect: Rect, actions: &mut Vec<Action>) {
        let pal = self.pal;
        let id = Id::new(("search-box", self.tab().id));
        let focused = ui.memory(|m| m.has_focus(id));
        ui.painter().rect(rect, rad(10), pal.field, Stroke::new(1.0, if focused { pal.accent } else { pal.border }), StrokeKind::Inside);
        let title = self.tab_title(self.tab());
        let has_text = !self.tab().filter.is_empty() || self.tab().search.is_some();
        let enabled = !self.tab().is_home();
        let deep = self.tab().in_archive || self.tab().is_folder() || self.tab().search.is_some();
        let t = self.tab();
        let can_run = (deep || !enabled) && (!t.filter.trim().is_empty() || t.want.narrows());
        let search = t.search.as_ref();
        let pending = (!enabled && has_text) || search.is_some_and(|s| s.query != t.filter.trim());
        let running = search.is_some_and(|s| !s.done);
        let scope = if !enabled || t.path.as_os_str().is_empty() {
            "Искать на всех дисках"
        } else if t.in_archive {
            "Поиск по именам внутри архива"
        } else if t.want.inside {
            "Искать в подпапках и содержимом файлов"
        } else {
            "Искать во вложенных папках"
        };
        let icon = Rect::from_center_size(pos2(rect.left() + 18., rect.center().y), vec2(28., 26.));
        if can_run {
            let start = ui.interact(icon, id.with("start"), Sense::click()).say(Wt::Button, scope);
            ui.painter().rect_filled(icon, rad(6), hover_fill(ui, start.id, start.hovered(), &pal));
            if start.on_hover_text(format!("{scope} (Enter)")).clicked() {
                actions.push(Action::StartSearch);
            }
        }
        paint_glyph(
            ui.painter(),
            pos2(rect.left() + 18.0, rect.center().y),
            glyph::SEARCH,
            14.0,
            if focused || can_run { pal.accent } else { pal.text_dim },
        );
        let minimal = pal.interface == Interface::Minimal;
        let shortcut = crate::keys::label("Ctrl+F").replace('+', " ");
        let shortcut_w = ui.painter().layout_no_wrap(shortcut.clone(), FontId::proportional(11.), pal.text_faint).size().x + 12.;
        let show_shortcut = !minimal && !shortcut.is_empty() && rect.width() >= shortcut_w + 154.;
        let mut right_pad = if has_text {
            36.
        } else if !show_shortcut {
            10.
        } else {
            shortcut_w + 16.
        };
        if has_text && pal.interface != Interface::Personal && rect.width() >= 198. && (!pending || can_run) {
            let label = search_badge(pal.interface, t.view.len(), pending, running, search.is_some_and(|s| s.truncated));
            let max_w = (rect.width() - 164.).clamp(32., 108.);
            let label = if !pending && pal.interface == Interface::Fluent && max_w < 94. {
                search_badge(Interface::Minimal, t.view.len(), false, running, search.is_some_and(|s| s.truncated))
            } else {
                label
            };
            let galley = elided(ui.painter(), &label, FontId::proportional(11.5), pal.accent, max_w);
            let bw = galley.size().x + 12.;
            let badge = Rect::from_center_size(pos2(rect.right() - 36. - bw / 2., rect.center().y), vec2(bw, 21.));
            if !minimal {
                ui.painter().rect_filled(badge, rad(6), pal.selection);
            }
            ui.painter().galley(badge.center() - galley.size() / 2., galley, pal.accent);
            let tip = if pending {
                scope.to_owned()
            } else if let Some(state) = search {
                format!("Найдено {} · проверено папок {}", t.view.len(), state.scanned)
            } else {
                format!("В текущей папке показано {}", t.view.len())
            };
            let resp = ui.interact(badge, id.with("hits"), if pending { Sense::click() } else { Sense::hover() });
            if pending {
                if resp.say(Wt::Button, scope).on_hover_text(tip).clicked() {
                    actions.push(Action::StartSearch);
                }
            } else {
                resp.on_hover_text(tip);
            }
            right_pad += bw + 3.;
        }
        let text_rect = Rect::from_min_max(rect.min + vec2(34.0, 0.0), rect.max - vec2(right_pad, 0.0));
        let hint = if minimal || text_rect.width() < 135. {
            if !enabled {
                "Все диски".to_owned()
            } else if deep {
                "Поиск".to_owned()
            } else {
                "Фильтр".to_owned()
            }
        } else if pal.interface == Interface::Pro && deep && t.want.inside {
            "Имя и содержимое".to_owned()
        } else if deep {
            format!("Поиск в «{title}»")
        } else if enabled {
            format!("Отобрать в «{title}»")
        } else {
            "Поиск на всех дисках".to_string()
        };
        let t = self.tab_mut();
        let name = if minimal || text_rect.width() < 135. { format!("{} · {}", hint, title) } else { hint.clone() };
        let resp = ui
            .add_enabled_ui(true, |ui| {
                ui.put(
                    text_rect,
                    TextEdit::singleline(&mut t.filter)
                        .id(id)
                        .frame(Frame::NONE)
                        .vertical_align(Align::Center)
                        .hint_text(hint)
                        .desired_width(f32::INFINITY),
                )
            })
            .inner;
        reach::name_field(&resp, &name);
        if resp.changed() {
            actions.push(Action::FilterChanged);
        }
        if self.search_focus {
            resp.request_focus();
            self.search_focus = false;
        }
        if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            actions.push(Action::StartSearch);
        }
        if resp.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
            actions.push(Action::ClearSearch);
        }
        if has_text {
            let cr = Rect::from_center_size(pos2(rect.right() - 20.0, rect.center().y), vec2(26.0, 26.0));
            let cresp =
                ui.interact(cr, Id::new("search-clear"), Sense::click()).on_hover_text("Очистить (Esc)").say(Wt::Button, "Очистить поиск");
            ui.painter().rect_filled(cr, rad(6), hover_fill(ui, cresp.id, cresp.hovered(), &pal));
            paint_glyph(ui.painter(), cr.center(), glyph::CLOSE, 10.0, pal.text_dim);
            if cresp.clicked() {
                actions.push(Action::ClearSearch);
            }
        } else if show_shortcut {
            let kr = Rect::from_center_size(pos2(rect.right() - 8. - shortcut_w / 2., rect.center().y), vec2(shortcut_w, 20.0));
            let key = shortcut;
            ui.painter().with_clip_rect(kr).rect_stroke(kr, rad(5), Stroke::new(1.0, pal.border), StrokeKind::Inside);
            ui.painter().with_clip_rect(kr).text(kr.center(), Align2::CENTER_CENTER, key, FontId::proportional(11.0), pal.text_faint);
        }
    }

    // ---------------- боковая панель ----------------

    #[allow(clippy::too_many_arguments)]
    fn side_item(
        &self,
        ui: &mut Ui,
        id: Id,
        label: &str,
        count: Option<usize>,
        active: bool,
        drop_path: Option<&Path>,
        paint_icon: impl FnOnce(&Painter, Rect),
    ) -> Response {
        let pal = self.pal;
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), pal.interface.navigation().place), Sense::hover());
        let resp = ui.interact(rect, id, Sense::click());
        let resp = resp.say_on(Wt::ListBoxOption, active, count.map_or(label.to_string(), |n| format!("{label}, {n}")));
        let p = ui.painter();
        if !active {
            p.rect_filled(rect, rad(8), hover_fill(ui, id, resp.hovered(), &pal));
        }
        if self.drag.is_some() && drop_path.is_some() && ui.rect_contains_pointer(rect) {
            p.rect_stroke(rect, rad(8), Stroke::new(1.5, pal.accent), StrokeKind::Inside);
        }
        let size = match pal.interface {
            Interface::Minimal => 18.,
            Interface::Fluent => 26.,
            Interface::Pro => 20.,
            _ => 23.,
        };
        paint_icon(p, Rect::from_center_size(pos2(rect.left() + 20.0, rect.center().y), egui::Vec2::splat(size)));
        let cw = if let Some(c) = count {
            let txt = if c >= 1000 { format!("{},{} тыс.", c / 1000, (c % 1000) / 100) } else { c.to_string() };
            let r =
                p.text(pos2(rect.right() - 8.0, rect.center().y), Align2::RIGHT_CENTER, txt, FontId::proportional(12.0), pal.text_faint);
            r.width() + 10.0
        } else {
            0.0
        };
        let font = if active && pal.interface != Interface::Personal { semibold(14.) } else { FontId::proportional(14.) };
        let g = elided(p, label, font, pal.text, rect.width() - 50.0 - cw);
        p.galley(pos2(rect.left() + 42.0, rect.center().y - g.size().y / 2.0), g, pal.text);
        resp
    }

    // ---------------- область содержимого ----------------

    fn content(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let pal = self.pal;
        if self.tab().is_home() {
            return self.home_view(ui, actions);
        }
        let full = ui.max_rect();
        let header_h = match self.settings.look.interface {
            crate::look::Interface::Minimal => 54.0,
            crate::look::Interface::Pro => 64.0,
            _ => 86.0,
        } + if self.settings.look.shown("chips") { 46.0 } else { 0.0 };
        let header = Rect::from_min_size(full.min, vec2(full.width(), header_h));
        let mut hui = ui.new_child(UiBuilder::new().max_rect(header.shrink2(vec2(24.0, 0.0))).id_salt("hdr"));
        self.folder_header(&mut hui, actions);
        ui.painter().line_segment([pos2(full.left(), header.bottom()), pos2(full.right(), header.bottom())], Stroke::new(1.0, pal.divider));
        let body = Rect::from_min_max(pos2(full.left(), header.bottom() + 1.0), full.max);
        let t = self.tab();
        // Список файлов для клавиатуры и диктора — один элемент; что под курсором, он называет сам.
        let list = Id::new(("files", t.id));
        let about = format!("{}, {}", self.tab_title(t), t.folder_stats(self.settings.show_hidden));
        let mut bui = ui.new_child(
            UiBuilder::new()
                .id(list)
                .max_rect(body)
                .sense(Sense::focusable_noninteractive())
                .accessibility_role(egui::accesskit::Role::ListBox)
                .accessibility_label(about),
        );
        if !self.drawing_other {
            reach::set_list(ui.ctx(), Some(list));
            reach::zone(ui.ctx(), "files", body, list);
            let on = t.cursor.as_ref().filter(|c| t.index_of(c).is_some()).map(|c| Id::new(("item", t.id, c)));
            ui.ctx().accesskit_node_builder(list, |n| {
                n.set_multiselectable();
                if let Some(id) = on {
                    n.set_active_descendant(id.accesskit_id());
                }
            });
        }
        if let Some(err) = &t.error {
            let msg = err.clone();
            centered_message(
                &mut bui,
                &pal,
                glyph::WARNING,
                if t.in_archive {
                    "Не удалось открыть архив"
                } else {
                    "Не удалось открыть папку"
                },
                &msg,
                Some(("Повторить", Action::Refresh)),
                actions,
            );
            return;
        }
        if t.view.is_empty() {
            // Фон — раньше кнопки: иначе он забирал бы её щелчки.
            let bg = bui.interact(body, Id::new(("blank-empty", t.id)), reach::TAP);
            let busy = t.loading_since.is_some() || t.search.as_ref().is_some_and(|s| !s.done);
            if busy {
                if t.loading_since.is_none_or(|s| s.elapsed() > Duration::from_millis(150)) {
                    egui::Spinner::new()
                        .size(24.0)
                        .color(pal.accent)
                        .paint_at(&bui, Rect::from_center_size(body.center(), vec2(24.0, 24.0)));
                }
                bui.ctx().request_repaint_after(Duration::from_millis(100));
            } else {
                let (title, sub, g) = if t.search.is_some() {
                    ("Ничего не найдено", "Попробуйте изменить запрос. Поддерживаются шаблоны: *.pdf, отчёт?.docx", glyph::SEARCH)
                } else if self.label_for(&t.path).is_some() && t.filter.is_empty() {
                    ("Метка пока пуста", "Перетащите сюда файлы или выберите «Копировать в → метку» в меню файла", glyph::STAR)
                } else if t.is_bin() {
                    ("Корзина пуста", "Удалённые файлы появятся здесь, и их можно будет вернуть", glyph::DELETE)
                } else if t.filter.is_empty() && t.cat == Cat::All && t.want.narrows() {
                    ("Под фильтр ничего не подходит", "В этой папке нет файлов с такой датой или размером", glyph::SEARCH)
                } else if !t.filter.is_empty() || t.cat != Cat::All || t.want.narrows() {
                    let sub = if t.is_folder() {
                        "Нажмите Enter в поиске, чтобы искать во вложенных папках"
                    } else {
                        "Попробуйте другое имя"
                    };
                    ("Нет совпадений", sub, glyph::SEARCH)
                } else {
                    ("Эта папка пуста", "Перетащите сюда файлы или создайте новую папку", glyph::DOCUMENT)
                };
                let button = t
                    .search
                    .as_ref()
                    .filter(|s| !t.want.inside && !s.query.is_empty())
                    .map(|_| ("Искать внутри файлов", Action::SetWant(fs_model::Want { inside: true, ..t.want })))
                    // Папка кажется пустой только из-за фильтра — даём его снять тут же.
                    .or_else(|| {
                        let clear = fs_model::Want { inside: t.want.inside, ..Default::default() };
                        (t.want.narrows() && !t.entries.is_empty()).then_some(("Сбросить фильтр", Action::SetWant(clear)))
                    });
                centered_message(&mut bui, &pal, g, title, sub, button, actions);
            }
            self.background_menu(&bg, actions);
            return;
        }
        self.list_body(&mut bui, body, actions);
        self.selection_bar(ui, full, actions);
    }

    fn folder_header(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let pal = self.pal;
        let t = self.tab();
        let r = ui.max_rect();
        let compact = matches!(self.settings.look.interface, crate::look::Interface::Minimal | crate::look::Interface::Pro);
        let side = if compact { 36.0 } else { 52.0 };
        let pad = match self.settings.look.interface {
            crate::look::Interface::Minimal => 9.,
            crate::look::Interface::Pro => 14.,
            _ => 16.,
        };
        let top = Rect::from_min_size(r.min + vec2(0.0, pad), vec2(r.width(), side));
        let p = ui.painter().clone();
        let tile = Rect::from_min_size(top.min, vec2(side, side));
        if let Some(l) = self.label_for(&t.path).filter(|_| t.search.is_none()) {
            p.rect_filled(tile, rad(14), label_color(l.color).gamma_multiply(0.22));
            p.circle_filled(tile.center(), 10.0, label_color(l.color));
        } else if t.search.is_some() {
            p.rect_filled(tile, rad(14), pal.selection);
            paint_glyph(&p, tile.center(), glyph::SEARCH, 22.0, pal.accent);
        } else if t.is_bin() {
            p.rect_filled(tile, rad(14), pal.selection);
            paint_glyph(&p, tile.center(), glyph::DELETE, 22.0, pal.accent);
        } else if t.in_archive {
            let (bg, fg) = pal.kind_tile(FileKind::Archive);
            p.rect_filled(tile, rad(14), bg);
            paint_glyph(&p, tile.center(), glyph::PACKAGE, 22.0, fg);
        } else {
            let (bg, _) = pal.kind_tile(FileKind::Folder);
            p.rect_filled(tile, rad(14), bg);
            self.place_icon(&p, tile.shrink(10.0), &t.path);
        }
        let title = self.tab_title(t);
        let stats = if let Some(s) = &t.search {
            let state = if s.done {
                if s.truncated { " · показаны первые 10 000".to_string() } else { String::new() }
            } else {
                format!(" · идёт поиск, просмотрено {} папок", fs_model::format_count(s.scanned as usize))
            };
            let n = plural(t.view.len(), "элемент", "элемента", "элементов");
            if t.path.as_os_str().is_empty() {
                format!("Найдено {n} на всех дисках{state}")
            } else {
                format!(
                    "Найдено {n} в «{}»{state}",
                    t.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| t.path.display().to_string())
                )
            }
        } else {
            let mut s = if t.error.is_some() { "Недоступно".to_string() } else { t.folder_stats(self.settings.show_hidden) };
            if t.in_archive {
                let kind = t
                    .path
                    .ancestors()
                    .find(|a| archive::is_archive(a))
                    .and_then(|a| a.extension())
                    .map(|e| e.to_string_lossy().to_uppercase());
                s.push_str(&format!(" · архив {}, только чтение", kind.unwrap_or_default()));
            }
            if t.is_bin() && !t.entries.is_empty() {
                s.push_str(" · правая кнопка — восстановить");
            }
            if let Some(m) = t.dir_mtime {
                s.push_str(&format!(" · изменено {}", format_time(m)));
            }
            s
        };
        let is_folder = t.is_folder();
        let (t_bin, want, searching, has_files) = (t.is_bin(), t.want, t.search.is_some(), !t.entries.is_empty());
        let cur = t.path.clone();
        let sort = self.settings.sort;
        let counts = t.cat_counts(self.settings.show_hidden);
        let cat = t.cat;

        // Кнопки справа.
        let mut bx = ui.new_child(
            UiBuilder::new()
                .max_rect(Rect::from_min_max(pos2(top.right() - 420.0, top.center().y - 18.0), pos2(top.right(), top.center().y + 18.0)))
                .layout(egui::Layout::right_to_left(Align::Center)),
        );
        bx.spacing_mut().item_spacing.x = pal.interface.navigation().gap;
        // У корзины кнопки длиннее: название важнее подписей на них.
        let minimal = pal.interface == Interface::Minimal;
        let pro = pal.interface == Interface::Pro;
        let tight = minimal || top.width() < if t_bin { 800.0 } else { 640.0 };
        // В совсем узкой панели остаётся место только под «Создать».
        let tiny = top.width() < 380.0;
        let (in_archive, broken) = (t.in_archive, t.error.is_some());
        if in_archive
            && !broken
            && folder_button(&mut bx, &pal, Some(glyph::PACKAGE), "Извлечь всё", false, true)
                .on_hover_text("Распаковать архив в папку рядом с ним")
                .clicked()
            && let Some((zip, _)) = crate::archive::split_virtual(&cur)
        {
            actions.push(Action::ExtractDialog(zip));
        }
        if t_bin && has_files {
            if folder_button(&mut bx, &pal, Some(glyph::DELETE), if tight { "" } else { "Очистить" }, false, false)
                .say(Wt::Button, "Очистить корзину")
                .on_hover_text("Удалить всё из корзины навсегда")
                .clicked()
            {
                actions.push(Action::EmptyBin);
            }
            if folder_button(&mut bx, &pal, Some(glyph::RECENT), if tight { "" } else { "Восстановить всё" }, false, true)
                .say(Wt::Button, "Восстановить всё")
                .on_hover_text("Вернуть всё на прежние места")
                .clicked()
            {
                actions.push(Action::Restore(Vec::new()));
            }
        }
        let create = if !is_folder {
            None
        } else {
            Some(
                folder_button(
                    &mut bx,
                    &pal,
                    Some(glyph::ADD),
                    if tight && !(minimal && top.width() > 510.) { "" } else { "Создать" },
                    true,
                    true,
                )
                .say(Wt::Button, "Создать")
                .on_hover_text("Создать"),
            )
        };
        if let Some(create) = create {
            dropdown(&bx, &create, &pal, |ui| {
                create_items(ui, &pal, actions);
            });
        }
        let sort_label = match sort.key {
            _ if tight => "",
            SortKey::Name => "Имя",
            SortKey::Modified if t_bin => "Удалён",
            SortKey::Modified => "Дата",
            SortKey::Created => "Создан",
            SortKey::Kind => "Тип",
            SortKey::Size => "Размер",
        };
        if !tiny {
            // Вид: рисунок текущей раскладки и её название.
            let now = crate::app::preset_of(self.settings.view, self.settings.look.tile);
            let name = crate::app::PRESETS[now].name.split(' ').next().unwrap_or_default();
            let vr = folder_button(&mut bx, &pal, Some(' '), if tight || top.width() < 700.0 { "" } else { name }, true, false);
            paint_view(bx.painter(), pos2(vr.rect.left() + 20.0, vr.rect.center().y), now, pal.text);
            let tip = format!("Вид: {}", crate::app::PRESETS[now].name.to_lowercase());
            let vr = vr.on_hover_text(&tip).say(Wt::Button, tip);
            dropdown(&bx, &vr, &pal, |ui| view_items(ui, &pal, self.settings.view, &self.settings.look, actions));

            // Стрелка направления — отдельной кнопкой: порядок меняют чаще, чем признак.
            let (dr, dresp) = bx.allocate_exact_size(vec2(32.0, pal.interface.navigation().height), Sense::click());
            bx.painter().rect(
                dr,
                rad(9),
                hover_fill(&bx, dresp.id, dresp.hovered(), &pal),
                Stroke::new(1.0, pal.border),
                StrokeKind::Inside,
            );
            let (c, d) = (dr.center(), if sort.ascending { -1.0 } else { 1.0 });
            let line = Stroke::new(1.6, pal.text);
            bx.painter().line_segment([c - vec2(0.0, 6.0), c + vec2(0.0, 6.0)], line);
            bx.painter().line_segment([c + vec2(-4.0, 2.0 * d), c + vec2(0.0, 6.0 * d)], line);
            bx.painter().line_segment([c + vec2(4.0, 2.0 * d), c + vec2(0.0, 6.0 * d)], line);
            let tip = format!("{} — нажмите, чтобы наоборот", fs_model::order_name(sort.key, sort.ascending));
            if dresp.on_hover_text(&tip).say(Wt::Button, tip).clicked() {
                actions.push(Action::SetSort(SortSpec { ascending: !sort.ascending, ..sort }));
            }
            bx.add_space(-4.0);
            let sr = folder_button(&mut bx, &pal, Some(glyph::SORT), sort_label, true, false)
                .on_hover_text(format!("Сортировка: {}", fs_model::order_name(sort.key, sort.ascending).to_lowercase()))
                .say(Wt::Button, format!("Сортировка: {}", fs_model::order_name(sort.key, sort.ascending).to_lowercase()));
            dropdown(&bx, &sr, &pal, |ui| {
                sort_items(ui, &pal, sort, actions);
            });
        }
        if (is_folder || searching) && !t_bin && !tiny {
            let on = want.narrows() || want.inside;
            let fr = folder_button(&mut bx, &pal, Some(glyph::FILTER), if tight { "" } else { "Фильтр" }, true, false);
            let fr = fr.on_hover_text("Фильтр").say(Wt::Button, if on { "Фильтр, включён" } else { "Фильтр" });
            if on {
                bx.painter().circle_filled(fr.rect.right_top() + vec2(-7.0, 7.0), 4.0, pal.accent);
            }
            dropdown(&bx, &fr, &pal, |ui| want_items(ui, &pal, want, is_folder, actions));
        }
        if is_folder
            && top.width() > if pro || minimal { 740. } else { 920. }
            && folder_button(
                &mut bx,
                &pal,
                Some(glyph::TERMINAL),
                if minimal || top.width() < 920. { "" } else { "Терминал" },
                false,
                false,
            )
            .say(Wt::Button, "Терминал")
            .on_hover_text("Открыть терминал в этой папке")
            .clicked()
        {
            actions.push(Action::Terminal(cur.clone()));
        }
        let buttons_left = bx.min_rect().left();

        let text_x = tile.right() + if compact { 9.0 } else { 16.0 };
        let tw = buttons_left - text_x - 12.0;
        if tw > 18.0 {
            let g = elided(&p, &title, semibold(if compact { 16.0 } else { 24.0 }), pal.text, tw);
            p.galley(pos2(text_x, top.top() + if compact { -1.0 } else { 2.0 }), g, pal.text);
            let font = FontId::proportional(13.);
            let mut g2 = elided(&p, &stats, font.clone(), pal.text_dim, tw);
            if g2.elided {
                // На узкой панели убираем целые поля справа, а не половину даты.
                let mut short = stats.as_str();
                while let Some((head, _)) = short.rsplit_once(" · ") {
                    short = head;
                    g2 = elided(&p, short, font.clone(), pal.text_dim, tw);
                    if !g2.elided {
                        break;
                    }
                }
                let info = Rect::from_min_max(pos2(text_x, top.top()), pos2(text_x + tw, top.bottom()));
                ui.interact(info, ui.make_persistent_id("folder-summary"), Sense::hover()).on_hover_text(format!("{title}\n{stats}"));
            }
            p.galley(pos2(text_x, top.top() + if compact { 19.0 } else { 34.0 }), g2, pal.text_dim);
        }

        if !self.settings.look.shown("chips") {
            return;
        }
        // Фильтры по типу.
        let mut cx = ui.new_child(
            UiBuilder::new()
                .max_rect(Rect::from_min_size(pos2(r.left(), top.bottom() + if compact { 9.0 } else { 16.0 }), vec2(r.width(), 32.0)))
                .layout(egui::Layout::left_to_right(Align::Center)),
        );
        cx.spacing_mut().item_spacing.x = 6.0;
        // Не поместились — прокручиваются колесом, а не пропадают.
        cx.style_mut().always_scroll_the_only_direction = true;
        let strip = ScrollArea::horizontal().id_salt("chips").scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden);
        strip.show(&mut cx, |ui| {
            ui.horizontal(|cx| {
                for c in Cat::LIST {
                    let n = counts.get(&c).copied().unwrap_or(0);
                    if n == 0 && c != Cat::All && c != cat {
                        continue;
                    }
                    let active = c == cat;
                    let label = c.label();
                    let font = FontId::proportional(13.0);
                    let lg = cx.painter().layout_no_wrap(label.to_string(), font.clone(), pal.text);
                    let ng = cx.painter().layout_no_wrap(n.to_string(), FontId::proportional(12.0), pal.text_faint);
                    let w = 12.0 + 14.0 + lg.size().x + 6.0 + ng.size().x + 12.0;
                    let (rect, resp) = cx.allocate_exact_size(vec2(w, 30.0), Sense::click());
                    let resp = resp.say_on(Wt::ListBoxOption, active, format!("{label}, {n}"));
                    let k = anim::flag(cx.ctx(), resp.id.with("on"), active, 0.15);
                    let p = cx.painter();
                    let fill = mix(pal.content, pal.text, k);
                    p.rect(
                        rect,
                        rad(15),
                        if k > 0.01 { fill } else { hover_fill(cx, resp.id, resp.hovered(), &pal) },
                        Stroke::new(1.0, mix(pal.border, pal.text, k)),
                        StrokeKind::Inside,
                    );
                    let fg = mix(pal.text, pal.content, k);
                    p.circle_filled(pos2(rect.left() + 16.0, rect.center().y), 4.0, cat_dot(c));
                    p.text(pos2(rect.left() + 26.0, rect.center().y), Align2::LEFT_CENTER, label, font, fg);
                    p.text(
                        pos2(rect.right() - 12.0, rect.center().y),
                        Align2::RIGHT_CENTER,
                        n.to_string(),
                        FontId::proportional(12.0),
                        mix(pal.text_faint, pal.content, k * 0.6),
                    );
                    if resp.clicked() {
                        actions.push(Action::SetCat(if active { Cat::All } else { c }));
                    }
                }
            })
        });
    }

    fn background_menu(&self, resp: &Response, actions: &mut Vec<Action>) {
        let pal = self.pal;
        let t = self.tab();
        let in_folder = t.is_folder();
        let cur = t.path.clone();
        let v = self.settings.view;
        let can_paste = self.has_clipboard();
        with_context_menu(resp, &pal, |ui| {
            submenu(ui, &pal, Some(glyph::GRID), "Вид", true, |ui| view_items(ui, &pal, v, &self.settings.look, actions));
            submenu(ui, &pal, Some(glyph::SORT), "Сортировка", true, |ui| sort_items(ui, &pal, self.settings.sort, actions));
            if menu_item(ui, &pal, Some(glyph::REFRESH), "Обновить", "F5", true) {
                actions.push(Action::Refresh);
            }
            menu_sep(ui, &pal);
            if menu_item(ui, &pal, Some(glyph::PASTE), "Вставить", "Ctrl+V", in_folder && can_paste) {
                actions.push(Action::Paste(None));
            }
            submenu(ui, &pal, Some(glyph::ADD), "Создать", in_folder, |ui| create_items(ui, &pal, actions));
            if menu_item(ui, &pal, Some(glyph::CHECK), "Выделить всё", "Ctrl+A", !t.view.is_empty()) {
                actions.push(Action::SelectAll);
            }
            if menu_item(ui, &pal, None, "Обратить выделение", "", !t.selected.is_empty()) {
                actions.push(Action::InvertSelection);
            }
            menu_sep(ui, &pal);
            if in_folder {
                match self.label_for(&cur).map(|_| ()) {
                    Some(()) => {}
                    None => submenu(ui, &pal, Some(glyph::TAG), "Сделать папку меткой", true, |ui| {
                        color_items(ui, &pal, None, |c| actions.push(Action::AddLabel { path: cur.clone(), color: c }));
                    }),
                }
            }
            if menu_item(ui, &pal, Some(glyph::MAP), "Центр освобождения места", "", in_folder) {
                actions.push(Action::Center(cur.ancestors().last().unwrap_or(&cur).to_owned()));
            }
            if menu_item(ui, &pal, Some(glyph::MAP), "Что занимает место", "", in_folder) {
                actions.push(Action::SpaceMap(cur.clone()));
            }
            if menu_item(ui, &pal, Some(glyph::COPY), "Найти одинаковые файлы", "", in_folder) {
                actions.push(Action::FindDuplicates { root: cur.clone(), min: 100 << 10 });
            }
            if menu_item(ui, &pal, Some(glyph::TERMINAL), "Открыть в терминале", "", in_folder) {
                actions.push(Action::Terminal(cur.clone()));
            }
            if in_folder {
                let targets = [cur.clone()];
                submenu(ui, &pal, Some(glyph::MORE), "Другие программы", true, |ui| self.shell_menu(ui, &targets, actions));
            }
            if menu_item(ui, &pal, Some(glyph::LINK), "Копировать путь", "Ctrl+Shift+C", in_folder || t.in_archive) {
                actions.push(Action::CopyPath(vec![cur.clone()]));
            }
            if menu_item(ui, &pal, Some(glyph::INFO), "Свойства", "Alt+Enter", in_folder) {
                actions.push(Action::Properties(cur.clone()));
            }
        });
    }

    fn item_menu(&self, resp: &Response, e: &Entry, actions: &mut Vec<Action>) {
        let pal = self.pal;
        let t = self.tab();
        if !Popup::is_id_open(&resp.ctx, Popup::default_response_id(resp)) && !resp.secondary_clicked() && !reach::is_asked(resp) {
            return;
        }
        let targets: Vec<PathBuf> = if t.selected.contains(&e.path) { t.selected_paths() } else { vec![e.path.clone()] };
        if t.is_bin() {
            with_context_menu(resp, &pal, |ui| {
                if menu_item_ex(ui, &pal, Some(glyph::RECENT), "Восстановить", "", true, true, None) {
                    actions.push(Action::Restore(targets.clone()));
                }
                if targets.len() == 1 && menu_item(ui, &pal, Some(glyph::EYE), "Быстрый просмотр", "Пробел", !e.is_dir)
                {
                    actions.push(Action::QuickLook(true));
                }
                menu_sep(ui, &pal);
                if menu_item(ui, &pal, Some(glyph::DELETE), "Удалить навсегда", "Del", true) {
                    actions.push(Action::Delete { paths: targets.clone(), permanent: true });
                }
            });
            return;
        }
        let single = targets.len() == 1;
        let is_dir = e.is_dir;
        let path = e.path.clone();
        let pinned = self.settings.pinned.contains(&path);
        let virtual_view = !t.is_folder() && !t.in_archive;
        let read_only = t.in_archive;
        let can_paste = self.has_clipboard();
        let runnable = !is_dir && matches!(e.ext.as_str(), "exe" | "msi" | "bat" | "cmd" | "ps1" | "com");
        let label_idx = self.settings.labels.iter().position(|l| crate::app::same_path_text(&l.path, &path));
        let zip = single && archive::is_archive(&path);
        with_context_menu(resp, &pal, |ui| {
            // Частые действия — строкой значков, как в Windows 11.
            match menu_icon_row(
                ui,
                &pal,
                &[
                    (glyph::CUT, "Вырезать (Ctrl+X)", !read_only),
                    (glyph::COPY, "Копировать (Ctrl+C)", true),
                    (glyph::RENAME, if single { "Переименовать (F2)" } else { "Переименовать все (F2)" }, !read_only),
                    (glyph::DELETE, "Удалить в корзину (Del)", !read_only),
                ],
            ) {
                Some(0) => actions.push(Action::Cut(targets.clone())),
                Some(1) => actions.push(Action::Copy(targets.clone())),
                Some(2) if single => actions.push(Action::StartRename(path.clone())),
                Some(2) => actions.push(Action::BatchRename(targets.clone())),
                Some(3) => actions.push(Action::Delete { paths: targets.clone(), permanent: false }),
                _ => {}
            }
            menu_sep(ui, &pal);
            // --- открыть ---
            if menu_item_ex(
                ui,
                &pal,
                Some(if is_dir { glyph::CHEVRON_RIGHT } else { glyph::OPEN }),
                if single { "Открыть" } else { "Открыть все" },
                "Enter",
                true,
                true,
                None,
            ) {
                actions.push(Action::OpenAll(targets.clone()));
            }
            if is_dir {
                if menu_item(ui, &pal, Some(glyph::NEW_TAB), "Открыть в новой вкладке", "", true) {
                    // Внутри архива папок на диске нет, поэтому спрашиваем список, а не диск.
                    for e in t.entries.iter().filter(|e| e.is_dir && targets.contains(&e.path)) {
                        actions.push(Action::OpenInNewTab(e.path.clone()));
                    }
                }
            } else {
                submenu(ui, &pal, Some(glyph::OPEN_WITH), "Открыть с помощью", !read_only, |ui| {
                    self.apps_menu(ui, &targets, actions)
                });
            }
            if menu_item(ui, &pal, Some(glyph::EYE), "Быстрый просмотр", "Пробел", single) {
                actions.push(Action::QuickLook(true));
            }
            if runnable && single && menu_item(ui, &pal, Some(glyph::ADMIN), "Запустить от имени администратора", "", true)
            {
                actions.push(Action::RunAsAdmin(path.clone()));
            }
            if virtual_view && single && menu_item(ui, &pal, Some(glyph::DOCUMENT), "Перейти к расположению", "", true)
            {
                actions.push(Action::ShowInFolder(path.clone()));
            }
            menu_sep(ui, &pal);
            // --- куда положить ---
            if is_dir && single && menu_item(ui, &pal, Some(glyph::PASTE), "Вставить в папку", "", can_paste) {
                actions.push(Action::Paste(Some(path.clone())));
            }
            if menu_item(ui, &pal, Some(glyph::COPY), "Дублировать", "Ctrl+D", !virtual_view && !read_only) {
                actions.push(Action::Duplicate(targets.clone()));
            }
            submenu(ui, &pal, Some(glyph::COPY), "Копировать в", true, |ui| {
                destination_items(ui, &pal, self, &targets, DropMode::Copy, actions);
            });
            submenu(ui, &pal, Some(glyph::MOVE_TO), "Переместить в", !read_only, |ui| {
                destination_items(ui, &pal, self, &targets, DropMode::Move, actions);
            });
            if let Some(other) = self.other_pane().filter(|_| !read_only) {
                if menu_item(ui, &pal, Some(glyph::SPLIT), "Копировать в соседнюю панель", "", true) {
                    actions.push(Action::TransferTo { paths: targets.clone(), target: other.to_path_buf(), mode: DropMode::Copy });
                }
                if menu_item(ui, &pal, Some(glyph::SPLIT), "Перенести в соседнюю панель", "", true) {
                    actions.push(Action::TransferTo { paths: targets.clone(), target: other.to_path_buf(), mode: DropMode::Move });
                }
            }
            if menu_item(ui, &pal, Some(glyph::PACKAGE), "Положить на полку", "Ctrl+Q", !read_only) {
                actions.push(Action::ToShelf(targets.clone()));
            }
            submenu(ui, &pal, Some(glyph::LINK), "Создать ярлык", !read_only, |ui| {
                if menu_item(ui, &pal, Some(glyph::LINK), "Здесь", "", t.is_folder()) {
                    actions.push(Action::Shortcut { paths: targets.clone(), dir: None });
                }
                if let Some(q) = self.quick.iter().find(|q| q.1 == glyph::DESKTOP)
                    && menu_item(ui, &pal, Some(glyph::DESKTOP), "На рабочем столе", "", true)
                {
                    actions.push(Action::Shortcut { paths: targets.clone(), dir: Some(q.2.clone()) });
                }
            });
            submenu(ui, &pal, Some(glyph::LINK), "Копировать путь или имя", true, |ui| {
                if menu_item(ui, &pal, None, "Полный путь", "Ctrl+Shift+C", true) {
                    actions.push(Action::CopyPath(targets.clone()));
                }
                if menu_item(ui, &pal, None, "Только имя", "", true) {
                    actions.push(Action::CopyName(targets.clone()));
                }
            });
            menu_sep(ui, &pal);
            // --- изменить ---
            let here = path.parent().map(Path::to_path_buf).unwrap_or_default();
            if zip && !read_only {
                submenu(ui, &pal, Some(glyph::PACKAGE), "Извлечь", true, |ui| {
                    let stem = archive::stem(&path);
                    if menu_item(ui, &pal, Some(glyph::FOLDER), &format!("В папку «{}»", short(&stem, 20)), "", true) {
                        actions.push(Action::ExtractTo { archive: path.clone(), dest: here.clone(), subfolder: true });
                    }
                    if menu_item(ui, &pal, Some(glyph::PASTE), "Прямо сюда", "", true) {
                        actions.push(Action::ExtractTo { archive: path.clone(), dest: here.clone(), subfolder: false });
                    }
                    menu_sep(ui, &pal);
                    if menu_item(ui, &pal, Some(glyph::SETTINGS), "В другую папку…", "", true) {
                        actions.push(Action::ExtractDialog(path.clone()));
                    }
                });
            }
            submenu(ui, &pal, Some(glyph::PACKAGE), "Сжать в ZIP", !read_only, |ui| {
                let name = archive::default_archive_name(&targets);
                if menu_item(ui, &pal, Some(glyph::PACKAGE), &format!("«{}» сюда", short(name.trim_end_matches(".zip"), 22)), "", true)
                {
                    actions.push(Action::Compress(targets.clone()));
                }
                if let Some(q) = self.quick.iter().find(|q| q.1 == glyph::DESKTOP)
                    && q.2 != here
                    && menu_item(ui, &pal, Some(glyph::DESKTOP), "На рабочий стол", "", true)
                {
                    actions.push(Action::CompressTo { paths: targets.clone(), dest: q.2.clone() });
                }
                menu_sep(ui, &pal);
                if menu_item(ui, &pal, Some(glyph::SETTINGS), "Выбрать папку и имя…", "", true) {
                    actions.push(Action::ZipDialog(targets.clone()));
                }
            });
            if single
                && !read_only
                && matches!(e.ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "bmp")
                && menu_item(ui, &pal, Some(glyph::PALETTE), "Сделать фоном Стрижа", "", true)
            {
                let l = crate::look::Look { picture: Some(path.clone()), ..self.settings.look.clone() };
                actions.push(Action::SetLook(Box::new(l)));
            }
            if single
                && !read_only
                && matches!(e.ext.as_str(), "ttf" | "otf")
                && menu_item(ui, &pal, Some(glyph::PALETTE), "Сделать шрифтом Стрижа", "", true)
            {
                let l = crate::look::Look { font: path.to_string_lossy().into_owned(), ..self.settings.look.clone() };
                actions.push(Action::SetLook(Box::new(l)));
            }
            if !read_only {
                submenu(ui, &pal, Some(glyph::MORE), "Другие программы", true, |ui| self.shell_menu(ui, &targets, actions));
            }
            if t.is_folder() && menu_item(ui, &pal, Some(glyph::NEW_FOLDER), "В новую папку", "", true) {
                actions.push(Action::NewFolderWith(targets.clone()));
            }
            if !is_dir && !e.ext.is_empty() && menu_item(ui, &pal, Some(glyph::CHECK), &format!("Выделить все .{}", e.ext), "", true)
            {
                actions.push(Action::SelectSameType(e.ext.to_string()));
            }
            menu_sep(ui, &pal);
            if menu_item(ui, &pal, Some(glyph::DELETE), "Удалить навсегда", "Shift+Del", !read_only) {
                actions.push(Action::Delete { paths: targets.clone(), permanent: true });
            }
            // --- панель ---
            if is_dir && single && !read_only {
                menu_sep(ui, &pal);
                if menu_item(
                    ui,
                    &pal,
                    Some(if pinned { glyph::UNPIN } else { glyph::PIN }),
                    if pinned { "Открепить" } else { "Закрепить на панели" },
                    "",
                    true,
                ) {
                    actions.push(if pinned { Action::Unpin(path.clone()) } else { Action::Pin(path.clone()) });
                }
                match label_idx {
                    Some(i) => {
                        let cur = self.settings.labels[i].color;
                        submenu(ui, &pal, Some(glyph::TAG), "Цвет метки", true, |ui| {
                            color_items(ui, &pal, Some(cur), |c| actions.push(Action::LabelColor(i, c)));
                        });
                        if menu_item(ui, &pal, Some(glyph::CLOSE), "Убрать из меток", "", true) {
                            actions.push(Action::RemoveLabel(i));
                        }
                    }
                    None => submenu(ui, &pal, Some(glyph::TAG), "Сделать меткой", true, |ui| {
                        color_items(ui, &pal, None, |c| actions.push(Action::AddLabel { path: path.clone(), color: c }));
                    }),
                }
                if menu_item(ui, &pal, Some(glyph::MAP), "Что занимает место", "", true) {
                    actions.push(Action::SpaceMap(path.clone()));
                }
                submenu(ui, &pal, Some(glyph::PALETTE), "Вид папки", true, |ui| self.folder_look_menu(ui, &path, actions));
                if menu_item(ui, &pal, Some(glyph::TERMINAL), "Открыть в терминале", "", true) {
                    actions.push(Action::Terminal(path.clone()));
                }
            }
            if let Some(k) = crate::cloud::kept(e).filter(|_| !read_only) {
                use crate::cloud::Kept;
                let many = !single || is_dir;
                if (many || k != Kept::Always) && menu_item(ui, &pal, Some(glyph::DOWNLOAD), "Всегда хранить на компьютере", "", true)
                {
                    actions.push(Action::Keep(targets.clone(), true));
                }
                if (many || k != Kept::Online) && menu_item(ui, &pal, Some(glyph::CLOUD), "Освободить место", "", true) {
                    actions.push(Action::Keep(targets.clone(), false));
                }
            }
            menu_sep(ui, &pal);
            if menu_item(ui, &pal, Some(glyph::EYE), "Показать в Проводнике Windows", "", single && !read_only) {
                actions.push(Action::Reveal(path.clone()));
            }
            if menu_item(ui, &pal, Some(glyph::INFO), "Свойства", "Alt+Enter", !read_only) {
                actions.push(Action::Properties(path.clone()));
            }
        });
    }

    /// Цвет и значок папки — видны только в Kometa.
    fn folder_look_menu(&self, ui: &mut Ui, path: &Path, actions: &mut Vec<Action>) {
        let pal = self.pal;
        let (color, mark) = self.folder_look_of(path);
        let caption = |ui: &mut Ui, t: &str| {
            let (r, _) = ui.allocate_exact_size(vec2(MENU_W, 26.0), Sense::hover());
            ui.painter().text(pos2(r.left() + 12.0, r.center().y), Align2::LEFT_CENTER, t, FontId::proportional(12.0), pal.text_faint);
        };
        let grid = |ui: &mut Ui,
                    n: usize,
                    per: usize,
                    paint: &dyn Fn(&Painter, Rect, usize),
                    on: &dyn Fn(usize) -> bool,
                    tip: &dyn Fn(usize) -> &'static str| {
            let cell = (MENU_W - 16.0) / per as f32;
            let (area, _) = ui.allocate_exact_size(vec2(MENU_W, n.div_ceil(per) as f32 * 40.0), Sense::hover());
            let mut hit = None;
            for i in 0..n {
                let c = pos2(area.left() + 8.0 + (i % per) as f32 * cell + cell / 2.0, area.top() + (i / per) as f32 * 40.0 + 20.0);
                let r = Rect::from_center_size(c, vec2(cell - 4.0, 36.0));
                let resp = ui.interact(r, ui.id().with((n, i)), Sense::click()).say_on(Wt::ListBoxOption, on(i), tip(i));
                if on(i) || resp.hovered() {
                    ui.painter().rect_filled(r, rad(7), if on(i) { pal.selection } else { pal.hover });
                }
                paint(ui.painter(), Rect::from_center_size(c, vec2(26.0, 26.0)), i);
                if resp.on_hover_text(tip(i)).clicked() {
                    hit = Some(i);
                }
            }
            hit
        };
        use crate::look::{FOLDER_COLORS, MARKS};
        caption(ui, "Цвет");
        let paint = |p: &Painter, r: Rect, i: usize| icons::paint_folder_as(p, r, false, Some(FOLDER_COLORS[i].1), None);
        if let Some(i) = grid(ui, FOLDER_COLORS.len(), 5, &paint, &|i| color == Some(FOLDER_COLORS[i].1), &|i| FOLDER_COLORS[i].0) {
            actions.push(Action::SetFolderLook(path.to_path_buf(), Some(Some(FOLDER_COLORS[i].1)), None));
        }
        caption(ui, "Значок");
        let paint = |p: &Painter, r: Rect, i: usize| paint_glyph(p, r.center(), MARKS[i].0, 17.0, pal.text);
        if let Some(i) = grid(ui, MARKS.len(), 8, &paint, &|i| mark == Some(MARKS[i].0), &|i| MARKS[i].1) {
            let m = MARKS[i].0;
            actions.push(Action::SetFolderLook(path.to_path_buf(), None, Some((mark != Some(m)).then_some(m))));
        }
        menu_sep(ui, &pal);
        if menu_item(ui, &pal, Some(glyph::CLOSE), "Обычный вид", "", color.is_some() || mark.is_some()) {
            actions.push(Action::SetFolderLook(path.to_path_buf(), Some(None), Some(None)));
        }
    }

    /// «Открыть с помощью»: программы, которые Windows советует для этих файлов.
    fn apps_menu(&self, ui: &mut Ui, targets: &[PathBuf], actions: &mut Vec<Action>) {
        let pal = self.pal;
        match self.shell.as_ref().filter(|s| s.targets == targets).map(|s| &s.apps) {
            Some(Some(apps)) => {
                self.foreign_items(ui, apps, actions);
                if !apps.is_empty() {
                    menu_sep(ui, &pal);
                }
            }
            _ => {
                actions.push(Action::ShellMenu(targets.to_vec()));
                menu_note(ui, &pal, "Загрузка…");
            }
        }
        if menu_item(ui, &pal, Some(glyph::OPEN_WITH), "Другая программа…", "", targets.len() == 1) {
            actions.push(Action::OpenWith(targets[0].clone()));
        }
    }

    /// Пункты, которые добавили в меню Windows другие программы.
    fn shell_menu(&self, ui: &mut Ui, targets: &[PathBuf], actions: &mut Vec<Action>) {
        match self.shell.as_ref().filter(|s| s.targets == targets).map(|s| &s.items) {
            Some(Some(v)) if v.is_empty() => menu_note(ui, &self.pal, "Программы ничего не добавили"),
            Some(Some(v)) => self.foreign_items(ui, v, actions),
            _ => {
                actions.push(Action::ShellMenu(targets.to_vec()));
                menu_note(ui, &self.pal, "Загрузка…");
            }
        }
    }

    fn foreign_items(&self, ui: &mut Ui, items: &[crate::shellmenu::Item], actions: &mut Vec<Action>) {
        let pal = self.pal;
        let mut i = 0;
        while let Some(x) = items.get(i) {
            // Вложенные пункты идут сразу за своим подменю и глубже него.
            let inner = items[i + 1..].iter().take_while(|y| y.depth > x.depth).count();
            i += 1 + inner;
            if x.separator {
                menu_sep(ui, &pal);
                continue;
            }
            let text = short_mid(&x.text, 32);
            let top = ui.next_widget_position();
            let g = x.checked.then_some(glyph::CHECK);
            if x.submenu {
                submenu(ui, &pal, g, &text, x.enabled, |ui| self.foreign_items(ui, &items[i - inner..i], actions));
            } else if menu_item(ui, &pal, g, &text, "", x.enabled) {
                actions.push(Action::ShellInvoke(x.id));
            }
            if let Some(t) = self.shell_icons.get(&x.id) {
                let r = Rect::from_center_size(pos2(top.x + 18.0, top.y + 16.0), vec2(16.0, 16.0));
                let tint = Color32::WHITE.gamma_multiply(if x.enabled { 1.0 } else { 0.4 });
                ui.painter().image(t.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), tint);
            }
        }
    }

    fn row_interactions(&self, ui: &Ui, resp: &Response, e: &Entry, actions: &mut Vec<Action>) {
        let m = ui.input(|i| i.modifiers);
        if resp.double_clicked() && !self.settings.single_click {
            actions.push(Action::OpenEntry(e.path.clone()));
        } else if resp.clicked() {
            actions.push(Action::Click { path: e.path.clone(), ctrl: m.command, shift: m.shift });
            if self.settings.single_click && !m.command && !m.shift {
                actions.push(Action::OpenEntry(e.path.clone()));
            }
        }
        if resp.secondary_clicked() {
            actions.push(Action::SecondaryClick(e.path.clone()));
        }
        if resp.middle_clicked() && e.is_dir {
            actions.push(Action::OpenInNewTab(e.path.clone()));
        }
        if resp.drag_started_by(egui::PointerButton::Primary) && self.rename.is_none() {
            actions.push(Action::BeginDrag(e.path.clone()));
        }
        self.item_menu(resp, e, actions);
    }

    fn is_cut(&self, p: &Path) -> bool {
        !self.cut_set.is_empty() && self.cut_set.contains(p)
    }

    /// Список: раскладка (строки/карточки/плитки/группы), виртуализация, рамка выделения, анимация входа.
    fn list_body(&mut self, ui: &mut Ui, body: Rect, actions: &mut Vec<Action>) {
        let pal = self.pal;
        let width = body.width() - 10.0;
        self.ensure_layout(width);

        let bg = ui.interact(body, Id::new(("list-bg", self.tab().id)), Sense::CLICK | Sense::DRAG);
        if bg.clicked() && !ui.input(|i| i.modifiers.command) {
            actions.push(Action::ClearSelection);
        }
        self.background_menu(&bg, actions);

        // Предел прокрутки список узнаёт кадром позже, а окно при запуске принимает свой размер не сразу:
        // пока человек ничего не нажал и не прокрутил, держим выделенное на виду.
        let mut again = false;
        if let Some((h, more)) = self.tab().revealed {
            let resized = (h - body.height()).abs() > 1.0;
            let touched = ui.input(|i| {
                i.events.iter().any(|e| {
                    matches!(
                        e,
                        egui::Event::PointerButton { .. }
                            | egui::Event::MouseWheel { .. }
                            | egui::Event::Key { .. }
                            | egui::Event::Touch { .. }
                    )
                })
            });
            if touched && !self.tab().ensure_visible {
                self.tab_mut().revealed = None;
            } else if more > 0 || resized {
                let t = self.tab_mut();
                t.revealed = Some((body.height(), if resized { 3 } else { more - 1 }));
                again = !t.ensure_visible;
                t.ensure_visible = true;
                ui.ctx().request_repaint();
            }
        }
        let mut scroll_to: Option<f32> = self.tab().scroll_req;
        {
            let t = self.tab();
            if t.ensure_visible
                && let Some(r) = t.cursor_index().and_then(|ci| (ci < t.layout.len()).then(|| t.layout.rect(ci)))
            {
                let head = if t.layout.table_header.is_some() { layout::TABLE_HEADER_H } else { 0.0 };
                // Снизу лежит плашка действий: выделенная строка не должна под неё прятаться.
                let under = if !t.selected.is_empty() && self.settings.look.shown("bar") { 74.0 } else { 16.0 };
                if r.top() < t.scroll_y + head + 8.0 {
                    scroll_to = Some((r.top() - head - 16.0).max(0.0));
                } else if r.bottom() > t.scroll_y + body.height() - under {
                    scroll_to = Some((r.bottom() - body.height() + under + 8.0).min(r.top() - head - 8.0));
                }
            }
        }
        {
            let t = self.tab_mut();
            t.scroll_req = None;
            if std::mem::take(&mut t.ensure_visible) && !again {
                t.revealed = Some((body.height(), 3));
            }
        }

        let mode = self.settings.view as u8;
        let mut area = ScrollArea::vertical().id_salt(("list", self.tab().id, mode)).auto_shrink(false);
        if let Some(y) = scroll_to {
            area = area.vertical_scroll_offset(y.max(0.0));
        }
        let drag_active = self.drag.is_some();
        let mut zones: Vec<(Rect, PathBuf)> = Vec::new();
        let shown_at = self.tab().shown_at;
        let mut animating = false;
        let out = area.show_viewport(ui, |ui, viewport| {
            let origin = ui.max_rect().min;
            let t = self.tab();
            ui.set_height(t.layout.height);
            let p = ui.painter().clone();
            // Заголовки групп.
            let headers = &t.layout.headers;
            let first_header = headers.partition_point(|(r, _, _)| r.bottom() < viewport.top());
            for (r, title, count) in &headers[first_header..] {
                if r.top() > viewport.bottom() {
                    break;
                }
                let r = r.translate(origin.to_vec2());
                let g = p.text(pos2(r.left(), r.center().y + 2.0), Align2::LEFT_CENTER, title, semibold(13.0), pal.text);
                let c = p.text(
                    pos2(g.right() + 10.0, r.center().y + 2.0),
                    Align2::LEFT_CENTER,
                    count.to_string(),
                    FontId::proportional(12.0),
                    pal.text_faint,
                );
                p.line_segment(
                    [pos2(c.right() + 12.0, r.center().y + 2.0), pos2(r.right(), r.center().y + 2.0)],
                    Stroke::new(1.0, pal.divider),
                );
            }
            let range = t.layout.visible(viewport.top(), viewport.bottom());
            let first = range.start;
            // Файл с открытой правкой имени рисуем последним: поле должно лежать поверх соседей и жить,
            // даже если его прокрутили за край.
            let edit = self.rename.as_ref().filter(|r| r.tab == t.id).and_then(|r| t.index_of(&r.path));
            for vi in range {
                let rect = t.layout.rect(vi).translate(origin.to_vec2());
                let style = t.layout.style(vi);
                // Вход в папку: элементы проявляются лесенкой и поднимаются на 10 px.
                if edit == Some(vi) {
                    continue;
                }
                let k = anim::progress(shown_at, ((vi - first).min(8) as f32) * 6.0, 110.0);
                if k < 1.0 {
                    animating = true;
                }
                self.draw_item(ui, vi, rect.translate(vec2(0.0, (1.0 - k) * 10.0)), style, k, drag_active, &mut zones, actions);
            }
            if let Some(vi) = edit {
                let rect = t.layout.rect(vi).translate(origin.to_vec2());
                self.draw_item(ui, vi, rect, t.layout.style(vi), 1.0, drag_active, &mut zones, actions);
            }
            // Шапка таблицы не уезжает вместе со строками: в длинной папке видно, где какой столбец.
            if let Some(y) = t.layout.table_header {
                let at = y.max(viewport.top());
                let r = Rect::from_min_size(origin + vec2(layout::PAD_X, at), vec2(width - layout::PAD_X * 2.0, layout::TABLE_HEADER_H));
                if at > y {
                    let back = Rect::from_min_max(pos2(origin.x, r.top() - 1.0), pos2(origin.x + body.width(), r.bottom()));
                    ui.painter().rect_filled(back, CornerRadius::ZERO, pal.content);
                }
                self.table_header(ui, r, actions);
            }
            origin
        });
        if animating {
            ui.ctx().request_repaint();
        }
        let origin = out.inner;
        self.drop_zones.extend(zones);
        {
            let t = self.tab_mut();
            t.scroll_y = out.state.clamped_offset().y;
            t.viewport_h = out.inner_rect.height();
        }

        self.scroll_bubble(ui, out.inner_rect, body);

        // Рамка выделения.
        let mut autoscroll: Option<f32> = None;
        if bg.drag_started_by(egui::PointerButton::Primary)
            && let Some(pos) = bg.interact_pointer_pos()
        {
            let additive = ui.input(|i| i.modifiers.command);
            let base = if additive { HashSet::clone(&self.tab().selected) } else { HashSet::new() };
            self.band = Some((pos - origin.to_vec2(), base));
        }
        if let Some((start, base)) = self.band.clone() {
            if (bg.dragged() || bg.drag_stopped())
                && let Some(pos) = ui.input(|i| i.pointer.latest_pos())
            {
                let cur = pos - origin.to_vec2();
                let band = Rect::from_two_pos(start, cur);
                let screen = band.translate(origin.to_vec2()).intersect(out.inner_rect);
                ui.painter().rect(screen, rad(3), pal.selection, Stroke::new(1.0, pal.selection_border), StrokeKind::Inside);
                let t = self.tab();
                let mut sel = base;
                for vi in t.layout.visible(band.top(), band.bottom()) {
                    if t.layout.rect(vi).intersects(band)
                        && let Some(e) = t.entry_at(vi)
                    {
                        sel.insert(e.path.clone());
                    }
                }
                actions.push(Action::SetSelection(sel.into_iter().collect()));
                let ir = out.inner_rect;
                if pos.y > ir.bottom() - 20.0 || pos.y < ir.top() + 20.0 {
                    autoscroll = Some(if pos.y > ir.bottom() - 20.0 { 14.0 } else { -14.0 });
                    ui.ctx().request_repaint();
                }
            }
            if bg.drag_stopped() || !ui.input(|i| i.pointer.primary_down()) {
                self.band = None;
            }
        }
        // Тянем файлы к краю списка — он подвигается, чтобы достать папки за экраном.
        if self.drag.as_ref().is_some_and(|d| d.start.elapsed() > Duration::from_millis(400))
            && let Some(pos) = ui.input(|i| i.pointer.latest_pos())
            && out.inner_rect.contains(pos)
        {
            let (up, down) = (pos.y - out.inner_rect.top(), out.inner_rect.bottom() - pos.y);
            let edge = 36.0;
            if up < edge || down < edge {
                let speed = (edge - up.min(down)) * 0.45;
                autoscroll = Some(if up < edge { -speed } else { speed });
            }
        }
        if let Some(dy) = autoscroll {
            let t = self.tab_mut();
            t.scroll_req = Some((t.scroll_y + dy).max(0.0));
        }
    }

    /// Подсказка у ползунка: пока его тянут, видно, до какой буквы, даты или размера дошли.
    fn scroll_bubble(&self, ui: &Ui, view: Rect, body: Rect) {
        let id = Id::new(("scroll-bubble", self.tab().id));
        let (down, press, pos) = ui.input(|i| (i.pointer.primary_down(), i.pointer.press_origin(), i.pointer.latest_pos()));
        let on_bar = press.is_some_and(|p| body.contains(p) && p.x >= view.right() - 2.0);
        let t = self.tab();
        if !down || !on_bar || self.drag.is_some() || t.layout.height <= view.height() + 1.0 {
            return;
        }
        let Some(pos) = pos else { return };
        let at = t.layout.visible(t.scroll_y, t.scroll_y + t.viewport_h);
        let Some(e) = t.entry_at(at.start) else { return };
        let text = scroll_mark(e, self.settings.sort.key);
        let pal = self.pal;
        let p = ui.ctx().layer_painter(egui::LayerId::new(Order::Tooltip, id));
        let g = p.layout_no_wrap(text, semibold(18.0), pal.text);
        let w = (g.size().x + 28.0).max(44.0);
        let y = pos.y.clamp(view.top() + 24.0, (view.bottom() - 24.0).max(view.top() + 24.0));
        let r = Rect::from_min_size(pos2(body.right() - 26.0 - w, y - 21.0), vec2(w, 42.0));
        p.rect(r, rad(11), pal.menu, Stroke::new(1.0, pal.border), StrokeKind::Inside);
        p.galley(r.center() - g.size() / 2.0, g, pal.text);
    }

    fn table_header(&self, ui: &mut Ui, r: Rect, actions: &mut Vec<Action>) {
        let pal = self.pal;
        let sort = self.settings.sort;
        let p = ui.painter().clone();
        let id = self.tab().id;
        let bg = ui.interact(r, Id::new(("th-bg", id)), reach::TAP);
        let bin = self.tab().is_bin();
        let title = |k: SortKey| match k {
            SortKey::Name => "Имя",
            SortKey::Modified if bin => "Удалён",
            SortKey::Modified => "Изменён",
            SortKey::Created => "Создан",
            SortKey::Kind => "Тип",
            SortKey::Size => "Размер",
        };
        let shown = self.columns(r);
        // Подпись «Имя» стоит ровно над именами: в плотных строках значок меньше.
        let slim = self.settings.look.density.row_h() < 38.0;
        let mut cols = vec![(SortKey::Name, r.left() + if slim { 40.0 } else { 52.0 }, false)];
        cols.extend(shown.iter().map(|&(k, x, w)| if k == SortKey::Size { (k, x + w - 14.0, true) } else { (k, x, false) }));
        for (key, x, right) in cols {
            let active = sort.key == key;
            let font = if active { semibold(12.0) } else { FontId::proportional(12.0) };
            let col = if active { pal.text } else { pal.text_faint };
            let align = if right { Align2::RIGHT_CENTER } else { Align2::LEFT_CENTER };
            let tr = p.text(pos2(x, r.center().y), align, title(key), font, col);
            let hit = tr.expand2(vec2(8.0, 6.0));
            let resp = ui.interact(hit, Id::new(("th", id, key as u8)), Sense::click());
            let how = if !active {
                ""
            } else if sort.ascending {
                ", по возрастанию"
            } else {
                ", по убыванию"
            };
            let resp = resp.say_on(Wt::Button, active, format!("Столбец {}{how}", title(key)));
            if resp.hovered() {
                ui.painter().rect_filled(hit, rad(5), pal.hover);
            }
            if active {
                let ax = if right { tr.left() - 10.0 } else { tr.right() + 10.0 };
                let g = if sort.ascending { glyph::ARROW_UP_SMALL } else { glyph::CHEVRON_DOWN };
                paint_glyph(&p, pos2(ax, r.center().y), g, 9.0, pal.text_dim);
            }
            if resp.clicked() {
                actions.push(Action::SetSort(sort.toggled(key)));
            }
            self.column_menu(&resp, actions);
        }
        // Левый край столбца тянется мышью.
        for (k, x, w) in shown {
            let g = Rect::from_center_size(pos2(x - 12.0, r.center().y), vec2(9.0, r.height()));
            let resp = ui.interact(g, Id::new(("th-grip", id, k as u8)), Sense::DRAG);
            if resp.hovered() || resp.dragged() {
                ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
                p.line_segment([g.center_top() + vec2(0.0, 6.0), g.center_bottom() - vec2(0.0, 6.0)], Stroke::new(2.0, pal.accent));
            }
            if resp.dragged() && resp.drag_delta().x != 0.0 {
                let mut c = self.settings.columns.clone();
                if let Some(c) = c.iter_mut().find(|c| c.0 == k) {
                    c.1 = (w - resp.drag_delta().x).clamp(70.0, 320.0);
                }
                actions.push(Action::SetColumns(c));
            }
        }
        self.column_menu(&bg, actions);
        p.line_segment([pos2(r.left(), r.bottom()), pos2(r.right(), r.bottom())], Stroke::new(1.0, pal.divider));
    }

    /// Правая кнопка на шапке таблицы: какие столбцы показывать.
    fn column_menu(&self, resp: &Response, actions: &mut Vec<Action>) {
        let pal = self.pal;
        let now = &self.settings.columns;
        with_context_menu(resp, &pal, |ui| {
            menu_note(ui, &pal, "Столбцы");
            for (k, l) in [
                (SortKey::Modified, "Дата изменения"),
                (SortKey::Created, "Дата создания"),
                (SortKey::Kind, "Тип"),
                (SortKey::Size, "Размер"),
            ] {
                let on = now.iter().any(|c| c.0 == k);
                if menu_check(ui, &pal, on, l, "") {
                    // Порядок столбцов постоянный, поэтому собираем список заново.
                    let order = [SortKey::Modified, SortKey::Created, SortKey::Kind, SortKey::Size];
                    let width = |k: SortKey| now.iter().find(|c| c.0 == k).map_or(crate::app::column_width(k), |c| c.1);
                    let shown = |x: SortKey| if x == k { !on } else { now.iter().any(|c| c.0 == x) };
                    actions.push(Action::SetColumns(order.into_iter().filter(|x| shown(*x)).map(|x| (x, width(x))).collect()));
                }
            }
            menu_sep(ui, &pal);
            if menu_item(ui, &pal, Some(glyph::REFRESH), "Обычная ширина", "", true) {
                actions.push(Action::SetColumns(now.iter().map(|c| (c.0, crate::app::column_width(c.0))).collect()));
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_item(
        &self,
        ui: &mut Ui,
        vi: usize,
        rect: Rect,
        style: Style,
        appear: f32,
        drag_active: bool,
        zones: &mut Vec<(Rect, PathBuf)>,
        actions: &mut Vec<Action>,
    ) {
        let pal = self.pal;
        let t = self.tab();
        let Some(e) = t.entry_at(vi) else { return };
        let id = Id::new(("item", t.id, &e.path));
        let resp = ui.interact(rect, id, Sense::CLICK | Sense::DRAG);
        let selected = t.selected.contains(&e.path);
        reach::say_row(&resp, egui::accesskit::Role::ListBoxOption, selected, &spoken(e), (vi, t.view.len()), None);
        let is_cursor = t.cursor.as_ref() == Some(&e.path);
        let mut p = ui.painter().clone();
        if appear < 1.0 {
            p.multiply_opacity(appear);
        }
        let drop_hover =
            drag_active && e.is_dir && ui.rect_contains_pointer(rect) && !self.drag.as_ref().is_some_and(|d| d.paths.contains(&e.path));
        let hovered = resp.hovered() && !drag_active;
        let minimal = pal.interface == Interface::Minimal;
        let pro = pal.interface == Interface::Pro;
        let fluent = pal.interface == Interface::Fluent;
        let corner = rad(match style {
            _ if minimal => 3,
            Style::Row | Style::Line if pro => 4,
            Style::Row => 9,
            Style::Line => 7,
            _ => 12,
        });
        let hk = anim::flag(ui.ctx(), id.with("hv"), hovered || drop_hover, 0.1);
        let sk = anim::flag(ui.ctx(), id.with("sel"), selected, 0.12);
        if pro && style == Style::Row && vi % 2 == 1 {
            p.rect_filled(rect, corner, pal.text.gamma_multiply(0.035));
        }
        if style == Style::Card && !minimal {
            p.rect(rect, corner, mix(pal.card, pal.hover_solid(), hk), Stroke::new(1.0, pal.card_border), StrokeKind::Inside);
        } else if minimal && style == Style::Card {
            p.line_segment([rect.left_bottom(), rect.right_bottom()], Stroke::new(1., pal.divider));
            if hk > 0. {
                p.rect_filled(rect, corner, pal.hover.gamma_multiply(hk));
            }
        }
        if sk > 0.0 {
            p.rect_filled(rect, corner, if hovered { pal.selection_hover } else { pal.selection }.gamma_multiply(sk));
            if !minimal {
                let edge = if pro { pal.accent } else { pal.selection_border };
                p.rect_stroke(rect, corner, Stroke::new(if fluent { 1.5 } else { 1. }, edge.gamma_multiply(sk)), StrokeKind::Inside);
            }
        } else if style != Style::Card && hk > 0.0 {
            p.rect_filled(rect, corner, pal.hover.gamma_multiply(hk));
        }
        if drop_hover {
            p.rect_stroke(rect, corner, Stroke::new(1.5, pal.accent), StrokeKind::Inside);
        } else if is_cursor && !selected && !self.drawing_other && reach::list_focused(ui.ctx()) {
            p.rect_stroke(rect, corner, Stroke::new(1.0, pal.border), StrokeKind::Inside);
        }
        if e.is_dir {
            // Строка, наполовину ушедшая под шапку, не должна ловить файлы сквозь неё.
            zones.push((rect.intersect(ui.clip_rect()), e.path.clone()));
        }
        let faded = self.is_cut(&e.path) || e.hidden;
        if faded {
            p.multiply_opacity(0.55);
        }
        let text_col = pal.text;
        let renaming = self.rename.as_ref().is_some_and(|r| r.path == e.path && r.tab == t.id);
        let mut name_cut = false;
        let virtual_view = !t.is_folder() && !t.in_archive;

        // Где рисовать значок OneDrive: у нижнего правого угла картинки файла.
        let mark: egui::Pos2;
        match style {
            Style::Row => {
                let cy = rect.center().y;
                // В компактном виде — одна строка текста и мелкий значок.
                let slim = rect.height() < 38.0;
                let ts = if slim {
                    22.0
                } else if minimal {
                    26.
                } else {
                    34.0
                };
                let tile = Rect::from_min_size(pos2(rect.left() + 10.0, cy - ts / 2.0), vec2(ts, ts));
                // Программы и ярлыки — с их настоящей иконкой (на Windows), остальное — цветная плитка.
                let real_icon = (crate::thumbs::source_for(e) == Some(crate::thumbs::Src::ShellIcon) && !faded)
                    .then(|| self.thumbs.borrow_mut().get(e, 64, crate::thumbs::Src::ShellIcon))
                    .flatten();
                match real_icon {
                    Some((tex, fade)) => {
                        let mut ip = p.clone();
                        ip.multiply_opacity(fade);
                        ip.image(tex.id(), tile.shrink(2.0), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                        if fade < 1.0 {
                            ui.ctx().request_repaint();
                        }
                    }
                    None if e.is_dir && (slim || self.folder_look_of(&e.path) != (None, None)) => {
                        self.folder_icon(&p, tile.shrink(ts * 0.06), &e.path)
                    }
                    None if slim || minimal => paint_entry_icon(&p, tile, e.kind, &e.ext, false),
                    None => paint_ext_tile(&p, tile, e, &pal),
                }
                mark = tile.right_bottom() - vec2(2.0, 3.0);
                if e.is_link {
                    paint_glyph(&p, pos2(tile.left() + 4.0, tile.bottom() - 4.0), glyph::LINK, 9.0, pal.accent);
                }
                let name_x = tile.right() + 12.0;
                // Шапка на 4 точки уже строки с каждой стороны.
                let cols = self.columns(rect.shrink2(vec2(4.0, 0.0)));
                let max_name = cols.first().map_or(rect.right() - 14.0, |c| c.1) - name_x - 24.0;
                if !renaming {
                    let (g, cut) = file_name_label(&p, &e.name, FontId::proportional(14.0), text_col, max_name);
                    name_cut = cut;
                    let nw = g.size().x;
                    let y = if slim { cy - g.size().y / 2.0 } else { cy - 17.0 };
                    p.galley(pos2(name_x, y), g, text_col);
                    let sub = if virtual_view {
                        e.from.as_deref().or(e.path.parent()).map(|x| x.display().to_string()).unwrap_or_default()
                    } else {
                        e.kind_label()
                    };
                    if !slim {
                        let g2 = elided(&p, &sub, FontId::proportional(12.0), pal.text_faint, max_name);
                        p.galley(pos2(name_x, cy + 2.0), g2, pal.text_faint);
                    } else if virtual_view && max_name - nw > 80.0 {
                        let g2 = elided(&p, &sub, FontId::proportional(12.0), pal.text_faint, max_name - nw - 16.0);
                        p.galley(pos2(name_x + nw + 14.0, cy - g2.size().y / 2.0), g2, pal.text_faint);
                    }
                }
                for (k, x, w) in cols {
                    let font = if pro && k == SortKey::Size { FontId::monospace(12.) } else { FontId::proportional(13.0) };
                    let text = match k {
                        SortKey::Size if e.is_dir => continue,
                        SortKey::Size => {
                            p.text(pos2(x + w - 14.0, cy), Align2::RIGHT_CENTER, format_size(e.size), font, pal.text_dim);
                            continue;
                        }
                        SortKey::Modified => e.modified.map(format_time),
                        SortKey::Created => e.created.map(format_time),
                        SortKey::Kind | SortKey::Name => Some(e.kind_label()),
                    };
                    let g = elided(&p, &text.unwrap_or_default(), font, pal.text_dim, w - 16.0);
                    p.galley(pos2(x, cy - g.size().y / 2.0), g, pal.text_dim);
                }
                if renaming {
                    let h = (rect.height() - 6.0).min(30.0);
                    let at = Rect::from_min_max(pos2(name_x, cy - h / 2.0), pos2(name_x + max_name, cy + h / 2.0));
                    self.rename_field(ui, at, e, 14.0, false, actions);
                }
            }
            Style::Card => {
                let ir = Rect::from_min_size(pos2(rect.left() + 12.0, rect.center().y - 18.0), vec2(36.0, 36.0));
                self.small_icon(ui, &p, ir, e, faded);
                mark = ir.right_bottom() - vec2(2.0, 3.0);
                let x = ir.right() + 12.0;
                let w = rect.right() - x - 24.0;
                if !renaming {
                    let g = elided(&p, &e.name, semibold(14.0), text_col, w);
                    p.galley(pos2(x, rect.center().y - 18.0), g, text_col);
                    let date = e.modified.map(format_time);
                    let sub = if e.is_dir {
                        date.unwrap_or_else(|| "Папка".into())
                    } else if matches!(self.settings.sort.key, SortKey::Modified) {
                        format!("{} · {}", date.unwrap_or_default(), format_size(e.size))
                    } else {
                        format!("{} · {}", e.kind_label(), format_size(e.size))
                    };
                    let g2 = elided(&p, &sub, FontId::proportional(12.0), pal.text_faint, w);
                    p.galley(pos2(x, rect.center().y + 2.0), g2, pal.text_faint);
                } else {
                    let at = Rect::from_center_size(pos2(x + w / 2.0, rect.center().y), vec2(w, 30.0));
                    self.rename_field(ui, at, e, 14.0, false, actions);
                }
            }
            Style::Line => {
                let ir = Rect::from_center_size(pos2(rect.left() + 18.0, rect.center().y), vec2(20.0, 20.0));
                self.small_icon(ui, &p, ir, e, faded);
                mark = ir.right_bottom() - vec2(1.0, 2.0);
                let x = ir.right() + 10.0;
                let w = rect.right() - x - 8.0;
                if renaming {
                    let at = Rect::from_min_max(pos2(x, rect.top() + 1.0), pos2(rect.right() - 4.0, rect.bottom() - 1.0));
                    self.rename_field(ui, at, e, 13.5, false, actions);
                } else {
                    let g = elided(&p, &e.name, FontId::proportional(13.5), text_col, w);
                    p.galley(pos2(x, rect.center().y - g.size().y / 2.0), g, text_col);
                }
            }
            Style::Photo => {
                mark = rect.right_top() + vec2(-14.0, 14.0);
                let need = rect.width() * ui.ctx().pixels_per_point();
                let size = if need > 320.0 { 640 } else { 320 };
                let src = crate::thumbs::source_for(e).filter(|s| *s != crate::thumbs::Src::ShellIcon && !faded);
                let pic = src.and_then(|s| self.thumbs.borrow_mut().get(e, size, s));
                if let Some((tex, fade)) = &pic {
                    // Картинка заполняет квадрат, лишнее обрезается поровну с двух сторон.
                    let s = tex.size_vec2();
                    let (kx, ky) = if s.x > s.y { (s.y / s.x, 1.0) } else { (1.0, s.x / s.y) };
                    let uv = Rect::from_center_size(pos2(0.5, 0.5), vec2(kx, ky));
                    let r = if selected { rect.shrink(4.0) } else { rect };
                    let tint = Color32::WHITE.gamma_multiply(*fade * appear.max(0.01));
                    p.add(egui::epaint::RectShape::filled(r, rad(9), tint).with_texture(tex.id(), uv));
                    if *fade < 1.0 {
                        ui.ctx().request_repaint();
                    }
                }
                // Имя у картинок — при наведении и выделении, у остальных — всегда.
                let named = pic.is_none() || hk > 0.0 || selected || renaming;
                if pic.is_none() {
                    p.rect(
                        rect,
                        corner,
                        pal.card.gamma_multiply(if sk > 0.0 { 0.0 } else { 1.0 }),
                        Stroke::new(1.0, pal.card_border),
                        StrokeKind::Inside,
                    );
                    let side = (rect.width() * 0.42).clamp(30.0, 96.0);
                    self.small_icon(ui, &p, Rect::from_center_size(rect.center() - vec2(0.0, 12.0), vec2(side, side)), e, faded);
                }
                let bar = Rect::from_min_max(pos2(rect.left(), rect.bottom() - 30.0), rect.max);
                if renaming {
                    self.rename_field(ui, bar.shrink2(vec2(8.0, 0.0)), e, 13.0, true, actions);
                } else if named {
                    let k = if pic.is_some() { hk.max(sk) } else { 0.0 };
                    if k > 0.0 {
                        let b = if selected { bar.translate(vec2(0.0, -4.0)).shrink2(vec2(4.0, 0.0)) } else { bar };
                        p.rect_filled(b, egui::CornerRadius { nw: 0, ne: 0, sw: 9, se: 9 }, Color32::from_black_alpha((165.0 * k) as u8));
                    }
                    let col = if pic.is_some() { Color32::WHITE.gamma_multiply(k) } else { text_col };
                    let g = elided(&p, &e.name, FontId::proportional(12.5), col, rect.width() - 20.0);
                    p.galley(
                        pos2(rect.center().x - g.size().x / 2.0, bar.center().y - g.size().y / 2.0 - if selected { 4.0 } else { 0.0 }),
                        g,
                        col,
                    );
                }
                if selected && pic.is_some() {
                    p.rect_stroke(rect, corner, Stroke::new(2.0, pal.accent), StrokeKind::Inside);
                }
            }
            Style::Tile => {
                let big = self.settings.look.tile.clamp(0.6, 3.0);
                let side = 76.0 * big;
                let icon_rect = Rect::from_center_size(pos2(rect.center().x, rect.top() + 10.0 + side / 2.0), vec2(side, side));
                // Крупным плиткам нужна миниатюра подробнее.
                let need = side * ui.ctx().pixels_per_point();
                let (ticon, tpic) = (
                    if need > 110.0 { 256 } else { 96 },
                    if need > 360.0 {
                        640
                    } else if need > 180.0 {
                        320
                    } else {
                        160
                    },
                );
                let mut drew = false;
                if let Some(src) = crate::thumbs::source_for(e)
                    && !faded
                    && let Some((tex, fade)) =
                        self.thumbs.borrow_mut().get(e, if src == crate::thumbs::Src::ShellIcon { ticon } else { tpic }, src)
                {
                    let icon = src == crate::thumbs::Src::ShellIcon;
                    let s = tex.size_vec2();
                    let max = if icon { 64.0 * big } else { side };
                    let k = (max / s.x.max(s.y)).min(if icon { 4.0 } else { 1.0 });
                    let r = Rect::from_center_size(icon_rect.center(), s * k);
                    if fade < 1.0 {
                        paint_entry_icon(&p, icon_rect.shrink(8.0), e.kind, &e.ext, true);
                        ui.ctx().request_repaint();
                    }
                    let mut ip = p.clone();
                    ip.multiply_opacity(fade);
                    if !icon {
                        ip.rect_filled(r.expand(1.0), rad(6), pal.border);
                    }
                    ip.image(tex.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                    drew = true;
                }
                mark = icon_rect.right_bottom() - vec2(9.0, 9.0) * big;
                if !drew && e.is_dir {
                    self.folder_icon(&p, icon_rect.shrink(4.0 * big), &e.path);
                } else if !drew {
                    paint_entry_icon(&p, icon_rect.shrink(4.0 * big), e.kind, &e.ext, true);
                }
                let name_rect =
                    Rect::from_min_max(pos2(rect.left() + 6.0, icon_rect.bottom() + 8.0), pos2(rect.right() - 6.0, rect.bottom() - 4.0));
                if renaming {
                    self.rename_field(ui, name_rect, e, 13.0, true, actions);
                } else {
                    let g = wrapped(&p, &e.name, FontId::proportional(13.0), text_col, name_rect.width(), 2, true);
                    p.galley(pos2(name_rect.center().x, name_rect.top()), g, text_col);
                }
            }
        }
        if sk > 0. && !renaming {
            let ink = pal.accent.gamma_multiply(sk);
            if fluent && matches!(style, Style::Tile | Style::Photo | Style::Card) && rect.width() > 48. {
                let c = rect.right_top() + vec2(-13., 13.);
                p.circle_filled(c, 9., ink);
                paint_glyph(&p, c, glyph::CHECK, 10., pal.on_accent.gamma_multiply(sk));
            } else if minimal || fluent || pro {
                let margin = if pro { 2. } else { 6. };
                let bar = Rect::from_min_size(
                    rect.min + vec2(1., margin),
                    vec2(if pro { 4. } else { 3. }, (rect.height() - 2. * margin).max(1.)),
                );
                p.rect_filled(bar, rad(2), ink);
            }
        }
        if let Some(k) = crate::cloud::kept(e) {
            cloud_mark(&p, mark, k, &pal);
        }
        if !renaming {
            let covered = self.dialog.is_some()
                || self.confirm_delete.is_some()
                || self.settings_open
                || self.journal.is_some()
                || self.picker.is_some()
                || self.tool.is_some()
                || self.cmdk.is_some();
            let resp = if covered || !self.settings.look.shown("tips") {
                resp
            } else if name_cut {
                resp.on_hover_text(&e.name)
            } else if !matches!(style, Style::Row) || !self.settings.preview || self.preview_auto_hidden {
                resp.on_hover_text(tooltip_for(e))
            } else {
                resp
            };
            self.row_interactions(ui, &resp, e, actions);
        }
    }

    /// Поле правки имени. `at` — где стоит само имя; `tile` — имя по центру и в несколько строк.
    fn rename_field(&self, ui: &mut Ui, at: Rect, e: &Entry, size: f32, tile: bool, actions: &mut Vec<Action>) {
        let pal = self.pal;
        let Some(r) = &self.rename else { return };
        let id = rename_id(r.serial);
        let te = id.with("te");
        let mut text: String = ui.data_mut(|d| d.get_temp::<String>(id).unwrap_or_else(|| r.text.clone()));
        let was = ui.memory(|m| m.has_focus(te));
        // Эти клавиши забираем раньше поля: Enter — готово, Tab — к следующему файлу, F2 — другая часть имени.
        let key = |ui: &Ui, m: egui::Modifiers, k: Key| was && ui.input_mut(|i| i.consume_key(m, k));
        let none = egui::Modifiers::NONE;
        // Esc сам снимает фокус ещё до нас, поэтому его проверяем без оглядки на фокус.
        let esc = ui.input_mut(|i| i.consume_key(none, Key::Escape));
        let enter = key(ui, none, Key::Enter);
        let back = key(ui, egui::Modifiers::SHIFT, Key::Tab);
        let tab = key(ui, none, Key::Tab);
        let f2 = key(ui, none, Key::F2);

        let font = FontId::proportional(size);
        let measure = |s: &str, w: f32| ui.painter().layout(s.to_string(), font.clone(), pal.text, w).size();
        let clip = ui.clip_rect();
        let rect = if tile {
            let w = (at.width() + 8.0).max(132.0);
            let h = (measure(&text, w - 16.0).y + 8.0).max(28.0);
            Rect::from_min_size(pos2(at.center().x - w / 2.0, at.top() - 4.0), vec2(w, h))
        } else {
            // Поле растёт вместе с именем, но не вылезает за список.
            let w = (measure(&text, f32::INFINITY).x + 40.0).clamp(180.0, (clip.right() - at.left() - 12.0).max(180.0));
            Rect::from_min_size(at.left_top() - vec2(8.0, 0.0), vec2(w, at.height()))
        };
        // У крайних плиток поле не должно обрезаться краем списка.
        let dx = (clip.left() + 6.0 - rect.left()).max(0.0) - (rect.right() - clip.right() + 14.0).max(0.0);
        let rect = rect.translate(vec2(if tile { dx } else { 0.0 }, 0.0));
        ui.painter().rect(
            rect,
            rad(6),
            pal.field,
            Stroke::new(1.5, if r.error.is_some() { pal.danger } else { pal.accent }),
            StrokeKind::Inside,
        );
        let edit = if tile { TextEdit::multiline(&mut text).desired_rows(1) } else { TextEdit::singleline(&mut text) };
        let edit = edit
            .id(te)
            .font(font.clone())
            .frame(Frame::NONE)
            .margin(Margin::ZERO)
            .lock_focus(true)
            .return_key(None)
            .horizontal_align(if tile { Align::Center } else { Align::Min })
            .vertical_align(Align::Center)
            .desired_width(f32::INFINITY);
        let resp = ui.put(rect.shrink2(vec2(8.0, if tile { 2.0 } else { 0.0 })), edit);
        // Запрещённые в Windows знаки просто не вводятся, с пояснением почему.
        let bad = |c: char| r#"<>:"/\|?*"#.contains(c) || (c as u32) < 32;
        let refused = text.chars().any(bad);
        if refused {
            text = text.chars().map(|c| if matches!(c, '\n' | '\r' | '\t') { ' ' } else { c }).filter(|c| !bad(*c)).collect();
            let t = ui.input(|i| i.time);
            ui.data_mut(|d| d.insert_temp(id.with("bad"), t));
        }
        let total = text.chars().count();
        let stem = if e.is_dir { total } else { stem_len(&text) };
        if r.focus || f2 {
            resp.request_focus();
            // F2 по кругу: имя без расширения, расширение, всё целиком.
            let step: u8 = if f2 { ui.data(|d| d.get_temp::<u8>(id.with("part"))).map_or(1, |s| (s + 1) % 3) } else { 0 };
            ui.data_mut(|d| d.insert_temp(id.with("part"), step));
            let (a, b) = match step {
                1 if stem < total => (stem + 1, total),
                2 | 1 => (0, total),
                _ => (0, stem),
            };
            let mut st = TextEdit::load_state(ui.ctx(), te).unwrap_or_default();
            st.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(a), CCursor::new(b))));
            TextEdit::store_state(ui.ctx(), te, st);
        }
        let now = ui.input(|i| i.time);
        let hint = ui.data(|d| d.get_temp::<f64>(id.with("bad"))).is_some_and(|t| now - t < 3.0);
        if let Some(err) = hint.then_some("В имени нельзя использовать  \\ / : * ? \" < > |").or(r.error.as_deref())
        {
            let lp = ui.ctx().layer_painter(egui::LayerId::new(Order::Tooltip, id.with("err")));
            let g = wrapped(&lp, err, FontId::proportional(12.0), pal.danger, 320.0, 3, false);
            let br = Rect::from_min_size(rect.left_bottom() + vec2(0.0, 4.0), g.size() + vec2(16.0, 10.0));
            lp.rect(br, rad(6), pal.menu, Stroke::new(1.0, pal.danger), StrokeKind::Inside);
            lp.galley(br.min + vec2(8.0, 5.0), g, pal.danger);
            ui.ctx().request_repaint_after(Duration::from_millis(500));
        }
        ui.data_mut(|d| d.insert_temp(id, text.clone()));
        if esc {
            actions.push(Action::CancelRename);
        } else if enter || tab || back {
            actions.push(Action::CommitRenameWith { text, next: tab as i32 - back as i32, keep: true });
        } else if resp.lost_focus() {
            actions.push(Action::CommitRenameWith { text, next: 0, keep: false });
        } else if resp.has_focus() {
            actions.push(Action::RenameFocused);
        }
    }

    /// Плашка действий, всплывающая снизу при выделении.
    fn selection_bar(&mut self, ui: &mut Ui, area: Rect, actions: &mut Vec<Action>) {
        if self.drawing_other {
            return;
        }
        let pal = self.pal;
        let t = self.tab();
        let off = self.drag.is_some() || t.selected.is_empty() || !self.settings.look.shown("bar");
        let (n, size) = if off { (0, 0) } else { t.selection_stats() };
        let ctx = ui.ctx().clone();
        let k = anim::flag(&ctx, Id::new("selbar"), n > 0 && self.rename.is_none() && self.quicklook.is_none(), 0.2);
        let mem_id = Id::new("selbar-last");
        if n > 0 {
            ctx.data_mut(|d| d.insert_temp(mem_id, (n, size)));
        }
        if k <= 0.01 {
            return;
        }
        let (n, size) = if n > 0 { (n, size) } else { ctx.data(|d| d.get_temp::<(usize, u64)>(mem_id)).unwrap_or((0, 0)) };
        let single_zip = n == 1 && t.selected_paths().first().is_some_and(|p| archive::is_archive(p));
        let t_bin = t.is_bin();
        let mut items: Vec<(char, &str, Action, bool)> =
            vec![(glyph::COPY, "Копировать", Action::CopySel, false), (glyph::CUT, "Вырезать", Action::CutSel, false)];
        items.push((glyph::RENAME, "Переименовать", Action::RenameSel, false));
        items.push((glyph::PACKAGE, "Сжать в ZIP", Action::CompressSel, false));
        if single_zip && let Some(p) = t.selected_paths().into_iter().next() {
            items.push((glyph::OPEN_WITH, "Извлечь", Action::ExtractDialog(p), false));
        }
        if t.in_archive {
            // Архив только для чтения.
            items.truncate(1);
        }
        if t_bin {
            items = vec![(glyph::RECENT, "Восстановить", Action::Restore(t.selected_paths()), false)];
        }
        if !t.in_archive {
            items.push((glyph::DELETE, if t_bin { "Удалить навсегда" } else { "Удалить" }, Action::DeleteSel { permanent: false }, true));
        }

        let font = FontId::proportional(13.0);
        let mut widths: Vec<f32> =
            items.iter().map(|(_, l, _, _)| ui.painter().layout_no_wrap(l.to_string(), font.clone(), pal.text).size().x + 40.0).collect();
        let size_txt = if size > 0 { format_size(size) } else { String::new() };
        let size_w =
            if size_txt.is_empty() { 0.0 } else { ui.painter().layout_no_wrap(size_txt.clone(), font.clone(), pal.text).size().x + 12.0 };
        let badge_w = (ui.painter().layout_no_wrap(n.to_string(), semibold(13.0), pal.text).size().x + 14.0).max(30.0);
        let (total, compact, with_size, overflow) = selection_width(area.width(), badge_w, size_w, &mut widths, pal.interface);
        if total > area.width() {
            return;
        }
        let height = pal.interface.files().selection;
        let ease = anim::ease_out(k);
        let center_x = area.center().x;
        ctx.data_mut(|d| d.insert_temp(Id::new("content-cx"), center_x));
        let y = area.bottom() - 14.0 - height + (1.0 - ease) * 28.0;
        let bar = Rect::from_min_size(pos2(center_x - total / 2.0, y), vec2(total, height));
        let layer = egui::LayerId::new(Order::Middle, Id::new("selbar-layer"));
        let mut p = ctx.layer_painter(layer);
        p.multiply_opacity(k);
        p.add(
            egui::epaint::RectShape::filled(
                bar.translate(vec2(0.0, 6.0)),
                rad(14),
                Color32::from_black_alpha(if pal.dark { 90 } else { 30 }),
            )
            .with_blur_width(18.0),
        );
        p.rect(bar, rad(14), pal.menu, Stroke::new(1.0, pal.border), StrokeKind::Inside);
        let badge = Rect::from_min_size(pos2(bar.left() + 8.0, bar.center().y - 15.0), vec2(badge_w, 30.0));
        p.rect_filled(badge, rad(8), pal.accent);
        p.text(badge.center(), Align2::CENTER_CENTER, n.to_string(), semibold(13.0), pal.on_accent);
        let mut x = badge.right() + 10.0;
        if with_size {
            p.text(pos2(x, bar.center().y), Align2::LEFT_CENTER, &size_txt, font.clone(), pal.text_dim);
            x += size_w;
        }
        let ui_layer = ui.new_child(UiBuilder::new().layer_id(layer).max_rect(bar));
        if overflow {
            let r = Rect::from_center_size(pos2(x + 18., bar.center().y), vec2(36., height - 6.));
            let more = ui_layer.interact(r, Id::new("selbar-more"), Sense::click()).say(Wt::Button, "Действия с выбранными элементами");
            p.rect_filled(r, rad(6), hover_fill(&ui_layer, more.id, more.hovered(), &pal));
            paint_glyph(&p, r.center(), glyph::MORE, 16., pal.text);
            dropdown(&ui_layer, &more, &pal, |ui| {
                for (g, label, action, danger) in items {
                    if danger {
                        menu_sep(ui, &pal);
                    }
                    if menu_item(ui, &pal, Some(g), label, "", true) {
                        actions.push(action);
                    }
                }
            });
            x += 36.;
        } else {
            for (i, (g, label, action, danger)) in items.into_iter().enumerate() {
                let r = Rect::from_min_size(pos2(x, bar.top() + 4.0), vec2(widths[i], height - 8.));
                let resp = ui_layer.interact(r, Id::new(("selbar-btn", i)), Sense::click()).say(Wt::Button, label);
                let col = if danger { pal.danger } else { pal.text };
                p.rect_filled(r, rad(9), hover_fill(&ui_layer, resp.id, resp.hovered(), &pal));
                paint_glyph(&p, pos2(r.left() + if compact { widths[i] / 2. } else { 17.0 }, r.center().y), g, 14.0, col);
                let resp = if compact {
                    resp.on_hover_text(label)
                } else {
                    p.text(pos2(r.left() + 32.0, r.center().y), Align2::LEFT_CENTER, label, font.clone(), col);
                    resp
                };
                if resp.clicked() && k > 0.9 {
                    actions.push(action);
                }
                x += widths[i];
            }
        }
        p.line_segment([pos2(x + 4.0, bar.top() + 12.0), pos2(x + 4.0, bar.bottom() - 12.0)], Stroke::new(1.0, pal.border));
        let cr = Rect::from_min_size(pos2(x + 8.0, bar.top() + 4.0), vec2(36.0, height - 8.));
        let cresp = ui_layer
            .interact(cr, Id::new("selbar-close"), Sense::click())
            .on_hover_text("Снять выделение (Esc)")
            .say(Wt::Button, "Снять выделение");
        p.rect_filled(cr, rad(9), hover_fill(&ui_layer, cresp.id, cresp.hovered(), &pal));
        paint_glyph(&p, cr.center(), glyph::CLOSE, 11.0, pal.text_dim);
        if cresp.clicked() {
            actions.push(Action::ClearSelection);
        }
        if k < 1.0 {
            ctx.request_repaint();
        }
    }

    // ---------------- Главная ----------------

    /// Имя, цвет и значок папки — те же, что у неё в боковой панели.
    fn folder_look(&self, path: &Path) -> (String, Color32, char) {
        let name = self.folder_title(path);
        if let Some(i) = self.quick.iter().position(|q| crate::app::same_path_text(&q.2, path)) {
            return (name, QUICK_COLORS[(i + 1).min(QUICK_COLORS.len() - 1)], self.quick[i].1);
        }
        if let Some(l) = self.label_for(path) {
            return (l.title(), label_color(l.color), glyph::TAG);
        }
        if self.drives.iter().any(|d| d.path == path) {
            return (name, Color32::from_rgb(0x47, 0x55, 0x69), glyph::DRIVE);
        }
        if self.settings.pinned.iter().any(|p| p == path) {
            return (name, Color32::from_rgb(0x4F, 0x46, 0xE5), glyph::PIN);
        }
        (name, Color32::from_rgb(0xD9, 0x77, 0x06), glyph::FOLDER)
    }

    /// Значок папки с учётом её личного вида.
    /// Небольшой значок: миниатюра или значок программы, если они есть, иначе рисованный.
    fn small_icon(&self, ui: &Ui, p: &Painter, r: Rect, e: &Entry, faded: bool) {
        if e.is_dir {
            return self.folder_icon(p, r, &e.path);
        }
        let src = crate::thumbs::source_for(e).filter(|_| !faded);
        if let Some((tex, fade)) = src.and_then(|s| {
            let px = if s == crate::thumbs::Src::ShellIcon { 64 } else { 96 };
            self.thumbs.borrow_mut().get(e, px, s)
        }) {
            let s = tex.size_vec2();
            let at = Rect::from_center_size(r.center(), s * (r.width() / s.x.max(s.y)).min(1.0));
            let mut ip = p.clone();
            ip.multiply_opacity(fade);
            ip.image(tex.id(), at, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            if fade < 1.0 {
                ui.ctx().request_repaint();
            }
        } else {
            paint_entry_icon(p, r, e.kind, &e.ext, r.width() > 44.0);
        }
    }

    /// Значок открытого места: вкладки, строки палитры, карточки. Им бывают не только папки.
    fn place_icon(&self, p: &Painter, r: Rect, path: &Path) {
        if path.as_os_str() == crate::search::BIN {
            return paint_glyph(p, r.center(), glyph::DELETE, r.height() * 0.8, self.pal.text_dim);
        }
        if archive::is_archive(path) {
            let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
            return paint_entry_icon(p, r, FileKind::Archive, &ext, false);
        }
        self.folder_icon(p, r, path)
    }

    fn folder_icon(&self, p: &Painter, r: Rect, path: &Path) {
        let (c, m) = self.folder_look_of(path);
        icons::paint_folder_as(p, r, false, c, m);
    }

    fn home_view(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        // Главная может быть открыта сразу в двух панелях.
        let tid = self.tab().id;
        let pal = self.pal;
        let now = history::now_secs();
        let user = dirs::home_dir().and_then(|h| h.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_default();
        let hour: u32 = chrono::Local::now().format("%H").to_string().parse().unwrap_or(12);
        let greet = match hour {
            5..=11 => "Доброе утро",
            12..=17 => "Добрый день",
            18..=22 => "Добрый вечер",
            _ => "Доброй ночи",
        };
        let date = chrono::Local::now().date_naive();
        let minimal = pal.interface == Interface::Minimal;
        let pro = pal.interface == Interface::Pro;
        let today = date.format("%d.%m.%Y").to_string();
        let opened_today = self
            .settings
            .recent_files
            .iter()
            .filter(|r| chrono::DateTime::from_timestamp(r.at, 0).is_some_and(|d| d.with_timezone(&chrono::Local).date_naive() == date))
            .count();
        let mut quick: Vec<(String, String, PathBuf, Color32, char)> = Vec::new();
        for r in self
            .settings
            .recent_folders
            .iter()
            .filter(|r| crate::platform::is_remote(&r.path) || self.probe(&r.path).is_some_and(|e| e.is_dir))
            .take(4)
        {
            let (name, c, g) = self.folder_look(&r.path);
            quick.push((name, history::ago(r.at, now), r.path.clone(), c, g));
        }
        for (name, g, p) in self.quick.iter().skip(1) {
            if quick.len() >= 4 {
                break;
            }
            if !quick.iter().any(|q| &q.2 == p) {
                let c = self.folder_look(p).1;
                quick.push(((*name).to_string(), p.display().to_string(), p.clone(), c, *g));
            }
        }
        let files: Vec<(Entry, String)> = self
            .settings
            .recent_files
            .iter()
            .filter_map(|r| self.probe(&r.path).map(|e| (e, history::ago(r.at, now))))
            .take(if pro {
                12
            } else if minimal {
                10
            } else {
                7
            })
            .collect();
        let drives = self.drives.clone();
        let activity: Vec<Activity> = self
            .settings
            .history
            .items
            .iter()
            .take(if pro { 6 } else { 3 })
            .map(|a| (a.text.clone(), history::ago(a.at, now), a.kind, a.undo.as_ref().map(|_| a.id)))
            .collect();

        let look = self.settings.look.clone();
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            Frame::NONE
                .inner_margin(if minimal {
                    Margin::same(12)
                } else if pro {
                    Margin::same(18)
                } else {
                    Margin { left: 32, right: 32, top: 26, bottom: 32 }
                })
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.strong("Центр освобождения места");
                        for d in drives
                            .iter()
                            .filter(|d| matches!(d.kind, crate::platform::DriveKind::Fixed | crate::platform::DriveKind::Removable))
                        {
                            if ui.button(format!("Анализ {}  ·  свободно {}", d.path.display(), format_size(d.free))).clicked()
                            {
                                actions.push(Action::Center(d.path.clone()));
                            }
                        }
                    });
                    ui.add_space(10.);
                    let full_w = ui.available_width();
                    let right_w = if full_w > 900.0 && (look.shown("disks") || look.shown("acts")) { 340.0 } else { 0.0 };
                    let left_w = full_w - right_w - if right_w > 0.0 { 24.0 } else { 0.0 };
                    ui.horizontal_top(|ui| {
                        ui.vertical(|ui| {
                            ui.set_width(left_w);
                            if look.shown("greet") {
                                ui.label(
                                    RichText::new(format!("{greet}, {user}"))
                                        .font(semibold(if minimal || pro { 21. } else { 30. }))
                                        .color(pal.text),
                                );
                                ui.label(
                                    RichText::new(if opened_today > 0 {
                                        format!("{today} · сегодня вы открыли {}", plural(opened_today, "файл", "файла", "файлов"))
                                    } else {
                                        format!("{today} · {} — быстрый переход к любой папке и команде", crate::keys::label("Ctrl+K"))
                                    })
                                    .color(pal.text_dim),
                                );
                                ui.add_space(22.0);
                            }
                            if look.shown("quick") {
                                let cols = (if left_w < 300. || (minimal && left_w < 620.) {
                                    1
                                } else if pro || minimal || left_w < 600.0 {
                                    2usize
                                } else {
                                    4
                                })
                                .min(quick.len().max(1));
                                let cw = (left_w - 10.0 * (cols as f32 - 1.0)) / cols as f32;
                                ui.spacing_mut().item_spacing.y = if minimal {
                                    2.
                                } else if pro {
                                    5.
                                } else {
                                    10.
                                };
                                for row in quick.iter().enumerate().collect::<Vec<_>>().chunks(cols) {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 10.0;
                                        for &(i, (name, meta, path, color, g)) in row {
                                            let (rect, _) = ui.allocate_exact_size(
                                                vec2(
                                                    cw,
                                                    if minimal {
                                                        34.
                                                    } else if pro {
                                                        58.
                                                    } else {
                                                        118.
                                                    },
                                                ),
                                                Sense::hover(),
                                            );
                                            let resp = ui
                                                .interact(rect, Id::new(("home-q", i, tid)), Sense::click())
                                                .say(Wt::Button, format!("{name}, {meta}"));
                                            if i == 0 {
                                                reach::zone(ui.ctx(), "files", ui.clip_rect(), resp.id);
                                            }
                                            let k = anim::flag(ui.ctx(), resp.id.with("hv"), resp.hovered(), 0.12);
                                            let p = ui.painter();
                                            // У обычной папки — её собственный значок на спокойном фоне, цветная плитка у особых мест.
                                            let plain = *g == glyph::FOLDER;
                                            let tint = if plain { pal.accent } else { *color };
                                            if minimal || pro {
                                                if pro || resp.hovered() || resp.has_focus() {
                                                    p.rect_filled(
                                                        rect,
                                                        rad(7),
                                                        if resp.hovered() || resp.has_focus() { pal.hover } else { pal.card },
                                                    );
                                                }
                                                if pro {
                                                    p.rect_filled(
                                                        Rect::from_min_size(rect.min + vec2(0., 8.), vec2(3., rect.height() - 16.)),
                                                        rad(2),
                                                        tint,
                                                    );
                                                }
                                                let tile = Rect::from_center_size(
                                                    pos2(rect.left() + 22., rect.center().y),
                                                    egui::Vec2::splat(if pro { 24. } else { 18. }),
                                                );
                                                if plain {
                                                    self.place_icon(p, tile, path);
                                                } else {
                                                    paint_glyph(p, tile.center(), *g, 16., tint);
                                                }
                                                let w = (cw - 54.).max(1.);
                                                let title = elided(p, name, semibold(14.), pal.text, w);
                                                let y = rect.center().y - title.size().y / 2. - if pro { 9. } else { 0. };
                                                p.galley(pos2(rect.left() + 44., y), title, pal.text);
                                                if pro {
                                                    let info = elided(p, meta, FontId::proportional(12.), pal.text_dim, w);
                                                    p.galley(pos2(rect.left() + 44., rect.center().y + 2.), info, pal.text_dim);
                                                }
                                            } else {
                                                let bg = mix(pal.content, tint, if pal.dark { 0.10 + 0.05 * k } else { 0.06 + 0.04 * k });
                                                p.rect(
                                                    rect.translate(vec2(0.0, -2.0 * k)),
                                                    rad(14),
                                                    bg,
                                                    Stroke::new(1.0, mix(pal.card_border, tint, 0.25)),
                                                    StrokeKind::Inside,
                                                );
                                                let rect = rect.translate(vec2(0.0, -2.0 * k));
                                                let tile = Rect::from_min_size(rect.min + vec2(14.0, 14.0), vec2(36.0, 36.0));
                                                if plain {
                                                    self.place_icon(p, tile.expand(2.0), path);
                                                } else {
                                                    p.rect_filled(tile, rad(10), *color);
                                                    paint_glyph(p, tile.center(), *g, 16.0, Color32::WHITE);
                                                }
                                                let g1 = elided(p, name, semibold(14.0), pal.text, cw - 28.0);
                                                p.galley(pos2(rect.left() + 14.0, rect.bottom() - 46.0), g1, pal.text);
                                                let g2 = elided(p, meta, FontId::proportional(12.0), pal.text_dim, cw - 28.0);
                                                p.galley(pos2(rect.left() + 14.0, rect.bottom() - 26.0), g2, pal.text_dim);
                                            }
                                            resp.clone().on_hover_text(path.display().to_string());
                                            self.drop_zones.push((rect, path.clone()));
                                            if resp.clicked() {
                                                actions.push(Action::Navigate(path.clone()));
                                            }
                                            if resp.middle_clicked() {
                                                actions.push(Action::OpenInNewTab(path.clone()));
                                            }
                                        }
                                    });
                                }
                                ui.add_space(14.0);
                            }
                            if look.shown("recent") {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("Недавние файлы").font(semibold(16.0)).color(pal.text));
                                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                                        let l = egui::Label::new(RichText::new("Вся история").size(13.0).color(pal.accent))
                                            .sense(Sense::click());
                                        if ui.add(l).on_hover_cursor(CursorIcon::PointingHand).clicked() {
                                            actions.push(Action::OpenJournal(crate::app::JournalTab::Files));
                                        }
                                    });
                                });
                                ui.add_space(8.0);
                                Frame::NONE
                                    .fill(pal.card)
                                    .stroke(Stroke::new(1.0, pal.card_border))
                                    .corner_radius(rad(14))
                                    .inner_margin(Margin::same(6))
                                    .show(ui, |ui| {
                                        ui.set_width(left_w - 12.0);
                                        if files.is_empty() {
                                            ui.add_space(14.0);
                                            ui.label(
                                                RichText::new("   Здесь появятся файлы, которые вы открываете через Стриж")
                                                    .color(pal.text_faint),
                                            );
                                            ui.add_space(14.0);
                                        }
                                        for (i, (e, when)) in files.iter().enumerate() {
                                            let (rect, _) = ui.allocate_exact_size(
                                                vec2(
                                                    ui.available_width(),
                                                    if minimal {
                                                        34.
                                                    } else if pro {
                                                        42.
                                                    } else {
                                                        50.
                                                    },
                                                ),
                                                Sense::hover(),
                                            );
                                            let resp =
                                                ui.interact(rect, Id::new(("home-f", i, tid)), Sense::click()).say(Wt::Button, spoken(e));
                                            let p = ui.painter();
                                            p.rect_filled(rect, rad(9), hover_fill(ui, resp.id, resp.hovered(), &pal));
                                            let cy = rect.center().y;
                                            let tile = Rect::from_center_size(
                                                pos2(rect.left() + if minimal { 18. } else { 27. }, cy),
                                                egui::Vec2::splat(if minimal { 24. } else { 34. }),
                                            );
                                            paint_ext_tile(p, tile, e, &pal);
                                            let x = tile.right() + 10.;
                                            let mut end = rect.right() - 10.;
                                            if rect.width() > 320. {
                                                let time = elided(p, when, FontId::proportional(12.), pal.text_dim, 112.);
                                                end -= time.size().x;
                                                p.galley(pos2(end, cy - time.size().y / 2.), time, pal.text_dim);
                                                end -= 14.;
                                            }
                                            if !minimal && rect.width() > 480. {
                                                let folder =
                                                    e.path.parent().and_then(|x| x.file_name()).unwrap_or_default().to_string_lossy();
                                                let fw = rect.width() * 0.22;
                                                end -= fw;
                                                paint_folder(p, Rect::from_center_size(pos2(end, cy), vec2(14., 14.)), false);
                                                let label = elided(p, &folder, FontId::proportional(13.), pal.text_dim, fw - 14.);
                                                p.galley(pos2(end + 12., cy - label.size().y / 2.), label, pal.text_dim);
                                                end -= 18.;
                                            }
                                            if !minimal {
                                                let size = elided(
                                                    p,
                                                    &format_size(e.size),
                                                    FontId::proportional(12.),
                                                    pal.text_faint,
                                                    (end - x).max(1.),
                                                );
                                                p.galley(pos2(x, cy + 1.), size, pal.text_faint);
                                            }
                                            let title = elided(p, &e.name, FontId::proportional(14.), pal.text, (end - x).max(1.));
                                            p.galley(pos2(x, cy - title.size().y / 2. - if minimal { 0. } else { 9. }), title, pal.text);
                                            resp.clone().on_hover_text(e.path.display().to_string());
                                            if resp.double_clicked() || resp.clicked() {
                                                actions.push(Action::OpenEntry(e.path.clone()));
                                            }
                                            let path = e.path.clone();
                                            with_context_menu(&resp, &pal, |ui| {
                                                if menu_item_ex(ui, &pal, Some(glyph::OPEN_WITH), "Открыть", "", true, true, None) {
                                                    actions.push(Action::OpenEntry(path.clone()));
                                                }
                                                if menu_item(ui, &pal, Some(glyph::DOCUMENT), "Перейти к расположению", "", true)
                                                {
                                                    actions.push(Action::ShowInFolder(path.clone()));
                                                }
                                            });
                                        }
                                    });
                            }
                        });
                        if right_w > 0.0 {
                            ui.add_space(24.0);
                            ui.vertical(|ui| {
                                ui.set_width(right_w);
                                self.home_side(ui, right_w, tid, &drives, &activity, actions);
                            });
                        }
                    });
                    // В узком окне диски и действия не пропадают, а встают под файлами.
                    if right_w == 0.0 {
                        ui.add_space(20.0);
                        self.home_side(ui, full_w, tid, &drives, &activity, actions);
                    }
                });
        });
    }

    /// Правая колонка Главной: диски и последние действия.
    fn home_side(&mut self, ui: &mut Ui, right_w: f32, tid: u64, drives: &[Drive], activity: &[Activity], actions: &mut Vec<Action>) {
        let pal = self.pal;
        let look = self.settings.look.clone();
        if look.shown("disks") {
            Frame::NONE
                .fill(pal.card)
                .stroke(Stroke::new(1.0, pal.card_border))
                .corner_radius(rad(14))
                .inner_margin(Margin::same(16))
                .show(ui, |ui| {
                    ui.set_width(right_w - 34.0);
                    ui.label(RichText::new("Хранилище").font(semibold(15.0)).color(pal.text));
                    ui.add_space(10.0);
                    for d in drives {
                        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 58.0), Sense::click());
                        let resp =
                            resp.say(Wt::Button, format!("{}, свободно {} из {}", d.title(), format_size(d.free), format_size(d.total)));
                        let p = ui.painter();
                        let low = d.used_fraction() > 0.9;
                        let pct = if d.total > 0 {
                            format!("{} %{}", (d.used_fraction() * 100.0).round(), if low { " · мало места" } else { "" })
                        } else {
                            String::new()
                        };
                        let g = elided(p, &d.title(), semibold(13.0), pal.text, rect.width() - 120.0);
                        p.galley(rect.min, g, pal.text);
                        p.text(
                            pos2(rect.right(), rect.top()),
                            Align2::RIGHT_TOP,
                            pct,
                            FontId::proportional(12.0),
                            if low { pal.danger } else { pal.text_dim },
                        );
                        let bar = Rect::from_min_size(pos2(rect.left(), rect.top() + 24.0), vec2(rect.width(), 8.0));
                        p.rect_filled(bar, rad(4), pal.divider);
                        let f = anim::value(ui.ctx(), Id::new(("home-disk", &d.path)), d.used_fraction(), 0.5);
                        p.rect_filled(
                            Rect::from_min_size(bar.min, vec2(bar.width() * f, 8.0)),
                            rad(4),
                            if low { pal.drive_bar_low } else { pal.drive_bar },
                        );
                        if d.total > 0 {
                            p.text(
                                pos2(rect.left(), rect.bottom() - 4.0),
                                Align2::LEFT_BOTTOM,
                                format!("{} свободно из {}", format_size(d.free), format_size(d.total)),
                                FontId::proportional(12.0),
                                pal.text_dim,
                            );
                        }
                        if resp.clicked() {
                            actions.push(Action::Navigate(d.path.clone()));
                        }
                        self.drop_zones.push((rect, d.path.clone()));
                    }
                });
            ui.add_space(16.0);
        }
        if look.shown("acts") {
            Frame::NONE
                .fill(pal.card)
                .stroke(Stroke::new(1.0, pal.card_border))
                .corner_radius(rad(14))
                .inner_margin(Margin::same(16))
                .show(ui, |ui| {
                    ui.set_width(right_w - 34.0);
                    ui.label(RichText::new("Последние действия").font(semibold(15.0)).color(pal.text));
                    ui.add_space(8.0);
                    if activity.is_empty() {
                        ui.label(
                            RichText::new(
                                "Пока ничего. Копирование, переименование и другие операции появятся здесь — и их можно будет отменить.",
                            )
                            .size(13.0)
                            .color(pal.text_faint),
                        );
                    }
                    for (i, (text, when, kind, undo)) in activity.iter().enumerate() {
                        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 46.0), Sense::hover());
                        let p = ui.painter();
                        let (g, c) = act_style(*kind);
                        let tile = Rect::from_min_size(pos2(rect.left(), rect.center().y - 14.0), vec2(28.0, 28.0));
                        p.rect_filled(tile, rad(8), mix(pal.card, c, 0.22));
                        paint_glyph(p, tile.center(), g, 13.0, c);
                        let tw = rect.width() - 44.0 - if undo.is_some() { 76.0 } else { 0.0 };
                        let g1 = elided(p, text, FontId::proportional(13.0), pal.text, tw);
                        p.galley(pos2(tile.right() + 12.0, rect.center().y - 16.0), g1, pal.text);
                        p.text(
                            pos2(tile.right() + 12.0, rect.center().y + 10.0),
                            Align2::LEFT_CENTER,
                            when,
                            FontId::proportional(12.0),
                            pal.text_faint,
                        );
                        if let Some(id) = undo {
                            let br = Rect::from_min_size(pos2(rect.right() - 76.0, rect.center().y - 13.0), vec2(76.0, 26.0));
                            let resp =
                                ui.interact(br, Id::new(("act-undo", i, tid)), Sense::click()).say(Wt::Button, "Отменить это действие");
                            ui.painter().rect_filled(br, rad(6), hover_fill(ui, resp.id, resp.hovered(), &pal));
                            ui.painter().text(br.center(), Align2::CENTER_CENTER, "Отменить", FontId::proportional(12.0), pal.accent);
                            if resp.clicked() {
                                actions.push(Action::UndoId(*id));
                            }
                        }
                    }
                });
        }
    }

    // ---------------- панель сведений ----------------

    fn preview_pane(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let pal = self.pal;
        let mode = pal.interface;
        let panel = mode.files();
        let minimal = mode == Interface::Minimal;
        let pro = mode == Interface::Pro;
        let fluent = mode == Interface::Fluent;
        let t = self.tab();
        let (n_sel, size_sel) = t.selection_stats();
        let sel: Vec<Entry> = if n_sel == 0 {
            Vec::new()
        } else {
            t.view
                .iter()
                .map(|&i| &t.entries[i])
                .filter(|e| t.selected.contains(&e.path))
                .take(n_sel.min(if pro {
                    6
                } else if minimal {
                    1
                } else {
                    2
                }))
                .cloned()
                .collect()
        };
        let preview_id = Id::new(("preview-body", t.id, sel.first().map_or(&t.path, |e| &e.path), n_sel > 1));
        let in_archive = t.in_archive;
        let folder_entry = if sel.is_empty() && t.is_folder() {
            let p = t.path.clone();
            // К диску в каждом кадре не обращаемся, а сетевую папку спрашиваем в фоне: без сети ответа ждать долго.
            self.probe(&p)
        } else {
            None
        };
        ScrollArea::vertical().id_salt(preview_id).auto_shrink(false).show(ui, |ui| {
            let w = ui.available_width();
            if n_sel > 1 {
                if !minimal && !pro {
                    let (r, _) = ui.allocate_exact_size(vec2(w, 150.0), Sense::hover());
                    let p = ui.painter();
                    for (k, e) in sel.iter().rev().enumerate() {
                        let off = vec2(k as f32 * 18.0 - 9.0, -(k as f32) * 10.0 + 5.0);
                        paint_entry_icon(p, Rect::from_center_size(r.center() + off, vec2(100.0, 100.0)), e.kind, &e.ext, true);
                    }
                    ui.add_space(8.0);
                }
                ui.label(RichText::new(format!("Выбрано {}", plural(n_sel, "элемент", "элемента", "элементов"))).font(semibold(
                    if minimal {
                        14.
                    } else if fluent {
                        18.
                    } else {
                        16.
                    },
                )));
                if size_sel > 0 {
                    ui.label(RichText::new(format!("Размер файлов: {}", format_size(size_sel))).color(pal.text_dim));
                }
                if pro {
                    ui.add_space(6.);
                    for entry in &sel {
                        let (r, resp) = ui.allocate_exact_size(vec2(w, 28.), Sense::hover());
                        let label = elided(ui.painter(), &entry.name, FontId::proportional(13.), pal.text, (w - 86.).max(1.));
                        ui.painter().galley(pos2(r.left(), r.center().y - label.size().y / 2.), label, pal.text);
                        let value = if entry.is_dir { "Папка".to_owned() } else { format_size(entry.size) };
                        ui.painter().text(r.right_center(), Align2::RIGHT_CENTER, value, FontId::monospace(11.), pal.text_dim);
                        resp.on_hover_text(entry.path.display().to_string());
                    }
                    if n_sel > sel.len() {
                        ui.label(RichText::new(format!("Ещё {}", n_sel - sel.len())).color(pal.text_dim));
                    }
                }
                ui.add_space(if minimal { 6. } else { 12. });
                if !self.settings.labels.is_empty() {
                    ui.label(RichText::new("Копировать в метку").size(12.0).color(pal.text_faint));
                    ui.add_space(4.0);
                }
                ui.horizontal_wrapped(|ui| {
                    for l in &self.settings.labels {
                        if tag_chip(ui, &pal, &l.title(), label_color(l.color), false).on_hover_text(l.path.display().to_string()).clicked()
                        {
                            actions.push(Action::TransferTo {
                                paths: self.tab().selected_paths(),
                                target: l.path.clone(),
                                mode: DropMode::Copy,
                            });
                        }
                    }
                });
                return;
            }
            let Some(e) = sel.first().cloned().or(folder_entry) else {
                ui.label(RichText::new("Выберите файл, чтобы увидеть сведения").color(pal.text_faint));
                return;
            };
            let pv = self.preview_for(&e).clone();
            let text_preview = matches!(pv, Preview::Text(..) | Preview::Markdown(..));
            if !text_preview {
                // Лист PDF высокий: в обычной рамке текст не разобрать.
                let ph = if e.is_dir {
                    if minimal {
                        48.
                    } else if fluent {
                        96.
                    } else {
                        78.
                    }
                } else if crate::thumbs::is_paged(&e) && !matches!(e.kind, FileKind::Presentation) {
                    300.0
                } else {
                    panel.picture
                };
                let icon_size = (ph - 20.0_f32).min(110.0);
                let (r, _) = ui.allocate_exact_size(vec2(w, ph), Sense::hover());
                if fluent {
                    ui.painter().rect_filled(r, rad(14), pal.card);
                }
                let mut drawn = false;
                if let Some(src) = crate::thumbs::source_for(&e) {
                    let icon = src == crate::thumbs::Src::ShellIcon;
                    if let Some((tex, fade)) = self.thumbs.borrow_mut().get(&e, if icon { 256 } else { 640 }, src) {
                        let s = tex.size_vec2();
                        let k = if icon { (icon_size / s.x.max(s.y)).min(2.0) } else { (w / s.x).min(ph / s.y).min(1.0) };
                        let rr = Rect::from_center_size(r.center(), s * k);
                        if icon {
                            ui.painter().rect_filled(r, rad(12), pal.card);
                        }
                        let mut p = ui.painter().clone();
                        p.multiply_opacity(fade);
                        p.image(tex.id(), rr, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                        if fade < 1.0 {
                            ui.ctx().request_repaint();
                        }
                        drawn = true;
                    }
                }
                if !drawn {
                    ui.painter().rect_filled(r, rad(12), pal.card);
                    paint_entry_icon(ui.painter(), Rect::from_center_size(r.center(), vec2(icon_size, icon_size)), e.kind, &e.ext, true);
                }
                if let Preview::Image { w: iw, h: ih } = pv {
                    let badge = format!("{iw} × {ih}");
                    let gl = ui.painter().layout_no_wrap(badge.clone(), semibold(11.0), Color32::WHITE);
                    // Держим метку внутри самой картинки, а не рамки превью.
                    let k = (r.width() / iw.max(1) as f32).min(r.height() / ih.max(1) as f32).min(1.0);
                    let shown = Rect::from_center_size(r.center(), vec2(iw as f32 * k, ih as f32 * k));
                    let origin = if shown.width() > 120.0 && shown.height() > 50.0 { shown.min } else { r.min };
                    let br = Rect::from_min_size(origin + vec2(8.0, 8.0), gl.size() + vec2(12.0, 6.0));
                    ui.painter().rect_filled(br, rad(5), Color32::from_black_alpha(140));
                    ui.painter().galley(br.min + vec2(6.0, 3.0), gl, Color32::WHITE);
                }
                ui.add_space(if minimal { 6. } else { 12. });
            }
            ui.add(
                egui::Label::new(RichText::new(if e.is_dir { self.folder_title(&e.path) } else { e.name.clone() }).font(semibold(
                    if minimal {
                        14.
                    } else if fluent {
                        18.
                    } else {
                        16.
                    },
                )))
                .wrap(),
            );
            ui.add_space(6.0);
            let in_label = e.path.parent().and_then(|pp| self.label_for(pp)).cloned();
            let is_label = self.label_for(&e.path).cloned();
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                let (bg, fg) = pal.kind_tile(e.kind);
                chip(ui, &e.kind_label(), bg, fg);
                if let Some(l) = is_label.as_ref().or(in_label.as_ref()) {
                    tag_chip(ui, &pal, &l.title(), label_color(l.color), true);
                }
                let is_current = self.tab().path == e.path;
                if !self.settings.labels.is_empty() && !is_current && e.from.is_none() && !in_archive {
                    let add = tag_chip(ui, &pal, "+ в метку", pal.text_faint, false);
                    let path = e.path.clone();
                    dropdown(ui, &add, &pal, |ui| {
                        for l in &self.settings.labels {
                            if menu_item_ex(ui, &pal, None, &l.title(), "", true, false, Some(label_color(l.color))) {
                                actions.push(Action::TransferTo {
                                    paths: vec![path.clone()],
                                    target: l.path.clone(),
                                    mode: DropMode::Copy,
                                });
                            }
                        }
                    });
                }
            });
            if let Preview::Markdown(_, doc, _) = &pv {
                ui.add_space(if minimal { 6. } else { 12. });
                Frame::NONE
                    .fill(pal.content)
                    .stroke(Stroke::new(1.0, pal.divider))
                    .corner_radius(rad(10))
                    .inner_margin(Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ScrollArea::vertical()
                            .id_salt(("md-prev", &e.path))
                            .max_height(if pro {
                                500.
                            } else if minimal {
                                280.
                            } else {
                                420.
                            })
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                self.markdown(ui, &e.path, doc, md::Look::SIDE, actions);
                            });
                    });
            }
            if let Preview::Text(s, _) = &pv {
                ui.add_space(if minimal { 6. } else { 12. });
                // В узкой панели хватает начала; целиком — в быстром просмотре.
                let s = &s[..s.floor_char_boundary(24 << 10)];
                Frame::NONE
                    .fill(pal.content)
                    .stroke(Stroke::new(1.0, pal.divider))
                    .corner_radius(rad(10))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ScrollArea::both()
                            .id_salt(("text-prev", &e.path))
                            .max_height(if pro {
                                500.
                            } else if minimal {
                                260.
                            } else {
                                380.
                            })
                            .show(ui, |ui| {
                                ui.add(egui::Label::new(RichText::new(s).monospace().size(13.0).color(pal.text)).extend());
                            });
                    });
            }
            ui.add_space(if minimal { 6. } else { 12. });
            Frame::NONE
                .fill(if minimal { Color32::TRANSPARENT } else { pal.card })
                .stroke(if minimal { Stroke::NONE } else { Stroke::new(1.0, pal.card_border) })
                .corner_radius(rad(12))
                .inner_margin(Margin::symmetric(
                    if minimal {
                        4
                    } else if pro {
                        8
                    } else {
                        14
                    },
                    4,
                ))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let mut rows: Vec<(String, String)> = Vec::new();
                    if !e.is_dir {
                        rows.push(("Размер".into(), fs_model::exact_size(e.size)));
                    }
                    if let Some(k) = crate::cloud::kept(&e) {
                        rows.push(("OneDrive".into(), k.text().into()));
                    }
                    if let Preview::Image { w, h } = pv {
                        rows.push(("Разрешение".into(), format!("{w} × {h}")));
                    }
                    if let Preview::Folder { count, truncated } = pv
                        && !in_archive
                    {
                        rows.push((
                            "Содержит".into(),
                            if truncated {
                                format!("более {}", plural(count, "элемента", "элементов", "элементов"))
                            } else {
                                plural(count, "элемент", "элемента", "элементов")
                            },
                        ));
                    }
                    if let Some(m) = e.modified {
                        rows.push((if e.from.is_some() { "Удалён" } else { "Изменён" }.into(), format_time(m)));
                    }
                    if let Some(c) = e.created {
                        rows.push(("Создан".into(), format_time(c)));
                    }
                    // Для открытой папки — её собственный путь, для выбранного — путь папки, где он лежит.
                    let place = match (&e.from, sel.is_empty()) {
                        (Some(old), _) => Some(("Где был", old.clone())),
                        (None, true) => Some(("Путь", e.path.clone())),
                        (None, false) => e.path.parent().map(|d| ("Лежит в папке", d.to_path_buf())),
                    };
                    let n = rows.len() + usize::from(place.is_some());
                    for (i, (k, v)) in rows.into_iter().enumerate() {
                        let (rect, value_resp) = ui.allocate_exact_size(vec2(ui.available_width(), panel.property), Sense::hover());
                        let p = ui.painter();
                        p.text(pos2(rect.left(), rect.center().y), Align2::LEFT_CENTER, k, FontId::proportional(13.0), pal.text_dim);
                        let g = elided(p, &v, FontId::proportional(13.0), pal.text, (rect.width() - 100.0).max(1.));
                        value_resp.on_hover_text(v);
                        p.galley(pos2(rect.right() - g.size().x, rect.center().y - g.size().y / 2.0), g, pal.text);
                        if i + 1 < n {
                            p.line_segment(
                                [pos2(rect.left(), rect.bottom()), pos2(rect.right(), rect.bottom())],
                                Stroke::new(1.0, pal.card_border),
                            );
                        }
                    }
                    if let Some((title, dir)) = place {
                        path_row(ui, &pal, title, &dir.display().to_string(), actions);
                    }
                    if e.is_dir && !in_archive {
                        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::hover());
                        let p = ui.painter();
                        p.line_segment([pos2(rect.left(), rect.top()), pos2(rect.right(), rect.top())], Stroke::new(1.0, pal.card_border));
                        p.text(
                            pos2(rect.left(), rect.center().y),
                            Align2::LEFT_CENTER,
                            "Размер папки",
                            FontId::proportional(13.0),
                            pal.text_dim,
                        );
                        match self.folder_sizes.get(&e.path) {
                            Some(Some((files, bytes))) => {
                                p.text(
                                    pos2(rect.right(), rect.center().y),
                                    Align2::RIGHT_CENTER,
                                    format!("{} · {}", format_size(*bytes), plural(*files as usize, "файл", "файла", "файлов")),
                                    FontId::proportional(13.0),
                                    pal.text,
                                );
                            }
                            Some(None) => {
                                egui::Spinner::new()
                                    .size(14.0)
                                    .color(pal.accent)
                                    .paint_at(ui, Rect::from_center_size(pos2(rect.right() - 8.0, rect.center().y), vec2(14.0, 14.0)));
                                ui.ctx().request_repaint_after(Duration::from_millis(80));
                            }
                            None => {
                                let br = Rect::from_min_size(pos2(rect.right() - 86.0, rect.center().y - 12.0), vec2(86.0, 24.0));
                                let resp = ui.interact(br, Id::new("calc-size"), Sense::click()).say(Wt::Button, "Посчитать размер папки");
                                ui.painter().rect_filled(br, rad(6), hover_fill(ui, resp.id, resp.hovered(), &pal));
                                ui.painter().text(br.center(), Align2::CENTER_CENTER, "Посчитать", FontId::proportional(13.0), pal.accent);
                                if resp.clicked() {
                                    actions.push(Action::FolderSize(e.path.clone()));
                                }
                            }
                        }
                    }
                });
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                // Для уже открытой папки «Открыть» бессмысленно — оставляем только «Свойства».
                let is_current = self.tab().path == e.path;
                let bw = if is_current || in_archive { ui.available_width() } else { (ui.available_width() - 8.0) / 2.0 };
                if !is_current
                    && ui
                        .add(
                            egui::Button::new(
                                RichText::new(if e.from.is_some() { "Восстановить" } else { "Открыть" }).color(pal.on_accent).strong(),
                            )
                            .fill(pal.accent)
                            .corner_radius(rad(9))
                            .min_size(vec2(bw, 36.0)),
                        )
                        .clicked()
                {
                    actions.push(if e.from.is_some() { Action::Restore(vec![e.path.clone()]) } else { Action::OpenEntry(e.path.clone()) });
                }
                // У файла внутри архива своих свойств нет.
                if !in_archive
                    && ui
                        .add(
                            egui::Button::new("Свойства")
                                .fill(pal.card)
                                .stroke(Stroke::new(1.0, pal.border))
                                .corner_radius(rad(9))
                                .min_size(vec2(bw, 36.0)),
                        )
                        .clicked()
                {
                    actions.push(Action::Properties(e.path.clone()));
                }
            });
            if !e.is_dir && e.from.is_none() && !in_archive {
                ui.add_space(6.0);
                if ui
                    .add(egui::Button::new(RichText::new("Открыть с помощью…").color(pal.text_dim)).frame(false).min_size(vec2(w, 30.0)))
                    .clicked()
                {
                    actions.push(Action::OpenWith(e.path.clone()));
                }
            }
        });
    }

    // ---------------- строка состояния ----------------

    fn status_bar(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let pal = self.pal;
        let r = ui.max_rect();
        ui.painter().line_segment([pos2(r.left() - 16.0, r.top()), pos2(r.right() + 10.0, r.top())], Stroke::new(1.0, pal.divider));
        ui.horizontal_centered(|ui| {
            let small = |s: String| RichText::new(s).size(12.0).color(pal.text_faint);
            let mode = pal.interface;
            let t = self.tab();
            let (n, bytes) = if mode == Interface::Personal || t.is_home() { (0, 0) } else { t.selection_stats() };
            let jobs = self.jobs.len();
            let mut info = if mode == Interface::Minimal && t.is_home() {
                format!("{} · Команды", crate::keys::label("Ctrl+K"))
            } else if t.is_home() || mode == Interface::Personal {
                format!("{} — команды и переход по папкам · {} — отменить", crate::keys::label("Ctrl+K"), crate::keys::label("Ctrl+Z"))
            } else {
                let details = if n == 0 && mode != Interface::Minimal { t.folder_stats(self.settings.show_hidden) } else { String::new() };
                status_summary(mode, t.view.len(), n, bytes, &details)
            };
            if mode == Interface::Pro && !t.is_home() {
                if let Some(pair) = self.split {
                    let side = if pair[0] == t.id { "Слева" } else { "Справа" };
                    info = format!("{side} · {info}");
                }
                info.push_str(&format!(
                    " · {}",
                    crate::app::PRESETS[crate::app::preset_of(self.settings.view, self.settings.look.tile)].name
                ));
            }
            if jobs > 0 {
                ui.add(egui::Spinner::new().size(12.).color(pal.accent));
                info = format!("Операций: {jobs} · {info}");
            }
            let has_slider = matches!(self.settings.view, ViewMode::Tiles | ViewMode::Gallery);
            let zoom = !self.settings.zoom_auto && (self.applied_zoom - 1.).abs() > 0.001;
            let reserved = 308. + if has_slider { 100. } else { 0. } + if zoom { 72. } else { 0. };
            let width = (ui.available_width() - reserved).max(1.);
            let color = if n > 0 && mode != Interface::Personal { pal.accent } else { pal.text_dim };
            ui.allocate_ui_with_layout(vec2(width, 22.), egui::Layout::left_to_right(Align::Center), |ui| {
                ui.add(egui::Label::new(RichText::new(&info).size(12.).color(color)).truncate()).on_hover_text(info);
            });
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let v = self.settings.view;
                let now = crate::app::preset_of(v, self.settings.look.tile);
                for (i, mode) in
                    [(7, ViewMode::Gallery), (6, ViewMode::Cards), (1, ViewMode::Tiles), (4, ViewMode::List), (5, ViewMode::Details)]
                {
                    let (r, resp) = ui.allocate_exact_size(vec2(28.0, 22.0), Sense::click());
                    let k = anim::flag(ui.ctx(), resp.id.with("on"), v == mode, 0.15);
                    ui.painter().rect_filled(
                        r,
                        rad(5),
                        if k > 0.01 { pal.selection.gamma_multiply(k) } else { hover_fill(ui, resp.id, resp.hovered(), &pal) },
                    );
                    paint_view(ui.painter(), r.center(), i, mix(pal.text_dim, pal.accent, k));
                    let tip = if mode == ViewMode::Tiles { "Значки" } else { crate::app::PRESETS[i].name };
                    // Размер значков здесь не сбрасываем: для него рядом есть ползунок.
                    if resp.on_hover_text(tip).say_on(Wt::ListBoxOption, v == mode, format!("Вид: {tip}")).clicked()
                        && crate::app::PRESETS[now].mode != mode
                    {
                        actions.push(Action::SetView(mode));
                    }
                }
                if matches!(v, ViewMode::Tiles | ViewMode::Gallery) {
                    let mut k = self.settings.look.tile;
                    if slider(ui, &pal, "tile-size", &mut k, 0.6..=3.0, 92.0).on_hover_text("Размер значков").changed() {
                        actions.push(Action::SetLook(Box::new(crate::look::Look { tile: k, ..self.settings.look.clone() })));
                    }
                }
                let (r, resp) = ui.allocate_exact_size(vec2(28.0, 22.0), Sense::click());
                let on = self.split.is_some();
                ui.painter().rect_filled(r, rad(5), if on { pal.selection } else { hover_fill(ui, resp.id, resp.hovered(), &pal) });
                let c = if on { pal.accent } else { pal.text_dim };
                let b = Rect::from_center_size(r.center(), vec2(14.0, 11.0));
                ui.painter().rect_stroke(b, rad(2), Stroke::new(1.2, c), StrokeKind::Inside);
                ui.painter().line_segment([b.center_top(), b.center_bottom()], Stroke::new(1.2, c));
                if resp.on_hover_text(keyed("Две панели (F8)")).say_on(Wt::CheckBox, on, "Две панели").clicked() {
                    actions.push(Action::ToggleSplit);
                }
                let (r, resp) = ui.allocate_exact_size(vec2(28.0, 22.0), Sense::click());
                let on = self.settings.preview;
                let theme = self.settings.theme;
                ui.painter().rect_filled(r, rad(5), if on { pal.selection } else { hover_fill(ui, resp.id, resp.hovered(), &pal) });
                paint_glyph(ui.painter(), r.center(), glyph::PREVIEW, 12.0, if on { pal.accent } else { pal.text_dim });
                let tip = if self.preview_auto_hidden {
                    "Панель сведений (Alt+P) — скрыта, окно слишком узкое. Расширьте окно"
                } else {
                    "Панель сведений (Alt+P)"
                };
                if resp.on_hover_text(keyed(tip)).say_on(Wt::CheckBox, on, "Панель сведений").clicked() {
                    actions.push(Action::TogglePreview);
                }
                let (r, resp) = ui.allocate_exact_size(vec2(28.0, 22.0), Sense::click());
                ui.painter().rect_filled(r, rad(5), hover_fill(ui, resp.id, resp.hovered(), &pal));
                // Одно нажатие — всегда видимая смена; «как в системе» выбирают в настройках.
                let sys = if theme == ThemeChoice::System { " (как в Windows)" } else { "" };
                let (g, tip, next) = if pal.dark {
                    (glyph::MOON, format!("Тема: тёмная{sys} — нажмите для светлой"), ThemeChoice::Light)
                } else {
                    (glyph::SUN, format!("Тема: светлая{sys} — нажмите для тёмной"), ThemeChoice::Dark)
                };
                paint_glyph(ui.painter(), r.center(), g, 12.0, pal.text_dim);
                if resp.on_hover_text(&tip).say(Wt::Button, tip).clicked() {
                    actions.push(Action::SetTheme(next));
                }
                let (r, resp) = ui.allocate_exact_size(vec2(28.0, 22.0), Sense::click());
                ui.painter().rect_filled(r, rad(5), hover_fill(ui, resp.id, resp.hovered(), &pal));
                paint_glyph(ui.painter(), r.center(), glyph::SETTINGS, 12.0, pal.text_dim);
                if resp.on_hover_text("Настройки (Ctrl+,)").say(Wt::Button, "Настройки").clicked() {
                    actions.push(Action::OpenSettings);
                }
                let z = self.applied_zoom;
                if !self.settings.zoom_auto && (z - 1.0).abs() > 0.001 {
                    ui.add_space(6.0);
                    let resp = ui
                        .add(egui::Label::new(small(format!("{} %", (z * 100.0).round()))).sense(Sense::click()))
                        .on_hover_text("Масштаб интерфейса: Ctrl+колесо мыши или Ctrl +/−. Нажмите, чтобы вернуть «Авто»");
                    if resp.clicked() {
                        actions.push(Action::SetZoomAuto);
                    }
                }
            });
        });
    }

    // ---------------- всплывающие элементы ----------------

    fn overlays(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let pal = self.pal;
        let screen = ctx.content_rect();
        // Клавиши верхнего окна забираем раньше, чем их увидят окна под ним.
        let pick_keys = self.picker_keys(ctx);

        if !self.jobs.is_empty() {
            let (width, pad, thickness) = match pal.interface {
                Interface::Fluent => (376_f32, 16, 8.),
                Interface::Minimal => (304., 9, 3.),
                Interface::Pro => (410., 12, 5.),
                _ => (340., 14, 4.),
            };
            ctx.request_repaint_after(Duration::from_millis(100));
            Area::new(Id::new("jobs")).order(Order::Foreground).anchor(Align2::RIGHT_BOTTOM, vec2(-16.0, -42.0)).show(ctx, |ui| {
                Frame::popup(&ctx.global_style()).fill(pal.menu).corner_radius(rad(12)).inner_margin(Margin::same(pad)).show(ui, |ui| {
                    ui.set_width(width.min((screen.width() - 70.).max(180.)));
                    ScrollArea::vertical()
                        .id_salt("running-jobs")
                        .auto_shrink([false, true])
                        .max_height((screen.height() - 140.).max(100.))
                        .show(ui, |ui| {
                            for (index, j) in self.jobs.iter().enumerate() {
                                if index > 0 {
                                    ui.separator();
                                }
                                ui.push_id(j.id, |ui| draw_job(ui, &pal, j, thickness, actions));
                            }
                        });
                });
            });
        }

        let now = Instant::now();
        self.toasts.retain(|t| t.until > now);
        if !self.toasts.is_empty() {
            // Плавность нужна только на появлении и исчезновении, в остальное время не рисуем зря.
            let moving =
                self.toasts.iter().any(|t| t.created.elapsed() < Duration::from_millis(250) || t.until <= now + Duration::from_millis(300));
            let next = self.toasts.iter().map(|t| t.until.saturating_duration_since(now)).min().unwrap_or_default();
            ctx.request_repaint_after(if moving { Duration::from_millis(8) } else { next.saturating_sub(Duration::from_millis(280)) });
            let toasts: Vec<(String, bool, Instant, Instant, Option<u64>)> =
                self.toasts.iter().map(|t| (t.text.clone(), t.is_error, t.created, t.until, t.undo_id)).collect();
            // Не перекрываем плашку действий с выделенными файлами.
            let bar_up =
                self.settings.look.shown("bar") && !self.tab().is_home() && !self.tab().selected.is_empty() && self.rename.is_none();
            let (toast_pad, step, font_size) = match pal.interface {
                Interface::Fluent => (Margin::symmetric(16, 11), 58., 14.),
                Interface::Minimal => (Margin::symmetric(9, 5), 42., 12.),
                Interface::Pro => (Margin::symmetric(12, 8), 50., 13.),
                _ => (Margin::symmetric(14, 9), 52., 13.),
            };
            let mut base = -46.0 - (pal.interface.files().selection + 20.) * anim::flag(ctx, Id::new("toast-lift"), bar_up, 0.18);
            // По центру списка, на одной оси с плашкой действий.
            let cx = ctx.data(|d| d.get_temp::<f32>(Id::new("content-cx"))).filter(|_| bar_up).unwrap_or(screen.center().x);
            // Полку с её кнопками тоже не закрываем.
            let shelf = self.drop_zones.iter().find(|z| z.1.as_os_str() == crate::app::SHELF).map(|z| z.0.right());
            let half = (0..toasts.len())
                .filter_map(|i| ctx.memory(|m| m.area_rect(Id::new(("toast", toasts[i].2)))))
                .fold(150.0f32, |a, r| a.max(r.width() / 2.0));
            let cx = shelf.map_or(cx, |r| cx.max(r + half + 12.0).min((screen.right() - half - 12.0).max(cx)));
            let mut center = cx;
            let mut available = screen.width();
            if !self.jobs.is_empty()
                && let Some(jobs) = ctx.memory(|m| m.area_rect(Id::new("jobs")))
            {
                let left = jobs.left() - screen.left() - 12.;
                if left >= 280. {
                    available = left;
                    center = screen.left() + left / 2.;
                } else if jobs.top() - screen.top() > step * toasts.len() as f32 + 18. {
                    base = base.min(jobs.top() - screen.bottom() - 8.);
                }
            }
            let dx = anim::value(ctx, Id::new("toast-x"), center - screen.center().x, 0.18);
            for (i, (text, is_error, created, until, undo)) in toasts.iter().enumerate() {
                let k_in = anim::progress(*created, 0.0, 180.0);
                let left = until.saturating_duration_since(now).as_secs_f32();
                let k_out = if anim::reduced() { 1.0 } else { (left / 0.25).clamp(0.0, 1.0) };
                let k = k_in * k_out;
                let offset = (toasts.len() - 1 - i) as f32 * step;
                Area::new(Id::new(("toast", *created)))
                    .order(Order::Foreground)
                    .anchor(Align2::CENTER_BOTTOM, vec2(dx, base - offset + (1.0 - k) * 16.0))
                    .interactable(true)
                    .show(ctx, |ui| {
                        ui.set_opacity(k);
                        let notice = Frame::popup(&ctx.global_style())
                            .fill(pal.menu)
                            .corner_radius(rad(10))
                            .stroke(Stroke::new(
                                1.,
                                if *is_error {
                                    pal.danger
                                } else if pal.interface == Interface::Pro {
                                    pal.success
                                } else {
                                    pal.border
                                },
                            ))
                            .inner_margin(toast_pad)
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    let (g, c) = if *is_error { (glyph::WARNING, pal.danger) } else { (glyph::CHECK, pal.success) };
                                    if pal.interface == Interface::Fluent {
                                        let (r, _) = ui.allocate_exact_size(vec2(24., 24.), Sense::hover());
                                        ui.painter().circle_filled(r.center(), 12., mix(pal.menu, c, 0.18));
                                        paint_glyph(ui.painter(), r.center(), g, 13., c);
                                    } else {
                                        ui.label(icons::icon(g, 14.0).color(c));
                                    }
                                    let max_text = (available - if undo.is_some() { 180. } else { 90. }).clamp(64., 540.);
                                    let font = FontId::proportional(font_size);
                                    let shown = elided(ui.painter(), text, font, pal.text, max_text);
                                    let l = ui.add(egui::Label::new(shown)).on_hover_text(text);
                                    // Диктор прочтёт сообщение сам, как только оно появится.
                                    ctx.accesskit_node_builder(l.id, |n| {
                                        n.set_label(text.clone());
                                        n.set_live(egui::accesskit::Live::Polite);
                                    });
                                    if let Some(id) = undo {
                                        ui.add_space(8.0);
                                        if ui
                                            .add(egui::Button::new(RichText::new("Отменить").size(13.0).color(pal.accent)).frame(false))
                                            .clicked()
                                        {
                                            actions.push(Action::UndoId(*id));
                                        }
                                    }
                                });
                            })
                            .response;
                        if ui.rect_contains_pointer(notice.rect)
                            && let Some(t) = self.toasts.iter_mut().find(|t| t.created == *created)
                        {
                            t.until = t.until.max(now + Duration::from_secs(2));
                        }
                        if undo.is_some() && pal.interface == Interface::Pro && !anim::reduced() {
                            let duration = until.saturating_duration_since(*created).as_secs_f32().max(0.1);
                            let w = (notice.rect.width() - 16.).max(0.) * (left / duration).clamp(0., 1.);
                            ui.painter().rect_filled(
                                Rect::from_min_size(notice.rect.left_bottom() + vec2(8., -3.), vec2(w, 2.)),
                                rad(1),
                                pal.accent,
                            );
                            ctx.request_repaint_after(Duration::from_millis(80));
                        }
                    });
            }
        }

        if let Some(crate::app::Confirm { paths, no_bin, in_bin }) = &self.confirm_delete {
            let n = paths.len();
            let what = if n == 1 {
                format!("«{}»", paths[0].file_name().map(|s| s.to_string_lossy()).unwrap_or_default())
            } else {
                plural(n, "элемент", "элемента", "элементов")
            };
            let modal = egui::Modal::new(Id::new("confirm-delete"))
                .frame(Frame::popup(&ctx.global_style()).fill(pal.menu).corner_radius(rad(12)).inner_margin(Margin::same(
                    match pal.interface {
                        Interface::Minimal => 14,
                        Interface::Pro => 18,
                        _ => 24,
                    },
                )))
                .show(ctx, |ui| {
                    let all = *in_bin == Some(true);
                    let title = if all { "Очистить корзину?" } else { "Удалить навсегда?" };
                    reach::dialog_root(ui, &format!("{title} {what}"), |ui| {
                        ui.set_width(420.0_f32.min((screen.width() - 80.).max(180.)));
                        ui.label(RichText::new(title).color(pal.danger).font(semibold(if pal.interface == Interface::Minimal {
                            17.
                        } else {
                            20.
                        })));
                        ui.add_space(8.0);
                        let verb = if n == 1 { "будет удалён" } else { "будут удалены" };
                        let why = if *no_bin { "На этом диске нет корзины. " } else { "" };
                        let text = if all {
                            "Всё, что в ней лежит, будет удалено без возможности восстановления.".to_string()
                        } else {
                            format!("{why}{what} {verb} без возможности восстановления.")
                        };
                        ui.label(RichText::new(text).color(pal.text_dim));
                        ui.add_space(20.0);
                        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new("Отмена")
                                        .fill(pal.card)
                                        .stroke(Stroke::new(1.0, pal.border))
                                        .corner_radius(rad(8))
                                        .min_size(vec2(110.0, 34.0)),
                                )
                                .clicked()
                            {
                                actions.push(Action::CancelConfirm);
                            }
                            let del = ui.add(
                                egui::Button::new(RichText::new("Удалить").color(Color32::WHITE))
                                    .fill(Color32::from_rgb(0xC4, 0x2B, 0x1C))
                                    .corner_radius(rad(8))
                                    .min_size(vec2(110.0, 34.0)),
                            );
                            if del.clicked() || enter_free(ui) {
                                actions.push(Action::ConfirmPermanentDelete);
                            }
                        });
                    });
                });
            if modal.should_close() {
                actions.push(Action::CancelConfirm);
            }
        }

        if self.about_open {
            self.about_open = false;
            actions.push(Action::OpenSettings);
        }
        if self.settings_open {
            self.settings_window(ctx, actions);
        }
        self.quick_look(ctx, actions);
        self.journal_window(ctx, actions);
        self.tool_window(ctx, actions);
        self.dialogs(ctx, actions);
        self.folder_picker(ctx, pick_keys, actions);

        let hovering_files = crate::drop_in::hovering() || ctx.input(|i| !i.raw.hovered_files.is_empty());
        if hovering_files && self.tab().is_folder() {
            let p = ctx.layer_painter(egui::LayerId::new(Order::Foreground, Id::new("drop-hint")));
            let r = screen.shrink(10.0);
            p.rect(r, rad(12), pal.selection, Stroke::new(2.0, pal.accent), StrokeKind::Inside);
            p.text(
                r.center(),
                Align2::CENTER_CENTER,
                format!("Отпустите — файлы попадут в «{}» или в папку под курсором", self.tab_title(self.tab())),
                semibold(18.0),
                pal.text,
            );
        }
    }

    /// Рамка вокруг кнопки, выбранной клавишей Tab в открытом окне.
    fn focus_ring(&self, ctx: &egui::Context) {
        if reach::list_focused(ctx) || reach::at_root(ctx) {
            return;
        }
        let Some(r) = ctx.memory(|m| m.focused()).and_then(|id| ctx.read_response(id)) else { return };
        // У полей ввода рамка своя.
        let inner = [Id::new("tree-list")];
        if TextEdit::load_state(ctx, r.id).is_some()
            || inner.contains(&r.id)
            || ctx.data(|d| d.get_temp::<bool>(r.id.with("menu-stop")).is_some())
        {
            return;
        }
        // Часть кнопки могла уйти за край прокрутки.
        let at = r.rect.intersect(r.interact_rect);
        if !at.is_positive() {
            return;
        }
        let p = ctx.layer_painter(egui::LayerId::new(Order::Tooltip, Id::new("focus-ring")));
        p.rect_stroke(at.expand(2.0), rad(10), Stroke::new(2.0, self.pal.text), StrokeKind::Inside);
    }

    /// Когда ничего не выбрано, фокус держит список файлов: диктор называет файл под курсором.
    fn settle_focus(&self, ctx: &egui::Context) {
        let over = self.dialog.is_some()
            || self.confirm_delete.is_some()
            || self.picker.is_some()
            || self.settings_open
            || self.cmdk.is_some()
            || self.journal.is_some()
            || self.tool.is_some()
            || self.quicklook.is_some()
            || Popup::is_any_open(ctx);
        // Щелчок мышью отпускает кнопку, выбранную по Tab: дальше клавиши снова у списка.
        if ctx.input(|i| i.pointer.any_pressed()) && reach::busy(ctx) && !ctx.text_edit_focused() {
            ctx.memory_mut(|m| m.focused().map(|f| m.surrender_focus(f)));
        }
        let list = ctx.data(|d| d.get_temp::<Option<Id>>(Id::new(("reach", "list")))).flatten();
        // Сменилась панель или вкладка: фокус переходит с прежнего списка на нынешний.
        let stale = ctx.memory(|m| m.focused()).filter(|_| reach::list_focused(ctx));
        if let Some(id) = list.filter(|_| !over) {
            ctx.memory_mut(|m| {
                if m.focused().is_none_or(|f| f != id && stale == Some(f)) {
                    m.request_focus(id);
                }
                m.set_focus_lock_filter(id, reach::HOLD);
            });
        }
    }

    /// Командная палитра Ctrl+K.
    fn palette_overlay(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let Some(st) = &self.cmdk else { return };
        let pal = self.pal;
        let k = anim::progress(st.opened, 0.0, 140.0);
        if k < 1.0 {
            ctx.request_repaint();
        }
        let query = st.query.clone();
        let hits = self.palette_hits(&query);
        let mut sel = st.sel.min(hits.len().saturating_sub(1));
        let screen = ctx.content_rect();

        // Затемнение и закрытие по клику мимо.
        // Затемнение перехватывает мышь: элементы под палитрой не реагируют, клик мимо закрывает её.
        let block = Area::new(Id::new("cmdk-block")).order(Order::Middle).fixed_pos(screen.min).show(ctx, |ui| {
            let (r, resp) = ui.allocate_exact_size(screen.size(), reach::TAP);
            ui.painter().rect_filled(r, CornerRadius::ZERO, Color32::from_black_alpha((110.0 * k) as u8));
            resp
        });
        let block_clicked = block.inner.clicked();
        let (up, down, enter, esc, ctrl) = ctx.input_mut(|i| {
            let up = i.consume_key(egui::Modifiers::NONE, Key::ArrowUp);
            let down = i.consume_key(egui::Modifiers::NONE, Key::ArrowDown);
            let enter = i.key_pressed(Key::Enter);
            let esc = i.consume_key(egui::Modifiers::NONE, Key::Escape);
            (up, down, enter, esc, i.modifiers.command)
        });
        if up {
            sel = sel.saturating_sub(1);
        }
        if down && !hits.is_empty() {
            sel = (sel + 1).min(hits.len() - 1);
        }
        if esc {
            actions.push(Action::ClosePalette);
            return;
        }
        let w = 640.0f32.min(screen.width() - 40.0);
        let pos = pos2(screen.center().x - w / 2.0, screen.top() + 110.0 - (1.0 - k) * 8.0);
        let mut new_query = query.clone();
        let mut clicked: Option<usize> = None;
        let mut outside = false;
        let area = Area::new(Id::new("cmdk")).order(Order::Foreground).fixed_pos(pos).show(ctx, |ui| {
            ui.set_opacity(k);
            Frame::popup(&ctx.global_style())
                .fill(pal.menu)
                .corner_radius(rad(16))
                .inner_margin(Margin::same(0))
                .stroke(Stroke::new(1.0, pal.border))
                .show(ui, |ui| {
                    ui.set_width(w);
                    ui.allocate_ui_with_layout(vec2(w, 56.0), egui::Layout::left_to_right(Align::Center), |ui| {
                        ui.add_space(16.0);
                        ui.label(icons::icon(glyph::SEARCH, 18.0).color(pal.accent));
                        let id = Id::new("cmdk-input");
                        let resp = ui.add_sized(
                            vec2(w - 110.0, 40.0),
                            TextEdit::singleline(&mut new_query)
                                .id(id)
                                .frame(Frame::NONE)
                                .vertical_align(Align::Center)
                                .font(FontId::proportional(17.0))
                                .hint_text("Команда, папка или файл…"),
                        );
                        reach::name_field(&resp, "Команда, папка или файл");
                        if self.cmdk.as_ref().is_some_and(|s| s.focus) {
                            resp.request_focus();
                        }
                        let kr = ui.allocate_exact_size(vec2(36.0, 20.0), Sense::hover()).0;
                        ui.painter().rect_stroke(kr, rad(5), Stroke::new(1.0, pal.border), StrokeKind::Inside);
                        ui.painter().text(kr.center(), Align2::CENTER_CENTER, "Esc", FontId::proportional(11.0), pal.text_faint);
                    });
                    ui.add_space(-6.0);
                    let (lr, _) = ui.allocate_exact_size(vec2(w, 1.0), Sense::hover());
                    ui.painter().rect_filled(lr, CornerRadius::ZERO, pal.divider);
                    ScrollArea::vertical().max_height((screen.height() - 260.0).clamp(120.0, 400.0)).show(ui, |ui| {
                        ui.add_space(6.0);
                        if hits.is_empty() {
                            ui.add_space(12.0);
                            ui.label(RichText::new("     Ничего не найдено").color(pal.text_faint));
                            ui.add_space(12.0);
                        }
                        let mut last_group = "";
                        for (i, h) in hits.iter().enumerate() {
                            let group = match h.target {
                                Target::Command(_) => "Действия",
                                Target::Folder(_) => "Папки",
                                Target::File(_) => "Файлы",
                            };
                            if group != last_group {
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    ui.add_space(18.0);
                                    ui.label(RichText::new(group.to_uppercase()).size(11.0).color(pal.text_faint).strong());
                                });
                                last_group = group;
                            }
                            let (rect, resp) = ui.allocate_exact_size(vec2(w - 16.0, 42.0), reach::TAP);
                            let resp = resp.say_on(Wt::ListBoxOption, i == sel, h.label.clone());
                            // Пока человек ходит стрелками, диктор читает выбранную строку, а не поле.
                            if i == sel && sel > 0 {
                                ctx.accesskit_node_builder(Id::new("cmdk-input"), |n| n.set_active_descendant(resp.id.accesskit_id()));
                            }
                            let rect = rect.translate(vec2(8.0, 0.0));
                            let active = i == sel;
                            let p = ui.painter();
                            if active {
                                p.rect_filled(rect, rad(9), pal.selection);
                                if up || down {
                                    ui.scroll_to_rect(rect, None);
                                }
                            } else if resp.hovered() {
                                p.rect_filled(rect, rad(9), pal.hover);
                            }
                            let tile = Rect::from_min_size(pos2(rect.left() + 10.0, rect.center().y - 15.0), vec2(30.0, 30.0));
                            p.rect_filled(tile, rad(8), if active { pal.selection_hover } else { pal.hover });
                            match &h.target {
                                Target::Folder(fp) => self.place_icon(p, tile.shrink(6.0), fp),
                                Target::File(fp) => {
                                    let ext = fp.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
                                    paint_entry_icon(p, tile.shrink(5.0), FileKind::from_ext(&ext), &ext, false)
                                }
                                Target::Command(_) => paint_glyph(
                                    p,
                                    tile.center(),
                                    glyph::CHEVRON_RIGHT,
                                    12.0,
                                    if active { pal.accent } else { pal.text_dim },
                                ),
                            }
                            let x = tile.right() + 12.0;
                            let lg = elided(p, &h.label, FontId::proportional(14.0), pal.text, w * 0.5);
                            let lw = lg.size().x;
                            p.galley(pos2(x, rect.center().y - lg.size().y / 2.0), lg, pal.text);
                            if !h.hint.is_empty() {
                                let is_key = matches!(h.target, Target::Command(_));
                                if is_key {
                                    p.text(
                                        pos2(rect.right() - 12.0, rect.center().y),
                                        Align2::RIGHT_CENTER,
                                        &h.hint,
                                        FontId::proportional(12.0),
                                        pal.text_faint,
                                    );
                                } else {
                                    let hg = elided(
                                        p,
                                        &h.hint,
                                        FontId::proportional(12.0),
                                        pal.text_faint,
                                        rect.right() - (x + lw + 14.0) - 10.0,
                                    );
                                    p.galley(pos2(x + lw + 12.0, rect.center().y - hg.size().y / 2.0), hg, pal.text_faint);
                                }
                            }
                            if resp.clicked() {
                                clicked = Some(i);
                            }
                            if resp.hovered() && ui.input(|i| i.pointer.delta().length() > 0.0) {
                                sel = i;
                            }
                        }
                        ui.add_space(6.0);
                    });
                    let (lr, _) = ui.allocate_exact_size(vec2(w, 1.0), Sense::hover());
                    ui.painter().rect_filled(lr, CornerRadius::ZERO, pal.divider);
                    ui.horizontal(|ui| {
                        ui.add_space(16.0);
                        ui.label(
                            RichText::new("↑ ↓ — выбор    Enter — выполнить    Ctrl+Enter — в новой вкладке")
                                .size(12.0)
                                .color(pal.text_faint),
                        );
                        ui.add_space(10.0);
                    });
                    ui.add_space(4.0);
                });
        });
        let _ = &area;
        if block_clicked {
            outside = true;
        }
        if let Some(s) = &mut self.cmdk {
            if s.query != new_query {
                s.sel = 0;
                sel = 0;
            }
            s.query = new_query;
            s.sel = sel;
            s.focus = false;
        }
        let pick = clicked.or(if enter { Some(sel) } else { None });
        if let Some(i) = pick {
            if let Some(h) = hits.get(i) {
                actions.push(Action::PaletteRun { target: h.target.clone(), new_tab: ctrl });
            }
        } else if outside {
            actions.push(Action::ClosePalette);
        }
    }

    fn handle_drag_and_drop(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let pal = self.pal;
        let hovering = crate::drop_in::hovering();
        let taken = crate::drop_in::take();
        let (dropped, mode) = taken.unwrap_or_else(|| {
            // Запасной путь: файлы принесла сама библиотека окон, клавиш и разрешений мы не знаем — только копия.
            let v =
                ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
            (v, DropMode::Copy)
        });
        let under = |at: Option<egui::Pos2>| {
            at.and_then(|p| self.drop_zones.iter().rev().find(|(r, _)| r.contains(p)).map(|(_, d)| d.clone()))
                .or_else(|| self.tab().is_folder().then(|| self.tab().path.clone()))
        };
        let outer_pos = |ctx: &egui::Context| {
            let ppp = ctx.pixels_per_point();
            self.hwnd
                .and_then(platform::cursor_client_pos)
                .map(|(x, y)| pos2(x / ppp, y / ppp))
                .or_else(|| ctx.input(|i| i.pointer.latest_pos()))
        };
        if hovering {
            crate::drop_in::aim(under(outer_pos(ctx)).as_deref());
        }
        if !dropped.is_empty() {
            let target = under(outer_pos(ctx));
            if let Some(t) = target {
                self.drag = Some(crate::app::Drag { paths: dropped, start: Instant::now() - Duration::from_secs(1) });
                actions.push(Action::DropOn { target: t, mode });
            }
        }
        let Some(d) = &self.drag else { return };
        ctx.request_repaint();
        // Курсор ушёл за окно с зажатой кнопкой — передаём файлы системе: их можно бросить
        // в браузер, мессенджер, на рабочий стол или в другое окно.
        // Alt+Tab или щелчок по другому окну с зажатой кнопкой — тоже передаём.
        if let Some(hwnd) = self.hwnd
            && d.start.elapsed() > Duration::from_millis(150)
            && platform::primary_button_down()
        {
            let outside = platform::cursor_outside_window(hwnd);
            let lost = platform::window_lost_foreground(hwnd);
            if outside || lost {
                crate::log::write(format!("os-drag: передаём системе ({})", if outside { "курсор за окном" } else { "окно неактивно" }));
                let mv = ctx.input(|i| i.modifiers.shift);
                self.os_drag_request = Some((d.paths.clone(), mv));
                self.drag = None;
                return;
            }
        }
        let pos = ctx.input(|i| i.pointer.latest_pos());
        let released = ctx.input(|i| i.pointer.primary_released() || !i.pointer.primary_down());
        let mode = DropMode::from_modifiers(ctx.input(|i| i.modifiers));
        let target = pos
            .and_then(|p| self.drop_zones.iter().rev().find(|(r, _)| r.contains(p)).map(|(_, d)| d.clone()))
            // Файлы и так лежат в этой папке — переносить некуда.
            .filter(|t| !d.paths.iter().all(|p| p.parent() == Some(t.as_path())));
        if released {
            if let Some(t) = target
                && d.start.elapsed() > Duration::from_millis(120)
            {
                actions.push(Action::DropOn { target: t, mode });
                return;
            }
            self.drag = None;
            return;
        }
        if let Some(pos) = pos {
            let n = d.paths.len();
            let first = d.paths.first().cloned().unwrap_or_default();
            let fk = Entry::from_path(&first).map(|e| (e.kind, e.ext)).unwrap_or((FileKind::Other, Default::default()));
            let verb = match &target {
                Some(t) => {
                    if t.as_os_str() == crate::app::SHELF {
                        "Положить на полку".to_string()
                    } else if t.as_os_str() == crate::search::BIN {
                        "В корзину".to_string()
                    } else {
                        let mv = mode.is_move(&first, t);
                        let name = t.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| t.display().to_string());
                        format!("{} в «{}»", if mv { "Переместить" } else { "Копировать" }, name)
                    }
                }
                None => format!("{} · Shift — переместить, Ctrl — копировать", plural(n, "элемент", "элемента", "элементов")),
            };
            Area::new(Id::new("drag-ghost")).order(Order::Tooltip).fixed_pos(pos + vec2(16.0, 14.0)).interactable(false).show(ctx, |ui| {
                Frame::popup(&ctx.global_style()).fill(pal.menu).corner_radius(rad(8)).inner_margin(Margin::symmetric(10, 6)).show(
                    ui,
                    |ui| {
                        ui.horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
                            paint_entry_icon(ui.painter(), r, fk.0, &fk.1, false);
                            if n > 1 {
                                ui.label(RichText::new(n.to_string()).font(semibold(12.0)).color(pal.accent));
                            }
                            ui.label(RichText::new(verb).size(13.0));
                        });
                    },
                );
            });
            ctx.set_cursor_icon(CursorIcon::Grabbing);
        }
    }
}

impl Palette {
    /// Непрозрачный вариант цвета наведения для заливки карточек.
    fn hover_solid(&self) -> Color32 {
        if self.dark { mix(self.card, Color32::WHITE, 0.05) } else { mix(self.card, Color32::BLACK, 0.035) }
    }
}

fn act_style(k: history::ActKind) -> (char, Color32) {
    use history::ActKind::*;
    match k {
        Copy => (glyph::COPY, Color32::from_rgb(0x60, 0xA5, 0xFA)),
        Move => (glyph::CUT, Color32::from_rgb(0x38, 0xBD, 0xF8)),
        Rename => (glyph::RENAME, Color32::from_rgb(0xA7, 0x8B, 0xFA)),
        Trash => (glyph::DELETE, Color32::from_rgb(0xF8, 0x71, 0x71)),
        Delete => (glyph::DELETE, Color32::from_rgb(0xEF, 0x44, 0x44)),
        Create => (glyph::ADD, Color32::from_rgb(0x34, 0xD3, 0x99)),
        Zip => (glyph::DOCUMENT, Color32::from_rgb(0xFB, 0xBF, 0x24)),
    }
}

fn chip(ui: &mut Ui, text: &str, bg: Color32, fg: Color32) -> Response {
    let g = ui.painter().layout_no_wrap(text.to_string(), FontId::proportional(12.0), fg);
    let (r, resp) = ui.allocate_exact_size(g.size() + vec2(16.0, 8.0), Sense::hover());
    ui.painter().rect_filled(r, rad(6), bg);
    ui.painter().galley(r.min + vec2(8.0, 4.0), g, fg);
    resp
}

fn tag_chip(ui: &mut Ui, pal: &Palette, text: &str, color: Color32, filled: bool) -> Response {
    let g = ui.painter().layout_no_wrap(text.to_string(), FontId::proportional(12.0), pal.text);
    let (r, resp) = ui.allocate_exact_size(g.size() + vec2(if filled { 30.0 } else { 26.0 }, 8.0), Sense::click());
    let resp = resp.say(Wt::Button, if filled { format!("Метка {text}") } else { text.to_string() });
    let p = ui.painter();
    if filled {
        p.rect_filled(r, rad(6), mix(pal.content, color, 0.22));
    } else {
        p.rect(r, rad(6), hover_fill(ui, resp.id, resp.hovered(), pal), Stroke::new(1.0, pal.border), StrokeKind::Inside);
    }
    p.circle_filled(pos2(r.left() + 11.0, r.center().y), 3.5, color);
    p.galley(pos2(r.left() + 20.0, r.top() + 4.0), g, pal.text);
    resp
}

/// Как файл называет экранный диктор: имя, тип, размер, дата, где хранится.
fn spoken(e: &Entry) -> String {
    let mut s = format!("{}, {}", e.name, e.kind_label());
    if !e.is_dir {
        s.push_str(&format!(", {}", format_size(e.size)));
    }
    if let Some(m) = e.modified {
        s.push_str(&format!(", изменён {}", format_time(m)));
    }
    if let Some(k) = crate::cloud::kept(e) {
        s.push_str(&format!(", {}", k.text().to_lowercase()));
    }
    s
}

fn tooltip_for(e: &Entry) -> String {
    let mut s = format!("{}\nТип: {}", e.name, e.kind_label());
    if !e.is_dir {
        s.push_str(&format!("\nРазмер: {}", format_size(e.size)));
    }
    if let Some(m) = e.modified {
        s.push_str(&format!("\nИзменён: {}", format_time(m)));
    }
    s
}

fn is_system_drive(d: &Drive) -> bool {
    let sys = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    d.letter.eq_ignore_ascii_case(&sys)
}

/// То же, но диск спрашиваем раз в пару секунд, а не в каждом кадре.
fn subfolders_cached(ui: &Ui, dir: &Path, show_hidden: bool) -> (Vec<(String, PathBuf)>, bool) {
    type Kept = (PathBuf, Instant, Arc<Vec<(String, PathBuf)>>);
    let id = Id::new(("crumb-subs", show_hidden));
    if let Some((_, when, v)) = ui.data(|d| d.get_temp::<Kept>(id)).filter(|k| k.0 == dir && k.1.elapsed() < Duration::from_secs(2)) {
        return (v.to_vec(), when > Instant::now());
    }
    {
        // Читаем в фоне и для локальных каталогов.
        let old = ui.data(|d| d.get_temp::<Kept>(id)).filter(|k| k.0 == dir).map(|k| k.2).unwrap_or_default();
        let later = Instant::now() + Duration::from_secs(20);
        ui.data_mut(|d| d.insert_temp::<Kept>(id, (dir.to_path_buf(), later, old.clone())));
        let (ctx, dir) = (ui.ctx().clone(), dir.to_path_buf());
        crate::search::directory_task(&dir.clone(), move || {
            let v = Arc::new(subfolders(&dir, show_hidden));
            ctx.data_mut(|d| {
                if d.get_temp::<Kept>(id).is_some_and(|k| k.0 == dir && k.1 == later) {
                    d.insert_temp::<Kept>(id, (dir, Instant::now(), v));
                }
            });
            ctx.request_repaint();
        });
        (old.to_vec(), true)
    }
}

fn subfolders(dir: &Path, show_hidden: bool) -> Vec<(String, PathBuf)> {
    let mut v: Vec<Entry> = fs_model::read_entries(dir, true, || false)
        .unwrap_or_default()
        .into_iter()
        .filter(|e| e.is_dir && (show_hidden || !e.hidden))
        .collect();
    fs_model::sort_entries(&mut v, SortSpec::default());
    v.into_iter().take(300).map(|e| (e.name, e.path)).collect()
}

/// Заголовок раздела с кнопкой «+» справа. Возвращает true при нажатии.
/// Что показать у ползунка для файла при этой сортировке.
fn scroll_mark(e: &Entry, key: SortKey) -> String {
    match key {
        SortKey::Modified => match e.modified {
            Some(m) => chrono::DateTime::<chrono::Local>::from(m).format("%d.%m.%Y").to_string(),
            None => "—".into(),
        },
        SortKey::Size if !e.is_dir => format_size(e.size),
        SortKey::Kind if !e.is_dir && !e.ext.is_empty() => e.ext.to_uppercase(),
        _ => e.name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default(),
    }
}

fn side_actions(resp: &Response, pal: &Palette, path: &Path, pinned: bool, usb: bool, actions: &mut Vec<Action>) {
    if resp.clicked() {
        actions.push(Action::Navigate(path.to_path_buf()));
    }
    if resp.middle_clicked() {
        actions.push(Action::OpenInNewTab(path.to_path_buf()));
    }
    let p = path.to_path_buf();
    with_context_menu(resp, pal, |ui| {
        if menu_item_ex(ui, pal, Some(glyph::CHEVRON_RIGHT), "Открыть", "", true, true, None) {
            actions.push(Action::Navigate(p.clone()));
        }
        if menu_item(ui, pal, Some(glyph::NEW_TAB), "Открыть в новой вкладке", "", true) {
            actions.push(Action::OpenInNewTab(p.clone()));
        }
        if menu_item(ui, pal, Some(glyph::PASTE), "Вставить сюда", "", true) {
            actions.push(Action::Paste(Some(p.clone())));
        }
        menu_sep(ui, pal);
        if pinned {
            if menu_item(ui, pal, Some(glyph::UNPIN), "Открепить", "", true) {
                actions.push(Action::Unpin(p.clone()));
            }
        } else if menu_item(ui, pal, Some(glyph::PIN), "Закрепить", "", true) {
            actions.push(Action::Pin(p.clone()));
        }
        if menu_item(ui, pal, Some(glyph::TERMINAL), "Открыть в терминале", "", true) {
            actions.push(Action::Terminal(p.clone()));
        }
        if menu_item(ui, pal, Some(glyph::MAP), "Что занимает место", "", true) {
            actions.push(Action::SpaceMap(p.clone()));
        }
        if usb && menu_item(ui, pal, Some(glyph::EJECT), "Извлечь", "", true) {
            actions.push(Action::Eject(p.clone()));
        }
        if menu_item(ui, pal, Some(glyph::INFO), "Свойства", "", true) {
            actions.push(Action::Properties(p.clone()));
        }
    });
}

/// Значок OneDrive на углу картинки файла: облако, скачан, всегда здесь.
fn cloud_mark(p: &egui::Painter, at: egui::Pos2, k: crate::cloud::Kept, pal: &Palette) {
    use crate::cloud::Kept;
    let green = Color32::from_rgb(0x2E, 0xA0, 0x5B);
    p.circle_filled(at, 8.0, pal.window);
    if k == Kept::Online {
        // Облако рисуем сами: оно должно быть одинаковым с любым шрифтом.
        let c = Color32::from_rgb(0x3B, 0x8E, 0xE0);
        p.circle_filled(at + vec2(-3.0, 1.2), 2.6, c);
        p.circle_filled(at + vec2(0.2, -1.2), 3.4, c);
        p.circle_filled(at + vec2(3.4, 1.4), 2.4, c);
        p.rect_filled(Rect::from_min_max(at + vec2(-3.0, 0.6), at + vec2(3.4, 3.8)), 1.0, c);
        return;
    }
    let ink = if k == Kept::Always {
        p.circle_filled(at, 6.2, green);
        Color32::WHITE
    } else {
        p.circle_stroke(at, 5.6, Stroke::new(1.3, green));
        green
    };
    p.add(Shape::line(vec![at + vec2(-2.6, 0.2), at + vec2(-0.7, 2.1), at + vec2(2.8, -1.8)], Stroke::new(1.5, ink)));
}

fn centered_message(
    ui: &mut Ui,
    pal: &Palette,
    g: char,
    title: &str,
    sub: &str,
    button: Option<(&str, Action)>,
    actions: &mut Vec<Action>,
) {
    let r = ui.max_rect();
    let c = r.center() - vec2(0.0, 40.0);
    let p = ui.painter();
    let tile = Rect::from_center_size(c - vec2(0.0, 44.0), vec2(64.0, 64.0));
    p.rect_filled(tile, rad(18), pal.card);
    paint_glyph(p, tile.center(), g, 26.0, pal.text_faint);
    p.text(c + vec2(0.0, 10.0), Align2::CENTER_CENTER, title, semibold(17.0), pal.text);
    p.text(c + vec2(0.0, 36.0), Align2::CENTER_CENTER, sub, FontId::proportional(13.0), pal.text_dim);
    if let Some((label, action)) = button {
        let w = p.layout_no_wrap(label.to_string(), FontId::proportional(14.0), pal.text).size().x + 36.0;
        let br = Rect::from_center_size(c + vec2(0.0, 80.0), vec2(w.max(130.0), 34.0));
        let resp = ui.interact(br, ui.id().with("msg-btn"), Sense::click()).say(Wt::Button, label);
        ui.painter().rect_filled(br, rad(9), if resp.hovered() { pal.accent_hover } else { pal.accent });
        ui.painter().text(br.center(), Align2::CENTER_CENTER, label, FontId::proportional(14.0), pal.on_accent);
        if resp.clicked() {
            actions.push(action);
        }
    }
}

fn settings_group(ui: &mut Ui, pal: &Palette, title: &str, add: impl FnOnce(&mut Ui)) {
    ui.label(RichText::new(title.to_uppercase()).font(semibold(11.0)).color(pal.text_faint));
    ui.add_space(6.0);
    Frame::NONE
        .fill(pal.card)
        .stroke(Stroke::new(1.0, pal.card_border))
        .corner_radius(rad(12))
        .inner_margin(Margin::symmetric(16, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            add(ui);
        });
}

fn settings_row(ui: &mut Ui, pal: &Palette, title: &str, hint: &str, controls: impl FnOnce(&mut Ui)) {
    let w = ui.available_width();
    if w < 510. {
        ui.add_space(7.);
        ui.label(RichText::new(title).size(14.).color(pal.text));
        if !hint.is_empty() {
            ui.add(egui::Label::new(RichText::new(hint).size(12.5).color(pal.text_dim)).wrap());
        }
        ui.add_space(4.);
        ui.allocate_ui_with_layout(vec2(w, 34.), egui::Layout::right_to_left(Align::Center).with_main_wrap(true), |ui| {
            ui.spacing_mut().item_spacing = vec2(4., 4.);
            ui.data_mut(|d| d.insert_temp(Id::new("row-title"), title.to_string()));
            controls(ui);
            ui.data_mut(|d| d.remove_temp::<String>(Id::new("row-title")));
        });
        ui.add_space(7.);
        return;
    }
    let h = if hint.is_empty() { 44.0 } else { 58.0 };
    ui.allocate_ui_with_layout(vec2(w, h), egui::Layout::left_to_right(Align::Center), |ui| {
        ui.set_min_height(h);
        let text_w = (w * 0.50).min(w - 306.);
        ui.allocate_ui_with_layout(vec2(text_w, h), egui::Layout::top_down(Align::Min), |ui| {
            ui.add_space(if hint.is_empty() { 12.0 } else { 8.0 });
            ui.label(RichText::new(title).size(14.0).color(pal.text));
            if !hint.is_empty() {
                ui.add(egui::Label::new(RichText::new(hint).size(12.5).color(pal.text_dim)).wrap());
            }
        });
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            // Переключатель сам подписи не знает: диктору её даёт строка.
            ui.data_mut(|d| d.insert_temp(Id::new("row-title"), title.to_string()));
            controls(ui);
            ui.data_mut(|d| d.remove_temp::<String>(Id::new("row-title")));
        });
    });
}

/// Название строки настроек, в которой стоит элемент.
fn row_title(ui: &Ui) -> String {
    ui.data(|d| d.get_temp::<String>(Id::new("row-title"))).unwrap_or_default()
}

/// Переключатель в стиле Windows 11. Возвращает true при нажатии.
fn toggle(ui: &mut Ui, pal: &Palette, on: bool) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(40.0, 20.0), Sense::click());
    let resp = resp.say_on(Wt::CheckBox, on, row_title(ui));
    let k = anim::flag(ui.ctx(), resp.id.with("t"), on, 0.14);
    let p = ui.painter();
    let fill = mix(pal.field, pal.accent, k);
    p.rect(r, rad(10), fill, Stroke::new(1.0, mix(pal.text_faint, pal.accent, k)), StrokeKind::Inside);
    let x = r.left() + 10.0 + k * 20.0;
    let rad = if resp.hovered() { 6.5 } else { 5.5 };
    p.circle_filled(pos2(x, r.center().y), rad, mix(pal.text_dim, pal.on_accent, k));
    resp.clicked()
}

/// Ползунок в стиле Kometa. Двойной щелчок возвращает 1, если она в пределах.
fn slider(ui: &mut Ui, pal: &Palette, id: &str, v: &mut f32, range: std::ops::RangeInclusive<f32>, w: f32) -> Response {
    let (r, _) = ui.allocate_exact_size(vec2(w, 22.0), Sense::hover());
    let mut resp = ui.interact(r, Id::new(("slider", id)), Sense::click_and_drag());
    let (a, b) = (*range.start(), *range.end());
    let (x0, x1) = (r.left() + 8.0, r.right() - 8.0);
    if (resp.dragged() || resp.clicked())
        && let Some(p) = resp.interact_pointer_pos()
    {
        let mut n = a + ((p.x - x0) / (x1 - x0)).clamp(0.0, 1.0) * (b - a);
        // Лёгкое прилипание к обычному значению.
        if range.contains(&1.0) && (n - 1.0).abs() < (b - a) * 0.035 {
            n = 1.0;
        }
        if n != *v {
            *v = n;
            resp.mark_changed();
        }
    }
    if resp.double_clicked() && range.contains(&1.0) {
        *v = 1.0;
        resp.mark_changed();
    }
    // С клавиатуры: стрелки двигают на двадцатую часть.
    ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, egui::EventFilter { vertical_arrows: false, escape: false, ..reach::HOLD }));
    if resp.has_focus() {
        for (key, d) in [(Key::ArrowLeft, -1.0), (Key::ArrowRight, 1.0)] {
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key)) {
                *v = (*v + d * (b - a) / 20.0).clamp(a, b);
                resp.mark_changed();
            }
        }
    }
    let title = Some(row_title(ui)).filter(|t| !t.is_empty()).unwrap_or_else(|| "Размер значков".into());
    resp.widget_info(|| egui::WidgetInfo::slider(true, *v as f64, &title));
    let x = x0 + (v.clamp(a, b) - a) / (b - a) * (x1 - x0);
    let y = r.center().y;
    let p = ui.painter();
    p.line_segment([pos2(x0, y), pos2(x1, y)], Stroke::new(3.0, pal.border));
    p.line_segment([pos2(x0, y), pos2(x, y)], Stroke::new(3.0, pal.accent));
    let k = anim::flag(ui.ctx(), resp.id.with("hv"), resp.hovered() || resp.dragged(), 0.12);
    p.circle(pos2(x, y), 5.5 + 1.5 * k, pal.accent, Stroke::new(2.0, pal.window));
    resp
}

fn segment(ui: &mut Ui, pal: &Palette, label: &str, on: bool) -> bool {
    let g = ui.painter().layout_no_wrap(label.to_string(), FontId::proportional(13.0), pal.text);
    let (r, resp) = ui.allocate_exact_size(vec2(g.size().x + 18.0, 28.0), Sense::click());
    let row = row_title(ui);
    let resp = resp.say_on(Wt::RadioButton, on, if row.is_empty() { label.to_string() } else { format!("{row}: {label}") });
    let k = anim::flag(ui.ctx(), resp.id.with("s"), on, 0.14);
    let p = ui.painter();
    if k > 0.01 {
        p.rect(r, rad(7), pal.selection.gamma_multiply(k), Stroke::new(1.0, pal.selection_border.gamma_multiply(k)), StrokeKind::Inside);
    } else if resp.hovered() {
        p.rect_filled(r, rad(7), pal.hover);
    }
    p.text(r.center(), Align2::CENTER_CENTER, label, FontId::proportional(13.0), mix(pal.text_dim, pal.accent, k));
    resp.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_menu_captions_follow_profile() {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx, "", 0);
        for mode in Interface::MODES {
            let pal = Palette::build(true, &mode.initial(), None);
            let mut out = ctx.run_ui(Default::default(), |ui| {
                menu_icon_row(
                    ui,
                    &pal,
                    &[
                        (glyph::CUT, "Вырезать (Ctrl+X)", true),
                        (glyph::COPY, "Копировать (Ctrl+C)", true),
                        (glyph::RENAME, "Переименовать (F2)", true),
                        (glyph::DELETE, "Удалить в корзину (Del)", true),
                    ],
                );
            });
            out.textures_delta.clear();
            let labels: Vec<_> = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some(t.galley.text()),
                    _ => None,
                })
                .collect();
            for label in ["Вырезать", "Копия", "Имя", "В корзину"] {
                assert_eq!(labels.contains(&label), mode == Interface::Fluent, "{labels:?}");
            }
            for key in ["Ctrl+X", "Ctrl+C", "F2", "Del"] {
                assert_eq!(labels.contains(&key), mode == Interface::Pro, "{labels:?}");
            }
        }
    }

    #[test]
    fn menu_density_tracks_profile_in_both_themes() {
        for dark in [true, false] {
            for (mode, height) in [(Interface::Personal, 32.), (Interface::Minimal, 26.), (Interface::Fluent, 34.), (Interface::Pro, 29.)] {
                let mut look = mode.initial();
                look.accent = crate::look::Accent::Custom([50, 80, 120]);
                let palette = Palette::build(dark, &look, None);
                assert_eq!(palette.interface, mode);
                assert_eq!(palette.menu_height(), height);
            }
        }
    }

    #[test]
    fn middle_is_cut_not_the_end() {
        let a = short_mid("Добавить к \"Отчёт 24 страницы и приложения.7z\"", 32);
        assert!(a.ends_with(".7z\"") && a.starts_with("Добавить к") && a.chars().count() <= 32, "{a}");
        assert_eq!(short_mid("CRC SHA", 32), "CRC SHA");
    }
}

#[cfg(test)]
mod pane_tests {
    use super::*;
    // В дочернем процессе профиль, шрифты и анимация не влияют на остальные тесты.
    #[cfg(debug_assertions)]
    #[test]
    fn file_panels_render_in_all_profiles() {
        let dir = tempfile::tempdir().unwrap();
        if std::env::var_os("STRIZH_PANEL_CHILD").is_none() {
            std::fs::write(dir.path().join("settings.json"), r#"{"welcomed":true,"instant":false,"update_check":false}"#).unwrap();
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "view::pane_tests::file_panels_render_in_all_profiles", "--nocapture"])
                .env("STRIZH_TEST_PROFILE", dir.path())
                .env("STRIZH_PANEL_CHILD", "1")
                .output()
                .unwrap();
            assert!(
                out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"),
                "{} {}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            return;
        }
        assert!(std::env::var_os("STRIZH_TEST_PROFILE").is_some());
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut app = App::new(&cc, Some(dir.path().to_path_buf()), true);
        crate::anim::set_reduced(true);
        let t = app.tab_mut();
        for i in 0..8 {
            let path = dir.path().join(format!("Example-{i}.txt"));
            std::fs::write(&path, "Test preview").unwrap();
            t.entries.push(Entry::from_path(&path).unwrap());
        }
        t.view = (0..8).collect();
        for mode in Interface::MODES {
            app.settings.look = mode.initial();
            for dark in [true, false] {
                app.pal = Palette::build(dark, &app.settings.look, None);
                for many in [false, true] {
                    let t = app.tab_mut();
                    if many {
                        t.select_all();
                    } else {
                        t.select_only(t.entries[0].path.clone());
                    }
                    let mut out = ctx.run_ui(Default::default(), |ui| {
                        let mut actions = vec![];
                        let mut child = |id, x, y, w, h| {
                            ui.new_child(UiBuilder::new().id_salt(id).max_rect(Rect::from_min_size(pos2(x, y), vec2(w, h))))
                        };
                        app.preview_pane(&mut child("preview", 650., 0., 240., 680.), &mut actions);
                        app.status_bar(&mut child("status", 0., 700., 890., mode.files().status), &mut actions);
                        let mut body = child("body", 0., 0., 630., 680.);
                        for (i, style) in [Style::Row, Style::Card, Style::Line, Style::Tile, Style::Photo].into_iter().enumerate() {
                            let r = Rect::from_min_size(pos2(0., i as f32 * 125.), vec2(260., 115.));
                            app.draw_item(&mut body, i, r, style, 1., false, &mut vec![], &mut actions);
                        }
                        app.selection_bar(&mut body, Rect::from_min_size(pos2(0., 0.), vec2(210., 680.)), &mut actions);
                        assert!(actions.is_empty());
                    });
                    out.textures_delta.clear();
                    let labels: Vec<_> = out
                        .shapes
                        .iter()
                        .filter_map(|s| match &s.shape {
                            egui::Shape::Text(t) => Some(t.galley.text()),
                            _ => None,
                        })
                        .collect();
                    let (count, bytes) = app.tab().selection_stats();
                    let expected = status_summary(mode, 8, count, bytes, "");
                    assert!(labels.iter().any(|text| text.starts_with(&expected)), "{mode:?} {labels:?}");
                    assert!(labels.iter().any(|s| s.contains("Example-0")), "{mode:?} {labels:?}");
                    if many {
                        assert!(labels.iter().any(|s| s.contains("Выбрано 8")), "{mode:?} {labels:?}");
                        assert_eq!(labels.contains(&"Ещё 2"), mode == Interface::Pro);
                    } else {
                        assert!(labels.iter().any(|s| s.contains("Test preview")), "{mode:?} {labels:?}");
                    }
                }
            }
        }
        check_operation_panels(&ctx, &mut app, dir.path());
    }

    #[cfg(debug_assertions)]
    fn check_operation_panels(ctx: &egui::Context, app: &mut App, dir: &Path) {
        use crate::app::{Dialog, DialogKind, Job, JobKind, Journal, JournalFilter, JournalTab};
        use crate::history::ActKind;
        use crate::ops::{Policy, Progress, TransferKind};
        app.settings.history.push(ActKind::Copy, "Copy sample", None);
        app.settings.history.push(ActKind::Move, "Move sample", None);
        app.tab_mut().selected.clear();
        app.tab_mut().filter = "Example".into();
        let file = dir.join("Example-0.txt");
        let frame = |app: &mut App| {
            let mut labels = Vec::new();
            for _ in 0..3 {
                let mut out = ctx.run_ui(Default::default(), |ui| {
                    let mut actions = vec![];
                    app.search_box(ui, Rect::from_min_size(pos2(0., 0.), vec2(320., 36.)), &mut actions);
                    app.overlays(ctx, &mut actions);
                    assert!(actions.is_empty());
                });
                out.textures_delta.clear();
                labels = out
                    .shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                        _ => None,
                    })
                    .collect();
            }
            labels
        };
        for mode in Interface::MODES {
            app.settings.look = mode.initial();
            for dark in [true, false] {
                app.pal = Palette::build(dark, &app.settings.look, None);
                app.toast("Toast sample", false);
                app.jobs.push(Job {
                    id: 42,
                    kind: JobKind::Move,
                    label: "Move sample ".repeat(20),
                    dest: dir.to_path_buf(),
                    progress: Arc::new(std::sync::Mutex::new(Progress {
                        total_bytes: 400,
                        done_bytes: 100,
                        total_files: 4,
                        done_files: 1,
                        paused: true,
                        current: "Example-0.txt".into(),
                        ..Default::default()
                    })),
                    cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                    from_cut: false,
                    clip_seq: 0,
                    meter: Default::default(),
                    policy: Policy::KeepBoth,
                });
                let labels = frame(app);
                for expected in ["25%".to_string(), "Toast sample".into(), search_badge(mode, 8, false, false, false)] {
                    assert!(labels.contains(&expected), "{mode:?} {expected} {labels:?}");
                }
                assert!(labels.iter().any(|s| s.contains("пауза")), "{labels:?}");
                assert_eq!(labels.contains(&"Файлы: 1 / 4".to_owned()), mode == Interface::Pro);
                app.jobs.clear();
                app.toasts.clear();
                app.journal = Some(Journal {
                    tab: JournalTab::Actions,
                    filter: JournalFilter::Copies,
                    query: "sample".into(),
                    opened: Instant::now(),
                    focus: false,
                });
                let labels = frame(app);
                assert!(labels.contains(&"Copy sample".to_owned()) && !labels.contains(&"Move sample".to_owned()), "{labels:?}");
                app.journal = None;
                app.dialog = Some(Dialog {
                    kind: DialogKind::Conflict {
                        sources: vec![file.clone()],
                        dest: dir.to_path_buf(),
                        kind: TransferKind::Copy,
                        from_cut: false,
                        conflicts: vec![(file.clone(), file.clone())],
                    },
                    opened: Instant::now(),
                    focus: false,
                });
                let labels = frame(app);
                for expected in ["Сохранить оба", "Заменить", "Пропустить"] {
                    assert!(labels.iter().any(|l| l == expected), "{labels:?}");
                }
                assert!(!labels.iter().any(|l| l.contains("свежее")));
                app.dialog = None;
            }
        }
    }

    #[test]
    fn operation_filters_and_search_states() {
        use crate::app::JournalFilter::*;
        use crate::history::ActKind;
        assert!(All.accepts(ActKind::Trash, false));
        assert!(Copies.accepts(ActKind::Copy, false));
        assert!(!Moves.accepts(ActKind::Copy, true));
        assert!(Moves.accepts(ActKind::Move, false));
        assert!(!Undoable.accepts(ActKind::Move, false));
        assert!(Undoable.accepts(ActKind::Rename, true));
        for mode in Interface::MODES {
            assert_eq!(search_badge(mode, 99, true, true, false), "Enter");
            assert!(search_badge(mode, 7, false, true, false).ends_with("7…"));
            assert!(search_badge(mode, 7, false, false, true).ends_with("7+"));
        }
    }

    #[test]
    fn copy_percent_waits_for_remaining_files() {
        let mut pr = crate::ops::Progress::default();
        assert_eq!(job_percent(&pr), None);
        pr.total_files = 2;
        pr.done_files = 1;
        assert_eq!(job_percent(&pr), Some(50));
        pr.total_bytes = 123;
        pr.done_bytes = 123;
        assert_eq!(job_percent(&pr), Some(99));
        pr.done_files = 2;
        assert_eq!(job_percent(&pr), Some(100));
    }

    #[test]
    fn selection_actions_fit_split_and_wide_panes() {
        for mode in Interface::MODES {
            for width in [180., 220., 280., 352., 550., 980.] {
                for count in 1..=6 {
                    let mut buttons = vec![126.; count];
                    let (total, compact, size, overflow) = selection_width(width, 56., 90., &mut buttons, mode);
                    assert!(total <= width - 16.);
                    assert!(!overflow || compact);
                    assert_eq!(total, 120. + if size { 90. } else { 0. } + if overflow { 36. } else { buttons.iter().sum::<f32>() });
                    if width == 180. {
                        assert!(!size);
                    }
                    if width == 980. {
                        assert!(!overflow && size);
                    }
                }
            }
        }
    }

    #[test]
    fn status_tracks_visible_selection() {
        assert_eq!(status_summary(Interface::Minimal, 12, 3, 0, ""), "3 / 12");
        assert_eq!(status_summary(Interface::Pro, 12, 3, 0, ""), "Выбрано 3 из 12");
        assert_eq!(status_summary(Interface::Fluent, 12, 0, 0, "12 файлов"), "12 файлов");
        for mode in Interface::MODES {
            assert!(status_summary(mode, 12, 3, 1024, "").ends_with(&format_size(1024)));
        }
    }

    #[test]
    fn split_navigation_fits_all_profiles() {
        for mode in Interface::MODES {
            let nav = mode.navigation();
            for window in [640., 800., 980., 1440., 1920.] {
                let free = window - 22. - 5. * (nav.height + 2.) - 8.;
                let (addr, search) = navigation_widths(free);
                assert!(search >= 150. && addr + search + 12. <= free + 0.01);
                for r in pane_addresses(Rect::from_min_size(pos2(0., 0.), vec2(addr, nav.height)), 0.25) {
                    assert!(r.width() >= 100. && r.height() >= 28.);
                }
            }
        }
    }

    #[test]
    fn addresses_fit_without_overlap() {
        for width in [245., 308., 540., 1200., 2100.] {
            for ratio in [0.25, 0.5, 0.75, f32::NAN] {
                let rect = Rect::from_min_size(pos2(200., 6.), vec2(width, 36.));
                let [a, b] = pane_addresses(rect, ratio);
                assert_eq!(a.left(), rect.left());
                assert_eq!(b.right(), rect.right());
                assert_eq!(b.left() - a.right(), 8.);
                assert!(a.width().min(b.width()) >= ((width - 8.) / 2.).min(150.));
            }
        }
    }
}
