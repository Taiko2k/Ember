//! Guest-side helpers (feature `guest`): implement [`Module`] and call [`export_module!`] to get
//! all the ABI exports. The module crate must be a `cdylib` built for `wasm32-unknown-unknown`
//! and use `std` (the macro uses `std::thread_local!` and installs a panic hook that logs the
//! panic message through `underworld.log` before the trap).

use alloc::string::String;

use crate::{Init, ModuleInfo, Output, StateEnvelope, Update};

pub use crate::abi::{LOG_DEBUG, LOG_ERROR, LOG_INFO, LOG_WARN};

/// What a module implements.
pub trait Module: Sized {
    /// Fresh default state.
    fn init(init: &Init) -> (Self, ModuleInfo);
    /// `None` = nothing changed. State may only change when this returns `Some`.
    fn update(&mut self, update: &Update) -> Option<Output>;
    fn save(&self) -> StateEnvelope;
    /// Restore from a (possibly older) envelope; `Err` with one of `abi::RESTORE_*`.
    /// After a successful restore the next `update` must return a full output (every panel set).
    fn restore(&mut self, state: StateEnvelope) -> Result<(), i32>;
}

#[cfg(target_arch = "wasm32")]
#[link(wasm_import_module = "underworld")]
unsafe extern "C" {
    #[link_name = "log"]
    fn host_log(level: u32, ptr: *const u8, len: u32);
}

/// One log line to the host.
pub fn log(level: u32, msg: &str) {
    #[cfg(target_arch = "wasm32")]
    unsafe {
        host_log(level, msg.as_ptr(), msg.len() as u32)
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = (level, msg);
}

pub fn log_string(level: u32, msg: String) {
    log(level, &msg)
}

/// Exports `abi_version`, `input_buf`, `init`, `update`, `save_state`, `restore_state` for a
/// type implementing [`Module`].
#[macro_export]
macro_rules! export_module {
    ($t:ty) => {
        mod __underworld_exports {
            use super::*;
            use ::std::cell::RefCell;
            use $crate::guest::Module as _;

            ::std::thread_local! {
                static APP: RefCell<Option<$t>> = const { RefCell::new(None) };
                static INBUF: RefCell<::std::vec::Vec<u8>> = const { RefCell::new(::std::vec::Vec::new()) };
                static OUTBUF: RefCell<::std::vec::Vec<u8>> = const { RefCell::new(::std::vec::Vec::new()) };
            }

            fn reply(bytes: ::std::vec::Vec<u8>) -> u64 {
                OUTBUF.with(|o| {
                    let mut o = o.borrow_mut();
                    *o = bytes;
                    $crate::abi::pack(o.as_ptr() as u32, o.len() as u32)
                })
            }

            fn input<T: $crate::__serde::de::DeserializeOwned>(len: u32) -> Option<T> {
                INBUF.with(|b| $crate::decode::<T>(&b.borrow()[..len as usize]).ok())
            }

            #[unsafe(no_mangle)]
            pub extern "C" fn abi_version() -> u32 {
                $crate::ABI_VERSION
            }

            #[unsafe(no_mangle)]
            pub extern "C" fn input_buf(len: u32) -> u32 {
                INBUF.with(|b| {
                    let mut b = b.borrow_mut();
                    b.resize(len as usize, 0);
                    b.as_ptr() as u32
                })
            }

            #[unsafe(no_mangle)]
            pub extern "C" fn init(len: u32) -> u64 {
                ::std::panic::set_hook(::std::boxed::Box::new(|info| {
                    $crate::guest::log_string($crate::guest::LOG_ERROR, ::std::format!("panic: {info}"));
                }));
                let args: $crate::Init = input(len).unwrap_or_default();
                let (app, info) = <$t>::init(&args);
                APP.with(|a| *a.borrow_mut() = Some(app));
                reply($crate::encode(&info).unwrap_or_default())
            }

            #[unsafe(no_mangle)]
            pub extern "C" fn update(len: u32) -> u64 {
                let Some(u) = input::<$crate::Update>(len) else {
                    $crate::guest::log($crate::guest::LOG_ERROR, "update: undecodable input");
                    return 0;
                };
                let out = APP.with(|a| a.borrow_mut().as_mut().and_then(|app| app.update(&u)));
                match out {
                    Some(o) => reply($crate::encode(&o).unwrap_or_default()),
                    None => 0,
                }
            }

            #[unsafe(no_mangle)]
            pub extern "C" fn save_state() -> u64 {
                let env = APP.with(|a| a.borrow().as_ref().map(|app| app.save())).unwrap_or_default();
                reply($crate::encode(&env).unwrap_or_default())
            }

            #[unsafe(no_mangle)]
            pub extern "C" fn restore_state(len: u32) -> i32 {
                let Some(env) = input::<$crate::StateEnvelope>(len) else {
                    return $crate::abi::RESTORE_BAD_BYTES;
                };
                APP.with(|a| match a.borrow_mut().as_mut() {
                    Some(app) => match app.restore(env) {
                        Ok(()) => $crate::abi::RESTORE_OK,
                        Err(code) => code,
                    },
                    None => $crate::abi::RESTORE_REJECTED,
                })
            }
        }
    };
}

// Keep the types referenced by the macro reachable from this module's docs.
#[allow(unused)]
fn _types(_: Init, _: ModuleInfo, _: Output, _: StateEnvelope, _: Update) {}
