//! Боковая панель: сверху быстрый доступ и метки, снизу дерево папок. Каждая часть прокручивается
//! сама, поэтому дерево может следовать за текущей папкой и не сдвигать быстрый доступ.

use super::*;
use crate::app::TreeRow;

const DRIVE_H: f32 = 46.0;
/// Больше строк дерево не показывает: раскрыть столько веток вручную почти невозможно.
const TREE_LIMIT: usize = 5000;

impl App {
    pub(super) fn sidebar(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let full = ui.available_rect_before_wrap();
        // Занимаем всю панель: иначе она сожмётся до ширины содержимого.
        ui.allocate_rect(full, Sense::hover());
        let tree_closed = self.section_closed("Компьютер");
        let head = 32.0;
        let gap = 9.0;
        let room = (full.height() - gap).max(100.0);
        // Верхняя часть занимает не больше своей доли и не больше, чем ей нужно.
        let need = ui.data(|d| d.get_temp::<f32>(Id::new("side-top-h"))).unwrap_or(room * 0.5);
        let limit = if tree_closed { room - head } else { room * self.settings.side_split.clamp(0.15, 0.8) };
        let top_h = need.min(limit).max(60.0);
        let top = Rect::from_min_size(full.min, vec2(full.width(), top_h));
        let mut tui = ui.new_child(UiBuilder::new().max_rect(top).id_salt("side-top"));
        self.side_places(&mut tui, top_h, actions);

        // Граница между частями: её можно двигать, двойной щелчок возвращает как было.
        let line = Rect::from_min_size(pos2(full.left(), top.bottom()), vec2(full.width(), gap));
        let grip = ui.interact(line, Id::new("side-split"), if tree_closed { Sense::hover() } else { Sense::CLICK | Sense::DRAG });
        let hot = !tree_closed && (grip.hovered() || grip.dragged());
        if hot {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
        }
        if grip.dragged()
            && let Some(p) = grip.interact_pointer_pos()
        {
            self.settings.side_split = ((p.y - full.top()) / room).clamp(0.15, 0.8);
        }
        if grip.double_clicked() {
            self.settings.side_split = 0.5;
        }
        let k = anim::flag(ui.ctx(), Id::new("side-split-hv"), hot, 0.12);
        ui.painter().line_segment(
            [pos2(full.left(), line.center().y), pos2(full.right(), line.center().y)],
            Stroke::new(1.0 + k, mix(self.pal.divider, self.pal.accent, k)),
        );

        let bottom = Rect::from_min_max(pos2(full.left(), line.bottom()), full.max);
        let mut bui = ui.new_child(UiBuilder::new().max_rect(bottom).id_salt("side-tree"));
        self.side_tree(&mut bui, tree_closed, actions);
        if let Some(p) = ui.data_mut(|d| d.remove_temp::<PathBuf>(Id::new("tree-toggle"))) {
            actions.push(Action::ToggleTree(p));
        }
    }

    fn section_closed(&self, name: &str) -> bool {
        self.settings.side_closed.iter().any(|x| x == name)
    }

    /// Быстрый доступ, закреплённые, метки.
    fn side_places(&mut self, ui: &mut Ui, height: f32, actions: &mut Vec<Action>) {
        let pal = self.pal;
        let t = self.tab();
        let cur = t.path.clone();
        let home = t.is_home();
        let colors = QUICK_COLORS;
        let show = self.settings.look.shown("counts");
        let home_label =
            dirs::home_dir().and_then(|h| h.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_else(|| "Личная папка".into());
        let mut active_rect: Option<Rect> = None;
        let mut zones = Vec::new();
        let out = ScrollArea::vertical().id_salt("side-places").auto_shrink([false, true]).max_height(height).show(ui, |ui| {
            let origin = ui.min_rect().top();
            ui.spacing_mut().item_spacing.y = 1.0;
            let hl = ui.painter().add(Shape::Noop);
            reach::zone(ui.ctx(), "places", ui.clip_rect(), Id::new("home"));
            let resp = self
                .side_item(ui, Id::new("home"), "Главная", None, home, None, |p, r| place_tile(p, &pal, r, colors[0], glyph::HOME));
            if home {
                active_rect = Some(resp.rect);
            }
            if resp.clicked() {
                actions.push(Action::Home);
            }
            if self.section(ui, "Быстрый доступ", false, actions).0 {
                for (i, (name, g, path)) in self.quick.iter().enumerate() {
                    let label = if i == 0 && *name == "Главная" { home_label.as_str() } else { name };
                    let col = colors[(i + 1).min(colors.len() - 1)];
                    let active = !home && cur == *path;
                    let count = self.counts.get(path).copied().filter(|c| *c > 0 && show);
                    let resp =
                        self.side_item(ui, Id::new(("quick", i)), label, count, active, Some(path), |p, r| place_tile(p, &pal, r, col, *g));
                    if active {
                        active_rect = Some(resp.rect);
                    }
                    zones.push((resp.rect, path.clone()));
                    side_actions(&resp, &pal, path, false, false, actions);
                }
                let bin = PathBuf::from(crate::search::BIN);
                let active = !home && cur == bin;
                let resp = self.side_item(ui, Id::new("side-bin"), "Корзина", None, active, Some(&bin), |p, r| {
                    place_tile(p, &pal, r, Color32::from_rgb(0x64, 0x74, 0x8B), glyph::DELETE)
                });
                if active {
                    active_rect = Some(resp.rect);
                }
                zones.push((resp.rect, bin));
                if resp.clicked() {
                    actions.push(Action::OpenBin);
                }
                with_context_menu(&resp, &pal, |ui| {
                    if menu_item_ex(ui, &pal, Some(glyph::CHEVRON_RIGHT), "Открыть", "", true, true, None) {
                        actions.push(Action::OpenBin);
                    }
                    if menu_item(ui, &pal, Some(glyph::DELETE), "Очистить корзину", "", true) {
                        actions.push(Action::EmptyBin);
                    }
                });
            }
            if !self.settings.pinned.is_empty() && self.section(ui, "Закреплённые", false, actions).0 {
                for (i, path) in self.settings.pinned.iter().enumerate() {
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string());
                    let active = cur == *path;
                    let count = self.counts.get(path).copied().filter(|c| *c > 0 && show);
                    let resp = self.side_item(ui, Id::new(("pinned", i)), &name, count, active, Some(path), |p, r| {
                        place_tile(p, &pal, r, Color32::from_rgb(0x4F, 0x46, 0xE5), glyph::PIN)
                    });
                    if active {
                        active_rect = Some(resp.rect);
                    }
                    zones.push((resp.rect, path.clone()));
                    let resp = resp.on_hover_text(path.display().to_string());
                    side_actions(&resp, &pal, path, true, false, actions);
                }
            }
            let labels = &self.settings.labels;
            if !labels.is_empty() || self.tab().is_folder() {
                let add_path = self.tab().is_folder().then(|| cur.clone()).filter(|c| self.label_for(c).is_none());
                let (open, add) = self.section(ui, "Метки", add_path.is_some(), actions);
                if add && let Some(p) = add_path {
                    actions.push(Action::AddLabel { path: p, color: (labels.len() % LABEL_COLORS.len()) as u8 });
                }
                for (i, l) in labels.iter().enumerate().filter(|_| open) {
                    let active = !home && crate::app::same_path_text(&cur, &l.path);
                    let count = self.counts.get(&l.path).copied().filter(|c| *c > 0 && show);
                    let col = label_color(l.color);
                    let resp = self.side_item(ui, Id::new(("label", i)), &l.title(), count, active, Some(&l.path), |p, r| {
                        p.rect_filled(r.shrink(2.0), rad(6), col.gamma_multiply(0.22));
                        p.circle_filled(r.center(), 5.0, col);
                    });
                    if active {
                        active_rect = Some(resp.rect);
                    }
                    zones.push((resp.rect, l.path.clone()));
                    let resp = resp.on_hover_text(l.path.display().to_string());
                    self.label_menu(&resp, i, actions);
                }
            }
            if let Some(r) = active_rect {
                highlight(ui, hl, Id::new("side-hl"), r, origin, &pal);
            }
        });
        ui.data_mut(|d| d.insert_temp(Id::new("side-top-h"), out.content_size.y));
        let clip = out.inner_rect;
        self.drop_zones.extend(zones.into_iter().filter(|z| clip.intersects(z.0)).map(|(r, p)| (r.intersect(clip), p)));
    }

    fn label_menu(&self, resp: &Response, i: usize, actions: &mut Vec<Action>) {
        let pal = self.pal;
        let l = &self.settings.labels[i];
        if resp.clicked() {
            actions.push(Action::OpenLabel { index: i, new_tab: false });
        }
        if resp.middle_clicked() {
            actions.push(Action::OpenLabel { index: i, new_tab: true });
        }
        with_context_menu(resp, &pal, |ui| {
            if menu_item_ex(ui, &pal, Some(glyph::CHEVRON_RIGHT), "Открыть", "", true, true, None) {
                actions.push(Action::OpenLabel { index: i, new_tab: false });
            }
            if menu_item(ui, &pal, Some(glyph::NEW_TAB), "Открыть в новой вкладке", "", true) {
                actions.push(Action::OpenLabel { index: i, new_tab: true });
            }
            if menu_item(ui, &pal, Some(glyph::PASTE), "Вставить сюда", "", self.has_clipboard()) {
                actions.push(Action::Paste(Some(l.path.clone())));
            }
            menu_sep(ui, &pal);
            submenu(ui, &pal, Some(glyph::STAR), "Цвет", true, |ui| {
                color_items(ui, &pal, Some(l.color), |c| actions.push(Action::LabelColor(i, c)));
            });
            if menu_item(ui, &pal, Some(glyph::CLOSE), "Убрать из меток", "", true) {
                actions.push(Action::RemoveLabel(i));
            }
        });
    }

    /// Заголовок раздела: щелчок сворачивает. Возвращает (раскрыт, нажат плюс).
    fn section(&self, ui: &mut Ui, name: &str, can_add: bool, actions: &mut Vec<Action>) -> (bool, bool) {
        let pal = self.pal;
        let open = !self.section_closed(name);
        ui.add_space(6.0);
        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::click());
        let resp = resp.say(Wt::Button, format!("{name}, {}", if open { "раскрыт" } else { "свёрнут" }));
        section_title(ui, &pal, r, &resp, name, open);
        let mut add = false;
        if can_add {
            add = tool(ui, &pal, r, 0, "sec-add", "Сделать текущую папку меткой", |p, c, col| {
                paint_glyph(p, c, glyph::ADD, 11.0, col)
            });
        }
        if resp.clicked() && !add {
            actions.push(Action::ToggleSection(name.to_string()));
        }
        (open, add)
    }

    fn side_tree(&mut self, ui: &mut Ui, closed: bool, actions: &mut Vec<Action>) {
        let pal = self.pal;
        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::click());
        let resp = resp.say(Wt::Button, format!("Компьютер, {}", if closed { "свёрнут" } else { "раскрыт" }));
        section_title(ui, &pal, r, &resp, "Компьютер", !closed);
        let mut on_tool = false;
        if !closed {
            if tool(ui, &pal, r, 0, "t-find", "Найти среди раскрытых папок", |p, c, col| {
                paint_glyph(p, c, glyph::SEARCH, 12.0, col)
            }) {
                on_tool = true;
                self.tree_filter = if self.tree_filter.is_some() { None } else { Some(String::new()) };
                if self.tree_filter.is_some() {
                    ui.memory_mut(|m| m.request_focus(Id::new("tree-filter")));
                }
            }
            if tool(ui, &pal, r, 1, "t-loc", "Показать текущую папку", |p, c, col| {
                p.circle_stroke(c, 5.0, Stroke::new(1.3, col));
                p.circle_filled(c, 1.8, col);
            }) {
                on_tool = true;
                actions.push(Action::TreeLocate);
            }
            if tool(ui, &pal, r, 2, "t-fold", "Свернуть всё", |p, c, col| {
                for s in [-1.0, 1.0] {
                    let pts = [vec2(-4.0, 5.0 * s), vec2(0.0, 1.5 * s), vec2(4.0, 5.0 * s)].map(|v| c + v);
                    p.add(Shape::line(pts.to_vec(), Stroke::new(1.3, col)));
                }
            }) {
                on_tool = true;
                actions.push(Action::TreeCollapse);
            }
        }
        if resp.clicked() && !on_tool {
            actions.push(Action::ToggleSection("Компьютер".into()));
        }
        if closed {
            return;
        }
        if let Some(mut q) = self.tree_filter.take() {
            ui.add_space(4.0);
            let (fr, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
            ui.painter().rect(fr, rad(8), pal.field, Stroke::new(1.0, pal.border), StrokeKind::Inside);
            let te = ui.put(
                fr.shrink2(vec2(10.0, 0.0)),
                TextEdit::singleline(&mut q)
                    .id(Id::new("tree-filter"))
                    .hint_text("Имя папки")
                    .frame(Frame::NONE)
                    .vertical_align(Align::Center)
                    .desired_width(f32::INFINITY),
            );
            let esc = te.lost_focus() && ui.input(|i| i.key_pressed(Key::Escape));
            self.tree_filter = (!esc).then_some(q);
        }
        ui.add_space(3.0);

        let cur = self.tab().path.clone();
        let height = ui.available_height();
        let mut zones = Vec::new();
        let mut found: Option<Rect> = None;
        // При смене плотности старое смещение прокрутки указывает на другую папку.
        let mode_id = ui.make_persistent_id("tree-mode");
        let changed = ui.data_mut(|d| {
            let previous = d.get_temp::<Interface>(mode_id);
            d.insert_temp(mode_id, pal.interface);
            previous.is_some_and(|mode| mode != pal.interface)
        });
        let focus = self.tree_focus.as_ref().map(|f| f.0.clone()).or_else(|| changed.then(|| cur.clone()));
        {
            let rows = self.tree_rows(TREE_LIMIT);
            // С клавиатуры и для диктора дерево — один элемент, внутри ходят стрелками.
            let tid = Id::new("tree-list");
            let area = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), height));
            let mut tree = ui.new_child(
                UiBuilder::new()
                    .id(tid)
                    .max_rect(area)
                    .sense(Sense::focusable_noninteractive())
                    .accessibility_role(egui::accesskit::Role::Tree)
                    .accessibility_label("Папки компьютера"),
            );
            let ui = &mut tree;
            reach::zone(ui.ctx(), "tree", area, tid);
            let in_tree = ui.memory(|m| m.has_focus(tid));
            ui.memory_mut(|m| m.set_focus_lock_filter(tid, egui::EventFilter { escape: false, ..reach::HOLD }));
            let mem = tid.with("at");
            let was = ui.data(|d| d.get_temp::<PathBuf>(mem)).unwrap_or_else(|| cur.clone());
            let find = |p: &Path| rows.iter().position(|r| r.path == p);
            let mut at = find(&was).or_else(|| find(&cur)).unwrap_or(0);
            let mut moved = false;
            if in_tree && !rows.is_empty() {
                let none = egui::Modifiers::NONE;
                let key = |k| ui.input_mut(|i| i.consume_key(none, k));
                let before = at;
                let row = &rows[at];
                let toggle = || ui.data_mut(|d| d.insert_temp(Id::new("tree-toggle"), row.path.to_path_buf()));
                if key(Key::ArrowDown) {
                    at = (at + 1).min(rows.len() - 1);
                } else if key(Key::ArrowUp) {
                    at = at.saturating_sub(1);
                } else if key(Key::Home) {
                    at = 0;
                } else if key(Key::End) {
                    at = rows.len() - 1;
                } else if key(Key::ArrowRight) && row.has_children != Some(false) {
                    if row.open { at = (at + 1).min(rows.len() - 1) } else { _ = toggle() }
                } else if key(Key::ArrowLeft) {
                    if row.open {
                        _ = toggle();
                    } else if let Some(i) = rows[..at].iter().rposition(|r| r.depth < row.depth) {
                        at = i;
                    }
                } else if key(Key::Enter) || key(Key::Space) {
                    actions.push(Action::Navigate(row.path.to_path_buf()));
                }
                moved = at != before;
                ui.data_mut(|d| d.insert_temp(mem, rows[at].path.to_path_buf()));
                let id = Id::new(("tree", rows[at].path)).accesskit_id();
                ui.ctx().accesskit_node_builder(tid, |n| n.set_active_descendant(id));
            }
            let h = |r: &TreeRow| if r.drive.is_some() { DRIVE_H } else { pal.interface.navigation().tree };
            let total: f32 = rows.iter().map(h).sum();
            let out = ScrollArea::vertical().id_salt("side-tree").auto_shrink(false).max_height(height).show_viewport(ui, |ui, view| {
                let w = ui.available_width();
                let origin = ui.max_rect().min;
                ui.set_height(total);
                let hl = ui.painter().add(Shape::Noop);
                let mut y = 0.0;
                for (i, row) in rows.iter().enumerate() {
                    let rh = h(row);
                    let rect = Rect::from_min_size(origin + vec2(0.0, y), vec2(w, rh));
                    let active = *row.path == *cur;
                    if active {
                        highlight(ui, hl, Id::new("tree-hl"), rect.shrink2(vec2(0.0, 0.5)), origin.y, &pal);
                    }
                    if focus.as_deref() == Some(row.path) {
                        found = Some(Rect::from_min_size(pos2(0.0, y), rect.size()));
                    }
                    if moved && i == at {
                        ui.scroll_to_rect(rect.expand(4.0), None);
                    }
                    y += rh;
                    // Рисуем только то, что видно: тысяча папок не тормозит панель.
                    if y < view.top() || y - rh > view.bottom() {
                        continue;
                    }
                    let resp = self.tree_item(ui, row, rect, active);
                    let open = (row.has_children != Some(false)).then_some(row.open);
                    let title = row.drive.map_or(row.name.to_string(), |d| self.drives[d].title());
                    reach::say_row(&resp, egui::accesskit::Role::TreeItem, active, &title, (i, rows.len()), Some((row.depth, open)));
                    if in_tree && i == at {
                        ui.painter().rect_stroke(rect.shrink2(vec2(1.0, 1.0)), rad(7), Stroke::new(2.0, pal.text), StrokeKind::Inside);
                    }
                    zones.push((rect, row.path.to_path_buf()));
                    let usb = row.drive.is_some_and(|i| self.drives[i].kind == DriveKind::Removable);
                    side_actions(&resp, &pal, row.path, self.settings.pinned.contains(&row.path.to_path_buf()), usb, actions);
                }
                // Перешли в папку — прокручиваем дерево к ней, если её строки не видно целиком.
                if let Some(f) = found {
                    let margin = (view.height() * 0.2).min(pal.interface.navigation().tree * 2.0);
                    if f.top() < view.top() + margin || f.bottom() > view.bottom() - margin {
                        ui.scroll_to_rect(f.translate(vec2(origin.x, origin.y)), Some(Align::Center));
                    }
                }
                if rows.iter().all(|r| r.drive.is_some()) && self.tree_filter.as_ref().is_some_and(|q| !q.trim().is_empty()) {
                    ui.painter().text(
                        origin + vec2(w / 2.0, y + 16.0),
                        Align2::CENTER_TOP,
                        "Среди раскрытых папок нет",
                        FontId::proportional(12.0),
                        pal.text_faint,
                    );
                }
            });
            let clip = out.inner_rect;
            zones.retain_mut(|(r, _)| {
                *r = r.intersect(clip);
                r.is_positive()
            });
        }
        self.drop_zones.extend(zones);
        // Ждём, пока подгрузятся ветки: до этого строка ещё может сместиться.
        if let Some((_, since)) = &self.tree_focus {
            let settled = found.is_some() && !self.tree_busy() && since.elapsed() > Duration::from_millis(60);
            if settled || since.elapsed() > Duration::from_secs(4) {
                self.tree_focus = None;
            } else {
                ui.ctx().request_repaint_after(Duration::from_millis(50));
            }
        }
    }

    /// Строка дерева: отступ по глубине, стрелка раскрытия (если есть подпапки), у дисков — полоса заполнения.
    fn tree_item(&self, ui: &mut Ui, row: &TreeRow, rect: Rect, active: bool) -> Response {
        let pal = self.pal;
        let id = Id::new(("tree", row.path));
        // Глубокие уровни сдвигаем меньше, чтобы имена оставались читаемыми.
        let deep = row.depth as f32;
        let indent = (deep.min(4.0) * 12.0 + (deep - 4.0).max(0.0) * 7.0).min(rect.width() - 110.0).max(0.0);
        let drive = row.drive.map(|i| &self.drives[i]);
        let line = if drive.is_some() { rect.top() + 15.0 } else { rect.center().y };
        let chev = Rect::from_center_size(pos2(rect.left() + 10.0 + indent, line), vec2(20.0, pal.interface.navigation().tree));
        let body = Rect::from_min_max(pos2(chev.right(), rect.top()), rect.max);
        let resp = ui.interact(body, id, reach::TAP);
        let chev_resp = ui.interact(chev, id.with("chev"), reach::TAP);
        let p = ui.painter();
        let back = rect.shrink2(vec2(0.0, 0.5));
        if !active {
            p.rect_filled(back, rad(7), hover_fill(ui, id, resp.hovered() || chev_resp.hovered(), &pal));
        }
        if self.drag.is_some() && ui.rect_contains_pointer(rect) {
            p.rect_stroke(back, rad(7), Stroke::new(1.5, pal.accent), StrokeKind::Inside);
        }
        let expandable = row.has_children != Some(false);
        let toggle = || ui.data_mut(|d| d.insert_temp(Id::new("tree-toggle"), row.path.to_path_buf()));
        if expandable {
            let k = anim::flag(ui.ctx(), id.with("rot"), row.open, 0.12);
            let rot = egui::emath::Rot2::from_angle(k * std::f32::consts::FRAC_PI_2);
            let pts = [vec2(-2.5, -4.5), vec2(2.5, 0.0), vec2(-2.5, 4.5)].map(|v| chev.center() + rot * v);
            p.add(Shape::line(pts.to_vec(), Stroke::new(1.5, if chev_resp.hovered() { pal.text } else { pal.text_faint })));
            if chev_resp.clicked() {
                toggle();
            }
        }
        let icon = Rect::from_center_size(pos2(body.left() + 11.0, line), vec2(18.0, 18.0));
        let x = icon.right() + 8.0;
        let mut cut = false;
        if let Some(d) = drive {
            paint_drive(p, icon.expand(1.0), is_system_drive(d), d.kind == DriveKind::Removable);
            let free = if d.total > 0 { format_size(d.free) } else { String::new() };
            let fr = p.text(pos2(rect.right() - 8.0, line), Align2::RIGHT_CENTER, free, FontId::proportional(11.5), pal.text_faint);
            let g = elided(p, &d.title(), FontId::proportional(14.0), pal.text, fr.left() - x - 8.0);
            p.galley(pos2(x, line - g.size().y / 2.0), g, pal.text);
            if d.total > 0 {
                let bar = Rect::from_min_max(pos2(x, rect.bottom() - 13.0), pos2(rect.right() - 8.0, rect.bottom() - 9.0));
                let used = d.used_fraction();
                p.rect_filled(bar, rad(2), pal.divider);
                let col = if used > 0.9 { pal.drive_bar_low } else { pal.drive_bar };
                p.rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * used, bar.height())), rad(2), col);
            }
        } else {
            self.folder_icon(p, icon, row.path);
            let g = elided(p, row.name, FontId::proportional(13.5), pal.text, rect.right() - x - 6.0);
            cut = g.elided;
            p.galley(pos2(x, line - g.size().y / 2.0), g, pal.text);
        }
        if resp.double_clicked() && expandable {
            toggle();
        }
        if let Some(d) = drive.filter(|d| d.total > 0) {
            return resp.on_hover_text(format!("Свободно {} из {}", format_size(d.free), format_size(d.total)));
        }
        if cut { resp.on_hover_text(row.name) } else { resp }
    }
}

/// Подсветка активного пункта плавно переезжает к выбранной строке (и не отстаёт при прокрутке).
fn highlight(ui: &Ui, slot: egui::layers::ShapeIdx, id: Id, r: Rect, origin: f32, pal: &Palette) {
    let y = origin + anim::value(ui.ctx(), id, r.top() - origin, 0.18);
    let hr = Rect::from_min_size(pos2(r.left(), y), r.size());
    let bar = Rect::from_center_size(
        pos2(hr.left() + 1.5, hr.center().y),
        vec2(3.0, if pal.interface == Interface::Pro { hr.height() - 4. } else { 15. }),
    );
    ui.painter().set(
        slot,
        Shape::Vec(vec![
            Shape::rect_filled(hr, rad(7), if pal.interface == Interface::Minimal { Color32::TRANSPARENT } else { pal.selection }),
            Shape::rect_filled(bar, rad(2), pal.accent),
        ]),
    );
}

fn section_title(ui: &Ui, pal: &Palette, r: Rect, resp: &Response, name: &str, open: bool) {
    let p = ui.painter();
    let col = if resp.hovered() { pal.text_dim } else { pal.text_faint };
    let t = p.text(pos2(r.left() + 10.0, r.center().y), Align2::LEFT_CENTER, name.to_uppercase(), semibold(11.0), col);
    // Стрелка видна у свёрнутого раздела и под курсором.
    let k = anim::flag(ui.ctx(), resp.id.with("rot"), open, 0.12);
    if resp.hovered() || !open {
        let rot = egui::emath::Rot2::from_angle(k * std::f32::consts::FRAC_PI_2);
        let c = pos2(t.right() + 12.0, r.center().y);
        let pts = [vec2(-2.0, -3.5), vec2(2.0, 0.0), vec2(-2.0, 3.5)].map(|v| c + rot * v);
        p.add(Shape::line(pts.to_vec(), Stroke::new(1.4, col)));
    }
}

/// Маленькая кнопка в заголовке раздела; `n` — место справа налево.
fn tool(ui: &Ui, pal: &Palette, row: Rect, n: usize, id: &str, tip: &str, paint: impl FnOnce(&Painter, egui::Pos2, Color32)) -> bool {
    let r = Rect::from_center_size(pos2(row.right() - 14.0 - n as f32 * 25.0, row.center().y), vec2(24.0, 24.0));
    let resp = ui.interact(r, Id::new(("side-tool", id)), Sense::click()).say(Wt::Button, tip);
    if resp.hovered() {
        ui.painter().rect_filled(r, rad(6), pal.hover);
    }
    paint(ui.painter(), r.center(), if resp.hovered() { pal.text } else { pal.text_faint });
    resp.on_hover_text(tip).clicked()
}

fn place_tile(p: &Painter, pal: &Palette, rect: Rect, color: Color32, g: char) {
    match pal.interface {
        Interface::Minimal => paint_glyph(p, rect.center(), g, 15., pal.text_dim),
        Interface::Pro => paint_glyph(p, rect.center(), g, 16., mix(color, pal.text, 0.35)),
        _ => sidebar_tile(p, rect, color, g),
    }
}
