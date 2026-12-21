//! Several PipeWire streams at once, each imported into Vulkan without a copy. `run.py` starts
//! it and tells it what to do on stdin, one command per line:
//!
//!   add LABEL NODE [WxH]   connect; WxH fixes the size (a virtual monitor), else the producer's
//!   del LABEL              disconnect
//!   pause LABEL / resume LABEL
//!   shot LABEL FILE        write the next frame's crop: "w h x y full_w full_h\n", then BGRx rows
//!   stats                  counters since the last `stats`
//!
//! Answers are JSON lines on stdout.

#[path = "../../pw-dmabuf/src/gpu.rs"]
#[allow(dead_code)]
mod gpu;
mod stream;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::BufRead;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{Context, Result};
use pipewire as pw;

use gpu::{Gpu, PixFmt};
use stream::Capture;

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    pw::init();
    let gpu = Gpu::new()?;
    // Window streams are larger than the window: ask for modifiers that allow big images.
    let mods: Vec<i64> = gpu.importable_modifiers(PixFmt::BGRx.vk(), (8192, 8192)).iter().map(|m| m.modifier as i64).collect();
    anyhow::ensure!(!mods.is_empty(), "no importable modifiers");
    let gpu = Rc::new(RefCell::new(gpu));

    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None)?;

    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                return;
            }
        }
    });

    let streams: RefCell<BTreeMap<String, Capture>> = RefCell::default();
    let ml = mainloop.clone();
    let timer = mainloop.loop_().add_timer(move |_| {
        loop {
            match rx.try_recv() {
                Ok(line) => {
                    if let Err(e) = command(&line, &core, &gpu, &mods, &mut streams.borrow_mut()) {
                        println!("{{\"event\":\"error\",\"text\":{:?}}}", format!("{line}: {e:#}"));
                    }
                }
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => {
                    streams.borrow_mut().clear();
                    ml.quit();
                    return;
                }
            }
        }
    });
    timer.update_timer(Some(Duration::from_millis(4)), Some(Duration::from_millis(4)));
    mainloop.run();
    Ok(())
}

fn command(
    line: &str,
    core: &pw::core::CoreRc,
    gpu: &Rc<RefCell<Gpu>>,
    mods: &[i64],
    streams: &mut BTreeMap<String, Capture>,
) -> Result<()> {
    let words: Vec<&str> = line.split_whitespace().collect();
    let find = |label: &str| streams.get(label).with_context(|| format!("no stream {label}"));
    match words.as_slice() {
        ["add", label, node, rest @ ..] => {
            let size = match rest {
                [s, ..] => {
                    let (w, h) = s.split_once('x').context("size is WxH")?;
                    Some((w.parse()?, h.parse()?))
                }
                [] => None,
            };
            let c = Capture::connect(core, gpu.clone(), mods, label, node.parse()?, size)?;
            streams.insert((*label).into(), c);
        }
        ["del", label] => {
            streams.remove(*label);
        }
        ["pause", label] => find(label)?.set_active(false)?,
        ["resume", label] => find(label)?.set_active(true)?,
        ["shot", label, file] => find(label)?.request_shot(file.into()),
        ["stats"] => {
            let all: Vec<String> = streams.values().map(Capture::take_stats).collect();
            println!("{{\"event\":\"stats\",\"streams\":[{}]}}", all.join(","));
        }
        _ => anyhow::bail!("unknown command"),
    }
    Ok(())
}
