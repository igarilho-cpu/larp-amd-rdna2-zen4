//! Passes over the finished graph that lower what AMD's D3D12 compiler (RDNA 2) asks for in
//! registers. Run by `Shader::finish` once every other pass is done, so nothing here feeds the
//! passes above ([`super::MODULE`]): `LARP_SHADER_OPT` without their bits leaves each program
//! byte for byte as it was.
//!
//! Ported from Edynu/larp-amd-rdna (GPL-3.0), by Edynu.

use super::super::{Bin, Module, Op, Term, successors};
#[cfg(test)]
use super::super::{V, pred};
use super::JUMPS;

impl Module {
    /// Runs the passes of this file named in `joins` ([`super::JOINS`]), after [`Module::optimise`].
    pub(in crate::emit) fn finish_joins(&mut self, joins: u32) {
        if self.blocks.is_empty() {
            return;
        }
        if joins & JUMPS != 0 {
            self.forward();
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
    use super::super::super::Attr;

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
