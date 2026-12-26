//! Binding for `node:sqlite`, over `rusqlite`. Only with the `sqlite` feature.

use crate::encoding::utf8_to_js;
use crate::util::{coded_error, functions, string_arg, uint8_array, utf8, with_bytes};
use nw_js::heap::Tracer;
use nw_js::{ALL, Args, Context, Host, I, JsResult, Object, PropKey, Value};
use rusqlite::config::DbConfig;
use rusqlite::functions::FunctionFlags;
use rusqlite::types::{Value as SqlValue, ValueRef};
use rusqlite::{Connection, Error, OpenFlags, Row, Rows, Statement};
use scoped_tls_hkt::scoped_thread_local;
use self_cell::{MutBorrow, self_cell};
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::Duration;

type Sql<T> = rusqlite::Result<T>;

self_cell!(
    struct Prepared {
        owner: Rc<Connection>,
        #[covariant]
        dependent: Statement,
    }
);
self_cell!(
    /// A running query of its own statement, for `iterate`.
    struct Cursor {
        owner: MutBorrow<Prepared>,
        #[covariant]
        dependent: Rows,
    }
);

struct Db {
    conn: RefCell<Option<Rc<Connection>>>,
    /// Everything that keeps the connection open.
    users: RefCell<Vec<Weak<dyn Finalize>>>,
    /// JS functions callable from SQL. The closures given to SQLite must be `Send`, so they
    /// hold an index.
    functions: RefCell<Vec<Value>>,
    /// What a JS function or a conversion threw while SQLite was running.
    thrown: RefCell<Option<Value>>,
}
impl Host for Db {
    fn trace(&self, t: &mut Tracer) {
        self.functions.borrow().iter().for_each(|f| t.value(f));
        self.thrown.borrow().iter().for_each(|v| t.value(v));
    }
    fn clear(&self) {
        self.functions.take();
        self.thrown.take();
    }
}

/// Dropped early when the database closes. False while in use.
trait Finalize {
    fn finalize(&self) -> bool;
}
impl<T> Finalize for RefCell<Option<T>> {
    fn finalize(&self) -> bool {
        self.try_borrow_mut().map(|mut v| *v = None).is_ok()
    }
}
struct Owned<T> {
    db: Object,
    item: Rc<RefCell<Option<T>>>,
    /// Column names of a cursor, fixed when it starts.
    keys: Vec<PropKey>,
}
impl<T: 'static> Host for Owned<T> {
    fn trace(&self, t: &mut Tracer) {
        t.object(&self.db);
    }
}

// SQLite calls back into JS from deep inside; this is how those calls find their way.
scoped_thread_local!(static mut CTX: Context);
scoped_thread_local!(static DB: Db);

fn invalid_state(ctx: &mut Context, msg: &str) -> Value {
    coded_error(ctx, "ERR_INVALID_STATE", msg)
}
fn db(ctx: &mut Context, v: &Value) -> JsResult<Object> {
    match v.as_object().filter(|o| o.host::<Db>().is_some()) {
        Some(o) => Ok(o.clone()),
        None => Err(invalid_state(ctx, "database is not open")),
    }
}
fn connection(ctx: &mut Context, o: &Object) -> JsResult<Rc<Connection>> {
    let conn = o.host::<Db>().and_then(|d| d.conn.borrow().clone());
    conn.ok_or_else(|| invalid_state(ctx, "database is not open"))
}

/// Texts of `sqlite3_errstr` for the primary codes.
fn errstr(code: i32) -> &'static str {
    const TEXTS: [&str; 27] = [
        "not an error", "SQL logic error", "unknown error", "access permission denied", "query aborted",
        "database is locked", "database table is locked", "out of memory", "attempt to write a readonly database",
        "interrupted", "disk I/O error", "database disk image is malformed", "unknown operation",
        "database or disk is full", "unable to open database file", "locking protocol", "unknown error",
        "database schema has changed", "string or blob too big", "constraint failed", "datatype mismatch",
        "bad parameter or other API misuse", "large file support is disabled", "authorization denied",
        "unknown error", "column index out of range", "file is not a database",
    ];
    TEXTS.get((code & 0xFF) as usize).unwrap_or(&"unknown error")
}
fn failure(ctx: &mut Context, e: Error) -> Value {
    let (code, msg) = match e {
        Error::Empty => return invalid_state(ctx, "The supplied SQL string contains no statements"),
        Error::SqliteFailure(e, msg) => (e.extended_code.get(), msg),
        Error::SqlInputError { error, msg, .. } => (error.extended_code.get(), Some(msg)),
        e => (1, Some(e.to_string())),
    };
    let err = coded_error(ctx, "ERR_SQLITE_ERROR", msg.as_deref().unwrap_or(errstr(code)));
    if let Value::Object(o) = &err {
        ctx.def(o, "errcode", code, ALL);
        ctx.def(o, "errstr", errstr(code), ALL);
    }
    err
}
/// Runs SQLite code that may call JS functions or convert rows.
fn enter<R>(ctx: &mut Context, db: &Object, f: impl FnOnce() -> Sql<R>) -> JsResult<R> {
    let Some(host) = db.host::<Db>() else { return Err(invalid_state(ctx, "database is not open")) };
    let r = CTX.set(ctx, || DB.set(host, f));
    let thrown = host.thrown.take();
    r.map_err(|e| thrown.unwrap_or_else(|| failure(ctx, e)))
}
/// Inside [`enter`]: uses the JS context, keeping what it throws for later.
fn js<R>(f: impl FnOnce(&mut Context) -> JsResult<R>) -> Sql<R> {
    CTX.with(f).map_err(|e| {
        DB.with(|db| *db.thrown.borrow_mut() = Some(e));
        Error::UserFunctionError("JavaScript exception".into())
    })
}

// ---------------------------------------------------------------- values

fn to_js(ctx: &mut Context, v: ValueRef, bigints: bool) -> JsResult<Value> {
    Ok(match v {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(n) if bigints => Value::bigint(n.into()),
        ValueRef::Integer(n) if n.unsigned_abs() < 1 << 53 => Value::num(n as f64),
        ValueRef::Integer(n) => {
            let msg = format!("Value is too large to be represented as a JavaScript number: {n}");
            return Err(coded_error(ctx, "ERR_OUT_OF_RANGE", &msg));
        }
        ValueRef::Real(n) => Value::num(n),
        ValueRef::Text(t) => utf8_to_js(t).into(),
        ValueRef::Blob(b) => uint8_array(ctx, b.to_vec()),
    })
}
/// None for what SQLite cannot hold.
fn to_sql(ctx: &mut Context, v: &Value) -> JsResult<Option<SqlValue>> {
    Ok(Some(match v {
        Value::Null => SqlValue::Null,
        Value::String(s) => match String::from_utf8(utf8(s)) {
            Ok(s) => SqlValue::Text(s),
            Err(_) => return Ok(None),
        },
        Value::BigInt(b) => match i64::try_from(&**b) {
            Ok(n) => SqlValue::Integer(n),
            Err(_) => return Err(coded_error(ctx, "ERR_INVALID_ARG_VALUE", "BigInt value is too large to bind.")),
        },
        v => match v.as_f64() {
            Some(n) => SqlValue::Real(n),
            None => return Ok(with_bytes(v, |b| SqlValue::Blob(b.to_vec()))),
        },
    }))
}
fn type_error(ctx: &mut Context, msg: &str) -> Value {
    let e = ctx.type_error(msg);
    if let Value::Object(o) = &e {
        ctx.def(o, "code", "ERR_INVALID_ARG_TYPE", ALL);
    }
    e
}
fn bind(ctx: &mut Context, stmt: &mut Statement, values: &Value) -> JsResult<()> {
    stmt.clear_bindings();
    let Some(list) = values.as_object() else { return Ok(()) };
    for i in 0..list.array_len().unwrap_or(0) {
        let v = ctx.get(list, i)?;
        let Some(v) = to_sql(ctx, &v)? else {
            return Err(type_error(ctx, &format!("Provided value cannot be bound to SQLite parameter {}.", i + 1)));
        };
        stmt.raw_bind_parameter(i as usize + 1, v).map_err(|e| failure(ctx, e))?;
    }
    Ok(())
}

/// How rows are read: bits of the `flags` argument.
const BIGINTS: u32 = 1;
const ARRAYS: u32 = 2;

fn keys(stmt: &Statement) -> Vec<PropKey> {
    stmt.column_names().map(PropKey::from).collect()
}
fn row_to_js(ctx: &mut Context, row: &Row, keys: &[PropKey], flags: u32) -> JsResult<Value> {
    let value = |ctx: &mut Context, i| match row.get_ref(i) {
        Ok(v) => to_js(ctx, v, flags & BIGINTS != 0),
        Err(e) => Err(failure(ctx, e)),
    };
    if flags & ARRAYS != 0 {
        let cells = (0..keys.len()).map(|i| value(ctx, i)).collect::<JsResult<_>>()?;
        return Ok(ctx.new_array(cells).into());
    }
    let o = ctx.new_object_with_proto(None);
    for (i, k) in keys.iter().enumerate() {
        let v = value(ctx, i)?;
        ctx.def(&o, k.clone(), v, ALL);
    }
    Ok(o.into())
}

// ---------------------------------------------------------------- statements

fn owned<T: 'static>(ctx: &mut Context, db: &Object, item: T, keys: Vec<PropKey>) -> Object {
    let item = Rc::new(RefCell::new(Some(item)));
    if let Some(d) = db.host::<Db>() {
        let mut users = d.users.borrow_mut();
        // Forget dead ones now and then; doubling keeps this cheap.
        if users.len().is_power_of_two() {
            users.retain(|u| u.strong_count() > 0);
        }
        let weak = Rc::downgrade(&item);
        users.push(weak);
    }
    let proto = ctx.intr(I::ObjectP);
    ctx.new_host(Owned { db: db.clone(), item, keys }, proto)
}
fn prepare_sql(ctx: &mut Context, db: &Object, sql: &str) -> JsResult<Prepared> {
    let conn = connection(ctx, db)?;
    enter(ctx, db, || Prepared::try_new(conn, |c| c.prepare(sql)))
}
/// Calls `f` with the statement in `v`.
fn with_statement<R>(
    ctx: &mut Context,
    v: &Value,
    f: impl FnOnce(&mut Context, &Object, &mut Statement) -> JsResult<R>,
) -> JsResult<R> {
    let Some(s) = v.as_object().and_then(|o| o.host::<Owned<Prepared>>()) else {
        return Err(ctx.type_error("not a statement"));
    };
    let Ok(mut item) = s.item.try_borrow_mut() else {
        return Err(invalid_state(ctx, "statement is already running"));
    };
    match item.as_mut() {
        Some(p) => p.with_dependent_mut(|_, stmt| f(ctx, &s.db, stmt)),
        None => Err(invalid_state(ctx, "statement has been finalized")),
    }
}
/// Runs to the end. `keep` limits the rows returned.
fn query(ctx: &mut Context, db: &Object, stmt: &mut Statement, keep: usize, flags: u32) -> JsResult<Vec<Value>> {
    let keys = if keep > 0 { keys(stmt) } else { Vec::new() };
    enter(ctx, db, || {
        let (mut rows, mut out) = (stmt.raw_query(), Vec::new());
        while let Some(row) = rows.next()? {
            if out.len() < keep {
                out.push(js(|ctx| row_to_js(ctx, row, &keys, flags))?);
                if out.len() == keep {
                    break;
                }
            }
        }
        Ok(out)
    })
}

fn define_function(ctx: &mut Context, args: &[Value]) -> JsResult<Value> {
    let (o, name) = (db(ctx, args.at(0))?, string_arg(ctx, args.at(1))?);
    let conn = connection(ctx, &o)?;
    let (arity, bigints) = (ctx.to_i32(args.at(3))?, args.at(4).truthy());
    let mut flags = FunctionFlags::SQLITE_UTF8;
    flags.set(FunctionFlags::SQLITE_DETERMINISTIC, args.at(5).truthy());
    flags.set(FunctionFlags::SQLITE_DIRECTONLY, args.at(6).truthy());
    let index = o.host::<Db>().map_or(0, |d| {
        let mut list = d.functions.borrow_mut();
        list.push(args.at(2).clone());
        list.len() - 1
    });
    conn.create_scalar_function(name.as_str(), arity, flags, move |call| {
        let f = DB.with(|db| db.functions.borrow()[index].clone());
        js(|ctx| {
            let args = (0..call.len()).map(|i| to_js(ctx, call.get_raw(i), bigints)).collect::<JsResult<Vec<_>>>()?;
            let r = ctx.call(&f, &Value::Undefined, &args)?;
            match r {
                Value::Undefined => Ok(SqlValue::Null),
                r => match to_sql(ctx, &r)? {
                    Some(v) => Ok(v),
                    None => Err(type_error(ctx, "Returned JavaScript value cannot be converted to a SQLite value")),
                },
            }
        })
    })
    .map_err(|e| failure(ctx, e))?;
    Ok(Value::Undefined)
}

fn open(ctx: &mut Context, args: &[Value]) -> JsResult<Value> {
    let path = string_arg(ctx, args.at(0))?;
    let access = match args.at(1).truthy() {
        true => OpenFlags::SQLITE_OPEN_READ_ONLY,
        false => OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
    };
    let timeout = Duration::from_millis(ctx.to_u32(args.at(4))?.into());
    let conn = Connection::open_with_flags(&path, access | OpenFlags::SQLITE_OPEN_URI)
        .and_then(|c| {
            c.busy_timeout(timeout)?;
            c.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_FKEY, args.at(2).truthy())?;
            c.set_db_config(DbConfig::SQLITE_DBCONFIG_DQS_DML, args.at(3).truthy())?;
            c.set_db_config(DbConfig::SQLITE_DBCONFIG_DQS_DDL, args.at(3).truthy())?;
            Ok(c)
        })
        .map_err(|e| failure(ctx, e))?;
    let conn = RefCell::new(Some(Rc::new(conn)));
    let proto = ctx.intr(I::ObjectP);
    let db = Db { conn, users: RefCell::default(), functions: RefCell::default(), thrown: RefCell::default() };
    Ok(ctx.new_host(db, proto).into())
}

pub fn native(ctx: &mut Context) -> JsResult<Object> {
    Ok(functions(ctx, &[
        // (path, readOnly, foreignKeys, doubleQuotedStrings, timeout)
        ("open", 5, |ctx, _, args| open(ctx, args)),
        ("close", 1, |ctx, _, args| {
            let o = db(ctx, args.at(0))?;
            connection(ctx, &o)?;
            if let Some(d) = o.host::<Db>() {
                let users = d.users.take();
                if !users.iter().filter_map(Weak::upgrade).all(|u| u.finalize()) {
                    d.users.replace(users);
                    return Err(invalid_state(ctx, "database is in use"));
                }
                d.conn.take();
                d.functions.take();
            }
            Ok(Value::Undefined)
        }),
        ("exec", 2, |ctx, _, args| {
            let (o, sql) = (db(ctx, args.at(0))?, string_arg(ctx, args.at(1))?);
            let conn = connection(ctx, &o)?;
            enter(ctx, &o, || conn.execute_batch(&sql))?;
            Ok(Value::Undefined)
        }),
        ("inTransaction", 1, |ctx, _, args| {
            let o = db(ctx, args.at(0))?;
            Ok((!connection(ctx, &o)?.is_autocommit()).into())
        }),
        ("location", 1, |ctx, _, args| {
            let o = db(ctx, args.at(0))?;
            let conn = connection(ctx, &o)?;
            Ok(conn.path().filter(|p| !p.is_empty()).map_or(Value::Null, Value::from))
        }),
        // (db, name, function, arity, bigints, deterministic, directOnly)
        ("function", 7, |ctx, _, args| define_function(ctx, args)),
        ("prepare", 2, |ctx, _, args| {
            let (o, sql) = (db(ctx, args.at(0))?, string_arg(ctx, args.at(1))?);
            let p = prepare_sql(ctx, &o, &sql)?;
            Ok(owned(ctx, &o, p, Vec::new()).into())
        }),
        // Names of the parameters, null for those without.
        ("parameters", 1, |ctx, _, args| {
            with_statement(ctx, args.at(0), |ctx, _, s| {
                let names = (1..=s.parameter_count()).map(|i| s.parameter_name(i).map_or(Value::Null, Value::from));
                Ok(ctx.new_array(names.collect()).into())
            })
        }),
        ("columns", 1, |ctx, _, args| {
            with_statement(ctx, args.at(0), |ctx, _, s| {
                let types: Vec<_> = s.columns().map(|c| c.decl_type().map(str::to_owned)).collect();
                let mut list = Vec::new();
                for (c, ty) in s.columns_with_metadata().zip(types) {
                    let o = ctx.new_object_with_proto(None);
                    let origin = [("column", c.origin_name()), ("database", c.database_name()), ("name", Some(c.name())), ("table", c.table_name()), ("type", ty.as_deref())];
                    for (k, v) in origin {
                        ctx.def(&o, k, v.map_or(Value::Null, Value::from), ALL);
                    }
                    list.push(o.into());
                }
                Ok(ctx.new_array(list).into())
            })
        }),
        ("expanded", 1, |ctx, _, args| {
            with_statement(ctx, args.at(0), |_, _, s| Ok(s.expanded_sql().map_or(Value::Null, |s| s.as_str().into())))
        }),
        // (statement, values) -> [changes, lastInsertRowid]
        ("run", 3, |ctx, _, args| {
            let bigints = ctx.to_u32(args.at(2))? & BIGINTS != 0;
            with_statement(ctx, args.at(0), |ctx, o, s| {
                bind(ctx, s, args.at(1))?;
                query(ctx, o, s, 0, 0)?;
                let conn = connection(ctx, o)?;
                let numbers = [conn.changes() as i64, conn.last_insert_rowid()];
                let numbers = numbers.map(|n| to_js(ctx, ValueRef::Integer(n), bigints));
                let numbers = numbers.into_iter().collect::<JsResult<_>>()?;
                Ok(ctx.new_array(numbers).into())
            })
        }),
        ("get", 3, |ctx, _, args| {
            let flags = ctx.to_u32(args.at(2))?;
            with_statement(ctx, args.at(0), |ctx, o, s| {
                bind(ctx, s, args.at(1))?;
                Ok(query(ctx, o, s, 1, flags)?.pop().unwrap_or(Value::Undefined))
            })
        }),
        ("all", 3, |ctx, _, args| {
            let flags = ctx.to_u32(args.at(2))?;
            with_statement(ctx, args.at(0), |ctx, o, s| {
                bind(ctx, s, args.at(1))?;
                let rows = query(ctx, o, s, usize::MAX, flags)?;
                Ok(ctx.new_array(rows).into())
            })
        }),
        // (db, sql, values): a query read row by row with `next`
        ("cursor", 3, |ctx, _, args| {
            let (o, sql) = (db(ctx, args.at(0))?, string_arg(ctx, args.at(1))?);
            let mut p = prepare_sql(ctx, &o, &sql)?;
            p.with_dependent_mut(|_, s| bind(ctx, s, args.at(2)))?;
            let keys = p.with_dependent(|_, s| keys(s));
            let cursor = Cursor::new(MutBorrow::new(p), |p| p.borrow_mut().with_dependent_mut(|_, s| s.raw_query()));
            Ok(owned(ctx, &o, cursor, keys).into())
        }),
        // (cursor, flags): undefined at the end
        ("next", 2, |ctx, _, args| {
            let flags = ctx.to_u32(args.at(1))?;
            let Some(c) = args.at(0).as_object().and_then(|o| o.host::<Owned<Cursor>>()) else {
                return Err(ctx.type_error("not a cursor"));
            };
            let Ok(mut item) = c.item.try_borrow_mut() else {
                return Err(invalid_state(ctx, "statement is already running"));
            };
            let Some(cursor) = item.as_mut() else { return Ok(Value::Undefined) };
            let row = enter(ctx, &c.db, || {
                cursor.with_dependent_mut(|_, rows| match rows.next()? {
                    Some(row) => js(|ctx| row_to_js(ctx, row, &c.keys, flags)),
                    None => Ok(Value::Undefined),
                })
            });
            if !matches!(row, Ok(Value::Object(_))) {
                *item = None;
            }
            row
        }),
        ("closeCursor", 1, |_, _, args| {
            if let Some(c) = args.at(0).as_object().and_then(|o| o.host::<Owned<Cursor>>()) {
                c.item.finalize();
            }
            Ok(Value::Undefined)
        }),
    ]))
}
