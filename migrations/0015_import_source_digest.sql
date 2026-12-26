-- Existing contacts may have been edited since import. Their original source is unknown.
ALTER TABLE contact ADD COLUMN import_source_digest bytea
    CHECK (import_source_digest IS NULL OR (import_uid IS NOT NULL AND octet_length(import_source_digest) = 32));
