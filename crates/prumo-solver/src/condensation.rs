//! Static condensation of subsystems (superelements) and recovery (PRU-024).
//!
//! The free equations are split into the internal equations of each subsystem
//! and the retained (boundary) equations. With K_ss factored by the skyline
//! LDLᵀ of this crate:
//!   S = K_rr − Σ_s K_rs·K_ss⁻¹·K_sr,  f* = f_r − Σ_s K_rs·K_ss⁻¹·f_s,
//!   S·u_r = f*,  u_s = K_ss⁻¹·(f_s − K_sr·u_r).
//! Subsystems must not be coupled to one another directly (that would make
//! K_ss block-coupled); such a partition is refused before solving.
use crate::sparse::{self, FactorOutcome, SkylineFactor, SymmetricTriplets};
use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;

#[derive(Debug)]
pub enum CondensationError {
    /// Two subsystems share a stiffness term (equations of both).
    Coupled {
        a: usize,
        b: usize,
        equations: (usize, usize),
    },
    /// Internal (or boundary) system singular: subsystem index (None: boundary)
    /// and equation in the free numbering.
    Singular {
        subsystem: Option<usize>,
        equation: usize,
    },
    Cancelled,
    Memory(u64),
}

struct Block {
    /// Free-equation numbers of the internal equations.
    internal: Vec<usize>,
    /// Retained-system indices coupled to this block.
    boundary: Vec<usize>,
    factor: SkylineFactor,
    /// K_rs restricted to `boundary` × internal (row-major, |boundary| × |internal|).
    coupling: Vec<f64>,
}

pub struct Condensed {
    blocks: Vec<Block>,
    /// Free-equation numbers of the retained equations, in retained order.
    pub retained: Vec<usize>,
    schur: SkylineFactor,
}

/// Work and displacement of one condensed solution.
pub struct Solution {
    pub displacement: Vec<f64>,
    /// ½·(u_rᵀ·f* + Σ_s f_sᵀ·K_ss⁻¹·f_s), from condensed quantities only.
    pub work: f64,
}

fn factor_of(
    matrix: &SymmetricTriplets,
    tolerance: f64,
    cancel: &AtomicBool,
) -> Result<SkylineFactor, Option<usize>> {
    let order = sparse::reverse_cuthill_mckee(matrix);
    match sparse::factor(matrix, order, tolerance, 1, cancel) {
        FactorOutcome::Factored(f) => Ok(f),
        FactorOutcome::Singular(pivots) => Err(pivots.first().map(|p| p.equation)),
        FactorOutcome::Cancelled => Err(None),
    }
}

impl Condensed {
    /// `groups[s]` lists the free equations internal to subsystem `s`.
    pub fn new(
        kff: &SymmetricTriplets,
        groups: &[Vec<usize>],
        tolerance: f64,
        max_memory_bytes: u64,
        cancel: &AtomicBool,
    ) -> Result<Self, CondensationError> {
        let n = kff.size();
        let mut owner: Vec<Option<usize>> = vec![None; n];
        let mut local = vec![0usize; n];
        for (s, group) in groups.iter().enumerate() {
            for (k, &eq) in group.iter().enumerate() {
                owner[eq] = Some(s);
                local[eq] = k;
            }
        }
        let retained: Vec<usize> = (0..n).filter(|eq| owner[*eq].is_none()).collect();
        let mut retained_index = vec![usize::MAX; n];
        for (k, &eq) in retained.iter().enumerate() {
            retained_index[eq] = k;
        }
        let mut internal_k: Vec<SymmetricTriplets> = groups
            .iter()
            .map(|g| SymmetricTriplets::new(g.len()))
            .collect();
        let mut couplings: Vec<BTreeMap<(usize, usize), f64>> = vec![BTreeMap::new(); groups.len()];
        let mut schur = SymmetricTriplets::new(retained.len());
        for (r, c, v) in kff.entries() {
            match (owner[r], owner[c]) {
                (Some(a), Some(b)) if a != b => {
                    return Err(CondensationError::Coupled {
                        a,
                        b,
                        equations: (r, c),
                    });
                }
                (Some(a), Some(_)) => internal_k[a].add_upper(local[r], local[c], v),
                (Some(a), None) => {
                    *couplings[a]
                        .entry((retained_index[c], local[r]))
                        .or_insert(0.0) += v;
                }
                (None, Some(b)) => {
                    *couplings[b]
                        .entry((retained_index[r], local[c]))
                        .or_insert(0.0) += v;
                }
                (None, None) => schur.add_upper(retained_index[r], retained_index[c], v),
            }
        }
        let mut memory = 0u64;
        for (s, group) in groups.iter().enumerate() {
            let boundary: std::collections::BTreeSet<usize> =
                couplings[s].keys().map(|(b, _)| *b).collect();
            memory = memory.saturating_add(
                (group.len() as u64).saturating_mul(boundary.len() as u64 + 1) * 16,
            );
        }
        if memory > max_memory_bytes {
            return Err(CondensationError::Memory(memory));
        }
        let mut blocks = Vec::with_capacity(groups.len());
        for (s, group) in groups.iter().enumerate() {
            let factor = factor_of(&internal_k[s], tolerance, cancel).map_err(|eq| match eq {
                Some(eq) => CondensationError::Singular {
                    subsystem: Some(s),
                    equation: group[eq],
                },
                None => CondensationError::Cancelled,
            })?;
            let boundary: Vec<usize> = couplings[s]
                .keys()
                .map(|(b, _)| *b)
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect();
            let position: BTreeMap<usize, usize> =
                boundary.iter().enumerate().map(|(k, b)| (*b, k)).collect();
            let m = group.len();
            let mut coupling = vec![0.0; boundary.len() * m];
            for ((b, i), v) in &couplings[s] {
                coupling[position[b] * m + i] = *v;
            }
            // X = K_ss⁻¹·K_sr, one column per boundary equation; then
            // S[b1][b2] −= K_rs[b1]·X[:, b2] (upper triangle of the block).
            let columns: Vec<Vec<f64>> = (0..boundary.len())
                .map(|k| factor.solve(&coupling[k * m..(k + 1) * m]))
                .collect();
            for (k1, b1) in boundary.iter().enumerate() {
                let row = &coupling[k1 * m..(k1 + 1) * m];
                for (k2, b2) in boundary.iter().enumerate().skip(k1) {
                    let value: f64 = row.iter().zip(&columns[k2]).map(|(a, x)| a * x).sum();
                    schur.add_upper(*b1, *b2, -value);
                }
            }
            blocks.push(Block {
                internal: group.clone(),
                boundary,
                factor,
                coupling,
            });
        }
        let schur = factor_of(&schur, tolerance, cancel).map_err(|eq| match eq {
            Some(eq) => CondensationError::Singular {
                subsystem: None,
                equation: retained[eq],
            },
            None => CondensationError::Cancelled,
        })?;
        Ok(Self {
            blocks,
            retained,
            schur,
        })
    }

    /// Boundary equations (free numbering) of each subsystem.
    pub fn boundaries(&self) -> Vec<Vec<usize>> {
        self.blocks
            .iter()
            .map(|b| b.boundary.iter().map(|k| self.retained[*k]).collect())
            .collect()
    }

    pub fn solve(&self, rhs: &[f64]) -> Solution {
        let mut reduced: Vec<f64> = self.retained.iter().map(|eq| rhs[*eq]).collect();
        let mut work = 0.0;
        for block in &self.blocks {
            let m = block.internal.len();
            let f: Vec<f64> = block.internal.iter().map(|eq| rhs[*eq]).collect();
            let y = block.factor.solve(&f);
            work += f.iter().zip(&y).map(|(a, b)| a * b).sum::<f64>();
            for (k, b) in block.boundary.iter().enumerate() {
                let row = &block.coupling[k * m..(k + 1) * m];
                reduced[*b] -= row.iter().zip(&y).map(|(a, x)| a * x).sum::<f64>();
            }
        }
        let ur = self.schur.solve(&reduced);
        work += ur.iter().zip(&reduced).map(|(a, b)| a * b).sum::<f64>();
        let mut displacement = vec![0.0; rhs.len()];
        for (k, eq) in self.retained.iter().enumerate() {
            displacement[*eq] = ur[k];
        }
        for block in &self.blocks {
            let m = block.internal.len();
            // u_s = K_ss⁻¹·(f_s − K_sr·u_r)
            let mut f: Vec<f64> = block.internal.iter().map(|eq| rhs[*eq]).collect();
            for (k, b) in block.boundary.iter().enumerate() {
                let row = &block.coupling[k * m..(k + 1) * m];
                for (fi, a) in f.iter_mut().zip(row) {
                    *fi -= a * ur[*b];
                }
            }
            let us = block.factor.solve(&f);
            for (eq, value) in block.internal.iter().zip(us) {
                displacement[*eq] = value;
            }
        }
        Solution {
            displacement,
            work: 0.5 * work,
        }
    }
}
