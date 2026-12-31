-- A file from someone who was neither invited nor on a trusted network. All such
-- files together are held to a part of the room (anyone.rs). Who it was is not kept.
ALTER TABLE links ADD COLUMN from_anyone INTEGER NOT NULL DEFAULT 0;
