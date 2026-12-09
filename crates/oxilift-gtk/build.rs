use std::{env, fs, io, path::PathBuf, process::Command};

fn main() -> io::Result<()> {
    let po = PathBuf::from("../../po");
    let out = PathBuf::from(env::var_os("OUT_DIR").ok_or(io::Error::other("missing OUT_DIR"))?);
    println!("cargo::rerun-if-changed=../../po/LINGUAS");
    let mut catalogs = String::from("&[\n");
    for language in fs::read_to_string(po.join("LINGUAS"))?.split_whitespace() {
        let source = po.join(format!("{language}.po"));
        println!("cargo::rerun-if-changed={}", source.display());
        let target = out.join(format!("{language}.mo"));
        let status = Command::new("msgfmt")
            .arg("--check")
            .arg("-o")
            .arg(&target)
            .arg(&source)
            .status()?;
        if !status.success() {
            return Err(io::Error::other(format!(
                "msgfmt failed for {}",
                source.display()
            )));
        }
        catalogs.push_str(&format!("({language:?}, include_bytes!({target:?})),\n"));
    }
    catalogs.push(']');
    fs::write(out.join("catalogs.rs"), catalogs)
}
