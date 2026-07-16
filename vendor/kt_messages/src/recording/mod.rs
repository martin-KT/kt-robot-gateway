use anyhow::{Context, Result};
use bytes::Bytes;
use flatbuffers::FlatBufferBuilder;

use crate::generated::recording_generated::bow::data::{
    root_as_recording, Recording, RecordingArgs,
};

pub const DATATYPE: &str = "kt/recording/recording";
pub const FILE_IDENTIFIER: &str = "RECD";

pub fn empty() -> Bytes {
    let mut builder = FlatBufferBuilder::new();
    let sample = Recording::create(&mut builder, &RecordingArgs::default());
    builder.finish(sample, Some(FILE_IDENTIFIER));
    Bytes::copy_from_slice(builder.finished_data())
}

pub fn read(bytes: &[u8]) -> Result<Recording<'_>> {
    root_as_recording(bytes).context("invalid Recording flatbuffer")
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
