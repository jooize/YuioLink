# Files and images

A link can hold a file, for as long as any link lasts (seven days at most). The
routes are in [ROUTES.md](ROUTES.md). This page is who may share one, how it is
kept, and what protects whom from what.

## Who may share

Redirects and text are open to everyone. Files are not: with nothing set up,
nobody can share one. There are two ways in.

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

### An invite

```sh
yuiolink-server invite create Anna                          # one browser, 30 days
yuiolink-server invite create --devices 2 --access 90d Anna
yuiolink-server invite list
yuiolink-server invite revoke 3 --files                     # and what was shared with it
```

On the droplet, `yuiolink-invite` runs this as the service's user with its
settings. The link it prints is shown once and is open for seven days.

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
| A stranger filling the disk | The sender is checked before the file is read. A size limit per file, and one for all of them. | Someone trusted can use up the room. New files are then refused until old ones expire. |
| Another site's page sharing through a visitor on a trusted network | Refused by `Sec-Fetch-Site`, or by `Origin` where a browser does not send that. | Nothing known in a browser. A program on that network is trusted. |
| An uploaded page or script running as this site | Only PNG, JPEG, GIF, WebP and AVIF, told by their bytes, are served as what they are. All else is `application/octet-stream` with `nosniff`, as an attachment. SVG counts as a file. | A flaw in a browser's image decoder. |
| A harmful download | Nothing. The page says that files are not checked. | The recipient has to trust the sender. |
| A name that shows one extension and has another | Hidden and control characters are taken out on arrival, and the shown name is the saved one. | Letters that look like others. |
| A photo telling where it was taken | JPEG, PNG and WebP keep a list of what stays (picture, color, which way up). All else goes, and so does anything appended after a JPEG's picture. | HEIC, AVIF, TIFF and videos are kept as they are, and the sender is told. So is a photo that cannot be taken apart. |
| A file outliving its link | Deleted at the next sweep (a minute) after it expires, or at once when its creator deletes it. Never in the database, so never in its backups. | Copies people saved. A disk's own snapshots, if the host takes them. |

A one-time file is spent at Reveal. It is fetched after its page, so it cannot go
with that page as text does: it stays ten minutes for the browser that revealed
it, then it is deleted.

An unfurl says "Image on YuioLink" and never carries the picture. A chat service
keeps its copy of a card for as long as it likes.

## Settings

| Variable | Unless set | |
|---|---|---|
| `YUIOLINK_UPLOAD_IPS` | nobody | Trusted networks. |
| `YUIOLINK_TRUSTED_PROXIES` | `127.0.0.0/8 ::1` | Whose `X-Forwarded-For` counts. |
| `YUIOLINK_FILES` | `yuiolink-files` beside the database | The directory, made for the server's user alone. |
| `YUIOLINK_MAX_FILE_MB` | 25 | Largest file. A photo is cleaned in memory, so the server needs about four times this free. |
| `YUIOLINK_FILES_TOTAL_MB` | 1000 | Room for all files. Uploads that finish at the same moment can pass it by one file. |
