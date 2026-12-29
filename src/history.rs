//! Последние диктовки. Только в памяти: на диск не пишем, чтобы чужие глаза не прочли.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const KEEP: usize = 50;

/// Время (мс от 1970 года) и текст, новые впереди.
static LOG: Mutex<VecDeque<(u64, String)>> = Mutex::new(VecDeque::new());

pub fn add(text: &str) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    let mut log = LOG.lock().unwrap();
    log.push_front((now, text.into()));
    log.truncate(KEEP);
}

pub fn all() -> Vec<(u64, String)> {
    LOG.lock().unwrap().iter().cloned().collect()
}

pub fn clear() {
    LOG.lock().unwrap().clear();
}
