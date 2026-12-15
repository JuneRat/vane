-- Created by the first core, never by migrate or the read-only verifier.
CREATE TABLE public.master_key_check (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    id uuid NOT NULL,
    envelope bytea NOT NULL CHECK (octet_length(envelope) > 0)
);
