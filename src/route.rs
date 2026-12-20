//! Declarative relay routes: delivery class + validation level per input.
//!
//! Defaults come from [`crate::generated_routes::default_routes`] (generated from
//! `scripts/gateway_routes.json`). Package `config.routes` may override known inputs.

use anyhow::{bail, Context, Result};
use serde_json::Value;

use crate::generated_routes::{catalog_inputs, default_routes as generated_default_routes};

/// How accepted samples are retained and published.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliveryClass {
    /// Forward only samples accepted this step; clear the lane at step start.
    Stream,
    /// Keep latest per source; publish on change only.
    Snapshot,
    /// Command lane with safety policy (locomotion MotorSample today).
    Command,
    /// Latest per source framed as `ElementArray` with a fixed element datatype.
    Collect,
    /// Named merge into one sample (proprioception).
    Merge,
}

/// How thoroughly to check a payload before accepting it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValidateLevel {
    None,
    /// FlatBuffers file_identifier at bytes[4..8] plus a minimum size.
    Identifier,
    /// Identifier plus a cheap field presence check.
    Shallow,
    /// Full `root_as_*` (and field rules) for the lane datatype.
    Full,
}

#[derive(Debug, Clone)]
pub struct Route {
    pub input: String,
    pub outputs: Vec<String>,
    pub class: DeliveryClass,
    pub validate: ValidateLevel,
    /// Expected FlatBuffers file_identifier (ASCII 4).
    pub file_identifier: Option<&'static str>,
    /// For [`DeliveryClass::Collect`]: `element_datatype` written into the ElementArray.
    pub element_datatype: Option<&'static str>,
    /// For [`DeliveryClass::Merge`]: which merger to run (`"proprioception"`).
    pub merge: Option<&'static str>,
    /// Validator key used by [`crate::relay::Relay`] (`image_sample`, `exteroception`, …).
    pub validator: Option<&'static str>,
    /// When true, multi-source outputs use `write_raw_from` per source id.
    pub multi_source: bool,
    pub max_rate_hz: Option<f64>,
    pub freshness_ms: Option<u64>,
}

impl Route {
    pub fn uses_write_raw_from(&self) -> bool {
        self.multi_source
            && matches!(
                self.class,
                DeliveryClass::Stream | DeliveryClass::Snapshot
            )
    }
}

/// Built-in table from the Phase 4 catalog.
pub fn default_routes() -> Vec<Route> {
    generated_default_routes()
}

/// Load routes from package/instance config JSON.
///
/// Recognises `config.routes` as an array of objects. Unknown or empty → defaults.
/// May override `validate`, `outputs`, `max_rate_hz`, and `freshness_ms` on catalog inputs.
pub fn routes_from_config(config: &Value) -> Result<Vec<Route>> {
    let Some(list) = config.get("routes").and_then(|v| v.as_array()) else {
        return Ok(default_routes());
    };
    if list.is_empty() {
        return Ok(default_routes());
    }
    let mut routes = default_routes();
    for entry in list {
        let input = entry
            .get("input")
            .and_then(|v| v.as_str())
            .context("route.input must be a string")?;
        let route = routes
            .iter_mut()
            .find(|r| r.input == input)
            .with_context(|| {
                format!(
                    "config.routes references unknown input '{input}' (known: {:?})",
                    catalog_inputs()
                )
            })?;
        if let Some(outputs) = entry.get("outputs").and_then(|v| v.as_array()) {
            route.outputs = outputs
                .iter()
                .map(|v| {
                    v.as_str()
                        .map(str::to_owned)
                        .context("route.outputs entries must be strings")
                })
                .collect::<Result<Vec<_>>>()?;
            if route.outputs.is_empty() {
                bail!("route.outputs for '{input}' must not be empty");
            }
        }
        if let Some(v) = entry.get("validate").and_then(|v| v.as_str()) {
            route.validate = parse_validate(v)?;
        }
        if let Some(v) = entry.get("class").and_then(|v| v.as_str()) {
            let class = parse_class(v)?;
            if class != route.class {
                bail!(
                    "route.class for '{input}' cannot change from {:?} to {:?}",
                    route.class,
                    class
                );
            }
        }
        if let Some(hz) = entry.get("max_rate_hz") {
            route.max_rate_hz = Some(
                hz.as_f64()
                    .context("route.max_rate_hz must be a number")?,
            );
        }
        if let Some(ms) = entry.get("freshness_ms") {
            route.freshness_ms = Some(
                ms.as_u64()
                    .context("route.freshness_ms must be an integer")?,
            );
        }
    }
    Ok(routes)
}

fn parse_class(value: &str) -> Result<DeliveryClass> {
    Ok(match value {
        "stream" => DeliveryClass::Stream,
        "snapshot" => DeliveryClass::Snapshot,
        "command" => DeliveryClass::Command,
        "collect" => DeliveryClass::Collect,
        "merge" => DeliveryClass::Merge,
        other => bail!("unknown delivery class '{other}'"),
    })
}

fn parse_validate(value: &str) -> Result<ValidateLevel> {
    Ok(match value {
        "none" => ValidateLevel::None,
        "identifier" => ValidateLevel::Identifier,
        "shallow" => ValidateLevel::Shallow,
        "full" => ValidateLevel::Full,
        other => bail!("unknown validate level '{other}'"),
    })
}

/// True when `payload` carries the expected FlatBuffers file_identifier.
pub fn has_file_identifier(payload: &[u8], id: &str) -> bool {
    let id = id.as_bytes();
    id.len() == 4 && payload.len() >= 8 && &payload[4..8] == id
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn default_table_includes_phase4_lanes() {
        let routes = default_routes();
        assert!(routes.len() >= 11);
        assert_eq!(routes[0].input, "vision_in");
        assert!(routes[0].uses_write_raw_from());
        assert!(routes.iter().any(|r| r.input == "exteroception_in"));
        assert!(routes.iter().any(|r| r.input == "audio_in"));
        assert!(routes.iter().any(|r| r.input == "tactile_in"));
        let exter = routes.iter().find(|r| r.input == "exteroception_in").unwrap();
        assert_eq!(exter.class, DeliveryClass::Stream);
        assert!(exter.multi_source);
        let aux = routes.iter().find(|r| r.input == "aux_command_in").unwrap();
        assert_eq!(aux.class, DeliveryClass::Snapshot);
        assert!(!aux.uses_write_raw_from());
        assert!(!routes.iter().any(|r| r.input == "lane_01_in"));
        assert!(!routes.iter().any(|r| r.input == "light_command"));
    }

    #[test]
    fn empty_config_uses_defaults() {
        let routes = routes_from_config(&json!({})).unwrap();
        assert_eq!(routes.len(), default_routes().len());
        let routes = routes_from_config(&json!({"routes": []})).unwrap();
        assert_eq!(routes.len(), default_routes().len());
    }

    #[test]
    fn config_can_override_validate_and_outputs() {
        let routes = routes_from_config(&json!({
            "routes": [{
                "input": "vision_in",
                "validate": "identifier",
                "outputs": ["vision_out"]
            }]
        }))
        .unwrap();
        let vision = routes.iter().find(|r| r.input == "vision_in").unwrap();
        assert_eq!(vision.validate, ValidateLevel::Identifier);
        assert_eq!(vision.outputs, vec!["vision_out".to_string()]);
        assert_eq!(vision.class, DeliveryClass::Stream);
    }

    #[test]
    fn config_rejects_unknown_input_and_class_change() {
        assert!(routes_from_config(&json!({"routes": [{"input": "audio"}]})).is_err());
        assert!(routes_from_config(&json!({
            "routes": [{"input": "vision_in", "class": "collect"}]
        }))
        .is_err());
    }

    #[test]
    fn file_identifier_checks_bytes_4_through_7() {
        let mut buf = vec![0u8; 8];
        buf[4..8].copy_from_slice(b"VSM1");
        assert!(has_file_identifier(&buf, "VSM1"));
        assert!(!has_file_identifier(&buf, "MOTR"));
        assert!(!has_file_identifier(&buf[..7], "VSM1"));
    }
}
