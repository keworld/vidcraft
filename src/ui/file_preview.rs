//! Right-panel preview for the file dialog: the selected video's poster.
//!
//! Dolphin already generates video thumbnails (ffmpegthumbs) and caches them
//! as PNGs in `~/.cache/thumbnails/<size>/<md5 of the file URL>.png` with a
//! `Thumb::MTime` text chunk. Reusing that cache costs one small PNG decode
//! instead of spawning ffmpeg for every selection.

use std::path::{Path, PathBuf};

use egui::TextureHandle;

use crate::library::media_types;

/// KDE thumbnail cache sizes, largest (best looking) first.
const THUMBNAIL_DIRS: [&str; 4] = ["large", "normal", "x-large", "xx-large"];

/// The preview shown next to the file list.
#[derive(Default)]
pub struct FilePreview {
    /// Path the current texture belongs to (None = nothing loaded yet).
    current: Option<PathBuf>,
    texture: Option<TextureHandle>,
}

impl FilePreview {
    /// Draw the preview of the selected entry. Loading is synchronous but
    /// tiny (one cached PNG decode) and only happens when the selection
    /// changes.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        entry: Option<&egui_file_dialog::DirectoryEntry>,
    ) {
        let Some(entry) = entry else {
            ui.weak("No file selected");
            return;
        };
        let path = entry.as_path();
        if let Some(name) = path.file_name() {
            ui.label(name.to_string_lossy());
        }
        if path.is_dir() {
            ui.weak("Directory");
            return;
        }
        if self.current.as_deref() != Some(path) {
            self.current = Some(path.to_path_buf());
            self.texture = load_preview(ui.ctx(), path);
        }
        match &self.texture {
            Some(texture) => {
                ui.add(
                    egui::Image::new(texture)
                        .max_width(ui.available_width())
                        .maintain_aspect_ratio(true),
                );
            }
            None if is_video(path) => {
                ui.weak("No cached preview");
            }
            None => {}
        }
    }
}

/// Bounded LRU of preview textures. VRAM is the limit, not RAM: the playlist
/// grid only needs the visible cells and recent history.
pub struct ThumbnailCache {
    entries: std::collections::HashMap<PathBuf, TextureHandle>,
    order: std::collections::VecDeque<PathBuf>,
    capacity: usize,
}

impl ThumbnailCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: Default::default(),
            order: Default::default(),
            capacity: capacity.max(1),
        }
    }

    /// The file's poster texture, decoded from Dolphin's cache on first use.
    pub fn texture(&mut self, ctx: &egui::Context, path: &Path) -> Option<TextureHandle> {
        if let Some(texture) = self.entries.get(path) {
            let texture = texture.clone();
            self.touch(path);
            return Some(texture);
        }
        let texture = load_preview(ctx, path)?;
        self.entries.insert(path.to_path_buf(), texture.clone());
        self.order.push_back(path.to_path_buf());
        while self.order.len() > self.capacity {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            }
        }
        Some(texture)
    }

    fn touch(&mut self, path: &Path) {
        if let Some(index) = self.order.iter().position(|entry| entry == path) {
            self.order.remove(index);
        }
        self.order.push_back(path.to_path_buf());
    }
}

impl Default for ThumbnailCache {
    fn default() -> Self {
        Self::new(64)
    }
}

impl std::fmt::Debug for ThumbnailCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ThumbnailCache")
            .field("entries", &self.entries.len())
            .field("capacity", &self.capacity)
            .finish()
    }
}

fn is_video(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            media_types::EXTENSIONS
                .iter()
                .any(|known| known.eq_ignore_ascii_case(extension))
        })
}

fn load_preview(ctx: &egui::Context, path: &Path) -> Option<TextureHandle> {
    let data = dolphin_thumbnail(path)?;
    let image = decode_png(&data)?;
    Some(ctx.load_texture(
        format!("file-preview:{}", path.display()),
        image,
        egui::TextureOptions::LINEAR,
    ))
}

/// Dolphin's cached preview for `path`, if it exists and is fresh (its
/// `Thumb::MTime` matches the file).
pub fn dolphin_thumbnail(path: &Path) -> Option<Vec<u8>> {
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

/// KDE keys the thumbnail cache by the MD5 of the file URL.
fn thumbnail_uri(path: &Path) -> String {
    format!("file://{}", percent_encode(&path.to_string_lossy()))
}

/// QUrl-compatible enough for cache keys: keep the URL-safe path characters,
/// percent-encode everything else (spaces, non-ASCII, ...).
fn percent_encode(path: &str) -> String {
    let mut encoded = String::with_capacity(path.len());
    for byte in path.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' | b':' => {
                encoded.push(*byte as char);
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

fn md5_hex(data: &[u8]) -> String {
    format!("{:x}", md5::compute(data))
}

/// `Thumb::MTime` from the PNG tEXt chunks (keyword\0value).
fn thumbnail_mtime(data: &[u8]) -> Option<u64> {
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
fn decode_png(data: &[u8]) -> Option<egui::ColorImage> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_matches_the_known_vectors() {
        // RFC 1321 and a real Dolphin cache entry (validated by filename).
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            md5_hex(b"file:///home/keworld/opencad_cursor/Unnamed-Sketch001.svg"),
            "908b6ca540b41d47b16879cc25449f95"
        );
    }

    #[test]
    fn urls_are_percent_encoded_like_qurl() {
        assert_eq!(
            thumbnail_uri(Path::new("/home/keworld/Videos/a.mp4")),
            "file:///home/keworld/Videos/a.mp4"
        );
        assert_eq!(
            thumbnail_uri(Path::new("/media/My Disk/tiếng việt.mp4")),
            "file:///media/My%20Disk/ti%E1%BA%BFng%20vi%E1%BB%87t.mp4"
        );
    }

    #[test]
    fn mtime_is_read_from_the_png_text_chunk() {
        let data = b"\x89PNG....Thumb::URI\x00file:///x\x00Thumb::MTime\x001789048246\x00IEND";
        assert_eq!(thumbnail_mtime(data), Some(1_789_048_246));
        assert_eq!(thumbnail_mtime(b"no metadata"), None);
    }

    #[test]
    fn png_roundtrip_decodes_to_rgba() {
        let (width, height) = (2u32, 2u32);
        let pixels: Vec<u8> = (0..width * height)
            .flat_map(|i| [i as u8, 0, 0, 255])
            .collect();
        let mut encoded = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut encoded, width, height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&pixels).unwrap();
        }
        let image = decode_png(&encoded).expect("decoded");
        assert_eq!(image.size, [width as usize, height as usize]);
        assert_eq!(image.pixels[0], egui::Color32::from_rgba_unmultiplied(0, 0, 0, 255));
    }
}
