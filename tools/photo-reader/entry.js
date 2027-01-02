// What server/static/photo.js is built from (build.bash): ExifReader with the
// parts that say what a photo tells of itself. app.js decides what to make of it
// (readDetails).
import { DOMParser, onErrorStopParsing } from "@xmldom/xmldom";
import { createReader } from "exifreader/core";
import { avif, heic, jpeg, jxl, png, webp } from "exifreader/formats";
import { exif, gps, iptc, xmp } from "exifreader/groups";

const reader = createReader({
    formats: [avif, heic, jpeg, jxl, png, webp],
    // All of these, since the form lists everything that is found.
    groups: [exif, gps, iptc, xmp],
    // Not the browser's own parser: that one takes no plain string under the
    // site's `require-trusted-types-for 'script'` (security.rs).
    domParser: new DOMParser({ onError: onErrorStopParsing }),
});

export const read = (file) => reader.load(file);
