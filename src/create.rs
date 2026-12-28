//! «Создать»: свои заготовки документов, заготовки программ из Windows и личные шаблоны.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use crate::fs_model::unique_path;
use crate::ops::humanize_io;

/// Чем наполнить новый файл.
#[derive(Debug, Clone)]
pub enum Fill {
    Bytes(Arc<[u8]>),
    Copy(PathBuf),
}

#[derive(Debug, Clone)]
pub struct NewFile {
    /// Имя вместе с расширением.
    pub name: String,
    pub fill: Fill,
}

/// Пункт меню: название, имя файла, содержимое.
type Kind = (&'static str, &'static str, &'static [u8]);

const DOCX: &[u8] = include_bytes!("../assets/new/doc.docx");
const XLSX: &[u8] = include_bytes!("../assets/new/table.xlsx");
const PPTX: &[u8] = include_bytes!("../assets/new/slides.pptx");
/// Пустой ZIP — это только запись о конце оглавления.
const ZIP: &[u8] = b"PK\x05\x06\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
/// Метка UTF-8: без неё PowerShell в Windows портит русские буквы.
const PS1: &[u8] = b"\xEF\xBB\xBF";
const HTML: &str = "<!DOCTYPE html>\n<html lang=\"ru\">\n<head>\n  <meta charset=\"utf-8\">\n  <title>Страница</title>\n</head>\n<body>\n\n</body>\n</html>\n";
const BAT: &str = "@echo off\r\nchcp 65001 >nul\r\n\r\n";

pub const MAIN: &[Kind] = &[
    ("Текстовый документ", "Новый текстовый документ.txt", b""),
    ("Документ Word", "Новый документ.docx", DOCX),
    ("Таблица Excel", "Новая таблица.xlsx", XLSX),
    ("Презентация PowerPoint", "Новая презентация.pptx", PPTX),
];

pub const MORE: &[Kind] = &[
    ("Архив ZIP", "Новый архив.zip", ZIP),
    ("Заметка Markdown", "Новая заметка.md", b""),
    ("Таблица CSV", "Новая таблица.csv", b"\xEF\xBB\xBF"),
    ("Веб-страница HTML", "Новая страница.html", HTML.as_bytes()),
    ("Файл JSON", "Новый файл.json", b"{\n\n}\n"),
    ("Скрипт PowerShell", "Новый скрипт.ps1", PS1),
    ("Командный файл BAT", "Новый скрипт.bat", BAT.as_bytes()),
    ("Скрипт Python", "Новый скрипт.py", b""),
];

pub fn of(k: &Kind) -> NewFile {
    NewFile { name: k.1.into(), fill: Fill::Bytes(k.2.into()) }
}

/// Пустой файл, имя и расширение которого человек впишет сам.
pub fn blank() -> NewFile {
    NewFile { name: "Новый файл".into(), fill: Fill::Bytes(Arc::new([])) }
}

/// Пункты, которые добавили в «Создать» установленные программы: название и заготовка.
static SYSTEM: OnceLock<Vec<(String, NewFile)>> = OnceLock::new();

/// Чтение реестра занимает заметное время, поэтому идёт в фоне при запуске.
pub fn load_system() {
    let _ = SYSTEM.set({
        let mut v: Vec<(String, NewFile)> = crate::platform::shell_new()
            .into_iter()
            .filter(|(ext, ..)| !MAIN.iter().chain(MORE).any(|k| k.1.rsplit('.').next() == Some(ext)))
            .map(|(ext, title, fill)| {
                let clean: String = title.chars().map(|c| if r#"<>:"/\|?*"#.contains(c) { ' ' } else { c }).collect();
                (title, NewFile { name: format!("{}.{ext}", clean.trim().trim_end_matches('.')), fill })
            })
            .collect();
        v.sort_by_key(|x| x.0.to_lowercase());
        v.dedup_by(|a, b| a.0 == b.0 && a.1.name == b.1.name);
        v.truncate(24);
        v
    });
}

pub fn system() -> &'static [(String, NewFile)] {
    SYSTEM.get().map_or(&[], |v| v)
}

/// Папка личных шаблонов: всё, что в неё положили, появляется в «Создать».
pub fn templates_dir() -> PathBuf {
    dirs::data_local_dir().unwrap_or_default().join("Strizh").join("Шаблоны")
}

pub fn templates() -> Vec<NewFile> {
    let Ok(rd) = fs::read_dir(templates_dir()) else { return Vec::new() };
    let mut v: Vec<NewFile> = rd
        .flatten()
        .filter(|e| e.metadata().is_ok_and(|m| m.is_file()))
        .map(|e| NewFile { name: e.file_name().to_string_lossy().into_owned(), fill: Fill::Copy(e.path()) })
        .filter(|f| !f.name.starts_with('.') && !f.name.eq_ignore_ascii_case("desktop.ini"))
        .take(30)
        .collect();
    v.sort_by_key(|f| f.name.to_lowercase());
    v
}

pub fn create(dir: &Path, f: &NewFile) -> Result<PathBuf, String> {
    let p = unique_path(dir, &f.name);
    let fail = |e: std::io::Error| format!("Не удалось создать файл: {}", humanize_io(&e));
    let data: Arc<[u8]> = match &f.fill {
        Fill::Bytes(b) => b.clone(),
        Fill::Copy(from) => fs::read(from).map_err(fail)?.into(),
    };
    File::create_new(&p).and_then(|mut o| o.write_all(&data)).map_err(fail)?;
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_is_a_valid_file() {
        let t = tempfile::tempdir().unwrap();
        for k in MAIN.iter().chain(MORE) {
            let a = create(t.path(), &of(k)).unwrap();
            assert_eq!(a.file_name().unwrap(), k.1);
            assert_eq!(fs::read(&a).unwrap(), k.2);
            assert!(crate::fs_model::validate_name(k.1).is_ok());
        }
        // Повтор не затирает прежний файл, а получает номер.
        let again = create(t.path(), &of(&MAIN[1])).unwrap();
        assert_eq!(again.file_name().unwrap(), "Новый документ (2).docx");
        for (n, pages) in [("Новый документ.docx", 1), ("Новая таблица.xlsx", 1), ("Новая презентация.pptx", 1)]
        {
            assert_eq!(crate::office::render(&t.path().join(n), 0, 200).unwrap().pages, pages, "{n}");
        }
        assert!(crate::unpack::items(&t.path().join("Новый архив.zip")).unwrap().is_empty());
        let copy = NewFile { name: "Мой.docx".into(), fill: Fill::Copy(again) };
        assert!(create(t.path(), &copy).unwrap().metadata().unwrap().len() > 500);
    }

    /// Заготовки программ из реестра (запускается вручную на Windows).
    #[test]
    #[ignore]
    fn registry_kinds() {
        let t = tempfile::tempdir().unwrap();
        load_system();
        for (title, f) in system() {
            let p = create(t.path(), f).unwrap();
            println!("{title}: {} — {} байт", p.file_name().unwrap().to_string_lossy(), p.metadata().unwrap().len());
        }
    }
}
