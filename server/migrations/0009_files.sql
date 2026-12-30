-- A third kind of link: a file, shown on its page when it is an image.
--
-- The bytes are never here. They sit in a directory beside the database (see
-- server/src/files.rs) and `content` holds the random id that names them there,
-- blank once they are deleted. The nightly backup copies this database only, so
-- no backup keeps a file past the link's expiry.
--
-- SQLite cannot change a CHECK in place, so the table is rebuilt. Nothing
-- refers to it by foreign key.
CREATE TABLE links_new (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    name         TEXT    NOT NULL COLLATE NOCASE UNIQUE,
    kind         TEXT    NOT NULL CHECK (kind IN ('redirect', 'text', 'file')),
    content      TEXT    NOT NULL,
    -- For a file, the image type it is shown as; NULL when it only downloads.
    content_type TEXT,
    encrypted    INTEGER NOT NULL DEFAULT 0,
    created_at   TEXT    NOT NULL DEFAULT (datetime('now')),
    expires_at   TEXT    NOT NULL,
    max_uses     INTEGER,
    uses         INTEGER NOT NULL DEFAULT 0,
    withdrawn    INTEGER NOT NULL DEFAULT 0,
    words        INTEGER NOT NULL DEFAULT 1,
    creator_token_hash BLOB,
    file_name    TEXT,
    file_size    INTEGER,
    file_width   INTEGER,
    file_height  INTEGER,
    -- For an image that was cleaned, also one that only downloads: its type,
    -- which its address ends in. NULL for a file kept as it was sent.
    clean_type   TEXT,
    -- What the sender wrote to go with it, and where a photo was taken when they
    -- chose to share that ("59.32930,18.06860"). Both are blanked with the file.
    file_caption  TEXT,
    file_location TEXT,
    -- For a file kept as it was sent: what its first bytes say it is, where that
    -- is known (server/src/holds.rs). Its page warns by it.
    file_holds   TEXT,
    -- Whether what is kept is byte for byte what the sender had: 'original',
    -- 'cleaned' or 'converted'. And its SHA-256, blanked with the file, since it
    -- names the contents to whoever has a copy.
    file_state   TEXT,
    file_sha256  TEXT,
    -- For an image kept as the file it was sent as: the type and size of the
    -- cleaned copy beside it.
    copy_type    TEXT,
    copy_size    INTEGER,
    -- When a revealed one-time file goes: the browser that spent the use has
    -- until then to fetch it. NULL until the use is spent.
    file_until   TEXT,
    -- The invite whose holder shared the file, so revoking one can take its
    -- files along. NULL for a file from a trusted network, and for every
    -- other kind of link.
    invite_id    INTEGER
);

INSERT INTO links_new
    (id, name, kind, content, content_type, encrypted, created_at, expires_at,
     max_uses, uses, withdrawn, words, creator_token_hash)
SELECT id, name, kind, content, content_type, encrypted, created_at, expires_at,
       max_uses, uses, withdrawn, words, creator_token_hash
FROM links;

DROP TABLE links;
ALTER TABLE links_new RENAME TO links;

CREATE INDEX idx_links_expires ON links (expires_at);
CREATE INDEX idx_links_words ON links (words);
CREATE INDEX idx_links_files ON links (kind) WHERE kind = 'file';

-- Permission to share files, handed out by the operator with
-- `yuiolink-server invite`. The link that carries one holds a 256-bit token;
-- only its SHA-256 is here (see 0007 for why a bare hash is enough).
CREATE TABLE invites (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    -- What the operator calls it. Shown to nobody else.
    label          TEXT    NOT NULL,
    token_hash     BLOB    NOT NULL UNIQUE,
    created_at     TEXT    NOT NULL DEFAULT (datetime('now')),
    -- After this it can no longer be accepted.
    accept_by      TEXT    NOT NULL,
    -- How long a browser that accepts it may share files.
    access_seconds INTEGER NOT NULL,
    -- How many browsers may accept it, and how many have.
    devices        INTEGER NOT NULL,
    accepted       INTEGER NOT NULL DEFAULT 0
);

-- One browser that accepted an invite. Its cookie holds the token.
CREATE TABLE passes (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    invite_id  INTEGER NOT NULL REFERENCES invites (id) ON DELETE CASCADE,
    token_hash BLOB    NOT NULL UNIQUE,
    expires_at TEXT    NOT NULL
);

CREATE INDEX idx_passes_invite ON passes (invite_id);
