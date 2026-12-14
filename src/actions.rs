//! Action ids, metadata table, checkable state and dispatch (port of
//! ActionIds.h + ActionMetadata in ActionRegistry.h).
//!
//! The table is the single source of truth for menus and toolbars: UI code
//! only groups by `menu_path` / `toolbar`; it never names a feature.
//! Verified defaults come from the source modules (e.g. Ctrl+O, Space,
//! F11;F11;Alt+Return, Ctrl+L, Ctrl+Left/Right, Ctrl+Shift+M).

/// Stable action descriptor (port of pv::ActionMetadata, fields trimmed to
/// what the egui UI consumes in Phase 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Action {
    pub id: &'static str,
    pub label: &'static str,
    pub shortcut: Option<&'static str>,
    pub checkable: bool,
    pub menu_path: &'static str,
    pub group: i32,
    pub order: i32,
    pub toolbar: Option<&'static str>,
}

pub const ACTIONS: &[Action] = &[
    // File
    Action { id: "file.openFile", label: "Open File...", shortcut: Some("Ctrl+O"), checkable: false, menu_path: "File", group: 0, order: 0, toolbar: Some("File") },
    Action { id: "file.openFolder", label: "Open Folder...", shortcut: None, checkable: false, menu_path: "File", group: 0, order: 1, toolbar: None },
    Action { id: "file.openUrl", label: "Open URL...", shortcut: Some("Ctrl+L"), checkable: false, menu_path: "File", group: 0, order: 2, toolbar: None },
    Action { id: "file.openRecent", label: "Open Recent", shortcut: None, checkable: false, menu_path: "File", group: 0, order: 3, toolbar: None },
    Action { id: "file.savePlaylist", label: "Save Playlist...", shortcut: None, checkable: false, menu_path: "File", group: 0, order: 4, toolbar: None },
    Action { id: "file.close", label: "Close", shortcut: None, checkable: false, menu_path: "File", group: 0, order: 5, toolbar: None },
    Action { id: "file.exit", label: "Exit", shortcut: None, checkable: false, menu_path: "File", group: 0, order: 6, toolbar: None },
    // Playback
    Action { id: "playback.playPause", label: "Play/Pause", shortcut: Some("Space"), checkable: false, menu_path: "Play", group: 0, order: 0, toolbar: Some("Playback") },
    Action { id: "playback.previous", label: "Previous", shortcut: None, checkable: false, menu_path: "Play", group: 0, order: 1, toolbar: Some("Playback") },
    Action { id: "playback.next", label: "Next", shortcut: None, checkable: false, menu_path: "Play", group: 0, order: 2, toolbar: Some("Playback") },
    Action { id: "playback.stop", label: "Stop", shortcut: None, checkable: false, menu_path: "Play", group: 0, order: 3, toolbar: Some("Playback") },
    Action { id: "playback.seekMinus10", label: "Rewind 10 s", shortcut: Some("Ctrl+Left"), checkable: false, menu_path: "Play/Seek", group: 1, order: 0, toolbar: None },
    Action { id: "playback.seekPlus10", label: "Forward 10 s", shortcut: Some("Ctrl+Right"), checkable: false, menu_path: "Play/Seek", group: 1, order: 1, toolbar: None },
    Action { id: "playback.seekBack5", label: "Back 5 s", shortcut: Some("Left"), checkable: false, menu_path: "Play/Seek", group: 2, order: 0, toolbar: None },
    Action { id: "playback.seekForward5", label: "Forward 5 s", shortcut: Some("Right"), checkable: false, menu_path: "Play/Seek", group: 2, order: 1, toolbar: None },
    Action { id: "playback.seekBack1", label: "Back 1 s", shortcut: Some("Shift+Left"), checkable: false, menu_path: "Play/Seek", group: 2, order: 2, toolbar: None },
    Action { id: "playback.seekForward1", label: "Forward 1 s", shortcut: Some("Shift+Right"), checkable: false, menu_path: "Play/Seek", group: 2, order: 3, toolbar: None },
    Action { id: "playback.seekStart", label: "Go to Start", shortcut: Some("Home"), checkable: false, menu_path: "Play/Seek", group: 2, order: 4, toolbar: None },
    Action { id: "playback.seekEnd", label: "Go to End", shortcut: Some("End"), checkable: false, menu_path: "Play/Seek", group: 2, order: 5, toolbar: None },
    Action { id: "playback.frameBack", label: "Previous Frame", shortcut: Some(","), checkable: false, menu_path: "Play/Seek", group: 2, order: 6, toolbar: None },
    Action { id: "playback.frameForward", label: "Next Frame", shortcut: Some("."), checkable: false, menu_path: "Play/Seek", group: 2, order: 7, toolbar: None },
    Action { id: "playback.chapterPrev", label: "Previous Chapter", shortcut: Some("PageUp"), checkable: false, menu_path: "Play/Seek", group: 2, order: 8, toolbar: None },
    Action { id: "playback.chapterNext", label: "Next Chapter", shortcut: Some("PageDown"), checkable: false, menu_path: "Play/Seek", group: 2, order: 9, toolbar: None },
    Action { id: "playback.abLoop", label: "Cycle A-B Loop", shortcut: Some("L"), checkable: false, menu_path: "Play/A-B Loop", group: 1, order: 3, toolbar: None },
    Action { id: "playback.speedUp", label: "Speed Up", shortcut: None, checkable: false, menu_path: "Play/Speed", group: 1, order: 0, toolbar: None },
    Action { id: "playback.speedDown", label: "Speed Down", shortcut: None, checkable: false, menu_path: "Play/Speed", group: 1, order: 1, toolbar: None },
    Action { id: "playback.speedReset", label: "Reset Speed", shortcut: None, checkable: false, menu_path: "Play/Speed", group: 1, order: 2, toolbar: None },
    Action { id: "playback.repeatOff", label: "Repeat Off", shortcut: None, checkable: true, menu_path: "Play/Repeat", group: 1, order: 0, toolbar: None },
    Action { id: "playback.repeatOne", label: "Repeat One", shortcut: None, checkable: true, menu_path: "Play/Repeat", group: 1, order: 1, toolbar: None },
    Action { id: "playback.repeatAll", label: "Repeat All", shortcut: None, checkable: true, menu_path: "Play/Repeat", group: 1, order: 2, toolbar: None },
    Action { id: "playback.shuffle", label: "Shuffle", shortcut: None, checkable: true, menu_path: "Play", group: 0, order: 4, toolbar: Some("Playback") },
    Action { id: "playback.abSetA", label: "Set A", shortcut: None, checkable: false, menu_path: "Play/A-B Loop", group: 1, order: 0, toolbar: None },
    Action { id: "playback.abSetB", label: "Set B", shortcut: None, checkable: false, menu_path: "Play/A-B Loop", group: 1, order: 1, toolbar: None },
    Action { id: "playback.abClear", label: "Clear A-B", shortcut: None, checkable: false, menu_path: "Play/A-B Loop", group: 1, order: 2, toolbar: None },
    // Video
    Action { id: "video.fullscreen", label: "Fullscreen", shortcut: Some("F;F11;Alt+Return"), checkable: true, menu_path: "Video", group: 0, order: 0, toolbar: Some("Video") },
    Action { id: "video.zoomFit", label: "Fit", shortcut: None, checkable: false, menu_path: "Video/Zoom", group: 1, order: 0, toolbar: None },
    Action { id: "video.zoomIn", label: "Zoom In", shortcut: None, checkable: false, menu_path: "Video/Zoom", group: 1, order: 1, toolbar: None },
    Action { id: "video.zoomOut", label: "Zoom Out", shortcut: None, checkable: false, menu_path: "Video/Zoom", group: 1, order: 2, toolbar: None },
    Action { id: "video.aspectAuto", label: "Auto", shortcut: None, checkable: false, menu_path: "Video/Aspect Ratio", group: 1, order: 0, toolbar: None },
    Action { id: "video.aspect16x9", label: "16:9", shortcut: None, checkable: false, menu_path: "Video/Aspect Ratio", group: 1, order: 1, toolbar: None },
    Action { id: "video.aspect4x3", label: "4:3", shortcut: None, checkable: false, menu_path: "Video/Aspect Ratio", group: 1, order: 2, toolbar: None },
    Action { id: "video.rotate0", label: "0 degrees", shortcut: None, checkable: false, menu_path: "Video/Rotate", group: 1, order: 0, toolbar: None },
    Action { id: "video.rotate90", label: "90 degrees", shortcut: None, checkable: false, menu_path: "Video/Rotate", group: 1, order: 1, toolbar: None },
    Action { id: "video.panscan", label: "Panscan", shortcut: None, checkable: true, menu_path: "Video", group: 0, order: 1, toolbar: None },
    // View
    Action { id: "view.menuBar", label: "Menu Bar", shortcut: None, checkable: true, menu_path: "View", group: 0, order: 0, toolbar: None },
    Action { id: "view.showToolbars", label: "Toolbars", shortcut: None, checkable: true, menu_path: "View", group: 0, order: 1, toolbar: None },
    Action { id: "view.playlist", label: "Playlist", shortcut: None, checkable: true, menu_path: "View", group: 0, order: 3, toolbar: None },
    Action { id: "view.minimalMode", label: "Minimal Mode", shortcut: Some("Ctrl+Shift+M"), checkable: true, menu_path: "View", group: 0, order: 4, toolbar: None },
    Action { id: "view.alwaysOnTop", label: "Always on Top", shortcut: None, checkable: true, menu_path: "View", group: 0, order: 5, toolbar: None },
    // Audio
    Action { id: "audio.volumeUp", label: "Volume Up", shortcut: None, checkable: false, menu_path: "Audio", group: 0, order: 0, toolbar: None },
    Action { id: "audio.volumeDown", label: "Volume Down", shortcut: None, checkable: false, menu_path: "Audio", group: 0, order: 1, toolbar: None },
    Action { id: "audio.mute", label: "Mute", shortcut: None, checkable: true, menu_path: "Audio", group: 0, order: 2, toolbar: Some("Playback") },
    // Subtitle
    Action { id: "subtitle.toggle", label: "Toggle Subtitles", shortcut: Some("V"), checkable: true, menu_path: "Subtitle", group: 0, order: 0, toolbar: None },
    Action { id: "subtitle.next", label: "Next Subtitle Track", shortcut: Some("J"), checkable: false, menu_path: "Subtitle", group: 0, order: 1, toolbar: None },
    Action { id: "subtitle.previous", label: "Previous Subtitle Track", shortcut: Some("Shift+J"), checkable: false, menu_path: "Subtitle", group: 0, order: 2, toolbar: None },
    Action { id: "subtitle.delayMinus", label: "Delay -100 ms", shortcut: Some("Z"), checkable: false, menu_path: "Subtitle/Delay", group: 1, order: 0, toolbar: None },
    Action { id: "subtitle.delayPlus", label: "Delay +100 ms", shortcut: Some("X"), checkable: false, menu_path: "Subtitle/Delay", group: 1, order: 1, toolbar: None },
    Action { id: "subtitle.delayReset", label: "Reset Delay", shortcut: Some("Shift+Z"), checkable: false, menu_path: "Subtitle/Delay", group: 1, order: 2, toolbar: None },
    Action { id: "subtitle.fontSizeUp", label: "Increase Font Size", shortcut: Some("Ctrl+Plus"), checkable: false, menu_path: "Subtitle/Size", group: 1, order: 0, toolbar: None },
    Action { id: "subtitle.fontSizeDown", label: "Decrease Font Size", shortcut: Some("Ctrl+Minus"), checkable: false, menu_path: "Subtitle/Size", group: 1, order: 1, toolbar: None },
    Action { id: "subtitle.openFile", label: "Open Subtitle File...", shortcut: None, checkable: false, menu_path: "Subtitle", group: 0, order: 3, toolbar: None },
    // Playlist
    Action { id: "playlist.show", label: "Show Playlist", shortcut: None, checkable: false, menu_path: "Playlist", group: 0, order: 0, toolbar: None },
    Action { id: "playlist.add", label: "Add File...", shortcut: None, checkable: false, menu_path: "Playlist", group: 0, order: 1, toolbar: None },
    Action { id: "playlist.remove", label: "Remove", shortcut: None, checkable: false, menu_path: "Playlist", group: 0, order: 2, toolbar: None },
    Action { id: "playlist.clear", label: "Clear", shortcut: None, checkable: false, menu_path: "Playlist", group: 0, order: 3, toolbar: None },
    Action { id: "playlist.sort", label: "Sort", shortcut: None, checkable: false, menu_path: "Playlist", group: 0, order: 4, toolbar: None },
    // Tools / Help
    Action { id: "tools.customizeToolbar", label: "Customize Toolbar...", shortcut: None, checkable: false, menu_path: "Tools", group: 0, order: 0, toolbar: None },
    Action { id: "tools.preferences", label: "Preferences...", shortcut: None, checkable: false, menu_path: "Tools", group: 0, order: 1, toolbar: None },
    Action { id: "help.shortcuts", label: "Keyboard Shortcuts...", shortcut: None, checkable: false, menu_path: "Help", group: 0, order: 0, toolbar: None },
    Action { id: "help.about", label: "About VidCraft...", shortcut: None, checkable: false, menu_path: "Help", group: 0, order: 1, toolbar: None },
];

/// Look up a stable action id.
pub fn metadata(id: &str) -> Option<&'static Action> {
    ACTIONS.iter().find(|a| a.id == id)
}

/// Actions whose menu path starts with the given top-level menu name,
/// ordered by (group, order).
pub fn menu_actions(menu_path: &str) -> Vec<&'static Action> {
    let prefix = format!("{menu_path}/");
    let mut out: Vec<&'static Action> = ACTIONS
        .iter()
        .filter(|a| a.menu_path == menu_path || a.menu_path.starts_with(&prefix))
        .collect();
    out.sort_by_key(|a| (a.group, a.order));
    out
}

/// Names of the toolbars assigned in the metadata table.
pub fn toolbar_names() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = ACTIONS.iter().filter_map(|action| action.toolbar).collect();
    names.sort_unstable();
    names.dedup();
    names
}

/// Actions assigned to a toolbar, ordered by (group, order).
pub fn toolbar_actions(toolbar: &str) -> Vec<&'static Action> {
    let mut out: Vec<&'static Action> = ACTIONS
        .iter()
        .filter(|a| a.toolbar == Some(toolbar))
        .collect();
    out.sort_by_key(|a| (a.group, a.order));
    out
}

/// Exclusive repeat mode (port of the repeatOff/One/All action group).
/// The enum lives in `playlist::order` so playback logic and the UI share it.
pub use crate::playlist::order::RepeatMode;

/// Authoritative state for checkable actions (single source of truth).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckableState {
    pub fullscreen: bool,
    pub panscan: bool,
    pub repeat: RepeatMode,
    pub shuffle: bool,
    pub menu_bar: bool,
    pub toolbars: bool,
    pub playlist: bool,
    pub minimal_mode: bool,
    pub always_on_top: bool,
    pub mute: bool,
    /// Subtitle visibility and the tracks/labels of the loaded file.
    pub subtitle_visible: bool,
    pub subtitle_tracks: Vec<(i64, String)>,
    pub subtitle_sid: Option<i64>,
    pub subtitle_delay_ms: i64,
    pub subtitle_encoding: String,
    /// Commands triggered since the last drain (non-checkable actions).
    commands: Vec<String>,
}

impl CheckableState {
    pub fn new() -> Self {
        Self {
            fullscreen: false,
            panscan: false,
            repeat: RepeatMode::Off,
            shuffle: false,
            menu_bar: true,
            toolbars: true,
            playlist: false,
            minimal_mode: false,
            always_on_top: false,
            mute: false,
            subtitle_visible: true,
            subtitle_tracks: Vec::new(),
            subtitle_sid: None,
            subtitle_delay_ms: 0,
            subtitle_encoding: "auto".to_string(),
            commands: Vec::new(),
        }
    }

    /// Take the commands triggered since the last call. The app executes
    /// them once per frame, after every UI surface has run.
    pub fn take_commands(&mut self) -> Vec<String> {
        std::mem::take(&mut self.commands)
    }

    /// Queue a command (static action id or a dynamic one like `open:<path>`).
    pub fn push_command(&mut self, id: impl Into<String>) {
        self.commands.push(id.into());
    }

    pub fn get(&self, id: &str) -> Option<bool> {
        match id {
            "video.fullscreen" => Some(self.fullscreen),
            "video.panscan" => Some(self.panscan),
            "playback.repeatOff" => Some(self.repeat == RepeatMode::Off),
            "playback.repeatOne" => Some(self.repeat == RepeatMode::One),
            "playback.repeatAll" => Some(self.repeat == RepeatMode::All),
            "playback.shuffle" => Some(self.shuffle),
            "view.menuBar" => Some(self.menu_bar),
            "view.showToolbars" => Some(self.toolbars),
            "view.playlist" => Some(self.playlist),
            "view.minimalMode" => Some(self.minimal_mode),
            "view.alwaysOnTop" => Some(self.always_on_top),
            "audio.mute" => Some(self.mute),
            "subtitle.toggle" => Some(self.subtitle_visible),
            _ => None,
        }
    }

    pub fn set(&mut self, id: &str, value: bool) {
        match id {
            "video.fullscreen" => self.fullscreen = value,
            "video.panscan" => self.panscan = value,
            "playback.repeatOff" if value => self.repeat = RepeatMode::Off,
            "playback.repeatOne" if value => self.repeat = RepeatMode::One,
            "playback.repeatAll" if value => self.repeat = RepeatMode::All,
            "playback.shuffle" => self.shuffle = value,
            "view.menuBar" => self.menu_bar = value,
            "view.showToolbars" => self.toolbars = value,
            "view.playlist" => self.playlist = value,
            "view.minimalMode" => self.minimal_mode = value,
            "view.alwaysOnTop" => self.always_on_top = value,
            "audio.mute" => self.mute = value,
            "subtitle.toggle" => self.subtitle_visible = value,
            _ => {}
        }
    }
}

impl Default for CheckableState {
    fn default() -> Self {
        Self::new()
    }
}

/// Dispatch an action trigger. Checkable ids update the authoritative state;
/// command ids will be wired to the player/playlist facades in later phases.
pub fn dispatch(id: &str, state: &mut CheckableState, value: bool) {
    if state.get(id).is_some() {
        state.set(id, value);
    } else {
        state.push_command(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_metadata_exhaustive() {
        let mut ids: Vec<&str> = ACTIONS.iter().map(|a| a.id).collect();
        let total = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), total);
        for action in ACTIONS {
            assert!(metadata(action.id).is_some());
            assert!(!action.label.is_empty());
        }
    }

    #[test]
    fn menus_built_from_metadata() {
        assert!(menu_actions("File").iter().any(|a| a.id == "file.openFile"));
        assert!(menu_actions("Play/Seek").iter().any(|a| a.id == "playback.seekMinus10"));
        assert!(menu_actions("Video/Zoom").iter().any(|a| a.id == "video.zoomIn"));
        assert!(menu_actions("Nonexistent").is_empty());
        // Ordered by (group, order).
        let file = menu_actions("File");
        assert_eq!(file[0].id, "file.openFile");
    }

    #[test]
    fn toolbars_built_from_metadata() {
        assert!(toolbar_actions("Playback").iter().any(|a| a.id == "playback.playPause"));
        assert!(toolbar_actions("File").iter().any(|a| a.id == "file.openFile"));
    }

    #[test]
    fn checkable_state_and_dispatch() {
        let mut state = CheckableState::new();
        assert_eq!(state.get("video.fullscreen"), Some(false));
        dispatch("video.fullscreen", &mut state, true);
        assert_eq!(state.get("video.fullscreen"), Some(true));
        dispatch("video.panscan", &mut state, true);
        assert_eq!(state.get("video.panscan"), Some(true));
        dispatch("playback.shuffle", &mut state, true);
        assert_eq!(state.get("playback.shuffle"), Some(true));
        assert!(state.get("playback.playPause").is_none());
    }

    #[test]
    fn commands_queue_only_non_checkable_actions() {
        let mut state = CheckableState::new();
        dispatch("playback.playPause", &mut state, true);
        dispatch("video.fullscreen", &mut state, true);
        assert_eq!(state.take_commands(), ["playback.playPause"]);
        assert!(state.take_commands().is_empty());
        assert!(state.fullscreen);
    }

    #[test]
    fn repeat_group_is_exclusive() {
        let mut state = CheckableState::new();
        dispatch("playback.repeatAll", &mut state, true);
        assert_eq!(state.repeat, RepeatMode::All);
        assert_eq!(state.get("playback.repeatOff"), Some(false));
        dispatch("playback.repeatOne", &mut state, true);
        assert_eq!(state.repeat, RepeatMode::One);
        assert_eq!(state.get("playback.repeatAll"), Some(false));
    }
}
