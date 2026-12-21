//! Producer preflight. Nothing here publishes, registers schemas, resolves
//! arbitrary imports, or alters the wire representation of the record.
use crate::decode::confluent_frame;
use crate::schema_registry::SchemaRegistry;
use crate::types::{ProduceReq, RecordCheck, SchemaPin, SchemaVersionDetail};
use base64::{engine::general_purpose::STANDARD, Engine};
use otto_core::{Error, Result};
use prost_reflect::{DynamicMessage, ReflectMessage, Value};
use protox::file::{File, FileResolver, GoogleFileResolver};
use serde_json::Value as Json;

impl ProduceReq {
    /// Shared with the producer so the validated bytes are the bytes sent.
    pub(crate) fn value_bytes(&self) -> Result<Vec<u8>> {
        if self.value_base64 {
            STANDARD
                .decode(&self.value)
                .map_err(|e| Error::Invalid(format!("value base64: {e}")))
        } else {
            Ok(self.value.as_bytes().to_vec())
        }
    }
}

pub(crate) async fn check(
    registry: Option<&SchemaRegistry>,
    topic: &str,
    req: &ProduceReq,
) -> Result<RecordCheck> {
    let registry =
        registry.ok_or_else(|| Error::Invalid("No Schema Registry configured.".into()))?;
    let subject = format!("{topic}-value");
    let latest = registry.subject_version_detail(&subject, "latest").await?;
    if latest.subject != subject {
        return Err(Error::Invalid("Unexpected registry subject.".into()));
    }
    let value = req.value_bytes()?;
    let (pin, binary) = (req.schema_pin, req.value_base64);
    tokio::task::spawn_blocking(move || inspect(latest, pin, &value, binary))
        .await
        .map_err(|_| Error::Internal("schema check interrupted".into()))
}

fn inspect(
    schema: SchemaVersionDetail,
    previous: Option<SchemaPin>,
    value: &[u8],
    binary: bool,
) -> RecordCheck {
    let pin = SchemaPin {
        id: schema.id,
        version: schema.version,
    };
    // Re-validate even on drift so the operator sees any new field requirement.
    let error = validate(&schema, value, binary).err();
    let issue = match previous {
        Some(old) if old != pin => Some(
            format!(
                "Schema changed from v{} to v{}. Review again. {}",
                old.version,
                pin.version,
                error.unwrap_or_default()
            )
            .trim()
            .to_owned(),
        ),
        _ => error.map(|s| format!("Schema v{}. {s}", pin.version)),
    };
    RecordCheck { pin, issue }
}

type Check = std::result::Result<(), String>;

fn validate(schema: &SchemaVersionDetail, value: &[u8], binary: bool) -> Check {
    let frame = confluent_frame(value);
    if frame.is_some_and(|(id, _)| id != schema.id) {
        return Err("The record uses a different schema ID.".into());
    }
    let bytes = frame.map_or(value, |(_, body)| body);
    match schema.schema_type.as_str() {
        "JSON" | "JSONSCHEMA" => {
            let schema =
                serde_json::from_str(&schema.schema).map_err(|_| "Invalid JSON Schema.")?;
            let value = serde_json::from_slice(bytes).map_err(|_| "Enter valid JSON.")?;
            check_json(&schema, &value, "$")
        }
        "PROTOBUF" if binary => check_proto(&schema.schema, bytes, frame.is_some()),
        "PROTOBUF" => Err("Use Value Base64 for encoded Protobuf bytes.".into()),
        _ => Err("Validation supports JSON Schema and Protobuf.".into()),
    }
}

// A strict vocabulary: unsupported constraints fail closed. Never retrieve
// remote references, execute schema regexes or interpolate payload values.
fn check_json(schema: &Json, value: &Json, path: &str) -> Check {
    if let Some(allowed) = schema.as_bool() {
        return if allowed {
            Ok(())
        } else {
            Err(format!("{path} is not allowed."))
        };
    }
    let obj = schema.as_object().ok_or("Invalid JSON Schema.")?;
    for key in obj.keys() {
        match key.as_str() {
            "type"
            | "required"
            | "properties"
            | "items"
            | "additionalProperties"
            | "enum"
            | "const"
            | "minimum"
            | "maximum"
            | "minLength"
            | "maxLength"
            | "minItems"
            | "maxItems"
            | "title"
            | "description"
            | "$schema"
            | "$id"
            | "default"
            | "examples"
            | "$comment" => {}
            _ => return Err(format!("{path} uses an unsupported constraint ({key}).")),
        }
    }
    if let Some(kind) = schema.get("type") {
        let matches = |k: &Json| match k.as_str() {
            Some("object") => value.is_object(),
            Some("array") => value.is_array(),
            Some("string") => value.is_string(),
            Some("null") => value.is_null(),
            Some("boolean") => value.is_boolean(),
            Some("integer") => value.as_f64().is_some_and(|v| v.fract() == 0.),
            Some("number") => value.is_number(),
            _ => false,
        };
        if !matches(kind) && !kind.as_array().is_some_and(|a| a.iter().any(matches)) {
            return Err(format!("{path} expected {kind}."));
        }
    }
    if schema
        .get("enum")
        .is_some_and(|e| !e.as_array().is_some_and(|a| a.contains(value)))
        || schema.get("const").is_some_and(|v| v != value)
    {
        return Err(format!("{path} is outside the allowed values."));
    }
    if let Some(fields) = value.as_object() {
        if let Some(required) = schema.get("required") {
            for name in required.as_array().ok_or("Invalid required fields.")? {
                let key = name.as_str().ok_or("Invalid required field name.")?;
                if !fields.contains_key(key) {
                    return Err(format!("{path}.{key} is required."));
                }
            }
        }
        for (key, child) in fields {
            if let Some(rule) = schema["properties"]
                .get(key)
                .or_else(|| schema.get("additionalProperties"))
            {
                check_json(rule, child, &format!("{path}.{key}"))?;
            }
        }
    }
    if let (Some(items), Some(rule)) = (value.as_array(), schema.get("items")) {
        for (index, item) in items.iter().enumerate() {
            check_json(rule, item, &format!("{path}[{index}]"))?;
        }
    }
    for (n, low, high) in [
        (value.as_f64(), "minimum", "maximum"),
        (
            value.as_str().map(|s| s.chars().count() as f64),
            "minLength",
            "maxLength",
        ),
        (
            value.as_array().map(|a| a.len() as f64),
            "minItems",
            "maxItems",
        ),
    ] {
        if let Some(n) = n {
            if schema[low].as_f64().is_some_and(|v| n < v) {
                return Err(format!("{path} violates {low}."));
            }
            if schema[high].as_f64().is_some_and(|v| n > v) {
                return Err(format!("{path} violates {high}."));
            }
        }
    }
    Ok(())
}

// Registry source is untrusted. The resolver deliberately has no include path.
struct RegistryProto(String);
impl FileResolver for RegistryProto {
    fn open_file(&self, name: &str) -> std::result::Result<File, protox::Error> {
        if name == "record.proto" {
            File::from_source(name, &self.0)
        } else {
            GoogleFileResolver::new().open_file(name)
        }
    }
}

// Confluent message indexes are nonnegative zig-zag varints. Zero is the
// compact representation of [0], the first top-level message.
fn index(bytes: &mut &[u8]) -> std::result::Result<usize, String> {
    let mut n = 0usize;
    for shift in (0..28).step_by(7) {
        let (b, tail) = bytes
            .split_first()
            .ok_or("Missing Protobuf message index.")?;
        *bytes = tail;
        n |= usize::from(b & 127) << shift;
        if *b < 128 && n & 1 == 0 {
            return Ok(n >> 1);
        }
        if *b < 128 {
            break;
        }
    }
    Err("Invalid Protobuf message index.".into())
}

fn check_proto(schema: &str, mut bytes: &[u8], framed: bool) -> Check {
    let mut compiler = protox::Compiler::with_file_resolver(RegistryProto(schema.into()));
    compiler
        .open_file("record.proto")
        .map_err(|_| "Invalid Protobuf schema or unsupported import.")?;
    let file = compiler
        .descriptor_pool()
        .get_file_by_name("record.proto")
        .ok_or("Missing descriptor.")?;
    let count = if framed { index(&mut bytes)? } else { 0 };
    if !framed && file.messages().len() != 1 {
        return Err(
            "Multiple message types. Supply a framed record with its message index.".into(),
        );
    }
    let first = if count == 0 { 0 } else { index(&mut bytes)? };
    let mut desc = file
        .messages()
        .nth(first)
        .ok_or("Unknown Protobuf message index.")?;
    for _ in 1..count {
        let child = desc
            .child_messages()
            .nth(index(&mut bytes)?)
            .ok_or("Unknown nested message index.")?;
        desc = child;
    }
    let message =
        DynamicMessage::decode(desc, bytes).map_err(|_| "Invalid Protobuf wire record.")?;
    check_fields(&message, "$")
}

fn check_fields(message: &DynamicMessage, path: &str) -> Check {
    for field in message.descriptor().fields() {
        if field.is_required() && !message.has_field(&field) {
            return Err(format!("{path}.{} is required.", field.name()));
        }
    }
    if let Some(field) = message.unknown_fields().next() {
        return Err(format!(
            "{path} field #{} is absent from this schema.",
            field.number()
        ));
    }
    for (field, value) in message.fields() {
        let nested = format!("{path}.{}", field.name());
        match value {
            Value::Message(child) => check_fields(child, &nested)?,
            Value::List(items) => {
                for (i, child) in items.iter().enumerate() {
                    if let Value::Message(child) = child {
                        check_fields(child, &format!("{nested}[{i}]"))?;
                    }
                }
            }
            Value::Map(items) => {
                for child in items.values() {
                    if let Value::Message(child) = child {
                        check_fields(child, &nested)?;
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn schema(kind: &str, version: i32, text: &str) -> SchemaVersionDetail {
        SchemaVersionDetail {
            subject: "orders-value".into(),
            version,
            id: 9 + version,
            schema_type: kind.into(),
            schema: text.into(),
        }
    }

    #[test]
    fn json_rechecks_required_fields_on_drift() {
        let v1 = || schema("JSON", 1, r#"{"type":"object","required":["id"]}"#);
        let v2 = || {
            schema(
                "JSON",
                2,
                r#"{"properties":{"owner":{"required":["name"]}}}"#,
            )
        };
        let bytes = br#"{"id":1,"owner":{}}"#;
        assert!(inspect(v1(), None, b"{}", false)
            .issue
            .unwrap()
            .contains("$.id is required"));
        let first = inspect(v1(), None, bytes, false);
        assert_eq!(first.issue, None);
        let issue = inspect(v2(), Some(first.pin), bytes, false).issue.unwrap();
        assert!(issue.contains("v1 to v2") && issue.contains("$.owner.name is required"));
        assert!(inspect(v2(), Some(first.pin), b"{}", false)
            .issue
            .unwrap()
            .contains("Review again"));
    }

    #[test]
    fn protobuf_rechecks_wire_fields_and_nested_messages_on_drift() {
        let v1 = || {
            schema(
                "PROTOBUF",
                1,
                r#"syntax = "proto2"; message Order { required int32 id = 1; }"#,
            )
        };
        let v2 = || {
            schema(
                "PROTOBUF",
                2,
                r#"syntax = "proto2"; message Order { required int32 id = 1; required string name = 2; }"#,
            )
        };
        let bytes = &[8, 1];
        assert!(inspect(v1(), None, &[], true)
            .issue
            .unwrap()
            .contains("$.id is required"));
        let first = inspect(v1(), None, bytes, true);
        assert_eq!(first.issue, None);
        let issue = inspect(v2(), Some(first.pin), bytes, true).issue.unwrap();
        assert!(issue.contains("v1 to v2") && issue.contains("$.name is required"));
        let nested = schema(
            "PROTOBUF",
            1,
            r#"syntax = "proto2"; message Order { message Owner { required int32 id = 1; } repeated Owner owners = 1; }"#,
        );
        let framed = &[0, 0, 0, 0, 10, 0, 10, 0];
        assert!(inspect(nested, None, framed, true)
            .issue
            .unwrap()
            .contains("$.owners[0].id is required"));
    }

    #[test]
    fn registry_imports_are_builtin_only() {
        let resolver = RegistryProto(String::new());
        assert!(resolver
            .open_file("google/protobuf/timestamp.proto")
            .is_ok());
        assert!(resolver.open_file("../external.proto").is_err());
        assert!(resolver.open_file("/tmp/external.proto").is_err());
    }
}
