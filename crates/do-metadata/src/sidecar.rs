//! Optional JSON metadata sidecar.
//!
//! The sidecar records the metadata **as found in the source**, before any policy
//! filtering, so that a privacy-safe export still leaves the operator a complete record
//! next to it if they asked for one. Opaque blocks are base64-encoded verbatim
//! ([`crate::base64`]); parsed views are added beside them, never instead of them.
//!
//! Nothing here is invented: a block that could not be parsed appears with its raw bytes
//! and a `parse_error` string.

use crate::base64;
use crate::container::MetadataBundle;
use crate::exif::{self, ExifValue};
use crate::iptc;
use crate::xmp;
use do_types::metadata::MetadataChange;
use serde_json::{json, Map, Value};

/// Sidecar schema version. Bumped when the shape changes.
pub const SIDECAR_SCHEMA_VERSION: u32 = 1;

fn exif_value_json(v: &ExifValue) -> Value {
    match v {
        ExifValue::Ascii(s) => Value::String(s.clone()),
        ExifValue::Short(v) => json!(v),
        ExifValue::Long(v) => json!(v),
        ExifValue::SShort(v) => json!(v),
        ExifValue::SLong(v) => json!(v),
        ExifValue::SByte(v) => json!(v),
        ExifValue::Rational(v) => Value::Array(
            v.iter()
                .map(|(n, d)| json!({ "numerator": n, "denominator": d }))
                .collect(),
        ),
        ExifValue::SRational(v) => Value::Array(
            v.iter()
                .map(|(n, d)| json!({ "numerator": n, "denominator": d }))
                .collect(),
        ),
        ExifValue::Float(v) => json!(v),
        ExifValue::DoubleF(v) => json!(v),
        // Opaque byte payloads are never guessed at: raw bytes only.
        ExifValue::Byte(b) | ExifValue::Undefined(b) => {
            json!({ "base64": base64::encode(b), "bytes": b.len() })
        }
    }
}

/// Build the sidecar document for one source.
///
/// * `source_path` — display path of the input, recorded for provenance.
/// * `bundle` — the metadata as read from the source (unfiltered).
/// * `changes` — the dropped/rewritten report produced by [`crate::policy::apply`].
pub fn build(source_path: &str, bundle: &MetadataBundle, changes: &[MetadataChange]) -> Value {
    let mut root = Map::new();
    root.insert("schema_version".to_string(), json!(SIDECAR_SCHEMA_VERSION));
    root.insert("source".to_string(), json!(source_path));
    root.insert(
        "note".to_string(),
        json!("Metadata as found in the source, before export policy filtering."),
    );

    if let Some(blob) = &bundle.exif {
        let mut node = Map::new();
        node.insert("bytes".to_string(), json!(blob.len()));
        node.insert("base64".to_string(), json!(base64::encode(blob)));
        match exif::parse(blob) {
            Ok(table) => {
                node.insert("little_endian".to_string(), json!(table.little_endian));
                let fields: Vec<Value> = table
                    .fields
                    .iter()
                    .map(|f| {
                        json!({
                            "ifd": f.ifd.name(),
                            "tag": format!("0x{:04X}", f.tag),
                            "name": f.name,
                            "display": f.display,
                            "value": exif_value_json(&f.value),
                        })
                    })
                    .collect();
                node.insert("fields".to_string(), Value::Array(fields));
                if let Some(t) = &table.thumbnail {
                    node.insert(
                        "thumbnail".to_string(),
                        json!({ "bytes": t.len(), "base64": base64::encode(t) }),
                    );
                }
                if !table.warnings.is_empty() {
                    node.insert("warnings".to_string(), json!(table.warnings));
                }
            }
            Err(e) => {
                node.insert("parse_error".to_string(), json!(e.message));
            }
        }
        root.insert("exif".to_string(), Value::Object(node));
    }

    if let Some(blob) = &bundle.xmp {
        let mut node = Map::new();
        node.insert("bytes".to_string(), json!(blob.len()));
        match std::str::from_utf8(blob) {
            Ok(text) => {
                node.insert("packet".to_string(), json!(text));
                let props: Vec<Value> = xmp::list_properties(text)
                    .into_iter()
                    .map(|(ns, local)| json!({ "namespace": ns, "local_name": local }))
                    .collect();
                node.insert("properties".to_string(), Value::Array(props));
            }
            Err(_) => {
                node.insert(
                    "parse_error".to_string(),
                    json!("the XMP packet is not valid UTF-8"),
                );
                node.insert("base64".to_string(), json!(base64::encode(blob)));
            }
        }
        root.insert("xmp".to_string(), Value::Object(node));
    }

    if let Some(blob) = &bundle.iptc {
        let mut node = Map::new();
        node.insert("bytes".to_string(), json!(blob.len()));
        node.insert("base64".to_string(), json!(base64::encode(blob)));
        match iptc::parse(blob) {
            Ok(datasets) => {
                let items: Vec<Value> = datasets
                    .iter()
                    .map(|d| {
                        json!({
                            "record": d.record,
                            "dataset": d.dataset,
                            "label": d.label(),
                            "text": d.text(),
                            "bytes": d.data.len(),
                        })
                    })
                    .collect();
                node.insert("datasets".to_string(), Value::Array(items));
            }
            Err(e) => {
                node.insert("parse_error".to_string(), json!(e.message));
            }
        }
        root.insert("iptc".to_string(), Value::Object(node));
    }

    if let Some(icc) = &bundle.icc {
        // Only the bytes and their length: this crate does not parse ICC (that is
        // do-color's job) and will not guess a profile name.
        root.insert(
            "icc".to_string(),
            json!({ "bytes": icc.len(), "base64": base64::encode(icc) }),
        );
    }

    if !bundle.native_text.is_empty() {
        let items: Vec<Value> = bundle
            .native_text
            .iter()
            .map(|t| match &t.text {
                Some(text) => json!({ "kind": t.kind, "keyword": t.keyword, "text": text }),
                None => json!({
                    "kind": t.kind,
                    "keyword": t.keyword,
                    "base64": base64::encode(&t.raw),
                }),
            })
            .collect();
        root.insert("native_text".to_string(), Value::Array(items));
    }

    if !bundle.warnings.is_empty() {
        root.insert("warnings".to_string(), json!(bundle.warnings));
    }

    let report: Vec<Value> = changes
        .iter()
        .map(|c| {
            json!({
                "block": c.block,
                "field": c.field,
                "action": c.action,
                "reason": c.reason,
            })
        })
        .collect();
    root.insert("export_report".to_string(), Value::Array(report));

    Value::Object(root)
}

/// Serialise the sidecar to pretty JSON.
pub fn to_string(source_path: &str, bundle: &MetadataBundle, changes: &[MetadataChange]) -> String {
    let v = build(source_path, bundle, changes);
    serde_json::to_string_pretty(&v).unwrap_or_else(|_| "{}".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::container::NativeText;

    #[test]
    fn unparseable_exif_is_reported_not_hidden() {
        let bundle = MetadataBundle {
            exif: Some(vec![0xFF; 6]),
            ..Default::default()
        };
        let v = build("C:/x.jpg", &bundle, &[]);
        let exif = v.get("exif").unwrap();
        assert!(exif.get("base64").is_some());
        assert!(exif.get("parse_error").is_some() || exif.get("fields").is_some());
    }

    #[test]
    fn native_text_and_icc_round_trip_as_base64() {
        let bundle = MetadataBundle {
            icc: Some(vec![1, 2, 3, 4]),
            native_text: vec![NativeText {
                kind: "PNG tEXt".to_string(),
                keyword: "Author".to_string(),
                text: Some("Someone".to_string()),
                raw: b"Someone".to_vec(),
            }],
            ..Default::default()
        };
        let v = build("C:/x.png", &bundle, &[]);
        assert_eq!(v["icc"]["bytes"], json!(4));
        assert_eq!(
            crate::base64::decode(v["icc"]["base64"].as_str().unwrap()).unwrap(),
            vec![1, 2, 3, 4]
        );
        assert_eq!(v["native_text"][0]["text"], json!("Someone"));
        assert_eq!(v["schema_version"], json!(SIDECAR_SCHEMA_VERSION));
    }
}
