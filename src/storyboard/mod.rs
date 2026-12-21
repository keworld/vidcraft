//! YouTube-style storyboard thumbnails: pure slot mapping, an ffmpeg-based
//! keyframe generator, the in-memory service and its persistent SQLite cache.

pub mod cache;
pub mod command;
pub mod generator;
pub mod map;
pub mod preview;
pub mod service;
pub mod types;
