use anyhow::Result;
use bytes::Bytes;
use flatbuffers::FlatBufferBuilder;

use crate::generated::int64_value_generated::kt::messages::scalar::{
    root_as_int_64_value, Int64Value, Int64ValueArgs,
};

pub const DATATYPE: &str = "kt/common/int64_value";

pub fn read(bytes: &[u8]) -> Result<i64> {
    let value = root_as_int_64_value(bytes)?;
    Ok(value.value())
}

pub fn build(value: i64) -> Bytes {
    let mut builder = FlatBufferBuilder::new();
    let offset = Int64Value::create(&mut builder, &Int64ValueArgs { value });
    builder.finish(offset, None);
    Bytes::copy_from_slice(builder.finished_data())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn int64_value_round_trips() {
        let bytes = build(42);
        assert_eq!(read(&bytes).unwrap(), 42);
    }
}
