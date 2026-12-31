-- A file link made before its file has arrived. While it waits, `content` is blank
-- and these are set: until when it waits (put off for as long as bytes come), and
-- how many bytes were announced, which count against the room for files from the
-- start. How far it has come is only in the server's memory. Both are NULL once the
-- file is there.
ALTER TABLE links ADD COLUMN arriving_until TEXT;
ALTER TABLE links ADD COLUMN arriving_size INTEGER;
