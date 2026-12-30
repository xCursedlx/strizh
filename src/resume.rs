//! Продолжение прерванного копирования. Большой перенос ведёт дневник: что переносим, куда и какой файл
//! пишется сейчас. Если компьютер выключился или программа упала, следующий запуск находит дневник и
//! предлагает продолжить: готовые файлы не копируются заново.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::ops::TransferKind;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Head {
    pub kind: TransferKind,
    pub dest: PathBuf,
    /// Источник, место назначения и лежит ли там прежний файл, который надо заменить.
    pub items: Vec<(PathBuf, PathBuf, bool)>,
    /// Папки, слитые с существующими: после переноса удаляются, если опустели.
    pub merged: Vec<PathBuf>,
    pub files: u64,
    pub bytes: u64,
}

#[derive(Serialize, Deserialize)]
enum Line {
    Head(Head),
    /// Элемент начат и пишется под этим именем.
    Begin(usize, PathBuf),
    /// Сейчас пишется этот файл.
    File(PathBuf),
    Done(usize),
}

/// Мелкие переносы дневника не ведут: они быстрее, чем вопрос о продолжении.
fn worth(files: u64, bytes: u64) -> bool {
    cfg!(test) || files > 200 || bytes > 100 << 20
}

fn dir() -> PathBuf {
    let d = dirs::data_local_dir().unwrap_or_else(std::env::temp_dir).join("Strizh");
    if cfg!(test) { std::env::temp_dir().join(format!("Strizh-test-copy-{:?}", std::thread::current().id())) } else { d }
}

/// Открытый дневник. Заперт, пока идёт перенос; исчезает, когда перенос закончен.
pub struct Trail {
    file: Option<fs::File>,
    path: PathBuf,
}

impl Trail {
    pub fn start(head: Head) -> Option<Trail> {
        if !worth(head.files, head.bytes) {
            return None;
        }
        let make = || -> std::io::Result<Trail> {
            fs::create_dir_all(dir())?;
            let path = crate::ops::temp_beside(&dir().join("x")).with_extension("copy");
            let file = fs::File::create_new(&path)?;
            file.try_lock()?;
            let mut t = Trail { file: Some(file), path };
            t.put(&Line::Head(head));
            t.file.as_ref().unwrap().sync_all()?;
            Ok(t)
        };
        make().ok()
    }

    fn put(&mut self, l: &Line) {
        if let (Some(f), Ok(mut b)) = (&mut self.file, serde_json::to_vec(l)) {
            b.push(b'\n');
            let _ = f.write_all(&b);
        }
    }

    pub fn begin(&mut self, i: usize, to: &Path) {
        self.put(&Line::Begin(i, to.to_path_buf()));
    }

    pub fn writing(&mut self, dst: &Path) {
        self.put(&Line::File(dst.to_path_buf()));
    }

    pub fn done(&mut self, i: usize) {
        self.put(&Line::Done(i));
    }

    /// Как при внезапном обрыве: дневник остаётся на диске.
    #[cfg(test)]
    fn abandon(mut self) {
        self.file = None;
    }
}

impl Drop for Trail {
    fn drop(&mut self) {
        if let Some(f) = self.file.take() {
            drop(f);
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Прерванный перенос. Пока он в руках, другое окно его не предложит; если его просто отпустить,
/// дневник останется до следующего запуска.
pub struct Lost {
    pub head: Head,
    pub begun: HashMap<usize, PathBuf>,
    pub done: HashSet<usize>,
    /// Файл, на котором всё оборвалось: он мог записаться не целиком.
    pub last: Option<PathBuf>,
    file: fs::File,
    path: PathBuf,
}

impl std::fmt::Debug for Lost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Lost({} → {})", self.head.items.len(), self.head.dest.display())
    }
}

impl Lost {
    fn open(path: PathBuf) -> Option<Lost> {
        let mut file = fs::File::options().read(true).write(true).open(&path).ok()?;
        file.try_lock().ok()?; // перенос ещё идёт в другом окне
        let mut b = Vec::new();
        file.read_to_end(&mut b).ok()?;
        let mut lines = b.split(|c| *c == b'\n').filter_map(|l| serde_json::from_slice::<Line>(l).ok());
        let Some(Line::Head(head)) = lines.next() else {
            // Оборвалось раньше, чем началось копирование.
            drop(file);
            let _ = fs::remove_file(&path);
            return None;
        };
        let (mut begun, mut done, mut last) = (HashMap::new(), HashSet::new(), None);
        for l in lines {
            match l {
                Line::Begin(i, to) => _ = begun.insert(i, to),
                Line::File(p) => last = Some(p),
                Line::Done(i) => _ = done.insert(i),
                Line::Head(_) => {}
            }
        }
        // Дальше дописываем с новой строки: последняя могла оборваться на полуслове.
        let _ = file.write_all(b"\n");
        Some(Lost { head, begun, done, last, file, path })
    }

    pub fn into_trail(self) -> Trail {
        Trail { file: Some(self.file), path: self.path }
    }

    pub fn left(&self) -> usize {
        self.head.items.len() - self.done.len()
    }

    /// Forget the journal only. A path is not proof of ownership.
    pub fn discard(self) {
        drop(self.into_trail());
    }
}

pub fn lost() -> Vec<Lost> {
    let files = fs::read_dir(dir()).into_iter().flatten().flatten().map(|e| e.path());
    files.filter(|p| p.extension().is_some_and(|x| x == "copy")).filter_map(Lost::open).collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn rc_audit_resume_different_bytes() {
        let t = tempfile::tempdir().unwrap();
        let l = broken(t.path(), TransferKind::Move);
        let src = l.head.items[0].0.join("a");
        let dst = l.head.items[0].1.join("a");
        write(&dst, "zzzzzzzzzz");
        assert_ne!(fs::read(&src).unwrap(), fs::read(&dst).unwrap());
        let r = ops::resume(l, &prog(), &AtomicBool::new(false)).unwrap();
        println!("failed={} source_exists={} dest={}", r.failed.len(), src.exists(), fs::read_to_string(&dst).unwrap());
        assert!(src.exists() && !r.failed.is_empty());
        assert_eq!(fs::read(&dst).unwrap(), b"zzzzzzzzzz");
    }
    #[test]
    fn rc_audit_discard_replaced_partial() {
        let t = tempfile::tempdir().unwrap();
        let l = broken(t.path(), TransferKind::Copy);
        let dst = l.head.items[0].1.join("b");
        write(&dst, "new independent data");
        l.discard();
        assert_eq!(fs::read_to_string(dst).ok().as_deref(), Some("new independent data"));
    }
    #[test]
    fn rc_audit_resume_replaced_partial() {
        let t = tempfile::tempdir().unwrap();
        let l = broken(t.path(), TransferKind::Copy);
        let dst = l.head.items[0].1.join("b");
        write(&dst, "new independent data");
        ops::resume(l, &prog(), &AtomicBool::new(false)).unwrap();
        assert_eq!(fs::read_to_string(dst).ok().as_deref(), Some("new independent data"));
    }

    use super::*;
    use crate::ops::{self, Policy, Progress};
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};

    fn write(p: &Path, s: &str) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, s).unwrap();
        // Старая дата: недописанный файл от готового отличаем по ней.
        fs::File::options()
            .write(true)
            .open(p)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000))
            .unwrap();
    }

    fn prog() -> ops::SharedProgress {
        Arc::new(Mutex::new(Progress::default()))
    }

    /// Папка из трёх файлов, оборванная на втором.
    fn broken(t: &Path, kind: TransferKind) -> Lost {
        broken_fixture(t, kind, true)
    }
    fn broken_fixture(t: &Path, kind: TransferKind, legacy: bool) -> Lost {
        for n in ["a", "b", "c"] {
            write(&t.join("src/дело").join(n), &n.repeat(10));
        }
        write(&t.join("src/один.txt"), "один");
        let dest = t.join("dst");
        fs::create_dir_all(dest.join("дело")).unwrap();
        fs::copy(t.join("src/дело/a"), dest.join("дело/a")).unwrap();
        write(&dest.join("дело/a"), &"a".repeat(10));
        let partial = dest.join(if legacy { "дело/b" } else { "дело/~strizh-recovery.tmp" });
        fs::write(&partial, "bb").unwrap();
        let items = ["дело", "один.txt"].map(|n| (t.join("src").join(n), dest.join(n), false)).to_vec();
        let mut j = Trail::start(Head { kind, dest: dest.clone(), items, merged: vec![], files: 4, bytes: 34 }).unwrap();
        j.begin(0, &dest.join("дело"));
        j.writing(&dest.join("дело/a"));
        j.writing(&partial);
        assert!(lost().is_empty(), "пока перенос идёт, предлагать нечего");
        j.abandon();
        let mut v = lost();
        assert_eq!(v.len(), 1);
        v.pop().unwrap()
    }

    #[test]
    fn continues_where_it_stopped() {
        for kind in [TransferKind::Copy, TransferKind::Move] {
            let t = tempfile::tempdir().unwrap();
            let l = broken_fixture(t.path(), kind, false);
            assert_eq!(l.left(), 2);
            let p = prog();
            let r = ops::resume(l, &p, &AtomicBool::new(false)).unwrap();
            assert!(r.failed.is_empty(), "{:?}", r.failed);
            assert_eq!(r.done.len(), 2);
            for n in ["a", "b", "c"] {
                assert_eq!(fs::read_to_string(t.path().join("dst/дело").join(n)).unwrap(), n.repeat(10));
            }
            assert_eq!(fs::read_dir(t.path().join("dst")).unwrap().count(), 2);
            assert_eq!(t.path().join("src/дело").exists(), kind == TransferKind::Copy);
            assert_eq!(p.lock().unwrap().done_files, 4);
            assert!(lost().is_empty());
        }
    }

    #[test]
    fn changed_copy_is_not_overwritten() {
        let t = tempfile::tempdir().unwrap();
        let l = broken(t.path(), TransferKind::Move);
        fs::write(t.path().join("dst/дело/a"), "правка").unwrap();
        let r = ops::resume(l, &prog(), &AtomicBool::new(false)).unwrap();
        assert!(r.failed.iter().any(|f| f.contains("отличается")), "{:?}", r.failed);
        assert_eq!(fs::read_to_string(t.path().join("dst/дело/a")).unwrap(), "правка");
        assert!(t.path().join("src/дело/a").exists());
    }

    #[test]
    fn missing_disk_keeps_the_diary_and_refusal_preserves_partial() {
        let t = tempfile::tempdir().unwrap();
        let l = broken(t.path(), TransferKind::Copy);
        fs::rename(t.path().join("dst"), t.path().join("нет")).unwrap();
        assert!(ops::resume(l, &prog(), &AtomicBool::new(false)).is_err());
        fs::rename(t.path().join("нет"), t.path().join("dst")).unwrap();
        lost().pop().unwrap().discard();
        assert!(t.path().join("dst/дело/a").exists() && fs::read(t.path().join("dst/дело/b")).unwrap() == b"bb");
        assert!(lost().is_empty());
    }

    #[test]
    fn replacement_requires_fresh_confirmation() {
        let t = tempfile::tempdir().unwrap();
        let (src, dst) = (t.path().join("s/ф.txt"), t.path().join("d/ф.txt"));
        write(&src, "новый файл");
        write(&dst, "старый");
        let tmp = t.path().join("d/~strizh-1-77.tmp");
        fs::write(&tmp, "нов").unwrap();
        let head = Head {
            kind: TransferKind::Copy,
            dest: t.path().join("d"),
            items: vec![(src, dst.clone(), true)],
            merged: vec![],
            files: 1,
            bytes: 9,
        };
        let mut j = Trail::start(head).unwrap();
        j.begin(0, &tmp);
        j.writing(&tmp);
        j.abandon();
        let r = ops::resume(lost().pop().unwrap(), &prog(), &AtomicBool::new(false)).unwrap();
        assert!(!r.failed.is_empty());
        assert_eq!(fs::read_to_string(&dst).unwrap(), "старый");
        assert_eq!(fs::read_to_string(&tmp).unwrap(), "нов");
        assert_eq!(fs::read_to_string(t.path().join("s/ф.txt")).unwrap(), "новый файл");
    }

    #[test]
    fn asks_once_and_retries_what_failed() {
        let t = tempfile::tempdir().unwrap();
        write(&t.path().join("s/дело/a"), "a");
        write(&t.path().join("s/дело/b"), "b");
        let dest = t.path().join("d");
        fs::create_dir_all(&dest).unwrap();
        // Чтение «b» не удаётся, пока человек не нажмёт «Повторить».
        let b = t.path().join("s/дело/b");
        for retry in [true, false] {
            let p = prog();
            p.lock().unwrap().interactive = true;
            p.lock().unwrap().fail_once = Some(b.clone());
            let (p2, src, d) = (p.clone(), vec![t.path().join("s/дело")], dest.clone());
            let h = std::thread::spawn(move || {
                ops::transfer_report(&src, &d, TransferKind::Copy, Policy::KeepBoth, &p2, &AtomicBool::new(false)).unwrap()
            });
            let ask = loop {
                if let Some(a) = p.lock().unwrap().ask.clone() {
                    break a;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            };
            assert_eq!(ask.lines.len(), 1);
            assert!(!ask.full);
            p.lock().unwrap().answer = Some(retry);
            let r = h.join().unwrap();
            assert_eq!(r.failed.is_empty(), retry, "{:?}", r.failed);
            assert_eq!(r.done[0].1.join("b").exists(), retry);
            assert!(r.done[0].1.join("a").exists());
        }
    }
}
