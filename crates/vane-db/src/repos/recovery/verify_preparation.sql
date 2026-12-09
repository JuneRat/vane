-- The state and its prepared/admitted receipts must agree. This is read-only;
-- no missing or corrupt state may be interpreted as a fresh open database.
SELECT NOT EXISTS (
    SELECT 1 FROM recovery_admission r
    WHERE NOT r.singleton
       OR r.epoch = '00000000-0000-0000-0000-000000000000'
       OR (r.held AND (r.admitted_at IS NOT NULL OR r.evidence_hash IS NOT NULL))
       OR (NOT r.held AND (
           r.admitted_at IS NULL OR r.evidence_hash IS NULL
           OR r.evidence_hash !~ '^[0-9a-f]{64}$'
       ))
       OR NOT EXISTS (
           SELECT 1 FROM recovery_admission_audit a
           WHERE a.epoch = r.epoch AND a.action = 'prepared'
       )
       OR (r.held AND EXISTS (
           SELECT 1 FROM recovery_admission_audit a
           WHERE a.epoch = r.epoch AND a.action = 'admitted'
       ))
       OR (NOT r.held AND NOT EXISTS (
           SELECT 1 FROM recovery_admission_audit a
           WHERE a.epoch = r.epoch AND a.action = 'admitted'
             AND a.evidence->>'hash' = r.evidence_hash
             AND a.evidence->'version' = '1'::jsonb
       ))
)
AND (EXISTS (SELECT 1 FROM recovery_admission)
     OR NOT EXISTS (SELECT 1 FROM recovery_admission_audit))
AND NOT EXISTS (
    SELECT 1 FROM recovery_admission_audit a
    WHERE a.id = '00000000-0000-0000-0000-000000000000'
       OR a.epoch = '00000000-0000-0000-0000-000000000000'
       OR a.action NOT IN ('prepared', 'admitted')
       OR (a.action = 'admitted' AND NOT EXISTS (
           SELECT 1 FROM recovery_admission_audit p
           WHERE p.epoch = a.epoch AND p.action = 'prepared'
       ))
)
