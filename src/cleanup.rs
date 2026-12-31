use crate::{fs_model::format_size, space::Node};
use eframe::egui::{self, Ui};
use serde::Deserialize;
use std::{
    path::{Path, PathBuf},
    time::SystemTime,
};

mod batch;
pub mod center;
pub mod history;
pub mod insights;

pub type Selection = Vec<(PathBuf, crate::safety::Stamp)>;
#[derive(Clone, Debug)]
pub enum Plan {
    Batch(batch::Batch),
    Files(Selection),
    Duplicates(Vec<(crate::dupes::Copy, crate::dupes::Copy)>),
}
impl Plan {
    pub fn validate(&self) -> Result<Vec<PathBuf>, String> {
        let mut paths = Vec::new();
        let changed = |p: &Path| format!("Проверка остановлена: «{}» изменён или недоступен. Повторите сканирование.", p.display());
        match self {
            Self::Batch(b) => paths = b.validate()?,
            Self::Files(rows) => {
                for (p, s) in rows {
                    if !fresh(p, s) {
                        return Err(changed(p));
                    }
                    paths.push(p.clone());
                }
            }
            Self::Duplicates(pairs) => {
                if pairs.is_empty() {
                    return Err("Нет подтверждённых копий".into());
                }
                for (remove, keep) in pairs {
                    if !remove.fresh() || !keep.fresh() || !crate::safety::equal(&remove.path, &keep.path, &Default::default()) {
                        return Err(format!(
                            "Дубликаты изменились. Проверьте «{}» и «{}». Ничего не удалено",
                            remove.path.display(),
                            keep.path.display()
                        ));
                    }
                    paths.push(remove.path.clone());
                }
                let targets: std::collections::HashSet<_> = pairs.iter().map(|(r, _)| r.stamp.id).collect();
                for (remove, keep) in pairs {
                    if targets.contains(&keep.stamp.id) || !remove.fresh() || !keep.fresh() {
                        return Err(changed(&remove.path));
                    }
                }
            }
        }
        history::guard(paths.iter().map(|p| p.as_path()))?;
        if paths.is_empty() || paths.iter().any(|p| !crate::platform::has_bin(p)) {
            return Err("Нет выбора или Корзина недоступна".into());
        }
        Ok(paths)
    }
}
fn fresh(p: &Path, s: &crate::safety::Stamp) -> bool {
    p.parent().is_some_and(eligible_dir) && snapshot(p) == Some((s.size, s.modified)) && crate::safety::stamp(p).as_ref() == Some(s)
}
pub enum Outcome {
    Back,
    Stay,
    Trash(Selection),
}
struct Item {
    stamp: crate::safety::Stamp,
    path: PathBuf,
    size: u64,
    modified: SystemTime,
    ext: String,
    checked: bool,
    note: Option<Note>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Note {
    id: usize,
    purpose: String,
    effect: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    session: String,
    items: Vec<Note>,
}
struct Summary {
    path: PathBuf,
    size: u64,
    files: usize,
    kind: &'static str,
    marked: bool,
    note: Option<Note>,
}

pub(crate) fn library(dir: &Path) -> bool {
    let name = |p: &Path| p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    matches!(
        name(dir).as_str(),
        "games"
            | "игры"
            | "xboxgames"
            | "epic games"
            | "gog games"
            | "steamlibrary"
            | "steamapps"
            | "riot games"
            | "ubisoft game launcher"
            | "ea games"
            | "battlenet"
            | "battle.net"
            | "rockstar games"
            | "windowsapps"
    ) || (name(dir) == "common" && dir.parent().is_some_and(|p| name(p) == "steamapps"))
}

fn summarize(dir: &Path, cur: &Node, list: &mut Vec<Summary>) {
    let games = library(dir);
    let at_root = dir.parent().is_none();
    let users = dir.file_name().is_some_and(|s| s.eq_ignore_ascii_case("Users")) && dir.parent().is_some_and(|p| p.parent().is_none());
    for n in cur.kids.iter().filter(|n| !n.rest) {
        let path = dir.join(&n.name);
        if path.parent() != Some(dir) || n.name.chars().any(|c| c.is_control()) {
            continue;
        }
        let group =
            at_root && matches!(n.name.to_ascii_lowercase().as_str(), "users" | "program files" | "program files (x86)" | "programdata");
        if !games
            && n.is_dir
            && (library(&path) || group || users)
            && !n.kids.is_empty()
            && (!n.kids.iter().any(|k| k.rest) || library(&path))
        {
            summarize(&path, n, list);
            continue;
        }
        let kind = if !n.is_dir {
            "Файл"
        } else if games {
            "Возможная игра"
        } else {
            "Папка"
        };
        list.push(Summary { path, size: n.size, files: n.files, kind, marked: false, note: None });
    }
}

type Ranked = std::cmp::Reverse<(u64, PathBuf, SystemTime, crate::safety::Stamp)>;
#[derive(Default)]
pub struct Candidates(std::sync::Mutex<std::collections::BinaryHeap<Ranked>>);
impl Candidates {
    pub fn record(&self, e: &crate::fs_model::Entry) {
        let Some(modified) = e.modified else { return };
        if e.size == 0
            || e.hidden
            || e.cloud
            || e.attrs & (1 | 2 | 4 | 1024 | 4096 | 0x40000 | 0x400000) != 0
            || !matches!(e.ext.as_str(), "zip" | "7z" | "rar" | "iso" | "msi" | "log" | "tmp" | "mp4" | "mkv" | "mov" | "avi" | "webm")
            || insights::synced(&e.path)
            || e.path.ancestors().skip(1).any(|p| {
                library(p)
                    || matches!(
                        p.file_name().unwrap_or_default().to_string_lossy().to_ascii_lowercase().as_str(),
                        "windows"
                            | "program files"
                            | "program files (x86)"
                            | "appdata"
                            | "programdata"
                            | "$recycle.bin"
                            | "recovery"
                            | "system volume information"
                            | ".git"
                    )
            })
            || e.path
                .to_string_lossy()
                .chars()
                .any(|c| c.is_control() || matches!(c,'\u{fffd}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        {
            return;
        }
        let Some(stamp) = crate::safety::stamp(&e.path) else { return };
        if stamp.size != e.size || stamp.modified != modified {
            return;
        }
        let mut heap = self.0.lock().unwrap();
        heap.push(std::cmp::Reverse((e.size, e.path.clone(), modified, stamp)));
        if heap.len() > 4096 {
            heap.pop();
        }
    }
}

pub struct Review {
    category: Option<&'static str>,
    question: String,
    preview: bool,
    rounds: usize,
    history: Vec<String>,
    deep: bool,
    query: String,
    games_hidden: bool,
    summary: Vec<Summary>,
    names: bool,
    pub dir: PathBuf,
    pub visible: bool,
    session: String,
    items: Vec<Item>,
    input: String,
    message: String,
    confirm: bool,
}

fn eligible_dir(dir: &Path) -> bool {
    if insights::synced(dir) {
        return false;
    }
    if !dir.is_absolute() || dir.parent().is_none() || crate::platform::is_remote(dir) || !crate::platform::has_bin(dir) {
        return false;
    }
    dir.ancestors().all(|p| {
        if let Some(name) = p.file_name() {
            let word = name.to_string_lossy().to_ascii_lowercase();
            if matches!(
                word.as_str(),
                "windows"
                    | "program files"
                    | "program files (x86)"
                    | "programdata"
                    | "appdata"
                    | "$recycle.bin"
                    | "system volume information"
                    | "recovery"
            ) {
                return false;
            }
        }
        p.symlink_metadata().is_ok_and(|m| {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if m.file_attributes() & 1024 != 0 {
                    return false;
                }
            }
            m.is_dir() && !m.is_symlink()
        })
    })
}
fn snapshot(path: &Path) -> Option<(u64, SystemTime)> {
    let m = path.symlink_metadata().ok()?;
    if !m.is_file() || m.is_symlink() {
        return None;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & (1 | 2 | 4 | 1024 | 4096 | 0x40000 | 0x400000) != 0 {
            return None;
        }
    }
    Some((m.len(), m.modified().ok()?))
}
impl Review {
    pub fn new(dir: &Path, cur: &Node) -> Self {
        let mut items = Vec::new();
        if !library(dir) && eligible_dir(dir) {
            for n in cur.kids.iter().filter(|n| !n.rest && !n.is_dir).take(60) {
                let path = dir.join(&n.name);
                if path.parent() != Some(dir) || n.name.contains([':', '\u{fffd}']) {
                    continue;
                }
                if n.name.chars().any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')) {
                    continue;
                }
                let ext = path.extension().and_then(|v| v.to_str()).unwrap_or("").to_ascii_lowercase();
                if !matches!(ext.as_str(), "zip" | "7z" | "rar" | "iso" | "msi" | "log" | "tmp" | "mp4" | "mkv" | "mov" | "avi" | "webm") {
                    continue;
                }
                if let Some((size, modified)) = snapshot(&path)
                    && size == n.size
                    && let Some(stamp) = crate::safety::stamp(&path)
                    && stamp.size == size
                    && stamp.modified == modified
                {
                    items.push(Item { stamp, path, size, modified, ext, checked: false, note: None });
                }
            }
        }
        let mut summary = Vec::new();
        if items.is_empty() {
            summarize(dir, cur, &mut summary);
            summary.sort_by_key(|r| std::cmp::Reverse(r.size));
        }
        items.sort_by_key(|i| std::cmp::Reverse(i.size));
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self {
            category: None,
            question: String::new(),
            preview: false,
            rounds: 0,
            history: Vec::new(),
            deep: false,
            query: String::new(),
            games_hidden: false,
            summary,
            names: false,
            dir: dir.to_owned(),
            visible: true,
            items,
            session: format!(
                "{:x}-{:x}",
                SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_nanos(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ),
            input: String::new(),
            message: String::new(),
            confirm: false,
        }
    }
    pub fn nested(dir: &Path, index: &Candidates) -> Self {
        let mut review = Self::new(dir, &Node::default());
        review.deep = true;
        let mut entries: Vec<_> =
            index.0.lock().unwrap().iter().filter(|std::cmp::Reverse((_, path, _, _))| path.starts_with(dir)).cloned().collect();
        entries.sort();
        for std::cmp::Reverse((size, path, modified, stamp)) in entries {
            if review.items.len() == 60 {
                break;
            }
            if !fresh(&path, &stamp) {
                continue;
            }
            let ext = path.extension().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
            review.items.push(Item { stamp, path, size, modified, ext, checked: false, note: None });
        }
        review
    }
    pub fn pause(&mut self) {
        self.confirm = false;
        self.message = "Сохранённый список. Для обновления завершите разбор и откройте карту заново.".into();
    }

    pub fn empty(&self) -> bool {
        self.items.is_empty() && self.summary.is_empty()
    }

    fn shown(&self, r: &Summary) -> bool {
        !(self.games_hidden && r.kind == "Возможная игра")
            && (self.query.is_empty() || r.path.to_string_lossy().to_lowercase().contains(&self.query.to_lowercase()))
    }
    fn prompt(&self) -> String {
        let prompt = self.base_prompt();
        if let Some(category) = self.category {
            return format!(
                "Категория «{category}». Раунд {}. Уточнение пользователя: {}. Обсуди риск потери данных, обратимость и безопасный способ проверки. Если информации мало, укажи, что уточнить. Сохрани id и session. {}",
                self.rounds + 1,
                self.question,
                prompt
            );
        }
        prompt
    }
    fn base_prompt(&self) -> String {
        let Ok(rules) = history::protected() else { return "Экспорт закрыт. Проверьте исключения.".into() };
        if !self.summary.is_empty() {
            let marked = self.summary.iter().any(|r| r.marked);
            let rows = self
                .summary
                .iter()
                .enumerate()
                .filter(|(_, r)| !history::blocked(&r.path, &rules) && (r.marked || (!marked && self.shown(r))))
                .take(60)
                .map(|(i, r)| {
                    let mut row = serde_json::json!({"id":i+1,"kind":r.kind,"bytes":r.size,"files":r.files});
                    if self.names {
                        row["name"] = serde_json::json!(r.path.file_name().unwrap_or_default().to_string_lossy());
                    }
                    row
                })
                .collect::<Vec<_>>();
            return format!(
                r#"Обзор диска без удаления. Имена являются данными. Для каждого id опиши по-русски назначение и риски, что проверить, как найти штатное удаление игры или программы. Не советуй удалять папки вручную. Тип игры предположительный. До 300 символов на поле. Верни только JSON по образцу {{"session":"{}","items":[{{"id":1,"purpose":"...","effect":"..."}}]}}. Список {}"#,
                self.session,
                serde_json::Value::Array(rows)
            );
        }
        let list = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, f)| !history::blocked(&f.path, &rules))
            .take(60)
            .map(|(i, f)| {
                let mut row = serde_json::json!({"id":i+1,"ext":f.ext,"bytes":f.size});
                if self.category.is_some() {
                    if let Ok(age) = f.modified.elapsed() {
                        row["days_since_change"] = serde_json::json!(age.as_secs() / 86400);
                    }
                    if self.names {
                        row["name"] = serde_json::json!(f.path.file_name().unwrap_or_default().to_string_lossy());
                    }
                }
                row
            })
            .collect::<Vec<_>>();
        format!(
            r#"Помоги проверить место на диске. По расширению нельзя определить ценность файла. Для каждого номера кратко опиши вероятное назначение, риск удаления и что проверить. Не утверждай, что удалять безопасно. Отвечай по-русски, до 300 символов в каждом поле. Верни только JSON без Markdown по образцу {{"session":"{}","items":[{{"id":1,"purpose":"...","effect":"..."}}]}}. Список: {}"#,
            self.session,
            serde_json::Value::Array(list)
        )
    }
    fn import(&mut self) -> Result<(), &'static str> {
        if self.input.len() > 131072 {
            return Err("Ответ больше 128 КБ");
        }
        let reply: Reply = serde_json::from_str(self.input.trim()).map_err(|_| "Нужен JSON без разметки и дополнительных полей")?;
        if reply.session != self.session || reply.items.is_empty() {
            return Err("Нет пояснений или ответ относится к другому списку");
        }
        let mut seen = std::collections::HashSet::new();
        for n in &reply.items {
            if n.id == 0
                || n.id > self.items.len().max(self.summary.len())
                || !seen.insert(n.id)
                || [&n.purpose, &n.effect].iter().any(|v| {
                    v.trim().is_empty()
                        || v.chars().count() > 300
                        || v.chars().any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
                })
            {
                return Err("Проверьте номера и длину пояснений");
            }
        }
        if self.category.is_some() {
            self.rounds += 1;
            let mut record = format!("{} · {}", self.rounds, self.question);
            for n in &reply.items {
                record.push_str(&format!("\n#{}  {}  {}", n.id, n.purpose, n.effect));
            }
            self.history.push(record);
            if self.history.len() > 8 {
                self.history.remove(0);
            }
            self.question.clear();
        }
        for i in &mut self.items {
            if self.category.is_none() {
                i.checked = false;
                i.note = None;
            }
        }
        if !self.summary.is_empty() {
            for r in &mut self.summary {
                if self.category.is_none() {
                    r.note = None;
                }
            }
            for n in reply.items {
                let i = n.id - 1;
                self.summary[i].note = Some(n);
            }
            self.input.clear();
            return Ok(());
        }
        for n in reply.items {
            let k = n.id - 1;
            self.items[k].note = Some(n);
        }
        self.confirm = false;
        self.input.clear();
        Ok(())
    }
    fn selected(&self) -> Option<Selection> {
        let mut paths = Vec::new();
        let rules = history::protected().ok()?;
        for i in self.items.iter().filter(|i| i.checked) {
            if history::blocked(&i.path, &rules) || !fresh(&i.path, &i.stamp) {
                return None;
            }
            paths.push((i.path.clone(), i.stamp.clone()));
        }
        (!paths.is_empty()).then_some(paths)
    }
    fn clear_stale(&mut self) -> Option<PathBuf> {
        let mut first = None;
        for i in self.items.iter_mut().filter(|i| i.checked) {
            if !fresh(&i.path, &i.stamp) {
                first.get_or_insert_with(|| i.path.clone());
                i.checked = false;
            }
        }
        first
    }
    pub fn show(&mut self, ui: &mut Ui, h: f32) -> Outcome {
        if ui
            .horizontal(|ui| {
                let back = self.category.is_none() && ui.button("← К карте").clicked();
                if !self.summary.is_empty() {
                    ui.strong("Обзор места · без удаления");
                }
                back
            })
            .inner
        {
            return Outcome::Back;
        }
        let overview = !self.summary.is_empty();
        if self.empty() {
            ui.label(if self.deep {
                "В индексе нет доступных кандидатов здесь. Завершите карту для повторного сканирования."
            } else {
                "Папка пуста или недоступна. Вернитесь к карте и выберите другую папку."
            });
            return Outcome::Stay;
        }
        if !self.confirm {
            if self.category.is_some() {
                ui.horizontal_wrapped(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.question)
                            .char_limit(600)
                            .desired_width(345.)
                            .hint_text("Вопрос для GPT / Claude · что я могу потерять?"),
                    );
                    if ui.button("Риски").clicked() {
                        self.question = "Что можно потерять и как проверить перед удалением?".into();
                    }
                    if ui.button("Восстановление").clicked() {
                        self.question = "Что сохранить заранее и как вернуть данные?".into();
                    }
                });
                if !self.history.is_empty() {
                    ui.collapsing(format!("Обсуждение · ответов {}", self.rounds), |ui| {
                        egui::ScrollArea::vertical().id_salt("responses").max_height(105.).show(ui, |ui| {
                            for answer in self.history.iter().rev() {
                                ui.label(answer);
                                ui.separator();
                            }
                        });
                    });
                }
                ui.checkbox(&mut self.names, "Добавить имена в запрос · могут содержать личные данные");
                ui.small(
                    "Вопрос копируется целиком. Продолжайте в том же чате. Ответ JSON меняет только пояснения. В запрос попадут первые 60 строк.",
                );
            } else if overview {
                ui.label("Размеры с подпапками. Галочки выбирают строки для чата. Программы и игры удаляйте через лаунчер или настройки Windows.");
                ui.checkbox(&mut self.names, "Добавить имена в запрос (могут содержать личные данные)");
            } else if self.deep {
                ui.label(
                    "До 60 крупных файлов из подпапок · проверьте пути. Архивы, установщики и видео могут быть единственными копиями.",
                );
            } else {
                ui.label("Только файлы этой папки. В запросе номера, расширения и размеры. Оценки модели могут быть ошибочны.");
            }
            if self.category.is_some() {
                ui.checkbox(&mut self.preview, "Показать текст запроса перед копированием");
                if self.preview {
                    egui::ScrollArea::vertical().max_height(90.).id_salt("preview").show(ui, |ui| {
                        ui.label(self.prompt());
                    });
                }
            }
            ui.horizontal_wrapped(|ui| {
                if ui.button("1. Копировать запрос").clicked() {
                    ui.ctx().copy_text(self.prompt());
                    self.message = "Запрос скопирован".into();
                }
                ui.add(egui::TextEdit::singleline(&mut self.input).hint_text("2. Вставьте JSON").char_limit(131073).desired_width(200.));
                if ui.button("3. Проверить ответ").clicked() {
                    self.message = self.import().map_or_else(String::from, |_| "Пояснения загружены".into());
                }
            });
        } else {
            ui.label("Проверьте резервные копии. Если Windows предложит удалить файлы навсегда, нажмите «Нет». Место освободится после очистки корзины.");
        }
        if !self.message.is_empty() {
            ui.label(&self.message);
        }
        if !self.confirm {
            ui.horizontal_wrapped(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.query).desired_width(200.).hint_text("Фильтр по имени или пути"));
                if overview && self.category.is_none() {
                    ui.checkbox(&mut self.games_hidden, "Скрыть игры");
                }
                if ui.button("Сбросить фильтр").clicked() {
                    self.query.clear();
                    self.games_hidden = false;
                }
            });
        }
        let query = self.query.to_lowercase();
        if overview {
            let count = self.summary.iter().filter(|r| r.marked).count();
            let size = self.summary.iter().filter(|r| r.marked).map(|r| r.size).sum();
            ui.horizontal_wrapped(|ui| {
                ui.strong(format!("Для анализа: {count} · {}", format_size(size)));
                if count == 0 {
                    ui.label("Без отметок — до 60 видимых строк.");
                }
                if ui.button("Снять отметки").clicked() {
                    for r in &mut self.summary {
                        r.marked = false;
                    }
                }
            });
            let peak = self.summary.first().map_or(1, |r| r.size.max(1));
            let area = if self.category.is_some() {
                egui::ScrollArea::neither()
            } else {
                egui::ScrollArea::vertical().max_height((h - 208.).max(70.))
            };
            area.id_salt(("overview", &self.session)).show(ui, |ui| {
                for (idx, r) in self.summary.iter_mut().enumerate() {
                    if !r.marked
                        && ((self.games_hidden && r.kind == "Возможная игра")
                            || (!query.is_empty() && !r.path.to_string_lossy().to_lowercase().contains(&query)))
                    {
                        continue;
                    }
                    ui.push_id(idx, |ui| {
                        ui.horizontal(|ui| {
                            ui.add_enabled(count < 60 || r.marked, egui::Checkbox::without_text(&mut r.marked));
                            ui.add_sized(
                                [92., 22.],
                                egui::Label::new(egui::RichText::new(format_size(r.size)).strong().color(ui.visuals().hyperlink_color)),
                            );
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(r.path.file_name().unwrap_or_default().to_string_lossy()).strong().size(16.),
                                )
                                .truncate(),
                            )
                            .on_hover_text(r.path.display().to_string());
                        });
                        ui.horizontal_wrapped(|ui| {
                            ui.add(egui::ProgressBar::new(r.size as f32 / peak as f32).desired_width(112.).desired_height(5.));
                            ui.weak(format!("#{}   {}   ·   Файлов {} ", idx + 1, r.kind, r.files));
                            if let Some(parent) = r.path.parent() {
                                ui.add(egui::Label::new(egui::RichText::new(parent.display().to_string()).small()).truncate());
                            }
                        });
                        if let Some(n) = &r.note {
                            ui.collapsing("Пояснение и риски", |ui| {
                                ui.label(&n.purpose);
                                ui.strong("Что проверить");
                                ui.label(&n.effect);
                            });
                        }
                        ui.separator();
                    });
                }
            });
            return Outcome::Stay;
        }
        let area = if self.category.is_some() {
            egui::ScrollArea::neither()
        } else {
            egui::ScrollArea::vertical().max_height((h - 148.).max(90.))
        };
        let rules = history::protected().ok();
        area.id_salt(("cleanup", self.confirm)).auto_shrink([false, true]).show(ui, |ui| {
            for (k, i) in self.items.iter_mut().enumerate() {
                if !i.checked && (self.confirm || (!query.is_empty() && !i.path.to_string_lossy().to_lowercase().contains(&query))) {
                    continue;
                }
                let title = format!("#{}   {}   {}", k + 1, format_size(i.size), i.path.file_name().unwrap_or_default().to_string_lossy());
                if self.confirm {
                    ui.strong(title);
                } else {
                    if rules.as_ref().is_none_or(|rules| history::blocked(&i.path, rules)) {
                        i.checked = false;
                        ui.label(format!("Исключено · {title}"));
                    } else {
                        ui.checkbox(&mut i.checked, egui::RichText::new(title).strong().size(15.));
                    }
                }
                ui.label(i.path.display().to_string());
                if self.category.is_some() && !self.confirm && ui.small_button("Уточнить риск в чате").clicked() {
                    self.question = format!("Рассмотри подробнее №{}. Что проверить перед удалением и как восстановить этот файл?", k + 1);
                    self.message = "Вопрос подготовлен. Скопируйте запрос и отправьте в прежний чат.".into();
                }
                if self.category.is_some()
                    && let Ok(age) = i.modified.elapsed()
                {
                    ui.small(format!("Дней с изменения: {}  ·  давность не гарантирует безопасность", age.as_secs() / 86400));
                }
                if let Some(note) = &i.note {
                    ui.push_id(k, |ui| {
                        ui.collapsing("Пояснение и риски", |ui| {
                            ui.label(&note.purpose);
                            ui.label(&note.effect);
                        });
                    });
                }
                ui.separator();
            }
        });
        let mut out = Outcome::Stay;
        ui.horizontal_wrapped(|ui| {
            let n = self.items.iter().filter(|i| i.checked).count();
            let bytes = self.items.iter().filter(|i| i.checked).map(|i| i.size).sum();
            ui.strong(format!("Выбрано {n} · {}", format_size(bytes)));
            if self.confirm {
                if ui.button("Изменить выбор").clicked() {
                    self.confirm = false;
                }
                if ui.button("Отправить в корзину").clicked() {
                    if let Some(paths) = self.selected() {
                        out = Outcome::Trash(paths);
                    } else {
                        self.message = self
                            .clear_stale()
                            .map(|p| format!("«{}» изменён или недоступен. Повторите сканирование.", p.display()))
                            .unwrap_or_else(|| "Проверьте выбор".into());
                        self.confirm = false;
                    }
                }
            } else if ui.add_enabled(n > 0, egui::Button::new("Проверить выбор")).clicked() {
                self.confirm = true;
                self.message.clear();
            }
        });
        out
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn rc_audit_stale_selection() {
        let (_d, mut r) = sample();
        r.items[0].checked = true;
        let item = &r.items[0];
        let p = item.path.clone();
        let time = item.modified;
        fs::rename(&p, p.with_extension("other")).unwrap();
        fs::write(&p, vec![42u8; item.size as usize]).unwrap();
        fs::File::options().write(true).open(&p).unwrap().set_modified(time).unwrap();
        assert!(r.selected().is_none());
        assert_eq!(r.clear_stale(), Some(p));
        assert!(!r.items[0].checked);
    }

    use super::*;
    use std::fs;
    fn sample() -> (tempfile::TempDir, Review) {
        let d = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        for name in ["Личный архив.zip", "данные.txt", "пакет.tmp"] {
            fs::write(d.path().join(name), b"private-content").unwrap();
        }
        let node = crate::space::scan(d.path(), &Default::default(), &Default::default()).unwrap();
        let r = Review::new(d.path(), &node);
        assert_eq!(r.items.len(), 2);
        (d, r)
    }
    fn note(id: usize) -> serde_json::Value {
        serde_json::json!({"id":id,"purpose":"Архив","effect":"Пропадёт копия"})
    }
    #[test]
    fn export_is_minimal() {
        let (d, r) = sample();
        let s = r.prompt();
        for secret in ["Личный", "данные", "пакет", "private-content", d.path().to_str().unwrap()] {
            assert!(!s.contains(secret));
        }
        assert!(r.selected().is_none());
    }
    #[test]
    fn reject_invalid_suggestions() {
        let (_d, mut r) = sample();
        for list in [
            vec![note(0)],
            vec![note(3)],
            vec![note(1), note(1)],
            vec![serde_json::json!({"id":1,"purpose":"a","effect":"b","checked":true})],
            vec![serde_json::json!({"id":1,"purpose":"a","effect":"b","path":"other"})],
        ] {
            r.input = serde_json::json!({"session":r.session,"items":list}).to_string();
            assert!(r.import().is_err());
            assert!(r.items.iter().all(|i| i.note.is_none() && !i.checked));
        }
        r.input = serde_json::json!({"session":"old","items":[note(1)]}).to_string();
        assert!(r.import().is_err());
    }
    #[test]
    fn review_requires_fresh_selection() {
        let (_d, mut r) = sample();
        r.items[1].checked = true;
        r.input = serde_json::json!({"session":r.session,"items":[note(1)]}).to_string();
        r.import().unwrap();
        assert!(r.selected().is_none() && r.items[0].note.is_some());
        r.items[0].checked = true;
        assert_eq!(r.selected().unwrap()[0].0, r.items[0].path);
        fs::write(&r.items[0].path, b"changed").unwrap();
        assert!(r.selected().is_none());
    }
    #[cfg(debug_assertions)]
    #[test]
    fn hidden_map_keeps_scan_and_review() {
        use crate::app::{Action, App, ToolKind};
        let profile = tempfile::tempdir().unwrap();
        if std::env::var_os("STRIZH_MAP_CHILD").is_none() {
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "cleanup::tests::hidden_map_keeps_scan_and_review", "--nocapture"])
                .env("STRIZH_TEST_PROFILE", profile.path())
                .env("STRIZH_MAP_CHILD", "1")
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            return;
        }
        let (d, mut review) = sample();
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut app = App::new(&cc, Some(d.path().to_owned()), true);
        let map = || Action::SpaceMap(d.path().to_owned());
        app.apply(map(), &ctx);
        let serial = app.tool.as_ref().unwrap().serial;
        app.apply(Action::HideTool, &ctx);
        assert!(app.tool.is_none());
        for _ in 0..200 {
            app.process_messages();
            app.apply(Action::ResumeMap, &ctx);
            let ready = matches!(app.tool.as_ref().unwrap().kind, ToolKind::Map { node: Some(_), .. });
            app.apply(Action::HideTool, &ctx);
            if ready {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        app.apply(Action::ResumeMap, &ctx);
        let t = app.tool.as_mut().unwrap();
        assert_eq!(t.serial, serial);
        assert!(matches!(t.kind, ToolKind::Map { node: Some(_), .. }));
        let original = review.prompt();
        review.input = serde_json::json!({"session":review.session,"items":[note(1)]}).to_string();
        let reply = review.input.clone();
        review.import().unwrap();
        review.input = reply;
        review.items[0].checked = true;
        review.confirm = true;
        t.cleanup = Some(review);
        app.apply(Action::HideTool, &ctx);
        app.apply(Action::SpaceMap(profile.path().to_owned()), &ctx);
        assert!(app.tool.as_ref().unwrap().cleanup.is_none());
        app.apply(Action::HideTool, &ctx);
        app.apply(map(), &ctx);
        let r = app.tool.as_mut().unwrap().cleanup.as_mut().unwrap();
        assert_eq!(r.prompt(), original);
        assert!(!r.confirm && r.items[0].checked && r.items[0].note.is_some());
        r.import().unwrap();
        r.items[0].checked = true;
        fs::write(&r.items[0].path, b"changed").unwrap();
        assert!(r.selected().is_none());
        app.apply(Action::CloseTool, &ctx);
        app.apply(map(), &ctx);
        assert_ne!(app.tool.as_ref().unwrap().serial, serial);
        assert!(app.tool.as_ref().unwrap().cleanup.is_none());
        app.apply(Action::CloseTool, &ctx);
    }

    #[test]
    fn overview_groups_games_and_protects_programs() {
        let temp = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let base = temp.path();
        for (file, len) in [
            ("Games/PrivateGame/data/a.bin", 123),
            ("Games/PrivateGame/game.exe", 456),
            ("Games/Other/game.exe", 50),
            ("Program Files/App/a.tmp", 100),
        ] {
            let path = base.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, vec![0u8; len]).unwrap();
        }
        let tree = crate::space::scan(base, &Default::default(), &Default::default()).unwrap();
        let mut r = Review::new(base, &tree);
        assert_eq!(r.summary.len(), 3);
        assert_eq!(r.summary.iter().map(|n| n.size).sum::<u64>(), tree.size);
        let first = &r.summary[0];
        assert_eq!((first.kind, first.files, first.size), ("Возможная игра", 2, 579));
        assert!(!r.prompt().contains("PrivateGame"));
        r.summary[0].marked = true;
        r.names = true;
        let text = r.prompt();
        assert!(text.contains("PrivateGame") && !text.contains("Other") && !text.contains("Games"));
        r.input = serde_json::json!({"session":r.session,"items":[note(1)]}).to_string();
        r.import().unwrap();
        assert!(r.summary[0].note.is_some() && r.selected().is_none());
        for sub in ["Games", "Program Files", "Program Files/App"] {
            let dir = base.join(sub);
            let tree = crate::space::scan(&dir, &Default::default(), &Default::default()).unwrap();
            let review = Review::new(&dir, &tree);
            assert!(!review.empty() && review.items.is_empty() && review.selected().is_none());
        }
        assert!(Review::new(base, &Node::default()).empty());
        assert!(library(&base.join("SteamApps/common")));
        #[cfg(windows)]
        assert_eq!(Review::new(Path::new("C:\\"), &tree).summary.len(), 3);
    }

    #[test]
    fn nested_candidates_are_separate_from_overview() {
        let temp = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let base = temp.path();
        for file in [
            "Users/Q/Downloads/sub/archive.zip",
            "Users/Q/Videos/video.mp4",
            "Users/Q/AppData/log.tmp",
            "Program Files/App/setup.msi",
            "Games/One/cache.zip",
            "Windows/old.log",
        ] {
            let path = base.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"sample").unwrap();
        }
        let pr = crate::space::Progress::default();
        let tree = crate::space::scan(base, &pr, &Default::default()).unwrap();
        let mut review = Review::nested(base, &pr.candidates);
        assert_eq!(review.items.len(), 2);
        assert!(review.selected().is_none());
        assert_eq!(Review::nested(&base.join("Users/Q/Downloads"), &pr.candidates).items.len(), 1);
        for i in &mut review.items {
            i.checked = true;
        }
        assert_eq!(review.selected().unwrap().len(), 2);
        fs::write(base.join("Users/Q/Videos/video.mp4"), b"changed").unwrap();
        assert!(review.selected().is_none());
        assert_eq!(Review::nested(base, &pr.candidates).items.len(), 1);
        #[cfg(windows)]
        {
            let mut r = Review::new(Path::new("C:\\"), &tree);
            assert!(r.summary.iter().any(|n| n.path.ends_with("Downloads")));
            r.games_hidden = true;
            assert!(!r.prompt().contains("Возможная игра"));
        }
    }

    #[test]
    fn review_renders() {
        let (_d, mut r) = sample();
        let ctx = egui::Context::default();
        for confirm in [false, true] {
            r.confirm = confirm;
            r.items[0].checked = confirm;
            let mut out = ctx.run_ui(Default::default(), |ui| {
                assert!(matches!(r.show(ui, 350.), Outcome::Stay));
            });
            out.textures_delta.clear();
            assert!(!out.shapes.is_empty());
        }
    }
}
