/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Console input with top-level await, which a script does not allow.

use ak::{Utf16FlyString, Utf16String, Utf16StringBuilder};

use crate::ast::{DeclarationKind, ProgramType, Sequence, StatementKind, SyntaxTree, VariableDeclaratorTarget};
use crate::compile::for_each_bound_name;
use crate::parser::{ParseOptions, with_parsed_tree};
use crate::utf16::Utf16View;

/// Console input with top-level await, as a script that does the same.
pub struct AwaitingConsoleInput {
    /// The script, whose value is a promise for the value of the input.
    pub source: Utf16String,
    /// The names that the script declares with let, for the let, const and class declarations of the input.
    pub declared_names: Vec<Utf16FlyString>,
}

/// Turns console input with top-level await into a script that runs it in an async function, and gives None for any
/// other input. What the input declares at its top level stays in scope for later input. The names that `is_declared`
/// has are assigned to and not declared, so that input that declares them can run again.
pub fn awaiting_console_input(
    source: &Utf16String,
    is_declared: impl Fn(&Utf16FlyString) -> bool,
) -> Option<AwaitingConsoleInput> {
    // NB: A module is what may have top-level await. Input that does not parse as one runs as the script that it is, so
    //     that its syntax errors are those of a script.
    let options = ParseOptions::new(ProgramType::Module);
    with_parsed_tree(source, &options, |tree, _| rewrite(tree, source, is_declared))
        .ok()
        .flatten()
}

fn rewrite(
    tree: &SyntaxTree<'_>,
    source: &Utf16String,
    is_declared: impl Fn(&Utf16FlyString) -> bool,
) -> Option<AwaitingConsoleInput> {
    if !tree.has_top_level_await() {
        return None;
    }
    let StatementKind::Program(program) = tree.program().kind() else {
        return None;
    };

    let source = Utf16View::of_string(source);
    let mut lexical_names = Vec::new();
    let mut var_names = Vec::new();
    let mut functions = Utf16StringBuilder::new();
    let mut body = Utf16StringBuilder::new();
    let mut copied_until = 0;
    // Copies the source up to `offset`, and goes on after the `replaced` code units there.
    let mut copy_until = |body: &mut Utf16StringBuilder, offset: usize, replaced: usize| {
        body.append(source.substring_view(copied_until, offset - copied_until));
        copied_until = offset + replaced;
    };

    let last_value = program
        .scope
        .iter()
        .rfind(|statement| {
            !matches!(
                statement.kind(),
                StatementKind::Empty | StatementKind::FunctionDeclaration(_)
            )
        })
        .map(|statement| statement.source_offset());

    // NB: A directive of the input is none once the function has other statements before it.
    const USE_STRICT_LENGTH: usize = "'use strict'".len();
    let has_use_strict_directive = program
        .scope
        .iter()
        .map(|statement| {
            source.substring_view(
                statement.source_offset() as usize,
                source.length_in_code_units() - statement.source_offset() as usize,
            )
        })
        .take_while(|text| !text.is_empty() && [u16::from(b'"'), u16::from(b'\'')].contains(&text.code_unit_at(0)))
        .filter(|text| text.length_in_code_units() >= USE_STRICT_LENGTH)
        .map(|text| text.substring_view(0, USE_STRICT_LENGTH))
        .any(|text| text == "'use strict'" || text == "\"use strict\"");

    // NB: The replacements keep the lines of the input. Each starts with a semicolon, as the statement before it may end
    //     without one.
    for statement in &program.scope {
        let start = statement.source_offset() as usize;
        match statement.kind() {
            StatementKind::Import(_) | StatementKind::Export(_) => return None,
            StatementKind::VariableDeclaration(declaration) => {
                let (keyword, names) = match declaration.kind {
                    DeclarationKind::Var => ("var", &mut var_names),
                    DeclarationKind::Let => ("let", &mut lexical_names),
                    DeclarationKind::Const => ("const", &mut lexical_names),
                };
                // NB: An expression may not start with the brace of an object pattern.
                copy_until(&mut body, start, keyword.len());
                body.append_ascii(";0,");
                for declarator in &declaration.declarations {
                    for_each_bound_name(&declarator.target, &mut |name| names.push(name.to_utf16_fly_string()));
                    if declaration.kind == DeclarationKind::Let
                        && declarator.init.is_none()
                        && let VariableDeclaratorTarget::Identifier(identifier) = declarator.target
                    {
                        // FIXME: A name with escapes keeps its value when the input runs again.
                        if let Some(end) = identifier.source_end() {
                            copy_until(&mut body, end as usize, 0);
                            body.append_ascii(" = void 0");
                        }
                    }
                }
            }
            StatementKind::ClassDeclaration(class) => {
                let name = class.name?.text();
                lexical_names.push(name.to_utf16_fly_string());
                copy_until(&mut body, class.source_text_start as usize, 0);
                body.append_ascii(";0,");
                body.append(name);
                body.append_ascii(" = ");
                copy_until(&mut body, class.source_text_end as usize, 0);
                body.append_ascii(";");
            }
            // NB: The declaration stays where it is, and the function becomes a property of the global object, as one that
            //     a script declares does.
            StatementKind::FunctionDeclaration(function) => {
                let name = function.name?.text();
                functions.append_ascii("this.");
                functions.append(name);
                functions.append_ascii(" = ");
                functions.append(name);
                functions.append_ascii("; ");
            }
            StatementKind::Expression(_) if last_value == Some(statement.source_offset()) => {
                copy_until(&mut body, start, 0);
                body.append_ascii(";return ");
            }
            _ => {}
        }
    }
    copy_until(&mut body, source.length_in_code_units(), 0);

    let mut script = Utf16StringBuilder::new();
    let mut declare = |keyword: &str, names: &mut Vec<Utf16FlyString>| {
        names.retain(|name| !is_declared(name));
        for name in names {
            script.append_ascii(keyword);
            script.append(Utf16View::of_fly_string(name));
            script.append_ascii("; ");
        }
    };
    declare("let ", &mut lexical_names);
    declare("var ", &mut var_names);
    script.append_ascii("(async () => { ");
    if has_use_strict_directive {
        script.append_ascii("'use strict'; ");
    }
    script.append(functions.as_view());
    script.append(body.as_view());
    // NB: The input may end in a comment.
    script.append_ascii("\n})()");
    Some(AwaitingConsoleInput {
        source: script.into_utf16_string(),
        declared_names: lexical_names,
    })
}
