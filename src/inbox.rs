//! Открытие папок в уже запущенной Kometa: новая копия программы (или помощник) передаёт ей путь,
//! и папка открывается вкладкой в том окне, которым пользовались последним.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// Просьба открыть папку. `later` — файл, куда помощник допишет выделенное.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub dir: PathBuf,
    pub files: Vec<PathBuf>,
    pub later: Option<PathBuf>,
}

/// Принимает ли это окно папки: включена настройка и программа не закрывается.
static ACCEPT: AtomicBool = AtomicBool::new(false);

pub fn accept(on: bool) {
    ACCEPT.store(on, Ordering::Relaxed);
    started(on);
}

// Имена файлов в Windows не содержат управляющих знаков, поэтому разделители безопасны.
#[cfg_attr(not(windows), allow(dead_code))]
fn pack(r: &Request) -> String {
    let later = r.later.as_deref().unwrap_or(Path::new(""));
    let mut s = format!("{}\n{}", r.dir.display(), later.display());
    for f in r.files.iter().take(50) {
        s.push('\n');
        s.push_str(&f.to_string_lossy());
    }
    s
}

fn unpack(s: &str) -> Option<Request> {
    let mut it = s.split('\n');
    let dir = PathBuf::from(it.next().filter(|d| !d.is_empty())?);
    let later = it.next().filter(|l| !l.is_empty()).map(PathBuf::from);
    Some(Request { dir, files: it.filter(|f| !f.is_empty()).map(PathBuf::from).collect(), later })
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    /// Для проверок интерфейса: просьбы читаем из файла.
    pub fn listen(_main: Option<isize>, on: impl Fn(Request) + Send + 'static) {
        let Some(f) = std::env::var_os("KOMETA_FAKE_INBOX") else { return };
        std::thread::spawn(move || {
            loop {
                if ACCEPT.load(Ordering::Relaxed)
                    && let Ok(s) = std::fs::read_to_string(&f)
                {
                    let _ = std::fs::remove_file(&f);
                    unpack(&s).into_iter().for_each(&on);
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        });
    }
    pub fn send(_r: &Request) -> bool {
        false
    }
    pub fn raise() {}
    pub fn send_or_start(r: Option<&Request>) -> bool {
        r.is_some_and(send)
    }
    pub(super) fn started(_on: bool) {}
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::sync::Mutex;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{KEYEVENTF_KEYUP, VK_MENU, keybd_event};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    const MAGIC: usize = 0x4B4F_4D31;
    /// Ящик этого окна.
    static BOX: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
    const CLASS: &str = "StrizhInbox";
    type Handler = Box<dyn Fn(Request) + Send>;
    static HANDLER: Mutex<Option<Handler>> = Mutex::new(None);

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if m != WM_COPYDATA {
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        // SAFETY: Windows копирует данные отправителя в нашу память на время вызова.
        let r = unsafe {
            let d = &*(l as *const COPYDATASTRUCT);
            if d.dwData != MAGIC || d.lpData.is_null() || d.cbData > 1 << 20 || !ACCEPT.load(Ordering::Relaxed) {
                return 0;
            }
            unpack(&String::from_utf8_lossy(std::slice::from_raw_parts(d.lpData.cast::<u8>(), d.cbData as usize)))
        };
        let Some(r) = r.filter(|r| r.dir.is_absolute()) else { return 0 };
        let Ok(g) = HANDLER.lock() else { return 0 };
        let Some(f) = g.as_ref() else { return 0 };
        f(r);
        // Окно поднимет `raise`, когда папка будет нарисована; свёрнутое не рисуется, его — сразу.
        // Делаем это уже после ответа, чтобы отправитель не ждал.
        unsafe { PostMessageW(h, WM_APP, 0, 0) };
        1
    }

    /// Окно видно хотя бы в одной из проверенных точек.
    fn uncovered(main: HWND) -> bool {
        use windows_sys::Win32::Foundation::{POINT, RECT};
        unsafe {
            let mut r: RECT = std::mem::zeroed();
            GetWindowRect(main, &mut r);
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            [(1, 1), (1, 5), (3, 3), (5, 1), (5, 5), (3, 1), (3, 5)].iter().any(|(x, y)| {
                let p = POINT { x: r.left + w * x / 6, y: r.top + h * y / 6 };
                GetAncestor(WindowFromPoint(p), GA_ROOT) == main
            })
        }
    }

    /// Выводит окно вперёд; если оно было закрыто другими, проявляет его плавно.
    fn to_front(main: HWND) {
        if unsafe { IsIconic(main) } != 0 || crate::anim::reduced() || uncovered(main) {
            return activate(main);
        }
        unsafe {
            let ex = GetWindowLongPtrW(main, GWL_EXSTYLE);
            SetWindowLongPtrW(main, GWL_EXSTYLE, ex | WS_EX_LAYERED as isize);
            SetLayeredWindowAttributes(main, 0, 0, LWA_ALPHA);
            activate(main);
            let t = std::time::Instant::now();
            loop {
                let k = (t.elapsed().as_secs_f32() / 0.16).min(1.0);
                let a = 1.0 - (1.0 - k).powi(3);
                SetLayeredWindowAttributes(main, 0, (a * 255.0) as u8, LWA_ALPHA);
                if k >= 1.0 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(6));
            }
            SetWindowLongPtrW(main, GWL_EXSTYLE, GetWindowLongPtrW(main, GWL_EXSTYLE) & !(WS_EX_LAYERED as isize));
        }
    }

    /// Возвращает вперёд окно Стрижа, которым пользовались последним: его мог заслонить невидимый проводник.
    pub fn raise_last() {
        if let Some((_, b)) = boxes().first() {
            unsafe { PostMessageW(*b, WM_APP + 2, 0, 0) };
        }
    }

    /// Папка нарисована — пора показать окно.
    pub fn raise() {
        let b = BOX.load(Ordering::Relaxed);
        if b != 0 {
            unsafe { PostMessageW(b as HWND, WM_APP + 1, 0, 0) };
        }
    }

    fn activate(main: HWND) {
        unsafe {
            if IsIconic(main) != 0 {
                ShowWindow(main, SW_RESTORE);
            }
            if GetForegroundWindow() != main && SetForegroundWindow(main) == 0 {
                // Windows не даёт фоновой программе выйти вперёд, пока та не получит ввод: нажимаем и отпускаем Alt.
                keybd_event(VK_MENU as u8, 0, 0, 0);
                keybd_event(VK_MENU as u8, 0, KEYEVENTF_KEYUP, 0);
                SetForegroundWindow(main);
            }
        }
    }

    pub fn listen(main: Option<isize>, on: impl Fn(Request) + Send + 'static) {
        let Some(main) = main else { return };
        if let Ok(mut g) = HANDLER.lock() {
            *g = Some(Box::new(on));
        }
        std::thread::spawn(move || unsafe {
            let class = wide(CLASS);
            let mut c: WNDCLASSW = std::mem::zeroed();
            c.lpfnWndProc = Some(proc);
            c.lpszClassName = class.as_ptr();
            RegisterClassW(&c);
            let null = std::ptr::null_mut();
            let w = CreateWindowExW(0, class.as_ptr(), class.as_ptr(), 0, 0, 0, 0, 0, HWND_MESSAGE, null, null, std::ptr::null());
            if w.is_null() {
                return;
            }
            // По этому полю отправитель узнаёт, какому окну принадлежит ящик.
            SetWindowLongPtrW(w, GWLP_USERDATA, main);
            BOX.store(w as isize, Ordering::Relaxed);
            let main = main as HWND;
            let mut m: MSG = std::mem::zeroed();
            while GetMessageW(&mut m, null, 0, 0) > 0 {
                match m.message {
                    // Если нарисовать не успели (например, открыт вопрос), всё равно показываем.
                    WM_APP if m.hwnd == w && IsIconic(main) == 0 => {
                        SetTimer(w, 1, 700, None);
                    }
                    WM_APP => to_front(main),
                    m if m == WM_APP + 2 => activate(main),
                    WM_TIMER => {
                        KillTimer(w, 1);
                        to_front(main);
                    }
                    // Без таймера окно уже показано.
                    m if m == WM_APP + 1 && KillTimer(w, 1) != 0 => to_front(main),
                    _ => {}
                }
                DispatchMessageW(&m);
            }
        });
    }

    unsafe extern "system" fn collect(h: HWND, l: LPARAM) -> i32 {
        unsafe { (*(l as *mut Vec<isize>)).push(h as isize) };
        1
    }

    /// Ящики всех окон Стрижа, первым — окно, которым пользовались последним.
    fn boxes() -> Vec<(isize, HWND)> {
        let class = wide(CLASS);
        let mut boxes: Vec<(isize, HWND)> = Vec::new();
        let mut order: Vec<isize> = Vec::new();
        unsafe {
            let mut b = std::ptr::null_mut();
            loop {
                b = FindWindowExW(HWND_MESSAGE, b, class.as_ptr(), std::ptr::null());
                if b.is_null() || boxes.len() > 100 {
                    break;
                }
                boxes.push((GetWindowLongPtrW(b, GWLP_USERDATA), b));
            }
            if boxes.len() > 1 {
                // Windows перечисляет окна сверху вниз.
                EnumWindows(Some(collect), &mut order as *mut Vec<isize> as LPARAM);
            }
        }
        boxes.sort_by_key(|(main, _)| order.iter().position(|h| h == main).unwrap_or(usize::MAX));
        boxes
    }

    /// Метка «Стриж запускается»: пока она есть, другие копии ждут его окна, а не открывают своё.
    static STARTING: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

    /// Передаёт просьбу открытому окну; если окно как раз запускается — дожидается его.
    /// `false` — окно должна открыть эта копия. Без просьбы только ставит метку.
    pub fn send_or_start(r: Option<&Request>) -> bool {
        use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError};
        use windows_sys::Win32::System::Threading::CreateMutexW;
        let name = wide("Local\\StrizhStarting");
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if r.is_some_and(send) {
                return true;
            }
            // SAFETY: дескриптор либо сразу закрываем, либо храним до первого кадра окна.
            unsafe {
                let h = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
                let busy = GetLastError() == ERROR_ALREADY_EXISTS;
                if !h.is_null() && !busy {
                    STARTING.store(h as isize, Ordering::Relaxed);
                    return false;
                }
                if !h.is_null() {
                    CloseHandle(h);
                }
            }
            if r.is_none() || std::time::Instant::now() > until {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
    }

    /// Окно готово принимать папки (или не принимает их вовсе) — снимаем метку.
    pub(super) fn started(on: bool) {
        if STARTING.load(Ordering::Relaxed) != 0 && (!on || BOX.load(Ordering::Relaxed) != 0) {
            let h = STARTING.swap(0, Ordering::Relaxed);
            if h != 0 {
                unsafe { windows_sys::Win32::Foundation::CloseHandle(h as _) };
            }
        }
    }

    /// Передаёт просьбу окну Стрижа, которым пользовались последним. `false` — передать некому.
    pub fn send(r: &Request) -> bool {
        let boxes = boxes();
        let text = pack(r);
        let data = COPYDATASTRUCT { dwData: MAGIC, cbData: text.len() as u32, lpData: text.as_ptr() as *mut _ };
        boxes.iter().any(|(main, b)| unsafe {
            let mut pid = 0;
            GetWindowThreadProcessId(*main as HWND, &mut pid);
            AllowSetForegroundWindow(pid);
            let mut ok = 0usize;
            let l = &data as *const COPYDATASTRUCT as LPARAM;
            SendMessageTimeoutW(*b, WM_COPYDATA, 0, l, SMTO_ABORTIFHUNG, 1500, &mut ok) != 0 && ok == 1
        })
    }
}

pub use imp::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_roundtrip() {
        let mut r = Request { dir: "C:\\Моды GTA".into(), files: vec!["C:\\Моды GTA\\а б.txt".into()], later: None };
        assert_eq!(unpack(&pack(&r)), Some(r.clone()));
        r.files.clear();
        r.later = Some("C:\\Temp\\sel.txt".into());
        assert_eq!(unpack(&pack(&r)), Some(r));
        assert_eq!(unpack(""), None);
    }
}
