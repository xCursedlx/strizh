//! Что занимает место: размеры всех папок внутри выбранной и раскладка карты.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};

use eframe::egui::{Rect, pos2, vec2};

/// Папка или файл на карте.
#[derive(Debug, Clone, Default)]
pub struct Node {
    pub name: String,
    pub size: u64,
    pub disk: Option<u64>,
    pub files: usize,
    pub is_dir: bool,
    /// Крупные — по отдельности, остальное собрано в «мелкие файлы».
    pub rest: bool,
    pub kids: Vec<Node>,
}

#[derive(Default)]
pub struct Progress {
    pub previous: Mutex<Option<crate::cleanup::history::Snapshot>>,
    pub center: Mutex<Option<crate::cleanup::center::Center>>,
    pub skipped: AtomicUsize,
    pub candidates: crate::cleanup::Candidates,
    pub bytes: AtomicU64,
    pub files: AtomicUsize,
}

/// Столько файлов папки показываем поимённо.
const NAMED: usize = 60;

struct Raw {
    name: String,
    parent: usize,
    files: Vec<(String, u64, Option<u64>)>,
}

/// Обходит папку в несколько потоков. None — отменено.
pub fn scan(root: &Path, pr: &Progress, cancel: &AtomicBool) -> Option<Node> {
    struct Queue {
        todo: Vec<(usize, PathBuf)>,
        busy: usize,
    }
    let dirs = Mutex::new(vec![Raw { name: root.display().to_string(), parent: usize::MAX, files: Vec::new() }]);
    let queue = Mutex::new(Queue { todo: vec![(0, root.to_path_buf())], busy: 0 });
    let cv = Condvar::new();
    let n = std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(2, 8);
    std::thread::scope(|s| {
        for _ in 0..n {
            s.spawn(|| {
                loop {
                    let (id, path) = {
                        let mut q = queue.lock().unwrap();
                        loop {
                            if cancel.load(Ordering::Relaxed) || (q.todo.is_empty() && q.busy == 0) {
                                cv.notify_all();
                                return;
                            }
                            if let Some(x) = q.todo.pop() {
                                q.busy += 1;
                                break x;
                            }
                            q = cv.wait(q).unwrap();
                        }
                    };
                    let mut files = Vec::new();
                    let mut sub = Vec::new();
                    for e in crate::fs_model::read_dir_entries(&path).unwrap_or_else(|_| {
                        pr.skipped.fetch_add(1, Ordering::Relaxed);
                        Vec::new()
                    }) {
                        // По ссылкам не ходим: то же место посчиталось бы дважды.
                        if e.is_link {
                            continue;
                        }
                        if e.is_dir {
                            sub.push((e.name, e.path));
                        } else {
                            pr.candidates.record(&e);
                            pr.bytes.fetch_add(e.size, Ordering::Relaxed);
                            let disk = crate::cleanup::insights::disk_bytes(&e);
                            files.push((e.name, e.size, disk));
                        }
                    }
                    pr.files.fetch_add(files.len(), Ordering::Relaxed);
                    let mut next = Vec::with_capacity(sub.len());
                    {
                        let mut d = dirs.lock().unwrap();
                        d[id].files = files;
                        for (name, p) in sub {
                            next.push((d.len(), p));
                            d.push(Raw { name, parent: id, files: Vec::new() });
                        }
                    }
                    let mut q = queue.lock().unwrap();
                    q.todo.extend(next);
                    q.busy -= 1;
                    cv.notify_all();
                }
            });
        }
    });
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    // Родитель всегда раньше ребёнка, поэтому собираем с конца.
    let raw = dirs.into_inner().unwrap();
    let mut kids: Vec<Vec<Node>> = (0..raw.len()).map(|_| Vec::new()).collect();
    for (i, r) in raw.into_iter().enumerate().rev() {
        let mut node = Node { name: r.name, is_dir: true, kids: std::mem::take(&mut kids[i]), ..Default::default() };
        let mut files = r.files;
        files.sort_by_key(|f| std::cmp::Reverse(f.1));
        let tail = files.split_off(files.len().min(NAMED));
        node.kids.extend(files.into_iter().map(|(name, size, disk)| Node { name, size, disk, files: 1, ..Default::default() }));
        if !tail.is_empty() {
            let size = tail.iter().map(|f| f.1).sum();
            node.kids.push(Node {
                name: "Мелкие файлы".into(),
                size,
                disk: tail.iter().map(|f| f.2).sum(),
                files: tail.len(),
                rest: true,
                ..Default::default()
            });
        }
        node.disk = node.kids.iter().map(|k| k.disk).sum();
        node.size = node.kids.iter().map(|k| k.size).sum();
        node.files = node.kids.iter().map(|k| k.files).sum();
        node.kids.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.name.cmp(&b.name)));
        if r.parent == usize::MAX {
            return Some(node);
        }
        kids[r.parent].push(node);
    }
    None
}

impl Node {
    /// Папка по цепочке имён.
    pub fn at(&self, trail: &[String]) -> Option<&Node> {
        trail.iter().try_fold(self, |n, name| n.kids.iter().find(|k| k.is_dir && k.name == *name))
    }

    /// Убирает удалённый элемент и уменьшает все папки над ним.
    pub fn remove(&mut self, trail: &[String], name: &str) -> Option<(u64, usize)> {
        let gone = match trail {
            [] => {
                let i = self.kids.iter().position(|k| k.name == name && !k.rest)?;
                let k = self.kids.remove(i);
                (k.size, k.files)
            }
            [first, rest @ ..] => self.kids.iter_mut().find(|k| k.is_dir && k.name == *first)?.remove(rest, name)?,
        };
        self.disk = self.kids.iter().map(|k| k.disk).sum();
        self.size -= gone.0;
        self.files -= gone.1;
        Some(gone)
    }
}

/// Делит `area` на прямоугольники, площадь которых соответствует размерам (по убыванию).
/// Стараемся, чтобы они были ближе к квадратам: узкие полосы трудно сравнивать.
pub fn squarify(sizes: &[u64], area: Rect) -> Vec<Rect> {
    let mut out = Vec::with_capacity(sizes.len());
    let mut left: f64 = sizes.iter().map(|s| *s as f64).sum();
    let mut r = area;
    let mut i = 0;
    while i < sizes.len() {
        if left <= 0.0 || r.width() < 0.5 || r.height() < 0.5 {
            out.push(Rect::from_min_size(r.min, vec2(0.0, 0.0)));
            i += 1;
            continue;
        }
        let scale = r.width() as f64 * r.height() as f64 / left;
        let side = r.width().min(r.height()) as f64;
        let worst = |sum: f64, min: f64, max: f64| {
            let thick = sum / side;
            (max / (thick * thick)).max(thick * thick / min.max(1e-9))
        };
        let (mut sum, mut j, mut best) = (0.0, i, f64::INFINITY);
        let max = sizes[i] as f64 * scale;
        while j < sizes.len() {
            let a = sizes[j] as f64 * scale;
            let w = worst(sum + a, a, max);
            if j > i && w > best {
                break;
            }
            best = w;
            sum += a;
            j += 1;
        }
        let thick = (sum / side) as f32;
        let wide = r.width() >= r.height();
        let mut at = if wide { r.top() } else { r.left() };
        for s in &sizes[i..j] {
            let len = if sum > 0.0 { (*s as f64 * scale / sum * side) as f32 } else { 0.0 };
            out.push(if wide {
                Rect::from_min_size(pos2(r.left(), at), vec2(thick, len))
            } else {
                Rect::from_min_size(pos2(at, r.top()), vec2(len, thick))
            });
            at += len;
        }
        if wide {
            r.min.x += thick
        } else {
            r.min.y += thick
        }
        left -= sizes[i..j].iter().map(|s| *s as f64).sum::<f64>();
        i = j;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_add_up() {
        let t = tempfile::tempdir().unwrap();
        let w = |n: &str, k: usize| {
            let p = t.path().join(n);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, vec![0u8; k]).unwrap();
        };
        w("a/b/большой", 5000);
        w("a/x", 100);
        w("c/y", 700);
        for i in 0..70 {
            w(&format!("много/{i}"), 10);
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(t.path(), t.path().join("круг")).unwrap();
        let pr = Progress::default();
        let mut n = scan(t.path(), &pr, &AtomicBool::new(false)).unwrap();
        assert_eq!((n.size, n.files), (6500, 73));
        assert_eq!(n.kids.iter().map(|k| (k.name.as_str(), k.size)).collect::<Vec<_>>(), [("a", 5100), ("c", 700), ("много", 700)]);
        let many = n.at(&["много".into()]).unwrap();
        assert_eq!(many.kids.len(), 61);
        assert!(many.kids.iter().any(|k| k.rest && k.files == 10 && k.size == 100));
        assert_eq!(pr.bytes.load(Ordering::Relaxed), 6500);
        assert_eq!(n.remove(&["a".into(), "b".into()], "большой"), Some((5000, 1)));
        assert_eq!((n.size, n.at(&["a".into()]).unwrap().size), (1500, 100));
        assert!(n.remove(&[], "нет").is_none());
        assert!(scan(t.path(), &pr, &AtomicBool::new(true)).is_none());
    }

    #[test]
    fn map_fills_area_without_overlap() {
        let area = Rect::from_min_size(pos2(10.0, 20.0), vec2(600.0, 400.0));
        for sizes in [vec![100, 60, 40, 30, 20, 10, 5, 5, 1], vec![1], vec![u64::MAX / 4, 1, 1, 0], vec![5; 200], vec![0, 0]] {
            let v = squarify(&sizes, area);
            assert_eq!(v.len(), sizes.len());
            let total: u64 = sizes.iter().sum();
            for (r, s) in v.iter().zip(&sizes) {
                assert!(r.is_finite() && area.expand(0.5).contains_rect(*r), "{r:?}");
                if total > 0 {
                    let want = *s as f64 / total as f64 * 240_000.0;
                    assert!((r.area() as f64 - want).abs() < 30.0, "{sizes:?} {r:?} {want}");
                }
            }
            for (i, a) in v.iter().enumerate() {
                for b in &v[i + 1..] {
                    let x = a.intersect(*b);
                    assert!(x.width() < 0.5 || x.height() < 0.5, "{a:?} {b:?}");
                }
            }
        }
    }
}
