//! YouTube-style storyboard thumbnails: pure slot mapping, an ffmpeg-based
//! generator, the in-memory service and its persistent SQLite cache.

pub mod blocks;
pub mod cache;
pub mod command;
pub mod generator;
pub mod map;
pub mod policy;
pub mod service;
