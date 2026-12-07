//! vett-api cannot depend on vett-core, so it keeps its own copy of the hidden-character
//! table; the two must agree on every code point.

#[test]
fn core_and_api_agree_on_hidden_characters() {
    let mut differ = Vec::new();
    for c in (0..=0x10_FFFF_u32).filter_map(char::from_u32) {
        if vett_core::review::is_hidden_char(c) != vett_api::text::is_hidden_char(c) {
            differ.push(format!("U+{:04X}", u32::from(c)));
        }
    }
    assert!(differ.is_empty(), "the copies differ at {differ:?}");
}

#[test]
fn core_and_api_agree_on_presentation_selectors() {
    let mut differ = Vec::new();
    for prev in (0..=0x10_FFFF_u32).filter_map(char::from_u32) {
        for c in ['\u{fe0e}', '\u{fe0f}'] {
            for next in [None, Some('\u{20e3}')] {
                let core = vett_core::review::is_hidden_at(Some(prev), c, next);
                if core != vett_api::text::is_hidden_at(Some(prev), c, next) {
                    differ.push(format!("U+{:04X} U+{:04X}", u32::from(prev), u32::from(c)));
                }
            }
        }
    }
    assert!(differ.is_empty(), "the copies differ at {differ:?}");
}
