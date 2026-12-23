#!/usr/bin/env bash
# Build underworld-host, underworldctl, the KDE bridge and both WASM modules into target/host (run from anywhere).
# Speech backend: ROCm/HIP when ROCm is installed, else Vulkan. Override with
# UNDERWORLD_VOICE_BACKEND=hip|vulkan|cpu. SteamVR (OpenVR) support is built in; --no-openvr leaves it
# out (Monado only). Extra arguments go to the host `cargo build`.
set -euo pipefail
cd "$(dirname "$0")/.."

backend="${UNDERWORLD_VOICE_BACKEND:-}"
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
    features=(voice-hip)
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
      echo "Install them, or build CPU-only (slow dictation) with UNDERWORLD_VOICE_BACKEND=cpu." >&2
      exit 1
    fi
    features=(voice-vulkan)
    ;;
  cpu)
    features=()
    ;;
  *)
    echo "build-host: UNDERWORLD_VOICE_BACKEND must be hip, vulkan or cpu (got '$backend')" >&2
    exit 1
    ;;
esac

extra=()
openvr=1
for arg in "$@"; do
  case "$arg" in
    --no-openvr) openvr=0 ;;
    --openvr) ;; # the default now; kept so older instructions still work
    *) extra+=("$arg") ;;
  esac
done
[ "$openvr" = 1 ] && features+=(openvr)
flags=(--no-default-features)
if [ ${#features[@]} -gt 0 ]; then
  flags+=(--features "$(IFS=,; echo "${features[*]}")")
fi

echo "build-host: speech backend = $backend, OpenVR $([ "$openvr" = 1 ] && echo on || echo off)"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target/host}"
cargo build --release -p underworld-host "${flags[@]}" "${extra[@]}"
cargo build --release -p underworld-kde --bin underworld-kde-bridge
for m in dashboard agent; do
  cargo build --release --target wasm32-unknown-unknown \
    --manifest-path "crates/underworld-host/modules/$m/Cargo.toml"
done
echo "build-host: done ($CARGO_TARGET_DIR/release/underworld-host, backend $backend)"
