# Files and images

A link can hold a file, for as long as any link lasts (seven days at most). The
routes are in [ROUTES.md](ROUTES.md). This page is who may share one, how it is
kept, and what protects whom from what.

## Who may share

Redirects and text are open to everyone. Files are not: with nothing set up,
nobody can share one. There are three ways in.

### Anyone, within limits

```sh
YUIOLINK_ANYONE_MB_DAYS=375
```

Off unless set. A file's size times its time is then at most this many megabytes
times days (`server/src/anyone.rs`), rounded down to a step of the form's bar. With 375:

| Size | May stay up to |
|---|---|
| 50 MB and less | 7 days |
| 100 MB | 3 days |
| 250 MB | 36 hours |
| 500 MB | 18 hours |
| 1 GB | 6 hours |

- All files shared this way take at most half of the room for files, so the other
  half is there for the invited. What one sender shares takes at most half of that.
- A sender is told by address: IPv4 whole, IPv6 by its `/64`. Everyone behind one
  shares its part. Which link is whose is only in the server's memory. A restart
  forgets it, and a file's row says only that it came this way.
- Other sites cannot show these images by their address.
- An invite or a trusted network lifts all of it.

Have an address for reports in the terms before turning it on.

### A trusted network

```sh
YUIOLINK_UPLOAD_IPS=192.0.2.7,2001:db8:1::/64
```

Addresses or CIDR blocks, separated by commas or spaces. The server does not
start with one it cannot read, rather than guess who is trusted.

- **Everyone behind an address is trusted alike.** That is right for a home. It
  is wrong for a mobile network or a shared VPN exit, where strangers share it.
- Home addresses change. An IPv6 device also changes the last half of its own
  every day or so, so trust the network's `/64`, not one address.
- `X-Forwarded-For` is believed only from a proxy in `YUIOLINK_TRUSTED_PROXIES`
  (`127.0.0.0/8 ::1` unless set), and only its last entry, the one that proxy
  wrote. A server behind a proxy on another machine or container must name it.
  A proxy added in front of the first one, such as a CDN, hides every visitor
  behind its own address, so nobody matches until this is worked out again.

To try it on your own machine, with no proxy in front:

```sh
YUIOLINK_UPLOAD_IPS=127.0.0.1 YUIOLINK_TRUSTED_PROXIES= yuiolink-server
```

Behind `tools/https-localhost/run.bash`, which is a proxy on your own machine:

```sh
YUIOLINK_UPLOAD_IPS="127.0.0.1 ::1" YUIOLINK_BASE_URL=https://localhost:8443 yuiolink-server
```

### An invite

```sh
yuiolink-server invite create Anna                          # one browser, 30 days
yuiolink-server invite create --devices 2 --access 90d Anna
yuiolink-server invite list
yuiolink-server invite revoke 3 --files                     # and what was shared with it
```

On the droplet, `yuiolink-invite` runs this as the service's user with its
settings. The link it prints is shown once and is open for seven days. Over ssh,
`ssh -t` gives it color; leave the `-t` out to pipe the link somewhere.

Opening the link shows a page. Its button accepts the invite for that browser,
which gets a pass in a cookie. Fetching the page accepts nothing, so a chat
app's preview cannot spend it. Once as many browsers as `--devices` says have
accepted, the link is worthless to anyone who finds it later.

The database holds only the SHA-256 of an invite's token and of each pass. A
file's row names the invite it came with, so that revoking one can take its files
along. `/invite` tells a visitor whether their browser may share, and lets them
give the pass up.

## What protects whom

| Against | How | What is left |
|---|---|---|
| A stranger filling the disk | The sender is checked before the file is read. All files have a room they keep to, and those from anyone a part of it. | Someone trusted can use up the room, and many strangers together theirs. New files are then refused until old ones expire. |
| Another site's page sharing through a visitor on a trusted network | Refused by `Sec-Fetch-Site`, or by `Origin` where a browser does not send that. | Nothing known in a browser. A program on that network is trusted. |
| An uploaded page or script running as this site | Only PNG, JPEG, GIF, WebP and AVIF, told by their bytes, are served as what they are. All else is `application/octet-stream` with `nosniff`, as an attachment. SVG counts as a file. | A flaw in a browser's image decoder. |
| A harmful download | Nothing. The page says that files are not checked. | The recipient has to trust the sender. |
| A name that shows one extension and has another | Hidden and control characters are taken out on arrival, and the shown name is the saved one. A sender can change the extension, after a question in the form, and the page says when the contents are something else (next row). | Letters that look like others. |
| A name that says something else than the file holds | The first bytes are compared with the extension, and the page says when they disagree, or when it appears to be a program (`server/src/holds.rs`). | Only common types are known, and only by how they begin. It is silent when unsure. This is no check for harm. |
| An image telling where it was taken, or by whom | Its name goes unless the sender picks it. JPEG, PNG, WebP, GIF, HEIC, AVIF and JPEG XL keep a list of what stays (picture, color, which way up), and all else goes, with anything appended after the picture. An image this cannot be done to is refused (422), unless its sender asks for the original. | What the picture itself shows, and a caption or place the sender chose to share. |
| A file telling more than its sender knows | It is kept as it was sent, and both the sender and the recipient are told so. | Whatever is in it: a document's author, a video's place. |
| An address that comes to show something else | A link's name is used again once it has expired, so nothing on another site may lean on it. A file's own address holds a random part made for it, and shows that file or nothing. | |
| A file outliving its link | Deleted at the next sweep (a minute) after it expires, or at once when its creator deletes it. Never in the database, so never in its backups. Its name, caption and place are in the database until then, and in the nightly backups for a week. | Copies people saved. A disk's own snapshots, if the host takes them. |

A one-time file is spent at Reveal. It is fetched after its page, so it cannot go
with that page as text does: it stays ten minutes for the browser that revealed
it, then it is deleted.

## Images and files

An **image** is a PNG, JPEG, GIF, WebP or AVIF of at most 32 MB that could be
cleaned. Its page shows it.

So is a **HEIC photo**, which few browsers draw, when the sender's can (Safari).
That browser makes a JPEG of it and sends it along (`view`). The page shows the
JPEG and offers both, each cleaned here. From any other browser the photo is
cleaned and offered as a download. One that cannot be cleaned is not kept: its JPEG
is, alone. Shared as a File, a HEIC photo is kept as it was sent, and a small JPEG
of it stands on its page.

A **JPEG XL** image goes the same way, since not every browser draws it. In January
2027 Chrome (155), Firefox (158) and Safari (17, without movement) do, and Edge does not
([Can I use](https://caniuse.com/jpegxl)). One with see-through parts gets a WebP or PNG
beside it instead of a JPEG, and of one that moves the page shows a still. What an old
JPEG was turned into can hold the way back to that JPEG, and that goes too
(`server/src/jxl.rs`).

Camera **raw** files are files, kept as they were sent.

Everything else is a **file**. So is an image sent with `original=true`, which
the form's menu calls File. A cleaned copy is then kept beside it, and its
page offers both.

An image that cannot be cleaned, since it is over 32 MB or not understood, is never
shared with its hidden details for want of a way to remove them. It is refused, and
nothing of it is kept, until its sender asks for the original. The form knows a large
one beforehand, says so, and then asks for the original itself. For one the server does
not understand, the button that tries again becomes Share as Original File.

A file's page says whether it has the **original**, since a recipient cannot tell:

| `file.state` | The page says | It is |
|---|---|---|
| `original` | Download Original, exactly as it was sent | Byte for byte what the sender's browser gave. An image that held no hidden details is one too. |
| `cleaned` | Not the original: hidden details are removed | Without its hidden details. The picture is not re-encoded. |
| `converted` | Not the original, which could not be cleaned: converted from it | The JPEG the sender's browser made of a HEIC or JPEG XL, kept in its place. |
| `redrawn` | Not the original: saved again, which can lose quality | The picture as the sender's browser drew it again, at a quality they chose. |

What happens before the browser hands a file to the page stays unknown. An
iPhone's photo picker can itself turn a HEIC photo into a JPEG, and that JPEG is
then the original as far as anyone here can tell. So the page says "exactly as it
was sent", and not that it is what the camera made.

A photo kept as a file offers both, and says that the cleaned copy is not the
original. The page also has the **checksum** (SHA-256) of the main download, in
small dim print for whoever looks for it.
It shows that a download arrived whole, and that two people have the same file. It
proves nothing against this server, which gives out both. It is blanked with the
file, since it names the contents to whoever has a copy.

The **name** a file is shown and saved under is the sender's to choose: `name` gives
one, `random_name=true` a random one. Unless they say, a cleaned image gets a
random name, since its own can say when it was taken, and any other file keeps
its own. A name given without an extension gets the one the file has. The form
shows the name as a field that holds exactly what people will get, and treats it
as macOS does: a click selects all but the extension, one that is left out comes
back, and changing it to another is asked about first.

A **caption** (`caption`, up to 500 characters) shows on the link's page as plain
text. It is not written into the file. The **place** a photo was taken
(`location`, as `59.3293,18.0686`) is only shared when the sender turns it on.
Then the page shows it with a link to a map, and it is written back into a JPEG,
PNG or WebP, and into a HEIC or AVIF that had one, alone, so that it is still there
once the picture is saved.

The rule behind both: what a sender cannot see is taken out, and what they have
seen may stay. So the form reads a photo's own caption and place in the browser
(`readDetails` in app.js, with [ExifReader](https://github.com/mattiasw/ExifReader))
and shows them. The caption stands in its field to be
changed or removed. The place is off until it is turned on, since a photo from a
computer can carry one nobody chose to share.

A line under the form says how many **hidden details** there are, and opens a table
of everything ExifReader found. Every row is off, which means removed. The ones that
can come along have a switch:

- The place, and **keywords** (`keywords`), which the page then shows.
- Everything else (`keep`): Exif by its name (`Make`), IPTC and XMP by theirs after a
  prefix (`iptc:City`, `xmp:Rating`). The request only names them. The server copies
  their values from the photo itself into blocks made anew (`server/src/details.rs`,
  `server/src/notes.rs`), so a request writes nothing of its own into a file. They go
  into every format but GIF, and IPTC only into a JPEG.

The form says so where it cannot read all of them: when a file's notes are packed in a
way this browser cannot unpack, or its reader did not load or gave up on the file. And
of an image that goes as a File it says "at least", since other programs may find more
in it than ExifReader does.

The button **Details**, beside the one for the place, sets many at once: none, the
camera and its settings, or all. Turning the place off also turns off every other
detail that names one, such as a city.

The list is by name, with what few would look for drawn smaller. Hidden characters
in a value stand out by name, and of a long one the form says how much it leaves
out. What only programs read is told by its size. Above all that is a camera maker's
own notes, which can hold a serial number: nobody here can say what is in them. They
keep their place in the block, since they often point into themselves by it.

In a HEIC or AVIF nothing may move, so the chosen details are added at its end and
its table of places points there (`server/src/heif.rs`). In a JPEG XL they are boxes of
their own after the picture. Its details are most often compressed, and Chrome cannot
read those, so there the form does not list them, and says so (`isPacked` in app.js). They
are removed all the same.

A detail that was named and could not be copied after all is removed, and the answer
names it (`file.not_kept`). That is one over 65 KB with the rest of its block, or
one the photo does not hold where the server looks: XMP that goes on in further
segments of a JPEG, which is what long depth and light maps do.

Without script none of this is read, and only the caption can be given.

The form's **Quality** is the other way to remove what is in a picture's file. At
Original the picture itself is left as it is, and only what is written beside it goes.
From 100% down to 1% the sender's browser draws it and saves it again as a JPEG, so
nothing of the file is left but the picture, known here or not. The form shows the new size and
a piece of the picture at full size. A picture with see-through parts is saved as WebP
instead. Safari cannot write that, so there the choice is not offered, and nowhere for
one that moves.

What is in the picture stays, also what is too faint to see: the noise by which a
camera's sensor can be told from another's, or an invisible watermark. 100% and 99%
hide no more than each other.

Measured 2027-01-02 with twelve of the Kodak test photos through each browser's own
`toBlob`. Size is of what 100% takes. The score is SSIMULACRA2, whose authors call 50
medium, 70 high, 80 not noticeable side by side and 90 visually lossless. Faint is how
much is left of a pattern of one step up or down in 256, added to each pixel.

| | Chrome: size | score | faint | Safari: size | score | faint |
|---|---|---|---|---|---|---|
| 50% | 10% | 62 | 28% | 15% | 75 | 42% |
| 70% | 14% | 71 | 38% | 24% | 84 | 62% |
| 85% | 21% | 80 | 52% | 33% | 88 | 76% |
| 95% | 36% | 88 | 77% | 37% | 89 | 85% |
| 99% | 61% | 92 | 98% | 39% | 89 | 87% |
| 100% | 100% | 94 | 98% | 100% | 93 | 97% |

So the steps to press are 50, 70, 85 and 95, each of which looks different from the next
in at least one of them, 99, the most that is worth its size for a photo, and 100. Up to 99% both browsers
keep color at half the width and height, and at 100% in full, which is most of the jump
in size. So 100% helps little but thin colored lines and letters, as in a screenshot, and
the form says so there. It is not the original, which is the bar's right end.

Safari's numbers mean other things than Chrome's: its 60% looks like 85% in Chrome, and
below 10% it goes no lower.

A high quality can take more than the original, since it also stores the flaws the first
save left. The same twelve photos, first saved as a JPEG by Chrome and then again:

| The original was saved at | again at 95% | at 99% | at 100% |
|---|---|---|---|
| 80% | 1.4 times its size | 2.0 | 3.5 |
| 90% | 1.2 | 1.6 | 2.7 |
| 95% | 1.0 | 1.3 | 2.1 |
| 99% | 0.6 | 1.0 | 1.5 |

So a dotted line on the bar marks the least quality at which the new picture would be no
smaller than the original, and past it the size says "larger than the original". It is
found when the bar opens, by halves, from tiles of the picture (`findEven` in app.js), and
corrected by a step when a whole one is saved beside it.

Only the new picture is sent (`redrawn=true`). When some of the hidden details are to
stay, the photo they are copied from goes along, as the `file` with the new one as
`view`, and only the new one is kept. Both then count against what anyone may share.

The bytes are at `/NAME/ADDRESS`, where the address is twelve random characters
made for the file, and in the page and the API's `file.path`. The characters are
`djkprtwxy347`, picked so that none looks like another letter or digit. Nothing
is kept about spent addresses: a later file under the same name gets the same
one by chance once in nine trillion. Other sites may show an image by its
address, unless the link is one-time. No chat app or cache is told it may keep the image, but
nothing stops one.

Deleting removes a file. It does not wipe the disk under it.

An unfurl says "Image on YuioLink" and never carries the picture. A chat service
keeps its copy of a card for as long as it likes.

## A link before its file has arrived

With script, the link comes first and the file after it, so it can be sent on while
a long upload runs. Its page says how far the file is and about how long is left, and
turns into the file's page by itself. It asks `/NAME/progress` every two seconds and
works the time out from what it sees. Without script it says how far the file was,
with a button to look again.

- A public link's page says the file's name meanwhile, when its sender chose one. A
  one-time or secret link says only the size. A one-time link cannot be revealed yet.
- What the file is, its warnings and its caption are only known once it is here.
- Its size is held in the room for files from the start.
- An upload that breaks off is said to be, to both ends, and can be sent again. A
  link that has waited three minutes without a byte is withdrawn. So is one whose
  upload a restart of the server cut short.
- How far it has come is only in the server's memory.

A browser without script and `curl` send everything in one request, as before.

## Settings

| Variable | Unless set | |
|---|---|---|
| `YUIOLINK_UPLOAD_IPS` | nobody | Trusted networks. |
| `YUIOLINK_TRUSTED_PROXIES` | `127.0.0.0/8 ::1` | Whose `X-Forwarded-For` counts. |
| `YUIOLINK_FILES` | `yuiolink-files` beside the database | The directory, made for the server's user alone. |
| `YUIOLINK_ANYONE_MB_DAYS` | nobody | What anyone may share: megabytes times days a file. |
| `YUIOLINK_MAX_FILE_MB` | what there is room for | Largest file. It goes straight to disk. Images are cleaned in memory, one at a time, which takes up to about 130 MB. |
| `YUIOLINK_FILES_PERCENT` | 50 | Room for all files, in percent of the disk's free space and what they already take. It shrinks as anything else fills the disk. |
| `YUIOLINK_FILES_SPARE_MB` | 1000 | Free space that files never take. With less than this free, no file is accepted. |
