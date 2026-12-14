CREATE TABLE organizer_checks (
    rule_id uuid PRIMARY KEY REFERENCES organizer_rules(id) ON DELETE CASCADE,
    rule_updated_at timestamptz NOT NULL,
    next_check timestamptz NOT NULL,
    stable_hash text CHECK (stable_hash ~ '^[a-f0-9]{64}$')
);
