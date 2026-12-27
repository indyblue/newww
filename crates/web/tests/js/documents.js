const XHTML = 'http://www.w3.org/1999/xhtml', SVG = 'http://www.w3.org/2000/svg', XLINK = 'http://www.w3.org/1999/xlink';
const parse = (text, type = 'text/xml') => new DOMParser().parseFromString(text, type);
const write = node => new XMLSerializer().serializeToString(node);

test('XML documents', () => {
  const d = parse('<?xml version="1.0"?><!-- c --><?go now?><a:Root xmlns:a="urn:a" xmlns="urn:d" X="1"><Item a:k="v">t &amp; <![CDATA[<u>]]></Item></a:Root>');
  ok(d instanceof XMLDocument);
  eq([d.contentType, d.documentElement.tagName, d.documentElement.prefix, d.documentElement.localName], ['text/xml', 'a:Root', 'a', 'Root']);
  eq([d.childNodes[1].nodeType, d.childNodes[1].target, d.childNodes[1].data], [7, 'go', 'now']);
  const item = d.querySelector('Item');
  eq([item.namespaceURI, item.textContent, item.getAttributeNS('urn:a', 'k'), item.getAttribute('a:k')], ['urn:d', 't & <u>', 'v', 'v']);
  eq([d.documentElement.getAttribute('X'), d.documentElement.getAttribute('x')], ['1', null]);
  eq(d.createElement('Foo').tagName, 'Foo');
  eq(d.getElementsByTagName('Item').length, 1);
  ok(parse('<a><b></a>').querySelector('parsererror'));
  const x = parse(`<html xmlns="${XHTML}"><body><p/>x</body></html>`, 'application/xhtml+xml');
  eq([x.body.firstChild.tagName, x.body.firstChild instanceof HTMLParagraphElement, x.createElement('b').namespaceURI], ['p', true, XHTML]);
});
test('writing XML', () => {
  const same = t => eq(write(parse(t)), t);
  same('<a xmlns="urn:a"><b/><c xmlns="">x &lt; y</c></a>');
  same('<p:a xmlns:p="urn:a" p:x="1"><p:b/></p:a>');
  same('<!DOCTYPE a PUBLIC "p" "s"><a q="&quot;&lt;&#10;"/>');
  const root = mount('<svg viewBox="0 0 1 1"><use xlink:href="#a"/><foreignObject><br><p></p></foreignObject></svg>');
  eq(write(root.firstChild), `<svg xmlns="${SVG}" viewBox="0 0 1 1"><use xmlns:xlink="${XLINK}" xlink:href="#a"/>` +
    `<foreignObject><br xmlns="${XHTML}" /><p xmlns="${XHTML}"></p></foreignObject></svg>`);
  const svg = document.createElementNS(SVG, 'svg');
  svg.setAttribute('xmlns', SVG);
  eq(write(svg), `<svg xmlns="${SVG}"/>`);
});
test('parseHTMLUnsafe creates an inert document with declarative shadow roots', () => {
  const html = '<div><template shadowrootmode=open>shadow</template></div><script>document.ran = true</script>';
  const d = Document.parseHTMLUnsafe(html);
  eq([d.URL, d.defaultView, d.compatMode, d.contentType], ['about:blank', null, 'BackCompat', 'text/html']);
  eq(d.body.firstChild.shadowRoot.textContent, 'shadow');
  eq(parse(html, 'text/html').body.firstChild.shadowRoot, null);
  ok(!d.ran && !document.ran);
  throws(() => Document.parseHTMLUnsafe(html, { sanitizer: {} }), 'NotSupportedError');
});
test('other documents', () => {
  const d = document.implementation.createHTMLDocument('A  b');
  eq([d.URL, d.title, d.location, d.defaultView, d.compatMode, d.contentType], ['about:blank', 'A b', null, null, 'CSS1Compat', 'text/html']);
  eq([d.implementation === d.implementation, d.body.isConnected], [true, true]);
  const div = d.createElement('div');
  eq([div.ownerDocument === d, document.createElement('p').ownerDocument === document], [true, true]);
  d.body.append(div);
  div.remove();
  ok(div.ownerDocument === d);
  document.body.append(div);
  ok(div.ownerDocument === document);
  div.remove();
  ok(div.ownerDocument === document && d.adoptNode(div).ownerDocument === d);
  throws(() => d.adoptNode(document), 'NotSupportedError');
  // Links go by the address of their document.
  const p = parse('<base href="http://a.example/x/"><a href="y">', 'text/html');
  eq([p.querySelector('a').href, p.baseURI, p.compatMode, p.URL === document.URL], ['http://a.example/x/y', 'http://a.example/x/', 'BackCompat', true]);
  const x = document.implementation.createDocument(SVG, 'svg');
  eq([x.contentType, x.documentElement.tagName], ['image/svg+xml', 'svg']);
  throws(() => x.append('text'), 'HierarchyRequestError');
  throws(() => x.append(x.createElement('b')), 'HierarchyRequestError');
  const type = document.implementation.createDocumentType('svg', '', '');
  throws(() => x.append(type), 'HierarchyRequestError');
  x.prepend(type);
  eq(x.doctype, type);
});
test('namespaces', () => {
  const d = parse('<a xmlns="urn:d" xmlns:p="urn:p"><p:b><c xmlns=""/></p:b></a>');
  const c = d.querySelector('c'), b = c.parentNode;
  eq([b.lookupNamespaceURI(null), b.lookupNamespaceURI('p'), c.lookupNamespaceURI(''), c.lookupNamespaceURI('xml')],
    ['urn:d', 'urn:p', null, 'http://www.w3.org/XML/1998/namespace']);
  eq([c.lookupPrefix('urn:p'), c.lookupPrefix('urn:d'), b.isDefaultNamespace('urn:d')], ['p', null, true]);
  throws(() => document.createElementNS(null, 'a:b'), 'NamespaceError');
  throws(() => document.createElement('1a'), 'InvalidCharacterError');
  throws(() => document.createCDATASection('x'), 'NotSupportedError');
  throws(() => document.createProcessingInstruction('a', '?>'), 'InvalidCharacterError');
});
test('attribute objects', () => {
  const e = mount('<p id=i class=c></p>').firstChild;
  const a = e.attributes[0];
  ok(a === e.attributes.id && a === e.getAttributeNode('ID') && a.ownerElement === e);
  eq(Object.getOwnPropertyNames(e.attributes), ['0', '1', 'id', 'class']);
  a.value = 'j';
  eq(e.id, 'j');
  e.removeAttribute('id');
  eq([a.value, a.ownerElement, e.attributes.length], ['j', null, 1]);
  const b = document.createAttribute('class');
  b.value = 'd';
  const old = e.setAttributeNode(b);
  eq([old.value, old.ownerElement, e.className, e.getAttributeNode('class') === b], ['c', null, 'd', true]);
  throws(() => document.body.setAttributeNode(b), 'InUseAttributeError');
  e.setAttributeNS(XLINK, 'x:href', '#');
  eq([e.getAttributeNodeNS(XLINK, 'href').name, e.attributes.getNamedItemNS(XLINK, 'href').prefix], ['x:href', 'x']);
  e.attributes.removeNamedItemNS(XLINK, 'href');
  throws(() => e.attributes.removeNamedItem('no'), 'NotFoundError');
  eq(e.attributes.length, 1);
});
test('names in collections', () => {
  const root = mount('<b id=x name=y></b><i id=length></i><u id=item></u>'), all = root.children;
  eq(Object.getOwnPropertyNames(all), ['0', '1', '2', 'x', 'y']);
  eq([all.x === all[0], all.y === all[0], all.length, typeof all.item, Object.keys(all).length], [true, true, 3, 'function', 3]);
  throws(() => { 'use strict'; delete all.x; }, 'TypeError');
  throws(() => { 'use strict'; all.y = 1; }, 'TypeError');
  all.own = 1;
  root.firstChild.id = 'own';
  eq(all.own, 1);
});
test('one record for a replacement', () => {
  const root = mount('<a></a><b></b><i></i>'), [a, b, i] = root.children;
  const o = new MutationObserver(() => {});
  o.observe(root, { childList: true });
  const u = document.createElement('u');
  root.replaceChild(u, b);
  const [r, more] = o.takeRecords();
  eq([r.addedNodes[0] === u, r.removedNodes[0] === b, r.previousSibling === a, r.nextSibling === i, more], [true, true, true, true, undefined]);
  root.innerHTML = '<p></p>';
  root.textContent = 'x';
  root.replaceChildren(a, b);
  eq(o.takeRecords().map(r => [r.addedNodes.length, r.removedNodes.length]), [[1, 3], [1, 1], [2, 1]]);
});
test('moveBefore', async () => {
  const log = [];
  customElements.define('x-moves', class extends HTMLElement { connectedMoveCallback() { log.push('moved') } connectedCallback() { log.push('in') } });
  customElements.define('x-stays', class extends HTMLElement { disconnectedCallback() { log.push('out') } connectedCallback() { log.push('again') } });
  const root = mount('<div id=a><p><input><x-moves></x-moves><x-stays></x-stays></p></div><div id=b><i></i></div>');
  const [a, b] = root.children, input = root.querySelector('input');
  input.focus();
  log.length = 0;
  b.moveBefore(a.firstChild, b.firstChild);
  eq([document.activeElement === input, b.innerHTML.startsWith('<p>'), a.innerHTML, log.join()], [true, true, '', 'moved,out,again']);
  throws(() => b.moveBefore(document.createElement('p'), null), 'HierarchyRequestError');
  throws(() => input.moveBefore(b, null), 'HierarchyRequestError');
  throws(() => b.moveBefore(input, a), 'NotFoundError');
});
test('classes for ordinary tags', () => {
  const log = [];
  class Fancy extends HTMLButtonElement { static observedAttributes = ['k']; connectedCallback() { log.push('in') } attributeChangedCallback(n, o, v) { log.push(v) } }
  const root = mount('<button is=x-fancy k=1></button><button></button>');
  customElements.define('x-fancy', Fancy, { extends: 'button' });
  const [a, b] = root.children;
  eq([a instanceof Fancy, b instanceof Fancy, log.join()], [true, false, '1,in']);
  const c = document.createElement('button', { is: 'x-fancy' });
  eq([c instanceof Fancy, new Fancy().localName, document.createElement('x-fancy') instanceof Fancy], [true, 'button', false]);
  throws(() => new HTMLButtonElement(), 'TypeError');
  throws(() => customElements.define('x-other', class extends HTMLElement {}, { extends: 'no-such' }), 'NotSupportedError');
});
test('FileReader', async () => {
  const read = (how, blob, ...rest) => new Promise((ok, no) => {
    const r = new FileReader(), log = [];
    for (const t of ['loadstart', 'progress', 'load']) r.addEventListener(t, () => log.push(t));
    r.onerror = no;
    r.onloadend = () => ok([r.result, log.join(), r.readyState]);
    r[how](blob, ...rest);
    throws(() => r[how](blob), 'InvalidStateError');
  });
  const blob = new Blob(['hé'], { type: 'text/plain' });
  eq(await read('readAsText', blob), ['hé', 'loadstart,progress,load', 2]);
  eq((await read('readAsDataURL', blob))[0], 'data:text/plain;base64,aMOp');
  eq((await read('readAsArrayBuffer', blob))[0].byteLength, 3);
  eq((await read('readAsBinaryString', blob))[0], 'h\xc3\xa9');
  const r = new FileReader();
  r.readAsText(blob);
  const gone = new Promise(ok => (r.onabort = ok));
  r.abort();
  await gone;
  eq([r.result, r.error.name], [null, 'AbortError']);
  const input = document.createElement('input'), data = new DataTransfer();
  input.type = 'file';
  data.items.add(new File(['x'], 'a.txt'));
  input.files = data.files;
  eq([input.value, input.files.length], ['C:\\fakepath\\a.txt', 1]);
  eq(await new Blob(['a\r\nb\r'], { endings: 'native' }).text(), 'a\nb\n');
  ok(URL.createObjectURL(blob).startsWith(`blob:${location.origin}/`));
  const files = new DataTransfer().files;
  eq([files instanceof FileList, files.length, files.item(0), [...files].length], [true, 0, null, 0]);
});
test('TextDecoder for other encodings', () => {
  const decode = (label, bytes, options) => new TextDecoder(label, options).decode(new Uint8Array(bytes));
  eq([decode('shift_jis', [0x93, 0xfa, 0x96, 0x7b]), decode('gb2312', [0xd6, 0xd0]), decode('cp1251', [0xcf, 0xf0])], ['日本', '中', 'Пр']);
  eq([new TextDecoder('latin1').encoding, new TextDecoder('GBK').encoding], ['windows-1252', 'gbk']);
  const d = new TextDecoder('euc-kr');
  eq(d.decode(new Uint8Array([0xc7]), { stream: true }) + d.decode(new Uint8Array([0xd1])), '한');
  throws(() => decode('utf-16le', [0, 0xd8], { fatal: true }), 'TypeError');
  throws(() => new TextDecoder('klingon'), 'RangeError');
});
test('variables of handlers in attributes', () => {
  const root = mount('<form id=f><input name=q value=1 onclick="ran = [value, q === this, form.id, title, typeof remove, event.type]"></form>');
  document.title = 'T';
  window.remove = 1;
  root.querySelector('input').click();
  eq(window.ran, ['1', true, 'f', '', 'number', 'click']);
});
test('forms between the rows of a table', () => {
  const root = mount('<table><form id=t><tr><td><input name=a></td></tr></form></table>');
  const input = root.querySelector('input');
  eq([input.form.id, input.form.elements.length, input.form.children.length], ['t', 1, 0]);
});
test('scripts that are filled later', async () => {
  const s = document.createElement('script');
  document.body.append(s);
  s.text = 'globalThis.ran = 1';
  eq(ran, 1);
  s.append(';ran = 2');
  eq(ran, 1);
  const m = document.createElement('script');
  m.type = 'module';
  m.textContent = `import text from 'data:text/plain,hello' with { type: 'text' };
import sheet from 'data:text/css,b{color:red}' with { type: 'css' };
globalThis.ran = [text, sheet.cssRules[0].cssText, import.meta.resolve('data:a')].join()`;
  document.body.append(m);
  await new Promise(r => (m.onload = r, setTimeout(r, 200)));
  eq(ran, 'hello,b { color: red; },data:a');
});
