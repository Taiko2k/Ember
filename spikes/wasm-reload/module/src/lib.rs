//! Underworld module (spike). Owns the app state and turns input into retained output.
//!
//! ABI (core wasm, all buffers live in the module's linear memory):
//!   abi_version() -> u32
//!   init()                                 fresh default state
//!   input_buf(len) -> ptr                  host writes `len` bytes at ptr, then calls one of:
//!   update(len) -> u64                     0 = unchanged, else (ptr << 32 | len) of an Output
//!   save_state() -> u64                    (ptr << 32 | len) of a StateEnvelope
//!   restore_state(len) -> i32              RESTORE_* code
//! Reply buffers stay valid until the next call into the module; the host copies them out.
//! Import: underworld.log(level, ptr, len) for log lines and panic messages.

mod proto;

use proto::*;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;

/// Accent colour. reload-test.sh rewrites this line to produce a visible change per reload.
const ACCENT: u32 = 0x3584e4ff;

// ---- app state ---------------------------------------------------------------------------

/// Version 1 of the saved state. When the layout changes: add StateV2, keep StateV1 for
/// `restore_state` to migrate from, bump STATE_VERSION.
#[derive(Serialize, Deserialize, Default)]
struct StateV1 {
    clicks: u64,
    items: Vec<String>,
    color: u32,
}

const PALETTE: [u32; 4] = [0x241f31ff, 0x1c3a2eff, 0x3a1f24ff, 0x1f2f3aff];

struct App {
    st: StateV1,
    /// Not saved: derived/transient. After a restore everything is dirty so the host gets a
    /// full display list from the new module.
    dirty: bool,
    last_node_pos: Option<[f32; 3]>,
}

impl App {
    fn new() -> Self {
        App {
            st: StateV1 { clicks: 0, items: Vec::new(), color: PALETTE[0] },
            dirty: true,
            last_node_pos: None,
        }
    }

    fn update(&mut self, input: &Input) -> Output {
        let mut out = Output::default();

        for ev in &input.events {
            match *ev {
                Event::Click { .. } => {
                    #[cfg(feature = "panic-update")]
                    panic!("deliberate panic in update (feature panic-update)");
                    #[cfg(feature = "slow-update")]
                    {
                        // No std::time on wasm32-unknown-unknown: spin on a counter.
                        let mut x = 0u64;
                        for i in 0..100_000_000u64 {
                            x = std::hint::black_box(x.wrapping_add(i));
                        }
                        std::hint::black_box(x);
                    }
                    self.st.clicks += 1;
                    self.st.items.push(format!("item {}", self.st.clicks));
                    if self.st.items.len() > 6 {
                        self.st.items.remove(0);
                    }
                    if self.st.clicks % 10 == 0 {
                        self.st.color = PALETTE[(self.st.clicks / 10) as usize % PALETTE.len()];
                    }
                    self.dirty = true;
                }
            }
        }

        // Scene node follows the controller, but only publishes when it moved > 5 cm.
        let p = input.controller.pos;
        let moved = self.last_node_pos.is_none_or(|q| {
            let d = [p[0] - q[0], p[1] - q[1], p[2] - q[2]];
            (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() > 0.05
        });
        if moved {
            self.last_node_pos = Some(p);
            out.nodes.push(NodeUpdate { id: 1, pos: p, rgba: ACCENT });
        }

        if self.dirty {
            self.dirty = false;
            out.panel = Some(self.display_list());
        }
        out
    }

    fn display_list(&self) -> Vec<DrawCmd> {
        let mut l = vec![
            DrawCmd::Rect { x: 0.0, y: 0.0, w: 480.0, h: 320.0, radius: 24.0, rgba: self.st.color },
            DrawCmd::Rect { x: 16.0, y: 16.0, w: 448.0, h: 8.0, radius: 4.0, rgba: ACCENT },
            DrawCmd::Image { x: 16.0, y: 40.0, w: 48.0, h: 48.0, id: 7 },
            DrawCmd::Text {
                x: 80.0, y: 56.0, size: 28.0, rgba: 0xffffffff,
                text: format!("clicks: {}", self.st.clicks),
            },
        ];
        for (i, it) in self.st.items.iter().enumerate() {
            l.push(DrawCmd::Text {
                x: 24.0, y: 110.0 + 28.0 * i as f32, size: 18.0, rgba: 0xddddddff, text: it.clone(),
            });
        }
        l
    }

    fn save(&self) -> Vec<u8> {
        let env = StateEnvelope {
            version: STATE_VERSION,
            body: postcard::to_allocvec(&self.st).expect("serialize state"),
        };
        postcard::to_allocvec(&env).expect("serialize envelope")
    }

    fn restore(&mut self, bytes: &[u8]) -> i32 {
        #[cfg(feature = "bad-restore")]
        {
            let _ = bytes;
            log(LOG_ERROR, "restore rejected (feature bad-restore)");
            return RESTORE_REJECTED;
        }
        #[allow(unreachable_code)]
        {
            let Ok(env) = postcard::from_bytes::<StateEnvelope>(bytes) else {
                return RESTORE_BAD_BYTES;
            };
            match env.version {
                1 => match postcard::from_bytes::<StateV1>(&env.body) {
                    Ok(st) => self.st = st,
                    Err(_) => return RESTORE_BAD_BYTES,
                },
                // 0 => migrate from an older layout here.
                v => {
                    log(LOG_ERROR, &format!("state version {v} not supported (this is {STATE_VERSION})"));
                    return RESTORE_UNSUPPORTED_VERSION;
                }
            }
            self.dirty = true;
            self.last_node_pos = None;
            RESTORE_OK
        }
    }
}

// ---- ABI plumbing ------------------------------------------------------------------------

#[link(wasm_import_module = "underworld")]
unsafe extern "C" {
    #[link_name = "log"]
    fn host_log(level: u32, ptr: *const u8, len: u32);
}

fn log(level: u32, msg: &str) {
    unsafe { host_log(level, msg.as_ptr(), msg.len() as u32) }
}

#[derive(Default)]
struct Io {
    inbuf: Vec<u8>,
    outbuf: Vec<u8>,
}

thread_local! {
    static APP: RefCell<App> = RefCell::new(App::new());
    static IO: RefCell<Io> = RefCell::new(Io::default());
}

fn pack(buf: &[u8]) -> u64 {
    ((buf.as_ptr() as u64) << 32) | buf.len() as u64
}

#[unsafe(no_mangle)]
pub extern "C" fn abi_version() -> u32 {
    if cfg!(feature = "bad-abi") { 999 } else { ABI_VERSION }
}

#[unsafe(no_mangle)]
pub extern "C" fn init() {
    std::panic::set_hook(Box::new(|info| log(LOG_ERROR, &format!("panic: {info}"))));
    APP.with(|a| *a.borrow_mut() = App::new());
}

#[unsafe(no_mangle)]
pub extern "C" fn input_buf(len: u32) -> u32 {
    IO.with(|io| {
        let mut io = io.borrow_mut();
        io.inbuf.resize(len as usize, 0);
        io.inbuf.as_ptr() as u32
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn update(len: u32) -> u64 {
    IO.with(|io| {
        let mut io = io.borrow_mut();
        let io = &mut *io;
        let Ok(input) = postcard::from_bytes::<Input>(&io.inbuf[..len as usize]) else {
            log(LOG_ERROR, "update: bad input bytes");
            return 0;
        };
        let out = APP.with(|a| a.borrow_mut().update(&input));
        if out.panel.is_none() && out.nodes.is_empty() {
            return 0;
        }
        io.outbuf.clear();
        postcard::to_extend(&out, std::mem::take(&mut io.outbuf)).map(|v| io.outbuf = v).unwrap();
        pack(&io.outbuf)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn save_state() -> u64 {
    IO.with(|io| {
        let mut io = io.borrow_mut();
        io.outbuf = APP.with(|a| a.borrow().save());
        pack(&io.outbuf)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn restore_state(len: u32) -> i32 {
    IO.with(|io| {
        let io = io.borrow();
        APP.with(|a| a.borrow_mut().restore(&io.inbuf[..len as usize]))
    })
}
