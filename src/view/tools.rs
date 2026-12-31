//! Окна «Что занимает место» и «Одинаковые файлы», а также полка.

use std::sync::atomic::Ordering;

use super::dialogs::window;
use super::*;
use crate::app::{SHELF, Tool, ToolKind};
use crate::dupes::Group;
use crate::space::{Node, squarify};

const ROW: f32 = 34.0;

/// Цвета плиток карты: по типу файла, папки — своим цветом по порядку.
const MAP_COLORS: [Color32; 8] = [
    Color32::from_rgb(0x3B, 0x82, 0xF6),
    Color32::from_rgb(0x10, 0xB9, 0x81),
    Color32::from_rgb(0xF5, 0x9E, 0x0B),
    Color32::from_rgb(0xEC, 0x48, 0x99),
    Color32::from_rgb(0x8B, 0x5C, 0xF6),
    Color32::from_rgb(0x06, 0xB6, 0xD4),
    Color32::from_rgb(0xEF, 0x44, 0x44),
    Color32::from_rgb(0x84, 0xCC, 0x16),
];

fn checkbox(ui: &Ui, pal: &Palette, r: Rect, on: bool, hot: bool) {
    let p = ui.painter();
    let line = if on || hot { pal.accent } else { pal.text_faint };
    p.rect(r, rad(5), if on { pal.accent } else { Color32::TRANSPARENT }, Stroke::new(1.3, line), StrokeKind::Inside);
    if on {
        let c = r.center();
        let pts = [vec2(-3.6, 0.2), vec2(-1.0, 2.8), vec2(3.8, -2.8)].map(|v| c + v);
        p.add(Shape::line(pts.to_vec(), Stroke::new(1.8, pal.on_accent)));
    }
}

impl App {
    pub(super) fn cleanup_tab(&mut self,ui:&mut Ui,actions:&mut Vec<Action>){
        let Some(t)=self.tool.as_mut()else{return};
        let ToolKind::Map{pr,node,..}=&t.kind else{return};
        let last=pr.previous.lock().unwrap();
        ui.horizontal_wrapped(|ui|{
            ui.heading("Центр освобождения места");
            ui.label(short_mid(&t.root.display().to_string(),45)).on_hover_text(t.root.display().to_string());
            if ui.button("Скрыть").clicked(){actions.push(Action::HideTool);}
            if last.is_none()&&ui.button("Карта").clicked(){t.center=false;}
            if ui.button("Завершить").on_hover_text("Сбросить выбор и закрыть доступ помощника").clicked(){actions.push(Action::CloseTool);}
        });
        if ui.input_mut(|x|x.consume_key(egui::Modifiers::NONE,egui::Key::Escape)){actions.push(Action::HideTool);}
        ui.separator();
        if let Some(summary)=last.as_ref(){
            ui.heading(format!("Последний снимок · {}",summary.when));
            ui.label(format!("{} · файлов {} · пропущено {}",crate::fs_model::format_size(summary.bytes),summary.files,summary.skipped));
            ui.label("Полный обход не запускался. Для актуальных данных и выбора файлов обновите разбор.");
            if ui.button("Сканировать заново").clicked(){actions.push(Action::CloseTool);actions.push(Action::FreshCenter(t.root.clone()));}
            ScrollArea::vertical().show(ui,|ui|{for(p,size,_)in summary.entries.iter().take(100){
                ui.horizontal_wrapped(|ui|{ui.strong(crate::fs_model::format_size(*size));ui.label(p.display().to_string());});
            }});
        }else if let Some(n)=node&&let Some(c)=pr.center.lock().unwrap().as_mut(){
            c.workspace(ui,n,actions);
        }else{
            ui.spinner();
            ui.label(format!("Анализ · {} файлов · {}",pr.files.load(Ordering::Relaxed),crate::fs_model::format_size(pr.bytes.load(Ordering::Relaxed))));
            ui.ctx().request_repaint_after(Duration::from_millis(300));
        }
    }

    pub(super) fn tool_window(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let Some(mut t) = self.tool.take() else { return };
        let pal = self.pal;
        let title = match t.kind {
            ToolKind::Map { .. } if t.center => "Центр освобождения места",
            ToolKind::Map { .. } => "Что занимает место",
            ToolKind::Dupes { .. } => "Одинаковые файлы",
        };
        let h = (ctx.content_rect().height() - 250.0).clamp(260.0, 640.0);
        let mut done = false;
        let mut hide = false;
        let (closed, outside) = window(ctx, &pal, "tool", t.opened, 1000.0, title, |ui| match &t.kind {
            ToolKind::Map { .. } => {
                ui.horizontal_wrapped(|ui| {
                    if ui.button(if t.center { "Карта места" } else { "Центр освобождения места" }).clicked()
                    {
                        if let Some(r) = &mut t.cleanup {
                            r.pause();
                        }
                        if let ToolKind::Map { pr, .. } = &t.kind
                            && let Some(c) = pr.center.lock().unwrap().as_mut()
                        {
                            c.pause();
                        }
                        t.center = !t.center;
                    }
                    hide = ui.button("Скрыть").on_hover_text("Продолжить через Ctrl+K до выхода из Стрижа").clicked();
                    done = ui.button("Завершить разбор").on_hover_text("Остановить сканирование и забыть эту карту и сеанс").clicked();
                    let dir = t.cleanup.as_ref().filter(|r| !t.center && r.visible).map_or(&t.root, |r| &r.dir);
                    ui.label(RichText::new(short_mid(&dir.display().to_string(), 40)).small()).on_hover_text(dir.display().to_string());
                });
                if t.center
                    && let ToolKind::Map { pr, .. } = &t.kind
                {
                    if let Some(c) = pr.center.lock().unwrap().as_mut() {
                        ui.separator();
                        c.show(ui, (h - 42.).max(180.), actions);
                    } else {
                        self.scanning(ui, h - 32., format!("Анализ диска · {} файлов", pr.files.load(Ordering::Relaxed)), None);
                    }
                    return;
                }
                let reviewing = t.cleanup.as_ref().is_some_and(|r| r.visible);
                if self.space_map(ui, &mut t, h - 32.0, actions) {
                    // Navigating from the map should keep the scan. Sending a selection ends it.
                    if reviewing {
                        done = true;
                    } else {
                        hide = true;
                    }
                }
            }
            ToolKind::Dupes { .. } => done = self.dupes_list(ui, &mut t, h, actions),
        });
        // Пока открыт вопрос об удалении, Esc и щелчок мимо относятся к нему.
        let busy = self.confirm_delete.is_some() || self.dialog.is_some();
        if !t.center && (closed || outside || hide) && t.cleanup.as_ref().is_some_and(|r| r.empty()) {
            t.cleanup = None;
            if matches!(t.kind, ToolKind::Map { .. }) {
                done = true;
            }
        }
        self.tool = Some(t);
        if done {
            actions.push(Action::CloseTool);
        } else if (closed || outside || hide) && !busy {
            actions.push(Action::HideTool);
        }
    }

    fn scanning(&self, ui: &mut Ui, h: f32, text: String, part: Option<f32>) {
        let pal = self.pal;
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
        ui.painter().rect(r, rad(10), pal.content, Stroke::new(1.0, pal.card_border), StrokeKind::Inside);
        egui::Spinner::new()
            .size(28.0)
            .color(pal.accent)
            .paint_at(ui, Rect::from_center_size(r.center() - vec2(0.0, 20.0), vec2(28.0, 28.0)));
        ui.painter().text(r.center() + vec2(0.0, 22.0), Align2::CENTER_CENTER, text, FontId::proportional(14.0), pal.text_dim);
        if let Some(k) = part {
            let bar = Rect::from_center_size(r.center() + vec2(0.0, 48.0), vec2(260.0, 5.0));
            ui.painter().rect_filled(bar, rad(3), pal.divider);
            ui.painter().rect_filled(Rect::from_min_size(bar.min, vec2(260.0 * k.clamp(0.0, 1.0), 5.0)), rad(3), pal.accent);
        }
        ui.ctx().request_repaint_after(Duration::from_millis(100));
    }

    // ---------------- карта места ----------------

    fn space_map(&self, ui: &mut Ui, t: &mut Tool, h: f32, actions: &mut Vec<Action>) -> bool {
        let pal = self.pal;
        if let Some(review) = t.cleanup.as_mut().filter(|r| r.visible) {
            match review.show(ui, h) {
                crate::cleanup::Outcome::Back => {
                    if review.empty() {
                        t.cleanup = None;
                    } else {
                        review.pause();
                        review.visible = false;
                    }
                }
                crate::cleanup::Outcome::Trash(paths) => {
                    actions.push(Action::Reviewed(crate::cleanup::Plan::Files(paths)));
                    return true;
                }
                _ => {}
            }
            return false;
        }
        let ToolKind::Map { pr, node, trail } = &mut t.kind else { return false };
        let Some(root) = node else {
            let (b, f) = (pr.bytes.load(Ordering::Relaxed), pr.files.load(Ordering::Relaxed));
            self.scanning(ui, h, format!("Считаю: {} в {} файлах", format_size(b), fs_model::format_count(f)), None);
            return false;
        };
        // Папку могли удалить — поднимаемся до уцелевшей.
        while root.at(trail).is_none() {
            trail.pop();
        }
        let mut go: Option<usize> = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let names = std::iter::once(self.folder_title(&t.root)).chain(trail.iter().cloned()).collect::<Vec<_>>();
            let last = names.len() - 1;
            for (i, n) in names.iter().enumerate() {
                if i > 0 {
                    ui.label(RichText::new("›").color(pal.text_faint));
                }
                let col = if i == last { pal.text } else { pal.accent };
                let l = egui::Label::new(RichText::new(short_mid(n, 28)).size(14.0).color(col)).sense(Sense::click());
                if ui.add(l).clicked() && i < last {
                    go = Some(i);
                }
            }
        });
        if let Some(n) = go {
            trail.truncate(n);
        }
        let Some(cur) = root.at(trail) else { return false };
        let dir = trail.iter().fold(t.root.clone(), |p, n| p.join(n));
        ui.add_space(4.0);
        let files = plural(cur.files, "файл", "файла", "файлов");
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(format!("{} · {files}", format_size(cur.size))).size(13.0).color(pal.text_dim));
            if let Some(review) = &mut t.cleanup {
                if ui.button("Продолжить разбор").on_hover_text(review.dir.display().to_string()).clicked() {
                    review.visible = true;
                }
                if ui
                    .button(if review.dir == dir { "Новый разбор" } else { "Разобрать эту папку" })
                    .on_hover_text("Заменит прошлый сеанс. Для обновления размеров завершите карту и откройте заново.")
                    .clicked()
                {
                    t.cleanup = Some(crate::cleanup::Review::new(&dir, cur));
                }
            } else if ui.button("Разбор для GPT / Claude").clicked() {
                t.cleanup = Some(crate::cleanup::Review::new(&dir, cur));
            }
            if ui
                .button("Крупные файлы с подпапками")
                .on_hover_text("Новый разбор из индекса карты. Заменит текущий сеанс. До 60 файлов из 4096 крупнейших кандидатов.")
                .clicked()
            {
                t.cleanup = Some(crate::cleanup::Review::nested(&dir, &pr.candidates));
            }
        });
        ui.add_space(8.0);
        let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), h - 30.0), Sense::hover());
        if cur.size == 0 {
            ui.painter().rect(area, rad(10), pal.content, Stroke::new(1.0, pal.card_border), StrokeKind::Inside);
            ui.painter().text(
                area.center(),
                Align2::CENTER_CENTER,
                "Здесь ничего не занимает места",
                FontId::proportional(14.0),
                pal.text_faint,
            );
            return false;
        }
        let list_w = 300.0;
        let map = Rect::from_min_max(area.min, pos2(area.right() - list_w - 14.0, area.bottom()));
        let sizes: Vec<u64> = cur.kids.iter().map(|k| k.size).collect();
        let rects = squarify(&sizes, map);
        let mut enter = None;
        let mut close = false;
        let hot_id = Id::new("map-hot");
        let hot: Option<usize> = ui.data(|d| d.get_temp(hot_id)).flatten();
        let mut now_hot = None;
        let color = |i: usize, k: &Node| {
            let base = if k.is_dir {
                MAP_COLORS[i % MAP_COLORS.len()]
            } else if k.rest {
                Color32::from_gray(120)
            } else {
                let ext = Path::new(&k.name).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
                kind_color(FileKind::from_ext(&ext))
            };
            mix(pal.card, base, if k.is_dir { 0.62 } else { 0.38 })
        };
        for (i, (k, r)) in cur.kids.iter().zip(&rects).enumerate() {
            let r = r.shrink(1.0);
            if r.width() < 2.0 || r.height() < 2.0 {
                continue;
            }
            let resp = ui.interact(r, Id::new(("map", i, &k.name)), reach::TAP);
            if resp.hovered() {
                now_hot = Some(i);
            }
            let p = ui.painter().with_clip_rect(r);
            let fill = color(i, k);
            p.rect_filled(r, rad(5), if hot == Some(i) { mix(fill, pal.text, 0.18) } else { fill });
            if r.width() > 46.0 && r.height() > 20.0 {
                let w = r.width() - 12.0;
                let g = elided(&p, &k.name, semibold(12.5), pal.text, w);
                p.galley(r.min + vec2(6.0, 5.0), g, pal.text);
                if r.height() > 38.0 {
                    let dim = pal.text.gamma_multiply(0.8);
                    let g = elided(&p, &format_size(k.size), FontId::proportional(12.0), dim, w);
                    p.galley(r.min + vec2(6.0, 21.0), g, dim);
                }
            }
            let part = k.size as f64 / cur.size as f64 * 100.0;
            let tip = format!("{}\n{} · {part:.1} %", k.name, format_size(k.size));
            if self.map_actions(&resp.on_hover_text(tip), &dir, k, &mut enter, actions) {
                close = true;
            }
        }
        // Справа — то же списком: по нему проще читать имена и размеры.
        let list = Rect::from_min_max(pos2(area.right() - list_w, area.top()), area.max);
        let mut c = ui.new_child(UiBuilder::new().max_rect(list).id_salt("map-list"));
        let n = cur.kids.len();
        ScrollArea::vertical().id_salt(("map-scroll", trail.len())).auto_shrink(false).show_rows(&mut c, ROW, n, |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for i in range {
                let k = &cur.kids[i];
                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width() - 8.0, ROW), Sense::click());
                let resp = resp.say(Wt::Button, format!("{}, {}", k.name, format_size(k.size)));
                if resp.hovered() {
                    now_hot = Some(i);
                }
                let p = ui.painter();
                if hot == Some(i) {
                    p.rect_filled(r, rad(7), pal.hover);
                }
                let share = (k.size as f64 / cur.size as f64) as f32;
                let bar = Rect::from_min_size(pos2(r.left() + 8.0, r.bottom() - 5.0), vec2((r.width() - 16.0) * share, 2.5));
                p.rect_filled(bar, rad(1), color(i, k));
                let ic = Rect::from_center_size(pos2(r.left() + 18.0, r.center().y - 2.0), vec2(18.0, 18.0));
                if k.is_dir {
                    paint_folder(p, ic, false);
                } else {
                    let ext = Path::new(&k.name).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
                    paint_entry_icon(p, ic, FileKind::from_ext(&ext), &ext, false);
                }
                let at = pos2(r.right() - 8.0, r.center().y - 2.0);
                let s = p.text(at, Align2::RIGHT_CENTER, format_size(k.size), FontId::proportional(12.5), pal.text_dim);
                let g = elided(p, &k.name, FontId::proportional(13.5), pal.text, s.left() - ic.right() - 16.0);
                p.galley(pos2(ic.right() + 8.0, r.center().y - 2.0 - g.size().y / 2.0), g, pal.text);
                if self.map_actions(&resp, &dir, k, &mut enter, actions) {
                    close = true;
                }
            }
        });
        if now_hot != hot {
            ui.data_mut(|d| d.insert_temp(hot_id, now_hot));
            ui.ctx().request_repaint();
        }
        if let Some(n) = enter {
            trail.push(n);
        }
        close
    }

    /// Щелчок заходит в папку, правая кнопка — действия. true — окно пора закрыть.
    fn map_actions(&self, resp: &Response, dir: &Path, k: &Node, enter: &mut Option<String>, actions: &mut Vec<Action>) -> bool {
        let pal = self.pal;
        let mut close = false;
        if resp.clicked() && k.is_dir {
            *enter = Some(k.name.clone());
        }
        if k.rest {
            return false;
        }
        let path = dir.join(&k.name);
        with_context_menu(resp, &pal, |ui| {
            if k.is_dir && menu_item(ui, &pal, Some(glyph::NEW_TAB), "Открыть в новой вкладке", "", true) {
                actions.push(Action::OpenInNewTab(path.clone()));
                close = true;
            }
            if menu_item(ui, &pal, Some(glyph::FOLDER), "Показать в папке", "", true) {
                actions.push(Action::ShowInFolder(path.clone()));
                close = true;
            }
            menu_sep(ui, &pal);
            if menu_item(ui, &pal, Some(glyph::DELETE), "Удалить в корзину", "", true) {
                actions.push(Action::Delete { paths: vec![path.clone()], permanent: false });
            }
        });
        close
    }

    // ---------------- одинаковые файлы ----------------

    fn dupes_list(&self, ui: &mut Ui, t: &mut Tool, h: f32, actions: &mut Vec<Action>) -> bool {
        let pal = self.pal;
        let ToolKind::Dupes { pr, groups, marked, min } = &mut t.kind else { return false };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.label(RichText::new(format!("В «{}», файлы", self.folder_title(&t.root))).size(13.0).color(pal.text_dim));
            for (m, l) in [(0u64, "любые"), (100 << 10, "от 100 КБ"), (10 << 20, "от 10 МБ")] {
                if segment(ui, &pal, l, *min == m) && *min != m {
                    actions.push(Action::FindDuplicates { root: t.root.clone(), min: m });
                }
            }
        });
        ui.add_space(10.0);
        let Some(groups) = groups else {
            let (total, done) = (pr.total.load(Ordering::Relaxed), pr.done.load(Ordering::Relaxed));
            let text = if total > 0 {
                format!("Сравниваю содержимое: {} из {}", format_size(done), format_size(total))
            } else {
                format!("Просмотрено файлов: {}", fs_model::format_count(pr.seen.load(Ordering::Relaxed)))
            };
            self.scanning(ui, h, text, (total > 0).then(|| done as f32 / total as f32));
            return false;
        };
        let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), h - 84.0), Sense::hover());
        ui.painter().rect(area, rad(10), pal.content, Stroke::new(1.0, pal.card_border), StrokeKind::Inside);
        if groups.is_empty() {
            ui.painter().text(area.center(), Align2::CENTER_CENTER, "Одинаковых файлов нет", FontId::proportional(14.0), pal.text_faint);
            return false;
        }
        // Плоский список строк: заголовок группы и её файлы.
        let lines: Vec<(usize, Option<usize>)> = groups
            .iter()
            .enumerate()
            .flat_map(|(g, x)| std::iter::once((g, None)).chain((0..x.files.len()).map(move |f| (g, Some(f)))))
            .collect();
        let mut close = false;
        let mut c = ui.new_child(UiBuilder::new().max_rect(area.shrink(8.0)).id_salt("dupes-list"));
        ScrollArea::vertical().id_salt("dupes").auto_shrink(false).show_rows(&mut c, ROW, lines.len(), |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (g, f) in &lines[range] {
                let group = &groups[*g];
                let (r, resp) =
                    ui.allocate_exact_size(vec2(ui.available_width() - 8.0, ROW), if f.is_some() { Sense::click() } else { reach::TAP });
                let resp = match f {
                    Some(f) => resp.say(Wt::Button, group.files[*f].path.display().to_string()),
                    None => resp,
                };
                let Some(f) = f else {
                    let name = group.files[0].path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let text = format!("{} · лишнее {}", plural(group.files.len(), "файл", "файла", "файлов"), format_size(group.waste()));
                    let p = ui.painter();
                    let s = p.text(
                        pos2(r.right() - 8.0, r.center().y + 3.0),
                        Align2::RIGHT_CENTER,
                        text,
                        FontId::proportional(12.5),
                        pal.text_dim,
                    );
                    let gl = elided(p, &name, semibold(13.5), pal.text, s.left() - r.left() - 24.0);
                    p.galley(pos2(r.left() + 8.0, r.center().y + 3.0 - gl.size().y / 2.0), gl, pal.text);
                    continue;
                };
                if self.dupe_row(ui, r, &resp, group, *f, marked, actions) {
                    close = true;
                }
            }
        });
        ui.add_space(8.0);
        let note = "Автовыбор пропускает распознанные игры и программы. Перед удалением копии сверяются заново.";
        ui.label(RichText::new(note).size(12.0).color(pal.text_faint));
        ui.add_space(8.0);
        let waste: u64 = groups.iter().map(Group::waste).sum();
        let chosen: Vec<PathBuf> =
            groups.iter().flat_map(|g| &g.files).filter(|f| marked.contains(&f.path)).map(|f| f.path.clone()).collect();
        let bytes: u64 = groups.iter().map(|g| g.size * g.files.iter().filter(|f| marked.contains(&f.path)).count() as u64).sum();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if text_button(ui, &pal, Some(glyph::CHECK), "Отметить лишние", false, false)
                .on_hover_text("В каждой группе останется самый старый файл")
                .clicked()
            {
                *marked = groups.iter().flat_map(|g| g.automatic()).map(|f| f.path.clone()).collect();
            }
            if !marked.is_empty() && text_button(ui, &pal, None, "Снять отметки", false, false).clicked() {
                marked.clear();
            }
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                if chosen.is_empty() {
                    ui.label(RichText::new(format!("Объём повторов до {}", format_size(waste))).size(13.0).color(pal.text_dim));
                } else {
                    let l = format!("В корзину: {} · {}", chosen.len(), format_size(bytes));
                    if text_button(ui, &pal, Some(glyph::DELETE), &l, false, true).clicked() {
                        let mut pairs = Vec::new();
                        for g in groups.iter() {
                            if let Some(keep) = g.files.iter().find(|f| !marked.contains(&f.path)) {
                                pairs.extend(g.files.iter().filter(|f| marked.contains(&f.path)).map(|f| (f.clone(), keep.clone())));
                            }
                        }
                        if pairs.len() == chosen.len() {
                            actions.push(Action::Reviewed(crate::cleanup::Plan::Duplicates(pairs)));
                            marked.clear();
                        } else {
                            actions.push(Action::Say("В каждой группе должна остаться копия. Обновите список".into()));
                        }
                    }
                }
            });
        });
        close
    }

    #[allow(clippy::too_many_arguments)]
    fn dupe_row(
        &self,
        ui: &Ui,
        r: Rect,
        resp: &Response,
        g: &Group,
        f: usize,
        marked: &mut HashSet<PathBuf>,
        actions: &mut Vec<Action>,
    ) -> bool {
        let pal = self.pal;
        let file = &g.files[f];
        let p = ui.painter();
        let on = marked.contains(&file.path);
        p.rect_filled(r, rad(7), if on { pal.selection } else { hover_fill(ui, resp.id, resp.hovered(), &pal) });
        let b = Rect::from_center_size(pos2(r.left() + 20.0, r.center().y), vec2(17.0, 17.0));
        checkbox(ui, &pal, b, on, resp.hovered());
        if resp.clicked() {
            if on {
                marked.remove(&file.path);
            } else if g.files.iter().filter(|x| !marked.contains(&x.path)).count() > 1 {
                marked.insert(file.path.clone());
            } else {
                // Последний экземпляр отметить нельзя: файл пропал бы совсем.
                actions.push(Action::Say("Хотя бы один файл из группы должен остаться".into()));
            }
        }
        let mut when = file.modified.map(format_time).unwrap_or_default();
        if file.protected {
            when = "Игра или программа · вручную".into();
        }
        let s = p.text(pos2(r.right() - 8.0, r.center().y), Align2::RIGHT_CENTER, when, FontId::proportional(12.5), pal.text_faint);
        let gl = elided(p, &file.path.display().to_string(), FontId::proportional(13.0), pal.text, s.left() - b.right() - 26.0);
        p.galley(pos2(b.right() + 12.0, r.center().y - gl.size().y / 2.0), gl, pal.text);
        let mut close = false;
        with_context_menu(resp, &pal, |ui| {
            if menu_item(ui, &pal, Some(glyph::OPEN), "Открыть", "", true) {
                actions.push(Action::OpenEntry(file.path.clone()));
            }
            if menu_item(ui, &pal, Some(glyph::FOLDER), "Показать в папке", "", true) {
                actions.push(Action::ShowInFolder(file.path.clone()));
                close = true;
            }
        });
        close
    }

    // ---------------- полка ----------------

    /// Полка: маленькая панель внизу слева. Пока файлы тянут мышью, пустая полка тоже видна.
    pub(super) fn shelf(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let n = self.settings.shelf.len();
        let dragging = self.drag.as_ref().is_some_and(|d| d.start.elapsed() > Duration::from_millis(250));
        if n == 0 && !dragging {
            return;
        }
        let pal = self.pal;
        let left = ctx.data(|d| d.get_temp::<f32>(Id::new("content-left"))).unwrap_or(16.0);
        // Над плашкой действий, чтобы не перекрывать друг друга.
        let bar = self.settings.look.shown("bar") && !dragging && !self.tab().is_home() && !self.tab().selected.is_empty();
        let lift = 62.0 * anim::flag(ctx, Id::new("shelf-lift"), bar, 0.18);
        let area = Area::new(Id::new("shelf"))
            .order(Order::Middle)
            .anchor(Align2::LEFT_BOTTOM, vec2(left + 16.0, -46.0 - lift))
            .constrain(true)
            .show(ctx, |ui| {
                Frame::popup(&ctx.global_style()).fill(pal.menu).corner_radius(rad(12)).inner_margin(Margin::same(10)).show(ui, |ui| {
                    ui.set_width(if n == 0 { 190.0 } else { 270.0 });
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::click());
                    let p = ui.painter();
                    paint_glyph(p, pos2(r.left() + 12.0, r.center().y), glyph::PACKAGE, 14.0, pal.accent);
                    let text = if n == 0 { "Положить на полку".to_string() } else { format!("Полка · {n}") };
                    let resp = resp.say(Wt::Button, text.clone());
                    p.text(pos2(r.left() + 28.0, r.center().y), Align2::LEFT_CENTER, text, semibold(13.0), pal.text);
                    if n == 0 {
                        return;
                    }
                    let g = if self.shelf_open { glyph::CHEVRON_DOWN } else { glyph::ARROW_UP_SMALL };
                    paint_glyph(p, pos2(r.right() - 10.0, r.center().y), g, 10.0, pal.text_dim);
                    if resp.on_hover_text(keyed("Файлы, отложенные из разных папок (Ctrl+Q)")).clicked() {
                        self.shelf_open = !self.shelf_open;
                    }
                    if !self.shelf_open {
                        return;
                    }
                    let list = ScrollArea::vertical().id_salt("shelf-list").max_height(168.0).auto_shrink([false, true]);
                    list.show_rows(ui, 28.0, n, |ui, range| {
                        for path in &self.settings.shelf[range] {
                            let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width() - 6.0, 28.0), Sense::click_and_drag());
                            let hot = ui.rect_contains_pointer(r);
                            let p = ui.painter();
                            p.rect_filled(r, rad(6), hover_fill(ui, resp.id, hot, &pal));
                            let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
                            let ic = Rect::from_center_size(pos2(r.left() + 14.0, r.center().y), vec2(17.0, 17.0));
                            let e = self.probe(path);
                            let col = if e.is_some() { pal.text } else { pal.text_faint };
                            match &e {
                                Some(e) if e.is_dir => self.folder_icon(p, ic, path),
                                _ => paint_entry_icon(p, ic, FileKind::from_ext(&ext), &ext, false),
                            }
                            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                            let resp = resp.say(Wt::Button, format!("{name}, на полке"));
                            let g = elided(p, &name, FontId::proportional(13.0), col, r.width() - 58.0);
                            p.galley(pos2(ic.right() + 8.0, r.center().y - g.size().y / 2.0), g, col);
                            if hot {
                                let b = Rect::from_center_size(pos2(r.right() - 14.0, r.center().y), vec2(22.0, 22.0));
                                let x = ui.interact(b, resp.id.with("x"), Sense::click()).say(Wt::Button, "Убрать с полки");
                                paint_glyph(ui.painter(), b.center(), glyph::CLOSE, 9.0, if x.hovered() { pal.text } else { pal.text_dim });
                                if x.on_hover_text("Убрать с полки (файл останется на месте)").clicked() {
                                    actions.push(Action::OffShelf(vec![path.clone()]));
                                }
                            }
                            if resp.drag_started() {
                                actions.push(Action::DragPaths(vec![path.clone()]));
                            }
                            if resp.double_clicked() {
                                actions.push(Action::ShowInFolder(path.clone()));
                            }
                            let gone = if e.is_none() { "\nЗдесь его больше нет" } else { "" };
                            resp.on_hover_text(format!("{}{gone}", path.display()));
                        }
                    });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        for (l, a) in [
                            ("Скопировать сюда", Action::ShelfHere(DropMode::Copy)),
                            ("Перенести", Action::ShelfHere(DropMode::Move)),
                            ("Очистить", Action::OffShelf(self.settings.shelf.clone())),
                        ] {
                            if segment(ui, &pal, l, false) {
                                actions.push(a);
                            }
                        }
                    });
                });
            });
        self.drop_zones.push((area.response.rect, PathBuf::from(SHELF)));
        if dragging && ctx.input(|i| i.pointer.latest_pos()).is_some_and(|p| area.response.rect.contains(p)) {
            let p = ctx.layer_painter(egui::LayerId::new(Order::Foreground, Id::new("shelf-drop")));
            p.rect_stroke(area.response.rect, rad(12), Stroke::new(2.0, pal.accent), StrokeKind::Inside);
        }
    }
}
