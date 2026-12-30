//! Проверка версии в фоне, загрузка только по кнопке.

use std::sync::Mutex;
use std::time::Duration;

use serde::Deserialize;

use crate::{os, settings};

const LATEST: &str = "https://api.github.com/repos/alekseevdenis1995-ai/tinylis/releases/latest";
const FILES: &str = "https://github.com/alekseevdenis1995-ai/tinylis/releases/download/";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);

struct Offer {
    version: String,
    file: Asset,
    state: &'static str,
}

static READY: Mutex<Option<Offer>> = Mutex::new(None);

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    assets: Vec<Asset>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Asset {
    name: String,
    #[serde(rename = "browser_download_url")]
    pub url: String,
    /// «sha256:…», считает сам GitHub.
    pub digest: Option<String>,
}

pub fn watch() {
    if !os::updatable() {
        return;
    }
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(60)); // после входа в систему сеть появляется не сразу
        loop {
            if settings::get().updates {
                check();
            }
            std::thread::sleep(EVERY);
        }
    });
}

pub fn ready() -> Option<String> {
    READY.lock().unwrap().as_ref().map(|o| o.version.clone())
}

pub fn state() -> Option<(String, &'static str)> {
    READY.lock().unwrap().as_ref().map(|o| (o.version.clone(), o.state))
}

pub fn download(version: String) {
    let (file, reveal_only) = {
        let mut ready = READY.lock().unwrap();
        let Some(offer) = ready.as_mut().filter(|o| o.version == version && o.state != "loading") else { return };
        let reveal_only = offer.state == "saved";
        offer.state = "loading";
        (offer.file.clone(), reveal_only)
    };
    std::thread::spawn(move || {
        let to = os::cache().join("update").join(&version).join(os::PACKAGE);
        let ok = if reveal_only { verified(&file, &to) } else { fetch(&file, &to) };
        if let Some(offer) = READY.lock().unwrap().as_mut().filter(|o| o.version == version) {
            offer.state = if ok { "saved" } else if reveal_only { "available" } else { "failed" };
        }
        if ok {
            os::reveal_package(&to);
        }
    });
}

fn verified(file: &Asset, path: &std::path::Path) -> bool {
    let Some(hash) = file.digest.as_deref().and_then(|d| d.strip_prefix("sha256:")) else { return false };
    std::fs::read(path).is_ok_and(|b| os::sha256(&b) == hash)
}

fn fetch(file: &Asset, to: &std::path::Path) -> bool {
    if !file.digest.as_deref().is_some_and(|d| d.starts_with("sha256:")) { return false; }
    if verified(file, to) {
        return true;
    }
    let part = to.with_extension("part");
    let Some(dir) = to.parent() else { return false };
    let kept = std::fs::create_dir_all(dir).is_ok()
        && curl(&["-o", &part.to_string_lossy(), &file.url]).is_some()
        && verified(file, &part)
        && std::fs::rename(&part, to).is_ok();
    if !kept {
        let _ = std::fs::remove_file(part);
    }
    kept
}

fn check() {
    let Some(answer) = curl(&[LATEST]) else { return };
    let Some((version, file)) = newer(&answer, VERSION, os::PACKAGE) else { return };
    if settings::get().updates && ready().as_ref() != Some(&version) {
        *READY.lock().unwrap() = Some(Offer { version: version.clone(), file, state: "available" });
        os::notify_update(&version);
    }
}

/// Ответ сервера. Только https, в том числе после перенаправления; личный .curlrc не читается.
pub fn curl(args: &[&str]) -> Option<Vec<u8>> {
    let https = ["-q", "-fsSL", "--proto", "=https", "--connect-timeout", "20", "--max-time", "1800"];
    let done = os::curl().args(https).args(args).output().ok()?;
    done.status.success().then_some(done.stdout)
}

fn newer(answer: &[u8], current: &str, package: &str) -> Option<(String, Asset)> {
    let release: Release = serde_json::from_slice(answer).ok()?;
    let version = release.tag_name.trim_start_matches('v');
    if parts(version)? <= parts(current)? {
        return None;
    }
    let file = release.assets.into_iter().find(|a| a.name == package && a.url.starts_with(FILES))?;
    Some((version.into(), file))
}

fn parts(version: &str) -> Option<Vec<u32>> {
    version.split('.').map(|n| n.parse().ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(tag: &str, url: &str) -> Option<String> {
        let answer = serde_json::json!({ "tag_name": tag, "assets": [
            { "name": "notes.txt", "browser_download_url": format!("{FILES}x/notes.txt"), "digest": null },
            { "name": "setup.exe", "browser_download_url": url, "digest": "sha256:00" },
        ] });
        newer(answer.to_string().as_bytes(), "1.9.2", "setup.exe").map(|f| f.0)
    }

    #[test]
    fn cached_package_must_still_match() {
        let path = std::env::temp_dir().join(format!("tinylis-package-{}", std::process::id()));
        let mut file = Asset { name: String::new(), url: String::new(), digest: None };
        std::fs::write(&path, b"package").unwrap();
        assert!(!verified(&file, &path));
        file.digest = Some(format!("sha256:{}", os::sha256(b"package")));
        assert!(verified(&file, &path));
        std::fs::write(&path, b"changed").unwrap();
        assert!(!verified(&file, &path));
        std::fs::remove_file(&path).unwrap();
        assert!(!verified(&file, &path));
    }

    #[test]
    fn only_newer_from_own_page() {
        let own = format!("{FILES}v2/setup.exe");
        assert_eq!(found("v1.10.0", &own).as_deref(), Some("1.10.0"));
        assert_eq!(found("v1.9.3", &own).as_deref(), Some("1.9.3"));
        for tag in ["v1.9.2", "v1.9.1", "v0.99.0", "v1.10-beta", "latest", ""] {
            assert_eq!(found(tag, &own), None, "{tag}");
        }
        for url in ["https://example.com/setup.exe", "http://github.com/alekseevdenis1995-ai/tinylis/releases/download/v2/setup.exe"] {
            assert_eq!(found("v2.0.0", url), None, "{url}");
        }
        assert_eq!(newer(b"{\"message\":\"rate limit\"}", "1.0.0", "setup.exe"), None);
    }

    /// Нужна сеть: находит последний выпуск и скачивает его в папку обновлений.
    #[test]
    #[ignore]
    fn downloads_release() {
        let answer = curl(&[LATEST]).expect("GitHub не ответил");
        let (version, mut file) = newer(&answer, "0.0.1", os::PACKAGE).expect("в выпуске нет файла");
        println!("{version} {file:?}");
        let to = std::env::temp_dir().join(format!("tinylis-test-{}", std::process::id())).join(os::PACKAGE);
        assert!(fetch(&file, &to));
        file.digest = Some(format!("sha256:{}", "0".repeat(64)));
        assert!(!fetch(&file, &to), "чужая сумма");
        file.digest = None;
        assert!(!fetch(&file, &to), "без суммы");
        let _ = std::fs::remove_file(to);
    }
}
