//! Finding and loading modules: Node's resolution algorithm, the ES module loader, and the
//! binding under `require` (whose JS part is `js/module.js`).

use crate::builtin;
use crate::url::{file_url_to_path, path_to_file_url, percent_decode};
use crate::util::{coded_error, functions, string_arg};
use nw_js::module::{ModuleLoader, ModuleSource};
use nw_js::{ALL, Args, Context, JsResult, JsStr, Object, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::sync::OnceLock;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Import,
    Require,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    Esm,
    CommonJs,
    /// Imports, but exports with `module.exports`.
    Mixed,
    Json,
    Addon,
}

/// What resolution needs from a `package.json`.
struct Package {
    dir: PathBuf,
    name: String,
    main: Option<String>,
    /// `module`, used when there is no `main`.
    module: Option<String>,
    /// `type`, when present.
    ty: Option<String>,
    exports: Value,
    imports: Value,
}

/// Module lookup state of a context.
#[derive(Default)]
pub struct Modules {
    packages: RefCell<HashMap<PathBuf, Option<Rc<Package>>>>,
    /// `process.env.NODE_ENV` for packages in pages without `process`; empty for development.
    pub node_env: RefCell<String>,
    /// Conditions besides `node`, `import`/`require` and `default`.
    pub conditions: RefCell<Vec<String>>,
    /// `resolve(name)` and `load(name)` of `mock.module`, once it was used. The first gives the
    /// name of a stand-in, if there is one, and the second its exports.
    mocks: RefCell<Option<(Value, Value)>>,
    /// Name, source and wrapper of what [`only_esm`] compiled to find out what it is.
    checked: RefCell<Option<(String, Vec<u8>, Object)>>,
}

pub fn modules(ctx: &mut Context) -> Rc<Modules> {
    if let Some(m) = ctx.data::<Modules>() {
        return m;
    }
    let m = Rc::new(Modules::default());
    ctx.set_data(m.clone());
    m
}

/// Turns TypeScript or JSX, told apart by the file name, into JavaScript.
pub type Transpiler = fn(path: &str, source: &str) -> Result<String, String>;
static TRANSPILER: OnceLock<Transpiler> = OnceLock::new();
/// Makes `.ts`, `.tsx`, `.jsx`, `.mts` and `.cts` files loadable, in the whole process.
pub fn set_transpiler(f: Transpiler) {
    let _ = TRANSPILER.set(f);
}

/// Reads a script, translated to JavaScript if it is written in something else.
pub fn read_source(ctx: &mut Context, path: &str) -> JsResult<Vec<u8>> {
    let src = std::fs::read(path).map_err(|e| crate::util::io_error(ctx, &e, "open", Some(path)))?;
    if !Path::new(path).extension().is_some_and(|e| TYPED.iter().any(|t| e == *t)) {
        return Ok(src);
    }
    let Some(f) = TRANSPILER.get() else {
        let msg = format!("Cannot load {path}: built without TypeScript and JSX (cargo feature `typescript`)");
        return Err(coded_error(ctx, "ERR_UNKNOWN_FILE_EXTENSION", &msg));
    };
    f(path, &String::from_utf8_lossy(&src)).map(String::into_bytes).map_err(|e| ctx.new_error(nw_js::I::SyntaxErrorP, &e).into())
}

pub fn node_env(ctx: &mut Context) -> String {
    let e = modules(ctx).node_env.borrow().clone();
    if e.is_empty() { "development".into() } else { e }
}

/// Resolves `.` and `..` without touching the file system.
pub fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

fn text(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}
fn real(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

fn package(ctx: &mut Context, dir: &Path) -> JsResult<Option<Rc<Package>>> {
    let m = modules(ctx);
    if let Some(p) = m.packages.borrow().get(dir) {
        return Ok(p.clone());
    }
    let file = dir.join("package.json");
    let found = match std::fs::read(&file) {
        Err(_) => None,
        Ok(src) => {
            let json = crate::util::parse_json(ctx, &src).ok().and_then(|v| v.as_object().cloned());
            let Some(o) = json else {
                let msg = format!("Invalid package config {}.", text(&file));
                return Err(coded_error(ctx, "ERR_INVALID_PACKAGE_CONFIG", &msg));
            };
            let mut field = |k: &str| -> JsResult<Option<String>> { Ok(ctx.get(&o, k)?.as_str().map(JsStr::to_string)) };
            let (name, main, module, ty) = (field("name")?.unwrap_or_default(), field("main")?, field("module")?, field("type")?);
            Some(Rc::new(Package {
                dir: dir.into(),
                name,
                main,
                module,
                ty,
                exports: ctx.get(&o, "exports")?,
                imports: ctx.get(&o, "imports")?,
            }))
        }
    };
    m.packages.borrow_mut().insert(dir.into(), found.clone());
    Ok(found)
}
/// The package a file belongs to.
fn scope(ctx: &mut Context, dir: &Path) -> JsResult<Option<Rc<Package>>> {
    for d in dir.ancestors() {
        if d.file_name().is_some_and(|n| n == "node_modules") {
            break;
        }
        if let Some(p) = package(ctx, d)? {
            return Ok(Some(p));
        }
    }
    Ok(None)
}

const EXTENSIONS: [&str; 4] = ["js", "json", "cjs", "mjs"];
const TYPED: [&str; 5] = ["ts", "tsx", "jsx", "mts", "cts"];

fn as_file(p: &Path) -> Option<PathBuf> {
    if p.is_file() {
        return Some(p.into());
    }
    let with = |list: &[&str]| {
        list.iter().find_map(|e| {
            let mut s = p.as_os_str().to_owned();
            s.push(".");
            s.push(e);
            let f = PathBuf::from(s);
            f.is_file().then_some(f)
        })
    };
    let found = with(&EXTENSIONS);
    if found.is_some() || TRANSPILER.get().is_none() {
        return found;
    }
    // TypeScript files import `./x.js` and mean `./x.ts`.
    let twin = || p.extension().filter(|e| *e == "js").and_then(|_| ["ts", "tsx"].iter().map(|e| p.with_extension(e)).find(|f| f.is_file()));
    with(&TYPED).or_else(twin)
}
/// The file meant by a path without extension, or its folder's index file, as bundlers do it.
pub fn find_file(path: &str) -> Option<String> {
    let p = Path::new(path);
    as_file(p).or_else(|| as_file(&p.join("index"))).map(|f| text(&f))
}
fn as_directory(ctx: &mut Context, p: &Path) -> JsResult<Option<PathBuf>> {
    if !p.is_dir() {
        return Ok(None);
    }
    if let Some(pkg) = package(ctx, p)? {
        for m in pkg.main.iter().chain(&pkg.module) {
            let f = normalize(&p.join(m));
            if let Some(f) = as_file(&f).or_else(|| as_file(&f.join("index"))) {
                return Ok(Some(f));
            }
        }
    }
    Ok(as_file(&p.join("index")))
}

fn not_found(ctx: &mut Context, spec: &str, parent: &str, kind: Kind) -> Value {
    match kind {
        Kind::Import => {
            let what = if spec.starts_with(['.', '/']) || spec.starts_with("file:") { "module" } else { "package" };
            coded_error(ctx, "ERR_MODULE_NOT_FOUND", &format!("Cannot find {what} '{spec}' imported from {parent}"))
        }
        Kind::Require => {
            let e = coded_error(ctx, "MODULE_NOT_FOUND", &format!("Cannot find module '{spec}'\nRequire stack:\n- {parent}"));
            if let Value::Object(o) = &e {
                let stack = ctx.new_array(vec![parent.into()]);
                ctx.def(o, "requireStack", stack, ALL);
            }
            e
        }
    }
}

fn conditions(ctx: &mut Context, kind: Kind) -> Vec<String> {
    let mut c = modules(ctx).conditions.borrow().clone();
    c.extend(["node", if kind == Kind::Import { "import" } else { "require" }, "module-sync", "default"].map(String::from));
    c
}

/// Follows conditions and arrays in an `exports` or `imports` target. The outer None means no
/// match, the inner one that the path is explicitly excluded.
fn target(ctx: &mut Context, t: &Value, star: Option<&str>, conds: &[String]) -> JsResult<Option<Option<String>>> {
    match t {
        Value::Null => Ok(Some(None)),
        Value::String(s) => {
            let s = s.to_string();
            Ok(Some(Some(star.map_or(s.clone(), |x| s.replace('*', x)))))
        }
        Value::Object(o) if o.is_array() => {
            for x in ctx.list_from_array_like(t)? {
                if let Some(Some(r)) = target(ctx, &x, star, conds)? {
                    return Ok(Some(Some(r)));
                }
            }
            Ok(None)
        }
        Value::Object(o) => {
            for k in ctx.own_keys(o)? {
                if conds.contains(&k.to_js_str().to_string()) {
                    let x = ctx.get(o, &k)?;
                    if let Some(r) = target(ctx, &x, star, conds)? {
                        return Ok(Some(r));
                    }
                }
            }
            Ok(None)
        }
        _ => Ok(None),
    }
}
/// Looks `key` up in an `exports` or `imports` map, including `*` patterns.
fn lookup(ctx: &mut Context, map: &Object, key: &str, conds: &[String]) -> JsResult<Option<String>> {
    if !key.contains('*') && !key.ends_with('/') && ctx.has_own(map, key)? {
        let t = ctx.get(map, key)?;
        return Ok(target(ctx, &t, None, conds)?.flatten());
    }
    let mut best: Option<(String, String)> = None;
    for k in ctx.own_keys(map)? {
        let k = k.to_js_str().to_string();
        let Some((pre, post)) = k.split_once('*') else { continue };
        if key.len() >= k.len()
            && key.starts_with(pre)
            && key.ends_with(post)
            && best.as_ref().is_none_or(|b| pre.len() > b.0.find('*').unwrap_or(0))
        {
            let star = key[pre.len()..key.len() - post.len()].to_string();
            best = Some((k, star));
        }
    }
    let Some((k, star)) = best else { return Ok(None) };
    let t = ctx.get(map, k.as_str())?;
    Ok(target(ctx, &t, Some(&star), conds)?.flatten())
}

fn package_exports(ctx: &mut Context, pkg: &Package, sub: &str, kind: Kind) -> JsResult<PathBuf> {
    let conds = conditions(ctx, kind);
    // `exports` is either a map of subpaths or the target of ".".
    let map = match &pkg.exports {
        Value::Object(o) if !o.is_array() => {
            ctx.own_keys(o)?.first().is_some_and(|k| k.to_js_str().to_string().starts_with('.')).then(|| o.clone())
        }
        _ => None,
    };
    let found = match map {
        Some(m) => lookup(ctx, &m, sub, &conds)?,
        None if sub == "." => target(ctx, &pkg.exports, None, &conds)?.flatten(),
        None => None,
    };
    match found {
        Some(t) if t.starts_with("./") => Ok(normalize(&pkg.dir.join(t))),
        _ => {
            let file = text(&pkg.dir.join("package.json"));
            let msg = if sub == "." {
                format!("No \"exports\" main defined in {file}")
            } else {
                format!("Package subpath '{sub}' is not defined by \"exports\" in {file}")
            };
            Err(coded_error(ctx, "ERR_PACKAGE_PATH_NOT_EXPORTED", &msg))
        }
    }
}

/// `@scope/name/sub` to (`@scope/name`, `./sub`).
fn split_package(spec: &str) -> (&str, String) {
    let skip = if spec.starts_with('@') { spec.find('/').map_or(spec.len(), |i| i + 1) } else { 0 };
    let end = spec[skip..].find('/').map_or(spec.len(), |i| i + skip);
    (&spec[..end], format!(".{}", &spec[end..]))
}

/// A bare specifier such as `lodash/fp`, looked up from `dir` upwards.
fn bare(ctx: &mut Context, spec: &str, dir: &Path, kind: Kind) -> JsResult<Option<PathBuf>> {
    let (name, sub) = split_package(spec);
    // A package may import itself by name.
    if let Some(p) = scope(ctx, dir)?
        && p.name == name
        && !p.exports.is_nullish()
    {
        return package_exports(ctx, &p, &sub, kind).map(Some);
    }
    let extra = std::env::var_os("NODE_PATH").filter(|_| kind == Kind::Require).unwrap_or_default();
    let roots = dir
        .ancestors()
        .filter(|d| d.file_name().is_none_or(|n| n != "node_modules"))
        .map(|d| d.join("node_modules"))
        .chain(std::env::split_paths(&extra).filter(|p| p.is_absolute()));
    for root in roots {
        let base = root.join(name);
        if let Some(p) = package(ctx, &base)?
            && !p.exports.is_nullish()
        {
            return package_exports(ctx, &p, &sub, kind).map(Some);
        }
        let full = normalize(&base.join(&sub));
        // Lenient for imports too: Node wants a full file name there.
        if let Some(f) = as_file(&full).filter(|_| sub != "." || kind == Kind::Require) {
            return Ok(Some(f));
        }
        if let Some(f) = as_directory(ctx, &full)? {
            return Ok(Some(f));
        }
    }
    Ok(None)
}

/// Full name of the module `spec` refers to from the file `parent`: a path, or `node:x`.
pub fn resolve(ctx: &mut Context, spec: &str, parent: &str, kind: Kind) -> JsResult<String> {
    if let Some(name) = spec.strip_prefix("node:") {
        if !builtin::is_builtin(ctx, spec) {
            return Err(builtin::unknown(ctx, name));
        }
        return Ok(spec.into());
    }
    if builtin::is_builtin(ctx, spec) {
        return Ok(format!("node:{spec}"));
    }
    if spec.starts_with("data:") {
        return Ok(spec.into());
    }
    let plain = parent.split(['?', '#']).next().unwrap_or(parent);
    let dir = Path::new(plain).parent().map(Path::to_path_buf).unwrap_or_default();
    // Import specifiers are URLs, so they may have a query, which makes a separate instance.
    let is_path = spec.starts_with('/') || spec.starts_with("./") || spec.starts_with("../") || spec == "." || spec == "..";
    let (path, suffix) = match (kind, spec.find(['?', '#'])) {
        (Kind::Import, Some(i)) if is_path || spec.starts_with("file:") => spec.split_at(i),
        _ => (spec, ""),
    };
    let found = if path.starts_with("file:") {
        file_url_to_path(path).map(PathBuf::from).filter(|p| p.is_file())
    } else if is_path {
        let decoded = match kind {
            Kind::Import if path.contains('%') => String::from_utf8_lossy(&percent_decode(path.as_bytes())).into_owned(),
            _ => path.into(),
        };
        let full = normalize(&dir.join(&decoded));
        let slash = decoded.ends_with('/') || decoded.ends_with("..") || decoded == ".";
        match as_file(&full).filter(|_| !slash) {
            Some(f) => Some(f),
            None => as_directory(ctx, &full)?,
        }
    } else if spec.starts_with('#') {
        let pkg = scope(ctx, &dir)?;
        let conds = conditions(ctx, kind);
        let to = match pkg.as_ref().and_then(|p| p.imports.as_object()) {
            Some(m) => lookup(ctx, m, spec, &conds)?,
            None => None,
        };
        match (to, pkg) {
            (Some(t), Some(p)) if t.starts_with("./") => Some(normalize(&p.dir.join(t))),
            (Some(t), Some(p)) => return resolve(ctx, &t, &text(&p.dir.join("package.json")), kind),
            _ => {
                let msg = format!("Package import specifier \"{spec}\" is not defined imported from {parent}");
                return Err(coded_error(ctx, "ERR_PACKAGE_IMPORT_NOT_DEFINED", &msg));
            }
        }
    } else {
        bare(ctx, spec, &dir, kind)?
    };
    match found.filter(|f| f.is_file()) {
        Some(f) => Ok(text(&real(&f)) + suffix),
        None => Err(not_found(ctx, spec, parent, kind)),
    }
}

/// How to load a file. The syntax decides, as in Bun, unless the extension does. The `type` of the
/// package is for what could be either, and not even then for what sets `module.exports`.
pub fn format(ctx: &mut Context, path: &str, src: &[u8], preload: bool) -> JsResult<Format> {
    let p = Path::new(path);
    match p.extension().and_then(|e| e.to_str()) {
        Some("mjs" | "mts") => return Ok(Format::Esm),
        Some("cjs" | "cts") => return Ok(Format::CommonJs),
        Some("json") => return Ok(Format::Json),
        Some("node") => return Ok(Format::Addon),
        _ => {}
    }
    let pkg = scope(ctx, p.parent().unwrap_or(Path::new("")))?;
    let is_module = pkg.is_some_and(|p| p.ty.as_deref() == Some("module"));
    let may_set_exports = mentions(src, &["module.exports", "exports.", "exports["]) && !exports_early(src);
    if is_module && !may_set_exports {
        return Ok(Format::Esm);
    }
    if !(is_module || mentions(src, &["import", "export", "await"])) || is_commonjs(ctx, src, path) {
        return Ok(Format::CommonJs);
    }
    let program = ctx.parse_only(&without_shebang(src), true).ok();
    let Some(info) = program.as_ref().and_then(|p| p.module.as_ref()) else {
        return Ok(if is_module { Format::Esm } else { Format::CommonJs });
    };
    let exports = !(info.local_exports.is_empty() && info.indirect_exports.is_empty() && info.star_exports.is_empty());
    // Others import a mixed file after it ran, so it cannot wait. Pages have a loader of their own,
    // but not their preload scripts.
    let mixed = may_set_exports && !exports && !program.is_some_and(|p| p.has_top_level_await);
    let in_page = !preload && modules(ctx).conditions.borrow().iter().any(|c| c == "browser");
    Ok(if mixed && !in_page { Format::Mixed } else { Format::Esm })
}
/// Whether source is an ES module, but not CommonJS.
pub fn only_esm(ctx: &mut Context, src: &[u8], name: &str) -> bool {
    mentions(src, &["import", "export", "await"]) && !is_commonjs(ctx, src, name) && ctx.parse_only(src, true).is_ok()
}
fn is_commonjs(ctx: &mut Context, src: &[u8], name: &str) -> bool {
    let f = compile(ctx, src, name).ok();
    let found = f.is_some();
    *modules(ctx).checked.borrow_mut() = f.map(|f| (name.into(), src.into(), f));
    found
}
/// Whether a word occurs anywhere, also in comments.
fn mentions(src: &[u8], words: &[&str]) -> bool {
    words.iter().any(|w| src.windows(w.len()).any(|x| x == w.as_bytes()))
}
/// Whether a line starts with `export`: saves parsing large files again.
fn exports_early(src: &[u8]) -> bool {
    src.split(|c| *c == b'\n').any(|l| l.starts_with(b"export ") || l.starts_with(b"export{"))
}

/// After the path of an ES module: the module with its CommonJS variables.
const SCOPE: &str = "?commonjs-scope";
/// After the path of a [`Format::Mixed`] file: the ES module in it, without `module.exports`.
const MIXED: &str = "?commonjs";
/// Makes the variables of CommonJS for an ES module.
fn commonjs_scope(ctx: &mut Context, path: &str, preload: bool, is_main: bool) -> JsResult<Value> {
    let create = builtin::require_member(ctx, "module", "_scope")?;
    ctx.call(&create, &Value::Undefined, &[path.into(), preload.into(), is_main.into()])
}

/// Compiles CommonJS source to its wrapper function.
fn compile(ctx: &mut Context, src: &[u8], name: &str) -> JsResult<Object> {
    if let Some((_, _, f)) = modules(ctx).checked.borrow_mut().take_if(|c| c.0 == name && c.1 == src) {
        return Ok(f);
    }
    ctx.compile_function(&PARAMS, &without_shebang(src), name)
}
const PARAMS: [&str; 5] = ["exports", "require", "module", "__filename", "__dirname"];
/// Like [`compile`], inside a function with more parameters, which returns the wrapper.
fn compile_scoped(ctx: &mut Context, src: &[u8], name: &str, scope: &[String]) -> JsResult<Object> {
    let mut code = format!("return (function ({}) {{", PARAMS.join(", ")).into_bytes();
    code.extend(without_shebang(src));
    code.extend(b"\n})");
    let scope: Vec<&str> = scope.iter().map(String::as_str).collect();
    ctx.compile_function(&scope, &code, name)
}
/// Turns a `#!` line into a comment.
pub fn without_shebang(src: &[u8]) -> Vec<u8> {
    let mut src = src.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(src).to_vec();
    if src.starts_with(b"#!") {
        src[..2].copy_from_slice(b"//");
    }
    src
}

/// The loader for `import`. Install with [`install`].
#[derive(Clone, Copy)]
pub struct Loader {
    /// For the preload scripts of a window: modules get Node's globals, which the window lacks.
    pub preload: bool,
}
impl ModuleLoader for Loader {
    fn resolve(&self, ctx: &mut Context, specifier: &JsStr, referrer: &str) -> JsResult<String> {
        let specifier = specifier.to_string();
        if specifier.ends_with(SCOPE) {
            return Ok(specifier);
        }
        let name = resolve(ctx, &specifier, &referrer_path(referrer), Kind::Import)?;
        let mocks = modules(ctx).mocks.borrow().clone();
        if let Some((resolve, _)) = mocks {
            let mock = ctx.call(&resolve, &Value::Undefined, &[name.as_str().into()])?;
            if !mock.is_nullish() {
                return string_arg(ctx, &mock);
            }
        }
        Ok(name)
    }
    fn load(&self, ctx: &mut Context, name: &str, attributes: &[(JsStr, JsStr)]) -> JsResult<ModuleSource> {
        if name.starts_with("mock:") {
            let mocks = modules(ctx).mocks.borrow().clone();
            let load = mocks.expect("only its hook gives such names").1;
            let exports = ctx.call(&load, &Value::Undefined, &[name.into()])?;
            return Ok(ModuleSource::Synthetic(named_exports(ctx, &exports)?));
        }
        if let Some(b) = name.strip_prefix("node:") {
            let exports = builtin::require(ctx, b)?;
            return synthetic(ctx, exports);
        }
        if name.starts_with("data:") {
            return data_module(ctx, name);
        }
        if let Some(path) = name.strip_suffix(SCOPE) {
            let scope = commonjs_scope(ctx, path, self.preload, false)?;
            return Ok(ModuleSource::Synthetic(named_exports(ctx, &scope)?));
        }
        let path = name.split(['?', '#']).next().unwrap_or(name);
        let src = read_source(ctx, path)?;
        let ty = attributes.first().map(|a| a.1.to_string());
        if ty.as_deref() == Some("json") {
            return Ok(ModuleSource::Json(src));
        }
        if ty.as_deref() == Some("text") {
            return Ok(ModuleSource::Text(src));
        }
        match format(ctx, path, &src, self.preload)? {
            Format::Esm => Ok(ModuleSource::Js(without_shebang(&src))),
            Format::Mixed if name.ends_with(MIXED) => Ok(ModuleSource::Js(without_shebang(&src))),
            Format::Json => Ok(ModuleSource::Json(src)),
            // Runs the module now, so that its exports are known when linking.
            Format::CommonJs | Format::Mixed | Format::Addon => {
                let load = builtin::require_member(ctx, "module", if self.preload { "_loadPrivate" } else { "_loadFile" })?;
                let exports = ctx.call(&load, &Value::Undefined, &[path.into()])?;
                synthetic(ctx, exports)
            }
        }
    }
    fn ambient_imports(&self, name: &str, src: &[u8]) -> Vec<(String, &'static [&'static str])> {
        let mut list: Vec<(String, &'static [&'static str])> = Vec::new();
        if self.preload {
            list.push(("newww/node-globals".into(), &["process", "Buffer", "global"]));
        }
        if Path::new(name).is_absolute() && mentions(src, &PARAMS) {
            list.push((name.split(['?', '#']).next().unwrap_or(name).to_owned() + SCOPE, &PARAMS));
        }
        list
    }
    fn meta(&self, ctx: &mut Context, name: &str, meta: &Object) -> JsResult<()> {
        let path = name.split(['?', '#']).next().unwrap_or(name);
        if Path::new(path).is_absolute() {
            ctx.def(meta, "dirname", text(Path::new(path).parent().unwrap_or(Path::new("/"))), ALL);
            ctx.def(meta, "filename", path, ALL);
            ctx.def(meta, "url", path_to_file_url(path) + name[path.len()..].trim_end_matches(MIXED), ALL);
        } else {
            ctx.def(meta, "url", name, ALL);
        }
        let own = name.to_string();
        let resolve = ctx.new_closure("resolve", 1, move |ctx, _, args| {
            let spec = string_arg(ctx, args.at(0))?;
            let r = resolve(ctx, &spec, &own, Kind::Import)?;
            Ok(if Path::new(&r).is_absolute() { path_to_file_url(&r) } else { r }.into())
        });
        ctx.def(meta, "resolve", resolve, ALL);
        Ok(())
    }
}
/// Code from `eval` and the like imports relative to the working directory.
fn referrer_path(referrer: &str) -> String {
    if let Some(p) = file_url_to_path(referrer) {
        return p;
    }
    if Path::new(referrer).is_absolute() {
        return referrer.into();
    }
    text(&std::env::current_dir().unwrap_or_default().join("[eval]"))
}

/// Module whose default export is a CommonJS module's exports, with its properties as names.
fn synthetic(ctx: &mut Context, exports: Value) -> JsResult<ModuleSource> {
    let mut list = named_exports(ctx, &exports)?;
    list.retain(|(name, _)| !name.eq_str("default"));
    list.push((JsStr::from("default"), exports.clone()));
    list.push((JsStr::from("module.exports"), exports));
    Ok(ModuleSource::Synthetic(list))
}
fn named_exports(ctx: &mut Context, exports: &Value) -> JsResult<Vec<(JsStr, Value)>> {
    let mut list = Vec::new();
    if let Value::Object(o) = exports {
        for k in ctx.enumerable_keys(o)? {
            list.push((k.to_js_str(), ctx.get(o, &k)?));
        }
    }
    Ok(list)
}
fn data_module(ctx: &mut Context, url: &str) -> JsResult<ModuleSource> {
    let (head, body) = url[5..].split_once(',').unwrap_or((url, ""));
    let mut src = percent_decode(body.as_bytes());
    if head.ends_with(";base64") {
        src = crate::encoding::base64_decode(&src);
    }
    match head.split(';').next() {
        Some("text/javascript" | "application/javascript") => Ok(ModuleSource::Js(src)),
        Some("application/json") => Ok(ModuleSource::Json(src)),
        t => Err(coded_error(ctx, "ERR_UNKNOWN_MODULE_FORMAT", &format!("Unknown module format: {}", t.unwrap_or("")))),
    }
}

/// The module loader, for use inside another one.
pub fn loader() -> Rc<dyn ModuleLoader> {
    Rc::new(Loader { preload: false })
}
/// Makes `import` work in this context. Also used by `require`.
pub fn install(ctx: &mut Context) {
    ctx.loader = Some(loader());
}

/// Imports a module for `require`. Runs microtasks to find out how it went; fails when the
/// module waits for anything else, that is, uses top-level await.
///
/// In a page, another loader goes by URLs. The modules of a preload script are none of the
/// page's: they have paths for names, by which that loader knows them.
fn import_sync(ctx: &mut Context, path: &str, preload: bool, mixed: bool) -> JsResult<Object> {
    use nw_js::promise::PromiseState;
    let mut name = if preload { path.to_owned() } else { path_to_file_url(path) };
    if mixed {
        name += MIXED;
    }
    let p = ctx.import_module(&name, &name)?;
    // The outcome is reported here, so a rejection counts as handled.
    ctx.promise_then(&p, None, None);
    ctx.run_jobs()?;
    match ctx.promise_state(&p) {
        Some((PromiseState::Rejected, e)) => Err(e),
        Some((PromiseState::Fulfilled, Value::Object(ns))) => Ok(ns),
        _ => {
            let msg = "require() cannot be used on an ESM graph with top-level await. Use import() instead.";
            Err(coded_error(ctx, "ERR_REQUIRE_ASYNC_MODULE", msg))
        }
    }
}

/// Runs a file as the main module. Errors before the first `await` are returned.
pub fn run_main(ctx: &mut Context, file: &str) -> JsResult<()> {
    let cwd = std::env::current_dir().unwrap_or_default();
    let mut spec = file.to_string();
    if !Path::new(file).is_absolute() && !file.starts_with('.') {
        spec.insert_str(0, "./");
    }
    let path = resolve(ctx, &spec, &text(&cwd.join("[main]")), Kind::Require).map_err(|_| {
        coded_error(ctx, "MODULE_NOT_FOUND", &format!("Cannot find module '{}'", text(&normalize(&cwd.join(file)))))
    })?;
    let src = read_source(ctx, &path)?;
    let format = format(ctx, &path, &src, false)?;
    if matches!(format, Format::Esm | Format::Mixed) {
        if mentions(&src, &PARAMS) {
            commonjs_scope(ctx, &path, false, true)?;
        }
        let name = if format == Format::Mixed { path + MIXED } else { path };
        let p = ctx.import_module(&name, &name)?;
        // Without a reaction, a failure would count as an unhandled rejection of `p`, which
        // is what we want: it is reported as uncaught.
        drop(p);
        return Ok(());
    }
    let run = builtin::require_member(ctx, "module", "_loadFile")?;
    ctx.call(&run, &Value::Undefined, &[path.into(), true.into()]).map(drop)
}

pub(crate) fn native(ctx: &mut Context) -> JsResult<Object> {
    Ok(functions(ctx, &[
        // (specifier, parent file, kind)
        ("resolve", 3, |ctx, _, args| {
            let (spec, parent) = (string_arg(ctx, args.at(0))?, string_arg(ctx, args.at(1))?);
            let kind = if args.at(2).truthy() { Kind::Import } else { Kind::Require };
            resolve(ctx, &spec, &parent, kind).map(Into::into)
        }),
        ("hasTypeScript", 0, |_, _, _| Ok(TRANSPILER.get().is_some().into())),
        // (source, file name, names in an outer scope)
        ("compile", 3, |ctx, _, args| {
            let (src, name) = (ctx.to_string(args.at(0))?.to_wtf8(), string_arg(ctx, args.at(1))?);
            if args.at(2).is_nullish() {
                return compile(ctx, &src, &name).map(Into::into);
            }
            let mut scope = Vec::new();
            for n in ctx.list_from_array_like(args.at(2))? {
                scope.push(string_arg(ctx, &n)?);
            }
            compile_scoped(ctx, &src, &name, &scope).map(Into::into)
        }),
        // What a script is: (file, source, for a preload script)
        ("format", 3, |ctx, _, args| {
            let (path, src) = (string_arg(ctx, args.at(0))?, ctx.to_string(args.at(1))?.to_wtf8());
            Ok(match format(ctx, &path, &src, args.at(2).truthy())? {
                Format::Esm => "module",
                Format::Mixed => "mixed",
                _ => "commonjs",
            }
            .into())
        }),
        ("setMocks", 2, |ctx, _, args| {
            let hooks = (args.at(0).clone(), args.at(1).clone());
            *modules(ctx).mocks.borrow_mut() = Some(hooks);
            Ok(Value::Undefined)
        }),
        // (file, for a preload script, mixed with CommonJS)
        ("importSync", 3, |ctx, _, args| {
            let path = string_arg(ctx, args.at(0))?;
            import_sync(ctx, &path, args.at(1).truthy(), args.at(2).truthy()).map(Into::into)
        }),
        ("isBuiltin", 1, |ctx, _, args| {
            let name = string_arg(ctx, args.at(0))?;
            Ok(builtin::is_builtin(ctx, &name).into())
        }),
        ("builtins", 0, |ctx, _, _| {
            let l = builtin::names(ctx).into_iter().map(Value::from).collect();
            Ok(ctx.new_array(l).into())
        }),
        // Any built-in, by its public name.
        ("requireBuiltin", 1, |ctx, _, args| {
            let name = string_arg(ctx, args.at(0))?;
            builtin::require(ctx, name.strip_prefix("node:").unwrap_or(&name))
        }),
        ("readFile", 1, |ctx, _, args| {
            let path = string_arg(ctx, args.at(0))?;
            let b = read_source(ctx, &path)?;
            Ok(crate::encoding::utf8_to_js(b.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&b)).into())
        }),
        ("nodeEnv", 0, |ctx, _, _| Ok(node_env(ctx).into())),
        ("cwd", 0, |_, _, _| Ok(text(&std::env::current_dir().unwrap_or_default()).into())),
    ]))
}
