use super::*;
const SCREENS: [(f32, f32, f32); 6] =
    [(720., 460., 1.), (800., 500., 1.25), (1366., 768., 1.), (1920., 1080., 1.25), (2560., 1600., 1.5), (3840., 2160., 2.)];
fn input(w: f32, h: f32, dpi: f32) -> egui::RawInput {
    let mut i = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(w / dpi, h / dpi))), ..Default::default() };
    i.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(dpi);
    i
}
#[test]
fn preview14_contrast() {
    let mut failures = 0;
    for mode in Interface::MODES {
        for dark in [true, false] {
            let p = Palette::build(dark, &mode.initial(), None);
            for (name, c) in [("text", p.text), ("dim", p.text_dim), ("faint", p.text_faint), ("accent", p.accent)] {
                let min = [p.window, p.chrome, p.menu, p.content, p.card, p.field, p.sidebar]
                    .into_iter()
                    .map(|b| crate::theme::contrast(c, b))
                    .fold(f32::MAX, f32::min);
                println!("{mode:?} dark={dark} {name} min={min:.2}");
                failures += usize::from(min < 4.5);
            }
            for b in [p.accent, p.accent_hover] {
                failures += usize::from(crate::theme::contrast(b, p.on_accent) < 4.5);
            }
        }
    }
    assert_eq!(failures, 0);
}
#[test]
fn preview14_layout() {
    let dir = tempfile::tempdir().unwrap();
    if std::env::var_os("STRIZH_AUDIT14_CHILD").is_none() {
        std::fs::write(dir.path().join("settings.json"), r#"{"welcomed":true,"instant":false,"update_check":false}"#).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "view::audit::preview14_layout", "--nocapture"])
            .env("STRIZH_TEST_PROFILE", dir.path())
            .env("STRIZH_AUDIT14_CHILD", "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let ctx = egui::Context::default();
    let cc = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut app = App::new(&cc, Some(dir.path().to_path_buf()), true);
    crate::anim::set_reduced(true);
    audit_keys(&mut app, &ctx);
    audit_surfaces(&mut app, &ctx, dir.path());
    let mut count = 0;
    let mut bad = 0;
    for mode in Interface::MODES {
        app.settings.look = mode.initial();
        for dark in [true, false] {
            app.pal = Palette::build(dark, &app.settings.look, None);
            crate::theme::apply(&ctx, &app.pal);
            for (w, h, dpi) in SCREENS {
                for page in 0..8 {
                    app.settings_page = page;
                    let mut render = || ctx.run_ui(input(w, h, dpi), |_| app.settings_window(&ctx, &mut vec![]));
                    render().textures_delta.clear();
                    render().textures_delta.clear();
                    let mut out = render();
                    out.textures_delta.clear();
                    assert!((out.pixels_per_point - dpi).abs() < 0.01);
                    let mut labels = 0;
                    let mut overflow = vec![];
                    for s in &out.shapes {
                        if let Shape::Text(t) = &s.shape {
                            let r = t.galley.rect.translate(t.pos.to_vec2());
                            if !s.clip_rect.contains(pos2(s.clip_rect.center().x, r.center().y)) {
                                continue;
                            }
                            let text = t.galley.text();
                            if text.chars().count() < 2 {
                                continue;
                            }
                            labels += 1;
                            if r.right() > s.clip_rect.right().min(w / dpi) + 2. || r.left() < s.clip_rect.left().max(0.) - 2. {
                                overflow.push(format!(
                                    "{} x={:.0}..{:.0} clip={:.0}..{:.0}",
                                    text.chars().take(32).collect::<String>(),
                                    r.left(),
                                    r.right(),
                                    s.clip_rect.left(),
                                    s.clip_rect.right()
                                ));
                            }
                        }
                    }
                    let mut clipped = 0;
                    if page == 2 {
                        for i in 0..crate::look::FOLDER_COLORS.len() {
                            if let Some(r) = ctx.read_response(Id::new(("fold-col", i))) {
                                if r.rect.right() > w / dpi + 1. || r.rect.left() < 0. {
                                    clipped += 1;
                                }
                            }
                        }
                    }
                    if clipped > 0 {
                        overflow.push(format!("{clipped} folder colors outside screen"));
                    }
                    assert!(labels >= 3, "{mode:?} {w} {page} {labels}");
                    if !overflow.is_empty() {
                        bad += 1;
                        if dark {
                            println!("{mode:?} {w} {page} {overflow:?}");
                        }
                    }
                    count += 1;
                }
            }
        }
    }
    println!("settings frames={count} horizontal overflow={bad}");
    assert_eq!(bad, 0);
}

fn press(key: Key, modifiers: egui::Modifiers) -> egui::RawInput {
    let mut i = input(720., 460., 1.);

    i.events.push(egui::Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers });
    i
}
fn audit_keys(app: &mut App, ctx: &egui::Context) {
    use egui::Modifiers as M;
    for mode in Interface::MODES {
        app.settings.look = mode.initial();
        app.pal = Palette::build(true, &app.settings.look, None);
        app.settings_open = false;
        for (key, m, expect) in [
            (Key::L, M::COMMAND, Action::EditAddress),
            (Key::K, M::COMMAND, Action::OpenPalette),
            (Key::F, M::COMMAND, Action::FocusSearch),
            (Key::ArrowLeft, M::ALT, Action::Back),
            (Key::ArrowRight, M::ALT, Action::Forward),
            (Key::F8, M::NONE, Action::ToggleSplit),
            (Key::Z, M::COMMAND, Action::Undo),
            (Key::Y, M::COMMAND, Action::Redo),
            (Key::F2, M::NONE, Action::RenameSel),
        ] {
            let mut actions = vec![];
            ctx.run_ui(press(key, m), |_| {
                actions.clear();
                app.keyboard(ctx, &mut actions);
            })
            .textures_delta
            .clear();
            assert!(actions.iter().any(|a| std::mem::discriminant(a) == std::mem::discriminant(&expect)), "{mode:?} {key:?}");
        }
        app.settings_open = true;
        app.settings_page = 0;
        for (key, m, page) in [(Key::PageUp, M::COMMAND, 7), (Key::PageDown, M::COMMAND, 0), (Key::Escape, M::NONE, 0)] {
            let mut actions = vec![];
            ctx.run_ui(press(key, m), |_| app.settings_window(ctx, &mut actions)).textures_delta.clear();
            assert_eq!(app.settings_page, page);
            if key == Key::Escape {
                assert!(actions.iter().any(|a| matches!(a, Action::CloseSettings)));
            }
        }
        app.settings_open = false;
    }
}
fn audit_surfaces(app: &mut App, ctx: &egui::Context, dir: &Path) {
    use crate::app::{Dialog, DialogKind, Tool, ToolKind};
    let opened = Instant::now() - Duration::from_secs(2);
    let pr = Arc::new(crate::space::Progress::default());
    *pr.center.lock().unwrap() = Some(crate::cleanup::center::Center::build(dir, &Default::default(), &pr));
    for mode in Interface::MODES {
        app.settings.look = mode.initial();
        for dark in [true, false] {
            app.pal = Palette::build(dark, &app.settings.look, None);
            crate::theme::apply(ctx, &app.pal);
            for (w, h, dpi) in SCREENS {
                for home in [true, false] {
                    app.tab_mut().path = if home { PathBuf::new() } else { dir.to_owned() };
                    let mut out = ctx.run_ui(input(w, h, dpi), |ui| app.draw(ui));
                    out.textures_delta.clear();
                    assert!(!ctx.tessellate(out.shapes, out.pixels_per_point).is_empty());
                    let response = ctx.read_response(Id::new(("search-box", app.tab().id))).unwrap();
                    assert!(response.rect.right() <= w / dpi + 1. && response.rect.width() > 60., "{mode:?} {w} {:?}", response.rect);
                }
                app.tool = Some(Tool {
                    center: true,
                    cleanup: None,
                    serial: 1,
                    root: dir.to_owned(),
                    opened,
                    cancel: Default::default(),
                    kind: ToolKind::Map { pr: pr.clone(), node: None, trail: vec![] },
                });
                for _ in 0..3 {
                    let mut out = ctx.run_ui(input(w, h, dpi), |_| app.tool_window(ctx, &mut vec![]));
                    out.textures_delta.clear();
                    if let Some(t) = out.shapes.iter().find_map(|s| match &s.shape {
                        Shape::Text(t) if t.galley.text() == "Центр освобождения места" => Some(t),
                        _ => None,
                    }) {
                        assert!(t.pos.y >= -1.);
                    }
                }
                app.tool = None;
                for full in [true, false] {
                    app.dialog = Some(Dialog {
                        kind: DialogKind::Trouble {
                            job: 0,
                            ask: crate::ops::Ask {
                                full,
                                lines: vec![
                                    "Файл в папке с очень длинным именем занят другим приложением".repeat(3);
                                    30
                                ],
                            },
                        },
                        focus: false,
                        opened,
                    });
                    let mut frame = || ctx.run_ui(input(w, h, dpi), |_| app.dialogs(ctx, &mut vec![]));
                    frame().textures_delta.clear();
                    frame().textures_delta.clear();
                    let mut out = frame();
                    out.textures_delta.clear();
                    for name in ["Повторить", if full { "Остановить" } else { "Пропустить" }] {
                        let t = out
                            .shapes
                            .iter()
                            .find_map(|s| match &s.shape {
                                Shape::Text(t) if t.galley.text() == name => Some((t, s.clip_rect)),
                                _ => None,
                            })
                            .unwrap_or_else(|| panic!("{mode:?} {w} missing {name}"));
                        let r = t.0.galley.rect.translate(t.0.pos.to_vec2());
                        assert!(r.bottom() <= t.1.bottom().min(h / dpi) + 1. && r.left() >= 0., "{mode:?} {w} {name} {r:?} {:?}", t.1);
                    }
                    app.dialog = None;
                }
            }
        }
    }
    println!("36 screen/profile/theme combinations: home, files, cleanup, two transfer dialogs");
}
