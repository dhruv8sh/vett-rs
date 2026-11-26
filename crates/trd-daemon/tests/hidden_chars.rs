//! trd-api cannot depend on trd-core, so it keeps its own copy of the hidden-character
//! table; the two must agree on every code point.

#[test]
fn core_and_api_agree_on_hidden_characters() {
    let mut differ = Vec::new();
    for c in (0..=0x10_FFFF_u32).filter_map(char::from_u32) {
        if trd_core::review::is_hidden_char(c) != trd_api::text::is_hidden_char(c) {
            differ.push(format!("U+{:04X}", u32::from(c)));
        }
    }
    assert!(differ.is_empty(), "the copies differ at {differ:?}");
}
