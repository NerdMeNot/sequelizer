'use strict';
{
  const $ = (s, at = document) => at.querySelector(s), all = (s, at = document) => [...at.querySelectorAll(s)];
  const still = matchMedia('(prefers-reduced-motion: reduce)').matches;
  const make = (tag, cls, text) => { const e = document.createElement(tag); if (cls) e.className = cls; if (text) e.textContent = text; return e; };
  const press = (list, on) => list.forEach(b => b.setAttribute('aria-pressed', String(b === on)));

  if ($('[data-play]')) {
  // An answer from start to finish. It plays while it is in view, until somebody touches it.
  const play = $('[data-play]'), steps = all('.steps button', play), typed = $('[data-typed]', play), hold = $('[data-hold]', play);
  const words = typed.textContent, lasts = [3400, 3000, 6000, 6500];
  let at = 0, since = 0, last = 0, held = still, seen = false;
  all('.rows tbody tr', play).forEach((r, i) => r.style.setProperty('--n', i));
  const bars = $('[data-bars]', play), weeks = $('[data-weeks-of]', play), sub = $('[data-sub]', play), total = sub.textContent;
  const whole = () => { bars.hidden = false; weeks.hidden = true; sub.textContent = total; };
  const draw = () => {
    play.dataset.at = at;
    steps.forEach((b, i) => { b.setAttribute('aria-pressed', String(i === at)); b.style.setProperty('--done', i < at ? 1 : i === at ? (still || held ? 1 : since / lasts[at]) : 0); });
    typed.textContent = at === 1 && !held ? words.slice(0, Math.round(words.length * Math.min(1, since / 1900))) : words;
  };
  const go = i => { at = i; since = 0; whole(); draw(); };
  const stop = on => { held = on; hold.textContent = on ? 'Play' : 'Pause'; draw(); };
  const tick = now => {
    const by = Math.min(now - last, 100); last = now;
    if (!held && seen) { since += by; if (since > lasts[at]) go((at + 1) % 4); else draw(); requestAnimationFrame(tick); }
  };
  const start = () => { if (!held && seen) { last = performance.now(); requestAnimationFrame(tick); } };
  steps.forEach((b, i) => b.onclick = () => { stop(true); go(i); });
  hold.onclick = () => { stop(!held); start(); };
  new IntersectionObserver(([e]) => { const was = seen; seen = e.isIntersecting; if (!was) start(); }, { threshold: .25 }).observe(play);
  bars.onclick = e => {
    const b = e.target.closest('.b'); if (!b) return; stop(true);
    const by = b.dataset.weeks.split(',').map(Number), most = Math.max(...by);
    weeks.replaceChildren(...by.map((v, i) => { const d = make('div'); d.append(make('b', '', v.toLocaleString('en')), make('i'), make('span', '', `${2 + i * 7} Nov`)); d.style.setProperty('--v', v / most); return d; }));
    const back = make('button', 'back', 'Back to every country'); back.type = 'button'; back.onclick = () => { whole(); b.focus(); };
    sub.replaceChildren(`${b.dataset.name}, week by week. `, back); bars.hidden = true; weeks.hidden = false; back.focus({ preventScroll: true });
  };
  go(still ? 3 : 0); if (still) hold.textContent = 'Play';

  // What's w?
  const codes = $('[data-codes]'), tell = $('[data-tell]');
  tell.onclick = () => { const said = codes.dataset.said === 'yes'; codes.dataset.said = said ? 'no' : 'yes'; tell.textContent = said ? 'Tell me what they mean' : 'Back to the codes'; };

  // Six places become one as the desk reaches the middle of the window.
  new IntersectionObserver(([e], o) => { if (e.isIntersecting) { setTimeout(() => $('[data-gather]').setAttribute('data-together', ''), still ? 0 : 1100); o.disconnect(); } }, { threshold: .75 }).observe($('.desk'));

  // Inside the app
  const tabs = all('[role="tab"]'), look = $('#look'), pic = $('img', look);
  const show = t => { tabs.forEach(x => { x.setAttribute('aria-selected', String(x === t)); x.tabIndex = x === t ? 0 : -1; }); $('[data-say-here]').textContent = t.dataset.say; look.setAttribute('aria-labelledby', t.id); pic.src = `img/win-${t.dataset.pic}.webp`; pic.alt = `Sequelizer’s ${t.textContent} screen, on the demo shop`; };
  tabs.forEach((t, i) => { t.tabIndex = i === 1 ? 0 : -1; t.onclick = () => show(t); t.onkeydown = e => { const d = { ArrowRight: 1, ArrowLeft: -1 }[e.key]; if (d) { const n = tabs[(i + d + tabs.length) % tabs.length]; show(n); n.focus(); } }; });

  // Production
  const form = $('[data-commit]'), name = $('#dbname'), button = $('button', form), done = $('[data-done]');
  name.oninput = () => { button.disabled = name.value !== 'shop'; done.textContent = ''; };
  form.onsubmit = e => { e.preventDefault(); if (name.value !== 'shop') return; name.value = ''; button.disabled = true; done.textContent = 'Committed to nothing. This is a website.'; };

  // The way there
  const engines = all('[data-engine]'), ways = all('[data-way]'), route = $('[data-route]');
  let engine = engines[0], way = ways[1];
  const road = () => {
    const can = engine.dataset.can.split(' ');
    ways.forEach(w => w.hidden = !can.includes(w.dataset.way)); if (way.hidden) way = ways.find(w => !w.hidden);
    press(engines, engine); press(ways, way);
    const end = make('div', 'stop end'); const logo = $('img', engine).cloneNode(); end.append(logo, engine.dataset.engine);
    const line = [make('div', 'stop', 'Your Mac'), ...way.dataset.stops.split('|').filter(Boolean).map(s => make('div', 'stop mid', s)), end].flatMap((s, i) => i ? [make('div', 'wire'), s] : [s]);
    line.forEach((s, i) => s.style.setProperty('--n', i)); route.replaceChildren(...line); $('[data-way-say]').textContent = way.dataset.say;
  };
  engines.forEach(b => b.onclick = () => { engine = b; road(); }); ways.forEach(b => b.onclick = () => { way = b; road(); }); road();

  // What leaves your Mac
  const told = ['Names of tables and columns', 'What your team says they mean', 'The SQL you’re working on', 'Rows, only where you allow it'];
  const does = [[0, 'Nothing. Its buttons are gone too, and everything else works as before.'], [3, 'It writes the query. Only you can run it, and what comes back stays on your Mac until you send it. Production starts here.'], [4, 'It runs queries itself, in a session that can only read. It asks first, unless you say it needn’t.'], [4, 'It can also draft a change to rows. Each one waits for your yes, and a log keeps who gave it.']];
  const names = all('.names button');
  const set = i => { press(names, names[i]); $('[data-told]').replaceChildren(...told.map((t, n) => make('li', n < does[i][0] ? '' : 'no', t))); $('[data-does]').textContent = does[i][1]; };
  names.forEach((b, i) => b.onclick = () => set(i)); set(1);
  }

  // A clip plays while it is in view, unless it was paused or motion is reduced
  all('[data-clip]').forEach(clip => {
    const video = $('video', clip), button = $('[data-clip-play]', clip);
    let paused = matchMedia('(prefers-reduced-motion: reduce)').matches, seen = false;
    // Fetched whole: Safari plays from an address only where the server sends
    // parts of a file, and Cloudflare Pages doesn't. Opened as a file, it can't
    // be fetched and plays from where it is.
    let whole;
    const ready = () => whole ??= fetch(video.src).then(got => got.ok ? got.blob() : Promise.reject()).then(clip => { video.src = URL.createObjectURL(clip); }).catch(() => {});
    const go = async () => { if (seen && !paused) { await ready(); if (seen && !paused) video.play().catch(() => {}); } else video.pause(); };
    video.onplay = video.onpause = () => { button.textContent = video.paused ? 'Play' : 'Pause'; };
    button.onclick = () => { paused = !video.paused; seen = true; go(); };
    new IntersectionObserver(([it]) => { seen = it.isIntersecting; go(); }, { threshold: .35 }).observe(clip);
  });

  // Databases: a lake's days, and a connection that breaks where you break it
  const lake = $('[data-lake]');
  if (lake) {
    const days = all('button', lake);
    days.forEach(b => b.onclick = () => { press(days, b); $('[data-rows-now]').textContent = b.dataset.rows; $('[data-did-now]').textContent = b.dataset.did; });
    const trip = $('[data-trip]'), parts = all('li button', trip), why = $('p[data-why]', trip), fine = why.textContent;
    parts.forEach((b, i) => b.onclick = () => {
      const mend = b.classList.contains('bad');
      press(parts, mend ? null : b);
      parts.forEach((p, n) => { p.className = mend || n < i ? '' : n === i ? 'bad' : 'not'; $('span', p).textContent = mend || n < i ? p.dataset.ok : p.dataset.now; $('small', p).textContent = !mend && n === i ? 'Mend it' : 'Break it'; });
      why.textContent = mend ? fine : b.dataset.why;
    });
  }

  // AI: what it may do, the switch, and a change that waits
  const judge = $('[data-judge]');
  if (judge) {
    const ran = ['ok', 'It asks, then runs.', 'In a session that can only read, with a time limit and a row limit. You can let reads run without asking.'], wrote = ['wait', 'Written. Not run.', 'You get the SQL. You run it, or you don’t. What comes back stays on your Mac until you send it.'], text = ['wait', 'Just words.', 'It can write the UPDATE. At this level nobody runs it but you.'], never = ['no', 'Never.', 'Not at any level. It can write the SQL for you to read, and running it is up to you.'], fence = ['no', 'Refused.', 'It was never told those tables exist. If a query reaches one anyway, it’s stopped before it runs.'];
    const rules = [[wrote, ran, ran], [wrote, ['ok', 'Yes, minus the emails.', 'You see them. The model gets <redacted> in their place, or no column at all, as you’ve set it.'], 1], [fence, fence, fence], [text, text, ['wait', 'It waits for you.', 'It shows what would change and about how many rows: 170. Then you approve that one statement, or you don’t.']], [never, never, never]];
    rules[1][2] = rules[1][1];
    const levels = all('.names button', judge), asks = all('.asklist button', judge), box = $('.verdict', judge); let level = 1, ask = 0;
    const say = () => { press(levels, levels[level]); press(asks, asks[ask]); const [k, word, because] = level ? rules[ask][level - 1] : ['off', 'Nobody’s there.', 'With AI off there’s nothing to ask. No request is made, and its buttons are gone.']; box.dataset.verdict = k; $('[data-word]').textContent = word; $('[data-because]').textContent = because; };
    levels.forEach((b, i) => b.onclick = () => { level = i; say(); }); asks.forEach((b, i) => b.onclick = () => { ask = i; say(); }); say();
    const mini = $('[data-mini]'), sw = $('.sw', mini);
    sw.onclick = () => { const on = mini.dataset.on !== 'yes'; mini.dataset.on = on ? 'yes' : 'no'; sw.setAttribute('aria-checked', String(on)); };
    const draft = $('[data-draft]'), [attempt, approve] = all('button', draft), said = $('[data-done]', draft), name = $('.ttl', draft);
    attempt.onclick = () => { said.textContent = 'It changed 170 rows, and all of it was rolled back.'; };
    approve.onclick = () => { attempt.disabled = approve.disabled = true; name.textContent = 'Approved by you'; said.textContent = 'In the app it would run now, and the log would say you said yes.'; };
  }
}

// The guide's picture of the app: a number says what it stands on, and Next goes round them.
{
  const pins = [...document.querySelectorAll('[data-pin]')], about = [...document.querySelectorAll('[data-about]')];
  const show = at => { pins.forEach((p, i) => p.setAttribute('aria-pressed', String(i === at))); about.forEach((a, i) => { a.hidden = i !== at; }); };
  pins.forEach((p, i) => { p.onclick = () => show(i); });
  const next = document.querySelector('[data-onward]');
  if (next) next.onclick = () => show((pins.findIndex(p => p.ariaPressed === 'true') + 1) % pins.length);
  // On a phone the guides' menu is wider than the screen: start where this page is.
  const here = document.querySelector('.ways [aria-current]');
  if (here) here.parentElement.scrollLeft = here.offsetLeft - 60;
}
