use super::*;
mod desk;
use crate::{app::Action, space::Progress};
use egui::{RichText, ScrollArea};

const SECTIONS: [(&str, &str); 15] = [
    ("Загрузки", "Загруженные файлы могут быть единственными копиями. Проверьте источник и резервную копию."),
    ("Архивы и образы", "Перед удалением проверьте содержимое и наличие распакованной копии."),
    ("Установщики", "Сохраните редкие версии и офлайн-установщики. Удаление MSI не удаляет программу."),
    ("Видео", "Возможна потеря оригиналов. Сверьте резервные копии."),
    ("Журналы и временные файлы", "Закройте связанные приложения. LOG и TMP могут быть нужны для восстановления."),
    ("Игры", "Проверьте сохранения и моды. Удаляйте через лаунчер. Определение по папке приблизительное."),
    ("Программы", "Папка может содержать несколько программ. Используйте штатное удаление Windows."),
    ("Кэши браузеров и приложений", "Используйте очистку в приложении. Не удаляйте профиль, пароли и данные сайтов."),
    ("Кэши разработки", "Повторная сборка может потребовать сети. Проверьте офлайн-зависимости и настройки инструментов."),
    ("Данные приложений", "Включая активные профили. Для проверки остатков сначала выясните, установлена ли программа."),
    (
        "Дубликаты",
        "Сравнение содержимого запустите внизу. Размер показывает объём дополнительных копий в показанных группах. Сохраните хотя бы одну проверенную копию.",
    ),
    ("Крупные файлы от 100 МБ", "Среди них бывают системные файлы и рабочие данные. Размер сам по себе не повод для удаления."),
    (
        "Возможные копии",
        "Есть совпадения или близкие размеры. Состав может различаться. Результаты сверки смотрите в приоритетах. Программы могут требовать обе копии.",
    ),
    ("Сборки и зависимости", "Перед пересборкой сохраните собственные файлы и выпуски. Может понадобиться сеть."),
    (
        "OneDrive",
        "Логический размер видимой части. Локально может быть занято меньше. Удаление может синхронизироваться на другие устройства.",
    ),
];

struct Section {
    rows: Review,
    size: u64,
}

pub struct Center {
    desk: desk::Desk,
    sections: Vec<Section>,
    findings: Vec<insights::Finding>,
    jobs: std::collections::HashMap<usize, insights::Running>,
    filter: usize,
    limit: usize,
    active: Option<usize>,
    root: PathBuf,
    free: Option<u64>,
    files: usize,
    skipped: usize,
    error: String,
    group: usize,
    plan: bool,
    refresh: bool,
}

fn file_group(path: &Path) -> usize {
    if path.ancestors().skip(1).any(|p| p.file_name().is_some_and(|s| s.eq_ignore_ascii_case("Downloads") || s == "Загрузки")) {
        return 0;
    }
    match path.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase().as_str() {
        "zip" | "7z" | "rar" | "iso" => 1,
        "msi" => 2,
        "log" | "tmp" => 4,
        _ => 3,
    }
}

fn folder_group(path: &Path) -> Option<usize> {
    let parent = path.parent()?;
    let name = path.file_name()?.to_string_lossy().to_ascii_lowercase();
    let owner = parent.file_name().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    if library(parent) {
        return Some(5);
    }
    if matches!(name.as_str(), "npm-cache" | "_cacache" | "nugetfallbackfolder" | "pub-cache" | "yarn-cache")
        || matches!(
            (owner.as_str(), name.as_str()),
            (".gradle", "caches")
                | (".cargo", "registry")
                | (".nuget", "packages")
                | ("pip", "cache")
                | ("yarn", "cache")
                | ("go", "build-cache")
        )
    {
        return Some(8);
    }
    if matches!(name.as_str(), "cache" | "cache2" | "code cache" | "gpucache" | "shadercache" | "dxcache" | "glcache" | "d3dscache") {
        return Some(7);
    }
    if matches!(owner.as_str(), "program files" | "program files (x86)") {
        return Some(6);
    }
    if matches!(owner.as_str(), "roaming" | "local" | "locallow" | "programdata") || name.ends_with(".old") || name == "windows.old" {
        return Some(9);
    }
    None
}

impl Center {
    pub fn build(root: &Path, tree: &Node, pr: &Progress) -> Self {
        let mut sections: Vec<_> = SECTIONS
            .iter()
            .map(|(name, _)| {
                let mut rows = Review::new(root, &Node::default());
                rows.category = Some(name);
                Section { rows, size: 0 }
            })
            .collect();
        let findings = insights::collect(root, tree);
        for f in &findings {
            let i = if f.other.is_some() { 12 } else { 13 };
            sections[i].rows.summary.push(Summary {
                path: f.path.clone(),
                size: f.bytes,
                files: f.files,
                kind: f.kind,
                marked: false,
                note: None,
            });
        }
        let protected: std::collections::HashSet<&Path> =
            findings.iter().flat_map(|f| std::iter::once(f.path.as_path()).chain(f.other.as_deref())).collect();
        let mut ranked: Vec<_> = pr.candidates.0.lock().unwrap().iter().cloned().collect();
        ranked.sort();
        for std::cmp::Reverse((size, path, modified, stamp)) in ranked {
            if path.ancestors().any(|p| protected.contains(p)) || path.ancestors().skip(1).any(|p| matches!(folder_group(p), Some(5..=9))) {
                continue;
            }
            let group = file_group(&path);
            let section = &mut sections[group];
            if section.rows.items.len() >= 1024 || path.parent().is_none_or(|p| p.parent().is_none()) {
                continue;
            }
            let ext = path.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
            section.rows.items.push(Item { stamp, path, size, modified, ext, checked: false, note: None });
            section.size += size;
        }
        let mut stack = vec![(root.to_owned(), tree)];
        while let Some((dir, node)) = stack.pop() {
            if insights::synced(&dir) {
                sections[14].rows.summary.push(Summary {
                    path: dir,
                    size: node.size,
                    files: node.files,
                    kind: "OneDrive",
                    marked: false,
                    note: None,
                });
                continue;
            }
            for child in node.kids.iter().filter(|n| !n.is_dir && !n.rest && n.size >= 100 << 20) {
                sections[11].rows.summary.push(Summary {
                    path: dir.join(&child.name),
                    size: child.size,
                    files: 1,
                    kind: "Крупный файл",
                    marked: false,
                    note: None,
                });
            }
            for child in node.kids.iter().filter(|n| n.is_dir && n.size > 0) {
                let path = dir.join(&child.name);
                if let Some(i) = folder_group(&path)
                    && !insights::synced(&path)
                    && !path.ancestors().skip(1).any(|p| folder_group(p) == Some(i))
                {
                    sections[i].rows.summary.push(Summary {
                        path: path.clone(),
                        size: child.size,
                        files: child.files,
                        kind: SECTIONS[i].0,
                        marked: false,
                        note: None,
                    });
                }
                stack.push((path, child));
            }
        }
        for section in &mut sections {
            section.rows.summary.sort_by_key(|r| std::cmp::Reverse(r.size));
            section.rows.summary.truncate(60);
            section.size += section.rows.summary.iter().map(|r| r.size).sum::<u64>();
        }
        let skipped = pr.skipped.load(std::sync::atomic::Ordering::Relaxed);
        let desk=desk::Desk::build(root,tree,&sections,&findings,skipped);
        Self {
            desk,
            sections,
            active: None,
            root: root.to_owned(),
            free: crate::platform::free_space(root),
            files: tree.files,
            skipped: pr.skipped.load(std::sync::atomic::Ordering::Relaxed),
            error: String::new(),
            group: 4,
            findings,
            jobs: Default::default(),
            filter: 0,
            limit: 20,
            plan: false,
            refresh: false,
        }
    }

    pub fn duplicates(&mut self, groups: &[crate::dupes::Group]) {
        let mut rows = Review::new(&self.root, &Node::default());
        rows.category = Some(SECTIONS[10].0);
        for g in groups.iter().take(60) {
            if let Some(first) = g.files.first() {
                rows.summary.push(Summary {
                    path: first.path.clone(),
                    size: g.waste(),
                    files: g.files.len(),
                    kind: "Группа копий",
                    marked: false,
                    note: None,
                });
            }
        }
        let size = rows.summary.iter().map(|r| r.size).sum();
        self.sections[10] = Section { rows, size };
    }
    fn checked_paths(&self) -> Option<Selection> {
        let mut paths = Vec::new();
        for section in &self.sections {
            if section.rows.items.iter().any(|i| i.checked) {
                paths.extend(section.rows.selected()?);
            }
        }
        (!paths.is_empty()).then_some(paths)
    }
    pub fn pause(&mut self) {
        self.desk.pause_stage();
        self.plan = false;
        self.refresh = false;
        if let Some(i) = self.active {
            self.sections[i].rows.confirm = false;
        }
    }

    pub fn show(&mut self, ui: &mut Ui, h: f32, actions: &mut Vec<Action>) {
        let top = ui.cursor().min.y;
        ui.set_min_height(h);
        if self.active.is_some() || self.plan {
            ui.horizontal_wrapped(|ui| {
                if ui.button("← Все категории").clicked() {
                    self.pause();
                    self.active = None;
                }
                if let Some(i) = self.active {
                    ui.heading(SECTIONS[i].0);
                } else if self.plan {
                    ui.heading("Проверка выбора");
                }
            });
        }
        let title_height = ui.cursor().min.y - top;
        if self.active.is_some() || self.plan {
            let key = (self.active, self.plan, self.active.is_some_and(|i| self.sections[i].rows.confirm));
            ScrollArea::vertical()
                .auto_shrink([false, false])
                .id_salt(("center-detail", key))
                .max_height((h - title_height).max(85.))
                .show(ui, |ui| {
                    self.detail(ui, h, actions);
                });
            return;
        }
        let free = self.free.map(format_size).unwrap_or_else(|| "—".into());
        let chosen: u64 = self.sections[..5].iter().flat_map(|s| &s.rows.items).filter(|i| i.checked).map(|i| i.size).sum();
        let volume: u64 = self.sections[..5].iter().map(|s| s.size).sum();
        let accent = ui.visuals().hyperlink_color;
        ui.horizontal_wrapped(|ui| {
            for (name, value) in [("Свободно", free), ("Файлы для проверки", format_size(volume)), ("Ваш выбор", format_size(chosen))]
            {
                ui.vertical(|ui| {
                    ui.small(name);
                    ui.label(RichText::new(value).size(20.).strong().color(accent));
                });
                ui.add_space(12.);
            }
            if ui.add_enabled(chosen > 0, egui::Button::new("Проверить весь выбор")).clicked() {
                self.plan = true;
            }
            if ui.button("Пересчитать").clicked() {
                self.refresh = true;
            }
        });
        if self.refresh {
            ui.horizontal_wrapped(|ui| {
                ui.label("Сбросить выбор и обсуждения?");
                if ui.button("Отмена").clicked() {
                    self.refresh = false;
                }
                if ui.button("Начать заново").clicked() {
                    actions.push(Action::CloseTool);
                    actions.push(Action::FreshCenter(self.root.clone()));
                }
            });
        }
        ui.add_space(6.);
        ui.horizontal_wrapped(|ui| {
            for (idx, name) in [(4, "Приоритеты"), (0, "Файлы"), (1, "Игры и программы"), (2, "Кэши и профили"), (3, "Дубликаты и диски")]
            {
                if ui.selectable_label(self.group == idx, RichText::new(name).strong()).clicked() {
                    self.group = idx;
                }
            }
        });
        ui.separator();
        let room = (h - (ui.cursor().min.y - top)).max(75.);
        ScrollArea::vertical().id_salt(("center-categories", self.group)).auto_shrink([false, false]).max_height(room).show(ui, |ui| {
            if self.group == 4 {
                self.priorities(ui, actions);
                return;
            }
            let (range, hint) = match self.group {
                0 => (0..5, "Отметьте файлы по категориям. Перед отправкой в Корзину проверьте весь выбор."),
                1 => (5..7, "Только обзор. Для удаления используйте лаунчер или настройки Windows."),
                2 => (7..10, "Только обзор. Кэш может быть частью профиля. Не складывайте объёмы папок."),
                _ => (10..12, "Сначала сравните содержимое файлов. Дополнительные копии могут быть нужны разным программам."),
            };
            ui.label(hint);
            if self.group == 3 {
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Сравнить файлы от 100 МБ").clicked() {
                        actions.push(Action::HideTool);
                        actions.push(Action::FindDuplicates { root: self.root.clone(), min: 100 << 20 });
                    }
                    if ui.button("Корзина").clicked() {
                        actions.push(Action::HideTool);
                        actions.push(Action::OpenBin);
                    }
                    if ui.button("Память Windows").clicked()
                        && let Err(e) = crate::platform::open_url("ms-settings:storagesense")
                    {
                        self.error = e;
                    }
                });
            }
            if self.group == 1
                && ui.button("Приложения Windows").clicked()
                && let Err(e) = crate::platform::open_url("ms-settings:appsfeatures")
            {
                self.error = e;
            }
            if !self.error.is_empty() {
                ui.colored_label(ui.visuals().warn_fg_color, &self.error);
            }
            let peak = self.sections[range.clone()].iter().map(|s| s.size).max().unwrap_or(1).max(1);
            let mut ids = range.collect::<Vec<_>>();
            ids.sort_by_key(|i| std::cmp::Reverse(self.sections[*i].size));
            for i in ids {
                let s = &self.sections[i];
                let count = s.rows.items.len() + s.rows.summary.len();
                ui.add_space(4.);
                ui.push_id(i, |ui| {
                    let frame = egui::Frame::group(ui.style()).fill(ui.visuals().faint_bg_color).inner_margin(10.).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(SECTIONS[i].0).strong().size(16.));
                            ui.weak(format!("Записей {count}"));
                            if s.rows.rounds > 0 {
                                ui.small(format!("Ответов {}", s.rows.rounds));
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(RichText::new(format_size(s.size)).strong().size(17.).color(accent));
                                if count > 0 {
                                    ui.label(if i < 5 { "Выбрать  ›" } else { "Изучить  ›" });
                                }
                            });
                        });
                        if count > 0 {
                            ui.add(
                                egui::ProgressBar::new(s.size as f32 / peak as f32)
                                    .desired_width(ui.available_width())
                                    .desired_height(4.)
                                    .fill(accent),
                            );
                        }
                        ui.small(SECTIONS[i].1);
                    });
                    if count > 0
                        && ui
                            .interact(frame.response.rect, ui.scope_id().with("section"), egui::Sense::click())
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                    {
                        self.active = Some(i);
                    }
                });
            }
            ui.add_space(6.);
            ui.horizontal_wrapped(|ui| {
                ui.weak(format!("Файлов {}  ·  Недоступных папок {}  ·  До 60 записей на категорию", self.files, self.skipped));
                if ui.button("Снять все отметки").clicked() {
                    for s in &mut self.sections {
                        for i in &mut s.rows.items {
                            i.checked = false;
                        }
                        for r in &mut s.rows.summary {
                            r.marked = false;
                        }
                    }
                }
            });
        });
    }

    fn detail(&mut self, ui: &mut Ui, h: f32, actions: &mut Vec<Action>) {
        if self.plan {
            ui.heading("Сводный выбор · отправка в Корзину");
            ui.label("Проверьте каждый путь. При предложении удалить навсегда откажитесь. Корзина не очищается автоматически.");
            let checked: Vec<_> = self.sections.iter().flat_map(|s| &s.rows.items).filter(|i| i.checked).collect();
            ui.strong(format!("Файлов {}  ·  {}", checked.len(), format_size(checked.iter().map(|i| i.size).sum())));
            ui.vertical(|ui| {
                for i in checked {
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(format_size(i.size));
                        ui.label(i.path.display().to_string());
                    });
                    ui.separator();
                }
            });
            ui.horizontal_wrapped(|ui| {
                if ui.button("Изменить выбор").clicked() {
                    self.plan = false;
                }
                if ui.button("Отправить в Корзину").clicked() {
                    self.plan = false;
                    if let Some(paths) = self.checked_paths() {
                        for s in &mut self.sections {
                            for i in &mut s.rows.items {
                                i.checked = false;
                            }
                        }
                        self.error = "Показан снимок до операции. Пересчитайте диск для обновления.".into();
                        actions.push(Action::HideTool);
                        actions.push(Action::Reviewed(Plan::Files(paths)));
                    } else {
                        let mut stale = None;
                        for s in &mut self.sections {
                            stale = stale.or(s.rows.clear_stale());
                        }
                        self.error = stale
                            .map(|p| format!("«{}» изменён или недоступен. Ничего не отправлено. Пересчитайте диск.", p.display()))
                            .unwrap_or_else(|| "Проверьте выбор".into());
                    }
                }
            });
            return;
        }
        if let Some(i) = self.active {
            let review = &mut self.sections[i].rows;

            ui.label(SECTIONS[i].1);
            let result = ui.push_id(&review.session.clone(), |ui| review.show(ui, h - 75.)).inner;
            match result {
                Outcome::Back => {
                    self.pause();
                    self.active = None;
                }
                Outcome::Trash(paths) => {
                    review.confirm = false;
                    for item in &mut review.items {
                        item.checked = false;
                    }
                    review.message = "Список отражает момент сканирования. После операции пересчитайте диск.".into();
                    actions.push(Action::HideTool);
                    actions.push(Action::Reviewed(Plan::Files(paths)));
                }
                Outcome::Stay => {}
            }
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    pub(super) fn sample() -> (tempfile::TempDir, Center) {
        let t = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        for f in [
            "Users/Q/Downloads/a.zip",
            "Data/b.zip",
            "Data/c.iso",
            "Data/setup.msi",
            "Data/v.mp4",
            "Data/d.log",
            "Games/Orbit/data.tmp",
            "Program Files/App/cache.tmp",
            "Users/Q/AppData/Local/Browser/Cache/x",
            "Users/Q/.gradle/caches/p",
            "Users/Q/AppData/Roaming/Old/settings",
            "Windows/log.tmp",
        ] {
            let path = t.path().join(f);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"contents").unwrap();
        }
        let pr = Progress::default();
        let mut node = crate::space::scan(t.path(), &pr, &Default::default()).unwrap();
        node.kids.push(Node { name: "big.bin".into(), size: 101 << 20, files: 1, ..Default::default() });
        let c = Center::build(t.path(), &node, &pr);
        (t, c)
    }

    #[test]
    fn center_categories_and_plan() {
        let (t, mut c) = sample();
        let sessions: std::collections::HashSet<_> = c.sections.iter().map(|s| &s.rows.session).collect();
        assert_eq!(sessions.len(), SECTIONS.len());
        assert_eq!(c.sections.iter().take(5).map(|s| s.rows.items.len()).sum::<usize>(), 6);
        for i in [5, 6, 7, 8, 9, 11] {
            assert!(!c.sections[i].rows.summary.is_empty(), "{i}");
            c.sections[i].rows.summary[0].marked = true;
        }
        assert!(c.checked_paths().is_none());
        for i in [0, 1] {
            c.sections[i].rows.items[0].checked = true;
        }
        assert_eq!(c.checked_paths().unwrap().len(), 2);
        fs::write(t.path().join("Users/Q/Downloads/a.zip"), b"changed").unwrap();
        assert!(c.checked_paths().is_none());
        assert!(t.path().join("Data/b.zip").is_file());
        c.plan = true;
        c.pause();
        assert!(!c.plan);
    }

    #[test]
    fn discussion_is_local_scoped_and_reversible() {
        let (_t, mut c) = sample();
        let wrong = c.sections[2].rows.session.clone();
        let r = &mut c.sections[1].rows;
        let reply =
            |session: &str, id: usize| serde_json::json!({"session":session,"items":[{"id":id,"purpose":"p","effect":"e"}]}).to_string();
        assert!(!r.prompt().contains("b.zip"));
        r.input = reply(&wrong, 1);
        assert!(r.import().is_err());
        r.input = reply(&r.session, 1);
        r.import().unwrap();
        r.items[0].checked = true;
        r.question = "Что сохранить?".into();
        assert!(r.prompt().contains("Что сохранить?") && r.prompt().contains("Раунд 2"));
        r.input = reply(&r.session, 2);
        r.import().unwrap();
        assert!(r.items.iter().enumerate().all(|(i,row)| row.note.is_some() && row.checked == (i==0)));
        assert_eq!(r.history.len(), 2);
        r.names = true;
        assert!(r.prompt().contains("b.zip") && !r.prompt().contains("Data"));
        for _ in 0..10 {
            r.input = reply(&r.session, 1);
            r.import().unwrap();
        }
        assert_eq!(r.history.len(), 8);
    }

    #[test]
    fn center_render_pages() {
        let (_t, mut c) = sample();
        let ctx = egui::Context::default();
        for page in [None, Some(0), Some(5), Some(8)] {
            c.active = page;
            let mut actions = vec![];
            let mut out = ctx.run_ui(Default::default(), |ui| c.show(ui, 480., &mut actions));
            out.textures_delta.clear();
            assert!(!out.shapes.is_empty() && actions.is_empty());
        }
    }
}

#[cfg(test)]
mod navigation_check {
    use super::*;
    #[test]
    fn center_stays_tall_after_return() {
        let ctx = egui::Context::default();
        let mut c = Center::build(&std::env::current_dir().unwrap(), &Node::default(), &Progress::default());
        c.sections[11].rows.summary.push(Summary {
            path: PathBuf::from("Demo/test.bin"),
            size: 200 << 20,
            files: 1,
            kind: "Файл",
            marked: false,
            note: None,
        });
        let mut actions = vec![];
        let mut click = |label: &str| {
            let mut pos = egui::pos2(1., 1.);
            for frame in 0..5 {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1050., 800.)));
                if frame == 2 || frame == 3 {
                    raw.events.push(egui::Event::PointerMoved(pos));
                    raw.events.push(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: frame == 2,
                        modifiers: Default::default(),
                    });
                }
                let mut out = ctx.run_ui(raw, |ui| {
                    let area = ui.vertical(|ui| c.show(ui, 600., &mut actions));
                    assert!(area.response.rect.height() >= 599.);
                });
                out.textures_delta.clear();
                if frame == 1 {
                    pos = out
                        .shapes
                        .iter()
                        .find_map(|s| match &s.shape {
                            egui::Shape::Text(t) if t.galley.text() == label => Some(t.pos + t.galley.size() * 0.5),
                            _ => None,
                        })
                        .expect(label);
                }
            }
        };
        click("Дубликаты и диски");
        click("Крупные файлы от 100 МБ");
        click("← Все категории");
        click("Файлы");
        click("Пересчитать");
        click("Отмена");
        assert!(c.active.is_none() && !c.refresh && c.group == 0 && actions.is_empty());
    }
}

impl Center {
    fn priorities(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        use std::sync::atomic::Ordering::Relaxed;
        let busy = self.jobs.values().any(|r| r.0.result.lock().unwrap().is_none());
        if busy {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(300));
        }
        let confirmed: u64 = self
            .jobs
            .iter()
            .filter(|(i, _)| self.findings[**i].other.is_some() && !self.findings[**i].partial)
            .filter_map(|(_, r)| r.0.result.lock().unwrap().as_ref()?.as_ref().ok().map(|v| v.0))
            .sum();
        ui.horizontal_wrapped(|ui| {
            ui.strong(format!("Сверенные копии на диске · {}", format_size(confirmed)));
            ui.weak("Только обзор. Обе копии могут быть нужны.");
        });
        let count = self.findings.iter().filter(|f| f.other.is_some()).count();
        ui.horizontal_wrapped(|ui| {
            for (i, title) in ["Все", "Копии", "Сборки", "OneDrive"].iter().enumerate() {
                let n = [self.findings.len(), count, self.findings.len() - count, self.sections[14].rows.summary.len()][i];
                if ui.selectable_label(self.filter == i, format!("{title}  {n}")).clicked() {
                    self.filter = i;
                    self.limit = 20;
                }
            }
        });
        if self.filter == 3 {
            ui.label(SECTIONS[14].1);
            for r in &self.sections[14].rows.summary {
                ui.strong(format_size(r.size));
                ui.label(r.path.display().to_string());
            }
            if self.sections[14].rows.summary.is_empty() {
                ui.label("Синхронизированные папки не найдены.");
            } else if ui.button("Обсудить OneDrive").clicked() {
                self.active = Some(14);
            }
            return;
        }
        ui.small(format!(
            "Копии от 100 МБ и похожие папки от 1 ГБ. Проверка читает содержимое. Недоступных папок на диске — {}.",
            self.skipped
        ));
        let mut shown = 0;
        for (i, f) in self.findings.iter().enumerate() {
            let duplicate = f.other.is_some();
            if self.filter != 0 && self.filter != if duplicate { 1 } else { 2 } {
                continue;
            }
            if shown == self.limit {
                if ui.button("Ещё 20").clicked() {
                    self.limit += 20;
                }
                break;
            }
            shown += 1;
            ui.push_id(i, |ui| {
                egui::Frame::group(ui.style()).fill(ui.visuals().faint_bg_color).inner_margin(10.).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let result = self.jobs.get(&i).and_then(|r| r.0.result.lock().unwrap().clone());
                    let verified = matches!(result, Some(Ok(_)));
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(format_size(f.bytes)).color(ui.visuals().hyperlink_color).size(18.).strong());
                        ui.strong(f.path.file_name().unwrap_or_default().to_string_lossy());
                        ui.weak(if verified && duplicate && !f.partial { "Совпадение содержимого" } else { f.kind });
                    });
                    for (p, d) in std::iter::once((&f.path, f.disk)).chain(f.other.iter().map(|p| (p, f.other_disk))) {
                        ui.horizontal_wrapped(|ui| {
                            if ui.link("Показать").clicked() {
                                actions.push(Action::HideTool);
                                actions.push(Action::ShowInFolder(p.clone()));
                            }
                            ui.add(egui::Label::new(p.display().to_string()).wrap());
                        });
                        if !verified
                            && let Some(n) = d
                            && n != f.bytes
                        {
                            ui.small(format!("Оценка на диске ≈ {}", format_size(n)));
                        }
                    }
                    let nested = if f.partial && !self.jobs.contains_key(&i) {
                        self.jobs.iter().filter(|(index, _)| {
                            let parent = &self.findings[**index];
                            f.path.strip_prefix(&parent.path).is_ok_and(|rel| {
                                parent.other.as_ref().is_some_and(|p| Some(p.join(rel)) == f.other)
                            })
                        }).filter_map(|(idx, run)| run.0.snapshot(f).map(|size| (self.findings[*idx].path.components().count(), size)))
                          .max_by_key(|v| v.0).map(|v| v.1)
                    } else { None };
                    if let Some(n) = nested {
                        ui.strong(format!("При сверке родительской папки совпало {}", format_size(n)));
                        ui.small("Снимок на момент сверки. Если файлы менялись, проверьте ещё раз.");
                    }
                    if f.partial {
                        ui.small("Состав различается. Сверяем только общие пути одинакового размера. В итог не входит.");
                        if let Some(run) = self.jobs.get(&i) {
                            ui.strong(format!(
                                "Совпало по содержимому · {}    Различий в записях · {}",
                                format_size(run.0.matched.load(Relaxed)),
                                run.0.different.load(Relaxed)
                            ));
                        }
                    }
                    if !duplicate {
                        ui.small("Проверьте исходники, сохранённые выпуски и доступ к зависимостям. Восстановление потребует пересборки.");
                    }
                    ui.horizontal_wrapped(|ui| {
                        if let Some(result) = result {
                            match result {
                                Ok((a, b)) => {
                                    ui.strong(if duplicate {
                                        format!("Занято без общих ссылок · {} и {}", format_size(a), format_size(b))
                                    } else {
                                        format!("Занято без общих ссылок · {}", format_size(a))
                                    });
                                }
                                Err(e) => {
                                    ui.colored_label(ui.visuals().warn_fg_color, format!("Не подтверждено · {e}"));
                                }
                            }
                        } else if let Some(run) = self.jobs.get(&i) {
                            ui.spinner();
                            ui.label(format!(
                                "{} из {} файлов · {}",
                                run.0.done.load(Relaxed),
                                f.files,
                                format_size(run.0.read.load(Relaxed))
                            ));
                            if ui.button("Остановить").clicked() {
                                run.0.stop.store(true, Relaxed);
                            }
                            return;
                        }
                        if ui
                            .add_enabled(
                                !busy,
                                egui::Button::new(if nested.is_some() || (duplicate && verified) {
                                    "Сверить заново"
                                } else if duplicate {
                                    "Сверить содержимое"
                                } else {
                                    "Измерить на диске"
                                }),
                            )
                            .clicked()
                        {
                            self.jobs.insert(i, insights::Job::start(f.clone(), &self.findings));
                            ui.ctx().request_repaint();
                        }
                        let section = if duplicate { 12 } else { 13 };
                        let review = &mut self.sections[section].rows;
                        if review.summary.iter().any(|r| r.path == f.path) && ui.button("Обсудить риски").clicked() {
                            for r in &mut review.summary {
                                r.marked = r.path == f.path;
                            }
                            self.active = Some(section);
                        }
                    });
                });
            });
        }
        if shown == 0 {
            ui.label("Подходящих объектов не найдено.");
        }
    }
}
