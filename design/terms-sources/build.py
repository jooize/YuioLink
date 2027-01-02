"""Draws design/terms-sources/index.html: the terms in AsciiDoc as two readers see them.
usage: nix run nixpkgs#asciidoctor -- -e -S secure -o - terms.adoc | python3 build.py"""
import html, pathlib, re, sys
here = pathlib.Path(__file__).parent
text = (here / "terms.adoc").read_text()
page = sys.stdin.read()
# A citation is small and raised; "[3]" stays what Asciidoctor wrote.
page = re.sub(r'<a href="#(\w+)">\[(\d+)\]</a>', r'<a class="ref" id="from-\1" href="#\1" title="Where the code does this">\2</a>', page)
page = re.sub(r'\s+(<a class="ref")', r'\1', page)
# In the list: what it is, as the link.
page = re.sub(r'<a id="(\w+)"></a>\[(\d+)\] (.*?):\s*<a href="([^"]*?/v[\d.]+/([^"#]*)#L(\d+))"[^>]*>.*?</a>',
              r'<span class="n" id="\1">\2</span> <a href="\4">\3</a> <code>\5, line \6</code>', page, flags=re.S)
plain = html.escape(text, quote=False)
(here / "index.html").write_text(f"""<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>Terms with the code beside them</title><style>
:root {{ color-scheme: light dark; --bg: light-dark(#e4e8fb, #14151f); --card: light-dark(#edf1fe, #262a42); --well: light-dark(#fff, #1b1e30);
  --text: light-dark(#1d1d1f, #f2f2f7); --dim: light-dark(#5d5f6b, #a9abba); --link: light-dark(#0062d8, #5aa9ff); --line: light-dark(#cdd4ee, #3b4060); }}
* {{ box-sizing: border-box; }}
body {{ margin: 0; padding: 28px 18px 60px; background: var(--bg); color: var(--text); font: 15px/1.55 -apple-system, system-ui, sans-serif; }}
a {{ color: var(--link); text-decoration: none; }} a:hover {{ text-decoration: underline; }}
.intro, .both {{ max-width: 1180px; margin: 0 auto; }}
.intro h1 {{ font-size: 24px; margin: 0 0 6px; }} .intro p {{ max-width: 720px; margin: 6px 0; }}
.both {{ display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1fr); gap: 22px; margin-top: 22px; align-items: start; }}
@media (max-width: 900px) {{ .both {{ grid-template-columns: minmax(0, 1fr); }} }}
.view > p {{ margin: 0 4px 8px; font-weight: 600; }} .view > p span {{ font-weight: 400; color: var(--dim); }}
.sheet {{ background: var(--card); border-radius: 26px; padding: 24px 26px; }}
.sheet h2 {{ font-size: 17px; margin: 24px 0 4px; }} .sheet p {{ margin: 8px 0; }}
.ref {{ font-size: 11px; line-height: 0; vertical-align: 5px; margin-left: 2px; padding: 1px 4px; border-radius: 7px; background: light-dark(#d9e0fb, #3a4169); font-weight: 600; }}
.ulist ul {{ list-style: none; padding: 0; margin: 0; }} .ulist li p {{ margin: 0; padding: 6px 0 6px 30px; position: relative; border-top: 1px solid var(--line); }}
.ulist .n {{ position: absolute; left: 0; width: 22px; text-align: right; color: var(--dim); font-variant-numeric: tabular-nums; }}
.ulist code {{ display: block; font: 12px/1.4 ui-monospace, monospace; color: var(--dim); overflow-wrap: anywhere; }}
:target {{ color: var(--text) !important; font-weight: 700; }}
pre {{ margin: 0; background: var(--well); border-radius: 18px; padding: 22px; font: 12px/1.6 ui-monospace, monospace; white-space: pre-wrap; overflow-wrap: anywhere; }}
</style></head><body>
<div class="intro"><h1>The terms, with the code beside them</h1>
<p>One file, written in AsciiDoc. On the left is what it becomes at /legal. On the right is the file itself, which is also what the fingerprint is made of.</p>
<p>The links go to the code of v0.19.2, so they open once that release is pushed.</p></div>
<div class="both">
<section class="view"><p>The page <span>/legal</span></p><div class="sheet">{page}</div></section>
<section class="view"><p>The file <span>/legal/2027-01-02T013000Z.txt</span></p><pre>{plain}</pre></section>
</div></body></html>
""")
