//! Reports: the netting, which is the whole risk of this stage.
//!
//! Every test here builds a day whose right answer can be worked out by hand, then checks
//! the report against that arithmetic rather than against itself.

use realinvoice_core::{
    gst_summary_csv, sales_register_csv, seed, top_items_csv, DateRange, Db, DiscountType,
    NewCreditNote, NewCreditNoteLine, NewInvoice, NewInvoiceLine, NewItem, NewPayment, NewPurchase,
    NewPurchaseLine, PaymentStatus, TopItemSort,
};

const DAY: &str = "2026-09-21";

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

fn day() -> DateRange {
    DateRange { from: Some(DAY.into()), to: Some(DAY.into()) }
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

fn bill(
    db: &mut Db,
    date: &str,
    payment_type: &str,
    lines: Vec<NewInvoiceLine>,
    discount: (DiscountType, f64),
) -> realinvoice_core::Invoice {
    let buyer = customer(db, "9840012345");
    db.create_invoice(&NewInvoice {
        customer_id: buyer.id,
        date: Some(date.into()),
        payment_type: payment_type.into(),
        created_by_user_id: None,
        lines,
        invoice_discount_type: discount.0,
        invoice_discount_value: discount.1,
    })
    .expect("create invoice")
}

/// The day the spec asks about: a full-price sale, a discounted sale, a credit note
/// against one of them, and a credit sale that is only part paid.
struct TestDay {
    full: realinvoice_core::Invoice,
    discounted: realinvoice_core::Invoice,
    on_account: realinvoice_core::Invoice,
    credited: f64,
}

fn build_test_day(db: &mut Db) -> TestDay {
    let cement = item(db, "CEM-OPC-53").id; // 410.00 @ 28%
    let steel = item(db, "TMT-12MM").id; // 620.00 @ 18%

    // 1. Full price, cash. 10 × 410 = 4,100 @ 28% → 5,248.00
    let full = bill(db, DAY, "cash", vec![line(cement, 10.0)], (DiscountType::None, 0.0));

    // 2. Discounted, cash. 10 × 620 = 6,200 less 10% = 5,580 @ 18% → 6,584.40
    let discounted =
        bill(db, DAY, "cash", vec![line(steel, 10.0)], (DiscountType::Percentage, 10.0));

    // 3. On account, part paid later the same day.
    let on_account = bill(db, DAY, "credit", vec![line(cement, 20.0)], (DiscountType::None, 0.0));

    // 4. A credit note against the full-price bill: 4 of the 10 bags come back.
    let creditable = db.creditable_lines(full.id).unwrap().into_iter().next().unwrap();
    let note = db
        .create_credit_note(&NewCreditNote {
            original_invoice_id: full.id,
            date: Some(DAY.into()),
            reason: "Four bags returned, damp".into(),
            created_by_user_id: None,
            lines: vec![NewCreditNoteLine {
                invoice_line_id: creditable.invoice_line_id,
                qty: 4.0,
            }],
        })
        .unwrap();

    // 5. A part payment against the account sale.
    db.record_payment(&NewPayment {
        customer_id: on_account.customer_id,
        invoice_id: Some(on_account.id),
        amount: 5_000.0,
        payment_method: "cash".into(),
        date: Some(DAY.into()),
        notes: None,
        created_by_user_id: None,
    })
    .unwrap();

    TestDay { full, discounted, on_account, credited: note.grand_total }
}

/* ------------------------------------------------------------------ register */

#[test]
fn net_sales_excludes_what_was_credited_back() {
    let mut db = seeded_db();
    let test_day = build_test_day(&mut db);
    let register = db.sales_register(&day()).unwrap();
    let totals = &register.totals;

    // Worked by hand: 5,248.00 + 6,584.40 + 10,496.00 = 22,328.40 billed.
    assert_eq!(totals.invoice_count, 3);
    assert_eq!(totals.gross_total, 22_328.40);
    assert_eq!(totals.credit_note_count, 1);

    // 4 bags at 410 = 1,640 @ 28% = 2,099.20 credited.
    assert_eq!(totals.credited_total, 2_099.20);
    assert_eq!(totals.credited_total, test_day.credited);

    // The number that means business done.
    assert_eq!(totals.net_sales, 20_229.20);
    assert_eq!(
        totals.net_sales,
        totals.gross_total - totals.credited_total,
        "net sales is billed less credited, and nothing else"
    );
    assert!(totals.net_sales < totals.gross_total, "a shop that credited money back did less");

    let _ = (test_day.discounted, test_day.on_account, test_day.full);
}

#[test]
fn collected_is_a_different_figure_from_net_sales() {
    let mut db = seeded_db();
    build_test_day(&mut db);
    let totals = db.sales_register(&day()).unwrap().totals;

    // Cash actually taken: 5,248.00 + 6,584.40 for the two settled bills, plus the 5,000
    // part payment. The credit sale brought in nothing by itself.
    assert_eq!(totals.collected, 16_832.40);
    assert_ne!(
        totals.collected, totals.net_sales,
        "conflating billed with collected is the single most misleading thing here"
    );

    // And what the day's own invoices still owe: 10,496.00 less the 5,000 part payment.
    assert_eq!(totals.outstanding_created, 5_496.00);
}

#[test]
fn money_taken_today_against_an_older_bill_counts_as_collected_but_not_as_sales() {
    let mut db = seeded_db();
    let cement = item(&db, "CEM-OPC-53").id;

    // Billed last week, on account.
    let old =
        bill(&mut db, "2026-09-14", "credit", vec![line(cement, 10.0)], (DiscountType::None, 0.0));
    // Paid today.
    db.record_payment(&NewPayment {
        customer_id: old.customer_id,
        invoice_id: Some(old.id),
        amount: 5_248.00,
        payment_method: "cash".into(),
        date: Some(DAY.into()),
        notes: None,
        created_by_user_id: None,
    })
    .unwrap();

    let totals = db.sales_register(&day()).unwrap().totals;
    assert_eq!(totals.invoice_count, 0, "nothing was billed today");
    assert_eq!(totals.net_sales, 0.0);
    assert_eq!(totals.collected, 5_248.00, "but the money is in the till today");
    assert_eq!(
        totals.collected_against_earlier, 5_248.00,
        "and the register says where it came from, rather than looking like a mystery sale"
    );
}

#[test]
fn a_credit_note_reduces_the_day_it_was_issued_not_the_day_of_the_sale() {
    let mut db = seeded_db();
    let cement = item(&db, "CEM-OPC-53").id;
    let sold =
        bill(&mut db, "2026-09-14", "cash", vec![line(cement, 10.0)], (DiscountType::None, 0.0));

    let creditable = db.creditable_lines(sold.id).unwrap().into_iter().next().unwrap();
    db.create_credit_note(&NewCreditNote {
        original_invoice_id: sold.id,
        date: Some(DAY.into()),
        reason: "Returned a week later".into(),
        created_by_user_id: None,
        lines: vec![NewCreditNoteLine { invoice_line_id: creditable.invoice_line_id, qty: 10.0 }],
    })
    .unwrap();

    // The week of the sale keeps its sale.
    let sale_day = DateRange { from: Some("2026-09-14".into()), to: Some("2026-09-14".into()) };
    assert_eq!(db.sales_register(&sale_day).unwrap().totals.net_sales, 5_248.00);

    // The day of the return carries the reversal — that is the period somebody files.
    let today = db.sales_register(&day()).unwrap().totals;
    assert_eq!(today.credited_total, 5_248.00);
    assert_eq!(today.net_sales, -5_248.00, "a day of nothing but returns is negative, honestly");
}

#[test]
fn the_register_lists_each_invoice_with_what_came_off_it() {
    let mut db = seeded_db();
    let test_day = build_test_day(&mut db);
    let register = db.sales_register(&day()).unwrap();

    let full = register.invoices.iter().find(|i| i.id == test_day.full.id).unwrap();
    assert_eq!(full.grand_total, 5_248.00);
    assert_eq!(full.credited_total, 2_099.20);
    assert_eq!(full.net_total, 3_148.80);
    assert_eq!(full.payment_status, PaymentStatus::Paid);

    let discounted = register.invoices.iter().find(|i| i.id == test_day.discounted.id).unwrap();
    assert_eq!(discounted.gross_subtotal, 6_200.00, "before the discount");
    assert_eq!(discounted.discount_amount, 620.00);
    assert_eq!(discounted.taxable_value, 5_580.00, "what tax was charged on");
    assert_eq!(discounted.credited_total, 0.0);

    let on_account = register.invoices.iter().find(|i| i.id == test_day.on_account.id).unwrap();
    assert_eq!(on_account.amount_paid, 5_000.00);
    assert_eq!(on_account.amount_due, 5_496.00);
    assert_eq!(on_account.payment_status, PaymentStatus::PartiallyPaid);

    // And the credit note is listed against the bill it corrects, not on its own.
    assert_eq!(register.credit_notes.len(), 1);
    assert_eq!(register.credit_notes[0].original_invoice_no, test_day.full.invoice_no);
    assert_eq!(register.credit_notes[0].grand_total, 2_099.20);
}

#[test]
fn a_range_aggregates_the_same_way_a_day_does() {
    let mut db = seeded_db();
    let cement = item(&db, "CEM-OPC-53").id;
    bill(&mut db, "2026-09-14", "cash", vec![line(cement, 10.0)], (DiscountType::None, 0.0));
    bill(&mut db, "2026-09-21", "cash", vec![line(cement, 10.0)], (DiscountType::None, 0.0));

    let week = DateRange { from: Some("2026-09-14".into()), to: Some("2026-09-21".into()) };
    let totals = db.sales_register(&week).unwrap().totals;
    assert_eq!(totals.invoice_count, 2);
    assert_eq!(totals.net_sales, 10_496.00);

    // And the bounds are inclusive at both ends.
    let narrow = DateRange { from: Some("2026-09-15".into()), to: Some("2026-09-20".into()) };
    assert_eq!(db.sales_register(&narrow).unwrap().totals.invoice_count, 0);
}

/* ---------------------------------------------------------------------- GST */

#[test]
fn gst_is_broken_down_by_the_rate_actually_charged() {
    let mut db = seeded_db();
    build_test_day(&mut db);
    let summary = db.gst_summary(&day()).unwrap();

    // Two rates on this day: cement at 28, steel at 18. A report that assumed one rate
    // would be wrong for every shop that has two.
    let rates: Vec<f64> = summary.sales.iter().map(|r| r.tax_rate).collect();
    assert_eq!(rates, vec![18.0, 28.0]);

    let at_18 = summary.sales.iter().find(|r| r.tax_rate == 18.0).unwrap();
    assert_eq!(at_18.taxable_value, 5_580.00, "the discounted steel, after its discount");
    assert_eq!(at_18.cgst, 502.20);
    assert_eq!(at_18.sgst, 502.20);
    assert_eq!(at_18.igst, 0.0);

    let at_28 = summary.sales.iter().find(|r| r.tax_rate == 28.0).unwrap();
    assert_eq!(at_28.taxable_value, 12_300.00, "10 bags + 20 bags at 410");
    assert_eq!(at_28.cgst, 1_722.00);
    assert_eq!(at_28.sgst, 1_722.00);
}

#[test]
fn the_per_rate_rows_add_up_to_the_totals() {
    let mut db = seeded_db();
    build_test_day(&mut db);
    let summary = db.gst_summary(&day()).unwrap();

    for (rows, totals, label) in [
        (&summary.sales, &summary.sales_total, "sales"),
        (&summary.credits, &summary.credits_total, "credits"),
        (&summary.net, &summary.net_total, "net"),
    ] {
        let taxable: f64 = rows.iter().map(|r| r.taxable_value).sum();
        let cgst: f64 = rows.iter().map(|r| r.cgst).sum();
        let tax: f64 = rows.iter().map(|r| r.tax_total).sum();
        assert!((taxable - totals.taxable_value).abs() < 0.01, "{label} taxable");
        assert!((cgst - totals.cgst).abs() < 0.01, "{label} cgst");
        assert!((tax - totals.tax_total).abs() < 0.01, "{label} tax");
    }
}

#[test]
fn the_filing_figure_is_sales_gst_less_credit_note_gst() {
    let mut db = seeded_db();
    build_test_day(&mut db);
    let summary = db.gst_summary(&day()).unwrap();

    // The credit note reversed 4 bags at 410 = 1,640 @ 28% → 229.60 each side.
    let credited_28 = summary.credits.iter().find(|r| r.tax_rate == 28.0).unwrap();
    assert_eq!(credited_28.taxable_value, 1_640.00);
    assert_eq!(credited_28.cgst, 229.60);

    let net_28 = summary.net.iter().find(|r| r.tax_rate == 28.0).unwrap();
    assert_eq!(net_28.taxable_value, 10_660.00, "12,300 less 1,640");
    assert_eq!(net_28.cgst, 1_492.40, "1,722.00 less 229.60");

    assert_eq!(
        summary.net_total.tax_total,
        realinvoice_core::gst::round_money(
            summary.sales_total.tax_total - summary.credits_total.tax_total
        ),
        "gross invoice tax alone would overstate what this shop owes"
    );
    assert!(summary.net_total.tax_total < summary.sales_total.tax_total);
}

#[test]
fn a_rate_that_appears_only_in_returns_still_gets_a_net_row() {
    // A period whose only 18% activity is a return still has an 18% figure to file.
    let mut db = seeded_db();
    let steel = item(&db, "TMT-12MM").id;
    let sold =
        bill(&mut db, "2026-09-14", "cash", vec![line(steel, 5.0)], (DiscountType::None, 0.0));

    let creditable = db.creditable_lines(sold.id).unwrap().into_iter().next().unwrap();
    db.create_credit_note(&NewCreditNote {
        original_invoice_id: sold.id,
        date: Some(DAY.into()),
        reason: "All returned".into(),
        created_by_user_id: None,
        lines: vec![NewCreditNoteLine { invoice_line_id: creditable.invoice_line_id, qty: 5.0 }],
    })
    .unwrap();

    let summary = db.gst_summary(&day()).unwrap();
    assert!(summary.sales.is_empty(), "nothing was sold today");
    let net_18 = summary.net.iter().find(|r| r.tax_rate == 18.0).unwrap();
    assert_eq!(net_18.taxable_value, -3_100.00);
    assert_eq!(net_18.cgst, -279.00, "a negative figure is the honest one");
}

#[test]
fn the_place_of_supply_breakdown_groups_by_state_gstin_and_rate() {
    let mut db = seeded_db();
    build_test_day(&mut db);
    let summary = db.gst_summary(&day()).unwrap();

    assert_eq!(summary.by_place.len(), 2, "one buyer, two rates");
    for row in &summary.by_place {
        assert_eq!(row.place_of_supply, "TN");
        assert_eq!(row.gstin.as_deref(), Some("33AABCS1429B1ZP"));
        assert_eq!(row.igst, 0.0, "intra-state");
    }
    let taxable: f64 = summary.by_place.iter().map(|r| r.taxable_value).sum();
    assert!(
        (taxable - summary.sales_total.taxable_value).abs() < 0.01,
        "the grouping must account for every rupee the sales block does"
    );
}

/* ---------------------------------------------------------------- top items */

#[test]
fn a_returned_quantity_does_not_count_toward_top_selling() {
    let mut db = seeded_db();
    build_test_day(&mut db);
    let items = db.top_items_sorted(&day(), 20, TopItemSort::Quantity).unwrap();

    let cement = items.iter().find(|i| i.item_code == "CEM-OPC-53").unwrap();
    // 10 + 20 sold, 4 returned.
    assert_eq!(cement.qty, 26.0, "the four that came back are not sales");
    assert_eq!(cement.credited_qty, 4.0);
    // 12,300 taxable less 1,640 credited.
    assert_eq!(cement.revenue, 10_660.00);
}

#[test]
fn revenue_is_net_of_discounts_not_the_sticker_price() {
    let mut db = seeded_db();
    build_test_day(&mut db);
    let items = db.top_items_sorted(&day(), 20, TopItemSort::Revenue).unwrap();

    let steel = items.iter().find(|i| i.item_code == "TMT-12MM").unwrap();
    assert_eq!(steel.qty, 10.0);
    // 10 × 620 = 6,200 at list, but 10% was taken off: the shop earned 5,580.
    assert_eq!(
        steel.revenue, 5_580.00,
        "ranking on the sticker price credits an item with money nobody was charged"
    );
}

#[test]
fn quantity_and_revenue_can_rank_differently_and_both_are_offered() {
    let mut db = seeded_db();
    let cement = item(&db, "CEM-OPC-53").id; // 410
    let rack = item(&db, "RACK-42U-PRO").id; // 45,000

    // Many cheap things, one expensive thing.
    bill(&mut db, DAY, "cash", vec![line(cement, 50.0)], (DiscountType::None, 0.0));
    bill(&mut db, DAY, "cash", vec![line(rack, 1.0)], (DiscountType::None, 0.0));

    let by_qty = db.top_items_sorted(&day(), 10, TopItemSort::Quantity).unwrap();
    assert_eq!(by_qty[0].item_code, "CEM-OPC-53", "fifty bags beat one rack on count");

    let by_revenue = db.top_items_sorted(&day(), 10, TopItemSort::Revenue).unwrap();
    assert_eq!(by_revenue[0].item_code, "RACK-42U-PRO", "one rack beats fifty bags on money");
}

#[test]
fn a_tracked_items_current_stock_rides_along_with_its_sales() {
    let mut db = seeded_db();
    let cement_id = item(&db, "CEM-OPC-53").id;
    db.upsert_item(&NewItem {
        item_code: "CEM-OPC-53".into(),
        description: "OPC 53 Grade Cement".into(),
        rate: 410.0,
        tax_rate: 28.0,
        uom: "BAG".into(),
        custom: false,
        is_stock_tracked: true,
        low_stock_threshold: Some(40.0),
        barcode: None,
        hsn_sac: None,
    })
    .unwrap();
    db.record_purchase(&NewPurchase {
        supplier_name: "Opening".into(),
        date: Some("2026-09-01".into()),
        invoice_ref: None,
        lines: vec![NewPurchaseLine { item_id: cement_id, quantity: 50.0, cost_price: 300.0 }],
        created_by_user_id: None,
    })
    .unwrap();
    bill(&mut db, DAY, "cash", vec![line(cement_id, 20.0)], (DiscountType::None, 0.0));

    let items = db.top_items_sorted(&day(), 10, TopItemSort::Revenue).unwrap();
    let cement = items.iter().find(|i| i.item_code == "CEM-OPC-53").unwrap();
    assert_eq!(cement.stock_quantity, Some(30.0), "best seller and nearly out, in one glance");
    assert!(cement.low_stock, "30 is at or below the reorder point of 40");

    // An untracked item reports nothing rather than zero. The seed tracks the physical
    // goods, so the licence is the one with no shelf.
    let licence = item(&db, "ABCOS-ENT-LIC").id;
    bill(&mut db, DAY, "cash", vec![line(licence, 1.0)], (DiscountType::None, 0.0));
    let items = db.top_items_sorted(&day(), 10, TopItemSort::Revenue).unwrap();
    let licence_row = items.iter().find(|i| i.item_code == "ABCOS-ENT-LIC").unwrap();
    assert_eq!(
        licence_row.stock_quantity, None,
        "a licence has no shelf, which is not a shelf at zero"
    );
    assert!(!licence_row.low_stock);
}

/* -------------------------------------------------------------- at a glance */

#[test]
fn the_glance_card_agrees_with_the_register_beneath_it() {
    let mut db = seeded_db();
    let today = chrono::Local::now().date_naive().to_string();
    let cement = item(&db, "CEM-OPC-53").id;
    bill(&mut db, &today, "credit", vec![line(cement, 10.0)], (DiscountType::None, 0.0));

    let glance = db.glance_today().unwrap();
    let register =
        db.sales_register(&DateRange { from: Some(today.clone()), to: Some(today) }).unwrap();

    assert_eq!(glance.net_sales, register.totals.net_sales);
    assert_eq!(glance.collected, register.totals.collected);
    assert_eq!(glance.outstanding_created, register.totals.outstanding_created);
    assert_eq!(glance.invoice_count, register.totals.invoice_count);
    assert_eq!(glance.collected, 0.0, "a credit sale puts nothing in the till");
}

/* ---------------------------------------------------------------------- CSV */

#[test]
fn the_register_csv_carries_the_same_numbers_as_the_screen() {
    let mut db = seeded_db();
    build_test_day(&mut db);
    let register = db.sales_register(&day()).unwrap();
    let csv = sales_register_csv(&register);

    // The figures an accountant will read, exactly as the screen shows them.
    assert!(csv.contains("Net Sales,20229.20"), "{csv}");
    assert!(csv.contains("Less Credit Notes,2099.20"));
    assert!(csv.contains("Outstanding Created,5496.00"));
    // Gross sales is the pre-discount subtotals: 4,100 + 6,200 + 8,200. Not a total with
    // tax in it — that is Invoiced Total, and they are different questions.
    assert!(csv.contains("Gross Sales,18500.00"), "{csv}");
    assert!(csv.contains("Invoiced Total,22328.40"));
    assert!(csv.contains("Total Discounts,620.00"));
    // Collected is labelled so nobody reads it as net sales.
    assert!(csv.contains("\"Total Collected (money received in period, any invoice)\",16832.40"));

    // No rupee signs and no thousands separators in an amount column: a spreadsheet has
    // to add these up.
    assert!(!csv.contains('₹'));
    assert!(!csv.contains("20,229"));

    // Every invoice row is present.
    for invoice in &register.invoices {
        assert!(csv.contains(&invoice.invoice_no), "missing {}", invoice.invoice_no);
    }
    assert!(csv.contains("Four bags returned, damp"), "the reason is carried, comma and all");
}

#[test]
fn the_gst_csv_states_the_net_figure_rather_than_leaving_it_to_be_worked_out() {
    let mut db = seeded_db();
    build_test_day(&mut db);
    let summary = db.gst_summary(&day()).unwrap();
    let csv = gst_summary_csv(&summary);

    assert!(csv.contains("Net (sales less credit notes) — the figure to file"), "{csv}");
    assert!(csv.contains("28.00,10660.00,1492.40,1492.40,0.00"), "the netted 28% row: {csv}");
    assert!(csv.contains("By place of supply"));
    assert!(csv.contains("TN,33AABCS1429B1ZP"));
}

#[test]
fn the_top_items_csv_matches_what_was_ranked() {
    let mut db = seeded_db();
    build_test_day(&mut db);
    let items = db.top_items_sorted(&day(), 20, TopItemSort::Revenue).unwrap();
    let csv = top_items_csv(&items, &Some(DAY.into()), &Some(DAY.into()));

    assert!(csv.contains("CEM-OPC-53,OPC 53 Grade Cement,26,4,10660.00"), "{csv}");
    assert!(csv.contains("TMT-12MM,TMT Steel Bar 12mm,10,0,5580.00"));
}

#[test]
fn an_empty_period_exports_a_file_rather_than_nothing() {
    // A shop that was shut on Sunday still hands the accountant a Sunday.
    let db = seeded_db();
    let quiet = DateRange { from: Some("2020-01-01".into()), to: Some("2020-01-01".into()) };
    let register = db.sales_register(&quiet).unwrap();

    assert_eq!(register.totals.net_sales, 0.0);
    let csv = sales_register_csv(&register);
    assert!(csv.contains("Net Sales,0.00"));
    assert!(csv.contains("Invoice No,Date,Customer"), "the headers are still there");
}

/* ----------------------------------------------------------------- dashboard */

#[test]
fn the_dashboard_splits_net_billing_by_customer_and_registration_as_the_web_does() {
    let mut db = seeded_db();
    let t = build_test_day(&mut db);

    // A cash sale to a buyer with no GSTIN: the B2C side.
    let walk_in = customer(&db, "9000000000");
    assert!(walk_in.gstin.as_deref().unwrap_or("").is_empty(), "the walk-in has no GSTIN");
    let cement = item(&db, "CEM-OPC-53").id;
    let b2c = db
        .create_invoice(&NewInvoice {
            customer_id: walk_in.id,
            date: Some(DAY.into()),
            payment_type: "cash".into(),
            created_by_user_id: None,
            lines: vec![line(cement, 1.0)],
            invoice_discount_type: DiscountType::None,
            invoice_discount_value: 0.0,
        })
        .unwrap();

    let figures = db.dashboard_figures(&day(), 5).unwrap();
    let registered =
        t.full.grand_total + t.discounted.grand_total + t.on_account.grand_total - t.credited;

    // B2B is the registered buyer's three bills less the credit note against one of them.
    let b2b = figures.registration.iter().find(|r| r.label.starts_with("B2B")).unwrap();
    assert!((b2b.net - registered).abs() < 0.01, "B2B {} against {registered}", b2b.net);
    assert!((b2b.credited - t.credited).abs() < 0.01);
    assert_eq!(b2b.invoice_count, 3);
    let b2c_row = figures.registration.iter().find(|r| r.label.starts_with("B2C")).unwrap();
    assert!((b2c_row.net - b2c.grand_total).abs() < 0.01);

    // Top customers: biggest net first, each carrying who it is.
    assert_eq!(figures.top_customers[0].customer_id, Some(t.full.customer_id));
    assert!((figures.top_customers[0].net - registered).abs() < 0.01);
    assert_eq!(figures.top_customers[1].customer_id, Some(walk_in.id));
    assert_eq!(db.dashboard_figures(&day(), 1).unwrap().top_customers.len(), 1);

    // Output tax per component is net of the credit note, and adds up to the summary's.
    let summary = db.sales_summary(&day()).unwrap();
    assert!((figures.cgst + figures.sgst + figures.igst - summary.net_tax).abs() < 0.01);

    // Received is the register's money in; pending is what customers owe now.
    let register = db.sales_register(&day()).unwrap();
    assert!((figures.received - register.totals.collected).abs() < 0.01);
    let owed: f64 = db
        .list_customers(&Default::default())
        .unwrap()
        .iter()
        .map(|c| c.outstanding.max(0.0))
        .sum();
    assert!((figures.pending - owed).abs() < 0.01, "pending {} against {owed}", figures.pending);
    assert!(figures.pending > 0.0, "the account sale is still part owed");
}

#[test]
fn top_items_carry_the_item_masters_hsn() {
    let mut db = seeded_db();
    build_test_day(&mut db);
    let top = db.top_items(&day(), 5).unwrap();
    let cement = item(&db, "CEM-OPC-53");
    let row = top.iter().find(|r| r.item_id == cement.id).unwrap();
    assert_eq!(row.hsn_sac, cement.hsn_sac.filter(|c| !c.trim().is_empty()));
}

/* --------------------------------------------------------------- receivables */

#[test]
fn receivables_age_what_is_still_owed_as_the_web_does() {
    let mut db = seeded_db();
    let t = build_test_day(&mut db);
    let cement = item(&db, "CEM-OPC-53").id;

    // Forty-five days on, the part-paid account sale is 31–60 days late; a new account
    // sale that day is not yet due. Cash sales and the credited bill owe nothing.
    let as_of = "2026-11-05";
    let fresh = bill(&mut db, as_of, "credit", vec![line(cement, 1.0)], (DiscountType::None, 0.0));
    let report = db.receivables(as_of).unwrap();

    let owed_old = t.on_account.grand_total - 5_000.0;
    assert_eq!(report.open.len(), 2, "{:?}", report.open);
    assert_eq!(report.open[0].invoice_id, t.on_account.id, "oldest due first");
    assert_eq!(report.open[0].days_overdue, 45);
    assert_eq!(report.open[0].bucket, realinvoice_core::AgeingBucket::D60);
    assert!((report.open[0].outstanding - owed_old).abs() < 0.01);
    assert_eq!(report.open[1].invoice_id, fresh.id);
    assert_eq!(report.open[1].bucket, realinvoice_core::AgeingBucket::Current);

    assert!((report.ageing.d60 - owed_old).abs() < 0.01);
    assert!((report.ageing.current - fresh.grand_total).abs() < 0.01);
    assert!((report.ageing.total - owed_old - fresh.grand_total).abs() < 0.01);
    assert_eq!(report.by_customer.len(), 1);
    assert_eq!(report.by_customer[0].open_count, 2);
    assert!((report.by_customer[0].ageing.total - report.ageing.total).abs() < 0.01);

    // A bill raised after the report's date is not yet owed as of it.
    assert_eq!(db.receivables(DAY).unwrap().open.len(), 1);
    assert!(db.receivables("not a date").is_err());
}

#[test]
fn ageing_buckets_follow_the_webs_boundaries() {
    use realinvoice_core::AgeingBucket::*;
    let cases = [
        (0, Current),
        (1, D30),
        (30, D30),
        (31, D60),
        (60, D60),
        (61, D90),
        (90, D90),
        (91, Over90),
    ];
    for (days, bucket) in cases {
        assert_eq!(realinvoice_core::AgeingBucket::for_days(days), bucket, "{days} days");
    }
}

/* ------------------------------------------------------------- invoice terms */

fn terms(due: Option<&str>) -> realinvoice_core::InvoiceTerms {
    realinvoice_core::InvoiceTerms {
        due_date: due.map(str::to_string),
        reference_no: Some("  PO-4471 ".into()),
        notes: Some("Deliver to the side gate.".into()),
        reverse_charge: true,
    }
}

fn credit_bill(date: &str) -> NewInvoice {
    let mut db = seeded_db();
    let buyer = customer(&db, "9840012345");
    let cement = item(&db, "CEM-OPC-53").id;
    let _ = &mut db;
    NewInvoice {
        customer_id: buyer.id,
        date: Some(date.into()),
        payment_type: "credit".into(),
        created_by_user_id: None,
        lines: vec![line(cement, 2.0)],
        invoice_discount_type: DiscountType::None,
        invoice_discount_value: 0.0,
    }
}

#[test]
fn an_invoice_keeps_its_terms_reference_notes_and_reverse_charge() {
    let mut db = seeded_db();
    let new = credit_bill(DAY);
    let saved = db.create_invoice_with_terms(&new, &terms(Some("2026-10-21"))).unwrap();
    assert_eq!(saved.due_date.as_deref(), Some("2026-10-21"));
    assert_eq!(saved.reference_no.as_deref(), Some("PO-4471"), "trimmed");
    assert_eq!(saved.notes.as_deref(), Some("Deliver to the side gate."));
    assert!(saved.reverse_charge);

    // Read back as stored, and carried to the back office in the queued row.
    let read = db.get_invoice(saved.id).unwrap().unwrap();
    assert_eq!(read, saved);
    let queued =
        db.pending_sync_rows().unwrap().into_iter().rfind(|r| r.table_name == "invoices").unwrap();
    let payload: serde_json::Value = serde_json::from_str(&queued.payload_json).unwrap();
    assert_eq!(payload["due_date"], "2026-10-21");
    assert_eq!(payload["reference_no"], "PO-4471");
    assert_eq!(payload["reverse_charge"], true);

    // Without terms a bill has none, and is due the day it was raised.
    let plain = db.create_invoice(&credit_bill(DAY)).unwrap();
    assert_eq!(plain.due_date, None);
    assert!(!plain.reverse_charge);
}

#[test]
fn terms_are_checked_as_the_web_checks_them() {
    let mut db = seeded_db();
    let new = credit_bill(DAY);
    assert!(
        db.create_invoice_with_terms(&new, &terms(Some("2026-09-20"))).is_err(),
        "due before the bill"
    );
    assert!(db.create_invoice_with_terms(&new, &terms(Some("21/10/2026"))).is_err());
    let long_ref =
        realinvoice_core::InvoiceTerms { reference_no: Some("x".repeat(81)), ..Default::default() };
    assert!(db.create_invoice_with_terms(&new, &long_ref).is_err());
    let long_notes =
        realinvoice_core::InvoiceTerms { notes: Some("n".repeat(2001)), ..Default::default() };
    assert!(db.create_invoice_with_terms(&new, &long_notes).is_err());
    let blank = realinvoice_core::InvoiceTerms {
        due_date: Some(" ".into()),
        reference_no: Some("".into()),
        ..Default::default()
    };
    let saved = db.create_invoice_with_terms(&new, &blank).unwrap();
    assert_eq!((saved.due_date, saved.reference_no), (None, None), "blanks are nothing");
}

#[test]
fn receivables_age_a_bill_from_its_due_date() {
    let mut db = seeded_db();
    // Raised on DAY, due thirty days later: on day 45 it is fifteen days late, not 45.
    db.create_invoice_with_terms(&credit_bill(DAY), &terms(Some("2026-10-21"))).unwrap();
    let report = db.receivables("2026-11-05").unwrap();
    let row = report.open.iter().find(|r| r.due == "2026-10-21").unwrap();
    assert_eq!(row.days_overdue, 15);
    assert_eq!(row.bucket, realinvoice_core::AgeingBucket::D30);
    // Before it falls due it is not yet due, however old the bill.
    let early = db.receivables("2026-10-20").unwrap();
    assert_eq!(
        early.open.iter().find(|r| r.due == "2026-10-21").unwrap().bucket,
        realinvoice_core::AgeingBucket::Current
    );
}
