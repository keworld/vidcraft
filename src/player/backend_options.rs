//! Low-CPU default mpv option set (port of kDefaultOptions in
//! MpvBackend.cpp). Options are set before mpv_initialize so they take
//! precedence over the user's config for the embedded-UI essentials only.

/// Default option list (port of kDefaultOptions).
pub fn default_options() -> Vec<(&'static str, &'static str)> {
    vec![
        ("config", "yes"),
        ("vo", "libmpv"),
        ("osc", "no"),
        ("input-default-bindings", "no"),
        ("input-vo-keyboard", "no"),
        ("osd-level", "0"),
        ("ytdl", "no"),
        // Never paint the album art: an audio file's cover image must not
        // take the video area from the audio visualizer.
        ("audio-display", "no"),
        // Default sync mode (rule 6).
        ("video-sync", "audio"),
        // The renderer never blocks for the frame target time
        // (MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME = 0); render.h recommends
        // this pairing so A/V sync stays correct without the blocking wait.
        ("video-timing-offset", "0"),
    ]
}

/// Option list for the given mode. headless additionally sets vo=null/ao=null
/// (headless tests only).
pub fn options_for(headless: bool) -> Vec<(&'static str, &'static str)> {
    let mut options = default_options();
    if headless {
        // vo was "libmpv" in the defaults; headless overrides it.
        options.retain(|(name, _)| *name != "vo");
        options.push(("vo", "null"));
        options.push(("ao", "null"));
    }
    options
}

#[cfg(test)]
#[path = "../tests/player/backend_options.rs"]
mod tests;
