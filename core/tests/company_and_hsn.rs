//! The seller and the codes: what a GST tax invoice has to say about who sold what.
//!
//! The company profile names the supplier on every bill and fixes the home state that
//! decides CGST and SGST against IGST. HSN and SAC codes travel from the item master onto
//! each line, frozen there when the line is written.

use realinvoice_core::models::*;
use realinvoice_core::sync::{Decision, RemoteRow};
use realinvoice_core::Db;

const COMPANY_UID: &str = "00000000-0000-4000-8000-00000000c0de";

fn customer(db: &mut Db, state: &str, mobile: &str) -> Customer {
    db.create_customer(&NewCustomer {
        name: "Kaveri Infotech".into(),
        gstin: None,
        place_of_supply: state.into(),
        mobile: mobile.into(),
        price_list_id: None,
        credit_limit: None,
        address: None,
    })
    .unwrap()
}

fn bill(db: &mut Db, customer_id: i64, item_id: i64) -> Invoice {
    db.create_invoice(&NewInvoice {
        customer_id,
        date: None,
        payment_type: "cash".into(),
        invoice_discount_type: Default::default(),
        invoice_discount_value: 0.0,
        created_by_user_id: None,
        lines: vec![NewInvoiceLine {
            item_id,
            qty: 2.0,
            rate: None,
            tax_rate: None,
            discount_type: Default::default(),
            discount_value: 0.0,
        }],
    })
    .unwrap()
}

fn karnataka_seller() -> CompanyProfile {
    CompanyProfile {
        legal_name: "  Nandi Hardware Pvt Ltd ".into(),
        trade_name: Some("Nandi Hardware".into()),
        address: Some("12 MG Road, Bengaluru".into()),
        state: "ka".into(),
        gstin: Some("29aaccn5678k1zs".into()),
        pan: None,
        phone: Some("080 4000 1234".into()),
        email: Some("accounts@nandi.example".into()),
        bank_name: Some("Canara Bank".into()),
        bank_account: Some("0123456789".into()),
        ifsc: Some("cnrb0000123".into()),
        upi_id: Some("nandi@upi".into()),
        invoice_terms: Some("Goods once sold will not be taken back.".into()),
        updated_at: None,
    }
}

fn office_profile(ms: i64, name: &str, state: Option<&str>) -> RemoteRow {
    RemoteRow {
        server_seq: ms,
        table_name: "company_profile".into(),
        uid: COMPANY_UID.into(),
        op: "update".into(),
        updated_at_ms: ms,
        origin_node: "WEB".into(),
        payload: serde_json::json!({
            "uid": COMPANY_UID,
            "legal_name": name,
            "trade_name": null,
            "address": "4 Anna Salai, Chennai",
            "state": state,
            "gstin": "33AABCU9603R1ZU",
            "pan": "AABCU9603R",
            "phone": null,
            "email": null,
            "bank_name": null,
            "bank_account": null,
            "ifsc": null,
            "upi_id": null,
            "invoice_terms": "Payment within 30 days.",
        }),
    }
}

/* ===================================================================== HSN codes */

#[test]
fn an_item_keeps_its_hsn_code_and_the_office_receives_it() {
    let mut db = Db::open_in_memory().unwrap();
    let saved = db
        .upsert_item(
            &NewItem::untracked("TMT-8", "TMT bar 8mm", 450.0, 18.0, "ROD").with_hsn(" 7214 10 "),
        )
        .unwrap();
    assert_eq!(saved.hsn_sac.as_deref(), Some("721410"), "spaces are dropped");
    assert_eq!(db.get_item(saved.id).unwrap().unwrap().hsn_sac.as_deref(), Some("721410"));

    let queued = db.pending_sync_rows_for("items").unwrap();
    let payload: serde_json::Value =
        serde_json::from_str(&queued.last().unwrap().payload_json).unwrap();
    assert_eq!(payload["hsn_sac"], "721410", "the push carries the code");

    // Blank clears it.
    let cleared = db
        .upsert_item(&NewItem::untracked("TMT-8", "TMT bar 8mm", 450.0, 18.0, "ROD").with_hsn("  "))
        .unwrap();
    assert_eq!(cleared.hsn_sac, None);
}

#[test]
fn an_hsn_code_the_office_would_refuse_is_refused_here() {
    let mut db = Db::open_in_memory().unwrap();
    for bad in ["721", "72141", "7214-10", "HSN7214"] {
        let err = db
            .upsert_item(&NewItem::untracked("X-1", "Thing", 10.0, 18.0, "NOS").with_hsn(bad))
            .unwrap_err();
        assert!(err.to_string().contains("4, 6 or 8 digits"), "{bad}: {err}");
    }
}

#[test]
fn a_line_is_billed_under_the_code_the_item_had_when_it_sold() {
    let mut db = Db::open_in_memory().unwrap();
    let c = customer(&mut db, "TN", "9000000001");
    let item = db
        .upsert_item(
            &NewItem::untracked("CEM-43", "Cement 43", 380.0, 28.0, "BAG").with_hsn("2523"),
        )
        .unwrap();
    let invoice = bill(&mut db, c.id, item.id);

    // The item's code is corrected afterwards.
    db.upsert_item(
        &NewItem::untracked("CEM-43", "Cement 43", 380.0, 28.0, "BAG").with_hsn("25232910"),
    )
    .unwrap();

    let detail = db.get_invoice_detail(invoice.id).unwrap().unwrap();
    assert_eq!(detail.lines[0].line.hsn_sac.as_deref(), Some("2523"), "the issued bill stands");
    assert_eq!(db.invoice_lines(invoice.id).unwrap()[0].hsn_sac.as_deref(), Some("2523"));

    // The line as pushed carries it too, so the office prints the same code.
    let queued = db.pending_sync_rows_for("invoice_lines").unwrap();
    let payload: serde_json::Value = serde_json::from_str(&queued[0].payload_json).unwrap();
    assert_eq!(payload["hsn_sac"], "2523");

    // A line added later takes the item's code as it is by then.
    let added = db
        .add_line_item(
            invoice.id,
            &NewInvoiceLine {
                item_id: item.id,
                qty: 1.0,
                rate: None,
                tax_rate: None,
                discount_type: Default::default(),
                discount_value: 0.0,
            },
        )
        .unwrap();
    assert_eq!(added.hsn_sac.as_deref(), Some("25232910"));
}

#[test]
fn an_item_without_a_code_bills_without_one() {
    let mut db = Db::open_in_memory().unwrap();
    let c = customer(&mut db, "TN", "9000000002");
    let item = db.upsert_item(&NewItem::untracked("MISC", "Sundry", 50.0, 18.0, "NOS")).unwrap();
    let invoice = bill(&mut db, c.id, item.id);
    assert_eq!(db.invoice_lines(invoice.id).unwrap()[0].hsn_sac, None);
}

#[test]
fn the_office_s_code_for_an_item_is_kept_when_it_arrives() {
    let mut db = Db::open_in_memory().unwrap();
    let uid = "11111111-1111-4111-8111-111111111111";
    let out = db
        .apply_remote(&RemoteRow {
            server_seq: 1,
            table_name: "items".into(),
            uid: uid.into(),
            op: "update".into(),
            updated_at_ms: 1_000,
            origin_node: "WEB".into(),
            payload: serde_json::json!({
                "uid": uid, "item_code": "PVC-2", "description": "PVC pipe 2 inch",
                "rate": 120.0, "tax_rate": 18.0, "uom": "NOS", "hsn_sac": "3917",
            }),
        })
        .unwrap();
    assert_eq!(out.decision, Decision::Accept);
    let items = db.list_items(&ItemFilter::default()).unwrap();
    let pvc = items.iter().find(|i| i.item_code == "PVC-2").unwrap();
    assert_eq!(pvc.hsn_sac.as_deref(), Some("3917"));
}

#[test]
fn the_demo_catalogue_carries_real_codes() {
    for item in realinvoice_core::seed::demo_items() {
        let code =
            item.hsn_sac.as_deref().unwrap_or_else(|| panic!("{} has no code", item.item_code));
        assert!(matches!(code.len(), 4 | 6 | 8), "{}: {code}", item.item_code);
    }
}

/* =============================================================== company profile */

#[test]
fn a_fresh_till_has_no_profile_and_bills_from_tamil_nadu() {
    let db = Db::open_in_memory().unwrap();
    assert_eq!(db.company_profile().unwrap(), None);
    assert_eq!(db.home_state(), "TN");
}

#[test]
fn a_saved_profile_is_tidied_and_becomes_the_home_state() {
    let mut db = Db::open_in_memory().unwrap();
    let saved = db.save_company_profile(&karnataka_seller()).unwrap();
    assert_eq!(saved.legal_name, "Nandi Hardware Pvt Ltd");
    assert_eq!(saved.state, "KA");
    assert_eq!(saved.gstin.as_deref(), Some("29AACCN5678K1ZS"));
    assert_eq!(saved.pan.as_deref(), Some("AACCN5678K"), "the PAN is read off the GSTIN");
    assert_eq!(saved.ifsc.as_deref(), Some("CNRB0000123"));
    assert!(saved.updated_at.is_some());
    assert_eq!(db.home_state(), "KA");

    // A Karnataka buyer is now an intra-state sale: CGST and SGST, no IGST.
    let c = customer(&mut db, "KA", "9000000003");
    let item = db.upsert_item(&NewItem::untracked("BOLT", "Bolt", 100.0, 18.0, "NOS")).unwrap();
    let invoice = bill(&mut db, c.id, item.id);
    assert!(invoice.cgst > 0.0 && invoice.sgst > 0.0);
    assert_eq!(invoice.igst, 0.0);

    // Nothing about the seller is pushed: on a linked till it is the office's.
    assert!(db.pending_sync_rows_for("company_profile").unwrap().is_empty());
}

#[test]
fn the_home_state_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("till.db");
    Db::open(&path).unwrap().save_company_profile(&karnataka_seller()).unwrap();
    let reopened = Db::open(&path).unwrap();
    assert_eq!(reopened.home_state(), "KA");
    assert_eq!(
        reopened.company_profile().unwrap().unwrap().trade_name.as_deref(),
        Some("Nandi Hardware")
    );
}

#[test]
fn a_profile_the_office_would_refuse_is_refused_here() {
    let mut db = Db::open_in_memory().unwrap();
    let cases: Vec<(CompanyProfile, &str)> = vec![
        (CompanyProfile { legal_name: "  ".into(), ..karnataka_seller() }, "legal name"),
        (CompanyProfile { state: "Karnataka".into(), ..karnataka_seller() }, "not a state"),
        (CompanyProfile { state: "TN".into(), ..karnataka_seller() }, "not registered in TN"),
        (
            CompanyProfile { gstin: Some("29AACCN5678K1Z".into()), ..karnataka_seller() },
            "not a valid GSTIN",
        ),
        (CompanyProfile { pan: Some("AACC5678K".into()), ..karnataka_seller() }, "not a valid PAN"),
        (
            CompanyProfile { ifsc: Some("CNRB1000123".into()), ..karnataka_seller() },
            "not a valid IFSC",
        ),
        (CompanyProfile { email: Some("accounts".into()), ..karnataka_seller() }, "not an email"),
        (
            CompanyProfile { pan: Some("AACCN5678L".into()), ..karnataka_seller() },
            "does not match the PAN",
        ),
        (
            CompanyProfile { gstin: Some("29AACCN5678K1ZT".into()), ..karnataka_seller() },
            "check digit",
        ),
    ];
    for (profile, expected) in cases {
        let err = db.save_company_profile(&profile).unwrap_err().to_string();
        assert!(err.contains(expected), "expected {expected:?}, got {err:?}");
    }
    assert_eq!(db.company_profile().unwrap(), None, "nothing half-saved");
    assert_eq!(db.home_state(), "TN");
}

#[test]
fn an_unregistered_seller_needs_no_gstin() {
    let mut db = Db::open_in_memory().unwrap();
    let saved = db
        .save_company_profile(&CompanyProfile { gstin: None, pan: None, ..karnataka_seller() })
        .unwrap();
    assert_eq!(saved.gstin, None);
    assert_eq!(saved.pan, None);
}

#[test]
fn the_office_s_profile_arrives_and_a_stale_copy_does_not_undo_it() {
    let mut db = Db::open_in_memory().unwrap();
    let queued_before = db.pending_sync_count().unwrap();

    let out = db.apply_remote(&office_profile(2_000, "Chola Traders", Some("TN"))).unwrap();
    assert_eq!(out.decision, Decision::Accept);
    let p = db.company_profile().unwrap().unwrap();
    assert_eq!(p.legal_name, "Chola Traders");
    assert_eq!(p.gstin.as_deref(), Some("33AABCU9603R1ZU"));
    assert_eq!(p.invoice_terms.as_deref(), Some("Payment within 30 days."));
    assert_eq!(db.home_state(), "TN");

    // Replayed: nothing to do. Older: kept out.
    assert_eq!(
        db.apply_remote(&office_profile(2_000, "Chola Traders", Some("TN"))).unwrap().decision,
        Decision::AlreadyHave
    );
    assert_eq!(
        db.apply_remote(&office_profile(1_000, "Old Name", Some("TN"))).unwrap().decision,
        Decision::Keep
    );
    assert_eq!(db.company_profile().unwrap().unwrap().legal_name, "Chola Traders");

    // A later edit in the office moves the till's home state with it.
    db.apply_remote(&office_profile(3_000, "Chola Traders KA", Some("KA"))).unwrap();
    assert_eq!(db.home_state(), "KA");

    // A state the office could not abbreviate keeps the one the till had.
    db.apply_remote(&office_profile(4_000, "Chola Traders", None)).unwrap();
    assert_eq!(db.home_state(), "KA");
    assert_eq!(db.company_profile().unwrap().unwrap().legal_name, "Chola Traders");

    assert_eq!(db.pending_sync_count().unwrap(), queued_before, "nothing echoed back");
}

#[test]
fn a_profile_without_a_name_is_reported_not_stored() {
    let mut db = Db::open_in_memory().unwrap();
    let mut row = office_profile(1_000, "", Some("TN"));
    row.payload["legal_name"] = serde_json::Value::Null;
    assert!(db.apply_remote(&row).is_err());
    assert_eq!(db.company_profile().unwrap(), None);
}

/* ================================================================ customer edits */

#[test]
fn a_customer_s_details_can_be_corrected_and_the_office_hears_of_it() {
    let mut db = Db::open_in_memory().unwrap();
    let c = customer(&mut db, "TN", "9000000010");
    db.set_credit_limit(c.id, Some(5_000.0)).unwrap();

    let fixed = db
        .update_customer(
            c.id,
            &NewCustomer {
                name: "  Kaveri Infotech Pvt Ltd ".into(),
                gstin: Some("29aaccn5678k1zs".into()),
                place_of_supply: "ka".into(),
                mobile: "9000000011".into(),
                price_list_id: None,
                credit_limit: None,
                address: None,
            },
        )
        .unwrap();
    assert_eq!(fixed.name, "Kaveri Infotech Pvt Ltd");
    assert_eq!(fixed.gstin.as_deref(), Some("29AACCN5678K1ZS"));
    assert_eq!(fixed.place_of_supply, "KA");
    assert_eq!(fixed.mobile, "9000000011");
    assert_eq!(fixed.credit_limit, Some(5_000.0), "the limit is not this form's to change");
    assert_eq!(db.search_customer("9000000011").unwrap().unwrap().id, c.id);

    let queued = db.pending_sync_rows_for("customers").unwrap();
    let last = queued.last().unwrap();
    assert_eq!(last.op, "update");
    let payload: serde_json::Value = serde_json::from_str(&last.payload_json).unwrap();
    assert_eq!(payload["name"], "Kaveri Infotech Pvt Ltd");
}

#[test]
fn a_customer_cannot_take_another_s_mobile() {
    let mut db = Db::open_in_memory().unwrap();
    let a = customer(&mut db, "TN", "9000000020");
    customer(&mut db, "TN", "9000000021");
    let err = db
        .update_customer(
            a.id,
            &NewCustomer {
                name: "A".into(),
                gstin: None,
                place_of_supply: "TN".into(),
                mobile: "9000000021".into(),
                price_list_id: None,
                credit_limit: None,
                address: None,
            },
        )
        .unwrap_err()
        .to_string();
    assert!(err.contains("already registered"), "{err}");
}

/* ============================================================== customer address */

#[test]
fn a_customer_s_address_is_kept_shown_and_sent_to_the_office() {
    let mut db = Db::open_in_memory().unwrap();
    let c = db
        .create_customer(&NewCustomer {
            name: "Vaanavil Systems".into(),
            gstin: None,
            place_of_supply: "TN".into(),
            mobile: "9000000030".into(),
            price_list_id: None,
            credit_limit: None,
            address: Some("  4 Anna Salai\nChennai 600002  ".into()),
        })
        .unwrap();
    assert_eq!(c.address.as_deref(), Some("4 Anna Salai\nChennai 600002"));
    assert_eq!(db.get_customer(c.id).unwrap().unwrap().address, c.address);
    let listed = db.list_customers(&CustomerFilter::default()).unwrap();
    assert_eq!(listed.iter().find(|r| r.customer.id == c.id).unwrap().customer.address, c.address);
    let pushed: serde_json::Value = serde_json::from_str(
        &db.pending_sync_rows_for("customers").unwrap().last().unwrap().payload_json,
    )
    .unwrap();
    assert_eq!(pushed["address"], "4 Anna Salai\nChennai 600002");

    // Edited, and cleared with a blank box.
    let mut edit = NewCustomer {
        name: c.name.clone(),
        gstin: None,
        place_of_supply: "TN".into(),
        mobile: c.mobile.clone(),
        price_list_id: None,
        credit_limit: None,
        address: Some("9 Mount Road, Chennai".into()),
    };
    assert_eq!(
        db.update_customer(c.id, &edit).unwrap().address.as_deref(),
        Some("9 Mount Road, Chennai")
    );
    edit.address = Some("   ".into());
    assert_eq!(db.update_customer(c.id, &edit).unwrap().address, None);

    // Longer than the office keeps: refused.
    edit.address = Some("x".repeat(501));
    assert!(db.update_customer(c.id, &edit).is_err());
}

#[test]
fn the_office_s_address_for_a_customer_arrives_on_the_pull() {
    let mut db = Db::open_in_memory().unwrap();
    let uid = "22222222-2222-4222-8222-222222222222";
    let out = db
        .apply_remote(&RemoteRow {
            server_seq: 1,
            table_name: "customers".into(),
            uid: uid.into(),
            op: "update".into(),
            updated_at_ms: 1_000,
            origin_node: "WEB".into(),
            payload: serde_json::json!({
                "uid": uid, "name": "Annai Steel Centre", "mobile": "9000000040",
                "gstin": null, "place_of_supply": "TN", "credit_limit": null,
                "address": "22 Big Street, Madurai", "email": null,
            }),
        })
        .unwrap();
    assert_eq!(out.decision, Decision::Accept);
    let c = db.search_customer("9000000040").unwrap().unwrap();
    assert_eq!(c.address.as_deref(), Some("22 Big Street, Madurai"));
}

#[test]
fn the_demo_customers_have_addresses_except_the_walk_in() {
    let customers = realinvoice_core::seed::demo_customers();
    assert!(customers.iter().filter(|c| c.gstin.is_some()).all(|c| c.address.is_some()));
}

#[test]
fn customers_are_found_by_gstin_as_on_the_web() {
    let mut db = Db::open_in_memory().unwrap();
    db.create_customer(&NewCustomer {
        name: "Kaveri Hardware".into(),
        gstin: Some("33AAGCK9021P1Z7".into()),
        place_of_supply: "TN".into(),
        mobile: "9000000050".into(),
        price_list_id: None,
        credit_limit: None,
        address: None,
    })
    .unwrap();
    customer(&mut db, "TN", "9000000051");
    let found = db
        .list_customers(&CustomerFilter {
            text: Some("aagck9021".into()),
            ..CustomerFilter::default()
        })
        .unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].customer.name, "Kaveri Hardware");
}
