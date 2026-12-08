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

                let (status, reply) = {
                    let mut s = script.lock().unwrap();
                    s.heads.push(head.to_lowercase());
                    s.seen.push((path.clone(), body));
                    if path.ends_with("/pull") {
                        if s.pull_replies.len() > 1 {
                            s.pull_replies.remove(0)
                        } else {
                            s.pull_replies.first().cloned().unwrap_or((404, String::new()))
                        }
                    } else {
                        // The push half. Always accepted; it is not what is under test.
                        (200, "{}".to_string())
                    }
                };

                let out = format!(
                    "HTTP/1.1 {status} OK\r\ncontent-type: application/json\r\n\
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

    let arrived = until(|| {
        db.lock().unwrap().search_customer("9000000007").ok().flatten().is_some()
    })
    .await;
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
        seen.seen
            .iter()
            .any(|(p, b)| p.ends_with("/pull") && b.contains("\"node_id\":\"POS-01\"")),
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

    let asked = until(|| script.lock().unwrap().seen.iter().any(|(p, _)| p.ends_with("/pull"))).await;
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
