//! Изменения в открытых папках. Windows сообщает о них сама, поэтому новый файл появляется в списке
//! сразу. Папку мы при этом не держим открытой: её можно переименовать, удалить, а флешку — извлечь.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::search::Wake;

#[derive(Default)]
struct Flags {
    changed: AtomicBool,
    /// Хотя бы одно сообщение дошло: значит, система их присылает.
    alive: AtomicBool,
}

pub struct Watcher {
    flags: Arc<Flags>,
    dirs: Vec<PathBuf>,
    missed: u32,
    imp: imp::Handle,
}

impl Watcher {
    pub fn new(wake: Wake) -> Self {
        let flags = Arc::new(Flags::default());
        let f = flags.clone();
        let imp = imp::start(move || {
            f.alive.store(true, Ordering::Relaxed);
            if !f.changed.swap(true, Ordering::Relaxed) {
                wake();
            }
        });
        Watcher { flags, dirs: Vec::new(), missed: 0, imp }
    }

    /// За какими папками следить. Вызывать можно каждый кадр.
    pub fn look_at(&mut self, dirs: Vec<PathBuf>) {
        if self.dirs != dirs {
            self.dirs = dirs;
            self.imp.send(&self.dirs);
        }
    }

    /// Было ли сообщение с прошлого вопроса.
    pub fn take(&self) -> bool {
        self.flags.changed.swap(false, Ordering::Relaxed)
    }

    /// Можно ли на сообщения положиться.
    pub fn alive(&self) -> bool {
        self.flags.alive.load(Ordering::Relaxed) && self.missed < 3
    }

    /// Папка изменилась, а сообщения не было. Случай может быть совпадением, несколько — уже нет.
    pub fn miss(&mut self) {
        if self.alive() {
            self.missed += 1;
            if self.missed == 3 {
                crate::log::write("сообщения об изменениях в папках доходят не все: сверяем папку чаще");
            }
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
    use windows_sys::Win32::UI::Shell::{
        ILCreateFromPathW, ILFree, SHCNE_DISKEVENTS, SHCNRF_InterruptLevel, SHCNRF_NewDelivery, SHCNRF_ShellLevel,
        SHChangeNotification_Lock, SHChangeNotification_Unlock, SHChangeNotifyDeregister, SHChangeNotifyEntry, SHChangeNotifyRegister,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, GWLP_WNDPROC, GetMessageW, HWND_MESSAGE, KillTimer, MSG, PostMessageW, SetTimer,
        SetWindowLongPtrW, WM_APP, WM_TIMER,
    };

    const CHANGED: u32 = WM_APP + 1;
    const DIRS: u32 = WM_APP + 2;

    #[derive(Default)]
    struct Shared {
        hwnd: isize,
        dirs: Vec<PathBuf>,
    }

    pub struct Handle(Arc<Mutex<Shared>>);

    impl Handle {
        pub fn send(&self, dirs: &[PathBuf]) {
            let mut s = self.0.lock().unwrap();
            s.dirs = dirs.to_vec();
            if s.hwnd != 0 {
                // SAFETY: окно живёт столько же, сколько программа.
                unsafe { PostMessageW(s.hwnd as _, DIRS, 0, 0) };
            }
        }
    }

    pub fn start(f: impl Fn() + Send + 'static) -> Handle {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let s = shared.clone();
        std::thread::spawn(move || run(&s, &f));
        Handle(shared)
    }

    thread_local! {
        static WAITING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// Сообщение может прийти и через очередь, и прямым вызовом, поэтому ловим его здесь.
    /// Они идут пачками: на пачку отвечаем один раз, по таймеру.
    unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        // SAFETY: параметры пришли от самой системы; память под сообщением надо вернуть.
        unsafe {
            if m != CHANGED {
                return DefWindowProcW(h, m, w, l);
            }
            let (mut p, mut event) = (std::ptr::null_mut(), 0i32);
            let lock = SHChangeNotification_Lock(w as _, l as u32, &mut p, &mut event);
            if !lock.is_null() {
                SHChangeNotification_Unlock(lock);
            }
            if !WAITING.replace(true) {
                SetTimer(h, 1, 60, None);
            }
        }
        0
    }

    fn run(shared: &Mutex<Shared>, f: &dyn Fn()) {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let null = std::ptr::null_mut();
        // SAFETY: обычные вызовы Win32; списки папок освобождаем сразу после регистрации, она их копирует.
        unsafe {
            CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
            let w = CreateWindowExW(0, class.as_ptr(), std::ptr::null(), 0, 0, 0, 0, 0, HWND_MESSAGE, null, null, std::ptr::null());
            if w.is_null() {
                return;
            }
            SetWindowLongPtrW(w, GWLP_WNDPROC, proc as *const () as isize);
            {
                shared.lock().unwrap().hwnd = w as isize;
                PostMessageW(w, DIRS, 0, 0);
            }
            let mut id = 0;
            let mut m: MSG = std::mem::zeroed();
            while GetMessageW(&mut m, null, 0, 0) > 0 {
                match m.message {
                    WM_TIMER if m.hwnd == w => {
                        KillTimer(w, 1);
                        WAITING.set(false);
                        f();
                    }
                    DIRS => {
                        if id != 0 {
                            SHChangeNotifyDeregister(id);
                            id = 0;
                        }
                        let dirs = shared.lock().unwrap().dirs.clone();
                        let v: Vec<SHChangeNotifyEntry> = dirs
                            .iter()
                            .filter(|d| !crate::platform::is_remote(d))
                            .map(|d| {
                                use std::os::windows::ffi::OsStrExt;
                                let s: Vec<u16> = d.as_os_str().encode_wide().chain([0]).collect();
                                SHChangeNotifyEntry { pidl: ILCreateFromPathW(s.as_ptr()), fRecursive: 0 }
                            })
                            .filter(|e| !e.pidl.is_null())
                            .collect();
                        if !v.is_empty() {
                            let how = SHCNRF_InterruptLevel | SHCNRF_ShellLevel | SHCNRF_NewDelivery;
                            id = SHChangeNotifyRegister(w, how, SHCNE_DISKEVENTS as i32, CHANGED, v.len() as i32, v.as_ptr());
                        }
                        for e in v {
                            ILFree(e.pidl);
                        }
                    }
                    _ => _ = DispatchMessageW(&m),
                }
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use std::sync::atomic::{AtomicU32, Ordering};
        use windows_sys::Win32::UI::Shell::{SHCNE_UPDATEDIR, SHCNF_FLUSH, SHCNF_PATHW, SHChangeNotify};

        /// Сообщение о своей папке доходит, о чужой — нет.
        #[test]
        fn message_arrives() {
            let (t, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
            let n = std::sync::Arc::new(AtomicU32::new(0));
            let n2 = n.clone();
            let h = super::start(move || _ = n2.fetch_add(1, Ordering::Relaxed));
            h.send(&[t.path().to_path_buf()]);
            std::thread::sleep(std::time::Duration::from_millis(1000));
            let tell = |d: &std::path::Path| {
                use std::os::windows::ffi::OsStrExt;
                let s: Vec<u16> = d.as_os_str().encode_wide().chain([0]).collect();
                unsafe { SHChangeNotify(SHCNE_UPDATEDIR as i32, SHCNF_PATHW | SHCNF_FLUSH, s.as_ptr().cast(), std::ptr::null()) };
                std::thread::sleep(std::time::Duration::from_millis(700));
            };
            tell(other.path());
            let before = n.load(Ordering::Relaxed);
            tell(t.path());
            assert_eq!(before, 0);
            assert!(n.load(Ordering::Relaxed) > 0);
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub struct Handle;
    impl Handle {
        pub fn send(&self, _: &[std::path::PathBuf]) {}
    }
    pub fn start(_: impl Fn() + Send + 'static) -> Handle {
        Handle
    }
}
