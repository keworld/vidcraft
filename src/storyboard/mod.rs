//! YouTube-style storyboard thumbnails: pure slot mapping, an ffmpeg-based
//! generator, the in-memory service and its persistent SQLite cache.

pub mod cache;
pub mod generator;
pub mod map;
pub mod service;
