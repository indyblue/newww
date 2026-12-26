// What the Elements panel of the DevTools does, with `elements-app`.
'use strict';
const assert = require('node:assert');
const path = require('node:path');
const debug = require('./cdp.js');
const { Client } = debug;

/** All nodes of a `DOM.Node`. */
function* walk(n) {
  yield n;
  for (const c of [...(n.shadowRoots ?? []), ...(n.templateContent ? [n.templateContent] : []), ...(n.children ?? [])]) yield* walk(c);
}
const names = (n) => n.children.map((c) => c.nodeName);

async function dom(c) {
  await c.send('DOM.enable');
  const { root } = await c.send('DOM.getDocument');
  assert.deepEqual([root.nodeName, root.nodeType, names(root)], ['#document', 9, ['html', 'HTML']]);
  const html = root.children[1];
  assert.deepEqual(names(html), ['HEAD', 'BODY']);
  // Only so deep, without white space between elements.
  const body = html.children[1];
  assert.equal(body.children, undefined);
  assert.equal(body.childNodeCount, 6);
  c.send('DOM.requestChildNodes', { nodeId: body.nodeId });
  const { nodes, parentId } = await c.event('DOM.setChildNodes');
  assert.equal(parentId, body.nodeId);
  assert.deepEqual(nodes.map((n) => n.nodeName), ['DIV', 'UL', 'DIV', 'TEMPLATE', '#comment', 'SCRIPT']);
  const [box, list, host, template] = nodes;
  assert.deepEqual(box.attributes, ['id', 'box', 'class', 'a b', 'style', 'opacity: 1; top: 3px']);
  assert.equal(host.shadowRoots[0].shadowRootType, 'open');
  assert.equal(host.shadowRoots[0].childNodeCount, 2);
  assert.equal(template.templateContent.nodeName, '#document-fragment');
  const deep = await c.send('DOM.getDocument', { depth: -1 });
  const all = [...walk(deep.root)];
  assert.ok(all.some((n) => n.nodeValue === 'shadow') && all.some((n) => n.nodeValue === 'content'));

  // Changes by scripts.
  const inserted = c.event('DOM.childNodeInserted');
  await c.value(`{ const li = document.createElement('li'); li.id = 'new'; li.append('three'); list.append(li); } 0`);
  const three = await inserted;
  assert.equal(three.parentNodeId, list.nodeId);
  assert.deepEqual([three.node.nodeName, three.node.children[0].nodeValue], ['LI', 'three']);
  await c.value(`list.prepend(document.getElementById('new')); 0`);
  assert.equal((await c.event('DOM.childNodeRemoved')).nodeId, three.node.nodeId);
  assert.equal((await c.event('DOM.childNodeInserted')).previousNodeId, 0);
  await c.value(`box.title = 'tip'; box.removeAttribute('title'); box.dataset.x = '1'; document.getElementById('new').firstChild.data = '3'; 0`);
  assert.deepEqual(await c.event('DOM.attributeRemoved'), { nodeId: box.nodeId, name: 'title' });
  assert.deepEqual(await c.event('DOM.attributeModified'), { nodeId: box.nodeId, name: 'data-x', value: '1' });
  assert.equal((await c.event('DOM.characterDataModified')).characterData, '3');

  // Queries, also for what the client has not seen.
  const { nodeId: bold } = await c.send('DOM.querySelector', { nodeId: deep.root.nodeId, selector: '#box > b' });
  assert.equal(all.find((n) => n.nodeId === bold).nodeName, 'B');
  assert.equal((await c.send('DOM.querySelectorAll', { nodeId: list.nodeId, selector: 'li' })).nodeIds.length, 3);
  await assert.rejects(c.send('DOM.querySelector', { nodeId: deep.root.nodeId, selector: '>>' }));
  for (const [query, count] of [['<li', 3], ['two', 1], ['.item', 3], ['data-x', 1], ['shadow', 2]]) {
    const { searchId, resultCount } = await c.send('DOM.performSearch', { query });
    assert.ok(resultCount >= count - 1, `${query}: ${resultCount}`);
    const { nodeIds } = await c.send('DOM.getSearchResults', { searchId, fromIndex: 0, toIndex: resultCount });
    assert.ok(nodeIds.every((n) => n > 0));
    await c.send('DOM.discardSearchResults', { searchId });
  }

  // Between nodes and objects.
  const { object } = await c.send('DOM.resolveNode', { nodeId: box.nodeId });
  assert.deepEqual([object.subtype, object.className, object.description], ['node', 'HTMLDivElement', 'div#box.a.b']);
  assert.equal((await c.send('DOM.requestNode', { objectId: object.objectId })).nodeId, box.nodeId);
  assert.equal((await c.send('DOM.describeNode', { objectId: object.objectId })).node.backendNodeId, box.backendNodeId);
  assert.deepEqual((await c.send('DOM.pushNodesByBackendIdsToFrontend', { backendNodeIds: [list.backendNodeId] })).nodeIds, [list.nodeId]);
  await c.send('DOM.setInspectedNode', { nodeId: box.nodeId });
  assert.equal(await c.value('$0.id'), 'box');

  // Editing.
  await c.send('DOM.setAttributeValue', { nodeId: box.nodeId, name: 'title', value: 'by hand' });
  await c.event('DOM.attributeModified', (e) => e.name === 'title');
  await c.send('DOM.setAttributesAsText', { nodeId: box.nodeId, text: 'lang="en" dir=ltr', name: 'title' });
  assert.equal(await c.value('box.outerHTML.split(">")[0]'), '<div id="box" class="a b" style="opacity: 1; top: 3px" data-x="1" lang="en" dir="ltr"');
  await c.send('DOM.removeAttribute', { nodeId: box.nodeId, name: 'dir' });
  const li = await c.send('DOM.querySelector', { nodeId: list.nodeId, selector: '#new' });
  await c.send('DOM.setOuterHTML', { nodeId: li.nodeId, outerHTML: '<li id="a">a</li><li id="b">b</li>' });
  assert.equal(await c.value('list.children.length'), 4);
  const { nodeId: a } = await c.send('DOM.querySelector', { nodeId: list.nodeId, selector: '#a' });
  assert.equal((await c.send('DOM.getOuterHTML', { nodeId: a })).outerHTML, '<li id="a">a</li>');
  const { nodeId: section } = await c.send('DOM.setNodeName', { nodeId: a, name: 'section' });
  assert.equal(await c.value('list.firstElementChild.outerHTML'), '<section id="a">a</section>');
  await c.send('DOM.removeNode', { nodeId: section });
  const text = (await c.send('DOM.describeNode', { nodeId: bold, depth: 1 })).node.children[0];
  await c.send('DOM.setNodeValue', { nodeId: text.backendNodeId, value: 'BOLD' });
  assert.equal(await c.value('box.textContent'), 'Some BOLD text');
  await assert.rejects(c.send('DOM.removeNode', { nodeId: section + 1e9 }), /Could not find node/);
  return { box, list };
}

async function css(c, { box, list }) {
  await c.send('CSS.enable');
  const linked = (await c.event('CSS.styleSheetAdded', (e) => e.header.sourceURL.endsWith('style.css'))).header;
  const inline = (await c.event('CSS.styleSheetAdded', (e) => e.header.isInline)).header;
  assert.ok(inline.ownerNode > 0);
  const source = require('node:fs').readFileSync(path.join(__dirname, 'elements-app/style.css'), 'utf8');
  assert.equal((await c.send('CSS.getStyleSheetText', { styleSheetId: linked.styleSheetId })).text, source);

  const matched = await c.send('CSS.getMatchedStylesForNode', { nodeId: box.nodeId });
  assert.deepEqual(matched.inlineStyle.cssProperties.map((p) => p.name), ['opacity', 'top']);
  const rules = matched.matchedCSSRules.map((r) => r.rule);
  assert.deepEqual(rules.map((r) => [r.origin, r.selectorList.text.replace(/\s+/g, ' ')]).slice(-2), [['regular', '#box, p.none'], ['regular', '#box']]);
  assert.equal(rules[0].origin, 'user-agent');
  const rule = rules.at(-2);
  assert.deepEqual(matched.matchedCSSRules.at(-2).matchingSelectors, [0]);
  assert.equal(rule.styleSheetId, linked.styleSheetId);
  assert.equal(rule.media[0].text, '(min-width: 100px)');
  const seen = rule.style.cssProperties.map((p) => [p.name, p.value, p.parsedOk, p.disabled]);
  assert.deepEqual(seen, [['color', 'red', true, false], ['margin', '10px 20px', true, false], ['width', '5px', true, true], ['colr', 'blue', false, false]]);
  assert.equal(rule.style.cssProperties[1].longhandProperties.length, 4);
  assert.deepEqual(rule.style.cssProperties[0].range, { startLine: 2, startColumn: 11, endLine: 2, endColumn: 22 });
  assert.equal(matched.cssKeyframesRules[0].keyframes.length, 2);
  assert.ok(matched.inherited[0].matchedCSSRules.some((r) => r.rule.selectorList.text === 'body'));

  const computed = async (nodeId) => Object.fromEntries((await c.send('CSS.getComputedStyleForNode', { nodeId })).computedStyle.map((p) => [p.name, p.value]));
  assert.deepEqual([(await computed(box.nodeId)).color, (await computed(box.nodeId)).width], ['rgb(255, 0, 0)', '100px']);

  // Editing a rule and a `style` attribute.
  let { styles: [style] } = await c.send('CSS.setStyleTexts', { edits: [{ styleSheetId: linked.styleSheetId, range: rule.style.range, text: ' color: lime; ' }] });
  assert.deepEqual(style.cssProperties.map((p) => p.text), ['color: lime;']);
  await c.event('CSS.styleSheetChanged');
  assert.equal(await c.value('getComputedStyle(box).color + getComputedStyle(box).marginTop'), 'rgb(0, 255, 0)0px');
  await assert.rejects(c.send('CSS.setStyleTexts', { edits: [{ styleSheetId: linked.styleSheetId, range: style.range, text: 'color: red } p {' }] }), /not valid/);
  ({ styles: [style] } = await c.send('CSS.setStyleTexts', { edits: [{ styleSheetId: matched.inlineStyle.styleSheetId, range: matched.inlineStyle.range, text: 'top: 4px' }] }));
  assert.equal(await c.value('box.getAttribute("style")'), 'top: 4px');
  const { selectorList } = await c.send('CSS.setRuleSelector', { styleSheetId: linked.styleSheetId, range: { startLine: 1, startColumn: 2, endLine: 2, endColumn: 8 }, selector: '#box, #none' });
  assert.deepEqual(selectorList.selectors.map((s) => s.text), ['#box', '#none']);
  const { media } = await c.send('CSS.setMediaText', { styleSheetId: linked.styleSheetId, range: rule.media[0].range, text: 'print' });
  assert.equal(media.text, 'print');
  assert.equal(await c.value('getComputedStyle(box).color'), 'rgb(0, 0, 0)');

  // Sheets that scripts change, and new ones.
  await c.value('document.styleSheets[1].insertRule("#box { order: 7 }", 0)');
  await c.event('CSS.styleSheetChanged', (e) => e.styleSheetId === inline.styleSheetId);
  assert.match((await c.send('CSS.getStyleSheetText', { styleSheetId: inline.styleSheetId })).text, /^#box \{ order: 7; \}\n/);
  const again = await c.send('CSS.getMatchedStylesForNode', { nodeId: box.nodeId });
  assert.deepEqual(again.matchedCSSRules.at(-2).rule.style.cssProperties.map((p) => p.text), ['order: 7;']);
  const { styleSheetId } = await c.send('CSS.createStyleSheet', { frameId: linked.frameId });
  assert.equal((await c.event('CSS.styleSheetAdded', (e) => e.header.styleSheetId === styleSheetId)).header.origin, 'inspector');
  const start = { startLine: 0, startColumn: 0, endLine: 0, endColumn: 0 };
  const added = await c.send('CSS.addRule', { styleSheetId, ruleText: '#box { color: blue }', location: start });
  assert.equal(added.rule.selectorList.text, '#box');
  assert.equal(await c.value('getComputedStyle(box).color'), 'rgb(0, 0, 255)');

  // States that are not really there.
  const { nodeId } = await c.send('DOM.querySelector', { nodeId: list.nodeId, selector: '.item' });
  await c.send('CSS.forcePseudoState', { nodeId, forcedPseudoClasses: ['hover'] });
  assert.equal((await computed(nodeId)).color, 'rgb(0, 0, 255)');
  assert.equal((await c.send('CSS.getMatchedStylesForNode', { nodeId })).pseudoElements.find((p) => p.pseudoType === 'before').matches.length, 1);
  await c.send('CSS.forcePseudoState', { nodeId, forcedPseudoClasses: [] });
  assert.equal((await computed(nodeId)).color, 'rgb(0, 0, 0)');
  assert.deepEqual((await c.send('CSS.getBackgroundColors', { nodeId })).backgroundColors, ['rgb(238, 238, 238)']);
  assert.equal((await c.send('CSS.getPlatformFontsForNode', { nodeId })).fonts[0].glyphCount, 3);
  assert.ok((await c.send('CSS.collectClassNames', { styleSheetId: linked.styleSheetId })).classNames.includes('item'));
}

async function overlay(c, { box }) {
  const { model } = await c.send('DOM.getBoxModel', { nodeId: box.nodeId });
  assert.deepEqual([model.width, model.height, model.content], [112, 62, [6, 6, 106, 6, 106, 56, 6, 56]]);
  await c.send('Overlay.enable');
  const highlightConfig = { showInfo: true, contentColor: { r: 111, g: 168, b: 220, a: 0.66 } };
  await c.send('Overlay.highlightNode', { nodeId: box.nodeId, highlightConfig });
  await c.send('Overlay.hideHighlight');
  await c.send('Overlay.setInspectMode', { mode: 'searchForNode', highlightConfig });
  // The page does not notice that an element is picked.
  await c.value('globalThis.clicks = 0; onclick = () => clicks++; 0');
  const click = async () => { for (const type of ['mousePressed', 'mouseReleased']) await c.send('Input.dispatchMouseEvent', { type, x: 10, y: 10, button: 'left' }); };
  await c.send('Input.dispatchMouseEvent', { type: 'mousePressed', x: 10, y: 10, button: 'left' });
  assert.deepEqual(await c.event('Overlay.inspectNodeRequested'), { backendNodeId: box.backendNodeId });
  await click();
  assert.equal(await c.value('clicks'), 1);
  await c.send('Overlay.setShowViewportSizeOnResize', { show: true });
  await assert.rejects(c.send('Overlay.nothing'), (e) => e.code === -32601);
}

async function lists(c) {
  const { result } = await c.send('Runtime.evaluate', { expression: 'document.querySelectorAll("li")', generatePreview: true });
  assert.deepEqual([result.subtype, result.description, result.className], ['array', 'NodeList(2)', 'NodeList']);
  assert.deepEqual(result.preview.properties.map((p) => [p.name, p.subtype]), [['0', 'node'], ['1', 'node']]);
  await c.send('Debugger.enable');
  const { result: list } = await c.send('Runtime.evaluate', { expression: 'list.addEventListener("click", function clicked() {}, { passive: true }); list.onfocus = () => {}; list' });
  const { listeners } = await c.send('DOMDebugger.getEventListeners', { objectId: list.objectId });
  assert.deepEqual(listeners.map((l) => [l.type, l.passive, l.handler.className]), [['click', true, 'Function'], ['focus', false, 'Function']]);
  assert.ok(listeners[0].scriptId && listeners[0].lineNumber === 0);
}

async function storage(c) {
  const { root } = await c.send('DOM.getDocument');
  const { storageKey } = await c.send('Storage.getStorageKey', { frameId: root.frameId });
  await c.send('DOMStorage.enable');
  const storageId = { storageKey, isLocalStorage: false };
  await c.value('sessionStorage.setItem("a", "1")');
  assert.deepEqual((await c.event('DOMStorage.domStorageItemAdded')).newValue, '1');
  await c.send('DOMStorage.setDOMStorageItem', { storageId, key: 'a', value: '2' });
  assert.deepEqual((await c.send('DOMStorage.getDOMStorageItems', { storageId })).entries, [['a', '2']]);
  await c.send('DOMStorage.removeDOMStorageItem', { storageId, key: 'a' });
  assert.equal(await c.value('sessionStorage.length'), 0);
}

async function network(c) {
  const server = require('node:http').createServer((req, res) => {
    if (req.url === '/missing.png') res.statusCode = 404;
    res.setHeader('Access-Control-Allow-Origin', '*');
    res.setHeader('Content-Type', 'application/json; charset=utf-8');
    req.on('data', () => {}).on('end', () => res.end(JSON.stringify({ path: req.url })));
  });
  server.on('upgrade', (req, socket) => {
    const accept = require('node:crypto').createHash('sha1').update(`${req.headers['sec-websocket-key']}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`).digest('base64');
    socket.write(`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`);
    socket.write(Buffer.from([0x81, 2, ...Buffer.from('hi')]));
  });
  await new Promise((ok) => server.listen(0, '127.0.0.1', ok));
  const base = `http://127.0.0.1:${server.address().port}`;
  await c.value('fetch("style.css").then((r) => r.text()).then((t) => t.length)', { awaitPromise: true });
  await c.send('Network.enable');
  assert.ok(!c.events.some((e) => e.method.startsWith('Network.')), 'only what happens from now on');
  /** Follows a request to its end. */
  const follow = async (end) => {
    const sent = await c.event('Network.requestWillBeSent', (e) => e.request.url.endsWith(end));
    const own = (e) => e.requestId === sent.requestId;
    const answer = await c.event('Network.responseReceived', own);
    await c.event('Network.loadingFinished', own);
    return { sent, response: answer.response, body: () => c.send('Network.getResponseBody', { requestId: sent.requestId }) };
  };
  assert.equal(await c.value(`(async function ask() { return (await (await fetch("${base}/api", { method: "POST", body: "hi", headers: { "x-a": "b" } })).json()).path })()`, { awaitPromise: true }), '/api');
  const api = await follow('/api');
  assert.deepEqual([api.sent.type, api.sent.request.method, api.sent.request.headers['x-a'], api.response.status, api.response.mimeType], ['Fetch', 'POST', 'b', 200, 'application/json']);
  assert.equal(api.sent.initiator.stack.callFrames[0].functionName, 'ask');
  assert.deepEqual(await api.body(), { body: '{"path":"/api"}', base64Encoded: false });
  assert.equal((await c.send('Network.getRequestPostData', { requestId: api.sent.requestId })).postData, 'hi');

  await c.value(`for (const wait of [true, false]) { const x = new XMLHttpRequest(); x.open("GET", "${base}/xhr?" + wait, wait); x.send(); }`);
  for (const wait of [true, false]) assert.equal((await follow(`/xhr?${wait}`)).sent.type, 'XHR');
  await c.value(`new Image().src = "${base}/missing.png"`);
  const image = await follow('/missing.png');
  assert.deepEqual([image.sent.type, image.response.status], ['Image', 404]);
  await c.value('fetch("http://127.0.0.1:1/").catch(() => {}); 0');
  const { errorText } = await c.event('Network.loadingFailed');
  assert.match(errorText, /ECONNREFUSED/);
  await c.value(`globalThis.socket = new WebSocket("${base.replace('http', 'ws')}/chat"); socket.onmessage = () => socket.send(new Uint8Array([1, 2])); 0`);
  const { requestId } = await c.event('Network.webSocketCreated', (e) => e.url.endsWith('/chat'));
  const frames = [await c.event('Network.webSocketFrameReceived'), await c.event('Network.webSocketFrameSent')];
  assert.deepEqual(frames.map((f) => [f.requestId, f.response.opcode, f.response.payloadData]), [[requestId, 1, 'hi'], [requestId, 2, 'AQI=']]);
  server.close();

  // The page and what it loads.
  await c.send('Page.reload');
  const page = await follow('index.html');
  assert.deepEqual([page.sent.type, page.sent.requestId], ['Document', page.sent.loaderId]);
  assert.match((await page.body()).body, /^<!doctype html>/);
  const sheet = await follow('style.css');
  assert.deepEqual([sheet.sent.type, sheet.response.mimeType], ['Stylesheet', 'text/css']);
  await c.send('Network.disable');
}

/** Documents in frames are part of the tree. */
async function frames(c) {
  const server = require('node:http').createServer((req, res) => {
    res.setHeader('Content-Type', req.url === '/in.css' ? 'text/css' : 'text/html');
    res.end(req.url === '/in.css' ? 'p { color: blue }' : '<link rel="stylesheet" href="in.css"><p id="far">far <b>away</b></p>');
  });
  await new Promise((ok) => server.listen(0, '127.0.0.1', ok));
  const url = `http://127.0.0.1:${server.address().port}/`;
  await c.send('Network.enable');
  await c.send('DOM.getDocument', { depth: -1 });
  c.events.length = 0;
  await c.value(`globalThis.frame = document.createElement('iframe');
    frame.style = 'position: absolute; left: 50px; top: 60px; width: 200px; height: 100px; border: 0';
    frame.srcdoc = '<style>body { margin: 10px } p { color: red; margin: 0 }</style><p id=near style="height: 20px">near</p>';
    document.body.append(frame); 0`);
  const near = (n) => n.contentDocument?.documentURL === 'about:srcdoc';
  const { node } = await c.event('DOM.childNodeInserted', (e) => near(e.node));
  assert.equal(node.contentDocument.nodeName, '#document');
  const { frame: { parentId, id: frameId } } = await c.event('Page.frameNavigated', (e) => e.frame.url === 'about:srcdoc');
  assert.equal(frameId, node.frameId);
  const { frameTree } = await c.send('Page.getResourceTree');
  assert.deepEqual([frameTree.frame.id, frameTree.childFrames[0].frame.id], [parentId, frameId]);

  // Nodes in it work like others.
  const inside = async (selector, root) => (await c.send('DOM.querySelector', { nodeId: root.contentDocument.nodeId, selector })).nodeId;
  const p = await inside('#near', node);
  const { searchId, resultCount } = await c.send('DOM.performSearch', { query: '#near' });
  assert.deepEqual((await c.send('DOM.getSearchResults', { searchId, fromIndex: 0, toIndex: resultCount })).nodeIds, [p]);
  assert.equal((await c.send('DOM.getNodeForLocation', { x: 65, y: 75 })).nodeId, p);
  assert.deepEqual((await c.send('DOM.getBoxModel', { nodeId: p })).model.content.slice(0, 2), [60, 70]);
  const { object } = await c.send('DOM.resolveNode', { nodeId: p });
  assert.equal(object.description, 'p#near');
  assert.equal((await c.send('DOM.requestNode', { objectId: object.objectId })).nodeId, p);
  const color = async (nodeId) => (await c.send('CSS.getComputedStyleForNode', { nodeId })).computedStyle.find((x) => x.name === 'color').value;
  const { matchedCSSRules, inlineStyle } = await c.send('CSS.getMatchedStylesForNode', { nodeId: p });
  const { style } = matchedCSSRules.at(-1).rule;
  await c.event('CSS.styleSheetAdded', (e) => e.header.styleSheetId === style.styleSheetId && e.header.frameId === frameId);
  await c.send('CSS.setStyleTexts', { edits: [{ styleSheetId: style.styleSheetId, range: style.range, text: 'color: lime' }] });
  assert.equal(await color(p), 'rgb(0, 255, 0)');
  await c.send('CSS.setStyleTexts', { edits: [{ styleSheetId: inlineStyle.styleSheetId, range: inlineStyle.range, text: 'height: 30px' }] });
  assert.equal(await c.value('frame.contentDocument.getElementById("near").offsetHeight'), 30);
  await c.value('frame.contentDocument.getElementById("near").title = "tip"; 0');
  assert.equal((await c.event('DOM.attributeModified', (e) => e.name === 'title')).nodeId, p);

  // Another document takes its place, and brings requests.
  await c.value(`frame.removeAttribute('srcdoc'); frame.src = '${url}'; 0`);
  const { node: other } = await c.event('DOM.childNodeInserted', (e) => e.node.contentDocument?.documentURL === url);
  assert.equal(other.frameId, frameId);
  await c.event('CSS.styleSheetRemoved', (e) => e.styleSheetId === style.styleSheetId);
  for (const [address, type] of [[url, 'Document'], [`${url}in.css`, 'Stylesheet']]) {
    const sent = await c.event('Network.requestWillBeSent', (e) => e.request.url === address);
    assert.deepEqual([sent.type, sent.frameId], [type, frameId]);
    await c.event('Network.loadingFinished', (e) => e.requestId === sent.requestId);
    assert.ok((await c.send('Network.getResponseBody', { requestId: sent.requestId })).body.length > 10);
  }
  assert.equal(await color(await inside('#far', other)), 'rgb(0, 0, 255)');
  await assert.rejects(color(p), /Could not find node/);
  await c.value('frame.remove(); 0');
  assert.equal((await c.event('Page.frameDetached')).frameId, frameId);
  await c.send('Network.disable');
  server.close();
  c.events.length = 0;
}

/** The console and the debugger reach into frames, also those in frames. */
async function scriptsInFrames(c) {
  await c.send('Debugger.enable');
  c.events.length = 0;
  const context = (test) => c.event('Runtime.executionContextCreated', (e) => test(e.context)).then((e) => e.context);
  // Every frame starts with an empty document.
  const shown = (id) => context((x) => x.auxData.frameId === id && x.origin === 'about:srcdoc');
  const script = 'var place = "inner"; console.log("hello", { from: place });\nfunction twice(n) {\n  const r = n * 2;\n  return r;\n}\n//# sourceURL=inner.js';
  await c.value(`globalThis.frame = document.createElement('iframe'); globalThis.place = 'page';
    frame.srcdoc = ${JSON.stringify(`<p id=p>x</p><script>${script}</script><iframe srcdoc="<script>var place = 'innermost'</script>"></iframe>`)};
    document.body.append(frame); 0`);
  const parsed = await c.event('Debugger.scriptParsed', (e) => e.url === 'inner.js');
  const inner = parsed.executionContextId;
  const { frameTree } = await c.send('Page.getResourceTree');
  const frameId = frameTree.childFrames[0].frame.id;
  assert.equal(parsed.executionContextAuxData.frameId, frameId);
  const about = await context((x) => x.id === inner);
  assert.deepEqual(about.auxData, { isDefault: true, type: 'default', frameId });

  // The console
  const said = await c.event('Runtime.consoleAPICalled', (e) => e.args[0].value === 'hello');
  assert.equal(said.executionContextId, inner);
  assert.equal(said.stackTrace.callFrames[0].url, 'inner.js');
  assert.equal(await c.value('place'), 'page');
  assert.equal(await c.value('place', { contextId: inner }), 'inner');
  assert.equal(await c.value('place', { uniqueContextId: about.uniqueId }), 'inner');
  assert.equal(await c.value('new Promise((ok) => setTimeout(ok, 5, place))', { contextId: inner, awaitPromise: true }), 'inner');
  const { result } = await c.send('Runtime.evaluate', { expression: 'document.querySelector("p")', contextId: inner });
  assert.equal(result.description, 'p#p');
  const called = await c.send('Runtime.callFunctionOn', { objectId: result.objectId, functionDeclaration: 'function() { return this instanceof HTMLElement && place; }' });
  assert.equal(called.result.value, 'inner');
  const deepest = await shown(frameTree.childFrames[0].childFrames[0].frame.id);
  assert.equal(await c.value('place', { contextId: deepest.id }), 'innermost');
  await c.value('setTimeout(() => { throw new Error("oops"); }); 0', { contextId: inner });
  assert.equal((await c.event('Runtime.exceptionThrown')).exceptionDetails.executionContextId, inner);

  // The debugger, for code the frame runs and for code the page runs there.
  const { breakpointId, locations } = await c.send('Debugger.setBreakpointByUrl', { url: 'inner.js', lineNumber: 3 });
  assert.equal(locations.length, 1);
  for (const [expression, contextId] of [['setTimeout(() => { twice(21); 0; }); 0', inner], ['setTimeout(() => { frame.contentWindow.twice(21); 0; }); 0']]) {
    await c.value(expression, { contextId });
    const paused = await c.event('Debugger.paused');
    assert.deepEqual(paused.hitBreakpoints, [breakpointId]);
    assert.deepEqual([paused.callFrames.length, paused.callFrames[0].functionName], [2, 'twice']);
    const { callFrameId } = paused.callFrames[0];
    const inCall = async (expression) => (await c.send('Debugger.evaluateOnCallFrame', { callFrameId, expression })).result.value;
    assert.equal(await inCall('r + place'), '42inner');
    const caller = (await c.send('Debugger.evaluateOnCallFrame', { callFrameId: paused.callFrames[1].callFrameId, expression: 'place' })).result.value;
    assert.equal(caller, contextId ? 'inner' : 'page');
    // Everything else works meanwhile.
    assert.equal(await c.value('place'), 'page');
    assert.equal(await c.value('document.body.innerText.trim()', { contextId: inner }), 'x');
    assert.ok((await c.send('DOM.getDocument', { depth: -1 })).root);
    await c.send('Debugger.stepOut');
    assert.equal((await c.event('Debugger.paused')).callFrames.length, 1);
    await c.send('Debugger.resume');
    await c.event('Debugger.resumed');
  }
  await c.send('Debugger.removeBreakpoint', { breakpointId });
  // Whatever runs next stops, once.
  await c.send('Debugger.pause');
  const started = c.value('setTimeout(() => { place = 1; }); setTimeout(() => parent.setTimeout(() => { parent.place = 2; }), 5); 0', { contextId: inner });
  assert.equal((await c.event('Debugger.paused')).callFrames.length, 1);
  await c.send('Debugger.resume');
  await started;
  while (await c.value('place') !== 2);

  // Another document takes its place, then the frame goes.
  await c.value('frame.srcdoc = "<script>place = 3</script>"; 0');
  const gone = await c.event('Runtime.executionContextDestroyed', (e) => e.executionContextId === inner);
  assert.equal(gone.executionContextUniqueId, about.uniqueId);
  await assert.rejects(c.send('Runtime.evaluate', { expression: '1', contextId: inner }), /Cannot find context/);
  await assert.rejects(c.send('Runtime.getProperties', { objectId: result.objectId }), /Cannot find context/);
  const next = await shown(frameId);
  assert.equal(await c.value('place', { contextId: next.id }), 3);
  await c.value('frame.remove(); 0');
  await c.event('Runtime.executionContextDestroyed', (e) => e.executionContextId === next.id);
  await c.send('Debugger.disable');
  c.events.length = 0;
}

async function pageDomain(c) {
  const shot = async (params) => Buffer.from((await c.send('Page.captureScreenshot', params)).data, 'base64');
  const size = (png) => [png.readUInt32BE(16), png.readUInt32BE(20)];
  assert.deepEqual(size(await shot({ clip: { x: 0, y: 0, width: 40, height: 30, scale: 2 } })), [80, 60]);
  const pdf = Buffer.from((await c.send('Page.printToPDF', { landscape: true })).data, 'base64').toString('latin1');
  assert.ok(pdf.startsWith('%PDF-') && pdf.includes('/MediaBox[0 0 792.00 612.00]'));
  // Pictures of the page as it changes, one at a time.
  await c.send('Page.startScreencast', { format: 'png', maxWidth: 200, maxHeight: 200 });
  const first = await c.event('Page.screencastFrame');
  assert.deepEqual(size(Buffer.from(first.data, 'base64')), [200, 150]);
  await c.value('document.body.style.background = "red"; 0');
  await c.send('Page.screencastFrameAck', { sessionId: first.sessionId });
  assert.notEqual((await c.event('Page.screencastFrame')).data, first.data);
  await c.send('Page.stopScreencast');
  const { frameTree } = await c.send('Page.getResourceTree');
  assert.deepEqual(frameTree.resources.map((r) => r.type), ['Stylesheet']);
  const { content } = await c.send('Page.getResourceContent', { frameId: frameTree.frame.id, url: frameTree.frame.url });
  assert.match(content, /^<!doctype html>/);

  // A new document.
  c.events.length = 0;
  await c.send('Page.reload');
  for (const e of ['Page.frameNavigated', 'DOM.documentUpdated', 'CSS.styleSheetAdded', 'Page.loadEventFired']) await c.event(e);
  const { root } = await c.send('DOM.getDocument');
  assert.equal(root.children[1].nodeName, 'HTML');
}

debug(['--inspect=0', path.join(__dirname, 'elements-app')], async (_, get) => {
  let targets;
  do { targets = await get('/json/list'); } while (targets[1]?.title !== 'Elements');
  const c = await Client.open(targets[1].webSocketDebuggerUrl);
  await c.send('Runtime.enable');
  await c.send('Page.enable');
  const nodes = await dom(c);
  await css(c, nodes);
  await overlay(c, nodes);
  await pageDomain(c);
  await lists(c);
  await storage(c);
  await frames(c);
  await scriptsInFrames(c);
  await network(c);
});
