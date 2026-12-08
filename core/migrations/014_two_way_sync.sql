-- 014_two_way_sync: the three things one-way sync never needed.
--
-- Until now sync went one way: the till pushed what it had written and the back office
-- listened. Nothing came back, so three gaps did not matter. Going both ways they all do.
--
--   1. IDENTITY. `sync_queue.row_id` is a local AUTOINCREMENT. The web creates customer 7
--      and this till creates customer 7, and they are different people with the same key.
--      Pushing that was survivable because the server could scope by node; pulling it is
--      not, because the row has to land somewhere definite. Every synced row therefore
--      gains a `uid` that is unique across every node and every runtime, and that is what
--      the two ends talk about. Local integer ids stay exactly as they are and keep doing
--      the in-node foreign keys.
--
--   2. DELETES. `op` allowed only insert and update, because a one-way till never had to
--      say "this is gone". A row that has been deleted cannot carry a flag saying so, so
--      deletions travel as their own records — tombstones — and `op` widens to admit them.
--
--   3. A CLOCK. Two nodes editing one customer need a rule that picks the same winner on
--      both sides without asking a server. `updated_at_ms` plus `origin_node` is that
--      rule; see `sync::merge` for why those two and in that order.

-- --------------------------------------------------------------------- identity
--
-- UUIDv7: a timestamp in the high bits, randomness in the low. Unique without
-- coordination, and sortable by creation, so a batch replayed in uid order is in
-- roughly the order it happened.
--
-- Nullable, because 001 through 013 wrote rows without one. The backfill below gives
-- every existing row a uid, and the code refuses to write a new row without one, so the
-- column is in practice NOT NULL from here on. Declaring it so would have meant
-- rebuilding eleven tables on a live till for a constraint the application already keeps.

ALTER TABLE customers          ADD COLUMN uid TEXT;
ALTER TABLE items              ADD COLUMN uid TEXT;
ALTER TABLE invoices           ADD COLUMN uid TEXT;
ALTER TABLE invoice_lines      ADD COLUMN uid TEXT;
ALTER TABLE credit_notes       ADD COLUMN uid TEXT;
ALTER TABLE credit_note_lines  ADD COLUMN uid TEXT;
ALTER TABLE payments           ADD COLUMN uid TEXT;
ALTER TABLE stock_movements    ADD COLUMN uid TEXT;
ALTER TABLE purchases          ADD COLUMN uid TEXT;
ALTER TABLE purchase_lines     ADD COLUMN uid TEXT;
ALTER TABLE quotations         ADD COLUMN uid TEXT;
ALTER TABLE price_lists        ADD COLUMN uid TEXT;

-- Unique only where set, so the backfill can run row by row without tripping over the
-- rows it has not reached yet.
CREATE UNIQUE INDEX idx_customers_uid         ON customers (uid)         WHERE uid IS NOT NULL;
CREATE UNIQUE INDEX idx_items_uid             ON items (uid)             WHERE uid IS NOT NULL;
CREATE UNIQUE INDEX idx_invoices_uid          ON invoices (uid)          WHERE uid IS NOT NULL;
CREATE UNIQUE INDEX idx_invoice_lines_uid     ON invoice_lines (uid)     WHERE uid IS NOT NULL;
CREATE UNIQUE INDEX idx_credit_notes_uid      ON credit_notes (uid)      WHERE uid IS NOT NULL;
CREATE UNIQUE INDEX idx_credit_note_lines_uid ON credit_note_lines (uid) WHERE uid IS NOT NULL;
CREATE UNIQUE INDEX idx_payments_uid          ON payments (uid)          WHERE uid IS NOT NULL;
CREATE UNIQUE INDEX idx_stock_movements_uid   ON stock_movements (uid)   WHERE uid IS NOT NULL;
CREATE UNIQUE INDEX idx_purchases_uid         ON purchases (uid)         WHERE uid IS NOT NULL;
CREATE UNIQUE INDEX idx_purchase_lines_uid    ON purchase_lines (uid)    WHERE uid IS NOT NULL;
CREATE UNIQUE INDEX idx_quotations_uid        ON quotations (uid)        WHERE uid IS NOT NULL;
CREATE UNIQUE INDEX idx_price_lists_uid       ON price_lists (uid)       WHERE uid IS NOT NULL;

-- ------------------------------------------------------------------ tombstones
--
-- A deletion is a fact with a time, not the absence of one, so it gets a row of its own
-- that outlives the record. Without this a till that was offline while a customer was
-- deleted would pull the customer back on its next sync and nobody would know why.
--
-- `table_name` + `uid` is what the far end matches on. The local integer id is NOT
-- recorded: by the time anything reads this the row it named is gone, and ids are
-- reused by nothing but confusion.

CREATE TABLE deletes (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    table_name   TEXT    NOT NULL,
    uid          TEXT    NOT NULL,
    deleted_at   TEXT    NOT NULL DEFAULT (datetime('now')),
    -- The same logical clock the live rows carry, so a tombstone can be compared against
    -- an edit from another node and the later one wins.
    deleted_at_ms INTEGER NOT NULL DEFAULT 0,
    origin_node  TEXT    NOT NULL,
    -- Why, in the operator's words where there is one. A deletion on a shop's books is
    -- the kind of thing somebody asks about six months later.
    reason       TEXT
);

CREATE UNIQUE INDEX idx_deletes_uid ON deletes (table_name, uid);

-- ---------------------------------------------------------------- the change log
--
-- `sync_queue` stops being a queue of things to send and becomes a log of what this node
-- did. The name stays — eleven call sites and a protocol document use it — but it now
-- carries who wrote the row and when, in a form the other end can compare against its
-- own, and it admits deletions.
--
-- SQLite cannot alter a CHECK constraint, so the table is rebuilt. It is the one table
-- in the schema that can be rebuilt safely: nothing references it, and a row that has
-- already been sent is of no further interest.

ALTER TABLE sync_queue RENAME TO sync_queue_old;

CREATE TABLE sync_queue (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    table_name    TEXT    NOT NULL,
    row_id        INTEGER NOT NULL,
    -- The row's global identity. What the far end keys on; `row_id` is kept only so a
    -- local reader can find the record this entry describes.
    uid           TEXT,
    op            TEXT    NOT NULL CHECK (op IN ('insert', 'update', 'delete')),
    payload_json  TEXT    NOT NULL,
    created_at    TEXT    NOT NULL DEFAULT (datetime('now')),
    -- The logical clock, in milliseconds since the epoch. Milliseconds because two edits
    -- to one customer inside the same second are ordinary, and a clock that cannot tell
    -- them apart falls back to the node tie-break more often than it should.
    updated_at_ms INTEGER NOT NULL DEFAULT 0,
    -- Which node wrote it. Both the tie-break and the echo check: a row arriving with
    -- our own node id is something we already have.
    origin_node   TEXT    NOT NULL DEFAULT '',
    synced_at     TEXT
);

INSERT INTO sync_queue (id, table_name, row_id, uid, op, payload_json, created_at, updated_at_ms, origin_node, synced_at)
SELECT id, table_name, row_id, NULL, op, payload_json, created_at, 0, '', synced_at
FROM sync_queue_old;

DROP TABLE sync_queue_old;

CREATE INDEX idx_sync_queue_unsynced ON sync_queue (synced_at) WHERE synced_at IS NULL;
CREATE INDEX idx_sync_queue_uid ON sync_queue (table_name, uid);

-- --------------------------------------------------------------- applied rows
--
-- What this node has already taken from the far end, so a replayed batch is a no-op.
-- The server's sequence number is the cursor; `uid` is here too because a batch can be
-- re-sent under a new sequence after a server-side repair.

CREATE TABLE sync_applied (
    uid          TEXT    NOT NULL,
    table_name   TEXT    NOT NULL,
    server_seq   INTEGER NOT NULL,
    -- The stamp the row arrived with. Without this a pulled row leaves no trace of its
    -- own age: `sync_queue` only records what THIS node wrote, so the next replay of the
    -- same page would look like a row we had never seen and be applied again.
    updated_at_ms INTEGER NOT NULL DEFAULT 0,
    origin_node  TEXT    NOT NULL DEFAULT '',
    applied_at   TEXT    NOT NULL DEFAULT (datetime('now')),
    PRIMARY KEY (table_name, uid)
);

CREATE INDEX idx_sync_applied_seq ON sync_applied (server_seq);

-- ------------------------------------------------------------------- backfill
--
-- Every row written by 001 through 013 predates the idea of a global id, and a row with
-- no uid cannot be synced in either direction — so it gets one here rather than being
-- quietly skipped forever.
--
-- These are v4 (random) rather than the v7 the code writes from now on. v7's value is
-- that it sorts by creation time, and these rows already have that: their integer id is
-- the order they were written in. Spending a timestamp on them would be inventing one.
--
-- `randomblob` is volatile, so SQLite calls it once per row. Written inline rather than
-- as a subquery for exactly that reason: a subquery can be hoisted out of the loop and
-- every row would come back with the same id, which the unique index would then reject
-- on the second row — on a customer's till, mid-upgrade.

UPDATE customers SET uid =
    lower(substr(hex(randomblob(4)), 1, 8) || '-' ||
          substr(hex(randomblob(2)), 1, 4) || '-4' ||
          substr(hex(randomblob(2)), 1, 3) || '-a' ||
          substr(hex(randomblob(2)), 1, 3) || '-' ||
          substr(hex(randomblob(6)), 1, 12))
WHERE uid IS NULL;

UPDATE items SET uid =
    lower(substr(hex(randomblob(4)), 1, 8) || '-' ||
          substr(hex(randomblob(2)), 1, 4) || '-4' ||
          substr(hex(randomblob(2)), 1, 3) || '-a' ||
          substr(hex(randomblob(2)), 1, 3) || '-' ||
          substr(hex(randomblob(6)), 1, 12))
WHERE uid IS NULL;

UPDATE invoices SET uid =
    lower(substr(hex(randomblob(4)), 1, 8) || '-' ||
          substr(hex(randomblob(2)), 1, 4) || '-4' ||
          substr(hex(randomblob(2)), 1, 3) || '-a' ||
          substr(hex(randomblob(2)), 1, 3) || '-' ||
          substr(hex(randomblob(6)), 1, 12))
WHERE uid IS NULL;

UPDATE invoice_lines SET uid =
    lower(substr(hex(randomblob(4)), 1, 8) || '-' ||
          substr(hex(randomblob(2)), 1, 4) || '-4' ||
          substr(hex(randomblob(2)), 1, 3) || '-a' ||
          substr(hex(randomblob(2)), 1, 3) || '-' ||
          substr(hex(randomblob(6)), 1, 12))
WHERE uid IS NULL;

UPDATE credit_notes SET uid =
    lower(substr(hex(randomblob(4)), 1, 8) || '-' ||
          substr(hex(randomblob(2)), 1, 4) || '-4' ||
          substr(hex(randomblob(2)), 1, 3) || '-a' ||
          substr(hex(randomblob(2)), 1, 3) || '-' ||
          substr(hex(randomblob(6)), 1, 12))
WHERE uid IS NULL;

UPDATE credit_note_lines SET uid =
    lower(substr(hex(randomblob(4)), 1, 8) || '-' ||
          substr(hex(randomblob(2)), 1, 4) || '-4' ||
          substr(hex(randomblob(2)), 1, 3) || '-a' ||
          substr(hex(randomblob(2)), 1, 3) || '-' ||
          substr(hex(randomblob(6)), 1, 12))
WHERE uid IS NULL;

UPDATE payments SET uid =
    lower(substr(hex(randomblob(4)), 1, 8) || '-' ||
          substr(hex(randomblob(2)), 1, 4) || '-4' ||
          substr(hex(randomblob(2)), 1, 3) || '-a' ||
          substr(hex(randomblob(2)), 1, 3) || '-' ||
          substr(hex(randomblob(6)), 1, 12))
WHERE uid IS NULL;

UPDATE stock_movements SET uid =
    lower(substr(hex(randomblob(4)), 1, 8) || '-' ||
          substr(hex(randomblob(2)), 1, 4) || '-4' ||
          substr(hex(randomblob(2)), 1, 3) || '-a' ||
          substr(hex(randomblob(2)), 1, 3) || '-' ||
          substr(hex(randomblob(6)), 1, 12))
WHERE uid IS NULL;

UPDATE purchases SET uid =
    lower(substr(hex(randomblob(4)), 1, 8) || '-' ||
          substr(hex(randomblob(2)), 1, 4) || '-4' ||
          substr(hex(randomblob(2)), 1, 3) || '-a' ||
          substr(hex(randomblob(2)), 1, 3) || '-' ||
          substr(hex(randomblob(6)), 1, 12))
WHERE uid IS NULL;

UPDATE purchase_lines SET uid =
    lower(substr(hex(randomblob(4)), 1, 8) || '-' ||
          substr(hex(randomblob(2)), 1, 4) || '-4' ||
          substr(hex(randomblob(2)), 1, 3) || '-a' ||
          substr(hex(randomblob(2)), 1, 3) || '-' ||
          substr(hex(randomblob(6)), 1, 12))
WHERE uid IS NULL;

UPDATE quotations SET uid =
    lower(substr(hex(randomblob(4)), 1, 8) || '-' ||
          substr(hex(randomblob(2)), 1, 4) || '-4' ||
          substr(hex(randomblob(2)), 1, 3) || '-a' ||
          substr(hex(randomblob(2)), 1, 3) || '-' ||
          substr(hex(randomblob(6)), 1, 12))
WHERE uid IS NULL;

UPDATE price_lists SET uid =
    lower(substr(hex(randomblob(4)), 1, 8) || '-' ||
          substr(hex(randomblob(2)), 1, 4) || '-4' ||
          substr(hex(randomblob(2)), 1, 3) || '-a' ||
          substr(hex(randomblob(2)), 1, 3) || '-' ||
          substr(hex(randomblob(6)), 1, 12))
WHERE uid IS NULL;

-- The change log's own rows point at records that now have uids, so the log can say what
-- it was talking about. Only the unsent ones matter; anything already sent is history.
UPDATE sync_queue SET uid = (
    SELECT c.uid FROM customers c WHERE c.id = sync_queue.row_id
) WHERE uid IS NULL AND table_name = 'customers';

UPDATE sync_queue SET uid = (
    SELECT i.uid FROM items i WHERE i.id = sync_queue.row_id
) WHERE uid IS NULL AND table_name = 'items';

UPDATE sync_queue SET uid = (
    SELECT v.uid FROM invoices v WHERE v.id = sync_queue.row_id
) WHERE uid IS NULL AND table_name = 'invoices';


-- -------------------------------------------------------------------- triggers
--
-- A uid is filled by the database, not by the code that inserts the row.
--
-- There are twenty write paths in db.rs and every one of them would otherwise have to
-- remember. One forgetting is not a crash — it is a row that silently never syncs, found
-- weeks later when a shop asks why one customer is missing from the web. A trigger
-- cannot be forgotten, and a write path added next year gets it for free.
--
-- `WHEN NEW.uid IS NULL` leaves a uid that WAS supplied alone, which is what lets the
-- apply path write a row under the uid the far end gave it.


CREATE TRIGGER customers_uid AFTER INSERT ON customers WHEN NEW.uid IS NULL
BEGIN
    UPDATE customers SET uid = lower(substr(hex(randomblob(4)), 1, 8) || '-' ||
              substr(hex(randomblob(2)), 1, 4) || '-4' ||
              substr(hex(randomblob(2)), 1, 3) || '-a' ||
              substr(hex(randomblob(2)), 1, 3) || '-' ||
              substr(hex(randomblob(6)), 1, 12)) WHERE id = NEW.id;
END;

CREATE TRIGGER items_uid AFTER INSERT ON items WHEN NEW.uid IS NULL
BEGIN
    UPDATE items SET uid = lower(substr(hex(randomblob(4)), 1, 8) || '-' ||
              substr(hex(randomblob(2)), 1, 4) || '-4' ||
              substr(hex(randomblob(2)), 1, 3) || '-a' ||
              substr(hex(randomblob(2)), 1, 3) || '-' ||
              substr(hex(randomblob(6)), 1, 12)) WHERE id = NEW.id;
END;

CREATE TRIGGER invoices_uid AFTER INSERT ON invoices WHEN NEW.uid IS NULL
BEGIN
    UPDATE invoices SET uid = lower(substr(hex(randomblob(4)), 1, 8) || '-' ||
              substr(hex(randomblob(2)), 1, 4) || '-4' ||
              substr(hex(randomblob(2)), 1, 3) || '-a' ||
              substr(hex(randomblob(2)), 1, 3) || '-' ||
              substr(hex(randomblob(6)), 1, 12)) WHERE id = NEW.id;
END;

CREATE TRIGGER invoice_lines_uid AFTER INSERT ON invoice_lines WHEN NEW.uid IS NULL
BEGIN
    UPDATE invoice_lines SET uid = lower(substr(hex(randomblob(4)), 1, 8) || '-' ||
              substr(hex(randomblob(2)), 1, 4) || '-4' ||
              substr(hex(randomblob(2)), 1, 3) || '-a' ||
              substr(hex(randomblob(2)), 1, 3) || '-' ||
              substr(hex(randomblob(6)), 1, 12)) WHERE id = NEW.id;
END;

CREATE TRIGGER credit_notes_uid AFTER INSERT ON credit_notes WHEN NEW.uid IS NULL
BEGIN
    UPDATE credit_notes SET uid = lower(substr(hex(randomblob(4)), 1, 8) || '-' ||
              substr(hex(randomblob(2)), 1, 4) || '-4' ||
              substr(hex(randomblob(2)), 1, 3) || '-a' ||
              substr(hex(randomblob(2)), 1, 3) || '-' ||
              substr(hex(randomblob(6)), 1, 12)) WHERE id = NEW.id;
END;

CREATE TRIGGER credit_note_lines_uid AFTER INSERT ON credit_note_lines WHEN NEW.uid IS NULL
BEGIN
    UPDATE credit_note_lines SET uid = lower(substr(hex(randomblob(4)), 1, 8) || '-' ||
              substr(hex(randomblob(2)), 1, 4) || '-4' ||
              substr(hex(randomblob(2)), 1, 3) || '-a' ||
              substr(hex(randomblob(2)), 1, 3) || '-' ||
              substr(hex(randomblob(6)), 1, 12)) WHERE id = NEW.id;
END;

CREATE TRIGGER payments_uid AFTER INSERT ON payments WHEN NEW.uid IS NULL
BEGIN
    UPDATE payments SET uid = lower(substr(hex(randomblob(4)), 1, 8) || '-' ||
              substr(hex(randomblob(2)), 1, 4) || '-4' ||
              substr(hex(randomblob(2)), 1, 3) || '-a' ||
              substr(hex(randomblob(2)), 1, 3) || '-' ||
              substr(hex(randomblob(6)), 1, 12)) WHERE id = NEW.id;
END;

CREATE TRIGGER stock_movements_uid AFTER INSERT ON stock_movements WHEN NEW.uid IS NULL
BEGIN
    UPDATE stock_movements SET uid = lower(substr(hex(randomblob(4)), 1, 8) || '-' ||
              substr(hex(randomblob(2)), 1, 4) || '-4' ||
              substr(hex(randomblob(2)), 1, 3) || '-a' ||
              substr(hex(randomblob(2)), 1, 3) || '-' ||
              substr(hex(randomblob(6)), 1, 12)) WHERE id = NEW.id;
END;

CREATE TRIGGER purchases_uid AFTER INSERT ON purchases WHEN NEW.uid IS NULL
BEGIN
    UPDATE purchases SET uid = lower(substr(hex(randomblob(4)), 1, 8) || '-' ||
              substr(hex(randomblob(2)), 1, 4) || '-4' ||
              substr(hex(randomblob(2)), 1, 3) || '-a' ||
              substr(hex(randomblob(2)), 1, 3) || '-' ||
              substr(hex(randomblob(6)), 1, 12)) WHERE id = NEW.id;
END;

CREATE TRIGGER purchase_lines_uid AFTER INSERT ON purchase_lines WHEN NEW.uid IS NULL
BEGIN
    UPDATE purchase_lines SET uid = lower(substr(hex(randomblob(4)), 1, 8) || '-' ||
              substr(hex(randomblob(2)), 1, 4) || '-4' ||
              substr(hex(randomblob(2)), 1, 3) || '-a' ||
              substr(hex(randomblob(2)), 1, 3) || '-' ||
              substr(hex(randomblob(6)), 1, 12)) WHERE id = NEW.id;
END;

CREATE TRIGGER quotations_uid AFTER INSERT ON quotations WHEN NEW.uid IS NULL
BEGIN
    UPDATE quotations SET uid = lower(substr(hex(randomblob(4)), 1, 8) || '-' ||
              substr(hex(randomblob(2)), 1, 4) || '-4' ||
              substr(hex(randomblob(2)), 1, 3) || '-a' ||
              substr(hex(randomblob(2)), 1, 3) || '-' ||
              substr(hex(randomblob(6)), 1, 12)) WHERE id = NEW.id;
END;

CREATE TRIGGER price_lists_uid AFTER INSERT ON price_lists WHEN NEW.uid IS NULL
BEGIN
    UPDATE price_lists SET uid = lower(substr(hex(randomblob(4)), 1, 8) || '-' ||
              substr(hex(randomblob(2)), 1, 4) || '-4' ||
              substr(hex(randomblob(2)), 1, 3) || '-a' ||
              substr(hex(randomblob(2)), 1, 3) || '-' ||
              substr(hex(randomblob(6)), 1, 12)) WHERE id = NEW.id;
END;


-- The change log stamps itself with who wrote the row and when.
--
-- Also a trigger, and for the same reason: `enqueue` is one function today, but the
-- stamp is what the whole merge rests on and it must not depend on anyone remembering
-- to pass a node id down twenty call stacks.
--
-- The node's own id lives in `settings`; until the desktop writes it the stamp carries
-- an empty origin, which sorts before every real node id. That is the right failure:
-- an unstamped row loses a tie rather than winning one it should not.
CREATE TRIGGER sync_queue_stamp AFTER INSERT ON sync_queue WHEN NEW.origin_node = ''
BEGIN
    UPDATE sync_queue
       SET origin_node = COALESCE((SELECT value FROM settings WHERE key = 'node_id'), ''),
           -- Milliseconds since the epoch. julianday is the only clock SQLite has that
           -- is finer than a second.
           updated_at_ms = CAST((julianday('now') - 2440587.5) * 86400000 AS INTEGER)
     WHERE id = NEW.id;
END;
