ALTER TABLE sync_tasks
    ADD COLUMN local_root_dev text,
    ADD COLUMN local_root_ino text,
    ADD CONSTRAINT sync_tasks_local_root_identity_pair CHECK (
        (local_root_dev IS NULL AND local_root_ino IS NULL)
        OR (
            local_root_dev IS NOT NULL AND local_root_ino IS NOT NULL
            AND local_root_dev ~ '^(0|[1-9][0-9]{0,19})$'
            AND local_root_ino ~ '^(0|[1-9][0-9]{0,19})$'
            AND local_root_dev::numeric <= 18446744073709551615
            AND local_root_ino::numeric <= 18446744073709551615
        )
    );
