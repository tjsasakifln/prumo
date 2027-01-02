//! Incremental-iterative Newton-Raphson loop of the physically nonlinear
//! analysis (PRU-027) and the convergence primitives shared with the
//! geometric procedure (PRU-026): one definition of each criterion, of the
//! residual scale and of the stability (Sturm) count at the converged state.

use super::contract::{MAX_DISPLACEMENT_TOLERANCE, MAX_ENERGY_TOLERANCE, MAX_FORCE_TOLERANCE};
use super::material::*;
use crate::constitutive::{LawState, UniaxialLaw};
use crate::contract::*;
use crate::sparse::SymmetricTriplets;
use crate::sparse::{self, FactorOutcome};
use nalgebra::Matrix3;
use std::sync::atomic::{AtomicBool, Ordering};

// ------------------------------------------------- common contract (026/027) ---

/// Convergence criteria of the physically nonlinear analysis, with the same
/// definitions as the geometric one (PRU-026): all three at once, after at
/// least one correction of the increment.
pub const CRITERIA: &str = "Convergência quando, ao mesmo tempo e depois de pelo menos uma correção do incremento: ‖R‖∞/escala ≤ force_tolerance (escala: maior valor entre carga externa, forças internas dos graus ativos e maior carga já aplicada no caminho); ‖δu‖∞/max(‖u‖∞, ‖u no início do passo‖∞) ≤ displacement_tolerance (o máximo só difere do ‖u‖∞ da PRU-026 numa descarga; rotações multiplicadas pelo maior comprimento de subelemento, para que translações e rotações tenham a mesma unidade); |δuᵀ R| / |δu₁ᵀ R₀| ≤ energy_tolerance (igual a 1 na primeira correção). Tetos: força 1e-6, deslocamento e energia 1e-3; valores acima são recusados, não truncados. Estabilidade: contagem de pivôs negativos (Sturm) da tangente fatorada no estado convergido; sob controle de carga, um pivô negativo é instabilidade e nada é aceito; sob controle de deslocamento, a contagem é feita com o grau controlado restringido.";

/// Refusal messages of convergence tolerances outside (0, cap]. The same caps
/// as the geometric procedure; a looser value is refused, never clipped.
pub fn tolerance_errors(force: f64, displacement: f64, energy: f64) -> Vec<String> {
    let mut out = Vec::new();
    for (name, value, cap) in [
        ("force_tolerance", force, MAX_FORCE_TOLERANCE),
        (
            "displacement_tolerance",
            displacement,
            MAX_DISPLACEMENT_TOLERANCE,
        ),
        ("energy_tolerance", energy, MAX_ENERGY_TOLERANCE),
    ] {
        if !(value.is_finite() && value > 0.0 && value <= cap) {
            out.push(format!(
                "{name} = {value:e} fora de (0, {cap:e}]: tolerâncias acima do teto comum da análise não linear são recusadas."
            ));
        }
    }
    out
}

/// Largest absolute value; NaN if any entry is not finite (`f64::max` would
/// silently drop a NaN and let a broken state pass a tolerance).
pub(crate) fn norm_inf(v: &[f64]) -> f64 {
    v.iter().fold(0.0_f64, |m, x| {
        if x.is_finite() && m.is_finite() {
            m.max(x.abs())
        } else {
            f64::NAN
        }
    })
}

/// Relative change of a displacement vector (6 degrees per node), with the
/// rotations multiplied by a characteristic length so that translations and
/// rotations share one unit (m) and a vanishing family (rotations of a column
/// under pure compression, for instance) does not stall the criterion on
/// round-off.
pub(crate) fn displacement_change(delta: &[f64], total: &[f64], length: f64) -> f64 {
    let measure = |v: &[f64]| {
        let scaled: Vec<f64> = v
            .iter()
            .enumerate()
            .map(|(i, x)| if i % 6 < 3 { *x } else { length * x })
            .collect();
        norm_inf(&scaled)
    };
    ratio(measure(delta), measure(total))
}

pub(crate) fn ratio(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if b > 0.0 {
        a / b
    } else if a == 0.0 {
        0.0
    } else {
        f64::INFINITY
    }
}

/// Work ratio of a correction: 1 at the first one (the reference), then the
/// work over the reference.
pub(crate) fn energy_ratio(iteration: u32, work: f64, reference: f64) -> f64 {
    if iteration <= 1 && reference > 0.0 {
        1.0
    } else {
        ratio(work, reference)
    }
}

// ---------------------------------------------------------------- solution ---

pub(crate) struct StepOutcome {
    pub(crate) u: Vec<f64>,
    pub(crate) lambda: f64,
    pub(crate) eval: Evaluation,
    pub(crate) iterations: u32,
    pub(crate) residual_ratio: f64,
    pub(crate) displacement_ratio: f64,
    pub(crate) energy_ratio: f64,
    pub(crate) negative_pivots: usize,
}

pub(crate) struct StepFailure {
    pub(crate) reason: &'static str,
    pub(crate) message: String,
    pub(crate) iterations: u32,
    pub(crate) residual_ratio: Option<f64>,
    pub(crate) mode: Vec<ModeComponent>,
}

pub(crate) enum Control<'a> {
    Load {
        start: &'a [f64],
        target: &'a [f64],
        fraction: f64,
    },
    Displacement {
        base: &'a [f64],
        pattern: &'a [f64],
        equation: usize,
        value: f64,
        lambda: f64,
    },
}

/// Longest sub-element: the length that turns rotations into translations in
/// the displacement criterion (as in PRU-026).
pub(crate) fn characteristic_length(model: &Model) -> f64 {
    model
        .fiber
        .iter()
        .map(|e| e.length)
        .chain(model.linear.iter().map(|e| e.bar.bar.length))
        .fold(0.0_f64, f64::max)
        .max(f64::MIN_POSITIVE)
}

/// Failure reason of an increment that crossed a limit point (review N5).
pub const LIMIT_POINT_CROSSED: &str = "limit_point_crossed";
/// Initial uniform samples of the straight increment checked for negative
/// second-order work; intervals where the number of fibers (or springs) on
/// a descending branch, or fully released, changes are bisected down to
/// [`LIMIT_POINT_DEPTH`] levels (2⁻¹⁶ of the increment), within
/// [`LIMIT_POINT_EVALUATIONS`] evaluations. Only a descending branch makes
/// Δuᵀ·K·Δu negative; between such changes the branches are fixed.
pub const LIMIT_POINT_SAMPLES: u32 = 8;
pub const LIMIT_POINT_DEPTH: u32 = 16;
pub const LIMIT_POINT_EVALUATIONS: usize = 4096;

/// Only laws with a descending branch (concrete in tension) can create a
/// limit point followed by a stable branch in this analysis: the bilinear
/// hardening is never negative and the polyline is strictly increasing.
pub(crate) fn has_softening(laws: &[UniaxialLaw]) -> bool {
    laws.iter().any(|l| {
        matches!(l.model, crate::constitutive::LawModel::Concrete { tensile_strength_pa, .. } if tensile_strength_pa > 0.0)
    })
}

/// Second-order work along the straight increment from the committed state
/// (review N5): g(t) = Δuᵀ·f_int(u₀ + t·Δu), laws evaluated by return mapping
/// from the committed state as in the step itself. `Some(true)` when g
/// decreases on some sub-interval (Δuᵀ·Δf < 0: a limit point was passed),
/// `Some(false)` when no decrease was found, `None` when the evaluation
/// budget ran out before a decision (treated as an indication).
pub(crate) fn negative_second_order_work(
    model: &Model,
    laws: &[UniaxialLaw],
    committed: &State,
    u_start: &[f64],
    u_end: &[f64],
) -> Option<bool> {
    let du: Vec<f64> = u_end.iter().zip(u_start).map(|(b, a)| b - a).collect();
    let evaluations = std::cell::Cell::new(0usize);
    let at = |t: f64| {
        evaluations.set(evaluations.get() + 1);
        let u: Vec<f64> = u_start.iter().zip(&du).map(|(a, d)| a + t * d).collect();
        let e = evaluate(model, laws, committed, &u, false, false);
        let g = du.iter().zip(&e.internal).map(|(d, f)| d * f).sum::<f64>();
        (g, e.branches)
    };
    type Sample = (f64, (usize, usize));
    let mut pending: Vec<(f64, Sample, f64, Sample, u32)> = Vec::new();
    let mut previous = (0.0, at(0.0));
    let mut scale = previous.1.0.abs();
    for k in 1..=LIMIT_POINT_SAMPLES {
        let t = f64::from(k) / f64::from(LIMIT_POINT_SAMPLES);
        let here = at(t);
        scale = scale.max(here.0.abs());
        pending.push((previous.0, previous.1, t, here, 0));
        previous = (t, here);
    }
    while let Some((a, ga, b, gb, depth)) = pending.pop() {
        if gb.0 - ga.0 < -1.0e-9 * scale {
            return Some(true);
        }
        if ga.1 != gb.1 && depth < LIMIT_POINT_DEPTH {
            if evaluations.get() >= LIMIT_POINT_EVALUATIONS {
                return None;
            }
            let m = 0.5 * (a + b);
            let gm = at(m);
            scale = scale.max(gm.0.abs());
            pending.push((a, ga, m, gm, depth + 1));
            pending.push((m, gm, b, gb, depth + 1));
        }
    }
    Some(false)
}

/// Negative pivots of the tangent at a converged state (Sturm count). Under
/// displacement control the controlled degree is restrained (its row and
/// column replaced by the identity), so a descending branch traced by the
/// control is stable and a bifurcation of the restrained system is not. A
/// zero pivot (critical state) is reported as `singular_tangent`.
pub(crate) fn sturm_count(
    eval: &mut Evaluation,
    control: &Control<'_>,
    order: &[usize],
    pivot_tolerance: f64,
    cancel: &AtomicBool,
) -> Result<usize, &'static str> {
    let Some(tangent) = eval.tangent.take() else {
        return Err("internal");
    };
    let restrained = match control {
        Control::Load { .. } => tangent,
        Control::Displacement { equation, .. } => {
            let mut k = SymmetricTriplets::new(tangent.size());
            for (row, col, value) in tangent.entries() {
                if row != *equation && col != *equation {
                    k.add_upper(row, col, value);
                }
            }
            k.add_upper(*equation, *equation, 1.0);
            k
        }
    };
    match sparse::factor_indefinite(&restrained, order.to_vec(), pivot_tolerance, 1, cancel) {
        FactorOutcome::Factored(f) => Ok(f.negative_pivots),
        FactorOutcome::Cancelled => Err("cancelled"),
        FactorOutcome::Singular(_) => Err("singular_tangent"),
    }
}

pub(crate) fn mode_components(model: &Model, mode: &[f64]) -> Vec<ModeComponent> {
    let mut components: Vec<ModeComponent> = Vec::new();
    for (i, slots) in model.slots.iter().enumerate() {
        for (d, slot) in slots.iter().enumerate() {
            if let Slot::Free(r) = slot
                && mode[*r].abs() > 1.0e-6
            {
                components.push(ModeComponent {
                    node: model.labels[i].clone(),
                    dof: DOF_LABELS[d].into(),
                    value: mode[*r],
                });
            }
        }
    }
    components.sort_by(|a, b| b.value.abs().total_cmp(&a.value.abs()));
    components.truncate(MAX_MODE_COMPONENTS);
    components
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn solve_step(
    model: &Model,
    laws: &[UniaxialLaw],
    controls: &NonlinearControls,
    committed: &State,
    u_start: &[f64],
    control: &Control<'_>,
    peak: f64,
    order: &[usize],
    pivot_tolerance: f64,
    cancel: &AtomicBool,
) -> Result<StepOutcome, StepFailure> {
    let mut u = u_start.to_vec();
    let mut lambda = match control {
        Control::Load { .. } => 0.0,
        Control::Displacement { lambda, .. } => *lambda,
    };
    let external = |lambda: f64| -> Vec<f64> {
        match control {
            Control::Load {
                start,
                target,
                fraction,
            } => start
                .iter()
                .zip(target.iter())
                .map(|(a, b)| a + fraction * (b - a))
                .collect(),
            Control::Displacement { base, pattern, .. } => base
                .iter()
                .zip(pattern.iter())
                .map(|(a, p)| a + lambda * p)
                .collect(),
        }
    };
    let mut eval = evaluate(model, laws, committed, &u, true, false);
    let mut f_ext = external(lambda);
    let (mut r, first_ratio) = residual(model, &f_ext, &eval.internal, peak);
    let mut ratio = first_ratio;
    let mut first_energy: Option<f64> = None;
    let length = characteristic_length(model);
    let fail = |reason, message, iterations, ratio: Option<f64>, mode| StepFailure {
        reason,
        message,
        iterations,
        residual_ratio: ratio,
        mode,
    };
    // Negative pivots of the tangent at the start of the increment (Sturm
    // count), compared with the converged state (review N5).
    let mut start_pivots = 0;
    for iteration in 1..=controls.max_iterations {
        if cancel.load(Ordering::Acquire) {
            return Err(fail(
                "cancelled",
                "Cálculo cancelado.".into(),
                iteration,
                Some(ratio),
                Vec::new(),
            ));
        }
        let Some(tangent) = eval.tangent.take() else {
            return Err(fail(
                "internal",
                "Tangente ausente.".into(),
                iteration,
                None,
                Vec::new(),
            ));
        };
        let factor = match sparse::factor_indefinite(
            &tangent,
            order.to_vec(),
            pivot_tolerance,
            1,
            cancel,
        ) {
            FactorOutcome::Factored(f) => f,
            FactorOutcome::Cancelled => {
                return Err(fail(
                    "cancelled",
                    "Cálculo cancelado.".into(),
                    iteration,
                    Some(ratio),
                    Vec::new(),
                ));
            }
            FactorOutcome::Singular(zeros) => {
                let mode = zeros
                    .first()
                    .map(|z| mode_components(model, &z.mode))
                    .unwrap_or_default();
                return Err(fail("singular_tangent", "Matriz tangente singular: mecanismo, rótula plástica completa, tirante frouxo ou apoio que levantou sem outra rigidez. Nenhuma rigidez é acrescentada.".into(), iteration, Some(ratio), mode));
            }
        };
        if iteration == 1 {
            start_pivots = factor.negative_pivots;
        }
        let mut delta = factor.solve(&r);
        // Out-of-balance force of the iteration: R plus the load increment of
        // the bordered system (the energy criterion uses it).
        let mut effective = r.clone();
        if let Control::Displacement {
            pattern,
            equation,
            value,
            ..
        } = control
        {
            let p = free_part(model, pattern);
            let du_p = factor.solve(&p);
            let current = free_part(model, &u)[*equation];
            let needed = value - current;
            if du_p[*equation].abs() <= f64::MIN_POSITIVE || !du_p[*equation].is_finite() {
                return Err(fail("control_lost", "O padrão de carga não move o grau controlado: o controle de deslocamento não tem solução.".into(), iteration, Some(ratio), Vec::new()));
            }
            let dl = (needed - delta[*equation]) / du_p[*equation];
            for (d, q) in delta.iter_mut().zip(&du_p) {
                *d += dl * q;
            }
            for (e, q) in effective.iter_mut().zip(&p) {
                *e += dl * q;
            }
            lambda += dl;
        }
        if delta.iter().any(|v| !v.is_finite()) {
            return Err(fail(
                "diverged",
                "Incremento não finito.".into(),
                iteration,
                Some(ratio),
                Vec::new(),
            ));
        }
        let energy = delta
            .iter()
            .zip(&effective)
            .map(|(a, b)| a * b)
            .sum::<f64>()
            .abs();
        let first = *first_energy.get_or_insert(energy);
        let delta_all = expand(model, &delta);
        for (ui, di) in u.iter_mut().zip(&delta_all) {
            *ui += di;
        }
        eval = evaluate(model, laws, committed, &u, true, false);
        f_ext = external(lambda);
        let (next_r, next_ratio) = residual(model, &f_ext, &eval.internal, peak);
        r = next_r;
        ratio = next_ratio;
        // Common criteria (PRU-026): rotations times the characteristic
        // length, change over the total displacement (the larger of the current
        // and of the start of the step, so that a stage unloading to zero
        // keeps a finite measure); work ratio 1 at the
        // first correction. At least one correction is always made.
        let displacement_ratio = displacement_change(&delta_all, &u, length)
            .min(displacement_change(&delta_all, u_start, length));
        let energy_ratio = energy_ratio(iteration, energy, first);
        if !ratio.is_finite()
            || ratio > controls.divergence_ratio * first_ratio.max(controls.force_tolerance)
        {
            return Err(fail(
                "diverged",
                format!(
                    "O resíduo cresceu para {ratio:.3e} (inicial {first_ratio:.3e}): divergência."
                ),
                iteration,
                Some(ratio),
                Vec::new(),
            ));
        }
        if ratio <= controls.force_tolerance
            && displacement_ratio <= controls.displacement_tolerance
            && energy_ratio <= controls.energy_tolerance
        {
            // Stability at the converged state: Sturm count of the tangent
            // factored there (never the one of the previous iteration).
            let negative_pivots = sturm_count(&mut eval, control, order, pivot_tolerance, cancel)
                .map_err(|reason| {
                fail(
                    reason,
                    "Tangente do estado convergido singular ou cálculo cancelado.".into(),
                    iteration,
                    Some(ratio),
                    Vec::new(),
                )
            })?;
            // Review N5: under load control an increment may jump over a
            // limit point (softening) and converge on a later stable branch.
            // Indicators: a different Sturm count at the start and at the
            // end of the increment, or negative second-order work
            // Δuᵀ·(f(t₊) − f(t)) along the straight increment from the
            // committed state. The step is then refused (bisection, then
            // `unstable`), never accepted.
            if matches!(control, Control::Load { .. })
                && (start_pivots != negative_pivots
                    || (has_softening(laws)
                        && negative_second_order_work(model, laws, committed, u_start, &u)
                            != Some(false)))
            {
                return Err(fail(
                    LIMIT_POINT_CROSSED,
                    format!(
                        "O incremento atravessou um ponto limite sob controle de carga (pivôs negativos no início {start_pivots}, no fim {negative_pivots}; trabalho de segunda ordem negativo ou não excluído ao longo do incremento). O ramo alcançado não é aceito; use controle de deslocamento."
                    ),
                    iteration,
                    Some(ratio),
                    Vec::new(),
                ));
            }
            return Ok(StepOutcome {
                u,
                lambda,
                eval,
                iterations: iteration,
                residual_ratio: ratio,
                displacement_ratio,
                energy_ratio,
                negative_pivots,
            });
        }
    }
    Err(fail(
        "max_iterations",
        format!(
            "Sem convergência em {} iterações (resíduo {ratio:.3e}).",
            controls.max_iterations
        ),
        controls.max_iterations,
        Some(ratio),
        Vec::new(),
    ))
}

pub(crate) struct PathRun {
    pub(crate) report: PathReport,
    pub(crate) cases: Vec<StageEnd>,
    pub(crate) diagnostics: Vec<Diagnostic>,
}

pub(crate) fn initial_order(model: &Model, laws: &[UniaxialLaw]) -> Vec<usize> {
    let virgin = State {
        points: vec![LawState::default(); model.state_points],
        springs: vec![LawState::default(); model.springs.len()],
    };
    let eval = evaluate(
        model,
        laws,
        &virgin,
        &vec![0.0; 6 * model.positions.len()],
        true,
        false,
    );
    eval.tangent
        .map(|t| sparse::reverse_cuthill_mckee(&t))
        .unwrap_or_default()
}

#[allow(clippy::too_many_lines)]
pub(crate) fn run_path(
    input: &AnalysisInput,
    nl: &PhysicalModel,
    model: &Model,
    path: &LoadPath,
    order: &[usize],
    tolerance: f64,
    cancel: &AtomicBool,
) -> PathRun {
    let controls = &nl.controls;
    let laws = &nl.laws;
    let mut committed = State {
        points: vec![LawState::default(); model.state_points],
        springs: vec![LawState::default(); model.springs.len()],
    };
    let mut u = vec![0.0; 6 * model.positions.len()];
    let mut f_now = vec![0.0; 6 * model.positions.len()];
    let mut peak = 0.0_f64;
    let mut report = PathReport {
        id: path.id.clone(),
        status: PathStatus::Converged,
        path_dependent: false,
        load_reversal: false,
        stages: Vec::new(),
        steps: Vec::new(),
        failure: None,
    };
    let mut cases = Vec::new();
    let mut diagnostics = Vec::new();
    let mut steps = 0_u32;
    let mut previous_direction: Option<Vec<f64>> = None;
    let history_dependent = laws.iter().any(|l| l.model.path_dependent());
    'stages: for (si, stage) in path.stages.iter().enumerate() {
        let pattern = load_vector(model, input, &stage.loads);
        let (target_load, control_eq, control_target) = match &stage.control {
            StageControl::Load => (pattern.clone(), None, 0.0),
            StageControl::Displacement { node, dof, target } => {
                let n = model.node_index[node];
                // Displacement control in global axes on a node whose frame is the identity.
                let Slot::Free(eq) = model.slots[n][*dof] else {
                    report.status = PathStatus::NotConverged;
                    report.failure = Some(PathFailure {
                        stage: si,
                        fraction: 0.0,
                        reason: "control_dof_not_free".into(),
                        message: format!(
                            "O grau {} do nó '{node}' não é livre e ativo; não pode ser controlado.",
                            DOF_LABELS[*dof]
                        ),
                        iterations: 0,
                        residual_ratio: None,
                        bisection_level: 0,
                    });
                    break 'stages;
                };
                if model.frames[n] != Matrix3::identity() {
                    report.status = PathStatus::NotConverged;
                    report.failure = Some(PathFailure {
                        stage: si,
                        fraction: 0.0,
                        reason: "control_dof_rotated".into(),
                        message: format!(
                            "O nó '{node}' tem apoio em eixos girados; o controle de deslocamento usa eixos globais."
                        ),
                        iterations: 0,
                        residual_ratio: None,
                        bisection_level: 0,
                    });
                    break 'stages;
                }
                (Vec::new(), Some(eq), *target)
            }
        };
        let start_load = f_now.clone();
        let start_u = free_part(model, &u);
        let start_value = control_eq.map_or(0.0, |eq| start_u[eq]);
        // Load reversal: the stage drives the load (or the controlled
        // displacement) against the direction of the previous stage.
        let direction: Vec<f64> = match control_eq {
            None => target_load
                .iter()
                .zip(&start_load)
                .map(|(t, s)| t - s)
                .collect(),
            Some(_) => pattern
                .iter()
                .map(|p| p * (control_target - start_value).signum())
                .collect(),
        };
        if let Some(previous) = &previous_direction {
            let dot: f64 = previous.iter().zip(&direction).map(|(a, b)| a * b).sum();
            report.load_reversal |= dot < 0.0;
        }
        previous_direction = Some(direction);
        let mut fraction = 0.0_f64;
        let mut lambda = 0.0_f64;
        let mut stage_end = None;
        let mut size = 1.0 / f64::from(stage.increments);
        let mut level = 0_u32;
        while fraction < 1.0 {
            // Snap to the grid j/increments (and to 1) so that rounding never
            // leaves a step of the size of the arithmetic noise.
            let grid = f64::from(stage.increments);
            let mut next = fraction + size;
            let nearest = (next * grid).round() / grid;
            if (next - nearest).abs() <= 1.0e-9 / grid {
                next = nearest;
            }
            if next >= 1.0 - 1.0e-9 / grid {
                next = 1.0;
            }
            if steps >= controls.max_steps {
                report.status = PathStatus::LimitExceeded;
                report.failure = Some(PathFailure {
                    stage: si,
                    fraction,
                    reason: "max_steps".into(),
                    message: format!("Limite de {} passos atingido.", controls.max_steps),
                    iterations: 0,
                    residual_ratio: None,
                    bisection_level: level,
                });
                break 'stages;
            }
            let control = match control_eq {
                None => Control::Load {
                    start: &start_load,
                    target: &target_load,
                    fraction: next,
                },
                Some(eq) => Control::Displacement {
                    base: &start_load,
                    pattern: &pattern,
                    equation: eq,
                    value: start_value + next * (control_target - start_value),
                    lambda,
                },
            };
            let peak_step = match control_eq {
                None => {
                    let f: Vec<f64> = start_load
                        .iter()
                        .zip(&target_load)
                        .map(|(a, b)| a + next * (b - a))
                        .collect();
                    peak.max(active_norm(model, &f))
                }
                Some(_) => peak,
            };
            match solve_step(
                model,
                laws,
                controls,
                &committed,
                &u,
                &control,
                peak_step,
                order,
                input.settings.pivot_tolerance,
                cancel,
            ) {
                Ok(outcome) => {
                    steps += 1;
                    u = outcome.u;
                    lambda = outcome.lambda;
                    f_now = match control_eq {
                        None => start_load
                            .iter()
                            .zip(&target_load)
                            .map(|(a, b)| a + next * (b - a))
                            .collect(),
                        Some(_) => start_load
                            .iter()
                            .zip(&pattern)
                            .map(|(a, p)| a + lambda * p)
                            .collect(),
                    };
                    peak = peak.max(active_norm(model, &f_now));
                    if next >= 1.0 || outcome.eval.outside > 0 {
                        // Section results of the stage end, from the state
                        // committed before the step (as at convergence).
                        let finished = evaluate(model, laws, &committed, &u, false, true);
                        stage_end = Some((finished, peak_step.max(active_norm(model, &f_now))));
                    }
                    committed = outcome.eval.state.clone();
                    if history_dependent && outcome.eval.inelastic > 0 {
                        report.path_dependent = true;
                    }
                    fraction = next;
                    if outcome.eval.outside > 0 {
                        report.status = PathStatus::OutsideDomain;
                        let members: Vec<&str> = outcome
                            .eval
                            .outside_members
                            .iter()
                            .map(|m| input.members[*m].id.as_str())
                            .collect();
                        let springs: Vec<&str> = outcome
                            .eval
                            .outside_springs
                            .iter()
                            .map(|s| nl.springs[*s].id.as_str())
                            .collect();
                        report.failure = Some(PathFailure {
                            stage: si,
                            fraction,
                            reason: "outside_law_domain".into(),
                            message: format!(
                                "{} ponto(s) fora do domínio declarado da lei (barras {members:?}, molas {springs:?}): ruptura, esmagamento ou extrapolação. O resultado não é aceito.",
                                outcome.eval.outside
                            ),
                            iterations: outcome.iterations,
                            residual_ratio: Some(outcome.residual_ratio),
                            bisection_level: level,
                        });
                        break 'stages;
                    }
                    if outcome.negative_pivots > 0 {
                        // Sturm count at the converged state: under load
                        // control a negative pivot is a state beyond a limit
                        // point or on a descending branch; with the
                        // controlled degree restrained, a bifurcation.
                        report.status = PathStatus::Unstable;
                        let message = format!(
                            "{} pivô(s) negativo(s) da tangente no estado convergido ({}): ponto limite ultrapassado, ramo descendente sob controle de carga ou bifurcação. Nada é aceito; use controle de deslocamento para seguir o ramo.",
                            outcome.negative_pivots,
                            if control_eq.is_some() {
                                "com o grau controlado restringido"
                            } else {
                                "controle de carga"
                            }
                        );
                        diagnostics.push(error(
                            "nonlinear_unstable",
                            format!(
                                "Caminho '{}', etapa '{}', fração {fraction:.4}: {message}",
                                path.id, stage.id
                            ),
                        ));
                        report.failure = Some(PathFailure {
                            stage: si,
                            fraction,
                            reason: "unstable".into(),
                            message,
                            iterations: outcome.iterations,
                            residual_ratio: Some(outcome.residual_ratio),
                            bisection_level: level,
                        });
                        break 'stages;
                    }
                    report.steps.push(PhysicalStepRecord {
                        stage: si,
                        step: steps,
                        fraction,
                        load_factor: Some(if control_eq.is_some() {
                            lambda
                        } else {
                            fraction
                        }),
                        iterations: outcome.iterations,
                        residual_ratio: outcome.residual_ratio,
                        displacement_ratio: outcome.displacement_ratio,
                        energy_ratio: outcome.energy_ratio,
                        bisection_level: level,
                        negative_pivots: outcome.negative_pivots,
                        inelastic_points: outcome.eval.inelastic,
                        outside_domain_points: outcome.eval.outside,
                        displacements: to_global(model, &u),
                        control_value: control_eq.map(|eq| free_part(model, &u)[eq]),
                    });
                }
                Err(failure) => {
                    if failure.reason == "cancelled" {
                        report.status = PathStatus::Cancelled;
                        break 'stages;
                    }
                    if level < controls.max_bisections {
                        level += 1;
                        size = (next - fraction) * 0.5;
                        continue;
                    }
                    let crossed = failure.reason == LIMIT_POINT_CROSSED;
                    report.status = if crossed {
                        PathStatus::Unstable
                    } else {
                        PathStatus::NotConverged
                    };
                    let mut d = Diagnostic {
                        mode: failure.mode.clone(),
                        ..error(
                            if crossed {
                                "nonlinear_limit_point_crossed"
                            } else {
                                "nonlinear_not_converged"
                            },
                            format!(
                                "Caminho '{}', etapa '{}': sem solução convergida a {:.4} da etapa após {} bissecções ({}). {}",
                                path.id, stage.id, next, level, failure.reason, failure.message
                            ),
                        )
                    };
                    if let Some(first) = failure.mode.first() {
                        d.node = Some(first.node.clone());
                        d.dof = Some(first.dof.clone());
                    }
                    diagnostics.push(d);
                    report.failure = Some(PathFailure {
                        stage: si,
                        fraction,
                        reason: failure.reason.into(),
                        message: failure.message,
                        iterations: failure.iterations,
                        residual_ratio: failure.residual_ratio,
                        bisection_level: level,
                    });
                    break 'stages;
                }
            }
        }
        report.stages.push(StageReport {
            id: stage.id.clone(),
            case_id: format!("{}/{}", path.id, stage.id),
            completed: true,
            load_factor: Some(if control_eq.is_some() { lambda } else { 1.0 }),
        });
        let (final_eval, floor) = match stage_end {
            Some(end) => end,
            // A stage already at its target (no step): the committed state is exact.
            None => (evaluate(model, laws, &committed, &u, false, true), peak),
        };
        let case_id = format!("{}/{}", path.id, stage.id);
        let state = case_state(nl, model, &case_id, &final_eval);
        let case = case_result(model, case_id, &u, &final_eval, &f_now, tolerance, floor);
        cases.push((case, state));
    }
    for stage in path.stages.iter().skip(report.stages.len()) {
        report.stages.push(StageReport {
            id: stage.id.clone(),
            case_id: format!("{}/{}", path.id, stage.id),
            completed: false,
            load_factor: None,
        });
    }
    PathRun {
        report,
        cases,
        diagnostics,
    }
}
