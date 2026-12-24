//! Tidies a body after the checks: fewer blocks and jumps, with the same meaning.

use crust_source::{Id, IdVec, parallel};

use crate::mir::*;

/// Skips blocks that only jump on, joins blocks that always run one after the other, and drops blocks that
/// nothing reaches. Also removes the marks for the checks. Blocks keep their order and are renumbered.
pub fn simplify(program: &mut Program) {
    let fns = std::mem::take(&mut program.fns);
    let weight = |function: &Function| function.span.length();
    let fns = parallel::map(fns, weight, |mut function| {
        function.body.as_mut().map(simplify_body);
        function
    });
    program.fns = fns.into_iter().collect();
}

fn simplify_body(body: &mut Body) {
    let mut blocks: Vec<Block> = std::mem::take(&mut body.blocks).into_iter().collect();
    for block in &mut blocks {
        block.statements.retain(|statement| match statement.kind {
            StatementKind::Assign { .. } | StatementKind::SetVariant { .. } => true,
            StatementKind::Declare(_) | StatementKind::Read(_) | StatementKind::Change(_) => false,
        });
    }
    skip_empty_blocks(&mut blocks);
    join_blocks(&mut blocks);
    body.blocks = keep_reachable(blocks);
}

/// Makes every jump to a block that only jumps on go straight to its destination.
fn skip_empty_blocks(blocks: &mut [Block]) {
    #[derive(Clone, Copy)]
    enum Destination {
        Unknown,
        /// On the path being followed. Meeting it again means the path is an endless loop.
        OnPath,
        Known(BlockId),
    }
    let mut destinations = vec![Destination::Unknown; blocks.len()];
    let mut path = Vec::new();
    for start in 0..blocks.len() {
        let mut at = start;
        let end = loop {
            if let Destination::Known(end) = destinations[at] {
                break end;
            }
            let next = match blocks[at].terminator.kind {
                TerminatorKind::Goto(next) if blocks[at].statements.is_empty() => next,
                _ => break BlockId::from_index(at),
            };
            if let Destination::OnPath = destinations[at] {
                break BlockId::from_index(at);
            }
            destinations[at] = Destination::OnPath;
            path.push(at);
            at = next.index();
        };
        destinations[at] = Destination::Known(end);
        for block in path.drain(..) {
            destinations[block] = Destination::Known(end);
        }
    }
    for block in blocks {
        block.terminator.kind.for_each_target_mut(|target| {
            if let Destination::Known(end) = destinations[target.index()] {
                *target = end;
            }
        });
    }
}

/// Whether each block can be reached from the start.
fn reachable(blocks: &[Block]) -> Vec<bool> {
    let mut reached = vec![false; blocks.len()];
    let mut open = vec![BlockId::ENTRY];
    while let Some(id) = open.pop() {
        if !std::mem::replace(&mut reached[id.index()], true) {
            open.extend(blocks[id.index()].terminator.kind.targets());
        }
    }
    reached
}

/// Joins blocks that follow each other when the first always jumps to the second and nothing else does. Others stay
/// apart, since moving code could tear a scope to pieces.
fn join_blocks(blocks: &mut [Block]) {
    let reached = reachable(blocks);
    let mut jumps_to = vec![0; blocks.len()];
    jumps_to[BlockId::ENTRY.index()] = 1;
    for (block, _) in blocks.iter().zip(&reached).filter(|(_, reached)| **reached) {
        block.terminator.kind.targets().for_each(|target| jumps_to[target.index()] += 1);
    }
    let mut first = BlockId::ENTRY.index();
    for next in (1..blocks.len()).filter(|index| reached[*index]) {
        let is_joined =
            matches!(blocks[first].terminator.kind, TerminatorKind::Goto(to) if to.index() == next);
        if !is_joined || jumps_to[next] != 1 {
            first = next;
            continue;
        }
        let Terminator { span, scope, .. } = blocks[next].terminator;
        let unreachable = Terminator { kind: TerminatorKind::Unreachable, span, scope };
        let terminator = std::mem::replace(&mut blocks[next].terminator, unreachable);
        let mut statements = std::mem::take(&mut blocks[next].statements);
        blocks[first].statements.append(&mut statements);
        blocks[first].terminator = terminator;
    }
}

fn keep_reachable(blocks: Vec<Block>) -> IdVec<BlockId, Block> {
    let reached = reachable(&blocks);
    let mut kept = 0;
    let new_ids: Vec<_> = reached
        .iter()
        .map(|reached| {
            kept += usize::from(*reached);
            BlockId::from_index(kept.saturating_sub(1))
        })
        .collect();
    let renumber = |(mut block, _): (Block, bool)| {
        block.terminator.kind.for_each_target_mut(|target| *target = new_ids[target.index()]);
        block
    };
    blocks.into_iter().zip(reached).filter(|(_, reached)| *reached).map(renumber).collect()
}
