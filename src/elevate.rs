//! Повтор операции с правами администратора. Сама Kometa работает с обычными правами, а для одной
//! операции запускает себя ещё раз через запрос Windows. Задание передаётся файлом, его отпечаток —
//! в командной строке: подменить задание, пока открыт запрос, нельзя.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::ops::{self, Policy, TransferKind};

pub const FLAG: &str = "--elevated";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Task {
    Transfer { sources: Vec<PathBuf>, dest: PathBuf, move_it: bool, policy: Policy },
    Delete { paths: Vec<PathBuf>, forever: bool },
    Rename { path: PathBuf, name: String },
    NewFolder(PathBuf),
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Answer {
    /// Пары (было, стало) или (откуда, куда).
    pub done: Vec<(PathBuf, PathBuf)>,
    pub failed: Vec<String>,
    pub replaced: Vec<PathBuf>,
}

fn hash(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

/// Выполняет задание с правами администратора и ждёт конца. Вызывать из фонового потока.
pub fn run(task: &Task) -> Result<Answer, String> {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let file = std::env::temp_dir().join(format!("strizh-admin-{}-{n}.json", std::process::id()));
    let out = file.with_extension("out");
    let b = serde_json::to_vec(task).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&out);
    std::fs::write(&file, &b).map_err(|e| ops::humanize_io(&e))?;
    let r = crate::platform::run_elevated(&[FLAG.into(), file.clone().into(), hash(&b).into()]);
    let answer = std::fs::read(&out).ok().and_then(|b| serde_json::from_slice(&b).ok());
    let _ = std::fs::remove_file(&file);
    let _ = std::fs::remove_file(&out);
    r?;
    answer.ok_or_else(|| "Операция с правами администратора не выполнилась".to_string())
}

/// Режим помощника: `kometa --elevated <файл задания> <отпечаток>`.
pub fn child_main(args: &[std::ffi::OsString]) {
    let (Some(file), Some(sum)) = (args.first().map(Path::new), args.get(1)) else { return };
    let Ok(b) = std::fs::read(file) else { return };
    if hash(&b) != sum.to_string_lossy() {
        return;
    }
    let Ok(task) = serde_json::from_slice(&b) else { return };
    let a = perform(&task);
    if let (Ok(mut f), Ok(b)) = (std::fs::File::create_new(file.with_extension("out")), serde_json::to_vec(&a)) {
        let _ = std::io::Write::write_all(&mut f, &b);
    }
}

fn perform(task: &Task) -> Answer {
    let one = |from: &Path, r: Result<PathBuf, String>| match r {
        Ok(p) => Answer { done: vec![(from.to_path_buf(), p)], ..Default::default() },
        Err(e) => Answer { failed: vec![e], ..Default::default() },
    };
    match task {
        Task::Transfer { sources, dest, move_it, policy } => {
            let kind = if *move_it { TransferKind::Move } else { TransferKind::Copy };
            match ops::transfer_report(sources, dest, kind, *policy, &Default::default(), &AtomicBool::new(false)) {
                Ok(r) => Answer { done: r.done, failed: r.failed, replaced: r.replaced },
                Err(e) => Answer { failed: vec![e], ..Default::default() },
            }
        }
        Task::Delete { paths, forever } => {
            let r = if *forever { ops::delete_permanently(paths) } else { ops::move_to_trash(paths) };
            let gone = paths.iter().filter(|p| std::fs::symlink_metadata(p).is_err());
            Answer {
                done: gone.map(|p| (p.clone(), PathBuf::new())).collect(),
                failed: r.err().into_iter().collect(),
                ..Default::default()
            }
        }
        Task::Rename { path, name } => one(path, ops::rename(path, name)),
        Task::NewFolder(dir) => one(dir, ops::create_folder(dir)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_file_is_checked() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("папка");
        std::fs::create_dir(&dir).unwrap();
        let file = t.path().join("job.json");
        let b = serde_json::to_vec(&Task::NewFolder(dir.clone())).unwrap();
        std::fs::write(&file, &b).unwrap();
        child_main(&[file.clone().into(), "чужой отпечаток".into()]);
        assert!(!file.with_extension("out").exists() && std::fs::read_dir(&dir).unwrap().count() == 0);
        child_main(&[file.clone().into(), hash(&b).into()]);
        let a: Answer = serde_json::from_slice(&std::fs::read(file.with_extension("out")).unwrap()).unwrap();
        assert_eq!(a.done, [(dir.clone(), dir.join("Новая папка"))]);
        assert!(dir.join("Новая папка").is_dir() && a.failed.is_empty());
    }

    #[test]
    fn performs_every_task() {
        let t = tempfile::tempdir().unwrap();
        let p = |n: &str| t.path().join(n);
        std::fs::create_dir(p("d")).unwrap();
        std::fs::write(p("a"), "1").unwrap();
        let a = perform(&Task::Transfer { sources: vec![p("a"), p("нет")], dest: p("d"), move_it: true, policy: Policy::KeepBoth });
        assert_eq!((a.done.len(), a.failed.len()), (1, 1));
        let a = perform(&Task::Rename { path: p("d/a"), name: "б".into() });
        assert_eq!(a.done[0].1, p("d/б"));
        let a = perform(&Task::Delete { paths: vec![p("d/б"), p("нет")], forever: true });
        assert!(a.done.len() == 2 && a.failed.len() == 1 && !p("d/б").exists());
    }
}
