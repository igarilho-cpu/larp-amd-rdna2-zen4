//! Passes over the finished graph that lower what AMD's D3D12 compiler (RDNA 2) asks for in
//! registers. Run by `Shader::finish` once every other pass is done, so nothing here feeds the
//! passes above ([`super::MODULE`]): `LARP_SHADER_OPT` without their bits leaves each program
//! byte for byte as it was.
//!
//! Ported from Edynu/larp-amd-rdna (GPL-3.0), by Edynu.

use super::super::{Module, Op, Term, successors};
#[cfg(test)]
use super::super::{Bin, V, pred};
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
