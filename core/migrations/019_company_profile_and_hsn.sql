-- Who is selling, and what is being sold under which code.
--
-- A GST tax invoice has to name its supplier (legal name, address, state, GSTIN) and,
-- for a registered seller, carry the HSN or SAC code of each line. Until now the till
-- knew neither: its bills said nothing about the shop, and the item's code — which the
-- back office already holds and sends — was dropped on arrival for want of a column.
--
-- `items.hsn_sac` is the item master's code. `invoice_lines.hsn_sac` is the code the
-- line was billed under, copied from the item when the line is written, so a later edit
-- to the item cannot rewrite a bill that has already been issued.
ALTER TABLE items ADD COLUMN hsn_sac TEXT;
ALTER TABLE invoice_lines ADD COLUMN hsn_sac TEXT;

-- The seller. One row, or none on a till that has never been told.
--
-- On a till linked to a back office the row comes down on the pull, as `company_profile`,
-- and the office is the only place it is edited. On a till that stands alone the owner
-- fills it in here. `state` is the two-letter code the till uses everywhere else
-- (`TN`, `KA`), and it decides CGST and SGST against IGST once it is set.
CREATE TABLE company_profile (
    id            INTEGER PRIMARY KEY CHECK (id = 1),
    uid           TEXT,
    legal_name    TEXT NOT NULL,
    trade_name    TEXT,
    address       TEXT,
    state         TEXT NOT NULL,
    gstin         TEXT,
    pan           TEXT,
    phone         TEXT,
    email         TEXT,
    bank_name     TEXT,
    bank_account  TEXT,
    ifsc          TEXT,
    upi_id        TEXT,
    invoice_terms TEXT,
    updated_at    TEXT NOT NULL DEFAULT (datetime('now'))
);
