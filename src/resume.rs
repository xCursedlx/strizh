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
    #[serde(default)]
    pub destination_id: Option<(u64, u64)>,
    #[serde(default)]
    pub source_ids: Vec<Option<(u64, u64)>>,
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
pub fn worth(files: u64, bytes: u64) -> bool {
    cfg!(test) || files > 200 || bytes > 100 << 20
}

fn dir() -> PathBuf {
    let d = dirs::data_local_dir().unwrap_or_else(std::env::temp_dir).join("Strizh");
    if cfg!(test) {
        std::env::temp_dir().join(format!("Strizh-test-copy-{}-{:?}", std::process::id(), std::thread::current().id()))
    } else {
        d
    }
}

/// Открытый дневник. Заперт, пока идёт перенос; исчезает, когда перенос закончен.
pub struct Trail {
    file: Option<fs::File>,
    path: PathBuf,
}

impl Trail {
    pub fn start(mut head: Head) -> Option<Trail> {
        if !worth(head.files, head.bytes) {
            return None;
        }
        let make = || -> std::io::Result<Trail> {
            fs::create_dir_all(dir())?;
            let path = crate::ops::temp_beside(&dir().join("x")).with_extension("copy");
            let file = fs::File::create_new(&path)?;
            file.try_lock()?;
            let mut t = Trail { file: Some(file), path };
            head.destination_id = crate::safety::stamp(&head.dest).map(|s| s.id);
            head.source_ids = head.items.iter().map(|(src, _, _)| crate::safety::stamp(src).map(|s| s.id)).collect();
            t.put(&Line::Head(head))?;
            t.file.as_ref().unwrap().sync_all()?;
            Ok(t)
        };
        make().ok()
    }

    fn put(&mut self, l: &Line) -> std::io::Result<()> {
        let f = self.file.as_mut().ok_or(std::io::ErrorKind::BrokenPipe)?;
        let mut b = serde_json::to_vec(l)?;
        b.push(b'\n');
        f.write_all(&b)
    }
    pub fn preserve(mut self) -> std::io::Result<()> {
        self.file.take().unwrap().sync_all()
    }

    pub fn begin(&mut self, i: usize, to: &Path) -> std::io::Result<()> {
        self.put(&Line::Begin(i, to.to_path_buf()))
    }

    pub fn writing(&mut self, dst: &Path) -> std::io::Result<()> {
        self.put(&Line::File(dst.to_path_buf()))
    }

    pub fn done(&mut self, i: usize) -> std::io::Result<()> {
        self.put(&Line::Done(i))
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
            if !std::thread::panicking() {
                let _ = fs::remove_file(&self.path);
            }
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
    /// Размер при чтении журнала. Путь не подтверждает право удалить файл.
    pub possible_partial_bytes: Option<u64>,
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
        let mut lines = b.split(|c| *c == b'\n').map(serde_json::from_slice::<Line>);
        let Some(Ok(Line::Head(head))) = lines.next() else {
            // An unknown .copy file is not ours to delete.
            return None;
        };
        let (mut begun, mut done, mut last) = (HashMap::new(), HashSet::new(), None);
        for l in lines {
            match l {
                Ok(Line::Begin(i, to)) if i < head.items.len() => {
                    begun.insert(i, to);
                }
                Ok(Line::File(p)) => last = Some(p),
                Ok(Line::Done(i)) if i < head.items.len() && begun.contains_key(&i) => {
                    done.insert(i);
                }
                _ => {}
            }
        }
        // Дальше дописываем с новой строки: последняя могла оборваться на полуслове.
        if !b.ends_with(b"\n") {
            file.write_all(b"\n").ok()?;
        }
        let possible_partial_bytes = last.as_deref().and_then(|p| {
            let name = p.file_name()?.to_str()?;
            if !name.starts_with("~strizh-") || !name.ends_with(".tmp")
                || !p.starts_with(&head.dest) || p.components().any(|c| c == std::path::Component::ParentDir)
            {
                return None;
            }
            let m = p.symlink_metadata().ok()?;
            m.is_file().then_some(m.len())
        });
        Some(Lost { head, begun, done, last, possible_partial_bytes, file, path })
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
    #[cfg(windows)]
    fn run_prompt(root: &Path, error: Option<i32>, retry: bool, lock: Option<fs::File>) -> ops::Report {
        let p = prog();
        {
            let mut q = p.lock().unwrap();
            q.interactive = true;
            q.inject_error = error;
        }
        let c = Arc::new(AtomicBool::new(false));
        let (worker, cancel, src, dst) = (p.clone(), c.clone(), root.join("s/data"), root.join("d"));
        let marker = root.join("where");
        let h = std::thread::spawn(move || {
            fs::write(marker, super::dir().to_str().unwrap()).unwrap();
            ops::transfer_report(&[src], &dst, TransferKind::Copy, Policy::KeepBoth, &worker, &cancel).unwrap()
        });
        let start = std::time::Instant::now();
        let prompt = loop {
            if let Some(q) = p.lock().unwrap().ask.clone() {
                break q;
            }
            if h.is_finished() || start.elapsed().as_secs() > 10 {
                c.store(true, std::sync::atomic::Ordering::Relaxed);
                panic!("no prompt: {:?}", h.join().unwrap().failed);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        assert_eq!(prompt.full, error.is_some());
        if lock.is_some() {
            assert!(prompt.lines[0].contains("занят"), "{:?}", prompt.lines);
        }
        drop(lock);
        p.lock().unwrap().answer = Some(retry);
        h.join().unwrap()
    }
    #[test]
    fn preview13_missing_completed_item() {
        let t = tempfile::tempdir().unwrap();
        let mut j = broken_fixture(t.path(), TransferKind::Copy, false);
        j.done.insert(0);
        fs::rename(t.path().join("dst/дело"), t.path().join("missing")).unwrap();
        let r = ops::resume(j, &prog(), &AtomicBool::new(false)).unwrap();
        assert_eq!(r.done.len(), 1);
        assert!(r.failed.iter().any(|e| e.contains("завершённой")));
        assert!(t.path().join("src/дело/a").is_file());
    }
    #[test]
    fn preview13_legacy_missing_ids() {
        let t = tempfile::tempdir().unwrap();
        let j = broken_fixture(t.path(), TransferKind::Copy, false);
        let path = j.path.clone();
        drop(j);
        let b = fs::read_to_string(&path).unwrap();
        let (header, rest) = b.split_once('\n').unwrap();
        let mut value: serde_json::Value = serde_json::from_str(header).unwrap();
        for field in ["destination_id", "source_ids"] {
            value["Head"].as_object_mut().unwrap().remove(field);
        }
        fs::write(&path, format!("{value}\n{rest}")).unwrap();
        let j = Lost::open(path).unwrap();
        assert!(j.head.destination_id.is_none());
        let r = ops::resume(j, &prog(), &AtomicBool::new(false)).unwrap();
        assert_eq!(r.done.len(), 2);
        assert!(r.failed.is_empty());
    }
    #[cfg(windows)]
    #[test]
    fn preview13_exit_mid_write() {
        if let Some(dir) = std::env::var_os("STRIZH_13_MID_WRITE") {
            let t = PathBuf::from(dir);
            let p = prog();
            {
                let mut q = p.lock().unwrap();
                q.interactive = true;
                q.exit_during_copy = true;
            }
            fs::write(t.join("where"), super::dir().to_str().unwrap()).unwrap();
            let _ =
                ops::transfer_report(&[t.join("s/data")], &t.join("d"), TransferKind::Copy, Policy::KeepBoth, &p, &AtomicBool::new(false));
            panic!("expected mid-copy exit");
        }
        let t = setup13();
        let src = t.path().join("s/data");
        let bytes: Vec<_> = (0..16 * 1024 * 1024).map(|i| (i % 251) as u8).collect();
        fs::write(&src, &bytes).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "resume::tests::preview13_exit_mid_write"])
            .env("STRIZH_13_MID_WRITE", t.path())
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(75));
        let d = PathBuf::from(fs::read_to_string(t.path().join("where")).unwrap());
        let j = Lost::open(d.read_dir().unwrap().next().unwrap().unwrap().path()).unwrap();
        assert_eq!(j.left(), 1);
        assert!(!t.path().join("d/data").exists());
        assert_eq!(fs::read(&src).unwrap(), bytes);
        let r = ops::resume(j, &prog(), &AtomicBool::new(false)).unwrap();
        assert!(r.failed.is_empty(), "{:?}", r.failed);
        assert_eq!(fs::read(t.path().join("d/data")).unwrap(), bytes);
    }
    fn setup13() -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        write(&t.path().join("s/data"), "original payload");
        fs::create_dir(t.path().join("d")).unwrap();
        t
    }
    #[cfg(windows)]
    #[test]
    fn preview13_locked_retry_and_skip() {
        use std::os::windows::fs::OpenOptionsExt;
        for retry in [false, true] {
            let t = setup13();
            let src = t.path().join("s/data");
            let lock = fs::OpenOptions::new().read(true).share_mode(0).open(&src).unwrap();
            let r = run_prompt(t.path(), None, retry, Some(lock));
            assert_eq!(r.failed.is_empty(), retry, "{:?}", r.failed);
            assert_eq!(r.done.len(), usize::from(retry));
            assert_eq!(fs::read(&src).unwrap(), b"original payload");
            let dst = t.path().join("d/data");
            if retry {
                assert_eq!(fs::read(dst).unwrap(), b"original payload");
            } else {
                assert!(!dst.exists());
            }
        }
    }
    #[cfg(windows)]
    #[test]
    fn preview13_full_retry_and_stop() {
        for retry in [false, true] {
            let t = setup13();
            let r = run_prompt(t.path(), Some(112), retry, None);
            assert_eq!(r.failed.is_empty(), retry, "{:?}", r.failed);
            let dst = t.path().join("d/data");
            assert_eq!(fs::read(t.path().join("s/data")).unwrap(), b"original payload");
            if !retry {
                assert!(r.done.is_empty() && !dst.exists() && r.failed.iter().any(|e| e.contains("место")));
                let d = fs::read_dir(t.path().join("d")).unwrap().next().unwrap().unwrap().path();
                assert_eq!(fs::read(&d).unwrap(), b"partial");
                let dir = PathBuf::from(fs::read_to_string(t.path().join("where")).unwrap());
                let j = Lost::open(dir.read_dir().unwrap().next().unwrap().unwrap().path()).unwrap();
                let r = ops::resume(j, &prog(), &AtomicBool::new(false)).unwrap();
                assert!(r.failed.is_empty(), "{:?}", r.failed);
            }
            assert_eq!(fs::read(dst).unwrap(), b"original payload");
        }
    }
    #[cfg(windows)]
    #[test]
    fn preview13_offline_reconnect() {
        for code in [21, 64, 1167, 1117] {
            let t = setup13();
            let p = prog();
            {
                let mut q = p.lock().unwrap();
                q.interactive = true;
                q.inject_error = Some(code);
            }
            let src = t.path().join("s/data");
            let dest = t.path().join("d");
            let r =
                ops::transfer_report(std::slice::from_ref(&src), &dest, TransferKind::Copy, Policy::KeepBoth, &p, &AtomicBool::new(false))
                    .unwrap();
            assert!(r.done.is_empty() && r.failed.iter().any(|s| s.contains("недоступен")));
            assert!(!dest.join("data").exists());
            let j = lost().pop().unwrap();
            assert_eq!(j.left(), 1);
            let r = ops::resume(j, &prog(), &AtomicBool::new(false)).unwrap();
            assert!(r.failed.is_empty() && lost().is_empty());
            assert_eq!(fs::read(dest.join("data")).unwrap(), fs::read(src).unwrap());
        }
    }
    #[test]
    fn preview13_reused_destination() {
        let t = tempfile::tempdir().unwrap();
        let j = broken_fixture(t.path(), TransferKind::Move, false);
        let dest = t.path().join("dst");
        let old = t.path().join("off");
        fs::rename(&dest, &old).unwrap();
        fs::create_dir(&dest).unwrap();
        assert!(ops::resume(j, &prog(), &AtomicBool::new(false)).is_err());
        assert_eq!(dest.read_dir().unwrap().count(), 0);
        assert!(t.path().join("src/дело/a").exists());
        fs::rename(&dest, t.path().join("other")).unwrap();
        fs::rename(old, &dest).unwrap();
        let r = ops::resume(lost().pop().unwrap(), &prog(), &AtomicBool::new(false)).unwrap();
        assert!(r.failed.is_empty() && lost().is_empty());
        assert_eq!(fs::read(dest.join("дело/b")).unwrap(), b"bbbbbbbbbb");
    }
    #[test]
    fn preview13_reused_source() {
        let t = tempfile::tempdir().unwrap();
        let j = broken_fixture(t.path(), TransferKind::Move, false);
        let src = t.path().join("src/один.txt");
        fs::rename(&src, t.path().join("old")).unwrap();
        write(&src, "other");
        assert!(ops::resume(j, &prog(), &AtomicBool::new(false)).is_err());
        assert_eq!(fs::read(src).unwrap(), b"other");
        assert!(t.path().join("src/дело/a").exists());
        lost().pop().unwrap().discard();
    }
    #[test]
    fn preview13_torn_journal() {
        let t = tempfile::tempdir().unwrap();
        let j = broken_fixture(t.path(), TransferKind::Copy, false);
        let path = j.path.clone();
        drop(j);
        let mut f = fs::OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(b"{\"Done\":900}\n{\"Done\":901}\n{\"Done\":902}\n{\"Beg").unwrap();
        drop(f);
        let j = Lost::open(path).unwrap();
        assert_eq!(j.left(), 2);
        let r = ops::resume(j, &prog(), &AtomicBool::new(false)).unwrap();
        assert_eq!(r.done.len(), 2);
        assert!(r.failed.is_empty());
    }
    #[cfg(windows)]
    #[test]
    fn preview13_process_exit() {
        use std::os::windows::fs::OpenOptionsExt;
        if let Some(dir) = std::env::var_os("STRIZH_13_CHILD") {
            let t = PathBuf::from(dir);
            let p = prog();
            p.lock().unwrap().interactive = true;
            let src = t.join("s/data");
            let dst = t.join("d");
            let jdir = super::dir();
            fs::write(t.join("where"), jdir.to_str().unwrap()).unwrap();
            let state = p.clone();
            std::thread::spawn(move || {
                for _ in 0..500 {
                    if state.lock().unwrap().ask.is_some() {
                        std::process::exit(73);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                std::process::exit(74);
            });
            let _ = ops::transfer_report(&[src], &dst, TransferKind::Copy, Policy::KeepBoth, &p, &AtomicBool::new(false));
            panic!("expected lock");
        }
        let t = setup13();
        let src = t.path().join("s/data");
        let lock = fs::OpenOptions::new().read(true).share_mode(0).open(&src).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "resume::tests::preview13_process_exit"])
            .env("STRIZH_13_CHILD", t.path())
            .status()
            .unwrap();
        drop(lock);
        assert_eq!(status.code(), Some(73));
        let d = PathBuf::from(fs::read_to_string(t.path().join("where")).unwrap());
        let j = Lost::open(d.read_dir().unwrap().next().unwrap().unwrap().path()).unwrap();
        assert_eq!(j.left(), 1);
        let r = ops::resume(j, &prog(), &AtomicBool::new(false)).unwrap();
        assert!(r.failed.is_empty(), "{:?}", r.failed);
        assert_eq!(fs::read(t.path().join("d/data")).unwrap(), fs::read(src).unwrap());
    }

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
    fn recovery_partial_warning() {
        let t = tempfile::tempdir().unwrap();
        let l = broken_fixture(t.path(), TransferKind::Copy, false);
        assert_eq!(l.possible_partial_bytes, Some(2));
        let p = l.last.clone().unwrap();
        fs::write(&p, b"independent").unwrap();
        ops::resume(l, &prog(), &AtomicBool::new(false)).unwrap();
        assert_eq!(fs::read(p).unwrap(), b"independent");
    }
    #[test]
    fn rc_audit_resume_replaced_partial() {
        let t = tempfile::tempdir().unwrap();
        let l = broken(t.path(), TransferKind::Copy);
        let dst = l.head.items[0].1.join("b");
        assert_eq!(l.possible_partial_bytes, None);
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
        let mut j = Trail::start(Head {
            destination_id: None,
            source_ids: vec![],
            kind,
            dest: dest.clone(),
            items,
            merged: vec![],
            files: 4,
            bytes: 34,
        })
        .unwrap();
        j.begin(0, &dest.join("дело")).unwrap();
        j.writing(&dest.join("дело/a")).unwrap();
        j.writing(&partial).unwrap();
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
            destination_id: None,
            source_ids: vec![],
            kind: TransferKind::Copy,
            dest: t.path().join("d"),
            items: vec![(src, dst.clone(), true)],
            merged: vec![],
            files: 1,
            bytes: 9,
        };
        let mut j = Trail::start(head).unwrap();
        j.begin(0, &tmp).unwrap();
        j.writing(&tmp).unwrap();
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
