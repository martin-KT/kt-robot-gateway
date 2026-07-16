use std::collections::BTreeSet;

use crate::generated::element_array_generated::bow::data::{
    root_as_element_array, Element, ElementArgs, ElementArray, ElementArrayArgs,
};
use anyhow::{bail, Context, Result};
use bytes::Bytes;
use flatbuffers::FlatBufferBuilder;

pub const DATATYPE: &str = "kt/common/element_array";
pub const FILE_IDENTIFIER: &str = "ELAR";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ElementArrayItem {
    pub source_id: String,
    pub payload: Bytes,
}

impl ElementArrayItem {
    pub fn new(source_id: impl Into<String>, payload: impl Into<Bytes>) -> Result<Self> {
        let source_id = source_id.into();
        let source_id = source_id.trim();
        if source_id.is_empty() {
            bail!("ElementArray source_id must not be empty");
        }
        Ok(Self {
            source_id: source_id.to_string(),
            payload: payload.into(),
        })
    }
}

pub fn build(
    element_datatype: impl AsRef<str>,
    items: impl IntoIterator<Item = ElementArrayItem>,
) -> Result<Bytes> {
    let element_datatype = element_datatype.as_ref().trim();
    if element_datatype.is_empty() {
        bail!("ElementArray element_datatype must not be empty");
    }
    if element_datatype.starts_with("[]") || element_datatype.contains("[]") {
        bail!("ElementArray element_datatype must be scalar, got '{element_datatype}'");
    }

    let items = items.into_iter().collect::<Vec<_>>();
    let mut seen = BTreeSet::new();
    for item in &items {
        if item.source_id.trim().is_empty() {
            bail!("ElementArray source_id must not be empty");
        }
        if !seen.insert(item.source_id.as_str()) {
            bail!(
                "ElementArray contains duplicate source_id '{}'",
                item.source_id
            );
        }
    }

    let mut builder = FlatBufferBuilder::new();
    let element_datatype = builder.create_string(element_datatype);
    let mut element_offsets = Vec::with_capacity(items.len());
    for item in &items {
        let source_id = builder.create_string(item.source_id.as_str());
        let payload = builder.create_vector(item.payload.as_ref());
        element_offsets.push(Element::create(
            &mut builder,
            &ElementArgs {
                source_id: Some(source_id),
                payload: Some(payload),
            },
        ));
    }
    let elements = builder.create_vector(&element_offsets);
    let root = ElementArray::create(
        &mut builder,
        &ElementArrayArgs {
            element_datatype: Some(element_datatype),
            elements: Some(elements),
        },
    );
    builder.finish(root, Some(FILE_IDENTIFIER));
    Ok(Bytes::copy_from_slice(builder.finished_data()))
}

pub fn read(bytes: &[u8]) -> Result<ElementArray<'_>> {
    root_as_element_array(bytes).context("invalid ElementArray flatbuffer")
}

pub fn element_datatype(bytes: &[u8]) -> Result<&str> {
    read(bytes)?
        .element_datatype()
        .context("ElementArray missing element_datatype")
}

pub fn items(bytes: &[u8]) -> Result<Vec<ElementArrayItem>> {
    let array = read(bytes)?;
    let elements = array.elements().context("ElementArray missing elements")?;
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(elements.len());
    for element in elements {
        let source_id = element
            .source_id()
            .context("ElementArray element missing source_id")?;
        if source_id.trim().is_empty() {
            bail!("ElementArray source_id must not be empty");
        }
        if !seen.insert(source_id.to_string()) {
            bail!("ElementArray contains duplicate source_id '{source_id}'");
        }
        let payload = element
            .payload()
            .context("ElementArray element missing payload")?;
        out.push(ElementArrayItem {
            source_id: source_id.to_string(),
            payload: Bytes::copy_from_slice(payload.bytes()),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_element_array() {
        let bytes = build(
            "kt/vision/image_sample",
            vec![
                ElementArrayItem::new("front", Bytes::from_static(b"a")).unwrap(),
                ElementArrayItem::new("wrist", Bytes::from_static(b"bc")).unwrap(),
            ],
        )
        .unwrap();
        assert_eq!(element_datatype(&bytes).unwrap(), "kt/vision/image_sample");
        let parsed = items(&bytes).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].source_id, "front");
        assert_eq!(parsed[0].payload, Bytes::from_static(b"a"));
        assert_eq!(parsed[1].source_id, "wrist");
        assert_eq!(parsed[1].payload, Bytes::from_static(b"bc"));
    }

    #[test]
    fn rejects_invalid_envelope_metadata() {
        assert!(build("", Vec::new()).is_err());
        assert!(build("[]kt/vision/image_sample", Vec::new()).is_err());
        assert!(ElementArrayItem::new(" ", Bytes::new()).is_err());
        assert!(build(
            "kt/vision/image_sample",
            vec![
                ElementArrayItem::new("front", Bytes::new()).unwrap(),
                ElementArrayItem::new("front", Bytes::new()).unwrap(),
            ],
        )
        .is_err());
    }
}
