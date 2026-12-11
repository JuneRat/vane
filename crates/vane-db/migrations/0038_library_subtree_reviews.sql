-- A completed parent observation only nominates a known subtree for review.
-- No existing business row or remote object is removed or reclassified.
ALTER TABLE library_observations ADD COLUMN subtrees_registered BOOLEAN NOT NULL DEFAULT false;
CREATE TABLE library_subtree_reviews (
    id UUID PRIMARY KEY,
    request_id UUID NOT NULL REFERENCES library_observations(request_id) ON DELETE RESTRICT,
    target JSONB NOT NULL CHECK (jsonb_typeof(target)='object'),
    directory_id TEXT NOT NULL CHECK (directory_id ~ '^[1-9][0-9]{0,18}$'),
    relative_path TEXT NOT NULL CHECK (relative_path<>''),
    member_count INTEGER NOT NULL CHECK (member_count BETWEEN 1 AND 50000),
    state TEXT NOT NULL DEFAULT 'open' CHECK (state IN ('open','complete','deferred','gap','archived')),
    issue TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    completed_at TIMESTAMPTZ,
    UNIQUE(request_id,directory_id)
);
CREATE TABLE library_subtree_members (
    review_id UUID NOT NULL REFERENCES library_subtree_reviews(id) ON DELETE RESTRICT,
    object_id TEXT NOT NULL CHECK (object_id ~ '^[1-9][0-9]{0,18}$'),
    member JSONB NOT NULL CHECK (jsonb_typeof(member)='object'),
    fact TEXT CHECK (fact IN ('present','missing','unknown')),
    observed_at TIMESTAMPTZ,
    PRIMARY KEY(review_id,object_id),
    CHECK ((fact IS NULL)=(observed_at IS NULL))
);
CREATE INDEX library_subtree_unchecked_idx ON library_subtree_members(review_id,object_id) WHERE fact IS NULL;
