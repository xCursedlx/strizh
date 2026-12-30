//! Файловые операции: копирование/перемещение с прогрессом и отменой,
//! создание, переименование, удаление (в корзину и навсегда).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::fs_model::{unique_path, validate_name};
use crate::resume::{Head, Lost, Trail};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum TransferKind {
    Copy,
    Move,
}

#[derive(Debug, Default, Clone)]
pub struct Progress {
    pub total_bytes: u64,
    pub done_bytes: u64,
    pub total_files: u64,
    pub done_files: u64,
    pub current: String,
    /// Что пропущено и почему.
    pub notes: Vec<String>,
    /// Человек поставил на паузу.
    pub paused: bool,
    /// За переносом следит человек: при неудаче можно спросить, а большой перенос — продолжить после обрыва.
    pub interactive: bool,
    /// Вопрос, без ответа на который дальше не идём.
    pub ask: Option<Ask>,
    /// Ответ: повторить (`true`) или пропустить.
    pub answer: Option<bool>,
    #[cfg(test)]
    pub fail_once: Option<PathBuf>,
    #[cfg(test)]
    pub inject_error: Option<i32>,
    #[cfg(test)]
    pub exit_during_copy: bool,
}

/// Что не получилось и ждёт решения.
#[derive(Debug, Clone)]
pub struct Ask {
    pub lines: Vec<String>,
    /// Кончилось место: пропуск здесь означает «остановиться».
    pub full: bool,
}

/// Спрашивает, повторить ли. `false` — пропустить; так же и при отмене.
fn ask(p: &SharedProgress, cancel: &AtomicBool, a: Ask) -> bool {
    {
        let mut p = p.lock().unwrap();
        p.answer = None;
        p.ask = Some(a);
    }
    let yes = loop {
        if cancel.load(Ordering::Relaxed) {
            break false;
        }
        if let Some(a) = p.lock().unwrap().answer.take() {
            break a;
        }
        std::thread::sleep(std::time::Duration::from_millis(40));
    };
    p.lock().unwrap().ask = None;
    yes
}

/// Ждёт, пока операция на паузе. Вызывается между кусками работы.
pub fn wait_if_paused(p: &SharedProgress, cancel: &AtomicBool) {
    while p.lock().unwrap().paused && !cancel.load(Ordering::Relaxed) {
        std::thread::sleep(std::time::Duration::from_millis(60));
    }
}

/// Причина ошибки — нехватка прав: можно повторить от имени администратора.
pub fn is_denied(e: &str) -> bool {
    e.contains(DENIED)
}

const DENIED: &str = "нет доступа";

impl Progress {
    pub fn fraction(&self) -> f32 {
        if self.total_bytes > 0 {
            // Файл мог вырасти после подсчёта — больше целого не показываем.
            (self.done_bytes as f64 / self.total_bytes as f64).min(1.0) as f32
        } else if self.total_files > 0 {
            self.done_files as f32 / self.total_files as f32
        } else {
            0.0
        }
    }
}

pub type SharedProgress = Arc<Mutex<Progress>>;

fn err_ctx(e: io::Error, what: &str, p: &Path) -> String {
    format!("{what} «{}»: {}", p.display(), humanize_io(&e))
}

pub fn humanize_io(e: &io::Error) -> String {
    use io::ErrorKind::*;
    if offline(e) {
        return "диск или сетевой путь недоступен".into();
    }
    if is_full(e) {
        return "недостаточно места на диске".into();
    }
    match e.kind() {
        NotFound => "не найдено".into(),
        PermissionDenied => DENIED.into(),
        AlreadyExists => "уже существует".into(),
        _ => match e.raw_os_error() {
            Some(32 | 33) => "файл занят другим процессом".into(),

            Some(223) => "файл слишком большой для этого диска (FAT32 хранит файлы до 4 ГБ)".into(),
            _ => e.to_string(),
        },
    }
}

/// Размер папки с возможностью отмены: (файлов, байт), None — отменено.
pub fn measure_cancellable(sources: &[PathBuf], cancel: &AtomicBool) -> Option<(u64, u64)> {
    let mut files = 0;
    let mut bytes = 0;
    let mut stack: Vec<PathBuf> = sources.to_vec();
    while let Some(p) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let Ok(meta) = fs::symlink_metadata(&p) else { continue };
        if meta.is_dir() {
            if let Ok(rd) = fs::read_dir(&p) {
                stack.extend(rd.flatten().map(|d| d.path()));
            }
        } else {
            files += 1;
            bytes += meta.len();
        }
    }
    Some((files, bytes))
}

/// Подсчёт объёма работы: (файлов, байт).
pub fn measure(sources: &[PathBuf]) -> (u64, u64) {
    let mut files = 0;
    let mut bytes = 0;
    let mut stack: Vec<PathBuf> = sources.to_vec();
    while let Some(p) = stack.pop() {
        let Ok(meta) = fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.is_dir() {
            if let Ok(rd) = fs::read_dir(&p) {
                stack.extend(rd.flatten().map(|d| d.path()));
            }
        } else {
            files += 1;
            bytes += meta.len();
        }
    }
    (files, bytes)
}

fn same_path(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

/// Итог переноса: что получилось, что нет и какие прежние файлы ушли в корзину.
#[derive(Debug)]
pub struct Report {
    pub resumed: bool,
    /// Пары (источник, созданный элемент).
    pub done: Vec<(PathBuf, PathBuf)>,
    /// Что не получилось и почему — готовые строки для показа.
    pub failed: Vec<String>,
    /// Заменённые файлы, которые теперь лежат в корзине.
    pub replaced: Vec<PathBuf>,
    /// Когда они туда попали.
    pub at: std::time::SystemTime,
    pub cancelled: bool,
    /// Что не тронуто вовсе из-за нехватки прав: это можно повторить от имени администратора.
    pub denied: Vec<PathBuf>,
}

/// Причина остановить весь перенос, а не пропустить один файл.
enum Stop {
    Cancelled,
    Full,
    Offline,
    Journal,
}

struct Copier<'a> {
    progress: &'a SharedProgress,
    cancel: &'a AtomicBool,
    failed: Vec<String>,
    /// Настоящие пути папок, внутри которых сейчас идёт копирование: защита от ссылок по кругу.
    chain: Vec<PathBuf>,
    dest: PathBuf,
    /// Самый большой файл, который умеет хранить этот диск.
    limit: Option<u64>,
    kind: TransferKind,
    /// Скопированное из текущего элемента — по этому списку потом убираем исходное.
    copied: Vec<Copied>,
    /// Сколько ссылок на папки сейчас раскрыто: их содержимое чужое, и удалять его нельзя.
    inside: usize,
    /// Неудачи, которые можно повторить.
    redo: Vec<Redo>,
    trail: Option<Trail>,
    /// Элемент начат до обрыва: готовое в нём пропускаем.
    resumed: bool,
}

struct Redo {
    src: PathBuf,
    dst: PathBuf,
    why: String,
    inside: usize,
}

/// Один элемент переноса на пути от копирования до уборки исходного.
struct Work {
    n: usize,
    src: PathBuf,
    to: PathBuf,
    target: PathBuf,
    replace: bool,
    failed: Vec<String>,
    redo: Vec<Redo>,
    copied: Vec<Copied>,
}

impl Work {
    fn whole(&self) -> bool {
        self.failed.is_empty() && self.redo.is_empty()
    }
}

fn offline(e: &io::Error) -> bool {
    cfg!(windows) && matches!(e.raw_os_error(), Some(15 | 21 | 53 | 55 | 59 | 64 | 67 | 1117 | 1167 | 1231))
}
fn is_full(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::StorageFull || (cfg!(windows) && matches!(e.raw_os_error(), Some(39 | 112)))
}

/// Копирует или перемещает; любая неудача — ошибка. Для мест, где нужен короткий ответ.
pub fn transfer(
    sources: &[PathBuf],
    dest_dir: &Path,
    kind: TransferKind,
    policy: Policy,
    progress: &SharedProgress,
    cancel: &AtomicBool,
) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    let r = transfer_report(sources, dest_dir, kind, policy, progress, cancel)?;
    if r.cancelled {
        return Err("Операция отменена".into());
    }
    if r.failed.is_empty() { Ok(r.done) } else { Err(r.failed.join("\n")) }
}

/// Копирует или перемещает `sources` в каталог `dest_dir`.
/// Совпадения имён решает `policy`; без явного выбора ничего не перезаписывается.
/// Файл, который не удалось перенести, не останавливает остальные: он попадает в отчёт.
/// Ошибка — только если не начали вовсе.
pub fn transfer_report(
    sources: &[PathBuf],
    dest_dir: &Path,
    kind: TransferKind,
    policy: Policy,
    progress: &SharedProgress,
    cancel: &AtomicBool,
) -> Result<Report, String> {
    if !dest_dir.is_dir() {
        return Err(format!("Папка назначения недоступна: {}", dest_dir.display()));
    }
    let dest_canon = dest_dir.canonicalize().unwrap_or_else(|_| dest_dir.to_path_buf());
    for src in sources {
        if src.is_dir() {
            let src_canon = src.canonicalize().unwrap_or_else(|_| src.clone());
            if dest_canon.starts_with(&src_canon) {
                return Err(format!(
                    "Нельзя {} папку «{}» внутрь неё самой",
                    if kind == TransferKind::Copy { "скопировать" } else { "переместить" },
                    src.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()
                ));
            }
        }
    }

    let mut plan = Plan::default();
    for src in sources {
        let Some(name) = src.file_name() else { continue };
        // Перемещение в ту же папку — ничего не делаем.
        if kind == TransferKind::Move
            && let Some(parent) = src.parent()
            && same_path(parent, dest_dir)
        {
            continue;
        }
        if odd_name(src) {
            plan.failed.push(format!("«{}»: имя кончается точкой или пробелом. Сначала переименуйте", src.display()));
            continue;
        }
        plan.add(src, dest_dir.join(name), policy);
    }

    let mut out = Report {
        resumed: false,
        done: Vec::new(),
        failed: std::mem::take(&mut plan.failed),
        replaced: Vec::new(),
        at: std::time::SystemTime::now(),
        cancelled: false,
        denied: Vec::new(),
    };
    let mut rest: Vec<Item> = Vec::new();
    // Новые файлы, которые встанут на место старых: старый трогаем, только когда новый уже готов.
    let mut staged: Vec<Staged> = Vec::new();
    let mut busy: Vec<(PathBuf, PathBuf, io::Error)> = Vec::new();
    let asks = progress.lock().unwrap().interactive;
    for item in plan.items {
        // Быстрый путь: переименование в пределах тома — мгновенно для любых объёмов,
        // поэтому и подсчёт размеров для таких файлов не нужен.
        if kind == TransferKind::Move {
            // Замена на том же диске: новый файл лежит под своим именем, пока не освободится место.
            if item.replace && crate::platform::same_disk(&item.src, &item.target) {
                staged.push(Staged { temp: item.src.clone(), src: item.src, target: item.target, copied: None });
                continue;
            }
            if item.replace {
                rest.push(item);
                continue;
            }
            let to = free_target(item.target.clone());
            match crate::platform::rename_new(&item.src, &to) {
                Ok(()) => out.done.push((item.src, to)),
                // Файл занят или нет прав: копирование только оставило бы второй экземпляр.
                Err(e) if cfg!(windows) && asks && e.raw_os_error() == Some(32) => busy.push((item.src, to, e)),
                Err(e) if cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32)) => {
                    if e.raw_os_error() == Some(5) {
                        out.denied.push(item.src.clone());
                    }
                    out.failed.push(err_ctx(e, "Не удалось переместить", &item.src))
                }
                Err(_) => rest.push(item),
            }
        } else {
            rest.push(item);
        }
    }
    let mut trail = None;
    if !rest.is_empty() {
        let srcs: Vec<PathBuf> = rest.iter().map(|r| r.src.clone()).collect();
        let (files, bytes) = measure(&srcs);
        {
            let mut p = progress.lock().unwrap();
            p.total_files = files;
            p.total_bytes = bytes;
        }
        if let Err(e) = check_space(dest_dir, bytes) {
            out.failed.push(e);
            rest.clear();
        } else if asks {
            let items = rest.iter().map(|r| (r.src.clone(), r.target.clone(), r.replace)).collect();
            let (dest, merged) = (dest_dir.to_path_buf(), plan.merged.clone());
            trail = Trail::start(Head { destination_id: None, source_ids: vec![], kind, dest, items, merged, files, bytes });
            if trail.is_none() && crate::resume::worth(files, bytes) {
                rest.clear();
                out.failed.push("Не удалось создать журнал. Проверьте права и место на системном диске. Копирование не начато.".into());
            }
        }
    }
    let c = Copier::new(progress, cancel, dest_dir, kind, trail);
    carry(c, rest.into_iter().enumerate().map(|(n, i)| (n, i, None)).collect(), busy, staged, plan.merged, out)
}

/// Продолжает перенос, который оборвался вместе с программой.
/// Ошибка — если папка назначения пока недоступна; дневник тогда остаётся.
pub fn resume(lost: Lost, progress: &SharedProgress, cancel: &AtomicBool) -> Result<Report, String> {
    let Head { destination_id, source_ids, kind, dest, items, merged: _, files, bytes } = lost.head.clone();
    if !dest.is_dir() {
        return Err(format!("Папка «{}» недоступна. Подключите диск и запустите Стриж снова", dest.display()));
    }
    if destination_id.is_some_and(|id| crate::safety::stamp(&dest).map(|s| s.id) != Some(id)) {
        return Err("Папка назначения изменилась. Подключите исходный диск. Журнал сохранён.".into());
    }
    for (n, (src, _, replace)) in items.iter().enumerate() {
        if !replace
            && !lost.done.contains(&n)
            && (src.symlink_metadata().is_err()
                || source_ids.get(n).copied().flatten().is_some_and(|id| crate::safety::stamp(src).map(|s| s.id) != Some(id)))
        {
            return Err(format!("Источник «{}» недоступен или заменён. Журнал сохранён.", src.display()));
        }
    }
    {
        let mut p = progress.lock().unwrap();
        p.total_files = files;
        p.total_bytes = bytes;
    }
    let mut out = Report {
        resumed: true,
        done: Vec::new(),
        failed: Vec::new(),
        replaced: Vec::new(),
        at: std::time::SystemTime::now(),
        cancelled: false,
        denied: Vec::new(),
    };
    let mut todo = Vec::new();
    for (n, (src, target, replace)) in items.into_iter().enumerate() {
        let to = lost.begun.get(&n).cloned();
        if lost.done.contains(&n) {
            let completed = to.unwrap_or(target);
            if completed.symlink_metadata().is_err() {
                out.failed.push(format!("Нет ранее завершённой копии «{}». Проверьте её вручную.", completed.display()));
                continue;
            }
            let (f, b) = measure(std::slice::from_ref(&completed));
            let mut p = progress.lock().unwrap();
            p.done_files += f;
            p.done_bytes += b;
            out.done.push((src, completed));
        } else if replace {
            out.failed.push(format!(
                "Замена «{}» прервалась. Обе версии оставлены, повторите замену вручную. Временный путь: {}",
                target.display(),
                to.as_deref().unwrap_or(&target).display()
            ));
        } else if fs::symlink_metadata(&src).is_err() {
            out.failed.push(format!("Не удалось проверить источник «{}». Проверьте копию вручную", src.display()));
        } else {
            todo.push((n, Item { src, target, replace }, to));
        }
    }
    let c = Copier::new(progress, cancel, &dest, kind, Some(lost.into_trail()));

    carry(c, todo, Vec::new(), Vec::new(), Vec::new(), out)
}

/// Копирует, один раз спрашивает о неудачах, затем убирает исходное и ставит новое на место прежнего.
fn carry(
    mut c: Copier,
    rest: Vec<(usize, Item, Option<PathBuf>)>,
    mut busy: Vec<(PathBuf, PathBuf, io::Error)>,
    mut staged: Vec<Staged>,
    merged: Vec<PathBuf>,
    mut out: Report,
) -> Result<Report, String> {
    let (kind, asks) = (c.kind, c.progress.lock().unwrap().interactive);
    let mut interrupted = false;
    let mut works: Vec<Work> = Vec::with_capacity(rest.len());
    for (n, Item { src, target, replace }, begun) in rest {
        c.resumed = out.resumed || begun.is_some();
        let begun_missing = begun.is_none();
        let to = begun.unwrap_or_else(|| if replace { temp_beside(&target) } else { free_target(target.clone()) });
        if let Some(t) = c.trail.as_mut().filter(|_| begun_missing) {
            if t.begin(n, &to).is_err() {
                interrupted = true;
                stopped(Stop::Journal, &mut out);
                break;
            }
        }
        let mut w = Work { n, src, to, target, replace, failed: Vec::new(), redo: Vec::new(), copied: Vec::new() };
        let r = if c.cancel.load(Ordering::Relaxed) { Err(Stop::Cancelled) } else { c.copy(&w.src, &w.to) };
        c.take(&mut w);
        match r {
            Ok(()) => works.push(w),
            Err(stop) => {
                interrupted = true;
                stopped(stop, &mut out);
                break;
            }
        }
    }
    c.resumed = out.resumed;

    // Обо всех неудачах спрашиваем один раз, когда остальное уже перенесено. Нехватку прав повтор не
    // лечит: о ней отдельный разговор.
    loop {
        let again = |w: &Work| w.redo.iter().any(|x| !is_denied(&x.why));
        if interrupted || !asks || out.cancelled || (busy.is_empty() && !works.iter().any(again)) {
            break;
        }
        let lines = busy.iter().map(|(p, _, e)| format!("Не удалось переместить «{}»: {}", p.display(), humanize_io(e)));
        let lines = lines.chain(works.iter().flat_map(|w| w.redo.iter().map(|x| x.why.clone()))).collect();
        if !ask(c.progress, c.cancel, Ask { lines, full: false }) {
            break;
        }
        for (src, to, _) in std::mem::take(&mut busy) {
            let to = free_target(to);
            match crate::platform::rename_new(&src, &to) {
                Ok(()) => out.done.push((src, to)),
                Err(e) => busy.push((src, to, e)),
            }
        }
        let mut i = 0;
        while i < works.len() {
            let w = &mut works[i];
            let mut r = Ok(());
            for x in std::mem::take(&mut w.redo) {
                c.inside = x.inside;
                // Папки, внутри которых лежит элемент: ссылка на любую из них снова завела бы в круг.
                c.chain = x.src.ancestors().skip(1).take_while(|a| a.starts_with(&w.src)).filter_map(|a| a.canonicalize().ok()).collect();
                r = c.copy(&x.src, &x.dst);
                c.take(w);
                if r.is_err() {
                    break;
                }
                for (a, b) in x.src.ancestors().zip(x.dst.ancestors()).skip(1).take_while(|(a, _)| a.starts_with(&w.src)) {
                    if !c.resumed {
                        crate::platform::copy_dir_props(a, b, kind == TransferKind::Move);
                    }
                }
            }
            c.chain.clear();
            c.inside = 0;
            match r {
                Ok(()) => i += 1,
                Err(stop) => {
                    interrupted = true;
                    works.remove(i);
                    stopped(stop, &mut out);
                    break;
                }
            }
        }
    }
    for (src, _, e) in busy {
        out.failed.push(err_ctx(e, "Не удалось переместить", &src));
    }

    for mut w in works {
        let whole = w.whole();
        w.failed.extend(w.redo.drain(..).map(|x| x.why));
        if let Err(e) = fs::symlink_metadata(&w.to) {
            if whole || offline(&e) || !c.dest.is_dir() {
                interrupted = true;
                out.failed.push(err_ctx(e, "Копия недоступна, исходник сохранён", &w.to));
            }
            if !whole && w.failed.iter().all(|e| is_denied(e)) {
                out.denied.push(w.src);
            }
            out.failed.append(&mut w.failed);
            continue; // Сам файл не скопировался, причина уже в отчёте.
        }
        out.failed.append(&mut w.failed);
        if w.replace {
            if whole {
                staged.push(Staged { src: w.src, temp: w.to, target: w.target, copied: Some(w.copied) });
            } else {
                // Неполной копией прежнее не заменяем.
                out.failed.push(format!("Проверьте временный путь «{}»", w.to.display()));
            }
            continue;
        }
        if !whole && kind == TransferKind::Copy {
            if !w.to.is_dir() {
                continue;
            }
            // A partial directory can be inspected but is never marked complete in the journal.
            out.done.push((w.src, w.to));
            continue;
        }
        if kind == TransferKind::Move && !whole {
            out.failed.push(format!("«{}» скопировано не полностью, поэтому исходное оставлено на месте", w.src.display()));
            continue;
        }
        let left = if kind == TransferKind::Move { remove_copied(&w.copied) } else { Vec::new() };
        if left.is_empty() {
            out.done.push((w.src, w.to));
        } else {
            out.failed.extend(left);
            interrupted = true;
            continue;
        }
        if let Some(t) = &mut c.trail
            && t.done(w.n).is_err()
        {
            interrupted = true;
            stopped(Stop::Journal, &mut out);
        }
    }
    if interrupted && let Some(t) = c.trail.take() {
        match t.preserve() {
            Ok(()) => out.failed.push("Журнал сохранён. После устранения причины перезапустите Стриж для продолжения.".into()),
            Err(e) => out.failed.push(format!("Журнал мог записаться не полностью: {e}")),
        }
    }
    if interrupted && !staged.is_empty() {
        out.failed.push("Замены отменены после остановки переноса. Исходные файлы оставлены на месте.".into());
        for s in staged {
            if s.copied.is_some() {
                out.failed.push(format!("Проверьте временную копию «{}»", s.temp.display()));
            }
        }
    } else {
        put_in_place(staged, kind, &mut out);
    }
    if kind == TransferKind::Move && !interrupted {
        // Папки, чьё содержимое слилось с существующими: удаляем, только если опустели.
        for d in merged.iter().rev() {
            let _ = fs::remove_dir(d);
        }
    }
    Ok(out)
}

/// Перенос остановился посреди элемента.
fn stopped(stop: Stop, out: &mut Report) {
    match stop {
        Stop::Offline => out.failed.push("Диск или сетевой путь недоступен. Проверьте подключение.".into()),
        Stop::Journal => out.failed.push("Не удалось записать журнал переноса. Проверьте место на системном диске.".into()),
        Stop::Cancelled => out.cancelled = true,
        Stop::Full => out.failed.push("Закончилось место на диске, остальное не перенесено".into()),
    }
}

/// Хватит ли места в `dir` для `need` байт.
pub fn check_space(dir: &Path, need: u64) -> Result<(), String> {
    match crate::platform::free_space(dir) {
        Some(free) if free < need => {
            let f = crate::fs_model::format_size;
            Err(format!("Не хватает места: нужно {}, свободно {}", f(need), f(free)))
        }
        _ => Ok(()),
    }
}

struct Staged {
    src: PathBuf,
    temp: PathBuf,
    target: PathBuf,
    /// Что скопировано из источника; `None` — копии нет, на место прежнего встанет сам источник.
    copied: Option<Vec<Copied>>,
}

/// Скопированный элемент, каким он был перед копированием.
struct Copied {
    path: PathBuf,
    kind: CopiedKind,
    proof: Option<(PathBuf, crate::safety::Stamp, crate::safety::Stamp)>,
}

enum CopiedKind {
    Dir,
    /// Ссылка: её содержимое лежит в другом месте, убираем только саму ссылку.
    Link,
    File {
        len: u64,
        time: Option<std::time::SystemTime>,
    },
}

/// Убирает исходное после переноса на другой диск — только то, что действительно скопировано.
/// Изменённое и добавленное за это время остаётся на месте. Ответ: что осталось и почему.
fn remove_copied(v: &[Copied]) -> Vec<String> {
    // Check the entire tree first. Repeat per file below in case the volume disappears mid-cleanup.
    for c in v {
        if let Some((dst, a, b)) = &c.proof
            && (crate::safety::stamp(&c.path).as_ref() != Some(a) || crate::safety::stamp(dst).as_ref() != Some(b))
        {
            return vec![format!("«{}» или копия «{}» изменились либо недоступны. Исходник сохранён", c.path.display(), dst.display())];
        }
    }
    let mut left = Vec::new();
    // Папка записана раньше своего содержимого, поэтому идём с конца.
    for c in v.iter().rev() {
        if let Some((dst, a, b)) = &c.proof
            && (crate::safety::stamp(&c.path).as_ref() != Some(a) || crate::safety::stamp(dst).as_ref() != Some(b))
        {
            left.push(format!("«{}» или копия изменились. Исходник сохранён", c.path.display()));
            continue;
        }
        let r = match &c.kind {
            CopiedKind::Dir => remove_empty(&c.path),
            CopiedKind::Link => remove_any(&c.path),
            CopiedKind::File { len, time } => match fs::symlink_metadata(&c.path) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e),
                Ok(m) if m.is_file() && m.len() == *len && m.modified().ok() == *time => fs::remove_file(&c.path),
                Ok(_) => {
                    left.push(format!("«{}» изменился во время переноса: новая версия осталась на прежнем месте", c.path.display()));
                    continue;
                }
            },
        };
        match r {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            // О файлах, из-за которых папка не пуста, уже сказано; о новых — говорим здесь.
            Err(_) if matches!(c.kind, CopiedKind::Dir) && fs::read_dir(&c.path).is_ok_and(|mut d| d.next().is_some()) => {
                if left.is_empty() {
                    left.push(format!("В «{}» во время переноса появились новые файлы: они остались на прежнем месте", c.path.display()));
                }
            }
            Err(e) => left.push(err_ctx(e, "Скопировано, но не удалось удалить исходное", &c.path)),
        }
    }
    left
}

fn remove_empty(dir: &Path) -> io::Result<()> {
    fs::remove_dir(dir).or_else(|e| {
        // «Только чтение» у папки (например, со своим значком) мешает её удалить.
        let mut perm = fs::symlink_metadata(dir)?.permissions();
        if !(cfg!(windows) && perm.readonly()) || fs::read_dir(dir)?.next().is_some() {
            return Err(e);
        }
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        fs::set_permissions(dir, perm)?;
        fs::remove_dir(dir)
    })
}

/// Ставит готовые новые файлы на место прежних. Прежние уходят в корзину, а где её нет — стираются,
/// но только когда новый уже на месте.
fn put_in_place(staged: Vec<Staged>, kind: TransferKind, out: &mut Report) {
    if staged.is_empty() {
        return;
    }
    // Файл занят или пропал, пока копировали остальные: прежний тогда не трогаем.
    let mut ready = Vec::with_capacity(staged.len());
    for s in staged {
        match if s.copied.is_none() { crate::platform::can_rename(&s.src) } else { Ok(()) } {
            Ok(()) => ready.push(s),
            Err(e) => {
                if e.kind() == io::ErrorKind::PermissionDenied {
                    out.denied.push(s.src.clone());
                }
                out.failed.push(err_ctx(e, "Не удалось переместить", &s.src));
            }
        }
    }
    let Some(one) = ready.first() else { return };
    let bin = crate::platform::has_bin(&one.target);
    let olds: Vec<PathBuf> = ready.iter().map(|s| s.target.clone()).collect();
    let from = std::time::SystemTime::now();
    let refused = bin && move_to_trash(&olds).is_err_and(|e| e == crate::platform::REFUSED);
    out.at = std::time::SystemTime::now();
    // Прежний файл не поместился в корзину и стёрт: возврат обещать нельзя.
    let lost = if bin { crate::platform::not_in_bin(&olds, from) } else { Vec::new() };
    for mut s in ready {
        // Источник, который не копировали, и так на своём месте.
        let undo = |s: &Staged| s.copied.is_none() || remove_any(&s.temp).is_ok();
        let mut aside = None;
        if fs::symlink_metadata(&s.target).is_ok() {
            // Общая уборка могла споткнуться на одном файле — остальные пробуем по одному.
            let r = if refused {
                Err(crate::platform::REFUSED.to_string())
            } else if bin {
                move_to_trash(std::slice::from_ref(&s.target))
            } else {
                let tmp = temp_beside(&s.target);
                let note = crate::batch::Note::write(&tmp, &s.target);
                crate::platform::rename_new(&s.target, &tmp).map(|_| aside = Some((tmp, note))).map_err(|e| humanize_io(&e))
            };
            if let Err(e) = r {
                undo(&s);
                out.failed.push(format!("«{}» не заменён: {e}", s.target.display()));
                continue;
            }
            out.at = std::time::SystemTime::now();
        }
        if let Err(e) = crate::platform::rename_new(&s.temp, &s.target) {
            out.failed.push(err_ctx(e, "Не удалось заменить", &s.target));
            undo(&s);
            if let Some((tmp, _)) = &aside {
                let _ = crate::platform::rename_new(tmp, &s.target);
            } else if bin {
                let _ = crate::platform::restore(std::slice::from_ref(&s.target), std::time::SystemTime::now());
            }
            continue;
        }
        if let Some((tmp, _)) = &aside
            && let Err(e) = remove_any(tmp)
        {
            out.failed.push(err_ctx(e, "Заменено, но прежний файл не стёрт и лежит рядом:", tmp));
        }
        if bin && !lost.contains(&s.target) {
            out.replaced.push(s.target.clone());
        }
        if kind == TransferKind::Move
            && let Some(v) = &mut s.copied
        {
            for c in v.iter_mut() {
                if let Some((dst, a, b)) = &mut c.proof
                    && let Ok(rel) = dst.strip_prefix(&s.temp)
                {
                    let root = rel.as_os_str().is_empty();
                    let new = if root { s.target.clone() } else { s.target.join(rel) };
                    // A rename updates ChangeTime for the root file. Check its ID and bytes again.
                    if root
                        && let Some(now) = crate::safety::stamp(&new)
                        && now.id == b.id
                        && now.size == a.size
                        && crate::safety::equal(&c.path, &new, &AtomicBool::new(false))
                    {
                        *b = now;
                    }
                    *dst = new;
                }
            }
            let left = remove_copied(v);
            if !left.is_empty() {
                out.failed.extend(left);
                continue;
            }
        }
        out.done.push((s.src, s.target));
    }
}

/// Свободное временное имя рядом с `target`. Счётчик общий для всех операций программы.
pub fn temp_beside(target: &Path) -> PathBuf {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    loop {
        let n = N.fetch_add(1, Ordering::Relaxed);
        let p = target.with_file_name(format!("~strizh-{}-{n}.tmp", std::process::id()));
        if fs::symlink_metadata(&p).is_err() {
            return p;
        }
    }
}

/// Что делать, если в папке назначения уже есть файл с таким именем.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Policy {
    /// Сохранить оба: «Имя (2).ext».
    KeepBoth,
    /// Заменить; прежний файл уходит в корзину. Папки объединяются.
    Replace,
    /// Пропустить существующие. Папки объединяются.
    Skip,
}

struct Item {
    src: PathBuf,
    target: PathBuf,
    /// На месте `target` лежит прежний файл, который надо убрать.
    replace: bool,
}

#[derive(Default)]
struct Plan {
    items: Vec<Item>,
    merged: Vec<PathBuf>,
    failed: Vec<String>,
    /// Места, которые уже заменит другой файл из этого же набора.
    taken: std::collections::HashSet<PathBuf>,
}

impl Plan {
    fn add(&mut self, src: &Path, target: PathBuf, policy: Policy) {
        let mut put = |target: PathBuf, replace: bool| self.items.push(Item { src: src.to_path_buf(), target, replace });
        let Ok(old) = fs::symlink_metadata(&target) else {
            return put(target, false);
        };
        // Копия рядом с оригиналом или замена папки, внутри которой лежит источник, — только «оба».
        if policy == Policy::KeepBoth || same_path(src, &target) || (!old.is_dir() && src.starts_with(&target)) {
            return put(target, false);
        }
        let src_dir = fs::symlink_metadata(src).map(|m| m.is_dir()).unwrap_or(false);
        if src_dir && old.is_dir() {
            match read_children(src) {
                Ok(v) => {
                    self.merged.push(src.to_path_buf());
                    for p in v {
                        let to = target.join(p.file_name().unwrap_or_default());
                        self.add(&p, to, policy);
                    }
                }
                Err(e) => self.failed.push(err_ctx(e, "Не удалось открыть папку", src)),
            }
        } else if policy == Policy::Replace && src.starts_with(&target) {
            put(target, false);
        } else if policy == Policy::Replace {
            // Два файла с одним именем из разных папок: второй встанет рядом с номером.
            let first = self.taken.insert(PathBuf::from(target.to_string_lossy().to_lowercase()));
            put(target, first);
        }
    }
}

fn read_children(dir: &Path) -> io::Result<Vec<PathBuf>> {
    fs::read_dir(dir)?.map(|e| e.map(|e| e.path())).collect()
}

/// Имя могло оказаться занято к моменту записи — тогда берём следующее свободное.
fn free_target(target: PathBuf) -> PathBuf {
    if fs::symlink_metadata(&target).is_err() {
        return target;
    }
    match (target.parent(), target.file_name()) {
        (Some(d), Some(n)) => unique_path(d, &n.to_string_lossy()),
        _ => target,
    }
}

/// Элементы, для которых в `dest` уже есть другой файл или папка с тем же именем.
pub fn conflicts(sources: &[PathBuf], dest: &Path) -> Vec<(PathBuf, PathBuf)> {
    sources
        .iter()
        .filter_map(|s| {
            let t = dest.join(s.file_name()?);
            (fs::symlink_metadata(&t).is_ok() && !same_path(s, &t)).then(|| (s.clone(), t))
        })
        .collect()
}

impl<'a> Copier<'a> {
    fn new(progress: &'a SharedProgress, cancel: &'a AtomicBool, dest: &Path, kind: TransferKind, trail: Option<Trail>) -> Self {
        Copier {
            progress,
            cancel,
            failed: Vec::new(),
            chain: Vec::new(),
            limit: crate::platform::max_file(dest),
            dest: dest.canonicalize().unwrap_or_else(|_| dest.to_path_buf()),
            kind,
            copied: Vec::new(),
            inside: 0,
            redo: Vec::new(),
            trail,
            resumed: false,
        }
    }

    /// Передаёт накопленное элементу, к которому оно относится.
    fn take(&mut self, w: &mut Work) {
        w.failed.append(&mut self.failed);
        w.redo.append(&mut self.redo);
        w.copied.append(&mut self.copied);
    }

    /// Неудача, которую есть смысл повторить: `shown` — о чём сказать, `src` → `dst` — что повторить.
    fn fail(&mut self, e: io::Error, what: &str, shown: &Path, src: &Path, dst: &Path) -> Result<(), Stop> {
        if offline(&e) || (e.kind() == io::ErrorKind::NotFound && !self.dest.is_dir()) {
            return Err(Stop::Offline);
        }
        if is_full(&e) {
            return Err(Stop::Full);
        }
        self.redo.push(Redo { src: src.into(), dst: dst.into(), why: err_ctx(e, what, shown), inside: self.inside });
        Ok(())
    }

    /// Копирует файл или папку целиком. Неудачи отдельных файлов — в `failed`.
    fn copy(&mut self, src: &Path, dst: &Path) -> Result<(), Stop> {
        wait_if_paused(self.progress, self.cancel);
        if self.cancel.load(Ordering::Relaxed) {
            return Err(Stop::Cancelled);
        }
        let link = match fs::symlink_metadata(src) {
            Ok(m) => m.file_type().is_symlink(),
            Err(e) => return self.fail(e, "Не удалось прочитать", src, src, dst),
        };
        // По ссылке копируем то, на что она указывает.
        let meta = match fs::metadata(src) {
            Ok(m) => m,
            Err(e) if link => {
                self.failed.push(err_ctx(e, "Ссылка никуда не ведёт:", src));
                return Ok(());
            }
            Err(e) => return self.fail(e, "Не удалось прочитать", src, src, dst),
        };
        if self.resumed && (link || (dst.symlink_metadata().is_ok() && crate::safety::stamp(dst).is_none())) {
            self.failed.push(format!("Не удалось безопасно проверить «{}». Пропущено", dst.display()));
            return Ok(());
        }
        if odd_name(src) {
            self.failed.push(format!("«{}»: имя кончается точкой или пробелом, Windows такое не переносит", src.display()));
            return Ok(());
        }
        if !meta.is_dir() {
            let n = (self.failed.len(), self.redo.len());
            let before = if self.kind == TransferKind::Move && !link && self.inside == 0 { crate::safety::stamp(src) } else { None };
            self.file(src, dst, &meta)?;
            if (self.failed.len(), self.redo.len()) == n {
                if self.kind == TransferKind::Move && !link && self.inside == 0 && (before.is_none() || before != crate::safety::stamp(src))
                {
                    self.failed.push(format!("«{}» изменился или недоступен. Исходник сохранён", src.display()));
                    return Ok(());
                }
                self.note(src, dst, if link { CopiedKind::Link } else { CopiedKind::File { len: meta.len(), time: meta.modified().ok() } });
            }
            return Ok(());
        }
        let real = src.canonicalize().unwrap_or_else(|_| src.to_path_buf());
        if link && (self.chain.contains(&real) || self.dest.starts_with(&real)) {
            self.failed.push(format!("Ссылка «{}» ведёт на папку, в которой лежит, — пропущена", src.display()));
            return Ok(());
        }
        let children = match read_children(src) {
            Ok(v) => v,
            Err(e) => return self.fail(e, "Не удалось открыть папку", src, src, dst),
        };
        if let Err(e) = fs::create_dir(dst)
            && !(self.resumed && dst.is_dir())
        {
            return self.fail(e, "Не удалось создать папку", dst, src, dst);
        }
        self.note(src, dst, if link { CopiedKind::Link } else { CopiedKind::Dir });
        self.inside += usize::from(link);
        self.chain.push(real);
        for p in children {
            let to = dst.join(p.file_name().unwrap_or_default());
            self.copy(&p, &to)?;
        }
        self.chain.pop();
        self.inside -= usize::from(link);
        // Дату и свойства ставим последними: запись файлов внутрь их меняет.
        if !self.resumed {
            crate::platform::copy_dir_props(src, dst, self.kind == TransferKind::Move);
        }
        Ok(())
    }

    fn note(&mut self, path: &Path, dst: &Path, kind: CopiedKind) {
        if self.kind == TransferKind::Move && self.inside == 0 {
            let proof = if matches!(kind, CopiedKind::File { .. }) {
                let (Some(a), Some(b)) = (crate::safety::stamp(path), crate::safety::stamp(dst)) else {
                    self.failed.push(format!("Не удалось проверить «{}». Исходник сохранён", path.display()));
                    return;
                };
                if a.id == b.id || a.size != b.size || (self.resumed && !crate::safety::equal(path, dst, self.cancel)) {
                    self.failed.push(format!("«{}» отличается от копии. Исходник сохранён", path.display()));
                    return;
                }
                Some((dst.to_owned(), a, b))
            } else {
                None
            };
            self.copied.push(Copied { path: path.to_path_buf(), kind, proof });
        }
    }

    fn file(&mut self, src: &Path, dst: &Path, meta: &fs::Metadata) -> Result<(), Stop> {
        self.progress.lock().unwrap().current = src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if self.limit.is_some_and(|l| meta.len() > l) {
            let size = crate::fs_model::format_size(meta.len());
            self.failed.push(format!(
                "«{}» ({size}) не поместится: диск в формате FAT32 хранит файлы только до 4 ГБ. Отформатируйте его в exFAT или NTFS",
                src.display()
            ));
            self.progress.lock().unwrap().done_bytes += meta.len();
            return Ok(());
        }
        if self.resumed && fs::symlink_metadata(dst).is_ok() {
            if self.kind == TransferKind::Move || crate::safety::equal(src, dst, self.cancel) {
                let mut p = self.progress.lock().unwrap();
                p.done_bytes += meta.len();
                p.done_files += 1;
                return Ok(());
            }
            self.failed.push(format!("«{}» отличается от исходного или недоступен. Обе версии сохранены", dst.display()));
            return Ok(());
        }
        let mut staging = self.trail.as_ref().map(|_| temp_beside(dst));
        let (progress, cancel) = (self.progress, self.cancel);
        let asks = progress.lock().unwrap().interactive;
        let mut last;
        // Если под этим именем за секунду до нас что-то появилось, это ошибка, а не повод затереть.
        loop {
            let output = staging.as_deref().unwrap_or(dst);
            if let Some(t) = &mut self.trail {
                t.writing(output).map_err(|_| Stop::Journal)?;
            }
            last = 0;
            let mut step = |done: u64| {
                progress.lock().unwrap().done_bytes += done.saturating_sub(last);
                #[cfg(test)]
                if done > 0 && done < meta.len() && progress.lock().unwrap().exit_during_copy {
                    std::process::exit(75);
                }
                last = last.max(done);
                wait_if_paused(progress, cancel);
                !cancel.load(Ordering::Relaxed)
            };
            #[cfg(test)]
            let planned = {
                let mut p = progress.lock().unwrap();
                (p.fail_once.as_deref() == Some(src)).then(|| p.fail_once = None).is_some()
            };
            #[cfg(not(test))]
            let planned = false;
            #[cfg(test)]
            let injected = progress.lock().unwrap().inject_error.take();
            #[cfg(not(test))]
            let injected: Option<i32> = None;
            let r = if let Some(code) = injected {
                #[cfg(test)]
                if staging.is_some() {
                    fs::write(output, b"partial").unwrap();
                }
                Err(io::Error::from_raw_os_error(code))
            } else if planned {
                Err(io::ErrorKind::BrokenPipe.into())
            } else {
                crate::platform::copy_big(src, output, &mut step)
            };
            let Err(e) = r else { break };
            // A partial path may have been reused. Leave any unverified remnants alone.
            progress.lock().unwrap().done_bytes -= last;
            if cancel.load(Ordering::Relaxed) {
                return Err(Stop::Cancelled);
            }
            if asks && is_full(&e) {
                let need = crate::fs_model::format_size(meta.len());
                let line = format!("На диске кончилось место: не поместился «{}» ({need})", src.display());
                if ask(progress, cancel, Ask { lines: vec![line], full: true }) {
                    if staging.is_some() {
                        staging = Some(temp_beside(dst));
                    }
                    continue;
                }
                return Err(if cancel.load(Ordering::Relaxed) { Stop::Cancelled } else { Stop::Full });
            }
            return self.fail(e, "Не удалось скопировать", src, src, dst);
        }
        if let Some(tmp) = staging {
            if let Err(e) = crate::platform::rename_new(&tmp, dst) {
                if offline(&e) || !self.dest.is_dir() {
                    return Err(Stop::Offline);
                }
                if is_full(&e) {
                    return Err(Stop::Full);
                }
                self.failed.push(format!(
                    "Не удалось сохранить «{}»: {}. Копия оставлена в «{}»",
                    dst.display(),
                    humanize_io(&e),
                    tmp.display()
                ));
                return Ok(());
            }
        }
        progress.lock().unwrap().done_bytes += meta.len().saturating_sub(last);
        self.progress.lock().unwrap().done_files += 1;
        Ok(())
    }
}

/// Имя с точкой или пробелом на конце. Обычные вызовы Windows отбрасывают их, и вместо «отчёт.»
/// задели бы соседний «отчёт».
pub fn odd_name(p: &Path) -> bool {
    cfg!(windows) && p.file_name().is_some_and(|n| n.to_string_lossy().ends_with(['.', ' ']))
}

pub fn remove_any(p: &Path) -> io::Result<()> {
    let exact = if odd_name(p) { crate::platform::verbatim(p) } else { p.to_path_buf() };
    let p = exact.as_path();
    let meta = fs::symlink_metadata(p)?;
    if meta.file_type().is_symlink() {
        // Ссылки на папки удаляем как ссылки, не трогая цель.
        fs::remove_file(p).or_else(|_| fs::remove_dir(p))
    } else if meta.is_dir() {
        fs::remove_dir_all(p)
    } else {
        fs::remove_file(p).or_else(|e| {
            // «Только чтение» мешает удалить файл в Windows.
            let mut perm = meta.permissions();
            if !(cfg!(windows) && perm.readonly()) {
                return Err(e);
            }
            #[allow(clippy::permissions_set_readonly_false)]
            perm.set_readonly(false);
            fs::set_permissions(p, perm)?;
            fs::remove_file(p)
        })
    }
}

/// Удаление без корзины. Неудача с одним элементом не мешает удалить остальные.
pub fn delete_permanently(paths: &[PathBuf]) -> Result<(), String> {
    let bad: Vec<String> = paths.iter().filter_map(|p| remove_any(p).err().map(|e| err_ctx(e, "Не удалось удалить", p))).collect();
    if bad.is_empty() { Ok(()) } else { Err(brief(&bad)) }
}

/// Несколько ошибок одной строкой: первая и сколько ещё.
pub fn brief(bad: &[String]) -> String {
    match bad {
        [] => String::new(),
        [one] => one.clone(),
        [one, rest @ ..] => format!("{one} (и ещё ошибок: {})", rest.len()),
    }
}

/// Удаление в корзину.
pub fn move_to_trash(paths: &[PathBuf]) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }
    crate::platform::recycle(paths)
}

pub fn create_folder(dir: &Path) -> Result<PathBuf, String> {
    let p = unique_path(dir, "Новая папка");
    fs::create_dir(&p).map_err(|e| err_ctx(e, "Не удалось создать папку", &p))?;
    Ok(p)
}

pub fn create_named_folder(dir: &Path, name: &str) -> Result<PathBuf, String> {
    validate_name(name)?;
    let p = dir.join(name);
    if fs::symlink_metadata(&p).is_ok() {
        return Err(format!("«{name}» здесь уже есть"));
    }
    fs::create_dir(&p).map_err(|e| err_ctx(e, "Не удалось создать папку", &p))?;
    Ok(p)
}

/// Переименование, которое ничего не затирает, но разрешает сменить регистр букв.
pub fn rename_exact(from: &Path, to: &Path) -> io::Result<()> {
    if cfg!(windows) && from != to && from.to_string_lossy().to_lowercase() == to.to_string_lossy().to_lowercase() {
        return fs::rename(from, to);
    }
    crate::platform::rename_new(from, to)
}

/// Переименование. Разрешает смену регистра букв («file» -> «File») на нечувствительных ФС.
pub fn rename(path: &Path, new_name: &str) -> Result<PathBuf, String> {
    validate_name(new_name)?;
    let parent = path.parent().ok_or("Нельзя переименовать корень диска")?;
    let target = parent.join(new_name);
    if target == path {
        return Ok(target);
    }
    let only_case = path.file_name().map(|n| n.to_string_lossy().to_lowercase() == new_name.to_lowercase()).unwrap_or(false);
    if target.exists() && !only_case {
        return Err(format!("Элемент с именем «{new_name}» уже существует"));
    }
    let from = if odd_name(path) { crate::platform::verbatim(path) } else { path.to_path_buf() };
    let r = if only_case { fs::rename(from, &target) } else { crate::platform::rename_new(&from, &target) };
    r.map_err(|e| err_ctx(e, "Не удалось переименовать", path))?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    #[test]
    fn preview13_preflight() {
        let t = tempfile::tempdir().unwrap();
        let n = crate::platform::free_space(t.path()).unwrap();
        assert!(n < u64::MAX);
        assert!(check_space(t.path(), u64::MAX).unwrap_err().contains("Не хватает"));
        assert!(check_space(t.path(), 0).is_ok());
    }
    #[test]
    fn preview13_copy_disappears_before_cleanup() {
        for replace in [false, true] {
            let t = tempfile::tempdir().unwrap();
            let src = t.path().join("a");
            let dst = t.path().join("b");
            write(&src.join("1"), "one");
            write(&src.join("2"), "two");
            let p = prog();
            let cancel = AtomicBool::new(false);
            let mut copier = Copier::new(&p, &cancel, t.path(), TransferKind::Move, None);
            assert!(copier.copy(&src, &dst).is_ok());
            assert!(copier.failed.is_empty());
            fs::rename(dst.join("1"), t.path().join("elsewhere")).unwrap();
            if replace {
                write(&dst.join("1"), "new");
            }
            assert!(!remove_copied(&copier.copied).is_empty());
            assert_eq!(fs::read(src.join("1")).unwrap(), b"one");
            assert_eq!(fs::read(src.join("2")).unwrap(), b"two");
        }
    }
    #[cfg(windows)]
    #[test]
    fn preview13_locked_move() {
        use std::os::windows::fs::OpenOptionsExt;
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("a");
        let dst = t.path().join("d");
        write(&src, "hold");
        fs::create_dir(&dst).unwrap();
        let lock = fs::OpenOptions::new().read(true).share_mode(0).open(&src).unwrap();
        let r = report(std::slice::from_ref(&src), &dst, TransferKind::Move, Policy::KeepBoth);
        assert!(r.done.is_empty() && !r.failed.is_empty() && !dst.join("a").exists());
        drop(lock);
        assert_eq!(fs::read(&src).unwrap(), b"hold");
        let r = report(std::slice::from_ref(&src), &dst, TransferKind::Move, Policy::KeepBoth);
        assert!(r.failed.is_empty() && !src.exists());
        assert_eq!(fs::read(dst.join("a")).unwrap(), b"hold");
    }

    use super::*;

    /// Скорость копирования множества мелких файлов с дневником и без: `cargo test --release -- --ignored --nocapture perf_`
    #[test]
    #[ignore]
    fn perf_copy_3000_small() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir(t.path().join("s")).unwrap();
        for i in 0..3000 {
            fs::write(t.path().join("s").join(format!("файл {i}.txt")), vec![b'x'; 4096]).unwrap();
        }
        for (name, interactive) in [("без дневника", false), ("с дневником", true)] {
            let p = prog();
            p.lock().unwrap().interactive = interactive;
            let d = t.path().join(name);
            fs::create_dir(&d).unwrap();
            let t0 = std::time::Instant::now();
            let r = transfer_report(&[t.path().join("s")], &d, TransferKind::Copy, Policy::KeepBoth, &p, &AtomicBool::new(false)).unwrap();
            let took = t0.elapsed();
            println!("3000 файлов по 4 КБ, {name}: {took:?}");
            assert!(r.failed.is_empty());
            assert!(took.as_secs() < 60, "копирование слишком медленное: {took:?}");
        }
    }

    fn prog() -> SharedProgress {
        Arc::new(Mutex::new(Progress::default()))
    }

    fn write(p: &Path, s: &str) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, s).unwrap();
    }

    #[test]
    fn copy_tree_and_conflicts() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src");
        write(&src.join("a.txt"), "A");
        write(&src.join("sub/b.txt"), "BB");
        let dst = t.path().join("dst");
        fs::create_dir(&dst).unwrap();
        let cancel = AtomicBool::new(false);
        let p = prog();

        let out = transfer(std::slice::from_ref(&src), &dst, TransferKind::Copy, Policy::KeepBoth, &p, &cancel).unwrap();
        assert_eq!(out, vec![(src.clone(), dst.join("src"))]);
        assert_eq!(fs::read_to_string(dst.join("src/sub/b.txt")).unwrap(), "BB");
        let pr = p.lock().unwrap().clone();
        assert_eq!((pr.total_files, pr.done_files, pr.total_bytes, pr.done_bytes), (2, 2, 3, 3));
        assert!((pr.fraction() - 1.0).abs() < 1e-6);

        // Повторная вставка — без перезаписи, с суффиксом.
        let out2 = transfer(std::slice::from_ref(&src), &dst, TransferKind::Copy, Policy::KeepBoth, &prog(), &cancel).unwrap();
        assert_eq!(out2[0].1, dst.join("src (2)"));
        let out3 = transfer(&[src.join("a.txt")], &dst, TransferKind::Copy, Policy::KeepBoth, &prog(), &cancel).unwrap();
        let out4 = transfer(&[src.join("a.txt")], &dst, TransferKind::Copy, Policy::KeepBoth, &prog(), &cancel).unwrap();
        assert_eq!(out3[0].1, dst.join("a.txt"));
        assert_eq!(out4[0].1, dst.join("a (2).txt"));
        assert!(src.exists(), "копирование не трогает источник");
    }

    #[test]
    fn move_and_noop_same_dir() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("x.bin");
        write(&f, "data");
        let dst = t.path().join("d");
        fs::create_dir(&dst).unwrap();
        let cancel = AtomicBool::new(false);
        // Перемещение в ту же папку — no-op.
        let r = transfer(std::slice::from_ref(&f), t.path(), TransferKind::Move, Policy::KeepBoth, &prog(), &cancel).unwrap();
        assert!(r.is_empty());
        assert!(f.exists());
        let r = transfer(std::slice::from_ref(&f), &dst, TransferKind::Move, Policy::KeepBoth, &prog(), &cancel).unwrap();
        assert_eq!(r, vec![(f.clone(), dst.join("x.bin"))]);
        assert!(!f.exists());
        assert_eq!(fs::read(dst.join("x.bin")).unwrap(), b"data");
    }

    #[test]
    fn refuse_copy_into_itself() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("a");
        fs::create_dir_all(a.join("inner")).unwrap();
        let cancel = AtomicBool::new(false);
        let e = transfer(std::slice::from_ref(&a), &a.join("inner"), TransferKind::Copy, Policy::KeepBoth, &prog(), &cancel).unwrap_err();
        assert!(e.contains("внутрь"), "{e}");
        let e = transfer(std::slice::from_ref(&a), &a, TransferKind::Move, Policy::KeepBoth, &prog(), &cancel).unwrap_err();
        assert!(e.contains("внутрь"), "{e}");
    }

    #[test]
    fn large_file_chunked_and_cancel() {
        let t = tempfile::tempdir().unwrap();
        let big = t.path().join("big.dat");
        let data: Vec<u8> = (0..(6u32 << 20)).map(|i| (i % 251) as u8).collect();
        fs::write(&big, &data).unwrap();
        let dst = t.path().join("out");
        fs::create_dir(&dst).unwrap();
        let ok =
            transfer(std::slice::from_ref(&big), &dst, TransferKind::Copy, Policy::KeepBoth, &prog(), &AtomicBool::new(false)).unwrap();
        assert_eq!(fs::read(&ok[0].1).unwrap(), data);

        let cancelled = AtomicBool::new(true);
        let e = transfer(std::slice::from_ref(&big), &dst, TransferKind::Copy, Policy::KeepBoth, &prog(), &cancelled).unwrap_err();
        assert!(e.contains("отменена"));
        assert!(!dst.join("big (2).dat").exists(), "недокопированный файл должен удаляться");
    }

    #[test]
    fn create_rename_delete() {
        let t = tempfile::tempdir().unwrap();
        let f1 = create_folder(t.path()).unwrap();
        let f2 = create_folder(t.path()).unwrap();
        assert_eq!(f1.file_name().unwrap(), "Новая папка");
        assert_eq!(f2.file_name().unwrap(), "Новая папка (2)");
        let txt = t.path().join("a.txt");
        fs::write(&txt, "").unwrap();
        assert!(txt.is_file());

        let r = rename(&f1, "Проекты").unwrap();
        assert_eq!(r, t.path().join("Проекты"));
        assert!(rename(&r, "Новая папка (2)").unwrap_err().contains("уже существует"));
        assert!(rename(&r, "bad:name").is_err());
        let same = rename(&r, "Проекты").unwrap();
        assert_eq!(same, r);
        let cased = rename(&r, "проекты").unwrap();
        assert!(cased.exists());

        delete_permanently(&[cased.clone(), txt.clone()]).unwrap();
        assert!(!cased.exists() && !txt.exists());
    }

    #[test]
    fn measure_counts() {
        let t = tempfile::tempdir().unwrap();
        write(&t.path().join("a/b/c.txt"), "12345");
        write(&t.path().join("a/d.txt"), "1");
        assert_eq!(measure(&[t.path().join("a")]), (2, 6));
        assert_eq!(measure_cancellable(&[t.path().join("a")], &AtomicBool::new(false)), Some((2, 6)));
        assert_eq!(measure_cancellable(&[t.path().join("a")], &AtomicBool::new(true)), None);
    }

    #[test]
    fn trash_roundtrip() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("to_trash.txt");
        write(&f, "bye");
        match move_to_trash(std::slice::from_ref(&f)) {
            Ok(()) => assert!(!f.exists()),
            // В песочнице CI корзины может не быть — тогда ошибка должна быть понятной.
            Err(e) => assert!(!e.is_empty()),
        }
    }

    #[test]
    fn conflict_policies() {
        let t = tempfile::tempdir().unwrap();
        let (src, dst) = (t.path().join("src"), t.path().join("dst"));
        let c = AtomicBool::new(false);
        for (base, tag) in [(&src, "новый"), (&dst, "старый")] {
            fs::create_dir_all(base.join("папка")).unwrap();
            fs::write(base.join("папка/общий.txt"), tag).unwrap();
        }
        fs::write(src.join("папка/только в src.txt"), "1").unwrap();
        fs::write(dst.join("папка/только в dst.txt"), "2").unwrap();
        let f = src.join("папка");
        assert_eq!(conflicts(std::slice::from_ref(&f), &dst).len(), 1);
        assert!(conflicts(std::slice::from_ref(&f), &src).is_empty(), "сам с собой — не конфликт");

        // Пропустить: существующее не тронуто, новое добавлено в ту же папку.
        transfer(std::slice::from_ref(&f), &dst, TransferKind::Copy, Policy::Skip, &prog(), &c).unwrap();
        assert_eq!(fs::read_to_string(dst.join("папка/общий.txt")).unwrap(), "старый");
        assert!(dst.join("папка/только в src.txt").is_file());
        assert!(dst.join("папка/только в dst.txt").is_file());

        // Пропустить при перемещении: пропущенный файл остаётся на месте вместе с папкой.
        let r = transfer(std::slice::from_ref(&f), &dst, TransferKind::Move, Policy::Skip, &prog(), &c).unwrap();
        assert!(r.is_empty());
        assert!(f.join("общий.txt").is_file());
    }

    fn report(src: &[PathBuf], dst: &Path, kind: TransferKind, policy: Policy) -> Report {
        transfer_report(src, dst, kind, policy, &prog(), &AtomicBool::new(false)).unwrap()
    }

    #[test]
    fn same_names_from_two_folders_replace_once() {
        for kind in [TransferKind::Copy, TransferKind::Move] {
            let t = tempfile::tempdir().unwrap();
            let p = |n: &str| t.path().join(n);
            write(&p("a/x.txt"), "а");
            write(&p("b/x.txt"), "б");
            write(&p("d/x.txt"), "прежний");
            let r = report(&[p("a/x.txt"), p("b/x.txt")], &p("d"), kind, Policy::Replace);
            assert!(r.failed.is_empty(), "{:?}", r.failed);
            assert_eq!((r.done.len(), r.replaced.len()), (2, 1));
            let both: Vec<String> = ["d/x.txt", "d/x (2).txt"].iter().map(|n| fs::read_to_string(p(n)).unwrap()).collect();
            assert_eq!(both, ["а", "б"]);
            assert_eq!(fs::read_dir(p("d")).unwrap().count(), 2, "временных файлов не осталось");
            assert_eq!(p("a/x.txt").exists(), kind == TransferKind::Copy);
            // Отмена возвращает и прежний файл.
            let main = if kind == TransferKind::Copy {
                crate::history::UndoOp::Created(r.done.iter().map(|d| d.1.clone()).collect())
            } else {
                crate::history::UndoOp::Moved(r.done.clone())
            };
            if cfg!(not(windows)) {
                let (res, left) = crate::history::undo(
                    crate::history::UndoOp::Many(vec![main, crate::history::UndoOp::Trashed(r.replaced, r.at)]).guard(),
                );
                assert!(res.is_ok() && left.is_none(), "{res:?}");
                assert_eq!(fs::read_to_string(p("d/x.txt")).unwrap(), "прежний");
                assert!(p("a/x.txt").exists());
            }
        }
    }

    #[test]
    fn replace_keeps_old_file_when_new_one_fails() {
        let t = tempfile::tempdir().unwrap();
        let p = |n: &str| t.path().join(n);
        write(&p("d/x"), "важное");
        // Источник пропал, пока человек думал над вопросом.
        let r = report(&[p("нет/x")], &p("d"), TransferKind::Copy, Policy::Replace);
        assert_eq!((r.done.len(), r.failed.len(), r.replaced.len()), (0, 1, 0));
        assert_eq!(fs::read_to_string(p("d/x")).unwrap(), "важное");
        assert_eq!(fs::read_dir(p("d")).unwrap().count(), 1);
    }

    #[test]
    fn one_bad_file_does_not_stop_the_rest() {
        let t = tempfile::tempdir().unwrap();
        let p = |n: &str| t.path().join(n);
        write(&p("a.txt"), "1");
        write(&p("c.txt"), "3");
        fs::create_dir(p("d")).unwrap();
        for kind in [TransferKind::Copy, TransferKind::Move] {
            let r = report(&[p("a.txt"), p("нет.txt"), p("c.txt")], &p("d"), kind, Policy::KeepBoth);
            assert_eq!((r.done.len(), r.failed.len()), (2, 1));
            assert!(r.failed[0].contains("нет.txt"));
        }
        let cancel = AtomicBool::new(true);
        let r = transfer_report(&[p("d/a.txt")], t.path(), TransferKind::Copy, Policy::KeepBoth, &prog(), &cancel).unwrap();
        assert!(r.cancelled && r.done.is_empty() && !p("a.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn links_are_followed_but_not_in_circles() {
        use std::os::unix::fs::symlink;
        let t = tempfile::tempdir().unwrap();
        let p = |n: &str| t.path().join(n);
        write(&p("real/внутри.txt"), "1");
        write(&p("s/a.txt"), "1");
        symlink(p("real"), p("s/link")).unwrap();
        fs::create_dir(p("d")).unwrap();
        let r = report(&[p("s")], &p("d"), TransferKind::Copy, Policy::KeepBoth);
        assert!(r.failed.is_empty(), "{:?}", r.failed);
        assert!(p("d/s/link/внутри.txt").exists() && p("d/s/a.txt").exists());
        symlink(p("s"), p("s/круг")).unwrap();
        symlink(p("нет"), p("s/пусто")).unwrap();
        let r = report(&[p("s")], &p("d"), TransferKind::Copy, Policy::KeepBoth);
        assert_eq!((r.done.len(), r.failed.len()), (1, 2), "{:?}", r.failed);
        // Удаление ссылки не трогает то, на что она указывает.
        delete_permanently(&[p("s/link")]).unwrap();
        assert!(p("real/внутри.txt").exists());
    }

    /// Перенос на другой диск: не всё прочиталось — исходная папка цела.
    #[cfg(target_os = "linux")]
    #[test]
    fn incomplete_move_keeps_the_source() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir_in("/dev/shm").unwrap());
        write(&a.path().join("s/ok.txt"), "1");
        std::os::unix::fs::symlink("/нет такого", a.path().join("s/плохой")).unwrap();
        write(&a.path().join("большой"), "1");
        fs::write(a.path().join("большой"), vec![1u8; 5 << 20]).unwrap();
        fs::set_permissions(a.path().join("большой"), std::os::unix::fs::PermissionsExt::from_mode(0o444)).unwrap();
        let r = report(&[a.path().join("s"), a.path().join("большой")], b.path(), TransferKind::Move, Policy::KeepBoth);
        assert!(a.path().join("s/ok.txt").exists() && b.path().join("s/ok.txt").exists());
        assert_eq!((r.done.len(), r.failed.len()), (1, 2), "{:?}", r.failed);
        assert!(fs::metadata(b.path().join("большой")).unwrap().permissions().readonly(), "«только чтение» сохранилось");
    }

    /// Перенос на другой диск не стирает то, что изменили или добавили, пока он шёл.
    #[cfg(target_os = "linux")]
    #[test]
    fn move_keeps_what_changed_meanwhile() {
        for policy in [Policy::KeepBoth, Policy::Replace] {
            let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir_in("/dev/shm").unwrap());
            let s = a.path().join("s");
            for i in 0..5 {
                write(&s.join(format!("a{i}.txt")), "старое");
            }
            write(&s.join("папка/внутри.txt"), "1");
            write(&a.path().join("чужое/важное.txt"), "1");
            std::os::unix::fs::symlink(a.path().join("чужое"), s.join("ссылка")).unwrap();
            if policy == Policy::Replace {
                write(&b.path().join("s"), "прежний файл");
            }
            let (pr, cancel, pr2, src, dst) = (prog(), Arc::new(AtomicBool::new(false)), prog(), s.clone(), b.path().to_path_buf());
            drop(pr2);
            // Большой файл читается последним по времени: останавливаемся на нём.
            let big = s.join("big.bin");
            fs::write(&big, vec![1u8; 40 << 20]).unwrap();
            let (pr1, c1) = (pr.clone(), cancel.clone());
            let job = std::thread::spawn(move || transfer_report(&[src], &dst, TransferKind::Move, policy, &pr1, &c1).unwrap());
            while pr.lock().unwrap().done_files == 0 && !job.is_finished() {
                std::hint::spin_loop();
            }
            pr.lock().unwrap().paused = true;
            std::thread::sleep(std::time::Duration::from_millis(150));
            assert!(!job.is_finished());
            for i in 0..5 {
                fs::write(s.join(format!("a{i}.txt")), "новая правка").unwrap();
            }
            write(&s.join("папка/новый.txt"), "новый");
            pr.lock().unwrap().paused = false;
            let r = job.join().unwrap();
            // Каждая правка цела хотя бы в одном месте.
            for i in 0..5 {
                let n = format!("a{i}.txt");
                let ok = [s.join(&n), b.path().join("s").join(&n)].iter().any(|p| fs::read_to_string(p).is_ok_and(|t| t == "новая правка"));
                assert!(ok, "{n}: {:?}", r.failed);
            }
            let new = [s.join("папка/новый.txt"), b.path().join("s/папка/новый.txt")];
            assert!(new.iter().any(|p| p.exists()), "{:?}", r.failed);
            assert!(a.path().join("чужое/важное.txt").exists(), "ссылку убираем, её цель — нет");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn move_between_disks_leaves_nothing() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir_in("/dev/shm").unwrap());
        write(&a.path().join("s/x/y.txt"), "1");
        fs::create_dir(a.path().join("s/пустая")).unwrap();
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_500_000_000);
        fs::File::open(a.path().join("s/x")).unwrap().set_modified(old).unwrap();
        let r = report(&[a.path().join("s")], b.path(), TransferKind::Move, Policy::KeepBoth);
        assert!(r.failed.is_empty() && r.done.len() == 1, "{:?}", r.failed);
        assert!(!a.path().join("s").exists() && b.path().join("s/пустая").is_dir());
        assert_eq!(fs::metadata(b.path().join("s/x")).unwrap().modified().unwrap(), old, "дата папки сохранилась");
    }

    /// Пока идёт перенос с заменой, ни у одного файла нет временного имени, которое можно потерять.
    #[cfg(target_os = "linux")]
    #[test]
    fn replace_keeps_real_names_until_the_end() {
        let (a, far) = (tempfile::tempdir().unwrap(), tempfile::tempdir_in("/dev/shm").unwrap());
        let p = |n: &str| a.path().join(n);
        write(&p("s/мой.txt"), "мой");
        write(&p("d/мой.txt"), "прежний");
        write(&p("d/1.txt"), "1");
        write(&p("d/2.txt"), "2");
        write(&p("d/big.bin"), "прежний");
        fs::write(far.path().join("big.bin"), vec![1u8; 60 << 20]).unwrap();
        let (pr, cancel) = (prog(), Arc::new(AtomicBool::new(false)));
        let (pr1, c1, src, dst) = (pr.clone(), cancel.clone(), vec![p("s/мой.txt"), far.path().join("big.bin")], p("d"));
        let job = std::thread::spawn(move || transfer_report(&src, &dst, TransferKind::Move, Policy::Replace, &pr1, &c1).unwrap());
        while pr.lock().unwrap().done_bytes == 0 && !job.is_finished() {
            std::hint::spin_loop();
        }
        pr.lock().unwrap().paused = true;
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert_eq!(fs::read_to_string(p("s/мой.txt")).unwrap(), "мой", "источник ждёт под своим именем");
        crate::batch::apply(&[(p("d/1.txt"), p("d/2.txt")), (p("d/2.txt"), p("d/1.txt"))]).unwrap();
        pr.lock().unwrap().paused = false;
        let r = job.join().unwrap();
        assert!(r.failed.is_empty(), "{:?}", r.failed);
        assert_eq!(fs::read_to_string(p("d/мой.txt")).unwrap(), "мой");
        assert_eq!(fs::metadata(p("d/big.bin")).unwrap().len(), 60 << 20);
        assert_eq!(fs::read_to_string(p("d/1.txt")).unwrap(), "2");
        assert_eq!(fs::read_dir(p("d")).unwrap().count(), 4);
    }

    #[test]
    fn pause_stops_and_continues() {
        let t = tempfile::tempdir().unwrap();
        let p = |n: &str| t.path().join(n);
        for i in 0..5 {
            write(&p(&format!("s/{i}")), "1");
        }
        fs::create_dir(p("d")).unwrap();
        let (pr, cancel) = (prog(), Arc::new(AtomicBool::new(false)));
        pr.lock().unwrap().paused = true;
        let (pr2, c2, src, dst) = (pr.clone(), cancel.clone(), p("s"), p("d"));
        let job = std::thread::spawn(move || transfer_report(&[src], &dst, TransferKind::Copy, Policy::KeepBoth, &pr2, &c2).unwrap());
        std::thread::sleep(std::time::Duration::from_millis(150));
        assert_eq!((pr.lock().unwrap().done_files, p("d/s").exists()), (0, false));
        pr.lock().unwrap().paused = false;
        assert_eq!(job.join().unwrap().done.len(), 1);
        assert_eq!(pr.lock().unwrap().done_files, 5);
    }
}
