//! Per-video subtitle identity and its saved state in Settings.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::settings::Settings;

use super::tracks::{decode_choice, SavedChoice, VideoSubtitleState};

/// Bytes hashed from the start and end of a video for its identity.
const VIDEO_HASH_BYTES: u64 = 64 << 10;

/// Identity of a video independent of its name: size plus head/tail hashes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoKey {
    pub size: u64,
    pub head: u64,
    pub tail: u64,
}

impl VideoKey {
    pub fn for_path(path: &Path) -> Option<Self> {
        let mut file = std::fs::File::open(path).ok()?;
        let size = file.metadata().ok()?.len();
        let mut head = vec![0u8; VIDEO_HASH_BYTES.min(size) as usize];
        file.read_exact(&mut head).ok()?;
        let tail_len = VIDEO_HASH_BYTES.min(size) as usize;
        file.seek(SeekFrom::End(-(tail_len as i64))).ok()?;
        let mut tail = vec![0u8; tail_len];
        file.read_exact(&mut tail).ok()?;
        Some(Self {
            size,
            head: fnv1a(&head),
            tail: fnv1a(&tail),
        })
    }

    /// Stable settings key.
    pub fn id(&self) -> String {
        format!("{:x}-{:016x}-{:016x}", self.size, self.head, self.tail)
    }
}

/// FNV-1a 64-bit, stable across runs and Rust versions.
pub fn fnv1a(data: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in data {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn video_setting(key: &str, field: &str) -> String {
    format!("subtitle/video/{key}/{field}")
}

pub fn load_video_state(settings: &Settings, key: &str) -> VideoSubtitleState {
    let (choice, track_key) = decode_choice(
        settings
            .get(&video_setting(key, "track"))
            .unwrap_or("none"),
    );
    VideoSubtitleState {
        choice,
        track_key,
        delay_ms: settings
            .get_int(&video_setting(key, "delayMs"))
            .unwrap_or(0),
        encoding: settings
            .get(&video_setting(key, "encoding"))
            .unwrap_or("auto")
            .to_string(),
    }
}

pub fn save_video_state(settings: &mut Settings, key: &str, state: &VideoSubtitleState) {
    let value = match state.choice {
        SavedChoice::None => "none".to_string(),
        SavedChoice::Off => "off".to_string(),
        SavedChoice::Track => state.track_key.clone(),
    };
    settings.set(&video_setting(key, "track"), value);
    settings.set(&video_setting(key, "delayMs"), state.delay_ms);
    settings.set(&video_setting(key, "encoding"), &state.encoding);
}
