//! Фоновые задачи: чтение каталога и рекурсивный поиск с отменой.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use crate::fs_model::{Entry, matches_query, read_dir_entries};

pub const MAX_RESULTS: usize = 10_000;

/// Сообщения от фоновых потоков к интерфейсу.
/// Зачем распаковывали файлы из архива.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum After {
    Open,
    Copy,
    /// Перетащили из архива в эту папку.
    Into(PathBuf),
}

pub enum Msg {
    /// В прошлый раз копирование оборвалось.
    Lost(Box<crate::resume::Lost>),
    Listed {
        tab: u64,
        generation: u64,
        path: PathBuf,
        result: Result<Vec<Entry>, String>,
        mtime: Option<std::time::SystemTime>,
    },
    /// Ход обновления программы. `true` — человек нажал сам и ждёт ответа.
    Update(crate::update::State, bool),
    /// Другая копия Kometa просит открыть папку в этом окне.
    Open(crate::inbox::Request),
    /// Помощник сообщил, какие файлы выделить в папке.
    Select {
        tab: u64,
        path: PathBuf,
        files: Vec<PathBuf>,
    },
    /// Папка открытой вкладки проверена на изменения.
    Polled {
        tab: u64,
        path: PathBuf,
        mtime: Option<std::time::SystemTime>,
        /// Отпечаток содержимого, если папку сверяли целиком.
        sign: Option<u64>,
    },
    /// Сведения о файле с сетевого диска, полученные в фоне.
    Probed(PathBuf, Option<Entry>),
    /// Просмотр файла с сетевого диска: путь, дата, содержимое.
    Preview(PathBuf, Option<std::time::SystemTime>, Box<crate::app::Preview>),
    /// Совпадения имён проверены, можно переносить.
    Conflicts {
        sources: Vec<PathBuf>,
        dest: PathBuf,
        move_it: bool,
        from_cut: bool,
        conflicts: Vec<(PathBuf, PathBuf)>,
    },
    /// Удаление закончено.
    Deleted {
        /// Стёрто мимо корзины, хотя просили в неё.
        lost: Vec<PathBuf>,
        paths: Vec<PathBuf>,
        forever: bool,
        at: std::time::SystemTime,
        result: Result<(), String>,
    },
    /// Отмена закончена; `left` — что отменить не удалось.
    Undone {
        id: u64,
        result: Result<String, String>,
        left: Option<crate::history::UndoOp>,
        /// Как сделать обратно: для Ctrl+Y или для новой отмены.
        back: Option<crate::history::UndoOp>,
        /// Это был повтор отменённого, а не отмена.
        redo: bool,
    },
    /// Операция с правами администратора закончена.
    Elevated {
        job: u64,
        task: crate::elevate::Task,
        result: Result<crate::elevate::Answer, String>,
    },
    /// Файлы возвращены из корзины.
    Restored {
        done: Vec<PathBuf>,
        bad: Vec<String>,
    },
    /// Картинка из буфера сохранена файлом; None — картинки там нет.
    Pasted(Option<Result<PathBuf, String>>),
    Note {
        text: String,
        is_error: bool,
    },
    Mapped {
        serial: u64,
        node: Option<crate::space::Node>,
    },
    Duplicates {
        serial: u64,
        groups: Vec<crate::dupes::Group>,
    },
    /// Подпапки адреса, который набирают.
    AddrDirs(PathBuf, Vec<String>),
    SearchBatch {
        tab: u64,
        generation: u64,
        entries: Vec<Entry>,
        scanned_dirs: u64,
    },
    SearchDone {
        tab: u64,
        generation: u64,
        truncated: bool,
    },
    TransferDone {
        job: u64,
        result: Result<crate::ops::Report, String>,
    },
    ArchiveDone {
        job: u64,
        result: Result<crate::archive::Made, String>,
        /// Исходные файлы убраны в корзину.
        trashed: bool,
        /// Что повторить, если архив попросит пароль.
        task: crate::archive::Task,
        policy: crate::ops::Policy,
    },
    /// Проверено, какие имена заняты: можно сжимать или распаковывать.
    Taken {
        task: crate::archive::Task,
        names: Vec<PathBuf>,
    },
    /// Файлы из архива распакованы во временную папку.
    Unpacked {
        job: u64,
        asked: Vec<PathBuf>,
        after: After,
        result: Result<Vec<PathBuf>, String>,
    },
    /// Папка, выбранная в системном окне (None — отмена).
    Shell {
        serial: u64,
        reply: crate::shellmenu::Reply,
    },
    PickList {
        path: PathBuf,
        result: Result<Vec<Sub>, String>,
        files: Vec<(String, PathBuf)>,
    },
    Picture {
        key: (PathBuf, bool),
        image: Option<eframe::egui::ColorImage>,
    },
    Counts(Vec<(PathBuf, usize)>),
    FolderSize {
        path: PathBuf,
        result: Option<(u64, u64)>,
    },
    Drives(Vec<crate::platform::Drive>),
    /// Подпапки узла дерева: (имя, путь, скрытая).
    TreeChildren {
        path: PathBuf,
        dirs: Vec<(String, PathBuf, bool)>,
    },
}

/// Только подпапки, отсортированные «по-человечески» — для дерева в боковой панели.
/// Вложенная папка: имя, путь, скрытая ли.
pub type Sub = (String, PathBuf, bool);

pub fn tree_dirs(entries: &[Entry]) -> Vec<Sub> {
    let mut v: Vec<(String, PathBuf, bool)> =
        entries.iter().filter(|e| e.is_dir).map(|e| (e.name.clone(), e.path.clone(), e.hidden)).collect();
    v.sort_by(|a, b| crate::fs_model::natural_cmp(&a.0.to_lowercase(), &b.0.to_lowercase()));
    v
}

pub fn spawn_tree(path: PathBuf, tx: Sender<Msg>, wake: Wake) {
    std::thread::Builder::new()
        .name("strizh-tree".into())
        .spawn(move || {
            let dirs = read_dir_entries(&path).map(|v| tree_dirs(&v)).unwrap_or_default();
            let _ = tx.send(Msg::TreeChildren { path, dirs });
            wake();
        })
        .expect("thread spawn");
}

/// Перечитывает уже показанные узлы дерева — одним потоком, без признака загрузки.
pub fn refresh_tree(paths: Vec<PathBuf>, tx: Sender<Msg>, wake: Wake) {
    std::thread::spawn(move || {
        for path in paths {
            if let Ok(v) = read_dir_entries(&path) {
                let _ = tx.send(Msg::TreeChildren { path, dirs: tree_dirs(&v) });
            }
        }
        wake();
    });
}

/// Адрес вкладки с корзиной.
pub const BIN: &str = "::bin";

fn bin_entries() -> Vec<Entry> {
    crate::platform::bin_items()
        .into_iter()
        .filter_map(|i| {
            // Имя, тип и дата — прежнего файла, а путь — настоящий: просмотр и размер работают сами.
            let mut e = Entry::from_path(&i.original).or_else(|_| Entry::from_path(&i.file)).ok()?;
            let name = i.original.file_name()?.to_string_lossy().into_owned();
            e.ext = if i.is_dir {
                String::new()
            } else {
                i.original.extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default()
            };
            e.kind = if i.is_dir { crate::fs_model::FileKind::Folder } else { crate::fs_model::FileKind::from_ext(&e.ext) };
            (e.name_lc, e.name, e.path) = (name.to_lowercase(), name, i.file);
            (e.is_dir, e.size, e.modified) = (i.is_dir, if i.is_dir { 0 } else { i.size }, Some(i.at));
            (e.hidden, e.is_link) = (false, false);
            e.from = i.original.parent().map(Path::to_path_buf);
            Some(e)
        })
        .collect()
}

/// Отпечаток папки: имена, размеры и даты. От порядка не зависит.
pub fn signature(v: &[Entry]) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    v.iter().fold(v.len() as u64, |a, e| {
        let mut h = DefaultHasher::new();
        (&e.name, e.size, e.modified, e.is_dir, e.attrs, e.cloud).hash(&mut h);
        a.wrapping_add(h.finish())
    })
}

pub fn dir_mtime(p: &Path) -> Option<std::time::SystemTime> {
    fs::metadata(p).and_then(|m| m.modified()).ok()
}

pub type Wake = Arc<dyn Fn() + Send + Sync>;

pub fn spawn_list(tab: u64, generation: u64, path: PathBuf, tx: Sender<Msg>, wake: Wake) {
    std::thread::Builder::new()
        .name("strizh-list".into())
        .spawn(move || {
            // Внутри ZIP читаем оглавление архива, иначе — обычную папку.
            let result = match crate::archive::split_virtual(&path) {
                _ if path.as_os_str() == BIN => Ok(bin_entries()),
                Some((archive, inner)) => crate::archive::list(&archive, &inner, &path),
                None => read_dir_entries(&path).map_err(|e| crate::ops::humanize_io(&e)),
            };
            let mtime = dir_mtime(&path);
            let _ = tx.send(Msg::Listed { tab, generation, path, result, mtime });
            wake();
        })
        .expect("thread spawn");
}

/// Обход в ширину: ближайшие совпадения появляются первыми.
/// Результаты отправляются пачками не чаще ~16 раз в секунду, чтобы не перегружать UI.
pub fn search_tree(
    roots: &[PathBuf],
    query_lc: &str,
    want: crate::fs_model::Want,
    include_hidden: bool,
    cancel: &AtomicBool,
    // Уже показано по списку имён.
    shown: &std::collections::HashSet<PathBuf>,
    mut emit: impl FnMut(Vec<Entry>, u64),
) -> bool {
    let now = chrono::Local::now();
    let mut queue = std::collections::VecDeque::from(roots.to_vec());
    let mut batch = Vec::new();
    let mut found = shown.len();
    let mut dirs = 0u64;
    let mut last = Instant::now();
    while let Some(dir) = queue.pop_front() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        dirs += 1;
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for de in rd.flatten() {
            let Ok(meta) = de.metadata() else { continue };
            let ft = meta.file_type();
            let name = de.file_name().to_string_lossy().into_owned();
            let name_lc = name.to_lowercase();
            let named = matches_query(&name_lc, query_lc);
            // Чтение содержимого долгое, поэтому сначала проверяем всё остальное.
            if (named || (want.inside && !ft.is_dir()))
                && (shown.is_empty() || !shown.contains(&de.path()))
                && let Ok(e) = Entry::from_path(&de.path())
                && (include_hidden || !e.hidden)
                && want.fits(&e, now)
                && (named || (!e.cloud && !cancel.load(Ordering::Relaxed) && crate::insides::has(&e.path, &e.ext, e.size, query_lc)))
            {
                batch.push(e);
                found += 1;
                if found >= MAX_RESULTS {
                    emit(std::mem::take(&mut batch), dirs);
                    return true;
                }
            }
            // Не заходим в ссылки (junction/symlink) — защита от циклов.
            // Папки OneDrive — тоже «точки повторной обработки», но не ссылки: в них ищем.
            if ft.is_dir() && !ft.is_symlink() {
                if !include_hidden && is_hidden_meta(&name, &meta) {
                    continue;
                }
                queue.push_back(de.path());
            }
        }
        if last.elapsed() > Duration::from_millis(if batch.is_empty() { 400 } else { 60 }) {
            emit(std::mem::take(&mut batch), dirs);
            last = Instant::now();
        }
    }
    emit(batch, dirs);
    false
}

#[cfg(windows)]
pub fn is_hidden_meta(_name: &str, meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & 0x6 != 0
}
#[cfg(not(windows))]
pub fn is_hidden_meta(name: &str, _: &fs::Metadata) -> bool {
    name.starts_with('.')
}

#[allow(clippy::too_many_arguments)]
pub fn spawn_search(
    tab: u64,
    generation: u64,
    root: PathBuf,
    query: String,
    want: crate::fs_model::Want,
    include_hidden: bool,
    instant: bool,
    cancel: Arc<AtomicBool>,
    tx: Sender<Msg>,
    wake: Wake,
) {
    std::thread::Builder::new()
        .name("strizh-search".into())
        .spawn(move || {
            let q = query.to_lowercase();
            if let Some((archive, inner)) = crate::archive::split_virtual(&root) {
                let mut entries = crate::archive::list_matching(&archive, &inner, &root, Some((&q, want, &cancel))).unwrap_or_default();
                let truncated = entries.len() > MAX_RESULTS;
                entries.truncate(MAX_RESULTS);
                if !cancel.load(Ordering::Relaxed) {
                    let _ = tx.send(Msg::SearchBatch { tab, generation, entries, scanned_dirs: 1 });
                    let _ = tx.send(Msg::SearchDone { tab, generation, truncated });
                    wake();
                }
                return;
            }
            // Пустой путь — ищем на всех дисках.
            let roots = if root.as_os_str().is_empty() {
                use crate::platform::DriveKind;
                let d = crate::platform::drives().into_iter();
                d.filter(|d| matches!(d.kind, DriveKind::Fixed | DriveKind::Removable)).map(|d| d.path).collect()
            } else {
                vec![root]
            };
            let mut shown = std::collections::HashSet::new();
            if instant && !q.is_empty() {
                let t0 = Instant::now();
                let dir = crate::index::dir();
                let n = crate::index::search(&dir, &roots, &q, want, include_hidden, &cancel, MAX_RESULTS, |entries| {
                    shown.extend(entries.iter().map(|e| e.path.clone()));
                    let _ = tx.send(Msg::SearchBatch { tab, generation, entries, scanned_dirs: 0 });
                    wake();
                });
                crate::log::write(format!("поиск по списку имён: {n} за {} мс", t0.elapsed().as_millis()));
                if n >= MAX_RESULTS {
                    let _ = tx.send(Msg::SearchDone { tab, generation, truncated: true });
                    return wake();
                }
            }
            let mut last = Instant::now();
            let truncated = search_tree(&roots, &q, want, include_hidden, &cancel, &shown, |entries, scanned_dirs| {
                if !entries.is_empty() || last.elapsed() > Duration::from_millis(400) {
                    last = Instant::now();
                    let _ = tx.send(Msg::SearchBatch { tab, generation, entries, scanned_dirs });
                    wake();
                }
            });
            let _ = tx.send(Msg::SearchDone { tab, generation, truncated });
            wake();
        })
        .expect("thread spawn");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_sees_growth_and_new_files() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("a"), "1").unwrap();
        std::fs::write(t.path().join("b"), "1").unwrap();
        let mut v = read_dir_entries(t.path()).unwrap();
        let one = signature(&v);
        v.reverse();
        assert_eq!(signature(&v), one);
        std::fs::write(t.path().join("a"), "12").unwrap();
        assert_ne!(signature(&read_dir_entries(t.path()).unwrap()), one);
    }

    #[test]
    fn tree_dirs_only_folders_sorted() {
        let t = tempfile::tempdir().unwrap();
        for d in ["папка 10", "папка 2", "Альфа", ".скрытая"] {
            std::fs::create_dir(t.path().join(d)).unwrap();
        }
        std::fs::write(t.path().join("файл.txt"), b"x").unwrap();
        let v = tree_dirs(&read_dir_entries(t.path()).unwrap());
        let names: Vec<&str> = v.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(names.iter().filter(|n| !n.starts_with('.')).copied().collect::<Vec<_>>(), ["Альфа", "папка 2", "папка 10"]);
        assert!(!names.contains(&"файл.txt"));
    }

    #[test]
    fn finds_nested_breadth_first() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(t.path().join("a/b/c")).unwrap();
        fs::write(t.path().join("a/b/c/report_deep.pdf"), "").unwrap();
        fs::write(t.path().join("report_top.pdf"), "").unwrap();
        fs::write(t.path().join("a/notes.txt"), "").unwrap();
        let mut got = Vec::new();
        let truncated =
            search_tree(&[t.path().into()], "report", Default::default(), false, &AtomicBool::new(false), &Default::default(), |b, _| {
                got.extend(b.into_iter().map(|e| e.name))
            });
        assert!(!truncated);
        assert_eq!(got, ["report_top.pdf", "report_deep.pdf"]);
    }

    #[test]
    fn wildcard_and_cancel() {
        let t = tempfile::tempdir().unwrap();
        for i in 0..50 {
            fs::write(t.path().join(format!("img{i}.png")), "").unwrap();
        }
        fs::write(t.path().join("doc.txt"), "").unwrap();
        let mut n = 0;
        search_tree(&[t.path().into()], "*.png", Default::default(), false, &AtomicBool::new(false), &Default::default(), |b, _| {
            n += b.len()
        });
        assert_eq!(n, 50);
        let mut m = 0;
        search_tree(&[t.path().into()], "*.png", Default::default(), false, &AtomicBool::new(true), &Default::default(), |b, _| {
            m += b.len()
        });
        assert_eq!(m, 0);
    }

    #[cfg(not(windows))]
    #[test]
    fn hidden_dirs_skipped_unless_requested() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(t.path().join(".git")).unwrap();
        fs::write(t.path().join(".git/config_x"), "").unwrap();
        let mut n = 0;
        search_tree(&[t.path().into()], "config_x", Default::default(), false, &AtomicBool::new(false), &Default::default(), |b, _| {
            n += b.len()
        });
        assert_eq!(n, 0);
        search_tree(&[t.path().into()], "config_x", Default::default(), true, &AtomicBool::new(false), &Default::default(), |b, _| {
            n += b.len()
        });
        assert_eq!(n, 1);
    }

    #[test]
    fn searches_inside_and_by_size() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir(t.path().join("договоры")).unwrap();
        fs::write(t.path().join("договоры/2024.txt"), "Аренда гаража").unwrap();
        fs::write(t.path().join("аренда.txt"), "").unwrap();
        fs::write(t.path().join("прочее.txt"), "ничего").unwrap();
        let run = |q: &str, want: crate::fs_model::Want| {
            let mut v = Vec::new();
            search_tree(&[t.path().into()], q, want, false, &AtomicBool::new(false), &Default::default(), |b, _| {
                v.extend(b.into_iter().map(|e| e.name))
            });
            v.sort();
            v
        };
        use crate::fs_model::{Big, Want};
        assert_eq!(run("аренда", Want::default()), ["аренда.txt"]);
        assert_eq!(run("аренда", Want { inside: true, ..Default::default() }), ["2024.txt", "аренда.txt"]);
        assert_eq!(run("аренда", Want { inside: true, big: Big::Small, ..Default::default() }), ["2024.txt"]);
        assert_eq!(run("", Want { big: Big::Empty, ..Default::default() }), ["аренда.txt"], "без текста — просто отбор");
    }
}
