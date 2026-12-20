use std::env;
use std::path::PathBuf;
use std::process::Command;

fn clang_target(rust_target: &str) -> &'static str {
    match rust_target {
        "aarch64-linux-android" => "aarch64-linux-android21",
        "armv7-linux-androideabi" => "armv7a-linux-androideabi21",
        "x86_64-linux-android" => "x86_64-linux-android21",
        "i686-linux-android" => "i686-linux-android21",
        "x86_64-unknown-linux-gnu" => "x86_64-linux-gnu",
        other => panic!("unsupported target: {other}"),
    }
}

fn main() {
    println!("cargo:rerun-if-changed=c/runtime.c");
    let target = env::var("TARGET").expect("TARGET not set");
    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    let obj = out.join("runtime.o");
    let cc = env::var("CC").unwrap_or_else(|_| "clang".to_string());

    let mut cmd = Command::new(&cc);
    cmd.arg(format!("--target={}", clang_target(&target)))
        .args([
            "-O2",
            "-std=c11",
            "-ffreestanding",
            "-fno-builtin",
            "-fno-stack-protector",
            "-fno-asynchronous-unwind-tables",
            "-fno-unwind-tables",
            "-fomit-frame-pointer",
            "-fPIC",
            "-fvisibility=hidden",
            "-c",
            "c/runtime.c",
            "-o",
        ])
        .arg(&obj);

    let status = cmd.status().unwrap_or_else(|e| {
        panic!("failed to run C compiler `{cc}`: {e}");
    });
    assert!(status.success(), "failed to compile c/runtime.c");

    println!("cargo:rustc-link-arg={}", obj.display());
}
