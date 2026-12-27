//! Route patterns and transition geometry for RFC-0026 navigation.
//!
//! Two small, pure pieces, kept out of the interpreter so they can be reasoned
//! about (and tested) on their own:
//!
//! * [`RoutePattern`], a `route "/user/:uid/post/:pid"` pattern compiled once,
//!   at mount time, into a segment vector, plus the `O(depth)` match that walks
//!   a concrete path against it and extracts the dynamic segments.
//! * [`NavTransition`], the built-in transition family and the closed-form
//!   [`screen_motion`](NavTransition::screen_motion) that places each of the two
//!   simultaneously-live screens for a given progress. No per-frame state lives
//!   here: the interpreter samples one `Motion` for the progress and asks this
//!   for the geometry, which is what keeps the whole transition a handful of
//!   `f32` per frame.

pub use byard_core::controls::screens::{NavTransition, ScreenMotion};

use crate::diagnostics::{CompileError, Span};

/// One compiled segment of a [`RoutePattern`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RouteSegment {
    /// A literal segment (`detail`), matches itself.
    Literal(String),
    /// A dynamic `:name` segment, matches any one segment, bound to `name`.
    Param(String),
    /// The `*` catch-all, matches every remaining segment (including none).
    Wildcard,
}

/// A route pattern compiled from its source spelling (RFC-0026 §"Route
/// matching"). Matching is `O(path depth)` against the segment vector; the
/// table is scanned in declaration order so the RFC's "routes are matched
/// top-to-bottom" rule is exactly what the code does, the first pattern that
/// matches wins, and a `*` written last is the catch-all it looks like.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoutePattern {
    /// The pattern as written, for diagnostics and `route.path`.
    pub raw: String,
    /// The compiled segments, in order.
    pub segments: Vec<RouteSegment>,
}

/// Splits a path into its non-empty segments (`/detail/42` → `["detail", "42"]`;
/// `/` → `[]`). Leading, trailing, and doubled separators are all ignored, so
/// `/a/`, `a`, and `//a` name the same route.
pub fn split_path(path: &str) -> impl Iterator<Item = &str> {
    path.split('/').filter(|s| !s.is_empty())
}

impl RoutePattern {
    /// Compiles `raw` into segments.
    ///
    /// # Errors
    ///
    /// Returns [`CompileError::InvalidRoutePattern`] for an unnamed `:`
    /// segment, a `*` that is not the final segment, or a repeated parameter
    /// name, each of which would otherwise match in a way the author did not
    /// write (never a silent surprise).
    pub fn compile(raw: &str, span: Span) -> Result<Self, CompileError> {
        let bad = |reason: &str| CompileError::InvalidRoutePattern {
            span,
            pattern: raw.to_string(),
            reason: reason.to_string(),
        };
        let mut segments = Vec::new();
        let mut names: Vec<&str> = Vec::new();
        let parts: Vec<&str> = split_path(raw).collect();
        for (i, part) in parts.iter().enumerate() {
            if let Some(name) = part.strip_prefix(':') {
                if name.is_empty() {
                    return Err(bad("a `:` segment must name a parameter, as in `:id`"));
                }
                if names.contains(&name) {
                    return Err(bad(&format!("the parameter `{name}` appears twice")));
                }
                names.push(name);
                segments.push(RouteSegment::Param(name.to_string()));
            } else if *part == "*" {
                if i + 1 != parts.len() {
                    return Err(bad(
                        "`*` matches the rest of the path, so it must come last",
                    ));
                }
                segments.push(RouteSegment::Wildcard);
            } else if part.contains(':') || part.contains('*') {
                return Err(bad(
                    "`:` and `*` are whole-segment forms; write `/detail/:id`, not `/detail:id`",
                ));
            } else {
                segments.push(RouteSegment::Literal((*part).to_string()));
            }
        }
        Ok(Self {
            raw: raw.to_string(),
            segments,
        })
    }

    /// Matches `path` against this pattern, returning the extracted parameters
    /// (in pattern order) or `None` if the pattern does not apply. Parameters
    /// are `Str` in v1 (RFC-0026 resolved question), the receiving View parses
    /// what it needs.
    #[must_use]
    pub fn match_path(&self, path: &str) -> Option<Vec<(String, String)>> {
        let mut params = Vec::new();
        let mut actual = split_path(path);
        for seg in &self.segments {
            match seg {
                // `*` swallows whatever is left, including nothing at all.
                RouteSegment::Wildcard => return Some(params),
                RouteSegment::Literal(lit) => {
                    if actual.next()? != lit {
                        return None;
                    }
                }
                RouteSegment::Param(name) => {
                    params.push((name.clone(), actual.next()?.to_string()));
                }
            }
        }
        // Every pattern segment consumed: the path must be exhausted too, or
        // `/detail/:id` would swallow `/detail/42/edit`.
        actual.next().is_none().then_some(params)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sp() -> Span {
        Span::new(0, 1)
    }

    fn pattern(raw: &str) -> RoutePattern {
        RoutePattern::compile(raw, sp()).expect("a valid pattern")
    }

    #[test]
    fn the_root_matches_only_itself() {
        let root = pattern("/");
        assert_eq!(root.match_path("/"), Some(Vec::new()));
        assert_eq!(root.match_path(""), Some(Vec::new()));
        assert_eq!(root.match_path("/home"), None);
    }

    #[test]
    fn a_literal_path_matches_exactly() {
        let p = pattern("/settings");
        assert_eq!(p.match_path("/settings"), Some(Vec::new()));
        // Trailing separators and the bare form name the same route.
        assert_eq!(p.match_path("settings/"), Some(Vec::new()));
        assert_eq!(p.match_path("/settings/deep"), None);
        assert_eq!(p.match_path("/"), None);
    }

    #[test]
    fn dynamic_segments_are_extracted_in_order() {
        let p = pattern("/user/:uid/post/:pid");
        assert_eq!(
            p.match_path("/user/5/post/12"),
            Some(vec![
                ("uid".to_string(), "5".to_string()),
                ("pid".to_string(), "12".to_string()),
            ])
        );
        assert_eq!(p.match_path("/user/5/post"), None);
        assert_eq!(p.match_path("/user/5/note/12"), None);
    }

    #[test]
    fn a_param_never_swallows_extra_segments() {
        let p = pattern("/detail/:id");
        assert_eq!(
            p.match_path("/detail/42"),
            Some(vec![("id".to_string(), "42".to_string())])
        );
        assert_eq!(p.match_path("/detail/42/edit"), None);
    }

    #[test]
    fn the_wildcard_matches_anything_including_nothing() {
        let p = pattern("*");
        assert_eq!(p.match_path("/"), Some(Vec::new()));
        assert_eq!(p.match_path("/a/b/c"), Some(Vec::new()));
    }

    #[test]
    fn a_wildcard_may_follow_a_prefix() {
        let p = pattern("/files/*");
        assert_eq!(p.match_path("/files/a/b"), Some(Vec::new()));
        assert_eq!(p.match_path("/files"), Some(Vec::new()));
        assert_eq!(p.match_path("/other/a"), None);
    }

    #[test]
    fn malformed_patterns_are_rejected_with_a_reason() {
        for bad in ["/detail/:", "/*/tail", "/a/:id/b/:id", "/detail:id"] {
            let err = RoutePattern::compile(bad, sp()).unwrap_err();
            assert!(
                matches!(err, CompileError::InvalidRoutePattern { .. }),
                "{bad} should be rejected"
            );
        }
    }
}
