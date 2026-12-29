//! Обновления: спрашивает GitHub о новой версии, готовит её и ставит, когда за компьютером никого нет.

use std::sync::Mutex;
use std::time::Duration;

use serde::Deserialize;

use crate::{os, settings};

const LATEST: &str = "https://api.github.com/repos/alekseevdenis1995-ai/tinylis/releases/latest";
const FILES: &str = "https://github.com/alekseevdenis1995-ai/tinylis/releases/download/";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);

/// Версия, которую осталось поставить.
static READY: Mutex<Option<String>> = Mutex::new(None);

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
    READY.lock().unwrap().clone()
}

/// Ставит подготовленную версию. При неудаче попробует снова после следующей проверки.
pub fn install() {
    if READY.lock().unwrap().take().is_some() {
        os::install();
    }
}

/// Зовётся, пока не диктуют.
pub fn install_if_quiet() {
    if settings::get().updates && ready().is_some() && os::quiet() {
        install();
    }
}

fn check() {
    let Some(answer) = curl(&[LATEST]) else { return };
    match newer(&answer, VERSION, os::PACKAGE) {
        Some((version, file)) => {
            if ready().as_ref() != Some(&version) && os::fetch(&file) {
                *READY.lock().unwrap() = Some(version);
            }
        }
        None => os::forget_package(),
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
        assert!(os::fetch(&file));
        file.digest = Some(format!("sha256:{}", "0".repeat(64)));
        assert!(!os::fetch(&file), "чужая сумма");
        file.digest = None;
        assert!(!os::fetch(&file), "без суммы");
        os::forget_package();
    }
}
