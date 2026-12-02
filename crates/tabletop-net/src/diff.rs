//! Structural JSON diffs, used to send only what changed in a seat's state.
//!
//! Like a JSON merge patch (RFC 7386), but `null` values (`None`, `()`) survive, and the
//! format stays compact. A patch is a JSON value:
//!
//! - an **object** changes those fields of an object (each value is a patch in turn),
//! - a **one-element array** `[v]` replaces the value with `v`,
//! - an **empty array** `[]` (as a field's patch) removes that field.
//!
//! Arrays and scalars that changed are replaced whole.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::NetError;

/// The difference between two JSON values (see the [module docs](self)).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Patch(Value);

/// The patch that turns `old` into `new`.
#[must_use]
pub fn diff(old: &Value, new: &Value) -> Patch {
    Patch(diff_value(old, new))
}

fn diff_value(old: &Value, new: &Value) -> Value {
    match (old, new) {
        (Value::Object(old), Value::Object(new)) => {
            let mut fields = Map::new();
            for (key, value) in new {
                match old.get(key) {
                    Some(before) if before == value => {}
                    Some(before) => {
                        fields.insert(key.clone(), diff_value(before, value));
                    }
                    None => {
                        fields.insert(key.clone(), replace(value));
                    }
                }
            }
            for key in old.keys().filter(|key| !new.contains_key(*key)) {
                fields.insert(key.clone(), Value::Array(Vec::new()));
            }
            Value::Object(fields)
        }
        _ => replace(new),
    }
}

fn replace(value: &Value) -> Value {
    Value::Array(vec![value.clone()])
}

/// Apply `patch` to `value` in place.
///
/// # Errors
///
/// Returns an error if the patch is malformed or does not fit the value (it was made for
/// another one).
pub fn apply(value: &mut Value, patch: Patch) -> Result<(), NetError> {
    apply_value(value, patch.0)
}

fn apply_value(value: &mut Value, patch: Value) -> Result<(), NetError> {
    match patch {
        Value::Array(mut replacement) if replacement.len() == 1 => {
            *value = replacement.pop().unwrap_or(Value::Null);
            Ok(())
        }
        Value::Object(changes) => {
            let Value::Object(fields) = value else {
                return Err(NetError::Protocol(
                    "patch for an object applied to a non-object".to_owned(),
                ));
            };
            for (key, change) in changes {
                if change.as_array().is_some_and(Vec::is_empty) {
                    fields.remove(&key);
                } else {
                    apply_value(fields.entry(key).or_insert(Value::Null), change)?;
                }
            }
            Ok(())
        }
        _ => Err(NetError::Protocol("malformed patch".to_owned())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn round_trip(old: &Value, new: &Value) -> Result<(), NetError> {
        let patch = diff(old, new);
        // Patches travel as JSON.
        let patch: Patch = serde_json::from_str(&serde_json::to_string(&patch)?)?;
        let mut value = old.clone();
        apply(&mut value, patch)?;
        assert_eq!(&value, new);
        Ok(())
    }

    #[test]
    fn patches_rebuild_the_new_value() -> Result<(), NetError> {
        let old =
            json!({"seq": 1, "view": {"hand": [1, 2, 3], "turn": "A", "left": 5}, "gone": true});
        let new = json!({"seq": 2, "view": {"hand": [1, 3], "turn": "A", "left": null}, "added": {"x": []}});
        round_trip(&old, &new)?;
        round_trip(&json!([1, 2]), &json!({"a": 1}))?;
        round_trip(&json!({"a": 1}), &json!([]))?;
        round_trip(&json!(null), &json!(3))
    }

    #[test]
    fn nulls_are_kept_not_deleted() -> Result<(), NetError> {
        round_trip(&json!({"outcome": 3}), &json!({"outcome": null}))?;
        round_trip(&json!({}), &json!({"outcome": null}))
    }

    #[test]
    fn unchanged_fields_are_left_out() {
        let patch = diff(
            &json!({"big": [1, 2, 3, 4], "n": 1, "gone": 0}),
            &json!({"big": [1, 2, 3, 4], "n": 2}),
        );
        assert_eq!(patch, Patch(json!({"n": [2], "gone": []})));
    }

    #[test]
    fn a_mismatched_patch_is_an_error() {
        let patch = diff(&json!({"a": 1}), &json!({"a": 2}));
        assert!(apply(&mut json!(5), patch).is_err());
        assert!(apply(&mut json!({}), Patch(json!(7))).is_err(), "malformed");
    }
}
