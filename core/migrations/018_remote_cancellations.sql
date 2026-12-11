-- An invoice cancelled in the back office.
--
-- A tax invoice is never deleted: its number stays used and the record stays standing.
-- When the owner cancels one of this till's bills in the back office (billed twice, wrong
-- customer), the cancellation comes down on the next pull as an `invoice_cancellations`
-- row and is recorded here, on the bill itself, so the till shows it for what it is.
--
-- Both columns are written only by applying a pulled cancellation. Nothing on the till
-- sets them, and a till never cancels on its own: that decision is the office's.
ALTER TABLE invoices ADD COLUMN cancelled_at  TEXT;
ALTER TABLE invoices ADD COLUMN cancel_reason TEXT;
