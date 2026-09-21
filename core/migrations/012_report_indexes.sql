-- 012_report_indexes: the access patterns reporting actually uses.
--
-- No new tables and no new columns. Every figure the reports show already exists and is
-- already correct; this stage only reads it. What was missing was the shape of the reads.
--
-- Date-range filtering is the primary access pattern across all three reports, and two of
-- the three date columns were already indexed (`invoices.date` since 001, `credit_notes.date`
-- since 005). The gaps are below.

-- `payments` had only (customer_id, date) — right for "this customer's ledger", useless for
-- "everything collected on Tuesday", because the leading column is the one not being
-- constrained. The register asks the second question on every load: money taken today
-- includes payments against invoices from any previous day and from any customer.
CREATE INDEX idx_payments_date ON payments (date);

-- Both line tables are grouped by item for the top-sellers report and scanned by item for
-- the per-rate GST breakdown; neither had an index on item_id, so both were full scans
-- that grew with every bill ever raised.
CREATE INDEX idx_invoice_lines_item     ON invoice_lines (item_id);
CREATE INDEX idx_credit_note_lines_item ON credit_note_lines (item_id);

-- The GST summary groups by the rate actually charged on each line, which is a column
-- rather than a business-wide constant: a shop sells 5% cement beside 28% paint, and a
-- report that assumed one rate would be wrong for every shop that has two.
CREATE INDEX idx_invoice_lines_tax_rate     ON invoice_lines (tax_rate);
CREATE INDEX idx_credit_note_lines_tax_rate ON credit_note_lines (tax_rate);
