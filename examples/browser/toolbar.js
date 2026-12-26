const $ = (id) => document.getElementById(id);
const { send, on } = browser;

const CROSS = '<svg viewBox="0 0 16 16"><path d="M3 3l10 10 M13 3 3 13"/></svg>';
function button(title, icon, onClick) {
  const b = Object.assign(document.createElement('button'), { title, innerHTML: icon });
  b.addEventListener('click', (e) => (e.stopPropagation(), onClick()));
  return b;
}

on('state', ({ tabs, url, back, forward }) => {
  $('tabs').replaceChildren(
    ...tabs.map(({ id, title, active, loading }) => {
      const tab = Object.assign(document.createElement('div'), { className: `${active ? 'active' : ''} ${loading ? 'loading' : ''}`, title });
      const name = Object.assign(document.createElement('span'), { textContent: title });
      tab.append(name, button('Close (Ctrl+W)', CROSS, () => send('close', id)));
      tab.addEventListener('mousedown', (e) => send(e.button === 1 ? 'close' : 'select', id));
      return tab;
    }),
    button('New tab (Ctrl+T)', '<svg viewBox="0 0 16 16"><path d="M8 3v10 M3 8h10"/></svg>', () => send('open')),
  );
  if (document.activeElement !== $('address')) $('address').value = url ?? '';
  $('back').disabled = !back;
  $('forward').disabled = !forward;
});

for (const id of ['back', 'forward', 'reload']) $(id).addEventListener('click', () => send(id));
$('address').addEventListener('keydown', (e) => {
  if (e.key !== 'Enter' || !e.target.value.trim()) return;
  e.target.blur();
  send('go', e.target.value);
});
$('address').addEventListener('focus', (e) => e.target.select());
$('find').addEventListener('input', (e) => send('find', e.target.value));
$('find').addEventListener('keydown', (e) => {
  if (e.key === 'Enter') send('find', e.target.value, { forward: !e.shiftKey });
  else if (e.key === 'Escape') (e.target.hidden = true), send('stop-find');
});

function focus(field) {
  field.hidden = false;
  field.focus();
  field.select();
}
on('focus-address', () => focus($('address')));
on('focus-find', () => focus($('find')));
