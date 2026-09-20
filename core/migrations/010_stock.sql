-- 010_stock: what is actually on the shelf, and why.
--
-- Two tables and three columns, but only one of them is the truth. `stock_movements` is
-- the truth: every reason a quantity ever changed, one row each, never edited. The
-- `items.stock_quantity` column beside it is a running total — a cache of the sum, kept
-- because an Inventory list of nine hundred items should not sum nine hundred histories.
--
-- That ordering matters more than it looks. A stock figure that disagrees with the shelf
-- is the normal state of every shop that has ever counted anything, and the only useful
-- answer to "why does this say 40 when there are 37" is a list of what happened. A bare
-- number cannot be argued with, only overwritten, and overwriting it is how the next
-- disagreement gets created.

-- NULL, not 0: an item nobody has ever counted is a different thing from an item counted
-- and found empty. Only tracked items carry a number at all, and `Db::set_stock_tracking`
-- is what puts a 0 there when an owner opts one in.
ALTER TABLE items ADD COLUMN stock_quantity REAL;

-- Opt in, not opt out. Most of a catalogue is usually not worth counting — labour,
-- delivery, a licence, anything that cannot run out — and forcing every row into stock
-- tracking would mean a permanent low-stock warning on things that have no stock. An
-- owner turns this on per item.
ALTER TABLE items ADD COLUMN is_stock_tracked INTEGER NOT NULL DEFAULT 0;

-- At or below this, the item is low. NULL means nobody set a reorder point, which is not
-- the same as a reorder point of zero: zero means "tell me when it is gone", NULL means
-- "do not tell me".
ALTER TABLE items ADD COLUMN low_stock_threshold REAL;

-- The low-stock list is "tracked items, worst first", so index that way round.
CREATE INDEX idx_items_stock ON items (is_stock_tracked, stock_quantity);

CREATE TABLE stock_movements (
    id                 INTEGER PRIMARY KEY AUTOINCREMENT,
    item_id            INTEGER NOT NULL REFERENCES items (id),
    -- 'sale' | 'purchase' | 'credit_return' | 'adjustment'
    movement_type      TEXT    NOT NULL CHECK (
                           movement_type IN ('sale', 'purchase', 'credit_return', 'adjustment')
                       ),
    -- Signed, and stored signed rather than as a magnitude plus a direction: the running
    -- total is the sum of this column, so a movement whose sign has to be worked out from
    -- its type is a movement that will one day be summed wrong.
    quantity_change    REAL    NOT NULL,
    -- The document that caused it: an invoice, a purchase, or a credit note, depending on
    -- movement_type. Deliberately NOT a foreign key — it points at three different tables
    -- and SQLite cannot express that. NULL for an adjustment, which has no document
    -- behind it; that is exactly why an adjustment is the one kind that must carry notes.
    reference_id       INTEGER,
    notes              TEXT,
    sync_status        TEXT    NOT NULL DEFAULT 'pending',
    created_at         TEXT    NOT NULL DEFAULT (datetime('now')),
    created_by_user_id INTEGER REFERENCES users (id)
);

-- "The history of this item" and "what happened to stock this week" are both common.
CREATE INDEX idx_stock_movements_item ON stock_movements (item_id, id);
CREATE INDEX idx_stock_movements_ref  ON stock_movements (movement_type, reference_id);

CREATE TABLE purchases (
    id                 INTEGER PRIMARY KEY AUTOINCREMENT,
    -- Plain text for now. A suppliers table wants its own screen, its own GSTIN handling
    -- and its own ledger, and inventing half of one here would leave a table that has to
    -- be migrated the moment it is taken seriously.
    supplier_name      TEXT    NOT NULL,
    date               TEXT    NOT NULL,
    -- The supplier's own bill number. Theirs, not ours: it is how a shopkeeper finds this
    -- delivery again in the pile of paper the supplier sent, and it is not unique here
    -- because two suppliers can both call a bill "1".
    invoice_ref        TEXT,
    total_amount       REAL    NOT NULL DEFAULT 0,
    sync_status        TEXT    NOT NULL DEFAULT 'pending',
    created_at         TEXT    NOT NULL DEFAULT (datetime('now')),
    created_by_user_id INTEGER REFERENCES users (id)
);

CREATE INDEX idx_purchases_date ON purchases (date);

CREATE TABLE purchase_lines (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    purchase_id INTEGER NOT NULL REFERENCES purchases (id),
    item_id     INTEGER NOT NULL REFERENCES items (id),
    quantity    REAL    NOT NULL,
    -- What was paid, never what it sells for. These must not be conflated: cost_price
    -- belongs to one delivery from one supplier on one day, while the selling rate lives
    -- on the item and in the price lists. Writing a cost into `items.rate` would silently
    -- re-price the shop's whole catalogue off a supplier's invoice.
    cost_price  REAL    NOT NULL DEFAULT 0,
    line_total  REAL    NOT NULL DEFAULT 0
);

CREATE INDEX idx_purchase_lines_purchase ON purchase_lines (purchase_id);
CREATE INDEX idx_purchase_lines_item     ON purchase_lines (item_id);
