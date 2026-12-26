eval('('.repeat(1e6))
eval('['.repeat(1e6))
eval('{'.repeat(1e6))
eval('!'.repeat(1e6)+'1')
eval('- '.repeat(1e6)+'1')
eval('typeof '.repeat(1e6)+'1')
eval('a=>'.repeat(1e6)+'1')
eval('a=>{'.repeat(1e5)+'}'.repeat(1e5))
eval('function f(){'.repeat(5000)+'}'.repeat(5000))
eval('1'+'+1'.repeat(1e6))
eval('1'+'**1'.repeat(1e6))
eval('1'+'?1:1'.repeat(1e6))
eval('1'+'?1'.repeat(1e6)+':1'.repeat(1e6))
eval('a'+'.a'.repeat(1e6))
eval('var a={};a'+'?.a'.repeat(1e6))
eval('var a=()=>a;a'+'()'.repeat(1e6))
eval('var a={};a'+'[0]'.repeat(1e5))
eval('new '.repeat(1e6)+'a')
eval('if(0);else '.repeat(1e6)+';')
eval('if(1)'.repeat(1e6)+';')
eval('for(;;)'.repeat(1e6)+';')
eval('a:'.repeat(1e6)+';')
eval('`${'.repeat(1e6))
eval('x='.repeat(1e6)+'1')
eval('['.repeat(5000)+'a'+']'.repeat(5000)+'=[]')
eval('({a:'.repeat(5000)+'a'+'})'.repeat(5000))
eval('1,'.repeat(1e6)+'1')
eval('1||'.repeat(1e6)+'1')
eval('1&&'.repeat(1e6)+'1')
eval('null??'.repeat(1e6)+'1')
eval('class A{a='.repeat(1e5))
eval('class A extends '.repeat(1e5)+'B{}'+'{}'.repeat(1e5))
eval('async()=>{'+'await '.repeat(1e6)+'1}')
eval('function*g(){'+'yield '.repeat(1e6)+'1}')
eval('do '.repeat(1e6)+';')
eval('try{'.repeat(1e5)+'}finally{}'.repeat(1e5))
eval('switch(1){case 1:'.repeat(1e5)+'}'.repeat(1e5))
eval('with({})'.repeat(1e5)+';')
eval('a'.repeat(5e6))
eval('"'+'a'.repeat(5e6)+'"')
eval('var '+Array.from({length:3e5},(_, i)=>'a'+i).join())
eval('(function(){var '+Array.from({length:3e5},(_, i)=>'a'+i).join()+'; return a299999})()')
eval('(function('+Array.from({length:3e5},(_, i)=>'a'+i).join()+'){})()')
eval('(function(){let x=0;'+'x++;'.repeat(1e6)+'return x})()')
eval('f('+'1,'.repeat(3e5)+'1)')
eval('['+'1,'.repeat(3e6)+'1]').length
eval('({'+Array.from({length:3e5},(_, i)=>'a'+i+':1').join()+'})')
eval('1'+'-1'.repeat(1e6)+';')
eval('1'.repeat(5e6))
eval('0x'+'f'.repeat(5e6)+'n')
eval('1'.repeat(3e6)+'n')
eval('"a"'+'+"a"'.repeat(1e6)).length
new RegExp('('.repeat(1e6))
new RegExp('('.repeat(1e5)+')'.repeat(1e5)).exec('')
new RegExp('(?:'.repeat(1e6)+')'.repeat(1e6)).exec('')
new RegExp('(?=('.repeat(1e5)+'))'.repeat(1e5)).exec('')
new RegExp('['.repeat(1e6),'v')
new RegExp('a|'.repeat(1e6)).exec('b')
new RegExp('a{1000}'.repeat(1e5)).exec('a')
new RegExp('((((a{1000}){1000}){1000}){1000}){1000}').exec('a'.repeat(1e6))
new RegExp('(a{0,2147483647}){0,2147483647}').exec('a'.repeat(1e6))
/(a+)+b/.exec('a'.repeat(30))
/(?:a|b)*c/.exec('ab'.repeat(5e6))
/(a|b)*c/.exec('ab'.repeat(5e6))
/(?:(a)|b)*?c/.exec('ab'.repeat(5e6))
/^(?:.*?,){20}x/.test('a,'.repeat(5000))
JSON.parse('['.repeat(1e7))
JSON.parse('['.repeat(1e6)+']'.repeat(1e6))
JSON.parse('{"a":'.repeat(1e6)+'1'+'}'.repeat(1e6))
JSON.parse('['.repeat(1e5)+']'.repeat(1e5),(k,v)=>v)
var a=[];for(var i=0;i<1e6;i++)a=[a];JSON.stringify(a)
var a=[];for(var i=0;i<1e6;i++)a=[a];String(a)
var a=[];for(var i=0;i<1e6;i++)a=[a];a.flat(Infinity)
var a=[];for(var i=0;i<1e6;i++)a={a};a=null
var a={};for(var i=0;i<3e6;i++)a={a};a=null
var a={};for(var i=0;i<1e6;i++)a={a};JSON.stringify(a)
var a={toJSON(){return {a:this}}};JSON.stringify(a)
var f=()=>0;for(let i=0;i<1e6;i++){let g=f;f=()=>g}f=null
var f=()=>0;for(let i=0;i<1e6;i++){let g=f;f=()=>g()}f()
var f=()=>0;for(let i=0;i<1e6;i++)f=f.bind();f()
var f=()=>0;for(let i=0;i<1e6;i++)f=new Proxy(f,{});f()
var f=function(){};for(let i=0;i<1e6;i++)f=new Proxy(f,{});new f
var f=function(){};for(let i=0;i<1e6;i++)f=f.bind();new f
var f=function(){};for(let i=0;i<1e6;i++)f=f.bind();({}) instanceof f
var f={};for(let i=0;i<1e6;i++)f=new Proxy(f,{});f.x
var f={};for(let i=0;i<1e6;i++)f=new Proxy(f,{});f.x=1
var f={};for(let i=0;i<1e6;i++)f=new Proxy(f,{});'x' in f
var f={};for(let i=0;i<1e6;i++)f=new Proxy(f,{});delete f.x
var f={};for(let i=0;i<1e6;i++)f=new Proxy(f,{});Object.keys(f)
var f={};for(let i=0;i<1e6;i++)f=new Proxy(f,{});Object.getPrototypeOf(f)
var f={};for(let i=0;i<1e6;i++)f=new Proxy(f,{});Object.setPrototypeOf(f,null)
var f={};for(let i=0;i<1e6;i++)f=new Proxy(f,{});Object.isExtensible(f)
var f={};for(let i=0;i<1e6;i++)f=new Proxy(f,{});Object.preventExtensions(f)
var f={};for(let i=0;i<1e6;i++)f=new Proxy(f,{});Object.defineProperty(f,'x',{value:1})
var f={};for(let i=0;i<1e6;i++)f=new Proxy(f,{});Object.getOwnPropertyDescriptor(f,'x')
var f=[];for(let i=0;i<1e6;i++)f=new Proxy(f,{});Array.isArray(f)
var f=[];for(let i=0;i<1e6;i++)f=new Proxy(f,{});Object.prototype.toString.call(f)
var f=[];for(let i=0;i<1e6;i++)f=new Proxy(f,{});[].concat(f)
var f=[];for(let i=0;i<1e6;i++)f=new Proxy(f,{});f=null
var f={};for(let i=0;i<1e6;i++)f=Object.create(f);f.x
var f={};for(let i=0;i<1e6;i++)f=Object.create(f);f.x=1
var f={};for(let i=0;i<1e6;i++)f=Object.create(f);'x' in f
var f={};for(let i=0;i<1e6;i++)f=Object.create(f);for(let k in f);
var f={};for(let i=0;i<1e6;i++)f=Object.create(f);f instanceof Array
var f={};f.__proto__=new Proxy(f,{});f.x
var f={};f.__proto__=new Proxy(f,{});f.x=1
var f={};f.__proto__=new Proxy(f,{});'x' in f
var f={};f.__proto__=new Proxy(f,{});for(let k in f);
var f={};f.__proto__=new Proxy(f,{});f instanceof Array
var f={get x(){return this.x}};f.x
var f={set x(v){this.x=v}};f.x=1
var f={toString(){return ''+this}};''+f
var f={valueOf(){return +this}};+f
var f={[Symbol.toPrimitive](){return +this}};+f
var f=()=>[2,1].sort(f);f()
var f=()=>[2,1].map(f);f()
var f=()=>[2,1].reduce(f);f()
var f=()=>[2,1].find(f);f()
var f=()=>new Int8Array([2,1]).sort(f);f()
var f=()=>'a'.replace('a',f);f()
var f=()=>'a'.replace(/a/g,f);f()
var f=()=>'a'.replaceAll('a',f);f()
var f=()=>Array.from([1],f);f()
var f=()=>new Map([[1,1]]).forEach(f);f()
var f=()=>JSON.parse('[1]',f);f()
var f=()=>JSON.stringify([1],f);f()
var f=()=>Reflect.apply(f,null,[]);f()
var f=()=>f.call();f()
var f=()=>f.apply();f()
var f=()=>f(...[]);f()
var f=()=>eval('f()');f()
var f=()=>Function('f()')();f()
var f=()=>f``;f()
function f(){new f};f()
class A{constructor(){new A}};new A
class A{static a=new A;b=new A};new A
class A{constructor(){return Reflect.construct(A,[])}};new A
class B{};class A extends B{constructor(){super();new A}};new A
var f=function*(){yield*f()};f().next()
var f=async()=>{await f()};f()
var f=async function*(){for await(var x of f());};f().next()
var f=()=>{try{f()}finally{f()}};f()
var f=()=>{try{f()}catch(e){f()}};f()
var f={[Symbol.iterator](){return [...f]}};[...f]
var f={get then(){return Promise.resolve(f)}};Promise.resolve(f)
var p=Promise.resolve();for(let i=0;i<1e6;i++)p=p.then(()=>{})
var p=new Promise(()=>{});for(let i=0;i<1e6;i++)p=p.then(()=>{});p=null
var a=[];a[0]=a;JSON.stringify(a)
var a=[];a[0]=a;String(a)
var a=[];a[0]=a;a.flat(Infinity)
var it=[1].values();for(let i=0;i<1e6;i++)it=it.map(x=>x);it.next()
var it=[1].values();for(let i=0;i<1e6;i++)it=it.map(x=>x);it.return()
var m=new Map;for(let i=0;i<1e6;i++)m=new Map([[m,m]]);m=null
var m=new Set;for(let i=0;i<1e6;i++)m=new Set([m]);m=null
var m={};for(let i=0;i<1e6;i++){let w=new WeakMap;w.set(m,w);m=[w,m]};m=null
var e=new Error('x');for(let i=0;i<1e6;i++)e=new Error('x',{cause:e});e=null
var e=new Error('x');for(let i=0;i<1e6;i++)e=new Error('x',{cause:e});throw e
var e=new Error('x');for(let i=0;i<1e6;i++)e=new AggregateError([e]);throw e
var s='a';for(let i=0;i<1e6;i++)s=s+'b';s.length
var s='a';for(let i=0;i<1e6;i++)s='b'+s;s.length
var s='a'.repeat(100);for(let i=0;i<1e6;i++)s=s+'b';s.charCodeAt(5)
var s='a'.repeat(100);for(let i=0;i<1e6;i++)s='b'+s;s.charCodeAt(5)
var s='a'.repeat(100);for(let i=0;i<1e6;i++)s='b'+s;s=null
var s='aaaa';for(;;)s+=s
'a'.repeat(2**30)
'a'.repeat(2**53)
'ab'.repeat(2**29-1).length
'a'.padStart(2**30)
'a'.padEnd(2**31,'abc')
'\u1234'.repeat(2**29).length
'a'.repeat(2**29).replaceAll('a','bbbb')
'a'.repeat(2**28).replace(/a/g,'bbbbbbbb')
'a'.repeat(2**28).split('')
'a'.repeat(2**29).normalize('NFKD').length
'\ufdfa'.repeat(2**27).normalize('NFKD').length
'\u0390'.repeat(2**29).toUpperCase().length
encodeURIComponent('\u1234'.repeat(2**28)).length
escape('\u1234'.repeat(2**28)).length
JSON.stringify('\0'.repeat(2**29)).length
new Array(2**32)
new Array(2**32-1).fill(0)
new Array(2**32-1).join()
new Array(2**32-1).join('')
new Array(2**32-1).sort()
new Array(2**32-1).slice()
new Array(2**32-1).toSorted()
new Array(2**32-1).with(0,1)
new Array(2**32-1).concat([1])
new Array(2**32-1).map(x=>x)
new Array(2**31).reverse()
new Array(2**32-1).indexOf(1)
new Array(2**32-1).includes(1)
new Array(2**32-1).keys().next()
[...new Array(2**32-1)]
Array.from({length:2**53-1})
Array.from({length:2**32-1})
Math.max.apply(null,{length:2**32-1})
Math.max.apply(null,{length:1e8})
Math.max(...new Array(1e8))
String.fromCharCode.apply(null,{length:1e8})
Reflect.construct(Array,{length:1e9})
Array.prototype.concat.apply([],{length:1e8})
Function.prototype.bind.apply(Math.max,{length:1e8})
var a=[];a.length=2**32-1;a.push(1)
var a=[];a[2**32-2]=1;a.unshift(1)
var a=[1];a[2**31]=1;a.splice(0,1)
var a=[1];a[2**31]=1;a.shift()
var a=[];a[1e9]=1;a.fill(1)
var a=[];for(var i=0;;i++)a.push(i)
var a=[];for(var i=0;;i++)a.push({})
var a=[];for(var i=0;;i++)a.push('x'+i)
var a=[];for(var i=0;;i++)a.push(new Uint8Array(1e6))
var a=[];for(var i=0;;i++)a.push('x'.repeat(1e6))
var m=new Map;for(var i=0;;i++)m.set(i,i)
var o={};for(var i=0;;i++)o['a'+i]=i
var a;for(;;)a=[a,a]
var a='x';for(;;)a=[a,a].join()
new ArrayBuffer(2**53-1)
new ArrayBuffer(2**40)
new ArrayBuffer(2**36)
new ArrayBuffer(1,{maxByteLength:2**45})
new SharedArrayBuffer(2**45)
new Uint8Array(2**45)
new Float64Array(2**40)
new Float64Array({length:2**40})
new Uint8Array(1e9).join().length
new Uint8Array(2e9).map(x=>x).length
new Uint8Array(5e8).toString().length
Array.from(new Uint8Array(1e9))
2n**(2n**64n)
2n**(2n**40n)
2n**(2n**30n)
1n<<(2n**40n)
1n<<(2n**30n)
1n<<(2n**64n)
1n>>(2n**64n)
1n>>-(2n**40n)
var a=3n;for(;;)a*=a
var a=1n<<20000000n;(a*a).toString().length
(3n**1000000n).toString().length
BigInt('1'.repeat(1e7))
BigInt('0x'+'1'.repeat(3e8))
BigInt.asUintN(2**53-1,-1n)
BigInt.asIntN(2**53-1,-1n)
BigInt.asUintN(2**40,-1n)
1e300.toFixed(100)
1.5.toString(2)
Number.MIN_VALUE.toString(2)
(1e21).toLocaleString('en',{minimumFractionDigits:100})
new Intl.NumberFormat('en',{minimumIntegerDigits:21}).format(1n<<100000n).length
new Date(8.64e15).toLocaleString()
new Date(-8.64e15).toString()
Object.fromEntries({[Symbol.iterator]:()=>({next:()=>({value:[Math.random(),1]})})})
new Set({[Symbol.iterator]:()=>({next:()=>({value:Math.random()})})})
Array.from({[Symbol.iterator]:()=>({next:()=>({value:1})})})
var a=[3,2,1];a.sort((x,y)=>{a.length=0;return x-y})
var a=[3,2,1];a.sort((x,y)=>{a.sort();return x-y})
var a=[3,2,1];a.map(x=>{a.length=0;a.push(1,2,3,4)})
var a=[3,2,1];a.splice(0,1,{valueOf(){a.length=0}});a.fill({},0,{valueOf(){a.length=0;return 3}})
var a=[1,2,3];a.indexOf(1,{valueOf(){a.length=0;return 0}});a.includes(1,{valueOf(){a.length=0;return 0}})
var a=[1,2,3];a.copyWithin(0,{valueOf(){a.length=1;return 1}})
var a=[1,2,3];a.slice({valueOf(){a.length=1;return 0}})
var a=[1,2,3];a.concat({get [Symbol.isConcatSpreadable](){a.length=0;return true},length:2})
var a=[{toString(){a.length=0;return 'x'}},2,3];a.join();a.toString()
var a=[{toString(){a.length=0;return 'x'}},2,3];a.sort()
var a=new Uint8Array(8);a.sort((x,y)=>{a.buffer.transfer();return 1})
var b=new ArrayBuffer(8,{maxByteLength:16});var a=new Uint8Array(b);a.fill(1,0,{valueOf(){b.resize(0);return 8}});a.set([1,2,{valueOf(){b.resize(0);return 1}},4])
var b=new ArrayBuffer(8,{maxByteLength:16});var a=new Uint8Array(b);a.subarray({valueOf(){b.resize(0);return 0}});a.slice(0,{valueOf(){b.resize(2);return 8}})
var b=new ArrayBuffer(8,{maxByteLength:16});var a=new DataView(b);a.setInt32(0,{valueOf(){b.resize(0);return 0}});
var a=new Uint8Array(8);Atomics.store(a,7,{valueOf(){a.buffer.transfer();return 1}})
var a=new Uint8Array(8);a.set({length:8,get 0(){a.buffer.transfer();return 1}})
var a=new Uint8Array(8);a.copyWithin(0,{valueOf(){a.buffer.transfer();return 1}});
var a=new Uint8Array(8);a.lastIndexOf(0,{valueOf(){a.buffer.transfer();return 7}});
var a=new Uint8Array(8);a.with(0,{valueOf(){a.buffer.transfer();return 7}});
var m=new Map([[1,1],[2,2]]);m.forEach((v,k)=>{m.clear();m.set(3,3);if(m.x>5)m.clear();m.x=(m.x|0)+1;if(m.x>9)throw 1})
var m=new Map([[1,1],[2,2]]);for(let x of m){m.delete(x[0]);m.set(x[0]+1,1);if(x[0]>1e5)break}
var m=new Map;m.getOrInsertComputed(1,()=>{m.set(1,2);m.clear();return 3})
var s=new Set([1,2]);s.union({size:1,has(){},keys(){s.clear();return [1].values()}})
var s=new Set([1,2,3]);s.difference({size:9,has(){s.clear();return true},keys(){}})
var s=new Set([1,2,3]);s.intersection({size:9,has(){s.clear();s.add(4);return true},keys(){}})
var r=/a/g;r[Symbol.replace]=undefined;'aa'.replace(r,()=>{r.compile('b')})
var r=/a/g;'aaa'.replace(r,()=>{r.compile('b','g');r.lastIndex=99;return 'x'})
var r=/a/y;r.lastIndex={valueOf(){r.compile('((((b))))');return 0}};r.exec('a')
var g=(function*(){g.next()})();g.next()
var g=(function*(){g.return()})();g.next()
var g=(function*(){try{yield 1}finally{g.return()}})();g.next();g.return()
var o={get a(){delete o.a;delete o.b;return 1},b:2,c:3};Object.assign({},o);({...o});JSON.stringify(o);Object.entries(o)
var o={a:1,b:2,c:3};for(let k in o){delete o.a;delete o.b;o.d=1;for(let j in o)delete o[j]}
var o={};Object.defineProperty(o,'a',{get(){Object.defineProperty(o,'a',{value:1});return 2},configurable:true});o.a
var o=[1,2,3];Object.defineProperty(o,1,{get(){o.length=0;return 1},configurable:true});[...o];o.concat();o.reverse()
Object.defineProperty(Array.prototype,0,{set(v){this.length=0}});var a=[];a[0]=1;a.push(1)
Array.prototype.__proto__=new Proxy({},{get(t,k){return k}});[,1][0];[].x
Object.prototype.__proto__=new Proxy({},{})
globalThis.__proto__=new Proxy({},{has(t,k){return k in t},get(t,k,r){return r[k]}});zzz
var w=new WeakRef({});var f=new FinalizationRegistry(()=>{f.register({},1)});f.register({},1)
new Function('a'.repeat(1e6),'return 1')
new Function('...'.repeat(1e5),'return 1')
Array.prototype.concat.call(...Array(1e5).fill([1])).length
Symbol('a'.repeat(1e8)).toString().length
new Error('a'.repeat(5e8)).toString().length
var e=new Error;e.name='a'.repeat(2**29);e.message='a'.repeat(2**29+5);String(e).length
('a'.repeat(2**29)+'b').localeCompare('a'.repeat(2**29))
String.raw({raw:{length:2**53-1}})
String.raw({raw:{length:1e8,0:'a'}},'b')
new DisposableStack().use({[Symbol.dispose](){throw 1}}).dispose
var d=new DisposableStack;d.defer(()=>d.dispose());d.dispose()
var d=new DisposableStack;for(let i=0;i<1e5;i++)d.defer(()=>{throw i});d.dispose()
var a=[];for(let i=0;i<60;i++)a=[a,a];JSON.stringify(a)
var a=[];for(let i=0;i<60;i++)a={a,b:a};JSON.stringify(a)
var a=[];for(let i=0;i<60;i++)a=[a,a];String(a)
var a=[];for(let i=0;i<60;i++)a=[a,a];a.flat(Infinity)
var a=[];for(let i=0;i<60;i++)a=[a,a];JSON.stringify(a,null,'          ')
JSON.stringify({length:2**32-1,__proto__:[]});JSON.stringify(new Array(2**32-1))
JSON.stringify([1],new Array(2**32-1))
'a'.repeat(2**28).replace(/a/g,'x'.repeat(1000))
'a'.repeat(2**28).replace(/a/g,'$&'.repeat(1000))
'a'.repeat(2**28).replaceAll('a','$`')
'a'.repeat(1e5).replace(/a/g,"$'$`")
'a'.repeat(2**28).match(/a/g)
[...'a'.repeat(2**28).matchAll(/a/g)]
'a'.repeat(2**28).split(/a/)
[...'a'.repeat(2**28)]
Object.keys('a'.repeat(2**28))
Object.assign({},'a'.repeat(2**28))
({...'a'.repeat(2**28)})
Object.getOwnPropertyDescriptors('a'.repeat(1e7))
var x='a'.repeat(1e6),a=[];for(;;)a.push(x+=1,x.charCodeAt(3))
var x='a'.repeat(1e6),a=[];for(;;)a.push((x+'b').toUpperCase())
var x='a'.repeat(1e6),a=[];for(;;)a.push(`${x}b`.slice(1)+a.length)
for(;;){let b=new Uint8Array(1e7);let o={b};o.o=o}
for(;;){let b='x'.repeat(1e7).toUpperCase();let o={b};o.o=o}
var a=[];for(;;)a.push(new Array(1e5).fill(0))
var a=[];for(;;)a.push(new Map(Array.from({length:1000},(_, i)=>[i,i])))
var a=[];for(;;)a.push(()=>a)
var a=[];for(;;)a.push(/x/.exec('x'))
var a=[];for(;;)a.push(3n**1000n)
var a=[];for(;;){try{a.push('x'.repeat(1e6))}catch{}}
var a=[];for(;;){try{a.push({})}catch{}}
var f=()=>{try{for(;;)a.push({})}catch{f()}},a=[];f()
var a=[1];for(;;)a=a.concat(a)
var a=[1];for(;;)a.push(...a)
var a=[1];for(;;)a=[...a,...a]
var a=[1];for(;;)a.splice(0,0,...a)
var s=new Set;for(;;)s.add(Symbol())
var m=new WeakMap,a=[];for(;;){let o={};a.push(o);m.set(o,[o])}
for(;;)Symbol.for(Math.random())
var o={};for(;;)o[Math.random()]=1
for(;;)eval('var a'+Math.random().toString(36).slice(2))
for(;;)Function('return '+Math.random())
for(;;)new RegExp(Math.random())
(function f(){f.apply(null,Array(1e4))})()
(function f(...a){f(...a,1)})()
async function f(){await 0;return f()};f()
(async function(){for(;;)await 0})()
function f(){Promise.resolve().then(f)};f()
function f(){return new Promise(r=>r(f()))};f()
var p=Promise.resolve();p.then=function(){return p.finally(()=>{})};Promise.all([p]);Promise.race([p]);p.finally()
Promise.all({[Symbol.iterator]:()=>({next:()=>({value:1})})})
Promise.all({[Symbol.iterator]:()=>({next:()=>({value:{then(){}}})})})
Array.fromAsync({[Symbol.asyncIterator]:()=>({next:()=>({value:1})})})
Array.fromAsync({length:2**53-1})
Iterator.from({next:()=>({value:1})}).drop(Infinity).next()
Iterator.from({next:()=>({value:1})}).drop(2**53).next()
Iterator.from({next:()=>({value:1})}).toArray()
Iterator.from({next:()=>({value:1})}).filter(()=>false).next()
Iterator.from({next:()=>({value:1})}).flatMap(()=>[]).next()
Iterator.zip({[Symbol.iterator]:()=>({next:()=>({value:[]})})})
Object.groupBy({[Symbol.iterator]:()=>({next:()=>({value:1})})},()=>1)
Math.sumPrecise({[Symbol.iterator]:()=>({next:()=>({value:1})})})
new WeakSet({[Symbol.iterator]:()=>({next:()=>({value:{}})})})
for(;;)try{throw new Error('x'.repeat(1e6))}catch(e){e.stack}
Error.stackTraceLimit=Infinity;(function f(){try{f()}catch(e){throw new Error(e.stack)}})()
Error.prepareStackTrace=()=>{throw new Error};new Error().stack
Error.prepareStackTrace=()=>new Error().stack;new Error().stack
Object.defineProperty(Error.prototype,'name',{get(){return String(new Error)}});String(new Error)
throw {toString(){throw this}}
throw {get stack(){return this.stack}}
throw new Proxy(new Error,{get(t,k,r){return r[k]}})
throw Object.create(new Proxy({},{get(t,k,r){throw r}}))
var o={};o.toString=()=>o;o.valueOf=()=>o;''+o
Object.prototype.toString.call({get [Symbol.toStringTag](){return 'x'.repeat(2**29-24)}})
Function.prototype.toString.call(eval('(function(){'+';'.repeat(1e7)+'})')).length
new Date(NaN,{valueOf(){return 1}});new Date(2**53,2**53,2**53,2**53);Date.UTC(1e300,1e300);new Date(8.64e15).setMonth(1e300)
Date.parse('1'.repeat(1e7));Date.parse('('.repeat(1e6))
parseInt('9'.repeat(1e7),36);parseFloat('9'.repeat(1e7));Number('0x'+'f'.repeat(1e7));Number('.'+'0'.repeat(1e7)+'1')
Number('1e'+'9'.repeat(1e7));(1e21).toString(36);Number.MAX_VALUE.toString(2)+Number.MIN_VALUE.toString(3)
Temporal.PlainDate.from('9'.repeat(1e6))
Temporal.PlainDate.from('2020-01-01').add({days:1e300})
Temporal.Duration.from({nanoseconds:Number.MAX_SAFE_INTEGER}).total({unit:'years',relativeTo:'2020-01-01'})
Temporal.Duration.from({years:4294967295}).round({largestUnit:'days',relativeTo:'2020-01-01'})
Temporal.Instant.fromEpochNanoseconds(10n**400n)
Temporal.PlainDate.from('-271821-04-19').until('+275760-09-13',{largestUnit:'days'}).toString()
new Intl.NumberFormat('en',{maximumFractionDigits:100,minimumFractionDigits:100}).format(1e300)
new Intl.NumberFormat('en-'+'x-aaaaaaaa'.repeat(1e5))
new Intl.DateTimeFormat('en',{timeZone:'x'.repeat(1e7)})
new Intl.Collator('de').compare('\u00e4'.repeat(1e7),'\u00e4'.repeat(1e7)+'b')
[...new Intl.Segmenter('en',{granularity:'word'}).segment('a '.repeat(1e7))]
new Intl.ListFormat('en').format({[Symbol.iterator]:()=>({next:()=>({value:'a',done:false})})})
/(?<!(?<!(?<!a+)+)+)b/.exec('a'.repeat(1e5)+'b')
/((a?){1000}){1000}b/.exec('a'.repeat(1e4))
/(?:){0,4294967295}x/.exec('a')
/(?:a?){4294967295}/.exec('a')
/(?:a*)*b/.exec('a'.repeat(1e5))
/\1(a)/.exec('a'.repeat(1e6));/(?:\1(a))*/.exec('a'.repeat(1e6))
/(?=(a*))\1b/.exec('a'.repeat(1e5))
/[\p{L}--[a-z]]+/v.exec('\u00e9'.repeat(1e7))
/^(.*)(.*)(.*)(.*)(.*)(.*)$/s.exec('a'.repeat(1e4)+'\n'.repeat(1e4))
/\p{L}+\p{N}/u.exec('\u{10400}'.repeat(1e5))
new RegExp('(?<a'+'a'.repeat(1e6)+'>)');new RegExp('\\u{'+'0'.repeat(1e7)+'61}','u');new RegExp('a{'+'9'.repeat(1e7)+'}')
new RegExp('(?:'+'(a)|'.repeat(1e5)+'b)*').exec('b'.repeat(1e4))
new RegExp('[^'+'a-z'.repeat(1e6)+']','i')
new RegExp(Array.from({length:3e4},(_, i)=>`(?<n${i}>a)`).join('|')).exec('a')
Atomics.wait(new Int32Array(new SharedArrayBuffer(4)),0,0,1e9)
Atomics.waitAsync(new Int32Array(new SharedArrayBuffer(4)),0,0,1e9)
var a=new Uint8Array(1e8);a.sort();a.toReversed();a.indexOf(1);a.fill(3);a.slice()
var a=new Float64Array(2e7);a.sort((a,b)=>b-a)
var a=Array.from({length:1e7},Math.random);a.sort()
Array.from({length:1e6},(_, i)=>'a'.repeat(1000)+i).sort()
new Uint8Array(1e8).toHex();Uint8Array.fromHex('ab'.repeat(1e8));Uint8Array.fromBase64('abcd'.repeat(1e8))
