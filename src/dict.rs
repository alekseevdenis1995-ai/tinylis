/// Текст словаря; пока его не меняли - пояснения, с которых он начнётся.
pub fn read() -> String {
    std::fs::read_to_string(file()).unwrap_or(include_str!("dict.txt").into())
}

pub fn write(text: &str) -> std::io::Result<()> {
    std::fs::write(file(), text)
}

fn file() -> std::path::PathBuf {
    crate::data().join("dict.txt")
}

/// Личный словарь: подсказки для модели и автозамены.
#[derive(Default)]
pub struct Dict {
    pub hints: Vec<String>,
    rules: Vec<(Vec<char>, String)>,
}

impl Dict {
    pub fn parse(src: &str) -> Dict {
        let mut d = Dict::default();
        for line in src.trim_start_matches('\u{feff}').lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            match line.split_once('=') {
                Some((from, to)) if !from.trim().is_empty() => {
                    d.hints.push(from.trim().to_string());
                    for form in forms(from.trim()) {
                        d.rules.push((form.chars().map(lower).collect(), to.trim().to_string()));
                    }
                }
                Some(_) => {}
                None => d.hints.push(line.to_string()),
            }
        }
        d.sort();
        d
    }

    /// Длинные замены раньше коротких, чтобы «новый год» не съелся правилом «новый».
    fn sort(&mut self) {
        self.rules.sort_by_key(|(from, _)| std::cmp::Reverse(from.len()));
    }

    /// Добавляет готовый список названий. Личный словарь главнее: своя замена или просто слово в нём отменяет готовую.
    pub fn with_brands(mut self) -> Dict {
        let low = |s: &str| s.chars().map(lower).collect::<Vec<_>>();
        let own: Vec<_> = self.hints.iter().map(|h| low(h)).collect();
        let ready = rows(include_str!("brands.txt"));
        let given_up: Vec<_> = ready.iter().filter(|(from, _)| own.contains(&low(from))).map(|(_, to)| to.clone()).collect();
        let ready = ready.into_iter().filter(|(_, to)| !given_up.contains(to));
        self.rules.extend(ready.flat_map(|(from, to)| forms(&from).into_iter().map(move |f| (low(&f), to.clone()))));
        self.sort();
        self
    }

    /// Заменяет целые слова без учёта регистра.
    pub fn apply(&self, text: &str) -> String {
        let chars: Vec<char> = text.chars().collect();
        let low: Vec<char> = chars.iter().copied().map(lower).collect();
        let mut out = String::new();
        let mut i = 0;
        while i < chars.len() {
            let starts_word = i == 0 || !chars[i - 1].is_alphanumeric();
            let hit = self.rules.iter().find(|(from, _)| {
                starts_word && low[i..].starts_with(from) && !low.get(i + from.len()).is_some_and(|c| c.is_alphanumeric())
            });
            if let Some((from, to)) = hit {
                out.push_str(to);
                i += from.len();
            } else {
                out.push(chars[i]);
                i += 1;
            }
        }
        out
    }
}

/// Слово и его падежные формы. Модель подсказывает себе только точное написание: по одному «Мирзаев»
/// она портит «Мирзаеву». Лишние несуществующие формы безвредны.
pub fn forms(word: &str) -> Vec<String> {
    let low: String = word.chars().map(lower).collect();
    let len = low.chars().count();
    let mut all = vec![word.to_string()];
    if len < 4 || !low.chars().all(|c| matches!(c, 'а'..='я' | 'ё')) {
        return all;
    }
    let ends = |list: &[&str]| list.iter().any(|e| low.ends_with(e));
    let (cut, endings): (usize, &[&str]) = if ends(&["ова", "ева", "ёва", "ина"]) {
        (1, &["ой", "у", "ы", "е"])
    } else if ends(&["а"]) {
        (1, &["ы", "и", "е", "у", "ой"])
    } else if ends(&["я"]) {
        (1, &["и", "е", "ю", "ей"])
    } else if ends(&["й", "ь"]) {
        (1, &["я", "ю", "ем", "е"])
    } else if ends(&["ов", "ев", "ёв", "ин"]) {
        (0, &["а", "у", "ым", "е", "ом"])
    } else if ends(&["о", "е", "и", "у", "ы", "э", "ю", "ё"]) {
        (0, &[])
    } else {
        (0, &["а", "у", "ом", "е"])
    };
    let stem: String = word.chars().take(len - cut).collect();
    all.extend(endings.iter().map(|e| format!("{stem}{e}")));
    all
}

/// Строки словаря для окна настроек: «как слышится», «как писать» (пусто, если это просто подсказка).
pub fn rows(src: &str) -> Vec<(String, String)> {
    let lines = src.trim_start_matches('\u{feff}').lines().map(str::trim);
    let words = lines.filter(|l| !l.is_empty() && !l.starts_with('#'));
    words.map(|l| l.split_once('=').map_or((l.into(), String::new()), |(a, b)| (a.trim().into(), b.trim().into()))).collect()
}

/// Новый текст словаря: пояснения из старого остаются сверху, строки без слова пропускаются.
pub fn with_rows(old: &str, rows: &[(String, String)]) -> String {
    let notes = old.trim_start_matches('\u{feff}').lines().filter(|l| l.trim_start().starts_with('#'));
    let mut out: String = notes.map(|l| format!("{l}\n")).collect();
    let clean = |s: &str| s.replace(['=', '\r', '\n'], " ").trim().trim_start_matches('#').trim().to_string();
    for (from, to) in rows.iter().map(|(a, b)| (clean(a), clean(b))).filter(|(a, _)| !a.is_empty()) {
        out += &if to.is_empty() { format!("{from}\n") } else { format!("{from} = {to}\n") };
    }
    out
}

fn lower(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

#[cfg(test)]
mod tests {
    use super::{Dict, forms, rows, with_rows};

    #[test]
    fn replaces_whole_words_any_case() {
        let d = Dict::parse("# комментарий\nнорвик = Norvik\nДуров\n");
        assert_eq!(d.apply("Норвик, норвиком и НОРВИКОВЫЙ."), "Norvik, Norvik и НОРВИКОВЫЙ.");
        assert_eq!(d.hints, ["норвик", "Дуров"]);
    }

    #[test]
    fn declines_names() {
        assert_eq!(forms("Мирзаев"), ["Мирзаев", "Мирзаева", "Мирзаеву", "Мирзаевым", "Мирзаеве", "Мирзаевом"]);
        assert_eq!(forms("Лейла"), ["Лейла", "Лейлы", "Лейли", "Лейле", "Лейлу", "Лейлой"]);
        assert_eq!(forms("Кикнадзе"), ["Кикнадзе"]);
        assert_eq!(forms("Chrome"), ["Chrome"]);
    }

    #[test]
    fn rows_survive_round_trip() {
        let old = "# пояснение\nДуров\n# ещё\nнорвик = Norvik\n";
        let mut all = rows(old);
        assert_eq!(all, [("Дуров".into(), String::new()), ("норвик".into(), "Norvik".into())]);
        all.push((" а=б ".into(), "в\nг".into()));
        all.push(("  ".into(), "сирота".into()));
        let new = with_rows(old, &all);
        assert_eq!(new, "# пояснение\n# ещё\nДуров\nнорвик = Norvik\nа б = в г\n");
        assert_eq!(with_rows(&new, &rows(&new)), new);
    }

    #[test]
    fn brands_yield_to_own_words() {
        let d = Dict::default().with_brands();
        assert_eq!(d.apply("В скайпе, в фигме и в джире. Спроси чат GPT в гугл доксе"), "В Skype, в Figma и в Jira. Спроси ChatGPT в Google Docs");
        assert_eq!(d.apply("айфоны, зумер и вордовский"), "айфоны, зумер и вордовский");
        let d = Dict::parse("Телеграм\nзум = Зум").with_brands();
        assert_eq!(d.apply("в телеграме и в зуме"), "в телеграме и в зуме");
    }

    #[test]
    fn longer_rule_wins() {
        let d = Dict::parse("новый = new\nновый год = НГ");
        assert_eq!(d.apply("новый год, новый план"), "НГ, new план");
    }

    #[test]
    fn broken_lines_are_harmless() {
        let d = Dict::parse("\u{feff}\n = пусто\n\n");
        assert_eq!(d.apply("текст"), "текст");
        assert!(d.hints.is_empty());
    }
}
