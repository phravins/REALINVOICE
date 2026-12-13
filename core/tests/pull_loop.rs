//! The pull loop, over a real socket.
//!
//! Everything in `two_way_sync.rs` hands one node's change log straight to the other's
//! apply path, which proves the merge and the apply but never sends a byte. This drives
//! the actual worker against an actual HTTP server, because the parts most likely to be
//! wrong are the ones in between: does it page, does the cursor move when it should and
//! stay put when it should not, does a back office that has not built `/pull` yet leave
//! the badge alone.
//!
//! The server is hand-rolled rather than a mock framework. Part of what is under test is
//! "does the worker send the right bytes to the right path", and a framework that parses
//! the request for you tests the framework.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use realinvoice_core::sync::{self, SyncConfig, SyncHandle, ENDPOINT_KEY, TOKEN_KEY};
use realinvoice_core::Db;

/// What the fake back office saw, and what it will say next.
#[derive(Default)]
struct Script {
    /// Bodies to answer `/pull` with, in order. The last is repeated once exhausted.
    pull_replies: Vec<(u16, String)>,
    /// Answered to EVERY request, push included, ignoring `pull_replies`.
    ///
    /// For the states a server applies to the whole desk rather than to one endpoint. A
    /// paused desk is refused wherever it knocks, and a script that paused only `/pull`
    /// would let the push succeed and never reproduce the case at all.
    everything: Option<(u16, String)>,
    /// Extra response header lines, sent with every answer (`"retry-after: 7"`).
    headers: Vec<String>,
    /// Every request it received, as `(path, body)`.
    seen: Vec<(String, String)>,
    /// The lowercased header block of every request, so the token can be checked.
    heads: Vec<String>,
}

type Shared = Arc<Mutex<Script>>;

/// Serves until dropped. Returns the base URL.
async fn serve(script: Shared) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else { return };
            let script = Arc::clone(&script);
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};

                // Read headers, then exactly content-length bytes of body. Enough HTTP
                // for a client we control.
                let mut buf = Vec::new();
                let mut chunk = [0u8; 2048];
                let (head_end, len) = loop {
                    let Ok(n) = socket.read(&mut chunk).await else { return };
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(pos) = find(&buf, b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..pos]).to_lowercase();
                        let len = head
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length:"))
                            .and_then(|v| v.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        break (pos + 4, len);
                    }
                };
                while buf.len() < head_end + len {
                    let Ok(n) = socket.read(&mut chunk).await else { return };
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }

                let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                let path = head
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/")
                    .to_string();
                let body = String::from_utf8_lossy(&buf[head_end..head_end + len]).to_string();

                let (status, reply, extra) = {
                    let mut s = script.lock().unwrap();
                    let extra: String = s.headers.iter().map(|h| format!("{h}\r\n")).collect();
                    s.heads.push(head.to_lowercase());
                    s.seen.push((path.clone(), body));
                    let (status, reply) = if let Some(answer) = s.everything.clone() {
                        answer
                    } else if path.ends_with("/pull") {
                        if s.pull_replies.len() > 1 {
                            s.pull_replies.remove(0)
                        } else {
                            s.pull_replies.first().cloned().unwrap_or((404, String::new()))
                        }
                    } else {
                        // The push half. Always accepted; it is not what is under test.
                        (200, "{}".to_string())
                    };
                    (status, reply, extra)
                };

                let out = format!(
                    "HTTP/1.1 {status} OK\r\ncontent-type: application/json\r\n{extra}\
                     content-length: {}\r\nconnection: close\r\n\r\n{reply}",
                    reply.len()
                );
                let _ = socket.write_all(out.as_bytes()).await;
                let _ = socket.flush().await;
            });
        }
    });

    format!("http://{addr}")
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// A till pointed at `endpoint`, with its worker running.
fn till(endpoint: &str) -> (tempfile::TempDir, Arc<Mutex<Db>>, SyncHandle) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("till.db");
    let mut db = Db::open(&path).unwrap();
    db.set_setting("node_id", "POS-01").unwrap();
    db.set_setting(ENDPOINT_KEY, endpoint).unwrap();
    db.set_setting(TOKEN_KEY, "test-token").unwrap();

    let config = SyncConfig {
        endpoint: endpoint.to_string(),
        node_id: "POS-01".to_string(),
        token: "test-token".to_string(),
        // Short, so a test does not wait on the real two seconds.
        poll_interval: Duration::from_millis(40),
        batch_size: 100,
        max_backoff: Duration::from_millis(200),
    };

    let db = Arc::new(Mutex::new(db));
    let (handle, worker) = sync::start(Arc::clone(&db), config);
    tokio::spawn(worker);
    (dir, db, handle)
}

fn page(seq: i64, uid: &str, name: &str, more: bool) -> String {
    format!(
        r#"{{"rows":[{{"server_seq":{seq},"table_name":"customers","uid":"{uid}",
            "op":"insert","updated_at_ms":1765200000000,"origin_node":"WEB",
            "payload":{{"name":"{name}","mobile":"9{seq:09}","place_of_supply":"TN"}}}}],
            "cursor":{seq},"more":{more}}}"#
    )
}

/// Waits for a condition, or gives up. Beats a fixed sleep, which is either flaky or slow.
async fn until(mut check: impl FnMut() -> bool) -> bool {
    for _ in 0..200 {
        if check() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    false
}

#[tokio::test]
async fn a_row_the_server_offers_is_pulled_and_written() {
    let script: Shared = Arc::new(Mutex::new(Script {
        pull_replies: vec![(
            200,
            page(7, "aaaaaaaa-0000-4000-a000-000000000001", "Pulled Customer", false),
        )],
        ..Default::default()
    }));
    let url = serve(Arc::clone(&script)).await;
    let (_dir, db, _handle) = till(&url);

    let arrived =
        until(|| db.lock().unwrap().search_customer("9000000007").ok().flatten().is_some()).await;
    assert!(arrived, "the worker should have pulled and written the row");

    // And the cursor moved to what the server reported.
    assert_eq!(db.lock().unwrap().sync_cursor().unwrap(), 7);

    // It asked the right path, with the token, and said which node it is.
    let seen = script.lock().unwrap();
    assert!(
        seen.seen.iter().any(|(p, _)| p.ends_with("/pull")),
        "it should POST to /pull, saw {:?}",
        seen.seen.iter().map(|(p, _)| p).collect::<Vec<_>>()
    );
    assert!(
        seen.heads.iter().all(|h| h.contains("authorization: bearer test-token")),
        "every request must carry the node's token"
    );
    assert!(
        seen.seen.iter().any(|(p, b)| p.ends_with("/pull") && b.contains("\"node_id\":\"POS-01\"")),
        "the pull body should name the node"
    );
}

/// The point of this one is to keep `a_back_office_without_a_pull_endpoint_is_not_an_error`
/// honest. That test asserts an absence, and an absence also holds if the status is never
/// written at all. This proves the same field does get written when something is genuinely
/// wrong, so the quiet 404 is a decision and not a dead wire.
#[tokio::test]
async fn a_server_that_is_actually_broken_does_surface() {
    let script: Shared = Arc::new(Mutex::new(Script {
        pull_replies: vec![(500, "{}".to_string())],
        ..Default::default()
    }));
    let url = serve(Arc::clone(&script)).await;
    let (_dir, _db, handle) = till(&url);

    let complained = until(|| handle.status().last_error.is_some()).await;
    assert!(
        complained,
        "a 500 from /pull should reach the operator; if this fails, the quiet-404 test proves nothing"
    );
}

#[tokio::test]
async fn it_keeps_asking_while_the_server_says_there_is_more() {
    let script: Shared = Arc::new(Mutex::new(Script {
        pull_replies: vec![
            (200, page(1, "bbbbbbbb-0000-4000-a000-000000000001", "First", true)),
            (200, page(2, "bbbbbbbb-0000-4000-a000-000000000002", "Second", true)),
            (200, page(3, "bbbbbbbb-0000-4000-a000-000000000003", "Third", false)),
        ],
        ..Default::default()
    }));
    let url = serve(Arc::clone(&script)).await;
    let (_dir, db, _handle) = till(&url);

    let all_three = until(|| {
        let db = db.lock().unwrap();
        ["9000000001", "9000000002", "9000000003"]
            .iter()
            .all(|m| db.search_customer(m).ok().flatten().is_some())
    })
    .await;
    assert!(all_three, "a till that is behind should page until the server says it is done");
    assert_eq!(db.lock().unwrap().sync_cursor().unwrap(), 3);
}

#[tokio::test]
async fn the_cursor_does_not_move_past_a_row_that_is_still_waiting_for_its_parent() {
    // An invoice line whose invoice has not arrived. If the cursor advanced, the line
    // would never be offered again and a bill would quietly lose a row.
    let orphan = r#"{"rows":[{"server_seq":55,"table_name":"invoice_lines",
        "uid":"cccccccc-0000-4000-a000-000000000001","op":"insert",
        "updated_at_ms":1765200000000,"origin_node":"WEB",
        "payload":{"invoice_id_uid":"dddddddd-0000-4000-a000-000000000009",
                   "item_id_uid":"eeeeeeee-0000-4000-a000-000000000009",
                   "qty":1.0,"rate":10.0,"tax_rate":18.0,"line_total":10.0}}],
        "cursor":55,"more":false}"#;
    let script: Shared = Arc::new(Mutex::new(Script {
        pull_replies: vec![(200, orphan.to_string())],
        ..Default::default()
    }));
    let url = serve(Arc::clone(&script)).await;
    let (_dir, db, handle) = till(&url);

    // Give it several cycles to be sure it is not merely slow.
    let saw_it = until(|| !script.lock().unwrap().seen.is_empty()).await;
    assert!(saw_it, "the worker should have asked");
    tokio::time::sleep(Duration::from_millis(250)).await;

    assert_eq!(
        db.lock().unwrap().sync_cursor().unwrap(),
        0,
        "the cursor must stay put while a row is waiting for its parent"
    );
    assert!(handle.status().pull_deferred > 0, "and the status should say so");
}

#[tokio::test]
async fn a_back_office_without_a_pull_endpoint_is_not_an_error() {
    // Answering 404 is what a back office that has only implemented push does. A till
    // whose push is working perfectly must not show a fault because of it.
    let script: Shared = Arc::new(Mutex::new(Script {
        pull_replies: vec![(404, String::new())],
        ..Default::default()
    }));
    let url = serve(Arc::clone(&script)).await;
    let (_dir, _db, handle) = till(&url);

    let asked =
        until(|| script.lock().unwrap().seen.iter().any(|(p, _)| p.ends_with("/pull"))).await;
    assert!(asked);
    tokio::time::sleep(Duration::from_millis(150)).await;

    let status = handle.status();
    assert!(
        status.last_error.is_none(),
        "a 404 from /pull should stay quiet, got {:?}",
        status.last_error
    );
}

#[tokio::test]
async fn the_cursor_it_sends_is_the_one_it_has_applied() {
    let script: Shared = Arc::new(Mutex::new(Script {
        pull_replies: vec![(
            200,
            page(12, "ffffffff-0000-4000-a000-000000000001", "Cursor Check", false),
        )],
        ..Default::default()
    }));
    let url = serve(Arc::clone(&script)).await;
    let (_dir, db, _handle) = till(&url);

    let moved = until(|| db.lock().unwrap().sync_cursor().unwrap() == 12).await;
    assert!(moved, "cursor should have advanced");

    // Wait for a later request and check it carried the new cursor rather than 0.
    let asked_again = until(|| {
        script
            .lock()
            .unwrap()
            .seen
            .iter()
            .filter(|(p, b)| p.ends_with("/pull") && b.contains("\"cursor\":12"))
            .count()
            > 0
    })
    .await;
    assert!(asked_again, "the next pull should ask from where it got to");
}

/* ======================================================= auto-sync, and not
 *
 * A till can be told to sync only when asked. The point of testing this over the socket
 * rather than by reading the loop is that "does not poll" is a claim about time, and the
 * only honest way to check it is to wait and count what arrived.
 */

/// A till with auto-sync turned off before its worker starts.
fn manual_till(endpoint: &str) -> (tempfile::TempDir, Arc<Mutex<Db>>, SyncHandle) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("till.db");
    let mut db = Db::open(&path).unwrap();
    db.set_setting("node_id", "POS-MANUAL").unwrap();
    db.set_setting(ENDPOINT_KEY, endpoint).unwrap();
    db.set_setting(TOKEN_KEY, "test-token").unwrap();
    db.set_setting(realinvoice_core::sync::AUTO_KEY, "0").unwrap();

    let config = SyncConfig {
        endpoint: endpoint.to_string(),
        node_id: "POS-MANUAL".to_string(),
        token: "test-token".to_string(),
        poll_interval: Duration::from_millis(30),
        batch_size: 100,
        max_backoff: Duration::from_millis(120),
    };

    let db = Arc::new(Mutex::new(db));
    let (handle, worker) = sync::start(Arc::clone(&db), config);
    tokio::spawn(worker);
    (dir, db, handle)
}

/// A till that polls slowly, so a test can switch something off at a known point in the
/// cycle rather than hoping.
fn slow_till(endpoint: &str, poll: Duration) -> (tempfile::TempDir, Arc<Mutex<Db>>, SyncHandle) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("till.db");
    let mut db = Db::open(&path).unwrap();
    db.set_setting("node_id", "POS-SLOW").unwrap();
    db.set_setting(ENDPOINT_KEY, endpoint).unwrap();
    db.set_setting(TOKEN_KEY, "test-token").unwrap();

    let config = SyncConfig {
        endpoint: endpoint.to_string(),
        node_id: "POS-SLOW".to_string(),
        token: "test-token".to_string(),
        poll_interval: poll,
        batch_size: 100,
        max_backoff: poll,
    };

    let db = Arc::new(Mutex::new(db));
    let (handle, worker) = sync::start(Arc::clone(&db), config);
    tokio::spawn(worker);
    (dir, db, handle)
}

fn empty_page() -> String {
    r#"{"rows":[],"cursor":0,"more":false}"#.to_string()
}

fn asked_count(script: &Shared) -> usize {
    script.lock().unwrap().seen.iter().filter(|(p, _)| p.ends_with("/pull")).count()
}

#[tokio::test]
async fn a_till_on_manual_does_not_reach_out_on_its_own() {
    let script: Shared = Arc::new(Mutex::new(Script {
        pull_replies: vec![(200, empty_page())],
        ..Default::default()
    }));
    let url = serve(Arc::clone(&script)).await;
    let (_dir, _db, handle) = till_manual_wait(&script, &url).await;

    assert_eq!(asked_count(&script), 0, "nothing should have been sent");
    assert!(!handle.status().auto, "and the screen should say it is on manual");
}

/// Starts a manual till and waits out several poll intervals, so "it did not ask" means
/// "it had plenty of chances and still did not".
async fn till_manual_wait(
    script: &Shared,
    url: &str,
) -> (tempfile::TempDir, Arc<Mutex<Db>>, SyncHandle) {
    let (dir, db, handle) = manual_till(url);
    let _ = script;
    tokio::time::sleep(Duration::from_millis(400)).await;
    (dir, db, handle)
}

#[tokio::test]
async fn pressing_sync_now_works_while_on_manual() {
    // The half that makes manual usable rather than just off.
    let script: Shared = Arc::new(Mutex::new(Script {
        pull_replies: vec![(
            200,
            page(3, "11111111-0000-4000-a000-000000000001", "Asked For", false),
        )],
        ..Default::default()
    }));
    let url = serve(Arc::clone(&script)).await;
    let (_dir, db, handle) = manual_till(&url);

    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(asked_count(&script), 0, "still quiet until asked");

    handle.sync_now();
    let arrived =
        until(|| db.lock().unwrap().search_customer("9000000003").ok().flatten().is_some()).await;
    assert!(arrived, "a manual sync should actually fetch");
}

#[tokio::test]
async fn turning_auto_back_on_starts_it_polling_again() {
    // The worker parks with no timer when it is on manual, so switching back on has to
    // wake it — otherwise it would sit there until somebody pressed the button, which is
    // exactly what turning auto on was meant to stop.
    let script: Shared = Arc::new(Mutex::new(Script {
        pull_replies: vec![(200, empty_page())],
        ..Default::default()
    }));
    let url = serve(Arc::clone(&script)).await;
    let (_dir, db, handle) = manual_till(&url);

    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(asked_count(&script), 0);

    db.lock().unwrap().set_setting(realinvoice_core::sync::AUTO_KEY, "1").unwrap();
    handle.wake();

    let polling = until(|| asked_count(&script) >= 3).await;
    assert!(polling, "it should be polling on its own again, saw {}", asked_count(&script));
    assert!(handle.status().auto);
}

/// Long enough that switching a setting just after a poll lands leaves a clear gap
/// before the next timer, and short enough that the test is still quick.
const POLL: Duration = Duration::from_millis(300);

#[tokio::test]
async fn turning_auto_off_stops_the_polling() {
    let script: Shared = Arc::new(Mutex::new(Script {
        pull_replies: vec![(200, empty_page())],
        ..Default::default()
    }));
    let url = serve(Arc::clone(&script)).await;
    let (_dir, db, _handle) = slow_till(&url, POLL);

    // The bug this guards is worth exactly ONE request: the worker re-reads the setting
    // at the top of each pass, so a timer already running fires once and then the loop
    // parks itself. A test that tolerated "one in flight" could not see it at all — so
    // the switch is thrown immediately after a poll lands, when the next timer is a full
    // interval away and nothing is on the wire, and the count must not move at all.
    let started = until(|| asked_count(&script) >= 1).await;
    assert!(started, "it polls to begin with");
    let before = asked_count(&script);

    db.lock().unwrap().set_setting(realinvoice_core::sync::AUTO_KEY, "0").unwrap();
    tokio::time::sleep(POLL.mul_f32(2.5)).await;

    assert_eq!(
        asked_count(&script) - before,
        0,
        "a till switched to manual must go quiet, the timer already running included"
    );
}

/* ============================================= paused by the back office
 *
 * The other end of the switch the office turns. A 423 is not a fault and not a
 * credential problem, and treating it as either is what makes a deliberately paused
 * till look broken at the counter.
 */

#[tokio::test]
async fn a_paused_till_says_so_instead_of_looking_broken() {
    let script: Shared = Arc::new(Mutex::new(Script {
        everything: Some((
            423,
            r#"{"error":"paused","detail":"the back office has paused syncing for this desk"}"#
                .to_string(),
        )),
        ..Default::default()
    }));
    let url = serve(Arc::clone(&script)).await;
    let (_dir, _db, handle) = paused_till(&url).await;

    let status = handle.status();
    assert!(status.paused_by_office, "the till should know it has been paused");
    assert!(
        status.last_error.is_none(),
        "being paused is not a fault, got {:?}",
        status.last_error
    );
    assert!(!status.token_rejected, "and it is not a credential problem either");
    assert_eq!(
        status.consecutive_failures, 0,
        "counting it as a failure would back the worker off to five-minute retries"
    );
}

/// Stands up a till against a server that answers 423 to everything, and waits for it to
/// have tried.
async fn paused_till(url: &str) -> (tempfile::TempDir, Arc<Mutex<Db>>, SyncHandle) {
    let (dir, db, handle) = till(url);
    let saw = until(|| handle.status().paused_by_office).await;
    assert!(saw, "the worker should have reached the server");
    (dir, db, handle)
}

#[tokio::test]
async fn a_paused_till_keeps_its_queue_and_sends_it_when_the_pause_lifts() {
    // The promise the screen makes: billing is unaffected and everything waiting goes
    // when the office turns it back on. Both halves are checked here, because a pause
    // that quietly dropped the queue would look identical until somebody went looking
    // for a missing invoice.
    let script: Shared = Arc::new(Mutex::new(Script {
        everything: Some((423, r#"{"error":"paused"}"#.to_string())),
        ..Default::default()
    }));
    let url = serve(Arc::clone(&script)).await;
    let (_dir, db, handle) = paused_till(&url).await;

    // A sale made while paused.
    db.lock()
        .unwrap()
        .create_customer(&realinvoice_core::NewCustomer {
            name: "Billed While Paused".into(),
            mobile: "9840099999".into(),
            gstin: None,
            place_of_supply: "TN".into(),
            price_list_id: None,
            credit_limit: None,
            address: None,
        })
        .expect("billing is unaffected by a pause");

    let queued = db.lock().unwrap().pending_sync_count().unwrap();
    assert!(queued > 0, "the row is waiting, not lost");

    // The office turns it back on.
    {
        let mut s = script.lock().unwrap();
        s.everything = None;
        s.pull_replies = vec![(200, r#"{"rows":[],"cursor":0,"more":false}"#.to_string())];
    }
    handle.sync_now();

    let cleared = until(|| db.lock().unwrap().pending_sync_count().unwrap_or(1) == 0).await;
    assert!(cleared, "the queue should go the moment the pause lifts");
    assert!(!handle.status().paused_by_office, "and the screen should stop saying paused");
}

#[tokio::test]
async fn a_record_the_till_cannot_store_is_named_rather_than_only_counted() {
    // Found by pointing a real till at a real back office: the office sent a customer
    // with no place of supply, the till's NOT NULL constraint refused it, and the row
    // was counted and forgotten. `pull_refused` said one record had not been taken and
    // gave nobody any way to find out which — so there was nothing to be done about it,
    // and the thing that was wrong was a single field on a single row.
    //
    // The cursor still moves, deliberately: one row the office cannot phrase in terms
    // this till accepts must not stop a shop receiving everything behind it.
    let unstorable = r#"{"rows":[{"server_seq":4,"table_name":"customers",
        "uid":"e66df193-353f-40a2-93d8-27dfa8450f3c","op":"update",
        "updated_at_ms":1796966561096,"origin_node":"CLOUD",
        "payload":{"name":"Office Side Traders","mobile":"9840034343",
                   "place_of_supply":null}}],
        "cursor":4,"more":false}"#;
    let script: Shared = Arc::new(Mutex::new(Script {
        pull_replies: vec![(200, unstorable.to_string())],
        ..Default::default()
    }));
    let url = serve(Arc::clone(&script)).await;
    let (_dir, db, handle) = till(&url);

    let reported = until(|| handle.status().last_apply_error.is_some()).await;
    assert!(reported, "the till must say which record it could not store");

    let said = handle.status().last_apply_error.unwrap();
    assert!(said.contains("customers"), "it should name the table: {said}");
    assert!(said.contains("e66df193"), "and the record: {said}");
    assert!(
        said.to_lowercase().contains("place_of_supply"),
        "and why, so it can be put right: {said}"
    );

    // A report of a real loss, not a warning about something that worked anyway.
    assert!(db.lock().unwrap().search_customer("9840034343").unwrap().is_none());
    assert!(handle.status().pull_refused > 0, "still counted as well as named");
}

/* ============================================= the back office is busy
 *
 * A 429 means this till sent more than its share this minute, and the answer says how
 * long to wait. Like a pause it is not a fault: nothing is lost, nothing needs doing, and
 * backing off further than asked would only hold the queue up.
 */

fn busy(retry_after: Option<&str>) -> Shared {
    Arc::new(Mutex::new(Script {
        everything: Some((429, r#"{"error":"rate_limited"}"#.to_string())),
        headers: retry_after.map(|s| vec![format!("retry-after: {s}")]).unwrap_or_default(),
        ..Default::default()
    }))
}

#[tokio::test]
async fn a_busy_back_office_is_waited_on_not_reported_as_a_fault() {
    let script = busy(Some("7"));
    let url = serve(Arc::clone(&script)).await;
    let (_dir, _db, handle) = till(&url);

    assert!(
        until(|| handle.status().office_busy).await,
        "the till should know it was told to wait"
    );
    let status = handle.status();
    assert!(status.last_error.is_none(), "busy is not a fault, got {:?}", status.last_error);
    assert_eq!(status.consecutive_failures, 0, "and not a failure to back off from");
    assert_eq!(status.retry_in_seconds, 7, "it waits as long as it was asked");

    // On a 40 ms poll it would knock a dozen more times in half a second. It does not.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(script.lock().unwrap().seen.len(), 1, "nothing more until the wait is over");
}

#[tokio::test]
async fn the_wait_is_a_minute_when_unsaid_and_never_more_than_five() {
    for (header, expected) in [(None, 60), (Some("86400"), 300), (Some("soon"), 60)] {
        let url = serve(busy(header)).await;
        let (_dir, _db, handle) = till(&url);
        assert!(until(|| handle.status().office_busy).await);
        assert_eq!(handle.status().retry_in_seconds, expected, "retry-after {header:?}");
    }
}

#[tokio::test]
async fn the_queue_goes_once_the_office_has_room_again() {
    let script = busy(Some("120"));
    let url = serve(Arc::clone(&script)).await;
    let (_dir, db, handle) = till(&url);
    assert!(until(|| handle.status().office_busy).await);

    db.lock()
        .unwrap()
        .create_customer(&realinvoice_core::NewCustomer {
            name: "Billed While Busy".into(),
            mobile: "9840088888".into(),
            gstin: None,
            place_of_supply: "TN".into(),
            price_list_id: None,
            credit_limit: None,
            address: None,
        })
        .expect("billing is unaffected");

    {
        let mut s = script.lock().unwrap();
        s.everything = None;
        s.headers.clear();
        s.pull_replies = vec![(200, empty_page())];
    }
    // Sync Now does not wait out the two minutes: a person asked.
    handle.sync_now();

    let cleared = until(|| db.lock().unwrap().pending_sync_count().unwrap_or(1) == 0).await;
    assert!(cleared, "the queue should go as soon as there is room");
    assert!(!handle.status().office_busy, "and the screen should stop saying busy");
}

#[tokio::test]
async fn a_busy_answer_to_a_pull_leaves_the_cursor_where_it_was() {
    let script: Shared = Arc::new(Mutex::new(Script {
        pull_replies: vec![(429, r#"{"error":"rate_limited"}"#.to_string())],
        headers: vec!["retry-after: 5".to_string()],
        ..Default::default()
    }));
    let url = serve(Arc::clone(&script)).await;
    let (_dir, db, handle) = till(&url);

    assert!(until(|| handle.status().office_busy).await, "a busy pull is a wait too");
    let status = handle.status();
    assert!(status.last_error.is_none(), "{:?}", status.last_error);
    assert_eq!(status.retry_in_seconds, 5);
    assert_eq!(db.lock().unwrap().sync_cursor().unwrap(), 0, "the same page is asked for again");
}
