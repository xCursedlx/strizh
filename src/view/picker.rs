//! Свои окна вместо системных: выбор папки и свойства файла.

use super::dialogs::{field, footer, plain_button, window};
use super::*;
use crate::app::{Attrs, PickFor, Picker};

const LIST_H: f32 = 360.0;
const LINE_H: f32 = 32.0;

/// Клавиши окна выбора: забираем их до того, как их увидит окно под ним.
#[derive(Default)]
pub(super) struct Keys {
    enter: bool,
    esc: bool,
    up: bool,
    down: bool,
    left: bool,
    right: bool,
    back: bool,
    text: String,
}

impl App {
    pub(super) fn picker_keys(&self, ctx: &egui::Context) -> Keys {
        let Some(p) = &self.picker else { return Keys::default() };
        let typing = reach::busy(ctx);
        // Открывшееся в этом же кадре окно не должно поймать Enter, которым его открыли.
        if p.opened.elapsed() < Duration::from_millis(60) {
            return Keys::default();
        }
        ctx.input_mut(|i| {
            let none = egui::Modifiers::NONE;
            let mut k = Keys { enter: i.consume_key(none, Key::Enter), esc: i.consume_key(none, Key::Escape), ..Default::default() };
            if !typing {
                k.up = i.consume_key(none, Key::ArrowUp);
                k.down = i.consume_key(none, Key::ArrowDown);
                k.left = i.consume_key(none, Key::ArrowLeft);
                k.right = i.consume_key(none, Key::ArrowRight);
                k.back = i.consume_key(none, Key::Backspace);
                // Набранное забираем: поле поиска получит его готовым, а не второй раз.
                i.events.retain(|e| {
                    let egui::Event::Text(t) = e else { return true };
                    k.text += t;
                    false
                });
            }
            k
        })
    }

    /// Окно выбора папки: слева места, справа папки, сверху — путь, который можно ввести руками.
    pub(super) fn folder_picker(&mut self, ctx: &egui::Context, k: Keys, actions: &mut Vec<Action>) {
        let Some(mut pk) = self.picker.take() else { return };
        let pal = self.pal;
        let title = match &pk.purpose {
            PickFor::Transfer { mode: DropMode::Copy, .. } => "Куда скопировать",
            PickFor::Transfer { .. } => "Куда переместить",
            PickFor::Dialog | PickFor::Start => "Выберите папку",
            PickFor::Picture => "Выберите картинку",
            PickFor::Style => "Выберите файл стиля",
        };
        // Выбирают файл: папки нужны только чтобы по ним ходить.
        let by_file = !pk.purpose.files().is_empty();
        let (addr_id, filter_id, name_id) = (Id::new("pick-addr"), Id::new("pick-filter"), Id::new("pick-new"));
        let mut go: Option<PathBuf> = None;
        let mut choose: Option<PathBuf> = None;
        let mut close = false;
        let mut create = false;
        let shown: Vec<(String, PathBuf, bool)> = match &pk.items {
            Some(Ok(v)) => {
                let q = pk.filter.trim().to_lowercase();
                let hidden = self.settings.show_hidden;
                v.iter()
                    .filter(|x| (hidden || !x.2) && (q.is_empty() || x.0.to_lowercase().contains(&q)))
                    .map(|x| (x.0.clone(), x.1.clone(), false))
                    .chain(
                        pk.files
                            .iter()
                            .filter(|f| q.is_empty() || f.0.to_lowercase().contains(&q))
                            .map(|f| (f.0.clone(), f.1.clone(), true)),
                    )
                    .collect()
            }
            _ => Vec::new(),
        };
        if pk.selected.as_ref().is_some_and(|s| !shown.iter().any(|x| x.1 == *s)) && pk.items.is_some() {
            pk.selected = None;
        }
        let at = pk.selected.as_ref().and_then(|s| shown.iter().position(|x| x.1 == *s));
        let mut reveal = None;
        if (k.up || k.down) && !shown.is_empty() {
            let i = match at {
                None => 0,
                Some(i) if k.down => (i + 1).min(shown.len() - 1),
                Some(i) => i.saturating_sub(1),
            };
            pk.selected = Some(shown[i].1.clone());
            reveal = Some(i);
        }
        if k.right
            && let Some(s) = pk.selected.as_ref().filter(|s| !shown.iter().any(|x| x.2 && x.1 == **s))
        {
            go = Some(s.clone());
        }
        if k.left || k.back {
            go = pk.path.parent().map(Path::to_path_buf);
        }
        if !k.text.trim().is_empty() && pk.naming.is_none() {
            pk.filter = k.text.clone();
            ctx.memory_mut(|m| m.request_focus(filter_id));
            let mut st = TextEdit::load_state(ctx, filter_id).unwrap_or_default();
            st.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(pk.filter.chars().count()))));
            TextEdit::store_state(ctx, filter_id, st);
        }
        let is_file = |p: &PathBuf| shown.iter().any(|x| x.2 && x.1 == *p);
        let target = pk.selected.clone().unwrap_or_else(|| pk.path.clone());
        let ready = !by_file || is_file(&target);
        let (closed, _) = window(ctx, &pal, "dlg-picker", pk.opened, 780.0, title, |ui| {
            let w = ui.available_width();
            // Путь и фильтр.
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let up = pk.path.parent().map(Path::to_path_buf);
                if icon_button(ui, &pal, glyph::UP, "На уровень выше (←)", up.is_some()).clicked() {
                    go = up;
                }
                let aw = ui.available_width() - 208.0;
                field(ui, &pal, "pick-addr", &mut pk.addr, "Путь к папке", aw, &mut false);
                ui.add_space(8.0);
                field(ui, &pal, "pick-filter", &mut pk.filter, "Найти здесь", 200.0, &mut false);
            });
            ui.add_space(12.0);
            let (area, _) = ui.allocate_exact_size(vec2(w, LIST_H), Sense::hover());
            let side = Rect::from_min_size(area.min, vec2(206.0, LIST_H));
            let list = Rect::from_min_max(pos2(side.right() + 12.0, area.top()), area.max);
            let mut sui = ui.new_child(UiBuilder::new().max_rect(side).id_salt("pick-side"));
            ScrollArea::vertical().id_salt("pick-side").auto_shrink(false).show(&mut sui, |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                let mut item = |ui: &mut Ui, i: usize, name: &str, path: &Path| {
                    let (_, col, g) = self.folder_look(path);
                    let active = crate::app::same_path_text(path, &pk.path);
                    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 31.0), Sense::click());
                    let resp = resp.say_on(Wt::ListBoxOption, active, name);
                    let fill = if active { pal.selection } else { hover_fill(ui, Id::new(("pick-place", i)), resp.hovered(), &pal) };
                    ui.painter().rect_filled(r, rad(8), fill);
                    sidebar_tile(ui.painter(), Rect::from_center_size(pos2(r.left() + 18.0, r.center().y), vec2(22.0, 22.0)), col, g);
                    let t = elided(ui.painter(), name, FontId::proportional(13.5), pal.text, r.width() - 46.0);
                    ui.painter().galley(pos2(r.left() + 38.0, r.center().y - t.size().y / 2.0), t, pal.text);
                    if resp.on_hover_text(path.display().to_string()).clicked() {
                        go = Some(path.to_path_buf());
                    }
                };
                let mut n = 0;
                if let Some(h) = dirs::home_dir() {
                    item(ui, n, &self.folder_title(&h), &h);
                }
                for d in &self.drives {
                    n += 1;
                    item(ui, n, &d.title(), &d.path);
                }
                for (name, _, _, path) in self.destinations() {
                    n += 1;
                    item(ui, n, &name, &path);
                }
            });

            ui.painter().rect(list, rad(10), pal.content, Stroke::new(1.0, pal.card_border), StrokeKind::Inside);
            let mut lui = ui.new_child(UiBuilder::new().max_rect(list.shrink(6.0)).id_salt("pick-list"));
            let ui2 = &mut lui;
            if let Some(name) = pk.naming.as_mut() {
                ui2.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let fw = ui.available_width() - 100.0;
                    field(ui, &pal, "pick-new", name, "Имя новой папки", fw, &mut pk.focus);
                    ui.add_space(8.0);
                    create = text_button(ui, &pal, None, "Создать", false, true).clicked();
                });
                ui2.add_space(6.0);
            }
            let note = |ui: &Ui, t: &str| {
                ui.painter().text(list.center(), Align2::CENTER_CENTER, t, FontId::proportional(13.0), pal.text_faint);
            };
            match &pk.items {
                None => note(ui2, "Загрузка…"),
                Some(Err(e)) => note(ui2, e),
                Some(Ok(_)) if shown.is_empty() => note(
                    ui2,
                    if !pk.filter.is_empty() {
                        "Ничего не найдено"
                    } else if by_file {
                        "Подходящих файлов нет"
                    } else {
                        "Вложенных папок нет"
                    },
                ),
                Some(Ok(_)) => {
                    ui2.spacing_mut().item_spacing.y = 0.0;
                    let mut area = ScrollArea::vertical().id_salt(("pick-list", &pk.path)).auto_shrink(false);
                    if let Some(i) = reveal {
                        let h = ui2.available_height();
                        area = area.vertical_scroll_offset((i as f32 * LINE_H - h / 2.0).max(0.0));
                    }
                    area.show_rows(ui2, LINE_H, shown.len(), |ui, range| {
                        for (name, path, file) in &shown[range] {
                            let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), LINE_H), Sense::click());
                            let on = pk.selected.as_ref() == Some(path);
                            let resp = resp.say_on(Wt::ListBoxOption, on, format!("{} {name}", if *file { "Файл" } else { "Папка" }));
                            let fill = if on { pal.selection } else { hover_fill(ui, Id::new(("pick", path)), resp.hovered(), &pal) };
                            let p = ui.painter();
                            p.rect_filled(r.shrink2(vec2(0.0, 1.0)), rad(7), fill);
                            let ic = Rect::from_center_size(pos2(r.left() + 20.0, r.center().y), vec2(20.0, 20.0));
                            if *file {
                                let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
                                paint_entry_icon(p, ic, FileKind::from_ext(&ext), &ext, false);
                            } else {
                                self.folder_icon(p, ic, path);
                            }
                            let t = elided(p, name, FontId::proportional(14.0), pal.text, r.width() - 80.0);
                            p.galley(pos2(r.left() + 40.0, r.center().y - t.size().y / 2.0), t, pal.text);
                            if *file {
                                if resp.double_clicked() {
                                    choose = Some(path.clone());
                                } else if resp.clicked() {
                                    pk.selected = Some(path.clone());
                                }
                                continue;
                            }
                            // Стрелка справа сразу заходит внутрь — двойной щелчок не обязателен.
                            let ar = Rect::from_min_max(pos2(r.right() - 34.0, r.top()), r.max);
                            let into = ui.interact(ar, Id::new(("pick-into", path)), reach::TAP).say(Wt::Button, "Открыть папку");
                            if resp.hovered() || into.hovered() {
                                let col = if into.hovered() { pal.text } else { pal.text_faint };
                                paint_glyph(ui.painter(), ar.center(), glyph::CHEVRON_RIGHT, 11.0, col);
                            }
                            if into.on_hover_text("Открыть папку").clicked() || resp.double_clicked() {
                                go = Some(path.clone());
                            } else if resp.clicked() {
                                pk.selected = if on { None } else { Some(path.clone()) };
                            }
                        }
                    });
                }
            }

            // Низ: новая папка слева, выбор справа.
            ui.add_space(18.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if !by_file && text_button(ui, &pal, Some(glyph::NEW_FOLDER), "Новая папка", false, false).clicked() {
                    pk.naming = Some("Новая папка".into());
                    pk.focus = true;
                }
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    let label = if ready {
                        format!("Выбрать «{}»", short(&self.folder_title(&target), 26))
                    } else {
                        "Выберите файл".into()
                    };
                    let b = ui.add_enabled_ui(ready, |ui| text_button(ui, &pal, None, &label, false, true)).inner;
                    if ready && b.clicked() {
                        choose = Some(target.clone());
                    }
                    close = ui.add(plain_button("Отмена", &pal)).clicked();
                });
            });
        });

        if k.esc && pk.naming.take().is_none() {
            if pk.filter.is_empty() { close = true } else { pk.filter.clear() }
        }
        if k.enter {
            let focus = ctx.memory(|m| m.focused());
            if pk.naming.is_some() && focus == Some(name_id) {
                create = true;
            } else if focus == Some(addr_id) {
                let p = PathBuf::from(pk.addr.trim().trim_matches('"'));
                if p.is_dir() { go = Some(p) } else { self.toast("Такой папки нет", true) }
            } else if focus == Some(filter_id) && !pk.filter.trim().is_empty() {
                match pk.selected.clone().or_else(|| shown.first().map(|x| x.1.clone())) {
                    Some(p) if is_file(&p) => choose = Some(p),
                    p => go = p,
                }
            } else if ready {
                choose = Some(target);
            } else if target != pk.path {
                go = Some(target);
            }
            ctx.memory_mut(|m| {
                if let Some(f) = focus {
                    m.surrender_focus(f);
                }
            });
        }
        if create && let Some(name) = &pk.naming {
            match crate::ops::create_named_folder(&pk.path, name.trim()) {
                Ok(p) => {
                    pk.naming = None;
                    pk.filter.clear();
                    actions.push(Action::Refresh);
                    self.picker_load(&mut pk);
                    pk.selected = Some(p);
                }
                Err(e) => self.toast(e, true),
            }
        }
        if let Some(p) = choose {
            if p.is_dir() || (by_file && p.is_file()) {
                actions.push(Action::Picked(pk.purpose, p));
                return;
            }
            self.toast("Этого больше нет на месте", true);
        }
        if close || closed {
            return;
        }
        if let Some(p) = go {
            self.picker_go(&mut pk, p);
        }
        self.picker = Some(pk);
    }

    pub(super) fn props_ui(
        &self,
        ctx: &egui::Context,
        opened: Instant,
        e: &Entry,
        attrs: &mut Attrs,
        actions: &mut Vec<Action>,
    ) -> ((bool, bool), bool) {
        let pal = self.pal;
        let mut done = false;
        let r = window(ctx, &pal, "dlg-props", opened, 480.0, "Свойства", |ui| {
            let (head, _) = ui.allocate_exact_size(vec2(ui.available_width(), 72.0), Sense::hover());
            let pic = Rect::from_min_size(head.min, vec2(72.0, 72.0));
            let tex = crate::thumbs::source_for(e).and_then(|s| self.thumbs.borrow_mut().get(e, 160, s));
            if let Some((t, _)) = tex {
                let s = t.size_vec2();
                let rr = Rect::from_center_size(pic.center(), s * (64.0 / s.x.max(s.y)));
                ui.painter().image(t.id(), rr, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            } else {
                paint_entry_icon(ui.painter(), pic.shrink(2.0), e.kind, &e.ext, true);
            }
            let name = if e.is_dir { self.folder_title(&e.path) } else { e.name.clone() };
            let tw = head.width() - 90.0;
            let g = elided(ui.painter(), &name, semibold(17.0), pal.text, tw);
            ui.painter().galley(pos2(pic.right() + 16.0, head.top() + 14.0), g, pal.text);
            let k = e.kind_label();
            ui.painter().text(
                pos2(pic.right() + 16.0, head.top() + 40.0),
                Align2::LEFT_TOP,
                if e.is_link { format!("{k}, ссылка") } else { k },
                FontId::proportional(13.0),
                pal.text_dim,
            );
            ui.add_space(14.0);
            let mut rows: Vec<(&str, String)> = Vec::new();
            if e.is_dir {
                match self.folder_sizes.get(&e.path) {
                    Some(Some((bytes, files))) => {
                        rows.push(("Размер", fs_model::exact_size(*bytes)));
                        rows.push(("Файлов внутри", fs_model::format_count(*files as usize)));
                    }
                    _ => rows.push(("Размер", "Считаем…".into())),
                }
            } else {
                rows.push(("Размер", fs_model::exact_size(e.size)));
            }
            if let Some(d) = e.path.parent() {
                rows.push(("Расположение", d.display().to_string()));
            }
            rows.extend(e.created.map(|t| ("Создан", format_time(t))));
            rows.extend(e.modified.map(|t| ("Изменён", format_time(t))));
            for (i, (key, v)) in rows.iter().enumerate() {
                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::click());
                let resp = resp.say(Wt::Button, format!("{key}: {v}. Скопировать"));
                let p = ui.painter();
                p.rect_filled(r.expand2(vec2(8.0, 0.0)), rad(7), hover_fill(ui, resp.id, resp.hovered(), &pal));
                p.text(pos2(r.left(), r.center().y), Align2::LEFT_CENTER, *key, FontId::proportional(13.0), pal.text_dim);
                let g = elided(p, v, FontId::proportional(13.0), pal.text, r.width() - 130.0);
                p.galley(pos2(r.right() - g.size().x, r.center().y - g.size().y / 2.0), g, pal.text);
                if i + 1 < rows.len() {
                    p.line_segment([r.left_bottom(), r.right_bottom()], Stroke::new(1.0, pal.card_border));
                }
                if resp.on_hover_text(format!("{v}\nЩёлкните, чтобы скопировать")).clicked() {
                    actions.push(Action::CopyText(v.clone()));
                }
            }
            ui.add_space(14.0);
            let mut next = *attrs;
            settings_group(ui, &pal, "Атрибуты", |ui| {
                if !e.is_dir {
                    settings_row(ui, &pal, "Только чтение", "", |ui| next.read_only ^= toggle(ui, &pal, attrs.read_only));
                }
                settings_row(ui, &pal, "Скрытый", "", |ui| next.hidden ^= toggle(ui, &pal, attrs.hidden));
            });
            if next != *attrs {
                match platform::set_attrs(&e.path, next) {
                    Ok(()) => {
                        *attrs = next;
                        actions.push(Action::Refresh);
                    }
                    Err(m) => actions.push(Action::Say(m)),
                }
            }
            let (ok, more) = footer(ui, &pal, "Готово", true, "Всё в Windows…");
            done = ok || more;
            if more {
                actions.push(Action::SystemProperties(e.path.clone()));
            }
        });
        (r, done)
    }
}

impl Picker {
    pub fn new(purpose: PickFor) -> Picker {
        Picker {
            purpose,
            path: PathBuf::new(),
            items: None,
            files: Vec::new(),
            selected: None,
            filter: String::new(),
            addr: String::new(),
            naming: None,
            focus: false,
            opened: Instant::now(),
        }
    }
}
