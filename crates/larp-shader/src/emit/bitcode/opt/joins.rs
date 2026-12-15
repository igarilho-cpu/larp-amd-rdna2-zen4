//! Passes over the finished graph that lower what AMD's D3D12 compiler (RDNA 2) asks for in
//! registers. Run by `Shader::finish` once every other pass is done, so nothing here feeds the
//! passes above ([`super::MODULE`]): `LARP_SHADER_OPT` without their bits leaves each program
//! byte for byte as it was.
//!
//! Ported from Edynu/larp-amd-rdna (GPL-3.0), by Edynu.

use std::collections::HashMap;

use super::super::{
    Attr, Bin, Block, Inst, MdDef, Module, Op, Term, Ty, TypeDef, V, for_each_operand, pred,
    successors,
};
use super::{JUMPS, TAILS, map_operands};

impl Module {
    /// Runs the passes of this file named in `joins` ([`super::JOINS`]), after [`Module::optimise`].
    /// `abort`: the block a lane at its iteration limit ends in, where loops are to leave by their
    /// own exits instead ([`Module::limit_exits`]): after the jump-only blocks are left out, before
    /// the joins are copied, as Edynu measured it.
    pub(in crate::emit) fn finish_joins(&mut self, joins: u32, abort: Option<usize>) {
        if self.blocks.is_empty() {
            return;
        }
        if joins & JUMPS != 0 {
            self.forward();
        }
        if let Some(abort) = abort
            && self.limit_exits(abort) > 0
        {
            self.drop_dead();
            // (and the jump-only blocks the dead code leaves)
            if joins & JUMPS != 0 {
                self.forward();
            }
        }
        // Last: on the blocks as they are written (a join's size, which blocks are empty).
        if joins & TAILS != 0 {
            self.tails();
        }
    }

    /// [`JUMPS`]: a block with no joins and no instructions that only jumps
    /// on is left out. The blocks that branch to it branch to its target
    /// instead, and the target's joins take what they took from it from each
    /// of them. Left as it is: the entry, a block that jumps to itself, a
    /// block a branch reaches by both of its ways, and a block one of whose
    /// predecessors already reaches the target another way (the join would
    /// need one value for that predecessor where it has two).
    ///
    /// Exact: a value a join takes from the left-out block is defined in a
    /// block above it (or is a constant), and a block above it is above each
    /// block that branches to it.
    ///
    /// Why: AMD's D3D12 compiler (RDNA 2) keeps separate registers and merges
    /// for each path through such a block. Leaving them out, as DXC's
    /// `-simplifycfg` does, took 577248728544d74b from 96 to 48 VGPRs and
    /// 8cb27ccf2d50c606 from 160 to 96 (Edynu, `docs/amd-rdna2-performance-notes.md` there).
    /// A loop left with several back edges gets one latch again afterwards
    /// ([`Module::single_latches`], before the module is written).
    pub(in crate::emit) fn forward(&mut self) -> bool {
        let n = self.blocks.len();
        let reached = self.reached();
        // Per block: the reached blocks that branch to it, once per edge.
        let mut preds: Vec<Vec<usize>> = vec![Vec::new(); n];
        for b in (0..n).filter(|&b| reached[b]) {
            for &s in successors(self.blocks[b].term).iter() {
                preds[s].push(b);
            }
        }
        let mut changed = false;
        for e in 1..n {
            let Some(Term::Br(t)) = self.blocks[e].term else {
                continue;
            };
            let empty = self.blocks[e].phis.is_empty() && self.blocks[e].body.is_empty();
            if !reached[e] || !empty || t == e || preds[e].is_empty() {
                continue;
            }
            let from = preds[e].clone();
            let twice = from.iter().enumerate().any(|(k, p)| from[..k].contains(p));
            if twice || from.iter().any(|p| preds[t].contains(p)) {
                continue;
            }
            for &p in &from {
                self.blocks[p].term = match self.blocks[p].term {
                    Some(Term::Br(_)) => Some(Term::Br(t)),
                    Some(Term::CondBr(c, a, b)) => {
                        Some(Term::CondBr(c, if a == e { t } else { a }, if b == e { t } else { b }))
                    }
                    other => other,
                };
            }
            for k in 0..self.blocks[t].phis.len() {
                let p = self.blocks[t].phis[k];
                if let Op::Phi(incoming) = &mut self.insts[p as usize].op
                    && let Some(at) = incoming.iter().position(|&(_, b)| b == e)
                {
                    let (v, _) = incoming.remove(at);
                    incoming.extend(from.iter().map(|&q| (v, q)));
                }
            }
            preds[t].retain(|&q| q != e);
            preds[t].extend(&from);
            preds[e].clear();
            changed = true;
        }
        changed
    }

    /// A pixel program in which nothing makes the lanes run in whole quads
    /// (no sample with implicit derivatives, no derivative or level of
    /// detail, no quad operation) runs no helper lane on AMD's D3D12
    /// compiler: without whole-quad mode EXEC is the covered lanes, so
    /// `isHelperLane` is false in every lane that runs. Each such call
    /// becomes `false` (an `and` of two, which FOLD folds; DEAD drops the
    /// selects' other side): the reads of their own value a helper lane makes
    /// in a waterfall loop (`Lower::helper_reads_own`) go, and the vector
    /// loads behind them become scalar again. Returns how many calls.
    ///
    /// Only for AMD under Windows' own D3D12 (`lower::host_native_amd`): the
    /// selects keep helper lanes out of a hang where other drivers run them.
    pub(in crate::emit) fn helpers_never_run(&mut self) -> usize {
        // Sample, SampleBias, SampleCmp, CalculateLOD, the derivatives, the quad
        // operations, WriteSamplerFeedback(Bias), QuadVote, SampleCmpBias.
        const QUADS: [i64; 14] = [60, 61, 64, 81, 83, 84, 85, 86, 122, 123, 174, 175, 222, 255];
        const IS_HELPER_LANE: i64 = 221;
        let mut calls = Vec::new();
        for (i, inst) in self.insts.iter().enumerate() {
            let Op::Call(f, args) = &inst.op else { continue };
            if !self.funcs[*f as usize].name.starts_with("dx.op.") {
                continue;
            }
            match args.first().and_then(|&a| self.int_value(a)) {
                Some(IS_HELPER_LANE) => calls.push(i),
                Some(k) if QUADS.contains(&k) => return 0,
                _ => {}
            }
        }
        let no = self.bool(false);
        for &i in &calls {
            self.insts[i].op = Op::Bin(Bin::And, no, no);
        }
        calls.len()
    }
}

/// A join [`Module::tails`] may copy into its predecessors.
#[derive(Debug)]
struct Tail {
    block: usize,
    /// Its joins, instructions and branch.
    lines: usize,
    /// The blocks that branch to it, each once, in reverse postorder.
    preds: Vec<usize>,
    /// Whether a block below it reads one of its values.
    read_below: bool,
}

/// How much bigger [`Module::tails`] may make a program: an eighth of its
/// joins, instructions and branches. 39f0e9aeb156a61c, the most copies of
/// any program measured, grew by 9.8%.
const TAILS_GROWTH: usize = 8;

/// At most this many joins are copied in one program (39f0e9aeb156a61c, the
/// most measured, 245); past it nothing is.
const TAILS_ROUNDS: usize = 1024;

/// Whether `k`, the opcode of a `dx.op` call, may not be copied apart: an
/// operation whose result depends on which lanes run it together (wave and
/// quad operations; derivatives, and the samples and level of detail that
/// take them implicitly: Sample, SampleBias, SampleCmp, CalculateLOD,
/// WriteSamplerFeedback(Bias), SampleCmpBias), a barrier, or a mesh
/// program's call made once (SetMeshOutputCounts, DispatchMesh).
fn shared_opcode(k: i64) -> bool {
    matches!(
        k,
        60 | 61 | 64 | 80 | 81 | 83..=86 | 110..=123 | 165..=168 | 173..=175 | 222 | 244..=246 | 255
    )
}

impl Module {
    /// Whether instruction `i` must run once for the lanes of every path
    /// that reaches it ([`shared_opcode`], a call declared not to be
    /// duplicated, or a call of anything but a `dx.op`).
    fn shared(&self, i: u32) -> bool {
        let Op::Call(f, args) = &self.insts[i as usize].op else {
            return false;
        };
        let func = &self.funcs[*f as usize];
        let Some(name) = func.name.strip_prefix("dx.op.") else {
            return true;
        };
        func.attr == Some(Attr::NoDuplicate)
            || ["wave", "quad", "deriv", "barrier", "calculateLOD"]
                .iter()
                .any(|p| name.starts_with(p))
            || args.first().and_then(|&a| self.int_value(a)).is_none_or(shared_opcode)
    }

    /// [`TAILS`]: a block S inside a loop that a conditional branch's region
    /// (the blocks reached from the branch before its immediate
    /// post-dominator) holds, and that a block outside the region also
    /// branches to, is copied into each block that branches to it: one that
    /// only jumps to it gets the copy at its end, one that branches gets a
    /// new block on that edge. The copies' joins become the value each
    /// predecessor gave; S's successors join each copy's values instead of
    /// S's, and a block below S that read one of S's values reads the
    /// copies' values joined where paths from different copies meet
    /// ([`Module::join_copies`]). The smallest such block first, then again
    /// on the new graph, until none is left. Where that would grow the
    /// program by more than an eighth ([`TAILS_GROWTH`]) nothing is copied:
    /// a program left part way was worse than one left as it was
    /// (6832a9da15c2e584, whose copies cascade: 5,085 instructions and 32
    /// bytes of scratch to 26,363 and 4,016 at the budget). Returns how many
    /// blocks were copied.
    ///
    /// Only where S is in a loop, in the same innermost loop as every block
    /// that branches to it, and its successors are in that loop; it is not
    /// a loop's header or latch (nor the one block before an empty latch,
    /// which `write` folds the latch into); a value of it read below it is a
    /// number (a join of a handle or a structure is not DXIL); no call in it
    /// must run together for the lanes of different paths
    /// ([`Module::shared`]). Not in a graph with a loop of two entries.
    ///
    /// Exact: each path runs one copy of the same instructions in the same
    /// order as it ran S's, with the same operands, and a value read below
    /// S is the one its path's copy computed; nothing that depends on which
    /// lanes run together is copied; no loop's header, latch or exit
    /// changes, so the graph stays reducible with the same loops.
    ///
    /// Why: such joins come from the console compiler's tail merging (two
    /// arms of a switch on the light type share their tail while the third
    /// jumps past it). AMD's D3D12 compiler (RDNA 2) structurizes the
    /// region with a path id and a select whose unused input is never
    /// written on one path; in a loop that register stays live from the
    /// program's start and round the back edge. Copied, 5cf00dc39042edaf
    /// took 113 VGPRs instead of 193 and 39f0e9aeb156a61c 192 and no
    /// scratch instead of 256 and 2,912 bytes (Edynu, `docs/amd-rdna2-performance-notes.md` there).
    /// The same outside loops, or at a loop's exits, made other programs
    /// worse.
    pub(in crate::emit) fn tails(&mut self) -> usize {
        let mut budget = None;
        // The module before the first copy, to go back to.
        let mut before: Option<(Vec<Inst>, Vec<Block>, usize)> = None;
        let mut copied = 0;
        loop {
            let (lines, candidates) = self.tail_candidates();
            if candidates.is_empty() {
                return copied;
            }
            let budget = *budget.get_or_insert(lines + lines / TAILS_GROWTH);
            let next = candidates
                .into_iter()
                .find(|c| lines + c.lines * (c.preds.len() - 1) <= budget)
                .filter(|_| copied < TAILS_ROUNDS);
            let Some(s) = next else {
                if let Some((insts, blocks, consts)) = before {
                    self.insts = insts;
                    self.blocks = blocks;
                    for c in self.consts.drain(consts..) {
                        self.const_ids.remove(&c);
                    }
                }
                return 0;
            };
            if before.is_none() {
                before = Some((self.insts.clone(), self.blocks.clone(), self.consts.len()));
            }
            self.copy_into_predecessors(&s);
            copied += 1;
        }
    }

    /// The program's size (joins, instructions and branches of the blocks
    /// reached), and the blocks [`Module::tails`] may copy, smallest first.
    fn tail_candidates(&self) -> (usize, Vec<Tail>) {
        const NONE: usize = usize::MAX;
        let n = self.blocks.len();
        if n == 0 {
            return (0, Vec::new());
        }
        let (rpo, preds, idom) = self.analyze();
        let succs = |b: usize| successors(self.blocks[b].term);
        let size = |b: usize| self.blocks[b].phis.len() + self.blocks[b].body.len() + 1;
        let lines = rpo.iter().map(|&b| size(b)).sum();
        let mut num = vec![NONE; n];
        for (k, &b) in rpo.iter().enumerate() {
            num[b] = k;
        }
        // Dominance as intervals of the dominator tree.
        let mut kids = vec![Vec::new(); n];
        for &b in &rpo[1..] {
            kids[idom[b]].push(b);
        }
        let (mut enter, mut leave) = (vec![0usize; n], vec![0usize; n]);
        let mut clock = 1;
        let mut stack = vec![(0usize, 0usize)];
        while let Some(top) = stack.last_mut() {
            let (b, k) = *top;
            if let Some(&c) = kids[b].get(k) {
                top.1 += 1;
                enter[c] = clock;
                clock += 1;
                stack.push((c, 0));
            } else {
                leave[b] = clock;
                clock += 1;
                stack.pop();
            }
        }
        let dominates = |a: usize, b: usize| enter[a] <= enter[b] && leave[b] <= leave[a];
        // Back edges. A retreating edge to a block that does not dominate
        // its source: a loop of two entries, left alone.
        let mut header = vec![false; n];
        let mut latch = vec![false; n];
        let mut latches = vec![Vec::new(); n];
        for &b in &rpo {
            for &s in succs(b).iter() {
                if dominates(s, b) {
                    header[s] = true;
                    latch[b] = true;
                    latches[s].push(b);
                } else if num[s] <= num[b] {
                    return (lines, Vec::new());
                }
            }
        }
        if !header.contains(&true) {
            return (lines, Vec::new());
        }
        // Natural loops, outer headers first: each block's innermost loop
        // (by its header) and each loop's enclosing one.
        let mut inner = vec![NONE; n];
        let mut outer = vec![NONE; n];
        let mut seen = vec![NONE; n];
        for &h in rpo.iter().filter(|&&h| header[h]) {
            outer[h] = inner[h];
            seen[h] = h;
            inner[h] = h;
            let mut stack = latches[h].clone();
            while let Some(x) = stack.pop() {
                if seen[x] != h {
                    seen[x] = h;
                    inner[x] = h;
                    stack.extend(&preds[x]);
                }
            }
        }
        let within = |x: usize, l: usize| {
            let mut c = inner[x];
            while c != NONE {
                if c == l {
                    return true;
                }
                c = outer[c];
            }
            false
        };
        // Immediate post-dominators: dominators of the reversed graph from a
        // block `n` every return goes to. `NONE` for a block no path leads
        // from to a return.
        let exit = n;
        let ends: Vec<usize> = rpo.iter().copied().filter(|&b| succs(b).is_empty()).collect();
        let mut back = Vec::new();
        let mut reached = vec![false; n + 1];
        reached[exit] = true;
        let mut stack = vec![(exit, 0usize)];
        while let Some(top) = stack.last_mut() {
            let (x, k) = *top;
            top.1 += 1;
            let next = if x == exit { ends.get(k) } else { preds[x].get(k) };
            match next {
                Some(&p) if !reached[p] => {
                    reached[p] = true;
                    stack.push((p, 0));
                }
                Some(_) => {}
                None => {
                    back.push(x);
                    stack.pop();
                }
            }
        }
        back.reverse();
        let mut rnum = vec![NONE; n + 1];
        for (k, &x) in back.iter().enumerate() {
            rnum[x] = k;
        }
        let mut ipdom = vec![NONE; n + 1];
        ipdom[exit] = exit;
        let mut changed = true;
        while changed {
            changed = false;
            for &b in &back[1..] {
                let s = succs(b);
                let to_exit = [exit];
                let outs: &[usize] = if s.is_empty() { &to_exit } else { &s };
                let mut new = NONE;
                for &p in outs {
                    if ipdom[p] == NONE {
                        continue;
                    }
                    new = if new == NONE {
                        p
                    } else {
                        let (mut x, mut y) = (p, new);
                        while x != y {
                            while rnum[x] > rnum[y] {
                                x = ipdom[x];
                            }
                            while rnum[y] > rnum[x] {
                                y = ipdom[y];
                            }
                        }
                        x
                    };
                }
                if new != ipdom[b] {
                    ipdom[b] = new;
                    changed = true;
                }
            }
        }
        // `write` folds an empty latch into its one predecessor: that block
        // is the latch as the driver sees it.
        let folded_latch = |s: usize, e: usize| {
            let k = &self.blocks[e];
            latch[e] && k.phis.is_empty() && k.body.is_empty() && preds[e] == [s]
        };
        let placed = |s: usize| {
            let l = inner[s];
            s != 0
                && l != NONE
                && !header[s]
                && !latch[s]
                && succs(s).iter().all(|&t| within(t, l) && !folded_latch(s, t))
                && preds[s].iter().all(|&p| inner[p] == l)
        };
        // Each branch's region: the blocks reached from its successors, not
        // by a back edge, before its immediate post-dominator (in the
        // branch's innermost loop). A block of it another block outside it
        // branches to is entered from the side.
        let mut region = vec![NONE; n];
        let mut checked = vec![false; n];
        let mut found = Vec::new();
        let mut members = Vec::new();
        let mut stack = Vec::new();
        for &b in &rpo {
            let Some(Term::CondBr(_, t, f)) = self.blocks[b].term else {
                continue;
            };
            let pd = ipdom[b];
            if t == f || inner[b] == NONE || pd == NONE || pd == exit || inner[pd] != inner[b] {
                continue;
            }
            members.clear();
            stack.clear();
            stack.extend([t, f].into_iter().filter(|&s| !dominates(s, b)));
            while let Some(x) = stack.pop() {
                if x == pd || x == b || region[x] == b {
                    continue;
                }
                region[x] = b;
                members.push(x);
                stack.extend(succs(x).iter().copied().filter(|&s| !dominates(s, x)));
            }
            for &x in &members {
                if !checked[x] && preds[x].iter().any(|&p| p != b && region[p] != b) {
                    checked[x] = true;
                    if placed(x) {
                        found.push(x);
                    }
                }
            }
        }
        if found.is_empty() {
            return (lines, Vec::new());
        }
        // Blocks a value of which is read anywhere but in the block itself or
        // by a successor's join on the edge from it, and cannot be joined
        // there (not a number), or is named by metadata.
        let mut def = vec![NONE; self.insts.len()];
        for &b in &rpo {
            for &i in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                def[i as usize] = b;
            }
        }
        let defined = |v: V| match v {
            V::Inst(i) => Some(def[i as usize]).filter(|&d| d != NONE),
            _ => None,
        };
        let number = |v: V| self.joinable(self.type_of(v));
        let mut escapes = vec![false; n];
        let mut read_below = vec![false; n];
        for &u in &rpo {
            let blk = &self.blocks[u];
            for &p in &blk.phis {
                if let Op::Phi(incoming) = &self.insts[p as usize].op {
                    for &(v, from) in incoming {
                        if let Some(d) = defined(v)
                            && (from != d || d == u)
                        {
                            read_below[d] = true;
                            // (a join of its own value: a loop's header)
                            escapes[d] |= d == u || !number(v);
                        }
                    }
                }
            }
            for &i in &blk.body {
                for_each_operand(&self.insts[i as usize].op, |v| {
                    if let Some(d) = defined(v)
                        && d != u
                    {
                        read_below[d] = true;
                        escapes[d] |= !number(v);
                    }
                });
            }
            if let Some(Term::CondBr(c, ..)) = blk.term
                && let Some(d) = defined(c)
                && d != u
            {
                read_below[d] = true;
                escapes[d] |= !number(c);
            }
        }
        for md in &self.mds {
            if let MdDef::Value(_, v) = md
                && let Some(d) = defined(*v)
            {
                escapes[d] = true;
            }
        }
        found.retain(|&s| {
            let blk = &self.blocks[s];
            !escapes[s]
                && blk.phis.iter().all(|&p| {
                    matches!(&self.insts[p as usize].op,
                        Op::Phi(incoming) if preds[s].iter().all(|q| incoming.iter().any(|x| x.1 == *q)))
                })
                && !blk.body.iter().any(|&i| self.shared(i))
        });
        let mut out: Vec<Tail> = found
            .into_iter()
            .map(|s| {
                let mut from = Vec::new();
                for &p in &preds[s] {
                    if !from.contains(&p) {
                        from.push(p);
                    }
                }
                Tail {
                    block: s,
                    lines: size(s),
                    preds: from,
                    read_below: read_below[s],
                }
            })
            .collect();
        out.sort_by_key(|c| (c.lines, num[c.block]));
        (lines, out)
    }

    /// Copies block `s.block` into each of its predecessors ([`Module::tails`]);
    /// the block is left empty and nothing reaches it.
    fn copy_into_predecessors(&mut self, s: &Tail) {
        let b = s.block;
        let phis = std::mem::take(&mut self.blocks[b].phis);
        let body = std::mem::take(&mut self.blocks[b].body);
        let term = self.blocks[b].term;
        let mut copies: Vec<(usize, HashMap<u32, V>)> = Vec::with_capacity(s.preds.len());
        for &q in &s.preds {
            let mut map: HashMap<u32, V> = HashMap::new();
            for &p in &phis {
                if let Op::Phi(incoming) = &self.insts[p as usize].op
                    && let Some(&(v, _)) = incoming.iter().find(|x| x.1 == q)
                {
                    map.insert(p, v);
                }
            }
            let target = match self.blocks[q].term {
                Some(Term::Br(t)) if t == b => q,
                Some(Term::CondBr(c, t, f)) => {
                    let nb = self.new_block();
                    let to = |x: usize| if x == b { nb } else { x };
                    self.blocks[q].term = Some(Term::CondBr(c, to(t), to(f)));
                    nb
                }
                _ => unreachable!("a predecessor that does not branch to its successor"),
            };
            let mapped = |map: &HashMap<u32, V>, v: V| match v {
                V::Inst(i) => map.get(&i).copied().unwrap_or(v),
                _ => v,
            };
            for &i in &body {
                let mut op = self.insts[i as usize].op.clone();
                map_operands(&mut op, |v| mapped(&map, v));
                let ty = self.insts[i as usize].ty;
                let new = self.insts.len() as u32;
                self.insts.push(Inst { ty, op });
                self.blocks[target].body.push(new);
                map.insert(i, V::Inst(new));
            }
            self.blocks[target].term = match term {
                Some(Term::CondBr(c, t, f)) => Some(Term::CondBr(mapped(&map, c), t, f)),
                other => other,
            };
            copies.push((target, map));
        }
        let mut targets: Vec<usize> = successors(term).to_vec();
        targets.dedup();
        for t in targets {
            for k in 0..self.blocks[t].phis.len() {
                let p = self.blocks[t].phis[k] as usize;
                let Op::Phi(incoming) = &self.insts[p].op else {
                    continue;
                };
                let mut joined = Vec::with_capacity(incoming.len() + copies.len());
                for &(v, from) in incoming {
                    if from != b {
                        joined.push((v, from));
                        continue;
                    }
                    for (target, map) in &copies {
                        let v = match v {
                            V::Inst(i) => map.get(&i).copied().unwrap_or(v),
                            _ => v,
                        };
                        joined.push((v, *target));
                    }
                }
                self.insts[p].op = Op::Phi(joined);
            }
        }
        if s.read_below {
            let olds: Vec<u32> = phis.iter().chain(&body).copied().collect();
            self.join_copies(&olds, &copies);
        }
    }

    /// Whether a join of values of type `ty` is DXIL: a number, not a
    /// handle, a structure or a pointer.
    fn joinable(&self, ty: Ty) -> bool {
        matches!(self.types[ty.0 as usize], TypeDef::Int(_) | TypeDef::Float | TypeDef::Double)
    }

    /// After [`Module::copy_into_predecessors`]: the blocks below the copied
    /// block that read its values (`olds`) read the copies' values instead
    /// (`copies`: each copy's block and what each old value is there),
    /// joined at the start of each block two or more blocks branch to on the
    /// way back to the copies (as Braun et al. build SSA form). A join of
    /// one value (round an inner loop) is that value.
    fn join_copies(&mut self, olds: &[u32], copies: &[(usize, HashMap<u32, V>)]) {
        enum At {
            Join(u32, usize),
            Body(u32),
            Branch,
        }
        let index: HashMap<u32, usize> = olds.iter().enumerate().map(|(k, &i)| (i, k)).collect();
        let old = |v: V| match v {
            V::Inst(i) => index.get(&i).copied(),
            _ => None,
        };
        let (rpo, preds, _) = self.analyze();
        let mut reads: Vec<Vec<(usize, At)>> = (0..olds.len()).map(|_| Vec::new()).collect();
        for &u in &rpo {
            let blk = &self.blocks[u];
            for &p in &blk.phis {
                if let Op::Phi(incoming) = &self.insts[p as usize].op {
                    for (k, &(v, _)) in incoming.iter().enumerate() {
                        if let Some(o) = old(v) {
                            reads[o].push((u, At::Join(p, k)));
                        }
                    }
                }
            }
            for &i in &blk.body {
                for_each_operand(&self.insts[i as usize].op, |v| {
                    if let Some(o) = old(v) {
                        reads[o].push((u, At::Body(i)));
                    }
                });
            }
            if let Some(Term::CondBr(c, ..)) = blk.term
                && let Some(o) = old(c)
            {
                reads[o].push((u, At::Branch));
            }
        }
        let copy_at: HashMap<usize, usize> = copies.iter().enumerate().map(|(k, c)| (c.0, k)).collect();
        let n = self.blocks.len();
        for (o, uses) in reads.into_iter().enumerate() {
            if uses.is_empty() {
                continue;
            }
            let v = olds[o];
            let ty = self.insts[v as usize].ty;
            let undef = self.undef(ty);
            // The blocks the value is asked for at the start of, back from
            // each read to the copies; a join where two or more branch to it.
            let mut join: Vec<Option<u32>> = vec![None; n];
            let mut asked = vec![false; n];
            let mut work = Vec::new();
            for (u, at) in &uses {
                let from = match at {
                    At::Join(p, k) => match &self.insts[*p as usize].op {
                        Op::Phi(incoming) => incoming[*k].1,
                        _ => continue,
                    },
                    _ => {
                        work.push(*u);
                        continue;
                    }
                };
                if !copy_at.contains_key(&from) {
                    work.push(from);
                }
            }
            let mut joins = Vec::new();
            while let Some(x) = work.pop() {
                if std::mem::replace(&mut asked[x], true) {
                    continue;
                }
                let mut from = preds[x].clone();
                from.sort_unstable();
                from.dedup();
                if from.len() > 1 {
                    let V::Inst(j) = self.phi(x, ty) else { unreachable!() };
                    join[x] = Some(j);
                    joins.push(x);
                }
                work.extend(from.into_iter().filter(|p| !copy_at.contains_key(p)));
            }
            let copied = |k: usize| copies[k].1.get(&v).copied().unwrap_or(undef);
            let start = |mut x: usize| loop {
                if let Some(j) = join[x] {
                    return V::Inst(j);
                }
                let Some(&p) = preds[x].first() else { return undef };
                if let Some(&k) = copy_at.get(&p) {
                    return copied(k);
                }
                x = p;
            };
            let end = |p: usize| match copy_at.get(&p) {
                Some(&k) => copied(k),
                None => start(p),
            };
            for &x in &joins {
                let incoming = preds[x].iter().map(|&p| (end(p), p)).collect();
                self.insts[join[x].unwrap() as usize].op = Op::Phi(incoming);
            }
            // Joins of one value (and of themselves) give that value.
            let mut same: HashMap<u32, V> = HashMap::new();
            let through = |same: &HashMap<u32, V>, mut w: V| {
                while let V::Inst(i) = w
                    && let Some(&r) = same.get(&i)
                {
                    w = r;
                }
                w
            };
            let mut changed = true;
            while changed {
                changed = false;
                for &x in &joins {
                    let j = join[x].unwrap();
                    let Op::Phi(incoming) = &self.insts[j as usize].op else { continue };
                    if same.contains_key(&j) {
                        continue;
                    }
                    let (mut one, mut many) = (None, false);
                    for &(w, _) in incoming {
                        let w = through(&same, w);
                        if w == V::Inst(j) || one == Some(w) {
                            continue;
                        }
                        if one.is_some() {
                            many = true;
                            break;
                        }
                        one = Some(w);
                    }
                    if !many {
                        same.insert(j, one.unwrap_or(undef));
                        changed = true;
                    }
                }
            }
            for &x in &joins {
                let j = join[x].unwrap();
                if same.contains_key(&j) {
                    self.blocks[x].phis.retain(|&p| p != j);
                } else if let Op::Phi(incoming) = &mut self.insts[j as usize].op {
                    incoming.iter_mut().for_each(|e| e.0 = through(&same, e.0));
                }
            }
            for (u, at) in uses {
                match at {
                    At::Join(p, k) => {
                        let from = match &self.insts[p as usize].op {
                            Op::Phi(incoming) => incoming[k].1,
                            _ => continue,
                        };
                        let w = through(&same, end(from));
                        if let Op::Phi(incoming) = &mut self.insts[p as usize].op {
                            incoming[k].0 = w;
                        }
                    }
                    At::Body(i) => {
                        let w = through(&same, start(u));
                        map_operands(&mut self.insts[i as usize].op, |x| if x == V::Inst(v) { w } else { x });
                    }
                    At::Branch => {
                        if let Some(Term::CondBr(c, t, f)) = self.blocks[u].term
                            && c == V::Inst(v)
                        {
                            let w = through(&same, start(u));
                            self.blocks[u].term = Some(Term::CondBr(w, t, f));
                        }
                    }
                }
            }
        }
    }
}

impl Module {
    /// `LARP_LIMIT_EXIT` (`lower::limit_exit`): a loop whose one back edge
    /// leaves for `abort` at the iteration limit (`br (count + 1 < limit),
    /// header, abort`, `count` a join of the header) tests the count at its
    /// first exit every pass goes through (a branch in the loop, above the
    /// latch, with one way out of the loop): that branch also leaves once the
    /// count is `limit - 1`, and the latch jumps back. An exit out of the
    /// program is taken for it only where the loop has no other. A loop with
    /// no such exit keeps the abort.
    ///
    /// Not exact at the limit: a lane that reaches it leaves the loop and
    /// goes on after it where it ended. The same for every lane below it (a
    /// lane that passes the exit below the limit, which the test adds to,
    /// reaches the latch with `count + 1 < limit`).
    ///
    /// Inside another loop, a lane that reached a limit also has a flag set
    /// ("stopped", a join of i1 values through the outermost loop around it,
    /// false where the lane enters that loop): every such exit in that loop
    /// leaves when it is set, and so does every back edge there of a loop of
    /// another kind (one with a test of its own at its back edge, or one that
    /// keeps its abort). Without it, the loops around one that reaches
    /// its limit each pass ran it to the limit again: up to 4,096 x 4,096
    /// passes a lane, a cutscene at 10 fps instead of 25 (compute
    /// eb62e8e10b72f527, Edynu, `docs/amd-rdna2-performance-notes.md` there). A lane below
    /// every limit never sets it.
    ///
    /// Returns how many loops were changed.
    pub(in crate::emit) fn limit_exits(&mut self, abort: usize) -> usize {
        let (rpo, preds, idom) = self.analyze();
        let n = self.blocks.len();
        let dominates = |a: usize, mut b: usize| loop {
            if a == b {
                return true;
            }
            if b == 0 || idom[b] == usize::MAX {
                return false;
            }
            b = idom[b];
        };
        let ends = |b: usize| {
            let k = &self.blocks[b];
            k.phis.is_empty() && k.body.is_empty() && matches!(k.term, Some(Term::Ret))
        };
        // (latch, header, branch, count, limit, whether the branch leaves when its condition holds)
        let mut plan = Vec::new();
        for &t in &rpo {
            let Some(Term::CondBr(ok, h, a)) = self.blocks[t].term else { continue };
            if a != abort || h == abort {
                continue;
            }
            let Some((count, limit)) = self.counted(ok, h) else { continue };
            let mut back: Vec<usize> = preds[h].iter().copied().filter(|&u| dominates(h, u)).collect();
            back.sort_unstable();
            back.dedup();
            if back != [t] {
                continue;
            }
            let mut body = vec![false; n];
            body[h] = true;
            let mut stack = vec![t];
            while let Some(x) = stack.pop() {
                if !body[x] {
                    body[x] = true;
                    stack.extend(preds[x].iter().copied());
                }
            }
            // The way out of the loop from block `u`, if it has one.
            let out = |u: usize| match self.blocks[u].term {
                Some(Term::CondBr(_, x, y)) if x != y && x != abort && y != abort && body[x] != body[y] => {
                    Some(if body[x] { y } else { x })
                }
                _ => None,
            };
            let first = |to_end: bool| {
                rpo.iter().copied().find(|&u| {
                    body[u] && u != t && dominates(h, u) && dominates(u, t) && out(u).is_some_and(|o| ends(o) == to_end)
                })
            };
            if let Some(u) = first(false).or_else(|| first(true)) {
                let Some(Term::CondBr(_, x, _)) = self.blocks[u].term else { continue };
                plan.push((t, h, u, count, limit, !body[x]));
            }
        }
        // The natural loops (header, body), and per planned loop the outermost
        // loop around its header (its own if none).
        let mut loops: Vec<(usize, Vec<bool>)> = Vec::new();
        for &h in &rpo {
            let back: Vec<usize> = preds[h].iter().copied().filter(|&q| dominates(h, q)).collect();
            if back.is_empty() {
                continue;
            }
            let mut body = vec![false; n];
            body[h] = true;
            let mut stack = back;
            while let Some(x) = stack.pop() {
                if !body[x] {
                    body[x] = true;
                    stack.extend(preds[x].iter().copied());
                }
            }
            loops.push((h, body));
        }
        let outermost = |h: usize| {
            loops
                .iter()
                .enumerate()
                .filter(|(_, (_, body))| body[h])
                .max_by_key(|(_, (_, body))| body.iter().filter(|&&b| b).count())
                .map(|(k, _)| k)
        };
        // Loops with a planned loop inside another: the flag, through them.
        let mut flagged: Vec<(usize, Vec<usize>)> = Vec::new();
        let mut plain = Vec::new();
        for (e, &(_, h, ..)) in plan.iter().enumerate() {
            match outermost(h) {
                Some(k) => match flagged.iter_mut().find(|(l, _)| *l == k) {
                    Some((_, members)) => members.push(e),
                    None => flagged.push((k, vec![e])),
                },
                None => plain.push(e),
            }
        }
        let mut kept = vec![true; plan.len()];
        flagged.retain(|(k, members)| {
            let (hn, body) = &loops[*k];
            if members.iter().all(|&e| plan[e].1 == *hn) {
                plain.extend(members);
                return false;
            }
            // (One way in, the header: else no flag, and no change.)
            let reducible = (0..n).filter(|&b| body[b] && b != *hn).all(|b| preds[b].iter().all(|&q| body[q]));
            if !reducible {
                for &e in members {
                    kept[e] = false;
                }
            }
            reducible
        });
        for &e in &plain {
            let (_, _, u, count, limit, taken_leaves) = plan[e];
            let Some(Term::CondBr(c, x, y)) = self.blocks[u].term else { continue };
            let last = self.i32(limit - 1);
            // (No `xor`: a loop exit testing one hung the AMD driver.)
            let c = if taken_leaves {
                let over = self.cmp(u, pred::IUGE, count, last);
                self.bin(u, Bin::Or, c, over)
            } else {
                let under = self.cmp(u, pred::IULT, count, last);
                self.bin(u, Bin::And, c, under)
            };
            self.blocks[u].term = Some(Term::CondBr(c, x, y));
        }
        if !flagged.is_empty() {
            // Dominance frontiers and dominator-tree children, for the joins.
            let mut frontier = vec![Vec::new(); n];
            for &b in &rpo {
                let mut from = preds[b].clone();
                from.sort_unstable();
                from.dedup();
                if from.len() < 2 {
                    continue;
                }
                for &q in &from {
                    let mut r = q;
                    while r != idom[b] {
                        if !frontier[r].contains(&b) {
                            frontier[r].push(b);
                        }
                        if r == idom[r] {
                            break;
                        }
                        r = idom[r];
                    }
                }
            }
            let mut children = vec![Vec::new(); n];
            for &b in &rpo[1..] {
                children[idom[b]].push(b);
            }
            let i1 = self.int(1);
            let no = self.bool(false);
            for (k, members) in &flagged {
                let (hn, body) = (loops[*k].0, &loops[*k].1);
                let mut sets: Vec<Vec<usize>> = vec![Vec::new(); n];
                for &e in members {
                    sets[plan[e].2].push(e);
                }
                // A loop right inside another of these only sets the flag: the one around it
                // tests it and leaves, so the inner loop runs at most once more. One around
                // another, or inside some other loop (which would go round again), tests it
                // too.
                let body_of = |e: usize| loops.iter().find(|(h, _)| *h == plan[e].1).map(|(_, b)| b);
                let inside = |e: usize, f: usize| e != f && body_of(f).is_some_and(|b| b[plan[e].1]);
                let size = |b: &Vec<bool>| b.iter().filter(|&&x| x).count();
                let tests: Vec<bool> = (0..plan.len())
                    .map(|e| {
                        let around = members.iter().any(|&f| inside(f, e));
                        // The smallest loop around this one's header, but its own.
                        let parent = loops
                            .iter()
                            .filter(|(h, b)| *h != plan[e].1 && b[plan[e].1])
                            .min_by_key(|(_, b)| size(b))
                            .map(|(h, _)| *h);
                        let within = parent.is_some_and(|p| members.iter().any(|&f| plan[f].1 == p));
                        around || !within
                    })
                    .collect();
                // A join wherever two values of the flag meet in the loop, and at its header.
                let mut join = vec![false; n];
                join[hn] = true;
                let mut work: Vec<usize> = (0..n).filter(|&b| !sets[b].is_empty()).collect();
                work.push(hn);
                while let Some(x) = work.pop() {
                    for &y in &frontier[x] {
                        if body[y] && !join[y] {
                            join[y] = true;
                            work.push(y);
                        }
                    }
                }
                let mut phis: Vec<Option<(V, Vec<(V, usize)>)>> = vec![None; n];
                for b in (0..n).filter(|&b| join[b]) {
                    phis[b] = Some((self.phi(b, i1), Vec::new()));
                }
                // The lane enters the loop with the flag clear.
                for &q in preds[hn].iter().filter(|&&q| !body[q]) {
                    if let Some((_, inc)) = &mut phis[hn] {
                        inc.push((no, q));
                    }
                }
                // The back edges of the other loops in the nest (not planned: a back edge with a test
                // of its own, or a loop that keeps its abort), by the block they leave: once the flag
                // is set they go round no more. Without this, a loop of that kind around a stuck one
                // ran on to its own limit, each pass a full body where the lane used to end (compute
                // 39f0e9aeb156a61c 0.8 to 33 ms of GPU time a frame in a city drive).
                let mut other: Vec<Option<usize>> = vec![None; n];
                for (h2, _) in loops.iter().filter(|(h2, _)| body[*h2] && !members.iter().any(|&e| plan[e].1 == *h2)) {
                    for &q in preds[*h2].iter().filter(|&&q| body[q] && dominates(*h2, q)) {
                        other[q] = match other[q] {
                            None => Some(*h2),
                            Some(h) if h == *h2 => Some(h),
                            Some(_) => Some(usize::MAX),
                        };
                    }
                }
                // Each block in dominator order, from the header, with the flag's value there.
                let mut walk = vec![(hn, no)];
                while let Some((b, before)) = walk.pop() {
                    let mut flag = phis[b].as_ref().map_or(before, |(p, _)| *p);
                    for &e in &sets[b] {
                        let (_, _, u, count, limit, taken_leaves) = plan[e];
                        let Some(Term::CondBr(c, x, y)) = self.blocks[u].term else { continue };
                        let last = self.i32(limit - 1);
                        let over = self.cmp(u, pred::IUGE, count, last);
                        let stopped = self.bin(u, Bin::Or, flag, over);
                        // (No `xor`: a loop exit testing one hung the AMD driver.)
                        let c = match (taken_leaves, tests[e]) {
                            (true, true) => self.bin(u, Bin::Or, c, stopped),
                            (true, false) => self.bin(u, Bin::Or, c, over),
                            (false, test) => {
                                let under = self.cmp(u, pred::IULT, count, last);
                                let stay = if test { self.select(u, flag, no, under) } else { under };
                                self.bin(u, Bin::And, c, stay)
                            }
                        };
                        self.blocks[u].term = Some(Term::CondBr(c, x, y));
                        flag = stopped;
                    }
                    if let Some(h2) = other[b].filter(|&h2| h2 != usize::MAX)
                        && let Some(Term::CondBr(c, x, y)) = self.blocks[b].term
                    {
                        // (No `xor`: a select or an `or` with the flag.)
                        let c = if x == h2 && y != h2 {
                            Some(self.select(b, flag, no, c))
                        } else if y == h2 && x != h2 {
                            Some(self.bin(b, Bin::Or, c, flag))
                        } else {
                            None
                        };
                        if let Some(c) = c {
                            self.blocks[b].term = Some(Term::CondBr(c, x, y));
                        }
                    }
                    for &s in successors(self.blocks[b].term).iter() {
                        if body[s]
                            && let Some((_, inc)) = &mut phis[s]
                        {
                            inc.push((flag, b));
                        }
                    }
                    walk.extend(children[b].iter().filter(|&&c| body[c]).map(|&c| (c, flag)));
                }
                for (p, inc) in phis.into_iter().flatten() {
                    self.set_phi(p, inc);
                }
            }
        }
        let mut changed = 0;
        for (e, &(t, h, ..)) in plan.iter().enumerate() {
            if kept[e] {
                self.blocks[t].term = Some(Term::Br(h));
                changed += 1;
            }
        }
        changed
    }

    /// For a latch's condition `ok`: `(count, limit)` if it is
    /// `count + 1 < limit`, `count` a join of `header` and `limit` a
    /// constant of at least 1.
    fn counted(&self, ok: V, header: usize) -> Option<(V, u32)> {
        let V::Inst(i) = ok else { return None };
        let Op::Cmp(pred::IULT, next, limit) = self.insts[i as usize].op else { return None };
        let limit = u32::try_from(self.int_value(limit)?).ok().filter(|&l| l >= 1)?;
        let V::Inst(j) = next else { return None };
        let Op::Bin(Bin::Add, count, one) = self.insts[j as usize].op else { return None };
        let V::Inst(k) = count else { return None };
        (self.int_value(one) == Some(1) && self.blocks[header].phis.contains(&k)).then_some((count, limit))
    }
}

#[cfg(test)]
mod forward_tests {
    use super::*;

    /// A module with `main` and `n` blocks; returns it and the blocks.
    fn module(n: usize) -> (Module, Vec<usize>) {
        let mut m = Module::default();
        let void = m.void();
        let main_ty = m.func_ty(void, vec![]);
        let _ = m.ptr(main_ty);
        m.function("main", main_ty, None, true);
        let blocks = (0..n).map(|_| m.new_block()).collect();
        (m, blocks)
    }

    fn incoming(m: &Module, phi: V) -> Vec<(V, usize)> {
        let V::Inst(i) = phi else { panic!("not an instruction") };
        match &m.insts[i as usize].op {
            Op::Phi(inc) => inc.clone(),
            _ => panic!("not a phi"),
        }
    }

    #[test]
    fn an_empty_block_is_left_out_and_the_join_takes_its_value_from_its_predecessor() {
        // entry -> a | e;  a: x = 1 + 2 -> t;  e (empty) -> t;  t: phi [x, a], [2, e]
        let (mut m, b) = module(4);
        let (entry, a, e, t) = (b[0], b[1], b[2], b[3]);
        let i32t = m.int(32);
        let (zero, one, two) = (m.i32(0), m.i32(1), m.i32(2));
        let c = m.cmp(entry, pred::EQ, zero, one);
        m.terminate(entry, Term::CondBr(c, a, e));
        let x = m.bin(a, Bin::Add, one, two);
        m.terminate(a, Term::Br(t));
        m.terminate(e, Term::Br(t));
        let phi = m.phi(t, i32t);
        m.set_phi(phi, vec![(x, a), (two, e)]);
        m.terminate(t, Term::Ret);
        assert!(m.forward());
        assert!(matches!(m.term(entry), Some(Term::CondBr(_, x, y)) if x == a && y == t));
        assert_eq!(incoming(&m, phi), vec![(x, a), (two, entry)]);
        assert!(!m.reached()[e]);
    }

    #[test]
    fn an_empty_block_stays_where_its_predecessor_also_reaches_the_target_directly() {
        // entry -> t | e;  e (empty) -> t;  t: phi [1, entry], [2, e]: entry would need two values
        let (mut m, b) = module(3);
        let (entry, e, t) = (b[0], b[1], b[2]);
        let i32t = m.int(32);
        let (zero, one, two) = (m.i32(0), m.i32(1), m.i32(2));
        let c = m.cmp(entry, pred::EQ, zero, one);
        m.terminate(entry, Term::CondBr(c, t, e));
        m.terminate(e, Term::Br(t));
        let phi = m.phi(t, i32t);
        m.set_phi(phi, vec![(one, entry), (two, e)]);
        m.terminate(t, Term::Ret);
        assert!(!m.forward());
        assert!(matches!(m.term(entry), Some(Term::CondBr(_, x, y)) if x == t && y == e));
        assert_eq!(incoming(&m, phi), vec![(one, entry), (two, e)]);
    }

    #[test]
    fn a_chain_of_empty_blocks_is_left_out_whole() {
        // entry -> e1 -> e2 -> t (all but entry and t empty)
        let (mut m, b) = module(4);
        let (entry, e1, e2, t) = (b[0], b[1], b[2], b[3]);
        m.terminate(entry, Term::Br(e1));
        m.terminate(e1, Term::Br(e2));
        m.terminate(e2, Term::Br(t));
        m.terminate(t, Term::Ret);
        assert!(m.forward());
        assert!(matches!(m.term(entry), Some(Term::Br(x)) if x == t));
    }
}

#[cfg(test)]
mod helper_tests {
    use super::*;

    fn module() -> Module {
        let mut m = Module::default();
        let void = m.void();
        let main_ty = m.func_ty(void, vec![]);
        let _ = m.ptr(main_ty);
        m.function("main", main_ty, None, true);
        m
    }

    fn declare_void_fn(m: &mut Module, name: &str) -> V {
        let (void, i32t) = (m.void(), m.int(32));
        let ty = m.func_ty(void, vec![i32t]);
        let _ = m.ptr(ty);
        m.function(name, ty, Some(Attr::NoUnwind), false)
    }

    /// A pixel-like module: `select(isHelperLane, own, first)`, and a call of
    /// `dx.op.<name>` with opcode `extra` if given.
    fn helper_select(extra: Option<(&str, u32)>) -> (Module, u32) {
        let mut m = module();
        let i1t = m.int(1);
        let i32t = m.int(32);
        let helper_ty = m.func_ty(i1t, vec![i32t]);
        let _ = m.ptr(helper_ty);
        let helper = m.function("dx.op.isHelperLane.i1", helper_ty, Some(Attr::ReadOnly), false);
        let entry = m.new_block();
        if let Some((name, opcode)) = extra {
            let f = declare_void_fn(&mut m, name);
            let k = m.i32(opcode);
            m.call(entry, f, vec![k]);
        }
        let k = m.i32(221);
        let h = m.call(entry, helper, vec![k]);
        let (own, first) = (m.i32(1), m.i32(2));
        let _ = m.select(entry, h, own, first);
        m.terminate(entry, Term::Ret);
        let V::Inst(i) = h else { panic!("not an instruction") };
        (m, i)
    }

    #[test]
    fn helpers_never_run_where_nothing_runs_whole_quads() {
        let (mut m, h) = helper_select(None);
        assert_eq!(m.helpers_never_run(), 1);
        let no = m.bool(false);
        assert!(matches!(m.insts[h as usize].op, Op::Bin(Bin::And, a, b) if a == no && b == no));
        // A gather or an explicit level does not make quads run either.
        let (mut m, _) = helper_select(Some(("dx.op.sampleLevel.f32", 62)));
        assert_eq!(m.helpers_never_run(), 1);
        assert!(!m.write().is_empty());
    }

    #[test]
    fn helpers_run_where_a_sample_takes_derivatives() {
        for (name, opcode) in [("dx.op.sample.f32", 60), ("dx.op.derivCoarseX.f32", 83), ("dx.op.quadReadLaneAt.i32", 122)] {
            let (mut m, h) = helper_select(Some((name, opcode)));
            assert_eq!(m.helpers_never_run(), 0, "{name}");
            assert!(matches!(m.insts[h as usize].op, Op::Call(..)), "{name}");
        }
    }
}

#[cfg(test)]
mod tails_tests {
    use super::*;

    /// A module with `main` and `n` blocks; returns it and the blocks.
    fn module(n: usize) -> (Module, Vec<usize>) {
        let mut m = Module::default();
        let void = m.void();
        let main_ty = m.func_ty(void, vec![]);
        let _ = m.ptr(main_ty);
        m.function("main", main_ty, None, true);
        let blocks = (0..n).map(|_| m.new_block()).collect();
        (m, blocks)
    }

    fn incoming(m: &Module, phi: V) -> Vec<(V, usize)> {
        let V::Inst(i) = phi else { panic!("not an instruction") };
        match &m.insts[i as usize].op {
            Op::Phi(inc) => inc.clone(),
            _ => panic!("not a phi"),
        }
    }

    fn op(m: &Module, v: V) -> Op {
        let V::Inst(i) = v else { panic!("not an instruction") };
        m.insts[i as usize].op.clone()
    }

    /// The graph is still one `write` takes: every join has one value per
    /// edge into its block, every value is read where its definition
    /// dominates, every edge back goes to a block that dominates its source
    /// (one entry per loop), and the module is written.
    fn check(m: &Module) {
        let (rpo, preds, idom) = m.analyze();
        let mut num = vec![usize::MAX; m.blocks.len()];
        for (k, &b) in rpo.iter().enumerate() {
            num[b] = k;
        }
        let dominates = |a: usize, mut b: usize| loop {
            if a == b {
                return true;
            }
            if b == 0 {
                return false;
            }
            b = idom[b];
        };
        // Per instruction: its block and place there (joins first).
        let mut at = HashMap::new();
        for &b in &rpo {
            for (k, &i) in m.blocks[b].phis.iter().chain(&m.blocks[b].body).enumerate() {
                at.insert(i, (b, k));
            }
        }
        let read = |v: V, b: usize, k: usize| {
            if let V::Inst(i) = v {
                let &(d, j) = at.get(&i).expect("a value read is defined in a block reached");
                assert!(dominates(d, b) && (d != b || j < k), "a value read where it is not defined");
            }
        };
        for &b in &rpo {
            for &p in &m.blocks[b].phis {
                let mut from: Vec<usize> = incoming(m, V::Inst(p)).iter().map(|x| x.1).collect();
                let mut want = preds[b].clone();
                from.sort_unstable();
                want.sort_unstable();
                assert_eq!(from, want, "the joins of block {b}");
                for (v, q) in incoming(m, V::Inst(p)) {
                    read(v, q, usize::MAX);
                }
            }
            let joins = m.blocks[b].phis.len();
            for (k, &i) in m.blocks[b].body.iter().enumerate() {
                for_each_operand(&m.insts[i as usize].op, |v| read(v, b, joins + k));
            }
            if let Some(Term::CondBr(c, ..)) = m.blocks[b].term {
                read(c, b, usize::MAX);
            }
            for &s in successors(m.blocks[b].term).iter() {
                if num[s] <= num[b] {
                    assert!(dominates(s, b), "the edge {b} -> {s} enters a loop from the side");
                }
            }
        }
        assert!(!m.write().is_empty());
    }

    struct Shape {
        m: Module,
        a: usize,
        bb: usize,
        x: usize,
        s: usize,
        p: usize,
        i: V,
        y: V,
        r: V,
    }

    /// entry: `pad` additions -> h
    /// h: i = phi [0, entry], [i2, p] (in a loop; else i = 1); br (i == 3), a, x
    /// a: br (i == 5), bb, s;  bb -> p;  x: y = i + 1 -> s
    /// s: z = phi [1, a], [y, x]; w = z + i -> p
    ///    (`below`: -> t: u = w + 1 -> p, and p joins u from t)
    /// p: r = phi [7, bb], [w, s]; in a loop: i2 = i + r; br (i2 < 10), h, out; else -> out
    /// out: ret
    /// p post-dominates a; the region of a's branch is {bb, s} (and t), and
    /// x enters it at s from the side.
    fn side_entry(in_loop: bool, below: bool, pad: usize) -> Shape {
        let (mut m, b) = module(9);
        let (entry, h, a, bb, x, s, p, out, t) = (b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8]);
        let i32t = m.int(32);
        let (zero, one, three, five, seven, ten) = (m.i32(0), m.i32(1), m.i32(3), m.i32(5), m.i32(7), m.i32(10));
        let mut acc = one;
        for _ in 0..pad {
            acc = m.bin(entry, Bin::Add, acc, one);
        }
        m.terminate(entry, Term::Br(h));
        let i = if in_loop { m.phi(h, i32t) } else { one };
        let c0 = m.cmp(h, pred::EQ, i, three);
        m.terminate(h, Term::CondBr(c0, a, x));
        let c1 = m.cmp(a, pred::EQ, i, five);
        m.terminate(a, Term::CondBr(c1, bb, s));
        m.terminate(bb, Term::Br(p));
        let y = m.bin(x, Bin::Add, i, one);
        m.terminate(x, Term::Br(s));
        let z = m.phi(s, i32t);
        m.set_phi(z, vec![(one, a), (y, x)]);
        let w = m.bin(s, Bin::Add, z, i);
        let r = m.phi(p, i32t);
        if below {
            m.terminate(s, Term::Br(t));
            let u = m.bin(t, Bin::Add, w, one);
            m.terminate(t, Term::Br(p));
            m.set_phi(r, vec![(seven, bb), (u, t)]);
        } else {
            m.terminate(s, Term::Br(p));
            m.set_phi(r, vec![(seven, bb), (w, s)]);
        }
        if in_loop {
            let i2 = m.bin(p, Bin::Add, i, r);
            let c2 = m.cmp(p, pred::IULT, i2, ten);
            m.terminate(p, Term::CondBr(c2, h, out));
            m.set_phi(i, vec![(zero, entry), (i2, p)]);
        } else {
            m.terminate(p, Term::Br(out));
        }
        m.terminate(out, Term::Ret);
        Shape { m, a, bb, x, s, p, i, y, r }
    }

    #[test]
    fn a_join_entered_from_the_side_inside_a_loop_is_copied_into_its_predecessors() {
        let Shape { mut m, a, bb, x, s, p, i, y, r } = side_entry(true, false, 40);
        let (one, seven) = (m.i32(1), m.i32(7));
        assert_eq!(m.tails(), 1);
        assert!(!m.reached()[s]);
        // a branched to s: a new block on that edge holds a's copy, with the join's value from a.
        let Some(Term::CondBr(_, t, nb)) = m.term(a) else { panic!("a no longer branches") };
        assert_eq!(t, bb);
        assert_ne!(nb, s);
        assert!(m.blocks[nb].phis.is_empty());
        let [from_a] = m.blocks[nb].body[..] else { panic!("one instruction in a's copy") };
        assert!(matches!(op(&m, V::Inst(from_a)), Op::Bin(Bin::Add, v, w) if v == one && w == i));
        assert!(matches!(m.term(nb), Some(Term::Br(q)) if q == p));
        // x only jumped to s: its copy is at x's end, with x's value.
        let [first, from_x] = m.blocks[x].body[..] else { panic!("x and its copy") };
        assert_eq!(V::Inst(first), y);
        assert!(matches!(op(&m, V::Inst(from_x)), Op::Bin(Bin::Add, v, w) if v == y && w == i));
        assert!(matches!(m.term(x), Some(Term::Br(q)) if q == p));
        // p joins each copy's value from where it is.
        let mut joined = incoming(&m, r);
        joined.sort_by_key(|x| x.1);
        let mut want = vec![(seven, bb), (V::Inst(from_a), nb), (V::Inst(from_x), x)];
        want.sort_by_key(|x| x.1);
        assert_eq!(joined, want);
        check(&m);
        // Nothing is entered from the side any more.
        assert_eq!(m.tails(), 0);
    }

    #[test]
    fn a_join_entered_from_the_side_outside_loops_stays() {
        let Shape { mut m, s, .. } = side_entry(false, false, 40);
        assert_eq!(m.tails(), 0);
        assert!(m.reached()[s]);
    }

    #[test]
    fn a_join_with_a_wave_operation_or_a_barrier_stays() {
        for (name, opcode, attr) in [
            ("dx.op.waveReadLaneFirst.i32", 118, Attr::NoUnwind),
            ("dx.op.barrier", 80, Attr::NoDuplicate),
        ] {
            let Shape { mut m, s, i, .. } = side_entry(true, false, 40);
            let i32t = m.int(32);
            let fty = m.func_ty(i32t, vec![i32t, i32t]);
            let _ = m.ptr(fty);
            let f = m.function(name, fty, Some(attr), false);
            let k = m.i32(opcode);
            m.call(s, f, vec![k, i]);
            assert_eq!(m.tails(), 0, "{name}");
            assert!(m.reached()[s]);
        }
    }

    #[test]
    fn a_join_whose_value_is_read_below_it_is_copied_and_the_block_below_too() {
        // s's value w is read in t (s's one successor): after s's copies t is entered by x
        // and by a's new block, w joined there; then t is entered from the side and copied
        // too, and the join goes with it.
        let Shape { mut m, a, bb, x, s, p, i, y, r } = side_entry(true, true, 40);
        let (one, seven) = (m.i32(1), m.i32(7));
        assert_eq!(m.tails(), 2);
        assert!(!m.reached()[s]);
        check(&m);
        let Some(Term::CondBr(_, t, nb)) = m.term(a) else { panic!("a no longer branches") };
        assert_eq!(t, bb);
        assert!(m.blocks[nb].phis.is_empty() && m.blocks[x].phis.is_empty());
        // Each path computes w and then u from it, in its own block.
        let [w_a, u_a] = m.blocks[nb].body[..] else { panic!("a's copies") };
        assert!(matches!(op(&m, V::Inst(w_a)), Op::Bin(Bin::Add, v, w) if v == one && w == i));
        assert!(matches!(op(&m, V::Inst(u_a)), Op::Bin(Bin::Add, v, w) if v == V::Inst(w_a) && w == one));
        let [first, w_x, u_x] = m.blocks[x].body[..] else { panic!("x's copies") };
        assert_eq!(V::Inst(first), y);
        assert!(matches!(op(&m, V::Inst(w_x)), Op::Bin(Bin::Add, v, w) if v == y && w == i));
        assert!(matches!(op(&m, V::Inst(u_x)), Op::Bin(Bin::Add, v, w) if v == V::Inst(w_x) && w == one));
        let mut joined = incoming(&m, r);
        joined.sort_by_key(|x| x.1);
        let mut want = vec![(seven, bb), (V::Inst(u_a), nb), (V::Inst(u_x), x)];
        want.sort_by_key(|x| x.1);
        assert_eq!(joined, want);
        assert!(matches!(m.term(nb), Some(Term::Br(q)) if q == p));
    }

    #[test]
    fn a_join_whose_handle_is_read_below_it_stays() {
        // A join of handles is not DXIL: s makes a handle t reads, and s stays.
        let Shape { mut m, s, i, .. } = side_entry(true, true, 40);
        let i32t = m.int(32);
        let handle = m.named_struct("dx.types.Handle", vec![i32t]);
        let make_ty = m.func_ty(handle, vec![i32t, i32t]);
        let _ = m.ptr(make_ty);
        let make = m.function("dx.op.createHandleFromHeap", make_ty, Some(Attr::ReadNone), false);
        let annotate_ty = m.func_ty(handle, vec![i32t, handle]);
        let _ = m.ptr(annotate_ty);
        let annotate = m.function("dx.op.annotateHandle", annotate_ty, Some(Attr::ReadNone), false);
        let (k218, k216) = (m.i32(218), m.i32(216));
        let h = m.call(s, make, vec![k218, i]);
        let Some(Term::Br(t)) = m.term(s) else { panic!("s jumps to t") };
        m.call(t, annotate, vec![k216, h]);
        assert_eq!(m.tails(), 0);
        assert!(m.reached()[s]);
    }

    #[test]
    fn a_value_read_below_a_join_that_stays_is_joined_from_the_copies() {
        // As above, but t holds a wave operation: t stays, and joins the copies' w.
        let Shape { mut m, a, x, s, i, .. } = side_entry(true, true, 40);
        let i32t = m.int(32);
        let fty = m.func_ty(i32t, vec![i32t, i32t]);
        let _ = m.ptr(fty);
        let f = m.function("dx.op.waveReadLaneFirst.i32", fty, Some(Attr::NoUnwind), false);
        let k = m.i32(118);
        let Some(Term::Br(t)) = m.term(s) else { panic!("s jumps to t") };
        let first = m.call(t, f, vec![k, i]);
        assert_eq!(m.tails(), 1);
        assert!(!m.reached()[s] && m.reached()[t]);
        check(&m);
        let Some(Term::CondBr(_, _, nb)) = m.term(a) else { panic!("a no longer branches") };
        let [w_a] = m.blocks[nb].body[..] else { panic!("a's copy") };
        let w_x = *m.blocks[x].body.last().unwrap();
        let [join] = m.blocks[t].phis[..] else { panic!("one join in t") };
        let mut joined = incoming(&m, V::Inst(join));
        joined.sort_by_key(|x| x.1);
        let mut want = vec![(V::Inst(w_a), nb), (V::Inst(w_x), x)];
        want.sort_by_key(|x| x.1);
        assert_eq!(joined, want);
        // t's add reads the join; its wave operation is not copied.
        let [u, call] = m.blocks[t].body[..] else { panic!("t's instructions") };
        assert_eq!(V::Inst(call), first);
        assert!(matches!(op(&m, V::Inst(u)), Op::Bin(Bin::Add, v, _) if v == V::Inst(join)));
    }

    #[test]
    fn a_join_stays_where_its_copy_would_grow_the_program_by_more_than_an_eighth() {
        let Shape { mut m, s, .. } = side_entry(true, false, 0);
        assert_eq!(m.tails(), 0);
        assert!(m.reached()[s]);
    }

    #[test]
    fn copies_that_cannot_all_be_made_within_the_budget_are_all_undone() {
        // 27 lines: s's copy fits the budget (30), t's after it does not (31): neither stays.
        let Shape { mut m, s, .. } = side_entry(true, true, 8);
        let written = m.write();
        let (blocks, insts, consts) = (m.blocks.len(), m.insts.len(), m.consts.len());
        assert_eq!(m.tails(), 0);
        assert!(m.reached()[s]);
        assert_eq!((m.blocks.len(), m.insts.len(), m.consts.len()), (blocks, insts, consts));
        assert_eq!(m.write(), written);
        // With a little more room both are made.
        let Shape { mut m, .. } = side_entry(true, true, 13);
        assert_eq!(m.tails(), 2);
        check(&m);
    }

    #[test]
    fn a_loop_header_entered_from_the_side_stays() {
        // entry -> h;  h: i = phi [0, entry], [i2, q]; br (i == 3), a, x
        // a: br (i == 5), bb, s;  bb -> q;  x -> s
        // s (an inner loop's header): j = phi [0, a], [0, x], [j2, t] -> t
        // t: j2 = j + 1; br (j2 < 4), s, q
        // q: i2 = i + 1; br (i2 < 10), h, out;  out: ret
        let (mut m, b) = module(9);
        let (entry, h, a, bb, x, s, t, q, out) = (b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8]);
        let i32t = m.int(32);
        let (zero, one, three, four, five, ten) = (m.i32(0), m.i32(1), m.i32(3), m.i32(4), m.i32(5), m.i32(10));
        for _ in 0..40 {
            m.bin(entry, Bin::Add, one, one);
        }
        m.terminate(entry, Term::Br(h));
        let i = m.phi(h, i32t);
        let c0 = m.cmp(h, pred::EQ, i, three);
        m.terminate(h, Term::CondBr(c0, a, x));
        let c1 = m.cmp(a, pred::EQ, i, five);
        m.terminate(a, Term::CondBr(c1, bb, s));
        m.terminate(bb, Term::Br(q));
        m.terminate(x, Term::Br(s));
        let j = m.phi(s, i32t);
        m.terminate(s, Term::Br(t));
        let j2 = m.bin(t, Bin::Add, j, one);
        let c2 = m.cmp(t, pred::IULT, j2, four);
        m.terminate(t, Term::CondBr(c2, s, q));
        m.set_phi(j, vec![(zero, a), (zero, x), (j2, t)]);
        let i2 = m.bin(q, Bin::Add, i, one);
        let c3 = m.cmp(q, pred::IULT, i2, ten);
        m.terminate(q, Term::CondBr(c3, h, out));
        m.set_phi(i, vec![(zero, entry), (i2, q)]);
        m.terminate(out, Term::Ret);
        assert_eq!(m.tails(), 0);
        assert!(m.reached()[s]);
    }

    #[test]
    fn a_latch_entered_from_the_side_stays() {
        // entry -> h;  h: i = phi [0, entry], [k, s], [i2, q]; br (i == 3), a, x
        // a: br (i == 5), bb, s;  bb -> q;  x -> s
        // s (a latch): k = i + 2; br (k < 8), h, q
        // q: i2 = i + 1; br (i2 < 10), h, out;  out: ret
        let (mut m, b) = module(8);
        let (entry, h, a, bb, x, s, q, out) = (b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]);
        let i32t = m.int(32);
        let (zero, one, two, three, five, eight, ten) =
            (m.i32(0), m.i32(1), m.i32(2), m.i32(3), m.i32(5), m.i32(8), m.i32(10));
        for _ in 0..40 {
            m.bin(entry, Bin::Add, one, one);
        }
        m.terminate(entry, Term::Br(h));
        let i = m.phi(h, i32t);
        let c0 = m.cmp(h, pred::EQ, i, three);
        m.terminate(h, Term::CondBr(c0, a, x));
        let c1 = m.cmp(a, pred::EQ, i, five);
        m.terminate(a, Term::CondBr(c1, bb, s));
        m.terminate(bb, Term::Br(q));
        m.terminate(x, Term::Br(s));
        let k = m.bin(s, Bin::Add, i, two);
        let c2 = m.cmp(s, pred::IULT, k, eight);
        m.terminate(s, Term::CondBr(c2, h, q));
        let i2 = m.bin(q, Bin::Add, i, one);
        let c3 = m.cmp(q, pred::IULT, i2, ten);
        m.terminate(q, Term::CondBr(c3, h, out));
        m.set_phi(i, vec![(zero, entry), (k, s), (i2, q)]);
        m.terminate(out, Term::Ret);
        assert_eq!(m.tails(), 0);
        assert!(m.reached()[s]);
    }
}

#[cfg(test)]
mod limit_tests {
    use super::*;

    fn module() -> Module {
        let mut m = Module::default();
        let void = m.void();
        let main_ty = m.func_ty(void, vec![]);
        let _ = m.ptr(main_ty);
        m.function("main", main_ty, None, true);
        m
    }

    fn declare_void_fn(m: &mut Module, name: &str) -> V {
        let void = m.void();
        let ty = m.func_ty(void, vec![]);
        let _ = m.ptr(ty);
        m.function(name, ty, Some(Attr::NoUnwind), false)
    }

    /// A counted loop: `entry -> h`, `h` joins the count, the latch `t` counts
    /// and goes back below 4096 or to the abort block. Returns the module and
    /// (entry, h, t, abort, count).
    fn counted_loop(m: &mut Module) -> (usize, usize, usize, usize, V) {
        let entry = m.new_block();
        let h = m.new_block();
        let t = m.new_block();
        let abort = m.new_block();
        let i32t = m.int(32);
        let zero = m.i32(0);
        let one = m.i32(1);
        let limit = m.i32(4096);
        m.terminate(entry, Term::Br(h));
        let count = m.phi(h, i32t);
        let next = m.bin(t, Bin::Add, count, one);
        let ok = m.cmp(t, pred::IULT, next, limit);
        m.set_phi(count, vec![(zero, entry), (next, t)]);
        m.terminate(t, Term::CondBr(ok, h, abort));
        m.terminate(abort, Term::Ret);
        (entry, h, t, abort, count)
    }

    /// The `(op, condition, count compare)` of block `b`'s branch after `limit_exits`.
    fn widened(m: &Module, b: usize) -> (Bin, V, u8, V, i64) {
        let Some(Term::CondBr(V::Inst(c), _, _)) = m.blocks[b].term else { panic!("no branch") };
        let Op::Bin(op, old, V::Inst(k)) = m.insts[c as usize].op else { panic!("not widened") };
        let Op::Cmp(p, count, last) = m.insts[k as usize].op else { panic!("no compare") };
        (op, old, p, count, m.int_value(last).unwrap())
    }

    #[test]
    fn limit_exits_moves_the_limit_to_the_loop_exit() {
        let mut m = module();
        let work = declare_void_fn(&mut m, "dx.op.rawBufferStore.i32");
        let (_, h, t, abort, count) = counted_loop(&mut m);
        let out = m.new_block();
        let x = m.i32(7);
        // `h` leaves when its condition holds; the loop goes on through `t`.
        let c = m.cmp(h, pred::EQ, count, x);
        m.terminate(h, Term::CondBr(c, out, t));
        m.call(out, work, vec![]);
        m.terminate(out, Term::Ret);

        assert_eq!(m.limit_exits(abort), 1);
        assert!(matches!(m.blocks[t].term, Some(Term::Br(b)) if b == h));
        assert!(matches!(m.blocks[h].term, Some(Term::CondBr(_, a, b)) if a == out && b == t));
        assert_eq!(widened(&m, h), (Bin::Or, c, pred::IUGE, count, 4095));
        assert!(!m.write().is_empty());
    }

    #[test]
    fn limit_exits_prefers_an_exit_that_goes_on() {
        let mut m = module();
        let work = declare_void_fn(&mut m, "dx.op.rawBufferStore.i32");
        let (_, h, t, abort, count) = counted_loop(&mut m);
        let end = m.new_block();
        let b = m.new_block();
        let out = m.new_block();
        let x = m.i32(7);
        // `h` leaves for a bare return; `b`, below it, for code after the loop
        // when its condition fails.
        let c1 = m.cmp(h, pred::EQ, count, x);
        m.terminate(h, Term::CondBr(c1, end, b));
        m.terminate(end, Term::Ret);
        let c2 = m.cmp(b, pred::NE, count, x);
        m.terminate(b, Term::CondBr(c2, t, out));
        m.call(out, work, vec![]);
        m.terminate(out, Term::Ret);

        assert_eq!(m.limit_exits(abort), 1);
        assert!(matches!(m.blocks[h].term, Some(Term::CondBr(c, ..)) if c == c1));
        assert_eq!(widened(&m, b), (Bin::And, c2, pred::IULT, count, 4095));
        assert!(matches!(m.blocks[t].term, Some(Term::Br(x)) if x == h));
    }

    #[test]
    fn limit_exits_keeps_the_abort_of_a_loop_without_an_exit() {
        let mut m = module();
        let (_, h, t, abort, _) = counted_loop(&mut m);
        m.terminate(h, Term::Br(t));
        assert_eq!(m.limit_exits(abort), 0);
        assert!(matches!(m.blocks[t].term, Some(Term::CondBr(_, x, a)) if x == h && a == abort));
    }

    #[test]
    fn limit_exits_leaves_other_branches_to_the_abort_alone() {
        // The latch's condition is not `count + 1 < limit`.
        let mut m = module();
        let (_, h, t, abort, count) = counted_loop(&mut m);
        let out = m.new_block();
        let x = m.i32(7);
        let c = m.cmp(h, pred::EQ, count, x);
        m.terminate(h, Term::CondBr(c, out, t));
        m.terminate(out, Term::Ret);
        let other = m.cmp(t, pred::NE, count, x);
        m.terminate(t, Term::CondBr(other, h, abort));
        assert_eq!(m.limit_exits(abort), 0);
        assert!(matches!(m.blocks[h].term, Some(Term::CondBr(k, ..)) if k == c));
    }

    #[test]
    fn limit_exits_stops_the_loops_around_one_at_its_limit() {
        // entry -> ho; ho: outer count, leaves for `out` or enters hi;
        // hi: inner count, leaves for `to` (the outer latch) or goes on to ti;
        // ti and to: the counting latches, to the abort at the limit.
        let mut m = module();
        let work = declare_void_fn(&mut m, "dx.op.rawBufferStore.i32");
        let entry = m.new_block();
        let ho = m.new_block();
        let hi = m.new_block();
        let ti = m.new_block();
        let to = m.new_block();
        let out = m.new_block();
        let abort = m.new_block();
        let i32t = m.int(32);
        let i1t = m.int(1);
        let (zero, one, limit, x) = (m.i32(0), m.i32(1), m.i32(4096), m.i32(7));
        m.terminate(entry, Term::Br(ho));
        let co = m.phi(ho, i32t);
        let c1 = m.cmp(ho, pred::EQ, co, x);
        m.terminate(ho, Term::CondBr(c1, out, hi));
        let ci = m.phi(hi, i32t);
        let c2 = m.cmp(hi, pred::EQ, ci, x);
        m.terminate(hi, Term::CondBr(c2, to, ti));
        let ni = m.bin(ti, Bin::Add, ci, one);
        let oki = m.cmp(ti, pred::IULT, ni, limit);
        m.terminate(ti, Term::CondBr(oki, hi, abort));
        m.set_phi(ci, vec![(zero, ho), (ni, ti)]);
        let no = m.bin(to, Bin::Add, co, one);
        let oko = m.cmp(to, pred::IULT, no, limit);
        m.terminate(to, Term::CondBr(oko, ho, abort));
        m.set_phi(co, vec![(zero, entry), (no, to)]);
        m.call(out, work, vec![]);
        m.terminate(out, Term::Ret);
        m.terminate(abort, Term::Ret);

        assert_eq!(m.limit_exits(abort), 2);
        assert!(matches!(m.blocks[ti].term, Some(Term::Br(b)) if b == hi));
        assert!(matches!(m.blocks[to].term, Some(Term::Br(b)) if b == ho));
        // The flag: a join at each header, clear where the lane enters the outer loop.
        let flag = |m: &Module, b: usize| {
            m.blocks[b].phis.iter().copied().find(|&p| m.insts[p as usize].ty == i1t).expect("a flag join")
        };
        let (fo, fi) = (flag(&m, ho), flag(&m, hi));
        let Op::Phi(inc) = &m.insts[fo as usize].op else { panic!("not a join") };
        let from_entry = inc.iter().find(|&&(_, b)| b == entry).expect("from the entry").0;
        assert_eq!(m.int_value(from_entry), Some(0));
        assert!(inc.iter().any(|&(_, b)| b == to));
        let Op::Phi(inc) = &m.insts[fi as usize].op else { panic!("not a join") };
        assert!(inc.iter().any(|&(v, b)| b == ho && v != V::Inst(fi)));
        assert!(inc.iter().any(|&(_, b)| b == ti));
        // The outer exit leaves on `condition | (flag | count >= limit - 1)`; the inner one,
        // inside it, on `condition | count >= limit - 1`, and sets the flag.
        let Some(Term::CondBr(V::Inst(k), ..)) = m.blocks[ho].term else { panic!("no branch") };
        let Op::Bin(Bin::Or, old, V::Inst(s)) = m.insts[k as usize].op else { panic!("not widened") };
        assert_eq!(old, c1);
        let Op::Bin(Bin::Or, joined, V::Inst(_)) = m.insts[s as usize].op else { panic!("no flag") };
        assert_eq!(joined, V::Inst(fo));
        let Some(Term::CondBr(V::Inst(k), ..)) = m.blocks[hi].term else { panic!("no branch") };
        let Op::Bin(Bin::Or, old, V::Inst(o)) = m.insts[k as usize].op else { panic!("not widened") };
        assert_eq!(old, c2);
        assert!(matches!(m.insts[o as usize].op, Op::Cmp(pred::IUGE, x, _) if x == ci));
        let sets = m.blocks[hi].body.iter().any(|&i| {
            matches!(m.insts[i as usize].op, Op::Bin(Bin::Or, f, v) if f == V::Inst(fi) && v == V::Inst(o))
        });
        assert!(sets, "the inner exit sets the flag");
        assert!(!m.write().is_empty());
    }

    #[test]
    fn limit_exits_stops_a_loop_of_another_kind_around_one_at_its_limit() {
        // entry -> ho; ho: an outer loop with a back edge of its own (to: c ? ho : out);
        // hi: a counted inner loop leaving for `to`; ti: its counting latch.
        let mut m = module();
        let entry = m.new_block();
        let ho = m.new_block();
        let hi = m.new_block();
        let ti = m.new_block();
        let to = m.new_block();
        let out = m.new_block();
        let abort = m.new_block();
        let i32t = m.int(32);
        let (zero, one, limit, x) = (m.i32(0), m.i32(1), m.i32(4096), m.i32(7));
        m.terminate(entry, Term::Br(ho));
        m.terminate(ho, Term::Br(hi));
        let ci = m.phi(hi, i32t);
        let c2 = m.cmp(hi, pred::EQ, ci, x);
        m.terminate(hi, Term::CondBr(c2, to, ti));
        let ni = m.bin(ti, Bin::Add, ci, one);
        let oki = m.cmp(ti, pred::IULT, ni, limit);
        m.terminate(ti, Term::CondBr(oki, hi, abort));
        m.set_phi(ci, vec![(zero, ho), (ni, ti)]);
        let co = m.cmp(to, pred::NE, ci, x);
        m.terminate(to, Term::CondBr(co, ho, out));
        m.terminate(out, Term::Ret);
        m.terminate(abort, Term::Ret);

        assert_eq!(m.limit_exits(abort), 1);
        // The outer back edge stays only while the flag is clear: select(flag, false, co).
        let Some(Term::CondBr(V::Inst(k), a, b)) = m.blocks[to].term else { panic!("no branch") };
        assert_eq!((a, b), (ho, out));
        let no = m.bool(false);
        assert!(matches!(m.insts[k as usize].op, Op::Select(_, f, t) if f == no && t == co));
        assert!(!m.write().is_empty());
    }
}
