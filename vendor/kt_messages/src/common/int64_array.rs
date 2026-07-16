use crate::generated::int64_array_generated::bow::data::{
    root_as_int_64_array, Int64Array, Int64ArrayArgs,
};
use anyhow::{Context, Result};
use bytes::Bytes;
use flatbuffers::FlatBufferBuilder;
pub const DATATYPE: &str = "kt/common/int64_array";
pub const FILE_IDENTIFIER: &str = "I64A";
pub fn build(values: &[i64]) -> Bytes {
    let mut builder = FlatBufferBuilder::with_capacity(values.len() * 8 + 64);
    let data = builder.create_vector(values);
    let root = Int64Array::create(&mut builder, &Int64ArrayArgs { data: Some(data) });
    builder.finish(root, Some(FILE_IDENTIFIER));
    Bytes::copy_from_slice(builder.finished_data())
}
pub fn read(bytes: &[u8]) -> Result<Int64Array<'_>> {
    root_as_int_64_array(bytes).context("invalid Int64Array flatbuffer")
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trip() {
        let b = build(&[1, 2]);
        let a = read(&b).unwrap();
        assert_eq!(a.data().unwrap().iter().collect::<Vec<_>>(), vec![1, 2]);
    }
}
