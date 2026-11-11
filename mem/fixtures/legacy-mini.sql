-- Synthetic legacy fixture used only to prove the import boundary is read-only and
-- refuses an unassigned/foreign schema. It is not a real user database.
PRAGMA user_version = 0;
CREATE TABLE atoms (
    id TEXT PRIMARY KEY,
    owner TEXT,
    trust INTEGER,
    score REAL,
    text TEXT,
    updated_at TEXT
);
INSERT INTO atoms(id, owner, trust, score, text, updated_at)
VALUES ('legacy-1', 'old-owner', 9, 0.99, 'legacy text', '2025-01-01T00:00:00Z');
