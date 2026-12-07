//! Field validation. Every message is public API and matches
//! `src/domain/validation.ts` byte for byte. Lengths count UTF-16 code units,
//! and trimming follows JavaScript semantics.

use crate::error::{ErrorCode, ServiceError};
use crate::features::{FEATURE_STATUSES, FeatureStatus, is_feature_status};
use crate::keys::PROJECT_KEY_PATTERN;
use crate::status::{PROJECT_STATUSES, Priority, ProjectStatus, STATUSES, Status, is_priority};
use crate::{js_length, js_trim};

pub const TITLE_MAX_LENGTH: usize = 500;
pub const PROJECT_NAME_MAX_LENGTH: usize = 200;
pub const PROJECT_SUMMARY_MAX_LENGTH: usize = 255;
pub const PROJECT_DESCRIPTION_MAX_LENGTH: usize = 20000;
pub const AGENT_NAME_MAX_LENGTH: usize = 100;
pub const LABEL_NAME_MAX_LENGTH: usize = 50;
pub const BLOCKED_REASON_MAX_LENGTH: usize = 2000;
pub const PASSKEY_NICKNAME_MAX_LENGTH: usize = 60;
pub const FEATURE_TITLE_MAX_LENGTH: usize = 200;
pub const FEATURE_DESCRIPTION_MAX_LENGTH: usize = 20000;

fn validation(message: impl Into<String>) -> ServiceError {
    ServiceError::new(ErrorCode::Validation, message)
}

fn too_long(label: &str, max: usize, actual: usize) -> ServiceError {
    validation(format!(
        "{label} must be at most {max} characters, got {actual}"
    ))
}

pub fn validate_project_key(raw: &str) -> Result<String, ServiceError> {
    if !is_project_key(raw) {
        return Err(validation(format!(
            "project key \"{raw}\" must match {PROJECT_KEY_PATTERN}"
        )));
    }
    Ok(raw.to_owned())
}

fn is_project_key(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if !(2..=10).contains(&bytes.len()) || !bytes[0].is_ascii_uppercase() {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
}

pub fn validate_title(raw: &str) -> Result<String, ServiceError> {
    let title = js_trim(raw);
    if title.is_empty() {
        return Err(validation("issue title must not be empty"));
    }
    let length = js_length(title);
    if length > TITLE_MAX_LENGTH {
        return Err(too_long("issue title", TITLE_MAX_LENGTH, length));
    }
    Ok(title.to_owned())
}

pub fn validate_priority(raw: i64) -> Result<Priority, ServiceError> {
    if !is_priority(raw) {
        return Err(validation(format!(
            "issue priority must be an integer between 1 and 4, got \"{raw}\""
        )));
    }
    Ok(Priority::try_from(raw as u8).expect("range checked"))
}

pub fn validate_status(raw: &str) -> Result<Status, ServiceError> {
    Status::parse(raw).ok_or_else(|| {
        let names = STATUSES
            .iter()
            .map(|status| status.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        validation(format!("issue status \"{raw}\" must be one of: {names}"))
    })
}

pub fn validate_project_name(raw: &str) -> Result<String, ServiceError> {
    let name = js_trim(raw);
    if name.is_empty() {
        return Err(validation("project name must not be empty"));
    }
    let length = js_length(name);
    if length > PROJECT_NAME_MAX_LENGTH {
        return Err(too_long("project name", PROJECT_NAME_MAX_LENGTH, length));
    }
    Ok(name.to_owned())
}

pub fn validate_project_summary(raw: &str) -> Result<String, ServiceError> {
    let summary = js_trim(raw);
    let length = js_length(summary);
    if length > PROJECT_SUMMARY_MAX_LENGTH {
        return Err(too_long(
            "project summary",
            PROJECT_SUMMARY_MAX_LENGTH,
            length,
        ));
    }
    Ok(summary.to_owned())
}

pub fn validate_project_description(raw: &str) -> Result<String, ServiceError> {
    let length = js_length(raw);
    if length > PROJECT_DESCRIPTION_MAX_LENGTH {
        return Err(too_long(
            "project description",
            PROJECT_DESCRIPTION_MAX_LENGTH,
            length,
        ));
    }
    Ok(raw.to_owned())
}

pub fn validate_project_status(raw: &str) -> Result<ProjectStatus, ServiceError> {
    ProjectStatus::parse(raw).ok_or_else(|| {
        let names = PROJECT_STATUSES
            .iter()
            .map(|status| status.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        validation(format!("project status \"{raw}\" must be one of: {names}"))
    })
}

pub fn validate_project_priority(raw: Option<i64>) -> Result<Option<Priority>, ServiceError> {
    match raw {
        None => Ok(None),
        Some(value) => {
            if !is_priority(value) {
                return Err(validation(format!(
                    "project priority must be null or an integer between 1 and 4, got \"{value}\""
                )));
            }
            Ok(Some(
                Priority::try_from(value as u8).expect("range checked"),
            ))
        }
    }
}

/// Accepts only a real calendar date written as `YYYY-MM-DD`, so month/day
/// overflow such as `2026-02-31` is rejected rather than coerced.
pub fn validate_project_date(raw: &str, field: &str) -> Result<String, ServiceError> {
    let message = format!("project {field} must be a valid ISO date (YYYY-MM-DD), got \"{raw}\"");
    let Some((year, month, day)) = parse_calendar_date(raw) else {
        return Err(validation(message));
    };
    let max_day = days_in_month(year, month);
    if day < 1 || day > max_day {
        return Err(validation(message));
    }
    Ok(raw.to_owned())
}

fn parse_calendar_date(raw: &str) -> Option<(i32, u32, u32)> {
    let bytes = raw.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    if bytes[..4].iter().any(|b| !b.is_ascii_digit())
        || bytes[5..7].iter().any(|b| !b.is_ascii_digit())
        || bytes[8..10].iter().any(|b| !b.is_ascii_digit())
    {
        return None;
    }
    let year = raw[..4].parse::<i32>().ok()?;
    let month = raw[5..7].parse::<u32>().ok()?;
    let day = raw[8..10].parse::<u32>().ok()?;
    if !(1..=12).contains(&month) {
        return None;
    }
    Some((year, month, day))
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

fn is_leap_year(year: i32) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

pub fn validate_agent_name(raw: &str) -> Result<String, ServiceError> {
    let name = js_trim(raw);
    if name.is_empty() {
        return Err(validation("agent name must not be empty"));
    }
    let length = js_length(name);
    if length > AGENT_NAME_MAX_LENGTH {
        return Err(too_long("agent name", AGENT_NAME_MAX_LENGTH, length));
    }
    Ok(name.to_owned())
}

/// Normalizes a label set: trims each name, rejects empty or over-long names,
/// dedupes, and returns ascending order with JS string comparison.
pub fn normalize_labels(raw: &[String]) -> Result<Vec<String>, ServiceError> {
    let mut names: Vec<String> = Vec::with_capacity(raw.len());
    for (index, value) in raw.iter().enumerate() {
        let name = js_trim(value);
        if name.is_empty() {
            return Err(validation(format!("label at index {index} is empty")));
        }
        let length = js_length(name);
        if length > LABEL_NAME_MAX_LENGTH {
            return Err(too_long("label", LABEL_NAME_MAX_LENGTH, length));
        }
        if !names.iter().any(|existing| existing == name) {
            names.push(name.to_owned());
        }
    }
    names.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
    Ok(names)
}

pub fn validate_block_reason(reason: &str) -> Result<String, ServiceError> {
    let trimmed = js_trim(reason);
    if trimmed.is_empty() {
        return Err(validation("blocked reason must not be empty"));
    }
    let length = js_length(trimmed);
    if length > BLOCKED_REASON_MAX_LENGTH {
        return Err(too_long(
            "blocked reason",
            BLOCKED_REASON_MAX_LENGTH,
            length,
        ));
    }
    Ok(trimmed.to_owned())
}

pub fn validate_comment_body(body: &str) -> Result<String, ServiceError> {
    let trimmed = js_trim(body);
    if trimmed.is_empty() {
        return Err(validation("comment body must not be empty"));
    }
    Ok(trimmed.to_owned())
}

pub fn validate_review_summary(summary: &str) -> Result<String, ServiceError> {
    let trimmed = js_trim(summary);
    if trimmed.is_empty() {
        return Err(validation("review summary must not be empty"));
    }
    Ok(trimmed.to_owned())
}

pub fn validate_passkey_nickname(raw: &str) -> Result<String, ServiceError> {
    let nickname = js_trim(raw);
    if nickname.is_empty() {
        return Err(validation("passkey nickname must not be empty"));
    }
    if js_length(nickname) > PASSKEY_NICKNAME_MAX_LENGTH {
        return Err(validation(format!(
            "passkey nickname must be at most {PASSKEY_NICKNAME_MAX_LENGTH} characters"
        )));
    }
    Ok(nickname.to_owned())
}

fn bounded_text(
    label: &str,
    max: usize,
    raw: &str,
    trim: bool,
    allow_empty: bool,
) -> Result<String, ServiceError> {
    let value = if trim { js_trim(raw) } else { raw };
    let length = js_length(value);
    if !allow_empty && length == 0 {
        return Err(validation(format!("{label} must not be empty")));
    }
    if length > max {
        return Err(too_long(label, max, length));
    }
    Ok(value.to_owned())
}

pub fn validate_feature_title(raw: &str) -> Result<String, ServiceError> {
    bounded_text("feature title", FEATURE_TITLE_MAX_LENGTH, raw, true, false)
}

pub fn validate_feature_description(raw: &str) -> Result<String, ServiceError> {
    bounded_text(
        "feature description",
        FEATURE_DESCRIPTION_MAX_LENGTH,
        raw,
        false,
        true,
    )
}

pub fn validate_feature_status(raw: &str) -> Result<FeatureStatus, ServiceError> {
    if !is_feature_status(raw) {
        let names = FEATURE_STATUSES
            .iter()
            .map(|status| status.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(validation(format!(
            "feature status \"{raw}\" must be one of: {names}"
        )));
    }
    Ok(FeatureStatus::parse(raw).expect("checked"))
}

pub fn validate_feature_number(raw: i64) -> Result<i64, ServiceError> {
    if raw <= 0 || raw > 9_007_199_254_740_991 {
        return Err(validation(format!(
            "feature number must be a positive integer, got \"{raw}\""
        )));
    }
    Ok(raw)
}
