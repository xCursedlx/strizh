//! User-scoped shell bindings. Only fixed keys are writable, never paths from the backup.
use serde::{Deserialize, Serialize};
use windows_sys::Win32::System::Registry::*;
type R<T> = Result<T, String>;
const VERB: &str = "Strizh.Default";
const WIN: &str = r"Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}\shell\opennewwindow\command";
const BACK: &str = r"Software\StrizhIntegration";
const CLASSES: [&str; 3] = ["Directory", "Drive", "CompressedFolder"];
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Value(u32, Vec<u16>);
fn sz(s: &str) -> Value {
    Value(REG_SZ, s.encode_utf16().chain([0]).collect())
}
trait Store {
    fn read(&self, k: &str, n: &str) -> R<Option<Value>>;
    fn write(&mut self, k: &str, n: &str, v: Option<&Value>) -> R<()>;
}
struct Registry;
fn err(code: u32) -> String {
    format!("Ошибка реестра Windows ({code})")
}
impl Store for Registry {
    fn read(&self, k: &str, n: &str) -> R<Option<Value>> {
        let (k, n) = (sz(k), sz(n));
        let mut kind = 0;
        let mut len = 0;
        let get = |buf: *mut std::ffi::c_void, kind: &mut u32, len: &mut u32| unsafe {
            RegGetValueW(HKEY_CURRENT_USER, k.1.as_ptr(), n.1.as_ptr(), RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND, kind, buf, len)
        };
        match get(std::ptr::null_mut(), &mut kind, &mut len) {
            2 | 3 => return Ok(None),
            0 => {}
            e => return Err(err(e)),
        }
        if len > 1048576 || len % 2 != 0 {
            return Err("Некорректная длина записи".into());
        }
        let mut data = vec![0u16; len as usize / 2 + 1];
        len = data.len() as u32 * 2;
        let e = get(data.as_mut_ptr().cast(), &mut kind, &mut len);
        if e != 0 {
            return Err(err(e));
        }
        data.truncate(len as usize / 2);
        Ok(Some(Value(kind, data)))
    }
    fn write(&mut self, k: &str, n: &str, v: Option<&Value>) -> R<()> {
        let (k, n) = (sz(k), sz(n));
        let e = unsafe {
            match v {
                Some(Value(kind, data)) if matches!(*kind, REG_SZ | REG_EXPAND_SZ) => {
                    RegSetKeyValueW(HKEY_CURRENT_USER, k.1.as_ptr(), n.1.as_ptr(), *kind, data.as_ptr().cast(), (data.len() * 2) as u32)
                }
                Some(_) => return Err("Неизвестный тип записи".into()),
                None => RegDeleteKeyValueW(HKEY_CURRENT_USER, k.1.as_ptr(), n.1.as_ptr()),
            }
        };
        match e {
            0 => Ok(()),
            2 | 3 if v.is_none() => Ok(()),
            _ => Err(err(e)),
        }
    }
}
#[derive(Serialize, Deserialize)]
struct Backup {
    owner: String,
    old: Vec<Option<Value>>,
}
fn backup(db: &impl Store) -> R<Option<Backup>> {
    let Some(v) = db.read(BACK, "v1")? else { return Ok(None) };
    let text = String::from_utf16_lossy(&v.1);
    serde_json::from_str(text.trim_end_matches('\0')).map(Some).map_err(|_| "Повреждена копия настроек интеграции".into())
}
fn shell(class: &str) -> String {
    format!(r"Software\Classes\{class}\shell")
}
fn bindings(exe: &str) -> Vec<(String, &'static str, Value)> {
    let mut rows = Vec::new();
    for class in CLASSES {
        let sh = shell(class);
        let verb = format!(r"{sh}\{VERB}");
        rows.push((format!(r"{verb}\command"), "", sz(&format!("\"{exe}\" \"%1\""))));
        rows.push((verb.clone(), "", sz("Открыть в Стриже")));
        rows.push((verb, "Icon", sz(&format!("{exe},0"))));
        rows.push((sh, "", sz(VERB)));
    }
    rows.push((WIN.into(), "", sz(&format!("\"{exe}\""))));
    rows.push((WIN.into(), "DelegateExecute", sz("")));
    rows
}
fn owned(v: &Option<Value>, exe: &str, suffix: &str) -> bool {
    v.as_ref().is_some_and(|x| {
        x.0 == REG_SZ && String::from_utf16_lossy(&x.1).trim_end_matches('\0').to_lowercase() == format!("\"{exe}\"{suffix}").to_lowercase()
    })
}
fn legacy(db: &mut impl Store, exe: &str, uninstall: bool) -> R<()> {
    for class in CLASSES.into_iter().chain([r"Directory\Background"]) {
        let sh = shell(class);
        let verb = format!(r"{sh}\Strizh");
        let key = format!(r"{verb}\command");
        let cmd = db.read(&key, "")?;
        if !owned(&cmd, exe, " \"%1\"") && !owned(&cmd, exe, " \"%V\"") {
            continue;
        }
        if db.read(&sh, "")? == Some(sz("Strizh")) {
            db.write(&sh, "", None)?;
        }
        if uninstall || class == "CompressedFolder" {
            for (k, n, v) in [(&verb, "", sz("Открыть в Стриже")), (&verb, "Icon", sz(&format!("{exe},0")))] {
                if db.read(k, n)? == Some(v) {
                    db.write(k, n, None)?;
                }
            }
            db.write(&key, "", None)?;
        }
    }
    if owned(&db.read(WIN, "")?, exe, "") {
        if db.read(WIN, "DelegateExecute")? == Some(sz("")) {
            db.write(WIN, "DelegateExecute", None)?;
        }
        db.write(WIN, "", None)?;
    }
    Ok(())
}
fn restore(db: &mut impl Store, b: &Backup) -> R<()> {
    let rows = bindings(&b.owner);
    if b.old.len() != rows.len() {
        return Err("Неполная копия настроек".into());
    }
    // Restore default verbs before their commands. DelegateExecute belongs to the Win+E command.
    for (i, (key, name, set)) in rows.iter().enumerate().rev() {
        if db.read(key, name)?.as_ref() != Some(set) {
            continue;
        }
        if i < 12 && i % 4 != 0 {
            let (cmd, n, v) = &rows[i - i % 4];
            if db.read(cmd, n)?.as_ref() != Some(v) {
                continue;
            }
        }
        if i == 13 && !owned(&db.read(WIN, "")?, &b.owner, "") {
            continue;
        }
        db.write(key, name, b.old[i].as_ref())?;
    }
    db.write(BACK, "v1", None)
}
fn change(db: &mut impl Store, exe: &str, on: bool, uninstall: bool) -> R<()> {
    if let Some(b) = backup(db)? {
        if b.owner.to_lowercase() != exe.to_lowercase() {
            if uninstall {
                return Ok(());
            }
            return Err("Интеграция принадлежит другой копии Стрижа. Отключите её в той копии.".into());
        }
        if on {
            return Ok(());
        }
        restore(db, &b)?;
        if uninstall {
            legacy(db, exe, true)?;
        }
        return Ok(());
    }
    if !on {
        return legacy(db, exe, uninstall);
    }
    let rows = bindings(exe);
    let mut old = Vec::new();
    for (k, n, _) in &rows {
        old.push(db.read(k, n)?);
    }
    for (i, c) in CLASSES.iter().enumerate() {
        let cmd = db.read(&format!(r"{}\Strizh\command", shell(c)), "")?;
        if old[i * 4 + 3] == Some(sz("Strizh")) {
            if !owned(&cmd, exe, " \"%1\"") && !owned(&cmd, exe, " \"%V\"") {
                return Err("Обработчик папок принадлежит другой копии Стрижа. Сначала отключите интеграцию в ней.".into());
            }
            old[i * 4 + 3] = None;
        }
    }
    if owned(&old[12], exe, "") {
        old[12] = None;
        if old[13] == Some(sz("")) {
            old[13] = None;
        }
    }
    let b = Backup { owner: exe.into(), old };
    db.write(BACK, "v1", Some(&sz(&serde_json::to_string(&b).map_err(|e| e.to_string())?)))?;
    for (k, n, v) in rows {
        if let Err(e) = db.write(&k, n, Some(&v)) {
            restore(db, &b)?;
            return Err(e);
        }
    }
    Ok(())
}
fn exe() -> R<String> {
    std::env::current_exe()
        .map_err(|e| e.to_string())?
        .into_os_string()
        .into_string()
        .map_err(|_| "Не удалось прочитать путь к Стрижу".into())
}
pub fn active() -> bool {
    let Ok(path) = exe() else { return false };
    if let Ok(Some(b)) = backup(&Registry) {
        return b.owner.to_lowercase() == path.to_lowercase();
    }
    CLASSES.iter().any(|c| {
        let sh = shell(c);
        let v = Registry.read(&sh, "").ok().flatten();
        if v != Some(sz("Strizh")) {
            return false;
        }
        let cmd = Registry.read(&format!(r"{sh}\Strizh\command"), "").ok().flatten();
        owned(&cmd, &path, " \"%1\"") || owned(&cmd, &path, " \"%V\"")
    }) || owned(&Registry.read(WIN, "").ok().flatten(), &path, "")
}
pub fn apply(on: bool, uninstall: bool) -> R<()> {
    use windows_sys::Win32::{Foundation::CloseHandle, System::Threading::*};
    let path = exe()?;
    let name = sz(r"Local\Strizh.Associations.v1");
    unsafe {
        let h = CreateMutexW(std::ptr::null(), 0, name.1.as_ptr());
        if h.is_null() {
            return Err("Не удалось заблокировать настройки".into());
        }
        if !matches!(WaitForSingleObject(h, 2000), 0 | 128) {
            CloseHandle(h);
            return Err("Настройки заняты другим окном".into());
        }
        let result = change(&mut Registry, &path, on, uninstall);
        ReleaseMutex(h);
        CloseHandle(h);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    const EXE: &str = r"C:\Тест Стрижа\Strizh.exe";
    #[derive(Default)]
    struct Fake {
        values: BTreeMap<(String, String), Value>,
        fail: Option<usize>,
    }
    impl Store for Fake {
        fn read(&self, k: &str, n: &str) -> R<Option<Value>> {
            Ok(self.values.get(&(k.into(), n.into())).cloned())
        }
        fn write(&mut self, k: &str, n: &str, v: Option<&Value>) -> R<()> {
            if let Some(left) = self.fail {
                if left == 0 {
                    self.fail = None;
                    return Err("denied".into());
                }
                self.fail = Some(left - 1);
            }
            let key = (k.into(), n.into());
            if let Some(v) = v {
                self.values.insert(key, v.clone());
            } else {
                self.values.remove(&key);
            }
            Ok(())
        }
    }
    fn fixture() -> Fake {
        let mut d = Fake::default();
        for c in CLASSES {
            d.write(&shell(c), "", Some(&sz(&format!("old_{c}")))).unwrap();
        }
        let mut win = sz("%SystemRoot%\\other.exe");
        win.0 = REG_EXPAND_SZ;
        d.write(WIN, "", Some(&win)).unwrap();
        d.write(WIN, "DelegateExecute", Some(&sz("{other}"))).unwrap();
        d.write(WIN, "Unrelated", Some(&sz(""))).unwrap();
        d
    }
    #[test]
    fn previous_handlers_and_types() {
        for mut d in [Fake::default(), fixture()] {
            let orig = d.values.clone();
            change(&mut d, EXE, true, false).unwrap();
            for (k, n, v) in bindings(EXE) {
                assert_eq!(d.read(&k, n).unwrap(), Some(v));
            }
            change(&mut d, EXE, true, false).unwrap();
            change(&mut d, EXE, false, false).unwrap();
            assert_eq!(orig, d.values);
        }
    }
    #[test]
    fn later_choices_survive_uninstall() {
        let mut d = fixture();
        change(&mut d, EXE, true, false).unwrap();
        for k in [WIN, &shell("Drive"), &shell("CompressedFolder")] {
            d.write(k, "", Some(&sz("new"))).unwrap();
        }
        d.write(WIN, "DelegateExecute", Some(&sz("changed"))).unwrap();
        change(&mut d, EXE, false, true).unwrap();
        for k in [WIN, &shell("Drive"), &shell("CompressedFolder")] {
            assert_eq!(d.read(k, "").unwrap(), Some(sz("new")));
        }
        assert_eq!(d.read(WIN, "DelegateExecute").unwrap(), Some(sz("changed")));
        assert_eq!(d.read(&shell("Directory"), "").unwrap(), Some(sz("old_Directory")));
    }
    #[test]
    fn portable_is_separate() {
        let mut d = fixture();
        change(&mut d, EXE, true, false).unwrap();
        let before = d.values.clone();
        for on in [true, false] {
            assert!(change(&mut d, "portable", on, false).is_err());
        }
        change(&mut d, "portable", false, true).unwrap();
        assert_eq!(before, d.values);
    }
    #[test]
    fn rollback_every_write() {
        for i in 0..=bindings(EXE).len() {
            let mut d = fixture();
            let orig = d.values.clone();
            d.fail = Some(i);
            assert!(change(&mut d, EXE, true, false).is_err());
            assert_eq!(d.values, orig, "write {i}");
        }
    }
    #[test]
    fn interrupted_restore_can_retry() {
        for i in 0..=bindings(EXE).len() {
            let mut d = fixture();
            let orig = d.values.clone();
            change(&mut d, EXE, true, false).unwrap();
            d.fail = Some(i);
            assert!(change(&mut d, EXE, false, false).is_err());
            change(&mut d, EXE, false, false).unwrap();
            assert_eq!(d.values, orig, "restore {i}");
        }
    }
    #[test]
    fn legacy_portable_does_not_replace_installed() {
        let mut d = fixture();
        let sh = shell("Directory");
        d.write(&sh, "", Some(&sz("Strizh"))).unwrap();
        d.write(&format!(r"{sh}\Strizh\command"), "", Some(&sz(&format!("\"{EXE}\" \"%1\"")))).unwrap();
        let before = d.values.clone();
        assert!(change(&mut d, "portable", true, false).is_err());
        assert_eq!(before, d.values);
    }
    #[test]
    fn legacy_removes_only_matching_values() {
        let mut d = fixture();
        let sh = shell("Directory");
        d.write(&sh, "", Some(&sz("Strizh"))).unwrap();
        d.write(&format!(r"{sh}\Strizh\command"), "", Some(&sz(&format!("\"{EXE}\" \"%V\"")))).unwrap();
        d.write(WIN, "", Some(&sz(&format!("\"{EXE}\"")))).unwrap();
        change(&mut d, EXE, false, true).unwrap();
        assert!(d.read(&sh, "").unwrap().is_none() && d.read(WIN, "").unwrap().is_none());
        assert_eq!(d.read(WIN, "DelegateExecute").unwrap(), Some(sz("{other}")));
        assert_eq!(d.read(WIN, "Unrelated").unwrap(), Some(sz("")));
    }
    #[test]
    fn corrupt_backup_blocks_changes() {
        let mut d = fixture();
        d.write(BACK, "v1", Some(&sz("broken"))).unwrap();
        let orig = d.values.clone();
        assert!(change(&mut d, EXE, false, true).is_err());
        assert_eq!(orig, d.values);
    }
    #[test]
    fn installer_contract() {
        let script = include_str!("../installer/strizh.nsi");
        let u = script.split_once("Section \"Uninstall\"").unwrap().1;
        assert!(u.find("--restore-shell-bindings").unwrap() < u.find("Delete \"$INSTDIR").unwrap());
        assert!(!script.contains("taskkill") && !script.contains("Classes\\CLSID"));
        assert!(!script.contains("$INSTDIR${APP_EXE}"));
        let version = env!("CARGO_PKG_VERSION");
        let label = version.replace("-preview.", " Preview ").replace("-rc.", " RC");
        assert!(script.lines().any(|line| line == format!("!define APP_DISPLAY \"{label}\"")));
    }
}
