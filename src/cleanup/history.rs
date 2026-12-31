//! Local summaries. Never used as a source of executable paths.
use super::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{self, Write};

#[derive(Default, Serialize, Deserialize, Clone)]
pub struct Snapshot {
    pub root: PathBuf,
    pub when: String,
    pub bytes: u64,
    pub files: usize,
    pub skipped: usize,
    pub entries: Vec<(PathBuf, u64, usize)>,
}
pub fn base() -> Option<PathBuf> {
    #[cfg(test)]
    {
        return std::env::var_os("STRIZH_RULES_TEST").map(PathBuf::from);
    }
    #[cfg(not(test))]
    dirs::data_local_dir().map(|p| p.join("Strizh").join("space-v1"))
}
fn location(root: &Path) -> Option<PathBuf> {
    let digest = Sha256::digest(root.as_os_str().as_encoded_bytes());
    Some(base()?.join(format!("{}.json", digest.iter().map(|b| format!("{b:02x}")).collect::<String>())))
}
pub fn save(path: &Path, data: &impl Serialize) -> io::Result<()> {
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    std::fs::create_dir_all(parent)?;
    let mut key = [0; 12];
    getrandom::fill(&mut key).map_err(|_| io::ErrorKind::Other)?;
    let tmp = path.with_extension(format!("{key:x?}.tmp"));
    let mut file = std::fs::File::create_new(&tmp)?;
    let res = (|| {
        file.write_all(&serde_json::to_vec(data)?)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    res
}
fn read<T: serde::de::DeserializeOwned>(p: &Path) -> Option<T> {
    let meta = p.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > 16 << 20 {
        return None;
    }
    serde_json::from_slice(&std::fs::read(p).ok()?).ok()
}
pub fn load(root: &Path) -> Vec<Snapshot> {
    let Some(p) = location(root) else { return vec![] };
    let mut reports: Vec<Snapshot> = read(&p).unwrap_or_default();
    reports.retain(|r| r.root == root && r.entries.len() <= 4096);
    reports.truncate(4);
    reports
}
pub fn record(root: &Path, tree: &Node, skipped: usize) -> (Vec<Snapshot>, String) {
    let mut rows = std::collections::BinaryHeap::new();
    let mut stack = vec![(PathBuf::new(), tree)];
    while let Some((dir, n)) = stack.pop() {
        for c in n.kids.iter().filter(|c| !c.rest && c.is_dir && c.size > 0) {
            let path = dir.join(&c.name);
            if dir.as_os_str().is_empty() || c.size >= 1 << 20 {
                rows.push(std::cmp::Reverse((c.size, path.clone(), c.files)));
                if rows.len() > 4096 {
                    rows.pop();
                }
            }
            stack.push((path, c));
        }
    }
    let entries = rows.into_sorted_vec().into_iter().map(|std::cmp::Reverse((s, p, n))| (p, s, n)).collect();
    let mut all = load(root);
    all.insert(
        0,
        Snapshot {
            root: root.into(),
            when: chrono::Local::now().format("%d.%m.%Y %H:%M").to_string(),
            bytes: tree.size,
            files: tree.files,
            skipped,
            entries,
        },
    );
    all.truncate(4);
    let mut error = String::new();
    if let Some(p) = location(root)
        && save(&p, &all).is_err()
    {
        error = "Не удалось сохранить снимок".into();
    }
    (all, error)
}
pub fn forget(root: &Path) -> io::Result<()> {
    if let Some(p) = location(root)
        && p.exists()
    {
        std::fs::remove_file(p)?;
    }
    Ok(())
}
pub fn revision() -> io::Result<Option<crate::safety::Stamp>> {
    let Some(p) = base().map(|b| b.join("protected.json")) else { return Ok(None) };
    if !p.try_exists()? {
        return Ok(None);
    }
    crate::safety::stamp(&p).map(Some).ok_or(io::ErrorKind::PermissionDenied.into())
}
pub fn protected() -> Result<Vec<PathBuf>, String> {
    let Some(p) = base().map(|b| b.join("protected.json")) else { return Ok(vec![]) };
    if matches!(p.try_exists(), Ok(false)) {
        return Ok(vec![]);
    }
    read(&p).ok_or("Не удалось прочитать исключения. Проверьте protected.json в папке данных Стрижа.".into())
}
pub fn blocked(path: &Path, rules: &[PathBuf]) -> bool {
    rules
        .iter()
        .any(|r| path.starts_with(r) || path.ancestors().any(|a| a.to_string_lossy().to_lowercase() == r.to_string_lossy().to_lowercase()))
}
pub fn guard<'a>(paths: impl Iterator<Item = &'a Path>) -> Result<(), String> {
    let rules = protected()?;
    for p in paths {
        if blocked(p, &rules) {
            return Err("Путь находится в исключениях центра очистки".into());
        }
    }
    Ok(())
}
pub fn update_rule(path: &Path, on: bool) -> io::Result<Vec<PathBuf>> {
    let _lock = if let Some(b) = base() {
        std::fs::create_dir_all(&b)?;
        let f = std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(b.join("rules.lock"))?;
        f.try_lock().map_err(|_| io::ErrorKind::WouldBlock)?;
        Some(f)
    } else {
        None
    };
    let mut list = protected().map_err(io::Error::other)?;
    list.retain(|p| p != path);
    if on {
        list.push(path.to_owned());
    }
    set_rules(&list)?;
    Ok(list)
}
fn set_rules(rules: &[PathBuf]) -> io::Result<()> {
    if let Some(p) = base() {
        save(&p.join("protected.json"), &rules)?;
    }
    Ok(())
}
pub fn changes(new: &Snapshot, old: &Snapshot) -> Vec<(PathBuf, i128)> {
    let before: std::collections::HashMap<_, _> = old.entries.iter().map(|(p, s, _)| (p, *s)).collect();
    let mut rows: Vec<_> = new
        .entries
        .iter()
        .filter_map(|(p, s, _)| {
            let diff = *s as i128 - *before.get(p)? as i128;
            (diff != 0).then(|| (p.clone(), diff))
        })
        .collect();
    rows.sort_by_key(|(_, diff)| std::cmp::Reverse(diff.abs()));
    rows
}
