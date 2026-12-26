// Listeners that pull the page away under every kind of event. Nothing may panic.
const TYPES = 'pointerover pointerenter mouseover mouseenter pointermove mousemove pointerout mouseout pointerleave mouseleave pointerdown mousedown pointerup mouseup click dblclick contextmenu auxclick focus focusin blur focusout keydown keypress keyup beforeinput input change select selectionchange submit reset invalid formdata toggle beforetoggle close cancel copy cut paste scroll wheel compositionstart compositionupdate compositionend'.split(' ');
const PAGE = `<form id=f><input id=a value=text><input id=c type=checkbox><input id=r type=radio name=g><input type=radio name=g checked>
  <textarea id=t>one\ntwo</textarea><select id=s><option>1<option>2</select><input id=n type=number value=1><input id=u type=range><label id=l for=c>label</label><button id=b>go</button></form>
  <details id=d><summary id=m>sum</summary>x</details><div id=e contenteditable>ed<b>it</b></div><dialog id=g><button id=h>in</button></dialog><a id=k href="#x">link</a>`;
const ACTIONS = {
  empty: () => (document.body.innerHTML = ''),
  'remove target': e => e.target.remove?.(),
  'remove focused': () => document.activeElement?.remove(),
  'change type': e => (e.target.type = 'checkbox'),
  blur: () => document.activeElement?.blur(),
  'clear text': e => { if (e.target.firstChild) e.target.textContent = ''; if ('value' in e.target) e.target.value = ''; },
  throw: () => { throw new Error('page error'); },
  'move body': e => { const f = document.createDocumentFragment(); f.append(...document.body.childNodes); document.body.append(f); },
};
async function drive() {
  const each = async (ids, f) => { for (const id of ids) { const x = document.getElementById(id); if (x) await f(x); } };
  await each(['a', 'c', 'r', 't', 's', 'n', 'u', 'l', 'm', 'e', 'k', 'b'], async x => {
    await input.move(x);
    await input.click(x, { count: 2 });
    for (const k of ['q', 'Backspace', 'Enter', ' ', 'ArrowUp', 'ArrowLeft', 'Shift+Home', 'Control+a', 'Control+c', 'Control+x', 'Control+v', 'Control+z', 'Delete', 'Tab', 'Escape']) await input.key(k);
    await __input('compose', 'x', 'xy');
  });
  document.getElementById('g')?.showModal();
  await input.key('Tab');
  await input.key('Escape');
  document.getElementById('f')?.requestSubmit();
  document.getElementById('f')?.reset();
}
for (const [name, act] of Object.entries(ACTIONS).filter((_, i) => i % PARTS === PART)) {
  test(name, async () => {
    const quiet = e => { ok(!/internal error/.test(e.message), e.message); e.preventDefault(); };
    addEventListener('error', quiet);
    for (const type of TYPES) {
      document.replaceChildren();
      document.append(document.createElement('html'));
      document.documentElement.append(document.createElement('body'));
      document.body.innerHTML = PAGE;
      let left = 3;
      const listener = e => { if (left-- > 0) act(e); };
      addEventListener(type, listener, true);
      await drive();
      removeEventListener(type, listener, true);
    }
    removeEventListener('error', quiet);
  });
}
