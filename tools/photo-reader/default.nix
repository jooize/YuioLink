# server/static/photo.js and the licenses of what is in it, from the packages'
# own npm releases. esbuild comes from the pinned nixpkgs.
{ runCommand, fetchurl, esbuild }:

let
  exifreader = {
    version = "4.60.1";
    src = fetchurl {
      url = "https://registry.npmjs.org/exifreader/-/exifreader-4.60.1.tgz";
      hash = "sha512-SVVrSIUXUm+Zh1i2YWpgcXy8mczHCvTFxU01umA9eCufKNxk7bhPvMBEitPHhu5V9m8BU1oT9OiHC3pmopyIag==";
    };
  };
  xmldom = {
    version = "0.9.12";
    src = fetchurl {
      url = "https://registry.npmjs.org/@xmldom/xmldom/-/xmldom-0.9.12.tgz";
      hash = "sha512-5AXjrcMClTryPe9LgZrygpB1lj7s0S9E0+W+AHaVKAVyHanafK86iPSvG5xHVSp/jC+VH1UXu0TAEmY279xH7A==";
    };
  };
  # MPL-2.0 section 3.2: whoever gets the built form is told where the source is.
  banner = "/*! ExifReader ${exifreader.version} (MPL-2.0), source: ${exifreader.src.url} | xmldom ${xmldom.version} (MIT), source: ${xmldom.src.url} | full terms: /license */";
in
runCommand "yuiolink-photo-reader" { nativeBuildInputs = [ esbuild ]; } ''
  mkdir -p node_modules/exifreader node_modules/@xmldom/xmldom $out
  tar xzf ${exifreader.src} --strip-components=1 -C node_modules/exifreader
  tar xzf ${xmldom.src} --strip-components=1 -C node_modules/@xmldom/xmldom
  cp ${./entry.js} entry.js

  esbuild entry.js --bundle --minify --format=esm --target=es2020 \
    --banner:js=${"'" + banner + "'"} --outfile=$out/photo.js

  {
    echo "ExifReader ${exifreader.version}, under the Mozilla Public License 2.0."
    echo "Source: ${exifreader.src.url}"
    echo
    cat node_modules/exifreader/LICENSE
    echo
    echo "-------------------------------------------------------------------------------"
    echo
    echo "xmldom ${xmldom.version}, under the MIT License."
    echo "Source: ${xmldom.src.url}"
    echo
    cat node_modules/@xmldom/xmldom/LICENSE
  } > $out/LICENSE.txt
''
