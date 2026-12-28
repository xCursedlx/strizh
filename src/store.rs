//! Файл настроек. Окон может быть несколько, и каждое — отдельная программа, поэтому запись идёт
//! не поверх чужой, а слиянием: в файл попадает только то, что изменило именно это окно.
//! Пишем во временный файл и подменяем им старый: при сбое питания останется целый прежний.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Map, Value};

use crate::app::Settings;

/// Вид окна: у каждого открытого окна свой, из файла подхватывается только при запуске.
const LOCAL: &[&str] = &["view", "sort", "show_hidden", "preview", "tabs", "active_tab", "side_split", "side_closed", "panes"];
/// Списки, которые пополняют все окна: складываем добавленное и убираем удалённое.
const LISTS: &[&str] = &["pinned", "labels", "recent_folders", "recent_files", "visits", "typed", "folder_looks", "views", "shelf"];

pub struct Store {
    dir: PathBuf,
    /// Настройки этого окна на момент прошлой записи — от них считаем, что изменилось.
    base: Map<String, Value>,
    /// Содержимое файла после прошлой записи.
    seen: Option<Map<String, Value>>,
}

fn to_map(s: &Settings) -> Map<String, Value> {
    match serde_json::to_value(s) {
        Ok(Value::Object(m)) => m,
        _ => Map::new(),
    }
}

/// Читает настройки; поле, которое не разобралось, получает значение по умолчанию, остальные сохраняются.
fn from_map(m: &Map<String, Value>) -> Settings {
    serde_json::from_value(Value::Object(m.clone())).unwrap_or_else(|_| {
        let good = m
            .iter()
            .filter(|(k, v)| serde_json::from_value::<Settings>(Value::Object(Map::from_iter([((*k).clone(), (*v).clone())]))).is_ok())
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        serde_json::from_value(Value::Object(good)).unwrap_or_default()
    })
}

fn read(p: &Path) -> Option<Map<String, Value>> {
    match serde_json::from_slice(&std::fs::read(p).ok()?) {
        Ok(Value::Object(m)) => Some(m),
        _ => None,
    }
}

fn write(p: &Path, m: &Map<String, Value>) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = p.with_extension(format!("{}.tmp", std::process::id()));
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(&serde_json::to_vec(m)?)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, p).inspect_err(|_| drop(std::fs::remove_file(&tmp)))
}

/// Список после слияния: наш, минус удалённое другими, плюс добавленное другими.
fn merge_list(base: &[Value], mine: &[Value], disk: &[Value]) -> Vec<Value> {
    let set = |v: &[Value]| v.iter().map(Value::to_string).collect::<HashSet<_>>();
    let (b, m, d) = (set(base), set(mine), set(disk));
    let ours = mine.iter().filter(|v| {
        let k = v.to_string();
        d.contains(&k) || !b.contains(&k)
    });
    let theirs = disk.iter().filter(|v| {
        let k = v.to_string();
        !b.contains(&k) && !m.contains(&k)
    });
    ours.chain(theirs).cloned().collect()
}

fn merge(key: &str, base: Option<&Value>, mine: &Value, disk: Option<&Value>) -> Value {
    let Some(disk) = disk else { return mine.clone() };
    if base == Some(mine) {
        return disk.clone();
    }
    if base == Some(disk) || disk == mine {
        return mine.clone();
    }
    let empty = Vec::new();
    let list = |v: Option<&Value>| v.and_then(Value::as_array).cloned().unwrap_or_default();
    match (mine, disk) {
        (Value::Array(m), Value::Array(d)) if LISTS.contains(&key) => Value::Array(merge_list(&list(base), m, d)),
        (Value::Object(m), Value::Object(d)) => {
            let b = base.and_then(Value::as_object);
            let mut out = Map::new();
            for k in m.keys().chain(d.keys().filter(|k| !m.contains_key(*k))) {
                let (vb, vm, vd) = (b.and_then(|b| b.get(k)), m.get(k), d.get(k));
                let v = match (vm, vd) {
                    // Лента действий лежит внутри «history».
                    (Some(Value::Array(m)), Some(Value::Array(d))) if key == "history" => {
                        Some(Value::Array(merge_list(vb.and_then(Value::as_array).unwrap_or(&empty), m, d)))
                    }
                    (Some(m), Some(_)) => Some(merge(k, vb, m, vd)),
                    // Есть только у одной стороны: другая удалила или эта добавила.
                    (Some(m), None) => (vb != Some(m)).then(|| m.clone()),
                    (None, Some(d)) => (vb != Some(d)).then(|| d.clone()),
                    (None, None) => None,
                };
                if let Some(v) = v {
                    out.insert(k.clone(), v);
                }
            }
            Value::Object(out)
        }
        _ => mine.clone(),
    }
}

/// После слияния: новое сверху, без повторов.
fn tidy(s: &mut Settings) {
    for (list, cap) in [(&mut s.recent_folders, 24), (&mut s.recent_files, 400), (&mut s.typed, 60)] {
        list.sort_by_key(|r| -r.at);
        let mut seen = HashSet::new();
        list.retain(|r| seen.insert(r.path.clone()));
        list.truncate(cap);
    }
    s.visits.sort_by_key(|r| -r.at);
    let mut seen = HashSet::new();
    s.visits.retain(|r| seen.insert((r.path.clone(), crate::history::day_title(r.at, 0))));
    s.visits.truncate(1000);
    let mut seen = HashSet::new();
    s.labels.retain(|l| seen.insert(l.path.clone()));
    let mut seen = HashSet::new();
    s.pinned.retain(|p| seen.insert(p.clone()));
    let mut seen = HashSet::new();
    s.folder_looks.retain(|p| seen.insert(p.path.clone()));
    let mut seen = HashSet::new();
    s.views.retain(|v| seen.insert(v.0.clone()));
    s.history.items.sort_by_key(|a| (-a.at, std::cmp::Reverse(a.id)));
    s.history.items.truncate(300);
}

impl Store {
    /// Открывает настройки. `old` — из файла прежних версий. Третье — что сказать пользователю.
    pub fn open(dir: PathBuf, old: Option<Settings>) -> (Store, Settings, Option<String>) {
        let _ = std::fs::create_dir_all(&dir);
        let (main, spare) = (dir.join("settings.json"), dir.join("settings.bak.json"));
        let mut note = None;
        let found = match read(&main) {
            Some(m) => {
                let _ = write(&spare, &m);
                Some(m)
            }
            None if main.exists() => {
                let _ = std::fs::rename(&main, dir.join("settings.broken.json"));
                let m = read(&spare);
                note = Some(match m {
                    Some(_) => "Файл настроек был повреждён — восстановлен из запасной копии".to_string(),
                    None => "Файл настроек повреждён, запасной копии нет. Настройки сброшены".to_string(),
                });
                m
            }
            None => read(&spare),
        };
        // Знакомство показываем только на новом компьютере.
        let known = found.is_some() || old.is_some();
        let mut s = found.as_ref().map(from_map).or(old).unwrap_or_default();
        s.welcomed |= known;
        let mut st = Store { dir, base: found.unwrap_or_default(), seen: None };
        st.sync(&mut s);
        (st, s, note)
    }

    /// Записывает изменения этого окна и подхватывает чужие. true — в `s` что-то обновилось.
    pub fn sync(&mut self, s: &mut Settings) -> bool {
        let path = self.dir.join("settings.json");
        let mine = to_map(s);
        if mine == self.base && self.seen.is_some() && read(&path) == self.seen {
            return false;
        }
        // Чтение, слияние и запись — под замком, чтобы второе окно не вклинилось.
        let lock = std::fs::File::options().create(true).truncate(false).write(true).open(self.dir.join("settings.lock"));
        let mut locked = false;
        if let Ok(f) = &lock {
            for _ in 0..25 {
                if f.try_lock().is_ok() {
                    locked = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        if !locked && self.seen.is_some() {
            crate::log::write("настройки заняты другим окном, запись отложена");
            return false;
        }
        let disk = read(&path);
        let mut out = disk.clone().unwrap_or_else(|| self.base.clone());
        for (k, v) in &mine {
            let v = if LOCAL.contains(&k.as_str()) && self.base.get(k) != Some(v) {
                v.clone()
            } else {
                merge(k, self.base.get(k), v, out.get(k))
            };
            out.insert(k.clone(), v);
        }
        // В память берём общее, а вид окна оставляем своим.
        let mut next = out.clone();
        for k in LOCAL {
            if let Some(v) = mine.get(*k) {
                next.insert((*k).to_string(), v.clone());
            }
        }
        let changed = next != mine;
        if changed {
            let mut n = from_map(&next);
            tidy(&mut n);
            // Отмена живёт только в памяти этого окна.
            for a in &mut n.history.items {
                if let Some(b) = s.history.items.iter().find(|b| b.id == a.id) {
                    (a.undo, a.tried) = (b.undo.clone(), b.tried);
                }
            }
            *s = n;
            let tidy = to_map(s);
            for (k, v) in &tidy {
                if !LOCAL.contains(&k.as_str()) {
                    out.insert(k.clone(), v.clone());
                }
            }
        }
        if disk.as_ref() != Some(&out)
            && let Err(e) = write(&path, &out)
        {
            crate::log::write(format!("настройки не записаны: {e}"));
            return changed;
        }
        self.base = to_map(s);
        self.seen = Some(out);
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{ActKind, Recent, UndoOp};

    fn rec(p: &str, at: i64) -> Recent {
        Recent { path: p.into(), at, n: 1 }
    }

    #[test]
    fn two_windows_do_not_overwrite_each_other() {
        let t = tempfile::tempdir().unwrap();
        let open = || Store::open(t.path().to_path_buf(), None);
        let (mut a, mut sa, _) = open();
        sa.pinned = vec!["/общая".into(), "/лишняя".into()];
        a.sync(&mut sa);
        let (mut b, mut sb, _) = open();
        assert_eq!(sb.pinned.len(), 2);

        // Каждое окно меняет своё.
        sa.pinned.push("/из-а".into());
        sa.visits.insert(0, rec("/а", 100));
        sa.single_click = true;
        sa.show_hidden = true;
        let id = sa.history.push(ActKind::Create, "а", Some(UndoOp::Created(vec!["/а".into()])));
        sb.pinned.retain(|p| p != Path::new("/лишняя"));
        sb.visits.insert(0, rec("/б", 200));
        sb.zoom = 1.25;
        sb.history.push(ActKind::Create, "б", None);
        for _ in 0..3 {
            a.sync(&mut sa);
            b.sync(&mut sb);
        }
        a.sync(&mut sa);
        for s in [&sa, &sb] {
            assert_eq!(s.pinned, [PathBuf::from("/общая"), "/из-а".into()], "добавленное есть, удалённое не вернулось");
            assert_eq!(s.visits.iter().map(|r| r.path.to_str().unwrap()).collect::<Vec<_>>(), ["/б", "/а"]);
            assert!(s.single_click && s.zoom == 1.25);
            assert_eq!(s.history.items.len(), 2);
        }
        assert!(sa.show_hidden && !sb.show_hidden, "вид окна у каждого свой");
        assert!(sa.history.items.iter().any(|x| x.id == id && x.undo.is_some()), "отмена пережила слияние");
        assert!(!a.sync(&mut sa) && !b.sync(&mut sb), "дальше меняться нечему");
        let (_, s, note) = open();
        assert!(s.show_hidden && note.is_none(), "новое окно берёт последнее состояние");

        // Очистка истории в одном окне не возвращается из другого.
        sa.visits.clear();
        a.sync(&mut sa);
        b.sync(&mut sb);
        assert!(sb.visits.is_empty());
    }

    #[test]
    fn broken_file_is_restored() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().to_path_buf();
        let main = dir.join("settings.json");
        let old = Settings { zoom: 1.3, ..Default::default() };
        let (_, s, _) = Store::open(dir.clone(), Some(old));
        assert_eq!(s.zoom, 1.3, "перенос из прежней версии");
        Store::open(dir.clone(), None); // здесь появляется запасная копия
        let text = std::fs::read(&main).unwrap();
        for bad in [&text[..text.len() / 2], b"", b"\0\0\0\0", b"[]"] {
            std::fs::write(&main, bad).unwrap();
            let (_, s, note) = Store::open(dir.clone(), None);
            assert_eq!(s.zoom, 1.3);
            assert!(note.unwrap().contains("восстановлен"));
            assert!(read(&main).is_some(), "целый файл снова на месте");
        }
        // Одно непонятное поле не сбрасывает остальные.
        let mut m = read(&main).unwrap();
        m.insert("theme".into(), Value::String("Из будущего".into()));
        m.insert("нового_поля_не_было".into(), Value::Bool(true));
        write(&main, &m).unwrap();
        let (_, s, note) = Store::open(dir.clone(), None);
        assert!(s.zoom == 1.3 && note.is_none());
        assert_eq!(read(&main).unwrap()["нового_поля_не_было"], true, "чужие поля не теряем");
        std::fs::write(&main, "мусор").unwrap();
        std::fs::write(dir.join("settings.bak.json"), "мусор").unwrap();
        assert!(Store::open(dir, None).2.unwrap().contains("сброшены"));
    }
}
