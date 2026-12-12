//! Stock: what the shelf holds, why it changed, and the invariant that ties the two.
//!
//! The running total on the item and the movement history beside it are two ways of
//! saying the same thing, so nearly every test here ends by checking they still agree.

use realinvoice_core::{
    seed, CoreError, Db, DiscountType, ItemFilter, MovementType, NewCreditNote, NewCreditNoteLine,
    NewInvoice, NewInvoiceLine, NewItem, NewPurchase, NewPurchaseLine, NewStockAdjustment,
};

fn seeded_db() -> Db {
    let mut db = Db::open_in_memory().expect("open in-memory db");
    seed::seed_demo_data(&mut db).expect("seed");
    db
}

fn item(db: &Db, code: &str) -> realinvoice_core::Item {
    db.search_item(code).unwrap().into_iter().next().unwrap_or_else(|| panic!("no item {code}"))
}

fn customer(db: &Db, mobile: &str) -> realinvoice_core::Customer {
    db.search_customer(mobile).unwrap().unwrap_or_else(|| panic!("no customer {mobile}"))
}

fn stock(db: &Db, code: &str) -> f64 {
    item(db, code).stock_quantity.expect("a tracked item carries a count")
}

/// The invariant the whole design rests on: the number on the item is the sum of its
/// history. Any test that moves stock should be able to call this and still pass.
fn assert_total_matches_history(db: &Db, code: &str) {
    let item = item(db, code);
    let ledger = db.stock_ledger(item.id).unwrap();
    let summed: f64 = ledger.iter().map(|e| e.movement.quantity_change).sum();
    let stored = item.stock_quantity.unwrap_or(0.0);
    assert!(
        (stored - summed).abs() < 1e-6,
        "{} says {stored} but its {} movements add up to {summed}",
        item.item_code,
        ledger.len()
    );
    if let Some(last) = ledger.last() {
        assert!(
            (last.balance - stored).abs() < 1e-6,
            "the ledger's last running balance ({}) is not the item's count ({stored})",
            last.balance
        );
    }
}

fn stock_one(db: &mut Db, code: &str, qty: f64) {
    let id = item(db, code).id;
    db.record_purchase(&NewPurchase {
        supplier_name: "Opening stock".into(),
        date: Some("2026-09-01".into()),
        invoice_ref: None,
        lines: vec![NewPurchaseLine { item_id: id, quantity: qty, cost_price: 100.0 }],
        created_by_user_id: None,
    })
    .expect("record purchase");
}

/// Sets a reorder point on a seeded item, leaving everything else about it alone.
///
/// The seed deliberately ships none, so every test that cares about low stock says what
/// it means here rather than inheriting a number from somewhere else.
fn set_threshold(db: &mut Db, code: &str, threshold: Option<f64>) {
    let existing = item(db, code);
    db.upsert_item(&NewItem {
        item_code: existing.item_code.clone(),
        description: existing.description.clone(),
        rate: existing.rate,
        tax_rate: existing.tax_rate,
        uom: existing.uom.clone(),
        custom: false,
        is_stock_tracked: existing.is_stock_tracked,
        low_stock_threshold: threshold,
        barcode: None,
        hsn_sac: None,
    })
    .expect("set threshold");
}

fn sell(db: &mut Db, code: &str, qty: f64) -> realinvoice_core::Invoice {
    let buyer = customer(db, "9840012345");
    let id = item(db, code).id;
    db.create_invoice(&NewInvoice {
        customer_id: buyer.id,
        date: Some("2026-09-15".into()),
        payment_type: "cash".into(),
        created_by_user_id: None,
        lines: vec![NewInvoiceLine {
            item_id: id,
            qty,
            rate: None,
            tax_rate: None,
            discount_type: DiscountType::None,
            discount_value: 0.0,
        }],
        invoice_discount_type: DiscountType::None,
        invoice_discount_value: 0.0,
    })
    .expect("create invoice")
}

/* ------------------------------------------------------------------ the basics */

#[test]
fn a_purchase_puts_stock_on_the_shelf_and_says_why() {
    let mut db = seeded_db();
    assert_eq!(stock(&db, "CEM-OPC-53"), 0.0, "a fresh install has not been told what it holds");

    stock_one(&mut db, "CEM-OPC-53", 100.0);

    assert_eq!(stock(&db, "CEM-OPC-53"), 100.0);
    let ledger = db.stock_ledger(item(&db, "CEM-OPC-53").id).unwrap();
    assert_eq!(ledger.len(), 1);
    assert_eq!(ledger[0].movement.movement_type, MovementType::Purchase);
    assert_eq!(ledger[0].movement.quantity_change, 100.0);
    assert_eq!(ledger[0].balance, 100.0);
    assert_total_matches_history(&db, "CEM-OPC-53");
}

#[test]
fn a_sale_takes_stock_off_the_shelf() {
    let mut db = seeded_db();
    stock_one(&mut db, "CEM-OPC-53", 100.0);

    let invoice = sell(&mut db, "CEM-OPC-53", 40.0);

    assert_eq!(stock(&db, "CEM-OPC-53"), 60.0);
    let ledger = db.stock_ledger(item(&db, "CEM-OPC-53").id).unwrap();
    let sale = ledger.last().unwrap();
    assert_eq!(sale.movement.movement_type, MovementType::Sale);
    assert_eq!(sale.movement.quantity_change, -40.0, "a sale is stored negative");
    assert_eq!(sale.movement.reference_id, Some(invoice.id));
    assert_eq!(
        sale.reference_label.as_deref(),
        Some(invoice.invoice_no.as_str()),
        "the history names the document, not its row id"
    );
    assert_total_matches_history(&db, "CEM-OPC-53");
}

#[test]
fn a_credit_note_puts_the_returned_goods_back() {
    let mut db = seeded_db();
    stock_one(&mut db, "CEM-OPC-53", 100.0);
    let invoice = sell(&mut db, "CEM-OPC-53", 40.0);
    assert_eq!(stock(&db, "CEM-OPC-53"), 60.0);

    let line = db.creditable_lines(invoice.id).unwrap().into_iter().next().unwrap();
    let note = db
        .create_credit_note(&NewCreditNote {
            original_invoice_id: invoice.id,
            date: Some("2026-09-16".into()),
            reason: "Ten bags returned, damp".into(),
            created_by_user_id: None,
            lines: vec![NewCreditNoteLine { invoice_line_id: line.invoice_line_id, qty: 10.0 }],
        })
        .expect("credit note");

    assert_eq!(stock(&db, "CEM-OPC-53"), 70.0, "ten came back");
    let ledger = db.stock_ledger(item(&db, "CEM-OPC-53").id).unwrap();
    let ret = ledger.last().unwrap();
    assert_eq!(ret.movement.movement_type, MovementType::CreditReturn);
    assert_eq!(ret.movement.quantity_change, 10.0);
    assert_eq!(ret.movement.reference_id, Some(note.id));
    assert_eq!(ret.reference_label.as_deref(), Some(note.credit_note_no.as_str()));
    assert_total_matches_history(&db, "CEM-OPC-53");
}

#[test]
fn the_restore_happens_when_the_note_is_issued_not_as_a_second_step() {
    // The whole point of doing it inside `create_credit_note`: there is no other call.
    let mut db = seeded_db();
    stock_one(&mut db, "TMT-12MM", 50.0);
    let invoice = sell(&mut db, "TMT-12MM", 20.0);
    let line = db.creditable_lines(invoice.id).unwrap().into_iter().next().unwrap();

    let before = stock(&db, "TMT-12MM");
    db.create_credit_note(&NewCreditNote {
        original_invoice_id: invoice.id,
        date: None,
        reason: "Bent on delivery".into(),
        created_by_user_id: None,
        lines: vec![NewCreditNoteLine { invoice_line_id: line.invoice_line_id, qty: 20.0 }],
    })
    .unwrap();

    assert_eq!(stock(&db, "TMT-12MM"), before + 20.0);
    assert_eq!(stock(&db, "TMT-12MM"), 50.0, "back where it started");
}

/* ------------------------------------------------- what is and is not tracked */

#[test]
fn an_untracked_item_never_moves_stock() {
    let mut db = seeded_db();
    let licence = item(&db, "ABCOS-ENT-LIC");
    assert!(!licence.is_stock_tracked, "a licence has no shelf");
    assert_eq!(licence.stock_quantity, None, "and no count, which is not a count of zero");

    sell(&mut db, "ABCOS-ENT-LIC", 3.0);

    assert_eq!(item(&db, "ABCOS-ENT-LIC").stock_quantity, None);
    assert!(db.stock_ledger(licence.id).unwrap().is_empty(), "nothing to explain");
}

#[test]
fn a_custom_item_is_never_tracked_however_it_is_asked_for() {
    let mut db = seeded_db();

    // Through the one-off path.
    let one_off = db.create_custom_item("Delivery to site", 500.0, 18.0, "NOS").unwrap();
    assert!(!one_off.is_stock_tracked);

    // And asked for directly, with the flag on. A one-off item is created per bill and
    // never restocked, so tracking it would strand it at −1 for ever.
    let forced = db
        .upsert_item(&NewItem {
            item_code: one_off.item_code.clone(),
            description: one_off.description.clone(),
            rate: 500.0,
            tax_rate: 18.0,
            uom: "NOS".into(),
            custom: true,
            is_stock_tracked: true,
            low_stock_threshold: Some(5.0),
            barcode: None,
            hsn_sac: None,
        })
        .unwrap();
    assert!(!forced.is_stock_tracked, "custom overrules the flag");
    assert_eq!(forced.stock_quantity, None);
    assert_eq!(forced.low_stock_threshold, None, "and a reorder point that could never fire");
}

#[test]
fn opting_an_item_in_gives_it_a_count_and_opting_out_and_back_keeps_it() {
    let mut db = seeded_db();
    let paint = item(&db, "PAINT-WH-20");
    stock_one(&mut db, "PAINT-WH-20", 12.0);

    let off = |db: &mut Db, tracked: bool| {
        db.upsert_item(&NewItem {
            item_code: "PAINT-WH-20".into(),
            description: paint.description.clone(),
            rate: paint.rate,
            tax_rate: paint.tax_rate,
            uom: paint.uom.clone(),
            custom: false,
            is_stock_tracked: tracked,
            low_stock_threshold: if tracked { Some(10.0) } else { None },
            barcode: None,
            hsn_sac: None,
        })
        .unwrap()
    };

    // Turning tracking off does not erase the count. A quantity only ever moves through a
    // movement that explains it, and a toggle is not a movement — clearing it here would
    // lose a real count to a mis-click and leave the history saying 12 while the item said
    // nothing.
    let untracked = off(&mut db, false);
    assert_eq!(untracked.stock_quantity, Some(12.0));
    assert!(!untracked.tracks_stock(), "though nothing reads it while tracking is off");
    assert!(!untracked.is_low_stock());

    let back = off(&mut db, true);
    assert_eq!(back.stock_quantity, Some(12.0), "the twelve cans did not evaporate");
    assert_total_matches_history(&db, "PAINT-WH-20");
}

/* ------------------------------------------------------ overselling is a warning */

#[test]
fn billing_more_than_is_counted_warns_but_does_not_refuse() {
    let mut db = seeded_db();
    stock_one(&mut db, "PVC-PIPE-4", 5.0);
    let pipe = item(&db, "PVC-PIPE-4");

    let warnings = db.check_stock(&[(pipe.id, 8.0)]).unwrap();
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].available, 5.0);
    assert_eq!(warnings[0].requested, 8.0);
    assert_eq!(warnings[0].item_code, "PVC-PIPE-4");

    // And the sale still goes through, because a shop sells what is on the shelf, not
    // what the database believes is on the shelf.
    sell(&mut db, "PVC-PIPE-4", 8.0);

    assert_eq!(stock(&db, "PVC-PIPE-4"), -3.0, "negative is the honest answer, not an error");
    assert_total_matches_history(&db, "PVC-PIPE-4");
}

#[test]
fn selling_exactly_what_is_there_does_not_warn() {
    let mut db = seeded_db();
    stock_one(&mut db, "PVC-PIPE-4", 5.0);
    let pipe = item(&db, "PVC-PIPE-4");

    assert!(db.check_stock(&[(pipe.id, 5.0)]).unwrap().is_empty());
    assert!(db.check_stock(&[(pipe.id, 4.9)]).unwrap().is_empty());
    assert_eq!(db.check_stock(&[(pipe.id, 5.1)]).unwrap().len(), 1);
}

#[test]
fn an_untracked_item_is_never_warned_about() {
    let db = seeded_db();
    let licence = item(&db, "ABCOS-ENT-LIC");
    assert!(
        db.check_stock(&[(licence.id, 9999.0)]).unwrap().is_empty(),
        "you cannot run out of something nobody counts"
    );
}

/* ---------------------------------------------------------------- adjustments */

#[test]
fn an_adjustment_takes_a_counted_figure_and_works_out_the_difference() {
    let mut db = seeded_db();
    stock_one(&mut db, "CEM-OPC-53", 40.0);
    let cement = item(&db, "CEM-OPC-53");

    // Somebody counts the storeroom and finds 37, not 40.
    let movement = db
        .adjust_stock(&NewStockAdjustment {
            item_id: cement.id,
            counted_quantity: 37.0,
            reason: "Three bags split in the rain".into(),
            created_by_user_id: None,
        })
        .expect("adjust");

    assert_eq!(movement.movement_type, MovementType::Adjustment);
    assert_eq!(movement.quantity_change, -3.0, "the delta is worked out, not asked for");
    assert_eq!(movement.reference_id, None, "an adjustment has no document behind it");
    assert_eq!(movement.notes.as_deref(), Some("Three bags split in the rain"));
    assert_eq!(stock(&db, "CEM-OPC-53"), 37.0);
    assert_total_matches_history(&db, "CEM-OPC-53");
}

#[test]
fn an_adjustment_without_a_reason_is_refused() {
    let mut db = seeded_db();
    stock_one(&mut db, "CEM-OPC-53", 40.0);
    let cement = item(&db, "CEM-OPC-53");

    for blank in ["", "   ", "\t"] {
        let err = db
            .adjust_stock(&NewStockAdjustment {
                item_id: cement.id,
                counted_quantity: 37.0,
                reason: blank.into(),
                created_by_user_id: None,
            })
            .unwrap_err();
        assert!(matches!(err, CoreError::Invalid(_)), "got {err:?}");
    }

    assert_eq!(stock(&db, "CEM-OPC-53"), 40.0, "and nothing moved");
}

#[test]
fn an_adjustment_that_changes_nothing_is_refused() {
    let mut db = seeded_db();
    stock_one(&mut db, "CEM-OPC-53", 40.0);
    let cement = item(&db, "CEM-OPC-53");

    let err = db
        .adjust_stock(&NewStockAdjustment {
            item_id: cement.id,
            counted_quantity: 40.0,
            reason: "Counted".into(),
            created_by_user_id: None,
        })
        .unwrap_err();
    assert!(matches!(err, CoreError::Invalid(_)));
    assert!(
        db.stock_ledger(cement.id).unwrap().len() == 1,
        "a no-op adjustment should not litter the history"
    );
}

#[test]
fn an_untracked_item_cannot_be_adjusted() {
    let mut db = seeded_db();
    let licence = item(&db, "ABCOS-ENT-LIC");

    let err = db
        .adjust_stock(&NewStockAdjustment {
            item_id: licence.id,
            counted_quantity: 5.0,
            reason: "Counted".into(),
            created_by_user_id: None,
        })
        .unwrap_err();
    assert!(matches!(err, CoreError::Invalid(_)), "there is no count to correct");
}

/* ----------------------------------------------------------------- low stock */

#[test]
fn an_item_is_low_at_or_below_its_threshold_and_not_above_it() {
    let mut db = seeded_db();
    set_threshold(&mut db, "CEM-OPC-53", Some(40.0));
    stock_one(&mut db, "CEM-OPC-53", 41.0);
    assert!(!item(&db, "CEM-OPC-53").is_low_stock(), "one above is not low");

    let cement = item(&db, "CEM-OPC-53").id;
    db.adjust_stock(&NewStockAdjustment {
        item_id: cement,
        counted_quantity: 40.0,
        reason: "Counted".into(),
        created_by_user_id: None,
    })
    .unwrap();
    assert!(item(&db, "CEM-OPC-53").is_low_stock(), "at the threshold is low");
}

#[test]
fn the_low_stock_view_shows_only_what_needs_reordering_worst_first() {
    let mut db = seeded_db();
    set_threshold(&mut db, "CEM-OPC-53", Some(40.0));
    set_threshold(&mut db, "TMT-12MM", Some(50.0));
    set_threshold(&mut db, "PVC-PIPE-4", Some(25.0));
    stock_one(&mut db, "CEM-OPC-53", 100.0); // 60 clear — fine
    stock_one(&mut db, "TMT-12MM", 10.0); // 40 short
    stock_one(&mut db, "PVC-PIPE-4", 20.0); // 5 short

    let low = db.list_items(&ItemFilter { low_stock_only: true, ..Default::default() }).unwrap();
    let codes: Vec<&str> = low.iter().map(|i| i.item_code.as_str()).collect();
    assert_eq!(codes, vec!["TMT-12MM", "PVC-PIPE-4"], "the emptiest shelf comes first");
    assert_eq!(db.count_low_stock().unwrap(), 2);

    // The full list still holds everything, so the filter is a view and not a deletion.
    let all = db.list_items(&ItemFilter::default()).unwrap();
    assert!(all.len() > low.len());
}

#[test]
fn an_item_with_no_threshold_is_never_low_however_empty_it_is() {
    let mut db = seeded_db();
    let sand = item(&db, "SAND-M-UNIT");
    db.upsert_item(&NewItem {
        item_code: "SAND-M-UNIT".into(),
        description: sand.description.clone(),
        rate: sand.rate,
        tax_rate: sand.tax_rate,
        uom: sand.uom.clone(),
        custom: false,
        is_stock_tracked: true,
        low_stock_threshold: None,
        barcode: None,
        hsn_sac: None,
    })
    .unwrap();

    assert!(!item(&db, "SAND-M-UNIT").is_low_stock());
    let low = db.list_items(&ItemFilter { low_stock_only: true, ..Default::default() }).unwrap();
    assert!(
        !low.iter().any(|i| i.item_code == "SAND-M-UNIT"),
        "no reorder point means do not tell me, not tell me at zero"
    );
}

#[test]
fn the_low_stock_filter_still_honours_the_search_box() {
    let mut db = seeded_db();
    set_threshold(&mut db, "TMT-12MM", Some(50.0));
    set_threshold(&mut db, "PVC-PIPE-4", Some(25.0));
    stock_one(&mut db, "TMT-12MM", 1.0);
    stock_one(&mut db, "PVC-PIPE-4", 1.0);

    let low = db
        .list_items(&ItemFilter {
            text: Some("TMT".into()),
            low_stock_only: true,
            ..Default::default()
        })
        .unwrap();
    let codes: Vec<&str> = low.iter().map(|i| i.item_code.as_str()).collect();
    assert_eq!(codes, vec!["TMT-12MM"]);
}

/* ------------------------------------------------------------------ purchases */

#[test]
fn a_purchase_records_cost_without_touching_the_selling_rate() {
    let mut db = seeded_db();
    let cement = item(&db, "CEM-OPC-53");
    let selling_rate = cement.rate;

    let detail = db
        .record_purchase(&NewPurchase {
            supplier_name: "Dalmia Distributors".into(),
            date: Some("2026-09-02".into()),
            invoice_ref: Some("DD/2026/8841".into()),
            lines: vec![NewPurchaseLine { item_id: cement.id, quantity: 200.0, cost_price: 325.0 }],
            created_by_user_id: None,
        })
        .unwrap();

    assert_eq!(detail.purchase.total_amount, 65_000.0);
    assert_eq!(detail.lines[0].cost_price, 325.0);
    assert_eq!(
        item(&db, "CEM-OPC-53").rate,
        selling_rate,
        "a supplier's invoice must never re-price the shop's catalogue"
    );
}

#[test]
fn a_purchase_needs_a_supplier_and_at_least_one_line() {
    let mut db = seeded_db();
    let cement = item(&db, "CEM-OPC-53").id;

    let blank_supplier = db.record_purchase(&NewPurchase {
        supplier_name: "  ".into(),
        date: None,
        invoice_ref: None,
        lines: vec![NewPurchaseLine { item_id: cement, quantity: 1.0, cost_price: 1.0 }],
        created_by_user_id: None,
    });
    assert!(matches!(blank_supplier, Err(CoreError::Invalid(_))));

    let no_lines = db.record_purchase(&NewPurchase {
        supplier_name: "Someone".into(),
        date: None,
        invoice_ref: None,
        lines: vec![],
        created_by_user_id: None,
    });
    assert!(matches!(no_lines, Err(CoreError::Invalid(_))));
}

#[test]
fn a_bad_line_leaves_no_stock_behind_it() {
    let mut db = seeded_db();
    let cement = item(&db, "CEM-OPC-53").id;
    let steel = item(&db, "TMT-12MM").id;

    // The second line is invalid. The first must not survive it.
    let err = db.record_purchase(&NewPurchase {
        supplier_name: "Half Good Supplies".into(),
        date: None,
        invoice_ref: None,
        lines: vec![
            NewPurchaseLine { item_id: cement, quantity: 50.0, cost_price: 300.0 },
            NewPurchaseLine { item_id: steel, quantity: -5.0, cost_price: 500.0 },
        ],
        created_by_user_id: None,
    });
    assert!(matches!(err, Err(CoreError::Invalid(_))));
    assert_eq!(stock(&db, "CEM-OPC-53"), 0.0, "nothing landed");
    assert_eq!(db.list_purchases(None).unwrap().len(), 0);
}

#[test]
fn a_purchase_of_an_untracked_item_is_still_recorded() {
    let mut db = seeded_db();
    let licence = item(&db, "ABCOS-ENT-LIC");

    db.record_purchase(&NewPurchase {
        supplier_name: "aBCOS".into(),
        date: None,
        invoice_ref: None,
        lines: vec![NewPurchaseLine { item_id: licence.id, quantity: 5.0, cost_price: 9000.0 }],
        created_by_user_id: None,
    })
    .unwrap();

    // Real money was spent, so the purchase exists — it simply has no shelf to land on.
    assert_eq!(db.list_purchases(None).unwrap().len(), 1);
    assert_eq!(item(&db, "ABCOS-ENT-LIC").stock_quantity, None);
    assert!(db.stock_ledger(licence.id).unwrap().is_empty());
}

/* ------------------------------------------------------- the whole way round */

#[test]
fn buy_sell_return_and_correct_still_add_up() {
    let mut db = seeded_db();
    let cement = item(&db, "CEM-OPC-53");

    stock_one(&mut db, "CEM-OPC-53", 200.0);
    let invoice = sell(&mut db, "CEM-OPC-53", 60.0);
    let line = db.creditable_lines(invoice.id).unwrap().into_iter().next().unwrap();
    db.create_credit_note(&NewCreditNote {
        original_invoice_id: invoice.id,
        date: None,
        reason: "Ten returned".into(),
        created_by_user_id: None,
        lines: vec![NewCreditNoteLine { invoice_line_id: line.invoice_line_id, qty: 10.0 }],
    })
    .unwrap();
    db.adjust_stock(&NewStockAdjustment {
        item_id: cement.id,
        counted_quantity: 148.0,
        reason: "Two bags burst".into(),
        created_by_user_id: None,
    })
    .unwrap();

    // 200 − 60 + 10 − 2 = 148
    assert_eq!(stock(&db, "CEM-OPC-53"), 148.0);
    let ledger = db.stock_ledger(cement.id).unwrap();
    let kinds: Vec<MovementType> = ledger.iter().map(|e| e.movement.movement_type).collect();
    assert_eq!(
        kinds,
        vec![
            MovementType::Purchase,
            MovementType::Sale,
            MovementType::CreditReturn,
            MovementType::Adjustment,
        ],
        "and the history says why, in order"
    );
    assert_eq!(
        ledger.iter().map(|e| e.balance).collect::<Vec<_>>(),
        vec![200.0, 140.0, 150.0, 148.0]
    );
    assert_total_matches_history(&db, "CEM-OPC-53");
}

#[test]
fn a_line_added_to_an_existing_invoice_moves_stock_too() {
    let mut db = seeded_db();
    stock_one(&mut db, "CEM-OPC-53", 100.0);
    let invoice = sell(&mut db, "CEM-OPC-53", 10.0);
    assert_eq!(stock(&db, "CEM-OPC-53"), 90.0);

    let cement = item(&db, "CEM-OPC-53").id;
    db.add_line_item(
        invoice.id,
        &NewInvoiceLine {
            item_id: cement,
            qty: 15.0,
            rate: None,
            tax_rate: None,
            discount_type: DiscountType::None,
            discount_value: 0.0,
        },
    )
    .unwrap();

    assert_eq!(stock(&db, "CEM-OPC-53"), 75.0, "the rare path counts as much as the common one");
    assert_total_matches_history(&db, "CEM-OPC-53");
}

#[test]
fn two_lines_of_the_same_item_each_leave_their_own_trace() {
    let mut db = seeded_db();
    stock_one(&mut db, "CEM-OPC-53", 100.0);
    let buyer = customer(&db, "9840012345");
    let cement = item(&db, "CEM-OPC-53").id;

    let line = |qty: f64| NewInvoiceLine {
        item_id: cement,
        qty,
        rate: None,
        tax_rate: None,
        discount_type: DiscountType::None,
        discount_value: 0.0,
    };
    db.create_invoice(&NewInvoice {
        customer_id: buyer.id,
        date: None,
        payment_type: "cash".into(),
        created_by_user_id: None,
        lines: vec![line(10.0), line(5.0)],
        invoice_discount_type: DiscountType::None,
        invoice_discount_value: 0.0,
    })
    .unwrap();

    assert_eq!(stock(&db, "CEM-OPC-53"), 85.0);
    let sales: Vec<f64> = db
        .stock_ledger(cement)
        .unwrap()
        .iter()
        .filter(|e| e.movement.movement_type == MovementType::Sale)
        .map(|e| e.movement.quantity_change)
        .collect();
    assert_eq!(sales, vec![-10.0, -5.0], "one movement per line, not one per item");
}

#[test]
fn fractional_quantities_do_not_drift() {
    let mut db = seeded_db();
    let sand = item(&db, "SAND-M-UNIT").id;
    db.record_purchase(&NewPurchase {
        supplier_name: "Quarry".into(),
        date: None,
        invoice_ref: None,
        lines: vec![NewPurchaseLine { item_id: sand, quantity: 1.0, cost_price: 4000.0 }],
        created_by_user_id: None,
    })
    .unwrap();

    for _ in 0..7 {
        sell(&mut db, "SAND-M-UNIT", 0.1);
    }

    // 1.0 − 7 × 0.1 = 0.3, and it must be exactly 0.3 or a reorder point of 0.3 never
    // fires.
    assert_eq!(stock(&db, "SAND-M-UNIT"), 0.3);
    assert_total_matches_history(&db, "SAND-M-UNIT");
}

/* ---------------------------------------------------------------------- sync */

#[test]
fn stock_movements_are_queued_for_sync_but_the_item_is_not_requeued_per_sale() {
    let mut db = seeded_db();
    stock_one(&mut db, "CEM-OPC-53", 100.0);

    let before = db.pending_sync_rows().unwrap().len();
    sell(&mut db, "CEM-OPC-53", 10.0);
    let after = db.pending_sync_rows().unwrap();

    let new_rows: Vec<&str> = after[before..].iter().map(|r| r.table_name.as_str()).collect();
    assert!(new_rows.contains(&"stock_movements"), "the movement travels: {new_rows:?}");
    assert!(
        !new_rows.contains(&"items"),
        "the item is not re-queued for its new total — the movements are the truth and a \
         stale total applied out of order is how the two come to disagree: {new_rows:?}"
    );
}

#[test]
fn a_purchase_queues_itself_before_its_lines() {
    let mut db = seeded_db();
    let cement = item(&db, "CEM-OPC-53").id;

    db.record_purchase(&NewPurchase {
        supplier_name: "Dalmia".into(),
        date: None,
        invoice_ref: None,
        lines: vec![NewPurchaseLine { item_id: cement, quantity: 10.0, cost_price: 300.0 }],
        created_by_user_id: None,
    })
    .unwrap();

    let rows = db.pending_sync_rows().unwrap();
    let purchase = rows.iter().position(|r| r.table_name == "purchases").unwrap();
    let line = rows.iter().position(|r| r.table_name == "purchase_lines").unwrap();
    assert!(purchase < line, "a line must not reach the back office before its parent");
}

/* ----------------------------------------------------------------- migration */

#[test]
fn an_existing_catalogue_comes_through_010_untracked_and_intact() {
    // The upgrade path, tested against the schema it will actually meet rather than
    // against a fresh database, where a default on a new column proves nothing.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stock.db");

    // A database at the previous stage, with a catalogue already in it.
    {
        let mut conn = rusqlite::Connection::open(&path).unwrap();
        realinvoice_core::schema::migrate_through(&mut conn, "009_ledger").unwrap();
        conn.execute(
            "INSERT INTO items (item_code, description, rate, tax_rate, uom)
             VALUES ('OLD-CEMENT', 'Cement from before', 400.0, 28.0, 'BAG')",
            [],
        )
        .unwrap();
    }

    let mut db = Db::open(&path).unwrap();
    let existing = item(&db, "OLD-CEMENT");

    // Nothing is opted in behind the shop's back. An item that was never counted is not
    // suddenly an item counted at zero and shouting to be reordered.
    assert!(!existing.is_stock_tracked);
    assert_eq!(existing.stock_quantity, None);
    assert_eq!(existing.low_stock_threshold, None);
    assert_eq!(db.count_low_stock().unwrap(), 0);
    assert_eq!(existing.rate, 400.0, "and the catalogue itself is untouched");

    // Opting it in is the shop's decision, and works from here.
    db.upsert_item(&NewItem {
        item_code: "OLD-CEMENT".into(),
        description: existing.description.clone(),
        rate: existing.rate,
        tax_rate: existing.tax_rate,
        uom: existing.uom.clone(),
        custom: false,
        is_stock_tracked: true,
        low_stock_threshold: Some(10.0),
        barcode: None,
        hsn_sac: None,
    })
    .unwrap();

    assert_eq!(item(&db, "OLD-CEMENT").stock_quantity, Some(0.0));
    assert!(item(&db, "OLD-CEMENT").is_low_stock(), "zero is at or below ten");
}
