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
    let resources = out.join("resources/app");
    // Only ever replace a folder that this command made.
    if out.exists() {
        if !resources.join("package.json").exists() {
            return Err(io::Error::other(format!("'{}' exists and is not a packaged app", out.display())));
        }
        fs::remove_dir_all(&out)?;
    }
    fs::create_dir_all(&resources)?;
    fs::copy(std::env::current_exe()?, out.join(format!("{name}{}", std::env::consts::EXE_SUFFIX)))?;
    copy(&app, &resources, &out)?;
    if cfg!(target_os = "linux") {
        let entry = format!("[Desktop Entry]\nType=Application\nName={name}\nExec={name}\nTerminal=false\n");
        fs::write(out.join(format!("{name}.desktop")), entry)?;
    }
    Ok(out)
}

fn copy(from: &Path, to: &Path, skip: &Path) -> io::Result<()> {
    for e in fs::read_dir(from)? {
        let e = e?;
        let (path, name) = (e.path(), e.file_name());
        let hidden = name.to_string_lossy().starts_with('.');
        if hidden || name == "dist" || path == skip {
            continue;
        }
        let target = to.join(&name);
        // Follows links, so the result does not depend on this machine.
        if fs::metadata(&path)?.is_dir() {
            fs::create_dir(&target)?;
            copy(&path, &target, skip)?;
        } else {
            fs::copy(&path, &target)?;
        }
    }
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
