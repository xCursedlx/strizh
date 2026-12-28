//! Отчёт о сбое. Если программа упала, рядом с журналом остаётся текстовый файл, а следующий запуск
//! предлагает его показать. Никуда сам не отправляется; путь к личной папке в нём скрыт.

use std::path::{Path, PathBuf};

/// Отчёты, которые человек ещё не видел, начинаются с этого слова.
const NEW: &str = "new-";
const KEEP: usize = 10;

fn dir() -> Option<PathBuf> {
    crate::log::path().and_then(|p| p.parent().map(|d| d.join("crash")))
}

/// Имя пользователя в отчёт не попадает.
fn hide_home(s: &str) -> String {
    match dirs::home_dir().map(|h| h.to_string_lossy().into_owned()).filter(|h| h.len() > 3) {
        // В журнале пути бывают и с удвоенной чертой.
        Some(h) => s.replace(&h, "%USERPROFILE%").replace(&h.replace('\\', "\\\\"), "%USERPROFILE%"),
        None => s.to_string(),
    }
}

/// Сведения о программе и системе — для отчёта и для кнопки «Скопировать сведения».
pub fn about() -> String {
    let cpus = std::thread::available_parallelism().map_or(0, |n| n.get());
    format!("Стриж {}\r\nСистема: {}\r\nПотоков процессора: {cpus}", env!("CARGO_PKG_VERSION"), crate::platform::os_version())
}

fn log_tail(lines: usize) -> String {
    let text = crate::log::path().and_then(|p| std::fs::read(p).ok()).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let v: Vec<&str> = text.lines().collect();
    v[v.len().saturating_sub(lines)..].join("\r\n")
}

pub fn compose(what: &str) -> String {
    let now = chrono::Local::now().format("%d.%m.%Y %H:%M:%S");
    hide_home(&format!("{}\r\nВремя: {now}\r\n\r\n{what}\r\n\r\nПоследние записи журнала:\r\n{}\r\n", about(), log_tail(30)))
}

fn save(what: &str) {
    let Some(d) = dir() else { return };
    let _ = std::fs::create_dir_all(&d);
    let name = format!("{NEW}{}-{}.txt", chrono::Local::now().format("%Y%m%d-%H%M%S"), std::process::id());
    let _ = std::fs::write(d.join(name), compose(what));
}

/// Включает отчёты. Только для окна программы: у помощников падение на битом файле — обычное дело.
pub fn install() {
    let old = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |i| {
        let text = i.payload().downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| i.payload().downcast_ref::<String>().cloned());
        let at = i.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        let thread = std::thread::current().name().unwrap_or("без имени").to_string();
        save(&format!("Ошибка: {}\r\nМесто: {at}\r\nПоток: {thread}", text.unwrap_or_default()));
        old(i);
    }));
    crate::platform::on_fault(|what| save(&what));
}

/// Отчёт, которого человек ещё не видел. После этого он считается показанным.
pub fn unseen() -> Option<(PathBuf, String)> {
    unseen_in(&dir()?)
}

fn unseen_in(d: &Path) -> Option<(PathBuf, String)> {
    let mut all: Vec<PathBuf> = std::fs::read_dir(d).ok()?.flatten().map(|e| e.path()).collect();
    let stamp = |p: &Path| p.file_name().map(|n| n.to_string_lossy().trim_start_matches(NEW).to_string()).unwrap_or_default();
    all.sort_by_key(|p| std::cmp::Reverse(stamp(p)));
    let mut last = None;
    for (i, p) in all.iter().enumerate() {
        if i >= KEEP {
            let _ = std::fs::remove_file(p);
            continue;
        }
        if p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(NEW)) {
            let to = p.with_file_name(stamp(p));
            if std::fs::rename(p, &to).is_ok()
                && last.is_none()
                && let Ok(t) = std::fs::read_to_string(&to)
            {
                last = Some((to, t));
            }
        }
    }
    last
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_is_shown_once_and_hides_the_user() {
        let t = tempfile::tempdir().unwrap();
        for i in 0..14 {
            std::fs::write(t.path().join(format!("{NEW}20261227-0000{i:02}-1.txt")), i.to_string()).unwrap();
        }
        let (p, text) = unseen_in(t.path()).unwrap();
        assert_eq!((text.as_str(), p.file_name().unwrap().to_str().unwrap()), ("13", "20261227-000013-1.txt"));
        assert!(unseen_in(t.path()).is_none());
        assert_eq!(std::fs::read_dir(t.path()).unwrap().count(), KEEP);
        if let Some(h) = dirs::home_dir().filter(|h| h.as_os_str().len() > 3) {
            assert!(!hide_home(&format!("{}\\Документы", h.display())).contains(&*h.to_string_lossy()));
        }
        assert!(compose("Ошибка: проба").contains("Ошибка: проба"));
    }
}
