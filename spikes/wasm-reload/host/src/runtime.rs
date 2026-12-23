//! wasmtime glue: engine, compile, instantiate, and the typed calls of the module ABI.
//! Nothing here knows about threads; `worker.rs` owns a `Loaded` and drives it.

use crate::proto::*;
use wasmtime::error::Context;
use wasmtime::{Result, bail, format_err as anyhow};
use std::time::{Duration, Instant};
use wasmtime::{Caller, Config, Engine, Linker, Memory, Module, OptLevel, Store, StoreLimits, StoreLimitsBuilder, TypedFunc};

/// A call into the module may run this long before the epoch ticker traps it.
const CALL_DEADLINE_MS: u64 = 250;

pub fn make_engine() -> Result<Engine> {
    let mut cfg = Config::new();
    cfg.epoch_interruption(true);
    // UNDERWORLD_WASM_OPT=none compiles faster, runs slower (measured in RESULT.md).
    cfg.cranelift_opt_level(match std::env::var("UNDERWORLD_WASM_OPT").as_deref() {
        Ok("none") => OptLevel::None,
        _ => OptLevel::Speed,
    });
    let engine = Engine::new(&cfg)?;
    // 1 ms epoch ticker: bounds runaway modules (infinite loops) without a signal handler.
    let e = engine.clone();
    std::thread::Builder::new().name("epoch".into()).spawn(move || loop {
        std::thread::sleep(Duration::from_millis(1));
        e.increment_epoch();
    })?;
    Ok(engine)
}

pub struct Compiled {
    pub module: Module,
    pub hash: u64,
    pub size: usize,
    pub compile: Duration,
}

pub fn compile(engine: &Engine, bytes: &[u8]) -> Result<Compiled> {
    use std::hash::{DefaultHasher, Hasher};
    let t = Instant::now();
    let module = Module::new(engine, bytes).context("wasmtime could not compile the module")?;
    let mut h = DefaultHasher::new();
    h.write(bytes);
    Ok(Compiled { module, hash: h.finish(), size: bytes.len(), compile: t.elapsed() })
}

struct Ctx {
    limits: StoreLimits,
}

/// One instantiated module with its store. `Send` so the reloader thread can build it and hand it
/// to the worker thread.
pub struct Loaded {
    store: Store<Ctx>,
    mem: Memory,
    f_input_buf: TypedFunc<u32, u32>,
    f_update: TypedFunc<u32, u64>,
    f_save: TypedFunc<(), u64>,
    f_restore: TypedFunc<u32, i32>,
    pub module: Module,
    pub hash: u64,
}

#[derive(Default, Clone, Copy)]
pub struct CallTimes {
    /// Time inside the wasm call only.
    pub call: Duration,
    /// Host-side serialize + copy in + copy out + decode.
    pub copy: Duration,
}

/// Instantiate, check the interface version, run `init`. Does not touch state.
pub fn instantiate(engine: &Engine, c: &Compiled) -> Result<(Loaded, Duration)> {
    let t = Instant::now();
    let mut linker: Linker<Ctx> = Linker::new(engine);
    linker.func_wrap("underworld", "log", |mut caller: Caller<'_, Ctx>, level: u32, ptr: u32, len: u32| {
        let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory()) else { return };
        let data = mem.data(&caller);
        if let Some(b) = data.get(ptr as usize..ptr as usize + len as usize) {
            let tag = if level == LOG_ERROR { "MODULE_ERR" } else { "MODULE" };
            crate::log!(tag, "{}", String::from_utf8_lossy(b));
        }
    })?;

    let mut store = Store::new(engine, Ctx { limits: StoreLimitsBuilder::new().memory_size(256 << 20).build() });
    store.limiter(|c| &mut c.limits);
    store.set_epoch_deadline(CALL_DEADLINE_MS);

    let instance = linker.instantiate(&mut store, &c.module).context("instantiate failed (missing/unknown imports?)")?;

    // Interface check first, before anything else is called.
    let abi = instance
        .get_typed_func::<(), u32>(&mut store, "abi_version")
        .map_err(|_| anyhow!("module does not export `abi_version`: not an Underworld module"))?
        .call(&mut store, ())?;
    if abi != ABI_VERSION {
        bail!(
            "interface version mismatch: module speaks v{abi}, host speaks v{ABI_VERSION}. \
             Rebuild the module against the host's proto (or restart a newer host)."
        );
    }

    let mem = instance.get_memory(&mut store, "memory").ok_or_else(|| anyhow!("module exports no memory"))?;
    let f = |n: &str| anyhow!("module is missing export `{n}`");
    let loaded = Loaded {
        f_input_buf: instance.get_typed_func(&mut store, "input_buf").map_err(|_| f("input_buf"))?,
        f_update: instance.get_typed_func(&mut store, "update").map_err(|_| f("update"))?,
        f_save: instance.get_typed_func(&mut store, "save_state").map_err(|_| f("save_state"))?,
        f_restore: instance.get_typed_func(&mut store, "restore_state").map_err(|_| f("restore_state"))?,
        mem,
        module: c.module.clone(),
        hash: c.hash,
        store,
    };
    let mut loaded = loaded;
    instance.get_typed_func::<(), ()>(&mut loaded.store, "init").map_err(|_| f("init"))?.call(&mut loaded.store, ())?;
    Ok((loaded, t.elapsed()))
}

impl Loaded {
    fn arm(&mut self) {
        self.store.set_epoch_deadline(CALL_DEADLINE_MS);
    }

    /// Copy `bytes` into the module's input buffer.
    fn put(&mut self, bytes: &[u8]) -> Result<()> {
        let ptr = self.f_input_buf.call(&mut self.store, bytes.len() as u32)?;
        self.mem.write(&mut self.store, ptr as usize, bytes)?;
        Ok(())
    }

    /// Copy a packed (ptr << 32 | len) reply out of module memory.
    fn take(&self, packed: u64) -> Result<Vec<u8>> {
        let (ptr, len) = ((packed >> 32) as usize, (packed & 0xffff_ffff) as usize);
        self.mem.data(&self.store).get(ptr..ptr + len).map(<[u8]>::to_vec).ok_or_else(|| anyhow!("module returned out-of-bounds buffer"))
    }

    /// Run one update. `None` means the module reported no change.
    pub fn update(&mut self, input: &Input) -> Result<(Option<Output>, CallTimes)> {
        let t0 = Instant::now();
        let bytes = postcard::to_allocvec(input)?;
        self.put(&bytes)?;
        let t1 = Instant::now();
        self.arm();
        let packed = self.f_update.call(&mut self.store, bytes.len() as u32)?;
        let t2 = Instant::now();
        let out = if packed == 0 { None } else { Some(postcard::from_bytes(&self.take(packed)?)?) };
        let t3 = Instant::now();
        Ok((out, CallTimes { call: t2 - t1, copy: (t1 - t0) + (t3 - t2) }))
    }

    pub fn save_state(&mut self) -> Result<Vec<u8>> {
        self.arm();
        let packed = self.f_save.call(&mut self.store, ())?;
        self.take(packed)
    }

    pub fn restore_state(&mut self, bytes: &[u8]) -> Result<()> {
        self.put(bytes)?;
        self.arm();
        match self.f_restore.call(&mut self.store, bytes.len() as u32)? {
            RESTORE_OK => Ok(()),
            RESTORE_UNSUPPORTED_VERSION => bail!("module does not support the saved state version"),
            RESTORE_BAD_BYTES => bail!("module could not decode the saved state"),
            c => bail!("module rejected the saved state (code {c})"),
        }
    }
}
