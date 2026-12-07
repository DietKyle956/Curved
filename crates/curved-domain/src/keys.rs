//! Project and issue keys, in-text extraction, and branch names.
//!
//! Pattern semantics and the in-text search are implemented by hand because
//! this crate may not depend on a regex engine. The behavior matches
//! `src/domain/keys.ts` exactly, including the JS leftmost-match rules.

use std::fmt;
use std::str::FromStr;

use crate::error::{ErrorCode, ServiceError};
use crate::validation::validate_project_key;

pub const PROJECT_KEY_PATTERN: &str = "^[A-Z][A-Z0-9]{1,9}$";
pub const ISSUE_KEY_PATTERN: &str = "^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$";
pub const ISSUE_KEY_IN_TEXT_PATTERN: &str =
    "(?:^|[^A-Za-z0-9])([A-Za-z][A-Za-z0-9]{1,9})-([0-9]{1,6})(?![A-Za-z0-9])";
pub const BRANCH_SLUG_MAX_LENGTH: usize = 60;

/// A validated project key such as `CRV`.
#[derive(
    Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(transparent)]
pub struct ProjectKey(String);

impl ProjectKey {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ProjectKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for ProjectKey {
    type Err = ServiceError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        parse_project_key(raw)
    }
}

/// A parsed issue key: the canonical, unpadded form plus its parts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueKey {
    pub project: ProjectKey,
    pub number: u32,
    pub key: String,
}

impl IssueKey {
    pub fn as_str(&self) -> &str {
        &self.key
    }
}

/// Validates a project key and returns it unchanged.
pub fn parse_project_key(raw: &str) -> Result<ProjectKey, ServiceError> {
    validate_project_key(raw)?;
    Ok(ProjectKey(raw.to_owned()))
}

/// Parses `PROJECT-NUMBER`, requiring at least one digit and canonicalizing
/// away zero padding.
pub fn parse_issue_key(raw: &str) -> Result<IssueKey, ServiceError> {
    let Some((project, number)) = match_issue_key(raw) else {
        return Err(ServiceError::new(
            ErrorCode::Validation,
            format!("issue key \"{raw}\" must match {ISSUE_KEY_PATTERN}"),
        ));
    };
    if number < 1 {
        return Err(ServiceError::new(
            ErrorCode::Validation,
            format!("issue key \"{raw}\" must have a number of at least 1, got {number}"),
        ));
    }
    Ok(IssueKey {
        key: format!("{project}-{number}"),
        project: ProjectKey(project.to_owned()),
        number,
    })
}

/// Matches the anchored issue-key pattern by hand.
fn match_issue_key(raw: &str) -> Option<(&str, u32)> {
    let bytes = raw.as_bytes();
    if bytes.len() < 2 || !bytes[0].is_ascii_uppercase() {
        return None;
    }
    let mut index = 1;
    while index < 10
        && index < bytes.len()
        && (bytes[index].is_ascii_uppercase() || bytes[index].is_ascii_digit())
    {
        index += 1;
    }
    if index < 2 || index >= bytes.len() || bytes[index] != b'-' {
        return None;
    }
    let project = &raw[..index];
    index += 1;
    let digits_start = index;
    while index < bytes.len() && index - digits_start < 6 && bytes[index].is_ascii_digit() {
        index += 1;
    }
    if index == digits_start || index != bytes.len() {
        return None;
    }
    let number = raw[digits_start..].parse::<u32>().ok()?;
    Some((project, number))
}

/// Finds the first issue key in free text and returns its canonical form.
///
/// The scan reproduces the JS regex: a match may start at the beginning of the
/// input or after a single non-alphanumeric character; the project part is
/// greedy with backtracking, and the trailing lookahead rejects a following
/// alphanumeric.
pub fn issue_key_from_text(input: &str) -> Option<String> {
    let chars: Vec<char> = input.chars().collect();
    for start in 0..chars.len() {
        if start > 0 && is_ascii_alphanumeric(chars[start - 1]) {
            continue;
        }
        if let Some((project, number)) = match_key_in_text(&chars, start) {
            if number < 1 {
                return None;
            }
            return Some(format!("{}-{}", project.to_ascii_uppercase(), number));
        }
    }
    None
}

fn match_key_in_text(chars: &[char], start: usize) -> Option<(String, u32)> {
    let len = chars.len();
    if start >= len || !chars[start].is_ascii_alphabetic() {
        return None;
    }
    let mut run = start + 1;
    while run < len && run - start < 10 && is_ascii_alphanumeric(chars[run]) {
        run += 1;
    }
    let max_len = run - start;
    // Greedy `[A-Za-z][A-Za-z0-9]{1,9}`: longest project first.
    for project_len in (2..=max_len).rev() {
        let dash = start + project_len;
        if dash >= len || chars[dash] != '-' {
            continue;
        }
        let digits_start = dash + 1;
        let mut end = digits_start;
        while end < len && end - digits_start < 6 && chars[end].is_ascii_digit() {
            end += 1;
        }
        if end == digits_start {
            continue;
        }
        if end < len && is_ascii_alphanumeric(chars[end]) {
            continue;
        }
        let digits: String = chars[digits_start..end].iter().collect();
        let number = digits.parse::<u32>().ok()?;
        let project: String = chars[start..dash].iter().collect();
        return Some((project, number));
    }
    None
}

fn is_ascii_alphanumeric(value: char) -> bool {
    value.is_ascii_alphanumeric()
}

/// Builds `<canonical-key>-<title-slug>` for an issue branch.
pub fn branch_name_for_issue(key: &str, title: &str) -> Result<String, ServiceError> {
    let canonical = parse_issue_key(key)?.key;
    let lowered = title.to_lowercase();
    let mut slug = String::new();
    let mut pending_dash = false;
    for value in lowered.chars() {
        if value.is_ascii_lowercase() || value.is_ascii_digit() {
            if pending_dash && !slug.is_empty() {
                slug.push('-');
            }
            pending_dash = false;
            slug.push(value);
        } else {
            pending_dash = true;
        }
    }
    // JS slices to 60 UTF-16 units before stripping trailing dashes. The slug
    // is pure ASCII, so a character cut is equivalent.
    let slug: String = slug.chars().take(BRANCH_SLUG_MAX_LENGTH).collect();
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() {
        Ok(canonical)
    } else {
        Ok(format!("{canonical}-{slug}"))
    }
}
