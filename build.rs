use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn find_rc_exe() -> Option<PathBuf> {
    if let Ok(path_var) = env::var("PATH") {
        for dir in env::split_paths(&path_var) {
            let cand = dir.join("rc.exe");
            if cand.exists() {
                return Some(cand);
            }
        }
    }
    let kits = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if let Ok(entries) = fs::read_dir(kits) {
        let mut versions: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path().join("x64").join("rc.exe"))
            .filter(|p| p.exists())
            .collect();
        versions.sort();
        if let Some(latest) = versions.pop() {
            return Some(latest);
        }
    }
    None
}

fn main() {
    println!("cargo:rerun-if-changed=assets/icons/runa-panel.ico");
    println!("cargo:rerun-if-changed=assets/icons/runa-panel_tray_32.png");
    println!("cargo:rerun-if-changed=assets/icons/runa-panel_tray_16.png");
    println!("cargo:rerun-if-changed=assets/icons/runa-panel.svg");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let ico_path = manifest_dir.join("assets").join("icons").join("runa-panel.ico");
    if !ico_path.exists() {
        println!("cargo:warning=runa-panel.ico not found; skipping Win32 icon resource");
        return;
    }

    let Some(rc_exe) = find_rc_exe() else {
        println!("cargo:warning=Windows SDK rc.exe not found; skipping Win32 icon resource");
        return;
    };

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let rc_file = out_dir.join("runa_panel.rc");
    let res_file = out_dir.join("runa_panel.res");

    let ico_escaped = ico_path.to_string_lossy().replace('\\', "\\\\");
    let rc_src = format!(
        r#"1 ICON "{ico}"

1 VERSIONINFO
FILEVERSION 0,2,0,0
PRODUCTVERSION 0,2,0,0
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904b0"
        BEGIN
            VALUE "CompanyName", "Runa Suite\0"
            VALUE "FileDescription", "Runa Panel - Native WinUSB Hardware Monitor & Scene Studio\0"
            VALUE "FileVersion", "0.2.0.0\0"
            VALUE "InternalName", "runa-panel.exe\0"
            VALUE "OriginalFilename", "runa-panel.exe\0"
            VALUE "ProductName", "Runa Panel\0"
            VALUE "ProductVersion", "0.2.0\0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#,
        ico = ico_escaped
    );

    fs::write(&rc_file, rc_src).expect("write runa_panel.rc");
    let status = Command::new(&rc_exe)
        .args([
            "/nologo",
            "/fo",
            &res_file.to_string_lossy(),
            &rc_file.to_string_lossy(),
        ])
        .status()
        .expect("invoke rc.exe");

    if !status.success() {
        panic!("rc.exe failed to compile runa_panel.rc");
    }

    println!("cargo:rustc-link-arg-bin=runa-panel={}", res_file.display());
}
