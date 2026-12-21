use std::{env, path::PathBuf, process::Command};
fn main() {
    println!("cargo:rerun-if-changed=data/branding.gresource.xml");
    println!("cargo:rerun-if-changed=data/branding");
    let resources = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("branding.gresource");
    assert!(
        Command::new("glib-compile-resources")
            .args(["--sourcedir=data", "--target"])
            .arg(resources)
            .arg("data/branding.gresource.xml")
            .status()
            .expect("glib-compile-resources is required with the GLib development tools")
            .success()
    );
    println!("cargo:rerun-if-changed=data/explorer.blp");
    println!("cargo:rerun-if-changed=migrations");
    println!("cargo:rerun-if-env-changed=BLUEPRINT_COMPILER");
    let compiler = env::var_os("BLUEPRINT_COMPILER").unwrap_or_else(|| "blueprint-compiler".into());
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("explorer.ui");
    assert!(
        Command::new(compiler)
            .args(["compile", "--output"])
            .arg(output)
            .arg("data/explorer.blp")
            .status()
            .expect("Install blueprint-compiler or set BLUEPRINT_COMPILER")
            .success()
    );
}
