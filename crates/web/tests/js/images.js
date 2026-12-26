// An SVG picture of a given width.
const pic = (w, h = w) => 'data:image/svg+xml,' + encodeURIComponent(`<svg xmlns="http://www.w3.org/2000/svg" width="${w}" height="${h}"/>`);
const loaded = img => new Promise((yes, no) => { img.onload = yes; img.onerror = () => no(new Error('error event')); });
const width = img => decodeURIComponent(img.currentSrc).match(/width="(\d+)"/)?.[1];
test('srcset', async () => {
  const img = new Image();
  img.srcset = `${pic(30)} 3x, ${pic(20)} 2x, ${pic(11)} 1x`;
  img.src = pic(1);
  await loaded(img);
  eq([width(img), img.naturalWidth, img.complete], ['11', 11, true]);
  img.srcset = `${pic(30)} 1.5x,${pic(20)} 0.5x`;
  eq(width(img), '1', 'src counts as 1x');
  img.removeAttribute('srcset');
  eq(width(img), '1');
  img.srcset = `${pic(400)} 400w, ${pic(800)} 800w, ${pic(1600)} 1600w`;
  const at = sizes => (img.sizes = sizes, width(img));
  eq(at('300px'), '400');
  eq(at('(min-width: 1px) calc(500px + 10px), 100px'), '800');
  eq(at('(max-width: 1px) 100px, min(1200px, 5000px)'), '1600');
  eq(at('5000px'), '1600');
});
test('<picture>', async () => {
  const root = mount(`<picture><source type="image/avif" srcset="x.avif"><source media="(max-width: 1px)" srcset="${pic(5)}"><source srcset="${pic(6)}"><img src="${pic(7)}"></picture>`);
  const img = root.querySelector('img');
  await loaded(img);
  eq([width(img), img.offsetWidth], ['6', 6]);
  root.querySelectorAll('source')[1].media = '';
  await loaded(img);
  eq([width(img), img.offsetWidth], ['5', 5]);
});
test('lazy images', async () => {
  const root = mount(`<img id=a loading=lazy src="${pic(8)}"><div style="height:9000px"></div><img id=b loading=lazy src="${pic(9)}">`);
  const [a, b] = root.querySelectorAll('img'), log = [];
  b.onload = () => log.push('b');
  if (!a.complete) await loaded(a);
  await frame(), await frame();
  eq([a.offsetWidth, b.offsetWidth, b.complete, b.naturalWidth, log.length], [8, 0, false, 0, 0]);
  b.scrollIntoView();
  await loaded(b);
  eq([b.offsetWidth, b.complete], [9, true]);
  scrollTo(0, 0);
});
test('moving an image does not load it again', async () => {
  const root = mount('<div></div><p></p>');
  let n = 0;
  const img = new Image();
  img.onload = () => { if (n++ < 5) (n % 2 ? root.firstChild : root.lastChild).append(img); };
  img.src = pic(3);
  while (!n) await frame();
  for (let i = 0; i < 5; i++) await frame();
  eq([n, img.offsetWidth], [1, 3]);
});
