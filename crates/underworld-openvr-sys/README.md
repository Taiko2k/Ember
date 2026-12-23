# Underworld OpenVR bindings

Generated for Linux x86-64 from Valve's BSD-3-Clause OpenVR SDK 2.18.4
(`openvr_capi.h` from the distribution's openvr package). Retain
[Valve's notice](LICENSE-openvr) when distributing the bindings or binaries.
These permissive terms allow use in the GPL-3.0-or-later Underworld workspace.

Run `tools/gen-openvr-bindings.sh` with bindgen CLI 0.73.2 and libclang.
Set OPENVR_INCLUDE_DIR if the headers are outside /usr/include/openvr.
The script converts the header's static version strings to FnTable names.
The flat header disables the global exports, so the host types the dlsym
entry points from openvr.h. No SDK, C++ build or OpenVR library is required
to compile the checked-in bindings. No Rust dependencies.

Bindgen checks field offsets, sizes and alignments at compile time.
A separate C++ static_assert check against openvr.h gave these sizes in bytes,
also checked by `cargo test -p underworld-openvr-sys`.

| Type | Bytes |
| --- | ---: |
| VREvent_t (pack 4) | 60 |
| TrackedDevicePose_t | 80 |
| VRVulkanTextureData_t | 64 |
| InputPoseActionData_t | 96 |
| InputDigitalActionData_t | 24 |
| InputAnalogActionData_t | 48 |
| VRActiveActionSet_t | 32 |
