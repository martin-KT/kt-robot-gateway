use anyhow::{Context, Result};
use bytes::Bytes;
use flatbuffers::FlatBufferBuilder;

use crate::generated::proprioception_sample_generated::bow::data::{
    root_as_proprioception_sample, Joint, JointArgs, JointType, ProprioceptionSample,
    ProprioceptionSampleArgs,
};

pub const DATATYPE: &str = "kt/proprioception/proprioception_sample";
pub const FILE_IDENTIFIER: &str = "PROP";

pub fn empty() -> Bytes {
    let mut builder = FlatBufferBuilder::new();
    let sample = ProprioceptionSample::create(&mut builder, &ProprioceptionSampleArgs::default());
    builder.finish(sample, Some(FILE_IDENTIFIER));
    Bytes::copy_from_slice(builder.finished_data())
}

pub fn read(bytes: &[u8]) -> Result<ProprioceptionSample<'_>> {
    root_as_proprioception_sample(bytes).context("invalid ProprioceptionSample flatbuffer")
}

#[derive(Clone, Debug)]
pub struct RawJoint {
    pub name: String,
    pub joint_type: JointType,
    pub position: f32,
    pub velocity: f32,
    pub acceleration: f32,
    pub torque: f32,
    pub min: f32,
    pub max: f32,
    pub default_value: f32,
    pub temperature: f32,
    pub healthy: bool,
    pub mimic: bool,
    pub max_velocity: f32,
    pub max_acceleration: f32,
    pub max_torque: f32,
}

impl RawJoint {
    pub fn from_joint(joint: &Joint<'_>) -> Self {
        Self {
            name: joint.name().unwrap_or("").to_string(),
            joint_type: joint.joint_type(),
            position: joint.position(),
            velocity: joint.velocity(),
            acceleration: joint.acceleration(),
            torque: joint.torque(),
            min: joint.min(),
            max: joint.max(),
            default_value: joint.default_value(),
            temperature: joint.temperature(),
            healthy: joint.healthy(),
            mimic: joint.mimic(),
            max_velocity: joint.max_velocity(),
            max_acceleration: joint.max_acceleration(),
            max_torque: joint.max_torque(),
        }
    }
}

pub fn build_raw_joints(joints: &[RawJoint], emitted_unix_ns: u64) -> Bytes {
    let mut builder = FlatBufferBuilder::new();
    let mut joint_offsets = Vec::with_capacity(joints.len());
    for joint in joints {
        let name = builder.create_string(&joint.name);
        let offset = Joint::create(
            &mut builder,
            &JointArgs {
                name: Some(name),
                joint_type: joint.joint_type,
                position: joint.position,
                velocity: joint.velocity,
                acceleration: joint.acceleration,
                torque: joint.torque,
                min: joint.min,
                max: joint.max,
                default_value: joint.default_value,
                temperature: joint.temperature,
                healthy: joint.healthy,
                mimic: joint.mimic,
                max_velocity: joint.max_velocity,
                max_acceleration: joint.max_acceleration,
                max_torque: joint.max_torque,
            },
        );
        joint_offsets.push(offset);
    }
    let raw_joints = (!joint_offsets.is_empty()).then(|| builder.create_vector(&joint_offsets));
    let sample = ProprioceptionSample::create(
        &mut builder,
        &ProprioceptionSampleArgs {
            raw_joints,
            emitted_unix_ns,
            ..Default::default()
        },
    );
    builder.finish(sample, Some(FILE_IDENTIFIER));
    Bytes::copy_from_slice(builder.finished_data())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_round_trips() {
        let bytes = empty();
        let _sample = read(&bytes).unwrap();
    }
}
