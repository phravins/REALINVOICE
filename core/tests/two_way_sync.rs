//! Two-way sync: who wins when both ends have written.
//!
//! The merge is a pure function on purpose. It is the one piece of this protocol that
//! BOTH runtimes have to implement, and the only way the Elixir side can be checked
//! against the Rust side is if the rule is small enough to state exactly. These tests are
//! that statement.

use realinvoice_core::models::SyncOp;
use realinvoice_core::sync::{class_of, merge, Decision, RecordClass, Stamp};

const TILL: &str = "POS-01";
const WEB: &str = "WEB";

/* ----------------------------------------------------------------- the classes */

#[test]
fn a_record_of_what_happened_is_a_ledger_row() {
    for t in [
        "invoices",
        "invoice_lines",
        "credit_notes",
        "credit_note_lines",
        "payments",
        "stock_movements",
        "purchases",
        "purchase_lines",
    ] {
        assert_eq!(class_of(t), RecordClass::Ledger, "{t} states what happened");
    }
}

#[test]
fn a_record_of_how_things_are_is_a_catalogue_row() {
    for t in ["customers", "items", "price_lists", "item_prices", "quotations"] {
        assert_eq!(class_of(t), RecordClass::Catalogue, "{t} states how things are");
    }
}

#[test]
fn a_table_this_node_has_never_heard_of_still_syncs() {
    // The web may ship a table before a till is upgraded. Treating the unknown as
    // catalogue means it resolves by clock; treating it as ledger would silently refuse
    // every edit to it, and nobody would find out until the two diverged.
    assert_eq!(class_of("loyalty_cards"), RecordClass::Catalogue);
}

/* ------------------------------------------------------------------- the clock */

#[test]
fn later_beats_earlier() {
    assert!(Stamp::new(2_000, TILL) > Stamp::new(1_000, TILL));
}

#[test]
fn the_same_millisecond_is_broken_by_node_and_never_by_chance() {
    // Both ends compare the same two strings, so both pick the same winner without
    // asking anyone. Without this the two databases would each keep their own version
    // and stay different forever, each believing it had converged.
    let a = Stamp::new(1_000, "POS-01");
    let b = Stamp::new(1_000, "WEB");
    assert!(b > a, "WEB sorts after POS-01");
    assert_eq!(a.cmp(&b), std::cmp::Ordering::Less);
    assert_eq!(b.cmp(&a), std::cmp::Ordering::Greater);
}

#[test]
fn the_ordering_is_total() {
    // No two distinct writes may compare equal, or the merge has no answer for them.
    let stamps = [Stamp::new(1, "A"), Stamp::new(1, "B"), Stamp::new(2, "A"), Stamp::new(2, "B")];
    for (i, a) in stamps.iter().enumerate() {
        for (j, b) in stamps.iter().enumerate() {
            if i != j {
                assert_ne!(a.cmp(b), std::cmp::Ordering::Equal, "{a:?} vs {b:?}");
            }
        }
    }
}

/* ------------------------------------------------------------ nothing held yet */

#[test]
fn anything_is_taken_when_we_hold_nothing() {
    for op in [SyncOp::Insert, SyncOp::Update, SyncOp::Delete] {
        assert_eq!(merge("customers", None, &Stamp::new(1, WEB), op), Decision::Accept);
        assert_eq!(merge("invoices", None, &Stamp::new(1, WEB), op), Decision::Accept);
    }
}

/* ------------------------------------------------------------------ the ledger */

#[test]
fn a_ledger_row_we_hold_is_never_rewritten() {
    // An invoice is not edited, so a second copy of one can only be a replay — which
    // happens every time a response is lost on the way back.
    let ours = Stamp::new(1_000, TILL);
    let theirs = Stamp::new(9_999, WEB);
    assert_eq!(
        merge("invoices", Some(&ours), &theirs, SyncOp::Update),
        Decision::AlreadyHave,
        "even a much later stamp does not rewrite a bill that was issued"
    );
    assert_eq!(merge("payments", Some(&ours), &theirs, SyncOp::Insert), Decision::AlreadyHave);
}

#[test]
fn sync_may_not_delete_a_ledger_row() {
    let ours = Stamp::new(1_000, TILL);
    let d = merge("invoices", Some(&ours), &Stamp::new(9_999, WEB), SyncOp::Delete);
    match d {
        Decision::Refuse(why) => assert!(why.contains("credit note"), "{why}"),
        other => panic!("a bill must not be erasable by sync, got {other:?}"),
    }
    // The same for the money and the stock that moved with it.
    for t in ["payments", "stock_movements", "credit_notes", "purchase_lines"] {
        assert!(
            matches!(
                merge(t, Some(&ours), &Stamp::new(9_999, WEB), SyncOp::Delete),
                Decision::Refuse(_)
            ),
            "{t} must not be erasable by sync"
        );
    }
}

/* --------------------------------------------------------------- the catalogue */

#[test]
fn the_later_edit_to_a_customer_wins() {
    let ours = Stamp::new(1_000, TILL);
    assert_eq!(
        merge("customers", Some(&ours), &Stamp::new(2_000, WEB), SyncOp::Update),
        Decision::Accept,
        "the web edited it after we did"
    );
    assert_eq!(
        merge("customers", Some(&ours), &Stamp::new(500, WEB), SyncOp::Update),
        Decision::Keep,
        "the web edited it before we did"
    );
}

#[test]
fn a_catalogue_row_at_the_same_stamp_is_the_one_we_have() {
    let s = Stamp::new(1_000, WEB);
    assert_eq!(merge("items", Some(&s), &s.clone(), SyncOp::Update), Decision::AlreadyHave);
}

#[test]
fn a_deletion_can_be_undone_by_a_later_edit_but_not_an_earlier_one() {
    // `local` carries the tombstone's stamp when the row was deleted here. A till that
    // was offline during the deletion still holds the old row and will push it; that
    // push is older than the tombstone, so it loses and the customer stays deleted.
    let tombstone = Stamp::new(5_000, WEB);
    assert_eq!(
        merge("customers", Some(&tombstone), &Stamp::new(4_000, TILL), SyncOp::Update),
        Decision::Keep,
        "a stale copy must not resurrect a deleted customer"
    );
    // But somebody deliberately re-creating them afterwards is a real decision.
    assert_eq!(
        merge("customers", Some(&tombstone), &Stamp::new(6_000, TILL), SyncOp::Insert),
        Decision::Accept
    );
}

/* ------------------------------------------------------------------ convergence */

#[test]
fn both_ends_reach_the_same_answer_whatever_order_they_see_things_in() {
    // The property that makes the whole thing work: the merge is commutative. Two nodes
    // handed the same set of writes in different orders end up holding the same row.
    let writes = [
        (Stamp::new(1_000, "POS-01"), "a"),
        (Stamp::new(1_000, "WEB"), "b"),
        (Stamp::new(2_000, "POS-02"), "c"),
        (Stamp::new(900, "WEB"), "d"),
    ];

    fn fold(order: &[(Stamp, &'static str)]) -> Option<(Stamp, &'static str)> {
        let mut held: Option<(Stamp, &'static str)> = None;
        for (stamp, value) in order {
            let decision = merge("customers", held.as_ref().map(|h| &h.0), stamp, SyncOp::Update);
            if decision == Decision::Accept {
                held = Some((stamp.clone(), value));
            }
        }
        held
    }

    let forward = fold(&writes);
    let mut backward: Vec<_> = writes.to_vec();
    backward.reverse();
    let reversed = fold(&backward);
    let mut shuffled: Vec<_> = writes.to_vec();
    shuffled.swap(0, 2);
    shuffled.swap(1, 3);
    let jumbled = fold(&shuffled);

    assert_eq!(forward, reversed, "order must not change the outcome");
    assert_eq!(forward, jumbled, "nor must any other order");
    assert_eq!(forward.unwrap().1, "c", "the latest write is the one that stands");
}

/* ------------------------------------------------------- the database's own work */

use realinvoice_core::{seed, Db, NewCustomer};

/// A seeded database on disk, plus a second connection for looking at raw tables — the
/// same pattern the other suites in this crate use.
fn on_disk() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sync.db");
    {
        let mut db = Db::open(&path).expect("open");
        seed::seed_demo_data(&mut db).expect("seed");
    }
    (dir, path)
}

fn raw(path: &std::path::Path) -> rusqlite::Connection {
    rusqlite::Connection::open(path).unwrap()
}

#[test]
fn every_seeded_row_came_out_of_the_migration_with_a_uid() {
    // The backfill. Rows written by 001-013 predate the idea of a global id, and one
    // without a uid cannot sync in either direction — so none may be left behind.
    let (_dir, path) = on_disk();
    let conn = raw(&path);
    for table in [
        "customers",
        "items",
        "invoices",
        "invoice_lines",
        "payments",
        "price_lists",
        "quotations",
        "credit_notes",
        "stock_movements",
        "purchases",
        "purchase_lines",
        "credit_note_lines",
    ] {
        let missing: i64 = conn
            .query_row(&format!("SELECT count(*) FROM {table} WHERE uid IS NULL"), [], |r| r.get(0))
            .unwrap_or_else(|e| panic!("{table}: {e}"));
        assert_eq!(missing, 0, "{table} has rows with no uid");
    }
}

#[test]
fn a_new_row_is_given_a_uid_without_anyone_asking() {
    // The point of the trigger: twenty write paths, none of which mention uid.
    let (_dir, path) = on_disk();
    let id = {
        let mut db = Db::open(&path).unwrap();
        db.create_customer(&NewCustomer {
            name: "Anand Hardware".into(),
            mobile: "9000000123".into(),
            gstin: None,
            place_of_supply: "TN".into(),
            price_list_id: None,
            credit_limit: None,
            address: None,
        })
        .expect("create")
        .id
    };

    let uid: Option<String> = raw(&path)
        .query_row("SELECT uid FROM customers WHERE id = ?1", [id], |r| r.get(0))
        .unwrap();
    let uid = uid.expect("the trigger fills it in");
    assert_eq!(uid.len(), 36, "a uuid, not a fragment: {uid}");
    assert_eq!(uid.chars().filter(|c| *c == '-').count(), 4, "{uid}");
}

#[test]
fn two_rows_never_share_a_uid() {
    // randomblob is volatile, so SQLite calls it per row. If it were ever hoisted out of
    // the loop every row would come back identical — and the unique index would reject
    // the second one, mid-upgrade, on a customer's till.
    let (_dir, path) = on_disk();
    let (rows, distinct): (i64, i64) = raw(&path)
        .query_row(
            "SELECT count(uid), count(DISTINCT uid) FROM (
               SELECT uid FROM customers UNION ALL SELECT uid FROM items
               UNION ALL SELECT uid FROM invoices UNION ALL SELECT uid FROM invoice_lines)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert!(rows > 0, "nothing to check");
    assert_eq!(rows, distinct, "{rows} rows but only {distinct} distinct uids");
}

#[test]
fn the_change_log_stamps_itself_with_this_node_and_a_time() {
    let (_dir, path) = on_disk();
    {
        let mut db = Db::open(&path).unwrap();
        db.set_setting("node_id", "POS-07").unwrap();
        db.create_customer(&NewCustomer {
            name: "Kaveri Hardware".into(),
            mobile: "9000000456".into(),
            gstin: None,
            place_of_supply: "TN".into(),
            price_list_id: None,
            credit_limit: None,
            address: None,
        })
        .expect("create");
    }

    let (node, ms): (String, i64) = raw(&path)
        .query_row(
            "SELECT origin_node, updated_at_ms FROM sync_queue
             WHERE table_name = 'customers' ORDER BY id DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();

    assert_eq!(node, "POS-07", "the log says which node wrote it");
    // Sometime after 2020 and before 2100 — i.e. a real clock, in milliseconds, not
    // seconds mistaken for milliseconds.
    assert!(ms > 1_577_836_800_000, "too early to be milliseconds: {ms}");
    assert!(ms < 4_102_444_800_000, "too late to be milliseconds: {ms}");
}

#[test]
fn an_unstamped_node_loses_a_tie_rather_than_winning_one() {
    // Until the desktop writes its node id the stamp carries an empty origin. That must
    // be the losing side of a tie-break, not the winning one.
    let anonymous = Stamp::new(1_000, "");
    let named = Stamp::new(1_000, "POS-01");
    assert!(named > anonymous);
}

/* =============================================== two nodes, both ways, for real
 *
 * No server and no HTTP: one node's change log is handed straight to the other's apply
 * path, which is exactly what the wire carries. If these pass, the merge and the apply
 * agree with each other, and a row entered on the web really does land on the till.
 */

use realinvoice_core::models::SyncQueueRow;
use realinvoice_core::sync::{Applied, RemoteRow};

/// A node: its own database, its own id.
struct Node {
    _dir: tempfile::TempDir,
    path: std::path::PathBuf,
}

impl Node {
    fn new(id: &'static str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("node.db");
        {
            let mut db = Db::open(&path).expect("open");
            db.set_setting("node_id", id).unwrap();
        }
        Self { _dir: dir, path }
    }

    fn db(&self) -> Db {
        Db::open(&self.path).expect("open")
    }

    /// Everything this node has written and not yet sent, as the wire would carry it.
    fn outbox(&self) -> Vec<RemoteRow> {
        let rows: Vec<SyncQueueRow> = self.db().pending_sync_rows().unwrap();
        rows.iter()
            .enumerate()
            .filter_map(|(n, r)| {
                Some(RemoteRow {
                    server_seq: n as i64 + 1,
                    table_name: r.table_name.clone(),
                    uid: r.uid.clone()?,
                    op: r.op.clone(),
                    updated_at_ms: r.updated_at_ms,
                    origin_node: r.origin_node.clone(),
                    payload: serde_json::from_str(&r.payload_json).unwrap(),
                })
            })
            .collect()
    }

    fn apply_all(&self, rows: &[RemoteRow]) -> Vec<Applied> {
        let mut db = self.db();
        rows.iter().map(|r| db.apply_remote(r).expect("apply")).collect()
    }

    fn customer_named(&self, mobile: &str) -> Option<realinvoice_core::Customer> {
        self.db().search_customer(mobile).unwrap()
    }
}

fn new_customer(name: &str, mobile: &str) -> NewCustomer {
    NewCustomer {
        name: name.into(),
        mobile: mobile.into(),
        gstin: None,
        place_of_supply: "TN".into(),
        price_list_id: None,
        credit_limit: None,
        address: None,
    }
}

#[test]
fn a_customer_entered_on_one_node_appears_on_the_other() {
    // The headline: enter it on the web, see it on the till.
    let web = Node::new("WEB");
    let till = Node::new("POS-01");

    web.db().create_customer(&new_customer("Sri Balaji Traders", "9840012345")).unwrap();
    assert!(till.customer_named("9840012345").is_none(), "not there yet");

    let applied = till.apply_all(&web.outbox());
    assert!(
        applied.iter().any(|a| a.table_name == "customers" && a.decision == Decision::Accept),
        "{applied:?}"
    );

    let landed = till.customer_named("9840012345").expect("the till has it now");
    assert_eq!(landed.name, "Sri Balaji Traders");
}

#[test]
fn the_row_keeps_one_identity_on_both_nodes() {
    // The whole reason for uid. Local integer ids are free to differ; the global one
    // must not, or the second edit lands on a different record.
    let web = Node::new("WEB");
    let till = Node::new("POS-01");

    // Give the till a head start so its integer ids cannot accidentally line up.
    till.db().create_customer(&new_customer("Someone Else", "9000000001")).unwrap();
    till.db().create_customer(&new_customer("Another", "9000000002")).unwrap();

    web.db().create_customer(&new_customer("Kaveri Hardware", "9791045678")).unwrap();
    let sent = web.outbox();
    till.apply_all(&sent);

    let uid_sent = &sent.iter().find(|r| r.table_name == "customers").unwrap().uid;
    let uid_here: String = rusqlite::Connection::open(&till.path)
        .unwrap()
        .query_row("SELECT uid FROM customers WHERE mobile = '9791045678'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(&uid_here, uid_sent, "same record, same global id");

    let local_id = till.customer_named("9791045678").unwrap().id;
    assert!(local_id > 2, "the till numbered it in its own sequence: {local_id}");
}

#[test]
fn an_edit_travels_back_the_other_way() {
    // Desktop to web, which is the direction one-way sync already had — but now through
    // the same merge, so it has to agree with itself.
    let web = Node::new("WEB");
    let till = Node::new("POS-01");

    web.db().create_customer(&new_customer("Deccan Supplies", "9845567890")).unwrap();
    till.apply_all(&web.outbox());

    // The till corrects the spelling. `upsert_customer` keys on the mobile, so this is
    // an edit of the row that just arrived rather than a second customer.
    {
        let mut db = till.db();
        db.upsert_customer(&new_customer("Deccan Supplies Pvt Ltd", "9845567890")).expect("update");
    }

    let back = till.outbox();
    assert!(!back.is_empty(), "the till logged its edit");
    web.apply_all(&back);

    assert_eq!(
        web.customer_named("9845567890").unwrap().name,
        "Deccan Supplies Pvt Ltd",
        "the web took the till's correction"
    );
}

#[test]
fn replaying_the_same_page_changes_nothing() {
    // A response lost on the way back means the same page arrives twice. That is the
    // normal case, not the exceptional one.
    let web = Node::new("WEB");
    let till = Node::new("POS-01");
    web.db().create_customer(&new_customer("Anand Hardware", "9000000123")).unwrap();

    let page = web.outbox();
    till.apply_all(&page);
    let second = till.apply_all(&page);

    assert!(
        second.iter().all(|a| a.decision == Decision::AlreadyHave),
        "a replay is a no-op, got {second:?}"
    );
    let count: i64 = rusqlite::Connection::open(&till.path)
        .unwrap()
        .query_row("SELECT count(*) FROM customers WHERE mobile = '9000000123'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 1, "and does not duplicate the row");
}

#[test]
fn applying_a_pulled_row_does_not_push_it_back() {
    // The echo. If an applied row were logged it would be pushed to the server, handed
    // to the next node, logged again — round and round, growing an entry per hop.
    let web = Node::new("WEB");
    let till = Node::new("POS-01");
    web.db().create_customer(&new_customer("Loop Test", "9000000999")).unwrap();

    let before = till.db().pending_sync_count().unwrap();
    till.apply_all(&web.outbox());
    let after = till.db().pending_sync_count().unwrap();

    assert_eq!(before, after, "applying a pull must log nothing");
}

#[test]
fn a_deletion_reaches_the_other_node_and_stays_done() {
    let web = Node::new("WEB");
    let till = Node::new("POS-01");
    web.db().create_customer(&new_customer("Closed Account", "9000000777")).unwrap();
    till.apply_all(&web.outbox());
    assert!(till.customer_named("9000000777").is_some());

    // The web deletes them. A tombstone is what travels.
    let uid: String = rusqlite::Connection::open(&web.path)
        .unwrap()
        .query_row("SELECT uid FROM customers WHERE mobile = '9000000777'", [], |r| r.get(0))
        .unwrap();
    let tombstone = RemoteRow {
        server_seq: 99,
        table_name: "customers".into(),
        uid: uid.clone(),
        op: "delete".into(),
        updated_at_ms: 9_000_000_000_000,
        origin_node: "WEB".into(),
        payload: serde_json::json!({ "reason": "duplicate account" }),
    };
    till.apply_all(&[tombstone]);
    assert!(till.customer_named("9000000777").is_none(), "gone on the till");

    // A node that was offline during the deletion still holds the old row and pushes it.
    // It is older than the tombstone, so it must lose.
    let stale = RemoteRow {
        server_seq: 100,
        table_name: "customers".into(),
        uid,
        op: "update".into(),
        updated_at_ms: 8_000_000_000_000,
        origin_node: "POS-02".into(),
        payload: serde_json::json!({
            "name": "Closed Account", "mobile": "9000000777", "place_of_supply": "TN"
        }),
    };
    let out = till.apply_all(&[stale]);
    assert_eq!(out[0].decision, Decision::Keep, "a stale copy must not resurrect it");
    assert!(till.customer_named("9000000777").is_none(), "still gone");
}

#[test]
fn the_cursor_only_moves_once_a_page_is_in() {
    let till = Node::new("POS-01");
    assert_eq!(till.db().sync_cursor().unwrap(), 0, "a fresh node asks for everything");
    till.db().set_sync_cursor(417).unwrap();
    assert_eq!(till.db().sync_cursor().unwrap(), 417);
}

/* ============================================ a whole bill crossing the wire
 *
 * The catalogue tests above prove the merge. These prove the apply: an invoice is not
 * one row, it is a customer, an item, the bill, its lines and the money against it, each
 * naming the last by a uid that means nothing to the receiving node's own numbering.
 */

use realinvoice_core::{NewInvoice, NewInvoiceLine, NewItem, NewPayment};

fn new_item(code: &str, rate: f64) -> NewItem {
    NewItem {
        item_code: code.into(),
        description: format!("{code} description"),
        rate,
        tax_rate: 18.0,
        uom: "NOS".into(),
        custom: false,
        is_stock_tracked: false,
        low_stock_threshold: None,
        barcode: None,
        hsn_sac: None,
    }
}

/// Everything one node has written, in the order a server would hand it back.
fn page(from: &Node) -> Vec<RemoteRow> {
    let mut rows = from.outbox();
    rows.sort_by_key(|r| (realinvoice_core::sync::apply_rank(&r.table_name), r.server_seq));
    rows
}

#[test]
fn a_whole_invoice_crosses_with_its_lines_and_lands_on_the_right_records() {
    let web = Node::new("WEB");
    let till = Node::new("POS-01");

    // The till already has rows of its own, so its integer ids cannot accidentally
    // line up with the web's.
    till.db().create_customer(&new_customer("Decoy", "9000000001")).unwrap();
    till.db().upsert_item(&new_item("DECOY-1", 10.0)).unwrap();
    till.db().upsert_item(&new_item("DECOY-2", 20.0)).unwrap();

    // The web bills somebody.
    let (cust, item) = {
        let mut db = web.db();
        let c = db.create_customer(&new_customer("Sri Balaji Traders", "9840012345")).unwrap();
        let i = db.upsert_item(&new_item("CEM-OPC-53", 410.0)).unwrap();
        db.create_invoice(&NewInvoice {
            customer_id: c.id,
            date: None,
            payment_type: "cash".into(),
            invoice_discount_type: Default::default(),
            invoice_discount_value: 0.0,
            created_by_user_id: None,
            lines: vec![NewInvoiceLine {
                item_id: i.id,
                qty: 3.0,
                rate: None,
                tax_rate: None,
                discount_type: Default::default(),
                discount_value: 0.0,
            }],
        })
        .expect("bill it");
        (c, i)
    };

    let out = till.apply_all(&page(&web));
    let stuck: Vec<_> = out.iter().filter(|a| !matches!(a.decision, Decision::Accept)).collect();
    assert!(stuck.is_empty(), "everything should land: {stuck:?}");

    // The bill is here, attached to the right customer — found by uid, not by the web's
    // integer id, which belongs to a different row on this node.
    let conn = rusqlite::Connection::open(&till.path).unwrap();
    let (billed_to, total): (String, f64) = conn
        .query_row(
            "SELECT c.name, i.grand_total
               FROM invoices i JOIN customers c ON c.id = i.customer_id
              ORDER BY i.id DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(billed_to, "Sri Balaji Traders", "attached to the right customer");
    assert!((total - 1451.4).abs() < 0.01, "1230 + 18% = 1451.40, got {total}");

    // And the line points at the right item, by the same route.
    let (code, qty): (String, f64) = conn
        .query_row(
            "SELECT it.item_code, l.qty
               FROM invoice_lines l JOIN items it ON it.id = l.item_id
              ORDER BY l.id DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(code, "CEM-OPC-53");
    assert_eq!(qty, 3.0);

    // The web's integer ids are not the till's.
    let here = till.customer_named("9840012345").unwrap();
    assert_ne!(here.id, cust.id, "the till numbered the customer itself");
    let _ = item;
}

#[test]
fn a_child_whose_parent_has_not_arrived_waits_instead_of_vanishing() {
    // A page boundary can fall between a parent and its child. Dropping the child would
    // lose a line off a bill, silently.
    let till = Node::new("POS-01");
    let orphan = RemoteRow {
        server_seq: 1,
        table_name: "invoice_lines".into(),
        uid: "11111111-1111-4111-a111-111111111111".into(),
        op: "insert".into(),
        updated_at_ms: 1_700_000_000_000,
        origin_node: "WEB".into(),
        payload: serde_json::json!({
            "invoice_id_uid": "22222222-2222-4222-a222-222222222222",
            "item_id_uid": "33333333-3333-4333-a333-333333333333",
            "qty": 1.0, "rate": 10.0, "tax_rate": 18.0, "line_total": 10.0
        }),
    };
    let out = till.apply_all(&[orphan]);
    match &out[0].decision {
        Decision::Deferred(waiting_on) => assert_eq!(waiting_on, "invoices"),
        other => panic!("expected a deferral, got {other:?}"),
    }
    let lines: i64 = rusqlite::Connection::open(&till.path)
        .unwrap()
        .query_row("SELECT count(*) FROM invoice_lines", [], |r| r.get(0))
        .unwrap();
    assert_eq!(lines, 0, "nothing half-written");
}

#[test]
fn money_pulled_against_a_bill_moves_what_the_bill_owes() {
    // The derived figure has to travel with the fact that caused it, or the till shows a
    // customer owing money they have already paid.
    let web = Node::new("WEB");
    let till = Node::new("POS-01");

    let invoice_id = {
        let mut db = web.db();
        let c = db.create_customer(&new_customer("Kaveri Hardware", "9791045678")).unwrap();
        let i = db.upsert_item(&new_item("TMT-12MM", 620.0)).unwrap();
        let inv = db
            .create_invoice(&NewInvoice {
                customer_id: c.id,
                date: None,
                payment_type: "credit".into(),
                invoice_discount_type: Default::default(),
                invoice_discount_value: 0.0,
                created_by_user_id: None,
                lines: vec![NewInvoiceLine {
                    item_id: i.id,
                    qty: 1.0,
                    rate: None,
                    tax_rate: None,
                    discount_type: Default::default(),
                    discount_value: 0.0,
                }],
            })
            .unwrap();
        db.record_payment(&NewPayment {
            customer_id: c.id,
            invoice_id: Some(inv.id),
            amount: inv.grand_total,
            payment_method: "cash".into(),
            date: None,
            notes: None,
            created_by_user_id: None,
        })
        .expect("settle it");
        inv.id
    };
    let _ = invoice_id;

    till.apply_all(&page(&web));

    let (paid, due, status): (f64, f64, String) = rusqlite::Connection::open(&till.path)
        .unwrap()
        .query_row(
            "SELECT amount_paid, amount_due, payment_status FROM invoices ORDER BY id DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert!(paid > 0.0, "the payment came across");
    assert!(due.abs() < 0.01, "and the bill shows settled, got {due} due");
    assert_eq!(status, "paid");
}

#[test]
fn an_applied_bill_is_not_pushed_back_out() {
    // The echo, now across a whole bill and the derived figures it drags with it:
    // refresh_invoice_balance logs its writes, as it should when a cashier causes them.
    let web = Node::new("WEB");
    let till = Node::new("POS-01");
    {
        let mut db = web.db();
        let c = db.create_customer(&new_customer("Echo Test", "9000000888")).unwrap();
        let i = db.upsert_item(&new_item("ECHO-1", 100.0)).unwrap();
        let inv = db
            .create_invoice(&NewInvoice {
                customer_id: c.id,
                date: None,
                payment_type: "cash".into(),
                invoice_discount_type: Default::default(),
                invoice_discount_value: 0.0,
                created_by_user_id: None,
                lines: vec![NewInvoiceLine {
                    item_id: i.id,
                    qty: 2.0,
                    rate: None,
                    tax_rate: None,
                    discount_type: Default::default(),
                    discount_value: 0.0,
                }],
            })
            .unwrap();
        db.record_payment(&NewPayment {
            customer_id: c.id,
            invoice_id: Some(inv.id),
            amount: 50.0,
            payment_method: "cash".into(),
            date: None,
            notes: None,
            created_by_user_id: None,
        })
        .unwrap();
    }

    let before = till.db().pending_sync_count().unwrap();
    till.apply_all(&page(&web));
    let after = till.db().pending_sync_count().unwrap();
    assert_eq!(before, after, "applying a whole bill must log nothing");
}

/* ===================================================== deleting, and it staying deleted */

#[test]
fn deleting_here_tells_the_other_node() {
    let till = Node::new("POS-01");
    let web = Node::new("WEB");

    let id = till.db().create_customer(&new_customer("Wrong Entry", "9000000321")).unwrap().id;
    web.apply_all(&page(&till));
    assert!(web.customer_named("9000000321").is_some(), "the web has it");

    // Clear what has already been pushed, so the outbox below is just the deletion.
    {
        let db = till.db();
        let ids: Vec<i64> = db.pending_sync_rows().unwrap().iter().map(|r| r.id).collect();
        let mut db = till.db();
        db.mark_synced(&ids).unwrap();
    }

    till.db().delete_catalogue_row("customers", id, Some("keyed in twice")).expect("delete");
    assert!(till.customer_named("9000000321").is_none(), "gone here");

    let out = page(&till);
    assert!(out.iter().any(|r| r.op == "delete"), "a deletion was queued: {out:?}");
    web.apply_all(&out);
    assert!(web.customer_named("9000000321").is_none(), "and gone there");
}

#[test]
fn a_customer_who_has_been_billed_cannot_be_deleted() {
    // The ledger names them. Removing them would orphan a record of something that
    // happened, and the books would stop adding up.
    let till = Node::new("POS-01");
    let id = {
        let mut db = till.db();
        let c = db.create_customer(&new_customer("Real Customer", "9000000654")).unwrap();
        let i = db.upsert_item(&new_item("THING-1", 50.0)).unwrap();
        db.create_invoice(&NewInvoice {
            customer_id: c.id,
            date: None,
            payment_type: "cash".into(),
            invoice_discount_type: Default::default(),
            invoice_discount_value: 0.0,
            created_by_user_id: None,
            lines: vec![NewInvoiceLine {
                item_id: i.id,
                qty: 1.0,
                rate: None,
                tax_rate: None,
                discount_type: Default::default(),
                discount_value: 0.0,
            }],
        })
        .unwrap();
        c.id
    };

    let refused = till.db().delete_catalogue_row("customers", id, None);
    match refused {
        Err(e) => assert!(
            e.to_string().contains("has been billed"),
            "the reason should name the problem, got: {e}"
        ),
        Ok(()) => panic!("a billed customer must not be deletable"),
    }
    assert!(till.customer_named("9000000654").is_some(), "still here");
}

#[test]
fn a_bill_cannot_be_deleted_at_all() {
    let till = Node::new("POS-01");
    let err = till.db().delete_catalogue_row("invoices", 1, None).unwrap_err();
    assert!(err.to_string().contains("credit note"), "got: {err}");
}

/* ====================================== the catalogue tables that 014 left behind
 *
 * `price_lists` and `item_prices` were declared synced and were not: the first had no
 * call site that queued it, and the second had no uid at all, so an inbound row looked
 * itself up by a column that did not exist. `quotation_lines` was not declared at all,
 * which meant a quotation crossed as a header with nothing under it — an empty quote,
 * which is worse than no quote, because it looks like one.
 *
 * These are the tests that say otherwise.
 */

use realinvoice_core::models::QuotationFilter;
use realinvoice_core::{ItemPrice, NewQuotation};

fn new_quote(customer_id: i64, lines: Vec<NewInvoiceLine>) -> NewQuotation {
    NewQuotation {
        customer_id: Some(customer_id),
        date: None,
        valid_until: None,
        place_of_supply: None,
        invoice_discount_type: Default::default(),
        invoice_discount_value: 0.0,
        notes: None,
        created_by_user_id: None,
        lines,
    }
}

/// The quote with this number, as the given node holds it.
fn quote_on(node: &Node, quote_no: &str) -> realinvoice_core::QuotationDetail {
    let mut db = node.db();
    let summary = db
        .list_quotations(&QuotationFilter::default())
        .unwrap()
        .into_iter()
        .find(|q| q.quotation.quote_no == quote_no)
        .expect("the node has the quote");
    db.get_quotation(summary.quotation.id).unwrap().expect("its detail")
}

#[test]
fn a_price_list_created_on_one_node_appears_on_the_other() {
    let web = Node::new(WEB);
    let till = Node::new(TILL);

    web.db().create_price_list("Wholesale").unwrap();

    let applied = till.apply_all(&page(&web));
    assert!(
        applied.iter().any(|a| a.table_name == "price_lists" && a.decision == Decision::Accept),
        "{applied:?}"
    );
    assert!(
        till.db().price_lists().unwrap().iter().any(|l| l.name == "Wholesale"),
        "the till should have the list now"
    );
}

#[test]
fn moving_the_default_flag_moves_it_on_the_other_node_too() {
    // Two rows change when the default moves. If only the new one crossed, the far end
    // would hold two flagged lists — and its own partial unique index would then reject
    // the row that was meant to be the news.
    let web = Node::new(WEB);
    let till = Node::new(TILL);

    // 'Retail' is the default every node starts with, from migration 007.
    let retail = web.db().default_price_list().unwrap();
    let wholesale = web.db().create_price_list("Wholesale").unwrap();
    till.apply_all(&page(&web));

    web.db().set_default_price_list(wholesale.id).unwrap();
    let applied = till.apply_all(&page(&web));
    assert!(
        applied.iter().any(|a| a.table_name == "price_lists"),
        "the move should have crossed: {applied:?}"
    );
    let _ = retail;

    let flagged: Vec<String> = till
        .db()
        .price_lists()
        .unwrap()
        .into_iter()
        .filter(|l| l.is_default)
        .map(|l| l.name)
        .collect();
    assert_eq!(flagged, vec!["Wholesale".to_string()], "exactly one default, and the right one");
}

#[test]
fn a_rate_on_a_price_list_crosses_with_its_item_and_its_list() {
    let web = Node::new(WEB);
    let till = Node::new(TILL);

    let list = web.db().create_price_list("Wholesale").unwrap();
    let item = web.db().upsert_item(&new_item("BOLT-8", 100.0)).unwrap();
    web.db()
        .set_item_prices(
            item.id,
            &[ItemPrice { item_id: item.id, price_list_id: list.id, rate: 88.0 }],
        )
        .unwrap();

    let applied = till.apply_all(&page(&web));
    assert!(
        applied.iter().any(|a| a.table_name == "item_prices" && a.decision == Decision::Accept),
        "the rate should have been accepted: {applied:?}"
    );

    // And it landed against the right list and the right item — which is the whole point
    // of resolving the two parents by uid rather than by the sender's integer ids.
    let till_item = till.db().search_item("BOLT-8").unwrap().remove(0);
    let row = till
        .db()
        .item_prices(till_item.id)
        .unwrap()
        .into_iter()
        .find(|r| r.price_list.name == "Wholesale")
        .expect("the Wholesale row");
    assert_eq!(row.rate, Some(88.0));
}

#[test]
fn correcting_a_rate_sends_one_changed_row_and_not_a_new_one() {
    // The reason `set_item_prices` writes a difference instead of wiping and rewriting.
    // A wipe would give the row a fresh uid on every save, so the far end would collect
    // a tombstone and a new row each time anybody opened the form — for a number that
    // had not changed.
    let web = Node::new(WEB);

    let list = web.db().create_price_list("Wholesale").unwrap();
    let item = web.db().upsert_item(&new_item("NUT-8", 50.0)).unwrap();
    let priced = |rate: f64| ItemPrice { item_id: item.id, price_list_id: list.id, rate };

    web.db().set_item_prices(item.id, &[priced(44.0)]).unwrap();
    let after_first = web
        .outbox()
        .into_iter()
        .find(|r| r.table_name == "item_prices")
        .expect("the rate was queued");

    let sent: Vec<i64> = web.db().pending_sync_rows().unwrap().iter().map(|r| r.id).collect();
    web.db().mark_synced(&sent).unwrap();

    // Saving the same number again is not news.
    web.db().set_item_prices(item.id, &[priced(44.0)]).unwrap();
    assert!(
        web.outbox().iter().all(|r| r.table_name != "item_prices"),
        "re-saving an unchanged rate should queue nothing"
    );

    // Correcting it is one update, under the same identity.
    web.db().set_item_prices(item.id, &[priced(40.0)]).unwrap();
    let corrections: Vec<RemoteRow> =
        web.outbox().into_iter().filter(|r| r.table_name == "item_prices").collect();
    assert_eq!(corrections.len(), 1, "one row, not a delete and an insert: {corrections:?}");
    assert_eq!(corrections[0].op, "update");
    assert_eq!(corrections[0].uid, after_first.uid, "the rate keeps its identity");
}

#[test]
fn withdrawing_a_rate_tombstones_it_rather_than_leaving_it_behind() {
    let web = Node::new(WEB);
    let till = Node::new(TILL);

    let list = web.db().create_price_list("Wholesale").unwrap();
    let item = web.db().upsert_item(&new_item("WASHER-8", 10.0)).unwrap();
    web.db()
        .set_item_prices(
            item.id,
            &[ItemPrice { item_id: item.id, price_list_id: list.id, rate: 8.0 }],
        )
        .unwrap();
    till.apply_all(&page(&web));

    let till_item = till.db().search_item("WASHER-8").unwrap().remove(0);
    assert!(
        till.db().item_prices(till_item.id).unwrap().iter().any(|r| r.rate == Some(8.0)),
        "the till has the rate before it is withdrawn"
    );

    // Clearing the box on the form.
    web.db().set_item_prices(item.id, &[]).unwrap();
    let applied = till.apply_all(&page(&web));
    assert!(
        applied.iter().any(|a| a.table_name == "item_prices" && a.decision == Decision::Accept),
        "the withdrawal should have been accepted: {applied:?}"
    );

    assert!(
        till.db().item_prices(till_item.id).unwrap().iter().all(|r| r.rate.is_none()),
        "a withdrawn rate must not go on being billed on the other node"
    );
}

#[test]
fn a_quotation_crosses_with_the_lines_that_make_up_its_total() {
    let web = Node::new(WEB);
    let till = Node::new(TILL);

    let customer = web.db().create_customer(&new_customer("Vel Hardware", "9840055555")).unwrap();
    let item = web.db().upsert_item(&new_item("PIPE-1", 250.0)).unwrap();
    let quote = web
        .db()
        .create_quotation(&new_quote(
            customer.id,
            vec![NewInvoiceLine {
                item_id: item.id,
                qty: 4.0,
                rate: None,
                tax_rate: None,
                discount_type: Default::default(),
                discount_value: 0.0,
            }],
        ))
        .unwrap();
    assert_eq!(quote.lines.len(), 1);

    till.apply_all(&page(&web));

    let detail = quote_on(&till, &quote.quotation.quote_no);
    assert_eq!(detail.lines.len(), 1, "a quote with no lines is not a quote");
    assert_eq!(detail.lines[0].qty, 4.0);
    assert_eq!(detail.quotation.grand_total, quote.quotation.grand_total);
}

#[test]
fn editing_a_quotation_replaces_its_lines_on_the_other_node_too() {
    // The failure this guards: the old lines are deleted locally but the far end is only
    // told about the new ones, so it ends up holding both sets and quoting a total
    // nobody offered.
    let web = Node::new(WEB);
    let till = Node::new(TILL);

    let customer = web.db().create_customer(&new_customer("Vel Hardware", "9840055555")).unwrap();
    let item = web.db().upsert_item(&new_item("PIPE-1", 250.0)).unwrap();
    let line = |qty: f64| NewInvoiceLine {
        item_id: item.id,
        qty,
        rate: None,
        tax_rate: None,
        discount_type: Default::default(),
        discount_value: 0.0,
    };

    let quote = web.db().create_quotation(&new_quote(customer.id, vec![line(4.0)])).unwrap();
    till.apply_all(&page(&web));

    web.db()
        .update_quotation(quote.quotation.id, &new_quote(customer.id, vec![line(9.0)]))
        .unwrap();
    till.apply_all(&page(&web));

    let detail = quote_on(&till, &quote.quotation.quote_no);
    assert_eq!(
        detail.lines.len(),
        1,
        "one line, not the old one and the new one: {:?}",
        detail.lines
    );
    assert_eq!(detail.lines[0].qty, 9.0, "and it is the edited one");
}

/* ========================================= one real thing, recorded on both nodes
 *
 * Two ways the same real record ends up with two identities, and they need different
 * answers.
 *
 * A row every node is SHIPPED — the 'Retail' price list from migration 007 — is the same
 * row by construction. Reconciling it after the fact cannot be made to work, because the
 * first thing that crosses may be a rename, which arrives under a name the other node
 * has never held and matches nothing. So the shipped row is given one fixed uid that
 * every node writes rather than generates.
 *
 * A row two nodes each KEYED IN — item BOLT-M8 added at both shops while the office was
 * unreachable — genuinely has two identities, and only the natural key both operators
 * typed can connect them. That is what the alias table is for.
 */

#[test]
fn a_rename_of_the_shipped_list_reaches_the_other_node() {
    let web = Node::new(WEB);
    let till = Node::new(TILL);

    let web_retail = web.db().default_price_list().unwrap();
    let till_retail = till.db().default_price_list().unwrap();
    let uid_of = |node: &Node, id: i64| -> String {
        rusqlite::Connection::open(&node.path)
            .unwrap()
            .query_row("SELECT uid FROM price_lists WHERE id = ?1", [id], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(
        uid_of(&web, web_retail.id),
        uid_of(&till, till_retail.id),
        "the shipped list is one record, so both nodes file it under one uid"
    );

    web.db().rename_price_list(web_retail.id, "Counter Sales").unwrap();
    let applied = till.apply_all(&page(&web));
    assert!(
        applied.iter().any(|a| a.table_name == "price_lists" && a.decision == Decision::Accept),
        "the rename should have been taken: {applied:?}"
    );

    let lists = till.db().price_lists().unwrap();
    assert_eq!(
        lists.iter().filter(|l| l.name == "Counter Sales").count(),
        1,
        "renamed, not duplicated: {lists:?}"
    );
    assert!(
        !lists.iter().any(|l| l.name == "Retail"),
        "and the old name is gone rather than sitting beside the new one: {lists:?}"
    );
}

#[test]
fn an_item_both_tills_added_separately_becomes_one_row() {
    // No seed data involved: two shops key in the same product code on a morning when
    // the back office is unreachable. They are the same product.
    let west = Node::new("POS-WEST");
    let east = Node::new("POS-EAST");

    west.db().upsert_item(&new_item("BOLT-M8", 12.0)).unwrap();
    east.db().upsert_item(&new_item("BOLT-M8", 15.0)).unwrap();

    let applied = east.apply_all(&page(&west));
    assert!(
        applied.iter().any(|a| a.table_name == "items"),
        "the item should have been recognised, not dropped: {applied:?}"
    );

    let found = east.db().search_item("BOLT-M8").unwrap();
    assert_eq!(found.len(), 1, "one product, not two: {found:?}");
}

#[test]
fn the_alias_holds_so_later_edits_go_to_the_same_row() {
    // The first arrival is what discovers the two identities. Everything after it has to
    // follow the same route, or the second edit would try to insert all over again —
    // and this time under a description the natural key no longer recognises.
    let west = Node::new("POS-WEST");
    let east = Node::new("POS-EAST");

    west.db().upsert_item(&new_item("BOLT-M8", 12.0)).unwrap();
    east.db().upsert_item(&new_item("BOLT-M8", 15.0)).unwrap();
    east.apply_all(&page(&west));

    let sent: Vec<i64> = west.db().pending_sync_rows().unwrap().iter().map(|r| r.id).collect();
    west.db().mark_synced(&sent).unwrap();

    // A correction that changes nothing the natural key is built from.
    let mut fixed = new_item("BOLT-M8", 13.5);
    fixed.description = "Hex bolt M8, zinc".into();
    west.db().upsert_item(&fixed).unwrap();

    let applied = east.apply_all(&page(&west));
    assert!(
        applied.iter().all(|a| !matches!(a.decision, Decision::Collision(_))),
        "the second edit must follow the alias: {applied:?}"
    );

    let found = east.db().search_item("BOLT-M8").unwrap();
    assert_eq!(found.len(), 1, "still one product, not two: {found:?}");
    assert_eq!(found[0].description, "Hex bolt M8, zinc", "and it took the correction");
}

#[test]
fn a_child_pointing_at_the_far_ends_copy_lands_against_ours() {
    // The parent-side half of the same problem. A rate arriving from the west names the
    // west's own uid for BOLT-M8, which this node has never issued. It has to resolve
    // through the alias to the item this node holds, or the rate would be deferred for
    // a parent that is sitting right there under another identity.
    let west = Node::new("POS-WEST");
    let east = Node::new("POS-EAST");

    let theirs = west.db().upsert_item(&new_item("BOLT-M8", 12.0)).unwrap();
    east.db().upsert_item(&new_item("BOLT-M8", 15.0)).unwrap();
    east.apply_all(&page(&west));
    let sent: Vec<i64> = west.db().pending_sync_rows().unwrap().iter().map(|r| r.id).collect();
    west.db().mark_synced(&sent).unwrap();

    let list = west.db().default_price_list().unwrap();
    west.db()
        .set_item_prices(
            theirs.id,
            &[ItemPrice { item_id: theirs.id, price_list_id: list.id, rate: 10.5 }],
        )
        .unwrap();

    let applied = east.apply_all(&page(&west));
    let stuck: Vec<_> = applied
        .iter()
        .filter(|a| matches!(a.decision, Decision::Deferred(_) | Decision::Collision(_)))
        .collect();
    assert!(stuck.is_empty(), "the rate should have landed, not waited: {stuck:?}");

    let ours = east.db().search_item("BOLT-M8").unwrap().remove(0);
    let rows = east.db().item_prices(ours.id).unwrap();
    assert!(
        rows.iter().any(|r| r.rate == Some(10.5)),
        "against the item this node holds: {rows:?}"
    );
}

#[test]
fn two_bills_issued_the_same_number_are_refused_rather_than_fused() {
    // The other half of the rule. A catalogue row with a matching natural key is the same
    // thing; a bill with a matching number is a DIFFERENT bill, because both nodes number
    // from 0001 independently. Merging them would make the books depend on whichever
    // arrived second, so it is refused — and the operator is told which number clashed
    // rather than being left with a silent gap in the ledger.
    let web = Node::new(WEB);
    let till = Node::new(TILL);

    let bill = |node: &Node, mobile: &str, code: &str, rate: f64| {
        let mut db = node.db();
        let c = db.create_customer(&new_customer("Somebody", mobile)).unwrap();
        let i = db.upsert_item(&new_item(code, rate)).unwrap();
        db.create_invoice(&NewInvoice {
            customer_id: c.id,
            date: None,
            payment_type: "cash".into(),
            invoice_discount_type: Default::default(),
            invoice_discount_value: 0.0,
            created_by_user_id: None,
            lines: vec![NewInvoiceLine {
                item_id: i.id,
                qty: 1.0,
                rate: None,
                tax_rate: None,
                discount_type: Default::default(),
                discount_value: 0.0,
            }],
        })
        .expect("bill it")
    };

    let theirs = bill(&web, "9840011111", "WEB-ITEM", 100.0);
    let ours = bill(&till, "9840022222", "TILL-ITEM", 900.0);
    assert_eq!(
        theirs.invoice_no, ours.invoice_no,
        "both nodes number from the start of the series, which is the collision"
    );

    let applied = till.apply_all(&page(&web));
    let clash =
        applied.iter().find(|a| a.table_name == "invoices").expect("the invoice was considered");
    match &clash.decision {
        Decision::Collision(why) => {
            assert!(
                why.contains(&ours.invoice_no),
                "the message should name the number that clashed, got: {why}"
            );
        }
        other => panic!("expected a collision, got {other:?}"),
    }

    // And our own bill is untouched: still ours, still for what we billed.
    let mine = till.db().get_invoice(ours.id).unwrap().expect("our bill");
    assert_eq!(mine.grand_total, ours.grand_total, "our ledger is not rewritten");
}

#[test]
fn deleting_a_price_list_takes_its_rates_with_it_on_both_nodes() {
    // The schema says ON DELETE CASCADE, and that is not what makes this work: foreign
    // keys are off, and a cascade would delete rows without queueing anything, so the far
    // end would keep its copies and go on pricing from a list that is gone here. Each
    // dependent is tombstoned in its own right.
    let web = Node::new(WEB);
    let till = Node::new(TILL);

    let list = web.db().create_price_list("Wholesale").unwrap();
    let item = web.db().upsert_item(&new_item("ANGLE-25", 300.0)).unwrap();
    web.db()
        .set_item_prices(
            item.id,
            &[ItemPrice { item_id: item.id, price_list_id: list.id, rate: 265.0 }],
        )
        .unwrap();
    till.apply_all(&page(&web));

    let till_item = till.db().search_item("ANGLE-25").unwrap().remove(0);
    assert!(
        till.db()
            .item_prices(till_item.id)
            .unwrap()
            .iter()
            .any(|r| r.price_list.name == "Wholesale" && r.rate == Some(265.0)),
        "the till is pricing from the list before it goes"
    );

    web.db().delete_catalogue_row("price_lists", list.id, Some("discontinued")).unwrap();

    // The rate went locally, and as its own queued deletion rather than silently.
    let queued: Vec<String> =
        web.outbox().into_iter().filter(|r| r.op == "delete").map(|r| r.table_name).collect();
    assert!(
        queued.contains(&"item_prices".to_string()),
        "the rate needs a deletion of its own: {queued:?}"
    );
    assert!(queued.contains(&"price_lists".to_string()), "{queued:?}");

    till.apply_all(&page(&web));

    let lists = till.db().price_lists().unwrap();
    assert!(!lists.iter().any(|l| l.name == "Wholesale"), "the list is gone: {lists:?}");

    // And nothing is left pricing from it. Read straight from the table, because the
    // ordinary reader joins price_lists and so cannot see an orphan at all — which is
    // exactly how an orphan would go unnoticed.
    let orphans: i64 = rusqlite::Connection::open(&till.path)
        .unwrap()
        .query_row(
            "SELECT count(*) FROM item_prices
              WHERE price_list_id NOT IN (SELECT id FROM price_lists)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(orphans, 0, "a rate pointing at a list that no longer exists");
}

#[test]
fn clearing_the_demo_data_clears_it_on_the_other_node_too() {
    // Both nodes ship the same sample content, and both push it, so the two copies of
    // 'Sri Balaji Traders' are one record by mobile number. A clear that removed rows
    // locally without saying so would leave the other node holding them — and the next
    // pull would bring the samples straight back, with nobody able to work out why.
    let web = Node::new(WEB);
    let till = Node::new(TILL);

    realinvoice_core::seed::seed_demo_data(&mut web.db()).unwrap();
    realinvoice_core::seed::seed_demo_data(&mut till.db()).unwrap();
    till.apply_all(&page(&web));
    let sent: Vec<i64> = web.db().pending_sync_rows().unwrap().iter().map(|r| r.id).collect();
    web.db().mark_synced(&sent).unwrap();

    let sample = realinvoice_core::seed::demo_customers()[0].mobile.clone();
    assert!(till.customer_named(&sample).is_some(), "the till has the sample to begin with");

    let cleared = web.db().clear_demo_data().unwrap();
    assert!(cleared.customers_removed > 0, "the web cleared something");

    // The clear travelled as deletions rather than as silence.
    let deletions: Vec<String> =
        web.outbox().into_iter().filter(|r| r.op == "delete").map(|r| r.table_name).collect();
    assert!(deletions.contains(&"customers".to_string()), "{deletions:?}");
    assert!(deletions.contains(&"items".to_string()), "{deletions:?}");

    till.apply_all(&page(&web));
    assert!(
        till.customer_named(&sample).is_none(),
        "a clear on one node has to clear the other, or the samples come back"
    );
}

/* ====================================================== two nodes, two series
 *
 * Every node counts from the highest number in its own database, so two nodes that have
 * never spoken both issue RI-2026-0001 — and go on agreeing forever, because the second
 * node's bills are refused as a collision and so never reach the first to push its
 * counter along. A shop with a till and a back office could not bill from both.
 *
 * A series tag is what separates them. These are the tests that say so.
 */

#[test]
fn two_tagged_nodes_can_both_bill_without_colliding() {
    let web = Node::new(WEB);
    let till = Node::new(TILL);
    web.db().set_series_tag("W").unwrap();
    till.db().set_series_tag("T").unwrap();

    let bill = |node: &Node, mobile: &str, code: &str| {
        let mut db = node.db();
        let c = db.create_customer(&new_customer("Somebody", mobile)).unwrap();
        let i = db.upsert_item(&new_item(code, 100.0)).unwrap();
        db.create_invoice(&NewInvoice {
            customer_id: c.id,
            date: None,
            payment_type: "cash".into(),
            invoice_discount_type: Default::default(),
            invoice_discount_value: 0.0,
            created_by_user_id: None,
            lines: vec![NewInvoiceLine {
                item_id: i.id,
                qty: 1.0,
                rate: None,
                tax_rate: None,
                discount_type: Default::default(),
                discount_value: 0.0,
            }],
        })
        .expect("bill it")
    };

    let theirs = bill(&web, "9840011111", "WEB-ITEM");
    let ours = bill(&till, "9840022222", "TILL-ITEM");
    assert_ne!(theirs.invoice_no, ours.invoice_no, "two series, two numbers");
    assert!(theirs.invoice_no.starts_with("RI-W-"), "{}", theirs.invoice_no);
    assert!(ours.invoice_no.starts_with("RI-T-"), "{}", ours.invoice_no);

    // The web's bill lands on the till instead of being refused — which is the whole
    // point, and is exactly what failed before tags existed.
    let applied = till.apply_all(&page(&web));
    let stuck: Vec<_> = applied
        .iter()
        .filter(|a| matches!(a.decision, Decision::Collision(_) | Decision::Deferred(_)))
        .collect();
    assert!(stuck.is_empty(), "nothing should be refused: {stuck:?}");

    // Both bills are now on the till, under their own numbers.
    let numbers: Vec<String> = rusqlite::Connection::open(&till.path)
        .unwrap()
        .prepare("SELECT invoice_no FROM invoices ORDER BY invoice_no")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(numbers, vec![ours.invoice_no.clone(), theirs.invoice_no.clone()]);
}

#[test]
fn a_node_keeps_counting_its_own_series_and_not_the_other_nodes() {
    // The subtler half. Once the web's bills are sitting in the till's database, the
    // till's next number must still come from the till's own series: a counter that read
    // "the highest invoice number here" would jump to whatever the web had reached, and
    // the two would walk over each other from then on.
    let web = Node::new(WEB);
    let till = Node::new(TILL);
    web.db().set_series_tag("W").unwrap();
    till.db().set_series_tag("T").unwrap();

    let customer = till.db().create_customer(&new_customer("Local", "9840033333")).unwrap();
    let item = till.db().upsert_item(&new_item("LOCAL-1", 50.0)).unwrap();
    let line = || NewInvoiceLine {
        item_id: item.id,
        qty: 1.0,
        rate: None,
        tax_rate: None,
        discount_type: Default::default(),
        discount_value: 0.0,
    };
    let first = till
        .db()
        .create_invoice(&NewInvoice {
            customer_id: customer.id,
            date: None,
            payment_type: "cash".into(),
            invoice_discount_type: Default::default(),
            invoice_discount_value: 0.0,
            created_by_user_id: None,
            lines: vec![line()],
        })
        .unwrap();
    assert_eq!(first.invoice_no, format!("RI-T-{}-0001", year_of(&first.invoice_no)));

    // The web races ahead in its own series, and all of it arrives.
    let wc = web.db().create_customer(&new_customer("Local", "9840033333")).unwrap();
    let wi = web.db().upsert_item(&new_item("LOCAL-1", 50.0)).unwrap();
    for _ in 0..5 {
        web.db()
            .create_invoice(&NewInvoice {
                customer_id: wc.id,
                date: None,
                payment_type: "cash".into(),
                invoice_discount_type: Default::default(),
                invoice_discount_value: 0.0,
                created_by_user_id: None,
                lines: vec![NewInvoiceLine {
                    item_id: wi.id,
                    qty: 1.0,
                    rate: None,
                    tax_rate: None,
                    discount_type: Default::default(),
                    discount_value: 0.0,
                }],
            })
            .unwrap();
    }
    till.apply_all(&page(&web));

    // The till's next bill is 0002 in ITS series, not 0006.
    let second = till
        .db()
        .create_invoice(&NewInvoice {
            customer_id: customer.id,
            date: None,
            payment_type: "cash".into(),
            invoice_discount_type: Default::default(),
            invoice_discount_value: 0.0,
            created_by_user_id: None,
            lines: vec![line()],
        })
        .unwrap();
    assert!(
        second.invoice_no.ends_with("-0002"),
        "the till must continue its own series, got {}",
        second.invoice_no
    );
    assert!(second.invoice_no.starts_with("RI-T-"), "{}", second.invoice_no);
}

/// The financial year out of a number, so a test does not have to know today's date.
///
/// Counted from the right, because that is the one position the year holds in both
/// shapes: `RI-2026-0001` and `RI-T-2026-0001` differ at the front and agree at the back.
fn year_of(number: &str) -> String {
    number.rsplit('-').nth(1).unwrap_or_default().to_string()
}

#[test]
fn an_untagged_node_numbers_exactly_as_it_did_before_tags_existed() {
    // A shop running today has no tag and must see no change at all: its numbers are on
    // printed invoices and in filed returns.
    let shop = Node::new("SHOP");
    let customer = shop.db().create_customer(&new_customer("Walk-in", "9840044444")).unwrap();
    let item = shop.db().upsert_item(&new_item("THING-1", 10.0)).unwrap();

    let bill = shop
        .db()
        .create_invoice(&NewInvoice {
            customer_id: customer.id,
            date: None,
            payment_type: "cash".into(),
            invoice_discount_type: Default::default(),
            invoice_discount_value: 0.0,
            created_by_user_id: None,
            lines: vec![NewInvoiceLine {
                item_id: item.id,
                qty: 1.0,
                rate: None,
                tax_rate: None,
                discount_type: Default::default(),
                discount_value: 0.0,
            }],
        })
        .unwrap();

    assert_eq!(bill.invoice_no, format!("RI-{}-0001", year_of(&bill.invoice_no)));
    assert!(!bill.invoice_no.contains("--"), "no empty tag segment: {}", bill.invoice_no);
    assert_eq!(bill.invoice_no.matches('-').count(), 2, "{}", bill.invoice_no);
}

/* ============================================ a node has to know who it is
 *
 * The desktop shipped with its name as a compiled-in constant, identical on every
 * install — and never wrote it to `settings` at all, so the stamp trigger read nothing
 * and every row went out with an empty origin.
 *
 * Both halves of that matter. `Stamp` is a total order ONLY because node ids are unique:
 * two nodes writing in the same millisecond under one name compare equal, so the merge
 * answers AlreadyHave to both, each keeps its own version, and neither ever wins. An
 * empty origin is the degenerate case of the same bug.
 */

#[test]
fn a_fresh_node_names_itself_and_no_two_agree() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let mut first = Db::open(a.path().join("n.db")).unwrap();
    let mut second = Db::open(b.path().join("n.db")).unwrap();

    let one = first.ensure_node_id("POS").unwrap();
    let two = second.ensure_node_id("POS").unwrap();

    assert!(one.starts_with("POS-"), "{one}");
    assert_ne!(one, two, "two installs must not pick the same name");
}

#[test]
fn a_node_that_has_a_name_keeps_it() {
    // Called on every start, so it has to be idempotent: a till that renamed itself must
    // not be renamed back by the next launch.
    let dir = tempfile::tempdir().unwrap();
    let mut db = Db::open(dir.path().join("n.db")).unwrap();

    let generated = db.ensure_node_id("POS").unwrap();
    assert_eq!(db.ensure_node_id("POS").unwrap(), generated, "unchanged on a second call");

    db.set_node_id("counter-2").unwrap();
    assert_eq!(db.node_id().unwrap(), "COUNTER-2", "stored upper case");
    assert_eq!(db.ensure_node_id("POS").unwrap(), "COUNTER-2", "a chosen name is not replaced");
}

#[test]
fn a_named_node_stamps_its_writes_with_that_name() {
    // The half that was missing entirely: the name has to reach the `settings` row the
    // `sync_queue_stamp` trigger reads, or every row goes out stamped with nothing.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("n.db");
    let name = {
        let mut db = Db::open(&path).unwrap();
        let name = db.ensure_node_id("POS").unwrap();
        db.create_customer(&new_customer("Stamped", "9840077777")).unwrap();
        name
    };

    let db = Db::open(&path).unwrap();
    let queued = db.pending_sync_rows().unwrap();
    let row = queued.iter().find(|r| r.table_name == "customers").expect("the write was queued");
    assert_eq!(row.origin_node, name, "the row carries this node's name");
    assert!(!row.origin_node.is_empty(), "and not the empty origin that loses every tie");
}

#[test]
fn two_properly_named_nodes_can_settle_a_tie() {
    // The failure the names exist to prevent. Same table, same record, same millisecond:
    // one of them has to win, and which one does not matter so long as BOTH ends pick
    // the same one.
    let at_once = 1_765_200_000_000;
    let west = Stamp::new(at_once, "POS-K4M2PQ");
    let east = Stamp::new(at_once, "POS-R7NXBD");

    assert_ne!(west, east, "two names, two stamps");
    let winner = if west > east { &west } else { &east };

    // Both ends compute it from the same rule, so both reach the same winner.
    assert_eq!(
        merge("customers", Some(&west), &east, SyncOp::Update),
        if winner.origin_node == east.origin_node { Decision::Accept } else { Decision::Keep }
    );
    assert_eq!(
        merge("customers", Some(&east), &west, SyncOp::Update),
        if winner.origin_node == west.origin_node { Decision::Accept } else { Decision::Keep }
    );

    // And what used to happen: one name on both sides is a tie nothing breaks, so each
    // keeps its own and they stay diverged.
    let same = Stamp::new(at_once, "POS-01");
    assert_eq!(
        merge("customers", Some(&same), &same.clone(), SyncOp::Update),
        Decision::AlreadyHave
    );
}

#[test]
fn a_node_name_is_checked_before_it_can_stamp_anything() {
    let dir = tempfile::tempdir().unwrap();
    let mut db = Db::open(dir.path().join("n.db")).unwrap();

    assert!(db.set_node_id("").is_err(), "an unnamed node loses every tie");
    assert!(db.set_node_id("   ").is_err());
    assert!(db.set_node_id("POS 1").is_err(), "a space would order oddly in a tie-break");
    assert!(db.set_node_id(&"X".repeat(40)).is_err(), "too long to read off a screen");
    assert_eq!(db.set_node_id("POS-02").unwrap(), "POS-02");
}

/* ======================================================= the office cancels a bill */

#[test]
fn a_bill_the_office_cancels_is_marked_cancelled_here_and_only_once() {
    let till = Node::new("POS-01");
    let (invoice_id, invoice_uid) = {
        let mut db = till.db();
        let c = db.create_customer(&new_customer("Sri Balaji Traders", "9840012345")).unwrap();
        let i = db.upsert_item(&new_item("CEM-OPC-53", 410.0)).unwrap();
        let saved = db
            .create_invoice(&NewInvoice {
                customer_id: c.id,
                date: None,
                payment_type: "cash".into(),
                invoice_discount_type: Default::default(),
                invoice_discount_value: 0.0,
                created_by_user_id: None,
                lines: vec![NewInvoiceLine {
                    item_id: i.id,
                    qty: 1.0,
                    rate: None,
                    tax_rate: None,
                    discount_type: Default::default(),
                    discount_value: 0.0,
                }],
            })
            .unwrap();
        let conn = rusqlite::Connection::open(&till.path).unwrap();
        let uid: String = conn
            .query_row("SELECT uid FROM invoices WHERE id = ?1", [saved.id], |r| r.get(0))
            .unwrap();
        (saved.id, uid)
    };
    assert_eq!(till.db().invoice_cancellation(invoice_id).unwrap(), None);
    let queued_before = till.db().pending_sync_count().unwrap();

    // The server sends the event under the invoice's own uid.
    let cancellation = |reason: &str, ms: i64| RemoteRow {
        server_seq: 900,
        table_name: "invoice_cancellations".into(),
        uid: invoice_uid.clone(),
        op: "insert".into(),
        updated_at_ms: ms,
        origin_node: "CLOUD".into(),
        payload: serde_json::json!({
            "uid": invoice_uid,
            "invoice_uid": invoice_uid,
            "cancelled_at": "2026-12-08T11:00:00Z",
            "reason": reason,
        }),
    };

    let out = till.apply_all(&[cancellation("Billed twice", 5_000)]);
    assert_eq!(out[0].decision, Decision::Accept);
    let (at, why) = till.db().invoice_cancellation(invoice_id).unwrap().expect("cancelled");
    assert_eq!(at, "2026-12-08T11:00:00Z");
    assert_eq!(why.as_deref(), Some("Billed twice"));

    // A replay changes nothing, and nothing is queued back to the server.
    let out = till.apply_all(&[cancellation("Billed twice", 5_000)]);
    assert_eq!(out[0].decision, Decision::AlreadyHave);
    assert_eq!(till.db().pending_sync_count().unwrap(), queued_before, "nothing echoed back");

    // A later copy with another reason does not rewrite the first cancellation.
    till.apply_all(&[cancellation("Something else", 9_000)]);
    let (_, why) = till.db().invoice_cancellation(invoice_id).unwrap().unwrap();
    assert_eq!(why.as_deref(), Some("Billed twice"));
}

#[test]
fn a_cancellation_for_a_bill_this_till_never_had_is_not_an_error() {
    let till = Node::new("POS-01");
    let uid = "00000000-0000-4000-8000-00000000c0de".to_string();
    let out = till.apply_all(&[RemoteRow {
        server_seq: 1,
        table_name: "invoice_cancellations".into(),
        uid: uid.clone(),
        op: "insert".into(),
        updated_at_ms: 1,
        origin_node: "CLOUD".into(),
        payload: serde_json::json!({"uid": uid, "invoice_uid": uid, "reason": "x"}),
    }]);
    // Accepted, so the cursor moves past it; there was simply nothing to mark.
    assert_eq!(out[0].decision, Decision::Accept);
}

/* ====================================== a cancelled bill counts towards nothing */

fn credit_bill(node: &Node, mobile: &str) -> (i64, String, i64) {
    let mut db = node.db();
    let c = db.create_customer(&new_customer("Kaveri Infotech", mobile)).unwrap();
    let i = db.upsert_item(&new_item("SW-24P", 1000.0)).unwrap();
    let invoice = db
        .create_invoice(&NewInvoice {
            customer_id: c.id,
            date: None,
            payment_type: "credit".into(),
            invoice_discount_type: Default::default(),
            invoice_discount_value: 0.0,
            created_by_user_id: None,
            lines: vec![NewInvoiceLine {
                item_id: i.id,
                qty: 1.0,
                rate: None,
                tax_rate: None,
                discount_type: Default::default(),
                discount_value: 0.0,
            }],
        })
        .unwrap();
    let conn = rusqlite::Connection::open(&node.path).unwrap();
    let uid: String = conn
        .query_row("SELECT uid FROM invoices WHERE id = ?1", [invoice.id], |r| r.get(0))
        .unwrap();
    (invoice.id, uid, c.id)
}

fn cancellation(invoice_uid: &str) -> RemoteRow {
    RemoteRow {
        server_seq: 77,
        table_name: "invoice_cancellations".into(),
        uid: invoice_uid.to_string(),
        op: "insert".into(),
        updated_at_ms: 1,
        origin_node: "CLOUD".into(),
        payload: serde_json::json!({"uid": invoice_uid, "invoice_uid": invoice_uid,
                                    "cancelled_at": "2026-12-08T11:00:00Z", "reason": "Billed twice"}),
    }
}

#[test]
fn a_bill_the_office_cancels_leaves_the_figures_and_the_balance() {
    use realinvoice_core::models::DateRange;
    let till = Node::new("POS-01");
    let (invoice_id, uid, customer_id) = credit_bill(&till, "9840011111");
    let all = DateRange { from: None, to: None };

    let before = till.db().sales_summary(&all).unwrap();
    assert_eq!(before.invoice_count, 1);
    assert!(till.db().customer_balance(customer_id).unwrap() > 0.0, "a credit bill is owed");

    till.apply_all(&[cancellation(&uid)]);

    let after = till.db().sales_summary(&all).unwrap();
    assert_eq!(after.invoice_count, 0, "a cancelled bill is not a sale");
    assert_eq!(after.grand_total, 0.0);
    assert_eq!(till.db().customer_balance(customer_id).unwrap(), 0.0, "and nobody owes it");
    assert!(till.db().open_invoices(customer_id).unwrap().is_empty());

    // It is still on record, marked.
    let held = till.db().get_invoice(invoice_id).unwrap().unwrap();
    assert_eq!(held.cancel_reason.as_deref(), Some("Billed twice"));
}

#[test]
fn a_cancelled_bill_takes_no_payment_and_no_credit_note() {
    use realinvoice_core::{NewCreditNote, NewCreditNoteLine};
    let till = Node::new("POS-01");
    let (invoice_id, uid, customer_id) = credit_bill(&till, "9840022222");
    till.apply_all(&[cancellation(&uid)]);

    let paid = till.db().record_payment(&NewPayment {
        customer_id,
        invoice_id: Some(invoice_id),
        amount: 100.0,
        payment_method: "cash".into(),
        date: None,
        notes: None,
        created_by_user_id: None,
    });
    assert!(format!("{:?}", paid.unwrap_err()).contains("cancelled"));

    let line_id = till.db().invoice_lines(invoice_id).unwrap()[0].id;
    let credited = till.db().create_credit_note(&NewCreditNote {
        original_invoice_id: invoice_id,
        reason: "returned".into(),
        date: None,
        created_by_user_id: None,
        lines: vec![NewCreditNoteLine { invoice_line_id: line_id, qty: 1.0 }],
    });
    assert!(format!("{:?}", credited.unwrap_err()).contains("cancelled"));
}

/* ======================================= the office merges what a till holds as one
 *
 * One customer saved at two tills under one mobile is one record here with two uids:
 * ours, and the other till's as an alias. The back office keeps them apart until the
 * owner merges them, and a merge deletes one uid and keeps the other, naming it
 * (`merged_into`). Both arrive here as changes to the same row. An ordinary deletion of
 * either uid deletes the record; a merge into the same record only retires a uid.
 */

const MOBILE: &str = "9840055555";

/// The uid a node files its customer under for `mobile`.
fn customer_uid(node: &Node, mobile: &str) -> String {
    rusqlite::Connection::open(&node.path)
        .unwrap()
        .query_row("SELECT uid FROM customers WHERE mobile = ?1", [mobile], |r| r.get(0))
        .unwrap()
}

fn customer_row_id(node: &Node, mobile: &str) -> Option<i64> {
    node.customer_named(mobile).map(|c| c.id)
}

fn tombstones(node: &Node) -> Vec<String> {
    let conn = rusqlite::Connection::open(&node.path).unwrap();
    let mut stmt = conn
        .prepare("SELECT uid FROM deletes WHERE table_name = 'customers' ORDER BY uid")
        .unwrap();
    let uids = stmt.query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect();
    uids
}

/// A till that holds its own customer and has received another till's under the same
/// mobile, so the other's uid is an alias of its own. Returns (till, ours, theirs).
fn one_customer_two_uids() -> (Node, String, String) {
    let till = Node::new(TILL);
    let other = Node::new("POS-02");
    till.db().create_customer(&new_customer("Ravi Stores", MOBILE)).unwrap();
    other.db().create_customer(&new_customer("Ravi Stores (POS-02)", MOBILE)).unwrap();
    till.apply_all(&page(&other));

    let (ours, theirs) = (customer_uid(&till, MOBILE), customer_uid(&other, MOBILE));
    assert_ne!(ours, theirs);
    let rows: i64 = rusqlite::Connection::open(&till.path)
        .unwrap()
        .query_row("SELECT count(*) FROM customers WHERE mobile = ?1", [MOBILE], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 1, "the till holds the two as one record");
    (till, ours, theirs)
}

fn office_delete(uid: &str, at: i64) -> RemoteRow {
    RemoteRow {
        server_seq: 500,
        table_name: "customers".into(),
        uid: uid.into(),
        op: "delete".into(),
        updated_at_ms: at,
        origin_node: WEB.into(),
        payload: serde_json::json!({ "uid": uid }),
    }
}

/// The tombstone the office sends for the record a merge took away.
fn office_merge(uid: &str, kept: &str, at: i64) -> RemoteRow {
    let mut row = office_delete(uid, at);
    row.payload = serde_json::json!({ "uid": uid, "merged_into": kept });
    row
}

fn office_upsert(uid: &str, at: i64, name: &str) -> RemoteRow {
    RemoteRow {
        server_seq: 501,
        table_name: "customers".into(),
        uid: uid.into(),
        op: "update".into(),
        updated_at_ms: at,
        origin_node: WEB.into(),
        payload: serde_json::json!({
            "name": name, "mobile": MOBILE, "place_of_supply": "TN"
        }),
    }
}

/// Later than anything the two tills stamped while setting up.
fn office_now() -> i64 {
    chrono::Utc::now().timestamp_millis() + 60_000
}

#[test]
fn the_office_keeps_our_uid_and_deletes_the_alias_and_the_customer_stays() {
    let (till, ours, theirs) = one_customer_two_uids();
    let id = customer_row_id(&till, MOBILE).unwrap();
    let t = office_now();

    let out = till.apply_all(&[
        office_merge(&theirs, &ours, t),
        office_upsert(&ours, t + 1, "Ravi Stores LLP"),
    ]);
    assert!(out.iter().all(|a| a.decision == Decision::Accept), "{out:?}");

    let kept = till.customer_named(MOBILE).expect("the customer the office kept is still here");
    assert_eq!(kept.id, id, "the same row, never deleted and re-made");
    assert_eq!(kept.name, "Ravi Stores LLP", "with the office's details");
    assert_eq!(tombstones(&till), vec![theirs], "only the merged-away uid is deleted");
}

#[test]
fn the_office_keeps_the_alias_and_deletes_our_uid_and_the_customer_stays() {
    let (till, ours, theirs) = one_customer_two_uids();
    let id = customer_row_id(&till, MOBILE).unwrap();
    let t = office_now();

    let out = till.apply_all(&[
        office_merge(&ours, &theirs, t),
        office_upsert(&theirs, t + 1, "Ravi Stores LLP"),
    ]);
    assert!(out.iter().all(|a| a.decision == Decision::Accept), "{out:?}");

    let kept = till.customer_named(MOBILE).expect("still here: the far end kept its other uid");
    assert_eq!(kept.id, id, "the same row, never deleted and re-made");
    assert_eq!(kept.name, "Ravi Stores LLP");
    assert!(tombstones(&till).is_empty(), "no tombstone left beside the live row");

    // When the office later deletes the customer for good, the last uid goes and so
    // does the row.
    till.apply_all(&[office_delete(&theirs, t + 10)]);
    assert!(till.customer_named(MOBILE).is_none(), "every uid deleted, so the record is gone");
}

#[test]
fn a_stale_copy_of_a_deleted_alias_does_not_come_back_through_the_record() {
    let (till, ours, theirs) = one_customer_two_uids();
    let t = office_now();
    till.apply_all(&[
        office_merge(&theirs, &ours, t),
        office_upsert(&ours, t + 1, "Ravi Stores LLP"),
    ]);

    // A node that missed the merge pushes its old copy under the merged-away uid.
    let out = till.apply_all(&[office_upsert(&theirs, t - 5, "Ravi Stores (stale)")]);
    assert_eq!(out[0].decision, Decision::Keep, "older than that uid's tombstone");
    assert_eq!(till.customer_named(MOBILE).unwrap().name, "Ravi Stores LLP");
}

#[test]
fn an_edit_made_here_after_a_far_end_deletion_outranks_an_older_edit() {
    // A billed customer keeps its row when the far end deletes it. An edit made here
    // afterwards is the latest thing known about it, and the tombstone must not hide it.
    let till = Node::new(TILL);
    let (_invoice, _uid, customer_id) = credit_bill(&till, MOBILE);
    let uid = customer_uid(&till, MOBILE);

    // Deleted just after the bill was made, so the deletion is the later of the two and
    // is taken; then the clock is let past it, so the edit below is later still.
    let billed_at: i64 = rusqlite::Connection::open(&till.path)
        .unwrap()
        .query_row(
            "SELECT max(updated_at_ms) FROM sync_queue WHERE table_name = 'customers' AND uid = ?1",
            [&uid],
            |r| r.get(0),
        )
        .unwrap();
    let deleted_at = billed_at + 1;
    while chrono::Utc::now().timestamp_millis() <= deleted_at + 1 {
        std::thread::yield_now();
    }
    let out = till.apply_all(&[office_delete(&uid, deleted_at)]);
    assert_eq!(out[0].decision, Decision::Accept, "{out:?}");
    assert!(till.customer_named(MOBILE).is_some(), "billed, so the row stays");

    let mut edit = new_customer("Kaveri Infotech (edited here)", MOBILE);
    edit.place_of_supply = "KA".into();
    till.db().upsert_customer(&edit).unwrap();

    let out = till.apply_all(&[office_upsert(&uid, deleted_at + 1, "Kaveri (older)")]);
    assert_eq!(out[0].decision, Decision::Keep, "{out:?}");
    let held = till.db().get_customer(customer_id).unwrap().unwrap();
    assert_eq!(held.name, "Kaveri Infotech (edited here)");
}

#[test]
fn a_merge_into_a_record_held_separately_here_is_an_ordinary_deletion() {
    // This till never joined the two (the kept one is not here, or is a different row),
    // so the merged-away record is simply gone, as any deleted customer would be.
    let till = Node::new(TILL);
    till.db().create_customer(&new_customer("Ravi Stores", MOBILE)).unwrap();
    let ours = customer_uid(&till, MOBILE);

    let out = till.apply_all(&[office_merge(
        &ours,
        "0b7c6a10-0000-4000-8000-000000000001",
        office_now(),
    )]);
    assert_eq!(out[0].decision, Decision::Accept, "{out:?}");
    assert!(till.customer_named(MOBILE).is_none(), "no bills, so the row goes");
    assert_eq!(tombstones(&till), vec![ours]);
}
