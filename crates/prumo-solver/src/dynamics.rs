//! Dynamic response by modal superposition (PRU-029): response spectrum and
//! time history over the converged modes of PRU-028.
//!
//! The engine bundles no spectrum, damping ratio or combination rule as a
//! default: each comes with its origin. Everything here is linear; the
//! nonlinear procedures are refused together with it by the modal analysis.
//!
//! Each modal equation q̈ + 2ξω·q̇ + ω²·q = p(t) is integrated exactly for an
//! excitation that is linear between steps, so there is no numerical damping,
//! period elongation or stability limit. The step only limits how well the
//! peaks and a smooth excitation are sampled, and is refused when too large.
use crate::contract::*;
use crate::modal_contract::{Direction, ModalMode, ModalReport, ValueOrigin};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

pub const MAX_DYNAMIC_REQUESTS: usize = 32;
pub const MAX_SIGNAL_POINTS: usize = 200_000;
pub const MAX_STEPS: usize = 200_000;
pub const MAX_MONITORED_NODES: usize = 32;
/// Monitored samples (steps × nodes) kept in one result.
pub const MAX_MONITOR_SAMPLES: usize = 400_000;
/// Products (steps × modes × response components) of one time history.
pub const MAX_HISTORY_PRODUCTS: u64 = 20_000_000_000;
/// The step resolves the shortest period involved in this many parts.
pub const STEPS_PER_PERIOD: f64 = 10.0;
/// Two modes with ω_j/ω_i above this ratio are close: SRSS is refused.
pub const CLOSE_MODES_RATIO: f64 = 0.9;
/// Highest damping ratio accepted: above it the modal superposition with
/// classical damping is not a reasonable model.
pub const MAX_DAMPING_RATIO: f64 = 0.3;
/// Signal points lie on the step grid within this fraction of the step.
const GRID_TOLERANCE: f64 = 1.0e-6;
pub const METHOD: &str = "Superposição modal com amortecimento clássico; histórico integrado de forma exata para excitação linear por trecho; espectro com combinação modal e direcional declaradas";

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Damping {
    /// The same ratio ξ in every mode.
    Uniform { ratio: f64, origin: ValueOrigin },
    /// One ratio per returned mode, in order.
    PerMode {
        ratios: Vec<f64>,
        origin: ValueOrigin,
    },
    /// ξ = α/(2ω) + β·ω/2, α in 1/s and β in s.
    Rayleigh {
        mass_per_s: f64,
        stiffness_s: f64,
        origin: ValueOrigin,
    },
}

impl Damping {
    pub fn origin(&self) -> &ValueOrigin {
        match self {
            Damping::Uniform { origin, .. }
            | Damping::PerMode { origin, .. }
            | Damping::Rayleigh { origin, .. } => origin,
        }
    }
    fn ratio(&self, mode: usize, omega: f64) -> Option<f64> {
        match self {
            Damping::Uniform { ratio, .. } => Some(*ratio),
            Damping::PerMode { ratios, .. } => ratios.get(mode).copied(),
            Damping::Rayleigh {
                mass_per_s,
                stiffness_s,
                ..
            } => Some(mass_per_s / (2.0 * omega) + stiffness_s * omega / 2.0),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModalCombination {
    /// √Σr². Only for well separated modes.
    Srss,
    /// Complete quadratic combination, constant damping correlation
    /// (Der Kiureghian, 1981).
    Cqc,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum DirectionalCombination {
    Srss,
    /// Largest of |R_d| + fraction·Σ|R_other| over the directions.
    Percentage {
        fraction: f64,
    },
}

/// Pseudo-acceleration spectrum in one direction, linear between points and
/// never extrapolated.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DirectionSpectrum {
    pub direction: Direction,
    /// [period (s), pseudo-acceleration (m/s²)], increasing periods.
    pub points: Vec<[f64; 2]>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SpectrumRequest {
    pub id: String,
    pub spectra: Vec<DirectionSpectrum>,
    pub modal_combination: ModalCombination,
    pub directional_combination: DirectionalCombination,
    pub origin: ValueOrigin,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Excitation {
    /// Ground acceleration (m/s²): displacements are relative to the base.
    BaseAcceleration { direction: Direction },
    /// The nodal loads of a load case multiplied by the signal.
    LoadCase { case: String },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Signal {
    /// [time (s), value], linear between points, zero after the last one.
    Points { points: Vec<[f64; 2]> },
    /// amplitude·sin(ω·t + phase).
    Harmonic {
        amplitude: f64,
        angular_frequency_rad_per_s: f64,
        phase_rad: f64,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CaseSignal {
    pub case: String,
    pub signal: Signal,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryRequest {
    pub id: String,
    pub excitation: Excitation,
    pub signal: Signal,
    /// Other load cases acting at the same time, each with its own signal
    /// (correlated loads, such as measured wind forces). Only with a load case
    /// excitation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub simultaneous: Vec<CaseSignal>,
    pub step_s: f64,
    pub duration_s: f64,
    /// Nodes whose whole history is returned.
    pub monitor: Vec<String>,
    pub origin: ValueOrigin,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DynamicSettings {
    pub damping: Damping,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spectra: Vec<SpectrumRequest>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub histories: Vec<HistoryRequest>,
}

/// Response to a unit modal coordinate, recovered by the same routine as the
/// static cases: nodes, supports and member ends in input order.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct UnitResponse {
    pub displacements: Vec<[f64; 6]>,
    pub reactions: Vec<[f64; 6]>,
    pub member_ends: Vec<[[f64; 6]; 2]>,
}

impl UnitResponse {
    pub fn from_case(case: &CaseResult) -> Self {
        Self::new(&case.displacements, &case.reactions, &case.members)
    }
    pub fn new(
        displacements: &[NodeDisplacement],
        reactions: &[NodeReaction],
        members: &[MemberResult],
    ) -> Self {
        let join = |a: [f64; 3], b: [f64; 3]| [a[0], a[1], a[2], b[0], b[1], b[2]];
        Self {
            displacements: displacements
                .iter()
                .map(|d| {
                    join(
                        d.translation_m.unwrap_or_default(),
                        d.rotation_rad.unwrap_or_default(),
                    )
                })
                .collect(),
            reactions: reactions
                .iter()
                .map(|r| join(r.force_n, r.moment_nm))
                .collect(),
            member_ends: members.iter().map(|m| m.end_forces_local).collect(),
        }
    }
    fn components(&self) -> usize {
        6 * self.displacements.len() + 6 * self.reactions.len() + 12 * self.member_ends.len()
    }
    /// Displacements, reactions and member ends in one vector.
    fn flat(&self) -> Vec<f64> {
        self.displacements
            .iter()
            .chain(&self.reactions)
            .chain(self.member_ends.iter().flatten())
            .flatten()
            .copied()
            .collect()
    }
    fn unflatten(&self, values: &[f64]) -> Self {
        let mut rows = values
            .chunks(6)
            .map(|c| std::array::from_fn::<f64, 6, _>(|k| c[k]));
        let mut take = |n: usize| -> Vec<[f64; 6]> { rows.by_ref().take(n).collect() };
        let displacements = take(self.displacements.len());
        let reactions = take(self.reactions.len());
        let ends = take(2 * self.member_ends.len());
        Self {
            displacements,
            reactions,
            member_ends: ends.chunks(2).map(|p| [p[0], p[1]]).collect(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SpectralMode {
    pub mode: u32,
    pub direction: Direction,
    pub period_s: f64,
    pub damping_ratio: f64,
    pub pseudo_acceleration_m_per_s2: f64,
    /// q = Γ·Sa/ω² (√kg·m).
    pub modal_coordinate: f64,
    /// Effective mass × Sa (N).
    pub base_shear_n: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SpectrumResult {
    pub id: String,
    pub modes: Vec<SpectralMode>,
    pub modal_combination: ModalCombination,
    pub directional_combination: DirectionalCombination,
    /// Largest probable absolute values, component by component.
    pub envelope: UnitResponse,
    /// Combined sum of the reactions along X, Y, Z (N).
    pub base_force_n: [f64; 3],
    /// Always false: the values have no sign, do not occur at the same time
    /// and must not be combined as concurrent forces.
    pub concurrent: bool,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Extreme {
    pub value: f64,
    pub time_s: f64,
}

/// Largest and smallest value of each displacement component of a node.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NodeExtremes {
    pub node: String,
    pub maximum: [Extreme; 6],
    pub minimum: [Extreme; 6],
}

/// Largest absolute value of one member end component and every end force of
/// the member at that same instant.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MemberExtreme {
    pub member: String,
    /// 0 start, 1 end.
    pub end: usize,
    /// Local component: N, Vy, Vz, T, My, Mz.
    pub component: usize,
    pub time_s: f64,
    pub concurrent: [[f64; 6]; 2],
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MonitoredNode {
    pub node: String,
    /// Displacement relative to the base, one sample per step from t = 0.
    pub displacement: Vec<[f64; 6]>,
    /// Acceleration; it includes the ground acceleration of a base motion.
    pub acceleration: Vec<[f64; 3]>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryResult {
    pub id: String,
    pub step_s: f64,
    pub steps: usize,
    pub duration_s: f64,
    /// The part of the load carried by omitted modes was added statically
    /// (load cases only).
    pub static_correction: bool,
    pub nodes: Vec<NodeExtremes>,
    pub members: Vec<MemberExtreme>,
    /// Largest absolute sum of the reactions along X, Y, Z (N).
    pub base_force: [Extreme; 3],
    pub monitored: Vec<MonitoredNode>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DynamicReport {
    pub method: String,
    pub modes_used: usize,
    pub damping_ratios: Vec<f64>,
    /// Mobilized mass left out by the omitted modes, X, Y, Z (0 to 1).
    pub omitted_mass_ratio: [f64; 3],
    pub unit_responses: Vec<UnitResponse>,
    pub spectra: Vec<SpectrumResult>,
    pub histories: Vec<HistoryResult>,
}

/// Refusal with a stable code, or an interruption.
#[derive(Clone, Debug, PartialEq)]
pub enum DynamicError {
    Refused(&'static str, String),
    Cancelled,
}

fn refused<T>(code: &'static str, message: impl Into<String>) -> Result<T, DynamicError> {
    Err(DynamicError::Refused(code, message.into()))
}

fn text_ok(origin: &ValueOrigin) -> bool {
    [&origin.source, &origin.justification]
        .iter()
        .all(|t| !t.trim().is_empty() && t.chars().count() <= MAX_JUSTIFICATION_CHARACTERS)
}

/// Checks that depend only on the input, before any solution.
pub fn validate(input: &AnalysisInput, s: &DynamicSettings) -> Result<(), DynamicError> {
    if input.settings.modal.is_none() {
        return refused(
            "dynamic_requires_modes",
            "A resposta dinâmica usa os modos próprios: peça também a análise modal.",
        );
    }
    if s.spectra.is_empty() && s.histories.is_empty() {
        return refused(
            "dynamic_request_empty",
            "Informe ao menos um espectro ou um histórico no tempo.",
        );
    }
    if s.spectra.len() + s.histories.len() > MAX_DYNAMIC_REQUESTS {
        return refused(
            "dynamic_request_limit",
            format!("No máximo {MAX_DYNAMIC_REQUESTS} respostas dinâmicas por análise."),
        );
    }
    let origins = std::iter::once(s.damping.origin())
        .chain(s.spectra.iter().map(|r| &r.origin))
        .chain(s.histories.iter().map(|r| &r.origin));
    if !origins.into_iter().all(text_ok) {
        return refused(
            "dynamic_origin_required",
            "Informe a fonte e a justificativa do amortecimento e de cada excitação.",
        );
    }
    let mut ids = std::collections::BTreeSet::new();
    for id in s
        .spectra
        .iter()
        .map(|r| &r.id)
        .chain(s.histories.iter().map(|r| &r.id))
    {
        if id.trim().is_empty() || id.chars().count() > MAX_ID_CHARACTERS || !ids.insert(id) {
            return refused(
                "dynamic_id_invalid",
                format!("Identificador '{id}' vazio, longo ou repetido."),
            );
        }
    }
    for r in &s.spectra {
        validate_spectrum(r)?;
    }
    for r in &s.histories {
        validate_history(input, r)?;
    }
    Ok(())
}

fn increasing(points: &[[f64; 2]]) -> bool {
    points.iter().flatten().all(|v| v.is_finite()) && points.windows(2).all(|w| w[1][0] > w[0][0])
}

fn validate_spectrum(r: &SpectrumRequest) -> Result<(), DynamicError> {
    let mut seen = std::collections::BTreeSet::new();
    if r.spectra.is_empty() || !r.spectra.iter().all(|s| seen.insert(s.direction)) {
        return refused(
            "spectrum_directions_invalid",
            format!("Espectro '{}': uma curva por direção, sem repetir.", r.id),
        );
    }
    for s in &r.spectra {
        if s.points.len() < 2
            || s.points.len() > MAX_SIGNAL_POINTS
            || !increasing(&s.points)
            || s.points.iter().any(|p| p[0] < 0.0 || p[1] < 0.0)
        {
            return refused(
                "spectrum_points_invalid",
                format!(
                    "Espectro '{}': pontos [período em s, aceleração em m/s²] finitos, não negativos e com períodos crescentes.",
                    r.id
                ),
            );
        }
    }
    if let DirectionalCombination::Percentage { fraction } = r.directional_combination
        && !(0.0..=1.0).contains(&fraction)
    {
        return refused(
            "directional_fraction_invalid",
            format!("Espectro '{}': a fração direcional fica entre 0 e 1.", r.id),
        );
    }
    Ok(())
}

fn validate_history(input: &AnalysisInput, r: &HistoryRequest) -> Result<(), DynamicError> {
    let positive = |v: f64| v.is_finite() && v > 0.0;
    if !positive(r.step_s) || !positive(r.duration_s) || r.duration_s < r.step_s {
        return refused(
            "history_time_invalid",
            format!("Histórico '{}': passo e duração positivos.", r.id),
        );
    }
    let steps = (r.duration_s / r.step_s).round();
    if steps > MAX_STEPS as f64
        || steps * r.monitor.len() as f64 > MAX_MONITOR_SAMPLES as f64
        || r.monitor.len() > MAX_MONITORED_NODES
    {
        return refused(
            "history_size_limit",
            format!(
                "Histórico '{}': até {MAX_STEPS} passos, {MAX_MONITORED_NODES} nós acompanhados e {MAX_MONITOR_SAMPLES} amostras.",
                r.id
            ),
        );
    }
    if (steps * r.step_s - r.duration_s).abs() > GRID_TOLERANCE * r.step_s {
        return refused(
            "history_duration_off_grid",
            format!("Histórico '{}': a duração não é múltipla do passo.", r.id),
        );
    }
    validate_signal(r, &r.signal)?;
    if let Excitation::LoadCase { case } = &r.excitation {
        validate_case(input, r, case)?;
        let mut cases = std::collections::BTreeSet::from([case]);
        for other in &r.simultaneous {
            validate_signal(r, &other.signal)?;
            validate_case(input, r, &other.case)?;
            if !cases.insert(&other.case) {
                return refused(
                    "history_case_repeated",
                    format!("Histórico '{}': caso '{}' repetido.", r.id, other.case),
                );
            }
        }
    } else if !r.simultaneous.is_empty() {
        return refused(
            "history_simultaneous_requires_load_case",
            format!(
                "Histórico '{}': sinais simultâneos só com excitação por caso de carga.",
                r.id
            ),
        );
    }
    let mut seen = std::collections::BTreeSet::new();
    if let Some(node) = r
        .monitor
        .iter()
        .find(|n| !input.nodes.iter().any(|m| m.id == **n) || !seen.insert(*n))
    {
        return refused(
            "monitored_node_invalid",
            format!(
                "Histórico '{}': nó acompanhado '{node}' inexistente ou repetido.",
                r.id
            ),
        );
    }
    Ok(())
}

fn validate_signal(r: &HistoryRequest, signal: &Signal) -> Result<(), DynamicError> {
    let positive = |v: f64| v.is_finite() && v > 0.0;
    match signal {
        Signal::Points { points } => {
            if points.len() < 2
                || points.len() > MAX_SIGNAL_POINTS
                || !increasing(points)
                || points[0][0] != 0.0
            {
                return refused(
                    "signal_points_invalid",
                    format!(
                        "Histórico '{}': pontos [tempo em s, valor] finitos, crescentes e a partir de t = 0.",
                        r.id
                    ),
                );
            }
            if points.iter().any(|p| {
                let k = p[0] / r.step_s;
                (k - k.round()).abs() > GRID_TOLERANCE
            }) {
                return refused(
                    "signal_points_off_grid",
                    format!(
                        "Histórico '{}': há ponto do sinal fora dos múltiplos do passo {} s; o pico entre passos seria perdido. Use um passo que divida o intervalo dos pontos.",
                        r.id, r.step_s
                    ),
                );
            }
        }
        Signal::Harmonic {
            amplitude,
            angular_frequency_rad_per_s,
            phase_rad,
        } => {
            if !amplitude.is_finite()
                || !phase_rad.is_finite()
                || !positive(*angular_frequency_rad_per_s)
            {
                return refused(
                    "harmonic_signal_invalid",
                    format!(
                        "Histórico '{}': amplitude e fase finitas e frequência positiva.",
                        r.id
                    ),
                );
            }
        }
    }
    Ok(())
}

fn validate_case(
    input: &AnalysisInput,
    r: &HistoryRequest,
    case: &str,
) -> Result<(), DynamicError> {
    let Some(case) = input.load_cases.iter().find(|c| c.id == case) else {
        return refused(
            "history_case_unknown",
            format!("Histórico '{}': o caso '{case}' não existe.", r.id),
        );
    };
    if case.loads.is_empty() || !case.loads.iter().all(|l| matches!(l, Load::Nodal { .. })) {
        return refused(
            "history_case_requires_nodal_loads",
            format!(
                "Histórico '{}': o caso '{}' precisa ter só forças e binários nodais; carga no vão, térmica ou recalque variando no tempo não são recuperados por modos.",
                r.id, case.id
            ),
        );
    }
    Ok(())
}

/// Linear interpolation inside the declared range; `None` outside it.
fn interpolate(points: &[[f64; 2]], x: f64) -> Option<f64> {
    let next = points.partition_point(|p| p[0] < x);
    if next == 0 {
        return (points[0][0] == x).then_some(points[0][1]);
    }
    let (a, b) = (points[next - 1], points.get(next)?);
    Some(a[1] + (b[1] - a[1]) * (x - a[0]) / (b[0] - a[0]))
}

/// Correlation of two modal maxima; `r` = ω_j/ω_i.
fn correlation(xi: f64, xj: f64, r: f64) -> f64 {
    let numerator = 8.0 * (xi * xj).sqrt() * (xi + r * xj) * r.powf(1.5);
    let denominator = (1.0 - r * r).powi(2)
        + 4.0 * xi * xj * r * (1.0 + r * r)
        + 4.0 * (xi * xi + xj * xj) * r * r;
    if denominator == 0.0 {
        1.0
    } else {
        numerator / denominator
    }
}

/// One step of q̈ + 2ξω·q̇ + ω²·q = p, exact for p linear from `p0` to `p1`.
struct Oscillator {
    omega: f64,
    ratio: f64,
    damped: f64,
    decay: f64,
    sin: f64,
    cos: f64,
    step: f64,
}

impl Oscillator {
    fn new(omega: f64, ratio: f64, step: f64) -> Self {
        let damped = omega * (1.0 - ratio * ratio).sqrt();
        Self {
            omega,
            ratio,
            damped,
            decay: (-ratio * omega * step).exp(),
            sin: (damped * step).sin(),
            cos: (damped * step).cos(),
            step,
        }
    }
    fn advance(&self, [q, v]: [f64; 2], p0: f64, p1: f64) -> [f64; 2] {
        let w2 = self.omega * self.omega;
        // Particular solution a + s·τ/ω² of the ramp.
        let slope = (p1 - p0) / self.step / w2;
        let start = p0 / w2 - 2.0 * self.ratio * slope / self.omega;
        let (c, d) = (q - start, v - slope);
        let b = (d + self.ratio * self.omega * c) / self.damped;
        let q1 = self.decay * (c * self.cos + b * self.sin);
        let v1 = self.decay * (self.damped * (b * self.cos - c * self.sin))
            - self.ratio * self.omega * q1;
        [q1 + start + slope * self.step, v1 + slope]
    }
    fn acceleration(&self, [q, v]: [f64; 2], p: f64) -> f64 {
        p - 2.0 * self.ratio * self.omega * v - self.omega * self.omega * q
    }
}

fn damping_ratios(s: &Damping, modes: &[ModalMode]) -> Result<Vec<f64>, DynamicError> {
    if let Damping::PerMode { ratios, .. } = s
        && ratios.len() != modes.len()
    {
        return refused(
            "damping_mode_count",
            format!(
                "{} razões de amortecimento para {} modos obtidos.",
                ratios.len(),
                modes.len()
            ),
        );
    }
    modes
        .iter()
        .enumerate()
        .map(|(k, m)| {
            let ratio = s
                .ratio(k, m.angular_frequency_rad_per_s)
                .unwrap_or(f64::NAN);
            if (0.0..=MAX_DAMPING_RATIO).contains(&ratio) {
                Ok(ratio)
            } else {
                refused(
                    "damping_ratio_out_of_domain",
                    format!(
                        "Modo {}: razão de amortecimento {ratio} fora de 0 a {MAX_DAMPING_RATIO}.",
                        m.index
                    ),
                )
            }
        })
        .collect()
}

/// φᵀ·F of the nodal loads of a case, from the shape in global axes.
fn modal_load(case: &LoadCase, mode: &ModalMode) -> f64 {
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    case.loads
        .iter()
        .filter_map(|load| match load {
            Load::Nodal {
                node,
                force_n,
                moment_nm,
            } => mode.shape.iter().find(|s| s.node == *node).map(|s| {
                dot(s.translation.unwrap_or_default(), *force_n)
                    + dot(s.rotation.unwrap_or_default(), *moment_nm)
            }),
            _ => None,
        })
        .sum()
}

/// Signal per step, modal forces per unit of signal and static correction.
type Drive = (Vec<f64>, Vec<f64>, Option<Vec<f64>>);

/// Dynamic response from the converged modes. `units` has the response to
/// each unit mode and `statics` the static cases, in input order.
pub fn solve(
    input: &AnalysisInput,
    s: &DynamicSettings,
    modal: &ModalReport,
    units: Vec<UnitResponse>,
    statics: &[CaseResult],
    cancel: &AtomicBool,
) -> Result<DynamicReport, DynamicError> {
    if !modal.participation_criterion_met {
        return refused(
            "participation_criterion_not_met",
            "Os modos obtidos não atingem o critério de participação registrado; peça mais modos. Nenhuma resposta dinâmica é dada com massa insuficiente.",
        );
    }
    let modes = &modal.modes;
    let ratios = damping_ratios(&s.damping, modes)?;
    let mut spectra = Vec::new();
    for r in &s.spectra {
        spectra.push(spectrum(r, modes, &ratios, &units)?);
    }
    let mut histories = Vec::new();
    for r in &s.histories {
        let cases: Vec<(&str, &Signal)> = match &r.excitation {
            Excitation::LoadCase { case } => std::iter::once((case.as_str(), &r.signal))
                .chain(r.simultaneous.iter().map(|o| (o.case.as_str(), &o.signal)))
                .collect(),
            Excitation::BaseAcceleration { .. } => vec![],
        };
        let loads = cases
            .into_iter()
            .filter_map(|(case, signal)| {
                let c = input.load_cases.iter().position(|x| x.id == case)?;
                let projections = modes
                    .iter()
                    .map(|m| modal_load(&input.load_cases[c], m))
                    .collect();
                Some((&statics[c], signal, projections))
            })
            .collect();
        histories.push(history(input, r, modes, &ratios, &units, loads, cancel)?);
    }
    Ok(DynamicReport {
        method: METHOD.into(),
        modes_used: modes.len(),
        damping_ratios: ratios,
        omitted_mass_ratio: std::array::from_fn(|d| {
            let mobilized = modal.mass.as_ref().map_or(0.0, |m| m.mobilized_kg[d]);
            if mobilized > 0.0 {
                (1.0 - modes.last().map_or(0.0, |m| m.cumulative_ratio[d])).max(0.0)
            } else {
                0.0
            }
        }),
        unit_responses: units,
        spectra,
        histories,
    })
}

fn spectrum(
    r: &SpectrumRequest,
    modes: &[ModalMode],
    ratios: &[f64],
    units: &[UnitResponse],
) -> Result<SpectrumResult, DynamicError> {
    if r.modal_combination == ModalCombination::Srss
        && let Some(w) = modes.windows(2).find(|w| {
            w[0].angular_frequency_rad_per_s / w[1].angular_frequency_rad_per_s > CLOSE_MODES_RATIO
        })
    {
        return refused(
            "srss_requires_separated_modes",
            format!(
                "Espectro '{}': os modos {} e {} têm frequências próximas ({:.4} e {:.4} Hz); a soma quadrática simples ignora a correlação entre eles. Use a combinação quadrática completa (cqc).",
                r.id, w[0].index, w[1].index, w[0].frequency_hz, w[1].frequency_hz
            ),
        );
    }
    // The three sums of reactions follow the components of the response.
    let flat: Vec<Vec<f64>> = units
        .iter()
        .map(|u| {
            let mut v = u.flat();
            v.extend((0..3).map(|d| u.reactions.iter().map(|r| r[d]).sum::<f64>()));
            v
        })
        .collect();
    let size = units.first().map_or(0, UnitResponse::components) + 3;
    let mut table = Vec::new();
    let mut by_direction = Vec::new();
    for s in &r.spectra {
        let d = s.direction.index();
        let mut coordinates = Vec::new();
        for (m, ratio) in modes.iter().zip(ratios) {
            let Some(sa) = interpolate(&s.points, m.period_s) else {
                return refused(
                    "spectrum_period_out_of_range",
                    format!(
                        "Espectro '{}': o período {:.4} s do modo {} está fora da curva informada; o Prumo não extrapola.",
                        r.id, m.period_s, m.index
                    ),
                );
            };
            let q = m.participation_factor[d] * sa / m.eigenvalue_rad2_per_s2;
            coordinates.push(q);
            table.push(SpectralMode {
                mode: m.index,
                direction: s.direction,
                period_s: m.period_s,
                damping_ratio: *ratio,
                pseudo_acceleration_m_per_s2: sa,
                modal_coordinate: q,
                base_shear_n: m.effective_mass_kg[d] * sa,
            });
        }
        let mut combined = vec![0.0; size];
        for i in 0..modes.len() {
            for j in i..modes.len() {
                let rho = match r.modal_combination {
                    _ if i == j => 1.0,
                    ModalCombination::Srss => continue,
                    ModalCombination::Cqc => correlation(
                        ratios[i],
                        ratios[j],
                        modes[j].angular_frequency_rad_per_s / modes[i].angular_frequency_rad_per_s,
                    ),
                };
                let weight = if i == j { 1.0 } else { 2.0 } * rho * coordinates[i] * coordinates[j];
                for (c, (a, b)) in combined.iter_mut().zip(flat[i].iter().zip(&flat[j])) {
                    *c += weight * a * b;
                }
            }
        }
        by_direction.push(
            combined
                .into_iter()
                .map(|v: f64| v.max(0.0).sqrt())
                .collect::<Vec<_>>(),
        );
    }
    let envelope: Vec<f64> = (0..size)
        .map(|k| {
            let values = by_direction.iter().map(|v| v[k]);
            match r.directional_combination {
                DirectionalCombination::Srss => values.map(|v| v * v).sum::<f64>().sqrt(),
                DirectionalCombination::Percentage { fraction } => {
                    let sum: f64 = values.clone().sum();
                    values.map(|v| v + fraction * (sum - v)).fold(0.0, f64::max)
                }
            }
        })
        .collect();
    Ok(SpectrumResult {
        id: r.id.clone(),
        modes: table,
        modal_combination: r.modal_combination,
        directional_combination: r.directional_combination,
        envelope: units
            .first()
            .map(|u| u.unflatten(&envelope[..size - 3]))
            .unwrap_or(UnitResponse {
                displacements: vec![],
                reactions: vec![],
                member_ends: vec![],
            }),
        base_force_n: std::array::from_fn(|d| envelope[size - 3 + d]),
        concurrent: false,
    })
}

fn signal_values(signal: &Signal, step: f64, steps: usize) -> Vec<f64> {
    (0..=steps)
        .map(|k| match signal {
            Signal::Points { points } => {
                // The points are on the grid: compare grid indices, not times.
                let at = k as f64;
                let on_grid = |t: f64| (t / step).round();
                let next = points.partition_point(|p| on_grid(p[0]) < at);
                match (next.checked_sub(1).map(|i| points[i]), points.get(next)) {
                    (_, Some(b)) if on_grid(b[0]) == at => b[1],
                    (Some(a), Some(b)) => {
                        let (ta, tb) = (on_grid(a[0]), on_grid(b[0]));
                        a[1] + (b[1] - a[1]) * (at - ta) / (tb - ta)
                    }
                    _ => 0.0,
                }
            }
            Signal::Harmonic {
                amplitude,
                angular_frequency_rad_per_s,
                phase_rad,
            } => amplitude * (angular_frequency_rad_per_s * k as f64 * step + phase_rad).sin(),
        })
        .collect()
}

fn history(
    input: &AnalysisInput,
    r: &HistoryRequest,
    modes: &[ModalMode],
    ratios: &[f64],
    units: &[UnitResponse],
    loads: Vec<(&CaseResult, &Signal, Vec<f64>)>,
    cancel: &AtomicBool,
) -> Result<HistoryResult, DynamicError> {
    let steps = (r.duration_s / r.step_s).round() as usize;
    let mut shortest = modes
        .iter()
        .map(|m| m.period_s)
        .fold(f64::INFINITY, f64::min);
    for signal in std::iter::once(&r.signal).chain(r.simultaneous.iter().map(|o| &o.signal)) {
        if let Signal::Harmonic {
            angular_frequency_rad_per_s,
            ..
        } = signal
        {
            shortest = shortest.min(2.0 * std::f64::consts::PI / angular_frequency_rad_per_s);
        }
    }
    if r.step_s > shortest / STEPS_PER_PERIOD * (1.0 + GRID_TOLERANCE) {
        return refused(
            "history_step_too_large",
            format!(
                "Histórico '{}': passo de {} s para o menor período envolvido de {shortest:.5} s; use até {:.6} s (um décimo).",
                r.id,
                r.step_s,
                shortest / STEPS_PER_PERIOD
            ),
        );
    }
    let size = units.first().map_or(0, UnitResponse::components);
    let products = steps as u64 * (modes.len() + loads.len()) as u64 * size as u64;
    if products > MAX_HISTORY_PRODUCTS {
        return refused(
            "history_size_limit",
            format!(
                "Histórico '{}': {products} operações, acima do limite de {MAX_HISTORY_PRODUCTS}; reduza duração, modos ou modelo.",
                r.id
            ),
        );
    }
    let flat: Vec<Vec<f64>> = units.iter().map(UnitResponse::flat).collect();
    let direction = match &r.excitation {
        Excitation::BaseAcceleration { direction } => Some(direction.index()),
        Excitation::LoadCase { .. } => None,
    };
    // Each drive: signal, modal forces per unit of signal and the static
    // correction, the static response minus its projection on the modes.
    let drives: Vec<Drive> = match direction {
        Some(d) => vec![(
            signal_values(&r.signal, r.step_s, steps),
            modes.iter().map(|m| -m.participation_factor[d]).collect(),
            None,
        )],
        None => loads
            .into_iter()
            .map(|(case, signal, p)| {
                let mut rest = UnitResponse::from_case(case).flat();
                for ((m, unit), p) in modes.iter().zip(&flat).zip(&p) {
                    let q = p / m.eigenvalue_rad2_per_s2;
                    for (v, u) in rest.iter_mut().zip(unit) {
                        *v -= q * u;
                    }
                }
                (signal_values(signal, r.step_s, steps), p, Some(rest))
            })
            .collect(),
    };
    let modal_force = |mode: usize, step: usize| -> f64 {
        drives.iter().map(|(s, p, _)| p[mode] * s[step]).sum()
    };
    let oscillators: Vec<Oscillator> = modes
        .iter()
        .zip(ratios)
        .map(|(m, x)| Oscillator::new(m.angular_frequency_rad_per_s, *x, r.step_s))
        .collect();
    let node_count = units.first().map_or(0, |u| u.displacements.len());
    let reaction_count = units.first().map_or(0, |u| u.reactions.len());
    let members_at = 6 * (node_count + reaction_count);
    let displacement_size = 6 * node_count;
    let monitored: Vec<usize> = r
        .monitor
        .iter()
        .filter_map(|n| input.nodes.iter().position(|m| m.id == *n))
        .collect();
    let mut monitor: Vec<MonitoredNode> = r
        .monitor
        .iter()
        .map(|n| MonitoredNode {
            node: n.clone(),
            displacement: Vec::with_capacity(steps + 1),
            acceleration: Vec::with_capacity(steps + 1),
        })
        .collect();
    let mut state = vec![[0.0; 2]; modes.len()];
    let mut response = vec![0.0; size];
    let mut maximum = vec![Extreme::default(); displacement_size];
    let mut minimum = maximum.clone();
    let mut largest = vec![Extreme::default(); size - members_at];
    let mut concurrent = vec![[[0.0; 6]; 2]; size - members_at];
    let mut base_force = [Extreme::default(); 3];
    for k in 0..=steps {
        if k % 64 == 0 && cancel.load(Ordering::Acquire) {
            return Err(DynamicError::Cancelled);
        }
        if k > 0 {
            for (m, (q, o)) in state.iter_mut().zip(&oscillators).enumerate() {
                *q = o.advance(*q, modal_force(m, k - 1), modal_force(m, k));
            }
        }
        let time_s = k as f64 * r.step_s;
        response.fill(0.0);
        for (signal, _, rest) in &drives {
            for (x, s) in response.iter_mut().zip(rest.iter().flatten()) {
                *x += s * signal[k];
            }
        }
        for (q, unit) in state.iter().zip(&flat) {
            for (x, u) in response.iter_mut().zip(unit) {
                *x += q[0] * u;
            }
        }
        for ((x, high), low) in response.iter().zip(&mut maximum).zip(&mut minimum) {
            if *x > high.value {
                *high = Extreme { value: *x, time_s };
            }
            if *x < low.value {
                *low = Extreme { value: *x, time_s };
            }
        }
        for (d, extreme) in base_force.iter_mut().enumerate() {
            let sum: f64 = (0..reaction_count)
                .map(|i| response[displacement_size + 6 * i + d])
                .sum();
            if sum.abs() > extreme.value.abs() {
                *extreme = Extreme { value: sum, time_s };
            }
        }
        for (c, extreme) in largest.iter_mut().enumerate() {
            let x = response[members_at + c];
            if x.abs() > extreme.value.abs() {
                *extreme = Extreme { value: x, time_s };
                let first = members_at + c / 12 * 12;
                concurrent[c] =
                    std::array::from_fn(|e| std::array::from_fn(|j| response[first + 6 * e + j]));
            }
        }
        for (node, out) in monitored.iter().zip(&mut monitor) {
            out.displacement
                .push(std::array::from_fn(|j| response[6 * node + j]));
            out.acceleration.push(std::array::from_fn(|j| {
                let relative: f64 = state
                    .iter()
                    .zip(&oscillators)
                    .zip(&flat)
                    .enumerate()
                    .map(|(m, ((q, o), u))| o.acceleration(*q, modal_force(m, k)) * u[6 * node + j])
                    .sum();
                relative
                    + if direction == Some(j) {
                        drives[0].0[k]
                    } else {
                        0.0
                    }
            }));
        }
    }
    Ok(HistoryResult {
        id: r.id.clone(),
        step_s: r.step_s,
        steps,
        duration_s: r.duration_s,
        static_correction: direction.is_none(),
        nodes: input
            .nodes
            .iter()
            .enumerate()
            .map(|(i, n)| NodeExtremes {
                node: n.id.clone(),
                maximum: std::array::from_fn(|j| maximum[6 * i + j]),
                minimum: std::array::from_fn(|j| minimum[6 * i + j]),
            })
            .collect(),
        members: largest
            .iter()
            .zip(concurrent)
            .enumerate()
            .map(|(c, (extreme, concurrent))| MemberExtreme {
                member: input.members[c / 12].id.clone(),
                end: c % 12 / 6,
                component: c % 6,
                time_s: extreme.time_s,
                concurrent,
            })
            .collect(),
        base_force,
        monitored: monitor,
    })
}

/// Client check: the unit responses must be the declared mode shapes and
/// balance the modal inertia; everything else is recomputed from them. The
/// static cases were already checked. Member end forces of the unit modes
/// are only compared with the reactions through equilibrium by the engine.
pub fn recheck(
    input: &AnalysisInput,
    result: &AnalysisResult,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let (settings, report) = match (&input.settings.dynamic, &result.dynamic) {
        (None, None) => return Ok(()),
        (Some(_), None) if result.status != AnalysisStatus::Solved => return Ok(()),
        (Some(s), Some(r)) if result.status == AnalysisStatus::Solved => (s, r),
        _ => return Err("resposta dinâmica incoerente com o pedido ou o estado".into()),
    };
    let modal = result.modal.as_ref().ok_or("resposta dinâmica sem modos")?;
    if report.unit_responses.len() != modal.modes.len() {
        return Err("número de respostas unitárias diferente dos modos".into());
    }
    let first = result.cases.first().map(UnitResponse::from_case);
    for (mode, unit) in modal.modes.iter().zip(&report.unit_responses) {
        if unit.displacements.len() != input.nodes.len()
            || unit.member_ends.len() != input.members.len()
            || first
                .as_ref()
                .is_some_and(|f| f.reactions.len() != unit.reactions.len())
        {
            return Err(format!("modo {}: resposta unitária incompleta", mode.index));
        }
        let scale = mode
            .shape
            .iter()
            .flat_map(|s| s.translation.into_iter().chain(s.rotation).flatten())
            .fold(0.0_f64, |m, v| m.max(v.abs()));
        for (shape, d) in mode.shape.iter().zip(&unit.displacements) {
            let (t, r) = (
                shape.translation.unwrap_or_default(),
                shape.rotation.unwrap_or_default(),
            );
            if t.iter()
                .chain(&r)
                .zip(d)
                .any(|(a, b)| (a - b).is_nan() || (a - b).abs() > 1.0e-6 * scale)
            {
                return Err(format!(
                    "modo {}: deslocamentos unitários diferentes da forma modal",
                    mode.index
                ));
            }
        }
        // Reactions balance the inertia forces ω²·M·φ of the free masses.
        let force = mode
            .effective_mass_kg
            .iter()
            .sum::<f64>()
            .sqrt()
            .max(f64::MIN_POSITIVE)
            * mode.eigenvalue_rad2_per_s2;
        let largest = unit
            .reactions
            .iter()
            .flat_map(|r| &r[..3])
            .fold(force, |m, v| m.max(v.abs()));
        for d in 0..3 {
            let sum: f64 = unit.reactions.iter().map(|r| r[d]).sum();
            let inertia = mode.participation_factor[d] * mode.eigenvalue_rad2_per_s2;
            let error = (sum + inertia).abs();
            if error.is_nan() || error > 1.0e-5 * largest {
                return Err(format!(
                    "modo {}: reações não equilibram a inércia modal",
                    mode.index
                ));
            }
        }
    }
    let expected = solve(
        input,
        settings,
        modal,
        report.unit_responses.clone(),
        &result.cases,
        cancel,
    )
    .map_err(|e| format!("{e:?}"))?;
    if !same(&expected, report) {
        return Err("espectro, histórico ou envelope recalculado não confere".into());
    }
    Ok(())
}

/// Same structure and numbers up to rounding of the modal projections.
fn same(a: &DynamicReport, b: &DynamicReport) -> bool {
    fn close(a: &serde_json::Value, b: &serde_json::Value, scale: f64) -> bool {
        use serde_json::Value as V;
        match (a, b) {
            (V::Number(x), V::Number(y)) => match (x.as_f64(), y.as_f64()) {
                (Some(x), Some(y)) => (x - y).abs() <= 1.0e-7 * scale.max(x.abs()),
                _ => false,
            },
            (V::Array(x), V::Array(y)) => {
                let largest = x
                    .iter()
                    .filter_map(V::as_f64)
                    .fold(scale, |m, v| m.max(v.abs()));
                x.len() == y.len() && x.iter().zip(y).all(|(x, y)| close(x, y, largest))
            }
            (V::Object(x), V::Object(y)) => {
                x.len() == y.len()
                    && x.iter()
                        .all(|(k, v)| y.get(k).is_some_and(|w| close(v, w, scale)))
            }
            _ => a == b,
        }
    }
    match (serde_json::to_value(a), serde_json::to_value(b)) {
        (Ok(a), Ok(b)) => close(&a, &b, 0.0),
        _ => false,
    }
}
