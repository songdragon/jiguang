use serde::Deserialize;
use serde_json::Value;

use super::Solution;
use crate::ports::ToolCall;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Submission {
    solution: Box<Solution>,
}

/// Decode a provider's submit_solution input. The published schema supplies repair hints
/// only when the strict wire types reject the input.
pub fn decode_submission(input: &Value) -> Result<ToolCall, String> {
    if !input.is_object() {
        return Err(
            "Invalid submit_solution. arguments: Expected object with a solution field.".into(),
        );
    }
    match Submission::deserialize(input) {
        Ok(Submission { solution }) => Ok(ToolCall::SubmitSolution { solution }),
        Err(_) => {
            let mut issues = Vec::new();
            diagnose(input, &super::spec().parameters, "", &mut issues);
            let details = if issues.is_empty() {
                "Match the submit_solution argument schema.".into()
            } else {
                issues.join(" ")
            };
            Err(format!(
                "Invalid submit_solution. {details} Keep valid fields and resend the complete solution."
            ))
        }
    }
}

pub(crate) fn diagnose(value: &Value, schema: &Value, path: &str, issues: &mut Vec<String>) {
    if issues.len() >= 2 {
        return;
    }
    if let Some(variants) = schema["anyOf"].as_array() {
        let selected = if value.is_object() {
            variants.iter().find(|branch| {
                branch["type"] == "object"
                    && branch["properties"]["kind"]["enum"]
                        .as_array()
                        .is_none_or(|kinds| kinds.contains(&value["kind"]))
            })
        } else {
            variants
                .iter()
                .find(|branch| matches_type(value, &branch["type"]))
        };
        if let Some(selected) = selected {
            diagnose(value, selected, path, issues);
        } else {
            issues.push(format!(
                "{path}: Invalid type or kind. See the allowed schema variants."
            ));
        }
        return;
    }
    if !matches_type(value, &schema["type"]) {
        let field = if path.is_empty() { "arguments" } else { path };
        let expected = schema["type"].as_str().unwrap_or("value");
        issues.push(format!("{field}: Expected {expected}."));
        return;
    }
    match value {
        Value::Object(fields) => diagnose_object(fields, schema, path, issues),
        Value::Array(items) if !schema["items"].is_null() => {
            for (index, item) in items.iter().enumerate() {
                diagnose(item, &schema["items"], &format!("{path}[{index}]"), issues);
                if issues.len() >= 2 {
                    break;
                }
            }
        }
        _ => {}
    }
}

fn diagnose_object(
    fields: &serde_json::Map<String, Value>,
    schema: &Value,
    path: &str,
    issues: &mut Vec<String>,
) {
    let Some(properties) = schema["properties"].as_object() else {
        return;
    };
    let field = if path.is_empty() { "arguments" } else { path };
    let missing = schema["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|key| !fields.contains_key(*key))
        .collect::<Vec<_>>();
    match missing.as_slice() {
        [] => {}
        [key] => {
            let path = if path.is_empty() {
                key.to_string()
            } else {
                format!("{path}.{key}")
            };
            issues.push(format!("{path}: Required field is missing."));
        }
        _ => issues.push(format!("{field}: Missing {}.", missing.join(", "))),
    }
    let unknown = fields
        .keys()
        .filter(|key| !properties.contains_key(*key))
        .collect::<Vec<_>>();
    if schema["additionalProperties"] == false && !unknown.is_empty() && issues.len() < 2 {
        issues.push(unknown_fields(field, properties, &unknown));
    }
    for (key, child) in properties
        .iter()
        .filter(|(key, _)| fields.contains_key(*key))
    {
        let next = if path.is_empty() {
            key.clone()
        } else {
            format!("{path}.{key}")
        };
        diagnose(&fields[key], child, &next, issues);
    }
}

fn unknown_fields(
    field: &str,
    properties: &serde_json::Map<String, Value>,
    unknown: &[&String],
) -> String {
    let step_fields = field == "solution"
        && unknown.iter().all(|key| {
            properties["steps"]["items"]["properties"]
                .get(*key)
                .is_some()
        });
    let (limit, guidance) = if step_fields {
        (8, " Put step fields inside solution.steps[i].")
    } else {
        (3, "")
    };
    let names = unknown
        .iter()
        .take(limit)
        .map(|name| {
            let name: String = name
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
                .take(36)
                .collect();
            format!("{name:?}")
        })
        .collect::<Vec<_>>()
        .join(", ");
    let more = if unknown.len() > limit {
        " (and other fields)"
    } else {
        ""
    };
    format!("{field}: Unknown {names}{more}.{guidance}")
}

fn matches_type(value: &Value, kind: &Value) -> bool {
    if let Some(kinds) = kind.as_array() {
        return kinds.iter().any(|kind| matches_type(value, kind));
    }
    match kind.as_str() {
        Some("object") => value.is_object(),
        Some("array") => value.is_array(),
        Some("string") => value.is_string(),
        Some("integer") => value.is_u64(),
        Some("null") => value.is_null(),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn schema_hints_locate_misplaced_fields_and_extra_evidence_metadata() {
        let valid = json!({"solution": {
            "problem": {"current":"Missing output.","expected":[],"constraints":[]},
            "approach": {"flow":"Read.","invariants":[],"failure_handling":"Return error.","tradeoff":null},
            "evidence":[{"id":"ref","read_execution_id":"read","path":"src/lib.rs","sha256":"digest","symbol":"fn main","finding":"Entry."}],
            "steps":[{"id":"first","covers":[],"behavior":"Return output.","entrypoint":"src/lib.rs",
                "paths":[],"criterion_id":"compile","evidence_ids":[]}]
        }});
        let expected = decode_submission(&valid).unwrap();

        let mut misplaced_step = valid.clone();
        let flat = misplaced_step["solution"]["steps"][0]
            .as_object()
            .unwrap()
            .clone();
        misplaced_step["solution"]
            .as_object_mut()
            .unwrap()
            .extend(flat.clone());
        let error = decode_submission(&misplaced_step).unwrap_err();
        assert!(error.contains("solution: Unknown") && error.contains("solution.steps[i]"));
        for key in flat.keys() {
            misplaced_step["solution"]
                .as_object_mut()
                .unwrap()
                .remove(key);
        }
        assert_eq!(decode_submission(&misplaced_step).unwrap(), expected);

        let mut misplaced_sections = valid.clone();
        for key in ["approach", "evidence", "steps"] {
            let section = misplaced_sections["solution"]
                .as_object_mut()
                .unwrap()
                .remove(key)
                .unwrap();
            misplaced_sections["solution"]["problem"][key] = section;
        }
        let error = decode_submission(&misplaced_sections).unwrap_err();
        assert!(error.contains("solution: Missing approach, evidence, steps"));
        assert!(error.contains("solution.problem: Unknown \"approach\", \"evidence\", \"steps\""));
        for key in ["approach", "evidence", "steps"] {
            let section = misplaced_sections["solution"]["problem"]
                .as_object_mut()
                .unwrap()
                .remove(key)
                .unwrap();
            misplaced_sections["solution"][key] = section;
        }
        assert_eq!(decode_submission(&misplaced_sections).unwrap(), expected);

        let mut extra = valid;
        extra["solution"]["evidence"][0]["reading_note"] = json!("extra");
        let error = decode_submission(&extra).unwrap_err();
        assert!(error.contains("solution.evidence[0]: Unknown \"reading_note\""));
        extra["solution"]["evidence"][0]
            .as_object_mut()
            .unwrap()
            .remove("reading_note");
        assert_eq!(decode_submission(&extra).unwrap(), expected);
    }
}
