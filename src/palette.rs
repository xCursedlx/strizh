//! Командная палитра (Ctrl+K): нечёткий поиск по действиям, папкам и файлам.

use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmd {
    NewFolder,
    NewTextFile,
    NewWord,
    NewExcel,
    NewSlides,
    NewBlank,
    Compress,
    Extract,
    Undo,
    ToggleHidden,
    TogglePreview,
    ViewDetails,
    ViewTiles,
    ViewList,
    ViewCards,
    ViewGallery,
    ThemeLight,
    ThemeDark,
    ThemeSystem,
    Terminal,
    CopyPath,
    SelectAll,
    Refresh,
    NewTab,
    Home,
    PinCurrent,
    FolderSize,
    Settings,
    MakeLabel,
    BatchRename,
    InvertSelection,
    QuickLook,
    Journal,
    ReopenTab,
    Redo,
    NewWindow,
    Panes,
    Bin,
    SpaceMap,
    ResumeMap,
    Center,
    Duplicates,
    Shelf,
}

pub const COMMANDS: &[(Cmd, &str, &str)] = &[
    (Cmd::NewFolder, "Создать папку", "Ctrl+Shift+N"),
    (Cmd::NewTextFile, "Создать текстовый документ", ""),
    (Cmd::NewWord, "Создать документ Word", ""),
    (Cmd::NewExcel, "Создать таблицу Excel", ""),
    (Cmd::NewSlides, "Создать презентацию PowerPoint", ""),
    (Cmd::NewBlank, "Создать файл с любым расширением", ""),
    (Cmd::Compress, "Сжать в ZIP…", ""),
    (Cmd::BatchRename, "Переименовать (можно несколько)", "F2"),
    (Cmd::InvertSelection, "Обратить выделение", ""),
    (Cmd::QuickLook, "Быстрый просмотр", "Пробел"),
    (Cmd::Journal, "История папок, файлов и действий", "Ctrl+Shift+H"),
    (Cmd::ReopenTab, "Вернуть закрытую вкладку", "Ctrl+Shift+T"),
    (Cmd::Extract, "Извлечь архив", ""),
    (Cmd::Undo, "Отменить последнее действие", "Ctrl+Z"),
    (Cmd::Redo, "Повторить отменённое", "Ctrl+Y"),
    (Cmd::NewWindow, "Новое окно", "Ctrl+N"),
    (Cmd::Panes, "Две панели рядом", "F8"),
    (Cmd::Bin, "Корзина", ""),
    (Cmd::Center, "Центр освобождения места на диске", ""),
    (Cmd::ResumeMap, "Продолжить последний разбор места", ""),
    (Cmd::SpaceMap, "Что занимает место в этой папке", ""),
    (Cmd::Duplicates, "Найти одинаковые файлы", ""),
    (Cmd::Shelf, "Положить выделенное на полку", "Ctrl+Q"),
    (Cmd::ToggleHidden, "Показать или скрыть скрытые файлы", "Ctrl+H"),
    (Cmd::TogglePreview, "Панель сведений", "Alt+P"),
    (Cmd::ViewDetails, "Вид: таблица", "Ctrl+Shift+6"),
    (Cmd::ViewTiles, "Вид: крупные значки", "Ctrl+Shift+2"),
    (Cmd::ViewList, "Вид: список", "Ctrl+Shift+5"),
    (Cmd::ViewCards, "Вид: плитка", "Ctrl+Shift+7"),
    (Cmd::ViewGallery, "Вид: галерея, фото и видео", "Ctrl+Shift+8"),
    (Cmd::ThemeLight, "Тема: светлая", ""),
    (Cmd::ThemeDark, "Тема: тёмная", ""),
    (Cmd::ThemeSystem, "Тема: как в системе", ""),
    (Cmd::Terminal, "Открыть терминал здесь", ""),
    (Cmd::CopyPath, "Копировать путь", "Ctrl+Shift+C"),
    (Cmd::SelectAll, "Выделить всё", "Ctrl+A"),
    (Cmd::Refresh, "Обновить", "F5"),
    (Cmd::NewTab, "Новая вкладка", "Ctrl+T"),
    (Cmd::Settings, "Настройки", "Ctrl+,"),
    (Cmd::MakeLabel, "Сделать текущую папку меткой", ""),
    (Cmd::Home, "Перейти на Главную", ""),
    (Cmd::PinCurrent, "Закрепить текущую папку", ""),
    (Cmd::FolderSize, "Посчитать размер папки", ""),
];

#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    Command(Cmd),
    Folder(PathBuf),
    File(PathBuf),
}

#[derive(Debug, Clone)]
pub struct Hit {
    pub target: Target,
    pub label: String,
    pub hint: String,
    pub score: i32,
}

/// Нечёткое сравнение: все символы запроса по порядку. Бонусы — за начало слова и подряд идущие символы.
pub fn score(query_lc: &str, text: &str) -> Option<i32> {
    if query_lc.is_empty() {
        return Some(0);
    }
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let mut qi = query_lc.chars().peekable();
    let mut s = 0i32;
    let mut prev_match: Option<usize> = None;
    for (i, &c) in t.iter().enumerate() {
        let Some(&q) = qi.peek() else { break };
        if c == q {
            let word_start = i == 0 || !t[i - 1].is_alphanumeric();
            s += 10;
            if word_start {
                s += 12;
            }
            if prev_match == Some(i.wrapping_sub(1)) {
                s += 15;
            }
            prev_match = Some(i);
            qi.next();
        }
    }
    if qi.peek().is_some() {
        return None;
    }
    // Короткие совпадения выше длинных.
    Some(s - t.len() as i32 / 4)
}

pub struct Source<'a> {
    pub folders: &'a [(String, PathBuf)],
    pub files: &'a [(String, PathBuf)],
}

pub fn search(query: &str, src: &Source<'_>) -> Vec<Hit> {
    let q = query.trim().to_lowercase();
    let mut hits = Vec::new();
    for (cmd, label, key) in COMMANDS {
        if let Some(s) = score(&q, label) {
            hits.push(Hit { target: Target::Command(*cmd), label: (*label).into(), hint: (*key).into(), score: s + 5 });
        }
    }
    for (label, p) in src.folders {
        if let Some(s) = score(&q, label) {
            hits.push(Hit { target: Target::Folder(p.clone()), label: label.clone(), hint: p.display().to_string(), score: s });
        }
    }
    for (label, p) in src.files {
        if let Some(s) = score(&q, label) {
            let hint = p.parent().map(|x| x.display().to_string()).unwrap_or_default();
            hits.push(Hit { target: Target::File(p.clone()), label: label.clone(), hint, score: s - 2 });
        }
    }
    if q.is_empty() {
        // Пустой запрос: сначала папки (недавние), потом команды.
        hits.sort_by_key(|h| match h.target {
            Target::Folder(_) => 0,
            Target::Command(_) => 1,
            Target::File(_) => 2,
        });
    } else {
        hits.sort_by_key(|h| std::cmp::Reverse(h.score));
    }
    hits.truncate(40);
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_scores() {
        assert!(score("сжа", "Сжать в ZIP").is_some());
        assert!(score("zip", "Сжать в ZIP").is_some());
        assert!(score("xyz", "Сжать в ZIP").is_none());
        // Начало слова важнее середины.
        assert!(score("п", "Папка").unwrap() > score("п", "Опера").unwrap());
        // Подряд идущие лучше разбросанных.
        assert!(score("doc", "documents").unwrap() > score("doc", "d_o_c_s").unwrap());
    }

    #[test]
    fn search_mixes_sources() {
        let folders = vec![("Архив".to_string(), PathBuf::from("/x/Архив"))];
        let files = vec![("архив фото.7z".to_string(), PathBuf::from("/d/архив фото.7z"))];
        let hits = search("архив", &Source { folders: &folders, files: &files });
        assert!(hits.iter().any(|h| matches!(h.target, Target::Folder(_))));
        assert!(hits.iter().any(|h| matches!(h.target, Target::File(_))));
        assert!(hits.iter().any(|h| h.target == Target::Command(Cmd::Extract)));
        let empty = search("", &Source { folders: &folders, files: &[] });
        assert!(matches!(empty[0].target, Target::Folder(_)));
    }
}
