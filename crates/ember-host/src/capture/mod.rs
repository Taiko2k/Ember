//! The dashboard stream: PipeWire dmabuf zero-copy import with explicit sync (stream.rs,
//! dmabuf.rs, ported from spikes/xr-dashboard), the direct Mutter RecordVirtual source
//! (mutter.rs), and the per-buffer import cache + our sampled copy (import.rs).

pub mod dmabuf;
pub mod import;
pub mod mutter;
pub mod stream;
