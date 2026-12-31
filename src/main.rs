// Без консольного окна в релизной сборке Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod anim;
mod app;
mod archive;
#[cfg(windows)]
mod associations;
mod batch;
mod cloud;
mod crash;
mod create;
mod drop_in;
mod dupes;
mod elevate;
mod fs_model;
mod history;
mod icons;
mod inbox;
mod index;
mod insides;
mod keys;
mod layout;
mod log;
mod look;
mod markdown;
mod moving;
mod notify;
mod office;
mod ops;
mod palette;
mod pdf;
mod platform;
mod resume;
mod safety;
mod search;
mod shellmenu;
mod space;
mod store;
mod theme;
mod thumbs;
mod unpack;
mod update;
mod view;
mod watch;

use std::path::PathBuf;

use eframe::egui;

impl eframe::App for app::App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // Системное перетаскивание блокирует поток до отпускания кнопки, поэтому начинаем его в кадре
        // после запроса: на экране уже нет нашей подсказки, и она не «застывает».
        if let Some((paths, mv)) = self.os_drag_request.take()
            && let Some(hwnd) = self.hwnd
            && platform::primary_button_down()
        {
            // Файлы из открытого ZIP сначала распаковываем во временную папку.
            let in_zip = paths.iter().any(|p| archive::split_virtual(p).is_some());
            // Другой программе файлы нужны сразу, поэтому большой объём так не отдаём: окно бы замерло.
            if in_zip && archive::virtual_size(&paths) > 300 << 20 {
                self.toast("Слишком много для перетаскивания из архива. Нажмите Ctrl+C и вставьте файлы в нужной папке", true);
                return;
            }
            match archive::materialize(&paths) {
                Ok(real) => {
                    let preview = thumbs::drag_preview_png(&real);
                    let result = platform::start_os_drag(hwnd, &real, mv && !in_zip, preview);
                    self.inject_release = true;
                    match result {
                        Ok(_) => self.refresh_all(),
                        Err(e) => self.toast(e, true),
                    }
                }
                Err(e) => {
                    let zip = paths.first().and_then(|p| archive::split_virtual(p)).map(|x| x.0).unwrap_or_default();
                    self.archive_error(&zip, e, app::Action::Refresh);
                }
            }
            ctx.request_repaint();
        }
        self.remap_keys(&ctx);
        self.translate_text_clipboard(&ctx);
        self.process_messages();
        self.guard_close(&ctx);
        self.next_dialog(&ctx);
        self.thumbs.get_mut().poll(&ctx);
        self.apply_theme(&ctx);
        self.poll_changes(&ctx);
        self.update_title(&ctx);
        self.draw(ui);
        self.raise_when_ready(&ctx);
        self.measure();
    }

    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        if self.inject_release {
            self.inject_release = false;
            raw.events.push(egui::Event::PointerButton {
                pos: egui::Pos2::new(-1.0, -1.0),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            });
            raw.events.push(egui::Event::PointerGone);
        }
    }

    fn save(&mut self, _storage: &mut dyn eframe::Storage) {
        self.sync_settings();
    }

    fn auto_save_interval(&self) -> std::time::Duration {
        std::time::Duration::from_secs(20)
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        let c = self.pal.window;
        [c.r() as f32 / 255.0, c.g() as f32 / 255.0, c.b() as f32 / 255.0, 1.0]
    }
}

/// Какой графический движок использовать. На Windows по умолчанию DirectX 12 (wgpu):
/// он есть везде, включая виртуальные машины и удалённый рабочий стол (программный WARP).
/// Если запустить не удалось — перезапускаемся на OpenGL.
fn renderer() -> eframe::Renderer {
    match std::env::var("KOMETA_RENDERER").as_deref() {
        Ok("glow") | Ok("opengl") => eframe::Renderer::Glow,
        Ok("wgpu") | Ok("dx12") => eframe::Renderer::Wgpu,
        _ => eframe::Renderer::Glow,
    }
}

/// Windows передаёт корень диска как "C:\" — по правилам командной строки последняя
/// кавычка экранируется и приходит `C:"`. Приводим такие пути в порядок.
fn clean_arg(a: &str) -> String {
    let t = a.trim().trim_matches('"');
    if t.len() == 2 && t.ends_with(':') { format!("{t}\\") } else { t.to_string() }
}

/// Ключ «открыть ещё одно окно»: оно не восстанавливает вкладки прошлого раза.
pub const NEW_WINDOW: &str = "--new-window";

fn main() {
    let raw: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    if advisor::run(&raw) { return; }
    #[cfg(windows)]
    if raw.len() == 1 && raw[0] == "--restore-shell-bindings" {
        if associations::apply(false, true).is_err() {
            std::process::exit(2)
        }
        return;
    }
    if raw.first().is_some_and(|a| a == pdf::FLAG) {
        return pdf::child_main(&raw[1..]);
    }
    if raw.first().is_some_and(|a| a == insides::FLAG) {
        return insides::child_main(&raw[1..]);
    }
    if raw.first().is_some_and(|a| a == unpack::FLAG) {
        return unpack::child_main(&raw[1..]);
    }
    if raw.first().is_some_and(|a| a == elevate::FLAG) {
        return elevate::child_main(&raw[1..]);
    }
    if raw.first().is_some_and(|a| a == shellmenu::FLAG) {
        return shellmenu::child_main();
    }
    if raw.first().is_some_and(|a| a == watch::FLAG) {
        return watch::child_main();
    }
    if raw.first().is_some_and(|a| a == watch::GUARD) {
        return watch::guard_main(&raw[1..]);
    }
    // Установщик просит перенять то, что было включено у прежней программы.
    if raw.first().is_some_and(|a| a == moving::ADOPT) {
        return moving::adopt(&raw[1..]);
    }
    moving::bring_settings();
    // Strizh.exe "C:\путь" — открыть папку (пункт «Открыть в Kometa», двойной щелчок по папке,
    // если Kometa выбрана проводником по умолчанию).
    let fresh = raw.first().is_some_and(|a| a == NEW_WINDOW);
    // Помощник передаёт папку и файлы, которые нужно в ней выделить.
    let show = raw.first().filter(|a| *a == watch::SHOW).and_then(|_| watch::parse_show(&raw[1..]));
    let arg = raw.get(usize::from(fresh || raw.first().is_some_and(|a| a == watch::SHOW))).cloned().filter(|a| !a.is_empty());
    if let Some(a) = &arg {
        let text = a.to_string_lossy();
        // Особые места Windows (Корзина, Панель управления, «shell:…») Kometa не показывает —
        // отдаём их проводнику Windows, чтобы ничего не сломалось.
        if text.starts_with("::") || text.to_ascii_lowercase().starts_with("shell:") {
            let _ = platform::open_in_system_explorer(a);
            return;
        }
    }
    let mut missing = None;
    let start = arg
        .map(|a| PathBuf::from(clean_arg(&a.to_string_lossy())))
        .map(|p| std::path::absolute(&p).unwrap_or(p))
        .filter(|p| {
            let there = p.exists();
            if !there {
                missing = Some(p.clone());
            }
            there
        })
        // Архив открываем как папку, другой файл — его папку.
        .map(|p| match p.parent() {
            Some(d) if p.is_file() && !archive::is_archive(&p) => (d.to_path_buf(), vec![p]),
            _ => (p, Vec::new()),
        });
    // Windows запускает нас «внутри» открываемой папки. Останься мы в ней, папку нельзя было бы удалить или
    // переименовать, а флешку — извлечь.
    if let Some(d) = std::env::current_exe().ok().as_deref().and_then(std::path::Path::parent) {
        let _ = std::env::set_current_dir(d);
    }
    let to_front = show.is_some();
    let later = show.as_ref().and_then(|s| s.1.clone());
    let (start, select) = show.map(|s| (s.0, Vec::new())).or(start).map_or((None, Vec::new()), |(d, s)| (Some(d), s));
    // Kometa уже открыта — показываем папку вкладкой в ней.
    let ask = start.as_ref().filter(|_| !fresh);
    let ask = ask.map(|dir| inbox::Request { dir: dir.clone(), files: select.clone(), later: later.clone() });
    if inbox::send_or_start(ask.as_ref()) {
        return;
    }
    std::thread::spawn(|| {
        batch::recover();
        archive::cleanup_temp();
    });
    crash::install();
    #[cfg(feature = "wine")]
    match std::env::var("STRIZH_TEST_CRASH").as_deref() {
        Ok("panic") => panic!("пробное падение"),
        // SAFETY: обращение по нулевому адресу здесь и нужно.
        Ok("fault") => unsafe { std::ptr::null_mut::<u8>().add(8).write_volatile(1) },
        _ => {}
    }
    let renderer = renderer();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Стриж")
            .with_app_id("Strizh")
            .with_inner_size([1320.0, 840.0])
            .with_min_inner_size([720.0, 460.0])
            .with_icon(icons::window_icon()),
        renderer,
        persist_window: true,
        // Ctrl+C/X/V и Shift+Del обрабатываем сами: иначе egui «съедает» Ctrl+V,
        // когда в буфере файлы (а не текст), и превращает Shift+Del в «Вырезать».
        clipboard_shortcuts: false,
        centered: true,
        ..Default::default()
    };
    let start2 = start.clone();
    let result = eframe::run_native(
        "Strizh",
        options,
        Box::new(move |cc| {
            let mut app = app::App::new(cc, start2.clone(), fresh);
            app.select_at_start(select.clone());
            if let Some(p) = &missing {
                app.toast(format!("Не найдено: {}", p.display()), true);
            }
            if let Some(f) = later.clone() {
                app.select_later(f);
            }
            if to_front {
                // Окно открыл фоновый помощник: без просьбы Windows оставила бы его под другими окнами.
                cc.egui_ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            Ok(Box::new(app))
        }),
    );
    if let Err(e) = result {
        let fallback_tried = std::env::var_os("KOMETA_FALLBACK").is_some();
        if !fallback_tried {
            // Перезапуск с другим рендерером отдельным процессом (цикл событий нельзя создать дважды).
            if let Ok(exe) = std::env::current_exe() {
                let mut cmd = std::process::Command::new(exe);
                cmd.args(std::env::args_os().skip(1))
                    .env("KOMETA_RENDERER", if renderer == eframe::Renderer::Glow { "wgpu" } else { "glow" })
                    .env("KOMETA_FALLBACK", "1");
                if cmd.spawn().is_ok() {
                    return;
                }
            }
        }
        platform::fatal_error(&format!(
            "Не удалось запустить графический интерфейс.\n\n{e}\n\nОбновите драйвер видеокарты и попробуйте снова."
        ));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn drive_root_arg() {
        assert_eq!(super::clean_arg("C:\""), "C:\\");
        assert_eq!(super::clean_arg("D:"), "D:\\");
        assert_eq!(super::clean_arg("C:\\Users\\x"), "C:\\Users\\x");
        assert_eq!(super::clean_arg("\"C:\\Папка с пробелом\""), "C:\\Папка с пробелом");
    }
}

mod cleanup;
mod advisor;
