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
mod tests {
    use super::*;

    #[test]
    fn default_options_match_source() {
        assert_eq!(
            default_options(),
            vec![
                ("config", "yes"),
                ("vo", "libmpv"),
                ("osc", "no"),
                ("input-default-bindings", "no"),
                ("input-vo-keyboard", "no"),
                ("osd-level", "0"),
                ("ytdl", "no"),
                ("video-sync", "audio"),
                ("video-timing-offset", "0"),
            ]
        );
    }

    #[test]
    fn headless_overrides_vo_and_adds_ao_null() {
        let options = options_for(true);
        assert!(options.contains(&("vo", "null")));
        assert!(options.contains(&("ao", "null")));
        assert!(!options.contains(&("vo", "libmpv")));
        // The other defaults are preserved.
        assert!(options.contains(&("config", "yes")));
        assert!(options.contains(&("video-sync", "audio")));
    }

    #[test]
    fn non_headless_keeps_libmpv_vo() {
        let options = options_for(false);
        assert!(options.contains(&("vo", "libmpv")));
        assert!(!options.contains(&("ao", "null")));
    }
}
