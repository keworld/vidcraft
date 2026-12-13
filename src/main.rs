//! VidCraft entry point.
//!
//! Responsibilities (Phase 0): parse arguments (`--reset-ui`, `--help`,
//! optional file path), read the opt-in developer env flags
//! (`PV_PAUSE`, `PV_FULLSCREEN`, `PV_RESET_UI`, `PV_MPV_LOG`,
//! `PV_DEBUG_ICONS`), run the fatal libmpv init check (stderr message +
//! non-zero exit on failure), load/reset settings, and start the egui app.

// Phase 1: the Player facade command surface (play/pause/seek/...) is
// consumed by later phases (UI wiring in Phase 2+); targeted unit tests
// cover it now. Re-evaluate before G-final.
#![allow(dead_code)]

mod actions;
mod fonts;
mod jobs;
mod library;
mod playlist;
mod app;
mod notify;
mod player;
mod shortcuts;
mod theme;
mod ui;
mod settings;


/// Parsed command line.
struct Cli {
    reset_ui: bool,
    path: Option<String>,
    help: bool,
}

fn parse_args(args: &[String]) -> Cli {
    let mut cli = Cli {
        reset_ui: false,
        path: None,
        help: false,
    };
    for arg in args {
        match arg.as_str() {
            "--reset-ui" => cli.reset_ui = true,
            "--help" => cli.help = true,
            _ => {
                if cli.path.is_none() {
                    cli.path = Some(arg.clone());
                }
            }
        }
    }
    cli
}

fn env_flag_is_set(name: &str) -> bool {
    std::env::var_os(name).is_some()
}

fn env_flag_is_one(name: &str) -> bool {
    matches!(std::env::var_os(name), Some(value) if value == "1")
}

fn print_usage() {
    println!("Usage: vidcraft [--reset-ui] [file]");
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cli = parse_args(&args);
    if cli.help {
        print_usage();
        return;
    }

    // Env flags (opt-in, off by default). Contract from the Qt source
    // (src/core/EnvFlags.h).
    let reset_ui = cli.reset_ui || env_flag_is_set("PV_RESET_UI");
    let fullscreen_at_startup = env_flag_is_one("PV_FULLSCREEN");
    // PV_PAUSE, PV_MPV_LOG and PV_DEBUG_ICONS are consumed in later phases
    // (player backend / icons); they are read here to keep the contract explicit.
    let _pause_at_startup = env_flag_is_one("PV_PAUSE");
    let _mpv_debug_log = env_flag_is_set("PV_MPV_LOG");
    let _debug_icons = env_flag_is_set("PV_DEBUG_ICONS");

    // Fatal libmpv init check: stderr message + non-zero exit.
    let mut backend = player::Player::new();
    if let Err(status) = backend.initialize(false) {
        eprintln!("vidcraft: unable to initialize libmpv: {}", status.message());
        std::process::exit(1);
    }

    let mut settings = settings::load();
    if reset_ui {
        settings.reset();
    }
    // Shortcut conflicts are reported at startup (port of main.cpp qWarning).
    for conflict in shortcuts::conflicts(&shortcuts::bindings_with_overrides(&settings)) {
        eprintln!("vidcraft: shortcut conflict: {conflict}");
    }
    app::run(settings, cli.path, fullscreen_at_startup, backend);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_args_no_arguments() {
        let cli = parse_args(&[]);
        assert!(!cli.reset_ui);
        assert!(cli.path.is_none());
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
        assert_eq!(cli.path, Some("movie.mp4".to_string()));
    }

    #[test]
    fn parse_args_file_path_and_reset_ui() {
        let cli = parse_args(&[
            "movie.mp4".to_string(),
            "--reset-ui".to_string(),
        ]);
        assert_eq!(cli.path, Some("movie.mp4".to_string()));
        assert!(cli.reset_ui);
    }
}
