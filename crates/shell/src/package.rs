//! `newww package`: a folder with the executable and the app, as Electron lays it out.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub fn package(args: &[String]) -> i32 {
    let Some(app) = args.first() else {
        eprintln!("usage: newww package <app> [output folder]");
        return 2;
    };
    match build(Path::new(app), args.get(1).map_or("dist", String::as_str)) {
        Ok(out) => {
            println!("{} ({:.1} MB)", out.display(), size(&out).unwrap_or(0) as f64 / 1e6);
            0
        }
        Err(e) => {
            eprintln!("newww: {e}");
            1
        }
    }
}

fn build(app: &Path, dist: &str) -> io::Result<PathBuf> {
    let app = app.canonicalize()?;
    if !app.join("package.json").exists() {
        return Err(io::Error::other(format!("'{}' has no package.json", app.display())));
    }
    let name = app.file_name().map_or("app".into(), |n| n.to_string_lossy().into_owned());
    fs::create_dir_all(dist)?;
    let out = Path::new(dist).canonicalize()?.join(&name);
    if app.starts_with(&out) || out.is_symlink() {
        return Err(io::Error::other(format!("unsafe package destination '{}'", out.display())));
    }
    // Only ever replace a folder that this command made, and only after copying succeeds.
    if out.exists() && !out.join("resources/app/package.json").is_file() {
        return Err(io::Error::other(format!("'{}' exists and is not a packaged app", out.display())));
    }
    let stage = out.with_file_name(format!(".newww-package-{}", std::process::id()));
    fs::create_dir(&stage)?;
    let result = (|| {
        let resources = stage.join("resources/app");
        fs::create_dir_all(&resources)?;
        copy(&app, &resources, &out, &mut Vec::new())?;
        fs::copy(std::env::current_exe()?, stage.join(format!("{name}{}", std::env::consts::EXE_SUFFIX)))?;
        if cfg!(target_os = "linux") {
            let entry = format!("[Desktop Entry]\nType=Application\nName={name}\nExec={name}\nTerminal=false\n");
            fs::write(stage.join(format!("{name}.desktop")), entry)?;
        }
        if out.exists() {
            fs::remove_dir_all(&out)?;
        }
        fs::rename(&stage, &out)
    })();
    if let Err(e) = result {
        let _ = fs::remove_dir_all(&stage);
        return Err(e);
    }
    Ok(out)
}

fn copy(from: &Path, to: &Path, skip: &Path, parents: &mut Vec<PathBuf>) -> io::Result<()> {
    parents.push(from.to_owned());
    for e in fs::read_dir(from)? {
        let e = e?;
        let (path, name) = (e.path(), e.file_name());
        let hidden = name.to_string_lossy().starts_with('.');
        if hidden || path == skip {
            continue;
        }
        let target = to.join(&name);
        // Materialize links only within the app, never into the output or back up the tree.
        let path = if e.file_type()?.is_symlink() {
            let real = path.canonicalize()?;
            if !real.starts_with(&parents[0]) || real.starts_with(skip) || target.starts_with(&real) || parents.contains(&real) {
                return Err(io::Error::other(format!("unsafe package link '{}'", path.display())));
            }
            real
        } else {
            path
        };
        let kind = fs::metadata(&path)?;
        if kind.is_dir() {
            fs::create_dir(&target)?;
            copy(&path, &target, skip, parents)?;
        } else if kind.is_file() {
            fs::copy(&path, &target)?;
        } else {
            return Err(io::Error::other(format!("cannot package '{}'", path.display())));
        }
    }
    parents.pop();
    Ok(())
}

fn size(p: &Path) -> io::Result<u64> {
    let m = fs::symlink_metadata(p)?;
    if !m.is_dir() {
        return Ok(m.len());
    }
    let mut n = 0;
    for e in fs::read_dir(p)? {
        n += size(&e?.path())?;
    }
    Ok(n)
}

#[cfg(all(test, unix))]
#[test]
fn package_files() -> io::Result<()> {
    use std::os::unix::fs::symlink;
    let root = std::env::temp_dir().join(format!("newww-package-{}", std::process::id()));
    fs::create_dir(&root)?;
    let app = root.join("app");
    let dist = app.join("dist");
    fs::create_dir_all(&dist)?;
    let source = "node_modules/lib/dist/main.js";
    fs::create_dir_all(app.join("node_modules/lib/dist"))?;
    fs::write(app.join("package.json"), r#"{"main":"dist/main.js"}"#)?;
    fs::write(app.join(source), "export default 1")?;
    fs::write(app.join("dist/main.js"), "import 'lib'")?;
    symlink(source, app.join("link.js"))?;
    let package = || build(&app, dist.to_str().unwrap());
    let output = package()?.join("resources/app");
    assert_eq!(fs::read(output.join("link.js"))?, fs::read(output.join(source))?);
    assert!(output.join("dist/main.js").is_file());
    package()?;
    assert!(!output.join("dist/app").exists());
    for dest in ["..", "."] {
        symlink(dest, app.join("bad"))?;
        let error = package().unwrap_err();
        assert!(error.to_string().contains("unsafe package link"), "{error}");
        assert!(output.join(source).is_file());
        fs::remove_file(app.join("bad"))?;
    }
    fs::remove_dir_all(root)
}
