//! Текст, набранный не в той раскладке: ghbdtn - привет, руддщ - hello.

const LATIN: &str = "`qwertyuiop[]asdfghjkl;'zxcvbnm,./~QWERTYUIOP{}ASDFGHJKL:\"ZXCVBNM<>?@#$^&|";
const RUSSIAN: &str = "ёйцукенгшщзхъфывапролджэячсмитьбю.ЁЙЦУКЕНГШЩЗХЪФЫВАПРОЛДЖЭЯЧСМИТЬБЮ,\"№;:?/";
/// Клавиши, на которых в украинской раскладке другие буквы.
const UKRAINIAN: [(char, char); 8] = [('s', 'і'), ('S', 'І'), (']', 'ї'), ('}', 'Ї'), ('\'', 'є'), ('"', 'Є'), ('`', '\''), ('~', '₴')];

/// Другая раскладка тех же клавиш. Второе значение - получилась ли кириллица.
pub fn swap(text: &str, ukrainian: bool) -> (String, bool) {
    let cyrillic = text.chars().filter(|c| ('\u{400}'..'\u{530}').contains(c)).count();
    let latin = text.chars().filter(char::is_ascii_alphabetic).count();
    let to_cyrillic = latin >= cyrillic;
    let pairs = || LATIN.chars().zip(RUSSIAN.chars());
    let one = |c: char| {
        if to_cyrillic {
            let own = UKRAINIAN.iter().find(|p| ukrainian && p.0 == c).copied();
            own.or_else(|| pairs().find(|p| p.0 == c)).map_or(c, |p| p.1)
        } else {
            let own = UKRAINIAN[..6].iter().find(|p| p.1 == c).copied();
            own.or_else(|| pairs().find(|p| p.1 == c)).map_or(c, |p| p.0)
        }
    };
    (text.chars().map(one).collect(), to_cyrillic)
}

/// Стоит ли проверять слово по словарям: как набрано и как вышло бы в другой раскладке, без знаков по краям.
/// Короткое, с цифрами и с заглавными внутри не трогаем: это сокращения, пароли и код.
pub fn suspicious(word: &str, ukrainian: bool) -> Option<(String, String, bool)> {
    let (other, to_cyrillic) = swap(word, ukrainian);
    let core = |s: &str| s.trim_matches(|c: char| !c.is_alphabetic()).to_string();
    let (typed, other) = (core(word), core(&other));
    let plain = word.contains(char::is_alphabetic)
        && other.chars().count() >= 3
        && other.chars().all(char::is_alphabetic)
        && (other.chars().skip(1).all(char::is_lowercase) || other.chars().all(char::is_uppercase))
        && !word.contains(|c: char| c.is_ascii_digit() || "@/\\_=".contains(c));
    plain.then_some((typed, other, to_cyrillic))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swaps_both_ways() {
        assert_eq!(LATIN.chars().count(), RUSSIAN.chars().count());
        for (latin, russian) in [("ghbdtn", "привет"), ("Ghbdtn? vbh!", "Привет, мир!"), ("hello", "руддщ"), ("k.,k.", "люблю"), ("`;", "ёж"), ("'nj 5", "это 5")] {
            assert_eq!(swap(latin, false), (russian.into(), true));
            assert_eq!(swap(russian, false), (latin.into(), false));
        }
        assert_eq!(swap("ghbdsn ]cn", true).0, "привіт їст");
        assert_eq!(swap("їжак є", true).0, "];fr '");
    }

    #[test]
    fn only_words_are_suspicious() {
        assert_eq!(suspicious("ghbdtn?", false), Some(("ghbdtn".into(), "привет".into(), true)));
        assert_eq!(suspicious("k.,k.", false).unwrap().1, "люблю");
        assert_eq!(suspicious("НУДДЩ", false).unwrap().1, "YELLO");
        for word in ["yt", "gfhjkm123", "getName", "user@mail", "http://site", "a_b_c", "", "..."] {
            assert_eq!(suspicious(word, false), None, "{word}");
        }
    }
}
