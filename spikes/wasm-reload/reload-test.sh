#!/usr/bin/env bash
# Hot-reload stress test. Runs the host, then edits the module source and rebuilds it:
#   50 colour edits, 1 broken build (syntax error), 1 panicking build, plus rejection cases
#   (bad interface version, state restore refusal) and a slow-module run.
# Edits module/src/lib.rs in place and restores it on exit.
#
# env: ITERS=50  PAUSE=0.7 (s between reloads)  plus anything cargo/wasmtime reads, e.g.
#      CARGO_PROFILE_RELEASE_OPT_LEVEL=1 UNDERWORLD_WASM_OPT=none
set -u
cd "$(dirname "$0")"
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$(cd "$(dirname "$0")/../.." && pwd)/target/wasm}
ITERS=${ITERS:-50}
PAUSE=${PAUSE:-0.7}
SRC=module/src/lib.rs
WASM=$CARGO_TARGET_DIR/wasm32-unknown-unknown/release/underworld_module.wasm
HOST=$CARGO_TARGET_DIR/release/underworld-host
OUT=$CARGO_TARGET_DIR/reload-test
LOG=$OUT/host.log
mkdir -p "$OUT"; rm -f "$OUT"/*
cp $SRC "$OUT/lib.rs.orig"
trap 'cp "$OUT/lib.rs.orig" $SRC; touch "$OUT/stop"; kill $HOST_PID 2>/dev/null' EXIT

now_ns() { date +%s%N; }
build_module() { cargo build --release -q -p underworld-module --target wasm32-unknown-unknown "$@" 2>"$OUT/build.err"; }
set_accent() { sed -i "s/^const ACCENT: u32 = .*;/const ACCENT: u32 = $1;/" $SRC; }
# wait until host.log has a line matching $1 (after line $2); prints its epoch ns, or nothing on timeout
wait_log() {
  local pat=$1 from=${2:-0} i
  for i in $(seq 1 2000); do
    local l; l=$(tail -n +"$((from+1))" "$LOG" | grep -m1 -E "$pat")
    if [ -n "$l" ]; then echo "${l%% *}"; return 0; fi
    sleep 0.005
  done
  return 1
}
loglines() { wc -l <"$LOG"; }

echo "== build host + baseline module"
cargo build --release -q -p underworld-host || exit 1
set_accent 0x3584e4ff
build_module || { cat "$OUT/build.err"; exit 1; }

echo "== start host"
$HOST $WASM --stop-file "$OUT/stop" >"$LOG" 2>&1 &
HOST_PID=$!
sleep 2

echo "== $ITERS reloads"
echo "i,color,build_ms,e2e_ms" >"$OUT/iters.csv"
for i in $(seq 1 "$ITERS"); do
  color=$(printf '0x%02x%02x%02xff' $((i*5)) $((255-i*5)) $((i*3+40)))
  hex=${color#0x}
  set_accent "$color"
  from=$(loglines)
  t0=$(now_ns)
  build_module || { echo "iter $i build failed"; cat "$OUT/build.err"; continue; }
  t1=$(now_ns)
  t2=$(wait_log "DL .*accent=$hex" "$from") || { echo "iter $i: no display list with accent $hex"; continue; }
  echo "$i,$color,$(( (t1-t0)/1000000 )),$(( (t2-t0)/1000000 ))" >>"$OUT/iters.csv"
  sleep "$PAUSE"
done
swaps_ok=$(grep -c ' SWAP ' "$LOG")

echo "== broken build (syntax error): old module must keep running"
cp $SRC "$OUT/lib.rs.good"
set_accent "  ;;; broken"
from=$(loglines)
if build_module; then echo "UNEXPECTED: broken build succeeded"; else echo "build failed as intended"; fi
cp "$OUT/lib.rs.good" $SRC
sleep 1.5
echo "swaps after broken build: $(tail -n +$((from+1)) "$LOG" | grep -c ' SWAP ') (want 0)"

try_feature() { # name, log pattern to wait for
  echo "== $1 build"
  from=$(loglines)
  set_accent 0x00ff00ff
  build_module --features "$1" || { echo "build failed"; cat "$OUT/build.err"; return; }
  if wait_log "$2" "$from" >/dev/null; then echo "host reported: $(tail -n +$((from+1)) "$LOG" | grep -E "$2" | head -1 | cut -d' ' -f2- | cut -c1-200)"; else echo "FAIL: host never logged $2"; fi
  sleep 1.5
}
try_feature panic-update ' ROLLBACK '
echo "== clean rebuild after panic (must load normally)"
from=$(loglines); set_accent 0x112233ff; build_module; wait_log ' SWAP ' "$from" >/dev/null && echo "recovered: swap ok" || echo "FAIL: no swap after panic build"
try_feature bad-restore 'RELOAD_FAIL'
try_feature bad-abi 'RELOAD_FAIL'
echo "== clean rebuild"
from=$(loglines); set_accent 0x445566ff; build_module; wait_log ' SWAP ' "$from" >/dev/null && echo "swap ok" || echo "FAIL"

echo "== slow module (~35ms per click): frame loop must not miss frames"
from=$(loglines)
set_accent 0x778899ff
build_module --features slow-update
wait_log ' SWAP ' "$from" >/dev/null; sleep 5
echo "SLOW lines: $(tail -n +$((from+1)) "$LOG" | grep -c ' SLOW ')"
tail -n +$((from+1)) "$LOG" | grep ' SLOW ' | head -2
# the slow module should be replaced by a normal one to also exercise swap-from-slow
from=$(loglines); cp "$OUT/lib.rs.orig" $SRC; set_accent 0x3584e4ff; build_module; wait_log ' SWAP ' "$from" >/dev/null

touch "$OUT/stop"; wait $HOST_PID
cp "$OUT/lib.rs.orig" $SRC

echo; echo "== host summary"; grep ' STAT ' "$LOG" | cut -d' ' -f3-
echo; echo "== analysis"
python3 -I - "$OUT" "$ITERS" <<'PY'
import sys, re, statistics as st
out, iters = sys.argv[1], int(sys.argv[2])
log = open(out + '/host.log').read().splitlines()
def pct(v, p): v = sorted(v); return v[min(len(v)-1, int(len(v)*p))]
rows = [l.split(',') for l in open(out + '/iters.csv').read().splitlines()[1:]]
bm = [float(r[2]) for r in rows]; e2e = [float(r[3]) for r in rows]
print(f"reloads completed: {len(rows)}/{iters}")
print(f"cargo build (incremental) ms: p50={st.median(bm):.0f} max={max(bm):.0f}")
print(f"save->display list ms:        p50={st.median(e2e):.0f} p99={pct(e2e,.99):.0f} max={max(e2e):.0f}")
loaded = [l for l in log if ' LOADED ' in l][:len(rows)]
def fld(l, k): return float(re.search(k + r'=([\d.]+)', l).group(1))
if loaded:
    for k in ('detect_to_ready_ms', 'compile_ms', 'instantiate_ms'):
        v = [fld(l, k) for l in loaded]; print(f"  {k}: p50={st.median(v):.1f} max={max(v):.1f}")
sw = [l for l in log if ' SWAP ' in l]
v = [fld(l, 'swap_ms') for l in sw]; print(f"  swap_ms (module thread busy): p50={st.median(v):.2f} max={max(v):.2f} n={len(v)}")
# state continuity: counter never goes backwards, never resets
clicks = [int(m.group(1)) for l in log for m in [re.search(r' DL .*clicks:=(\d+)', l)] if m]
back = sum(1 for a, b in zip(clicks, clicks[1:]) if b < a)
print(f"counter: first={clicks[0]} last={clicks[-1]} backwards_steps={back} display lists={len(clicks)}")
# memory
rss = [(int(re.search(r'rss_kb=(\d+)', l).group(1))) for l in sw]
if rss:
    print(f"rss at swaps (MiB): first={rss[0]/1024:.1f} after5={rss[min(5,len(rss)-1)]/1024:.1f} after25={rss[min(25,len(rss)-1)]/1024:.1f} after50={rss[min(50,len(rss)-1)]/1024:.1f} max={max(rss)/1024:.1f}")
# missed frames overall
for l in log:
    if ' STAT frames=' in l: print(l.split(' ', 2)[2])
PY
