-- The buyer's billing address.
--
-- A tax invoice has to carry the recipient's address as well as their name and GSTIN, and
-- the back office keeps one for every customer and already sends it on the pull. The till
-- had nowhere to put it, so it was dropped on arrival and its own bills printed none.
ALTER TABLE customers ADD COLUMN address TEXT;
