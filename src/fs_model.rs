//! Модель файловой системы: записи каталога, типы файлов, сортировка,
//! форматирование и вспомогательные функции для путей и имён.

use std::cmp::Ordering;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

/// Категория файла — определяет иконку, цвет и подпись «Тип».
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileKind {
    Folder,
    Image,
    Video,
    Audio,
    Archive,
    Pdf,
    Document,
    Spreadsheet,
    Presentation,
    Code,
    Text,
    Executable,
    Font,
    DiskImage,
    Shortcut,
    Other,
}

impl FileKind {
    pub fn from_ext(ext: &str) -> FileKind {
        match ext {
            "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "ico" | "tif" | "tiff" | "svg" | "heic" | "heif" | "avif" | "raw" | "psd"
            | "jfif" => FileKind::Image,
            "mp4" | "mkv" | "avi" | "mov" | "wmv" | "webm" | "flv" | "m4v" | "mpg" | "mpeg" | "3gp" | "ts" => FileKind::Video,
            "mp3" | "wav" | "flac" | "ogg" | "m4a" | "aac" | "wma" | "opus" | "aiff" | "mid" | "midi" => FileKind::Audio,
            "zip" | "rar" | "7z" | "tar" | "gz" | "bz2" | "xz" | "zst" | "cab" | "tgz" | "tbz2" | "txz" | "tzst" => FileKind::Archive,
            "pdf" => FileKind::Pdf,
            "doc" | "docx" | "odt" | "rtf" => FileKind::Document,
            "xls" | "xlsx" | "ods" | "csv" => FileKind::Spreadsheet,
            "ppt" | "pptx" | "odp" => FileKind::Presentation,
            "rs" | "py" | "js" | "ts_" | "tsx" | "jsx" | "c" | "h" | "cpp" | "hpp" | "cs" | "java" | "kt" | "go" | "rb" | "php"
            | "html" | "htm" | "css" | "scss" | "json" | "toml" | "yaml" | "yml" | "xml" | "sql" | "sh" | "ps1" | "bat" | "cmd" | "lua"
            | "swift" | "vue" | "ini" | "cfg" | "conf" => FileKind::Code,
            "txt" | "md" | "markdown" | "mdown" | "mkd" | "log" | "nfo" => FileKind::Text,
            "exe" | "msi" | "com" | "scr" | "appx" | "msix" => FileKind::Executable,
            "ttf" | "otf" | "woff" | "woff2" | "fon" => FileKind::Font,
            "iso" | "img" | "vhd" | "vhdx" | "vmdk" => FileKind::DiskImage,
            "lnk" | "url" => FileKind::Shortcut,
            _ => FileKind::Other,
        }
    }

    /// Человекочитаемый тип, как в колонке «Тип» проводника.
    pub fn label(self, ext: &str) -> String {
        let up = ext.to_uppercase();
        match self {
            FileKind::Folder => "Папка".into(),
            FileKind::Image => format!("Изображение {up}"),
            FileKind::Video => format!("Видео {up}"),
            FileKind::Audio => format!("Аудио {up}"),
            FileKind::Archive => format!("Архив {up}"),
            FileKind::Pdf => "Документ PDF".into(),
            FileKind::Document => format!("Документ {up}"),
            FileKind::Spreadsheet => format!("Таблица {up}"),
            FileKind::Presentation => format!("Презентация {up}"),
            FileKind::Code => format!("Исходный код {up}"),
            FileKind::Text => format!("Текст {up}"),
            FileKind::Executable => "Приложение".into(),
            FileKind::Font => format!("Шрифт {up}"),
            FileKind::DiskImage => format!("Образ диска {up}"),
            FileKind::Shortcut => "Ярлык".into(),
            FileKind::Other if ext.is_empty() => "Файл".into(),
            FileKind::Other => format!("Файл {up}"),
        }
    }
}

/// Категории для быстрых фильтров над списком.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Cat {
    All,
    Folders,
    Docs,
    Images,
    Video,
    Audio,
    Archives,
    Code,
}

impl Cat {
    pub const LIST: [Cat; 8] = [Cat::All, Cat::Folders, Cat::Docs, Cat::Images, Cat::Video, Cat::Audio, Cat::Archives, Cat::Code];

    pub fn label(self) -> &'static str {
        match self {
            Cat::All => "Все",
            Cat::Folders => "Папки",
            Cat::Docs => "Документы",
            Cat::Images => "Изображения",
            Cat::Video => "Видео",
            Cat::Audio => "Аудио",
            Cat::Archives => "Архивы",
            Cat::Code => "Код",
        }
    }

    pub fn of(kind: FileKind) -> Cat {
        match kind {
            FileKind::Folder => Cat::Folders,
            FileKind::Pdf | FileKind::Document | FileKind::Spreadsheet | FileKind::Presentation | FileKind::Text => Cat::Docs,
            FileKind::Image => Cat::Images,
            FileKind::Video => Cat::Video,
            FileKind::Audio => Cat::Audio,
            FileKind::Archive | FileKind::DiskImage => Cat::Archives,
            FileKind::Code => Cat::Code,
            _ => Cat::All,
        }
    }

    pub fn matches(self, kind: FileKind) -> bool {
        self == Cat::All || Cat::of(kind) == self
    }
}

/// Раздел по размеру.
pub fn size_bucket(b: u64) -> &'static str {
    match b {
        0 => "Пустые",
        1..=1_048_575 => "Маленькие, до 1 МБ",
        1_048_576..=104_857_599 => "Средние, до 100 МБ",
        104_857_600..=1_073_741_823 => "Большие, до 1 ГБ",
        _ => "Огромные, больше 1 ГБ",
    }
}

/// Раздел по дате — для группировки при сортировке по дате.
pub fn date_bucket(t: Option<SystemTime>, now: SystemTime) -> &'static str {
    use chrono::{Datelike, Local};
    let Some(t) = t else { return "Без даты" };
    let t: chrono::DateTime<Local> = t.into();
    let n: chrono::DateTime<Local> = now.into();
    let days = (n.date_naive() - t.date_naive()).num_days();
    if days < 0 {
        "В будущем"
    } else if days == 0 {
        "Сегодня"
    } else if days == 1 {
        "Вчера"
    } else if days < 7 && t.weekday().num_days_from_monday() < n.weekday().num_days_from_monday() {
        "На этой неделе"
    } else if t.year() == n.year() && t.month() == n.month() {
        "Ранее в этом месяце"
    } else {
        // Считаем месяцами, а не только годом: в начале января декабрьские файлы — не «давно».
        let ago = (n.year() - t.year()) * 12 + n.month() as i32 - t.month() as i32;
        match n.year() - t.year() {
            _ if ago == 1 => "В прошлом месяце",
            0 => "Ранее в этом году",
            1 => "В прошлом году",
            _ => "Давно",
        }
    }
}

/// Одна запись каталога.
#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    /// Имя в нижнем регистре — ключ для сортировки и фильтра (считается один раз).
    pub name_lc: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub created: Option<SystemTime>,
    pub hidden: bool,
    pub is_link: bool,
    /// Файл лежит только в облаке (OneDrive): чтение содержимого начнёт его скачивать.
    pub cloud: bool,
    /// Пометки Windows как есть: по ним видно состояние OneDrive.
    pub attrs: u32,
    pub ext: smol_str::SmolStr,
    pub kind: FileKind,
    /// Прежнее место — у файлов в корзине.
    pub from: Option<PathBuf>,
}

impl Entry {
    pub fn from_path(path: &Path) -> io::Result<Entry> {
        let meta = fs::symlink_metadata(path)?;
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string_lossy().into_owned());
        Ok(Self::build(path.to_path_buf(), name, &meta))
    }

    fn build(path: PathBuf, name: String, meta: &fs::Metadata) -> Entry {
        let is_link = meta.file_type().is_symlink();
        // Для симлинков/junction смотрим, указывают ли они на каталог.
        let is_dir = if is_link { fs::metadata(&path).map(|m| m.is_dir()).unwrap_or(false) } else { meta.is_dir() };
        let ext = if is_dir {
            smol_str::SmolStr::default()
        } else {
            use smol_str::StrExt;
            Path::new(&name)
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| if s.is_ascii() { s.to_ascii_lowercase_smolstr() } else { s.to_lowercase().into() })
                .unwrap_or_default()
        };
        let kind = if is_dir { FileKind::Folder } else { FileKind::from_ext(&ext) };
        Entry {
            name_lc: name.to_lowercase(),
            hidden: is_hidden(&name, meta),
            cloud: !is_dir && is_cloud(meta),
            attrs: raw_attrs(meta),
            size: if is_dir { 0 } else { meta.len() },
            modified: meta.modified().ok(),
            created: meta.created().ok(),
            name,
            path,
            is_dir,
            is_link,
            ext,
            kind,
            from: None,
        }
    }

    pub fn kind_label(&self) -> String {
        self.kind.label(&self.ext)
    }
}

#[cfg(windows)]
fn is_hidden(_name: &str, meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const HIDDEN: u32 = 0x2;
    const SYSTEM: u32 = 0x4;
    meta.file_attributes() & (HIDDEN | SYSTEM) != 0
}

#[cfg(not(windows))]
fn is_hidden(name: &str, _meta: &fs::Metadata) -> bool {
    name.starts_with('.')
}

#[cfg(windows)]
fn raw_attrs(meta: &fs::Metadata) -> u32 {
    std::os::windows::fs::MetadataExt::file_attributes(meta)
}

#[cfg(not(windows))]
fn raw_attrs(_: &fs::Metadata) -> u32 {
    0
}

#[cfg(windows)]
fn is_cloud(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    // OFFLINE, RECALL_ON_OPEN, RECALL_ON_DATA_ACCESS.
    meta.file_attributes() & (0x1000 | 0x4_0000 | 0x40_0000) != 0
}

#[cfg(not(windows))]
fn is_cloud(_: &fs::Metadata) -> bool {
    false
}

/// Читает каталог. Ошибки отдельных записей пропускаются (как в проводнике).
pub fn read_dir_entries(dir: &Path) -> io::Result<Vec<Entry>> {
    read_entries(dir, false, || false)
}

pub fn read_entries(dir: &Path, folders_only: bool, cancel: impl Fn() -> bool) -> io::Result<Vec<Entry>> {
    let rd = fs::read_dir(dir)?;
    let mut out = Vec::with_capacity(256);
    for de in rd.flatten() {
        if cancel() {
            return Err(io::Error::from(io::ErrorKind::Interrupted));
        }
        if folders_only && de.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        // DirEntry::metadata на Windows берётся из данных FindNextFile — без лишних системных вызовов.
        let Ok(meta) = de.metadata() else { continue };
        let path = de.path();
        let name =
            path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| de.file_name().to_string_lossy().into_owned());
        let e = Entry::build(path, name, &meta);
        if !folders_only || e.is_dir {
            out.push(e);
        }
    }
    if out.len() >= 4096 && out.capacity() - out.len() > out.len() / 8 {
        out.shrink_to_fit();
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortKey {
    Name,
    Modified,
    Created,
    Kind,
    Size,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SortSpec {
    pub key: SortKey,
    pub ascending: bool,
    /// Делить список на разделы: по датам, типам, размерам или буквам.
    #[serde(default)]
    pub grouped: bool,
    /// Папки вперемешку с файлами, а не сверху.
    #[serde(default)]
    pub mixed: bool,
}

impl Default for SortSpec {
    fn default() -> Self {
        SortSpec { key: SortKey::Name, ascending: true, grouped: false, mixed: false }
    }
}

impl SortSpec {
    /// Клик по заголовку: тот же столбец — меняем направление, другой — сортируем по нему.
    pub fn toggled(self, key: SortKey) -> SortSpec {
        if self.key == key {
            SortSpec { ascending: !self.ascending, ..self }
        } else {
            // Дату и размер логичнее сначала показывать по убыванию.
            let ascending = matches!(key, SortKey::Name | SortKey::Kind);
            SortSpec { key, ascending, ..self }
        }
    }
}

/// Порядок словами: «по возрастанию» для даты ни о чём не говорит.
pub fn order_name(key: SortKey, ascending: bool) -> &'static str {
    match (key, ascending) {
        (SortKey::Name | SortKey::Kind, true) => "От А до Я",
        (SortKey::Name | SortKey::Kind, false) => "От Я до А",
        (SortKey::Modified | SortKey::Created, true) => "Сначала старые",
        (SortKey::Modified | SortKey::Created, false) => "Сначала новые",
        (SortKey::Size, true) => "Сначала маленькие",
        (SortKey::Size, false) => "Сначала большие",
    }
}

/// «Естественное» сравнение: file2 < file10, без учёта регистра (вход уже в нижнем регистре).
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    // UTF-8 preserves scalar order. Skip the common prefix without decoding it.
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut i = 0;
    while i < a.len().min(b.len()) && a[i] == b[i] {
        i += 1;
    }
    if i == a.len() && i == b.len() {
        return Ordering::Equal;
    }
    // An equal digit prefix may belong to numbers of different lengths.
    if a.get(i).is_some_and(u8::is_ascii_digit) || b.get(i).is_some_and(u8::is_ascii_digit) {
        while i > 0 && a[i - 1].is_ascii_digit() {
            i -= 1
        }
    }
    if i == a.len() || i == b.len() {
        return a.len().cmp(&b.len());
    }
    if !a[i].is_ascii_digit() || !b[i].is_ascii_digit() {
        return a[i].cmp(&b[i]);
    }
    fn number(x: &[u8]) -> (&[u8], usize) {
        let mut end = 0;
        while end < x.len() && x[end].is_ascii_digit() {
            end += 1
        }
        let mut first = 0;
        while first < end && x[first] == b'0' {
            first += 1
        }
        (&x[first..end], end)
    }
    let (na, la) = number(&a[i..]);
    let (nb, lb) = number(&b[i..]);
    na.len().cmp(&nb.len()).then_with(|| na.cmp(nb)).then_with(|| la.cmp(&lb))
}

/// Сортировка: папки всегда сверху, затем выбранный ключ, затем имя.
pub fn sort_entries(entries: &mut [Entry], spec: SortSpec) {
    entries.sort_by(|a, b| compare(a, b, spec));
}

/// Сортирует список индексов (для отображения без перемещения самих записей).
pub fn sort_indices(entries: &[Entry], idx: &mut [usize], spec: SortSpec) {
    idx.sort_by(|&x, &y| compare(&entries[x], &entries[y], spec));
}

pub(crate) fn compare(a: &Entry, b: &Entry, spec: SortSpec) -> Ordering {
    let dirs = b.is_dir.cmp(&a.is_dir);
    if dirs != Ordering::Equal && !spec.mixed {
        return dirs;
    }
    let ord = match spec.key {
        SortKey::Name => natural_cmp(&a.name_lc, &b.name_lc),
        SortKey::Modified => a.modified.cmp(&b.modified),
        SortKey::Created => a.created.cmp(&b.created),
        // Размер папки не известен: в общем списке папки держатся вместе, с краю.
        SortKey::Size => (!a.is_dir, a.size).cmp(&(!b.is_dir, b.size)),
        SortKey::Kind => a.ext.cmp(&b.ext),
    };
    let ord = if spec.ascending { ord } else { ord.reverse() };
    // Равные — всегда по имени от А до Я: папки при порядке «сначала большие» не должны идти задом наперёд.
    if spec.key == SortKey::Name {
        return ord;
    }
    ord.then_with(|| natural_cmp(&a.name_lc, &b.name_lc))
}

/// 1536 -> «1,5 КБ». Разделитель дробной части — запятая, как принято в русской локали.
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["Б", "КБ", "МБ", "ГБ", "ТБ"];
    if bytes < 1024 {
        return format!("{bytes} Б");
    }
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    let s = if v >= 100.0 {
        format!("{v:.0}")
    } else if v >= 10.0 {
        format!("{v:.1}")
    } else {
        format!("{v:.2}")
    };
    // Убираем хвостовые нули: «2,00» -> «2», «1,50» -> «1,5».
    let s = if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s };
    format!("{} {}", s.replace('.', ","), UNITS[u])
}

/// Размер вместе с точным числом байт: «1,5 КБ (1 536 байт)»; маленький — сразу в байтах.
pub fn exact_size(bytes: u64) -> String {
    let b = plural(bytes as usize, "байт", "байта", "байт");
    if bytes < 1024 { b } else { format!("{} ({b})", format_size(bytes)) }
}

/// Число с пробелами-разделителями разрядов: 1234567 -> «1 234 567».
pub fn format_count(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push('\u{202F}');
        }
        out.push(c);
    }
    out
}

/// Склонение: 1 элемент, 2 элемента, 5 элементов.
pub fn plural(n: usize, one: &str, few: &str, many: &str) -> String {
    let n100 = n % 100;
    let n10 = n % 10;
    let w = if (11..=14).contains(&n100) {
        many
    } else if n10 == 1 {
        one
    } else if (2..=4).contains(&n10) {
        few
    } else {
        many
    };
    format!("{} {}", format_count(n), w)
}

pub fn format_time(t: SystemTime) -> String {
    let dt: chrono::DateTime<chrono::Local> = t.into();
    dt.format("%d.%m.%Y %H:%M").to_string()
}

/// Сопоставление имени с запросом. Без `*`/`?` — поиск подстроки, иначе — шаблон.
/// `query_lc` должен быть в нижнем регистре.
pub fn matches_query(name_lc: &str, query_lc: &str) -> bool {
    if query_lc.is_empty() {
        return true;
    }
    if query_lc.contains('*') || query_lc.contains('?') { wildcard_match(name_lc, query_lc) } else { name_lc.contains(query_lc) }
}

/// Классический жадный алгоритм для `*` и `?` за O(n·m) в худшем случае.
pub fn wildcard_match(text: &str, pattern: &str) -> bool {
    let t: Vec<char> = text.chars().collect();
    let p: Vec<char> = pattern.chars().collect();
    let (mut ti, mut pi) = (0usize, 0usize);
    let (mut star, mut mark) = (None::<usize>, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            ti += 1;
            pi += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Сегменты для «хлебных крошек»: C:\Users\me -> [C:\, Users, me].
pub fn breadcrumbs(path: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let mut acc = PathBuf::new();
    for comp in path.components() {
        use std::path::Component::*;
        match comp {
            Prefix(p) => {
                acc.push(p.as_os_str());
            }
            RootDir => {
                acc.push(std::path::MAIN_SEPARATOR_STR);
                let label = if out.is_empty() && acc.as_os_str().len() > 1 {
                    // Диск: «C:\» -> «Локальный диск (C:)» делается в UI; здесь просто «C:».
                    acc.to_string_lossy().trim_end_matches(['\\', '/']).to_string()
                } else {
                    std::path::MAIN_SEPARATOR_STR.to_string()
                };
                out.push((label, acc.clone()));
            }
            Normal(s) => {
                acc.push(s);
                out.push((s.to_string_lossy().into_owned(), acc.clone()));
            }
            CurDir | ParentDir => {}
        }
    }
    out
}

/// Подбирает свободное имя: «Документ.txt» -> «Документ (2).txt» -> «Документ (3).txt».
pub fn unique_path(dir: &Path, desired: &str) -> PathBuf {
    let first = dir.join(desired);
    if !first.exists() {
        return first;
    }
    // У папки точка — часть имени: «Сборка 0.9.8» → «Сборка 0.9.8 (2)».
    let (stem, ext) = if first.is_dir() { (desired, "") } else { split_ext(desired) };
    // Если имя уже вида «Имя (3)», продолжаем нумерацию с базового имени.
    let base = strip_counter(stem);
    for n in 2.. {
        let cand = dir.join(format!("{base} ({n}){ext}"));
        if !cand.exists() {
            return cand;
        }
    }
    unreachable!()
}

/// Делит имя файла на основу и расширение с точкой; «.tar.gz» и подобные не разрываются.
fn split_ext(name: &str) -> (&str, &str) {
    let Some(mut i) = name.rfind('.').filter(|i| *i > 0) else { return (name, "") };
    if name[..i].to_lowercase().ends_with(".tar") && i > 4 {
        i -= 4;
    }
    name.split_at(i)
}

fn strip_counter(stem: &str) -> &str {
    if let Some(open) = stem.rfind(" (")
        && stem.ends_with(')')
    {
        let inner = &stem[open + 2..stem.len() - 1];
        // «Отчёт (2025)» — это год, а не номер копии.
        if (1..=3).contains(&inner.len()) && inner.chars().all(|c| c.is_ascii_digit()) {
            return &stem[..open];
        }
    }
    stem
}

/// Проверка имени файла по правилам Windows.
pub fn validate_name(name: &str) -> Result<(), String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("Имя не может быть пустым".into());
    }
    if let Some(c) = name.chars().find(|c| r#"<>:"/\|?*"#.contains(*c) || (*c as u32) < 32) {
        let shown = if (c as u32) < 32 { "управляющий символ".to_string() } else { format!("«{c}»") };
        return Err(format!("Имя не может содержать {shown}. Запрещены: \\ / : * ? \" < > |"));
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Err("Имя не может заканчиваться точкой или пробелом".into());
    }
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    const RESERVED: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4",
        "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    if RESERVED.contains(&stem.trim_end()) {
        return Err(format!("«{stem}» — зарезервированное имя Windows"));
    }
    if name.chars().count() > 255 {
        return Err("Слишком длинное имя (больше 255 символов)".into());
    }
    Ok(())
}

/// Раскрывает «~» и переменные окружения вида %USERPROFILE% / $HOME в введённом адресе.
pub fn expand_user_path(input: &str) -> PathBuf {
    let s = input.trim().trim_matches('"');
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        if let Some(end) = after.find('%') {
            let var = &after[..end];
            match std::env::var(var) {
                Ok(v) if !var.is_empty() => out.push_str(&v),
                _ => {
                    out.push('%');
                    out.push_str(var);
                    out.push('%');
                }
            }
            rest = &after[end + 1..];
        } else {
            out.push_str(&rest[start..]);
            rest = "";
        }
    }
    out.push_str(rest);
    if (out == "~" || out.starts_with("~/") || out.starts_with("~\\"))
        && let Some(home) = dirs::home_dir()
    {
        return home.join(out[1..].trim_start_matches(['/', '\\']));
    }
    PathBuf::from(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Прогон производительности: `cargo test --release -- --ignored --nocapture perf_`
    #[test]
    #[ignore]
    fn perf_list_sort_filter_50k() {
        use std::time::Instant;
        let t = tempfile::tempdir().unwrap();
        let n = 50_000;
        for i in 0..n {
            let ext = ["txt", "png", "rs", "pdf", "mp4"][i % 5];
            std::fs::File::create(t.path().join(format!("Файл номер {i} отчёт.{ext}"))).unwrap();
        }
        let t0 = Instant::now();
        let mut v = read_dir_entries(t.path()).unwrap();
        let read = t0.elapsed();
        assert_eq!(v.len(), n);
        let t1 = Instant::now();
        sort_entries(&mut v, SortSpec::default());
        let sort = t1.elapsed();
        let t2 = Instant::now();
        let hits = v.iter().filter(|e| matches_query(&e.name_lc, "номер 4")).count();
        let filter = t2.elapsed();
        let t3 = Instant::now();
        let w = v.iter().filter(|e| matches_query(&e.name_lc, "*отчёт.p?f")).count();
        let wild = t3.elapsed();
        let t4 = Instant::now();
        crate::search::signature(&v);
        let sign = t4.elapsed();
        println!(
            "\n50 000 файлов: чтение {read:?}, сортировка {sort:?}, фильтр {filter:?} ({hits}), шаблон {wild:?} ({w}), сверка {sign:?}"
        );
        assert!(read.as_secs() < 5, "чтение папки слишком медленное: {read:?}");
        assert!(hits > 0 && w == n / 5);
        assert!(sort.as_millis() < 1500, "сортировка слишком медленная: {sort:?}");
    }

    #[test]
    fn categories_and_buckets() {
        assert_eq!(Cat::of(FileKind::Pdf), Cat::Docs);
        assert!(Cat::All.matches(FileKind::Other));
        assert!(!Cat::Images.matches(FileKind::Video));
        let now = SystemTime::now();
        let day = std::time::Duration::from_secs(86_400);
        assert_eq!(date_bucket(Some(now), now), "Сегодня");
        assert_eq!(date_bucket(Some(now - day * 800), now), "Давно");
        assert_eq!(date_bucket(None, now), "Без даты");
        let at = |s: &str| {
            SystemTime::from(chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap().and_local_timezone(chrono::Local).unwrap())
        };
        let now2 = at("2027-01-04 12:00"); // понедельник
        for (d, want) in [
            ("2026-12-31 10:00", "В прошлом месяце"),
            ("2027-01-02 10:00", "Ранее в этом месяце"),
            ("2026-05-01 10:00", "В прошлом году"),
            ("2025-05-01 10:00", "Давно"),
        ] {
            assert_eq!(date_bucket(Some(at(d)), now2), want, "{d}");
        }
        assert_eq!(date_bucket(Some(at("2027-01-04 09:00")), at("2027-05-20 12:00")), "Ранее в этом году");
        assert_eq!(date_bucket(Some(now + day * 3), now), "В будущем");
    }

    #[test]
    fn equal_items_stay_alphabetical() {
        let t = tempfile::tempdir().unwrap();
        for d in ["в", "а", "б"] {
            fs::create_dir(t.path().join(d)).unwrap();
        }
        let mut v = read_dir_entries(t.path()).unwrap();
        for key in [SortKey::Size, SortKey::Kind] {
            for ascending in [true, false] {
                sort_entries(&mut v, SortSpec { key, ascending, ..Default::default() });
                assert_eq!(v.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["а", "б", "в"]);
            }
        }
    }

    #[test]
    fn natural_order() {
        let mut v = vec!["file10", "file2", "file1", "File3", "a", "file02"];
        let mut lc: Vec<String> = v.iter().map(|s| s.to_lowercase()).collect();
        lc.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(lc, ["a", "file1", "file2", "file02", "file3", "file10"]);
        v.clear();
    }

    #[test]
    fn natural_cyrillic_and_big_numbers() {
        assert_eq!(natural_cmp("отчёт 9", "отчёт 10"), Ordering::Less);
        assert_eq!(natural_cmp("x99999999999999999999999", "x100000000000000000000000"), Ordering::Less);
        assert_eq!(natural_cmp("абв", "абв"), Ordering::Equal);
        assert_eq!(natural_cmp("а", "б"), Ordering::Less);
    }

    #[test]
    fn sizes() {
        assert_eq!(format_size(0), "0 Б");
        assert_eq!(format_size(1023), "1023 Б");
        assert_eq!(format_size(1024), "1 КБ");
        assert_eq!(format_size(1536), "1,5 КБ");
        assert_eq!(exact_size(1), "1 байт");
        assert_eq!(exact_size(1536), "1,5 КБ (1\u{202F}536 байт)");
        assert_eq!(format_size(10 * 1024 * 1024 + 512 * 1024), "10,5 МБ");
        assert_eq!(format_size(250 * 1024 * 1024 * 1024), "250 ГБ");
        assert_eq!(format_size(u64::MAX), "16777216 ТБ");
    }

    #[test]
    fn counts_and_plurals() {
        assert_eq!(format_count(1234567), "1\u{202F}234\u{202F}567");
        assert_eq!(plural(1, "элемент", "элемента", "элементов"), "1 элемент");
        assert_eq!(plural(3, "элемент", "элемента", "элементов"), "3 элемента");
        assert_eq!(plural(11, "элемент", "элемента", "элементов"), "11 элементов");
        assert_eq!(plural(21, "элемент", "элемента", "элементов"), "21 элемент");
        assert_eq!(plural(112, "элемент", "элемента", "элементов"), "112 элементов");
    }

    #[test]
    fn wildcards() {
        assert!(wildcard_match("report.pdf", "*.pdf"));
        assert!(wildcard_match("report.pdf", "rep*"));
        assert!(wildcard_match("a1b", "a?b"));
        assert!(!wildcard_match("ab", "a?b"));
        assert!(wildcard_match("anything", "*"));
        assert!(wildcard_match("фото_2024.jpg", "фото*.jpg"));
        assert!(!wildcard_match("photo.png", "*.jpg"));
        assert!(matches_query("my document.docx", "doc"));
        assert!(matches_query("x", ""));
    }

    #[test]
    fn names_validation() {
        assert!(validate_name("Отчёт.docx").is_ok());
        assert!(validate_name("").is_err());
        assert!(validate_name("   ").is_err());
        assert!(validate_name("a:b").is_err());
        assert!(validate_name("a?").is_err());
        assert!(validate_name("name.").is_err());
        assert!(validate_name("CON").is_err());
        assert!(validate_name("con.txt").is_err());
        assert!(validate_name("console.txt").is_ok());
        assert!(validate_name(&"a".repeat(256)).is_err());
    }

    #[test]
    fn sort_toggle() {
        let s = SortSpec::default();
        let s2 = s.toggled(SortKey::Name);
        assert!(!s2.ascending);
        let s3 = s2.toggled(SortKey::Size);
        assert_eq!(s3.key, SortKey::Size);
        assert!(!s3.ascending, "размер по умолчанию — по убыванию");
    }

    #[test]
    fn kinds() {
        assert_eq!(FileKind::from_ext("png"), FileKind::Image);
        assert_eq!(FileKind::from_ext("rs"), FileKind::Code);
        assert_eq!(FileKind::from_ext("unknown"), FileKind::Other);
        assert_eq!(FileKind::Pdf.label("pdf"), "Документ PDF");
        assert_eq!(FileKind::Other.label(""), "Файл");
        assert_eq!(FileKind::Image.label("jpg"), "Изображение JPG");
    }

    #[test]
    fn crumbs_unix_like() {
        let c = breadcrumbs(Path::new("/home/user/docs"));
        let labels: Vec<_> = c.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(labels.last(), Some(&"docs"));
        assert_eq!(c.last().unwrap().1, PathBuf::from("/home/user/docs"));
    }

    #[cfg(windows)]
    #[test]
    fn crumbs_windows() {
        let c = breadcrumbs(Path::new(r"C:\Users\me"));
        let labels: Vec<_> = c.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(labels, ["C:", "Users", "me"]);
        assert_eq!(c[0].1, PathBuf::from(r"C:\"));
    }

    #[test]
    fn counter_strip() {
        assert_eq!(strip_counter("Новая папка (3)"), "Новая папка");
        assert_eq!(strip_counter("Новая папка"), "Новая папка");
        assert_eq!(strip_counter("x (a)"), "x (a)");
        assert_eq!(strip_counter("Отчёт (2025)"), "Отчёт (2025)");
        let t = tempfile::tempdir().unwrap();
        let next = |name: &str, dir: bool| {
            let p = t.path().join(name);
            if dir {
                fs::create_dir(&p).unwrap()
            } else {
                fs::write(&p, "").unwrap()
            }
            unique_path(t.path(), name).file_name().unwrap().to_string_lossy().into_owned()
        };
        assert_eq!(next("Сборка 0.9.8", true), "Сборка 0.9.8 (2)");
        assert_eq!(next("Отчёт (2025).docx", false), "Отчёт (2025) (2).docx");
        assert_eq!(next("a.tar.gz", false), "a (2).tar.gz");
        assert_eq!(next(".gitignore", false), ".gitignore (2)");
        assert_eq!(next("без расширения", false), "без расширения (2)");
    }

    #[test]
    fn expand_env() {
        // SAFETY: тест однопоточный по этой переменной.
        unsafe { std::env::set_var("KOMETA_TEST_VAR", "abc") };
        assert_eq!(expand_user_path("%KOMETA_TEST_VAR%/x"), PathBuf::from("abc/x"));
        assert_eq!(expand_user_path("%NOPE_NOT_SET_1%"), PathBuf::from("%NOPE_NOT_SET_1%"));
        assert_eq!(expand_user_path("\"C:/a b\""), PathBuf::from("C:/a b"));
    }
}

/// Когда файл изменён — фильтр списка и поиска.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum When {
    #[default]
    Any,
    Today,
    Week,
    Month,
    Year,
    Older,
}

impl When {
    pub const LIST: [(When, &'static str); 6] = [
        (When::Any, "Любая дата"),
        (When::Today, "Сегодня"),
        (When::Week, "За неделю"),
        (When::Month, "За месяц"),
        (When::Year, "За год"),
        (When::Older, "Старше года"),
    ];

    fn fits(self, t: Option<SystemTime>, now: chrono::DateTime<chrono::Local>) -> bool {
        if self == When::Any {
            return true;
        }
        let Some(t) = t.map(chrono::DateTime::<chrono::Local>::from) else { return false };
        // Считаем от начала дня: «за неделю» — это семь календарных дней вместе с сегодняшним.
        let days = (now.date_naive() - t.date_naive()).num_days();
        match self {
            When::Any => true,
            When::Today => days <= 0,
            When::Week => days < 7,
            When::Month => days < 31,
            When::Year => days < 366,
            When::Older => days >= 366,
        }
    }
}

/// Размер файла — фильтр списка и поиска.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Big {
    #[default]
    Any,
    Small,
    Medium,
    Large,
    Huge,
    Empty,
}

impl Big {
    pub const LIST: [(Big, &'static str); 6] = [
        (Big::Any, "Любой размер"),
        (Big::Small, "До 1 МБ"),
        (Big::Medium, "1–100 МБ"),
        (Big::Large, "100 МБ – 1 ГБ"),
        (Big::Huge, "Больше 1 ГБ"),
        (Big::Empty, "Пустые"),
    ];

    fn fits(self, size: u64) -> bool {
        const MB: u64 = 1 << 20;
        match self {
            Big::Any => true,
            Big::Empty => size == 0,
            Big::Small => size > 0 && size < MB,
            Big::Medium => (MB..100 * MB).contains(&size),
            Big::Large => (100 * MB..1024 * MB).contains(&size),
            Big::Huge => size >= 1024 * MB,
        }
    }
}

/// Условия, которые добавляются к тексту в строке поиска.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Want {
    pub when: When,
    pub big: Big,
    /// Искать и внутри файлов, а не только в именах.
    pub inside: bool,
}

impl Want {
    /// Задано ли то, что сужает список.
    pub fn narrows(&self) -> bool {
        self.when != When::Any || self.big != Big::Any
    }

    /// У папок размера нет, поэтому при отборе по размеру их не показываем.
    pub fn fits(&self, e: &Entry, now: chrono::DateTime<chrono::Local>) -> bool {
        self.when.fits(e.modified, now) && (self.big == Big::Any || (!e.is_dir && self.big.fits(e.size)))
    }
}

#[cfg(test)]
mod want_tests {
    use super::*;

    #[test]
    fn date_and_size() {
        let t = tempfile::tempdir().unwrap();
        fs::write(t.path().join("a"), "12").unwrap();
        fs::create_dir(t.path().join("d")).unwrap();
        let now = chrono::Local::now();
        let mut a = Entry::from_path(&t.path().join("a")).unwrap();
        let d = Entry::from_path(&t.path().join("d")).unwrap();
        let w = |when, big| Want { when, big, inside: false };
        assert!(w(When::Today, Big::Small).fits(&a, now) && !w(When::Older, Big::Any).fits(&a, now));
        assert!(w(When::Today, Big::Any).fits(&d, now) && !w(When::Any, Big::Small).fits(&d, now));
        let day = std::time::Duration::from_secs(86_400);
        a.modified = Some(SystemTime::now() - day * 10);
        let hits: Vec<_> = When::LIST.iter().filter(|x| w(x.0, Big::Any).fits(&a, now)).map(|x| x.0).collect();
        assert_eq!(hits, [When::Any, When::Month, When::Year]);
        for (size, want) in [(0, Big::Empty), (5, Big::Small), (1 << 20, Big::Medium), (200 << 20, Big::Large), (3 << 30, Big::Huge)] {
            a.size = size;
            let hits: Vec<_> = Big::LIST.iter().filter(|x| w(When::Any, x.0).fits(&a, now)).map(|x| x.0).collect();
            assert_eq!(hits, [Big::Any, want]);
        }
        assert!(!Want { inside: true, ..Default::default() }.narrows());
    }
}
