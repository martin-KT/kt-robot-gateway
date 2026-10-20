use anyhow::{bail, Context, Result};
use kt_messages::raw::{
    element_array_generated::kt::messages::element_array as elements,
    motor_sample_generated::kt::messages::motor_sample as motor,
    node_metrics_generated::kt::messages::node_metrics as metrics,
    proprioception_sample_generated::kt::messages::proprioception_sample as proprio,
    vision_sample_generated::kt::messages::vision_sample as vision,
};
use std::{
    collections::BTreeMap,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

pub struct Relay {
    video: BTreeMap<String, Vec<u8>>,
    metrics: BTreeMap<String, Vec<u8>>,
    proprioception: BTreeMap<String, Vec<u8>>,
    command: Vec<u8>,
    last_video: BTreeMap<String, Instant>,
    stale_after_ms: u128,
    disconnected_after_ms: u128,
}

impl Default for Relay {
    fn default() -> Self {
        let setting = |key, default| {
            std::env::var(key)
                .ok()
                .and_then(|v| v.parse::<u128>().ok())
                .unwrap_or(default)
        };
        Self {
            video: BTreeMap::new(),
            metrics: BTreeMap::new(),
            proprioception: BTreeMap::new(),
            command: Vec::new(),
            last_video: BTreeMap::new(),
            stale_after_ms: setting("KT_STALE_AFTER_MS", 1200),
            disconnected_after_ms: setting("KT_DISCONNECTED_AFTER_MS", 3000),
        }
    }
}

impl Relay {
    pub fn begin_batch(&mut self, channel: &str) {
        // Video is a delta stream: replaying cached compressed frames from
        // other cameras can corrupt decoder state. Metrics/proprioception are snapshots.
        if channel == "vision" {
            self.video.clear();
        }
    }

    pub fn accept(&mut self, channel: &str, source: &str, payload: &[u8]) -> Result<()> {
        if source.trim().is_empty() {
            bail!("empty SDK source identifier");
        }
        match channel {
            "vision" => {
                let sample =
                    vision::root_as_image_sample(payload).context("invalid ImageSample")?;
                if sample.data().is_none() {
                    bail!("ImageSample has no data");
                }
                self.video.insert(source.to_owned(), payload.to_vec());
                self.last_video.insert(source.to_owned(), Instant::now());
            }
            "metrics_in" => {
                let sample = metrics::root_as_node_metrics_sample(payload)
                    .context("invalid NodeMetricsSample")?;
                if sample.node_id().is_none() {
                    bail!("NodeMetricsSample has no node_id");
                }
                self.metrics.insert(source.to_owned(), payload.to_vec());
            }
            "proprioception_in" => {
                let sample = proprio::root_as_proprioception_sample(payload)
                    .context("invalid ProprioceptionSample")?;
                let has_raw = sample.raw_joints().map(|v| !v.is_empty()).unwrap_or(false);
                let has_effector = sample
                    .effectors()
                    .map(|v| {
                        v.iter()
                            .any(|e| e.joint_array().map(|j| !j.is_empty()).unwrap_or(false))
                    })
                    .unwrap_or(false);
                if !has_raw && !has_effector {
                    bail!("ProprioceptionSample has no joints");
                }
                self.proprioception
                    .insert(source.to_owned(), payload.to_vec());
            }
            "locomotion" => {
                motor::root_as_motor_sample(payload).context("invalid MotorSample")?;
                self.command = payload.to_vec();
            }
            _ => bail!("undeclared relay input: {channel}"),
        }
        Ok(())
    }

    pub fn output(&self, channel: &str) -> Result<Vec<u8>> {
        match channel {
            "vision" => collection("kt/vision/image_sample", &self.video),
            "metrics_in" => collection("kt/observability/node_metrics", &self.metrics),
            "locomotion" => Ok(self.command.clone()),
            "proprioception_in" => {
                let mut joints = Vec::new();
                for payload in self.proprioception.values() {
                    let sample = proprio::root_as_proprioception_sample(payload)?;
                    if let Some(raw) = sample.raw_joints() {
                        joints.extend(raw.iter().map(|j| j.unpack()));
                    }
                    if let Some(effectors) = sample.effectors() {
                        for effector in effectors {
                            if let Some(raw) = effector.joint_array() {
                                joints.extend(raw.iter().map(|j| j.unpack()));
                            }
                        }
                    }
                }
                let mut value = proprio::ProprioceptionSampleT::default();
                value.raw_joints = Some(joints);
                value.emitted_unix_ns = unix_time_ns();
                let mut builder = flatbuffers::FlatBufferBuilder::new();
                let root = value.pack(&mut builder);
                proprio::finish_proprioception_sample_buffer(&mut builder, root);
                Ok(builder.finished_data().to_vec())
            }
            _ => bail!("undeclared relay input: {channel}"),
        }
    }

    pub fn status(&self) -> Result<Vec<u8>> {
        let records:Vec<_>=self.last_video.iter().map(|(source,last)| {
            let age=last.elapsed().as_millis();
            serde_json::json!({"stream_id":source,"label":source,"status":if age>=self.disconnected_after_ms {"disconnected"}else if age>=self.stale_after_ms {"stale"}else{"connected"},"last_ok_ms_ago":age,"last_error":null})
        }).collect();
        Ok(serde_json::to_vec(&records)?)
    }
}

fn unix_time_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        .min(u64::MAX as u128) as u64
}

fn collection(datatype: &str, samples: &BTreeMap<String, Vec<u8>>) -> Result<Vec<u8>> {
    let mut builder = flatbuffers::FlatBufferBuilder::new();
    let datatype = builder.create_string(datatype);
    let mut items = Vec::new();
    for (source, payload) in samples {
        let source = builder.create_string(source);
        let payload = builder.create_vector(payload);
        items.push(elements::Element::create(
            &mut builder,
            &elements::ElementArgs {
                source_id: Some(source),
                payload: Some(payload),
            },
        ));
    }
    let items = builder.create_vector(&items);
    let root = elements::ElementArray::create(
        &mut builder,
        &elements::ElementArrayArgs {
            element_datatype: Some(datatype),
            elements: Some(items),
        },
    );
    elements::finish_element_array_buffer(&mut builder, root);
    Ok(builder.finished_data().to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn image(data: &[u8]) -> Vec<u8> {
        let mut b = flatbuffers::FlatBufferBuilder::new();
        let data = b.create_vector(data);
        let s = vision::ImageSample::create(
            &mut b,
            &vision::ImageSampleArgs {
                data: Some(data),
                ..Default::default()
            },
        );
        vision::finish_image_sample_buffer(&mut b, s);
        b.finished_data().to_vec()
    }
    #[test]
    fn aggregates_sources_preserving_exact_payload_bytes() {
        let mut r = Relay::default();
        let a = image(b"a\0\xff");
        let b = image(b"camera-b");
        r.accept("vision", "cam-b", &b).unwrap();
        r.accept("vision", "cam-a", &a).unwrap();
        let bytes = r.output("vision").unwrap();
        let sample = elements::root_as_element_array(&bytes).unwrap();
        assert_eq!(sample.element_datatype(), Some("kt/vision/image_sample"));
        let items = sample.elements().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items.get(0).source_id(), Some("cam-a"));
        assert_eq!(items.get(0).payload().unwrap().bytes(), a);
        assert_eq!(items.get(1).payload().unwrap().bytes(), b);
    }
    #[test]
    fn video_batch_does_not_replay_other_cameras() {
        let mut r = Relay::default();
        r.accept("vision", "a", &image(b"first-a")).unwrap();
        r.accept("vision", "b", &image(b"first-b")).unwrap();
        r.begin_batch("vision");
        r.accept("vision", "a", &image(b"next-a")).unwrap();
        let bytes = r.output("vision").unwrap();
        let array = elements::root_as_element_array(&bytes).unwrap();
        assert_eq!(array.elements().unwrap().len(), 1);
        assert_eq!(array.elements().unwrap().get(0).source_id(), Some("a"));
        assert_eq!(r.last_video.len(), 2);
    }

    #[test]
    fn rejected_samples_do_not_replace_valid_state() {
        let mut r = Relay::default();
        r.accept("vision", "cam", &image(b"valid")).unwrap();
        let before = r.output("vision").unwrap();
        for (ch, id) in [
            ("vision", "cam"),
            ("metrics_in", "cam"),
            ("locomotion", "cam"),
            ("proprioception_in", "cam"),
            ("unknown", "cam"),
            ("vision", ""),
        ] {
            assert!(r.accept(ch, id, b"bad").is_err());
        }
        assert_eq!(r.output("vision").unwrap(), before);
    }
    #[test]
    fn motor_relay_does_not_reencode_commands() {
        let mut b = flatbuffers::FlatBufferBuilder::new();
        let s = motor::MotorSample::create(&mut b, &Default::default());
        motor::finish_motor_sample_buffer(&mut b, s);
        let bytes = b.finished_data();
        let mut r = Relay::default();
        r.accept("locomotion", "default", bytes).unwrap();
        assert_eq!(r.output("locomotion").unwrap(), bytes);
    }
    #[test]
    fn proprioception_combines_sources_without_legacy_runtime() {
        let mut r = Relay::default();
        for source in ["a", "b"] {
            let mut joint = proprio::JointT::default();
            joint.name = Some(source.into());
            let mut value = proprio::ProprioceptionSampleT::default();
            value.raw_joints = Some(vec![joint]);
            let mut b = flatbuffers::FlatBufferBuilder::new();
            let root = value.pack(&mut b);
            proprio::finish_proprioception_sample_buffer(&mut b, root);
            r.accept("proprioception_in", source, b.finished_data())
                .unwrap();
        }
        let bytes = r.output("proprioception_in").unwrap();
        assert_eq!(
            proprio::root_as_proprioception_sample(&bytes)
                .unwrap()
                .raw_joints()
                .unwrap()
                .len(),
            2
        );
    }
}
