//! Интеграция с ОС: открытие файлов, свойства, корзина, диски, буфер обмена файлов.
//! На Windows — WinAPI; на других системах — упрощённые аналоги (для разработки и тестов).

use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Drive {
    pub path: PathBuf,
    pub label: String,
    pub letter: String,
    pub total: u64,
    pub free: u64,
    pub kind: DriveKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum DriveKind {
    Fixed,
    Removable,
    Network,
    Optical,
    Other,
}

impl Drive {
    pub fn title(&self) -> String {
        if self.letter.is_empty() { self.label.clone() } else { format!("{} ({})", self.label, self.letter) }
    }
    pub fn used_fraction(&self) -> f32 {
        if self.total == 0 { 0.0 } else { 1.0 - self.free as f32 / self.total as f32 }
    }
}

/// Буфер обмена с файлами: пути + признак «вырезать».
#[derive(Debug, Clone, Default)]
pub struct FileClipboard {
    pub paths: Vec<PathBuf>,
    pub cut: bool,
}

/// Человек отказался удалять то, что нельзя положить в корзину.
pub const REFUSED: &str = "Удаление отменено";

/// Одна запись корзины Windows: файл `$I…` хранит прежний путь, рядом лежит `$R…` с содержимым.
/// Возвращает прежний путь и время удаления.
#[cfg_attr(not(windows), allow(dead_code))]
fn parse_bin_record(b: &[u8]) -> Option<(String, u64)> {
    let num = |at: usize| Some(u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?));
    let from = match num(0)? {
        1 => 24, // Windows 7 и 8
        2 => 28, // Windows 10 и 11: перед путём ещё длина
        _ => return None,
    };
    let w: Vec<u16> = b.get(from..)?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
    Some((String::from_utf16(&w).ok()?, num(16)?))
}

/// Записи корзины `bin`, появившиеся не раньше `from`: прежний путь в нижнем регистре, время, файл записи.
#[cfg_attr(not(windows), allow(dead_code))]
fn bin_records(bin: &Path, from: std::time::SystemTime) -> Vec<(String, u64, PathBuf)> {
    let mut out = Vec::new();
    // Папки корзины других пользователей просто не откроются.
    for user in std::fs::read_dir(bin).into_iter().flatten().flatten() {
        for e in std::fs::read_dir(user.path()).into_iter().flatten().flatten() {
            if !e.file_name().to_string_lossy().starts_with("$I") || e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t < from) {
                continue;
            }
            if let Some((old, at)) = std::fs::read(e.path()).ok().and_then(|b| parse_bin_record(&b)) {
                out.push((old.to_lowercase(), at, e.path()));
            }
        }
    }
    out
}

/// Путь так, как его пишет корзина.
#[cfg_attr(not(windows), allow(dead_code))]
fn bin_key(p: &Path) -> String {
    p.to_string_lossy().trim_start_matches(r"\\?\").to_lowercase()
}

/// Возвращает `paths` на прежние места из корзины `bin` (папка `$Recycle.Bin` диска).
/// Если путь удаляли несколько раз — берёт последний, но не позже `before`. Ответ: что вернуть не удалось и почему.
#[cfg_attr(not(windows), allow(dead_code))]
fn restore_from(bin: &Path, paths: &[PathBuf], before: std::time::SystemTime) -> Vec<(PathBuf, String)> {
    // Время в записи — сотни наносекунд от 1601 года.
    let limit = before.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| (d.as_nanos() / 100) as u64 + 116_444_736_000_000_000);
    let mut last: std::collections::HashMap<String, (u64, PathBuf)> = Default::default();
    for (old, at, info) in bin_records(bin, std::time::UNIX_EPOCH) {
        if at <= limit && last.get(&old).is_none_or(|b| b.0 < at) {
            last.insert(old, (at, info));
        }
    }
    let best: Vec<Option<(u64, PathBuf)>> = paths.iter().map(|p| last.get(&bin_key(p)).cloned()).collect();
    let mut bad = Vec::new();
    for (p, found) in paths.iter().zip(best) {
        let r = match found {
            None => Err("в корзине его уже нет".to_string()),
            Some(_) if std::fs::symlink_metadata(p).is_ok() => Err("на этом месте уже есть файл с таким именем".into()),
            Some((_, info)) => {
                if let Some(d) = p.parent() {
                    let _ = std::fs::create_dir_all(d);
                }
                let name = info.file_name().unwrap_or_default().to_string_lossy().replacen("$I", "$R", 1);
                rename_new(&info.with_file_name(name), p).map_err(|e| crate::ops::humanize_io(&e)).map(|_| {
                    let _ = std::fs::remove_file(&info);
                })
            }
        };
        if let Err(e) = r {
            bad.push((p.clone(), e));
        }
    }
    bad
}

/// Элемент корзины.
#[derive(Debug, Clone, PartialEq)]
pub struct BinItem {
    /// Где лежал.
    pub original: PathBuf,
    /// Где лежит сейчас — внутри корзины.
    pub file: PathBuf,
    pub at: std::time::SystemTime,
    pub size: u64,
    pub is_dir: bool,
}

/// `$I…` рядом с `$R…`.
#[cfg_attr(not(windows), allow(dead_code))]
fn info_of(file: &Path) -> Option<PathBuf> {
    let n = file.file_name()?.to_string_lossy();
    n.starts_with("$R").then(|| file.with_file_name(n.replacen("$R", "$I", 1)))
}

/// Содержимое корзины одного диска.
#[cfg_attr(not(windows), allow(dead_code))]
fn read_bin(bin: &Path) -> Vec<BinItem> {
    let mut out = Vec::new();
    for user in std::fs::read_dir(bin).into_iter().flatten().flatten() {
        for e in std::fs::read_dir(user.path()).into_iter().flatten().flatten() {
            let file = e.path();
            let Some(b) = info_of(&file).and_then(|i| std::fs::read(i).ok()) else { continue };
            let (Some((old, at)), Ok(m)) = (parse_bin_record(&b), std::fs::symlink_metadata(&file)) else { continue };
            let size = u64::from_le_bytes(b[8..16].try_into().unwrap());
            let at =
                std::time::UNIX_EPOCH + std::time::Duration::from_nanos(at.saturating_sub(116_444_736_000_000_000).saturating_mul(100));
            out.push(BinItem { original: old.into(), file, at, size, is_dir: m.is_dir() });
        }
    }
    out
}

/// Возвращает выбранные элементы корзины на прежние места. Ответ: (вернулись, что не вышло).
pub fn bin_restore(items: &[BinItem]) -> (Vec<PathBuf>, Vec<String>) {
    let (mut done, mut bad) = (Vec::new(), Vec::new());
    for i in items {
        let name = i.original.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let Some(dir) = i.original.parent() else { continue };
        let _ = std::fs::create_dir_all(dir);
        // Место занято — возвращаем рядом, под именем с номером: ничего не затираем.
        let to = crate::fs_model::unique_path(dir, &name);
        match rename_new(&i.file, &to) {
            Ok(()) => {
                forget_bin_record(&i.file);
                done.push(to);
            }
            Err(e) => bad.push(format!("«{name}» не возвращён: {}", crate::ops::humanize_io(&e))),
        }
    }
    (done, bad)
}

/// Стирает выбранные элементы корзины навсегда.
pub fn bin_erase(files: &[PathBuf]) -> Result<(), String> {
    let r = crate::ops::delete_permanently(files);
    files.iter().filter(|f| std::fs::symlink_metadata(f).is_err()).for_each(|f| forget_bin_record(f));
    r
}

/// Картинка из буфера обмена приходит как BMP без заголовка файла — дописываем его и сохраняем в PNG.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn dib_to_png(dib: &[u8]) -> Option<Vec<u8>> {
    let u32_at = |i: usize| Some(u32::from_le_bytes(dib.get(i..i + 4)?.try_into().ok()?));
    let head = u32_at(0)?;
    let bits = u16::from_le_bytes(dib.get(14..16)?.try_into().ok()?);
    let (comp, used) = (u32_at(16)?, u32_at(32)?);
    let masks = if head == 40 && comp == 3 { 12 } else { 0 };
    let colors = if used > 0 && bits <= 8 {
        used
    } else if bits <= 8 {
        1u32 << bits
    } else {
        0
    };
    let offset = 14u32.checked_add(head)?.checked_add(masks)?.checked_add(colors.checked_mul(4)?)?;
    let mut b = Vec::with_capacity(dib.len() + 14);
    b.extend(b"BM");
    b.extend((dib.len() as u32 + 14).to_le_bytes());
    b.extend([0; 4]);
    b.extend(offset.to_le_bytes());
    b.extend(dib);
    let img = image::load_from_memory_with_format(&b, image::ImageFormat::Bmp).ok()?;
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(img.to_rgba8()).write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

/// Есть ли среди записей корзины свежая запись об этом пути — см. `not_in_bin`.
#[cfg(test)]
#[test]
fn fresh_bin_records_only() {
    let t = tempfile::tempdir().unwrap();
    std::fs::create_dir(t.path().join("S-1")).unwrap();
    let mut b = 2u64.to_le_bytes().to_vec();
    b.extend([0; 8]);
    b.extend(134_000_000_000_000_000u64.to_le_bytes());
    b.extend(4u32.to_le_bytes());
    b.extend("C:\\Папка\\Отчёт.txt\0".encode_utf16().flat_map(u16::to_le_bytes));
    std::fs::write(t.path().join("S-1").join("$IABC.txt"), b).unwrap();
    let hour = std::time::Duration::from_secs(3600);
    let now = std::time::SystemTime::now();
    let found = bin_records(t.path(), now - hour);
    assert_eq!(found[0].0, bin_key(Path::new(r"\\?\C:\Папка\ОТЧЁТ.txt")));
    assert!(bin_records(t.path(), now + hour).is_empty());
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW};
    use windows_sys::Win32::UI::Shell::{
        FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, SEE_MASK_INVOKEIDLIST,
        SHELLEXECUTEINFOW, SHFILEOPSTRUCTW, SHFileOperationW, ShellExecuteExW, ShellExecuteW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    fn wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn shell_execute(verb: &str, file: &OsStr, params: Option<&OsStr>, dir: Option<&OsStr>) -> Result<(), String> {
        let verb_w = wide(OsStr::new(verb));
        let file_w = wide(file);
        let params_w = params.map(wide);
        let dir_w = dir.map(wide);
        let r = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb_w.as_ptr(),
                file_w.as_ptr(),
                params_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
                dir_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
                SW_SHOWNORMAL,
            )
        } as isize;
        if r > 32 { Ok(()) } else { Err(format!("Windows не смог выполнить действие (код {r})")) }
    }

    pub fn open(path: &Path) -> Result<(), String> {
        shell_execute("open", path.as_os_str(), None, path.parent().map(|p| p.as_os_str()))
    }

    /// Адрес сайта или почты — в программе по умолчанию.
    pub fn open_url(url: &str) -> Result<(), String> {
        shell_execute("open", OsStr::new(url), None, None)
    }

    pub fn run_as_admin(path: &Path) -> Result<(), String> {
        shell_execute("runas", path.as_os_str(), None, path.parent().map(|p| p.as_os_str()))
    }

    pub fn open_with(path: &Path) -> Result<(), String> {
        // Диалог «Открыть с помощью» показывается через rundll32 — так он работает и для файлов без ассоциации.
        let arg = format!("shell32.dll,OpenAs_RunDLL {}", path.display());
        shell_execute("open", &system_exe("rundll32.exe"), Some(OsStr::new(&arg)), None)
    }

    pub fn properties(path: &Path) -> Result<(), String> {
        let verb = wide(OsStr::new("properties"));
        let file = wide(path.as_os_str());
        let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_INVOKEIDLIST;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.nShow = SW_SHOWNORMAL;
        let ok = unsafe { ShellExecuteExW(&mut info) };
        if ok != 0 { Ok(()) } else { Err("Не удалось открыть свойства".into()) }
    }

    pub fn reveal_in_system(path: &Path) -> Result<(), String> {
        crate::watch::let_explorer();
        let arg = format!("/select,\"{}\"", path.display());
        shell_execute("open", &system_exe("explorer.exe"), Some(OsStr::new(&arg)), None)
    }

    /// Программа из папки Windows по полному пути: по одному имени Windows сперва искала бы её
    /// в открытой папке и могла бы запустить чужой файл.
    fn system_exe(tail: &str) -> std::ffi::OsString {
        use windows_sys::Win32::System::SystemInformation::{GetSystemDirectoryW, GetWindowsDirectoryW};
        let mut b = [0u16; 300];
        let n = unsafe {
            match tail {
                "explorer.exe" => GetWindowsDirectoryW(b.as_mut_ptr(), b.len() as u32),
                _ => GetSystemDirectoryW(b.as_mut_ptr(), b.len() as u32),
            }
        } as usize;
        PathBuf::from(<std::ffi::OsString as std::os::windows::ffi::OsStringExt>::from_wide(&b[..n.min(b.len())]))
            .join(tail)
            .into_os_string()
    }

    pub fn open_terminal(dir: &Path) -> Result<(), String> {
        // Черта перед кавычкой («C:\») её отменила бы, а «;» для терминала — конец команды.
        let mut p = dir.display().to_string().replace(';', "\\;");
        if p.ends_with('\\') {
            p.push('\\');
        }
        let d = format!("-d \"{p}\"");
        let wt = dirs::data_local_dir().unwrap_or_default().join(r"Microsoft\WindowsApps\wt.exe");
        // Это особая ссылка: обычная проверка существования на ней не работает.
        if std::fs::symlink_metadata(&wt).is_ok()
            && shell_execute("open", wt.as_os_str(), Some(OsStr::new(&d)), Some(dir.as_os_str())).is_ok()
        {
            return Ok(());
        }
        shell_execute("open", &system_exe(r"WindowsPowerShell\v1.0\powershell.exe"), Some(OsStr::new("-NoExit")), Some(dir.as_os_str()))
    }

    /// В корзину. То, что туда не помещается, Windows без вопроса не сотрёт: FOF_WANTNUKEWARNING.
    pub fn recycle(paths: &[PathBuf]) -> Result<(), String> {
        // pFrom — список путей через \0 с двойным \0 в конце.
        let mut from: Vec<u16> = Vec::new();
        let mut long = false;
        if let Some(p) = paths.iter().find(|p| crate::ops::odd_name(p)) {
            return Err(format!(
                "«{}»: имя кончается точкой или пробелом, корзина Windows его не примет. Сначала переименуйте",
                p.display()
            ));
        }
        for p in paths {
            let abs = std::path::absolute(p).unwrap_or_else(|_| p.clone());
            let before = from.len();
            from.extend(abs.as_os_str().encode_wide());
            long |= from.len() - before >= 260;
            from.push(0);
        }
        from.push(0);
        if long {
            return Err("Путь слишком длинный для корзины Windows. Удалить навсегда можно по Shift+Delete".into());
        }
        let mut op: SHFILEOPSTRUCTW = unsafe { std::mem::zeroed() };
        op.wFunc = FO_DELETE;
        op.pFrom = from.as_ptr();
        op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI | FOF_WANTNUKEWARNING) as u16;
        let r = unsafe { SHFileOperationW(&mut op) };
        if op.fAnyOperationsAborted != 0 || r == 0x75 || r == 1223 {
            Err(REFUSED.into())
        } else if r == 0 {
            Ok(())
        } else {
            Err(match r {
                0x02 | 0x7C => "Не удалось переместить в корзину: элемент не найден".into(),
                0x05 | 0x78 => "Не удалось переместить в корзину: нет доступа".into(),
                0x20 => "Не удалось переместить в корзину: файл занят другой программой".into(),
                _ => format!("Не удалось переместить в корзину (код {r}). Возможно, файл занят"),
            })
        }
    }

    fn drive_of(path: &Path) -> Option<char> {
        use std::path::{Component, Prefix};
        match path.components().next()? {
            Component::Prefix(p) => match p.kind() {
                Prefix::Disk(d) | Prefix::VerbatimDisk(d) => Some(d as char),
                _ => None,
            },
            _ => None,
        }
    }

    fn drive_type(path: &Path) -> u32 {
        // Без буквы — сетевой путь \\сервер\папка.
        drive_of(path).map_or(4, |d| unsafe { GetDriveTypeW(wide(OsStr::new(&format!("{d}:\\"))).as_ptr()) })
    }

    /// Есть ли у диска корзина: у флешек, сетевых дисков и CD её нет.
    pub fn has_bin(path: &Path) -> bool {
        !matches!(drive_type(path), 2 | 4 | 5)
    }

    /// Сетевое место: любое обращение к нему может ждать десятки секунд.
    pub fn is_remote(path: &Path) -> bool {
        !path.as_os_str().is_empty() && path.is_absolute() && drive_type(path) == 4
    }

    /// Наибольший файл для этого диска: у FAT32 это 4 ГБ, у остальных предела нет.
    pub fn max_file(dir: &Path) -> Option<u64> {
        use windows_sys::Win32::Storage::FileSystem::GetVolumePathNameW;
        let (mut root, mut fs) = (vec![0u16; 1024], [0u16; 32]);
        // SAFETY: буферы живут на время вызовов, длины переданы верно.
        let ok = unsafe {
            GetVolumePathNameW(long_path(dir).as_ptr(), root.as_mut_ptr(), root.len() as u32) != 0
                && GetVolumeInformationW(
                    root.as_ptr(),
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    fs.as_mut_ptr(),
                    fs.len() as u32,
                ) != 0
        };
        let n = fs.iter().position(|c| *c == 0).unwrap_or(0);
        let name = String::from_utf16_lossy(&fs[..n]);
        (ok && matches!(name.as_str(), "FAT32" | "FAT")).then_some(u32::MAX as u64)
    }

    /// Этот поток уступает всем остальным и процессор, и диск.
    pub fn background_thread() {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN};
        // SAFETY: меняем только собственный поток.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) };
    }

    /// Сколько миллисекунд прошло с запуска программы и сколько мегабайт она занимает.
    pub fn usage() -> Option<(u64, u64)> {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
        use windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
        let n = |t: FILETIME| (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64;
        // SAFETY: все структуры свои, размер передан верно.
        unsafe {
            let me = GetCurrentProcess();
            let (mut born, mut now, mut z, mut z2, mut z3): (FILETIME, FILETIME, FILETIME, FILETIME, FILETIME) = std::mem::zeroed();
            let mut m: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
            m.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
            GetSystemTimeAsFileTime(&mut now);
            let ok = GetProcessTimes(me, &mut born, &mut z, &mut z2, &mut z3) != 0 && K32GetProcessMemoryInfo(me, &mut m, m.cb) != 0;
            ok.then(|| (n(now).saturating_sub(n(born)) / 10_000, m.WorkingSetSize as u64 >> 20))
        }
    }

    /// Точная версия Windows, например «Windows 11, сборка 26100».
    pub fn os_version() -> String {
        #[repr(C)]
        struct Info {
            size: u32,
            major: u32,
            minor: u32,
            build: u32,
            platform: u32,
            text: [u16; 128],
        }
        #[link(name = "ntdll")]
        unsafe extern "system" {
            fn RtlGetVersion(i: *mut Info) -> i32;
        }
        let mut i = Info { size: size_of::<Info>() as u32, major: 0, minor: 0, build: 0, platform: 0, text: [0; 128] };
        unsafe { RtlGetVersion(&mut i) };
        let name = if i.build >= 22000 { "11".to_string() } else { i.major.to_string() };
        format!("Windows {name}, сборка {}", i.build)
    }

    type Fault = fn(String);
    static FAULT: std::sync::OnceLock<Fault> = std::sync::OnceLock::new();

    #[repr(C)]
    struct FaultRecord {
        code: u32,
        flags: u32,
        next: *mut FaultRecord,
        address: *mut core::ffi::c_void,
    }
    #[repr(C)]
    struct FaultInfo {
        record: *mut FaultRecord,
        context: *mut core::ffi::c_void,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetUnhandledExceptionFilter(f: Option<unsafe extern "system" fn(*mut FaultInfo) -> i32>) -> *mut core::ffi::c_void;
        fn GetModuleHandleExW(flags: u32, name: *const u16, h: *mut *mut core::ffi::c_void) -> i32;
        fn GetModuleFileNameW(h: *mut core::ffi::c_void, name: *mut u16, n: u32) -> u32;
        fn SetErrorMode(mode: u32) -> u32;
    }

    unsafe extern "system" fn fault(i: *mut FaultInfo) -> i32 {
        // SAFETY: указатели даёт Windows; программа всё равно сейчас закроется.
        unsafe {
            let (code, at) = ((*(*i).record).code, (*(*i).record).address);
            let mut h = std::ptr::null_mut();
            let mut b = [0u16; 512];
            // 4 — искать по адресу, 2 — не удерживать модуль.
            let n = if GetModuleHandleExW(6, at.cast(), &mut h) != 0 { GetModuleFileNameW(h, b.as_mut_ptr(), b.len() as u32) } else { 0 };
            let name = String::from_utf16_lossy(&b[..n as usize]);
            let name = name.rsplit('\\').next().unwrap_or_default();
            if let Some(f) = FAULT.get() {
                f(format!("Сбой Windows: код {code:#010X}\r\nМесто: {name} + {:#X}", (at as usize).wrapping_sub(h as usize)));
            }
        }
        0 // дальше как обычно
    }

    /// Сообщает о сбое, который случился не в нашем коде: в драйвере или чужом расширении.
    pub fn on_fault(f: Fault) {
        let _ = FAULT.set(f);
        unsafe { SetUnhandledExceptionFilter(Some(fault)) };
    }

    /// Помощник падает молча, без окна Windows.
    pub fn quiet_faults() {
        unsafe { SetErrorMode(0x0001 | 0x0002) };
    }

    /// Скачивает `url`, отдавая данные по частям. Прокси берёт из настроек Windows.
    pub fn http_get(url: &str, sink: &mut dyn FnMut(&[u8]) -> Result<(), String>) -> Result<(), String> {
        use windows_sys::Win32::Networking::WinHttp::*;
        struct H(*mut core::ffi::c_void);
        impl Drop for H {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    unsafe { WinHttpCloseHandle(self.0) };
                }
            }
        }
        let no_net = || "Нет связи с сервером обновлений. Проверьте интернет".to_string();
        let (secure, rest) = match (url.strip_prefix("https://"), url.strip_prefix("http://")) {
            (Some(r), _) => (true, r),
            (_, Some(r)) if cfg!(any(debug_assertions, feature = "wine")) => (false, r),
            _ => return Err(no_net()),
        };
        let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
        let (host, port) = match host.split_once(':') {
            Some((h, p)) => (h, p.parse().unwrap_or(80)),
            None => (host, if secure { 443 } else { 80 }),
        };
        let w = |s: &str| wide(OsStr::new(s));
        let null = std::ptr::null;
        // SAFETY: строки живут до конца функции, дескрипторы закрывает H в обратном порядке.
        unsafe {
            let agent = w(concat!("Strizh/", env!("CARGO_PKG_VERSION")));
            let s = H(WinHttpOpen(agent.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null(), null(), 0));
            if s.0.is_null() {
                return Err(no_net());
            }
            WinHttpSetTimeouts(s.0, 10_000, 10_000, 20_000, 30_000);
            let c = H(WinHttpConnect(s.0, w(host).as_ptr(), port, 0));
            if c.0.is_null() {
                return Err(no_net());
            }
            let flags = if secure { WINHTTP_FLAG_SECURE } else { 0 };
            let q = H(WinHttpOpenRequest(c.0, w("GET").as_ptr(), w(&format!("/{path}")).as_ptr(), null(), null(), std::ptr::null(), flags));
            if q.0.is_null()
                || WinHttpSendRequest(q.0, null(), 0, std::ptr::null(), 0, 0, 0) == 0
                || WinHttpReceiveResponse(q.0, std::ptr::null_mut()) == 0
            {
                return Err(no_net());
            }
            let (mut code, mut n) = (0u32, 4u32);
            let what = WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER;
            WinHttpQueryHeaders(q.0, what, null(), (&raw mut code).cast(), &mut n, std::ptr::null_mut());
            match code {
                200 => {}
                404 => return Err("Выпусков пока нет".into()),
                403 | 429 => return Err("Сервер обновлений просит подождать. Попробуйте позже".into()),
                _ => return Err(format!("Сервер обновлений ответил ошибкой {code}")),
            }
            let mut b = vec![0u8; 64 << 10];
            loop {
                let mut got = 0u32;
                if WinHttpReadData(q.0, b.as_mut_ptr().cast(), b.len() as u32, &mut got) == 0 {
                    return Err("Связь прервалась. Попробуйте ещё раз".into());
                }
                if got == 0 {
                    return Ok(());
                }
                sink(&b[..got as usize])?;
            }
        }
    }

    pub fn free_space(dir: &Path) -> Option<u64> {
        let mut free = 0u64;
        let ok = unsafe { GetDiskFreeSpaceExW(long_path(dir).as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
        (ok != 0).then_some(free)
    }

    /// Путь для WinAPI без предела в 260 знаков.
    pub(crate) fn long_path(p: &Path) -> Vec<u16> {
        let abs = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
        let s = abs.as_os_str();
        let text = s.to_string_lossy();
        if s.len() < 240 || text.starts_with(r"\\?\") {
            return wide(s);
        }
        let mut full = std::ffi::OsString::from(if text.starts_with(r"\\") { r"\\?\UNC" } else { r"\\?\" });
        if text.starts_with(r"\\") {
            let tail: Vec<u16> = s.encode_wide().skip(1).collect();
            full.push(<std::ffi::OsString as std::os::windows::ffi::OsStringExt>::from_wide(&tail));
        } else {
            full.push(s);
        }
        wide(&full)
    }

    /// Копирует большой файл средствами Windows: сохраняются дата, «скрытый», «только чтение» и пометка
    /// «из интернета». `step` получает число готовых байт; false — прервать.
    pub fn copy_big(src: &Path, dst: &Path, step: &mut dyn FnMut(u64) -> bool) -> std::io::Result<()> {
        use windows_sys::Win32::Foundation::HANDLE;
        use windows_sys::Win32::Storage::FileSystem::{COPY_FILE_FAIL_IF_EXISTS, CopyFileExW};
        unsafe extern "system" fn tick(
            _total: i64,
            done: i64,
            _ssize: i64,
            _sdone: i64,
            _stream: u32,
            _why: u32,
            _a: HANDLE,
            _b: HANDLE,
            data: *const core::ffi::c_void,
        ) -> u32 {
            let step = unsafe { &mut *(data as *mut &mut dyn FnMut(u64) -> bool) };
            if step(done.max(0) as u64) { 0 } else { 1 }
        }
        let mut step = step;
        let data = &mut step as *mut &mut dyn FnMut(u64) -> bool as *const core::ffi::c_void;
        let (s, d) = (long_path(src), long_path(dst));
        let ok = unsafe { CopyFileExW(s.as_ptr(), d.as_ptr(), Some(tick), data, std::ptr::null_mut(), COPY_FILE_FAIL_IF_EXISTS) };
        if ok != 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
    }

    /// Переименование, которое не затирает чужой файл и не копирует на другой диск.
    pub fn rename_new(from: &Path, to: &Path) -> std::io::Result<()> {
        use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
        let ok = unsafe { MoveFileExW(long_path(from).as_ptr(), long_path(to).as_ptr(), 0) };
        if ok != 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
    }

    static WORKING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    static OLD_PROC: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

    /// Пока идёт копирование, на вопрос «можно выключить компьютер?» отвечаем «нет».
    pub fn guard_shutdown(hwnd: isize) {
        use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CallWindowProcW, DefWindowProcW, GWLP_WNDPROC, SetWindowLongPtrW, WM_QUERYENDSESSION,
        };
        unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            use std::sync::atomic::Ordering::Relaxed;
            if m == WM_QUERYENDSESSION && WORKING.load(Relaxed) {
                return 0;
            }
            // SAFETY: прежний обработчик записан до того, как наш начал получать сообщения; 0 — ещё не записан.
            unsafe {
                match OLD_PROC.load(Relaxed) {
                    0 => DefWindowProcW(h, m, w, l),
                    old => {
                        CallWindowProcW(std::mem::transmute::<isize, windows_sys::Win32::UI::WindowsAndMessaging::WNDPROC>(old), h, m, w, l)
                    }
                }
            }
        }
        unsafe {
            use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW;
            let h = hwnd as HWND;
            OLD_PROC.store(GetWindowLongPtrW(h, GWLP_WNDPROC), std::sync::atomic::Ordering::Relaxed);
            SetWindowLongPtrW(h, GWLP_WNDPROC, proc as *const () as isize);
        }
    }

    pub fn hold_shutdown(hwnd: isize, on: bool) {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn ShutdownBlockReasonCreate(h: *mut core::ffi::c_void, why: *const u16) -> i32;
            fn ShutdownBlockReasonDestroy(h: *mut core::ffi::c_void) -> i32;
        }
        WORKING.store(on, std::sync::atomic::Ordering::Relaxed);
        let h = hwnd as *mut core::ffi::c_void;
        unsafe {
            if on {
                ShutdownBlockReasonCreate(h, wide(OsStr::new("Стриж ещё копирует или переносит файлы")).as_ptr());
            } else {
                ShutdownBlockReasonDestroy(h);
            }
        }
    }

    /// Можно ли сейчас переименовать: не занят ли файл и хватает ли прав. Ничего не меняет.
    pub fn can_rename(p: &Path) -> std::io::Result<()> {
        use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
        let w = long_path(p);
        if unsafe { MoveFileExW(w.as_ptr(), w.as_ptr(), 0) } != 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
    }

    /// Номер файла на диске: у жёстких ссылок он общий.
    pub fn file_id(p: &Path) -> Option<(u64, u64)> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
        let f = std::fs::File::open(p).ok()?;
        let mut i: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        let ok = unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut i) } != 0;
        ok.then_some((i.dwVolumeSerialNumber as u64, (i.nFileIndexHigh as u64) << 32 | i.nFileIndexLow as u64))
    }

    /// Точный путь: Windows не отбрасывает точки и пробелы на конце имени.
    pub fn verbatim(p: &Path) -> PathBuf {
        let s = p.as_os_str().to_string_lossy();
        if !p.is_absolute() || s.starts_with(r"\\?\") {
            return p.to_path_buf();
        }
        let mut full = std::ffi::OsString::new();
        match s.starts_with(r"\\") {
            true => {
                full.push(r"\\?\UNC");
                let tail: Vec<u16> = p.as_os_str().encode_wide().skip(1).collect();
                full.push(<std::ffi::OsString as std::os::windows::ffi::OsStringExt>::from_wide(&tail));
            }
            false => {
                full.push(r"\\?\");
                full.push(p);
            }
        }
        full.into()
    }

    /// Один ли это том: переименование между папками тогда мгновенное.
    pub fn same_disk(a: &Path, b: &Path) -> bool {
        use windows_sys::Win32::Storage::FileSystem::GetVolumePathNameW;
        let root = |p: &Path| {
            let mut v = vec![0u16; 1024];
            let ok = unsafe { GetVolumePathNameW(long_path(p).as_ptr(), v.as_mut_ptr(), v.len() as u32) };
            let n = v.iter().position(|c| *c == 0).unwrap_or(0);
            (ok != 0).then(|| String::from_utf16_lossy(&v[..n]).trim_start_matches(r"\\?\").to_lowercase())
        };
        matches!((root(a), root(b)), (Some(x), Some(y)) if x == y)
    }

    /// Переносит на скопированную папку дату и свойства («скрытая», «системная», «только чтение»).
    pub fn copy_dir_props(src: &Path, dst: &Path, moving: bool) {
        use std::os::windows::fs::{FileTimesExt, MetadataExt, OpenOptionsExt};
        use windows_sys::Win32::Storage::FileSystem::SetFileAttributesW;
        let Ok(m) = std::fs::metadata(src) else { return };
        // FILE_WRITE_ATTRIBUTES и FILE_FLAG_BACKUP_SEMANTICS: иначе папку не открыть.
        if let Ok(f) = std::fs::OpenOptions::new().access_mode(0x100).custom_flags(0x0200_0000).open(dst) {
            let mut t = std::fs::FileTimes::new();
            if let Ok(x) = m.modified() {
                t = t.set_modified(x);
            }
            if moving && let Ok(x) = m.created() {
                t = t.set_created(x);
            }
            let _ = f.set_times(t);
        }
        // Только чтение, скрытая, системная, архивная, не индексировать.
        let a = m.file_attributes() & 0x2027;
        if a != 0 {
            unsafe { SetFileAttributesW(long_path(dst).as_ptr(), a) };
        }
    }

    const ZONE: &str = ":Zone.Identifier";

    /// Пометка «файл из интернета», по которой Windows предупреждает перед запуском.
    pub fn web_mark(path: &Path) -> Option<Vec<u8>> {
        let mut s = path.as_os_str().to_os_string();
        s.push(ZONE);
        std::fs::read(s).ok().filter(|b| !b.is_empty() && b.len() < 64 << 10)
    }

    pub fn put_web_mark(path: &Path, mark: &[u8]) {
        let mut s = path.as_os_str().to_os_string();
        s.push(ZONE);
        let _ = std::fs::write(s, mark);
    }

    /// Возвращает удалённое из корзины на прежние места.
    pub fn restore(paths: &[PathBuf], before: std::time::SystemTime) -> Vec<(PathBuf, String)> {
        let mut left: std::collections::BTreeMap<Option<char>, Vec<PathBuf>> = Default::default();
        for p in paths {
            left.entry(drive_of(p)).or_default().push(p.clone());
        }
        let mut bad = Vec::new();
        for (d, v) in left {
            match d {
                Some(d) => bad.extend(restore_from(Path::new(&format!("{d}:\\$Recycle.Bin")), &v, before)),
                None => bad.extend(v.into_iter().map(|p| (p, "у сетевых папок нет корзины".to_string()))),
            }
        }
        bad
    }

    /// Что из удалённого начиная с `from` в корзину не попало, хотя с прежнего места исчезло.
    pub fn not_in_bin(paths: &[PathBuf], from: std::time::SystemTime) -> Vec<PathBuf> {
        let gone: Vec<&PathBuf> = paths.iter().filter(|p| std::fs::symlink_metadata(p).is_err()).collect();
        let drives: std::collections::BTreeSet<char> = gone.iter().filter_map(|p| drive_of(p)).collect();
        // Часы файловой системы могут чуть отставать.
        let from = from - std::time::Duration::from_secs(5);
        let kept: std::collections::HashSet<String> =
            drives.iter().flat_map(|d| bin_records(Path::new(&format!("{d}:\\$Recycle.Bin")), from)).map(|r| r.0).collect();
        // Корзину этого диска прочитать не удалось — ничего не утверждаем.
        let known = |d: char| {
            let own = std::fs::read_dir(format!("{d}:\\$Recycle.Bin")).into_iter().flatten().flatten();
            own.into_iter().any(|u| std::fs::read_dir(u.path()).is_ok())
        };
        let known: std::collections::BTreeSet<char> = drives.into_iter().filter(|d| known(*d)).collect();
        gone.into_iter().filter(|p| drive_of(p).is_some_and(|d| known.contains(&d)) && !kept.contains(&bin_key(p))).cloned().collect()
    }

    pub fn bin_items() -> Vec<BinItem> {
        let mut v = Vec::new();
        for d in 'A'..='Z' {
            let root = format!("{d}:\\");
            if unsafe { GetDriveTypeW(wide(OsStr::new(&root)).as_ptr()) } == 3 {
                v.extend(read_bin(&Path::new(&root).join("$Recycle.Bin")));
            }
        }
        v
    }

    pub(super) fn forget_bin_record(file: &Path) {
        if let Some(i) = info_of(file) {
            let _ = std::fs::remove_file(i);
        }
    }

    pub fn bin_empty() -> Result<(), String> {
        use windows_sys::Win32::UI::Shell::{SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND, SHEmptyRecycleBinW};
        let f = SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND;
        let r = unsafe { SHEmptyRecycleBinW(std::ptr::null_mut(), std::ptr::null(), f) };
        // Пустую корзину Windows тоже считает ошибкой.
        if r == 0 || bin_items().is_empty() {
            Ok(())
        } else {
            Err(format!("Не удалось очистить корзину (код {r:#x})"))
        }
    }

    /// Запускает эту же программу с правами администратора (с запросом Windows) и ждёт конца.
    pub fn run_elevated(args: &[std::ffi::OsString]) -> Result<(), String> {
        use windows_sys::Win32::Foundation::{CloseHandle, GetLastError};
        use windows_sys::Win32::System::Threading::{INFINITE, WaitForSingleObject};
        use windows_sys::Win32::UI::Shell::SEE_MASK_NOCLOSEPROCESS;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let line = args.iter().map(|a| format!("\"{}\"", a.to_string_lossy())).collect::<Vec<_>>().join(" ");
        let (verb, file, params) = (wide(OsStr::new("runas")), wide(exe.as_os_str()), wide(OsStr::new(&line)));
        let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = params.as_ptr();
        info.nShow = 0;
        if unsafe { ShellExecuteExW(&mut info) } == 0 {
            let e = unsafe { GetLastError() };
            return Err(if e == 1223 {
                "Права администратора не выданы".into()
            } else {
                format!("Не удалось запросить права (код {e})")
            });
        }
        if !info.hProcess.is_null() {
            unsafe {
                WaitForSingleObject(info.hProcess, INFINITE);
                CloseHandle(info.hProcess);
            }
        }
        Ok(())
    }

    /// Ярлык на `target` в папке `dir`.
    pub fn create_shortcut(target: &Path, dir: &Path) -> Result<PathBuf, String> {
        use windows::Win32::System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile,
        };
        use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
        use windows::core::{Interface, PCWSTR};
        let name = target.file_name().map(|n| n.to_string_lossy().into_owned());
        let name = name.unwrap_or_else(|| format!("Диск {}", target.to_string_lossy().chars().next().unwrap_or('C')));
        let lnk = crate::fs_model::unique_path(dir, &format!("{name} — ярлык.lnk"));
        let (t, out) = (target.to_path_buf(), lnk.clone());
        // COM готовим в своём потоке, чтобы не трогать настройки основного.
        let r = std::thread::spawn(move || -> windows::core::Result<()> {
            unsafe {
                CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
                let r = (|| {
                    let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
                    let p = wide(t.as_os_str());
                    link.SetPath(PCWSTR(p.as_ptr()))?;
                    if let Some(d) = t.parent() {
                        let d = wide(d.as_os_str());
                        link.SetWorkingDirectory(PCWSTR(d.as_ptr()))?;
                    }
                    let f = wide(out.as_os_str());
                    link.cast::<IPersistFile>()?.Save(PCWSTR(f.as_ptr()), true)
                })();
                CoUninitialize();
                r
            }
        });
        match r.join() {
            Ok(Ok(())) => Ok(lnk),
            Ok(Err(e)) if e.code().0 as u32 == 0x8007_0005 => Err("Не удалось создать ярлык: нет доступа".into()),
            Ok(Err(e)) => Err(format!("Не удалось создать ярлык: {}", e.message())),
            Err(_) => Err("Не удалось создать ярлык".into()),
        }
    }

    /// Безопасное извлечение флешки: дописать данные, отключить том и отпустить носитель.
    pub fn eject(root: &Path) -> Result<(), String> {
        use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, FlushFileBuffers, OPEN_EXISTING};
        use windows_sys::Win32::System::IO::DeviceIoControl;
        const LOCK: u32 = 0x0009_0018;
        const DISMOUNT: u32 = 0x0009_0020;
        const REMOVAL: u32 = 0x002D_4804;
        const EJECT: u32 = 0x002D_4808;
        let d = drive_of(root).ok_or("Это не диск")?;
        let dev = wide(OsStr::new(&format!(r"\\.\{d}:")));
        unsafe {
            let share = FILE_SHARE_READ | FILE_SHARE_WRITE;
            let h =
                CreateFileW(dev.as_ptr(), GENERIC_READ | GENERIC_WRITE, share, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut());
            if h == INVALID_HANDLE_VALUE {
                return Err(format!("Диск {d}: не открывается: {}", crate::ops::humanize_io(&std::io::Error::last_os_error())));
            }
            let ctl = |code: u32, data: Option<u8>| {
                let mut n = 0;
                let (p, len) = data.as_ref().map_or((std::ptr::null(), 0), |b| (b as *const u8 as _, 1));
                DeviceIoControl(h, code, p, len, std::ptr::null_mut(), 0, &mut n, std::ptr::null_mut()) != 0
            };
            FlushFileBuffers(h);
            // Другая программа может держать файл пару секунд — пробуем несколько раз.
            let locked = (0..12).any(|i| {
                if i > 0 {
                    std::thread::sleep(std::time::Duration::from_millis(250));
                }
                ctl(LOCK, None)
            });
            let r = if !locked {
                Err(format!("Диск {d}: занят: закройте файлы и программы, которые им пользуются"))
            } else if ctl(DISMOUNT, None) && {
                ctl(REMOVAL, Some(0));
                ctl(EJECT, None)
            } {
                Ok(())
            } else {
                Err(format!("Windows не смогла извлечь диск {d}:"))
            };
            CloseHandle(h);
            r
        }
    }

    /// Картинка из буфера обмена в формате PNG.
    pub fn clipboard_image() -> Option<Vec<u8>> {
        use clipboard_win::{Clipboard, raw};
        let _c = Clipboard::new_attempts(5).ok()?;
        let mut v = Vec::new();
        if let Some(f) = raw::register_format("PNG")
            && raw::get_vec(f.get(), &mut v).is_ok()
            && v.starts_with(b"\x89PNG")
        {
            return Some(v);
        }
        for f in [8, 17] {
            v.clear();
            if raw::get_vec(f, &mut v).is_ok()
                && let Some(p) = dib_to_png(&v)
            {
                return Some(p);
            }
        }
        None
    }

    /// Номер содержимого буфера: растёт при каждом изменении любой программой.
    pub fn clipboard_seq() -> u32 {
        unsafe { windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber() }
    }

    pub fn drives() -> Vec<Drive> {
        let mask = unsafe { GetLogicalDrives() };
        let mut out = Vec::new();
        for i in 0..26u32 {
            if mask & (1 << i) == 0 {
                continue;
            }
            let letter = (b'A' + i as u8) as char;
            let root = format!("{letter}:\\");
            let root_w = wide(OsStr::new(&root));
            let kind = match unsafe { GetDriveTypeW(root_w.as_ptr()) } {
                2 => DriveKind::Removable,
                3 => DriveKind::Fixed,
                4 => DriveKind::Network,
                5 => DriveKind::Optical,
                _ => DriveKind::Other,
            };
            let mut name = [0u16; 261];
            let has_label = unsafe {
                GetVolumeInformationW(
                    root_w.as_ptr(),
                    name.as_mut_ptr(),
                    name.len() as u32,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    0,
                )
            } != 0;
            let label = if has_label {
                let n = name.iter().position(|&c| c == 0).unwrap_or(0);
                String::from_utf16_lossy(&name[..n])
            } else {
                String::new()
            };
            let label = if label.is_empty() {
                match kind {
                    DriveKind::Fixed => "Локальный диск",
                    DriveKind::Removable => "USB-накопитель",
                    DriveKind::Network => "Сетевой диск",
                    DriveKind::Optical => "DVD-дисковод",
                    DriveKind::Other => "Диск",
                }
                .to_string()
            } else {
                label
            };
            let (mut free, mut total) = (0u64, 0u64);
            unsafe {
                GetDiskFreeSpaceExW(root_w.as_ptr(), &mut free, &mut total, std::ptr::null_mut());
            }
            // Пустые гнёзда карт памяти и уже извлечённые флешки не показываем.
            if kind == DriveKind::Removable && total == 0 && !has_label {
                continue;
            }
            out.push(Drive { path: PathBuf::from(&root), label, letter: format!("{letter}:"), total, free, kind });
        }
        out
    }

    pub fn read_file_clipboard() -> Option<FileClipboard> {
        use clipboard_win::{Clipboard, raw};
        let _c = Clipboard::new_attempts(5).ok()?;
        let mut names: Vec<String> = Vec::new();
        raw::get_file_list(&mut names).ok()?;
        let paths: Vec<PathBuf> = names.into_iter().map(PathBuf::from).collect();
        if paths.is_empty() {
            return None;
        }
        let mut cut = false;
        if let Some(fmt) = raw::register_format("Preferred DropEffect") {
            let mut v = Vec::new();
            if raw::get_vec(fmt.get(), &mut v).is_ok() && v.len() >= 4 {
                cut = u32::from_le_bytes([v[0], v[1], v[2], v[3]]) & 2 != 0;
            }
        }
        Some(FileClipboard { paths, cut })
    }

    pub fn write_file_clipboard(paths: &[PathBuf], cut: bool) -> Result<(), String> {
        use clipboard_win::{Clipboard, raw};
        let _c = Clipboard::new_attempts(10).map_err(|e| e.to_string())?;
        let strs: Vec<String> = paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();
        raw::set_file_list(&strs).map_err(|e| e.to_string())?;
        if let Some(fmt) = raw::register_format("Preferred DropEffect") {
            let effect: u32 = if cut { 2 } else { 5 }; // MOVE или COPY|LINK, как у проводника
            let _ = raw::set_without_clear(fmt.get(), &effect.to_le_bytes());
        }
        Ok(())
    }

    pub fn clipboard_text() -> Option<String> {
        clipboard_win::get_clipboard_string().ok()
    }

    /// Красит заголовок окна в цвет полосы вкладок (Windows 11) и включает тёмную рамку.
    pub fn style_titlebar(hwnd: isize, dark: bool, caption: [u8; 3], text: [u8; 3]) {
        use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
        const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
        const DWMWA_CAPTION_COLOR: u32 = 35;
        const DWMWA_TEXT_COLOR: u32 = 36;
        let h = hwnd as *mut core::ffi::c_void;
        let dark_v: i32 = dark as i32;
        let cap: u32 = caption[0] as u32 | (caption[1] as u32) << 8 | (caption[2] as u32) << 16;
        let txt: u32 = text[0] as u32 | (text[1] as u32) << 8 | (text[2] as u32) << 16;
        unsafe {
            DwmSetWindowAttribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark_v as *const i32 as _, 4);
            // На Windows 10 эти атрибуты не поддерживаются — вызов просто ничего не делает.
            DwmSetWindowAttribute(h, DWMWA_CAPTION_COLOR, &cap as *const u32 as _, 4);
            DwmSetWindowAttribute(h, DWMWA_TEXT_COLOR, &txt as *const u32 as _, 4);
        }
    }

    /// Включены ли анимации в Windows (Параметры → Специальные возможности → Визуальные эффекты).
    pub fn animations_enabled() -> bool {
        use windows_sys::Win32::UI::WindowsAndMessaging::{SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW};
        let mut on: i32 = 1;
        let ok = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, &mut on as *mut i32 as _, 0) };
        ok == 0 || on != 0
    }

    /// Цвет из «Параметры → Персонализация → Цвета».
    pub fn accent_color() -> Option<[u8; 3]> {
        use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
        let key = wide(OsStr::new("Software\\Microsoft\\Windows\\DWM"));
        let name = wide(OsStr::new("AccentColor"));
        let (mut v, mut n) = (0u32, 4u32);
        let r = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                &mut v as *mut u32 as _,
                &mut n,
            )
        };
        (r == 0).then_some([v as u8, (v >> 8) as u8, (v >> 16) as u8])
    }

    /// Сколько строк прокручивать за щелчок колеса (настройка мыши в Windows).
    pub fn wheel_lines() -> f32 {
        use windows_sys::Win32::UI::WindowsAndMessaging::{SPI_GETWHEELSCROLLLINES, SystemParametersInfoW};
        let mut n: u32 = 3;
        let ok = unsafe { SystemParametersInfoW(SPI_GETWHEELSCROLLLINES, 0, &mut n as *mut u32 as _, 0) };
        // u32::MAX — «на экран за раз».
        if ok == 0 || n == 0 { 3.0 } else { n.min(10) as f32 }
    }

    pub fn fatal_error(text: &str) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
        let t = wide(OsStr::new(text));
        let c = wide(OsStr::new("Стриж"));
        unsafe {
            MessageBoxW(std::ptr::null_mut(), t.as_ptr(), c.as_ptr(), MB_OK | MB_ICONERROR);
        }
    }

    // ---------- перетаскивание наружу (OLE) ----------

    /// Освобождает COM-объект через IUnknown::Release (третий слот vtable).
    unsafe fn com_release(obj: *mut core::ffi::c_void) {
        if obj.is_null() {
            return;
        }
        unsafe {
            let vtbl = *(obj as *const *const usize);
            let release: unsafe extern "system" fn(*mut core::ffi::c_void) -> u32 = std::mem::transmute(*vtbl.add(2));
            release(obj);
        }
    }

    /// Курсор вне клиентской области окна?
    pub fn cursor_outside_window(hwnd: isize) -> bool {
        use windows_sys::Win32::Foundation::{POINT, RECT};
        use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
        use windows_sys::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, GetClientRect, GetCursorPos, WindowFromPoint};
        let h = hwnd as *mut core::ffi::c_void;
        unsafe {
            let mut pt = POINT { x: 0, y: 0 };
            let mut rc: RECT = std::mem::zeroed();
            if GetCursorPos(&mut pt) == 0 || GetClientRect(h, &mut rc) == 0 {
                return false;
            }
            // Поверх нас может лежать чужое окно «всегда сверху»: бросают уже в него.
            let top = GetAncestor(WindowFromPoint(pt), GA_ROOT);
            if !top.is_null() && top != h {
                return true;
            }
            let mut tl = POINT { x: rc.left, y: rc.top };
            ClientToScreen(h, &mut tl);
            let (w, hh) = (rc.right - rc.left, rc.bottom - rc.top);
            pt.x < tl.x || pt.y < tl.y || pt.x >= tl.x + w || pt.y >= tl.y + hh
        }
    }

    /// Позиция курсора в клиентской области окна (в физических пикселях).
    /// Во время перетаскивания из другой программы окно не получает движения мыши — берём у системы.
    pub fn cursor_client_pos(hwnd: isize) -> Option<(f32, f32)> {
        use windows_sys::Win32::Foundation::POINT;
        use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
        use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
        let mut pt = POINT { x: 0, y: 0 };
        unsafe {
            if GetCursorPos(&mut pt) == 0 || ScreenToClient(hwnd as *mut core::ffi::c_void, &mut pt) == 0 {
                return None;
            }
        }
        Some((pt.x as f32, pt.y as f32))
    }

    /// Зажата ли левая кнопка мыши прямо сейчас (с учётом смены кнопок местами).
    pub fn primary_button_down() -> bool {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SWAPBUTTON};
        let vk = if unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0 { VK_RBUTTON } else { VK_LBUTTON };
        (unsafe { GetAsyncKeyState(vk as i32) } as u16 & 0x8000) != 0
    }

    /// Kometa больше не активное окно (Alt+Tab, щелчок по панели задач)?
    pub fn window_lost_foreground(hwnd: isize) -> bool {
        use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
        let fg = unsafe { GetForegroundWindow() } as isize;
        fg != 0 && fg != hwnd
    }

    struct WindowRef(isize);

    impl raw_window_handle::HasWindowHandle for WindowRef {
        fn window_handle(&self) -> Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError> {
            let nz = std::num::NonZeroIsize::new(self.0).ok_or(raw_window_handle::HandleError::Unavailable)?;
            let raw = raw_window_handle::RawWindowHandle::Win32(raw_window_handle::Win32WindowHandle::new(nz));
            // SAFETY: окно живёт всё время перетаскивания (вызов синхронный).
            Ok(unsafe { raw_window_handle::WindowHandle::borrow_raw(raw) })
        }
    }

    impl raw_window_handle::HasDisplayHandle for WindowRef {
        fn display_handle(&self) -> Result<raw_window_handle::DisplayHandle<'_>, raw_window_handle::HandleError> {
            Ok(raw_window_handle::DisplayHandle::windows())
        }
    }

    pub fn attrs(path: &Path) -> crate::app::Attrs {
        use windows_sys::Win32::Storage::FileSystem::GetFileAttributesW;
        let a = unsafe { GetFileAttributesW(wide(path.as_os_str()).as_ptr()) };
        if a == u32::MAX { Default::default() } else { crate::app::Attrs { read_only: a & 1 != 0, hidden: a & 2 != 0 } }
    }

    /// Ставит и снимает отдельные пометки, остальные не трогает.
    pub fn change_attrs(path: &Path, add: u32, remove: u32) -> std::io::Result<()> {
        use windows_sys::Win32::Storage::FileSystem::{GetFileAttributesW, SetFileAttributesW};
        let w = long_path(path);
        // SAFETY: строка заканчивается нулём и живёт до конца вызова.
        let ok = unsafe {
            let a = GetFileAttributesW(w.as_ptr());
            // Менять можно только обычные пометки: остальные ставит сама система.
            const SETTABLE: u32 = 0x1 | 0x2 | 0x4 | 0x20 | 0x80 | 0x100 | 0x1000 | 0x2000 | 0x8_0000 | 0x10_0000;
            a != u32::MAX && SetFileAttributesW(w.as_ptr(), (a & SETTABLE & !remove) | add) != 0
        };
        if ok { Ok(()) } else { Err(std::io::Error::last_os_error()) }
    }

    pub fn set_attrs(path: &Path, v: crate::app::Attrs) -> Result<(), String> {
        use windows_sys::Win32::Storage::FileSystem::{GetFileAttributesW, SetFileAttributesW};
        let w = wide(path.as_os_str());
        let ok = unsafe {
            let a = GetFileAttributesW(w.as_ptr());
            // Меняем только эти два флага, остальные (системный, архивный) не трогаем.
            a != u32::MAX && SetFileAttributesW(w.as_ptr(), (a & !3) | v.read_only as u32 | (v.hidden as u32) << 1) != 0
        };
        if ok { Ok(()) } else { Err("Windows не разрешила изменить атрибуты".into()) }
    }

    /// Убирает префикс `\\?\` — оболочка Windows такие пути не понимает.
    fn shell_friendly(p: &Path) -> PathBuf {
        let s = p.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            PathBuf::from(format!(r"\\{rest}"))
        } else if let Some(rest) = s.strip_prefix(r"\\?\") {
            PathBuf::from(rest)
        } else {
            p.to_path_buf()
        }
    }

    /// Системное перетаскивание файлов в другие программы (браузер, мессенджеры, рабочий стол).
    /// Данные — стандартный объект оболочки Windows (как у проводника, с CF_HDROP), поэтому
    /// их принимают и браузеры, и Electron-приложения. Блокирует поток до отпускания кнопки.
    /// Возвращает true, если файлы куда-то бросили.
    pub fn start_os_drag(hwnd: isize, paths: &[PathBuf], mv: bool, preview_png: Option<Vec<u8>>) -> Result<bool, String> {
        let files: Vec<PathBuf> = paths.iter().map(|p| shell_friendly(&std::path::absolute(p).unwrap_or_else(|_| p.clone()))).collect();
        crate::log::write(format!(
            "os-drag: старт, {} шт., первый: {:?}, режим {}",
            files.len(),
            files.first(),
            if mv { "move" } else { "copy" }
        ));
        let _own = crate::drop_in::OwnDrag::start();
        let image = drag::Image::Raw(preview_png.unwrap_or_default());
        let options = drag::Options {
            skip_animatation_on_cancel_or_failure: false,
            mode: if mv { drag::DragMode::Move } else { drag::DragMode::Copy },
        };
        let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let f2 = flag.clone();
        let r = drag::start_drag(
            &WindowRef(hwnd),
            drag::DragItem::Files(files),
            image,
            move |res, _pos| {
                if matches!(res, drag::DragResult::Dropped) {
                    f2.store(true, std::sync::atomic::Ordering::Relaxed);
                }
            },
            options,
        );
        let dropped = flag.load(std::sync::atomic::Ordering::Relaxed);
        match r {
            Ok(()) => {
                crate::log::write(format!("os-drag: завершено, брошено: {dropped}"));
                Ok(dropped)
            }
            Err(e) => {
                crate::log::write(format!("os-drag: ошибка {e}"));
                Err(format!("Не удалось начать перетаскивание: {e}"))
            }
        }
    }

    // ---------- иконки и миниатюры из оболочки Windows ----------

    const IID_ISHELLITEMIMAGEFACTORY: windows_sys::core::GUID = windows_sys::core::GUID::from_u128(0xbcc18b79_ba16_442f_80c4_8a59c30c463b);

    thread_local! {
        #[allow(clippy::missing_const_for_thread_local)]
        static COM_READY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// Миниатюра или иконка файла от Windows (как в проводнике): видео, PDF, ярлыки, программы.
    /// Возвращает (ширина, высота, RGBA с предумноженной альфой).
    pub fn shell_image(path: &Path, size: u32, icon_only: bool) -> Option<(usize, usize, Vec<u8>)> {
        use windows_sys::Win32::Foundation::SIZE;
        use windows_sys::Win32::Graphics::Gdi::{
            BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits, GetObjectW, HBITMAP, ReleaseDC,
        };
        use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx};
        use windows_sys::Win32::UI::Shell::SHCreateItemFromParsingName;
        COM_READY.with(|c| {
            if !c.get() {
                unsafe { CoInitializeEx(std::ptr::null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32) };
                c.set(true);
            }
        });
        let w = wide(path.as_os_str());
        let mut factory: *mut core::ffi::c_void = std::ptr::null_mut();
        let hr = unsafe { SHCreateItemFromParsingName(w.as_ptr(), std::ptr::null_mut(), &IID_ISHELLITEMIMAGEFACTORY, &mut factory) };
        if hr < 0 || factory.is_null() {
            return None;
        }
        // IShellItemImageFactory::GetImage — четвёртый слот vtable (после IUnknown).
        const BIGGERSIZEOK: i32 = 0x1;
        const ICONONLY: i32 = 0x4;
        const THUMBNAILONLY: i32 = 0x8;
        let flags = BIGGERSIZEOK | if icon_only { ICONONLY } else { THUMBNAILONLY };
        let mut hbm: HBITMAP = std::ptr::null_mut();
        let hr = unsafe {
            let vtbl = *(factory as *const *const usize);
            let get_image: unsafe extern "system" fn(*mut core::ffi::c_void, SIZE, i32, *mut HBITMAP) -> i32 =
                std::mem::transmute(*vtbl.add(3));
            let r = get_image(factory, SIZE { cx: size as i32, cy: size as i32 }, flags, &mut hbm);
            com_release(factory);
            r
        };
        if hr < 0 || hbm.is_null() {
            return None;
        }
        unsafe {
            let mut bm: BITMAP = std::mem::zeroed();
            let ok = GetObjectW(hbm, std::mem::size_of::<BITMAP>() as i32, &mut bm as *mut BITMAP as _) != 0;
            let (bw, bh) = (bm.bmWidth.max(0) as usize, bm.bmHeight.unsigned_abs() as usize);
            let res = if ok && bw > 0 && bh > 0 && bw <= 4096 && bh <= 4096 {
                let mut info: BITMAPINFO = std::mem::zeroed();
                info.bmiHeader = BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: bw as i32,
                    biHeight: -(bh as i32), // сверху вниз
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..std::mem::zeroed()
                };
                let mut px = vec![0u8; bw * bh * 4];
                let dc = GetDC(std::ptr::null_mut());
                let lines = GetDIBits(dc, hbm, 0, bh as u32, px.as_mut_ptr() as _, &mut info, DIB_RGB_COLORS);
                ReleaseDC(std::ptr::null_mut(), dc);
                if lines as usize == bh {
                    let opaque = px.chunks_exact(4).all(|c| c[3] == 0);
                    for c in px.chunks_exact_mut(4) {
                        c.swap(0, 2); // BGRA → RGBA
                        if opaque {
                            c[3] = 255;
                        }
                    }
                    Some((bw, bh, px))
                } else {
                    None
                }
            } else {
                None
            };
            DeleteObject(hbm as _);
            res
        }
    }

    // ---------- Kometa как проводник по умолчанию ----------

    const CLASSES: &str = "Software\\Classes";
    const VERB: &str = "Strizh";
    /// «Этот компьютер / Главная» — его открывает Win+E и значок проводника.
    const WIN_E_CLSID: &str = "CLSID\\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}";

    fn reg_set(sub: &str, name: Option<&str>, value: &str) -> Result<(), String> {
        use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegSetKeyValueW};
        let key = wide(OsStr::new(&format!("{CLASSES}\\{sub}")));
        let name_w = name.map(|n| wide(OsStr::new(n)));
        let val = wide(OsStr::new(value));
        let r = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
                REG_SZ,
                val.as_ptr() as _,
                (val.len() * 2) as u32,
            )
        };
        if r == 0 { Ok(()) } else { Err(format!("Не удалось записать в реестр (код {r})")) }
    }

    fn reg_get(sub: &str, name: Option<&str>) -> Option<String> {
        use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
        let key = wide(OsStr::new(&format!("{CLASSES}\\{sub}")));
        let name_w = name.map(|n| wide(OsStr::new(n)));
        let mut buf = [0u16; 1024];
        let mut len = (buf.len() * 2) as u32;
        let r = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr() as _,
                &mut len,
            )
        };
        if r != 0 {
            return None;
        }
        let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
        Some(String::from_utf16_lossy(&buf[..n]))
    }

    /// Заготовки «Создать», которые зарегистрировали программы: расширение, название, содержимое.
    pub fn shell_new() -> Vec<(String, String, crate::create::Fill)> {
        use crate::create::Fill;
        use windows_sys::Win32::System::Registry::{
            HKEY, HKEY_CLASSES_ROOT, KEY_READ, REG_VALUE_TYPE, RRF_RT_ANY, RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW,
        };
        struct Key(HKEY);
        impl Drop for Key {
            fn drop(&mut self) {
                // SAFETY: ключ открыт нами и закрывается один раз.
                unsafe { RegCloseKey(self.0) };
            }
        }
        fn open(at: HKEY, sub: &str) -> Option<Key> {
            let (w, mut h) = (wide(OsStr::new(sub)), std::ptr::null_mut());
            // SAFETY: строка с нулём на конце, `h` — место под результат.
            (unsafe { RegOpenKeyExW(at, w.as_ptr(), 0, KEY_READ, &mut h) } == 0).then_some(Key(h))
        }
        fn subkeys(k: HKEY) -> Vec<String> {
            let mut v = Vec::new();
            for i in 0.. {
                let mut b = [0u16; 256];
                let mut n = b.len() as u32;
                let none = std::ptr::null_mut();
                // SAFETY: длина буфера передана вместе с ним, остальные поля не нужны.
                if unsafe { RegEnumKeyExW(k, i, b.as_mut_ptr(), &mut n, none as _, none as _, none as _, none as _) } != 0 {
                    break;
                }
                v.push(String::from_utf16_lossy(&b[..n as usize]));
            }
            v
        }
        /// Значение как есть и его вид (1, 2 — строка, 3 — двоичные данные).
        fn value(k: HKEY, name: &str) -> Option<(REG_VALUE_TYPE, Vec<u8>)> {
            let n = wide(OsStr::new(name));
            let (mut kind, mut len) = (0, 0u32);
            // SAFETY: сначала узнаём длину, затем читаем в буфер этой длины.
            unsafe {
                if RegGetValueW(k, std::ptr::null(), n.as_ptr(), RRF_RT_ANY, &mut kind, std::ptr::null_mut(), &mut len) != 0
                    || len > 1 << 20
                {
                    return None;
                }
                let mut b = vec![0u8; len as usize + 2];
                len = b.len() as u32;
                if RegGetValueW(k, std::ptr::null(), n.as_ptr(), RRF_RT_ANY, &mut kind, b.as_mut_ptr() as _, &mut len) != 0 {
                    return None;
                }
                b.truncate(len as usize);
                Some((kind, b))
            }
        }
        let text = |b: &[u8]| {
            let w: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
            String::from_utf16_lossy(&w)
        };
        let env = |v: &str| std::env::var_os(v).map(PathBuf::from).unwrap_or_default();
        let dirs = [
            env("APPDATA").join("Microsoft\\Windows\\Templates"),
            env("PROGRAMDATA").join("Microsoft\\Windows\\Templates"),
            env("WINDIR").join("ShellNew"),
        ];
        let fill = |k: &Key| -> Option<Fill> {
            if let Some((_, b)) = value(k.0, "FileName") {
                let p = PathBuf::from(text(&b).trim_matches('"'));
                if p.as_os_str().is_empty() {
                    return None;
                }
                return if p.is_absolute() { Some(p) } else { dirs.iter().map(|d| d.join(&p)).find(|p| p.is_file()) }
                    .filter(|p| p.is_file())
                    .map(Fill::Copy);
            }
            if let Some((kind, b)) = value(k.0, "Data") {
                return Some(Fill::Bytes(if matches!(kind, 1 | 2) { text(&b).into_bytes().into() } else { b.into() }));
            }
            // Пункты с Command запускают чужой мастер — их пропускаем.
            value(k.0, "NullFile").map(|_| Fill::Bytes(Vec::new().into()))
        };
        let mut out = Vec::new();
        for ext in subkeys(HKEY_CLASSES_ROOT).into_iter().filter(|k| k.starts_with('.') && k.len() < 24) {
            let Some(k) = open(HKEY_CLASSES_ROOT, &ext) else { continue };
            let own = open(k.0, "ShellNew").and_then(|s| fill(&s));
            let found = own.or_else(|| subkeys(k.0).iter().find_map(|s| open(k.0, &format!("{s}\\ShellNew")).and_then(|s| fill(&s))));
            if let Some(f) = found {
                let ext = ext[1..].to_lowercase();
                out.push((ext.clone(), type_name(&ext), f));
            }
        }
        out
    }

    /// Как Windows называет файлы с таким расширением.
    fn type_name(ext: &str) -> String {
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL;
        use windows_sys::Win32::UI::Shell::{SHFILEINFOW, SHGFI_TYPENAME, SHGFI_USEFILEATTRIBUTES, SHGetFileInfoW};
        let w = wide(OsStr::new(&format!("a.{ext}")));
        // SAFETY: структура обнулена, размер передан; к диску обращения нет (USEFILEATTRIBUTES).
        let mut i: SHFILEINFOW = unsafe { std::mem::zeroed() };
        unsafe {
            SHGetFileInfoW(
                w.as_ptr(),
                FILE_ATTRIBUTE_NORMAL,
                &mut i,
                std::mem::size_of::<SHFILEINFOW>() as u32,
                SHGFI_TYPENAME | SHGFI_USEFILEATTRIBUTES,
            )
        };
        let n = i.szTypeName.iter().position(|c| *c == 0).unwrap_or(0);
        let s = String::from_utf16_lossy(&i.szTypeName[..n]);
        if s.trim().is_empty() { format!("Файл {}", ext.to_uppercase()) } else { s }
    }

    fn reg_delete_value(sub: &str, name: Option<&str>) {
        use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RegDeleteKeyValueW};
        let key = wide(OsStr::new(&format!("{CLASSES}\\{sub}")));
        let name_w = name.map(|n| wide(OsStr::new(n)));
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr())) };
    }

    fn reg_delete_tree(sub: &str) {
        use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RegDeleteTreeW};
        let key = wide(OsStr::new(&format!("{CLASSES}\\{sub}")));
        unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, key.as_ptr()) };
    }

    fn notify_assoc_changed() {
        use windows_sys::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};
        unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, std::ptr::null(), std::ptr::null()) };
    }

    /// Можно ли этой копии программы обновлять запись о проводнике по умолчанию: запись указывает
    /// на неё саму или на уже удалённый файл. Иначе портативная копия перехватила бы установленную.
    pub fn owns_default_explorer() -> bool {
        let Some(cmd) = reg_get(&format!("Directory\\shell\\{VERB}\\command"), None) else { return true };
        let registered = PathBuf::from(cmd.split('"').nth(1).unwrap_or_default());
        let same = std::env::current_exe().is_ok_and(|e| e.to_string_lossy().to_lowercase() == registered.to_string_lossy().to_lowercase());
        same || !registered.is_file()
    }

    pub fn is_default_explorer() -> bool {
        reg_get("Directory\\shell", None).is_some_and(|v| v.eq_ignore_ascii_case(VERB))
    }

    /// Двойной щелчок по папке, диску и Win+E будут открывать Kometa. Только для текущего пользователя,
    /// права администратора не нужны; выключение полностью возвращает проводник Windows.
    pub fn set_default_explorer(on: bool) -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let exe = exe.display().to_string();
        if on {
            // CompressedFolder — стандартный обработчик .zip («Сжатая ZIP-папка»).
            for class in ["Directory", "Drive", "CompressedFolder"] {
                let verb = format!("{class}\\shell\\{VERB}");
                reg_set(&verb, None, "Открыть в Стриже")?;
                reg_set(&verb, Some("Icon"), &format!("{exe},0"))?;
                reg_set(&format!("{verb}\\command"), None, &format!("\"{exe}\" \"%1\""))?;
                reg_set(&format!("{class}\\shell"), None, VERB)?;
            }
            let cmd = format!("{WIN_E_CLSID}\\shell\\opennewwindow\\command");
            reg_set(&cmd, None, &format!("\"{exe}\""))?;
            reg_set(&cmd, Some("DelegateExecute"), "")?;
        } else {
            for class in ["Directory", "Drive", "CompressedFolder"] {
                let sh = format!("{class}\\shell");
                if reg_get(&sh, None).is_some_and(|v| v.eq_ignore_ascii_case(VERB)) {
                    reg_delete_value(&sh, None);
                }
            }
            reg_delete_tree(WIN_E_CLSID);
            reg_delete_tree(&format!("CompressedFolder\\shell\\{VERB}"));
        }
        notify_assoc_changed();
        Ok(())
    }

    /// Пути вида «::{CLSID}» и «shell:…» (Корзина, Панель управления) открываем в проводнике Windows.
    pub fn open_in_system_explorer(arg: &std::ffi::OsStr) -> Result<(), String> {
        crate::watch::let_explorer();
        shell_execute("open", &system_exe("explorer.exe"), Some(arg), None)
    }

    pub fn clear_file_clipboard() {
        use clipboard_win::{Clipboard, raw};
        if let Ok(_c) = Clipboard::new_attempts(5) {
            let _ = raw::empty();
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    use std::process::Command;

    pub fn open(path: &Path) -> Result<(), String> {
        Command::new("xdg-open").arg(path).spawn().map(|_| ()).map_err(|e| e.to_string())
    }
    pub fn shell_new() -> Vec<(String, String, crate::create::Fill)> {
        vec![("rar".into(), "Архив WinRAR".into(), crate::create::Fill::Bytes(b"Rar!".as_slice().into()))]
    }

    pub fn open_url(url: &str) -> Result<(), String> {
        Command::new("xdg-open").arg(url).spawn().map(|_| ()).map_err(|e| e.to_string())
    }
    pub fn open_with(path: &Path) -> Result<(), String> {
        open(path)
    }
    pub fn attrs(path: &Path) -> crate::app::Attrs {
        let read_only = std::fs::metadata(path).is_ok_and(|m| m.permissions().readonly());
        crate::app::Attrs { read_only, hidden: false }
    }
    pub fn change_attrs(path: &Path, _add: u32, _remove: u32) -> std::io::Result<()> {
        std::fs::symlink_metadata(path).map(|_| ())
    }
    pub fn set_attrs(path: &Path, v: crate::app::Attrs) -> Result<(), String> {
        let mut p = std::fs::metadata(path).map_err(|e| e.to_string())?.permissions();
        p.set_readonly(v.read_only);
        std::fs::set_permissions(path, p).map_err(|e| e.to_string())
    }
    pub fn run_as_admin(path: &Path) -> Result<(), String> {
        open(path)
    }
    pub fn properties(_path: &Path) -> Result<(), String> {
        Err("Свойства доступны только в Windows".into())
    }
    pub fn reveal_in_system(path: &Path) -> Result<(), String> {
        open(path.parent().unwrap_or(path))
    }
    pub fn open_terminal(dir: &Path) -> Result<(), String> {
        Command::new("x-terminal-emulator").current_dir(dir).spawn().map(|_| ()).map_err(|e| e.to_string())
    }
    /// Минимальная корзина по спецификации freedesktop.
    pub fn recycle(paths: &[PathBuf]) -> Result<(), String> {
        let base = dirs::data_local_dir().ok_or("Нет каталога данных")?.join("Trash");
        let files = base.join("files");
        let info = base.join("info");
        std::fs::create_dir_all(&files).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&info).map_err(|e| e.to_string())?;
        for p in paths {
            let name = p.file_name().ok_or("Некорректный путь")?.to_string_lossy().into_owned();
            let target = crate::fs_model::unique_path(&files, &name);
            let tname = target.file_name().unwrap().to_string_lossy().into_owned();
            let abs = std::path::absolute(p).unwrap_or_else(|_| p.clone());
            let now = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%.9f");
            std::fs::write(info.join(format!("{tname}.trashinfo")), format!("[Trash Info]\nPath={}\nDeletionDate={now}\n", abs.display()))
                .map_err(|e| e.to_string())?;
            std::fs::rename(p, &target).map_err(|e| format!("Не удалось переместить в корзину: {}", crate::ops::humanize_io(&e)))?;
        }
        Ok(())
    }
    /// Для проверок: корзины «нет» внутри этой папки.
    pub fn has_bin(path: &Path) -> bool {
        !std::env::var_os("KOMETA_FAKE_NOBIN").is_some_and(|d| path.starts_with(d))
    }
    pub fn is_remote(path: &Path) -> bool {
        std::env::var_os("KOMETA_FAKE_REMOTE").is_some_and(|d| path.starts_with(d))
    }
    pub fn max_file(_dir: &Path) -> Option<u64> {
        None
    }
    pub fn background_thread() {}
    pub fn usage() -> Option<(u64, u64)> {
        let s = std::fs::read_to_string("/proc/self/statm").ok()?;
        Some((0, (s.split(' ').nth(1)?.parse::<u64>().ok()? * 4096) >> 20))
    }
    pub fn os_version() -> String {
        std::env::consts::OS.into()
    }
    pub fn on_fault(_f: fn(String)) {}
    pub fn quiet_faults() {}
    /// Только для проверок интерфейса.
    pub fn http_get(url: &str, sink: &mut dyn FnMut(&[u8]) -> Result<(), String>) -> Result<(), String> {
        let o = std::process::Command::new("curl").args(["-fsSL", url]).output().map_err(|e| e.to_string())?;
        if !o.status.success() {
            return Err("Нет связи с сервером обновлений. Проверьте интернет".into());
        }
        o.stdout.chunks(64 << 10).try_for_each(sink)
    }
    pub fn free_space(_dir: &Path) -> Option<u64> {
        std::env::var("KOMETA_FAKE_FREE").ok()?.parse().ok()
    }
    pub fn copy_big(src: &Path, dst: &Path, step: &mut dyn FnMut(u64) -> bool) -> std::io::Result<()> {
        use std::io::{Read, Write};
        let mut r = std::fs::File::open(src)?;
        let mut w = std::fs::File::create_new(dst)?;
        let (mut buf, mut done) = (vec![0u8; 1 << 20], 0);
        loop {
            let n = r.read(&mut buf)?;
            if n == 0 {
                break;
            }
            w.write_all(&buf[..n])?;
            done += n as u64;
            if !step(done) {
                return Err(std::io::ErrorKind::Interrupted.into());
            }
        }
        let m = r.metadata()?;
        w.set_modified(m.modified()?)?;
        w.set_permissions(m.permissions())
    }
    pub fn rename_new(from: &Path, to: &Path) -> std::io::Result<()> {
        if std::fs::symlink_metadata(to).is_ok() {
            return Err(std::io::ErrorKind::AlreadyExists.into());
        }
        std::fs::rename(from, to)
    }
    pub fn not_in_bin(_paths: &[PathBuf], _from: std::time::SystemTime) -> Vec<PathBuf> {
        Vec::new()
    }
    /// Номер файла на диске: у жёстких ссылок он общий.
    pub fn file_id(p: &Path) -> Option<(u64, u64)> {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(p).ok().map(|m| (m.dev(), m.ino()))
    }
    pub fn guard_shutdown(_hwnd: isize) {}
    pub fn hold_shutdown(_hwnd: isize, _on: bool) {}
    pub fn can_rename(p: &Path) -> std::io::Result<()> {
        std::fs::symlink_metadata(p).map(|_| ())
    }
    pub fn verbatim(p: &Path) -> PathBuf {
        p.to_path_buf()
    }
    pub fn same_disk(a: &Path, b: &Path) -> bool {
        use std::os::unix::fs::MetadataExt;
        let dev = |p: &Path| std::fs::metadata(p.parent()?).ok().map(|m| m.dev());
        dev(a).is_some() && dev(a) == dev(b)
    }
    pub fn copy_dir_props(src: &Path, dst: &Path, _moving: bool) {
        if let Ok(t) = std::fs::metadata(src).and_then(|m| m.modified()) {
            let _ = std::fs::File::open(dst).and_then(|f| f.set_modified(t));
        }
    }
    /// Пометки в Linux нет; для тестов она лежит рядом с архивом.
    pub fn web_mark(path: &Path) -> Option<Vec<u8>> {
        let mut s = path.as_os_str().to_os_string();
        s.push(":Zone.Identifier");
        std::fs::read(s).ok()
    }
    pub fn put_web_mark(path: &Path, mark: &[u8]) {
        let mut s = path.as_os_str().to_os_string();
        s.push(":Zone.Identifier");
        let _ = std::fs::write(s, mark);
    }
    pub fn restore(paths: &[PathBuf], before: std::time::SystemTime) -> Vec<(PathBuf, String)> {
        let base = dirs::data_local_dir().unwrap_or_default().join("Trash");
        let mut all: Vec<(String, String, PathBuf)> = std::fs::read_dir(base.join("info"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let t = std::fs::read_to_string(e.path()).ok()?;
                let get = |k: &str| t.lines().find_map(|l| l.strip_prefix(k)).map(str::to_string);
                Some((get("DeletionDate=")?, get("Path=")?, e.path()))
            })
            .collect();
        // При равном времени новее тот, у кого больше номер в имени.
        let limit = chrono::DateTime::<chrono::Local>::from(before).format("%Y-%m-%dT%H:%M:%S%.9f").to_string();
        all.sort_by(|a, b| (&a.0, a.2.as_os_str().len(), &a.2).cmp(&(&b.0, b.2.as_os_str().len(), &b.2)));
        let mut bad = Vec::new();
        for p in paths {
            let r = match all.iter().rposition(|x| Path::new(&x.1) == p && x.0 <= limit) {
                None => Err("в корзине его уже нет".to_string()),
                Some(_) if std::fs::symlink_metadata(p).is_ok() => Err("на этом месте уже есть файл с таким именем".into()),
                Some(i) => {
                    let info = all.remove(i).2;
                    let _ = std::fs::create_dir_all(p.parent().unwrap_or(p));
                    std::fs::rename(base.join("files").join(info.file_stem().unwrap_or_default()), p)
                        .map(|_| drop(std::fs::remove_file(&info)))
                        .map_err(|e| e.to_string())
                }
            };
            if let Err(e) = r {
                bad.push((p.clone(), e));
            }
        }
        bad
    }
    fn trash() -> PathBuf {
        dirs::data_local_dir().unwrap_or_default().join("Trash")
    }
    pub fn bin_items() -> Vec<BinItem> {
        let mut v = Vec::new();
        for e in std::fs::read_dir(trash().join("info")).into_iter().flatten().flatten() {
            let Ok(t) = std::fs::read_to_string(e.path()) else { continue };
            let Some(old) = t.lines().find_map(|l| l.strip_prefix("Path=")) else { continue };
            let file = trash().join("files").join(e.path().file_stem().unwrap_or_default());
            let Ok(m) = std::fs::symlink_metadata(&file) else { continue };
            let at = e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
            v.push(BinItem { original: old.into(), file, at, size: m.len(), is_dir: m.is_dir() });
        }
        v
    }
    pub(super) fn forget_bin_record(file: &Path) {
        let n = file.file_name().unwrap_or_default().to_string_lossy();
        let _ = std::fs::remove_file(trash().join("info").join(format!("{n}.trashinfo")));
    }
    pub fn bin_empty() -> Result<(), String> {
        let v: Vec<PathBuf> = bin_items().into_iter().map(|i| i.file).collect();
        bin_erase(&v)
    }
    pub fn run_elevated(args: &[std::ffi::OsString]) -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        std::process::Command::new(exe).args(args).status().map(|_| ()).map_err(|e| e.to_string())
    }
    pub fn create_shortcut(target: &Path, dir: &Path) -> Result<PathBuf, String> {
        let name = target.file_name().unwrap_or_default().to_string_lossy();
        let lnk = crate::fs_model::unique_path(dir, &format!("{name} — ярлык"));
        std::os::unix::fs::symlink(target, &lnk).map_err(|e| crate::ops::humanize_io(&e))?;
        Ok(lnk)
    }
    pub fn eject(_root: &Path) -> Result<(), String> {
        Err("Доступно только в Windows".into())
    }
    pub fn clipboard_image() -> Option<Vec<u8>> {
        std::fs::read(std::env::var_os("KOMETA_FAKE_IMAGE")?).ok()
    }
    pub fn clipboard_seq() -> u32 {
        0
    }
    pub fn drives() -> Vec<Drive> {
        vec![Drive {
            path: PathBuf::from("/"),
            label: "Файловая система".into(),
            letter: String::new(),
            total: 0,
            free: 0,
            kind: DriveKind::Fixed,
        }]
    }
    pub fn read_file_clipboard() -> Option<FileClipboard> {
        None
    }
    pub fn write_file_clipboard(_paths: &[PathBuf], _cut: bool) -> Result<(), String> {
        Ok(())
    }
    pub fn clear_file_clipboard() {}
    pub fn clipboard_text() -> Option<String> {
        let o = std::process::Command::new("xclip").args(["-o", "-selection", "clipboard"]).output().ok()?;
        o.status.success().then(|| String::from_utf8_lossy(&o.stdout).into_owned())
    }
    pub fn fatal_error(text: &str) {
        eprintln!("{text}");
    }
    pub fn cursor_outside_window(_hwnd: isize) -> bool {
        false
    }
    pub fn primary_button_down() -> bool {
        false
    }
    pub fn cursor_client_pos(_hwnd: isize) -> Option<(f32, f32)> {
        None
    }
    pub fn window_lost_foreground(_hwnd: isize) -> bool {
        false
    }
    pub fn start_os_drag(_hwnd: isize, _paths: &[PathBuf], _mv: bool, _png: Option<Vec<u8>>) -> Result<bool, String> {
        Err("Перетаскивание в другие программы доступно только в Windows".into())
    }
    pub fn shell_image(_path: &Path, _size: u32, _icon_only: bool) -> Option<(usize, usize, Vec<u8>)> {
        None
    }
    pub fn owns_default_explorer() -> bool {
        false
    }
    pub fn is_default_explorer() -> bool {
        std::env::var_os("KOMETA_FAKE_DEFAULT").is_some()
    }
    pub fn set_default_explorer(_on: bool) -> Result<(), String> {
        Err("Доступно только в Windows".into())
    }
    pub fn open_in_system_explorer(_arg: &std::ffi::OsStr) -> Result<(), String> {
        Err("Доступно только в Windows".into())
    }
    pub fn style_titlebar(_hwnd: isize, _dark: bool, _caption: [u8; 3], _text: [u8; 3]) {}
    pub fn accent_color() -> Option<[u8; 3]> {
        None
    }
    pub fn wheel_lines() -> f32 {
        3.0
    }
    pub fn animations_enabled() -> bool {
        std::env::var_os("KOMETA_NO_ANIM").is_none()
    }
}

pub use imp::*;

/// Папки Windows и установленных программ.
pub fn system_dirs() -> Vec<PathBuf> {
    ["WINDIR", "ProgramFiles", "ProgramFiles(x86)", "ProgramW6432", "ProgramData", "APPDATA", "LOCALAPPDATA"]
        .iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .collect()
}

/// Папки быстрого доступа (как в боковой панели проводника).
pub fn quick_access() -> Vec<(&'static str, char, PathBuf)> {
    use crate::icons::glyph;
    let mut v = Vec::new();
    let mut add = |name: &'static str, g: char, p: Option<PathBuf>| {
        if let Some(p) = p
            && p.is_dir()
            && !v.iter().any(|(_, _, x): &(&str, char, PathBuf)| x == &p)
        {
            v.push((name, g, p));
        }
    };
    add("Главная", glyph::HOME, dirs::home_dir());
    add("Рабочий стол", glyph::DESKTOP, dirs::desktop_dir());
    add("Загрузки", glyph::DOWNLOAD, dirs::download_dir());
    add("Документы", glyph::DOCUMENT, dirs::document_dir());
    add("Изображения", glyph::PICTURE, dirs::picture_dir());
    add("Музыка", glyph::MUSIC, dirs::audio_dir());
    add("Видео", glyph::VIDEO, dirs::video_dir());
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn record(old: &str, at: u64, v: u64) -> Vec<u8> {
        let w: Vec<u8> = old.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
        let mut b = [v.to_le_bytes(), 5u64.to_le_bytes(), at.to_le_bytes()].concat();
        if v == 2 {
            b.extend((w.len() as u32 / 2).to_le_bytes());
        }
        b.extend(w);
        if v == 1 {
            b.resize(24 + 520, 0);
        }
        b
    }

    /// Устройство корзины Windows повторяем в обычной папке.
    #[test]
    fn restores_from_windows_bin() {
        let t = tempfile::tempdir().unwrap();
        let user = t.path().join("$Recycle.Bin").join("S-1-5-21-1");
        fs::create_dir_all(&user).unwrap();
        let old = t.path().join("Документы").join("Отчёт.txt");
        let dir = t.path().join("Папка");
        let put =
            |id: &str, p: &Path, at: u64, v: u64| fs::write(user.join(format!("$I{id}")), record(&p.to_string_lossy(), at, v)).unwrap();
        put("AAAAAA.txt", &old, 100, 2);
        fs::write(user.join("$RAAAAAA.txt"), "старая").unwrap();
        put("BBBBBB.txt", &old, 200, 1);
        fs::write(user.join("$RBBBBBB.txt"), "новая").unwrap();
        put("CCCCCC", &dir, 150, 2);
        fs::create_dir(user.join("$RCCCCCC")).unwrap();
        fs::write(user.join("$RCCCCCC").join("внутри"), "1").unwrap();
        // Удалён позже, чем нужно, — не тот.
        put("DDDDDD.txt", &old, u64::MAX, 2);
        fs::write(user.join("$RDDDDDD.txt"), "из будущего").unwrap();
        fs::write(user.join("$IBROKEN"), b"123").unwrap();
        fs::write(user.join("desktop.ini"), "").unwrap();

        let bin = t.path().join("$Recycle.Bin");
        let now = std::time::SystemTime::now();
        let lost = t.path().join("не удаляли");
        let bad = restore_from(&bin, &[old.clone(), dir.clone(), lost.clone()], now);
        assert_eq!(bad.iter().map(|b| &b.0).collect::<Vec<_>>(), [&lost]);
        assert_eq!(fs::read_to_string(&old).unwrap(), "новая", "из двух берём удалённый последним");
        assert!(dir.join("внутри").exists() && !user.join("$ICCCCCC").exists());
        assert!(user.join("$RAAAAAA.txt").exists());
        // Место занято — не затираем.
        assert!(restore_from(&bin, std::slice::from_ref(&old), now)[0].1.contains("уже есть"));
        assert_eq!(fs::read_to_string(&old).unwrap(), "новая");
    }

    #[test]
    fn bin_contents_and_restore() {
        let t = tempfile::tempdir().unwrap();
        let user = t.path().join("$Recycle.Bin").join("S-1-5-21-1");
        fs::create_dir_all(&user).unwrap();
        let old = t.path().join("Документы").join("Отчёт.txt");
        for (id, text) in [("A.txt", "первый"), ("B.txt", "второй")] {
            fs::write(user.join(format!("$I{id}")), record(&old.to_string_lossy(), 133_000_000_000_000_000, 2)).unwrap();
            fs::write(user.join(format!("$R{id}")), text).unwrap();
        }
        fs::write(user.join("$RБезЗаписи.txt"), "x").unwrap();
        fs::write(user.join("desktop.ini"), "x").unwrap();
        let v = read_bin(&t.path().join("$Recycle.Bin"));
        assert_eq!(v.len(), 2);
        assert!(v.iter().all(|i| i.original == old && i.size == 5 && !i.is_dir));
        let year = chrono::DateTime::<chrono::Utc>::from(v[0].at).format("%Y").to_string();
        assert_eq!(year, "2022");
        // Оба файла из одного места: второй встаёт рядом с номером.
        let (done, bad) = bin_restore(&v);
        assert!(bad.is_empty() && done == [old.clone(), old.with_file_name("Отчёт (2).txt")]);
        if cfg!(windows) {
            assert!(read_bin(&t.path().join("$Recycle.Bin")).is_empty() && !user.join("$IA.txt").exists());
        }
    }

    #[test]
    fn clipboard_picture_becomes_png() {
        // 2×1, 24 бита: синий и красный пиксели, строка дополнена до 4 байт.
        let mut d = Vec::new();
        for v in [40u32, 2, 1] {
            d.extend(v.to_le_bytes());
        }
        d.extend([1, 0, 24, 0]);
        d.extend([0u8; 24]);
        d.extend([255, 0, 0, 0, 0, 255, 0, 0]);
        let img = image::load_from_memory(&dib_to_png(&d).unwrap()).unwrap().to_rgba8();
        assert_eq!((img.get_pixel(0, 0).0, img.get_pixel(1, 0).0), ([0, 0, 255, 255], [255, 0, 0, 255]));
        assert!(dib_to_png(&d[..30]).is_none() && dib_to_png(&[]).is_none());
        d[0..4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(dib_to_png(&d).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn makes_a_shortcut() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("Отчёт.txt");
        fs::write(&a, "1").unwrap();
        let l = create_shortcut(&a, t.path()).unwrap();
        assert!(l.to_string_lossy().ends_with(".lnk") && fs::metadata(&l).unwrap().len() > 50);
        assert_ne!(create_shortcut(&a, t.path()).unwrap(), l);
    }

    #[cfg(windows)]
    #[test]
    fn windows_drives_and_copy() {
        assert!(has_bin(Path::new(r"C:\Windows")) && !is_remote(Path::new(r"C:\Windows")));
        assert!(!has_bin(Path::new(r"\\сервер\папка\a.txt")) && is_remote(Path::new(r"\\сервер\папка")));
        assert!(!is_remote(Path::new("")) && !is_remote(Path::new("a")));
        assert!(free_space(Path::new(r"C:\")).is_some_and(|f| f > 0));
        let t = tempfile::tempdir().unwrap();
        // Путь длиннее 260 знаков.
        let deep = t.path().join("д".repeat(100)).join("е".repeat(100)).join("ж".repeat(60));
        fs::create_dir_all(&deep).unwrap();
        let (a, b) = (deep.join("a.bin"), deep.join("b.bin"));
        fs::write(&a, vec![7u8; 9 << 20]).unwrap();
        let mut last = 0;
        copy_big(&a, &b, &mut |n| {
            last = n;
            true
        })
        .unwrap();
        assert_eq!(fs::metadata(&b).unwrap().len(), 9 << 20);
        // Wine о ходе копирования не сообщает, настоящая Windows — сообщает.
        let real = last != 0;
        assert!(!real || last == 9 << 20);
        assert_eq!(copy_big(&a, &b, &mut |_| true).unwrap_err().kind(), std::io::ErrorKind::AlreadyExists);
        let c = t.path().join("c.bin");
        assert!(!real || (copy_big(&a, &c, &mut |_| false).is_err() && !c.exists()), "прерванная копия не остаётся");
    }
}
