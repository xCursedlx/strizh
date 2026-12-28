//! Переезд с прежнего имени программы (Kometa): настройки, стили и шаблоны копируются один раз.
//! Прежние файлы не трогаем: старую версию можно поставить обратно.

use std::ffi::OsString;
use std::path::Path;

/// Ключ установщика: `--adopt [default] [watch]` — включить то, что было включено раньше.
pub const ADOPT: &str = "--adopt";

pub fn adopt(what: &[OsString]) {
    bring_settings();
    let has = |k: &str| what.iter().any(|a| a == k);
    let say = |r: Result<(), String>, name: &str| match r {
        Ok(()) => crate::log::write(format!("переезд: {name} — включено")),
        Err(e) => crate::log::write(format!("переезд: {name} — {e}")),
    };
    if has("default") {
        say(crate::platform::set_default_explorer(true), "проводник по умолчанию");
    }
    if has("watch") {
        say(crate::watch::set(true), "кнопки «Открыть папку»");
    }
}

pub fn bring_settings() {
    let old_name = |p: &Path| p.to_string_lossy().contains("Strizh").then(|| p.to_string_lossy().replace("Strizh", "Kometa").into());
    // У eframe папка настроек зависит от системы, поэтому имя подставляем в готовый путь.
    let roaming = eframe::storage_dir("Strizh").or_else(|| Some(dirs::data_dir()?.join("strizh")));
    let old_roaming = eframe::storage_dir("Kometa");
    if let (Some(new), Some(old)) = (roaming, old_roaming) {
        bring(&old, &new);
    }
    if let Some(new) = dirs::data_local_dir().map(|d| d.join("Strizh"))
        && let Some(old) = old_name(&new)
    {
        let old: std::path::PathBuf = old;
        for part in ["styles", "Шаблоны"] {
            bring(&old.join(part), &new.join(part));
        }
    }
}

/// Копирует папку, если новой ещё нет. Сначала во временную: оборванная копия не сойдёт за настоящую.
fn bring(old: &Path, new: &Path) {
    if new.exists() || !old.is_dir() {
        return;
    }
    let part = new.with_extension(format!("part{}", std::process::id()));
    let ok = copy(old, &part).is_ok() && std::fs::rename(&part, new).is_ok();
    if !ok {
        let _ = std::fs::remove_dir_all(&part);
    }
    if new.exists() {
        // Фон и стили теперь лежат в новой папке — поправляем пути в настройках.
        for f in ["settings.json", "settings.bak.json"] {
            let f = new.join(f);
            if let Ok(s) = std::fs::read_to_string(&f) {
                let n = repoint(&s);
                if n != s {
                    let _ = std::fs::write(&f, n);
                }
            }
        }
    }
}

fn repoint(json: &str) -> String {
    let s = json.replace(r"\\Kometa\\styles", r"\\Strizh\\styles");
    s.replace("/Kometa/styles", "/Strizh/styles")
}

fn copy(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let t = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy(&e.path(), &t)?;
        } else {
            std::fs::copy(e.path(), t)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn settings_move_once() {
        let t = tempfile::tempdir().unwrap();
        let (old, new) = (t.path().join("Kometa").join("data"), t.path().join("Strizh").join("data"));
        bring(&old, &new);
        assert!(!new.exists(), "переносить нечего");
        fs::create_dir_all(old.join("вложенная")).unwrap();
        fs::write(old.join("settings.json"), r#"{"p":"C:\\\\U\\\\Local\\\\Kometa\\\\styles\\\\1.png"}"#).unwrap();
        fs::write(old.join("вложенная").join("x"), "1").unwrap();
        bring(&old, &new);
        assert!(new.join("вложенная").join("x").exists() && old.join("settings.json").exists());
        fs::write(new.join("settings.json"), "новое").unwrap();
        bring(&old, &new);
        assert_eq!(fs::read_to_string(new.join("settings.json")).unwrap(), "новое", "второй раз не затирает");
    }

    #[test]
    fn style_paths_follow() {
        let s =
            serde_json::json!({"look": {"picture": "C:\\Users\\a\\Local\\Kometa\\styles\\1.png"}, "pinned": ["D:\\Kometa\\x"]}).to_string();
        let v: serde_json::Value = serde_json::from_str(&repoint(&s)).unwrap();
        assert_eq!(v["look"]["picture"], "C:\\Users\\a\\Local\\Strizh\\styles\\1.png");
        assert_eq!(v["pinned"][0], "D:\\Kometa\\x", "чужие папки с этим именем не трогаем");
    }
}
