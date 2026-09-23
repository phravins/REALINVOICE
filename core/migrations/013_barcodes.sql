-- 013_barcodes: what is printed on the product, as opposed to what the shop calls it.
--
-- `item_code` is the shop's own SKU — CEM-OPC-53 — chosen by whoever set the catalogue up
-- and meaningful to them. `barcode` is whatever the manufacturer printed on the bag, or
-- whatever the shop printed itself for the things that arrive unmarked. They are
-- different facts about the same item and neither can stand in for the other: two
-- suppliers' cement can share a shop's SKU convention and never share an EAN.
ALTER TABLE items ADD COLUMN barcode TEXT;

-- Unique **when set**. A partial index is the whole point: SQLite treats every NULL as
-- distinct in a plain unique index, which would technically work, but saying it in the
-- index is saying what is meant — most items have no barcode, and those are not all
-- colliding with each other.
--
-- Scanning is an exact-match lookup on this column and nothing else, so the index is what
-- makes a scan at a counter feel instant rather than a table scan that grows with the
-- catalogue.
CREATE UNIQUE INDEX idx_items_barcode ON items (barcode) WHERE barcode IS NOT NULL;
