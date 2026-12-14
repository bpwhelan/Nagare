pub(crate) fn normalize_language_tag(value: &str) -> String {
    value
        .trim()
        .to_ascii_lowercase()
        .replace('_', "-")
        .chars()
        .filter(|character| character.is_ascii_alphanumeric() || *character == '-')
        .collect()
}

pub(crate) fn language_alias_group(language: &str) -> Option<&'static [&'static str]> {
    match language {
        "ja" | "jp" | "jpn" | "japanese" => Some(&["ja", "jp", "jpn", "japanese"]),
        "en" | "eng" | "english" => Some(&["en", "eng", "english"]),
        "es" | "spa" | "spanish" => Some(&["es", "spa", "spanish"]),
        "de" | "ger" | "deu" | "german" => Some(&["de", "ger", "deu", "german"]),
        "fr" | "fre" | "fra" | "french" => Some(&["fr", "fre", "fra", "french"]),
        "it" | "ita" | "italian" => Some(&["it", "ita", "italian"]),
        "pt" | "por" | "portuguese" => Some(&["pt", "por", "portuguese"]),
        "zh" | "zho" | "chi" | "chinese" => Some(&["zh", "zho", "chi", "chinese"]),
        "ko" | "kor" | "korean" => Some(&["ko", "kor", "korean"]),
        "ru" | "rus" | "russian" => Some(&["ru", "rus", "russian"]),
        "ar" | "ara" | "arabic" => Some(&["ar", "ara", "arabic"]),
        "tr" | "tur" | "turkish" => Some(&["tr", "tur", "turkish"]),
        "pl" | "pol" | "polish" => Some(&["pl", "pol", "polish"]),
        "nl" | "dut" | "nld" | "dutch" => Some(&["nl", "dut", "nld", "dutch"]),
        "sv" | "swe" | "swedish" => Some(&["sv", "swe", "swedish"]),
        "no" | "nor" | "norwegian" => Some(&["no", "nor", "norwegian"]),
        "da" | "dan" | "danish" => Some(&["da", "dan", "danish"]),
        "fi" | "fin" | "finnish" => Some(&["fi", "fin", "finnish"]),
        "cs" | "cze" | "ces" | "czech" => Some(&["cs", "cze", "ces", "czech"]),
        "el" | "gre" | "ell" | "greek" => Some(&["el", "gre", "ell", "greek"]),
        "ro" | "rum" | "ron" | "romanian" => Some(&["ro", "rum", "ron", "romanian"]),
        "hu" | "hun" | "hungarian" => Some(&["hu", "hun", "hungarian"]),
        "vi" | "vie" | "vietnamese" => Some(&["vi", "vie", "vietnamese"]),
        "th" | "tha" | "thai" => Some(&["th", "tha", "thai"]),
        "id" | "ind" | "indonesian" => Some(&["id", "ind", "indonesian"]),
        _ => None,
    }
}

pub(crate) fn language_matches(language: Option<&str>, target_lang: &str) -> bool {
    let Some(language) = language else {
        return false;
    };

    let normalized_language = normalize_language_tag(language);
    let normalized_target = normalize_language_tag(target_lang);
    if normalized_language.is_empty() || normalized_target.is_empty() {
        return false;
    }

    if normalized_language == normalized_target {
        return true;
    }

    let language_base = normalized_language
        .split('-')
        .next()
        .unwrap_or(normalized_language.as_str());
    let target_base = normalized_target
        .split('-')
        .next()
        .unwrap_or(normalized_target.as_str());
    if language_base == target_base {
        return true;
    }

    language_alias_group(language_base)
        .zip(language_alias_group(target_base))
        .map(|(left, right)| left == right)
        .unwrap_or(false)
}

/// Media tracks tagged as undetermined count as the configured target language.
pub(crate) fn language_matches_target(language: Option<&str>, target: &str) -> bool {
    if language.is_some_and(|tag| tag.trim().eq_ignore_ascii_case("und")) {
        return !normalize_language_tag(target).is_empty();
    }
    language_matches(language, target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undetermined_tracks_follow_the_configured_target_only() {
        for target in ["jpn", "fra"] {
            assert!(language_matches_target(Some(" UND "), target));
            assert!(!language_matches_target(Some("eng"), target));
            assert!(!language_matches_target(None, target));
            assert!(!language_matches_target(Some(""), target));
        }
        assert!(!language_matches_target(Some("und"), ""));
        assert!(!language_matches(Some("und"), "eng"));
    }
}
