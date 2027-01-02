'use strict';
// A made-up bakery's year, held whole in the page: every figure below is added up
// here, from the same rows the queries shown were run on (scripts/bakery.py).
(async () => {
  const $ = (s, at = document) => at.querySelector(s), all = (s, at = document) => [...at.querySelectorAll(s)];
  const talk = $('[data-talk]'), board = $('[data-board]'); if (!talk) return;
  const still = matchMedia('(prefers-reduced-motion: reduce)').matches;
  const make = (tag, cls, text) => { const e = document.createElement(tag); if (cls) e.className = cls; if (text != null) e.textContent = text; return e; };
  // Without the year there is nothing to play with: the app's own pictures stand in.
  const fetched = async () => { const got = await fetch('bakery.bin', { signal: AbortSignal.timeout(8000) }); if (!got.ok) throw got.status; return new Uint8Array(await got.arrayBuffer()); };
  const sold = await fetched().catch(() => new Promise(r => setTimeout(r, 1500)).then(fetched)).catch(() => null);
  if (!sold) { document.documentElement.classList.remove('plays'); return; }

  const THINGS = [['Coffee', 300, 'coffees'], ['Croissant', 320, 'croissants'], ['Cinnamon bun', 380, 'cinnamon buns'], ['Sourdough', 650, 'sourdough loaves'], ['Sandwich', 680, 'sandwiches'], ['Soup', 600, 'bowls of soup'], ['Hot chocolate', 360, 'hot chocolates'], ['Birthday cake', 3200, 'birthday cakes']];
  const DOW = ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'], DAY = ['Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday', 'Sunday'];
  const MONTH = ['January', 'February', 'March', 'April', 'May', 'June', 'July', 'August', 'September', 'October', 'November', 'December'];
  const DAYS = 365, HOURS = 11, KINDS = 8, FROM = 7, wet = sold.subarray(DAYS * HOURS * KINDS);
  const dates = Array.from({ length: DAYS }, (_, d) => new Date(Date.UTC(2026, 0, 1 + d)));
  const dow = dates.map(d => (d.getUTCDay() + 6) % 7), month = dates.map(d => d.getUTCMonth());
  const at = (d, h, k) => sold[(d * HOURS + h) * KINDS + k];
  const count = n => Math.round(n).toLocaleString('en'), clock = h => { const t = h + FROM; return `${(t + 11) % 12 + 1}${t < 12 ? ' am' : ' pm'}`; };
  const between = h => `${(h + FROM + 11) % 12 + 1} to ${clock(h + 1)}`;
  const sum = (day, hour = () => true, kind = () => true) => { let n = 0; for (let d = 0; d < DAYS; d++) if (day(d)) for (let h = 0; h < HOURS; h++) if (hour(h)) for (let k = 0; k < KINDS; k++) if (kind(k)) n += at(d, h, k); return n; };
  const open = dates.map((_, d) => sum(x => x === d) > 0), days = test => dates.filter((_, d) => open[d] && test(d)).length;

  // What is said over a mark, wherever it is.
  const tip = make('div', 'tip'); tip.hidden = true; document.body.append(tip);
  const say = (e, text) => { if (!text) { tip.hidden = true; return; } tip.textContent = text; tip.hidden = false; const r = tip.getBoundingClientRect(); tip.style.left = `${Math.max(8, Math.min(innerWidth - r.width - 8, e.clientX - r.width / 2))}px`; tip.style.top = `${e.clientY - r.height - 16}px`; };
  const tips = el => { el.onpointermove = e => say(e, e.target.closest('[data-tip]')?.dataset.tip); el.onpointerleave = () => say(); };

  const heat = grid => {
    const el = make('div', 'heat'), most = Math.max(...grid.flat());
    el.append(make('span')); for (let h = 0; h < HOURS; h++) el.append(make('span', 'hr', clock(h)));
    grid.forEach((row, w) => { el.append(make('span', 'dw', DOW[w])); row.forEach((n, h) => { const c = make('button'); c.type = 'button'; c.tabIndex = -1; c.dataset.w = w; c.dataset.h = h; c.style.setProperty('--n', w + h); el.append(c); }); });
    const fill = (g, top = Math.max(...g.flat())) => all('button', el).forEach(c => { const n = g[c.dataset.w][c.dataset.h]; c.style.setProperty('--v', top ? n / top : 0); c.dataset.tip = `${DAY[c.dataset.w]}, ${between(+c.dataset.h)}: ${count(n)} sold`; c.setAttribute('aria-label', c.dataset.tip); });
    fill(grid, most); return { el, fill };
  };
  const bars = (rows, signed) => {
    const el = make('div', signed ? 'hbars signed' : 'hbars'), most = Math.max(...rows.map(r => Math.abs(r[1])));
    rows.forEach(([name, n, text], i) => { const b = make('div', n < 0 ? 'less' : ''); b.style.setProperty('--v', Math.abs(n) / most); b.style.setProperty('--n', i); b.append(make('span', '', name), make('i'), make('b', '', text)); el.append(b); });
    return el;
  };
  const byThing = f => THINGS.map(([name], k) => [name, f(k)]).sort((a, b) => b[1] - a[1]);
  const plus = n => `${n > 0 ? '+' : n < 0 ? '−' : ''}${count(Math.abs(n))}`;
  const week = DOW.map((_, w) => Array.from({ length: HOURS }, (_, h) => sum(d => dow[d] === w, x => x === h)));

  // ── Ask ──
  const ASKS = [
    { ask: 'When are we busiest?', reads: ['“busiest” is <b>most things sold</b>', 'by <b>day and hour</b>'],
      sql: `select extract(isodow from sold_at) as day,\n       extract(hour from sold_at) as hour,\n       sum(quantity) as sold\nfrom sales\ngroup by day, hour`,
      show: () => { let best = [0, 0]; week.forEach((r, w) => r.forEach((n, h) => { if (n > week[best[0]][best[1]]) best = [w, h]; })); const c = heat(week).el; $(`[data-w="${best[0]}"][data-h="${best[1]}"]`, c).classList.add('best'); return [c, `${DAY[best[0]]}, ${between(best[1])}.`, `${count(week[best[0]][best[1]])} things sold in that one hour over the year. On Mondays you’re shut.`, { w: best[0], h: best[1] }]; } },
    { ask: 'What sells when it rains?', reads: ['compares <b>wet days and dry days</b>', 'per day, so <b>fewer wet days don’t count against it</b>'],
      sql: `select t.name, d.rain,\n       sum(s.quantity) * 1.0 / (select count(*)\n         from days where rain = d.rain) as a_day\nfrom sales s\njoin things t on t.id = s.thing_id\njoin days d on d.day = s.sold_at::date\ngroup by t.name, d.rain`,
      show: () => { const w = days(d => wet[d]), y = days(d => !wet[d]), r = byThing(k => Math.round((sum(d => wet[d], undefined, x => x === k) / w) / (sum(d => !wet[d], undefined, x => x === k) / y) * 100 - 100)).map(([n, v]) => [n, v, `${plus(v)}%`]); return [bars(r, true), 'Hot chocolate, nearly three times as much.', `And ${r[1][0].toLowerCase()}, ${r[1][2]}. Everything else sells a little less.`, { wet: 1, k: 6 }]; } },
    { ask: 'Why was March down?', reads: ['“down” is <b>against February</b>', 'split by <b>what was sold</b>'],
      sql: `select t.name,\n  sum(s.quantity) filter (\n    where s.sold_at >= '2026-03-01')\n  - sum(s.quantity) filter (\n    where s.sold_at < '2026-03-01') as change\nfrom sales s\njoin things t on t.id = s.thing_id\nwhere s.sold_at >= '2026-02-01'\n  and s.sold_at < '2026-04-01'\ngroup by t.name order by change`,
      show: () => { const r = byThing(k => sum(d => month[d] === 2, undefined, x => x === k) - sum(d => month[d] === 1, undefined, x => x === k)).reverse().map(([n, v]) => [n, v, plus(v)]); return [bars(r, true), 'It was the things you bake.', 'Coffee went up. It can show you where the drop is, not why. You know why: the oven was broken. Mark the day, and every chart remembers.', { m: 2 }]; } },
    { ask: 'What should we make for Saturday?', reads: ['“should” is <b>what usually sells</b><em>a guess</em>', 'Saturdays <b>since October</b>'],
      sql: `select t.name,\n       sum(s.quantity) * 1.0\n         / count(distinct s.sold_at::date) as sold\nfrom sales s\njoin things t on t.id = s.thing_id\nwhere extract(isodow from s.sold_at) = 6\n  and s.sold_at >= '2026-10-01'\ngroup by t.name order by sold desc`,
      show: () => { const on = d => dow[d] === 5 && month[d] > 8, n = days(on), r = byThing(k => Math.round(sum(on, undefined, x => x === k) / n)).map(([t, v]) => [t, v, count(v)]), of = t => r.find(x => x[0] === t)[2]; return [bars(r), `${of('Croissant')} croissants, ${of('Sourdough')} loaves.`, 'What an ordinary Saturday has sold since October. Nobody can know this one; now you can guess from something.', { w: 5 }]; } },
  ];
  const picks = all('[data-ask]', talk), words = $('[data-words]', talk), reads = $('[data-reads]', talk), sql = $('[data-sql]', talk), run = $('[data-run]', talk), out = $('[data-out]', talk), look = $('[data-look]', talk);
  let turn = 0, asked = null;
  const wait = ms => new Promise(r => setTimeout(r, still ? 0 : ms));
  const colour = text => text.split(/(\b(?:select|from|join|on|where|and|group by|order by|as|desc|filter|distinct)\b|'[^']*')/).map(p => /^'/.test(p) ? make('i', '', p) : /^(select|from|join|on|where|and|group|order|as|desc|filter|distinct)/.test(p) ? make('b', '', p) : p);
  const ask = async i => {
    const mine = ++turn; asked = ASKS[i]; picks.forEach((b, n) => b.setAttribute('aria-pressed', String(n === i)));
    talk.dataset.stage = 'asking'; run.disabled = true;
    for (let n = still ? asked.ask.length : 1; n <= asked.ask.length; n++) { words.textContent = asked.ask.slice(0, n); await wait(20); if (mine !== turn) return false; }
    reads.replaceChildren(...asked.reads.map(h => { const s = make('span', h.includes('<em>') ? 'guess' : ''); s.innerHTML = h; return s; })); sql.replaceChildren(...colour(asked.sql));
    await wait(250); if (mine !== turn) return false; talk.dataset.stage = 'ready'; run.disabled = false; return mine;
  };
  const answer = () => {
    if (talk.dataset.stage !== 'ready') return; const [chart, head, more, set] = asked.show();
    $('[data-chart]', out).replaceChildren(chart); $('[data-head]', out).textContent = head; $('[data-more]', out).textContent = more; look.onclick = () => { touched(); pick(set, true); board.scrollIntoView({ block: 'start', behavior: still ? 'auto' : 'smooth' }); };
    tips(chart); talk.dataset.stage = 'done'; run.disabled = true;
  };
  picks.forEach((b, i) => b.onclick = () => ask(i)); run.onclick = answer;
  new IntersectionObserver(async ([e], o) => { if (!e.isIntersecting) return; o.disconnect(); if (turn) return; const mine = await ask(0); await wait(1500); if (mine && mine === turn) answer(); }, { threshold: .3 }).observe(talk);

  // ── The dashboard ── Each chart is narrowed by what is pressed on the others.
  let set = {}, shown = { n: 0, cash: 0 }, lines = new Float32Array(DAYS), frame = 0, mine = false;
  const line = $('[data-line]', board), cash = $('[data-cash]', board), n$ = $('[data-n]', board), year = $('[data-year]', board), pen = year.getContext('2d');
  const grid = heat(week); $('[data-heat]', board).append(grid.el);
  const months = $('[data-months]', board), things = $('[data-things]', board), sky = $('[data-sky]', board);
  MONTH.forEach((m, i) => { const b = make('button', '', m.slice(0, 3)); b.type = 'button'; b.style.flexGrow = month.filter(x => x === i).length; b.setAttribute('aria-label', m); b.onclick = () => { touched(); pick({ ...set, m: set.m === i ? undefined : i }); }; months.append(b); });
  const row = (name, go) => { const b = make('button'); b.type = 'button'; b.append(make('span', '', name), make('i'), make('b')); b.onclick = () => { touched(); go(); }; return b; };
  const rows = THINGS.map(([name], k) => row(name, () => pick({ ...set, k: set.k === k ? undefined : k }))); things.append(...rows);
  const skies = ['Dry days', 'Wet days'].map((name, v) => row(name, () => pick({ ...set, wet: set.wet === v ? undefined : v }))); sky.append(...skies);
  const cells = all('button', grid.el); cells[0].tabIndex = 0;
  grid.el.onclick = e => { const c = e.target.closest('button'); if (!c) return; touched(); const w = +c.dataset.w, h = +c.dataset.h; pick(set.w === w && set.h === h ? { ...set, w: undefined, h: undefined } : { ...set, w, h }); };
  grid.el.onkeydown = e => { const by = { ArrowRight: 1, ArrowLeft: -1, ArrowDown: HOURS, ArrowUp: -HOURS }[e.key], next = by && cells[cells.indexOf(e.target) + by]; if (next) { e.preventDefault(); cells.forEach(c => c.tabIndex = -1); next.tabIndex = 0; next.focus(); } };
  tips(grid.el);

  const pick = (to, slow) => {
    set = Object.fromEntries(Object.entries(to).filter(([, v]) => v !== undefined));
    const perDay = new Float32Array(DAYS), perSlot = DOW.map(() => Array(HOURS).fill(0)), perThing = Array(KINDS).fill(0), perSky = [0, 0]; let n = 0, money = 0;
    for (let d = 0; d < DAYS; d++) for (let h = 0; h < HOURS; h++) for (let k = 0; k < KINDS; k++) {
      const v = at(d, h, k); if (!v) continue;
      const off = [set.m !== undefined && month[d] !== set.m, (set.w !== undefined && dow[d] !== set.w) || (set.h !== undefined && h !== set.h), set.k !== undefined && k !== set.k, set.wet !== undefined && wet[d] !== set.wet], misses = off.filter(Boolean).length;
      if (misses > 1) continue; const only = i => !misses || off[i];
      if (only(0)) perDay[d] += v; if (only(1)) perSlot[dow[d]][h] += v; if (only(2)) perThing[k] += v; if (only(3)) perSky[wet[d]] += v;
      if (!misses) { n += v; money += v * THINGS[k][1]; }
    }
    grid.fill(perSlot); cells.forEach(c => { const on = (set.w === undefined || +c.dataset.w === set.w) && (set.h === undefined || +c.dataset.h === set.h); c.classList.toggle('on', on && (set.w !== undefined || set.h !== undefined)); });
    grid.el.classList.toggle('held', set.w !== undefined || set.h !== undefined);
    const fill = (list, values, key) => { const top = Math.max(...values, 1); list.forEach((b, i) => { b.style.setProperty('--v', values[i] / top); $('b', b).textContent = count(values[i]); b.setAttribute('aria-pressed', String(set[key] === i)); }); list[0].parentElement.classList.toggle('held', set[key] !== undefined); };
    fill(rows, perThing, 'k'); fill(skies, perSky, 'wet'); all('button', months).forEach((b, i) => b.setAttribute('aria-pressed', String(set.m === i)));
    // The sentence says what is being looked at; each part of it can be taken away.
    const part = (key, text) => { const b = make('button', '', text); b.type = 'button'; b.setAttribute('aria-label', `${text}: take this away`); b.onclick = () => { touched(); pick({ ...set, ...Object.fromEntries(key.split('').map(k => [k === 's' ? 'wet' : k, undefined])) }); }; return b; };
    const said = [];
    if (set.w !== undefined || set.wet !== undefined) { said.push('On '); if (set.wet !== undefined) said.push(part('s', set.wet ? 'wet' : 'dry'), ' '); said.push(set.w !== undefined ? part('w', `${DAY[set.w]}s`) : 'days', ' in '); } else said.push('In ');
    said.push(set.m !== undefined ? part('m', MONTH[set.m]) : '2026'); if (set.h !== undefined) said.push(', from ', part('h', between(set.h))); said.push(', the bakery sold'); line.replaceChildren(...said);
    const unit = $('[data-unit]', board); unit.replaceChildren(set.k !== undefined ? part('k', THINGS[set.k][2]) : 'things');
    $('[data-clear]', board).hidden = !Object.keys(set).length;
    const was = { ...shown }, before = lines.slice(), began = performance.now(), last = still ? 1 : slow ? 1100 : 480; cancelAnimationFrame(frame);
    const step = now => { const p = still ? 1 : Math.min(1, Math.max(0, now - began) / last), e = 1 - (1 - p) ** 4; shown = { n: was.n + (n - was.n) * e, cash: was.cash + (money - was.cash) * e }; n$.textContent = count(shown.n); cash.textContent = `$${count(shown.cash / 100)}`; lines = perDay.map((v, i) => before[i] + (v - before[i]) * e); draw(); if (p < 1) frame = requestAnimationFrame(step); };
    step(began); frame = requestAnimationFrame(step);
  };
  // The year, a bar a day; a bar a week where there isn't the width.
  let over = -1;
  const many = () => year.clientWidth < 620 ? 7 : 1;
  const draw = () => {
    const w = year.clientWidth, h = year.clientHeight, by = devicePixelRatio || 1; if (year.width !== Math.round(w * by) || year.height !== Math.round(h * by)) { year.width = Math.round(w * by); year.height = Math.round(h * by); }
    pen.setTransform(by, 0, 0, by, 0, 0); pen.clearRect(0, 0, w, h); const g = many(), sums = []; for (let d = 0; d < DAYS; d += g) { let s = 0; for (let x = d; x < Math.min(DAYS, d + g); x++) s += lines[x]; sums.push(s); }
    const top = Math.max(...sums, 1), step = w / (DAYS / g); sums.forEach((s, i) => { const d = i * g, tall = Math.max(s ? 2 : 0, s / top * (h - 12)), on = set.m === undefined || month[d] === set.m; pen.fillStyle = i === over ? '#fff' : set.m !== undefined && on ? '#ffc247' : on ? (dow[d] === 5 && g === 1 ? '#bdebd8' : '#4fa78f') : '#2a5448'; pen.fillRect(i * step, h - tall, Math.max(1, step * .72), tall); });
  };
  year.onpointermove = e => { const g = many(), i = Math.floor(e.offsetX / year.clientWidth * DAYS / g), d = Math.max(0, Math.min(DAYS - 1, i * g)); over = i; draw(); const s = lines.slice(d, d + g).reduce((a, b) => a + b, 0), on = `${dates[d].getUTCDate()} ${MONTH[month[d]]}`; say(e, g > 1 ? `Week of ${on}: ${count(s)} sold` : `${DAY[dow[d]]} ${on}${wet[d] ? ', wet' : ''}: ${open[d] ? `${count(s)} sold` : 'shut'}`); year.dataset.m = month[d]; };
  year.onpointerleave = () => { over = -1; draw(); say(); };
  year.onclick = () => { touched(); const m = +year.dataset.m; pick({ ...set, m: set.m === m ? undefined : m }); };
  addEventListener('resize', draw);
  $('[data-clear]', board).onclick = () => { touched(); pick({}); };

  // Words, read by these few lines and no model: what they name is what is pressed.
  const form = $('[data-say-it]', board), heard = $('[data-heard]', board);
  const NAMES = [/coffee|latte|espresso/, /croissant/, /cinnamon|\bbuns?\b/, /sourdough|bread|loa(f|ves)/, /sandwich/, /soup/, /chocolate|cocoa/, /cake|birthday/];
  const hear = text => {
    const t = text.toLowerCase(), to = {}, find = list => { const i = list.findIndex(r => r.test(t)); return i < 0 ? undefined : i; };
    to.k = find(NAMES); to.w = find(DAY.map(d => new RegExp(`\\b${d.slice(0, 3).toLowerCase()}(${d.slice(3)})?s?\\b`))); to.m = find(MONTH.map(m => new RegExp(`\\b${m.slice(0, 3).toLowerCase()}(${m.slice(3)})?\\b`)));
    to.wet = /\b(rain\w*|wet)\b/.test(t) ? 1 : /\b(dry|sunny)\b/.test(t) ? 0 : undefined;
    const time = t.match(/\b(\d{1,2})\s*(am|pm)\b/) ?? t.match(/\bat (\d{1,2})\b/); if (time) { const h = time[1] % 12 + (time[2] === 'pm' || (!time[2] && time[1] < FROM) ? 12 : 0) + (!time[2] && +time[1] === 12 ? 12 : 0) - FROM; if (h >= 0 && h < HOURS) to.h = h; }
    return Object.values(to).some(v => v !== undefined) ? to : null;
  };
  form.onsubmit = e => { e.preventDefault(); touched(); const to = hear(form.elements.say.value); heard.textContent = to ? '' : 'This page only knows days, months, hours, rain and what’s on the counter. The app asks your own data.'; if (to) pick(to, true); };
  all('[data-try]', board).forEach(b => b.onclick = () => { form.elements.say.value = b.textContent; form.requestSubmit(); });

  // Left alone, it presses a few things by itself once, and stops for good when touched.
  const touched = () => { mine = true; };
  board.addEventListener('pointerdown', touched); board.addEventListener('focusin', touched);
  new IntersectionObserver(async ([e], o) => {
    if (!e.isIntersecting) return; o.disconnect(); if (mine) return; pick({}, true); if (still) return;
    for (const to of [{ w: 5, h: 2 }, { k: 6 }, { k: 6, wet: 1 }, {}]) { await wait(2300); if (mine) return; pick(to); }
  }, { threshold: .35 }).observe($('.kit', board));
})();
