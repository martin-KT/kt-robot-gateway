use anyhow::{Context, Result};
use bytes::Bytes;
use flatbuffers::FlatBufferBuilder;

use crate::generated::interoception_sample_generated::bow::data::{
    root_as_interoception_sample, InteroceptionSample, InteroceptionSampleArgs,
};

pub const DATATYPE: &str = "kt/interoception/interoception_sample";
pub const FILE_IDENTIFIER: &str = "INTR";

pub fn empty() -> Bytes {
    let mut builder = FlatBufferBuilder::new();
    let sample = InteroceptionSample::create(&mut builder, &InteroceptionSampleArgs::default());
    builder.finish(sample, Some(FILE_IDENTIFIER));
    Bytes::copy_from_slice(builder.finished_data())
}

pub fn read(bytes: &[u8]) -> Result<InteroceptionSample<'_>> {
    root_as_interoception_sample(bytes).context("invalid InteroceptionSample flatbuffer")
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
