# The website

Plain HTML and one stylesheet: nothing to build or install.

```sh
python3 -m http.server 8123 -d website   # then http://127.0.0.1:8123
```

Opening `index.html` as a file works too.

| File | What |
|---|---|
| `index.html` | The app, section by section, in the order of its own rail |
| `databases.html` | Each database, and the ways to connect |
| `ai.html` | How AI is kept in bounds |
| `site.css` | Colours and radii are the app's (`crates/sequelizer/src/theme`) |
| `fonts/` | Inter and JetBrains Mono NL from the app's assets, cut to Latin letters and the few signs used here. A new sign needs them cut again |
| `img/` | The app's own mark and logos, and screenshots |

Before publishing: search the pages for `Placeholder` and `class="todo"`. The address in each
page's head is `https://sequelizer.in/`, the domain the site is for.

Screenshots are of the real app on `scripts/eval/demo.sql`'s invented shop, taken with the
`SEQUELIZER_DEV_*` variables in `AGENTS.md`. Each has a light and a `-dark` version, and most a
`-s` crop for phones. In the two of Converse the model's reply was written by hand, and the
page says so. Change a picture's size and its `width` and `height` change too.

"Small on purpose" repeats the limits in `scripts/baseline.sh` and this page's own weight:
correct both when they change.
