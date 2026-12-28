//! XMP packet editing as an **XML document edit**.
//!
//! No XML crate is in the pinned dependency set, so this module contains a small,
//! purpose-built XML scanner and rewriter. It is deliberately narrow: it understands
//! exactly what an XMP packet contains (processing instructions, comments, CDATA,
//! elements with namespace-prefixed names, and attributes) and edits the document
//! structurally rather than with regular expressions.
//!
//! What it does:
//!
//! * Resolves `xmlns:` prefixes to namespace URIs with a proper scope stack, so
//!   `<ns1:Latitude>` is classified by the URI `ns1` is bound to, not by its spelling.
//! * Removes a property expressed as an **element** by skipping its whole subtree.
//! * Removes a property expressed as an **attribute** on `rdf:Description` (the compact
//!   form) by dropping that attribute.
//! * Rewrites `tiff:Orientation`, `tiff:ImageWidth`/`ImageLength`,
//!   `exif:PixelXDimension`/`PixelYDimension` and `tiff:XResolution`/`YResolution`
//!   in either form.
//! * Leaves every byte it is not asked to change exactly as it was, including unknown
//!   namespaces, whitespace and the `<?xpacket?>` wrapper.
//!
//! What it does not do: it is not a general XML processor. It does not resolve entities
//! beyond leaving them untouched, does not normalise attribute order, and does not
//! validate the RDF model. Those are not needed to keep or drop properties.

use std::collections::HashMap;

/// A scanned XML token with its exact source text.
#[derive(Debug, Clone, PartialEq)]
enum Token<'a> {
    /// Character data, comment, PI, CDATA or doctype: copied verbatim.
    Verbatim(&'a str),
    /// `<name attrs>`.
    Start {
        /// Full source text.
        raw: &'a str,
        /// Qualified name.
        name: &'a str,
        /// Attribute (name, value, whole `name="value"` source span).
        attrs: Vec<(&'a str, &'a str)>,
    },
    /// `<name attrs/>`.
    Empty {
        /// Full source text.
        raw: &'a str,
        /// Qualified name.
        name: &'a str,
        /// Attributes.
        attrs: Vec<(&'a str, &'a str)>,
    },
    /// `</name>`.
    End {
        /// Full source text.
        raw: &'a str,
        /// Qualified name.
        name: &'a str,
    },
}

fn split_qname(qname: &str) -> (Option<&str>, &str) {
    match qname.split_once(':') {
        Some((p, l)) => (Some(p), l),
        None => (None, qname),
    }
}

/// Parse the attributes inside a tag body (everything after the element name).
fn parse_attrs(body: &str) -> Vec<(&str, &str)> {
    let mut out = Vec::new();
    let bytes = body.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let name_start = i;
        while i < bytes.len() && bytes[i] != b'=' && !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || name_start == i {
            break;
        }
        let name = &body[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1; // '='
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let quote = bytes[i];
        if quote != b'"' && quote != b'\'' {
            break;
        }
        i += 1;
        let value_start = i;
        while i < bytes.len() && bytes[i] != quote {
            i += 1;
        }
        let value = &body[value_start..i.min(bytes.len())];
        if i < bytes.len() {
            i += 1; // closing quote
        }
        out.push((name, value));
    }
    out
}

/// Scan a document into tokens. Never fails: anything unrecognised becomes `Verbatim`.
fn scan(doc: &str) -> Vec<Token<'_>> {
    let mut out = Vec::new();
    let bytes = doc.as_bytes();
    let mut i = 0;
    let mut text_start = 0;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        // Flush pending text.
        if text_start < i {
            out.push(Token::Verbatim(&doc[text_start..i]));
        }
        let rest = &doc[i..];
        // Comment / CDATA / doctype / PI: copy up to their own terminator.
        let (skip_to, verbatim) = if rest.starts_with("<!--") {
            (rest.find("-->").map(|p| p + 3), true)
        } else if rest.starts_with("<![CDATA[") {
            (rest.find("]]>").map(|p| p + 3), true)
        } else if rest.starts_with("<?") {
            (rest.find("?>").map(|p| p + 2), true)
        } else if rest.starts_with("<!") {
            (rest.find('>').map(|p| p + 1), true)
        } else {
            (rest.find('>').map(|p| p + 1), false)
        };
        let Some(len) = skip_to else {
            // Unterminated: the remainder is text.
            out.push(Token::Verbatim(rest));
            return out;
        };
        let raw = &rest[..len];
        if verbatim {
            out.push(Token::Verbatim(raw));
        } else {
            let inner = raw
                .trim_start_matches('<')
                .trim_end_matches('>')
                .trim_end_matches('/');
            if let Some(stripped) = inner.strip_prefix('/') {
                out.push(Token::End {
                    raw,
                    name: stripped.trim(),
                });
            } else {
                let inner = inner.trim();
                let (name, body) = match inner.find(|c: char| c.is_ascii_whitespace()) {
                    Some(p) => (&inner[..p], &inner[p..]),
                    None => (inner, ""),
                };
                let attrs = parse_attrs(body);
                if raw.trim_end_matches('>').trim_end().ends_with('/') {
                    out.push(Token::Empty { raw, name, attrs });
                } else {
                    out.push(Token::Start { raw, name, attrs });
                }
            }
        }
        i += len;
        text_start = i;
    }
    if text_start < bytes.len() {
        out.push(Token::Verbatim(&doc[text_start..]));
    }
    out
}

/// One rewrite instruction: set the property with this namespace/local name to this value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XmpRewrite {
    /// Namespace URI.
    pub ns: String,
    /// Local name.
    pub local: String,
    /// New value (plain text; XML-escaped on write).
    pub value: String,
}

/// The decision the caller makes for one property.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XmpDecision {
    /// Leave it alone.
    Keep,
    /// Remove it.
    Drop,
}

/// Report of one property the editor touched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XmpTouched {
    /// Namespace URI.
    pub ns: String,
    /// Local name.
    pub local: String,
    /// Prefix as written in the document.
    pub prefix: String,
    /// True if it was dropped, false if rewritten.
    pub dropped: bool,
}

fn escape_attr(v: &str) -> String {
    v.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Namespace scope stack.
struct Scopes {
    stack: Vec<HashMap<String, String>>,
}

impl Scopes {
    fn new() -> Self {
        let mut root = HashMap::new();
        // The two prefixes every XMP packet relies on, pre-bound so a packet that omits
        // the declaration (technically invalid but seen in the wild) still resolves.
        root.insert(
            "rdf".to_string(),
            "http://www.w3.org/1999/02/22-rdf-syntax-ns#".to_string(),
        );
        root.insert("x".to_string(), "adobe:ns:meta/".to_string());
        Self { stack: vec![root] }
    }
    fn push(&mut self, attrs: &[(&str, &str)]) {
        let mut frame = self.stack.last().cloned().unwrap_or_default();
        for (name, value) in attrs {
            if let Some(prefix) = name.strip_prefix("xmlns:") {
                frame.insert(prefix.to_string(), (*value).to_string());
            } else if *name == "xmlns" {
                frame.insert(String::new(), (*value).to_string());
            }
        }
        self.stack.push(frame);
    }
    fn pop(&mut self) {
        if self.stack.len() > 1 {
            self.stack.pop();
        }
    }
    /// Resolve a prefix in the *current* scope (used for a tag's own name, which is
    /// resolved against the scope that includes its own declarations).
    fn resolve(&self, prefix: Option<&str>) -> Option<&str> {
        let frame = self.stack.last()?;
        frame.get(prefix.unwrap_or("")).map(|s| s.as_str())
    }
}

/// Edit an XMP packet.
///
/// `decide(ns, local) -> XmpDecision` is called for every element and every namespaced
/// attribute; `rewrites` are applied to whichever form each property appears in, and
/// appended to `rdf:Description` if the property is absent but a rewrite is requested.
///
/// Returns the new document and the list of properties touched.
pub fn edit(
    doc: &str,
    decide: &dyn Fn(&str, &str) -> XmpDecision,
    rewrites: &[XmpRewrite],
) -> (String, Vec<XmpTouched>) {
    // Pre-pass: which rewrite targets already exist in the packet? Only the absent ones
    // are appended to `rdf:Description`; otherwise a property stored as an element further
    // down would be written twice.
    let present_props = list_properties(doc);
    let present: Vec<bool> = rewrites
        .iter()
        .map(|r| {
            present_props
                .iter()
                .any(|(ns, local)| ns == &r.ns && local == &r.local)
        })
        .collect();

    let tokens = scan(doc);
    let mut out = String::with_capacity(doc.len());
    let mut touched: Vec<XmpTouched> = Vec::new();
    let mut scopes = Scopes::new();
    // When > 0 we are inside a dropped subtree and emit nothing.
    let mut skip_depth: usize = 0;
    let mut skip_name: Option<String> = None;
    let mut applied: Vec<usize> = Vec::new();

    let mut i = 0;
    while i < tokens.len() {
        let token = &tokens[i];
        i += 1;
        if skip_depth > 0 {
            match token {
                Token::Start { name, .. } => {
                    if Some(name.to_string()) == skip_name {
                        skip_depth += 1;
                    }
                }
                Token::End { name, .. } if Some(name.to_string()) == skip_name => {
                    skip_depth -= 1;
                    if skip_depth == 0 {
                        skip_name = None;
                    }
                }
                _ => {}
            }
            continue;
        }

        match token {
            Token::Verbatim(text) => out.push_str(text),
            Token::End { raw, name } => {
                let _ = name;
                scopes.pop();
                out.push_str(raw);
            }
            Token::Start { raw, name, attrs } | Token::Empty { raw, name, attrs } => {
                let empty = matches!(token, Token::Empty { .. });
                scopes.push(attrs);
                let (prefix, local) = split_qname(name);
                let ns = scopes.resolve(prefix).unwrap_or("").to_string();

                // Element form: drop the whole subtree?
                let element_is_property = !ns.is_empty()
                    && ns != "http://www.w3.org/1999/02/22-rdf-syntax-ns#"
                    && ns != "adobe:ns:meta/";
                if element_is_property && decide(&ns, local) == XmpDecision::Drop {
                    touched.push(XmpTouched {
                        ns,
                        local: local.to_string(),
                        prefix: prefix.unwrap_or("").to_string(),
                        dropped: true,
                    });
                    if empty {
                        scopes.pop();
                    } else {
                        skip_depth = 1;
                        skip_name = Some(name.to_string());
                        // The scope pushed for this element is popped when the skip ends;
                        // pop it now because the End token is consumed by the skip loop.
                        scopes.pop();
                    }
                    continue;
                }

                // Element form: rewrite its text content?
                if element_is_property {
                    if let Some(idx) = rewrites.iter().position(|r| r.ns == ns && r.local == local)
                    {
                        touched.push(XmpTouched {
                            ns: ns.clone(),
                            local: local.to_string(),
                            prefix: prefix.unwrap_or("").to_string(),
                            dropped: false,
                        });
                        out.push('<');
                        out.push_str(name);
                        out.push('>');
                        out.push_str(&escape_attr(&rewrites[idx].value));
                        out.push_str("</");
                        out.push_str(name);
                        out.push('>');
                        if empty {
                            scopes.pop();
                        } else {
                            skip_depth = 1;
                            skip_name = Some(name.to_string());
                            scopes.pop();
                        }
                        continue;
                    }
                }

                // Attribute form: filter and rewrite attributes.
                let mut kept: Vec<(String, String)> = Vec::new();
                let mut changed = false;
                for (attr_name, attr_value) in attrs {
                    let (ap, al) = split_qname(attr_name);
                    if attr_name.starts_with("xmlns") || ap == Some("xml") || ap.is_none() {
                        kept.push(((*attr_name).to_string(), (*attr_value).to_string()));
                        continue;
                    }
                    if ap == Some("rdf") {
                        kept.push(((*attr_name).to_string(), (*attr_value).to_string()));
                        continue;
                    }
                    let ans = scopes.resolve(ap).unwrap_or("").to_string();
                    if ans.is_empty() {
                        kept.push(((*attr_name).to_string(), (*attr_value).to_string()));
                        continue;
                    }
                    if decide(&ans, al) == XmpDecision::Drop {
                        touched.push(XmpTouched {
                            ns: ans,
                            local: al.to_string(),
                            prefix: ap.unwrap_or("").to_string(),
                            dropped: true,
                        });
                        changed = true;
                        continue;
                    }
                    if let Some(idx) = rewrites.iter().position(|r| r.ns == ans && r.local == al) {
                        if *attr_value != rewrites[idx].value {
                            changed = true;
                        }
                        touched.push(XmpTouched {
                            ns: ans,
                            local: al.to_string(),
                            prefix: ap.unwrap_or("").to_string(),
                            dropped: false,
                        });
                        kept.push(((*attr_name).to_string(), rewrites[idx].value.clone()));
                        continue;
                    }
                    kept.push(((*attr_name).to_string(), (*attr_value).to_string()));
                }

                // Add any rewrite that has not been seen anywhere yet, on the first
                // rdf:Description we pass. Doing it here keeps the packet valid.
                let is_description = local == "Description"
                    && scopes.resolve(prefix).unwrap_or("")
                        == "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
                if is_description {
                    for (idx, r) in rewrites.iter().enumerate() {
                        if present[idx] || applied.contains(&idx) {
                            continue;
                        }
                        // Only add if some prefix in scope maps to this namespace: inventing
                        // a prefix would change the document's namespace declarations.
                        let Some(px) = scopes
                            .stack
                            .last()
                            .and_then(|f| f.iter().find(|(_, v)| v.as_str() == r.ns))
                            .map(|(k, _)| k.clone())
                        else {
                            continue;
                        };
                        let attr_name = if px.is_empty() {
                            r.local.clone()
                        } else {
                            format!("{px}:{}", r.local)
                        };
                        kept.push((attr_name, r.value.clone()));
                        applied.push(idx);
                        changed = true;
                        touched.push(XmpTouched {
                            ns: r.ns.clone(),
                            local: r.local.clone(),
                            prefix: px,
                            dropped: false,
                        });
                    }
                }

                if !changed {
                    out.push_str(raw);
                } else {
                    out.push('<');
                    out.push_str(name);
                    for (k, v) in &kept {
                        out.push(' ');
                        out.push_str(k);
                        out.push_str("=\"");
                        out.push_str(&escape_attr(v));
                        out.push('"');
                    }
                    if empty {
                        out.push_str("/>");
                    } else {
                        out.push('>');
                    }
                }
                if empty {
                    scopes.pop();
                }
            }
        }
    }
    (out, touched)
}

/// List every namespaced property in a packet, for the inspector and the sidecar.
pub fn list_properties(doc: &str) -> Vec<(String, String)> {
    let tokens = scan(doc);
    let mut scopes = Scopes::new();
    let mut out: Vec<(String, String)> = Vec::new();
    for token in &tokens {
        match token {
            Token::End { .. } => scopes.pop(),
            Token::Start { name, attrs, .. } | Token::Empty { name, attrs, .. } => {
                scopes.push(attrs);
                let (prefix, local) = split_qname(name);
                let ns = scopes.resolve(prefix).unwrap_or("");
                if !ns.is_empty()
                    && ns != "http://www.w3.org/1999/02/22-rdf-syntax-ns#"
                    && ns != "adobe:ns:meta/"
                {
                    let entry = (ns.to_string(), local.to_string());
                    if !out.contains(&entry) {
                        out.push(entry);
                    }
                }
                for (attr_name, _) in attrs {
                    let (ap, al) = split_qname(attr_name);
                    if attr_name.starts_with("xmlns")
                        || ap.is_none()
                        || ap == Some("xml")
                        || ap == Some("rdf")
                    {
                        continue;
                    }
                    if let Some(ans) = scopes.resolve(ap) {
                        let entry = (ans.to_string(), al.to_string());
                        if !out.contains(&entry) {
                            out.push(entry);
                        }
                    }
                }
                if matches!(token, Token::Empty { .. }) {
                    scopes.pop();
                }
            }
            Token::Verbatim(_) => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::groups::xmp_ns;

    const PACKET: &str = r#"<?xpacket begin="﻿" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/" x:xmptk="Fixture">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
    xmlns:dc="http://purl.org/dc/elements/1.1/"
    xmlns:tiff="http://ns.adobe.com/tiff/1.0/"
    xmlns:exif="http://ns.adobe.com/exif/1.0/"
    xmlns:exifEX="http://cipa.jp/exif/1.0/"
    xmlns:xmpMM="http://ns.adobe.com/xap/1.0/mm/"
    xmlns:custom="http://example.invalid/custom/"
    tiff:Orientation="6"
    exif:PixelXDimension="4000"
    exif:PixelYDimension="3000"
    exifEX:BodySerialNumber="BODY-12345"
    custom:Whatever="keep me">
   <dc:rights>
    <rdf:Alt><rdf:li xml:lang="x-default">(c) 2026 Someone</rdf:li></rdf:Alt>
   </dc:rights>
   <dc:creator><rdf:Seq><rdf:li>Someone</rdf:li></rdf:Seq></dc:creator>
   <exif:GPSLatitude>51,30.000000N</exif:GPSLatitude>
   <exif:GPSLongitude>0,7.000000W</exif:GPSLongitude>
   <xmpMM:History><rdf:Seq><rdf:li>edited</rdf:li></rdf:Seq></xmpMM:History>
   <custom:Nested><custom:Inner>deep</custom:Inner></custom:Nested>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#;

    #[test]
    fn scanner_round_trips_a_packet_unchanged_when_nothing_is_edited() {
        let (out, touched) = edit(PACKET, &|_, _| XmpDecision::Keep, &[]);
        assert_eq!(out, PACKET, "an untouched packet must be byte-identical");
        assert!(touched.is_empty());
    }

    #[test]
    fn lists_every_namespaced_property() {
        let props = list_properties(PACKET);
        assert!(props.contains(&(xmp_ns::DC.to_string(), "rights".to_string())));
        assert!(props.contains(&(xmp_ns::DC.to_string(), "creator".to_string())));
        assert!(props.contains(&(xmp_ns::TIFF.to_string(), "Orientation".to_string())));
        assert!(props.contains(&(xmp_ns::EXIF.to_string(), "PixelXDimension".to_string())));
        assert!(props.contains(&(xmp_ns::EXIF.to_string(), "GPSLatitude".to_string())));
        assert!(props.contains(&(xmp_ns::XMP_MM.to_string(), "History".to_string())));
        assert!(props.contains(&(xmp_ns::EXIF_EX.to_string(), "BodySerialNumber".to_string())));
        assert!(props.contains(&(
            "http://example.invalid/custom/".to_string(),
            "Nested".to_string()
        )));
    }

    #[test]
    fn drops_gps_and_serials_in_both_forms_and_keeps_unrelated_namespaces() {
        let (out, touched) = edit(
            PACKET,
            &|ns, local| {
                let drop = (ns == xmp_ns::EXIF && local.starts_with("GPS"))
                    || (ns == xmp_ns::EXIF_EX && local == "BodySerialNumber")
                    || ns == xmp_ns::XMP_MM;
                if drop {
                    XmpDecision::Drop
                } else {
                    XmpDecision::Keep
                }
            },
            &[],
        );
        assert!(!out.contains("GPSLatitude"), "{out}");
        assert!(!out.contains("GPSLongitude"));
        assert!(!out.contains("51,30.000000N"));
        assert!(!out.contains("BODY-12345"), "attribute form dropped");
        assert!(!out.contains("xmpMM:History"));
        assert!(!out.contains(">edited<"));
        // Unrelated namespaces survive untouched, declarations included.
        assert!(out.contains("xmlns:custom=\"http://example.invalid/custom/\""));
        assert!(out.contains("custom:Whatever=\"keep me\""));
        assert!(out.contains("<custom:Nested><custom:Inner>deep</custom:Inner></custom:Nested>"));
        assert!(out.contains("(c) 2026 Someone"), "dc:rights kept");
        assert!(out.contains("<dc:creator>"));
        // The wrapper is intact.
        assert!(out.starts_with("<?xpacket begin="));
        assert!(out.trim_end().ends_with("<?xpacket end=\"w\"?>"));
        assert_eq!(touched.iter().filter(|t| t.dropped).count(), 4);
    }

    #[test]
    fn rewrites_orientation_and_dimensions_in_attribute_form() {
        let (out, touched) = edit(
            PACKET,
            &|_, _| XmpDecision::Keep,
            &[
                XmpRewrite {
                    ns: xmp_ns::TIFF.to_string(),
                    local: "Orientation".to_string(),
                    value: "1".to_string(),
                },
                XmpRewrite {
                    ns: xmp_ns::EXIF.to_string(),
                    local: "PixelXDimension".to_string(),
                    value: "1000".to_string(),
                },
                XmpRewrite {
                    ns: xmp_ns::EXIF.to_string(),
                    local: "PixelYDimension".to_string(),
                    value: "750".to_string(),
                },
            ],
        );
        assert!(out.contains("tiff:Orientation=\"1\""), "{out}");
        assert!(!out.contains("tiff:Orientation=\"6\""));
        assert!(out.contains("exif:PixelXDimension=\"1000\""));
        assert!(out.contains("exif:PixelYDimension=\"750\""));
        assert_eq!(touched.iter().filter(|t| !t.dropped).count(), 3);
        // Everything else survives.
        assert!(out.contains("custom:Whatever=\"keep me\""));
        assert!(out.contains("exifEX:BodySerialNumber=\"BODY-12345\""));
    }

    #[test]
    fn rewrites_a_property_stored_as_an_element() {
        let packet = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:tiff="http://ns.adobe.com/tiff/1.0/"><tiff:Orientation>8</tiff:Orientation><tiff:Make>Camera</tiff:Make></rdf:Description></rdf:RDF>"#;
        let (out, touched) = edit(
            packet,
            &|_, _| XmpDecision::Keep,
            &[XmpRewrite {
                ns: xmp_ns::TIFF.to_string(),
                local: "Orientation".to_string(),
                value: "1".to_string(),
            }],
        );
        assert!(
            out.contains("<tiff:Orientation>1</tiff:Orientation>"),
            "{out}"
        );
        assert!(!out.contains(">8<"));
        assert!(out.contains("<tiff:Make>Camera</tiff:Make>"));
        assert_eq!(touched.len(), 1);
    }

    #[test]
    fn adds_a_missing_rewrite_only_when_a_prefix_is_in_scope() {
        let packet = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:tiff="http://ns.adobe.com/tiff/1.0/"><tiff:Make>Camera</tiff:Make></rdf:Description></rdf:RDF>"#;
        let (out, _) = edit(
            packet,
            &|_, _| XmpDecision::Keep,
            &[
                XmpRewrite {
                    ns: xmp_ns::TIFF.to_string(),
                    local: "Orientation".to_string(),
                    value: "1".to_string(),
                },
                // exif: is not declared in this packet: do not invent a prefix.
                XmpRewrite {
                    ns: xmp_ns::EXIF.to_string(),
                    local: "PixelXDimension".to_string(),
                    value: "10".to_string(),
                },
            ],
        );
        assert!(out.contains("tiff:Orientation=\"1\""), "{out}");
        assert!(
            !out.contains("PixelXDimension"),
            "no invented prefix: {out}"
        );
    }

    #[test]
    fn escapes_rewritten_values() {
        let packet = r#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>x</dc:title></rdf:Description></rdf:RDF>"#;
        let (out, _) = edit(
            packet,
            &|_, _| XmpDecision::Keep,
            &[XmpRewrite {
                ns: xmp_ns::DC.to_string(),
                local: "title".to_string(),
                value: "a & b < c \"q\"".to_string(),
            }],
        );
        assert!(
            out.contains("<dc:title>a &amp; b &lt; c &quot;q&quot;</dc:title>"),
            "{out}"
        );
    }

    #[test]
    fn comments_cdata_and_processing_instructions_survive() {
        let packet = "<a xmlns=\"urn:x\"><!-- <b/> --><![CDATA[<c/>]]><?pi <d/> ?><e>t</e></a>";
        let (out, _) = edit(packet, &|_, _| XmpDecision::Keep, &[]);
        assert_eq!(out, packet);
        // And a drop rule must not reach inside a comment or CDATA.
        let (out, touched) = edit(
            packet,
            &|ns, local| {
                if ns == "urn:x" && (local == "b" || local == "c" || local == "d") {
                    XmpDecision::Drop
                } else {
                    XmpDecision::Keep
                }
            },
            &[],
        );
        assert_eq!(out, packet);
        assert!(touched.is_empty());
    }

    #[test]
    fn nested_elements_with_the_same_name_are_skipped_correctly() {
        let packet = "<r xmlns=\"urn:x\"><g><g><h>deep</h></g></g><k>keep</k></r>";
        let (out, _) = edit(
            packet,
            &|ns, local| {
                if ns == "urn:x" && local == "g" {
                    XmpDecision::Drop
                } else {
                    XmpDecision::Keep
                }
            },
            &[],
        );
        assert_eq!(out, "<r xmlns=\"urn:x\"><k>keep</k></r>", "{out}");
    }

    #[test]
    fn single_quoted_attributes_are_parsed() {
        let attrs = parse_attrs(" a='1' b=\"2\"  c = '3' ");
        assert_eq!(attrs, vec![("a", "1"), ("b", "2"), ("c", "3")]);
    }
}
