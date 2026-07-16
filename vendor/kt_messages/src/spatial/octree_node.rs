use anyhow::{Context, Result};
use bytes::Bytes;
use flatbuffers::FlatBufferBuilder;

use crate::generated::octree_node_generated::bow::data::{
    root_as_octree_node, OctreeNode, OctreeNodeArgs,
};

pub const DATATYPE: &str = "kt/spatial/octree_node";
pub const FILE_IDENTIFIER: &str = "OCTN";

pub fn empty() -> Bytes {
    let mut builder = FlatBufferBuilder::new();
    let sample = OctreeNode::create(&mut builder, &OctreeNodeArgs::default());
    builder.finish(sample, Some(FILE_IDENTIFIER));
    Bytes::copy_from_slice(builder.finished_data())
}

pub fn read(bytes: &[u8]) -> Result<OctreeNode<'_>> {
    root_as_octree_node(bytes).context("invalid OctreeNode flatbuffer")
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
