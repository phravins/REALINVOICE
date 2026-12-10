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

    /// Like `apply_all`, but a row the node refuses with an error is skipped, as the
    /// worker does.
    fn apply_all_lenient(&self, rows: &[RemoteRow]) {
        let mut db = self.db();
        for r in rows {
            let _ = db.apply_remote(r);
        }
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

/* ======================================== customers merged in the back office */

#[test]
fn a_customer_merged_away_in_the_office_becomes_the_one_it_kept() {
    let till = Node::new("POS-02");
    // This till billed its own record of the person.
    let (invoice_id, _uid, local_id) = credit_bill(&till, "9840099999");
    let conn = rusqlite::Connection::open(&till.path).unwrap();
    let local_uid: String = conn
        .query_row("SELECT uid FROM customers WHERE id = ?1", [local_id], |r| r.get(0))
        .unwrap();

    // The office merged it into another till's record of the same person: this till
    // hears that its record was deleted (kept here, its bill points at it), then
    // receives the record the office kept, under the same mobile.
    let kept_uid = "00000000-0000-4000-8000-00000000beef".to_string();
    let out = till.apply_all(&[
        RemoteRow {
            server_seq: 1,
            table_name: "customers".into(),
            uid: local_uid.clone(),
            op: "delete".into(),
            updated_at_ms: 4_000_000_000_000,
            origin_node: "CLOUD".into(),
            payload: serde_json::json!({"uid": local_uid}),
        },
        RemoteRow {
            server_seq: 2,
            table_name: "customers".into(),
            uid: kept_uid.clone(),
            op: "update".into(),
            updated_at_ms: 4_000_000_000_001,
            origin_node: "CLOUD".into(),
            payload: serde_json::json!({"uid": kept_uid, "name": "Kaveri Infotech LLP",
                                        "mobile": "9840099999", "place_of_supply": "KA"}),
        },
    ]);
    assert!(out.iter().all(|a| a.decision == Decision::Accept), "{out:?}");

    let (id, uid, name): (i64, String, String) = conn
        .query_row("SELECT id, uid, name FROM customers WHERE mobile = '9840099999'", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap();
    assert_eq!(id, local_id, "the same local row, so its bills stay with it");
    assert_eq!(uid, kept_uid, "now under the identity every node agrees on");
    assert_eq!(name, "Kaveri Infotech LLP");
    assert_eq!(till.db().get_invoice(invoice_id).unwrap().unwrap().customer_id, local_id);
}

#[test]
fn a_live_customer_with_the_same_mobile_is_never_taken_over() {
    let till = Node::new("POS-03");
    let (_invoice, _uid, local_id) = credit_bill(&till, "9840088888");
    let conn = rusqlite::Connection::open(&till.path).unwrap();
    let before: String = conn
        .query_row("SELECT uid FROM customers WHERE id = ?1", [local_id], |r| r.get(0))
        .unwrap();

    let other = "00000000-0000-4000-8000-0000000000aa".to_string();
    till.apply_all_lenient(&[RemoteRow {
        server_seq: 1,
        table_name: "customers".into(),
        uid: other.clone(),
        op: "update".into(),
        updated_at_ms: 1,
        origin_node: "POS-09".into(),
        payload: serde_json::json!({"uid": other, "name": "Someone Else", "mobile": "9840088888"}),
    }]);

    let after: String = conn
        .query_row("SELECT uid FROM customers WHERE id = ?1", [local_id], |r| r.get(0))
        .unwrap();
    assert_eq!(before, after, "two live records are for a person to merge, not the sync");
}
