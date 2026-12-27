'use strict';
{
  const $ = (s, at = document) => at.querySelector(s), all = (s, at = document) => [...at.querySelectorAll(s)];
  const still = matchMedia('(prefers-reduced-motion: reduce)').matches;
  const make = (tag, cls, text) => { const e = document.createElement(tag); if (cls) e.className = cls; if (text) e.textContent = text; return e; };
  const press = (list, on) => list.forEach(b => b.setAttribute('aria-pressed', String(b === on)));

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
