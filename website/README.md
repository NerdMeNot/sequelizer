# The website

Plain HTML and one stylesheet: nothing to build or install.

```sh
python3 -m http.server 8123 -d website   # then http://127.0.0.1:8123
```

Opening `index.html` as a file works too.

`.github/workflows/site.yml` puts it on Cloudflare Pages when it changes on `main`, once the repository's
variable `DEPLOY` is `true`.

| File | What |
|---|---|
| `index.html` | The home page: one idea a section, each on a flat colour, most of them something to press |
| `databases.html` | Each database, what it gets, and the ways to connect |
| `ai.html` | How AI is kept in bounds |
| `get.html` | Getting the app: until the first release, a way to follow it; from then, the image itself |
| `404.html` | For an address with nothing at it. Its links start with `/`, as it is shown at any depth |
| `site.css`, `site.js` | All the pages. No library; each part of the script starts only on the page that has it |
| `fonts/` | Archivo (from Google Fonts, SIL Open Font License) for headlines; Inter and JetBrains Mono NL from the app's assets, cut to Latin letters and the few signs used here. A new sign needs them cut again |
| `clip/` | Two short silent recordings, 2,880 pixels wide so they stay sharp on a Retina screen, of the app and the picture each starts from. One is fetched only as it is reached, can be paused, and waits for Play where motion is reduced |
| `img/` | The app's own mark and logos, and screenshots. `mark-striped.svg` is for large sizes; under 40 pixels its bars run together, so the header has `mark.svg`, the same bird as one shape |

The figures in the home page's drawn window are the demo shop's own (November 2026, refunded and
cancelled left out). Its `win-*.webp` pictures are whole windows, in light. The address in each
page's head is `https://sequelizer.in/`, the domain the site is for.

Screenshots are of the real app on `scripts/eval/demo.sql`'s invented shop, taken with the
`SEQUELIZER_DEV_*` variables in `docs/trying-the-app.md`. In the one of Converse the model's reply was written by
hand, and the page says so. What the pages play out (a connection that breaks, what the AI may do) uses
the app's own words and rules: correct it when those change.

The clips are the real app too, pressed and typed into by `SEQUELIZER_DEV_PRESSES`. In `clip/ask.mp4` the
query is a real model's (Claude Sonnet). `clip/why.mp4` asks no model; its shop had two of
three German orders of October 2026 deleted first, which its caption says. Afterwards the pointer and the keys pressed were drawn in, the
window's three buttons were put back (macOS covers them while it records), and the waits were sped up,
which each caption says.

"Light enough to leave open" repeats the limits in `scripts/baseline.sh`: correct it when they change.
