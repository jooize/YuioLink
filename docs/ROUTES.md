# Routes

The authoritative route reference, matching `server/src/web.rs::router`.
Model in one line: **GET previews, POST spends** (Post/Redirect/Get), so
crawlers and prefetchers can never spend a use.

There is no `POST /:name/go`. Following an unlimited redirect is a plain
`<a href>` on the preview page: nothing is spent (an unlimited link has no use
to spend), and a link — unlike a form — has nothing for the CSP's
`form-action 'self'` to block at the redirect hop. Whether the destination may
be emitted as an `href` at all is decided at **render time**, in
`views::is_linkable`, on both the preview page and the revealed page; a scheme
off `DEFAULT_ALLOWED_SCHEMES` is printed and given no control.

## Pages

| Route | Method | Behavior |
|-------|--------|----------|
| `/` | GET | Landing page: the create form (works without JS). |
| `/` | POST | No-JS create (form-encoded). Renders a server-side result page. Rate-limited. |
| `/:name` | GET | The always-preview resolver. Spends **no** use. A live redirect (or one-time Text) renders the interstitial; unlimited Text renders immediately; unlimited files show their page; a visitor with a valid `yl_reveal` cookie gets the revealed view here; spent/withdrawn is **410 Gone**; expired/unknown is **404**. A trailing `+` is accepted and ignored. |
| `/:name/reveal` | POST | Spend a **one-time** link's use (redirect or Text): `uses`+1, set the path-scoped `yl_reveal` HMAC cookie (~10 min), 303 back to `/:name`, which renders the revealed view. With `again=1` the page then carries a locked copy, for reloads in the next ten minutes. That render redacts the row **and** expires the cookie (`Max-Age=0`), so the capability lives exactly one request. |
| `/:name/again` | POST | The page of a revealed one-time link once more, for the tab that revealed it in the last ten minutes (docs/PREVIEW.md). Takes that tab's locked copy (`locked`, form-encoded); **410** without it, or when its key is gone. |
| `/:name/forget` | POST | Delete Now: takes the tab's locked copy (`locked`) and forgets its key. **204** always. |
| `/:name/progress` | GET | How far a file link's file has come, while it is on its way: `{"state": "arriving", "received": 1200, "size": 4000}`, where `state` is `arriving`, `finishing` or `cut_off`. `{"state": "ready"}` for any other live link, **404** for none. It says nothing the link's page does not. `Cache-Control: no-store`. |
| `/:name/:address` | GET | A file link's bytes, or its cleaned copy's (docs/FILES.md). The address is random and belongs to the file, so it shows that file or **404**, never what the name comes to mean later. Spends no use. Images (PNG, JPEG, GIF, WebP, AVIF) are served inline as what they are, and other sites may show them; anything else is `application/octet-stream`, to save. `Cache-Control: private, no-store`. A one-time link's file is served only to the browser holding its `yl_reveal` cookie, for the cookie's ten minutes; to everyone else it is **404**. |
| `/invite` | GET | Whether this browser may share files, why, and until when (docs/FILES.md). |
| `/invite/:token` | GET, POST | GET shows what an invite gives and spends nothing. POST accepts it: sets the pass cookie, 303 to `/invite`. A spent, expired, revoked or unknown invite is **410** either way. |
| `/invite/leave` | POST | Gives up this browser's pass. |
| `/:name/card.png` | GET | The og:image share card (redirects only). Spends no use; `Cache-Control: max-age=3600`. |
| `/:name/qr.svg` | GET | The QR code beside a created link: `<base_url><name>` as an SVG, accent-blue ink on a white tile. No database lookup, so it answers for any name-shaped segment and reveals nothing about whether a link exists; anything else is **404**. `Cache-Control: max-age=3600`. |
| `/help` | GET | The usage page: why links expire, what the three types and two kinds are for, worked scenarios, and the `curl` endpoint (printed with this instance's base URL, so a copied command targets the host being read). Static — touches no database. |
| `/demo` | GET | Every way the site shows hidden characters, on sample text: live copies of the create form's field (nothing there creates a link), and links to the two sample link pages. Static — touches no database. |
| `/demo/text` | GET | A text link's page on a sample, named `demo` (a reserved word, so never a real link). Touches no database. |
| `/demo/redirect` | GET | A redirect's preview page on a sample address, named `demo`. Its button goes to the sample's destination, example.com. Touches no database. |
| `/healthz` | GET | Deploy/update health probe. Touches the database, so a failed migration reads as unhealthy. |
| `/stats` | GET | Public aggregate counters: live links, created (by type and kind), opened, previewed, revealed, expired, and the last 7 UTC days. Reads the `stats` table, which holds nothing but `(day, metric, count)` — no IP, user agent, referrer, link name, or destination, and no per-event row. Degrades to zeroes rather than 500ing. |
| `/wordlist.txt` | GET | The curated 3,456-word name list as plain text (linked from the landing page's Privacy/Security disclosure — the namespace is public by design). |
| `/static/app.css`, `/static/app.js`, `/static/text.js`, `/static/preview.js` | GET | Embedded assets; `Cache-Control: public, max-age=31536000, immutable`. Pages link them with `?v=<version>-<fingerprint>`, so changed bytes are a new URL. |
| `/static/again.js` | GET | Shows a revealed one-time link again after a reload, or a pinned one; on every link's page, and cached like the assets above. |
| `/static/arriving.js` | GET | Follows a file that is on its way, on its link's page; cached like the assets above. |
| `/static/photo.js` | GET | ExifReader and an XML parser, built by `tools/photo-reader` with only what reads a photo's caption and place; cached like the assets above. app.js loads it with the first photo chosen, so only someone sharing one gets it. |
| `/static/variations.json` | GET | The registered variation sequences outside the emoji list, as JSON (selector to bases), cached like the assets above. app.js fetches it the first time the create form holds a variation selector, so the form marks only the selectors the server marks. |
| `/static/joining.json` | GET | The Unicode ranges behind the joiners that are ordinary spelling (viramas and joining types, RFC 5892 CONTEXTJ), as JSON, cached like the assets above. app.js fetches it the first time the create form holds a zero-width joiner or non-joiner, so the form puts the same joiners in the quiet word tier as the server. |

## Terminal convenience

| Route | Method | Behavior |
|-------|--------|----------|
| `/create` | POST | `curl -d url=<url> [-d ttl=10m\|2h\|3d] [-d uses=1] https://yuio.link/create` → the short URL as plain text (JSON with `Accept: application/json`). Kind is auto-detected; `--data-binary @file` becomes a Text link. Rate-limited. No creator token is issued. |
| `/create` | POST | `curl -F file=@photo.jpg [-F ttl=…] [-F uses=1] [-F name=Trip] [-F caption=…] [-F location=59.3293,18.0686] [-F original=true] https://yuio.link/create` → the same for a file, from a sender who may share files. |

`ttl` and `uses` are peeled off the **end** of the body, so an unencoded URL
keeps its own `?a=1&b=2` query as long as they come last. That leniency cannot
be perfect — an unencoded URL whose own last parameter is called `ttl` would be
read as the option — so a value that arrives under a field name (`url=`,
`text=`, `content=`) is **percent-decoded once**, which makes
`curl --data-urlencode url=…` the unambiguous way to send anything with an `&`,
an `=`, or a space in it. `%XX` only: a `+` is left alone, because in an
unencoded URL it is usually a character somebody typed and curl writes a space
as `%20` and a plus as `%2B` anyway. A body with **no** field name is
`--data-binary @file` — raw bytes for a Text link, never decoded, because a log
full of `%` is not a form.

## REST API (`/api/v0`, same-origin, no CORS)

| Route | Method | Behavior |
|-------|--------|----------|
| `/api/v0/links` | POST | Create (JSON: `kind`, `content`, `ttl_seconds?`, `max_uses?` (only `1`), `secret?`). `201 Created` + `Location` + a `creator_token`, returned only here (the server keeps only its SHA-256). Rate-limited. |
| `/api/v0/files` | POST | Share a file (`multipart/form-data`: `file`, `ttl_seconds?`, `max_uses?` (only `1`), `secret?`, `name?`, `random_name?`, `caption?`, `location?`, `keywords?`, `keep?`, `original?`, `view?`). Answers like `POST /links`, with `file` added. **403** for a sender who may not share files, before the body is read, and for another site's page; **413** over the size limit; **507** when the server's room for files is used up. Rate-limited. |
| `/api/v0/uploads` | POST | A link for a file that is still to come (JSON: `size` in bytes, `view` included, `name?`, `ttl_seconds?`, `max_uses?`, `secret?`). Answers like `POST /links`, and the link works at once: its page says how far the file is. `name` is only kept for a public link. **403**, **413** and **507** as for `/files`. Rate-limited. |
| `/api/v0/files/:name` | PUT | The file such a link waits for, in the same form as `POST /files` without the link's settings, with `Authorization: Bearer <creator_token>`. **200** with `file`; **404** when no link waits for it; **409** while it is already being sent. Broken off, it can be sent again from the start until the link has waited three minutes without a byte and is withdrawn. |
| `/api/v0/links/:name` | GET | Read without spending. For a **one-time** link this returns **metadata only** — no `target`/`content` — because disclosing the payload without spending the use would defeat the burn-after-read tamper evidence. The exception is its creator: with `Authorization: Bearer <creator_token>` the payload is included and the use stays unspent (a wrong token just gets metadata). Unlimited links include their `target`/`content`. |
| `/api/v0/links/:name` | DELETE | Withdraw, authorized by `Authorization: Bearer <creator_token>`. `204`; the name stays reserved as a 410 tombstone until expiry. Wrong/missing token or unknown name are both `404` (reveals nothing). |
| `/api/v0/openapi.yaml` | GET | The OpenAPI 3.1 description (embedded from `server/openapi.yaml`, so the served spec matches the binary). |

That description carries its own version in `info.version`, which is
deliberately **not** the crate version: OAS 3.1 defines the field as the version
of the OpenAPI document, "distinct from the OpenAPI Specification version or the
API implementation version" ([issue #3872] settled the ambiguity — a
components-only document can be shared by several APIs, so the field cannot mean
the API's version). It moves when `server/openapi.yaml` changes, at its own
semver pace, and stays put across releases that leave the document alone.

[issue #3872]: https://github.com/OAI/OpenAPI-Specification/issues/3872

Validation does not fail fast: a `400` reports **every** offending field at
once — `error` is the joined summary string, `errors` an array of
`{ "field", "message" }`. The no-JS form and `/create` render the same batch
as one message per line.

Unknown JSON fields are **rejected**, not ignored (`additionalProperties:
false`), and each one comes back named in that same batch. A dropped field is
one the caller believes took effect: someone sending the pre-0.8 `private`, or
a typo for `secret`, would otherwise be handed a short guessable name and told
nothing.

## Rate limiting

Creation only (every create surface above): per-client token bucket,
burst 10, one create per 6 s sustained; over the limit is an immediate `429`.
Resolution is never rate-limited or slowed — latency is not throughput;
volumetric abuse is the upstream CDN's job.

## Why no CSRF tokens on the consume POSTs

The name **is** the capability: anyone who knows it can POST `/:name/reveal`
directly, so a cross-site auto-submitting form gives an attacker nothing they
could not already do with the name. `SameSite=Lax` additionally protects the
reveal cookie, and the cookie is expired on the very response that uses it.
Using or ending a reload (`/:name/again`, `/:name/forget`) takes the locked copy, which
only the tab that revealed the link has.

Sharing a file and accepting an invite are different: a trusted network is let
in by its address, which no cookie rule protects. Those requests are refused
when they come from another site's page (docs/FILES.md).
