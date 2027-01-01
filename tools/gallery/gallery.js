// The gallery: each page in a frame of its own, live. One is brought up at a
// time, since they share the cookies that say who is visiting.

import { GROUPS } from "./pages.js";
import { visit, visitor, restore } from "./make.js";

const START = 560; // a frame's height before its page is known
const MOST = 1500; // a longer page scrolls in its frame
const PATIENCE = 10000;
const PINS = "yuiolink:pins"; // again.js

const $ = (id) => document.getElementById(id);
const el = (tag, props = {}, ...children) => {
    const e = Object.assign(document.createElement(tag), props);
    e.append(...children);
    return e;
};
const pause = (ms) => new Promise((r) => { setTimeout(r, ms); });
async function until(what, test) {
    const end = Date.now() + PATIENCE;
    for (;;) {
        const got = test();
        if (got) return got;
        if (Date.now() > end) throw new Error(`Waited in vain for ${what}`);
        await pause(30);
    }
}

// --- the look --------------------------------------------------------------
// A frame follows the system, whatever this page says. So the conditions in its
// style sheet are rewritten instead, which every browser allows here.
const DARK = "(prefers-color-scheme: dark)";
const conditions = new WeakMap();
function dress(doc) {
    const dark = $("look").value === "dark";
    const walk = (rules) => {
        for (const rule of rules) {
            const said = conditions.get(rule) ?? rule.media?.mediaText;
            if (said?.includes(DARK)) {
                conditions.set(rule, said);
                rule.media.mediaText = said.replaceAll(DARK, dark ? "(min-width: 0px)" : "(max-width: 0px)");
            }
            if (rule.cssRules) walk(rule.cssRules);
        }
    };
    for (const sheet of doc.styleSheets) walk(sheet.cssRules);
    doc.documentElement.style.colorScheme = dark ? "dark" : "light";
}

// --- one page --------------------------------------------------------------
class Page {
    constructor(spec, id) {
        this.spec = spec;
        this.where = el("a", { target: "_blank", title: "Open in a tab" });
        this.view = el("div", { className: "view" });
        const again = el("button", { type: "button", textContent: "Reload", onclick: () => queue(this) });
        this.card = el("article", { className: "page", id },
            el("div", { className: "page-head" }, el("h3", { textContent: spec.name }), this.where, again),
            this.view);
        this.entry = el("a", { href: `#${id}`, textContent: spec.name });
        // Worked by hand, a page's requests come from its own visitor again.
        this.card.addEventListener("pointerenter", () => { if (!busy && this.who) restore(this.who); });
        this.size();
    }

    async load() {
        this.state("loading");
        this.watch?.disconnect();
        try {
            visit(this.spec.as);
            this.who = visitor();
            const target = await this.spec.open();
            await (this.spec.image ? this.picture(target) : this.frame(target));
            this.state("ready");
        } catch (e) {
            this.view.prepend(el("p", { className: "why", textContent: e.message }));
            this.state("failed");
        }
    }

    state(s) {
        this.card.dataset.state = s;
        this.entry.classList.toggle("failed", s === "failed");
    }

    async picture(src) {
        const img = el("img", { src, alt: "" });
        this.view.replaceChildren(img);
        this.at(src);
        await img.decode();
    }

    async frame(target) {
        const f = el("iframe", { title: this.spec.name, name: `f-${this.card.id}` });
        this.height = START;
        // Forms work and this gallery still reaches it; its scripts do not run.
        if (this.spec.script === false) f.setAttribute("sandbox", "allow-same-origin allow-forms");
        this.iframe = f;
        this.view.replaceChildren(f);
        this.size();
        if (typeof target === "string") f.src = target;
        else {
            const form = el("form", { method: "post", action: target.post, target: f.name, hidden: true });
            for (const [name, value] of Object.entries(target.fields)) form.append(el("input", { type: "hidden", name, value }));
            document.body.append(form);
            form.submit();
            form.remove();
        }
        await until("the page", () => {
            const at = f.contentWindow?.location.href;
            return at && at !== "about:blank" && f.contentDocument.readyState === "complete";
        });
        // From here on, also for wherever it is taken by hand.
        this.arrived();
        f.addEventListener("load", () => this.arrived());
        if (this.spec.steps) {
            const calm = still(f.contentWindow);
            try {
                await this.spec.steps(hands(f));
            } finally {
                await pause(60);
                calm();
            }
        }
        this.fit();
    }

    arrived() {
        const doc = this.iframe.contentDocument;
        if (!doc) return; // another site's page
        this.at(this.iframe.contentWindow.location.pathname);
        dress(doc);
        ownPins(this.iframe.contentWindow);
        this.watch?.disconnect();
        this.watch = new ResizeObserver(() => this.fit());
        this.watch.observe(doc.body);
        this.fit();
    }

    at(path) {
        this.where.href = path;
        this.where.textContent = path;
    }

    fit() {
        const doc = this.iframe?.contentDocument;
        if (!doc) return;
        const need = Math.min(MOST, doc.documentElement.scrollHeight);
        if (need > this.height) {
            this.height = need;
            this.size();
        }
    }

    size() {
        const width = Number($("width").value);
        const scale = Number($("scale").value);
        this.card.style.width = `${width * scale + 2}px`;
        if (!this.iframe) return;
        this.view.style.height = `${this.height * scale + 2}px`;
        Object.assign(this.iframe.style, { width: `${width}px`, height: `${this.height}px`, transform: `scale(${scale})` });
    }
}

/** Lets a page see only what was pinned when it came and what it pins itself: they
    are all in one browser here, and each should look as it does alone. */
function ownPins(win) {
    const all = win.localStorage;
    let own = all.getItem(PINS);
    const value = {
        getItem: (key) => (key === PINS ? own : all.getItem(key)),
        setItem(key, to) { all.setItem(key, to); if (key === PINS) own = to; },
        removeItem(key) { all.removeItem(key); if (key === PINS) own = null; },
    };
    Object.defineProperty(win, "localStorage", { value, configurable: true });
}

/** Keeps a page being worked from scrolling the gallery to itself. */
function still(win) {
    const own = win.HTMLElement.prototype;
    const { focus } = own;
    own.focus = function (options) { focus.call(this, { ...options, preventScroll: true }); };
    return () => { own.focus = focus; };
}

/** What a page's steps can do to it. */
function hands(f) {
    // Asked for each time: a step can lead to another page.
    const doc = () => f.contentDocument;
    const win = f.contentWindow;
    const find = (selector, words) => {
        const e = [...doc().querySelectorAll(selector)].find((x) => !words || x.textContent.includes(words));
        if (!e) throw new Error(`There is no ${selector} here`);
        return e;
    };
    return {
        click: (selector, words) => find(selector, words).click(),
        type(selector, value) {
            const e = find(selector);
            e.value = value;
            e.dispatchEvent(new win.Event("input", { bubbles: true }));
        },
        async attach(selector, name, content) {
            const e = find(selector);
            const all = new win.DataTransfer();
            all.items.add(new win.File([content], name, { type: { png: "image/png", jpeg: "image/jpeg", heic: "image/heic", pdf: "application/pdf" }[name.split(".").pop()] ?? "" }));
            e.files = all.files;
            e.dispatchEvent(new win.Event("change", { bubbles: true }));
        },
        path: () => win.location.pathname,
        reload: () => win.location.reload(),
        go: (path) => win.location.assign(path),
        shown: (selector) => until(`${selector} on the page`, () => doc().querySelector(selector)?.getClientRects().length > 0),
    };
}

// --- staying put -----------------------------------------------------------
// A page that takes the focus as it opens is scrolled to by the browser. Only
// the person looking scrolls the gallery while its pages come up.
const list = $("pages");
let stay = 0;
let moved = 0;
for (const kind of ["wheel", "touchmove", "pointerdown", "keydown"]) {
    addEventListener(kind, () => { moved = Date.now(); }, { capture: true, passive: true });
}
list.addEventListener("scroll", () => {
    if (!busy || Date.now() - moved < 1000) stay = list.scrollTop;
    else if (list.scrollTop !== stay) list.scrollTop = stay;
});

// --- all of them -----------------------------------------------------------
const pages = [];
let waiting = [];
let busy = false;
async function queue(...more) {
    waiting = waiting.filter((p) => !more.includes(p)).concat(more);
    if (busy) return;
    busy = true;
    while (waiting.length) {
        const page = waiting.shift();
        tell();
        await page.load();
    }
    busy = false;
    tell();
}
function tell() {
    const failed = pages.filter((p) => p.card.dataset.state === "failed").length;
    const left = waiting.length + (busy ? 1 : 0);
    $("state").textContent = left ? `${pages.length - left} of ${pages.length}` : `${pages.length} pages${failed ? `, ${failed} failed` : ""}`;
    $("state").classList.toggle("bad", failed > 0);
    document.documentElement.dataset.state = left ? "loading" : "ready";
}

GROUPS.forEach(([title, specs], g) => {
    const row = el("div");
    $("index").append(el("h2", { textContent: title }));
    for (const [i, spec] of specs.entries()) {
        const page = new Page(spec, `p${g + 1}-${i + 1}`);
        pages.push(page);
        row.append(page.card);
        $("index").append(page.entry);
    }
    $("pages").append(el("section", {}, el("h2", { textContent: title }), row));
});

$("look").value = matchMedia(DARK).matches ? "dark" : "light";
for (const id of ["width", "look", "scale"]) {
    const kept = sessionStorage.getItem(`gallery:${id}`);
    if (kept) $(id).value = kept;
    $(id).addEventListener("change", () => {
        sessionStorage.setItem(`gallery:${id}`, $(id).value);
        for (const page of pages) {
            if (id === "look") {
                if (page.iframe?.contentDocument) dress(page.iframe.contentDocument);
                continue;
            }
            if (id === "width") page.height = START;
            page.size();
            page.fit();
        }
    });
}
for (const page of pages) page.size();
// All of them start with nothing pinned.
const all = () => {
    localStorage.removeItem(PINS);
    queue(...pages);
};
$("again").addEventListener("click", all);
all();
