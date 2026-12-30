//! Архивы: сжатие в ZIP, извлечение и просмотр как папки. Чтение форматов — в `unpack.rs`.

use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::fs_model::unique_path;
use crate::ops::Policy;
use crate::ops::{SharedProgress, humanize_io, measure};
use crate::unpack;

const CHUNK: usize = 256 * 1024;

fn cancelled() -> String {
    "Операция отменена".into()
}

/// Имя архива по умолчанию: «отчёт.zip» для одного элемента, «Архив.zip» — для нескольких.
pub fn default_archive_name(sources: &[PathBuf]) -> String {
    if sources.len() == 1 {
        let p = &sources[0];
        let stem = if p.is_dir() {
            p.file_name().map(|n| n.to_string_lossy().into_owned())
        } else {
            p.file_stem().map(|n| n.to_string_lossy().into_owned())
        };
        if let Some(s) = stem.filter(|s| !s.is_empty()) {
            return format!("{s}.zip");
        }
    }
    "Архив.zip".into()
}

fn copy_with_progress(r: &mut impl Read, w: &mut impl Write, progress: &SharedProgress, cancel: &AtomicBool) -> Result<(), String> {
    let mut buf = vec![0u8; CHUNK];
    loop {
        crate::ops::wait_if_paused(progress, cancel);
        if cancel.load(Ordering::Relaxed) {
            return Err(cancelled());
        }
        let n = r.read(&mut buf).map_err(|e| humanize_io(&e))?;
        if n == 0 {
            return Ok(());
        }
        w.write_all(&buf[..n]).map_err(|e| humanize_io(&e))?;
        progress.lock().unwrap().done_bytes += n as u64;
    }
}

/// Степень сжатия.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Level {
    Store,
    Fast,
    Normal,
    Max,
}

impl Level {
    pub const ALL: [(Level, &'static str); 4] =
        [(Level::Store, "Без сжатия"), (Level::Fast, "Быстро"), (Level::Normal, "Обычно"), (Level::Max, "Максимум")];

    fn options(self, ext: &str) -> SimpleFileOptions {
        // Фото, видео и архивы уже сжаты: повторное сжатие тратит время и почти ничего не даёт.
        const PACKED: &[&str] = &[
            "jpg", "jpeg", "png", "gif", "webp", "heic", "avif", "mp4", "mkv", "avi", "mov", "webm", "mp3", "m4a", "ogg", "flac", "zip",
            "7z", "rar", "gz", "xz", "zst", "jar", "apk", "docx", "xlsx", "pptx",
        ];
        let o = SimpleFileOptions::default().large_file(true);
        match self {
            Level::Store => o.compression_method(CompressionMethod::Stored),
            Level::Max => o.compression_method(CompressionMethod::Deflated).compression_level(Some(9)),
            _ if PACKED.contains(&ext) => o.compression_method(CompressionMethod::Stored),
            Level::Fast => o.compression_method(CompressionMethod::Deflated).compression_level(Some(1)),
            Level::Normal => o.compression_method(CompressionMethod::Deflated),
        }
    }
}

fn mtime_for_zip(meta: &fs::Metadata) -> Option<zip::DateTime> {
    use chrono::{Datelike, Timelike};
    let t: chrono::DateTime<chrono::Local> = meta.modified().ok()?.into();
    let y = u16::try_from(t.year()).ok()?;
    zip::DateTime::from_date_and_time(y, t.month() as u8, t.day() as u8, t.hour() as u8, t.minute() as u8, t.second().min(59) as u8).ok()
}

/// Сжимает `sources` в новый архив `name` в папке `dest_dir`. Возвращает путь к архиву.
pub fn compress(
    sources: &[PathBuf],
    dest_dir: &Path,
    name: &str,
    level: Level,
    progress: &SharedProgress,
    cancel: &AtomicBool,
) -> Result<PathBuf, String> {
    if sources.is_empty() {
        return Err("Нечего сжимать".into());
    }
    let (files, bytes) = measure(sources);
    {
        let mut p = progress.lock().unwrap();
        // Архивов может быть несколько подряд — каждый считаем заново.
        let notes = std::mem::take(&mut p.notes);
        *p = crate::ops::Progress { total_files: files, total_bytes: bytes, notes, paused: p.paused, ..Default::default() };
    }
    if !dest_dir.is_dir() {
        return Err(format!("Папка назначения недоступна: {}", dest_dir.display()));
    }
    let target = unique_path(dest_dir, name);
    // Архив на замену готовим во временной папке: её тоже не упаковываем.
    let stage = target.parent().filter(|d| d.file_name().is_some_and(|n| n.to_string_lossy().starts_with("~Стриж (сжатие)")));
    let result = (|| -> Result<(), String> {
        let f = File::create_new(&target).map_err(|e| format!("Не удалось создать архив: {}", humanize_io(&e)))?;
        let mut zw = ZipWriter::new(BufWriter::new(f));
        let mut added = 0;
        for src in sources {
            let base = src.parent().unwrap_or(Path::new(""));
            // Вторым — цепочка настоящих папок над элементом: ссылка по кругу не должна зациклить сжатие.
            let mut stack: Vec<(PathBuf, Vec<PathBuf>)> = vec![(src.clone(), Vec::new())];
            while let Some((p, chain)) = stack.pop() {
                if cancel.load(Ordering::Relaxed) {
                    return Err(cancelled());
                }
                // Не упаковываем сам создаваемый архив.
                if p == target || Some(p.as_path()) == stage {
                    continue;
                }
                let note = |why: &str| progress.lock().unwrap().notes.push(format!("«{}» пропущен: {why}", p.display()));
                let rel = p.strip_prefix(base).unwrap_or(&p);
                let name = rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/");
                // По ссылке берём то, на что она указывает.
                let meta = match fs::metadata(&p) {
                    Ok(m) => m,
                    Err(e) => {
                        note(&humanize_io(&e));
                        continue;
                    }
                };
                let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
                let mut opts = level.options(&ext);
                if let Some(t) = mtime_for_zip(&meta) {
                    opts = opts.last_modified_time(t);
                }
                if meta.is_dir() {
                    let real = p.canonicalize().unwrap_or_else(|_| p.clone());
                    if chain.contains(&real) {
                        note("ссылка ведёт на папку, в которой лежит");
                        continue;
                    }
                    let mut children = Vec::new();
                    match fs::read_dir(&p) {
                        Ok(rd) => {
                            for e in rd {
                                match e {
                                    Ok(e) => children.push(e.path()),
                                    Err(e) => note(&humanize_io(&e)),
                                }
                            }
                        }
                        Err(e) => {
                            note(&humanize_io(&e));
                            continue;
                        }
                    }
                    zw.add_directory(format!("{name}/"), opts).map_err(|e| e.to_string())?;
                    children.sort();
                    let mut chain = chain;
                    chain.push(real);
                    stack.extend(children.into_iter().rev().map(|c| (c, chain.clone())));
                    added += 1;
                } else {
                    progress.lock().unwrap().current = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let f = match File::open(&p) {
                        Ok(f) => f,
                        Err(e) => {
                            note(&humanize_io(&e));
                            continue;
                        }
                    };
                    // Zip64 нужен файлам от 4 ГБ.
                    zw.start_file(name, opts.large_file(meta.len() >= u32::MAX as u64)).map_err(|e| e.to_string())?;
                    copy_with_progress(&mut BufReader::new(f), &mut zw, progress, cancel)?;
                    progress.lock().unwrap().done_files += 1;
                    added += 1;
                }
            }
        }
        if added == 0 {
            let mut p = progress.lock().unwrap();
            return Err(p.notes.pop().unwrap_or_else(|| "Нечего сжимать".into()));
        }
        zw.finish().map_err(|e| e.to_string())?.flush().map_err(|e| humanize_io(&e))?;
        Ok(())
    })();
    match result {
        Ok(()) => Ok(target),
        Err(e) => {
            let _ = fs::remove_file(&target);
            Err(e)
        }
    }
}

/// Итог сжатия или распаковки, когда часть имён уже была занята.
#[derive(Debug)]
pub struct Made {
    /// Что показать человеку: архивы или распакованные элементы.
    pub shown: Vec<PathBuf>,
    /// Что появилось на диске — это уберёт отмена.
    pub created: Vec<PathBuf>,
    /// Прежние файлы, ушедшие в корзину, и когда.
    pub replaced: Vec<PathBuf>,
    pub at: std::time::SystemTime,
    pub failed: Vec<String>,
}

impl Made {
    fn new(paths: Vec<PathBuf>) -> Made {
        Made { created: paths.clone(), shown: paths, replaced: Vec::new(), at: std::time::SystemTime::now(), failed: Vec::new() }
    }
}

fn exists(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok()
}

/// Сжатие или распаковка вместе со всеми параметрами: её можно отложить до ответа человека.
#[derive(Debug, Clone, PartialEq)]
pub enum Task {
    /// `name` — имя архива; None — отдельный архив для каждого элемента.
    Zip {
        sources: Vec<PathBuf>,
        dest: PathBuf,
        name: Option<String>,
        level: Level,
        trash: bool,
    },
    Extract {
        archive: PathBuf,
        dest: PathBuf,
        subfolder: bool,
        trash: bool,
    },
}

/// Какие архивы получатся: что положить и куда.
fn zip_plan(sources: &[PathBuf], dest: &Path, name: Option<&str>) -> Vec<(Vec<PathBuf>, PathBuf)> {
    match name {
        Some(n) => vec![(sources.to_vec(), dest.join(n))],
        None => sources.iter().map(|s| (vec![s.clone()], dest.join(default_archive_name(std::slice::from_ref(s))))).collect(),
    }
}

/// Заменить можно только посторонний файл: не тот, который сейчас сжимаем.
fn is_source(target: &Path, sources: &[PathBuf]) -> bool {
    let real = target.canonicalize().ok();
    sources.iter().any(|s| s == target || real.is_some() && s.canonicalize().ok() == real)
}

impl Task {
    /// Что из будущих имён уже занято.
    pub fn taken(&self) -> Vec<PathBuf> {
        let mut v = match self {
            Task::Zip { sources, dest, name, .. } => zip_plan(sources, dest, name.as_deref())
                .into_iter()
                .map(|x| x.1)
                .filter(|t| exists(t) && !is_source(t, sources))
                .collect::<Vec<_>>(),
            Task::Extract { archive, dest, subfolder: true, .. } => vec![dest.join(stem(archive))],
            Task::Extract { archive, dest, .. } => unpack::items(archive)
                .unwrap_or_default()
                .iter()
                .filter_map(|i| Some(dest.join(safe_rel(&i.name)?.components().next()?)))
                .collect(),
        };
        v.sort();
        v.dedup();
        v.retain(|p| exists(p));
        v
    }

    pub fn run(&self, policy: Policy, progress: &SharedProgress, cancel: &AtomicBool) -> Result<Made, String> {
        match self {
            Task::Zip { sources, dest, name, level, .. } => {
                compress_all(zip_plan(sources, dest, name.as_deref()), sources, dest, *level, policy, progress, cancel)
            }
            Task::Extract { archive, dest, subfolder, .. } if policy == Policy::KeepBoth => {
                extract(archive, dest, *subfolder, progress, cancel).map(Made::new)
            }
            Task::Extract { archive, dest, subfolder, .. } => extract_over(archive, dest, *subfolder, policy, progress, cancel),
        }
    }
}

fn compress_all(
    plan: Vec<(Vec<PathBuf>, PathBuf)>,
    all: &[PathBuf],
    dest: &Path,
    level: Level,
    policy: Policy,
    progress: &SharedProgress,
    cancel: &AtomicBool,
) -> Result<Made, String> {
    let mut out = Made::new(Vec::new());
    for (src, target) in plan {
        let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        // Архив, созданный только что из соседнего файла («а.txt» и «а.doc»), заменять нельзя.
        let foreign = exists(&target) && !out.created.contains(&target) && !is_source(&target, all);
        let r = match policy {
            Policy::Skip if foreign => continue,
            Policy::Replace if foreign => {
                let stage = unique_path(dest, "~Стриж (сжатие)");
                let r = fs::create_dir(&stage)
                    .map_err(|e| format!("Не удалось создать архив: {}", humanize_io(&e)))
                    .and_then(|_| compress(&src, &stage, &name, level, progress, cancel))
                    .and_then(|z| settle(&[z], dest, Policy::Replace));
                let _ = fs::remove_dir_all(&stage);
                r
            }
            _ => compress(&src, dest, &name, level, progress, cancel).map(|z| Made::new(vec![z])),
        };
        match r {
            Ok(m) => {
                out.shown.extend(m.shown);
                out.created.extend(m.created);
                if !m.replaced.is_empty() {
                    out.at = m.at;
                }
                out.replaced.extend(m.replaced);
                out.failed.extend(m.failed);
            }
            Err(e) => out.failed.push(e),
        }
        if cancel.load(Ordering::Relaxed) {
            break;
        }
    }
    if out.created.is_empty() && !out.failed.is_empty() { Err(out.failed.remove(0)) } else { Ok(out) }
}

/// Переносит готовое из временной папки на место; прежнее при замене уходит в корзину.
fn settle(ready: &[PathBuf], dest: &Path, policy: Policy) -> Result<Made, String> {
    let shown = ready.iter().filter_map(|t| t.file_name()).map(|n| dest.join(n)).collect();
    let r = crate::ops::transfer_report(
        ready,
        dest,
        crate::ops::TransferKind::Move,
        policy,
        &SharedProgress::default(),
        &AtomicBool::new(false),
    )?;
    Ok(Made { shown, created: r.done.into_iter().map(|d| d.1).collect(), replaced: r.replaced, at: r.at, failed: r.failed })
}

/// Распаковка поверх существующего: сначала целиком во временную папку, потом на место.
fn extract_over(
    archive: &Path,
    dest: &Path,
    subfolder: bool,
    policy: Policy,
    progress: &SharedProgress,
    cancel: &AtomicBool,
) -> Result<Made, String> {
    let stage = unique_path(dest, &format!("~{} (распаковка)", stem(archive)));
    fs::create_dir(&stage).map_err(|e| humanize_io(&e))?;
    let r = extract_to_folder(archive, &stage, &stem(archive), progress, cancel).and_then(|out| {
        let mut tops = vec![out.clone()];
        if !subfolder {
            tops = fs::read_dir(&out).map_err(|e| humanize_io(&e))?.flatten().map(|d| d.path()).collect();
            tops.sort();
        }
        settle(&tops, dest, policy)
    });
    let _ = fs::remove_dir_all(&stage);
    r
}

/// Извлекает архив в `dest_dir`: в новую папку с именем архива (`subfolder`) или прямо туда.
/// Возвращает пути к созданным элементам верхнего уровня.
pub fn extract(
    archive: &Path,
    dest_dir: &Path,
    subfolder: bool,
    progress: &SharedProgress,
    cancel: &AtomicBool,
) -> Result<Vec<PathBuf>, String> {
    let stem = stem(archive);
    // Временная папка названа иначе, чтобы не занимать имя, которое есть внутри архива.
    let folder = if subfolder { stem } else { format!("~{stem} (распаковка)") };
    let out = extract_to_folder(archive, dest_dir, &folder, progress, cancel)?;
    if subfolder {
        return Ok(vec![out]);
    }
    // Распаковали в отдельную папку и только при полном успехе переносим наружу — мгновенно и без обрывков.
    let mut tops: Vec<PathBuf> = fs::read_dir(&out).map_err(|e| humanize_io(&e))?.flatten().map(|d| d.path()).collect();
    tops.sort();
    let mut done = Vec::new();
    for t in tops {
        let name = t.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let to = unique_path(dest_dir, &name);
        crate::platform::rename_new(&t, &to).map_err(|e| format!("Файлы остались в «{}»: {}", out.display(), humanize_io(&e)))?;
        done.push(to);
    }
    let _ = fs::remove_dir(&out);
    Ok(done)
}

fn extract_to_folder(
    archive: &Path,
    parent: &Path,
    folder: &str,
    progress: &SharedProgress,
    cancel: &AtomicBool,
) -> Result<PathBuf, String> {
    let items = unpack::items(archive)?;
    if !parent.is_dir() {
        return Err(format!("Папка назначения недоступна: {}", parent.display()));
    }
    let out = unique_path(parent, folder);
    let total = items.iter().map(|i| i.size).fold(0, u64::saturating_add);
    crate::ops::check_space(parent, total)?;
    {
        let mut p = progress.lock().unwrap();
        p.total_files = items.len() as u64;
        p.total_bytes = total;
        for i in items.iter().filter(|i| safe_rel(&i.name).is_none() && !normalized(&i.name).is_empty()) {
            p.notes.push(format!("«{}» пропущен: файл просится за пределы папки, это небезопасно", i.name));
        }
    }
    fs::create_dir(&out).map_err(|e| humanize_io(&e))?;
    let place = |name: &str| safe_rel(name).map(|r| out.join(r));
    match unpack::write(archive, &place, Some((progress, cancel))) {
        Ok(_) => Ok(out),
        Err(e) => {
            let _ = fs::remove_dir_all(&out);
            Err(e)
        }
    }
}

/// Архив, который Kometa открывает как папку.
pub fn is_archive(path: &Path) -> bool {
    unpack::kind(path).is_some()
}

/// Имя, набранное человеком, без «.zip» на конце.
pub fn bare_name(name: &str) -> &str {
    let n = name.trim();
    match n.len().checked_sub(4) {
        Some(i) if n.is_char_boundary(i) && n[i..].eq_ignore_ascii_case(".zip") => n[..i].trim_end(),
        _ => n,
    }
}

/// Имя без расширения архива: «a.tar.gz» → «a», «игра.part1.rar» → «игра».
pub fn stem(path: &Path) -> String {
    let n = path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Архив".into());
    let base = n.rsplit_once('.').map_or(n.as_str(), |x| x.0);
    let low = base.to_lowercase();
    if low.ends_with(".tar") {
        return base[..base.len() - 4].to_string();
    }
    if let Some((a, b)) = base.rsplit_once('.')
        && let Some(d) = b.to_lowercase().strip_prefix("part")
        && !d.is_empty()
        && d.bytes().all(|c| c.is_ascii_digit())
    {
        return a.to_string();
    }
    base.to_string()
}

// ---------- имена внутри архива ----------

/// Кодировка CP866 (русские архивы, созданные старыми программами без флага UTF-8).
fn cp866(b: u8) -> char {
    match b {
        0x00..=0x7F => b as char,
        0x80..=0xAF => char::from_u32(0x0410 + (b as u32 - 0x80)).unwrap_or('?'),
        0xE0..=0xEF => char::from_u32(0x0440 + (b as u32 - 0xE0)).unwrap_or('?'),
        0xF0 => 'Ё',
        0xF1 => 'ё',
        0xFC => '№',
        _ => '_',
    }
}

/// Имя записи архива: UTF-8, если байты корректны, иначе CP866.
pub fn decode_name(raw: &[u8]) -> String {
    match std::str::from_utf8(raw) {
        Ok(s) => s.to_string(),
        Err(_) => raw.iter().map(|&b| cp866(b)).collect(),
    }
}

/// Имя, которое примет Windows: в архивах с Mac и Linux встречаются «12:30», «что?» и точка в конце.
fn legal_name(s: &str) -> std::borrow::Cow<'_, str> {
    let bad = |c: char| matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') || (c as u32) < 32;
    let stem = s.split('.').next().unwrap_or(s).trim_end().to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.ends_with(|c: char| matches!(c, '1'..='9')));
    let cut = s.trim_end_matches(['.', ' ']);
    if !device && cut.len() == s.len() && !s.contains(bad) {
        return s.into();
    }
    let mut n: String = cut.chars().map(|c| if bad(c) { '_' } else { c }).collect();
    if n.is_empty() || device {
        n.insert(0, '_');
    }
    n.into()
}

/// Безопасный относительный путь из имени записи: без «..», корня и букв дисков.
pub fn safe_rel(name: &str) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for part in name.split(['/', '\\']) {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." || (part.len() == 2 && part.ends_with(':')) {
            return None;
        }
        out.push(legal_name(part).as_ref());
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

pub fn normalized(name: &str) -> String {
    name.split(['/', '\\']).filter(|p| !p.is_empty() && *p != ".").collect::<Vec<_>>().join("/")
}

// ---------- архив как папка (только чтение) ----------

/// Путь внутри открытого архива: «C:\x\a.zip\папка\файл» → (C:\x\a.zip, "папка/файл").
pub fn split_virtual(path: &Path) -> Option<(PathBuf, String)> {
    for a in path.ancestors() {
        if is_archive(a) && a.is_file() {
            let inner = path.strip_prefix(a).ok()?;
            let inner = inner.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/");
            return Some((a.to_path_buf(), inner));
        }
    }
    None
}

/// Содержимое папки `inner` внутри архива — как обычный список файлов.
pub fn list(archive: &Path, inner: &str, base: &Path) -> Result<Vec<crate::fs_model::Entry>, String> {
    list_matching(archive, inner, base, None)
}
pub fn list_matching(
    archive: &Path,
    inner: &str,
    base: &Path,
    search: Option<(&str, crate::fs_model::Want, &AtomicBool)>,
) -> Result<Vec<crate::fs_model::Entry>, String> {
    use crate::fs_model::{Entry, FileKind};
    let now = chrono::Local::now();
    let items = unpack::items(archive)?;
    let prefix = if inner.is_empty() { String::new() } else { format!("{inner}/") };
    let mut map: std::collections::HashMap<String, Entry> = std::collections::HashMap::new();
    for file in items.iter() {
        if let Some((_, _, cancel)) = search
            && (cancel.load(Ordering::Relaxed) || map.len() > crate::search::MAX_RESULTS)
        {
            break;
        }
        let name = &file.name;
        if name.is_empty() || safe_rel(name).is_none() {
            continue;
        }
        let Some(rest) = name.strip_prefix(&prefix) else { continue };
        if rest.is_empty() {
            continue;
        }
        let (first, deeper) = if let Some((q, _, _)) = search {
            let leaf = rest.rsplit('/').next().unwrap_or_default();
            if !crate::fs_model::matches_query(&leaf.to_lowercase(), q) {
                continue;
            }
            (leaf.to_owned(), false)
        } else {
            match rest.split_once('/') {
                Some((a, _)) => (a.to_string(), true),
                None => (rest.to_string(), false),
            }
        };
        let is_dir = deeper || file.dir;
        let size = if is_dir { 0 } else { file.size };
        let modified = file.time;
        let key = if search.is_some() { rest.to_owned() } else { first.clone() };
        let e = map.entry(key.clone()).or_insert_with(|| {
            let ext = if is_dir {
                String::new()
            } else {
                Path::new(&first).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
            };
            Entry {
                name_lc: first.to_lowercase(),
                path: base.join(&key),
                is_dir,
                size,
                modified,
                created: None,
                hidden: false,
                is_link: false,
                cloud: false,
                attrs: 0,
                kind: if is_dir { FileKind::Folder } else { FileKind::from_ext(&ext) },
                ext: ext.into(),
                from: None,
                name: first.clone(),
            }
        });
        if is_dir && !e.is_dir {
            e.is_dir = true;
            e.kind = FileKind::Folder;
            e.ext = Default::default();
            e.size = 0;
        }
        if e.modified.is_none() {
            e.modified = modified;
        }
        if search.is_some_and(|(_, want, _)| !want.fits(e, now)) {
            map.remove(&key);
        }
    }
    Ok(map.into_values().collect())
}

/// Извлекает выбранные элементы архива (файлы или папки) в `dest`. Возвращает пути результатов.
pub fn extract_items(archive: &Path, inners: &[String], dest: &Path) -> Result<Vec<PathBuf>, String> {
    fs::create_dir_all(dest).map_err(|e| humanize_io(&e))?;
    let want: Vec<String> = inners.iter().map(|i| normalized(i)).collect();
    // Каждый выбранный элемент оказывается прямо в `dest`, без папок над ним.
    let place = |name: &str| {
        let w = want.iter().find(|w| name == *w || name.strip_prefix(w.as_str()).is_some_and(|r| r.starts_with('/')))?;
        let above = w.rfind('/').map_or(0, |i| i + 1);
        Some(dest.join(safe_rel(&name[above..])?))
    };
    unpack::write(archive, &place, None)?;
    let tops: Vec<PathBuf> = want.iter().filter_map(|w| Some(dest.join(safe_rel(w.rsplit('/').next()?)?))).filter(|p| p.exists()).collect();
    if tops.is_empty() {
        return Err("В архиве нет таких файлов".into());
    }
    Ok(tops)
}

/// Если пути указывают внутрь архива — распаковывает их во временную папку и возвращает настоящие
/// пути (для открытия, копирования, перетаскивания). Обычные пути возвращает как есть.
pub fn materialize(paths: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::with_capacity(paths.len());
    let mut groups: Vec<(PathBuf, Vec<String>)> = Vec::new();
    for p in paths {
        match split_virtual(p) {
            Some((a, inner)) if !inner.is_empty() => match groups.iter_mut().find(|g| g.0 == a) {
                Some(g) => g.1.push(inner),
                None => groups.push((a, vec![inner])),
            },
            _ => out.push(p.clone()),
        }
    }
    for (archive, inners) in groups {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let dest = std::env::temp_dir().join("Strizh").join(format!("{stamp:x}"));
        out.extend(extract_items(&archive, &inners, &dest)?);
    }
    Ok(out)
}

/// Сколько займут после распаковки файлы, выбранные внутри архивов.
pub fn virtual_size(paths: &[PathBuf]) -> u64 {
    let one = |p: &PathBuf| -> Option<u64> {
        let (a, inner) = split_virtual(p)?;
        let under = |n: &str| inner.is_empty() || n.strip_prefix(&inner).is_some_and(|r| r.is_empty() || r.starts_with('/'));
        Some(unpack::items(&a).ok()?.iter().filter(|i| under(&i.name)).map(|i| i.size).fold(0, u64::saturating_add))
    };
    paths.iter().filter_map(one).fold(0, u64::saturating_add)
}

/// Меняли ли что-нибудь в папке после того, как её распаковали.
fn edited(dir: &Path, made: std::time::SystemTime) -> bool {
    let limit = made + std::time::Duration::from_secs(60);
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(d).into_iter().flatten().flatten() {
            let Ok(m) = e.metadata() else { continue };
            if m.is_dir() {
                stack.push(e.path());
            } else if m.modified().is_ok_and(|t| t > limit) {
                return true;
            }
        }
    }
    false
}

/// Удаляет старые временные распаковки (старше суток).
pub fn cleanup_temp() {
    let dir = std::env::temp_dir().join("Strizh");
    let Ok(rd) = fs::read_dir(&dir) else { return };
    for e in rd.flatten() {
        let Ok(made) = e.metadata().and_then(|m| m.modified()) else { continue };
        let age = made.elapsed().map_or(0, |d| d.as_secs());
        // Файл из архива всё-таки правили — держим его месяц, вдруг правки ещё нужны.
        if age > 30 * 86_400 || age > 86_400 && !edited(&e.path(), made) {
            let _ = fs::remove_dir_all(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_zip(dir: &Path) -> PathBuf {
        let zp = dir.join("архив.zip");
        let mut w = ZipWriter::new(File::create(&zp).unwrap());
        let o = SimpleFileOptions::default();
        w.start_file("readme.txt", o).unwrap();
        w.write_all(b"hello").unwrap();
        w.add_directory("Фото/", o).unwrap();
        w.start_file("Фото/кот.jpg", o).unwrap();
        w.write_all(b"jpg").unwrap();
        w.start_file("Фото/2024/море.png", o).unwrap();
        w.write_all(b"png").unwrap();
        w.start_file("../evil.txt", o).unwrap();
        w.write_all(b"x").unwrap();
        w.finish().unwrap();
        zp
    }

    #[test]
    fn taken_names_replace_skip_keep() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().to_path_buf();
        fs::write(d.join("a.txt"), "новое").unwrap();
        fs::write(d.join("a.doc"), "сосед").unwrap();
        fs::write(d.join("a.zip"), "старый").unwrap();
        let (p, c) = (SharedProgress::default(), AtomicBool::new(false));
        let zip = |src: &[&str], name: Option<&str>| Task::Zip {
            sources: src.iter().map(|s| d.join(s)).collect(),
            dest: d.clone(),
            name: name.map(Into::into),
            level: Level::Fast,
            trash: false,
        };
        let one = zip(&["a.txt"], Some("a.zip"));
        assert_eq!(one.taken(), [d.join("a.zip")]);
        assert!(one.run(Policy::Skip, &p, &c).unwrap().created.is_empty());
        assert_eq!(fs::read_to_string(d.join("a.zip")).unwrap(), "старый");
        assert_eq!(one.run(Policy::KeepBoth, &p, &c).unwrap().created, [d.join("a (2).zip")]);
        assert_eq!(fs::read_to_string(d.join("a.zip")).unwrap(), "старый");
        // Два файла дают одно имя архива: заменяется только посторонний, второй получает номер.
        fs::remove_file(d.join("a (2).zip")).unwrap();
        let m = zip(&["a.txt", "a.doc"], None).run(Policy::Replace, &p, &c).unwrap();
        assert_eq!(m.created, [d.join("a.zip"), d.join("a (2).zip")]);
        assert!(m.failed.is_empty());
        assert_eq!(unpack::items(&d.join("a.zip")).unwrap()[0].name, "a.txt");
        // Сам сжимаемый архив не заменяем и не спрашиваем о нём.
        let own = zip(&["a.zip"], None);
        assert!(own.taken().is_empty());
        assert_eq!(own.run(Policy::Replace, &p, &c).unwrap().created, [d.join("a (3).zip")]);
        assert!(!fs::read_dir(&d).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with('~')));

        // Распаковка поверх папки.
        let out = d.join("out");
        fs::create_dir_all(out.join("a")).unwrap();
        fs::write(out.join("a").join("a.txt"), "старое").unwrap();
        fs::write(out.join("a").join("моё.txt"), "моё").unwrap();
        let ex = |subfolder| Task::Extract { archive: d.join("a.zip"), dest: out.clone(), subfolder, trash: false };
        assert_eq!(ex(true).taken(), [out.join("a")]);
        assert!(ex(false).taken().is_empty());
        ex(true).run(Policy::Skip, &p, &c).unwrap();
        assert_eq!(fs::read_to_string(out.join("a").join("a.txt")).unwrap(), "старое");
        let m = ex(true).run(Policy::Replace, &p, &c).unwrap();
        assert_eq!(m.shown, [out.join("a")]);
        assert_eq!(fs::read_to_string(out.join("a").join("a.txt")).unwrap(), "новое");
        assert!(out.join("a").join("моё.txt").exists());
        fs::write(out.join("a.txt"), "лежит").unwrap();
        assert_eq!(ex(false).taken(), [out.join("a.txt")]);
        assert_eq!(fs::read_dir(&out).unwrap().count(), 2, "временная папка убрана");
    }

    #[test]
    fn browse_zip_as_folder() {
        let t = tempfile::tempdir().unwrap();
        let zp = sample_zip(t.path());
        assert_eq!(split_virtual(&zp), Some((zp.clone(), String::new())));
        let inner = zp.join("Фото").join("2024");
        assert_eq!(split_virtual(&inner), Some((zp.clone(), "Фото/2024".into())));
        assert_eq!(split_virtual(t.path()), None);

        let mut root = list(&zp, "", &zp).unwrap();
        root.sort_by(|a, b| a.name.cmp(&b.name));
        let names: Vec<_> = root.iter().map(|e| (e.name.as_str(), e.is_dir)).collect();
        assert_eq!(names, [("readme.txt", false), ("Фото", true)], "«../evil.txt» отброшен");
        assert_eq!(root[0].size, 5);
        assert_eq!(root[1].path, zp.join("Фото"));

        let mut photos = list(&zp, "Фото", &zp.join("Фото")).unwrap();
        photos.sort_by(|a, b| a.name.cmp(&b.name));
        let names: Vec<_> = photos.iter().map(|e| (e.name.as_str(), e.is_dir)).collect();
        assert_eq!(names, [("2024", true), ("кот.jpg", false)]);
    }

    #[test]
    fn materialize_extracts_files_and_folders() {
        let t = tempfile::tempdir().unwrap();
        let zp = sample_zip(t.path());
        let plain = t.path().join("обычный.txt");
        std::fs::write(&plain, b"1").unwrap();
        let got = materialize(&[zp.join("readme.txt"), zp.join("Фото"), plain.clone()]).unwrap();
        assert!(got.contains(&plain));
        let readme = got.iter().find(|p| p.ends_with("readme.txt")).unwrap();
        assert_eq!(std::fs::read(readme).unwrap(), b"hello");
        let foto = got.iter().find(|p| p.ends_with("Фото")).unwrap();
        assert_eq!(std::fs::read(foto.join("2024").join("море.png")).unwrap(), b"png");
        assert!(foto.join("кот.jpg").is_file());
    }

    #[test]
    fn cp866_names() {
        // «Отчёт.txt» в CP866
        let raw = [0x8E, 0xE2, 0xE7, 0xF1, 0xE2, b'.', b't', b'x', b't'];
        assert_eq!(decode_name(&raw), "Отчёт.txt");
        assert_eq!(decode_name("уже utf8.txt".as_bytes()), "уже utf8.txt");
        assert_eq!(safe_rel("../a"), None);
        assert_eq!(safe_rel("C:/Windows/x"), None);
        assert_eq!(safe_rel("a//b/./c"), Some(PathBuf::from("a/b/c")));
    }
    use crate::ops::Progress;
    use std::sync::{Arc, Mutex};

    fn prog() -> SharedProgress {
        Arc::new(Mutex::new(Progress::default()))
    }

    #[test]
    fn roundtrip_with_cyrillic_and_nested() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("Проект");
        fs::create_dir_all(src.join("вложенная/пустая")).unwrap();
        fs::write(src.join("отчёт.txt"), "привет").unwrap();
        fs::write(src.join("вложенная/data.bin"), vec![7u8; 300_000]).unwrap();
        let cancel = AtomicBool::new(false);
        let p = prog();
        let zip_path =
            compress(std::slice::from_ref(&src), t.path(), &default_archive_name(std::slice::from_ref(&src)), Level::Normal, &p, &cancel)
                .unwrap();
        let hits = list_matching(&zip_path, "", &zip_path, Some(("data", Default::default(), &cancel))).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, zip_path.join("Проект/вложенная/data.bin"));
        assert!(
            list_matching(&zip_path, "Проект/вложенная", &zip_path.join("Проект/вложенная"), Some(("отчёт", Default::default(), &cancel)))
                .unwrap()
                .is_empty()
        );
        assert_eq!(zip_path.file_name().unwrap(), "Проект.zip");
        assert_eq!(p.lock().unwrap().done_files, 2);

        // Извлекаем копию архива в отдельную папку.
        let other = t.path().join("out");
        fs::create_dir(&other).unwrap();
        let moved = other.join("Проект.zip");
        fs::copy(&zip_path, &moved).unwrap();
        let out = extract(&moved, moved.parent().unwrap(), true, &prog(), &cancel).unwrap().remove(0);
        assert_eq!(out, other.join("Проект"));
        assert_eq!(fs::read_to_string(out.join("Проект/отчёт.txt")).unwrap(), "привет");
        assert_eq!(fs::read(out.join("Проект/вложенная/data.bin")).unwrap().len(), 300_000);
        assert!(out.join("Проект/вложенная/пустая").is_dir());
    }

    #[test]
    fn names_and_conflicts() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("a.txt");
        let b = t.path().join("b.txt");
        fs::write(&a, "1").unwrap();
        fs::write(&b, "2").unwrap();
        assert_eq!(default_archive_name(std::slice::from_ref(&a)), "a.zip");
        assert_eq!(default_archive_name(&[a.clone(), b.clone()]), "Архив.zip");
        let c = AtomicBool::new(false);
        let z1 = compress(&[a.clone(), b.clone()], t.path(), &default_archive_name(&[a.clone(), b.clone()]), Level::Normal, &prog(), &c)
            .unwrap();
        let z2 = compress(&[a.clone(), b.clone()], t.path(), &default_archive_name(&[a.clone(), b.clone()]), Level::Normal, &prog(), &c)
            .unwrap();
        assert_eq!(z1.file_name().unwrap(), "Архив.zip");
        assert_eq!(z2.file_name().unwrap(), "Архив (2).zip");
        assert!(is_archive(&z1));
    }

    #[test]
    fn cancel_and_garbage() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("a.txt");
        fs::write(&a, "1").unwrap();
        let e = compress(
            std::slice::from_ref(&a),
            t.path(),
            &default_archive_name(std::slice::from_ref(&a)),
            Level::Normal,
            &prog(),
            &AtomicBool::new(true),
        )
        .unwrap_err();
        assert!(e.contains("отменена"));
        assert!(!t.path().join("a.zip").exists(), "незавершённый архив удаляется");
        let bad = t.path().join("bad.zip");
        fs::write(&bad, "not a zip").unwrap();
        assert!(extract(&bad, t.path(), true, &prog(), &AtomicBool::new(false)).is_err());
    }

    #[test]
    fn destination_level_and_extract_here() {
        let t = tempfile::tempdir().unwrap();
        let (a, out) = (t.path().join("a"), t.path().join("другая папка"));
        fs::create_dir_all(a.join("вложенная")).unwrap();
        fs::create_dir(&out).unwrap();
        fs::write(a.join("текст.txt"), "я".repeat(20_000)).unwrap();
        fs::write(a.join("вложенная/б.txt"), "б").unwrap();
        let c = AtomicBool::new(false);
        let src = [a.clone()];
        let size = |lv| {
            let z = compress(&src, &out, "мой.zip", lv, &prog(), &c).unwrap();
            assert_eq!(z.parent().unwrap(), out);
            fs::metadata(z).unwrap().len()
        };
        assert!(size(Level::Store) > size(Level::Max) * 5);
        assert!(out.join("мой (2).zip").is_file(), "существующий архив не перезаписан");
        // «Извлечь сюда»: рядом уже есть папка «a» — получаем «a (2)», временной папки не остаётся.
        fs::create_dir(out.join("a")).unwrap();
        let got = extract(&out.join("мой.zip"), &out, false, &prog(), &c).unwrap();
        assert_eq!(got, [out.join("a (2)")]);
        assert_eq!(fs::read_to_string(got[0].join("вложенная/б.txt")).unwrap(), "б");
        assert!(!out.join("мой").exists());
        fs::remove_dir_all(out.join("a")).unwrap();
        fs::rename(out.join("мой.zip"), out.join("a.zip")).unwrap();
        // Архив и папка внутри него называются одинаково — лишнего «(2)» быть не должно.
        assert_eq!(extract(&out.join("a.zip"), &out, false, &prog(), &c).unwrap(), [out.join("a")]);
        assert_eq!(fs::read_dir(&out).unwrap().flatten().filter(|d| d.file_name().to_string_lossy().starts_with('~')).count(), 0);
        // Дата файлов сохраняется с точностью ZIP (2 секунды).
        let m = |p: &Path| fs::metadata(p).unwrap().modified().unwrap();
        let (x, y) = (m(&a.join("текст.txt")), m(&got[0].join("текст.txt")));
        assert!(x.duration_since(y).or_else(|_| y.duration_since(x)).unwrap().as_secs() <= 2);
    }

    #[test]
    fn names_windows_does_not_like() {
        for (from, to) in [
            ("Встреча 12:30.txt", "Встреча 12_30.txt"),
            ("что?/a*b", "что_/a_b"),
            ("точка./пробел ", "точка/пробел"),
            ("nul", "_nul"),
            ("COM1.txt", "_COM1.txt"),
            ("common/nullable.txt", "common/nullable.txt"),
            ("...", "_"),
        ] {
            assert_eq!(safe_rel(from), Some(PathBuf::from(to)), "{from}");
        }
        assert_eq!(safe_rel("C:/x"), None);
    }

    #[test]
    fn awkward_tar_extracts_without_losses() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("a.tar");
        let mut b = tar::Builder::new(File::create(&p).unwrap());
        for (i, n) in ["12:30.txt", "12_30.txt", "A.TXT", "a.txt", "x", "x/внутри.txt", "../злой.txt"].iter().enumerate() {
            let mut h = tar::Header::new_gnu();
            h.set_size(1);
            h.set_mode(0o644);
            h.as_gnu_mut().unwrap().name[..n.len()].copy_from_slice(n.as_bytes());
            h.set_cksum();
            b.append(&h, [b'0' + i as u8].as_slice()).unwrap();
        }
        b.finish().unwrap();
        let pr: SharedProgress = Default::default();
        let out = extract(&p, t.path(), true, &pr, &AtomicBool::new(false)).unwrap().remove(0);
        let mut got: Vec<String> = fs::read_dir(&out).unwrap().map(|e| fs::read_to_string(e.unwrap().path()).unwrap()).collect();
        got.sort();
        assert_eq!(got, ["0", "1", "2", "3", "4"], "ни один файл не затёр другой");
        let notes = &pr.lock().unwrap().notes;
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(!t.path().join("злой.txt").exists());
        // Один файл с таким именем открывается двойным щелчком.
        let v = extract_items(&p, &["12:30.txt".into()], &t.path().join("врем")).unwrap();
        assert_eq!(fs::read_to_string(&v[0]).unwrap(), "0");
    }

    #[cfg(unix)]
    #[test]
    fn zip_follows_links_and_reports_missing() {
        let t = tempfile::tempdir().unwrap();
        let s = t.path().join("s");
        fs::create_dir_all(s.join("real")).unwrap();
        fs::write(s.join("real/a.txt"), "1").unwrap();
        for (to, name) in [(s.join("real"), "link"), (s.clone(), "круг"), ("/нет".into(), "пусто")] {
            std::os::unix::fs::symlink(to, s.join(name)).unwrap();
        }
        let pr: SharedProgress = Default::default();
        let z = compress(&[s], t.path(), "z.zip", Level::Fast, &pr, &AtomicBool::new(false)).unwrap();
        assert_eq!(pr.lock().unwrap().notes.len(), 2);
        let names: Vec<String> = unpack::items(&z).unwrap().iter().filter(|i| !i.dir).map(|i| i.name.clone()).collect();
        assert_eq!(names, ["s/link/a.txt", "s/real/a.txt"]);
        let gone = compress(&[t.path().join("нет")], t.path(), "y.zip", Level::Fast, &pr, &AtomicBool::new(false));
        assert!(gone.is_err() && !t.path().join("y.zip").exists());
    }
}
