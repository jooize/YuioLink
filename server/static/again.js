// A revealed one-time link after a reload (server/src/again.rs). Its contents are
// gone from the server, and this keeps them in one of two ways, as its reader chose:
//
// - For a while: the page came with a locked copy. This tab keeps that, and the
//   server its key, in memory. A reload sends the copy back and gets the page again.
// - Pinned: this browser keeps the page itself, readable, until it is unpinned.
//
// It runs before the page's other script, which changes the page: a pinned copy is of
// the page as it came. It is on every link's page, since a name is used again and
// what an older link left pinned has to be found under it.
(() => {
    "use strict";
    const name = location.pathname.split("/")[1].replace(/\+$/, "").toLowerCase();
    const LOCKED = `yuiolink:again:${name}`;
    const WANTED = `yuiolink:pin:${name}`;
    const PINS = "yuiolink:pins";
    // The other scripts are beside this one, under the same version.
    const own = document.currentScript.src;
    const load = (script) => { if (script) import(own.replace("/again.js", `/${script}.js`)); };
    const byId = (id) => document.getElementById(id);
    const sheet = () => document.querySelector(".sheet-body");

    // Storage can be turned off, or full. Each says whether it did it.
    const keep = (store, key, value) => { try { window[store].setItem(key, value); return true; } catch { return false; } };
    const kept = (store, key) => { try { return window[store].getItem(key); } catch { return null; } };
    const drop = (store, key) => { try { window[store].removeItem(key); } catch { /* nothing was kept */ } };
    const pins = () => { try { return JSON.parse(kept("localStorage", PINS)) ?? {}; } catch { return {}; } };
    const putPin = (pin) => {
        const all = pins();
        if (pin) all[name] = pin;
        else delete all[name];
        if (Object.keys(all).length) return keep("localStorage", PINS, JSON.stringify(all));
        drop("localStorage", PINS);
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

    const button = (id, text) => Object.assign(document.createElement("button"), { type: "button", id, textContent: text });
    const makeNote = () => {
        const note = Object.assign(document.createElement("div"), { id: "revealed", className: "pv-revealed" });
        const say = Object.assign(document.createElement("p"), { id: "revealed-say" });
        const all = Object.assign(document.createElement("div"), { className: "pv-revealed-do" });
        all.append(button("revealed-forget", "Delete Now"), button("revealed-pin", ""));
        note.append(say, all);
        return note;
    };

    // The note under the contents, and its buttons. `page` is what a pin would keep.
    let ticking = 0;
    const wire = (page) => {
        const note = byId("revealed");
        const say = byId("revealed-say");
        const forget = byId("revealed-forget");
        const pin = byId("revealed-pin");
        const left = () => Math.ceil((Number(note.dataset.until ?? 0) - Date.now() / 1000) / 60);
        const put = (el, text) => { if (el.textContent !== text) el.textContent = text; };
        const paint = () => {
            const pinned = !!pins()[name];
            const minutes = left();
            if (minutes <= 0) drop("sessionStorage", LOCKED);
            put(say, pinned ? "Deleted from the server. A readable copy stays in this browser until you unpin it."
                : minutes > 0 ? `Deleted from the server. Reloading shows it again for ${minutes === 1 ? "one more minute" : `${minutes} more minutes`}.`
                    : "Deleted from the server. Reloading won\u2019t bring it back.");
            put(pin, pinned ? "Unpin" : "Pin in This Browser");
            pin.hidden = !pinned && !page;
            forget.hidden = minutes <= 0;
        };
        pin.addEventListener("click", () => {
            const done = putPin(pins()[name] ? null : page);
            paint();
            if (!done) put(say, "This browser would not keep it. Copy it instead.");
        });
        forget.addEventListener("click", async () => {
            // The copies first: they are here, whether or not the server answers.
            drop("sessionStorage", LOCKED);
            putPin(null);
            try { await fetch(`${location.pathname}/forget`, { method: "POST" }); } catch { /* without its copy the key opens nothing */ }
            location.reload();
        });
        clearInterval(ticking);
        ticking = setInterval(paint, 5000);
        window.addEventListener("pageshow", paint);
        return paint;
    };

    // The contents are on the page.
    const shown = (script) => {
        const page = {
            title: document.title,
            script,
            all: [...sheet().childNodes].filter((n) => n.id !== "revealed").map(toData),
        };
        const note = byId("revealed");
        const paint = wire(page);
        // Without the copy, what the note says would not be so.
        if (note.dataset.locked && !keep("sessionStorage", LOCKED, note.dataset.locked)) delete note.dataset.until;
        note.removeAttribute("data-locked");
        if (kept("sessionStorage", WANTED)) {
            drop("sessionStorage", WANTED);
            putPin(page);
        }
        paint();
    };

    const showPinned = () => {
        const pin = pins()[name];
        document.title = pin.title;
        sheet().classList.add("centered");
        sheet().replaceChildren(...pin.all.map(fromData), makeNote());
        wire(pin)();
        load(pin.script);
    };

    const openAgain = (locked) => {
        const ask = new XMLHttpRequest();
        ask.open("POST", `${location.pathname}/again`);
        // Parsed by the browser, without running anything in it.
        ask.responseType = "document";
        ask.addEventListener("load", () => {
            const got = ask.response?.getElementById("revealed") && ask.response.querySelector(".sheet-body");
            if (!got) {
                // The key is gone, or this copy is another's.
                drop("sessionStorage", LOCKED);
                location.reload();
                return;
            }
            const script = [...ask.response.scripts].map((s) => /\/(text|preview)\.js/.exec(s.getAttribute("src") ?? "")?.[1]).find(Boolean);
            document.title = ask.response.title;
            sheet().replaceWith(document.adoptNode(got));
            shown(script);
            load(script);
        });
        ask.addEventListener("error", () => { byId("again-here").firstElementChild.textContent = "The server did not answer. Reload to try again."; });
        ask.send(new URLSearchParams({ locked }));
    };

    const picker = byId("again-picker");
    if (picker) {
        picker.disabled = false;
        picker.form.addEventListener("submit", () => {
            drop("sessionStorage", WANTED);
            if (byId("again-pin").checked) keep("sessionStorage", WANTED, "1");
        });
    }

    const pinned = !!pins()[name];
    if (byId("again-here")) {
        const locked = kept("sessionStorage", LOCKED);
        if (locked) openAgain(locked);
        else if (pinned) showPinned();
        else {
            byId("again-here").hidden = true;
            byId("again-elsewhere").hidden = false;
            wire(null)();
            byId("revealed-say").hidden = true;
        }
    } else if (byId("revealed")) {
        shown(byId("text-body") ? "text" : "preview");
    } else if (document.querySelector(".error-code")) {
        drop("sessionStorage", LOCKED);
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
