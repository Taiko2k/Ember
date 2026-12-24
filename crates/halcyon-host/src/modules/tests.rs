//! Module runtime tests. Two kinds:
//! - synthetic modules built with `wasm-encoder` (no toolchain needed): the epoch CPU limit
//!   really fires on a module whose `update` never returns, and the worker survives it;
//! - the real example module (`modules/hello`, if built): load, click, state handover across a
//!   forced reload, and the epoch limit on a runaway loop inside real Rust code.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use halcyon_proto::{ModuleInfo, PanelId, PointerKind, StateEnvelope, Update, abi};
use wasm_encoder::{
    CodeSection, ConstExpr, DataSection, ExportKind, ExportSection, Function, FunctionSection, Instruction, MemorySection, MemoryType,
    Module, TypeSection, ValType,
};

use super::runtime;
use super::worker::ToHost;
use super::{ModuleHost, ModuleSpec};

const INFO_AT: u32 = 2048;
const STATE_AT: u32 = 4096;

/// A minimal module speaking the ABI whose `update` is `loop { br 0 }` when `spin`, else
/// returns 0 (no change).
fn synthetic_module(spin: bool) -> Vec<u8> {
    let info = halcyon_proto::encode(&ModuleInfo { name: "spin".into(), state_version: 1, ..Default::default() }).unwrap();
    let state = halcyon_proto::encode(&StateEnvelope { version: 1, body: vec![] }).unwrap();
    let mut m = Module::new();
    let mut types = TypeSection::new();
    types.ty().function([], [ValType::I32]); // 0: () -> i32
    types.ty().function([ValType::I32], [ValType::I32]); // 1: (i32) -> i32
    types.ty().function([ValType::I32], [ValType::I64]); // 2: (i32) -> i64
    types.ty().function([], [ValType::I64]); // 3: () -> i64
    m.section(&types);
    let mut funcs = FunctionSection::new();
    for t in [0u32, 1, 2, 2, 3, 1] {
        funcs.function(t);
    }
    m.section(&funcs);
    let mut mem = MemorySection::new();
    mem.memory(MemoryType { minimum: 1, maximum: Some(1), memory64: false, shared: false, page_size_log2: None });
    m.section(&mem);
    let mut ex = ExportSection::new();
    for (i, n) in [abi::EXPORT_ABI_VERSION, abi::EXPORT_INPUT_BUF, abi::EXPORT_INIT, abi::EXPORT_UPDATE, abi::EXPORT_SAVE_STATE, abi::EXPORT_RESTORE_STATE]
        .iter()
        .enumerate()
    {
        ex.export(n, ExportKind::Func, i as u32);
    }
    ex.export(abi::EXPORT_MEMORY, ExportKind::Memory, 0);
    m.section(&ex);
    let mut code = CodeSection::new();
    let body = |ins: &[Instruction]| {
        let mut f = Function::new([]);
        for i in ins {
            f.instruction(i);
        }
        f.instruction(&Instruction::End);
        f
    };
    let packed = |at: u32, len: usize| abi::pack(at, len as u32) as i64;
    code.function(&body(&[Instruction::I32Const(halcyon_proto::ABI_VERSION as i32)]));
    code.function(&body(&[Instruction::I32Const(1024)]));
    code.function(&body(&[Instruction::I64Const(packed(INFO_AT, info.len()))]));
    if spin {
        code.function(&body(&[Instruction::Loop(wasm_encoder::BlockType::Empty), Instruction::Br(0), Instruction::End, Instruction::I64Const(0)]));
    } else {
        code.function(&body(&[Instruction::I64Const(0)]));
    }
    code.function(&body(&[Instruction::I64Const(packed(STATE_AT, state.len()))]));
    code.function(&body(&[Instruction::I32Const(abi::RESTORE_OK)]));
    m.section(&code);
    let mut data = DataSection::new();
    data.active(0, &ConstExpr::i32_const(INFO_AT as i32), info);
    data.active(0, &ConstExpr::i32_const(STATE_AT as i32), state);
    m.section(&data);
    m.finish()
}

#[test]
fn japanese_dashboard_uses_the_native_renderers_font_table() {
    use halcyon_proto::display::Primitive;
    use halcyon_proto::{Event, PanelUpdate};

    let wasm = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/host/wasm32-unknown-unknown/release/halcyon_mod_dashboard.wasm");
    if !wasm.is_file() {
        eprintln!("SKIP: {} not built (see tools/build-host.sh)", wasm.display());
        return;
    }

    let engine = runtime::make_engine().unwrap();
    let compiled = runtime::compile(&engine, &std::fs::read(wasm).unwrap()).unwrap();
    let (mut dashboard, _) = runtime::instantiate(&engine, &compiled, &init("dashboard"), 250).unwrap();
    let update = Update {
        events: vec![
            Event::BusSignal {
                name: "Settings".into(),
                body: r#"{"language":"system","ui_language":"ja"}"#.into(),
            },
            Event::Clock { unix_s: 0, utc_offset_s: 0 },
        ],
        ..Default::default()
    };
    let (output, _) = dashboard.update(&update).unwrap();
    let display = output.unwrap().panels.into_iter().find_map(|panel| match panel {
        PanelUpdate::Set { id: PanelId(4), desc } => Some(desc.display),
        _ => None,
    }).expect("the status panel");
    let fonts = halcyon_ui::Fonts::embedded();
    crate::panels::module_panels::validate(&display, fonts.table_info().hash).unwrap();
    let japanese = display.prims.iter().filter_map(|primitive| match primitive {
        Primitive::Text(run) if run.font.0 == 1 => Some(run),
        _ => None,
    }).flat_map(|run| &run.glyphs).collect::<Vec<_>>();
    assert_eq!(japanese.len(), 5, "月日（木）");
    assert!(japanese.iter().all(|glyph| glyph.id != 0));
}

fn init(name: &str) -> halcyon_proto::Init {
    halcyon_proto::Init { module: Some(halcyon_proto::ModuleId(1)), name: name.into(), host_version: "test".into() }
}

#[test]
fn epoch_limit_interrupts_a_runaway_update() {
    let engine = runtime::make_engine().unwrap();
    let c = runtime::compile(&engine, &synthetic_module(true)).unwrap();
    let deadline_ms = 50;
    let (mut m, _) = runtime::instantiate(&engine, &c, &init("spin"), deadline_ms).unwrap();
    assert_eq!(m.info.name, "spin");
    let t = Instant::now();
    let err = m.update(&Update::default()).expect_err("an endless loop must not return");
    let took = t.elapsed();
    assert!(runtime::is_epoch_interrupt(&err), "expected an epoch interrupt, got {err:#}");
    assert!(took >= Duration::from_millis(deadline_ms - 5), "fired too early: {took:?}");
    assert!(took < Duration::from_millis(deadline_ms * 10), "fired too late: {took:?}");
    println!("epoch interrupt after {:.1} ms (deadline {deadline_ms} ms)", took.as_secs_f64() * 1e3);
}

#[test]
fn well_behaved_synthetic_module_is_not_interrupted() {
    let engine = runtime::make_engine().unwrap();
    let c = runtime::compile(&engine, &synthetic_module(false)).unwrap();
    let (mut m, _) = runtime::instantiate(&engine, &c, &init("calm"), 20).unwrap();
    // Many calls over more than the deadline in total: the deadline is per call.
    let t = Instant::now();
    while t.elapsed() < Duration::from_millis(80) {
        let (out, _) = m.update(&Update::default()).unwrap();
        assert!(out.is_none());
    }
    m.save_state().unwrap();
}

fn tmp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("halcyon-host-test-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Waits for host messages until `pred` returns true or `secs` pass.
fn wait_for(host: &ModuleHost, secs: f32, mut pred: impl FnMut(&ToHost) -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs_f32(secs);
    while Instant::now() < end {
        for m in host.drain() {
            if pred(&m) {
                return true;
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    false
}

#[test]
fn a_module_that_spins_at_startup_never_goes_live() {
    let dir = tmp_dir("spin");
    let path = dir.join("spin.wasm");
    std::fs::write(&path, synthetic_module(true)).unwrap();
    let mut host = ModuleHost::new(vec![ModuleSpec { name: "spin".into(), path, grants: vec![] }], 30).unwrap();
    // The first load runs one empty update during bring-up: that already spins and is rejected.
    assert!(wait_for(&host, 5.0, |m| matches!(m, ToHost::Error { message, .. } if message.contains("interrupt") || message.contains("first update"))));
    let st = &host.list()[0];
    assert_eq!(st.state, super::status::ModuleState::NotLoaded, "a module that cannot even start must not go live");
    // The host (this thread) was never blocked: sending updates returns at once.
    let t = Instant::now();
    for f in 0..100 {
        host.send_updates(f, 0, Default::default());
    }
    assert!(t.elapsed() < Duration::from_millis(20));
    let _ = std::fs::remove_dir_all(dir);
}

fn hello_wasm() -> Option<PathBuf> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/host/wasm32-unknown-unknown/release/halcyon_mod_hello.wasm");
    if p.is_file() {
        Some(p)
    } else {
        eprintln!("SKIP: {} not built (see crates/halcyon-host/README.md)", p.display());
        None
    }
}

fn click(host: &mut ModuleHost, x: f32) {
    host.push_event(
        halcyon_proto::ModuleId(1),
        halcyon_proto::Event::Pointer {
            panel: PanelId(1),
            hand: halcyon_proto::Hand::Right,
            x,
            y: 10.0,
            kind: PointerKind::Down(halcyon_proto::Button::Primary),
        },
    );
    host.send_updates(0, 0, Default::default());
}

/// Colour of the hello panel in an output, if it sets the panel.
fn panel_color(m: &ToHost) -> Option<[u8; 4]> {
    let ToHost::Output { out, .. } = m else { return None };
    out.panels.iter().find_map(|p| match p {
        halcyon_proto::PanelUpdate::Set { desc, .. } => desc.display.prims.iter().find_map(|p| match p {
            halcyon_proto::display::Primitive::Rect { fill: halcyon_proto::display::Fill::Solid(c), .. } => Some(c.0),
            _ => None,
        }),
        _ => None,
    })
}

#[test]
fn hello_module_state_survives_reload_and_runaway_loop() {
    let Some(src) = hello_wasm() else { return };
    let dir = tmp_dir("hello");
    let path = dir.join("hello.wasm");
    std::fs::copy(&src, &path).unwrap();
    let mut host = ModuleHost::new(vec![ModuleSpec { name: "hello".into(), path: path.clone(), grants: vec![] }], 100).unwrap();

    // Startup: a fresh panel in the first colour (graphite).
    let mut first = None;
    assert!(wait_for(&host, 10.0, |m| {
        first = panel_color(m);
        first.is_some()
    }));
    assert_eq!(first.unwrap()[0], 0x2b);

    // Two clicks: colour index 2 (teal).
    click(&mut host, 10.0);
    click(&mut host, 10.0);
    let mut c = None;
    assert!(wait_for(&host, 5.0, |m| {
        c = panel_color(m).or(c);
        c.is_some_and(|c| c[0] == 0x2f)
    }));

    // Forced reload: new instance, state handed over: still teal, generation 2.
    let res = host.reload_all_handle().wait(Duration::from_secs(10));
    assert!(res[0].ok, "{res:?}");
    assert_eq!(res[0].generation, Some(2));
    let mut after = None;
    assert!(wait_for(&host, 5.0, |m| {
        after = panel_color(m);
        after.is_some()
    }));
    assert_eq!(after.unwrap()[0], 0x2f, "state (2 clicks) must survive the reload");

    // Runaway loop inside the module (click at x < 0): the epoch limit interrupts it, the worker
    // rolls back to the previous module with the last good state, and the module keeps working.
    let t = Instant::now();
    click(&mut host, -1.0);
    assert!(wait_for(&host, 5.0, |m| matches!(m, ToHost::Error { message, .. } if message.contains("CPU time limit"))));
    let took = t.elapsed();
    assert!(took >= Duration::from_millis(90), "{took:?}");
    // The error is sent before the rollback finishes: poll the status.
    let end = Instant::now() + Duration::from_secs(5);
    while host.list()[0].rollbacks == 0 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(5));
    }
    let st = &host.list()[0];
    assert_eq!(st.epoch_interrupts, 1);
    assert_eq!(st.rollbacks, 1);
    println!("runaway loop interrupted after {:.0} ms, rolled back to generation {}", took.as_secs_f64() * 1e3, st.generation);
    click(&mut host, 10.0);
    let mut c3 = None;
    assert!(wait_for(&host, 5.0, |m| {
        c3 = panel_color(m).or(c3);
        c3.is_some_and(|c| c[0] == 0x6a)
    }));
    assert_eq!(c3.unwrap()[0], 0x6a, "third click: violet (state kept across the rollback)");

    // A file that is not a module is rejected; the old one keeps running.
    std::fs::write(&path, b"not wasm").unwrap();
    let res = host.reload_all_handle().wait(Duration::from_secs(5));
    assert!(!res[0].ok);
    assert_eq!(host.list()[0].state, super::status::ModuleState::Running);
    let _ = std::fs::remove_dir_all(dir);
}
