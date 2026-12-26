// SPDX-License-Identifier: MIT OR Apache-2.0

use unicode_script::Script;

use super::Fallback;

/// A platform-specific font fallback list, for `MacOS`.
#[derive(Debug)]
pub struct PlatformFallback;

impl Fallback for PlatformFallback {
    fn common_fallback(&self) -> &'static [&'static str] {
        common_fallback()
    }

    fn forbidden_fallback(&self) -> &'static [&'static str] {
        forbidden_fallback()
    }

    fn script_fallback(
        &self,
        script: unicode_script::Script,
        locale: &str,
    ) -> &'static [&'static str] {
        script_fallback(script, locale)
    }
}

// Fallbacks to use after any script specific fallbacks
fn common_fallback() -> &'static [&'static str] {
    &[
        ".SF NS",
        // RENDRIX: before Menlo, whose monochrome hearts and suns hid the emoji.
        "Apple Color Emoji",
        "Menlo",
        "Geneva",
        "Arial Unicode MS",
    ]
}

// Fallbacks to never use
fn forbidden_fallback() -> &'static [&'static str] {
    &[".LastResort"]
}

fn han_unification(locale: &str) -> &'static [&'static str] {
    // RENDRIX: macOS reports locales as `ja-JP` and `zh-Hant-TW`, and current versions keep PingFang
    // in a private format outside the font directories, so each list ends in a family that exists.
    let has = |part: &str| locale.split(['-', '_']).any(|p| p.eq_ignore_ascii_case(part));
    if has("ja") {
        &["Hiragino Sans"]
    } else if has("ko") {
        &["Apple SD Gothic Neo"]
    } else if has("zh") && has("HK") {
        &["PingFang HK", "Heiti TC"]
    } else if has("zh") && (has("TW") || has("Hant")) {
        &["PingFang TC", "Heiti TC"]
    } else {
        // Simplified Chinese is the default
        &["PingFang SC", "Hiragino Sans GB", "Heiti SC"]
    }
}

// Fallbacks to use per script
fn script_fallback(script: Script, locale: &str) -> &'static [&'static str] {
    //TODO: abstract style (sans/serif/monospaced)
    //TODO: pull more data from about:config font.name-list.sans-serif in Firefox
    match script {
        Script::Adlam => &["Noto Sans Adlam"],
        Script::Arabic => &["Geeza Pro"],
        Script::Armenian => &["Noto Sans Armenian"],
        Script::Bengali => &["Bangla Sangam MN"],
        Script::Buhid => &["Noto Sans Buhid"],
        Script::Canadian_Aboriginal => &["Euphemia UCAS"],
        Script::Chakma => &["Noto Sans Chakma"],
        Script::Devanagari => &["Devanagari Sangam MN"],
        Script::Ethiopic => &["Kefa", "Kefa III"],
        Script::Gothic => &["Noto Sans Gothic"],
        Script::Grantha => &["Grantha Sangam MN"],
        Script::Gujarati => &["Gujarati Sangam MN"],
        Script::Gurmukhi => &["Gurmukhi Sangam MN"],
        Script::Han => han_unification(locale),
        Script::Hangul => han_unification("ko"),
        Script::Hanunoo => &["Noto Sans Hanunoo"],
        Script::Hebrew => &["Arial"],
        Script::Hiragana => han_unification("ja"),
        Script::Javanese => &["Noto Sans Javanese"],
        Script::Kannada => &["Noto Sans Kannada"],
        Script::Katakana => han_unification("ja"),
        Script::Khmer => &["Khmer Sangam MN"],
        Script::Lao => &["Lao Sangam MN"],
        Script::Malayalam => &["Malayalam Sangam MN"],
        Script::Mongolian => &["Noto Sans Mongolian"],
        Script::Myanmar => &["Noto Sans Myanmar"],
        Script::Oriya => &["Noto Sans Oriya"],
        Script::Sinhala => &["Sinhala Sangam MN"],
        Script::Syriac => &["Noto Sans Syriac"],
        Script::Tagalog => &["Noto Sans Tagalog"],
        Script::Tagbanwa => &["Noto Sans Tagbanwa"],
        Script::Tai_Le => &["Noto Sans Tai Le"],
        Script::Tai_Tham => &["Noto Sans Tai Tham"],
        Script::Tai_Viet => &["Noto Sans Tai Viet"],
        Script::Tamil => &["InaiMathi"],
        Script::Telugu => &["Telugu Sangam MN"],
        Script::Thaana => &["Noto Sans Thaana"],
        Script::Thai => &["Ayuthaya"],
        Script::Tibetan => &["Kailasa"],
        Script::Tifinagh => &["Noto Sans Tifinagh"],
        Script::Vai => &["Noto Sans Vai"],
        //TODO: Use han_unification?
        Script::Yi => &["Noto Sans Yi", "PingFang SC"],
        _ => &[],
    }
}
