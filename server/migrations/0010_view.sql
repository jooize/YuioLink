-- For a photo in a format few browsers draw (HEIC): the type and size of the
-- JPEG its sender's browser made of it, kept beside it for the page to show.
ALTER TABLE links ADD COLUMN view_type TEXT;
ALTER TABLE links ADD COLUMN view_size INTEGER;
