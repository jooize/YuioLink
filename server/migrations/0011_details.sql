-- What a photo's sender chose to share of what it says of itself: the keywords it
-- is filed under, one to a line, for its page (blanked with the file); and whether
-- some of what the camera wrote was let stay in it.
ALTER TABLE links ADD COLUMN file_keywords TEXT;
ALTER TABLE links ADD COLUMN file_chosen INTEGER NOT NULL DEFAULT 0;
