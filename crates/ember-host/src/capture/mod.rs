//! The dashboard stream: PipeWire dmabuf zero-copy import with explicit sync (stream.rs,
//! dmabuf.rs, ported from spikes/xr-dashboard), the direct Mutter RecordVirtual source
//! (mutter.rs), the per-buffer import cache + our sampled copy (import.rs), and the set of streams
//! the dashboard is drawn from, one per window plus the monitor's (feeds.rs).

pub mod dmabuf;
pub mod feeds;
pub mod import;
pub mod mutter;
pub mod stream;
