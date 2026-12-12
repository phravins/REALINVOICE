//! Quotations: an offer, priced by the same code that prices a real bill, that does
//! nothing to stock or the ledger until somebody converts it.

use realinvoice_core::{
    seed, ConvertQuotation, CoreError, Db, DiscountType, LinePriceChoice, MovementType, NewInvoice,
    NewInvoiceLine, NewItem, NewPurchase, NewPurchaseLine, NewQuotation, QuotationFilter,
    QuoteStatus,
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
    db.search_customer(mobile).unwrap().unwrap()
}

fn line(item_id: i64, qty: f64) -> NewInvoiceLine {
    NewInvoiceLine {
        item_id,
        qty,
        rate: None,
        tax_rate: None,
        discount_type: DiscountType::None,
        discount_value: 0.0,
    }
}

fn discounted_line(item_id: i64, qty: f64, percent: f64) -> NewInvoiceLine {
    NewInvoiceLine {
        item_id,
        qty,
        rate: None,
        tax_rate: None,
        discount_type: DiscountType::Percentage,
        discount_value: percent,
    }
}

fn quote_for(customer_id: Option<i64>, lines: Vec<NewInvoiceLine>) -> NewQuotation {
    NewQuotation {
        customer_id,
        date: Some("2026-09-20".into()),
        valid_until: None,
        place_of_supply: None,
        invoice_discount_type: DiscountType::None,
        invoice_discount_value: 0.0,
        notes: None,
        created_by_user_id: None,
        lines,
    }
}

fn stock_up(db: &mut Db, code: &str, qty: f64) {
    let id = item(db, code).id;
    db.record_purchase(&NewPurchase {
        supplier_name: "Opening stock".into(),
        date: Some("2026-09-01".into()),
        invoice_ref: None,
        lines: vec![NewPurchaseLine { item_id: id, quantity: qty, cost_price: 100.0 }],
        created_by_user_id: None,
    })
    .unwrap();
}

/* --------------------------------------------- the same arithmetic as an invoice */

#[test]
fn a_quote_totals_exactly_what_the_invoice_would() {
    // The point of the whole stage. Same customer, same lines, same discounts — the quote
    // and the bill must agree to the paisa, including the GST split.
    let mut db = seeded_db();
    let buyer = customer(&db, "9840012345");
    let cement = item(&db, "CEM-OPC-53").id;
    let steel = item(&db, "TMT-12MM").id;

    let lines = vec![discounted_line(cement, 40.0, 10.0), line(steel, 12.0)];

    let quote = db
        .create_quotation(&NewQuotation {
            invoice_discount_type: DiscountType::Flat,
            invoice_discount_value: 500.0,
            ..quote_for(Some(buyer.id), lines.clone())
        })
        .expect("quotation");

    let invoice = db
        .create_invoice(&NewInvoice {
            customer_id: buyer.id,
            date: Some("2026-09-20".into()),
            payment_type: "cash".into(),
            created_by_user_id: None,
            lines,
            invoice_discount_type: DiscountType::Flat,
            invoice_discount_value: 500.0,
        })
        .expect("invoice");

    let q = &quote.quotation;
    assert_eq!(q.pre_discount_subtotal, invoice.pre_discount_subtotal);
    assert_eq!(q.discount_amount, invoice.discount_amount);
    assert_eq!(q.invoice_discount_amount, invoice.invoice_discount_amount);
    assert_eq!(q.subtotal, invoice.subtotal, "the taxable value matches");
    assert_eq!(q.cgst, invoice.cgst);
    assert_eq!(q.sgst, invoice.sgst);
    assert_eq!(q.igst, invoice.igst);
    assert_eq!(q.grand_total, invoice.grand_total);

    // And line by line, including each line's share of the bill-level discount.
    let invoice_lines = db.invoice_lines(invoice.id).unwrap();
    assert_eq!(quote.lines.len(), invoice_lines.len());
    for (quoted, billed) in quote.lines.iter().zip(&invoice_lines) {
        assert_eq!(quoted.item_id, billed.item_id);
        assert_eq!(quoted.rate, billed.rate);
        assert_eq!(quoted.line_total, billed.line_total);
        assert_eq!(quoted.discount_amount, billed.discount_amount);
        assert_eq!(quoted.invoice_discount_share, billed.invoice_discount_share);
        assert_eq!(quoted.taxable_value, billed.taxable_value);
    }
}

#[test]
fn a_quote_is_numbered_in_its_own_series() {
    let mut db = seeded_db();
    let buyer = customer(&db, "9840012345");
    let cement = item(&db, "CEM-OPC-53").id;

    let first = db.create_quotation(&quote_for(Some(buyer.id), vec![line(cement, 1.0)])).unwrap();
    let second = db.create_quotation(&quote_for(Some(buyer.id), vec![line(cement, 1.0)])).unwrap();

    assert_eq!(first.quotation.quote_no, "Q-2026-0001");
    assert_eq!(second.quotation.quote_no, "Q-2026-0002");

    // And the invoice series is untouched by them.
    let invoice = db
        .create_invoice(&NewInvoice {
            customer_id: buyer.id,
            date: Some("2026-09-20".into()),
            payment_type: "cash".into(),
            created_by_user_id: None,
            lines: vec![line(cement, 1.0)],
            invoice_discount_type: DiscountType::None,
            invoice_discount_value: 0.0,
        })
        .unwrap();
    assert_eq!(invoice.invoice_no, "RI-2026-0001");
}

/* ------------------------------------------------- a quote changes nothing yet */

#[test]
fn a_quote_moves_no_stock_and_creates_no_ledger_entry() {
    let mut db = seeded_db();
    let buyer = customer(&db, "9840012345");
    let cement_id = item(&db, "CEM-OPC-53").id;

    db.upsert_item(&NewItem {
        item_code: "CEM-OPC-53".into(),
        description: "OPC 53 Grade Cement".into(),
        rate: 410.0,
        tax_rate: 28.0,
        uom: "BAG".into(),
        custom: false,
        is_stock_tracked: true,
        low_stock_threshold: None,
        barcode: None,
        hsn_sac: None,
    })
    .unwrap();
    stock_up(&mut db, "CEM-OPC-53", 100.0);

    let before_stock = item(&db, "CEM-OPC-53").stock_quantity;
    let before_balance = db.customer_balance(buyer.id).unwrap();
    let before_movements = db.stock_ledger(cement_id).unwrap().len();

    db.create_quotation(&quote_for(Some(buyer.id), vec![line(cement_id, 40.0)])).unwrap();

    assert_eq!(item(&db, "CEM-OPC-53").stock_quantity, before_stock, "nothing left the shelf");
    assert_eq!(db.stock_ledger(cement_id).unwrap().len(), before_movements);
    assert_eq!(db.customer_balance(buyer.id).unwrap(), before_balance, "nobody owes anything");
    assert!(db.payments_for_customer(buyer.id).unwrap().is_empty());
    assert!(db.list_invoices(&Default::default()).unwrap().is_empty(), "and no invoice exists");
}

#[test]
fn a_quote_can_be_priced_before_anybody_is_named() {
    // A walk-in asking what a job would cost. Real, and worth keeping.
    let mut db = seeded_db();
    let cement = item(&db, "CEM-OPC-53").id;

    let quote = db
        .create_quotation(&quote_for(None, vec![line(cement, 10.0)]))
        .expect("a quote with no customer");

    assert_eq!(quote.quotation.customer_id, None);
    assert!(quote.customer.is_none());
    assert!(quote.quotation.grand_total > 0.0, "and it is still priced");

    // It just cannot become an invoice until somebody is named.
    let err = db
        .convert_quotation(&ConvertQuotation {
            quotation_id: quote.quotation.id,
            payment_type: "cash".into(),
            date: None,
            created_by_user_id: None,
            price_choices: vec![],
        })
        .unwrap_err();
    assert!(matches!(err, CoreError::Invalid(ref m) if m.contains("no customer")), "got {err:?}");
}

/* ------------------------------------------------------------------- editing */

#[test]
fn a_draft_can_be_reworked_and_re_totalled() {
    let mut db = seeded_db();
    let buyer = customer(&db, "9840012345");
    let cement = item(&db, "CEM-OPC-53").id;
    let steel = item(&db, "TMT-12MM").id;

    let draft = db.create_quotation(&quote_for(Some(buyer.id), vec![line(cement, 10.0)])).unwrap();
    let first_total = draft.quotation.grand_total;

    let reworked = db
        .update_quotation(
            draft.quotation.id,
            &quote_for(Some(buyer.id), vec![line(cement, 10.0), line(steel, 5.0)]),
        )
        .expect("edit the draft");

    assert_eq!(reworked.quotation.id, draft.quotation.id, "the same quote, not a new one");
    assert_eq!(reworked.quotation.quote_no, draft.quotation.quote_no, "and the same number");
    assert_eq!(reworked.lines.len(), 2);
    assert!(reworked.quotation.grand_total > first_total);

    // The old lines are gone rather than accumulated.
    let shrunk = db
        .update_quotation(draft.quotation.id, &quote_for(Some(buyer.id), vec![line(cement, 1.0)]))
        .unwrap();
    assert_eq!(shrunk.lines.len(), 1);
}

#[test]
fn only_a_draft_can_be_edited() {
    let mut db = seeded_db();
    let buyer = customer(&db, "9840012345");
    let cement = item(&db, "CEM-OPC-53").id;

    let draft = db.create_quotation(&quote_for(Some(buyer.id), vec![line(cement, 1.0)])).unwrap();
    db.set_quotation_status(draft.quotation.id, QuoteStatus::Sent).unwrap();

    let err = db
        .update_quotation(draft.quotation.id, &quote_for(Some(buyer.id), vec![line(cement, 99.0)]))
        .unwrap_err();
    assert!(matches!(err, CoreError::Invalid(_)), "got {err:?}");
}

#[test]
fn a_quotation_needs_at_least_one_line_and_positive_quantities() {
    let mut db = seeded_db();
    let buyer = customer(&db, "9840012345");
    let cement = item(&db, "CEM-OPC-53").id;

    assert!(db.create_quotation(&quote_for(Some(buyer.id), vec![])).is_err());
    assert!(db.create_quotation(&quote_for(Some(buyer.id), vec![line(cement, 0.0)])).is_err());
    assert!(db.create_quotation(&quote_for(Some(buyer.id), vec![line(cement, -3.0)])).is_err());
}

#[test]
fn an_expiry_before_the_quotation_date_is_a_typo() {
    let mut db = seeded_db();
    let buyer = customer(&db, "9840012345");
    let cement = item(&db, "CEM-OPC-53").id;

    let err = db
        .create_quotation(&NewQuotation {
            valid_until: Some("2026-09-19".into()),
            ..quote_for(Some(buyer.id), vec![line(cement, 1.0)])
        })
        .unwrap_err();
    assert!(matches!(err, CoreError::Invalid(_)));
}

/* ---------------------------------------------------------------- conversion */

#[test]
fn converting_bills_it_deducts_stock_and_puts_it_on_the_ledger() {
    let mut db = seeded_db();
    let buyer = customer(&db, "9840012345");
    let cement_id = item(&db, "CEM-OPC-53").id;

    db.upsert_item(&NewItem {
        item_code: "CEM-OPC-53".into(),
        description: "OPC 53 Grade Cement".into(),
        rate: 410.0,
        tax_rate: 28.0,
        uom: "BAG".into(),
        custom: false,
        is_stock_tracked: true,
        low_stock_threshold: None,
        barcode: None,
        hsn_sac: None,
    })
    .unwrap();
    stock_up(&mut db, "CEM-OPC-53", 100.0);

    let quote = db
        .create_quotation(&quote_for(Some(buyer.id), vec![discounted_line(cement_id, 40.0, 10.0)]))
        .unwrap();
    let quoted_total = quote.quotation.grand_total;

    assert_eq!(item(&db, "CEM-OPC-53").stock_quantity, Some(100.0), "still untouched");

    let invoice = db
        .convert_quotation(&ConvertQuotation {
            quotation_id: quote.quotation.id,
            payment_type: "credit".into(),
            date: Some("2026-09-21".into()),
            created_by_user_id: None,
            price_choices: vec![],
        })
        .expect("convert");

    // The invoice is the quote, to the paisa.
    assert_eq!(invoice.grand_total, quoted_total);
    assert_eq!(invoice.invoice_no, "RI-2026-0001");

    // And now all three things a quote does not do have happened.
    assert_eq!(item(&db, "CEM-OPC-53").stock_quantity, Some(60.0), "stock moved at conversion");
    let movements = db.stock_ledger(cement_id).unwrap();
    assert_eq!(movements.last().unwrap().movement.movement_type, MovementType::Sale);
    assert_eq!(movements.last().unwrap().movement.reference_id, Some(invoice.id));
    assert_eq!(db.customer_balance(buyer.id).unwrap(), quoted_total, "a credit sale is owed");

    // The quote is closed and points at what it became.
    let closed = db.get_quotation(quote.quotation.id).unwrap().unwrap();
    assert_eq!(closed.quotation.status, QuoteStatus::Converted);
    assert_eq!(closed.quotation.converted_invoice_id, Some(invoice.id));
}

#[test]
fn a_converted_quote_cannot_be_converted_again_or_edited() {
    let mut db = seeded_db();
    let buyer = customer(&db, "9840012345");
    let cement = item(&db, "CEM-OPC-53").id;

    let quote = db.create_quotation(&quote_for(Some(buyer.id), vec![line(cement, 5.0)])).unwrap();
    let convert = ConvertQuotation {
        quotation_id: quote.quotation.id,
        payment_type: "cash".into(),
        date: None,
        created_by_user_id: None,
        price_choices: vec![],
    };
    db.convert_quotation(&convert).unwrap();

    assert!(db.convert_quotation(&convert).is_err(), "twice would be two bills for one sale");
    assert!(db
        .update_quotation(quote.quotation.id, &quote_for(Some(buyer.id), vec![line(cement, 9.0)]))
        .is_err());
    assert!(db.set_quotation_status(quote.quotation.id, QuoteStatus::Rejected).is_err());
    assert_eq!(db.list_invoices(&Default::default()).unwrap().len(), 1, "exactly one bill");
}

#[test]
fn a_rejected_quote_cannot_be_converted() {
    let mut db = seeded_db();
    let buyer = customer(&db, "9840012345");
    let cement = item(&db, "CEM-OPC-53").id;

    let quote = db.create_quotation(&quote_for(Some(buyer.id), vec![line(cement, 5.0)])).unwrap();
    db.set_quotation_status(quote.quotation.id, QuoteStatus::Rejected).unwrap();

    let err = db
        .convert_quotation(&ConvertQuotation {
            quotation_id: quote.quotation.id,
            payment_type: "cash".into(),
            date: None,
            created_by_user_id: None,
            price_choices: vec![],
        })
        .unwrap_err();
    assert!(matches!(err, CoreError::Invalid(_)));
}

#[test]
fn a_sent_quote_still_converts() {
    let mut db = seeded_db();
    let buyer = customer(&db, "9840012345");
    let cement = item(&db, "CEM-OPC-53").id;

    let quote = db.create_quotation(&quote_for(Some(buyer.id), vec![line(cement, 5.0)])).unwrap();
    db.set_quotation_status(quote.quotation.id, QuoteStatus::Sent).unwrap();

    assert!(db
        .convert_quotation(&ConvertQuotation {
            quotation_id: quote.quotation.id,
            payment_type: "cash".into(),
            date: None,
            created_by_user_id: None,
            price_choices: vec![],
        })
        .is_ok());
}

/* ------------------------------------------------------------ price drift */

/// Moves the default price list's rate for one item, the way an owner would.
fn reprice(db: &mut Db, code: &str, rate: f64) {
    let id = item(db, code).id;
    let list = db.default_price_list().unwrap();
    db.set_item_prices(
        id,
        &[realinvoice_core::ItemPrice { item_id: id, price_list_id: list.id, rate }],
    )
    .unwrap();
}

#[test]
fn a_price_that_moved_is_reported_rather_than_applied() {
    let mut db = seeded_db();
    let buyer = customer(&db, "9840012345");
    let cement = item(&db, "CEM-OPC-53").id;

    let quote = db.create_quotation(&quote_for(Some(buyer.id), vec![line(cement, 10.0)])).unwrap();
    let quoted_rate = quote.lines[0].rate;

    assert!(
        db.quotation_price_changes(quote.quotation.id).unwrap().is_empty(),
        "nothing moved yet"
    );

    reprice(&mut db, "CEM-OPC-53", 450.0);

    let changes = db.quotation_price_changes(quote.quotation.id).unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].item_code, "CEM-OPC-53");
    assert_eq!(changes[0].quoted_rate, quoted_rate);
    assert_eq!(changes[0].current_rate, 450.0);

    // The quote itself did not move. That is what a quote is for.
    let reread = db.get_quotation(quote.quotation.id).unwrap().unwrap();
    assert_eq!(reread.lines[0].rate, quoted_rate);
    assert_eq!(reread.quotation.grand_total, quote.quotation.grand_total);
}

#[test]
fn converting_with_drift_and_no_answer_is_refused() {
    let mut db = seeded_db();
    let buyer = customer(&db, "9840012345");
    let cement = item(&db, "CEM-OPC-53").id;

    let quote = db.create_quotation(&quote_for(Some(buyer.id), vec![line(cement, 10.0)])).unwrap();
    reprice(&mut db, "CEM-OPC-53", 450.0);

    let err = db
        .convert_quotation(&ConvertQuotation {
            quotation_id: quote.quotation.id,
            payment_type: "cash".into(),
            date: None,
            created_by_user_id: None,
            price_choices: vec![],
        })
        .unwrap_err();
    assert!(matches!(err, CoreError::Invalid(ref m) if m.contains("450")), "got {err:?}");
    assert!(db.list_invoices(&Default::default()).unwrap().is_empty(), "and nothing was billed");
}

#[test]
fn keeping_the_quoted_price_bills_what_was_promised() {
    let mut db = seeded_db();
    let buyer = customer(&db, "9840012345");
    let cement = item(&db, "CEM-OPC-53").id;

    let quote = db.create_quotation(&quote_for(Some(buyer.id), vec![line(cement, 10.0)])).unwrap();
    let quoted_total = quote.quotation.grand_total;
    reprice(&mut db, "CEM-OPC-53", 450.0);

    let changes = db.quotation_price_changes(quote.quotation.id).unwrap();
    let invoice = db
        .convert_quotation(&ConvertQuotation {
            quotation_id: quote.quotation.id,
            payment_type: "cash".into(),
            date: None,
            created_by_user_id: None,
            price_choices: changes
                .iter()
                .map(|c| LinePriceChoice {
                    quotation_line_id: c.quotation_line_id,
                    keep_quoted_rate: true,
                })
                .collect(),
        })
        .unwrap();

    assert_eq!(invoice.grand_total, quoted_total, "the customer pays what they were told");
    assert_eq!(db.invoice_lines(invoice.id).unwrap()[0].rate, 410.0);
}

#[test]
fn taking_the_new_price_bills_todays_rate() {
    let mut db = seeded_db();
    let buyer = customer(&db, "9840012345");
    let cement = item(&db, "CEM-OPC-53").id;

    let quote = db.create_quotation(&quote_for(Some(buyer.id), vec![line(cement, 10.0)])).unwrap();
    let quoted_total = quote.quotation.grand_total;
    reprice(&mut db, "CEM-OPC-53", 450.0);

    let changes = db.quotation_price_changes(quote.quotation.id).unwrap();
    let invoice = db
        .convert_quotation(&ConvertQuotation {
            quotation_id: quote.quotation.id,
            payment_type: "cash".into(),
            date: None,
            created_by_user_id: None,
            price_choices: changes
                .iter()
                .map(|c| LinePriceChoice {
                    quotation_line_id: c.quotation_line_id,
                    keep_quoted_rate: false,
                })
                .collect(),
        })
        .unwrap();

    assert!(invoice.grand_total > quoted_total);
    assert_eq!(db.invoice_lines(invoice.id).unwrap()[0].rate, 450.0);
}

#[test]
fn the_choice_is_per_line() {
    // Two items both repriced, one honoured and one not. Answering per quote rather than
    // per line would make this unexpressible.
    let mut db = seeded_db();
    let buyer = customer(&db, "9840012345");
    let cement = item(&db, "CEM-OPC-53").id;
    let steel = item(&db, "TMT-12MM").id;

    let quote = db
        .create_quotation(&quote_for(Some(buyer.id), vec![line(cement, 10.0), line(steel, 10.0)]))
        .unwrap();
    reprice(&mut db, "CEM-OPC-53", 450.0);
    reprice(&mut db, "TMT-12MM", 700.0);

    let changes = db.quotation_price_changes(quote.quotation.id).unwrap();
    assert_eq!(changes.len(), 2);

    let choices = changes
        .iter()
        .map(|c| LinePriceChoice {
            quotation_line_id: c.quotation_line_id,
            // Honour the cement, take today's rate for the steel.
            keep_quoted_rate: c.item_code == "CEM-OPC-53",
        })
        .collect();

    let invoice = db
        .convert_quotation(&ConvertQuotation {
            quotation_id: quote.quotation.id,
            payment_type: "cash".into(),
            date: None,
            created_by_user_id: None,
            price_choices: choices,
        })
        .unwrap();

    let billed = db.invoice_lines(invoice.id).unwrap();
    assert_eq!(billed[0].rate, 410.0, "cement honoured at the quoted price");
    assert_eq!(billed[1].rate, 700.0, "steel billed at today's");
}

/* --------------------------------------------------------------- expiry */

#[test]
fn an_offer_lapses_on_its_own_and_can_no_longer_be_converted() {
    let mut db = seeded_db();
    let buyer = customer(&db, "9840012345");
    let cement = item(&db, "CEM-OPC-53").id;

    let quote = db
        .create_quotation(&NewQuotation {
            date: Some("2026-01-01".into()),
            valid_until: Some("2026-01-31".into()),
            ..quote_for(Some(buyer.id), vec![line(cement, 5.0)])
        })
        .unwrap();
    assert_eq!(quote.quotation.status, QuoteStatus::Draft, "live when it was written");

    // The sweep is what notices, and it is run by the list rather than by a timer.
    let lapsed = db.expire_quotations().unwrap();
    assert_eq!(lapsed, 1);
    assert_eq!(
        db.get_quotation(quote.quotation.id).unwrap().unwrap().quotation.status,
        QuoteStatus::Expired
    );

    let err = db
        .convert_quotation(&ConvertQuotation {
            quotation_id: quote.quotation.id,
            payment_type: "cash".into(),
            date: None,
            created_by_user_id: None,
            price_choices: vec![],
        })
        .unwrap_err();
    assert!(matches!(err, CoreError::Invalid(ref m) if m.contains("expired")), "got {err:?}");
}

#[test]
fn a_quote_with_no_expiry_never_lapses() {
    let mut db = seeded_db();
    let buyer = customer(&db, "9840012345");
    let cement = item(&db, "CEM-OPC-53").id;

    let quote = db
        .create_quotation(&NewQuotation {
            date: Some("2020-01-01".into()),
            valid_until: None,
            ..quote_for(Some(buyer.id), vec![line(cement, 5.0)])
        })
        .unwrap();

    assert_eq!(db.expire_quotations().unwrap(), 0);
    assert_eq!(
        db.get_quotation(quote.quotation.id).unwrap().unwrap().quotation.status,
        QuoteStatus::Draft,
        "no expiry set is not an expiry of today"
    );
}

#[test]
fn extending_the_date_brings_a_lapsed_quote_back() {
    let mut db = seeded_db();
    let buyer = customer(&db, "9840012345");
    let cement = item(&db, "CEM-OPC-53").id;

    let quote = db
        .create_quotation(&NewQuotation {
            date: Some("2026-01-01".into()),
            valid_until: Some("2026-01-31".into()),
            ..quote_for(Some(buyer.id), vec![line(cement, 5.0)])
        })
        .unwrap();
    db.expire_quotations().unwrap();

    // Flipping the label is refused — reviving an offer is a decision, not a relabel.
    assert!(db.set_quotation_status(quote.quotation.id, QuoteStatus::Sent).is_err());

    // Rewriting it with a live date is the way back, and it is editable because an
    // expired quote never left draft.
    let revived = db
        .update_quotation(
            quote.quotation.id,
            &NewQuotation {
                date: Some("2026-01-01".into()),
                valid_until: Some("2099-12-31".into()),
                ..quote_for(Some(buyer.id), vec![line(cement, 5.0)])
            },
        )
        .expect("extend");
    assert_eq!(revived.quotation.valid_until.as_deref(), Some("2099-12-31"));
    assert_eq!(revived.quotation.status, QuoteStatus::Draft, "and it is open again");
    assert_eq!(db.expire_quotations().unwrap(), 0, "and it stays live");

    // Re-dating it into the past does not reopen it, so "extend" cannot become a way of
    // reviving an offer while leaving the lapsed date on it.
    let still_dead = db
        .update_quotation(
            quote.quotation.id,
            &NewQuotation {
                date: Some("2026-01-01".into()),
                valid_until: Some("2026-01-31".into()),
                ..quote_for(Some(buyer.id), vec![line(cement, 5.0)])
            },
        )
        .unwrap();
    assert_eq!(still_dead.quotation.status, QuoteStatus::Expired);

    // And a converted quote is still beyond editing, whatever the dates say.
    let other = db.create_quotation(&quote_for(Some(buyer.id), vec![line(cement, 1.0)])).unwrap();
    db.convert_quotation(&ConvertQuotation {
        quotation_id: other.quotation.id,
        payment_type: "cash".into(),
        date: None,
        created_by_user_id: None,
        price_choices: vec![],
    })
    .unwrap();
    assert!(db
        .update_quotation(other.quotation.id, &quote_for(Some(buyer.id), vec![line(cement, 2.0)]))
        .is_err());
}

#[test]
fn an_expiry_of_today_is_still_live() {
    let mut db = seeded_db();
    let buyer = customer(&db, "9840012345");
    let cement = item(&db, "CEM-OPC-53").id;
    let today = chrono::Local::now().date_naive().to_string();

    db.create_quotation(&NewQuotation {
        date: Some(today.clone()),
        valid_until: Some(today),
        ..quote_for(Some(buyer.id), vec![line(cement, 5.0)])
    })
    .unwrap();

    assert_eq!(db.expire_quotations().unwrap(), 0, "valid *until* today includes today");
}

/* ----------------------------------------------------------------- listing */

#[test]
fn the_list_filters_by_status_and_finds_by_number_or_customer() {
    let mut db = seeded_db();
    let buyer = customer(&db, "9840012345");
    let cement = item(&db, "CEM-OPC-53").id;

    let a = db.create_quotation(&quote_for(Some(buyer.id), vec![line(cement, 1.0)])).unwrap();
    let b = db.create_quotation(&quote_for(Some(buyer.id), vec![line(cement, 2.0)])).unwrap();
    db.set_quotation_status(b.quotation.id, QuoteStatus::Rejected).unwrap();

    let drafts = db
        .list_quotations(&QuotationFilter {
            status: Some(QuoteStatus::Draft),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(drafts.len(), 1);
    assert_eq!(drafts[0].quotation.id, a.quotation.id);
    assert_eq!(drafts[0].customer_name.as_deref(), Some("Sri Balaji Traders"));

    let rejected = db
        .list_quotations(&QuotationFilter {
            status: Some(QuoteStatus::Rejected),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(rejected.len(), 1);

    assert_eq!(db.list_quotations(&QuotationFilter::default()).unwrap().len(), 2);

    let by_number = db
        .list_quotations(&QuotationFilter {
            text: Some("Q-2026-0001".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(by_number.len(), 1);

    let by_customer = db
        .list_quotations(&QuotationFilter { text: Some("balaji".into()), ..Default::default() })
        .unwrap();
    assert_eq!(by_customer.len(), 2, "matched case-insensitively");

    let out_of_range = db
        .list_quotations(&QuotationFilter { from: Some("2027-01-01".into()), ..Default::default() })
        .unwrap();
    assert!(out_of_range.is_empty());
}

#[test]
fn a_quote_with_no_customer_still_lists() {
    let mut db = seeded_db();
    let cement = item(&db, "CEM-OPC-53").id;
    db.create_quotation(&quote_for(None, vec![line(cement, 1.0)])).unwrap();

    let listed = db.list_quotations(&QuotationFilter::default()).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].customer_name, None, "and says so rather than being dropped");
}

/* -------------------------------------------------------------------- sync */

#[test]
fn a_quotation_is_queued_for_sync_on_write_and_on_conversion() {
    let mut db = seeded_db();
    let buyer = customer(&db, "9840012345");
    let cement = item(&db, "CEM-OPC-53").id;

    let quote = db.create_quotation(&quote_for(Some(buyer.id), vec![line(cement, 1.0)])).unwrap();
    let queued: Vec<String> = db
        .pending_sync_rows()
        .unwrap()
        .iter()
        .filter(|r| r.table_name == "quotations")
        .map(|r| r.op.clone())
        .collect();
    assert_eq!(queued, vec!["insert"]);

    db.convert_quotation(&ConvertQuotation {
        quotation_id: quote.quotation.id,
        payment_type: "cash".into(),
        date: None,
        created_by_user_id: None,
        price_choices: vec![],
    })
    .unwrap();

    let queued: Vec<String> = db
        .pending_sync_rows()
        .unwrap()
        .iter()
        .filter(|r| r.table_name == "quotations")
        .map(|r| r.op.clone())
        .collect();
    assert_eq!(queued, vec!["insert", "update"], "the closed quote travels too");
}

/* ----------------------------------------------------------------- migration */

#[test]
fn an_existing_database_gains_quotations_without_disturbing_anything() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("quotes.db");

    // A database at the previous stage, with a real invoice already on it.
    {
        let mut conn = rusqlite::Connection::open(&path).unwrap();
        realinvoice_core::schema::migrate_through(&mut conn, "010_stock").unwrap();
        conn.execute(
            "INSERT INTO customers (name, gstin, place_of_supply, mobile)
             VALUES ('Old Buyer', NULL, 'TN', '9000000001')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO invoices
                 (invoice_no, date, customer_id, subtotal, cgst, sgst, igst, grand_total,
                  payment_type, sync_status, created_at, pre_discount_subtotal)
             VALUES ('RI-2026-0001', '2026-04-01', 1, 1000.0, 90.0, 90.0, 0.0, 1180.0,
                     'cash', 'synced', '2026-04-01 10:00:00', 1000.0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO items (item_code, description, rate, tax_rate, uom)
             VALUES ('OLD-BRICK', 'Brick', 12.0, 5.0, 'NOS')",
            [],
        )
        .unwrap();
    }

    let mut db = Db::open(&path).unwrap();

    // Nothing invented, and the existing invoice untouched.
    assert!(db.list_quotations(&QuotationFilter::default()).unwrap().is_empty());
    assert_eq!(db.get_invoice(1).unwrap().unwrap().grand_total, 1180.0);

    // And the new series starts at one, beside an invoice series already at one.
    let brick = item(&db, "OLD-BRICK").id;
    let quote = db.create_quotation(&quote_for(Some(1), vec![line(brick, 100.0)])).unwrap();
    assert_eq!(quote.quotation.quote_no, "Q-2026-0001");
    assert_eq!(quote.quotation.status, QuoteStatus::Draft);
}
