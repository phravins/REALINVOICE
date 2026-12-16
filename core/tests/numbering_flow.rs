//! Document numbers past 9,999 in a financial year, through the real issuing paths.
//!
//! Ten thousand invoices a year is about 27 a day: an ordinary counter. A series reaches
//! it, and the next number must still be the next number, inside the sixteen characters
//! GST allows a tax invoice or credit note. Only the jump to 9,999 is done in SQL;
//! everything after it is issued the way a till issues it.

use realinvoice_core::numbering::{format_credit_note_no, format_invoice_no, format_quote_no};
use realinvoice_core::{
    financial_year, Db, DiscountType, NewCreditNote, NewCreditNoteLine, NewCustomer, NewInvoice,
    NewInvoiceLine, NewItem, NewQuotation,
};

struct Till {
    _dir: tempfile::TempDir,
    path: std::path::PathBuf,
    db: Db,
    customer_id: i64,
    item_id: i64,
}

fn till(tag: &str) -> Till {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("till.db");
    let mut db = Db::open(&path).unwrap();
    if !tag.is_empty() {
        db.set_series_tag(tag).unwrap();
    }
    let customer_id = db
        .create_customer(&NewCustomer {
            name: "Counter Sales".into(),
            mobile: "9840070000".into(),
            gstin: None,
            place_of_supply: "TN".into(),
            price_list_id: None,
            credit_limit: None,
            address: None,
        })
        .unwrap()
        .id;
    let item_id = db
        .upsert_item(&NewItem {
            item_code: "TEA-250".into(),
            description: "Tea 250 g".into(),
            rate: 120.0,
            tax_rate: 5.0,
            uom: "NOS".into(),
            custom: false,
            is_stock_tracked: false,
            low_stock_threshold: None,
            barcode: None,
            hsn_sac: None,
        })
        .unwrap()
        .id;
    Till { _dir: dir, path, db, customer_id, item_id }
}

fn fy() -> i32 {
    financial_year(chrono::Local::now().date_naive())
}

impl Till {
    fn bill(&mut self, qty: f64) -> realinvoice_core::Result<realinvoice_core::Invoice> {
        self.db.create_invoice(&NewInvoice {
            customer_id: self.customer_id,
            date: None,
            payment_type: "cash".into(),
            invoice_discount_type: Default::default(),
            invoice_discount_value: 0.0,
            created_by_user_id: None,
            lines: vec![self.line(qty)],
        })
    }

    fn line(&self, qty: f64) -> NewInvoiceLine {
        NewInvoiceLine {
            item_id: self.item_id,
            qty,
            rate: None,
            tax_rate: None,
            discount_type: Default::default(),
            discount_value: 0.0,
        }
    }

    /// Moves a series on without issuing 9,998 documents first.
    fn renumber(&self, table: &str, column: &str, id: i64, number: &str) {
        rusqlite::Connection::open(&self.path)
            .unwrap()
            .execute(&format!("UPDATE {table} SET {column} = ?1 WHERE id = ?2"), (number, id))
            .unwrap();
    }

    fn count(&self, table: &str) -> i64 {
        rusqlite::Connection::open(&self.path)
            .unwrap()
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }
}

#[test]
fn invoices_carry_on_past_9999() {
    let mut till = till("");
    let first = till.bill(1.0).unwrap();
    till.renumber("invoices", "invoice_no", first.id, &format_invoice_no("", fy(), 9999));

    // As text, "…-9999" sorts after "…-10000". Taking the text maximum would hand out
    // 10000 a second time, and the UNIQUE number would refuse every bill after it.
    assert_eq!(till.bill(1.0).unwrap().invoice_no, format_invoice_no("", fy(), 10_000));
    assert_eq!(till.bill(1.0).unwrap().invoice_no, format_invoice_no("", fy(), 10_001));
    assert_eq!(till.bill(1.0).unwrap().invoice_no, format_invoice_no("", fy(), 10_002));
}

#[test]
fn credit_notes_carry_on_past_9999() {
    let mut till = till("");
    let invoice = till.bill(5.0).unwrap();
    let line_id = till.db.invoice_lines(invoice.id).unwrap()[0].id;
    let credit = |till: &mut Till| {
        till.db
            .create_credit_note(&NewCreditNote {
                original_invoice_id: invoice.id,
                reason: "returned".into(),
                date: None,
                created_by_user_id: None,
                lines: vec![NewCreditNoteLine { invoice_line_id: line_id, qty: 1.0 }],
            })
            .unwrap()
    };

    let first = credit(&mut till);
    till.renumber(
        "credit_notes",
        "credit_note_no",
        first.id,
        &format_credit_note_no("", fy(), 9999),
    );
    assert_eq!(credit(&mut till).credit_note_no, format_credit_note_no("", fy(), 10_000));
    assert_eq!(credit(&mut till).credit_note_no, format_credit_note_no("", fy(), 10_001));
}

#[test]
fn quotations_carry_on_past_9999() {
    let mut till = till("");
    let quote = |till: &mut Till| {
        let line = till.line(1.0);
        till.db
            .create_quotation(&NewQuotation {
                customer_id: Some(till.customer_id),
                date: None,
                valid_until: None,
                place_of_supply: None,
                invoice_discount_type: DiscountType::None,
                invoice_discount_value: 0.0,
                notes: None,
                created_by_user_id: None,
                lines: vec![line],
            })
            .unwrap()
            .quotation
    };

    let first = quote(&mut till);
    till.renumber("quotations", "quote_no", first.id, &format_quote_no("", fy(), 9999));
    assert_eq!(quote(&mut till).quote_no, format_quote_no("", fy(), 10_000));
    assert_eq!(quote(&mut till).quote_no, format_quote_no("", fy(), 10_001));
}

#[test]
fn a_two_character_series_still_fits_sixteen_characters_past_9999() {
    let mut till = till("XY");
    let first = till.bill(1.0).unwrap();
    till.renumber("invoices", "invoice_no", first.id, &format_invoice_no("XY", fy(), 9999));
    let next = till.bill(1.0).unwrap().invoice_no;
    assert_eq!(next, format_invoice_no("XY", fy(), 10_000));
    assert_eq!(next.chars().count(), 16);
}

#[test]
fn a_full_three_character_series_refuses_rather_than_printing_seventeen_characters() {
    let mut till = till("XYZ");
    let first = till.bill(1.0).unwrap();
    till.renumber("invoices", "invoice_no", first.id, &format_invoice_no("XYZ", fy(), 9999));

    let refused = till.bill(1.0).expect_err("RI-XYZ-YYYY-10000 is seventeen characters");
    let message = refused.to_string();
    assert!(message.contains("9,999"), "says how many the series holds: {message}");
    assert!(message.contains("shorter"), "says what to do about it: {message}");
    assert_eq!(till.count("invoices"), 1, "and nothing was issued");
}
