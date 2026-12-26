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
});
