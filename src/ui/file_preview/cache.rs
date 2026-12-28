//! Disk caches for preview images: Dolphin's KDE thumbnail cache and
//! VidCraft's own SQLite preview table, plus the image decoders.

use std::path::Path;
#[cfg(target_os = "linux")]
use std::path::PathBuf;

use rusqlite::{params, Connection, OptionalExtension};

/// KDE thumbnail cache sizes, largest (best looking) first.
#[cfg(any(target_os = "linux", test))]
const THUMBNAIL_DIRS: [&str; 4] = ["large", "normal", "x-large", "xx-large"];
/// Stored previews cap (each is a few KB; the database is shared with the
/// storyboards, which have their own 2 GiB budget).
const MAX_PREVIEWS: i64 = 20_000;

/// One cached image for `path`.
///
/// For videos only our own cache counts: it holds the frame taken at the
/// configured position, while Dolphin's thumbnail is an arbitrary frame.
/// Other files still prefer Dolphin's ready-made PNG.
pub(super) fn load_cached_image(
    db: Option<&Connection>,
    path: &Path,
    is_video: bool,
) -> Option<egui::ColorImage> {
    let own = || {
        let jpeg = db.and_then(|db| load_preview(db, path))?;
        decode_jpeg(&jpeg)
    };
    let dolphin = || dolphin_thumbnail(path).and_then(|png| decode_png(&png));
    if is_video {
        own()
    } else {
        dolphin().or_else(own)
    }
}

/// A preview stored in the unified cache database.
pub(super) fn load_preview(db: &Connection, path: &Path) -> Option<Vec<u8>> {
    let key = crate::file_id::key_for(path);
    let jpeg: Vec<u8> = db
        .query_row("SELECT jpeg FROM previews WHERE key = ?1", [&key], |row| {
            row.get(0)
        })
        .optional()
        .ok()??;
    let _ = db.execute(
        "UPDATE previews SET last_used = ?2 WHERE key = ?1",
        params![key, now_ms()],
    );
    Some(jpeg)
}

/// Store a preview, keeping the table bounded (oldest evicted first).
pub(super) fn save_preview(
    db: &Connection,
    path: &Path,
    jpeg: &[u8],
) -> Result<(), String> {
    let key = crate::file_id::key_for(path);
    db.execute(
        "INSERT INTO previews (key, jpeg, last_used) VALUES (?1, ?2, ?3)
         ON CONFLICT(key) DO UPDATE SET jpeg = excluded.jpeg,
                                       last_used = excluded.last_used",
        params![key, jpeg, now_ms()],
    )
    .map_err(|error| format!("store preview: {error}"))?;
    let count: i64 = db
        .query_row("SELECT COUNT(*) FROM previews", [], |row| row.get(0))
        .map_err(|error| format!("count previews: {error}"))?;
    if count > MAX_PREVIEWS {
        db.execute(
            "DELETE FROM previews WHERE key IN
                (SELECT key FROM previews ORDER BY last_used ASC LIMIT ?1)",
            [count - MAX_PREVIEWS],
        )
        .map_err(|error| format!("evict previews: {error}"))?;
    }
    Ok(())
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

/// Dolphin's cached preview for `path`, if it exists and is fresh (its
/// `Thumb::MTime` matches the file). Linux/KDE only.
#[cfg(target_os = "linux")]
pub(super) fn dolphin_thumbnail(path: &Path) -> Option<Vec<u8>> {
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))?;
    let hash = md5_hex(thumbnail_uri(path).as_bytes());
    let modified = std::fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    for size in THUMBNAIL_DIRS {
        let candidate = cache
            .join("thumbnails")
            .join(size)
            .join(format!("{hash}.png"));
        let Ok(data) = std::fs::read(&candidate) else {
            continue;
        };
        if thumbnail_mtime(&data) == Some(modified) {
            return Some(data);
        }
    }
    None
}

/// Dolphin's thumbnail cache only exists on Linux/KDE.
#[cfg(not(target_os = "linux"))]
pub(super) fn dolphin_thumbnail(_path: &Path) -> Option<Vec<u8>> {
    None
}

/// KDE keys the thumbnail cache by the MD5 of the file URL.
#[cfg(any(target_os = "linux", test))]
pub(super) fn thumbnail_uri(path: &Path) -> String {
    format!("file://{}", percent_encode(&path.to_string_lossy()))
}

/// QUrl-compatible enough for cache keys: keep the URL path characters,
/// percent-encode everything else (spaces, non-ASCII, ...).
#[cfg(any(target_os = "linux", test))]
fn percent_encode(path: &str) -> String {
    let mut encoded = String::with_capacity(path.len());
    for byte in path.as_bytes() {
        match byte {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'.'
            | b'_'
            | b'~'
            | b'/'
            | b':'
            | b'!'
            | b'$'
            | b'&'
            | b'\''
            | b'('
            | b')'
            | b'*'
            | b'+'
            | b','
            | b';'
            | b'='
            | b'@' => encoded.push(*byte as char),
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn md5_hex(data: &[u8]) -> String {
    format!("{:x}", md5::compute(data))
}

/// `Thumb::MTime` from the PNG tEXt chunks (keyword\0value).
#[cfg(any(target_os = "linux", test))]
pub(super) fn thumbnail_mtime(data: &[u8]) -> Option<u64> {
    const MARKER: &[u8] = b"Thumb::MTime\x00";
    let start = data
        .windows(MARKER.len())
        .position(|window| window == MARKER)?
        + MARKER.len();
    let digits: String = data[start..]
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .map(|byte| *byte as char)
        .collect();
    digits.parse().ok()
}

/// Decode an 8-bit RGB/RGBA PNG into an egui image.
pub(super) fn decode_png(data: &[u8]) -> Option<egui::ColorImage> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(data)).read_info().ok()?;
    let mut buffer = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buffer).ok()?;
    let size = [info.width as usize, info.height as usize];
    let pixels = &buffer[..info.buffer_size()];
    match info.color_type {
        png::ColorType::Rgba => Some(egui::ColorImage::from_rgba_unmultiplied(size, pixels)),
        png::ColorType::Rgb => {
            let mut rgba = Vec::with_capacity(size[0] * size[1] * 4);
            for pixel in pixels.as_chunks::<3>().0 {
                rgba.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
            }
            Some(egui::ColorImage::from_rgba_unmultiplied(size, &rgba))
        }
        _ => None,
    }
}

/// Decode an MJPEG frame into an egui image.
pub(super) fn decode_jpeg(data: &[u8]) -> Option<egui::ColorImage> {
    let mut decoder = zune_jpeg::JpegDecoder::new(std::io::Cursor::new(data));
    let rgb = decoder.decode().ok()?;
    let info = decoder.info()?;
    let size = [info.width as usize, info.height as usize];
    let mut rgba = Vec::with_capacity(size[0] * size[1] * 4);
    for pixel in rgb.as_chunks::<3>().0 {
        rgba.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
    }
    Some(egui::ColorImage::from_rgba_unmultiplied(size, &rgba))
}
