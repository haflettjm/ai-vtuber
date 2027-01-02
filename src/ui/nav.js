// The navigation of Nova's pages: the Studio's views, the pages beside it, and the console at the bottom.
// The Studio draws its views itself. Every other page has <nav class="rail" data-here="..."> and gets the same rail here.
export const views = [
  { id: 'conversation', name: 'Conversation', glyph: '✉︎' },
  { id: 'performance', name: 'Performance', glyph: '∿' },
  { id: 'avatar', name: 'Avatar', glyph: '✦' },
].map(view => ({ ...view, href: `/studio/#${view.id}`, about: view.name }));
export const pages = [
  { id: 'memory', name: 'Memory', glyph: '❖', href: '/memory', about: 'Memory: what Nova knows and remembers' },
  { id: 'learning', name: 'Learning', glyph: '✎︎', href: '/learning', about: 'Learning: changes Nova suggests to herself' },
  { id: 'debug', name: 'Debug', glyph: '⌬', href: '/debug', about: 'Debug: live metrics, traces, face and motion test bench' },
  { id: 'theater', name: 'Theater', glyph: '▷', href: '/theater/', away: true, about: 'Theater, in a new tab' },
];
/** A view of the Studio too, but it stands apart at the end of the rail, with its name. */
export const settings = { id: 'console', name: 'Console', glyph: '⚙︎', href: '/studio/#console', about: 'Console: calls, brain, voice and settings', last: true };

if (typeof document !== 'undefined') for (const rail of document.querySelectorAll('nav.rail[data-here]')) {
  const make = (tag, props, ...kids) => { const n = document.createElement(tag); for (const k in props) n.setAttribute(k, props[k]); n.append(...kids); return n; };
  rail.append(make('a', { class: 'brand', href: '/studio/', 'aria-label': 'Nova Studio' }, 'N'), ...[...views, ...pages, settings].map(p =>
    make('a', { ...(p.last && { class: 'last' }), href: p.href, title: p.about, 'aria-label': p.about, ...(p.id === rail.dataset.here && { 'aria-current': 'page' }), ...(p.away && { target: '_blank', rel: 'noopener' }) },
      make('span', { class: 'glyph', 'aria-hidden': 'true' }, p.glyph), make('span', { class: 'label' }, p.name))));
}
