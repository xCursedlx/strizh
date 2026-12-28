//! Свои сочетания клавиш. Нажатие своего сочетания превращается в обычное для этой команды,
//! поэтому остальной код о переназначении ничего не знает.

use std::collections::BTreeMap;

use eframe::egui::{Event, Key, Modifiers};

/// Команды, которым можно назначить клавиши: ключ, название, обычное сочетание.
pub const COMMANDS: &[(&str, &str, &str)] = &[
    ("palette", "Команды и переход к папкам", "Ctrl+K"),
    ("address", "Ввести путь", "Ctrl+L"),
    ("search", "Поиск", "Ctrl+F"),
    ("history", "История", "Ctrl+Shift+H"),
    ("back", "Назад", "Alt+ArrowLeft"),
    ("forward", "Вперёд", "Alt+ArrowRight"),
    ("up", "Вверх", "Alt+ArrowUp"),
    ("refresh", "Обновить", "F5"),
    ("tab-new", "Новая вкладка", "Ctrl+T"),
    ("tab-close", "Закрыть вкладку", "Ctrl+W"),
    ("tab-reopen", "Вернуть закрытую вкладку", "Ctrl+Shift+T"),
    ("folder", "Создать папку", "Ctrl+Shift+N"),
    ("rename", "Переименовать", "F2"),
    ("copy", "Копировать", "Ctrl+C"),
    ("cut", "Вырезать", "Ctrl+X"),
    ("paste", "Вставить", "Ctrl+V"),
    ("duplicate", "Дублировать", "Ctrl+D"),
    ("trash", "Удалить в корзину", "Delete"),
    ("undo", "Отменить", "Ctrl+Z"),
    ("all", "Выделить всё", "Ctrl+A"),
    ("path", "Копировать путь", "Ctrl+Shift+C"),
    ("look", "Быстрый просмотр", "Space"),
    ("props", "Свойства", "Alt+Enter"),
    ("hidden", "Скрытые файлы", "Ctrl+H"),
    ("side", "Боковая панель", "Ctrl+B"),
    ("preview", "Панель сведений", "Alt+P"),
    ("view-huge", "Вид: огромные значки", "Ctrl+Shift+1"),
    ("tiles", "Вид: крупные значки", "Ctrl+Shift+2"),
    ("view-normal", "Вид: обычные значки", "Ctrl+Shift+3"),
    ("view-small", "Вид: мелкие значки", "Ctrl+Shift+4"),
    ("view-list", "Вид: список", "Ctrl+Shift+5"),
    ("table", "Вид: таблица", "Ctrl+Shift+6"),
    ("view-cards", "Вид: плитка", "Ctrl+Shift+7"),
    ("view-gallery", "Вид: галерея", "Ctrl+Shift+8"),
    ("redo", "Повторить отменённое", "Ctrl+Y"),
    ("window", "Новое окно", "Ctrl+N"),
    ("panes", "Две панели", "F8"),
    ("pane-next", "Перейти в соседнюю панель", "F6"),
    ("shelf", "Положить на полку", "Ctrl+Q"),
];

/// Сами Ctrl, Shift и Alt — ещё не сочетание.
pub fn is_modifier(k: Key) -> bool {
    let n = format!("{k:?}");
    ["Control", "Ctrl", "Shift", "Alt", "Super", "Meta"].iter().any(|m| n.starts_with(m))
}

pub type Map = BTreeMap<String, String>;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Combo {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub key: Key,
}

impl Combo {
    pub fn parse(s: &str) -> Option<Combo> {
        let mut c = Combo { ctrl: false, shift: false, alt: false, key: Key::A };
        let mut parts = s.split('+').peekable();
        while let Some(p) = parts.next() {
            if parts.peek().is_none() {
                c.key = Key::from_name(p).or_else(|| Key::ALL.iter().copied().find(|k| format!("{k:?}") == p))?;
                return Some(c);
            }
            match p {
                "Ctrl" => c.ctrl = true,
                "Shift" => c.shift = true,
                "Alt" => c.alt = true,
                _ => return None,
            }
        }
        None
    }

    pub fn of(key: Key, m: Modifiers) -> Combo {
        Combo { ctrl: m.ctrl || m.command, shift: m.shift, alt: m.alt, key }
    }

    pub fn save(self) -> String {
        let mut s = String::new();
        for (on, n) in [(self.ctrl, "Ctrl+"), (self.shift, "Shift+"), (self.alt, "Alt+")] {
            if on {
                s += n;
            }
        }
        s + &format!("{:?}", self.key)
    }

    /// Как показать человеку: «Alt+←».
    pub fn show(self) -> String {
        let s = self.save();
        let (head, key) = s.rsplit_once('+').map_or(("", s.as_str()), |(a, b)| (a, b));
        let key = match key {
            "ArrowLeft" => "←",
            "ArrowRight" => "→",
            "ArrowUp" => "↑",
            "ArrowDown" => "↓",
            "Space" => "Пробел",
            "Delete" => "Del",
            "Escape" => "Esc",
            k => k.strip_prefix("Num").unwrap_or(k),
        };
        if head.is_empty() { key.to_string() } else { format!("{head}+{key}") }
    }

    fn mods(self) -> Modifiers {
        Modifiers { alt: self.alt, ctrl: self.ctrl, shift: self.shift, mac_cmd: false, command: self.ctrl }
    }

    /// Без Ctrl и Alt клавиша печатает текст — такое сочетание в поле ввода не трогаем.
    fn types_text(self) -> bool {
        !self.ctrl && !self.alt && !format!("{:?}", self.key).trim_start_matches('F').chars().all(|c| c.is_ascii_digit())
    }

    /// Можно ли назначить: одиночные буквы заняты поиском файла по имени.
    pub fn allowed(self) -> bool {
        !matches!(self.key, Key::Escape | Key::Tab | Key::Enter if !self.ctrl && !self.alt)
            && (self.ctrl || self.alt || !self.types_text() || matches!(self.key, Key::Delete | Key::Insert | Key::Space | Key::Backspace))
    }
}

/// Подписи в меню: обычное сочетание → личное.
static SHOWN: std::sync::RwLock<BTreeMap<String, String>> = std::sync::RwLock::new(BTreeMap::new());

pub fn publish(map: &Map) {
    let v = COMMANDS
        .iter()
        .filter(|c| map.contains_key(c.0))
        .filter_map(|c| Some((Combo::parse(c.2)?.show(), current(map, c.0)?.show())))
        .collect();
    if let Ok(mut s) = SHOWN.write() {
        *s = v;
    }
}

pub fn label(default: &str) -> String {
    SHOWN.read().ok().and_then(|s| s.get(default).cloned()).unwrap_or_else(|| default.to_string())
}

pub fn current(map: &Map, id: &str) -> Option<Combo> {
    let def = COMMANDS.iter().find(|c| c.0 == id)?.2;
    map.get(id).and_then(|s| Combo::parse(s)).or_else(|| Combo::parse(def))
}

/// Команда, у которой уже есть это сочетание.
pub fn owner(map: &Map, c: Combo, except: &str) -> Option<&'static str> {
    COMMANDS.iter().find(|x| x.0 != except && current(map, x.0) == Some(c)).map(|x| x.1)
}

/// Подменяет нажатия согласно личным сочетаниям.
pub fn remap(events: &mut Vec<Event>, map: &Map, typing: bool) {
    if map.is_empty() {
        return;
    }
    let pairs: Vec<(Combo, Combo)> = COMMANDS
        .iter()
        .filter_map(|c| {
            let def = Combo::parse(c.2)?;
            let own = Combo::parse(map.get(c.0)?)?;
            (own != def).then_some((own, def))
        })
        .collect();
    events.retain_mut(|e| {
        let Event::Key { key, physical_key, modifiers, .. } = e else { return true };
        let hit = |c: Combo| (*key == c.key || *physical_key == Some(c.key)) && Combo::of(c.key, *modifiers) == c;
        if let Some((_, def)) = pairs.iter().find(|p| hit(p.0) && !(typing && p.0.types_text())) {
            *key = def.key;
            *physical_key = Some(def.key);
            *modifiers = def.mods();
            return true;
        }
        // Прежнее сочетание больше ничего не делает (в поле ввода оно остаётся обычным).
        typing || !pairs.iter().any(|p| hit(p.1))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(s: &str) -> Event {
        let c = Combo::parse(s).unwrap();
        Event::Key { key: c.key, physical_key: Some(c.key), pressed: true, repeat: false, modifiers: c.mods() }
    }

    #[test]
    fn defaults_are_valid_and_unique() {
        let m = Map::new();
        for c in COMMANDS {
            let k = Combo::parse(c.2).unwrap_or_else(|| panic!("{}", c.2));
            assert_eq!(Combo::parse(&k.save()), Some(k));
            assert!(k.allowed(), "{}", c.2);
            assert_eq!(owner(&m, k, c.0), None, "{}", c.2);
        }
        assert_eq!(Combo::parse("Alt+ArrowLeft").unwrap().show(), "Alt+←");
        assert_eq!(Combo::parse("Ctrl+Shift+1").unwrap().show(), "Ctrl+Shift+1");
        assert!(!Combo::parse("A").unwrap().allowed());
        assert!(Combo::parse("F9").unwrap().allowed());
    }

    #[test]
    fn remaps_and_frees_old() {
        let m = Map::from([("refresh".to_string(), "Ctrl+J".to_string())]);
        let mut e = vec![press("Ctrl+J"), press("F5"), press("Ctrl+K")];
        remap(&mut e, &m, false);
        assert_eq!(e, [press("F5"), press("Ctrl+K")]);
        // Обмен двух сочетаний.
        let m = Map::from([("copy".to_string(), "Ctrl+X".to_string()), ("cut".to_string(), "Ctrl+C".to_string())]);
        let mut e = vec![press("Ctrl+C"), press("Ctrl+X")];
        remap(&mut e, &m, false);
        assert_eq!(e, [press("Ctrl+X"), press("Ctrl+C")]);
        // В поле ввода прежнее сочетание работает как обычно.
        let mut e = vec![press("Ctrl+C")];
        remap(&mut e, &Map::from([("copy".to_string(), "F9".to_string())]), true);
        assert_eq!(e.len(), 1);
    }
}
