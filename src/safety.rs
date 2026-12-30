//! Identity and change information for delayed filesystem actions.
use std::path::{Path, PathBuf};
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Stamp {
    pub id: (u64, u64),
    pub size: u64,
    pub modified: std::time::SystemTime,
    changed: i64,
    dir: bool,
}

pub fn stamp(p: &Path) -> Option<Stamp> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::*;
        opts.access_mode(FILE_READ_ATTRIBUTES).custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts.open(p).ok()?;
    let m = file.metadata().ok()?;
    if m.is_symlink() || !(m.is_dir() || m.is_file()) {
        return None;
    }
    #[cfg(windows)]
    let (id, changed) = {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::*;
        let h = file.as_raw_handle();
        // Both records refer to the same live handle.
        unsafe {
            let mut info: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
            let mut basic: FILE_BASIC_INFO = std::mem::zeroed();
            if GetFileInformationByHandle(h, &mut info) == 0
                || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
                || GetFileInformationByHandleEx(
                    h,
                    FileBasicInfo,
                    (&mut basic as *mut FILE_BASIC_INFO).cast(),
                    std::mem::size_of::<FILE_BASIC_INFO>() as u32,
                ) == 0
            {
                return None;
            }
            ((info.dwVolumeSerialNumber as u64, (info.nFileIndexHigh as u64) << 32 | info.nFileIndexLow as u64), basic.ChangeTime)
        }
    };
    #[cfg(unix)]
    let (id, changed) = {
        use std::os::unix::fs::MetadataExt;
        ((m.dev(), m.ino()), m.ctime().wrapping_mul(1_000_000_000).wrapping_add(m.ctime_nsec()))
    };
    if id.1 == 0 {
        return None;
    }
    Some(Stamp { id, size: m.len(), modified: m.modified().ok()?, changed, dir: m.is_dir() })
}

pub fn equal(a: &Path, b: &Path, cancel: &std::sync::atomic::AtomicBool) -> bool {
    use std::io::Read;
    let (Some(x), Some(y)) = (stamp(a), stamp(b)) else { return false };
    if x.dir || y.dir || x.size != y.size || x.id == y.id {
        return false;
    }
    let (Ok(mut f), Ok(mut g)) = (std::fs::File::open(a), std::fs::File::open(b)) else { return false };
    let mut buf = vec![0; (x.size.min(262144) as usize).max(1) * 2];
    let half = buf.len() / 2;
    let (l, r) = buf.split_at_mut(half);
    let mut left = x.size;
    while left > 0 {
        let n = left.min(l.len() as u64) as usize;
        if cancel.load(std::sync::atomic::Ordering::Relaxed)
            || f.read_exact(&mut l[..n]).is_err()
            || g.read_exact(&mut r[..n]).is_err()
            || l[..n] != r[..n]
        {
            return false;
        }
        left -= n as u64;
    }
    stamp(a) == Some(x) && stamp(b) == Some(y)
}

pub type Snapshot = std::collections::BTreeMap<PathBuf, Stamp>;
pub fn capture(paths: impl IntoIterator<Item = PathBuf>, recursive: bool) -> Option<Snapshot> {
    let mut out = Snapshot::new();
    let mut stack: Vec<_> = paths.into_iter().collect();
    if stack.len() > 8192 {
        return None;
    }
    while let Some(p) = stack.pop() {
        let s = stamp(&p)?;
        if recursive && s.dir {
            for entry in std::fs::read_dir(&p).ok()? {
                stack.push(entry.ok()?.path());
                if stack.len() + out.len() > 8192 {
                    return None;
                }
            }
        }
        out.insert(p, s);
    }
    Some(out)
}
