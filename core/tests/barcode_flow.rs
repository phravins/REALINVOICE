//! Barcodes: an exact-match lookup, unique when set, and never a second item code.

use realinvoice_core::{seed, CoreError, Db, NewItem};

fn seeded_db() -> Db {
    let mut db = Db::open_in_memory().expect("open in-memory db");
    seed::seed_demo_data(&mut db).expect("seed");
    db
}

fn item(db: &Db, code: &str) -> realinvoice_core::Item {
    db.search_item(code).unwrap().into_iter().next().unwrap_or_else(|| panic!("no item {code}"))
}

fn new_item(code: &str, barcode: Option<&str>) -> NewItem {
    NewItem {
        item_code: code.into(),
        description: format!("{code} description"),
        rate: 100.0,
        tax_rate: 18.0,
        uom: "NOS".into(),
        custom: false,
        is_stock_tracked: false,
        low_stock_threshold: None,
        barcode: barcode.map(Into::into),
        hsn_sac: None,
    }
}

/* ------------------------------------------------------------------- lookup */

#[test]
fn a_scan_finds_exactly_the_item_that_carries_that_code() {
    let db = seeded_db();
    let found = db.find_item_by_barcode("8901234500024").unwrap().expect("cement");
    assert_eq!(found.item_code, "CEM-OPC-53");
    assert_eq!(found.barcode.as_deref(), Some("8901234500024"));
}

#[test]
fn a_scan_is_an_exact_match_and_never_a_near_one() {
    // A scan is not a search. The scanner read a specific code off a specific product,
    // and a near miss is the wrong product going onto somebody's bill.
    let db = seeded_db();
    for wrong in [
        "890123450002",   // a digit short
        "89012345000240", // a digit long
        "8901234500025",  // one digit different
        "08901234500024", // a leading zero somebody might "helpfully" strip
        "890123450002_",
    ] {
        assert!(db.find_item_by_barcode(wrong).unwrap().is_none(), "{wrong} should not match");
    }
}

#[test]
fn surrounding_whitespace_does_not_stop_a_scan() {
    // Some scanners append a space before the Enter. That is transport, not data.
    let db = seeded_db();
    assert!(db.find_item_by_barcode("  8901234500024 ").unwrap().is_some());
}

#[test]
fn an_empty_scan_finds_nothing_rather_than_the_first_item_without_a_barcode() {
    let db = seeded_db();
    assert!(db.find_item_by_barcode("").unwrap().is_none());
    assert!(db.find_item_by_barcode("   ").unwrap().is_none());
}

#[test]
fn an_item_with_no_barcode_is_simply_not_scannable() {
    let db = seeded_db();
    let licence = item(&db, "ABCOS-ENT-LIC");
    assert_eq!(licence.barcode, None, "a licence has nothing to print a barcode on");
    // And it is still perfectly billable by the manual search that has always existed.
    assert!(!db.search_item("ABCOS").unwrap().is_empty());
}

#[test]
fn a_one_off_item_never_carries_a_barcode() {
    let mut db = seeded_db();
    let one_off = db.create_custom_item("Delivery to site", 500.0, 18.0, "NOS").unwrap();
    assert_eq!(one_off.barcode, None);
    assert!(db.find_item_by_barcode(&one_off.item_code).unwrap().is_none());
}

/* --------------------------------------------------------------- uniqueness */

#[test]
fn two_items_cannot_share_a_barcode_and_the_error_names_the_other_one() {
    let mut db = seeded_db();
    let err = db.upsert_item(&new_item("NEW-THING", Some("8901234500024"))).unwrap_err();

    match err {
        CoreError::Invalid(message) => assert!(
            message.contains("CEM-OPC-53"),
            "the message has to say which shelf the other one is on, got: {message}"
        ),
        other => panic!("expected an Invalid, got {other:?}"),
    }

    // And nothing was written.
    assert!(db.search_item("NEW-THING").unwrap().is_empty());
}

#[test]
fn an_item_keeps_its_own_barcode_when_it_is_edited() {
    // Saving an item without changing its barcode must not read as a clash with itself.
    let mut db = seeded_db();
    let before = item(&db, "CEM-OPC-53");
    let again = db
        .upsert_item(&NewItem {
            description: "OPC 53 Grade Cement, 50kg".into(),
            ..new_item("CEM-OPC-53", before.barcode.as_deref())
        })
        .expect("re-saving an item with its own barcode");
    assert_eq!(again.barcode.as_deref(), Some("8901234500024"));
    assert_eq!(again.description, "OPC 53 Grade Cement, 50kg");
}

#[test]
fn many_items_may_have_no_barcode_at_all() {
    // The index is unique *when set*. Absent is not a value, so absence cannot collide.
    let mut db = seeded_db();
    db.upsert_item(&new_item("BLANK-1", None)).unwrap();
    db.upsert_item(&new_item("BLANK-2", None)).unwrap();
    db.upsert_item(&new_item("BLANK-3", Some("   "))).unwrap();

    for code in ["BLANK-1", "BLANK-2", "BLANK-3"] {
        assert_eq!(item(&db, code).barcode, None, "{code}");
    }
}

#[test]
fn a_barcode_can_be_moved_from_one_item_to_another_in_two_steps() {
    // Which is the honest way round: you cannot have both, and clearing the first is a
    // decision somebody makes rather than something a save does quietly.
    let mut db = seeded_db();
    let cement = item(&db, "CEM-OPC-53");

    assert!(db.upsert_item(&new_item("SUCCESSOR", Some("8901234500024"))).is_err());

    db.upsert_item(&NewItem { barcode: None, ..new_item("CEM-OPC-53", None) }).unwrap();
    assert_eq!(item(&db, "CEM-OPC-53").barcode, None);

    db.upsert_item(&new_item("SUCCESSOR", Some("8901234500024"))).expect("now it is free");
    assert_eq!(db.find_item_by_barcode("8901234500024").unwrap().unwrap().item_code, "SUCCESSOR");
    let _ = cement;
}

#[test]
fn a_barcode_can_be_cleared() {
    let mut db = seeded_db();
    db.upsert_item(&NewItem { barcode: None, ..new_item("CEM-OPC-53", None) }).unwrap();
    assert!(db.find_item_by_barcode("8901234500024").unwrap().is_none());
}

/* ---------------------------------------------------------------- threshold */

#[test]
fn the_scanner_threshold_has_a_default_and_can_be_changed() {
    let mut db = seeded_db();
    assert_eq!(db.scan_threshold_ms().unwrap(), 50, "the empty space between a scanner and a hand");

    db.set_scan_threshold_ms(80).unwrap();
    assert_eq!(db.scan_threshold_ms().unwrap(), 80);
}

#[test]
fn an_unusable_threshold_is_refused_rather_than_stored() {
    let mut db = seeded_db();
    // Below 5ms nothing would ever be detected; above 500ms ordinary typing would be.
    assert!(db.set_scan_threshold_ms(0).is_err());
    assert!(db.set_scan_threshold_ms(4).is_err());
    assert!(db.set_scan_threshold_ms(5000).is_err());
    assert_eq!(db.scan_threshold_ms().unwrap(), 50, "and the working value is untouched");
}

/* ----------------------------------------------------------------- migration */

#[test]
fn an_existing_catalogue_comes_through_013_without_barcodes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("barcodes.db");
    {
        let mut conn = rusqlite::Connection::open(&path).unwrap();
        realinvoice_core::schema::migrate_through(&mut conn, "012_report_indexes").unwrap();
        conn.execute(
            "INSERT INTO items (item_code, description, rate, tax_rate, uom)
             VALUES ('OLD-NAIL', 'Nails 2 inch', 40.0, 18.0, 'KG')",
            [],
        )
        .unwrap();
    }

    let mut db = Db::open(&path).unwrap();
    let existing = item(&db, "OLD-NAIL");
    assert_eq!(existing.barcode, None, "nothing invented for an item nobody scanned");
    assert_eq!(existing.rate, 40.0, "and the catalogue is untouched");

    // And a barcode can be attached from here.
    db.upsert_item(&NewItem {
        description: existing.description.clone(),
        rate: existing.rate,
        tax_rate: existing.tax_rate,
        uom: existing.uom.clone(),
        ..new_item("OLD-NAIL", Some("8909999000015"))
    })
    .unwrap();
    assert_eq!(db.find_item_by_barcode("8909999000015").unwrap().unwrap().item_code, "OLD-NAIL");
}

/* -------------------------------------------------------------- scanned price */

#[test]
fn a_scan_is_priced_off_the_customers_list_not_the_sticker() {
    let mut db = seeded_db();
    let wholesale = db.create_price_list("Wholesale").unwrap();
    let cement = item(&db, "CEM-OPC-53");
    let base = cement.rate;
    db.set_item_prices(
        cement.id,
        &[realinvoice_core::ItemPrice {
            item_id: cement.id,
            price_list_id: wholesale.id,
            rate: base - 30.0,
        }],
    )
    .unwrap();

    // The picker resolves the rate before the cashier ever sees it, and a scan skips the
    // picker entirely — so the scan has to resolve it too, or scanning would quietly
    // bill a wholesale customer the counter price.
    let default_list = db.default_price_list().unwrap();
    let at_counter = db.find_item_by_barcode_priced("8901234500024", default_list.id).unwrap();
    let at_counter = at_counter.expect("cement scans at the counter");
    assert_eq!(at_counter.rate, base);
    assert!(!at_counter.from_price_list, "the counter is billed the base rate");

    let for_trade = db.find_item_by_barcode_priced("8901234500024", wholesale.id).unwrap();
    let for_trade = for_trade.expect("cement scans for the trade too");
    assert_eq!(for_trade.rate, base - 30.0);
    assert!(for_trade.from_price_list, "and the trade is billed off its own list");
    assert_eq!(for_trade.item.item_code, "CEM-OPC-53");
}

#[test]
fn an_unknown_barcode_is_priced_as_nothing_at_all() {
    let db = seeded_db();
    let list = db.default_price_list().unwrap();
    // No item, so no rate — and crucially not an error. "Nothing matched" is an ordinary
    // answer the billing screen turns into an offer to create the item.
    assert!(db.find_item_by_barcode_priced("8909999999999", list.id).unwrap().is_none());
    assert!(db.find_item_by_barcode_priced("   ", list.id).unwrap().is_none());
}
