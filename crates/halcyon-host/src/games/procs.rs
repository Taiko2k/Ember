//! Running processes, read-only from `/proc` (only the user's own; others' `environ` and `maps`
//! are not readable anyway): name, command line, parent, start time, the Steam app id from the
//! environment or a parent's `AppId=` argument, and whether the Monado OpenXR runtime library is
//! mapped (the process is an OpenXR client of Monado).

use std::collections::HashMap;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// What the matcher needs of one process.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RawProc {
    pub pid: i32,
    pub ppid: i32,
    /// Clock ticks since boot (`/proc/<pid>/stat` field 22): with the pid, identifies the process.
    pub start_time: u64,
    pub comm: String,
    pub argv: Vec<String>,
    pub exe: Option<String>,
    /// `SteamAppId` / `SteamGameId` from the environment (the only variables kept).
    pub env_app_id: Option<u32>,
}

/// `KEY=VALUE` pairs of a NUL-separated `environ`.
pub fn parse_environ(bytes: &[u8]) -> Vec<(String, String)> {
    bytes
        .split(|b| *b == 0)
        .filter_map(|e| {
            let s = std::str::from_utf8(e).ok()?;
            let (k, v) = s.split_once('=')?;
            (!k.is_empty()).then(|| (k.to_string(), v.to_string()))
        })
        .collect()
}

/// The arguments of a NUL-separated `cmdline`.
pub fn parse_cmdline(bytes: &[u8]) -> Vec<String> {
    let mut v: Vec<String> = bytes.split(|b| *b == 0).map(|a| String::from_utf8_lossy(a).into_owned()).collect();
    if v.last().is_some_and(String::is_empty) {
        v.pop();
    }
    v
}

/// `(ppid, starttime)` from `/proc/<pid>/stat` (the name in parentheses may hold spaces and
/// parentheses, so fields are counted after the last `)`).
pub fn parse_stat(text: &str) -> Option<(i32, u64)> {
    let rest = &text[text.rfind(')')? + 1..];
    let f: Vec<&str> = rest.split_whitespace().collect();
    // f[0] is field 3 (state); ppid is field 4, starttime field 22.
    Some((f.get(1)?.parse().ok()?, f.get(19)?.parse().ok()?))
}

/// A positive 32-bit Steam app id (`SteamGameId` of non-Steam shortcuts is a 64-bit id: ignored).
fn app_id(s: &str) -> Option<u32> {
    s.trim().parse::<u32>().ok().filter(|v| *v > 0)
}

pub fn env_app_id(env: &[(String, String)]) -> Option<u32> {
    let get = |k: &str| env.iter().find(|(key, _)| key == k).and_then(|(_, v)| app_id(v));
    get("SteamAppId").or_else(|| get("SteamGameId"))
}

/// Steam's launch wrapper (`reaper`) carries `AppId=<id>` among its arguments.
pub fn arg_app_id(argv: &[String]) -> Option<u32> {
    argv.iter().find_map(|a| a.strip_prefix("AppId=").and_then(app_id))
}

/// The process's Steam app id: its own environment, else the nearest ancestor's environment or
/// `AppId=` argument (at most 24 levels; never past Steam itself or pid 1).
pub fn resolve_app_id(pid: i32, procs: &HashMap<i32, RawProc>) -> Option<u32> {
    let mut cur = procs.get(&pid)?;
    for _ in 0..24 {
        if let Some(id) = cur.env_app_id.or_else(|| arg_app_id(&cur.argv)) {
            return Some(id);
        }
        if cur.comm == "steam" || cur.ppid <= 1 {
            return None;
        }
        cur = procs.get(&cur.ppid)?;
    }
    None
}

/// The last component of a path (`/` or Windows `\`), without a few executable suffixes.
pub fn stem(path: &str) -> String {
    let base = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let lower = base.to_ascii_lowercase();
    for suffix in [".exe", ".x86_64", ".x86", ".sh", ".bin", ".appimage"] {
        if lower.ends_with(suffix) {
            return base[..base.len() - suffix.len()].to_string();
        }
    }
    base.to_string()
}

/// Names a process goes by: `comm`, the executable's and `argv[0]`'s file names (Proton games
/// run as wine processes whose `argv[0]` is the Windows `.exe` path).
pub fn names(p: &RawProc) -> Vec<String> {
    let mut v = vec![p.comm.clone()];
    if let Some(e) = &p.exe {
        v.push(stem(e));
    }
    if let Some(a) = p.argv.first() {
        v.push(stem(a));
    }
    v.retain(|n| !n.is_empty());
    v.dedup();
    v
}

/// The runtime library's file name from an OpenXR `active_runtime.json`.
pub fn runtime_lib_from_manifest(json: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let p = v["runtime"]["library_path"].as_str()?;
    let name = p.rsplit('/').next()?;
    (!name.is_empty()).then(|| name.to_string())
}

/// File names of the Monado OpenXR runtime to look for in `/proc/<pid>/maps`: the active
/// runtime's (XDG config dirs, then /etc) and Monado's usual name.
pub fn runtime_lib_names() -> Vec<String> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        Some(c) => dirs.push(PathBuf::from(c)),
        None => dirs.extend(home.map(|h| h.join(".config"))),
    }
    let sys = std::env::var("XDG_CONFIG_DIRS").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/etc/xdg".into());
    dirs.extend(sys.split(':').filter(|s| !s.is_empty()).map(PathBuf::from));
    dirs.push(PathBuf::from("/etc"));
    let mut v: Vec<String> = Vec::new();
    for d in dirs {
        if let Some(n) = std::fs::read_to_string(d.join("openxr/1/active_runtime.json")).ok().and_then(|t| runtime_lib_from_manifest(&t)) {
            v.push(n);
            break;
        }
    }
    let usual = "libopenxr_monado.so".to_string();
    if !v.contains(&usual) {
        v.push(usual);
    }
    v
}

/// Whether a `maps` text maps a file with one of these names.
pub fn maps_has(maps: &str, libs: &[String]) -> bool {
    maps.lines().any(|l| {
        // The path is the rest of the line from its first `/` (the fields before hold none;
        // paths may contain spaces).
        let Some(i) = l.find('/') else { return false };
        let path = l[i..].trim_end().trim_end_matches(" (deleted)");
        let file = path.rsplit('/').next().unwrap_or("");
        libs.iter().any(|lib| file == lib || file.strip_prefix(lib.as_str()).is_some_and(|rest| rest.starts_with('.')))
    })
}

pub fn proc_maps_has(pid: i32, libs: &[String]) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/maps")).is_ok_and(|m| maps_has(&m, libs))
}

/// One process, if it is ours and still there.
pub fn read_proc(dir: &Path, uid: u32) -> Option<RawProc> {
    let pid: i32 = dir.file_name()?.to_str()?.parse().ok()?;
    if std::fs::metadata(dir).ok()?.uid() != uid {
        return None;
    }
    let (ppid, start_time) = parse_stat(&std::fs::read_to_string(dir.join("stat")).ok()?)?;
    let comm = std::fs::read_to_string(dir.join("comm")).unwrap_or_default().trim_end().to_string();
    let argv = std::fs::read(dir.join("cmdline")).map(|b| parse_cmdline(&b)).unwrap_or_default();
    let exe = std::fs::read_link(dir.join("exe")).ok().map(|p| p.to_string_lossy().into_owned());
    let env_app_id = std::fs::read(dir.join("environ")).ok().and_then(|b| env_app_id(&parse_environ(&b)));
    Some(RawProc { pid, ppid, start_time, comm, argv, exe, env_app_id })
}

/// All of the user's processes except this one.
pub fn scan() -> HashMap<i32, RawProc> {
    let uid = unsafe { libc::getuid() };
    let me = std::process::id() as i32;
    let mut out = HashMap::new();
    if let Ok(rd) = std::fs::read_dir("/proc") {
        for e in rd.flatten() {
            if let Some(p) = read_proc(&e.path(), uid).filter(|p| p.pid != me) {
                out.insert(p.pid, p);
            }
        }
    }
    out
}

/// The start time of a running process (`None`: gone).
pub fn start_time(pid: i32) -> Option<u64> {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).ok().and_then(|t| parse_stat(&t)).map(|(_, s)| s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environ_and_cmdline() {
        let env = parse_environ(b"HOME=/home/someone\0SteamAppId=424242\0EMPTY=\0=bad\0noequals\0SteamGameId=424242\0");
        assert_eq!(env.len(), 4);
        assert_eq!(env_app_id(&env), Some(424242));
        assert_eq!(env_app_id(&parse_environ(b"SteamGameId=17293822569102704640\0")), None, "64-bit shortcut id");
        assert_eq!(env_app_id(&parse_environ(b"SteamAppId=0\0SteamGameId=99\0")), Some(99));
        assert_eq!(env_app_id(&[]), None);
        assert_eq!(parse_cmdline(b"/opt/game/run.x86_64\0--vr\0\0"), vec!["/opt/game/run.x86_64", "--vr", ""]);
        assert_eq!(parse_cmdline(b"a\0b\0"), vec!["a", "b"]);
        assert!(parse_cmdline(b"").is_empty());
        let reaper = parse_cmdline(b"/x/ubuntu12_32/reaper\0SteamLaunch\0AppId=424242\0--\0/x/game\0");
        assert_eq!(arg_app_id(&reaper), Some(424242));
        assert_eq!(arg_app_id(&parse_cmdline(b"game\0AppId=abc\0")), None);
    }

    #[test]
    fn stat_fields() {
        let stat = "1234 (Odd) Name (x)) S 1000 1234 1234 0 -1 4194560 100 0 0 0 5 3 0 0 20 0 7 0 987654 1000000 200";
        assert_eq!(parse_stat(stat), Some((1000, 987654)));
        assert_eq!(parse_stat("1 (init) S"), None);
        assert_eq!(parse_stat("garbage"), None);
    }

    #[test]
    fn stems() {
        assert_eq!(stem("Z:\\games\\Example Game\\ExampleGame.exe"), "ExampleGame");
        assert_eq!(stem("/opt/example/ExampleGame.x86_64"), "ExampleGame");
        assert_eq!(stem("example"), "example");
        let p = RawProc { comm: "ExampleGame.exe".into(), exe: Some("/usr/bin/wine64-preloader".into()), argv: vec!["C:\\Example\\ExampleGame.exe".into()], ..Default::default() };
        assert_eq!(names(&p), vec!["ExampleGame.exe", "wine64-preloader", "ExampleGame"]);
    }

    #[test]
    fn runtime_manifest_and_maps() {
        let m = r#"{"file_format_version":"1.0.0","runtime":{"name":"Monado","library_path":"/opt/monado/lib/libopenxr_monado.so"}}"#;
        assert_eq!(runtime_lib_from_manifest(m).as_deref(), Some("libopenxr_monado.so"));
        assert_eq!(runtime_lib_from_manifest("{}"), None);
        let libs = vec!["libopenxr_monado.so".to_string()];
        let maps = "7f00-7f01 r-xp 00000000 08:01 42 /run/host/usr/lib/libopenxr_monado.so\n7f02-7f03 r--p 0 0:0 0 [heap]\n";
        assert!(maps_has(maps, &libs));
        assert!(maps_has("7f00-7f01 r-xp 0 0:0 1 /lib/libopenxr_monado.so.25\n", &libs), "versioned file");
        assert!(!maps_has("7f00-7f01 r-xp 0 0:0 1 /lib/libmonado.so\n", &libs), "libmonado is not the runtime");
        assert!(!maps_has("7f00-7f01 r-xp 0 0:0 1 /lib/libopenxr_monado.so.bak.d/x\n7f00 r 0 0 0\n", &libs));
    }

    fn p(pid: i32, ppid: i32, comm: &str, argv: &[&str], env: Option<u32>) -> RawProc {
        RawProc { pid, ppid, comm: comm.into(), argv: argv.iter().map(|s| s.to_string()).collect(), env_app_id: env, ..Default::default() }
    }

    #[test]
    fn app_id_walks_up_to_the_reaper() {
        let procs: HashMap<i32, RawProc> = [
            p(10, 1, "steam", &["steam"], None),
            p(20, 10, "reaper", &["reaper", "SteamLaunch", "AppId=555", "--"], None),
            p(30, 20, "pv-adverb", &["pv-adverb"], None),
            p(40, 30, "Game.exe", &["Game.exe"], None),
            p(50, 10, "steamwebhelper", &["steamwebhelper"], None),
            p(60, 1, "other", &["other"], Some(777)),
            p(70, 99, "orphan", &["orphan"], None),
        ]
        .into_iter()
        .map(|p| (p.pid, p))
        .collect();
        assert_eq!(resolve_app_id(40, &procs), Some(555));
        assert_eq!(resolve_app_id(50, &procs), None, "stops at Steam");
        assert_eq!(resolve_app_id(60, &procs), Some(777));
        assert_eq!(resolve_app_id(70, &procs), None, "unknown parent");
        assert_eq!(resolve_app_id(1234, &procs), None);
    }

    #[test]
    fn scan_sees_this_test_process_family() {
        // Read-only: the test runner's own parent chain is ours.
        let me = std::process::id() as i32;
        let uid = unsafe { libc::getuid() };
        let own = read_proc(Path::new(&format!("/proc/{me}")), uid).expect("own process");
        assert!(own.start_time > 0);
        assert!(!scan().contains_key(&me), "scan skips this process");
        assert_eq!(start_time(me), Some(own.start_time));
    }
}
