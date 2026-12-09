//! JSON request-body reading, ported from `readJsonBody` in
//! `src/adapters/http/app.ts`.
//!
//! The checks run in Node's order: the declared length rejects early, an empty
//! body reads as `{}` without a content-type check, then the size cap, media
//! type, JSON syntax, and object shape. Header values are latin-1 code points
//! and the text length is counted in UTF-16 code units, because that is what
//! `Headers.get` and `String#length` measure.

use axum::body::{Body, Bytes, to_bytes};
use axum::http::header::{CONTENT_LENGTH, CONTENT_TYPE};
use curved_application::AppError;
use curved_application::AppResult;
use curved_domain::{ErrorCode, ServiceError};
use serde_json::{Map, Value};

use crate::auth::combined_header;
use crate::routes::RequestContext;

/// Bodies are capped at 1 MiB, matching the TypeScript constant.
pub const JSON_BODY_LIMIT_BYTES: usize = 1_048_576;

/// The message for a body over the cap, shared with the webhook reader.
pub(crate) const TOO_LARGE: &str = "request body must be at most 1 MiB";
const WRONG_MEDIA_TYPE: &str = "request body must be sent with Content-Type application/json";
const INVALID_JSON: &str = "request body must be valid JSON";
const NOT_AN_OBJECT: &str = "request body must be a JSON object";

/// Reads and validates a JSON object body. Errors are `validation` service
/// failures with Node's exact messages.
pub async fn read_json_body(ctx: &RequestContext<'_>) -> AppResult<Map<String, Value>> {
    // A declared length over the cap rejects without reading the body. Only a
    // finite number counts, like `Number.isFinite`.
    if let Some(declared) = combined_header(ctx.headers(), CONTENT_LENGTH)
        && let Ok(length) = declared.trim().parse::<f64>()
        && length.is_finite()
        && length > JSON_BODY_LIMIT_BYTES as f64
    {
        return Err(validation_error(TOO_LARGE));
    }

    // The byte cap is three times the limit, and one UTF-16 code unit needs at
    // most three UTF-8 bytes, so passing it proves the text exceeds 1 MiB in
    // UTF-16 units as well.
    let bytes = match ctx.take_body() {
        Some(body) => read_body_to_limit(body, 3 * JSON_BODY_LIMIT_BYTES + 4).await?,
        None => Bytes::new(),
    };

    let text = String::from_utf8_lossy(&bytes);
    if text.is_empty() {
        return Ok(Map::new());
    }
    if text.encode_utf16().count() > JSON_BODY_LIMIT_BYTES {
        return Err(validation_error(TOO_LARGE));
    }

    let media_type = combined_header(ctx.headers(), CONTENT_TYPE)
        .and_then(|value| {
            value
                .split(';')
                .next()
                .map(|part| part.trim().to_lowercase())
        })
        .unwrap_or_default();
    if media_type != "application/json" {
        return Err(validation_error(WRONG_MEDIA_TYPE));
    }

    let parsed: Value = serde_json::from_str(&text).map_err(|_| validation_error(INVALID_JSON))?;
    match parsed {
        Value::Object(map) => Ok(map),
        _ => Err(validation_error(NOT_AN_OBJECT)),
    }
}

/// Reads a body up to `byte_cap`, mapping axum's limit error to the shared
/// `TOO_LARGE` validation failure.
pub async fn read_body_to_limit(body: Body, byte_cap: usize) -> AppResult<Bytes> {
    match to_bytes(body, byte_cap).await {
        Ok(bytes) => Ok(bytes),
        Err(error) => {
            // `to_bytes` reports the cap as a `LengthLimitError` through the
            // error's source, which is the check axum documents.
            if std::error::Error::source(&error)
                .is_some_and(|source| source.is::<http_body_util::LengthLimitError>())
            {
                return Err(validation_error(TOO_LARGE));
            }
            Err(AppError::internal(error))
        }
    }
}

/// `stringField`: a missing value and any non-string (including `null`) are
/// the same validation failure, because Node tests `typeof value !== "string"`.
pub fn string_field(map: &Map<String, Value>, name: &str) -> AppResult<String> {
    match map.get(name) {
        Some(Value::String(text)) => Ok(text.clone()),
        _ => Err(validation_error(format!("\"{name}\" must be a string"))),
    }
}

/// `optionalStringField`: absent is `None`, any present non-string (including
/// `null`) is a validation failure.
pub fn optional_string_field(map: &Map<String, Value>, name: &str) -> AppResult<Option<String>> {
    let Some(value) = map.get(name) else {
        return Ok(None);
    };
    match value {
        Value::String(text) => Ok(Some(text.clone())),
        _ => Err(validation_error(format!("\"{name}\" must be a string"))),
    }
}

/// `objectField`: absent, `null`, an array, and every other non-object are the
/// same validation failure, because Node's check is `value === null ||
/// typeof value !== "object" || Array.isArray(value)`.
pub fn object_field<'a>(
    map: &'a Map<String, Value>,
    name: &str,
) -> AppResult<&'a Map<String, Value>> {
    match map.get(name) {
        Some(Value::Object(value)) => Ok(value),
        _ => Err(validation_error(format!("\"{name}\" must be an object"))),
    }
}

/// `nullableStringField`: absent is `None`, `null` is `Some(None)`, a string is
/// `Some(Some(_))`, and every other type is the string type error.
pub fn nullable_string_field(
    map: &Map<String, Value>,
    name: &str,
) -> AppResult<Option<Option<String>>> {
    match map.get(name) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(Value::String(text)) => Ok(Some(Some(text.clone()))),
        Some(_) => Err(validation_error(format!("\"{name}\" must be a string"))),
    }
}

/// `nullableNumberField`: absent is `None`, `null` is `Some(None)`, and an
/// integer (or an integral float, which JavaScript also calls an integer) is
/// `Some(Some(_))`. Every other type is the integer type error.
pub fn nullable_integer_field(
    map: &Map<String, Value>,
    name: &str,
) -> AppResult<Option<Option<i64>>> {
    match map.get(name) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(value) => match integer_value(value) {
            Some(integer) => Ok(Some(Some(integer))),
            None => Err(validation_error(format!("\"{name}\" must be an integer"))),
        },
    }
}

/// `optionalNumberField`: absent is `None`, and any present non-integer
/// (including `null`, a fractional float, or a non-number) is the integer type
/// error.
pub fn optional_integer_field(map: &Map<String, Value>, name: &str) -> AppResult<Option<i64>> {
    let Some(value) = map.get(name) else {
        return Ok(None);
    };
    match integer_value(value) {
        Some(integer) => Ok(Some(integer)),
        None => Err(validation_error(format!("\"{name}\" must be an integer"))),
    }
}

/// `stringArrayField`: absent, a non-array, and any non-string element are the
/// same validation failure, because Node tests `Array.isArray` then `some`.
pub fn string_array_field(map: &Map<String, Value>, name: &str) -> AppResult<Vec<String>> {
    match map.get(name) {
        Some(Value::Array(items)) => {
            let mut strings = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    Value::String(text) => strings.push(text.clone()),
                    _ => {
                        return Err(validation_error(format!(
                            "\"{name}\" must be an array of strings"
                        )));
                    }
                }
            }
            Ok(strings)
        }
        _ => Err(validation_error(format!(
            "\"{name}\" must be an array of strings"
        ))),
    }
}

/// `optionalBooleanField`: absent is `None`; any present non-boolean is the
/// boolean type error.
pub fn optional_boolean_field(map: &Map<String, Value>, name: &str) -> AppResult<Option<bool>> {
    match map.get(name) {
        None => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(validation_error(format!("\"{name}\" must be a boolean"))),
    }
}

/// The value of a JSON number that `Number.isInteger` would accept, narrowed
/// to the `i64` the use cases carry. `serde_json` keeps `1.0` as a float, so a
/// zero-fraction float inside the `i64` range counts as an integer too.
fn integer_value(value: &Value) -> Option<i64> {
    if let Some(integer) = value.as_i64() {
        return Some(integer);
    }
    if let Some(integer) = value.as_u64() {
        return i64::try_from(integer).ok();
    }
    let float = value.as_f64()?;
    if !float.is_finite() || float.fract() != 0.0 {
        return None;
    }
    // `i64::MAX as f64` rounds up to 2^63, which is already out of range.
    let limit = i64::MAX as f64;
    if !(-limit..limit).contains(&float) {
        return None;
    }
    Some(float as i64)
}

/// A `validation` service failure with an arbitrary message, for route checks
/// that live in the adapter rather than a use case.
pub fn validation_error(message: impl Into<String>) -> AppError {
    ServiceError::new(ErrorCode::Validation, message).into()
}
