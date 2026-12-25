//! How a path is shown to somebody who has to decide something about that file: all of it that has
//! room, and so that nothing in a name can make it look like another one.

use std::path::{Path, PathBuf};

/// Characters that show nothing or change the order of others are spelled out.
pub fn plain(text: &str) -> String {
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}')
    };
    let mut out = String::new();
    for c in text.chars() {
        if hidden(c) { out.extend(c.escape_default()) } else { out.push(c) }
    }
    out
}

/// The path of a file, or the folder that several are in.
pub fn path(files: &[PathBuf]) -> String {
    of(files, std::env::var_os("HOME").map(PathBuf::from).as_deref())
}

fn of(files: &[PathBuf], home: Option<&Path>) -> String {
    let tilde = |p: &Path| {
        let home = home.filter(|h| h.is_absolute() && h.parent().is_some());
        let text = match home.and_then(|h| p.strip_prefix(h).ok()) {
            Some(rest) if rest.as_os_str().is_empty() => "~".into(),
            Some(rest) => format!("~/{}", rest.to_string_lossy()),
            None => p.to_string_lossy().into_owned(),
        };
        plain(&text)
    };
    match files {
        [] => String::new(),
        [one] => tilde(one),
        [first, others @ ..] => match first.parent() {
            Some(p) if others.iter().all(|o| o.parent() == Some(p)) => format!("in {}", tilde(p)),
            _ => "in different folders".into(),
        },
    }
}

/// The path in one or two lines. What has no room is left out in the middle: the start, the folder
/// the file is in and both ends of its name stay.
pub fn lines(path: &str, mut fits: impl FnMut(&str) -> bool) -> Vec<String> {
    let lines = if fits(path) {
        vec![path.to_owned()]
    } else if let Some(cut) = path.rmatch_indices('/').map(|(i, _)| i + 1).find(|&i| i < path.len() && fits(&path[..i])).filter(|&i| fits(&path[i..])) {
        vec![path[..cut].into(), path[cut..].into()]
    } else {
        let (folders, name) = path.rsplit_once('/').unwrap_or(("", path));
        let (start, folder) = match folders.rfind('/') {
            Some(i) if i > 0 => folders.split_at(i + 1),
            _ => ("", folders),
        };
        let slash = if path.contains('/') { "/" } else { "" };
        // The folder gives way only to about half of the line.
        let short = middle(name, |n| fits(&format!("{n}{n}")));
        let folder = middle(folder, |f| fits(&format!("{f}{slash}{short}")));
        let last = middle(name, |n| fits(&format!("{folder}{slash}{n}")));
        let mut lines = vec![format!("{folder}{slash}{last}")];
        if !start.is_empty() {
            lines.insert(0, if fits(start) { start.into() } else { longest(start.chars().count(), |n| start.chars().take(n).chain(['…']).collect(), &mut fits) });
        }
        lines
    };
    lines.iter().map(|l| in_order(l)).collect()
}

/// Both ends of it, as much as fits.
fn middle(text: &str, mut fits: impl FnMut(&str) -> bool) -> String {
    if fits(text) {
        return text.into();
    }
    let all: Vec<char> = text.chars().collect();
    longest(all.len().saturating_sub(1), |n| all[..n.div_ceil(2)].iter().chain(&['…']).chain(&all[all.len() - n / 2..]).collect(), &mut fits)
}

/// Of the texts made of 0 to `most` characters the longest that fits.
fn longest(most: usize, text: impl Fn(usize) -> String, fits: &mut impl FnMut(&str) -> bool) -> String {
    let (mut low, mut high) = (0, most + 1);
    while low + 1 < high {
        let mid = (low + high) / 2;
        if fits(&text(mid)) { low = mid } else { high = mid }
    }
    text(low)
}

/// Names in a script written from right to left must not swap places with their neighbours: each is
/// isolated from the others.
fn in_order(line: &str) -> String {
    let rtl = |c: char| matches!(c, '\u{590}'..='\u{8ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{fefe}' | '\u{10800}'..='\u{10fff}' | '\u{1e800}'..='\u{1efff}');
    if !line.chars().any(rtl) {
        return line.into();
    }
    let parts: Vec<String> = line.split('/').map(|p| if p.chars().any(rtl) { format!("\u{2068}{p}\u{2069}") } else { p.into() }).collect();
    // The line itself runs from left to right.
    format!("\u{200e}{}", parts.join("/"))
}

/// Lines of at most so many letters, broken between words where that is possible. An empty text has
/// none, and what doesn't fit into `most` lines ends with dots.
pub fn by_letters(text: &str, letters: usize, most: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        let mut word: Vec<char> = word.chars().collect();
        if let Some(line) = out.last_mut().filter(|l| l.chars().count() + 1 + word.len() <= letters) {
            line.push(' ');
            line.extend(word);
            continue;
        }
        while word.len() > letters {
            let rest = word.split_off(letters);
            out.push(word.into_iter().collect());
            word = rest;
        }
        out.push(word.into_iter().collect());
    }
    if out.len() > most {
        out.truncate(most);
        if let Some(last) = out.last_mut() {
            *last = last.chars().take(letters - 1).chain(['…']).collect();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(room: usize) -> impl FnMut(&str) -> bool {
        move |s| s.chars().count() <= room
    }

    #[test]
    fn lines_by_letters_hold_everything_up_to_the_last() {
        let all = "This picture's workflow uses add-ons, and a_very_long_name_without_any_space_in_it";
        let lines = by_letters(all, 20, 9);
        assert!(lines.iter().all(|l| l.chars().count() <= 20), "{lines:?}");
        assert_eq!(lines.concat().replace(' ', ""), all.replace(' ', ""));
        let cut = by_letters(all, 20, 2);
        assert!(cut.len() == 2 && cut[1].ends_with('…') && cut[1].chars().count() <= 20);
        assert!(by_letters(" ", 20, 2).is_empty());
    }

    #[test]
    fn a_path_is_shortened_in_the_middle() {
        assert_eq!(lines("~/Pictures/a.png", at(20)), ["~/Pictures/a.png"]);
        assert_eq!(lines("~/Pictures/Holiday/a.png", at(20)), ["~/Pictures/Holiday/", "a.png"]);
        assert_eq!(lines("~/Pictures/Holiday 2026/a.png", at(20)), ["~/Pictures/", "Holiday 2026/a.png"]);
        let long = format!("/mnt/{}Holiday/a.png", "archive/".repeat(40));
        assert_eq!(lines(&long, at(20)), ["/mnt/archive/archiv…", "Holiday/a.png"]);
        // A long name leaves the folder, its own beginning and its end.
        let long = format!("/mnt/{}Holiday/begin{}end.png", "archive/".repeat(40), "x".repeat(200));
        assert_eq!(lines(&long, at(24))[1], "Holiday/beginxxx…end.png");
        let long = format!("~/{}/{}.png", "f".repeat(200), "n".repeat(200));
        let l = lines(&long, at(24));
        assert!(l[0] == "~/" && l[1].starts_with("fff") && l[1].contains("f/n") && l[1].ends_with("n.png"), "{l:?}");
        for text in [long, "/".into(), "/".to_owned() + &"n".repeat(99), "~/".to_owned() + &"n".repeat(99), "x".repeat(99), "/a/".to_owned() + &"n".repeat(99)] {
            for room in 8..40 {
                let l = lines(&text, at(room));
                assert!(l.len() <= 2 && l.iter().all(|l| l.chars().count() <= room), "{room}: {l:?}");
            }
        }
    }

    #[test]
    fn home_is_a_tilde() {
        let show = |files: &[&str]| of(&files.iter().map(PathBuf::from).collect::<Vec<_>>(), Some(Path::new("/home/me")));
        assert_eq!(show(&["/home/me/a/b.png"]), "~/a/b.png");
        assert_eq!(show(&["/home/me"]), "~");
        assert_eq!(show(&["/home/men/b.png"]), "/home/men/b.png");
        assert_eq!(show(&["/home/me/a/b", "/home/me/a/c"]), "in ~/a");
        assert_eq!(show(&["/home/me/a/b", "/home/me/c"]), "in different folders");
        assert_eq!(of(&["/a".into()], Some(Path::new("/"))), "/a");
    }

    #[test]
    fn a_name_cannot_disguise_a_path() {
        assert_eq!(plain("a\u{202e}gnp.exe"), "a\\u{202e}gnp.exe");
        assert_eq!(plain("a\n~/b\u{200b}\u{2066}"), "a\\n~/b\\u{200b}\\u{2066}");
        assert_eq!(plain("Müller 日本 👩\u{200d}🚀"), "Müller 日本 👩\u{200d}🚀");
        assert_eq!(lines("~/אב/גד/a.png", at(40)), ["\u{200e}~/\u{2068}אב\u{2069}/\u{2068}גד\u{2069}/a.png"]);
    }
}
