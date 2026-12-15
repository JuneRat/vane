-- One reminder per execution, even when several folders require intervention.
CREATE TABLE organizer_alerts (
    execution_id uuid PRIMARY KEY REFERENCES organizer_executions(id) ON DELETE CASCADE,
    eligible_at timestamptz NOT NULL,
    last_attempt timestamptz NOT NULL,
    outcome text NOT NULL CHECK (outcome IN ('sending','deferred','acknowledged')),
    rounds integer NOT NULL CHECK (rounds > 0)
);

CREATE INDEX organizer_sync_review ON organizer_sync_requests(execution_id)
    WHERE status IN ('NEEDS_REVIEW','NO_MATCH');
CREATE INDEX organizer_library_review ON library_requests(organizer_request_id)
    WHERE source='organizer' AND status IN ('failed','needs_review');
CREATE INDEX organizer_execution_review ON organizer_executions(id)
    WHERE status IN ('NEEDS_REVIEW','FAILED');

CREATE VIEW organizer_alert_conditions AS
    SELECT e.id AS execution_id FROM organizer_executions e
    JOIN (
        SELECT id FROM organizer_executions WHERE status IN ('NEEDS_REVIEW','FAILED')
        UNION
        SELECT execution_id FROM organizer_sync_requests WHERE status IN ('NEEDS_REVIEW','NO_MATCH')
        UNION
        SELECT q.execution_id FROM library_requests l
        JOIN organizer_sync_requests q ON q.id=l.organizer_request_id
        WHERE l.source='organizer' AND l.status IN ('failed','needs_review')
    ) issues ON issues.id=e.id
    WHERE e.environment='OPEN115' AND NOT EXISTS (
        SELECT 1 FROM organizer_execution_dispositions d WHERE d.execution_id=e.id
    );
