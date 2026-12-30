use std::{env, path::PathBuf, process::Command};

fn resources() {
    println!("cargo:rerun-if-changed=native/vectra.ico");
    println!("cargo:rerun-if-changed=native/vectra.rc");
    println!("cargo:rerun-if-changed=native/vectra.manifest");
    let target = env::var("CARGO_CFG_TARGET_ARCH").expect("Cargo target architecture");
    let sdk = find_msvc_tools::find_windows_sdk(&target).expect("Windows SDK");
    let rc = sdk
        .path()
        .map(|p| p.join("rc.exe"))
        .find(|p| p.is_file())
        .expect("Instale o compilador de recursos do Windows SDK x64");
    let res = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo output")).join("vectra.res");
    let version = env!("CARGO_PKG_VERSION");
    let status = Command::new(rc)
        .current_dir("native")
        .env(
            "INCLUDE",
            env::join_paths(sdk.include()).expect("Windows SDK headers"),
        )
        .args([
            "/nologo",
            "/d",
            &format!("VH_VERSION={},0", version.replace('.', ",")),
            "/d",
            &format!(r#"VH_VERSION_STRING="{version}""#),
            "/fo",
        ])
        .arg(&res)
        .arg("vectra.rc")
        .status()
        .expect("Compilar recursos do VectraHorizon");
    assert!(status.success(), "Falha na criação dos recursos do Windows");
    println!("cargo:rustc-link-arg={}", res.display());
}

// Pack only the checked-in module. Building Vectra does not require a
// separate Wasm compiler, a runtime on disk or a per-tab byte conversion.
fn snapshot_script() {
    println!("cargo:rerun-if-changed=src/shields/classes.wasm");
    println!("cargo:rerun-if-changed=src/shields/snapshot.js");
    let script = include_str!("src/shields/snapshot.js");
    let module = include_bytes!("src/shields/classes.wasm");
    let marker = "[/*CLASS_BYTES*/]";
    assert_eq!(script.matches(marker).count(), 1);
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo output"));
    let packed = script.replace(marker, &format!("{module:?}"));
    assert!(!packed.contains('\0'));
    // WebView2 takes a UTF-16 PCWSTR. Generate a literal for windows::core::w!
    // so the scan borrows static bytes on every navigation.
    std::fs::write(out.join("snapshot.rs"), format!("w!({packed:?})"))
        .expect("embed class scanner");
}

fn main() {
    snapshot_script();
    resources();
    println!("cargo:rerun-if-changed=native/shell.cpp");
    for header in ["style", "appearance", "customize", "work", "frame"] {
        println!("cargo:rerun-if-changed=native/{header}.hpp");
    }
    println!("cargo:rustc-link-lib=comdlg32");
    println!("cargo:rustc-link-lib=windowscodecs");
    println!("cargo:rustc-link-lib=advapi32");
    println!("cargo:rerun-if-changed=native/paint.hpp");
    println!("cargo:rerun-if-changed=native/horizon.hpp");
    println!("cargo:rerun-if-changed=native/panels.hpp");
    println!("cargo:rerun-if-changed=native/menu.hpp");
    println!("cargo:rerun-if-changed=native/tabs.hpp");
    println!("cargo:rerun-if-changed=native/drop.hpp");
    println!("cargo:rerun-if-changed=native/snapshot.hpp");
    println!("cargo:rustc-link-lib=ole32");
    let mut build = cc::Build::new();
    if std::env::var_os("CARGO_FEATURE_DEV_MCP").is_some() {
        println!("cargo:rerun-if-changed=native/capture.hpp");
        println!("cargo:rustc-link-lib=avifil32");
        println!("cargo:rustc-link-lib=shell32");
        build.define("VH_DEV", None);
    }
    build
        .define(
            "VH_LABEL",
            format!("L\"v{}\"", env!("CARGO_PKG_VERSION")).as_str(),
        )
        .cpp(true)
        .file("native/shell.cpp")
        .std("c++20")
        .flag("/utf-8")
        .flag("/EHsc")
        .flag("/permissive-")
        .warnings(true)
        .warnings_into_errors(true)
        .compile("vh_shell");
    for lib in ["gdiplus", "gdi32", "user32", "comctl32", "dwmapi"] {
        println!("cargo:rustc-link-lib={lib}");
    }
}
