//! Lowers patterns, and checks that they fit the shape of their struct or variant.

use crust_diagnostics::{Code, Diagnostic};
use crust_resolve::Resolution;
use crust_source::{Ident, Span};
use crust_syntax::ast;

use super::Lowerer;
use super::types::VariantId;
use crate::hir::*;

/// How many missing fields an error lists.
const MOST_NAMES: usize = 3;

/// `if let pattern = value { … } else { … }`
pub(super) fn if_let(value: ExprId, pattern: Pattern, then: ExprId, otherwise: Option<ExprId>) -> ExprKind {
    let span = pattern.span;
    let mut arms = vec![Arm { pattern, guard: None, body: then }];
    arms.extend(otherwise.map(|body| Arm {
        pattern: Pattern { kind: PatternKind::Any, span },
        guard: None,
        body,
    }));
    ExprKind::Match { value, arms, source: MatchSource::IfLet }
}

impl<'p> Lowerer<'_, 'p> {
    /// Lowers a pattern. Each new variable in it becomes a local.
    pub(super) fn pattern(&mut self, pattern: &'p ast::Pattern) -> Pattern {
        let span = pattern.span;
        let kind = match &pattern.kind {
            ast::PatternKind::Any => PatternKind::Any,
            ast::PatternKind::Bind { id, mutable, name } => match self.types.resolution(*id) {
                Some(Resolution::Const(id)) => PatternKind::Literal(self.push(ExprKind::Const(id), span)),
                Some(Resolution::Adt(_) | Resolution::Variant(..)) => {
                    let path = ast::Path { prefix: Vec::new(), name: *name };
                    self.unit_pattern(self.known_variant(*id), &path, span)
                }
                // An alternative before this one has the same variable.
                Some(Resolution::Local(first)) => match self.local_ids.get(&first) {
                    Some(&local) => {
                        self.local_ids.insert(*id, local);
                        self.locals[local].mutable |= mutable;
                        PatternKind::Bind(local)
                    }
                    // Further out, it turned out to be the name of a variant.
                    None => PatternKind::Error(Vec::new()),
                },
                Some(Resolution::Error) => PatternKind::Error(Vec::new()),
                _ => PatternKind::Bind(self.local(*id, Local { name: *name, mutable: *mutable })),
            },
            ast::PatternKind::Literal(literal) => PatternKind::Literal(self.expr(literal)),
            ast::PatternKind::Range { from, to } => {
                PatternKind::Range(self.range_end(from), self.range_end(to))
            }
            ast::PatternKind::Pointer(inner) => PatternKind::Pointer(Box::new(self.pattern(inner))),
            ast::PatternKind::Tuple(parts) => PatternKind::Tuple(self.patterns(parts)),
            ast::PatternKind::Or(alternatives) => PatternKind::Or(self.patterns(alternatives)),
            ast::PatternKind::Path { id, path } => {
                if let Some(Resolution::Const(id)) = self.types.resolution(*id) {
                    PatternKind::Literal(self.push(ExprKind::Const(id), span))
                } else {
                    let variant = self.variant(*id, path, "pattern");
                    self.unit_pattern(variant, path, span)
                }
            }
            ast::PatternKind::TupleStruct { id, path, fields } => {
                self.tuple_struct_pattern(*id, path, fields, span)
            }
            ast::PatternKind::Struct { id, path, fields, rest } => {
                self.struct_pattern(*id, path, fields, *rest)
            }
            ast::PatternKind::Error => PatternKind::Error(Vec::new()),
        };
        Pattern { kind, span }
    }

    /// Lowers a literal or the name of a constant. Other names are reported.
    fn range_end(&mut self, end: &'p ast::Expr) -> ExprId {
        let id = self.expr(end);
        if let ast::ExprKind::Path(path) = &end.kind
            && !matches!(self.exprs[id].kind, ExprKind::Const(_) | ExprKind::Error)
        {
            self.variable_as_constant(path.name);
            self.exprs[id].kind = ExprKind::Error;
        }
        id
    }

    /// Reports a variable or a function where only a constant can be.
    pub(super) fn variable_as_constant(&mut self, name: Ident) {
        let shown = self.names.get(name.name);
        let message = format!("the value of `{shown}` isn't known while the program is compiled");
        let error = Diagnostic::error(Code::E0310, name.span, message).label("not a constant");
        self.out.push(error.help("only a constant can be used here, such as `const N: usize = 4;`"));
    }

    /// Reports the pattern of a `let` without a value if its name turned out not to be a variable.
    pub(super) fn check_is_variable(&mut self, pattern: &mut Pattern) {
        let what = match pattern.kind {
            PatternKind::Adt { adt, .. } if self.adts.all[adt].kind == AdtKind::Enum => {
                "the name of a variant"
            }
            PatternKind::Adt { .. } => "the name of a struct without fields",
            PatternKind::Literal(_) => "the name of a constant",
            _ => return,
        };
        let message = "this isn't a variable, so it needs a value";
        let error = Diagnostic::error(Code::E0100, pattern.span, message).label(what);
        self.out.push(error.help("only a variable can get its value later; use another name for one"));
        let inside = Pattern { kind: std::mem::replace(&mut pattern.kind, PatternKind::Any), ..*pattern };
        pattern.kind = PatternKind::Error(vec![inside]);
    }

    fn patterns(&mut self, patterns: &'p [ast::Pattern]) -> Vec<Pattern> {
        patterns.iter().map(|pattern| self.pattern(pattern)).collect()
    }

    /// Lowers `V::Null`.
    fn unit_pattern(&mut self, variant: Option<VariantId>, path: &ast::Path, span: Span) -> PatternKind {
        match variant {
            Some((adt, variant)) if self.adts.all[adt].variants[variant as usize].shape == Shape::Unit => {
                PatternKind::Adt { adt, variant, fields: Vec::new() }
            }
            Some(variant) => {
                self.wrong_shape(variant, path, span);
                PatternKind::Error(Vec::new())
            }
            None => PatternKind::Error(Vec::new()),
        }
    }

    /// Lowers `V::Number(p)`.
    fn tuple_struct_pattern(
        &mut self,
        id: ast::NodeId,
        path: &'p ast::Path,
        fields: &'p [ast::Pattern],
        span: Span,
    ) -> PatternKind {
        let variant = self.variant(id, path, "pattern");
        let fields = self.patterns(fields);
        let Some((adt, variant)) = variant else { return PatternKind::Error(fields) };
        let definition = &self.adts.all[adt].variants[variant as usize];
        if definition.shape != Shape::Tuple {
            self.wrong_shape((adt, variant), path, span);
            return PatternKind::Error(fields);
        }
        if let Some(field) = self.private_field((adt, variant)) {
            self.has_private_fields((adt, variant), field, span, "use the fields one by one, as in `a.0`");
            return PatternKind::Error(fields);
        }
        if fields.len() != definition.fields.len() {
            self.wrong_count((adt, variant), fields.len(), span);
            return PatternKind::Error(fields);
        }
        PatternKind::Adt { adt, variant, fields: (0..).zip(fields).collect() }
    }

    /// Lowers `V::Pair { a: p, .. }`.
    fn struct_pattern(
        &mut self,
        id: ast::NodeId,
        path: &'p ast::Path,
        fields: &'p [ast::FieldPattern],
        rest: bool,
    ) -> PatternKind {
        let variant = self.variant(id, path, "pattern");
        let patterns: Vec<_> = fields.iter().map(|field| self.pattern(&field.pattern)).collect();
        let Some((adt, variant)) = variant else { return PatternKind::Error(patterns) };
        let at = path.name.span;
        if self.adts.all[adt].variants[variant as usize].shape == Shape::Tuple {
            self.wrong_shape((adt, variant), path, at);
            return PatternKind::Error(patterns);
        }
        let names = fields.iter().map(|field| field.name);
        match self.field_indexes((adt, variant), names) {
            Ok((indexes, missing)) if missing.is_empty() || rest => {
                PatternKind::Adt { adt, variant, fields: indexes.into_iter().zip(patterns).collect() }
            }
            Ok(_) if let Some(field) = self.private_field((adt, variant)) => {
                let help = "write `..` at the end for the fields that can't be used here";
                self.has_private_fields((adt, variant), field, at, help);
                PatternKind::Error(patterns)
            }
            Ok((_, missing)) => {
                self.missing_patterns(&missing, at);
                PatternKind::Error(patterns)
            }
            Err(()) => PatternKind::Error(patterns),
        }
    }

    fn wrong_shape(&mut self, (adt, variant): VariantId, path: &ast::Path, at: Span) {
        let name = self.adts.all[adt].variant_name(variant, self.names);
        let help = self.how_to_write((adt, variant), path);
        let message = match self.adts.all[adt].variants[variant as usize].shape {
            Shape::Unit => format!("`{name}` has no fields"),
            Shape::Tuple => format!("the fields of `{name}` are in parentheses"),
            Shape::Named => format!("the fields of `{name}` have names"),
        };
        self.out.push(Diagnostic::error(Code::E0314, at, message).help(help));
    }

    fn missing_patterns(&mut self, missing: &[Ident], at: Span) {
        let (fields, are) = self.list_fields(missing);
        let message = format!("{fields} {are} missing");
        let error = Diagnostic::error(Code::E0314, at, message).label("missing here");
        self.out.push(error.help("write `..` at the end for fields that aren't needed"));
    }

    /// Names fields in an error, and returns the right form of `is`.
    pub(super) fn list_fields(&self, fields: &[Ident]) -> (String, &'static str) {
        let shown = fields.iter().take(MOST_NAMES).map(|name| format!("`{}`", self.names.get(name.name)));
        let mut shown: Vec<_> = shown.collect();
        if fields.len() > MOST_NAMES {
            shown.push(format!("{} more", fields.len() - MOST_NAMES));
        }
        let (last, others) = shown.split_last().expect("there is a field");
        match others {
            [] => (format!("the field {last}"), "is"),
            _ => (format!("the fields {} and {last}", others.join(", ")), "are"),
        }
    }
}
