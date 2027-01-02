// A revealed one-time link after a reload (server/src/again.rs). Its contents are
// gone from the server, and this keeps them in two ways:
//
// - For ten minutes: the page came with a locked copy. This tab keeps that, and the
//   server its key, in memory. A reload says that the link is gone, and then this sends
//   the copy back and gets the page again. There is no cookie for it.
// - Pinned, by the button in the corner: this browser keeps the page itself, readable,
//   until it is unpinned. The front page lists what is pinned (app.js, `readPins`).
//   Safari clears what a site's scripts keep after seven days of use without a visit.
//
// It runs before the page's other script, which changes the page: a pinned copy is of
// the page as it came. It is on every link's page, since a name is used again and
// what an older link left pinned has to be found under it.
(() => {
    "use strict";
    const name = location.pathname.split("/")[1].replace(/\+$/, "").toLowerCase();
    const LOCKED = `yuiolink:again:${name}`;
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

    // As in views.rs (`revealed_note`).
    const PINNED = "This browser keeps a readable copy until you unpin it. Safari clears it after a week without use.";
    const button = (id, text) => Object.assign(document.createElement("button"), { type: "button", id, textContent: text });
    const makeNote = () => {
        const note = Object.assign(document.createElement("div"), { id: "revealed", className: "pv-revealed" });
        const says = Object.assign(document.createElement("div"), { className: "pv-revealed-says" });
        says.append(...["revealed-say", "revealed-pinned"].map((id) => Object.assign(document.createElement("p"), { id })));
        says.lastChild.textContent = PINNED;
        note.append(says);
        return note;
    };

    // The note under the contents, and its buttons. `page` is what a pin would keep.
    let ticking = 0;
    const wire = (page) => {
        const note = byId("revealed");
        const say = byId("revealed-say");
        const sayPinned = byId("revealed-pinned");
        const forget = byId("revealed-forget");
        const pin = byId("revealed-pin");
        const left = () => Math.ceil((Number(note.dataset.until ?? 0) - Date.now() / 1000) / 60);
        const put = (el, text) => { if (el.textContent !== text) el.textContent = text; };
        const paint = () => {
            const pinned = !!pins()[name];
            const minutes = left();
            if (minutes <= 0) drop("sessionStorage", LOCKED);
            put(say, minutes > 0 ? `Deleted from the server. Reloading shows it again for ${minutes === 1 ? "one more minute" : `${minutes} more minutes`}.`
                : "Deleted from the server. Reloading won\u2019t bring it back.");
            // One of the two, in the same place (app.css): nothing under them moves.
            say.classList.toggle("unsaid", pinned);
            sayPinned.classList.toggle("unsaid", !pinned);
            pin?.setAttribute("aria-pressed", String(pinned));
            if (pin) pin.title = pinned ? "Unpin" : "Pin in This Browser";
            // Its room stays too, when the time is up while someone reads.
            if (forget) forget.style.visibility = minutes > 0 ? "" : "hidden";
        };
        pin?.addEventListener("click", () => {
            const done = putPin(pins()[name] ? null : { ...page, at: Date.now() });
            paint();
            if (!done) put(say, "This browser would not keep it. Copy it instead.");
        });
        forget?.addEventListener("click", async () => {
            // The copies first: they are here, whether or not the server answers.
            const locked = kept("sessionStorage", LOCKED);
            drop("sessionStorage", LOCKED);
            putPin(null);
            try { if (locked) await fetch(`${location.pathname}/forget`, { method: "POST", body: new URLSearchParams({ locked }) }); } catch { /* without its copy the key opens nothing */ }
            location.reload();
        });
        clearInterval(ticking);
        ticking = setInterval(paint, 5000);
        window.addEventListener("pageshow", paint);
        // Unpinned on the front page, in another tab.
        window.addEventListener("storage", (event) => { if (event.key === PINS || event.key === null) paint(); });
        return paint;
    };

    // The contents are on the page.
    const shown = (script) => {
        const page = {
            title: document.title,
            // As it is written, for the list: the address may have it otherwise.
            name: document.querySelector(".pv-name").textContent,
            script,
            all: [...sheet().childNodes].filter((n) => n.id !== "revealed").map(toData),
        };
        const note = byId("revealed");
        const paint = wire(page);
        // Without the copy, what the note says would not be so.
        if (note.dataset.locked && !keep("sessionStorage", LOCKED, note.dataset.locked)) delete note.dataset.until;
        note.removeAttribute("data-locked");
        paint();
    };

    const showPinned = () => {
        const pin = pins()[name];
        document.title = pin.title;
        sheet().classList.add("centered");
        const note = makeNote();
        sheet().replaceChildren(...pin.all.map(fromData), note);
        // Where it was on the page as it came (views.rs).
        sheet().querySelector(":scope > .pv-caution")?.before(note);
        wire(pin)();
        load(pin.script);
    };

    // The page says that the link is gone, which it is for anyone without the copy.
    const openAgain = (locked) => {
        const gone = [...sheet().childNodes];
        const wait = Object.assign(document.createElement("div"), { className: "block-text" });
        wait.append(Object.assign(document.createElement("p"), { textContent: "Opening it again\u2026" }));
        sheet().replaceChildren(...gone.filter((n) => n.matches?.(".home-chip")), wait);
        const ask = new XMLHttpRequest();
        ask.open("POST", `${location.pathname}/again`);
        // Parsed by the browser, without running anything in it.
        ask.responseType = "document";
        ask.addEventListener("load", () => {
            const got = ask.response?.getElementById("revealed") && ask.response.querySelector(".sheet-body");
            if (!got) {
                // The key is gone, or this copy is another's.
                drop("sessionStorage", LOCKED);
                if (pins()[name]) showPinned();
                else sheet().replaceChildren(...gone);
                return;
            }
            const script = [...ask.response.scripts].map((s) => /\/(text|preview)\.js/.exec(s.getAttribute("src") ?? "")?.[1]).find(Boolean);
            document.title = ask.response.title;
            sheet().replaceWith(document.adoptNode(got));
            shown(script);
            load(script);
        });
        ask.addEventListener("error", () => { wait.firstChild.textContent = "The server did not answer. Reload to try again."; });
        ask.send(new URLSearchParams({ locked }));
    };

    // Revealing asks for reloads to work, as this is here to keep the copy.
    const ask = byId("again-ask");
    if (ask) ask.disabled = false;

    const pinned = !!pins()[name];
    if (byId("revealed")) {
        shown(byId("text-body") ? "text" : "preview");
    } else if (document.querySelector(".error-code")) {
        const locked = kept("sessionStorage", LOCKED);
        if (locked) openAgain(locked);
        else if (pinned) showPinned();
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
