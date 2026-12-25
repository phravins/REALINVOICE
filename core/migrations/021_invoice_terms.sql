-- The invoice header the web's form has and the till's did not: when the bill falls due,
-- the buyer's reference or PO, free-text notes, and whether tax is payable by the buyer
-- under reverse charge. All optional; a bill raised without them is the same bill it was.
--
-- `due_date` is what Receivables ages the bill by. Absent, a bill is due the day it was
-- raised, which is the web's rule for a customer with no credit days.
ALTER TABLE invoices ADD COLUMN due_date TEXT;
ALTER TABLE invoices ADD COLUMN reference_no TEXT;
ALTER TABLE invoices ADD COLUMN notes TEXT;
ALTER TABLE invoices ADD COLUMN reverse_charge INTEGER NOT NULL DEFAULT 0;
