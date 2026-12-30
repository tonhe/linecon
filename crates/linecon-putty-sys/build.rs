//! Builds the vendored PuTTY with its own CMake build, then compiles the shim against the same
//! configuration and links everything statically. `shim/forward_lookup.cmake` renames a few of
//! PuTTY's calls on the way.
use std::env;
use std::path::{Path, PathBuf};

/// Same order as PuTTY's own `plink` target.
const PUTTY_LIBS: &[&str] = &[
    "eventloop",
    "noterminal",
    "console",
    "sshclient",
    "otherbackends",
    "settings",
    "network",
    "crypto",
    "utils",
];

/// The object files built from a source file of this name, wherever the generator put them.
fn objects(dir: &Path, stem: &str, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            objects(&path, stem, found);
        } else if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            if [".c.o", ".c.obj", ".obj"]
                .iter()
                .any(|ext| name.strip_suffix(ext) == Some(stem))
            {
                found.push(path);
            }
        }
    }
}

/// Whether an object file names this symbol, and not just in the middle of a message. Mach-O puts
/// an underscore in front.
fn names(object: &[u8], symbol: &str) -> bool {
    object
        .split(|b| !b.is_ascii_graphic() && *b != b' ')
        .any(|word| word == symbol.as_bytes() || word.strip_prefix(b"_") == Some(symbol.as_bytes()))
}

/// Fails the build unless every call in `renamed` was really renamed. A PuTTY update that moves
/// one would otherwise quietly bring back the waits that hold up every session.
fn check_renamed(build: &Path, stem: &str, renamed: &[(&str, &str)]) {
    let mut found = Vec::new();
    objects(build, stem, &mut found);
    assert!(!found.is_empty(), "no object file was built from {stem}.c");
    for path in found {
        let object = std::fs::read(&path).unwrap();
        for (from, to) in renamed {
            assert!(
                names(&object, to) && !names(&object, from),
                "{} should call {to} and not {from}: see shim/forward_lookup.cmake",
                path.display()
            );
        }
    }
}

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    // dunce avoids Windows extended-length paths, which MSBuild cannot open.
    let putty =
        dunce::canonicalize(manifest.join("../../vendor/putty")).expect("vendor/putty is missing");
    // Release builds name their tag. CI sets this only when building one.
    println!("cargo:rerun-if-env-changed=LINECON_RELEASE");
    let version = env::var("LINECON_RELEASE")
        .ok()
        .filter(|r| !r.is_empty())
        .map(|r| r.trim_start_matches('v').to_string())
        .unwrap_or_else(|| format!("{}-dev", env::var("CARGO_PKG_VERSION").unwrap()));
    // It goes in the SSH version string, which allows no spaces and is under 40 bytes.
    assert!(
        version.len() < 24 && version.chars().all(|c| c.is_ascii_graphic()),
        "unusable version: {version}"
    );
    println!("cargo:rustc-env=LINECON_VERSION={version}");
    // Which upstream commit vendor/putty holds, recorded beside it by packaging/putty.sh.
    let recorded = manifest.join("../../vendor/PUTTY_COMMIT");
    println!("cargo:rerun-if-changed={}", recorded.display());
    let commit = std::fs::read_to_string(&recorded)
        .ok()
        .map(|c| c.trim().chars().take(8).collect::<String>())
        .filter(|c| c.len() == 8)
        .unwrap_or_else(|| "unknown".to_string());
    println!("cargo:rustc-env=LINECON_PUTTY_COMMIT={commit}");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap();
    let windows = target_os == "windows";

    println!("cargo:rerun-if-changed=shim");
    println!("cargo:rerun-if-changed=build.rs");
    println!(
        "cargo:rerun-if-changed={}",
        putty.join("LATEST.VER").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        manifest.join("../../vendor/patches").display()
    );

    // Building plink pulls in every static library the shim links against, and
    // proves that PuTTY's own link line still works at this pin.
    let mut cfg = cmake::Config::new(&putty);
    // CMake takes forward slashes everywhere.
    let hook = dunce::canonicalize(manifest.join("shim/forward_lookup.cmake")).unwrap();
    let hook = hook.to_str().unwrap().replace('\\', "/");
    cfg.build_target("plink")
        .define("CMAKE_PROJECT_INCLUDE", hook)
        .define("PUTTY_GTK_VERSION", "NONE")
        .profile("Release");
    if windows {
        // Must match the Rust side's crt-static, and PuTTY's cmake policy makes
        // this the setting that counts rather than the compiler flags.
        cfg.static_crt(true)
            .define("CMAKE_MSVC_RUNTIME_LIBRARY", "MultiThreaded");
    }
    let out = cfg.build();
    let build = out.join("build");
    check_renamed(
        &build,
        "portfwd",
        &[
            ("name_lookup", "linecon_pf_lookup"),
            ("new_connection", "linecon_pf_connect"),
        ],
    );
    check_renamed(&build, "proxy", &[("sk_namelookup", "linecon_lookup_hook")]);
    check_renamed(
        &build,
        "ssh",
        &[
            ("ssh2_userauth_new", "linecon_userauth_new"),
            ("ssh1_login_new", "linecon_login1_new"),
            ("ssh2_bpp_new", "linecon_bpp_new"),
            ("ssh1_bpp_new", "linecon_bpp1_new"),
            ("ssh_bpp_free", "linecon_bpp_free"),
        ],
    );
    check_renamed(
        &build,
        "userauth2-client",
        &[
            ("key_type", "linecon_key_type"),
            ("ppk_loadpub_f", "linecon_ppk_loadpub"),
            ("ppk_encrypted_f", "linecon_ppk_encrypted"),
            ("ppk_load_f", "linecon_ppk_load"),
        ],
    );
    check_renamed(
        &build,
        "login1",
        &[
            ("key_type", "linecon_key_type"),
            ("rsa1_loadpub_f", "linecon_rsa1_loadpub"),
            ("rsa1_encrypted_f", "linecon_rsa1_encrypted"),
            ("rsa1_load_f", "linecon_rsa1_load"),
        ],
    );
    for (stem, query) in [
        ("login1", "linecon_agent_login_query"),
        ("userauth2-client", "linecon_agent_login_query"),
        ("agentf", "linecon_agent_forward_query"),
    ] {
        check_renamed(
            &build,
            stem,
            &[
                ("agent_query", query),
                ("agent_cancel_query", "linecon_agent_cancel"),
            ],
        );
    }
    if windows {
        for stem in ["connection1-client", "connection2-client"] {
            check_renamed(&build, stem, &[("agent_connect", "linecon_agent_connect")]);
        }
        for stem in ["network", "named-pipe-client"] {
            check_renamed(&build, stem, &[("win_strerror", "linecon_win_error_text")]);
        }
    }

    // PuTTY puts some libraries in subdirectories, and multi-config generators
    // add a Release level.
    for sub in [
        "",
        "ssh",
        "charset",
        "Release",
        "ssh/Release",
        "charset/Release",
    ] {
        println!(
            "cargo:rustc-link-search=native={}",
            build.join(sub).display()
        );
    }

    let platform = if windows { "windows" } else { "unix" };
    let mut shim = cc::Build::new();
    shim.include("shim")
        .include(&putty)
        .include(putty.join(platform))
        .include(putty.join("terminal"))
        .include(putty.join("charset"))
        .include(build.join("CMakeFiles"))
        .include(&build)
        .define("HAVE_CMAKE_H", None)
        .warnings(false);
    // be_list.c is configured per application through macros named SSH and
    // friends, which must not leak into the other translation units.
    let mut be_list = shim.clone();
    be_list
        .file(putty.join("be_list.c"))
        .define("APPNAME", "linecon0")
        .define("SSH", "1")
        .define("SERIAL", "1")
        .define("OTHERBACKENDS", "1")
        .compile("linecon_be_list");
    shim.define("LINECON_VERSION", format!("\"{version}\"").as_str())
        .file("shim/linecon_shim.c")
        .file("shim/shim_storage.c")
        .file("shim/forward_lookup.c")
        .file("shim/key_load.c")
        .file("shim/agent_query.c")
        .file("shim/agent_query_unix.c")
        .file("shim/agent_query_win.c")
        .file("shim/lost_end.c")
        .file(putty.join("stubs/no-lineedit.c"))
        // Reading OpenSSH key files. Plink does not need it, so its build leaves it out.
        .file(putty.join("import.c"))
        .compile("linecon_shim");

    for lib in PUTTY_LIBS {
        println!("cargo:rustc-link-lib=static={lib}");
    }
    if windows {
        for lib in [
            "advapi32", "user32", "gdi32", "ws2_32", "shell32", "comdlg32", "imm32", "ole32",
            "kernel32",
        ] {
            println!("cargo:rustc-link-lib={lib}");
        }
    } else {
        println!("cargo:rustc-link-lib=static=charset");
    }
    if target_os == "linux" {
        println!("cargo:rustc-link-lib=dl");
    }
}
