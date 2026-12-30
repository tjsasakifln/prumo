//! Natural modes K·φ = ω²·M·φ of the free system (PRU-028).
//!
//! Method: subspace iteration (Bathe) on K⁻¹M with the LDLᵀ skyline factor
//! of K already computed and checked by the static analysis (positive
//! definite: every pivot positive, so ω² = 0 never enters the procedure; a
//! rigid body motion or mechanism is located by the factorization and the
//! modal analysis is refused). Each iteration projects K and M on the
//! subspace (Rayleigh-Ritz); the projected K is made orthonormal first,
//! which drops the directions without mass (infinite frequencies), and the
//! dense symmetric eigenproblem is solved with nalgebra. Convergence needs
//! the relative change of every requested eigenvalue below
//! [`EIGENVALUE_TOLERANCE`] and the relative residual of every mode below
//! [`RESIDUAL_TOLERANCE`]. A multiple eigenvalue is never split.
//!
//! A Sturm count closes the procedure: K − σM with σ just above the last
//! eigenvalue returned must have exactly as many negative pivots as modes
//! returned; otherwise a mode was missed and nothing is accepted (one
//! restart with a larger subspace is tried first). The client repeats the
//! count, the residuals, the Rayleigh quotients, the M-orthonormality, the
//! participation and the mass ledger from the input ([`recheck`]).
use crate::analysis::diagnostic;
use crate::contract::*;
use crate::mass;
use crate::modal_contract::*;
use crate::sparse::{self, Inertia, SkylineFactor, SymmetricTriplets};
use nalgebra::{DMatrix, Matrix3, SymmetricEigen, Vector3};
use std::sync::atomic::{AtomicBool, Ordering};

pub const METHOD: &str = "Iteração de subespaço (Bathe) sobre K⁻¹M com a fatoração LDLᵀ em perfil de K (definida positiva, conferida pela análise estática), projeção de Rayleigh-Ritz com ortonormalização em K, critério de variação relativa dos autovalores e de resíduo por modo, multiplicidade completada, conferência de Sturm por contagem de pivôs negativos de K − σM logo acima do último autovalor";

/// Pivot tolerance of the Sturm count (relative to the column scale).
const STURM_PIVOT_TOLERANCE: f64 = 1.0e-13;
/// Ritz values with μ = 1/ω² below this fraction of the largest are
/// directions without mass (infinite frequency).
const FINITE_RATIO: f64 = 1.0e-12;

/// Equation of a degree of freedom in the analysis numbering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Equation {
    Inactive,
    Free(usize),
    Prescribed(usize),
    Dependent(usize),
}

/// Stiffness and mass of the free equations with everything needed to map a
/// mode to the nodes and back.
#[derive(Clone, Debug)]
pub struct ModalSystem {
    pub kff: SymmetricTriplets,
    pub mff: SymmetricTriplets,
    pub labels: Vec<String>,
    pub user_nodes: usize,
    /// Node frames (rows: node axes in global coordinates).
    pub frames: Vec<Matrix3<f64>>,
    pub dofs: Vec<[Equation; 6]>,
    pub free: usize,
    pub prescribed: usize,
    /// Rows of T of the dependent equations over the independent ones.
    pub dependent_rows: Vec<Vec<(usize, f64)>>,
    /// Rigid unit translation along global X, Y, Z on the free equations.
    pub influence: [Vec<f64>; 3],
    pub assembled_kg: [f64; 3],
    pub mobilized_kg: [f64; 3],
    pub massless_free: usize,
    pub ledger: Vec<MassSourceReport>,
}

impl ModalSystem {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        input: &AnalysisInput,
        settings: &ModalSettings,
        kff: SymmetricTriplets,
        mff: SymmetricTriplets,
        mass_ext: &SymmetricTriplets,
        labels: Vec<String>,
        user_nodes: usize,
        frames: Vec<Matrix3<f64>>,
        dofs: Vec<[Equation; 6]>,
        (free, prescribed): (usize, usize),
        dependent_rows: Vec<Vec<(usize, f64)>>,
    ) -> Self {
        let total = free + prescribed;
        let mut influence = [vec![0.0; free], vec![0.0; free], vec![0.0; free]];
        let mut assembled = [0.0; 3];
        for d in 0..3 {
            let mut full = vec![0.0; mass_ext.size()];
            for (i, node) in dofs.iter().enumerate() {
                for k in 0..3 {
                    let value = frames[i][(k, d)];
                    match node[k] {
                        Equation::Free(e) => {
                            influence[d][e] = value;
                            full[e] = value;
                        }
                        Equation::Prescribed(p) => full[free + p] = value,
                        Equation::Dependent(q) => full[total + q] = value,
                        Equation::Inactive => {}
                    }
                }
            }
            assembled[d] = dot(&full, &mass_ext.multiply(&full));
        }
        let mobilized = std::array::from_fn(|d| dot(&influence[d], &mff.multiply(&influence[d])));
        let mut has_mass = vec![false; free];
        for (r, c, v) in mff.entries() {
            if v != 0.0 {
                has_mass[r] = true;
                has_mass[c] = true;
            }
        }
        let massless_free = has_mass.iter().filter(|m| !**m).count();
        Self {
            kff,
            mff,
            labels,
            user_nodes,
            frames,
            dofs,
            free,
            prescribed,
            dependent_rows,
            influence,
            assembled_kg: assembled,
            mobilized_kg: mobilized,
            massless_free,
            ledger: mass::ledger(input, settings),
        }
    }

    /// Mode over every node, global axes, from the free-equation vector.
    pub fn shape(&self, phi: &[f64]) -> Vec<ModalNodeShape> {
        let value = |eq: Equation| -> f64 {
            match eq {
                Equation::Free(e) => phi[e],
                Equation::Dependent(q) => self.dependent_rows[q]
                    .iter()
                    .map(|(j, c)| if *j < self.free { c * phi[*j] } else { 0.0 })
                    .sum(),
                Equation::Prescribed(_) | Equation::Inactive => 0.0,
            }
        };
        self.labels
            .iter()
            .enumerate()
            .map(|(i, label)| {
                let group = |g: usize| -> Option<[f64; 3]> {
                    let eqs = &self.dofs[i][3 * g..3 * g + 3];
                    if eqs.iter().all(|e| *e == Equation::Inactive) {
                        return None;
                    }
                    let local = Vector3::new(value(eqs[0]), value(eqs[1]), value(eqs[2]));
                    let global = self.frames[i].transpose() * local;
                    Some([global.x, global.y, global.z])
                };
                ModalNodeShape {
                    node: label.clone(),
                    translation: group(0),
                    rotation: group(1),
                }
            })
            .collect()
    }

    /// Free-equation vector from an exported shape; `Err` when the shape
    /// does not match the numbering (node order, active groups, restrained
    /// or dependent values).
    pub fn vector(&self, shape: &[ModalNodeShape]) -> Result<Vec<f64>, String> {
        if shape.len() != self.labels.len()
            || shape.iter().zip(&self.labels).any(|(s, l)| &s.node != l)
        {
            return Err("nós da forma modal diferentes do modelo discreto".into());
        }
        let mut phi = vec![0.0; self.free];
        for (i, node) in shape.iter().enumerate() {
            for (g, values) in [node.translation, node.rotation].into_iter().enumerate() {
                let eqs = &self.dofs[i][3 * g..3 * g + 3];
                let inactive = eqs.iter().all(|e| *e == Equation::Inactive);
                match (values, inactive) {
                    (None, true) => continue,
                    (Some(v), false) if v.iter().all(|x| x.is_finite()) => {
                        let local = self.frames[i] * Vector3::from(v);
                        for k in 0..3 {
                            if let Equation::Free(e) = eqs[k] {
                                phi[e] = local[k];
                            }
                        }
                    }
                    _ => {
                        return Err(format!(
                            "grupo ativo da forma modal incoerente no nó '{}'",
                            node.node
                        ));
                    }
                }
            }
        }
        // The exported shape must be exactly T·φ with zero restrained values.
        let rebuilt = self.shape(&phi);
        let scale = shape
            .iter()
            .flat_map(|s| s.translation.into_iter().chain(s.rotation).flatten())
            .fold(0.0_f64, |m, v| m.max(v.abs()))
            .max(f64::MIN_POSITIVE);
        for (a, b) in shape.iter().zip(&rebuilt) {
            for (x, y) in [(a.translation, b.translation), (a.rotation, b.rotation)] {
                if let (Some(x), Some(y)) = (x, y)
                    && x.iter()
                        .zip(&y)
                        .any(|(p, q)| (p - q).abs() > 1.0e-9 * scale)
                {
                    return Err(format!(
                        "componente restringida ou dependente alterada no nó '{}'",
                        a.node
                    ));
                }
            }
        }
        Ok(phi)
    }

    fn node_of_free(&self) -> Vec<usize> {
        let mut owner = vec![0; self.free];
        for (i, node) in self.dofs.iter().enumerate() {
            for eq in node {
                if let Equation::Free(e) = eq {
                    owner[*e] = i;
                }
            }
        }
        owner
    }
}

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn norm2(a: &[f64]) -> f64 {
    dot(a, a).sqrt()
}

/// ‖Kφ − λMφ‖₂ / ‖Kφ‖₂.
pub fn relative_residual(system: &ModalSystem, phi: &[f64], lambda: f64) -> f64 {
    let kphi = system.kff.multiply(phi);
    let mphi = system.mff.multiply(phi);
    let r: Vec<f64> = kphi
        .iter()
        .zip(&mphi)
        .map(|(k, m)| k - lambda * m)
        .collect();
    let scale = norm2(&kphi);
    if scale > 0.0 {
        norm2(&r) / scale
    } else {
        f64::INFINITY
    }
}

/// Number of eigenvalues below σ by the inertia of K − σM; `None` when σ
/// cannot be moved off an eigenvalue or the count was cancelled.
pub fn sturm_count(system: &ModalSystem, sigma: f64, cancel: &AtomicBool) -> Option<(f64, usize)> {
    let mut shift = sigma;
    for attempt in 0..4 {
        let mut shifted = SymmetricTriplets::new(system.free);
        for (r, c, v) in system.kff.entries() {
            shifted.add_upper(r, c, v);
        }
        for (r, c, v) in system.mff.entries() {
            shifted.add_upper(r, c, -shift * v);
        }
        let order = sparse::reverse_cuthill_mckee(&shifted);
        match sparse::negative_pivots(&shifted, &order, STURM_PIVOT_TOLERANCE, cancel) {
            Inertia::Counted { negative } => return Some((shift, negative)),
            Inertia::Cancelled => return None,
            Inertia::NearSingular => {
                shift = sigma * (1.0 + STURM_MARGIN * 0.25 * f64::from(attempt + 1));
            }
        }
    }
    None
}

/// Shift of the Sturm check: an eigenvalue within the cluster tolerance of
/// the last mode returned belongs to its cluster and must have been
/// returned, so the count is taken at λ_last·(1 + CLUSTER_TOLERANCE), in the
/// engine and in the client alike.
pub fn sturm_shift(last: f64) -> f64 {
    last * (1.0 + CLUSTER_TOLERANCE)
}

/// Bytes of the subspace iteration and of the Sturm factorization.
pub fn working_memory(system: &ModalSystem, p: usize) -> u64 {
    let n = system.free as u64;
    let p = p as u64;
    let mut pattern = SymmetricTriplets::new(system.free);
    for (r, c, v) in system.kff.entries().chain(system.mff.entries()) {
        pattern.add_upper(r, c, v.abs() + 1.0);
    }
    let order = sparse::reverse_cuthill_mckee(&pattern);
    let profile = sparse::profile_size(&pattern, &order) as u64;
    (6 * n * p + 6 * p * p + profile + 8 * n + (pattern.nonzeros() as u64) * 8) * 8
}

fn lcg(state: &mut u64) -> f64 {
    *state = state
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    ((*state >> 11) as f64 / (1u64 << 53) as f64) - 0.5
}

struct Iterated {
    converged: bool,
    cancelled: bool,
    iterations: u32,
    /// (ω², mass-normalized φ) ascending, finite only.
    modes: Vec<(f64, Vec<f64>)>,
}

/// Number of modes to return from `wanted` requested: a cluster is completed.
fn cluster_end(values: &[f64], wanted: usize) -> usize {
    let mut end = wanted.min(values.len());
    while end > 0
        && end < values.len()
        && values[end] <= values[end - 1] * (1.0 + CLUSTER_TOLERANCE)
    {
        end += 1;
    }
    end
}

fn iterate(
    system: &ModalSystem,
    factor: &SkylineFactor,
    wanted: usize,
    p: usize,
    seed: u64,
    max_iterations: u32,
    cancel: &AtomicBool,
) -> Iterated {
    let n = system.free;
    let mut seed = seed;
    let md = system.mff.diagonal();
    let kd = system.kff.diagonal();
    let mut ratios: Vec<(usize, f64)> = (0..n)
        .map(|i| (i, md[i].abs() / kd[i].abs().max(f64::MIN_POSITIVE)))
        .filter(|(_, r)| *r > 0.0)
        .collect();
    ratios.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    let mut x = DMatrix::<f64>::zeros(n, p);
    for i in 0..n {
        x[(i, 0)] = md[i].abs();
    }
    for col in 1..p {
        if col + 1 == p || col > ratios.len() {
            for i in 0..n {
                x[(i, col)] = lcg(&mut seed);
            }
        } else {
            x[(ratios[col - 1].0, col)] = 1.0;
        }
    }
    let mut previous: Vec<f64> = Vec::new();
    let mut out = Iterated {
        converged: false,
        cancelled: false,
        iterations: 0,
        modes: Vec::new(),
    };
    while out.iterations < max_iterations {
        if cancel.load(Ordering::Acquire) {
            out.cancelled = true;
            return out;
        }
        out.iterations += 1;
        let cols = x.ncols();
        let mut y = DMatrix::<f64>::zeros(n, cols);
        let mut xb = DMatrix::<f64>::zeros(n, cols);
        for c in 0..cols {
            if c % 8 == 0 && cancel.load(Ordering::Acquire) {
                out.cancelled = true;
                return out;
            }
            let column: Vec<f64> = x.column(c).iter().copied().collect();
            let mut mx = system.mff.multiply(&column);
            let mut solved = factor.solve(&mx);
            let scale = solved.iter().fold(0.0_f64, |m, v| m.max(v.abs()));
            if scale > 0.0 && scale.is_finite() {
                mx.iter_mut().for_each(|v| *v /= scale);
                solved.iter_mut().for_each(|v| *v /= scale);
            }
            for i in 0..n {
                y[(i, c)] = mx[i];
                xb[(i, c)] = solved[i];
            }
        }
        // K̄ = X̄ᵀ·K·X̄ = X̄ᵀ·Y (K·X̄ = Y) and M̄ = X̄ᵀ·M·X̄.
        let kr = xb.transpose() * &y;
        let kr = (&kr + kr.transpose()) * 0.5;
        let mut mxb = DMatrix::<f64>::zeros(n, cols);
        for c in 0..cols {
            let column: Vec<f64> = xb.column(c).iter().copied().collect();
            let v = system.mff.multiply(&column);
            for i in 0..n {
                mxb[(i, c)] = v[i];
            }
        }
        let mr = xb.transpose() * &mxb;
        let mr = (&mr + mr.transpose()) * 0.5;
        let ke = SymmetricEigen::new(kr);
        let dmax = ke.eigenvalues.iter().fold(0.0_f64, |m, v| m.max(*v));
        if !(dmax.is_finite() && dmax > 0.0) {
            return out;
        }
        let keep: Vec<usize> = (0..cols)
            .filter(|&i| ke.eigenvalues[i] > 1.0e-12 * dmax)
            .collect();
        let mut t = DMatrix::<f64>::zeros(cols, keep.len());
        for (j, &i) in keep.iter().enumerate() {
            let s = 1.0 / ke.eigenvalues[i].sqrt();
            for r in 0..cols {
                t[(r, j)] = ke.eigenvectors[(r, i)] * s;
            }
        }
        let projected = t.transpose() * &mr * &t;
        let projected = (&projected + projected.transpose()) * 0.5;
        let me = SymmetricEigen::new(projected);
        // φ = X̄·T·z is K-orthonormal; μ = φᵀMφ = 1/ω².
        let phi = &xb * (&t * &me.eigenvectors);
        let mumax = me.eigenvalues.iter().fold(0.0_f64, |m, v| m.max(*v));
        let mut finite: Vec<(f64, usize)> = me
            .eigenvalues
            .iter()
            .enumerate()
            .filter(|(_, m)| **m > FINITE_RATIO * mumax && mumax > 0.0)
            .map(|(i, m)| (*m, i))
            .collect();
        finite.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        let values: Vec<f64> = finite.iter().map(|(m, _)| 1.0 / m).collect();
        // Next iterate: every Ritz vector, finite ones first, refilled with
        // pseudo-random vectors where directions were dropped.
        let mut next = DMatrix::<f64>::zeros(n, p);
        let mut order: Vec<usize> = finite.iter().map(|(_, i)| *i).collect();
        for i in 0..phi.ncols() {
            if !order.contains(&i) {
                order.push(i);
            }
        }
        for (c, &i) in order.iter().take(p).enumerate() {
            next.set_column(c, &phi.column(i));
        }
        for c in order.len().min(p)..p {
            for i in 0..n {
                next[(i, c)] = lcg(&mut seed);
            }
        }
        let count = cluster_end(&values, wanted);
        let close = |a: f64, b: f64| (a - b).abs() <= EIGENVALUE_TOLERANCE * a.abs().max(b.abs());
        // With p = n the projection is the whole space: exact after one step.
        let stable = out.iterations > 1
            && count > 0
            && previous.len() >= count
            && (p == n
                || values[..count]
                    .iter()
                    .zip(&previous)
                    .all(|(a, b)| close(*a, *b)));
        previous = values.clone();
        out.modes = finite
            .iter()
            .take(count)
            .map(|(m, i)| {
                let lambda = 1.0 / m;
                let s = lambda.sqrt();
                (lambda, phi.column(*i).iter().map(|v| v * s).collect())
            })
            .collect();
        x = next;
        if stable
            && out
                .modes
                .iter()
                .all(|(lambda, phi)| relative_residual(system, phi, *lambda) <= RESIDUAL_TOLERANCE)
        {
            out.converged = true;
            return out;
        }
    }
    out
}

fn domain(settings: &ModalSettings) -> Vec<String> {
    vec![
        "Rigidez elástica linear da análise estática (mesmos elementos, liberações, offsets, apoios, molas e vínculos); sem segunda ordem nem não linearidade.".into(),
        match settings.mass_matrix {
            MassMatrixKind::Consistent => "Massa consistente: funções de forma lineares no esforço axial e na torção, cúbicas de Hermite na flexão (também nas barras de Timoshenko), bilineares nas cascas; sem inércia de rotação da seção na flexão.".into(),
            MassMatrixKind::Lumped => "Massa concentrada: metade da barra em translação em cada extremidade e inércia de torção ρ·Ip·L/2; nenhuma inércia de rotação na flexão (graus sem massa têm frequência infinita); cascas com a parcela da função de forma de cada nó.".into(),
        },
        "Inércia de torção das barras com Ip = Iy + Iz (centro de cisalhamento no centroide). Excentricidades rígidas não têm massa; a massa das extremidades flexíveis é levada ao nó pela ligação rígida. Liberações: massa pela forma estática da barra condensada (ΓᵀMΓ). Molas de extremidade e subsistemas condensados são recusados.".into(),
        "Cascas: só massa de translação; a inércia de rotação ρt³/12 é desprezada.".into(),
        "Vínculos multiponto e diafragmas: M* = Tᵀ·M·T, exato para vínculos rígidos; a inércia de rotação do mestre resulta das massas dependentes.".into(),
        format!("Massa de casos de carga: m = fator · W / g com g = {STANDARD_GRAVITY_M_PER_S2} m/s² (gravidade padrão), só forças descendentes (−Z) nodais, cargas uniformes globais em barras e trações em cascas. A natureza do caso é declarada pelo usuário até a PRU-025; o fator da parcela variável é do usuário, com fonte, e o Prumo não fornece valor normativo."),
        "Participação: Γ = φᵀ·M·r para translação rígida unitária em X, Y e Z dos graus livres independentes (graus dependentes pelos vínculos); a massa em graus restringidos não participa. Participação de rotação não é calculada.".into(),
        "Corpo rígido e mecanismo: a rigidez singular é localizada pela fatoração e a análise é recusada; nenhuma frequência nula é produzida e nenhuma rigidez é acrescentada.".into(),
        "Os modos são base para análises dinâmicas; não verificam conforto, ressonância nem norma.".into(),
    ]
}

pub fn empty_report(settings: &ModalSettings, state: ModalState) -> ModalReport {
    ModalReport {
        state,
        method: METHOD.into(),
        mass_matrix: settings.mass_matrix,
        segments_per_member: settings.segments_per_member,
        domain: domain(settings),
        gravity_m_per_s2: STANDARD_GRAVITY_M_PER_S2,
        tolerances: ModalTolerances::current(),
        requested_modes: settings.modes,
        iterations: 0,
        subspace_size: 0,
        mass: None,
        sturm: None,
        participation: Vec::new(),
        modes: Vec::new(),
        participation_criterion_met: false,
    }
}

/// Clears every value of a modal report of a blocked analysis, and makes
/// sure that a modal request always gets a report (PRU-028).
pub fn block(input: &AnalysisInput, result: &mut AnalysisResult) {
    let Some(settings) = input.settings.modal.as_ref() else {
        result.modal = None;
        return;
    };
    let solved = result.status == AnalysisStatus::Solved;
    if solved
        && result
            .modal
            .as_ref()
            .is_some_and(|r| r.state == ModalState::Converged)
    {
        return;
    }
    let state = match result.status {
        AnalysisStatus::SingularMechanism => ModalState::Mechanism,
        AnalysisStatus::Cancelled => ModalState::Cancelled,
        AnalysisStatus::LimitExceeded => ModalState::LimitExceeded,
        AnalysisStatus::NotConverged => ModalState::NotConverged,
        _ => ModalState::Refused,
    };
    let mut report = result
        .modal
        .take()
        .unwrap_or_else(|| empty_report(settings, state));
    if report.state == ModalState::Converged {
        report.state = state;
    }
    report.mass = None;
    report.sturm = None;
    report.participation.clear();
    report.modes.clear();
    report.participation_criterion_met = false;
    if solved {
        // A solved status without converged modes is not accepted.
        result.status = AnalysisStatus::Refused;
        result.cases.clear();
        result.diagnostics.push(diagnostic(
            Severity::Error,
            "modal_report_missing",
            "Análise modal pedida sem modos convergidos; nada é aceito.".into(),
        ));
    }
    result.modal = Some(report);
}

fn participation(
    system: &ModalSystem,
    criterion: &ParticipationCriterion,
    modes: &[ModalMode],
) -> Vec<DirectionParticipation> {
    criterion
        .directions
        .iter()
        .map(|d| {
            let k = d.index();
            let mobilized = system.mobilized_kg[k];
            let cumulative: f64 = modes.iter().map(|m| m.effective_mass_kg[k]).sum();
            let ratio = (mobilized > 0.0).then(|| cumulative / mobilized);
            DirectionParticipation {
                direction: *d,
                mobilized_mass_kg: mobilized,
                cumulative_effective_mass_kg: cumulative,
                ratio,
                minimum_ratio: criterion.minimum_ratio,
                met: ratio.is_some_and(|r| r >= criterion.minimum_ratio),
            }
        })
        .collect()
}

/// Everything derived from the eigenpairs, as the client recomputes it.
fn describe_modes(system: &ModalSystem, pairs: &[(f64, Vec<f64>)]) -> Vec<ModalMode> {
    let values: Vec<f64> = pairs.iter().map(|(l, _)| *l).collect();
    let owner = system.node_of_free();
    let mut cumulative = [0.0; 3];
    pairs
        .iter()
        .enumerate()
        .map(|(index, (lambda, phi))| {
            let mphi = system.mff.multiply(phi);
            let gamma: [f64; 3] = std::array::from_fn(|d| dot(&mphi, &system.influence[d]));
            let effective: [f64; 3] = std::array::from_fn(|d| gamma[d] * gamma[d]);
            let ratio: [f64; 3] = std::array::from_fn(|d| {
                if system.mobilized_kg[d] > 0.0 {
                    effective[d] / system.mobilized_kg[d]
                } else {
                    0.0
                }
            });
            for d in 0..3 {
                cumulative[d] += ratio[d];
            }
            let mut share = vec![0.0; system.labels.len()];
            for (e, (p, m)) in phi.iter().zip(&mphi).enumerate() {
                share[owner[e]] += p * m;
            }
            let (dominant, dominant_share) = share
                .iter()
                .enumerate()
                .fold((0, f64::NEG_INFINITY), |(bi, bv), (i, v)| if *v > bv { (i, *v) } else { (bi, bv) });
            let omega = lambda.sqrt();
            let frequency = omega / (2.0 * std::f64::consts::PI);
            let multiplicity = values
                .iter()
                .filter(|v| (**v - lambda).abs() <= CLUSTER_TOLERANCE * lambda.abs())
                .count() as u32;
            ModalMode {
                index: index as u32 + 1,
                eigenvalue_rad2_per_s2: *lambda,
                angular_frequency_rad_per_s: omega,
                frequency_hz: frequency,
                period_s: 1.0 / frequency,
                multiplicity,
                normalization: ModeNormalization::Mass,
                units: "ω² em rad²/s², ω em rad/s, f em Hz, T em s; forma normalizada pela massa (φᵀMφ = 1) com translações em m/√kg e rotações em rad/√kg, eixos globais; Γ em √kg; massa efetiva em kg".into(),
                participation_factor: gamma,
                effective_mass_kg: effective,
                effective_mass_ratio: ratio,
                cumulative_ratio: cumulative,
                relative_residual: relative_residual(system, phi, *lambda),
                dominant_node: system.labels[dominant].clone(),
                dominant_share,
                shape: system.shape(phi),
            }
        })
        .collect()
}

fn mass_ledger(system: &ModalSystem) -> MassLedger {
    MassLedger {
        total_kg: mass::ledger_total(&system.ledger),
        sources: system.ledger.clone(),
        assembled_kg: system.assembled_kg,
        mobilized_kg: system.mobilized_kg,
        massless_free_equations: system.massless_free,
        free_equations: system.free,
    }
}

fn mass_close(a: f64, b: f64, scale: f64) -> bool {
    (a - b).abs() <= MASS_COMPARISON_TOLERANCE * scale.abs().max(f64::MIN_POSITIVE)
}

/// Modes of the free system with the factor of K (positive definite).
pub fn solve(
    settings: &ModalSettings,
    system: &ModalSystem,
    factor: &SkylineFactor,
    budget: u64,
    cancel: &AtomicBool,
    diagnostics: &mut Vec<Diagnostic>,
) -> (ModalReport, AnalysisStatus) {
    let report = |state| empty_report(settings, state);
    let error = |diagnostics: &mut Vec<Diagnostic>, code: &str, message: String| {
        diagnostics.push(diagnostic(Severity::Error, code, message));
    };
    let total = mass::ledger_total(&system.ledger);
    let scale = total.iter().fold(0.0_f64, |m, v| m.max(*v));
    if (0..3).any(|d| !mass_close(system.assembled_kg[d], total[d], scale)) {
        error(
            diagnostics,
            "mass_assembly_mismatch",
            format!(
                "A massa montada {:?} kg difere da soma das fontes {:?} kg; nada é aceito.",
                system.assembled_kg, total
            ),
        );
        return (report(ModalState::Refused), AnalysisStatus::Refused);
    }
    let n = system.free;
    let with_mass = n - system.massless_free;
    if n == 0 || with_mass == 0 || system.mff.nonzeros() == 0 {
        error(diagnostics, "no_mass", "Nenhuma massa nos graus livres: não há frequência natural finita. Declare a origem das massas (densidade, massa nodal ou caso de carga convertido).".into());
        return (report(ModalState::NoMass), AnalysisStatus::Refused);
    }
    let requested = settings.modes as usize;
    let wanted = requested.min(with_mass);
    if wanted < requested {
        diagnostics.push(diagnostic(Severity::Warning, "modes_limited_by_mass", format!("{requested} modos pedidos, mas só {with_mass} equações livres têm massa; são calculados {wanted} modos (os demais têm frequência infinita).")));
    }
    let p = n.min((2 * wanted).max(wanted + 8));
    if wanted.saturating_mul(system.labels.len()) > MAX_SHAPE_ENTRIES {
        error(
            diagnostics,
            "modal_output_limit",
            format!(
                "{wanted} modos × {} nós excedem {MAX_SHAPE_ENTRIES} formas nodais exportadas; reduza os modos ou a subdivisão.",
                system.labels.len()
            ),
        );
        return (
            report(ModalState::LimitExceeded),
            AnalysisStatus::LimitExceeded,
        );
    }
    let memory = working_memory(system, n.min(2 * p));
    if memory > budget {
        error(
            diagnostics,
            "memory_limit_exceeded",
            format!(
                "A iteração de subespaço ({p} vetores de {n} equações, com reinício de tamanho dobrado) e a contagem de Sturm exigem cerca de {memory} bytes, acima dos {budget} bytes que restam do limite após a fatoração; nada foi alocado."
            ),
        );
        return (
            report(ModalState::LimitExceeded),
            AnalysisStatus::LimitExceeded,
        );
    }
    let mut attempt_p = p;
    let mut iterations = 0;
    for attempt in 0..2 {
        let outcome = iterate(
            system,
            factor,
            wanted,
            attempt_p,
            0x5eed_u64 + attempt,
            settings.max_iterations,
            cancel,
        );
        iterations += outcome.iterations;
        if outcome.cancelled {
            return (report(ModalState::Cancelled), AnalysisStatus::Cancelled);
        }
        if !outcome.converged {
            let mut r = report(ModalState::NotConverged);
            r.iterations = iterations;
            r.subspace_size = attempt_p as u32;
            error(
                diagnostics,
                "modal_not_converged",
                format!(
                    "A iteração de subespaço não convergiu em {} iterações (variação relativa dos autovalores ≤ {EIGENVALUE_TOLERANCE:e} e resíduo ≤ {RESIDUAL_TOLERANCE:e}); nenhum modo é apresentado.",
                    settings.max_iterations
                ),
            );
            return (r, AnalysisStatus::NotConverged);
        }
        let pairs = outcome.modes;
        if pairs.len() < wanted {
            let mut r = report(ModalState::NotConverged);
            r.iterations = iterations;
            error(
                diagnostics,
                "mass_rank_deficient",
                format!(
                    "Só {} modos com frequência finita foram encontrados para {wanted} pedidos: a massa transformada tem posto menor que o número de equações com massa, ou a faixa de frequências excede 1e6. Peça menos modos.",
                    pairs.len()
                ),
            );
            return (r, AnalysisStatus::NotConverged);
        }
        let last = pairs.last().map_or(0.0, |(l, _)| *l);
        let Some((shift, count)) = sturm_count(system, sturm_shift(last), cancel) else {
            if cancel.load(Ordering::Acquire) {
                return (report(ModalState::Cancelled), AnalysisStatus::Cancelled);
            }
            let mut r = report(ModalState::NotConverged);
            r.iterations = iterations;
            error(
                diagnostics,
                "sturm_indeterminate",
                "A contagem de Sturm não pôde ser feita (pivô nulo persistente); nada é aceito."
                    .into(),
            );
            return (r, AnalysisStatus::NotConverged);
        };
        if count != pairs.len() {
            if attempt == 0 && attempt_p < n {
                diagnostics.push(diagnostic(Severity::Information, "modal_restart", format!("A contagem de Sturm encontrou {count} autovalores abaixo de {shift:.6e} rad²/s², e o subespaço {}; a iteração foi reiniciada com subespaço maior.", pairs.len())));
                attempt_p = n.min(2 * attempt_p);
                continue;
            }
            let mut r = report(ModalState::NotConverged);
            r.iterations = iterations;
            error(
                diagnostics,
                "sturm_count_mismatch",
                format!(
                    "A contagem de Sturm encontrou {count} autovalores abaixo de {shift:.6e} rad²/s², mas {} modos foram obtidos: um modo foi omitido. Nada é aceito.",
                    pairs.len()
                ),
            );
            return (r, AnalysisStatus::NotConverged);
        }
        // M-orthonormality of the returned modes.
        let worst = orthogonality_error(system, &pairs);
        if worst > ORTHOGONALITY_TOLERANCE {
            let mut r = report(ModalState::NotConverged);
            r.iterations = iterations;
            error(
                diagnostics,
                "modal_orthogonality",
                format!(
                    "Erro de ortonormalidade em M de {worst:.3e}, acima de {ORTHOGONALITY_TOLERANCE:e}; nada é aceito."
                ),
            );
            return (r, AnalysisStatus::NotConverged);
        }
        let modes = describe_modes(system, &pairs);
        let mut r = report(ModalState::Converged);
        r.iterations = iterations;
        r.subspace_size = attempt_p as u32;
        r.mass = Some(mass_ledger(system));
        r.sturm = Some(SturmCheck {
            shift_rad2_per_s2: shift,
            negative_pivots: count,
            modes_returned: pairs.len(),
            passed: true,
        });
        r.participation = participation(system, &settings.participation, &modes);
        r.participation_criterion_met = r.participation.iter().all(|p| p.met);
        r.modes = modes;
        report_diagnostics(system, settings, &r, wanted, diagnostics);
        return (r, AnalysisStatus::Solved);
    }
    unreachable_not_converged(settings, iterations, diagnostics)
}

fn unreachable_not_converged(
    settings: &ModalSettings,
    iterations: u32,
    diagnostics: &mut Vec<Diagnostic>,
) -> (ModalReport, AnalysisStatus) {
    let mut r = empty_report(settings, ModalState::NotConverged);
    r.iterations = iterations;
    diagnostics.push(diagnostic(
        Severity::Error,
        "modal_not_converged",
        "A iteração de subespaço não confirmou os modos.".into(),
    ));
    (r, AnalysisStatus::NotConverged)
}

pub fn orthogonality_error(system: &ModalSystem, pairs: &[(f64, Vec<f64>)]) -> f64 {
    let mphi: Vec<Vec<f64>> = pairs.iter().map(|(_, p)| system.mff.multiply(p)).collect();
    let mut worst = 0.0_f64;
    for (i, (_, a)) in pairs.iter().enumerate() {
        for (j, mb) in mphi.iter().enumerate().skip(i) {
            let value = dot(a, mb) - if i == j { 1.0 } else { 0.0 };
            worst = worst.max(value.abs());
        }
    }
    worst
}

fn report_diagnostics(
    system: &ModalSystem,
    settings: &ModalSettings,
    report: &ModalReport,
    wanted: usize,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let returned = report.modes.len();
    diagnostics.push(diagnostic(Severity::Information, "modal_converged", format!("{returned} modos em {} iterações; a contagem de Sturm confirma que nenhum modo abaixo do último foi omitido.", report.iterations)));
    if returned > wanted {
        diagnostics.push(diagnostic(Severity::Information, "multiplicity_completed", format!("{} modo(s) a mais para completar um autovalor múltiplo (tolerância relativa {CLUSTER_TOLERANCE:e}).", returned - wanted)));
    }
    if system.massless_free > 0 {
        diagnostics.push(diagnostic(Severity::Information, "massless_free_equations", format!("{} equações livres sem massa (por exemplo, giros com massa concentrada): frequência infinita, nunca um modo.", system.massless_free)));
    }
    let restrained: Vec<String> = (0..3)
        .filter(|d| {
            system.assembled_kg[*d] - system.mobilized_kg[*d]
                > MASS_COMPARISON_TOLERANCE * system.assembled_kg[*d].abs()
        })
        .map(|d| {
            format!(
                "{}: {:.6e} kg",
                ["X", "Y", "Z"][d],
                system.assembled_kg[d] - system.mobilized_kg[d]
            )
        })
        .collect();
    if !restrained.is_empty() {
        diagnostics.push(diagnostic(
            Severity::Information,
            "mass_on_restrained_dofs",
            format!(
                "Massa em graus restringidos, que não participa dos modos ({}).",
                restrained.join("; ")
            ),
        ));
    }
    for p in &report.participation {
        let name = format!("{:?}", p.direction);
        match p.ratio {
            None => diagnostics.push(diagnostic(Severity::Warning, "participation_direction_without_mass", format!("Direção {name}: nenhuma massa mobilizada; o critério de participação não pode ser atendido."))),
            Some(ratio) if !p.met => diagnostics.push(diagnostic(Severity::Warning, "modal_truncation", format!("Direção {name}: os {returned} modos mobilizam {:.2} % da massa, abaixo do critério registrado de {:.2} % ({}). Peça mais modos antes de usar a base modal.", 100.0 * ratio, 100.0 * settings.participation.minimum_ratio, settings.participation.origin.source))),
            _ => {}
        }
    }
    let mass_nodes = {
        let owner = system.node_of_free();
        let diagonal = system.mff.diagonal();
        let mut nodes: Vec<usize> = (0..system.free)
            .filter(|e| diagonal[*e] > 0.0)
            .map(|e| owner[e])
            .collect();
        nodes.sort_unstable();
        nodes.dedup();
        nodes.len()
    };
    if mass_nodes > 1 {
        for mode in &report.modes {
            if mode.dominant_share >= LOCAL_MODE_SHARE {
                diagnostics.push(Diagnostic {
                    node: Some(mode.dominant_node.clone()),
                    ..diagnostic(Severity::Warning, "local_mode", format!("Modo {} ({:.6e} Hz): {:.1} % da energia cinética no nó '{}'. Confira massa concentrada isolada, rigidez espúria ou ligação ausente; o modo pode não ser físico.", mode.index, mode.frequency_hz, 100.0 * mode.dominant_share, mode.dominant_node))
                });
            }
        }
    }
}

/// Declared and recomputed residuals agree: the shape crosses the wire and
/// the node frames, so the floor is a thousandth of the residual tolerance.
fn residual_close(declared: f64, recomputed: f64) -> bool {
    declared.is_finite()
        && (declared - recomputed).abs() <= (1.0e-3 * RESIDUAL_TOLERANCE).max(1.0e-2 * recomputed)
}

/// Why the client check stopped.
#[derive(Clone, Debug, PartialEq)]
pub enum RecheckFailure {
    /// The answer does not agree with the input.
    Mismatch(String),
    Cancelled,
    Timeout,
    /// The recheck would need more memory than the input allows.
    Memory(String),
}

impl std::fmt::Display for RecheckFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Mismatch(m) => f.write_str(m),
            Self::Cancelled => f.write_str("reconferência modal cancelada"),
            Self::Timeout => f.write_str("reconferência modal acima do prazo"),
            Self::Memory(m) => f.write_str(m),
        }
    }
}

impl From<String> for RecheckFailure {
    fn from(value: String) -> Self {
        Self::Mismatch(value)
    }
}

impl From<&str> for RecheckFailure {
    fn from(value: &str) -> Self {
        Self::Mismatch(value.into())
    }
}

/// [`recheck_bounded`] without cancellation or deadline (tests and tools);
/// the memory budget of the input still applies.
pub fn recheck(input: &AnalysisInput, result: &AnalysisResult) -> Result<(), String> {
    recheck_bounded(input, result, &AtomicBool::new(false), None).map_err(|e| e.to_string())
}

/// Client check with the caller's cancellation and deadline: a watcher
/// thread raises a local stop flag that the assembly and the Sturm
/// factorization read; the working memory is checked against the input's
/// budget before the shapes and the factorization are allocated.
pub fn recheck_bounded(
    input: &AnalysisInput,
    result: &AnalysisResult,
    cancel: &AtomicBool,
    deadline: Option<std::time::Instant>,
) -> Result<(), RecheckFailure> {
    // An interruption already due is reported before any work, so the
    // answer never depends on how fast the watcher thread starts.
    if cancel.load(Ordering::Acquire) {
        return Err(RecheckFailure::Cancelled);
    }
    if deadline.is_some_and(|d| std::time::Instant::now() >= d) {
        return Err(RecheckFailure::Timeout);
    }
    let stop = AtomicBool::new(false);
    let done = AtomicBool::new(false);
    let outcome = std::thread::scope(|scope| {
        scope.spawn(|| {
            while !done.load(Ordering::Acquire) {
                if cancel.load(Ordering::Acquire)
                    || deadline.is_some_and(|d| std::time::Instant::now() >= d)
                {
                    stop.store(true, Ordering::Release);
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        });
        let outcome = recheck_inner(input, result, &stop);
        done.store(true, Ordering::Release);
        outcome
    });
    match outcome {
        Err(RecheckFailure::Mismatch(_)) | Ok(()) if stop.load(Ordering::Acquire) => {
            if cancel.load(Ordering::Acquire) {
                Err(RecheckFailure::Cancelled)
            } else {
                Err(RecheckFailure::Timeout)
            }
        }
        other => other,
    }
}

/// Client check of a modal answer, from the input and the returned report
/// only (PRU-028): the ledger and the assembly are recomputed, and every
/// mode is checked by its residual, Rayleigh quotient, M-orthonormality,
/// participation and by a Sturm count.
fn recheck_inner(
    input: &AnalysisInput,
    result: &AnalysisResult,
    stop: &AtomicBool,
) -> Result<(), RecheckFailure> {
    let settings = input.settings.modal.as_ref();
    let Some(report) = result.modal.as_ref() else {
        return match settings {
            Some(_) => Err("análise modal pedida sem relatório".into()),
            None => Ok(()),
        };
    };
    let Some(settings) = settings else {
        return Err("relatório modal sem pedido".into());
    };
    if report.method != METHOD
        || report.mass_matrix != settings.mass_matrix
        || report.segments_per_member != settings.segments_per_member
        || report.requested_modes != settings.modes
        || report.gravity_m_per_s2 != STANDARD_GRAVITY_M_PER_S2
        || report.tolerances != ModalTolerances::current()
        || report.domain != domain(settings)
    {
        return Err("método, massa, tolerâncias ou domínio do relatório modal".into());
    }
    if result.status != AnalysisStatus::Solved {
        return if report.state == ModalState::Converged
            || report.mass.is_some()
            || report.sturm.is_some()
            || !report.participation.is_empty()
            || !report.modes.is_empty()
            || report.participation_criterion_met
        {
            Err("relatório modal bloqueado com valores".into())
        } else {
            Ok(())
        };
    }
    if report.state != ModalState::Converged {
        return Err("análise resolvida sem modos convergidos".into());
    }
    let system = crate::analysis::modal_system_with_cancel(input, stop)?;
    // Shapes of every returned mode and the Sturm factorization, before
    // anything of that size is allocated.
    let budget = input.settings.max_memory_bytes;
    let needed = working_memory(&system, report.modes.len().max(1));
    if needed > budget {
        return Err(RecheckFailure::Memory(format!(
            "a reconferência modal exigiria cerca de {needed} bytes, acima do limite de {budget} bytes"
        )));
    }
    // Mass ledger from the input, and the assembly against it.
    let ledger = report.mass.as_ref().ok_or("razão de massas ausente")?;
    let sources = mass::ledger(input, settings);
    let total = mass::ledger_total(&sources);
    let scale = total.iter().fold(0.0_f64, |m, v| m.max(*v));
    let same_source = |a: &MassSourceReport, b: &MassSourceReport| {
        a.id == b.id
            && a.kind == b.kind
            && a.target == b.target
            && a.source == b.source
            && a.justification == b.justification
            && (0..3).all(|k| {
                mass_close(a.mass_kg[k], b.mass_kg[k], scale)
                    && mass_close(
                        a.rotational_kg_m2[k],
                        b.rotational_kg_m2[k],
                        b.rotational_kg_m2[k].abs().max(1.0),
                    )
            })
    };
    if ledger.sources.len() != sources.len()
        || ledger
            .sources
            .iter()
            .zip(&sources)
            .any(|(a, b)| !same_source(a, b))
        || (0..3).any(|d| {
            !mass_close(ledger.total_kg[d], total[d], scale)
                || !mass_close(system.assembled_kg[d], total[d], scale)
                || !mass_close(ledger.assembled_kg[d], system.assembled_kg[d], scale)
                || !mass_close(ledger.mobilized_kg[d], system.mobilized_kg[d], scale)
        })
        || ledger.massless_free_equations != system.massless_free
        || ledger.free_equations != system.free
    {
        return Err("massas declaradas diferentes das fontes ou da montagem".into());
    }
    // Modes: shapes back to the free equations, then every property.
    let modes = &report.modes;
    let with_mass = system.free - system.massless_free;
    let wanted = (settings.modes as usize).min(with_mass);
    if modes.len() < wanted || modes.is_empty() {
        return Err(format!("{} modos devolvidos para {wanted} esperados", modes.len()).into());
    }
    let mut pairs = Vec::with_capacity(modes.len());
    for (k, mode) in modes.iter().enumerate() {
        let lambda = mode.eigenvalue_rad2_per_s2;
        if mode.index as usize != k + 1 || !(lambda.is_finite() && lambda > 0.0) {
            return Err(format!("modo {}: numeração ou autovalor inválido", k + 1).into());
        }
        let phi = system
            .vector(&mode.shape)
            .map_err(|e| format!("modo {}: {e}", k + 1))?;
        let kphi = system.kff.multiply(&phi);
        let mphi = system.mff.multiply(&phi);
        let rayleigh = dot(&phi, &kphi) / dot(&phi, &mphi);
        // NaN compares false: a non-finite quotient is refused too.
        let rayleigh_close = (rayleigh - lambda).abs() <= RAYLEIGH_TOLERANCE * lambda;
        if !rayleigh_close {
            return Err(format!(
                "modo {}: ω² declarado {lambda:e} difere do quociente de Rayleigh {rayleigh:e}",
                k + 1
            )
            .into());
        }
        let residual = relative_residual(&system, &phi, lambda);
        if !(residual <= RESIDUAL_TOLERANCE && mode.relative_residual <= RESIDUAL_TOLERANCE) {
            return Err(format!(
                "modo {}: resíduo {residual:e} acima de {RESIDUAL_TOLERANCE:e}",
                k + 1
            )
            .into());
        }
        pairs.push((lambda, phi));
    }
    if pairs.windows(2).any(|w| w[1].0 < w[0].0) {
        return Err("autovalores fora de ordem".into());
    }
    if modes.len() > wanted {
        // Only to complete a cluster.
        let anchor = pairs[wanted - 1].0;
        if pairs[wanted..]
            .iter()
            .any(|(l, _)| *l > anchor * (1.0 + CLUSTER_TOLERANCE) * (1.0 + CLUSTER_TOLERANCE))
        {
            return Err("modos além do pedido sem autovalor múltiplo".into());
        }
    }
    let worst = orthogonality_error(&system, &pairs);
    if worst > ORTHOGONALITY_TOLERANCE {
        return Err(format!("ortonormalidade em M com erro {worst:e}").into());
    }
    // Derived quantities recomputed and compared exactly (same arithmetic).
    let expected = describe_modes(&system, &pairs);
    for (a, b) in modes.iter().zip(&expected) {
        let close = |x: f64, y: f64| (x - y).abs() <= 1.0e-9 * x.abs().max(y.abs()).max(1.0e-300);
        let close3 = |x: &[f64; 3], y: &[f64; 3], s: f64| {
            x.iter()
                .zip(y)
                .all(|(p, q)| (p - q).abs() <= 1.0e-9 * s.max(1.0e-300))
        };
        let mob = system.mobilized_kg.iter().fold(0.0_f64, |m, v| m.max(*v));
        if !close(a.angular_frequency_rad_per_s, b.angular_frequency_rad_per_s)
            || !close(a.frequency_hz, b.frequency_hz)
            || !close(a.period_s, b.period_s)
            || a.multiplicity != b.multiplicity
            || a.normalization != b.normalization
            || a.units != b.units
            || !close3(&a.participation_factor, &b.participation_factor, mob.sqrt())
            || !close3(&a.effective_mass_kg, &b.effective_mass_kg, mob)
            || !close3(&a.effective_mass_ratio, &b.effective_mass_ratio, 1.0)
            || !close3(&a.cumulative_ratio, &b.cumulative_ratio, 1.0)
            || a.dominant_node != b.dominant_node
            || (a.dominant_share - b.dominant_share).abs() > 1.0e-9
            || !residual_close(a.relative_residual, b.relative_residual)
        {
            return Err(format!(
                "modo {}: frequência, multiplicidade ou participação recalculada não confere",
                a.index
            )
            .into());
        }
    }
    for d in 0..3 {
        let sum: f64 = expected.iter().map(|m| m.effective_mass_kg[d]).sum();
        if sum > system.mobilized_kg[d] * (1.0 + 1.0e-9) + 1.0e-300 {
            return Err("massa efetiva acima da massa mobilizada".into());
        }
    }
    let table = participation(&system, &settings.participation, &expected);
    if table.len() != report.participation.len()
        || table.iter().zip(&report.participation).any(|(a, b)| {
            a.direction != b.direction
                || a.met != b.met
                || a.minimum_ratio != b.minimum_ratio
                || !mass_close(
                    a.mobilized_mass_kg,
                    b.mobilized_mass_kg,
                    a.mobilized_mass_kg,
                )
                || !mass_close(
                    a.cumulative_effective_mass_kg,
                    b.cumulative_effective_mass_kg,
                    a.mobilized_mass_kg,
                )
                || match (a.ratio, b.ratio) {
                    (Some(x), Some(y)) => (x - y).abs() > 1.0e-9,
                    (None, None) => false,
                    _ => true,
                }
        })
        || report.participation_criterion_met != table.iter().all(|p| p.met)
    {
        return Err("tabela de participação não confere".into());
    }
    // No mode below the last one was omitted.
    let last = pairs.last().map_or(0.0, |(l, _)| *l);
    let (shift, count) = sturm_count(&system, sturm_shift(last), stop)
        .ok_or("contagem de Sturm indeterminada ou interrompida")?;
    if count != pairs.len() {
        return Err(format!(
            "contagem de Sturm {count} abaixo de {shift:e} rad²/s² para {} modos devolvidos: modo omitido",
            pairs.len()
        ).into());
    }
    let sturm = report
        .sturm
        .as_ref()
        .ok_or("conferência de Sturm ausente")?;
    if !sturm.passed
        || sturm.modes_returned != pairs.len()
        || sturm.negative_pivots != pairs.len()
        || !(sturm.shift_rad2_per_s2.is_finite()
            && (sturm.shift_rad2_per_s2 - shift).abs() <= 1.0e-12 * shift.abs())
    {
        return Err("conferência de Sturm declarada não confere".into());
    }
    Ok(())
}
