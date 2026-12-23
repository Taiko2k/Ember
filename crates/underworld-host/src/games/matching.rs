//! Which process owns which Monado session. Pure: tested with made-up sessions and processes.
//!
//! libmonado (monado.h, API 1.8) reports a client's name and state but not its process id, so
//! the owner is found from the process side: a process with the Monado OpenXR runtime mapped is
//! an OpenXR client ("XR process"). A session's owner is
//! - the one XR process whose names (comm, executable, argv[0], Steam game name) match the
//!   session's application name, or
//! - with exactly one game session and exactly one XR process left after removing overlays'
//!   processes, that process.
//!
//! The match is **reliable** (Quit offered) only then, and only with a Steam app id. Anything
//! ambiguous (two candidates, a process claimed by two sessions) has no owner. Without any XR
//! evidence a unique name match among all processes is kept for its app id (icon, name) but is
//! never reliable.

use std::collections::HashMap;

/// A game session from libmonado.
#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    pub id: u32,
    pub name: String,
}

/// A process as the matcher sees it.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Proc {
    pub pid: i32,
    pub names: Vec<String>,
    pub app_id: Option<u32>,
    /// The Steam library's name for `app_id`.
    pub steam_name: Option<String>,
    /// The Monado runtime library is mapped.
    pub xr: bool,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Match {
    pub pid: Option<i32>,
    pub app_id: Option<u32>,
    pub reliable: bool,
}

/// Lowercase letters and digits only ("Example-Game VR" -> "examplegamevr").
pub fn normalize(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// Equal after normalizing, or one contains the other when the shorter has 4+ characters.
pub fn names_match(a: &str, b: &str) -> bool {
    let (a, b) = (normalize(a), normalize(b));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let (short, long) = if a.len() <= b.len() { (&a, &b) } else { (&b, &a) };
    a == b || (short.len() >= 4 && long.contains(short.as_str()))
}

fn proc_matches(p: &Proc, name: &str) -> bool {
    p.names.iter().chain(p.steam_name.iter()).any(|n| names_match(n, name))
}

/// One match per session, in order. `overlays` are the overlay sessions' names (their
/// processes are XR processes too and are never a game's owner).
pub fn match_sessions(sessions: &[Session], overlays: &[String], procs: &[Proc]) -> Vec<Match> {
    let xr: Vec<&Proc> = procs.iter().filter(|p| p.xr && !overlays.iter().any(|o| proc_matches(p, o))).collect();
    let mut out: Vec<Match> = sessions
        .iter()
        .map(|s| {
            let by_name: Vec<&Proc> = xr.iter().copied().filter(|p| proc_matches(p, &s.name)).collect();
            let owner = match (by_name.len(), sessions.len(), xr.len()) {
                (1, _, _) => Some(by_name[0]),
                (0, 1, 1) => Some(xr[0]),
                _ => None,
            };
            if let Some(p) = owner {
                return Match { pid: Some(p.pid), app_id: p.app_id, reliable: p.app_id.is_some() };
            }
            if by_name.len() > 1 {
                // Ambiguous: keep a shared app id for the icon, but no owner.
                let ids: Vec<Option<u32>> = by_name.iter().map(|p| p.app_id).collect();
                let app_id = ids[0].filter(|_| ids.iter().all(|i| *i == ids[0]));
                return Match { pid: None, app_id, reliable: false };
            }
            // No XR evidence: a unique name match among all processes, never reliable.
            let any: Vec<&Proc> = procs.iter().filter(|p| !p.xr && proc_matches(p, &s.name)).collect();
            match any.as_slice() {
                [p] => Match { pid: Some(p.pid), app_id: p.app_id, reliable: false },
                _ => Match::default(),
            }
        })
        .collect();
    // A process claimed by two sessions owns neither reliably.
    let mut claims: HashMap<i32, usize> = HashMap::new();
    for m in &out {
        if let Some(pid) = m.pid {
            *claims.entry(pid).or_default() += 1;
        }
    }
    for m in &mut out {
        if m.pid.is_some_and(|pid| claims[&pid] > 1) {
            m.pid = None;
            m.reliable = false;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(id: u32, name: &str) -> Session {
        Session { id, name: name.into() }
    }

    fn p(pid: i32, names: &[&str], app_id: Option<u32>, steam_name: Option<&str>, xr: bool) -> Proc {
        Proc { pid, names: names.iter().map(|n| n.to_string()).collect(), app_id, steam_name: steam_name.map(String::from), xr }
    }

    #[test]
    fn normalizing() {
        assert_eq!(normalize("Example-Game VR!"), "examplegamevr");
        assert!(names_match("ExampleGame", "Example Game"));
        assert!(names_match("Example Game VR", "examplegame"));
        assert!(!names_match("abc", "abcd"), "short names only match exactly");
        assert!(!names_match("", "x"));
        assert!(!names_match("Alpha", "Bravo"));
    }

    #[test]
    fn by_name_among_xr_processes() {
        let sessions = [s(3, "Example Game"), s(4, "Other Thing")];
        let procs = [
            p(100, &["ExampleGame.exe", "wine64-preloader", "ExampleGame"], Some(424242), Some("Example Game"), true),
            p(101, &["wineserver"], Some(424242), None, false),
            p(200, &["otherthing"], None, None, true),
            p(300, &["underworld-overlay"], None, None, true),
        ];
        let m = match_sessions(&sessions, &["Underworld Overlay".into()], &procs);
        assert_eq!(m[0], Match { pid: Some(100), app_id: Some(424242), reliable: true });
        assert_eq!(m[1], Match { pid: Some(200), app_id: None, reliable: false }, "not a Steam game: no Quit");
    }

    #[test]
    fn steam_name_matches_when_the_exe_does_not() {
        let m = match_sessions(&[s(1, "Example Quest")], &[], &[p(7, &["Win64-Shipping"], Some(9), Some("Example Quest Deluxe"), true), p(8, &["foo"], None, None, true)]);
        assert_eq!(m[0], Match { pid: Some(7), app_id: Some(9), reliable: true });
    }

    #[test]
    fn single_session_single_xr_process() {
        // The application name is an engine default that matches nothing.
        let procs = [p(50, &["Game"], Some(11), Some("Some Title"), true), p(60, &["wlx-overlay-s"], None, None, true), p(70, &["bash"], None, None, false)];
        let m = match_sessions(&[s(1, "UnityApp")], &["WlxOverlay-S".into()], &procs);
        assert_eq!(m[0], Match { pid: Some(50), app_id: Some(11), reliable: true });
        // An unidentified second XR process makes it ambiguous.
        let mut more = procs.to_vec();
        more.push(p(80, &["mystery"], None, None, true));
        assert_eq!(match_sessions(&[s(1, "UnityApp")], &["WlxOverlay-S".into()], &more)[0], Match::default());
        // Two sessions: no guessing either.
        let m = match_sessions(&[s(1, "UnityApp"), s(2, "Unreal")], &[], &procs[..1]);
        assert_eq!(m, vec![Match::default(), Match::default()]);
    }

    #[test]
    fn ambiguous_names_have_no_owner() {
        let procs = [p(1, &["examplegame"], Some(5), None, true), p(2, &["examplegame"], Some(5), None, true)];
        assert_eq!(match_sessions(&[s(1, "Example Game")], &[], &procs)[0], Match { pid: None, app_id: Some(5), reliable: false });
        let procs = [p(1, &["examplegame"], Some(5), None, true), p(2, &["examplegame"], Some(6), None, true)];
        assert_eq!(match_sessions(&[s(1, "Example Game")], &[], &procs)[0], Match::default());
    }

    #[test]
    fn a_process_claimed_twice_owns_nothing() {
        let procs = [p(1, &["examplegame"], Some(5), None, true)];
        let m = match_sessions(&[s(1, "Example Game"), s(2, "examplegame")], &[], &procs);
        assert!(m.iter().all(|m| m.pid.is_none() && !m.reliable), "{m:?}");
    }

    #[test]
    fn name_only_fallback_is_never_reliable() {
        let procs = [p(9, &["examplegame"], Some(5), None, false)];
        assert_eq!(match_sessions(&[s(1, "Example Game")], &[], &procs)[0], Match { pid: Some(9), app_id: Some(5), reliable: false });
        assert_eq!(match_sessions(&[s(1, "Nothing Like It")], &[], &procs)[0], Match::default());
        assert!(match_sessions(&[], &[], &procs).is_empty());
    }
}
