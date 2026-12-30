//! Миниатюры: изображения декодируем сами, а для видео, PDF, программ и ярлыков
//! на Windows берём миниатюру или иконку у оболочки (как в проводнике).
//! Очередь LIFO — при быстрой прокрутке сначала готовятся видимые сейчас файлы.
//! Память ограничена: храним только уменьшенные копии и периодически чистим кэш.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::SystemTime;

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use image::{DynamicImage, ImageDecoder, ImageReader};

use crate::fs_model::Entry;
use crate::search::Wake;

/// Файл, размер, страница (только у PDF), дата изменения: файл поменяли — картинка нужна новая.
type Key = (PathBuf, u32, u32, Option<SystemTime>);

/// Откуда брать картинку для файла.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Src {
    /// Декодируем сами (PNG, JPEG…); на Windows при неудаче — спрашиваем оболочку.
    Image,
    /// Миниатюра оболочки Windows (видео, PDF, PSD…); если её нет — показываем свою плитку.
    ShellThumb,
    /// Настоящая иконка файла (программы, ярлыки, .ico).
    ShellIcon,
    /// Страница PDF или документа Office, рисуем сами.
    Pdf(u32),
}

impl Src {
    fn page(self) -> u32 {
        if let Src::Pdf(n) = self { n } else { 0 }
    }
}

/// Документ, который Kometa листает страницами: PDF и файлы Office.
pub fn is_paged(e: &crate::fs_model::Entry) -> bool {
    !e.is_dir && (e.kind == crate::fs_model::FileKind::Pdf || crate::office::supports(&e.ext))
}

/// Нужна ли файлу миниатюра и какая.
pub fn source_for(e: &crate::fs_model::Entry) -> Option<Src> {
    use crate::fs_model::FileKind;
    if e.cloud {
        // Миниатюру из облака Windows отдаёт сама, не скачивая файл; сами его не читаем.
        return (cfg!(windows) && matches!(e.kind, FileKind::Image | FileKind::Video)).then_some(Src::ShellThumb);
    }
    if is_paged(e) {
        let max = if e.kind == FileKind::Pdf { crate::pdf::MAX_FILE } else { crate::office::MAX_FILE };
        return (e.size > 0 && e.size <= max).then_some(Src::Pdf(0));
    }
    if e.is_dir || e.size > MAX_FILE {
        return None;
    }
    let shell = cfg!(windows);
    match e.kind {
        FileKind::Image => match e.ext.as_str() {
            "psd" | "heic" | "heif" | "avif" | "svg" | "tif" | "tiff" | "raw" | "cr2" | "nef" | "dng" => shell.then_some(Src::ShellThumb),
            "ico" if shell => Some(Src::ShellIcon),
            _ => Some(Src::Image),
        },
        FileKind::Executable | FileKind::Shortcut if shell => Some(Src::ShellIcon),
        FileKind::Video | FileKind::Presentation if shell => Some(Src::ShellThumb),
        _ => None,
    }
}

enum Slot {
    Pending,
    /// Текстура, когда загружена, когда последний раз показана.
    Ready(TextureHandle, std::time::Instant, std::time::Instant),
    Failed,
}

struct Queue {
    closed: std::sync::atomic::AtomicBool,
    jobs: Mutex<Vec<(Key, Src)>>,
    cv: Condvar,
}

pub struct Thumbs {
    startup: Option<(SyncSender<Done>, Wake)>,
    check_budget: bool,
    map: HashMap<Key, Slot>,
    queue: Arc<Queue>,
    done: Receiver<Done>,
    /// Сколько страниц в уже открывавшихся PDF.
    pages: HashMap<PathBuf, u32>,
}

/// Картинку для чужих форматов рисует расширение другой программы, и оно может зависнуть навсегда.
/// Тогда на смену застрявшему потоку выходит новый.
const STUCK: std::time::Duration = std::time::Duration::from_secs(15);
const MAX_SPARE: usize = 6;

fn worker(q: Arc<Queue>, tx: SyncSender<Done>, wake: Wake, spare: usize) {
    let run = move || {
        loop {
            let job = {
                let mut jobs = q.jobs.lock().unwrap();
                while jobs.is_empty() {
                    if q.closed.load(std::sync::atomic::Ordering::Relaxed) {
                        return;
                    }
                    jobs = q.cv.wait(jobs).unwrap();
                }
                jobs.pop().unwrap()
            };
            let ((path, size, page, at), src) = job;
            let mut pages = None;
            let shell = |icon: bool| {
                if !cfg!(windows) {
                    return None;
                }
                let (ready, wait) = mpsc::channel::<()>();
                let (q, tx, wake) = (q.clone(), tx.clone(), wake.clone());
                let watch = std::thread::spawn(move || {
                    let late = matches!(wait.recv_timeout(STUCK), Err(mpsc::RecvTimeoutError::Timeout));
                    if late && spare < MAX_SPARE {
                        crate::log::write("миниатюры: чужое расширение не отвечает, рисуем в новом потоке");
                        worker(q, tx, wake, spare + 1);
                    }
                    late
                });
                let img = shell_thumb(&path, size, icon);
                drop(ready);
                Some((img, watch.join().unwrap_or(false)))
            };
            let mut replaced = false;
            let mut ask = |icon: bool| {
                let (img, late) = shell(icon)?;
                replaced |= late;
                img
            };
            let img = match src {
                Src::Pdf(n) => crate::pdf::page(&path, n, size).map(|p| {
                    pages = Some(p.pages);
                    ColorImage::from_rgba_premultiplied([p.w, p.h], &p.rgba)
                }),
                Src::Image => decode_thumb(&path, size).or_else(|| if absurd(&path) { None } else { ask(false) }),
                Src::ShellThumb => ask(false),
                Src::ShellIcon => ask(true),
            };
            if tx.send(((path, size, page, at), img, pages)).is_err() {
                return;
            }
            wake();
            if replaced && spare < MAX_SPARE {
                return; // смена уже работает
            }
        }
    };
    let _ = std::thread::Builder::new().name("strizh-thumb".into()).spawn(run);
}

type Done = (Key, Option<ColorImage>, Option<u32>);

const MAX_QUEUE: usize = 256;
const MAX_ENTRIES: usize = 900;
/// Предел памяти под миниатюры.
const MAX_BYTES: usize = 96 << 20;
/// Файлы больше этого размера не декодируем (огромные TIFF/PNG).
pub const MAX_FILE: u64 = 60 << 20;

impl Drop for Thumbs {
    fn drop(&mut self) {
        let mut jobs = self.queue.jobs.lock().unwrap_or_else(|e| e.into_inner());
        jobs.clear();
        self.queue.closed.store(true, std::sync::atomic::Ordering::Relaxed);
        self.queue.cv.notify_all();
    }
}

impl Thumbs {
    pub fn new(wake: Wake) -> Thumbs {
        let queue = Arc::new(Queue { closed: Default::default(), jobs: Mutex::new(Vec::new()), cv: Condvar::new() });
        let (tx, done) = mpsc::sync_channel(12);
        Thumbs { startup: Some((tx, wake)), check_budget: false, map: HashMap::new(), queue, done, pages: HashMap::new() }
    }

    /// Возвращает готовую миниатюру и прогресс её проявления (0..1) или ставит файл в очередь.
    pub fn get(&mut self, e: &Entry, size: u32, src: Src) -> Option<(TextureHandle, f32)> {
        let key = (e.path.clone(), size, src.page(), e.modified);
        match self.map.get_mut(&key) {
            Some(Slot::Ready(t, at, used)) => {
                *used = std::time::Instant::now();
                Some((t.clone(), crate::anim::progress(*at, 0.0, 200.0)))
            }
            Some(_) => None,
            None => {
                if let Some((tx, wake)) = self.startup.take() {
                    let n = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).clamp(1, 3);
                    for _ in 0..n {
                        worker(self.queue.clone(), tx.clone(), wake.clone(), 0);
                    }
                }
                self.map.insert(key.clone(), Slot::Pending);
                let mut jobs = self.queue.jobs.lock().unwrap();
                jobs.push((key, src));
                // Старые запросы (уже прокрученные) выбрасываем — они перезапросятся при показе.
                while jobs.len() > MAX_QUEUE {
                    let (old, _) = jobs.remove(0);
                    self.map.remove(&old);
                }
                drop(jobs);
                self.queue.cv.notify_one();
                None
            }
        }
    }

    pub fn poll(&mut self, ctx: &egui::Context) {
        let mut bytes = 0usize;
        while let Ok((key, img, pages)) = self.done.try_recv() {
            if let Some(n) = pages {
                self.pages.insert(key.0.clone(), n);
            }
            // Если запрос уже выброшен из кэша — результат не нужен.
            if !self.map.contains_key(&key) {
                continue;
            }
            let slot = match img {
                Some(img) => {
                    bytes += img.pixels().len() * 4;
                    let name = "thumb";
                    Slot::Ready(ctx.load_texture(name, img, TextureOptions::LINEAR), std::time::Instant::now(), std::time::Instant::now())
                }
                None => Slot::Failed,
            };
            self.map.insert(key, slot);
            self.check_budget = true;
            if bytes >= 4 << 20 {
                ctx.request_repaint();
                break;
            }
        }
        if self.check_budget {
            self.evict();
        }
    }

    /// Уже готовая миниатюра без постановки в очередь.
    pub fn peek(&self, e: &Entry, size: u32) -> Option<TextureHandle> {
        match self.map.get(&(e.path.clone(), size, 0, e.modified)) {
            Some(Slot::Ready(t, ..)) => Some(t.clone()),
            _ => None,
        }
    }

    pub fn pdf_pages(&self, path: &Path) -> Option<u32> {
        self.pages.get(path).copied()
    }

    /// Файл уже пробовали показать, и не вышло.
    pub fn failed(&self, e: &Entry, size: u32, src: Src) -> bool {
        matches!(self.map.get(&(e.path.clone(), size, src.page(), e.modified)), Some(Slot::Failed))
    }

    /// Держим память в рамках: убираем то, что дольше всего не показывали (видимое не мигает).
    fn evict(&mut self) {
        let size = |s: &Slot| if let Slot::Ready(t, ..) = s { t.byte_size() } else { 0 };
        let mut total: usize = self.map.values().map(size).sum();
        self.check_budget = false;
        if total <= MAX_BYTES && self.map.len() <= MAX_ENTRIES {
            return;
        }
        let mut old: Vec<(std::time::Instant, Key, usize)> = self
            .map
            .iter()
            .filter_map(|(k, s)| if let Slot::Ready(_, _, used) = s { Some((*used, k.clone(), size(s))) } else { None })
            .collect();
        old.sort_by_key(|x| x.0);
        let recent = std::time::Duration::from_secs(2);
        for (used, k, b) in old {
            if total <= MAX_BYTES * 2 / 3 && self.map.len() <= MAX_ENTRIES * 2 / 3 {
                break;
            }
            if used.elapsed() < recent {
                self.check_budget = true;
                break;
            }
            total -= b;
            self.map.remove(&k);
        }
        if self.map.len() > MAX_ENTRIES * 2 {
            self.map.retain(|_, v| !matches!(v, Slot::Failed));
        }
    }

    /// Сбросить кэш для файла (после переименования/изменения).
    pub fn forget(&mut self, path: &Path) {
        self.map.retain(|k, _| k.0 != path);
        self.pages.remove(path);
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.map.len()
    }
}

/// Картинка под курсором при перетаскивании в другие программы: иконка первого файла.
pub fn drag_preview_png(paths: &[PathBuf]) -> Option<Vec<u8>> {
    let first = paths.first()?;
    let (w, h, px) = crate::platform::shell_image(first, 64, true)?;
    // Из предумноженной альфы — в обычную (PNG хранит обычную).
    let mut straight = px;
    for c in straight.chunks_exact_mut(4) {
        let a = c[3] as u32;
        if a > 0 && a < 255 {
            for v in &mut c[..3] {
                *v = ((*v as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    let img = image::RgbaImage::from_raw(w as u32, h as u32, straight)?;
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

fn shell_thumb(path: &Path, size: u32, icon: bool) -> Option<ColorImage> {
    let (w, h, px) = crate::platform::shell_image(path, size, icon)?;
    Some(ColorImage::from_rgba_premultiplied([w, h], &px))
}

/// Больше памяти на одну картинку не отдаём (это снимок примерно на 170 мегапикселей).
const MAX_DECODED: u64 = 512 << 20;

/// Картинка заявляет немыслимые размеры. Такую не отдаём и Windows: она зависла бы на ней надолго.
/// Снимок на 200 мегапикселей ещё проходит, его Windows уменьшает сама.
fn absurd(path: &Path) -> bool {
    let size = ImageReader::open(path).ok().and_then(|r| r.with_guessed_format().ok()).and_then(|r| r.into_dimensions().ok());
    size.is_some_and(|(w, h)| w > 60_000 || h > 60_000 || w as u64 * h as u64 > 400_000_000)
}

pub fn decode_thumb(path: &Path, size: u32) -> Option<ColorImage> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() == 0 || meta.len() > MAX_FILE {
        return None;
    }
    let reader = ImageReader::open(path).ok()?.with_guessed_format().ok()?;
    let mut decoder = reader.into_decoder().ok()?;
    // Размеры в заголовке может написать кто угодно: без проверки крошечный файл потребует всю память.
    let (w, h) = decoder.dimensions();
    if decoder.total_bytes() > MAX_DECODED || w > 60_000 || h > 60_000 {
        return None;
    }
    let orientation = decoder.orientation().ok();
    let mut img = DynamicImage::from_decoder(decoder).ok()?;
    // Быстрое уменьшение до нужного размера (сохраняя пропорции).
    if img.width() > size || img.height() > size {
        img = img.thumbnail(size, size);
    }
    if let Some(o) = orientation {
        img.apply_orientation(o);
    }
    let rgba = img.to_rgba8();
    Some(ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], rgba.as_raw()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// PNG в 65 байт, который объявляет себя картинкой 200 000 × 200 000.
    #[test]
    fn image_bomb_is_refused() {
        let b: &[u8] = &[
            137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 3, 13, 64, 0, 3, 13, 64, 8, 0, 0, 0, 0, 0xF9, 0x38, 0xA0,
            0xA0, 0, 0, 0, 8, 73, 68, 65, 84, 0x78, 0x9C, 3, 0, 0, 0, 0, 1, 0x48, 0x82, 0x19, 0xD2, 0, 0, 0, 0, 73, 69, 78, 68, 0xAE, 0x42,
            0x60, 0x82,
        ];
        let mut b = b.to_vec();
        // Контрольную сумму заголовка считаем здесь же.
        let mut crc = !0u32;
        for x in &b[12..29] {
            crc ^= *x as u32;
            for _ in 0..8 {
                crc = if crc & 1 != 0 { crc >> 1 ^ 0xEDB8_8320 } else { crc >> 1 };
            }
        }
        b[29..33].copy_from_slice(&(!crc).to_be_bytes());
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("bomb.png");
        std::fs::write(&p, b).unwrap();
        assert_eq!(image::image_dimensions(&p).unwrap(), (200_000, 200_000));
        assert!(decode_thumb(&p, 256).is_none());
        assert!(absurd(&p), "и Windows её не отдаём");
    }

    #[test]
    fn decodes_and_downscales() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("big.png");
        let img = image::RgbaImage::from_fn(1200, 600, |x, y| image::Rgba([(x % 256) as u8, (y % 256) as u8, 128, 255]));
        img.save(&p).unwrap();
        let th = decode_thumb(&p, 128).expect("thumb");
        assert_eq!(th.resolution(), [128, 64]);
        // Маленькие картинки не увеличиваются.
        let small = t.path().join("s.png");
        image::RgbaImage::new(20, 10).save(&small).unwrap();
        assert_eq!(decode_thumb(&small, 128).unwrap().resolution(), [20, 10]);
    }

    #[test]
    fn rejects_garbage_and_empty() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("fake.jpg");
        std::fs::write(&p, b"not an image at all").unwrap();
        assert!(decode_thumb(&p, 64).is_none());
        let e = t.path().join("empty.png");
        std::fs::write(&e, b"").unwrap();
        assert!(decode_thumb(&e, 64).is_none());
    }

    #[test]
    fn queue_roundtrip() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("a.png");
        image::RgbaImage::new(300, 300).save(&p).unwrap();
        let ctx = egui::Context::default();
        let wake: Wake = Arc::new(|| {});
        let mut th = Thumbs::new(wake);
        let e = Entry::from_path(&p).unwrap();
        assert!(th.get(&e, 96, Src::Image).is_none());
        let start = std::time::Instant::now();
        loop {
            th.poll(&ctx);
            if th.get(&e, 96, Src::Image).is_some() {
                break;
            }
            assert!(start.elapsed().as_secs() < 10, "миниатюра не готова");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(th.len(), 1);
        let queue = Arc::downgrade(&th.queue);
        drop(th);
        let at = std::time::Instant::now();
        while queue.upgrade().is_some() {
            assert!(at.elapsed().as_secs() < 5);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}
