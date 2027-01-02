fn main() {
    for input in ["icons/icon.ico", "app.rc", "app.manifest"] {
        println!("cargo:rerun-if-changed={input}");
    }
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    // Recent MinGW GCC installations inject a second application manifest
    // through the endfile specs. Preserve all other driver-provided objects.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") {
        let driver = std::env::var_os("RUSTC_LINKER").unwrap_or_else(|| "gcc".into());
        if let Ok(output) = std::process::Command::new(driver)
            .arg("-dumpspecs")
            .output()
        {
            let specs = String::from_utf8_lossy(&output.stdout);
            let mut lines = specs.lines();
            let rule = "%{!shared:%:if-exists(default-manifest.o%s)}";
            if let Some(end) = lines
                .find(|s| *s == "*endfile:")
                .and_then(|_| lines.next())
                .filter(|s| s.contains(rule))
            {
                let path = out.join("statusboard.specs");
                std::fs::write(
                    &path,
                    format!(
                        "*endfile:
{}

",
                        end.replace(rule, "")
                    ),
                )
                .unwrap();
                println!("cargo:rustc-link-arg-bins=-specs={}", path.display());
            }
        }
    }
    let revision = env!("CARGO_PKG_VERSION_PRE")
        .rsplit('.')
        .next()
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    std::fs::write(
        out.join("version.h"),
        format!(
            "#define SB_VERSION {},{},{},{revision}\n#define SB_VERSION_TEXT \"{}\"\n",
            env!("CARGO_PKG_VERSION_MAJOR"),
            env!("CARGO_PKG_VERSION_MINOR"),
            env!("CARGO_PKG_VERSION_PATCH"),
            env!("CARGO_PKG_VERSION")
        ),
    )
    .unwrap();
    embed_resource::compile(
        "app.rc",
        embed_resource::ParamsMacrosAndIncludeDirs(embed_resource::NONE, [out]),
    )
    .manifest_required()
    .unwrap();
}
