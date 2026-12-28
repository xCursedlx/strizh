//! Пункты других программ (7-Zip, WinRAR, VS Code, антивирус…) в меню Kometa.
//!
//! Расширения оболочки Windows — чужие библиотеки, и любая из них может зависнуть или упасть.
//! Поэтому загружает их отдельный процесс (эта же программа с ключом `--shell-menu`): он присылает
//! список пунктов, а Kometa рисует их в своём стиле. Выбранный пункт выполняет он же.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin};
use std::sync::mpsc::Sender;
use std::time::Duration;

use crate::search::{Msg, Wake};

pub const FLAG: &str = "--shell-menu";
const TIMEOUT: Duration = Duration::from_secs(12);
/// С этого номера идут программы из «Открыть с помощью».
#[cfg_attr(not(windows), allow(dead_code))]
const APP_ID: u32 = 0x1_0000;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Item {
    pub depth: u8,
    pub id: u32,
    pub text: String,
    pub enabled: bool,
    pub checked: bool,
    pub submenu: bool,
    pub separator: bool,
    /// Ширина, высота, пиксели (предумноженная альфа).
    pub icon: Option<(usize, usize, Vec<u8>)>,
}

impl Item {
    fn encode(&self) -> String {
        let mut flags = String::from("-");
        for (on, c) in [(self.enabled, 'e'), (self.checked, 'c'), (self.submenu, 's'), (self.separator, 'l')] {
            if on {
                flags.push(c);
            }
        }
        let icon = match &self.icon {
            Some((w, h, px)) => {
                let mut s = format!("{w}x{h}:");
                for b in px {
                    s.push(char::from_digit((b >> 4) as u32, 16).unwrap());
                    s.push(char::from_digit((b & 15) as u32, 16).unwrap());
                }
                s
            }
            None => "-".into(),
        };
        let text: String = self.text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
        format!("{}\t{}\t{flags}\t{icon}\t{text}", self.depth, self.id)
    }

    fn decode(line: &str) -> Option<Item> {
        let mut p = line.splitn(5, '\t');
        let (depth, id, flags, icon, text) = (p.next()?, p.next()?, p.next()?, p.next()?, p.next()?);
        let has = |c| flags.contains(c);
        let icon = icon.split_once(':').and_then(|(size, hex)| {
            let (w, h) = size.split_once('x')?;
            let (w, h): (usize, usize) = (w.parse().ok()?, h.parse().ok()?);
            if w == 0 || h == 0 || w > 256 || h > 256 || hex.len() != w * h * 8 || !hex.is_ascii() {
                return None;
            }
            let px = (0..w * h * 4).map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()).collect::<Option<Vec<u8>>>()?;
            Some((w, h, px))
        });
        Some(Item {
            depth: depth.parse().ok()?,
            id: id.parse().ok()?,
            text: text.to_string(),
            enabled: has('e'),
            checked: has('c'),
            submenu: has('s'),
            separator: has('l'),
            icon,
        })
    }
}

/// Убирает лишние разделители и пустые подменю.
fn tidy(items: Vec<Item>) -> Vec<Item> {
    let mut out: Vec<Item> = Vec::new();
    let mut i = items.into_iter().peekable();
    while let Some(x) = i.next() {
        if x.submenu && i.peek().is_none_or(|n| n.depth <= x.depth) {
            continue;
        }
        if x.separator && out.last().is_none_or(|p| p.separator || p.depth < x.depth) {
            continue;
        }
        // Разделитель в конце своего уровня.
        while out.last().is_some_and(|p| p.separator && p.depth > x.depth) {
            out.pop();
        }
        out.push(x);
    }
    while out.last().is_some_and(|p| p.separator) {
        out.pop();
    }
    out
}

/// Запущенный помощник. Пока он жив, пункт можно выполнить; при удалении процесс завершается.
pub struct Helper {
    pub targets: Vec<PathBuf>,
    pub serial: u64,
    pub apps: Option<Vec<Item>>,
    pub items: Option<Vec<Item>>,
    stdin: Option<ChildStdin>,
    #[cfg_attr(not(windows), allow(dead_code))]
    pid: u32,
}

/// Что прислал помощник.
pub enum Reply {
    Apps(Vec<Item>),
    Items(Vec<Item>),
}

pub fn start(targets: Vec<PathBuf>, serial: u64, tx: Sender<Msg>, wake: Wake) -> Result<Helper, String> {
    use std::process::Stdio;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut cmd = std::process::Command::new(exe);
    cmd.arg(FLAG).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child: Child = cmd.spawn().map_err(|e| e.to_string())?;
    let pid = child.id();
    let mut stdin = child.stdin.take().ok_or("stdin")?;
    let out = child.stdout.take().ok_or("stdout")?;
    let mut list = String::new();
    for t in &targets {
        list += &t.to_string_lossy();
        list.push('\n');
    }
    list.push('\n');
    let _ = stdin.write_all(list.as_bytes());
    let _ = stdin.flush();
    let (dtx, drx) = std::sync::mpsc::channel::<()>();
    let (tx2, wake2) = (tx.clone(), wake.clone());
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
            let reply = match line.as_str() {
                "APPS" => Reply::Apps(std::mem::take(&mut buf)),
                "END" => Reply::Items(tidy(std::mem::take(&mut buf))),
                l => {
                    buf.extend(Item::decode(l));
                    continue;
                }
            };
            let end = matches!(reply, Reply::Items(_));
            let _ = tx2.send(Msg::Shell { serial, reply });
            wake2();
            if end {
                let _ = dtx.send(());
                return;
            }
        }
    });
    // Сторож: нет ответа вовремя или процесс упал — показываем, что пунктов нет.
    std::thread::spawn(move || {
        if drx.recv_timeout(TIMEOUT).is_err() {
            let _ = child.kill();
            crate::log::write("Меню Windows: расширение не ответило или завершилось с ошибкой");
            for reply in [Reply::Apps(Vec::new()), Reply::Items(Vec::new())] {
                let _ = tx.send(Msg::Shell { serial, reply });
            }
            wake();
        }
        let _ = child.wait();
    });
    Ok(Helper { targets, serial, apps: None, items: None, stdin: Some(stdin), pid })
}

impl Helper {
    pub fn accept(&mut self, r: Reply) {
        match r {
            Reply::Apps(v) if self.apps.is_none() => self.apps = Some(v),
            Reply::Items(v) if self.items.is_none() => {
                self.apps.get_or_insert_default();
                self.items = Some(v);
            }
            _ => {}
        }
    }

    /// Выполняет пункт. Помощник сам завершится, когда закроются окна, которые он открыл.
    pub fn invoke(mut self, id: u32) -> Result<(), String> {
        #[cfg(windows)]
        unsafe {
            // Иначе окно архиватора откроется позади Kometa.
            windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(self.pid);
        }
        let mut s = self.stdin.take().ok_or("Меню уже закрыто")?;
        writeln!(s, "{id}").and_then(|_| s.flush()).map_err(|_| "Программа не ответила".to_string())
    }
}

/// Режим помощника: список файлов приходит в stdin, пустая строка завершает его.
pub fn child_main() {
    let mut lines = std::io::stdin().lock().lines();
    let mut paths = Vec::new();
    for l in lines.by_ref().map_while(Result::ok) {
        if l.is_empty() {
            break;
        }
        paths.push(PathBuf::from(l));
    }
    drop(lines);
    if !paths.is_empty() {
        imp::run(&paths);
    }
}

fn send(items: &[Item], end: &str) {
    let mut o = std::io::stdout().lock();
    for i in items {
        let _ = writeln!(o, "{}", i.encode());
    }
    let _ = writeln!(o, "{end}");
    let _ = o.flush();
}

/// Номер выбранного пункта; None — Kometa закрыла меню.
fn read_choice() -> Option<u32> {
    let mut l = String::new();
    std::io::stdin().lock().read_line(&mut l).ok()?;
    l.trim().parse().ok()
}

fn same_ext(paths: &[PathBuf]) -> Option<String> {
    let ext = |p: &Path| p.extension().map(|e| format!(".{}", e.to_string_lossy().to_lowercase()));
    let first = ext(paths.first()?)?;
    paths.iter().all(|p| ext(p).as_ref() == Some(&first) && !p.is_dir()).then_some(first)
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    /// Вне Windows показываем образец — чтобы проверять внешний вид меню.
    pub fn run(paths: &[PathBuf]) {
        let it = |depth: u8, id: u32, text: &str| Item { depth, id, text: text.into(), enabled: true, ..Default::default() };
        let mut apps = Vec::new();
        if same_ext(paths).is_some() {
            apps = vec![it(0, 1, "Блокнот"), it(0, 2, "Visual Studio Code")];
        }
        send(&apps, "APPS");
        let px = [0xE0u8, 0x40, 0x40, 0xFF].repeat(256);
        let menu = vec![
            Item { submenu: true, icon: Some((16, 16, px)), ..it(0, 10, "7-Zip") },
            it(1, 11, "Добавить к архиву…"),
            it(1, 12, "Сжать и отправить по email…"),
            Item { separator: true, ..it(1, 0, "") },
            Item { submenu: true, ..it(1, 13, "CRC SHA") },
            it(2, 14, "SHA-256"),
            it(0, 15, "Проверка с использованием Microsoft Defender…"),
            Item { enabled: false, ..it(0, 16, "Недоступный пункт") },
        ];
        send(&menu, "END");
        if let Some(id) = read_choice() {
            let _ = std::fs::write("/tmp/kometa-shell-choice", format!("{id} {paths:?}"));
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, GetDC, GetDIBits, GetObjectW, HBITMAP, ReleaseDC,
    };
    use windows::Win32::System::Com::IDataObject;
    use windows::Win32::System::Ole::OleInitialize;
    use windows::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows::Win32::UI::Shell::{
        ASSOC_FILTER_RECOMMENDED, BHID_DataObject, BHID_SFUIObject, CMF_NORMAL, CMF_SYNCCASCADEMENU, CMINVOKECOMMANDINFO,
        CMINVOKECOMMANDINFOEX, GCS_VERBW, IAssocHandler, IContextMenu, IContextMenu2, SHAssocEnumHandlers,
        SHCreateShellItemArrayFromIDLists, SHParseDisplayName,
    };
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::{BOOL, HSTRING, Interface, PCSTR, PCWSTR, PSTR, PWSTR, w};

    /// Команды, которые в меню Kometa уже есть (или которыми она управляет сама).
    const OWN: &[&str] = &[
        "open",
        "opennew",
        "opennewwindow",
        "opennewtab",
        "opennewprocess",
        "opencontaining",
        "explore",
        "openas",
        "openwith",
        "runas",
        "cut",
        "copy",
        "paste",
        "pastelink",
        "link",
        "delete",
        "rename",
        "properties",
        "copyaspath",
        "windows.copyaspath",
        "pintohome",
        "pintohomefile",
        "unpinfromhome",
        // Панель «Поделиться» Windows показывает только для окна самой программы.
        "windows.share",
        "windows.modernshare",
        "kometa",
        "strizh",
        "openinkometa",
        "openinstrizh",
    ];

    pub fn run(paths: &[PathBuf]) {
        unsafe {
            let _ = OleInitialize(None);
            let mut ids: Vec<*const ITEMIDLIST> = Vec::new();
            for p in paths {
                let mut id: *mut ITEMIDLIST = std::ptr::null_mut();
                let s = p.to_string_lossy();
                let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
                if SHParseDisplayName(&HSTRING::from(s), None, &mut id, 0, None).is_ok() {
                    ids.push(id);
                }
            }
            let array = if ids.is_empty() { None } else { SHCreateShellItemArrayFromIDLists(&ids).ok() };
            let Some(array) = array else {
                send(&[], "APPS");
                send(&[], "END");
                return;
            };
            let apps = handlers(paths);
            let shown: Vec<Item> = apps.iter().map(|a| a.0.clone()).collect();
            send(&shown, "APPS");

            // Невидимое окно-владелец: расширения показывают свои сообщения относительно него.
            let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW, w!("STATIC"), w!("Strizh"), WS_POPUP, 0, 0, 0, 0, None, None, None, None)
                .unwrap_or_default();
            let menu = array.BindToHandler::<_, IContextMenu>(None, &BHID_SFUIObject).ok();
            let mut items = Vec::new();
            if let (Some(cm), Ok(h)) = (&menu, CreatePopupMenu())
                && cm.QueryContextMenu(h, 0, 1, 0x7FFF, CMF_NORMAL | CMF_SYNCCASCADEMENU).is_ok()
            {
                walk(cm, h, 0, &mut items);
            }
            send(&items, "END");

            // Ждём выбора в отдельном потоке: этот обязан обрабатывать сообщения окон.
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(read_choice());
            });
            let id = loop {
                pump();
                match rx.recv_timeout(Duration::from_millis(15)) {
                    Ok(Some(id)) => break id,
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    _ => return,
                }
            };
            if id >= APP_ID {
                if let Some((_, h)) = apps.get((id - APP_ID) as usize)
                    && let Ok(data) = array.BindToHandler::<_, IDataObject>(None, &BHID_DataObject)
                    && let Err(e) = h.Invoke(&data)
                {
                    crate::log::write(format!("Открыть с помощью: {e}"));
                }
            } else if let Some(cm) = &menu {
                invoke(cm, hwnd, id, paths);
            }
            // Окна расширений живут в этом процессе — не выходим, пока они открыты.
            let start = std::time::Instant::now();
            while start.elapsed() < Duration::from_secs(8) || has_windows() {
                pump();
                std::thread::sleep(Duration::from_millis(15));
            }
        }
    }

    unsafe fn invoke(cm: &IContextMenu, hwnd: HWND, id: u32, paths: &[PathBuf]) {
        let dir = paths[0].parent().unwrap_or(&paths[0]).to_string_lossy().into_owned();
        let dir_w = HSTRING::from(dir.as_str());
        let verb = (id - 1) as usize;
        let info = CMINVOKECOMMANDINFOEX {
            cbSize: std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32,
            fMask: 0x4000, // CMIC_MASK_UNICODE
            hwnd,
            lpVerb: PCSTR(verb as *const u8),
            lpVerbW: PCWSTR(verb as *const u16),
            lpDirectoryW: PCWSTR(dir_w.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        if let Err(e) = unsafe { cm.InvokeCommand(&info as *const _ as *const CMINVOKECOMMANDINFO) } {
            crate::log::write(format!("Пункт меню Windows не выполнен: {e}"));
        }
    }

    unsafe fn pump() {
        let mut m = MSG::default();
        unsafe {
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
    }

    fn has_windows() -> bool {
        unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
            unsafe {
                let mut pid = 0;
                GetWindowThreadProcessId(h, Some(&mut pid));
                if pid == std::process::id() && IsWindowVisible(h).as_bool() {
                    *(l.0 as *mut bool) = true;
                    return false.into();
                }
            }
            true.into()
        }
        let mut found = false;
        unsafe {
            let _ = EnumWindows(Some(each), LPARAM(&mut found as *mut bool as isize));
        }
        found
    }

    unsafe fn take(p: PWSTR) -> String {
        unsafe {
            let s = p.to_string().unwrap_or_default();
            windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as _));
            s
        }
    }

    /// Программы, которые умеют открывать такие файлы.
    fn handlers(paths: &[PathBuf]) -> Vec<(Item, IAssocHandler)> {
        let mut v: Vec<(Item, IAssocHandler)> = Vec::new();
        let Some(ext) = same_ext(paths) else { return v };
        unsafe {
            let Ok(list) = SHAssocEnumHandlers(&HSTRING::from(ext), ASSOC_FILTER_RECOMMENDED) else { return v };
            while v.len() < 20 {
                let mut one = [None];
                let mut n = 0;
                if list.Next(&mut one, Some(&mut n)).is_err() || n == 0 {
                    break;
                }
                let Some(h) = one[0].take() else { break };
                let text = h.GetUIName().map(|p| take(p)).unwrap_or_default();
                let exe = h.GetName().map(|p| take(p)).unwrap_or_default();
                if text.is_empty()
                    || ["kometa.exe", "strizh.exe"].iter().any(|n| exe.to_lowercase().ends_with(n))
                    || v.iter().any(|x| x.0.text == text)
                {
                    continue;
                }
                let icon = Path::new(&exe).is_file().then(|| crate::platform::shell_image(Path::new(&exe), 32, true)).flatten();
                v.push((Item { id: APP_ID + v.len() as u32, text, enabled: true, icon, ..Default::default() }, h));
            }
        }
        v
    }

    unsafe fn walk(cm: &IContextMenu, h: HMENU, depth: u8, out: &mut Vec<Item>) {
        unsafe {
            for i in 0..GetMenuItemCount(Some(h)).max(0) as u32 {
                let mut buf = [0u16; 512];
                let mut mi = MENUITEMINFOW {
                    cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
                    fMask: MIIM_STRING | MIIM_FTYPE | MIIM_ID | MIIM_SUBMENU | MIIM_STATE | MIIM_BITMAP,
                    dwTypeData: PWSTR(buf.as_mut_ptr()),
                    cch: buf.len() as u32 - 1,
                    ..Default::default()
                };
                if GetMenuItemInfoW(h, i, true, &mut mi).is_err() {
                    continue;
                }
                if mi.fType.contains(MFT_SEPARATOR) {
                    out.push(Item { depth, separator: true, ..Default::default() });
                    continue;
                }
                let raw = String::from_utf16_lossy(&buf[..buf.iter().position(|c| *c == 0).unwrap_or(0)]);
                let text = clean(&raw);
                let sub = !mi.hSubMenu.is_invalid();
                let verb = if (1..=0x7FFF).contains(&mi.wID) && !sub { verb_of(cm, mi.wID - 1) } else { String::new() };
                let own = OWN.contains(&verb.to_lowercase().as_str()) || is_own_text(&text);
                if text.is_empty() || own {
                    continue;
                }
                out.push(Item {
                    depth,
                    id: mi.wID,
                    text,
                    enabled: mi.fState.0 & 3 == 0, // MFS_DISABLED
                    checked: mi.fState.contains(MFS_CHECKED),
                    submenu: sub,
                    separator: false,
                    icon: bitmap(mi.hbmpItem),
                });
                if sub && depth < 4 {
                    // Некоторые подменю («Отправить») заполняются только при открытии.
                    if let Ok(m) = cm.cast::<IContextMenu2>() {
                        let _ = m.HandleMenuMsg(WM_INITMENUPOPUP, WPARAM(mi.hSubMenu.0 as usize), LPARAM(i as isize));
                    }
                    walk(cm, mi.hSubMenu, depth + 1, out);
                }
            }
        }
    }

    unsafe fn verb_of(cm: &IContextMenu, id: u32) -> String {
        let mut b = [0u16; 128];
        match unsafe { cm.GetCommandString(id as usize, GCS_VERBW, None, PSTR(b.as_mut_ptr() as *mut u8), b.len() as u32 - 1) } {
            Ok(()) => String::from_utf16_lossy(&b[..b.iter().position(|c| *c == 0).unwrap_or(0)]),
            Err(_) => String::new(),
        }
    }

    /// Значок пункта. Маленькие числа — не картинки, а служебные обозначения Windows.
    unsafe fn bitmap(b: HBITMAP) -> Option<(usize, usize, Vec<u8>)> {
        if (b.0 as isize) <= 16 {
            return None;
        }
        unsafe {
            let mut bm = BITMAP::default();
            if GetObjectW(b.into(), std::mem::size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as *mut _)) == 0 {
                return None;
            }
            let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
            if !(1..=64).contains(&w) || !(1..=64).contains(&h) {
                return None;
            }
            let mut info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut px = vec![0u8; (w * h * 4) as usize];
            let dc = GetDC(None);
            let n = GetDIBits(dc, b, 0, h as u32, Some(px.as_mut_ptr() as *mut _), &mut info, DIB_RGB_COLORS);
            ReleaseDC(None, dc);
            if n == 0 {
                return None;
            }
            let opaque = px.chunks_exact(4).all(|c| c[3] == 0);
            for c in px.chunks_exact_mut(4) {
                c.swap(0, 2);
                if opaque {
                    c[3] = 255;
                }
            }
            Some((w as usize, h as usize, px))
        }
    }
}

/// «&Открыть\tCtrl+O» → «Открыть»; «&&» — настоящий амперсанд.
#[cfg_attr(not(windows), allow(dead_code))]
fn clean(raw: &str) -> String {
    let s = raw.split('\t').next().unwrap_or("");
    let mut out = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '&' {
            if it.peek() == Some(&'&') {
                it.next();
                out.push('&');
            }
            continue;
        }
        out.push(c);
    }
    out.trim().to_string()
}

/// Пункты без кода команды, которые в Kometa уже есть.
#[cfg_attr(not(windows), allow(dead_code))]
fn is_own_text(t: &str) -> bool {
    let t = t.to_lowercase();
    [
        "поделиться",
        "share",
        "открыть с помощью",
        "open with",
        "открыть в kometa",
        "открыть в стриже",
        "открыть в новой вкладке",
        "открыть в новом окне",
        "копировать как путь",
    ]
    .iter()
    .any(|x| t.trim_end_matches(['.', '…']) == *x)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn it(depth: u8, text: &str) -> Item {
        Item { depth, id: 5, text: text.into(), enabled: true, ..Default::default() }
    }

    #[test]
    fn items_survive_the_pipe() {
        let a = Item {
            depth: 2,
            id: 77,
            submenu: true,
            checked: true,
            icon: Some((1, 2, vec![0, 255, 16, 1, 2, 3, 4, 5])),
            ..it(0, "Имя с | и %")
        };
        assert_eq!(Item::decode(&a.encode()), Some(a));
        let b = Item { separator: true, ..Default::default() };
        assert_eq!(Item::decode(&b.encode()), Some(b));
        // Перевод строки и табуляция в чужом тексте не ломают список.
        let c = Item::decode(&it(0, "раз\nдва\tтри").encode()).unwrap();
        assert_eq!(c.text, "раз два три");
        assert!(Item::decode("мусор").is_none());
        assert!(Item::decode("0\t1\t-e\t9999x9999:00\tx").unwrap().icon.is_none());
    }

    #[test]
    fn tidy_drops_empty_parts() {
        let sep = |d| Item { depth: d, separator: true, ..Default::default() };
        let sub = |d, t| Item { submenu: true, ..it(d, t) };
        let v = tidy(vec![
            sep(0),
            sub(0, "пусто"),
            sep(0),
            it(0, "a"),
            sep(0),
            sep(0),
            sub(0, "b"),
            sep(1),
            it(1, "c"),
            sep(1),
            it(0, "d"),
            sep(0),
        ]);
        let names: Vec<String> = v.iter().map(|x| if x.separator { "-".into() } else { x.text.clone() }).collect();
        assert_eq!(names, ["a", "-", "b", "c", "d"]);
    }

    #[test]
    fn cleans_text() {
        assert_eq!(clean("&Открыть\tCtrl+O"), "Открыть");
        assert_eq!(clean("Q&&A"), "Q&A");
        assert!(is_own_text("Открыть с помощью..."));
        assert!(!is_own_text("Открыть архив"));
    }

    #[test]
    fn common_extension() {
        let p = |s: &str| PathBuf::from(s);
        assert_eq!(same_ext(&[p("/a/x.PDF"), p("/a/y.pdf")]), Some(".pdf".into()));
        assert_eq!(same_ext(&[p("/a/x.pdf"), p("/a/y.txt")]), None);
        assert_eq!(same_ext(&[p("/a/x")]), None);
    }
}
