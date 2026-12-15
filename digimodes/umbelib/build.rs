//! Builds the trimmed mbelib 1.3.0 C sources (third_party/mbelib) for the
//! crate's target and reports `sizeof(umbelib_state)` to Rust.
//!
//! Target: arm-none-eabi-gcc for thumbv7em-none-eabihf (the radio); the host
//! gcc otherwise (tests).  On the host it also builds the untouched spike
//! mbelib (tests/reference) with ref_mbe_* symbols as the equivalence oracle.
//! No `cc` build dependency.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const SOURCES: &[&str] = &["mbelib.c", "ambe3600x2450.c", "umbelib.c"];

const REF_PREFIXES: &[&str] = &[
    "mbe_printVersion",
    "mbe_moveMbeParms",
    "mbe_useLastMbeParms",
    "mbe_initMbeParms",
    "mbe_spectralAmpEnhance",
    "mbe_synthesizeSilencef",
    "mbe_synthesizeSilence",
    "mbe_synthesizeSpeechf",
    "mbe_synthesizeSpeech",
    "mbe_floattoshort",
    "mbe_dumpAmbe2450Data",
    "mbe_dumpAmbe3600x2450Frame",
    "mbe_eccAmbe3600x2450C0",
    "mbe_eccAmbe3600x2450Data",
    "mbe_decodeAmbe2450Parms",
    "mbe_demodulateAmbe3600x2450Data",
    "mbe_processAmbe2450Dataf",
    "mbe_processAmbe2450Data",
    "mbe_processAmbe3600x2450Framef",
    "mbe_processAmbe3600x2450Frame",
    // Const tables (C file-scope const has external linkage).
    "Ws",
    "Ws48k",
    "AmbeW0table",
    "AmbeLtable",
    "AmbeVuv",
    "AmbeLmprbl",
    "AmbeDg",
    "AmbePRBA24",
    "AmbePRBA58",
    "AmbeHOCb5",
    "AmbeHOCb6",
    "AmbeHOCb7",
    "AmbeHOCb8",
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

fn compile(
    cc: &str,
    flags: &[String],
    src: &Path,
    obj: &Path,
) {
    let mut args = flags.to_vec();
    args.push("-c".into());
    args.push(src.to_string_lossy().into_owned());
    args.push("-o".into());
    args.push(obj.to_string_lossy().into_owned());
    run(cc, &args);
}

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let src = manifest.join("third_party/mbelib");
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
            // Firmware DMR voice always synthesises at mbelib's default unvoiced quality (3): fixing it at
            // compile time lets GCC drop the generic u[64]/u2[64] branches, shrinking mbe_synthesizeSpeechf
            // from 4,360 B to 1,916 B and its stack from 1,704 B (the generic arrays).  The host build
            // leaves the argument runtime-selectable for the equivalence tests.
            "-DUMBELIB_UVQ=3",
            "-fsingle-precision-constant",
            "-fno-math-errno",
            // The firmware has no C libm: route every libm call to the
            // umbelib_* shims implemented in lib.rs with the Rust libm crate.
            // The names are prefixed so they do not collide with ucodec2's
            // C-ABI sinf/cosf/... shims in the same firmware.
            "-Dcosf=umbelib_cosf",
            "-Dsinf=umbelib_sinf",
            "-Dexpf=umbelib_expf",
            "-Dlogf=umbelib_logf",
            "-Dsqrtf=umbelib_sqrtf",
        ] {
            flags.push(f.to_string());
        }
    } else {
        // Host tests: no -fsingle-precision-constant and system libm, the
        // same flags for the optimised sources and the reference oracle.
        for f in [
            "-O2",
            "-fPIC",
            "-ffunction-sections",
            "-fdata-sections",
            "-fno-common",
            "-fno-strict-aliasing",
            "-DNDEBUG",
            "-fno-math-errno",
        ] {
            flags.push(f.to_string());
        }
    }
    flags.push(format!("-I{}", src.display()));

    let mut objects = Vec::new();
    for s in SOURCES {
        let obj = out.join(format!("umbelib_{}.o", s.trim_end_matches(".c")));
        compile(cc, &flags, &src.join(s), &obj);
        objects.push(obj);
    }
    let lib = out.join("libumbelib.a");
    let mut args: Vec<String> = vec!["crs".into(), lib.to_string_lossy().into_owned()];
    args.extend(objects.iter().map(|p| p.to_string_lossy().into_owned()));
    run(ar, &args);

    // sizeof(umbelib_state) for this target, parsed from an object symbol
    // size (we can't run a thumb probe here).
    let probe_c = out.join("umbelib_probe.c");
    fs::write(
        &probe_c,
        "#include \"umbelib.h\"\nchar umbelib_state_probe[sizeof(umbelib_state)];\n",
    )
    .unwrap();
    let probe_o = out.join("umbelib_probe.o");
    compile(cc, &flags, &probe_c, &probe_o);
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
        .find(|l| l.ends_with(" umbelib_state_probe"))
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|h| usize::from_str_radix(h, 16).ok())
        .unwrap_or_else(|| panic!("could not read sizeof(umbelib_state) from:\n{syms}"));
    fs::write(
        out.join("state_size.rs"),
        format!("pub const STATE_BYTES: usize = {size};\n"),
    )
    .unwrap();

    if !arm {
        // Untouched spike mbelib (v1.3.0 with the spike's local logf/expf/LCG
        // patches, synthesis unchanged) as the host equivalence oracle.
        let refdir = manifest.join("tests/reference");
        let mut rflags = flags.clone();
        rflags.push(format!("-I{}", refdir.display()));
        for name in REF_PREFIXES {
            rflags.push(format!("-D{name}=ref_{name}"));
        }
        let mut robjs = Vec::new();
        for s in ["mbelib.c", "ambe3600x2450.c", "ref.c"] {
            let obj = out.join(format!("umbelib_ref_{}.o", s.trim_end_matches(".c")));
            compile(cc, &rflags, &refdir.join(s), &obj);
            robjs.push(obj);
        }
        let rlib = out.join("libumbelib_ref.a");
        let mut args: Vec<String> =
            vec!["crs".into(), rlib.to_string_lossy().into_owned()];
        args.extend(robjs.iter().map(|p| p.to_string_lossy().into_owned()));
        run(ar, &args);
    }

    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=umbelib");
    if !arm {
        println!("cargo:rustc-link-lib=static=umbelib_ref");
        println!("cargo:rustc-link-lib=m");
        println!("cargo:rustc-link-arg=-Wl,--gc-sections");
    }
    println!("cargo:rerun-if-changed={}", src.display());
    println!("cargo:rerun-if-changed=build.rs");
}
