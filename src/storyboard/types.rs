//! Shared storyboard types.
//!
//! They live here, not in the decoder or the service, so storage, decoding and
//! the UI-side service all depend on one neutral module (no cycles).

/// One decoded frame (already cropped to the video aspect), stored as a
/// complete JPEG image: ~4-10x smaller than raw pixels in RAM. It is only
/// decoded to RGBA when a texture is uploaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub data: Vec<u8>,
}

/// Identifies one storyboard generation; stale results are ignored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Generation(pub u64);
