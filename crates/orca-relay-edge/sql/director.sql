-- Run as the database owner before starting directors that share this database.
BEGIN;
SELECT pg_advisory_xact_lock(712382014, 1);
CREATE SCHEMA IF NOT EXISTS ruca_relay;
CREATE TABLE IF NOT EXISTS ruca_relay.cluster (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    id uuid NOT NULL DEFAULT gen_random_uuid()
);
INSERT INTO ruca_relay.cluster (singleton) VALUES (true) ON CONFLICT DO NOTHING;
CREATE TABLE IF NOT EXISTS ruca_relay.placements (
    director text NOT NULL,
    host text NOT NULL CHECK (host ~ '^[A-Za-z0-9_-]{16}$'),
    owner_id text NOT NULL,
    cell_origin text NOT NULL,
    PRIMARY KEY (director, host)
);
COMMIT;
SELECT id AS cluster_id FROM ruca_relay.cluster WHERE singleton;
