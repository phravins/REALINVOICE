-- Two tables migration 014 declared synced, or should have, and did not equip.
--
-- `item_prices` was listed in SYNC_TABLES but never given a uid, so it could not sync in
-- either direction: an inbound row looked itself up by `uid` on a table with no such
-- column and the apply failed outright. `quotation_lines` was not listed at all, which
-- meant a quotation crossed as a header with no lines on it — an empty quote, which is
-- worse than no quote, because it looks like one.
--
-- Same shape as 014 for both: a uid column, a partial unique index, a trigger to fill it
-- on insert, and a backfill for rows that are already here.

ALTER TABLE item_prices     ADD COLUMN uid TEXT;
ALTER TABLE quotation_lines ADD COLUMN uid TEXT;

CREATE UNIQUE INDEX idx_item_prices_uid     ON item_prices (uid)     WHERE uid IS NOT NULL;
CREATE UNIQUE INDEX idx_quotation_lines_uid ON quotation_lines (uid) WHERE uid IS NOT NULL;

-- The randomblob calls are written inline, not hoisted into a subquery. A subquery is
-- evaluated once and its single value handed to every row, which would give an existing
-- catalogue one uid shared between all of its rows and trip the unique index above
-- halfway through the upgrade.
UPDATE item_prices
   SET uid = lower(substr(hex(randomblob(4)), 1, 8) || '-' ||
                   substr(hex(randomblob(2)), 1, 4) || '-4' ||
                   substr(hex(randomblob(2)), 1, 3) || '-a' ||
                   substr(hex(randomblob(2)), 1, 3) || '-' ||
                   substr(hex(randomblob(6)), 1, 12))
 WHERE uid IS NULL;

UPDATE quotation_lines
   SET uid = lower(substr(hex(randomblob(4)), 1, 8) || '-' ||
                   substr(hex(randomblob(2)), 1, 4) || '-4' ||
                   substr(hex(randomblob(2)), 1, 3) || '-a' ||
                   substr(hex(randomblob(2)), 1, 3) || '-' ||
                   substr(hex(randomblob(6)), 1, 12))
 WHERE uid IS NULL;

CREATE TRIGGER item_prices_uid AFTER INSERT ON item_prices WHEN NEW.uid IS NULL
BEGIN
    UPDATE item_prices SET uid = lower(substr(hex(randomblob(4)), 1, 8) || '-' ||
              substr(hex(randomblob(2)), 1, 4) || '-4' ||
              substr(hex(randomblob(2)), 1, 3) || '-a' ||
              substr(hex(randomblob(2)), 1, 3) || '-' ||
              substr(hex(randomblob(6)), 1, 12)) WHERE id = NEW.id;
END;

CREATE TRIGGER quotation_lines_uid AFTER INSERT ON quotation_lines WHEN NEW.uid IS NULL
BEGIN
    UPDATE quotation_lines SET uid = lower(substr(hex(randomblob(4)), 1, 8) || '-' ||
              substr(hex(randomblob(2)), 1, 4) || '-4' ||
              substr(hex(randomblob(2)), 1, 3) || '-a' ||
              substr(hex(randomblob(2)), 1, 3) || '-' ||
              substr(hex(randomblob(6)), 1, 12)) WHERE id = NEW.id;
END;
