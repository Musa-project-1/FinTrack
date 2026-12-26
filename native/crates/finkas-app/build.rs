use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(any(target_os = "windows", test))]
fn find_msvc_rc(target_arch: &str) -> Option<PathBuf> {
    if Command::new("rc.exe")
        .arg("/?")
        .output()
        .is_ok()
    {
        return Some(PathBuf::from("rc.exe"));
    }

    let arch_dir = match target_arch {
        "x86_64" => "x64",
        "x86" => "x86",
        "aarch64" => "arm64",
        _ => "x64",
    };

    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(dir) = env::var_os("WindowsSdkDir") {
        roots.push(PathBuf::from(dir).join("bin"));
    }
    if let Some(pf86) = env::var_os("ProgramFiles(x86)") {
        roots.push(PathBuf::from(pf86).join("Windows Kits").join("10").join("bin"));
    }
    roots.push(PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin"));

    let mut candidates: Vec<(String, PathBuf)> = Vec::new();
    for root in roots {
        if let Ok(entries) = fs::read_dir(&root) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let rc = entry.path().join(arch_dir).join("rc.exe");
                if rc.is_file() {
                    candidates.push((name, rc));
                }
            }
        }
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    candidates.into_iter().map(|(_, p)| p).next()
}

fn rc_escape(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

fn embed_windows_resources() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let assets_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("assets");
    let manifest = assets_dir.join("finkas.manifest");
    let icon = assets_dir.join("finkas.ico");

    let has_manifest = manifest.is_file();
    let has_icon = icon.is_file();
    if has_manifest {
        println!("cargo:rerun-if-changed={}", manifest.display());
    }
    if has_icon {
        println!("cargo:rerun-if-changed={}", icon.display());
    }
    if !has_manifest && !has_icon {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

    if target_env == "msvc" {
        if has_manifest {
            println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
            println!(
                "cargo:rustc-link-arg=/MANIFESTINPUT:{}",
                manifest.display()
            );
        }
        if has_icon {
            let rc_path = out_dir.join("finkas_icon.rc");
            let res_path = out_dir.join("finkas_icon.res");
            let rc_content = format!("1 ICON \"{}\"\n", rc_escape(&icon));
            if fs::write(&rc_path, rc_content).is_ok() {
                let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
                let rc_bin = {
                    #[cfg(target_os = "windows")]
                    {
                        find_msvc_rc(&target_arch)
                    }
                    #[cfg(not(target_os = "windows"))]
                    {
                        let _ = target_arch;
                        None::<PathBuf>
                    }
                };
                if let Some(rc_exe) = rc_bin {
                    let status = Command::new(rc_exe)
                        .args([
                            "/nologo",
                            "/fo",
                            res_path.to_str().unwrap(),
                            rc_path.to_str().unwrap(),
                        ])
                        .status();
                    if matches!(status, Ok(s) if s.success()) {
                        println!("cargo:rustc-link-arg-bin=finkas={}", res_path.display());
                    } else {
                        println!("cargo:warning=rc.exe gagal menyematkan ikon finkas.ico");
                    }
                } else {
                    println!("cargo:warning=rc.exe tidak ditemukan; finkas.ico belum disematkan");
                }
            }
        }
        return;
    }

    if target_env == "gnu" {
        let rc_path = out_dir.join("finkas_resources.rc");
        let obj_path = out_dir.join("finkas_resources.o");
        let mut rc_content = String::new();
        if has_icon {
            rc_content.push_str(&format!("1 ICON \"{}\"\n", rc_escape(&icon)));
        }
        if has_manifest {
            rc_content.push_str(&format!("1 24 \"{}\"\n", rc_escape(&manifest)));
        }
        if fs::write(&rc_path, rc_content).is_ok() {
            let status = Command::new("windres")
                .args([
                    rc_path.to_str().unwrap(),
                    "-O",
                    "coff",
                    "-o",
                    obj_path.to_str().unwrap(),
                ])
                .status();
            if matches!(status, Ok(s) if s.success()) {
                // Apply to all link targets (bin + lib unit tests) so comctl32 v6
                // (`TaskDialogIndirect`) is active in `cargo test` and `finkas.exe`.
                println!("cargo:rustc-link-arg={}", obj_path.display());
            } else {
                println!(
                    "cargo:warning=windres gagal menyematkan ikon & manifest Common-Controls v6"
                );
            }
        }
    }
}

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        // Reject unresolved native symbols before NativeActivity tries to load the library.
        println!("cargo:rustc-link-arg-cdylib=-Wl,--no-undefined");
    }
    embed_windows_resources();
}
