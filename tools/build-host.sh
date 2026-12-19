#!/usr/bin/env bash
# Build ember-host, emberctl and both WASM modules into target/host (run from anywhere).
# Speech backend: ROCm/HIP when ROCm is installed, else Vulkan. Override with
# EMBER_VOICE_BACKEND=hip|vulkan|cpu. Extra arguments go to the host `cargo build`.
set -euo pipefail
cd "$(dirname "$0")/.."

backend="${EMBER_VOICE_BACKEND:-}"
if [ -z "$backend" ]; then
  if [ -x /opt/rocm/bin/hipcc ] || command -v hipconfig >/dev/null 2>&1; then
    backend=hip
  else
    backend=vulkan
  fi
fi

case "$backend" in
  hip)
    [ -d /opt/rocm/bin ] && export PATH="/opt/rocm/bin:$PATH"
    flags=()
    ;;
  vulkan)
    missing=()
    command -v glslc >/dev/null 2>&1 || missing+=("glslc (Arch: shaderc, Debian/Ubuntu: glslc, Fedora: glslc)")
    if ! { [ -f /usr/include/vulkan/vulkan.h ] || [ -f /usr/local/include/vulkan/vulkan.h ] \
           || pkg-config --exists vulkan 2>/dev/null; }; then
      missing+=("Vulkan headers (Arch: vulkan-headers, Debian/Ubuntu: libvulkan-dev, Fedora: vulkan-headers)")
    fi
    if [ ${#missing[@]} -gt 0 ]; then
      echo "build-host: the Vulkan speech backend needs:" >&2
      printf '  - %s\n' "${missing[@]}" >&2
      echo "Install them, or build CPU-only (slow dictation) with EMBER_VOICE_BACKEND=cpu." >&2
      exit 1
    fi
    flags=(--no-default-features --features voice-vulkan)
    ;;
  cpu)
    flags=(--no-default-features)
    ;;
  *)
    echo "build-host: EMBER_VOICE_BACKEND must be hip, vulkan or cpu (got '$backend')" >&2
    exit 1
    ;;
esac

extra=()
for arg in "$@"; do
  if [[ "$arg" == --openvr ]]; then
    flags+=(--features openvr)
  else
    extra+=("$arg")
  fi
done

echo "build-host: speech backend = $backend"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target/host}"
cargo build --release -p ember-host "${flags[@]}" "${extra[@]}"
for m in dashboard agent; do
  cargo build --release --target wasm32-unknown-unknown \
    --manifest-path "crates/ember-host/modules/$m/Cargo.toml"
done
echo "build-host: done ($CARGO_TARGET_DIR/release/ember-host, backend $backend)"
