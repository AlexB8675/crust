//! Finds an order in which constants, types and array lengths can be worked out: each one after everything that it
//! needs. Reports those that need themselves.

use crust_diagnostics::Diagnostics;
use crust_hir::{Body, ExprKind, Length, Program, TypeRefId, TypeRefKind};
use crust_resolve::{AdtId, ConstId, StaticId};
use crust_source::{Id, Interner, Span};

use crate::errors::needs_itself;
use crust_hir::LengthId;

/// Something that has to be worked out before others can use it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Item {
    /// The type and the value of a constant.
    Const(ConstId),
    /// The type of a global variable. Nothing needs its value.
    StaticType(StaticId),
    /// The types of the fields of a struct or an enum.
    Adt(AdtId),
    Length(LengthId),
}

/// Something that is needed, and where the source says so.
type Need = (Item, Span);

/// Collects what one item needs.
struct Needs<'a> {
    program: &'a Program,
    found: Vec<Need>,
}

impl Needs<'_> {
    fn of(program: &Program, item: Item) -> Vec<Need> {
        let mut needs = Needs { program, found: Vec::new() };
        match item {
            Item::Const(id) => {
                needs.written_type(program.consts[id].ty);
                needs.body(&program.consts[id].body);
            }
            Item::StaticType(id) => needs.written_type(program.statics[id].ty),
            Item::Adt(id) => {
                let fields = program.adts[id].variants.iter().flat_map(|variant| &variant.fields);
                fields.for_each(|field| needs.written_type(field.ty));
            }
            Item::Length(id) => needs.body(&program.lengths[id]),
        }
        needs.found
    }

    /// The lengths in a type, and the structs and enums whose values are in its values. Behind a pointer, these can
    /// be defined later.
    fn written_type(&mut self, id: TypeRefId) {
        let mut todo = vec![(id, true)];
        while let Some((id, is_inside)) = todo.pop() {
            match &self.program.types[id].kind {
                TypeRefKind::Pointer { to: part, .. } | TypeRefKind::Slice { of: part, .. } => {
                    todo.push((*part, false));
                }
                TypeRefKind::Array { of, len } => {
                    todo.push((*of, is_inside));
                    self.length(*len);
                }
                TypeRefKind::Tuple(parts) => todo.extend(parts.iter().rev().map(|part| (*part, is_inside))),
                TypeRefKind::Adt(adt) if is_inside => {
                    self.found.push((Item::Adt(*adt), self.program.type_span(id)));
                }
                TypeRefKind::Adt(_) | TypeRefKind::Primitive(_) | TypeRefKind::Unit | TypeRefKind::Error => {}
            }
        }
    }

    fn length(&mut self, len: Length) {
        if let Length::Calculated(id) = len {
            let body = &self.program.lengths[id];
            self.found.push((Item::Length(id), body.exprs[body.root].span));
        }
    }

    fn body(&mut self, body: &Body) {
        for expr in body.exprs.iter() {
            match expr.kind {
                ExprKind::Const(id) => self.found.push((Item::Const(id), expr.span)),
                ExprKind::Static(id) => self.found.push((Item::StaticType(id), expr.span)),
                ExprKind::Construct { adt, .. } => self.found.push((Item::Adt(adt), expr.span)),
                ExprKind::Repeat { len, .. } => self.length(len),
                ExprKind::Cast { ty, .. } => self.written_type(ty),
                _ => {}
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    New,
    /// What it needs is being looked at. This is its position among those that are open.
    Open(usize),
    Done,
}

/// An item that is being looked at.
struct Open {
    item: Item,
    needs: Vec<Need>,
    /// How many of them have been looked at.
    next: usize,
    /// How many of the open items up to this one aren't structs or enums.
    others: usize,
}

impl Open {
    /// What it needs that is being looked at.
    fn current(&self) -> Need {
        self.needs[self.next - 1]
    }
}

/// Finds an order for all constants, types and lengths of a program. Those that need themselves are reported, unless
/// all of them are structs and enums, which is a different error. They still get a place in the order.
///
/// This is a depth-first search with its own stack, since constants can depend on each other in long chains.
pub(crate) fn order(program: &Program, names: &Interner, out: &mut Diagnostics) -> Vec<Item> {
    let consts = program.consts.iter_enumerated().map(|(id, _)| Item::Const(id));
    let statics = program.statics.iter_enumerated().map(|(id, _)| Item::StaticType(id));
    let adts = program.adts.iter_enumerated().map(|(id, _)| Item::Adt(id));
    let lengths = program.lengths.iter_enumerated().map(|(id, _)| Item::Length(id));
    let all: Vec<_> = consts.chain(statics).chain(adts).chain(lengths).collect();
    let starts = {
        let after_consts = program.consts.len();
        let after_statics = after_consts + program.statics.len();
        [0, after_consts, after_statics, after_statics + program.adts.len()]
    };
    let position = |item: Item| match item {
        Item::Const(id) => starts[0] + id.index(),
        Item::StaticType(id) => starts[1] + id.index(),
        Item::Adt(id) => starts[2] + id.index(),
        Item::Length(id) => starts[3] + id.index(),
    };

    let mut states = vec![State::New; all.len()];
    let mut order = Vec::with_capacity(all.len());
    let mut open: Vec<Open> = Vec::new();
    // The open items that are in a reported circle: from the first position to the second one.
    let mut reported: Vec<(usize, usize)> = Vec::new();
    for &first in &all {
        let mut next = (states[position(first)] == State::New).then_some(first);
        loop {
            if let Some(item) = next.take() {
                states[position(item)] = State::Open(open.len());
                let others = open.last().map_or(0, |last| last.others);
                let others = others + usize::from(!matches!(item, Item::Adt(_)));
                open.push(Open { item, needs: Needs::of(program, item), next: 0, others });
            }
            let Some(top) = open.last_mut() else { break };
            if top.next == top.needs.len() {
                states[position(top.item)] = State::Done;
                order.push(top.item);
                open.pop();
                if let Some((from, to)) = reported.pop()
                    && from < open.len()
                {
                    reported.push((from, to.min(open.len() - 1)));
                }
                continue;
            }
            top.next += 1;
            let (needed, _) = top.current();
            match states[position(needed)] {
                State::New => next = Some(needed),
                State::Open(start) => {
                    let circle = &open[start..];
                    let others = circle[circle.len() - 1].others - circle[0].others;
                    let has_only_types = others == 0 && matches!(needed, Item::Adt(_));
                    let is_known = reported.last().is_some_and(|(_, to)| *to >= start);
                    if !has_only_types && !is_known {
                        let steps: Vec<_> = circle.iter().map(|open| (open.item, open.current().1)).collect();
                        out.push(needs_itself(program, names, &steps));
                        reported.push((start, open.len() - 1));
                    }
                }
                State::Done => {}
            }
        }
    }
    order
}
