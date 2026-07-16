use std::{env, fs, path::PathBuf, process::Command};

fn main() -> anyhow::Result<()> {
    let schemas = [
        "schemas/scalar/int64_value.fbs",
        "schemas/common/common.fbs",
        "schemas/common/float32_array.fbs",
        "schemas/common/int64_array.fbs",
        "schemas/common/blob_sample.fbs",
        "schemas/common/element_array.fbs",
        "schemas/observability/metrics_endpoint.fbs",
        "schemas/observability/node_metrics.fbs",
        "schemas/command/command.fbs",
        "schemas/audition/audio_sample.fbs",
        "schemas/vision/vision_sample.fbs",
        "schemas/speech/string_sample.fbs",
        "schemas/time/time_sync.fbs",
        "schemas/spatial/octree_node.fbs",
        "schemas/tactile/tactile_sample.fbs",
        "schemas/exteroception/exteroception_sample.fbs",
        "schemas/interoception/interoception_sample.fbs",
        "schemas/motor/motor_sample.fbs",
        "schemas/proprioception/proprioception_sample.fbs",
        "schemas/recording/recording.fbs",
    ];
    for schema in schemas {
        println!("cargo:rerun-if-changed={schema}");
    }
    println!("cargo:rerun-if-changed=../../deps/flatbuffers/current/bin/flatc");
    println!("cargo:rerun-if-env-changed=KT_FLATC");

    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    let generated_dir = out_dir.join("flatbuffers");
    fs::create_dir_all(&generated_dir)?;

    let flatc = find_flatc();
    let version = Command::new(&flatc).arg("--version").output()?;
    if !version.status.success() {
        anyhow::bail!("failed to run {} --version", flatc.display());
    }
    println!(
        "cargo:warning=using {}",
        String::from_utf8_lossy(&version.stdout).trim()
    );

    for schema in schemas {
        let status = Command::new(&flatc)
            .args([
                "--rust",
                "--gen-object-api",
                "-o",
                generated_dir.to_str().unwrap(),
                schema,
            ])
            .status()?;

        if !status.success() {
            anyhow::bail!("flatc failed generating Rust bindings for {schema}");
        }
    }

    Ok(())
}

fn find_flatc() -> PathBuf {
    if let Ok(path) = env::var("KT_FLATC") {
        return PathBuf::from(path);
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let vendored = manifest_dir.join("../../deps/flatbuffers/current/bin/flatc");
    if vendored.exists() {
        return vendored;
    }

    PathBuf::from("flatc")
}
