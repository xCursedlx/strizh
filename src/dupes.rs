//! Одинаковые файлы: сначала сравниваем размеры, потом начало и конец, и только похожие читаем целиком.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::SystemTime;

use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq)]
pub struct Copy {
    pub stamp: crate::safety::Stamp,
    pub protected: bool,
    pub path: PathBuf,
    pub modified: Option<SystemTime>,
}

/// Файлы с одним и тем же содержимым, старые сверху.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub size: u64,
    pub files: Vec<Copy>,
}

impl Copy {
    pub fn fresh(&self) -> bool {
        crate::safety::stamp(&self.path).as_ref() == Some(&self.stamp)
            && self.path.symlink_metadata().is_ok_and(|m| m.is_file())
            && !crate::cleanup::insights::synced(&self.path)
    }
}

impl Group {
    pub fn automatic(&self) -> impl Iterator<Item = &Copy> {
        self.files.iter().skip(1).filter(|f| !f.protected)
    }

    /// Сколько места освободится, если оставить один файл.
    pub fn waste(&self) -> u64 {
        self.size * (self.files.len() as u64 - 1)
    }
}

#[derive(Default)]
pub struct Progress {
    pub seen: AtomicUsize,
    /// Сколько байт сравнить и сколько уже сравнили.
    pub total: AtomicU64,
    pub done: AtomicU64,
}

const EDGE: u64 = 64 << 10;

fn digest(path: &Path, size: u64, whole: bool, pr: &Progress, cancel: &AtomicBool) -> Option<[u8; 32]> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut h = Sha256::new();
    if !whole {
        let mut b = vec![0u8; EDGE.min(size) as usize];
        f.read_exact(&mut b).ok()?;
        h.update(&b);
        if size > EDGE {
            f.seek(SeekFrom::Start(size - b.len() as u64)).ok()?;
            f.read_exact(&mut b).ok()?;
            h.update(&b);
        }
        return Some(h.finalize().into());
    }
    let mut b = vec![0u8; 1 << 20];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let n = f.read(&mut b).ok()?;
        if n == 0 {
            return Some(h.finalize().into());
        }
        h.update(&b[..n]);
        pr.done.fetch_add(n as u64, Ordering::Relaxed);
    }
}

type Files = Vec<Copy>;
/// Группа и отпечаток → размер и файлы.
type Prints = HashMap<(usize, [u8; 32]), (u64, Files)>;

/// Делит группы на более мелкие по отпечатку, работая в несколько потоков.
fn split(groups: Vec<(u64, Files)>, whole: bool, pr: &Progress, cancel: &AtomicBool) -> Vec<(u64, Files)> {
    let queue =
        Mutex::new(groups.into_iter().enumerate().flat_map(|(g, (size, v))| v.into_iter().map(move |c| (g, size, c))).collect::<Vec<_>>());
    let out: Mutex<Prints> = Mutex::default();
    let n = std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(1, 4);
    std::thread::scope(|s| {
        for _ in 0..n {
            s.spawn(|| {
                while !cancel.load(Ordering::Relaxed) {
                    let Some((g, size, c)) = queue.lock().unwrap().pop() else { return };
                    if let Some(d) = digest(&c.path, size, whole, pr, cancel) {
                        out.lock().unwrap().entry((g, d)).or_insert((size, Vec::new())).1.push(c);
                    }
                }
            });
        }
    });
    out.into_inner().unwrap().into_values().filter(|g| g.1.len() > 1).collect()
}

/// Ищет одинаковые файлы в `root` и вложенных папках. Файлы меньше `min` и папки `skip` не смотрим.
pub fn find(root: &Path, min: u64, hidden: bool, skip: &[PathBuf], pr: &Progress, cancel: &AtomicBool) -> Vec<Group> {
    let mut by_size: HashMap<u64, Files> = HashMap::new();
    if crate::cleanup::insights::synced(root) {
        return Vec::new();
    }
    let mut stack = vec![(root.to_path_buf(), root.ancestors().any(crate::cleanup::library))];
    while let Some((d, parent_protected)) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            return Vec::new();
        }
        // Ошибки чтения и ссылки пропускаем: по ссылке нашёлся бы тот же самый файл.
        let entries = crate::fs_model::read_dir_entries(&d).unwrap_or_default();
        let protected = parent_protected
            || crate::cleanup::library(&d)
            || entries.iter().any(|e| {
                matches!(e.ext.as_str(), "exe" | "acf")
                    || matches!(e.name_lc.as_str(), "steam_api64.dll" | "unityplayer.dll" | ".egstore" | "gameinfo.txt")
            });
        for e in entries {
            // Файлы только в облаке тоже: сравнение начало бы их скачивать.
            if e.is_link || e.cloud || (e.hidden && !hidden) {
                continue;
            }
            if e.is_dir {
                // Корзина и служебные папки Windows — не место для уборки.
                let service = matches!(e.name_lc.as_str(), "$recycle.bin" | "system volume information");
                if !service && !crate::cleanup::insights::synced(&e.path) && !skip.contains(&e.path) {
                    stack.push((e.path, protected));
                }
            } else {
                pr.seen.fetch_add(1, Ordering::Relaxed);
                if e.size >= min.max(1)
                    && let Some(stamp) = crate::safety::stamp(&e.path)
                    && stamp.size == e.size
                    && Some(stamp.modified) == e.modified
                {
                    by_size.entry(e.size).or_default().push(Copy { stamp, protected, path: e.path, modified: e.modified });
                }
            }
        }
    }
    let same = |m: HashMap<u64, Files>| m.into_iter().filter(|g| g.1.len() > 1).collect::<Vec<_>>();
    let edges = split(same(by_size), false, pr, cancel);
    // Мелкие файлы уже прочитаны целиком.
    let (small, big): (Vec<_>, Vec<_>) = edges.into_iter().partition(|g| g.0 <= EDGE);
    pr.total.store(big.iter().map(|g| g.0 * g.1.len() as u64).sum(), Ordering::Relaxed);
    let mut all: Vec<Group> = small
        .into_iter()
        .chain(split(big, true, pr, cancel))
        .map(|(size, mut files)| {
            files.sort_by(|a, b| (a.modified, &a.path).cmp(&(b.modified, &b.path)));
            // Жёсткие ссылки — один и тот же файл под разными именами: удаление места не освободит.
            let mut seen = std::collections::HashSet::new();
            files.retain(|f| crate::platform::file_id(&f.path).is_none_or(|id| seen.insert(id)));
            Group { size, files }
        })
        .filter(|g| g.files.len() > 1)
        .collect();
    if cancel.load(Ordering::Relaxed) {
        return Vec::new();
    }
    all.sort_by(|a, b| b.waste().cmp(&a.waste()).then_with(|| a.files[0].path.cmp(&b.files[0].path)));
    all
}

#[cfg(test)]
mod tests {
    #[test]
    fn preview11_keeper_and_selection() {
        for n in 0..3 {
            let t = tempfile::tempdir().unwrap();
            for d in ["Games/One", "Games/Two"] {
                std::fs::create_dir_all(t.path().join(d)).unwrap();
                std::fs::write(t.path().join(d).join("data.bin"), b"abc").unwrap();
            }
            let g = find(t.path(), 0, true, &[], &Progress::default(), &AtomicBool::new(false));
            assert_eq!(g[0].automatic().count(), 0);
            let f = &g[0].files;
            let plan = crate::cleanup::Plan::Duplicates(vec![(f[0].clone(), f[1].clone())]);
            assert!(plan.validate().is_ok());
            if n == 2 {
                std::fs::rename(&f[1].path, t.path().join("moved")).unwrap();
            } else {
                std::fs::write(&f[n].path, b"xyz").unwrap();
            }
            assert!(plan.validate().is_err());
        }
    }

    use super::*;

    #[test]
    fn groups_only_identical() {
        let t = tempfile::tempdir().unwrap();
        let w = |n: &str, b: &[u8]| {
            let p = t.path().join(n);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b).unwrap();
        };
        let mut big = vec![7u8; 400_000];
        w("a/фото.jpg", &big);
        w("b/фото копия.jpg", &big);
        big[200_000] = 8; // края одинаковы, отличие в середине
        w("c/похожее.jpg", &big);
        std::fs::hard_link(t.path().join("a/фото.jpg"), t.path().join("a/я та же.jpg")).unwrap();
        w("1.txt", b"one");
        w("2.txt", b"two");
        w("3.txt", b"one");
        w("пусто1", b"");
        w("пусто2", b"");
        let pr = Progress::default();
        let g = find(t.path(), 0, true, &[], &pr, &AtomicBool::new(false));
        let names: Vec<Vec<String>> = g
            .iter()
            .map(|g| {
                let mut v: Vec<String> = g.files.iter().map(|f| f.path.file_name().unwrap().to_string_lossy().into_owned()).collect();
                v.sort();
                v
            })
            .collect();
        assert_eq!(names, [vec!["фото копия.jpg", "фото.jpg"], vec!["1.txt", "3.txt"]]);
        assert_eq!((g[0].waste(), pr.seen.load(Ordering::Relaxed)), (400_000, 9));
        assert_eq!(find(t.path(), 1000, true, &[], &pr, &AtomicBool::new(false)).len(), 1);
        assert!(find(t.path(), 0, true, &[], &pr, &AtomicBool::new(true)).is_empty());
        assert_eq!(find(t.path(), 0, true, &[t.path().join("b")], &pr, &AtomicBool::new(false)).len(), 1, "пропущенная папка");
    }

    #[cfg(unix)]
    #[test]
    fn links_are_not_copies() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("a"), "текст").unwrap();
        std::os::unix::fs::symlink(t.path().join("a"), t.path().join("b")).unwrap();
        std::os::unix::fs::symlink(t.path(), t.path().join("круг")).unwrap();
        assert!(find(t.path(), 0, true, &[], &Progress::default(), &AtomicBool::new(false)).is_empty());
    }
}
