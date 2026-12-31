// What the pages need: links, files and invites, made through the site's own API.

const read = async (res) => {
    if (!res.ok) throw new Error(`${res.status} from ${new URL(res.url).pathname}: ${(await res.text()).slice(0, 200)}`);
    return res;
};

/** Makes a link and returns its path; with `withdraw`, takes it back again. */
export async function link(body, { withdraw = false } = {}) {
    const made = await (await read(await fetch("/api/v0/links", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify(body),
    }))).json();
    if (withdraw) {
        await read(await fetch(`/api/v0/links/${made.name}`, {
            method: "DELETE",
            headers: { authorization: `Bearer ${made.creator_token}` },
        }));
    }
    return `/${made.name}`;
}

/** A JPEG of a picture, as the form makes one of a HEIC photo. */
export const jpeg = (content) => async () => {
    const picture = await createImageBitmap(new Blob([await content()]));
    const canvas = Object.assign(document.createElement("canvas"), { width: picture.width, height: picture.height });
    canvas.getContext("2d").drawImage(picture, 0, 0);
    return new Promise((done) => { canvas.toBlob(done, "image/jpeg", 0.92); });
};

/** Shares a file, with `view` as the picture to show for it, and returns its
 * link's path. The sender is always trusted. */
export async function file(name, content, fields = {}, view = null) {
    const body = new FormData();
    for (const [k, v] of Object.entries(fields)) body.append(k, String(v));
    body.append("file", new File([await content()], name));
    if (view) body.append("view", await view(), "view.jpeg");
    const back = visitor();
    visit("trusted");
    try {
        const made = await (await read(await fetch("/api/v0/files", { method: "POST", body }))).json();
        return `/${made.name}`;
    } finally {
        restore(back);
    }
}

/** Makes a link whose file does not come, and returns its path; with `cut`, its
 * file begins to and is broken off. */
export async function announce(body, { cut = false } = {}) {
    const back = visitor();
    visit("trusted");
    try {
        const made = await (await read(await fetch("/api/v0/uploads", {
            method: "POST",
            headers: { "content-type": "application/json" },
            body: JSON.stringify(body),
        }))).json();
        if (cut) {
            const form = new FormData();
            form.append("file", new File([new Uint8Array(body.size)], body.name));
            await new Promise((done) => {
                const xhr = new XMLHttpRequest();
                xhr.open("PUT", `/api/v0/files/${made.name}`);
                xhr.setRequestHeader("authorization", `Bearer ${made.creator_token}`);
                xhr.upload.addEventListener("progress", () => xhr.abort());
                xhr.addEventListener("loadend", done);
                xhr.send(form);
            });
        }
        return `/${made.name}`;
    } finally {
        restore(back);
    }
}

export const sample = (name) => async () => (await read(await fetch(`samples/${name}`))).arrayBuffer();
export const bytes = (s) => async () => Uint8Array.from(s, (c) => c.charCodeAt(0));
export const text = (lines) => Array.from({ length: lines }, (_, i) => `Line ${i + 1} of a text that goes on for a while.`).join("\n");

export const invite = {
    path: async () => (await (await read(await fetch("invite.txt"))).text()).trim(),
    async accept() {
        const page = await (await read(await fetch("/invite"))).text();
        if (page.includes("You Can Share Files")) return;
        await read(await fetch(await invite.path(), { method: "POST" }));
    },
};

// --- who is visiting -------------------------------------------------------
// The Caddyfile reads these two cookies: the address a request is said to come
// from, and whether the browser's pass goes along.

const NETS = { trusted: "192.0.2", stranger: "203.0.113", invited: "203.0.113", busy: "198.51.100" };
const setCookie = (name, value) => { document.cookie = `${name}=${value}; path=/; secure; samesite=lax`; };
const cookie = (name) => document.cookie.split("; ").find((c) => c.startsWith(`${name}=`))?.slice(name.length + 1) ?? "";

/** A new address each time: the site limits how many links one may make. */
export function visit(as = "trusted") {
    setCookie("gallery_ip", `${NETS[as]}.${1 + Math.floor(Math.random() * 254)}`);
    setCookie("gallery_invited", as === "invited" ? "1" : "0");
}
export const visitor = () => [cookie("gallery_ip"), cookie("gallery_invited")];
export function restore([ip, invited]) {
    setCookie("gallery_ip", ip);
    setCookie("gallery_invited", invited);
}
