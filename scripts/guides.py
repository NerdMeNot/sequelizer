#!/usr/bin/env python3
"""Makes the website's guides from docs/, so that the two always say the same.

    python3 scripts/guides.py           writes website/<guide>.html, and the guides' menu in the two made by hand
    python3 scripts/guides.py --check   writes nothing, and fails if any of them is out of date

It reads only the Markdown that docs/ uses: headings, paragraphs, lists, tables, pictures, links, bold and code.
"""
import html
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DOCS, SITE = ROOT / "docs", ROOT / "website"
CODE = "https://github.com/NerdMeNot/sequelizer/blob/main/"

# Page, its name in the menu, the file it is made from (none: made by hand), its colour and what it opens with.
GUIDES = [
    ("guide", "All guides", None, "", ""),
    ("start", "Start", "getting-started", "mint", "From nothing to your first answer, in about five minutes."),
    ("connect", "Connect", "connecting", "", ""),
    ("environments", "Environments", "environments", "gold", "Local, staging and production, kept together and never mixed up."),
    ("exploring", "Explore", "exploring", "mint", "Find a table, understand it, and change its rows without holding your breath."),
    ("querying", "Query", "querying", "coral", "Write it, run it, see it drawn, and find out why it’s slow."),
    ("questions", "Dashboards", "questions-and-dashboards", "gold", "Keep a good answer, and look at it again every Monday."),
    ("asking", "AI", "ai", "plum", "Ask in your own words. You decide how far it may go."),
    ("meaning", "Meaning", "meaning", "mint", "Say what a column means once, and everyone after you knows."),
    ("servers", "Monitor", "servers-and-lakes", "coral", "What the server is doing now, and what would make it faster."),
    ("shortcuts", "Shortcuts", "shortcuts", "gold", "The keys worth learning first."),
    ("troubles", "Trouble", "troubleshooting", "coral", "What went wrong, and the way out of it."),
]
PAGE_OF = {doc: page for page, _, doc, _, _ in GUIDES if doc}


def slug(text):
    return re.sub(r"[^\w\- ]", "", text.lower()).replace(" ", "-")


def address(to):
    if to.startswith(("http", "#")):
        return to
    path, _, part = to.partition("#")
    page = PAGE_OF.get(Path(path).stem)
    if path.startswith("../"):
        return CODE + to[3:]
    if page is None:
        raise SystemExit(f"docs/ links to {to}, which is no guide")
    if page == "connect":
        return "connect.html" + ("#said" if part else "")
    return f"{page}.html" + (f"#{part}" if part else "")


KEYS = re.compile(r"([⌃⌥⇧⌘]+)(Space|[A-Z0-9,\[\]./⇥⌫↵↑↓])")


def inline(text):
    kept = []

    def keep(made):
        kept.append(made)
        return f"\0{len(kept) - 1}\0"

    text = re.sub(r"`([^`]+)`", lambda m: keep(f"<code>{html.escape(m[1], quote=False)}</code>"), text)
    text = html.escape(text, quote=False).replace("'", "’")
    text = re.sub(r'"([^"]*)"', r"“\1”", text)
    text = re.sub(r"\[([^\]]+)\]\(([^)]+)\)", lambda m: keep(f'<a href="{address(m[2])}">') + m[1] + "</a>", text)
    text = KEYS.sub(lambda m: '<span class="combo">' + "".join(f"<kbd>{k}</kbd>" for k in [*m[1], m[2]]) + "</span>", text)
    text = re.sub(r"\*\*(.+?)\*\*", r"<b>\1</b>", text)
    return re.sub("\0(\\d+)\0", lambda m: kept[int(m[1])], text)


def cells(line):
    return [c.strip() for c in line.strip().strip("|").split("|")]


def table(lines):
    head, rows = cells(lines[0]), [cells(line) for line in lines[2:]]
    keys = head[0] == "Keys"

    def first(cell):
        # A key standing alone has no ⌘ to be known by.
        alone = re.sub(r"(?<![\w⌃⌥⇧⌘])(Space|↵)", r"<kbd>\1</kbd>", cell) if keys else cell
        return inline(alone).replace("&lt;kbd&gt;", "<kbd>").replace("&lt;/kbd&gt;", "</kbd>")

    top = "".join(f"<th>{inline(c)}</th>" for c in head)
    top = f"<thead><tr>{top}</tr></thead>" if any(head) else ""
    body = "".join(
        "<tr>" + f'<th scope="row">{first(r[0])}</th>' + "".join(f"<td>{inline(c)}</td>" for c in r[1:]) + "</tr>"
        for r in rows
    )
    kind = ' class="bykey"' if keys else ""
    return f'<div class="wide"><table{kind}>{top}<tbody>{body}</tbody></table></div>'


def picture(line):
    alt, src = re.fullmatch(r"!\[(.*)\]\(\.\./website/(.+)\)", line).groups()
    size = 'width="1325" height="1802" class="tall"' if "failed" in src else 'width="2880" height="1802"'
    return f'<img src="{src}" {size} loading="lazy" alt="{html.escape(alt)}">'


def body(text):
    """The page's name, its parts for the list beside it, and its HTML."""
    lines, made, parts, name, i = text.splitlines(), [], [], "", 0
    starts = re.compile(r"(#+ |\||!\[|- |\d+\. )")
    while i < len(lines):
        line = lines[i]
        if not line.strip():
            i += 1
        elif line.startswith("# "):
            name, i = line[2:], i + 1
        elif line.startswith("## "):
            title = line[3:]
            parts.append((slug(title), title))
            made.append(f'<h2 id="{slug(title)}">{inline(title)}</h2>')
            i += 1
        elif line.startswith("### "):
            title = line[4:]
            made.append(f'<h3 id="{slug(title)}">{inline(title)}</h3>')
            i += 1
        elif line.startswith("#"):
            sys.exit(f"{name}: no page is made of a line like this: {line}")
        elif line.startswith("!["):
            made.append(picture(line))
            i += 1
        elif line.startswith("|"):
            end = next((j for j in range(i, len(lines)) if not lines[j].startswith("|")), len(lines))
            made.append(table(lines[i:end]))
            i = end
        elif re.match(r"(- |\d+\. )", line):
            tag, items = ("ul" if line.startswith("- ") else "ol"), []
            while i < len(lines) and lines[i].strip():
                item = re.match(r"(?:- |\d+\. )(.*)", lines[i])
                if item:
                    items.append(item[1])
                else:
                    items[-1] += " " + lines[i].strip()
                i += 1
            made.append(f"<{tag}>" + "".join(f"<li>{inline(x)}</li>" for x in items) + f"</{tag}>")
        else:
            words = [line]
            i += 1
            while i < len(lines) and lines[i].strip() and not starts.match(lines[i]):
                words.append(lines[i].strip())
                i += 1
            made.append(f"<p>{inline(' '.join(words))}</p>")
    return name, parts, "\n".join(made)


def menu(now):
    here = ' aria-current="page"'
    links = "".join(f'<a href="{page}.html"{here if page == now else ""}>{name}</a>' for page, name, *_ in GUIDES)
    return f'<nav class="ways" aria-label="Guides"><div class="w">{links}</div></nav>'


def onward(now):
    at = [g[0] for g in GUIDES].index(now)
    before, after = GUIDES[at - 1], GUIDES[at + 1] if at + 1 < len(GUIDES) else GUIDES[0]
    return (
        f'<nav class="onward" aria-label="Next"><a href="{before[0]}.html"><span>Before this</span><b>{before[1]}</b></a>'
        f'<a href="{after[0]}.html"><span>Next</span><b>{after[1]}</b></a></nav>'
    )


def fill(page, now):
    """The menu and the ways on, in a page made by hand."""
    page = re.sub(r'<nav class="ways".*?</nav>', lambda _: menu(now), page, flags=re.S)
    return re.sub(r'<nav class="onward".*?</nav>', lambda _: onward(now), page, flags=re.S)


def make(page, doc, colour, lead, like):
    name, parts, text = body((DOCS / f"{doc}.md").read_text())
    title = html.escape(name)
    head = re.search(r"^.*?</header>", like, re.S)[0]
    said = re.search(r"<title>(.*?)</title>", head)[1]
    about = re.search(r'name="description" content="(.*?)"', head)[1]
    head = head.replace(said, f"{title} – Sequelizer guide").replace(about, lead).replace('sequelizer.in/guide.html', f'sequelizer.in/{page}.html')
    head = head.replace('<div class="mint first">', f'<div class="{colour} first">')
    head = re.sub(r'(theme-color" content=")[^"]*', lambda m: m[1] + {"mint": "#bdebd8", "gold": "#ffc247", "coral": "#ff8364", "plum": "#46204a"}[colour], head)
    foot = re.search(r"<footer.*", like, re.S)[0]
    beside = "".join(f'<li><a href="#{s}">{inline(t)}</a></li>' for s, t in parts)
    beside = f'<aside><h2>On this page</h2><ul>{beside}</ul></aside>' if parts else ""
    kind = "read" if parts else "read alone"
    return (
        f'{head}</div>\n{menu(page)}\n<div class="{colour} first"><section class="w hero" id="main">\n<h1>{inline(name)}</h1>\n'
        f'<div class="lead"><p>{lead}</p></div>\n</section></div>\n<main>\n<section class="white"><div class="w {kind}">{beside}\n'
        f'<article class="prose">\n{text}\n</article></div>\n<div class="w">{onward(page)}</div></section>\n</main>\n{foot}'
    )


def main():
    like, stale = (SITE / "guide.html").read_text(), []
    for page, _, doc, colour, lead in GUIDES:
        to = SITE / f"{page}.html"
        was = to.read_text() if to.exists() else ""
        now = make(page, doc, colour, lead, like) if colour else fill(was, page)
        if now != was:
            stale.append(to.name)
            if "--check" not in sys.argv:
                to.write_text(now)
    print("Written:" if "--check" not in sys.argv else "Out of date:", ", ".join(stale) or "none")
    return 1 if stale and "--check" in sys.argv else 0


if __name__ == "__main__":
    sys.exit(main())
