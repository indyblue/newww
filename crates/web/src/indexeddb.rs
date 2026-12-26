//! The databases behind `js/indexeddb.js`. Each is in memory as a whole, and appends what a
//! transaction changed to its file, if it has one. All pages and workers of the process share them.

use crate::bind::*;
use crate::shared::exception;
use nw_js::{Args, Context, I, Kind, Object, Value};
use nw_node::clone::{self, Message};
use nw_node::event_loop::{EventLoop, LoopHandle, enter};
use nw_node::util::{uint8_array, with_bytes};
use std::collections::BTreeMap;
use std::io::Write;
use std::ops::Bound;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

// ------------------------------------------------------------------------------ keys

/// Appends a key so that the order of the bytes is the order of the keys, and no key is the start
/// of another. Returns whether `v` is a key.
fn encode(ctx: &mut Context, v: &Value, out: &mut Vec<u8>, depth: u32) -> Result<bool, Value> {
    fn number(tag: u8, n: f64, out: &mut Vec<u8>) -> bool {
        let bits = (n + 0.0).to_bits();
        out.push(tag);
        out.extend((if bits >> 63 == 1 { !bits } else { bits | 1 << 63 }).to_be_bytes());
        !n.is_nan()
    }
    if let Some(n) = v.as_f64() {
        return Ok(number(0x10, n, out));
    }
    if let Some(s) = v.as_str() {
        out.push(0x30);
        for u in s.units().iter() {
            match *u {
                u @ 0..=0x7E => out.push(u as u8 + 1),
                u @ 0x7F..=0x407E => out.extend([0x80 | ((u - 0x7F) >> 8) as u8, (u - 0x7F) as u8]),
                u => out.extend([0xC0, (u >> 8) as u8, u as u8]),
            }
        }
        out.push(0);
        return Ok(true);
    }
    let Some(o) = v.as_object() else { return Ok(false) };
    if let Kind::Date(t) = o.kind() {
        return Ok(number(0x20, t.get(), out));
    }
    if let Some(n) = o.array_len() {
        out.push(0x50);
        for i in 0..n {
            let item = ctx.get(o, i)?;
            if depth > 50 || !encode(ctx, &item, out, depth + 1)? {
                return Ok(false);
            }
        }
        out.push(0);
        return Ok(true);
    }
    let detached = match o.kind() {
        Kind::ArrayBuffer(b) => b.detached.get(),
        Kind::TypedArray(t) | Kind::DataView(t) => t.buf().detached.get(),
        _ => false,
    };
    if detached {
        return Ok(false);
    }
    Ok(with_bytes(v, |b| {
        out.push(0x40);
        for &b in b {
            match b {
                0 | 1 => out.extend([1, b + 1]),
                _ => out.push(b),
            }
        }
        out.push(0);
    })
    .is_some())
}
/// The key at the start of `b`, which only ever holds what [`encode`] made.
fn decode(ctx: &mut Context, b: &mut &[u8]) -> Value {
    fn next(b: &mut &[u8]) -> u8 {
        let Some((&x, rest)) = b.split_first() else { return 0 };
        *b = rest;
        x
    }
    match next(b) {
        tag @ (0x10 | 0x20) => {
            let bits = (0..8).fold(0u64, |n, _| n << 8 | next(b) as u64);
            let n = f64::from_bits(if bits >> 63 == 1 { bits & !(1 << 63) } else { !bits });
            if tag == 0x10 { Value::num(n) } else { Object::new(Kind::Date(n.into()), Some(ctx.intr(I::DateP))).into() }
        }
        0x30 => {
            let mut s: Vec<u16> = Vec::new();
            loop {
                s.push(match next(b) {
                    0 => break,
                    u @ 1..=0x7F => u as u16 - 1,
                    0xC0 => (next(b) as u16) << 8 | next(b) as u16,
                    u => (((u & 0x7F) as u16) << 8 | next(b) as u16) + 0x7F,
                });
            }
            nw_js::JsStr::from_utf16(&s).into()
        }
        0x40 => {
            let mut bytes = Vec::new();
            loop {
                bytes.push(match next(b) {
                    0 => break,
                    1 => next(b) - 1,
                    x => x,
                });
            }
            ctx.new_array_buffer(bytes).into()
        }
        0x50 => {
            let mut l = Vec::new();
            while b.first().is_some_and(|&x| x != 0) {
                l.push(decode(ctx, b));
            }
            next(b);
            ctx.new_array(l).into()
        }
        _ => U,
    }
}
fn key_arg(ctx: &mut Context, v: &Value) -> Result<Vec<u8>, Value> {
    let mut out = Vec::new();
    if encode(ctx, v, &mut out, 0)? { Ok(out) } else { Err(exception(ctx, "DataError", "The parameter is not a valid key.")) }
}

// ------------------------------------------------------------------------------ contents

#[derive(Clone)]
struct Record {
    value: Arc<[u8]>,
    /// Its keys in the indexes, by the index's number.
    keys: Arc<[(u32, Vec<u8>)]>,
}
#[derive(Clone)]
struct Index {
    name: String,
    /// As JSON.
    path: String,
    unique: bool,
    multi: bool,
    /// The index key followed by the key of the record, with the length of the first.
    entries: BTreeMap<Vec<u8>, usize>,
}
impl Index {
    fn holds(&self, key: &[u8]) -> bool {
        self.entries.range::<[u8], _>((Bound::Included(key), Bound::Unbounded)).next().is_some_and(|(k, _)| k.starts_with(key))
    }
}
#[derive(Clone)]
struct Store {
    path: String,
    auto: bool,
    /// What the key generator gives next.
    next: f64,
    records: BTreeMap<Vec<u8>, Record>,
    indexes: BTreeMap<u32, Index>,
}
#[derive(Clone, Default)]
struct Contents {
    version: f64,
    stores: BTreeMap<String, Store>,
}

/// A change, as the file has it.
enum Op {
    Version(f64),
    Store { name: String, path: String, auto: bool },
    Index { store: String, id: u32, name: String, path: String, unique: bool, multi: bool },
    Record { store: String, key: Vec<u8>, record: Option<Record> },
    Next { store: String, n: f64 },
}

impl Contents {
    /// Returns what takes a change of records back.
    fn apply(&mut self, op: Op) -> Option<Op> {
        match op {
            Op::Version(v) => self.version = v,
            Op::Store { name, path, auto } => {
                self.stores.insert(name, Store { path, auto, next: 1.0, records: BTreeMap::new(), indexes: BTreeMap::new() });
            }
            Op::Index { store, id, name, path, unique, multi } => {
                self.stores.get_mut(&store)?.indexes.insert(id, Index { name, path, unique, multi, entries: BTreeMap::new() });
            }
            Op::Record { store, key, record } => {
                let s = self.stores.get_mut(&store)?;
                let entry = |k: &[u8]| [k, &key].concat();
                let old = s.records.remove(&key);
                for (id, k) in old.iter().flat_map(|o| o.keys.iter()) {
                    s.indexes.get_mut(id).map(|i| i.entries.remove(&entry(k)));
                }
                for (id, k) in record.iter().flat_map(|r| r.keys.iter()) {
                    s.indexes.get_mut(id).map(|i| i.entries.insert(entry(k), k.len()));
                }
                if let Some(r) = record {
                    s.records.insert(key.clone(), r);
                }
                return Some(Op::Record { store, key, record: old });
            }
            Op::Next { store, n } => {
                let old = std::mem::replace(&mut self.stores.get_mut(&store)?.next, n);
                return Some(Op::Next { store, n: old });
            }
        }
        None
    }
    /// Changes that lead from nothing to here.
    fn all(&self) -> Vec<Op> {
        let mut l = vec![Op::Version(self.version)];
        for (name, s) in &self.stores {
            l.push(Op::Store { name: name.clone(), path: s.path.clone(), auto: s.auto });
            l.push(Op::Next { store: name.clone(), n: s.next });
            l.extend(s.indexes.iter().map(|(&id, i)| Op::Index { store: name.clone(), id, name: i.name.clone(), path: i.path.clone(), unique: i.unique, multi: i.multi }));
            l.extend(s.records.iter().map(|(k, r)| Op::Record { store: name.clone(), key: k.clone(), record: Some(r.clone()) }));
        }
        l
    }
}

// ------------------------------------------------------------------------------ files

const MAGIC: &[u8] = b"newww-idb 1\n";

struct File {
    path: PathBuf,
    /// Its size, and what it had when it was last written as a whole.
    size: usize,
    whole: usize,
    /// It ends in the middle of something, or is not there yet.
    broken: bool,
}
fn put(out: &mut Vec<u8>, b: &[u8]) {
    out.extend((b.len() as u32).to_le_bytes());
    out.extend_from_slice(b);
}
fn take<'a>(b: &mut &'a [u8]) -> Option<&'a [u8]> {
    let (n, rest) = b.split_first_chunk::<4>()?;
    let (a, rest) = rest.split_at_checked(u32::from_le_bytes(*n) as usize)?;
    *b = rest;
    Some(a)
}
fn take_text(b: &mut &[u8]) -> Option<String> {
    String::from_utf8(take(b)?.to_vec()).ok()
}
fn take_float(b: &mut &[u8]) -> Option<f64> {
    Some(f64::from_le_bytes(take(b)?.try_into().ok()?))
}
fn checksum(b: &[u8]) -> u32 {
    b.chunks(8).fold(0xCBF2_9CE4_8422_2325u64, |h, c| (h ^ c.iter().fold(0, |n, &b| n << 8 | b as u64)).wrapping_mul(0x0100_0000_01B3).rotate_left(23)) as u32
}
impl Op {
    fn write(&self, out: &mut Vec<u8>) {
        match self {
            Op::Version(v) => {
                out.push(0);
                put(out, &v.to_le_bytes());
            }
            Op::Store { name, path, auto } => {
                out.extend([1, *auto as u8]);
                put(out, name.as_bytes());
                put(out, path.as_bytes());
            }
            Op::Index { store, id, name, path, unique, multi } => {
                out.extend([2, *unique as u8 | (*multi as u8) << 1]);
                out.extend(id.to_le_bytes());
                [store, name, path].iter().for_each(|s| put(out, s.as_bytes()));
            }
            Op::Record { store, key, record } => {
                out.push(3 + record.is_some() as u8);
                put(out, store.as_bytes());
                put(out, key);
                if let Some(r) = record {
                    put(out, &r.value);
                    out.extend((r.keys.len() as u32).to_le_bytes());
                    for (id, k) in r.keys.iter() {
                        out.extend(id.to_le_bytes());
                        put(out, k);
                    }
                }
            }
            Op::Next { store, n } => {
                out.push(5);
                put(out, store.as_bytes());
                put(out, &n.to_le_bytes());
            }
        }
    }
    fn read(b: &mut &[u8]) -> Option<Op> {
        fn byte(b: &mut &[u8]) -> Option<u8> {
            let (&x, rest) = b.split_first()?;
            *b = rest;
            Some(x)
        }
        fn number(b: &mut &[u8]) -> Option<u32> {
            let (n, rest) = b.split_first_chunk::<4>()?;
            *b = rest;
            Some(u32::from_le_bytes(*n))
        }
        Some(match byte(b)? {
            0 => Op::Version(take_float(b)?),
            1 => {
                let auto = byte(b)? == 1;
                Op::Store { name: take_text(b)?, path: take_text(b)?, auto }
            }
            2 => {
                let (flags, id) = (byte(b)?, number(b)?);
                Op::Index { store: take_text(b)?, id, name: take_text(b)?, path: take_text(b)?, unique: flags & 1 != 0, multi: flags & 2 != 0 }
            }
            kind @ (3 | 4) => {
                let (store, key) = (take_text(b)?, take(b)?.to_vec());
                let record = if kind == 4 {
                    let value = take(b)?.into();
                    let keys = (0..number(b)?).map(|_| Some((number(b)?, take(b)?.to_vec()))).collect::<Option<Vec<_>>>()?;
                    Some(Record { value, keys: keys.into() })
                } else {
                    None
                };
                Op::Record { store, key, record }
            }
            5 => Op::Next { store: take_text(b)?, n: take_float(b)? },
            _ => return None,
        })
    }
}
/// The changes of a transaction: their size, a checksum and themselves.
fn frame(ops: &[Op]) -> Vec<u8> {
    let mut body = Vec::new();
    ops.iter().for_each(|o| o.write(&mut body));
    let mut out = checksum(&body).to_le_bytes().to_vec();
    put(&mut out, &body);
    out
}
impl File {
    fn read(path: PathBuf) -> (File, Contents) {
        let (mut c, bytes) = (Contents::default(), std::fs::read(&path).unwrap_or_default());
        let mut rest = bytes.strip_prefix(MAGIC).unwrap_or_default();
        let mut whole = 0;
        while let Some((sum, mut after)) = rest.split_first_chunk::<4>() {
            // A crash may have left half a transaction, which then never happened.
            let Some(mut body) = take(&mut after).filter(|b| checksum(b).to_le_bytes() == *sum) else { break };
            while let Some(op) = Op::read(&mut body) {
                c.apply(op);
            }
            rest = after;
            if whole == 0 {
                whole = bytes.len() - rest.len();
            }
        }
        (File { path, size: bytes.len(), whole, broken: bytes.is_empty() || !rest.is_empty() }, c)
    }
    /// Appends what a transaction did, or writes everything if it is time to. With `strict` it is
    /// on the disk afterwards, whatever happens to the system.
    fn save(&mut self, ops: &[Op], all: &Contents, new: bool, strict: bool) -> std::io::Result<()> {
        if !new && !self.broken && self.size < 2 * self.whole + (1 << 20) {
            let bytes = frame(ops);
            self.broken = true;
            let mut file = std::fs::OpenOptions::new().append(true).open(&self.path)?;
            file.write_all(&bytes)?;
            if strict {
                file.sync_data()?;
            }
            self.size += bytes.len();
            self.broken = false;
            return Ok(());
        }
        let bytes = [MAGIC, &frame(&all.all())].concat();
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let temporary = self.path.with_extension("tmp");
        let mut file = std::fs::File::create(&temporary)?;
        file.write_all(&bytes)?;
        // It must be there before it takes the place of the old one.
        file.sync_all()?;
        std::fs::rename(&temporary, &self.path)?;
        (self.size, self.whole, self.broken) = (bytes.len(), bytes.len(), false);
        Ok(())
    }
}
/// Names can be anything; files cannot, and may not tell capital letters from small ones.
fn file_name(name: &str) -> String {
    let mut out = String::new();
    for b in name.bytes() {
        if b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_ ".contains(&b) { out.push(b as char) } else { out += &format!("%{b:02X}") }
    }
    if out.len() > 200 {
        // Nothing leads back from this to the name, so `databases()` only has it while it is open.
        out.truncate(180);
        out += &format!("~{:08x}", checksum(name.as_bytes()));
    }
    out + ".db"
}
fn name_of(file: &str) -> Option<String> {
    let mut out = Vec::new();
    let mut b = file.strip_suffix(".db")?.bytes();
    while let Some(c) = b.next() {
        out.push(match c {
            b'%' => u8::from_str_radix(&format!("{}{}", b.next()? as char, b.next()? as char), 16).ok()?,
            c => c,
        });
    }
    String::from_utf8(out).ok()
}

// ------------------------------------------------------------------------------ who uses them

/// A page or worker.
#[derive(Clone)]
struct Party {
    id: u64,
    handle: LoopHandle,
}
impl Party {
    /// Calls what it gave to `listen`.
    fn tell(&self, what: &'static str, id: u64, more: [f64; 2]) {
        let party = self.id;
        self.handle.post(move |ctx| {
            let Some(c) = ctx.data::<Client>().filter(|c| c.party.id == party) else { return };
            enter(ctx, |ctx| ctx.call(&c.listener, &U, &[what.into(), Value::num(id as f64), more[0].into(), more[1].into()]).map(drop));
        });
    }
}
struct Client {
    party: Party,
    place: String,
    listener: Value,
}
impl Drop for Client {
    fn drop(&mut self) {
        let mut all = all();
        all.iter_mut().for_each(|db| db.forget(self.party.id));
        all.retain(Database::is_needed);
    }
}
/// Where a context keeps its databases: a folder, or a name for those that only live in memory.
/// Contexts without one have none.
pub struct Place(pub Option<String>);
/// A page is gone, and with it its transactions.
pub fn leave(ctx: &mut Context) {
    ctx.set_data(Rc::new(Place(None)));
    ctx.remove_data::<Client>();
}

struct Tx {
    id: u64,
    party: Party,
    /// `None` for all, when the version changes.
    stores: Option<Vec<String>>,
    write: bool,
    started: bool,
    done: Vec<Op>,
    undo: Vec<Op>,
    before: Option<Contents>,
}
impl Tx {
    fn collides(&self, o: &Tx) -> bool {
        let share = match (&self.stores, &o.stores) {
            (Some(a), Some(b)) => a.iter().any(|s| b.contains(s)),
            _ => true,
        };
        (self.write || o.write) && share
    }
}
struct Database {
    place: String,
    name: String,
    contents: Contents,
    file: Option<File>,
    /// Requests to open or delete it, one after the other.
    queue: Vec<(u64, Party)>,
    connections: Vec<(u64, Party)>,
    /// Connections that were asked to close and have not answered yet.
    asked: Vec<u64>,
    transactions: Vec<Tx>,
}
static ALL: Mutex<Vec<Database>> = Mutex::new(Vec::new());
fn all() -> MutexGuard<'static, Vec<Database>> {
    ALL.lock().unwrap_or_else(PoisonError::into_inner)
}
/// Remove the session's live databases and files under the same lock as transaction commits.
pub fn clear(root: &Path, name: Option<String>) -> std::io::Result<()> {
    let mut dbs = all();
    let target = name.as_ref().map_or_else(|| root.to_owned(), |n| root.join(n));
    if root.is_absolute()
        && let Err(e) = std::fs::remove_dir_all(&target)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        return Err(e);
    }
    dbs.retain(|db| {
        let place = Path::new(&db.place);
        if place.parent() != Some(root) || (name.is_some() && place != target) {
            return true;
        }
        for (id, party) in &db.connections {
            party.tell("close", *id, [0.0; 2]);
        }
        for (id, party) in &db.queue {
            party.tell("cancel", *id, [0.0; 2]);
        }
        false
    });
    Ok(())
}

fn new_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Relaxed)
}

impl Database {
    fn is_needed(&self) -> bool {
        self.file.is_none() || !self.queue.is_empty() || !self.connections.is_empty() || !self.transactions.is_empty()
    }
    fn find<'a>(all: &'a mut Vec<Database>, place: &str, name: &str) -> &'a mut Database {
        // Those nobody uses need no memory if they have a file.
        all.retain(|d| d.is_needed() || (d.place == place && d.name == name));
        let at = all.iter().position(|d| d.place == place && d.name == name).unwrap_or_else(|| {
            let read = Path::new(place).is_absolute().then(|| File::read(Path::new(place).join(file_name(name))));
            let (file, contents) = read.map_or((None, Contents::default()), |(f, c)| (Some(f), c));
            all.push(Database { place: place.into(), name: name.into(), contents, file, queue: vec![], connections: vec![], asked: vec![], transactions: vec![] });
            all.len() - 1
        });
        &mut all[at]
    }
    fn committed_version(&self) -> f64 {
        let before = self.transactions.iter().find_map(|t| t.before.as_ref());
        before.unwrap_or(&self.contents).version
    }
    /// Starts transactions that nothing stands in the way of any more.
    fn schedule(&mut self) {
        for i in 0..self.transactions.len() {
            let t = &self.transactions[i];
            if t.started || self.transactions[..i].iter().any(|o| o.collides(t)) {
                continue;
            }
            let before = t.stores.is_none().then(|| self.contents.clone());
            let t = &mut self.transactions[i];
            (t.started, t.before) = (true, before);
            t.party.tell("start", t.id, [0.0; 2]);
        }
    }
    fn next_request(&self) {
        if let Some((id, p)) = self.queue.first() {
            p.tell("turn", *id, [0.0; 2]);
        }
    }
    fn disconnect(&mut self, which: impl Fn(&(u64, Party)) -> bool) {
        let before = self.connections.len();
        self.connections.retain(|c| !which(c));
        if before > 0 && self.connections.is_empty()
            && let Some((id, p)) = self.queue.first()
        {
            p.tell("closed", *id, [0.0; 2]);
        }
        self.answered(None);
    }
    /// A connection heard that it should close. If some are still open when all have, whoever waits is told.
    fn answered(&mut self, connection: Option<u64>) {
        if self.asked.is_empty() {
            return;
        }
        self.asked.retain(|a| Some(*a) != connection && self.connections.iter().any(|c| c.0 == *a));
        if self.asked.is_empty() && !self.connections.is_empty()
            && let Some((id, p)) = self.queue.first()
        {
            p.tell("blocked", *id, [0.0; 2]);
        }
    }
    fn roll_back(&mut self, mut t: Tx) {
        match t.before.take() {
            Some(c) => self.contents = c,
            None => while let Some(op) = t.undo.pop() {
                self.contents.apply(op);
            },
        }
    }
    fn forget(&mut self, party: u64) {
        while let Some(i) = self.transactions.iter().position(|t| t.party.id == party) {
            let t = self.transactions.remove(i);
            self.roll_back(t);
        }
        self.schedule();
        let first = self.queue.first().map(|q| q.0);
        self.queue.retain(|q| q.1.id != party);
        self.disconnect(|c| c.1.id == party);
        if first != self.queue.first().map(|q| q.0) {
            self.next_request();
        }
    }
}

// ------------------------------------------------------------------------------ for the script

fn client(ctx: &mut Context) -> Result<Rc<Client>, Value> {
    ctx.data::<Client>().ok_or_else(|| exception(ctx, "InvalidStateError", "The page is gone."))
}
/// Says that a transaction takes no more requests once the current task is over.
fn rest(ctx: &mut Context, id: u64) {
    EventLoop::of(ctx).after_task(move |ctx| {
        let Some(c) = ctx.data::<Client>() else { return };
        enter(ctx, |ctx| ctx.call(&c.listener, &U, &["idle".into(), Value::num(id as f64)]).map(drop));
    });
}
fn id_arg(args: &[Value], i: usize) -> u64 {
    args.at(i).as_f64().unwrap_or(0.0) as u64
}
fn number(id: u64) -> R {
    Ok(Value::num(id as f64))
}
fn with_tx<T>(ctx: &mut Context, args: &[Value], f: impl FnOnce(&mut Contents, &mut Tx) -> T) -> Result<T, Value> {
    let id = id_arg(args, 0);
    for db in all().iter_mut() {
        if let Some(t) = db.transactions.iter_mut().find(|t| t.id == id) {
            return Ok(f(&mut db.contents, t));
        }
    }
    Err(exception(ctx, "TransactionInactiveError", "The transaction is not active."))
}
fn change(c: &mut Contents, t: &mut Tx, op: Op) {
    let copy = match &op {
        Op::Record { store, key, record } => Op::Record { store: store.clone(), key: key.clone(), record: record.clone() },
        Op::Next { store, n } => Op::Next { store: store.clone(), n: *n },
        _ => {
            c.apply(op);
            return;
        }
    };
    let undo = c.apply(op);
    // Changes of the version write and restore everything.
    if t.stores.is_some() {
        t.done.push(copy);
        t.undo.extend(undo);
    }
}

type Range = (Bound<Vec<u8>>, Bound<Vec<u8>>);
/// Four arguments: lower, lower is open, upper, upper is open. Bounds of indexes may be a pair of
/// keys after `pair`, for a place among records with the same key.
fn range_args(ctx: &mut Context, args: &[Value], at: usize) -> Result<Range, Value> {
    let mut bound = |i: usize, upper: bool| -> Result<Bound<Vec<u8>>, Value> {
        if args.at(i).is_undefined() {
            return Ok(Bound::Unbounded);
        }
        let mut key = Vec::new();
        let Some(o) = args.at(i).as_object() else { return Ok(Bound::Unbounded) };
        for k in 0..o.array_len().unwrap_or(0) {
            let k = ctx.get(o, k)?;
            key.extend(key_arg(ctx, &k)?);
        }
        // Everything that starts with the key sorts before this.
        if args.at(i + 1).truthy() != upper {
            key.push(0xFF);
        }
        Ok(if upper { Bound::Excluded(key) } else { Bound::Included(key) })
    };
    let (lower, upper) = (bound(at, false)?, bound(at + 2, true)?);
    let empty = matches!((&lower, &upper), (Bound::Included(a), Bound::Excluded(b)) if a >= b);
    Ok(if empty { (Bound::Included(vec![]), Bound::Excluded(vec![])) } else { (lower, upper) })
}
fn index_named<'a>(s: &'a Store, name: &str) -> Option<&'a Index> {
    s.indexes.values().find(|i| i.name == name)
}
/// (transaction, store, index | undefined, …range, backward, unique, limit, with values)
/// -> [key, primary key, value, …]
fn scan(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    let store = str_arg(ctx, args, 1)?;
    let index = if args.at(2).is_undefined() { None } else { Some(str_arg(ctx, args, 2)?) };
    let range = range_args(ctx, args, 3)?;
    let (backward, unique, values) = (args.at(7).truthy(), args.at(8).truthy(), args.at(10).truthy());
    let limit = args.at(9).as_f64().filter(|n| *n > 0.0).map_or(usize::MAX, |n| n as usize);
    // Key, record's key, value. Values are made once the lock is gone.
    type Row = (Option<Vec<u8>>, Vec<u8>, Option<Arc<[u8]>>);
    let rows = with_tx(ctx, args, |c, _| -> Option<Vec<Row>> {
        fn some<'a, T: 'a>(l: impl DoubleEndedIterator<Item = T> + 'a, backward: bool, limit: usize) -> Vec<T> {
            if backward { l.rev().take(limit).collect() } else { l.take(limit).collect() }
        }
        let s = c.stores.get(&store)?;
        let Some(name) = &index else {
            let l = some(s.records.range(range), backward, limit);
            return Some(l.into_iter().map(|(k, r)| (None, k.clone(), values.then(|| r.value.clone()))).collect());
        };
        let i = index_named(s, name)?;
        let mut last: Option<&[u8]> = None;
        let mut found: Vec<(&Vec<u8>, usize)> = Vec::new();
        let mut entries = i.entries.range(range);
        while found.len() < limit
            && let Some((k, &n)) = if backward { entries.next_back() } else { entries.next() }
        {
            if unique && last == Some(&k[..n]) {
                // Of records with the same key the first one counts, in both directions.
                if backward && let Some(f) = found.last_mut() {
                    *f = (k, n);
                }
                continue;
            }
            last = Some(&k[..n]);
            found.push((k, n));
        }
        if backward && unique && let Some(f) = found.last_mut() {
            let key = &f.0[..f.1];
            if let Some((k, &n)) = i.entries.range::<[u8], _>((Bound::Included(key), Bound::Unbounded)).next() {
                *f = (k, n);
            }
        }
        let row = |(k, n): (&Vec<u8>, usize)| {
            let primary = k[n..].to_vec();
            let value = values.then(|| s.records.get(&primary).map(|r| r.value.clone())).flatten();
            (Some(k[..n].to_vec()), primary, value)
        };
        Some(found.into_iter().map(row).collect())
    })?;
    let mut out = Vec::new();
    for (key, primary, value) in rows.unwrap_or_default() {
        let primary = decode(ctx, &mut &primary[..]);
        out.push(key.map_or_else(|| primary.clone(), |k| decode(ctx, &mut &k[..])));
        out.push(primary);
        if values {
            let m = value.and_then(|v| Message::from_bytes(&v));
            out.push(m.map_or(Ok(U), |m| m.deserialize(ctx).map(|v| v.0))?);
        }
    }
    Ok(ctx.new_array(out).into())
}
/// (transaction, store, key, bytes, add, [[index, key, …], …]) -> error name
fn put_record(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    let (store, key) = (str_arg(ctx, args, 1)?, key_arg(ctx, args.at(2))?);
    let value: Arc<[u8]> = with_bytes(args.at(3), |b| b.into()).unwrap_or_default();
    let add = args.at(4).truthy();
    let mut named = Vec::new();
    for l in ctx.iterate_to_vec(args.at(5))? {
        let mut l = ctx.iterate_to_vec(&l)?.into_iter();
        let name = string(ctx, &l.next().unwrap_or_default())?;
        for k in l {
            named.push((name.clone(), key_arg(ctx, &k)?));
        }
    }
    let failed = with_tx(ctx, args, |c, t| {
        let Some(s) = c.stores.get(&store) else { return true };
        let old = s.records.get(&key);
        if add && old.is_some() {
            return true;
        }
        let mut keys: Vec<(u32, Vec<u8>)> = Vec::new();
        for (name, k) in named {
            let Some((&id, i)) = s.indexes.iter().find(|i| i.1.name == name) else { continue };
            let own = old.is_some_and(|o| o.keys.iter().any(|(oid, ok)| *oid == id && *ok == k));
            if i.unique && !own && i.holds(&k) {
                return true;
            }
            if !keys.iter().any(|(oid, ok)| *oid == id && *ok == k) {
                keys.push((id, k));
            }
        }
        change(c, t, Op::Record { store, key, record: Some(Record { value, keys: keys.into() }) });
        false
    })?;
    Ok(if failed { "ConstraintError".into() } else { U })
}
/// The folder of a page's or worker's databases, made from its origin.
fn place(ctx: &mut Context) -> Option<String> {
    ctx.data::<Place>()?.0.clone()
}
pub fn folder(ctx: &mut Context) -> Option<PathBuf> {
    place(ctx).map(PathBuf::from).filter(|p| p.is_absolute())
}

pub const NATIVE: Methods = &[
    // Whether there can be databases here. The function gets (what happened, id, …).
    ("listen", 1, |ctx, _, args| {
        let Some(place) = place(ctx) else { return Ok(false.into()) };
        let party = Party { id: new_id(), handle: EventLoop::of(ctx).handle() };
        ctx.set_data(Rc::new(Client { party, place, listener: args.at(0).clone() }));
        Ok(true.into())
    }),

    ("parent", 2, |_, _, args| {
        if let (Some(o), Some(p)) = (args.at(0).as_object(), args.at(1).as_object()) {
            nw_node::events::set_parent(o, p.clone());
        }
        Ok(U)
    }),
    // The key as it will come back, or undefined if it is none.
    ("key", 1, |ctx, _, args| {
        let mut out = Vec::new();
        Ok(if encode(ctx, args.at(0), &mut out, 0)? { decode(ctx, &mut &out[..]) } else { U })
    }),
    ("compare", 2, |ctx, _, args| Ok((key_arg(ctx, args.at(0))?.cmp(&key_arg(ctx, args.at(1))?) as i32).into())),
    ("pack", 1, |ctx, _, args| match clone::serialize(ctx, args.at(0), &[])?.to_bytes() {
        Some(b) => Ok(uint8_array(ctx, b)),
        None => Err(exception(ctx, "DataCloneError", "The value could not be cloned.")),
    }),
    ("unpack", 1, |ctx, _, args| {
        let m = with_bytes(args.at(0), Message::from_bytes).flatten();
        m.map_or(Ok(U), |m| Ok(m.deserialize(ctx)?.0))
    }),
    ("names", 0, |ctx, _, _| {
        let place = client(ctx)?.place.clone();
        let mut names: Vec<String> = all().iter().filter(|d| d.place == place).map(|d| d.name.clone()).collect();
        if Path::new(&place).is_absolute() {
            let files = std::fs::read_dir(&place).into_iter().flatten().flatten();
            names.extend(files.filter_map(|f| name_of(f.file_name().to_str()?)));
        }
        names.sort();
        names.dedup();
        let mut out = Vec::new();
        for n in names {
            let v = Database::find(&mut all(), &place, &n).committed_version();
            if v > 0.0 {
                out.extend([js_str(&n), v.into()]);
            }
        }
        Ok(ctx.new_array(out).into())
    }),
    // Lines up to open or delete a database. Says "turn" when it is time.
    ("enter", 1, |ctx, _, args| {
        let (name, c, id) = (str_arg(ctx, args, 0)?, client(ctx)?, new_id());
        let mut all = all();
        let db = Database::find(&mut all, &c.place, &name);
        db.queue.push((id, c.party.clone()));
        if db.queue.len() == 1 {
            db.next_request();
        }
        number(id)
    }),
    // (name, id): the request is done.
    ("leave", 2, |ctx, _, args| {
        let (name, c, id) = (str_arg(ctx, args, 0)?, client(ctx)?, id_arg(args, 1));
        let mut all = all();
        let db = Database::find(&mut all, &c.place, &name);
        db.queue.retain(|q| q.0 != id);
        db.next_request();
        Ok(U)
    }),
    ("version", 1, |ctx, _, args| {
        let (name, c) = (str_arg(ctx, args, 0)?, client(ctx)?);
        Ok(Database::find(&mut all(), &c.place, &name).contents.version.into())
    }),
    // (name, old version, new version): asks open connections to close. How many there are.
    ("askClose", 3, |ctx, _, args| {
        let (name, c) = (str_arg(ctx, args, 0)?, client(ctx)?);
        let more = [args.at(1).as_f64().unwrap_or(0.0), args.at(2).as_f64().unwrap_or(0.0)];
        let mut all = all();
        let db = Database::find(&mut all, &c.place, &name);
        db.connections.iter().for_each(|(id, p)| p.tell("versionchange", *id, more));
        db.asked = db.connections.iter().map(|c| c.0).collect();
        number(db.connections.len() as u64)
    }),
    // A connection was told about the new version.
    ("answer", 1, |_, _, args| {
        let id = id_arg(args, 0);
        all().iter_mut().for_each(|d| d.answered(Some(id)));
        Ok(U)
    }),
    ("connect", 1, |ctx, _, args| {
        let (name, c, id) = (str_arg(ctx, args, 0)?, client(ctx)?, new_id());
        Database::find(&mut all(), &c.place, &name).connections.push((id, c.party.clone()));
        number(id)
    }),
    ("disconnect", 1, |_, _, args| {
        let id = id_arg(args, 0);
        all().iter_mut().for_each(|d| d.disconnect(|c| c.0 == id));
        Ok(U)
    }),
    ("drop", 1, |ctx, _, args| {
        let (name, c) = (str_arg(ctx, args, 0)?, client(ctx)?);
        let mut all = all();
        let db = Database::find(&mut all, &c.place, &name);
        db.contents = Contents::default();
        if let Some(f) = &mut db.file {
            let _ = std::fs::remove_file(&f.path);
            f.broken = true;
        }
        Ok(U)
    }),
    // name -> [[store, key path, auto, [[index, key path, unique, multi], …]], …]
    ("schema", 1, |ctx, _, args| {
        let (name, c) = (str_arg(ctx, args, 0)?, client(ctx)?);
        let stores = Database::find(&mut all(), &c.place, &name).contents.stores.iter().map(|(n, s)| {
            let indexes: Vec<_> = s.indexes.values().map(|i| (i.name.clone(), i.path.clone(), i.unique, i.multi)).collect();
            (n.clone(), s.path.clone(), s.auto, indexes)
        }).collect::<Vec<_>>();
        let mut out = Vec::new();
        for (n, path, auto, indexes) in stores {
            let indexes = indexes.iter().map(|(n, p, u, m)| ctx.new_array(vec![js_str(n), js_str(p), (*u).into(), (*m).into()]).into()).collect();
            let indexes = ctx.new_array(indexes);
            out.push(ctx.new_array(vec![js_str(&n), js_str(&path), auto.into(), indexes.into()]).into());
        }
        Ok(ctx.new_array(out).into())
    }),
    // (name, stores | undefined for all, write). Says "idle" once the current task is over, and
    // "start" when it can begin.
    ("begin", 3, |ctx, _, args| {
        let (name, c, id) = (str_arg(ctx, args, 0)?, client(ctx)?, new_id());
        let stores = if args.at(1).is_undefined() {
            None
        } else {
            let l = ctx.iterate_to_vec(args.at(1))?;
            Some(l.iter().map(|s| string(ctx, s)).collect::<Result<Vec<_>, _>>()?)
        };
        let mut all = all();
        let db = Database::find(&mut all, &c.place, &name);
        let tx = Tx { id, party: c.party.clone(), stores, write: args.at(2).truthy(), started: false, done: vec![], undo: vec![], before: None };
        db.transactions.push(tx);
        rest(ctx, id);
        db.schedule();
        number(id)
    }),
    // Lets the transaction go on after everything that is waiting now. Says "idle" before.
    ("step", 1, |ctx, _, args| {
        let id = id_arg(args, 0);
        client(ctx)?.party.tell("step", id, [0.0; 2]);
        rest(ctx, id);
        Ok(U)
    }),
    // Whether a listener of the event ended with an error.
    ("failed", 1, |_, _, args| {
        let event = args.at(0).as_object();
        Ok(event.and_then(|e| e.host::<nw_node::events::Event>()).is_some_and(|e| e.failed.get()).into())
    }),
    // (transaction, whether to keep what it did, whether to wait for the disk) -> why that failed
    ("end", 3, |_, _, args| {
        let (id, keep, strict) = (id_arg(args, 0), args.at(1).truthy(), args.at(2).truthy());
        for db in all().iter_mut() {
            let Some(i) = db.transactions.iter().position(|t| t.id == id) else { continue };
            let t = db.transactions.remove(i);
            let mut failed = U;
            if !keep {
                db.roll_back(t);
            } else if let Some(f) = db.file.as_mut().filter(|_| t.stores.is_none() || !t.done.is_empty())
                && let Err(e) = f.save(&t.done, &db.contents, t.stores.is_none(), strict)
            {
                failed = js_str(&e.to_string());
                db.roll_back(t);
            }
            db.schedule();
            return Ok(failed);
        }
        Ok(U)
    }),
    ("setVersion", 2, |ctx, _, args| {
        let v = args.at(1).as_f64().unwrap_or(0.0);
        with_tx(ctx, args, |c, t| change(c, t, Op::Version(v)))?;
        Ok(U)
    }),
    // (transaction, name, key path, auto)
    ("createStore", 4, |ctx, _, args| {
        let (name, path, auto) = (str_arg(ctx, args, 1)?, str_arg(ctx, args, 2)?, args.at(3).truthy());
        with_tx(ctx, args, |c, t| change(c, t, Op::Store { name, path, auto }))?;
        Ok(U)
    }),
    ("deleteStore", 2, |ctx, _, args| {
        let name = str_arg(ctx, args, 1)?;
        with_tx(ctx, args, |c, _| drop(c.stores.remove(&name)))?;
        Ok(U)
    }),
    ("renameStore", 3, |ctx, _, args| {
        let (from, to) = (str_arg(ctx, args, 1)?, str_arg(ctx, args, 2)?);
        with_tx(ctx, args, |c, _| {
            if let Some(s) = c.stores.remove(&from) {
                c.stores.insert(to, s);
            }
        })?;
        Ok(U)
    }),
    // (transaction, store, name, key path, unique, multi)
    ("createIndex", 6, |ctx, _, args| {
        let (store, name, path) = (str_arg(ctx, args, 1)?, str_arg(ctx, args, 2)?, str_arg(ctx, args, 3)?);
        let (unique, multi) = (args.at(4).truthy(), args.at(5).truthy());
        with_tx(ctx, args, |c, t| {
            let id = c.stores.get(&store).and_then(|s| s.indexes.last_key_value()).map_or(0, |(id, _)| id + 1);
            change(c, t, Op::Index { store, id, name, path, unique, multi });
        })?;
        Ok(U)
    }),
    ("deleteIndex", 3, |ctx, _, args| {
        let (store, name) = (str_arg(ctx, args, 1)?, str_arg(ctx, args, 2)?);
        with_tx(ctx, args, |c, _| {
            let Some(s) = c.stores.get_mut(&store) else { return };
            let Some(id) = s.indexes.iter().find(|i| i.1.name == name).map(|i| *i.0) else { return };
            s.indexes.remove(&id);
            // Its number may be used again.
            for r in s.records.values_mut().filter(|r| r.keys.iter().any(|k| k.0 == id)) {
                r.keys = r.keys.iter().filter(|k| k.0 != id).cloned().collect();
            }
        })?;
        Ok(U)
    }),
    ("renameIndex", 4, |ctx, _, args| {
        let (store, from, to) = (str_arg(ctx, args, 1)?, str_arg(ctx, args, 2)?, str_arg(ctx, args, 3)?);
        with_tx(ctx, args, |c, _| {
            let i = c.stores.get_mut(&store).and_then(|s| s.indexes.values_mut().find(|i| i.name == from));
            i.map(|i| i.name = to)
        })?;
        Ok(U)
    }),
    // (transaction, store, index, record's key, keys) -> error name: for an index on what is there
    ("addKeys", 5, |ctx, _, args| {
        let (store, name, primary) = (str_arg(ctx, args, 1)?, str_arg(ctx, args, 2)?, key_arg(ctx, args.at(3))?);
        let mut keys = Vec::new();
        for k in ctx.iterate_to_vec(args.at(4))? {
            keys.push(key_arg(ctx, &k)?);
        }
        let failed = with_tx(ctx, args, |c, _| {
            let Some(s) = c.stores.get_mut(&store) else { return false };
            let (Some((&id, i)), Some(r)) = (s.indexes.iter_mut().find(|i| i.1.name == name), s.records.get_mut(&primary)) else { return false };
            keys.sort();
            keys.dedup();
            if i.unique && keys.iter().any(|k| i.holds(k)) {
                return true;
            }
            i.entries.extend(keys.iter().map(|k| ([&k[..], &primary].concat(), k.len())));
            r.keys = r.keys.iter().cloned().chain(keys.into_iter().map(|k| (id, k))).collect();
            false
        })?;
        Ok(if failed { "ConstraintError".into() } else { U })
    }),
    ("put", 6, put_record),
    // (transaction, store, …range)
    ("remove", 6, |ctx, _, args| {
        let (store, range) = (str_arg(ctx, args, 1)?, range_args(ctx, args, 2)?);
        with_tx(ctx, args, |c, t| {
            let keys: Vec<Vec<u8>> = c.stores.get(&store).map(|s| s.records.range(range).map(|(k, _)| k.clone()).collect()).unwrap_or_default();
            for key in keys {
                change(c, t, Op::Record { store: store.clone(), key, record: None });
            }
        })?;
        Ok(U)
    }),
    // (transaction, store, new value) -> the next generated key
    ("generator", 3, |ctx, _, args| {
        let (store, new) = (str_arg(ctx, args, 1)?, args.at(2).as_f64());
        let n = with_tx(ctx, args, |c, t| {
            if let Some(n) = new {
                change(c, t, Op::Next { store: store.clone(), n });
            }
            c.stores.get(&store).map_or(1.0, |s| s.next)
        })?;
        Ok(n.into())
    }),
    ("scan", 11, scan),
    // (transaction, store, index | undefined, …range)
    ("count", 7, |ctx, _, args| {
        let store = str_arg(ctx, args, 1)?;
        let index = if args.at(2).is_undefined() { None } else { Some(str_arg(ctx, args, 2)?) };
        let range = range_args(ctx, args, 3)?;
        let n = with_tx(ctx, args, |c, _| {
            let s = c.stores.get(&store)?;
            Some(match index {
                Some(i) => index_named(s, &i)?.entries.range(range).count(),
                None if range == (Bound::Unbounded, Bound::Unbounded) => s.records.len(),
                None => s.records.range(range).count(),
            })
        })?;
        number(n.unwrap_or(0) as u64)
    }),
];
