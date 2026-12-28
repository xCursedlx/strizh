//! Доступность: имена и роли для экранного диктора, работа с клавиатуры в меню, списках и между частями окна.

use super::*;
use egui::accesskit::Role;
use egui::{EventFilter, WidgetInfo, WidgetType};

/// Стрелки и Esc остаются виджету, Tab уводит дальше.
pub(super) const HOLD: EventFilter = EventFilter { tab: false, horizontal_arrows: true, vertical_arrows: true, escape: true };

/// Виджет слышит только щелчки: по Tab в него не попадают (строки списков обходят стрелками).
pub(super) const TAP: Sense = Sense::CLICK;

pub(super) trait Say {
    /// Имя и роль для экранного диктора.
    fn say(self, kind: WidgetType, text: impl Into<String>) -> Self;
    /// То же и состояние: выбрано или включено.
    fn say_on(self, kind: WidgetType, on: bool, text: impl Into<String>) -> Self;
}

impl Say for Response {
    fn say(self, kind: WidgetType, text: impl Into<String>) -> Self {
        let text = text.into();
        self.widget_info(|| WidgetInfo::labeled(kind, self.enabled(), &text));
        self
    }
    fn say_on(self, kind: WidgetType, on: bool, text: impl Into<String>) -> Self {
        let text = text.into();
        self.widget_info(|| WidgetInfo::selected(kind, self.enabled(), on, &text));
        self
    }
}

/// Строка списка или дерева. `at` — её номер и сколько строк всего.
pub(super) fn say_row(resp: &Response, role: Role, on: bool, text: &str, at: (usize, usize), tree: Option<(usize, Option<bool>)>) {
    resp.widget_info(|| WidgetInfo::selected(role, true, on, text));
    resp.ctx.accesskit_node_builder(resp.id, |n| {
        n.set_role(role);
        n.set_selected(on);
        n.set_position_in_set(at.0 + 1);
        n.set_size_of_set(at.1);
        if let Some((depth, open)) = tree {
            n.set_level(depth + 1);
            if let Some(open) = open {
                n.set_expanded(open);
            }
        }
    });
}

fn slot(name: &str) -> Id {
    Id::new(("reach", name))
}

/// Список файлов, который держит фокус, пока ничего другого не выбрано.
pub(super) fn set_list(ctx: &egui::Context, id: Option<Id>) {
    ctx.data_mut(|d| {
        d.insert_temp(slot("list"), id);
        if let Some(id) = id {
            d.insert_temp(id.with("is-list"), true);
        }
    });
}

pub fn list_focused(ctx: &egui::Context) -> bool {
    let f = ctx.memory(|m| m.focused());
    f.is_none_or(|f| ctx.data(|d| d.get_temp::<bool>(f.with("is-list"))).is_some())
}

/// Клавиши сейчас нужны выбранному полю или кнопке, а не списку файлов.
pub fn busy(ctx: &egui::Context) -> bool {
    !list_focused(ctx) && !at_root(ctx)
}

/// Фокус на самом окне, а не на кнопке в нём.
pub(super) fn at_root(ctx: &egui::Context) -> bool {
    let f = ctx.memory(|m| m.focused());
    f.is_some() && f == ctx.data(|d| d.get_temp::<Id>(slot("root")))
}

/// Содержимое окна поверх программы. Диктор называет его при открытии, даже если в окне нет полей.
pub(super) fn dialog_root(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui)) {
    let root = ui.unique_id().with("root");
    let b = UiBuilder::new().id(root).sense(Sense::focusable_noninteractive()).accessibility_role(Role::Dialog);
    ui.scope_builder(b.accessibility_label(title), add);
    let ctx = ui.ctx();
    ctx.data_mut(|d| d.insert_temp(slot("root"), root));
    let popup = Popup::is_any_open(ctx);
    ctx.memory_mut(|m| {
        if m.focused().is_none() && !popup {
            m.request_focus(root);
        }
        m.set_focus_lock_filter(root, EventFilter { escape: false, ..HOLD });
    });
}

// ---------------- меню ----------------

/// Следующее открывшееся меню возьмёт фокус: его открыли с клавиатуры.
pub(super) fn enter_menu(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(slot("menu-first"), true));
}

/// Кнопку нажали клавишей: меню, которое она открывает, сразу готово к стрелкам.
pub(super) fn opens_menu(resp: &Response) {
    if resp.clicked() && resp.has_focus() {
        enter_menu(&resp.ctx);
    }
}

/// Пункт меню сообщает о себе, чтобы до него можно было дойти стрелками.
pub(super) fn menu_stop(resp: &Response) {
    resp.ctx.data_mut(|d| {
        d.insert_temp(resp.id.with("menu-stop"), true);
        d.get_temp_mut_or_default::<Vec<Id>>(slot("stops")).push(resp.id);
    });
    resp.ctx.memory_mut(|m| m.set_focus_lock_filter(resp.id, EventFilter { escape: false, ..HOLD }));
}

/// Рисует меню и водит по нему стрелками.
pub(super) fn menu_keys(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let ctx = ui.ctx().clone();
    let outer = ctx.data_mut(|d| std::mem::take(d.get_temp_mut_or_default::<Vec<Id>>(slot("stops"))));
    add(ui);
    let ids = ctx.data_mut(|d| std::mem::replace(d.get_temp_mut_or_default::<Vec<Id>>(slot("stops")), outer));
    if ids.is_empty() {
        return;
    }
    let focused = ctx.memory(|m| m.focused());
    let here = focused.and_then(|f| ids.iter().position(|i| *i == f));
    // В другом меню уже что-то выбрано: стрелки — его.
    let elsewhere = here.is_none() && focused.is_some_and(|f| ctx.data(|d| d.get_temp::<bool>(f.with("menu-stop")).is_some()));
    let first = ctx.data_mut(|d| d.remove_temp::<bool>(slot("menu-first"))).is_some();
    if elsewhere && !first {
        return;
    }
    let none = egui::Modifiers::NONE;
    let key = |k| ctx.input_mut(|i| i.consume_key(none, k));
    let n = ids.len();
    let to = if first || key(Key::Home) {
        Some(0)
    } else if key(Key::ArrowDown) {
        Some(here.map_or(0, |i| (i + 1) % n))
    } else if key(Key::ArrowUp) {
        Some(here.map_or(n - 1, |i| (i + n - 1) % n))
    } else if key(Key::End) {
        Some(n - 1)
    } else {
        None
    };
    if let Some(i) = to {
        ctx.memory_mut(|m| {
            // Стрелку уже отработали: сама библиотека по ней идти не должна.
            m.move_focus(egui::FocusDirection::None);
            m.request_focus(ids[i]);
        });
        if let Some(r) = ctx.read_response(ids[i]) {
            ui.scroll_to_rect(r.rect, None);
        }
        ctx.request_repaint();
    } else if here.is_some() && key(Key::ArrowLeft) {
        // Из подменю — обратно к пункту, который его открыл.
        ctx.memory_mut(|m| m.move_focus(egui::FocusDirection::Left));
    }
}

/// Те же номера, что у строк списка и дерева: по ним открываем меню с клавиатуры.
pub fn row_id(tab: u64, path: &Path) -> Id {
    Id::new(("item", tab, path))
}
pub fn blank_id(tab: u64) -> Id {
    Id::new(("list-bg", tab))
}
pub fn tree_id() -> Id {
    Id::new("tree-list")
}
/// Строка дерева, на которой стоит курсор.
pub fn tree_row(ctx: &egui::Context) -> Id {
    let at = ctx.data(|d| d.get_temp::<PathBuf>(tree_id().with("at"))).unwrap_or_default();
    Id::new(("tree", at.as_path()))
}

/// Просьба открыть меню правой кнопки у этого виджета — с клавиатуры.
pub fn ask_menu(ctx: &egui::Context, id: Id) {
    ctx.data_mut(|d| d.insert_temp(slot("menu-for"), Some(id)));
    ctx.request_repaint();
}

pub(super) fn is_asked(resp: &Response) -> bool {
    resp.ctx.data(|d| d.get_temp::<Option<Id>>(slot("menu-for"))).flatten() == Some(resp.id)
}

/// Имя для поля ввода: сама библиотека знает только то, что в нём набрано.
pub(super) fn name_field(resp: &Response, text: &str) {
    resp.ctx.accesskit_node_builder(resp.id, |n| n.set_label(text));
}

/// Место для меню, открытого с клавиатуры: у самого виджета, а не под мышью.
pub(super) fn asked_menu(resp: &Response) -> (bool, Option<egui::Pos2>) {
    let ctx = &resp.ctx;
    let at = resp.id.with("menu-at");
    let asked = is_asked(resp);
    if asked {
        let r = resp.rect.intersect(resp.interact_rect);
        let p = pos2(r.left() + (r.width() * 0.5).min(60.0), r.top() + (r.height() * 0.7).min(60.0));
        ctx.data_mut(|d| {
            d.insert_temp::<Option<Id>>(slot("menu-for"), None);
            d.insert_temp(at, p);
        });
        enter_menu(ctx);
    } else if resp.secondary_clicked() {
        ctx.data_mut(|d| d.remove_temp::<egui::Pos2>(at));
    }
    (asked, ctx.data(|d| d.get_temp(at)))
}

// ---------------- части окна ----------------

/// Часть окна, куда приходят по F6: её место и что в ней выбрать.
pub(super) fn zone(ctx: &egui::Context, name: &'static str, rect: Rect, id: Id) {
    ctx.data_mut(|d| {
        let v = d.get_temp_mut_or_default::<Vec<(&'static str, Rect, Id)>>(slot("zones"));
        v.retain(|z| z.0 != name);
        v.push((name, rect, id));
    });
}

const ORDER: [&str; 5] = ["files", "places", "tree", "head", "info"];

/// Переход к следующей (`1`) или предыдущей (`-1`) части окна.
pub fn next_zone(ctx: &egui::Context, step: i32) {
    let zones = ctx.data(|d| d.get_temp::<Vec<(&'static str, Rect, Id)>>(slot("zones"))).unwrap_or_default();
    // Скрытые сейчас части пропускаем.
    let zones: Vec<_> = ORDER
        .iter()
        .filter_map(|n| zones.iter().find(|z| z.0 == *n))
        .filter(|z| z.0 == "files" || ctx.read_response(z.2).is_some_and(|r| r.rect.is_positive()))
        .collect();
    if zones.is_empty() {
        return;
    }
    let now = ctx.memory(|m| m.focused()).and_then(|f| ctx.read_response(f)).filter(|_| !list_focused(ctx)).and_then(|r| {
        // Дерево лежит внутри боковой панели, поэтому берём самую маленькую подходящую часть.
        let fits = zones.iter().enumerate().filter(|(_, z)| z.0 != "files" && z.1.contains(r.rect.center()));
        fits.min_by(|a, b| a.1.1.area().total_cmp(&b.1.1.area())).map(|x| x.0)
    });
    let n = zones.len() as i32;
    let i = (now.unwrap_or(0) as i32 + step).rem_euclid(n) as usize;
    ctx.memory_mut(|m| {
        if let Some(f) = m.focused() {
            m.surrender_focus(f);
        }
        m.request_focus(zones[i].2);
    });
    ctx.request_repaint();
}

/// Для проверок: пишет в файл всё, что назвал бы экранный диктор, и элементы без имени.
#[cfg(debug_assertions)]
pub struct Listener {
    pub path: PathBuf,
    pub last: String,
}

#[cfg(debug_assertions)]
impl egui::Plugin for Listener {
    fn debug_name(&self) -> &'static str {
        "strizh-listener"
    }
    fn setup(&mut self, ctx: &egui::Context) {
        ctx.enable_accesskit();
    }
    fn output_hook(&mut self, _: &egui::Context, out: &mut egui::FullOutput) {
        use std::io::Write;
        let Some(u) = &out.platform_output.accesskit_update else { return };
        let node = |id| u.nodes.iter().find(|n| n.0 == id).map(|n| &n.1);
        let f = node(u.focus);
        let t = f.and_then(|n| n.active_descendant()).and_then(node).or(f);
        let name = |n: &egui::accesskit::Node| {
            n.label()
                .map(str::to_string)
                .or_else(|| n.value().map(|v| format!("[{v}] {:?}", n.bounds().map(|b| (b.x0 as i32, b.y0 as i32)))))
        };
        let now = t.map_or("НЕТ УЗЛА".to_string(), |n| {
            format!("{:?}: {}", n.role(), name(n).unwrap_or_else(|| format!("БЕЗ ИМЕНИ {:?}", n.bounds())))
        });
        let mut nameless: Vec<String> = u
            .nodes
            .iter()
            .filter(|n| {
                n.1.role() != Role::ScrollBar
                    && n.1.supports_action(egui::accesskit::Action::Click)
                    && name(&n.1).is_none_or(|t| t.trim().is_empty())
                    && n.1.labelled_by().is_empty()
            })
            .map(|n| format!("  без имени {:?} {:?}", n.1.role(), n.1.bounds().map(|b| (b.x0 as i32, b.y0 as i32))))
            .collect();
        nameless.sort();
        let live = u.nodes.iter().filter(|n| n.1.live().is_some()).filter_map(|n| name(&n.1));
        let text = format!(
            "{now}\n{}{}",
            nameless.iter().map(|x| format!("{x}\n")).collect::<String>(),
            live.map(|l| format!("  сообщение: {l}\n")).collect::<String>()
        );
        if text != self.last
            && let Ok(mut f) = std::fs::File::options().create(true).append(true).open(&self.path)
        {
            let _ = f.write_all(text.as_bytes());
        }
        self.last = text;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(k: Key) -> egui::RawInput {
        let e = egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() };
        egui::RawInput { events: vec![e], screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 400.0))), ..Default::default() }
    }

    fn item(ui: &mut Ui, name: &str) -> Response {
        let r = ui.allocate_exact_size(vec2(100.0, 20.0), Sense::click()).1.say(WidgetType::Button, name);
        menu_stop(&r);
        r
    }

    #[test]
    fn arrows_walk_the_menu_and_wrap() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let hit = std::cell::RefCell::new(String::new());
        let run = |input| {
            let mut out = ctx.run_ui(input, |ui| {
                menu_keys(ui, |ui| {
                    for n in ["первый", "второй", "третий"] {
                        if item(ui, n).clicked() {
                            *hit.borrow_mut() = n.into();
                        }
                    }
                });
            });
            out.textures_delta.clear();
            let u = out.platform_output.accesskit_update.unwrap();
            u.nodes.iter().find(|n| n.0 == u.focus).and_then(|n| n.1.label().map(str::to_string)).unwrap_or_default()
        };
        run(Default::default());
        assert_eq!(run(press(Key::ArrowDown)), "первый");
        run(Default::default());
        run(press(Key::ArrowDown));
        assert_eq!(run(Default::default()), "второй");
        run(press(Key::ArrowDown));
        run(press(Key::ArrowDown));
        assert_eq!(run(Default::default()), "первый");
        run(press(Key::ArrowUp));
        assert_eq!(run(Default::default()), "третий");
        run(press(Key::Enter));
        assert_eq!(*hit.borrow(), "третий");
    }

    #[test]
    fn keyboard_menu_takes_the_first_item() {
        let ctx = egui::Context::default();
        enter_menu(&ctx);
        let id = std::cell::Cell::new(None);
        let show = || {
            let mut o = ctx.run_ui(Default::default(), |ui| menu_keys(ui, |ui| id.set(Some(item(ui, "а").id))));
            o.textures_delta.clear();
        };
        show();
        show();
        assert_eq!(ctx.memory(|m| m.focused()), id.get());
    }
}
