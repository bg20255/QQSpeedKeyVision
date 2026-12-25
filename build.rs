use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=assets/branding/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=RC_PATH");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }

    let mut res = winresource::WindowsResource::new();
    if let Some(rc_dir) = find_rc_dir() {
        // Point winresource straight at the SDK bin directory so it locates
        // rc.exe without querying the registry.
        res.set_toolkit_path(&rc_dir.to_string_lossy());
    }
    res.set_icon("assets/branding/icon.ico");
    let version = env!("CARGO_PKG_VERSION");
    let file_version = format!("{version}.0");
    res.set("ProductName", "QSpeedKeyVision");
    res.set("FileDescription", "QSpeedKeyVision - QQ飞车键位实时显示");
    res.set("ProductVersion", version);
    res.set("FileVersion", &file_version);
    res.set("LegalCopyright", "Copyright (c) 2026 QSpeedKeyVision");
    // Per-monitor DPI awareness keeps the overlay crisp on scaled displays.
    let manifest = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity version="__VERSION__" processorArchitecture="*" name="QSpeedKeyVision" type="win32"/>
  <description>QSpeedKeyVision</description>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
  <!-- Default administrator launch: Explorer overlays the UAC shield on the
       exe icon automatically, and the app never needs a "run as admin" hint.
       Same elevation as the game, so WH_KEYBOARD_LL keeps working in-game. -->
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="requireAdministrator" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
    </windowsSettings>
  </application>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
</assembly>"#
        .replace("__VERSION__", &file_version);
    res.set_manifest(&manifest);
    // A Release without the embedded icon/manifest would silently ship a
    // generic icon, drop Common Controls v6 styles and lose the elevation
    // request, so fail the build. Link the resources into the real binary
    // only: `cargo test`'s harness must not inherit requireAdministrator.
    if let Err(err) = res.compile_for("QSpeedKeyVision") {
        panic!("failed to embed Windows resources (icon/manifest): {err}");
    }
}

/// Locate `rc.exe` under the Windows SDK without touching the registry.
fn find_rc_dir() -> Option<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    for env_key in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Some(base) = std::env::var_os(env_key) {
            roots.push(
                PathBuf::from(base)
                    .join("Windows Kits")
                    .join("10")
                    .join("bin"),
            );
        }
    }
    roots.push(PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin"));

    let mut candidates: Vec<PathBuf> = Vec::new();
    for root in roots {
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let version_dir = entry.path();
            if !version_dir.is_dir() {
                continue;
            }
            for arch in ["x64", "x86", "arm64"] {
                let dir = version_dir.join(arch);
                if dir.join("rc.exe").is_file() {
                    candidates.push(dir);
                }
            }
        }
    }
    // Directory names are SDK versions such as 10.0.26100.0: lexicographic
    // descending order picks the newest for the common zero-padded scheme.
    candidates.sort();
    candidates.pop()
}
