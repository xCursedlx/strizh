//! Помощник «Открывать в Kometa папки из других программ».
//!
//! Кнопки вида «Открыть папку» часто запускают explorer.exe напрямую или просят оболочку показать файл,
//! минуя программу по умолчанию. Помощник ждёт появления нового окна проводника, узнаёт, какая в нём папка
//! и что выделено, открывает то же в Kometa и закрывает окно. Особые места (Главная, «Этот компьютер»,
//! Корзина, Панель управления, телефоны) остаются проводнику.

use std::path::{Path, PathBuf};
use std::time::Duration;

/// Ключ запуска помощника.
pub const FLAG: &str = "--watch";

/// Сторож помощника: ждёт его конца и возвращает видимость окнам, если помощника оборвали.
pub const GUARD: &str = "--watch-guard";
/// Ключ «открыть папку (первый путь) и выделить в ней остальные».
pub const SHOW: &str = "--show";

/// Ключ с путём к файлу, куда помощник допишет выделенное, когда проводник его покажет.
pub const LATER: &str = "--later";

/// Сколько секунд после просьбы самой Kometa не трогаем окна проводника.
const PASS: Duration = Duration::from_secs(6);

#[cfg_attr(not(windows), allow(dead_code))]
fn pass_file() -> Option<PathBuf> {
    dirs::data_local_dir().map(|d| d.join("Strizh").join("explorer.pass"))
}

/// Kometa сама открывает проводник Windows («Показать в Проводнике Windows», Корзина) — его не перехватываем.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn let_explorer() {
    if let Some(p) = pass_file() {
        let _ = std::fs::create_dir_all(p.parent().unwrap_or(&p));
        let _ = std::fs::write(p, "");
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn passed(file: &Path) -> bool {
    std::fs::metadata(file).and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e < PASS))
}

/// Можно ли открыть это место в Kometa: папка на диске или архив.
#[cfg_attr(not(windows), allow(dead_code))]
fn fits(p: &Path) -> bool {
    p.is_absolute() && (p.is_dir() || crate::archive::is_archive(p) && p.is_file())
}

/// Список выделенных файлов из папки `dir` (не больше 50). Файл появляется сразу целиком.
#[cfg_attr(not(windows), allow(dead_code))]
fn write_selection(to: &Path, dir: &Path, selected: &[PathBuf]) -> std::io::Result<()> {
    let v: Vec<_> = selected.iter().filter(|s| s.parent() == Some(dir)).take(50).map(|s| s.to_string_lossy()).collect();
    let part = to.with_extension("part");
    std::fs::write(&part, v.join("\n"))?;
    std::fs::rename(part, to)
}

/// Ждёт список от помощника (не дольше `limit`) и убирает файл за собой.
pub fn read_selection(from: &Path, limit: Duration) -> Vec<PathBuf> {
    let t = std::time::Instant::now();
    loop {
        if let Ok(s) = std::fs::read_to_string(from) {
            let _ = std::fs::remove_file(from);
            return s.lines().filter(|l| !l.is_empty()).map(PathBuf::from).collect();
        }
        if t.elapsed() > limit {
            return Vec::new();
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

/// Что просят показать командой `explorer.exe …`: папка и файл, который нужно выделить.
/// `None` — не папка на диске или команда необычная: пусть решает сам проводник.
#[cfg_attr(not(windows), allow(dead_code))]
fn parse_command(cmd: &str) -> Option<(PathBuf, Vec<PathBuf>)> {
    let cmd = cmd.trim();
    let rest = match cmd.strip_prefix('"') {
        Some(c) => c.split_once('"')?.1,
        None => cmd.split_once(' ')?.1,
    };
    // Кавычек в путях не бывает, а программы ставят их где попало.
    let plain = rest.replace('"', "");
    let mut s = plain.trim();
    let mut select = false;
    while let Some(f) = s.strip_prefix('/') {
        let end = f.find([',', ' ']).unwrap_or(f.len());
        match f[..end].to_ascii_lowercase().as_str() {
            "select" => select = true,
            "e" | "n" | "separate" => {}
            _ => return None,
        }
        s = f[end..].trim_start_matches([',', ' ']);
    }
    let path = PathBuf::from(if cfg!(windows) { s.replace('/', "\\") } else { s.to_string() });
    if select {
        let dir = path.parent()?.to_path_buf();
        (fits(&dir) && path.exists()).then(|| (dir, vec![path]))
    } else {
        (path.is_absolute() && path.is_dir()).then_some((path, Vec::new()))
    }
}

/// Разбор `--show папка [--later файл]`.
pub fn parse_show(args: &[std::ffi::OsString]) -> Option<(PathBuf, Option<PathBuf>)> {
    let dir = PathBuf::from(crate::clean_arg(&args.first()?.to_string_lossy()));
    let later = args.get(1).filter(|a| *a == LATER).and_then(|_| args.get(2)).map(PathBuf::from);
    dir.exists().then_some((dir, later))
}

#[cfg(not(windows))]
mod imp {
    pub fn child_main() {}
    pub fn guard_main(_args: &[std::ffi::OsString]) {}
    pub fn is_on() -> bool {
        std::env::var_os("KOMETA_FAKE_DEFAULT").is_some()
    }
    pub fn set(_on: bool) -> Result<(), String> {
        Err("Доступно только в Windows".into())
    }
    pub fn ensure() {}
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::collections::{HashMap, HashSet};
    use std::ffi::OsStr;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Instant;
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IServiceProvider,
    };
    use windows::Win32::UI::Shell::{
        IFolderView, IPersistFolder2, IShellBrowser, IShellItemArray, IShellWindows, ITaskbarList, IWebBrowser2, SHGetPathFromIDListEx,
        SID_STopLevelBrowser, SIGDN_FILESYSPATH, SVGIO_SELECTION, ShellWindows, TaskbarList,
    };
    use windows::core::Interface;
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, FILETIME, GetLastError, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM,
    };
    use windows_sys::Win32::System::Registry::*;
    use windows_sys::Win32::System::Threading::{
        CreateMutexW, GetCurrentProcess, GetProcessTimes, HIGH_PRIORITY_CLASS, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW, SetPriorityClass,
    };
    use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    #[cfg(not(test))]
    const NAME: &str = "Strizh Watch";
    /// Тесты не должны задевать настоящий автозапуск на компьютере, где их запускают.
    #[cfg(test)]
    const NAME: &str = "Strizh Watch (test)";
    /// Класс окон проводника Windows.
    const EXPLORER: &str = "CabinetWClass";
    const TITLE: &str = "StrizhWatchWindow";

    /// Папка, которую уже показали, прочитав команду: окно проводника с ней остаётся только закрыть.
    static ASKED: Mutex<Vec<(Instant, PathBuf)>> = Mutex::new(Vec::new());
    /// Процессы, чьи команды уже смотрели.
    static PIDS: Mutex<Option<HashMap<u32, Instant>>> = Mutex::new(None);

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQueryInformationProcess(p: HANDLE, class: i32, out: *mut std::ffi::c_void, len: u32, need: *mut u32) -> i32;
    }

    /// Команда, которой только что запустили процесс. `None` — не проводник, давно запущен или нет доступа.
    fn fresh_explorer(pid: u32) -> Option<String> {
        const COMMAND_LINE: i32 = 60;
        #[repr(C)]
        struct Text {
            len: u16,
            max: u16,
            buf: *const u16,
        }
        unsafe {
            let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if p.is_null() {
                return None;
            }
            let mut name = [0u16; 1024];
            let mut n = name.len() as u32;
            let ok = QueryFullProcessImageNameW(p, 0, name.as_mut_ptr(), &mut n) != 0;
            let explorer = ok && String::from_utf16_lossy(&name[..n as usize]).to_lowercase().ends_with("\\explorer.exe");
            let (mut born, mut z) = (FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }, FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 });
            let (mut z2, mut z3) = (z, z);
            let mut cmd = None;
            if explorer && GetProcessTimes(p, &mut born, &mut z, &mut z2, &mut z3) != 0 {
                // FILETIME — сотни наносекунд с 1601 года.
                let ticks = (born.dwHighDateTime as u64) << 32 | born.dwLowDateTime as u64;
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64 / 100);
                let age = (now + 116_444_736_000_000_000).saturating_sub(ticks);
                // Память под строку выравниваем как структуру: она лежит в начале.
                let mut buf = vec![0u64; 8300];
                let size = (buf.len() * 8) as u32;
                let mut need = 0;
                if age < 50_000_000 && NtQueryInformationProcess(p, COMMAND_LINE, buf.as_mut_ptr().cast(), size, &mut need) >= 0 {
                    let t = &*(buf.as_ptr() as *const Text);
                    if !t.buf.is_null() {
                        cmd = Some(String::from_utf16_lossy(std::slice::from_raw_parts(t.buf, t.len as usize / 2)));
                    }
                }
            }
            #[cfg(feature = "wine")]
            if cmd.is_none() && explorer {
                cmd = from_peb(pid);
            }
            CloseHandle(p);
            cmd
        }
    }

    /// Только для проверок в Wine: там нет запроса команды, и её приходится читать из памяти процесса.
    #[cfg(feature = "wine")]
    fn from_peb(pid: u32) -> Option<String> {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn ReadProcessMemory(p: HANDLE, at: usize, out: *mut std::ffi::c_void, n: usize, got: *mut usize) -> i32;
        }
        unsafe {
            let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | 0x0410, 0, pid);
            let read = |at: usize| {
                let mut v = 0usize;
                ReadProcessMemory(p, at, (&mut v as *mut usize).cast(), 8, std::ptr::null_mut());
                v
            };
            let mut info = [0usize; 6];
            NtQueryInformationProcess(p, 0, info.as_mut_ptr().cast(), 48, std::ptr::null_mut());
            let params = read(info[1] + 0x20);
            let mut b = vec![0u16; (read(params + 0x70) & 0xFFFF) / 2];
            ReadProcessMemory(p, read(params + 0x78), b.as_mut_ptr().cast(), b.len() * 2, std::ptr::null_mut());
            CloseHandle(p);
            Some(String::from_utf16_lossy(&b))
        }
    }

    /// Новый процесс проводника с папкой в команде: показываем её сразу, не дожидаясь окна.
    fn look_at(pid: u32) {
        let new = {
            let mut g = PIDS.lock().unwrap_or_else(|e| e.into_inner());
            let s = g.get_or_insert_default();
            // Номера процессов Windows раздаёт заново, поэтому помним их недолго.
            s.retain(|_, t| t.elapsed() < Duration::from_secs(10));
            s.insert(pid, Instant::now()).is_none()
        };
        if !new {
            return;
        }
        let Some(cmd) = fresh_explorer(pid) else { return };
        std::thread::spawn(move || {
            let Some((dir, files)) = parse_command(&cmd) else { return };
            if let_through() {
                return;
            }
            let t = Instant::now();
            {
                let mut a = ASKED.lock().unwrap_or_else(|e| e.into_inner());
                a.retain(|x| x.0.elapsed() < HINT);
                a.push((t, dir.clone()));
            }
            let r = crate::inbox::Request { dir: dir.clone(), files: files.clone(), later: None };
            let as_tab = crate::inbox::send(&r);
            if !as_tab {
                let list = std::env::temp_dir().join(format!("Strizh-sel-{}-c{pid}.txt", std::process::id()));
                let _ = write_selection(&list, &dir, &files);
                if let Err(e) = open_new(&dir, &list) {
                    // Не вышло — пусть папку, как обычно, покажет проводник.
                    ASKED.lock().unwrap_or_else(|e| e.into_inner()).retain(|x| x.0 != t);
                    return crate::log::write(format!("помощник: Стриж не запустился: {e}"));
                }
            }
            crate::log::write(format!(
                "помощник: {} → Стриж ({}) по команде, за {} мс",
                dir.display(),
                if as_tab { "вкладка" } else { "новое окно" },
                t.elapsed().as_millis()
            ));
        });
    }

    fn open_new(dir: &Path, later: &Path) -> std::io::Result<()> {
        let exe = std::env::current_exe()?;
        let home = exe.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        std::process::Command::new(&exe).arg(SHOW).arg(dir).arg(LATER).arg(later).current_dir(home).spawn().map(|_| ())
    }

    /// Все процессы проводника: на случай, если новый не создал ни одного окна, по которому мы бы его заметили.
    fn look_at_all() {
        use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
        unsafe {
            let s = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if s == INVALID_HANDLE_VALUE {
                return;
            }
            let mut e: PROCESSENTRY32W = std::mem::zeroed();
            e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut more = Process32FirstW(s, &mut e) != 0;
            while more {
                let n = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(0);
                if String::from_utf16_lossy(&e.szExeFile[..n]).eq_ignore_ascii_case("explorer.exe") {
                    look_at(e.th32ProcessID);
                }
                more = Process32NextW(s, &mut e) != 0;
            }
            CloseHandle(s);
        }
    }

    /// Сколько ждём окно проводника после команды.
    const HINT: Duration = Duration::from_secs(8);

    /// Эту папку уже открыли по команде? Ответ одноразовый: следующая просьба показать в той же папке
    /// другой файл — уже новая.
    fn take_asked(dir: &Path) -> bool {
        let mut g = ASKED.lock().unwrap_or_else(|e| e.into_inner());
        g.retain(|x| x.0.elapsed() < HINT);
        let i = g.iter().position(|x| same(dir, &x.1)).or_else(|| {
            // Команду с кавычками вокруг «/select,…» или с прямыми чертами проводник не понимает и молча
            // открывает «Документы». Нужную папку мы уже показали, поэтому это окно — ответ на ту же просьбу.
            (!g.is_empty() && dirs::document_dir().is_some_and(|d| same(dir, &d))).then_some(0)
        });
        i.map(|i| g.remove(i)).is_some()
    }

    /// Ждём ли окно, папку которого уже открыли по команде.
    fn expected() -> bool {
        let g = ASKED.lock().unwrap_or_else(|e| e.into_inner());
        g.iter().any(|(t, _)| t.elapsed() < HINT)
    }

    fn same(a: &Path, b: &Path) -> bool {
        let f = |p: &Path| p.to_string_lossy().trim_end_matches('\\').to_lowercase();
        f(a) == f(b)
    }

    /// Сколько раз проводник отменял прозрачность — для журнала.
    static RESETS: AtomicU32 = AtomicU32::new(0);

    #[derive(Default)]
    struct Windows {
        /// Уже показывались: каждое окно разбираем один раз, при первом появлении.
        seen: HashSet<isize>,
        /// Спрятаны нами; время — когда окно создано (`None`: до нас, проводник держал его про запас).
        veiled: HashMap<isize, Option<Instant>>,
    }
    static STATE: Mutex<Option<Windows>> = Mutex::new(None);

    fn state<T>(f: impl FnOnce(&mut Windows) -> T) -> T {
        f(STATE.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default())
    }

    fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
        s.as_ref().encode_wide().chain([0]).collect()
    }

    fn command() -> Option<String> {
        Some(format!("\"{}\" {FLAG}", std::env::current_exe().ok()?.display()))
    }

    fn run_value() -> Result<Option<String>, String> {
        let (k, n) = (wide(RUN), wide(NAME));
        let mut buf = [0u16; 2048];
        let mut len = std::mem::size_of_val(&buf) as u32;
        // SAFETY: буфер и его размер в байтах согласованы.
        let r = unsafe {
            RegGetValueW(HKEY_CURRENT_USER, k.as_ptr(), n.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut len)
        };
        let end = buf.iter().position(|c| *c == 0).unwrap_or(0);
        match r {
            0 => Ok(Some(String::from_utf16_lossy(&buf[..end]))),
            2 | 3 => Ok(None),
            _ => Err(format!("Не удалось прочитать автозапуск ({r})")),
        }
    }

    fn owns_run(value: Option<&str>, cmd: &str) -> bool {
        value.is_some_and(|v| v.to_lowercase() == cmd.to_lowercase())
    }
    pub fn is_on() -> bool {
        command().is_some_and(|c| owns_run(run_value().ok().flatten().as_deref(), &c))
    }

    fn write_run(cmd: &str) -> Result<(), String> {
        let (k, n, v) = (wide(RUN), wide(NAME), wide(cmd));
        // SAFETY: строки с нулём на конце, размер в байтах.
        let r = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), n.as_ptr(), REG_SZ, v.as_ptr().cast(), (v.len() * 2) as u32) };
        if r == 0 { Ok(()) } else { Err(crate::ops::humanize_io(&std::io::Error::from_raw_os_error(r as i32))) }
    }

    /// Включает помощника (и его запуск вместе с Windows) или полностью убирает.
    pub fn set(on: bool) -> Result<(), String> {
        let cmd = command().ok_or("Не найден путь к Стрижу")?;
        if run_value()?.is_some_and(|v| v.to_lowercase() != cmd.to_lowercase()) {
            return Err("Автозапуск принадлежит другой копии программы".into());
        }
        if on {
            write_run(&cmd)?;
            start();
        } else {
            let (k, n) = (wide(RUN), wide(NAME));
            if !is_on() {
                return Ok(());
            }
            let e = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), n.as_ptr()) };
            if e != 0 {
                return Err(format!("Ошибка отключения автозапуска ({e})"));
            }
            stop();
        }
        Ok(())
    }

    fn start() {
        use std::os::windows::process::CommandExt;
        if let Ok(exe) = std::env::current_exe() {
            // Не держим рабочую папку: иначе её нельзя будет удалить или извлечь флешку.
            let dir = exe.parent().map(|p| p.to_path_buf()).unwrap_or_default();
            const DETACHED_PROCESS: u32 = 8;
            let _ = std::process::Command::new(&exe).arg(FLAG).current_dir(dir).creation_flags(DETACHED_PROCESS).spawn();
        }
    }

    fn window() -> HWND {
        let (c, t) = (wide("STATIC"), wide(TITLE));
        unsafe { FindWindowExW(HWND_MESSAGE, std::ptr::null_mut(), c.as_ptr(), t.as_ptr()) }
    }

    fn stop() {
        let w = window();
        if !w.is_null() {
            unsafe { PostMessageW(w, WM_CLOSE, 0, 0) };
        }
    }

    pub fn ensure() {
        if is_on() && window().is_null() {
            start();
        }
    }

    fn class_of(h: HWND) -> String {
        let mut b = [0u16; 64];
        let n = unsafe { GetClassNameW(h, b.as_mut_ptr(), b.len() as i32) };
        String::from_utf16_lossy(&b[..n.max(0) as usize])
    }

    /// Видно ли окно человеку. Проводник может держать готовое окно «скрытым» средствами DWM.
    fn on_screen(h: isize) -> bool {
        use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
        let mut cloaked = 0u32;
        unsafe {
            DwmGetWindowAttribute(h as HWND, DWMWA_CLOAKED as u32, (&mut cloaked as *mut u32).cast(), 4);
            IsWindowVisible(h as HWND) != 0 && cloaked == 0
        }
    }

    /// Делает окно полностью прозрачным. Фокус остаётся у него, и окно ничего не «замечает».
    fn veil(h: isize) {
        let w = h as HWND;
        unsafe {
            let ex = GetWindowLongPtrW(w, GWL_EXSTYLE);
            SetWindowLongPtrW(w, GWL_EXSTYLE, ex | WS_EX_LAYERED as isize);
            SetLayeredWindowAttributes(w, 0, 0, LWA_ALPHA);
        }
    }

    /// Спрятано ли окно сейчас: проводник, пока строит окно, может сбросить наши настройки.
    fn is_veiled(h: isize) -> bool {
        let (mut alpha, mut flags) = (255u8, 0u32);
        unsafe {
            GetWindowLongPtrW(h as HWND, GWL_EXSTYLE) & WS_EX_LAYERED as isize != 0
                && GetLayeredWindowAttributes(h as HWND, std::ptr::null_mut(), &mut alpha, &mut flags) != 0
                && flags & LWA_ALPHA != 0
                && alpha == 0
        }
    }

    /// Проводник при показе один раз сбрасывает прозрачность — сторож возвращает её в ту же миллисекунду.
    fn guard(h: isize) {
        std::thread::spawn(move || {
            let t = Instant::now();
            while t.elapsed() < Duration::from_secs(8) {
                let keep = state(|s| {
                    let ours = s.veiled.contains_key(&h);
                    if ours && !is_veiled(h) {
                        veil(h);
                        RESETS.fetch_add(1, Ordering::Relaxed);
                    }
                    ours
                });
                if !keep {
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        });
    }

    fn unveil(h: isize) {
        // Сначала отпускаем сторожа, иначе он спрячет окно снова.
        state(|s| s.veiled.remove(&h));
        use windows_sys::Win32::Graphics::Gdi::{RDW_ALLCHILDREN, RDW_ERASE, RDW_FRAME, RDW_INVALIDATE, RedrawWindow};
        let w = h as HWND;
        unsafe {
            if IsWindow(w) != 0 && is_veiled(h) {
                SetLayeredWindowAttributes(w, 0, 255, LWA_ALPHA);
                let ex = GetWindowLongPtrW(w, GWL_EXSTYLE);
                SetWindowLongPtrW(w, GWL_EXSTYLE, ex & !(WS_EX_LAYERED as isize));
                RedrawWindow(w, std::ptr::null(), std::ptr::null_mut(), RDW_ERASE | RDW_INVALIDATE | RDW_FRAME | RDW_ALLCHILDREN);
            }
        }
    }

    /// Окна, которые были до нас: видимые не трогаем, а припасённые проводником прячем заранее.
    unsafe extern "system" fn known(h: HWND, _: LPARAM) -> i32 {
        if class_of(h) == EXPLORER {
            let h = h as isize;
            if on_screen(h) {
                unveil(h);
                state(|s| s.seen.insert(h));
            } else {
                veil(h);
                state(|s| s.veiled.insert(h, None));
            }
        }
        1
    }

    fn let_through() -> bool {
        pass_file().is_some_and(|f| passed(&f))
    }

    /// Окно появилось на экране.
    fn shown(h: isize) {
        if !on_screen(h) || !state(|s| s.seen.insert(h)) {
            return;
        }
        if let_through() {
            return unveil(h);
        }
        let made = state(|s| *s.veiled.entry(h).or_insert(None));
        if made.is_none() {
            guard(h);
        }
        let lowered = expected();
        if lowered {
            // Стриж уже показан: невидимое окно не должно забрать у него ввод.
            unsafe { SetWindowPos(h as HWND, HWND_BOTTOM, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS) };
            crate::inbox::raise_last();
        }
        std::thread::spawn(move || handle(h, made, lowered));
    }

    unsafe extern "system" fn on_event(_: HWINEVENTHOOK, event: u32, h: HWND, object: i32, child: i32, _: u32, _: u32) {
        if object != OBJID_WINDOW || child != 0 || h.is_null() {
            return;
        }
        let id = h as isize;
        if event == EVENT_OBJECT_CREATE {
            let mut pid = 0;
            unsafe { GetWindowThreadProcessId(h, &mut pid) };
            look_at(pid);
        }
        if event == EVENT_OBJECT_DESTROY {
            state(|s| {
                s.seen.remove(&id);
                s.veiled.remove(&id);
            });
        } else if class_of(h) == EXPLORER {
            match event {
                // Прячем ещё до показа — тогда окно не успевает мелькнуть.
                EVENT_OBJECT_CREATE if !let_through() => {
                    // Сам поток событий ждать проводник не должен: пока тот занят, прячет сторож.
                    state(|s| s.veiled.insert(id, Some(Instant::now())));
                    guard(id);
                    std::thread::spawn(look_at_all);
                }
                EVENT_OBJECT_SHOW | EVENT_OBJECT_UNCLOAKED => shown(id),
                _ => {}
            }
        }
    }

    unsafe extern "system" fn reveal(h: HWND, _: LPARAM) -> i32 {
        if class_of(h) == EXPLORER && is_veiled(h as isize) {
            unveil(h as isize);
        }
        1
    }

    /// Отдельный процесс без окон: спит, пока работает помощник. Если того завершили через диспетчер задач
    /// или он упал, спрятанные им окна проводника больше никто бы не показал.
    pub fn guard_main(args: &[std::ffi::OsString]) {
        use windows_sys::Win32::System::Threading::{INFINITE, PROCESS_SYNCHRONIZE, WaitForSingleObject};
        let Some(pid) = args.first().and_then(|a| a.to_str()?.parse::<u32>().ok()) else { return };
        // SAFETY: обычные вызовы Win32; дескриптор закрывается один раз.
        unsafe {
            let p = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if !p.is_null() {
                WaitForSingleObject(p, INFINITE);
                CloseHandle(p);
            }
            EnumWindows(Some(reveal), 0);
        }
    }

    fn start_guard() {
        use std::os::windows::process::CommandExt;
        let Ok(exe) = std::env::current_exe() else { return };
        let dir = exe.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        const DETACHED_PROCESS: u32 = 8;
        let pid = std::process::id().to_string();
        let _ = std::process::Command::new(&exe).arg(GUARD).arg(pid).current_dir(dir).creation_flags(DETACHED_PROCESS).spawn();
    }

    pub fn child_main() {
        let name = wide("Local\\StrizhWatch");
        // SAFETY: обычные вызовы Win32; окно, хук и мьютекс живут до конца функции.
        unsafe {
            let mutex = CreateMutexW(std::ptr::null(), 1, name.as_ptr());
            if mutex.is_null() || GetLastError() == ERROR_ALREADY_EXISTS {
                return;
            }
            // Чем быстрее узнаём о новом окне, тем меньше шансов его увидеть. Почти всё время помощник спит.
            SetPriorityClass(GetCurrentProcess(), HIGH_PRIORITY_CLASS);
            let (c, t) = (wide("STATIC"), wide(TITLE));
            let null = std::ptr::null_mut();
            let w = CreateWindowExW(0, c.as_ptr(), t.as_ptr(), 0, 0, 0, 0, 0, HWND_MESSAGE, null, null, std::ptr::null());
            let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
            let hook = SetWinEventHook(EVENT_OBJECT_CREATE, EVENT_OBJECT_SHOW, null, Some(on_event), 0, 0, flags);
            let hook2 = SetWinEventHook(EVENT_OBJECT_UNCLOAKED, EVENT_OBJECT_UNCLOAKED, null, Some(on_event), 0, 0, flags);
            if w.is_null() || hook.is_null() {
                crate::log::write("помощник: не удалось подключиться к событиям Windows");
                return;
            }
            crate::log::write("помощник: работает");
            start_guard();
            EnumWindows(Some(known), 0);
            // Подстраховка: если событие о показе потерялось, окно не должно остаться невидимым.
            SetTimer(w, 1, 1000, None);
            let mut m: MSG = std::mem::zeroed();
            while GetMessageW(&mut m, null, 0, 0) > 0 {
                if m.hwnd == w && m.message == WM_CLOSE {
                    break;
                }
                if m.hwnd == w && m.message == WM_TIMER {
                    for h in state(|s| s.veiled.keys().filter(|h| !s.seen.contains(h)).copied().collect::<Vec<_>>()) {
                        shown(h);
                    }
                    continue;
                }
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
            UnhookWinEvent(hook);
            UnhookWinEvent(hook2);
            for h in state(|s| s.veiled.keys().copied().collect::<Vec<_>>()) {
                unveil(h);
            }
            CloseHandle(mutex);
        }
    }

    /// При любом исходе окно, если оно осталось, снова видно.
    struct Veil(isize);
    impl Drop for Veil {
        fn drop(&mut self) {
            unveil(self.0);
        }
    }

    fn handle(h: isize, made: Option<Instant>, lowered: bool) {
        let veil = Veil(h);
        // SAFETY: COM готовим и закрываем в этом же потоке; объекты не переживают `take_over`.
        unsafe {
            if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok() {
                take_over(h, made);
                CoUninitialize();
            }
        }
        drop(veil);
        // Окно остаётся человеку (Корзина, «Этот компьютер»), а мы успели убрать его вниз — возвращаем.
        if lowered && unsafe { IsWindow(h as HWND) } != 0 {
            unsafe {
                SetWindowPos(h as HWND, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_ASYNCWINDOWPOS);
                SetForegroundWindow(h as HWND);
            }
        }
    }

    /// Узнаёт папку, сразу запускает Kometa, а выделенные файлы досылает следом.
    unsafe fn take_over(h: isize, made: Option<Instant>) {
        let hwnd = h as HWND;
        let start = Instant::now();
        let before = made.map(|m| start.duration_since(m).as_millis());
        // Припасённое окно сначала стоит на «Главной» и лишь потом переходит в нужную папку.
        let settle = if made.is_some_and(|m| m.elapsed() < Duration::from_secs(3)) { 0 } else { 300 };
        let alive = || unsafe { IsWindow(hwnd) } != 0;
        let mut special: Option<Instant> = None;
        let mut step = 0;
        let dir = loop {
            if !alive() {
                return;
            }
            if start.elapsed() > Duration::from_secs(4) {
                return crate::log::write("помощник: содержимое окна проводника не определилось, оставляем как есть");
            }
            match unsafe { peek(h, &mut step) } {
                Some((Some(d), _)) if fits(&d) => break d,
                // Главная, «Этот компьютер», Корзина и т. п. — не папки на диске.
                Some(_) if special.get_or_insert_with(Instant::now).elapsed().as_millis() >= settle => return,
                _ => {}
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let found = start.elapsed().as_millis();
        let waited = step;
        // По команде папка уже открыта — осталось убрать окно.
        let done = take_asked(&dir);
        let later = std::env::temp_dir().join(format!("Strizh-sel-{}-{h}.txt", std::process::id()));
        let mut as_tab = true;
        if !done {
            let _ = std::fs::remove_file(&later);
            // Открытому окну передаём папку напрямую, это быстрее запуска программы.
            as_tab = crate::inbox::send(&crate::inbox::Request { dir: dir.clone(), files: Vec::new(), later: Some(later.clone()) });
            if !as_tab && let Err(e) = open_new(&dir, &later) {
                return crate::log::write(format!("помощник: Стриж не запустился: {e}"));
            }
        }
        // Кнопка проводника на панели задач тоже не должна мелькать.
        let bar: Option<ITaskbarList> = unsafe { CoCreateInstance(&TaskbarList, None, CLSCTX_ALL) }.ok();
        let com = windows::Win32::Foundation::HWND(hwnd as _);
        if let Some(b) = &bar {
            let _ = unsafe { b.HrInit().and_then(|_| b.DeleteTab(com)) };
        }
        // Выделение («показать файл в папке») появляется чуть позже самой папки.
        let wait = Instant::now();
        let mut files = Vec::new();
        while !done && files.is_empty() && wait.elapsed() < Duration::from_millis(500) && alive() {
            if let Some((Some(d), f)) = unsafe { peek(h, &mut step) }
                && d == dir
            {
                files = f;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        if !done {
            let _ = write_selection(&later, &dir, &files);
        }
        unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) };
        // Если окно почему-то не закрылось, `Veil` вернёт ему видимость.
        let t = Instant::now();
        while alive() && t.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(10));
        }
        if alive()
            && let Some(b) = &bar
        {
            let _ = unsafe { b.AddTab(com) };
        }
        crate::log::write(format!(
            "помощник: {} → Стриж ({}), выделено {}; спрятано за {} мс до показа, папка через {found} мс, шаг {waited}, сбросов {}",
            dir.display(),
            if done {
                "окно убрано"
            } else if as_tab {
                "вкладка"
            } else {
                "новое окно"
            },
            files.len(),
            before.map_or("?".into(), |b| b.to_string()),
            RESETS.swap(0, Ordering::Relaxed),
        ));
    }

    type Found = (Option<PathBuf>, Vec<PathBuf>);

    /// `step` — докуда дошли в неудачный раз: по журналу видно, чего ждали.
    unsafe fn peek(h: isize, step: &mut u8) -> Option<Found> {
        unsafe {
            let all: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL).ok()?;
            let mut at = 1;
            let r = (|| {
                // Новые окна — в конце списка; старые, если зависли, задержали бы нас.
                for i in (0..all.Count().ok()?).rev() {
                    let Ok(item) = all.Item(&i.into()) else { continue };
                    let Ok(web) = item.cast::<IWebBrowser2>() else { continue };
                    if web.HWND().is_ok_and(|x| x.0 as isize == h) {
                        at = 2;
                        let browser: IShellBrowser = web.cast::<IServiceProvider>().ok()?.QueryService(&SID_STopLevelBrowser).ok()?;
                        let view: IFolderView = browser.QueryActiveShellView().ok()?.cast().ok()?;
                        at = 3;
                        let folder: IPersistFolder2 = view.GetFolder().ok()?;
                        let id = folder.GetCurFolder().ok()?;
                        let mut b = vec![0u16; 32768];
                        let ok = SHGetPathFromIDListEx(id, &mut b, Default::default()).as_bool();
                        CoTaskMemFree(Some(id as *const _));
                        let n = b.iter().position(|c| *c == 0).unwrap_or(0);
                        let dir = (ok && n > 0).then(|| PathBuf::from(std::ffi::OsString::from_wide(&b[..n])));
                        return Some((dir, selection(&view).unwrap_or_default()));
                    }
                }
                None
            })();
            if r.is_none() {
                *step = at;
            }
            r
        }
    }

    unsafe fn selection(view: &IFolderView) -> Option<Vec<PathBuf>> {
        unsafe {
            let items: IShellItemArray = view.Items(SVGIO_SELECTION).ok()?;
            let mut v = Vec::new();
            for i in 0..items.GetCount().ok()?.min(50) {
                let Ok(s) = items.GetItemAt(i).and_then(|x| x.GetDisplayName(SIGDN_FILESYSPATH)) else { continue };
                v.push(PathBuf::from(std::ffi::OsString::from_wide(s.as_wide())));
                CoTaskMemFree(Some(s.0 as *const _));
            }
            Some(v)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// Полный круг с настоящим окном: помощник находит окно по классу и не трогает то, что не узнал.
        #[test]
        fn veil_hides_and_restores() {
            unsafe {
                let (c, t) = (wide("STATIC"), wide("проба"));
                let null = std::ptr::null_mut();
                let w = CreateWindowExW(0, c.as_ptr(), t.as_ptr(), WS_POPUP, 0, 0, 50, 50, null, null, null, std::ptr::null());
                assert!(!w.is_null());
                let h = w as isize;
                assert!(!is_veiled(h));
                veil(h);
                assert!(is_veiled(h));
                drop(Veil(h));
                assert!(!is_veiled(h));
                assert_eq!(GetWindowLongPtrW(w, GWL_EXSTYLE) & WS_EX_LAYERED as isize, 0);
                DestroyWindow(w);
            }
        }

        /// На команду, которую проводник не понял, он открывает «Документы» — это не новая просьба.
        #[test]
        fn documents_window_answers_the_same_request() {
            let ask = |d: &str| ASKED.lock().unwrap().push((Instant::now(), PathBuf::from(d)));
            let docs = dirs::document_dir().unwrap();
            assert!(!take_asked(&docs), "просьбы не было");
            ask("C:\\Моды");
            assert!(!take_asked(Path::new("C:\\Другая")));
            assert!(take_asked(&docs) && !take_asked(&docs), "ответ одноразовый");
            ask("C:\\Моды");
            assert!(take_asked(Path::new("c:\\моды\\")) && !expected());
        }

        /// Помощника нет, а окно осталось спрятанным: сторож его показывает.
        #[test]
        fn guard_reveals_forgotten_windows() {
            unsafe {
                let class = wide(EXPLORER);
                let mut c: WNDCLASSW = std::mem::zeroed();
                c.lpfnWndProc = Some(DefWindowProcW);
                c.lpszClassName = class.as_ptr();
                RegisterClassW(&c);
                let null = std::ptr::null_mut();
                let w = CreateWindowExW(0, class.as_ptr(), class.as_ptr(), WS_POPUP, 0, 0, 50, 50, null, null, null, std::ptr::null());
                assert!(!w.is_null());
                veil(w as isize);
                assert!(is_veiled(w as isize));
                guard_main(&["0".into()]);
                assert!(!is_veiled(w as isize));
                DestroyWindow(w);
            }
        }

        #[test]
        fn autostart_ownership() {
            // No writes to the actual Run key, even with a test-only name.
            let expected = command().unwrap();
            assert!(owns_run(Some(&expected), &expected));
            assert!(!owns_run(Some(r#""C:\other\Strizh.exe" --watch"#), &expected));
            assert!(!owns_run(None, &expected));
        }
    }
}

pub use imp::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_real_folders_and_their_files() {
        let t = tempfile::tempdir().unwrap();
        let (d, f) = (t.path().to_path_buf(), t.path().join("мод.txt"));
        std::fs::write(&f, "1").unwrap();
        assert!(fits(&d) && !fits(&d.join("нет")) && !fits(&f), "обычный файл — не папка");
        let list = d.join("sel.txt");
        write_selection(&list, &d, &[f.clone(), d.join("sub").join("чужой")]).unwrap();
        assert_eq!(read_selection(&list, Duration::ZERO), [f]);
        assert!(!list.exists());
        assert!(read_selection(&list, Duration::from_millis(30)).is_empty());
        let os = |v: &[&Path]| v.iter().map(|p| p.as_os_str().to_owned()).collect::<Vec<_>>();
        assert_eq!(parse_show(&os(&[&d])), Some((d.clone(), None)));
        assert_eq!(parse_show(&os(&[&d, Path::new(LATER), &list])), Some((d.clone(), Some(list))));
        assert_eq!(parse_show(&os(&[&d.join("нет")])), None);
        assert_eq!(parse_show(&[]), None);
    }

    /// Пути начинаются с буквы диска, поэтому проверяем только в Windows.
    #[cfg(windows)]
    #[test]
    fn reads_explorer_commands() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("Моды GTA");
        std::fs::create_dir(&d).unwrap();
        let f = d.join("а б.txt");
        std::fs::write(&f, "1").unwrap();
        let (ds, fs) = (d.display().to_string(), f.display().to_string());
        let folder = Some((d.clone(), vec![]));
        let file = Some((d.clone(), vec![f.clone()]));
        for (cmd, want) in [
            (format!("explorer.exe \"{ds}\""), folder.clone()),
            (format!("explorer {ds}"), folder.clone()),
            (format!("\"C:\\Windows\\explorer.exe\" {ds}"), folder.clone()),
            (format!("explorer.exe /e,\"{ds}\""), folder.clone()),
            (format!("explorer.exe /n, /e, {ds}"), folder),
            (format!("explorer.exe /select,\"{fs}\""), file.clone()),
            (format!("explorer.exe \"/select,{fs}\""), file.clone()),
            (format!("explorer.exe /select, {fs}"), file),
            (format!("explorer.exe \"{fs}\""), None),
            (format!("explorer.exe /select,\"{fs}.нет\""), None),
            (format!("explorer.exe /root,\"{ds}\""), None),
            ("explorer.exe".into(), None),
            ("C:\\Windows\\Explorer.EXE".into(), None),
            ("explorer.exe shell:RecycleBinFolder".into(), None),
            ("explorer.exe .".into(), None),
            ("C:\\Windows\\explorer.exe /factory,{75dff2b7-6936-4c06-a8bb-676a7b00b24b} -Embedding".into(), None),
        ] {
            assert_eq!(parse_command(&cmd), want, "{cmd}");
        }
    }

    #[test]
    fn own_explorer_windows_pass() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("pass");
        assert!(!passed(&p));
        std::fs::write(&p, "").unwrap();
        assert!(passed(&p));
        let old = std::time::SystemTime::now() - Duration::from_secs(60);
        std::fs::File::options().write(true).open(&p).unwrap().set_modified(old).unwrap();
        assert!(!passed(&p));
    }
}
