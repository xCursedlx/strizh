//! Чтение архивов: ZIP, RAR, 7z, TAR и одиночные GZ, BZ2, XZ, ZST.
//! Файлы на диск всегда пишем сами по проверенным именам: движки отдают только данные,
//! поэтому подстроенный архив не может положить файл вне выбранной папки.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use crate::archive::{decode_name, normalized};
use crate::ops::{SharedProgress, humanize_io};

pub const NEED_PASSWORD: &str = "Архив защищён паролем";
pub const WRONG_PASSWORD: &str = "Пароль не подошёл";
const CANCELLED: &str = "Операция отменена";
const BROKEN: &str = "Архив повреждён или это файл другого формата";
/// Больше элементов в одном архиве не показываем.
const MAX_ITEMS: usize = 1_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pack {
    None,
    Gz,
    Bz,
    Xz,
    Zst,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Zip,
    Rar,
    Seven,
    Tar(Pack),
    /// Один сжатый файл без оглавления: «дамп.sql.gz».
    One(Pack),
}

pub fn kind(path: &Path) -> Option<Kind> {
    let n = path.file_name()?.to_string_lossy().to_lowercase();
    let (base, ext) = n.rsplit_once('.')?;
    let tar = |p| Some(if base.ends_with(".tar") { Kind::Tar(p) } else { Kind::One(p) });
    match ext {
        "zip" => Some(Kind::Zip),
        "rar" => Some(Kind::Rar),
        "7z" => Some(Kind::Seven),
        "tar" => Some(Kind::Tar(Pack::None)),
        "tgz" => Some(Kind::Tar(Pack::Gz)),
        "tbz2" => Some(Kind::Tar(Pack::Bz)),
        "txz" => Some(Kind::Tar(Pack::Xz)),
        "tzst" => Some(Kind::Tar(Pack::Zst)),
        "gz" => tar(Pack::Gz),
        "bz2" => tar(Pack::Bz),
        "xz" => tar(Pack::Xz),
        "zst" => tar(Pack::Zst),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// Путь внутри архива через «/».
    pub name: String,
    pub dir: bool,
    pub size: u64,
    pub time: Option<SystemTime>,
    /// Ссылка на другое место: на диск её не кладём, она могла бы вести за пределы папки.
    pub link: bool,
}

/// Дата, которую можно показать и записать: в испорченном архиве там бывает что угодно.
fn sane(t: Option<SystemTime>) -> Option<SystemTime> {
    let year_9999 = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(253_402_300_799);
    t.filter(|t| *t < year_9999)
}

/// Время Windows: сотни наносекунд с 1601 года.
fn file_time(v: u64) -> Option<SystemTime> {
    const UNIX: u64 = 116_444_736_000_000_000;
    let span = |t: u64| std::time::Duration::new(t / 10_000_000, (t % 10_000_000) as u32 * 100);
    sane(match v.checked_sub(UNIX) {
        Some(t) => SystemTime::UNIX_EPOCH.checked_add(span(t)),
        None => SystemTime::UNIX_EPOCH.checked_sub(span(UNIX - v)),
    })
}

// ---------- пароли ----------

/// Пароли живут только в памяти, пока открыта Kometa: на диск они не попадают.
static PASSWORDS: Mutex<Option<HashMap<PathBuf, String>>> = Mutex::new(None);

pub fn set_password(archive: &Path, p: String) {
    PASSWORDS.lock().unwrap().get_or_insert_default().insert(first_volume(archive), p);
    CACHE.lock().unwrap().retain(|c| c.0 != archive);
}

fn password(archive: &Path) -> Option<String> {
    PASSWORDS.lock().unwrap().as_ref()?.get(&first_volume(archive)).cloned()
}

/// Ошибка означает, что нужно спросить пароль.
pub fn asks_password(e: &str) -> bool {
    e == NEED_PASSWORD || e == WRONG_PASSWORD
}

fn no_entry(archive: &Path) -> String {
    if password(archive).is_some() { WRONG_PASSWORD } else { NEED_PASSWORD }.to_string()
}

/// Многотомный RAR всегда читают с первой части.
fn first_volume(path: &Path) -> PathBuf {
    let find = || -> Option<PathBuf> {
        let n = path.file_name()?.to_str()?;
        let base = n.get(..n.len().checked_sub(4)?).filter(|_| n.to_lowercase().ends_with(".rar"))?;
        let at = base.to_lowercase().rfind(".part")?;
        let num = base.get(at + 5..)?;
        if num.is_empty() || !num.bytes().all(|c| c.is_ascii_digit()) || num.parse::<u32>().ok()? == 1 {
            return None;
        }
        let one = path.with_file_name(format!("{}{:0w$}{}", &base[..at + 5], 1, &n[base.len()..], w = num.len()));
        one.is_file().then_some(one)
    };
    find().unwrap_or_else(|| path.to_path_buf())
}

// ---------- оглавление ----------

type Cached = (PathBuf, Option<SystemTime>, u64, Arc<Vec<Item>>);
/// Оглавления последних архивов: переход по папкам внутри не перечитывает файл.
static CACHE: Mutex<Vec<Cached>> = Mutex::new(Vec::new());

pub fn items(path: &Path) -> Result<Arc<Vec<Item>>, String> {
    let meta = fs::metadata(path).map_err(|e| humanize_io(&e))?;
    let (time, len) = (meta.modified().ok(), meta.len());
    if let Some(c) = CACHE.lock().unwrap().iter().find(|c| c.0 == path && c.1 == time && c.2 == len) {
        return Ok(c.3.clone());
    }
    let mut v = Vec::new();
    engine(path, None, &mut |i, _| {
        if v.len() < MAX_ITEMS && !i.link {
            v.push(i.clone());
        }
        Ok(Next::Skip)
    })?;
    let v = Arc::new(v);
    let mut c = CACHE.lock().unwrap();
    c.retain(|c| c.0 != path);
    if c.len() >= 6 {
        c.remove(0);
    }
    c.push((path.to_path_buf(), time, len, v.clone()));
    Ok(v)
}

// ---------- распаковка ----------

/// Куда писать данные элемента и как сообщать о ходе работы.
struct Out<'a> {
    file: BufWriter<File>,
    path: PathBuf,
    work: Option<(&'a SharedProgress, &'a AtomicBool)>,
    name: String,
    tally: &'a Tally,
}

/// Общее для одной распаковки.
struct Tally {
    good: std::cell::Cell<usize>,
    /// Первая ошибка: если не вышло ничего, показываем её.
    first: std::cell::RefCell<Option<String>>,
    /// Пометка «из интернета» самого архива: она должна перейти на всё, что из него достали.
    mark: Option<Vec<u8>>,
}

/// После такой ошибки продолжать незачем; остальные касаются одного файла.
fn fatal(e: &str) -> bool {
    e == CANCELLED || asks_password(e) || e.contains("недостаточно места")
}

impl Out<'_> {
    fn put(&mut self, b: &[u8]) -> Result<(), String> {
        if let Some((p, cancel)) = self.work {
            crate::ops::wait_if_paused(p, cancel);
            if cancel.load(Ordering::Relaxed) {
                return Err(CANCELLED.into());
            }
            p.lock().unwrap().done_bytes += b.len() as u64;
        }
        self.file.write_all(b).map_err(|e| humanize_io(&e))
    }
}

enum Next<'a> {
    Skip,
    Write(Out<'a>),
}

/// Обратный вызов движка: что делать с очередным элементом. Второе — на какой файл архива
/// ссылается этот элемент (одинаковые файлы RAR хранит один раз).
type Ask<'a, 'b> = dyn FnMut(&Item, Option<&str>) -> Result<Next<'b>, String> + 'a;

/// Места нет — дальше распаковывать бессмысленно; остальные ошибки касаются одного файла.
fn stop_if_full(e: &std::io::Error) -> Result<(), String> {
    if e.kind() == std::io::ErrorKind::StorageFull { Err(humanize_io(e)) } else { Ok(()) }
}

/// Раскладывает архив по местам, которые называет `place` (None — элемент не нужен).
pub fn write(path: &Path, place: &dyn Fn(&str) -> Option<PathBuf>, work: Option<(&SharedProgress, &AtomicBool)>) -> Result<u64, String> {
    let mut n = 0;
    let tally = Tally { good: Default::default(), first: Default::default(), mark: crate::platform::web_mark(path) };
    let mut done: HashMap<String, PathBuf> = HashMap::new();
    let mut taken: HashMap<String, String> = HashMap::new();
    let res = engine(path, Some(&|n| place(n).is_some()), &mut |i, same| {
        if work.is_some_and(|w| w.1.load(Ordering::Relaxed)) {
            return Err(CANCELLED.into());
        }
        let Some(mut to) = place(&i.name) else { return Ok(Next::Skip) };
        n += 1;
        let note = |why: &str| {
            if let Some((p, _)) = work {
                p.lock().unwrap().notes.push(format!("«{}» пропущен: {why}", i.name));
            }
        };
        if i.link {
            note("это ссылка, их Стриж не распаковывает");
            return Ok(Next::Skip);
        }
        if i.dir {
            if let Err(e) = fs::create_dir_all(&to)
                && !to.is_dir()
            {
                stop_if_full(&e)?;
                note(&humanize_io(&e));
            }
            return Ok(Next::Skip);
        }
        if let Some(p) = to.parent()
            && let Err(e) = fs::create_dir_all(p)
        {
            stop_if_full(&e)?;
            note(&format!("вместо папки там уже файл ({})", humanize_io(&e)));
            return Ok(Next::Skip);
        }
        // Windows не различает «A.txt» и «a.txt»: второй файл не должен затереть первый.
        let key = |p: &Path| p.to_string_lossy().to_lowercase();
        if taken.get(&key(&to)).is_some_and(|n| *n != i.name) || to.is_dir() {
            let name = to.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            to = crate::fs_model::unique_path(to.parent().unwrap_or(Path::new("")), &name);
        }
        taken.insert(key(&to), i.name.clone());
        if let Some((p, _)) = work {
            let mut p = p.lock().unwrap();
            p.current = to.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            p.done_files += 1;
        }
        if let Some(from) = same {
            // Оригинал мог остаться за пределами выбранного — тогда копировать не с чего.
            match done.get(from).map(|f| fs::copy(f, &to)) {
                Some(Ok(_)) => tally.good.set(tally.good.get() + 1),
                Some(Err(e)) => {
                    stop_if_full(&e)?;
                    note(&humanize_io(&e));
                }
                None => note(&format!("в архиве это повтор файла «{from}», а он не распакован")),
            }
            return Ok(Next::Skip);
        }
        let file = match File::create(&to) {
            Ok(f) => f,
            Err(e) if work.is_none() => return Err(format!("«{}»: {}", i.name, humanize_io(&e))),
            Err(e) => {
                stop_if_full(&e)?;
                note(&humanize_io(&e));
                return Ok(Next::Skip);
            }
        };
        done.insert(i.name.clone(), to.clone());
        Ok(Next::Write(Out { file: BufWriter::new(file), path: to, work, name: i.name.clone(), tally: &tally }))
    });
    let (good, first) = (tally.good.get(), tally.first.take());
    match (res, work) {
        // Часть файлов уже цела: из-за испорченного хвоста их не выбрасываем.
        (Err(e), Some((p, _))) if good > 0 && !fatal(&e) => {
            p.lock().unwrap().notes.push(format!("{e}. Дальше этого места прочитать не удалось"));
        }
        (Err(e), _) => return Err(first.filter(|_| !fatal(&e)).unwrap_or(e)),
        (Ok(()), _) if good == 0 && first.is_some() => return Err(first.unwrap()),
        _ => {}
    }
    Ok(n)
}

/// Дописывает файл и ставит дату; недописанное убирает. Один испорченный файл не останавливает остальные.
fn finish(mut o: Out, time: Option<SystemTime>, r: Result<(), String>) -> Result<(), String> {
    match r.and_then(|_| o.file.flush().map_err(|e| humanize_io(&e))) {
        Ok(()) => {
            if let Some(m) = &o.tally.mark {
                crate::platform::put_web_mark(&o.path, m);
            }
            if let Some(t) = time {
                let _ = o.file.get_ref().set_modified(t);
            }
            o.tally.good.set(o.tally.good.get() + 1);
            Ok(())
        }
        Err(e) => {
            let _ = fs::remove_file(&o.path);
            let Some((p, _)) = o.work.filter(|_| !fatal(&e)) else { return Err(e) };
            let why = if e == BROKEN { "его данные в архиве повреждены" } else { e.as_str() };
            p.lock().unwrap().notes.push(format!("«{}» не распакован: {why}", o.name));
            o.tally.first.borrow_mut().get_or_insert(e);
            Ok(())
        }
    }
}

fn pump(r: &mut dyn Read, o: &mut Out, bad: &dyn Fn(std::io::Error) -> String) -> Result<(), String> {
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        match r.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => o.put(&buf[..n])?,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(bad(e)),
        }
    }
}

/// Какие элементы нужны; None — только оглавление, без распаковки.
type Want<'a> = Option<&'a dyn Fn(&str) -> bool>;

fn engine<'b>(path: &Path, want: Want, ask: &mut Ask<'_, 'b>) -> Result<(), String> {
    match kind(path).ok_or(BROKEN)? {
        Kind::Zip => zip(path, ask),
        Kind::Rar => rar_apart(&first_volume(path), want.is_some(), ask),
        Kind::Seven => seven(path, want, ask),
        Kind::Tar(p) => tar(path, p, ask),
        Kind::One(p) => one(path, p, ask),
    }
}

fn broken(_: std::io::Error) -> String {
    BROKEN.into()
}

// ---------- ZIP ----------

fn zip_time(t: Option<zip::DateTime>) -> Option<SystemTime> {
    let t = t?;
    local_time([t.year() as u32, t.month() as u32, t.day() as u32, t.hour() as u32, t.minute() as u32, t.second() as u32])
}

fn local_time(v: [u32; 6]) -> Option<SystemTime> {
    use chrono::{Local, NaiveDate, TimeZone};
    let d = NaiveDate::from_ymd_opt(v[0] as i32, v[1], v[2])?.and_hms_opt(v[3], v[4], v[5])?;
    Some(SystemTime::from(Local.from_local_datetime(&d).earliest()?))
}

fn zip(path: &Path, ask: &mut Ask) -> Result<(), String> {
    let f = File::open(path).map_err(|e| humanize_io(&e))?;
    let mut za = zip::ZipArchive::new(BufReader::new(f)).map_err(|_| BROKEN.to_string())?;
    let pw = password(path);
    for i in 0..za.len() {
        let (item, locked) = {
            let Ok(f) = za.by_index_raw(i) else { continue };
            let name = normalized(&decode_name(f.name_raw()));
            let link = f.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000);
            (Item { name, dir: f.is_dir(), size: f.size(), time: zip_time(f.last_modified()), link }, f.encrypted())
        };
        let Next::Write(mut o) = ask(&item, None)? else { continue };
        let r = if locked {
            match &pw {
                None => Err(NEED_PASSWORD.to_string()),
                Some(p) => match za.by_index_decrypt(i, p.as_bytes()) {
                    // Старая защита ZIP узнаёт неверный пароль только по испорченным данным.
                    Ok(mut f) => pump(&mut f, &mut o, &|_| WRONG_PASSWORD.into()),
                    Err(zip::result::ZipError::InvalidPassword) => Err(WRONG_PASSWORD.to_string()),
                    Err(e) => Err(zip_error(e)),
                },
            }
        } else {
            match za.by_index(i) {
                Ok(mut f) => pump(&mut f, &mut o, &broken),
                Err(e) => Err(zip_error(e)),
            }
        };
        finish(o, item.time, r)?;
    }
    Ok(())
}

fn zip_error(e: zip::result::ZipError) -> String {
    match e {
        zip::result::ZipError::UnsupportedArchive(_) => "Архив сжат способом, который Стриж не поддерживает".into(),
        zip::result::ZipError::Io(e) => humanize_io(&e),
        _ => BROKEN.into(),
    }
}

// ---------- 7z ----------

fn seven(path: &Path, want: Want, ask: &mut Ask) -> Result<(), String> {
    use sevenz_rust2::{ArchiveReader, Error, Password};
    let pw = password(path);
    let f = File::open(path).map_err(|e| humanize_io(&e))?;
    let fail = |e: Error| match e {
        Error::PasswordRequired => NEED_PASSWORD.to_string(),
        Error::MaybeBadPassword(_) => no_entry(path),
        Error::Unsupported(_) | Error::UnsupportedCompressionMethod(_) | Error::ExternalUnsupported => {
            "Архив сжат способом, который Стриж не поддерживает".into()
        }
        Error::MaxMemLimited { .. } => "Для этого архива не хватает памяти".into(),
        // С неверным паролем заголовок и данные выглядят испорченными.
        _ if pw.is_some() => WRONG_PASSWORD.into(),
        _ => BROKEN.into(),
    };
    let key = pw.as_deref().map(Password::from).unwrap_or_else(Password::empty);
    let mut r = ArchiveReader::new(BufReader::new(f), key).map_err(fail)?;
    let item = |f: &sevenz_rust2::ArchiveEntry| Item {
        name: normalized(&f.name),
        dir: f.is_directory,
        size: f.size,
        // Преобразование из самой библиотеки на невозможной дате роняет программу.
        time: Some(f).filter(|f| f.has_last_modified_date).and_then(|f| file_time(f.last_modified_date.into())),
        link: f.has_windows_attributes
            && (f.windows_attributes & 0x400 != 0 || f.windows_attributes & 0x8000 != 0 && f.windows_attributes >> 28 == 0o12),
    };
    let Some(want) = want else {
        for f in &r.archive().files {
            ask(&item(f), None)?;
        }
        return Ok(());
    };
    // Блоки, в которых лежит нужное: остальные не распаковываем.
    let mut left: HashMap<usize, usize> = HashMap::new();
    let mut blocks: HashMap<String, usize> = HashMap::new();
    let mut any_locked = false;
    let a = r.archive();
    for (i, f) in a.files.iter().enumerate() {
        let Some(b) = a.stream_map.file_block_index.get(i).copied().flatten() else { continue };
        blocks.insert(f.name.clone(), b);
        if want(&normalized(&f.name)) {
            *left.entry(b).or_default() += 1;
            any_locked |= a.is_file_encrypted(i);
        }
    }
    if any_locked && pw.is_none() {
        return Err(NEED_PASSWORD.into());
    }
    let mut err: Option<String> = None;
    let res = r.for_each_entries_with_decision(|f, data| {
        use sevenz_rust2::EntryDecision::{Continue, SkipBlock, Stop};
        let block = blocks.get(&f.name).copied().filter(|_| f.has_stream);
        if let Some(b) = block
            && left.get(&b).is_none_or(|n| *n == 0)
        {
            return Ok(SkipBlock);
        }
        let it = item(f);
        if !want(&it.name) {
            return Ok(Continue);
        }
        if let Some(n) = block.and_then(|b| left.get_mut(&b)) {
            *n -= 1;
        }
        let bad = if any_locked { WRONG_PASSWORD } else { BROKEN };
        let res = match ask(&it, None) {
            Ok(Next::Write(mut o)) => {
                let r = pump(data, &mut o, &|_| bad.into());
                finish(o, it.time, r)
            }
            Ok(Next::Skip) => Ok(()),
            Err(e) => Err(e),
        };
        match res {
            Ok(()) => Ok(Continue),
            Err(e) => {
                err = Some(e);
                Ok(Stop)
            }
        }
    });
    match err {
        Some(e) => Err(e),
        None => res.map_err(fail),
    }
}

// ---------- TAR и одиночные сжатые файлы ----------

fn unpacked(path: &Path, p: Pack) -> Result<Box<dyn Read>, String> {
    let f = BufReader::with_capacity(1 << 18, File::open(path).map_err(|e| humanize_io(&e))?);
    Ok(match p {
        Pack::None => Box::new(f),
        Pack::Gz => Box::new(flate2::bufread::MultiGzDecoder::new(f)),
        Pack::Bz => Box::new(bzip2::bufread::MultiBzDecoder::new(f)),
        Pack::Xz => Box::new(lzma_rust2::XzReader::new(f, true)),
        Pack::Zst => Box::new(ruzstd::decoding::StreamingDecoder::new(f).map_err(|_| BROKEN.to_string())?),
    })
}

fn tar(path: &Path, p: Pack, ask: &mut Ask) -> Result<(), String> {
    let mut t = tar::Archive::new(unpacked(path, p)?);
    for e in t.entries().map_err(broken)? {
        let mut e = e.map_err(broken)?;
        let kind = e.header().entry_type();
        let dir = kind.is_dir();
        let (link, hard) = (kind.is_symlink(), kind.is_hard_link());
        if !dir && !link && !hard && !kind.is_file() && !kind.is_contiguous() && !kind.is_gnu_sparse() {
            continue;
        }
        // Жёсткая ссылка — полноценный файл, просто его содержимое уже записано в архиве раньше.
        let same = if hard { e.link_name_bytes().map(|b| normalized(&decode_name(&b))) } else { None };
        let time = e.header().mtime().ok().and_then(|s| SystemTime::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(s)));
        let item = Item { name: normalized(&decode_name(&e.path_bytes())), dir, size: e.size(), time: sane(time), link };
        if item.name.is_empty() {
            continue;
        }
        if let Next::Write(mut o) = ask(&item, same.as_deref())? {
            let r = pump(&mut e, &mut o, &broken);
            finish(o, item.time, r)?;
        }
    }
    Ok(())
}

fn one(path: &Path, p: Pack, ask: &mut Ask) -> Result<(), String> {
    let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "файл".into());
    let mut size = 0;
    // GZ хранит исходный размер в последних четырёх байтах.
    if p == Pack::Gz
        && let Ok(mut f) = File::open(path)
    {
        use std::io::{Seek, SeekFrom};
        let mut b = [0u8; 4];
        if f.seek(SeekFrom::End(-4)).is_ok() && f.read_exact(&mut b).is_ok() {
            size = u32::from_le_bytes(b) as u64;
        }
    }
    let time = fs::metadata(path).and_then(|m| m.modified()).ok();
    if let Next::Write(mut o) = ask(&Item { name, dir: false, size, time, link: false }, None)? {
        let r = unpacked(path, p).and_then(|mut r| pump(&mut r, &mut o, &broken));
        finish(o, time, r)?;
    }
    Ok(())
}

// ---------- RAR (движок UnRAR) ----------

/// Состояние, доступное обратному вызову UnRAR.
struct RarState<'a> {
    /// Куда отдавать данные и нужны ли они сейчас.
    put: &'a mut dyn FnMut(&[u8]) -> Result<(), String>,
    on: bool,
    err: Option<String>,
    pw: Option<Vec<u16>>,
    asked: bool,
    lost: bool,
}

extern "C" fn rar_call(msg: unrar_sys::UINT, user: unrar_sys::LPARAM, p1: unrar_sys::LPARAM, p2: unrar_sys::LPARAM) -> i32 {
    // SAFETY: `user` — указатель на RarState, который живёт дольше открытого архива; UnRAR зовёт
    // нас из того же потока. Буферы и их длины задаёт сам UnRAR.
    unsafe {
        let st = &mut *(user as *mut RarState);
        match msg {
            unrar_sys::UCM_PROCESSDATA => {
                let b = std::slice::from_raw_parts(p1 as *const u8, p2.max(0) as usize);
                if st.on
                    && let Err(e) = (st.put)(b)
                {
                    st.err = Some(e);
                    return -1;
                }
                1
            }
            unrar_sys::UCM_NEEDPASSWORDW => {
                st.asked = true;
                let Some(p) = &st.pw else { return -1 };
                let to = p1 as *mut unrar_sys::WCHAR;
                let n = p.len().min((p2 as usize).saturating_sub(1));
                for (i, c) in p[..n].iter().enumerate() {
                    *to.add(i) = *c as unrar_sys::WCHAR;
                }
                *to.add(n) = 0;
                1
            }
            // UnRAR не нашёл следующую часть.
            unrar_sys::UCM_CHANGEVOLUMEW if p2 == unrar_sys::RAR_VOL_ASK => {
                st.lost = true;
                -1
            }
            // Старый запрос без Юникода: ответим на новый.
            unrar_sys::UCM_NEEDPASSWORD => 0,
            unrar_sys::UCM_CHANGEVOLUME | unrar_sys::UCM_CHANGEVOLUMEW => 1,
            _ => 0,
        }
    }
}

/// Открытый архив: закрывается сам, даже если выйти раньше.
struct RarHandle(*const unrar_sys::Handle);

impl Drop for RarHandle {
    fn drop(&mut self) {
        // SAFETY: указатель получен от RAROpenArchiveEx и закрывается один раз.
        unsafe {
            unrar_sys::RARCloseArchive(self.0);
        }
    }
}

#[cfg(windows)]
fn wide(s: &std::ffi::OsStr) -> Vec<unrar_sys::WCHAR> {
    use std::os::windows::ffi::OsStrExt;
    s.encode_wide().chain([0]).collect()
}

#[cfg(not(windows))]
fn wide(s: &std::ffi::OsStr) -> Vec<unrar_sys::WCHAR> {
    s.to_string_lossy().chars().map(|c| c as unrar_sys::WCHAR).chain([0]).collect()
}

#[cfg(windows)]
fn narrow(s: &[unrar_sys::WCHAR]) -> String {
    let n = s.iter().position(|c| *c == 0).unwrap_or(s.len());
    String::from_utf16_lossy(&s[..n])
}

#[cfg(not(windows))]
fn narrow(s: &[unrar_sys::WCHAR]) -> String {
    s.iter().take_while(|c| **c != 0).filter_map(|c| char::from_u32(*c as u32)).collect()
}

/// Описание элемента архива — точно как `RARHeaderDataEx` в dll.hpp, где поля идут без выравнивания
/// (в библиотеке unrar_sys это не учтено).
#[repr(C, packed)]
struct Head {
    _arc: [u8; 1024],
    _arc_w: [unrar_sys::WCHAR; 1024],
    _file: [u8; 1024],
    file_w: [unrar_sys::WCHAR; 1024],
    flags: u32,
    _pack: [u32; 2],
    size: u32,
    size_high: u32,
    _os_crc: [u32; 2],
    file_time: u32,
    _ver_method_attr: [u32; 3],
    _comment: *mut u8,
    _comment_size: [u32; 3],
    _dict_hash: [u32; 2],
    _hash: [u8; 32],
    redir: u32,
    redir_name: *mut unrar_sys::WCHAR,
    redir_size: u32,
    _dir_target: u32,
    mtime: [u32; 2],
    _rest: [u32; 1100],
}

/// UnRAR держит часть состояния в общих переменных, поэтому работает по одному архиву за раз.
static RAR: Mutex<()> = Mutex::new(());

/// RAR разбирает чужая библиотека на C++. Держим её в отдельном процессе: на хитро испорченном архиве
/// упадёт он, а не окно с вкладками.
///
/// Помощник присылает кадры: «И» — элемент, «Д» — данные, «К» — конец элемента, «В» — всё; после каждого
/// элемента ждёт ответа, нужен ли он (кроме режима списка).
pub const FLAG: &str = "--unrar";

const ITEM: u8 = 1;
const DATA: u8 = 2;
const DONE: u8 = 3;
const END: u8 = 4;

fn send(w: &mut dyn Write, tag: u8, b: &[u8]) -> std::io::Result<()> {
    w.write_all(&[tag])?;
    w.write_all(&(b.len() as u32).to_le_bytes())?;
    w.write_all(b)
}

fn receive(r: &mut dyn Read, buf: &mut Vec<u8>) -> std::io::Result<u8> {
    let mut h = [0u8; 5];
    r.read_exact(&mut h)?;
    let n = u32::from_le_bytes([h[1], h[2], h[3], h[4]]) as usize;
    if n > 64 << 20 {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    buf.resize(n, 0);
    r.read_exact(buf)?;
    Ok(h[0])
}

type Wire = (String, bool, u64, Option<SystemTime>, bool, Option<String>);

/// Сторона помощника.
fn serve(path: &Path, list: bool, mut input: impl Read, output: impl Write) -> std::io::Result<()> {
    let mut b = Vec::new();
    if receive(&mut input, &mut b)? == ITEM {
        set_password(path, String::from_utf8_lossy(&b).into_owned());
    }
    let out = std::cell::RefCell::new(BufWriter::with_capacity(1 << 20, output));
    let gone = |_: std::io::Error| CANCELLED.to_string();
    let r = rar(
        path,
        &mut |i, same| {
            let w: Wire = (i.name.clone(), i.dir, i.size, i.time, i.link, same.map(str::to_string));
            let mut o = out.borrow_mut();
            send(&mut *o, ITEM, &serde_json::to_vec(&w).unwrap_or_default()).map_err(gone)?;
            if list {
                return Ok(false);
            }
            o.flush().map_err(gone)?;
            let mut yes = [0u8];
            input.read_exact(&mut yes).map_err(gone)?;
            Ok(yes[0] == 1)
        },
        &mut |b| send(&mut *out.borrow_mut(), DATA, b).map_err(gone),
        &mut |r| send(&mut *out.borrow_mut(), DONE, r.err().unwrap_or_default().as_bytes()).map_err(gone),
    );
    let mut o = out.borrow_mut();
    send(&mut *o, END, r.err().unwrap_or_default().as_bytes())?;
    o.flush()
}

/// Сторона окна.
fn follow(mut from: impl Read, mut to: impl Write, pw: Option<String>, extract: bool, ask: &mut Ask) -> Result<(), String> {
    // Помощник оборвался на полуслове: архив испорчен так, что библиотека не выдержала.
    let died = |_: std::io::Error| BROKEN.to_string();
    let hello = pw.as_ref().map_or((END, &b""[..]), |p| (ITEM, p.as_bytes()));
    send(&mut to, hello.0, hello.1).and_then(|_| to.flush()).map_err(died)?;
    let word = |b: &[u8]| if b.is_empty() { Ok(()) } else { Err(String::from_utf8_lossy(b).into_owned()) };
    let mut b = Vec::new();
    let mut out: Option<(Out, Option<SystemTime>)> = None;
    loop {
        let tag = match receive(&mut from, &mut b) {
            Ok(t) => t,
            Err(e) => {
                if let Some((o, t)) = out.take() {
                    finish(o, t, Err(BROKEN.into()))?;
                }
                return Err(died(e));
            }
        };
        match tag {
            ITEM => {
                let (name, dir, size, time, link, same): Wire = serde_json::from_slice(&b).map_err(|_| BROKEN)?;
                let next = ask(&Item { name, dir, size, time, link }, same.as_deref())?;
                if extract {
                    to.write_all(&[u8::from(matches!(next, Next::Write(_)))]).and_then(|_| to.flush()).map_err(died)?;
                }
                if let Next::Write(o) = next {
                    out = Some((o, time));
                }
            }
            DATA => {
                if let Some((o, _)) = &mut out
                    && let Err(e) = o.put(&b)
                {
                    let (o, t) = out.take().unwrap();
                    // Дальше данные этого файла прочитаем впустую: остальные могут уцелеть.
                    finish(o, t, Err(e))?;
                }
            }
            DONE => {
                if let Some((o, t)) = out.take() {
                    finish(o, t, word(&b))?;
                }
            }
            END => return word(&b),
            _ => return Err(BROKEN.into()),
        }
    }
}

fn rar_apart(path: &Path, extract: bool, ask: &mut Ask) -> Result<(), String> {
    File::open(path).map_err(|e| humanize_io(&e))?;
    let pw = password(path);
    if cfg!(test) {
        let ((from, w), (r, to)) = (std::io::pipe().map_err(broken)?, std::io::pipe().map_err(broken)?);
        let p = path.to_path_buf();
        let t = std::thread::spawn(move || serve(&p, !extract, r, w));
        let res = follow(from, to, pw, extract, ask);
        let _ = t.join();
        return res;
    }
    let mut cmd = std::process::Command::new(std::env::current_exe().map_err(|e| humanize_io(&e))?);
    cmd.arg(FLAG).arg(if extract { "x" } else { "l" }).arg(path);
    cmd.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // без окна консоли
    }
    let mut child = cmd.spawn().map_err(|e| humanize_io(&e))?;
    let (Some(from), Some(to)) = (child.stdout.take(), child.stdin.take()) else { return Err(BROKEN.into()) };
    let res = follow(BufReader::with_capacity(1 << 20, from), to, pw, extract, ask);
    // После отмены помощник ещё читает архив — ждать его незачем.
    let _ = child.kill();
    let _ = child.wait();
    res
}

/// Режим помощника: `strizh --unrar <l|x> <архив>`.
pub fn child_main(args: &[std::ffi::OsString]) {
    crate::platform::quiet_faults();
    let (Some(mode), Some(p)) = (args.first(), args.get(1)) else { return };
    let _ = serve(Path::new(p), mode == "l", std::io::stdin().lock(), std::io::stdout().lock());
}

/// Разбор RAR. `ask` — нужен ли элемент, `put` — его данные, `done` — чем он закончился.
#[allow(clippy::type_complexity)]
fn rar(
    path: &Path,
    ask: &mut dyn FnMut(&Item, Option<&str>) -> Result<bool, String>,
    put: &mut dyn FnMut(&[u8]) -> Result<(), String>,
    done: &mut dyn FnMut(Result<(), String>) -> Result<(), String>,
) -> Result<(), String> {
    use unrar_sys::*;
    File::open(path).map_err(|e| humanize_io(&e))?;
    let _one = RAR.lock().unwrap_or_else(|e| e.into_inner());
    // В Linux (только для тестов) UnRAR переводит имена через язык системы.
    #[cfg(not(windows))]
    // SAFETY: строка с нулём на конце; вызов идёт под замком.
    unsafe {
        unsafe extern "C" {
            fn setlocale(category: i32, locale: *const u8) -> *mut u8;
        }
        setlocale(6, c"C.UTF-8".as_ptr().cast());
    }
    let name = wide(path.as_os_str());
    let pw = password(path);
    let mut st = RarState { put, on: false, err: None, pw: pw.as_ref().map(|p| p.encode_utf16().collect()), asked: false, lost: false };
    let user = &mut st as *mut RarState as LPARAM;
    let fail = |code: i32, st: &mut RarState| -> String {
        if let Some(e) = st.err.take() {
            return e;
        }
        match code as _ {
            ERAR_MISSING_PASSWORD => NEED_PASSWORD.into(),
            ERAR_BAD_PASSWORD => no_entry(path),
            _ if st.lost => "Не найдена следующая часть архива: все части должны лежать в одной папке".into(),
            // В старых RAR неверный пароль виден только как испорченные данные.
            ERAR_BAD_DATA | ERAR_UNKNOWN | ERAR_BAD_ARCHIVE if st.asked => no_entry(path),
            ERAR_NO_MEMORY => "Для этого архива не хватает памяти".into(),
            ERAR_UNKNOWN_FORMAT => "Архив сделан более новой версией WinRAR".into(),
            _ => BROKEN.into(),
        }
    };
    // SAFETY: структуры созданы нулями, как требует описание UnRAR; строки оканчиваются нулём
    // и живут до закрытия архива, `st` — тоже.
    unsafe {
        let mut open: OpenArchiveDataEx = std::mem::zeroed();
        open.archive_name_w = name.as_ptr();
        open.open_mode = RAR_OM_EXTRACT;
        open.callback = Some(rar_call);
        open.user_data = user;
        let h = RAROpenArchiveEx(&raw mut open);
        if h.is_null() || open.open_result != 0 {
            if !h.is_null() {
                RARCloseArchive(h);
            }
            return Err(fail(open.open_result as i32, &mut st));
        }
        let h = RarHandle(h);
        loop {
            let mut head: Box<Head> = Box::new(std::mem::zeroed());
            let mut same = vec![0 as WCHAR; 2048];
            head.redir_name = same.as_mut_ptr();
            head.redir_size = same.len() as _;
            let code = RARReadHeaderEx(h.0, (&raw mut *head).cast());
            if code == ERAR_END_ARCHIVE {
                return Ok(());
            }
            if code != 0 {
                return Err(fail(code, &mut st));
            }
            let dir = head.flags & RHDF_DIRECTORY != 0;
            let filetime = { head.mtime }.into_iter().rev().fold(0u64, |a, v| a << 32 | v as u64);
            let time = if filetime > 0 {
                file_time(filetime)
            } else {
                let t = head.file_time;
                local_time([(t >> 25) + 1980, t >> 21 & 15, t >> 16 & 31, t >> 11 & 31, t >> 5 & 63, (t & 31) * 2])
            };
            // 1–3 — ссылки (пропускаем), 4 и 5 — такой же файл уже есть в архиве.
            let link = matches!({ head.redir }, 1..=3);
            let size = (head.size_high as u64) << 32 | head.size as u64;
            let item = Item { name: normalized(&narrow(&{ head.file_w })), dir, size, time, link };
            let copy = matches!({ head.redir }, 4 | 5).then(|| normalized(&narrow(&same)));
            let mut op = RAR_SKIP;
            // Продолжение файла из прошлой части: сам файл уже был.
            let tail = head.flags & RHDF_SPLITBEFORE != 0;
            if !item.name.is_empty() && !tail && ask(&item, copy.as_deref())? {
                st.on = true;
                op = RAR_TEST;
            }
            let code = RARProcessFileW(h.0, op, std::ptr::null(), std::ptr::null());
            let r = if code == 0 { Ok(()) } else { Err(fail(code, &mut st)) };
            match std::mem::take(&mut st.on) {
                true => done(r)?,
                false => r?,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_and_volumes() {
        let k = |n: &str| kind(Path::new(n));
        assert_eq!(k("a.RAR"), Some(Kind::Rar));
        assert_eq!(k("a.tar.gz"), Some(Kind::Tar(Pack::Gz)));
        assert_eq!(k("dump.sql.gz"), Some(Kind::One(Pack::Gz)));
        assert_eq!((k("a.docx"), k("rar")), (None, None));
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("игра.part01.rar"), t.path().join("игра.part02.rar"));
        fs::write(&b, "").unwrap();
        assert_eq!(first_volume(&b), b, "первой части нет — открываем что дали");
        fs::write(&a, "").unwrap();
        assert_eq!(first_volume(&b), a);
        for (n, s) in [("a.tar.gz", "a"), ("игра.part1.rar", "игра"), ("part.rar", "part"), ("v1.2.7z", "v1.2")] {
            assert_eq!(crate::archive::stem(Path::new(n)), s);
        }
    }

    fn job(p: &Path, to: &Path) -> (Result<u64, String>, Vec<String>) {
        let pr = SharedProgress::default();
        let r = write(p, &|n| crate::archive::safe_rel(n).map(|r| to.join(r)), Some((&pr, &AtomicBool::new(false))));
        let notes = pr.lock().unwrap().notes.clone();
        (r, notes)
    }

    /// Простейший RAR без сжатия.
    fn small_rar(files: &[(&str, &[u8])]) -> Vec<u8> {
        let crc = |b: &[u8]| {
            let mut c = flate2::Crc::new();
            c.update(b);
            c.sum()
        };
        let head = |body: Vec<u8>| [&(crc(&body) as u16).to_le_bytes()[..], &body].concat();
        let mut v = b"Rar!\x1A\x07\x00".to_vec();
        v.extend(head([&[0x73, 0, 0, 13, 0][..], &[0; 6]].concat()));
        for (name, data) in files {
            let mut h = vec![0x74, 0, 0x80];
            h.extend((32 + name.len() as u16).to_le_bytes());
            h.extend((data.len() as u32).to_le_bytes());
            h.extend((data.len() as u32).to_le_bytes());
            h.push(2);
            h.extend(crc(data).to_le_bytes());
            h.extend((46u32 << 25 | 12 << 21 | 27 << 16).to_le_bytes());
            h.extend([20, 0x30]);
            h.extend((name.len() as u16).to_le_bytes());
            h.extend(32u32.to_le_bytes());
            h.extend(name.as_bytes());
            v.extend(head(h));
            v.extend(*data);
        }
        v.extend([0xC4, 0x3D, 0x7B, 0, 0x40, 7, 0]);
        v
    }

    /// Окно и помощник договариваются через канал: нужное приходит, ненужное пропускается, обрыв не зависает.
    #[test]
    fn rar_goes_through_the_helper() {
        let t = tempfile::tempdir().unwrap();
        let big = vec![7u8; 3 << 20];
        let p = t.path().join("a.rar");
        fs::write(&p, small_rar(&[("one.txt", b"1"), ("skip.txt", b"no"), ("d\\big.bin", &big)])).unwrap();
        let names: Vec<_> = items(&p).unwrap().iter().map(|i| (i.name.clone(), i.size)).collect();
        assert_eq!(names, [("one.txt".into(), 1), ("skip.txt".into(), 2), ("d/big.bin".into(), 3 << 20)]);
        let out = t.path().join("out");
        let pr = SharedProgress::default();
        let place = |n: &str| (n != "skip.txt").then(|| out.join(n));
        assert_eq!(write(&p, &place, Some((&pr, &AtomicBool::new(false)))), Ok(2));
        assert_eq!(fs::read(out.join("d/big.bin")).unwrap(), big);
        assert!(fs::read(out.join("one.txt")).unwrap() == b"1" && !out.join("skip.txt").exists());
        // Отмена посреди файла.
        let stop = AtomicBool::new(true);
        assert_eq!(write(&p, &place, Some((&pr, &stop))), Err(CANCELLED.into()));
        // Помощник упал, успев прислать начало файла.
        let (r, mut w) = std::io::pipe().unwrap();
        let wire: Wire = ("x.txt".into(), false, 9, None, false, None);
        send(&mut w, ITEM, &serde_json::to_vec(&wire).unwrap()).unwrap();
        send(&mut w, DATA, b"abc").unwrap();
        drop(w);
        let mut left = 0;
        let e = follow(r, Vec::new(), None, false, &mut |i, _| {
            left += i.size;
            Ok(Next::Skip)
        });
        assert_eq!((e, left), (Err(BROKEN.into()), 9));
    }

    #[test]
    fn links_in_tar() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("a.tar");
        let mut b = tar::Builder::new(File::create(&p).unwrap());
        let mut h = tar::Header::new_gnu();
        h.set_size(2);
        h.set_mode(0o644);
        h.set_cksum();
        b.append_data(&mut h, "файл.txt", &b"ok"[..]).unwrap();
        for (kind, name) in [(tar::EntryType::Link, "жёсткая.txt"), (tar::EntryType::Symlink, "мягкая.txt")] {
            let mut h = tar::Header::new_gnu();
            h.set_entry_type(kind);
            h.set_size(0);
            b.append_link(&mut h, name, "файл.txt").unwrap();
        }
        b.into_inner().unwrap();
        let out = t.path().join("out");
        let (r, notes) = job(&p, &out);
        r.unwrap();
        assert_eq!(fs::read_to_string(out.join("жёсткая.txt")).unwrap(), "ok");
        assert!(!out.join("мягкая.txt").exists());
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("мягкая.txt"));
    }

    #[test]
    fn one_bad_file_leaves_the_rest() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("a.zip");
        let mut w = zip::ZipWriter::new(File::create(&p).unwrap());
        for i in 0..10 {
            let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            w.start_file(format!("{i}.txt"), o).unwrap();
            w.write_all(format!("содержимое-{i}-конец").as_bytes()).unwrap();
        }
        w.finish().unwrap();
        crate::platform::put_web_mark(&p, b"[ZoneTransfer]\r\nZoneId=3");
        let mut b = fs::read(&p).unwrap();
        let bad = "содержимое-4-".as_bytes();
        let at = b.windows(bad.len()).position(|x| x == bad).unwrap();
        b[at] ^= 1;
        let part = File::options().write(true).open(&p).unwrap();
        (&part).write_all(&b).unwrap();
        drop(part);
        let out = t.path().join("out");
        let (r, notes) = job(&p, &out);
        r.unwrap();
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("4.txt") && !out.join("4.txt").exists());
        assert_eq!((0..10).filter(|i| out.join(format!("{i}.txt")).exists()).count(), 9);
        assert_eq!(crate::platform::web_mark(&out.join("1.txt")).as_deref(), Some(&b"[ZoneTransfer]\r\nZoneId=3"[..]));
    }

    #[test]
    fn impossible_dates_are_ignored() {
        assert_eq!(file_time(u64::MAX), None);
        assert!(file_time(0).is_some() && file_time(116_444_736_000_000_000) == Some(SystemTime::UNIX_EPOCH));
        let far = SystemTime::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(1 << 60));
        assert_eq!(sane(far), None);
        // Настоящий 7z с такой датой: один пустой файл «a», всего 62 байта.
        let crc = |b: &[u8]| {
            let mut c = flate2::Crc::new();
            c.update(b);
            c.sum().to_le_bytes()
        };
        let mut head = vec![1, 5, 1, 0x0E, 1, 0x80, 0x0F, 1, 0x80, 0x11, 5, 0, b'a', 0, 0, 0, 0x14, 10, 1, 0];
        head.extend([0xFF; 8]);
        head.extend([0, 0]);
        let mut start = vec![0u8; 8];
        start.extend((head.len() as u64).to_le_bytes());
        start.extend(crc(&head));
        let mut b = vec![0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C, 0, 4];
        b.extend(crc(&start));
        b.extend(start);
        b.extend(head);
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("a.7z");
        fs::write(&p, &b).unwrap();
        assert_eq!(items(&p).unwrap()[0].time, None);
        let (r, notes) = job(&p, &t.path().join("out"));
        assert!(r.is_ok() && notes.is_empty(), "{notes:?}");
    }

    fn all(p: &Path, to: &Path) -> Result<u64, String> {
        write(p, &|n| crate::archive::safe_rel(n).map(|r| to.join(r)), None)
    }

    #[test]
    fn tar_and_single() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("a.tar.gz");
        let gz = flate2::write::GzEncoder::new(File::create(&p).unwrap(), flate2::Compression::fast());
        let mut b = tar::Builder::new(gz);
        let mut add = |n: &str, d: &[u8]| {
            let mut h = tar::Header::new_gnu();
            h.set_size(d.len() as u64);
            h.set_mode(0o644);
            h.set_mtime(1_700_000_000);
            // Имя пишем напрямую: библиотека не даёт создать опасный путь.
            h.as_gnu_mut().unwrap().name[..n.len()].copy_from_slice(n.as_bytes());
            h.set_cksum();
            b.append(&h, d).unwrap();
        };
        add("папка/привет.txt", "да".as_bytes());
        add("../наружу.txt", b"!");
        b.into_inner().unwrap().finish().unwrap();
        let out = t.path().join("out");
        all(&p, &out).unwrap();
        assert_eq!(fs::read_to_string(out.join("папка/привет.txt")).unwrap(), "да");
        assert!(!t.path().join("наружу.txt").exists());
        assert_eq!(items(&p).unwrap()[0].size, 4);

        let g = t.path().join("дамп.sql.gz");
        let mut e = flate2::write::GzEncoder::new(File::create(&g).unwrap(), flate2::Compression::fast());
        e.write_all(b"select 1").unwrap();
        e.finish().unwrap();
        assert_eq!((items(&g).unwrap()[0].name.as_str(), items(&g).unwrap()[0].size), ("дамп.sql", 8));
        all(&g, &out).unwrap();
        assert_eq!(fs::read(out.join("дамп.sql")).unwrap(), b"select 1");
    }

    #[test]
    fn garbage_is_an_error() {
        let t = tempfile::tempdir().unwrap();
        for n in ["a.zip", "a.rar", "a.7z", "a.tgz", "a.xz", "a.zst", "a.bz2"] {
            let p = t.path().join(n);
            fs::write(&p, "это не архив, а просто текст".repeat(20)).unwrap();
            assert!(all(&p, &t.path().join("out")).is_err(), "{n}");
        }
    }

    fn tree(dir: &Path, base: &Path, v: &mut Vec<(String, Option<Vec<u8>>)>) {
        for e in fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            let n = p.strip_prefix(base).unwrap().to_string_lossy().into_owned();
            if p.is_dir() {
                v.push((n, None));
                tree(&p, base, v);
            } else {
                v.push((n, Some(fs::read(&p).unwrap())));
            }
        }
    }

    /// Настоящие архивы из внешних программ: KOMETA_ARC=папка с `src` и `a`.
    #[test]
    #[ignore]
    fn real_archives() {
        let root = PathBuf::from(std::env::var("KOMETA_ARC").unwrap());
        let mut want = Vec::new();
        tree(&root.join("src"), &root.join("src"), &mut want);
        want.sort();
        let mut list: Vec<PathBuf> = fs::read_dir(root.join("a")).unwrap().flatten().map(|e| e.path()).collect();
        list.sort();
        for p in list {
            let n = p.file_name().unwrap().to_string_lossy().into_owned();
            let t = tempfile::tempdir().unwrap();
            let mut r = all(&p, t.path());
            let mut asked = 0;
            for pw in ["мимо", "123", "123пароль", "секрет"] {
                let Err(e) = &r else { break };
                assert_eq!(e, if asked == 0 { NEED_PASSWORD } else { WRONG_PASSWORD }, "{n}");
                asked += 1;
                set_password(&p, pw.into());
                let _ = fs::remove_dir_all(t.path());
                r = all(&p, t.path());
            }
            r.unwrap_or_else(|e| panic!("{n}: {e}"));
            let mut got = Vec::new();
            tree(t.path(), t.path(), &mut got);
            got.sort();
            assert_eq!(got.iter().map(|x| &x.0).collect::<Vec<_>>(), want.iter().map(|x| &x.0).collect::<Vec<_>>(), "{n}");
            assert!(got == want, "{n}: содержимое отличается");
            // Один файл из середины и оглавление.
            let one = tempfile::tempdir().unwrap();
            let f = crate::archive::extract_items(&p, &["Папка с файлами/вложенная".into()], one.path()).unwrap();
            assert!(f[0].join("Отчёт.docx").is_file(), "{n}");
            let time = fs::metadata(t.path().join("Папка с файлами/текст.txt")).unwrap().modified().unwrap();
            println!(
                "{n}: запросов пароля {asked}, элементов {}, дата {:?}",
                items(&p).unwrap().len(),
                chrono::DateTime::<chrono::Local>::from(time)
            );
        }
    }

    /// Испорченные архивы не роняют программу.
    #[test]
    #[ignore]
    fn mutated_archives() {
        let root = PathBuf::from(std::env::var("KOMETA_ARC").unwrap());
        let t = tempfile::tempdir().unwrap();
        let mut s = 11u64;
        for e in fs::read_dir(root.join("small")).unwrap().flatten() {
            let b = fs::read(e.path()).unwrap();
            for k in 0..150 {
                let mut v = b.clone();
                for _ in 0..1 + k % 8 {
                    s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    let i = (s >> 33) as usize % v.len();
                    v[i] = (s >> 20) as u8;
                }
                if k % 5 == 0 {
                    v.truncate((s >> 33) as usize % v.len());
                }
                let p = t.path().join(format!("{k}{}", e.file_name().to_string_lossy()));
                fs::write(&p, v).unwrap();
                set_password(&p, "123".into());
                let _ = items(&p);
                let _ = all(&p, &t.path().join("o"));
            }
        }
    }
}
