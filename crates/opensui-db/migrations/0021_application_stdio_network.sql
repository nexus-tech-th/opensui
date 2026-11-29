-- Existing installations start in an isolated network namespace.
ALTER TABLE applications ADD COLUMN allow_stdio_network INTEGER NOT NULL DEFAULT 0
    CHECK (allow_stdio_network IN (0, 1) AND (allow_stdio_network = 0 OR transport = 'stdio'));
