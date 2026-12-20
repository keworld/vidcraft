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
mod cache;
mod fonts;
mod input_flow;
mod jobs;
mod library;
mod playlist;
mod app;
mod notify;
mod perf;
mod player;
mod keymap;
mod theme;
mod ui_state;
mod ui;
mod settings;
mod subtitle;
mod resume;
mod file_id;
mod storyboard;
mod instance;


/// Parsed command line.
struct Cli {
    reset_ui: bool,
    /// Media paths to open (double-click / drag onto the launcher).
    paths: Vec<String>,
    help: bool,
}

fn parse_args(args: &[String]) -> Cli {
    let mut cli = Cli {
        reset_ui: false,
        paths: Vec::new(),
        help: false,
    };
    for arg in args {
        match arg.as_str() {
            "--reset-ui" => cli.reset_ui = true,
            "--help" => cli.help = true,
            _ => cli.paths.push(arg.clone()),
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
    println!("Usage: vidcraft [--reset-ui] [file...]");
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
    let reset_ui = cli.reset_ui || env_flag_is_one("PV_RESET_UI");
    let fullscreen_at_startup = env_flag_is_one("PV_FULLSCREEN");
    let pause_at_startup = env_flag_is_one("PV_PAUSE");
    // PV_MPV_LOG is consumed by the player's initialization.
    let _mpv_debug_log = env_flag_is_set("PV_MPV_LOG");
    let debug_icons = env_flag_is_set("PV_DEBUG_ICONS");

    // Fatal libmpv init check: stderr message + non-zero exit.
    let mut backend = player::Player::new();
    if let Err(status) = backend.initialize(false) {
        eprintln!("vidcraft: unable to initialize libmpv: {}", status.message());
        std::process::exit(1);
    }

    let mut settings = settings::load();
    // One-window mode (multiInstance off): forward paths to the running
    // instance and exit. Best effort: IPC failure never blocks startup.
    let multi_instance = settings.get_bool("multiInstance").unwrap_or(true);
    // Forward absolute paths: the running instance resolves them in its own
    // working directory.
    let initial_paths: Vec<std::path::PathBuf> = cli
        .paths
        .iter()
        .map(|path| {
            std::fs::canonicalize(path).unwrap_or_else(|_| std::path::PathBuf::from(path))
        })
        .collect();
    let forwarded_paths = match instance::acquire(!multi_instance, &initial_paths) {
        instance::Acquire::Forwarded => return,
        instance::Acquire::Primary(receiver) => Some(receiver),
        instance::Acquire::Unguarded => None,
    };
    if reset_ui {
        // --reset-ui / PV_RESET_UI resets only the UI-state registry, never
        // the whole configuration.
        let mut state = ui_state::UiState::load(&settings);
        state.reset_ui();
        state.save(&mut settings);
        let _ = settings.save();
    }
    if debug_icons {
        ui::icons::debug_print();
    }
    // One-time removal of the legacy on-disk thumbnail cache (RAM-only now).
    storyboard::service::cleanup_legacy_cache();
    // Shortcut conflicts are reported at startup (port of main.cpp qWarning).
    for conflict in keymap::conflicts(&keymap::bindings(&settings)) {
        eprintln!("vidcraft: shortcut conflict: {conflict}");
    }
    app::run(
        settings,
        cli.paths,
        fullscreen_at_startup,
        pause_at_startup,
        backend,
        forwarded_paths,
    );
}

#[cfg(test)]
mod tests {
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
        let cli = parse_args(&[
            "movie.mp4".to_string(),
            "--reset-ui".to_string(),
        ]);
        assert_eq!(cli.paths, vec!["movie.mp4".to_string()]);
        assert!(cli.reset_ui);
    }
}
