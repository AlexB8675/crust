//! Lowers expressions that make structs and enums, and checks that every field gets one value.

use crust_diagnostics::{Code, Diagnostic};
use crust_resolve::{AdtId, Resolution, private};
use crust_source::{Ident, Span};
use crust_syntax::ast::{self, FieldValue, NodeId};

use super::Lowerer;
use super::types::VariantId;
use crate::hir::*;

/// The help when a new value needs fields that are private.
const HOW_TO_MAKE: &str = "call a function of its module that does this";

impl<'p> Lowerer<'_, 'p> {
    /// The struct or variant that the path at `node` refers to, if it is one.
    pub(super) fn known_variant(&self, node: NodeId) -> Option<VariantId> {
        match self.types.resolution(node)? {
            Resolution::Variant(adt, variant) => Some((adt, variant)),
            Resolution::Adt(adt) if self.adts.all[adt].kind == AdtKind::Struct => Some((adt, 0)),
            _ => None,
        }
    }

    /// The struct or variant that the path at `node` must refer to. Reports it if there is none, unless that has been
    /// reported. `wanted` is what the path would be: a value or a pattern.
    pub(super) fn variant(&mut self, node: NodeId, path: &ast::Path, wanted: &str) -> Option<VariantId> {
        let known = self.known_variant(node);
        match self.types.resolution(node) {
            Some(Resolution::Adt(adt)) if known.is_none() => self.enum_alone(adt, path, wanted),
            Some(Resolution::Member(adt)) => self.unknown_variant(adt, path),
            _ => {}
        }
        known
    }

    /// Lowers `P { x: 1 }`. `variant` is `None` if there is nothing with this name, which was reported.
    pub(super) fn struct_literal(
        &mut self,
        variant: Option<VariantId>,
        path: &ast::Path,
        fields: &'p [FieldValue],
        span: Span,
    ) -> ExprKind {
        let values: Vec<_> = fields.iter().map(|field| self.expr(&field.value)).collect();
        let Some((adt, variant)) = variant else { return self.broken(values, span) };
        let name = path.name.span;
        if self.adts.all[adt].variants[variant as usize].shape == Shape::Tuple {
            let shown = self.adts.all[adt].variant_name(variant, self.names);
            let message = format!("the fields of `{shown}` have no names");
            let error = Diagnostic::error(Code::E0314, name, message);
            self.out.push(error.help(self.how_to_write((adt, variant), path)));
            return self.broken(values, span);
        }
        match self.field_indexes((adt, variant), fields.iter().map(|field| field.name)) {
            Ok((indexes, missing)) if missing.is_empty() => {
                ExprKind::Construct { adt, variant, fields: indexes.into_iter().zip(values).collect() }
            }
            Ok(_) if let Some(field) = self.private_field((adt, variant)) => {
                self.has_private_fields((adt, variant), field, name, HOW_TO_MAKE);
                self.broken(values, span)
            }
            Ok((_, missing)) => {
                let (fields, _) = self.list_fields(&missing);
                let have = if missing.len() == 1 { "has" } else { "have" };
                let message = format!("{fields} {have} no value");
                self.out.push(Diagnostic::error(Code::E0314, name, message).label("missing here"));
                self.broken(values, span)
            }
            Err(()) => self.broken(values, span),
        }
    }

    /// Finds the fields with these names. Returns their indexes, and the fields that aren't among them.
    ///
    /// Fails if a field doesn't exist or is there twice, which is reported.
    pub(super) fn field_indexes(
        &mut self,
        id: VariantId,
        names: impl Iterator<Item = Ident>,
    ) -> Result<(Vec<u32>, Vec<Ident>), ()> {
        let adts = self.adts;
        let known = &adts.all[id.0].variants[id.1 as usize].fields;
        let mut given: Vec<Option<Span>> = vec![None; known.len()];
        let mut found = Vec::new();
        let mut is_broken = false;
        for name in names {
            let Some(&index) = adts.fields.get(&(id, name.name)) else {
                self.unknown_field(id, name);
                is_broken = true;
                continue;
            };
            let field = known[index as usize];
            if !self.can_use(id, field) {
                let error = private("field", self.names.get(name.name), name.span, self.field_span(field));
                self.out.push(error);
                is_broken = true;
            }
            if let Some(first) = given[index as usize].replace(name.span) {
                let message = format!("the field `{}` is given twice", self.names.get(name.name));
                let error = Diagnostic::error(Code::E0314, name.span, message).label("given again here");
                self.out.push(error.also(first, "first given here"));
                is_broken = true;
            }
            found.push(index);
        }
        // If a name is wrong, it was probably meant for one that is missing.
        if is_broken {
            return Err(());
        }
        let missing = known.iter().zip(&given).filter(|(_, given)| given.is_none());
        Ok((found, missing.filter_map(|(field, _)| field.name).collect()))
    }

    /// Whether this module can use a field.
    fn can_use(&self, (adt, _): VariantId, field: Field) -> bool {
        self.tree.can_use(self.types.module, self.adts.all[adt].module, field.is_pub)
    }

    /// The first field that this module can't use.
    pub(super) fn private_field(&self, id: VariantId) -> Option<Field> {
        let fields = &self.adts.all[id.0].variants[id.1 as usize].fields;
        fields.iter().copied().find(|field| !self.can_use(id, *field))
    }

    /// Where a field is defined.
    fn field_span(&self, field: Field) -> Span {
        field.name.map_or(self.adts.refs[field.ty].span, |name| name.span)
    }

    /// Reports a value or a pattern that needs every field of a struct, while `field` is private.
    pub(super) fn has_private_fields(
        &mut self,
        (adt, variant): VariantId,
        field: Field,
        at: Span,
        help: &str,
    ) {
        let shown = self.adts.all[adt].variant_name(variant, self.names);
        let message = format!("`{shown}` has private fields");
        let error = Diagnostic::error(Code::E0207, at, message).label("this needs all of them");
        let error = error.also(self.field_span(field), "this one has no `pub`");
        self.out.push(error.help(help));
    }

    /// Lowers `Meters(1.5)`, where `path` is the name of a struct or a variant.
    pub(super) fn tuple_struct(
        &mut self,
        (adt, variant): VariantId,
        path: &ast::Path,
        args: &'p [ast::Expr],
    ) -> ExprKind {
        let span = path.span();
        let values: Vec<_> = args.iter().map(|arg| self.expr(arg)).collect();
        let definition = &self.adts.all[adt].variants[variant as usize];
        if definition.shape != Shape::Tuple {
            self.not_a_value((adt, variant), path, span);
            return self.broken(values, span);
        }
        if let Some(field) = self.private_field((adt, variant)) {
            self.has_private_fields((adt, variant), field, span, HOW_TO_MAKE);
            return self.broken(values, span);
        }
        if values.len() == definition.fields.len() {
            return ExprKind::Construct { adt, variant, fields: (0..).zip(values).collect() };
        }
        // The parser puts an error at the end if it couldn't read all values.
        if !args.last().is_some_and(|arg| matches!(arg.kind, ast::ExprKind::Error)) {
            self.wrong_count((adt, variant), values.len(), span);
        }
        self.broken(values, span)
    }

    /// Lowers the name of a struct or variant that stands alone. That is a value only if it has no fields.
    pub(super) fn variant_alone(
        &mut self,
        (adt, variant): VariantId,
        path: &ast::Path,
        span: Span,
    ) -> ExprKind {
        if self.adts.all[adt].variants[variant as usize].shape == Shape::Unit {
            return ExprKind::Construct { adt, variant, fields: Vec::new() };
        }
        self.not_a_value((adt, variant), path, span);
        ExprKind::Error
    }

    /// An unknown value that still has the expressions in it, so that they are checked.
    pub(super) fn broken(&mut self, stmts: Vec<ExprId>, span: Span) -> ExprKind {
        let tail = Some(self.push(ExprKind::Error, span));
        ExprKind::Block { stmts, tail }
    }

    /// How a value or a pattern of this kind is written, if `path` is its name in the source.
    pub(super) fn how_to_write(&self, (adt, variant): VariantId, path: &ast::Path) -> String {
        let name = path.text(self.names);
        match self.adts.all[adt].variants[variant as usize].shape {
            Shape::Unit => format!("write `{name}`, without parentheses"),
            Shape::Tuple => format!("write `{name}(…)`"),
            Shape::Named => format!("write `{name} {{ … }}`"),
        }
    }

    fn not_a_value(&mut self, (adt, variant): VariantId, path: &ast::Path, span: Span) {
        let help = self.how_to_write((adt, variant), path);
        let what = match self.adts.all[adt].kind {
            AdtKind::Struct => "struct",
            AdtKind::Enum => "variant",
        };
        let name = self.adts.all[adt].variant_name(variant, self.names);
        let message = format!("expected a value, found the {what} `{name}`");
        self.out.push(Diagnostic::error(Code::E0300, span, message).help(help));
    }

    /// Reports the name of an enum where a value or a pattern is needed.
    pub(super) fn enum_alone(&mut self, adt: AdtId, path: &ast::Path, wanted: &str) {
        let definition = &self.adts.all[adt];
        let message =
            format!("expected a {wanted}, found the enum `{}`", self.names.get(definition.name.name));
        let mut error = Diagnostic::error(Code::E0300, path.name.span, message);
        if let Some(first) = definition.variants.first() {
            let (path, first) = (path.text(self.names), self.names.get(first.name.name));
            error = error.help(format!("write one of its variants, such as `{path}::{first}`"));
        }
        self.out.push(error);
    }

    fn unknown_variant(&mut self, adt: AdtId, path: &ast::Path) {
        let wanted = path.name;
        let (names, definition) = (self.names, &self.adts.all[adt]);
        let (ty, shown) = (names.get(definition.name.name), names.get(wanted.name));
        let message = format!("`{ty}` has no variant `{shown}`");
        let mut error = Diagnostic::error(Code::E0311, wanted.span, message);
        let (last, others) = path.prefix.split_last().expect("a variant is in a type");
        let owner = ast::Path { prefix: others.to_vec(), name: *last };
        error.help = match definition.kind {
            AdtKind::Struct => Some(format!("`{ty}` is a struct: {}", self.how_to_write((adt, 0), &owner))),
            AdtKind::Enum => {
                let known = definition.variants.iter().map(|variant| names.get(variant.name.name));
                let meant = self.suggester.closest(shown, known);
                meant.map(|meant| format!("did you mean `{}::{meant}`?", owner.text(names)))
            }
        };
        self.out.push(error);
    }

    fn unknown_field(&mut self, (adt, variant): VariantId, field: Ident) {
        let (names, adts) = (self.names, self.adts);
        let ty = self.adts.all[adt].variant_name(variant, names);
        let wanted = names.get(field.name);
        let message = format!("`{ty}` has no field `{wanted}`");
        let mut error = Diagnostic::error(Code::E0311, field.span, message);
        let known = adts.all[adt].variants[variant as usize].fields.iter();
        let (tree, module) = (self.tree, self.types.module);
        let visible = known.filter(|field| tree.can_use(module, adts.all[adt].module, field.is_pub));
        let visible = visible.filter_map(|field| field.name).map(|name| names.get(name.name));
        error.help = self.suggester.closest(wanted, visible).map(|meant| format!("did you mean `{meant}`?"));
        self.out.push(error);
    }

    pub(super) fn wrong_count(&mut self, (adt, variant): VariantId, given: usize, at: Span) {
        let definition = &self.adts.all[adt];
        let takes = definition.variants[variant as usize].fields.len();
        let noun = if takes == 1 { "value" } else { "values" };
        let were = if given == 1 { "was" } else { "were" };
        let shown = definition.variant_name(variant, self.names);
        let message = format!("`{shown}` takes {takes} {noun}, but {given} {were} given");
        let error = Diagnostic::error(Code::E0301, at, message);
        self.out.push(error.also(definition.variants[variant as usize].name.span, "defined here"));
    }
}
