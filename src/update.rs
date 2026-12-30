//! Обновление программы. Раз в сутки Стриж спрашивает у GitHub, вышла ли новая версия, скачивает
//! установщик только по нажатию кнопки и запускает его, лишь когда отпечаток файла совпал с заявленным.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// Хранилище выпусков вида «имя/strizh». Задаётся при сборке; без него обновление выключено.
pub const REPO: Option<&str> = option_env!("STRIZH_RELEASES");
/// Установщик весит около 9 МБ: больше этого — точно не он.
const MAX: u64 = 200 << 20;
pub const DAY: i64 = 86_400;

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub version: String,
    pub notes: String,
    pub size: u64,
    url: String,
    sha256: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub enum State {
    #[default]
    Idle,
    Checking,
    /// Стоит последняя версия.
    Latest,
    Found(Release),
    Loading(Release, u64),
    Ready(Release, PathBuf),
    Failed(String),
}

fn numbers(v: &str) -> Option<[u32; 3]> {
    let mut it = v.trim().trim_start_matches(['v', 'V']).split('.');
    let mut n = || it.next()?.parse().ok();
    let r = [n()?, n()?, n()?];
    it.next().is_none().then_some(r)
}

pub fn newer(theirs: &str, ours: &str) -> bool {
    let (base, pre) = match ours.split_once('-') {
        Some((base, suffix))
            if suffix.strip_prefix("preview.").or_else(|| suffix.strip_prefix("rc.")).is_some_and(|s| s.parse::<u32>().is_ok()) =>
        {
            (base, true)
        }
        Some(_) => return false,
        None => (ours, false),
    };
    matches!((numbers(theirs),numbers(base)),(Some(a),Some(b)) if a>b || (pre && a==b))
}

/// Разбирает ответ GitHub. Файл берём только из того же хранилища и только с отпечатком.
fn parse(json: &[u8], repo: &str, ours: &str) -> Result<Option<Release>, String> {
    let bad = || "Сервер обновлений ответил непонятно".to_string();
    let v: serde_json::Value = serde_json::from_slice(json).map_err(|_| bad())?;
    let n = numbers(v["tag_name"].as_str().ok_or_else(bad)?).ok_or_else(bad)?;
    let version = format!("{}.{}.{}", n[0], n[1], n[2]);
    if !newer(&version, ours) || v["draft"] == true || v["prerelease"] == true {
        return Ok(None);
    }
    let name = format!("Strizh-Setup-{version}.exe");
    let a = v["assets"].as_array().and_then(|a| a.iter().find(|a| a["name"] == name.as_str()));
    // Выпуск ещё загружают: установщика в нём пока нет.
    let Some(a) = a else { return Ok(None) };
    let url = a["browser_download_url"].as_str().ok_or_else(bad)?;
    let sha = a["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).filter(|d| d.len() == 64).ok_or_else(bad)?;
    let size = a["size"].as_u64().filter(|s| (1..=MAX).contains(s)).ok_or_else(bad)?;
    // GitHub не различает в именах большие и малые буквы.
    if !url.to_lowercase().starts_with(&format!("{}/{repo}/releases/download/", site()).to_lowercase()) {
        return Err(bad());
    }
    let notes = v["body"].as_str().unwrap_or_default().replace('\r', "").chars().take(4000).collect();
    Ok(Some(Release { version, notes, size, url: url.into(), sha256: sha.to_lowercase() }))
}

/// Для проверок обновления на своём компьютере вместо GitHub берём местный сервер. В обычную сборку не входит.
fn local() -> Option<String> {
    if cfg!(any(debug_assertions, feature = "wine")) { std::env::var("STRIZH_FAKE_SITE").ok() } else { None }
}

fn site() -> String {
    local().unwrap_or_else(|| "https://github.com".into())
}

/// Есть ли версия новее. Обращается к сети — вызывать из фонового потока.
pub fn check() -> Result<Option<Release>, String> {
    let repo = REPO.ok_or("Обновление в этой сборке выключено")?;
    let api = local().unwrap_or_else(|| "https://api.github.com".into());
    let mut b = Vec::new();
    crate::platform::http_get(&format!("{api}/repos/{repo}/releases/latest"), &mut |x| {
        b.extend_from_slice(x);
        if b.len() > 4 << 20 { Err("Ответ сервера слишком большой".into()) } else { Ok(()) }
    })?;
    parse(&b, repo, env!("CARGO_PKG_VERSION"))
}

fn dir() -> PathBuf {
    dirs::data_local_dir().unwrap_or_else(std::env::temp_dir).join("Strizh").join("update")
}

/// Скачивает установщик. `step` получает, сколько байт уже есть.
pub fn download(r: &Release, step: &mut dyn FnMut(u64)) -> Result<PathBuf, String> {
    use std::io::Write;
    let err = |e: std::io::Error| crate::ops::humanize_io(&e);
    let d = dir();
    // Прежние установщики больше не нужны.
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).map_err(err)?;
    let to = d.join(format!("Strizh-Setup-{}.exe", r.version));
    let part = to.with_extension("part");
    let mut f = std::fs::File::create(&part).map_err(err)?;
    let mut got = 0;
    crate::platform::http_get(&r.url, &mut |b| {
        got += b.len() as u64;
        if got > r.size {
            return Err("Файл обновления не того размера".into());
        }
        f.write_all(b).map_err(err)?;
        step(got);
        Ok(())
    })?;
    f.sync_all().map_err(err)?;
    drop(f);
    if !genuine(&part, r) {
        let _ = std::fs::remove_file(&part);
        return Err("Файл обновления повреждён при загрузке. Попробуйте ещё раз".into());
    }
    std::fs::rename(&part, &to).map_err(err)?;
    Ok(to)
}

/// Тот ли это файл, о котором говорил GitHub.
pub fn genuine(p: &Path, r: &Release) -> bool {
    let Ok(mut f) = std::fs::File::open(p) else { return false };
    let mut h = Sha256::new();
    let mut b = vec![0u8; 64 << 10];
    loop {
        match std::io::Read::read(&mut f, &mut b) {
            Ok(0) => break,
            Ok(n) => h.update(&b[..n]),
            Err(_) => return false,
        }
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>() == r.sha256
}

/// Запускает установщик без вопросов: он попросит окна закрыться, обновит файлы и откроет Стриж снова.
pub fn run(p: &Path, r: &Release) -> Result<(), String> {
    if !genuine(p, r) {
        return Err("Файл обновления изменился после загрузки. Скачайте его ещё раз".into());
    }
    std::process::Command::new(p)
        .args(["/S", "/UPDATE"])
        .current_dir(dir())
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Не удалось запустить установщик: {}", crate::ops::humanize_io(&e)))
}

/// Что нового: разделы файла CHANGELOG.md, новые сверху.
pub fn changes() -> Vec<(&'static str, Vec<&'static str>)> {
    let mut v: Vec<(&str, Vec<&str>)> = Vec::new();
    for l in include_str!("../CHANGELOG.md").lines() {
        if let Some(t) = l.strip_prefix("## ") {
            v.push((t.trim(), Vec::new()));
        } else if let (Some(t), Some(last)) = (l.strip_prefix("- "), v.last_mut()) {
            last.1.push(t.trim());
        }
    }
    v
}

#[cfg(test)]
mod tests {
    #[test]
    fn rc_audit_preview_upgrade() {
        let url = "https://github.com/a/b/releases/download/v5.0.0/Strizh-Setup-5.0.0.exe";
        let sha = format!("sha256:{}", "a".repeat(64));
        let mut release: serde_json::Value = serde_json::from_slice(&answer("v5.0.0", url, &sha)).unwrap();
        let missing = release.to_string();
        assert!(parse(missing.as_bytes(), "a/b", "5.0.0-preview.11").unwrap().is_none());
        release["assets"][1]["name"] = "Strizh-Setup-5.0.0.exe".into();
        let valid = release.to_string();
        for ours in ["4.7.0", "5.0.0-preview.11", "5.0.0-rc.1"] {
            assert!(parse(valid.as_bytes(), "a/b", ours).unwrap().is_some());
        }
        assert!(parse(valid.as_bytes(), "a/b", "5.0.0").unwrap().is_none());
        release["prerelease"] = true.into();
        assert!(parse(release.to_string().as_bytes(), "a/b", "5.0.0-preview.11").unwrap().is_none());
    }

    use super::*;

    fn answer(tag: &str, url: &str, digest: &str) -> Vec<u8> {
        serde_json::json!({"tag_name": tag, "body": "- новое", "draft": false, "prerelease": false, "assets": [
            {"name": "другое.zip", "browser_download_url": "https://example.com/", "size": 1},
            {"name": "Strizh-Setup-9.0.1.exe", "browser_download_url": url, "size": 3, "digest": digest}]})
        .to_string()
        .into_bytes()
    }

    #[test]
    fn versions() {
        assert!(newer("4.10.0", "4.9.9") && newer("v5.0.0", "4.9.9"));
        assert!(!newer("4.3.0", "4.3.0") && !newer("4.2.9", "4.3.0") && !newer("ерунда", "1.0.0") && !newer("4.3", "1.0.0"));
    }

    #[test]
    fn only_our_signed_file_is_accepted() {
        let sha = format!("sha256:{}", "a".repeat(64));
        let good = "https://github.com/a/b/releases/download/v9.0.1/Strizh-Setup-9.0.1.exe";
        let r = parse(&answer("v9.0.1", good, &sha), "a/b", "4.3.0").unwrap().unwrap();
        assert_eq!((r.version.as_str(), r.size), ("9.0.1", 3));
        assert_eq!(parse(&answer("v9.0.1", good, &sha), "a/b", "9.0.1"), Ok(None));
        // Выпуск другой версии: установщика с нужным именем в нём нет.
        assert_eq!(parse(&answer("v9.0.2", good, &sha), "a/b", "4.3.0"), Ok(None));
        assert!(
            parse(&answer("v9.0.1", "https://github.com/x/b/releases/download/v9.0.1/Strizh-Setup-9.0.1.exe", &sha), "a/b", "4.3.0")
                .is_err()
        );
        assert!(parse(&answer("v9.0.1", good, ""), "a/b", "4.3.0").is_err(), "без отпечатка не берём");
        assert!(parse(b"<html>", "a/b", "4.3.0").is_err());
    }

    #[test]
    fn changed_file_is_refused() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("a.exe");
        std::fs::write(&p, "abc").unwrap();
        let sha256 = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".to_string();
        let r = Release { version: "9.0.1".into(), notes: String::new(), size: 3, url: String::new(), sha256 };
        assert!(genuine(&p, &r));
        std::fs::write(&p, "abd").unwrap();
        assert!(!genuine(&p, &r) && run(&p, &r).is_err());
    }

    #[test]
    fn changelog_names_this_version() {
        let c = changes();
        assert!(c[0].0.starts_with(env!("CARGO_PKG_VERSION")), "{}", c[0].0);
        assert!(c.iter().all(|x| !x.1.is_empty()));
    }
}
