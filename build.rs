use std::env;

fn main() {
    let manifest_dir = env::var("CARGO_MANIFEST_DIR").unwrap();
    let mimalloc_dir = format!("{}/mimalloc", manifest_dir);

    let mut build = cc::Build::new();

    build
        .include(format!("{}/include", mimalloc_dir))
        .file(format!("{}/src/static.c", mimalloc_dir))
        // Static library, no malloc override
        .define("MI_STATIC_LIB", None)
        .define("_DEFAULT_SOURCE", None);

    // Debug vs release
    let profile = env::var("PROFILE").unwrap();
    if profile == "debug" {
        build.define("MI_DEBUG", Some("2"));
    }

    // Platform-specific flags
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap();
    if target_os == "linux" || target_os == "macos" || target_os == "freebsd" {
        build.flag_if_supported("-ftls-model=initial-exec");
        build.flag_if_supported("-fvisibility=hidden");
        build.flag_if_supported("-Wno-unknown-pragmas");
    }

    build.opt_level(2);
    build.compile("mimalloc");

    // Link system libraries
    if target_os == "linux" || target_os == "freebsd" {
        println!("cargo:rustc-link-lib=pthread");
        println!("cargo:rustc-link-lib=atomic");
    }

    println!("cargo:rerun-if-changed=mimalloc/src/static.c");
    println!("cargo:rerun-if-changed=mimalloc/include/mimalloc.h");
}
