//! Builds the fixed-point AMBE+2 encoder C sources (third_party/ambe) for
//! the crate's target and reports `sizeof(ambe_encoder)` to Rust.
//!
//! Target: arm-none-eabi-gcc for thumbv7em-none-eabihf (the radio); the host
//! gcc otherwise (tests).  On the host it also builds the untouched
//! double-precision reference encoder (tests/reference) with ref_* symbols as
//! the equivalence oracle.  No `cc` build dependency.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const SOURCES: &[&str] = &[
    "ambe_frame.c",
    "ambe_parms.c",
    "ambe_enc.c",
    "ambe_tables.c",
    "uambe.c",
];

/// Externally visible symbols of the fixed-point encoder sources, renamed
/// uambe_* at compile time: the AMBE tables share their names with umbelib's
/// mbelib tables (Ws, AmbeHOCb5, ...), so both crates can link into the same
/// host test binary and the same firmware image.
const FIXED_SYMBOLS: &[&str] = &[
    "ambe_encode_frame",
    "ambe_decode_frame",
    "ambe_enc_init",
    "ambe_enc_init_dstar",
    "ambe_enc_frame",
    "ambe_unpack_b",
    "ambe_pack_b",
    "ambe_parms_init",
    "ambe_decode_parms",
    "ambe_dstar_encode_frame",
    "ambe_dstar_decode_frame",
    "ambe_dstar_pack_b",
    "ambe_dstar_decode_parms",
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
    "Ws",
    "AmbeCosQ12",
    "AmbeWsQ15",
    "AmbeSqrtWsQ15",
    "AmbePhaseDispQ32",
    "AmbeDgQ12",
    "AmbePRBA24Q12",
    "AmbePRBA58Q12",
    "AmbeHOCb5Q12",
    "AmbeHOCb6Q12",
    "AmbeHOCb7Q12",
    "AmbeHOCb8Q12",
    "DstarDgQ12",
    "DstarPRBA24Q12",
    "DstarPRBA58Q12",
    "DstarHOCb5Q12",
    "DstarHOCb6Q12",
    "DstarHOCb7Q12",
    "DstarHOCb8Q12",
    "DstarLtable",
    "DstarW0Q32",
    "AmbeLog2Q12",
    "AmbeExp2Q15",
    "AmbeCos2048Q15",
    "AmbeHammingQ15",
    "AmbeWi2Q15",
    "AmbeLpfQ15",
    "AmbeWinTQ12",
    "AmbeW0BinsQ16",
    "AmbeLogPQ16",
    "AmbePmQ14",
    "AmbeInvDQ12",
    "AmbePLo",
    "AmbePHi",
    "AmbeGolayErr",
];

/// Every externally visible symbol of the reference encoder subset
/// (c/ref ambe_frame.c, ambe_parms.c, ambe_enc.c, ambe_tables.c), renamed so
/// the fixed-point library and the oracle can be linked into one test binary.
const REF_SYMBOLS: &[&str] = &[
    "ambe_encode_frame",
    "ambe_decode_frame",
    "ambe_unpack_b",
    "ambe_pack_b",
    "ambe_parms_init",
    "ambe_decode_parms",
    "ambe_enc_init",
    "ambe_enc_frame",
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
    "Ws",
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

fn compile(cc: &str, flags: &[String], src: &Path, obj: &Path) {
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
    let src = manifest.join("third_party/ambe");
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
            "-fsingle-precision-constant",
            "-fno-math-errno",
        ] {
            flags.push(f.to_string());
        }
    } else {
        // Host tests: the same C as upstream's PC build (c/build.sh, gcc -O2),
        // with the section flags the workspace uses.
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
    for name in FIXED_SYMBOLS {
        flags.push(format!("-D{name}=uambe_{name}"));
    }

    let mut objects = Vec::new();
    for s in SOURCES {
        let obj = out.join(format!("uambe_{}.o", s.trim_end_matches(".c")));
        compile(cc, &flags, &src.join(s), &obj);
        objects.push(obj);
    }
    let lib = out.join("libuambe.a");
    let mut args: Vec<String> = vec!["crs".into(), lib.to_string_lossy().into_owned()];
    args.extend(objects.iter().map(|p| p.to_string_lossy().into_owned()));
    run(ar, &args);

    // sizeof(ambe_encoder) and sizeof(ambe_work) for this target, parsed from
    // object symbol sizes (we can't run a thumb probe here).
    let probe_c = out.join("uambe_probe.c");
    fs::write(
        &probe_c,
        "#include \"ambe.h\"\nchar uambe_state_probe[sizeof(ambe_encoder)];\nchar uambe_work_probe[sizeof(ambe_work)];\n",
    )
    .unwrap();
    let probe_o = out.join("uambe_probe.o");
    compile(cc, &flags, &probe_c, &probe_o);
    let syms = run(
        nm,
        &[
            "--print-size".into(),
            "--defined-only".into(),
            probe_o.to_string_lossy().into_owned(),
        ],
    );
    let size_of = |sym: &str| -> usize {
        syms.lines()
            .find(|l| l.ends_with(&format!(" {sym}")))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|h| usize::from_str_radix(h, 16).ok())
            .unwrap_or_else(|| panic!("could not read sizeof({sym}) from:\n{syms}"))
    };
    let size = size_of("uambe_state_probe");
    let work = size_of("uambe_work_probe");
    fs::write(
        out.join("state_size.rs"),
        format!(
            "pub const STATE_BYTES: usize = {size};\npub const WORK_BYTES: usize = {work};\n"
        ),
    )
    .unwrap();

    if !arm {
        // Untouched double-precision reference encoder (upstream c/ref) as the
        // host equivalence oracle, all exported symbols renamed ref_*.
        let refdir = manifest.join("tests/reference");
        let mut rflags = flags.clone();
        rflags.push(format!("-I{}", refdir.display()));
        for name in REF_SYMBOLS {
            rflags.push(format!("-D{name}=ref_{name}"));
        }
        let mut robjs = Vec::new();
        for s in [
            "ambe_frame.c",
            "ambe_parms.c",
            "ambe_enc.c",
            "ambe_tables.c",
            "ref.c",
        ] {
            let obj = out.join(format!("uambe_ref_{}.o", s.trim_end_matches(".c")));
            compile(cc, &rflags, &refdir.join(s), &obj);
            robjs.push(obj);
        }
        let rlib = out.join("libuambe_ref.a");
        let mut args: Vec<String> =
            vec!["crs".into(), rlib.to_string_lossy().into_owned()];
        args.extend(robjs.iter().map(|p| p.to_string_lossy().into_owned()));
        run(ar, &args);
    }

    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=uambe");
    if !arm {
        println!("cargo:rustc-link-lib=static=uambe_ref");
        println!("cargo:rustc-link-lib=m");
        println!("cargo:rustc-link-arg=-Wl,--gc-sections");
    }
    println!("cargo:rerun-if-changed={}", src.display());
    println!("cargo:rerun-if-changed=build.rs");
}
