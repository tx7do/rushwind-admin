//! The update_mask whitelist gate — field-level update semantics (the
//! Rust counterpart of the reference go-crud FilterByFieldMask). All 35
//! Update messages in the contract carry update_mask; this module plus
//!
//! - No mask → full-commit semantics (the legacy if-let-Some, verbatim);
//! - With mask → only selected fields may move: Some writes the value,
//!   None clears the column explicitly;
//! - Dotted paths (`meta.title`) let the top segment through the gate
//!   (`touches`), but only a literal `meta` counts as selecting the whole
//!   domain (`selects_whole`) — that is how the jsonb domain distinguishes
//!   "payload absent = column untouched" from "dotted-path merge takes
//!   over" (the menu counterpart).
//!
//! Path normalization: protojson FieldMasks carry snake originals while
//! the frontend makeUpdateMask may send camel form keys — the
//! underscore-stripped lowercase table converges both onto one column.

use std::collections::HashSet;

#[derive(Debug, Clone)]
pub(crate) struct FieldMask {
    /// None = the request carried no mask (full commit); Some = the
    /// normalized full-path whitelist (dotted paths keep their dots; an
    /// included empty set = nothing may move — AIP-134's strict
    paths: Option<HashSet<String>>,
}

impl FieldMask {
    pub(crate) fn from(mask: Option<&pbjson_types::FieldMask>) -> Self {
        Self {
            paths: mask.map(|m| {
                m.paths
                    .iter()
                    .map(|p| normalize(p))
                    .filter(|p| !p.is_empty())
                    .collect()
            }),
        }
    }

    /// Explicitly no mask — for create/sync-style entries reusing the apply chain.
    pub(crate) fn unmasked() -> Self {
        Self { paths: None }
    }

    /// The request carried no mask (full-commit semantics; a None payload leaves columns alone).
    pub(crate) fn unrestricted(&self) -> bool {
        self.paths.is_none()
    }

    /// Whether a field is selected by the mask. Always true without a mask;
    /// dotted paths select by their top segment (`meta.title` selects the
    pub(crate) fn touches(&self, field: &str) -> bool {
        match &self.paths {
            None => true,
            Some(set) => {
                let want = normalize(field);
                set.iter().any(|p| p.split('.').next().unwrap_or(p) == want)
            }
        }
    }

    /// Whether the field's whole domain is literally selected (true without
    /// a mask; `meta.title` selects only the subpath, not the whole `meta`).
    /// With a None payload, only selected-whole clears the column — a
    pub(crate) fn selects_whole(&self, field: &str) -> bool {
        match &self.paths {
            None => true,
            Some(set) => set.contains(&normalize(field)),
        }
    }
}

fn normalize(field: &str) -> String {
    field.trim().replace('_', "").to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mask(paths: &[&str]) -> FieldMask {
        FieldMask::from(Some(&pbjson_types::FieldMask {
            paths: paths.iter().map(|s| s.to_string()).collect(),
        }))
    }

    #[test]
    fn absent_mask_is_unrestricted_and_touches_everything() {
        let m = FieldMask::from(None);
        assert!(m.unrestricted());
        assert!(m.touches("name"));
        assert!(m.touches("meta"));
        assert!(m.selects_whole("meta"));
    }

    /// present-but-empty = nothing may move (the strict AIP-134 reading):
    /// the empty-string mask a zero-key frontend form sends is not "allow all".
    #[test]
    fn present_empty_mask_admits_nothing() {
        let m = mask(&[]);
        assert!(!m.unrestricted());
        assert!(!m.touches("name"));
        assert!(!m.selects_whole("name"));
    }

    #[test]
    fn top_level_paths_gate_exact_fields() {
        let m = mask(&["name", "status"]);
        assert!(m.touches("name"));
        assert!(m.touches("status"));
        assert!(!m.touches("path"));
        assert!(!m.touches("meta"));
        assert!(m.selects_whole("name"));
    }

    /// A dotted path lets the top segment through the gate without counting
    /// as selecting the whole domain: menu's merged meta domain relies on
    #[test]
    fn dotted_paths_admit_top_level_but_not_whole() {
        let m = mask(&["meta.title", "name"]);
        assert!(m.touches("meta"));
        assert!(m.touches("name"));
        assert!(!m.selects_whole("meta"));
        assert!(m.selects_whole("name"));
        assert!(!m.touches("icon"));
    }

    /// Snake originals and camel form keys normalize onto one column:
    /// protojson sends hide_in_menu, the frontend sends hideInMenu — one hit.
    #[test]
    fn snake_and_camel_names_normalize_together() {
        let m = mask(&["hide_in_menu"]);
        assert!(m.touches("hideInMenu"));
        assert!(m.touches("hide_in_menu"));
        assert!(m.selects_whole("hideInMenu"));
        let m2 = mask(&["hideInMenu"]);
        assert!(m2.touches("hide_in_menu"));
        assert!(!m2.touches("hideChildrenInMenu"));
    }

    #[test]
    fn empty_and_whitespace_paths_are_dropped() {
        let m = mask(&["", "  ", "name"]);
        assert!(m.touches("name"));
        assert!(!m.touches(""));
    }
}
