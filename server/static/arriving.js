// The page of a file that is still on its way (views.rs `arriving_page`): asks how
// far it has come, says so, and becomes the file's own page once it is there. The
// time left is worked out here, from how fast it came the last while.
(() => {
    "use strict";
    const box = document.getElementById("arriving");
    if (!box) return;
    const bar = box.querySelector("progress");
    const say = box.querySelector(".arriving-say");
    const left = box.querySelector(".arriving-left");
    const EVERY = 2000;
    const WINDOW = 20000; // how far back its speed is measured
    let seen = [];

    const timeLeft = (seconds) => {
        if (seconds < 10) return "A few seconds left";
        if (seconds < 55) return `About ${Math.ceil(seconds / 10) * 10} seconds left`;
        const minutes = Math.round(seconds / 60);
        if (minutes < 60) return minutes <= 1 ? "About a minute left" : `About ${minutes} minutes left`;
        const hours = Math.round(minutes / 60);
        return hours <= 1 ? "About an hour left" : `About ${hours} hours left`;
    };
    // Only when it changes: a screen reader reads it each time.
    const put = (el, text) => { if (el.textContent !== text) el.textContent = text; };

    const paint = ({ state, received, size }) => {
        const part = size > 0 ? Math.min(1, received / size) : 0;
        bar.value = part;
        box.dataset.state = state;
        if (state === "cut_off") {
            seen = [];
            put(say, "The upload was cut off");
            put(left, "Whoever sent it can try again for a few minutes. This page will show it if they do.");
            return;
        }
        if (state === "finishing") {
            put(say, "Almost there");
            put(left, "");
            return;
        }
        put(say, `Still uploading, ${Math.floor(part * 100)}%`);
        const now = Date.now();
        // Sent again from its beginning.
        if (seen.length && received < seen.at(-1).received) seen = [];
        seen.push({ at: now, received });
        seen = seen.filter((one) => now - one.at <= WINDOW);
        const [first] = seen;
        const speed = (received - first.received) / Math.max(1, now - first.at);
        put(left, now - first.at >= EVERY && speed > 0 ? timeLeft((size - received) / speed / 1000) : "");
    };

    let failed = 0;
    const ask = async () => {
        try {
            const res = await fetch(`${location.pathname.replace(/\/+$/, "")}/progress`, { cache: "no-store" });
            // There, or gone: this address now says which.
            if (res.status === 404) { location.reload(); return; }
            if (!res.ok) throw new Error(String(res.status));
            const now = await res.json();
            if (now.state === "ready") { location.reload(); return; }
            failed = 0;
            paint(now);
        } catch {
            // The network, most likely. Ask less and less often.
            failed = Math.min(failed + 1, 5);
        }
        setTimeout(ask, EVERY * (1 + failed));
    };
    setTimeout(ask, 500);
})();
