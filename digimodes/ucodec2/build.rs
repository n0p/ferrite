//! Builds the trimmed Codec 2 1.2.0 C sources (third_party/codec2) for the
//! crate's target and reports the target's `sizeof(struct CODEC2)` to Rust.
//!
//! Target: arm-none-eabi-gcc for thumbv7em-none-eabihf (the radio); the host
//! gcc otherwise (tests).  No `cc` build dependency.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

const SOURCES: &[&str] = &[
    "codec2.c",
    "codec2_fft.c",
    "kiss_fft.c",
    "kiss_fftr.c",
    "lpc.c",
    "nlp.c",
    "postfilter.c",
    "sine.c",
    "quantise.c",
    "lsp.c",
    "interp.c",
    "phase.c",
    "pack.c",
    "dump.c",
    "codebookd.c",
];

fn run(program: &str, args: &[String]) -> String {
    let out = Command::new(program)
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("failed to run {program}: {e}"));
    if !out.status.success() {
        panic!(
            "{program} failed:\n{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let src = manifest.join("../../third_party/codec2/src");
    let target = env::var("TARGET").unwrap();
    let arm = target.starts_with("thumbv7em-none-eabihf");

    let (cc, ar, nm) = if arm {
        ("arm-none-eabi-gcc", "arm-none-eabi-ar", "arm-none-eabi-nm")
    } else {
        ("gcc", "ar", "nm")
    };

    let mut flags: Vec<String> = Vec::new();
    if arm {
        for f in [
            "-mcpu=cortex-m4",
            "-mthumb",
            "-mfpu=fpv4-sp-d16",
            "-mfloat-abi=hard",
            "-Os",
            "-ffunction-sections",
            "-fdata-sections",
            "-fno-common",
            "-fno-strict-aliasing",
            "-fstack-usage",
            "-DNDEBUG",
            "-D__EMBEDDED__",
            "-DCODEC2_MODE_EN_DEFAULT=0",
            "-DCODEC2_MODE_3200_EN=1",
            "-fsingle-precision-constant",
            "-fno-math-errno",
        ] {
            flags.push(f.to_string());
        }
    } else {
        // Host tests: same C, but no -fsingle-precision-constant so the
        // decoder arithmetic matches the stock host reference vector.
        for f in [
            "-O2",
            "-fPIC",
            "-ffunction-sections",
            "-fdata-sections",
            "-fno-common",
            "-fno-strict-aliasing",
            "-DNDEBUG",
            "-D__EMBEDDED__",
            "-DCODEC2_MODE_EN_DEFAULT=0",
            "-DCODEC2_MODE_3200_EN=1",
            "-fno-math-errno",
        ] {
            flags.push(f.to_string());
        }
    }
    flags.push(format!("-I{}", src.display()));

    let mut objects = Vec::new();
    for s in SOURCES {
        let obj = out.join(format!("{}.o", s.trim_end_matches(".c")));
        let mut args = flags.clone();
        args.push("-c".into());
        args.push(src.join(s).to_string_lossy().into_owned());
        args.push("-o".into());
        args.push(obj.to_string_lossy().into_owned());
        run(cc, &args);
        objects.push(obj);
    }

    let lib = out.join("libucodec2.a");
    let mut args: Vec<String> = vec!["crs".into(), lib.to_string_lossy().into_owned()];
    args.extend(objects.iter().map(|p| p.to_string_lossy().into_owned()));
    run(ar, &args);

    // sizeof(struct CODEC2) for this target, parsed from an object symbol size
    // (we can't run a thumb probe here).
    let probe_c = out.join("ucodec2_probe.c");
    fs::write(
        &probe_c,
        "#include \"codec2_internal.h\"\nchar ucodec2_state_probe[sizeof(struct CODEC2)];\n",
    )
    .unwrap();
    let probe_o = out.join("ucodec2_probe.o");
    let mut args = flags.clone();
    args.push("-c".into());
    args.push(probe_c.to_string_lossy().into_owned());
    args.push("-o".into());
    args.push(probe_o.to_string_lossy().into_owned());
    run(cc, &args);
    let syms = run(
        nm,
        &[
            "-S".into(),
            "--defined-only".into(),
            probe_o.to_string_lossy().into_owned(),
        ],
    );
    let size = syms
        .lines()
        .find(|l| l.ends_with(" ucodec2_state_probe"))
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|h| usize::from_str_radix(h, 16).ok())
        .unwrap_or_else(|| panic!("could not read sizeof(struct CODEC2) from:\n{syms}"));
    fs::write(
        out.join("state_size.rs"),
        format!("pub const STATE_BYTES: usize = {size};\n"),
    )
    .unwrap();

    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=ucodec2");
    if !arm {
        println!("cargo:rustc-link-lib=m");
        // Drop the unused mode functions (and their codebook references) when
        // the host linker links the archive; -ffunction-sections above.
        println!("cargo:rustc-link-arg=-Wl,--gc-sections");
    }
    println!("cargo:rerun-if-changed={}", src.display());
    println!("cargo:rerun-if-changed=build.rs");
}
