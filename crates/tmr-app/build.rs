//! What a build of tmr.exe links besides its code.
//!
//! - The icon (TODO 7), in every build: tmr.ico's images as the exe's icon resources, which Explorer, the taskbar and a console window
//!   show. Written here as a .res, which the linker takes as it takes an object, so the build needs no resource compiler.
//! - Where the exe's imports load from (TODO 114), in every build: System32 alone. tmr.exe imports vcruntime140.dll, wevtapi.dll and
//!   bcryptprimitives.dll, none of them a KnownDLL, and for those the loader looks in the exe's folder first. A tmr.exe in a folder its
//!   user can write (the bare exe in Downloads, as the README allows) would load a DLL of that name that any program of the user's put
//!   beside it, before `main`, and run as administrator, run it elevated. `/DEPENDENTLOADFLAG:0x800` (LOAD_LIBRARY_SEARCH_SYSTEM32,
//!   written to the exe's load configuration) has the loader take the exe's static imports from System32 only, from build 14393
//!   (Windows 10 1607, older than any Windows TMR runs on). So vcruntime140.dll is the Visual C++ Redistributable's, in System32: a copy
//!   beside tmr.exe is never used. The flag is the load-time imports' only. The delay-load helper's LoadLibraryEx and the Windows App
//!   Runtime's loads search as before, and don't need it: the delay-loaded DLL is an API set, which the loader maps to the DLL that
//!   implements it rather than look for a file, and the runtime loads from its package's folder (doc/todo/114-dll-search.md).
//! - The main thread's stack, in every build: 2 MiB reserved (`/STACK`), where the linker's default is 1 MiB. The console runs its
//!   session on the main thread; every thread Rust spawns (the window's session thread, the engine's workers, libtest's test threads)
//!   already has 2 MiB, std's Windows default. So every thread TMR runs code on has one budget, the one `clippy.toml`'s
//!   `stack-size-threshold` is set against (the owner, 2026-11-15).
//! - With the window (the `gui` feature, the default), what the CLI-only build (`--no-default-features`) doesn't link; without the
//!   feature, none of it, so that exe has no delay-import directory and no manifest:
//!   - The import older Windows lacks. Reactor imports `TryCreatePackageDependency` from `api-ms-win-appmodel-runtime-l1-1-5.dll`, which
//!     Windows has from build 22000 (Windows 11, Server 2025). Imported the normal way, the loader refuses the exe before `main` on Server
//!     2022; delay-loaded, the DLL loads only when the window opens, which `main` allows from 22000 only, so the CLI still starts there.
//!   - The manifest (`tmr.manifest`, TODO 29 S6), which lets a double-click open the window with no console from build 26100
//!     (`src/launch.rs`).

use std::path::{Path, PathBuf};

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    // The shared release builder hashes its selected linker and SDK. A native-tool update must
    // relink tmr.exe even when Cargo can reuse every Rust dependency.
    println!("cargo::rerun-if-env-changed=TMR_NATIVE_BUILD_HASH");
    if std::env::var_os("TMR_NATIVE_BUILD_HASH").is_some() {
        // Cargo passes user rustflags after its selected linker. The manifest must name the linker that actually ran.
        let pinned = std::env::var("CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER").expect("the release builder sets the pinned linker");
        let flags = std::env::var("CARGO_ENCODED_RUSTFLAGS").expect("Cargo supplies the effective rustflags");
        let mut flags = flags.split('\x1f');
        // rustc expands response files after Cargo fingerprints these flags and launches the build script.
        assert!(
            !flags.clone().any(|flag| flag.starts_with('@')),
            "pass rustflags directly for a recorded release so its linker selection can be verified"
        );
        while let Some(flag) = flags.next() {
            let option = match flag {
                "-C" | "--codegen" => flags.next(),
                _ => flag.strip_prefix("-C").or_else(|| flag.strip_prefix("--codegen=")),
            };
            if let Some(linker) = option.and_then(|option| option.strip_prefix("linker=")) {
                assert_eq!(linker, pinned, "remove the conflicting linker override from rustflags for the recorded release");
            }
        }
    }
    let dir = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
    // What the link takes from here is written to OUT_DIR, never named in the source tree: cargo moves a reused build's OUT_DIR with it,
    // and doesn't rewrite a source path (a moved checkout, or a worktree that shared the target dir, whose files have since gone)
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("cargo sets OUT_DIR"));

    println!("cargo::rerun-if-changed=tmr.ico");
    let ico = std::fs::read(Path::new(&dir).join("tmr.ico")).expect("tmr.ico, the exe's icon, beside Cargo.toml");
    let res = out.join("tmr.res");
    std::fs::write(&res, icon_res(&ico)).expect("tmr.res written to OUT_DIR");
    println!("cargo::rustc-link-arg-bins={}", res.display());

    // LOAD_LIBRARY_SEARCH_SYSTEM32: the exe's imports from System32, never from its own folder
    println!("cargo::rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");

    // The main thread's stack reserve, as Rust's spawned threads have: the console runs its session there
    println!("cargo::rustc-link-arg-bins=/STACK:2097152");

    if std::env::var_os("CARGO_FEATURE_GUI").is_some() {
        println!("cargo::rustc-link-arg-bins=/DELAYLOAD:api-ms-win-appmodel-runtime-l1-1-5.dll");
        // The delay-load helper the linker calls on the first call into the DLL
        println!("cargo::rustc-link-arg-bins=delayimp.lib");

        // Merged with the linker's own (its UAC level, asInvoker, as an exe with none runs at) and embedded as the exe's resource 1.
        // Forward slashes: the linker reads the option's path as given.
        println!("cargo::rerun-if-changed=tmr.manifest");
        let manifest = out.join("tmr.manifest");
        std::fs::copy(Path::new(&dir).join("tmr.manifest"), &manifest).expect("tmr.manifest copied to OUT_DIR");
        println!("cargo::rustc-link-arg-bins=/MANIFEST:EMBED");
        println!("cargo::rustc-link-arg-bins=/MANIFESTINPUT:{}", manifest.display().to_string().replace('\\', "/"));
    }
}

/// An .ico file as a .res, as rc.exe compiles `1 ICON "tmr.ico"`: each image an RT_ICON resource (ids from 1), then the RT_GROUP_ICON
/// that lists them (id 1, the exe's first icon group, so the exe's icon).
fn icon_res(ico: &[u8]) -> Vec<u8> {
    const RT_ICON: u16 = 3;
    const RT_GROUP_ICON: u16 = 14;
    let u16_at = |at: usize| u16::from_le_bytes([ico[at], ico[at + 1]]);
    let u32_at = |at: usize| u32::from_le_bytes([ico[at], ico[at + 1], ico[at + 2], ico[at + 3]]);
    // ICONDIR: reserved 0, type 1 (an icon), the image count; then a 16-byte ICONDIRENTRY an image
    assert!(ico.len() >= 6 && u16_at(0) == 0 && u16_at(2) == 1, "tmr.ico isn't an icon file");
    let count = u16_at(4);
    // A .res starts with an empty entry
    let mut res = resource(0, 0, 0, &[]);
    // GRPICONDIR: reserved, type, count; then a 14-byte GRPICONDIRENTRY an image
    let mut group: Vec<u8> = [0, 1, count].iter().flat_map(|v: &u16| v.to_le_bytes()).collect();
    for i in 0..usize::from(count) {
        let entry = 6 + 16 * i;
        let (size, offset) = (u32_at(entry + 8) as usize, u32_at(entry + 12) as usize);
        let id = u16::try_from(i + 1).expect("an icon of fewer than 65,535 images");
        res.extend(resource(RT_ICON, id, 0x1010, &ico[offset..offset + size]));
        // The ICONDIRENTRY's first 12 bytes (width, height, colours, reserved, planes, bit count, size), then the image's id in place of
        // its offset
        group.extend_from_slice(&ico[entry..entry + 12]);
        group.extend_from_slice(&id.to_le_bytes());
    }
    res.extend(resource(RT_GROUP_ICON, 1, 0x1030, &group));
    res
}

/// One .res entry: its 32-byte RESOURCEHEADER (the data's size, the header's, the type and the name as ordinals, the data version, the
/// memory flags, the language, US English but for the empty entry, the version and characteristics), then the data, padded to 4 bytes.
fn resource(kind: u16, name: u16, flags: u16, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(32 + data.len() + 3);
    out.extend_from_slice(&u32::try_from(data.len()).expect("a resource under 4 GiB").to_le_bytes());
    out.extend_from_slice(&32u32.to_le_bytes());
    for value in [0xFFFF, kind, 0xFFFF, name] {
        out.extend_from_slice(&u16::to_le_bytes(value));
    }
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&u16::to_le_bytes(if kind == 0 { 0 } else { 0x0409 }));
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(data);
    out.resize(out.len().next_multiple_of(4), 0);
    out
}
