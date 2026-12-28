//! Небольшой журнал для диагностики: %LOCALAPPDATA%\Strizh\strizh.log.
//! Пишем только важные события (перетаскивание, интеграция с Windows, ошибки).

use std::io::Write;
use std::path::PathBuf;

const MAX_LEN: u64 = 512 * 1024;

pub fn path() -> Option<PathBuf> {
    dirs::data_local_dir().map(|d| d.join("Strizh").join("strizh.log"))
}

pub fn write(msg: impl AsRef<str>) {
    let Some(p) = path() else { return };
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // Журнал не растёт бесконечно: при переполнении начинаем заново.
    if std::fs::metadata(&p).map(|m| m.len() > MAX_LEN).unwrap_or(false) {
        let _ = std::fs::remove_file(&p);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
        let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
        let _ = writeln!(f, "{now}  {}", msg.as_ref());
    }
}
