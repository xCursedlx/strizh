use crate::{fs_model::format_size, space::Node};
use eframe::egui::{self, Ui};
use serde::Deserialize;
use std::{
    path::{Path, PathBuf},
    time::SystemTime,
};

pub enum Outcome {
    Back,
    Stay,
    Trash(Vec<PathBuf>),
}
struct Item {
    path: PathBuf,
    size: u64,
    modified: SystemTime,
    ext: String,
    checked: bool,
    note: Option<Note>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Note {
    id: usize,
    purpose: String,
    effect: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    session: String,
    items: Vec<Note>,
}
pub struct Review {
    pub dir: PathBuf,
    pub visible: bool,
    session: String,
    items: Vec<Item>,
    input: String,
    message: String,
    confirm: bool,
}

fn eligible_dir(dir: &Path) -> bool {
    if !dir.is_absolute() || dir.parent().is_none() || crate::platform::is_remote(dir) || !crate::platform::has_bin(dir) {
        return false;
    }
    dir.ancestors().all(|p| {
        if let Some(name) = p.file_name() {
            let word = name.to_string_lossy().to_ascii_lowercase();
            if matches!(
                word.as_str(),
                "windows"
                    | "program files"
                    | "program files (x86)"
                    | "programdata"
                    | "appdata"
                    | "$recycle.bin"
                    | "system volume information"
                    | "recovery"
            ) {
                return false;
            }
        }
        p.symlink_metadata().is_ok_and(|m| {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if m.file_attributes() & 1024 != 0 {
                    return false;
                }
            }
            m.is_dir() && !m.is_symlink()
        })
    })
}
fn snapshot(path: &Path) -> Option<(u64, SystemTime)> {
    let m = path.symlink_metadata().ok()?;
    if !m.is_file() || m.is_symlink() {
        return None;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & (1 | 2 | 4 | 1024 | 4096 | 0x40000 | 0x400000) != 0 {
            return None;
        }
    }
    Some((m.len(), m.modified().ok()?))
}
impl Review {
    pub fn new(dir: &Path, cur: &Node) -> Self {
        let mut items = Vec::new();
        if eligible_dir(dir) {
            for n in cur.kids.iter().filter(|n| !n.rest && !n.is_dir).take(60) {
                let path = dir.join(&n.name);
                if path.parent() != Some(dir) || n.name.contains([':', '\u{fffd}']) {
                    continue;
                }
                if n.name.chars().any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')) {
                    continue;
                }
                let ext = path.extension().and_then(|v| v.to_str()).unwrap_or("").to_ascii_lowercase();
                if !matches!(ext.as_str(), "zip" | "7z" | "rar" | "iso" | "msi" | "log" | "tmp" | "mp4" | "mkv" | "mov" | "avi" | "webm") {
                    continue;
                }
                if let Some((size, modified)) = snapshot(&path)
                    && size == n.size
                {
                    items.push(Item { path, size, modified, ext, checked: false, note: None });
                }
            }
        }
        items.sort_by_key(|i| std::cmp::Reverse(i.size));
        Self {
            dir: dir.to_owned(),
            visible: true,
            items,
            session: format!("{:x}", SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_nanos()),
            input: String::new(),
            message: String::new(),
            confirm: false,
        }
    }
    pub fn pause(&mut self) {
        self.confirm = false;
        self.message = "Сохранённый список. Для обновления завершите разбор и откройте карту заново.".into();
    }

    fn prompt(&self) -> String {
        let list = self.items.iter().enumerate().map(|(i, f)| serde_json::json!({"id":i+1,"ext":f.ext,"bytes":f.size})).collect::<Vec<_>>();
        format!(
            r#"Помоги проверить место на диске. По расширению нельзя определить ценность файла. Для каждого номера кратко опиши вероятное назначение, риск удаления и что проверить. Не утверждай, что удалять безопасно. Отвечай по-русски, до 300 символов в каждом поле. Верни только JSON без Markdown по образцу {{"session":"{}","items":[{{"id":1,"purpose":"...","effect":"..."}}]}}. Список: {}"#,
            self.session,
            serde_json::Value::Array(list)
        )
    }
    fn import(&mut self) -> Result<(), &'static str> {
        if self.input.len() > 131072 {
            return Err("Ответ больше 128 КБ");
        }
        let reply: Reply = serde_json::from_str(self.input.trim()).map_err(|_| "Нужен JSON без разметки и дополнительных полей")?;
        if reply.session != self.session || reply.items.is_empty() {
            return Err("Нет пояснений или ответ относится к другому списку");
        }
        let mut seen = std::collections::HashSet::new();
        for n in &reply.items {
            if n.id == 0
                || n.id > self.items.len()
                || !seen.insert(n.id)
                || [&n.purpose, &n.effect].iter().any(|v| {
                    v.trim().is_empty()
                        || v.chars().count() > 300
                        || v.chars().any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
                })
            {
                return Err("Проверьте номера и длину пояснений");
            }
        }
        for i in &mut self.items {
            i.checked = false;
            i.note = None;
        }
        for n in reply.items {
            let k = n.id - 1;
            self.items[k].note = Some(n);
        }
        self.confirm = false;
        self.input.clear();
        Ok(())
    }
    fn selected(&self) -> Option<Vec<PathBuf>> {
        let mut paths = Vec::new();
        for i in self.items.iter().filter(|i| i.checked) {
            if !eligible_dir(i.path.parent()?) || snapshot(&i.path) != Some((i.size, i.modified)) {
                return None;
            }
            paths.push(i.path.clone());
        }
        (!paths.is_empty()).then_some(paths)
    }
    pub fn show(&mut self, ui: &mut Ui, h: f32) -> Outcome {
        if ui.button("← К карте").clicked() {
            return Outcome::Back;
        }
        ui.heading(if self.confirm {
            "Проверьте выбранные файлы"
        } else {
            "Разбор файлов текущей папки"
        });
        if self.items.is_empty() {
            ui.label("Нет подходящих файлов. Откройте на карте локальную папку с архивами, видео, образами, MSI, LOG или TMP. Подпапки и группа мелких файлов не включаются.");
            return Outcome::Stay;
        }
        if !self.confirm {
            ui.label("Только файлы этой папки. В запросе номера, расширения и размеры. Вставьте запрос в чат и верните ответ сюда. Оценки модели могут быть ошибочны.");
            ui.horizontal_wrapped(|ui| {
                if ui.button("1. Копировать запрос").clicked() {
                    ui.ctx().copy_text(self.prompt());
                    self.message = "Запрос скопирован".into();
                }
                ui.add(egui::TextEdit::singleline(&mut self.input).hint_text("2. Вставьте JSON").char_limit(131073).desired_width(200.));
                if ui.button("3. Проверить ответ").clicked() {
                    self.message = self.import().map_or_else(String::from, |_| "Пояснения загружены".into());
                }
            });
        } else {
            ui.label("Проверьте резервные копии. Если Windows предложит удалить файлы навсегда, нажмите «Нет». Место освободится после очистки корзины.");
        }
        ui.label(&self.message);
        egui::ScrollArea::vertical().id_salt(("cleanup", self.confirm)).max_height((h - 148.).max(90.)).auto_shrink([false, true]).show(
            ui,
            |ui| {
                for (k, i) in self.items.iter_mut().enumerate() {
                    if self.confirm && !i.checked {
                        continue;
                    }
                    let title =
                        format!("#{}   {}   {}", k + 1, format_size(i.size), i.path.file_name().unwrap_or_default().to_string_lossy());
                    if self.confirm {
                        ui.strong(title);
                    } else {
                        ui.checkbox(&mut i.checked, title);
                    }
                    ui.label(i.path.display().to_string());
                    if let Some(note) = &i.note {
                        ui.label(format!("Оценка модели · {}", note.purpose));
                        ui.label(format!("После удаления · {}", note.effect));
                    } else {
                        ui.label("Без оценки. Проверьте содержимое и наличие резервной копии.");
                    }
                    ui.separator();
                }
            },
        );
        let mut out = Outcome::Stay;
        ui.horizontal_wrapped(|ui| {
            let n = self.items.iter().filter(|i| i.checked).count();
            let bytes = self.items.iter().filter(|i| i.checked).map(|i| i.size).sum();
            ui.strong(format!("Выбрано {n} · {}", format_size(bytes)));
            if self.confirm {
                if ui.button("Изменить выбор").clicked() {
                    self.confirm = false;
                }
                if ui.button("Отправить в корзину").clicked() {
                    if let Some(paths) = self.selected() {
                        out = Outcome::Trash(paths);
                    } else {
                        self.message = "Файл изменился или недоступен. Повторите сканирование.".into();
                        self.confirm = false;
                    }
                }
            } else if ui.add_enabled(n > 0, egui::Button::new("Проверить выбор")).clicked() {
                self.confirm = true;
                self.message.clear();
            }
        });
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    fn sample() -> (tempfile::TempDir, Review) {
        let d = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        for name in ["Личный архив.zip", "данные.txt", "пакет.tmp"] {
            fs::write(d.path().join(name), b"private-content").unwrap();
        }
        let node = crate::space::scan(d.path(), &Default::default(), &Default::default()).unwrap();
        let r = Review::new(d.path(), &node);
        assert_eq!(r.items.len(), 2);
        (d, r)
    }
    fn note(id: usize) -> serde_json::Value {
        serde_json::json!({"id":id,"purpose":"Архив","effect":"Пропадёт копия"})
    }
    #[test]
    fn export_is_minimal() {
        let (d, r) = sample();
        let s = r.prompt();
        for secret in ["Личный", "данные", "пакет", "private-content", d.path().to_str().unwrap()] {
            assert!(!s.contains(secret));
        }
        assert!(r.selected().is_none());
    }
    #[test]
    fn reject_invalid_suggestions() {
        let (_d, mut r) = sample();
        for list in [
            vec![note(0)],
            vec![note(3)],
            vec![note(1), note(1)],
            vec![serde_json::json!({"id":1,"purpose":"a","effect":"b","checked":true})],
            vec![serde_json::json!({"id":1,"purpose":"a","effect":"b","path":"other"})],
        ] {
            r.input = serde_json::json!({"session":r.session,"items":list}).to_string();
            assert!(r.import().is_err());
            assert!(r.items.iter().all(|i| i.note.is_none() && !i.checked));
        }
        r.input = serde_json::json!({"session":"old","items":[note(1)]}).to_string();
        assert!(r.import().is_err());
    }
    #[test]
    fn review_requires_fresh_selection() {
        let (_d, mut r) = sample();
        r.items[1].checked = true;
        r.input = serde_json::json!({"session":r.session,"items":[note(1)]}).to_string();
        r.import().unwrap();
        assert!(r.selected().is_none() && r.items[0].note.is_some());
        r.items[0].checked = true;
        assert_eq!(r.selected().unwrap(), vec![r.items[0].path.clone()]);
        fs::write(&r.items[0].path, b"changed").unwrap();
        assert!(r.selected().is_none());
    }
    #[cfg(debug_assertions)]
    #[test]
    fn hidden_map_keeps_scan_and_review() {
        use crate::app::{Action, App, ToolKind};
        let profile = tempfile::tempdir().unwrap();
        if std::env::var_os("STRIZH_MAP_CHILD").is_none() {
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "cleanup::tests::hidden_map_keeps_scan_and_review", "--nocapture"])
                .env("STRIZH_TEST_PROFILE", profile.path())
                .env("STRIZH_MAP_CHILD", "1")
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            return;
        }
        let (d, mut review) = sample();
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut app = App::new(&cc, Some(d.path().to_owned()), true);
        let map = || Action::SpaceMap(d.path().to_owned());
        app.apply(map(), &ctx);
        let serial = app.tool.as_ref().unwrap().serial;
        app.apply(Action::HideTool, &ctx);
        assert!(app.tool.is_none());
        for _ in 0..200 {
            app.process_messages();
            app.apply(Action::ResumeMap, &ctx);
            let ready = matches!(app.tool.as_ref().unwrap().kind, ToolKind::Map { node: Some(_), .. });
            app.apply(Action::HideTool, &ctx);
            if ready {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        app.apply(Action::ResumeMap, &ctx);
        let t = app.tool.as_mut().unwrap();
        assert_eq!(t.serial, serial);
        assert!(matches!(t.kind, ToolKind::Map { node: Some(_), .. }));
        let original = review.prompt();
        review.input = serde_json::json!({"session":review.session,"items":[note(1)]}).to_string();
        let reply = review.input.clone();
        review.import().unwrap();
        review.input = reply;
        review.items[0].checked = true;
        review.confirm = true;
        t.cleanup = Some(review);
        app.apply(Action::HideTool, &ctx);
        app.apply(Action::SpaceMap(profile.path().to_owned()), &ctx);
        assert!(app.tool.as_ref().unwrap().cleanup.is_none());
        app.apply(Action::HideTool, &ctx);
        app.apply(map(), &ctx);
        let r = app.tool.as_mut().unwrap().cleanup.as_mut().unwrap();
        assert_eq!(r.prompt(), original);
        assert!(!r.confirm && r.items[0].checked && r.items[0].note.is_some());
        r.import().unwrap();
        r.items[0].checked = true;
        fs::write(&r.items[0].path, b"changed").unwrap();
        assert!(r.selected().is_none());
        app.apply(Action::CloseTool, &ctx);
        app.apply(map(), &ctx);
        assert_ne!(app.tool.as_ref().unwrap().serial, serial);
        assert!(app.tool.as_ref().unwrap().cleanup.is_none());
        app.apply(Action::CloseTool, &ctx);
    }

    #[test]
    fn review_renders() {
        let (_d, mut r) = sample();
        let ctx = egui::Context::default();
        for confirm in [false, true] {
            r.confirm = confirm;
            r.items[0].checked = confirm;
            let mut out = ctx.run_ui(Default::default(), |ui| {
                assert!(matches!(r.show(ui, 350.), Outcome::Stay));
            });
            out.textures_delta.clear();
            assert!(!out.shapes.is_empty());
        }
    }
}
