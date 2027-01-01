-- A link its creator deleted forgets what it held at once (`db::delete_link`). Until
-- now that stayed in its row, which nobody could read, until the link would have
-- expired. A file's `content` is the id its bytes are found by, and goes with them.
UPDATE links SET content = '' WHERE withdrawn = 1 AND kind != 'file';
