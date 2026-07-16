use crate::generated::blob_sample_generated::bow::data::{
    root_as_blob_sample, BlobSample, BlobSampleArgs,
};
use anyhow::{Context, Result};
use bytes::Bytes;
use flatbuffers::FlatBufferBuilder;
pub const DATATYPE: &str = "kt/common/blob_sample";
pub const FILE_IDENTIFIER: &str = "BLOB";
pub fn empty() -> Bytes {
    let mut builder = FlatBufferBuilder::new();
    let root = BlobSample::create(&mut builder, &BlobSampleArgs::default());
    builder.finish(root, Some(FILE_IDENTIFIER));
    Bytes::copy_from_slice(builder.finished_data())
}
pub fn read(bytes: &[u8]) -> Result<BlobSample<'_>> {
    root_as_blob_sample(bytes).context("invalid BlobSample flatbuffer")
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trip() {
        let b = empty();
        let _ = read(&b).unwrap();
    }
}
