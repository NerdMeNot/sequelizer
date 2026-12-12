//! What of a streaming answer is drawn: words as they come, whole blocks
//! only once whole.

use sequelizer_context::{Writing, drawable};

#[test]
fn words_are_drawn_as_they_come() {
    assert_eq!(
        drawable("Most orders are deliv"),
        ("Most orders are deliv", None)
    );
}

#[test]
fn a_query_waits_for_its_closing_fence() {
    let text = "Here it is:\n\n```sql\nSELECT count(*)\nFROM orde";
    assert_eq!(drawable(text), ("Here it is:\n\n", Some(Writing::Code)));
    let whole = "Here it is:\n\n```sql\nSELECT 1\n```\nThat";
    assert_eq!(drawable(whole), (whole, None));
}

#[test]
fn a_table_waits_for_what_follows_it() {
    let text = "Counts:\n\n| status | n |\n|---|--:|\n| paid | 14";
    assert_eq!(drawable(text), ("Counts:\n\n", Some(Writing::Table)));
    let after = "Counts:\n\n| status | n |\n|---|--:|\n| paid | 141 |\n\nMost";
    assert_eq!(drawable(after), (after, None));
}

#[test]
fn a_fence_or_a_link_being_typed_is_held_back() {
    assert_eq!(drawable("Run this:\n``"), ("Run this:\n", None));
    assert_eq!(
        drawable("See [Open Sessions](sequelizer:adm"),
        ("See ", None)
    );
    let link = "See [Open Sessions](sequelizer:admin/sessions) now";
    assert_eq!(drawable(link), (link, None));
}
