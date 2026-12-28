//! Журнал: где был, что открывал, что делал. Плюс подсказки в строке пути.

use super::dialogs::{field, window};
use super::*;
use crate::app::{JournalFilter, JournalTab};
use crate::history::{Recent, day_title};

enum Line {
    Day(String),
    /// Номер записи в исходном списке.
    Item(usize),
}

impl App {
    pub(super) fn journal_window(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let Some(mut j) = self.journal.take() else { return };
        let pal = self.pal;
        let now = history::now_secs();
        let mut close = false;
        let (w, row, day_h) = match pal.interface {
            Interface::Minimal => (740., 34., 26.),
            Interface::Fluent => (860., 52., 36.),
            Interface::Pro => (900., 44., 30.),
            _ => (820., 46., 34.),
        };
        let h = (ctx.content_rect().height() - 342.0).clamp(130.0, 560.0);
        let (closed, outside) = window(ctx, &pal, "journal", j.opened, w, "История", |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for (t, label) in [(JournalTab::Folders, "Папки"), (JournalTab::Files, "Файлы"), (JournalTab::Actions, "Действия")]
                {
                    if segment(ui, &pal, label, j.tab == t) {
                        j.tab = t;
                    }
                }
                ui.add_space(8.0);
                let fw = (ui.available_width() - 166.0).max(120.0);
                field(ui, &pal, "journal-q", &mut j.query, "Найти в истории", fw, &mut j.focus);
                ui.add_space(8.0);
                let b = text_button(ui, &pal, Some(glyph::DELETE), "Очистить", true, false)
                    .on_hover_text("Очистить все разделы истории за выбранный период. Записи с доступной отменой сохранятся.");
                dropdown(ui, &b, &pal, |ui| {
                    menu_note(ui, &pal, "Все разделы истории");
                    let day = now - 86_400;
                    for (label, from) in [("За последний час", now - 3600), ("За сутки", day), ("За неделю", now - 7 * 86_400), ("Всё", 0)]
                    {
                        if menu_item(ui, &pal, None, label, "", true) {
                            actions.push(Action::ClearHistory(from));
                        }
                    }
                });
            });
            if j.tab == JournalTab::Actions {
                ui.horizontal_wrapped(|ui| {
                    for (f, name) in [
                        (JournalFilter::All, "Все"),
                        (JournalFilter::Copies, "Копирование"),
                        (JournalFilter::Moves, "Перемещение"),
                        (JournalFilter::Undoable, "Можно отменить"),
                    ] {
                        if segment(ui, &pal, name, j.filter == f) {
                            j.filter = f;
                        }
                    }
                });
            }
            ui.add_space(6.);
            let q = j.query.trim().to_lowercase();
            let empty = Vec::new();
            let list: &Vec<Recent> = match j.tab {
                JournalTab::Folders => &self.settings.visits,
                JournalTab::Files => &self.settings.recent_files,
                JournalTab::Actions => &empty,
            };
            let acts = &self.settings.history.items;
            let mut lines = Vec::new();
            let mut day = String::new();
            let mut push = |i: usize, at: i64, hit: bool| {
                if !hit {
                    return;
                }
                let d = day_title(at, now);
                if d != day {
                    lines.push(Line::Day(d.clone()));
                    day = d;
                }
                lines.push(Line::Item(i));
            };
            if j.tab == JournalTab::Actions {
                for (i, a) in acts.iter().enumerate() {
                    push(i, a.at, j.filter.accepts(a.kind, a.undo.is_some()) && (q.is_empty() || a.text.to_lowercase().contains(&q)));
                }
            } else {
                for (i, r) in list.iter().enumerate() {
                    push(i, r.at, q.is_empty() || r.path.to_string_lossy().to_lowercase().contains(&q));
                }
            }
            let count = lines.iter().filter(|l| matches!(l, Line::Item(_))).count();
            if pal.interface == Interface::Pro || !q.is_empty() || (j.tab == JournalTab::Actions && j.filter != JournalFilter::All) {
                ui.label(RichText::new(format!("Показано {}", plural(count, "запись", "записи", "записей"))).size(12.).color(pal.text_dim));
            }
            let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
            ui.painter().rect(area, rad(10), pal.content, Stroke::new(1.0, pal.card_border), StrokeKind::Inside);
            if lines.is_empty() {
                let t = if !q.is_empty() || (j.tab == JournalTab::Actions && j.filter != JournalFilter::All) {
                    "Ничего не найдено"
                } else if self.settings.keep_history {
                    "Пока пусто"
                } else {
                    "История выключена в настройках"
                };
                ui.painter().text(area.center(), Align2::CENTER_CENTER, t, FontId::proportional(14.0), pal.text_faint);
                return;
            }
            let lh = |l: &Line| if matches!(l, Line::Day(_)) { day_h } else { row };
            let total: f32 = lines.iter().map(lh).sum();
            let mut c = ui.new_child(UiBuilder::new().max_rect(area.shrink(6.0)).id_salt("journal-list"));
            ScrollArea::vertical().id_salt(("journal", j.tab as u8, j.filter as u8, &q)).auto_shrink(false).show_viewport(
                &mut c,
                |ui, view| {
                    ui.set_height(total);
                    let o = ui.max_rect().min;
                    let w = ui.available_width();
                    let mut y = 0.0;
                    for l in &lines {
                        let r = Rect::from_min_size(o + vec2(0.0, y), vec2(w, lh(l)));
                        y += r.height();
                        if y < view.top() || y - r.height() > view.bottom() {
                            continue;
                        }
                        match l {
                            Line::Day(d) => {
                                ui.painter().text(
                                    pos2(r.left() + 10.0, r.bottom() - 8.0),
                                    Align2::LEFT_BOTTOM,
                                    d,
                                    semibold(12.5),
                                    pal.text_dim,
                                );
                            }
                            Line::Item(i) if j.tab == JournalTab::Actions => self.journal_action(ui, r, *i, actions),
                            Line::Item(i) => {
                                if self.journal_row(ui, r, &list[*i], j.tab == JournalTab::Files, actions) {
                                    close = true;
                                }
                            }
                        }
                    }
                },
            );
        });
        if closed || outside || close {
            return;
        }
        self.journal = Some(j);
    }

    /// Строка папки или файла. Возвращает true, если окно пора закрыть.
    fn journal_row(&self, ui: &mut Ui, r: Rect, v: &Recent, file: bool, actions: &mut Vec<Action>) -> bool {
        let pal = self.pal;
        let id = Id::new(("journal-row", &v.path, v.at));
        let resp = ui.interact(r, id, Sense::click());
        let hot = ui.rect_contains_pointer(r);
        let p = ui.painter();
        p.rect_filled(r.shrink2(vec2(0.0, 1.0)), rad(8), hover_fill(ui, id, hot, &pal));
        let ic = Rect::from_center_size(pos2(r.left() + 24.0, r.center().y), vec2(26.0, 26.0));
        let name = if file {
            let ext = v.path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
            paint_entry_icon(p, ic, FileKind::from_ext(&ext), &ext, false);
            v.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
        } else {
            self.place_icon(p, ic, &v.path);
            self.folder_title(&v.path)
        };
        let resp = resp.say(Wt::Button, format!("{name}, {}", v.path.display()));
        let time = chrono::DateTime::from_timestamp(v.at, 0).map(|t| t.with_timezone(&chrono::Local).format("%H:%M").to_string());
        let mut close = false;
        let mut x = r.right() - 10.0;
        if hot {
            let mut tool = |g: char, tip: &str| {
                let b = Rect::from_center_size(pos2(x - 14.0, r.center().y), vec2(28.0, 28.0));
                x -= 32.0;
                let k = ui.interact(b, id.with(tip), Sense::click()).say(Wt::Button, tip);
                p.rect_filled(b, rad(7), hover_fill(ui, k.id, k.hovered(), &pal));
                paint_glyph(p, b.center(), g, 13.0, pal.text_dim);
                k.on_hover_text(tip).clicked()
            };
            if tool(glyph::CLOSE, "Убрать из истории") {
                actions.push(Action::ForgetVisit { path: v.path.clone(), at: v.at, file });
            }
            if file && tool(glyph::FOLDER, "Показать в папке") {
                actions.push(Action::ShowInFolder(v.path.clone()));
                close = true;
            }
            if !file && tool(glyph::NEW_TAB, "Открыть в новой вкладке") {
                actions.push(Action::OpenInNewTab(v.path.clone()));
                close = true;
            }
        } else {
            let mut s = time.unwrap_or_default();
            if v.n > 1 {
                s = format!("{} · {s}", plural(v.n as usize, "раз", "раза", "раз"));
            }
            let t = p.text(pos2(x, r.center().y), Align2::RIGHT_CENTER, s, FontId::proportional(12.5), pal.text_faint);
            x = t.left();
        }
        let tw = x - ic.right() - 24.0;
        let g = elided(p, &name, FontId::proportional(14.0), pal.text, tw);
        let compact = pal.interface == Interface::Minimal;
        let y = if compact { r.center().y - g.size().y / 2. } else { r.center().y - 17. };
        p.galley(pos2(ic.right() + 12.0, y), g, pal.text);
        if !compact {
            let parent = v.path.parent().map(|x| x.display().to_string()).unwrap_or_default();
            let g = elided(p, &parent, FontId::proportional(12.0), pal.text_faint, tw);
            p.galley(pos2(ic.right() + 12.0, r.center().y + 2.0), g, pal.text_faint);
        }
        let resp = resp.on_hover_text(v.path.display().to_string());
        if resp.middle_clicked() && !file {
            actions.push(Action::OpenInNewTab(v.path.clone()));
        } else if resp.clicked() && !close {
            actions.push(if file { Action::OpenEntry(v.path.clone()) } else { Action::Navigate(v.path.clone()) });
            close = true;
        }
        close
    }

    fn journal_action(&self, ui: &mut Ui, r: Rect, i: usize, actions: &mut Vec<Action>) {
        let pal = self.pal;
        let Some(a) = self.settings.history.items.get(i) else { return };
        let p = ui.painter();
        let (g, c) = act_style(a.kind);
        let tile = Rect::from_center_size(pos2(r.left() + 24.0, r.center().y), vec2(28.0, 28.0));
        if pal.interface != Interface::Minimal {
            p.rect_filled(tile, rad(8), mix(pal.card, c, 0.22));
        }
        if pal.interface == Interface::Pro {
            p.rect_filled(Rect::from_min_size(r.min + vec2(0., 6.), vec2(3., r.height() - 12.)), rad(1), c);
        }
        paint_glyph(p, tile.center(), g, 13.0, c);
        let mut right = r.right() - 10.0;
        if a.undo.is_some() {
            let b = Rect::from_center_size(pos2(right - 42.0, r.center().y), vec2(84.0, 28.0));
            let k = ui.interact(b, Id::new(("journal-undo", a.id)), Sense::click()).say(Wt::Button, "Отменить это действие");
            p.rect_filled(b, rad(7), hover_fill(ui, k.id, k.hovered(), &pal));
            p.text(b.center(), Align2::CENTER_CENTER, "Отменить", FontId::proportional(13.0), pal.accent);
            if k.clicked() {
                actions.push(Action::UndoId(a.id));
            }
            right = b.left();
        }
        let t = if pal.interface == Interface::Pro {
            chrono::DateTime::from_timestamp(a.at, 0)
                .map(|d| d.with_timezone(&chrono::Local).format("%H:%M:%S").to_string())
                .unwrap_or_default()
        } else {
            history::ago(a.at, history::now_secs())
        };
        let tr = p.text(pos2(right - 8.0, r.center().y), Align2::RIGHT_CENTER, t, FontId::proportional(12.5), pal.text_faint);
        ui.interact(Rect::from_min_max(r.min, pos2(right, r.bottom())), Id::new(("action-note", a.id)), Sense::hover())
            .on_hover_text(&a.text);
        let g = elided(p, &a.text, FontId::proportional(14.0), pal.text, tr.left() - tile.right() - 24.0);
        p.galley(pos2(tile.right() + 12.0, r.center().y - g.size().y / 2.0), g, pal.text);
    }

    /// Подсказки под строкой пути: недавние места, а при вводе — подходящие папки.
    pub(super) fn address_hints(&mut self, ctx: &egui::Context, bar: Rect, text: &str) -> Option<PathBuf> {
        let pal = self.pal;
        let hints = self.address_matches(text);
        let sel_id = Id::new("addr-sel");
        let rect_id = Id::new("addr-pop");
        if hints.is_empty() {
            ctx.data_mut(|d| d.remove::<Rect>(rect_id));
            return None;
        }
        // Другой текст — выбор начинается заново.
        let (mut sel, prev): (Option<usize>, String) = ctx.data(|d| d.get_temp(sel_id)).unwrap_or_default();
        if prev != text {
            sel = None;
        }
        let (up, down, tab) = ctx.input_mut(|i| {
            let n = egui::Modifiers::NONE;
            (i.consume_key(n, Key::ArrowUp), i.consume_key(n, Key::ArrowDown), i.consume_key(n, Key::Tab))
        });
        let n = hints.len();
        if down {
            sel = Some(sel.map_or(0, |s| (s + 1) % n));
        }
        if up {
            sel = Some(sel.map_or(n - 1, |s| (s + n - 1) % n));
        }
        ctx.data_mut(|d| d.insert_temp(sel_id, (sel, text.to_string())));
        let mut go = None;
        let enter = ctx.input(|i| i.key_pressed(Key::Enter));
        if enter && let Some(s) = sel {
            go = hints.get(s).map(|h| h.path.clone());
        }
        // Tab дополняет путь и позволяет печатать дальше.
        if tab && let Some(h) = hints.get(sel.unwrap_or(0)) {
            let mut t = h.path.display().to_string();
            if !t.ends_with(['\\', '/']) {
                t.push(std::path::MAIN_SEPARATOR);
            }
            self.addr_edit = Some(t);
            self.addr_end = true;
        }
        let area =
            Area::new(Id::new("addr-hints")).order(Order::Foreground).fixed_pos(bar.left_bottom() + vec2(0.0, 6.0)).show(ctx, |ui| {
                menu_frame_style(&pal, &ctx.global_style()).show(ui, |ui| {
                    ui.set_width(bar.width() - 12.0);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for (i, h) in hints.iter().enumerate() {
                        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), reach::TAP);
                        let resp = resp.say_on(Wt::ListBoxOption, sel == Some(i), h.path.display().to_string());
                        let p = ui.painter();
                        if sel == Some(i) || resp.hovered() {
                            p.rect_filled(r, rad(7), if sel == Some(i) { pal.selection } else { pal.hover });
                        }
                        let ic = Rect::from_center_size(pos2(r.left() + 20.0, r.center().y), vec2(18.0, 18.0));
                        if h.recent {
                            paint_glyph(p, ic.center(), glyph::RECENT, 14.0, pal.text_faint);
                        } else {
                            self.place_icon(p, ic, &h.path);
                        }
                        let when = if h.at > 0 { history::ago(h.at, history::now_secs()) } else { String::new() };
                        let t = p.text(
                            pos2(r.right() - 10.0, r.center().y),
                            Align2::RIGHT_CENTER,
                            when,
                            FontId::proportional(12.0),
                            pal.text_faint,
                        );
                        let g =
                            elided(p, &h.path.display().to_string(), FontId::proportional(13.5), pal.text, t.left() - ic.right() - 24.0);
                        p.galley(pos2(ic.right() + 12.0, r.center().y - g.size().y / 2.0), g, pal.text);
                        if resp.clicked() {
                            go = Some(h.path.clone());
                        }
                    }
                    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
                    let tip = "↑ ↓ — выбрать, Enter — перейти, Tab — дополнить";
                    ui.painter().text(
                        pos2(r.left() + 12.0, r.center().y),
                        Align2::LEFT_CENTER,
                        tip,
                        FontId::proportional(11.5),
                        pal.text_faint,
                    );
                });
            });
        ctx.data_mut(|d| d.insert_temp(rect_id, area.response.rect));
        go
    }
}
