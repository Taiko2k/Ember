//! Tries KWin's screencast, input and output protocols by hand. Commands on stdin, events on stdout:
//!   virtual ID W H SCALE | window ID UUID | close ID | outputs | place NAME X Y SCALE
//!   move X Y | button N 0|1 | scroll DX DY | key CODE 0|1 | sym KEYSYM

use std::collections::HashMap;
use std::io::BufRead;

use underworld_kde::wl::{Kwin, Output, Stream};

fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let kwin = Kwin::connect(|e| println!("{e:?}"))?;
    let mut streams: HashMap<u64, Stream> = HashMap::new();
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        let w: Vec<&str> = line.split_whitespace().collect();
        let n = |i: usize| w.get(i).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
        match w.first().copied().unwrap_or("") {
            "virtual" => drop(streams.insert(n(1) as u64, kwin.virtual_output(n(1) as u64, "underworld-vr", n(2) as i32, n(3) as i32, n(4)))),
            "window" => drop(streams.insert(n(1) as u64, kwin.window(n(1) as u64, w[2]))),
            "close" => {
                if let Some(s) = streams.remove(&(n(1) as u64)) {
                    kwin.close(s);
                }
            }
            "outputs" => println!("OUTPUTS {:?}", kwin.outputs()),
            "place" => kwin.configure(&[Output { name: w[1].into(), x: n(2) as i32, y: n(3) as i32, scale: n(4), transform: n(5) as i32, ..Default::default() }]),
            "move" => kwin.motion(n(1), n(2)),
            "button" => kwin.button(n(1) as u32, n(2) != 0.0),
            "scroll" => kwin.scroll(n(1), n(2)),
            "key" => kwin.key(n(1) as u32, n(2) != 0.0),
            "sym" => {
                kwin.keysym(n(1) as u32, true);
                kwin.keysym(n(1) as u32, false);
            }
            _ => println!("? {line}"),
        }
    }
    Ok(())
}
