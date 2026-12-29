# Export to SVG or PNG

Only when asked. The HTML file stays the source; an export is made from it and never edited back.

Both formats hold the figure alone, without the page around it.

## SVG

No program is needed.

1. Copy the `<svg>` element from the HTML file, whole.
2. If its opening tag has no `xmlns="http://www.w3.org/2000/svg"`, add it. Keep `viewBox`, `role`, `aria-labelledby`, `<title>` and `<desc>`.
3. If the page's `<style>` sets fills, strokes or fonts inside the figure (the Loop example does), copy those rules, with the custom properties they use written out as values, into a `<style>` in the figure's `<defs>`.
4. Check that it is well-formed XML: every tag closed, every attribute quoted, `&` written `&amp;`, no HTML entity such as `&nbsp;`, no double hyphen in a comment. `xmllint --noout figure.svg` tells you, where it is installed.
5. Write it beside the HTML with the same name.

The file names system fonts, so another program or computer may set the text wider or narrower. Say so. Where the look has to be fixed, a PNG is the safer thing to send.

## PNG

A PNG needs a browser, and most workspaces have none. In order:

1. **The person has a browser.** Give them the HTML file; most browsers can take a picture of a page or of one element, and they see the figure while doing it.
2. **Playwright for Python and its Chromium are already installed here.** Read the HTML file first (guide, section 8), then use the script below.
3. **Neither.** Say that no PNG was made and give the HTML and SVG. Do not install a browser unasked, and do not upload the file to a conversion site.

```python
import pathlib, sys
from playwright.sync_api import sync_playwright

src, out, scale = pathlib.Path(sys.argv[1]).resolve(), pathlib.Path(sys.argv[2]), float(sys.argv[3])
if out.exists() or out.is_symlink():
    sys.exit(f"{out} exists; choose another name")
with sync_playwright() as p:
    browser = p.chromium.launch(chromium_sandbox=True)
    page = browser.new_context(device_scale_factor=scale, offline=True,
                               java_script_enabled=False,
                               viewport={"width": 1400, "height": 1000}).new_page()
    page.goto(src.as_uri())
    page.locator("svg").first.screenshot(path=out)
    browser.close()
```

`chromium_sandbox=True` matters: Playwright's documentation, read on 29 December 2026, gives the default as `false`. If the browser will not start with its sandbox, stop and report it. **Never turn the sandbox off to get a picture**; use route 1. `java_script_enabled=False` keeps a script in the page from running. `offline=True` is only a second guard: do not rely on it for a page opened from a `file://` address, and read the file first. The script was written from that documentation and has not been run here.

Open the PNG, or ask the person to, before calling it done: a wider font can push a label out of its box.

### Size

The figure is drawn as wide as the page lets it be, so work out the scale from the width you want and the width it has: `scale = target width / drawn width`. With the window above the drawn width is at most 1200. Stay between 1 and 4; beyond that, draw again at a preset that fits ([output spec](output-spec.md)). If the shape of the frame differs from the `viewBox`, draw again too: cropping and padding break the margins.

The picture has the figure's own background, because the figure paints one. For a transparent one, remove the first full-size `<rect>` from a copy, and check the text against whatever will be behind it.
