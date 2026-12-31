use super::*;
use crate::safety::{Stamp, stamp};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};

#[derive(Clone, Debug)]
pub struct Batch {
    root: PathBuf,
    keep: Option<PathBuf>,
    entries: Vec<(PathBuf, Stamp, Option<Stamp>)>,
    skipped: usize,
}
fn safe(p: &Path) -> bool {
    eligible_dir(p)
        && !p.ancestors().any(|a| {
            library(a)
                || a.file_name().is_some_and(|x| {
                    matches!(
                        x.to_string_lossy().to_ascii_lowercase().as_str(),
                        ".git" | ".ssh" | ".aws" | ".gnupg" | ".codex" | "node_modules"
                    )
                })
        })
        && !crate::platform::system_dirs().iter().any(|d| p.starts_with(d))
}
fn project(root: &Path) -> bool {
    let Some(p) = root.parent() else { return false };
    if root.ends_with("target") {
        return snapshot(&p.join("Cargo.toml")).is_some() && snapshot(&root.join("CACHEDIR.TAG")).is_some();
    }
    (root.ends_with("obj") || root.ends_with("bin"))
        && p.read_dir().is_ok_and(|mut it| {
            it.any(|e| {
                e.is_ok_and(|f| {
                    matches!(f.path().extension().and_then(|v| v.to_str()), Some("csproj" | "fsproj")) && snapshot(&f.path()).is_some()
                })
            })
        })
}
fn generated(root: &Path, p: &Path) -> bool {
    let ext = p.extension().and_then(|s| s.to_str()).unwrap_or_default();
    if root.ends_with("target") {
        p.strip_prefix(root).is_ok_and(|rel| {
            rel.iter().any(|x| x == "debug" || x == "release") && rel.iter().any(|x| x == "deps" || x == "incremental" || x == "build")
        }) && matches!(ext, "rlib" | "rmeta" | "pdb" | "obj" | "o" | "d" | "lib" | "a" | "bin" | "exp")
    } else {
        matches!(ext, "pdb" | "cache" | "obj" | "resources") || root.ends_with("obj") && matches!(ext, "dll" | "baml")
    }
}
pub(super) fn available(root: &Path, keep: Option<&Path>) -> bool {
    safe(root) && keep.map_or_else(|| project(root), safe)
}
impl Batch {
    fn scope(&self) -> bool {
        safe(&self.root)
            && match &self.keep {
                None => project(&self.root),
                Some(k) => safe(k) && !k.starts_with(&self.root) && !self.root.starts_with(k),
            }
    }
    fn gather(root: PathBuf, keep: Option<PathBuf>, stop: &AtomicBool) -> Result<Self, String> {
        let mut batch = Self { root: root.clone(), keep, entries: vec![], skipped: 0 };
        if !batch.scope() {
            return Err("Папка защищена или не найдены признаки поддерживаемого проекта".into());
        }
        let rules = history::protected()?;
        let mut stack = vec![root.clone()];
        while let Some(dir) = stack.pop() {
            if !safe(&dir) || history::blocked(&dir, &rules) {
                batch.skipped += 1;
                continue;
            }
            let Ok(it) = dir.read_dir() else {
                batch.skipped += 1;
                continue;
            };
            for item in it {
                if stop.load(Ordering::Relaxed) {
                    return Err("Отменено".into());
                }
                let Ok(e) = item else {
                    batch.skipped += 1;
                    continue;
                };
                let p = e.path();
                if history::blocked(&p, &rules) {
                    batch.skipped += 1;
                    continue;
                }
                if e.file_type().is_ok_and(|t| t.is_dir()) {
                    stack.push(p);
                    continue;
                }
                if batch.keep.is_none() && !generated(&root, &p) {
                    batch.skipped += 1;
                    continue;
                }
                let Some((size, _)) = snapshot(&p) else {
                    batch.skipped += 1;
                    continue;
                };
                if size == 0 {
                    batch.skipped += 1;
                    continue;
                }
                let Some(s) = stamp(&p) else {
                    batch.skipped += 1;
                    continue;
                };
                let other = if let Some(k) = &batch.keep {
                    let q = k.join(p.strip_prefix(&root).map_err(|_| "Путь вне папки")?);
                    if !safe(q.parent().unwrap()) || history::blocked(&q, &rules) || snapshot(&q).is_none() {
                        batch.skipped += 1;
                        continue;
                    }
                    let Some(t) = stamp(&q) else {
                        batch.skipped += 1;
                        continue;
                    };
                    if !crate::safety::equal(&p, &q, stop) {
                        batch.skipped += 1;
                        continue;
                    }
                    Some(t)
                } else {
                    None
                };
                batch.entries.push((p, s, other));
                if batch.entries.len() > 50000 {
                    return Err("Более 50 000 файлов. Выберите меньшую папку.".into());
                }
            }
        }
        batch.entries.sort_by_key(|e| std::cmp::Reverse(e.1.size));
        Ok(batch)
    }
    pub(super) fn validate(&self) -> Result<Vec<PathBuf>, String> {
        if !self.scope() || self.entries.is_empty() {
            return Err("Папка изменилась или выбор пуст".into());
        }
        let mut out = vec![];
        let rules = history::protected()?;
        for (p, s, t) in &self.entries {
            if !p.starts_with(&self.root) || !safe(p.parent().ok_or("Неверный путь")?) || !fresh(p, s) || history::blocked(p, &rules)
            {
                return Err("Файл изменился или защищён".into());
            }
            match (&self.keep, t) {
                (None, None) if generated(&self.root, p) => {}
                (Some(k), Some(t)) => {
                    let q = k.join(p.strip_prefix(&self.root).map_err(|_| "Путь вне папки")?);
                    if !safe(q.parent().ok_or("Неверный путь")?)
                        || !fresh(&q, t)
                        || history::blocked(&q, &rules)
                        || !crate::safety::equal(p, &q, &Default::default())
                    {
                        return Err("Не подтверждена сохранённая копия".into());
                    }
                }
                _ => return Err("Недопустимый выбор".into()),
            }
            out.push(p.clone());
        }
        if !self.scope()
            || history::protected()? != rules
            || self.entries.iter().any(|(p, s, t)| {
                stamp(p).as_ref() != Some(s)
                    || self
                        .keep
                        .as_ref()
                        .is_some_and(|k| p.strip_prefix(&self.root).map_or(true, |rel| stamp(&k.join(rel)).as_ref() != t.as_ref()))
            })
        {
            return Err("Данные изменились во время проверки".into());
        }
        Ok(out)
    }
}
#[derive(Default)]
pub(super) struct Stage {
    task: Option<(Arc<AtomicBool>, mpsc::Receiver<Result<Batch, String>>)>,
    batch: Option<Batch>,
    checked: Vec<bool>,
    confirm: bool,
    error: String,
}
impl Drop for Stage {
    fn drop(&mut self) {
        if let Some((stop, _)) = &self.task {
            stop.store(true, Ordering::Relaxed);
        }
    }
}
impl Stage {
    pub fn start(&mut self, root: PathBuf, keep: Option<PathBuf>) {
        *self = Self::default();
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = stop.clone();
        let (tx, rx) = mpsc::channel();
        self.task = Some((stop, rx));
        std::thread::spawn(move || {
            let _ = tx.send(Batch::gather(root, keep, &cancel));
        });
    }
    pub fn pause(&mut self) {
        self.confirm = false;
    }
    pub fn open(&self) -> bool {
        self.task.is_some() || self.batch.is_some() || !self.error.is_empty()
    }
    pub fn show(&mut self, ui: &mut Ui, actions: &mut Vec<crate::app::Action>) {
        use crate::app::Action;
        if ui.button("← Отменить и вернуться").clicked() {
            *self = Self::default();
            return;
        }
        if let Some((_, rx)) = &self.task {
            match rx.try_recv() {
                Ok(Ok(batch)) => {
                    self.checked = vec![false; batch.entries.len()];
                    self.batch = Some(batch);
                }
                Ok(Err(e)) => self.error = e,
                Err(mpsc::TryRecvError::Disconnected) => self.error = "Проверка прервана".into(),
                Err(_) => {
                    ui.spinner();
                    ui.label("Проверяю состав и доступность файлов…");
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(150));
                    return;
                }
            }
            self.task = None;
        }
        if !self.error.is_empty() {
            ui.label(&self.error);
            return;
        }
        let Some(b) = &self.batch else { return };
        ui.heading(if b.keep.is_some() {
            "Совпадающие файлы"
        } else {
            "Промежуточные файлы сборки"
        });
        ui.label(format!("Источник для Корзины — {}", b.root.display()));
        if let Some(k) = &b.keep {
            ui.label(format!("Остаётся — {}. Приложения могут требовать обе копии.", k.display()));
        } else {
            ui.label("Закройте сборку и проверьте список. Может потребоваться полная пересборка. Папки и конечные программы останутся.");
        }
        let mut count = 0;
        let mut size = 0;
        for (i, e) in b.entries.iter().enumerate() {
            if self.checked[i] {
                count += 1;
                size += e.1.size;
            }
        }
        ui.label(format!("Подходит {} · пропущено {} · выбрано {count} · {}", b.entries.len(), b.skipped, format_size(size)));
        if self.confirm {
            ui.strong("Отправить отмеченные файлы в Корзину после повторной проверки? Место освободится после очистки Корзины.");
            if ui.button("Изменить выбор").clicked() {
                self.confirm = false;
                return;
            }
            if ui.button("Подтверждаю отправку в Корзину").clicked() {
                let mut plan = b.clone();
                let mut i = 0;
                plan.entries.retain(|_| {
                    i += 1;
                    self.checked[i - 1]
                });
                actions.push(Action::CloseTool);
                actions.push(Action::Reviewed(Plan::Batch(plan)));
                self.confirm = false;
            }
        } else {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Выбрать все подходящие").clicked() {
                    self.checked.fill(true);
                }
                if ui.button("Снять все").clicked() {
                    self.checked.fill(false);
                }
                if ui.add_enabled(count > 0, egui::Button::new("Проверить выбор")).clicked() {
                    self.confirm = true;
                }
            });
        }
        let visible: Vec<_> = (0..b.entries.len()).filter(|&i| !self.confirm || self.checked[i]).collect();
        egui::ScrollArea::vertical().id_salt(("batch", self.confirm)).show_rows(ui, 25., visible.len(), |ui, range| {
            for &i in &visible[range] {
                let (p, s, _) = &b.entries[i];
                ui.horizontal(|ui| {
                    ui.add_enabled(!self.confirm, egui::Checkbox::without_text(&mut self.checked[i]));
                    ui.label(format_size(s.size));
                    ui.add(egui::Label::new(p.strip_prefix(&b.root).unwrap_or(p).display().to_string()).truncate())
                        .on_hover_text(p.display().to_string());
                });
            }
        });
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    fn root() -> tempfile::TempDir {
        tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap()
    }
    #[test]
    fn build_allowlist_and_marker() {
        let t = root();
        let root = t.path().join("target");
        let dir = root.join("debug/deps");
        fs::create_dir_all(&dir).unwrap();
        for p in [t.path().join("Cargo.toml"), root.join("CACHEDIR.TAG"), dir.join("mine.rs"), dir.join("x.rlib"), dir.join("release.exe")]
        {
            fs::write(p, b"data").unwrap();
        }
        let b = Batch::gather(root.clone(), None, &Default::default()).unwrap();
        assert_eq!(b.validate().unwrap(), [dir.join("x.rlib")]);
        fs::write(dir.join("x.rlib"), b"new data").unwrap();
        assert!(b.validate().is_err());
        assert!(!available(&dir, None));
    }
    #[test]
    fn net_intermediate_only() {
        let t = root();
        let r = t.path().join("obj");
        fs::create_dir(&r).unwrap();
        fs::write(t.path().join("app.csproj"), b"test").unwrap();
        fs::write(r.join("a.pdb"), b"data").unwrap();
        fs::write(r.join("a.cs"), b"data").unwrap();
        let b = Batch::gather(r.clone(), None, &Default::default()).unwrap();
        assert_eq!(b.validate().unwrap(), [r.join("a.pdb")]);
    }
    #[test]
    fn keep_must_survive() {
        let t = root();
        let a = t.path().join("copy");
        let b = t.path().join("keep");
        for p in [&a, &b] {
            fs::create_dir(p).unwrap();
            fs::write(p.join("same"), b"abc").unwrap();
        }
        fs::write(a.join("other"), b"aaa").unwrap();
        fs::write(b.join("other"), b"bbb").unwrap();
        let batch = Batch::gather(a.clone(), Some(b.clone()), &Default::default()).unwrap();
        assert_eq!(batch.validate().unwrap(), [a.join("same")]);
        fs::write(b.join("same"), b"bad").unwrap();
        assert!(batch.validate().is_err());
        assert!(a.join("same").exists());
        assert!(Batch::gather(a.clone(), Some(a), &Default::default()).is_err());
    }
}
