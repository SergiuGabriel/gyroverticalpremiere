
use pipl::*;

const PF_PLUG_IN_VERSION: u16 = 13;
const PF_PLUG_IN_SUBVERS: u16 = 28;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rustc-env=GYROFLOW_SOURCES={:016x}", sources());
    // The target's OS, not the one the build script runs on: they differ when cross-compiling
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "windows" {
        let mut version = std::env::var("CARGO_PKG_VERSION").unwrap();

        if std::env::var("GITHUB_REF").map(|x| x.contains("tags")).unwrap_or_default() {
            version.push_str(".0");
        } else if let Ok(github_run_number) = std::env::var("GITHUB_RUN_NUMBER") {
            version.push_str(&format!(".{}", github_run_number));
        } else {
            version.push_str("-dev");
        }

        unsafe { std::env::set_var("CARGO_PKG_VERSION", version) };
    }

    if target_os == "macos" {
        // afterwedd: see `src/updates.rs`
        println!("cargo:rerun-if-changed=updates");
        cc::Build::new().file("updates/upd.c").std("c11").compile("upd");
        println!("cargo:rustc-link-lib=framework=CoreFoundation");
        println!("cargo:rustc-link-lib=framework=Security");
    }

    let code = match target_os.as_str() {
        "windows" => vec![Property::CodeWin64X86("EffectMain")],
        "macos"   => vec![Property::CodeMacIntel64("EffectMain"), Property::CodeMacARM64("EffectMain")],
        _ => vec![]
    };
    pipl::plugin_build([vec![
        Property::Kind(PIPLType::AEEffect),
        Property::Name("Gyroflow"),
        Property::Category("Gyroflow"),
    ], code, vec![

        Property::AE_PiPL_Version { major: 2, minor: 0 },
        Property::AE_Effect_Spec_Version { major: PF_PLUG_IN_VERSION, minor: PF_PLUG_IN_SUBVERS },
        Property::AE_Effect_Version {
            version: 0,
            subversion: 1,
            bugversion: 0,
            stage: Stage::Develop,
            build: 0
        },
        Property::AE_Effect_Info_Flags(0),
        Property::AE_Effect_Global_OutFlags(
			OutFlags::CustomUI |
			OutFlags::IDoDialog |
			OutFlags::PixIndependent |
			OutFlags::DeepColorAware |
			//OutFlags::SendUpdateParamsUI |
            OutFlags::IExpandBuffer |
			OutFlags::NonParamVary
		),
        Property::AE_Effect_Global_OutFlags_2(
			OutFlags2::FloatColorAware |
			OutFlags2::SupportsSmartRender |
			OutFlags2::SupportsThreadedRendering |
		    OutFlags2::SupportsGetFlattenedSequenceData |
			OutFlags2::SupportsGpuRenderF32 |
            OutFlags2::ParamGroupStartCollapsedFlag
		),
        Property::AE_Effect_Match_Name("Gyroflow"),
        Property::AE_Reserved_Info(0),
        Property::AE_Effect_Support_URL("https://docs.gyroflow.xyz"),
    ]].into_iter().flatten().collect())
}

/// afterwedd: what the plugin is built from, all of it, as a number: what one build keeps on the disk of the clips isn't used by
/// another one (`clip_cache`), which may compute them another way
fn sources() -> u64 {
    fn walk(dir: &std::path::Path, files: &mut Vec<std::path::PathBuf>) {
        for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = f.path();
            let name = f.file_name().to_string_lossy().to_string();
            if path.is_dir() { if name != "target" && !name.starts_with('.') { walk(&path, files); } }
            else if [".rs", ".wgsl", ".toml", ".lock"].iter().any(|x| name.ends_with(x)) { files.push(path); }
        }
    }
    let mut files = Vec::new();
    for dir in ["src", "../common", "../gyroflow-core/src/core", "../telemetry-parser/src"] {
        println!("cargo:rerun-if-changed={dir}");
        walk(std::path::Path::new(dir), &mut files);
    }
    files.push("Cargo.lock".into());
    files.sort();
    let mut h: u64 = 0xcbf29ce484222325;
    for f in files {
        for b in f.to_string_lossy().bytes().chain(std::fs::read(&f).unwrap_or_default()) { h = (h ^ b as u64).wrapping_mul(0x100000001b3); }
    }
    h
}
