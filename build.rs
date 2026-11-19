// The `bergamot` feature: the translation engine, built by bergamot.sh (once) and linked in.
fn bergamot(macos: bool) {
    let dir = env!("CARGO_MANIFEST_DIR");
    for f in ["bergamot.sh", "src/bergamot.cpp"] {
        println!("cargo:rerun-if-changed={f}");
    }
    let built = std::process::Command::new(format!("{dir}/bergamot.sh")).status();
    assert!(built.is_ok_and(|s| s.success()), "bergamot.sh failed");
    println!("cargo:rustc-link-search=native={dir}/target/bergamot");
    println!("cargo:rustc-link-lib=static=bergamot");
    let libs: &[&str] = if macos {
        &["c++", "iconv", "framework=Accelerate"]
    } else {
        &["stdc++"]
    };
    for lib in libs {
        println!("cargo:rustc-link-lib={lib}");
    }
}

// macOS: embed Info.plist in the binary so TCC can prompt an unbundled executable for
// location, camera and microphone access (the usage strings live there).
fn main() {
    println!("cargo:rerun-if-changed=Info.plist");
    let macos = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos");
    if std::env::var_os("CARGO_FEATURE_BERGAMOT").is_some() {
        bergamot(macos);
    }
    if macos {
        println!(
            "cargo:rustc-link-arg=-Wl,-sectcreate,__TEXT,__info_plist,{}/Info.plist",
            env!("CARGO_MANIFEST_DIR")
        );
    }
}
