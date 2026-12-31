//! Состояние приложения и вся логика: вкладки, навигация, выделение, операции,
//! история с отменой, метки, архивы. Отрисовка — в `view.rs`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui;
use serde::{Deserialize, Serialize};

use crate::archive;
use crate::batch;
use crate::fs_model::{Cat, Entry, SortKey, SortSpec, format_size, matches_query, plural};
use crate::history::{self, ActKind, History, Recent, UndoOp, push_recent};
use crate::keys;
use crate::layout::{self, Layout};
use crate::look::{FolderLook, Look};
use crate::ops::{self, Progress, SharedProgress, TransferKind};
use crate::palette::{self, Cmd, Target};
use crate::platform::{self, Drive, FileClipboard};
use crate::search::{self, After, Msg, Wake};
use crate::theme::{self, Palette, ThemeChoice};
use crate::{create, unpack};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ViewMode {
    #[default]
    Details,
    Tiles,
    List,
    Cards,
    Gallery,
}

/// Вид для меню: название, раскладка, размер значков и клавиша. Порядок и номера — как в Windows.
pub struct Preset {
    pub name: &'static str,
    pub mode: ViewMode,
    pub size: Option<f32>,
    pub key: &'static str,
}

const fn preset(name: &'static str, mode: ViewMode, size: Option<f32>, key: &'static str) -> Preset {
    Preset { name, mode, size, key }
}

pub const PRESETS: [Preset; 8] = [
    preset("Огромные значки", ViewMode::Tiles, Some(2.4), "Ctrl+Shift+1"),
    preset("Крупные значки", ViewMode::Tiles, Some(1.5), "Ctrl+Shift+2"),
    preset("Обычные значки", ViewMode::Tiles, Some(1.0), "Ctrl+Shift+3"),
    preset("Мелкие значки", ViewMode::Tiles, Some(0.6), "Ctrl+Shift+4"),
    preset("Список", ViewMode::List, None, "Ctrl+Shift+5"),
    preset("Таблица", ViewMode::Details, None, "Ctrl+Shift+6"),
    preset("Плитка", ViewMode::Cards, None, "Ctrl+Shift+7"),
    preset("Галерея", ViewMode::Gallery, None, "Ctrl+Shift+8"),
];

/// Какой пункт меню соответствует виду сейчас: у значков — ближайший по размеру.
pub fn preset_of(mode: ViewMode, tile: f32) -> usize {
    let far = |p: &Preset| p.size.map_or(0.0, |s| (s.ln() - tile.max(0.1).ln()).abs());
    (0..PRESETS.len()).filter(|i| PRESETS[*i].mode == mode).min_by(|a, b| far(&PRESETS[*a]).total_cmp(&far(&PRESETS[*b]))).unwrap_or(5)
}

/// Цвета меток.
pub const LABEL_COLORS: [(&str, [u8; 3]); 8] = [
    ("Розовый", [0xF4, 0x72, 0xB6]),
    ("Синий", [0x60, 0xA5, 0xFA]),
    ("Жёлтый", [0xFB, 0xBF, 0x24]),
    ("Зелёный", [0x34, 0xD3, 0x99]),
    ("Фиолетовый", [0xA7, 0x8B, 0xFA]),
    ("Оранжевый", [0xFB, 0x92, 0x3C]),
    ("Бирюзовый", [0x2D, 0xD4, 0xBF]),
    ("Красный", [0xF8, 0x71, 0x71]),
];

pub fn label_color(i: u8) -> egui::Color32 {
    let c = LABEL_COLORS[i as usize % LABEL_COLORS.len()].1;
    egui::Color32::from_rgb(c[0], c[1], c[2])
}

/// Метка — настоящая папка с цветом в боковой панели. Положить файл в метку —
/// значит скопировать или переместить его в эту папку; её видят все программы.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Label {
    pub name: String,
    pub color: u8,
    pub path: PathBuf,
}

impl Label {
    pub fn title(&self) -> String {
        self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| self.name.clone())
    }
}

/// Стандартные метки: папки в «Документы\Метки». Создаются при первом обращении.
pub fn default_labels() -> Vec<Label> {
    let base = dirs::document_dir().or_else(dirs::home_dir).unwrap_or_default().join("Метки");
    ["Важно", "Учёба", "Работа", "Личное"]
        .iter()
        .enumerate()
        .map(|(i, n)| Label { name: n.to_string(), color: i as u8, path: base.join(n) })
        .collect()
}

/// Как поступить с файлами при перетаскивании: по умолчанию — как проводник
/// (тот же диск — переместить, другой — копировать); Ctrl — копировать, Shift — переместить.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropMode {
    Auto,
    Copy,
    Move,
}

impl DropMode {
    pub fn from_modifiers(m: egui::Modifiers) -> DropMode {
        if m.shift && !m.command {
            DropMode::Move
        } else if m.command {
            DropMode::Copy
        } else {
            DropMode::Auto
        }
    }
    pub fn is_move(self, src: &Path, target: &Path) -> bool {
        match self {
            DropMode::Copy => false,
            DropMode::Move => true,
            DropMode::Auto => same_volume(src, target),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: ThemeChoice,
    pub view: ViewMode,
    pub show_hidden: bool,
    pub sort: SortSpec,
    pub pinned: Vec<PathBuf>,
    pub tabs: Vec<PathBuf>,
    pub active_tab: usize,
    pub preview: bool,
    pub zoom: f32,
    /// Масштаб «Авто» — подбирается под экран.
    pub zoom_auto: bool,
    pub labels: Vec<Label>,
    pub animations: bool,
    pub recent_folders: Vec<Recent>,
    pub recent_files: Vec<Recent>,
    /// Журнал: в какие папки заходили, по дням.
    pub visits: Vec<Recent>,
    /// Пути, введённые в адресной строке.
    pub typed: Vec<Recent>,
    pub keep_history: bool,
    pub look: Look,
    pub saved_looks: [Option<Look>; 4],
    pub folder_looks: Vec<FolderLook>,
    pub keys: keys::Map,
    /// Помнить вид и порядок каждой папки отдельно.
    pub remember_views: bool,
    /// Папки, открытые извне, показывать вкладкой в уже открытом окне.
    pub outside_tabs: bool,
    pub views: Vec<(PathBuf, ViewMode, SortSpec)>,
    /// Вид папок, для которых своего не задано.
    pub common_view: (ViewMode, SortSpec),
    pub start: Start,
    pub single_click: bool,
    pub history: History,
    pub zip_level: archive::Level,
    /// Открывать архивы внутри Kometa, а не в программе по умолчанию.
    pub archives_here: bool,
    /// Доля боковой панели, занятая быстрым доступом (остальное — дерево).
    pub side_split: f32,
    /// Свёрнутые разделы боковой панели.
    pub side_closed: Vec<String>,
    /// Столбцы таблицы слева направо и их ширина.
    pub columns: Vec<(SortKey, f32)>,
    /// Полка: файлы, отложенные, чтобы перенести их вместе.
    pub shelf: Vec<PathBuf>,
    /// Доля левой панели, когда их две.
    pub pane_split: f32,
    /// Раз в сутки узнавать, вышла ли новая версия.
    pub update_check: bool,
    /// Держать список имён для мгновенного поиска.
    pub instant: bool,
    /// Версия, на которую начали обновляться: при следующем запуске видно, получилось ли.
    pub update_try: String,
    /// Когда проверяли в последний раз и о какой версии уже сказали.
    pub update_at: i64,
    pub update_told: String,
    /// Знакомство при первом запуске пройдено.
    pub welcomed: bool,
    /// Программа закрылась ради обновления: следующий запуск вернёт вкладки, что бы ни стояло в настройках.
    pub resume: bool,
    /// Какие вкладки стояли рядом при закрытии.
    pub panes: Option<[usize; 2]>,
}

/// Ширина столбца, пока её не меняли.
pub fn column_width(k: SortKey) -> f32 {
    match k {
        SortKey::Size => 96.0,
        SortKey::Kind => 150.0,
        _ => 150.0,
    }
}

impl Settings {
    pub fn interface_look(&self, mode: crate::look::Interface) -> Look {
        if self.look.interface == mode {
            return self.look.clone();
        }
        self.saved_looks[mode as usize].clone().unwrap_or_else(|| {
            let mut l = mode.initial();
            l.picture = self.look.picture.clone();
            l.dim = self.look.dim;
            l.blur = self.look.blur;
            l.under_all = self.look.under_all;
            l
        })
    }
    fn switch_interface(&mut self, mode: crate::look::Interface) {
        let next = self.interface_look(mode);
        let previous = self.look.interface as usize;
        self.saved_looks[previous] = Some(std::mem::replace(&mut self.look, next));
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            update_check: true,
            instant: true,
            update_try: String::new(),
            update_at: 0,
            update_told: String::new(),
            welcomed: false,
            resume: false,
            theme: ThemeChoice::System,
            view: ViewMode::Details,
            show_hidden: false,
            sort: SortSpec::default(),
            pinned: Vec::new(),
            tabs: Vec::new(),
            active_tab: 0,
            preview: true,
            zoom: 1.0,
            zoom_auto: true,
            labels: default_labels(),
            animations: true,
            recent_folders: Vec::new(),
            recent_files: Vec::new(),
            visits: Vec::new(),
            typed: Vec::new(),
            keep_history: true,
            look: Look::default(),
            saved_looks: Default::default(),
            folder_looks: Vec::new(),
            keys: keys::Map::new(),
            remember_views: false,
            outside_tabs: true,
            views: Vec::new(),
            common_view: (ViewMode::Details, SortSpec::default()),
            start: Start::Last,
            single_click: false,
            history: History::default(),
            zip_level: archive::Level::Normal,
            archives_here: true,
            side_split: 0.5,
            side_closed: Vec::new(),
            columns: vec![(SortKey::Modified, column_width(SortKey::Modified)), (SortKey::Size, column_width(SortKey::Size))],
            shelf: Vec::new(),
            pane_split: 0.5,
            panes: None,
        }
    }
}

/// С чего начинать при запуске.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Start {
    /// С вкладок прошлого раза.
    Last,
    Home,
    Folder(PathBuf),
}

pub struct SearchState {
    pub query: String,
    pub cancel: Arc<AtomicBool>,
    pub done: bool,
    pub truncated: bool,
    pub scanned: u64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayoutKey {
    pub version: u64,
    pub width: f32,
    pub mode: ViewMode,
    pub mixed: bool,
    pub group: Option<SortKey>,
    pub row_h: f32,
    pub tile: f32,
    pub cards: bool,
}

pub struct Tab {
    list_cancel: Arc<AtomicBool>,
    pub id: u64,
    /// Пустой путь — «Главная».
    pub path: PathBuf,
    pub back: Vec<PathBuf>,
    pub fwd: Vec<PathBuf>,
    pub entries: Vec<Entry>,
    pub view: Vec<usize>,
    /// Растёт при каждом перестроении `view` — ключ кэша раскладки.
    pub view_version: u64,
    /// Порядок, в котором `view` построен на самом деле.
    sorted: SortSpec,
    pub selected: Selection,
    stats: std::cell::RefCell<Stats>,
    pub cursor: Option<PathBuf>,
    pub anchor: Option<PathBuf>,
    pub loading_since: Option<Instant>,
    pub error: Option<String>,
    pub generation: u64,
    pub filter: String,
    pub cat: Cat,
    pub search: Option<SearchState>,
    pub scroll_req: Option<f32>,
    pub scroll_y: f32,
    pub viewport_h: f32,
    /// При какой высоте списка прокрутили к выделенному и сколько кадров это ещё повторить.
    pub revealed: Option<(f32, u8)>,
    pub ensure_visible: bool,
    pub dir_mtime: Option<SystemTime>,
    pub last_poll: Instant,
    pub pending_select: Vec<PathBuf>,
    pub rename_after_load: bool,
    /// Момент появления содержимого — для анимации входа в папку.
    pub shown_at: Instant,
    /// Момент открытия вкладки — для анимации её появления.
    pub opened_at: Instant,
    pub layout: Layout,
    pub layout_key: Option<LayoutKey>,
    /// Вкладка показывает содержимое ZIP-архива (только чтение).
    pub in_archive: bool,
    pub want: crate::fs_model::Want,
}

impl Tab {
    fn new(id: u64, path: PathBuf) -> Tab {
        Tab {
            list_cancel: Arc::default(),
            id,
            path,
            back: Vec::new(),
            fwd: Vec::new(),
            entries: Vec::new(),
            view: Vec::new(),
            view_version: 0,
            sorted: SortSpec::default(),
            selected: Selection::default(),
            stats: Default::default(),
            cursor: None,
            anchor: None,
            loading_since: None,
            error: None,
            generation: 0,
            filter: String::new(),
            cat: Cat::All,
            search: None,
            scroll_req: Some(0.0),
            scroll_y: 0.0,
            viewport_h: 400.0,
            revealed: None,
            ensure_visible: false,
            dir_mtime: None,
            last_poll: Instant::now(),
            pending_select: Vec::new(),
            rename_after_load: false,
            shown_at: Instant::now(),
            opened_at: Instant::now(),
            layout: Layout::default(),
            layout_key: None,
            in_archive: false,
            want: Default::default(),
        }
    }

    pub fn title(&self) -> String {
        if let Some(s) = &self.search {
            return if s.query.is_empty() { "Отбор".into() } else { format!("Поиск «{}»", s.query) };
        }
        if self.path.as_os_str().is_empty() {
            return "Главная".into();
        }
        if self.is_bin() {
            return "Корзина".into();
        }
        match self.path.file_name() {
            Some(n) => n.to_string_lossy().into_owned(),
            None => self.path.to_string_lossy().trim_end_matches(['\\', '/']).to_string(),
        }
    }

    pub fn is_home(&self) -> bool {
        self.path.as_os_str().is_empty() && self.search.is_none()
    }

    /// Обычная папка (не поиск и не Главная) — сюда можно вставлять и создавать.
    pub fn is_folder(&self) -> bool {
        !self.is_home() && self.search.is_none() && !self.in_archive && !self.is_bin()
    }

    pub fn is_bin(&self) -> bool {
        self.path.as_os_str() == search::BIN
    }

    fn spec(&self, hidden: bool, sort: SortSpec) -> search::ViewSpec {
        search::ViewSpec { hidden, sort, category: self.cat, filter: self.filter.clone(), want: self.want }
    }
    pub fn rebuild(&mut self, show_hidden: bool, sort: SortSpec) {
        self.view = self.spec(show_hidden, sort).build(&self.entries, self.search.is_some());
        self.sorted = sort;
        self.view_version += 1;
    }

    /// Сколько элементов каждой категории (без учёта фильтра по категории).
    fn cat_counts_now(&self, show_hidden: bool) -> HashMap<Cat, usize> {
        let q = self.filter.trim().to_lowercase();
        let in_search = self.search.is_some();
        let mut counts = [0usize; Cat::LIST.len()];
        let now = chrono::Local::now();
        let all = !self.want.narrows();
        for e in &self.entries {
            if (show_hidden || !e.hidden) && (in_search || q.is_empty() || matches_query(&e.name_lc, &q)) && (all || self.want.fits(e, now))
            {
                counts[Cat::All as usize] += 1;
                let c = Cat::of(e.kind);
                if c != Cat::All {
                    counts[c as usize] += 1;
                }
            }
        }
        Cat::LIST.into_iter().map(|c| (c, counts[c as usize])).filter(|(_, n)| *n > 0).collect()
    }

    pub fn entry_at(&self, vi: usize) -> Option<&Entry> {
        self.view.get(vi).map(|&i| &self.entries[i])
    }

    pub fn index_of(&self, path: &Path) -> Option<usize> {
        self.view.iter().position(|&i| self.entries[i].path == path)
    }

    pub fn selected_paths(&self) -> Vec<PathBuf> {
        if self.selected.is_empty() {
            return Vec::new();
        }
        self.view.iter().map(|&i| &self.entries[i].path).filter(|p| self.selected.contains(*p)).cloned().collect()
    }

    pub fn selected_entries(&self) -> Vec<&Entry> {
        self.view.iter().map(|&i| &self.entries[i]).filter(|e| self.selected.contains(&e.path)).collect()
    }

    pub fn select_only(&mut self, path: PathBuf) {
        self.selected.clear();
        self.selected.insert(path.clone());
        self.anchor = Some(path.clone());
        self.cursor = Some(path);
        self.ensure_visible = true;
    }

    pub fn select_range(&mut self, to: usize, additive: bool) {
        let Some(to_path) = self.entry_at(to).map(|e| e.path.clone()) else { return };
        let from = self.anchor.as_ref().and_then(|a| self.index_of(a)).unwrap_or(to);
        if !additive {
            self.selected.clear();
        }
        let (a, b) = if from <= to { (from, to) } else { (to, from) };
        for vi in a..=b {
            let p = self.entries[self.view[vi]].path.clone();
            self.selected.insert(p);
        }
        self.cursor = Some(to_path);
        self.ensure_visible = true;
    }

    pub fn toggle(&mut self, path: PathBuf) {
        if !self.selected.remove(&path) {
            self.selected.insert(path.clone());
        }
        self.anchor = Some(path.clone());
        self.cursor = Some(path);
    }

    pub fn select_all(&mut self) {
        *self.selected = self.view.iter().map(|&i| self.entries[i].path.clone()).collect();
    }

    pub fn cursor_index(&self) -> Option<usize> {
        self.cursor.as_ref().and_then(|c| self.index_of(c))
    }

    fn stats(&self, show_hidden: bool) -> std::cell::Ref<'_, Stats> {
        let key = Some((self.view_version, self.selected.version, show_hidden));
        let previous = self.stats.borrow().key;
        if previous != key && previous.is_some_and(|k| k.0 == self.view_version && k.2 == show_hidden) {
            let mut stats = self.stats.borrow_mut();
            stats.selected = self.selection_stats_now();
            stats.key = key;
        } else if previous != key {
            let s = Stats {
                key,
                selected: self.selection_stats_now(),
                counts: self.cat_counts_now(show_hidden),
                folder: if self.search.is_none() && !self.filter.trim().is_empty() {
                    let n = self.entries.iter().filter(|e| show_hidden || !e.hidden).count();
                    format!("Найдено {} из {n} · {}", self.view.len(), self.folder_stats_now())
                } else {
                    self.folder_stats_now()
                },
            };
            *self.stats.borrow_mut() = s;
        }
        self.stats.borrow()
    }

    pub fn selection_stats(&self) -> (usize, u64) {
        if self.selected.is_empty() {
            return (0, 0);
        }
        let hidden = self.stats.borrow().key.is_some_and(|k| k.2);
        self.stats(hidden).selected
    }

    pub fn cat_counts(&self, show_hidden: bool) -> HashMap<Cat, usize> {
        self.stats(show_hidden).counts.clone()
    }

    /// Строка статистики папки: «4 папки · 10 файлов · 1,2 ГБ».
    pub fn folder_stats(&self, show_hidden: bool) -> String {
        self.stats(show_hidden).folder.clone()
    }

    fn folder_stats_now(&self) -> String {
        let t = self;
        let (mut d, mut f, mut size) = (0usize, 0usize, 0u64);
        for &i in &t.view {
            let e = &t.entries[i];
            if e.is_dir {
                d += 1;
            } else {
                f += 1;
                size += e.size;
            }
        }
        let mut parts = Vec::new();
        if d > 0 {
            parts.push(plural(d, "папка", "папки", "папок"));
        }
        parts.push(plural(f, "файл", "файла", "файлов"));
        if size > 0 {
            parts.push(format_size(size));
        }
        parts.join(" · ")
    }

    fn selection_stats_now(&self) -> (usize, u64) {
        if self.selected.is_empty() {
            return (0, 0);
        }
        let mut n = 0;
        let mut size = 0;
        for &i in &self.view {
            let e = &self.entries[i];
            if self.selected.contains(&e.path) {
                n += 1;
                size += e.size;
            }
        }
        (n, size)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobKind {
    Copy,
    Move,
    Zip,
    Extract,
}

pub struct Job {
    pub id: u64,
    pub kind: JobKind,
    pub label: String,
    pub dest: PathBuf,
    pub progress: SharedProgress,
    pub cancel: Arc<AtomicBool>,
    pub from_cut: bool,
    /// Номер буфера обмена на момент запуска: чужое содержимое потом не стираем.
    pub clip_seq: u32,
    pub meter: std::cell::RefCell<Meter>,
    /// Как решили поступать с совпавшими именами — нужно для повтора с правами администратора.
    pub policy: ops::Policy,
}

/// Скорость и остаток времени.
#[derive(Default)]
pub struct Meter {
    at: Option<(Instant, u64)>,
    /// Байт в секунду, сглаженно.
    speed: f64,
}

impl Meter {
    /// `done` — сколько байт готово. Замер раз в полсекунды, чтобы цифры не прыгали.
    pub fn tick(&mut self, done: u64, paused: bool, now: Instant) -> Option<f64> {
        if paused {
            self.at = None;
            return None;
        }
        match self.at {
            None => self.at = Some((now, done)),
            Some((t, d)) if now.duration_since(t).as_millis() >= 500 => {
                let v = done.saturating_sub(d) as f64 / now.duration_since(t).as_secs_f64();
                self.speed = if self.speed > 0.0 { self.speed * 0.7 + v * 0.3 } else { v };
                self.at = Some((now, done));
            }
            _ => {}
        }
        (self.speed >= 1.0).then_some(self.speed)
    }
}

/// «осталось 2 мин 10 с».
pub fn time_left(bytes: u64, speed: f64) -> String {
    let s = (bytes as f64 / speed.max(1.0)).ceil() as u64;
    match s {
        0..=59 => format!("осталось {s} с"),
        60..=599 => format!("осталось {} мин {} с", s / 60, s % 60),
        600..=3599 => format!("осталось {} мин", s / 60),
        _ => format!("осталось {} ч {} мин", s / 3600, s % 3600 / 60),
    }
}

/// Окна «Что занимает место» и «Одинаковые файлы».
pub struct Tool {
    pub center: bool,
    pub cleanup: Option<crate::cleanup::Review>,
    pub serial: u64,
    pub root: PathBuf,
    pub opened: Instant,
    pub cancel: Arc<AtomicBool>,
    pub kind: ToolKind,
}

pub enum ToolKind {
    Map {
        pr: Arc<crate::space::Progress>,
        node: Option<crate::space::Node>,
        /// Папки, в которые зашли на карте.
        trail: Vec<String>,
    },
    Dupes {
        pr: Arc<crate::dupes::Progress>,
        groups: Option<Vec<crate::dupes::Group>>,
        marked: HashSet<PathBuf>,
        min: u64,
    },
}

/// Вопрос об удалении навсегда.
pub struct Confirm {
    pub paths: Vec<PathBuf>,
    /// Просили в корзину, но на этом диске её нет.
    pub no_bin: bool,
    /// Стираем то, что уже в корзине; true — всю корзину.
    pub in_bin: Option<bool>,
}

/// Считает работы без полосы хода (удаление, отмена): пока они идут, окно не закрываем.
struct Busy(Arc<std::sync::atomic::AtomicUsize>);

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

pub struct Toast {
    pub text: String,
    pub is_error: bool,
    pub created: Instant,
    pub until: Instant,
    /// Действие, которое можно отменить прямо из уведомления.
    pub undo_id: Option<u64>,
}

pub struct Rename {
    pub tab: u64,
    pub path: PathBuf,
    pub text: String,
    pub focus: bool,
    pub error: Option<String>,
    /// Номер правки: у каждой свой черновик, поэтому текст не перетечёт на другой файл.
    pub serial: u64,
}

pub struct Drag {
    pub paths: Vec<PathBuf>,
    pub start: Instant,
}

#[derive(Clone)]
pub enum Preview {
    /// Начало файла и то, показан ли он не целиком.
    Text(Arc<str>, bool),
    /// Markdown: исходный текст, разобранный документ, показан ли не целиком.
    Markdown(Arc<str>, Arc<Vec<crate::markdown::Block>>, bool),
    Folder {
        count: usize,
        truncated: bool,
    },
    Image {
        w: u32,
        h: u32,
    },
    Nothing,
}

pub struct CmdPalette {
    pub query: String,
    pub sel: usize,
    pub opened: Instant,
    pub focus: bool,
}

#[derive(Debug, Clone)]
pub enum Action {
    Reviewed(crate::cleanup::Plan),
    Navigate(PathBuf),
    NavigateUp,
    Back,
    Forward,
    Refresh,
    Home,
    OpenEntry(PathBuf),
    /// Открыть всё выделенное: папки — вкладками, файлы — своими программами.
    OpenAll(Vec<PathBuf>),
    OpenInNewTab(PathBuf),
    OpenWith(PathBuf),
    NewTab,
    CloseTab(usize),
    SwitchTab(usize),
    Click {
        path: PathBuf,
        ctrl: bool,
        shift: bool,
    },
    SecondaryClick(PathBuf),
    SetSelection(Vec<PathBuf>),
    ClearSelection,
    SelectAll,
    Copy(Vec<PathBuf>),
    CopySel,
    CutSel,
    DeleteSel {
        permanent: bool,
    },
    CopyPathSel,
    RenameSel,
    CompressSel,
    Cut(Vec<PathBuf>),
    Paste(Option<PathBuf>),
    CopyPath(Vec<PathBuf>),
    Delete {
        paths: Vec<PathBuf>,
        permanent: bool,
    },
    ConfirmPermanentDelete,
    /// Открыть ещё одно окно.
    NewWindow,
    Redo,
    /// Две панели или одна.
    ToggleSplit,
    /// Сделать активной другую панель.
    FocusPane(usize),
    PauseJob(u64),
    SetColumns(Vec<(SortKey, f32)>),
    SetWant(crate::fs_model::Want),
    /// Ярлыки на файлы: рядом или в указанной папке.
    Shortcut {
        paths: Vec<PathBuf>,
        dir: Option<PathBuf>,
    },
    Eject(PathBuf),
    OpenBin,
    /// Вернуть из корзины; пустой список — всё.
    Restore(Vec<PathBuf>),
    EmptyBin,
    Center(PathBuf),
    SpaceMap(PathBuf),
    FreshCenter(PathBuf),
    FindDuplicates {
        root: PathBuf,
        min: u64,
    },
    HideTool,
    ResumeMap,
    CloseTool,
    ToShelf(Vec<PathBuf>),
    OffShelf(Vec<PathBuf>),
    /// Перенести всё с полки в открытую папку.
    ShelfHere(DropMode),
    /// Взять файлы с полки мышью.
    DragPaths(Vec<PathBuf>),
    /// Закрыть окно: дождаться операций или прервать их.
    Quit {
        wait: bool,
    },
    CancelConfirm,
    StartRename(PathBuf),
    /// Новое имя и что дальше: перейти к соседнему файлу или остаться в поле при ошибке.
    CommitRenameWith {
        text: String,
        next: i32,
        keep: bool,
    },
    RenameFocused,
    CancelRename,
    NewFolder,
    NewFile(create::NewFile),
    OpenTemplates,
    Compress(Vec<PathBuf>),
    Pin(PathBuf),
    Unpin(PathBuf),
    Properties(PathBuf),
    Reveal(PathBuf),
    Terminal(PathBuf),
    SetSort(SortSpec),
    SetView(ViewMode),
    /// Вид из меню, вместе с размером значков.
    Preset(usize),
    SetCat(Cat),
    ToggleHidden,
    TogglePreview,
    SetTheme(ThemeChoice),
    SetZoom(f32),
    StartSearch,
    ClearSearch,
    FilterChanged,
    BeginDrag(PathBuf),
    DropOn {
        target: PathBuf,
        mode: DropMode,
    },
    TransferTo {
        paths: Vec<PathBuf>,
        target: PathBuf,
        mode: DropMode,
    },
    Duplicate(Vec<PathBuf>),
    CopyName(Vec<PathBuf>),
    RunAsAdmin(PathBuf),
    OpenLabel {
        index: usize,
        new_tab: bool,
    },
    AddLabel {
        path: PathBuf,
        color: u8,
    },
    RemoveLabel(usize),
    LabelColor(usize, u8),
    ToggleTree(PathBuf),
    OpenSettings,
    CloseSettings,
    SetDefaultExplorer(bool),
    SetWatch(bool),
    SetAnimations(bool),
    SetZoomAuto,
    CancelJob(u64),
    EditAddress,
    FocusSearch,
    Undo,
    UndoId(u64),
    FolderSize(PathBuf),
    OpenPalette,
    ClosePalette,
    PaletteRun {
        target: Target,
        new_tab: bool,
    },
    ZipDialog(Vec<PathBuf>),
    ExtractDialog(PathBuf),
    CompressTo {
        paths: Vec<PathBuf>,
        dest: PathBuf,
    },
    ExtractTo {
        archive: PathBuf,
        dest: PathBuf,
        subfolder: bool,
    },
    BatchRename(Vec<PathBuf>),
    ResolveConflict(ops::Policy),
    /// Ответ на «такой архив уже есть».
    ResolveTaken(ops::Policy),
    /// Вернуться к окну сжатия и дать архиву другое имя.
    RenameTaken,
    RunArchive(archive::Task, ops::Policy),
    DialogOk,
    DialogClose,
    WelcomeStep(usize),
    PickFolder(PickFor),
    NewFolderWith(Vec<PathBuf>),
    InvertSelection,
    SelectSameType(String),
    QuickLook(bool),
    QuickStep(i32),
    TreeCollapse,
    TreeLocate,
    ToggleSection(String),
    Picked(PickFor, PathBuf),
    CopyText(String),
    /// Сообщить об ошибке.
    Say(String),
    OpenUrl(String),
    CheckUpdate,
    GetUpdate,
    InstallUpdate,
    /// Просьба к OneDrive: всегда держать на компьютере или освободить место.
    Keep(Vec<PathBuf>, bool),
    /// Ответ на вопрос переноса: повторить или пропустить.
    AnswerJob(u64, bool),
    /// Прерванное копирование: продолжить или забыть о нём.
    ResumeCopy(bool),
    /// Открыть файл самой программы: журнал, лицензии.
    OpenOwn(PathBuf),
    SystemProperties(PathBuf),
    /// Спросить у Windows, что умеют с этими файлами другие программы.
    ShellMenu(Vec<PathBuf>),
    ShellInvoke(u32),
    OpenJournal(JournalTab),
    /// Стереть историю с этого момента (0 — всю).
    ClearHistory(i64),
    ForgetVisit {
        path: PathBuf,
        at: i64,
        file: bool,
    },
    ShowInFolder(PathBuf),
    /// Перейти на несколько шагов назад (отрицательное) или вперёд.
    Jump(i32),
    ReopenTab,
    CloseOtherTabs(usize),
    /// Путь, введённый руками.
    GoTyped(PathBuf),
    SwitchInterface(crate::look::Interface),
    SetLook(Box<Look>),
    /// Применить готовый стиль вместе с темой.
    ApplyStyle(Option<bool>, Box<Look>),
    ExportStyle,
    ImportStyle(PathBuf),
    SetFolderLook(PathBuf, Option<Option<[u8; 3]>>, Option<Option<char>>),
    ToggleSide,
    SetStart(Start),
    /// Настройки-переключатели: какая и новое значение.
    SetFlag(Flag, bool),
    /// Взять текущий вид за общий для всех папок.
    CommonView,
    SetKey(String, Option<String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flag {
    History,
    ArchivesHere,
    SingleClick,
    RememberViews,
    OutsideTabs,
    UpdateCheck,
    Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JournalTab {
    Folders,
    Files,
    Actions,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum JournalFilter {
    All,
    Copies,
    Moves,
    Undoable,
}
impl JournalFilter {
    pub fn accepts(self, kind: history::ActKind, undoable: bool) -> bool {
        match self {
            Self::All => true,
            Self::Copies => kind == history::ActKind::Copy,
            Self::Moves => kind == history::ActKind::Move,
            Self::Undoable => undoable,
        }
    }
}

/// Окно «История».
pub struct Journal {
    pub tab: JournalTab,
    pub filter: JournalFilter,
    pub query: String,
    pub opened: Instant,
    pub focus: bool,
}

/// Подсказка в адресной строке.
pub struct Hint {
    pub path: PathBuf,
    pub at: i64,
    pub recent: bool,
}

/// Строка дерева папок.
pub struct TreeRow<'a> {
    pub depth: usize,
    pub name: &'a str,
    pub path: &'a Path,
    pub open: bool,
    pub has_children: Option<bool>,
    /// Номер диска, если это корень.
    pub drive: Option<usize>,
}

/// Окно выбора папки.
pub struct Picker {
    pub purpose: PickFor,
    pub path: PathBuf,
    /// Вложенные папки (имя, путь, скрытая); None — ещё читаются.
    pub items: Option<Result<Vec<search::Sub>, String>>,
    /// Подходящие файлы, если выбирают файл.
    pub files: Vec<(String, PathBuf)>,
    pub selected: Option<PathBuf>,
    pub filter: String,
    pub addr: String,
    /// Имя создаваемой папки, пока его вводят.
    pub naming: Option<String>,
    pub focus: bool,
    pub opened: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Attrs {
    pub read_only: bool,
    pub hidden: bool,
}

/// Для чего выбирают папку.
#[derive(Debug, Clone)]
pub enum PickFor {
    Dialog,
    Transfer {
        paths: Vec<PathBuf>,
        mode: DropMode,
    },
    /// Картинка для фона.
    Picture,
    /// Файл стиля.
    Style,
    /// Папка, с которой начинать.
    Start,
}

impl PickFor {
    /// Файлы каких типов показывать; пусто — выбирают папку.
    pub fn files(&self) -> &'static [&'static str] {
        match self {
            PickFor::Picture => &["png", "jpg", "jpeg", "webp", "bmp", "gif"],
            PickFor::Style => &[crate::look::EXT, crate::look::OLD_EXT],
            _ => &[],
        }
    }
}

pub struct Dialog {
    pub kind: DialogKind,
    pub opened: Instant,
    /// Поставить курсор в первое поле.
    pub focus: bool,
}

pub enum DialogKind {
    Zip {
        sources: Vec<PathBuf>,
        name: String,
        dest: PathBuf,
        level: archive::Level,
        separate: bool,
        trash: bool,
    },
    Extract {
        archive: PathBuf,
        dest: PathBuf,
        subfolder: bool,
        trash: bool,
    },
    /// Пароль архива; `retry` повторяется после ввода.
    Password {
        archive: PathBuf,
        text: String,
        wrong: bool,
        show: bool,
        retry: Box<Action>,
    },
    Conflict {
        sources: Vec<PathBuf>,
        dest: PathBuf,
        kind: TransferKind,
        from_cut: bool,
        conflicts: Vec<(PathBuf, PathBuf)>,
    },
    /// Имя архива или папки для распаковки уже занято.
    Taken {
        task: archive::Task,
        names: Vec<PathBuf>,
    },
    /// Что не удалось скопировать, переместить или распаковать.
    Report {
        title: String,
        lines: Vec<String>,
    },
    /// В прошлый раз программа закрылась из-за ошибки.
    Crash {
        path: PathBuf,
        text: String,
    },
    /// Знакомство: номер шага.
    Welcome(usize),
    /// Перенос ждёт решения: повторить неудавшееся или пропустить.
    Trouble {
        job: u64,
        ask: ops::Ask,
    },
    /// В прошлый раз копирование оборвалось. `None` — уже решили, что с ним делать.
    Resume(Option<Box<crate::resume::Lost>>),
    /// Окно закрывают, а операции ещё идут.
    Closing,
    /// Не хватило прав: повторить от имени администратора.
    Admin {
        task: crate::elevate::Task,
        text: String,
    },
    Props {
        entry: Entry,
        attrs: Attrs,
    },
    Batch {
        items: Vec<batch::Item>,
        opts: batch::Opts,
        planned: Vec<batch::Planned>,
    },
}

/// Выделение со счётчиком изменений: по нему понятно, что пора пересчитать сводку.
#[derive(Debug, Default, Clone)]
pub struct Selection {
    set: HashSet<PathBuf>,
    version: u64,
}

impl std::ops::Deref for Selection {
    type Target = HashSet<PathBuf>;
    fn deref(&self) -> &HashSet<PathBuf> {
        &self.set
    }
}

impl std::ops::DerefMut for Selection {
    fn deref_mut(&mut self) -> &mut HashSet<PathBuf> {
        self.version += 1;
        &mut self.set
    }
}

/// Сводка по папке и выделению — считается один раз на изменение, а не в каждом кадре.
#[derive(Debug, Default, Clone)]
struct Stats {
    key: Option<(u64, u64, bool)>,
    selected: (usize, u64),
    counts: HashMap<Cat, usize>,
    folder: String,
}

pub struct App {
    pub settings: Settings,
    pub tabs: Vec<Tab>,
    pub active: usize,
    next_id: u64,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    wake: Wake,
    pub pal: Palette,
    applied: Option<(bool, Look, Option<[u8; 3]>)>,
    pub hwnd: Option<isize>,
    /// Папки, которые просят открыть другие программы.
    /// Через сколько кадров после загрузки папки вывести окно вперёд.
    raise_in: Option<u8>,
    outside: std::collections::VecDeque<crate::inbox::Request>,
    pub drives: Vec<Drive>,
    drives_at: Option<Instant>,
    pub quick: Vec<(&'static str, char, PathBuf)>,
    pub counts: HashMap<PathBuf, usize>,
    pub clipboard: FileClipboard,
    pub cut_set: HashSet<PathBuf>,
    pub rename: Option<Rename>,
    pub addr_edit: Option<String>,
    pub addr_focus: bool,
    pub search_focus: bool,
    pub jobs: Vec<Job>,
    next_job: u64,
    pub toasts: Vec<Toast>,
    pub confirm_delete: Option<Confirm>,
    busy: Arc<std::sync::atomic::AtomicUsize>,
    /// Закрыть окно, когда закончатся операции; время — после «Прервать».
    pub quitting: Option<Option<Instant>>,
    holds_shutdown: bool,
    told_read_only: bool,
    store: crate::store::Store,
    /// Система не приняла файлы в буфер: действует свой, пока его номер не изменится.
    clip_own: Option<u32>,
    polling: bool,
    notify: crate::notify::Watcher,
    /// Сколько папок ещё сверить после сообщения Windows об изменениях.
    nudged: usize,
    /// Мгновенный поиск выключен: список имён не составляем.
    no_index: Arc<AtomicBool>,
    /// Последняя сверка была плановой, без сообщения.
    quiet_poll: bool,
    frames: u32,
    /// Когда показался первый кадр; память меряем чуть позже, в спокойном состоянии.
    settled: Option<Instant>,
    probes: std::cell::RefCell<HashMap<PathBuf, (Instant, Option<Entry>)>>,
    /// Две панели: номера вкладок слева и справа. Активная — одна из них.
    pub split: Option<[u64; 2]>,
    /// Сейчас рисуем неактивную панель.
    pub drawing_other: bool,
    last_split: Option<[u64; 2]>,
    /// Вкладка, заведённая для второй панели, и папка, с которой она открылась.
    spare: Option<(u64, PathBuf)>,
    /// Вопросы и отчёты, которые ждут, пока закроют открытое окно.
    later: std::collections::VecDeque<DialogKind>,
    /// Новое окно ставим чуть в стороне от прежнего.
    cascade: bool,
    /// С какой стороны активная панель: 0 — слева.
    pane_side: usize,
    /// Отменённое, что можно повторить: действие, последнее на тот момент действие, как повторить.
    redo: Vec<(u64, u64, UndoOp)>,
    pub tool: Option<Tool>,
    pub(crate) parked_maps: Vec<Tool>,
    pub tool_serial: u64,
    pub shelf_open: bool,
    shelf_drop: bool,
    /// Наборы букв, для которых уже подключены запасные шрифты.
    scripts: u8,
    pub drag: Option<Drag>,
    pub drop_zones: Vec<(egui::Rect, PathBuf)>,
    typeahead: (String, Instant),
    pub preview_cache: Option<(PathBuf, Option<SystemTime>, Preview)>,
    /// Markdown показывать исходным текстом.
    pub md_source: bool,
    /// Посчитанные размеры папок: None — считается.
    pub folder_sizes: HashMap<PathBuf, Option<(u64, u64)>>,
    egui: egui::Context,
    title: String,
    was_focused: bool,
    pub band: Option<(egui::Pos2, HashSet<PathBuf>)>,
    pub about_open: bool,
    pub update: crate::update::State,
    pub text_focus_at_start: bool,
    pub cmdk: Option<CmdPalette>,
    pub applied_zoom: f32,
    pub thumbs: std::cell::RefCell<crate::thumbs::Thumbs>,
    /// Дерево папок: загруженные подпапки (имя, путь, скрытая) и раскрытые узлы.
    pub tree_children: HashMap<PathBuf, Vec<(String, PathBuf, bool)>>,
    tree_loading: HashSet<PathBuf>,
    pub tree_open: HashSet<PathBuf>,
    /// Узлы, раскрытые самим приложением: при переходе в другое место они сворачиваются обратно.
    tree_auto: HashSet<PathBuf>,
    /// Папка, к которой нужно прокрутить дерево, когда её строка появится.
    pub tree_focus: Option<(PathBuf, Instant)>,
    pub tree_filter: Option<String>,
    /// Файлы, которые нужно перетащить в другую программу (курсор ушёл за окно).
    /// (файлы, переместить?)
    pub os_drag_request: Option<(Vec<PathBuf>, bool)>,
    /// После системного перетаскивания egui не видит отпускание кнопки — досылаем его сами.
    pub inject_release: bool,
    pub settings_open: bool,
    pub default_explorer: bool,
    /// Работает помощник, который открывает в Kometa папки из других программ.
    pub watching: bool,
    opened_for_path: bool,
    window_fitted: bool,
    pub preview_auto_hidden: bool,
    pub dialog: Option<Dialog>,
    pub picker: Option<Picker>,
    pub journal: Option<Journal>,
    pub sys_accent: Option<[u8; 3]>,
    pub picture: Option<egui::TextureHandle>,
    picture_key: Option<(PathBuf, bool)>,
    pub settings_page: usize,
    /// Вид до открытия настроек — чтобы можно было вернуть.
    pub look_before: Option<(Look, ThemeChoice)>,
    /// Какой команде сейчас назначают клавиши.
    pub key_wait: Option<String>,
    /// Закрытые вкладки: путь, назад, вперёд.
    closed_tabs: Vec<(PathBuf, Vec<PathBuf>, Vec<PathBuf>)>,
    /// Для какой вкладки и папки уже настроены вид и дерево.
    followed: (u64, PathBuf),
    /// Текст адресной строки при входе в правку: пока он не менялся, показываем недавние места.
    addr_start: String,
    /// Поставить курсор в конец после подстановки пути.
    pub addr_end: bool,
    /// Подпапки последней папки, набранной в адресной строке.
    addr_dirs: Option<(PathBuf, Vec<String>)>,
    pub shell: Option<crate::shellmenu::Helper>,
    /// Значки чужих пунктов меню по номеру пункта.
    pub shell_icons: HashMap<u32, egui::TextureHandle>,
    shell_serial: u64,
    /// Быстрый просмотр (пробел): когда открыт.
    pub quicklook: Option<Instant>,
    pub settings_opened: Instant,
}

impl App {
    /// Выделить эти файлы, когда откроется первая папка.
    pub fn select_at_start(&mut self, files: Vec<PathBuf>) {
        self.tab_mut().pending_select = files;
    }

    /// Выделенные файлы помощник допишет в `list` чуть позже запуска.
    pub fn select_later(&mut self, list: PathBuf) {
        let (tab, path) = (self.tab().id, self.tab().path.clone());
        let (tx, wake) = (self.tx.clone(), self.wake.clone());
        std::thread::spawn(move || {
            let files = crate::watch::read_selection(&list, Duration::from_secs(5));
            if !files.is_empty() && tx.send(Msg::Select { tab, path, files }).is_ok() {
                wake();
            }
        });
    }

    pub fn new(cc: &eframe::CreationContext<'_>, start: Option<PathBuf>, fresh: bool) -> App {
        // Масштаб ведём сами (и сохраняем в настройках), встроенный в egui отключаем.
        cc.egui_ctx.options_mut(|o| {
            o.zoom_with_keyboard = false;
            // Колесо крутит столько строк, сколько задано в Windows (обычно 3), а не треть строки.
            let speed = platform::wheel_lines().clamp(1.0, 12.0) * 38.0;
            o.input_options.line_scroll_speed = speed;
            o.input_options.scroll_zoom_speed = 1.0 / (speed * 5.0);
        });

        crate::anim::set_reduced(!platform::animations_enabled());

        // До 2.9 настройки лежали в файле eframe — переносим их.
        let old = cc.storage.and_then(|s| eframe::get_value(s, "kometa"));
        let dir = eframe::storage_dir("Strizh").unwrap_or_else(|| std::env::temp_dir().join("Strizh-settings"));
        #[cfg(debug_assertions)]
        let dir = std::env::var_os("STRIZH_TEST_PROFILE").map(PathBuf::from).unwrap_or(dir);
        let (store, settings, note) = crate::store::Store::open(dir, old);
        theme::install_fonts(&cc.egui_ctx, &settings.look.font, 0);
        keys::publish(&settings.keys);
        let (tx, rx) = mpsc::channel();
        let ctx = cc.egui_ctx.clone();
        let wake: Wake = Arc::new(move || ctx.request_repaint());
        let wake_for_thumbs = wake.clone();
        let notify = crate::notify::Watcher::new(wake.clone());

        let hwnd = {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            match cc.window_handle().map(|h| h.as_raw()) {
                Ok(RawWindowHandle::Win32(h)) => Some(h.hwnd.get()),
                _ => None,
            }
        };

        if let Some(h) = hwnd {
            crate::drop_in::install(h, wake.clone());
            platform::guard_shutdown(h);
        }

        let (tx2, wake2) = (tx.clone(), wake.clone());
        crate::inbox::listen(hwnd, move |r| {
            if tx2.send(Msg::Open(r)).is_ok() {
                wake2();
            }
        });

        let mut app = App {
            settings,
            tabs: Vec::new(),
            active: 0,
            next_id: 1,
            tx,
            rx,
            wake,
            pal: Palette::dark(),
            applied: None,
            hwnd,
            outside: Default::default(),
            raise_in: None,
            drives: Vec::new(),
            drives_at: None,
            quick: platform::quick_access(),
            counts: HashMap::new(),
            clipboard: FileClipboard::default(),
            cut_set: HashSet::new(),
            rename: None,
            addr_edit: None,
            addr_focus: false,
            search_focus: false,
            jobs: Vec::new(),
            next_job: 1,
            toasts: Vec::new(),
            confirm_delete: None,
            busy: Default::default(),
            quitting: None,
            holds_shutdown: false,
            told_read_only: false,
            store,
            clip_own: None,
            polling: false,
            notify,
            nudged: 0,
            no_index: Default::default(),
            quiet_poll: false,
            frames: 0,
            settled: None,
            probes: Default::default(),
            scripts: 0,
            split: None,
            drawing_other: false,
            pane_side: 0,
            last_split: None,
            spare: None,
            later: Default::default(),
            cascade: fresh,
            redo: Vec::new(),
            tool: None,
            parked_maps: Vec::new(),
            tool_serial: 0,
            shelf_open: true,
            shelf_drop: false,
            drag: None,
            drop_zones: Vec::new(),
            typeahead: (String::new(), Instant::now()),
            preview_cache: None,
            md_source: false,
            folder_sizes: HashMap::new(),
            egui: cc.egui_ctx.clone(),
            title: String::new(),
            was_focused: true,
            band: None,
            about_open: false,
            update: Default::default(),
            text_focus_at_start: false,
            cmdk: None,
            applied_zoom: 0.0,
            thumbs: std::cell::RefCell::new(crate::thumbs::Thumbs::new(wake_for_thumbs)),
            tree_children: HashMap::new(),
            tree_loading: HashSet::new(),
            tree_open: HashSet::new(),
            tree_auto: HashSet::new(),
            tree_focus: None,
            tree_filter: None,
            os_drag_request: None,
            inject_release: false,
            settings_open: false,
            default_explorer: platform::is_default_explorer(),
            watching: crate::watch::is_on(),
            opened_for_path: start.is_some() || fresh,
            window_fitted: false,
            preview_auto_hidden: false,
            dialog: None,
            picker: None,
            journal: None,
            sys_accent: platform::accent_color(),
            picture: None,
            picture_key: None,
            settings_page: 0,
            look_before: None,
            key_wait: None,
            closed_tabs: Vec::new(),
            followed: (u64::MAX, PathBuf::new()),
            addr_start: String::new(),
            addr_end: false,
            addr_dirs: None,
            shell: None,
            shell_icons: HashMap::new(),
            shell_serial: 0,
            quicklook: None,
            settings_opened: Instant::now(),
        };
        crate::anim::set_reduced(!app.settings.animations || !platform::animations_enabled());
        if !cfg!(test) {
            std::thread::spawn(crate::watch::ensure);
        }
        let mut start_tabs: Vec<PathBuf> = match start {
            Some(p) => vec![p],
            None if !fresh && std::mem::take(&mut app.settings.resume) => {
                app.settings.tabs.iter().filter(|p| reachable(p)).cloned().collect()
            }
            None if fresh || app.settings.start == Start::Home => vec![PathBuf::new()],
            None if matches!(&app.settings.start, Start::Folder(p) if p.is_dir()) => {
                let Start::Folder(p) = &app.settings.start else { unreachable!() };
                vec![p.clone()]
            }
            None => app.settings.tabs.iter().filter(|p| reachable(p)).cloned().collect(),
        };
        if start_tabs.is_empty() {
            start_tabs.push(PathBuf::new());
        }
        let active = if app.settings.tabs.len() == start_tabs.len() { app.settings.active_tab.min(start_tabs.len() - 1) } else { 0 };
        for p in start_tabs {
            app.open_tab(p);
        }
        app.active = active;

        let first = app.tab().path.clone();
        app.folder_view(&first);
        // Панели прошлого раза, если открылись те же вкладки.
        if !app.opened_for_path
            && let Some([a, b]) = app.settings.panes
            && app.settings.tabs.len() == app.tabs.len()
            && let (Some(x), Some(y)) = (app.tabs.get(a), app.tabs.get(b))
            && a != b
        {
            app.split = Some([x.id, y.id]);
        }
        if let Some(n) = note {
            app.toast(n, true);
        }
        let (tx, wake) = (app.tx.clone(), app.wake.clone());
        std::thread::spawn(move || {
            for l in crate::resume::lost() {
                let _ = tx.send(Msg::Lost(Box::new(l)));
                wake();
            }
        });
        if !app.settings.welcomed && !app.opened_for_path {
            app.open_later(DialogKind::Welcome(0));
        }
        if let Some((path, text)) = crate::crash::unseen() {
            app.open_later(DialogKind::Crash { path, text });
        }
        #[cfg(debug_assertions)]
        if let Some(p) = std::env::var_os("STRIZH_SAY") {
            cc.egui_ctx.add_plugin(crate::view::reach::Listener { path: p.into(), last: String::new() });
        }
        app.no_index.store(!app.settings.instant, Ordering::Relaxed);
        crate::index::keep_fresh(app.no_index.clone());
        let tried = std::mem::take(&mut app.settings.update_try);
        if !tried.is_empty() {
            let now = env!("CARGO_PKG_VERSION");
            if crate::update::newer(&tried, now) {
                crate::log::write(format!("обновление до {tried} не установилось, работает {now}"));
                app.toast(format!("Обновление до {tried} не установилось. Попробуйте ещё раз: Настройки → О программе"), true);
            } else {
                crate::log::write(format!("обновление установлено: {now}"));
                app.toast(format!("Стриж обновлён до {now}. Что нового: Настройки → О программе"), false);
            }
        }
        let due = history::now_secs() - app.settings.update_at > crate::update::DAY;
        if crate::update::REPO.is_some() && app.settings.update_check && due {
            app.check_update(false);
        }
        app
    }

    // ---------- вкладки и навигация ----------

    fn open_tab(&mut self, path: PathBuf) {
        let id = self.next_id;
        self.next_id += 1;
        self.tabs.push(Tab::new(id, path));
        self.active = self.tabs.len() - 1;
        self.load(self.active, false);
    }

    /// Имя папки для показа: «Загрузки» вместо «Downloads», «Локальный диск (C:)» вместо «C:\\».
    pub fn folder_title(&self, p: &Path) -> String {
        if p.as_os_str() == search::BIN {
            return "Корзина".into();
        }
        if let Some(q) = self.quick.iter().skip(1).find(|q| same_path_text(&q.2, p)) {
            return q.0.to_string();
        }
        if let Some(d) = self.drives.iter().find(|d| d.path == p) {
            return d.title();
        }
        p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string())
    }

    pub fn tab_title(&self, t: &Tab) -> String {
        if t.is_home() || t.search.is_some() { t.title() } else { self.folder_title(&t.path) }
    }

    pub fn label_for(&self, p: &Path) -> Option<&Label> {
        if p.as_os_str().is_empty() {
            return None;
        }
        self.settings.labels.iter().find(|l| same_path_text(&l.path, p))
    }

    pub fn tab(&self) -> &Tab {
        &self.tabs[self.active]
    }

    pub fn tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active]
    }

    fn tab_by_id(&mut self, id: u64) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    fn cancel_search(t: &mut Tab) {
        if let Some(s) = t.search.take() {
            s.cancel.store(true, Ordering::Relaxed);
        }
    }

    pub fn navigate(&mut self, path: PathBuf, record: bool) {
        let path = normalize(path);
        if !reachable(&path) {
            self.toast(format!("Расположение недоступно: {}", path.display()), true);
            return;
        }
        self.rename = None;
        self.quicklook = None;
        self.addr_edit = None;
        self.visited(&path);
        let t = &mut self.tabs[self.active];
        Self::cancel_search(t);
        if record && t.path != path {
            let old = std::mem::replace(&mut t.path, path.clone());
            t.back.push(old);
            t.fwd.clear();
        } else {
            t.path = path.clone();
        }
        t.filter.clear();
        t.want = Default::default();
        t.cat = Cat::All;
        t.selected.clear();
        t.cursor = None;
        t.anchor = None;
        // Просьбы выделить или переименовать относились к прежней папке.
        t.pending_select.clear();
        t.rename_after_load = false;
        let previous = std::mem::take(&mut t.entries);
        t.view = Vec::new();
        t.view_version += 1;
        t.error = None;
        t.scroll_req = Some(0.0);
        self.folder_view(&path);
        self.load(self.active, false);
        if previous.len() >= 4096 {
            // At most one pending list. Fall back to local destruction under pressure.
            static DROP_QUEUE: std::sync::OnceLock<std::sync::mpsc::SyncSender<Vec<Entry>>> = std::sync::OnceLock::new();
            let queue = DROP_QUEUE.get_or_init(|| {
                let (tx, rx) = std::sync::mpsc::sync_channel(1);
                std::thread::spawn(move || {
                    for entries in rx {
                        drop(entries);
                    }
                });
                tx
            });
            let _ = queue.try_send(previous);
        }
        self.tree_reveal(&path);
    }

    /// Запоминает заход в папку: для Главной, подсказок и журнала.
    fn visited(&mut self, path: &Path) {
        if !path.as_os_str().is_empty() && path.as_os_str() != search::BIN && self.settings.keep_history {
            let now = history::now_secs();
            push_recent(&mut self.settings.recent_folders, path, now, 24);
            history::push_visit(&mut self.settings.visits, path, now, 1000);
        }
    }

    /// Стала активной другая вкладка (закрыли прежнюю, вернули закрытую, открыли метку): вид папки
    /// и дерево должны перейти за ней, откуда бы ни пришла смена.
    pub fn follow_tab(&mut self) {
        let t = self.tab();
        if self.followed.0 == t.id && self.followed.1 == t.path {
            return;
        }
        let path = t.path.clone();
        self.followed = (t.id, path.clone());
        self.folder_view(&path);
        self.tree_reveal(&path);
    }

    /// Файлы и папки переехали: всё, что хранит их пути, должно вести на новое место.
    fn moved(&mut self, pairs: &[(PathBuf, PathBuf)]) {
        let map: HashMap<String, &PathBuf> = pairs.iter().filter(|(a, b)| a != b).map(|(a, b)| (path_key(a), b)).collect();
        if map.is_empty() {
            return;
        }
        let fix = |p: &mut PathBuf| match rebased(p, &map) {
            Some(q) => {
                *p = q;
                true
            }
            None => false,
        };
        let s = &mut self.settings;
        for l in &mut s.labels {
            let old = l.path.file_name().map(|n| n.to_string_lossy().into_owned());
            // Метка, названная по папке, берёт и новое имя.
            if fix(&mut l.path) && old.as_deref() == Some(&*l.name) {
                l.name = l.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            }
        }
        s.pinned.iter_mut().for_each(|p| {
            fix(p);
        });
        s.shelf.iter_mut().for_each(|p| {
            fix(p);
        });
        s.folder_looks.iter_mut().for_each(|l| {
            fix(&mut l.path);
        });
        s.views.iter_mut().for_each(|v| {
            fix(&mut v.0);
        });
        if let Start::Folder(p) = &mut s.start {
            fix(p);
        }
        for l in [&mut s.visits, &mut s.recent_files, &mut s.recent_folders, &mut s.typed] {
            l.iter_mut().for_each(|r| {
                fix(&mut r.path);
            });
        }
        if let Some(p) = &mut s.look.picture {
            fix(p);
        }
        for set in [&mut self.tree_open, &mut self.tree_auto] {
            *set = std::mem::take(set)
                .into_iter()
                .map(|mut p| {
                    fix(&mut p);
                    p
                })
                .collect();
        }
        let mut again = Vec::new();
        for (i, t) in self.tabs.iter_mut().enumerate() {
            t.back.iter_mut().chain(&mut t.fwd).for_each(|p| {
                fix(p);
            });
            if fix(&mut t.path) && t.search.is_none() {
                again.push(i);
            }
        }
        for i in again {
            self.load(i, false);
        }
    }

    /// Свой вид папки, если их запоминаем.
    fn folder_view(&mut self, path: &Path) {
        if self.settings.remember_views && !path.as_os_str().is_empty() {
            let own = self.settings.views.iter().find(|v| same_path_text(&v.0, path)).map(|v| (v.1, v.2));
            (self.settings.view, self.settings.sort) = own.unwrap_or(self.settings.common_view);
        }
    }

    /// Порядок файлов для папки: у каждой может быть свой.
    fn sort_of(&self, path: &Path) -> SortSpec {
        if !self.settings.remember_views || path.as_os_str().is_empty() || self.tab().path == path {
            return self.settings.sort;
        }
        self.settings.views.iter().find(|v| same_path_text(&v.0, path)).map_or(self.settings.common_view.1, |v| v.2)
    }

    /// Пока рисуем соседнюю панель, действует вид её папки. Возвращает прежний.
    pub fn borrow_view(&mut self, path: &Path) -> (ViewMode, SortSpec) {
        let was = (self.settings.view, self.settings.sort);
        self.folder_view(path);
        was
    }

    fn remember_view(&mut self) {
        if !self.settings.remember_views || !self.tab().is_folder() {
            return;
        }
        let path = self.tab().path.clone();
        let now = (self.settings.view, self.settings.sort);
        let v = &mut self.settings.views;
        v.retain(|x| !same_path_text(&x.0, &path));
        if now != self.settings.common_view {
            v.insert(0, (path, now.0, now.1));
            v.truncate(500);
        }
    }

    fn load(&mut self, idx: usize, keep_selection: bool) {
        let sort = self.sort_of(&self.tabs[idx].path);
        let t = &mut self.tabs[idx];
        t.list_cancel.store(true, Ordering::Relaxed);
        t.list_cancel = Arc::default();
        t.in_archive = archive::split_virtual(&t.path).is_some();
        t.generation += 1;
        t.last_poll = Instant::now();
        if !keep_selection {
            t.selected.clear();
        }
        if t.is_home() {
            t.loading_since = None;
            t.entries.clear();
            t.view.clear();
            self.refresh_drives(true);
            return;
        }
        t.loading_since = Some(Instant::now());
        if !keep_selection {
            // Новый вход в папку — при появлении содержимого проиграем анимацию.
            t.shown_at = Instant::now() + Duration::from_secs(3600);
        }
        search::spawn_list(
            search::Listing {
                tab: t.id,
                generation: t.generation,
                path: t.path.clone(),
                spec: t.spec(self.settings.show_hidden, sort),
                tree: self.tree_children.contains_key(&t.path),
                cancel: t.list_cancel.clone(),
            },
            self.tx.clone(),
            self.wake.clone(),
        );
    }

    /// Перечитывает раскрытые узлы дерева: удалённые и новые папки сразу видны.
    fn tree_refresh(&mut self) {
        let open: Vec<PathBuf> =
            self.tree_open.iter().filter(|p| self.tree_children.contains_key(*p) && !platform::is_remote(p)).cloned().collect();
        if !open.is_empty() {
            search::refresh_tree(open, self.tx.clone(), self.wake.clone());
        }
    }

    /// Сведения о файле для Главной. Для сетевых дисков — из памяти, а проверка идёт в фоне.
    pub fn probe(&self, p: &Path) -> Option<Entry> {
        let mut m = self.probes.borrow_mut();
        if !platform::is_remote(p) {
            // Главная рисуется много раз в секунду, а файлы меняются редко: диск не дёргаем в каждом кадре.
            if let Some((_, e)) = m.get(p).filter(|x| x.0.elapsed() < Duration::from_secs(2)) {
                return e.clone();
            }
            let e = Entry::from_path(p).ok();
            m.insert(p.to_path_buf(), (Instant::now(), e.clone()));
            return e;
        }
        let old = m.get(p).and_then(|x| x.1.clone());
        if m.get(p).is_none_or(|x| x.0.elapsed() > Duration::from_secs(60)) {
            m.insert(p.to_path_buf(), (Instant::now(), old.clone()));
            let (p, tx, wake) = (p.to_path_buf(), self.tx.clone(), self.wake.clone());
            std::thread::spawn(move || {
                let e = Entry::from_path(&p).ok();
                let _ = tx.send(Msg::Probed(p, e));
                wake();
            });
        }
        old
    }

    /// Подключает запасной шрифт, если в текстах встретились буквы, которых нет в основном.
    fn need_fonts(&mut self, texts: impl Iterator<Item = impl AsRef<str>>) {
        let found = texts.fold(self.scripts, |a, t| a | theme::scripts_in(t.as_ref()));
        if found != self.scripts {
            self.scripts = found;
            theme::install_fonts(&self.egui, &self.settings.look.font, found);
        }
    }

    pub fn refresh_all(&mut self) {
        self.folder_sizes.retain(|_, v| v.is_none());
        self.probes.get_mut().retain(|p, _| platform::is_remote(p));
        self.tree_refresh();
        for i in 0..self.tabs.len() {
            if self.tabs[i].search.is_none() {
                self.load(i, true);
            }
        }
    }

    fn refresh_drives(&mut self, force: bool) {
        let stale = self.drives_at.map(|t| t.elapsed() > Duration::from_secs(8)).unwrap_or(true);
        if !force && !stale {
            return;
        }
        self.drives_at = Some(Instant::now());
        let tx = self.tx.clone();
        let wake = self.wake.clone();
        let mut dirs: Vec<PathBuf> = self.quick.iter().map(|q| q.2.clone()).collect();
        dirs.extend(self.settings.pinned.iter().cloned());
        dirs.extend(self.settings.labels.iter().map(|l| l.path.clone()));
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Drives(platform::drives()));
            wake();
            dirs.sort_unstable();
            dirs.dedup();
            let counts = dirs
                .into_iter()
                .map(|d| {
                    let n = std::fs::read_dir(&d).map(|rd| rd.take(100_000).count()).unwrap_or(0);
                    (d, n)
                })
                .collect();
            let _ = tx.send(Msg::Counts(counts));
            wake();
        });
    }

    fn go_back(&mut self) {
        self.step(true);
    }

    fn go_forward(&mut self) {
        self.step(false);
    }

    /// Назад или вперёд. Папки, которых больше нет, пропускаем.
    fn step(&mut self, back: bool) {
        let mut gone = None;
        loop {
            let t = &mut self.tabs[self.active];
            let Some(p) = (if back { t.back.pop() } else { t.fwd.pop() }) else { break };
            let cur = t.path.clone();
            if p == cur {
                continue;
            }
            if !reachable(&p) {
                gone = Some(p);
                continue;
            }
            if reachable(&cur) {
                let t = &mut self.tabs[self.active];
                if back { t.fwd.push(cur.clone()) } else { t.back.push(cur.clone()) }
            }
            self.navigate(p, false);
            if back {
                self.tab_mut().pending_select = vec![cur];
            }
            return;
        }
        if let Some(p) = gone {
            self.toast(format!("Папки «{}» больше нет", self.folder_title(&p)), true);
        }
    }

    fn go_up(&mut self) {
        let t = self.tab();
        if t.search.is_some() {
            let p = t.path.clone();
            Self::cancel_search(self.tab_mut());
            self.navigate(p, false);
            return;
        }
        if t.is_home() {
            return;
        }
        let cur = t.path.clone();
        // Если папку удалили вместе с родительской — поднимаемся до первой уцелевшей.
        let parent = cur.ancestors().skip(1).find(|p| reachable(p)).map(Path::to_path_buf).unwrap_or_default();
        self.navigate(parent, true);
        self.tab_mut().pending_select = vec![cur];
    }

    pub fn open_entry(&mut self, path: &Path) {
        // Архив открываем как папку; внутри него папки — переход, файлы — распаковка во временную папку.
        if let Some((_, inner)) = archive::split_virtual(path).filter(|(_, i)| !i.is_empty() || self.settings.archives_here) {
            let is_dir = inner.is_empty() || self.tab().entries.iter().any(|e| e.path == path && e.is_dir);
            if is_dir {
                self.navigate(path.to_path_buf(), true);
                return;
            }
            self.unpack_then(vec![path.to_path_buf()], After::Open);
            return;
        }
        let known = self.tab().entries.iter().find(|e| e.path == path).map(|e| e.is_dir);
        if known.unwrap_or_else(|| path.is_dir()) {
            self.navigate(path.to_path_buf(), true);
        } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case(crate::look::EXT) || e.eq_ignore_ascii_case(crate::look::OLD_EXT))
        {
            self.apply(Action::ImportStyle(path.to_path_buf()), &self.egui.clone());
        } else {
            if self.settings.keep_history {
                push_recent(&mut self.settings.recent_files, path, history::now_secs(), 400);
            }
            if let Err(e) = platform::open(path) {
                self.toast(e, true);
            }
        }
    }

    // ---------- сообщения из фоновых потоков ----------

    /// Выводит окно вперёд, когда новая папка уже нарисована: иначе сначала мелькнула бы прежняя.
    /// Время запуска и память — в журнал: по ним видно, не стала ли новая версия медленнее.
    pub fn measure(&mut self) {
        self.frames = self.frames.saturating_add(1);
        if self.frames == 1 {
            self.refresh_drives(false);
            std::thread::spawn(create::load_system);
        }
        if self.frames == 2 {
            self.settled = Some(Instant::now());
            if let Some((ms, _)) = platform::usage() {
                crate::log::write(format!("Стриж {}: окно появилось за {ms} мс", env!("CARGO_PKG_VERSION")));
            }
        }
        if self.settled.is_some_and(|t| t.elapsed() > Duration::from_secs(20)) {
            self.settled = None;
            if let Some((_, mb)) = platform::usage() {
                crate::log::write(format!("память: {mb} МБ, вкладок: {}", self.tabs.len()));
            }
        }
    }

    pub fn raise_when_ready(&mut self, ctx: &egui::Context) {
        let Some(n) = self.raise_in else { return };
        if self.tab().loading_since.is_some() {
            return;
        }
        self.raise_in = n.checked_sub(1);
        if n == 0 {
            crate::inbox::raise();
        } else {
            ctx.request_repaint();
        }
    }

    /// Папка, которую попросили открыть извне: уже открытую вкладку показываем, иначе добавляем новую.
    fn open_outside(&mut self, r: crate::inbox::Request) {
        // Окна поверх списка закрыли бы папку, ради которой нас позвали.
        self.settings_open = false;
        self.key_wait = None;
        self.journal = None;
        self.cmdk = None;
        self.quicklook = None;
        self.addr_edit = None;
        self.apply(Action::HideTool, &self.egui.clone());
        self.raise_in = Some(2);
        self.visited(&r.dir);
        match self.tabs.iter().position(|t| t.search.is_none() && same_path_text(&t.path, &r.dir)) {
            Some(i) => {
                self.active = i;
                self.tabs[i].selected.clear();
                self.load(i, true);
            }
            None => self.open_tab(r.dir.clone()),
        }
        let dir = self.tab().path.clone();
        self.folder_view(&dir);
        self.tree_reveal(&dir);
        self.select_at_start(r.files);
        if let Some(f) = r.later {
            self.select_later(f);
        }
    }

    pub fn process_messages(&mut self) {
        crate::inbox::accept(self.settings.outside_tabs && self.quitting.is_none());
        // Пока открыт вопрос, текущую папку под ним не меняем.
        while self.dialog.is_none()
            && self.confirm_delete.is_none()
            && self.picker.is_none()
            && self.rename.is_none()
            && let Some(r) = self.outside.pop_front()
        {
            self.open_outside(r);
        }
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Listed { tab, generation, path, result, mtime, mut prepared } => {
                    if !self.tabs.iter().any(|t| t.id == tab && t.generation == generation && t.path == path && t.search.is_none()) {
                        continue;
                    }
                    if let Some(p) = prepared.as_mut() {
                        let found = self.scripts | p.scripts;
                        if found != self.scripts {
                            self.scripts = found;
                            theme::install_fonts(&self.egui, &self.settings.look.font, found);
                        }
                        if let Some(dirs) = p.dirs.take()
                            && let Some(slot) = self.tree_children.get_mut(&path)
                        {
                            *slot = dirs;
                        }
                    } else {
                        self.tree_refresh();
                    }
                    let show_hidden = self.settings.show_hidden;
                    let sort = self.sort_of(&path);
                    let mut start_rename = None;
                    let locked = result.as_ref().err().filter(|e| unpack::asks_password(e)).cloned();
                    let active = self.tabs[self.active].id == tab;
                    if let Some(t) = self.tab_by_id(tab) {
                        if t.generation != generation || t.search.is_some() {
                            continue;
                        }
                        t.loading_since = None;
                        match result {
                            Ok(v) => {
                                t.entries = v;
                                t.error = None;
                            }
                            Err(e) => {
                                t.entries.clear();
                                t.error = Some(e);
                            }
                        }
                        if t.shown_at > Instant::now() {
                            t.shown_at = Instant::now();
                        }
                        t.dir_mtime = mtime;
                        if let Some(p) = prepared
                            && p.spec == t.spec(show_hidden, sort)
                        {
                            t.view = p.ids;
                            t.sorted = sort;
                            t.view_version += 1;
                        } else {
                            t.rebuild(show_hidden, sort);
                        }
                        if !t.selected.is_empty() || !t.pending_select.is_empty() {
                            let requested = t.selected.len() + t.pending_select.len();
                            let alive: HashSet<&PathBuf> = if requested <= 4 {
                                t.entries
                                    .iter()
                                    .filter(|e| t.selected.contains(&e.path) || t.pending_select.contains(&e.path))
                                    .map(|e| &e.path)
                                    .collect()
                            } else {
                                t.entries.iter().map(|e| &e.path).collect()
                            };
                            t.selected.retain(|p| alive.contains(p));
                            if !t.pending_select.is_empty() {
                                let sel = std::mem::take(&mut t.pending_select);
                                *t.selected = sel.iter().filter(|p| alive.contains(p)).cloned().collect();
                                if let Some(first) = sel.into_iter().find(|p| alive.contains(p)) {
                                    t.cursor = Some(first.clone());
                                    t.anchor = Some(first.clone());
                                    t.ensure_visible = true;
                                    if std::mem::take(&mut t.rename_after_load) {
                                        start_rename = Some((t.id, first));
                                    }
                                }
                            }
                        }
                    }
                    if let Some(e) = locked.filter(|_| active && self.dialog.is_none())
                        && let Some((zip, _)) = archive::split_virtual(&path)
                    {
                        self.archive_error(&zip, e, Action::Refresh);
                    }
                    if let Some((id, p)) = start_rename {
                        self.begin_rename(id, p);
                    }
                }
                Msg::Open(r) => {
                    self.outside.push_back(r);
                    (self.wake)();
                }
                Msg::Select { tab, path, files } => {
                    // Если человек уже ушёл из папки или сам что-то выбрал, не мешаем.
                    if let Some(i) = self.tabs.iter().position(|t| t.id == tab && t.path == path && t.selected.is_empty()) {
                        self.tabs[i].pending_select = files;
                        if self.tabs[i].loading_since.is_none() {
                            self.load(i, true);
                        }
                    }
                }
                Msg::Polled { tab, path, mtime, sign } => {
                    self.polling = false;
                    if let Some(i) = self.tabs.iter().position(|t| t.id == tab && t.path == path)
                        && self.tabs[i].loading_since.is_none()
                        && self.tabs[i].search.is_none()
                        && (self.tabs[i].dir_mtime != mtime || sign.is_some_and(|s| s != search::signature(&self.tabs[i].entries)))
                    {
                        if self.quiet_poll && self.nudged == 0 {
                            self.notify.miss();
                        }
                        self.load(i, true);
                    }
                }
                Msg::Update(s, asked) => {
                    use crate::update::State;
                    if !matches!(s, State::Loading(..) | State::Failed(_)) {
                        self.settings.update_at = history::now_secs();
                    }
                    if let State::Found(r) = &s
                        && !asked
                        && self.settings.update_told != r.version
                    {
                        self.settings.update_told = r.version.clone();
                        self.toast(format!("Вышел Стриж {}. Обновить: Настройки → О программе", r.version), false);
                    }
                    // О неудаче незаметной проверки не говорим: человек её не просил.
                    self.update = if !asked && matches!(s, State::Failed(_)) { State::Idle } else { s };
                }
                Msg::Preview(p, at, pv) => {
                    if let Some(c) = self.preview_cache.as_mut().filter(|c| c.0 == p && c.1 == at) {
                        c.2 = *pv;
                    }
                }
                Msg::Probed(p, e) => {
                    self.probes.get_mut().insert(p, (Instant::now(), e));
                }
                Msg::AddrDirs(dir, names) => {
                    if self.addr_dirs.as_ref().is_some_and(|d| d.0 == dir) {
                        self.addr_dirs = Some((dir, names));
                    }
                }
                Msg::Conflicts { sources, dest, move_it, from_cut, conflicts } => {
                    let kind = if move_it { TransferKind::Move } else { TransferKind::Copy };
                    if conflicts.is_empty() {
                        self.start_transfer(sources, dest, kind, from_cut, ops::Policy::KeepBoth);
                    } else {
                        self.open_later(DialogKind::Conflict { sources, dest, kind, from_cut, conflicts });
                    }
                }
                Msg::Deleted { paths, forever, lost, result, at, reviewed } => {
                    // Если удалилось не всё, в ленту и в отмену попадает только удалённое.
                    let asked = paths.clone();
                    let gone: Vec<PathBuf> = paths.into_iter().filter(|p| std::fs::symlink_metadata(p).is_err()).collect();
                    self.forget_gone(&gone);
                    let lost: HashSet<PathBuf> = lost.into_iter().collect();
                    let (erased, gone): (Vec<PathBuf>, Vec<PathBuf>) = gone.into_iter().partition(|p| lost.contains(p));
                    if !erased.is_empty() {
                        let text = format!("Стёрто мимо корзины: {}", plural(erased.len(), "элемент", "элемента", "элементов"));
                        self.toast(text.clone(), false);
                        self.settings.history.push(ActKind::Delete, text, None);
                    }
                    if !gone.is_empty() {
                        let n = plural(gone.len(), "элемент", "элемента", "элементов");
                        let id = if forever {
                            let text = format!("Удалено навсегда: {n}");
                            self.toast(text.clone(), false);
                            self.settings.history.push(ActKind::Delete, text, None)
                        } else {
                            let text = format!("В корзину: {n}");
                            let id = self.settings.history.push(ActKind::Trash, text.clone(), Some(UndoOp::Trashed(gone, at)));
                            self.toast_undo(text, id);
                            id
                        };
                        let _ = id;
                    }
                    if let Err(e) = result {
                        let left: Vec<PathBuf> = asked.into_iter().filter(|p| std::fs::symlink_metadata(p).is_ok()).collect();
                        if !reviewed && ops::is_denied(&e) && !left.is_empty() {
                            self.ask_admin(crate::elevate::Task::Delete { paths: left, forever });
                        } else {
                            self.toast(e, true);
                        }
                    }
                    self.refresh_all();
                }
                Msg::Undone { id, result, left, back, redo } => {
                    // Обратная операция знает, что откуда и куда вернулось.
                    if let Some(op) = &back {
                        self.moved(&op.pairs());
                    }
                    match (left, back) {
                        (Some(op), _) => self.settings.history.put_back(id, op),
                        (None, Some(op)) if redo => self.settings.history.redone(id, op),
                        (None, Some(op)) => {
                            let top = self.settings.history.top();
                            self.redo.push((id, top, op));
                        }
                        _ => {}
                    }
                    match result {
                        Ok(_) if redo => self.toast("Сделано снова", false),
                        Ok(t) => self.toast(t, false),
                        Err(e) => self.toast(e, true),
                    }
                    self.refresh_all();
                }
                Msg::Elevated { job, task, result } => {
                    let Some(pos) = self.jobs.iter().position(|j| j.id == job) else { continue };
                    let j = self.jobs.remove(pos);
                    match result {
                        Ok(a) => self.elevated(j, task, a),
                        Err(e) => self.toast(e, true),
                    }
                    self.refresh_all();
                }
                Msg::Restored { done, bad } => {
                    if !done.is_empty() {
                        let text = format!("Возвращено из корзины: {}", plural(done.len(), "элемент", "элемента", "элементов"));
                        let id = self.settings.history.push(ActKind::Move, text.clone(), Some(UndoOp::Created(done)));
                        self.toast_undo(text, id);
                    }
                    self.report("Вернулось не всё", bad);
                    self.refresh_all();
                }
                Msg::Pasted(r) => {
                    match r {
                        None => self.toast("В буфере обмена нет ни файлов, ни картинки", false),
                        Some(Err(e)) => self.toast(e, true),
                        Some(Ok(p)) => {
                            let text = "Картинка из буфера сохранена файлом".to_string();
                            let id = self.settings.history.push(ActKind::Create, text.clone(), Some(UndoOp::Created(vec![p.clone()])));
                            self.toast_undo(text, id);
                            if p.parent().is_some_and(|d| same_dir(&self.tab().path, d)) {
                                self.tab_mut().pending_select = vec![p];
                            }
                        }
                    }
                    self.refresh_all();
                }
                Msg::Lost(l) => self.open_later(DialogKind::Resume(Some(l))),
                Msg::Note { text, is_error } => {
                    self.toast(text, is_error);
                    self.refresh_drives(true);
                    self.refresh_all();
                }
                Msg::Mapped { serial, node: got } => {
                    if let Some(Tool { kind: ToolKind::Map { node, .. }, .. }) =
                        self.tool.iter_mut().chain(self.parked_maps.iter_mut()).find(|t| t.serial == serial)
                    {
                        *node = got;
                    }
                }
                Msg::Duplicates { serial, groups: got } => {
                    if let Some(Tool { root, kind: ToolKind::Dupes { groups, .. }, .. }) = self.tool.as_mut().filter(|t| t.serial == serial)
                    {
                        if let Some(Tool { kind: ToolKind::Map { pr, .. }, .. }) = self.parked_maps.iter().find(|t| t.root == *root)
                            && let Some(center) = pr.center.lock().unwrap().as_mut()
                        {
                            center.duplicates(&got);
                        }
                        *groups = Some(got);
                    }
                }
                Msg::SearchBatch { tab, generation, entries, scanned_dirs } => {
                    self.need_fonts(entries.iter().map(|e| &e.name));
                    let (h, s) = (self.settings.show_hidden, self.settings.sort);
                    if let Some(t) = self.tab_by_id(tab)
                        && t.generation == generation
                    {
                        if let Some(st) = &mut t.search {
                            st.scanned = scanned_dirs;
                        }
                        // Пустая пачка — только весточка о ходе поиска.
                        if !entries.is_empty() {
                            t.entries.extend(entries);
                            t.rebuild(h, s);
                        }
                    }
                }
                Msg::SearchDone { tab, generation, truncated } => {
                    if let Some(t) = self.tab_by_id(tab)
                        && t.generation == generation
                        && let Some(st) = &mut t.search
                    {
                        st.done = true;
                        st.truncated = truncated;
                    }
                }
                Msg::TransferDone { job, result } => {
                    let Some(pos) = self.jobs.iter().position(|j| j.id == job) else { continue };
                    let j = self.jobs.remove(pos);
                    match result {
                        Ok(r) => self.transferred(j, r),
                        Err(e) => self.toast(e, true),
                    }
                    self.refresh_all();
                }
                Msg::Taken { task, names } => {
                    if names.is_empty() {
                        self.start_archive(task, ops::Policy::KeepBoth);
                    } else {
                        self.open_later(DialogKind::Taken { task, names });
                    }
                }
                Msg::ArchiveDone { job, result, trashed, task, policy } => {
                    let Some(pos) = self.jobs.iter().position(|j| j.id == job) else { continue };
                    let j = self.jobs.remove(pos);
                    let mut notes = std::mem::take(&mut j.progress.lock().unwrap().notes);
                    if let Ok(m) = &result {
                        notes.extend(m.failed.iter().cloned());
                        self.report(
                            if j.kind == JobKind::Zip {
                                "В архив попало не всё"
                            } else {
                                "Распаковано не всё"
                            },
                            notes,
                        );
                    }
                    match result {
                        Ok(m) if m.created.is_empty() => {
                            if m.failed.is_empty() {
                                self.toast("Всё это уже есть в папке, ничего не изменилось", false);
                            }
                        }
                        Ok(m) => {
                            let zip = j.kind == JobKind::Zip;
                            let paths = m.shown;
                            let what = match paths.as_slice() {
                                [p] => format!("«{}»", p.file_name().map(|s| s.to_string_lossy()).unwrap_or_default()),
                                v if zip => plural(v.len(), "архив", "архива", "архивов"),
                                v => plural(v.len(), "элемент", "элемента", "элементов"),
                            };
                            let here = same_dir(&self.tab().path, &j.dest);
                            let mut text = match (zip, paths.len()) {
                                (true, 1) => format!("Создан архив {what}"),
                                (true, _) => format!("Создано: {what}"),
                                _ => format!("Извлечено: {what}"),
                            };
                            if !here {
                                text.push_str(&format!(" в «{}»", self.folder_title(&j.dest)));
                            }
                            if trashed {
                                text.push_str(" · исходное в корзине");
                            }
                            let kind = if zip { ActKind::Zip } else { ActKind::Create };
                            // Исходные уже в корзине: отмена убрала бы туда же и результат, поэтому не предлагаем.
                            let undo = (!trashed).then(|| {
                                let made = UndoOp::Created(m.created);
                                if m.replaced.is_empty() { made } else { UndoOp::Many(vec![made, UndoOp::Trashed(m.replaced, m.at)]) }
                            });
                            let id = self.settings.history.push(kind, text.clone(), undo);
                            if trashed {
                                self.toast(text, false)
                            } else {
                                self.toast_undo(text, id)
                            }
                            if here {
                                self.tab_mut().pending_select = paths;
                            }
                        }
                        Err(e) => match &task {
                            archive::Task::Extract { archive, .. } => {
                                let zip = archive.clone();
                                self.archive_error(&zip, e, Action::RunArchive(task, policy));
                            }
                            _ => self.toast(e, true),
                        },
                    }
                    self.refresh_all();
                }
                Msg::Unpacked { job, asked, after, result } => {
                    self.jobs.retain(|j| j.id != job);
                    match (result, after) {
                        (Ok(real), After::Open) => {
                            // Правки во временной копии никуда не попадут, поэтому открываем только для чтения.
                            for f in &real {
                                if let Ok(m) = std::fs::metadata(f)
                                    && m.is_file()
                                {
                                    let mut p = m.permissions();
                                    p.set_readonly(true);
                                    let _ = std::fs::set_permissions(f, p);
                                }
                            }
                            let doc = asked.first().is_some_and(|p| {
                                use crate::fs_model::FileKind::*;
                                let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
                                !matches!(crate::fs_model::FileKind::from_ext(&ext), Image | Video | Audio | Executable | Font | Shortcut)
                            });
                            if doc && !std::mem::replace(&mut self.told_read_only, true) {
                                self.toast("Файл открыт из архива только для просмотра. Чтобы править, сначала извлеките его", false);
                            }
                            if let Some(Err(e)) = real.first().map(|f| platform::open(f)) {
                                self.toast(e, true);
                            }
                        }
                        (Ok(real), After::Into(target)) => {
                            let ctx = self.egui.clone();
                            self.apply(Action::TransferTo { paths: real, target, mode: DropMode::Copy }, &ctx);
                        }
                        (Ok(real), After::Copy) => {
                            let ctx = self.egui.clone();
                            self.apply(Action::Copy(real), &ctx);
                        }
                        (Err(e), after) => {
                            let zip = asked.first().and_then(|p| archive::split_virtual(p)).map(|x| x.0).unwrap_or_default();
                            let retry = match (after, asked.first()) {
                                (After::Open, Some(p)) => Action::OpenEntry(p.clone()),
                                (After::Into(target), _) => Action::TransferTo { paths: asked, target, mode: DropMode::Copy },
                                _ => Action::Copy(asked),
                            };
                            self.archive_error(&zip, e, retry);
                        }
                    }
                }
                Msg::Shell { serial, reply } => {
                    if let Some(s) = self.shell.as_mut().filter(|s| s.serial == serial) {
                        let items = match &reply {
                            crate::shellmenu::Reply::Apps(v) | crate::shellmenu::Reply::Items(v) => v,
                        };
                        for (id, (w, h, px)) in items.iter().filter_map(|i| Some((i.id, i.icon.as_ref()?))) {
                            let img = egui::ColorImage::from_rgba_premultiplied([*w, *h], px);
                            let t = self.egui.load_texture(format!("shell:{serial}:{id}"), img, egui::TextureOptions::LINEAR);
                            self.shell_icons.insert(id, t);
                        }
                        s.accept(reply);
                    }
                }
                Msg::Picture { key, image } => {
                    if self.picture_key.as_ref() == Some(&key) {
                        self.picture = image.map(|i| self.egui.load_texture("picture", i, egui::TextureOptions::LINEAR));
                        if self.picture.is_none() {
                            self.toast("Картинку для фона не удалось открыть", true);
                        }
                    }
                }
                Msg::PickList { path, result, files } => {
                    if let Some(p) = self.picker.as_mut().filter(|p| p.path == path) {
                        p.items = Some(result);
                        p.files = files;
                    }
                }
                Msg::Drives(d) => {
                    let first = self.drives.is_empty();
                    self.drives = d;
                    if first {
                        let p = self.tab().path.clone();
                        self.tree_reveal(&p);
                    }
                }
                Msg::TreeChildren { path, dirs } => {
                    self.tree_loading.remove(&path);
                    self.tree_children.insert(path, dirs);
                }
                Msg::Counts(c) => self.counts = c.into_iter().collect(),
                Msg::FolderSize { path, result } => match result {
                    Some(r) => {
                        self.folder_sizes.insert(path, Some(r));
                    }
                    None => {
                        self.folder_sizes.remove(&path);
                    }
                },
            }
        }
    }

    /// Удалённые файлы убираем с полки, с карты места и из списка одинаковых.
    fn forget_gone(&mut self, gone: &[PathBuf]) {
        let gone: HashSet<&PathBuf> = gone.iter().collect();
        self.settings.shelf.retain(|p| !gone.contains(p));
        for t in self.tool.iter_mut().chain(self.parked_maps.iter_mut()) {
            match &mut t.kind {
                ToolKind::Map { node: Some(n), .. } => {
                    for p in &gone {
                        let Ok(rel) = p.strip_prefix(&t.root) else { continue };
                        let mut parts: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
                        if let Some(name) = parts.pop() {
                            n.remove(&parts, &name);
                        }
                    }
                }
                ToolKind::Dupes { groups: Some(g), marked, .. } => {
                    marked.retain(|p| !gone.contains(p));
                    g.iter_mut().for_each(|g| g.files.retain(|f| !gone.contains(&f.path)));
                    g.retain(|g| g.files.len() > 1);
                }
                _ => {}
            }
        }
    }

    /// Итог копирования или перемещения: лента, отмена, список того, что не получилось.
    fn transferred(&mut self, j: Job, r: ops::Report) {
        if j.from_cut && (!r.done.is_empty() || (r.failed.is_empty() && !r.cancelled)) {
            self.cut_set.clear();
            self.clipboard = FileClipboard::default();
            // Пока файлы переносились, человек мог скопировать что-то другое.
            if platform::clipboard_seq() == j.clip_seq {
                platform::clear_file_clipboard();
            }
        }
        let copy = j.kind == JobKind::Copy;
        let moved = if copy { Vec::new() } else { r.done.clone() };
        let n = plural(r.done.len(), "элемент", "элемента", "элементов");
        let dest = self.folder_title(&j.dest);
        if !r.done.is_empty() {
            let (kind, mut text, mut undo) = if copy {
                (ActKind::Copy, format!("Скопировано {n} в «{dest}»"), UndoOp::Created(r.done.iter().map(|p| p.1.clone()).collect()))
            } else {
                (ActKind::Move, format!("Перемещено {n} в «{dest}»"), UndoOp::Moved(r.done.clone()))
            };
            if r.cancelled {
                text.push_str(" · остальное отменено");
            }
            if !r.replaced.is_empty() {
                undo = UndoOp::Many(vec![undo, UndoOp::Trashed(r.replaced, r.at)]);
            }
            if r.resumed {
                text.push_str(" · после восстановления, без автоматической отмены");
                self.settings.history.push(kind, text.clone(), None);
                self.toast(text, false);
            } else {
                let id = self.settings.history.push(kind, text.clone(), Some(undo));
                self.toast_undo(text, id);
            }
        } else if r.cancelled {
            self.toast(if copy { "Копирование отменено" } else { "Перемещение отменено" }, false);
        }
        if same_dir(&self.tab().path, &j.dest) {
            self.tab_mut().pending_select = r.done.into_iter().map(|p| p.1).collect();
        }
        // Перенесённое с полки там больше не нужно.
        if !copy {
            self.settings.shelf.retain(|p| !moved.iter().any(|m| m.0 == *p));
            self.moved(&moved);
        }
        if !r.denied.is_empty() {
            let task = crate::elevate::Task::Transfer { sources: r.denied, dest: j.dest, move_it: !copy, policy: j.policy };
            // Повторить предлагаем только эти элементы, об остальных неудачах говорим отдельно и полностью.
            let crate::elevate::Task::Transfer { sources, .. } = &task else { unreachable!() };
            let again: HashSet<&Path> = sources.iter().map(PathBuf::as_path).collect();
            let about = |e: &str| Some(PathBuf::from(e.split_once('«')?.1.split_once('»')?.0));
            let other: Vec<String> = r
                .failed
                .into_iter()
                .filter(|e| !(ops::is_denied(e) && about(e).is_some_and(|p| p.ancestors().any(|a| again.contains(a)))))
                .collect();
            self.ask_admin(task);
            self.report(if copy { "Скопировано не всё" } else { "Перемещено не всё" }, other);
            return;
        }
        self.report(if copy { "Скопировано не всё" } else { "Перемещено не всё" }, r.failed);
    }

    /// Показывает, что не получилось: одну ошибку — уведомлением, несколько — списком.
    fn report(&mut self, title: &str, lines: Vec<String>) {
        match lines.as_slice() {
            [] => {}
            [one] => self.toast(one.clone(), true),
            _ => self.open_later(DialogKind::Report { title: title.into(), lines }),
        }
    }

    // ---------- закрытие окна ----------

    /// Идут ли операции, которые нельзя обрывать.
    fn working(&self) -> bool {
        !self.jobs.is_empty() || self.busy.load(Ordering::SeqCst) > 0
    }

    /// Не даёт окну закрыться посреди копирования: спрашивает, что делать.
    pub fn guard_close(&mut self, ctx: &egui::Context) {
        // Выключение компьютера тоже подождёт: Windows покажет, кто и почему его держит.
        let working = self.working();
        if std::mem::replace(&mut self.holds_shutdown, working) != working
            && let Some(h) = self.hwnd
        {
            platform::hold_shutdown(h, working);
        }
        use egui::ViewportCommand::{CancelClose, Close};
        let stuck = matches!(self.quitting, Some(Some(at)) if at.elapsed() > Duration::from_secs(60));
        let free = !self.working() || stuck;
        if ctx.input(|i| i.viewport().close_requested()) {
            if free {
                return;
            }
            ctx.send_viewport_cmd(CancelClose);
            if self.jobs.is_empty() {
                // Удаление или отмена занимают секунды — просто дожидаемся.
                self.quitting = Some(None);
                self.toast("Заканчиваю последнее действие и закрываюсь", false);
            } else {
                self.quitting = None;
                self.confirm_delete = None;
                self.open_dialog(DialogKind::Closing);
            }
            return;
        }
        if self.quitting.is_some() {
            if free {
                ctx.send_viewport_cmd(Close);
            } else {
                ctx.request_repaint_after(Duration::from_millis(200));
            }
        }
    }

    // ---------- подсказки адресной строки ----------

    pub fn address_matches(&mut self, text: &str) -> Vec<Hint> {
        const MAX: usize = 9;
        let mut out: Vec<Hint> = Vec::new();
        let s = &self.settings;
        let cur = &self.tab().path;
        let add = |r: &Recent, out: &mut Vec<Hint>| {
            if out.len() < MAX && !same_path_text(&r.path, cur) && !out.iter().any(|h| same_path_text(&h.path, &r.path)) {
                out.push(Hint { path: r.path.clone(), at: r.at, recent: true });
            }
        };
        if text.trim().is_empty() || text == self.addr_start {
            s.typed.iter().take(4).for_each(|r| add(r, &mut out));
            s.visits.iter().for_each(|r| add(r, &mut out));
            out.sort_by_key(|h| -h.at);
            return out;
        }
        // Сначала вложенные папки набранного пути, затем подходящее из истории.
        let full = crate::fs_model::expand_user_path(text);
        let cut = text.ends_with(['\\', '/']);
        let (dir, tail) = if cut {
            (full.clone(), String::new())
        } else {
            (
                full.parent().map(Path::to_path_buf).unwrap_or_default(),
                full.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default(),
            )
        };
        if dir.is_absolute() {
            if self.addr_dirs.as_ref().is_none_or(|d| d.0 != dir) {
                // Папку читаем в фоне: на отключённом сетевом диске это заняло бы полминуты.
                self.addr_dirs = Some((dir.clone(), Vec::new()));
                let (dir, tx, wake) = (dir.clone(), self.tx.clone(), self.wake.clone());
                std::thread::spawn(move || {
                    let mut v: Vec<String> = std::fs::read_dir(&dir)
                        .map(|rd| {
                            rd.flatten()
                                .take(5000)
                                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                                .map(|e| e.file_name().to_string_lossy().into_owned())
                                .collect()
                        })
                        .unwrap_or_default();
                    v.sort_by(|a, b| crate::fs_model::natural_cmp(&a.to_lowercase(), &b.to_lowercase()));
                    let _ = tx.send(Msg::AddrDirs(dir, v));
                    wake();
                });
            }
            let names = self.addr_dirs.as_ref().map(|d| d.1.as_slice()).unwrap_or_default();
            for n in names.iter().filter(|n| n.to_lowercase().starts_with(&tail)).take(6) {
                out.push(Hint { path: dir.join(n), at: 0, recent: false });
            }
        }
        let q = text.trim().to_lowercase();
        let s = &self.settings;
        for r in s.typed.iter().chain(&s.visits).filter(|r| r.path.to_string_lossy().to_lowercase().contains(&q)) {
            if out.len() < MAX && !out.iter().any(|h| same_path_text(&h.path, &r.path)) {
                out.push(Hint { path: r.path.clone(), at: r.at, recent: true });
            }
        }
        out
    }

    // ---------- окно выбора папки ----------

    pub fn picker_go(&mut self, p: &mut Picker, path: PathBuf) {
        // На Главной и внутри ZIP выбирать нечего — начинаем с ближайшей настоящей папки.
        let real = path.ancestors().find(|a| !a.as_os_str().is_empty() && a.is_dir()).map(Path::to_path_buf);
        p.path = real.or_else(dirs::home_dir).unwrap_or_default();
        p.selected = None;
        p.filter.clear();
        p.naming = None;
        p.items = None;
        self.picker_load(p);
    }

    pub fn picker_load(&mut self, p: &mut Picker) {
        p.addr = p.path.display().to_string();
        let (path, tx, wake) = (p.path.clone(), self.tx.clone(), self.wake.clone());
        let exts = p.purpose.files();
        std::thread::spawn(move || {
            let mut files = Vec::new();
            let result = crate::fs_model::read_dir_entries(&path)
                .map(|v| {
                    files = v
                        .iter()
                        .filter(|e| !e.is_dir && exts.contains(&e.ext.as_str()))
                        .map(|e| (e.name.clone(), e.path.clone()))
                        .collect();
                    search::tree_dirs(&v)
                })
                .map_err(|e| ops::humanize_io(&e));
            files.sort_by(|a, b| crate::fs_model::natural_cmp(&a.0.to_lowercase(), &b.0.to_lowercase()));
            let _ = tx.send(Msg::PickList { path, result, files });
            wake();
        });
    }

    /// Личный вид папки: цвет и значок.
    pub fn folder_look_of(&self, p: &Path) -> (Option<[u8; 3]>, Option<char>) {
        self.settings.folder_looks.iter().find(|l| l.path == p).map_or((None, None), |l| (l.color, l.mark))
    }

    // ---------- дерево папок ----------

    pub fn tree_request(&mut self, path: PathBuf) {
        if self.tree_loading.insert(path.clone()) {
            search::spawn_tree(path, self.tx.clone(), self.wake.clone());
        }
    }

    /// Раскрывает дерево до текущей папки (как «Развернуть до открытой папки» в проводнике).
    fn tree_reveal(&mut self, path: &Path) {
        if path.as_os_str().is_empty() {
            return;
        }
        let Some(root) = self.drives.iter().map(|d| d.path.clone()).filter(|r| path.starts_with(r)).max_by_key(|r| r.as_os_str().len())
        else {
            return;
        };
        let mut chain: Vec<PathBuf> = path.ancestors().skip(1).take_while(|a| a.starts_with(&root)).map(|a| a.to_path_buf()).collect();
        chain.reverse();
        // Чужие ветки, раскрытые автоматически, сворачиваем — дерево не разрастается.
        for old in std::mem::take(&mut self.tree_auto) {
            if chain.contains(&old) {
                self.tree_auto.insert(old);
            } else if old != root {
                self.tree_open.remove(&old);
            }
        }
        for a in chain {
            if self.tree_open.insert(a.clone()) {
                self.tree_auto.insert(a.clone());
            }
            if !self.tree_children.contains_key(&a) {
                self.tree_request(a);
            }
        }
        self.tree_focus = Some((path.to_path_buf(), Instant::now()));
    }

    pub fn tree_busy(&self) -> bool {
        !self.tree_loading.is_empty()
    }

    /// Плоский список видимых строк дерева: диски и раскрытые под ними папки.
    pub fn tree_rows(&self, limit: usize) -> Vec<TreeRow<'_>> {
        let mut out = Vec::new();
        for (i, d) in self.drives.iter().enumerate() {
            out.push(TreeRow {
                depth: 0,
                name: "",
                path: &d.path,
                open: self.tree_open.contains(&d.path),
                has_children: None,
                drive: Some(i),
            });
            self.tree_walk(&d.path, 1, &mut out, limit);
        }
        // Фильтр оставляет подходящие папки и путь к ним.
        if let Some(q) = self.tree_filter.as_ref().map(|q| q.trim().to_lowercase()).filter(|q| !q.is_empty()) {
            filter_tree(&mut out, &q);
        }
        out
    }

    fn tree_walk<'a>(&'a self, dir: &Path, depth: usize, out: &mut Vec<TreeRow<'a>>, limit: usize) {
        if !self.tree_open.contains(dir) {
            return;
        }
        let Some(children) = self.tree_children.get(dir) else { return };
        for (name, path, hidden) in children {
            if out.len() >= limit {
                return;
            }
            if *hidden && !self.settings.show_hidden {
                continue;
            }
            let open = self.tree_open.contains(path);
            // Есть ли подпапки: None — ещё не знаем (стрелку показываем).
            let has_children = self.tree_children.get(path).map(|c| c.iter().any(|x| self.settings.show_hidden || !x.2));
            out.push(TreeRow { depth, name, path, open, has_children, drive: None });
            if open {
                self.tree_walk(path, depth + 1, out, limit);
            }
        }
    }

    pub fn toast(&mut self, text: impl Into<String>, is_error: bool) {
        let secs = if is_error { 6 } else { 3 };
        let now = Instant::now();
        let text = text.into();
        // То же самое ещё раз — продлеваем показ, а не складываем одинаковые друг на друга.
        if let Some(t) = self.toasts.iter_mut().find(|t| t.text == text && t.undo_id.is_none()) {
            t.until = now + Duration::from_secs(secs);
            return;
        }
        self.toasts.push(Toast { text, is_error, created: now, until: now + Duration::from_secs(secs), undo_id: None });
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
    }

    fn toast_undo(&mut self, text: String, undo_id: u64) {
        let now = Instant::now();
        self.toasts.push(Toast { text, is_error: false, created: now, until: now + Duration::from_secs(6), undo_id: Some(undo_id) });
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
    }

    pub fn poll_changes(&mut self, ctx: &egui::Context) {
        // Меню закрыли — помощник с чужими расширениями больше не нужен.
        if self.shell.is_some() && !egui::Popup::is_any_open(ctx) {
            self.shell = None;
        }
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        let regained = focused && !self.was_focused;
        let lost = !focused && self.was_focused;
        self.was_focused = focused;
        if regained {
            self.sys_accent = platform::accent_color();
            self.tree_refresh();
        }
        // Переключились между окнами Kometa — обмениваемся настройками через файл.
        if regained || (!focused && lost) {
            self.sync_settings();
        }
        // Соседнюю панель проверяем через раз: папку в ней тоже могли изменить.
        let mut idx = self.active;
        if let Some([a, b]) = self.panes() {
            let other = if a == idx { b } else { a };
            if regained && !self.tabs[other].is_home() && self.tabs[other].search.is_none() {
                self.load(other, true);
            }
            if !regained && self.tabs[other].last_poll < self.tabs[idx].last_poll && !self.tabs[other].is_home() {
                idx = other;
            }
        }
        let seen = self.panes().map_or(vec![self.active], |p| p.to_vec());
        let seen: Vec<PathBuf> = seen.into_iter().map(|i| &self.tabs[i]).filter(|t| t.is_folder()).map(|t| t.path.clone()).collect();
        let count = seen.len();
        self.notify.look_at(seen);
        if self.notify.take() {
            self.nudged = count;
        }
        let t = &self.tabs[idx];
        if t.search.is_some() || t.loading_since.is_some() {
            return;
        }
        if t.is_home() {
            if regained || self.drives_at.map(|d| d.elapsed() > Duration::from_secs(8)).unwrap_or(true) {
                self.refresh_drives(false);
            }
            ctx.request_repaint_after(Duration::from_secs(8));
            return;
        }
        if regained {
            self.load(idx, true);
            return;
        }
        // Сообщения доходят — часто сверять папку незачем, остаётся редкая подстраховка. Во время большого
        // копирования их сотни в секунду, поэтому сверяем не чаще четырёх раз.
        let calm = if self.notify.alive() && t.is_folder() && !platform::is_remote(&t.path) { 10_000 } else { 1500 };
        let every = Duration::from_millis(if self.nudged > 0 { 250 } else { calm });
        if t.last_poll.elapsed() >= every && !(self.nudged > 0 && self.polling) {
            self.quiet_poll = self.nudged == 0 && calm > 5000;
            self.nudged = self.nudged.saturating_sub(1);
            let t_mtime = t.dir_mtime;
            let (tab, path) = (t.id, t.path.clone());
            // Дата папки не меняется, когда растёт файл внутри, а на флешках — и когда файл добавили.
            // Небольшую папку на своём диске поэтому сверяем по содержимому.
            let small = t.entries.len() <= 2000 && !t.in_archive && !t.is_bin() && !platform::is_remote(&path);
            let known = small.then(|| search::signature(&t.entries));
            self.tabs[idx].last_poll = Instant::now();
            if !std::mem::replace(&mut self.polling, true) {
                let (tx, wake, shown) = (self.tx.clone(), self.wake.clone(), t_mtime);
                std::thread::spawn(move || {
                    let mtime = search::dir_mtime(&path);
                    let sign = known.and_then(|_| crate::fs_model::read_dir_entries(&path).ok()).map(|v| search::signature(&v));
                    let changed = mtime != shown || sign != known;
                    let _ = tx.send(Msg::Polled { tab, path, mtime, sign });
                    if changed {
                        wake();
                    }
                });
            }
        }
        ctx.request_repaint_after(if self.nudged > 0 { Duration::from_millis(260) } else { every + Duration::from_millis(100) });
    }

    pub fn apply_theme(&mut self, ctx: &egui::Context) {
        let dark = match self.settings.theme {
            ThemeChoice::Dark => true,
            ThemeChoice::Light => false,
            ThemeChoice::System => ctx.system_theme().map(|t| t == egui::Theme::Dark).unwrap_or(true),
        };
        let look = &self.settings.look;
        if !self.applied.as_ref().is_some_and(|x| x.0 == dark && x.1 == *look && x.2 == self.sys_accent) {
            let look = look.clone();
            if self.applied.as_ref().is_some_and(|x| x.1.font != look.font) {
                theme::install_fonts(ctx, &look.font, self.scripts);
            }
            let key = look.picture.clone().map(|p| (p, look.blur));
            if key != self.picture_key {
                if key.is_none() {
                    self.picture = None;
                }
                self.picture_key = key.clone();
                if let Some(key) = key {
                    let (tx, wake) = (self.tx.clone(), self.wake.clone());
                    std::thread::spawn(move || {
                        let image = crate::look::load_picture(&key.0, key.1)
                            .map(|i| egui::ColorImage::from_rgba_unmultiplied([i.width() as usize, i.height() as usize], i.as_raw()));
                        let _ = tx.send(Msg::Picture { key, image });
                        wake();
                    });
                }
            }
            theme::set_round(look.round);
            crate::icons::set_folder_color(look.folder);
            self.pal = Palette::build(dark, &look, self.sys_accent);
            theme::apply(ctx, &self.pal);
            // Над картинкой затухание у краёв прокрутки выглядит светлой полосой.
            if look.picture.is_some() {
                ctx.global_style_mut(|s| s.spacing.scroll.fade.strength = 0.0);
            }
            if crate::anim::reduced() {
                ctx.global_style_mut(|s| s.animation_time = 0.0);
            }
            if let Some(h) = self.hwnd {
                let c = self.pal.chrome;
                let t = self.pal.text;
                platform::style_titlebar(h, dark, [c.r(), c.g(), c.b()], [t.r(), t.g(), t.b()]);
            }
            self.applied = Some((dark, look, self.sys_accent));
        }
        let z = self.effective_zoom(ctx);
        if (z - self.applied_zoom).abs() > 0.001 {
            ctx.set_zoom_factor(z);
            self.applied_zoom = z;
        }
        self.fit_window_once(ctx);
    }

    /// Размер экрана в «логических» точках Windows (с учётом масштаба системы, без нашего).
    fn screen_points(&self, ctx: &egui::Context) -> Option<egui::Vec2> {
        let m = ctx.input(|i| i.viewport().monitor_size)?;
        (m.x > 100.0 && m.y > 100.0).then(|| m * ctx.zoom_factor())
    }

    /// Масштаб интерфейса: ручной или «Авто» — под размер экрана с учётом масштаба Windows.
    pub fn effective_zoom(&self, ctx: &egui::Context) -> f32 {
        if !self.settings.zoom_auto {
            return self.settings.zoom.clamp(0.8, 1.5);
        }
        self.screen_points(ctx).map(|s| auto_zoom(s.x, s.y)).unwrap_or(1.0)
    }

    /// Окно больше экрана (маленький ноутбук, масштаб 150 %) — один раз ужимаем и ставим по центру.
    fn fit_window_once(&mut self, ctx: &egui::Context) {
        if self.window_fitted {
            return;
        }
        let (mon, inner, maximized) = ctx.input(|i| (i.viewport().monitor_size, i.viewport().inner_rect, i.viewport().maximized));
        let (Some(mon), Some(inner)) = (mon, inner) else { return };
        self.window_fitted = true;
        if maximized == Some(true) {
            return;
        }
        if std::mem::take(&mut self.cascade)
            && let Some(r) = ctx.input(|i| i.viewport().outer_rect)
        {
            // Иначе новое окно легло бы ровно поверх прежнего и казалось бы, что ничего не открылось.
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(r.min + egui::vec2(36.0, 36.0)));
        }
        // Оставляем место под панель задач и рамку окна.
        let avail = egui::vec2(mon.x * 0.96, mon.y * 0.88);
        let size = inner.size();
        if size.x > avail.x || size.y > avail.y {
            let new = egui::vec2(size.x.min(mon.x * 0.9), size.y.min(mon.y * 0.84));
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(new));
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(
                ((mon.x - new.x) / 2.0).max(0.0),
                ((mon.y - new.y - 40.0) / 2.0).max(0.0),
            )));
            crate::log::write(format!("окно ужато под экран: {size:?} → {new:?}, экран {mon:?}"));
        }
    }

    pub fn update_title(&mut self, ctx: &egui::Context) {
        let t = format!("{} — Стриж", self.tab_title(self.tab()));
        if t != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(t.clone()));
            self.title = t;
        }
    }

    // ---------- операции ----------

    fn current_dir(&self) -> Option<PathBuf> {
        let t = self.tab();
        if t.is_folder() { Some(t.path.clone()) } else { None }
    }

    fn begin_rename(&mut self, tab: u64, path: PathBuf) {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        self.next_job += 1;
        self.rename = Some(Rename { tab, path, text: name, focus: true, error: None, serial: self.next_job });
    }

    fn new_job(&mut self, kind: JobKind, label: String, dest: PathBuf, from_cut: bool) -> (u64, SharedProgress, Arc<AtomicBool>) {
        let id = self.next_job;
        self.next_job += 1;
        let progress: SharedProgress = Arc::new(Mutex::new(Progress::default()));
        let cancel = Arc::new(AtomicBool::new(false));
        let clip_seq = platform::clipboard_seq();
        self.jobs.push(Job {
            id,
            kind,
            label,
            dest,
            progress: progress.clone(),
            cancel: cancel.clone(),
            from_cut,
            clip_seq,
            meter: Default::default(),
            policy: ops::Policy::KeepBoth,
        });
        (id, progress, cancel)
    }

    /// Копирует или перемещает; если в папке уже есть такие имена — сначала спрашивает, что делать.
    fn request_transfer(&mut self, sources: Vec<PathBuf>, dest: PathBuf, kind: TransferKind, from_cut: bool) {
        let (tx, wake, busy) = (self.tx.clone(), self.wake.clone(), self.busy());
        std::thread::spawn(move || {
            let conflicts = ops::conflicts(&sources, &dest);
            let _ = tx.send(Msg::Conflicts { sources, dest, move_it: kind == TransferKind::Move, from_cut, conflicts });
            drop(busy);
            wake();
        });
    }

    fn open_dialog(&mut self, kind: DialogKind) {
        self.quicklook = None;
        if let Some(d) = self.dialog.take()
            && matches!(kind, DialogKind::Closing)
        {
            self.later.push_front(d.kind);
        }
        self.dialog = Some(Dialog { kind, opened: Instant::now(), focus: true });
    }

    /// Окно, которое появляется само: открытое человеком не закрывает, а ждёт своей очереди.
    pub fn check_update(&mut self, asked: bool) {
        use crate::update::State;
        if matches!(self.update, State::Checking | State::Loading(..) | State::Ready(..)) {
            return;
        }
        self.update = State::Checking;
        let (tx, wake) = (self.tx.clone(), self.wake.clone());
        std::thread::spawn(move || {
            if !asked {
                // Запуск важнее: проверяем, когда окно уже открылось и спокойно.
                std::thread::sleep(Duration::from_secs(8));
            }
            let s = crate::update::check().map_or_else(State::Failed, |r| r.map_or(State::Latest, State::Found));
            crate::log::write(match &s {
                State::Found(r) => format!("обновление: вышла {}", r.version),
                State::Failed(e) => format!("обновление: {e}"),
                _ => "обновление: стоит последняя версия".into(),
            });
            let _ = tx.send(Msg::Update(s, asked));
            wake();
        });
    }

    fn open_later(&mut self, kind: DialogKind) {
        if self.dialog.is_some() || self.confirm_delete.is_some() || self.picker.is_some() {
            self.later.push_back(kind);
        } else {
            self.open_dialog(kind);
        }
    }

    pub fn next_dialog(&mut self, ctx: &egui::Context) {
        // Окно закрывается: спрашивать уже некого, неудавшееся пропускаем.
        if self.quitting.is_some() {
            for j in &self.jobs {
                let mut p = j.progress.lock().unwrap();
                if p.ask.is_some() && p.answer.is_none() {
                    p.answer = Some(false);
                }
            }
        }
        if self.dialog.is_none() && self.confirm_delete.is_none() && self.picker.is_none() && self.quitting.is_none() {
            let ask = self.jobs.iter().find_map(|j| {
                let p = j.progress.lock().unwrap();
                p.ask.clone().filter(|_| p.answer.is_none()).map(|a| (j.id, a))
            });
            if let Some((job, ask)) = ask {
                // Человек мог уйти в другое окно: значок на панели задач мигнёт.
                ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
                self.open_dialog(DialogKind::Trouble { job, ask });
                return;
            }
        }
        if self.dialog.is_none()
            && self.confirm_delete.is_none()
            && self.picker.is_none()
            && self.quitting.is_none()
            && let Some(k) = self.later.pop_front()
        {
            self.open_dialog(k);
        }
    }

    fn start_transfer(&mut self, sources: Vec<PathBuf>, dest: PathBuf, kind: TransferKind, from_cut: bool, policy: ops::Policy) {
        if sources.is_empty() {
            return;
        }
        let verb = if kind == TransferKind::Copy { "Копирование" } else { "Перемещение" };
        let what = describe(&sources);
        let dest_name = dest.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| dest.display().to_string());
        let jk = if kind == TransferKind::Copy { JobKind::Copy } else { JobKind::Move };
        let (id, p, c) = self.new_job(jk, format!("{verb} {what} в «{dest_name}»"), dest.clone(), from_cut);
        if let Some(j) = self.jobs.last_mut() {
            j.policy = policy;
        }
        self.run_transfer(id, move || ops::transfer_report(&sources, &dest, kind, policy, &p, &c));
    }

    /// Продолжает копирование, которое оборвалось в прошлый раз.
    fn resume_transfer(&mut self, lost: crate::resume::Lost) {
        let h = &lost.head;
        let (jk, verb) = if h.kind == TransferKind::Copy {
            (JobKind::Copy, "копирования")
        } else {
            (JobKind::Move, "перемещения")
        };
        let name = h.dest.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| h.dest.display().to_string());
        let (id, p, c) = self.new_job(jk, format!("Продолжение {verb} в «{name}»"), h.dest.clone(), false);
        self.run_transfer(id, move || ops::resume(lost, &p, &c));
    }

    fn run_transfer(&mut self, id: u64, f: impl FnOnce() -> Result<ops::Report, String> + Send + 'static) {
        if let Some(j) = self.jobs.last() {
            j.progress.lock().unwrap().interactive = true;
        }
        let (tx, wake) = (self.tx.clone(), self.wake.clone());
        std::thread::Builder::new()
            .name("strizh-transfer".into())
            .spawn(move || {
                let result = f();
                let _ = tx.send(Msg::TransferDone { job: id, result });
                wake();
            })
            .expect("thread");
    }

    /// Распаковывает файлы из архива в фоне, а затем открывает их или кладёт в буфер обмена.
    fn unpack_then(&mut self, paths: Vec<PathBuf>, after: After) {
        let (id, _, _) = self.new_job(JobKind::Extract, format!("Распаковка {}", describe(&paths)), PathBuf::new(), false);
        let (tx, wake) = (self.tx.clone(), self.wake.clone());
        std::thread::spawn(move || {
            let result = archive::materialize(&paths);
            let _ = tx.send(Msg::Unpacked { job: id, asked: paths, after, result });
            wake();
        });
    }

    /// Архив под паролем — спрашивает его и потом повторяет действие; иначе показывает ошибку.
    pub fn archive_error(&mut self, archive: &Path, e: String, retry: Action) {
        if unpack::asks_password(&e) {
            let wrong = e == unpack::WRONG_PASSWORD;
            self.open_later(DialogKind::Password {
                archive: archive.to_path_buf(),
                text: String::new(),
                wrong,
                show: false,
                retry: Box::new(retry),
            });
        } else {
            self.toast(e, true);
        }
    }

    /// Сжатие или распаковка. Если имена заняты, сначала спрашивает, что делать.
    fn ask_archive(&mut self, task: archive::Task) {
        let (tx, wake, busy) = (self.tx.clone(), self.wake.clone(), self.busy());
        std::thread::spawn(move || {
            let names = task.taken();
            let _ = tx.send(Msg::Taken { task, names });
            drop(busy);
            wake();
        });
    }

    fn start_archive(&mut self, task: archive::Task, policy: ops::Policy) {
        let (kind, label, dest) = match &task {
            archive::Task::Zip { sources, dest, .. } => (JobKind::Zip, format!("Сжатие {}", describe(sources)), dest.clone()),
            archive::Task::Extract { archive, dest, .. } => {
                let name = archive.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                (JobKind::Extract, format!("Извлечение «{name}»"), dest.clone())
            }
        };
        let (id, p, c) = self.new_job(kind, label, dest, false);
        let (tx, wake) = (self.tx.clone(), self.wake.clone());
        std::thread::spawn(move || {
            let result = task.run(policy, &p, &c);
            // Исходное убираем, только если в результат попало всё до последнего файла.
            let whole = p.lock().unwrap().notes.is_empty()
                && !c.load(Ordering::Relaxed)
                && result.as_ref().is_ok_and(|m| m.failed.is_empty() && !m.created.is_empty());
            let trashed = whole
                && policy != ops::Policy::Skip
                && match &task {
                    archive::Task::Zip { sources, trash: true, .. } => to_bin(sources, &p),
                    archive::Task::Extract { archive, trash: true, .. } => to_bin(std::slice::from_ref(archive), &p),
                    _ => false,
                };
            let _ = tx.send(Msg::ArchiveDone { job: id, result, trashed, task, policy });
            wake();
        });
    }

    fn busy(&self) -> Busy {
        self.busy.fetch_add(1, Ordering::SeqCst);
        Busy(self.busy.clone())
    }

    fn delete(&mut self, paths: Vec<PathBuf>, forever: bool) {
        let (tx, wake, busy) = (self.tx.clone(), self.wake.clone(), self.busy());
        std::thread::spawn(move || {
            let from = SystemTime::now();
            let result = if forever { ops::delete_permanently(&paths) } else { ops::move_to_trash(&paths) };
            // Слишком большое Windows после вопроса стирает мимо корзины. Узнаём, что туда попало на самом деле.
            let lost = if forever { Vec::new() } else { platform::not_in_bin(&paths, from) };
            let _ = tx.send(Msg::Deleted { reviewed: false, paths, forever, lost, result, at: SystemTime::now() });
            drop(busy);
            wake();
        });
    }

    /// Это файлы, лежащие в открытой корзине? Другие пути (из истории, карты места, полки) — нет.
    fn in_bin(&self, paths: &[PathBuf]) -> bool {
        let t = self.tab();
        if !t.is_bin() || paths.is_empty() {
            return false;
        }
        let own: HashSet<&PathBuf> = t.entries.iter().map(|e| &e.path).collect();
        paths.iter().all(|p| own.contains(p))
    }

    /// Отмена (или повтор отменённого) в фоне.
    fn run_undo(&mut self, id: u64, op: UndoOp, redo: bool) {
        let (tx, wake, busy) = (self.tx.clone(), self.wake.clone(), self.busy());
        std::thread::spawn(move || {
            let back = history::inverse(&op);
            let (result, left) = history::undo(op);
            // Повторить можно только то, что отменилось целиком.
            let back = left.is_none().then(|| back.guard());
            let _ = tx.send(Msg::Undone { id, result, left, back, redo });
            drop(busy);
            wake();
        });
    }

    /// Предлагает повторить операцию от имени администратора.
    fn ask_admin(&mut self, task: crate::elevate::Task) {
        use crate::elevate::Task;
        let what = |v: &[PathBuf]| {
            if v.len() == 1 { describe(v) } else { plural(v.len(), "элемент", "элемента", "элементов") }
        };
        let what = match &task {
            Task::Transfer { sources, dest, move_it, .. } => {
                format!("{} {} в «{}»", if *move_it { "перенести" } else { "скопировать" }, what(sources), self.folder_title(dest))
            }
            Task::Delete { paths, .. } => format!("удалить {}", what(paths)),
            Task::Rename { path, .. } => format!("переименовать {}", describe(std::slice::from_ref(path))),
            Task::NewFolder(dir) => format!("создать папку в «{}»", self.folder_title(dir)),
        };
        self.open_later(DialogKind::Admin {
            task, text: format!("Чтобы {what}, нужны права администратора.")
        });
    }

    fn run_admin(&mut self, task: crate::elevate::Task) {
        use crate::elevate::Task;
        let (kind, dest) = match &task {
            Task::Transfer { dest, move_it, .. } => (if *move_it { JobKind::Move } else { JobKind::Copy }, dest.clone()),
            _ => (JobKind::Copy, PathBuf::new()),
        };
        let (id, p, _) = self.new_job(kind, "С правами администратора".into(), dest, false);
        p.lock().unwrap().current = "Жду ответа на запрос Windows и конца операции".into();
        let (tx, wake) = (self.tx.clone(), self.wake.clone());
        std::thread::spawn(move || {
            let result = crate::elevate::run(&task);
            let _ = tx.send(Msg::Elevated { job: id, task, result });
            wake();
        });
    }

    fn elevated(&mut self, j: Job, task: crate::elevate::Task, a: crate::elevate::Answer) {
        use crate::elevate::Task;
        match task {
            Task::Transfer { .. } => {
                let at = SystemTime::now();
                let r = ops::Report {
                    resumed: false,
                    done: a.done,
                    failed: a.failed,
                    replaced: a.replaced,
                    at,
                    cancelled: false,
                    denied: Vec::new(),
                };
                self.transferred(j, r);
            }
            Task::Delete { paths, forever } => {
                let result = if a.failed.is_empty() { Ok(()) } else { Err(ops::brief(&a.failed)) };
                let _ = self.tx.send(Msg::Deleted { reviewed: false, paths, forever, lost: Vec::new(), at: SystemTime::now(), result });
            }
            Task::Rename { path, name } => {
                if let Some((from, to)) = a.done.into_iter().next() {
                    let old = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    self.settings.history.push(
                        ActKind::Rename,
                        format!("«{old}» → «{name}»"),
                        Some(UndoOp::Rename { from: from.clone(), to: to.clone() }),
                    );
                    self.moved(&[(from, to.clone())]);
                    self.tab_mut().pending_select = vec![to];
                }
                self.report("Не переименовано", a.failed);
            }
            Task::NewFolder(_) => {
                if let Some((_, p)) = a.done.into_iter().next() {
                    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    self.settings.history.push(ActKind::Create, format!("Создана папка «{name}»"), Some(UndoOp::Created(vec![p.clone()])));
                    self.tab_mut().pending_select = vec![p];
                }
                self.report("Папка не создана", a.failed);
            }
        }
    }

    /// Открывает окно инструмента; ответ — его номер и признак отмены для фонового потока.
    fn open_tool(&mut self, root: PathBuf, kind: ToolKind) -> (u64, Arc<AtomicBool>) {
        if let Some(t) = self.tool.take() {
            t.cancel.store(true, Ordering::Relaxed);
        }
        self.tool_serial += 1;
        let cancel = Arc::new(AtomicBool::new(false));
        self.tool = Some(Tool {
            center: false,
            cleanup: None,
            serial: self.tool_serial,
            root,
            opened: Instant::now(),
            cancel: cancel.clone(),
            kind,
        });
        (self.tool_serial, cancel)
    }

    /// Вторая панель: открыть или убрать. Вкладку, которую для неё завели и так и не тронули,
    /// убираем вместе с панелью; остальные остаются, и следующее включение вернёт ту же пару.
    fn toggle_split(&mut self) {
        let cur = self.tab().id;
        let find = |tabs: &[Tab], id: u64| tabs.iter().position(|t| t.id == id);
        if let Some(ids) = self.split.take() {
            self.last_split = Some(ids);
            let Some((id, path)) = self.spare.take() else { return };
            // В панель могли переключить другую вкладку, тогда лишняя просто закрывается.
            let main = if ids[0] == id { ids[1] } else { ids[0] };
            let (Some(i), Some(m)) = (find(&self.tabs, id), find(&self.tabs, main)) else { return };
            let t = &self.tabs[i];
            let idle = t.path == path && t.back.is_empty() && t.fwd.is_empty() && t.search.is_none();
            // Работали именно в ней, а в соседней другая папка — значит, она нужна.
            if !idle || (cur == id && (m == i || self.tabs[m].path != path)) {
                return;
            }
            self.tabs.remove(i);
            self.active = find(&self.tabs, if cur == id { main } else { cur }).unwrap_or(0);
            return;
        }
        // Прежняя пара цела — возвращаем её. Иначе берём вкладку с той же папкой: копии не нужны.
        let old = self.last_split.filter(|p| p.contains(&cur) && p.iter().all(|id| find(&self.tabs, *id).is_some()));
        let twin = || {
            let same = |t: &&Tab| t.id != cur && t.path == self.tab().path && t.search.is_none();
            let (left, right) = self.tabs.split_at(self.active);
            right.iter().find(same).map(|t| [cur, t.id]).or_else(|| left.iter().rev().find(same).map(|t| [t.id, cur]))
        };
        if let Some(pair) = old.or_else(twin) {
            self.split = Some(pair);
            for id in pair {
                // Пока панели не было, папка могла измениться.
                if let Some(i) = find(&self.tabs, id).filter(|i| *i != self.active && self.tabs[*i].search.is_none()) {
                    self.load(i, true);
                }
            }
            return;
        }
        let (path, at) = (self.tab().path.clone(), self.active);
        self.open_tab(path.clone());
        // Новая вкладка встаёт рядом, а работа продолжается в прежней.
        let t = self.tabs.pop().expect("вкладка только что добавлена");
        self.spare = Some((t.id, path));
        self.split = Some([cur, t.id]);
        self.tabs.insert(at + 1, t);
        self.active = at;
    }

    /// Номера вкладок левой и правой панели; заодно чинит разделение, если вкладки закрыли или сменили.
    pub fn panes(&mut self) -> Option<[usize; 2]> {
        let mut ids = self.split?;
        let cur = self.tab().id;
        let at = |tabs: &[Tab], id: u64| tabs.iter().position(|t| t.id == id);
        if !ids.contains(&cur) {
            // Щёлкнули по третьей вкладке — она встаёт на место той панели, где работали.
            let side =
                if at(&self.tabs, ids[0]).is_none() { 0 } else { usize::from(at(&self.tabs, ids[1]).is_none() || self.pane_side == 1) };
            ids[side] = cur;
        }
        match (at(&self.tabs, ids[0]), at(&self.tabs, ids[1])) {
            (Some(a), Some(b)) if a != b => {
                self.pane_side = usize::from(ids[1] == cur);
                self.split = Some(ids);
                Some([a, b])
            }
            _ => {
                self.split = None;
                None
            }
        }
    }

    /// Папка, открытая в соседней панели.
    pub fn other_pane(&self) -> Option<&Path> {
        let ids = self.split?;
        let cur = self.tab().id;
        let t = self.tabs.iter().find(|t| ids.contains(&t.id) && t.id != cur)?;
        t.is_folder().then_some(t.path.as_path())
    }

    fn read_clipboard(&self) -> FileClipboard {
        // Свой буфер — только если система наши файлы не приняла и с тех пор ничего не копировали.
        if cfg!(not(windows)) || self.clip_own == Some(platform::clipboard_seq()) {
            return self.clipboard.clone();
        }
        platform::read_file_clipboard().unwrap_or_default()
    }

    fn write_clipboard(&mut self, paths: Vec<PathBuf>, cut: bool) {
        let r = platform::write_file_clipboard(&paths, cut);
        self.clip_own = r.is_err().then(platform::clipboard_seq);
        let n = plural(paths.len(), "элемент", "элемента", "элементов");
        match r {
            Ok(()) if cut => self.toast(format!("Вырезано: {n}"), false),
            Ok(()) => self.toast(format!("Скопировано в буфер: {n}"), false),
            Err(_) => self.toast("Буфер обмена занят другой программой: вставить можно только внутри Стрижа", true),
        }
        self.cut_set = if cut { paths.iter().cloned().collect() } else { HashSet::new() };
        self.clipboard = FileClipboard { paths, cut };
    }

    pub fn has_clipboard(&self) -> bool {
        !self.clipboard.paths.is_empty() || cfg!(windows)
    }

    pub fn apply(&mut self, action: Action, ctx: &egui::Context) {
        let (show_hidden, sort) = (self.settings.show_hidden, self.settings.sort);
        // Открытый ZIP — только для чтения: изменять его содержимое нельзя.
        let in_zip = |ps: &[PathBuf]| ps.iter().any(|p| archive::split_virtual(p).is_some_and(|(_, i)| !i.is_empty()));
        let blocked = match &action {
            Action::Cut(p) | Action::Compress(p) | Action::Duplicate(p) | Action::ZipDialog(p) | Action::BatchRename(p) => in_zip(p),
            Action::Delete { paths, .. } => in_zip(paths),
            Action::StartRename(p) => in_zip(std::slice::from_ref(p)),
            Action::TransferTo { target, .. } | Action::DropOn { target, .. } => archive::split_virtual(target).is_some(),
            Action::Paste(Some(dest)) => archive::split_virtual(dest).is_some(),
            _ => false,
        };
        // В корзине файлы лежат под служебными именами: с ними можно только вернуть или стереть.
        let from_bin = match &action {
            Action::Cut(p)
            | Action::Copy(p)
            | Action::Duplicate(p)
            | Action::ZipDialog(p)
            | Action::Compress(p)
            | Action::BatchRename(p)
            | Action::OpenAll(p)
            | Action::ToShelf(p) => self.in_bin(p),
            Action::StartRename(p) | Action::OpenEntry(p) | Action::OpenInNewTab(p) | Action::BeginDrag(p) => {
                self.in_bin(std::slice::from_ref(p))
            }
            _ => false,
        };
        if from_bin {
            if !matches!(action, Action::BeginDrag(_)) {
                self.toast("Сначала верните файл из корзины: правая кнопка → «Восстановить»", false);
            }
            return;
        }
        if blocked {
            self.drag = None;
            self.toast("Архив открыт только для чтения. Скопируйте файлы или нажмите «Извлечь всё»", true);
            return;
        }
        // Уходим от списка файлов посреди правки имени — сохраняем то, что набрано.
        if self.rename.is_some()
            && matches!(
                action,
                Action::Navigate(_)
                    | Action::NavigateUp
                    | Action::Back
                    | Action::Forward
                    | Action::Home
                    | Action::NewTab
                    | Action::OpenInNewTab(_)
                    | Action::OpenAll(_)
                    | Action::CloseTab(_)
                    | Action::ReopenTab
                    | Action::SwitchTab(_)
                    | Action::GoTyped(_)
                    | Action::FocusPane(_)
                    | Action::ToggleSplit
                    | Action::OpenBin
            )
            && let Some(r) = &self.rename
        {
            let id = crate::view::rename_id(r.serial);
            let text = ctx.data_mut(|d| d.get_temp::<String>(id)).unwrap_or_else(|| r.text.clone());
            self.apply(Action::CommitRenameWith { text, next: 0, keep: false }, ctx);
        }
        let fresh_center = matches!(&action, Action::FreshCenter(_));
        match action {
            Action::Navigate(p) => self.navigate(p, true),
            Action::NavigateUp => self.go_up(),
            Action::Back => self.go_back(),
            Action::Forward => self.go_forward(),
            Action::Home => self.navigate(PathBuf::new(), true),
            Action::Refresh => {
                let i = self.active;
                if let Some(s) = &self.tabs[i].search {
                    let q = s.query.clone();
                    self.tabs[i].filter = q;
                    self.apply(Action::StartSearch, ctx);
                } else {
                    self.refresh_drives(true);
                    self.load(i, true);
                }
            }
            Action::OpenEntry(p) => self.open_entry(&p),
            Action::OpenAll(v) => {
                if let [one] = v.as_slice() {
                    return self.apply(Action::OpenEntry(one.clone()), ctx);
                }
                if v.len() > 16 {
                    return self.toast("Открыть можно не больше 16 файлов и папок сразу", true);
                }
                let here = self.active;
                // Архив открывается как папка, значит, и ему нужна своя вкладка.
                let is_dir = |p: &Path| {
                    self.tab().entries.iter().find(|e| e.path == p).map_or_else(|| p.is_dir(), |e| e.is_dir)
                        || self.settings.archives_here && archive::is_archive(p) && !self.tab().in_archive
                };
                let (dirs, files): (Vec<_>, Vec<_>) = v.into_iter().partition(|p| is_dir(p));
                for f in files {
                    self.open_entry(&f);
                }
                for d in dirs {
                    self.active = here;
                    self.apply(Action::OpenInNewTab(d), ctx);
                }
            }
            Action::OpenInNewTab(p) => {
                let p = normalize(p);
                self.visited(&p);
                self.folder_view(&p);
                self.open_tab(p);
            }
            Action::OpenWith(p) => {
                if let Err(e) = platform::open_with(&p) {
                    self.toast(e, true);
                }
            }
            Action::NewTab => self.open_tab(PathBuf::new()),
            Action::CloseTab(i) => {
                if self.tabs.len() == 1 {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
                if i < self.tabs.len() {
                    let mut t = self.tabs.remove(i);
                    t.list_cancel.store(true, Ordering::Relaxed);
                    Self::cancel_search(&mut t);
                    self.closed_tabs.push((t.path, t.back, t.fwd));
                    if self.closed_tabs.len() > 20 {
                        self.closed_tabs.remove(0);
                    }
                }
                if self.active >= self.tabs.len() || self.active > i {
                    self.active = self.active.saturating_sub(1).min(self.tabs.len() - 1);
                }
                self.rename = None;
            }
            Action::SwitchTab(i) => {
                if i < self.tabs.len() && i != self.active {
                    self.active = i;
                    self.rename = None;
                    self.addr_edit = None;
                    let p = self.tabs[i].path.clone();
                    self.folder_view(&p);
                    self.load(i, true);
                    self.tree_reveal(&p);
                }
            }
            Action::Click { path, ctrl, shift } => {
                let t = self.tab_mut();
                if shift {
                    if let Some(vi) = t.index_of(&path) {
                        t.select_range(vi, ctrl);
                    }
                } else if ctrl {
                    t.toggle(path);
                } else {
                    t.select_only(path);
                    t.ensure_visible = false;
                }
            }
            Action::SecondaryClick(path) => {
                let t = self.tab_mut();
                if !t.selected.contains(&path) {
                    t.select_only(path);
                    t.ensure_visible = false;
                }
            }
            Action::SetSelection(v) => *self.tab_mut().selected = v.into_iter().collect(),
            Action::ClearSelection => self.tab_mut().selected.clear(),
            Action::SelectAll => self.tab_mut().select_all(),
            Action::CopySel => {
                let p = self.tab().selected_paths();
                self.apply(Action::Copy(p), ctx);
            }
            Action::CutSel => {
                let p = self.tab().selected_paths();
                self.apply(Action::Cut(p), ctx);
            }
            Action::DeleteSel { permanent } => {
                let paths = self.tab().selected_paths();
                self.apply(Action::Delete { paths, permanent }, ctx);
            }
            Action::CopyPathSel => {
                let p = self.tab().selected_paths();
                self.apply(Action::CopyPath(p), ctx);
            }
            Action::CompressSel => {
                let p = self.tab().selected_paths();
                self.apply(Action::ZipDialog(p), ctx);
            }
            Action::RenameSel => {
                if self.tab().selected.len() > 1 {
                    let p = self.tab().selected_paths();
                    self.apply(Action::BatchRename(p), ctx);
                    return;
                }
                let t = self.tab();
                let target = t.cursor.clone().filter(|c| t.selected.contains(c)).or_else(|| t.selected_paths().into_iter().next());
                if let Some(p) = target {
                    self.apply(Action::StartRename(p), ctx);
                }
            }
            Action::Copy(paths) | Action::Cut(paths) if paths.is_empty() => {}
            Action::Copy(paths) => {
                // Из архива — сначала распаковываем во временную папку.
                if in_zip(&paths) {
                    self.unpack_then(paths, After::Copy);
                    return;
                }
                self.write_clipboard(paths, false);
            }
            Action::Cut(paths) => self.write_clipboard(paths, true),
            Action::Paste(dest) => {
                let Some(dest) = dest.or_else(|| self.current_dir()) else {
                    // На главной вставлять файлы некуда, зато скопированный путь можно сразу открыть.
                    if let Some(p) = platform::clipboard_text().and_then(|t| typed_path(&t)) {
                        self.apply(Action::GoTyped(p), ctx);
                        return;
                    }
                    self.toast("Откройте папку, чтобы вставить сюда файлы", true);
                    return;
                };
                let clip = self.read_clipboard();
                if clip.paths.is_empty() {
                    // Файлов нет — может быть, скопирована картинка: сохраняем её файлом.
                    let (tx, wake, busy) = (self.tx.clone(), self.wake.clone(), self.busy());
                    std::thread::spawn(move || {
                        let r = platform::clipboard_image().map(|png| {
                            let name = chrono::Local::now().format("Картинка %Y-%m-%d %H-%M-%S.png").to_string();
                            let p = crate::fs_model::unique_path(&dest, &name);
                            std::fs::write(&p, png).map(|_| p).map_err(|e| format!("Картинка не сохранена: {}", ops::humanize_io(&e)))
                        });
                        let _ = tx.send(Msg::Pasted(r));
                        drop(busy);
                        wake();
                    });
                    return;
                }
                let kind = if clip.cut { TransferKind::Move } else { TransferKind::Copy };
                // Вставка туда же, откуда копировали: заменять нечем, поэтому рядом появляется копия.
                if !clip.cut && clip.paths.iter().all(|p| p.parent().is_some_and(|d| same_dir(d, &dest))) {
                    self.toast("Это та же папка, откуда копировали, — рядом будет копия с номером", false);
                }
                self.request_transfer(clip.paths, dest, kind, clip.cut);
            }
            Action::CopyPath(paths) => {
                let p = if paths.is_empty() { vec![self.tab().path.clone()] } else { paths };
                let text = p.iter().map(|x| format!("\"{}\"", x.display())).collect::<Vec<_>>().join("\r\n");
                ctx.copy_text(text);
                self.toast("Путь скопирован", false);
            }
            Action::Reviewed(plan) => {
                let (tx, wake, busy) = (self.tx.clone(), self.wake.clone(), self.busy());
                self.toast("Сверяю файлы перед отправкой в Корзину", false);
                std::thread::spawn(move || {
                    match plan.validate() {
                        Err(text) => {
                            let _ = tx.send(Msg::Note { text, is_error: true });
                        }
                        Ok(paths) => {
                            let from = SystemTime::now();
                            let result = ops::move_to_trash(&paths);
                            let lost = platform::not_in_bin(&paths, from);
                            let _ = tx.send(Msg::Deleted { paths, forever: false, lost, result, at: SystemTime::now(), reviewed: true });
                        }
                    }
                    drop(busy);
                    wake();
                });
            }
            Action::Delete { paths, permanent } => {
                if paths.is_empty() {
                    return;
                }
                if self.in_bin(&paths) {
                    self.confirm_delete = Some(Confirm { paths, no_bin: false, in_bin: Some(false) });
                    return;
                }
                if permanent {
                    self.confirm_delete = Some(Confirm { paths, no_bin: false, in_bin: None });
                    return;
                }
                self.rename = None;
                // На флешках и сетевых дисках корзины нет: там удаление — навсегда, поэтому спрашиваем.
                let (bin, no_bin): (Vec<_>, Vec<_>) = paths.into_iter().partition(|p| platform::has_bin(p));
                if !bin.is_empty() {
                    self.delete(bin, false);
                }
                if !no_bin.is_empty() {
                    self.confirm_delete = Some(Confirm { paths: no_bin, no_bin: true, in_bin: None });
                }
            }
            Action::ConfirmPermanentDelete => match self.confirm_delete.take() {
                Some(c) if c.in_bin.is_some() => {
                    let (tx, wake, busy) = (self.tx.clone(), self.wake.clone(), self.busy());
                    let all = c.in_bin == Some(true);
                    std::thread::spawn(move || {
                        let r = if all { platform::bin_empty() } else { platform::bin_erase(&c.paths) };
                        let text = if all { "Корзина очищена".to_string() } else { "Удалено навсегда".into() };
                        let _ = tx.send(Msg::Note { is_error: r.is_err(), text: r.err().unwrap_or(text) });
                        drop(busy);
                        wake();
                    });
                }
                Some(c) => self.delete(c.paths, true),
                None => {}
            },
            Action::NewWindow => {
                let p = self.tab().path.clone();
                let r = std::env::current_exe().and_then(|exe| {
                    let mut c = std::process::Command::new(exe);
                    c.arg(crate::NEW_WINDOW);
                    if self.tab().is_folder() {
                        c.arg(p);
                    }
                    c.spawn()
                });
                if let Err(e) = r {
                    self.toast(format!("Не удалось открыть окно: {}", ops::humanize_io(&e)), true);
                }
            }
            Action::Redo => {
                // Если после отмены сделали что-то новое, повторять старое уже нельзя.
                let top = self.settings.history.top();
                self.redo.retain(|r| r.1 == top);
                match self.redo.pop() {
                    Some((id, _, op)) => self.run_undo(id, op, true),
                    None => self.toast("Нечего повторять", false),
                }
            }
            Action::ToggleSplit => {
                self.toggle_split();
            }
            Action::FocusPane(i) => {
                if i < self.tabs.len() && i != self.active {
                    self.active = i;
                    self.rename = None;
                    self.addr_edit = None;
                    let p = self.tabs[i].path.clone();
                    self.folder_view(&p);
                    self.tree_reveal(&p);
                }
            }
            Action::PauseJob(id) => {
                if let Some(j) = self.jobs.iter().find(|j| j.id == id) {
                    let mut p = j.progress.lock().unwrap();
                    p.paused = !p.paused;
                }
            }
            Action::SetColumns(c) => self.settings.columns = c,
            Action::SetWant(w) => {
                let restart = self.tab().search.is_some() || (w.inside && !self.tab().want.inside && !self.tab().filter.trim().is_empty());
                let t = self.tab_mut();
                t.want = w;
                if restart {
                    if let Some(s) = &t.search {
                        t.filter = s.query.clone();
                    }
                    if t.filter.trim().is_empty() && !w.narrows() {
                        self.apply(Action::ClearSearch, ctx);
                    } else {
                        self.apply(Action::StartSearch, ctx);
                    }
                } else {
                    t.rebuild(show_hidden, sort);
                    t.scroll_req = Some(0.0);
                }
            }
            Action::Shortcut { paths, dir } => {
                let Some(dir) = dir.or_else(|| self.current_dir()) else { return };
                let (mut made, mut bad) = (Vec::new(), Vec::new());
                for p in &paths {
                    match platform::create_shortcut(p, &dir) {
                        Ok(l) => made.push(l),
                        Err(e) => bad.push(e),
                    }
                }
                if !made.is_empty() {
                    let text = format!("Создано: {}", plural(made.len(), "ярлык", "ярлыка", "ярлыков"));
                    let id = self.settings.history.push(ActKind::Create, text.clone(), Some(UndoOp::Created(made.clone())));
                    self.toast_undo(text, id);
                    if same_dir(&self.tab().path, &dir) {
                        self.tab_mut().pending_select = made;
                    }
                }
                self.report("Не все ярлыки созданы", bad);
                self.refresh_all();
            }
            Action::Eject(root) => {
                if self.jobs.iter().any(|j| j.dest.starts_with(&root)) {
                    self.toast("На этот диск ещё идёт запись. Дождитесь конца", true);
                    return;
                }
                // Сами уходим с диска, чтобы не держать его.
                for i in 0..self.tabs.len() {
                    if self.tabs[i].path.starts_with(&root) {
                        let was = std::mem::replace(&mut self.active, i);
                        self.navigate(PathBuf::new(), true);
                        self.active = was;
                    }
                }
                self.toast("Извлекаю…", false);
                let (tx, wake, busy) = (self.tx.clone(), self.wake.clone(), self.busy());
                std::thread::spawn(move || {
                    let r = platform::eject(&root);
                    let text = format!("{} можно отсоединить", root.display().to_string().trim_end_matches('\\'));
                    let _ = tx.send(Msg::Note { is_error: r.is_err(), text: r.err().unwrap_or(text) });
                    drop(busy);
                    wake();
                });
            }
            Action::OpenBin => self.navigate(PathBuf::from(search::BIN), true),
            Action::Restore(files) => {
                let (tx, wake, busy) = (self.tx.clone(), self.wake.clone(), self.busy());
                std::thread::spawn(move || {
                    let mut v = platform::bin_items();
                    v.retain(|i| files.is_empty() || files.contains(&i.file));
                    let (done, bad) = platform::bin_restore(&v);
                    let _ = tx.send(Msg::Restored { done, bad });
                    drop(busy);
                    wake();
                });
            }
            Action::EmptyBin => {
                if self.tab().is_bin() && self.tab().entries.is_empty() {
                    self.toast("Корзина уже пуста", false);
                } else {
                    self.confirm_delete = Some(Confirm { paths: Vec::new(), no_bin: false, in_bin: Some(true) });
                }
            }
            Action::ResumeMap => {
                if let Some(t) = self.parked_maps.last() {
                    self.apply(Action::SpaceMap(t.root.clone()), ctx);
                } else {
                    self.toast("Нет скрытых карт. Откройте «Что занимает место»", false);
                }
            }
            Action::Center(root) => {
                if platform::is_remote(&root) {
                    self.toast("Выберите локальный диск", true);
                    return;
                }
                if !self.parked_maps.iter().any(|t|t.root==root) {
                    let prior=crate::cleanup::history::load(&root);
                    if !prior.is_empty() {
                        if self.parked_maps.len()>=3 {self.toast("Завершите один из скрытых разборов",true);return;}
                        let pr=Arc::new(crate::space::Progress::default());
                        *pr.previous.lock().unwrap()=prior.into_iter().next();
                        self.open_tool(root, ToolKind::Map{pr,node:None,trail:Vec::new()});
                        if let Some(t)=&mut self.tool{t.center=true;}
                        return;
                    }
                }
                self.apply(Action::FreshCenter(root),ctx);
            }
            Action::FreshCenter(root) | Action::SpaceMap(root) => {
                if let Some(i) = self.parked_maps.iter().position(|t| t.root == root) {
                    let mut t = self.parked_maps.remove(i);
                    t.center |= fresh_center;
                    t.opened = Instant::now();
                    self.tool = Some(t);
                    return;
                }
                // Reuse a completed ancestor scan without cloning the tree.
                if !fresh_center && let Some((i, parts)) = self
                    .parked_maps
                    .iter()
                    .enumerate()
                    .filter_map(|(i, t)| {
                        let ToolKind::Map { node: Some(node), .. } = &t.kind else { return None };
                        let parts =
                            root.strip_prefix(&t.root).ok()?.iter().map(|s| s.to_str().map(String::from)).collect::<Option<Vec<_>>>()?;
                        node.at(&parts).filter(|n| n.is_dir).map(|_| (i, parts))
                    })
                    .min_by_key(|(_, p)| p.len())
                {
                    let mut t = self.parked_maps.remove(i);
                    if let ToolKind::Map { trail, .. } = &mut t.kind {
                        *trail = parts;
                        t.center = false;
                    }
                    if let Some(r) = &mut t.cleanup {
                        r.visible = r.dir == root;
                    }
                    t.opened = Instant::now();
                    self.tool = Some(t);
                    self.toast("Открыто из сохранённой карты. Для пересчёта завершите разбор и откройте карту снова", false);
                    return;
                }
                if self.parked_maps.len() >= 3 {
                    self.toast("Скрыты три карты. Через Ctrl+K продолжите последний разбор и завершите его", true);
                    return;
                }
                let pr = Arc::new(crate::space::Progress::default());
                let t = self.open_tool(root.clone(), ToolKind::Map { pr: pr.clone(), node: None, trail: Vec::new() });
                if let Some(t) = &mut self.tool { t.center = fresh_center; }
                let (tx, wake) = (self.tx.clone(), self.wake.clone());
                std::thread::spawn(move || {
                    let node = crate::space::scan(&root, &pr, &t.1);
                    if let Some(tree) = &node
                        && !t.1.load(Ordering::Relaxed)
                    {
                        let center = crate::cleanup::center::Center::build(&root, tree, &pr);
                        *pr.center.lock().unwrap() = Some(center);
                    }
                    let _ = tx.send(Msg::Mapped { serial: t.0, node });
                    wake();
                });
            }
            Action::FindDuplicates { root, min } => {
                if platform::system_dirs().iter().any(|d| root.starts_with(d)) {
                    self.toast("Здесь лежат файлы Windows и программ: одинаковые среди них нужны, удалять их нельзя", true);
                    return;
                }
                let pr = Arc::new(crate::dupes::Progress::default());
                let kind = ToolKind::Dupes { pr: pr.clone(), groups: None, marked: HashSet::new(), min };
                let t = self.open_tool(root.clone(), kind);
                let (tx, wake) = (self.tx.clone(), self.wake.clone());
                std::thread::spawn(move || {
                    let groups = crate::dupes::find(&root, min, show_hidden, &platform::system_dirs(), &pr, &t.1);
                    let _ = tx.send(Msg::Duplicates { serial: t.0, groups });
                    wake();
                });
            }
            Action::HideTool => {
                if let Some(mut t) = self.tool.take() {
                    if matches!(t.kind, ToolKind::Map { .. }) {
                        if let Some(review) = &mut t.cleanup {
                            review.pause();
                        }
                        if let ToolKind::Map { pr, .. } = &t.kind
                            && let Some(center) = pr.center.lock().unwrap().as_mut()
                        {
                            center.pause();
                        }
                        self.parked_maps.push(t);
                        self.toast("Карта скрыта до выхода из Стрижа. Ctrl+K → Продолжить последний разбор", false);
                    } else {
                        t.cancel.store(true, Ordering::Relaxed);
                    }
                }
            }
            Action::CloseTool => {
                if let Some(t) = self.tool.take() {
                    t.cancel.store(true, Ordering::Relaxed);
                }
            }
            Action::ToShelf(paths) => {
                if in_zip(&paths) {
                    self.toast("Файлы из архива сначала распакуйте", true);
                    return;
                }
                let before = self.settings.shelf.len();
                let (none, from_drag) = (paths.is_empty(), std::mem::take(&mut self.shelf_drop));
                for p in paths {
                    if !self.settings.shelf.contains(&p) {
                        self.settings.shelf.push(p);
                    }
                }
                self.shelf_open = true;
                if self.settings.shelf.len() == before && !from_drag {
                    self.toast(
                        if none {
                            "Выделите файлы, которые нужно отложить"
                        } else {
                            "Уже на полке"
                        },
                        false,
                    );
                }
            }
            Action::OffShelf(paths) => self.settings.shelf.retain(|p| !paths.contains(p)),
            Action::ShelfHere(mode) => {
                let Some(target) = self.current_dir() else {
                    self.toast("Откройте папку, куда всё положить", true);
                    return;
                };
                let paths: Vec<PathBuf> =
                    // Сетевой файл без связи не «пропал»: с полки его не убираем, а о неудаче скажет сам перенос.
                    self.settings.shelf.iter().filter(|p| platform::is_remote(p) || std::fs::symlink_metadata(p).is_ok()).cloned().collect();
                let lost = self.settings.shelf.len() - paths.len();
                if lost > 0 {
                    let n = plural(lost, "файла", "файлов", "файлов");
                    self.toast(format!("{n} с полки уже нет на прежнем месте"), true);
                    self.settings.shelf.retain(|p| paths.contains(p));
                }
                if !paths.is_empty() {
                    let kind = if mode == DropMode::Move { TransferKind::Move } else { TransferKind::Copy };
                    self.request_transfer(paths, target, kind, false);
                }
            }
            Action::DragPaths(paths) => self.drag = Some(Drag { paths, start: Instant::now() }),
            Action::Quit { wait } => {
                self.dialog = None;
                self.jobs.iter().for_each(|j| j.progress.lock().unwrap().paused = false);
                if !wait {
                    self.jobs.iter().for_each(|j| j.cancel.store(true, Ordering::Relaxed));
                }
                self.quitting = Some((!wait).then(Instant::now));
            }
            Action::CancelConfirm => self.confirm_delete = None,
            Action::StartRename(p) => {
                let id = self.tab().id;
                self.tab_mut().select_only(p.clone());
                self.begin_rename(id, p);
            }
            Action::RenameFocused => {
                if let Some(r) = &mut self.rename {
                    r.focus = false;
                }
            }
            Action::CommitRenameWith { text, next, keep } => {
                let Some(r) = self.rename.take() else { return };
                let old_name = r.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                // Точку и пробел в конце Windows всё равно отбрасывает.
                let new_name = text.trim().trim_end_matches(['.', ' ']).to_string();
                let same = new_name == old_name || new_name.is_empty();
                let mut done = r.path.clone();
                if !same {
                    match ops::rename(&r.path, &new_name) {
                        Ok(p) => done = p,
                        Err(e) if ops::is_denied(&e) => {
                            self.ask_admin(crate::elevate::Task::Rename { path: r.path, name: new_name });
                            return;
                        }
                        Err(e) if keep => {
                            self.next_job += 1;
                            self.rename = Some(Rename { text, error: Some(e), focus: true, serial: self.next_job, ..r });
                            return;
                        }
                        Err(e) => {
                            self.toast(format!("Имя не изменено. {e}"), true);
                            return;
                        }
                    }
                }
                // Следующего соседа находим до пересортировки: имя уже другое.
                let after = (next != 0)
                    .then(|| {
                        let t = self.tab();
                        let i = t.index_of(&r.path)? as i32 + next;
                        t.entry_at(usize::try_from(i).ok()?).map(|e| e.path.clone())
                    })
                    .flatten();
                if !same {
                    self.thumbs.get_mut().forget(&r.path);
                    // Полка, метки, закреплённые папки и другие вкладки — под новым именем.
                    self.moved(&[(r.path.clone(), done.clone())]);
                    let text = format!("«{old_name}» → «{new_name}»");
                    let undo = UndoOp::Rename { from: r.path.clone(), to: done.clone() };
                    let id = self.settings.history.push(ActKind::Rename, text, Some(undo));
                    let ext = |p: &Path| p.extension().map(|e| e.to_string_lossy().to_lowercase());
                    if !done.is_dir() && ext(&r.path).is_some() && ext(&r.path) != ext(&done) {
                        self.toast_undo("Расширение изменено: файл может перестать открываться".into(), id);
                    }
                    if let Some(t) = self.tab_by_id(r.tab) {
                        t.pending_select = vec![after.clone().unwrap_or_else(|| done.clone())];
                        if let Some(e) = t.entries.iter_mut().find(|e| e.path == r.path)
                            && let Ok(ne) = Entry::from_path(&done)
                        {
                            *e = ne;
                        }
                        t.select_only(done);
                        t.rebuild(show_hidden, sort);
                    }
                    self.refresh_all();
                }
                if let Some(p) = after {
                    self.apply(Action::StartRename(p), ctx);
                }
            }
            Action::CancelRename => self.rename = None,
            Action::OpenTemplates => {
                let dir = create::templates_dir();
                match std::fs::create_dir_all(&dir) {
                    Ok(()) => {
                        self.apply(Action::OpenInNewTab(dir), ctx);
                        self.toast("Файлы из этой папки появятся в «Создать → Мои шаблоны»", false);
                    }
                    Err(e) => self.toast(ops::humanize_io(&e), true),
                }
            }
            Action::NewFolder | Action::NewFile(_) => {
                let Some(dir) = self.current_dir() else { return };
                let folder = matches!(action, Action::NewFolder);
                let res = match &action {
                    Action::NewFile(f) => create::create(&dir, f),
                    _ => ops::create_folder(&dir),
                };
                match res {
                    Ok(p) => {
                        let name = p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                        let text = if folder {
                            format!("Создана папка «{name}»")
                        } else {
                            format!("Создан файл «{name}»")
                        };
                        self.settings.history.push(ActKind::Create, text, Some(UndoOp::Created(vec![p.clone()])));
                        // Со включённым отбором по типу или поиском новый файл не был бы виден.
                        if self.tab().cat != Cat::All || !self.tab().filter.is_empty() || self.tab().want.narrows() {
                            let t = self.tab_mut();
                            t.cat = Cat::All;
                            t.filter.clear();
                            t.want = Default::default();
                        }
                        let t = self.tab_mut();
                        t.pending_select = vec![p];
                        t.rename_after_load = true;
                        let i = self.active;
                        self.load(i, true);
                    }
                    Err(e) if folder && ops::is_denied(&e) => self.ask_admin(crate::elevate::Task::NewFolder(dir)),
                    Err(e) => self.toast(e, true),
                }
            }
            Action::Compress(paths) => {
                if let Some(dest) = paths.first().and_then(|p| p.parent()).map(Path::to_path_buf) {
                    self.apply(Action::CompressTo { paths, dest }, ctx);
                }
            }
            Action::CompressTo { paths, dest } => {
                if !paths.is_empty() {
                    let name = archive::default_archive_name(&paths);
                    let level = self.settings.zip_level;
                    self.ask_archive(archive::Task::Zip { sources: paths, dest, name: Some(name), level, trash: false });
                }
            }
            Action::ZipDialog(sources) => {
                let Some(first) = sources.first() else {
                    self.toast("Выберите, что сжать", true);
                    return;
                };
                let name = archive::default_archive_name(&sources).trim_end_matches(".zip").to_string();
                let dest = first.parent().map(Path::to_path_buf).unwrap_or_default();
                let level = self.settings.zip_level;
                self.open_dialog(DialogKind::Zip { sources, name, dest, level, separate: false, trash: false });
            }
            Action::ExtractTo { archive: zip, dest, subfolder } => {
                if archive::is_archive(&zip) {
                    self.ask_archive(archive::Task::Extract { archive: zip, dest, subfolder, trash: false });
                } else {
                    self.toast("Такой архив Стриж не распаковывает", true);
                }
            }
            Action::RunArchive(task, policy) => self.start_archive(task, policy),
            Action::ExtractDialog(zip) => {
                let dest = zip.parent().map(Path::to_path_buf).unwrap_or_default();
                self.open_dialog(DialogKind::Extract { archive: zip, dest, subfolder: true, trash: false });
            }
            Action::BatchRename(paths) => {
                let paths: HashSet<PathBuf> = paths.into_iter().collect();
                let items: Vec<batch::Item> = self
                    .tab()
                    .selected_entries()
                    .into_iter()
                    .filter(|e| paths.contains(&e.path))
                    .map(|e| batch::Item {
                        path: e.path.clone(),
                        is_dir: e.is_dir,
                        date: e
                            .modified
                            .map(|m| chrono::DateTime::<chrono::Local>::from(m).format("%Y-%m-%d").to_string())
                            .unwrap_or_default(),
                    })
                    .collect();
                if items.len() > 1 {
                    let digits = items.len().to_string().len().max(2);
                    let opts = batch::Opts { digits, ..Default::default() };
                    let planned = batch::plan(&items, &opts);
                    self.open_dialog(DialogKind::Batch { items, opts, planned });
                }
            }
            Action::ResolveConflict(policy) => {
                if let Some(Dialog { kind: DialogKind::Conflict { sources, dest, kind, from_cut, .. }, .. }) = self.dialog.take() {
                    self.start_transfer(sources, dest, kind, from_cut, policy);
                }
            }
            Action::ResolveTaken(policy) => {
                if let Some(Dialog { kind: DialogKind::Taken { task, .. }, .. }) = self.dialog.take() {
                    self.start_archive(task, policy);
                }
            }
            Action::RenameTaken => {
                if let Some(Dialog { kind: DialogKind::Taken { task, .. }, .. }) = self.dialog.take()
                    && let archive::Task::Zip { sources, dest, name: Some(name), level, trash } = task
                {
                    let name = archive::bare_name(&name).to_string();
                    self.open_dialog(DialogKind::Zip { sources, name, dest, level, separate: false, trash });
                }
            }
            Action::WelcomeStep(n) => {
                if let Some(Dialog { kind: DialogKind::Welcome(step), .. }) = &mut self.dialog {
                    *step = n;
                }
            }
            Action::DialogClose => self.dialog = None,
            Action::DialogOk => {
                let Some(d) = self.dialog.take() else { return };
                match d.kind {
                    DialogKind::Zip { sources, name, dest, level, separate, trash } => {
                        self.settings.zip_level = level;
                        let name = (!separate).then(|| format!("{}.zip", archive::bare_name(&name)));
                        self.ask_archive(archive::Task::Zip { sources, dest, name, level, trash });
                    }
                    DialogKind::Extract { archive, dest, subfolder, trash } => {
                        self.ask_archive(archive::Task::Extract { archive, dest, subfolder, trash })
                    }
                    DialogKind::Batch { items, planned, .. } => {
                        let pairs: Vec<_> =
                            items.iter().zip(&planned).map(|(i, p)| (i.path.clone(), i.path.with_file_name(&p.new))).collect();
                        match batch::apply(&pairs) {
                            Ok(done) => {
                                let text = format!("Переименовано: {}", plural(done.len(), "файл", "файла", "файлов"));
                                let t = self.tab_mut();
                                t.pending_select = pairs.into_iter().map(|p| p.1).collect();
                                self.moved(&done);
                                let id = self.settings.history.push(ActKind::Rename, text.clone(), Some(UndoOp::Renamed(done)));
                                self.toast_undo(text, id);
                            }
                            Err(e) => self.toast(e, true),
                        }
                        self.refresh_all();
                    }
                    DialogKind::Password { archive, text, retry, .. } => {
                        unpack::set_password(&archive, text);
                        self.apply(*retry, ctx);
                    }
                    DialogKind::Conflict { .. }
                    | DialogKind::Taken { .. }
                    | DialogKind::Props { .. }
                    | DialogKind::Report { .. }
                    | DialogKind::Crash { .. }
                    | DialogKind::Welcome(_)
                    | DialogKind::Trouble { .. }
                    | DialogKind::Resume(_)
                    | DialogKind::Closing => {}
                    DialogKind::Admin { task, .. } => self.run_admin(task),
                }
            }
            Action::PickFolder(purpose) => {
                let start = match (&purpose, &self.dialog) {
                    (PickFor::Dialog, Some(Dialog { kind: DialogKind::Zip { dest, .. } | DialogKind::Extract { dest, .. }, .. })) => {
                        dest.clone()
                    }
                    (PickFor::Picture, _) => dirs::picture_dir().unwrap_or_default(),
                    (PickFor::Style, _) => dirs::download_dir().unwrap_or_default(),
                    _ => self.tab().path.clone(),
                };
                let mut p = Picker::new(purpose);
                self.picker_go(&mut p, start);
                self.picker = Some(p);
            }
            Action::Picked(purpose, dir) => match purpose {
                PickFor::Dialog => {
                    if let Some(Dialog { kind: DialogKind::Zip { dest, .. } | DialogKind::Extract { dest, .. }, .. }) = &mut self.dialog {
                        *dest = dir;
                    }
                }
                PickFor::Transfer { paths, mode } => self.apply(Action::TransferTo { paths, target: dir, mode }, ctx),
                PickFor::Picture => {
                    self.settings.look.picture = Some(dir);
                }
                PickFor::Style => self.apply(Action::ImportStyle(dir), ctx),
                PickFor::Start => self.settings.start = Start::Folder(dir),
            },
            Action::CopyText(t) => {
                ctx.copy_text(t);
                self.toast("Скопировано", false);
            }
            Action::Say(t) => self.toast(t, true),
            Action::CheckUpdate => self.check_update(true),
            Action::GetUpdate => {
                let crate::update::State::Found(r) = self.update.clone() else { return };
                self.update = crate::update::State::Loading(r.clone(), 0);
                let (tx, wake) = (self.tx.clone(), self.wake.clone());
                std::thread::spawn(move || {
                    use crate::update::State;
                    let mut last = Instant::now();
                    let got = crate::update::download(&r, &mut |n| {
                        if last.elapsed() > Duration::from_millis(80) {
                            last = Instant::now();
                            let _ = tx.send(Msg::Update(State::Loading(r.clone(), n), true));
                            wake();
                        }
                    });
                    if let Err(e) = &got {
                        crate::log::write(format!("обновление не скачалось: {e}"));
                    }
                    let s = got.map_or_else(State::Failed, |p| State::Ready(r.clone(), p));
                    let _ = tx.send(Msg::Update(s, true));
                    wake();
                });
            }
            Action::InstallUpdate => {
                let crate::update::State::Ready(r, p) = self.update.clone() else { return };
                if self.working() {
                    self.toast("Сначала дождитесь конца копирования", true);
                    return;
                }
                match crate::update::run(&p, &r) {
                    Ok(()) => {
                        self.opened_for_path = false;
                        self.settings.resume = true;
                        self.settings.update_try = r.version.clone();
                        crate::log::write(format!("обновление до {}: установщик запущен", r.version));
                        self.sync_settings();
                        self.apply(Action::Quit { wait: false }, ctx);
                    }
                    Err(e) => self.update = crate::update::State::Failed(e),
                }
            }
            Action::AnswerJob(id, again) => {
                if let Some(j) = self.jobs.iter().find(|j| j.id == id) {
                    j.progress.lock().unwrap().answer = Some(again);
                }
                self.dialog = None;
            }
            Action::ResumeCopy(go) => {
                let Some(Dialog { kind: DialogKind::Resume(lost), .. }) = &mut self.dialog else { return };
                let lost = lost.take();
                self.dialog = None;
                match lost {
                    Some(l) if go => self.resume_transfer(*l),
                    Some(l) => _ = std::thread::spawn(move || l.discard()),
                    None => {}
                }
            }
            Action::OpenOwn(p) => {
                if let Err(e) = platform::open(&p) {
                    self.toast(e, true);
                }
            }
            Action::OpenUrl(u) => {
                if let Err(e) = platform::open_url(&u) {
                    self.toast(e, true);
                }
            }
            Action::NewFolderWith(paths) => {
                let Some(dir) = self.current_dir() else { return };
                let folder = match ops::create_folder(&dir) {
                    Ok(f) => f,
                    Err(e) if ops::is_denied(&e) => return self.ask_admin(crate::elevate::Task::NewFolder(dir)),
                    Err(e) => return self.toast(e, true),
                };
                let p: SharedProgress = Default::default();
                match ops::transfer_report(&paths, &folder, TransferKind::Move, ops::Policy::KeepBoth, &p, &AtomicBool::new(false)) {
                    Ok(r) if !r.done.is_empty() => {
                        let text = format!("В новую папку: {}", plural(r.done.len(), "элемент", "элемента", "элементов"));
                        self.settings.history.push(ActKind::Move, text, Some(UndoOp::Moved(r.done.clone())));
                        self.moved(&r.done);
                        let t = self.tab_mut();
                        t.pending_select = vec![folder];
                        t.rename_after_load = r.failed.is_empty();
                        self.report("Перемещено не всё", r.failed);
                        let i = self.active;
                        self.load(i, true);
                    }
                    r => {
                        // Ничего не переехало — пустая папка ни к чему.
                        let _ = std::fs::remove_dir(&folder);
                        self.report("Не перемещено", r.map_or_else(|e| vec![e], |r| r.failed));
                        self.refresh_all();
                    }
                }
            }
            Action::InvertSelection => {
                let t = self.tab_mut();
                let inv: HashSet<PathBuf> =
                    t.view.iter().map(|&i| &t.entries[i].path).filter(|p| !t.selected.contains(*p)).cloned().collect();
                *t.selected = inv;
            }
            Action::SelectSameType(ext) => {
                let t = self.tab_mut();
                let same: HashSet<PathBuf> =
                    t.view.iter().map(|&i| &t.entries[i]).filter(|e| !e.is_dir && e.ext == ext).map(|e| e.path.clone()).collect();
                *t.selected = same;
            }
            Action::QuickLook(on) => self.quicklook = on.then(Instant::now),
            Action::QuickStep(d) => {
                let t = self.tab_mut();
                if let Some(c) = t.cursor_index() {
                    let to = (c as i64 + d as i64).clamp(0, t.view.len() as i64 - 1) as usize;
                    if let Some(p) = t.entry_at(to).map(|e| e.path.clone()) {
                        t.select_only(p);
                    }
                }
            }
            Action::Pin(p) => {
                if !self.settings.pinned.contains(&p) {
                    self.settings.pinned.push(p);
                    self.refresh_drives(true);
                }
            }
            Action::Unpin(p) => self.settings.pinned.retain(|x| x != &p),
            Action::Properties(p) => match Entry::from_path(&p) {
                // У дисков свои свойства (очистка, проверка) — их показывает Windows.
                Ok(entry) if p.parent().is_some() => {
                    if entry.is_dir {
                        if self.folder_sizes.get(&p).is_some_and(|s| s.is_some()) {
                            self.folder_sizes.remove(&p);
                        }
                        self.apply(Action::FolderSize(p.clone()), ctx);
                    }
                    let attrs = platform::attrs(&p);
                    self.open_dialog(DialogKind::Props { entry, attrs });
                }
                _ => self.apply(Action::SystemProperties(p), ctx),
            },
            Action::ShellMenu(targets) => {
                if self.shell.as_ref().is_some_and(|s| s.targets == targets) {
                    return;
                }
                self.shell_serial += 1;
                self.shell_icons.clear();
                match crate::shellmenu::start(targets, self.shell_serial, self.tx.clone(), self.wake.clone()) {
                    Ok(h) => self.shell = Some(h),
                    Err(e) => crate::log::write(format!("Меню Windows: {e}")),
                }
            }
            Action::ShellInvoke(id) => {
                if let Some(s) = self.shell.take()
                    && let Err(e) = s.invoke(id)
                {
                    self.toast(e, true);
                }
            }
            Action::SystemProperties(p) => {
                if let Err(e) = platform::properties(&p) {
                    self.toast(e, true);
                }
            }
            Action::Reveal(p) => {
                if let Err(e) = platform::reveal_in_system(&p) {
                    self.toast(e, true);
                }
            }
            Action::Keep(paths, here) => {
                let (tx, wake, busy) = (self.tx.clone(), self.wake.clone(), self.busy());
                std::thread::spawn(move || {
                    let (n, bad) = crate::cloud::keep(&paths, here);
                    let text = match (n, here) {
                        (0, _) => ops::brief(&bad),
                        (_, true) => "OneDrive скачает файлы и оставит их на этом компьютере".into(),
                        (_, false) => "OneDrive освободит место, как только убедится, что всё есть в облаке".into(),
                    };
                    let _ = tx.send(Msg::Note { is_error: n == 0, text });
                    drop(busy);
                    wake();
                });
            }
            Action::Terminal(p) => {
                if let Err(e) = platform::open_terminal(&p) {
                    self.toast(e, true);
                }
            }
            Action::SetSort(s) => {
                self.settings.sort = s;
                self.remember_view();
                for i in 0..self.tabs.len() {
                    let s = self.sort_of(&self.tabs[i].path);
                    self.tabs[i].rebuild(show_hidden, s);
                }
            }
            Action::Preset(i) => {
                if let Some(k) = PRESETS[i].size {
                    self.settings.look.tile = k;
                }
                self.apply(Action::SetView(PRESETS[i].mode), ctx);
            }
            Action::SetView(v) => {
                self.settings.view = v;
                self.remember_view();
                let t = self.tab_mut();
                t.ensure_visible = true;
                t.shown_at = Instant::now();
            }
            Action::SetCat(c) => {
                let t = self.tab_mut();
                t.cat = c;
                t.rebuild(show_hidden, sort);
                t.scroll_req = Some(0.0);
                t.shown_at = Instant::now();
            }
            Action::ToggleHidden => {
                self.settings.show_hidden = !self.settings.show_hidden;
                let h = self.settings.show_hidden;
                for t in &mut self.tabs {
                    t.rebuild(h, sort);
                }
                self.toast(if h { "Скрытые элементы показаны" } else { "Скрытые элементы скрыты" }, false);
            }
            Action::TogglePreview => self.settings.preview = !self.settings.preview,
            Action::SetTheme(th) => {
                self.settings.theme = th;
                self.applied = None;
            }
            Action::SetZoom(z) => {
                self.settings.zoom = z.clamp(0.8, 1.5);
                self.settings.zoom_auto = false;
            }
            Action::SetZoomAuto => self.settings.zoom_auto = true,
            Action::FilterChanged => {
                let t = self.tab_mut();
                if t.search.is_none() {
                    t.rebuild(show_hidden, sort);
                    t.scroll_req = Some(0.0);
                }
            }
            Action::StartSearch => {
                let t = &mut self.tabs[self.active];
                let q = t.filter.trim().to_string();
                if (q.is_empty() && !t.want.narrows()) || !(t.is_folder() || t.is_home() || t.in_archive) && t.search.is_none() {
                    return;
                }
                Self::cancel_search(t);
                t.list_cancel.store(true, Ordering::Relaxed);
                t.generation += 1;
                let cancel = Arc::new(AtomicBool::new(false));
                t.search = Some(SearchState { query: q.clone(), cancel: cancel.clone(), done: false, truncated: false, scanned: 0 });
                t.entries.clear();
                t.view.clear();
                t.view_version += 1;
                t.selected.clear();
                t.cursor = None;
                t.loading_since = None;
                t.scroll_req = Some(0.0);
                t.shown_at = Instant::now();
                search::spawn_search(
                    t.id,
                    t.generation,
                    t.path.clone(),
                    q,
                    t.want,
                    show_hidden,
                    self.settings.instant,
                    cancel,
                    self.tx.clone(),
                    self.wake.clone(),
                );
            }
            Action::ClearSearch => {
                let i = self.active;
                let t = &mut self.tabs[i];
                let was_search = t.search.is_some();
                Self::cancel_search(t);
                t.filter.clear();
                t.want = Default::default();
                if was_search {
                    self.load(i, false);
                } else {
                    t.rebuild(show_hidden, sort);
                }
            }
            Action::BeginDrag(p) => {
                let t = self.tab_mut();
                if !t.selected.contains(&p) {
                    t.select_only(p);
                }
                let paths = self.tab().selected_paths();
                self.drag = Some(Drag { paths, start: Instant::now() });
            }
            Action::DropOn { target, mode } => {
                let Some(d) = self.drag.take() else { return };
                self.apply(Action::TransferTo { paths: d.paths, target, mode }, ctx);
            }
            Action::TransferTo { paths, target, mode } => {
                let (paths, mode) = if in_zip(&paths) {
                    self.unpack_then(paths, After::Into(target));
                    return;
                } else {
                    (paths, mode)
                };
                if target.as_os_str() == search::BIN {
                    self.apply(Action::Delete { paths, permanent: false }, ctx);
                    return;
                }
                if target.as_os_str() == SHELF {
                    // Взяли с полки и туда же вернули — молчим.
                    self.shelf_drop = true;
                    self.apply(Action::ToShelf(paths), ctx);
                    self.shelf_drop = false;
                    return;
                }
                if paths.is_empty() || paths.iter().any(|p| p == &target || target.starts_with(p)) {
                    if paths.iter().any(|p| target.starts_with(p) && p != &target) {
                        self.toast("Нельзя положить папку внутрь неё самой", true);
                    }
                    return;
                }
                if paths.iter().all(|p| p.parent().is_some_and(|pp| same_dir(pp, &target))) {
                    return;
                }
                // Папка метки создаётся при первом использовании.
                if self.settings.labels.iter().any(|l| l.path == target) && !target.exists() && std::fs::create_dir_all(&target).is_err() {
                    self.toast(format!("Не удалось создать папку {}", target.display()), true);
                    return;
                }
                // Файлы с разных дисков: свои переносим, чужие копируем — для каждого решение своё.
                let (own, other): (Vec<_>, Vec<_>) = paths.into_iter().partition(|p| mode.is_move(p, &target));
                for (v, kind) in [(own, TransferKind::Move), (other, TransferKind::Copy)] {
                    if !v.is_empty() {
                        self.request_transfer(v, target.clone(), kind, false);
                    }
                }
            }
            Action::Duplicate(paths) => {
                // Каждая копия — рядом со своим файлом: в поиске они из разных папок.
                let mut by: Vec<(PathBuf, Vec<PathBuf>)> = Vec::new();
                for p in paths {
                    let Some(dir) = p.parent().map(Path::to_path_buf) else { continue };
                    match by.iter_mut().find(|x| x.0 == dir) {
                        Some(x) => x.1.push(p),
                        None => by.push((dir, vec![p])),
                    }
                }
                for (dir, v) in by {
                    self.start_transfer(v, dir, TransferKind::Copy, false, ops::Policy::KeepBoth);
                }
            }
            Action::CopyName(paths) => {
                let text =
                    paths.iter().filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).collect::<Vec<_>>().join("\r\n");
                ctx.copy_text(text);
                self.toast(
                    if paths.len() == 1 {
                        "Имя скопировано".to_string()
                    } else {
                        "Имена скопированы".to_string()
                    },
                    false,
                );
            }
            Action::RunAsAdmin(p) => {
                if let Err(e) = platform::run_as_admin(&p) {
                    self.toast(e, true);
                }
            }
            Action::OpenLabel { index, new_tab } => {
                let Some(l) = self.settings.labels.get(index).cloned() else { return };
                if !l.path.is_dir() && std::fs::create_dir_all(&l.path).is_err() {
                    self.toast(format!("Не удалось создать папку {}", l.path.display()), true);
                    return;
                }
                if new_tab {
                    self.visited(&l.path);
                    self.open_tab(l.path);
                } else {
                    self.navigate(l.path, true);
                }
            }
            Action::AddLabel { path, color } => {
                if let Some(l) = self.settings.labels.iter_mut().find(|l| l.path == path) {
                    l.color = color;
                } else {
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string());
                    self.settings.labels.push(Label { name, color, path });
                }
            }
            Action::RemoveLabel(i) => {
                if i < self.settings.labels.len() {
                    let l = self.settings.labels.remove(i);
                    self.toast(format!("Метка «{}» убрана с панели, папка осталась на месте", l.title()), false);
                }
            }
            Action::LabelColor(i, c) => {
                if let Some(l) = self.settings.labels.get_mut(i) {
                    l.color = c;
                }
            }
            Action::ToggleTree(p) => {
                self.tree_auto.remove(&p);
                if !self.tree_open.remove(&p) {
                    self.tree_open.insert(p.clone());
                    self.tree_request(p);
                }
            }
            Action::SwitchInterface(mode) => self.settings.switch_interface(mode),
            Action::SetLook(l) => self.settings.look = *l,
            Action::ApplyStyle(dark, l) => {
                if let Some(d) = dark {
                    self.settings.theme = if d { ThemeChoice::Dark } else { ThemeChoice::Light };
                }
                self.settings.look = *l;
            }
            Action::ExportStyle => {
                let dir = dirs::download_dir().or_else(dirs::home_dir).unwrap_or_default();
                let to = crate::fs_model::unique_path(&dir, &format!("Стиль Стрижа.{}", crate::look::EXT));
                match crate::look::export(&self.settings.look, self.pal.dark, &to) {
                    Ok(()) => {
                        self.settings_open = false;
                        self.toast("Стиль сохранён. Файл можно отправить другу", false);
                        self.apply(Action::ShowInFolder(to), ctx);
                    }
                    Err(e) => self.toast(e, true),
                }
            }
            Action::ImportStyle(p) => {
                let store = dirs::data_local_dir().unwrap_or_default().join("Strizh").join("styles");
                match crate::look::import(&p, &store) {
                    Ok((l, dark)) => {
                        // Запоминаем прежний вид: в настройках его можно вернуть.
                        self.look_before = Some((self.settings.look.clone(), self.settings.theme));
                        self.apply(Action::ApplyStyle(Some(dark), Box::new(l)), ctx);
                        self.toast("Стиль применён", false);
                    }
                    Err(e) => self.toast(e, true),
                }
            }
            Action::SetFolderLook(p, color, mark) => {
                let v = &mut self.settings.folder_looks;
                let mut l = match v.iter().position(|x| same_path_text(&x.path, &p)) {
                    Some(i) => v.remove(i),
                    None => FolderLook { path: p, color: None, mark: None },
                };
                l.color = color.unwrap_or(l.color);
                l.mark = mark.unwrap_or(l.mark);
                if l.color.is_some() || l.mark.is_some() {
                    v.push(l);
                }
            }
            Action::ToggleSide => self.settings.look.toggle("side"),
            Action::SetStart(s) => self.settings.start = s,
            Action::SetFlag(f, on) => match f {
                Flag::History => self.settings.keep_history = on,
                Flag::ArchivesHere => self.settings.archives_here = on,
                Flag::SingleClick => self.settings.single_click = on,
                Flag::OutsideTabs => self.settings.outside_tabs = on,
                Flag::UpdateCheck => self.settings.update_check = on,
                Flag::Instant => {
                    self.settings.instant = on;
                    self.no_index.store(!on, Ordering::Relaxed);
                    if !on {
                        std::thread::spawn(crate::index::forget);
                    }
                }
                Flag::RememberViews => {
                    self.settings.remember_views = on;
                    self.settings.common_view = (self.settings.view, self.settings.sort);
                }
            },
            Action::CommonView => {
                self.settings.common_view = (self.settings.view, self.settings.sort);
                self.settings.views.clear();
                self.toast("Все папки теперь выглядят как текущая", false);
            }
            Action::SetKey(id, combo) => {
                match combo {
                    Some(c) => self.settings.keys.insert(id, c),
                    None => self.settings.keys.remove(&id),
                };
                keys::publish(&self.settings.keys);
            }
            Action::OpenJournal(tab) => {
                self.settings_open = false;
                self.journal = Some(Journal { tab, filter: JournalFilter::All, query: String::new(), opened: Instant::now(), focus: true });
            }
            Action::ClearHistory(from) => {
                let s = &mut self.settings;
                for l in [&mut s.visits, &mut s.recent_files, &mut s.recent_folders, &mut s.typed] {
                    l.retain(|r| r.at < from);
                }
                // Действия, которые ещё можно отменить, не трогаем.
                s.history.items.retain(|a| a.at < from || a.undo.is_some());
                self.toast(if from == 0 { "История очищена" } else { "Недавняя история очищена" }, false);
            }
            Action::ForgetVisit { path, at, file } => {
                let s = &mut self.settings;
                if file {
                    s.recent_files.retain(|r| r.path != path);
                } else {
                    s.visits.retain(|r| r.path != path || r.at != at);
                    if !s.visits.iter().any(|r| r.path == path) {
                        s.recent_folders.retain(|r| r.path != path);
                        s.typed.retain(|r| r.path != path);
                    }
                }
            }
            Action::ShowInFolder(p) => {
                if let Some(d) = p.parent() {
                    self.navigate(d.to_path_buf(), true);
                    self.tab_mut().pending_select = vec![p];
                }
            }
            Action::Jump(n) => {
                let t = self.tab_mut();
                let k = n.unsigned_abs() as usize;
                let have = if n < 0 { t.back.len() } else { t.fwd.len() };
                if k == 0 || k > have {
                    return;
                }
                // Промежуточные места переносим в другой список, затем делаем обычный шаг.
                for _ in 1..k {
                    let cur = t.path.clone();
                    let (from, to) = if n < 0 { (&mut t.back, &mut t.fwd) } else { (&mut t.fwd, &mut t.back) };
                    let Some(p) = from.pop() else { break };
                    to.push(cur);
                    t.path = p;
                }
                if n < 0 { self.go_back() } else { self.go_forward() }
            }
            Action::ReopenTab => match self.closed_tabs.pop() {
                Some((p, back, fwd)) => {
                    let p = if reachable(&p) { p } else { PathBuf::new() };
                    self.open_tab(p.clone());
                    let t = self.tab_mut();
                    (t.back, t.fwd) = (back, fwd);
                    self.tree_reveal(&p);
                }
                None => self.toast("Закрытых вкладок нет", false),
            },
            Action::CloseOtherTabs(i) => {
                for k in (0..self.tabs.len()).rev() {
                    if k != i {
                        self.apply(Action::CloseTab(k), ctx);
                    }
                }
            }
            Action::GoTyped(p) => {
                if platform::is_remote(&p) {
                    if self.settings.keep_history {
                        push_recent(&mut self.settings.typed, &normalize(p.clone()), history::now_secs(), 60);
                    }
                    self.navigate(p, true);
                    return;
                }
                let ok = p.is_dir();
                if ok && self.settings.keep_history {
                    push_recent(&mut self.settings.typed, &normalize(p.clone()), history::now_secs(), 60);
                }
                // Введён путь к файлу — открываем его папку и выделяем сам файл.
                if p.is_file() && !archive::is_archive(&p) {
                    self.apply(Action::ShowInFolder(p), ctx);
                } else {
                    self.navigate(p, true);
                }
            }
            Action::TreeCollapse => {
                self.tree_open.clear();
                self.tree_auto.clear();
                self.tree_focus = None;
            }
            Action::TreeLocate => {
                self.tree_filter = None;
                let p = self.tab().path.clone();
                self.tree_reveal(&p);
            }
            Action::ToggleSection(name) => {
                let c = &mut self.settings.side_closed;
                match c.iter().position(|x| *x == name) {
                    Some(i) => drop(c.remove(i)),
                    None => c.push(name),
                }
            }
            Action::OpenSettings => {
                self.default_explorer = platform::is_default_explorer();
                self.watching = crate::watch::is_on();
                if !self.settings_open {
                    self.look_before = Some((self.settings.look.clone(), self.settings.theme));
                }
                self.key_wait = None;
                self.settings_open = true;
                self.settings_opened = Instant::now();
            }
            Action::CloseSettings => self.settings_open = false,
            Action::SetWatch(on) => match crate::watch::set(on) {
                Ok(()) => {
                    self.watching = on;
                    self.toast(
                        if on {
                            "Кнопки «Открыть папку» теперь ведут в Стриж"
                        } else {
                            "Другие программы снова открывают проводник Windows"
                        },
                        false,
                    );
                }
                Err(e) => self.toast(e, true),
            },
            Action::SetDefaultExplorer(on) => match platform::set_default_explorer(on) {
                Ok(()) => {
                    if !on && self.watching {
                        let _ = crate::watch::set(false);
                        self.watching = false;
                    }
                    self.default_explorer = platform::is_default_explorer();
                    self.toast(
                        if on {
                            "Теперь папки, диски и Win+E открываются в Стриже"
                        } else {
                            "Интеграция Стрижа отключена"
                        },
                        false,
                    );
                }
                Err(e) => self.toast(e, true),
            },
            Action::SetAnimations(on) => {
                self.settings.animations = on;
                crate::anim::set_reduced(!on || !platform::animations_enabled());
            }
            Action::CancelJob(id) => {
                if let Some(j) = self.jobs.iter().find(|j| j.id == id) {
                    j.cancel.store(true, Ordering::Relaxed);
                }
            }
            Action::EditAddress => {
                let t = self.tab();
                self.addr_edit = Some(if t.is_home() { String::new() } else { t.path.display().to_string() });
                self.addr_start = self.addr_edit.clone().unwrap_or_default();
                self.addr_dirs = None;
                self.addr_focus = true;
            }
            Action::FocusSearch => self.search_focus = true,
            Action::Undo => match self.settings.history.last_undoable().map(|a| a.id) {
                Some(id) => self.apply(Action::UndoId(id), ctx),
                None => self.toast("Нечего отменять", false),
            },
            Action::UndoId(id) => {
                if let Some(op) = self.settings.history.take_undo(id) {
                    self.toasts.retain(|t| t.undo_id != Some(id));
                    self.run_undo(id, op, false);
                }
            }
            Action::FolderSize(p) => {
                if self.folder_sizes.contains_key(&p) {
                    return;
                }
                self.folder_sizes.insert(p.clone(), None);
                let (tx, wake) = (self.tx.clone(), self.wake.clone());
                std::thread::spawn(move || {
                    let r = ops::measure_cancellable(std::slice::from_ref(&p), &AtomicBool::new(false));
                    let _ = tx.send(Msg::FolderSize { path: p, result: r });
                    wake();
                });
            }
            Action::OpenPalette => {
                self.cmdk = Some(CmdPalette { query: String::new(), sel: 0, opened: Instant::now(), focus: true });
            }
            Action::ClosePalette => self.cmdk = None,
            Action::PaletteRun { target, new_tab } => {
                self.cmdk = None;
                match target {
                    Target::Folder(p) => {
                        if new_tab {
                            self.open_tab(p)
                        } else {
                            self.navigate(p, true)
                        }
                    }
                    Target::File(p) => {
                        if new_tab {
                            if let Some(parent) = p.parent() {
                                self.open_tab(parent.to_path_buf());
                                self.tab_mut().pending_select = vec![p];
                            }
                        } else {
                            self.open_entry(&p)
                        }
                    }
                    Target::Command(c) => self.run_command(c, ctx),
                }
            }
        }
    }

    fn run_command(&mut self, c: Cmd, ctx: &egui::Context) {
        let cur = self.tab().path.clone();
        let t = self.tab();
        if matches!(c, Cmd::Terminal | Cmd::PinCurrent | Cmd::MakeLabel | Cmd::SpaceMap | Cmd::Duplicates)
            && (t.is_home() || t.is_bin() || t.in_archive)
        {
            self.toast("Сначала откройте обычную папку", true);
            return;
        }
        let a = match c {
            Cmd::NewFolder => Action::NewFolder,
            Cmd::NewTextFile => Action::NewFile(create::of(&create::MAIN[0])),
            Cmd::NewWord => Action::NewFile(create::of(&create::MAIN[1])),
            Cmd::NewExcel => Action::NewFile(create::of(&create::MAIN[2])),
            Cmd::NewSlides => Action::NewFile(create::of(&create::MAIN[3])),
            Cmd::NewBlank => Action::NewFile(create::blank()),
            Cmd::Compress => Action::CompressSel,
            Cmd::Extract => match self.tab().selected_paths().into_iter().find(|p| archive::is_archive(p)) {
                Some(p) => Action::ExtractDialog(p),
                None => {
                    self.toast("Выберите ZIP-архив", true);
                    return;
                }
            },
            Cmd::Undo => Action::Undo,
            Cmd::BatchRename => Action::RenameSel,
            Cmd::InvertSelection => Action::InvertSelection,
            Cmd::QuickLook => Action::QuickLook(true),
            Cmd::Journal => Action::OpenJournal(JournalTab::Folders),
            Cmd::Redo => Action::Redo,
            Cmd::NewWindow => Action::NewWindow,
            Cmd::Panes => Action::ToggleSplit,
            Cmd::Bin => Action::OpenBin,
            Cmd::Center => {
                if let Some(d) = self
                    .drives
                    .iter()
                    .find(|d| cur.starts_with(&d.path) && matches!(d.kind, platform::DriveKind::Fixed | platform::DriveKind::Removable))
                {
                    Action::Center(d.path.clone())
                } else {
                    self.toast("Выберите диск на главной странице", false);
                    return;
                }
            }
            Cmd::ResumeMap => Action::ResumeMap,
            Cmd::SpaceMap => Action::SpaceMap(cur),
            Cmd::Duplicates => Action::FindDuplicates { root: cur, min: 100 << 10 },
            Cmd::Shelf => Action::ToShelf(self.tab().selected_paths()),
            Cmd::ReopenTab => Action::ReopenTab,
            Cmd::ToggleHidden => Action::ToggleHidden,
            Cmd::TogglePreview => Action::TogglePreview,
            Cmd::ViewDetails => Action::Preset(5),
            Cmd::ViewTiles => Action::Preset(1),
            Cmd::ViewList => Action::Preset(4),
            Cmd::ViewCards => Action::Preset(6),
            Cmd::ViewGallery => Action::Preset(7),
            Cmd::ThemeLight => Action::SetTheme(ThemeChoice::Light),
            Cmd::ThemeDark => Action::SetTheme(ThemeChoice::Dark),
            Cmd::ThemeSystem => Action::SetTheme(ThemeChoice::System),
            Cmd::Terminal => Action::Terminal(cur),
            Cmd::CopyPath => Action::CopyPathSel,
            Cmd::SelectAll => Action::SelectAll,
            Cmd::Refresh => Action::Refresh,
            Cmd::NewTab => Action::NewTab,
            Cmd::Home => Action::Home,
            Cmd::PinCurrent => Action::Pin(cur.clone()),
            Cmd::Settings => Action::OpenSettings,
            Cmd::MakeLabel => Action::AddLabel { path: cur.clone(), color: (self.settings.labels.len() % LABEL_COLORS.len()) as u8 },
            Cmd::FolderSize => Action::FolderSize(self.tab().selected_paths().into_iter().find(|p| p.is_dir()).unwrap_or(cur)),
        };
        self.apply(a, ctx);
    }

    /// Результаты командной палитры для текущего запроса.
    pub fn palette_hits(&self, query: &str) -> Vec<palette::Hit> {
        let mut folders: Vec<(String, PathBuf)> = Vec::new();
        let mut seen = HashSet::new();
        let mut add = |p: &Path, folders: &mut Vec<(String, PathBuf)>| {
            if seen.insert(p.to_path_buf()) {
                let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string());
                folders.push((name, p.to_path_buf()));
            }
        };
        for r in &self.settings.recent_folders {
            add(&r.path, &mut folders);
        }
        for p in &self.settings.pinned {
            add(p, &mut folders);
        }
        for q in &self.quick {
            add(&q.2, &mut folders);
        }
        let t = self.tab();
        let mut files: Vec<(String, PathBuf)> = Vec::new();
        for e in t.entries.iter().take(5000) {
            if e.is_dir {
                add(&e.path, &mut folders);
            } else {
                files.push((e.name.clone(), e.path.clone()));
            }
        }
        for r in self.settings.recent_files.iter().take(60) {
            if let Some(n) = r.path.file_name() {
                files.push((n.to_string_lossy().into_owned(), r.path.clone()));
            }
        }
        palette::search(query, &palette::Source { folders: &folders, files: &files })
    }

    /// Пока фокус в текстовом поле — превращаем Ctrl+C/X/V в события буфера обмена egui,
    /// чтобы поля ввода (адрес, поиск, переименование, палитра) работали как обычно.
    pub fn translate_text_clipboard(&mut self, ctx: &egui::Context) {
        // В быстром просмотре Ctrl+C копирует выделенный текст.
        if !crate::view::reach::busy(ctx) && self.quicklook.is_none() {
            return;
        }
        ctx.input_mut(|i| {
            let mut out = Vec::with_capacity(i.events.len());
            for e in i.events.drain(..) {
                match &e {
                    egui::Event::Key { key, physical_key, pressed: true, modifiers, .. } if modifiers.command_only() => {
                        match physical_key.unwrap_or(*key) {
                            egui::Key::C => out.push(egui::Event::Copy),
                            egui::Key::X => out.push(egui::Event::Cut),
                            egui::Key::V => {
                                if let Some(t) = platform::clipboard_text() {
                                    out.push(egui::Event::Paste(t.replace("\r\n", "\n")));
                                }
                            }
                            _ => out.push(e),
                        }
                    }
                    _ => out.push(e),
                }
            }
            i.events = out;
        });
    }

    /// Личные сочетания клавиш: вызывается до всего остального в кадре.
    pub fn remap_keys(&mut self, ctx: &egui::Context) {
        if let Some(id) = self.key_wait.clone() {
            // Назначение: первая настоящая клавиша становится сочетанием.
            let got = ctx.input_mut(|i| {
                let k = i.events.iter().find_map(|e| match e {
                    egui::Event::Key { key, physical_key, pressed: true, modifiers, .. } if !keys::is_modifier(*key) => {
                        Some(keys::Combo::of(physical_key.unwrap_or(*key), *modifiers))
                    }
                    _ => None,
                });
                if k.is_some() {
                    i.events.retain(|e| !matches!(e, egui::Event::Key { .. } | egui::Event::Text(_)));
                }
                k
            });
            let Some(c) = got else { return };
            self.key_wait = None;
            if c.key == egui::Key::Escape {
                return;
            }
            if !c.allowed() {
                self.toast("Добавьте Ctrl или Alt: отдельные буквы нужны для поиска файла по имени", true);
            } else if let Some(o) = keys::owner(&self.settings.keys, c, &id) {
                self.toast(format!("{} уже занято: «{o}»", c.show()), true);
            } else {
                self.settings.keys.insert(id, c.save());
                keys::publish(&self.settings.keys);
            }
            return;
        }
        let typing = crate::view::reach::busy(ctx);
        let map = &self.settings.keys;
        ctx.input_mut(|i| keys::remap(&mut i.events, map, typing));
    }

    /// Обработка клавиатуры, когда не редактируется текст.
    pub fn keyboard(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        use egui::{Key, Modifiers};
        let typing = crate::view::reach::busy(ctx) || self.text_focus_at_start;
        let ctrl = Modifiers::COMMAND;
        let ctrl_shift = Modifiers::COMMAND | Modifiers::SHIFT;
        // Точное совпадение модификаторов и учёт физической клавиши (работает в русской раскладке).
        let consume = |m: Modifiers, k: Key| {
            ctx.input_mut(|i| {
                let mut hit = false;
                i.events.retain(|e| {
                    let is = matches!(e, egui::Event::Key { key, physical_key, pressed: true, modifiers, .. }
                        if (*key == k || *physical_key == Some(k)) && modifiers.matches_exact(m));
                    hit |= is;
                    !is
                });
                hit
            })
        };

        // Пока открыт вопрос или окно, сочетания клавиш остальной программы не действуют.
        if self.confirm_delete.is_some() || self.dialog.is_some() || self.picker.is_some() {
            return;
        }
        // Открыто меню: стрелки, Enter и Esc — ему.
        if egui::Popup::is_any_open(ctx) {
            return;
        }
        if consume(ctrl, Key::K) {
            actions.push(if self.cmdk.is_some() { Action::ClosePalette } else { Action::OpenPalette });
            return;
        }
        // Масштаб: Ctrl+колесо мыши, Ctrl +/−, Ctrl+0.
        let z = if self.applied_zoom > 0.0 { self.applied_zoom } else { self.settings.zoom };
        let wheel = ctx.input(|i| if i.modifiers.command { i.zoom_delta() } else { 1.0 });
        if (wheel - 1.0).abs() > 0.001 {
            actions.push(Action::SetZoom((z * wheel).clamp(0.8, 1.5)));
        }
        if consume(ctrl, Key::Plus) || consume(ctrl, Key::Equals) || consume(ctrl_shift, Key::Equals) {
            actions.push(Action::SetZoom(((z + 0.1) * 20.0).round() / 20.0));
        }
        if consume(ctrl, Key::Minus) {
            actions.push(Action::SetZoom(((z - 0.1) * 20.0).round() / 20.0));
        }
        if consume(ctrl, Key::Num0) {
            actions.push(Action::SetZoomAuto);
        }
        // В русской раскладке запятая — это Shift+«/», поэтому принимаем оба варианта.
        if consume(ctrl, Key::Comma) || consume(ctrl_shift, Key::Comma) {
            actions.push(if self.settings_open { Action::CloseSettings } else { Action::OpenSettings });
            return;
        }
        if self.cmdk.is_some() || self.settings_open || self.journal.is_some() || self.tool.is_some() {
            return;
        }
        if consume(ctrl, Key::B) {
            actions.push(Action::ToggleSide);
        }
        if consume(ctrl, Key::N) {
            actions.push(Action::NewWindow);
        }
        if consume(Modifiers::NONE, Key::F8) {
            actions.push(Action::ToggleSplit);
        }
        // F6 обходит части окна: файлы, вторая панель, быстрый доступ, дерево, кнопки сверху.
        for (m, step) in [(Modifiers::NONE, 1), (Modifiers::SHIFT, -1)] {
            if consume(m, Key::F6) {
                match self.panes() {
                    Some([a, b]) if crate::view::reach::list_focused(ctx) && self.active == if step > 0 { a } else { b } => {
                        actions.push(Action::FocusPane(if step > 0 { b } else { a }));
                    }
                    _ => crate::view::reach::next_zone(ctx, step),
                }
            }
        }
        // Меню правой кнопки с клавиатуры: у файла под курсором, у пустого места или у выбранной кнопки.
        if consume(Modifiers::SHIFT, Key::F10) || consume(Modifiers::NONE, Key::Menu) {
            let tree = crate::view::reach::tree_id();
            let focus = ctx.memory(|m| m.focused());
            let id = if crate::view::reach::list_focused(ctx) {
                let t = self.tab();
                match t.cursor.clone().filter(|c| t.selected.contains(c)) {
                    Some(c) => {
                        actions.push(Action::SecondaryClick(c.clone()));
                        crate::view::reach::row_id(t.id, &c)
                    }
                    None => crate::view::reach::blank_id(t.id),
                }
            } else if focus == Some(tree) {
                crate::view::reach::tree_row(ctx)
            } else {
                focus.unwrap_or(tree)
            };
            crate::view::reach::ask_menu(ctx, id);
            return;
        }
        if consume(ctrl_shift, Key::H) {
            actions.push(Action::OpenJournal(JournalTab::Folders));
        }
        if consume(ctrl_shift, Key::T) {
            actions.push(Action::ReopenTab);
        }
        if consume(ctrl, Key::T) {
            actions.push(Action::NewTab);
        }
        if consume(ctrl, Key::W) {
            actions.push(Action::CloseTab(self.active));
        }
        if consume(ctrl, Key::L) || consume(Modifiers::ALT, Key::D) || consume(Modifiers::NONE, Key::F4) {
            actions.push(Action::EditAddress);
        }
        if consume(ctrl, Key::F) || consume(Modifiers::NONE, Key::F3) || consume(ctrl, Key::E) {
            actions.push(Action::FocusSearch);
        }
        if consume(Modifiers::NONE, Key::F5) || consume(ctrl, Key::R) {
            actions.push(Action::Refresh);
        }
        if consume(ctrl_shift, Key::Tab) {
            let n = self.tabs.len();
            actions.push(Action::SwitchTab((self.active + n - 1) % n));
        }
        if consume(ctrl, Key::Tab) {
            actions.push(Action::SwitchTab((self.active + 1) % self.tabs.len()));
        }
        if consume(Modifiers::ALT, Key::ArrowLeft) {
            actions.push(Action::Back);
        }
        if consume(Modifiers::ALT, Key::ArrowRight) {
            actions.push(Action::Forward);
        }
        if consume(Modifiers::ALT, Key::ArrowUp) {
            actions.push(Action::NavigateUp);
        }
        if consume(ctrl_shift, Key::N) {
            actions.push(Action::NewFolder);
        }
        if !typing && consume(ctrl, Key::D) {
            let sel = self.tab().selected_paths();
            if !sel.is_empty() && self.tab().is_folder() {
                actions.push(Action::Duplicate(sel));
            }
        }
        if consume(ctrl, Key::H) {
            actions.push(Action::ToggleHidden);
        }
        if consume(Modifiers::ALT, Key::P) {
            actions.push(Action::TogglePreview);
        }
        for (i, k) in [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8].into_iter().enumerate() {
            if consume(ctrl_shift, k) {
                actions.push(Action::Preset(i));
            }
        }
        let (b1, b2) =
            ctx.input(|i| (i.pointer.button_pressed(egui::PointerButton::Extra1), i.pointer.button_pressed(egui::PointerButton::Extra2)));
        if b1 {
            actions.push(Action::Back);
        }
        if b2 {
            actions.push(Action::Forward);
        }
        if typing {
            return;
        }
        if self.drag.is_some() && consume(Modifiers::NONE, Key::Escape) {
            self.drag = None;
            return;
        }
        // Пробел — быстрый просмотр (если не набирают имя файла по буквам).
        let spelling = !self.typeahead.0.is_empty() && self.typeahead.1.elapsed() < Duration::from_millis(900);
        if !spelling && consume(Modifiers::NONE, Key::Space) {
            ctx.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Text(t) if t == " ")));
            if self.quicklook.is_some() {
                actions.push(Action::QuickLook(false));
            } else if self.tab().cursor.as_ref().is_some_and(|c| self.tab().selected.contains(c)) {
                actions.push(Action::QuickLook(true));
            }
        }
        if self.quicklook.is_some() {
            if consume(Modifiers::NONE, Key::Escape) {
                actions.push(Action::QuickLook(false));
            }
            if consume(Modifiers::NONE, Key::Enter)
                && let Some(p) = self.tab().cursor.clone()
            {
                actions.push(Action::QuickLook(false));
                actions.push(Action::OpenEntry(p));
            }
            // В документах стрелки вверх и вниз прокручивают текст, а не листают файлы.
            let pdf = self.tab().cursor_index().and_then(|i| self.tab().entry_at(i)).is_some_and(|e| {
                use crate::fs_model::FileKind;
                crate::thumbs::is_paged(e) || matches!(e.kind, FileKind::Text | FileKind::Code)
            });
            for (key, d) in [(Key::ArrowRight, 1), (Key::ArrowDown, 1), (Key::ArrowLeft, -1), (Key::ArrowUp, -1)] {
                if pdf && matches!(key, Key::ArrowDown | Key::ArrowUp) {
                    continue;
                }
                if consume(Modifiers::NONE, key) {
                    actions.push(Action::QuickStep(d));
                }
            }
            return;
        }
        let has_input = ctx.input(|i| {
            i.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::Key { pressed: true, .. }
                        | egui::Event::Text(_)
                        | egui::Event::Copy
                        | egui::Event::Cut
                        | egui::Event::Paste(_)
                )
            })
        });
        if !has_input {
            return;
        }
        if consume(ctrl, Key::Z) {
            actions.push(Action::Undo);
        }
        if consume(ctrl, Key::Y) || consume(ctrl_shift, Key::Z) {
            actions.push(Action::Redo);
        }
        if consume(ctrl, Key::Q) {
            actions.push(Action::ToShelf(self.tab().selected_paths()));
        }

        let t = self.tab();
        let sel = t.selected_paths();
        let n = t.view.len();
        let cur = t.cursor_index();
        let cursor_now = t.cursor.clone();
        let vh = t.viewport_h;

        if consume(Modifiers::ALT, Key::Enter)
            && let Some(p) = sel.first().cloned().or_else(|| t.is_folder().then(|| t.path.clone()))
        {
            actions.push(Action::Properties(p));
        }
        if consume(Modifiers::NONE, Key::Enter) && !sel.is_empty() {
            actions.push(Action::OpenAll(sel.clone()));
        }
        if consume(Modifiers::NONE, Key::Backspace) {
            actions.push(Action::Back);
        }
        if consume(Modifiers::NONE, Key::F2) {
            actions.push(Action::RenameSel);
        }
        if consume(Modifiers::SHIFT, Key::Delete) {
            actions.push(Action::Delete { paths: sel.clone(), permanent: true });
        }
        if consume(Modifiers::NONE, Key::Delete) {
            actions.push(Action::Delete { paths: sel.clone(), permanent: false });
        }
        if consume(ctrl, Key::A) {
            actions.push(Action::SelectAll);
        }
        if consume(ctrl_shift, Key::C) {
            actions.push(Action::CopyPath(sel.clone()));
        }
        let (copy, cut, paste) = ctx.input(|i| {
            let mut r = (false, false, false);
            for e in &i.events {
                match e {
                    egui::Event::Copy => r.0 = true,
                    egui::Event::Cut => r.1 = true,
                    egui::Event::Paste(_) => r.2 = true,
                    _ => {}
                }
            }
            r
        });
        if consume(ctrl, Key::C) | copy {
            actions.push(Action::Copy(sel.clone()));
        }
        if consume(ctrl, Key::X) | cut {
            actions.push(Action::Cut(sel.clone()));
        }
        if consume(ctrl, Key::V) | paste {
            actions.push(Action::Paste(None));
        }
        if consume(Modifiers::NONE, Key::Escape) {
            if t.search.is_some() || !t.filter.is_empty() || t.want.narrows() {
                actions.push(Action::ClearSearch);
            } else if t.cat != Cat::All {
                actions.push(Action::SetCat(Cat::All));
            } else {
                actions.push(Action::ClearSelection);
            }
        }
        if n == 0 {
            return;
        }

        // Навигация стрелками — по реальной раскладке (строки, карточки, плитки, группы).
        let l = &t.layout;
        let mut target: Option<usize> = None;
        let mut shift = false;
        let mut ctrl_move = false;
        for (m, s, c) in [(Modifiers::SHIFT, true, false), (ctrl, false, true), (Modifiers::NONE, false, false)] {
            let step = |dx: i32, dy: i32| -> usize {
                match cur {
                    Some(c) if l.len() == n => l.neighbor(c, dx, dy),
                    Some(c) => (c as i64 + (dx + dy) as i64).clamp(0, n as i64 - 1) as usize,
                    None => {
                        if dx + dy >= 0 {
                            0
                        } else {
                            n - 1
                        }
                    }
                }
            };
            let mut hit = |v: usize| {
                target = Some(v);
                shift = s;
                ctrl_move = c;
            };
            if consume(m, Key::ArrowDown) {
                hit(step(0, 1));
            }
            if consume(m, Key::ArrowUp) {
                hit(step(0, -1));
            }
            if consume(m, Key::ArrowRight) {
                hit(step(1, 0));
            }
            if consume(m, Key::ArrowLeft) {
                hit(step(-1, 0));
            }
            if consume(m, Key::PageDown) {
                hit(cur.map(|c| if l.len() == n { l.page(c, true, vh) } else { (c + 10).min(n - 1) }).unwrap_or(0));
            }
            if consume(m, Key::PageUp) {
                hit(cur.map(|c| if l.len() == n { l.page(c, false, vh) } else { c.saturating_sub(10) }).unwrap_or(0));
            }
            if consume(m, Key::Home) {
                hit(0);
            }
            if consume(m, Key::End) {
                hit(n - 1);
            }
        }
        if consume(ctrl, Key::Space)
            && let Some(c) = cursor_now
        {
            actions.push(Action::Click { path: c, ctrl: true, shift: false });
        }

        let typed: String = ctx.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::Text(s) if !i.modifiers.command && !i.modifiers.alt => Some(s.clone()),
                    _ => None,
                })
                .collect()
        });
        if !typed.is_empty() && typed.chars().all(|c| !c.is_control()) {
            if self.typeahead.1.elapsed() > Duration::from_millis(900) {
                self.typeahead.0.clear();
            }
            self.typeahead.0.push_str(&typed.to_lowercase());
            self.typeahead.1 = Instant::now();
            let q = self.typeahead.0.clone();
            let t = self.tab();
            // Одна и та же буква несколько раз — перебор имён на неё, как в проводнике.
            let mut it = q.chars();
            let first = it.next();
            let q = match first {
                Some(c) if it.all(|x| x == c) && !(0..n).any(|vi| t.entry_at(vi).is_some_and(|e| e.name_lc.starts_with(&q))) => {
                    c.to_string()
                }
                _ => q,
            };
            let start = t.cursor_index().map(|c| if q.chars().count() == 1 { c + 1 } else { c }).unwrap_or(0);
            if let Some(vi) = (0..n).map(|k| (start + k) % n).find(|&vi| t.entry_at(vi).is_some_and(|e| e.name_lc.starts_with(&q))) {
                target = Some(vi);
            }
        }

        if let Some(vi) = target {
            let t = self.tab_mut();
            if let Some(p) = t.entry_at(vi).map(|e| e.path.clone()) {
                if shift {
                    t.select_range(vi, false);
                } else if ctrl_move {
                    t.cursor = Some(p);
                    t.ensure_visible = true;
                } else {
                    t.select_only(p);
                }
            }
        }
    }

    /// Обновляет кэш раскладки текущей вкладки под ширину области.
    pub fn ensure_layout(&mut self, width: f32) {
        let (mode, mixed) = (self.settings.view, self.settings.sort.mixed);
        let group = self.settings.sort.grouped.then_some(self.settings.sort.key);
        let look = &self.settings.look;
        let (row_h, tile, cards) = (look.density.row_h(), look.tile.clamp(0.6, 3.0), look.shown("cards"));
        let t = &mut self.tabs[self.active];
        if t.sorted != self.settings.sort && !t.view.is_empty() {
            t.rebuild(self.settings.show_hidden, self.settings.sort);
        }
        let key = LayoutKey { version: t.view_version, width: width.round(), mode, mixed, group, row_h, tile, cards };
        if t.layout_key != Some(key) {
            let folder_cards = cards && t.search.is_none() && t.filter.is_empty();
            t.layout = layout::build(
                &t.entries,
                &t.view,
                layout::Params { width, mode, mixed, group, folder_cards, row_h, tile },
                SystemTime::now(),
            );
            t.layout_key = Some(key);
        }
    }

    pub fn preview_for(&mut self, e: &Entry) -> &Preview {
        let stale = self.preview_cache.as_ref().is_none_or(|(p, t, _)| p != &e.path || *t != e.modified);
        if stale {
            let pv = if platform::is_remote(&e.path) {
                // Чтение по сети может ждать полминуты: просмотр появится, когда файл ответит.
                let (e, tx, wake) = (e.clone(), self.tx.clone(), self.wake.clone());
                std::thread::spawn(move || {
                    let pv = make_preview(&e);
                    let _ = tx.send(Msg::Preview(e.path, e.modified, Box::new(pv)));
                    wake();
                });
                Preview::Nothing
            } else {
                make_preview(e)
            };
            self.preview_cache = Some((e.path.clone(), e.modified, pv));
        }
        &self.preview_cache.as_ref().unwrap().2
    }

    pub fn sync_settings(&mut self) {
        // Окно, открытое для конкретной папки (двойной щелчок по папке, «Открыть в Kometa»),
        // не перезаписывает сохранённые вкладки основного окна.
        if !self.opened_for_path {
            self.settings.tabs = self.tabs.iter().map(|t| t.path.clone()).collect();
            self.settings.active_tab = self.active;
            self.settings.panes = self.panes();
        }
        if self.store.sync(&mut self.settings) {
            keys::publish(&self.settings.keys);
            self.wake.as_ref()();
        }
    }
}

/// Оставляет папки, в имени которых есть `q`, и их родителей.
fn filter_tree(out: &mut Vec<TreeRow>, q: &str) {
    let mut keep = vec![false; out.len()];
    // Глубина последней оставленной строки: выше по списку ищем её родителей.
    let mut need = usize::MAX;
    for i in (0..out.len()).rev() {
        let hit = out[i].drive.is_none() && out[i].name.to_lowercase().contains(q);
        if hit || (need != usize::MAX && out[i].depth < need) {
            keep[i] = true;
            need = out[i].depth;
        }
        if need == 0 {
            need = usize::MAX;
        }
    }
    let mut k = keep.into_iter();
    out.retain(|_| k.next().unwrap());
}

/// Убирает исходные файлы в корзину, если всё прошло без потерь и корзина у диска есть.
fn to_bin(paths: &[PathBuf], progress: &SharedProgress) -> bool {
    let why = if !progress.lock().unwrap().notes.is_empty() {
        "Исходные файлы оставлены на месте: обработано не всё".to_string()
    } else if !paths.iter().all(|p| platform::has_bin(p)) {
        "Исходные файлы оставлены на месте: на этом диске нет корзины".into()
    } else {
        match ops::move_to_trash(paths) {
            Ok(()) => return true,
            Err(e) => format!("Исходные файлы оставлены на месте. {e}"),
        }
    };
    progress.lock().unwrap().notes.push(why);
    false
}

fn describe(sources: &[PathBuf]) -> String {
    if sources.len() == 1 {
        format!("«{}»", sources[0].file_name().map(|s| s.to_string_lossy()).unwrap_or_default())
    } else {
        plural(sources.len(), "элемента", "элементов", "элементов")
    }
}

fn make_preview(e: &Entry) -> Preview {
    use crate::fs_model::FileKind;
    if e.is_dir {
        let mut count = 0;
        let mut truncated = false;
        if let Ok(rd) = std::fs::read_dir(&e.path) {
            for _ in rd {
                count += 1;
                if count >= 5000 {
                    truncated = true;
                    break;
                }
            }
        }
        return Preview::Folder { count, truncated };
    }
    if e.cloud {
        return Preview::Nothing;
    }
    if e.kind == FileKind::Image
        && let Ok((w, h)) = image::image_dimensions(&e.path)
    {
        return Preview::Image { w, h };
    }
    let textual = matches!(e.kind, FileKind::Text | FileKind::Code) || e.ext == "csv";
    if textual
        && e.size <= 50 << 20
        && let Ok(mut f) = std::fs::File::open(&e.path)
    {
        use std::io::Read;
        let md = crate::markdown::EXT.contains(&e.ext.as_str());
        let (bytes, lines) = if md { (1 << 20, usize::MAX) } else { (256 << 10, 4000) };
        let mut buf = Vec::new();
        let _ = f.by_ref().take(bytes).read_to_end(&mut buf);
        let wide = buf.starts_with(&[0xFF, 0xFE]) || buf.starts_with(&[0xFE, 0xFF]);
        if wide || !buf.contains(&0) {
            let mut cut = e.size > buf.len() as u64;
            let s = crate::insides::decode(&buf);
            let s = s.trim_start_matches('\u{feff}');
            if md {
                let doc = crate::markdown::parse(s);
                return Preview::Markdown(s.into(), Arc::new(doc), cut);
            }
            let mut it = s.lines();
            let t = it.by_ref().take(lines).collect::<Vec<_>>().join("\n");
            cut |= it.next().is_some();
            return Preview::Text(t.into(), cut);
        }
    }
    Preview::Nothing
}

/// Условный адрес полки для перетаскивания.
pub const SHELF: &str = "::shelf";

/// Папка есть. Сетевую не проверяем: ответа можно ждать десятки секунд, а чтение и так идёт в фоне.
fn reachable(p: &Path) -> bool {
    p.as_os_str().is_empty() || p.as_os_str() == search::BIN || platform::is_remote(p) || p.is_dir() || archive::split_virtual(p).is_some()
}

pub fn normalize(p: PathBuf) -> PathBuf {
    if p.as_os_str().is_empty() {
        return p;
    }
    let s = p.to_string_lossy();
    if s.len() == 2 && s.ends_with(':') {
        return PathBuf::from(format!("{s}\\"));
    }
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Автомасштаб по размеру экрана в логических точках (уже с учётом масштаба Windows):
/// маленьким экранам — компактнее, большим — крупнее.
pub fn auto_zoom(w: f32, h: f32) -> f32 {
    let z: f32 = if h <= 740.0 || w <= 1300.0 {
        0.85
    } else if h <= 820.0 {
        0.9
    } else if h <= 920.0 {
        0.95
    } else if h >= 1400.0 && w >= 2400.0 {
        1.1
    } else {
        1.0
    };
    z.clamp(0.8, 1.5)
}

/// Быстрое сравнение путей без обращения к диску (на Windows — без учёта регистра).
pub fn same_path_text(a: &Path, b: &Path) -> bool {
    path_key(a) == path_key(b)
}

/// Путь для сравнения: без черты на конце, в Windows — без различия регистра.
fn path_key(p: &Path) -> String {
    let s = p.to_string_lossy().trim_end_matches(['\\', '/']).to_string();
    if cfg!(windows) { s.to_lowercase() } else { s }
}

/// Новый путь, если переехал сам элемент или папка над ним.
fn rebased(p: &Path, moved: &HashMap<String, &PathBuf>) -> Option<PathBuf> {
    p.ancestors().find_map(|a| {
        let to = moved.get(&path_key(a))?;
        let rest = p.strip_prefix(a).ok()?;
        Some(if rest.as_os_str().is_empty() { to.to_path_buf() } else { to.join(rest) })
    })
}

fn same_dir(a: &Path, b: &Path) -> bool {
    // Сеть не спрашиваем: сравнение идёт в потоке окна, а без связи ответа ждать полминуты.
    if same_path_text(a, b) || platform::is_remote(a) || platform::is_remote(b) {
        return same_path_text(a, b);
    }
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

pub fn same_volume(a: &Path, b: &Path) -> bool {
    let root = |p: &Path| -> String { p.components().next().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).unwrap_or_default() };
    root(a) == root(b)
}

/// Путь из скопированного текста: одна строка, полный путь, и такое место есть.
fn typed_path(text: &str) -> Option<PathBuf> {
    if text.trim().is_empty() || text.trim().lines().count() != 1 {
        return None;
    }
    let p = crate::fs_model::expand_user_path(text);
    (p.is_absolute() && (platform::is_remote(&p) || p.exists() || archive::split_virtual(&p).is_some())).then_some(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_path_takes_only_real_full_paths() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("папка с пробелом");
        std::fs::create_dir(&dir).unwrap();
        assert_eq!(typed_path(&format!(" \"{}\"\r\n", dir.display())), Some(dir.clone()));
        assert_eq!(typed_path(&dir.join("нет").display().to_string()), None);
        assert_eq!(typed_path(&format!("{0}\n{0}", dir.display())), None);
        assert!(typed_path("просто текст").is_none() && typed_path("  ").is_none());
    }

    #[test]
    fn tree_filter_keeps_parents() {
        let p = Path::new("/");
        let row = |depth, name| TreeRow { depth, name, path: p, open: true, has_children: None, drive: (depth == 0).then_some(0) };
        let mut v = vec![
            row(0, ""),
            row(1, "Users"),
            row(2, "demo"),
            row(3, "Отчёты"),
            row(2, "Public"),
            row(1, "Windows"),
            row(0, ""),
            row(1, "архив отчётов"),
            row(0, ""),
            row(1, "Игры"),
        ];
        filter_tree(&mut v, "отчёт");
        let names: Vec<&str> = v.iter().map(|r| r.name).collect();
        assert_eq!(names, ["", "Users", "demo", "Отчёты", "", "архив отчётов"]);
    }
    use crate::fs_model::FileKind;

    fn tab_with(names: &[(&str, FileKind)]) -> Tab {
        let mut t = Tab::new(1, PathBuf::from("/x"));
        for (n, k) in names {
            t.entries.push(Entry {
                from: None,
                name: n.to_string(),
                name_lc: n.to_lowercase(),
                path: PathBuf::from(format!("/x/{n}")),
                is_dir: *k == FileKind::Folder,
                size: 10,
                modified: None,
                created: None,
                hidden: n.starts_with('.'),
                is_link: false,
                cloud: false,
                attrs: 0,
                ext: "txt".into(),
                kind: *k,
            });
        }
        t.rebuild(false, SortSpec::default());
        t
    }

    #[test]
    fn selection_ranges() {
        let mut t =
            tab_with(&[("a", FileKind::Text), ("b", FileKind::Text), ("c", FileKind::Text), ("d", FileKind::Text), ("e", FileKind::Text)]);
        t.select_only(PathBuf::from("/x/b"));
        t.select_range(3, false);
        assert_eq!(t.selected_paths(), ["/x/b", "/x/c", "/x/d"].map(PathBuf::from));
        t.toggle(PathBuf::from("/x/c"));
        assert_eq!(t.selection_stats(), (2, 20));
        t.select_all();
        assert_eq!(t.selected.len(), 5);
    }

    #[test]
    fn filter_hidden_and_categories() {
        let mut t = tab_with(&[
            ("report.txt", FileKind::Text),
            (".hidden", FileKind::Text),
            ("photo.png", FileKind::Image),
            ("Report2.txt", FileKind::Text),
            ("dir", FileKind::Folder),
        ]);
        assert_eq!(t.view.len(), 4);
        t.filter = "REPORT".into();
        t.rebuild(false, SortSpec::default());
        assert_eq!(t.view.len(), 2);
        t.filter.clear();
        t.cat = Cat::Images;
        t.rebuild(false, SortSpec::default());
        assert_eq!(t.view.len(), 1);
        let counts = t.cat_counts(false);
        assert_eq!(counts[&Cat::All], 4);
        assert_eq!(counts[&Cat::Docs], 2);
        assert_eq!(counts[&Cat::Folders], 1);
        let v0 = t.view_version;
        t.rebuild(true, SortSpec::default());
        assert!(t.view_version > v0);
    }

    #[test]
    fn normalize_paths() {
        assert_eq!(normalize(PathBuf::from("/a/b/../c/./d")), PathBuf::from("/a/c/d"));
        assert_eq!(normalize(PathBuf::new()), PathBuf::new());
        #[cfg(windows)]
        assert_eq!(normalize(PathBuf::from("C:")), PathBuf::from("C:\\"));
    }

    #[test]
    fn volumes() {
        assert!(same_volume(Path::new("/a/b"), Path::new("/c")));
        #[cfg(windows)]
        {
            assert!(same_volume(Path::new(r"C:\a"), Path::new(r"c:\b")));
            assert!(!same_volume(Path::new(r"C:\a"), Path::new(r"D:\b")));
        }
    }

    #[test]
    fn settings_defaults() {
        let s = Settings::default();
        assert_eq!(s.zoom, 1.0);
        assert!(s.animations);
        // Четыре стандартные метки — папки в «Документы\\Метки».
        assert_eq!(s.labels.len(), 4);
        assert!(s.labels.iter().all(|l| l.path.parent().and_then(|p| p.file_name()).is_some_and(|n| n == "Метки")));
        assert_eq!(s.labels[0].title(), "Важно");
        assert_eq!(label_color(8), label_color(0));
    }

    #[test]
    fn old_settings_with_tags_still_load() {
        // Настройки версии 2.0 с полем `tags` читаются без ошибок, метки получают значения по умолчанию.
        let json = r#"{"theme":"Dark","zoom":1.25,"tags":{"C:/x.txt":1}}"#;
        let s: Settings = serde_json::from_str(json).unwrap();
        assert_eq!(s.zoom, 1.25);
        assert_eq!(s.labels.len(), 4);
    }

    #[test]
    fn drop_modes() {
        use egui::Modifiers;
        assert_eq!(DropMode::from_modifiers(Modifiers::NONE), DropMode::Auto);
        assert_eq!(DropMode::from_modifiers(Modifiers::SHIFT), DropMode::Move);
        assert_eq!(DropMode::from_modifiers(Modifiers::COMMAND), DropMode::Copy);
        assert_eq!(DropMode::from_modifiers(Modifiers::COMMAND | Modifiers::SHIFT), DropMode::Copy);
        let (a, b) = (Path::new("/tmp/a"), Path::new("/tmp/b"));
        assert!(!DropMode::Copy.is_move(a, b));
        assert!(DropMode::Move.is_move(a, b));
        assert_eq!(DropMode::Auto.is_move(a, b), same_volume(a, b));
    }

    #[test]
    fn auto_zoom_by_screen() {
        // 1920×1080 при 150 % в Windows → 1280×720 точек: компактнее.
        assert_eq!(auto_zoom(1280.0, 720.0), 0.85);
        // 1366×768 при 100 %.
        assert_eq!(auto_zoom(1366.0, 768.0), 0.9);
        // 1920×1080 при 125 % → 1536×864.
        assert_eq!(auto_zoom(1536.0, 864.0), 0.95);
        // 1920×1080 при 100 %.
        assert_eq!(auto_zoom(1920.0, 1080.0), 1.0);
        // 2560×1440 при 100 %.
        assert_eq!(auto_zoom(2560.0, 1440.0), 1.1);
    }

    #[test]
    fn path_text_compare() {
        assert!(same_path_text(Path::new("/a/b/"), Path::new("/a/b")));
        assert!(!same_path_text(Path::new("/a/b"), Path::new("/a/bc")));
        if cfg!(windows) {
            assert!(same_path_text(Path::new(r"C:\Users\X"), Path::new(r"c:\users\x\")));
        }
    }

    #[test]
    fn speed_and_time_left() {
        let mut m = Meter::default();
        let t = Instant::now();
        let at = |ms: u64| t + Duration::from_millis(ms);
        assert_eq!(m.tick(0, false, at(0)), None);
        assert_eq!(m.tick(500, false, at(100)), None, "слишком рано для замера");
        assert_eq!(m.tick(1000, false, at(1000)), Some(1000.0));
        assert_eq!(m.tick(1000, true, at(5000)), None);
        // Время на паузе скорость не портит.
        assert_eq!(m.tick(1000, false, at(9000)), Some(1000.0));
        let v = m.tick(3000, false, at(10_000)).unwrap();
        assert!((v - 1300.0).abs() < 1.0);
        for (b, s) in [(10, "осталось 10 с"), (130, "осталось 2 мин 10 с"), (1200, "осталось 20 мин"), (7300, "осталось 2 ч 1 мин")]
        {
            assert_eq!(time_left(b, 1.0), s);
        }
    }

    #[test]
    fn moved_folder_takes_its_paths_along() {
        let (a, b) = (PathBuf::from("/d/old"), PathBuf::from("/e/new"));
        let map = HashMap::from([(path_key(&a), &b)]);
        assert_eq!(rebased(Path::new("/d/old"), &map), Some(b.clone()));
        assert_eq!(rebased(Path::new("/d/old/x/y.txt"), &map), Some(PathBuf::from("/e/new/x/y.txt")));
        assert_eq!(rebased(Path::new("/d/older"), &map), None);
        assert_eq!(rebased(Path::new("/d"), &map), None);
    }
}

#[cfg(test)]
mod interface_tests {
    use super::*;
    use crate::look::{Density, Interface};
    #[test]
    fn old_settings_and_separate_profiles_survive_reopen() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().to_path_buf();
        std::fs::write(dir.join("settings.json"), r#"{"look":{"font":"Georgia","round":0.65,"hidden":["side"]},"theme":"Light"}"#).unwrap();
        let (mut store, mut s, note) = crate::store::Store::open(dir.clone(), None);
        assert!(note.is_none());
        let original = s.look.clone();
        assert_eq!(original.interface, Interface::Personal);
        assert_eq!(original.font, "Georgia");
        for (i, mode) in Interface::MODES.into_iter().enumerate() {
            s.switch_interface(mode);
            assert_eq!(s.look.interface, mode);
            s.look.round = 0.25 + i as f32 * 0.5;
            store.sync(&mut s);
            let (_, loaded, note) = crate::store::Store::open(dir.clone(), None);
            assert!(note.is_none());
            assert_eq!(loaded.look, s.look);
            s = loaded;
        }
        for (i, mode) in Interface::MODES.into_iter().enumerate() {
            s.switch_interface(mode);
            assert_eq!(s.look.round, 0.25 + i as f32 * 0.5);
        }
        s.switch_interface(Interface::Personal);
        assert_eq!(s.look, original);
        assert_eq!(s.theme, ThemeChoice::Light);
    }
    #[test]
    fn presets_differ_in_layout() {
        let [f, m, p] = Interface::MODES.map(Interface::initial);
        assert!(f.shown("cards") && f.shown("chips"));
        assert!(!m.shown("cards") && !m.shown("chips"));
        assert_eq!(m.density, Density::Compact);
        assert!(p.shown("chips") && !p.shown("cards"));
        for l in [f, m, p] {
            for dark in [true, false] {
                let pal = Palette::build(dark, &l, None);
                assert_ne!(pal.content, pal.text);
            }
        }
    }
}

#[cfg(all(test, debug_assertions))]
#[test]
#[ignore = "requires a dedicated fixture with Data100000"]
fn navigation_500_cycles() {
    let root = PathBuf::from(std::env::var_os("STRIZH_NAV_FIXTURE").unwrap());
    assert!(root.is_absolute());
    let big = root.join("Data100000");
    assert!(big.is_dir());
    let profile = tempfile::tempdir().unwrap();
    if std::env::var_os("STRIZH_NAV_CHILD").is_none() {
        std::fs::write(profile.path().join("settings.json"), r#"{"welcomed":true,"instant":false,"update_check":false}"#).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "app::navigation_500_cycles", "--nocapture"])
            .env("STRIZH_TEST_PROFILE", profile.path())
            .env("STRIZH_NAV_CHILD", "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    assert!(std::env::var_os("STRIZH_TEST_PROFILE").is_some());
    let cc = eframe::CreationContext::_new_kittest(egui::Context::default());
    let start = Instant::now();
    let mut app = App::new(&cc, Some(root.clone()), true);
    let ready = |app: &mut App, p: &Path| {
        let t = Instant::now();
        while app.tab().loading_since.is_some() {
            app.process_messages();
            assert!(t.elapsed().as_secs() < 60);
            if app.tab().loading_since.is_some() {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        let tab = app.tab();
        assert_eq!(tab.path, p);
        assert!(tab.error.is_none());
        assert_eq!(tab.view.len(), tab.cat_counts(false)[&Cat::All]);
        if p == big {
            assert_eq!(tab.entries.len(), 100000);
            assert_eq!(tab.view.len(), 100000);
            assert!(tab.selected.is_empty());
            assert!(tab.fwd.is_empty());
            assert_eq!(tab.back.last(), Some(&root));
        }
    };
    ready(&mut app, &root);
    println!("START {} {}", std::process::id(), start.elapsed().as_micros());
    app.navigate(big.clone(), true);
    ready(&mut app, &big);
    let order = app.tab().view.clone();
    for i in 1..=500 {
        let t = Instant::now();
        app.go_back();
        let dispatch = t.elapsed().as_micros();
        ready(&mut app, &root);
        assert!(app.tab().selected.contains(&big));
        assert_eq!(app.tab().fwd.last(), Some(&big));
        let back = t.elapsed().as_micros();
        let t = Instant::now();
        app.go_forward();
        let send = t.elapsed().as_micros();
        ready(&mut app, &big);
        let forward = t.elapsed().as_micros();
        assert_eq!(app.tab().view, order);
        println!("CYCLE {i} {dispatch} {back} {send} {forward}");
    }
    app.go_back();
    ready(&mut app, &root);
    std::thread::sleep(std::time::Duration::from_secs(3));
}

#[cfg(all(test, debug_assertions))]
#[test]
#[ignore = "requires STRIZH_NAV_FIXTURE and a temporary profile"]
fn frame_probe() {
    let dir = tempfile::tempdir().unwrap();
    if std::env::var_os("STRIZH_FRAME_CHILD").is_none() {
        std::fs::write(dir.path().join("settings.json"), r#"{"welcomed":true,"instant":false,"update_check":false}"#).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "app::frame_probe", "--nocapture"])
            .env("STRIZH_TEST_PROFILE", dir.path())
            .env("STRIZH_FRAME_CHILD", "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    assert!(std::env::var_os("STRIZH_TEST_PROFILE").is_some());
    let scenario = std::env::var("STRIZH_PROBE").unwrap_or_default();
    let (folder, n, frames) = match scenario.as_str() {
        "photos" => ("Photos2048", 2048, 300),
        "large" => ("Data100000", 100000, 300),
        _ => ("Data100", 100, 61),
    };
    let root = PathBuf::from(std::env::var_os("STRIZH_NAV_FIXTURE").unwrap()).join(folder);
    assert!(root.is_dir());
    let start = Instant::now();
    let ctx = egui::Context::default();
    let cc = eframe::CreationContext::_new_kittest(ctx.clone());
    let mut app = App::new(&cc, Some(root), true);
    crate::anim::set_reduced(false);
    while app.tab().loading_since.is_some() {
        app.process_messages();
        assert!(start.elapsed().as_secs() < 30);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(app.tab().entries.len(), n);
    let list = start.elapsed().as_micros();
    let mut first = 0;
    let mut times = vec![];
    let mut uploaded = 0usize;
    for frame in 0..frames {
        let t = Instant::now();
        let stress = frames == 300;
        if stress {
            if frame % 100 == 0 {
                app.settings.look = crate::look::Interface::MODES[frame / 100].initial();
                app.settings.sort.grouped = false;
            }
            app.settings.view = if scenario == "photos" {
                ViewMode::Gallery
            } else {
                [ViewMode::Details, ViewMode::List, ViewMode::Cards, ViewMode::Tiles, ViewMode::Gallery][frame / 20 % 5]
            };
            let y = app.tab().layout.height * (frame % 20) as f32 / 20.;
            app.tab_mut().scroll_req = Some(y);
        }
        let w = if stress { [960., 1320., 1600., 1920.][frame % 4] } else { 1320. };
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w, if stress { w * 0.625 } else { 840. }))),
            ..Default::default()
        };
        if stress {
            input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some([1., 1.25, 1.5][frame / 100]);
        }
        let mut result = ctx.run_ui(input, |ui| {
            app.process_messages();
            app.apply_theme(&ctx);
            app.thumbs.get_mut().poll(&ctx);
            app.draw(ui);
        });
        uploaded += result.textures_delta.set.iter().filter(|(id, _)| **id != egui::TextureId::default()).count();
        result.textures_delta.clear();
        if frame == 0 {
            app.measure();
        }
        assert_eq!(app.tab().view.len(), n);
        let primitives = ctx.tessellate(result.shapes, result.pixels_per_point);
        assert!(!primitives.is_empty());
        if frame == 0 {
            first = start.elapsed().as_micros();
        } else {
            times.push(t.elapsed().as_micros());
        }
    }
    if scenario == "photos" {
        assert!(uploaded > 100);
    }
    println!("PROBE {folder} {frames} {uploaded} {}", std::process::id());
    times.sort_unstable();
    println!(
        "FRAME {} {} {} {} {}",
        list,
        first,
        times[(times.len() - 1) / 2],
        times[(times.len() * 95).div_ceil(100) - 1],
        times.iter().sum::<u128>()
    );
}
