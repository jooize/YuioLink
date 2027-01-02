# The terms, read against the code

The terms at `/legal` (`server/src/legal.rs`) have to say what the site does. Two
things hold them to it, and a release goes out only when both are done.

**Checked by the tests** (`server/src/terms_check.rs`): every database column, cookie,
name in the browser's storage and thing the server holds in memory has a sentence in
the current terms, and the times in the terms are the ones in the code. Something new
fails a test until it has a sentence.

**Read by someone**: the tests cannot tell what is *done* with something already kept,
such as who can now see it, or whether deleting really deletes. So before each release,
read the terms beside what it changes:

```
git diff v0.19.2.. -- server/src server/static deploy
```

Ask of each change: does it keep, show, send or delete something the terms describe
otherwise, or not at all? If so, either the code or the terms are wrong. Terms change by
a new version in `legal.rs`, never by an edit. Then add a line on top here. A test and
the release itself refuse a version without one.

| Release | Terms | What was read, and what came of it |
|---|---|---|
| v0.20.0 | 2027-01-02T143000Z | No reload of a one-time link, the Quality bar, JPEG XL, and images that cannot be cleaned. New terms: the sentences on the reload and its key are gone with the code, and a one-time text or address is said to be shown once. The backups sentence still holds, also for a one-time link that nobody had opened. A JPEG XL is cleaned, shown and deleted as a HEIC photo is. An image that cannot be cleaned is now refused, so less is kept than before. |
| v0.19.2 | 2027-01-02T013000Z | The reload of a one-time link, the pin's note, and Quality. The cookie for reloads is gone from the code and the terms: the tab's copy names its key itself. The address to report a link to is there now. The sentences on reloads and pins still say what is done. |
| v0.19.1 | 2027-01-01T220000Z | All of the code against all of the terms, for the first time. New terms: showing a one-time link again, pins, the third cookie, and what the version before left out (keywords, daily counts, when a link was made, the key's fingerprint, all that is in a backup). One fault in the code: deleting a link left its text or address in the database until it expired, so now it goes at once. |
