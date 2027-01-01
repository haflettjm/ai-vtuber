// The saved conversation, joined to the live one. Every page that shows messages uses this file,
// so it does not touch the page: a page passes a `view` that knows how to draw.
//
// Live messages have no id until Nova saves the turn they belong to, and one saved turn can be
// several of them. So after each answer the newest saved turns are read again: a turn that is on
// the page already gets its id, one that was missed is added.

const FIRST = 60, AGAIN = 30, OLDER = 100;
const WINDOW_S = 900; // How long after a message was shown its turn can still be saved.
const squash = text => String(text ?? '').replace(/\s+/g, '');
export const wordsOf = turn => turn.lines.map(l => l.text).join(' ');

/** Finds the live messages that a saved turn is made of. `live` holds the ones without an id,
 * oldest first: { role, who, text, wall }. `whole` is false when part of the turn was never shown. */
export function claim(turn, live) {
  const near = live.filter(m => m.role === turn.role && m.wall <= turn.wall + 2 && turn.wall - m.wall < WINDOW_S);
  if (turn.role === 'nova') {
    const said = squash(wordsOf(turn)), hit = near.find(m => squash(m.text) === said);
    return { hits: hit ? [hit] : [], whole: !!hit };
  }
  let rest = squash(turn.text);
  const hits = [];
  for (const m of near.reverse()) {
    const text = squash(m.text), label = squash(m.who) + ':';
    if (!rest) break;
    if (!text || !rest.endsWith(text)) continue;
    rest = rest.slice(0, -text.length);
    if (m.who && rest.endsWith(label)) rest = rest.slice(0, -label.length); // Who said which part, when two people did.
    hits.unshift(m);
  }
  return { hits, whole: hits.length > 0 && (!rest || rest === '(showsyouapicture)') };
}

export async function fetchPage(before, limit) {
  const r = await fetch('/conversation?limit=' + limit + (before == null ? '' : '&before=' + before), { cache: 'no-store', signal: AbortSignal.timeout(10000) });
  if (!r.ok) throw Object.assign(new Error('Nova answered ' + r.status), { status: r.status });
  return r.json();
}

/**
 * The view has:
 *   live()               messages on the page without an id, oldest first
 *   own(message, turn)   a live message turned out to be this saved turn
 *   add(turn, fresh)     put a saved turn in its place; `fresh` when it is new and was missed live
 *   update(turn)         a turn on the page was read again
 *   drop(message)        take a live message off the page
 *   clear()              take every saved turn off the page
 *   steady(change)       run a change to the page and keep what is being read where it is
 *   session(id)          the session that live messages belong to
 *   show(state)          { busy, failed, more }
 */
export function createHistory(view, page = fetchPage) {
  const known = new Set();
  let started = false, synced = 0, next = null, era = 0;
  let running = null, again = false, timer = 0, reading = false, failed = '';
  const show = () => view.show({ busy: reading || (!started && !!running), failed, more: next !== null });

  async function catchUp() {
    let turns = [], before = null, newest = 0, session = '', lost = false;
    do {
      const got = await page(before, started ? AGAIN : FIRST);
      if (before === null) {
        newest = got.newest ?? 0; session = got.session;
        lost = newest < synced; // The conversations were forgotten, and ids started again.
      }
      turns = [...got.turns, ...turns]; before = got.next;
    } while (synced && !lost && before !== null && before > synced);
    const fresh = started && !lost;
    view.steady(() => {
      if (lost) { known.clear(); era++; view.clear(); }
      if (!fresh) next = before;
      for (const turn of turns) {
        if (known.has(turn.id)) { view.update(turn); continue; }
        if (next !== null && turn.id < next) continue; // It comes with the page further back.
        const { hits, whole } = claim(turn, view.live());
        known.add(turn.id);
        for (const m of hits) if (whole) view.own(m, turn); else view.drop(m);
        if (!whole) view.add(turn, fresh);
      }
      view.session(session);
    });
    started = true; synced = newest;
  }

  /** Reads the newest saved turns. Called when the page connects and after each answer. */
  function sync() {
    if (running) { again = true; return running; }
    clearTimeout(timer);
    running = (async () => {
      try {
        do { again = false; await catchUp(); } while (again);
        failed = '';
      } catch (e) {
        again = false;
        const off = e.status === 503; // Her brain is off, which the page says elsewhere.
        failed = started || off ? '' : 'sync';
        if (!off) timer = setTimeout(sync, 3000);
      }
      running = null; show();
    })();
    show(); // Only now, because `busy` looks at `running`.
    return running;
  }

  /** Loads the page before the oldest turn. Resolves to true when it added something. */
  async function older() {
    if (reading || !started || next === null) return false;
    const at = next, was = era;
    reading = true; failed = ''; show();
    let added = false;
    try {
      const got = await page(at, OLDER);
      if (at === next && was === era) view.steady(() => {
        next = got.next;
        for (const turn of got.turns) if (!known.has(turn.id)) { known.add(turn.id); view.add(turn, false); }
        added = true; reading = false; show();
      });
    } catch (_) { failed = 'older'; }
    reading = false; show();
    return added;
  }

  return {
    sync, older,
    /** Soon, and once for a burst of events. */
    soon() { clearTimeout(timer); timer = setTimeout(sync, 300); },
    retry: () => failed === 'older' ? older() : sync(),
    has: id => known.has(id),
    know(id) { known.add(id); },
    /** The view took these turns off the page to keep it small. They can be loaded again. */
    forget(ids) {
      if (!ids.length) return;
      for (const id of ids) known.delete(id);
      next = Math.max(next ?? 0, ...ids.map(id => id + 1));
    },
  };
}
