//! Переименование нескольких файлов сразу: расчёт новых имён и безопасное применение.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::fs_model::validate_name;
use crate::ops::humanize_io;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Template,
    Replace,
    Case,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseOp {
    Lower,
    Upper,
    Sentence,
}

#[derive(Debug, Clone)]
pub struct Opts {
    pub mode: Mode,
    /// Поддерживает {имя}, {№}, {дата}.
    pub template: String,
    pub start: u32,
    pub digits: usize,
    pub find: String,
    pub with: String,
    pub case: CaseOp,
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            mode: Mode::Template,
            template: "{имя} {№}".into(),
            start: 1,
            digits: 2,
            find: String::new(),
            with: String::new(),
            case: CaseOp::Lower,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Item {
    pub path: PathBuf,
    pub is_dir: bool,
    /// Дата изменения «2026-12-23» для {дата}.
    pub date: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Planned {
    pub old: String,
    pub new: String,
    pub error: Option<String>,
}

fn split_ext(name: &str, is_dir: bool) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 && !is_dir => name.split_at(i),
        _ => (name, ""),
    }
}

/// Замена без учёта регистра.
fn replace_ci(s: &str, find: &str, with: &str) -> String {
    let f: Vec<char> = find.chars().flat_map(|c| c.to_lowercase()).collect();
    if f.is_empty() {
        return s.to_string();
    }
    let src: Vec<char> = s.chars().collect();
    let low = |c: char| c.to_lowercase().next().unwrap_or(c);
    let mut out = String::new();
    let mut i = 0;
    while i < src.len() {
        if i + f.len() <= src.len() && src[i..i + f.len()].iter().zip(&f).all(|(a, b)| low(*a) == *b) {
            out.push_str(with);
            i += f.len();
        } else {
            out.push(src[i]);
            i += 1;
        }
    }
    out
}

fn new_name(it: &Item, idx: usize, o: &Opts) -> String {
    let old = it.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (stem, ext) = split_ext(&old, it.is_dir);
    match o.mode {
        Mode::Template => {
            let n = format!("{:0w$}", o.start as usize + idx, w = o.digits.clamp(1, 6));
            let s = o.template.replace("{№}", &n).replace("{n}", &n).replace("{дата}", &it.date).replace("{имя}", stem);
            format!("{}{ext}", s.trim())
        }
        Mode::Replace => format!("{}{ext}", replace_ci(stem, &o.find, &o.with).trim()),
        Mode::Case => {
            let s = match o.case {
                CaseOp::Lower => stem.to_lowercase(),
                CaseOp::Upper => stem.to_uppercase(),
                CaseOp::Sentence => {
                    let l = stem.to_lowercase();
                    let mut c = l.chars();
                    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
                }
            };
            format!("{s}{ext}")
        }
    }
}

/// Рассчитывает новые имена и находит ошибки: запрещённые знаки, повторы, уже занятые имена.
pub fn plan(items: &[Item], o: &Opts) -> Vec<Planned> {
    let names: Vec<String> = items.iter().enumerate().map(|(i, it)| new_name(it, i, o)).collect();
    let key = |p: &Path, n: &str| (p.parent().map(Path::to_path_buf).unwrap_or_default(), n.to_lowercase());
    let mut seen: HashMap<(PathBuf, String), usize> = HashMap::new();
    for (it, n) in items.iter().zip(&names) {
        *seen.entry(key(&it.path, n)).or_insert(0) += 1;
    }
    let own: HashSet<(PathBuf, String)> =
        items.iter().map(|it| key(&it.path, &it.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())).collect();
    items
        .iter()
        .zip(names)
        .map(|(it, new)| {
            let old = it.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let k = key(&it.path, &new);
            let error = if let Err(e) = validate_name(&new) {
                Some(e)
            } else if seen[&k] > 1 {
                Some("Имя повторяется — добавьте {№}".into())
            } else if new != old && !own.contains(&k) && it.path.with_file_name(&new).exists() {
                Some("Такой файл уже есть в папке".into())
            } else {
                None
            };
            Planned { old, new, error }
        })
        .collect()
}

/// Переименовывает пары (было, стало). Порядок такой, чтобы нужное имя успело освободиться, а временное
/// имя нужно только обмену по кругу (1→2, 2→1). При ошибке всё возвращается как было.
pub fn apply(pairs: &[(PathBuf, PathBuf)]) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    let todo: Vec<&(PathBuf, PathBuf)> = pairs.iter().filter(|(a, b)| a != b).collect();
    let key = |p: &Path| {
        let s = p.to_string_lossy();
        if cfg!(windows) { s.to_lowercase() } else { s.into_owned() }
    };
    let owner: HashMap<String, usize> = todo.iter().enumerate().map(|(i, x)| (key(&x.0), i)).collect();
    let mut done: Vec<(PathBuf, PathBuf)> = Vec::with_capacity(todo.len() + 1);
    let mut seen = vec![false; todo.len()];
    let r = (|| -> Result<(), (std::io::Error, PathBuf)> {
        for first in 0..todo.len() {
            if seen[first] {
                continue;
            }
            // Цепочка: чьё имя занимает следующий. Переименовываем её с конца.
            let mut chain = vec![first];
            seen[first] = true;
            let mut note = None;
            while let Some(&next) = owner.get(&key(&todo[*chain.last().unwrap()].1)) {
                if next == *chain.last().unwrap() {
                    break; // меняется только регистр букв
                }
                if next == first {
                    // Круг: первый файл ненадолго отходит в сторону.
                    let from = &todo[first].0;
                    let tmp = crate::ops::temp_beside(from);
                    note = Some(Note::write(&tmp, from));
                    crate::platform::rename_new(from, &tmp).map_err(|e| (e, from.clone()))?;
                    done.push((from.clone(), tmp));
                    break;
                }
                if std::mem::replace(&mut seen[next], true) {
                    break;
                }
                chain.push(next);
            }
            for &i in chain.iter().rev() {
                let (from, to) = todo[i];
                let now = if i == first && note.is_some() { done.iter().rfind(|d| d.0 == *from).unwrap().1.clone() } else { from.clone() };
                crate::ops::rename_exact(&now, to).map_err(|e| (e, from.clone()))?;
                done.push((now, to.clone()));
            }
        }
        Ok(())
    })();
    if let Err((e, p)) = r {
        for (from, to) in done.iter().rev() {
            let _ = crate::ops::rename_exact(to, from);
        }
        return Err(format!("Не удалось переименовать «{}»: {}", p.display(), humanize_io(&e)));
    }
    Ok(todo.into_iter().cloned().collect())
}

/// Запись «временное имя → настоящее». Если программа оборвётся посреди обмена именами, следующий запуск
/// вернёт файлу его имя. Пока программа жива, запись заперта.
pub struct Note(Option<(fs::File, PathBuf)>);

fn notes_dir() -> PathBuf {
    let d = dirs::data_local_dir().unwrap_or_else(std::env::temp_dir).join("Strizh");
    if cfg!(test) { std::env::temp_dir().join("Strizh-test-names") } else { d }
}

impl Note {
    pub fn write(tmp: &Path, real: &Path) -> Self {
        let f = notes_dir().join(format!("name-{}", tmp.file_name().unwrap_or_default().to_string_lossy()));
        let make = || -> std::io::Result<fs::File> {
            use std::io::Write;
            fs::create_dir_all(notes_dir())?;
            let mut file = fs::File::create(&f)?;
            file.try_lock()?;
            file.write_all(&serde_json::to_vec(&(tmp, real))?)?;
            file.sync_all()?;
            Ok(file)
        };
        Note(make().ok().map(|file| (file, f)))
    }
}

impl Drop for Note {
    fn drop(&mut self) {
        if let Some((file, path)) = self.0.take() {
            drop(file);
            let _ = fs::remove_file(path);
        }
    }
}

/// Возвращает имена файлам, которые остались под временными именами после обрыва.
pub fn recover() {
    use std::io::Read;
    for e in fs::read_dir(notes_dir()).into_iter().flatten().flatten() {
        if !e.file_name().to_string_lossy().starts_with("name-") {
            continue;
        }
        let Ok(mut f) = fs::File::options().read(true).write(true).open(e.path()) else { continue };
        if f.try_lock().is_err() {
            continue; // другое окно как раз переименовывает
        }
        let mut b = Vec::new();
        if f.read_to_end(&mut b).is_ok()
            && let Ok((tmp, real)) = serde_json::from_slice::<(PathBuf, PathBuf)>(&b)
            && fs::symlink_metadata(&tmp).is_ok()
        {
            // Имя уже мог занять второй файл обмена — тогда возвращаем рядом, с номером.
            let name = real.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let to = crate::fs_model::unique_path(real.parent().unwrap_or(Path::new("")), &name);
            if crate::platform::rename_new(&tmp, &to).is_err() {
                continue; // диск отключён: попробуем в следующий раз
            }
            crate::log::write("переименование: после обрыва файлу возвращено имя");
        }
        drop(f);
        let _ = fs::remove_file(e.path());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(dir: &Path, names: &[&str]) -> Vec<Item> {
        names.iter().map(|n| Item { path: dir.join(n), is_dir: false, date: "2026-12-23".into() }).collect()
    }

    #[test]
    fn templates_and_replace() {
        let d = Path::new("/x");
        let it = items(d, &["IMG_1.JPG", "IMG_2.JPG"]);
        let mut o = Opts { template: "Отпуск {№} ({дата})".into(), start: 9, ..Default::default() };
        let p = plan(&it, &o);
        assert_eq!(p[0].new, "Отпуск 09 (2026-12-23).JPG");
        assert_eq!(p[1].new, "Отпуск 10 (2026-12-23).JPG");
        assert!(p.iter().all(|x| x.error.is_none()));
        o.template = "Фото".into();
        assert!(plan(&it, &o)[0].error.as_ref().unwrap().contains("повторяется"));
        o.template = "a/b {№}".into();
        assert!(plan(&it, &o)[0].error.is_some());
        o = Opts { mode: Mode::Replace, find: "img_".into(), with: "Кадр ".into(), ..Default::default() };
        assert_eq!(plan(&it, &o)[1].new, "Кадр 2.JPG");
        o = Opts { mode: Mode::Case, case: CaseOp::Sentence, ..Default::default() };
        assert_eq!(plan(&items(d, &["ПРИВЕТ МИР.txt"]), &o)[0].new, "Привет мир.txt");
    }

    #[test]
    fn chains_need_no_temp_names() {
        let t = tempfile::tempdir().unwrap();
        let p = |n: &str| t.path().join(n);
        for i in 1..=5 {
            fs::write(p(&i.to_string()), i.to_string()).unwrap();
        }
        // Сдвиг 1→2→…→6 и круг по трём.
        let v: Vec<_> = (1..=5).map(|i| (p(&i.to_string()), p(&(i + 1).to_string()))).collect();
        apply(&v).unwrap();
        for i in 2..=6 {
            assert_eq!(fs::read_to_string(p(&i.to_string())).unwrap(), (i - 1).to_string());
        }
        apply(&[(p("2"), p("3")), (p("3"), p("4")), (p("4"), p("2"))]).unwrap();
        assert_eq!(["2", "3", "4"].map(|n| fs::read_to_string(p(n)).unwrap()), ["3", "1", "2"]);
        assert_eq!(fs::read_dir(t.path()).unwrap().count(), 5);
        apply(&[(p("5"), p("Пять")), (p("6"), p("Шесть"))]).unwrap();
        apply(&[(p("Пять"), p("пять"))]).unwrap();
        assert!(p("пять").exists());
    }

    #[test]
    fn broken_swap_is_repaired() {
        let t = tempfile::tempdir().unwrap();
        let (tmp, real) = (t.path().join("~strizh-1-9999.tmp"), t.path().join("отчёт.txt"));
        fs::write(&tmp, "важное").unwrap();
        let n = Note::write(&tmp, &real);
        // Пока окно работает, запись не трогаем.
        recover();
        assert!(tmp.exists());
        // Обрыв: файл записи остался, а замок снят.
        let mut n = n;
        drop(n.0.take().unwrap().0);
        recover();
        assert_eq!(fs::read_to_string(&real).unwrap(), "важное");
        assert!(!tmp.exists());
    }

    #[test]
    fn swap_names_and_rollback() {
        let t = tempfile::tempdir().unwrap();
        let (a, b, c) = (t.path().join("1.txt"), t.path().join("2.txt"), t.path().join("3.txt"));
        for (p, s) in [(&a, "a"), (&b, "b"), (&c, "c")] {
            fs::write(p, s).unwrap();
        }
        apply(&[(a.clone(), b.clone()), (b.clone(), a.clone())]).unwrap();
        assert_eq!((fs::read_to_string(&a).unwrap(), fs::read_to_string(&b).unwrap()), ("b".into(), "a".into()));
        // Второе имя занято посторонним файлом — всё откатывается, ничего не теряется.
        assert!(apply(&[(a.clone(), t.path().join("новый.txt")), (b.clone(), c.clone())]).is_err());
        assert_eq!(fs::read_to_string(&a).unwrap(), "b");
        assert_eq!(fs::read_to_string(&b).unwrap(), "a");
        assert_eq!(fs::read_to_string(&c).unwrap(), "c");
        assert_eq!(fs::read_dir(t.path()).unwrap().count(), 3);
        let o = Opts { mode: Mode::Replace, find: "1".into(), with: "3".into(), ..Default::default() };
        assert!(plan(&items(t.path(), &["1.txt"]), &o)[0].error.as_ref().unwrap().contains("уже есть"));
    }
}
