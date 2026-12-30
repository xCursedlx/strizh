use crate::space::Node;
use std::{
    collections::HashMap,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
};

const MIN: u64 = 100 << 20;
pub fn synced(p: &Path) -> bool {
    static ROOTS: std::sync::OnceLock<Vec<PathBuf>> = std::sync::OnceLock::new();
    ROOTS
        .get_or_init(|| {
            ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"]
                .iter()
                .filter_map(std::env::var_os)
                .map(PathBuf::from)
                .filter(|r| r.is_absolute())
                .collect()
        })
        .iter()
        .any(|r| p.starts_with(r))
        || p.iter().any(|x| {
            let n = x.to_string_lossy();
            n.eq_ignore_ascii_case("OneDrive") || n.get(..11).is_some_and(|s| s.eq_ignore_ascii_case("OneDrive - "))
        })
}

#[cfg(windows)]
pub fn disk_bytes(e: &crate::fs_model::Entry) -> Option<u64> {
    if e.cloud || e.attrs & (1024 | 4096 | 0x40000 | 0x400000) != 0 {
        return None;
    }
    if e.attrs & (512 | 2048) == 0 {
        return Some(e.size);
    }
    if synced(&e.path) {
        return None;
    }
    let mut high = 0;
    let low =
        unsafe { windows_sys::Win32::Storage::FileSystem::GetCompressedFileSizeW(crate::platform::long_path(&e.path).as_ptr(), &mut high) };
    (low != u32::MAX).then_some((high as u64) << 32 | low as u64)
}
#[cfg(not(windows))]
pub fn disk_bytes(e: &crate::fs_model::Entry) -> Option<u64> {
    Some(e.size)
}

#[derive(Debug, Clone)]
pub struct Finding {
    pub path: PathBuf,
    pub other: Option<PathBuf>,
    pub kind: &'static str,
    pub bytes: u64,
    pub files: usize,
    pub disk: Option<u64>,
    pub other_disk: Option<u64>,
    pub folder: bool,
    pub partial: bool,
}
impl Finding {
    fn new(path: PathBuf, n: &Node, kind: &'static str) -> Self {
        Self { path, other: None, kind, bytes: n.size, files: n.files, disk: n.disk, other_disk: None, folder: n.is_dir, partial: false }
    }
}
fn artifact(p: &Path, n: &Node) -> Option<&'static str> {
    let parent = p.parent()?;
    let has = |file: &str| parent.join(file).is_file();
    let inside = |name: &str| n.kids.iter().any(|k| k.name == name);
    match n.name.as_str() {
        "target" if has("Cargo.toml") && (inside("debug") || inside("release") || inside("CACHEDIR.TAG")) => Some("Rust · Cargo"),
        "target" if has("pom.xml") => Some("Java · Maven"),
        "build" if has("build.gradle") || has("build.gradle.kts") => Some("Java / Kotlin · Gradle"),
        "build" | "dist" | ".next" | ".nuxt" | "node_modules" if has("package.json") => Some("Node.js · сборка или зависимости"),
        "bin" | "obj"
            if parent
                .read_dir()
                .is_ok_and(|mut rd| rd.any(|x| x.is_ok_and(|x| x.path().extension().is_some_and(|e| e == "csproj" || e == "fsproj")))) =>
        {
            Some(".NET · сборка")
        }
        "__pycache__" if n.kids.iter().any(|k| k.name.ends_with(".pyc")) => Some("Python · байткод"),
        "build" if inside("CMakeFiles") => Some("CMake · сборка"),
        _ => None,
    }
}
pub fn collect(root: &Path, tree: &Node) -> Vec<Finding> {
    if synced(root) {
        return vec![];
    }
    let mut groups: HashMap<(u64, usize, bool), Vec<Finding>> = HashMap::new();
    let mut rows = vec![];
    let mut similar: HashMap<String, Vec<Finding>> = HashMap::new();
    let mut stack = vec![(root.to_owned(), tree)];
    while let Some((dir, node)) = stack.pop() {
        for n in node.kids.iter().filter(|n| !n.rest && n.size > 0 && (n.is_dir || n.size >= MIN)) {
            let p = dir.join(&n.name);
            if synced(&p)
                || matches!(
                    n.name.to_ascii_lowercase().as_str(),
                    "windows" | "$recycle.bin" | "system volume information" | "windowsapps" | "recovery" | ".git"
                )
            {
                continue;
            }
            if n.is_dir
                && let Some(kind) = artifact(&p, n)
            {
                rows.push(Finding::new(p, n, kind));
                continue;
            }
            if n.size >= MIN && (!n.is_dir || n.files >= 2) {
                if n.is_dir && n.files >= 1000 && n.size >= 1 << 30 {
                    similar.entry(n.name.to_lowercase()).or_default().push(Finding::new(p.clone(), n, "Похожие папки"));
                }
                groups.entry((n.size, n.files, n.is_dir)).or_default().push(Finding::new(
                    p.clone(),
                    n,
                    if n.is_dir { "Возможная копия папки" } else { "Возможная копия файла" },
                ));
            }
            if n.is_dir {
                stack.push((p, n));
            }
        }
    }
    let mut groups: Vec<_> = groups.into_iter().filter(|(_, v)| v.len() > 1).collect();
    groups.sort_by_key(|((size, _, folder), _)| std::cmp::Reverse((*size, *folder)));
    let mut covered = vec![];
    for (_, mut group) in groups {
        let inside = |n: &Finding| covered.iter().any(|p: &PathBuf| n.path.starts_with(p));
        if group.iter().all(inside) {
            continue;
        }
        group.sort_by_key(|f| {
            (!inside(f), f.path.iter().any(|s| s.eq_ignore_ascii_case("outputs")), f.path.components().count(), f.path.clone())
        });
        let mut roots = Vec::<PathBuf>::new();
        group.retain(|f| {
            if roots.iter().any(|r| f.path.starts_with(r)) {
                return false;
            }
            roots.push(f.path.clone());
            true
        });
        if group.len() < 2 {
            continue;
        }
        let first = group.remove(0);
        group.retain(|f| !inside(f));
        if group.is_empty() {
            continue;
        }
        covered.extend(roots);
        for mut f in group {
            f.other = Some(first.path.clone());
            f.other_disk = first.disk;
            rows.push(f);
        }
    }
    rows.retain(|f| f.other.is_some() || !covered.iter().any(|p| f.path.starts_with(p)));
    // Approximate pairs can overlap exact matches and never contribute to totals.
    for mut set in similar.into_values() {
        set.sort_by_key(|f| (f.path.iter().any(|s| s.eq_ignore_ascii_case("outputs")), f.path.clone()));
        for (i, f) in set.iter().enumerate() {
            if let Some(other) = set[..i]
                .iter()
                .filter(|o| {
                    !o.path.starts_with(&f.path)
                        && !f.path.starts_with(&o.path)
                        && (o.files != f.files || o.bytes != f.bytes)
                        && o.files.abs_diff(f.files) <= f.files / 10
                        && o.bytes.abs_diff(f.bytes) <= f.bytes / 10
                })
                .min_by_key(|o| o.bytes.abs_diff(f.bytes))
            {
                let mut row = f.clone();
                row.partial = true;
                row.other = Some(other.path.clone());
                row.other_disk = other.disk;
                rows.push(row);
            }
        }
    }
    rows.sort_by_key(|r| std::cmp::Reverse(r.disk.unwrap_or(r.bytes)));
    rows
}

#[derive(Default)]
pub struct Job {
    pub stop: AtomicBool,
    pub done: AtomicU64,
    pub read: AtomicU64,
    pub matched: AtomicU64,
    // Snapshot for nested comparisons, never used to authorise deletion.
    nested: HashMap<PathBuf, AtomicU64>,
    pub different: AtomicU64,
    pub result: Mutex<Option<Result<(u64, u64), String>>>,
}
pub struct Running(pub Arc<Job>);
impl Drop for Running {
    fn drop(&mut self) {
        self.0.stop.store(true, Relaxed);
    }
}
impl Job {
    fn for_scope(f: &Finding, rows: &[Finding]) -> Self {
        let mut job = Self::default();
        if let Some(other) = &f.other {
            for child in rows.iter().filter(|c| c.partial && c.folder) {
                if let Ok(rel) = child.path.strip_prefix(&f.path)
                    && !rel.as_os_str().is_empty()
                    && child.other.as_ref() == Some(&other.join(rel))
                {
                    job.nested.entry(child.path.clone()).or_default();
                }
            }
        }
        job
    }

    pub fn snapshot(&self, child: &Finding) -> Option<u64> {
        let bytes = self.nested.get(&child.path)?;
        self.result.lock().unwrap().as_ref()?.as_ref().ok()?;
        Some(bytes.load(Relaxed))
    }

    pub fn start(f: Finding, rows: &[Finding]) -> Running {
        let job = Arc::new(Self::for_scope(&f, rows));
        let worker = job.clone();
        std::thread::spawn(move || {
            let result = verify(&f, &worker).map_err(|e| e.to_string());
            *worker.result.lock().unwrap() = Some(result);
        });
        Running(job)
    }
}
fn invalid() -> io::Error {
    io::Error::other("Данные различаются, изменились или содержат ссылки")
}
fn check(m: &fs::Metadata) -> io::Result<()> {
    if m.is_symlink() {
        return Err(invalid());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & (1024 | 4096 | 0x40000 | 0x400000) != 0 {
            return Err(invalid());
        }
    }
    Ok(())
}
#[cfg(windows)]
fn unique_bytes(file: &fs::File) -> io::Result<u64> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::*;
    let mut info: FILE_STANDARD_INFO = unsafe { std::mem::zeroed() };
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileStandardInfo,
            (&mut info as *mut FILE_STANDARD_INFO).cast(),
            std::mem::size_of_val(&info) as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(if info.NumberOfLinks == 1 { info.AllocationSize.max(0) as u64 } else { 0 })
}
#[cfg(unix)]
fn unique_bytes(file: &fs::File) -> io::Result<u64> {
    use std::os::unix::fs::MetadataExt;
    let m = file.metadata()?;
    Ok(if m.nlink() == 1 { m.blocks() * 512 } else { 0 })
}

fn list(path: &Path) -> io::Result<HashMap<std::ffi::OsString, (bool, u64)>> {
    check(&path.symlink_metadata()?)?;
    let mut entries = HashMap::new();
    for entry in path.read_dir()? {
        let e = entry?;
        let m = e.metadata()?;
        check(&m)?;
        entries.insert(e.file_name(), (m.is_dir(), if m.is_dir() { 0 } else { m.len() }));
    }
    Ok(entries)
}
fn cancelled() -> io::Error {
    io::Error::other("Остановлено")
}
pub fn verify(f: &Finding, job: &Job) -> io::Result<(u64, u64)> {
    for p in std::iter::once(&f.path).chain(f.other.iter()) {
        if synced(p) {
            return Err(invalid());
        }
        for a in p.ancestors() {
            check(&a.symlink_metadata()?)?;
        }
    }
    let mut queue = vec![];
    if f.folder {
        let mut dirs = vec![(f.path.clone(), f.other.clone())];
        while let Some((a, b)) = dirs.pop() {
            if job.stop.load(Relaxed) {
                return Err(cancelled());
            }
            if synced(&a) || b.as_ref().is_some_and(|p| synced(p)) {
                return Err(invalid());
            }
            let mut entries = list(&a)?;
            if let Some(ref other) = b {
                let more = list(other)?;
                if f.partial {
                    let total = entries.len() + more.len();
                    entries.retain(|k, v| more.get(k) == Some(v));
                    job.different.fetch_add((total - 2 * entries.len()) as u64, Relaxed);
                } else if entries != more {
                    return Err(invalid());
                }
            }
            for (name, (folder, size)) in entries {
                let p = a.join(&name);
                let other = b.as_ref().map(|path| path.join(&name));
                if folder {
                    dirs.push((p, other));
                } else {
                    queue.push((p, other, size));
                }
            }
        }
    } else {
        queue.push((f.path.clone(), f.other.clone(), f.bytes));
    }
    if queue.is_empty() || (!f.partial && (queue.len() != f.files || queue.iter().map(|r| r.2).sum::<u64>() != f.bytes)) {
        return Err(invalid());
    }
    queue.sort_unstable_by_key(|p| p.2);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let failed = Mutex::new(None);
    let left = AtomicU64::new(0);
    let right = AtomicU64::new(0);
    std::thread::scope(|scope| {
        for _ in 0..queue.len().min(6) {
            scope.spawn(|| {
                let mut x = vec![0; 512 * 1024];
                let mut y = x.clone();
                let result = (|| -> io::Result<()> {
                    loop {
                        if job.stop.load(Relaxed) {
                            return Err(cancelled());
                        }
                        let i = next.fetch_add(1, Relaxed);
                        if i >= queue.len() {
                            return Ok(());
                        }
                        let (a, b, len) = &queue[queue.len() - 1 - i];
                        let open = |p: &Path| -> io::Result<_> {
                            let file = fs::File::open(p)?;
                            let m = file.metadata()?;
                            check(&m)?;
                            if !m.is_file() || m.len() != *len {
                                return Err(invalid());
                            }
                            Ok((file, m.modified()?))
                        };
                        let (mut one, t) = open(a)?;
                        let bytes = unique_bytes(&one)?;
                        if let Some(b) = b {
                            let (mut two, u) = open(b)?;
                            let mut remaining = *len;
                            while remaining > 0 {
                                if job.stop.load(Relaxed) {
                                    return Err(cancelled());
                                }
                                let n = remaining.min(x.len() as u64) as usize;
                                one.read_exact(&mut x[..n])?;
                                two.read_exact(&mut y[..n])?;
                                if x[..n] != y[..n] {
                                    if f.partial {
                                        break;
                                    }
                                    return Err(invalid());
                                }
                                remaining -= n as u64;
                                job.read.fetch_add(n as u64, Relaxed);
                            }
                            if remaining > 0 {
                                job.different.fetch_add(1, Relaxed);
                                job.done.fetch_add(1, Relaxed);
                                continue;
                            }
                            job.matched.fetch_add(*len, Relaxed);
                            if one.metadata()?.modified()? != t || two.metadata()?.modified()? != u {
                                return Err(invalid());
                            }
                            right.fetch_add(unique_bytes(&two)?, Relaxed);
                            if !job.nested.is_empty() {
                                for parent in a.ancestors().skip(1).take_while(|p| *p != f.path) {
                                    if let Some(total) = job.nested.get(parent) {
                                        total.fetch_add(*len, Relaxed);
                                    }
                                }
                            }
                        }
                        left.fetch_add(bytes, Relaxed);
                        job.done.fetch_add(1, Relaxed);
                    }
                })();
                if let Err(e) = result {
                    failed.lock().unwrap().get_or_insert(e);
                    job.stop.store(true, Relaxed);
                }
            });
        }
    });
    if let Some(e) = failed.into_inner().unwrap() {
        return Err(e);
    }
    Ok((left.load(Relaxed), right.load(Relaxed)))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn dir(name: &str) -> Node {
        Node { name: name.into(), files: 2, size: MIN, is_dir: true, ..Default::default() }
    }
    #[test]
    fn nested_snapshot_counts_only_matching_pairs() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("a");
        let b = t.path().join("b");
        for p in [&a, &b] {
            fs::create_dir_all(p.join("inner/sub")).unwrap();
            fs::write(p.join("inner/sub/same"), b"abcd").unwrap();
            fs::write(p.join("inner/diff"), if p == &a { b"x" } else { b"y" }).unwrap();
            fs::write(p.join("outside"), b"000").unwrap();
        }
        let pair = |rel: &str| {
            let mut f = Finding::new(a.join(rel), &dir(rel), "test");
            f.other = Some(b.join(rel));
            f.partial = true;
            f
        };
        let parent = pair("");
        let rows = [pair("inner"), pair("inner/sub")];
        let job = Job::for_scope(&parent, &rows);
        let result = verify(&parent, &job).unwrap();
        assert_eq!(job.snapshot(&rows[0]), None);
        *job.result.lock().unwrap() = Some(Ok(result));
        for row in &rows {
            assert_eq!(job.snapshot(row), Some(4));
        }
        assert_eq!(job.matched.load(Relaxed), 7);
        *job.result.lock().unwrap() = Some(Err("cancelled".into()));
        assert_eq!(job.snapshot(&rows[1]), None);
    }
    #[test]
    fn collapse_nested_and_exclude_cloud() {
        let mut a = dir("A");
        a.kids.push(dir("inner"));
        let mut b = dir("B");
        b.kids.push(dir("inner"));
        let tree = Node { kids: vec![a, b, dir("OneDrive - Demo")], ..Default::default() };
        let rows = collect(Path::new("disk"), &tree);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].path.ends_with("B"));
        assert!(rows[0].other.as_ref().unwrap().ends_with("A"));
    }
    #[test]
    fn near_cache_and_external_copy() {
        let mut a = dir("app");
        let mut b = dir("other");
        for (root, delta) in [(&mut a, 0), (&mut b, 1)] {
            root.size = 4 << 30;
            root.files = 4000 + delta;
            let mut cache = dir("cache");
            cache.size = 3 << 30;
            cache.files = 3000 + delta;
            let mut layer = dir("layer");
            layer.size = 2 * MIN;
            layer.kids.push(Node { name: "pack".into(), size: MIN, files: 1, ..Default::default() });
            root.kids = vec![cache, layer];
        }
        let third = Node { name: "external".into(), size: MIN, files: 1, ..Default::default() };
        let rows = collect(Path::new("disk"), &Node { kids: vec![a, b, third], ..Default::default() });
        assert!(rows.iter().any(|f| f.partial && f.path.ends_with("cache")));
        assert!(rows.iter().any(|f| f.path.ends_with("external")));
        assert_eq!(rows.len(), 3);
    }
    #[test]
    fn build_markers_and_cloud() {
        let mut n = dir("target");
        n.kids.push(dir("debug"));
        assert!(artifact(Path::new("target"), &n).is_some());
        assert!(artifact(Path::new("missing/target"), &n).is_none());
        assert!(synced(Path::new("Users/test/OneDrive/data")));
        assert!(!synced(Path::new("Users/test/OneDriveBackup/data")));
    }
    #[test]
    fn compare_real_files() {
        let fixture = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let base = fixture.path();
        let a = base.join("first");
        let b = base.join("second");
        for p in [&a, &b] {
            fs::create_dir(p).unwrap();
            fs::write(p.join("same"), b"abc").unwrap();
        }
        let mut f = Finding::new(a.clone(), &Node { is_dir: true, files: 1, size: 3, ..Default::default() }, "test");
        f.other = Some(b.clone());
        assert!(verify(&f, &Job::default()).is_ok());
        let j = Job::default();
        j.stop.store(true, Relaxed);
        assert!(verify(&f, &j).is_err());
        let c = base.join("third");
        fs::create_dir(&c).unwrap();
        fs::write(c.join("same"), b"abd").unwrap();
        f.other = Some(c);
        assert!(verify(&f, &Job::default()).is_err());
        f.partial = true;
        let partial = Job::default();
        assert_eq!(verify(&f, &partial).unwrap(), (0, 0));
        assert_eq!(partial.different.load(Relaxed), 1);
        f.partial = false;
        let d = base.join("fourth");
        fs::create_dir(&d).unwrap();
        fs::hard_link(a.join("same"), d.join("same")).unwrap();
        f.other = Some(d);
        assert_eq!(verify(&f, &Job::default()).unwrap(), (0, 0));
    }
}
