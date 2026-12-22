//! Language codes: normalization, preference lists and matching.

/// Split a language list and normalize it (`vi, en` → `["vi","en"]`).
pub fn preferred_languages(text: &str) -> Vec<String> {
    let mut languages = Vec::new();
    for part in text.split([',', ';', ' ']) {
        let language = canonical_language(part);
        if !language.is_empty() && !languages.contains(&language) {
            languages.push(language);
        }
    }
    languages
}

/// Lowercase language code; common ISO-639-2 codes map to ISO-639-1.
pub fn canonical_language(code: &str) -> String {
    let code = code.trim().to_ascii_lowercase();
    let primary = code.split(['-', '_']).next().unwrap_or("");
    let short = match primary {
        "vie" => "vi",
        "eng" => "en",
        "jpn" => "ja",
        "kor" => "ko",
        "chi" | "zho" => "zh",
        "fra" | "fre" => "fr",
        "deu" | "ger" => "de",
        "spa" => "es",
        "por" => "pt",
        "rus" => "ru",
        "tha" => "th",
        "ind" => "id",
        other => other,
    };
    short.to_string()
}

/// Whether a track language matches one of the preferred languages.
pub fn language_matches(track: Option<&str>, preferred: &[String]) -> bool {
    let Some(track) = track else {
        return false;
    };
    let track = canonical_language(track);
    preferred.contains(&track)
}
