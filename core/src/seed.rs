//! Demo data, so a fresh install has something to search for.
//!
//! Called by the Office Console the first time it creates its database, and by tests
//! that need a customer and a couple of items to exist.

use crate::db::Db;
use crate::error::Result;
use crate::models::{ItemPrice, NewCustomer, NewItem};

/// Customers a fresh database starts with.
pub fn demo_customers() -> Vec<NewCustomer> {
    vec![
        NewCustomer {
            name: "Sri Balaji Traders".into(),
            gstin: Some("33AABCS1429B1ZP".into()),
            place_of_supply: "TN".into(),
            mobile: "9840012345".into(),
            price_list_id: None,
            credit_limit: None,
            address: Some("12 Mint Street, Chennai 600079".into()),
        },
        NewCustomer {
            name: "Kaveri Hardware".into(),
            gstin: Some("33AAGCK9021P1Z4".into()),
            place_of_supply: "TN".into(),
            mobile: "9791045678".into(),
            price_list_id: None,
            credit_limit: None,
            address: Some("45 Gandhi Road, Coimbatore 641001".into()),
        },
        // Inter-state, so the IGST path is reachable from the UI too.
        NewCustomer {
            name: "Deccan Supplies".into(),
            gstin: Some("29AACCD4455K1ZR".into()),
            place_of_supply: "KA".into(),
            mobile: "9845567890".into(),
            price_list_id: None,
            credit_limit: None,
            address: Some("8 Residency Road, Bengaluru 560025".into()),
        },
        NewCustomer {
            name: "Ishta Capital Investments".into(),
            gstin: Some("33AAAAA0000A1Z1".into()),
            place_of_supply: "TN".into(),
            mobile: "9600011223".into(),
            price_list_id: None,
            credit_limit: None,
            address: Some("3 Cathedral Road, Chennai 600086".into()),
        },
        // Unregistered walk-in: no GSTIN.
        NewCustomer {
            name: "Walk-in Customer".into(),
            gstin: None,
            place_of_supply: "TN".into(),
            mobile: "9000000000".into(),
            price_list_id: None,
            credit_limit: None,
            address: None,
        },
    ]
}

/// Items a fresh database starts with.
///
/// The physical goods are stock-tracked and the software licence is not: a licence has no
/// shelf and cannot run out, and a reorder warning on it would be noise that teaches an
/// owner to ignore the real ones.
///
/// The physical goods carry barcodes shaped like the ones on a real shelf — 890 is
/// India's GS1 prefix — so a shop can test a scanner the day it arrives. The licence and
/// the loose sand have none, because a licence has nothing to print one on and sand is
/// sold by the unit out of a heap.
///
/// None of them gets a reorder point, and that is deliberate. They all start at zero,
/// because nobody has told this install what is in its storeroom yet — so seeding
/// thresholds would open a brand-new install on five items shouting "reorder", every one
/// of them a lie about a shelf nobody has counted. An owner sets a reorder point when they
/// know what the shelf usually holds.
pub fn demo_items() -> Vec<NewItem> {
    vec![
        // The two the worked example bills: 1 x 45,000 + 5 x 12,000 = 1,05,000 @ 18%.
        NewItem {
            item_code: "RACK-42U-PRO".into(),
            description: "42U Server Rack Pro".into(),
            rate: 45_000.0,
            tax_rate: 18.0,
            uom: "NOS".into(),
            custom: false,
            barcode: Some("8901234500017".into()),
            is_stock_tracked: true,
            low_stock_threshold: None,
            hsn_sac: Some("9403".into()),
        },
        NewItem {
            item_code: "ABCOS-ENT-LIC".into(),
            description: "aBCOS Enterprise Lic".into(),
            rate: 12_000.0,
            tax_rate: 18.0,
            uom: "LIC".into(),
            custom: false,
            barcode: None,
            is_stock_tracked: false,
            low_stock_threshold: None,
            hsn_sac: Some("997331".into()),
        },
        NewItem {
            item_code: "CEM-OPC-53".into(),
            description: "OPC 53 Grade Cement".into(),
            rate: 410.0,
            tax_rate: 28.0,
            uom: "BAG".into(),
            custom: false,
            barcode: Some("8901234500024".into()),
            is_stock_tracked: true,
            low_stock_threshold: None,
            hsn_sac: Some("2523".into()),
        },
        NewItem {
            item_code: "TMT-12MM".into(),
            description: "TMT Steel Bar 12mm".into(),
            rate: 620.0,
            tax_rate: 18.0,
            uom: "ROD".into(),
            custom: false,
            barcode: Some("8901234500031".into()),
            is_stock_tracked: true,
            low_stock_threshold: None,
            hsn_sac: Some("7214".into()),
        },
        NewItem {
            item_code: "PVC-PIPE-4".into(),
            description: "PVC Pipe 4 inch".into(),
            rate: 285.5,
            tax_rate: 18.0,
            uom: "NOS".into(),
            custom: false,
            barcode: Some("8901234500048".into()),
            is_stock_tracked: true,
            low_stock_threshold: None,
            hsn_sac: Some("3917".into()),
        },
        NewItem {
            item_code: "PAINT-WH-20".into(),
            description: "Emulsion Paint White 20L".into(),
            rate: 3150.0,
            tax_rate: 18.0,
            uom: "CAN".into(),
            custom: false,
            barcode: Some("8901234500055".into()),
            is_stock_tracked: true,
            low_stock_threshold: None,
            hsn_sac: Some("3209".into()),
        },
        NewItem {
            item_code: "SAND-M-UNIT".into(),
            description: "M-Sand per unit".into(),
            rate: 4800.0,
            tax_rate: 5.0,
            uom: "UNIT".into(),
            custom: false,
            barcode: None,
            is_stock_tracked: true,
            low_stock_threshold: None,
            hsn_sac: Some("2505".into()),
        },
    ]
}

/// Writes the demo customers and items into `db`. Idempotent — both go through the
/// upsert paths, keyed on mobile and item code.
pub fn seed_demo_data(db: &mut Db) -> Result<()> {
    for customer in demo_customers() {
        db.upsert_customer(&customer)?;
    }
    // Priced on the default list as well as carrying a base rate, so a fresh install and
    // a database that came through the price-list migration look identical — both state
    // the default list's rates rather than one stating them and the other falling back.
    let default_list = db.default_price_list()?.id;
    for item in demo_items() {
        let saved = db.upsert_item(&item)?;
        db.set_item_prices(
            saved.id,
            &[ItemPrice { item_id: saved.id, price_list_id: default_list, rate: saved.rate }],
        )?;
    }
    Ok(())
}

/// Seeds only if the database has no customers yet, so a real installation's data is
/// never touched on restart.
pub fn seed_if_empty(db: &mut Db) -> Result<bool> {
    if db.search_customer("9840012345")?.is_some() || !db.search_item("")?.is_empty() {
        return Ok(false);
    }
    seed_demo_data(db)?;
    Ok(true)
}
