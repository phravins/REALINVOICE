-- The one row every node is shipped, under the one identity.
--
-- Migration 007 inserts the 'Retail' price list, and 014 then gave every row a uid where
-- it sat — so each node minted a different identity for a row that is the same row by
-- construction, not by coincidence. Two nodes, two uids, one shipped list.
--
-- 016's natural-key reconciliation catches most of a case like this, but not this one:
-- the first thing to cross may be a RENAME, which arrives under a name the other node has
-- never held and so matches nothing. Recognition after the fact cannot fix an identity
-- that should have been shared from the start. So it is shared from the start: a fixed
-- uid every node computes the same way, because it is written here rather than generated.
--
-- The literal is deliberately not something a uid trigger could produce — those always
-- emit `-4xxx-axxx-` — so it cannot collide with a row that was minted normally.
--
-- This changes an identity that has already been minted, which is only safe because no
-- back office has yet served a pull: there is nothing out there holding the old uid. It
-- would not be safe later, and there is no second shipped row to do this to.
UPDATE price_lists
   SET uid = '00000000-0000-4000-8000-00000000ffff'
 WHERE id = (SELECT MIN(id) FROM price_lists);

-- Any alias recorded against the old identity now points at nothing.
DELETE FROM uid_aliases WHERE table_name = 'price_lists';
