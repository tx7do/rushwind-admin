//! Module-code helpers shared by the plan-module / menu / api faces
//! (issue #29): the wire and storage carry string module codes; the legacy
//! built-in enum columns stay as the compatibility fallback.

use crate::admin::mapping;

/// The proto zero-value name: not a real module and treated as unset.
const UNSPECIFIED: &str = "MODULE_UNSPECIFIED";

fn clean(value: &str) -> Option<&str> {
    let trimmed = value.trim();
    (!trimmed.is_empty() && trimmed != UNSPECIFIED).then_some(trimmed)
}

/// Effective module code of a stored row: the explicit code column wins;
/// legacy rows fall back to the built-in enum column.
pub fn effective(code_col: Option<&str>, legacy_col: Option<&str>) -> String {
    code_col
        .and_then(clean)
        .or_else(|| legacy_col.and_then(clean))
        .unwrap_or_default()
        .to_string()
}

/// Effective module code a write request carries: an explicit `module_code`
/// string wins; otherwise the built-in enum maps to its name (the proto
/// zero / UNSPECIFIED yields the empty string = no module).
pub fn requested(code: Option<&str>, enum_value: Option<i32>) -> String {
    if let Some(code) = code.and_then(clean) {
        return code.to_string();
    }
    enum_value
        .filter(|v| *v != 0)
        .and_then(mapping::menu_module_str)
        .and_then(clean)
        .unwrap_or_default()
        .to_string()
}

/// Whether a code names a built-in module (drives the legacy enum column).
pub fn is_builtin(code: &str) -> bool {
    clean(code).is_some() && enum_value(code).is_some()
}

/// The proto enum value of a code (None for custom codes and the proto zero).
pub fn enum_value(code: &str) -> Option<i32> {
    mapping::menu_module_of(clean(code)?).filter(|v| *v != 0)
}
