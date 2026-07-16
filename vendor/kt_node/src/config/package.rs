use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::{fs, path::Path};

pub const PACKAGE_SCHEMA_VERSION: &str = "4";

#[derive(Clone, Debug, Deserialize)]
pub struct PackageDefinition {
    #[serde(rename = "schemaVersion")]
    pub schema_version: String,
    pub metadata: PackageMetadata,
    pub dataflow: PackageDataflow,
}

impl PackageDefinition {
    pub fn from_path(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let text = fs::read_to_string(path)?;
        let package: Self = serde_json::from_str(&text)?;
        package
            .validate()
            .with_context(|| format!("invalid package config {}", path.display()))?;
        Ok(package)
    }

    pub fn validate(&self) -> Result<()> {
        if self.schema_version != PACKAGE_SCHEMA_VERSION {
            bail!(
                "unsupported package schemaVersion '{}'; expected '{}'",
                self.schema_version,
                PACKAGE_SCHEMA_VERSION
            );
        }
        for input in &self.dataflow.inputs {
            validate_datatype(&input.datatype)
                .with_context(|| format!("input channel '{}'", input.name))?;
        }
        for output in &self.dataflow.outputs {
            validate_datatype(&output.datatype)
                .with_context(|| format!("output channel '{}'", output.name))?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct PackageMetadata {
    pub name: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct PackageDataflow {
    #[serde(default)]
    pub inputs: Vec<PackageInput>,
    #[serde(default)]
    pub outputs: Vec<PackageOutput>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageInput {
    pub name: String,
    pub datatype: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default = "default_required")]
    pub required: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageOutput {
    pub name: String,
    pub datatype: String,
    #[serde(default)]
    pub description: Option<String>,
}

fn default_required() -> bool {
    true
}

pub fn validate_datatype(datatype: &str) -> Result<()> {
    let trimmed = datatype.trim();
    if trimmed.is_empty() {
        bail!("datatype must not be empty");
    }

    let Some(base) = trimmed.strip_prefix("[]") else {
        if trimmed.starts_with('[') || trimmed.contains("[]") {
            bail!("datatype arrays must use exactly one leading [] prefix, e.g. []kt/vision/image_sample");
        }
        return Ok(());
    };

    if base.trim().is_empty() {
        bail!("array datatype missing element datatype after [] prefix");
    }
    if base.trim_start().starts_with("[]") || base.contains("[]") {
        bail!("nested or embedded datatype arrays are not supported; use exactly one leading [] prefix");
    }
    Ok(())
}

pub fn datatype_is_array(datatype: &str) -> bool {
    datatype.trim().starts_with("[]")
}

pub fn datatype_element(datatype: &str) -> &str {
    datatype
        .trim()
        .strip_prefix("[]")
        .unwrap_or(datatype)
        .trim()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        time::{SystemTime, UNIX_EPOCH},
    };

    #[test]
    fn package_definition_from_path_parses_inputs_outputs_and_defaults() {
        let path = std::env::temp_dir().join(format!(
            "kt-package-test-{}.json",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::write(
            &path,
            r#"{
              "schemaVersion": "4",
              "metadata": { "name": "pkg" },
              "dataflow": {
                "inputs": [{ "name": "in", "datatype": "kt/common/int64_value" }],
                "outputs": [{ "name": "out", "datatype": "kt/common/int64_value" }]
              }
            }"#,
        )
        .unwrap();

        let package = PackageDefinition::from_path(&path).unwrap();
        fs::remove_file(path).unwrap();

        assert_eq!(package.metadata.name, "pkg");
        assert_eq!(package.dataflow.inputs[0].name, "in");
        assert!(package.dataflow.inputs[0].required);
        assert_eq!(package.dataflow.outputs[0].name, "out");
    }

    #[test]
    fn package_definition_from_path_rejects_missing_or_unsupported_schema_version() {
        let missing_path = std::env::temp_dir().join(format!(
            "kt-package-missing-schema-{}.json",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::write(
            &missing_path,
            r#"{
              "metadata": { "name": "pkg" },
              "dataflow": { "inputs": [], "outputs": [] }
            }"#,
        )
        .unwrap();
        let missing_err = PackageDefinition::from_path(&missing_path).unwrap_err();
        fs::remove_file(missing_path).unwrap();
        assert!(missing_err.to_string().contains("schemaVersion"));

        let unsupported_path = std::env::temp_dir().join(format!(
            "kt-package-unsupported-schema-{}.json",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::write(
            &unsupported_path,
            r#"{
              "schemaVersion": "3",
              "metadata": { "name": "pkg" },
              "dataflow": { "inputs": [], "outputs": [] }
            }"#,
        )
        .unwrap();
        let unsupported_err = PackageDefinition::from_path(&unsupported_path).unwrap_err();
        fs::remove_file(unsupported_path).unwrap();
        assert!(format!("{unsupported_err:#}").contains("unsupported package schemaVersion"));
    }

    #[test]
    fn datatype_array_prefix_validation_is_explicit() {
        assert!(validate_datatype("kt/vision/image_sample").is_ok());
        assert!(validate_datatype("[]kt/vision/image_sample").is_ok());
        assert!(validate_datatype("").is_err());
        assert!(validate_datatype("[]").is_err());
        assert!(validate_datatype("[][]kt/vision/image_sample").is_err());
        assert!(validate_datatype("kt/vision/[]image_sample").is_err());
        assert!(datatype_is_array(" []kt/vision/image_sample "));
        assert_eq!(
            datatype_element(" []kt/vision/image_sample "),
            "kt/vision/image_sample"
        );
    }

    #[test]
    fn package_definition_from_path_rejects_dataflow_transport_fields() {
        let path = std::env::temp_dir().join(format!(
            "kt-package-legacy-transport-{}.json",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::write(
            &path,
            r#"{
              "schemaVersion": "4",
              "metadata": { "name": "pkg" },
              "dataflow": {
                "inputs": [{ "name": "in", "protocol": "kt", "datatype": "kt/common/int64_value" }],
                "outputs": []
              }
            }"#,
        )
        .unwrap();

        let err = PackageDefinition::from_path(&path).unwrap_err();
        fs::remove_file(path).unwrap();

        assert!(err.to_string().contains("unknown field"));
    }

    #[test]
    fn package_definition_from_path_rejects_invalid_datatype() {
        let path = std::env::temp_dir().join(format!(
            "kt-package-invalid-datatype-{}.json",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::write(
            &path,
            r#"{
              "schemaVersion": "4",
              "metadata": { "name": "pkg" },
              "dataflow": {
                "inputs": [{ "name": "in", "datatype": "[][]kt/vision/image_sample" }],
                "outputs": []
              }
            }"#,
        )
        .unwrap();

        let err = PackageDefinition::from_path(&path).unwrap_err();
        fs::remove_file(path).unwrap();

        assert!(err.to_string().contains("invalid package config"));
    }
}
