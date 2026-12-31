//! Only names that syntax marks as declarations. No project settings, macros or tools run.
use super::{Symbol, Wanted};
use std::{
    ops::ControlFlow,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tree_sitter::{Node, ParseOptions, Parser, Tree};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Language {
    Rust,
    JavaScript,
    TypeScript,
    Tsx,
    Python,
    Go,
}

impl Language {
    pub(super) fn of(path: &Path) -> Option<Self> {
        Some(
            match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
                "rs" => Self::Rust,
                "js" | "jsx" | "cjs" | "mjs" => Self::JavaScript,
                "ts" | "cts" | "mts" => Self::TypeScript,
                "tsx" => Self::Tsx,
                "py" | "pyi" | "pyw" => Self::Python,
                "go" => Self::Go,
                _ => return None,
            },
        )
    }

    pub(super) fn compatible(self, other: Self) -> bool {
        let js = |lang| matches!(lang, Self::JavaScript | Self::TypeScript | Self::Tsx);
        self == other || (js(self) && js(other))
    }

    pub(super) fn parse(self, text: &str, wanted: &Wanted, until: Instant) -> Option<Tree> {
        let grammar = match self {
            Self::Rust => tree_sitter_rust::LANGUAGE,
            Self::JavaScript => tree_sitter_javascript::LANGUAGE,
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT,
            Self::Tsx => tree_sitter_typescript::LANGUAGE_TSX,
            Self::Python => tree_sitter_python::LANGUAGE,
            Self::Go => tree_sitter_go::LANGUAGE,
        };
        let mut parser = Parser::new();
        parser.set_language(&grammar.into()).ok()?;
        let deadline = until.min(Instant::now() + Duration::from_millis(500));
        let mut progress = |_: &tree_sitter::ParseState| {
            if wanted.still() && Instant::now() < deadline {
                ControlFlow::Continue(())
            } else {
                ControlFlow::Break(())
            }
        };
        let options = ParseOptions::new().progress_callback(&mut progress);
        parser.parse_with_options(
            &mut |at, _| text.as_bytes().get(at..).unwrap_or_default(),
            None,
            Some(options),
        )
    }
}

const MAX_NAME: usize = 512;

/// Rust allows a keyword in a name by writing `r#` in front of it.
fn name<'a>(node: Node<'_>, text: &'a str, language: Language) -> Option<&'a str> {
    if !matches!(
        node.kind(),
        "identifier"
            | "type_identifier"
            | "field_identifier"
            | "property_identifier"
            | "private_property_identifier"
            | "shorthand_property_identifier"
            | "shorthand_field_identifier"
            | "package_identifier"
    ) {
        return None;
    }
    let mut name = text.get(node.byte_range())?;
    if language == Language::Rust {
        name = name.strip_prefix("r#").unwrap_or(name);
    }
    (!name.is_empty() && name.len() <= MAX_NAME && !name.chars().any(char::is_control))
        .then_some(name)
}

/// A caret can sit just after an identifier. A click has to be on it. A word in a
/// comment or string is not a reference, even when it spells a real name.
pub(super) fn reference<'a>(
    tree: &Tree,
    text: &'a str,
    language: Language,
    byte: usize,
    caret: bool,
) -> Option<&'a str> {
    reference_at(tree, text, language, byte, caret).map(|(name, _)| name)
}

fn reference_at<'a>(
    tree: &Tree,
    text: &'a str,
    language: Language,
    byte: usize,
    caret: bool,
) -> Option<(&'a str, usize)> {
    let at = |start: usize| {
        let node = tree
            .root_node()
            .descendant_for_byte_range(start, start.checked_add(1)?)?;
        Some((name(node, text, language)?, node.start_byte()))
    };
    at(byte).or_else(|| caret.then(|| byte.checked_sub(1)).flatten().and_then(at))
}

/// Returns the kind of the declaration that owns this identifier. The field
/// distinguishes e.g. the name from the type of a parameter or the value of a constant.
fn declaration(parent: Node<'_>, field: Option<&str>, language: Language) -> Option<&'static str> {
    let kind = parent.kind();
    let callable = |value: &str| {
        parent.child_by_field_name(value).is_some_and(|v| {
            matches!(
                v.kind(),
                "arrow_function" | "function_expression" | "generator_function" | "lambda"
            )
        })
    };
    Some(match (kind, field) {
        (
            "function_item"
            | "function_signature_item"
            | "function_definition"
            | "function_declaration"
            | "function_signature"
            | "generator_function_declaration",
            Some("name"),
        ) => "function",
        (
            "method_definition"
            | "method_declaration"
            | "method_elem"
            | "abstract_method_signature"
            | "method_signature",
            Some("name"),
        ) => "method",
        ("class_declaration" | "class_definition" | "abstract_class_declaration", Some("name")) => {
            "class"
        }
        ("interface_declaration", Some("name")) => "interface",
        ("enum_item" | "enum_declaration", Some("name")) => "enum",
        ("enum_variant" | "enum_assignment" | "enum_body", Some("name")) => "variant",
        (
            "type_item" | "associated_type" | "type_alias_declaration" | "type_spec" | "type_alias",
            Some("name"),
        ) => "type",
        ("struct_item", Some("name")) => "struct",
        ("trait_item", Some("name")) => "trait",
        ("union_item", Some("name")) => "union",
        ("macro_definition", Some("name")) => "macro",
        ("mod_item" | "internal_module", Some("name")) => "module",
        ("const_item" | "const_spec", Some("name")) => "constant",
        ("static_item", Some("name")) => "static",
        ("field_declaration" | "property_signature", Some("name")) => "field",
        ("field_definition", Some("property")) | ("public_field_definition", Some("name")) => {
            if callable("value") {
                "method"
            } else {
                "field"
            }
        }
        ("pair", Some("key")) if callable("value") => "method",
        ("variable_declarator" | "var_spec", Some("name")) => {
            if callable("value") {
                "function"
            } else {
                "variable"
            }
        }
        ("assignment", Some("left")) if language == Language::Python => {
            if callable("right") {
                "function"
            } else {
                "variable"
            }
        }
        ("let_declaration", Some("pattern")) => "variable",
        // In a JS for-in/of header the keyword and the name are direct
        // children of the loop. Without a keyword this is an assignment.
        ("for_in_statement", Some("left")) if parent.child_by_field_name("kind").is_some() => {
            "variable"
        }
        ("parameter" | "required_parameter" | "optional_parameter", Some("pattern"))
        | (
            "parameter_declaration"
            | "variadic_parameter_declaration"
            | "default_parameter"
            | "typed_default_parameter"
            | "required_parameter"
            | "optional_parameter",
            Some("name"),
        )
        | ("parameters" | "formal_parameters" | "typed_parameter", None)
        | ("arrow_function" | "catch_clause", Some("parameter")) => "parameter",
        _ => return None,
    })
}

/// A binding's scope follows its declaration, even for a callable value.
/// A function declaration's own name belongs to its outer scope.
fn visible(
    kind: &str,
    language: Language,
    parents: &[Node<'_>],
    start: usize,
    reference: Option<usize>,
) -> bool {
    let Some((declaration, outer)) = parents.split_last() else {
        return false;
    };
    let js = language.compatible(Language::JavaScript);
    let loop_binding = declaration.kind() == "for_in_statement";
    let var = if loop_binding {
        declaration
            .child_by_field_name("kind")
            .is_some_and(|word| word.kind() == "var")
    } else {
        declaration.kind() == "variable_declarator"
            && outer
                .last()
                .is_some_and(|p| p.kind() == "variable_declaration")
    };
    let enclosing = if kind == "parameter" || loop_binding {
        parents
    } else {
        outer
    };
    let scope = enclosing
        .iter()
        .enumerate()
        .rev()
        .find(|(i, node)| match node.kind() {
            // Python's if/else and class bodies do not create function scopes.
            "block" => language != Language::Python,
            // A TS namespace contains even hoisted vars. Check exports at
            // each boundary. Members of a declared namespace are public.
            "statement_block" => match i.checked_sub(1).map(|n| enclosing[n].kind()) {
                Some("internal_module" | "module") => {
                    let exported = enclosing
                        .get(*i + 1)
                        .is_some_and(|child| child.kind() == "export_statement");
                    !exported
                        && !enclosing[..*i]
                            .iter()
                            .any(|n| n.kind() == "ambient_declaration")
                }
                _ => !var,
            },
            "for_statement" | "for_in_statement" | "switch_body" | "catch_clause" => js && !var,
            "function_item"
            | "function_signature_item"
            | "function_declaration"
            | "generator_function_declaration"
            | "generator_function"
            | "class_static_block"
            | "method_declaration"
            | "function_definition"
            | "function_expression"
            | "arrow_function"
            | "method_definition"
            | "lambda"
            | "function_signature"
            | "method_signature"
            | "func_literal"
            | "method_elem" => true,
            _ => false,
        });
    if let Some((_, scope)) = scope {
        // JS variables bind throughout their scope, including references in
        // earlier closures. A body var is not visible in parameter defaults.
        let scope = if var {
            scope.child_by_field_name("body").unwrap_or(*scope)
        } else {
            *scope
        };
        let ordered = kind == "parameter"
            || (!js && (kind == "variable" || declaration.kind() == "assignment"));
        return reference
            .is_some_and(|at| (!ordered || start <= at) && scope.byte_range().contains(&at));
    }
    kind != "parameter"
}

/// Walk in source order with a cursor, not recursion on the program's nesting.
/// Keep the previous column in a long line so counting Unicode scalars stays linear.
pub(super) fn collect(
    tree: &Tree,
    text: &str,
    path: Arc<PathBuf>,
    language: Language,
    reference: Option<usize>,
    mut emit: impl FnMut(Symbol) -> bool,
    mut stopped: impl FnMut() -> bool,
) -> bool {
    // A caret after the last identifier can equal the exclusive end of a
    // scope. Use the same token as the lookup without widening that scope.
    let reference = reference
        .and_then(|byte| reference_at(tree, text, language, byte, true).map(|(_, start)| start));
    let mut cursor = tree.walk();
    let mut parents: Vec<Node<'_>> = Vec::new();
    let (mut last, mut column) = (0, 1);
    let mut visits = 0usize;
    loop {
        visits += 1;
        if visits.is_multiple_of(1024) && stopped() {
            return false;
        }
        let node = cursor.node();
        if let Some(&parent) = parents.last()
            && let Some(name) = name(node, text, language)
        {
            let field = cursor.field_name();
            let kind = declaration(parent, field, language).or_else(|| {
                // Go's `x, y := ...` has an expression list on each side.
                let [.., declaration, list] = parents.as_slice() else {
                    return None;
                };
                (declaration.kind() == "short_var_declaration"
                    && declaration.child_by_field_name("left") == Some(*list))
                .then_some("variable")
            });
            if let Some(kind) = kind
                && visible(kind, language, &parents, node.start_byte(), reference)
            {
                let pos = node.start_position();
                let start = node.start_byte();
                let line = start - pos.column;
                if line > last {
                    (last, column) = (line, 1);
                }
                column += text[last..start].chars().count();
                last = start;
                if !emit(Symbol {
                    path: path.clone(),
                    name: name.to_owned(),
                    kind,
                    line: pos.row + 1,
                    column,
                }) {
                    return false;
                }
            }
        }
        if cursor.goto_first_child() {
            parents.push(node);
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return true;
            }
            parents.pop();
        }
    }
}

#[cfg(test)]
mod tests;
