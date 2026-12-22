//! Tests for `src/ui/file_preview`.
use super::cache::*;
use super::command::*;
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
    // QUrl keeps sub-delimiters in a path; encoding them would miss.
    assert_eq!(
        thumbnail_uri(Path::new("/media/a (1),b&c.mp4")),
        "file:///media/a%20(1),b&c.mp4"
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
    assert_eq!(
        image.pixels[0],
        egui::Color32::from_rgba_unmultiplied(0, 0, 0, 255)
    );
}

#[test]
fn self_generated_previews_are_bounded_and_seek() {
    let args = preview_args(Path::new("/media/movie.mp4"));
    assert!(args.windows(2).any(|pair| pair == ["-ss", "10.0"]));
    assert!(args
        .windows(2)
        .any(|pair| pair == ["-vf", "scale=256:256:force_original_aspect_ratio=decrease"]));
    assert!(args.windows(2).any(|pair| pair == ["-c:v", "mjpeg"]));
    assert!(args.windows(2).any(|pair| pair == ["-frames:v", "1"]));
    assert_eq!(args.last().map(String::as_str), Some("pipe:1"));
}

/// Manual probe: real ffmpeg generation and the own-cache read path.
/// Run: PV_PREVIEW_PROBE=<video> cargo test probe_generated_preview_roundtrip -- --ignored --nocapture
#[test]
#[ignore = "manual probe: needs PV_PREVIEW_PROBE=<video file>"]
fn probe_generated_preview_roundtrip() {
    let path = PathBuf::from(std::env::var("PV_PREVIEW_PROBE").expect("set PV_PREVIEW_PROBE"));
    let started = std::time::Instant::now();
    let jpeg = generate_preview(&path).expect("ffmpeg produced a frame");
    let image = decode_jpeg(&jpeg).expect("frame decodes");
    eprintln!(
        "generated preview {}x{} ({} bytes) in {:?}",
        image.size[0],
        image.size[1],
        jpeg.len(),
        started.elapsed()
    );
    let dir = std::env::temp_dir().join(format!("vidcraft-preview-probe-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let db = crate::cache::open(&dir.join("cache.db")).expect("cache");
    save_preview(&db, &path, &jpeg).expect("store preview");
    let started = std::time::Instant::now();
    let cached =
        decode_jpeg(&load_preview(&db, &path).expect("stored preview")).expect("cached image");
    eprintln!(
        "cached preview {}x{} in {:?}",
        cached.size[0],
        cached.size[1],
        started.elapsed()
    );
    assert_eq!(cached.size, image.size);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn previews_are_stored_in_the_unified_database() {
    let dir = std::env::temp_dir().join(format!("vidcraft-preview-db-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let db = crate::cache::open(&dir.join("cache.db")).expect("cache");
    let media = Path::new("/media/a.mp4");
    assert!(load_preview(&db, media).is_none());
    let jpeg = [0xff, 0xd8, 1, 2, 0xff, 0xd9];
    save_preview(&db, media, &jpeg).unwrap();
    assert_eq!(load_preview(&db, media), Some(jpeg.to_vec()));
    // Keyed by the media identity: another path is a miss.
    assert!(load_preview(&db, Path::new("/media/b.mp4")).is_none());
    // The same database also holds the storyboard tables.
    let count: i64 = db
        .query_row("SELECT COUNT(*) FROM storyboards", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 0);
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn filmstrip_edges_are_decorated() {
    let mut image = egui::ColorImage::filled([64, 64], egui::Color32::RED);
    draw_filmstrip(&mut image);
    // Edge columns are painted, the middle is untouched.
    assert_ne!(image.pixels[32 * 64], egui::Color32::RED);
    assert_eq!(image.pixels[32 * 64 + 32], egui::Color32::RED);
    // Both edges get the same pattern.
    assert_eq!(image.pixels[32 * 64], image.pixels[32 * 64 + 63]);
    // Too small to decorate: untouched.
    let mut tiny = egui::ColorImage::filled([8, 8], egui::Color32::RED);
    draw_filmstrip(&mut tiny);
    assert!(tiny.pixels.iter().all(|pixel| *pixel == egui::Color32::RED));
}
