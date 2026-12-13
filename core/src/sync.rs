//! The outbound push worker.
//!
//! Every write to `customers`, `items`, `invoices` or `invoice_lines` already drops a row
//! into `sync_queue` inside the same transaction, carrying the full record as JSON.
//! Nothing consumed that queue until now. This module drains it.
//!
//! # The one rule
//!
//! **Billing never waits for the network.** The worker owns no part of the write path: it
//! takes the shared connection only long enough to read a batch or mark one sent, and it
//! holds nothing across an HTTP call. A cloud that is down, slow, or wrong is a queue that
//! grows — never a till that stops. Everything below follows from that.
//!
//! # What gets sent
//!
//! One POST per batch, oldest row first. Order is load-bearing rather than tidy: a
//! customer is queued before the invoice that references it and an invoice before its
//! lines, so sending in insertion order means the far end never sees a row whose parent
//! has not arrived. A failed batch is retried as the same batch, so that order survives.
//!
//! The wire format is documented in `docs/sync-protocol.md` and pinned by tests. The
//! Back-Office Web does not exist yet, so nothing has been matched against real Ecto
//! schemas — the contract in that document is the thing stage 2 should be built against,
//! not the other way round.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::db::Db;
use crate::error::Result;
use crate::models::{SyncOp, SyncQueueRow};

/// Rows per POST. A counter that has been offline all day should catch up in several
/// modest requests rather than one that times out halfway through.
pub const DEFAULT_BATCH_SIZE: usize = 50;

/// How often the worker looks for work when everything is healthy.
pub const DEFAULT_POLL_SECONDS: u64 = 2;

/// How many pages one pull will take before letting the push side have a turn.
///
/// A till that has been off for a week catches up over several cycles rather than one
/// long one, and a server that always claims there is more cannot hold the worker here
/// and starve everything else.
pub const MAX_PULL_PAGES: usize = 20;

/// The ceiling on backoff. Long enough to stop hammering a dead endpoint, short enough
/// that a till which has been offline overnight recovers on its own within minutes of the
/// link coming back.
pub const MAX_BACKOFF_SECONDS: u64 = 300;

/// Settings keys. Stored in core's `settings` table — this node's own SQLite file — so
/// they survive a restart and are editable from the Sync screen without a rebuild.
///
/// The token is a credential issued to this node and belongs nowhere else: not in source,
/// not in a config file that could be committed, and not in any log line. There is no
/// default and no fallback. A node with no token does not sync.
pub const ENDPOINT_KEY: &str = "sync.endpoint";
pub const TOKEN_KEY: &str = "sync.token";
/// The secret this node signs its requests with, issued by the back office alongside the
/// token. Optional: a node without one sends unsigned requests, which a back office that
/// requires signing refuses.
pub const SIGNING_SECRET_KEY: &str = "sync.signing_secret";

/// Whether the worker syncs on its own schedule. `"0"` means only when asked.
///
/// A setting rather than a field on `SyncConfig`, and re-read on every pass, because the
/// Sync screen can change it while the worker is parked — and a worker that cached it
/// would go on sleeping through a change meant to wake it.
pub const AUTO_KEY: &str = "sync.auto";

/// Reads the auto-sync setting. Absent means on: a till that has never been told
/// otherwise should keep itself up to date.
pub fn auto_enabled(db: &Db) -> bool {
    !matches!(db.get_setting(AUTO_KEY).ok().flatten().as_deref(), Some("0"))
}

/// How the worker is configured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncConfig {
    /// Where batches are POSTed. Empty means "not configured yet", and the worker idles
    /// instead of failing in a loop against a URL nobody set.
    pub endpoint: String,
    /// Which till this is. Travels in the body and in a header.
    pub node_id: String,
    /// The credential the back office issued for this node. Empty means none has been
    /// entered, and the worker does not attempt anything — sending an empty bearer would
    /// be a request that can only ever be rejected.
    pub token: String,
    pub poll_interval: Duration,
    pub batch_size: usize,
    pub max_backoff: Duration,
}

impl SyncConfig {
    /// Reads what is stored, falling back to the defaults above.
    pub fn load(db: &Db, node_id: &str) -> Result<Self> {
        Ok(Self {
            endpoint: db.get_setting(ENDPOINT_KEY)?.unwrap_or_default(),
            node_id: node_id.to_string(),
            token: db.get_setting(TOKEN_KEY)?.unwrap_or_default(),
            poll_interval: Duration::from_secs(DEFAULT_POLL_SECONDS),
            batch_size: DEFAULT_BATCH_SIZE,
            max_backoff: Duration::from_secs(MAX_BACKOFF_SECONDS),
        })
    }
}

/// What the badge and the Sync screen read. Cheap to clone; never holds the database.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncStatus {
    /// Rows taken from the back office on the last pull.
    pub last_pulled: u32,
    /// Rows held back because a parent had not arrived. Not an error: they are offered
    /// again on the next pull, and the cursor does not move past them.
    pub pull_deferred: u32,
    /// Rows the merge would not take. A ledger row the far end tried to delete, or a
    /// table this node does not sync. Worth showing, because it means the two ends
    /// disagree about something.
    pub pull_refused: u32,
    /// True once the back office has answered 423: it has asked this till to stop
    /// sending for a while.
    ///
    /// Not an error and not a credential problem, so it is neither. The till keeps
    /// billing, the queue keeps filling, and everything goes the moment the office turns
    /// it back on — which is why this says so plainly instead of showing a fault.
    pub paused_by_office: bool,
    /// True while the back office has answered 429: this till sent more than its share
    /// of requests this minute, and has been told how long to wait.
    ///
    /// Like a pause, not a fault. Nothing is lost and nothing needs doing: the worker
    /// waits as long as it was asked ([`SyncStatus::retry_in_seconds`] counts it down)
    /// and carries on. Shown as a fault, it would send somebody hunting for a problem.
    pub office_busy: bool,
    /// Whether the worker is syncing on its own schedule, or only when asked.
    ///
    /// Shown rather than assumed: a till that is deliberately on manual looks exactly
    /// like a till that is silently broken, and the difference matters at the counter.
    pub auto: bool,
    /// The last natural-key clash, in the words the Sync screen should show.
    ///
    /// Kept as a message and not just a count because this is the one outcome a person
    /// has to act on: two documents have been issued the same number, which sync cannot
    /// settle for them. Counted in `pull_refused` as well, so the badge still shows that
    /// something did not land.
    pub last_collision: Option<String>,
    /// The last row the back office sent that this till could not store, in the words
    /// the Sync screen should show.
    ///
    /// `pull_refused` counts these; this says which one and why. A count tells somebody
    /// that a record went missing and gives them no way to find out which, so there is
    /// nothing they can do about it — and the thing that goes wrong here is usually one
    /// field on one record, which is a five-second fix once you know.
    pub last_apply_error: Option<String>,
    pub endpoint: String,
    pub node_id: String,
    /// Rows still waiting, as of the last poll.
    pub pending: i64,
    /// Local time of the last batch the far end accepted, `YYYY-MM-DD HH:MM:SS`.
    pub last_success: Option<String>,
    /// Rows accepted in that batch.
    pub last_batch: usize,
    /// Why the last attempt failed, in the words the screen should show.
    pub last_error: Option<String>,
    /// Failed attempts since the last success. Zero when healthy.
    pub consecutive_failures: u32,
    /// Seconds the worker is currently waiting before its next attempt.
    pub retry_in_seconds: u64,
    /// False until an endpoint is configured.
    pub configured: bool,
    /// Whether a token has been entered for this node. The token itself is never put in
    /// here: this struct crosses into JavaScript, and a credential that reaches the
    /// frontend can be read out of it.
    pub token_set: bool,
    /// The last four characters, for somebody checking they pasted the right one.
    pub token_hint: Option<String>,
    /// True once the back office has answered 401. The worker stops attempting: a
    /// revoked token will not become valid by being sent again, and a till retrying a
    /// rejected credential every ten seconds is noise at both ends. Cleared when a new
    /// token is saved, or when somebody presses Sync Now.
    pub token_rejected: bool,
    /// Whether a signing secret is stored. Never the secret itself.
    #[serde(default)]
    pub signing_set: bool,
    /// How often the worker polls when healthy, so the UI can decide what "recent" means
    /// without hardcoding a number the worker owns.
    pub poll_seconds: u64,
}

impl SyncStatus {
    fn new(config: &SyncConfig) -> Self {
        Self {
            last_pulled: 0,
            pull_deferred: 0,
            pull_refused: 0,
            paused_by_office: false,
            office_busy: false,
            auto: true,
            last_collision: None,
            last_apply_error: None,
            endpoint: config.endpoint.clone(),
            node_id: config.node_id.clone(),
            pending: 0,
            last_success: None,
            last_batch: 0,
            last_error: None,
            consecutive_failures: 0,
            retry_in_seconds: 0,
            configured: !config.endpoint.trim().is_empty(),
            token_set: !config.token.trim().is_empty(),
            token_hint: token_hint(&config.token),
            token_rejected: false,
            signing_set: false,
            poll_seconds: config.poll_interval.as_secs().max(1),
        }
    }
}

/// The tail of a token, for somebody checking they pasted the right one.
///
/// Never the whole thing. Four characters is enough to tell two tokens apart by eye and
/// not enough to use, and a token short enough that four characters would give it away is
/// hidden completely.
pub fn token_hint(token: &str) -> Option<String> {
    let token = token.trim();
    if token.is_empty() {
        return None;
    }
    if token.chars().count() <= 8 {
        return Some("••••".to_string());
    }
    let tail: String = token.chars().skip(token.chars().count() - 4).collect();
    Some(format!("••••{tail}"))
}

/// One queued row, as it goes over the wire.
///
/// `payload` is the record itself, re-parsed from the stored JSON rather than passed
/// through as a string, so the far end receives an object and not a quoted blob.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncEnvelopeRow {
    /// The queue row's id on this node. Stable, and what makes a retry idempotent: the
    /// far end can key on `(node_id, id)` to recognise a batch it has already taken.
    pub id: i64,
    pub table_name: String,
    pub row_id: i64,
    pub op: String,
    pub recorded_at: String,
    pub payload: serde_json::Value,
    /// The row's global identity, the key every node files it under. Also copied into
    /// `payload`. Absent only for a row queued before migration 014.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<String>,
    /// The write's place in the logical clock (see [`Stamp`]). The far end compares it
    /// with what it holds, so a stale edit cannot overwrite a newer one.
    #[serde(default)]
    pub updated_at_ms: i64,
    /// The node that wrote it. The back office takes the authenticated node instead;
    /// this is sent so the two can be checked against each other.
    #[serde(default)]
    pub origin_node: String,
}

impl SyncEnvelopeRow {
    /// Fails only if a queued payload is not valid JSON, which would mean something wrote
    /// the queue without going through `enqueue`.
    fn from_row(row: &SyncQueueRow) -> std::result::Result<Self, String> {
        let mut payload: serde_json::Value = serde_json::from_str(&row.payload_json)
            .map_err(|e| format!("queue row {} holds invalid JSON: {e}", row.id))?;
        // The stored payload is the record as its struct serialises, which does not carry
        // the uid. Without it in the payload too, a far end that reads only the payload
        // would file the row under an identity of its own invention.
        if let (Some(uid), Some(object)) = (&row.uid, payload.as_object_mut()) {
            object.entry("uid").or_insert_with(|| serde_json::Value::String(uid.clone()));
        }
        Ok(Self {
            id: row.id,
            table_name: row.table_name.clone(),
            row_id: row.row_id,
            op: row.op.clone(),
            recorded_at: row.created_at.clone(),
            payload,
            uid: row.uid.clone(),
            updated_at_ms: row.updated_at_ms,
            origin_node: row.origin_node.clone(),
        })
    }
}

/// The POST body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncBatch {
    pub node_id: String,
    pub sent_at: String,
    pub rows: Vec<SyncEnvelopeRow>,
}

impl SyncBatch {
    /// Builds the body for a batch of queued rows.
    pub fn build(node_id: &str, rows: &[SyncQueueRow]) -> std::result::Result<Self, String> {
        Ok(Self {
            node_id: node_id.to_string(),
            sent_at: chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%:z").to_string(),
            rows: rows
                .iter()
                .map(SyncEnvelopeRow::from_row)
                .collect::<std::result::Result<_, _>>()?,
        })
    }

    /// The queue ids this batch covers, to mark once it is accepted.
    pub fn ids(&self) -> Vec<i64> {
        self.rows.iter().map(|r| r.id).collect()
    }
}

/* ============================================================== two-way merge
 *
 * Going both ways needs an answer to one question that a one-way push never asked: when
 * a row arrives from the far end and we already have that row, which one is right?
 *
 * The answer is not the same for every table, and getting that wrong is how a sync
 * corrupts a shop's books. So the tables are split in two, by what kind of statement the
 * record is.
 */

/// What kind of statement a table's rows make.
///
/// This is the distinction the whole merge turns on, and it is a domain fact rather than
/// a technical one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordClass {
    /// **A record of something that happened.** An invoice was issued. Money was taken.
    /// Stock moved. These are written once and never edited, because the event they
    /// describe is over — you do not amend a bill the customer is holding, you issue a
    /// credit note, which is another ledger row.
    ///
    /// Two nodes therefore cannot disagree about one: whoever wrote it is the only one
    /// who ever will. The merge for a ledger row is simply "do I already have this?".
    Ledger,

    /// **A record of how things are now.** A customer's phone number. An item's rate. A
    /// quotation still being negotiated. These are edited, by either side, repeatedly.
    ///
    /// Here disagreement is real and has to be resolved — see [`merge`].
    Catalogue,
}

/// Which class a table belongs to. Unknown tables are treated as catalogue, which is the
/// cautious answer: it resolves by clock rather than refusing, so a table added on the
/// web before it exists here still syncs instead of silently dropping.
pub fn class_of(table: &str) -> RecordClass {
    match table {
        "invoices" | "invoice_lines" | "credit_notes" | "credit_note_lines" | "payments"
        | "stock_movements" | "purchases" | "purchase_lines" => RecordClass::Ledger,
        _ => RecordClass::Catalogue,
    }
}

/// Where a row sits in the logical clock.
///
/// Not a wall clock. Two tills and a web server do not agree on the time, and NTP is not
/// a thing a hardware shop runs. What this gives is a *total order that both ends compute
/// identically* — which is all a merge needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stamp {
    /// Milliseconds since the epoch, as the writing node saw it. Milliseconds rather than
    /// seconds because two edits to one customer inside the same second are ordinary, and
    /// a clock that cannot separate them falls through to the tie-break far too often.
    pub updated_at_ms: i64,
    /// The node that wrote it. The tie-break, and the reason this ordering is total:
    /// node ids are unique, so no two distinct writes can compare equal.
    pub origin_node: String,
}

impl Stamp {
    pub fn new(updated_at_ms: i64, origin_node: impl Into<String>) -> Self {
        Self { updated_at_ms, origin_node: origin_node.into() }
    }
}

impl PartialOrd for Stamp {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Stamp {
    /// Time first, then node id.
    ///
    /// The node tie-break is not arbitrary dressing: without it, two nodes that wrote in
    /// the same millisecond would each keep their own version and the two databases would
    /// stay different forever, each believing it had converged. With it, both sides pick
    /// the same winner without asking a server, because both are comparing the same two
    /// strings.
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.updated_at_ms
            .cmp(&other.updated_at_ms)
            .then_with(|| self.origin_node.cmp(&other.origin_node))
    }
}

/// What to do with an incoming row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Write it. Either we have never seen it, or it is newer than what we hold.
    Accept,
    /// Keep ours. Theirs is older.
    Keep,
    /// Ours already is theirs. Not an error — a batch is retried whenever a response is
    /// lost, so seeing the same row twice is the normal case, not the exceptional one.
    AlreadyHave,
    /// Not allowed, and the reason. The row is dropped and the operator is told.
    Refuse(&'static str),
    /// A different record here already holds the natural key this row arrived with.
    ///
    /// Only ever a ledger row: for a catalogue row the same natural key means the same
    /// thing, and the two identities are aliased instead. Two bills with one number are
    /// two bills, and fusing them would make the books depend on whichever arrived
    /// second. So it is refused, loudly, naming the number — a serial collision is a
    /// numbering problem for a person to settle, not something sync can paper over.
    Collision(String),
    /// The row names a parent that has not arrived yet, so it waits for the next pull.
    /// Carries the table it is waiting on. Not an error: the server orders a page
    /// parents-first, but a page boundary can still fall between a parent and its child.
    Deferred(String),
}

/// Decides one row.
///
/// `local` is `None` when we hold no such row — which covers both "never seen" and
/// "deleted here", because the caller checks tombstones first and passes the tombstone's
/// stamp as `local` when there is one. That is what stops a deleted customer being
/// resurrected by a till that was offline when the deletion happened and still holds the
/// old row: the tombstone is newer, so the stale insert loses.
pub fn merge(table: &str, local: Option<&Stamp>, incoming: &Stamp, op: SyncOp) -> Decision {
    match (class_of(table), local) {
        // Nothing here yet. Take whatever it is — including a deletion, which is recorded
        // as a tombstone so that a late-arriving insert of the same row loses to it.
        (_, None) => Decision::Accept,

        // A ledger row we already hold. It cannot have changed, because nothing edits
        // one, so this is a replay and there is nothing to do.
        (RecordClass::Ledger, Some(_)) => match op {
            SyncOp::Insert | SyncOp::Update => Decision::AlreadyHave,
            // Refusing rather than obeying. A bill, a payment or a stock movement is the
            // shop's evidence of what happened; if it was wrong the remedy is a credit
            // note or an adjustment, each of which is its own ledger row and leaves the
            // original standing. A sync that could erase one would make the books
            // depend on whatever the network last delivered.
            SyncOp::Delete => Decision::Refuse(
                "a ledger record cannot be deleted by sync — issue a credit note or an \
                 adjustment instead",
            ),
        },

        // A catalogue row we already hold. Later wins; equal means it is ours already.
        (RecordClass::Catalogue, Some(ours)) => match incoming.cmp(ours) {
            std::cmp::Ordering::Greater => Decision::Accept,
            std::cmp::Ordering::Less => Decision::Keep,
            std::cmp::Ordering::Equal => Decision::AlreadyHave,
        },
    }
}

/* ============================================================ applying a pull
 *
 * The other half of going both ways: taking a row the far end wrote and putting it here.
 *
 * This deliberately does NOT go through the ordinary write paths. `create_customer` and
 * friends validate, allocate numbers, recompute balances and — crucially — write to the
 * change log. Running a pulled row through them would queue it straight back to the
 * server, which would hand it to the next node, which would queue it again: the row would
 * circulate forever, growing a log entry on every hop. So an applied row is written
 * directly, under the uid the far end gave it, and nothing is logged.
 */

/// One row as the far end sent it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteRow {
    /// The server's own sequence number. Monotonic across every node, and what the cursor
    /// counts — not a timestamp, because the ordering that matters for "have I seen this"
    /// is the server's, while the ordering that matters for "which is newer" is the
    /// logical clock below.
    pub server_seq: i64,
    pub table_name: String,
    pub uid: String,
    pub op: String,
    pub updated_at_ms: i64,
    pub origin_node: String,
    pub payload: serde_json::Value,
}

impl RemoteRow {
    pub fn stamp(&self) -> Stamp {
        Stamp::new(self.updated_at_ms, self.origin_node.clone())
    }

    pub fn sync_op(&self) -> std::result::Result<SyncOp, String> {
        match self.op.as_str() {
            "insert" => Ok(SyncOp::Insert),
            "update" => Ok(SyncOp::Update),
            "delete" => Ok(SyncOp::Delete),
            other => Err(format!("unknown op {other:?}")),
        }
    }
}

/// What a pull asks for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PullRequest {
    pub node_id: String,
    /// The highest `server_seq` this node has applied. The server returns what comes
    /// after it. Starts at 0, which asks for everything.
    pub cursor: i64,
}

/// What a pull answers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PullResponse {
    pub rows: Vec<RemoteRow>,
    /// The server's highest sequence as of this answer. The node stores it only once
    /// every row in `rows` has been applied, so an interrupted pull is simply repeated.
    pub cursor: i64,
    /// Whether more is waiting. A till that has been off for a week pulls in pages
    /// rather than in one request that times out.
    #[serde(default)]
    pub more: bool,
}

/// What became of one applied row, for the operator and for the tests.
#[derive(Debug, Clone, PartialEq)]
pub struct Applied {
    pub uid: String,
    pub table_name: String,
    pub decision: Decision,
}

/* ================================================== what each synced table is
 *
 * One declaration, read by both directions.
 *
 * Going out, `enqueue` uses `parents` to write each foreign key's UID alongside its
 * integer id, because the far end cannot do anything with our integer. Coming in, the
 * apply path uses the same list to turn those UIDs back into local ids. Declaring it
 * once is what keeps the two halves from disagreeing — a parent added to one and not the
 * other is a row that silently fails to land.
 *
 * Columns are NOT listed. They are read from the database with `PRAGMA table_info`, so a
 * migration that adds a field gets it synced without anybody remembering to come back
 * here. What is listed is only what cannot be derived: who the parents are, and which
 * columns belong to this node alone.
 */
pub struct TableSpec {
    pub table: &'static str,
    /// `(our column, the table it points at)`. The payload carries `<column>_uid`.
    pub parents: &'static [(&'static str, &'static str)],
    /// The columns that identify this row in the real world, rather than in a database.
    ///
    /// Every one of these is a UNIQUE constraint in the schema, which is the whole
    /// problem: two nodes that independently recorded the same real thing hold two rows
    /// with two uids and one natural key, and the second to arrive used to fail on the
    /// constraint. What this list means depends on the record class, and
    /// `Db::apply_remote` is where that is decided:
    ///
    ///   catalogue — a match is the same thing recorded twice, so the two identities are
    ///               aliased to each other and the contents merged as usual.
    ///   ledger    — a match is two different documents issued the same number, which
    ///               must never be merged: a bill is evidence. The row is refused and
    ///               the operator is told which number clashed.
    ///
    /// Empty where the table has no natural key, which is every line-item table: a line
    /// is identified by its position in the document above it and by nothing else.
    pub natural_key: &'static [&'static str],
    /// Columns at most one row in the table may have set, enforced by a partial unique
    /// index rather than by anything the apply path could discover.
    ///
    /// `price_lists.is_default` is the only one. An arriving row that claims the flag has
    /// to take it from whoever holds it here, in the same transaction — otherwise the
    /// write is rejected by the index and the row is lost, which is what happens when
    /// two nodes each have exactly one default and they are not the same list.
    pub exclusive: &'static [&'static str],
    /// Columns never taken from a pulled row, because they mean something different here
    /// than they do there.
    pub local_only: &'static [&'static str],
}

/// Every table that syncs, with the two things that cannot be read off the schema.
///
/// Order matters: a page is applied in this order, so a parent is written before the
/// child that points at it.
pub const SYNC_TABLES: &[TableSpec] = &[
    TableSpec {
        table: "price_lists",
        parents: &[],
        natural_key: &["name"],
        exclusive: &["is_default"],
        local_only: &[],
    },
    TableSpec {
        table: "customers",
        parents: &[("price_list_id", "price_lists")],
        natural_key: &["mobile"],
        exclusive: &[],
        local_only: &[],
    },
    TableSpec {
        table: "items",
        parents: &[],
        natural_key: &["item_code"],
        // This node's own count of its own shelves. Taking the far end's would overwrite
        // what is actually here with what is somewhere else; stock moves by movements,
        // and those sync as their own rows.
        exclusive: &[],
        local_only: &["stock_quantity"],
    },
    TableSpec {
        table: "item_prices",
        parents: &[("item_id", "items"), ("price_list_id", "price_lists")],
        natural_key: &["item_id", "price_list_id"],
        exclusive: &[],
        local_only: &[],
    },
    TableSpec {
        table: "invoices",
        parents: &[("customer_id", "customers")],
        natural_key: &["invoice_no"],
        // Whether THIS node has pushed the row yet. Nothing to do with the far end.
        exclusive: &[],
        local_only: &["sync_status"],
    },
    TableSpec {
        table: "invoice_lines",
        parents: &[("invoice_id", "invoices"), ("item_id", "items")],
        natural_key: &[],
        exclusive: &[],
        local_only: &[],
    },
    TableSpec {
        table: "payments",
        parents: &[("customer_id", "customers"), ("invoice_id", "invoices")],
        natural_key: &[],
        exclusive: &[],
        local_only: &["sync_status", "created_by_user_id"],
    },
    TableSpec {
        table: "credit_notes",
        parents: &[("original_invoice_id", "invoices")],
        natural_key: &["credit_note_no"],
        exclusive: &[],
        local_only: &["sync_status"],
    },
    TableSpec {
        table: "credit_note_lines",
        parents: &[
            ("credit_note_id", "credit_notes"),
            ("invoice_line_id", "invoice_lines"),
            ("item_id", "items"),
        ],
        natural_key: &[],
        exclusive: &[],
        local_only: &[],
    },
    TableSpec {
        table: "purchases",
        parents: &[],
        natural_key: &[],
        // Users are deliberately not synced — replicating password hashes off a till is
        // a worse idea than losing who keyed a purchase in.
        exclusive: &[],
        local_only: &["created_by_user_id"],
    },
    TableSpec {
        table: "purchase_lines",
        parents: &[("purchase_id", "purchases"), ("item_id", "items")],
        natural_key: &[],
        exclusive: &[],
        local_only: &[],
    },
    TableSpec {
        table: "stock_movements",
        parents: &[("item_id", "items")],
        natural_key: &[],
        exclusive: &[],
        local_only: &["created_by_user_id"],
    },
    TableSpec {
        table: "quotations",
        parents: &[("customer_id", "customers")],
        natural_key: &["quote_no"],
        exclusive: &[],
        local_only: &["created_by_user_id"],
    },
    TableSpec {
        table: "quotation_lines",
        parents: &[("quotation_id", "quotations"), ("item_id", "items")],
        natural_key: &[],
        exclusive: &[],
        local_only: &[],
    },
];

/// The back office's cancellation of one of this node's invoices. Not a table: an event
/// the pull carries, applied by stamping the invoice it names. Catalogue-class by
/// [`class_of`], so a replay merges to "already have".
pub const INVOICE_CANCELLATIONS: &str = "invoice_cancellations";

/// The seller's own details, as the back office keeps them. One row, never deleted;
/// applied into the till's `company_profile` table, which nothing on a linked till edits.
pub const COMPANY_PROFILE: &str = "company_profile";

pub fn spec_for(table: &str) -> Option<&'static TableSpec> {
    SYNC_TABLES.iter().find(|s| s.table == table)
}

/// Where a table sits in the apply order, for sorting a page.
pub fn apply_rank(table: &str) -> usize {
    SYNC_TABLES.iter().position(|s| s.table == table).unwrap_or(usize::MAX)
}

/* ================================================================ request signing
 *
 * The back office can require every request to be signed, so a token copied off a till
 * is not enough on its own to push rows in that till's name. The rule is the back
 * office's (`RealinvoiceCloud.Connectivity.Signature`), restated here exactly:
 *
 *   x-ri-signature = hex(HMAC-SHA256(secret,
 *       METHOD \n PATH \n QUERY \n TIMESTAMP \n NONCE \n hex(SHA-256(body))))
 *
 * The body hash is part of what is signed, so the bytes hashed must be the bytes sent:
 * the worker serialises the body once and sends that buffer.
 */

/// The string that is signed.
pub fn signing_canonical(
    method: &str,
    path: &str,
    query: &str,
    timestamp: i64,
    nonce: &str,
    body: &[u8],
) -> String {
    use sha2::{Digest, Sha256};
    format!(
        "{}\n{}\n{}\n{}\n{}\n{}",
        method.to_uppercase(),
        path,
        query,
        timestamp,
        nonce,
        hex(&Sha256::digest(body))
    )
}

/// Lowercase hex HMAC-SHA256 of `message` under `secret`.
pub fn sign(secret: &str, message: &str) -> String {
    hex(&hmac_sha256(secret.as_bytes(), message.as_bytes()))
}

/// HMAC (RFC 2104) over SHA-256, written out rather than pulled in as another crate: it
/// is ten lines, and `sha2` is already in the build.
fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    const BLOCK: usize = 64;

    let mut block = [0u8; BLOCK];
    if key.len() > BLOCK {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }

    let mut inner = Sha256::new();
    inner.update(block.map(|b| b ^ 0x36));
    inner.update(message);
    let inner = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(block.map(|b| b ^ 0x5c));
    outer.update(inner);
    outer.finalize().into()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The path and query of a URL, as the server sees them: `/api/sync/v2/pull` and `""`.
pub fn path_and_query(url: &str) -> (String, String) {
    let after_scheme = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    let path_and_query = after_scheme.find('/').map(|i| &after_scheme[i..]).unwrap_or("/");
    let without_fragment = path_and_query.split('#').next().unwrap_or("/");
    match without_fragment.split_once('?') {
        Some((path, query)) => (path.to_string(), query.to_string()),
        None => (without_fragment.to_string(), String::new()),
    }
}

/// The three headers that sign a POST of `body` to `url`.
pub fn signature_headers(
    secret: &str,
    url: &str,
    body: &[u8],
    timestamp: i64,
    nonce: &str,
) -> [(&'static str, String); 3] {
    let (path, query) = path_and_query(url);
    let canonical = signing_canonical("POST", &path, &query, timestamp, nonce, body);
    [
        ("x-ri-timestamp", timestamp.to_string()),
        ("x-ri-nonce", nonce.to_string()),
        ("x-ri-signature", sign(secret, &canonical)),
    ]
}

/// Doubling backoff, capped.
///
/// Starts at the poll interval rather than at zero: the first retry after a failure is
/// the next ordinary poll, and only a run of failures backs further off.
pub fn backoff_for(failures: u32, poll: Duration, max: Duration) -> Duration {
    if failures == 0 {
        return poll;
    }
    let factor = 2u64.saturating_pow(failures.saturating_sub(1).min(16));
    let secs = poll.as_secs().saturating_mul(factor);
    Duration::from_secs(secs.min(max.as_secs()))
}

/// Shared, readable state plus the nudge the "Sync Now" button sends.
#[derive(Clone)]
pub struct SyncHandle {
    status: Arc<Mutex<SyncStatus>>,
    #[cfg(feature = "sync")]
    wake: Arc<tokio::sync::Notify>,
}

impl SyncHandle {
    /// A snapshot for the UI.
    pub fn status(&self) -> SyncStatus {
        self.status.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// Asks the worker to poll now instead of waiting out its timer. Returns immediately;
    /// the button must not block the screen on a network round trip.
    ///
    /// Also clears a rejected token. Pressing this is a person saying "try again", which
    /// is the one thing that should lift a self-imposed stop — the alternative is a till
    /// that has to be restarted after the back office re-issues its credential.
    #[cfg(feature = "sync")]
    pub fn sync_now(&self) {
        {
            let mut status = self.status.lock().unwrap_or_else(|p| p.into_inner());
            status.token_rejected = false;
        }
        self.wake.notify_one();
    }

    /// Wakes the worker without otherwise changing its mind.
    ///
    /// Separate from `sync_now` because that one also clears a rejected token — it is a
    /// person saying "try again". Turning auto-sync back on is a person saying "carry
    /// on", which should not quietly re-arm a credential the back office refused.
    #[cfg(feature = "sync")]
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    /// Replaces the endpoint the status reports, after it is changed on the Sync screen.
    /// The worker re-reads the stored value at the top of each attempt.
    pub fn set_endpoint(&self, endpoint: &str) {
        let mut status = self.status.lock().unwrap_or_else(|p| p.into_inner());
        status.endpoint = endpoint.to_string();
        status.configured = !endpoint.trim().is_empty();
    }

    /// Records that this node has been renamed, so the screen stops showing the old name.
    ///
    /// The worker itself reads the name from the database on each write, through the
    /// stamp trigger, so there is nothing to restart — this only keeps the status honest
    /// between now and the next launch.
    pub fn node_renamed(&self, node_id: &str) {
        let mut status = self.status.lock().unwrap_or_else(|p| p.into_inner());
        status.node_id = node_id.to_string();
    }

    /// Records that a new token has been stored, and lifts a rejection.
    ///
    /// Takes the token only to derive the hint and forget it. The handle keeps no
    /// credential: the worker reads the stored one at the top of each attempt, so there is
    /// no second copy to leak or to go stale.
    /// Records whether a signing secret is now stored. Like the token, the secret itself
    /// never reaches the handle.
    pub fn signing_changed(&self, set: bool) {
        let mut status = self.status.lock().unwrap_or_else(|p| p.into_inner());
        status.signing_set = set;
        status.last_error = None;
        status.consecutive_failures = 0;
    }

    pub fn token_changed(&self, token: &str) {
        let mut status = self.status.lock().unwrap_or_else(|p| p.into_inner());
        status.token_set = !token.trim().is_empty();
        status.token_hint = token_hint(token);
        status.token_rejected = false;
        status.last_error = None;
        status.consecutive_failures = 0;
    }
}

#[cfg(feature = "sync")]
mod worker {
    use super::*;

    /// Builds the worker and the handle the UI reads, without scheduling anything.
    ///
    /// The caller spawns the future on whatever runtime it already has — the desktop uses
    /// Tauri's, which is where its own commands run. Core does not reach for a runtime of
    /// its own: a library that calls `tokio::spawn` only works inside a context it cannot
    /// see, and panics everywhere else.
    ///
    /// `db` is shared with the rest of the app. The worker locks it to read a batch and
    /// to mark one sent, and never across an `.await` — a slow endpoint must not be able
    /// to hold the lock the billing screen needs to save an invoice.
    pub fn start(
        db: Arc<Mutex<Db>>,
        config: SyncConfig,
    ) -> (SyncHandle, impl std::future::Future<Output = ()> + Send + 'static) {
        let handle = SyncHandle {
            status: Arc::new(Mutex::new(SyncStatus::new(&config))),
            wake: Arc::new(tokio::sync::Notify::new()),
        };

        let worker = handle.clone();
        (handle, async move { run(db, config, worker).await })
    }

    async fn run(db: Arc<Mutex<Db>>, config: SyncConfig, handle: SyncHandle) {
        // One client for the process: it pools connections, and building one per attempt
        // would re-do TLS setup every ten seconds.
        let client = match reqwest::Client::builder().timeout(Duration::from_secs(20)).build() {
            Ok(client) => client,
            Err(err) => {
                set(&handle, |s| {
                    s.last_error = Some(format!("could not start the sync client: {err}"));
                });
                return;
            }
        };

        let mut failures: u32 = 0;
        // A wait the back office asked for, used once in place of the usual one.
        let mut asked_to_wait: Option<Duration> = None;

        loop {
            // Re-read every pass. The screen can turn this off while the worker is
            // mid-wait, and a cached answer would keep it polling for another cycle —
            // or, worse, keep it parked after it was turned back on.
            let auto = {
                let db = db.lock().unwrap_or_else(|p| p.into_inner());
                auto_enabled(&db)
            };
            let wait = asked_to_wait
                .take()
                .unwrap_or_else(|| backoff_for(failures, config.poll_interval, config.max_backoff));
            set(&handle, |s| {
                s.auto = auto;
                // Nothing is scheduled on manual, so reporting a countdown would be a
                // promise the worker is not keeping.
                s.retry_in_seconds = if auto { wait.as_secs() } else { 0 };
            });

            // WHY the worker woke decides whether it may sync, so the two reasons are
            // kept apart rather than collapsed into "something happened".
            let asked = if auto {
                // Either the timer or the Sync Now button, whichever comes first.
                tokio::select! {
                    _ = tokio::time::sleep(wait) => false,
                    _ = handle.wake.notified() => true,
                }
            } else {
                // No timer at all. Not a very long one — a till on manual that quietly
                // synced anyway, half an hour later, would be the worst of both.
                handle.wake.notified().await;
                true
            };

            // A timer that was already running when auto was switched off must not fire
            // one last sync; a person pressing the button always gets one.
            if !asked {
                let still_auto = {
                    let db = db.lock().unwrap_or_else(|p| p.into_inner());
                    auto_enabled(&db)
                };
                if !still_auto {
                    continue;
                }
            }

            // A rejected token is not a transient failure, so the worker does not keep
            // throwing it at the back office. It waits to be given a new one — saving a
            // token or pressing Sync Now clears this — rather than looping on a
            // credential that has already been refused.
            if handle.status().token_rejected {
                continue;
            }

            match attempt(&db, &config, &client, &handle).await {
                Outcome::Idle | Outcome::Sent => failures = 0,
                Outcome::Failed | Outcome::Rejected => failures = failures.saturating_add(1),
                Outcome::Busy(wait) => asked_to_wait = Some(wait),
            }
        }
    }

    enum Outcome {
        /// No endpoint or no token, so there was nothing to attempt.
        Idle,
        Sent,
        Failed,
        /// The back office refused the credential. Retrying it changes nothing.
        Rejected,
        /// The back office is busy (429) and said how long to wait. Not a failure, so
        /// it does not grow the backoff; the next attempt waits exactly this long.
        Busy(Duration),
    }

    async fn attempt(
        db: &Arc<Mutex<Db>>,
        config: &SyncConfig,
        client: &reqwest::Client,
        handle: &SyncHandle,
    ) -> Outcome {
        // Read the endpoint every time rather than caching it: the Sync screen can change
        // it while the worker is running, and the next attempt should use the new one.
        let (endpoint, token, secret, pending, batch) = {
            let db = db.lock().unwrap_or_else(|p| p.into_inner());
            let endpoint = db
                .get_setting(ENDPOINT_KEY)
                .ok()
                .flatten()
                .unwrap_or_else(|| config.endpoint.clone());
            let token =
                db.get_setting(TOKEN_KEY).ok().flatten().unwrap_or_else(|| config.token.clone());
            let secret = db.get_setting(SIGNING_SECRET_KEY).ok().flatten().unwrap_or_default();
            let pending = db.pending_sync_count().unwrap_or(0);
            let batch = db.next_sync_batch(config.batch_size).unwrap_or_default();
            (endpoint, token, secret, pending, batch)
        };

        set(handle, |s| {
            s.pending = pending;
            s.endpoint = endpoint.clone();
            s.configured = !endpoint.trim().is_empty();
            s.token_set = !token.trim().is_empty();
            s.token_hint = token_hint(&token);
            s.signing_set = !secret.trim().is_empty();
        });

        if endpoint.trim().is_empty() {
            // Not an error: a till that has not been pointed at a back office yet is
            // waiting to be configured, not failing. Saying "failed" here would turn the
            // badge red on every fresh install.
            set(handle, |s| {
                s.last_error = None;
                s.consecutive_failures = 0;
            });
            return Outcome::Idle;
        }

        if token.trim().is_empty() {
            // Also not an error, and deliberately not a request. An empty bearer can only
            // ever be refused, so sending one would manufacture a 401 out of a node that
            // simply has not been registered yet — and then disable itself over it.
            set(handle, |s| {
                s.last_error = None;
                s.consecutive_failures = 0;
            });
            return Outcome::Idle;
        }

        // An empty queue still sends — a batch with no rows is a heartbeat.
        //
        // The alternative, skipping the request when there is nothing to push, was tried
        // and is wrong: an idle till stops contacting the back office, its last success
        // ages past the badge's window, and a shop that is perfectly healthy and fully
        // up to date reads "Offline". Claiming a success that never happened would be
        // worse. So the worker actually checks, which also gives the far end a liveness
        // signal for a till that simply has not billed anything yet today.

        let body = match SyncBatch::build(&config.node_id, &batch) {
            Ok(body) => body,
            Err(err) => {
                // A malformed queue row would fail forever; skipping it silently would
                // lose a record. Report it and stop, so somebody looks.
                set(handle, |s| {
                    s.last_error = Some(err);
                    s.consecutive_failures = s.consecutive_failures.saturating_add(1);
                });
                return Outcome::Failed;
            }
        };
        let ids = body.ids();

        let sent =
            post_json(client, &endpoint, &token, &secret, &config.node_id, &body).send().await;

        match sent {
            Ok(response) if response.status().is_success() => {
                let marked = {
                    let mut db = db.lock().unwrap_or_else(|p| p.into_inner());
                    // Nothing to mark on a heartbeat, and mark_synced treats an empty
                    // slice as a no-op rather than a special case.
                    let marked = db.mark_synced(&ids).unwrap_or(0);
                    let pending = db.pending_sync_count().unwrap_or(0);
                    set(handle, |s| s.pending = pending);
                    marked
                };
                set(handle, |s| {
                    s.last_success = Some(now());
                    s.last_batch = marked;
                    s.last_error = None;
                    s.consecutive_failures = 0;
                });

                // Then the other direction, in the same cycle. Pulling only after a
                // successful push keeps the ordering a shop would expect: what this till
                // did is on the server before it starts taking what everyone else did.
                set(handle, |s| {
                    s.paused_by_office = false;
                    s.office_busy = false;
                });
                match pull(db, config, client, handle, &endpoint, &token, &secret).await {
                    Some(wait) => Outcome::Busy(wait),
                    None => Outcome::Sent,
                }
            }
            Ok(response) if response.status() == reqwest::StatusCode::UNAUTHORIZED => {
                let code = response
                    .json::<serde_json::Value>()
                    .await
                    .ok()
                    .and_then(|r| r.get("error").and_then(|e| e.as_str()).map(str::to_string))
                    .unwrap_or_default();
                // The credential was refused: revoked, or never valid. Nothing is marked,
                // so the queue is intact and will go as soon as a working token is
                // entered. What must not happen is retrying this every ten seconds
                // forever, so the worker disables itself and says why.
                set(handle, |s| {
                    s.token_rejected = true;
                    // The office says WHICH credential it would not take, so the
                    // message says so too. Naming both is a guess, and one of the
                    // answers it cannot reach by guessing is the useful one: a signature
                    // refused for a stale timestamp is this computer's clock, not its
                    // credentials, and nobody finds that by re-pasting a token.
                    s.last_error = Some(match code.as_str() {
                        "signature_required" => "the back office expects this till to sign \
                             every request — enter the signing secret it issued alongside \
                             the token"
                            .to_string(),
                        "bad_signature" | "stale_timestamp" | "replayed_nonce" => format!(
                            "the back office would not accept this till's signature \
                             ({code}) — check the signing secret, and that this \
                             computer's clock is right"
                        ),
                        _ if secret.trim().is_empty() => "the back office rejected this \
                             till's token — enter the one issued for this node"
                            .to_string(),
                        _ => "the back office rejected this till's token or signing \
                             secret — enter the pair issued for this node"
                            .to_string(),
                    });
                    s.consecutive_failures = s.consecutive_failures.saturating_add(1);
                });
                Outcome::Rejected
            }
            Ok(response) if response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS => {
                // Nothing is marked, so the batch goes again after the wait. Not counted
                // as a failure: backing off further than the office asked would only
                // delay the queue, and a red badge would report a fault that is not one.
                let wait = retry_after(&response);
                set_busy(handle, wait);
                Outcome::Busy(wait)
            }
            Ok(response) if response.status() == reqwest::StatusCode::LOCKED => {
                // The office has paused this till. Deliberately not treated as a failure:
                // nothing is wrong with the credential, the network or the data, and
                // counting it as one would back the worker off to five-minute retries and
                // light the badge as though something had broken.
                //
                // The queue is left exactly as it is. It goes when the office turns this
                // back on, which the next poll finds on its own.
                set(handle, |s| {
                    s.paused_by_office = true;
                    s.last_error = None;
                    s.consecutive_failures = 0;
                });
                Outcome::Idle
            }
            Ok(response) => {
                // Any other non-2xx leaves the batch queued. Nothing is marked, so the
                // same rows go again next time — the far end rejecting a batch must never
                // cost a record.
                let status = response.status();
                set(handle, |s| {
                    s.last_error = Some(format!("the back office answered {status}"));
                    s.consecutive_failures = s.consecutive_failures.saturating_add(1);
                });
                Outcome::Failed
            }
            Err(err) => {
                set(handle, |s| {
                    s.last_error = Some(describe(&err));
                    s.consecutive_failures = s.consecutive_failures.saturating_add(1);
                });
                Outcome::Failed
            }
        }
    }

    /// reqwest's own Display is written for developers. The cashier reads this.
    fn describe(err: &reqwest::Error) -> String {
        if err.is_timeout() {
            "the back office did not answer in time".to_string()
        } else if err.is_connect() {
            "could not reach the back office".to_string()
        } else {
            format!("could not send: {err}")
        }
    }

    fn set(handle: &SyncHandle, edit: impl FnOnce(&mut SyncStatus)) {
        let mut status = handle.status.lock().unwrap_or_else(|p| p.into_inner());
        edit(&mut status);
    }

    /// Takes everything the back office has for this node and applies it.
    ///
    /// Pages until the server says there is no more, because a till that has been off
    /// for a week cannot have its catch-up delivered in one request that times out.
    ///
    /// A failure here does not fail the cycle. The push already succeeded, and the rows
    /// that did not arrive will arrive next time — the cursor has not moved, so nothing
    /// is lost by stopping early.
    async fn pull(
        db: &Arc<Mutex<Db>>,
        config: &SyncConfig,
        client: &reqwest::Client,
        handle: &SyncHandle,
        endpoint: &str,
        token: &str,
        secret: &str,
    ) -> Option<Duration> {
        // A page at a time, and never forever: a server that always says `more` must not
        // be able to hold the worker in this loop and starve the push side.
        for _ in 0..MAX_PULL_PAGES {
            let cursor = {
                let db = db.lock().unwrap_or_else(|p| p.into_inner());
                db.sync_cursor().unwrap_or(0)
            };

            let request = PullRequest { node_id: config.node_id.clone(), cursor };
            let answered =
                post_json(client, &pull_url(endpoint), token, secret, &config.node_id, &request)
                    .send()
                    .await;

            let response = match answered {
                Ok(r) if r.status().is_success() => match r.json::<PullResponse>().await {
                    Ok(body) => body,
                    Err(err) => {
                        set(handle, |s| {
                            s.last_error = Some(format!(
                                "the back office sent a page this till could not read: {err}"
                            ));
                        });
                        return None;
                    }
                },
                // A back office that has not implemented pull yet answers 404. That is
                // not a fault on this till, and it must not turn the badge red on a shop
                // whose push is working perfectly.
                Ok(r) if r.status() == reqwest::StatusCode::NOT_FOUND => return None,
                // The cursor stays where it is, so the next pull asks for the same page.
                Ok(r) if r.status() == reqwest::StatusCode::TOO_MANY_REQUESTS => {
                    let wait = retry_after(&r);
                    set_busy(handle, wait);
                    return Some(wait);
                }
                Ok(r) => {
                    let status = r.status();
                    set(handle, |s| {
                        s.last_error = Some(format!("pull answered {status}"));
                    });
                    return None;
                }
                Err(err) => {
                    set(handle, |s| s.last_error = Some(describe(&err)));
                    return None;
                }
            };

            let (applied, deferred, refused, clash, failed) = {
                let mut db = db.lock().unwrap_or_else(|p| p.into_inner());

                // Parents before children. The server is asked to order a page this way
                // and a well-behaved one does, but a page that arrives out of order
                // should cost a re-sort rather than a lost line.
                let mut rows = response.rows.clone();
                rows.sort_by_key(|r| apply_rank(&r.table_name));

                let mut applied = 0u32;
                let mut deferred = 0u32;
                let mut refused = 0u32;
                let mut clash: Option<String> = None;
                let mut failed: Option<String> = None;
                for row in &rows {
                    match db.apply_remote(row) {
                        Ok(a) => match a.decision {
                            Decision::Accept => applied += 1,
                            Decision::Deferred(_) => deferred += 1,
                            Decision::Refuse(_) => refused += 1,
                            Decision::Collision(ref what) => {
                                refused += 1;
                                clash = Some(what.clone());
                            }
                            Decision::Keep | Decision::AlreadyHave => {}
                        },
                        Err(err) => {
                            // Named, not just counted. The cursor still moves — one row
                            // the office cannot phrase in terms this till accepts must
                            // not stop a shop receiving everything behind it — but a
                            // record that did not arrive has to be something a person
                            // can see and act on, which a number is not.
                            refused += 1;
                            failed = Some(format!(
                                "a {} record from the back office could not be stored \
                                 ({}): {err}",
                                row.table_name, row.uid
                            ));
                        }
                    }
                }

                // The cursor moves only once the whole page is in, and only when nothing
                // is still waiting for a parent. A deferred row has to be offered again,
                // and the cursor is the only thing that would bring it back.
                if deferred == 0 {
                    let _ = db.set_sync_cursor(response.cursor);
                }
                (applied, deferred, refused, clash, failed)
            };

            set(handle, |s| {
                s.last_pulled = applied;
                s.pull_deferred = deferred;
                s.pull_refused = refused;
                // Left standing when a pull brings none: a clash does not resolve itself
                // by the next poll going quietly, and clearing it would hide the one
                // thing on this screen that needs a person.
                // Left standing when a later pull goes quietly: a record that never
                // arrived does not un-fail by itself.
                if failed.is_some() {
                    s.last_apply_error = failed;
                }
                if clash.is_some() {
                    s.last_collision = clash;
                }
                if applied > 0 || deferred > 0 || refused > 0 {
                    s.last_success = Some(now());
                }
            });

            // Stop when the server says that is everything, and stop anyway if a row is
            // waiting for a parent — asking for the next page would only move further
            // past the parent it needs.
            if !response.more || deferred > 0 {
                return None;
            }
        }
        None
    }

    /// How long the back office asked this till to wait, from `Retry-After` (seconds).
    /// A minute when it did not say, and never more than five whatever it says, so a
    /// confused server cannot park a till for an afternoon.
    fn retry_after(response: &reqwest::Response) -> Duration {
        let secs = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(60);
        Duration::from_secs(secs.clamp(1, 300))
    }

    fn set_busy(handle: &SyncHandle, wait: Duration) {
        set(handle, |s| {
            s.office_busy = true;
            s.last_error = None;
            s.retry_in_seconds = wait.as_secs();
        });
    }

    /// A JSON POST with this node's credentials, signed when a signing secret is stored.
    ///
    /// The body is serialised here, once, and that buffer is both hashed and sent: a
    /// signature over one serialisation and a body from another would never verify.
    fn post_json<T: Serialize>(
        client: &reqwest::Client,
        url: &str,
        token: &str,
        secret: &str,
        node_id: &str,
        body: &T,
    ) -> reqwest::RequestBuilder {
        let bytes = serde_json::to_vec(body).unwrap_or_default();
        let mut request = client
            .post(url)
            .header("authorization", format!("Bearer {token}"))
            .header("x-realinvoice-node", node_id)
            .header("content-type", "application/json");

        let secret = secret.trim();
        if !secret.is_empty() {
            let timestamp = chrono::Utc::now().timestamp();
            for (name, value) in signature_headers(secret, url, &bytes, timestamp, &nonce()) {
                request = request.header(name, value);
            }
        }
        request.body(bytes)
    }

    /// 24 random characters, as the back office's nonce rule asks (16–64 of
    /// `[A-Za-z0-9_-]`). Fresh for every request, so a captured request cannot be replayed.
    fn nonce() -> String {
        use rand::Rng;
        rand::rng().sample_iter(rand::distr::Alphanumeric).take(24).map(char::from).collect()
    }

    /// `/pull` beside whatever the push endpoint is, without doubling a slash.
    fn pull_url(endpoint: &str) -> String {
        format!("{}/pull", endpoint.trim_end_matches('/'))
    }

    fn now() -> String {
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
    }
}

#[cfg(feature = "sync")]
pub use worker::start;

/// A handle for a build with the worker compiled out, so the UI has something to read.
#[cfg(not(feature = "sync"))]
pub fn idle_handle(config: &SyncConfig) -> SyncHandle {
    SyncHandle { status: Arc::new(Mutex::new(SyncStatus::new(config))) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_from_the_poll_interval_and_stops_at_the_cap() {
        let poll = Duration::from_secs(10);
        let max = Duration::from_secs(300);

        // Healthy: the next attempt is the next ordinary poll.
        assert_eq!(backoff_for(0, poll, max), Duration::from_secs(10));
        // And the first retry is too — one failure should not push a till five minutes out.
        assert_eq!(backoff_for(1, poll, max), Duration::from_secs(10));
        assert_eq!(backoff_for(2, poll, max), Duration::from_secs(20));
        assert_eq!(backoff_for(3, poll, max), Duration::from_secs(40));
        assert_eq!(backoff_for(4, poll, max), Duration::from_secs(80));
        assert_eq!(backoff_for(5, poll, max), Duration::from_secs(160));
        // Capped, and stays capped however long the outage lasts.
        assert_eq!(backoff_for(6, poll, max), max);
        assert_eq!(backoff_for(40, poll, max), max);
        // No overflow panic on an absurd failure count.
        assert_eq!(backoff_for(u32::MAX, poll, max), max);
    }

    /// Vectors produced by the back office's own `Signature.canonical/6` and `sign/2`.
    /// If these drift, every signed request is refused, so they are pinned here.
    #[test]
    fn a_signature_matches_the_back_office_byte_for_byte() {
        let body = br#"{"node_id":"POS-01","cursor":0}"#;
        let canonical = signing_canonical(
            "post",
            "/api/sync/v2/pull",
            "",
            1_765_180_800,
            "abcdefghijklmnopqrstuvwx",
            body,
        );
        assert_eq!(
            canonical,
            "POST\n/api/sync/v2/pull\n\n1765180800\nabcdefghijklmnopqrstuvwx\n\
             1135ea21bb0df1e93e626ed9433cd95848e16627ab132dd3c93b031ece45297c"
        );
        assert_eq!(
            sign("sec_test_6f1d2c", &canonical),
            "957ad6fcd9ba31e9cd17205f59c1c117edaff54173b488428fc4b9553a74e6de"
        );
        // A secret longer than SHA-256's block is hashed first, as RFC 2104 says.
        assert_eq!(
            sign(&"k".repeat(100), "message"),
            "1c28735416d320163f56f81bdbb83d651eed508d184e6b8b03662740a533293e"
        );
    }

    #[test]
    fn the_signed_path_is_the_one_the_server_sees() {
        assert_eq!(
            path_and_query("https://office.example.com/api/sync/v2/pull"),
            ("/api/sync/v2/pull".to_string(), String::new())
        );
        assert_eq!(
            path_and_query("http://localhost:4000/api/sync/v2?x=1#frag"),
            ("/api/sync/v2".to_string(), "x=1".to_string())
        );
        assert_eq!(path_and_query("https://office.example.com"), ("/".to_string(), String::new()));

        let headers = signature_headers(
            "sec_test_6f1d2c",
            "https://office.example.com/api/sync/v2/pull",
            br#"{"node_id":"POS-01","cursor":0}"#,
            1_765_180_800,
            "abcdefghijklmnopqrstuvwx",
        );
        assert_eq!(headers[0], ("x-ri-timestamp", "1765180800".to_string()));
        assert_eq!(headers[1], ("x-ri-nonce", "abcdefghijklmnopqrstuvwx".to_string()));
        assert_eq!(
            headers[2].1,
            "957ad6fcd9ba31e9cd17205f59c1c117edaff54173b488428fc4b9553a74e6de"
        );
    }

    #[test]
    fn the_envelope_carries_the_row_identity_and_its_stamp() {
        let queued = SyncQueueRow {
            id: 41,
            table_name: "customers".into(),
            row_id: 7,
            uid: Some("9b2f0c1e-0000-4000-8000-000000000007".into()),
            op: "insert".into(),
            payload_json: r#"{"id":7,"name":"Sri Balaji Traders"}"#.into(),
            created_at: "2026-12-08 10:14:58".into(),
            updated_at_ms: 1_765_168_498_123,
            origin_node: "POS-01".into(),
            synced_at: None,
        };

        let batch = SyncBatch::build("POS-01", &[queued]).unwrap();
        let row = &batch.rows[0];
        assert_eq!(row.uid.as_deref(), Some("9b2f0c1e-0000-4000-8000-000000000007"));
        assert_eq!(row.updated_at_ms, 1_765_168_498_123);
        assert_eq!(row.origin_node, "POS-01");
        // In the payload too, for a far end that reads only the record.
        assert_eq!(row.payload["uid"], "9b2f0c1e-0000-4000-8000-000000000007");

        let json = serde_json::to_value(&batch).unwrap();
        assert_eq!(json["rows"][0]["uid"], "9b2f0c1e-0000-4000-8000-000000000007");
        assert_eq!(json["rows"][0]["updated_at_ms"], 1_765_168_498_123_i64);
    }

    #[test]
    fn a_token_hint_identifies_without_revealing() {
        // Enough to tell two tokens apart by eye, never enough to use.
        assert_eq!(token_hint("rin_live_9f3c2a7b4e1d8c6f"), Some("••••8c6f".to_string()));
        assert_eq!(token_hint("  rin_live_9f3c2a7b4e1d8c6f  "), Some("••••8c6f".to_string()));

        // A token short enough that four characters would give away most of it is hidden
        // completely rather than half-shown.
        assert_eq!(token_hint("short"), Some("••••".to_string()));
        assert_eq!(token_hint("12345678"), Some("••••".to_string()));
        assert_eq!(token_hint("123456789"), Some("••••6789".to_string()));

        // Nothing entered is nothing shown.
        assert_eq!(token_hint(""), None);
        assert_eq!(token_hint("   "), None);
    }

    #[test]
    fn the_status_never_carries_the_token_itself() {
        let config = SyncConfig {
            endpoint: "https://backoffice.example.com/api/sync".into(),
            node_id: "POS-01".into(),
            token: "rin_live_9f3c2a7b4e1d8c6f".into(),
            poll_interval: Duration::from_secs(10),
            batch_size: 50,
            max_backoff: Duration::from_secs(300),
        };

        let status = SyncStatus::new(&config);
        assert!(status.token_set);
        assert_eq!(status.token_hint, Some("••••8c6f".to_string()));
        assert!(!status.token_rejected);

        // This struct is what crosses into JavaScript. A credential that reaches the
        // frontend can be read out of it, so the whole token must not be in here.
        let json = serde_json::to_string(&status).unwrap();
        assert!(!json.contains("rin_live_9f3c2a7b4e1d8c6f"), "{json}");
        assert!(!json.contains("9f3c2a7b"), "{json}");
        assert!(json.contains("••••8c6f"));
    }

    #[test]
    fn an_unregistered_node_is_not_a_rejected_one() {
        // A till nobody has issued a token for yet has token_set false and
        // token_rejected false: it is waiting to be registered, not refused. The two
        // states say different things to the person reading the badge, and the worker
        // treats them differently — one is idle, the other is stopped.
        let config = SyncConfig {
            endpoint: "https://backoffice.example.com/api/sync".into(),
            node_id: "POS-01".into(),
            token: String::new(),
            poll_interval: Duration::from_secs(10),
            batch_size: 50,
            max_backoff: Duration::from_secs(300),
        };

        let status = SyncStatus::new(&config);
        assert!(!status.token_set);
        assert_eq!(status.token_hint, None);
        assert!(!status.token_rejected);
        assert!(status.configured, "an address is set; only the credential is missing");
    }
}
