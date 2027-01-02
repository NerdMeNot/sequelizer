"""The website's bakery: a made-up year of sales, the same every time.

    python3 scripts/bakery.py website/bakery.bin > bakery.sql

The file is what the page reads: a byte for how many of each thing sold in each
hour of each day, then a byte a day for rain. The SQL is the same year as a
PostgreSQL database, so the queries the page shows can be run.
"""
import datetime as dt, math, random, sys

THINGS = [("Coffee", 300), ("Croissant", 320), ("Cinnamon bun", 380), ("Sourdough", 650),
          ("Sandwich", 680), ("Soup", 600), ("Hot chocolate", 360), ("Birthday cake", 3200)]
OPENS, HOURS, DAYS = 7, 11, 365
START = dt.date(2026, 1, 1)
OVEN = (dt.date(2026, 3, 10), dt.date(2026, 3, 19))  # no oven, so nothing baked
BAKED = (1, 2, 3, 7)


def hump(hour, at, wide):
    return math.exp(-((hour - at) / wide) ** 2)


def wanted(thing, day, hour, rain):
    week, weekend = day.weekday(), day.weekday() >= 5
    cold = (1 + math.cos((day.timetuple().tm_yday - 15) / 365 * 2 * math.pi)) / 2
    sat = week == 5
    much = [
        (5 if weekend else 15) * hump(hour, 8, 1.1) + (13 * hump(hour, 10, 1.9) if weekend else 0) + 5 * hump(hour, 15, 1.6) + 2,
        (25 if sat else 17 if weekend else 9) * hump(hour, 9 if weekend else 8, 1.4) + .5,
        (4 if weekend else 11) * hump(hour, 15.5, 1) + (6 * hump(hour, 10, 1.5) if weekend else 1),
        (14 if sat else 6 if week in (3, 6) else 3.5) * hump(hour, 9, 1.9) + .3,
        (4 if weekend else 14) * hump(hour, 12.4, 1.1),
        (2 + 8 * cold) * hump(hour, 12.8, 1.2) * (1.7 if rain else .8),
        (1 + 4.5 * cold) * (hump(hour, 15.5, 1.7) + .4 * hump(hour, 11, 2)) * (2.2 if rain else .8),
        (.5 if week in (4, 5) else .12) * hump(hour, 11, 3),
    ][thing]
    if OVEN[0] <= day <= OVEN[1] and thing in BAKED:
        return 0
    year = .9 + .25 * (day.timetuple().tm_yday / 365)
    season = .72 if day.month == 8 else 1.4 if day.month == 12 and day.day < 25 else 1
    walkers = .86 if rain and thing not in (5, 6) else 1
    return much * year * season * walkers


def sold(rng, mean):
    """How many, when this many are wanted on average (Poisson's way)."""
    limit, got, product = math.exp(-mean), 0, rng.random()
    while product > limit:
        got, product = got + 1, product * rng.random()
    return got


def main():
    rng = random.Random(1887)
    cells, rain_of, wet, lines, days = bytearray(), bytearray(), False, [], []
    for n in range(DAYS):
        day = START + dt.timedelta(n)
        summer = 5 <= day.month <= 9
        wet = rng.random() < ((.5 if wet else .2) if summer else (.6 if wet else .32))
        rain_of.append(wet)
        shut = day.weekday() == 0 or (day.month, day.day) in ((1, 1), (12, 25), (12, 26))
        if not shut:
            days.append(f"{day}\t{'t' if wet else 'f'}")
        for hour in range(OPENS, OPENS + HOURS):
            for thing in range(len(THINGS)):
                count = 0 if shut else sold(rng, wanted(thing, day, hour, wet))
                cells.append(count)
                left = count
                while left:
                    many = min(left, rng.choice((1, 1, 1, 2, 2, 3)))
                    left -= many
                    lines.append((f"{day} {hour:02}:{rng.randrange(60):02}", thing + 1, many))
    with open(sys.argv[1], "wb") as out:
        out.write(cells + rain_of)
    print("create table things (id int primary key, name text not null, cents int not null);")
    print("create table days (day date primary key, rain boolean not null);")
    print("create table sales (id int primary key, sold_at timestamp not null, thing_id int not null references things, quantity int not null);")
    print("copy things from stdin;")
    print("\n".join(f"{i}\t{name}\t{cents}" for i, (name, cents) in enumerate(THINGS, 1)) + "\n\\.")
    print("copy days from stdin;\n" + "\n".join(days) + "\n\\.")
    print("copy sales from stdin;")
    print("\n".join(f"{i}\t{at}\t{thing}\t{many}" for i, (at, thing, many) in enumerate(sorted(lines), 1)) + "\n\\.")


main()
