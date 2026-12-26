// Makes the locale data of `Intl` in crates/js/src/builtins/intl/data from the CLDR tables inside an
// ICU library, with ICU's `icupkg` and `derb`:
//
//     newww crates/js/tools/locales.js /usr/lib/libicudata.so.78 [FOLDER FOR READABLE COPIES]
//
// `common` consists of lines `key value`, sorted. The keys of all locales are in `keys`, and the file of
// a locale has their values, line by line. Lines are empty for what is the same in its parent. Lists are
// separated by `|`, and all of it is compressed.
const fs = require('fs')
const path = require('path')
const os = require('os')
const zlib = require('zlib')
const { spawnSync } = require('child_process')

const LOCALES = `en en_001 en_AU en_CA en_GB en_IE en_IN en_NZ en_ZA de de_AT de_CH fr fr_CA fr_CH es es_419 es_AR
  es_MX es_US it pt pt_PT nl sv da no fi is pl cs sk sl hr sr sr_Latn bg ro hu el tr uk ru lt lv et ca he ar ar_EG fa
  hi bn th vi id ms ko ja zh zh_Hant zh_Hant_HK`.split(/\s+/)
const UNITS = `acre bit byte celsius centimeter day degree fahrenheit fluid-ounce foot gallon gigabit gigabyte gram
  hectare hour inch kilobit kilobyte kilogram kilometer liter megabit megabyte meter microsecond mile
  mile-scandinavian milliliter millimeter millisecond minute month nanosecond ounce percent petabyte pound second
  stone terabit terabyte week yard year kilometer-per-hour mile-per-hour meter-per-second mile-per-gallon
  liter-per-kilometer`.split(/\s+/)
/** Languages with a name in every locale; English has all of two letters. */
const LANGUAGES = `af am ar az be bg bn bs ca cs cy da de el en eo es et eu fa fi fil fr ga gl gu he hi hr hu hy id is it
  ja ka kk km kn ko ky la lb lo lt lv mk ml mn mr ms mt my ne nl no nb nn pa pl ps pt ro ru sd si sk sl so sq sr sv sw
  ta te th tl tr uk ur uz vi yi yue zh zu`.split(/\s+/)
/** Currencies with a name in every locale; English has all. */
const CURRENCIES = `USD EUR GBP JPY CNY INR KRW CAD AUD NZD MXN BRL HKD TWD ILS VND PHP CHF SEK NOK DKK PLN CZK HUF
  RUB UAH TRY ZAR SGD THB IDR MYR SAR AED EGP ARS CLP COP RON BGN ISK`.split(/\s+/)
const METAZONES = `Africa_Southern Alaska America_Central America_Eastern America_Mountain America_Pacific Arabian
  Argentina Atlantic Australia_Central Australia_Eastern Australia_Western Brasilia China Europe_Central
  Europe_Eastern Europe_Western GMT Gulf Hawaii Hawaii_Aleutian India Indochina Israel Japan Korea Moscow New_Zealand
  Singapore`.split(/\s+/)
const WIDTHS = [['w', 'wide'], ['a', 'abbreviated'], ['n', 'narrow']]
const PLURALS = ['zero', 'one', 'two', 'few', 'many', 'other', '0', '1']

const [, , lib, copies] = process.argv
const out = path.join(__dirname, '../src/builtins/intl/data')
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'locales-'))

// ---------------------------------------------------------------- reading ICU's tables

function run(cmd, args) {
  const r = spawnSync(cmd, args, { encoding: 'utf8', maxBuffer: 1 << 28 })
  if (r.error) throw r.error
  if (r.status && !r.stdout) throw Error(`${cmd} ${args.join(' ')}: ${r.stderr}`)
  return r.stdout
}

/** Reads what derb prints: tables as Maps, lists as arrays, `{alias}` for links to other tables. */
function parse(text) {
  let i = text.indexOf('{', text.indexOf('\n\n'))
  if (i < 0) return new Map()
  const space = () => { while (text.charCodeAt(i) <= 32) i++ }
  // Quotes inside are not escaped.
  const string = () => {
    const from = i + 1
    do i = text.indexOf('"', i + 1)
    while (!/^(,\n| \})/.test(text.slice(i + 1, i + 3)))
    return text.slice(from, i++)
  }
  const block = (type) => {
    const table = new Map()
    const list = []
    let single = true
    i++
    for (space(); text[i] !== '}'; space()) {
      if (text[i] === '"') list.push(string())
      else if (text[i] === '{') list.push(block()), single = false
      else {
        const from = i
        while (!/[\s{,}]/.test(text[i])) i++
        const word = text.slice(from, i)
        space()
        if (text[i] === '{') {
          const [, name, type] = /^(.*?)(?::(alias|int|intvector|binary|table))?$/.exec(word)
          table.set(name, block(type))
        } else list.push(word)
      }
      space()
      if (text[i] === ',') i++, single = false
    }
    i++
    if (type === 'alias') return { alias: list[0] }
    if (!list.length) return table
    return single && type !== 'intvector' ? list[0] : list
  }
  return block()
}

const dat = fs.readFileSync(lib)
// The package begins with a header whose name is ICU's.
const at = dat.indexOf('CmnD') - 12
const pkg = path.join(tmp, /icudt\d+l/.exec(dat.latin1Slice(at, at + 4096 * 64))[0] + '.dat')
fs.writeFileSync(pkg, dat.subarray(at, at + (dat.length - at & ~15)))

const trees = new Map()
/** A locale's own tables in one of ICU's trees. */
function tree(name, locale) {
  const key = name + locale
  if (!trees.has(key)) {
    const text = run('derb', ['-A', '-c', '-s', name ? `ICUDATA-${name}` : '-', locale])
    trees.set(key, new RegExp(`^${locale}\\{`, 'm').test(text) ? parse(text) : new Map())
  }
  return trees.get(key)
}
/** Tables that do not belong to a locale. derb takes their names for bad locales, so they get others. */
function supplement(name) {
  const dir = path.join(tmp, 'supplement')
  fs.mkdirSync(dir, { recursive: true })
  for (const n of ['pool', name]) run('icupkg', ['-x', `${n}.res`, '-d', dir, pkg])
  fs.renameSync(path.join(dir, `${name}.res`), path.join(dir, 'xa.res'))
  return parse(run('derb', ['-A', '-c', '-s', dir, 'xa.res']))
}

const parent = (l) => tree('', l).get('%%Parent') ?? (l.includes('_') ? l.replace(/_[^_]*$/, '') : l === 'root' ? null : 'root')
function walk(node, keys) {
  for (let i = 0; i < keys.length; i++) {
    if (!(node instanceof Map)) return
    node = node.get(keys[i])
    if (node?.alias) return { alias: [...node.alias.split('/').slice(2), ...keys.slice(i + 1)] }
  }
  return node
}
/** What a locale has at a path, with what it inherits. */
function get(name, locale, keys) {
  if (typeof keys === 'string') keys = keys.split('/')
  let all
  for (let l = locale; l; l = parent(l)) {
    const v = walk(tree(name, l), keys)
    if (v?.alias) {
      if (v.alias.join() === keys.join()) continue
      const other = get(name, locale, v.alias)
      if (!all) return other
      if (other instanceof Map) for (const [k, v] of other) if (!all.has(k)) all.set(k, v)
      return all
    }
    if (v instanceof Map) {
      all ??= new Map()
      for (const k of v.keys()) if (!all.has(k)) all.set(k, get(name, locale, [...keys, k]))
    } else if (v !== undefined) return all ?? v
  }
  return all
}

// ---------------------------------------------------------------- one locale

const bcp = (l) => l.replaceAll('_', '-')
/** The forms of a table for numbers, without those like the one for all others. */
const plurals = (t) => PLURALS.filter((c) => t?.has(c) && (c === 'other' || t.get(c) !== t.get('other'))).map((c) => `${c}=${t.get(c)}`)
/** Without the thin and narrow spaces that browsers do not show in dates either. */
const plain = (p) => p?.replace(/[\u202f\u2009]/g, ' ')

const supplemental = supplement('supplementalData')
const active = new Set(
  [...parse(run('derb', ['-A', '-c', '-s', 'ICUDATA-curr', 'supplementalData'])).get('CurrencyMap')?.values() ?? []]
    .flat().filter((c) => !c.has('to') && c.get('tender') !== 'false').map((c) => c.get('id')))

function* entries(locale) {
  const main = (p) => get('', locale, p)
  const nu = main('NumberElements/default')
  yield ['nu', nu]
  yield ['native', main('NumberElements/native')]
  yield ['mingroup', main('NumberElements/minimumGroupingDigits')]
  // All others look like `latn`.
  const own = locale === 'root' ? ['arab', 'arabext'] : []
  for (const n of new Set([nu, 'latn', main('NumberElements/native'), ...own])) {
    const e = main(`NumberElements/${n}`)
    if (!e?.has('symbols')) continue
    const s = e.get('symbols')
    const names = ['decimal', 'group', 'percentSign', 'plusSign', 'minusSign', 'exponential', 'infinity', 'nan']
    const misc = e.get('miscPatterns')
    yield [`sym.${n}`, [...names.map((k) => s.get(k)), misc.get('approximately'), misc.get('range')]]
    const p = e.get('patterns')
    const currency = p.get('currencyFormat')
    const accounting = p.get('accountingFormat') ?? currency
    yield [`pat.${n}`, [p.get('decimalFormat'), p.get('percentFormat'), currency, accounting,
      p.get('currencyFormat%alphaNextToNumber') ?? currency, p.get('accountingFormat%alphaNextToNumber') ?? accounting]]
  }
  const compact = [['short', 'patternsShort/decimalFormat'], ['long', 'patternsLong/decimalFormat'], ['shortcur', 'patternsShort/currencyFormat']]
  for (const [key, p] of compact) {
    const t = main(`NumberElements/${nu}/${p}`) ?? main(`NumberElements/latn/${p}`)
    for (const c of PLURALS) {
      const list = Array.from({ length: 12 }, (_, i) => t?.get(`1${'0'.repeat(i + 3)}`)?.get(c) ?? '')
      if (list.some(Boolean)) yield [`${key}.${c}`, list]
    }
  }

  const curr = (p) => get('curr', locale, p)
  yield ['curunit', plurals(curr('CurrencyUnitPatterns'))]
  const narrow = curr('Currencies%narrow')
  for (const [c, [symbol, name]] of curr('Currencies')) {
    if (!active.has(c)) continue
    const sign = narrow.get(c) ?? symbol
    if (symbol !== c || sign !== c) yield [`sign.${c}`, [symbol, sign]]
    if (CURRENCIES.includes(c)) yield [`cur.${c}`, [name, ...plurals(curr(`CurrencyPlurals/${c}`))]]
    else if (locale === 'en' && name !== c) yield [`cur.${c}`, name]
  }

  for (const [key, table] of [['long', 'units'], ['short', 'unitsShort'], ['narrow', 'unitsNarrow']]) {
    const t = get('unit', locale, table)
    yield [`per.${key}`, t.get('compound').get('per')]
    for (const [, group] of t) {
      for (const u of UNITS) {
        const forms = group.get?.(u)
        if (forms) yield [`u.${key}.${u}`, [...plurals(forms), ...forms.has('per') ? [`per=${forms.get('per')}`] : []]]
      }
    }
  }

  const cal = (p) => main(`calendar/gregorian/${p}`)
  for (const [w, width] of WIDTHS) {
    for (const [f, form] of [['f', 'format'], ['s', 'stand-alone']]) {
      yield [`mon.${f}.${w}`, cal(`monthNames/${form}/${width}`)]
      yield [`day.${f}.${w}`, cal(`dayNames/${form}/${width}`)]
    }
    yield [`era.${w}`, [cal(`eras/${width}/0`), cal(`eras/${width}/1`)]]
    // Of the eras in Japan the last five have months and days that begin them.
    for (const [c, eras] of [['buddhist', [0]], ['roc', [0, 1]], ['japanese', [232, 233, 234, 235, 236]]]) {
      yield [`era.${c}.${w}`, eras.map((i) => main(`calendar/${c}/eras/${width}/${i}`))]
    }
    yield [`ampm.${w}`, cal(`AmPmMarkers${{ w: '', a: 'Abbr', n: 'Narrow' }[w]}`)]
    yield [`dp.${w}`, [...cal(`dayPeriod/format/${width}`) ?? []].filter(([k]) => !/^[ap]m/.test(k)).sort().map((e) => e.join('='))]
  }
  const patterns = cal('DateTimePatterns').map((p) => Array.isArray(p) ? p[0] : p)
  const glue = patterns.slice(-4)
  yield ['formats', [...patterns.slice(0, 8), ...glue, ...cal('DateTimePatterns%atTime') ?? glue].map(plain)]
  for (const [k, p] of cal('availableFormats')) if (typeof p === 'string' && !/[wWQ]/.test(k)) yield [`f.${k}`, plain(p)]
  for (const [k, p] of cal('intervalFormats')) {
    if (k === 'fallback') yield ['range', plain(p)]
    else if (!/[GBQ]/.test(k)) yield [`i.${k}`, [...p].sort().map(([f, p]) => `${f}=${plain(p)}`)]
  }
  yield ['append', ['Day-Of-Week', 'Era', 'Timezone'].map((k) => cal('appendItems').get(k))]

  const zone = (p) => get('zone', locale, `zoneStrings/${p}`)
  yield ['gmt', [zone('gmtFormat'), zone('gmtZeroFormat'), zone('hourFormat')]]
  yield ['utc', [zone('Etc:UTC')?.get('ls') ?? '', zone('Etc:UTC')?.get('ss') ?? 'UTC']]
  const names = (t) => ['lg', 'ls', 'ld', 'sg', 'ss', 'sd'].map((k) => (t.get(k) ?? '').replace('∅∅∅', ''))
  for (const z of ['Dublin', 'London']) {
    const t = zone(`Europe:${z}`)
    if (t && names(t).some(Boolean)) yield [`zone.Europe/${z}`, names(t)]
  }
  for (const m of METAZONES) {
    const t = zone(`meta:${m}`)
    if (t) yield [`z.${m}`, names(t)]
  }

  const fields = main('fields')
  for (const [s, suffix] of [['long', ''], ['short', '-short'], ['narrow', '-narrow']]) {
    for (const f of ['year', 'quarter', 'month', 'week', 'day', 'hour', 'minute', 'second']) {
      const t = fields.get(f + suffix)
      yield [`rel.${s}.${f}`, [...t.get('relative') ?? []].map((e) => e.join('=')).sort()]
      for (const d of ['past', 'future']) yield [`${d}.${s}.${f}`, plurals(t.get('relativeTime').get(d))]
    }
    for (const [name, f] of [['era', 'era'], ['year', 'year'], ['quarter', 'quarter'], ['month', 'month'], ['weekOfYear', 'week'],
      ['weekday', 'weekday'], ['day', 'day'], ['dayPeriod', 'dayperiod'], ['hour', 'hour'], ['minute', 'minute'],
      ['second', 'second'], ['timeZoneName', 'zone']]) {
      yield [`field.${s}.${name}`, fields.get(f + suffix).get('dn')]
    }
  }
  for (const k of ['standard', 'or', 'unit']) {
    for (const s of ['', '-short', '-narrow']) {
      const t = main(`listPattern/${k}${s}`)
      yield [`list.${k}${s}`, ['start', 'middle', 'end', '2'].map((k) => t.get(k))]
    }
  }

  const lang = (p) => get('lang', locale, p) ?? new Map()
  yield ['names', ['pattern', 'separator', 'keyTypePattern'].map((k) => lang('localeDisplayPattern').get(k))]
  const known = (l) => locale === 'en' && l.length === 2 || LANGUAGES.includes(l) || /^[a-z]{2}_/.test(l)
  for (const [l, n] of lang('Languages')) if (known(l)) yield [`l.${bcp(l)}`, n]
  for (const [l, n] of lang('Languages%short')) if (known(l)) yield [`ls.${bcp(l)}`, n]
  for (const s of ['Arab', 'Cyrl', 'Deva', 'Grek', 'Hans', 'Hant', 'Hebr', 'Jpan', 'Kore', 'Latn', 'Thai']) yield [`s.${s}`, lang('Scripts%stand-alone').get(s) ?? lang('Scripts').get(s)]
  for (const c of ['buddhist', 'chinese', 'gregorian', 'hebrew', 'islamic', 'iso8601', 'japanese', 'roc']) {
    yield [`c.${c}`, lang('Types/calendar').get(c)]
  }
  for (const [r, n] of get('region', locale, 'Countries') ?? []) if (!/\d/.test(r) || /001|150|419/.test(r)) yield [`r.${r}`, n]
  for (const [r, n] of get('region', locale, 'Countries%short') ?? []) yield [`rs.${r}`, n]
}

const made = new Map()
/** The key whose value counts if a key is missing: short instead of narrow names, and so on. */
const similar = (k) => k.replace(/\bnarrow\b/, 'short').replace(/^(mon|day)\.s\./, '$1.f.').replace(/^(short|long|shortcur)\..*/, '$1.other')
const pack = (name, lines) => fs.writeFileSync(path.join(out, `${name}.z`), zlib.deflateRawSync(lines.join('\n').replace(/\n*$/, '\n'), { level: 9 }))
/** Lines `key value`, in order. */
function list(name, values) {
  const lines = [...values].map((e) => e.join(' ')).sort()
  if (copies) fs.writeFileSync(path.join(copies, `${name}.txt`), lines.join('\n'))
  return lines
}
/** What each locale has and its parent has not. */
const locales = new Map()
function make(locale) {
  const all = new Map()
  for (let [k, v] of entries(locale)) {
    if (Array.isArray(v)) v = v.join('|')
    if (v === undefined || v === '') continue
    if (/[\n]/.test(v) || / /.test(k)) throw Error(`${locale}: ${k} ${v}`)
    all.set(k, v)
  }
  let up = parent(locale)
  while (up && !made.has(up)) up = parent(up)
  const inherited = made.get(up) ?? new Map()
  const own = [...all].filter(([k, v]) => inherited.has(k) ? inherited.get(k) !== v : similar(k) === k || all.get(similar(k)) !== v)
  made.set(locale, new Map([...inherited, ...own]))
  const usual = locale.includes('_') ? locale.replace(/_.*/, '') : 'root'
  if (up && up !== usual) own.push(['parent', bcp(up)])
  locales.set(bcp(locale), new Map(own))
}

// ---------------------------------------------------------------- what is not of a locale

const scripts = new Map([...fs.readFileSync('/usr/include/unicode/uscript.h', 'utf8').matchAll(/USCRIPT_\w+ *= *(\d+),\s*\/\* (\w{4}) \*\//g)].map((m) => [+m[1], m[2]]))
/** Decodes the trie of likely subtags: `und-Hant`: `zh-Hant-TW`. */
function likely(table) {
  const trie = Buffer.from([table.get('trie')].flat().join(''), 'hex')
  const m49 = [table.get('m49')].flat()
  const letters = (n, first) => {
    let s = ''
    for (; n; n = Math.floor(n / 27)) s += String.fromCharCode(first + n % 27 - 1)
    return s
  }
  const tags = table.get('lsrnum').map((n) => {
    const region = Math.floor((n & 0xffffff) / 27 ** 3)
    return [letters((n & 0xffffff) % 27 ** 3, 97), scripts.get(n >>> 24), region < 27 ? m49[region] : letters(region, 65)].join('-')
  })
  const all = new Map()
  const node = (pos, key) => {
    for (;;) {
      const b = trie[pos++]
      if (b >= 0x20) {
        // A value, and the node after it unless that is the end.
        const [value, next] = number(pos, b >> 1)
        all.set(key, value)
        if (b & 1) return
        pos = next
      } else if (b >= 0x10) {
        key += trie.latin1Slice(pos, pos + b - 0xf)
        pos += b - 0xf
      } else return branch(b ? pos : pos + 1, (b || trie[pos]) + 1, key)
    }
  }
  const number = (pos, lead) => {
    if (lead < 0x51) return [lead - 0x10, pos]
    if (lead < 0x6c) return [(lead - 0x51 << 8) + trie[pos], pos + 1]
    if (lead < 0x7e) return [(lead - 0x6c << 16) + trie.readUInt16BE(pos), pos + 2]
    return lead === 0x7e ? [trie.readUIntBE(pos, 3), pos + 3] : [trie.readInt32BE(pos), pos + 4]
  }
  const jump = (pos) => {
    const d = trie[pos++]
    if (d < 0xc0) return [pos + d, pos]
    if (d < 0xf0) return [pos + 1 + (d - 0xc0 << 8) + trie[pos], pos + 1]
    if (d < 0xfe) return [pos + 2 + (d - 0xf0 << 16) + trie.readUInt16BE(pos), pos + 2]
    return d === 0xfe ? [pos + 3 + trie.readUIntBE(pos, 3), pos + 3] : [pos + 4 + trie.readInt32BE(pos), pos + 4]
  }
  const branch = (pos, length, key) => {
    while (length > 5) {
      const [less, next] = jump(pos + 1)
      branch(less, length >> 1, key)
      length -= length >> 1
      pos = next
    }
    for (; length > 1; length--) {
      const c = String.fromCharCode(trie[pos++])
      const b = trie[pos++]
      const [value, next] = number(pos, b >> 1)
      if (b & 1) all.set(key + c, value)
      else node(next + value, key + c)
      pos = next
    }
    node(pos + 1, key + String.fromCharCode(trie[pos]))
  }
  node(0, '')
  return [...all].filter(([, v]) => v > 1).map(([k, v]) => [k, tags[v]])
}

function* common() {
  const languages = new Set([...LOCALES.map((l) => l.replace(/_.*/, '')), 'pt_PT'])
  const rules = supplement('plurals')
  const text = (set) => PLURALS.filter((c) => c !== 'other' && set.has(c)).map((c) => `${c}:${set.get(c).replace(/ *@.*/, '')}`)
  for (const [key, table] of [['plural', 'locales'], ['ordinal', 'locales_ordinals']]) {
    for (const l of languages) yield [`${key}.${bcp(l)}`, text(rules.get('rules').get(rules.get(table).get(l)) ?? new Map())]
  }
  const ranges = supplement('pluralRanges')
  for (const l of languages) {
    const set = ranges.get('rules').get(ranges.get('locales').get(l)) ?? []
    yield [`pluralrange.${l}`, set.filter(([, to, r]) => to !== r).map((r) => r.join('-'))]
  }
  const periods = supplement('dayPeriods')
  const hour = (t) => parseInt(t)
  for (const l of languages) {
    const set = periods.get('rules').get(periods.get('locales').get(l)) ?? new Map()
    yield [`dayperiod.${l}`, [...set].map(([k, t]) => t.has('at') ? `${k}=${hour(t.get('at'))}` : `${k}=${hour(t.get('from'))}-${hour(t.get('before'))}`)]
  }
  for (const [n, t] of supplement('numberingSystems').get('numberingSystems')) {
    if (t.get('algorithmic') === '0' && t.get('radix') === '10') yield [`digits.${n}`, t.get('desc')]
  }
  // Regions with other digits than the rest of the language, among those that have digits of their own.
  const digits = (l) => get('', l, 'NumberElements/default')
  const own = [...languages].filter((l) => get('', l, 'NumberElements/native') !== 'latn')
  for (const [, l] of run('icupkg', ['-l', pkg]).matchAll(/^([a-z]+_[A-Z]{2})\.res$/gm)) {
    const language = l.replace(/_.*/, '')
    if (own.includes(language) && digits(l) !== digits(language)) yield [`nu.${bcp(l)}`, digits(l)]
  }
  for (const [r, v] of supplemental.get('weekData')) yield [`week.${r}`, v.slice(0, 5).filter((_, i) => i !== 3)]
  for (const [r, t] of supplemental.get('timeData')) {
    if (!/^[a-z]+_\d/.test(r)) yield [`hours.${bcp(r)}`, [t.get('preferred'), ...[t.get('allowed')].flat()]]
  }
  const zones = new Map(METAZONES.map((m) => [m, []]))
  for (const [z, uses] of supplement('metaZones').get('metazoneInfo')) zones.get(uses.at(-1)[0])?.push(z.replaceAll(':', '/'))
  for (const [m, z] of zones) yield [`zones.${m}`, z]
  for (const [up, list] of supplemental.get('parentLocales')) {
    for (const l of [list].flat()) if (languages.has(l.slice(0, 2)) && up !== 'root') yield [`up.${bcp(l)}`, bcp(up)]
  }
  for (const [key, to] of likely(supplement('langInfo').get('likely'))) {
    // Language, script and region are `*` if missing, or marked by the high bit at their end.
    const [language, ...rest] = key.match(/\*|[^*\x80-\xff]*[\x80-\xff]/g)
      .map((s) => s.replace(/[\x80-\xff]/, (c) => String.fromCharCode(c.charCodeAt(0) & 127)))
    if (language.length > 2) continue
    yield [`likely.${[language === '*' ? 'und' : language, ...rest.filter((s) => s !== '*')].join('-')}`, to]
  }
  for (const [kind, table] of supplement('metadata').get('alias')) {
    for (const [from, t] of table) yield [`${kind}.${bcp(from)}`, bcp(t.get('replacement'))]
  }
}

fs.mkdirSync(out, { recursive: true })
for (const l of ['root', ...LOCALES]) make(l)
pack('common', list('common', [...common()].filter(([, v]) => v.length).map(([k, v]) => [k, Array.isArray(v) ? v.join('|') : v])))
const keys = [...new Set([...locales.values()].flatMap((l) => [...l.keys()]))].sort()
pack('keys', keys)
for (const [name, values] of locales) {
  list(name, values)
  pack(name, keys.map((k) => values.get(k) ?? ''))
}
fs.rmSync(tmp, { recursive: true })
