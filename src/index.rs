//! Мгновенный поиск: список имён всех файлов на дисках компьютера. Раз в сутки его собирает неспешный
//! фоновый поток. Поиск сначала смотрит в список, а потом обычный обход добавляет то, что появилось позже.
//!
//! Файл списка — строки: `>путь` или `!путь` (скрытая папка) открывает папку, дальше идут имена в ней.

use std::fs;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use crate::fs_model::{Entry, Want, matches_query};

const HEAD: &str = "strizh-names 1";
const DAY: Duration = Duration::from_secs(86_400);

pub fn dir() -> PathBuf {
    dirs::data_local_dir().unwrap_or_else(std::env::temp_dir).join("Strizh").join("names")
}

fn file_for(dir: &Path, root: &Path) -> PathBuf {
    let name: String = root.to_string_lossy().chars().filter(|c| c.is_alphanumeric()).collect();
    dir.join(format!("{}.txt", if name.is_empty() { "root" } else { &name }))
}

/// Диски, которые стоит запоминать: свои, а не сетевые и не флешки.
pub fn own_drives() -> Vec<PathBuf> {
    use crate::platform::DriveKind;
    crate::platform::drives().into_iter().filter(|d| d.kind == DriveKind::Fixed).map(|d| d.path).collect()
}

/// Составляет список заново. Прежний заменяется, только когда новый готов целиком.
pub fn build(dir: &Path, root: &Path, stop: &AtomicBool) -> std::io::Result<u64> {
    fs::create_dir_all(dir)?;
    let to = file_for(dir, root);
    let part = to.with_extension("part");
    let f = fs::File::create(&part)?;
    // Второе окно в это время ничего не делает: один список — один составитель.
    f.try_lock()?;
    let mut w = BufWriter::with_capacity(1 << 18, f);
    writeln!(w, "{HEAD}")?;
    let mut queue = std::collections::VecDeque::from([(root.to_path_buf(), false)]);
    let mut n = 0u64;
    while let Some((d, hidden)) = queue.pop_front() {
        if stop.load(Ordering::Relaxed) {
            drop(w);
            let _ = fs::remove_file(&part);
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        // Путь с переводом строки (бывает не в Windows) или с непарными знаками в список не запишешь.
        let Some(text) = d.to_str().filter(|t| !t.contains('\n')) else { continue };
        let Ok(rd) = fs::read_dir(&d) else { continue };
        writeln!(w, "{}{text}", if hidden { '!' } else { '>' })?;
        for de in rd.flatten() {
            let Ok(name) = de.file_name().into_string() else { continue };
            if name.contains('\n') {
                continue;
            }
            // Имя может начинаться со служебного знака: такие строки помечаем пробелом.
            let mark = if name.starts_with(['>', '!', ' ']) { " " } else { "" };
            writeln!(w, "{mark}{name}")?;
            n += 1;
            if let Ok(ft) = de.file_type()
                && ft.is_dir()
                && !ft.is_symlink()
            {
                let h = hidden || de.metadata().is_ok_and(|m| crate::search::is_hidden_meta(&name, &m));
                queue.push_back((de.path(), h));
            }
        }
    }
    let f = w.into_inner().map_err(|e| e.into_error())?;
    f.sync_all()?;
    drop(f);
    fs::rename(&part, &to)?;
    Ok(n)
}

/// Ищет по спискам внутри `roots`. Каждую находку проверяет на диске: удалённое не показываем.
/// `emit` вызывается пачками; возвращает `false`, если дошли до предела.
#[allow(clippy::too_many_arguments)]
pub fn search(
    dir: &Path,
    roots: &[PathBuf],
    query_lc: &str,
    want: Want,
    include_hidden: bool,
    cancel: &AtomicBool,
    limit: usize,
    mut emit: impl FnMut(Vec<Entry>),
) -> usize {
    let now = chrono::Local::now();
    let mut found = 0;
    let mut batch = Vec::new();
    let mut last = std::time::Instant::now();
    let lists = fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "txt"));
    for list in lists {
        let Ok(f) = fs::File::open(&list) else { continue };
        let mut r = BufReader::with_capacity(1 << 20, f);
        let mut line = String::new();
        let mut here: Option<PathBuf> = None;
        let mut first = true;
        let mut count = 0u32;
        loop {
            line.clear();
            match r.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let l = line.trim_end_matches('\n');
            if std::mem::take(&mut first) {
                if l != HEAD {
                    break;
                }
                continue;
            }
            count = count.wrapping_add(1);
            if count.is_multiple_of(4096) && cancel.load(Ordering::Relaxed) {
                return found;
            }
            if let Some(p) = l.strip_prefix('>').or_else(|| l.strip_prefix('!').filter(|_| include_hidden)) {
                here = Some(PathBuf::from(p)).filter(|p| roots.iter().any(|r| within(p, r)));
                continue;
            }
            if l.starts_with('!') {
                here = None;
                continue;
            }
            let Some(d) = &here else { continue };
            let name = l.strip_prefix(' ').unwrap_or(l);
            if !matches_query(&name.to_lowercase(), query_lc) {
                continue;
            }
            if let Ok(e) = Entry::from_path(&d.join(name))
                && (include_hidden || !e.hidden)
                && want.fits(&e, now)
            {
                batch.push(e);
                found += 1;
                if found >= limit {
                    emit(batch);
                    return found;
                }
            }
            if !batch.is_empty() && last.elapsed() > Duration::from_millis(60) {
                emit(std::mem::take(&mut batch));
                last = std::time::Instant::now();
            }
        }
    }
    if !batch.is_empty() {
        emit(batch);
    }
    found
}

/// Лежит ли папка внутри `root`. В Windows большие и малые буквы не различаются.
fn within(p: &Path, root: &Path) -> bool {
    if p.starts_with(root) {
        return true;
    }
    cfg!(windows) && {
        let mut a = p.components().map(|c| c.as_os_str().to_ascii_lowercase());
        root.components().all(|c| a.next().is_some_and(|x| x == c.as_os_str().to_ascii_lowercase()))
    }
}

/// Сколько места занимают списки и когда составлен самый старый.
pub fn state() -> Option<(u64, SystemTime)> {
    let v = fs::read_dir(dir()).ok()?.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "txt"));
    let v: Vec<fs::Metadata> = v.filter_map(|e| e.metadata().ok()).collect();
    Some((v.iter().map(|m| m.len()).sum(), v.iter().filter_map(|m| m.modified().ok()).min()?))
}

pub fn forget() {
    let _ = fs::remove_dir_all(dir());
}

fn stale(p: &Path) -> bool {
    fs::metadata(p).and_then(|m| m.modified()).map_or(true, |t| t.elapsed().is_ok_and(|e| e > DAY))
}

/// Поток, который держит списки свежими. `off` — человек выключил мгновенный поиск.
pub fn keep_fresh(off: std::sync::Arc<AtomicBool>) {
    let _ = std::thread::Builder::new().name("strizh-names".into()).spawn(move || {
        crate::platform::background_thread();
        // Запуску и первым действиям человека не мешаем.
        std::thread::sleep(Duration::from_secs(40));
        loop {
            for root in own_drives() {
                if off.load(Ordering::Relaxed) || !stale(&file_for(&dir(), &root)) {
                    continue;
                }
                let t0 = std::time::Instant::now();
                match build(&dir(), &root, &off) {
                    Ok(n) => crate::log::write(format!("список имён {}: {n} за {} с", root.display(), t0.elapsed().as_secs())),
                    Err(e) => crate::log::write(format!("список имён {}: не составлен, {e}", root.display())),
                }
            }
            // Выключили и снова включили — ждать сутки не нужно.
            std::thread::sleep(Duration::from_secs(30));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(dir: &Path, roots: &[PathBuf], q: &str, hidden: bool) -> Vec<String> {
        let mut v = Vec::new();
        search(dir, roots, q, Want::default(), hidden, &AtomicBool::new(false), 100, |b| v.extend(b.into_iter().map(|e| e.name)));
        v.sort();
        v
    }

    #[test]
    fn finds_by_list_and_checks_the_disk() {
        let (t, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        fs::create_dir_all(t.path().join("Работа/глубже")).unwrap();
        fs::create_dir_all(t.path().join("Другое")).unwrap();
        for p in ["Работа/Отчёт.docx", "Работа/глубже/отчёт старый.txt", "Другое/мой отчёт.txt", "Другое/ отчёт с пробелом"]
        {
            fs::write(t.path().join(p), "1").unwrap();
        }
        let all = [t.path().to_path_buf()];
        assert_eq!(build(d.path(), t.path(), &AtomicBool::new(false)).unwrap(), 7);
        assert_eq!(find(d.path(), &all, "отчёт", false), [" отчёт с пробелом", "Отчёт.docx", "мой отчёт.txt", "отчёт старый.txt"]);
        assert_eq!(find(d.path(), &[t.path().join("Работа")], "отчёт", false).len(), 2, "только внутри папки");
        assert_eq!(find(d.path(), &all, "*.docx", false), ["Отчёт.docx"]);
        fs::remove_file(t.path().join("Работа/Отчёт.docx")).unwrap();
        assert!(find(d.path(), &all, "*.docx", false).is_empty(), "удалённое не показываем");
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 1);
    }

    #[test]
    #[cfg(not(windows))]
    fn hidden_folders_stay_hidden() {
        let (t, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        fs::create_dir_all(t.path().join(".тайное/внутри")).unwrap();
        fs::write(t.path().join(".тайное/внутри/план.txt"), "1").unwrap();
        fs::write(t.path().join("!план.txt"), "1").unwrap();
        fs::write(t.path().join(">план.txt"), "1").unwrap();
        build(d.path(), t.path(), &AtomicBool::new(false)).unwrap();
        let all = [t.path().to_path_buf()];
        assert_eq!(find(d.path(), &all, "план", false), ["!план.txt", ">план.txt"]);
        assert_eq!(find(d.path(), &all, "план", true).len(), 3);
    }

    #[test]
    fn interrupted_build_keeps_the_old_list() {
        let (t, d) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        fs::write(t.path().join("a.txt"), "1").unwrap();
        build(d.path(), t.path(), &AtomicBool::new(false)).unwrap();
        assert!(build(d.path(), t.path(), &AtomicBool::new(true)).is_err());
        assert_eq!(find(d.path(), &[t.path().to_path_buf()], "a", false), ["a.txt"]);
    }

    #[test]
    #[ignore]
    fn perf_index_million_names() {
        let d = tempfile::tempdir().unwrap();
        let mut s = format!("{HEAD}\n");
        for i in 0..20_000 {
            s.push_str(&format!(">/нет/папка {i}/вложенная\n"));
            for j in 0..50 {
                s.push_str(&format!("документ {i} {j}.docx\n"));
            }
        }
        fs::write(d.path().join("x.txt"), s).unwrap();
        let t0 = std::time::Instant::now();
        assert!(find(d.path(), &[PathBuf::from("/нет")], "ничего похожего", false).is_empty());
        println!("миллион имён, файл: {:?}", t0.elapsed());
        assert!(t0.elapsed().as_secs() < 2);
    }
}
