//! JPEG XL by the programs of libjxl, `cjxl` and `djxl`, with the same settings as the scaffold for
//! converting images. They are programs of their own, so a damaged file can only end those.
//!
//! No shell is involved, and no name of the user's: the source is the open file at the standard
//! input, read as `/proc/self/fd/0`, and results have fixed names in a folder made for the job.
//! A program ends with its job, after three minutes, or when it takes too much memory or disk.

use std::fs::File;
use std::io;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::super::make::why;

const LIMIT: Duration = Duration::from_secs(180);
const MEMORY: u64 = 8 << 30;
const DISK: u64 = 2 << 30;
/// 1 is what libjxl calls visually lossless.
const DISTANCE: &str = "1";
const INPUT: &str = "/proc/self/fd/0";

/// Where the programs are looked for.
pub struct Tools {
    path: std::ffi::OsString,
}

impl Tools {
    pub fn installed() -> Self {
        Self { path: std::env::var_os("PATH").unwrap_or_default() }
    }

    #[cfg(test)]
    pub fn none() -> Self {
        Self { path: "/nonexistent".into() }
    }

    fn find(&self, program: &str) -> Option<PathBuf> {
        // Not from wherever Underworld was started.
        std::env::split_paths(&self.path).filter(|d| d.is_absolute()).map(|d| d.join(program)).find(|p| p.is_file())
    }

    pub fn can_write(&self) -> bool {
        self.find("cjxl").is_some()
    }

    pub(super) fn need(&self, program: &str) -> Result<PathBuf, String> {
        self.find(program).ok_or_else(|| format!("JXL needs {program}, which is not installed"))
    }

    /// Whether it worked. An error is one that a second try can't change.
    fn run(&self, program: &str, source: &Path, folder: &Path, arguments: &[&str], gone: &AtomicBool) -> Result<bool, String> {
        let program = self.need(program)?;
        let input = File::open(source).map_err(|e| why(&e))?;
        let mut command = Command::new(program);
        command.current_dir(folder).env_clear().env("PATH", &self.path).env("LC_ALL", "C").args(arguments);
        command.stdin(input).stdout(Stdio::null()).stderr(Stdio::null());
        // SAFETY: only setrlimit is called between fork and exec, which is allowed there.
        unsafe {
            command.pre_exec(|| {
                for (what, most) in [(libc::RLIMIT_AS, MEMORY), (libc::RLIMIT_FSIZE, DISK)] {
                    let limit = libc::rlimit { rlim_cur: most, rlim_max: most };
                    if libc::setrlimit(what, &limit) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
        let mut child = command.spawn().map_err(|e| why(&e))?;
        let begun = Instant::now();
        let text = loop {
            match child.try_wait() {
                Ok(Some(status)) => return Ok(status.success()),
                Err(_) => break "That didn't work",
                Ok(None) if gone.load(Ordering::Relaxed) => break "It was put away",
                Ok(None) if begun.elapsed() > LIMIT => break "It took too long",
                Ok(None) => std::thread::sleep(Duration::from_millis(15)),
            }
        };
        let _ = child.kill();
        let _ = child.wait();
        Err(text.into())
    }

    /// Its pixels, turned upright, as a PNG in the folder.
    pub fn decode(&self, source: &Path, folder: &Path, gone: &AtomicBool) -> Result<PathBuf, String> {
        let done = self.run("djxl", source, folder, &[INPUT, "decoded.png", "--output_format=apng", "--quiet"], gone)?;
        if done { Ok(folder.join("decoded.png")) } else { Err("This picture is damaged".into()) }
    }

    /// From a PNG.
    pub fn encode(&self, png: &Path, folder: &Path, gone: &AtomicBool) -> Result<PathBuf, String> {
        let done = self.run("cjxl", png, folder, &[INPUT, "out.jxl", "-d", DISTANCE, "--quiet"], gone)?;
        if done { Ok(folder.join("out.jxl")) } else { Err("It could not be written as JXL".into()) }
    }

    /// A JPEG as it is. None: that one can't be, or doesn't come out again as the same file.
    pub fn pack(&self, jpeg: &Path, folder: &Path, gone: &AtomicBool) -> Result<Option<PathBuf>, String> {
        let to = folder.join("out.jxl");
        let mut good = self.run("cjxl", jpeg, folder, &[INPUT, "out.jxl", "--lossless_jpeg=1", "--quiet"], gone)?;
        if good && self.find("djxl").is_some() {
            good = self.unpack(&to, folder, gone)?.is_some_and(|back| same(jpeg, &back).unwrap_or(false));
        }
        Ok(good.then_some(to))
    }

    /// The JPEG that is in it, if there is one.
    pub fn unpack(&self, jxl: &Path, folder: &Path, gone: &AtomicBool) -> Result<Option<PathBuf>, String> {
        let done = self.run("djxl", jxl, folder, &[INPUT, "out.jpg", "--reconstruct_jpeg", "--quiet"], gone)?;
        Ok(done.then(|| folder.join("out.jpg")))
    }
}

fn same(a: &Path, b: &Path) -> io::Result<bool> {
    Ok(std::fs::metadata(a)?.len() == std::fs::metadata(b)?.len() && std::fs::read(a)? == std::fs::read(b)?)
}
