//! What a command prints: one JSON object or text, and how it exits.

use serde_json::Value;

/// The result of a command, in both forms.
#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    /// Printed as one line with `--json`.
    pub json: Value,
    /// Printed otherwise. Texts from a memory or a project in it have gone
    /// through [`printable`].
    pub text: String,
    /// Whether the command exits with 0. A check that found something has an
    /// outcome that is not ok, not an error.
    pub ok: bool,
}

impl Outcome {
    pub fn new(json: Value, text: impl Into<String>) -> Self {
        Self {
            json,
            text: text.into(),
            ok: true,
        }
    }
}

/// A text from a memory, a project or the command line for text output:
/// characters that can steer a terminal, reorder the text around them or hide
/// are escaped. JSON output keeps texts as they are.
pub fn printable(text: &str) -> String {
    escaped(text, unsafe_in_text)
}

/// A name that no rule has checked, such as that of a file in a damaged memory:
/// all characters without a look of their own are escaped as well.
pub fn printable_name(name: &str) -> String {
    escaped(name, |c| unsafe_in_text(c) || shows_nothing(c))
}

/// A text, reason or path of a record for text output: its words with one space
/// between them, and [`printable`].
///
/// A terminal wraps long lines without the indent, so with enough blanks a text
/// could put the head of an entry that does not exist at the start of a line. Such
/// a head now lacks the double spaces of a real one.
///
/// If a person may not see each character, their number follows. The rules of a
/// record refuse what is known to hide text, but fonts and terminals differ, and
/// some let a row of signs look like one or drop it. So does the number of blanks
/// other than the ordinary one, because which of them stands where can say
/// something as well.
pub fn recorded(text: &str) -> String {
    let words: Vec<_> = text
        .split(is_blank)
        .filter(|word| !word.is_empty())
        .collect();
    let words = words.join(" ");
    let count = text.chars().count();
    let unusual = text.chars().filter(|c| is_blank(*c) && *c != ' ').count();
    let plain = |c| has_own_place(c) || unsafe_in_text(c);
    let mut notes = Vec::new();
    if words.chars().count() != count || !words.chars().all(plain) {
        notes.push(format!("characters: {count}"));
    }
    if unusual > 0 {
        notes.push(format!("unusual blanks: {unusual}"));
    }
    let words = printable(&words);
    if notes.is_empty() {
        words
    } else {
        format!("{words} [{}]", notes.join(", "))
    }
}

/// Whether a character looks like a gap between words.
pub fn is_blank(c: char) -> bool {
    // Braille without a dot is no white space for Unicode, but looks like it.
    c.is_whitespace() || c == '\u{2800}'
}

/// Whether a character surely takes a place of its own, by blocks: Latin, Greek
/// and Cyrillic letters, common signs, and those of Chinese, Japanese and Korean.
/// For any other, a needless number does less harm than a missing one.
fn has_own_place(c: char) -> bool {
    matches!(
        c,
        '\0'..='\u{2ff}'
            | '\u{370}'..='\u{482}'
            | '\u{48a}'..='\u{52f}'
            | '\u{1e00}'..='\u{1eff}'
            | '\u{2010}'..='\u{2027}'
            | '\u{2030}'..='\u{205e}'
            | '\u{20a0}'..='\u{20bf}'
            | '\u{2100}'..='\u{214f}'
            | '\u{2190}'..='\u{23ff}'
            | '\u{3001}'..='\u{3029}'
            | '\u{3041}'..='\u{3096}'
            | '\u{30a0}'..='\u{30ff}'
            | '\u{4e00}'..='\u{9fff}'
            | '\u{ac00}'..='\u{d7a3}'
            | '\u{ff01}'..='\u{ff5e}'
    )
}

fn escaped(text: &str, hides: impl Fn(char) -> bool) -> String {
    text.chars()
        .map(|c| {
            if hides(c) {
                c.escape_default().to_string()
            } else {
                c.to_string()
            }
        })
        .collect()
}

/// Controls, line and paragraph separators, the bidirectional marks,
/// embeddings and isolates, and characters that nobody sees while an agent
/// reads them. Those that [`shows_nothing`] knows are invisible too, but languages
/// and emoji need them.
///
/// Tags can spell out whole sentences. The flags of England, Scotland and Wales
/// consist of them as well: a black flag stays, followed by escapes.
pub fn unsafe_in_text(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{ad}'
                | '\u{061c}'
                // Four Hangul fillers.
                | '\u{115f}'
                | '\u{1160}'
                | '\u{3164}'
                | '\u{ffa0}'
                | '\u{200b}'
                | '\u{200e}'
                | '\u{200f}'
                | '\u{2028}'..='\u{202e}'
                // Invisible operators, isolates and formats out of use.
                | '\u{2060}'..='\u{206f}'
                | '\u{feff}'
                // Stands for an object, which a text does not have.
                | '\u{fffc}'
                | '\u{e0000}'..='\u{e007f}'
        )
}

/// The other characters that Unicode gives no look of their own, such as joiners
/// and variation selectors. They belong to the characters around them and stay as
/// they are; a record has them only where they do.
pub fn shows_nothing(c: char) -> bool {
    matches!(
        c,
        '\u{34f}'
            // Two Khmer vowels, and what Mongolian has instead of joiners.
            | '\u{17b4}'
            | '\u{17b5}'
            | '\u{180b}'..='\u{180f}'
            | '\u{200c}'
            | '\u{200d}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{fff0}'..='\u{fffb}'
            // Formats of shorthand and of music.
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0080}'..='\u{e0fff}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_sequences_and_line_breaks_are_escaped() {
        assert_eq!(printable("a\u{1b}[31mb"), "a\\u{1b}[31mb");
        assert_eq!(printable("a\nb\r\tc\0"), "a\\nb\\r\\tc\\u{0}");
        assert_eq!(printable("\u{9b}2J\u{7f}"), "\\u{9b}2J\\u{7f}");
        assert_eq!(printable("a\u{2028}b\u{2029}"), "a\\u{2028}b\\u{2029}");
    }

    #[test]
    fn direction_characters_are_escaped() {
        for c in ['\u{061c}', '\u{200e}', '\u{200f}', '\u{202a}', '\u{202e}'] {
            assert_eq!(printable(&c.to_string()), c.escape_default().to_string());
        }
        for c in ['\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}'] {
            assert_eq!(printable(&c.to_string()), c.escape_default().to_string());
        }
    }

    #[test]
    fn ordinary_text_stays_as_it_is() {
        let text = "Grüße, 日本語 and `code` — \\n \"quoted\" 👩‍💻";
        assert_eq!(printable(text), text);
        // A joiner that Persian needs, and a variation selector.
        let text = "می\u{200c}خواهم ❤\u{fe0f} 한국어 🇫🇷";
        assert_eq!(printable(text), text);
        assert_eq!(text.chars().filter(|c| shows_nothing(*c)).count(), 2);
    }

    #[test]
    fn a_text_of_which_one_may_not_see_all_comes_with_its_length() {
        for plain in [
            "Größe ≤ 10 €, “naïve” → Ελλάδα, Пример, Việt, зʼєднання, № 7, ⌘",
            "ファイル、ひらがな、文書。 한국어！",
            "It is\u{200f} gone.",
        ] {
            assert_eq!(recorded(plain), printable(plain));
        }
        for (text, shown) in [
            ("10\u{a0}kB", "10 kB [unusual blanks: 1]"),
            ("a\u{2800}b\u{3000}c d", "a b c d [unusual blanks: 2]"),
            ("a\u{202f}b  c", "a b c [characters: 6, unusual blanks: 1]"),
            ("One.   Two. ", "One. Two. [characters: 12]"),
            ("ok ❤\u{fe0f}", "ok ❤\u{fe0f} [characters: 5]"),
            ("e\u{301}", "e\u{301} [characters: 2]"),
            ("👩 \u{202e}a", "👩 \\u{202e}a [characters: 4]"),
        ] {
            assert_eq!(recorded(text), shown);
        }
        // Rows that no rule counts: letters stacked with a sign, ligature dots,
        // signs of several scripts, and flags. Some fonts or terminals show one.
        for row in ["\u{1a60}\u{1a20}", "\u{fbb2}", "\u{93e}\u{9be}", "🇮🇬"] {
            let text = format!("a{}", row.repeat(50));
            let count = format!(" [characters: {}]", text.chars().count());
            assert!(recorded(&text).ends_with(&count), "{row:?}");
        }
        // The marks between and beside the blocks of letters.
        let marks = [
            '\u{300}'..='\u{36f}',
            '\u{483}'..='\u{489}',
            '\u{1dc0}'..='\u{1dff}',
            '\u{20d0}'..='\u{20ff}',
            '\u{302a}'..='\u{302f}',
            '\u{3099}'..='\u{309a}',
            '\u{d7b0}'..='\u{d7ff}',
            '\u{fe00}'..='\u{fe2f}',
        ];
        assert!(!marks.into_iter().flatten().any(has_own_place));
    }

    #[test]
    fn invisible_characters_are_escaped() {
        let hidden = "\u{ad}\u{200b}\u{2060}\u{2061}\u{2062}\u{2063}\u{2064}\u{feff}\
                      \u{115f}\u{1160}\u{3164}\u{ffa0}\u{fffc}\u{e0000}\u{e0041}\u{e007f}";
        for c in hidden.chars() {
            assert_eq!(printable(&c.to_string()), c.escape_default().to_string());
        }
    }

    #[test]
    fn each_character_without_a_look_is_escaped_or_known_to_show_nothing() {
        // What Unicode calls `Default_Ignorable_Code_Point`.
        let ignorable = [
            0xad..=0xad,
            0x34f..=0x34f,
            0x61c..=0x61c,
            0x115f..=0x1160,
            0x17b4..=0x17b5,
            0x180b..=0x180f,
            0x200b..=0x200f,
            0x202a..=0x202e,
            0x2060..=0x206f,
            0x3164..=0x3164,
            0xfe00..=0xfe0f,
            0xfeff..=0xfeff,
            0xffa0..=0xffa0,
            0xfff0..=0xfff8,
            0x1bca0..=0x1bca3,
            0x1d173..=0x1d17a,
            0xe0000..=0xe0fff,
        ];
        for c in ignorable.into_iter().flatten().filter_map(char::from_u32) {
            assert!(unsafe_in_text(c) != shows_nothing(c), "{c:?}");
        }
        assert!(!" aé日\u{301}👩".chars().any(shows_nothing));
    }

    #[test]
    fn a_flag_that_is_spelled_with_tags_is_escaped_behind_the_black_flag() {
        assert_eq!(
            printable("🏴\u{e0067}\u{e0062}\u{e0077}\u{e006c}\u{e0073}\u{e007f}"),
            "🏴\\u{e0067}\\u{e0062}\\u{e0077}\\u{e006c}\\u{e0073}\\u{e007f}"
        );
    }
}
