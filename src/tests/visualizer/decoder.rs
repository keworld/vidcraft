//! Tests for `src/visualizer/decoder.rs`.
use super::*;
use std::io::Cursor;

fn input(path: &str, stream: Option<u32>, external: Option<&str>) -> AudioInput {
    AudioInput {
        path: path.to_string(),
        stream,
        external: external.map(str::to_string),
    }
}

fn args(input: &AudioInput, start: f64) -> Vec<String> {
    build_args(input, start)
        .into_iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect()
}

fn after(args: &[String], flag: &str) -> String {
    let index = args
        .iter()
        .position(|arg| arg == flag)
        .unwrap_or_else(|| panic!("{flag} missing in {args:?}"));
    args[index + 1].clone()
}

#[test]
fn maps_the_selected_audio_stream() {
    let args = args(&input("/music/song.m4a", Some(2), None), 0.0);
    assert_eq!(after(&args, "-i"), "/music/song.m4a");
    assert_eq!(after(&args, "-map"), "0:2");
    assert_eq!(after(&args, "-ar"), SAMPLE_RATE.to_string());
    assert_eq!(after(&args, "-f"), "f32le");
    assert_eq!(args.last().map(String::as_str), Some("pipe:1"));
    assert!(args.contains(&"-vn".to_string()));
    assert!(args.contains(&"-nostdin".to_string()));
}

#[test]
fn without_a_known_stream_the_first_audio_track_is_used() {
    let args = args(&input("/music/song.flac", None, None), 0.0);
    assert_eq!(after(&args, "-map"), "0:a:0");
}

#[test]
fn external_audio_is_the_only_input() {
    let args = args(
        &input("/video/movie.mkv", Some(1), Some("/audio/commentary.m4a")),
        0.0,
    );
    assert_eq!(after(&args, "-i"), "/audio/commentary.m4a");
    assert_eq!(after(&args, "-map"), "0:a:0");
    assert!(!args.contains(&"/video/movie.mkv".to_string()));
    // Exactly one input.
    assert_eq!(args.iter().filter(|arg| *arg == "-i").count(), 1);
}

#[test]
fn start_is_formatted_and_never_negative() {
    assert_eq!(
        after(&args(&input("/a.mp3", None, None), 12.3456), "-ss"),
        "12.346"
    );
    assert_eq!(
        after(&args(&input("/a.mp3", None, None), -3.0), "-ss"),
        "0.000"
    );
}

#[test]
fn unicode_and_dash_paths_stay_one_argument() {
    let path = "/music/ế bài hát - copy.mp3";
    let unicode = args(&input(path, None, None), 1.0);
    assert_eq!(after(&unicode, "-i"), path);
    let dashed = "-leading-dash.mp3";
    let dashed_args = args(&input(dashed, None, None), 1.0);
    // After -i it is a value, not an option: passed through unchanged.
    assert_eq!(after(&dashed_args, "-i"), dashed);
}

#[test]
fn pcm_reader_decodes_little_endian_f32() {
    let samples = [1.5f32, -2.25, 0.0, 3.0];
    let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    let mut reader = PcmReader::new(Cursor::new(bytes));
    let mut out = [0.0f32; 4];
    reader.read(&mut out).unwrap();
    assert_eq!(out, samples);
}

#[test]
fn pcm_reader_fails_on_a_short_block() {
    let bytes: Vec<u8> = 1.0f32.to_le_bytes().to_vec();
    let mut reader = PcmReader::new(Cursor::new(bytes));
    let mut out = [0.0f32; 2];
    assert!(reader.read(&mut out).is_err());
}
