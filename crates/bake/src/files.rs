use std::path::{Path, PathBuf};

pub use bake::basename;

/// Every file under `dir`, sorted.
pub fn walk(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    fn go(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
        for e in std::fs::read_dir(dir)? {
            let p = e?.path();
            if p.is_dir() {
                go(&p, out)?;
            } else {
                out.push(p);
            }
        }
        Ok(())
    }
    let mut v = Vec::new();
    go(dir, &mut v)?;
    v.sort();
    Ok(v)
}

/// Read every file under `dir` whose extension is in `exts` (lowercase), as bake source files.
pub fn read_all(dir: &Path, exts: &[&str]) -> Result<Vec<bake::SourceFile>, String> {
    walk(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .into_iter()
        .filter(|f| f.extension().is_some_and(|e| exts.contains(&e.to_string_lossy().to_lowercase().as_str())))
        .map(|f| std::fs::read(&f).map(|d| (f.display().to_string(), d)).map_err(|e| format!("{}: {e}", f.display())))
        .collect()
}
