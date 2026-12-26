-- The order an item's links are shown in, from 0.
ALTER TABLE item_links ADD COLUMN position integer NOT NULL DEFAULT 0;
