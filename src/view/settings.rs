//! Настройки и персонализация. Всё меняется сразу — результат виден за окном.

use super::dialogs::{field, window};
use super::*;
use crate::app::{Flag, JournalTab, PickFor, Start};
use crate::keys;
use crate::look::{self, Accent, Density, Look};

const PAGES: &[(char, &str)] = &[
    (glyph::PALETTE, "Стиль"),
    (glyph::PICTURE, "Фон и шрифт"),
    (glyph::FOLDER, "Файлы и папки"),
    (glyph::GRID, "Части окна"),
    (glyph::KEYBOARD, "Клавиши"),
    (glyph::RECENT, "История"),
    (glyph::PC, "Запуск и Windows"),
    (glyph::INFO, "О программе"),
];

/// Два переключателя связи с Windows: они есть и в настройках, и в знакомстве.
pub(super) fn system_switches(app: &App, ui: &mut Ui, actions: &mut Vec<Action>) {
    let pal = app.pal;
    let on = app.default_explorer;
    settings_row(
        ui,
        &pal,
        "Проводник по умолчанию",
        "Папки, диски, ZIP и Win+E. Прежние привязки сохраняются",
        |ui| {
            if toggle(ui, &pal, on) {
                actions.push(Action::SetDefaultExplorer(!on));
            }
        },
    );
    if on {
        let w = app.watching;
        settings_row(
            ui,
            &pal,
            "Кнопки «Открыть папку» в программах",
            "Вместо проводника Windows откроется Стриж",
            |ui| {
                if toggle(ui, &pal, w) {
                    actions.push(Action::SetWatch(!w));
                }
            },
        );
    }
}

fn rgb(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

impl App {
    pub(super) fn settings_window(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let pal = self.pal;
        if self.key_wait.is_none() && !Popup::is_any_open(ctx) && self.cmdk.is_none() {
            let step = ctx.input_mut(|i| {
                if i.consume_key(egui::Modifiers::COMMAND, Key::PageDown) {
                    1
                } else if i.consume_key(egui::Modifiers::COMMAND, Key::PageUp) {
                    PAGES.len() - 1
                } else {
                    0
                }
            });
            if step != 0 {
                self.settings_page = (self.settings_page + step) % PAGES.len();
            }
        }
        let h = (ctx.content_rect().height() - 144.0).clamp(132.0, 600.0);
        let mut l = self.settings.look.clone();
        let (closed, outside) = window(ctx, &pal, "settings", self.settings_opened, 860.0, "Настройки", |ui| {
            let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
            let page = if area.width() < 796. || h < 264. {
                let mut header =
                    ui.new_child(UiBuilder::new().max_rect(Rect::from_min_size(area.min, vec2(area.width(), 36.))).id_salt("section"));
                header.spacing_mut().interact_size.y = 32.;
                let mut page = self.settings_page.min(PAGES.len() - 1);
                egui::ComboBox::from_id_salt("section-picker")
                    .width(area.width())
                    .height((h - 16.).max(96.))
                    .selected_text(format!("Раздел · {}", PAGES[page].1))
                    .show_ui(&mut header, |ui| {
                        for (i, (_, name)) in PAGES.iter().enumerate() {
                            ui.selectable_value(&mut page, i, *name);
                        }
                    })
                    .response
                    .on_hover_text("Сменить раздел · Ctrl+PgUp / Ctrl+PgDn");
                if page != self.settings_page {
                    self.settings_page = page;
                    self.key_wait = None;
                }
                Rect::from_min_max(area.min + vec2(0., 42.), area.max)
            } else {
                let nav = Rect::from_min_size(area.min, vec2(190.0, h));
                // В низком окне строки сжимаются, чтобы поместились все.
                let step = (h / PAGES.len() as f32).min(match pal.interface {
                    Interface::Minimal => 32.,
                    Interface::Pro => 36.,
                    Interface::Fluent => 46.,
                    Interface::Personal => 40.,
                });
                if h >= step * PAGES.len() as f32 + 36. {
                    ui.painter().text(
                        nav.left_bottom() + vec2(12., -10.),
                        Align2::LEFT_BOTTOM,
                        pal.interface.label().0,
                        semibold(13.),
                        pal.accent,
                    );
                }
                for (i, (g, name)) in PAGES.iter().enumerate() {
                    let r = Rect::from_min_size(nav.min + vec2(0.0, i as f32 * step), vec2(nav.width(), step - 4.0));
                    let resp = ui.interact(r, Id::new(("set-page", i)), Sense::click());
                    let on = self.settings_page == i;
                    let resp = resp.say_on(Wt::Tab, on, *name).on_hover_text("Сменить раздел · Ctrl+PgUp / Ctrl+PgDn");
                    ui.painter().rect_filled(
                        r,
                        rad(9),
                        if on && pal.interface == Interface::Minimal {
                            Color32::TRANSPARENT
                        } else if on {
                            pal.selection
                        } else {
                            hover_fill(ui, resp.id, resp.hovered(), &pal)
                        },
                    );
                    if on && matches!(pal.interface, Interface::Minimal | Interface::Pro) {
                        ui.painter().rect_filled(Rect::from_min_size(r.min + vec2(0., 5.), vec2(3., r.height() - 10.)), rad(2), pal.accent);
                    }
                    paint_glyph(ui.painter(), pos2(r.left() + 20.0, r.center().y), *g, 15.0, if on { pal.accent } else { pal.text_dim });
                    let f = if on { semibold(14.0) } else { FontId::proportional(14.0) };
                    ui.painter().text(pos2(r.left() + 42.0, r.center().y), Align2::LEFT_CENTER, *name, f, pal.text);
                    use crate::update::State;
                    if i == PAGES.len() - 1 && matches!(self.update, State::Found(_) | State::Loading(..) | State::Ready(..)) {
                        ui.painter().circle_filled(pos2(r.right() - 14.0, r.center().y), 4.0, pal.accent);
                    }
                    if resp.clicked() {
                        self.settings_page = i;
                        self.key_wait = None;
                    }
                }
                Rect::from_min_max(pos2(nav.right() + 22.0, area.top()), area.max)
            };
            let mut c = ui.new_child(UiBuilder::new().max_rect(page).id_salt("set-body"));
            ScrollArea::vertical().id_salt(("set", self.settings_page)).auto_shrink(false).show(&mut c, |ui| {
                ui.spacing_mut().item_spacing.y = match pal.interface {
                    Interface::Minimal => 3.,
                    Interface::Pro => 5.,
                    Interface::Fluent => 9.,
                    _ => 6.,
                };
                match self.settings_page {
                    0 => self.page_style(ui, &mut l, actions),
                    1 => self.page_picture(ui, &mut l, actions),
                    2 => self.page_files(ui, &mut l, actions),
                    3 => self.page_parts(ui, &mut l, actions),
                    4 => self.page_keys(ui, actions),
                    5 => self.page_history(ui, actions),
                    6 => self.page_system(ui, actions),
                    _ => self.page_about(ui, actions),
                }
                ui.add_space(12.0);
            });
        });
        if l != self.settings.look {
            actions.push(Action::SetLook(Box::new(l)));
        }
        if self.key_wait.is_none() && (closed || outside) {
            actions.push(Action::CloseSettings);
        }
    }

    fn page_style(&self, ui: &mut Ui, l: &mut Look, actions: &mut Vec<Action>) {
        let pal = self.pal;
        head(ui, &pal, "Интерфейс");
        let gap = 10.0;
        let width = (ui.available_width() - 2.0 * gap) / 3.0;
        let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), 124.0), Sense::hover());
        for (i, mode) in look::Interface::MODES.into_iter().enumerate() {
            let (name, hint) = mode.label();
            let at = area.min + vec2(i as f32 * (width + gap), 0.0);
            let r = Rect::from_min_size(at, vec2(width, 78.0));
            let on = l.interface == mode;
            let response = ui.interact(Rect::from_min_size(at, vec2(width, 120.0)), Id::new(("interface", i)), Sense::click()).say_on(
                Wt::Tab,
                on,
                format!("{name}, {hint}"),
            );
            let sample = self.settings.interface_look(mode);
            let colors = Palette::build(pal.dark, &sample, self.sys_accent);
            let p = ui.painter();
            miniature(p, r, &colors, &sample);
            p.rect_stroke(
                r,
                rad(9),
                Stroke::new(
                    if on { 2.5 } else { 1.0 },
                    if on {
                        pal.accent
                    } else if response.hovered() {
                        pal.text_dim
                    } else {
                        pal.border
                    },
                ),
                StrokeKind::Inside,
            );
            p.text(r.center_bottom() + vec2(0., 13.), Align2::CENTER_CENTER, name, semibold(14.), pal.text);
            response.clone().on_hover_text(hint);
            p.text(
                r.center_bottom() + vec2(0., 32.),
                Align2::CENTER_CENTER,
                if on {
                    "Выбран"
                } else if width < 120. {
                    match mode {
                        Interface::Fluent => "Крупнее",
                        Interface::Minimal => "Компактно",
                        _ => "Фильтры",
                    }
                } else {
                    hint
                },
                FontId::proportional(12.),
                if on { pal.accent } else { pal.text_dim },
            );
            if response.clicked() {
                actions.push(Action::SwitchInterface(mode));
            }
        }
        if segment(ui, &pal, "Мой стиль", l.interface == look::Interface::Personal) {
            actions.push(Action::SwitchInterface(look::Interface::Personal));
        }
        ui.label(RichText::new("У каждого режима свои настройки. Тема окна общая.").size(12.5).color(pal.text_dim));
        ui.label(
            RichText::new(match l.interface {
                Interface::Minimal => "Главная списком, компактные меню и настройки.",
                Interface::Pro => "Больше истории на главной, сочетания клавиш под значками команд.",
                Interface::Fluent => "Крупные карточки папок, подписи под значками команд и широкие вкладки настроек.",
                Interface::Personal => "Сохранённое оформление и привычный размер меню.",
            })
            .size(13.)
            .color(pal.text),
        );
        ui.collapsing("Готовые стили для текущего режима", |ui| {
            let presets = look::presets();
            let per = if ui.available_width() < 480. { 2 } else { 3 };
            let gap = 10.0;
            let w = (ui.available_width() - gap * (per as f32 - 1.0)) / per as f32;
            let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), presets.len().div_ceil(per) as f32 * 112.0), Sense::hover());
            for (i, (name, dark, look)) in presets.iter().enumerate() {
                let at = area.min + vec2((i % per) as f32 * (w + gap), (i / per) as f32 * 112.0);
                let r = Rect::from_min_size(at, vec2(w, 78.0));
                let dark_now = dark.unwrap_or(pal.dark);
                let resp = ui
                    .interact(Rect::from_min_size(at, vec2(w, 100.0)), Id::new(("preset", i)), Sense::click())
                    .say(Wt::Button, format!("Стиль {name}"));
                // Своя картинка при смене стиля остаётся.
                let keep = Look {
                    interface: l.interface,
                    picture: l.picture.clone(),
                    dim: l.dim,
                    blur: l.blur,
                    under_all: l.under_all,
                    tile: l.tile,
                    ..look.clone()
                };
                let on = keep == *l && dark_now == pal.dark;
                miniature(ui.painter(), r, &Palette::build(dark_now, look, self.sys_accent), look);
                let line = if on {
                    Stroke::new(2.0, pal.accent)
                } else {
                    Stroke::new(1.0, if resp.hovered() { pal.text_faint } else { pal.border })
                };
                ui.painter().rect_stroke(r, rad(9), line, StrokeKind::Outside);
                ui.painter().text(
                    pos2(r.center().x, r.bottom() + 12.0),
                    Align2::CENTER_CENTER,
                    *name,
                    if on { semibold(12.5) } else { FontId::proportional(12.5) },
                    if on { pal.text } else { pal.text_dim },
                );
                if resp.clicked() {
                    actions.push(Action::ApplyStyle(*dark, Box::new(keep.clone())));
                    *l = keep;
                }
            }
        });
        head(ui, &pal, "Цвета");
        group(ui, &pal, |ui| {
            settings_row(ui, &pal, "Тема", "", |ui| {
                let now = self.settings.theme;
                for (c, n) in [(ThemeChoice::System, "Как в Windows"), (ThemeChoice::Dark, "Тёмная"), (ThemeChoice::Light, "Светлая")]
                {
                    if segment(ui, &pal, n, now == c) {
                        actions.push(Action::SetTheme(c));
                    }
                }
            });
            let list = if pal.dark { look::DARK } else { look::LIGHT };
            let name = if pal.dark { &mut l.dark } else { &mut l.light };
            let hint = format!("{name} — для {} темы", if pal.dark { "тёмной" } else { "светлой" });
            settings_row(ui, &pal, "Оттенок окна", &hint, |ui| {
                if swatch(ui, &pal, "own-tint", None, name == look::OWN_TINT, "Свой оттенок") {
                    open_picker(ui, "tint", name == look::OWN_TINT);
                    *name = look::OWN_TINT.into();
                }
                for (n, c) in list.iter().rev() {
                    if swatch(ui, &pal, n, Some(rgb(*c)), name == n, n) {
                        *name = n.to_string();
                    }
                }
            });
            if name == look::OWN_TINT && picker_open(ui, "tint") {
                picker(ui, &pal, "tint", &mut l.tint);
            }
            let hint = match l.accent {
                Accent::Own => "Сумерки, цвет Стрижа".to_string(),
                Accent::System => "Как в Windows".into(),
                Accent::Custom(c) => {
                    look::ACCENTS.iter().find(|a| a.1 == c).map_or_else(|| format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2]), |a| a.0.into())
                }
            };
            settings_row(ui, &pal, "Основной цвет", &hint, |ui| {
                let own = matches!(l.accent, Accent::Custom(c) if !look::ACCENTS.iter().any(|a| a.1 == c));
                if swatch(ui, &pal, "own-accent", None, own, "Свой цвет") {
                    open_picker(ui, "accent", own);
                    if !own {
                        l.accent = Accent::Custom([0x4F, 0x8A, 0xF0]);
                    }
                }
                for (n, c) in look::ACCENTS.iter().rev() {
                    if swatch(ui, &pal, n, Some(rgb(*c)), l.accent == Accent::Custom(*c), n) {
                        l.accent = Accent::Custom(*c);
                    }
                }
                if let Some(c) = self.sys_accent
                    && swatch(ui, &pal, "sys", Some(rgb(c)), l.accent == Accent::System, "Как в Windows")
                {
                    l.accent = Accent::System;
                }
                let kometa = if pal.dark { crate::theme::DUSK_DARK } else { crate::theme::DUSK_LIGHT };
                if swatch(ui, &pal, "kometa", Some(rgb(kometa)), l.accent == Accent::Own, "Сумерки, цвет Стрижа") {
                    l.accent = Accent::Own;
                }
            });
            if let Accent::Custom(c) = &mut l.accent
                && !look::ACCENTS.iter().any(|a| a.1 == *c)
                && picker_open(ui, "accent")
            {
                picker(ui, &pal, "accent", c);
            }
            settings_row(ui, &pal, "Скругление углов", "", |ui| {
                slider(ui, &pal, "round", &mut l.round, 0.0..=2.0, 190.0);
            });
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if text_button(ui, &pal, None, "Сохранить в файл", false, false)
                .on_hover_text("Файл стиля с картинкой фона — его можно отправить другу")
                .clicked()
            {
                actions.push(Action::ExportStyle);
            }
            if text_button(ui, &pal, None, "Загрузить из файла…", false, false).clicked() {
                actions.push(Action::PickFolder(PickFor::Style));
            }
            if let Some((b, t)) = &self.look_before
                && (b != l || *t != self.settings.theme)
                && text_button(ui, &pal, None, "Вернуть как было", false, false).clicked()
            {
                actions.push(Action::SetTheme(*t));
                *l = b.clone();
            }
        });
    }

    fn page_picture(&self, ui: &mut Ui, l: &mut Look, actions: &mut Vec<Action>) {
        let pal = self.pal;
        head(ui, &pal, "Картинка на фоне");
        group(ui, &pal, |ui| {
            let name = l.picture.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned());
            settings_row(
                ui,
                &pal,
                &short(name.as_deref().unwrap_or("Не выбрана"), 34),
                "Или правый щелчок по картинке → «Сделать фоном»",
                |ui| {
                    if text_button(ui, &pal, None, "Выбрать…", false, false).clicked() {
                        actions.push(Action::PickFolder(PickFor::Picture));
                    }
                    if l.picture.is_some() && text_button(ui, &pal, None, "Убрать", false, false).clicked() {
                        l.picture = None;
                    }
                },
            );
            if l.picture.is_some() {
                settings_row(
                    ui,
                    &pal,
                    "Затемнение",
                    "Чем сильнее, тем лучше читается текст",
                    |ui| {
                        slider(ui, &pal, "dim", &mut l.dim, 0.2..=0.97, 190.0);
                    },
                );
                settings_row(ui, &pal, "Размыть", "", |ui| l.blur ^= toggle(ui, &pal, l.blur));
                settings_row(
                    ui,
                    &pal,
                    "Под всем окном",
                    "Иначе — только под списком файлов",
                    |ui| l.under_all ^= toggle(ui, &pal, l.under_all),
                );
            }
        });
        head(ui, &pal, "Шрифт");
        group(ui, &pal, |ui| {
            let own = !l.font.is_empty() && !look::FONTS.iter().any(|f| f.0 == l.font);
            let mut items: Vec<(String, String)> = vec![("Segoe UI — обычный".into(), String::new())];
            let dir = std::env::var_os("WINDIR").map(|w| PathBuf::from(w).join("Fonts")).unwrap_or_default();
            items.extend(
                look::FONTS.iter().filter(|f| cfg!(not(windows)) || dir.join(f.1).is_file()).map(|f| (f.0.to_string(), f.0.to_string())),
            );
            if own {
                let n = Path::new(&l.font).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                items.push((format!("{n} — свой файл"), l.font.clone()));
            }
            for (label, id) in items {
                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
                let on = l.font == id;
                let resp = resp.say_on(Wt::RadioButton, on, format!("Шрифт {label}"));
                let p = ui.painter();
                p.rect_filled(r.expand2(vec2(8.0, 0.0)), rad(7), hover_fill(ui, resp.id, resp.hovered(), &pal));
                p.text(r.left_center(), Align2::LEFT_CENTER, label, FontId::proportional(14.0), if on { pal.accent } else { pal.text });
                if on {
                    paint_glyph(p, pos2(r.right() - 8.0, r.center().y), glyph::CHECK, 13.0, pal.accent);
                }
                if resp.clicked() {
                    l.font = id;
                }
            }
            note(ui, &pal, "Свой шрифт: найдите файл .ttf или .otf в Стриже и выберите в меню «Сделать шрифтом Стрижа».");
        });
        head(ui, &pal, "Размер интерфейса");
        group(ui, &pal, |ui| {
            let auto = self.settings.zoom_auto;
            let z = self.settings.zoom.clamp(0.8, 1.5);
            let hint = if auto {
                format!("Авто: {} % под этот экран", (self.applied_zoom * 100.0).round())
            } else {
                "Ctrl+колесо мыши".into()
            };
            settings_row(ui, &pal, "Масштаб", &hint, |ui| {
                for k in [1.25f32, 1.1, 1.0, 0.9] {
                    if segment(ui, &pal, &format!("{}%", (k * 100.0).round()), !auto && (z - k).abs() < 0.01) {
                        actions.push(Action::SetZoom(k));
                    }
                }
                if segment(ui, &pal, "Авто", auto) {
                    actions.push(Action::SetZoomAuto);
                }
            });
            let a = self.settings.animations;
            settings_row(ui, &pal, "Анимации", "Плавные переходы и появление", |ui| {
                if toggle(ui, &pal, a) {
                    actions.push(Action::SetAnimations(!a));
                }
            });
        });
    }

    fn page_files(&self, ui: &mut Ui, l: &mut Look, actions: &mut Vec<Action>) {
        let pal = self.pal;
        head(ui, &pal, "Список");
        group(ui, &pal, |ui| {
            settings_row(ui, &pal, "Строки таблицы", "", |ui| {
                for (d, n) in [(Density::Roomy, "Просторные"), (Density::Normal, "Обычные"), (Density::Compact, "Плотные")]
                {
                    if segment(ui, &pal, n, l.density == d) {
                        l.density = d;
                    }
                }
            });
            let sort = self.settings.sort;
            settings_row(
                ui,
                &pal,
                "Папки всегда сверху",
                "Иначе они идут вперемешку с файлами",
                |ui| {
                    if toggle(ui, &pal, !sort.mixed) {
                        actions.push(Action::SetSort(SortSpec { mixed: !sort.mixed, ..sort }));
                    }
                },
            );
            settings_row(
                ui,
                &pal,
                "Размер значков",
                "Ещё он есть в строке состояния и в меню «Вид»",
                |ui| {
                    slider(ui, &pal, "tile", &mut l.tile, 0.6..=3.0, 190.0);
                },
            );
            let s = &self.settings;
            settings_row(
                ui,
                &pal,
                "Помнить вид каждой папки",
                "Раскладка и сортировка — у каждой свои",
                |ui| {
                    if toggle(ui, &pal, s.remember_views) {
                        actions.push(Action::SetFlag(Flag::RememberViews, !s.remember_views));
                    }
                },
            );
            if s.remember_views {
                settings_row(ui, &pal, "Вид для всех", "Сбросит личные виды папок", |ui| {
                    if text_button(ui, &pal, None, "Взять текущий", false, false).clicked() {
                        actions.push(Action::CommonView);
                    }
                });
            }
            settings_row(
                ui,
                &pal,
                "Открывать одним щелчком",
                "Выделять — с Ctrl или рамкой",
                |ui| {
                    if toggle(ui, &pal, s.single_click) {
                        actions.push(Action::SetFlag(Flag::SingleClick, !s.single_click));
                    }
                },
            );
            settings_row(
                ui,
                &pal,
                "Архивы открывать в Стриже",
                "ZIP, RAR, 7z, TAR и другие — как обычную папку",
                |ui| {
                    if toggle(ui, &pal, s.archives_here) {
                        actions.push(Action::SetFlag(Flag::ArchivesHere, !s.archives_here));
                    }
                },
            );
            let on = self.settings.instant;
            let hint = match crate::index::state().filter(|_| on) {
                Some((size, _)) => format!("Список имён файлов хранится только у вас: {}", format_size(size)),
                None => "Стриж запомнит имена файлов на дисках; список хранится только у вас".to_string(),
            };
            settings_row(ui, &pal, "Мгновенный поиск", &hint, |ui| {
                if toggle(ui, &pal, on) {
                    actions.push(Action::SetFlag(Flag::Instant, !on));
                }
            });
            settings_row(ui, &pal, "Скрытые файлы", "", |ui| {
                if toggle(ui, &pal, s.show_hidden) {
                    actions.push(Action::ToggleHidden);
                }
            });
        });
        head(ui, &pal, "Папки");
        group(ui, &pal, |ui| {
            let list = look::FOLDER_COLORS;
            let cols = ((ui.available_width() / 46.).floor() as usize).clamp(1, list.len());
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), list.len().div_ceil(cols) as f32 * 46. + 6.), Sense::hover());
            for (i, (n, c)) in list.iter().enumerate() {
                let c0 = r.min + vec2(23. + (i % cols) as f32 * 46., 26. + (i / cols) as f32 * 46.);
                let b = Rect::from_center_size(c0, vec2(42.0, 42.0));
                let resp = ui.interact(b, Id::new(("fold-col", i)), Sense::click());
                let on = l.folder == Some(*c) || (i == 0 && l.folder.is_none());
                ui.painter().rect_filled(
                    b,
                    rad(9),
                    if on && pal.interface == Interface::Minimal {
                        Color32::TRANSPARENT
                    } else if on {
                        pal.selection
                    } else {
                        hover_fill(ui, resp.id, resp.hovered(), &pal)
                    },
                );
                icons::paint_folder_as(ui.painter(), b.shrink(6.0), false, Some(*c), None);
                if on {
                    ui.painter().rect_stroke(b, rad(9), Stroke::new(1.5, pal.accent), StrokeKind::Inside);
                }
                if resp.on_hover_text(*n).say_on(Wt::RadioButton, on, format!("Цвет папок: {n}")).clicked() {
                    l.folder = (i > 0).then_some(*c);
                }
            }
            note(ui, &pal, "Отдельной папке можно дать свой цвет и значок: правый щелчок → «Вид папки».");
            if !self.settings.folder_looks.is_empty() {
                note(ui, &pal, &format!("Своих папок: {}", self.settings.folder_looks.len()));
            }
        });
    }

    fn page_parts(&self, ui: &mut Ui, l: &mut Look, actions: &mut Vec<Action>) {
        let pal = self.pal;
        head(ui, &pal, "Что показывать");
        group(ui, &pal, |ui| {
            for (id, name, hint) in look::PARTS {
                settings_row(ui, &pal, name, hint, |ui| {
                    if toggle(ui, &pal, l.shown(id)) {
                        l.toggle(id);
                    }
                });
                if *id == "side" {
                    settings_row(ui, &pal, "Панель сведений", &keys::label("Alt+P"), |ui| {
                        if toggle(ui, &pal, self.settings.preview) {
                            actions.push(Action::TogglePreview);
                        }
                    });
                }
            }
        });
    }

    fn page_keys(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let pal = self.pal;
        let mut q = ui.data(|d| d.get_temp::<String>(Id::new("keys-q"))).unwrap_or_default();
        let w = ui.available_width() - 14.0;
        field(ui, &pal, "keys-find", &mut q, "Найти команду", w, &mut false);
        ui.data_mut(|d| d.insert_temp(Id::new("keys-q"), q.clone()));
        ui.add_space(4.0);
        let q = q.to_lowercase();
        group(ui, &pal, |ui| {
            for (id, name, _) in keys::COMMANDS.iter().filter(|c| c.1.to_lowercase().contains(&q)) {
                let own = self.settings.keys.contains_key(*id);
                let wait = self.key_wait.as_deref() == Some(id);
                let label = if wait {
                    "Нажмите клавиши…".to_string()
                } else {
                    keys::current(&self.settings.keys, id).map(|c| c.show()).unwrap_or_default()
                };
                settings_row(ui, &pal, name, "", |ui| {
                    let said = format!("{name}: {label}");
                    let g = ui.painter().layout_no_wrap(label, FontId::proportional(13.0), if own || wait { pal.accent } else { pal.text });
                    let (r, resp) = ui.allocate_exact_size(vec2(g.size().x + 24.0, 28.0), Sense::click());
                    let line = Stroke::new(1.0, if wait || resp.hovered() { pal.accent } else { pal.border });
                    ui.painter().rect(r, rad(7), pal.field, line, StrokeKind::Inside);
                    ui.painter().galley(r.center() - g.size() / 2.0, g, pal.text);
                    if resp.on_hover_text("Нажмите, чтобы назначить другие клавиши. Esc — отмена").say(Wt::Button, said).clicked()
                    {
                        self.key_wait = (!wait).then(|| id.to_string());
                    }
                    if own && icon_button(ui, &pal, glyph::REFRESH, "Вернуть обычные", true).clicked() {
                        actions.push(Action::SetKey(id.to_string(), None));
                    }
                });
            }
        });
        if !self.settings.keys.is_empty() && text_button(ui, &pal, None, "Вернуть все обычные", false, false).clicked() {
            for k in self.settings.keys.keys() {
                actions.push(Action::SetKey(k.clone(), None));
            }
        }
    }

    fn page_history(&self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let pal = self.pal;
        let on = self.settings.keep_history;
        head(ui, &pal, "История");
        group(ui, &pal, |ui| {
            settings_row(
                ui,
                &pal,
                "Вести историю",
                "Папки, файлы и пути. Хранится только на этом компьютере",
                |ui| {
                    if toggle(ui, &pal, on) {
                        actions.push(Action::SetFlag(Flag::History, !on));
                    }
                },
            );
            let n = self.settings.visits.len();
            settings_row(
                ui,
                &pal,
                "Журнал",
                &format!("{}, {}", plural(n, "запись", "записи", "записей"), keys::label("Ctrl+Shift+H")),
                |ui| {
                    if text_button(ui, &pal, None, "Открыть", false, false).clicked() {
                        actions.push(Action::OpenJournal(JournalTab::Folders));
                    }
                    if text_button(ui, &pal, None, "Очистить всё", false, false).clicked() {
                        actions.push(Action::ClearHistory(0));
                    }
                },
            );
        });
        note(ui, &pal, &keyed("Недавние места видны и в строке пути (Ctrl+L), и по правому щелчку на «Назад» и «Вперёд»."));
    }

    fn page_about(&self, ui: &mut Ui, actions: &mut Vec<Action>) {
        use crate::update::{self, State};
        let pal = self.pal;
        head(ui, &pal, &format!("Стриж {}", env!("CARGO_PKG_VERSION")));
        group(ui, &pal, |ui| {
            if update::REPO.is_none() {
                settings_row(ui, &pal, "Обновления", "Новые версии пока присылает автор", |_| {});
                return;
            }
            let size = |n| format_size(n);
            let (hint, button) = match &self.update {
                State::Idle => ("Стриж спрашивает о новой версии у GitHub".to_string(), Some(("Проверить", Action::CheckUpdate, false))),
                State::Checking => ("Проверяю…".into(), None),
                State::Latest => ("У вас последняя версия".into(), Some(("Проверить", Action::CheckUpdate, false))),
                State::Found(r) => (format!("Вышла версия {} ({})", r.version, size(r.size)), Some(("Скачать", Action::GetUpdate, true))),
                State::Loading(r, n) => (format!("Скачиваю {}: {} из {}", r.version, size(*n), size(r.size)), None),
                State::Ready(r, _) => (
                    format!("Версия {} готова. Стриж закроется и откроется снова", r.version),
                    Some(("Обновить", Action::InstallUpdate, true)),
                ),
                State::Failed(e) => (e.clone(), Some(("Ещё раз", Action::CheckUpdate, false))),
            };
            settings_row(ui, &pal, "Обновление", &hint, |ui| {
                if let Some((name, act, main)) = button
                    && text_button(ui, &pal, None, name, false, main).clicked()
                {
                    actions.push(act);
                }
            });
            if let State::Loading(r, n) = &self.update {
                let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 10.0), Sense::hover());
                let bar = Rect::from_min_size(bar.min, vec2(bar.width(), 4.0));
                ui.painter().rect_filled(bar, rad(2), pal.field);
                let k = (*n as f32 / r.size.max(1) as f32).clamp(0.0, 1.0);
                ui.painter().rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * k, 4.0)), rad(2), pal.accent);
            }
            let on = self.settings.update_check;
            settings_row(
                ui,
                &pal,
                "Проверять раз в день",
                "О вас и ваших файлах ничего не передаётся",
                |ui| {
                    if toggle(ui, &pal, on) {
                        actions.push(Action::SetFlag(Flag::UpdateCheck, !on));
                    }
                },
            );
        });
        if let State::Found(r) | State::Loading(r, _) | State::Ready(r, _) = &self.update
            && !r.notes.trim().is_empty()
        {
            head(ui, &pal, &format!("Что будет в {}", r.version));
            group(ui, &pal, |ui| {
                ui.add_space(6.0);
                for l in r.notes.lines().map(|l| l.trim().trim_start_matches(['-', '*', '#']).trim()).filter(|l| !l.is_empty()).take(30) {
                    bullet(ui, &pal, l);
                }
            });
        }
        head(ui, &pal, "Что нового");
        group(ui, &pal, |ui| {
            for (i, (v, lines)) in update::changes().iter().enumerate() {
                ui.add_space(if i == 0 { 6.0 } else { 10.0 });
                ui.label(RichText::new(*v).font(semibold(13.5)).color(pal.text));
                ui.add_space(4.0);
                for l in lines {
                    bullet(ui, &pal, l);
                }
            }
        });
        head(ui, &pal, "Если что-то не так");
        group(ui, &pal, |ui| {
            settings_row(
                ui,
                &pal,
                "Сведения для разработчика",
                "Версии, система и последние записи журнала",
                |ui| {
                    if text_button(ui, &pal, None, "Скопировать", false, false).clicked() {
                        actions.push(Action::CopyText(crate::crash::compose("Сообщение от пользователя")));
                    }
                    if let Some(p) = crate::log::path().filter(|_| text_button(ui, &pal, None, "Журнал", false, false).clicked()) {
                        actions.push(Action::OpenOwn(p));
                    }
                },
            );
            let near = |n: &str| std::env::current_exe().ok().and_then(|e| Some(e.parent()?.join(n))).unwrap_or_default();
            settings_row(
                ui,
                &pal,
                "Лицензии",
                "Стриж — MIT. Внутри — движок UnRAR и открытые библиотеки",
                |ui| {
                    if text_button(ui, &pal, None, "UnRAR", false, false).clicked() {
                        actions.push(Action::OpenOwn(near("LICENSE-UnRAR.txt")));
                    }
                    if text_button(ui, &pal, None, "Библиотеки", false, false).clicked() {
                        actions.push(Action::OpenOwn(near("THIRD-PARTY.txt")));
                    }
                },
            );
        });
    }

    fn page_system(&self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let pal = self.pal;
        head(ui, &pal, "При запуске открывать");
        group(ui, &pal, |ui| {
            let s = &self.settings.start;
            let hint = match s {
                Start::Last => "Вкладки прошлого раза".to_string(),
                Start::Home => "Главная".into(),
                Start::Folder(p) => p.display().to_string(),
            };
            settings_row(ui, &pal, "Начинать с", &short_mid(&hint, 44), |ui| {
                if segment(ui, &pal, "Папка…", matches!(s, Start::Folder(_))) {
                    actions.push(Action::PickFolder(PickFor::Start));
                }
                if segment(ui, &pal, "Главная", *s == Start::Home) {
                    actions.push(Action::SetStart(Start::Home));
                }
                if segment(ui, &pal, "Как закрыли", *s == Start::Last) {
                    actions.push(Action::SetStart(Start::Last));
                }
            });
        });
        head(ui, &pal, "Папки из других мест");
        group(ui, &pal, |ui| {
            let on = self.settings.outside_tabs;
            settings_row(
                ui,
                &pal,
                "Открывать вкладкой",
                "В уже открытом окне, а не в новом",
                |ui| {
                    if toggle(ui, &pal, on) {
                        actions.push(Action::SetFlag(Flag::OutsideTabs, !on));
                    }
                },
            );
        });
        head(ui, &pal, "Windows");
        group(ui, &pal, |ui| {
            let on = self.default_explorer;
            system_switches(self, ui, actions);
            if on {
                note(
                    ui,
                    &pal,
                    "Работает небольшой фоновый помощник, он запускается вместе с Windows. «Этот компьютер», Корзина и Панель управления остаются в проводнике.",
                );
            }
            let t = if on {
                let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
                format!("Используется {exe}. Если переместите программу — включите заново.")
            } else {
                "Корзина, Панель управления и другие особые места по-прежнему открываются в проводнике Windows. Выключение всё возвращает как было."
                    .to_string()
            };
            note(ui, &pal, &t);
        });
    }
}

fn head(ui: &mut Ui, pal: &Palette, t: &str) {
    ui.add_space(4.0);
    ui.label(RichText::new(t).font(semibold(15.0)).color(pal.text));
    ui.add_space(2.0);
}

fn bullet(ui: &mut Ui, pal: &Palette, t: &str) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.label(RichText::new("•").size(13.0).color(pal.accent));
        ui.add(egui::Label::new(RichText::new(t).size(13.0).color(pal.text_dim)).wrap());
    });
    ui.add_space(4.0);
}

fn note(ui: &mut Ui, pal: &Palette, t: &str) {
    ui.add(egui::Label::new(RichText::new(t).size(12.0).color(pal.text_faint)).wrap());
    ui.add_space(6.0);
}

fn group(ui: &mut Ui, pal: &Palette, add: impl FnOnce(&mut Ui)) {
    Frame::NONE
        .fill(pal.card)
        .stroke(Stroke::new(1.0, pal.card_border))
        .corner_radius(rad(12))
        .inner_margin(Margin::symmetric(16, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            add(ui)
        });
}

/// Поле выбора цвета появляется по щелчку на радужном кружке, повторный щелчок прячет его.
fn open_picker(ui: &Ui, id: &str, already: bool) {
    let was = picker_open(ui, id) && already;
    ui.data_mut(|d| d.insert_temp(Id::new(("picker-open", id)), !was));
}

fn picker_open(ui: &Ui, id: &str) -> bool {
    ui.data(|d| d.get_temp(Id::new(("picker-open", id)))).unwrap_or(false)
}

/// Кружок цвета; без цвета — радужный «свой».
fn swatch(ui: &mut Ui, pal: &Palette, id: &str, c: Option<Color32>, on: bool, tip: &str) -> bool {
    let (r, _) = ui.allocate_exact_size(vec2(25.0, 28.0), Sense::hover());
    let resp = ui.interact(r, Id::new(("swatch", id)), Sense::click()).say_on(Wt::RadioButton, on, tip);
    let p = ui.painter();
    let q = 9.0 + anim::flag(ui.ctx(), resp.id.with("hv"), resp.hovered(), 0.1);
    match c {
        Some(c) => {
            p.circle(r.center(), q, c, Stroke::new(1.0, mix(pal.border, pal.text_faint, 0.4)));
        }
        None => {
            for i in 0..12 {
                let a = |k: f32| {
                    let t = (i as f32 + k) / 12.0 * std::f32::consts::TAU;
                    r.center() + vec2(t.cos(), t.sin()) * q
                };
                let h: Color32 = egui::ecolor::Hsva::new(i as f32 / 12.0, 0.75, 0.95, 1.0).into();
                p.add(Shape::convex_polygon(vec![r.center(), a(0.0), a(1.05)], h, Stroke::NONE));
            }
        }
    }
    if on {
        p.circle_stroke(r.center(), q + 2.5, Stroke::new(2.0, pal.text));
    }
    resp.on_hover_text(tip).clicked()
}

/// Выбор своего цвета: поле «насыщенность и яркость», полоса оттенков и код.
fn picker(ui: &mut Ui, pal: &Palette, id: &str, c: &mut [u8; 3]) {
    use egui::ecolor::Hsva;
    let mem = Id::new(("picker", id));
    // Оттенок помним отдельно: у серого и чёрного его нет.
    let (mut h, last): (Hsva, [u8; 3]) = ui.data(|d| d.get_temp(mem)).unwrap_or((Hsva::from(rgb(*c)), *c));
    if last != *c {
        let n = Hsva::from(rgb(*c));
        h = Hsva { h: if n.s < 0.01 { h.h } else { n.h }, ..n };
    }
    let before = h;
    let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), 132.0), Sense::hover());
    let sv = Rect::from_min_size(area.min + vec2(0.0, 2.0), vec2(area.width() - 130.0, 92.0));
    let hue = Rect::from_min_size(pos2(sv.left(), sv.bottom() + 12.0), vec2(sv.width(), 14.0));
    let col = |h: f32, s: f32, v: f32| Color32::from(Hsva::new(h, s, v, 1.0));
    let grid = |p: &Painter, r: Rect, nx: usize, ny: usize, f: &dyn Fn(f32, f32) -> Color32| {
        let mut m = egui::Mesh::default();
        for y in 0..=ny {
            for x in 0..=nx {
                let (u, v) = (x as f32 / nx as f32, y as f32 / ny as f32);
                m.colored_vertex(r.min + vec2(u * r.width(), v * r.height()), f(u, v));
                if x < nx && y < ny {
                    let i = (y * (nx + 1) + x) as u32;
                    let w = nx as u32 + 1;
                    m.add_triangle(i, i + 1, i + w);
                    m.add_triangle(i + 1, i + w, i + w + 1);
                }
            }
        }
        p.add(Shape::mesh(m));
    };
    let at = |ui: &Ui, r: Rect, k: &str| {
        let resp = ui.interact(r.expand(4.0), mem.with(k), Sense::CLICK | Sense::DRAG);
        let p = resp.interact_pointer_pos().filter(|_| resp.dragged() || resp.clicked())?;
        Some((((p.x - r.left()) / r.width()).clamp(0.0, 1.0), ((p.y - r.top()) / r.height()).clamp(0.0, 1.0)))
    };
    if let Some((x, y)) = at(ui, sv, "sv") {
        (h.s, h.v) = (x, 1.0 - y);
    }
    if let Some((x, _)) = at(ui, hue, "hue") {
        h.h = x.min(0.999);
    }
    let p = ui.painter();
    grid(p, sv, 16, 10, &|u, v| col(h.h, u, 1.0 - v));
    grid(p, hue, 24, 1, &|u, _| col(u, 0.85, 0.95));
    let now = col(h.h, h.s, h.v);
    let dot = sv.min + vec2(h.s * sv.width(), (1.0 - h.v) * sv.height());
    p.circle(dot, 7.0, now, Stroke::new(2.0, Color32::WHITE));
    p.circle_stroke(dot, 8.5, Stroke::new(1.0, Color32::from_black_alpha(120)));
    let k = Rect::from_center_size(pos2(hue.left() + h.h * hue.width(), hue.center().y), vec2(8.0, 20.0));
    p.rect(k, CornerRadius::same(4), col(h.h, 0.85, 0.95), Stroke::new(2.0, Color32::WHITE), StrokeKind::Inside);
    if h != before {
        *c = [now.r(), now.g(), now.b()];
    }
    // Образец и код цвета.
    let side = Rect::from_min_max(pos2(sv.right() + 16.0, sv.top()), pos2(area.right(), hue.bottom()));
    ui.painter().rect(
        Rect::from_min_size(side.min, vec2(side.width(), 66.0)),
        rad(9),
        rgb(*c),
        Stroke::new(1.0, pal.border),
        StrokeKind::Inside,
    );
    let code = format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2]);
    let tid = mem.with("hex");
    let focused = ui.memory(|m| m.has_focus(tid));
    let mut text = if focused { ui.data(|d| d.get_temp::<String>(tid)).unwrap_or(code) } else { code };
    let fr = Rect::from_min_size(side.min + vec2(0.0, 78.0), vec2(side.width(), 34.0));
    ui.painter().rect(fr, rad(8), pal.field, Stroke::new(1.0, if focused { pal.accent } else { pal.border }), StrokeKind::Inside);
    let te = TextEdit::singleline(&mut text).id(tid).frame(Frame::NONE).vertical_align(Align::Center).desired_width(f32::INFINITY);
    if ui.put(fr.shrink2(vec2(10.0, 0.0)), te).changed() {
        let t = text.trim().trim_start_matches('#');
        if t.len() == 6
            && let Ok(v) = u32::from_str_radix(t, 16)
        {
            *c = [(v >> 16) as u8, (v >> 8) as u8, v as u8];
        }
    }
    ui.add_space(8.0);
    ui.data_mut(|d| {
        d.insert_temp(tid, text);
        d.insert_temp(mem, (h, *c));
    });
}

/// Маленькое окно Kometa в цветах стиля.
fn miniature(p: &Painter, r: Rect, pal: &Palette, l: &Look) {
    let q = |n: f32| CornerRadius::same((n * l.round).min(9.0) as u8);
    let p = p.with_clip_rect(r.intersect(p.clip_rect()));
    p.rect_filled(r, rad(9), pal.content);
    let side = Rect::from_min_max(r.min, pos2(r.left() + r.width() * 0.3, r.bottom()));
    p.rect_filled(side, rad(9), pal.sidebar);
    p.rect_filled(Rect::from_min_size(r.min, vec2(r.width(), 13.0)), rad(6), pal.window);
    for i in 0..4 {
        let y = r.top() + 22.0 + i as f32 * 12.0;
        let a = Rect::from_min_size(pos2(r.left() + 6.0, y), vec2(side.width() - 12.0, 8.0));
        p.rect_filled(a, q(4.0), if i == 1 { pal.selection } else { Color32::TRANSPARENT });
        p.circle_filled(a.left_center() + vec2(5.0, 0.0), 2.5, if i == 1 { pal.accent } else { pal.text_faint });
        p.line_segment([a.left_center() + vec2(11.0, 0.0), a.right_center() - vec2(4.0, 0.0)], Stroke::new(1.5, pal.border));
    }
    let fc = l.folder.unwrap_or(look::FOLDER_COLORS[0].1);
    if !l.shown("cards") {
        let count = if l.density == Density::Compact { 6 } else { 4 };
        let step = 50.0 / count as f32;
        for i in 0..count {
            let y = r.top() + 19.0 + i as f32 * step;
            let row = Rect::from_min_size(pos2(side.right() + 4., y), vec2(r.right() - side.right() - 8., step - 1.));
            if i == 1 {
                p.rect_filled(row, q(3.), pal.selection);
            }
            p.circle_filled(row.left_center() + vec2(5., 0.), 2., if i == 1 { pal.accent } else { pal.text_dim });
            p.line_segment([row.left_center() + vec2(11., 0.), row.center() + vec2(6., 0.)], Stroke::new(1.5, pal.text_dim));
            p.line_segment([row.right_center() - vec2(18., 0.), row.right_center() - vec2(4., 0.)], Stroke::new(1., pal.text_faint));
        }
        p.rect_filled(Rect::from_min_size(r.min, vec2(r.width(), 3.)), q(2.), pal.accent);
        return;
    }
    for i in 0..3 {
        let c = pos2(side.right() + 20.0 + i as f32 * 26.0, r.top() + 34.0);
        icons::paint_folder_as(&p, Rect::from_center_size(c, vec2(20.0, 20.0)), false, Some(fc), None);
        p.line_segment([c + vec2(-7.0, 15.0), c + vec2(7.0, 15.0)], Stroke::new(1.5, pal.text_dim));
    }
    let b = Rect::from_min_size(pos2(r.right() - 38.0, r.bottom() - 17.0), vec2(30.0, 10.0));
    p.rect_filled(b, q(4.0), pal.accent);
}
