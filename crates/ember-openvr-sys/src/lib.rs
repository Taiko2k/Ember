//! Generated function tables. The host resolves the global entry points dynamically.
#![allow(
    non_camel_case_types,
    non_snake_case,
    non_upper_case_globals,
    clippy::all
)]

include!("capi.rs");

#[test]
fn linux_cpp_abi() {
    use std::mem::size_of;
    assert_eq!(size_of::<VREvent_t>(), 60);
    assert_eq!(size_of::<TrackedDevicePose_t>(), 80);
    assert_eq!(size_of::<VRVulkanTextureData_t>(), 64);
    assert_eq!(size_of::<InputPoseActionData_t>(), 96);
    assert_eq!(size_of::<InputDigitalActionData_t>(), 24);
    assert_eq!(size_of::<InputAnalogActionData_t>(), 48);
    assert_eq!(size_of::<VRActiveActionSet_t>(), 32);
}
