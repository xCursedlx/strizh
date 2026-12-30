//! Окна действий: сжатие, распаковка, совпадение имён, переименование пачкой, быстрый просмотр.

use super::*;
use crate::app::{Dialog, DialogKind, PickFor};
use crate::batch::{self, CaseOp, Mode};
use crate::ops::{Policy, TransferKind};

/// Общий вид окна: мягкое появление (затемнение, сдвиг), заголовок с крестиком. Возвращает (закрыть, фон нажат).
pub(super) fn window(
    ctx: &egui::Context,
    pal: &Palette,
    id: &str,
    opened: Instant,
    width: f32,
    title: &str,
    add: impl FnOnce(&mut Ui),
) -> (bool, bool) {
    let (pad, title_size, gap) = match pal.interface {
        Interface::Minimal => (14, 17., 7.),
        Interface::Pro => (18, 19., 10.),
        Interface::Fluent => (24, 22., 16.),
        Interface::Personal => (24, 21., 14.),
    };
    let k = anim::progress(opened, 0.0, 170.0);
    if k < 1.0 {
        ctx.request_repaint();
    }
    let id = Id::new(id);
    let mut close = false;
    // Esc и щелчок мимо сначала закрывают раскрытый список, а не всё окно.
    let popup = Popup::is_any_open(ctx);
    let area = egui::Modal::default_area(id).anchor(Align2::CENTER_CENTER, vec2(0.0, (1.0 - k) * 14.0));
    let m = egui::Modal::new(id)
        .area(area)
        .backdrop_color(Color32::from_black_alpha((if id == Id::new("settings") { 24.0 } else { 110.0 } * k) as u8))
        .frame(
            Frame::popup(&ctx.global_style())
                .fill(pal.menu)
                .stroke(Stroke::new(1.0, pal.border))
                .corner_radius(rad(14))
                .inner_margin(Margin::same(pad)),
        )
        .show(ctx, |ui| {
            reach::dialog_root(ui, title, |ui| {
                ui.set_opacity(k);
                ui.set_width(width.min(ctx.content_rect().width() - 80.0));
                ui.horizontal(|ui| {
                    if pal.interface == Interface::Pro {
                        let (mark, _) = ui.allocate_exact_size(vec2(4., 20.), Sense::hover());
                        ui.painter().rect_filled(mark, rad(2), pal.accent);
                    }
                    let tw = (ui.available_width() - 42.).max(1.);
                    ui.allocate_ui_with_layout(vec2(tw, 30.), egui::Layout::left_to_right(Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(title).font(semibold(title_size)).color(pal.text)).truncate())
                            .on_hover_text(title);
                    });
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        let (r, resp) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::click());
                        ui.painter().rect_filled(r, rad(8), hover_fill(ui, resp.id, resp.hovered(), pal));
                        paint_glyph(ui.painter(), r.center(), glyph::CLOSE, 11.0, pal.text_dim);
                        close = resp.on_hover_text("Закрыть (Esc)").say(Wt::Button, "Закрыть").clicked();
                    });
                });
                ui.add_space(gap);
                let height = ctx.content_rect().height();
                if height < 620. && id != Id::new("settings") && id != Id::new("dlg-trouble") {
                    // После масштабирования Windows доступная высота может быть меньше минимума окна.
                    let room = (height - 2. * f32::from(pad) - gap - 62.).max(80.);
                    ScrollArea::vertical().id_salt(("short-modal", id, opened)).max_height(room).auto_shrink([false, true]).show(ui, add);
                } else {
                    add(ui);
                }
            })
        });
    (close || !popup && ctx.input(|i| i.key_pressed(Key::Escape)), !popup && m.backdrop_response.clicked())
}

pub(super) fn field(ui: &mut Ui, pal: &Palette, id: &str, text: &mut String, hint: &str, w: f32, focus: &mut bool) -> Response {
    field_ex(ui, pal, id, text, hint, w, focus, false)
}

#[allow(clippy::too_many_arguments)]
fn field_ex(ui: &mut Ui, pal: &Palette, id: &str, text: &mut String, hint: &str, w: f32, focus: &mut bool, secret: bool) -> Response {
    let (r, _) = ui.allocate_exact_size(vec2(w, pal.interface.navigation().height), Sense::hover());
    let id = Id::new(id);
    let on = ui.memory(|m| m.has_focus(id));
    ui.painter().rect(r, rad(8), pal.field, Stroke::new(1.0, if on { pal.accent } else { pal.border }), StrokeKind::Inside);
    let resp = ui.put(
        r.shrink2(vec2(10.0, 0.0)),
        TextEdit::singleline(text)
            .password(secret)
            .id(id)
            .hint_text(hint)
            .frame(Frame::NONE)
            .vertical_align(Align::Center)
            .desired_width(f32::INFINITY),
    );
    reach::name_field(&resp, hint);
    if std::mem::take(focus) {
        resp.request_focus();
        let mut st = TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
        st.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(text.chars().count()))));
        TextEdit::store_state(ui.ctx(), id, st);
    }
    resp
}

fn caption(ui: &mut Ui, pal: &Palette, text: &str) {
    ui.label(RichText::new(text).size(12.0).color(pal.text_dim));
    ui.add_space(4.0);
}

/// Кнопки внизу окна: (главная, отмена).
pub(super) fn footer(ui: &mut Ui, pal: &Palette, ok: &str, enabled: bool, second: &str) -> (bool, bool) {
    ui.add_space(20.0);
    ui.allocate_ui_with_layout(vec2(ui.available_width(), 36.), egui::Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let fill = if enabled { pal.accent } else { pal.hover };
        let col = if enabled { pal.on_accent } else { pal.text_faint };
        let b = egui::Button::new(RichText::new(ok).color(col).font(semibold(14.0)))
            .fill(fill)
            .corner_radius(rad(9))
            .min_size(vec2(130.0, 36.0));
        let ok = ui.add_enabled(enabled, b).clicked();
        let c = ui.add(plain_button(second, pal));
        // Enter на выбранной по Tab кнопке «Отмена» — это отмена.
        (ok || (enabled && super::enter_free(ui)), c.clicked())
    })
    .inner
}

pub(super) fn plain_button<'a>(text: &'a str, pal: &Palette) -> egui::Button<'a> {
    egui::Button::new(RichText::new(text).color(pal.text))
        .fill(pal.card)
        .stroke(Stroke::new(1.0, pal.border))
        .corner_radius(rad(9))
        .min_size(vec2(104.0, 36.0))
}

impl App {
    /// Выбор папки: кнопка с текущим путём и меню — эта папка, метки, закреплённые, недавние, любая другая.
    fn dest_picker(&self, ui: &mut Ui, dest: &mut PathBuf, here: &Path, actions: &mut Vec<Action>) {
        let pal = self.pal;
        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::click());
        let p = ui.painter();
        p.rect(r, rad(9), pal.field, Stroke::new(1.0, pal.border), StrokeKind::Inside);
        p.rect_filled(r, rad(9), hover_fill(ui, resp.id, resp.hovered(), &pal));
        let (name, col, g) = self.folder_look(dest);
        let resp = resp.say(Wt::ComboBox, format!("Куда: {name}, {}", dest.display()));
        let tile = Rect::from_center_size(pos2(r.left() + 24.0, r.center().y), vec2(26.0, 26.0));
        sidebar_tile(p, tile, col, g);
        let tw = r.width() - 84.0;
        let g1 = elided(p, &name, semibold(13.5), pal.text, tw);
        p.galley(pos2(tile.right() + 10.0, r.center().y - 17.0), g1, pal.text);
        let g2 = elided(p, &dest.display().to_string(), FontId::proportional(11.5), pal.text_faint, tw);
        p.galley(pos2(tile.right() + 10.0, r.center().y + 2.0), g2, pal.text_faint);
        paint_glyph(p, pos2(r.right() - 18.0, r.center().y), glyph::CHEVRON_DOWN, 10.0, pal.text_dim);
        dropdown(ui, &resp, &pal, |ui| {
            if menu_item(ui, &pal, Some(glyph::PICTURE_FOLDER), "Выбрать папку…", "", true) {
                actions.push(Action::PickFolder(PickFor::Dialog));
            }
            menu_sep(ui, &pal);
            if dest.as_path() != here && menu_item(ui, &pal, Some(glyph::FOLDER), "Эта же папка", "", true) {
                *dest = here.to_path_buf();
            }
            for (name, g, dot, path) in self.destinations() {
                if menu_item_ex(ui, &pal, g, &name, "", true, false, dot) {
                    *dest = path;
                }
            }
        });
    }

    /// Папки для меню «Копировать в», «Переместить в» и окон: метки, закреплённые, стандартные, недавние.
    pub(super) fn destinations(&self) -> Vec<(String, Option<char>, Option<Color32>, PathBuf)> {
        let mut v: Vec<(String, Option<char>, Option<Color32>, PathBuf)> = Vec::new();
        for l in &self.settings.labels {
            v.push((l.title(), None, Some(label_color(l.color)), l.path.clone()));
        }
        for p in &self.settings.pinned {
            v.push((self.folder_title(p), Some(glyph::PIN), None, p.clone()));
        }
        for (name, g, p) in self.quick.iter().skip(1) {
            v.push(((*name).to_string(), Some(*g), None, p.clone()));
        }
        let mut n = 0;
        for r in &self.settings.recent_folders {
            if n >= 4 {
                break;
            }
            if !v.iter().any(|x| crate::app::same_path_text(&x.3, &r.path)) && archive::split_virtual(&r.path).is_none() {
                v.push((self.folder_title(&r.path), Some(glyph::RECENT), None, r.path.clone()));
                n += 1;
            }
        }
        v
    }

    pub(super) fn dialogs(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        // Окно правим на месте: вынимаем, рисуем и кладём обратно — без копирования списков.
        let Some(mut d) = self.dialog.take() else { return };
        self.dialog_ui(ctx, &mut d, actions);
        self.dialog = Some(d);
    }

    fn dialog_ui(&mut self, ctx: &egui::Context, d: &mut Dialog, actions: &mut Vec<Action>) {
        let pal = self.pal;
        let opened = d.opened;
        let focus = &mut d.focus;
        let (mut ok, mut cancel) = (false, false);
        let (closed, _) = match &mut d.kind {
            DialogKind::Zip { sources, name, dest, level, separate, trash } => {
                let here = sources[0].parent().map(Path::to_path_buf).unwrap_or_default();
                let n = sources.len();
                window(ctx, &pal, "dlg-zip", opened, 500.0, "Сжать в ZIP", |ui| {
                    if !*separate {
                        caption(ui, &pal, "Имя архива");
                        let w = ui.available_width();
                        field(ui, &pal, "zip-name", name, "Архив", w, focus);
                        ui.add_space(12.0);
                    }
                    caption(ui, &pal, "Куда сохранить");
                    self.dest_picker(ui, dest, &here, actions);
                    ui.add_space(12.0);
                    caption(ui, &pal, "Сжатие");
                    ui.horizontal(|ui| {
                        for (l, label) in archive::Level::ALL {
                            if segment(ui, &pal, label, *level == l) {
                                *level = l;
                            }
                        }
                    });
                    ui.add_space(12.0);
                    settings_group(ui, &pal, "Дополнительно", |ui| {
                        if n > 1 {
                            settings_row(ui, &pal, "Каждый элемент — в свой архив", "", |ui| {
                                if toggle(ui, &pal, *separate) {
                                    *separate = !*separate;
                                }
                            });
                        }
                        settings_row(ui, &pal, "Убрать исходные в корзину", "", |ui| {
                            if toggle(ui, &pal, *trash) {
                                *trash = !*trash;
                            }
                        });
                    });
                    let valid = *separate || fs_model::validate_name(archive::bare_name(name)).is_ok();
                    (ok, cancel) = footer(ui, &pal, "Сжать", valid, "Отмена");
                })
            }
            DialogKind::Extract { archive: zip, dest, subfolder, trash } => {
                let here = zip.parent().map(Path::to_path_buf).unwrap_or_default();
                let stem = archive::stem(zip);
                window(ctx, &pal, "dlg-extract", opened, 500.0, "Извлечь архив", |ui| {
                    ui.add(egui::Label::new(RichText::new(self.file_name_of(zip)).color(pal.text_dim)).truncate());
                    ui.add_space(12.0);
                    caption(ui, &pal, "Куда извлечь");
                    self.dest_picker(ui, dest, &here, actions);
                    ui.add_space(12.0);
                    settings_group(ui, &pal, "Дополнительно", |ui| {
                        settings_row(ui, &pal, "В отдельную папку", &format!("«{stem}»"), |ui| {
                            if toggle(ui, &pal, *subfolder) {
                                *subfolder = !*subfolder;
                            }
                        });
                        settings_row(ui, &pal, "Убрать архив в корзину", "", |ui| {
                            if toggle(ui, &pal, *trash) {
                                *trash = !*trash;
                            }
                        });
                    });
                    (ok, cancel) = footer(ui, &pal, "Извлечь", true, "Отмена");
                })
            }
            DialogKind::Password { archive: zip, text, wrong, show, .. } => {
                window(ctx, &pal, "dlg-password", opened, 440.0, "Архив под паролем", |ui| {
                    ui.add(egui::Label::new(RichText::new(self.file_name_of(zip)).color(pal.text_dim)).truncate());
                    ui.add_space(12.0);
                    if *wrong {
                        ui.label(RichText::new("Пароль не подошёл, попробуйте ещё раз").size(12.0).color(pal.danger));
                        ui.add_space(4.0);
                    } else {
                        caption(ui, &pal, "Введите пароль");
                    }
                    let w = ui.available_width();
                    field_ex(ui, &pal, "zip-password", text, "Пароль", w, focus, !*show);
                    ui.add_space(10.0);
                    settings_group(ui, &pal, "", |ui| {
                        settings_row(ui, &pal, "Показать пароль", "", |ui| {
                            if toggle(ui, &pal, *show) {
                                *show = !*show;
                            }
                        });
                    });
                    ui.label(RichText::new("Стриж помнит пароль, пока открыт, и нигде его не сохраняет").size(12.0).color(pal.text_faint));
                    (ok, cancel) = footer(ui, &pal, "Открыть", !text.is_empty(), "Отмена");
                })
            }
            DialogKind::Props { entry, attrs } => {
                let (r, done) = self.props_ui(ctx, opened, entry, attrs, actions);
                cancel = done;
                r
            }
            DialogKind::Report { title, lines } => window(ctx, &pal, "dlg-report", opened, 600.0, title, |ui| {
                ui.label(RichText::new(plural(lines.len(), "замечание", "замечания", "замечаний")).color(pal.text_dim));
                ui.add_space(10.0);
                egui::ScrollArea::vertical().max_height(280.0).auto_shrink([false, true]).show(ui, |ui| {
                    for l in lines.iter().take(300) {
                        ui.add(egui::Label::new(RichText::new(l).size(13.0).color(pal.text)).wrap().selectable(true));
                        ui.add_space(8.0);
                    }
                });
                let (ok, copy) = footer(ui, &pal, "Понятно", true, "Скопировать");
                if copy {
                    actions.push(Action::CopyText(lines.join("\r\n")));
                }
                if ok || copy {
                    actions.push(Action::DialogClose);
                }
            }),
            DialogKind::Crash { path, text } => window(
                ctx,
                &pal,
                "dlg-crash",
                opened,
                600.0,
                "В прошлый раз Стриж закрылся из-за ошибки",
                |ui| {
                    let t = "Отчёт сохранён только на этом компьютере. Если отправите его разработчику, ошибку будет проще найти. Имени пользователя в нём нет, но имена папок и файлов могут встретиться.";
                    ui.add(egui::Label::new(RichText::new(t).color(pal.text_dim)).wrap());
                    ui.add_space(12.0);
                    Frame::NONE.fill(pal.field).corner_radius(rad(10)).inner_margin(Margin::same(12)).show(ui, |ui| {
                        egui::ScrollArea::vertical().max_height(220.0).auto_shrink([false, true]).show(ui, |ui| {
                            ui.add(
                                egui::Label::new(RichText::new(text.as_str()).monospace().size(12.0).color(pal.text))
                                    .wrap()
                                    .selectable(true),
                            );
                        });
                    });
                    ui.add_space(8.0);
                    if ui.link("Показать файл отчёта в папке").clicked() {
                        actions.push(Action::ShowInFolder(path.clone()));
                        actions.push(Action::DialogClose);
                    }
                    let (ok, copy) = footer(ui, &pal, "Понятно", true, "Скопировать");
                    if copy {
                        actions.push(Action::CopyText(text.clone()));
                    }
                    if ok || copy {
                        actions.push(Action::DialogClose);
                    }
                },
            ),
            DialogKind::Welcome(step) => {
                let n = *step;
                let (title, hint) = [
                    ("Добро пожаловать в Стриж", "Выберите, как он будет выглядеть. Всё это потом можно поменять в настройках."),
                    ("Как показывать файлы", "Вид можно менять в любой папке: Ctrl+Shift+1 … 8."),
                    ("Стриж и Windows", "Можно оставить как есть и включить позже: Настройки → Запуск и Windows."),
                ][n.min(2)];
                let r = window(ctx, &pal, "dlg-welcome", opened, 560.0, title, |ui| {
                    ui.add(egui::Label::new(RichText::new(hint).color(pal.text_dim)).wrap());
                    ui.add_space(14.0);
                    match n {
                        0 => {
                            for (t, g, name, hint) in [
                                (ThemeChoice::System, glyph::PC, "Как в Windows", "Светлая или тёмная — вслед за системой"),
                                (ThemeChoice::Light, glyph::SUN, "Светлая", "Хорошо читается днём"),
                                (ThemeChoice::Dark, glyph::MOON, "Тёмная", "Не слепит вечером"),
                            ] {
                                let on = self.settings.theme == t;
                                if choice(ui, &pal, g, name, hint, on) {
                                    actions.push(Action::SetTheme(t));
                                }
                                ui.add_space(6.0);
                            }
                        }
                        1 => {
                            let now = crate::app::preset_of(self.settings.view, self.settings.look.tile);
                            for (i, g, hint) in [
                                (5, glyph::LIST, "Имя, дата и размер по столбцам"),
                                (2, glyph::GRID, "Удобно для картинок и видео"),
                                (6, glyph::PICTURE, "Значок и подписи рядом"),
                            ] {
                                if choice(ui, &pal, g, crate::app::PRESETS[i].name, hint, now == i) {
                                    actions.push(Action::Preset(i));
                                }
                                ui.add_space(6.0);
                            }
                        }
                        _ => {
                            super::settings::system_switches(self, ui, actions);
                        }
                    }
                    let (next, second) =
                        footer(ui, &pal, if n < 2 { "Дальше" } else { "Готово" }, true, if n == 0 { "Пропустить" } else { "Назад" });
                    match (next, second) {
                        (true, _) if n < 2 => actions.push(Action::WelcomeStep(n + 1)),
                        (_, true) if n > 0 => actions.push(Action::WelcomeStep(n - 1)),
                        (true, _) | (_, true) => actions.push(Action::DialogClose),
                        _ => {}
                    }
                });
                // Показали один раз — этого достаточно, даже если окно закроют на первом шаге.
                self.settings.welcomed = true;
                r
            }
            DialogKind::Admin { text, .. } => {
                window(ctx, &pal, "dlg-admin", opened, 460.0, "Нужны права администратора", |ui| {
                    ui.label(RichText::new(text.as_str()).color(pal.text_dim));
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("Windows покажет свой запрос. Права получит только эта операция.").size(13.0).color(pal.text_faint),
                    );
                    (ok, cancel) = footer(ui, &pal, "Продолжить", true, "Отмена");
                })
            }
            DialogKind::Trouble { job, ask } => {
                let job = *job;
                if !self.jobs.iter().any(|j| j.id == job && j.progress.lock().unwrap().ask.is_some()) {
                    actions.push(Action::DialogClose);
                }
                let title = if ask.full {
                    "Кончилось место на диске".to_string()
                } else {
                    format!("Не получилось: {}", plural(ask.lines.len(), "элемент", "элемента", "элементов"))
                };
                let hint = if ask.full {
                    "Освободите место, и копирование продолжится с этого же файла."
                } else {
                    "Остальное уже перенесено. Закройте программу, которая держит файл, или проверьте диск — и повторите."
                };
                let r = window(ctx, &pal, "dlg-trouble", opened, 600.0, &title, |ui| {
                    ui.add(egui::Label::new(RichText::new(hint).color(pal.text_dim)).wrap());
                    ui.add_space(12.0);
                    egui::ScrollArea::vertical()
                        .min_scrolled_height(40.)
                        .max_height((ctx.content_rect().height() - 294.).clamp(44., 240.))
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            for l in ask.lines.iter().take(300) {
                                ui.add(egui::Label::new(RichText::new(l).size(13.0).color(pal.text)).wrap().selectable(true));
                                ui.add_space(8.0);
                            }
                        });
                    let (again, skip) = footer(ui, &pal, "Повторить", true, if ask.full { "Остановить" } else { "Пропустить" });
                    if again || skip {
                        actions.push(Action::AnswerJob(job, again));
                    }
                });
                if r.0 {
                    actions.push(Action::AnswerJob(job, false));
                }
                (false, false)
            }
            DialogKind::Resume(lost) => {
                let Some(l) = lost else { return actions.push(Action::DialogClose) };
                let copy = l.head.kind == TransferKind::Copy;
                let title =
                    if copy { "Копирование прервалось" } else { "Перемещение прервалось" };
                window(ctx, &pal, "dlg-resume", opened, 520.0, title, |ui| {
                    let what = plural(l.left(), "элемент", "элемента", "элементов");
                    let t = format!(
                        "В прошлый раз Стриж не успел перенести всё в «{}»: {what}, {}.",
                        self.folder_title(&l.head.dest),
                        format_size(l.head.bytes)
                    );
                    ui.add(egui::Label::new(RichText::new(t).color(pal.text_dim)).wrap());
                    ui.add_space(14.0);
                    let forget = "Удалить только журнал. Файлы, включая временные, останутся на месте";
                    if let Some(p) = &l.last {
                        if let Some(bytes) = l.possible_partial_bytes {
                            ui.label(format!("Возможная незавершённая копия ({})", format_size(bytes)));
                            ui.label("Файл мог быть заменён. Стриж оставит его на месте. После восстановления сравните его с оригиналом.");
                            if ui.button("Скопировать путь к файлу").clicked() {
                                actions.push(Action::CopyText(p.display().to_string()));
                            }
                        }
                        ui.add(egui::Label::new(format!("Последний путь записи — {}", p.display())).wrap());
                    }
                    for (g, title, hint, go) in [
                        (glyph::CHECK, "Продолжить", "Сравним содержимое. Конфликты и незавершённые замены пропустим", true),
                        (glyph::CLOSE, "Забыть операцию", forget, false),
                    ] {
                        if choice(ui, &pal, g, title, hint, go) {
                            actions.push(Action::ResumeCopy(go));
                        }
                        ui.add_space(6.0);
                    }
                    if ui.button("Закрыть без изменений").clicked() {
                        actions.push(Action::DialogClose);
                    }
                })
            }
            DialogKind::Closing => window(ctx, &pal, "dlg-closing", opened, 500.0, "Операции ещё идут", |ui| {
                for j in self.jobs.iter().take(4) {
                    ui.add(egui::Label::new(RichText::new(&j.label).color(pal.text_dim)).truncate());
                    ui.add_space(4.0);
                }
                ui.add_space(10.0);
                for (g, title, hint, act) in [
                    (glyph::CHECK, "Дождаться и закрыть", "Окно закроется само, когда всё закончится", Action::Quit { wait: true }),
                    (glyph::CLOSE, "Прервать и закрыть", "Недоделанное будет убрано, готовое останется", Action::Quit { wait: false }),
                    (glyph::CHEVRON_RIGHT, "Не закрывать", "Продолжить работу", Action::DialogClose),
                ] {
                    if choice(ui, &pal, g, title, hint, matches!(act, Action::Quit { wait: true })) {
                        actions.push(act);
                    }
                    ui.add_space(6.0);
                }
                if self.jobs.is_empty() {
                    actions.push(Action::Quit { wait: true });
                }
            }),
            DialogKind::Conflict { dest, kind, conflicts, sources, .. } => {
                let replace_hint = if crate::platform::has_bin(dest) {
                    "Прежние файлы уйдут в корзину, папки объединятся"
                } else {
                    "Прежние файлы будут стёрты: на этом диске нет корзины"
                };
                let verb = if *kind == TransferKind::Copy { "Копирование" } else { "Перемещение" };
                window(ctx, &pal, "dlg-conflict", opened, 540.0, "Такие имена уже есть", |ui| {
                    ui.label(
                        RichText::new(if sources.len() == 1 {
                            format!("{verb} в «{}»: такое имя там уже есть.", self.folder_title(dest))
                        } else {
                            format!(
                                "{verb} в «{}»: {} из {} уже есть в этой папке.",
                                self.folder_title(dest),
                                plural(conflicts.len(), "элемент", "элемента", "элементов"),
                                sources.len()
                            )
                        })
                        .color(pal.text_dim),
                    );
                    if pal.interface == Interface::Pro {
                        ui.add(
                            egui::Label::new(RichText::new(dest.display().to_string()).monospace().size(12.).color(pal.accent)).truncate(),
                        )
                        .on_hover_text(dest.display().to_string());
                    }
                    ui.add_space(8.);
                    let max_h = (ctx.content_rect().height() - 390.).clamp(72., 232.);
                    ScrollArea::vertical().id_salt(("conflict-list", opened)).max_height(max_h).auto_shrink([false, true]).show_rows(
                        ui,
                        62.,
                        conflicts.len(),
                        |ui, range| {
                            for (src, dst) in &conflicts[range] {
                                self.conflict_row(ui, src, dst);
                            }
                        },
                    );
                    ui.add_space(10.0);
                    for (p, g, title, hint) in [
                        (Policy::KeepBoth, glyph::COPY, "Сохранить оба", "Новый получит имя с номером: «Имя (2)»"),
                        (Policy::Replace, glyph::REFRESH, "Заменить", replace_hint),
                        (Policy::Skip, glyph::CHEVRON_RIGHT, "Пропустить", "Добавятся только те, которых ещё нет"),
                    ] {
                        if choice(ui, &pal, g, title, hint, p == Policy::KeepBoth) {
                            actions.push(Action::ResolveConflict(p));
                        }
                        ui.add_space(6.0);
                    }
                    if super::enter_free(ui) {
                        actions.push(Action::ResolveConflict(Policy::KeepBoth));
                    }
                })
            }
            DialogKind::Taken { task, names } => {
                let zip = matches!(task, archive::Task::Zip { .. });
                let (one, folder) = (names.len() == 1, names.iter().all(|n| self.probe(n).is_some_and(|e| e.is_dir)));
                let title = match (zip, one) {
                    (true, true) => "Такой архив уже есть",
                    (true, false) => "Такие архивы уже есть",
                    (false, true) if folder => "Такая папка уже есть",
                    _ => "Такие имена уже есть",
                };
                let dest = names[0].parent().unwrap_or(Path::new("")).to_path_buf();
                let bin = crate::platform::has_bin(&dest);
                window(ctx, &pal, "dlg-taken", opened, 500.0, title, |ui| {
                    ui.label(RichText::new(format!("В папке «{}»:", self.folder_title(&dest))).color(pal.text_dim));
                    ui.add_space(8.0);
                    for n in names.iter().take(4) {
                        let info = self
                            .probe(n)
                            .map(|e| {
                                let d = e.modified.map(format_time).unwrap_or_default();
                                if e.is_dir { format!("папка, {d}") } else { format!("{}, {d}", format_size(e.size)) }
                            })
                            .unwrap_or_default();
                        ui.add(egui::Label::new(RichText::new(self.file_name_of(n)).font(semibold(13.5)).color(pal.text)).truncate());
                        ui.label(RichText::new(info).size(12.0).color(pal.text_faint));
                        ui.add_space(6.0);
                    }
                    if names.len() > 4 {
                        ui.label(RichText::new(format!("…и ещё {}", names.len() - 4)).size(12.0).color(pal.text_faint));
                    }
                    ui.add_space(8.0);
                    let old = match (bin, zip) {
                        (true, true) => "Прежний архив уйдёт в корзину",
                        (true, false) => "Совпавшие файлы уйдут в корзину, остальные останутся",
                        (false, true) => "Прежний архив будет стёрт: на этом диске нет корзины",
                        (false, false) => "Совпавшие файлы будут стёрты: на этом диске нет корзины",
                    };
                    let own = names[0].file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                    // По сети в каждом кадре не ходим — тогда без примера имени.
                    let both = if crate::platform::is_remote(&dest) {
                        "Имя (2)".to_string()
                    } else {
                        self.file_name_of(&fs_model::unique_path(&dest, &own))
                    };
                    if choice(ui, &pal, glyph::COPY, "Сохранить оба", &format!("Новое получит номер: «{both}»"), true)
                        || super::enter_free(ui)
                    {
                        actions.push(Action::ResolveTaken(Policy::KeepBoth));
                    }
                    ui.add_space(6.0);
                    if choice(ui, &pal, glyph::REFRESH, "Заменить", old, false) {
                        actions.push(Action::ResolveTaken(Policy::Replace));
                    }
                    ui.add_space(6.0);
                    if zip && matches!(task, archive::Task::Zip { name: Some(_), .. }) {
                        if choice(ui, &pal, glyph::RENAME, "Другое имя…", "Вернуться к окну сжатия", false) {
                            actions.push(Action::RenameTaken);
                        }
                    } else if choice(ui, &pal, glyph::CHEVRON_RIGHT, "Пропустить", "Добавится только то, чего ещё нет", false)
                    {
                        actions.push(Action::ResolveTaken(Policy::Skip));
                    }
                })
            }
            DialogKind::Batch { items, opts, planned } => window(
                ctx,
                &pal,
                "dlg-batch",
                opened,
                620.0,
                &format!("Переименовать {}", plural(items.len(), "элемент", "элемента", "элементов")),
                |ui| {
                    let before = format!("{opts:?}");
                    ui.horizontal(|ui| {
                        for (m, l) in [(Mode::Template, "По шаблону"), (Mode::Replace, "Заменить текст"), (Mode::Case, "Регистр букв")]
                        {
                            if segment(ui, &pal, l, opts.mode == m) {
                                opts.mode = m;
                            }
                        }
                    });
                    ui.add_space(12.0);
                    let w = ui.available_width();
                    match opts.mode {
                        Mode::Template => {
                            field(ui, &pal, "batch-tpl", &mut opts.template, "Отпуск {№}", w, focus);
                            ui.add_space(8.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                for (tok, tip) in
                                    [("{имя}", "Прежнее имя"), ("{№}", "Номер по порядку"), ("{дата}", "Дата изменения файла")]
                                {
                                    if tag_chip(ui, &pal, &format!("+ {tok}"), pal.accent, false).on_hover_text(tip).clicked() {
                                        opts.template.push_str(tok);
                                    }
                                }
                                ui.add_space(12.0);
                                ui.label(RichText::new("Начать с").size(12.5).color(pal.text_dim));
                                ui.add(egui::DragValue::new(&mut opts.start).range(0..=99_999));
                                ui.add_space(6.0);
                                ui.label(RichText::new("Цифр").size(12.5).color(pal.text_dim));
                                ui.add(egui::DragValue::new(&mut opts.digits).range(1..=6).speed(0.05));
                            });
                        }
                        Mode::Replace => {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 10.0;
                                field(ui, &pal, "batch-find", &mut opts.find, "Найти", (w - 10.0) / 2.0, focus);
                                field(ui, &pal, "batch-with", &mut opts.with, "Заменить на (можно пусто)", (w - 10.0) / 2.0, &mut false);
                            });
                        }
                        Mode::Case => {
                            ui.horizontal(|ui| {
                                for (c, l) in
                                    [(CaseOp::Lower, "строчные"), (CaseOp::Upper, "ПРОПИСНЫЕ"), (CaseOp::Sentence, "Как в предложении")]
                                {
                                    if segment(ui, &pal, l, opts.case == c) {
                                        opts.case = c;
                                    }
                                }
                            });
                        }
                    }
                    if before != format!("{opts:?}") || planned.len() != items.len() {
                        *planned = batch::plan(items, opts);
                    }
                    ui.add_space(12.0);
                    Frame::NONE
                        .fill(pal.card)
                        .stroke(Stroke::new(1.0, pal.card_border))
                        .corner_radius(rad(10))
                        .inner_margin(Margin::symmetric(12, 6))
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            let h = 26.0;
                            ScrollArea::vertical().max_height(h * 9.0).auto_shrink([false, true]).show_rows(
                                ui,
                                h,
                                planned.len(),
                                |ui, range| {
                                    for x in &planned[range] {
                                        batch_row(ui, &pal, x, h);
                                    }
                                },
                            );
                        });
                    let bad = planned.iter().filter(|x| x.error.is_some()).count();
                    let changed = planned.iter().filter(|x| x.new != x.old).count();
                    ui.add_space(8.0);
                    let (t, c) = if bad > 0 {
                        (format!("Нужно исправить: {bad}"), pal.danger)
                    } else {
                        (format!("Изменится: {changed} из {} · отменить можно через Ctrl+Z", planned.len()), pal.text_faint)
                    };
                    ui.label(RichText::new(t).size(12.0).color(c));
                    (ok, cancel) = footer(ui, &pal, "Переименовать", bad == 0 && changed > 0, "Отмена");
                },
            ),
        };
        if ok {
            actions.push(Action::DialogOk);
        } else if cancel || closed {
            actions.push(Action::DialogClose);
        }
    }

    fn file_name_of(&self, p: &Path) -> String {
        p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }

    fn conflict_row(&self, ui: &mut Ui, src: &Path, dst: &Path) {
        let pal = self.pal;
        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 62.0), Sense::hover());
        resp.on_hover_text(format!("{}\n→ {}", src.display(), dst.display()));
        let p = ui.painter();
        p.rect(r, rad(10), pal.card, Stroke::new(1.0, pal.card_border), StrokeKind::Inside);
        let (a, b) = (self.probe(src), self.probe(dst));
        if let Some(e) = &a {
            paint_entry_icon(p, Rect::from_center_size(pos2(r.left() + 28.0, r.center().y), vec2(34.0, 34.0)), e.kind, &e.ext, false);
        }
        let x = r.left() + 56.0;
        let g = elided(p, &self.file_name_of(src), semibold(13.5), pal.text, r.width() - 72.0);
        p.galley(pos2(x, r.top() + 7.0), g, pal.text);
        let order = a.as_ref().and_then(|e| e.modified).zip(b.as_ref().and_then(|e| e.modified)).map(|(x, y)| x.cmp(&y));
        let info = |e: &Option<Entry>| {
            e.as_ref().map(|e| {
                let d = e.modified.map(format_time).unwrap_or_default();
                if e.is_dir { format!("папка, {d}") } else { format!("{}, {d}", format_size(e.size)) }
            })
        };
        for (i, (label, e, fresh)) in
            [("Новый", &a, order == Some(std::cmp::Ordering::Greater)), ("В папке", &b, order == Some(std::cmp::Ordering::Less))]
                .into_iter()
                .enumerate()
        {
            let text = format!("{label}: {}{}", info(e).unwrap_or_default(), if fresh { " · свежее" } else { "" });

            let g = elided(p, &text, FontId::proportional(11.5), pal.text_dim, r.width() - 72.0);
            p.galley(pos2(x, r.top() + 26.0 + i as f32 * 15.0), g, pal.text_dim);
        }
    }

    // ---------------- быстрый просмотр (пробел) ----------------

    pub(super) fn quick_look(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let Some(opened) = self.quicklook else { return };
        let t = self.tab();
        let Some(ci) = t.cursor_index() else {
            self.quicklook = None;
            return;
        };
        let (total, e) = (t.view.len(), t.entry_at(ci).unwrap().clone());
        let pal = self.pal;
        let screen = ctx.content_rect();
        let k = anim::progress(opened, 0.0, 180.0);
        if k < 1.0 {
            ctx.request_repaint();
        }
        let back = Area::new(Id::new("ql-back")).order(Order::Middle).fixed_pos(screen.min).show(ctx, |ui| {
            let (r, resp) = ui.allocate_exact_size(screen.size(), reach::TAP);
            ui.painter().rect_filled(r, CornerRadius::ZERO, Color32::from_black_alpha((170.0 * k) as u8));
            resp
        });
        if back.inner.clicked() {
            actions.push(Action::QuickLook(false));
        }
        let size = vec2((screen.width() * 0.8).min(1180.0), screen.height() * 0.84) * (0.96 + 0.04 * k);
        let frame = Rect::from_center_size(screen.center(), size);
        // Большая картинка готовится в фоне; пока её нет — показываем уже готовую поменьше.
        let src = crate::thumbs::source_for(&e);
        let is_pdf = matches!(src, Some(crate::thumbs::Src::Pdf(_)));
        let tex = src.filter(|_| !is_pdf).and_then(|s| {
            let mut th = self.thumbs.borrow_mut();
            let icon = s == crate::thumbs::Src::ShellIcon;
            th.get(&e, if icon { 256 } else { 1600 }, s).map(|x| (x.0, icon)).or_else(|| th.peek(&e, 640).map(|t| (t, icon)))
        });
        let pv = self.preview_for(&e).clone();
        let is_md = matches!(pv, Preview::Markdown(..));
        Area::new(Id::new("ql")).order(Order::Foreground).fixed_pos(frame.min).show(ctx, |ui| {
            ui.set_opacity(k);
            let (r, _) = ui.allocate_exact_size(frame.size(), reach::TAP);
            let p = ui.painter().clone();
            p.rect(r, rad(16), pal.menu, Stroke::new(1.0, pal.border), StrokeKind::Inside);
            let head = Rect::from_min_size(r.min, vec2(r.width(), 58.0));
            let g = elided(&p, &e.name, semibold(16.0), pal.text, r.width() - 330.0);
            p.galley(head.min + vec2(20.0, 10.0), g, pal.text);
            let mut info = vec![e.kind_label()];
            if !e.is_dir {
                info.push(format_size(e.size));
            }
            info.extend(e.modified.map(format_time));
            info.push(format!("{} из {total}", ci + 1));
            p.text(head.min + vec2(20.0, 33.0), Align2::LEFT_TOP, info.join(" · "), FontId::proportional(12.0), pal.text_dim);
            let mut bx = ui.new_child(
                UiBuilder::new()
                    .max_rect(Rect::from_min_max(pos2(r.right() - 300.0, r.top() + 11.0), pos2(r.right() - 14.0, r.top() + 47.0)))
                    .layout(egui::Layout::right_to_left(Align::Center)),
            );
            if icon_button(&mut bx, &pal, glyph::CLOSE, "Закрыть (Esc или пробел)", true).clicked() {
                actions.push(Action::QuickLook(false));
            }
            if text_button(&mut bx, &pal, None, "Открыть", false, true).clicked() {
                actions.push(Action::QuickLook(false));
                actions.push(Action::OpenEntry(e.path.clone()));
            }
            if icon_button(&mut bx, &pal, glyph::CHEVRON_RIGHT, "Следующий (→)", ci + 1 < total).clicked() {
                actions.push(Action::QuickStep(1));
            }
            if icon_button(&mut bx, &pal, glyph::CHEVRON_LEFT, "Предыдущий (←)", ci > 0).clicked() {
                actions.push(Action::QuickStep(-1));
            }
            if is_md {
                let tip =
                    if self.md_source { "Показать оформленным" } else { "Показать исходный текст" };
                if icon_button(&mut bx, &pal, if self.md_source { glyph::EYE } else { glyph::CODE }, tip, true).clicked() {
                    self.md_source = !self.md_source;
                }
            }
            let body = Rect::from_min_max(pos2(r.left() + 16.0, head.bottom()), r.max - vec2(16.0, 16.0));
            p.rect_filled(body, rad(10), pal.content);
            if is_pdf {
                self.pdf_pages(ui, body, &e);
            } else if let Some((tex, icon)) = tex {
                let s = tex.size_vec2();
                let inner = body.shrink(8.0);
                let fit = (inner.width() / s.x).min(inner.height() / s.y);
                let rr = Rect::from_center_size(body.center(), s * if icon { fit.min(1.0) } else { fit.min(2.0) });
                p.image(tex.id(), rr, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            } else if let Preview::Text(s, cut) | Preview::Markdown(s, _, cut) = &pv {
                let mut c = ui.new_child(UiBuilder::new().max_rect(body.shrink2(vec2(4.0, 2.0))));
                let doc = match &pv {
                    Preview::Markdown(_, d, _) if !self.md_source => Some(d),
                    _ => None,
                };
                let id = ("ql-text", &e.path, doc.is_some());
                let page = body.height() * 0.9;
                let (mut by, mut home, mut end) = (0.0, false, false);
                ui.input(|i| {
                    for (key, d) in [(Key::ArrowDown, 70.0), (Key::ArrowUp, -70.0), (Key::PageDown, page), (Key::PageUp, -page)] {
                        by += d * i.num_presses(key) as f32;
                    }
                    (home, end) = (i.key_pressed(Key::Home), i.key_pressed(Key::End));
                });
                let mut area = if doc.is_some() { ScrollArea::vertical() } else { ScrollArea::both() }.id_salt(id).auto_shrink(false);
                let last = Id::new(id).with("last");
                // Удерживаем край, пока не закончится уже начатая плавная прокрутка.
                let (now, hold) = (c.input(|i| i.time), Id::new(id).with("hold"));
                if home || end {
                    c.data_mut(|d| d.insert_temp(hold, (now, end)));
                } else if by != 0.0 {
                    c.data_mut(|d| d.remove::<(f64, bool)>(hold));
                }
                if let Some((_, end)) = c.data(|d| d.get_temp::<(f64, bool)>(hold)).filter(|h| now - h.0 < 0.4) {
                    c.ctx().request_repaint();
                    let bottom = c.data(|d| d.get_temp::<f32>(last)).unwrap_or(0.0);
                    area = area.vertical_scroll_offset(if end { bottom } else { 0.0 });
                }
                let out = area.show(&mut c, |ui| {
                    if by != 0.0 {
                        ui.scroll_with_delta(vec2(0.0, -by));
                    }
                    let side = if doc.is_some() { ((ui.available_width() - 820.0) / 2.0).clamp(22.0, 200.0) } else { 14.0 };
                    Frame::NONE.inner_margin(Margin { left: side as i8, right: side as i8, top: 20, bottom: 26 }).show(ui, |ui| {
                        match doc {
                            Some(d) => {
                                ui.set_width(ui.available_width());
                                self.markdown(ui, &e.path, d, md::Look::FULL, actions);
                            }
                            None => {
                                let t = RichText::new(&**s).monospace().size(13.5).color(pal.text);
                                ui.add(egui::Label::new(t).selectable(true).extend());
                            }
                        }
                        if *cut {
                            ui.add_space(10.0);
                            ui.label(
                                RichText::new("Показано начало файла. Чтобы увидеть всё, откройте его").size(12.5).color(pal.text_faint),
                            );
                        }
                    });
                });
                c.data_mut(|d| d.insert_temp(last, (out.content_size.y - out.inner_rect.height()).max(0.0)));
            } else {
                paint_entry_icon(&p, Rect::from_center_size(body.center() - vec2(0.0, 24.0), vec2(180.0, 180.0)), e.kind, &e.ext, true);
                let waits =
                    src.is_some_and(|s| !self.thumbs.borrow().failed(&e, if s == crate::thumbs::Src::ShellIcon { 256 } else { 1600 }, s));
                if !waits && !e.is_dir {
                    let t = if e.cloud {
                        "Файл хранится только в облаке. Он скачается, когда вы его откроете"
                    } else {
                        "Для таких файлов просмотра нет"
                    };
                    p.text(body.center() + vec2(0.0, 92.0), Align2::CENTER_CENTER, t, FontId::proportional(14.0), pal.text_dim);
                }
            }
        });
    }
}

impl App {
    /// PDF в быстром просмотре: страницы одна под другой, готовятся по мере прокрутки.
    fn pdf_pages(&self, ui: &mut Ui, body: Rect, e: &Entry) {
        let pal = self.pal;
        let mut th = self.thumbs.borrow_mut();
        // Размер страниц узнаём по первой: у обычных документов они одинаковые.
        let first = th.get(e, 640, crate::thumbs::Src::Pdf(0));
        let (Some((first, _)), Some(n)) = (first, th.pdf_pages(&e.path)) else {
            if th.failed(e, 640, crate::thumbs::Src::Pdf(0)) {
                let c = body.center();
                paint_entry_icon(ui.painter(), Rect::from_center_size(c - vec2(0.0, 30.0), vec2(140.0, 140.0)), e.kind, &e.ext, true);
                let t = "Документ не удалось показать: он защищён паролем или повреждён";
                ui.painter().text(c + vec2(0.0, 74.0), Align2::CENTER_CENTER, t, FontId::proportional(14.0), pal.text_dim);
            } else {
                egui::Spinner::new().size(26.0).color(pal.accent).paint_at(ui, Rect::from_center_size(body.center(), vec2(26.0, 26.0)));
                ui.ctx().request_repaint_after(Duration::from_millis(60));
            }
            return;
        };
        let s = first.size_vec2();
        let pw = (body.width() - 72.0).clamp(100.0, 920.0);
        let page = vec2(pw, pw * s.y / s.x);
        let step = page.y + 14.0;
        let need = page.max_elem() * ui.ctx().pixels_per_point();
        let size = if need > 1700.0 { 2200 } else { 1600 };
        let id = ("ql-pdf", &e.path);
        let (mut by, mut home, mut end) = (0.0, false, false);
        ui.input(|i| {
            for (key, d) in
                [(Key::ArrowDown, 90.0), (Key::ArrowUp, -90.0), (Key::PageDown, body.height() * 0.9), (Key::PageUp, -body.height() * 0.9)]
            {
                by += d * i.num_presses(key) as f32;
            }
            home = i.key_pressed(Key::Home);
            end = i.key_pressed(Key::End);
        });
        let mut c = ui.new_child(UiBuilder::new().max_rect(body.shrink2(vec2(4.0, 0.0))));
        let mut area = ScrollArea::vertical().id_salt(id).auto_shrink(false);
        if home || end {
            area = area.vertical_scroll_offset(if home { 0.0 } else { step * n as f32 });
        }
        let out = area.show_viewport(&mut c, |ui, view| {
            ui.set_height(step * n as f32 + 14.0);
            if by != 0.0 {
                ui.scroll_with_delta(vec2(0.0, -by));
            }
            let o = ui.max_rect().min;
            let x = o.x + (ui.available_width() - page.x) / 2.0;
            let from = (view.top() / step).floor().max(0.0) as u32;
            let to = ((view.bottom() / step).ceil() as u32).min(n);
            // Сначала просим соседнюю, потом видимые: очередь отдаёт последние запросы первыми.
            if to < n {
                th.get(e, size, crate::thumbs::Src::Pdf(to));
            }
            for i in (from..to).rev() {
                let r = Rect::from_min_size(pos2(x, o.y + 14.0 + i as f32 * step), page);
                ui.painter().rect_filled(r, rad(3), Color32::WHITE);
                let full = th.get(e, size, crate::thumbs::Src::Pdf(i)).map(|t| t.0);
                let Some(tex) = full.or_else(|| (i == 0).then(|| first.clone())) else {
                    if !th.failed(e, size, crate::thumbs::Src::Pdf(i)) {
                        egui::Spinner::new()
                            .size(22.0)
                            .color(pal.accent)
                            .paint_at(ui, Rect::from_center_size(r.center(), vec2(22.0, 22.0)));
                    }
                    continue;
                };
                // Страница другой формы (альбомная) вписывается в тот же лист.
                let t = tex.size_vec2();
                let k = (r.width() / t.x).min(r.height() / t.y);
                let rr = Rect::from_center_size(r.center(), t * k);
                ui.painter().image(tex.id(), rr, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            }
        });
        let at = ((out.state.clamped_offset().y + body.height() * 0.4) / step).floor().clamp(0.0, n as f32 - 1.0) as u32 + 1;
        let g = ui.painter().layout_no_wrap(format!("{at} из {n}"), semibold(12.5), Color32::WHITE);
        let pill = Rect::from_center_size(pos2(body.center().x, body.bottom() - 24.0), g.size() + vec2(24.0, 12.0));
        ui.painter().rect_filled(pill, rad(14), Color32::from_black_alpha(180));
        ui.painter().galley(pill.min + vec2(12.0, 6.0), g, Color32::WHITE);
    }
}

/// Крупный вариант ответа в окне: значок, заголовок, пояснение.
fn choice(ui: &mut Ui, pal: &Palette, g: char, title: &str, hint: &str, primary: bool) -> bool {
    let width = ui.available_width();
    let help = ui.painter().layout(hint.to_owned(), FontId::proportional(12.5), pal.text_dim, (width - 60.).max(1.));
    let height: f32 = match pal.interface {
        Interface::Minimal => 44.,
        Interface::Fluent => 58.,
        Interface::Pro => 48.,
        _ => 52.,
    };
    let height = height.max(help.size().y + 32.);
    let (r, resp) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    let resp = resp.say(Wt::Button, format!("{title}. {hint}")).on_hover_text(format!("{title}\n{hint}"));
    let k = anim::flag(ui.ctx(), resp.id.with("hv"), resp.hovered(), 0.1);
    let p = ui.painter();
    let line = if primary { pal.accent } else { mix(pal.card_border, pal.accent, k * 0.6) };
    p.rect(r, rad(10), mix(pal.card, pal.hover_solid(), k), Stroke::new(1.0, line), StrokeKind::Inside);
    paint_glyph(p, pos2(r.left() + 24.0, r.center().y), g, 16.0, pal.accent);
    let caption = elided(p, title, semibold(14.), pal.text, (r.width() - 60.).max(1.));
    let top = r.center().y - (help.size().y + 20.) / 2.;
    p.galley(pos2(r.left() + 48., top), caption, pal.text);
    p.galley(pos2(r.left() + 48., top + 20.), help, pal.text_dim);
    resp.clicked()
}

fn batch_row(ui: &mut Ui, pal: &Palette, x: &batch::Planned, h: f32) {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    let p = ui.painter();
    let half = r.width() / 2.0;
    let f = FontId::proportional(13.0);
    let g = elided(p, &x.old, f.clone(), pal.text_faint, half - 24.0);
    p.galley(pos2(r.left(), r.center().y - g.size().y / 2.0), g, pal.text_faint);
    paint_glyph(p, pos2(r.left() + half - 8.0, r.center().y), glyph::CHEVRON_RIGHT, 9.0, pal.text_faint);
    let col = if x.error.is_some() {
        pal.danger
    } else if x.new == x.old {
        pal.text_faint
    } else {
        pal.text
    };
    let g = elided(p, &x.new, f, col, half - 8.0);
    p.galley(pos2(r.left() + half + 8.0, r.center().y - g.size().y / 2.0), g, col);
    if let Some(e) = &x.error {
        resp.on_hover_text(e);
    }
}
