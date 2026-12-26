-- True for a link the catalogue supplied, which "Refresh links" may replace.
ALTER TABLE item_links ADD COLUMN from_catalogue boolean NOT NULL DEFAULT false;
