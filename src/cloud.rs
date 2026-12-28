//! OneDrive: где на самом деле лежит файл — на диске или только в облаке — и просьбы держать его
//! здесь или освободить место. Просьба — это пометка на файле, выполняет её сам OneDrive.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::fs_model::Entry;

const PINNED: u32 = 0x8_0000;
const UNPINNED: u32 = 0x10_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
    /// Только в облаке: откроется через интернет.
    Online,
    /// Скачан, но OneDrive может убрать его, если кончится место.
    Here,
    /// Всегда на этом компьютере.
    Always,
}

impl Kept {
    pub fn text(self) -> &'static str {
        match self {
            Kept::Online => "Только в облаке: места на диске не занимает",
            Kept::Here => "Скачан на этот компьютер",
            Kept::Always => "Всегда хранится на этом компьютере",
        }
    }
}

fn roots() -> &'static [PathBuf] {
    static R: OnceLock<Vec<PathBuf>> = OnceLock::new();
    R.get_or_init(|| {
        let v = ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"].iter().filter_map(std::env::var_os).map(PathBuf::from);
        v.filter(|p| p.is_absolute()).collect()
    })
}

/// Лежит ли путь внутри папки OneDrive (сама папка не в счёт).
pub fn inside(p: &Path) -> bool {
    roots().iter().any(|r| p != r && p.starts_with(r))
}

pub fn kept(e: &Entry) -> Option<Kept> {
    let pinned = e.attrs & PINNED != 0;
    if e.cloud {
        Some(Kept::Online)
    } else if pinned {
        Some(Kept::Always)
    } else if e.is_dir && e.attrs & UNPINNED != 0 {
        Some(Kept::Online)
    } else {
        // О скачанном файле Windows отдельно не помечает: судим по месту.
        inside(&e.path).then_some(Kept::Here)
    }
}

/// Просит OneDrive держать файлы на диске (`true`) или освободить место. Ответ: скольким файлам и
/// папкам поставлена пометка и что не вышло.
pub fn keep(paths: &[PathBuf], here: bool) -> (usize, Vec<String>) {
    let (add, remove) = if here { (PINNED, UNPINNED) } else { (UNPINNED, PINNED) };
    let (mut n, mut bad) = (0, Vec::new());
    let mut todo = paths.to_vec();
    while let Some(p) = todo.pop() {
        match crate::platform::change_attrs(&p, add, remove) {
            Ok(()) => n += 1,
            Err(e) => bad.push(format!("«{}»: {}", p.display(), crate::ops::humanize_io(&e))),
        }
        let link = std::fs::symlink_metadata(&p).map_or(true, |m| m.is_symlink());
        if !link && p.is_dir() {
            todo.extend(std::fs::read_dir(&p).into_iter().flatten().flatten().map(|e| e.path()));
        }
    }
    (n, bad)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_comes_from_attributes() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("a"), "1").unwrap();
        let mut e = Entry::from_path(&t.path().join("a")).unwrap();
        e.attrs = 0;
        assert_eq!(kept(&e), None, "обычный файл пометок не имеет");
        e.attrs = PINNED;
        assert_eq!(kept(&e), Some(Kept::Always));
        e.cloud = true;
        assert_eq!(kept(&e), Some(Kept::Online), "закреплён, но ещё не скачан");
    }

    #[test]
    fn keep_goes_into_folders() {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir(t.path().join("d")).unwrap();
        std::fs::write(t.path().join("d/a"), "1").unwrap();
        assert_eq!(keep(&[t.path().join("d")], true), (2, vec![]));
        assert_eq!(keep(&[t.path().join("нет")], true).1.len(), 1);
    }
}
