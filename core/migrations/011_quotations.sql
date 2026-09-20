-- 011_quotations: what a sale might be, before it is one.
--
-- A quotation is an offer. An invoice is a record of something that happened. Keeping
-- them in separate tables rather than adding a `draft` flag to `invoices` is the whole
-- design: an invoice is never edited and never deleted, because it was handed to a
-- customer and a GST return was filed on it, while a quote is meant to be reworked until
-- the customer agrees. A single table would have to be both, and the rule that makes
-- invoices trustworthy is the one that would have to give.
--
-- Nothing here touches stock or the customer's balance. A quote does not reserve goods
-- and does not put anybody in debt; both of those begin at conversion, which goes through
-- `Db::create_invoice` like every other sale rather than duplicating it.

CREATE TABLE quotations (
    id                 INTEGER PRIMARY KEY AUTOINCREMENT,
    -- Its own series, Q-YYYY-NNNN, counted separately from invoices and credit notes. A
    -- quote number that could be mistaken for an invoice number is a quote that will
    -- eventually be paid against.
    quote_no           TEXT    NOT NULL UNIQUE,
    date               TEXT    NOT NULL,
    -- NULL means the offer does not lapse. Not the same as an expiry of today: a shop
    -- that never sets one should not find its quotes dead the next morning.
    valid_until        TEXT,
    -- Nullable, unlike `invoices.customer_id`. A counter often prices something up before
    -- knowing who is asking — a walk-in wanting a figure for a job. That quote is real
    -- and worth keeping; it simply cannot be converted until somebody is named, because
    -- an invoice with no customer is not a document GST recognises.
    customer_id        INTEGER REFERENCES customers (id),
    -- 'draft' | 'sent' | 'converted' | 'rejected' | 'expired'
    status             TEXT    NOT NULL DEFAULT 'draft' CHECK (
                           status IN ('draft', 'sent', 'converted', 'rejected', 'expired')
                       ),
    -- The same summary shape an invoice carries, and for the same reason: these are
    -- frozen figures, computed once by the same GST code that prices a real bill. What
    -- makes a quote worth anything is that the number on it is the number the customer
    -- will be charged.
    pre_discount_subtotal   REAL NOT NULL DEFAULT 0,
    discount_amount         REAL NOT NULL DEFAULT 0,
    invoice_discount_type   TEXT NOT NULL DEFAULT 'none',
    invoice_discount_value  REAL NOT NULL DEFAULT 0,
    invoice_discount_amount REAL NOT NULL DEFAULT 0,
    subtotal                REAL NOT NULL DEFAULT 0,
    cgst                    REAL NOT NULL DEFAULT 0,
    sgst                    REAL NOT NULL DEFAULT 0,
    igst                    REAL NOT NULL DEFAULT 0,
    grand_total             REAL NOT NULL DEFAULT 0,
    -- The invoice this became. Set once, at conversion, and never cleared — it is how
    -- anybody asks "what happened to that quote" and gets an answer.
    converted_invoice_id INTEGER REFERENCES invoices (id),
    notes              TEXT,
    sync_status        TEXT    NOT NULL DEFAULT 'pending',
    created_at         TEXT    NOT NULL DEFAULT (datetime('now')),
    updated_at         TEXT    NOT NULL DEFAULT (datetime('now')),
    created_by_user_id INTEGER REFERENCES users (id)
);

-- The list screen filters on status and sorts by date; the expiry sweep reads exactly
-- the open ones with a date on them.
CREATE INDEX idx_quotations_status   ON quotations (status, date);
CREATE INDEX idx_quotations_customer ON quotations (customer_id, date);

-- Mirrors `invoice_lines` column for column, including every frozen discount figure, so
-- one quoted line carries everything needed to bill it exactly as quoted. A narrower
-- table would mean recomputing at conversion from a rate that may since have moved,
-- which is the one thing a quote exists to prevent.
CREATE TABLE quotation_lines (
    id                     INTEGER PRIMARY KEY AUTOINCREMENT,
    quotation_id           INTEGER NOT NULL REFERENCES quotations (id) ON DELETE CASCADE,
    item_id                INTEGER NOT NULL REFERENCES items (id),
    qty                    REAL    NOT NULL,
    -- The rate as quoted, resolved from the customer's price list at the moment the quote
    -- was drafted. Deliberately frozen: if it re-read the price list at conversion, a
    -- quote would be a promise the shop could break by editing a number.
    rate                   REAL    NOT NULL,
    tax_rate               REAL    NOT NULL,
    line_total             REAL    NOT NULL DEFAULT 0,
    discount_type          TEXT    NOT NULL DEFAULT 'none',
    discount_value         REAL    NOT NULL DEFAULT 0,
    discount_amount        REAL    NOT NULL DEFAULT 0,
    invoice_discount_share REAL    NOT NULL DEFAULT 0,
    taxable_value          REAL    NOT NULL DEFAULT 0
);

CREATE INDEX idx_quotation_lines_quotation ON quotation_lines (quotation_id);
