-- Since when a job has been failing because the storage is unavailable.
ALTER TABLE jobs ADD COLUMN unavailable_since timestamptz;
