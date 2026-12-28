//! Личный вид Kometa: цвета, фон, шрифт, плотность, скругления, панели.
//! Всё лежит в одной структуре — её можно сохранить в файл и отдать другу.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Interface {
    #[default]
    Personal,
    Fluent,
    Minimal,
    Pro,
}
impl Interface {
    pub const MODES: [Self; 3] = [Self::Fluent, Self::Minimal, Self::Pro];
    pub fn label(self) -> (&'static str, &'static str) {
        match self {
            Self::Personal => ("Мой стиль", "Прежний вид"),
            Self::Fluent => ("Fluent", "Крупные папки"),
            Self::Minimal => ("Minimal", "Плотный список"),
            Self::Pro => ("Strizh Pro", "Файлы и фильтры"),
        }
    }
    pub fn initial(self) -> Look {
        let mut l = Look { interface: self, ..Look::default() };
        match self {
            Self::Personal => (),
            Self::Fluent => {
                l.dark = "Полночь".into();
                l.light = "Небо".into();
                l.accent = Accent::Custom([0x29, 0x82, 0xe6]);
                l.round = 1.25;
            }
            Self::Minimal => {
                l.round = 0.4;
                l.density = Density::Compact;
                l.accent = Accent::Custom([0x10, 0x98, 0x87]);
                l.hidden = ["chips", "cards", "counts", "greet", "tips"].map(String::from).to_vec();
            }
            Self::Pro => {
                l.light = "Туман".into();
                l.accent = Accent::Custom([0xee, 0x97, 0x28]);
                l.folder = Some([0xf2, 0xae, 0x42]);
                l.round = 0.8;
                l.hidden.push("cards".into());
            }
        }
        l
    }
}
pub type Rgb = [u8; 3];

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub enum Accent {
    /// Сумеречный — цвет знака.
    #[default]
    Own,
    /// Цвет из «Параметры → Персонализация» Windows.
    System,
    Custom(Rgb),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Density {
    Compact,
    #[default]
    Normal,
    Roomy,
}

impl Density {
    pub fn row_h(self) -> f32 {
        match self {
            Density::Compact => 30.0,
            Density::Normal => 44.0,
            Density::Roomy => 54.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    pub interface: Interface,
    /// Оттенок поверхностей тёмной и светлой темы (названия из `DARK` и `LIGHT`).
    pub dark: String,
    pub light: String,
    /// Свой оттенок — для схемы «Свой».
    pub tint: Rgb,
    pub accent: Accent,
    /// Картинка на фоне.
    pub picture: Option<PathBuf>,
    /// Насколько картинка приглушена: 0 — видна полностью, 1 — не видна.
    pub dim: f32,
    pub blur: bool,
    /// Картинка под всем окном, а не только под списком файлов.
    pub under_all: bool,
    /// Имя шрифта из `FONTS`, путь к своему файлу шрифта или пусто — Segoe UI.
    pub font: String,
    /// Множитель скруглений: 0 — прямые углы.
    pub round: f32,
    pub density: Density,
    /// Размер плиток относительно обычного.
    pub tile: f32,
    pub folder: Option<Rgb>,
    /// Скрытые части интерфейса (ключи из `PARTS`).
    pub hidden: Vec<String>,
}

impl Default for Look {
    fn default() -> Self {
        Look {
            interface: Interface::Personal,
            dark: "Графит".into(),
            light: "Снег".into(),
            tint: [40, 60, 110],
            accent: Accent::Own,
            picture: None,
            dim: 0.72,
            blur: false,
            under_all: false,
            font: String::new(),
            round: 1.0,
            density: Density::Normal,
            tile: 1.0,
            folder: None,
            hidden: Vec::new(),
        }
    }
}

pub const OWN_TINT: &str = "Свой";

/// Тёмные схемы: название и цвет области списка — остальные поверхности выводятся из него.
pub const DARK: &[(&str, Rgb)] = &[
    ("Графит", [0x14, 0x14, 0x17]),
    ("Чёрный", [0x00, 0x00, 0x00]),
    ("Полночь", [0x0E, 0x13, 0x21]),
    ("Океан", [0x0B, 0x18, 0x1C]),
    ("Лес", [0x0F, 0x18, 0x13]),
    ("Слива", [0x19, 0x11, 0x1E]),
    ("Кофе", [0x1B, 0x15, 0x11]),
];

pub const LIGHT: &[(&str, Rgb)] = &[
    ("Снег", [0xFF, 0xFF, 0xFF]),
    ("Туман", [0xF1, 0xF2, 0xF5]),
    ("Бумага", [0xFC, 0xF8, 0xEF]),
    ("Небо", [0xF3, 0xF8, 0xFF]),
    ("Мята", [0xF1, 0xFA, 0xF5]),
    ("Роза", [0xFF, 0xF4, 0xF7]),
    ("Лаванда", [0xF7, 0xF4, 0xFF]),
];

pub const ACCENTS: &[(&str, Rgb)] = &[
    ("Синий", [0x3B, 0x82, 0xF6]),
    ("Бирюзовый", [0x14, 0xB8, 0xA6]),
    ("Зелёный", [0x22, 0xC5, 0x5E]),
    ("Лайм", [0x9B, 0xD5, 0x2A]),
    ("Жёлтый", [0xEA, 0xB3, 0x08]),
    ("Оранжевый", [0xF9, 0x73, 0x16]),
    ("Красный", [0xEF, 0x44, 0x44]),
    ("Розовый", [0xEC, 0x48, 0x99]),
    ("Фиолетовый", [0x8B, 0x5C, 0xF6]),
    ("Серый", [0x9C, 0xA3, 0xAF]),
];

/// Шрифты Windows: название и файлы (обычный, полужирный).
pub const FONTS: &[(&str, &str, &str)] = &[
    ("Bahnschrift", "bahnschrift.ttf", "bahnschrift.ttf"),
    ("Calibri", "calibri.ttf", "calibrib.ttf"),
    ("Verdana", "verdana.ttf", "verdanab.ttf"),
    ("Trebuchet MS", "trebuc.ttf", "trebucbd.ttf"),
    ("Georgia", "georgia.ttf", "georgiab.ttf"),
    ("Cascadia Mono", "CascadiaMono.ttf", "CascadiaMono.ttf"),
    ("Consolas", "consola.ttf", "consolab.ttf"),
    ("Comic Sans MS", "comic.ttf", "comicbd.ttf"),
];

/// Части интерфейса, которые можно убрать: ключ, название, пояснение.
pub const PARTS: &[(&str, &str, &str)] = &[
    ("side", "Боковая панель", "Ctrl+B"),
    ("chips", "Фильтры по типам", "«Все», «Папки», «Документы» над списком"),
    ("bar", "Плашка действий", "Появляется снизу, когда выбраны файлы"),
    ("status", "Строка состояния", ""),
    ("counts", "Число элементов в боковой панели", ""),
    ("tips", "Подсказки при наведении на файлы", ""),
    ("cards", "Карточки папок в таблице", ""),
    ("greet", "Приветствие на Главной", ""),
    ("quick", "Карточки недавних папок на Главной", ""),
    ("recent", "Недавние файлы на Главной", ""),
    ("disks", "Хранилище на Главной", ""),
    ("acts", "Последние действия на Главной", ""),
];

/// Готовые стили: название, тёмная ли тема (None — оставить как есть) и сам вид.
pub fn presets() -> Vec<(&'static str, Option<bool>, Look)> {
    let d = Look::default;
    vec![
        ("Стриж", None, d()),
        (
            "Полночь",
            Some(true),
            Look { dark: "Полночь".into(), accent: Accent::Custom([0x8B, 0x5C, 0xF6]), folder: Some([0x7C, 0x8C, 0xF8]), ..d() },
        ),
        (
            "Неон",
            Some(true),
            Look {
                dark: "Чёрный".into(), accent: Accent::Custom([0xF0, 0x3E, 0xC0]), folder: Some([0x22, 0xD3, 0xEE]), round: 1.4, ..d()
            },
        ),
        (
            "Терминал",
            Some(true),
            Look {
                dark: "Чёрный".into(),
                accent: Accent::Custom([0x22, 0xC5, 0x5E]),
                folder: Some([0x22, 0xC5, 0x5E]),
                font: "Cascadia Mono".into(),
                round: 0.0,
                density: Density::Compact,
                ..d()
            },
        ),
        (
            "Лес",
            Some(true),
            Look { dark: "Лес".into(), accent: Accent::Custom([0x9B, 0xD5, 0x2A]), folder: Some([0x6F, 0xB0, 0x5A]), ..d() },
        ),
        (
            "Кофе",
            Some(true),
            Look { dark: "Кофе".into(), accent: Accent::Custom([0xF9, 0x73, 0x16]), folder: Some([0xC8, 0x8A, 0x4A]), ..d() },
        ),
        (
            "Бумага",
            Some(false),
            Look { light: "Бумага".into(), accent: Accent::Custom([0xB4, 0x53, 0x09]), font: "Georgia".into(), round: 0.6, ..d() },
        ),
        (
            "Зефир",
            Some(false),
            Look {
                light: "Роза".into(), accent: Accent::Custom([0xEC, 0x48, 0x99]), folder: Some([0xF7, 0x9A, 0xBF]), round: 1.6, ..d()
            },
        ),
        (
            "Рабочий",
            Some(false),
            Look {
                light: "Туман".into(),
                density: Density::Compact,
                round: 0.5,
                hidden: ["cards", "greet"].map(String::from).to_vec(),
                ..d()
            },
        ),
    ]
}

impl Look {
    pub fn shown(&self, part: &str) -> bool {
        !self.hidden.iter().any(|h| h == part)
    }

    pub fn toggle(&mut self, part: &str) {
        if self.shown(part) { self.hidden.push(part.to_string()) } else { self.hidden.retain(|h| h != part) }
    }

    /// Основной цвет области списка.
    pub fn base(&self, dark: bool) -> Rgb {
        let (name, list) = if dark { (&self.dark, DARK) } else { (&self.light, LIGHT) };
        if name == OWN_TINT {
            let (to, k) = if dark { (10.0, 0.80) } else { (255.0, 0.90) };
            return self.tint.map(|c| (c as f32 * (1.0 - k) + to * k) as u8);
        }
        list.iter().find(|l| l.0 == name).map_or(list[0].1, |l| l.1)
    }

    /// Приводит значения из чужого файла к допустимым.
    fn sane(mut self) -> Look {
        let fix = |v: f32, a: f32, b: f32, d: f32| if v.is_finite() { v.clamp(a, b) } else { d };
        self.dim = fix(self.dim, 0.0, 1.0, 0.7);
        self.round = fix(self.round, 0.0, 2.0, 1.0);
        self.tile = fix(self.tile, 0.6, 3.0, 1.0);
        self.hidden.retain(|h| PARTS.iter().any(|p| p.0 == h));
        // Шрифт по пути из чужого файла не берём: его у нас нет.
        if !self.font.is_empty() && !FONTS.iter().any(|f| f.0 == self.font) {
            self.font.clear();
        }
        self
    }
}

/// Личный вид отдельной папки.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FolderLook {
    pub path: PathBuf,
    pub color: Option<Rgb>,
    pub mark: Option<char>,
}

pub const FOLDER_COLORS: &[(&str, Rgb)] = &[
    ("Жёлтый", [0xFF, 0xC8, 0x3D]),
    ("Оранжевый", [0xFB, 0x92, 0x3C]),
    ("Красный", [0xF8, 0x71, 0x71]),
    ("Розовый", [0xF4, 0x72, 0xB6]),
    ("Фиолетовый", [0xA7, 0x8B, 0xFA]),
    ("Синий", [0x60, 0xA5, 0xFA]),
    ("Голубой", [0x38, 0xCB, 0xE8]),
    ("Зелёный", [0x4A, 0xDE, 0x80]),
    ("Коричневый", [0xC8, 0x9B, 0x6C]),
    ("Серый", [0xA8, 0xB0, 0xBC]),
];

/// Значки для папок (символы шрифта значков Windows).
pub const MARKS: &[(char, &str)] = &[
    ('\u{E734}', "Звезда"),
    ('\u{EB51}', "Сердце"),
    ('\u{E7FC}', "Игры"),
    ('\u{E821}', "Работа"),
    ('\u{E7BE}', "Учёба"),
    ('\u{E8D6}', "Музыка"),
    ('\u{E722}', "Фото"),
    ('\u{E714}', "Видео"),
    ('\u{E943}', "Код"),
    ('\u{E8F1}', "Книги"),
    ('\u{E80F}', "Дом"),
    ('\u{E72E}', "Личное"),
    ('\u{E716}', "Люди"),
    ('\u{E787}', "Календарь"),
    ('\u{E774}', "Интернет"),
    ('\u{E896}', "Загрузки"),
];

pub const EXT: &str = "strizhstyle";
/// Стили, сохранённые до смены имени, тоже открываются.
pub const OLD_EXT: &str = "kometastyle";
const MAX_PICTURE: u64 = 40 << 20;

#[derive(Serialize, Deserialize)]
struct Saved {
    look: Look,
    /// Для какой темы сделан стиль.
    dark: bool,
}

/// Сохраняет стиль в файл вместе с картинкой — это обычный ZIP.
pub fn export(look: &Look, dark: bool, to: &Path) -> Result<(), String> {
    let e = |e: std::io::Error| crate::ops::humanize_io(&e);
    let z = |e: zip::result::ZipError| e.to_string();
    let mut w = zip::ZipWriter::new(std::fs::File::create(to).map_err(e)?);
    let opt = zip::write::SimpleFileOptions::default();
    let mut look = look.clone();
    let picture = look.picture.take();
    if let Some(p) = picture.filter(|p| std::fs::metadata(p).is_ok_and(|m| m.len() <= MAX_PICTURE)) {
        w.start_file("picture", opt).map_err(z)?;
        w.write_all(&std::fs::read(&p).map_err(e)?).map_err(e)?;
    }
    if !FONTS.iter().any(|f| f.0 == look.font) {
        look.font.clear();
    }
    w.start_file("style.json", opt).map_err(z)?;
    w.write_all(serde_json::to_string_pretty(&Saved { look, dark }).map_err(|e| e.to_string())?.as_bytes()).map_err(e)?;
    w.finish().map_err(z)?;
    Ok(())
}

/// Читает стиль; картинку кладёт в `store`.
pub fn import(from: &Path, store: &Path) -> Result<(Look, bool), String> {
    let bad = || "Это не стиль Стрижа или файл повреждён".to_string();
    let f = std::fs::File::open(from).map_err(|e| crate::ops::humanize_io(&e))?;
    let mut z = zip::ZipArchive::new(f).map_err(|_| bad())?;
    let mut text = String::new();
    z.by_name("style.json").map_err(|_| bad())?.take(1 << 20).read_to_string(&mut text).map_err(|_| bad())?;
    let s: Saved = serde_json::from_str(&text).map_err(|_| bad())?;
    let mut look = s.look.sane();
    look.picture = None;
    if let Ok(p) = z.by_name("picture") {
        let mut b = Vec::new();
        p.take(MAX_PICTURE + 1).read_to_end(&mut b).map_err(|_| bad())?;
        // Кладём к себе только то, что действительно картинка.
        if b.len() as u64 <= MAX_PICTURE
            && let Ok(kind) = image::guess_format(&b)
        {
            std::fs::create_dir_all(store).map_err(|e| crate::ops::humanize_io(&e))?;
            let stem: String = from
                .file_stem()
                .map(|s| s.to_string_lossy().chars().filter(|c| c.is_alphanumeric()).take(40).collect())
                .unwrap_or_default();
            let to = store.join(format!("{stem}.{}", kind.extensions_str().first().unwrap_or(&"img")));
            std::fs::write(&to, b).map_err(|e| crate::ops::humanize_io(&e))?;
            look.picture = Some(to);
        }
    }
    Ok((look, s.dark))
}

/// Готовит фоновую картинку: уменьшает до размера экрана и при желании размывает.
pub fn load_picture(p: &Path, blur: bool) -> Option<image::RgbaImage> {
    if std::fs::metadata(p).ok()?.len() > 80 << 20 {
        return None;
    }
    let mut r = image::ImageReader::open(p).ok()?.with_guessed_format().ok()?;
    let mut lim = image::Limits::default();
    lim.max_alloc = Some(600 << 20);
    r.limits(lim);
    let i = r.decode().ok()?;
    if blur {
        // Размытие по уменьшенной копии: разницы не видно, а считается мгновенно.
        let s = i.thumbnail(480, 480);
        return Some(image::imageops::fast_blur(&s.to_rgba8(), 6.0));
    }
    Some(if i.width() > 2560 || i.height() > 2560 { i.thumbnail(2560, 2560) } else { i }.to_rgba8())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn style_file_roundtrip() {
        let t = tempfile::tempdir().unwrap();
        let pic = t.path().join("фон.png");
        image::RgbaImage::new(8, 8).save(&pic).unwrap();
        let look = Look { dark: "Лес".into(), round: 0.5, picture: Some(pic), hidden: vec!["chips".into()], ..Default::default() };
        let f = t.path().join("Мой стиль.kometastyle");
        export(&look, true, &f).unwrap();
        let (got, dark) = import(&f, &t.path().join("store")).unwrap();
        assert!(dark);
        assert!(got.picture.as_ref().is_some_and(|p| p.starts_with(t.path().join("store")) && p.is_file()));
        assert_eq!(Look { picture: None, ..got }, Look { picture: None, ..look });
    }

    #[test]
    fn foreign_style_is_checked() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("x.kometastyle");
        std::fs::write(&f, b"junk").unwrap();
        assert!(import(&f, t.path()).is_err());
        let l =
            Look {
                round: 99.0, tile: f32::NAN, font: r"\\server\x.ttf".into(), hidden: vec!["нет такого".into()], ..Default::default()
            }
            .sane();
        assert_eq!((l.round, l.tile, l.font.as_str(), l.hidden.len()), (2.0, 1.0, "", 0));
    }

    #[test]
    fn presets_use_known_names() {
        for (n, _, l) in presets() {
            assert!(DARK.iter().any(|d| d.0 == l.dark) && LIGHT.iter().any(|d| d.0 == l.light), "{n}");
            assert!(l.font.is_empty() || FONTS.iter().any(|f| f.0 == l.font), "{n}");
            assert_eq!(l.clone().sane(), l, "{n}");
        }
    }
}
