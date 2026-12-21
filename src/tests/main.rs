//! Tests for `src/main`.
use super::*;

#[test]
fn parse_args_no_arguments() {
    let cli = parse_args(&[]);
    assert!(!cli.reset_ui);
    assert!(cli.paths.is_empty());
    assert!(!cli.help);
}

#[test]
fn parse_args_reset_ui_flag() {
    let cli = parse_args(&["--reset-ui".to_string()]);
    assert!(cli.reset_ui);
    assert!(!cli.help);
}

#[test]
fn parse_args_help_flag() {
    let cli = parse_args(&["--help".to_string()]);
    assert!(cli.help);
}

#[test]
fn parse_args_optional_file_path() {
    let cli = parse_args(&["movie.mp4".to_string()]);
    assert_eq!(cli.paths, vec!["movie.mp4".to_string()]);
}

#[test]
fn parse_args_keeps_every_media_path() {
    let cli = parse_args(&["a.mp4".to_string(), "b.mkv".to_string()]);
    assert_eq!(cli.paths, vec!["a.mp4".to_string(), "b.mkv".to_string()]);
}

#[test]
fn parse_args_file_path_and_reset_ui() {
    let cli = parse_args(&["movie.mp4".to_string(), "--reset-ui".to_string()]);
    assert_eq!(cli.paths, vec!["movie.mp4".to_string()]);
    assert!(cli.reset_ui);
}
