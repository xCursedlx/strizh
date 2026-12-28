//! Приём файлов, которые тащат из других программ.
//!
//! Окну нужно знать больше, чем сообщает библиотека окон: зажаты ли Ctrl и Shift и разрешает ли другая
//! программа забрать файл. Поэтому в Windows ставим своего приёмника: курсор показывает, что произойдёт
//! на самом деле, а файл перемещается, только если источник на это согласен.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::app::DropMode;

/// Брошенные файлы, которые окно ещё не забрало.
static DROPPED: Mutex<Vec<(Vec<PathBuf>, DropMode)>> = Mutex::new(Vec::new());
/// Папка под курсором: её называет окно, а приёмник по ней выбирает вид курсора.
static AIM: Mutex<Option<PathBuf>> = Mutex::new(None);
static HOVER: Mutex<bool> = Mutex::new(false);

/// Как в проводнике: Ctrl — копировать, Shift — переместить, без них на том же диске — переместить.
/// Но если источник разрешает только копию, файл у него остаётся всегда.
#[cfg_attr(not(windows), allow(dead_code))]
fn mode(ctrl: bool, shift: bool, may_move: bool) -> DropMode {
    match (ctrl, shift) {
        (true, _) => DropMode::Copy,
        _ if !may_move => DropMode::Copy,
        (false, true) => DropMode::Move,
        (false, false) => DropMode::Auto,
    }
}

pub fn take() -> Option<(Vec<PathBuf>, DropMode)> {
    DROPPED.lock().unwrap_or_else(|e| e.into_inner()).pop()
}

pub fn hovering() -> bool {
    *HOVER.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn aim(target: Option<&Path>) {
    *AIM.lock().unwrap_or_else(|e| e.into_inner()) = target.map(Path::to_path_buf);
}

#[cfg(not(windows))]
pub fn install(_hwnd: isize, _wake: std::sync::Arc<dyn Fn() + Send + Sync>) {}

#[cfg(windows)]
pub use imp::*;

#[cfg(windows)]
mod imp {
    use super::*;
    use std::cell::RefCell;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, POINTL};
    use windows::Win32::System::Com::{DVASPECT_CONTENT, FORMATETC, IDataObject, TYMED_HGLOBAL};
    use windows::Win32::System::Ole::*;
    use windows::Win32::System::SystemServices::{MK_CONTROL, MK_SHIFT, MODIFIERKEYS_FLAGS};
    use windows::Win32::System::Threading::{CreateMutexW, OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};
    use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
    use windows::core::{Ref, Result, implement, w};

    const OWN: windows::core::PCWSTR = w!("Local\\StrizhDrag");

    /// Пока жив — все окна Стрижа знают, что файлы тащат из Стрижа, и вправе их переместить.
    pub struct OwnDrag(HANDLE);

    impl OwnDrag {
        pub fn start() -> Option<Self> {
            unsafe { CreateMutexW(None, false, OWN) }.ok().map(OwnDrag)
        }
        fn active() -> bool {
            // SAFETY: проверяем существование и сразу закрываем.
            unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, OWN).map(|h| CloseHandle(h)).is_ok() }
        }
    }

    impl Drop for OwnDrag {
        fn drop(&mut self) {
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    #[implement(IDropTarget)]
    struct Target {
        wake: std::sync::Arc<dyn Fn() + Send + Sync>,
        /// Первый файл и разрешил ли источник перемещение.
        now: RefCell<Option<(PathBuf, bool)>>,
    }

    fn files(data: &Ref<IDataObject>) -> Vec<PathBuf> {
        let Ok(data) = data.ok() else { return Vec::new() };
        let f = FORMATETC {
            cfFormat: CF_HDROP.0,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        };
        // SAFETY: структура от источника; освобождаем её один раз после чтения имён.
        unsafe {
            let Ok(mut m) = data.GetData(&f) else { return Vec::new() };
            let h = HDROP(m.u.hGlobal.0);
            let n = DragQueryFileW(h, u32::MAX, None);
            let v = (0..n)
                .map(|i| {
                    let mut b = vec![0u16; DragQueryFileW(h, i, None) as usize + 1];
                    let got = DragQueryFileW(h, i, Some(&mut b)) as usize;
                    PathBuf::from(OsString::from_wide(&b[..got.min(b.len())]))
                })
                .filter(|p| !p.as_os_str().is_empty())
                .collect();
            ReleaseStgMedium(&mut m);
            v
        }
    }

    impl Target_Impl {
        fn effect(&self, keys: MODIFIERKEYS_FLAGS) -> DROPEFFECT {
            let now = self.now.borrow();
            let Some((first, may_move)) = now.as_ref() else { return DROPEFFECT_NONE };
            let aim = AIM.lock().unwrap_or_else(|e| e.into_inner());
            let Some(to) = aim.as_ref() else { return DROPEFFECT_COPY };
            if pick(keys, *may_move).is_move(first, to) { DROPEFFECT_MOVE } else { DROPEFFECT_COPY }
        }
        fn over(&self, on: bool) {
            *HOVER.lock().unwrap_or_else(|e| e.into_inner()) = on;
            (self.wake)();
        }
    }

    fn pick(keys: MODIFIERKEYS_FLAGS, may_move: bool) -> DropMode {
        mode(keys.0 & MK_CONTROL.0 != 0, keys.0 & MK_SHIFT.0 != 0, may_move)
    }

    impl IDropTarget_Impl for Target_Impl {
        fn DragEnter(&self, data: Ref<IDataObject>, keys: MODIFIERKEYS_FLAGS, _pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
            let v = files(&data);
            // SAFETY: указатель на вид курсора даёт сама Windows, он действителен на время вызова.
            unsafe {
                let may_move = (*effect).0 & DROPEFFECT_MOVE.0 != 0 || OwnDrag::active();
                *self.now.borrow_mut() = v.into_iter().next().map(|p| (p, may_move));
                *effect = self.effect(keys);
            }
            self.over(self.now.borrow().is_some());
            Ok(())
        }
        fn DragOver(&self, keys: MODIFIERKEYS_FLAGS, _pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
            unsafe { *effect = self.effect(keys) };
            (self.wake)();
            Ok(())
        }
        fn DragLeave(&self) -> Result<()> {
            *self.now.borrow_mut() = None;
            self.over(false);
            Ok(())
        }
        fn Drop(&self, data: Ref<IDataObject>, keys: MODIFIERKEYS_FLAGS, _pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
            let v = files(&data);
            let may_move = self.now.borrow_mut().take().is_some_and(|n| n.1);
            // Перемещаем сами, поэтому источнику отвечаем «скопировано»: удалять у себя ему ничего не нужно.
            unsafe { *effect = if v.is_empty() { DROPEFFECT_NONE } else { DROPEFFECT_COPY } };
            if !v.is_empty() {
                DROPPED.lock().unwrap_or_else(|e| e.into_inner()).push((v, pick(keys, may_move)));
            }
            self.over(false);
            Ok(())
        }
    }

    /// Настоящий объект с файлами от Windows проходит через приёмник, как при перетаскивании.
    #[cfg(test)]
    #[test]
    fn target_reads_files_and_answers() {
        use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
        use windows::Win32::UI::Shell::{BHID_DataObject, IShellItem, SHCreateItemFromParsingName};
        use windows::core::HSTRING;
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("файл.txt");
        std::fs::write(&f, "1").unwrap();
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(f.as_os_str()), None).unwrap();
            let data: IDataObject = item.BindToHandler(None, &BHID_DataObject).unwrap();
            let target: IDropTarget = Target { wake: std::sync::Arc::new(|| {}), now: RefCell::new(None) }.into();
            aim(Some(t.path()));
            let all = DROPEFFECT(DROPEFFECT_COPY.0 | DROPEFFECT_MOVE.0);
            let none = MODIFIERKEYS_FLAGS(0);
            for (keys, allowed, shown, mode) in [
                (none, all, DROPEFFECT_MOVE, DropMode::Auto),
                (MK_CONTROL, all, DROPEFFECT_COPY, DropMode::Copy),
                (MK_SHIFT, all, DROPEFFECT_MOVE, DropMode::Move),
                (none, DROPEFFECT_COPY, DROPEFFECT_COPY, DropMode::Copy),
                (MK_SHIFT, DROPEFFECT_COPY, DROPEFFECT_COPY, DropMode::Copy),
            ] {
                let mut e = allowed;
                target.DragEnter(&data, keys, POINTL::default(), &mut e).unwrap();
                assert_eq!(e, shown);
                assert!(hovering());
                let mut e = allowed;
                target.DragOver(keys, POINTL::default(), &mut e).unwrap();
                assert_eq!(e, shown);
                let mut e = allowed;
                target.Drop(&data, keys, POINTL::default(), &mut e).unwrap();
                assert_eq!(e, DROPEFFECT_COPY, "источник не должен удалять файл сам");
                let (v, m) = take().unwrap();
                assert_eq!((v.len(), v[0].file_name(), m), (1, f.file_name(), mode));
                assert!(!hovering());
            }
        }
    }

    /// Ставит приёмник вместо того, что завела библиотека окон. Вызывать из потока окна.
    pub fn install(hwnd: isize, wake: std::sync::Arc<dyn Fn() + Send + Sync>) {
        let h = HWND(hwnd as _);
        let t: IDropTarget = Target { wake, now: RefCell::new(None) }.into();
        // SAFETY: окно принадлежит этому потоку, приёмник живёт, пока его держит Windows.
        unsafe {
            let _ = RevokeDragDrop(h);
            if let Err(e) = RegisterDragDrop(h, &t) {
                crate::log::write(format!("приём файлов: {e}"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_decides_whether_a_file_may_leave() {
        // Источник разрешает только копию — файл у него остаётся при любых клавишах.
        for (ctrl, shift) in [(false, false), (false, true), (true, false), (true, true)] {
            assert_eq!(mode(ctrl, shift, false), DropMode::Copy);
        }
        assert_eq!(mode(false, false, true), DropMode::Auto);
        assert_eq!(mode(false, true, true), DropMode::Move);
        assert_eq!(mode(true, false, true), DropMode::Copy);
    }
}
