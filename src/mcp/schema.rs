//! Cleans up the tool definitions generated from Rust types and doc comments.

use rmcp::model::{JsonObject, Tool};
use serde_json::Value;

/// Makes a tool definition friendlier to MCP hosts and cheaper in tokens:
///
/// - `$ref`s are replaced by the definitions they point to, because some hosts don't
///   resolve them.
/// - Line breaks within paragraphs, left over from wrapped doc comments, become
///   spaces.
pub(super) fn tidy_tool(tool: &mut Tool) {
    if let Some(description) = &tool.description {
        tool.description = Some(unwrap_lines(description).into());
    }
    tidy_schema(std::sync::Arc::make_mut(&mut tool.input_schema));
    if let Some(schema) = &mut tool.output_schema {
        tidy_schema(std::sync::Arc::make_mut(schema));
    }
}

fn tidy_schema(schema: &mut JsonObject) {
    let defs = match schema.remove("$defs") {
        Some(Value::Object(defs)) => defs,
        _ => JsonObject::new(),
    };
    for value in schema.values_mut() {
        tidy_value(value, &defs);
    }
}

fn tidy_value(value: &mut Value, defs: &JsonObject) {
    match value {
        Value::Object(object) => {
            if let Some(Value::String(reference)) = object.get("$ref")
                && let Some(Value::Object(def)) = reference
                    .strip_prefix("#/$defs/")
                    .and_then(|name| defs.get(name))
            {
                // Keys next to the $ref (such as a description) win
                let mut inlined = def.clone();
                object.remove("$ref");
                inlined.append(object);
                *object = inlined;
                // The definition may contain $refs of its own
                tidy_value(value, defs);
                return;
            }
            for (key, value) in object.iter_mut() {
                match value {
                    Value::String(text) if key == "description" => {
                        *text = unwrap_lines(text);
                    }
                    _ => tidy_value(value, defs),
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                tidy_value(item, defs);
            }
        }
        _ => {}
    }
}

/// Joins the lines of each paragraph with spaces. Paragraphs stay separated by a
/// blank line.
fn unwrap_lines(text: &str) -> String {
    text.split("\n\n")
        .map(|paragraph| {
            paragraph
                .lines()
                .map(str::trim)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn unwraps_lines() {
        assert_eq!(unwrap_lines("one\ntwo\n\nthree"), "one two\n\nthree");
        assert_eq!(unwrap_lines("single"), "single");
    }

    #[test]
    fn inlines_refs() {
        let mut schema = json!({
            "$defs": {
                "Direction": { "type": "string", "enum": ["up", "down"] },
                "Entry": { "type": "object", "properties": { "d": { "$ref": "#/$defs/Direction" } } }
            },
            "properties": {
                "direction": { "$ref": "#/$defs/Direction", "description": "Which\nway." },
                "entries": { "type": "array", "items": { "$ref": "#/$defs/Entry" } }
            }
        });
        tidy_schema(schema.as_object_mut().unwrap());
        assert_eq!(
            schema,
            json!({
                "properties": {
                    "direction": { "type": "string", "enum": ["up", "down"], "description": "Which way." },
                    "entries": { "type": "array", "items": {
                        "type": "object",
                        "properties": { "d": { "type": "string", "enum": ["up", "down"] } }
                    } }
                }
            })
        );
    }
}
