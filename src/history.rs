//! История: недавние папки и файлы, лента действий и отмена (Ctrl+Z).

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::ops::{self, Policy, Progress, TransferKind};

pub fn now_secs() -> i64 {
    chrono::Local::now().timestamp()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Recent {
    pub path: PathBuf,
    pub at: i64,
    /// Сколько раз за этот день.
    #[serde(default = "one")]
    pub n: u32,
}

fn one() -> u32 {
    1
}

/// Добавляет путь в начало списка недавних (без дублей, не больше `cap`).
pub fn push_recent(list: &mut Vec<Recent>, path: &Path, at: i64, cap: usize) {
    list.retain(|r| r.path != path);
    list.insert(0, Recent { path: path.to_path_buf(), at, n: 1 });
    list.truncate(cap);
}

fn local(at: i64) -> chrono::DateTime<chrono::Local> {
    use chrono::TimeZone;
    chrono::Local.timestamp_opt(at, 0).single().unwrap_or_else(chrono::Local::now)
}

/// Запись о посещении. За один день папка в журнале одна — с числом заходов.
pub fn push_visit(list: &mut Vec<Recent>, path: &Path, at: i64, cap: usize) {
    let day = local(at).date_naive();
    let mut n = 1;
    let same = list.iter().take_while(|r| local(r.at).date_naive() == day).position(|r| r.path == path);
    if let Some(i) = same {
        n = list.remove(i).n.saturating_add(1);
    }
    list.insert(0, Recent { path: path.to_path_buf(), at, n });
    list.truncate(cap);
}

const MONTHS: [&str; 12] =
    ["января", "февраля", "марта", "апреля", "мая", "июня", "июля", "августа", "сентября", "октября", "ноября", "декабря"];

/// Заголовок дня в журнале: «Сегодня», «Вчера», «21 декабря, понедельник».
pub fn day_title(at: i64, now: i64) -> String {
    use chrono::Datelike;
    let (t, n) = (local(at).date_naive(), local(now).date_naive());
    match (n - t).num_days() {
        0 => "Сегодня".into(),
        1 => "Вчера".into(),
        _ => {
            const W: [&str; 7] = ["понедельник", "вторник", "среда", "четверг", "пятница", "суббота", "воскресенье"];
            let y = if t.year() == n.year() { String::new() } else { format!(" {}", t.year()) };
            format!("{} {}{y}, {}", t.day(), MONTHS[t.month0() as usize], W[t.weekday().num_days_from_monday() as usize])
        }
    }
}

/// «19 мин назад», «вчера, 18:40», «15 декабря».
pub fn ago(at: i64, now: i64) -> String {
    use chrono::{Datelike, Local, TimeZone};
    let d = (now - at).max(0);
    if d < 60 {
        return "только что".into();
    }
    if d < 3600 {
        return format!("{} мин назад", d / 60);
    }
    let t = Local.timestamp_opt(at, 0).single().unwrap_or_else(Local::now);
    let n = Local.timestamp_opt(now, 0).single().unwrap_or_else(Local::now);
    let days = (n.date_naive() - t.date_naive()).num_days();
    match days {
        0 => format!("{} ч назад", d / 3600),
        1 => format!("вчера, {}", t.format("%H:%M")),
        _ => {
            if t.year() == n.year() {
                format!("{} {}", t.day(), MONTHS[t.month0() as usize])
            } else {
                t.format("%d.%m.%Y").to_string()
            }
        }
    }
}

/// Что можно отменить.
#[derive(Debug, Clone)]
pub enum UndoOp {
    Checked(Box<UndoOp>, Option<crate::safety::Snapshot>),
    Rename {
        from: PathBuf,
        to: PathBuf,
    },
    /// Переименование пачкой: пары (было, стало).
    Renamed(Vec<(PathBuf, PathBuf)>),
    /// Перемещение: пары (откуда, куда).
    Moved(Vec<(PathBuf, PathBuf)>),
    /// Созданные элементы (копирование, новая папка, архив) — отмена убирает их в корзину.
    Created(Vec<PathBuf>),
    /// Удалённое в корзину: отмена возвращает на место. Время нужно, чтобы не достать из корзины
    /// другой файл с тем же путём, удалённый позже.
    Trashed(Vec<PathBuf>, std::time::SystemTime),
    /// Несколько отмен подряд: копирование с заменой убирает новое и возвращает прежнее.
    Many(Vec<UndoOp>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActKind {
    Copy,
    Move,
    Rename,
    Trash,
    Delete,
    Create,
    Zip,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Activity {
    pub id: u64,
    pub text: String,
    pub at: i64,
    pub kind: ActKind,
    #[serde(skip)]
    pub undo: Option<UndoOp>,
    /// Отменить уже пробовали и не вышло: Ctrl+Z идёт к более ранним действиям, а повторить можно из журнала.
    #[serde(skip)]
    pub tried: bool,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct History {
    pub items: Vec<Activity>,
    next_id: u64,
}

impl History {
    pub fn push(&mut self, kind: ActKind, text: impl Into<String>, undo: Option<UndoOp>) -> u64 {
        // Номер — от времени: у двух открытых окон они не совпадут.
        self.next_id = (chrono::Local::now().timestamp_micros() as u64).max(self.next_id + 1);
        let id = self.next_id;
        let undo = undo.map(UndoOp::guard);
        self.items.insert(0, Activity { id, text: text.into(), at: now_secs(), kind, undo, tried: false });
        self.items.truncate(300);
        id
    }

    /// Действие снова выполнено (Ctrl+Y): его опять можно отменить.
    pub fn redone(&mut self, id: u64, op: UndoOp) {
        self.put_back(id, op);
        if let Some(a) = self.items.iter_mut().find(|a| a.id == id) {
            a.tried = false;
        }
    }

    /// Номер самого свежего действия.
    pub fn top(&self) -> u64 {
        self.items.first().map_or(0, |a| a.id)
    }

    /// Последнее действие, которое можно отменить.
    pub fn last_undoable(&self) -> Option<&Activity> {
        self.items.iter().find(|a| a.undo.is_some() && !a.tried)
    }

    pub fn take_undo(&mut self, id: u64) -> Option<UndoOp> {
        let a = self.items.iter_mut().find(|a| a.id == id)?;
        let op = a.undo.take()?;
        a.text.push_str(UNDONE);
        Some(op)
    }

    /// Отменить не вышло (или вышло не всё): `op` можно попробовать ещё раз.
    pub fn put_back(&mut self, id: u64, op: UndoOp) {
        if let Some(a) = self.items.iter_mut().find(|a| a.id == id) {
            a.text = a.text.trim_end_matches(UNDONE).to_string();
            a.undo = Some(op);
            a.tried = true;
        }
    }
}

const UNDONE: &str = " · отменено";

impl UndoOp {
    fn snapshot(&self) -> Option<crate::safety::Snapshot> {
        let paths = match self {
            Self::Created(v) => v.clone(),
            _ => self.pairs().into_iter().map(|(_, to)| to).collect(),
        };
        crate::safety::capture(paths, matches!(self, Self::Created(_)))
    }

    pub fn guard(self) -> Self {
        match self {
            Self::Trashed(..) | Self::Checked(..) => self,
            Self::Many(v) => Self::Many(v.into_iter().map(Self::guard).collect()),
            op => {
                let before = op.snapshot();
                Self::Checked(Box::new(op), before)
            }
        }
    }

    /// Что откуда и куда переехало.
    pub fn pairs(&self) -> Vec<(PathBuf, PathBuf)> {
        match self {
            UndoOp::Checked(op, _) => op.pairs(),
            UndoOp::Rename { from, to } => vec![(from.clone(), to.clone())],
            UndoOp::Renamed(v) | UndoOp::Moved(v) => v.clone(),
            UndoOp::Many(v) => v.iter().flat_map(UndoOp::pairs).collect(),
            UndoOp::Created(_) | UndoOp::Trashed(..) => Vec::new(),
        }
    }
}

/// Что сделать, чтобы отменить саму отмену. Считается до неё: потом исходных сведений уже нет.
pub fn inverse(op: &UndoOp) -> UndoOp {
    let swap = |v: &[(PathBuf, PathBuf)]| v.iter().map(|(a, b)| (b.clone(), a.clone())).collect::<Vec<_>>();
    match op {
        UndoOp::Checked(op, _) => inverse(op),
        UndoOp::Rename { from, to } => UndoOp::Rename { from: to.clone(), to: from.clone() },
        UndoOp::Renamed(v) => UndoOp::Renamed(swap(v)),
        UndoOp::Moved(v) => UndoOp::Moved(swap(v)),
        // Созданное отмена уносит в корзину — значит, повтор достаёт его оттуда, и наоборот.
        UndoOp::Created(v) => UndoOp::Trashed(v.clone(), std::time::SystemTime::now() + std::time::Duration::from_secs(3600)),
        UndoOp::Trashed(v, _) => UndoOp::Created(v.clone()),
        UndoOp::Many(v) => UndoOp::Many(v.iter().rev().map(inverse).collect()),
    }
}

/// Выполняет отмену. Возвращает текст для уведомления и то, что отменить не удалось.
pub fn undo(op: UndoOp) -> (Result<String, String>, Option<UndoOp>) {
    match op {
        UndoOp::Checked(inner, before) => {
            if before.is_none() || inner.snapshot() != before {
                return (
                    Err("Отмена остановлена: объект изменился, заменён или недоступен. Проверьте путь и содержимое.".into()),
                    Some(UndoOp::Checked(inner, before)),
                );
            }
            let (result, left) = execute(*inner);
            let retry = left.map(|op| {
                let mut expected = before.unwrap();
                if let UndoOp::Moved(v) = &op {
                    expected.retain(|p, _| v.iter().any(|(_, to)| to == p));
                }
                UndoOp::Checked(Box::new(op), Some(expected))
            });
            (result, retry)
        }
        UndoOp::Rename { .. } | UndoOp::Created(_) | UndoOp::Renamed(_) | UndoOp::Moved(_) => {
            (Err("Нет снимка для безопасной отмены".into()), Some(op))
        }
        _ => execute(op),
    }
}
fn execute(op: UndoOp) -> (Result<String, String>, Option<UndoOp>) {
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    match op {
        UndoOp::Checked(..) => undo(op),
        UndoOp::Rename { from, to } => {
            let only_case = from.to_string_lossy().to_lowercase() == to.to_string_lossy().to_lowercase();
            let r = if from.exists() && !only_case {
                Err(format!("Нельзя вернуть имя: «{}» уже существует", name(&from)))
            } else {
                ops::rename_exact(&to, &from).map_err(|e| format!("Имя не возвращено: {}", ops::humanize_io(&e)))
            };
            match r {
                Ok(()) => (Ok("Переименование отменено".into()), None),
                Err(e) => (Err(e), Some(UndoOp::Rename { from, to })),
            }
        }
        UndoOp::Renamed(pairs) => {
            let back: Vec<_> = pairs.iter().map(|(a, b)| (b.clone(), a.clone())).collect();
            match crate::batch::apply(&back) {
                Ok(_) => (Ok("Переименование отменено".into()), None),
                Err(e) => (Err(e), Some(UndoOp::Renamed(pairs))),
            }
        }
        UndoOp::Moved(pairs) => {
            let cancel = AtomicBool::new(false);
            let (mut left, mut why) = (Vec::new(), Vec::new());
            let total = pairs.len();
            for (src, dst) in pairs.into_iter().rev() {
                let r = if std::fs::symlink_metadata(&dst).is_err() {
                    Err(format!("«{}» уже не там, куда его перенесли", name(&dst)))
                } else if std::fs::symlink_metadata(&src).is_ok() {
                    Err(format!("на прежнем месте уже есть «{}»", name(&src)))
                } else {
                    // При объединении папок исходная могла быть удалена — создаём заново.
                    if let Some(parent) = src.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    crate::platform::rename_new(&dst, &src).or_else(|_| {
                        // Другой диск — переносим обратно копированием, затем возвращаем прежнее имя.
                        let parent = src.parent().ok_or("Некорректный путь")?;
                        let p = Arc::new(Mutex::new(Progress::default()));
                        let v = ops::transfer(std::slice::from_ref(&dst), parent, TransferKind::Move, Policy::KeepBoth, &p, &cancel)?;
                        match v.first() {
                            Some((_, now)) if *now != src => crate::platform::rename_new(now, &src).map_err(|e| ops::humanize_io(&e)),
                            _ => Ok(()),
                        }
                    })
                };
                if let Err(e) = r {
                    why.push(e);
                    left.insert(0, (src, dst));
                }
            }
            if left.is_empty() {
                return (Ok("Перемещение отменено".into()), None);
            }
            let head = if left.len() == total {
                "Не отменено".to_string()
            } else {
                format!("Вернулись не все: {} из {total}", total - left.len())
            };
            (Err(format!("{head}: {}", ops::brief(&why))), Some(UndoOp::Moved(left)))
        }
        UndoOp::Created(paths) => {
            if paths.iter().any(|p| !crate::platform::has_bin(p)) {
                return (Err("Безопасная отмена невозможна: Корзина недоступна".into()), Some(UndoOp::Created(paths)));
            }
            let existing: Vec<PathBuf> = paths.into_iter().filter(|p| std::fs::symlink_metadata(p).is_ok()).collect();
            match ops::move_to_trash(&existing) {
                Ok(()) => (Ok("Отменено: созданное перемещено в корзину".into()), None),
                Err(e) => (Err(e), Some(UndoOp::Created(existing))),
            }
        }
        UndoOp::Trashed(paths, at) => {
            let total = paths.len();
            let bad = crate::platform::restore(&paths, at);
            if bad.is_empty() {
                return (Ok("Возвращено из корзины".into()), None);
            }
            let why: Vec<String> = bad.iter().map(|(p, e)| format!("«{}» — {e}", name(p))).collect();
            let head = if bad.len() == total {
                "Не возвращено".to_string()
            } else {
                format!("Вернулось {} из {total}", total - bad.len())
            };
            (Err(format!("{head}: {}", ops::brief(&why))), Some(UndoOp::Trashed(bad.into_iter().map(|b| b.0).collect(), at)))
        }
        UndoOp::Many(v) => {
            let mut rest = v.into_iter();
            while let Some(op) = rest.next() {
                if let (Err(e), left) = undo(op) {
                    return (Err(e), Some(UndoOp::Many(left.into_iter().chain(rest).collect())));
                }
            }
            (Ok("Отменено, прежние файлы возвращены".into()), None)
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn preview11_redo_and_batch() {
        let t = tempfile::tempdir().unwrap();
        let path = |n: &str| t.path().join(n);
        std::fs::write(path("b"), "first").unwrap();
        let op = UndoOp::Rename { from: path("a"), to: path("b") }.guard();
        let back = inverse(&op);
        undo(op).0.unwrap();
        let back = back.guard();
        std::fs::write(path("d"), "second").unwrap();
        let batch = UndoOp::Renamed(vec![(path("z"), path("a")), (path("c"), path("d"))]).guard();
        std::fs::rename(path("a"), path("saved")).unwrap();
        std::fs::write(path("a"), "other").unwrap();
        assert!(undo(back).0.is_err() && undo(batch).0.is_err());
        assert!(path("d").exists() && !path("b").exists() && !path("c").exists());
        assert_eq!(std::fs::read(path("a")).unwrap(), b"other");
    }
    #[test]
    fn preview11_folder_changed() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("folder");
        std::fs::create_dir(&p).unwrap();
        let op = UndoOp::Created(vec![p.clone()]).guard();
        std::fs::write(p.join("new"), "mine").unwrap();
        assert!(undo(op).0.is_err());
        assert!(p.join("new").exists());
    }
    #[test]
    fn rc_audit_undo_reused_path() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("A");
        let b = t.path().join("B");
        std::fs::write(&a, "original").unwrap();
        std::fs::rename(&a, &b).unwrap();
        let mut h = History::default();
        let id = h.push(ActKind::Rename, "test", Some(UndoOp::Rename { from: a.clone(), to: b.clone() }));
        std::fs::rename(&b, t.path().join("elsewhere")).unwrap();
        std::fs::write(&b, "different").unwrap();
        assert!(undo(h.take_undo(id).unwrap()).0.is_err());
        assert!(b.exists() && !a.exists());
    }

    use super::*;

    #[test]
    fn visits_are_grouped_by_day() {
        let now = now_secs();
        let mut v = Vec::new();
        push_visit(&mut v, Path::new("/a"), now - 3 * 86_400, 10);
        push_visit(&mut v, Path::new("/a"), now, 10);
        push_visit(&mut v, Path::new("/b"), now, 10);
        push_visit(&mut v, Path::new("/a"), now, 10);
        assert_eq!(v.iter().map(|r| (r.path.to_str().unwrap(), r.n)).collect::<Vec<_>>(), [("/a", 2), ("/b", 1), ("/a", 1)]);
        assert_eq!(day_title(v[0].at, now), "Сегодня");
        assert_ne!(day_title(v[2].at, now), "Сегодня");
        push_visit(&mut v, Path::new("/c"), now, 2);
        assert_eq!(v.len(), 2);
    }
    use std::fs;

    #[test]
    fn recents_dedupe_and_cap() {
        let mut v = Vec::new();
        for i in 0..5 {
            push_recent(&mut v, Path::new(&format!("/p{i}")), i, 3);
        }
        assert_eq!(v.len(), 3);
        assert_eq!(v[0].path, PathBuf::from("/p4"));
        push_recent(&mut v, Path::new("/p2"), 10, 3);
        assert_eq!(v.iter().map(|r| r.path.to_string_lossy().into_owned()).collect::<Vec<_>>(), ["/p2", "/p4", "/p3"]);
    }

    #[test]
    fn ago_texts() {
        let now = 1_800_000_000;
        assert_eq!(ago(now - 10, now), "только что");
        assert_eq!(ago(now - 19 * 60, now), "19 мин назад");
        assert!(ago(now - 86_400 * 40, now).chars().next().unwrap().is_ascii_digit());
    }

    #[test]
    fn undo_rename_and_move() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("a.txt");
        fs::write(&a, "x").unwrap();
        let b = t.path().join("b.txt");
        fs::rename(&a, &b).unwrap();
        undo(UndoOp::Rename { from: a.clone(), to: b.clone() }.guard()).0.unwrap();
        assert!(a.exists() && !b.exists());

        let d = t.path().join("d");
        fs::create_dir(&d).unwrap();
        let moved = d.join("a.txt");
        fs::rename(&a, &moved).unwrap();
        undo(UndoOp::Moved(vec![(a.clone(), moved.clone())]).guard()).0.unwrap();
        assert!(a.exists() && !moved.exists());

        // Нельзя вернуть имя, если оно занято.
        fs::write(&b, "y").unwrap();
        let (r, left) = undo(UndoOp::Rename { from: b.clone(), to: a.clone() }.guard());
        assert!(r.is_err() && left.is_some(), "неудачную отмену можно повторить");
    }

    #[test]
    fn failed_undo_says_so_and_can_be_repeated() {
        let t = tempfile::tempdir().unwrap();
        let p = |n: &str| t.path().join(n);
        fs::create_dir(p("d")).unwrap();
        for n in ["a", "b"] {
            fs::write(p("d").join(n), "перенесён").unwrap();
        }
        fs::write(p("a"), "уже есть").unwrap();
        let (r, left) = undo(UndoOp::Moved(vec![(p("a"), p("d/a")), (p("b"), p("d/b"))]).guard());
        assert!(r.unwrap_err().contains("1 из 2"));
        assert!(p("b").exists() && p("d/a").exists());
        assert_eq!(fs::read_to_string(p("a")).unwrap(), "уже есть");
        fs::remove_file(p("a")).unwrap();
        assert!(undo(left.unwrap()).0.is_ok(), "место освободилось — отмена доделывается");
        assert_eq!(fs::read_to_string(p("a")).unwrap(), "перенесён");

        let mut h = History::default();
        let id = h.push(ActKind::Move, "текст", Some(UndoOp::Created(vec![])));
        let op = h.take_undo(id).unwrap();
        h.put_back(id, op);
        assert_eq!(h.items[0].text, "текст");
        assert!(h.last_undoable().is_none() && h.take_undo(id).is_some(), "Ctrl+Z не застревает, но из журнала повторить можно");
    }

    #[cfg(not(windows))]
    #[test]
    fn redo_repeats_everything() {
        let t = tempfile::tempdir().unwrap();
        let p = |n: &str| t.path().join(n);
        let read = |n: &str| fs::read_to_string(p(n)).unwrap_or_else(|_| "нет".into());
        fs::create_dir(p("d")).unwrap();
        fs::write(p("d/a"), "новый").unwrap();
        // Как после перемещения с заменой: a → d/a, прежний d/a в корзине.
        fs::write(p("x"), "старый").unwrap();
        fs::rename(p("x"), p("d/старый")).unwrap();
        let ops = [
            (UndoOp::Moved(vec![(p("a"), p("d/a"))]), ("a", "новый"), ("d/a", "новый")),
            (UndoOp::Rename { from: p("d/b"), to: p("d/старый") }, ("d/b", "старый"), ("d/старый", "старый")),
            (UndoOp::Created(vec![p("d/a")]), ("d/a", "нет"), ("d/a", "новый")),
        ];
        for (op, undone, redone) in ops {
            let back = inverse(&op);
            let again = inverse(&back);
            assert!(undo(op.guard()).0.is_ok());
            assert_eq!(read(undone.0), undone.1);
            assert!(undo(back.guard()).0.is_ok());
            assert_eq!(read(redone.0), redone.1);
            assert!(undo(again.guard()).0.is_ok(), "и снова отмена");
            assert_eq!(read(undone.0), undone.1);
            if undone.1 == "новый" {
                fs::rename(p("a"), p("d/a")).unwrap();
            }
        }
    }

    #[test]
    fn history_order() {
        let mut h = History::default();
        let id1 = h.push(ActKind::Create, "Создана папка", Some(UndoOp::Created(vec![])));
        h.push(ActKind::Trash, "В корзину", None);
        assert_eq!(h.items[0].text, "В корзину");
        assert_eq!(h.last_undoable().unwrap().id, id1);
        assert!(h.take_undo(id1).is_some());
        assert!(h.last_undoable().is_none());
        assert!(h.items[1].text.ends_with("отменено"));
        assert!(h.take_undo(id1).is_none(), "повторная отмена невозможна");
    }
}
