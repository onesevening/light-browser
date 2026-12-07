use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=app.manifest");
    let object = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo output directory"))
        .join("app-resources.o");
    let status = Command::new("windres")
        .args(["--input", "app.rc", "--output-format=coff", "--output"])
        .arg(&object)
        .status()
        .expect("MinGW windres is required to embed Windows visual styles");
    assert!(status.success(), "windres failed to compile app.rc");
    println!("cargo:rustc-link-arg-bin=light-browser={}", object.display());
}
