//! wasmtime glue: the engine (with the epoch ticker that bounds CPU time per call), compile,
//! instantiate, and the typed calls of the module ABI (`underworld_proto::abi`). Nothing here knows
//! about threads; `worker.rs` owns a [`Loaded`] and drives it.

use std::sync::Arc;
use std::time::{Duration, Instant};

use underworld_proto::{ABI_VERSION, Init, ModuleInfo, Output, StateEnvelope, Update, abi};
use wasmtime::error::Context;
use wasmtime::{
    Caller, Config, Engine, Linker, Memory, Module, OptLevel, Result, Store, StoreLimits, StoreLimitsBuilder, TypedFunc, bail,
    format_err as anyhow,
};

/// Epoch tick. The deadline of a call is `deadline_ms` ticks.
pub const EPOCH_TICK: Duration = Duration::from_millis(1);
/// Linear memory limit per module instance.
pub const MEMORY_LIMIT: usize = 256 << 20;

/// Engine with epoch interruption and a background ticker thread (1 ms).
pub fn make_engine() -> Result<Engine> {
    let mut cfg = Config::new();
    cfg.epoch_interruption(true);
    // UNDERWORLD_WASM_OPT=none compiles faster and runs slower (wasm-reload RESULT.md).
    cfg.cranelift_opt_level(match std::env::var("UNDERWORLD_WASM_OPT").as_deref() {
        Ok("none") => OptLevel::None,
        _ => OptLevel::Speed,
    });
    let engine = Engine::new(&cfg)?;
    let weak = engine.weak();
    std::thread::Builder::new().name("wasm-epoch".into()).spawn(move || {
        while let Some(e) = weak.upgrade() {
            e.increment_epoch();
            drop(e);
            std::thread::sleep(EPOCH_TICK);
        }
    })?;
    Ok(engine)
}

pub struct Compiled {
    pub module: Module,
    pub hash: u64,
    pub size: usize,
    pub compile: Duration,
}

pub fn hash_bytes(bytes: &[u8]) -> u64 {
    use std::hash::{DefaultHasher, Hasher};
    let mut h = DefaultHasher::new();
    h.write(bytes);
    h.finish()
}

pub fn compile(engine: &Engine, bytes: &[u8]) -> Result<Compiled> {
    let t = Instant::now();
    let module = Module::new(engine, bytes).context("wasmtime could not compile the module")?;
    Ok(Compiled { module, hash: hash_bytes(bytes), size: bytes.len(), compile: t.elapsed() })
}

struct Ctx {
    limits: StoreLimits,
    name: Arc<str>,
}

/// One instantiated module with its store. `Send`: built on the loader thread, run on the
/// module's worker thread.
pub struct Loaded {
    store: Store<Ctx>,
    mem: Memory,
    f_input_buf: TypedFunc<u32, u32>,
    f_update: TypedFunc<u32, u64>,
    f_save: TypedFunc<(), u64>,
    f_restore: TypedFunc<u32, i32>,
    deadline_ticks: u64,
    pub module: Module,
    pub hash: u64,
    pub info: ModuleInfo,
}

#[derive(Default, Clone, Copy, Debug)]
pub struct CallTimes {
    /// Time inside the wasm call.
    pub call: Duration,
    /// Host side: serialize, copy in, copy out, decode.
    #[allow(dead_code)]
    pub copy: Duration,
}

/// True if `e` is the epoch deadline firing (the CPU-time limit), not a panic or a bad access.
pub fn is_epoch_interrupt(e: &wasmtime::Error) -> bool {
    matches!(e.downcast_ref::<wasmtime::Trap>(), Some(wasmtime::Trap::Interrupt))
}

/// Instantiate, check the interface version, call `init`. Does not touch saved state.
pub fn instantiate(engine: &Engine, c: &Compiled, init: &Init, deadline_ms: u64) -> Result<(Loaded, Duration)> {
    let t = Instant::now();
    let mut linker: Linker<Ctx> = Linker::new(engine);
    linker.func_wrap(abi::IMPORT_MODULE, abi::IMPORT_LOG, |mut caller: Caller<'_, Ctx>, level: u32, ptr: u32, len: u32| {
        let Some(mem) = caller.get_export(abi::EXPORT_MEMORY).and_then(|e| e.into_memory()) else { return };
        let name = caller.data().name.clone();
        let data = mem.data(&caller);
        if let Some(b) = data.get(ptr as usize..(ptr as usize).saturating_add(len as usize)) {
            let text = String::from_utf8_lossy(b);
            match level {
                abi::LOG_ERROR => log::error!("[module {name}] {text}"),
                abi::LOG_WARN => log::warn!("[module {name}] {text}"),
                abi::LOG_DEBUG => log::debug!("[module {name}] {text}"),
                _ => log::info!("[module {name}] {text}"),
            }
        }
    })?;

    let mut store = Store::new(
        engine,
        Ctx { limits: StoreLimitsBuilder::new().memory_size(MEMORY_LIMIT).build(), name: Arc::from(init.name.as_str()) },
    );
    store.limiter(|c| &mut c.limits);
    store.set_epoch_deadline(deadline_ms);

    let instance = linker.instantiate(&mut store, &c.module).context("instantiate failed (unknown imports? Modules may only import underworld.log)")?;

    // Interface check first, before anything else is called.
    let version = instance
        .get_typed_func::<(), u32>(&mut store, abi::EXPORT_ABI_VERSION)
        .map_err(|_| anyhow!("module does not export `abi_version`: not an Underworld module"))?
        .call(&mut store, ())?;
    if version != ABI_VERSION {
        bail!(
            "interface version mismatch: module speaks v{version}, host speaks v{ABI_VERSION}. \
             Rebuild the module against this host's underworld-proto (or restart a newer host)."
        );
    }
    let mem = instance.get_memory(&mut store, abi::EXPORT_MEMORY).ok_or_else(|| anyhow!("module exports no memory"))?;
    let missing = |n: &str| anyhow!("module is missing export `{n}`");
    let f_init: TypedFunc<u32, u64> = instance.get_typed_func(&mut store, abi::EXPORT_INIT).map_err(|_| missing(abi::EXPORT_INIT))?;
    let mut loaded = Loaded {
        f_input_buf: instance.get_typed_func(&mut store, abi::EXPORT_INPUT_BUF).map_err(|_| missing(abi::EXPORT_INPUT_BUF))?,
        f_update: instance.get_typed_func(&mut store, abi::EXPORT_UPDATE).map_err(|_| missing(abi::EXPORT_UPDATE))?,
        f_save: instance.get_typed_func(&mut store, abi::EXPORT_SAVE_STATE).map_err(|_| missing(abi::EXPORT_SAVE_STATE))?,
        f_restore: instance.get_typed_func(&mut store, abi::EXPORT_RESTORE_STATE).map_err(|_| missing(abi::EXPORT_RESTORE_STATE))?,
        mem,
        deadline_ticks: deadline_ms,
        module: c.module.clone(),
        hash: c.hash,
        info: ModuleInfo::default(),
        store,
    };
    let bytes = underworld_proto::encode(init)?;
    loaded.put(&bytes)?;
    loaded.arm();
    let packed = f_init.call(&mut loaded.store, bytes.len() as u32).context("init")?;
    loaded.info = underworld_proto::decode(&loaded.take(packed)?).context("init returned undecodable ModuleInfo")?;
    Ok((loaded, t.elapsed()))
}

impl Loaded {
    /// Every call gets a fresh deadline: `deadline_ticks` epochs (ms) from now.
    fn arm(&mut self) {
        self.store.set_epoch_deadline(self.deadline_ticks);
    }

    fn put(&mut self, bytes: &[u8]) -> Result<()> {
        self.arm();
        let ptr = self.f_input_buf.call(&mut self.store, bytes.len() as u32)?;
        self.mem.write(&mut self.store, ptr as usize, bytes)?;
        Ok(())
    }

    fn take(&self, packed: u64) -> Result<Vec<u8>> {
        let (ptr, len) = abi::unpack(packed);
        self.mem
            .data(&self.store)
            .get(ptr as usize..ptr as usize + len as usize)
            .map(<[u8]>::to_vec)
            .ok_or_else(|| anyhow!("module returned an out-of-bounds buffer"))
    }

    /// One update; `None` = the module reported no change.
    pub fn update(&mut self, input: &Update) -> Result<(Option<Output>, CallTimes)> {
        let t0 = Instant::now();
        let bytes = underworld_proto::encode(input)?;
        self.put(&bytes)?;
        let t1 = Instant::now();
        self.arm();
        let packed = self.f_update.call(&mut self.store, bytes.len() as u32)?;
        let t2 = Instant::now();
        let out = if packed == 0 { None } else { Some(underworld_proto::decode(&self.take(packed)?).context("undecodable Output")?) };
        let t3 = Instant::now();
        Ok((out, CallTimes { call: t2 - t1, copy: (t1 - t0) + (t3 - t2) }))
    }

    pub fn save_state(&mut self) -> Result<Vec<u8>> {
        self.arm();
        let packed = self.f_save.call(&mut self.store, ())?;
        let bytes = self.take(packed)?;
        // Validate the envelope here so a broken save never becomes the recovery snapshot.
        underworld_proto::decode::<StateEnvelope>(&bytes).context("save_state returned no StateEnvelope")?;
        Ok(bytes)
    }

    pub fn restore_state(&mut self, bytes: &[u8]) -> Result<()> {
        self.put(bytes)?;
        self.arm();
        match self.f_restore.call(&mut self.store, bytes.len() as u32)? {
            abi::RESTORE_OK => Ok(()),
            abi::RESTORE_UNSUPPORTED_VERSION => bail!("module does not support the saved state's version"),
            abi::RESTORE_BAD_BYTES => bail!("module could not decode the saved state"),
            c => bail!("module rejected the saved state (code {c})"),
        }
    }
}
