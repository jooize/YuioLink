// What server/static/photo.js is built from (build.bash): ExifReader with only
// the parts that say what a photo tells of itself. app.js decides what to make
// of it (readDetails).
import { DOMParser, onErrorStopParsing } from "@xmldom/xmldom";
import { createReader } from "exifreader/core";
import { avif, heic, jpeg, png, webp } from "exifreader/formats";
import { gps, xmp } from "exifreader/groups";
import { ImageDescription } from "exifreader/tags/exif";
import { CaptionAbstract } from "exifreader/tags/iptc";

const reader = createReader({
    formats: [avif, heic, jpeg, png, webp],
    groups: [gps, xmp],
    tags: [ImageDescription, CaptionAbstract],
    // Not the browser's own parser: that one takes no plain string under the
    // site's `require-trusted-types-for 'script'` (security.rs).
    domParser: new DOMParser({ onError: onErrorStopParsing }),
});

export const read = (file) => reader.load(file);
