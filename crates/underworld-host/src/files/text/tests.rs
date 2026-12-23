use std::time::{Duration, Instant};

use super::*;

fn typed(e: &mut Editor, text: &str) {
    for c in text.chars() {
        e.key(&if c == '\n' { Key::Enter } else { Key::Text(c.into()) });
    }
}

fn go(e: &mut Editor, g: Go) -> (usize, usize) {
    e.key(&Key::Go(g, false));
    (e.cursor().line, e.cursor().at)
}

fn pos(line: usize, at: usize) -> Pos {
    Pos { line, at }
}

#[test]
fn typing_and_erasing() {
    let mut e = Editor::default();
    assert!(e.is_empty() && !e.unsaved() && !e.can_undo());
    typed(&mut e, "ab\ncd");
    e.key(&Key::Tab);
    assert_eq!((e.text().as_str(), e.lines(), e.cursor()), ("ab\ncd\t", 2, pos(1, 3)));
    e.press(pos(1, 0), false);
    assert!(e.key(&Key::Backspace));
    assert_eq!((e.text().as_str(), e.cursor()), ("abcd\t", pos(0, 2)));
    e.key(&Key::Delete);
    assert_eq!(e.text(), "abd\t");
    e.press(pos(0, 1), false);
    e.press(pos(0, 3), true);
    e.key(&Key::Text("X".into()));
    assert_eq!((e.text().as_str(), e.selection()), ("aX\t", None));
    e.key(&Key::SelectAll);
    e.key(&Key::Backspace);
    assert!(e.is_empty() && e.lines() == 1);
    assert!(!e.key(&Key::Backspace) && !e.key(&Key::Delete) && !e.key(&Key::Go(Go::Left, false)), "nothing there");
    assert!(!e.key(&Key::Text("\u{7}\0".into())), "no control characters");
    e.paste("one\r\ntwo\rthree\n");
    assert_eq!((e.text().as_str(), e.cursor()), ("one\ntwo\nthree\n", pos(3, 0)));
}

#[test]
fn a_character_is_what_the_reader_sees() {
    let (family, flag, accent, hangul) = ("👩‍👩‍👧", "🇳🇿", "e\u{301}", "\u{1112}\u{1161}\u{11ab}");
    for one in [family, flag, accent, hangul, "ü", "👍🏽"] {
        let mut e = Editor::new(&format!("a{one}b"), None);
        assert_eq!((go(&mut e, Go::Right), go(&mut e, Go::Right)), ((0, 1), (0, 1 + one.len())), "{one}");
        assert_eq!(go(&mut e, Go::Left), (0, 1));
        assert_eq!(e.place(0, 2), pos(0, 1), "a press never lands inside");
        e.key(&Key::Delete);
        assert_eq!(e.text(), "ab");
        e.key(&Key::Undo);
        e.press(pos(0, 1 + one.len()), false);
        e.key(&Key::Backspace);
        assert_eq!(e.text(), "ab");
    }
    // Flags pair up from the left.
    let mut e = Editor::new("🇳🇿🇩🇪", None);
    go(&mut e, Go::End);
    e.key(&Key::Backspace);
    assert_eq!(e.text(), "🇳🇿");
    // What is typed joins with what is there: the cursor doesn't stay inside.
    let mut e = Editor::new("👩👧", None);
    go(&mut e, Go::Right);
    e.key(&Key::Text("\u{200d}".into()));
    assert_eq!((e.cursor(), e.line(0).graphemes(true).count()), (pos(0, e.line(0).len()), 1));
}

#[test]
fn moving() {
    let mut e = Editor::new("first line\n\nthe  third-one\nö", None);
    assert_eq!(go(&mut e, Go::End), (0, 10));
    assert_eq!((go(&mut e, Go::Down), go(&mut e, Go::Down)), ((1, 0), (2, 10)), "the column is kept through a short line");
    assert_eq!((go(&mut e, Go::Down), go(&mut e, Go::Up)), ((3, 2), (2, 10)));
    assert_eq!((go(&mut e, Go::PageUp(9)), go(&mut e, Go::PageUp(9)), go(&mut e, Go::Up)), ((0, 10), (0, 0), (0, 0)));
    assert_eq!((go(&mut e, Go::PageDown(2)), go(&mut e, Go::PageDown(2)), go(&mut e, Go::Down)), ((2, 0), (3, 0), (3, 2)));
    assert_eq!((go(&mut e, Go::Home), go(&mut e, Go::Top), go(&mut e, Go::Bottom)), ((3, 0), (0, 0), (3, 2)));
    assert_eq!(go(&mut e, Go::Right), (3, 2));
    e.press(pos(2, 0), false);
    let ends: Vec<_> = (0..5).map(|_| go(&mut e, Go::WordRight)).collect();
    assert_eq!(ends, [(2, 3), (2, 10), (2, 11), (2, 14), (3, 0)]);
    let starts: Vec<_> = (0..5).map(|_| go(&mut e, Go::WordLeft)).collect();
    assert_eq!(starts, [(2, 14), (2, 11), (2, 10), (2, 5), (2, 0)]);
    assert_eq!(e.place(99, 99), pos(3, 2));
    e.press(pos(0, 8), false);
    e.key(&Key::BackspaceWord);
    e.key(&Key::DeleteWord);
    assert_eq!(e.line(0), "first ");
}

#[test]
fn selecting() {
    let mut e = Editor::new("one two\nthree\nfour", None);
    e.press(pos(0, 4), false);
    e.key(&Key::Go(Go::Down, true));
    e.key(&Key::Go(Go::Down, true));
    assert_eq!(e.selection(), Some((pos(0, 4), pos(2, 4))));
    assert_eq!((e.selected_in(0), e.selected_in(1), e.selected_in(2), e.selected_in(3)), (Some((4..7, true)), Some((0..5, true)), Some((0..4, false)), None));
    assert_eq!(e.selected(), "two\nthree\nfour");
    assert_eq!(go(&mut e, Go::Left), (0, 4), "it closes to its start");
    e.press(pos(1, 2), true);
    assert_eq!(go(&mut e, Go::Right), (1, 2), "and to its end");
    e.press(pos(0, 1), true);
    assert_eq!((e.cursor(), e.selection()), (pos(0, 1), Some((pos(0, 1), pos(1, 2)))), "backwards");
    e.key(&Key::Enter);
    assert_eq!(e.text(), "o\nree\nfour");
    e.select_word(pos(2, 2));
    assert_eq!(e.selected(), "four");
    e.select_word(pos(2, 4));
    assert_eq!(e.selected(), "four", "at its end");
    Editor::default().select_word(pos(0, 0));
}

#[test]
fn undo_goes_word_by_word() {
    let mut e = Editor::default();
    typed(&mut e, "one two\nthree");
    let mut seen = Vec::new();
    while e.key(&Key::Undo) {
        seen.push(e.text());
    }
    assert_eq!(seen, ["one two\n", "one two", "one ", ""]);
    assert!(!e.unsaved(), "back to what was saved");
    while e.key(&Key::Redo) {}
    assert_eq!((e.text().as_str(), e.cursor()), ("one two\nthree", pos(1, 5)));

    for _ in 0..3 {
        e.key(&Key::Backspace);
    }
    e.press(pos(0, 0), false);
    e.key(&Key::Delete);
    e.key(&Key::Delete);
    assert_eq!(e.text(), "e two\nth");
    e.key(&Key::Undo);
    assert_eq!((e.text().as_str(), e.cursor()), ("one two\nth", pos(0, 0)));
    e.key(&Key::Undo);
    assert_eq!((e.text().as_str(), e.cursor()), ("one two\nthree", pos(1, 5)));
    e.key(&Key::Text("!".into()));
    assert!(!e.can_redo(), "a new text has no way forward");

    // Replacing a selection is undone with the typing after it, and brings the selection back.
    e.press(pos(0, 0), false);
    e.press(pos(0, 3), true);
    typed(&mut e, "six");
    e.key(&Key::Undo);
    assert_eq!((e.line(0), e.selected().as_str()), ("one two", "one"));
}

#[test]
fn saved_or_not() {
    let mut e = Editor::new("a", None);
    typed(&mut e, "x");
    let copy = e.copy();
    typed(&mut e, "y");
    e.saved(&copy);
    assert!(e.unsaved(), "typed while it was being saved");
    e.key(&Key::Undo);
    assert_eq!((e.text().as_str(), e.unsaved()), ("xa", false), "saving ends a step");
    e.key(&Key::Undo);
    assert!(e.unsaved());
    typed(&mut e, "x");
    assert!(e.unsaved(), "another way to the same text counts as another");
}

#[test]
fn dictation() {
    let said = |text: &str, from: usize, to: usize, said: &str| {
        let mut e = Editor::new(text, None);
        e.press(pos(0, from), false);
        e.press(pos(0, to), true);
        assert!(e.say(said));
        let after = e.text();
        e.key(&Key::Undo);
        assert_eq!(e.text(), text, "one step");
        after
    };
    assert_eq!(said("", 0, 0, " Hello\nthere. "), "Hello there.");
    assert_eq!(said("One.", 4, 4, "Two."), "One. Two.");
    assert_eq!(said("One. ", 5, 5, "Two."), "One. Two.");
    assert_eq!(said("a c", 1, 1, "b"), "a b c");
    assert_eq!(said("a c", 2, 2, "b"), "a b c");
    assert_eq!(said("a, c", 1, 1, "b"), "a b, c", "none before a comma");
    assert_eq!(said("a", 1, 1, ", b"), "a, b");
    assert_eq!(said("()", 1, 1, "b"), "(b)");
    assert_eq!(said("say \"\"", 5, 5, "b"), "say \"b\"");
    assert_eq!(said("\"a\"", 3, 3, "b"), "\"a\" b");
    assert_eq!(said("one two three", 4, 7, "2"), "one 2 three");
    assert_eq!(said("one two three", 4, 8, "2"), "one 2 three", "the space was selected, too");
    assert_eq!(said("今日は", 9, 9, "晴れ"), "今日は晴れ");
    let mut e = Editor::default();
    assert!(!e.say(" \n") && !e.can_undo());
}

#[test]
fn what_can_only_be_read() {
    let mut e = Editor::new("abc", Some(ViewOnly::ReadOnly));
    for k in [Key::Text("x".into()), Key::Enter, Key::Tab, Key::Delete, Key::DeleteWord, Key::Undo] {
        assert!(!e.key(&k));
    }
    assert!(!e.say("x") && !e.paste("x") && e.key(&Key::SelectAll) && !e.key(&Key::Backspace));
    assert_eq!((e.selected().as_str(), e.unsaved(), e.view_only()), ("abc", false, Some(ViewOnly::ReadOnly)));
    let mut e = Editor::default();
    assert!(!e.paste(&"x".repeat(LIMIT + 1)) && e.paste(&"x".repeat(LIMIT)) && !e.key(&Key::Enter), "never more than can be opened again");
}

#[test]
fn line_ends_stay() {
    for text in ["", "\n", "a", "a\n", "a\r\nb\r\n", "a\r\nb\nc\r\n", "a\rb", "a\r", "a\r\r\n\r", "\r\n\r\n", "\n\r"] {
        assert_eq!(Editor::new(text, None).text(), text, "{text:?}");
    }
    let mut e = Editor::new("a\r\nb\r\n", None);
    e.press(pos(0, 1), false);
    e.key(&Key::Enter);
    e.paste("x\ny");
    assert_eq!(e.text(), "a\r\nx\r\ny\r\nb\r\n");
    let mut e = Editor::new("a\r\nb\nc\nd", None);
    e.press(pos(0, 0), false);
    e.press(pos(2, 0), true);
    e.key(&Key::Delete);
    e.key(&Key::Undo);
    assert_eq!(e.text(), "a\r\nb\nc\nd", "each as it was");
    e.press(pos(1, 1), false);
    e.key(&Key::Enter);
    assert_eq!(e.text(), "a\r\nb\n\nc\nd", "like most of them");
}

#[test]
fn stamps_tell_which_lines_changed() {
    let mut e = Editor::new("a\nb\nc", None);
    let stamps = |e: &Editor| (0..e.lines()).map(|l| e.stamp(l)).collect::<Vec<_>>();
    let old = stamps(&e);
    e.press(pos(1, 1), false);
    e.key(&Key::Enter);
    let new = stamps(&e);
    assert_eq!((new.len(), new[0], new[3]), (4, old[0], old[2]));
    assert!(!old.contains(&new[1]) && !old.contains(&new[2]) && new[1] != new[2]);
}

/// Pseudo-random, the same every time.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % sides as u64) as usize
    }
}

/// Against a text that is simply one string.
#[test]
fn many_random_edits() {
    const BITS: [&str; 14] = ["a", " ", "\n", "é", "e\u{301}", "\u{301}", "👩", "\u{200d}", "🇳", "🇿", "ab\ncd\n", "字", "\t", "."];
    let offset = |e: &Editor, p: Pos| (0..p.line).map(|l| e.line(l).len() + 1).sum::<usize>() + p.at;
    for seed in 1..60 {
        let mut d = Dice(seed * 0x9e37_79b9);
        let mut e = Editor::new("start\r\nhere\n", None);
        let first = e.text();
        for _ in 0..200 {
            let to = d.roll(e.lines());
            if d.roll(4) == 0 {
                let place = e.place(to, d.roll(e.line(to).len() + 2));
                e.press(place, d.roll(2) == 0);
            }
            let mut plain = e.text().replace("\r\n", "\n");
            let (from, to) = e.selection().unwrap_or((e.cursor(), e.cursor()));
            let (a, b) = (offset(&e, from), offset(&e, to));
            match d.roll(5) {
                0 | 1 => {
                    let bit = BITS[d.roll(BITS.len())];
                    if e.paste(bit) {
                        plain.replace_range(a..b, bit);
                    }
                }
                2 => {
                    let a = if a == b { plain[..a].grapheme_indices(true).next_back().map_or(0, |g| g.0) } else { a };
                    e.key(&Key::Backspace);
                    plain.replace_range(a..b, "");
                }
                3 => {
                    let b = if a == b { plain[b..].graphemes(true).next().map_or(b, |g| b + g.len()) } else { b };
                    e.key(&Key::Delete);
                    plain.replace_range(a..b, "");
                }
                _ => {
                    let state = e.text();
                    if e.key(&Key::Undo) {
                        e.key(&Key::Redo);
                    }
                    assert_eq!(e.text(), state);
                }
            }
            assert_eq!(e.text().replace("\r\n", "\n"), plain, "seed {seed}");
            assert_eq!(e.text().len(), e.bytes);
            assert_eq!(e.place(e.cursor().line, e.cursor().at), e.cursor());
        }
        let last = e.text();
        while e.key(&Key::Undo) {}
        assert_eq!((e.text(), e.unsaved()), (first, false));
        assert!(e.undo_bytes < 200);
        while e.key(&Key::Redo) {}
        assert_eq!(e.text(), last);
    }
}

#[test]
fn undo_forgets_the_oldest() {
    let mut e = Editor::default();
    for _ in 0..40 {
        e.paste(&"x".repeat(1 << 20));
        e.key(&Key::SelectAll);
    }
    assert!(e.undo_bytes <= UNDO_BYTES && (5..20).contains(&e.undo.len()));
}

/// Of a debug build on a busy machine; the limits are generous, the numbers are printed.
#[test]
fn a_megabyte_is_no_work() {
    let many = "A line of ordinary length, with words — and ünïcode.\n".repeat(20_000);
    let one = many.replace('\n', " ");
    for (name, text) in [("many lines", many), ("one line", one)] {
        assert!(text.len() > 1 << 20);
        let t = Instant::now();
        let mut e = Editor::new(&text, None);
        let load = t.elapsed();
        let middle = e.place(e.lines() / 2, e.line(e.lines() / 2).len() / 2);
        e.press(middle, false);
        let mut slowest = (Duration::ZERO, String::new());
        let keys = [
            Key::Text("x".into()),
            Key::Backspace,
            Key::Enter,
            Key::Delete,
            Key::Tab,
            Key::Undo,
            Key::Redo,
            Key::Go(Go::Left, false),
            Key::Go(Go::Right, true),
            Key::Go(Go::Up, false),
            Key::Go(Go::Down, false),
            Key::Go(Go::WordLeft, false),
            Key::Go(Go::WordRight, false),
            Key::Go(Go::PageDown(40), false),
            Key::Go(Go::Bottom, true),
        ];
        for key in &keys {
            let mut least = Duration::MAX;
            for _ in 0..5 {
                let t = Instant::now();
                e.key(key);
                least = least.min(t.elapsed());
            }
            slowest = slowest.max((least, format!("{key:?}")));
        }
        let t = Instant::now();
        let copy = e.copy();
        println!("{name}: new {load:?}, slowest key {slowest:?}, copy {:?}", t.elapsed());
        assert!(slowest.0 < Duration::from_millis(8), "{slowest:?}");
        assert!(copy.text.len() > 1 << 20);
    }
}
