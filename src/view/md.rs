//! Оформленный Markdown: заголовки, списки, таблицы, код, цитаты, ссылки и картинки.

use super::*;
use crate::markdown::{self, Alert, Block, Inline, Side, Target, Tok, highlight};

/// Размеры под место: крупно в быстром просмотре, мельче в боковой панели.
#[derive(Clone, Copy)]
pub(super) struct Look {
    size: f32,
    side: bool,
}

impl Look {
    pub const FULL: Look = Look { size: 15.0, side: false };
    pub const SIDE: Look = Look { size: 13.0, side: true };

    fn heading(self, level: u8) -> f32 {
        let k = if self.side { [1.45, 1.28, 1.15, 1.05, 1.0, 1.0] } else { [1.95, 1.55, 1.28, 1.12, 1.0, 0.95] };
        self.size * k[(level.clamp(1, 6) - 1) as usize]
    }
}

/// Полоса прокрутки блока, который ещё за краем экрана, иначе прилипает к краю поверх текста.
fn bar(ui: &Ui) -> egui::scroll_area::ScrollBarVisibility {
    use egui::scroll_area::ScrollBarVisibility as V;
    if ui.cursor().top() > ui.clip_rect().bottom() - 30.0 { V::AlwaysHidden } else { V::VisibleWhenNeeded }
}

struct Ctx<'a> {
    app: &'a App,
    file: &'a Path,
    look: Look,
    /// Раздел, к которому нужно прокрутить.
    anchor: Option<String>,
    actions: &'a mut Vec<Action>,
}

impl App {
    /// Рисует документ на всю доступную ширину. Вызывать внутри области прокрутки.
    pub(super) fn markdown(&self, ui: &mut Ui, file: &Path, doc: &[Block], look: Look, actions: &mut Vec<Action>) {
        let id = Id::new(("md", file, look.side));
        let w = ui.available_width();
        let anchor = ui.data_mut(|d| d.remove_temp::<String>(id.with("go")));
        let mut cx = Ctx { app: self, file, look, anchor, actions };
        ui.spacing_mut().item_spacing.y = 0.0;
        // Высоты уже показанных блоков: то, что за краем экрана, не рисуем заново.
        let key = (w.round() as i32, doc.len(), (self.pal.text, self.settings.look.font.clone()));
        type Saved = (i32, usize, (Color32, String));
        let old: Option<(Saved, Arc<Vec<f32>>)> = ui.data(|d| d.get_temp(id));
        let old = old.filter(|o| o.0 == key).map(|o| o.1);
        let clip = ui.clip_rect().expand(300.0);
        let mut heights = Vec::with_capacity(doc.len());
        for (i, b) in doc.iter().enumerate() {
            let top = ui.cursor().top();
            if let Some(h) = old.as_ref().and_then(|o| o.get(i)).copied()
                && (top + h < clip.top() || top > clip.bottom())
                && cx.anchor.is_none()
            {
                ui.allocate_space(vec2(w, h));
                heights.push(h);
                continue;
            }
            // Блок живёт в своей области точной ширины: слишком широкий не раздвинет панель.
            let at = Rect::from_min_size(ui.cursor().min, vec2(w, f32::INFINITY));
            let mut c = ui.new_child(UiBuilder::new().max_rect(at).id_salt(i));
            cx.block(&mut c, b, i == 0, 0);
            let h = c.cursor().top() - top;
            ui.allocate_space(vec2(w, h));
            heights.push(h);
        }
        ui.data_mut(|d| d.insert_temp(id, (key, Arc::new(heights))));
    }
}

fn alert_look(a: Alert, dark: bool) -> (&'static str, Color32) {
    let (t, d, l) = match a {
        Alert::Note => ("Примечание", [0x4A, 0x9E, 0xFF], [0x09, 0x69, 0xDA]),
        Alert::Tip => ("Совет", [0x3F, 0xB9, 0x50], [0x1A, 0x7F, 0x37]),
        Alert::Important => ("Важно", [0xAB, 0x7D, 0xF8], [0x82, 0x50, 0xDF]),
        Alert::Warning => ("Внимание", [0xE3, 0xA0, 0x2C], [0x9A, 0x67, 0x00]),
        Alert::Caution => ("Осторожно", [0xF8, 0x6A, 0x63], [0xCF, 0x22, 0x2E]),
    };
    let c = if dark { d } else { l };
    (t, Color32::from_rgb(c[0], c[1], c[2]))
}

impl Ctx<'_> {
    fn job(&self, text: &Inline, size: f32, color: Color32, bold: bool, wrap: f32) -> LayoutJob {
        let pal = self.app.pal;
        let mut j = LayoutJob::default();
        for p in text {
            let size = if p.small { size * 0.78 } else { size };
            let font = if p.code {
                FontId::monospace(size * 0.92)
            } else if bold || p.bold {
                semibold(size)
            } else {
                FontId::proportional(size)
            };
            let mut f = TextFormat::simple(font, if p.link.is_some() { pal.accent } else { color });
            f.line_height = Some(size * if bold { 1.3 } else { 1.55 });
            f.valign = if p.small { Align::TOP } else { Align::Center };
            f.italics = p.italic;
            if p.strike {
                f.strikethrough = Stroke::new(1.0, color);
            }
            if p.code {
                f.background = mix(pal.content, pal.text, if pal.dark { 0.13 } else { 0.08 });
            }
            j.append(&p.text, 0.0, f);
        }
        j.wrap = TextWrapping { max_width: wrap, ..Default::default() };
        j
    }

    fn inline(&mut self, ui: &mut Ui, text: &Inline, size: f32, color: Color32, bold: bool) {
        let j = self.job(text, size, color, bold, ui.available_width());
        self.label(ui, text, j);
    }

    /// Текст, который можно выделить, со ссылками.
    fn label(&mut self, ui: &mut Ui, text: &Inline, j: LayoutJob) {
        let galley = ui.painter().layout_job(j);
        let has_links = text.iter().any(|p| p.link.is_some());
        let sense = if has_links { Sense::click() } else { Sense::hover() };
        let resp = ui.add(egui::Label::new(galley.clone()).selectable(true).sense(sense));
        if !has_links {
            return;
        }
        let Some(pos) = resp.hover_pos() else { return };
        let local = pos - resp.rect.min;
        if local.y > galley.size().y || !galley.rows.iter().any(|r| r.rect().contains(local.to_pos2())) {
            return;
        }
        let mut at = galley.cursor_from_pos(local).index.0;
        let Some(link) = text.iter().find_map(|p| {
            let n = p.text.chars().count();
            if at < n {
                return Some(p.link.clone());
            }
            at -= n;
            None
        }) else {
            return;
        };
        if let Some(l) = link {
            self.link(ui, &resp, &l);
        }
    }

    fn link(&mut self, ui: &Ui, resp: &Response, l: &str) {
        let t = markdown::target(l, self.file);
        let (tip, ok) = match &t {
            Target::Web(u) => (u.clone(), true),
            Target::Anchor(a) => (format!("Раздел «{a}»"), true),
            Target::Local(p) => (format!("Показать в папке: {}", p.display()), true),
            Target::Blocked => ("Такую ссылку Стриж не открывает".to_string(), false),
        };
        if ok {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let resp = resp.clone().on_hover_text_at_pointer(tip);
        if !resp.clicked() {
            return;
        }
        match t {
            Target::Web(u) => self.actions.push(Action::OpenUrl(u)),
            Target::Anchor(a) => {
                ui.data_mut(|d| d.insert_temp(Id::new(("md", self.file, self.look.side)).with("go"), a));
            }
            Target::Local(p) if p.is_dir() => self.actions.push(Action::Navigate(p)),
            Target::Local(p) if p.exists() => self.actions.push(Action::ShowInFolder(p)),
            Target::Local(_) => self.actions.push(Action::Say("Файла из этой ссылки нет на месте".into())),
            Target::Blocked => {}
        }
    }

    fn blocks(&mut self, ui: &mut Ui, v: &[Block], depth: usize) {
        for (i, b) in v.iter().enumerate() {
            ui.push_id(i, |ui| self.block(ui, b, i == 0, depth));
        }
    }

    fn block(&mut self, ui: &mut Ui, b: &Block, first: bool, depth: usize) {
        let pal = self.app.pal;
        let s = self.look.size;
        let gap = s * if depth > 0 { 0.35 } else { 0.8 };
        match b {
            Block::Heading { level, text, slug } => {
                if !first {
                    ui.add_space(s * if *level <= 2 { 1.5 } else { 1.1 });
                }
                let top = ui.cursor().min;
                let col = if *level == 6 { pal.text_dim } else { pal.text };
                self.inline(ui, text, self.look.heading(*level), col, true);
                if *level <= 2 {
                    ui.add_space(s * 0.35);
                    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
                    ui.painter().rect_filled(r, CornerRadius::ZERO, pal.divider);
                }
                if self.anchor.as_ref() == Some(slug) {
                    ui.scroll_to_rect(Rect::from_min_size(top, vec2(10.0, 10.0)), Some(Align::TOP));
                }
                ui.add_space(s * 0.6);
            }
            Block::Para(t) => {
                self.inline(ui, t, s, pal.text, false);
                ui.add_space(gap);
            }
            Block::Rule => {
                ui.add_space(s * 0.6);
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 2.0), Sense::hover());
                ui.painter().rect_filled(r, CornerRadius::same(1), pal.border);
                ui.add_space(s * 1.4);
            }
            Block::Quote(kind, v) => {
                let col = kind.map_or(pal.border, |k| alert_look(k, pal.dark).1);
                let slot = ui.painter().add(Shape::Noop);
                let r = Frame::NONE
                    .inner_margin(Margin { left: 18, right: 12, top: 10, bottom: 4 })
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        if let Some(k) = kind {
                            ui.label(RichText::new(alert_look(*k, pal.dark).0).font(semibold(s)).color(col));
                            ui.add_space(4.0);
                        }
                        self.blocks(ui, v, depth + 1);
                    })
                    .response
                    .rect;
                let fill = mix(pal.content, if kind.is_some() { col } else { pal.text }, if pal.dark { 0.07 } else { 0.05 });
                let bar = Rect::from_min_size(r.min, vec2(4.0, r.height()));
                ui.painter()
                    .set(slot, Shape::Vec(vec![Shape::rect_filled(r, rad(6), fill), Shape::rect_filled(bar, CornerRadius::same(2), col)]));
                ui.add_space(s * 0.9);
            }
            Block::List { start, items } => {
                let pad = s * if start.is_some() { 1.9 } else { 1.6 };
                for (i, it) in items.iter().enumerate() {
                    let top = ui.cursor().min;
                    ui.push_id(i, |ui| {
                        ui.horizontal_top(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            ui.add_space(pad);
                            ui.vertical(|ui| {
                                ui.set_width(ui.available_width());
                                if it.blocks.is_empty() {
                                    ui.add_space(s * 1.55);
                                } else {
                                    self.blocks(ui, &it.blocks, depth + 1);
                                }
                            });
                        });
                    });
                    let c = pos2(top.x + pad - s * 0.85, top.y + s * 0.78);
                    let p = ui.painter();
                    match (it.task, start) {
                        (Some(on), _) => {
                            let b = Rect::from_center_size(c - vec2(s * 0.05, 0.0), vec2(s * 0.95, s * 0.95));
                            if on {
                                p.rect_filled(b, CornerRadius::same(3), pal.accent);
                                let k = b.width();
                                let pts = [vec2(0.24, 0.52), vec2(0.43, 0.70), vec2(0.77, 0.31)].map(|v| b.min + v * k);
                                p.add(Shape::line(pts.to_vec(), Stroke::new(1.7, pal.on_accent)));
                            } else {
                                p.rect_stroke(b, CornerRadius::same(3), Stroke::new(1.3, pal.text_faint), StrokeKind::Inside);
                            }
                        }
                        (None, Some(n)) => {
                            let t = format!("{}.", n.saturating_add(i as u64));
                            p.text(pos2(top.x + pad - s * 0.5, c.y), Align2::RIGHT_CENTER, t, FontId::proportional(s), pal.text_dim);
                        }
                        (None, None) => match depth % 3 {
                            0 => {
                                p.circle_filled(c, s * 0.17, pal.text_dim);
                            }
                            1 => {
                                p.circle_stroke(c, s * 0.17, Stroke::new(1.2, pal.text_dim));
                            }
                            _ => {
                                p.rect_filled(Rect::from_center_size(c, vec2(s * 0.3, s * 0.3)), CornerRadius::ZERO, pal.text_dim);
                            }
                        },
                    }
                }
                ui.add_space(if depth > 0 { s * 0.1 } else { s * 0.55 });
            }
            Block::Code { lang, text } => self.code(ui, lang, text),
            Block::Table { sides, head, rows } => self.table(ui, sides, head, rows),
            Block::Image { src, alt, link } => self.image(ui, src, alt, link.as_deref()),
        }
    }

    fn code(&mut self, ui: &mut Ui, lang: &str, text: &str) {
        let pal = self.app.pal;
        let s = self.look.size * 0.9;
        let c = |d: [u8; 3], l: [u8; 3]| {
            let x = if pal.dark { d } else { l };
            Color32::from_rgb(x[0], x[1], x[2])
        };
        let mut j = LayoutJob::default();
        for (t, part) in highlight(text, lang) {
            let col = match t {
                Tok::Plain => pal.text,
                Tok::Word => c([0xC7, 0x92, 0xEA], [0x82, 0x3A, 0xB0]),
                Tok::Text => c([0x9E, 0xD0, 0x84], [0x2B, 0x7A, 0x2F]),
                Tok::Number => c([0xF0, 0xA8, 0x6C], [0xB0, 0x55, 0x10]),
                Tok::Note => pal.text_faint,
            };
            let mut f = TextFormat::simple(FontId::monospace(s), col);
            f.line_height = Some(s * 1.5);
            j.append(&part, 0.0, f);
        }
        j.wrap.max_width = f32::INFINITY;
        let fill = mix(pal.content, pal.text, if pal.dark { 0.07 } else { 0.045 });
        let r = Frame::NONE
            .fill(fill)
            .stroke(Stroke::new(1.0, pal.divider))
            .corner_radius(rad(8))
            .inner_margin(Margin::symmetric(14, 11))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ScrollArea::horizontal().id_salt("code").scroll_bar_visibility(bar(ui)).show(ui, |ui| {
                    ui.add(egui::Label::new(ui.painter().layout_job(j)).selectable(true).extend());
                });
            });
        let r = r.response.rect;
        // Язык в углу, под курсором вместо него — «Копировать».
        if ui.rect_contains_pointer(r) {
            let b = Rect::from_min_size(pos2(r.right() - 36.0, r.top() + 6.0), vec2(30.0, 28.0));
            let k = ui.interact(b, ui.id().with("copy"), Sense::click());
            ui.painter().rect(b, rad(7), pal.menu, Stroke::new(1.0, if k.hovered() { pal.accent } else { pal.border }), StrokeKind::Inside);
            paint_glyph(ui.painter(), b.center(), glyph::COPY, 13.0, pal.text_dim);
            if k.on_hover_text("Копировать код").clicked() {
                self.actions.push(Action::CopyText(text.to_string()));
            }
        } else if !lang.is_empty() && !self.look.side {
            ui.painter().text(pos2(r.right() - 12.0, r.top() + 8.0), Align2::RIGHT_TOP, lang, FontId::proportional(11.5), pal.text_faint);
        }
        ui.add_space(self.look.size);
    }

    fn table(&mut self, ui: &mut Ui, sides: &[Side], head: &[Inline], rows: &[Vec<Inline>]) {
        let pal = self.app.pal;
        let s = self.look.size * 0.95;
        let n = head.len().min(60);
        if n == 0 {
            return;
        }
        let (px, py) = (if self.look.side { 8.0 } else { 13.0 }, if self.look.side { 5.0 } else { 7.0 });
        let empty = Inline::new();
        let none = Vec::new();
        let cell = |r: &'_ [Inline], c: usize| r.get(c).cloned().unwrap_or_else(|| empty.clone());
        let head = head.to_vec();
        let all: Vec<&Vec<Inline>> = std::iter::once(&head).chain(rows.iter().take(2000)).collect();
        // Ширина столбца — по самой длинной ячейке; если не помещается, длинные ужимаются.
        let mut want = vec![0.0f32; n];
        for (i, r) in all.iter().enumerate() {
            for (c, w) in want.iter_mut().enumerate() {
                let j = self.job(r.get(c).unwrap_or(&none), s, pal.text, i == 0, f32::INFINITY);
                *w = w.max(ui.painter().layout_job(j).size().x + px * 2.0 + 1.0);
            }
        }
        let room = ui.available_width() - 1.0;
        let least = 90.0f32;
        let total: f32 = want.iter().sum();
        if total > room {
            let fixed: f32 = want.iter().map(|w| w.min(least)).sum();
            let extra: f32 = want.iter().map(|w| (w - least).max(0.0)).sum();
            let k = if extra > 0.0 { ((room - fixed) / extra).clamp(0.0, 1.0) } else { 0.0 };
            want.iter_mut().for_each(|w| *w = w.min(least) + (*w - least).max(0.0) * k);
        }
        let width: f32 = want.iter().sum();
        ScrollArea::horizontal().id_salt("table").scroll_bar_visibility(bar(ui)).show(ui, |ui| {
            let origin = ui.cursor().min;
            let mut y = origin.y;
            for (i, r) in all.iter().enumerate() {
                let slot = ui.painter().add(Shape::Noop);
                let mut h = s * 1.55;
                let mut x = origin.x;
                for (c, w) in want.iter().enumerate() {
                    let t = cell(r, c);
                    let mut j = self.job(&t, s, pal.text, i == 0, w - px * 2.0);
                    let side = sides.get(c).copied().unwrap_or(Side::Left);
                    j.halign = Align::LEFT;
                    let g = ui.painter().layout_job(j.clone());
                    let dx = match side {
                        Side::Left => 0.0,
                        Side::Center => (w - px * 2.0 - g.size().x) / 2.0,
                        Side::Right => w - px * 2.0 - g.size().x,
                    };
                    h = h.max(g.size().y);
                    let at = Rect::from_min_size(pos2(x + px + dx.max(0.0), y + py), g.size() + vec2(1.0, 0.0));
                    let mut cu = ui.new_child(UiBuilder::new().max_rect(at).id_salt((i, c)));
                    self.label(&mut cu, &t, j);
                    x += w;
                }
                let row = Rect::from_min_size(pos2(origin.x, y), vec2(width, h + py * 2.0));
                let k = if i == 0 {
                    0.09
                } else if i % 2 == 0 {
                    0.035
                } else {
                    0.0
                };
                let mut v = vec![Shape::rect_filled(
                    row,
                    CornerRadius::ZERO,
                    mix(pal.content, pal.text, k).gamma_multiply(if k > 0.0 { 1.0 } else { 0.0 }),
                )];
                let line = Stroke::new(1.0, pal.border);
                v.push(Shape::line_segment([row.left_bottom(), row.right_bottom()], line));
                if i == 0 {
                    v.push(Shape::line_segment([row.left_top(), row.right_top()], line));
                }
                let mut x = row.left();
                for w in std::iter::once(&0.0).chain(&want) {
                    x += w;
                    v.push(Shape::line_segment([pos2(x, row.top()), pos2(x, row.bottom())], line));
                }
                ui.painter().set(slot, Shape::Vec(v));
                y = row.bottom();
            }
            ui.allocate_space(vec2(width + 1.0, y - origin.y + 1.0));
        });
        ui.add_space(self.look.size * 1.1);
    }

    fn image(&mut self, ui: &mut Ui, src: &str, alt: &str, link: Option<&str>) {
        let pal = self.app.pal;
        let t = markdown::target(src, self.file);
        let gap = self.look.size * 0.8;
        if let Target::Local(p) = &t
            && let Ok(e) = Entry::from_path(p)
            && let Some(kind) = crate::thumbs::source_for(&e).filter(|_| e.kind == FileKind::Image)
        {
            let size = if self.look.side { 640 } else { 1600 };
            let mut th = self.app.thumbs.borrow_mut();
            if let Some((tex, _)) = th.get(&e, size, kind) {
                let s = tex.size_vec2() / ui.ctx().pixels_per_point().min(1.5);
                let k = (ui.available_width() / s.x).min(620.0 / s.y).min(1.0);
                let (r, resp) = ui.allocate_exact_size(s * k, if link.is_some() { Sense::click() } else { Sense::hover() });
                ui.painter().image(tex.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                drop(th);
                if let Some(l) = link.filter(|_| resp.hovered()) {
                    self.link(ui, &resp, l);
                } else if !alt.is_empty() {
                    resp.on_hover_text(alt);
                }
                ui.add_space(gap);
                return;
            }
            if !th.failed(&e, size, kind) {
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 120.0), Sense::hover());
                egui::Spinner::new().size(20.0).color(pal.accent).paint_at(ui, Rect::from_center_size(r.center(), vec2(20.0, 20.0)));
                ui.ctx().request_repaint_after(Duration::from_millis(60));
                return;
            }
        }
        // Из интернета картинки не загружаем: просмотр файла не должен никуда обращаться.
        let web = matches!(t, Target::Web(_));
        let name = if alt.is_empty() { src.rsplit(['/', '\\']).next().unwrap_or("картинка") } else { alt };
        let label = format!("{}  ·  {}", short(name, 60), if web { "картинка из интернета" } else { "картинки нет на месте" });
        let g = ui.painter().layout_no_wrap(label, FontId::proportional(self.look.size * 0.85), pal.text_dim);
        let w = (g.size().x + 44.0).min(ui.available_width());
        let (r, resp) = ui.allocate_exact_size(vec2(w, 30.0), Sense::click());
        let p = ui.painter().with_clip_rect(r.intersect(ui.clip_rect()));
        p.rect(r, rad(7), hover_fill(ui, resp.id, resp.hovered(), &pal), Stroke::new(1.0, pal.border), StrokeKind::Inside);
        paint_glyph(&p, pos2(r.left() + 16.0, r.center().y), glyph::PICTURE, 13.0, pal.text_faint);
        p.galley(pos2(r.left() + 32.0, r.center().y - g.size().y / 2.0), g, pal.text_dim);
        if resp.hovered() {
            self.link(ui, &resp, link.unwrap_or(src));
        }
        ui.add_space(gap * 0.6);
    }
}
