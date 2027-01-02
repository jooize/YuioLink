// Every page to show, and how to bring it about. A new page, or a new state of
// one, gets a line here.
//
//   name     what the gallery calls it
//   as       who is visiting: "trusted" (may share files, the default),
//            "stranger" (within limits) or "invited"
//   script   false shows the page as a browser without JavaScript does
//   open     makes what the page needs; returns its address, or a form to send
//            as { post, fields }
//   steps    works the page once it is there, as a person would
//   image    the address is a picture, not a page

import { link, file, announce, invite, text, sample, bytes, jpeg } from "./make.js";

const HIDDEN = "Meet me at the\u200b old\u00a0pier\u2060 at \u202e7\u202c. Bring no\u00adthing.";
const HIDDEN_ADDRESS = "https://example.com/account\u200b/sign\u2060in?next=%2Fhome";
const LONG = "https://shop.example.com/collections/autumn/products/wool-coat?size=m&color=green&utm_source=newsletter&utm_campaign=october#reviews";
const KEY = "The spare key is under the blue pot.";

const redirect = (content, more) => () => link({ kind: "redirect", content, ...more });
const words = (content, more) => () => link({ kind: "text", content, ...more });
const once = { max_uses: 1 };
const reveal = (make) => async () => ({ post: `${await make()}/reveal`, fields: {} });
const photo = (more) => file("Lake.png", sample("photo.png"), more);
const heic = (more, view = jpeg(sample("photo.png"))) => file("Lake.heic", sample("photo.heic"), more, view);
const form = (fields) => () => ({ post: "/", fields: { ttl_custom: 1, ttl_unit: "d", link_type: "public", ...fields } });

const then = (...all) => async (on) => { for (const step of all) await step(on); };
const click = (selector, words) => async (on) => { await on.shown(selector); on.click(selector, words); };
const type = (content) => (on) => on.type("#content", content);
const create = then(click("#submit"), (on) => on.shown("#link-panel"));
const make = (content, kind = "public") => then((on) => on.click(`#type-${kind}`), type(content), create);
// A file's link is there before the file is, so its end is waited for.
const send = then(create, (on) => on.shown("#result-file"));
const attach = (name, content) => async (on) => {
    await on.attach("#file", name, await content());
    await on.shown(".attached-name");
};
const quality = then(click(".attached-as:not(.attached-place)"), click(".setting-item", "Quality"), (on) => on.shown(".quality canvas"));
// Reveals a one-time link as script does it, so that a reload shows it again.
const revealed = then(click("form button[type=submit]"), (on) => on.shown("#revealed-pin"));
const pin = click("#revealed-pin");
const toHistory = then((on) => on.go("/"), (on) => on.shown(".history-well.text.covered"));
// As another tab finds it, which does not have the locked copy.
const elsewhere = async (on) => {
    sessionStorage.removeItem(`yuiolink:again:${on.path().slice(1).toLowerCase()}`);
    on.reload();
    await on.shown(".error-code");
};
const attachHeic = attach("Lake.heic", sample("photo.heic"));
const attachJxl = attach("Lake.jxl", sample("photo.jxl"));
const attachPhoto = then(attach("Lake.jpeg", sample("photo.jpeg")), (on) => on.shown(".attached-place"));

export const GROUPS = [
    ["Front page", [
        { name: "Empty", open: () => "/" },
        { name: "Without an invite: a large file", as: "stranger", open: () => "/", steps: then(attach("Lake.mov", () => new Uint8Array(1.8e8)), click("#set-time")) },
        { name: "Without an invite: its time", as: "stranger", open: () => "/", steps: then(attach("Lake.mov", () => new Uint8Array(1.8e8)), click("#set-time"), click(".setting-item", "Specify")) },
        { name: "Without JavaScript", script: false, open: () => "/" },
        { name: "Keyboard shortcuts", open: () => "/", steps: click("#kbd-help") },
        { name: "Link type menu", open: () => "/", steps: click("#set-type") },
        { name: "Time menu", open: () => "/", steps: click("#set-time") },
        { name: "A time of your own", open: () => "/", steps: then(click("#set-time"), click(".setting-item", "Specify")) },
        { name: "An address", open: () => "/", steps: type(LONG) },
        { name: "Not quite an address", open: () => "/", steps: type("https://example.com/my file.pdf") },
        { name: "Hidden characters", open: () => "/", steps: type(HIDDEN) },
        { name: "An error", open: () => "/", steps: then(type("x\n".repeat(33000)), click("#submit"), (on) => on.shown("#form-error")) },
        { name: "A photo", open: () => "/", steps: attachPhoto },
        { name: "A photo: Image or File", open: () => "/", steps: then(attachPhoto, click(".attached-as:not(.attached-place)")) },
        { name: "A photo: its hidden details", open: () => "/", steps: then(attachPhoto, click(".details-line"), click(".details-more"), click(".details-switch[aria-label^='Share Keywords (']"), click(".details-switch[aria-label^='Share Model (']")) },
        { name: "A photo: its details at once", open: () => "/", steps: then(attachPhoto, click(".attached-details"), click(".setting-item", "Camera"), click(".attached-details")) },
        { name: "A photo: its quality", open: () => "/", steps: then(attachPhoto, quality) },
        { name: "A photo: a lower quality", open: () => "/", steps: then(attachPhoto, quality, (on) => on.click(".quality-marks button", "85")) },
        { name: "A photo as a file: its hidden details", open: () => "/", steps: then(attachPhoto, click(".attached-as:not(.attached-place)"), click(".setting-item", "File"), click(".details-line")) },
        { name: "A HEIC photo", open: () => "/", steps: attachHeic },
        { name: "A JPEG XL image", open: () => "/", steps: attachJxl },
        { name: "A file: its name", open: () => "/", steps: then(attach("Quarterly plan.pdf", bytes("%PDF-1.7 plan")), click(".attached-names")) },
    ]],
    ["A link just made", [
        { name: "Public", open: () => "/", steps: make(LONG) },
        { name: "Secret", open: () => "/", steps: make(KEY, "secret") },
        { name: "One-Time", open: () => "/", steps: make(KEY, "once") },
        { name: "Image", open: () => "/", steps: then(attachPhoto, send) },
        { name: "Image with details", open: () => "/", steps: then(attachPhoto, click(".details-line"), click(".details-more"), click(".details-switch[aria-label^='Share Keywords (']"), click(".details-switch[aria-label^='Share Model (']"), click(".details-switch[aria-label^='Share Location (']"), send) },
        { name: "HEIC photo", open: () => "/", steps: then(attachHeic, send) },
        { name: "File", open: () => "/", steps: then(attach("Quarterly plan.pdf", bytes("%PDF-1.7 plan")), send) },
        { name: "File that is not what it says", open: () => "/", steps: then(attach("invoice.pdf", bytes("MZ\x90\0\x03\0\0\0")), send) },
        { name: "QR code", open: () => "/", steps: then(make("https://example.com/"), click("#show-qr")) },
        { name: "Delete asks first", open: () => "/", steps: then(make("https://example.com/"), click("#delete-result")) },
        { name: "Deleted", open: () => "/", steps: then(make("https://example.com/"), click("#delete-result"), click(".result-confirm .delete")) },
        { name: "Three in the history", open: () => "/", steps: then(make("https://example.com/"), click("#new-link"), make("Two lines\nof text"), click("#new-link"), make(LONG, "once"), click("#history-clear-open")) },
        { name: "Without JavaScript", script: false, open: form({ content: LONG }) },
        { name: "Without JavaScript: hidden characters", script: false, open: form({ content: HIDDEN }) },
    ]],
    ["Redirects", [
        { name: "Redirect", as: "stranger", open: redirect("https://example.com/") },
        { name: "A long address", as: "stranger", open: redirect(LONG) },
        { name: "Not encrypted", as: "stranger", open: redirect("http://example.com/news") },
        { name: "Hidden characters", as: "stranger", open: redirect(HIDDEN_ADDRESS) },
        { name: "Letters that look alike", as: "stranger", open: redirect("https://\u0430pple.com/") },
        { name: "Email", as: "stranger", open: redirect("mailto:anna@example.com?subject=Lunch&body=Tomorrow%20at%20noon%3F") },
        { name: "Phone", as: "stranger", open: redirect("tel:+46701740605") },
        { name: "One-Time, before", as: "stranger", open: redirect(LONG, once) },
        { name: "One-Time, revealed", as: "stranger", open: reveal(redirect(LONG, once)) },
        { name: "One-Time, revealed: 10 minutes", as: "stranger", open: redirect(LONG, once), steps: revealed },
        { name: "One-Time, revealed and pinned", as: "stranger", open: redirect(LONG, once), steps: then(revealed, pin) },
    ]],
    ["Texts", [
        { name: "Text", as: "stranger", open: words(`${KEY}\nWater the tomatoes, please.`) },
        { name: "Long text", as: "stranger", open: words(text(60)) },
        { name: "Hidden characters", as: "stranger", open: words(HIDDEN) },
        { name: "One-Time, before", as: "stranger", open: words(KEY, once) },
        { name: "One-Time, before, without JavaScript", as: "stranger", script: false, open: words(KEY, once) },
        { name: "One-Time, revealed without JavaScript", as: "stranger", script: false, open: reveal(words(KEY, once)) },
        { name: "One-Time, revealed: 10 minutes", as: "stranger", open: words(KEY, once), steps: revealed },
        { name: "One-Time, revealed and pinned", as: "stranger", open: words(KEY, once), steps: then(revealed, pin) },
        { name: "One-Time, pinned: in the history", as: "stranger", open: words(KEY, once), steps: then(revealed, pin, toHistory) },
        { name: "One-Time, reloaded in another tab", as: "stranger", open: words(KEY, once), steps: then(revealed, elsewhere) },
    ]],
    ["Files and images", [
        { name: "Image", as: "stranger", open: () => photo() },
        { name: "Image with a caption and a place", as: "stranger", open: () => photo({ caption: "The lake at six in the morning, before anyone else was up.", location: "59.3293,18.0686" }) },
        { name: "Image with details its sender shared", as: "stranger", open: () => file("Lake.jpeg", sample("photo.jpeg"), { keep: "Make,Model,DateTimeOriginal", keywords: "lake\nmorning\nLake Mälaren", location: "59.3293,18.0686" }) },
        { name: "Photo shared as the original", as: "stranger", open: () => photo({ original: true }) },
        { name: "HEIC photo", as: "stranger", open: () => heic() },
        { name: "JPEG XL image", as: "stranger", open: () => file("Lake.jxl", sample("photo.jxl"), {}, jpeg(sample("photo.png"))) },
        { name: "HEIC photo from a browser that cannot read it", as: "stranger", open: () => heic({}, null) },
        { name: "HEIC photo shared as the original", as: "stranger", open: () => heic({ original: true }) },
        { name: "File", as: "stranger", open: () => file("Quarterly plan.pdf", bytes("%PDF-1.7 plan"), { caption: "As we said on Monday." }) },
        { name: "File that is not what it says", as: "stranger", open: () => file("invoice.pdf", bytes("MZ\x90\0\x03\0\0\0")) },
        { name: "One-Time, before", as: "stranger", open: () => photo(once) },
        { name: "One-Time, revealed", as: "stranger", open: reveal(() => photo(once)) },
    ]],
    ["While a file is on its way", [
        { name: "Public", as: "stranger", open: () => announce({ size: 48_000_000, name: "Midsummer.mov" }) },
        { name: "One-Time", as: "stranger", open: () => announce({ size: 48_000_000, name: "Midsummer.mov", max_uses: 1 }) },
        { name: "Without JavaScript", as: "stranger", script: false, open: () => announce({ size: 48_000_000, name: "Midsummer.mov" }) },
        { name: "Cut off", as: "stranger", open: () => announce({ size: 30_000_000, name: "Midsummer.mov" }, { cut: true }) },
    ]],
    ["When something is not there", [
        { name: "Link not found", as: "stranger", open: () => "/nosuchLINK" },
        { name: "Link used or withdrawn", as: "stranger", open: () => link({ kind: "text", content: "x" }, { withdraw: true }) },
        { name: "One mistake", script: false, open: form({ content: "" }) },
        { name: "Several mistakes", script: false, open: form({ content: "", ttl_custom: "99", ttl_unit: "d" }) },
        { name: "Too many links", as: "busy", script: false, open: async () => { for (let i = 0; i < 10; i++) await link({ kind: "text", content: "x" }); return form({ content: "x" })(); } },
    ]],
    ["Invites", [
        { name: "An invite", as: "stranger", open: () => invite.path() },
        { name: "An invite that is over", as: "stranger", open: () => "/invite/used-up" },
        { name: "Without an invite", as: "stranger", open: () => "/invite" },
        { name: "Invited", as: "invited", open: async () => { await invite.accept(); return "/invite"; } },
        { name: "On a trusted network", open: () => "/invite" },
    ]],
    ["The site's own pages", [
        { name: "Help", open: () => "/help" },
        { name: "Statistics", open: () => "/stats" },
        { name: "Legal", open: () => "/legal" },
        { name: "Licenses", open: () => "/license" },
        { name: "Colophon", open: () => "/colophon" },
        { name: "Hidden characters", open: () => "/demo" },
        { name: "Hidden characters: a text", open: () => "/demo/text" },
        { name: "Hidden characters: a redirect", open: () => "/demo/redirect" },
    ]],
    ["Previews in a chat", [
        { name: "Redirect", image: true, open: async () => `${await redirect(LONG)()}/card.png` },
        { name: "One-Time", image: true, open: async () => `${await redirect(LONG, once)()}/card.png` },
    ]],
];
