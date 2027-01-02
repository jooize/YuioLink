// Progressive enhancement for the landing + result pages.
//
// The create form works WITHOUT JavaScript (it posts to `POST /` and a result page
// comes back). This script is the enhancement layer: an in-place result, the kind
// named on the button, keyboard shortcuts, copy, a live expiry countdown, and a
// created-link history.
//
// It targets modern browsers deliberately. Anything too old to run this is served
// the no-JS path instead — that is the universal fallback, so there is no ES5 /
// legacy shimming here. `try/catch` guards only cover modern APIs that can still
// fail at runtime (localStorage in private mode, clipboard when denied).
(() => {
    "use strict";

    const metaBase = document.querySelector('meta[name="yuiolink-api-base"]');
    const API_BASE = metaBase?.content ? metaBase.content.replace(/\/+$/, "") : "";

    // --- redirect-vs-text detection, mirroring yuiolink_core::detect_kind ---
    const hasScheme = (s) => {
        const i = s.indexOf(":");
        return i > 0 && /^[a-zA-Z][a-zA-Z0-9+.-]*$/.test(s.slice(0, i));
    };
    // One token (a URL holds no whitespace; a space in one is written %20), and
    // either `//` after the scheme or a scheme a redirect may use (the server's
    // list, from the page's meta). "Shopping: oat milk", "Password:hunter2" and
    // "https://example.com is great" are Text. Mirrors yuiolink_core's
    // looks_like_url.
    const SCHEMES = new Set((document.querySelector('meta[name="yuiolink-schemes"]')?.content ?? "").split(" ").filter(Boolean));
    const looksLikeUrl = (s) => {
        if (!hasScheme(s)) return false;
        const i = s.indexOf(":");
        return !/\s/.test(s) && (s.startsWith("//", i + 1) || SCHEMES.has(s.slice(0, i).toLowerCase()));
    };
    // Why an input that tries to be an address cannot be a redirect, or "" when
    // it can. detectKind reads such input as Text, and the form says why under
    // the button. Mirrors the server's validate_redirect: the scheme must be on
    // its list, and the whole must parse.
    const addressProblem = (s) => {
        const scheme = s.slice(0, s.indexOf(":")).toLowerCase();
        if (!SCHEMES.has(scheme)) return `Links can't redirect to ${scheme}: addresses, so this will be a text link.`;
        // Asked of the server's table, not the browser: Chromium's parser takes
        // a joiner in a domain (as punycode) where the server's refuses it.
        if (domainHidden(s)?.refused) return "A hidden character in its domain makes this a text link.";
        if (!URL.canParse(s)) return "This isn't a valid address, so it will be a text link.";
        return "";
    };

    // --- hidden characters, as the server marks them ---
    // The server's table (views.rs char_table), so the form marks exactly what
    // a snippet marks: ranges of code points, the names and what each does.
    const CHARS = (() => {
        try {
            return JSON.parse(document.querySelector('meta[name="yuiolink-chars"]')?.content ?? "null");
        } catch {
            return null;
        }
    })();
    const inRanges = (list, cp) => Array.isArray(list) && list.some(([a, b]) => cp >= a && cp <= b);
    const isHidden = (cp) => inRanges(CHARS?.hidden, cp);
    // No-break spaces and soft hyphens: pasted text often holds them for a
    // reason, so they get a gray tick and Remove leaves them in.
    const isSoft = (cp) => inRanges(CHARS?.soft, cp);
    const hostDrops = (cp) => inRanges(CHARS?.hostDrops, cp);
    const EMOJI_BASES = new Set(CHARS?.emojiBases ?? []);
    const isSelector = (cp) => (cp >= 0xfe00 && cp <= 0xfe0f) || (cp >= 0xe0100 && cp <= 0xe01ef)
        || (cp >= 0x180b && cp <= 0x180d) || cp === 0x180f;
    // The other registered sequences (math and letter forms, CJK
    // compatibility, Han glyphs), selector -> bases: ~70 KB, so fetched only
    // once the text holds a selector. Until it arrives, or if it fails, such
    // a selector is marked: the form fails closed.
    let VARIANTS = null;
    let variantsLoading = null;
    const loadVariants = () => {
        variantsLoading ??= fetch(CHARS?.variants ?? "/static/variations.json")
            .then((r) => (r.ok ? r.json() : Promise.reject(new Error(String(r.status)))))
            .then((table) => {
                VARIANTS = new Map(Object.entries(table).map(([sel, gaps]) => {
                    let base = 0;
                    return [Number(sel), new Set(gaps.map((g) => (base += g)))];
                }));
            })
            .catch(() => {}); // stays marked; no retry on every keystroke
        return variantsLoading;
    };
    // Where a joiner is ordinary spelling (joining.rs spells): right after a
    // virama; a non-joiner between a letter that joins forward and one that
    // joins back, past transparent marks; a joiner right before a virama,
    // after a letter of its script; a joiner with a letter joining toward it
    // on exactly one side. The ranges are fetched once the text holds a
    // joiner; until then, or if that fails, every joiner is red.
    let JOINING = null;
    let joiningLoading = null;
    const loadJoining = () => {
        joiningLoading ??= fetch(CHARS?.joining ?? "/static/joining.json")
            .then((r) => (r.ok ? r.json() : Promise.reject(new Error(String(r.status)))))
            .then((table) => { JOINING = table; })
            .catch(() => {}); // stays red; no retry on every keystroke
        return joiningLoading;
    };
    const isJoiner = (cp) => cp === 0x200c || cp === 0x200d;
    const spells = (chars, k) => {
        if (!JOINING) return false;
        const at = (j) => chars[j]?.codePointAt(0);
        if (at(k - 1) != null && inRanges(JOINING.virama, at(k - 1))) return true;
        const past = (j, step) => {
            while (at(j) != null && inRanges(JOINING.transparent, at(j))) j += step;
            return at(j);
        };
        const back = past(k - 1, -1);
        const ahead = past(k + 1, 1);
        const forward = back != null && inRanges(JOINING.forward, back);
        const backward = ahead != null && inRanges(JOINING.back, ahead);
        if (at(k) === 0x200c) return forward && backward;
        const next = at(k + 1);
        const beforeVirama = next != null && back != null && (JOINING.scripts ?? [])
            .some((sc) => inRanges(sc.viramas, next) && inRanges(sc.letters, back));
        return beforeVirama || forward !== backward;
    };
    const registered = (base, sel) => (EMOJI_BASES.has(base) && (sel === 0xfe0e || sel === 0xfe0f))
        || VARIANTS?.get(sel)?.has(base) === true;
    const hex4 = (cp) => cp.toString(16).toUpperCase().padStart(4, "0");
    // [symbol, name], as views.rs char_dress gives them: the table's, else a
    // variation selector's number or a tag's ASCII twin, else an unassigned
    // code point.
    const charDress = (cp) => {
        const known = CHARS?.names?.[cp];
        if (Array.isArray(known)) return known;
        if (cp >= 0xe0020 && cp <= 0xe007e) return [hex4(cp), cp === 0xe0020 ? "tag space" : `tag ${String.fromCodePoint(cp - 0xe0000)}`];
        const vs = cp >= 0xfe00 && cp <= 0xfe0f ? cp - 0xfe00 + 1 : cp >= 0xe0100 && cp <= 0xe01ef ? cp - 0xe0100 + 17 : 0;
        return vs ? [`VS${vs}`, `variation selector-${vs}`] : [hex4(cp), "unassigned code point"];
    };
    const charMeaning = (cp) =>
        CHARS?.meanings?.find(([, ranges]) => inRanges(ranges, cp))?.[0] ?? "It draws nothing, so two texts that look the same can differ";
    // The hidden characters in an address's domain: the ones the server's
    // parser drops (the link goes to the domain without them) and the ones it
    // refuses (the address is not one, so the link is Text). `clean` is the
    // domain without any of them. Null when the domain holds none.
    const domainHidden = (s) => {
        const m = /^[a-z][a-z0-9+.-]*:\/\/([^/?#]*)/i.exec(s);
        if (!m) return null;
        const chars = [...m[1]];
        const cps = chars.map((c) => c.codePointAt(0)).filter(isHidden);
        if (!cps.length) return null;
        let clean = chars.filter((c) => !isHidden(c.codePointAt(0))).join("");
        try { clean = new URL(`https://${clean}`).host; } catch { /* shown as typed */ }
        const dropped = cps.filter(hostDrops);
        return { refused: cps.length - dropped.length, dropped: dropped.length, softDropped: dropped.filter(isSoft).length, clean };
    };
    const EXTENDED_PICTOGRAPHIC = /\p{Extended_Pictographic}/u;
    const isPictographic = (ch) => ch != null && EXTENDED_PICTOGRAPHIC.test(ch);
    // The text's hidden characters, as views.rs text_mark marks them: not
    // the parts of an emoji (a joiner between two emoji, as in a family or a
    // flag with a rainbow, and the tags that spell a subdivision flag, as
    // Scotland's), except in an address, where the preview card marks them.
    // A joiner where spelling puts it is `word`: the quiet tier, never in an
    // address either. Each keeps `at`, its place in UTF-16 units (the
    // field's selection counts in those), and `i`, its place in its run of
    // hidden characters.
    const scanHidden = (text, address) => {
        const chars = [...text];
        const exempt = new Set();
        for (let k = 0; k < chars.length && !address; k += 1) {
            const cp = chars[k].codePointAt(0);
            if (cp === 0x200d) {
                let b = k - 1;
                while (b >= 0 && /[\u{fe0f}\u{1f3fb}-\u{1f3ff}]/u.test(chars[b])) b -= 1;
                if (isPictographic(chars[b]) && isPictographic(chars[k + 1])) exempt.add(k);
            } else if (cp === 0x1f3f4) {
                let e = k + 1;
                while (e < chars.length && chars[e].codePointAt(0) >= 0xe0020 && chars[e].codePointAt(0) <= 0xe007e) e += 1;
                if (e > k + 1 && chars[e]?.codePointAt(0) === 0xe007f) for (let t = k + 1; t <= e; t += 1) exempt.add(t);
            }
        }
        const marks = [];
        let at = 0;
        let run = 0;
        let paired = false;
        for (let k = 0; k < chars.length; k += 1) {
            const ch = chars[k];
            const cp = ch.codePointAt(0);
            // A selector completing a registered pair draws as part of its base.
            const pairs = !paired && isSelector(cp) && k > 0 && registered(chars[k - 1].codePointAt(0), cp);
            paired = pairs;
            if (cp !== 0x0a && cp !== 0x09 && !pairs && !exempt.has(k) && isHidden(cp)) {
                const word = !address && isJoiner(cp) && spells(chars, k);
                const id = `${word ? "w" : "u"}${cp.toString(16).padStart(4, "0")}`;
                marks.push({ ch, cp, at, i: run, word, soft: !word && isSoft(cp), id });
                run += 1;
            } else run = 0;
            at += ch.length;
        }
        return marks;
    };
    const GRAPHEMES = typeof Intl.Segmenter === "function" ? new Intl.Segmenter(undefined, { granularity: "grapheme" }) : null;
    // Hidden characters side by side: what one tick marks and one caret opens.
    // Marks inside one grapheme with a visible character after them (the
    // joiners of an emoji, in an address) make one run spanning the grapheme:
    // the caret moves by graphemes, so it can only stand at its edges, and the
    // grapheme is drawn whole (`cluster`), as the field draws it. A joiner
    // where spelling puts it is a run of its own, as views.rs marked_text
    // makes it; a cluster is quiet (`word`) only when all its marks are.
    const runsOfMarks = (marks, text) => {
        const inner = new Map();
        if (GRAPHEMES && marks.length) {
            const at = new Set(marks.map((m) => m.at));
            for (const { index, segment } of GRAPHEMES.segment(text)) {
                let k = index;
                let lastMark = -1;
                let visibleAfter = false;
                for (const ch of segment) {
                    if (at.has(k)) { lastMark = k; visibleAfter = false; } else if (lastMark >= 0) visibleAfter = true;
                    k += ch.length;
                }
                if (visibleAfter) inner.set(index, index + segment.length);
            }
        }
        const runs = [];
        for (const m of marks) {
            const last = runs.at(-1);
            const home = [...inner].find(([from, to]) => m.at >= from && m.at < to);
            if (home) {
                if (last?.cluster && last.at === home[0]) last.marks.push(m);
                else runs.push({ at: home[0], end: home[1], marks: [m], cluster: true });
            } else if (m.i > 0 && last && !last.cluster && !last.marks[0].word && !m.word) {
                last.marks.push(m);
                last.end = m.at + m.ch.length;
            } else runs.push({ at: m.at, end: m.at + m.ch.length, marks: [m] });
        }
        for (const r of runs) r.word = r.marks.every((m) => m.word);
        return runs;
    };
    // What an opened run says: the text a run of tag characters spells
    // (`tags spelling "hi"`), else the character's name, counted for a run of
    // one kind ("3 × zero-width space").
    const runLabel = (cps) => {
        if (cps.length > 1 && cps.every((c) => c >= 0xe0020 && c <= 0xe007e)) {
            // A long message stops short, as views.rs run_label does.
            const spelled = String.fromCodePoint(...cps.slice(0, 40).map((c) => c - 0xe0000));
            return `tags spelling "${spelled}${cps.length > 40 ? "…" : ""}"`;
        }
        if (cps.every((c) => c === cps[0])) return `${cps.length > 1 ? `${cps.length} × ` : ""}${charDress(cps[0])[1]}`;
        return `${cps.length} hidden characters of ${new Set(cps).size} kinds`;
    };
    const looksLikeDomain = (s) => {
        if (/\s/.test(s)) return false;
        const host = s.split(/[/?#]/)[0].split(":")[0];
        const labels = host.split(".");
        if (labels.length < 2) return false;
        // Unicode-aware so internationalized domains (åäö.se, münchen.de) match,
        // mirroring yuiolink_core::looks_like_domain. A TLD is letters, or its
        // punycode form (xn--p1ai for рф).
        const tld = labels.at(-1);
        if (!/^\p{L}{2,}$/u.test(tld) && !/^xn--./i.test(tld)) return false;
        if (!labels.every((l) => /^[\p{L}\p{N}-]+$/u.test(l))) return false;
        // DNS caps a label at 63 bytes, counted as punycode; the URL parser
        // makes that form, and refuses an xn-- label that does not decode.
        try {
            return new URL(`https://${host}`).hostname.split(".").every((l) => l.length <= 63);
        } catch {
            return false;
        }
    };
    const detectKind = (value) => {
        const t = value.trim();
        if (t === "") return "text";
        if (t.includes("\n")) return "text";
        return (looksLikeUrl(t) && !addressProblem(t)) || looksLikeDomain(t) ? "redirect" : "text";
    };
    const kindLabel = (k) => ({ redirect: "Redirect", file: "File", image: "Image" })[k] ?? "Text";
    // The kind's class name. An image is a file that has a picture.
    const kindClass = (k) => (k === "redirect" ? "redirect" : k === "file" || k === "image" ? "file" : "text");
    const normalizeTarget = (s) => (hasScheme(s) ? s : `https://${s}`);

    // --- inline icons ---
    // Built as nodes rather than assigned as markup: the page runs under
    // `require-trusted-types-for 'script'`, which rejects a plain string handed to
    // innerHTML — the one DOM-XSS sink a Content-Security-Policy cannot see. These
    // shapes are ours and static, so nothing is lost by drawing them this way.
    // Each shape is `[element, attributes]`; the same geometry is server-rendered
    // in views.rs for the result panel.
    const SVG_NS = "http://www.w3.org/2000/svg";
    const icon = (size, viewBox, shapes) => {
        const svg = document.createElementNS(SVG_NS, "svg");
        svg.setAttribute("width", size);
        svg.setAttribute("height", size);
        svg.setAttribute("viewBox", viewBox);
        svg.setAttribute("fill", "none");
        svg.setAttribute("aria-hidden", "true");
        for (const [name, attrs] of shapes) {
            const shape = document.createElementNS(SVG_NS, name);
            for (const [k, v] of Object.entries(attrs)) shape.setAttribute(k, v);
            svg.append(shape);
        }
        return svg;
    };
    const round = { stroke: "currentColor", "stroke-linecap": "round", "stroke-linejoin": "round" };
    // Two sheets, the front one whole and the back one peeking out behind it, and
    // the check they turn into once the link is copied.
    const copyIcon = () => {
        const svg = icon(15, "0 0 16 16", [
            ["rect", { ...round, x: "5.2", y: "5.2", width: "9.1", height: "9.1", rx: "2.3", "stroke-width": "1.4" }],
            ["path", { ...round, d: "M2.7 10.8A2 2 0 0 1 1.7 9.1V3.7a2 2 0 0 1 2-2h5.4a2 2 0 0 1 1.7 1", "stroke-width": "1.4" }],
        ]);
        svg.classList.add("sheets");
        return svg;
    };
    const copiedIcon = () => {
        const svg = icon(15, "0 0 16 16", [["path", { ...round, d: "M2.8 8.6l3.4 3.4 7-7.8", "stroke-width": "2.2" }]]);
        svg.classList.add("check");
        return svg;
    };
    // Three dots: a row's menu.
    const dotsIcon = () =>
        icon(18, "0 0 18 18", [2, 9, 16].map((cx) => ["circle", { fill: "currentColor", cx, cy: "9", r: "2" }]));
    // A padlock: what a covered history row shows where its contents would be.
    const lockIcon = () =>
        icon(13, "0 0 14 14", [
            ["rect", { ...round, x: "3", y: "6.2", width: "8", height: "5.8", rx: "1.4", "stroke-width": "1.4" }],
            ["path", { ...round, d: "M4.9 6.2V4.6a2.1 2.1 0 0 1 4.2 0v1.6", "stroke-width": "1.4" }],
        ]);
    // A right arrow: a redirect row's mark. Drawn rather than typed, since the
    // arrow glyph differs from font to font (Edge and Chrome pick different ones).
    const arrowIcon = (size = 14) =>
        icon(size, "0 0 14 14", [["path", { ...round, d: "M2 7h9.6M7.6 3l4 4-4 4", "stroke-width": "1.7" }]]);
    // A pair of opening quotes: a Text row's mark, as the arrow is a redirect's.
    const quoteIcon = (size = 13) =>
        icon(size, "0 0 14 14", [
            ["path", { fill: "currentColor", d: "M2 8.6C2 6 3.3 4.2 5.6 3.3l.5.9C4.8 4.9 4.1 5.9 4 7h1.2c.8 0 1.4.6 1.4 1.4v1.8c0 .8-.6 1.4-1.4 1.4H3.4C2.6 11.6 2 11 2 10.2V8.6Zm5.4 0c0-2.6 1.3-4.4 3.6-5.3l.5.9C10.2 4.9 9.5 5.9 9.4 7h1.2c.8 0 1.4.6 1.4 1.4v1.8c0 .8-.6 1.4-1.4 1.4H8.8c-.8 0-1.4-.6-1.4-1.4V8.6Z" }],
        ]);
    // A sheet with a folded corner, and a framed picture: a file's mark, and an
    // image's.
    const fileIcon = (size = 14) =>
        icon(size, "0 0 14 14", [
            ["path", { ...round, d: "M3 2.6c0-.8.6-1.4 1.4-1.4h3.7L11 4.1v7.3c0 .8-.6 1.4-1.4 1.4H4.4c-.8 0-1.4-.6-1.4-1.4Z", "stroke-width": "1.4" }],
            ["path", { ...round, d: "M7.9 1.4v2.8h2.9", "stroke-width": "1.4" }],
        ]);
    // The extension in a file's name, with its dot, as files.rs `extension` reads it.
    const endIn = (name) => /[^]\.([^. ]{1,15})$/.exec(name) ? name.slice(name.lastIndexOf(".")) : "";
    // A sheet of paper with the extension on it: views.rs `file_sheet`.
    const fileSheet = (name) => {
        const end = endIn(name).slice(1);
        const sheet = icon(64, "0 0 64 80", [
            ["path", { class: "sheet", d: "M8 1.5h33L62.5 23v49a6.5 6.5 0 0 1-6.5 6.5H8A6.5 6.5 0 0 1 1.5 72V8A6.5 6.5 0 0 1 8 1.5Z" }],
            ["path", { class: "fold", d: "M41 1.5V16.5A6.5 6.5 0 0 0 47.5 23H62.5Z" }],
            ...([...end].length > 0 && [...end].length <= 5 ? [["text", { x: "32", y: "58", "text-anchor": "middle" }]] : []),
        ]);
        sheet.setAttribute("class", "file-sheet");
        for (const size of ["width", "height"]) sheet.removeAttribute(size);
        const text = sheet.querySelector("text");
        if (text) text.textContent = end.toUpperCase();
        return sheet;
    };
    const imageIcon = (size = 14) =>
        icon(size, "0 0 14 14", [
            ["rect", { ...round, x: "1.4", y: "2.2", width: "11.2", height: "9.6", rx: "1.8", "stroke-width": "1.4" }],
            ["circle", { fill: "currentColor", cx: "4.6", cy: "5.3", r: "1.05" }],
            ["path", { ...round, d: "m2 10.2 3-2.6 1.9 1.6L9.6 6.6l2.8 2.6", "stroke-width": "1.4" }],
        ]);
    // A map pin, struck through while the place it stands for is left out.
    const pinIcon = (off) =>
        icon(14, "0 0 14 14", [
            ["path", { ...round, d: "M7 12.6S2.9 9.1 2.9 5.6a4.1 4.1 0 0 1 8.2 0C11.1 9.1 7 12.6 7 12.6Z", "stroke-width": "1.4" }],
            ["circle", { fill: "currentColor", cx: "7", cy: "5.6", r: "1.4" }],
            ...(off ? [["path", { ...round, d: "M1.6 1.6 12.4 12.4", "stroke-width": "1.4" }]] : []),
        ]);
    // A pushpin: a row that is pinned (views.rs `pin_chip` draws the same).
    const pushpinIcon = () => {
        const svg = icon(16, "0 0 16 16", [
            ["path", { ...round, fill: "currentColor", d: "M5.3 1.8h5.4M6.1 1.8v4L4 8.9h8L9.9 5.8v-4", "stroke-width": "1.5", transform: "rotate(38 8 8)" }],
            ["path", { ...round, d: "M8 8.9v5.3", "stroke-width": "1.5", transform: "rotate(38 8 8)" }],
        ]);
        return svg;
    };
    // A camera, for what it wrote into a photo; struck through while that is left out.
    const cameraIcon = (off, size = 14) =>
        icon(size, "0 0 14 14", [
            ["path", { ...round, d: "M5 3.4 5.7 2.3h2.6L9 3.4h2.2c.8 0 1.4.6 1.4 1.4v5.4c0 .8-.6 1.4-1.4 1.4H2.8c-.8 0-1.4-.6-1.4-1.4V4.8c0-.8.6-1.4 1.4-1.4Z", "stroke-width": "1.4" }],
            ["circle", { ...round, cx: "7", cy: "7.3", r: "2.1", "stroke-width": "1.4" }],
            ...(off ? [["path", { ...round, d: "M1.6 1.6 12.4 12.4", "stroke-width": "1.4" }]] : []),
        ]);
    // Three lines of a list: all of them.
    const listIcon = (size = 16) =>
        icon(size, "0 0 16 16", [["path", { ...round, d: "M2.6 3.8h.01M6 3.8h7.4M2.6 8h.01M6 8h7.4M2.6 12.2h.01M6 12.2h7.4", "stroke-width": "1.7" }]]);
    // --- small pictures of what was shared ---
    // A square from the middle of `picture`, on a canvas: the page's policy lets an
    // <img> show only what the site serves. White under it, for one that is
    // partly clear and is kept as a JPEG.
    const THUMB = 112;
    const thumbCanvas = (picture) => {
        const canvas = document.createElement("canvas");
        canvas.width = canvas.height = THUMB;
        const scale = Math.max(THUMB / picture.width, THUMB / picture.height);
        const [w, h] = [picture.width * scale, picture.height * scale];
        const ctx = canvas.getContext("2d");
        ctx.fillStyle = "#fff";
        ctx.fillRect(0, 0, THUMB, THUMB);
        ctx.drawImage(picture, (THUMB - w) / 2, (THUMB - h) / 2, w, h);
        return canvas;
    };
    // As a history row keeps it, a few KB of base64, and back. Decoded once, since
    // the list is redrawn often: `drawn` holds the canvas for each.
    const packThumb = (canvas) => canvas.toDataURL("image/jpeg", 0.75).split(",")[1];
    const drawn = new Map();
    const paintThumb = async (packed, into) => {
        try {
            if (!drawn.has(packed)) {
                const bytes = Uint8Array.from(atob(packed), (c) => c.charCodeAt(0));
                const picture = await createImageBitmap(new Blob([bytes], { type: "image/jpeg" }));
                drawn.set(packed, thumbCanvas(picture));
                picture.close();
            }
            const copy = document.createElement("canvas");
            copy.width = copy.height = THUMB;
            copy.getContext("2d").drawImage(drawn.get(packed), 0, 0);
            into.replaceChildren(copy);
        } catch { /* the plain square stays */ }
    };
    // "842 bytes", "1.2 MB", as files.rs `human_size` says it.
    const humanSize = (bytes) => {
        if (bytes < 1000) return `${bytes} byte${bytes === 1 ? "" : "s"}`;
        const units = ["KB", "MB", "GB"];
        let n = bytes / 1000;
        let unit = 0;
        while (n >= 999.5 && unit < units.length - 1) { n /= 1000; unit += 1; }
        const tenths = Math.round(n * 10);
        return `${tenths < 100 && tenths % 10 ? tenths / 10 : Math.round(n)} ${units[unit]}`;
    };
    // A ringed exclamation: a Text row holds hidden characters (the Text
    // page's "Hidden Characters" fact wears the same).
    const alertIcon = () =>
        icon(12, "0 0 16 16", [
            ["circle", { cx: "8", cy: "8", r: "6.6", stroke: "currentColor", "stroke-width": "1.4" }],
            ["path", { d: "M8 4.6v4.2", stroke: "currentColor", "stroke-width": "1.6", "stroke-linecap": "round" }],
            ["circle", { cx: "8", cy: "11.2", r: ".95", fill: "currentColor" }],
        ]);
    // A rounded triangle with "!": a domain's hidden characters, which change
    // where a link goes rather than hide in its text.
    const cautionIcon = () =>
        icon(12, "0 0 16 16", [
            ["path", { d: "M8 1.9 14.6 13.6H1.4Z", stroke: "currentColor", "stroke-width": "1.4", "stroke-linejoin": "round" }],
            ["path", { d: "M8 6.2v3.4", stroke: "currentColor", "stroke-width": "1.6", "stroke-linecap": "round" }],
            ["circle", { cx: "8", cy: "11.6", r: ".9", fill: "currentColor" }],
        ]);
    // A ringed "i": the soft kinds, noted rather than warned about.
    const infoIcon = () =>
        icon(12, "0 0 16 16", [
            ["circle", { cx: "8", cy: "8", r: "6.6", stroke: "currentColor", "stroke-width": "1.4" }],
            ["circle", { cx: "8", cy: "4.9", r: ".95", fill: "currentColor" }],
            ["path", { d: "M8 7.4v4", stroke: "currentColor", "stroke-width": "1.6", "stroke-linecap": "round" }],
        ]);
    // A ringed check: the row's hidden characters are taken out.
    const checkIcon = () =>
        icon(12, "0 0 16 16", [
            ["circle", { cx: "8", cy: "8", r: "6.6", stroke: "currentColor", "stroke-width": "1.4" }],
            ["path", { ...round, d: "M5.2 8.2 7.2 10.1 10.9 6", "stroke-width": "1.6" }],
        ]);
    // A wedge, the shape a joiner's mark takes: the joiners spelling puts in
    // words.
    const wedgeIcon = () =>
        icon(12, "0 0 16 16", [["path", { fill: "currentColor", d: "M3.2 4.4h9.6L8 11.2z" }]]);
    // A small down chevron: a cut row's note opens the rest.
    const chevronIcon = () =>
        icon(12, "0 0 10 10", [["path", { ...round, d: "M2.5 3.8 5 6.3l2.5-2.5", "stroke-width": "1.5" }]]);
    // Two paths that cross, and a pencil: a random name, and one you write.
    const randomIcon = (size = 16) =>
        icon(size, "0 0 16 16", [
            ["path", { ...round, d: "M11 2.6h2.8v2.8M13.6 2.8 2.4 13.4M13.8 10.6v2.8H11M9.8 9.6l3.8 3.6M2.4 2.8l3.9 3.7", "stroke-width": "1.5" }],
        ]);
    const pencilIcon = (size = 16) =>
        icon(size, "0 0 16 16", [
            ["path", { ...round, d: "M10.6 2.9a1.6 1.6 0 0 1 2.3 2.3L5.4 12.7l-3 .8.8-3ZM9.3 4.2l2.4 2.4", "stroke-width": "1.5" }],
        ]);
    // Two sliders: how much of something.
    const slidersIcon = (size = 16) =>
        icon(size, "0 0 16 16", [
            ["path", { ...round, d: "M2.4 5h5.2M12 5h1.6M2.4 11h1.6M8.4 11h5.2", "stroke-width": "1.6" }],
            ["circle", { ...round, cx: "9.8", cy: "5", r: "2", "stroke-width": "1.5" }],
            ["circle", { ...round, cx: "6.2", cy: "11", r: "2", "stroke-width": "1.5" }],
        ]);
    // A flame: burns after one use.
    const flameIcon = () =>
        icon(11, "0 0 14 14", [
            ["path", { fill: "currentColor", d: "M7.2 1c.5 2.6 3.8 4 3.8 7.6A4 4 0 0 1 3 8.6c0-2 1.2-3.3 2.2-4 0 1.4.5 2.5 1.5 3C6.4 5.4 6.8 3.2 7.2 1Z" }],
        ]);
    // A globe: a Public link, which anyone can come upon.
    const globeIcon = () =>
        icon(16, "0 0 16 16", [
            ["circle", { ...round, cx: "8", cy: "8", r: "6.2", "stroke-width": "1.5" }],
            ["path", { ...round, d: "M1.9 8h12.2M8 1.8c1.8 1.7 2.7 3.8 2.7 6.2S9.8 12.5 8 14.2C6.2 12.5 5.3 10.4 5.3 8S6.2 3.5 8 1.8Z", "stroke-width": "1.5" }],
        ]);
    // A ring, filled as far as `part` of one: how long a link lasts.
    const ringIcon = (part) =>
        icon(16, "0 0 16 16", [
            ["circle", { ...round, cx: "8", cy: "8", r: "6.2", "stroke-width": "2", opacity: "0.25" }],
            ...(part ? [["circle", { ...round, cx: "8", cy: "8", r: "6.2", "stroke-width": "2", pathLength: "1", "stroke-dasharray": `${part} 1`, transform: "rotate(-90 8 8)" }]] : []),
        ]);
    const crossIcon = () =>
        icon(9, "0 0 10 10", [["path", { ...round, d: "M1.5 1.5 8.5 8.5M8.5 1.5 1.5 8.5", "stroke-width": "1.7" }]]);
    // A bare check: what is set, in a menu.
    const tickIcon = () =>
        icon(14, "0 0 14 14", [["path", { ...round, d: "M2.5 7.5 5.5 10.5 11.5 3.5", "stroke-width": "2" }]]);
    // --- clipboard ---
    const flashCopied = (button) => {
        if (!button) return;
        // Symbol buttons (the history row's copy sheets) keep their glyph and
        // flash green via .copied alone; a button with a word (the result's
        // Copy, in its `.label`) says "Copied" for the same moment.
        const label = button.querySelector(".label");
        button.classList.add("copied");
        if (label) label.textContent = "Copied";
        setTimeout(() => {
            button.classList.remove("copied");
            if (label) label.textContent = "Copy";
        }, 1500);
    };
    // `onCopied`, when given, runs on a successful copy (e.g. to flash a green check).
    // Resolves to whether the text was copied.
    const copyToClipboard = async (text, button, onCopied) => {
        if (!text) return false;
        try {
            await navigator.clipboard.writeText(text);
            flashCopied(button);
            onCopied?.();
            return true;
        } catch {
            // Clipboard unavailable (insecure context) or permission denied.
            return false;
        }
    };

    // Split a shoutkey name at its case boundaries ("runnyDUSK" -> "runny","DUSK")
    // and render each word in an alternating color, so a multi-word name reads as
    // separate words. Returns a fragment of <span class="nw nw-0|nw-1"> words.
    const NAME_WORDS = /[a-z0-9]+(?:-[a-z0-9]+)*|[A-Z0-9]+(?:-[A-Z0-9]+)*/g;
    const nameSpans = (name) => {
        const frag = document.createDocumentFragment();
        (name.match(NAME_WORDS) || [name]).forEach((w, i) => {
            const s = document.createElement("span");
            s.className = `nw nw-${i % 2}`;
            s.textContent = w;
            frag.append(s);
        });
        return frag;
    };

    // A one-line text's width in half-em steps, from its width in tenths of an
    // em, rounded up and capped: app.css turns it into a font size that fits
    // (`[data-w]`). Mirrors the server's `fit_bucket`.
    const fitBucket = (tenths) => String(Math.min(60, Math.ceil(tenths / 5)));

    // The result hero: the name's words in lowercase, alternating two blues, with
    // the width bucket that keeps it on one line. Mirrors the server's
    // `hero_name`. The URL keeps its capitals; only this display drops them.
    const fillHero = (el, name) => {
        const words = name.match(NAME_WORDS) || [name];
        el.replaceChildren();
        words.forEach((w, i) => {
            const s = document.createElement("span");
            s.className = `nw nw-${i % 2}`;
            s.textContent = w.toLowerCase();
            el.append(s);
        });
        // Up to two words stand on one line, more in two columns (views.rs hero_name).
        const column = (n) => Math.max(0, ...words.filter((_, k) => k % 2 === n).map((w) => w.length));
        el.classList.toggle("many", words.length > 2);
        el.dataset.w = fitBucket((column(0) + column(1)) * 6 + (words.length > 1 ? 4 : 0) + 2);
    };

    // --- expiry countdown (live; shared by the result and the history list) ---
    // SQLite "YYYY-MM-DD HH:MM:SS" is UTC; make it explicit so Date parses correctly.
    const parseUtc = (s) => (s ? new Date(`${s.replace(" ", "T")}Z`) : null);

    // Minutes/hours/days show the SET value for a 30s grace, then count down by floor.
    const SET_GRACE_MS = 30000;
    const plural = (n, word) => `${n} ${word}${n === 1 ? "" : "s"}`;
    // Remaining time as { text, compact, level }. Minutes/hours/days read the SET value for a
    // 30s grace (e.g. "1 hour"). DAYS then round UP and hold (a 7-day link reads "7 days"
    // until a full day passes, then "6 days" — coarse and steady at the top). HOURS and
    // MINUTES count down by FLOOR (truthful, skip-free): "1 day" -> "23 hours", "1 hour" ->
    // "59 minutes". A 5-minute link reads "5 minutes" for 30s, "4 minutes" for the next 30s,
    // then "3 minutes" from ~4:00. Seconds are floored & per-second; the last two minutes
    // count seconds ("1m59s"); under a minute is bare seconds. "expired" keys off the real
    // deadline (never early; last partial second reads "1 second"). "soon" (≤5 min) then "now".
    const formatCountdown = (expiresIso, createdMs) => {
        const d = parseUtc(expiresIso);
        if (!d || Number.isNaN(d.getTime())) return { text: "", compact: "", level: "", unit: "" };
        const ms = d.getTime() - Date.now();
        // "expired" keys off the real deadline (not the floored seconds) so the label never
        // flips before the link is actually gone — the last partial second still reads
        // "1 second", matching the graying/Delete-disable which also use the true deadline.
        if (ms <= 0) return { text: "expired", compact: "expired", level: "now", unit: "" };
        const s = Math.floor(ms / 1000);
        const created = Number(createdMs);
        const fresh = created && Date.now() - created < SET_GRACE_MS && ms >= 120000;
        let unit, short;
        if (fresh) {
            // The set value (what was chosen), held for the 30s grace. Round the TTL to its
            // natural unit via minutes first, so a 60-minute TTL reads "1 hour", not "60 min".
            const mins = Math.round((d.getTime() - created) / 60000);
            if (mins >= 1440) { const n = Math.round(mins / 1440); unit = plural(n, "day"); short = `${n}d`; }
            else if (mins >= 60) { const n = Math.round(mins / 60); unit = plural(n, "hour"); short = `${n}h`; }
            else { unit = plural(mins, "minute"); short = `${mins}m`; }
        } else if (s < 60) { const sec = s || 1; unit = plural(sec, "second"); short = `${sec}s`; } // floor can hit 0 in the last partial second; show 1
        // 1:59 -> 1:00 reads "1 minute 59 seconds" so the tail never shows "90 seconds".
        else if (s < 120) { const sec = s - 60; unit = sec ? `1 minute ${plural(sec, "second")}` : "1 minute"; short = sec ? `1m${sec}s` : "1m"; }
        else if (ms < 3600000) { const m = Math.floor(ms / 60000); unit = plural(m, "minute"); short = `${m}m`; }
        else if (ms < 86400000) { const h = Math.floor(ms / 3600000); unit = plural(h, "hour"); short = `${h}h`; }
        else { const days = Math.ceil(ms / 86400000); unit = plural(days, "day"); short = `${days}d`; } // days round up & hold (stay same until the day turns)
        const level = s < 60 ? "now" : s <= 300 ? "soon" : "";
        // `unit` is the bare span ("6 days"). Prose that is not a countdown borrows it
        // rather than stripping the " left" back off `text`.
        return { text: `${unit} left`, compact: short, level, unit };
    };
    // Result spans show the full phrase; history spans set data-compact for "1h"/"4m".
    const updateCountdown = (span) => {
        const { text, compact, level, unit } = formatCountdown(span.dataset.expires, span.dataset.created);
        // A history row's time stands alone after its link, so it is short there
        // ("6d", then "Expired"), and its tooltip says it whole.
        if (span.dataset.compact) {
            span.textContent = text === "expired" ? "Expired" : compact;
            span.title = text === "expired" ? "" : `Expires in ${unit}`;
        } else {
            span.textContent = text;
        }
        span.classList.toggle("expiring-soon", level === "soon");
        span.classList.toggle("expiring-now", level === "now");
        // A dead result strikes through its name word and URL (the history list dims
        // its rows instead) and disables Copy — the link no longer resolves. History
        // countdowns sit outside .result, so this no-ops for them. Live, since this runs
        // every tick via tickCountdowns().
        //
        // A link dies two ways and only one of them is on the clock: it runs out, or
        // its creator withdraws it. This function owns the first and must not overwrite
        // the second, so a withdrawal is remembered on the panel and read back here.
        // Without that, the tick after a delete quietly un-struck a link the server had
        // already stopped serving — and since ticks land on display boundaries (or the
        // moment the tab is shown again), it looked intermittent and looked like the
        // fault of whatever the user happened to click next.
        const panel = span.closest(".result");
        if (panel) {
            const dead = text === "expired" || panel.classList.contains("withdrawn");
            panel.classList.toggle("expired", dead);
            const copyBtn = panel.querySelector(".result-copy");
            if (copyBtn) {
                // An anchor has no `disabled`: drop the href (no target to copy)
                // and gray it via the class instead.
                copyBtn.classList.toggle("disabled", dead);
                if (dead) copyBtn.removeAttribute("href");
            }
        }
    };
    // The types' marks and names, as the composer's menu has them.
    const TYPE_MARKS = { public: ["Public", globeIcon], secret: ["Secret", lockIcon], once: ["One-Time", flameIcon] };
    const typeOf = (uses, secret) => (uses === 1 ? "once" : secret ? "secret" : "public");
    // The made link's line: its type's mark and name, and the time it has left.
    const buildMeta = (metaEl, type, expiresIso) => {
        const [name, drawMark] = TYPE_MARKS[type] ?? TYPE_MARKS.public;
        const mark = document.createElement("span");
        mark.className = `type-mark ${type}`;
        mark.append(drawMark());
        const span = document.createElement("span");
        span.className = "countdown";
        span.dataset.expires = expiresIso ?? "";
        span.dataset.created = String(Date.now()); // the result is shown at creation; grace runs from now
        updateCountdown(span);
        metaEl.replaceChildren(mark, name, " \u00b7 ", span);
    };
    const tickCountdowns = () => {
        for (const span of document.querySelectorAll(".countdown")) updateCountdown(span);
    };
    // Re-tick only as often as the display actually changes: every second in the last
    // minute, otherwise at the next minute/hour/day boundary — so a long-lived link does
    // not wake the CPU every second. It also stops entirely once nothing is left to count,
    // and pauses while the tab is hidden — so an idle or backgrounded page draws no power.
    // Self-reschedules; call to (re)start it.
    let tickTimer = null;
    const scheduleTick = () => {
        if (tickTimer) { clearTimeout(tickTimer); tickTimer = null; }
        // Paused while the tab is hidden: nothing visible to update, so no battery spent.
        // visibilitychange (below) resumes and catches up the instant it is shown again.
        if (document.hidden) return;
        tickCountdowns();
        // Reflect any link that just expired: dim its row and reveal "Clear Expired".
        // Re-render whenever the live expired count diverges from what is shown dimmed —
        // not just the first time (the old `.hidden` guard fired once, so links expiring
        // after the button appeared showed "expired" text but never got grayed).
        const expiredNow = memHistory.filter(isExpired).length;
        const expiredShown = document.querySelectorAll(".history-item.expired").length;
        if (expiredNow !== expiredShown) renderHistory();
        let delay = Infinity;
        for (const span of document.querySelectorAll(".countdown")) {
            const d = parseUtc(span.dataset.expires);
            if (!d || Number.isNaN(d.getTime())) continue;
            const ms = d.getTime() - Date.now();
            if (ms <= 0) continue;         // expired: its text is final — nothing more to update
            // Wake on the next change: a minute-band link still in its 30s set-value grace
            // wakes when the grace ends (to switch to the floor countdown); otherwise on the
            // next second (≤2 min) or the next minute mark. The +1 lands just past the
            // boundary so the floored label shows its new (lower) value, and the final tick
            // lands on the deadline.
            const created = Number(span.dataset.created);
            const graceLeft = created ? created + SET_GRACE_MS - Date.now() : 0;
            let dd;
            if (graceLeft > 0 && ms >= 120000) dd = graceLeft;     // hold the set value
            else if (ms <= 120000) dd = (ms % 1000) + 1;           // per-second
            else if (ms < 3600000) dd = (ms % 60000) + 1;          // per-minute
            else if (ms < 86400000) dd = (ms % 3600000) + 1;       // per-hour
            else dd = (ms % 86400000) + 1;                          // per-day
            if (dd < delay) delay = dd;
        }
        // Re-arm only while a live countdown still needs updating; once everything is
        // expired (or there are none) the timer stops — zero wakeups until something
        // changes. Floor 50ms honors the sub-second final tick (only the last partial
        // second ever asks for under a second, so it is not a busy-wait).
        if (delay !== Infinity) tickTimer = setTimeout(scheduleTick, Math.max(50, Math.min(delay, 60000)));
    };
    // Stop ticking while hidden; resume (and catch up — a link may have expired off-screen)
    // the moment the tab is shown again.
    document.addEventListener("visibilitychange", () => {
        if (document.hidden) { if (tickTimer) { clearTimeout(tickTimer); tickTimer = null; } }
        else scheduleTick();
    });

    // Reveal and wire the result's Copy button (the link already exists, so this copy
    // is a plain synchronous writeText that works on the first click, incl. Safari).
    const setupResultCopy = (linkEl) => {
        const btn = document.getElementById("copy-result");
        if (btn) {
            btn.hidden = false;
            // A real link to the URL (right-click -> Copy Link); left click copies.
            btn.href = linkEl.textContent.trim();
            btn.addEventListener("click", (event) => {
                event.preventDefault();
                copyToClipboard(linkEl.textContent.trim(), btn);
            });
        }
    };

    // The pair beneath Copy. Preview is a plain link to the created URL — it works
    // on the no-JS result page too, so all it needs here is its href and its hidden
    // attribute dropped. Delete needs the creation token, which only this path
    // holds, so it stays hidden without one.
    //
    // Deleting withdraws the link: it stops resolving and answers 410, but the row
    // survives and the name stays reserved until the link would have expired — a
    // withdrawn name is never handed to someone else. The prompt therefore promises
    // only that the link stops working, and never a name released.
    // The QR code opens under the name, and is only fetched then.
    const setupCode = (name) => {
        const button = document.getElementById("show-qr");
        const tile = document.getElementById("result-code");
        const img = document.getElementById("link-qr");
        if (!button || !tile || !img) return;
        const show = (open) => {
            tile.classList.toggle("open", open);
            button.setAttribute("aria-expanded", String(open));
            // Served by this page's own origin (`/{name}/qr.svg`), whatever API_BASE says.
            if (open) img.src = `/${encodeURIComponent(name)}/qr.svg`;
        };
        show(false);
        button.onclick = () => show(!tile.classList.contains("open"));
    };
    const setupResultActions = (entry) => {
        const preview = document.getElementById("preview-result");
        if (preview && entry.url) {
            preview.href = entry.url;
            preview.hidden = false;
        }
        const del = document.getElementById("delete-result");
        const box = document.getElementById("result-confirm");
        // Which link the hero is showing: the name for markPanelWithdrawn, the history
        // entry's id for clearResultFor (a tombstone keeps only the id).
        const heroPanel = document.getElementById("link-panel");
        if (heroPanel) {
            heroPanel.dataset.name = entry.name ?? "";
            heroPanel.dataset.entry = entry.id ?? "";
        }
        setupCode(entry.name);
        if (!del || !box) return;
        box.hidden = true;
        box.replaceChildren();
        // `onclick` rather than addEventListener: this runs again on every create,
        // and a stacked listener would delete whichever link was made first.
        if (!entry.name || !entry.token) { del.hidden = true; del.onclick = null; return; }
        del.hidden = false;
        del.onclick = () => {
            const label = document.createElement("span");
            label.className = "result-confirm-label";
            label.textContent = "Stop this link working?";
            const cancel = document.createElement("button");
            cancel.type = "button";
            cancel.className = "cancel";
            cancel.textContent = "Cancel";
            cancel.addEventListener("click", () => { box.hidden = true; box.replaceChildren(); });
            const go = document.createElement("button");
            go.type = "button";
            go.className = "delete";
            go.textContent = "Delete Link";
            go.addEventListener("click", async () => {
                label.textContent = "Deleting link…";
                cancel.remove();
                go.remove();
                if (await serverDelete(entry.name, entry.token)) {
                    // serverDelete has already struck the hero through
                    // markPanelWithdrawn — it is the same link.
                    //
                    // Name the time left, the way the 410 page does, since the expiry is
                    // right here. Deliberately the app.js countdown and not the server's
                    // humanizer: the two renderers exist separately by design and round
                    // differently (this one rounds days up and holds, the server rounds
                    // to the nearest), so the figure can differ by a day near a boundary.
                    // That is the accepted cost of not fusing them.
                    const left = formatCountdown(entry.expires, entry.created).unit;
                    label.textContent = left
                        ? `Deleted. The name stays reserved for ${left}.`
                        : "Deleted. The name stays reserved until it would have expired.";
                    del.hidden = true;
                    tombstone(entry, "deleted");
                } else {
                    label.textContent = "Could not delete the link.";
                    box.append(cancel, go);
                }
            });
            box.replaceChildren(label, cancel, go);
            box.hidden = false;
        };
    };

    // ⌘C copies the created link from anywhere on the page, with nothing visibly
    // selected (tidier than a highlighted selection). The one thing that beats it
    // is a real selection the user made — anywhere, including inside a field —
    // which always copies natively. Listens on the document, so it works long
    // after the result panel lost focus.
    const enableQuietCopy = (panel, linkEl) => {
        // Controls that hold no text. Focus sits on one of these most of the time
        // (the link-type radios, the expiry slider), and a quiet copy there is the
        // whole point of this handler — so they never block it.
        const NON_TEXT_INPUT = new Set([
            "button", "checkbox", "color", "file", "hidden", "image",
            "radio", "range", "reset", "submit",
        ]);

        const isTextEntry = (el) =>
            !!el && (el.isContentEditable || el.tagName === "TEXTAREA"
                || (el.tagName === "INPUT" && !NON_TEXT_INPUT.has((el.type || "text").toLowerCase())));

        // A selection inside an input/textarea is invisible to window.getSelection()
        // in some engines; ask the field itself. `selectionStart` is not available on
        // every text-entry type — Chromium and Edge throw outright on `number`, which
        // is the expiry amount — so an unreadable field counts as "might be holding a
        // selection": we would rather do nothing than copy the result URL out from
        // under a Ctrl-C aimed at the digits the user just selected.
        const fieldHasSelection = (el) => {
            if (!isTextEntry(el)) return false;
            if (el.isContentEditable) return false; // window.getSelection() sees these
            try {
                if (el.selectionStart == null) return true;
                return el.selectionStart !== el.selectionEnd;
            } catch { return true; }
        };
        document.addEventListener("keydown", (event) => {
            const isCopy = (event.metaKey || event.ctrlKey) && (event.key === "c" || event.key === "C");
            if (!isCopy) return;
            if (panel.hidden) return; // no result yet: nothing to copy
            if (panel.classList.contains("expired")) return; // dead link: nothing to copy
            if (fieldHasSelection(document.activeElement)) return;
            const sel = window.getSelection();
            if (sel && !sel.isCollapsed) return;
            const url = linkEl.textContent.trim();
            if (!url) return;
            event.preventDefault();
            copyToClipboard(url, document.getElementById("copy-result"));
        });
    };

    // --- created-link history ---
    // Kept in memory for the session by default. Persisted to localStorage ONLY when
    // the user explicitly opts in ("Enable local history"); opting back out deletes
    // the stored copy.
    const HISTORY_KEY = "yuiolink:history";
    const PERSIST_KEY = "yuiolink:history:persist";
    const OPEN_KEY = "yuiolink:history:open";
    // The window's width once its edge has been dragged. Saved only while Local
    // History is on, like the open/closed choice: that switch is the consent to
    // store anything in this browser. PRE_PAINT_JS in views.rs reads it too.
    const WIDTH_KEY = "yuiolink:window-width";
    const WIDTH_MIN = 480;
    const WIDTH_MAX = 720;
    let memHistory = [];
    let persistEnabled = false;
    // What a one-time link showed and its reader pinned (pin.js), as rows of the same
    // list. Kept whether or not the history is saved, since each was asked for.
    const PINS_KEY = "yuiolink:pins";
    let pinned = [];
    const allRows = () => [...memHistory, ...pinned];
    // The history panel is open by default each visit; the open/closed choice is only
    // remembered across visits while Local History is on (persistOpen / setPersist).
    let historyOpen = true;
    // Fits the form again when it comes back into the made link's place: it had no
    // size to measure while it was hidden (initCreate).
    let formBack = () => {};
    // A file's size in its history row, or how much of it has been sent; and the end
    // of sending one whose link is deleted (initCreate).
    let uploadSize = (it) => (it.size ? humanSize(it.size) : "");
    let stopUpload = () => {};
    // The button that sends one again, in its row, when it was cut off (initCreate).
    let uploadRetry = () => null;
    // Set when the user turns persistence off while links exist, to show the warning.
    let warnArmed = false;

    const lsGet = (k) => { try { return localStorage.getItem(k); } catch { return null; } };
    const lsSet = (k, v) => { try { localStorage.setItem(k, v); } catch { /* full or blocked */ } };
    const lsDel = (k) => { try { localStorage.removeItem(k); } catch { /* blocked */ } };

    // --- cross-tab history: each entry carries a stable id so tabs can merge rather than
    // clobber each other's saved list (localStorage is the shared store). ---
    const newId = () => (self.crypto?.randomUUID ? crypto.randomUUID() : `${Date.now()}-${Math.random().toString(36).slice(2)}`);
    const withIds = (list) => (Array.isArray(list) ? list.map((e) => (e && e.id ? e : { ...e, id: newId() })) : []);
    const readStored = () => { try { return withIds(JSON.parse(lsGet(HISTORY_KEY))); } catch { return []; } };
    // Removing an entry can't be done by absence: another open tab still holds it in
    // memory and the next merge would union it back (resurrecting it). So a removal
    // leaves a "cleared" death-certificate that propagates through the merge like any
    // tombstone, then self-destructs once every open tab has had time to adopt it.
    const CLEARED_TTL_MS = 60000;
    const clearedMarker = (it) => ({ id: it.id, created: it.created, tombstone: "cleared", clearedAt: Date.now() });
    // Merge precedence for the same id: a "cleared" certificate beats every other state,
    // any other tombstone (forgotten/gone/broken/deleted) beats a live copy, and ties
    // keep whichever was seen first. This is what lets a removal win over a stale live copy.
    const mergeRank = (e) => (e.tombstone === "cleared" ? 2 : e.tombstone ? 1 : 0);
    // Merge two lists (this tab + storage/another tab): keyed by id with the precedence
    // above, expired "cleared" certificates garbage-collected, links de-duped by url,
    // newest (created) first.
    const mergeHistories = (a, b) => {
        const byId = new Map();
        for (const e of [...a, ...b]) {
            if (!e || !e.id) continue;
            const prev = byId.get(e.id);
            // Between two copies of the same state, the one whose cover was
            // toggled last wins, so an eye clicked in one tab reaches the others
            // instead of being written back over by their older copy.
            const win = !prev || mergeRank(e) > mergeRank(prev)
                || (mergeRank(e) === mergeRank(prev) && (e.coverAt ?? 0) > (prev.coverAt ?? 0)) ? e : prev;
            // The hidden-character mode travels the same way, on its own stamp,
            // so a mode picked in one tab and an eye clicked in another both last.
            const other = win === e ? prev : e;
            if (other && !win.tombstone && (other.marksAt ?? 0) > (win.marksAt ?? 0)) {
                const merged = { ...win, marksAt: other.marksAt };
                if (other.marks) merged.marks = other.marks;
                else delete merged.marks;
                for (const k of ["hardRemoved", "softRemoved", "words"]) {
                    if (other[k]) merged[k] = true;
                    else delete merged[k];
                }
                byId.set(e.id, merged);
            } else byId.set(e.id, win);
        }
        const now = Date.now();
        const seenUrl = new Set();
        const out = [...byId.values()]
            // Drop death-certificates once they have had time to propagate — kept this
            // long only so other open tabs can adopt the removal before it vanishes.
            .filter((e) => !(e.tombstone === "cleared" && now - (e.clearedAt ?? 0) > CLEARED_TTL_MS))
            .sort((x, y) => (y.created ?? 0) - (x.created ?? 0))
            .filter((e) => !e.url || (!seenUrl.has(e.url) && seenUrl.add(e.url)));
        return out;
    };

    const isExpired = (it) => {
        const d = parseUtc(it.expires);
        return !!d && !Number.isNaN(d.getTime()) && d.getTime() <= Date.now();
    };

    // --- what a link holds, as its history row shows it ---
    // As much as the row shows, which is up to ten lines, and no more: a Text
    // link can be long, and this sits in localStorage for as long as the row
    // does. Text keeps its line breaks, and one line past the ten, so the row
    // can end in an ellipsis when there is more.
    const SNIPPET_MAX = 1000;
    const SNIPPET_LINES = 10;
    const snippetOf = (kind, payload) =>
        (kind === "redirect"
            ? payload.trim()
            : payload.trim().split(/\r?\n/).slice(0, SNIPPET_LINES + 1).join("\n")
        ).slice(0, SNIPPET_MAX);
    // Text the server marked comes with a tree of the same opening (cut there
    // by the same rule), whose text is the snippet.
    const snippetFor = (kind, payload, display) =>
        (kind === "text" && Array.isArray(display) ? treeText(display) : snippetOf(kind, payload));
    // The pixels a row's contents are known to add to its one-line height before
    // it is drawn: Text's own line breaks, up to the ten shown (19px each), and
    // the size note under a row cut short (23px). Wrapping only adds to it.
    // PRE_PAINT_JS in views.rs counts the same, to reserve the height.
    const knownExtraPx = (it) => {
        if (it.kind !== "text" || !it.snippet || it.tombstone || isExpired(it) || isCovered(it)) return 0;
        const lines = it.snippet.split("\n").length;
        return (Math.min(SNIPPET_LINES, lines) - 1) * 19 + (lines > SNIPPET_LINES ? 23 : 0);
    };
    // How much the link holds, counted over the whole payload rather than the
    // snippet, so a covered row can say its size without holding any more of
    // it: numbers only.
    const sizeOf = (payload) => {
        const t = payload.trim();
        return { chars: [...t].length, lines: t.split("\n").length };
    };
    // Secret and one-time links hold what their creator did not want on show, so
    // their rows start covered. Any row can be covered or shown by its eye: the
    // choice is `it.cover`, kept with the entry (and saved with it), and absent
    // while the row is as it started.
    const isPrivate = (it) => !!it.secret || it.uses === 1;
    const isCovered = (it) => it.cover ?? isPrivate(it);
    // A link that has expired no longer holds anything, so neither does its row:
    // the contents leave this device when the link leaves the server. Returns
    // whether anything was dropped. (PRE_PAINT_JS in views.rs counts rows with
    // contents by the same rule, to reserve their height.)
    const dropExpiredSnippets = () => {
        let dropped = false;
        for (const it of memHistory) {
            if (it.snippet && isExpired(it)) { delete it.snippet; delete it.display; delete it.cast; delete it.thumb; dropped = true; }
        }
        return dropped;
    };
    // The dragged width, or null at the default. Lives on the root element as
    // `--window-width-user`, which app.css applies to the front page's window.
    let windowWidth = null;
    const clampWidth = (w) => Math.round(Math.min(WIDTH_MAX, Math.max(WIDTH_MIN, w)));
    const applyWindowWidth = () => {
        const root = document.documentElement;
        if (windowWidth) root.style.setProperty("--window-width-user", `${windowWidth}px`);
        else root.style.removeProperty("--window-width-user");
    };
    const persistWidth = () => {
        if (!persistEnabled) return;
        if (windowWidth) lsSet(WIDTH_KEY, String(windowWidth));
        else lsDel(WIDTH_KEY);
    };
    const loadPersisted = () => {
        persistEnabled = lsGet(PERSIST_KEY) === "1";
        if (persistEnabled) {
            memHistory = mergeHistories(readStored(), []); // normalize + GC stale certificates
            historyOpen = lsGet(OPEN_KEY) !== "0"; // restore the open/closed choice (default open)
            const w = Number(lsGet(WIDTH_KEY));
            windowWidth = w > WIDTH_MIN ? clampWidth(w) : null;
        } else {
            lsDel(OPEN_KEY); // history off: forget any saved openness and width
            lsDel(WIDTH_KEY);
        }
    };
    // Write only when the value actually changed — so a tab adopting another tab's update
    // (via the storage event -> render -> persistNow) does not echo a write back and ping-pong.
    const persistNow = () => {
        if (!persistEnabled) return;
        const json = JSON.stringify(memHistory);
        if (json !== lsGet(HISTORY_KEY)) lsSet(HISTORY_KEY, json);
    };
    // Remember the open/closed choice only while persistence is on.
    const persistOpen = () => { if (persistEnabled) lsSet(OPEN_KEY, historyOpen ? "1" : "0"); };
    const applyHistoryOpen = () => {
        // On the root element, not the section: the pre-paint script has to be able
        // to set it before the section exists (see PRE_PAINT_JS in views.rs).
        document.documentElement.classList.toggle("history-collapsed", !historyOpen);
    };
    const setHistoryOpen = (open) => { historyOpen = open; applyHistoryOpen(); persistOpen(); };
    const setPersist = (on) => {
        persistEnabled = on;
        // Turning on merges this tab's session links with whatever is already saved (and
        // other tabs') AND saves the current openness; turning off forgets both.
        if (on) { memHistory = mergeHistories(memHistory, readStored()); lsSet(PERSIST_KEY, "1"); persistNow(); persistOpen(); persistWidth(); }
        else { lsDel(PERSIST_KEY); lsDel(HISTORY_KEY); lsDel(OPEN_KEY); lsDel(WIDTH_KEY); }
    };
    // The link just made, whose bubble drops in the first time it is drawn.
    let freshId = null;
    const addHistory = (entry) => {
        entry.id = newId();
        if (persistEnabled) memHistory = mergeHistories(memHistory, readStored()); // pick up other tabs first
        memHistory = memHistory.filter((it) => it.url !== entry.url);
        memHistory.unshift(entry);
        freshId = entry.id;
        persistNow();
    };

    // The eye's choice for one row. Stamped with the time, so the cross-tab merge
    // takes the latest; set back to the row's default, the override goes.
    const setCover = (it, covered) => {
        if (covered === isPrivate(it)) delete it.cover;
        else it.cover = covered;
        it.coverAt = Date.now();
    };
    const toggleCover = (it) => {
        setCover(it, !isCovered(it));
        renderHistory();
        // The list was rebuilt; hand focus to this row's contents again.
        document.querySelector(`.history-well[data-for="${it.id}"] :is(.history-cover, .history-dots)`)?.focus();
    };
    const plainPlural = (n, word) => `${n.toLocaleString("en-US")} ${word}${n === 1 ? "" : "s"}`;
    // What a covered row says instead of its contents: why it is covered, and how
    // much it holds. Characters round up to the next ten, so the exact length
    // never shows; Text says its lines too when there is more than one. Rows saved
    // before sizes were kept say only why.
    const coverSize = (it) => {
        if (it.kind === "file") return uploadSize(it);
        if (!it.chars) return "";
        const chars = plainPlural(Math.ceil(it.chars / 10) * 10, "character");
        return it.kind === "redirect" || !(it.lines > 1) ? chars : `${plainPlural(it.lines, "line")}, ${chars}`;
    };
    // What the link holds, in a bubble of its kind's color, with the kind's mark
    // (the arrow, or quotes for Text) outside on the left. Covered, the whole
    // bubble is one button that shows it again: striped in the type's color, with
    // a lock, the reason and the size.
    const contentsWell = (it, rowName) => {
        const well = document.createElement("div");
        well.className = `history-well ${kindClass(it.kind)}`;
        well.dataset.for = it.id;
        if (!it.snippet) {
            // Expired rows lose their contents with the link; rows saved before
            // contents were kept never had any.
            well.classList.add("none");
            const gone = document.createElement("span");
            gone.className = "history-well-gone";
            gone.textContent = isExpired(it) ? "Expired, its contents are gone" : "Contents not saved on this device";
            well.append(gone);
            return well;
        }
        const mark = () => {
            const m = document.createElement("span");
            m.className = "history-mark";
            m.append(it.pin ? pushpinIcon() : it.kind === "redirect" ? arrowIcon() : it.kind === "file" ? (it.image ? imageIcon() : fileIcon()) : quoteIcon());
            m.setAttribute("aria-hidden", "true");
            return m;
        };
        if (isCovered(it)) {
            const why = it.pin ? "Pinned" : it.uses === 1 ? "One-Time" : it.secret ? "Secret" : "Concealed";
            well.classList.add("covered", it.uses === 1 ? "once" : it.secret ? "secret" : "hidden");
            const cover = document.createElement("button");
            cover.type = "button";
            cover.className = "history-cover";
            const reason = document.createElement("span");
            reason.className = "history-cover-why";
            reason.textContent = why;
            // The button's name opens with what it does; the words drawn on it
            // follow, so a screen reader hears the reason and the size too.
            const act = document.createElement("span");
            act.className = "visually-hidden";
            act.textContent = `Reveal Contents of ${rowName}: `;
            cover.append(act, mark(), lockIcon(), reason);
            const size = coverSize(it);
            if (size) {
                const sz = document.createElement("span");
                sz.className = "history-cover-size";
                sz.textContent = `\u00b7 ${size}`;
                cover.append(sz);
            }
            cover.addEventListener("click", () => toggleCover(it));
            well.append(cover);
            return well;
        }
        // The contents and, under them when they are cut short, a note saying
        // how much there is in all; a click opens the rest.
        const col = document.createElement("div");
        col.className = "history-well-col";
        const body = document.createElement("span");
        body.className = "history-well-body";
        fillBody(it, body);
        if (body.querySelector(".hid") && !it.pin) wireMarks(it, body);
        const more = document.createElement("button");
        more.type = "button";
        more.className = "history-more";
        more.hidden = true;
        const open = expanded.has(it.id);
        const moreText = document.createElement("span");
        moreText.textContent = open ? "Show Less" : fullSize(it);
        more.append(chevronIcon(), moreText);
        more.setAttribute("aria-expanded", String(open));
        more.addEventListener("click", () => toggleExpand(it));
        col.append(body, more);
        if (open) well.classList.add("open");
        well.append(mark(), col);
        return well;
    };
    // What a row's contents show: a redirect's destination in the preview's
    // dress when the server sent it (rows saved before that show the host and
    // path plainly), or Text as typed, all of it once fetched to open. Text
    // with hidden characters comes as a tree too, drawn in the row's mode.
    const fillBody = (it, body) => {
        if (it.kind === "file") {
            const size = document.createElement("span");
            size.className = "history-file-size";
            size.textContent = uploadSize(it);
            const name = document.createElement("span");
            name.className = "history-file-name";
            name.textContent = it.snippet;
            const words = document.createElement("span");
            words.className = "history-file";
            words.append(name, size);
            if (it.thumb) {
                const thumb = document.createElement("span");
                thumb.className = "history-thumb";
                paintThumb(it.thumb, thumb);
                body.append(thumb);
            }
            body.append(words);
            return;
        }
        if (it.kind === "redirect") {
            if (Array.isArray(it.display)) {
                body.classList.add("pv-url");
                paintDisplay(it.display, body);
                return;
            }
            const t = it.snippet.replace(/^https:\/\//i, "");
            const cut = t.indexOf("/");
            const host = document.createElement("span");
            host.className = "history-dest-host";
            host.textContent = cut < 0 ? t : t.slice(0, cut);
            body.append(host);
            if (cut >= 0) {
                const path = document.createElement("span");
                path.className = "history-dest-path";
                path.textContent = t.slice(cut);
                body.append(path);
            }
            return;
        }
        const c = rowContents(it);
        if (!Array.isArray(c.display)) {
            body.textContent = c.text;
            return;
        }
        const mode = marksMode(it);
        if (mode !== "labels") body.classList.add("marks-ticks", "ticked");
        if (!it.words) body.classList.add("words-hidden");
        paintDisplay(c.display, body, dropFor(it));
        groupRuns(it, body, mode);
        beside.set(body, setBeside(body));
    };
    // A row's marks as placeMarks takes them, per body; fitWells places them,
    // once the row has its width.
    const beside = new WeakMap();
    // The characters that set direction (Unicode's Bidi_Control). Drawn
    // plain, one would reorder the row's text around it; each stays in an
    // isolate of its own, which holds its effect to itself, as in Labels.
    const BIDI_CONTROL = /^[\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]$/u;
    // Every mark that draws no label goes beside the text (placeMarks): in
    // Ticks all of them but the run a click opened, elsewhere the joiners
    // spelling puts in words. Its span gives way to its plain characters
    // and an empty box takes its classes and data. A NUL keeps its empty
    // span, for its data-cp; a direction control keeps an isolate.
    const setBeside = (body) => {
        const ticked = body.classList.contains("ticked");
        const marks = [];
        let at = 0;
        for (const node of [...body.childNodes]) {
            const text = node.textContent;
            const mark = node.nodeType === Node.ELEMENT_NODE && node.classList.contains("hid")
                && !node.classList.contains("lab") && (ticked || node.classList.contains("word"));
            if (mark) {
                const box = el("span", node.className);
                for (const k of ["run", "n", "tell", "inner"]) {
                    if (node.dataset[k] !== undefined) box.dataset[k] = node.dataset[k];
                }
                let plain = document.createTextNode(text);
                if (node.dataset.cp !== undefined) {
                    plain = el("span");
                    plain.dataset.cp = node.dataset.cp;
                } else if (BIDI_CONTROL.test(text)) plain = el("span", "iso", text);
                node.replaceWith(plain);
                marks.push({ at, end: at + text.length, box });
            }
            at += text.length;
        }
        // Adjacent text nodes become one, so nothing splits a word.
        body.normalize();
        body.append(...marks.map((m) => m.box));
        return marks;
    };
    // Marks side by side make a run, as in the form: in Ticks one tick with a
    // count, and the run a click opened shows its label in place; in Labels
    // one label each. A label names the character.
    // A cluster (a grapheme marked whole) is a run of its own, and so is a
    // joiner where spelling puts it (`word`).
    const groupRuns = (it, body, mode) => {
        const runs = [];
        const alone = (m) => m.classList.contains("cluster") || m.classList.contains("word");
        for (const m of body.querySelectorAll(".hid[data-tell]")) {
            const last = runs.at(-1);
            const joins = last && m.previousSibling === last.at(-1) && !alone(m) && !alone(last[0]);
            if (joins) last.push(m);
            else runs.push([m]);
        }
        const opened = castOpen.get(it.id)?.run;
        runs.forEach((run, k) => {
            const cps = run.flatMap((m) => idsCps(m.dataset.inner ?? m.dataset.tell));
            const label = runLabel(cps);
            run.forEach((m, i) => {
                m.dataset.run = String(k);
                if (i > 0) { m.classList.add("rest"); return; }
                m.classList.add("first");
                m.dataset.n = String(cps.length);
                m.dataset.label = label;
            });
            if (cps.every(isSoft)) run.forEach((m) => m.classList.add("soft"));
            if (opened === k) run.forEach((m) => m.classList.add("open"));
            if (mode !== "labels" && opened === k) run.forEach((m) => m.classList.add("lab"));
        });
    };
    // The server's tree, built as elements: a string is text, ["wbr"] a
    // line-break opportunity, [class, child...] a span. An object after the
    // class names another tag and the element's data. Only those tags and
    // data names, class names and text come from it, never markup. `drop`
    // leaves out marks, and so their characters, by tier (`hard`, `soft`); a
    // no-break space left out becomes a plain space, as in the form.
    const TREE_TAGS = new Set(["b", "code", "div", "small"]);
    const TREE_DATA = new Set(["label", "tell", "inner", "cp", "name"]);
    const treeExtra = (n) => (n[1] && typeof n[1] === "object" && !Array.isArray(n[1]) ? n[1] : null);
    const isMarkNode = (n) => Array.isArray(n) && typeof n[0] === "string" && n[0].split(" ").includes("hid");
    // Mark ids ("u200d w200d") as code points. An id's letter is its tier:
    // `w` for a joiner where spelling puts it, else `u`.
    const idsCps = (ids) => (ids ?? "").split(" ").filter(Boolean).map((id) => Number.parseInt(id.slice(1), 16));
    // The ids a mark stands for: a cluster's every mark, else its one.
    const markIds = (n) => (treeExtra(n)?.inner ?? treeExtra(n)?.tell ?? "").split(" ").filter(Boolean);
    const markCps = (n) => idsCps(markIds(n).join(" "));
    const markCp = (n) => markCps(n)[0];
    // The code points of a mark's red and gray tiers, never its spelling joiners.
    const counted = (n) => idsCps(markIds(n).filter((id) => id.startsWith("u")).join(" "));
    // A cluster's text without its counted marks, taken in order. Where its
    // text holds the same character marked and not, the first of them goes:
    // the same string either way, as they are alike.
    const clusterLeft = (n) => {
        const left = counted(n);
        let out = "";
        for (const ch of n.slice(2).filter((s) => typeof s === "string").join("")) {
            if (ch.codePointAt(0) === left[0]) left.shift();
            else out += ch;
        }
        return out;
    };
    // What a mark leaves in place of its character under `drop`: null to
    // keep the mark, else the text standing in for it. A cluster's red marks
    // go with the red tier (views.rs marked_text), leaving its drawn
    // characters. A joiner where spelling puts it always stays.
    const dropped = (n, drop) => {
        if (!drop || !isMarkNode(n) || !counted(n).length) return null;
        if (treeExtra(n)?.inner) return drop.hard ? clusterLeft(n) : null;
        const cp = markCp(n);
        if (!isSoft(cp)) return drop.hard ? "" : null;
        return drop.soft ? (cp === 0xad ? "" : " ") : null;
    };
    const paintDisplay = (nodes, parent, drop = null) => {
        for (const n of nodes) {
            if (typeof n === "string") parent.append(n);
            else if (Array.isArray(n) && n.length === 1 && n[0] === "wbr") parent.append(document.createElement("wbr"));
            else if (Array.isArray(n) && typeof n[0] === "string") {
                const instead = dropped(n, drop);
                if (instead != null) { parent.append(instead); continue; }
                const extra = treeExtra(n);
                const el = document.createElement(TREE_TAGS.has(extra?.tag) ? extra.tag : "span");
                if (n[0]) el.className = n[0];
                for (const [k, v] of Object.entries(extra ?? {})) {
                    if (TREE_DATA.has(k) && typeof v === "string") el.dataset[k] = v;
                }
                paintDisplay(n.slice(extra ? 2 : 1), el, drop);
                parent.append(el);
            }
        }
    };
    // A code point a mark carries in `data-cp` (a NUL, which HTML cannot hold
    // in its text), as the character, or nothing if it is not one.
    const fromCp = (cp) => {
        const n = Number(cp);
        return Number.isInteger(n) && n >= 0 && n <= 0x10ffff ? String.fromCodePoint(n) : "";
    };
    // The text a tree holds, exactly as stored, or with `drop` as drawn.
    const treeText = (nodes, drop = null) => {
        let out = "";
        for (const n of nodes) {
            if (typeof n === "string") out += n;
            else if (!Array.isArray(n) || typeof n[0] !== "string") continue;
            else if (dropped(n, drop) != null) out += dropped(n, drop);
            else if (treeExtra(n)?.cp !== undefined) out += fromCp(treeExtra(n).cp);
            else out += treeText(n.slice(treeExtra(n) ? 2 : 1), drop);
        }
        return out;
    };
    // --- what is pinned, as rows ---
    // pin.js keeps a page as [tag, whether it is a drawing, attributes, ...children].
    // A row shows one part of it, turned into the server's tree.
    const pinPart = (nodes, is) => {
        for (const n of nodes) {
            if (typeof n === "string") continue;
            const found = is(n[0], n[2]) ? n : pinPart(n.slice(3), is);
            if (found) return found;
        }
        return null;
    };
    const pinTree = (n) => {
        if (typeof n === "string") return n;
        const [tag, , attributes, ...children] = n;
        if (tag === "wbr") return ["wbr"];
        const extra = { tag };
        for (const k of TREE_DATA) if (attributes[`data-${k}`] !== undefined) extra[k] = attributes[`data-${k}`];
        return [attributes.class ?? "", extra, ...children.map(pinTree)];
    };
    const pinRow = (key, page) => {
        const has = (a, name) => (a.class ?? "").split(" ").includes(name);
        const words = pinPart(page.all, (_, a) => a.id === "text-body");
        const shown = words ?? pinPart(page.all, (_, a) => has(a, "pv-url"));
        const display = shown?.slice(3).map(pinTree);
        // An address as its button has it, since the page may write it for reading.
        const go = words ? null : pinPart(page.all, (tag, a) => tag === "a" && has(a, "go"));
        const text = go?.[2].href ?? treeText(display ?? []);
        return {
            id: `pin:${key}:${page.at}`, pin: key, kind: words ? "text" : "redirect", url: `${location.origin}/${page.name}`,
            created: page.at, uses: 1, snippet: text, display, marks: "labels", ...sizeOf(text),
        };
    };
    const storedPins = () => { try { return JSON.parse(lsGet(PINS_KEY)) ?? {}; } catch { return {}; } };
    // A row that is still there stays the same one, and so as it was shown or covered.
    const readPins = () => {
        const before = new Map(pinned.map((it) => [it.id, it]));
        pinned = Object.entries(storedPins()).filter(([, page]) => page.at)
            .map(([key, page]) => before.get(`pin:${key}:${page.at}`) ?? pinRow(key, page));
    };
    const unpin = (it) => {
        const all = storedPins();
        delete all[it.pin];
        if (Object.keys(all).length) lsSet(PINS_KEY, JSON.stringify(all));
        else lsDel(PINS_KEY);
        readPins();
        renderHistory();
    };
    // How many marks a tree holds that are of the kinds counted in red
    // (`soft` false) or of the soft kinds (`soft` true).
    const markCount = (nodes, soft = false) =>
        nodes.reduce((sum, n) => sum + (isMarkNode(n) ? counted(n).filter((cp) => isSoft(cp) === soft).length
            : Array.isArray(n) ? markCount(n.slice(1), soft) : 0), 0);
    // How many joiners spelling puts in words a tree holds.
    const wordCount = (nodes) =>
        nodes.reduce((sum, n) => sum + (isMarkNode(n) ? markIds(n).filter((id) => id.startsWith("w")).length
            : Array.isArray(n) ? wordCount(n.slice(1)) : 0), 0);
    // The same, read back from the page: a mark's label is generated content,
    // never text, so only a NUL's empty mark needs its data-cp put back.
    const exactText = (root) => {
        let out = "";
        for (const node of root.childNodes) {
            if (node.nodeType === Node.TEXT_NODE) out += node.data;
            else if (node.nodeType !== Node.ELEMENT_NODE) continue;
            else if (node.dataset.cp !== undefined) out += fromCp(node.dataset.cp);
            else out += exactText(node);
        }
        return out;
    };

    // --- hidden characters in a Text row ---
    // A row draws its hidden characters as the Text page does, at row size:
    // in Ticks (a tick where each run sits, as in the form; the default) or
    // Labels (each run wears its name), picked by the row's switch
    // (`it.marks`, "labels" or absent). Each tier is taken out of the row,
    // of a selection and of the row's Copy by its own chip, and put back
    // (`it.hardRemoved`, `it.softRemoved`). The joiners spelling puts in
    // words show their wedges only when asked (`it.words`). All of it is the
    // row's own, stamped like the eye for the merge (`it.marksAt`). An older
    // copy's `marks: "removed"` reads as red taken out, drawn in Ticks.
    const marksMode = (it) => (it.marks === "labels" ? "labels" : "ticks");
    const hardOut = (it) => Boolean(it.hardRemoved) || it.marks === "removed";
    const dropFor = (it) => {
        const hard = hardOut(it);
        return hard || it.softRemoved ? { hard, soft: Boolean(it.softRemoved) } : null;
    };
    // The entry a mark opens, under the row, this page view only: row id to
    // the mark's `data-tell` and its run's place in the row.
    const castOpen = new Map();
    // A change to how a row draws its marks: an older copy's "removed" is
    // first read as what it means, then the change is made and stamped.
    const changeMarks = (it, change) => {
        if (it.marks === "removed") {
            delete it.marks;
            it.hardRemoved = true;
        }
        change();
        for (const k of ["hardRemoved", "softRemoved", "words"]) if (!it[k]) delete it[k];
        it.marksAt = Date.now();
        renderHistory();
    };
    const refocus = (it, tier) => document.querySelector(`.history-item [data-for="${it.id}"][data-tier="${tier}"]`)?.focus();
    // A tier's chip: red for the kinds that hide things, gray for the soft
    // ones. Taken out, it is green and says so.
    const tierChip = (it, tier, n) => {
        const soft = tier === "soft";
        const out = soft ? Boolean(it.softRemoved) : hardOut(it);
        const chip = document.createElement("button");
        chip.type = "button";
        chip.className = soft ? "hidden-chip soft" : "hidden-chip";
        chip.dataset.for = it.id;
        chip.dataset.tier = tier;
        if (out) chip.dataset.mode = "removed";
        const verb = document.createElement("span");
        verb.className = "hidden-chip-mode";
        verb.textContent = out ? "\u00b7 Put Back" : "\u00b7 Remove";
        chip.append(out ? checkIcon() : soft ? infoIcon() : alertIcon(), `${plainPlural(n, soft ? "Special Character" : "Hidden Character")}${out ? " Removed" : ""}`, verb);
        const kind = soft ? "special" : "hidden";
        const them = n === 1 ? `the ${kind} character` : `the ${n.toLocaleString("en-US")} ${kind} characters`;
        chip.title = out ? `Put ${them} back` : `Take ${them} out of the row`;
        chip.addEventListener("click", () => {
            changeMarks(it, () => {
                if (soft) it.softRemoved = !out;
                else it.hardRemoved = !out;
                if (!out) castOpen.delete(it.id);
            });
            refocus(it, tier);
        });
        return chip;
    };
    // The joiners spelling puts in words: never taken out, only shown.
    const wordChip = (it, n) => {
        const chip = document.createElement("button");
        chip.type = "button";
        chip.className = "hidden-chip word";
        chip.dataset.for = it.id;
        chip.dataset.tier = "word";
        const verb = document.createElement("span");
        verb.className = "hidden-chip-mode";
        verb.textContent = it.words ? "\u00b7 Hide" : "\u00b7 Show";
        chip.append(wedgeIcon(), n === 1 ? "1 Joiner in a Word" : `${n.toLocaleString("en-US")} Joiners in Words`, verb);
        chip.title = it.words ? "Hide the marks; the joiners stay in the row" : "Show where the joiners are";
        chip.addEventListener("click", () => {
            changeMarks(it, () => {
                it.words = !it.words;
                // Hidden, a joiner's entry closes with its mark.
                if (!it.words && castOpen.get(it.id)?.tell?.startsWith("w")) castOpen.delete(it.id);
            });
            refocus(it, "word");
        });
        return chip;
    };
    // Labels | Ticks, for the row's red and gray marks alike.
    const viewSwitch = (it) => {
        const seg = document.createElement("span");
        seg.className = "hidden-seg";
        seg.setAttribute("role", "group");
        seg.setAttribute("aria-label", "Draw marks as");
        for (const [mode, words] of [["labels", "Labels"], ["ticks", "Ticks"]]) {
            const b = document.createElement("button");
            b.type = "button";
            b.textContent = words;
            b.dataset.for = it.id;
            b.dataset.tier = mode;
            b.setAttribute("aria-pressed", String(marksMode(it) === mode));
            b.addEventListener("click", () => {
                if (marksMode(it) === mode) return;
                changeMarks(it, () => {
                    if (mode === "labels") it.marks = "labels";
                    else delete it.marks;
                });
                refocus(it, mode);
            });
            seg.append(b);
        }
        return seg;
    };
    // What a mark means, under the row: its cast entry, the Text page's own.
    const castPanel = (it) => {
        const tell = castOpen.get(it.id)?.tell;
        const cast = rowContents(it).cast;
        if (!tell || !Array.isArray(cast)) return null;
        const entry = cast.find((n) => Array.isArray(n) && treeExtra(n)?.name === tell);
        if (!entry) return null;
        const panel = document.createElement("div");
        panel.className = "history-cast pv-cast";
        paintDisplay([entry], panel);
        copyForms(panel);
        panel.firstElementChild?.append(closeButton(() => {
            castOpen.delete(it.id);
            renderHistory();
        }, null));
        return panel;
    };
    // A mark's label ignores the pointer (in Safari a label that takes it
    // breaks a drag), so a click is matched to a mark by where it landed, as
    // on the Text page, and only a plain click counts: one that ends a
    // drag-selection leaves the entry alone. A click on the open mark puts
    // its entry away.
    const markAt = (body, x, y) => {
        // A joiner whose wedge is hidden is not there to click, unless open.
        const hidden = body.classList.contains("words-hidden");
        // A tick takes no width: matched within 6px of where it stands.
        if (body.classList.contains("ticked")) return markNear(body, x, y, hidden ? ".hid:not(.word), .hid.word.open" : ".hid");
        // A spelling joiner keeps its tick in Labels, so it is matched the same way.
        const word = markNear(body, x, y, hidden ? ".hid.word.open" : ".hid.word");
        if (word) return word;
        for (const m of body.querySelectorAll(".hid[data-tell]")) {
            for (const r of m.getClientRects()) {
                if (r.width > 0 && x >= r.left && x <= r.right && y >= r.top && y <= r.bottom) return m;
            }
        }
        return null;
    };
    const wireMarks = (it, body) => {
        body.addEventListener("click", (event) => {
            const sel = window.getSelection();
            if (sel && !sel.isCollapsed) return;
            const mark = markAt(body, event.clientX, event.clientY);
            if (!mark) return;
            const run = Number(mark.dataset.run);
            if (castOpen.get(it.id)?.run === run) castOpen.delete(it.id);
            else castOpen.set(it.id, { tell: mark.dataset.tell, run });
            renderHistory();
        });
        body.addEventListener("mousemove", (event) => {
            body.classList.toggle("over-mark", Boolean(markAt(body, event.clientX, event.clientY)));
        });
        body.addEventListener("mouseleave", () => body.classList.remove("over-mark"));
    };
    // What a Text row draws: the whole contents once fetched to open, else
    // the opening it keeps. `display` and `cast` are there only when the
    // server marked something.
    const rowContents = (it) => expanded.get(it.id) ?? { text: it.snippet, display: it.display, cast: it.cast };
    const readDisplay = (json) => {
        if (!json) return undefined;
        try {
            const v = JSON.parse(json);
            return Array.isArray(v) ? v : undefined;
        } catch {
            return undefined;
        }
    };
    // The note on a cut row: how much the link holds in all.
    const fullSize = (it) => {
        if (!it.chars) return "More";
        const chars = `${plainPlural(it.chars, "character")} total`;
        return it.kind === "redirect" || !(it.lines > 1) ? chars : `${plainPlural(it.lines, "line")}, ${chars}`;
    };
    // Rows opened to their whole contents, this page view only: the id, and the
    // contents fetched for it, as fetchContents gives them (null until they
    // arrive, or if they cannot).
    const expanded = new Map();
    const toggleExpand = async (it) => {
        const refocus = () => document.querySelector(`.history-well[data-for="${it.id}"] .history-more`)?.focus();
        if (expanded.has(it.id)) {
            expanded.delete(it.id);
            renderHistory();
            refocus();
            return;
        }
        expanded.set(it.id, null);
        renderHistory();
        refocus();
        if (it.kind !== "text" || snippetComplete(it)) return;
        const full = await fetchContents(it);
        if (full != null && expanded.has(it.id)) {
            expanded.set(it.id, full);
            renderHistory();
            refocus();
        }
    };
    // Whether the row holds the whole of what the link holds.
    const snippetComplete = (it) => !!it.snippet && it.chars != null && [...it.snippet].length >= it.chars;
    // The whole contents from the server, with the tree the row draws them
    // by: `{ text, display, cast }`. The creator token goes along when the row
    // has one: it is what lets a limited link's creator read it back without
    // spending its use. Null when the server will not or cannot say.
    const fetchContents = async (it) => {
        if (!it.name) return null;
        try {
            const resp = await fetch(`${API_BASE}/api/v0/links/${encodeURIComponent(it.name)}?display=true`, {
                headers: it.token ? { Authorization: `Bearer ${it.token}` } : {},
            });
            if (!resp.ok) return null;
            const data = await resp.json();
            const text = data.content ?? data.target;
            return typeof text === "string" ? { text, display: data.display, cast: data.cast } : null;
        } catch {
            return null;
        }
    };
    // Copy what the link holds: from the row when it has all of it, else from
    // the server. A row in Removed copies it without its hidden characters.
    // The clipboard write starts inside the click, with the text to follow,
    // since Safari refuses a write begun after the fetch returns.
    // Resolves to whether it was copied.
    const copyContents = async (it) => {
        const plain = (c) => (dropFor(it) && Array.isArray(c.display) ? treeText(c.display, dropFor(it)) : c.text);
        const full = expanded.get(it.id);
        if (full) return copyToClipboard(plain(full));
        if (snippetComplete(it)) return copyToClipboard(plain(rowContents(it)));
        if (typeof ClipboardItem === "function") {
            const blob = fetchContents(it).then((c) => {
                if (c == null) throw new Error("contents unavailable");
                return new Blob([plain(c)], { type: "text/plain" });
            });
            try {
                await navigator.clipboard.write([new ClipboardItem({ "text/plain": blob })]);
                return true;
            } catch {
                return false;
            }
        }
        const c = await fetchContents(it);
        return c != null && copyToClipboard(plain(c));
    };
    // After the rows are drawn: place the hidden characters' marks, and mark a row cut short (fade, note) when its contents run
    // past the ten lines or past what this device kept.
    const fitWells = () => {
        for (const well of document.querySelectorAll(".history-well:not(.covered):not(.none)")) {
            const body = well.querySelector(".history-well-body");
            const more = well.querySelector(".history-more");
            if (!body || !more) continue;
            const it = allRows().find((e) => e.id === well.dataset.for);
            // A pinned row has the whole of it here.
            const held = it?.pin ? Infinity : SNIPPET_MAX;
            const open = well.classList.contains("open");
            const marks = beside.get(body);
            if (marks?.length) placeMarks(body, marks);
            if (body.classList.contains("ticked")) fitCounts(body);
            const cut = !open && (body.scrollHeight > body.clientHeight + 1 || (it?.chars ?? 0) > held);
            body.classList.toggle("cut", cut);
            more.hidden = !(cut || open);
            if (open && it && it.kind === "redirect" && (it.chars ?? 0) > held) {
                more.lastChild.textContent = `Show Less \u00b7 the first ${SNIPPET_MAX.toLocaleString("en-US")} characters`;
            }
        }
    };
    // The link without its scheme, as it can be typed or pasted (Copy
    // still copies it whole). The host comes from the link itself, so a server
    // with its own domain shows that.
    const linkLine = (url) => {
        const line = document.createElement("code");
        line.className = "history-link";
        // An em dash first: the link is the source of the quote above it.
        const dash = document.createElement("span");
        dash.className = "history-link-dash";
        dash.setAttribute("aria-hidden", "true");
        dash.textContent = "\u2014";
        line.append(dash);
        const m = url.match(/^[a-z][a-z0-9+.-]*:\/\/([^/]+)\/([^#]*)/i);
        if (!m) { line.append(url); return line; }
        const host = document.createElement("span");
        host.className = "history-link-host";
        host.textContent = `${m[1]}/`;
        const name = document.createElement("span");
        name.className = "history-link-name";
        name.append(nameSpans(m[2]));
        line.append(host, name);
        return line;
    };
    // The header's button conceals every row that holds something; once nothing
    // shows, it reveals the public ones, which puts every row back as it
    // started. With nothing to do either way it steps aside (kept in the layout, so the head
    // holds still).
    const syncHideAll = (rows) => {
        const btn = document.getElementById("history-hide");
        if (!btn) return;
        const withContents = rows.filter((it) => !it.tombstone && it.snippet);
        const anyShown = withContents.some((it) => !isCovered(it));
        const anyChanged = withContents.some((it) => it.cover !== undefined);
        btn.textContent = anyShown ? "Conceal All" : "Reveal Public";
        btn.title = anyShown ? "Conceal the contents of every link" : "Reveal the contents of public links";
        btn.dataset.action = anyShown ? "hide" : "public";
        btn.hidden = false;
        btn.classList.toggle("idle", !anyShown && !anyChanged);
        btn.disabled = !anyShown && !anyChanged;
    };
    const hideAllOrShowPublic = () => {
        const hide = document.getElementById("history-hide")?.dataset.action === "hide";
        for (const it of allRows()) {
            if (it.tombstone || !it.snippet) continue;
            setCover(it, hide ? true : isPrivate(it));
        }
        renderHistory();
    };

    const renderHistory = () => {
        dropExpiredSnippets();
        persistNow();
        // "cleared" certificates are bookkeeping for the cross-tab merge — never shown.
        const made = memHistory.filter((it) => it.tombstone !== "cleared");
        const shown = [...made, ...pinned].sort((x, y) => (y.created ?? 0) - (x.created ?? 0));
        const n = shown.length;
        const warning = document.getElementById("storage-warning-history");
        if (warning) warning.hidden = !(warnArmed && !persistEnabled && made.length > 0);

        const listEl = document.getElementById("history-list");
        if (!listEl) return;
        // The save-on-this-device switch beside the heading: a HIG switch, which
        // shows its state by color and knob, so the title never grows a suffix.
        const hp = document.getElementById("history-persist");
        if (hp) {
            if (!hp.querySelector(".storage-switch")) {
                const sw = document.createElement("span");
                sw.className = "storage-switch";
                sw.setAttribute("aria-hidden", "true");
                hp.replaceChildren(sw);
                hp.setAttribute("role", "switch");
                hp.setAttribute("aria-label", "Save history on this device");
            }
            hp.classList.toggle("on", persistEnabled);
            hp.setAttribute("aria-checked", persistEnabled ? "true" : "false");
            hp.hidden = false;
        }

        closeMenu();
        listEl.replaceChildren();
        // Hand the reserved height its real number, so the space held open since the
        // first paint matches what is about to fill it. Both live on the root element
        // (see PRE_PAINT_JS in views.rs).
        const root = document.documentElement;
        root.style.setProperty("--history-rows", String(n));
        root.style.setProperty("--history-live", String(shown.filter((it) => !it.tombstone).length));
        root.style.setProperty("--history-extra", String(shown.reduce((sum, it) => sum + knownExtraPx(it), 0)));
        root.classList.toggle("has-history", n > 0);
        if (n === 0) return;
        for (const it of shown) {
            if (it.tombstone) {
                // A marker where a removed entry was. A just-forgotten live link keeps its
                // name + token for a short grace window so it can still be Deleted from the
                // server (an out for a mis-click); after that the purge strips them.
                const li = document.createElement("li");
                li.className = "history-item history-tomb";
                const msg = document.createElement("span");
                msg.className = "history-tomb-msg";
                msg.textContent = tombMessage(it);
                li.append(msg);
                if (it.tombstone === "forgotten" && it.until && it.name && it.token) {
                    const del = document.createElement("button");
                    del.className = "history-tomb-delete";
                    del.type = "button";
                    del.dataset.until = String(it.until);
                    del.textContent = graceLabel(it.until);
                    del.title = "Also delete it from the server — the link stops working for everyone.";
                    del.addEventListener("click", () => deleteForgotten(it, li));
                    li.append(del);
                }
                const clear = document.createElement("button");
                clear.className = "history-tomb-clear";
                clear.type = "button";
                clear.append(crossIcon());
                clear.title = "Clear";
                clear.setAttribute("aria-label", "Clear This Line");
                clear.addEventListener("click", () => clearTombstone(it));
                li.append(clear);
                listEl.append(li);
                continue;
            }

            const li = document.createElement("li");
            li.className = "history-item live";
            if (isExpired(it)) li.classList.add("expired");
            if (it.id === freshId) { li.classList.add("fresh"); freshId = null; }
            const rowName = it.url.split("#")[0].split("/").pop();

            // How long it has, led by a single-use flame or a use limit. The kind
            // needs no word: the bubble's mark and color carry it. The flame stays
            // while the row is covered, so it is always found in the same place.
            const meta = document.createElement("small");
            meta.className = "history-meta";
            if (it.pin) {
                // Its mark says that it is pinned; this says since when.
                const since = document.createElement("span");
                const day = new Date(it.created).toLocaleDateString("en-US", { month: "short", day: "numeric" });
                since.textContent = day;
                since.title = `Pinned ${day}. A readable copy in this browser; the link itself is used.`;
                meta.append(since);
            } else if (it.uses === 1) {
                const once = document.createElement("span");
                once.className = "history-once";
                const word = document.createElement("span");
                word.className = "visually-hidden";
                word.textContent = "One-Time";
                once.append(flameIcon(), word);
                once.title = "Works once";
                meta.append(once);
            } else if (it.uses > 1) {
                const uses = document.createElement("span");
                uses.className = "history-uses";
                uses.textContent = plainPlural(it.uses, "use");
                meta.append(uses);
            }
            // A Text row's hidden characters, counted in what it holds: a
            // line per tier, red and gray, each taking its kind out; the
            // joiners in words; and Labels | Ticks.
            const drawn = it.kind === "text" && !it.pin && it.snippet && !isCovered(it) && !isExpired(it) ? rowContents(it).display : null;
            const marks = Array.isArray(drawn) ? markCount(drawn) : 0;
            const softMarks = Array.isArray(drawn) ? markCount(drawn, true) : 0;
            const joiners = Array.isArray(drawn) ? wordCount(drawn) : 0;
            const hidden = document.createElement("small");
            hidden.className = "history-meta";
            if (marks || softMarks || joiners) {
                const tiers = document.createElement("span");
                tiers.className = "hidden-tiers";
                if (marks) tiers.append(tierChip(it, "hard", marks));
                if (softMarks) tiers.append(tierChip(it, "soft", softMarks));
                if (joiners) tiers.append(wordChip(it, joiners));
                if (marks || softMarks) tiers.append(viewSwitch(it));
                hidden.append(tiers);
            }
            const span = document.createElement("span");
            span.className = "countdown";
            span.dataset.compact = "1";
            span.dataset.expires = it.expires ?? "";
            if (it.created) span.dataset.created = String(it.created);
            if (!it.pin) {
                updateCountdown(span);
                meta.append(span);
            }

            // The link signs the bubble, with its own Copy right after it; the
            // sheets turn into a green check once it is copied. Copy is a real link
            // to the URL, so right-click offers Copy Link; a left click copies.
            //
            // Its label names the link it acts on, title-cased like the visible
            // labels but leaving the name's own alternating case alone. The symbol
            // is identical down the list, so "Copy Link" by itself would give four
            // links one name and four destinations -- indistinguishable to a screen
            // reader reading the page's links on their own.
            const sign = document.createElement("div");
            sign.className = "history-sign";
            const copy = document.createElement("a");
            copy.className = "history-copy";
            copy.href = it.url;
            copy.append(copyIcon(), copiedIcon());
            copy.setAttribute("aria-label", `Copy Link ${rowName}`);
            copy.title = "Copy Link";
            copy.addEventListener("click", (event) => {
                event.preventDefault();
                copyToClipboard(it.url, copy);
            });
            // A pinned one's link is used, so there is nothing to pass on.
            sign.append(linkLine(it.url), ...(it.pin ? [] : [copy]), meta);
            const well = contentsWell(it, rowName);
            well.append(dotsButton(li, it, rowName));

            // Spelling joiners alone get no chip, but their entries still open.
            const cast = Array.isArray(drawn) ? castPanel(it) : null;
            const retry = uploadRetry(it);
            li.append(well, ...(retry ? [retry] : []), ...(cast ? [cast] : []), sign, ...(hidden.hasChildNodes() ? [hidden] : []));
            listEl.append(li);
        }
        fitWells();
        syncHideAll(shown);
        syncClearMenu();
    };

    // --- menus: a row's dots, and the composer's settings ---
    // One menu is open at a time. It lives in the bubble it belongs to, so it
    // scrolls with it.
    let openedMenu = null; // { menu, opener }
    const closeMenu = (refocus = false) => {
        if (!openedMenu) return;
        const { menu, opener } = openedMenu;
        openedMenu = null;
        opener.setAttribute("aria-expanded", "false");
        if (refocus) opener.focus({ preventScroll: true });
        menu.classList.add("closing");
        setTimeout(() => menu.remove(), 140); // app.css menu-close, 0.13s
    };
    // One highlight, which is the focus: the mouse and the arrow keys move the same
    // one, and it leaves with the mouse. The keys start from `current`, the item
    // that is set, when nothing is highlighted yet.
    const wireMenu = (menu, items, current = -1) => {
        menu.addEventListener("pointermove", (event) => {
            const item = items.find((i) => i.contains(event.target));
            if (event.pointerType === "mouse" && item && item !== document.activeElement) item.focus({ preventScroll: true });
        });
        menu.addEventListener("pointerleave", (event) => {
            if (event.pointerType === "mouse" && openedMenu?.menu === menu) menu.focus({ preventScroll: true });
        });
        menu.addEventListener("keydown", (event) => {
            const focused = items.indexOf(document.activeElement);
            const at = focused >= 0 ? focused : current;
            if (event.key === "ArrowDown") items[(at + 1) % items.length].focus();
            else if (event.key === "ArrowUp") items.at(at > 0 ? at - 1 : -1).focus();
            else if (event.key === "Home") items[0].focus();
            else if (event.key === "End") items.at(-1).focus();
            else if (event.key === "Escape" || event.key === "Tab") closeMenu(true);
            else return;
            event.preventDefault();
            event.stopPropagation();
        });
    };
    const menuItem = (tag, text, onClick) => {
        const item = document.createElement(tag);
        if (tag === "button") item.type = "button";
        item.setAttribute("role", "menuitem");
        item.tabIndex = -1;
        item.textContent = text;
        item.addEventListener("click", onClick);
        return item;
    };
    // A row's dots: everything but Copy Link, in words. Redrawing the list takes
    // the menu away.
    const openMenu = (li, it, dots) => {
        closeMenu();
        const menu = document.createElement("div");
        menu.className = "history-menu";
        menu.tabIndex = -1;
        menu.setAttribute("role", "menu");
        menu.setAttribute("aria-label", dots.getAttribute("aria-label"));
        if (it.snippet && it.kind !== "file" && !isCovered(it)) {
            // It says how the copy went in place, then closes.
            const copy = menuItem("button", "Copy Contents", async () => {
                copy.textContent = (await copyContents(it)) ? "Copied" : "Could Not Copy";
                setTimeout(() => { if (openedMenu?.menu === menu) closeMenu(true); }, 700);
            });
            menu.append(copy);
        }
        if (it.snippet) {
            menu.append(menuItem("button", isCovered(it) ? "Reveal Contents" : "Conceal Contents", () => {
                closeMenu();
                toggleCover(it);
            }));
        }
        // A real link, so right-click and a middle click work as on any other.
        const show = menuItem("a", it.pin ? "Open" : "Preview", () => closeMenu(true));
        show.href = it.url;
        show.target = "_blank";
        show.rel = "noopener noreferrer";
        const remove = menuItem("button", it.pin ? "Unpin\u2026" : "Remove\u2026", () => {
            closeMenu();
            openConfirm(li, it);
        });
        remove.classList.add("remove");
        menu.append(show, document.createElement("hr"), remove);

        wireMenu(menu, [...menu.querySelectorAll("[role=menuitem]")]);
        dots.closest(".history-well").append(menu);
        dots.setAttribute("aria-expanded", "true");
        openedMenu = { menu, opener: dots };
        // Toward the room there is. The offset sizes ignore the opening motion.
        const at = dots.getBoundingClientRect();
        const width = document.documentElement.clientWidth;
        menu.classList.toggle("right", at.left + menu.offsetWidth > width - 10);
        menu.classList.toggle("up", at.bottom + menu.offsetHeight + 10 > innerHeight && at.top > menu.offsetHeight + 10);
        menu.focus({ preventScroll: true });
    };
    const dotsButton = (li, it, rowName) => {
        const dots = document.createElement("button");
        dots.type = "button";
        dots.className = "history-dots";
        dots.append(dotsIcon());
        dots.setAttribute("aria-label", `More for ${rowName}`);
        dots.setAttribute("aria-haspopup", "menu");
        dots.setAttribute("aria-expanded", "false");
        dots.addEventListener("click", () => {
            if (openedMenu?.opener === dots) closeMenu(true);
            else openMenu(li, it, dots);
        });
        return dots;
    };
    document.addEventListener("click", (event) => {
        if (openedMenu && !event.target.closest("[role=menu], [aria-haspopup=menu]")) closeMenu();
    });

    // --- the window's right edge: drag it to widen the front page ---
    // Nothing is drawn for it: the edge itself is the handle, found by the
    // resize cursor it shows.
    // The window is centered, so it grows from the middle: the edge follows the
    // pointer and the left edge moves out to match. Keys work the same on the
    // focused grip; a double-click, or Home, puts the default width back. Phones
    // keep the full-width sheet, and app.css hides the grip there.
    const setupWindowGrip = () => {
        const win = document.querySelector(".app-window");
        if (!win) return;
        const grip = document.createElement("div");
        grip.className = "window-grip";
        grip.tabIndex = 0;
        grip.setAttribute("role", "separator");
        grip.setAttribute("aria-orientation", "vertical");
        grip.setAttribute("aria-label", "Window Width");
        grip.setAttribute("aria-valuemin", String(WIDTH_MIN));
        grip.setAttribute("aria-valuemax", String(WIDTH_MAX));
        grip.title = "Drag to widen the window; double-click to reset";
        const sync = () => grip.setAttribute("aria-valuenow", String(windowWidth ?? WIDTH_MIN));
        const set = (w) => {
            windowWidth = w && w > WIDTH_MIN ? clampWidth(w) : null;
            applyWindowWidth();
            sync();
        };
        let startX = 0;
        let startW = 0;
        grip.addEventListener("pointerdown", (event) => {
            if (event.button !== 0) return;
            event.preventDefault();
            startX = event.clientX;
            startW = win.getBoundingClientRect().width;
            grip.setPointerCapture(event.pointerId);
            grip.classList.add("dragging");
        });
        grip.addEventListener("pointermove", (event) => {
            if (!grip.hasPointerCapture(event.pointerId)) return;
            set(startW + 2 * (event.clientX - startX));
        });
        const end = (event) => {
            if (!grip.hasPointerCapture(event.pointerId)) return;
            grip.releasePointerCapture(event.pointerId);
            grip.classList.remove("dragging");
            persistWidth();
        };
        grip.addEventListener("pointerup", end);
        grip.addEventListener("pointercancel", end);
        grip.addEventListener("dblclick", () => { set(null); persistWidth(); });
        grip.addEventListener("keydown", (event) => {
            const now = windowWidth ?? WIDTH_MIN;
            const step = event.shiftKey ? 80 : 20;
            let next;
            if (event.key === "ArrowRight") next = now + step;
            else if (event.key === "ArrowLeft") next = now - step;
            else if (event.key === "Home") next = WIDTH_MIN;
            else if (event.key === "End") next = WIDTH_MAX;
            else return;
            event.preventDefault();
            set(next);
            persistWidth();
        });
        sync();
        win.append(grip);
    };

    // --- "Clear…" fold: the two destructive actions stay hidden until asked for ---
    let clearMenuOpen = false;
    const syncClearMenu = () => {
        const opener = document.getElementById("history-clear-open");
        const expired = document.getElementById("history-clear-expired");
        const all = document.getElementById("history-clear");
        // What is pinned stays until it is unpinned, so this is about the other rows.
        if (opener) opener.hidden = clearMenuOpen || !memHistory.some((it) => it.tombstone !== "cleared");
        // Both options always show while open; Expired goes inert (not hidden)
        // when nothing has expired, so the pair keeps its shape.
        if (expired) {
            expired.hidden = !clearMenuOpen;
            expired.disabled = !memHistory.some(isExpired);
        }
        if (all) all.hidden = !clearMenuOpen;
    };
    const setClearMenu = (open) => {
        clearMenuOpen = open;
        syncClearMenu();
    };

    // --- per-item removal: the answers under the row's link, then break-on-server or forget ---
    // `refocus` hands focus back to the dots whose menu asked (its Cancel was
    // used); answers closed because another row's opened leave focus alone.
    const closeConfirm = (li, refocus = false) => {
        li.classList.remove("confirming");
        li.querySelector(".history-confirm")?.remove();
        if (refocus) li.querySelector(".history-dots")?.focus();
    };
    // The message under a tombstone, by kind — it also tells the user where the link now
    // stands on the server.
    const tombMessage = (it) => {
        switch (it.tombstone) {
            case "deleted": return "Deleted. The link no longer works.";
            case "gone": return "Removed. It had expired.";
            case "forgotten": return "Removed. The link still works.";
            default: return "Removed";
        }
    };
    // Label for a grace-window Delete button: the action plus the seconds left to use it.
    const graceLabel = (until) => `Delete · ${Math.max(1, Math.ceil((until - Date.now()) / 1000))}s`;
    // Pull in other tabs' changes, then locate an entry by its stable id (the passed `it`
    // may be a stale reference from a previous render). Returns the index, or -1.
    const findEntry = (it) => {
        if (persistEnabled) memHistory = mergeHistories(memHistory, readStored());
        const i = memHistory.findIndex((e) => e.id === it.id);
        // A cleared entry is gone: what is left under its id is only the death-certificate
        // other tabs still have to adopt. Writing over it would put the row back on screen
        // — which is exactly what a stale result panel's Delete used to do, so the row could
        // be cleared, resurrected, cleared again, forever.
        return i !== -1 && memHistory[i].tombstone === "cleared" ? -1 : i;
    };
    // Replace the entry in place with a tombstone, purging its url / name / token but keeping
    // the id (so the removal merges across tabs) and created (for ordering).
    const tombstone = (it, kind) => {
        const i = findEntry(it);
        if (i === -1) return;
        memHistory[i] = { id: memHistory[i].id, created: memHistory[i].created, tombstone: kind };
        persistNow();
        renderHistory();
    };
    const clearTombstone = (it) => {
        const i = findEntry(it);
        if (i === -1) return;
        // Leave a death-certificate rather than dropping the row, so the removal sticks
        // across tabs instead of being resurrected by another tab's stale copy.
        memHistory[i] = clearedMarker(memHistory[i]);
        persistNow();
        clearResultFor([memHistory[i].id]);
        renderHistory();
    };
    // Forgetting removes the entry from this device at once. If the link is still live we
    // keep its name + token for FORGET_GRACE_MS so a mis-click can still Delete it from the
    // server, then purge them; an already-expired link has nothing on the server to keep.
    const FORGET_GRACE_MS = 15000;
    const forgetLink = (it) => {
        const i = findEntry(it);
        if (i === -1) return;
        const cur = memHistory[i];
        if (isExpired(cur)) {
            memHistory[i] = { id: cur.id, created: cur.created, tombstone: "gone" };
        } else if (cur.token && cur.name) {
            memHistory[i] = { id: cur.id, created: cur.created, tombstone: "forgotten", name: cur.name, token: cur.token, until: Date.now() + FORGET_GRACE_MS };
            tickForgetGrace();
        } else {
            memHistory[i] = { id: cur.id, created: cur.created, tombstone: "forgotten" };
        }
        persistNow();
        renderHistory();
    };
    // Drive the forget grace windows: each second, refresh the countdown shown on the grace
    // Delete buttons; when one lapses, strip its name/token (re-rendering so the button
    // goes), and stop ticking once none remain. Also covers graces restored from storage.
    let forgetGraceTimer = null;
    const tickForgetGrace = () => {
        if (forgetGraceTimer) { clearTimeout(forgetGraceTimer); forgetGraceTimer = null; }
        const now = Date.now();
        let purged = false;
        let active = false;
        for (const it of memHistory) {
            if (!it.until) continue;
            if (it.until <= now) { delete it.name; delete it.token; delete it.until; purged = true; }
            else active = true;
        }
        if (purged) { persistNow(); renderHistory(); }
        for (const btn of document.querySelectorAll(".history-tomb-delete[data-until]")) {
            btn.textContent = graceLabel(Number(btn.dataset.until));
        }
        if (active) forgetGraceTimer = setTimeout(tickForgetGrace, 1000);
    };

    // While the server is contacted, swap the menu to a spinner; on failure offer
    // a retry (the entry is left intact so the token survives for another try).
    const showConfirmBusy = (li, msg) => {
        const overlay = li.querySelector(".history-confirm");
        if (!overlay) return;
        const spin = document.createElement("span");
        spin.className = "history-spinner";
        const label = document.createElement("span");
        label.className = "history-confirm-label";
        label.textContent = msg;
        overlay.replaceChildren(spin, label);
    };
    const showConfirmError = (li, it) => {
        const overlay = li.querySelector(".history-confirm");
        if (!overlay) return;
        const label = document.createElement("span");
        label.className = "history-confirm-label error";
        label.textContent = "Server didn't respond.";
        const retry = document.createElement("button");
        retry.type = "button";
        retry.className = "history-confirm-server";
        retry.textContent = "Try Again";
        retry.addEventListener("click", () => deleteFromServer(it, li));
        const actions = document.createElement("div");
        actions.className = "history-confirm-actions";
        actions.append(retry, cancelButton(li));
        overlay.replaceChildren(label, actions);
    };
    // Take the hero's Delete away and shut its prompt. Called once a link is withdrawn:
    // the only thing left for that button to do is ask the server to delete a link that
    // is already gone.
    const dropPanelDelete = () => {
        const del = document.getElementById("delete-result");
        if (del) { del.hidden = true; del.onclick = null; }
        // Close an unanswered prompt (its Cancel is still there) — it now asks about a
        // link that is already gone. A prompt already answered is left alone: the hero's
        // own Delete writes its outcome into this same box just after this runs.
        const box = document.getElementById("result-confirm");
        if (box && (!box.firstChild || box.querySelector(".cancel"))) {
            box.hidden = true;
            box.replaceChildren();
        }
    };
    // The hero shows exactly one link. When that link is withdrawn — from its own
    // Delete, from a history row, or from a forget-grace window — the hero has to say
    // so, and keep saying so. `withdrawn` is the sticky record of that: set once here,
    // never cleared, and read by updateCountdown, which owns `.expired` on the clock.
    // Matched by name off a dataset stamped when the result was rendered, rather than
    // by reading the displayed text, so it does not depend on how the URL is drawn.
    const markPanelWithdrawn = (name) => {
        const panel = document.getElementById("link-panel");
        if (!panel || !name || panel.dataset.name !== name) return;
        panel.classList.add("withdrawn", "expired");
        const copyBtn = panel.querySelector(".result-copy");
        copyBtn?.classList.add("disabled");
        copyBtn?.removeAttribute("href");
        // It has no time left to count, whatever its clock says.
        document.getElementById("link-expiry")?.replaceChildren("Deleted");
        dropPanelDelete();
    };
    // Clearing a history row also clears the hero, when the hero is showing that same
    // link: the row was the last record of it, and a hero left standing over a record
    // that no longer exists is a dead end — it kept offering Delete, and taking it wrote
    // the row back into the list. Matched by the entry id stamped when the result was
    // rendered, since a tombstone has already given up its name and url. The panel goes
    // back to its pre-create state, so the next link fills a clean one.
    const clearResultFor = (ids) => {
        const panel = document.getElementById("link-panel");
        const id = panel?.dataset.entry;
        if (!panel || !id || !ids.includes(id)) return;
        panel.hidden = true;
        panel.classList.remove("withdrawn", "expired");
        delete panel.dataset.entry;
        delete panel.dataset.name;
        formBack();
        dropPanelDelete();
        const box = document.getElementById("result-confirm");
        if (box) { box.hidden = true; box.replaceChildren(); }
    };
    // Best-effort DELETE on the server; true if the link is gone (204) or already gone
    // (404, expired/reaped). Shared by the confirm-menu Delete and the tombstone out.
    const serverDelete = async (name, token) => {
        try {
            const resp = await fetch(`${API_BASE}/api/v0/links/${encodeURIComponent(name)}`, {
                method: "DELETE",
                headers: { Authorization: `Bearer ${token}` },
            });
            const gone = resp.ok || resp.status === 404;
            // Marked here rather than at each call site, so no delete path added later
            // can forget to: every one of them comes through this function.
            if (gone) {
                stopUpload(name);
                markPanelWithdrawn(name);
            }
            return gone;
        } catch {
            return false;
        }
    };
    const deleteFromServer = async (it, li) => {
        if (!it.token || !it.name) { tombstone(it, "broken"); return; }
        showConfirmBusy(li, "Deleting link…");
        if (await serverDelete(it.name, it.token)) tombstone(it, "deleted");
        else showConfirmError(li, it);
    };
    // The grace-window out: delete a just-forgotten (still-live) link from the server.
    const deleteForgotten = async (it, li) => {
        if (!it.token || !it.name) return;
        const msgEl = li.querySelector(".history-tomb-msg");
        if (msgEl) msgEl.textContent = "Deleting from the server…";
        li.querySelector(".history-tomb-delete")?.remove();
        if (await serverDelete(it.name, it.token)) tombstone(it, "deleted");
        else renderHistory(); // restore the row; Delete reappears if still within grace
    };
    // Cancel (✕) takes the answers away again.
    const cancelButton = (li) => {
        const cancel = document.createElement("button");
        cancel.type = "button";
        cancel.className = "history-confirm-cancel";
        cancel.textContent = "✕";
        cancel.title = "Cancel";
        cancel.setAttribute("aria-label", "Cancel");
        cancel.addEventListener("click", () => closeConfirm(li, true));
        return cancel;
    };
    const openConfirm = (li, it) => {
        for (const el of document.querySelectorAll(".history-item.confirming")) closeConfirm(el);
        li.classList.add("confirming");

        // The pills say what is asked, so no question is written out.
        const overlay = document.createElement("div");
        overlay.className = "history-confirm";
        const actions = document.createElement("div");
        actions.className = "history-confirm-actions";
        if (it.pin) {
            const gone = document.createElement("button");
            gone.type = "button";
            gone.className = "history-confirm-server";
            gone.textContent = "Unpin and Delete";
            gone.title = "Deletes the copy in this browser. Nobody else has one to give you.";
            gone.addEventListener("click", () => unpin(it));
            actions.append(gone, cancelButton(li));
            overlay.append(actions);
            li.append(overlay);
            gone.focus();
            return;
        }
        // An expired link is already gone server-side, which changes both buttons below.
        const expired = isExpired(it);

        // Forget first; Delete Link (destructive) second.
        const forget = document.createElement("button");
        forget.type = "button";
        forget.className = "history-confirm-forget";
        forget.textContent = "Forget Link";
        forget.title = expired
            ? "Removes the record from this device — the link has already expired."
            : "Removes it from this device only — the link keeps working.";
        forget.addEventListener("click", () => forgetLink(it));
        actions.append(forget);
        // Server break needs the creation token; offer it only when we have one.
        if (it.token && it.name) {
            const server = document.createElement("button");
            server.type = "button";
            server.className = "history-confirm-server";
            server.textContent = "Delete Link";
            if (expired) {
                // An expired link is already erased from the server — nothing to delete,
                // so only forgetting the local record remains.
                server.disabled = true;
                server.title = "Already gone — an expired link is erased from the server.";
            } else {
                server.title = "Deletes it from the server — the link stops working for everyone.";
                server.addEventListener("click", () => deleteFromServer(it, li));
            }
            actions.append(server);
        }

        actions.append(cancelButton(li));

        overlay.append(actions);
        li.append(overlay);
        forget.focus();
    };

    // --- hidden characters in the create form ---
    // The field holds plain text, so the marks are drawn over it: a copy of the
    // text laid out by the field's own metrics, transparent, with a tick (a
    // thin bar under a wedge) where each run of hidden characters sits. The
    // marks follow the caret, never the pointer: with the caret beside a run,
    // a flag over it names the run, its bar pulls up into its wedge, clear of
    // the caret, and its entry opens under the field; a selection opens every
    // entry inside it. The pointer only peeks. The caret is always the
    // field's own. Safari draws it a character off beside a hidden character
    // (a WebKit bug); a caret drawn by the page would trade that for trouble
    // with input methods, the phone's loupe and system caret settings.
    const COPY_PROPS = ["fontFamily", "fontSize", "fontWeight", "fontStyle", "fontStretch", "letterSpacing", "wordSpacing",
        "lineHeight", "paddingTop", "paddingLeft", "paddingBottom", "borderTopWidth", "borderRightWidth", "borderBottomWidth",
        "borderLeftWidth", "borderStyle", "boxSizing", "whiteSpace", "overflowWrap", "wordBreak", "textAlign", "textIndent",
        "direction", "tabSize", "alignContent", "borderRadius"];
    // The text without one tier of its hidden characters: with `soft`, the
    // no-break spaces (a plain space each) and soft hyphens; else the rest.
    // A joiner where spelling puts it stays either way.
    const withoutHidden = (text, soft, address) => {
        const drop = new Set(scanHidden(text, address).filter((m) => !m.word && m.soft === soft).map((m) => m.at));
        let out = "";
        let at = 0;
        for (const ch of text) {
            if (!drop.has(at)) out += ch;
            else if (ch === "\u2028" || ch === "\u2029") out += "\n";
            else if (soft && ch !== "\u00ad") out += " ";
            at += ch.length;
        }
        return out;
    };
    const el = (tag, cls, ...kids) => {
        const e = document.createElement(tag);
        if (cls) e.className = cls;
        e.append(...kids);
        return e;
    };
    // One way to write a hidden character in an entry, as a button that
    // copies it: the one this kind of link stores in the mark's reverse red.
    // The caption's three words share one cell, so the button keeps its
    // width whichever shows.
    const formButton = (text, where, bad) => {
        const cap = el("small", "", el("span", "now", where), el("span", "", "Copied"), el("span", "", "Copy Failed"));
        const b = el("button", "form", el("code", bad ? "bad" : "", text), cap);
        b.type = "button";
        b.title = `Copy ${text}`;
        b.addEventListener("click", async () => {
            let ok = true;
            try { await navigator.clipboard.writeText(text); } catch { ok = false; }
            const [w, done, failed] = cap.children;
            for (const c of cap.children) c.classList.toggle("now", c === (ok ? done : failed));
            b.classList.toggle("copied", ok);
            setTimeout(() => {
                for (const c of cap.children) c.classList.toggle("now", c === w);
                b.classList.remove("copied");
            }, 1300);
        });
        return b;
    };
    // An open entry's close button. A press keeps the focus where it was (the
    // field keeps its caret); one from the keyboard hands it to `back`, since
    // the button goes with its entry.
    const closeButton = (close, back) => {
        const b = el("button", "entry-close",
            icon(14, "0 0 14 14", [["path", { ...round, d: "M3.8 3.8l6.4 6.4M10.2 3.8l-6.4 6.4", "stroke-width": "1.6" }]]));
        b.type = "button";
        b.title = "Close";
        b.setAttribute("aria-label", "Close");
        b.addEventListener("pointerdown", (event) => event.preventDefault());
        b.addEventListener("click", () => {
            const had = document.activeElement === b;
            close();
            if (had) back?.focus({ preventScroll: true });
        });
        return b;
    };
    // The server writes an entry's forms as plain text, to select without
    // the script; each becomes a button here.
    const copyForms = (root) => {
        for (const f of root.querySelectorAll("span.form")) {
            const code = f.querySelector("code");
            if (code) f.replaceWith(formButton(code.textContent, f.querySelector("small")?.textContent ?? "", code.classList.contains("bad")));
        }
    };
    // An address in the parts the preview gives a color each (views.rs
    // url_line_parts), as `[ink, from, to]`. Values have the text's own color and
    // are left out. The host is one part: where its domain begins takes the
    // public list of endings (co.uk), which only the server has.
    const addressInks = (text) => {
        const inks = [];
        const t = text.trim();
        let at = text.indexOf(t);
        const ink = (name, part) => {
            if (name && part) inks.push([name, at, at + part.length]);
            at += part.length;
        };
        // Escapes are encoding noise wherever they stand.
        const read = (name, part) => {
            for (const s of part.split(/((?:%[0-9a-f]{2})+)/i)) ink(s.startsWith("%") && s.length > 2 ? "dim" : name, s);
        };
        const pair = (part) => {
            const eq = part.indexOf("=");
            read("key", eq < 0 ? part : part.slice(0, eq));
            if (eq < 0) return;
            ink("dim", "=");
            read("", part.slice(eq + 1));
        };
        const pairs = (part) => {
            for (const s of part.split(/([&;])/)) (s === "&" || s === ";" ? ink("dim", s) : pair(s));
        };
        const [, scheme = "", slashes = "", rest] = hasScheme(t) ? /^([^:]*)(:[/\\]*)([^]*)$/.exec(t) : [t, "", "", t];
        const web = !scheme || /^https?$/i.test(scheme);
        ink(/^http$/i.test(scheme) ? "bad" : "dim", scheme);
        ink("dim", slashes);
        const [, body, query, fragment] = /^([^?#]*)(\?[^#]*)?(#[^]*)?$/.exec(rest);
        if (web) {
            const [, authority, path] = /^([^/\\]*)([^]*)$/.exec(body);
            const [, user, host, port] = /^(.*@)?(.*?)(:\d*)?$/.exec(authority);
            ink("bad", user ?? "");
            ink("host", host);
            if (port) { ink("dim", ":"); ink("port", port.slice(1)); }
            for (const s of path.split(/([/\\])/)) (/^[/\\]$/.test(s) ? ink("dim", s) : read("path", s));
        } else {
            const [, to, more] = /^([^;]*)(;[^]*)?$/.exec(body);
            for (const s of to.split(/([@,])/)) (s === "@" || s === "," ? ink("dim", s) : read("frag", s));
            if (more) pairs(more);
        }
        if (query) { ink("dim", "?"); pairs(query.slice(1)); }
        if (fragment) {
            ink("dim", "#");
            if (fragment.includes("=")) pairs(fragment.slice(1));
            else read("frag", fragment.slice(1));
        }
        return inks;
    };
    // Colors for ranges of plain text, with no element around any of it, so the
    // letters stay where the field has them. Without this the field stays plain.
    const INKS = typeof Highlight === "function" && CSS.highlights
        ? new Map(["dim", "bad", "host", "port", "path", "key", "frag"].map((name) => {
            const set = new Highlight();
            CSS.highlights.set(`ink-${name}`, set);
            return [name, set];
        }))
        : null;
    const setupFieldMarks = (ta, isRedirect) => {
        const field = ta.closest(".hc-field");
        if (!field || !CHARS) return { render: () => {} };
        const scan = (text) => scanHidden(text, isRedirect(text));
        const overlay = document.createElement("div");
        overlay.className = "hc-overlay ticked";
        overlay.setAttribute("aria-hidden", "true");
        const flag = document.createElement("span");
        flag.className = "hc-flag";
        const peek = document.createElement("span");
        peek.className = "hc-flag peek";
        flag.hidden = peek.hidden = true;
        field.append(overlay, flag, peek);
        const slot = document.createElement("div");
        slot.className = "hc-slot";
        const live = document.createElement("p");
        live.className = "visually-hidden";
        live.setAttribute("aria-live", "polite");
        field.after(slot, live);
        // `flag` is the run the caret stands beside (its `at`), `open` the
        // entries shown; `removed` says which tiers are out of the text that
        // was there before the first Remove (`orig`), so each Put Back
        // undoes its own tier, in either order, until the field changes.
        // `words`: whether the joiners spelling puts in words show their
        // wedges (they start hidden; they are spelling, not a trick).
        const st = { flag: null, open: [], removed: { orig: null, hard: false, soft: false }, words: false, announced: 0, down: false, typing: false, ours: false };

        const pct =(cp) => encodeURIComponent(String.fromCodePoint(cp)).toUpperCase();
        // A run's tick, its count, and its flag are placed from the first
        // character's box.
        const runCenter = (m) => {
            const r = m.getClientRects()[0];
            if (!r) return null;
            const fs = Number.parseFloat(getComputedStyle(overlay).fontSize);
            return { x: r.left + r.width / 2, top: r.top + 0.06 * fs, bottom: r.bottom };
        };
        const place = (badge, m, text) => {
            const c = m && runCenter(m);
            const box = ta.getBoundingClientRect();
            badge.hidden = !c || c.top < box.top || c.bottom > box.bottom;
            if (badge.hidden) return;
            const fr = field.getBoundingClientRect();
            badge.textContent = text;
            // Centered over the run, but never past the field's edges.
            const half = badge.offsetWidth / 2;
            badge.style.left = `${Math.min(Math.max(c.x - fr.left, half), fr.width - half)}px`;
            badge.style.top = `${c.top - fr.top}px`;
        };
        // The flag shows only while the field has the caret: away from the
        // field it would point at nothing.
        const placeFlag = () => {
            const m = document.activeElement === ta ? overlay.querySelector(".hid[data-flag]") : null;
            flag.classList.toggle("soft", Boolean(m?.matches(".soft, .word")));
            place(flag, m, m?.dataset.flag);
        };

        // An address in the preview's colors. The copy is what is read then, and
        // the field's own letters are not drawn (app.css), or both would show.
        let inked = [];
        const paintInks = () => {
            for (const [name, range] of inked) INKS.get(name).delete(range);
            inked = [];
            const on = Boolean(INKS) && ta.value.trim() !== "" && isRedirect(ta.value);
            field.classList.toggle("inked", on);
            if (!on) return;
            const node = overlay.firstChild;
            for (const [name, from, to] of addressInks(ta.value)) {
                const range = new StaticRange({ startContainer: node, startOffset: from, endContainer: node, endOffset: to });
                INKS.get(name).add(range);
                inked.push([name, range]);
            }
        };

        // The field's text again, laid out as the field lays it out, with a
        // mark over each hidden character. The copy is one unbroken text
        // node, and each mark its own box beside it (placeMarks), or the
        // marks would drift from the letters the field draws.
        const paintOverlay = (marks) => {
            const cs = getComputedStyle(ta);
            for (const p of COPY_PROPS) overlay.style[p] = cs[p];
            // The field's scrollbar narrows its text; the copy has none.
            const bars = ta.offsetWidth - ta.clientWidth - Number.parseFloat(cs.borderLeftWidth) - Number.parseFloat(cs.borderRightWidth);
            overlay.style.paddingRight = `${Number.parseFloat(cs.paddingRight) + Math.max(0, bars)}px`;
            const v = ta.value;
            // A zero-width space holds open the empty line a final line break makes.
            overlay.replaceChildren(`${v}\u200b`);
            paintInks();
            overlay.style.height = `${ta.offsetHeight}px`;
            overlay.scrollTop = ta.scrollTop;
            const boxes = [];
            for (const run of runsOfMarks(marks, v)) {
                const parts = run.cluster ? [{ at: run.at, ch: v.slice(run.at, run.end), i: 0 }] : run.marks;
                for (const m of parts) {
                    const s = el("span", run.cluster ? "hid cluster" : "hid");
                    s.dataset.run = String(run.at);
                    if (run.marks.every((x) => x.soft)) s.classList.add("soft");
                    if (run.word) s.classList.add("word");
                    if ((run.cluster ? run.marks : [m]).some((x) => st.open.includes(x.id))) s.classList.add("open");
                    if (m.i === 0) {
                        s.classList.add("first");
                        s.dataset.n = String(run.marks.length);
                        if (run.at === st.flag) s.dataset.flag = runLabel(run.marks.map((x) => x.cp));
                    }
                    if (run.at === st.flag) s.classList.add("flagged");
                    boxes.push({ at: m.at, end: m.at + m.ch.length, box: s });
                }
            }
            overlay.append(...boxes.map((b) => b.box));
            placeMarks(overlay, boxes);
            fitCounts(overlay);
            placeFlag();
        };

        // An entry: the character's tiles and name, the three ways to write
        // it (the server's copy_forms), and what it does. A joiner where
        // spelling puts it is gray and says so.
        const entryEl = (cp, count, url, word) => {
            const soft = word || isSoft(cp);
            const [sym, name] = charDress(cp);
            const times = count > 1 ? ` It appears ${count === 2 ? "twice" : `${count} times`}.` : "";
            return el("div", `entry solo ${soft ? "soft" : "warn"}${word ? " word" : ""}`,
                el("span", "tiles", el("span", "tile sym", sym), el("span", "tile raw", cp ? String.fromCodePoint(cp) : "")),
                el("span", "what", el("b", "", name),
                    el("span", "forms",
                        formButton(`U+${hex4(cp)}`, "in Unicode", false),
                        formButton(`\\u{${cp.toString(16).toUpperCase()}}`, "in code", !url),
                        formButton(pct(cp), "in a URL", url)),
                    el("span", "after", `${word && CHARS?.spelling ? CHARS.spelling : charMeaning(cp)}.${times} The empty box is the character.`)));
        };

        // The marks drawn: the joiners in words only while shown, or the
        // one whose entry is open.
        const drawn = (marks) => (st.words ? marks : marks.filter((m) => !m.word || st.open.includes(m.id)));

        const replaceField = (text) => {
            ta.focus();
            ta.select();
            st.ours = true;
            // insertText keeps the change on the field's undo stack.
            if (!document.execCommand("insertText", false, text)) {
                ta.value = text;
                ta.dispatchEvent(new Event("input", { bubbles: true }));
            }
            st.ours = false;
        };
        // The field as the removed tiers leave `orig`: red first, then gray,
        // each read as the text it is applied to.
        const without = (orig, out) => {
            let t = orig;
            if (out.hard) t = withoutHidden(t, false, isRedirect(t));
            if (out.soft) t = withoutHidden(t, true, isRedirect(t));
            return t;
        };
        const removedNow = (tier) => st.removed.orig != null && st.removed[tier];
        // How many of a tier the text held before it was taken out.
        const was = (tier) => scan(st.removed.orig).filter((m) => !m.word && m.soft === (tier === "soft")).length;
        // A tier's chip: red for the kinds that hide things, gray for the
        // soft ones. Each removes its own kind and puts it back; taken out,
        // it is green and says so.
        const chip = (tier, n) => {
            const soft = tier === "soft";
            const removed = removedNow(tier);
            const c = el("button", soft ? "hidden-chip soft" : "hidden-chip");
            c.type = "button";
            c.dataset.mode = removed ? "removed" : "ticks";
            c.dataset.tier = tier;
            const what = `${plural(n, soft ? "Special Character" : "Hidden Character")}${removed ? " Removed" : ""}`;
            c.append(removed ? checkIcon() : soft ? infoIcon() : alertIcon(), what,
                el("span", "hidden-chip-mode", removed ? "· Put Back" : "· Remove"));
            const kind = soft ? "special" : "hidden";
            const them = n === 1 ? `the ${kind} character` : `the ${n} ${kind} characters`;
            c.title = removed ? `Put ${them} back` : `Take ${them} out of the text`;
            c.addEventListener("click", async () => {
                const words = soft ? "Special characters" : "Hidden characters";
                // A table still loading would unmark a registered selector or
                // a spelling joiner, so Remove waits for it and keeps them,
                // as the server's Remove does.
                if (!removed) await Promise.all([variantsLoading, joiningLoading]);
                const orig = st.removed.orig ?? ta.value;
                const out = { hard: st.removed.hard, soft: st.removed.soft, [tier]: !removed };
                const after = without(orig, out);
                if (after !== ta.value) {
                    replaceField(after);
                    if (!removed) Object.assign(st, { open: [], flag: null });
                    live.textContent = `${words} ${removed ? "put back" : "removed"}.`;
                }
                // A Remove that found nothing (the tables unmarked them all)
                // leaves nothing to put back.
                if (after !== orig || !out[tier]) {
                    st.removed = out.hard || out.soft ? { orig, ...out } : { orig: null, hard: false, soft: false };
                }
                render();
                // The chip is gone when the table unmarked all of its tier.
                (slot.querySelector(`.hidden-chip[data-tier="${tier}"]`) ?? ta).focus();
            });
            return c;
        };
        // The joiners spelling puts in words: never removed, only shown.
        const wordChip = (n) => {
            const c = el("button", "hidden-chip word");
            c.type = "button";
            c.dataset.tier = "word";
            c.append(wedgeIcon(), n === 1 ? "1 Joiner in a Word" : `${n} Joiners in Words`,
                el("span", "hidden-chip-mode", st.words ? "· Hide" : "· Show"));
            c.title = st.words ? "Hide the marks; the joiners stay in the text" : "Show where the joiners are";
            c.addEventListener("click", () => {
                st.words = !st.words;
                live.textContent = st.words ? "Joiners in words shown." : "Joiners in words hidden.";
                // Hidden, a joiner's entry closes with its mark.
                if (!st.words && st.open.some((id) => id.startsWith("w"))) Object.assign(st, { open: [], flag: null });
                render();
                slot.querySelector('.hidden-chip[data-tier="word"]')?.focus();
            });
            return c;
        };

        const render = () => {
            const marks = scan(ta.value);
            if (!VARIANTS && marks.some((m) => isSelector(m.cp))) loadVariants().then(() => { if (VARIANTS) render(); });
            if (!JOINING && marks.some((m) => isJoiner(m.cp))) loadJoining().then(() => { if (JOINING) render(); });
            const runs = runsOfMarks(marks, ta.value);
            // Any other change to the field ends what Put Back can undo.
            if (st.removed.orig != null && ta.value !== without(st.removed.orig, st.removed)) {
                st.removed = { orig: null, hard: false, soft: false };
            }
            st.open = st.open.filter((id) => marks.some((m) => m.id === id));
            if (!runs.some((r) => r.at === st.flag)) st.flag = null;
            const hard = marks.filter((m) => !m.soft && !m.word).length;
            const soft = marks.filter((m) => m.soft).length;
            if (hard + soft && !st.announced) live.textContent = `${plural(hard + soft, "hidden character")} in the text.`;
            st.announced = hard + soft;
            slot.replaceChildren();
            peek.hidden = true;
            const url = isRedirect(ta.value);
            const shown = st.open.map((id) => marks.filter((m) => m.id === id)).filter((list) => list.length);
            if (shown.length) {
                const entries = shown.map((list) => entryEl(list[0].cp, list.length, url, list[0].word));
                entries[0].append(closeButton(() => dismiss(), ta));
                slot.append(el("div", "history-cast pv-cast", ...entries));
            }
            // A line per tier: its count, or how many were removed; then the
            // joiners in words, counted.
            for (const [tier, n] of [["hard", hard], ["soft", soft]]) {
                if (removedNow(tier)) slot.append(el("div", "history-meta", chip(tier, was(tier))));
                else if (n) slot.append(el("div", "history-meta", chip(tier, n)));
            }
            const joiners = marks.filter((m) => m.word).length;
            if (joiners) slot.append(el("div", "history-meta", wordChip(joiners)));
            // A hidden character in a domain: the URL standard ignores some
            // (the server drops them) and forbids the rest (the address is
            // not one, so the link is Text). One line, saying which.
            const t = ta.value.trim();
            const dom = looksLikeUrl(t) && SCHEMES.has(t.slice(0, t.indexOf(":")).toLowerCase()) ? domainHidden(t) : null;
            // A soft hyphen is a special character here, as its chip says.
            const these = (n, soft = false) => `${n === 1 ? "this" : "these"} ${soft ? "special" : "hidden"} ${n === 1 ? "character" : "characters"}`;
            if (dom?.refused) {
                slot.append(el("p", "hc-note", cautionIcon(), el("span", "",
                    `Domains forbid ${these(dom.refused)}: text link until removed.`)));
            } else if (dom?.dropped) {
                slot.append(el("p", "hc-note", cautionIcon(), el("span", "",
                    `Domains ignore ${these(dom.dropped, dom.softDropped === dom.dropped)}: goes to `, el("code", "", dom.clean), ".")));
            }
            paintOverlay(drawn(marks));
        };

        // The caret decides what is open: after a click or a drag ends, and
        // after a key that moves it. Typing only closes: a run the caret left
        // shuts, but none opens while you type.
        const follow = ({ closeOnly = false } = {}) => {
            const a = ta.selectionStart;
            const b = ta.selectionEnd;
            const marks = scan(ta.value).filter((m) => st.words || !m.word);
            let flagAt = null;
            let ids;
            if (a === b) {
                const run = runsOfMarks(marks, ta.value).find((r) => a >= r.at && a <= r.end);
                flagAt = run ? run.at : null;
                ids = run ? [...new Set(run.marks.map((m) => m.id))] : [];
            } else ids = [...new Set(marks.filter((m) => m.at >= a && m.at + m.ch.length <= b).map((m) => m.id))];
            if (closeOnly && (flagAt !== st.flag || st.flag == null)) [flagAt, ids] = [null, []];
            if (flagAt === st.flag && ids.join() === st.open.join()) return;
            Object.assign(st, { flag: flagAt, open: ids });
            if (ids.length) live.textContent = ids.map((id) => charDress(Number.parseInt(id.slice(1), 16))[1]).join(", ");
            render();
        };
        ta.addEventListener("pointerdown", () => { st.down = true; });
        document.addEventListener("pointerup", () => {
            if (!st.down) return;
            st.down = false;
            follow();
        });
        ta.addEventListener("keyup", (event) => {
            if (event.key.startsWith("Arrow") || ["Home", "End", "PageUp", "PageDown"].includes(event.key)
                || (event.key === "a" && (event.metaKey || event.ctrlKey))) follow();
        });
        // A held arrow key moves the caret long before keyup: close what it
        // left at once, so a flag never stays behind.
        document.addEventListener("selectionchange", () => {
            if (document.activeElement === ta && !st.down && !st.typing) follow({ closeOnly: true });
        });
        // Escape or a click on the flag closes the run and its entry, until
        // the caret moves to a run again. A click keeps the field focused.
        const dismiss = () => {
            if (st.flag == null && !st.open.length) return false;
            Object.assign(st, { flag: null, open: [] });
            render();
            return true;
        };
        ta.addEventListener("keydown", (event) => {
            if (event.key === "Escape" && dismiss()) event.preventDefault();
        });
        flag.addEventListener("pointerdown", (event) => event.preventDefault());
        flag.addEventListener("click", dismiss);
        ta.addEventListener("focus", placeFlag);
        ta.addEventListener("blur", placeFlag);
        ta.addEventListener("beforeinput", () => { st.typing = true; });
        ta.addEventListener("input", () => {
            render();
            st.typing = false;
            follow({ closeOnly: true });
        });
        // The peek: the flag, quiet, over the run under the pointer, unless
        // that run is the open one.
        ta.addEventListener("mousemove", (event) => {
            const m = markNear(overlay, event.clientX, event.clientY);
            const first = m && overlay.querySelector(`.hid.first[data-run="${m.dataset.run}"]`);
            if (!first || Number(first.dataset.run) === st.flag) { peek.hidden = true; return; }
            const run = runsOfMarks(drawn(scan(ta.value)), ta.value).find((r) => String(r.at) === first.dataset.run);
            peek.classList.toggle("soft", first.matches(".soft, .word"));
            place(peek, first, runLabel(run.marks.map((x) => x.cp)));
        });
        ta.addEventListener("mouseleave", () => { peek.hidden = true; });
        ta.addEventListener("scroll", () => {
            overlay.scrollTop = ta.scrollTop;
            placeFlag();
            peek.hidden = true;
        });
        if (typeof ResizeObserver === "function") new ResizeObserver(() => paintOverlay(drawn(scan(ta.value)))).observe(ta);
        afterFonts(() => paintOverlay(drawn(scan(ta.value))));
        render();
        return { render };
    };
    // Marks are drawn beside the text, never in it: an element boundary
    // inside a word changes how its letters join (WebKit splits shaping at
    // any element, Chromium at a generated box such as a tick), so a word
    // wrapped to be marked is drawn differently from the same word plain.
    // Each mark is an empty box over the characters it stands for, placed
    // by measuring them: `marks` holds `{ at, end, box }` in order, where
    // `at` and `end` count `host`'s text (every text node in it, in order).
    // A character drawn inside another's shape has no box of its own, so
    // then the point where it starts. The boxes are `host`'s children, so
    // it must be positioned.
    //
    // Measured text goes stale whenever its font changes, so marks are
    // placed again on resize and when fonts finish loading (`afterFonts`).
    // A web font that arrives after the first placement redraws the text
    // at new widths in a box of the same size, which no ResizeObserver
    // hears. The site uses system fonts today; this keeps a web font safe.
    const placeMarks = (host, marks) => {
        const h = host.getBoundingClientRect();
        const ox = h.left + host.clientLeft - host.scrollLeft;
        const oy = h.top + host.clientTop - host.scrollTop;
        const walk = document.createTreeWalker(host, NodeFilter.SHOW_TEXT);
        let node = walk.nextNode();
        let base = 0;
        // The text node and offset of position `i`. A start at the seam of
        // two nodes takes the later one, an end the earlier; marks come in
        // order, so the walk never goes back.
        const seek = (i, start) => {
            while (node && (start ? i >= base + node.length : i > base + node.length)) {
                const next = walk.nextNode();
                if (!next) break;
                base += node.length;
                node = next;
            }
            return node && i >= base && i <= base + node.length ? [node, i - base] : null;
        };
        const range = document.createRange();
        for (const { at, end, box } of marks) {
            const a = seek(at, true);
            const b = a && seek(end, false);
            box.hidden = !b;
            if (!b) continue;
            range.setStart(...a);
            range.setEnd(...b);
            let r = range.getClientRects()[0];
            if (!r) {
                range.collapse(true);
                r = range.getBoundingClientRect();
            }
            Object.assign(box.style, {
                position: "absolute",
                left: `${r.left - ox}px`,
                top: `${r.top - oy}px`,
                width: `${r.width}px`,
                height: `${r.height}px`,
            });
        }
    };
    // Calls `fn` each time a batch of fonts finishes loading (FontFaceSet's
    // `loadingdone`), so whatever measured the text measures it again.
    const afterFonts = (fn) => document.fonts?.addEventListener?.("loadingdone", () => fn());
    // The mark near a point: within 6px of where its tick stands, on its line.
    // A tick takes no width, so the pointer is matched to it, never the
    // other way round.
    const markNear = (root, x, y, which = ".hid") => {
        for (const m of root.querySelectorAll(which)) {
            for (const r of m.getClientRects()) {
                if (x >= r.left - 6 && x <= r.right + 6 && y >= r.top && y <= r.bottom) return m;
            }
        }
        return null;
    };
    // A run's count stands right of its wedge; where a neighbor's tick or
    // count leaves no room it goes, and the bar thickens instead (more than
    // one). The flag and the peek still say how many.
    const fitCounts = (root) => {
        const fs = Number.parseFloat(getComputedStyle(root).fontSize);
        const w = 0.46 * fs;
        const digit = 0.6 * fs * 0.62;
        const gap = 0.1 * fs;
        const marks = [...root.querySelectorAll(".hid.first")].map((m) => {
            m.classList.remove("cnt-none");
            const r = m.getClientRects()[0];
            // A cluster's count stands just past its cap (app.css).
            const after = m.classList.contains("cluster") ? r?.right + 0.08 * fs : null;
            return r && { m, x: r.left + r.width / 2, after, line: Math.round(r.top), n: Number(m.dataset.n) };
        }).filter(Boolean);
        const placed = marks.map((k) => ({ a: k.x - w / 2, b: k.x + w / 2, line: k.line }));
        for (const k of marks) {
            if (k.n < 2) continue;
            const a = k.after ?? k.x + w / 2 + gap;
            const b = a + String(k.n).length * digit + 1;
            if (placed.every((p) => p.line !== k.line || b <= p.a || a >= p.b)) placed.push({ a, b, line: k.line });
            else k.m.classList.add("cnt-none");
        }
    };

    const initCreate = () => {
        const content = document.getElementById("content");
        const form = document.getElementById("create-form");
        const submitBtn = document.getElementById("submit");
        const clearBtn = document.getElementById("clear");
        const linkEl = document.getElementById("link-element");
        const linkWordEl = document.getElementById("link-word");
        const metaEl = document.getElementById("link-expiry");
        const panel = document.getElementById("link-panel");
        const resultNoteEl = document.getElementById("result-note");
        // --- Expires After: a bar to fill ---
        // Every stop is as far from the next, so the days have the room they need.
        const TTL_STOPS = [300, 600, 900, 1800, 2700, 3600, 7200, 10800, 21600, 43200,
            64800, 86400, 129600, 172800, 259200, 345600, 432000, 518400, 604800];
        const ttlSlider = document.getElementById("ttl-slider");
        const ttlBar = document.getElementById("ttl-bar");
        const ttlSeconds = () => TTL_STOPS[Number(ttlSlider.value)];
        const fmtTtl = (secs) => {
            const [n, unit] = secs < 3600 ? [secs / 60, "minute"] : secs % 86400 ? [secs / 3600, "hour"] : [secs / 86400, "day"];
            return plural(n, unit);
        };
        // The longest what is chosen may stay, in seconds, and the stop a file took
        // away, which comes back when the file goes.
        let longest = Infinity;
        let wanted = null;
        const lastStop = () => Math.max(0, TTL_STOPS.findLastIndex((secs) => secs <= longest));
        const paintTtl = () => {
            const top = Number(ttlSlider.max);
            if (Number(ttlSlider.value) > lastStop()) ttlSlider.value = String(lastStop());
            const secs = ttlSeconds();
            ttlBar.style.setProperty("--part", String(Number(ttlSlider.value) / top));
            ttlBar.style.setProperty("--most", String(lastStop() / top));
            document.getElementById("ttl-dur").textContent = fmtTtl(secs);
            document.getElementById("ttl-until").textContent = untilLabel(secs);
            ttlSlider.setAttribute("aria-valuetext", `${fmtTtl(secs)}, ${untilLabel(secs)}`);
            paintSettings();
        };
        const setTtl = (stop) => {
            wanted = null;
            ttlSlider.value = String(stop);
            paintTtl();
        };
        // Without an invite, a file's size decides how long it may stay.
        const limitTime = (size) => {
            const amount = Number(document.getElementById("file")?.dataset.amount ?? 0);
            longest = amount && size ? amount / size : Infinity;
            const now = wanted ?? Number(ttlSlider.value);
            setTtl(Math.min(now, lastStop()));
            if (now > lastStop()) wanted = now;
            const note = document.getElementById("file-stay");
            if (!note) return;
            note.hidden = longest >= TTL_STOPS.at(-1);
            note.textContent = note.hidden ? "" : `${humanSize(size)} can stay up to ${fmtTtl(TTL_STOPS[lastStop()])}. A smaller file can stay longer.`;
        };
        // By touch the whole bar is the control: iOS only lets a range input's own
        // thumb be dragged. The fill starts as wide as its handle needs.
        // `stepAt` says which step is at a part of the bar, where they are not evenly apart:
        // by where the handle then is, and by the pointer itself.
        const dragBar = (bar, slider, set, stepAt) => {
            const follow = (event) => {
                const box = bar.getBoundingClientRect();
                const handle = Number.parseFloat(getComputedStyle(bar).getPropertyValue("--handle"));
                const part = (event.clientX - box.left - handle + 8) / (box.width - handle);
                const under = (event.clientX - box.left - handle) / (box.width - handle);
                const [least, most] = [Number(slider.min), Number(slider.max)];
                const at = Math.min(1, Math.max(0, part));
                set(stepAt ? stepAt(at, under) : least + Math.round(at * (most - least)));
            };
            bar.addEventListener("pointerdown", (event) => {
                if (event.button !== 0) return;
                event.preventDefault();
                bar.setPointerCapture(event.pointerId);
                slider.focus({ preventScroll: true, focusVisible: false });
                follow(event);
                bar.classList.add("held");
            });
            for (const end of ["pointerup", "pointercancel"]) bar.addEventListener(end, () => bar.classList.remove("held"));
            bar.addEventListener("pointermove", (event) => { if (bar.hasPointerCapture(event.pointerId)) follow(event); });
        };
        const setupTtl = () => {
            if (!ttlSlider) return;
            ttlSlider.addEventListener("input", () => setTtl(Number(ttlSlider.value)));
            dragBar(ttlBar, ttlSlider, setTtl);
            paintTtl();
            setupSettings();
        };

        // --- the composer's settings: the type and the time, each a menu ---
        // The radios, the slider and the exact field stay the real controls; the
        // menus set them, and the buttons say what they hold.
        const LINK_TYPES = [
            ["public", "Public", "Easy to say, easy to find", globeIcon],
            ["secret", "Secret", "Four words, hard to guess", lockIcon],
            ["once", "One-Time", "Deleted after one use", flameIcon],
        ];
        // Each a stop of the slider, with how full its ring is drawn: a feel for
        // the span, not to scale.
        const LINK_TIMES = [
            [900, "15 Minutes", 0.1],
            [3600, "An Hour", 0.3],
            [86400, "One Day", 0.62],
            [604800, "A Week", 1],
        ];
        const ttlPicker = document.getElementById("ttl-picker");
        const typeButton = document.getElementById("set-type");
        const timeButton = document.getElementById("set-time");
        // The time in force when it is one of the menu's, unless Specify is open.
        const namedTime = () => (ttlPicker.classList.contains("open") ? undefined : LINK_TIMES.find(([secs]) => secs === ttlSeconds()));
        const paintSettings = () => {
            if (!typeButton || !timeButton) return;
            typeButton.querySelector(".setting-value").textContent = LINK_TYPES.find(([v]) => v === linkType())[1];
            timeButton.querySelector(".setting-value").textContent = namedTime()?.[1]
                ?? fmtTtl(ttlSeconds()).replace(/minutes?/, "min").replace(/\b[a-z]/g, (c) => c.toUpperCase());
        };
        // When a link made now would be gone.
        const untilLabel = (secs) => {
            const t = new Date(Date.now() + secs * 1000);
            if (secs > 6 * 86400) return `until ${t.toLocaleDateString("en-US", { month: "short", day: "numeric" })}`;
            const hm = `${String(t.getHours()).padStart(2, "0")}:${String(t.getMinutes()).padStart(2, "0")}`;
            const today = t.toDateString() === new Date().toDateString();
            return today ? `until ${hm}` : `until ${t.toLocaleDateString("en-US", { weekday: "short" })} ${hm}`;
        };
        const settingItem = (cls, mark, name, line, checked, onPick) => {
            const part = (c, ...kids) => {
                const span = document.createElement("span");
                span.className = c;
                span.append(...kids);
                return span;
            };
            const item = menuItem("button", "", onPick);
            item.className = `setting-item ${cls}`;
            item.setAttribute("role", "menuitemradio");
            item.setAttribute("aria-checked", String(checked));
            // The spaces are for assistive tech, which reads the parts as one name.
            item.append(part("setting-mark", mark), part("setting-name", name), " ", part("setting-line", line), part("setting-tick", tickIcon()));
            return item;
        };
        const typeItems = () => LINK_TYPES.map(([value, name, line, mark]) =>
            settingItem(`t-${value}`, mark(), name, line, value === linkType(), () => {
                document.getElementById(`type-${value}`).checked = true;
                paintSettings();
                closeMenu(true);
            }));
        const timeItems = () => {
            const set = namedTime();
            const items = LINK_TIMES.map((time) => {
                const [secs, name, part] = time;
                const item = settingItem("t-time", ringIcon(part), name, secs > longest ? "too long for this file" : untilLabel(secs), time === set, () => {
                    ttlPicker.classList.remove("open");
                    setTtl(TTL_STOPS.indexOf(secs));
                    closeMenu(true);
                });
                item.disabled = secs > longest;
                return item;
            });
            // Anything else: the bar.
            const other = settingItem("t-time", ringIcon(0), "Specify\u2026", "", !set, () => {
                closeMenu();
                ttlPicker.classList.add("open");
                paintTtl();
                ttlSlider.focus();
            });
            return [...items, other];
        };
        const openSetting = (opener, label, items, byKey) => {
            closeMenu();
            const menu = document.createElement("div");
            menu.className = "setting-menu";
            menu.tabIndex = -1;
            menu.setAttribute("role", "menu");
            menu.setAttribute("aria-label", label);
            menu.append(...items);
            const usable = items.filter((i) => !i.disabled);
            const current = usable.findIndex((i) => i.getAttribute("aria-checked") === "true");
            wireMenu(menu, usable, current);
            const composer = opener.closest(".composer");
            composer.append(menu);
            opener.setAttribute("aria-expanded", "true");
            openedMenu = { menu, opener };
            // Under its button, kept inside the composer; above it where the window
            // has no room below. The offset sizes ignore the opening motion.
            const box = opener.getBoundingClientRect();
            const up = box.bottom + menu.offsetHeight + 16 > innerHeight && box.top > menu.offsetHeight + 16;
            menu.classList.toggle("up", up);
            menu.style.left = `${Math.max(0, Math.min(opener.offsetLeft - 7, composer.clientWidth - menu.offsetWidth))}px`;
            menu.style.top = `${up ? opener.offsetTop - menu.offsetHeight - 7 : opener.offsetTop + opener.offsetHeight + 7}px`;
            // Opened with the mouse, only the check says what is set. Opened with a
            // key, the highlight starts there.
            (byKey ? usable[Math.max(0, current)] : menu).focus({ preventScroll: true });
        };
        const setupSettings = () => {
            if (!typeButton || !timeButton) return;
            for (const [button, label, items] of [[typeButton, "Link Type", typeItems], [timeButton, "Expires After", timeItems]]) {
                button.addEventListener("click", (event) => {
                    if (openedMenu?.opener === button) closeMenu(true);
                    else openSetting(button, label, items(), event.detail === 0);
                });
                button.addEventListener("keydown", (event) => {
                    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
                    event.preventDefault();
                    openSetting(button, label, items(), true);
                });
            }
            paintSettings();
        };

        // Whole-form errors (a failed request, a server rejection) shown on the page
        // under the action — never an alert popup.
        const formError = document.getElementById("form-error");
        const showFormError = (msg) => {
            if (!formError) return;
            formError.textContent = msg;
            formError.hidden = false;
            // Bring it on screen in case the user had scrolled to the expiry/limit pickers.
            formError.scrollIntoView({ behavior: "smooth", block: "nearest" });
        };
        const clearFormError = () => { if (formError) formError.hidden = true; };

        // The hidden-character marks over the field (setupFieldMarks).
        let fieldMarks = null;
        // What the form says of a chosen file (setupFiles).
        let fileNote = () => "";

        const checkedValue = (name, fallback) =>
            document.querySelector(`input[name="${name}"]:checked`)?.value ?? fallback;

        // One control picks the type: public (reusable, short, guessable), secret
        // (reusable, long unguessable name), or once (single-use, long name).
        const linkType = () => checkedValue("link_type", "public");
        const maxUses = () => (linkType() === "once" ? 1 : null);
        const isSecret = () => linkType() === "secret";

        // Holding Option/Alt forces a Text link even when the input looks like a URL.
        // We track whether it is held so the button label reflects what a submit makes.
        let altHeld = false;

        // The primary button names what it will create (Option flips a URL to Text).
        const formNote = document.getElementById("form-note");
        const updateSubmitLabel = () => {
            const empty = content.value.trim() === "" || !!document.getElementById("file")?.files.length;
            const kind = altHeld ? "text" : detectKind(content.value);
            submitBtn.textContent = "Create Link";
            // Where the composer's line has room, it names the kind instead (app.css).
            if (!empty) {
                const word = (cls, text) => {
                    const span = document.createElement("span");
                    span.className = cls;
                    span.textContent = text;
                    return span;
                };
                submitBtn.replaceChildren("Create\u00a0", word("submit-kind", kindLabel(kind)), word("submit-link", "Link"));
            }
            // Input that tries to be an address but cannot be one becomes Text;
            // say so before it is sent, so a typo is caught rather than shared.
            const t = content.value.trim();
            // A hidden character in the domain is said under the field instead,
            // beside its marks, with the way to a redirect.
            const problem = !empty && !altHeld && looksLikeUrl(t) && !domainHidden(t)?.refused ? addressProblem(t) : "";
            if (formNote) {
                const note = fileNote() || problem;
                formNote.textContent = note;
                formNote.hidden = !note;
            }
            // Hint the hidden override only when it would change the outcome (a URL that
            // would otherwise redirect), so the tooltip is never misleading.
            submitBtn.title = (!empty && !altHeld && detectKind(content.value) === "redirect")
                ? "Hold Option to share as a text link instead"
                : "";
        };
        const setAlt = (on) => { if (altHeld !== on) { altHeld = on; updateSubmitLabel(); } };
        window.addEventListener("keydown", (e) => { if (e.key === "Alt") setAlt(true); });
        window.addEventListener("keyup", (e) => { if (e.key === "Alt") setAlt(false); });
        window.addEventListener("blur", () => setAlt(false));

        // As tall as what is in it, up to 40% of the window, or as tall as it was
        // dragged by its corner, until it is emptied.
        let dragged = 0;
        let sized = 0;
        const autosize = () => {
            if (content.value === "") dragged = 0;
            content.style.height = "auto";
            const h = content.scrollHeight;
            sized = dragged || Math.min(h, innerHeight * 0.4);
            content.style.height = `${sized}px`;
            // `scrollHeight` is rounded, and half a pixel short is a scrollbar.
            if (sized === h && content.scrollHeight > content.clientHeight) content.style.height = `${sized += 1}px`;
        };
        // A height nobody here set is one it was dragged to.
        new ResizeObserver(() => {
            if (!sized || !content.offsetHeight || Math.abs(content.offsetHeight - sized) < 2) return;
            dragged = sized = content.offsetHeight;
        }).observe(content);

        content.addEventListener("input", () => {
            autosize();
            updateSubmitLabel();
            clearFormError();
        });

        // Redirect: Enter submits (Shift-Enter inserts a newline). Text: Enter = newline,
        // Cmd/Ctrl-Enter submits. Holding Option forces Text, so a URL then behaves like
        // text — Option-Cmd-Enter submits it as a Text link (plain Enter just newlines).
        content.addEventListener("keydown", (event) => {
            if (event.key !== "Enter") return;
            const kind = event.altKey ? "text" : detectKind(content.value);
            if (kind === "redirect") {
                if (!event.shiftKey) { event.preventDefault(); form.requestSubmit(); }
            } else if (event.metaKey || event.ctrlKey) {
                event.preventDefault();
                form.requestSubmit();
            }
        });

        // Focusing the field places the caret at the end.
        content.addEventListener("focus", () => {
            const n = content.value.length;
            content.setSelectionRange(n, n);
        });

        formBack = () => {
            autosize();
            updateSubmitLabel();
            fieldMarks?.render();
        };
        // The form in the made link's place, for the next one.
        const startNew = () => {
            if (panel.hidden) return;
            panel.hidden = true;
            formBack();
        };
        document.getElementById("new-link")?.addEventListener("click", (event) => {
            event.preventDefault();
            startNew();
            content.focus();
        });

        // Puts the made link where the form was.
        const paintKind = (entry, thumb) => {
            const thumbEl = document.getElementById("result-thumb");
            const kind = kindLabel(entry.image ? "image" : entry.kind);
            thumbEl.dataset.kind = kind;
            thumbEl.setAttribute("aria-label", kind);
            thumbEl.replaceChildren(({ Redirect: arrowIcon, Text: quoteIcon, Image: imageIcon }[kind] ?? fileIcon)(26));
            if (thumb) paintThumb(thumb, thumbEl);
        };
        // What people will find there, in the server's words: views.rs `file_row`.
        const paintFile = (file) => {
            const rowEl = document.getElementById("result-file");
            rowEl.hidden = !file;
            if (!file) return;
            const words = document.createElement("div");
            for (const [cls, text] of [["file-name", file.name], ["file-about", file.about], ["file-said", file.caption], ["file-state", file.state !== "original" && file.state_says]]) {
                if (!text) continue;
                const line = document.createElement("p");
                line.className = cls;
                line.dir = "auto";
                line.textContent = text;
                words.append(line);
            }
            rowEl.replaceChildren(fileSheet(file.name), words);
        };
        const showReady = (entry, thumb, notes) => {
            closeMenu();
            const type = typeOf(entry.uses, entry.secret);
            paintKind(entry, thumb);
            fillHero(linkWordEl, entry.name);
            linkEl.textContent = entry.url;
            // `withdrawn` is sticky by design (see markPanelWithdrawn) and this is a
            // different link, so the hero starts alive again — otherwise the link just
            // created inherited the look of the one deleted before it.
            panel.classList.remove("withdrawn", "expired");
            const copyBtn = document.getElementById("copy-result");
            copyBtn.href = entry.url;
            copyBtn.classList.remove("disabled");
            buildMeta(metaEl, type, entry.expires);
            // A public link is normally one word; more means the short tiers are
            // crowded right now — say so, since the name is longer than expected.
            if (type === "public" && entry.words > 1) notes.push(`Short names are in high demand right now, so this link uses ${entry.words} words.`);
            // A file's is filled once it has arrived (fileArrived).
            paintFile(null);
            document.getElementById("result-sending").hidden = true;
            resultNoteEl.textContent = notes.join(" ");
            resultNoteEl.hidden = !notes.length;
            setupResultActions(entry);
            panel.hidden = false;
            // On Copy, so the key that made the link copies it too. ⌘C works
            // page-wide regardless (the quiet-copy handler is on the document).
            copyBtn.focus({ preventScroll: true });
        };

        // forceText (Option held) overrides detection so a URL is stored as Text.
        const createLink = async (forceText = altHeld) => {
            const raw = content.value;
            clearFormError();
            if (raw.trim() === "") { content.focus(); return; }

            // The expiry Specify box's native validation has already run (a submit only
            // reaches here once it passes); the limit is now just once-or-unlimited.
            const ttl = ttlSeconds();
            const uses = maxUses();
            const priv = isSecret();

            const kind = forceText ? "text" : detectKind(raw);
            const payload = kind === "redirect" ? normalizeTarget(raw.trim()) : raw;

            submitBtn.disabled = true;
            // Only show "Creating…" if the request runs long enough to notice; a fast
            // create would otherwise flash the label pointlessly.
            const creatingLabel = setTimeout(() => { submitBtn.textContent = "Creating…"; }, 150);
            try {
                const resp = await fetch(`${API_BASE}/api/v0/links`, {
                    method: "POST",
                    headers: { "Content-Type": "application/json" },
                    body: JSON.stringify({
                        kind,
                        content: payload,
                        ttl_seconds: ttl,
                        max_uses: uses,
                        secret: priv,
                    }),
                });
                if (!resp.ok) {
                    const err = await resp.json().catch(() => ({}));
                    // A 400 carries every field's problem at once; show each on
                    // its own line (.form-error is white-space: pre-line).
                    const msgs = Array.isArray(err.errors)
                        ? err.errors.map((e) => e?.message).filter(Boolean)
                        : [];
                    throw new Error(msgs.length ? msgs.join("\n") : (err.error || "Request failed"));
                }
                const data = await resp.json();
                // Keep the name + creator token so the history row can offer a real
                // server delete (token is undefined if the backend didn't send one).
                // `terms` is the creation receipt: the version + SHA-256 fingerprint
                // of the terms this link was made under (see /legal#verification).
                // `snippet` is what the link holds, cut short, so the row can say
                // what it was for; `secret` asks the row to keep it covered, and
                // `chars` and `lines` let the cover say how much is under it.
                // `display` is the contents as the row draws them, a tree from
                // the server (see paintDisplay): a redirect's destination in the
                // preview's dress, or Text with hidden characters marked, whose
                // `cast` names them. Such Text keeps the tree's own text as its
                // snippet, so the two never differ.
                const entry = { url: data.url, name: data.name, kind, uses, secret: priv, snippet: snippetFor(kind, payload, data.display), display: data.display, cast: data.cast, ...sizeOf(payload), expires: data.expires_at, token: data.creator_token, terms: data.terms, created: Date.now() };
                addHistory(entry); // stamps entry.id, which the result's Delete needs
                renderHistory();
                // What was sent is the link's now. New brings back an empty field.
                content.value = "";
                showReady({ ...entry, words: data.words }, null, []);
                scheduleTick();
            } catch (e) {
                showFormError(e.message || "Could not create the link.");
            } finally {
                clearTimeout(creatingLabel);
                submitBtn.disabled = false;
                updateSubmitLabel();
            }
        };

        // --- sharing a file ---
        // Only on the page for someone who may (views.rs `file_control`). The input
        // holds the file, however it came: picked, dropped or pasted. While it
        // does, the file stands where the field was, and the field keeps its text.
        const fileInput = document.getElementById("file");
        const attached = document.getElementById("attached");
        const composer = form.querySelector(".composer");
        const chosenFile = () => fileInput?.files[0] ?? null;
        let sending = false; // while a file's link is being made
        const uploads = new Map();
        const span = (cls, text) => {
            const el = document.createElement("span");
            el.className = cls;
            el.textContent = text;
            return el;
        };
        const detach = () => {
            if (sending) return;
            fileInput.value = "";
            showChosen();
        };

        // What becomes of the chosen file. An image is shown on its link's page,
        // without what a camera wrote into it. Anything else is a file
        // to download, exactly as it is, and so is an image on request (#original).
        // The server decides by the file's bytes; this says it beforehand.
        const originalBox = document.getElementById("original");
        const HEIC = /^image\/hei[cf]$/;
        const isHeic = (file) => HEIC.test(file.type) || /\.hei[cf]$/i.test(file.name);
        const isJxl = (file) => file.type === "image/jxl" || /\.jxl$/i.test(file.name);
        // Those that some browsers do not draw go with a picture that all do.
        const needsView = (file) => isHeic(file) || isJxl(file);
        const isPicture = (file) => needsView(file) || /^image\/(png|jpeg|gif|webp|avif)$/.test(file.type);
        const cleanable = (file) => isPicture(file) && file.size <= Number(fileInput.dataset.imageMax);
        // What a photo says of itself that its sender may want to pass on: a caption
        // (written on the phone, say) and where it was taken. The server takes both
        // out unseen, so they are read here and sent again beside the file, once
        // they have been shown. ExifReader finds them; it comes with the first photo.
        let photoReader = null;
        const DETAIL_SHOWN = 1000; // of a longer one, as many characters are shown
        let canKeep = null; // the names that can come along; without them, no switches
        // What one says, in full. What is not text or numbers is told by its size, and
        // what an entry of XMP says beside its value stands after it.
        const inText = (name, tag) => {
            const text = String(tag?.description ?? "");
            if (/^\[Raw .*\]$/.test(text)) {
                const size = humanSize([tag.value].flat().length);
                return name === "MakerNote" ? `${size} for the camera maker\u2019s own programs, which can hold a serial number` : `${size} that only programs read`;
            }
            const beside = Object.entries(tag?.attributes ?? {}).filter(([of]) => of !== "lang").map(([of, is]) => `${of}: ${typeof is === "string" ? is : JSON.stringify(is)}`);
            return beside.length ? `${text} (${beside.join("; ")})` : text;
        };
        // Whether a JPEG XL has compressed notes that this browser cannot unpack, as no
        // Chrome could in January 2027. It is a row of boxes, each with its length and kind.
        const isPacked = async (file) => {
            try { new DecompressionStream("brotli"); return false; } catch { /* then look for some */ }
            for (let at = 0; at + 8 <= file.size;) {
                const head = new DataView(await file.slice(at, at + 16).arrayBuffer());
                if (head.getUint32(4) === 0x62726f62) return true; // brob
                const size = head.getUint32(0);
                const length = size === 1 && head.byteLength === 16 ? Number(head.getBigUint64(8)) : size;
                if (length < 8) return false; // the last one, to the end
                at += length;
            }
            return false;
        };
        const readDetails = async (file) => {
            photoReader ??= import(fileInput.dataset.reader).catch((e) => { photoReader = null; throw e; });
            const names = canKeep ? null : fetch(fileInput.dataset.canKeep)
                .then((r) => (r.ok ? r.json() : null)).then((list) => { canKeep = list && new Set(list); }).catch(() => {});
            const tags = await (await photoReader).read(file);
            await names;
            const found = { caption: "", location: "", keywords: [], says: [], unread: isJxl(file) && await isPacked(file) };

            // XMP, where a caption is in full and may be in several languages,
            // then IPTC, then Exif.
            const xmp = tags.xmp?.description?.value;
            const said = Array.isArray(xmp) ? (xmp.find((one) => one.attributes?.lang === "x-default") ?? xmp[0])?.value : xmp;
            const exif = tags.exif?.ImageDescription?.description;
            found.caption = [
                said,
                [tags.iptc?.["Caption/Abstract"]].flat()[0]?.description,
                // Many cameras write their own name there: "OLYMPUS DIGITAL CAMERA".
                /^[A-Z0-9 ._-]*$/.test((exif ?? "").trim()) ? "" : exif,
            ].find((words) => typeof words === "string" && words.trim()) ?? "";

            // Zero and zero is a camera that did not know.
            const { Latitude: north, Longitude: east } = tags.gps ?? {};
            if (Math.abs(north) <= 90 && Math.abs(east) <= 180 && (north || east)) found.location = `${north.toFixed(5)},${east.toFixed(5)}`;
            found.caption = found.caption.replace(/\r\n?/g, "\n").trim().slice(0, CAPTION_MAX);

            // The words it is filed under stand in both places, often the same.
            const words = [
                ...[tags.xmp?.subject?.value].flat().map((one) => one?.value ?? one),
                ...[tags.iptc?.Keywords].flat().map((one) => one?.description),
            ].filter((word) => typeof word === "string").map((word) => word.trim());
            found.filed = [tags.iptc?.Keywords && "IPTC", tags.xmp?.subject && "XMP"].filter(Boolean).join(", ");
            found.keywords = [...new Set(words)].filter((word) => word && word.length <= 64).slice(0, 50);

            // All else it says, to be shown in a table (paintDetails). Not where the
            // parts of a file are, nor which way up it is, which stays; nor what has
            // a field or a row of its own.
            const own = new Set([
                "Exif IFD Pointer", "GPS Info IFD Pointer", "Interoperability IFD Pointer", "Orientation",
                // Which side or unit a number is of: it goes with the number (details.rs).
                ...["Latitude", "Longitude", "Altitude", "Speed", "Track", "ImgDirection", "DestLatitude", "DestLongitude", "DestBearing", "DestDistance"].map((of) => `GPS${of}Ref`),
                "Record Version", "Coded Character Set", "_raw", "about", "xmlns",
                ...(found.location ? ["GPSLatitude", "GPSLongitude"] : []),
                ...(found.keywords.length ? ["subject", "Keywords"] : []),
                ...(found.caption ? ["description", "Caption/Abstract"] : []),
                ...(found.caption && exif?.trim() === found.caption ? ["ImageDescription"] : []),
            ]);
            for (const from of ["exif", "iptc", "xmp"]) {
                for (const [name, tag] of Object.entries(tags[from] ?? {})) {
                    if (own.has(name)) continue;
                    found.says.push({ name, from, value: [tag].flat().map((one) => inText(name, one)).join(", ").trim() });
                }
            }
            return found;
        };

        // The chosen file made ready: { file, jpeg, small, picture, caption, location }.
        // `jpeg` is made of a HEIC or JPEG XL, where the browser can read it, for its
        // page to show, since few others can; `small` is the same as a preview, for
        // one that goes as a file; `picture` is its small picture here; the others
        // are what it says of itself (readDetails).
        let ready = null;
        const goesAsImage = () => !!ready && !originalBox.checked && cleanable(ready.file) && (!needsView(ready.file) || !!ready.jpeg || redraws());
        // Drawn the right way up and in its own wide color, at a quality where the
        // difference does not show. Drawing it leaves behind all but the picture.
        const PREVIEW_SIDE = 1024;
        const jpegOf = async (picture, type, side = Infinity) => {
            const scale = Math.min(1, side / Math.max(picture.width, picture.height));
            const canvas = document.createElement("canvas");
            canvas.width = Math.round(picture.width * scale);
            canvas.height = Math.round(picture.height * scale);
            const pen = canvas.getContext("2d", { colorSpace: "display-p3" });
            pen.imageSmoothingQuality = "high";
            pen.drawImage(picture, 0, 0, canvas.width, canvas.height);
            const blob = await new Promise((done) => canvas.toBlob(done, type, 0.92));
            // Too large a canvas gives nothing, or an empty picture.
            return blob?.type === type && blob.size > (type === "image/jpeg" ? 1000 : 0) ? blob : null;
        };
        const prepare = async (file) => {
            const out = { file, jpeg: null, small: null, picture: null, still: null, caption: "", location: "", keywords: [], says: [], unread: false };
            if (!cleanable(file)) return out;
            try {
                Object.assign(out, await readDetails(file));
            } catch { out.unread = true; }
            if (typeof createImageBitmap !== "function") return out;
            try {
                const picture = await createImageBitmap(file);
                out.picture = thumbCanvas(picture);
                out.still = await asStill(file, picture);
                if (needsView(file)) {
                    // A JPEG has no see-through parts, which would turn black.
                    const type = !seeThrough(picture) ? "image/jpeg" : await writesWebP() ? "image/webp" : "image/png";
                    out.jpeg = await jpegOf(picture, type);
                    out.small = await jpegOf(picture, type, PREVIEW_SIDE);
                }
                picture.close();
            } catch { /* not an image this browser reads */ }
            return out;
        };
        let preparing = null;

        // How much of a picture's quality to keep. Original leaves it as it is; less
        // draws it again here, which also leaves behind whatever else is in the file,
        // known or not. Past 100 percent is the original, the right end of the bar.
        // Some stand under the bar, to press: those that differ to the eye (docs/FILES.md
        // has the measurements). `redrawn` is the last one made: { of, quality, blob }.
        const QUALITY_TOP = 101;
        const QUALITY_MARKS = [50, 70, 85, 95, 99, 100];
        // Where on the bar: a percent has more room where it changes the size more, so 90
        // to 100 has a third of it, and 99 and 100 stand apart. In between, in proportion.
        const QUALITY_SCALE = [[1, 0], [50, 0.08], [70, 0.185], [85, 0.3], [90, 0.375], [95, 0.51], [99, 0.632], [100, 0.74], [QUALITY_TOP, 1]];
        const between = (x, from, to) => {
            const i = Math.max(1, QUALITY_SCALE.findIndex((stop) => x <= stop[from]));
            const [a, b] = [QUALITY_SCALE[i - 1], QUALITY_SCALE[i]];
            return a[to] + (x - a[from]) / (b[from] - a[from]) * (b[to] - a[to]);
        };
        const qualityPart = (at) => between(at, 0, 1);
        // All of the original's piece of the bar is the original, and nothing else is.
        const qualityAt = (part, under) => (under >= qualityPart(100) ? QUALITY_TOP : Math.min(100, Math.round(between(part, 1, 0))));
        const qualityBox = document.getElementById("quality");
        let quality = QUALITY_TOP;
        let redrawn = null;
        // Not one that moves, which would stop, nor one with see-through parts where
        // the browser writes no WebP (Safari), since a JPEG has none.
        const canRedraw = () => !!ready?.still && !originalBox.checked && cleanable(ready.file);
        const redraws = () => canRedraw() && quality < QUALITY_TOP;
        const redrawnNow = () => (redraws() && redrawn?.of === ready.file && redrawn.quality === quality ? redrawn.blob : null);
        // Whether it moves, by the mark near its start: APNG, WebP or AVIF. A JPEG XL
        // is asked about, which Safari cannot answer, but it shows none that moves.
        const moves = async (file) => {
            if (file.type === "image/gif") return true;
            if (isJxl(file)) {
                if (typeof ImageDecoder !== "function") return false;
                const decoder = new ImageDecoder({ data: await file.arrayBuffer(), type: "image/jxl" });
                try {
                    await decoder.tracks.ready;
                    return decoder.tracks.selectedTrack.animated;
                } finally {
                    decoder.close();
                }
            }
            // Only ASCII is looked at: this decoder reads 0x80 to 0x9F as other characters.
            const head = new TextDecoder("latin1").decode(await file.slice(0, 65536).arrayBuffer());
            return head.startsWith("VP8X", 12) ? (head.charCodeAt(20) & 2) !== 0
                : head.startsWith("PNG", 1) ? head.split("IDAT")[0].includes("acTL") : head.slice(4, 32).includes("avis");
        };
        const seeThrough = (picture) => {
            const canvas = Object.assign(document.createElement("canvas"), { width: 256, height: 256 });
            const pen = canvas.getContext("2d", { willReadFrequently: true });
            pen.drawImage(picture, 0, 0, 256, 256);
            const { data } = pen.getImageData(0, 0, 256, 256);
            for (let i = 3; i < data.length; i += 4) if (data[i] < 250) return true;
            return false;
        };
        const writesWebP = () => new Promise((done) => {
            Object.assign(document.createElement("canvas"), { width: 1, height: 1 }).toBlob((blob) => done(blob?.type === "image/webp"), "image/webp");
        });
        const asStill = async (file, picture) => {
            if (await moves(file)) return null;
            if (!seeThrough(picture)) return "image/jpeg";
            return await writesWebP() ? "image/webp" : null;
        };

        fileNote = () => {
            const file = chosenFile();
            if (!file || (ready?.file !== file && cleanable(file))) return "";
            // Nobody is to take a short list, or none, for all there is.
            const unread = !ready?.unread || !cleanable(file) ? ""
                : originalBox.checked ? "This browser can\u2019t read them all."
                    : "This file may have hidden details that this browser can\u2019t read. They will be removed.";
            return [aboutFile(file), unread].filter(Boolean).join(" ");
        };
        const aboutFile = (file) => {
            const place = !canLocate() ? ""
                : located ? "The link\u2019s page will say where this photo was taken."
                    : "This photo says where it was taken. That will be removed, unless you turn Location on.";
            if (goesAsImage()) return place;
            if (isPicture(file) && !cleanable(file)) return `This image is over ${fileInput.dataset.imageLimit}, too large to clean here. It will be shared as the original file, with hidden details, such as where it was taken.`;
            if (cleanable(file) && !originalBox.checked) return `This browser can\u2019t turn a ${isJxl(file) ? "JPEG XL image" : "HEIC photo"} into a JPEG, so it will be a file to download, without its hidden details.${place && ` ${place}`}`;
            return cleanable(file)
                ? "Shared as the original file, with hidden details, such as where it was taken."
                : ""; // a file goes as it is, which needs no saying
        };
        // One this browser cannot read is a file either way: cleaned, or not.
        const onlyCleaned = () => needsView(chosenFile()) && !ready?.jpeg;
        // Image is the picture as it is; Quality opens the bar that makes it less.
        const atQuality = () => canRedraw() && (redraws() || !qualityBox.hidden);
        const setQuality = (open) => {
            originalBox.checked = false;
            if (!open) quality = QUALITY_TOP;
            qualityBox.hidden = !open;
            closeMenu();
            paintChosen();
            (open ? qualityBox.querySelector("input") : attached.querySelector(".attached-as")).focus({ preventScroll: true });
        };
        const asItems = () => {
            const items = [
                [false, onlyCleaned() ? "Cleaned File" : "Image", "Hidden details removed", onlyCleaned() ? fileIcon : imageIcon],
                [true, "File", "Hidden details kept", fileIcon],
            ].map(([original, name, line, mark]) =>
                settingItem("t-file", mark(16), name, line, original === originalBox.checked && !atQuality(), () => {
                    if (!original) { setQuality(false); return; }
                    originalBox.checked = original;
                    closeMenu();
                    paintChosen();
                    attached.querySelector(".attached-as")?.focus();
                }));
            if (ready?.still) items.splice(1, 0, settingItem("t-file", slidersIcon(), "Quality\u2026", "A smaller image", atQuality(), () => setQuality(true)));
            return items;
        };

        // Whether to share where the photo was taken. Never unless asked: a photo
        // from a computer can carry a place nobody chose to share. As the original
        // file it goes along with everything else, so there is nothing to choose.
        let located = false;
        // Turned off, every other detail that names a place goes too.
        const PLACES = /^GPS|^(iptc|xmp):(GPS|City|State|Country|Province|Sub-location|Location|Content Location)/;
        const locate = (on) => {
            located = on;
            if (!on) along = new Set([...along].filter((as) => !PLACES.test(as)));
        };
        const canLocate = () => !!ready?.location && !originalBox.checked;
        const placeButton = () => {
            const button = document.createElement("button");
            button.type = "button";
            button.className = "attached-as attached-place";
            const paint = () => {
                button.setAttribute("aria-pressed", String(located));
                button.setAttribute("aria-label", "Share where it was taken");
                button.title = located ? "The place it was taken is shared" : "The place it was taken will be removed";
                button.replaceChildren(pinIcon(!located), located ? "Location On" : "Location Off");
            };
            button.addEventListener("click", () => {
                locate(!located);
                paintDetails();
                updateSubmitLabel();
            });
            button.repaint = paint;
            paint();
            return button;
        };

        // The rest of them at once, in a menu beside it: none, what a photographer
        // would show, or all. One by one in the list, which Choose opens.
        const CAMERA = new Set(`Make Model LensMake LensModel LensSpecification ExposureTime FNumber ISOSpeedRatings
            PhotographicSensitivity ExposureProgram ExposureBiasValue ExposureCompensation MeteringMode Flash FocalLength
            FocalLengthIn35mmFilm WhiteBalance`.split(/\s+/));
        const switchable = () => (ready ? detailRows().filter((row) => row.on) : []);
        const isCamera = (row) => CAMERA.has(row.as);
        const detailsSet = () => {
            const rows = switchable();
            const on = rows.filter((row) => row.on() && row.label !== "Location");
            if (on.length === 0) return "Off";
            if (rows.every((row) => row.on())) return "All";
            const camera = rows.filter(isCamera);
            return on.length === camera.length && on.every(isCamera) ? "Camera" : String(on.length);
        };
        const detailItems = () => {
            const now = detailsSet();
            const set = (wanted) => () => {
                for (const row of switchable()) if (row.on() !== wanted(row)) row.flip();
                closeMenu(true);
                paintDetails();
                updateSubmitLabel();
            };
            // The place has a button of its own, so only All changes it.
            const place = (row) => row.label === "Location" && located;
            const item = (name, line, mark, checked, pick) => settingItem("t-file", mark, name, line, checked, pick);
            return [
                item("None", "All removed", cameraIcon(true, 16), now === "Off", set(place)),
                ...(switchable().some(isCamera) ? [item("Camera", "Model, lens and exposure", cameraIcon(false, 16), now === "Camera", set((row) => isCamera(row) || place(row)))] : []),
                item("All", "Also place and serial numbers", listIcon(), now === "All", set(() => true)),
                item("Choose\u2026", "", pencilIcon(), !["Off", "Camera", "All"].includes(now), () => {
                    closeMenu();
                    detailsOpen = true;
                    paintDetails();
                    detailsBox.querySelector(".details-line").focus();
                }),
            ];
        };
        const detailsButton = () => {
            const button = document.createElement("button");
            button.type = "button";
            button.className = "attached-as attached-place attached-details";
            button.setAttribute("aria-haspopup", "menu");
            button.setAttribute("aria-expanded", "false");
            const paint = () => {
                const now = detailsSet();
                button.replaceChildren(cameraIcon(now === "Off"), now === "Off" ? "Details Off" : `Details: ${now}`, chevronIcon());
            };
            button.addEventListener("click", (event) => {
                if (openedMenu?.opener === button) closeMenu(true);
                else openSetting(button, "Share Details", detailItems(), event.detail === 0);
            });
            button.repaint = paint;
            paint();
            return button;
        };

        // Everything a photo says of itself, in a table under the form that opens
        // from a line saying how much there is. Every row is off, which is removed,
        // until its switch is turned on. The server copies what is named from the
        // photo, and knows which details can come along (details.rs).
        const detailsBox = document.getElementById("details");
        let along = new Set(); // names of details to let come along, as the request has them
        // What someone might look for. The rest, such as how the colors are stored, is
        // drawn smaller and paler, in its place among them.
        const TELLING = new Set(`Make Model Software DateTime Artist Copyright ImageDescription HostComputer Rating
            ExposureTime FNumber ISOSpeedRatings DateTimeOriginal Flash FocalLength FocalLengthIn35mmFilm UserComment
            CameraOwnerName BodySerialNumber CameraSerialNumber SerialNumber OwnerName LensMake LensModel Lens LensSerialNumber
            ImageTitle Photographer ImageEditor XPTitle XPComment XPAuthor XPKeywords XPSubject SubjectDistance
            GPSAltitude GPSSpeed GPSImgDirection GPSTimeStamp GPSDateStamp GPSDestLatitude GPSDestLongitude GPSAreaInformation
            Object\u00a0Name City Sub-location Province/State Country/Primary\u00a0Location\u00a0Name Content\u00a0Location\u00a0Name
            Headline Credit Source Contact By-line By-line\u00a0Title Writer/Editor Copyright\u00a0Notice Caption/Abstract
            Special\u00a0Instructions Date\u00a0Created Category Supplemental\u00a0Category Originating\u00a0Program
            title creator rights description subject State Country Location CreatorTool CreateDate ModifyDate DateCreated
            Label AuthorsPosition CaptionWriter Instructions Event PersonInImage UsageTerms WebStatement Owner hierarchicalSubject
            Creator Caption`.split(/[ \n]+/).map((name) => name.replaceAll("\u00a0", " ")));
        let keyworded = false;
        let detailsOpen = false;
        const detailsWhole = new Set(); // the long groups shown to their end
        // As words: DateTimeOriginal is Date Time Original.
        const inWords = (name) => name.replace(/([a-z\d])([A-Z])/g, "$1 $2").replace(/([A-Z]+)([A-Z][a-z])/g, "$1 $2").replace(/\bIn(?=\d)/, "In ").replace(/^[a-z]/, (c) => c.toUpperCase());
        // All but a GIF have room for them, also one that goes as a cleaned file.
        const takesDetails = () => !!ready && !originalBox.checked && cleanable(ready.file) && ready.file.type !== "image/gif";
        const detailRows = () => {
            const [north, east] = (ready.location || "0,0").split(",");
            const side = (n, plus, minus) => `${Math.abs(n)}\u00b0 ${n < 0 ? minus : plus}`;
            const rows = [];
            if (ready.location) rows.push({ label: "Location", source: "Exif", telling: true, value: `${side(north, "N", "S")}, ${side(east, "E", "W")}`, on: () => located, flip: () => locate(!located) });
            if (ready.keywords.length) rows.push({ label: "Keywords", source: ready.filed, telling: true, value: ready.keywords.join(", "), on: () => keyworded, flip: () => { keyworded = !keyworded; } });
            for (const { name, from, value } of ready.says) {
                const as = from === "exif" ? name : `${from}:${name}`;
                const row = { label: inWords(name), from, as, value, telling: TELLING.has(name) };
                // XMP has no list of names: all that a request can say will do.
                if (takesDetails() && canKeep && value && (from === "xmp" ? /^[\w.-]{1,64}$/.test(name) : canKeep.has(as))) {
                    row.on = () => along.has(as);
                    row.flip = () => { if (!along.delete(as)) along.add(as); };
                }
                rows.push(row);
            }
            // Which of a photo's three sets of notes it is from: a camera's, or a photo
            // program's older and newer ones.
            for (const row of rows) row.source ??= { exif: "Exif", iptc: "IPTC", xmp: "XMP" }[row.from];
            return rows.sort((a, b) => a.label.localeCompare(b.label, "en", { sensitivity: "base", numeric: true }));
        };
        // A value as it is, but with its hidden characters standing out by name, since
        // they go along too. A long one is cut, and says how much there is.
        const detailText = (text) => {
            const out = document.createDocumentFragment();
            const shown = text.slice(0, DETAIL_SHOWN);
            const marks = scanHidden(shown, false).filter((m) => !m.soft && !m.word);
            // The tables that tell an emoji's own from the rest come when needed.
            if (!VARIANTS && marks.some((m) => isSelector(m.cp))) loadVariants().then(() => { if (VARIANTS) paintDetails(); });
            if (!JOINING && marks.some((m) => isJoiner(m.cp))) loadJoining().then(() => { if (JOINING) paintDetails(); });
            let at = 0;
            for (const m of marks) {
                const [sym, name] = charDress(m.cp);
                const mark = span("details-hid", sym);
                mark.title = name;
                out.append(shown.slice(at, m.at), mark);
                at = m.at + m.ch.length;
            }
            out.append(shown.slice(at));
            if (text.length > shown.length) out.append(span("details-cut", ` \u2026 and ${(text.length - shown.length).toLocaleString("en-US")} more characters`));
            return out;
        };
        const paintDetails = () => {
            if (!detailsBox) return;
            const rows = ready && cleanable(ready.file) ? detailRows() : [];
            detailsBox.hidden = rows.length === 0;
            if (rows.length === 0) { detailsBox.replaceChildren(); return; }
            const asSent = originalBox.checked;
            const count = (n) => `${n} hidden detail${n === 1 ? "" : "s"}`;
            const line = document.createElement("button");
            line.type = "button";
            line.className = "details-line";
            line.setAttribute("aria-expanded", String(detailsOpen));
            line.setAttribute("aria-controls", "details-table");
            const table = document.createElement("div");
            table.className = "details-table";
            table.id = "details-table";
            table.hidden = !detailsOpen;
            table.setAttribute("role", "group");
            table.setAttribute("aria-label", "What this photo says of itself");
            const say = () => {
                const on = rows.filter((row) => row.on?.()).length;
                const off = rows.length - on;
                line.replaceChildren(asSent ? `At least ${count(rows.length)} go${rows.length === 1 ? "es" : ""} along`
                    : on === 0 ? `${count(off)} will be removed`
                        : off === 0 ? `${count(on)} will be shared`
                            : `${count(off)} will be removed, ${on} shared`, chevronIcon());
                for (const button of attached.querySelectorAll(".attached-place")) button.repaint();
                // A detail to keep makes the photo it is copied from go along.
                if (redraws()) { sizeUp(ready.file); sayQuality(); }
            };
            line.addEventListener("click", () => {
                detailsOpen = !detailsOpen;
                paintDetails();
                detailsBox.querySelector(".details-line").focus({ preventScroll: true });
            });
            const cell = (tag, text, scope) => {
                const el = document.createElement(tag);
                if (scope) el.scope = scope;
                el.append(text);
                return el;
            };
            // The first of a long group, and a line that shows the rest: a box that
            // scrolls inside the page does not say that it does.
            const FIRST = 6;
            const group = (title, all) => {
                const body = document.createElement("tbody");
                const head = document.createElement("tr");
                head.append(cell("th", title, "rowgroup"));
                head.firstChild.colSpan = 3;
                body.append(head);
                for (const row of all) {
                    const tr = document.createElement("tr");
                    tr.classList.toggle("details-quiet", !row.telling);
                    const value = cell("td", row.value ? detailText(row.value) : "\u2013");
                    value.dir = "auto";
                    const label = cell("th", row.label, "row");
                    label.append(" ", span("details-source", row.source));
                    tr.append(label, value);
                    if (row.on && !asSent) {
                        const button = document.createElement("button");
                        button.type = "button";
                        button.className = "details-switch";
                        button.setAttribute("role", "switch");
                        button.setAttribute("aria-label", `Share ${row.label} (${row.source})`);
                        button.setAttribute("aria-checked", String(row.on()));
                        button.append(span("storage-switch", ""));
                        button.addEventListener("click", () => {
                            row.flip();
                            button.setAttribute("aria-checked", String(row.on()));
                            say();
                            updateSubmitLabel();
                        });
                        tr.append(cell("td", button));
                    } else value.colSpan = 2;
                    body.append(tr);
                }
                // One more is no longer than the line that would hide it.
                const rest = [...body.rows].slice(1 + Math.max(FIRST, all.filter((row) => row.on?.()).length));
                if (rest.length > 1 && !detailsWhole.has(title)) {
                    for (const tr of rest) tr.hidden = true;
                    const more = document.createElement("button");
                    more.type = "button";
                    more.className = "details-more";
                    more.textContent = `Show ${rest.length} More`;
                    const tr = document.createElement("tr");
                    tr.append(cell("td", more));
                    tr.firstChild.colSpan = 3;
                    more.addEventListener("click", () => {
                        detailsWhole.add(title);
                        for (const row of rest) row.hidden = false;
                        tr.remove();
                        rest[0].tabIndex = -1;
                        rest[0].focus({ preventScroll: true });
                    });
                    body.append(tr);
                }
                return body;
            };
            const all = document.createElement("table");
            // The first row spans them all, so the widths stand here.
            const widths = document.createElement("colgroup");
            for (const name of ["name", "value", "switch"]) {
                const col = document.createElement("col");
                col.className = `details-${name}`;
                widths.append(col);
            }
            all.append(widths);
            // The ones that are on first, as of when the table was drawn: a row that
            // moved as it was switched would be gone from under the pointer.
            const on = (row) => Number(!!row.on?.());
            if (asSent) all.append(group("In the File, As It Was Sent", rows));
            else all.append(group(takesDetails() ? "Shared If You Turn It On" : "Removed", [...rows].sort((a, b) => on(b) - on(a))));
            table.append(all);
            if (!asSent && rows.some((row) => !row.on)) {
                const note = document.createElement("p");
                note.className = "details-note";
                note.textContent = takesDetails() && !canKeep ? "What can be kept could not be loaded, so what has no switch will be removed." : takesDetails()
                    ? "Without a switch: empty, or only about how this file is stored."
                    : "Share the photo as a File to keep everything.";
                table.append(note);
            }
            say();
            detailsBox.replaceChildren(line, table);
        };

        // The caption: a line under the rest, as tall as what is in it. One the photo
        // carries is put there for its sender to see, change or remove, unless they
        // have written in it already.
        const CAPTION_MAX = 500;
        let captioned = false;
        const captionInput = () => attached.querySelector(".attached-caption textarea");
        const setCaption = (text) => {
            const input = captionInput();
            if (input.value !== text) input.value = text;
            // Holds the field as tall as what is in it; a last empty line counts.
            input.previousElementSibling.textContent = `${text || input.placeholder}\u200b`;
        };
        const captionField = () => {
            const input = document.createElement("textarea");
            input.rows = 1;
            input.maxLength = CAPTION_MAX;
            input.placeholder = "Optional";
            input.dir = "auto";
            input.setAttribute("aria-label", "Caption");
            input.addEventListener("input", () => { captioned = true; setCaption(input.value); });
            input.addEventListener("keydown", (event) => {
                // As in the name: Enter is done with it, and Shift makes a new line.
                if (event.isComposing || event.key !== "Enter" || event.shiftKey) return;
                event.preventDefault();
                submitBtn.focus();
            });
            const room = span("attached-room", "");
            room.setAttribute("aria-hidden", "true");
            const field = document.createElement("label");
            field.className = "attached-caption";
            const said = span("attached-said", "");
            said.append(room, input);
            field.append(span("attached-label", "Caption"), said);
            return field;
        };

        // What the file will be called. Its name is a field: what stands in it is
        // what people get, and empty means a random name. An image starts with a
        // random name, since its own can say when it was taken, and any other file
        // with its own. `named` says the person has chosen; until then the name
        // follows what the file goes as.
        //
        // The extension is part of it, as in a file browser: left out of what a
        // click selects, back when it is left out, and changed only after a
        // question (settleName). `newEnd` is the one that was agreed to.
        let named = false;
        let newEnd = null;
        const TYPE_ENDS = { "image/png": ".png", "image/jpeg": ".jpeg", "image/gif": ".gif", "image/webp": ".webp", "image/avif": ".avif" };
        const sameEnd = (a, b) => a.toLowerCase().replace(/^\.jpg$/, ".jpeg") === b.toLowerCase().replace(/^\.jpg$/, ".jpeg");
        const staysOriginal = (file) => originalBox.checked || !cleanable(file);
        // The extension it has by what it goes as, and under a random name.
        const typeEnd = (file) => staysOriginal(file) ? endIn(file.name)
            : redraws() ? TYPE_ENDS[ready.still]
            : isHeic(file) ? ".heic" : isJxl(file) ? ".jxl" : TYPE_ENDS[file.type];
        // Its own way of writing the same one stays: .JPG.
        const endOf = (file) => sameEnd(endIn(file.name), typeEnd(file)) ? endIn(file.name) : typeEnd(file);
        const ownName = (file) => file.name.slice(0, file.name.length - endIn(file.name).length) + endOf(file);
        // The extension someone typed. The 2 of "v1.2" is none (files.rs `Naming`).
        const typedEnd = (name) => {
            const end = endIn(name);
            return end === endOf(chosenFile()) || !/^\.\d+$/.test(end) ? end : "";
        };
        const nameInput = () => attached.querySelector(".attached-name input");
        const setName = (name, chosen = true) => {
            const input = nameInput();
            // Setting it moves the caret, also to where it was.
            if (input.value !== name) input.value = name;
            named = chosen;
            // Holds the field as wide as what is in it.
            input.previousElementSibling.textContent = name || input.placeholder;
            // What it will end in, while that is not typed.
            const end = name ? (newEnd ?? endOf(chosenFile())) : typeEnd(chosenFile());
            attached.querySelector(".attached-end").textContent = name && typedEnd(name) ? "" : end.slice(name.endsWith(".") ? 1 : 0);
        };
        const selectStem = () => {
            const input = nameInput();
            input.setSelectionRange(0, input.value.length - typedEnd(input.value).length);
        };
        // Asks as a file browser does. Answers "use", "keep", or "" when waved off.
        const askEnd = (from, to) => new Promise((answer) => {
            const dialog = document.createElement("dialog");
            dialog.className = "kbd-dialog ask-dialog";
            const button = (cls, text, value) => {
                const el = document.createElement("button");
                el.className = `btn ${cls}`;
                el.value = value;
                el.textContent = text;
                return el;
            };
            const mark = cautionIcon();
            mark.setAttribute("width", "44");
            mark.setAttribute("height", "44");
            const head = document.createElement("h2");
            head.id = "ask-head";
            head.textContent = from
                ? `Are you sure you want to change the extension from \u201c${from}\u201d to \u201c${to}\u201d?`
                : `Are you sure you want to add the extension \u201c${to}\u201d?`;
            const say = document.createElement("p");
            say.id = "ask-say";
            say.textContent = "If you make this change, the file might open in a different app.";
            const form = document.createElement("form");
            form.method = "dialog";
            const keep = button("", from ? `Keep ${from}` : "Don\u2019t Add", "keep");
            keep.autofocus = true;
            form.append(button("btn-quiet", from ? `Use ${to}` : "Add", "use"), keep);
            dialog.setAttribute("aria-labelledby", head.id);
            dialog.setAttribute("aria-describedby", say.id);
            dialog.append(mark, head, say, form);
            dialog.addEventListener("close", () => {
                dialog.remove();
                answer(dialog.returnValue);
            });
            document.body.append(dialog);
            dialog.showModal();
        });
        // Done with the name: its extension is put back if it was left out, and
        // asked about if it is another. False when the question was waved off.
        let asking = false;
        const settleName = async () => {
            const input = nameInput();
            const file = chosenFile();
            if (asking || !input || !file) return false;
            const name = input.value.trim();
            const was = newEnd ?? endOf(file);
            if (name === "") { setName("", named); return true; }
            const end = typedEnd(name);
            if (end === "") { setName(name.replace(/\.+$/, "") + was); return true; }
            if (sameEnd(end, was)) { setName(name, named); return true; }
            asking = true;
            const answer = await askEnd(was, end);
            asking = false;
            if (chosenFile() !== file) return false;
            if (answer === "use") newEnd = end;
            else setName(name.slice(0, -end.length) + was);
            paintChosen();
            return answer !== "";
        };
        const nameItems = () => {
            const file = chosenFile();
            const now = nameInput().value.trim();
            const own = ownName(file);
            const pick = (name) => () => {
                newEnd = null;
                setName(name);
                closeMenu(true);
                paintChosen();
            };
            return [
                settingItem("t-file t-name", randomIcon(), "Random", "", now === "", pick("")),
                settingItem("t-file t-name", fileIcon(16), "Its Own", own, now === own, pick(own)),
                settingItem("t-file t-name", pencilIcon(), "Specify\u2026", "", now !== "" && now !== own, () => {
                    closeMenu();
                    nameInput().focus();
                    selectStem();
                }),
            ];
        };
        // Whether the pointer last went down on a button.
        let toButton = false;
        document.addEventListener("pointerdown", (event) => { toButton = !!event.target.closest?.("button, a"); }, true);
        const nameField = (file) => {
            const input = document.createElement("input");
            input.type = "text";
            input.maxLength = 200;
            input.autocomplete = "off";
            input.spellcheck = false;
            input.placeholder = "Random Name";
            input.setAttribute("aria-label", "File name");
            let before = "";
            let emptied = false; // by hand, since it got the focus
            let entering = false; // the click under way is what gave it the focus
            input.addEventListener("focus", () => {
                if (asking) return;
                before = input.value;
                emptied = false;
                // Tab selects all of it, after this.
                if (!entering && input.value) setTimeout(selectStem);
            });
            input.addEventListener("input", () => {
                setName(input.value);
                emptied = input.value === "";
            });
            // Pointed at, a random name gives way to the file's own, to keep or type
            // over. Not when Tab passes by: nobody would have asked. The first click
            // selects all but the extension, unless it dragged out a selection.
            input.addEventListener("click", () => {
                const first = entering;
                entering = false;
                if (input.value === "" && !emptied) setName(ownName(file));
                else if (!first || input.selectionStart !== input.selectionEnd) return;
                selectStem();
            });
            input.addEventListener("blur", () => setTimeout(() => {
                // Still in it: another window came to the front.
                if (asking || !input.isConnected || document.activeElement === input) return;
                // On the way to a button, the press comes first. Create Link asks.
                if (toButton || document.activeElement?.closest("button, a")) return;
                settleName();
            }));
            input.addEventListener("keydown", async (event) => {
                if (event.isComposing) return;
                if (event.key === "Enter") {
                    // Done with the name. Creating the link is the next Enter.
                    event.preventDefault();
                    if (await settleName()) submitBtn.focus();
                } else if (event.key === "Escape") {
                    event.preventDefault();
                    setName(before);
                    selectStem();
                }
            });
            const field = document.createElement("label");
            field.className = "attached-name";
            field.addEventListener("pointerdown", () => { entering = document.activeElement !== input; });
            const room = span("attached-room", "");
            room.setAttribute("aria-hidden", "true");
            const typed = span("attached-typed", "");
            typed.append(room, input);
            field.append(typed, span("attached-end", ""));
            const more = document.createElement("button");
            more.type = "button";
            more.className = "attached-names";
            more.setAttribute("aria-label", "Choose a name");
            more.setAttribute("aria-haspopup", "menu");
            more.setAttribute("aria-expanded", "false");
            more.append(chevronIcon());
            more.addEventListener("click", (event) => {
                if (openedMenu?.opener === more) closeMenu(true);
                else openSetting(more, "Name", nameItems(), event.detail === 0);
            });
            const line = span("attached-call", "");
            line.append(field, more);
            return line;
        };
        // What goes to the server. A picture drawn again goes alone, or beside the
        // photo it is of when some of that one's details are to be copied into it: the
        // server then keeps only the new one.
        const toSend = (file) => {
            const blob = redrawnNow();
            if (!blob) return { file, view: originalBox.checked ? ready?.small : ready?.jpeg };
            return along.size && takesDetails() ? { file, view: blob } : { file: new File([blob], `file${TYPE_ENDS[ready.still]}`, { type: ready.still }) };
        };

        const sizeUp = (file) => {
            if (redraws() && !redrawnNow()) return;
            const parts = toSend(file);
            limitTime(parts.file.size + (parts.view?.size ?? 0));
        };
        // Until it is saved, about what it will be. Of a small one the last one's: a
        // number that keeps blinking cannot be read.
        const sizeNow = () => {
            if (!redraws()) return humanSize(chosenFile().size);
            const about = redrawnNow() ? null : sampledLast()?.size;
            if (about) return `~${humanSize(about)}`;
            return redrawn?.of === ready.file ? humanSize(redrawn.blob.size) : "\u2026";
        };

        // The picture drawn again at the quality in force, one at a time: whatever the
        // bar was moved to meanwhile is next. Safari holds the page while it saves, a
        // tenth of a second for a phone's photo, so as long as the bar moves only two
        // small parts are saved: the piece shown under it, and tiles from all over the
        // picture, by which its size is told. The whole is saved once the bar rests.
        const REST = 200;
        const TILE = 64;
        const TILES = 8;
        let drawing = null;
        let surface = null;
        let sampled = null;
        let movedAt = -Infinity;
        const moving = () => performance.now() - movedAt < REST;
        const inP3 = (width, height) => {
            const canvas = Object.assign(document.createElement("canvas"), { width, height });
            return [canvas, canvas.getContext("2d", { colorSpace: "display-p3" })];
        };
        const saved = async (canvas, type, at) => {
            const blob = await new Promise((done) => { canvas.toBlob(done, type, at / 100); });
            // Too large a canvas gives nothing.
            if (blob?.type !== type || !blob.size) throw new Error("no picture");
            return blob;
        };
        // All of it, kept while the bar is open, and the two parts of it. The piece is
        // from its middle, each of its pixels as it is: what the quality does cannot be
        // judged on a small picture. It starts where a JPEG's blocks of 16 pixels do,
        // so that it looks just as it will in the whole.
        const surfaceOf = (file) => {
            if (surface?.of !== file) surface = { of: file, made: surfaceFor(file) };
            return surface.made;
        };
        const surfaceFor = async (file) => {
            const picture = await createImageBitmap(file);
            const { width, height } = picture;
            const [canvas, pen] = inP3(width, height);
            pen.drawImage(picture, 0, 0);
            picture.close();
            const shown = qualityBox.querySelector("canvas");
            const scale = devicePixelRatio || 1;
            const [w, h] = [shown?.clientWidth, shown?.clientHeight].map((side) => Math.max(1, Math.round((side ?? 0) * scale)));
            const fit = Math.max(1, w / width, h / height);
            const [x, y] = [(width - w / fit) / 2, (height - h / fit) / 2].map((at) => Math.max(0, Math.floor(at / 16) * 16));
            const [piece, pieceP] = inP3(Math.min(width - x, Math.ceil(w / fit) + 16), Math.min(height - y, Math.ceil(h / fit) + 16));
            pieceP.drawImage(canvas, -x, -y);
            const side = TILE * TILES;
            let tiles = null;
            if (width * height > 4 * side * side) {
                const [all, tilesP] = inP3(side, side);
                const at = (i, of) => Math.round(i * (of - TILE) / (TILES - 1) / 16) * 16;
                for (let i = 0; i < TILES * TILES; i++) {
                    const [column, row] = [i % TILES, Math.floor(i / TILES)];
                    tilesP.drawImage(canvas, at(column, width), at(row, height), TILE, TILE, column * TILE, row * TILE, TILE, TILE);
                }
                tiles = all;
            }
            return { of: file, canvas, piece, tiles, x, y, w, h, fit };
        };
        // How large the whole would be, by its tiles; a small picture is saved as it is.
        const sizeAt = async ({ canvas, tiles }, at, type) => {
            if (!tiles) return (await saved(canvas, type, at)).size;
            // What a picture of nothing takes is there once, however large it is.
            const [all, none] = [await saved(tiles, type, at), await saved(inP3(16, 16)[0], type, at)];
            return none.size + (all.size - none.size) * canvas.width * canvas.height / (tiles.width * tiles.height);
        };
        const sample = async (from, at, type) => {
            const { of } = from;
            const look = await createImageBitmap(await saved(from.piece, type, at));
            const size = from.tiles ? await sizeAt(from, at, type) : null;
            sampled?.look.close();
            sampled = { of, quality: at, look, size };
        };
        // The least quality at which it is no longer smaller than the original, past 100
        // when it always is. By halves, so that seven tries find it, and told by the same
        // small parts as the size. Saved as a whole, it can turn out a step beside it.
        let even = null; // { of, at }
        const findEven = async (of, type) => {
            const from = await surfaceOf(of);
            let [least, most] = [1, QUALITY_TOP];
            while (least < most) {
                while (moving()) await new Promise((done) => { setTimeout(done, 30); });
                if (ready?.file !== of) return;
                const at = Math.floor((least + most) / 2);
                if (await sizeAt(from, at, type) >= of.size) most = at;
                else least = at + 1;
            }
            if (even?.of !== of) return;
            even.at = least;
            paintQuality();
        };
        const evenAt = () => (ready && even?.of === ready.file ? even.at : null);
        const settleEven = (of, at, size) => {
            if (!even?.at || even.of !== of) return;
            even.at = size >= of.size ? Math.min(even.at, at) : Math.max(even.at, at + 1);
        };
        const besideOriginal = () => {
            const size = redraws() && (redrawnNow()?.size ?? sampledLast()?.size);
            const part = size ? size / ready.file.size : 0;
            return Math.abs(part - 1) <= 0.03 ? ["the same", " as the original"] : part > 1 ? ["larger", " than the original"] : null;
        };
        // The last one, which may be a step behind a quick hand.
        const sampledLast = () => (redraws() && sampled?.of === ready.file ? sampled : null);
        const redraw = () => {
            drawing ??= (async () => {
                while (redraws() && !redrawnNow()) {
                    const [of, at, type] = [ready.file, quality, ready.still];
                    const from = await surfaceOf(of);
                    if (sampledLast()?.quality !== at) {
                        await sample(from, at, type);
                        if (chosenFile()) paintChosen();
                    } else if (moving() && from.tiles) {
                        await new Promise((done) => { setTimeout(done, 30); });
                    } else {
                        const blob = await saved(from.canvas, type, at);
                        if (ready?.file === of) { redrawn = { of, quality: at, blob }; settleEven(of, at, blob.size); }
                    }
                }
            })().catch(() => {
                quality = QUALITY_TOP;
                if (!ready) return;
                ready.still = null;
                showFormError("This browser could not save the image again, so it will be shared as it is.");
            }).finally(() => {
                drawing = null;
                if (chosenFile()) paintChosen();
            });
            return drawing;
        };
        const paintPiece = async () => {
            const shown = qualityBox.querySelector("canvas");
            const file = ready.file;
            const { canvas, x, y, w, h, fit } = await surfaceOf(file);
            const look = sampledLast()?.look;
            if ((redraws() && !look) || !shown.isConnected || ready?.file !== file) return;
            Object.assign(shown, { width: w, height: h });
            const pen = shown.getContext("2d", { colorSpace: "display-p3" });
            const from = look ?? canvas;
            const [left, top] = [(w - canvas.width * fit) / 2, (h - canvas.height * fit) / 2];
            pen.drawImage(from, left + (look ? x * fit : 0), top + (look ? y * fit : 0), from.width * fit, from.height * fit);
        };
        const qualitySays = (at = quality) => (at === QUALITY_TOP ? "Original" : `${at}%`);
        const sayQuality = () => {
            const line = qualityBox?.querySelector(".quality-line");
            if (!line) return;
            const type = ready.still === "image/webp" ? "WebP" : "JPEG";
            line.textContent = redraws() && quality === 100 && type === "JPEG"
                ? "Color is at full sharpness here, which helps thin colored text. For a photo, 99% is much smaller and looks alike."
                : redraws()
                ? `Saved again as a ${type}. Only the picture itself is kept${along.size || located ? ", and the details you turned on" : ""}.`
                : `The image itself is left as it is.${evenAt() === 1 ? " Saving it again would only make it larger."
                    : evenAt() < QUALITY_TOP && evenAt() ? " From the dotted line on, saving it again makes it no smaller." : ""}`;
        };
        const paintQuality = () => {
            if (!qualityBox) return;
            if (!canRedraw()) { qualityBox.hidden = true; qualityBox.replaceChildren(); surface = sampled = even = null; return; }
            if (qualityBox.hidden) return;
            if (!qualityBox.firstChild) {
                const bar = span("ttl-bar", "");
                const slider = Object.assign(document.createElement("input"), { type: "range", min: "1", max: String(QUALITY_TOP), step: "1", className: "ttl-slider" });
                slider.setAttribute("aria-label", "Quality");
                const says = span("quality-says", "");
                says.setAttribute("aria-hidden", "true");
                says.append(document.createElement("b"), span("quality-size", ""));
                bar.append(slider, span("ttl-fill", ""), span("quality-even", ""), span("quality-end", "Original"));
                bar.style.setProperty("--end", String(qualityPart(100)));
                const line = document.createElement("p");
                line.className = "quality-line";
                const piece = document.createElement("canvas");
                piece.setAttribute("role", "img");
                piece.setAttribute("aria-label", "A piece of the picture, at full size");
                const set = (to) => { if (to !== quality) { quality = to; paintChosen(); } };
                // For the pointer: the keys have the bar itself.
                const marks = span("quality-marks", "");
                marks.setAttribute("aria-hidden", "true");
                for (const at of QUALITY_MARKS) {
                    const mark = Object.assign(document.createElement("button"), { type: "button", tabIndex: -1, value: at, textContent: String(at) });
                    mark.style.setProperty("--part", String(qualityPart(at)));
                    mark.addEventListener("click", () => set(at));
                    marks.append(mark);
                }
                qualityBox.append(says, bar, marks, line, piece);
                const move = (to) => { movedAt = performance.now(); set(to); };
                slider.addEventListener("input", () => move(Number(slider.value)));
                dragBar(bar, slider, move, qualityAt);
                for (const end of ["pointerup", "pointercancel"]) bar.addEventListener(end, () => { movedAt = -Infinity; });
            }
            const slider = qualityBox.querySelector("input");
            const [size, beside] = [sizeNow(), besideOriginal()];
            if (even?.of !== ready.file) {
                even = { of: ready.file, at: null };
                findEven(ready.file, ready.still).catch(() => { /* then there is no line */ });
            }
            const line = qualityBox.querySelector(".quality-even");
            line.hidden = !evenAt() || evenAt() === 1 || evenAt() === QUALITY_TOP;
            if (!line.hidden) line.style.setProperty("--even", String(qualityPart(evenAt())));
            slider.value = String(quality);
            slider.setAttribute("aria-valuetext", [qualitySays(), size, beside?.join("")].filter(Boolean).join(", "));
            qualityBox.querySelector(".ttl-bar").style.setProperty("--part", String(qualityPart(quality)));
            qualityBox.querySelector(".ttl-bar").classList.toggle("whole", quality === QUALITY_TOP);
            for (const mark of qualityBox.querySelectorAll(".quality-marks button")) mark.classList.toggle("on", Number(mark.value) === quality);
            qualityBox.querySelector("b").textContent = qualitySays();
            // On a narrow phone without its end, or it would take a second line (app.css).
            qualityBox.querySelector(".quality-size").replaceChildren(size, ...(beside ? [`, ${beside[0]}`, span("quality-than", beside[1])] : []));
            sayQuality();
            paintPiece().catch(() => { /* only a look at it */ });
        };

        // Its line under the name: the size, and what it goes as. A menu where there
        // is a choice.
        const paintChosen = () => {
            const file = chosenFile();
            const line = attached.querySelector(".attached-line");
            if (!file || !line) return;
            sizeUp(file);
            const as = goesAsImage() ? "Image" : staysOriginal(file) ? "File" : "Cleaned File";
            const kind = cleanable(file) ? document.createElement("button") : span("attached-kind", as);
            if (cleanable(file)) {
                kind.type = "button";
                kind.className = "attached-as";
                kind.setAttribute("aria-haspopup", "menu");
                kind.setAttribute("aria-expanded", "false");
                kind.append(redraws() ? `${as}, ${qualitySays()}` : as, chevronIcon());
                kind.addEventListener("click", (event) => {
                    if (openedMenu?.opener === kind) closeMenu(true);
                    else openSetting(kind, "Share As", asItems(), event.detail === 0);
                });
            }
            const is = span("attached-is", "");
            is.append(span("attached-size", sizeNow()), " \u00b7 ", kind);
            line.replaceChildren(is);
            if (canLocate()) line.append(placeButton());
            if (takesDetails() && switchable().some((row) => row.label !== "Location")) line.append(detailsButton());
            if (redraws() && !redrawnNow()) redraw();
            paintQuality();
            if (ready?.caption && !captioned) setCaption(ready.caption);
            // An extension nobody changed follows what the file goes as.
            const input = nameInput();
            const typed = endIn(input.value);
            if (!named) setName(staysOriginal(file) ? ownName(file) : "", false);
            else if (input.value && input !== document.activeElement && newEnd === null && [endIn(file.name), TYPE_ENDS[file.type], ".jpeg", ".heic", ".jxl", ".webp"].includes(typed) && !sameEnd(typed, endOf(file))) setName(input.value.slice(0, -typed.length) + endOf(file));
            else setName(input.value);
            const image = !staysOriginal(file);
            const thumb = attached.querySelector(".attached-thumb");
            thumb.classList.toggle("as-sheet", !image);
            thumb.replaceChildren(image ? ready?.picture ?? imageIcon(22) : fileSheet(input.value || `x${typeEnd(file)}`));
            paintDetails();
            updateSubmitLabel();
        };
        const showChosen = () => {
            const file = chosenFile();
            composer.classList.toggle("has-file", !!file);
            attached.hidden = !file;
            if (!file) {
                limitTime(0);
                ready = preparing = null;
                originalBox.checked = false;
                attached.replaceChildren();
                redrawn = surface = sampled = even = null;
                paintQuality();
                paintDetails();
                updateSubmitLabel();
                return;
            }
            const words = document.createElement("span");
            words.className = "attached-words";
            words.append(nameField(file), span("attached-line", ""), captionField());
            named = located = captioned = keyworded = detailsOpen = false;
            along = new Set();
            newEnd = null;
            quality = QUALITY_TOP;
            redrawn = surface = sampled = even = null;
            if (qualityBox) { qualityBox.hidden = true; qualityBox.replaceChildren(); }
            const away = document.createElement("button");
            away.type = "button";
            away.className = "attached-remove";
            away.setAttribute("aria-label", `Remove ${file.name}`);
            away.title = "Remove";
            away.append(icon(10, "0 0 10 10", [["path", { ...round, d: "M1.5 1.5 8.5 8.5M8.5 1.5 1.5 8.5", "stroke-width": "1.8" }]]));
            away.addEventListener("click", () => { detach(); content.focus(); });
            attached.replaceChildren(span("attached-thumb", ""), words, away);
            setCaption("");
            if (ready?.file !== file) {
                ready = null;
                preparing = prepare(file).then((done) => {
                    // Unless another was chosen meanwhile.
                    if (chosenFile() !== file) return;
                    ready = done;
                    paintChosen();
                });
            }
            paintChosen();
        };
        // Refused here rather than after minutes of sending. The server checks too.
        const fits = (file) => {
            if (Number(fileInput.dataset.max) < 1000) {
                showFormError("There is no room for more files right now. Try again later.");
                return false;
            }
            if (file.size > Number(fileInput.dataset.max)) {
                showFormError(`${file.name} is ${humanSize(file.size)}, too large to share (the limit is ${fileInput.dataset.limit}).`);
                return false;
            }
            if (file.size === 0) {
                showFormError(`${file.name} is empty.`);
                return false;
            }
            return true;
        };
        const takeFiles = (files) => {
            clearFormError();
            if (sending || files.length === 0) return;
            startNew();
            if (files.length > 1) { showFormError("Share one file at a time."); return; }
            if (!fits(files[0])) return;
            originalBox.checked = false;
            fileInput.files = files;
            showChosen();
            submitBtn.focus();
        };
        // The link comes first, from its settings and the file's size, and works at
        // once: its page says how far the file is. Then the file is sent to it, which
        // goes on whatever else is done on this page. `uploads` holds the ones that
        // are not finished, by the history entry they are for.
        //
        // XMLHttpRequest, since fetch cannot say how much of it has been sent. `view`
        // is the picture its page shows for a photo few browsers draw.
        const NOT_CLEANED = 422; // uploads.rs
        // Once more, or as the original file for an image that could not be cleaned,
        // which takes its sender's word. Its details then all go, so none is picked.
        const sendAgain = (up) => {
            if (up.refused) {
                for (const of of ["keep", "keywords", "location"]) delete up.fields[of];
                up.fields.original = "true";
            }
            sendFile(up);
        };
        const againSays = (up) => (up.refused ? "Share as Original File" : "Try Again");
        const sendFile = (up) => {
            const body = new FormData();
            for (const [k, v] of Object.entries(up.fields)) body.append(k, v);
            // Its own name stays here unless it was chosen; the end says what it is.
            body.append("file", up.file, `file${endIn(up.file.name)}`);
            if (up.view) body.append("view", up.view, "view.jpeg");
            const xhr = new XMLHttpRequest();
            Object.assign(up, { xhr, part: 0, trouble: "", refused: false });
            xhr.open("PUT", `${API_BASE}/api/v0/files/${encodeURIComponent(up.entry.name)}`);
            xhr.setRequestHeader("Authorization", `Bearer ${up.entry.token}`);
            xhr.responseType = "json";
            xhr.upload.addEventListener("progress", (e) => {
                if (!e.lengthComputable) return;
                up.part = e.loaded / e.total;
                paintUpload(up);
            });
            const failed = (why) => { up.xhr = null; up.trouble = why; paintUpload(up); };
            xhr.addEventListener("load", () => {
                if (xhr.status === 200 && xhr.response?.file) { fileArrived(up, xhr.response.file); return; }
                if (xhr.status === 404) {
                    // Given up on by the server, after minutes without a byte.
                    uploads.delete(up.entry.id);
                    paintUpload(up);
                    markPanelWithdrawn(up.entry.name);
                    tombstone(up.entry, "deleted");
                    return;
                }
                up.refused = xhr.status === NOT_CLEANED;
                failed(xhr.response?.error || "Could not share the file.");
            });
            xhr.addEventListener("error", () => failed("The upload was cut off."));
            xhr.send(body);
            paintUpload(up);
        };
        // How it is going: in the made link's bubble while it shows this one, and in
        // the history's row.
        const paintUpload = (up) => {
            const going = uploads.has(up.entry.id);
            const well = document.querySelector(`.history-well[data-for="${up.entry.id}"]`);
            const size = well?.querySelector(".history-file-size");
            if (size) size.textContent = uploadSize(up.entry);
            const covered = well?.querySelector(".history-cover-size");
            if (covered) covered.textContent = `\u00b7 ${uploadSize(up.entry)}`;
            well?.parentElement.querySelector(".history-retry")?.remove();
            const retry = uploadRetry(up.entry);
            if (retry) well?.after(retry);
            const line = document.getElementById("result-sending");
            if (!line || panel.dataset.entry !== up.entry.id) return;
            line.hidden = !going;
            if (!going) { line.replaceChildren(); return; }
            let [bar, words, again] = line.children;
            if (!bar) {
                bar = document.createElement("progress");
                bar.max = 1;
                bar.setAttribute("aria-label", "Sent");
                words = span("sending-words", "");
                words.setAttribute("role", "status");
                again = document.createElement("button");
                again.type = "button";
                again.className = "redo-btn";
                line.replaceChildren(bar, words, again);
            }
            bar.value = up.part;
            bar.hidden = again.hidden = false;
            again.textContent = againSays(up);
            again.onclick = () => sendAgain(up);
            if (up.trouble) bar.hidden = true;
            else again.hidden = true;
            const say = up.refused ? up.trouble
                : up.trouble ? `${up.trouble} People see that at the link for now.`
                : up.part >= 1 ? "Finishing\u2026"
                    : "The link works already. It shows people how far the file is.";
            // Read out when it changes, so not at every percent.
            if (words.textContent !== say) words.textContent = say;
        };
        uploadSize = (it) => {
            const up = uploads.get(it.id);
            if (!up) return it.size ? humanSize(it.size) : "";
            if (up.trouble) return up.refused ? "Not shared" : "Cut off";
            return up.part < 1 ? `${Math.floor(up.part * 100)}% of ${humanSize(up.whole)}` : "Finishing\u2026";
        };
        uploadRetry = (it) => {
            const up = uploads.get(it.id);
            if (!up?.trouble) return null;
            const again = document.createElement("button");
            again.type = "button";
            again.className = "redo-btn history-retry";
            again.textContent = againSays(up);
            again.setAttribute("aria-label", `${againSays(up)}, ${up.entry.name}`);
            again.addEventListener("click", () => {
                // It goes away with the click, and the focus with it.
                again.closest(".history-item")?.querySelector(".history-dots")?.focus({ preventScroll: true });
                sendAgain(up);
            });
            return again;
        };
        stopUpload = (name) => {
            for (const up of uploads.values()) {
                if (up.entry.name !== name) continue;
                uploads.delete(up.entry.id);
                up.xhr?.abort();
                paintUpload(up);
            }
        };
        const fileArrived = (up, file) => {
            uploads.delete(up.entry.id);
            // The history may hold a copy of it by now, from another tab.
            const it = memHistory.find((one) => one.id === up.entry.id) ?? up.entry;
            const image = !!file.image;
            for (const one of new Set([it, up.entry])) {
                Object.assign(one, { size: file.size, image: image || undefined, thumb: image ? one.thumb : undefined });
                if (up.fields.name) one.snippet = file.name;
            }
            persistNow();
            renderHistory();
            paintUpload(up);
            if (panel.dataset.entry !== up.entry.id) return;
            paintKind(it, it.thumb);
            paintFile(file);
            const lost = (file.not_kept ?? []).map((name) => inWords(name.replace(/^(iptc|xmp):/, "")));
            const missing = lost.length ? `Could not be copied, and so removed: ${lost.join(", ")}.` : "";
            // The same words as views.rs `warned_note`.
            const warned = { program: "Whoever opens the link is told that it appears to be a program.", misnamed: "Its name does not match what is in it, and whoever opens the link is told so." }[file.warning];
            const notes = [resultNoteEl.textContent, missing, warned].filter(Boolean);
            resultNoteEl.textContent = notes.join(" ");
            resultNoteEl.hidden = !notes.length;
        };
        window.addEventListener("beforeunload", (event) => {
            if ([...uploads.values()].some((up) => up.xhr)) event.preventDefault();
        });

        const createFileLink = async (file) => {
            clearFormError();
            const uses = maxUses();
            const priv = isSecret();
            await preparing;
            if (sending || chosenFile() !== file) return;
            if (!await settleName()) { if (!asking) nameInput()?.focus(); return; }
            if (sending || chosenFile() !== file) return;
            // Also one too large to clean, as the form says before it is sent (fileNote).
            const original = originalBox.checked || (isPicture(file) && !cleanable(file));
            const fields = { original: String(original) };
            if (redraws() && !redrawnNow()) await redraw();
            if (sending || chosenFile() !== file) return;
            const blob = redrawnNow();
            if (blob) fields.redrawn = "true";
            const { file: sent, view } = toSend(file);
            const size = blob?.size ?? file.size;
            const whole = sent.size + (view?.size ?? 0);
            const name = nameInput().value.trim();
            if (name) fields.name = name;
            else fields.random_name = "true";
            const caption = captionInput().value.trim();
            if (caption) fields.caption = caption;
            if (located && canLocate()) fields.location = ready.location;
            if (keyworded && !original) fields.keywords = ready.keywords.join("\n");
            if (along.size && takesDetails()) fields.keep = [...along].join(",");
            const image = goesAsImage();
            const thumb = image && ready?.picture ? packThumb(ready.picture) : undefined;
            sending = true;
            attached.classList.add("sending");
            submitBtn.disabled = true;
            const creatingLabel = setTimeout(() => { submitBtn.textContent = "Creating\u2026"; }, 150);
            try {
                const asked = { size: whole, ttl_seconds: ttlSeconds(), max_uses: uses, secret: priv };
                if (name) asked.name = name;
                const resp = await fetch(`${API_BASE}/api/v0/uploads`, {
                    method: "POST",
                    headers: { "Content-Type": "application/json" },
                    body: JSON.stringify(asked),
                });
                const data = await resp.json().catch(() => ({}));
                if (!resp.ok) {
                    const all = Array.isArray(data.errors) ? data.errors.map((e) => e?.message).filter(Boolean) : [];
                    throw new Error(all.join("\n") || data.error || "Could not share the file.");
                }
                const entry = { url: data.url, name: data.name, kind: "file", uses, secret: priv, snippet: name || file.name, size, image: image || undefined, thumb, expires: data.expires_at, token: data.creator_token, terms: data.terms, created: Date.now() };
                addHistory(entry);
                const up = { entry, file: sent, view, fields, whole, xhr: null, part: 0, trouble: "" };
                uploads.set(entry.id, up);
                renderHistory();
                showReady({ ...entry, words: data.words }, thumb, []);
                scheduleTick();
                fileInput.value = "";
                sendFile(up);
            } catch (e) {
                showFormError(e.message);
            } finally {
                clearTimeout(creatingLabel);
                sending = false;
                attached.classList.remove("sending");
                submitBtn.disabled = false;
                showChosen();
            }
        };
        const setupFiles = () => {
            if (!fileInput) return;
            fileInput.addEventListener("change", () => {
                clearFormError();
                const file = chosenFile();
                originalBox.checked = false;
                if (file && !fits(file)) fileInput.value = "";
                showChosen();
                if (chosenFile()) submitBtn.focus();
            });
            // Anywhere on the page: a drop beside the composer would otherwise
            // leave the page to open the file.
            const carriesFiles = (event) => event.dataTransfer?.types.includes("Files");
            let depth = 0; // enter and leave come for every element crossed
            // The made link's bubble too, while it stands where the form was.
            const over = (on) => { for (const c of document.querySelectorAll(".composer")) c.classList.toggle("drop", on); };
            window.addEventListener("dragenter", (event) => { if (carriesFiles(event)) { depth += 1; over(true); } });
            window.addEventListener("dragleave", (event) => { if (carriesFiles(event)) { depth -= 1; if (depth <= 0) { depth = 0; over(false); } } });
            window.addEventListener("dragover", (event) => { if (carriesFiles(event)) event.preventDefault(); });
            window.addEventListener("drop", (event) => {
                if (!carriesFiles(event)) return;
                event.preventDefault();
                depth = 0;
                over(false);
                takeFiles(event.dataTransfer.files);
            });
            // A copied picture. Something copied with both text and a picture of
            // it, as spreadsheets do, pastes as the text.
            content.addEventListener("paste", (event) => {
                const data = event.clipboardData;
                if (!data?.files.length || data.types.includes("text/plain")) return;
                event.preventDefault();
                takeFiles(data.files);
            });
            // Pasted while the made link stands in the form's place.
            document.addEventListener("paste", (event) => {
                if (panel.hidden || !event.clipboardData?.files.length || event.clipboardData.types.includes("text/plain")) return;
                event.preventDefault();
                takeFiles(event.clipboardData.files);
            });
            showChosen(); // a file the browser kept over a reload
        };

        form.addEventListener("submit", (event) => {
            // Intercept for the in-place result; without JS this same form posts to
            // `POST /` and renders a result page instead.
            event.preventDefault();
            const file = chosenFile();
            if (sending) return;
            if (file) createFileLink(file);
            else createLink();
        });

        // Clear is hidden by CSS without JS, so here it only needs its handler.
        if (clearBtn) {
            clearBtn.addEventListener("click", () => {
                content.value = "";
                autosize();
                updateSubmitLabel();
                fieldMarks?.render();
                content.focus();
            });
        }

        // The next thing to share, pasted while a made link is in the way of the field.
        document.addEventListener("paste", (event) => {
            const text = event.clipboardData?.getData("text/plain");
            if (panel.hidden || !text) return;
            event.preventDefault();
            startNew();
            content.value = text;
            formBack();
            content.focus();
        });

        setupResultCopy(linkEl);
        enableQuietCopy(panel, linkEl);

        document.getElementById("history-persist")?.addEventListener("click", () => {
            warnArmed = persistEnabled; // warn only when saving is switched off
            setPersist(!persistEnabled);
            renderHistory();
        });

        document.getElementById("history-hide")?.addEventListener("click", hideAllOrShowPublic);
        setupWindowGrip();
        // Rows are fitted to the list's width (fitWells): again whenever it
        // changes, as when the window's edge is dragged or a collapsed list opens
        // (rows drawn while it was collapsed had no width to measure).
        const list = document.getElementById("history-list");
        if (list && typeof ResizeObserver === "function") {
            let width = 0;
            new ResizeObserver(([entry]) => {
                const w = Math.round(entry.contentRect.width);
                if (w !== width) { width = w; fitWells(); }
            }).observe(list);
        }
        // A font that arrives late changes what the rows measure: their
        // stacking, their cut and their marks.
        afterFonts(fitWells);

        document.getElementById("history-clear-open")?.addEventListener("click", () => {
            setClearMenu(true);
        });
        document.getElementById("history-clear")?.addEventListener("click", () => {
            // Tombstone every row (don't just empty the list) so the clear propagates to
            // other tabs instead of being undone by their in-memory copies.
            memHistory = memHistory.map(clearedMarker);
            persistNow();
            clearResultFor(memHistory.map((it) => it.id));
            setClearMenu(false);
            renderHistory();
        });
        document.getElementById("history-toggle")?.addEventListener("click", () => {
            setHistoryOpen(!historyOpen);
        });
        document.getElementById("history-clear-expired")?.addEventListener("click", () => {
            const cleared = [];
            memHistory = memHistory.map((it) => {
                if (!isExpired(it)) return it;
                cleared.push(it.id);
                return clearedMarker(it);
            });
            persistNow();
            clearResultFor(cleared);
            setClearMenu(false);
            renderHistory();
        });
        // Any click outside the head actions folds the Clear menu back up.
        document.addEventListener("click", (event) => {
            if (clearMenuOpen && !event.target.closest(".history-head-actions")) setClearMenu(false);
        });

        // Keyboard-shortcuts help: reveal the "?" corner button, name the modifier
        // keys for this platform, and open the dialog on click or a bare "?".
        const kbdHelp = document.getElementById("kbd-help");
        const kbdDialog = document.getElementById("kbd-dialog");
        if (kbdHelp && kbdDialog) {
            const isMac = /Mac|iPhone|iPad/.test(navigator.platform);
            for (const el of kbdDialog.querySelectorAll(".k-mod")) el.textContent = isMac ? "⌘" : "Ctrl";
            for (const el of kbdDialog.querySelectorAll(".k-alt")) el.textContent = isMac ? "⌥ Option" : "Alt";
            kbdHelp.hidden = false;
            kbdHelp.addEventListener("click", () => kbdDialog.showModal());
            // A click on the backdrop (the dialog element itself, not its content)
            // closes it, alongside the native Esc.
            kbdDialog.addEventListener("click", (event) => {
                if (event.target === kbdDialog) kbdDialog.close();
            });
            window.addEventListener("keydown", (event) => {
                if (event.key !== "?" || kbdDialog.open) return;
                if (event.target.closest("input, textarea")) return; // typing, not asking
                event.preventDefault();
                kbdDialog.showModal();
            });
        }

        autosize();
        updateSubmitLabel();
        fieldMarks = setupFieldMarks(content, (text) => !altHeld && detectKind(text) === "redirect");
        setupTtl();
        setupFiles();
        renderHistory();
        applyHistoryOpen(); // open by default on load (or the remembered state)
        applyWindowWidth(); // the pre-paint script set it already; this keeps them one
        content.focus();
    };

    // The no-JS result page: record the just-created link and return its fields.
    const recordResultPage = (linkEl) => {
        const url = linkEl.textContent.trim();
        if (!url) return null;
        // The terms receipt the server stamped on the result panel: version +
        // SHA-256 fingerprint of the terms this link was created under.
        const panel = document.getElementById("link-panel");
        const terms = panel?.dataset.termsVersion
            ? { version: panel.dataset.termsVersion, sha256: panel.dataset.termsSha256 }
            : null;
        const kind = { Redirect: "redirect", Text: "text" }[panel?.dataset.kind] ?? "file";
        // What the form posted, as the server echoed it onto the panel (already
        // cut short there); a redirect gets the scheme the server stored it with.
        const raw = panel?.dataset.snippet ?? "";
        const display = readDisplay(panel?.dataset.display);
        const entry = {
            url,
            // The name is the last path segment (minus any #fragment). No token on the
            // no-JS path, so this row can only be forgotten on device, not server-deleted.
            name: url.split("#")[0].split("/").pop(),
            kind,
            uses: panel?.dataset.type === "once" ? 1 : null,
            secret: panel?.dataset.type === "secret",
            snippet: raw ? snippetFor(kind, kind === "redirect" ? normalizeTarget(raw) : raw, display) : undefined,
            // The size of the whole contents, counted by the server, since the
            // snippet it echoed is cut short.
            chars: Number(panel?.dataset.chars) || undefined,
            lines: Number(panel?.dataset.lines) || undefined,
            size: Number(panel?.dataset.size) || undefined,
            image: panel?.dataset.image !== undefined || undefined,
            display,
            cast: readDisplay(panel?.dataset.cast),
            expires: panel?.dataset.expires ?? null,
            token: null,
            terms,
            created: Date.now(), // the result page loads at ~creation; grace runs from now
        };
        addHistory(entry);
        return entry;
    };

    // A selection in a row copies through the browser, which is exact unless
    // it spans a NUL's empty mark; only then is it rebuilt.
    document.addEventListener("copy", (event) => {
        const sel = window.getSelection();
        if (!sel || sel.isCollapsed || sel.rangeCount === 0) return;
        const range = sel.getRangeAt(0);
        const common = range.commonAncestorContainer;
        const el = common.nodeType === Node.ELEMENT_NODE ? common : common.parentElement;
        if (!el?.closest(".history-well-body")) return;
        const part = range.cloneContents();
        if (!part.querySelector("[data-cp]")) return;
        event.clipboardData.setData("text/plain", exactText(part));
        event.preventDefault();
    });

    // Another tab changed the shared store: adopt its history (merge, so neither tab's links
    // are lost) or reflect a persistence on/off flip. The merged render re-persists only if
    // this tab still has something extra (persistNow's no-op guard prevents a ping-pong).
    window.addEventListener("storage", (event) => {
        if (event.key === PINS_KEY || event.key === null) {
            readPins();
            renderHistory();
        }
        if (event.key === HISTORY_KEY) {
            if (!persistEnabled) return;
            memHistory = mergeHistories(memHistory, readStored());
            renderHistory();
            tickForgetGrace();
            scheduleTick();
        } else if (event.key === PERSIST_KEY) {
            persistEnabled = lsGet(PERSIST_KEY) === "1";
            if (persistEnabled) memHistory = mergeHistories(memHistory, readStored());
            renderHistory();
        }
    });

    // Come back to, after something was pinned on a page that was opened from here.
    window.addEventListener("pageshow", (event) => {
        if (!event.persisted) return;
        readPins();
        renderHistory();
    });

    // /demo: copies of the form's field, each holding a sample (sent as JSON,
    // since HTML cannot carry every character as written) and marked as the
    // form marks. They grow with their text; nothing here creates a link.
    const initDemo = (fields) => {
        for (const ta of fields) {
            try { ta.value = JSON.parse(ta.dataset.sample); } catch { /* keep the HTML text */ }
            const grow = () => {
                ta.style.height = "auto";
                ta.style.height = `${ta.scrollHeight}px`;
            };
            ta.addEventListener("input", grow);
            grow();
            setupFieldMarks(ta, (text) => detectKind(text) === "redirect");
        }
    };

    document.addEventListener("DOMContentLoaded", () => {
        loadPersisted();
        readPins();
        const demo = document.querySelectorAll("textarea.demo-field");
        if (document.getElementById("create-form")) {
            initCreate();
        } else if (demo.length) {
            initDemo(demo);
        } else {
            // Result page: turn the server-rendered meta into a live countdown, wire
            // copy + ⌘C, and select the link.
            const resultLink = document.getElementById("link-element");
            if (resultLink) {
                const entry = recordResultPage(resultLink);
                if (entry) {
                    const metaEl = document.getElementById("link-expiry");
                    if (metaEl) buildMeta(metaEl, typeOf(entry.uses, entry.secret), entry.expires);
                    setupResultCopy(resultLink);
                    setupResultActions(entry); // Preview only: the page carries no token
                    // Quiet ⌘C: focus the panel and copy on ⌘C without a visible selection.
                    const panel = document.getElementById("link-panel");
                    if (panel) {
                        enableQuietCopy(panel, resultLink);
                        panel.focus({ preventScroll: true });
                    }
                }
            }
        }
        tickForgetGrace(); // clear/arm any grace windows restored from localStorage
        scheduleTick();
    });
})();
