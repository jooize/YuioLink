// What a one-time link showed, kept in this browser. The link is shown once: its
// contents went to this page and are gone from the server, and nothing here can have
// them back. The button in the corner pins them: this browser then keeps the page
// itself, readable, until it is unpinned. The front page lists what is pinned (app.js,
// `readPins`). Safari clears what a site's scripts keep after seven days of use without
// a visit.
//
// It runs before the page's other script, which changes the page: a pinned copy is of
// the page as it came. It is on every link's page, since a name is used again and
// what an older link left pinned has to be found under it.
(() => {
    "use strict";
    const name = location.pathname.split("/")[1].replace(/\+$/, "").toLowerCase();
    const PINS = "yuiolink:pins";
    // The other scripts are beside this one, under the same version.
    const own = document.currentScript.src;
    const load = (script) => { if (script) import(own.replace("/pin.js", `/${script}.js`)); };
    const byId = (id) => document.getElementById(id);
    const sheet = () => document.querySelector(".sheet-body");

    // Storage can be turned off, or full. Each says whether it did it.
    const keep = (value) => { try { localStorage.setItem(PINS, value); return true; } catch { return false; } };
    const kept = () => { try { return localStorage.getItem(PINS); } catch { return null; } };
    const drop = () => { try { localStorage.removeItem(PINS); } catch { /* nothing was kept */ } };
    const pins = () => { try { return JSON.parse(kept()) ?? {}; } catch { return {}; } };
    const putPin = (pin) => {
        const all = pins();
        if (pin) all[name] = pin;
        else delete all[name];
        if (Object.keys(all).length) return keep(JSON.stringify(all));
        drop();
        return true;
    };

    // The page as data, and back: [tag, whether it is a drawing, attributes, ...children].
    const SVG = "http://www.w3.org/2000/svg";
    const toData = (node) => (node.nodeType === Node.TEXT_NODE ? node.data : [
        node.localName, Number(node.namespaceURI === SVG),
        Object.fromEntries([...node.attributes].map((a) => [a.name, a.value])),
        ...[...node.childNodes].filter((n) => n.nodeType === Node.TEXT_NODE || n.nodeType === Node.ELEMENT_NODE).map(toData),
    ]);
    const fromData = (data) => {
        if (typeof data === "string") return data;
        const [tag, drawn, attributes, ...children] = data;
        const el = drawn ? document.createElementNS(SVG, tag) : document.createElement(tag);
        for (const [key, value] of Object.entries(attributes)) el.setAttribute(key, value);
        el.append(...children.map(fromData));
        return el;
    };

    // As in views.rs (`revealed_note`).
    const GONE = "Deleted from the server. Reloading won\u2019t bring it back. Copy it, or pin it, to keep it.";
    const PINNED = "This browser keeps a readable copy until you unpin it. Safari clears it after a week without use.";
    const button = (id, text) => Object.assign(document.createElement("button"), { type: "button", id, textContent: text });
    const makeNote = () => {
        const note = Object.assign(document.createElement("div"), { id: "revealed", className: "pv-revealed" });
        const says = Object.assign(document.createElement("div"), { className: "pv-revealed-says" });
        says.append(...[["revealed-say", GONE], ["revealed-pinned", PINNED]].map(([id, textContent]) => Object.assign(document.createElement("p"), { id, textContent })));
        note.append(says);
        return note;
    };

    // The note under the contents, and the pin. `page` is what it would keep.
    const wire = (page) => {
        const say = byId("revealed-say");
        const sayPinned = byId("revealed-pinned");
        const pin = byId("revealed-pin");
        const paint = () => {
            const pinned = !!pins()[name];
            // One of the two, in the same place (app.css): nothing under them moves.
            say.classList.toggle("unsaid", pinned);
            sayPinned.classList.toggle("unsaid", !pinned);
            pin?.setAttribute("aria-pressed", String(pinned));
            if (pin) pin.title = pinned ? "Unpin" : "Pin in This Browser";
        };
        pin?.addEventListener("click", () => {
            const done = putPin(pins()[name] ? null : { ...page, at: Date.now() });
            paint();
            if (!done) say.textContent = "This browser would not keep it. Copy it instead.";
        });
        window.addEventListener("pageshow", paint);
        // Unpinned on the front page, in another tab.
        window.addEventListener("storage", (event) => { if (event.key === PINS || event.key === null) paint(); });
        paint();
    };

    // The contents are on the page.
    const shown = (script) => wire({
        title: document.title,
        // As it is written, for the list: the address may have it otherwise.
        name: document.querySelector(".pv-name").textContent,
        script,
        all: [...sheet().childNodes].filter((n) => n.id !== "revealed").map(toData),
    });

    const showPinned = () => {
        const pin = pins()[name];
        document.title = pin.title;
        sheet().classList.add("centered");
        const note = makeNote();
        sheet().replaceChildren(...pin.all.map(fromData), note);
        // Where it was on the page as it came (views.rs).
        sheet().querySelector(":scope > .pv-caution")?.before(note);
        wire(pin);
        load(pin.script);
    };

    const pinned = !!pins()[name];
    if (byId("revealed")) {
        shown(byId("text-body") ? "text" : "preview");
    } else if (document.querySelector(".error-code")) {
        // The page says that the link is gone, which it is but for what is pinned.
        if (pinned) showPinned();
    } else if (pinned) {
        // The name leads to another link now.
        const line = Object.assign(document.createElement("div"), { className: "pv-revealed" });
        const say = Object.assign(document.createElement("p"), { textContent: "Something from an older link with this name is pinned in this browser." });
        const all = Object.assign(document.createElement("div"), { className: "pv-revealed-do" });
        const show = button("pinned-show", "Show It");
        const unpin = button("pinned-drop", "Unpin");
        show.addEventListener("click", showPinned);
        unpin.addEventListener("click", () => { putPin(null); line.remove(); });
        all.append(show, unpin);
        line.append(say, all);
        sheet().append(line);
    }
})();
