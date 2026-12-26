//! The explorer's listing: grouped, counted and filtered locally.

use sequelizer_engine::{Care, DatabaseObject, Listing, Object, ObjectKind, Schema};

fn schema(name: &str, can_create: bool) -> Schema {
    Schema {
        name: name.into(),
        owner: "app_owner".into(),
        can_create,
        busiest: None,
    }
}

fn object(schema: u32, name: &str, kind: ObjectKind) -> Object {
    Object {
        schema,
        name: name.into(),
        kind,
        detail: None,
        rows: None,
        bytes: None,
        care: None,
        extension: None,
    }
}

/// public: four tables, a view, a function; billing: invoices; reporting: empty.
fn listing() -> Listing {
    Listing::new(
        vec![
            schema("public", true),
            schema("billing", true),
            schema("reporting", false),
        ],
        vec![
            object(0, "orders", ObjectKind::Table),
            object(0, "order_summary", ObjectKind::View),
            object(0, "customers", ObjectKind::Table),
            object(0, "order_items", ObjectKind::Table),
            Object {
                care: Some(Care::Bloat { dead_percent: 21 }),
                ..object(0, "order_events", ObjectKind::Table)
            },
            Object {
                detail: Some("int4".into()),
                ..object(0, "order_total(bigint)", ObjectKind::Function)
            },
            object(1, "invoices", ObjectKind::Table),
            // An object whose schema is unknown is dropped.
            object(7, "lost", ObjectKind::Table),
        ],
    )
}

fn names<'a>(objects: impl IntoIterator<Item = &'a Object>) -> Vec<&'a str> {
    objects.into_iter().map(|o| &*o.name).collect()
}

fn at<'l>(listing: &'l Listing, found: &[usize]) -> Vec<&'l str> {
    found
        .iter()
        .map(|i| {
            listing
                .objects()
                .get(*i)
                .map_or("<out of range>", |o| &o.name)
        })
        .collect()
}

#[test]
fn objects_are_grouped_by_schema_and_kind_then_named_in_order() {
    let listing = listing();
    let public = listing.schema("public").unwrap();
    assert_eq!(
        names(listing.of(public, ObjectKind::Table)),
        ["customers", "order_events", "order_items", "orders"]
    );
    assert_eq!(
        names(listing.of(public, ObjectKind::View)),
        ["order_summary"]
    );
    assert_eq!(listing.of(public, ObjectKind::Sequence).len(), 0);
    let reporting = listing.schema("reporting").unwrap();
    assert_eq!(listing.of(reporting, ObjectKind::Table).len(), 0);
    assert!(!listing.schema_at(reporting).unwrap().can_create);
    assert_eq!(listing.objects().len(), 7);
    assert!(listing.schema("nowhere").is_none());
}

#[test]
fn one_object_is_found_by_schema_name_and_kind() {
    let listing = listing();
    let found = listing
        .get("public", "order_events", ObjectKind::Table)
        .unwrap();
    assert_eq!(found.care, Some(Care::Bloat { dead_percent: 21 }));
    let index = listing
        .position("public", "order_events", ObjectKind::Table)
        .unwrap();
    assert_eq!(&*listing.objects().get(index).unwrap().name, "order_events");
    let public = listing.schema("public").unwrap();
    assert!(listing.span(public, ObjectKind::Table).contains(&index));
    assert!(
        listing
            .get("public", "order_events", ObjectKind::View)
            .is_none()
    );
    assert!(
        listing
            .get("billing", "orders", ObjectKind::Table)
            .is_none()
    );
}

#[test]
fn a_filter_finds_this_schema_first_then_other_kinds_and_schemas() {
    let listing = listing();
    let public = listing.schema("public").unwrap();
    let found = listing.find("ord", public, ObjectKind::Table, 20);
    // Names starting with the query come first, each group in name order.
    assert_eq!(
        at(&listing, &found.here),
        ["order_events", "order_items", "orders"]
    );
    assert_eq!(
        at(&listing, &found.elsewhere),
        ["order_summary", "order_total(bigint)"]
    );
}

#[test]
fn a_filter_ignores_case_and_ranks_starts_before_middles() {
    let listing = listing();
    let public = listing.schema("public").unwrap();
    let found = listing.find("  ITEMS ", public, ObjectKind::Table, 20);
    assert_eq!(at(&listing, &found.here), ["order_items"]);
    let found = listing.find("o", public, ObjectKind::Table, 20);
    // "customers" holds an o but does not start with one.
    assert_eq!(at(&listing, &found.here).last(), Some(&"customers"));
}

#[test]
fn matches_elsewhere_are_capped_with_the_same_kind_first() {
    let listing = listing();
    let billing = listing.schema("billing").unwrap();
    let found = listing.find("ord", billing, ObjectKind::Table, 2);
    assert_eq!(found.here.len(), 0);
    assert_eq!(found.elsewhere.len(), 2);
    assert!(
        found
            .elsewhere
            .iter()
            .all(|i| listing.objects().get(*i).unwrap().kind == ObjectKind::Table)
    );
}

#[test]
fn an_empty_filter_finds_nothing_to_list_separately() {
    let listing = listing();
    let found = listing.find("   ", 0, ObjectKind::Table, 20);
    assert!(found.here.is_empty() && found.elsewhere.is_empty());
}

#[test]
fn with_no_match_the_closest_name_is_offered_if_it_is_close() {
    let listing = listing();
    let public = listing.schema("public").unwrap();
    assert_eq!(
        listing
            .find("invoice_lines", public, ObjectKind::Table, 20)
            .here
            .len(),
        0
    );
    let closest = listing
        .objects()
        .get(listing.closest("invoice_lines").unwrap())
        .unwrap();
    assert_eq!(&*closest.name, "invoices");
    assert_eq!(&*listing.schema_at(closest.schema).unwrap().name, "billing");
    assert_eq!(
        at(&listing, &[listing.closest("ordrs").unwrap()]),
        ["orders"]
    );
    assert!(listing.closest("zzzzzzzzzzzz").is_none());
    assert!(listing.closest("").is_none());
}

#[test]
fn kinds_that_hold_rows_say_so() {
    assert!(ObjectKind::Table.has_rows());
    assert!(ObjectKind::MaterializedView.has_rows());
    assert!(!ObjectKind::Function.has_rows());
    assert_eq!(ObjectKind::View.singular(), "view");
}

#[test]
fn kinds_are_stored_by_a_word_and_read_back() {
    for kind in [
        ObjectKind::Table,
        ObjectKind::MaterializedView,
        ObjectKind::Function,
        ObjectKind::Type,
    ] {
        assert_eq!(ObjectKind::from_key(kind.key()), Some(kind));
    }
    assert_eq!(ObjectKind::from_key("tablespace"), None);
}

#[test]
fn the_databases_own_objects_are_kept_apart_by_kind_and_name() {
    let trigger = |name: &str| DatabaseObject {
        name: name.into(),
        kind: ObjectKind::EventTrigger,
        detail: Some("ddl_command_end".into()),
    };
    let listing = listing().with_database_objects(vec![trigger("stamp"), trigger("audit_ddl")]);
    let names: Vec<&str> = listing
        .in_database(ObjectKind::EventTrigger)
        .iter()
        .map(|o| &*o.name)
        .collect();
    assert_eq!(names, ["audit_ddl", "stamp"]);
    assert_eq!(listing.in_database(ObjectKind::Table), []);
    // The schemas' objects are untouched.
    assert_eq!(listing.objects().len(), self::listing().objects().len());
}
