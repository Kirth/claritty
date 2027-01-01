//! Directories in the search language.
//!
//! A path that starts at `/`, `~`, `.` or `..` is that directory and everything below it. Anything
//! else matches the last components of a directory, wherever it is; with a slash at the end also
//! everything below such a directory. With `=` in front it is only the directory itself.

use std::path::PathBuf;

use super::{Condition, Context, Problem, Text};
use crate::query::{CwdFilter, CwdGlob};

/// Characters of a path component, and whether they are literal.
type Component<'a> = &'a [(char, bool)];

/// `None` for any directory.
pub fn filter(text: &Text, context: &Context) -> Condition<CwdFilter> {
    if ["*", "**", "*/", "**/"].iter().any(|any| text.is(any)) {
        return Ok(None);
    }

    let (chars, is_exact) = match text.chars.split_first() {
        Some((('=', false), chars)) if !chars.is_empty() => (chars, true),
        _ => (&*text.chars, false),
    };
    let mut components: Vec<Component> =
        chars.split(|(c, _)| *c == '/').filter(|component| !component.is_empty()).collect();
    let is = |component: Option<&Component>, name: &str| {
        component.is_some_and(|chars| chars.iter().map(|(c, _)| *c).eq(name.chars()))
    };
    let absolute = chars.first().is_some_and(|(c, _)| *c == '/');
    let mut base = if absolute {
        Some(PathBuf::from("/"))
    } else if is(components.first(), "~") {
        components.remove(0);
        Some(context.home.clone().ok_or("the home directory is not known")?)
    } else if is(components.first(), ".") || is(components.first(), "..") {
        Some(context.cwd.clone().ok_or("the current directory is not known")?)
    } else {
        None
    };

    // `.` and `..`, by name as the shell does it.
    let mut typed: Vec<Component> = Vec::new();
    for component in components {
        if is(Some(&component), ".") {
            continue;
        } else if !is(Some(&component), "..") {
            typed.push(component);
        } else if typed.pop().is_none() {
            match &mut base {
                Some(base) => _ = base.pop(),
                None => return Err(Problem::Unknown),
            }
        }
    }

    let typed_chars = || typed.iter().flat_map(|component| component.iter());
    let wildcards = typed_chars().any(|(c, literal)| !literal && matches!(c, '*' | '?'));
    let ignore_case = !typed_chars().any(|(c, _)| c.is_uppercase());
    let has_case = typed_chars().any(|(c, _)| c.is_lowercase());

    let anchored = base.is_some();
    let below = !is_exact && (anchored || chars.last().is_some_and(|(c, _)| *c == '/'));
    let mut regex = String::from(r"(?s)\A");
    match base {
        Some(mut base) if !wildcards && !(ignore_case && has_case) => {
            for component in typed {
                base.push(component.iter().map(|(c, _)| c).collect::<String>());
            }
            let filter = if is_exact { CwdFilter::Exact } else { CwdFilter::Prefix };
            return Ok(Some(filter(base)));
        },
        Some(base) => {
            regex.push_str(&regex::escape(base.to_string_lossy().trim_end_matches('/')));
        },
        None if typed.is_empty() => return Err(Problem::Unknown),
        // Starts at any component.
        None => regex.push_str("(?:.*/)?"),
    }

    regex.push_str(if ignore_case { "(?i:" } else { "(?:" });
    let mut separator = anchored;
    for component in typed {
        match component {
            [('*', false), ('*', false)] if separator => regex.push_str("(?:/[^/]+)*"),
            // At the start of a path that starts anywhere.
            [('*', false), ('*', false)] => (),
            _ => {
                if separator {
                    regex.push('/');
                }
                separator = true;
                push_component(&mut regex, component);
            },
        }
    }
    regex.push(')');
    regex.push_str(if below { r"(?:/.*)?\z" } else { r"\z" });
    let source = text.chars.iter().map(|(c, _)| c).collect();
    Ok(Some(CwdFilter::Glob(CwdGlob { source, regex })))
}

/// Wildcards stay within the component, except for `**`.
fn push_component(regex: &mut String, component: Component) {
    let mut chars = component.iter().peekable();
    while let Some(&(c, literal)) = chars.next() {
        match c {
            '*' if !literal => {
                let across = chars.next_if_eq(&&('*', false)).is_some();
                regex.push_str(if across { ".*" } else { "[^/]*" });
            },
            '?' if !literal => regex.push_str("[^/]"),
            c => regex.push_str(&regex::escape(c.encode_utf8(&mut [0; 4]))),
        }
    }
}
