//! Обработка распознанной фразы: запинки, слова-паразиты и голосовые команды.

const HUMS: [&str; 5] = ["um", "uh", "uhm", "erm", "хм"];
/// Убираем, только если распознаватель отделил их запятыми: «как бы я хотел» - это не паразит.
/// true - вставка посреди мысли, вместе с ней уходят обе запятые.
const FILLERS: [(&[&str], bool); 8] = [
    (&["как", "бы"], true),
    (&["это", "самое"], true),
    (&["типа"], true),
    (&["ну"], false),
    (&["короче"], false),
    (&["вот"], false),
    (&["you", "know"], true),
    (&["i", "mean"], true),
];
/// Повтор этих слов - запинка. «Да, да» и «очень-очень» говорят нарочно.
const STUTTER: [&str; 40] = [
    "я", "ты", "он", "она", "мы", "вы", "они", "это", "в", "на", "с", "к", "по", "и", "а", "но", "что", "как", "у", "за", "из", "от", "до", "для",
    "мне", "если", "i", "the", "a", "to", "and", "of", "in", "it", "we", "you", "is", "ми", "що", "це",
];
const LINES: [(&[&str], &str); 10] = [
    (&["с", "новой", "строки"], "\n"),
    (&["новая", "строка"], "\n"),
    (&["с", "нового", "абзаца"], "\n\n"),
    (&["новый", "абзац"], "\n\n"),
    (&["new", "line"], "\n"),
    (&["new", "paragraph"], "\n\n"),
    (&["з", "нового", "рядка"], "\n"),
    (&["новий", "рядок"], "\n"),
    (&["з", "нового", "абзацу"], "\n\n"),
    (&["новий", "абзац"], "\n\n"),
];
/// Окончание второго слова модель путает: «удали последние».
const UNDO: [&str; 9] = ["удали последн", "удалить последн", "отмени последн", "отменить последн", "убери последн", "убрать последн", "delete that", "undo that", "видали останн"];

/// Слово без знаков по краям, строчными.
fn core(word: &str) -> String {
    word.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase()
}

/// Знаки после слова.
fn tail(word: &str) -> &str {
    &word[word.trim_end_matches(|c: char| !c.is_alphanumeric()).len()..]
}

fn capital(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map_or(String::new(), |c| c.to_uppercase().chain(chars).collect())
}

/// Первая буква строчная, если это не сокращение вроде «США», не название латиницей и не английское «I».
pub fn decapitalize(text: &str) -> String {
    let first = text.split_whitespace().next().unwrap_or("");
    let upper = first.chars().filter(|c| c.is_uppercase()).count();
    if upper != 1 || !first.starts_with(char::is_uppercase) || first == "I" || first.starts_with("I'") || first.is_ascii() && !text.is_ascii() {
        return text.into();
    }
    let mut chars = text.chars();
    chars.next().map_or(String::new(), |c| c.to_lowercase().chain(chars).collect())
}

fn starts(words: &[&str], phrase: &[&str]) -> bool {
    words.len() >= phrase.len() && words.iter().zip(phrase).all(|(w, p)| core(w) == *p) && words[..phrase.len() - 1].iter().all(|w| tail(w).is_empty())
}

fn is_hum(word: &str) -> bool {
    let word = core(word);
    let letters: String = word.chars().filter(|c| *c != '-').collect();
    let only = |set: &str| !letters.is_empty() && letters.chars().all(|c| set.contains(c));
    // «м» и «мм» - это метры и миллиметры
    HUMS.contains(&word.as_str()) || letters.contains('э') && only("эм") || only("м") && letters.chars().count() > 2 || word.contains('-') && only("а")
}

/// Убирает «эээ», отделённые запятыми паразиты и запинки-повторы.
pub fn clean(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    let mut raise = false; // убрали начало предложения: следующее слово с заглавной
    while i < words.len() {
        let before = out.last().map_or("", |w| tail(w)).to_string();
        let opens = out.is_empty() || before.contains(['.', '!', '?', '…']);
        let filler = FILLERS.iter().find(|(p, _)| {
            let after = words.get(i + p.len() - 1).map_or("", |w| tail(w));
            // «Ну...» или «Вот.» отдельным предложением - это ответ
            starts(&words[i..], p) && if opens { after == "," } else { before == "," && !after.is_empty() }
        });
        let (len, both) = if is_hum(words[i]) { (1, false) } else { filler.map_or((0, false), |(p, both)| (p.len(), *both)) };
        if len > 0 {
            let after = tail(words[i + len - 1]);
            if let Some(last) = out.last_mut().filter(|_| !opens) {
                let ends = after.contains(['.', '!', '?', '…']);
                if ends || both {
                    last.truncate(last.len() - before.len());
                }
                if ends || before.is_empty() && !after.is_empty() && !both {
                    last.push_str(after);
                }
            }
            raise |= opens;
            i += len;
            continue;
        }
        let again = words.get(i + 1).is_some_and(|next| core(next) == core(words[i]));
        if again && ["", ","].contains(&tail(words[i])) && STUTTER.contains(&core(words[i]).as_str()) {
            raise |= opens;
        } else {
            out.push(if std::mem::take(&mut raise) { capital(words[i]) } else { words[i].into() });
        }
        i += 1;
    }
    out.join(" ")
}

/// «Привет новая строка как дела» - перенос вместо слов команды.
pub fn lines(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < words.len() {
        if let Some((phrase, breaks)) = LINES.iter().find(|(p, _)| starts(&words[i..], p)) {
            out.truncate(out.trim_end_matches([',', ' ']).len());
            out.push_str(breaks);
            i += phrase.len();
            continue;
        }
        if out.ends_with('\n') {
            out.push_str(&capital(words[i]));
        } else {
            out.push_str(if out.is_empty() { "" } else { " " });
            out.push_str(words[i]);
        }
        i += 1;
    }
    out
}

/// Вся фраза - просьба убрать прошлую вставку.
pub fn is_undo(text: &str) -> bool {
    let text = core(text);
    text.split(' ').count() == 2 && UNDO.iter().any(|u| text.starts_with(u))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_hesitation() {
        for (dirty, neat) in [
            ("Эээ, я хочу кофе.", "Я хочу кофе."),
            ("Я, э-э, думаю, что да.", "Я, думаю, что да."),
            ("Давай эм завтра.", "Давай завтра."),
            ("Ну, привет.", "Привет."),
            ("Я, как бы, думаю.", "Я думаю."),
            ("Пришёл, ну, увидел.", "Пришёл, увидел."),
            ("Готово, вот.", "Готово."),
            ("Да. Короче, поехали.", "Да. Поехали."),
            ("Я я хочу в в магазин.", "Я хочу в магазин."),
        ] {
            assert_eq!(clean(dirty), neat);
        }
    }

    #[test]
    fn keeps_meaning() {
        for text in [
            "Как бы я хотел это увидеть.",
            "Ну и что такого типа ты видел?",
            "Вот дом, вот сад.",
            "Да, да, очень очень хорошо.",
            "Этот путь короче.",
            "Мама, а папа где? А?",
            "Ширина 5 м, зазор 2 мм.",
            "Ну... Вот.",
            "",
        ] {
            assert_eq!(clean(text), text);
        }
    }

    #[test]
    fn small_first_letter() {
        for (text, small) in [("Привет, Иван", "привет, Иван"), ("США далеко", "США далеко"), ("Google упал", "Google упал"), ("I think so", "I think so"), ("Hello", "hello"), ("", "")] {
            assert_eq!(decapitalize(text), small);
        }
    }

    #[test]
    fn breaks_lines() {
        assert_eq!(lines("Привет, новая строка. как дела?"), "Привет\nКак дела?");
        assert_eq!(lines("Список. Новый абзац молоко с новой строки хлеб"), "Список.\n\nМолоко\nХлеб");
        assert_eq!(lines("Это новая, строка"), "Это новая, строка");
        assert!(is_undo("Удали последнее.") && is_undo("Удали последние") && !is_undo("Удали последнее письмо."));
    }
}
