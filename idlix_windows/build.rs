//! Embeds the application icon and Per-Monitor-V2 DPI manifest via rc.exe.
//! Missing Windows SDK tools degrade to a warning so builds never fail.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn find_rc() -> Option<PathBuf> {
    if let Some(path) = env::var_os("PATH") {
        for dir in env::split_paths(&path) {
            let candidate = dir.join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    let kits = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut candidates = Vec::new();
    if let Ok(entries) = fs::read_dir(&kits) {
        for entry in entries.flatten() {
            let candidate = entry.path().join("x64").join("rc.exe");
            if candidate.is_file() {
                candidates.push(candidate);
            }
        }
    }
    candidates.sort();
    candidates.pop()
}

fn rc_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "\\\\")
}

const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity version="1.0.0.0" processorArchitecture="*" name="IDLIX.Windows" type="win32"/>
  <description>IDLIX for Windows</description>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2, PerMonitor</dpiAwareness>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
    </windowsSettings>
  </application>
</assembly>
"#;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/idlix.ico");

    let Some(rc_exe) = find_rc() else {
        println!("cargo:warning=rc.exe not found; skipping Windows icon and manifest resources");
        return;
    };
    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let icon = manifest_dir.join("assets").join("idlix.ico");
    let manifest = out_dir.join("idlix_windows.manifest");
    let rc_file = out_dir.join("idlix_windows.rc");
    let res_file = out_dir.join("idlix_windows.res");

    if let Err(error) = fs::write(&manifest, MANIFEST) {
        println!("cargo:warning=Could not write manifest: {error}");
        return;
    }
    let rc_source = format!(
        "1 ICON \"{}\"\n1 24 \"{}\"\n",
        rc_path(&icon),
        rc_path(&manifest)
    );
    if let Err(error) = fs::write(&rc_file, rc_source) {
        println!("cargo:warning=Could not write resource script: {error}");
        return;
    }
    match Command::new(&rc_exe)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res_file)
        .arg(&rc_file)
        .output()
    {
        Ok(output) if output.status.success() => {
            println!("cargo:rustc-link-arg-bin=idlix_windows={}", res_file.display());
        }
        Ok(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            println!("cargo:warning=rc.exe failed: {}", stderr.trim());
        }
        Err(error) => {
            println!("cargo:warning=Could not run rc.exe: {error}");
        }
    }
}
