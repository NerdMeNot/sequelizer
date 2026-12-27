# The website

Plain HTML and one stylesheet: nothing to build or install.

```sh
python3 -m http.server 8123 -d website   # then http://127.0.0.1:8123
```

Opening `index.html` as a file works too.

| File | What |
|---|---|
| `index.html`, `home.css`, `home.js` | The home page: one idea a section, each on a flat colour, most of them something to press. No library |
| `databases.html` | Each database, and the ways to connect |
| `ai.html` | How AI is kept in bounds |
| `site.css` | The other two pages, still in the first look. Colours and radii are the app's (`crates/sequelizer/src/theme`) |
| `fonts/` | Archivo (from Google Fonts, SIL Open Font License) for the home page's headlines; Inter and JetBrains Mono NL from the app's assets, cut to Latin letters and the few signs used here. A new sign needs them cut again |
| `img/` | The app's own mark and logos, and screenshots |

The figures in the home page's drawn window are the demo shop's own (November 2026, refunded and
cancelled left out). Its `win-*.webp` pictures are whole windows, in light. The address in each
page's head is `https://sequelizer.in/`, the domain the site is for.

Screenshots are of the real app on `scripts/eval/demo.sql`'s invented shop, taken with the
`SEQUELIZER_DEV_*` variables in `AGENTS.md`. Each has a light and a `-dark` version, and most a
`-s` crop for phones. In the two of Converse the model's reply was written by hand, and the
page says so. Change a picture's size and its `width` and `height` change too.

"Light enough to leave open" repeats the limits in `scripts/baseline.sh`: correct it when they change.
