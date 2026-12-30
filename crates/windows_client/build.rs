//! Embeds `assets/xshare.ico` into the Windows executable via MSVC `rc.exe` (zero extra crates).
//! No-op on Linux/macOS targets.

fn main() {
    println!("cargo:rerun-if-changed=assets/xshare.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let ico_src = manifest_dir.join("assets").join("xshare.ico");
    if !ico_src.is_file() {
        println!("cargo:warning=Missing assets/xshare.ico; Windows exe icon not embedded");
        return;
    }

    let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let ico_dst = out_dir.join("xshare.ico");
    if let Err(e) = std::fs::copy(&ico_src, &ico_dst) {
        println!("cargo:warning=Could not copy xshare.ico to OUT_DIR: {e}");
        return;
    }

    let rc_path = out_dir.join("xshare.rc");
    let rc_content = r#"1 ICON "xshare.ico"
1 VERSIONINFO
FILEVERSION 27,1,0,0
PRODUCTVERSION 27,1,0,0
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "X-Share"
      VALUE "FileDescription", "X-Share Desktop"
      VALUE "FileVersion", "27.01.0"
      VALUE "InternalName", "X-Share"
      VALUE "OriginalFilename", "X-Share-Windows-x64.exe"
      VALUE "ProductName", "X-Share"
      VALUE "ProductVersion", "27.01.0"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x0409, 1200
  END
END
"#;
    if let Err(e) = std::fs::write(&rc_path, rc_content) {
        println!("cargo:warning=Could not write xshare.rc: {e}");
        return;
    }

    let res_path = out_dir.join("xshare.res");
    let rc_exe = find_rc_exe();
    let Some(rc_exe) = rc_exe else {
        println!("cargo:warning=Windows rc.exe not found; skipping exe icon embedding");
        return;
    };

    let status = std::process::Command::new(&rc_exe)
        .current_dir(&out_dir)
        .args(["/nologo", "/fo", res_path.to_str().unwrap(), "xshare.rc"])
        .status();

    match status {
        Ok(s) if s.success() && res_path.is_file() => {
            println!("cargo:rustc-link-arg-bins={}", res_path.display());
        }
        Ok(s) => {
            println!("cargo:warning=rc.exe failed with status {s}; skipping exe icon embedding");
        }
        Err(e) => {
            println!("cargo:warning=Failed to invoke rc.exe ({}): {e}", rc_exe.display());
        }
    }
}

fn find_rc_exe() -> Option<std::path::PathBuf> {
    if let Ok(p) = std::process::Command::new("where").arg("rc.exe").output() {
        if p.status.success() {
            if let Some(first) = String::from_utf8_lossy(&p.stdout).lines().next() {
                let candidate = std::path::PathBuf::from(first.trim());
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }

    let kits_root = std::path::Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if kits_root.is_dir() {
        let mut versions: Vec<std::path::PathBuf> = std::fs::read_dir(kits_root)
            .ok()?
            .filter_map(|e| e.ok().map(|x| x.path()))
            .filter(|p| p.is_dir())
            .collect();
        versions.sort();
        for ver in versions.into_iter().rev() {
            let candidate = ver.join("x64").join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}
