-- When the same real thing was recorded independently on two nodes.
--
-- Every node runs the same migrations, so every node seeds its own 'Retail' price list —
-- and each one gets its own uid, because a uid is minted where the row is written. Two
-- records, one real price list. The same happens without any seed data: two tills both
-- add item BOLT-8 on a morning when the back office is unreachable, or a customer walks
-- into both shops and is keyed in twice under the same mobile number.
--
-- Until now the second one to arrive hit the natural-key UNIQUE constraint and the apply
-- failed, which the pull loop counted as refused and moved past. So a price list renamed
-- on the web never reached the till, and nothing said why.
--
-- The answer is not to pick a winner. Each node keeps its own row, under its own uid, and
-- records that the far end's uid means the same thing. Both nodes do this independently
-- and symmetrically, so neither has to be told which identity is the real one, and no uid
-- is ever rewritten — rewriting one would strand every row already pushed that points at
-- it.
CREATE TABLE uid_aliases (
    table_name    TEXT NOT NULL,
    -- The uid the far end uses.
    alias_uid     TEXT NOT NULL,
    -- The uid this node files that record under.
    canonical_uid TEXT NOT NULL,
    noticed_at    TEXT NOT NULL DEFAULT (datetime('now')),
    PRIMARY KEY (table_name, alias_uid)
) WITHOUT ROWID;

-- For the reverse question: which foreign uids point at this row. Reported on the Sync
-- screen, where a shop that has somehow ended up with two of something needs to see it.
CREATE INDEX idx_uid_aliases_canonical ON uid_aliases (table_name, canonical_uid);
