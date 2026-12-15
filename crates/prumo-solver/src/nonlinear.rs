//! Geometric second order, elastic stability, imperfections and
//! state-dependent members and supports (PRU-026).
//!
//! The procedure is selected by `settings.nonlinear`; see
//! [`crate::nonlinear_contract`]. Every load case is a complete combination
//! solved from the unstressed initial state: nonlinear results are never
//! superposed. Results are delivered only when every case converged within
//! the declared criteria and no loss of stability was found; otherwise the
//! status is `not_converged`, `unstable`, `singular_mechanism` or `refused`,
//! the case results are cleared and only the path record remains. No
//! stiffness is ever added to obtain a solution: a slack tie or a released
//! contact is removed from the system, and a resulting mechanism is reported.
// Nodal loops index several parallel arrays (displacements, frames, DOF
// maps and local vectors) by the same node or DOF number; iterators over
// one of them would hide that correspondence.
#![allow(clippy::needless_range_loop)]

use crate::analysis::{
    self, DOF_LABELS, Discrete, axes_matrix, diagnostic, empty_result, error_member, error_node,
};
use crate::contract::*;
use crate::corotational::{CoBar, EndState, exp_so3, log_so3};
use crate::element::{AssembledBar, BarSegment, Element, SpanLoad, loads_before, local_stiffness};
use crate::geometric::{CondensedTangent, geometric_local, segment_fixed_end_forces};
use crate::nonlinear_contract::*;
use crate::sparse::{self, FactorOutcome, SymmetricTriplets};
use crate::stability;
use nalgebra::{DMatrix, DVector, Matrix3, Vector3};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};

pub const METHOD_FIRST_ORDER: &str = "Primeira ordem com conjunto ativo de barras e apoios unilaterais (equilíbrio na geometria inicial)";
pub const METHOD_PDELTA: &str = "Segunda ordem linearizada: K + Kg(N) com N iterado (ponto fixo) até os critérios; P-Δ global e P-δ pela subdivisão declarada; incrementos de carga proporcionais";
pub const METHOD_COROTATIONAL: &str = "Grandes deslocamentos e rotações com pequenas deformações: barra corrotacional, Newton-Raphson incremental-iterativo sob controle de carga (incremento sem convergência dividido ao meio até 10 vezes; tangente indefinida fora do equilíbrio substituída pela do início do incremento), tangente por diferenças centrais das forças internas";
pub const CRITERIA: &str = "Convergência quando, ao mesmo tempo: ‖R‖∞/‖F‖∞ ≤ force_tolerance (na formulação corotacional, ‖R‖∞ abaixo do piso de arredondamento 64·ε·EA·|x|máx/L₀ também é aceito, porque a corda vem da diferença de posições absolutas); ‖Δu‖∞/‖u‖∞ ≤ displacement_tolerance (rotações multiplicadas pelo maior comprimento de subelemento, para que translações e rotações tenham a mesma unidade); |Δuᵀ R| / |Δu₁ᵀ R₀| ≤ energy_tolerance. Estabilidade: a matriz tangente deve ser definida positiva (LDLᵀ sem pivotamento); perda dessa propriedade com a rigidez elástica definida positiva é instabilidade, e com ela singular é mecanismo.";

pub fn min_segments(input: &AnalysisInput) -> u32 {
    input.settings.nonlinear.as_ref().map_or(1, |n| {
        n.segments_per_member.clamp(1, MAX_SEGMENTS_PER_MEMBER)
    })
}

fn domain(formulation: GeometricFormulation) -> Vec<String> {
    let mut out = vec![
        "Barras: matriz geométrica consistente das funções cúbicas de Hermite (Euler-Bernoulli) com esforço normal constante por subelemento; o termo de torção (Wagner) usa o raio polar em relação ao centroide e supõe centro de cisalhamento no centroide (seção duplamente simétrica).".into(),
        "Não cobre flambagem lateral com torção (acoplamento flexão-torção por momentos), empenamento restringido, nem o efeito da deformação por cisalhamento na matriz geométrica (Timoshenko usa as mesmas funções).".into(),
        "Placas e cascas: sem matriz geométrica nesta etapa; modelos com cascas são recusados na análise não linear.".into(),
        "Cada caso é uma combinação completa resolvida a partir do estado inicial sem tensões; resultados não lineares não são superpostos. A sequência de etapas construtivas pertence à PRU-030.".into(),
        "Barras só tração, só compressão e cabos têm rigidez apenas axial; frouxas, não têm rigidez alguma. Apoios unilaterais ficam livres quando a reação mudaria de sentido.".into(),
        "A carga crítica elástica é ferramenta diagnóstica; nunca é resistência de cálculo.".into(),
    ];
    match formulation {
        GeometricFormulation::FirstOrder => {
            out.push("Primeira ordem: equilíbrio na geometria inicial, sem efeito de segunda ordem.".into())
        }
        GeometricFormulation::PDelta => out.push(
            "P-Δ linearizado: pequenos deslocamentos e rotações; o equilíbrio de momentos inclui o momento de segunda ordem Σ N·e × Δu. Dentro de cada subelemento o efeito N·δ não é recuperado nas estações intermediárias; refine a subdivisão.".into(),
        ),
        GeometricFormulation::Corotational => out.push(format!(
            "Corotacional: grandes deslocamentos e rotações, pequenas deformações e pequenas rotações locais (limite {MAX_LOCAL_ROTATION_RAD} rad por extremidade de subelemento, conferido). Cargas de vão viram forças nodais equivalentes de direção fixa calculadas na geometria inicial; binários aplicados são vetores globais fixos. Recusa excentricidades rígidas, liberações e molas de extremidade, ações térmicas, deformações impostas e recalques."
        )),
    }
    out
}

fn origin_ok(origin: &ImperfectionOrigin) -> bool {
    let ok = |t: &str| !t.trim().is_empty() && t.chars().count() <= MAX_JUSTIFICATION_CHARACTERS;
    ok(&origin.source) && ok(&origin.justification)
}

fn unit_horizontal(d: &[f64; 3]) -> bool {
    d.iter().all(|v| v.is_finite())
        && ((d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() - 1.0).abs() <= 1.0e-9
        && d[2].abs() <= 1.0e-9
}

/// Checks of the nonlinear settings and of what the formulation supports.
pub fn validate_nonlinear(input: &AnalysisInput, s: &NonlinearSettings) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let err = |code: &str, message: String| diagnostic(Severity::Error, code, message);
    if !(1..=MAX_SEGMENTS_PER_MEMBER).contains(&s.segments_per_member)
        || !(1..=MAX_LOAD_STEPS).contains(&s.load_steps)
        || !(1..=MAX_ITERATIONS).contains(&s.max_iterations)
        || !(1..=MAX_ACTIVE_SET_ITERATIONS).contains(&s.max_active_set_iterations)
        || [
            s.force_tolerance,
            s.displacement_tolerance,
            s.energy_tolerance,
        ]
        .iter()
        .any(|t| !(t.is_finite() && *t > 0.0 && *t < 1.0))
    {
        out.push(err("invalid_nonlinear_settings", format!("Análise não linear: subelementos 1 a {MAX_SEGMENTS_PER_MEMBER}, incrementos 1 a {MAX_LOAD_STEPS}, iterações 1 a {MAX_ITERATIONS}, trocas de conjunto ativo 1 a {MAX_ACTIVE_SET_ITERATIONS}; tolerâncias positivas, finitas e menores que 1.")));
    }
    if let Some(b) = &s.buckling
        && (!(1..=MAX_BUCKLING_MODES).contains(&b.modes)
            || !(1..=MAX_BUCKLING_ITERATIONS).contains(&b.max_iterations)
            || !(b.tolerance.is_finite() && b.tolerance > 0.0 && b.tolerance < 1.0e-2))
    {
        out.push(err("invalid_buckling_settings", format!("Flambagem: 1 a {MAX_BUCKLING_MODES} modos, 1 a {MAX_BUCKLING_ITERATIONS} iterações e tolerância positiva menor que 1e-2.")));
    }
    if !input.shells.is_empty() {
        out.push(err("nonlinear_shells_not_supported", "A análise não linear ainda não tem matriz geométrica de placas e cascas; o modelo com cascas é recusado em vez de tratar as cascas em primeira ordem.".into()));
    }
    if !input.coupling.is_empty() {
        // PRU-024 couplings (rigid links, constraint equations, diaphragms,
        // substructures) are not yet carried by the nonlinear numbering: the
        // geometric matrix would have to enter before K* = TᵀKT and the
        // co-rotational links would need finite rotations. Refused, never
        // dropped silently.
        out.push(err("nonlinear_coupling_not_supported", "A análise de segunda ordem ainda não incorpora vínculos rígidos, equações de vínculo, diafragmas nem subsistemas condensados (PRU-024); o modelo é recusado em vez de ignorar os vínculos.".into()));
    }
    let nodes: BTreeSet<&str> = input.nodes.iter().map(|n| n.id.as_str()).collect();
    let corot = s.formulation == GeometricFormulation::Corotational;
    let members: BTreeMap<&str, &Member> =
        input.members.iter().map(|m| (m.id.as_str(), m)).collect();
    for member in &input.members {
        let id = member.id.as_str();
        let axial = analysis::axial_only(member.behavior);
        if member.behavior != MemberBehavior::Truss && axial {
            if member
                .releases
                .iter()
                .any(|end| end.iter().any(|c| *c != EndCondition::Continuous))
            {
                out.push(error_member("state_member_release", id, format!("Barra '{id}' dependente do sentido do esforço com liberação ou mola de extremidade: só tem rigidez axial e articulada por definição.")));
            }
            if member.offsets_m.iter().flatten().any(|v| *v != 0.0) {
                out.push(error_member("state_member_offset", id, format!("Barra '{id}' dependente do sentido do esforço com excentricidade rígida: não suportado.")));
            }
        }
        if let MemberBehavior::Cable { pretension_n } = member.behavior
            && !(pretension_n.is_finite() && pretension_n >= 0.0)
        {
            out.push(error_member(
                "invalid_pretension",
                id,
                format!("Cabo '{id}': pré-tensão finita e não negativa (N)."),
            ));
        }
        if corot
            && !axial
            && member
                .releases
                .iter()
                .any(|end| end.iter().any(|c| *c != EndCondition::Continuous))
        {
            out.push(error_member("corotational_release_not_supported", id, format!("Barra '{id}': liberações e molas de extremidade não são suportadas pela formulação corotacional. Use P-Δ ou modele a articulação explicitamente.")));
        }
        if corot && member.offsets_m.iter().flatten().any(|v| *v != 0.0) {
            out.push(error_member("corotational_offset_not_supported", id, format!("Barra '{id}': excentricidade rígida não suportada pela formulação corotacional.")));
        }
    }
    for case in &input.load_cases {
        for load in &case.loads {
            match load {
                Load::Distributed {
                    member,
                    frame,
                    start_n_per_m,
                    end_n_per_m,
                } => {
                    if let Some(m) = members.get(member.as_str())
                        && m.behavior != MemberBehavior::Truss
                        && analysis::axial_only(m.behavior)
                    {
                        let transverse = *frame == LoadFrame::Global
                            || [start_n_per_m, end_n_per_m]
                                .iter()
                                .any(|w| w[1] != 0.0 || w[2] != 0.0);
                        if transverse {
                            out.push(error_member("truss_transverse_load", member, format!("Caso '{}': barra '{member}' só axial não recebe carga transversal no vão.", case.id)));
                        }
                    }
                }
                Load::Point { member, .. } => {
                    if let Some(m) = members.get(member.as_str())
                        && m.behavior != MemberBehavior::Truss
                        && analysis::axial_only(m.behavior)
                    {
                        out.push(error_member("truss_transverse_load", member, format!("Caso '{}': barra '{member}' só axial não recebe carga pontual no vão.", case.id)));
                    }
                }
                Load::Thermal { member, .. } | Load::ImposedStrain { member, .. } => {
                    if corot {
                        out.push(error_member("corotational_strain_load_not_supported", member, format!("Caso '{}': ação térmica ou deformação imposta não é suportada pela formulação corotacional.", case.id)));
                    }
                    if let Some(m) = members.get(member.as_str())
                        && m.behavior != MemberBehavior::Truss
                        && analysis::axial_only(m.behavior)
                    {
                        out.push(error_member("state_member_strain_load", member, format!("Caso '{}': deformação imposta em barra dependente do sentido do esforço não é suportada; use a pré-tensão do cabo.", case.id)));
                    }
                }
                Load::SupportDisplacement { node, .. } if corot => {
                    out.push(error_node("corotational_support_displacement_not_supported", node, format!("Caso '{}': recalque imposto não é suportado pela formulação corotacional.", case.id)));
                }
                _ => {}
            }
        }
    }
    if s.imperfections.len() > MAX_IMPERFECTIONS {
        out.push(err(
            "too_many_imperfections",
            format!("No máximo {MAX_IMPERFECTIONS} imperfeições."),
        ));
    }
    for imperfection in &s.imperfections {
        match imperfection {
            Imperfection::GlobalSway {
                direction,
                ratio,
                origin,
            }
            | Imperfection::NotionalLoads {
                direction,
                ratio,
                origin,
            } => {
                if !unit_horizontal(direction) || !(ratio.is_finite() && ratio.abs() <= 0.1) {
                    out.push(err("invalid_imperfection", "Desaprumo ou carga nocional: direção unitária horizontal (componente Z nula) e razão finita com |razão| ≤ 0,1.".into()));
                }
                if !origin_ok(origin) {
                    out.push(err("imperfection_without_origin", "Toda imperfeição exige fonte e justificativa registradas; o motor não presume valor normativo.".into()));
                }
            }
            Imperfection::MemberBow {
                member,
                amplitude_m,
                origin,
                ..
            } => {
                match members.get(member.as_str()) {
                    None => out.push(error_member(
                        "unknown_member",
                        member,
                        format!("Imperfeição em barra inexistente '{member}'."),
                    )),
                    Some(m) => {
                        if analysis::segment_count(m, min_segments(input)) < 2 {
                            out.push(error_member("bow_without_internal_nodes", member, format!("Arqueamento inicial da barra '{member}' exige barra de pórtico com ao menos 2 subelementos.")));
                        }
                    }
                }
                if !(amplitude_m.is_finite() && amplitude_m.abs() <= 1.0) {
                    out.push(error_member(
                        "invalid_imperfection",
                        member,
                        "Amplitude de arqueamento finita, até 1 m em módulo.".into(),
                    ));
                }
                if !origin_ok(origin) {
                    out.push(err("imperfection_without_origin", "Toda imperfeição exige fonte e justificativa registradas; o motor não presume valor normativo.".into()));
                }
            }
            Imperfection::Modal {
                mode,
                amplitude_m,
                origin,
            } => {
                let available = s.buckling.as_ref().map_or(0, |b| b.modes);
                if *mode == 0 || *mode > available {
                    out.push(err("modal_imperfection_without_mode", format!("Imperfeição modal do modo {mode}: solicite a análise de flambagem com ao menos esse número de modos.")));
                }
                if !(amplitude_m.is_finite() && amplitude_m.abs() <= 1.0) {
                    out.push(err(
                        "invalid_imperfection",
                        "Amplitude modal finita, até 1 m em módulo.".into(),
                    ));
                }
                if !origin_ok(origin) {
                    out.push(err("imperfection_without_origin", "Toda imperfeição exige fonte e justificativa registradas; o motor não presume valor normativo.".into()));
                }
            }
        }
    }
    if let Some(monitor) = &s.monitor
        && (!nodes.contains(monitor.node.as_str()) || monitor.dof >= 6)
    {
        out.push(err(
            "invalid_monitor",
            "Grau monitorado: nó existente e grau de 0 a 5.".into(),
        ));
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Slot {
    Inactive,
    Free(usize),
    Prescribed(usize),
}

#[derive(Clone)]
struct Numbering {
    slots: Vec<[Slot; 6]>,
    free: usize,
    prescribed: usize,
    active: Vec<[bool; 2]>,
}

impl Numbering {
    fn global(&self, slot: Slot) -> Option<usize> {
        match slot {
            Slot::Free(k) => Some(k),
            Slot::Prescribed(k) => Some(self.free + k),
            Slot::Inactive => None,
        }
    }
}

#[derive(Clone, PartialEq)]
struct ActiveSet {
    members: Vec<bool>,
    engaged: Vec<[bool; 6]>,
}

/// Per-case geometry (input plus imperfections).
struct Geometry {
    positions: Vec<Vector3<f64>>,
    bars: Vec<AssembledBar>,
}

struct Ctx<'a> {
    input: &'a AnalysisInput,
    s: &'a NonlinearSettings,
    model: &'a Discrete<'a>,
    frames: Vec<Matrix3<f64>>,
    conditions: Vec<[SupportCondition; 6]>,
    /// Input member index of each element.
    member_of: Vec<usize>,
    node_index: BTreeMap<&'a str, usize>,
    cancel: &'a AtomicBool,
    pivot_tolerance: f64,
}

/// Outcome of one equilibrium solution at a load factor.
enum Solve {
    Converged(Box<State>),
    NotConverged(Metrics),
    Unstable(Option<Diagnostic>),
    Mechanism(Option<Diagnostic>),
    LimitExceeded(Diagnostic),
    Cancelled,
}

#[derive(Clone, Copy, Default)]
struct Metrics {
    iterations: u32,
    force: f64,
    displacement: f64,
    energy: f64,
}

/// Converged state of the discrete system.
#[derive(Clone)]
struct State {
    numbering: Numbering,
    /// Global translation and rotation vector per discrete node.
    u: Vec<[f64; 6]>,
    /// Co-rotational node rotations (identity otherwise).
    rotations: Vec<Matrix3<f64>>,
    /// Axial force per element (0 when inactive).
    axial: Vec<f64>,
    /// Local end forces per element (full, local axes), zero when inactive.
    local_forces: Vec<[f64; 12]>,
    /// Translation of flexible end minus start per element (global).
    chord: Vec<Vector3<f64>>,
    /// Node-frame residual f_int − F (reactions at restrained dofs).
    reaction_frame: Vec<[f64; 6]>,
    /// Applied equivalent nodal load at the load factor (global, per node,
    /// without notional) and the notional forces.
    applied: Vec<[f64; 6]>,
    notional: Vec<Vector3<f64>>,
    metrics: Metrics,
    max_local_rotation: f64,
}

/// Largest absolute value; NaN if any entry is not finite (`f64::max` would
/// silently drop a NaN and let a broken state pass a tolerance).
fn norm_inf(v: &[f64]) -> f64 {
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
fn displacement_change(delta: &[f64], total: &[f64], length: f64) -> f64 {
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

fn characteristic_length(geometry: &Geometry) -> f64 {
    geometry
        .bars
        .iter()
        .fold(0.0_f64, |m, b| m.max(b.bar.length))
        .max(f64::MIN_POSITIVE)
}

fn ratio(a: f64, b: f64) -> f64 {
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

/// Rebuilds the bar segments on displaced node positions: chord, length and
/// local axes follow the imperfect geometry; span loads keep their global
/// direction; offsets and end conditions are kept.
fn rebuild(model: &Discrete, positions: &[Vector3<f64>]) -> Option<Vec<AssembledBar>> {
    let mut bars = Vec::with_capacity(model.elements.len());
    for element in &model.elements {
        let old = &element.bar;
        let a = positions[old.nodes[0]] + old.offsets[0];
        let b = positions[old.nodes[1]] + old.offsets[1];
        let length = (b - a).norm();
        if !(length.is_finite() && length > 1.0e-9) {
            return None;
        }
        let x = (b - a) / length;
        let y_old: Vector3<f64> = old.rotation.row(1).transpose();
        let y = (y_old - x * x.dot(&y_old)).normalize();
        let z = x.cross(&y);
        let rotation = Matrix3::from_rows(&[x.transpose(), y.transpose(), z.transpose()]);
        let map = rotation * old.rotation.transpose();
        let scale = length / old.length;
        let loads = old
            .loads
            .iter()
            .map(|case| {
                case.iter()
                    .map(|load| match *load {
                        SpanLoad::Linear { w0, w1 } => SpanLoad::Linear {
                            w0: map * w0,
                            w1: map * w1,
                        },
                        SpanLoad::Point { at, force, moment } => SpanLoad::Point {
                            at: at * scale,
                            force: map * force,
                            moment: map * moment,
                        },
                        strain @ SpanLoad::Strain { .. } => strain,
                    })
                    .collect()
            })
            .collect();
        let bar = BarSegment {
            label: old.label.clone(),
            nodes: old.nodes,
            kind: old.kind,
            props: old.props,
            length,
            rotation,
            offsets: old.offsets,
            ends: old.ends,
            loads,
        };
        bars.push(AssembledBar::new(bar).ok()?);
    }
    Some(bars)
}

impl Ctx<'_> {
    fn member(&self, element: usize) -> &Member {
        &self.input.members[self.member_of[element]]
    }

    fn pretension(&self, element: usize) -> f64 {
        match self.member(element).behavior {
            MemberBehavior::Cable { pretension_n } => pretension_n,
            _ => 0.0,
        }
    }

    fn polar_over_area(bar: &BarSegment) -> f64 {
        (bar.props.iy + bar.props.iz) / bar.props.area
    }

    fn numbering(&self, bars: &[AssembledBar], set: &ActiveSet) -> Numbering {
        let n = self.model.positions.len();
        let mut active = vec![[false; 2]; n];
        for (e, bar) in bars.iter().enumerate() {
            if !set.members[self.member_of[e]] {
                continue;
            }
            for (node, coupling) in bar.nodes().iter().zip(bar.coupling()) {
                active[*node][0] |= coupling[0];
                active[*node][1] |= coupling[1];
            }
        }
        for (i, condition) in self.conditions.iter().enumerate() {
            for (dof, c) in condition.iter().enumerate() {
                if let SupportCondition::Spring { .. } = c {
                    active[i][dof / 3] = true;
                }
            }
        }
        let mut slots = vec![[Slot::Inactive; 6]; n];
        let (mut free, mut prescribed) = (0, 0);
        for i in 0..n {
            for dof in 0..6 {
                if !active[i][dof / 3] {
                    continue;
                }
                let restrained = match self.conditions[i][dof] {
                    SupportCondition::Fixed => true,
                    SupportCondition::Unilateral { .. } => set.engaged[i][dof],
                    _ => false,
                };
                slots[i][dof] = if restrained {
                    prescribed += 1;
                    Slot::Prescribed(prescribed - 1)
                } else {
                    free += 1;
                    Slot::Free(free - 1)
                };
            }
        }
        Numbering {
            slots,
            free,
            prescribed,
            active,
        }
    }

    /// Node-frame load vector of the input nodal loads, global per node.
    fn nodal_loads(&self, case: usize) -> Vec<[f64; 6]> {
        let mut out = vec![[0.0; 6]; self.model.positions.len()];
        for load in &self.input.load_cases[case].loads {
            if let Load::Nodal {
                node,
                force_n,
                moment_nm,
            } = load
            {
                let i = self.node_index[node.as_str()];
                for k in 0..3 {
                    out[i][k] += force_n[k];
                    out[i][3 + k] += moment_nm[k];
                }
            }
        }
        out
    }

    fn notional(&self, applied: &[[f64; 6]]) -> Vec<Vector3<f64>> {
        let mut out = vec![Vector3::zeros(); applied.len()];
        for imperfection in &self.s.imperfections {
            if let Imperfection::NotionalLoads {
                direction, ratio, ..
            } = imperfection
            {
                let d = Vector3::from(*direction);
                for (i, a) in applied.iter().enumerate() {
                    out[i] += d * (ratio * (-a[2]).max(0.0));
                }
            }
        }
        out
    }

    /// Prescribed values (node frame) at the load factor.
    fn prescribed(&self, case: usize, lambda: f64) -> BTreeMap<(usize, usize), f64> {
        let mut out = BTreeMap::new();
        for load in &self.input.load_cases[case].loads {
            if let Load::SupportDisplacement { node, dof, value } = load {
                out.insert((self.node_index[node.as_str()], *dof), lambda * value);
            }
        }
        out
    }

    fn to_frame(&self, node: usize, v: &[f64; 6]) -> [f64; 6] {
        let f = self.frames[node] * Vector3::new(v[0], v[1], v[2]);
        let m = self.frames[node] * Vector3::new(v[3], v[4], v[5]);
        [f.x, f.y, f.z, m.x, m.y, m.z]
    }

    fn to_global(&self, node: usize, v: &[f64; 6]) -> [f64; 6] {
        let f = self.frames[node].transpose() * Vector3::new(v[0], v[1], v[2]);
        let m = self.frames[node].transpose() * Vector3::new(v[3], v[4], v[5]);
        [f.x, f.y, f.z, m.x, m.y, m.z]
    }

    fn frame_block(&self, nodes: &[usize]) -> DMatrix<f64> {
        let mut b = DMatrix::zeros(6 * nodes.len(), 6 * nodes.len());
        for (k, node) in nodes.iter().enumerate() {
            for g in 0..2 {
                b.view_mut((6 * k + 3 * g, 6 * k + 3 * g), (3, 3))
                    .copy_from(&self.frames[*node]);
            }
        }
        b
    }

    fn element_map(&self, numbering: &Numbering, nodes: &[usize]) -> Vec<Option<usize>> {
        nodes
            .iter()
            .flat_map(|n| (0..6).map(move |d| (n, d)))
            .map(|(n, d)| numbering.global(numbering.slots[*n][d]))
            .collect()
    }

    fn check_memory(&self, k: &SymmetricTriplets) -> Option<Diagnostic> {
        let order = sparse::reverse_cuthill_mckee(k);
        let mut inverse = vec![0; k.size()];
        for (new, &old) in order.iter().enumerate() {
            inverse[old] = new;
        }
        let entries = sparse::profile_entries(&sparse::profile(k, &inverse));
        let memory = (entries as u64) * 8 + (k.nonzeros() as u64) * 64 + (k.size() as u64) * 8 * 64;
        (memory > self.input.settings.max_memory_bytes).then(|| {
            diagnostic(
                Severity::Error,
                "memory_limit_exceeded",
                format!(
                    "Memória estimada da fatoração ({memory} bytes) acima do limite de {} bytes.",
                    self.input.settings.max_memory_bytes
                ),
            )
        })
    }

    /// Factors the free tangent; on failure classifies mechanism or instability.
    /// The large error variant carries the full outcome of the case and is
    /// returned once per failed factorization, so boxing brings no gain.
    #[allow(clippy::result_large_err)]
    fn factor(
        &self,
        kff: &SymmetricTriplets,
        elastic_spd: impl FnOnce() -> bool,
        has_geometric: bool,
        describe: &dyn Fn(usize) -> (String, String),
    ) -> Result<sparse::SkylineFactor, Solve> {
        if kff.size() > self.input.settings.max_dofs {
            return Err(Solve::LimitExceeded(diagnostic(
                Severity::Error,
                "dof_limit_exceeded",
                format!(
                    "O modelo tem {} equações livres, acima do limite de {}.",
                    kff.size(),
                    self.input.settings.max_dofs
                ),
            )));
        }
        if let Some(d) = self.check_memory(kff) {
            return Err(Solve::LimitExceeded(d));
        }
        let order = sparse::reverse_cuthill_mckee(kff);
        match sparse::factor(kff, order, self.pivot_tolerance, 1, self.cancel) {
            FactorOutcome::Factored(f) => Ok(f),
            FactorOutcome::Cancelled => Err(Solve::Cancelled),
            FactorOutcome::Singular(pivots) => {
                let located = pivots.first().map(|p| {
                    let (node, dof) = describe(p.equation);
                    let mut components: Vec<(usize, f64)> = p
                        .mode
                        .iter()
                        .copied()
                        .enumerate()
                        .filter(|(_, v)| v.abs() > 1.0e-6)
                        .collect();
                    components.sort_by(|a, b| b.1.abs().total_cmp(&a.1.abs()).then(a.0.cmp(&b.0)));
                    let mode = components
                        .into_iter()
                        .take(12)
                        .map(|(eq, value)| {
                            let (node, dof) = describe(eq);
                            ModeComponent { node, dof, value }
                        })
                        .collect();
                    (node, dof, p.relative_pivot, mode)
                });
                let unstable = has_geometric && elastic_spd();
                let diag = located.map(|(node, dof, pivot, mode)| Diagnostic {
                    severity: Severity::Error,
                    code: if unstable { "tangent_not_positive_definite" } else { "singular_mechanism" }.into(),
                    message: if unstable {
                        format!("Pivô não positivo (d/K = {pivot:.3e}) da matriz tangente no nó '{node}', grau {dof}, com a rigidez elástica definida positiva: ponto limite, bifurcação ou carga acima da crítica. Nenhum resultado foi aceito.")
                    } else {
                        format!("Pivô nulo (d/K = {pivot:.3e}) no nó '{node}', grau {dof}: mecanismo com o conjunto ativo atual (por exemplo, tirante frouxo ou apoio unilateral solto). Nenhuma rigidez foi acrescentada.")
                    },
                    node: Some(node),
                    member: None,
                    dof: Some(dof),
                    mode,
                    constraint: None,
                });
                Err(if unstable {
                    Solve::Unstable(diag)
                } else {
                    Solve::Mechanism(diag)
                })
            }
        }
    }

    fn describer<'b>(
        &'b self,
        numbering: &'b Numbering,
    ) -> impl Fn(usize) -> (String, String) + 'b {
        let mut owner = vec![(0usize, 0usize); numbering.free + numbering.prescribed];
        for (i, slots) in numbering.slots.iter().enumerate() {
            for (d, slot) in slots.iter().enumerate() {
                if let Some(g) = numbering.global(*slot) {
                    owner[g] = (i, d);
                }
            }
        }
        move |eq: usize| {
            let (node, dof) = owner.get(eq).copied().unwrap_or((0, 0));
            (self.model.labels[node].clone(), DOF_LABELS[dof].into())
        }
    }
}

// ---------------------------------------------------------------------------
// Small-displacement formulations (first order and P-Δ).

struct SmallElement {
    ct: CondensedTangent,
    /// Local fixed-end forces (full) at the load factor.
    fef: crate::element::Vector12,
}

impl Ctx<'_> {
    fn small_elements(
        &self,
        geometry: &Geometry,
        set: &ActiveSet,
        axial: &[f64],
        geometric: bool,
        case: usize,
        lambda: f64,
    ) -> Option<Vec<Option<SmallElement>>> {
        let mut out = Vec::with_capacity(geometry.bars.len());
        for (e, bar) in geometry.bars.iter().enumerate() {
            if !set.members[self.member_of[e]] {
                out.push(None);
                continue;
            }
            let b = &bar.bar;
            let mut local = local_stiffness(&b.props, b.length, b.kind);
            if geometric {
                local += geometric_local(b.kind, b.length, axial[e], Self::polar_over_area(b));
            }
            let ct = CondensedTangent::new(b, &local)?;
            let fef = segment_fixed_end_forces(b, case, self.pretension(e)) * lambda;
            out.push(Some(SmallElement { ct, fef }));
        }
        Some(out)
    }

    fn element_global_u(bar: &AssembledBar, u: &[[f64; 6]]) -> DVector<f64> {
        let mut v = DVector::zeros(12);
        for (k, node) in bar.bar.nodes.iter().enumerate() {
            for d in 0..6 {
                v[6 * k + d] = u[*node][d];
            }
        }
        v
    }

    /// Internal forces f_int (global, per node) and the per-element axial
    /// force, local end forces and chord translation.
    #[allow(clippy::type_complexity)]
    fn small_forces(
        &self,
        geometry: &Geometry,
        elements: &[Option<SmallElement>],
        u: &[[f64; 6]],
    ) -> (Vec<[f64; 6]>, Vec<f64>, Vec<[f64; 12]>, Vec<Vector3<f64>>) {
        let n = u.len();
        let mut f = vec![[0.0; 6]; n];
        let mut axial = vec![0.0; elements.len()];
        let mut local_forces = vec![[0.0; 12]; elements.len()];
        let mut chord = vec![Vector3::zeros(); elements.len()];
        for (e, element) in elements.iter().enumerate() {
            let Some(element) = element else { continue };
            let bar = &geometry.bars[e];
            let t = DMatrix::from_column_slice(12, 12, bar.transformation.as_slice());
            let a = &t * Self::element_global_u(bar, u);
            let (d, forces) = element.ct.recover(&a, &element.fef);
            // Node-side forces: condensed system Tᵀ(K_c a + f_c).
            let fc = &element.ct.k * &a + element.ct.fixed_end_forces(&element.fef);
            let g = t.transpose() * fc;
            for (k, node) in bar.bar.nodes.iter().enumerate() {
                for dof in 0..6 {
                    f[*node][dof] += g[6 * k + dof];
                }
            }
            axial[e] = (forces[6] - forces[0]) / 2.0;
            local_forces[e].copy_from_slice(forces.as_slice());
            let du = Vector3::new(d[6] - d[0], d[7] - d[1], d[8] - d[2]);
            chord[e] = bar.bar.rotation.transpose() * du;
        }
        for (i, condition) in self.conditions.iter().enumerate() {
            let local = self.to_frame(i, &u[i]);
            let mut spring = [0.0; 6];
            let mut any = false;
            for (dof, c) in condition.iter().enumerate() {
                if let SupportCondition::Spring { stiffness_si } = c {
                    spring[dof] = stiffness_si * local[dof];
                    any = true;
                }
            }
            if any {
                let g = self.to_global(i, &spring);
                for dof in 0..6 {
                    f[i][dof] += g[dof];
                }
            }
        }
        (f, axial, local_forces, chord)
    }

    /// Equivalent nodal loads (global, without notional) for the elements.
    fn small_applied(
        &self,
        geometry: &Geometry,
        elements: &[Option<SmallElement>],
        nodal: &[[f64; 6]],
        lambda: f64,
    ) -> Vec<[f64; 6]> {
        let mut out: Vec<[f64; 6]> = nodal.iter().map(|v| v.map(|x| x * lambda)).collect();
        for (e, element) in elements.iter().enumerate() {
            let Some(element) = element else { continue };
            let bar = &geometry.bars[e];
            let t = DMatrix::from_column_slice(12, 12, bar.transformation.as_slice());
            let g = t.transpose() * element.ct.fixed_end_forces(&element.fef);
            for (k, node) in bar.bar.nodes.iter().enumerate() {
                for dof in 0..6 {
                    out[*node][dof] -= g[6 * k + dof];
                }
            }
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn solve_small(
        &self,
        geometry: &Geometry,
        set: &ActiveSet,
        case: usize,
        lambda: f64,
        geometric: bool,
        start: &[[f64; 6]],
    ) -> Solve {
        let numbering = self.numbering(&geometry.bars, set);
        let n = geometry.positions.len();
        let nodal = self.nodal_loads(case);
        let prescribed = self.prescribed(case, lambda);
        let describe = self.describer(&numbering);
        let mut u: Vec<[f64; 6]> = start.to_vec();
        // Restrained and inactive degrees take their prescribed values.
        let restrain = |u: &mut Vec<[f64; 6]>| {
            for i in 0..n {
                let mut local = self.to_frame(i, &u[i]);
                for dof in 0..6 {
                    match numbering.slots[i][dof] {
                        Slot::Prescribed(_) => {
                            local[dof] = prescribed.get(&(i, dof)).copied().unwrap_or(0.0)
                        }
                        Slot::Inactive => local[dof] = 0.0,
                        Slot::Free(_) => {}
                    }
                }
                u[i] = self.to_global(i, &local);
            }
        };
        restrain(&mut u);
        let Some(first) = self.small_elements(
            geometry,
            set,
            &vec![0.0; geometry.bars.len()],
            false,
            case,
            lambda,
        ) else {
            return Solve::Mechanism(None);
        };
        let (_, mut axial, _, _) = self.small_forces(geometry, &first, &u);
        let mut previous_residual: Option<Vec<f64>> = None;
        let mut energy_reference = None;
        let mut metrics = Metrics::default();
        for iteration in 1..=self.s.max_iterations {
            if self.cancel.load(Ordering::Acquire) {
                return Solve::Cancelled;
            }
            let Some(elements) =
                self.small_elements(geometry, set, &axial, geometric, case, lambda)
            else {
                return Solve::Mechanism(None);
            };
            // Assembly of the free tangent.
            let mut kff = SymmetricTriplets::new(numbering.free);
            for (e, element) in elements.iter().enumerate() {
                let Some(element) = element else { continue };
                let bar = &geometry.bars[e];
                let t = DMatrix::from_column_slice(12, 12, bar.transformation.as_slice());
                let b = self.frame_block(&bar.bar.nodes);
                let k = &b * (t.transpose() * &element.ct.k * &t) * b.transpose();
                let map = self.element_map(&numbering, &bar.bar.nodes);
                for (r, gr) in map.iter().enumerate() {
                    let Some(gr) = gr else { continue };
                    for (c, gc) in map.iter().enumerate() {
                        let Some(gc) = gc else { continue };
                        if gr <= gc && *gc < numbering.free {
                            kff.add_upper(*gr, *gc, 0.5 * (k[(r, c)] + k[(c, r)]));
                        }
                    }
                }
            }
            for (i, condition) in self.conditions.iter().enumerate() {
                for (dof, c) in condition.iter().enumerate() {
                    if let (SupportCondition::Spring { stiffness_si }, Slot::Free(g)) =
                        (c, numbering.slots[i][dof])
                    {
                        kff.add_upper(g, g, *stiffness_si);
                    }
                }
            }
            // Right-hand side: F − f_int(u with free degrees at zero).
            let mut base = u.clone();
            for i in 0..n {
                let mut local = self.to_frame(i, &base[i]);
                for dof in 0..6 {
                    if let Slot::Free(_) = numbering.slots[i][dof] {
                        local[dof] = 0.0;
                    }
                }
                base[i] = self.to_global(i, &local);
            }
            let (f0, _, _, _) = self.small_forces(geometry, &elements, &base);
            let nodal_scaled: Vec<[f64; 6]> = nodal.iter().map(|v| v.map(|x| x * lambda)).collect();
            let applied = self.small_applied(geometry, &elements, &nodal, lambda);
            let notional = self.notional(&applied);
            let mut rhs = vec![0.0; numbering.free];
            for i in 0..n {
                let mut ext = nodal_scaled[i];
                for k in 0..3 {
                    ext[k] += notional[i][k];
                }
                let ext = self.to_frame(i, &ext);
                let f = self.to_frame(i, &f0[i]);
                for dof in 0..6 {
                    if let Slot::Free(g) = numbering.slots[i][dof] {
                        rhs[g] = ext[dof] - f[dof];
                    }
                }
            }
            let elastic = || {
                let Some(plain) = self.small_elements(geometry, set, &axial, false, case, lambda)
                else {
                    return false;
                };
                let mut k0 = SymmetricTriplets::new(numbering.free);
                for (e, element) in plain.iter().enumerate() {
                    let Some(element) = element else { continue };
                    let bar = &geometry.bars[e];
                    let t = DMatrix::from_column_slice(12, 12, bar.transformation.as_slice());
                    let b = self.frame_block(&bar.bar.nodes);
                    let k = &b * (t.transpose() * &element.ct.k * &t) * b.transpose();
                    let map = self.element_map(&numbering, &bar.bar.nodes);
                    for (r, gr) in map.iter().enumerate() {
                        let Some(gr) = gr else { continue };
                        for (c, gc) in map.iter().enumerate() {
                            let Some(gc) = gc else { continue };
                            if gr <= gc && *gc < numbering.free {
                                k0.add_upper(*gr, *gc, 0.5 * (k[(r, c)] + k[(c, r)]));
                            }
                        }
                    }
                }
                for (i, condition) in self.conditions.iter().enumerate() {
                    for (dof, c) in condition.iter().enumerate() {
                        if let (SupportCondition::Spring { stiffness_si }, Slot::Free(g)) =
                            (c, numbering.slots[i][dof])
                        {
                            k0.add_upper(g, g, *stiffness_si);
                        }
                    }
                }
                let order = sparse::reverse_cuthill_mckee(&k0);
                matches!(
                    sparse::factor(&k0, order, self.pivot_tolerance, 1, &AtomicBool::new(false)),
                    FactorOutcome::Factored(_)
                )
            };
            let factor = match self.factor(&kff, elastic, geometric, &describe) {
                Ok(f) => f,
                Err(outcome) => return outcome,
            };
            let solution = factor.solve(&rhs);
            let mut next = base.clone();
            for i in 0..n {
                let mut local = self.to_frame(i, &next[i]);
                for dof in 0..6 {
                    if let Slot::Free(g) = numbering.slots[i][dof] {
                        local[dof] = solution[g];
                    }
                }
                next[i] = self.to_global(i, &local);
            }
            if next.iter().flatten().any(|v| !v.is_finite()) {
                return Solve::NotConverged(metrics);
            }
            // Residual at the new state with the updated axial forces.
            let Some(probe) = self.small_elements(geometry, set, &axial, false, case, lambda)
            else {
                return Solve::Mechanism(None);
            };
            let (_, new_axial, _, _) = self.small_forces(geometry, &probe, &next);
            let Some(updated) =
                self.small_elements(geometry, set, &new_axial, geometric, case, lambda)
            else {
                return Solve::Mechanism(None);
            };
            let (f_int, _, local_forces, chord) = self.small_forces(geometry, &updated, &next);
            let applied = self.small_applied(geometry, &updated, &nodal, lambda);
            let notional = self.notional(&applied);
            let mut residual = vec![0.0; numbering.free];
            let mut equivalent = vec![0.0; numbering.free];
            let mut reaction_frame = vec![[0.0; 6]; n];
            for i in 0..n {
                let mut ext = nodal_scaled[i];
                let mut eq = applied[i];
                for k in 0..3 {
                    ext[k] += notional[i][k];
                    eq[k] += notional[i][k];
                }
                let ext = self.to_frame(i, &ext);
                let eq = self.to_frame(i, &eq);
                let f = self.to_frame(i, &f_int[i]);
                let local_u = self.to_frame(i, &next[i]);
                for dof in 0..6 {
                    match numbering.slots[i][dof] {
                        Slot::Free(g) => {
                            residual[g] = f[dof] - ext[dof];
                            equivalent[g] = eq[dof];
                            if let SupportCondition::Spring { stiffness_si } =
                                self.conditions[i][dof]
                            {
                                reaction_frame[i][dof] = -stiffness_si * local_u[dof];
                            }
                        }
                        Slot::Prescribed(_) => reaction_frame[i][dof] = f[dof] - ext[dof],
                        Slot::Inactive => {}
                    }
                }
            }
            let delta: Vec<f64> = (0..n)
                .flat_map(|i| (0..6).map(move |d| (i, d)))
                .map(|(i, d)| next[i][d] - u[i][d])
                .collect();
            let force = ratio(norm_inf(&residual), norm_inf(&equivalent));
            let displacement = displacement_change(
                &delta,
                &next.iter().flatten().copied().collect::<Vec<_>>(),
                characteristic_length(geometry),
            );
            let previous = previous_residual.clone().unwrap_or_else(|| {
                // R(u₀) on the free degrees: −(F − f_int(u₀)).
                let mut r = vec![0.0; numbering.free];
                let (f_start, _, _, _) = self.small_forces(geometry, &elements, &u);
                for i in 0..n {
                    let mut ext = nodal_scaled[i];
                    for k in 0..3 {
                        ext[k] += notional[i][k];
                    }
                    let ext = self.to_frame(i, &ext);
                    let f = self.to_frame(i, &f_start[i]);
                    for dof in 0..6 {
                        if let Slot::Free(g) = numbering.slots[i][dof] {
                            r[g] = f[dof] - ext[dof];
                        }
                    }
                }
                r
            });
            let mut delta_free = vec![0.0; numbering.free];
            for i in 0..n {
                let local_new = self.to_frame(i, &next[i]);
                let local_old = self.to_frame(i, &u[i]);
                for dof in 0..6 {
                    if let Slot::Free(g) = numbering.slots[i][dof] {
                        delta_free[g] = local_new[dof] - local_old[dof];
                    }
                }
            }
            let work = delta_free
                .iter()
                .zip(&previous)
                .map(|(a, b)| a * b)
                .sum::<f64>()
                .abs();
            let reference = *energy_reference.get_or_insert(work);
            let energy = if reference > 0.0 {
                work / reference
            } else {
                0.0
            };
            metrics = Metrics {
                iterations: iteration,
                force,
                displacement,
                energy: if iteration == 1 && reference > 0.0 {
                    1.0
                } else {
                    energy
                },
            };
            u = next;
            axial = new_axial;
            previous_residual = Some(residual);
            if metrics.force <= self.s.force_tolerance
                && metrics.displacement <= self.s.displacement_tolerance
                && metrics.energy <= self.s.energy_tolerance
            {
                return Solve::Converged(Box::new(State {
                    numbering: numbering.clone(),
                    u,
                    rotations: vec![Matrix3::identity(); n],
                    axial,
                    local_forces,
                    chord,
                    reaction_frame,
                    applied,
                    notional,
                    metrics,
                    max_local_rotation: 0.0,
                }));
            }
        }
        Solve::NotConverged(metrics)
    }
}

// ---------------------------------------------------------------------------
// Co-rotational formulation.

impl Ctx<'_> {
    fn co_bars(&self, geometry: &Geometry) -> Vec<CoBar> {
        geometry
            .bars
            .iter()
            .map(|b| CoBar::new(b.bar.kind, b.bar.props, b.bar.length, b.bar.rotation))
            .collect()
    }

    /// Dead equivalent nodal loads at full load (initial geometry, global).
    fn co_applied(&self, geometry: &Geometry, case: usize) -> Vec<[f64; 6]> {
        let mut out = self.nodal_loads(case);
        for bar in &geometry.bars {
            let g = bar.fixed_end_forces(case);
            for (k, node) in bar.bar.nodes.iter().enumerate() {
                for dof in 0..6 {
                    out[*node][dof] -= g[6 * k + dof];
                }
            }
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn solve_corotational(
        &self,
        geometry: &Geometry,
        bars: &[CoBar],
        set: &ActiveSet,
        case: usize,
        lambda: f64,
        start_u: &[[f64; 6]],
        start_r: &[Matrix3<f64>],
    ) -> Solve {
        let numbering = self.numbering(&geometry.bars, set);
        let n = geometry.positions.len();
        let describe = self.describer(&numbering);
        let full = self.co_applied(geometry, case);
        let applied: Vec<[f64; 6]> = full.iter().map(|v| v.map(|x| x * lambda)).collect();
        let notional = self.notional(&applied);
        let mut positions: Vec<Vector3<f64>> = (0..n)
            .map(|i| {
                geometry.positions[i] + Vector3::new(start_u[i][0], start_u[i][1], start_u[i][2])
            })
            .collect();
        let mut rotations = start_r.to_vec();
        // Released (inactive) degrees and restrained degrees keep zero increments.
        let mut energy_reference = None;
        let mut last_delta: Option<Vec<f64>> = None;
        let mut metrics = Metrics::default();
        let mut ext = vec![0.0; numbering.free];
        for i in 0..n {
            let mut e = applied[i];
            for k in 0..3 {
                e[k] += notional[i][k];
            }
            let e = self.to_frame(i, &e);
            for dof in 0..6 {
                if let Slot::Free(g) = numbering.slots[i][dof] {
                    ext[g] = e[dof];
                }
            }
        }
        let scale = norm_inf(&ext);
        let mut start_factor: Option<sparse::SkylineFactor> = None;
        for evaluation in 0..=self.s.max_iterations {
            if self.cancel.load(Ordering::Acquire) {
                return Solve::Cancelled;
            }
            // Internal forces and tangent at the current state.
            let mut f_int = vec![[0.0; 6]; n];
            let mut kff = SymmetricTriplets::new(numbering.free);
            let mut axial = vec![0.0; bars.len()];
            let mut local_forces = vec![[0.0; 12]; bars.len()];
            let mut max_local: f64 = 0.0;
            for (e, bar) in bars.iter().enumerate() {
                if !set.members[self.member_of[e]] {
                    continue;
                }
                let [ia, ib] = geometry.bars[e].bar.nodes;
                let a = EndState {
                    position: positions[ia],
                    rotation: rotations[ia],
                };
                let b = EndState {
                    position: positions[ib],
                    rotation: rotations[ib],
                };
                let pretension = lambda * self.pretension(e);
                let forces = bar.forces(&a, &b, pretension);
                max_local = max_local.max(forces.max_local_rotation);
                axial[e] = forces.local[6];
                let fef = crate::element::fixed_end_forces(
                    &geometry.bars[e].bar.props,
                    geometry.bars[e].bar.length,
                    geometry.bars[e].bar.kind,
                    &geometry.bars[e].bar.loads[case],
                ) * lambda;
                for k in 0..12 {
                    local_forces[e][k] = forces.local[k] + fef[k];
                }
                for (k, node) in [ia, ib].iter().enumerate() {
                    for dof in 0..6 {
                        f_int[*node][dof] += forces.global[6 * k + dof];
                    }
                }
                let kt = bar.tangent(&a, &b, pretension);
                let kd = DMatrix::from_column_slice(12, 12, kt.as_slice());
                let block = self.frame_block(&[ia, ib]);
                let k = &block * kd * block.transpose();
                let map = self.element_map(&numbering, &[ia, ib]);
                for (r, gr) in map.iter().enumerate() {
                    let Some(gr) = gr else { continue };
                    for (c, gc) in map.iter().enumerate() {
                        let Some(gc) = gc else { continue };
                        if gr <= gc && *gc < numbering.free {
                            kff.add_upper(*gr, *gc, k[(r, c)]);
                        }
                    }
                }
            }
            let mut u = vec![[0.0; 6]; n];
            for i in 0..n {
                let t = positions[i] - geometry.positions[i];
                let r = log_so3(&rotations[i]);
                u[i] = [t.x, t.y, t.z, r.x, r.y, r.z];
            }
            for (i, condition) in self.conditions.iter().enumerate() {
                let local = self.to_frame(i, &u[i]);
                let mut spring = [0.0; 6];
                for (dof, c) in condition.iter().enumerate() {
                    if let SupportCondition::Spring { stiffness_si } = c {
                        spring[dof] = stiffness_si * local[dof];
                        if let Slot::Free(g) = numbering.slots[i][dof] {
                            kff.add_upper(g, g, *stiffness_si);
                        }
                    }
                }
                let g = self.to_global(i, &spring);
                for dof in 0..6 {
                    f_int[i][dof] += g[dof];
                }
            }
            let mut residual = vec![0.0; numbering.free];
            let mut reaction_frame = vec![[0.0; 6]; n];
            for i in 0..n {
                let f = self.to_frame(i, &f_int[i]);
                let mut e = applied[i];
                for k in 0..3 {
                    e[k] += notional[i][k];
                }
                let e = self.to_frame(i, &e);
                let local_u = self.to_frame(i, &u[i]);
                for dof in 0..6 {
                    match numbering.slots[i][dof] {
                        Slot::Free(g) => {
                            residual[g] = f[dof] - e[dof];
                            if let SupportCondition::Spring { stiffness_si } =
                                self.conditions[i][dof]
                            {
                                reaction_frame[i][dof] = -stiffness_si * local_u[dof];
                            }
                        }
                        Slot::Prescribed(_) => reaction_frame[i][dof] = f[dof] - e[dof],
                        Slot::Inactive => {}
                    }
                }
            }
            let force = ratio(norm_inf(&residual), scale);
            if let Some(delta) = &last_delta {
                metrics.force = force;
                metrics.displacement = displacement_change(
                    delta,
                    &u.iter().flatten().copied().collect::<Vec<_>>(),
                    characteristic_length(geometry),
                );
            } else {
                metrics.force = force;
            }
            let elastic = || {
                // Elastic stiffness of the active set on the initial geometry.
                let Some(plain) = self.small_elements(
                    geometry,
                    set,
                    &vec![0.0; geometry.bars.len()],
                    false,
                    case,
                    lambda,
                ) else {
                    return false;
                };
                let mut k0 = SymmetricTriplets::new(numbering.free);
                for (e, element) in plain.iter().enumerate() {
                    let Some(element) = element else { continue };
                    let bar = &geometry.bars[e];
                    let t = DMatrix::from_column_slice(12, 12, bar.transformation.as_slice());
                    let b = self.frame_block(&bar.bar.nodes);
                    let k = &b * (t.transpose() * &element.ct.k * &t) * b.transpose();
                    let map = self.element_map(&numbering, &bar.bar.nodes);
                    for (r, gr) in map.iter().enumerate() {
                        let Some(gr) = gr else { continue };
                        for (c, gc) in map.iter().enumerate() {
                            let Some(gc) = gc else { continue };
                            if gr <= gc && *gc < numbering.free {
                                k0.add_upper(*gr, *gc, 0.5 * (k[(r, c)] + k[(c, r)]));
                            }
                        }
                    }
                }
                for (i, condition) in self.conditions.iter().enumerate() {
                    for (dof, c) in condition.iter().enumerate() {
                        if let (SupportCondition::Spring { stiffness_si }, Slot::Free(g)) =
                            (c, numbering.slots[i][dof])
                        {
                            k0.add_upper(g, g, *stiffness_si);
                        }
                    }
                }
                let order = sparse::reverse_cuthill_mckee(&k0);
                matches!(
                    sparse::factor(&k0, order, self.pivot_tolerance, 1, &AtomicBool::new(false)),
                    FactorOutcome::Factored(_)
                )
            };
            // Round-off floor of the internal forces: the chord is the
            // difference of absolute positions, so a bar carries an error of
            // about ε·EA·|x|/L₀ whatever the load; a tolerance below that
            // floor could never be met and is replaced by the floor.
            let extent = positions.iter().fold(0.0_f64, |m, p| m.max(p.amax()));
            let floor = 64.0
                * f64::EPSILON
                * bars.iter().fold(0.0_f64, |m, b| {
                    m.max(b.props.e * b.props.area * extent.max(b.l0) / b.l0)
                });
            let force_met = norm_inf(&residual) <= (self.s.force_tolerance * scale).max(floor);
            let converged_now = force_met
                && (last_delta.is_none()
                    || (metrics.displacement <= self.s.displacement_tolerance
                        && metrics.energy <= self.s.energy_tolerance));
            if converged_now && force.is_finite() {
                if max_local > MAX_LOCAL_ROTATION_RAD {
                    return Solve::NotConverged(Metrics {
                        iterations: u32::MAX,
                        ..metrics
                    });
                }
                // Stability is judged at the equilibrium state only: the
                // tangent there must be positive definite.
                if evaluation > 0
                    && let Err(outcome) = self.factor(&kff, elastic, true, &describe)
                {
                    return outcome;
                }
                let mut chord = vec![Vector3::zeros(); bars.len()];
                for (e, bar) in geometry.bars.iter().enumerate() {
                    let [ia, ib] = bar.bar.nodes;
                    chord[e] = (positions[ib] - geometry.positions[ib])
                        - (positions[ia] - geometry.positions[ia]);
                }
                return Solve::Converged(Box::new(State {
                    numbering: numbering.clone(),
                    u,
                    rotations,
                    axial,
                    local_forces,
                    chord,
                    reaction_frame,
                    applied,
                    notional,
                    metrics,
                    max_local_rotation: max_local,
                }));
            }
            if evaluation == self.s.max_iterations || !force.is_finite() {
                break;
            }
            // The start state of an increment is the previous equilibrium (dead
            // loads do not change the tangent): a tangent that is not
            // positive definite there is a real loss of stability. Away from
            // equilibrium, an iterate may have an indefinite tangent without
            // meaning anything physical; the iteration then continues with
            // the tangent of the start state (modified Newton), and stability
            // is checked again at the converged state.
            let mut fresh = match self.factor(&kff, elastic, true, &describe) {
                Ok(f) => Some(f),
                Err(outcome @ (Solve::Cancelled | Solve::LimitExceeded(_))) => return outcome,
                Err(outcome) => {
                    if start_factor.is_none() {
                        return outcome;
                    }
                    None
                }
            };
            if start_factor.is_none() {
                start_factor = fresh.take();
            }
            let Some(factor) = fresh.as_ref().or(start_factor.as_ref()) else {
                return Solve::NotConverged(metrics);
            };
            let rhs: Vec<f64> = residual.iter().map(|r| -r).collect();
            let solution = factor.solve(&rhs);
            let work = solution
                .iter()
                .zip(&residual)
                .map(|(a, b)| a * b)
                .sum::<f64>()
                .abs();
            let reference = *energy_reference.get_or_insert(work);
            metrics.energy = if reference > 0.0 {
                work / reference
            } else {
                0.0
            };
            metrics.iterations = evaluation + 1;
            let mut delta = vec![0.0; 6 * n];
            for i in 0..n {
                let mut local = [0.0; 6];
                for dof in 0..6 {
                    if let Slot::Free(g) = numbering.slots[i][dof] {
                        local[dof] = solution[g];
                    }
                }
                let g = self.to_global(i, &local);
                delta[6 * i..6 * i + 6].copy_from_slice(&g);
                positions[i] += Vector3::new(g[0], g[1], g[2]);
                rotations[i] = exp_so3(&Vector3::new(g[3], g[4], g[5])) * rotations[i];
            }
            if delta.iter().any(|v| !v.is_finite()) {
                break;
            }
            last_delta = Some(delta);
        }
        Solve::NotConverged(metrics)
    }
}

// ---------------------------------------------------------------------------
// Case driver.

enum Formulation3 {
    Small(bool),
    Corotational,
}

struct CaseRun {
    report: NonlinearCaseReport,
    result: Option<CaseResult>,
    status: AnalysisStatus,
}

impl Ctx<'_> {
    fn initial_set(&self) -> ActiveSet {
        ActiveSet {
            members: vec![true; self.input.members.len()],
            engaged: self
                .conditions
                .iter()
                .map(|c| c.map(|x| matches!(x, SupportCondition::Unilateral { .. })))
                .collect(),
        }
    }

    /// Updates the active set from a converged state; returns the number of changes.
    fn update_set(
        &self,
        geometry: &Geometry,
        state: &State,
        set: &mut ActiveSet,
        lambda: f64,
        corot: bool,
    ) -> u32 {
        let mut changes = 0;
        let force_scale = state
            .applied
            .iter()
            .flatten()
            .fold(0.0_f64, |m, v| m.max(v.abs()))
            .max(1.0);
        let tol = 1.0e-9 * force_scale;
        for (m, member) in self.input.members.iter().enumerate() {
            let (tension_only, compression_only, pretension) = match member.behavior {
                MemberBehavior::TensionOnly => (true, false, 0.0),
                MemberBehavior::CompressionOnly => (false, true, 0.0),
                MemberBehavior::Cable { pretension_n } => (true, false, pretension_n * lambda),
                _ => continue,
            };
            let elements: Vec<usize> = (0..self.member_of.len())
                .filter(|e| self.member_of[*e] == m)
                .collect();
            let n = if set.members[m] {
                elements
                    .iter()
                    .map(|e| state.axial[*e])
                    .fold(f64::INFINITY, f64::min)
            } else {
                // Trial force of the slack bar from the end displacements.
                elements
                    .iter()
                    .map(|e| {
                        let bar = &geometry.bars[*e].bar;
                        let [ia, ib] = bar.nodes;
                        let elongation = if corot {
                            let pa = geometry.positions[ia]
                                + Vector3::new(state.u[ia][0], state.u[ia][1], state.u[ia][2]);
                            let pb = geometry.positions[ib]
                                + Vector3::new(state.u[ib][0], state.u[ib][1], state.u[ib][2]);
                            (pb - pa).norm() - bar.length
                        } else {
                            let x: Vector3<f64> = bar.rotation.row(0).transpose();
                            x.dot(&Vector3::new(
                                state.u[ib][0] - state.u[ia][0],
                                state.u[ib][1] - state.u[ia][1],
                                state.u[ib][2] - state.u[ia][2],
                            ))
                        };
                        bar.props.e * bar.props.area * elongation / bar.length + pretension
                    })
                    .fold(f64::INFINITY, f64::min)
            };
            let wanted = if tension_only {
                if set.members[m] { n >= -tol } else { n > tol }
            } else if compression_only {
                if set.members[m] { n <= tol } else { n < -tol }
            } else {
                true
            };
            if wanted != set.members[m] {
                set.members[m] = wanted;
                changes += 1;
            }
        }
        let displacement_scale = state
            .u
            .iter()
            .flat_map(|v| v[..3].iter())
            .fold(0.0_f64, |m, v| m.max(v.abs()));
        for (i, condition) in self.conditions.iter().enumerate() {
            for (dof, c) in condition.iter().enumerate() {
                let SupportCondition::Unilateral { prevents_positive } = c else {
                    continue;
                };
                let sense = if *prevents_positive { 1.0 } else { -1.0 };
                let local_u = self.to_frame(i, &state.u[i]);
                let engaged = set.engaged[i][dof];
                let wanted = if engaged {
                    // The support only pushes against the prevented sense.
                    state.reaction_frame[i][dof] * sense <= tol
                } else {
                    // Re-engage when the released degree penetrates the contact.
                    local_u[dof] * sense > 1.0e-12 * displacement_scale.max(1.0e-12)
                };
                if wanted != engaged {
                    set.engaged[i][dof] = wanted;
                    changes += 1;
                }
            }
        }
        changes
    }

    #[allow(clippy::too_many_arguments)]
    fn solve_at(
        &self,
        formulation: &Formulation3,
        geometry: &Geometry,
        bars: &[CoBar],
        set: &ActiveSet,
        case: usize,
        lambda: f64,
        start: &State,
    ) -> Solve {
        match formulation {
            Formulation3::Small(geometric) => {
                self.solve_small(geometry, set, case, lambda, *geometric, &start.u)
            }
            Formulation3::Corotational => self.solve_corotational(
                geometry,
                bars,
                set,
                case,
                lambda,
                &start.u,
                &start.rotations,
            ),
        }
    }

    fn zero_state(&self, n: usize) -> State {
        State {
            numbering: Numbering {
                slots: Vec::new(),
                free: 0,
                prescribed: 0,
                active: Vec::new(),
            },
            u: vec![[0.0; 6]; n],
            rotations: vec![Matrix3::identity(); n],
            axial: Vec::new(),
            local_forces: Vec::new(),
            chord: Vec::new(),
            reaction_frame: Vec::new(),
            applied: Vec::new(),
            notional: Vec::new(),
            metrics: Metrics::default(),
            max_local_rotation: 0.0,
        }
    }

    /// Incremental path with active-set iterations at each increment.
    #[allow(clippy::type_complexity)]
    fn path(
        &self,
        formulation: &Formulation3,
        geometry: &Geometry,
        case: usize,
        steps: u32,
        record: bool,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> (
        NonlinearState,
        f64,
        Vec<StepRecord>,
        Option<(State, ActiveSet)>,
    ) {
        let n = geometry.positions.len();
        let bars = match formulation {
            Formulation3::Corotational => self.co_bars(geometry),
            Formulation3::Small(_) => Vec::new(),
        };
        let corot = matches!(formulation, Formulation3::Corotational);
        let mut set = self.initial_set();
        let mut last = self.zero_state(n);
        let mut reached = 0.0;
        let mut records = Vec::new();
        let case_id = &self.input.load_cases[case].id;
        // Nominal increments 1/steps; an increment that does not converge is
        // halved (from the last equilibrium) up to MAX_INCREMENT_CUTS times in
        // the case, and every attempt is recorded.
        let mut nominal = 1_u32;
        let mut target = 1.0 / f64::from(steps);
        let mut cuts = 0_u32;
        'increments: while nominal <= steps {
            let lambda = target;
            let mut changes_total = 0;
            let mut accepted = None;
            for _ in 0..self.s.max_active_set_iterations {
                match self.solve_at(formulation, geometry, &bars, &set, case, lambda, &last) {
                    Solve::Converged(state) => {
                        let changes = self.update_set(geometry, &state, &mut set, lambda, corot);
                        changes_total += changes;
                        if changes == 0 {
                            accepted = Some(*state);
                            break;
                        }
                    }
                    Solve::NotConverged(metrics) => {
                        let outside = metrics.iterations == u32::MAX;
                        if record {
                            records.push(StepRecord {
                                load_factor: lambda,
                                iterations: if outside { 0 } else { metrics.iterations },
                                force_residual: metrics.force,
                                displacement_change: metrics.displacement,
                                energy_ratio: metrics.energy,
                                active_set_changes: changes_total,
                                converged: false,
                                monitored_value: None,
                            });
                        }
                        if outside {
                            diagnostics.push(diagnostic(Severity::Error, "local_rotation_outside_domain", format!("Caso '{case_id}', fator {lambda:.4}: rotação local de subelemento acima de {MAX_LOCAL_ROTATION_RAD} rad; fora do domínio da barra corotacional. Aumente a subdivisão.")));
                            return (NonlinearState::OutsideDomain, reached, records, None);
                        }
                        if cuts < MAX_INCREMENT_CUTS {
                            cuts += 1;
                            target = reached + 0.5 * (lambda - reached);
                            continue 'increments;
                        }
                        diagnostics.push(diagnostic(Severity::Error, "not_converged", format!("Caso '{case_id}', fator de carga {lambda:.4}: sem convergência em {} iterações (força {:.3e}, deslocamento {:.3e}, energia {:.3e}), depois de {cuts} divisões do incremento. Nenhum resultado final foi aceito.", self.s.max_iterations, metrics.force, metrics.displacement, metrics.energy)));
                        return (NonlinearState::NotConverged, reached, records, None);
                    }
                    Solve::Unstable(d) => {
                        diagnostics.extend(d);
                        diagnostics.push(diagnostic(Severity::Error, "loss_of_stability", format!("Caso '{case_id}': perda de estabilidade entre os fatores de carga {reached:.4} e {lambda:.4} (matriz tangente não definida positiva). Nenhum resultado final foi aceito.")));
                        return (NonlinearState::Unstable, reached, records, None);
                    }
                    Solve::Mechanism(d) => {
                        diagnostics.extend(d);
                        return (NonlinearState::Mechanism, reached, records, None);
                    }
                    Solve::LimitExceeded(d) => {
                        diagnostics.push(d);
                        return (NonlinearState::NotConverged, reached, records, None);
                    }
                    Solve::Cancelled => return (NonlinearState::Cancelled, reached, records, None),
                }
            }
            let Some(state) = accepted else {
                diagnostics.push(diagnostic(Severity::Error, "active_set_not_converged", format!("Caso '{case_id}', fator {lambda:.4}: o conjunto de barras e apoios ativos não se estabilizou em {} trocas. Nenhum resultado final foi aceito.", self.s.max_active_set_iterations)));
                return (NonlinearState::NotConverged, reached, records, None);
            };
            if record {
                let monitored_value = self.s.monitor.as_ref().map(|m| {
                    let i = self.node_index[m.node.as_str()];
                    state.u[i][m.dof]
                });
                records.push(StepRecord {
                    load_factor: lambda,
                    iterations: state.metrics.iterations,
                    force_residual: state.metrics.force,
                    displacement_change: state.metrics.displacement,
                    energy_ratio: state.metrics.energy,
                    active_set_changes: changes_total,
                    converged: true,
                    monitored_value,
                });
            }
            reached = lambda;
            last = state;
            let goal = f64::from(nominal) / f64::from(steps);
            if lambda >= goal - 1.0e-12 * goal {
                nominal += 1;
            }
            target = f64::from(nominal.min(steps)) / f64::from(steps);
        }
        if cuts > 0 {
            diagnostics.push(diagnostic(Severity::Warning, "increment_cut", format!("Caso '{case_id}': {cuts} incrementos foram divididos ao meio por falta de convergência; o caminho registrado mostra todas as tentativas.")));
        }
        (
            NonlinearState::Converged,
            reached,
            records,
            Some((last, set)),
        )
    }

    /// Linearized buckling about the first-order state of the case.
    fn buckling(
        &self,
        geometry: &Geometry,
        state: &State,
        set: &ActiveSet,
        settings: &BucklingSettings,
    ) -> (BucklingReport, Vec<Vec<Vector3<f64>>>) {
        let numbering = &state.numbering;
        let mut k = SymmetricTriplets::new(numbering.free);
        let mut b = SymmetricTriplets::new(numbering.free);
        let mut compressed = false;
        for (e, bar) in geometry.bars.iter().enumerate() {
            if !set.members[self.member_of[e]] {
                continue;
            }
            let seg = &bar.bar;
            let n = state.axial[e];
            compressed |= n < 0.0;
            let k_local = local_stiffness(&seg.props, seg.length, seg.kind);
            let g_local = geometric_local(seg.kind, seg.length, n, Self::polar_over_area(seg));
            // Condensation with the elastic stiffness; Kg condensed with the
            // same released degrees (linear eigenproblem in the node-side dofs).
            let (Some(ck), Some(ckg)) = (
                CondensedTangent::new(seg, &k_local),
                CondensedTangent::new(seg, &(k_local + g_local)),
            ) else {
                continue;
            };
            let t = DMatrix::from_column_slice(12, 12, bar.transformation.as_slice());
            let block = self.frame_block(&seg.nodes);
            let ke = &block * (t.transpose() * &ck.k * &t) * block.transpose();
            let kt = &block * (t.transpose() * &ckg.k * &t) * block.transpose();
            let map = self.element_map(numbering, &seg.nodes);
            for (r, gr) in map.iter().enumerate() {
                let Some(gr) = gr else { continue };
                for (c, gc) in map.iter().enumerate() {
                    let Some(gc) = gc else { continue };
                    if gr <= gc && *gc < numbering.free {
                        k.add_upper(*gr, *gc, 0.5 * (ke[(r, c)] + ke[(c, r)]));
                        // B = −Kg = K − (K + Kg).
                        let kg = 0.5 * (kt[(r, c)] + kt[(c, r)]) - 0.5 * (ke[(r, c)] + ke[(c, r)]);
                        b.add_upper(*gr, *gc, -kg);
                    }
                }
            }
        }
        for (i, condition) in self.conditions.iter().enumerate() {
            for (dof, c) in condition.iter().enumerate() {
                if let (SupportCondition::Spring { stiffness_si }, Slot::Free(g)) =
                    (c, numbering.slots[i][dof])
                {
                    k.add_upper(g, g, *stiffness_si);
                }
            }
        }
        let outcome = if compressed {
            stability::buckling(&k, &b, settings, self.pivot_tolerance, self.cancel)
        } else {
            stability::EigenOutcome {
                state: BucklingState::NoCompression,
                iterations: 0,
                positive: Vec::new(),
                negative: None,
                sturm_check_passed: false,
            }
        };
        let describe = self.describer(numbering);
        let factors: Vec<f64> = outcome.positive.iter().map(|(l, _)| *l).collect();
        let multiplicity = stability::multiplicities(&factors);
        let mut shapes = Vec::new();
        let modes = outcome
            .positive
            .iter()
            .enumerate()
            .map(|(index, (lambda, vector))| {
                // Node translations (global) of the mode.
                let n = geometry.positions.len();
                let mut translations = vec![Vector3::zeros(); n];
                for i in 0..n {
                    let mut local = [0.0; 6];
                    for dof in 0..6 {
                        if let Slot::Free(g) = numbering.slots[i][dof] {
                            local[dof] = vector[g];
                        }
                    }
                    let g = self.to_global(i, &local);
                    translations[i] = Vector3::new(g[0], g[1], g[2]);
                }
                let max_t = translations.iter().fold(0.0_f64, |m, v| m.max(v.norm()));
                let max_all = vector.iter().fold(0.0_f64, |m, v| m.max(v.abs()));
                let scale = if max_t > 1.0e-12 * max_all {
                    max_t
                } else {
                    max_all.max(f64::MIN_POSITIVE)
                };
                shapes.push(translations.iter().map(|t| t / scale).collect());
                let mut components: Vec<(usize, f64)> = vector
                    .iter()
                    .map(|v| v / scale)
                    .enumerate()
                    .filter(|(_, v)| v.abs() > 1.0e-6)
                    .collect();
                components.sort_by(|a, b| b.1.abs().total_cmp(&a.1.abs()).then(a.0.cmp(&b.0)));
                BucklingMode {
                    index: index as u32 + 1,
                    load_factor: *lambda,
                    multiplicity: multiplicity[index],
                    shape: components
                        .into_iter()
                        .take(12)
                        .map(|(eq, value)| {
                            let (node, dof) = describe(eq);
                            ModeComponent { node, dof, value }
                        })
                        .collect(),
                }
            })
            .collect();
        (
            BucklingReport {
                state: outcome.state,
                method: stability::METHOD.into(),
                iterations: outcome.iterations,
                modes,
                negative_factor: outcome.negative,
                sturm_check_passed: outcome.sturm_check_passed,
                lateral_torsional_covered: false,
                usable_as_resistance: false,
            },
            shapes,
        )
    }

    fn sway_and_bows(&self, positions: &mut [Vector3<f64>]) -> Vec<AppliedImperfection> {
        let mut applied = Vec::new();
        let base = positions[..self.model.user_nodes]
            .iter()
            .map(|p| p.z)
            .fold(f64::INFINITY, f64::min);
        for imperfection in &self.s.imperfections {
            match imperfection {
                Imperfection::GlobalSway {
                    direction,
                    ratio,
                    origin,
                } => {
                    let d = Vector3::from(*direction);
                    let mut largest: f64 = 0.0;
                    for p in positions.iter_mut() {
                        let offset = d * (ratio * (p.z - base));
                        largest = largest.max(offset.norm());
                        *p += offset;
                    }
                    applied.push(AppliedImperfection {
                        kind: "global_sway".into(),
                        amplitude: *ratio,
                        source: origin.source.clone(),
                        justification: origin.justification.clone(),
                        largest_effect: largest,
                    });
                }
                Imperfection::MemberBow {
                    member,
                    axis,
                    amplitude_m,
                    origin,
                } => {
                    let Some(mm) = self.model.members.iter().find(|m| m.member.id == *member)
                    else {
                        continue;
                    };
                    let direction: Vector3<f64> = match axis {
                        BowAxis::Y => mm.rotation.row(1).transpose(),
                        BowAxis::Z => mm.rotation.row(2).transpose(),
                    };
                    let count = mm.segments.len();
                    let mut largest: f64 = 0.0;
                    for k in 1..count {
                        let node = self.model.elements[mm.segments[k]].bar.nodes[0];
                        let s = k as f64 / count as f64;
                        let offset = direction * (amplitude_m * (std::f64::consts::PI * s).sin());
                        largest = largest.max(offset.norm());
                        positions[node] += offset;
                    }
                    applied.push(AppliedImperfection {
                        kind: "member_bow".into(),
                        amplitude: *amplitude_m,
                        source: origin.source.clone(),
                        justification: origin.justification.clone(),
                        largest_effect: largest,
                    });
                }
                _ => {}
            }
        }
        applied
    }

    fn run_case(&self, case: usize, diagnostics: &mut Vec<Diagnostic>) -> CaseRun {
        let case_id = self.input.load_cases[case].id.clone();
        let mut report = NonlinearCaseReport {
            case: case_id.clone(),
            state: NonlinearState::NotConverged,
            load_factor_reached: 0.0,
            steps: Vec::new(),
            members: Vec::new(),
            supports: Vec::new(),
            imperfections: Vec::new(),
            buckling: None,
            first_order_max_translation_m: None,
            max_translation_m: None,
            amplification: None,
            max_local_rotation_rad: None,
            second_order_moment_nm: [0.0; 3],
            nodes: Vec::new(),
            segments: Vec::new(),
        };
        let fail = |report: NonlinearCaseReport, status| CaseRun {
            report,
            result: None,
            status,
        };
        let mut positions = self.model.positions.clone();
        report.imperfections = self.sway_and_bows(&mut positions);
        let Some(bars) = rebuild(self.model, &positions) else {
            diagnostics.push(diagnostic(
                Severity::Error,
                "imperfection_degenerate",
                format!("Caso '{case_id}': a geometria imperfeita degenera uma barra."),
            ));
            report.state = NonlinearState::OutsideDomain;
            return fail(report, AnalysisStatus::Refused);
        };
        let mut geometry = Geometry { positions, bars };
        let formulation = self.s.formulation;
        // First-order reference (amplification and buckling).
        let needs_reference =
            formulation != GeometricFormulation::FirstOrder || self.s.buckling.is_some();
        let mut first_order_max = None;
        if needs_reference {
            let mut scratch = Vec::new();
            let (state, _, _, solution) = self.path(
                &Formulation3::Small(false),
                &geometry,
                case,
                1,
                false,
                &mut scratch,
            );
            if let (NonlinearState::Converged, Some((reference, set))) = (state, solution) {
                first_order_max = Some(
                    reference.u[..self.model.user_nodes]
                        .iter()
                        .map(|v| Vector3::new(v[0], v[1], v[2]).norm())
                        .fold(0.0_f64, f64::max),
                );
                if let Some(settings) = &self.s.buckling {
                    let (buckling, shapes) = self.buckling(&geometry, &reference, &set, settings);
                    match buckling.state {
                        BucklingState::NotConverged => {
                            diagnostics.push(diagnostic(Severity::Error, "buckling_not_converged", format!("Caso '{case_id}': a análise de flambagem não convergiu ou a conferência de Sturm falhou; a estabilidade não pode ser afirmada e nenhum resultado foi aceito.")));
                            report.buckling = Some(buckling);
                            report.state = NonlinearState::NotConverged;
                            return fail(report, AnalysisStatus::NotConverged);
                        }
                        BucklingState::Mechanism => {
                            report.buckling = Some(buckling);
                            report.state = NonlinearState::Mechanism;
                            return fail(report, AnalysisStatus::SingularMechanism);
                        }
                        _ => {}
                    }
                    if let Some(first) = buckling.modes.first()
                        && first.load_factor <= 1.0
                    {
                        diagnostics.push(diagnostic(Severity::Error, "load_above_elastic_critical", format!("Caso '{case_id}': fator crítico elástico λ₁ = {:.4} ≤ 1; a carga do caso está acima da carga crítica elástica. Nenhum resultado foi aceito.", first.load_factor)));
                        report.buckling = Some(buckling);
                        report.state = NonlinearState::Unstable;
                        return fail(report, AnalysisStatus::Unstable);
                    }
                    if !buckling.lateral_torsional_covered {
                        let bending =
                            self.input
                                .members
                                .iter()
                                .any(|m| m.behavior == MemberBehavior::Frame)
                                && reference.local_forces.iter().any(|f| {
                                    f[4].abs() + f[5].abs() + f[10].abs() + f[11].abs() > 0.0
                                });
                        if bending {
                            diagnostics.push(diagnostic(Severity::Warning, "lateral_torsional_buckling_not_covered", format!("Caso '{case_id}': há barras fletidas no estado de referência; a flambagem lateral com torção não é coberta pela formulação e os fatores críticos podem estar contra a segurança para esse modo.")));
                        }
                    }
                    // Modal imperfections from the perfect structure.
                    let mut modal = false;
                    for imperfection in &self.s.imperfections {
                        if let Imperfection::Modal {
                            mode,
                            amplitude_m,
                            origin,
                        } = imperfection
                        {
                            let Some(shape) = shapes.get(*mode as usize - 1) else {
                                diagnostics.push(diagnostic(Severity::Error, "modal_imperfection_unavailable", format!("Caso '{case_id}': o modo {mode} não foi encontrado; a imperfeição modal não pode ser aplicada.")));
                                report.buckling = Some(buckling);
                                report.state = NonlinearState::NotConverged;
                                return fail(report, AnalysisStatus::NotConverged);
                            };
                            for (p, t) in geometry.positions.iter_mut().zip(shape) {
                                *p += t * *amplitude_m;
                            }
                            report.imperfections.push(AppliedImperfection {
                                kind: format!("modal_{mode}"),
                                amplitude: *amplitude_m,
                                source: origin.source.clone(),
                                justification: origin.justification.clone(),
                                largest_effect: amplitude_m.abs(),
                            });
                            modal = true;
                        }
                    }
                    if modal {
                        let Some(bars) = rebuild(self.model, &geometry.positions) else {
                            report.state = NonlinearState::OutsideDomain;
                            return fail(report, AnalysisStatus::Refused);
                        };
                        geometry.bars = bars;
                    }
                    report.buckling = Some(buckling);
                }
            } else if self.s.buckling.is_some() {
                report.buckling = Some(BucklingReport {
                    state: if state == NonlinearState::Mechanism {
                        BucklingState::Mechanism
                    } else {
                        BucklingState::NotConverged
                    },
                    method: stability::METHOD.into(),
                    iterations: 0,
                    modes: Vec::new(),
                    negative_factor: None,
                    sturm_check_passed: false,
                    lateral_torsional_covered: false,
                    usable_as_resistance: false,
                });
            }
        }
        report.first_order_max_translation_m = first_order_max;
        let kind = match formulation {
            GeometricFormulation::FirstOrder => Formulation3::Small(false),
            GeometricFormulation::PDelta => Formulation3::Small(true),
            GeometricFormulation::Corotational => Formulation3::Corotational,
        };
        let (state, reached, steps, solution) =
            self.path(&kind, &geometry, case, self.s.load_steps, true, diagnostics);
        report.state = state;
        report.load_factor_reached = reached;
        report.steps = steps;
        let Some((state, set)) = solution else {
            let status = match report.state {
                NonlinearState::Unstable => AnalysisStatus::Unstable,
                NonlinearState::Mechanism => AnalysisStatus::SingularMechanism,
                NonlinearState::Cancelled => AnalysisStatus::Cancelled,
                NonlinearState::OutsideDomain => AnalysisStatus::Refused,
                _ => AnalysisStatus::NotConverged,
            };
            return fail(report, status);
        };
        let (case_result, nodes, segments, second) =
            self.outputs(&geometry, &state, &set, case, formulation);
        report.max_translation_m = Some(
            state.u[..self.model.user_nodes]
                .iter()
                .map(|v| Vector3::new(v[0], v[1], v[2]).norm())
                .fold(0.0_f64, f64::max),
        );
        report.amplification = match (report.max_translation_m, first_order_max) {
            (Some(a), Some(b)) if b > 0.0 => Some(a / b),
            _ => None,
        };
        if formulation == GeometricFormulation::Corotational {
            report.max_local_rotation_rad = Some(state.max_local_rotation);
        }
        report.second_order_moment_nm = second;
        report.members = self
            .input
            .members
            .iter()
            .enumerate()
            .filter(|(_, m)| {
                matches!(
                    m.behavior,
                    MemberBehavior::TensionOnly
                        | MemberBehavior::CompressionOnly
                        | MemberBehavior::Cable { .. }
                )
            })
            .map(|(index, m)| MemberActivity {
                member: m.id.clone(),
                behavior: match m.behavior {
                    MemberBehavior::TensionOnly => "tension_only".into(),
                    MemberBehavior::CompressionOnly => "compression_only".into(),
                    _ => "cable".into(),
                },
                active: set.members[index],
                axial_force_n: if set.members[index] {
                    (0..self.member_of.len())
                        .filter(|e| self.member_of[*e] == index)
                        .map(|e| state.axial[e])
                        .next()
                        .unwrap_or(0.0)
                } else {
                    0.0
                },
            })
            .collect();
        for (i, condition) in self.conditions.iter().enumerate() {
            for (dof, c) in condition.iter().enumerate() {
                if let SupportCondition::Unilateral { .. } = c {
                    let local_u = self.to_frame(i, &state.u[i]);
                    let engaged = set.engaged[i][dof];
                    report.supports.push(SupportActivity {
                        node: self.model.labels[i].clone(),
                        dof: DOF_LABELS[dof].into(),
                        engaged,
                        displacement: if engaged { 0.0 } else { local_u[dof] },
                        reaction: if engaged {
                            state.reaction_frame[i][dof]
                        } else {
                            0.0
                        },
                    });
                }
            }
        }
        report.nodes = nodes;
        report.segments = segments;
        let passed = case_result.equilibrium.passed;
        if !passed {
            diagnostics.push(diagnostic(Severity::Error, "equilibrium_not_satisfied", format!("Caso '{case_id}': desequilíbrio relativo de força {:.3e} e de momento {:.3e} na configuração analisada, acima de {:.1e}.", case_result.equilibrium.relative_force_error, case_result.equilibrium.relative_moment_error, case_result.equilibrium.tolerance)));
            report.state = NonlinearState::NotConverged;
            report.nodes.clear();
            report.segments.clear();
            return fail(report, AnalysisStatus::NotConverged);
        }
        CaseRun {
            report,
            result: Some(case_result),
            status: AnalysisStatus::Solved,
        }
    }

    #[allow(clippy::type_complexity)]
    fn outputs(
        &self,
        geometry: &Geometry,
        state: &State,
        set: &ActiveSet,
        case: usize,
        formulation: GeometricFormulation,
    ) -> (
        CaseResult,
        Vec<DiscreteNodeState>,
        Vec<SegmentState>,
        [f64; 3],
    ) {
        let n = geometry.positions.len();
        let corot = formulation == GeometricFormulation::Corotational;
        let numbering = &state.numbering;
        let displacements = (0..self.model.user_nodes)
            .map(|i| NodeDisplacement {
                node: self.model.labels[i].clone(),
                translation_m: numbering.active[i][0].then_some([
                    state.u[i][0],
                    state.u[i][1],
                    state.u[i][2],
                ]),
                rotation_rad: numbering.active[i][1].then_some([
                    state.u[i][3],
                    state.u[i][4],
                    state.u[i][5],
                ]),
            })
            .collect();
        let mut reactions = Vec::new();
        for i in 0..self.model.user_nodes {
            let has = (0..6).any(|dof| {
                matches!(numbering.slots[i][dof], Slot::Prescribed(_))
                    || (matches!(numbering.slots[i][dof], Slot::Free(_))
                        && matches!(self.conditions[i][dof], SupportCondition::Spring { .. }))
            });
            if has {
                let g = self.to_global(i, &state.reaction_frame[i]);
                reactions.push(NodeReaction {
                    node: self.model.labels[i].clone(),
                    force_n: [g[0], g[1], g[2]],
                    moment_nm: [g[3], g[4], g[5]],
                });
            }
        }
        let mut nodes = Vec::with_capacity(n);
        for i in 0..n {
            nodes.push(DiscreteNodeState {
                node: self.model.labels[i].clone(),
                initial_position_m: geometry.positions[i].into(),
                translation_m: [state.u[i][0], state.u[i][1], state.u[i][2]],
                rotation_rad: [state.u[i][3], state.u[i][4], state.u[i][5]],
                applied_force_n: [
                    state.applied[i][0],
                    state.applied[i][1],
                    state.applied[i][2],
                ],
                applied_moment_nm: [
                    state.applied[i][3],
                    state.applied[i][4],
                    state.applied[i][5],
                ],
                notional_force_n: state.notional[i].into(),
            });
        }
        let mut segments = Vec::new();
        let mut members = Vec::new();
        for mm in &self.model.members {
            let member_index = self
                .input
                .members
                .iter()
                .position(|m| std::ptr::eq(m, mm.member))
                .unwrap_or(0);
            let active = set.members[member_index];
            for (k, e) in mm.segments.iter().enumerate() {
                let bar = &geometry.bars[*e].bar;
                segments.push(SegmentState {
                    member: mm.member.id.clone(),
                    index: k as u32,
                    axial_force_n: if active { state.axial[*e] } else { 0.0 },
                    axis: bar.rotation.row(0).transpose().into(),
                    chord_translation_m: if active {
                        state.chord[*e].into()
                    } else {
                        [0.0; 3]
                    },
                });
            }
            let axial = analysis::axial_only(mm.member.behavior);
            let forces = |e: usize| -> [f64; 12] {
                if active {
                    state.local_forces[e]
                } else {
                    [0.0; 12]
                }
            };
            let first = forces(mm.segments[0]);
            let last = forces(*mm.segments.last().unwrap_or(&mm.segments[0]));
            let mut ends = [[0.0; 6]; 2];
            ends[0].copy_from_slice(&first[..6]);
            ends[1].copy_from_slice(&last[6..]);
            // Stations: uniform positions plus segment boundaries; each by
            // statics of its own segment from the segment start forces.
            let count = mm.segments.len();
            let mut xs: Vec<f64> = (0..self.input.settings.stations_per_member)
                .map(|k| {
                    mm.length * f64::from(k)
                        / f64::from(self.input.settings.stations_per_member - 1)
                })
                .collect();
            for k in 1..count {
                xs.push(mm.length * k as f64 / count as f64);
            }
            xs.sort_by(f64::total_cmp);
            xs.dedup_by(|a, b| (*a - *b).abs() <= 1.0e-12 * mm.length);
            let stations = xs
                .into_iter()
                .map(|x| {
                    let k = ((x / mm.length * count as f64).floor() as usize).min(count - 1);
                    let x0 = mm.length * k as f64 / count as f64;
                    let e = mm.segments[k];
                    let bar = &geometry.bars[e].bar;
                    let f = forces(e);
                    let fs = Vector3::new(f[0], f[1], f[2]);
                    let ms = Vector3::new(f[3], f[4], f[5]);
                    let local_x = (x - x0) * bar.length / (mm.length / count as f64);
                    let (lf, lm) = if active {
                        loads_before(&bar.loads[case], bar.length, local_x)
                    } else {
                        (Vector3::zeros(), Vector3::zeros())
                    };
                    let force = -(fs + lf);
                    let moment = -(ms + (Vector3::x() * -local_x).cross(&fs) + lm);
                    StationForces {
                        x_m: x,
                        n_n: force.x,
                        vy_n: if axial { 0.0 } else { force.y },
                        vz_n: if axial { 0.0 } else { force.z },
                        t_nm: if axial { 0.0 } else { moment.x },
                        my_nm: if axial { 0.0 } else { moment.y },
                        mz_nm: if axial { 0.0 } else { moment.z },
                    }
                })
                .collect();
            members.push(MemberResult {
                member: mm.member.id.clone(),
                flexible_length_m: mm.length,
                sub_elements: count,
                end_forces_local: ends,
                stations,
            });
        }
        let second_order = if formulation == GeometricFormulation::PDelta {
            second_order_moment(&segments)
        } else {
            [0.0; 3]
        };
        let equilibrium = check_equilibrium(
            self.input,
            &nodes,
            &reactions,
            second_order,
            corot,
            self.input
                .settings
                .equilibrium_tolerance
                .max(self.s.force_tolerance),
        );
        let external_work_j = 0.5
            * nodes
                .iter()
                .map(|s| {
                    (0..3)
                        .map(|k| {
                            (s.applied_force_n[k] + s.notional_force_n[k]) * s.translation_m[k]
                                + s.applied_moment_nm[k] * s.rotation_rad[k]
                        })
                        .sum::<f64>()
                })
                .sum::<f64>();
        (
            CaseResult {
                id: self.input.load_cases[case].id.clone(),
                displacements,
                reactions,
                members,
                equilibrium,
                relative_residual: state.metrics.force,
                external_work_j,
                shells: Vec::new(),
                shell_nodes: Vec::new(),
                shell_regions: Vec::new(),
                strain_energy_j: None,
                condensed_work_j: None,
                constraint_forces: Vec::new(),
            },
            nodes,
            segments,
            second_order,
        )
    }
}

/// Σ N·e × Δu over the segments: the moment of the axial forces about the
/// displaced chords (linearized second-order moment).
pub fn second_order_moment(segments: &[SegmentState]) -> [f64; 3] {
    let mut total = Vector3::zeros();
    for s in segments {
        total +=
            Vector3::from(s.axis).cross(&Vector3::from(s.chord_translation_m)) * s.axial_force_n;
    }
    total.into()
}

/// Global equilibrium of the analysed configuration: applied equivalent
/// nodal actions and notional loads at the analysed node positions (deformed
/// in the co-rotational formulation), reactions at the same nodes, and the
/// second-order moment for P-Δ. Moments about the centre of the input box.
pub fn check_equilibrium(
    input: &AnalysisInput,
    nodes: &[DiscreteNodeState],
    reactions: &[NodeReaction],
    second_order: [f64; 3],
    deformed: bool,
    tolerance: f64,
) -> Equilibrium {
    let (low, high) = input.nodes.iter().fold(
        (
            Vector3::repeat(f64::INFINITY),
            Vector3::repeat(f64::NEG_INFINITY),
        ),
        |(lo, hi), n| {
            let p = Vector3::from(n.position_m);
            (lo.inf(&p), hi.sup(&p))
        },
    );
    let reference = if input.nodes.is_empty() {
        Vector3::zeros()
    } else {
        (low + high) / 2.0
    };
    let extent = if input.nodes.is_empty() {
        1.0
    } else {
        ((high - low) / 2.0).norm().max(1.0)
    };
    let position: BTreeMap<&str, Vector3<f64>> = nodes
        .iter()
        .map(|s| {
            let mut p = Vector3::from(s.initial_position_m);
            if deformed {
                p += Vector3::from(s.translation_m);
            }
            (s.node.as_str(), p - reference)
        })
        .collect();
    let (mut force, mut moment) = (Vector3::zeros(), Vector3::zeros());
    let (mut force_scale, mut moment_scale) = (0.0, 0.0);
    for s in nodes {
        let f = Vector3::from(s.applied_force_n) + Vector3::from(s.notional_force_n);
        let m = position[s.node.as_str()].cross(&f) + Vector3::from(s.applied_moment_nm);
        force += f;
        moment += m;
        force_scale += f.abs().sum();
        moment_scale += m.abs().sum();
    }
    let (mut rf, mut rm) = (Vector3::zeros(), Vector3::zeros());
    for r in reactions {
        let f = Vector3::from(r.force_n);
        let p = position
            .get(r.node.as_str())
            .copied()
            .unwrap_or_else(Vector3::zeros);
        let m = p.cross(&f) + Vector3::from(r.moment_nm);
        rf += f;
        rm += m;
        force_scale += f.abs().sum();
        moment_scale += m.abs().sum();
    }
    let second = Vector3::from(second_order);
    moment_scale += second.abs().sum();
    let residual_force = force + rf;
    let residual_moment = moment + rm - second;
    let relative = |r: &Vector3<f64>, scale: f64| {
        let max = r.amax();
        if scale > 0.0 { max / scale } else { max }
    };
    let relative_force_error = relative(&residual_force, force_scale.max(moment_scale / extent));
    let relative_moment_error = relative(&residual_moment, moment_scale + extent * force_scale);
    Equilibrium {
        moment_reference_m: reference.into(),
        applied_force_n: force.into(),
        applied_moment_nm: moment.into(),
        reaction_force_n: rf.into(),
        reaction_moment_nm: rm.into(),
        residual_force_n: residual_force.into(),
        residual_moment_nm: residual_moment.into(),
        relative_force_error,
        relative_moment_error,
        tolerance,
        passed: relative_force_error.is_finite()
            && relative_moment_error.is_finite()
            && relative_force_error <= tolerance
            && relative_moment_error <= tolerance,
    }
}

pub fn run(input: &AnalysisInput, cancel: &AtomicBool) -> AnalysisResult {
    let mut result = empty_result(input);
    let Some(settings) = input.settings.nonlinear.clone() else {
        return result;
    };
    result.engine.method = match settings.formulation {
        GeometricFormulation::FirstOrder => METHOD_FIRST_ORDER,
        GeometricFormulation::PDelta => METHOD_PDELTA,
        GeometricFormulation::Corotational => METHOD_COROTATIONAL,
    }
    .into();
    result.engine.elements.extend([
        "bar.geometric.hermite.v1".to_string(),
        "bar.truss.string.v1".to_string(),
        "bar.corotational.v1".to_string(),
    ]);
    let mut report = NonlinearReport {
        formulation: settings.formulation,
        method: result.engine.method.clone(),
        convergence_criteria: CRITERIA.into(),
        domain: domain(settings.formulation),
        segments_per_member: settings.segments_per_member,
        cases: Vec::new(),
    };
    let mut diagnostics: Vec<Diagnostic> = analysis::validate(input)
        .into_iter()
        .filter(|d| {
            d.code != "nonlinear_member_requires_pru_026" && d.code != "unilateral_requires_pru_026"
        })
        .collect();
    diagnostics.extend(validate_nonlinear(input, &settings));
    let finish = |mut result: AnalysisResult, mut diagnostics: Vec<Diagnostic>, report, status| {
        diagnostics.sort_by_key(|d| d.severity);
        result.diagnostics = diagnostics;
        result.status = status;
        result.nonlinear = Some(report);
        if status != AnalysisStatus::Solved {
            result.cases.clear();
        }
        result.engineering_release = false;
        result
    };
    if diagnostics.iter().any(|d| d.severity == Severity::Error) {
        return finish(result, diagnostics, report, AnalysisStatus::Refused);
    }
    let Some(model) = analysis::discretize(input, &mut diagnostics) else {
        return finish(result, diagnostics, report, AnalysisStatus::Refused);
    };
    let node_index: BTreeMap<&str, usize> = input
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id.as_str(), i))
        .collect();
    let count = model.positions.len();
    let mut frames = vec![Matrix3::identity(); count];
    let mut conditions = vec![[SupportCondition::Free; 6]; count];
    for support in &input.supports {
        let i = node_index[support.node.as_str()];
        if let Some(rows) = &support.axes {
            frames[i] = axes_matrix(rows);
        }
        conditions[i] = support.conditions;
    }
    let mut member_of = vec![0; model.elements.len()];
    for (m, mm) in model.members.iter().enumerate() {
        for e in &mm.segments {
            member_of[*e] = m;
        }
    }
    let ctx = Ctx {
        input,
        s: &settings,
        model: &model,
        frames,
        conditions,
        member_of,
        node_index,
        cancel,
        pivot_tolerance: input.settings.pivot_tolerance,
    };
    result.dofs = DofSummary {
        nodes: model.user_nodes,
        internal_nodes: count - model.user_nodes,
        elements: model.elements.len(),
        ..DofSummary::default()
    };
    let numbering = ctx.numbering(&model.elements, &ctx.initial_set());
    result.dofs.free = numbering.free;
    result.dofs.prescribed = numbering.prescribed;
    result.dofs.inactive_eliminated = numbering
        .active
        .iter()
        .map(|a| 3 * (usize::from(!a[0]) + usize::from(!a[1])))
        .sum();
    if numbering.free > input.settings.max_dofs {
        diagnostics.push(diagnostic(
            Severity::Error,
            "dof_limit_exceeded",
            format!(
                "O modelo tem {} equações livres, acima do limite de {}.",
                numbering.free, input.settings.max_dofs
            ),
        ));
        return finish(result, diagnostics, report, AnalysisStatus::LimitExceeded);
    }
    let mut status = AnalysisStatus::Solved;
    let rank = |s: AnalysisStatus| match s {
        AnalysisStatus::Solved => 0,
        AnalysisStatus::NotConverged => 1,
        AnalysisStatus::Unstable => 2,
        AnalysisStatus::SingularMechanism => 3,
        AnalysisStatus::LimitExceeded => 4,
        AnalysisStatus::Refused => 5,
        _ => 6,
    };
    let mut cases = Vec::new();
    for case in 0..input.load_cases.len() {
        if cancel.load(Ordering::Acquire) {
            status = AnalysisStatus::Cancelled;
            break;
        }
        let run = ctx.run_case(case, &mut diagnostics);
        if rank(run.status) > rank(status) {
            status = run.status;
        }
        report.cases.push(run.report);
        if let Some(r) = run.result {
            cases.push(r);
        }
    }
    if status == AnalysisStatus::Solved {
        result.cases = cases;
    }
    finish(result, diagnostics, report, status)
}

/// Client-side check of a `solved` nonlinear result: recomputes the global
/// equilibrium from the reported discrete state, ties the reported applied
/// actions to the input loads, and checks the consistency of the reported
/// displacements, geometry and chord translations.
pub fn recheck(input: &AnalysisInput, result: &AnalysisResult) -> Result<(), String> {
    let Some(settings) = &input.settings.nonlinear else {
        return Err("entrada sem análise não linear".into());
    };
    let Some(report) = &result.nonlinear else {
        return Err("resultado sem relatório não linear".into());
    };
    if report.formulation != settings.formulation || report.cases.len() != input.load_cases.len() {
        return Err("relatório não linear incoerente com a entrada".into());
    }
    // Only a complete, converged answer can be accepted by the client.
    if result.status != AnalysisStatus::Solved || result.cases.len() != input.load_cases.len() {
        return Err(
            "resultado não linear incompleto, instável ou não convergido: nada a aceitar".into(),
        );
    }
    let mut diagnostics = Vec::new();
    let Some(model) = analysis::discretize(input, &mut diagnostics) else {
        return Err("a entrada não pôde ser discretizada no cliente".into());
    };
    let tolerance = input
        .settings
        .equilibrium_tolerance
        .max(settings.force_tolerance);
    let deformed = settings.formulation == GeometricFormulation::Corotational;
    // Bound of the geometric imperfections.
    let (zmin, zmax) = input
        .nodes
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), n| {
            (a.min(n.position_m[2]), b.max(n.position_m[2]))
        });
    let bound = settings.imperfections.iter().fold(1.0e-9, |acc, imp| {
        acc + match imp {
            Imperfection::GlobalSway { ratio, .. } => ratio.abs() * (zmax - zmin).max(0.0),
            Imperfection::MemberBow { amplitude_m, .. }
            | Imperfection::Modal { amplitude_m, .. } => amplitude_m.abs(),
            Imperfection::NotionalLoads { .. } => 0.0,
        }
    });
    for ((case, declared), nl) in input
        .load_cases
        .iter()
        .zip(&result.cases)
        .zip(&report.cases)
    {
        if nl.case != case.id
            || nl.state != NonlinearState::Converged
            || nl.nodes.len() != model.positions.len()
        {
            return Err(format!(
                "caso '{}': estado ou nós discretos incoerentes",
                case.id
            ));
        }
        for (k, state) in nl.nodes.iter().enumerate() {
            let p = Vector3::from(state.initial_position_m);
            if state.node != model.labels[k] || (p - model.positions[k]).amax() > bound {
                return Err(format!(
                    "caso '{}': geometria analisada difere da entrada além das imperfeições declaradas",
                    case.id
                ));
            }
            let mut expected = Vector3::zeros();
            for imp in &settings.imperfections {
                if let Imperfection::NotionalLoads {
                    direction, ratio, ..
                } = imp
                {
                    expected +=
                        Vector3::from(*direction) * (ratio * (-state.applied_force_n[2]).max(0.0));
                }
            }
            if (expected - Vector3::from(state.notional_force_n)).amax()
                > 1.0e-9 * (1.0 + Vector3::from(state.applied_force_n).amax())
            {
                return Err(format!("caso '{}': cargas nocionais incoerentes", case.id));
            }
        }
        for d in &declared.displacements {
            let Some(state) = nl.nodes.iter().find(|s| s.node == d.node) else {
                return Err(format!("caso '{}': nó sem estado discreto", case.id));
            };
            if let Some(t) = d.translation_m
                && t != state.translation_m
            {
                return Err(format!("caso '{}': deslocamentos incoerentes", case.id));
            }
        }
        // Applied actions tied to the input loads (force resultant).
        let input_total =
            analysis::equilibrium(input, &model, case, &[], [1.0, 1.0], tolerance).applied_force_n;
        let reported: Vector3<f64> = nl
            .nodes
            .iter()
            .map(|s| Vector3::from(s.applied_force_n))
            .sum();
        let scale = nl
            .nodes
            .iter()
            .map(|s| Vector3::from(s.applied_force_n).amax())
            .fold(1.0_f64, f64::max);
        if (reported - Vector3::from(input_total)).amax()
            > 1.0e-9 * scale * (1.0 + nl.nodes.len() as f64).sqrt()
        {
            return Err(format!(
                "caso '{}': ações aplicadas declaradas diferem das ações da entrada",
                case.id
            ));
        }
        // Chord translations agree with the node translations where the
        // flexible ends are the nodes (no offsets, continuous translations).
        if !deformed {
            let index: BTreeMap<&str, usize> = nl
                .nodes
                .iter()
                .enumerate()
                .map(|(i, s)| (s.node.as_str(), i))
                .collect();
            let mut k = 0;
            for mm in &model.members {
                let simple = mm.member.offsets_m.iter().flatten().all(|v| *v == 0.0)
                    && mm
                        .member
                        .releases
                        .iter()
                        .all(|end| end[..3].iter().all(|c| *c == EndCondition::Continuous));
                for e in &mm.segments {
                    let Some(seg) = nl.segments.get(k) else {
                        return Err(format!("caso '{}': subelementos ausentes", case.id));
                    };
                    k += 1;
                    if seg.member != mm.member.id {
                        return Err(format!("caso '{}': subelementos fora de ordem", case.id));
                    }
                    let [ia, ib] = model.elements[*e].bar.nodes;
                    let (a, b) = (
                        &nl.nodes[index[model.labels[ia].as_str()]],
                        &nl.nodes[index[model.labels[ib].as_str()]],
                    );
                    let du = Vector3::from(b.translation_m) - Vector3::from(a.translation_m);
                    let chord = Vector3::from(seg.chord_translation_m);
                    let active = seg.axial_force_n != 0.0 || chord.amax() != 0.0;
                    if simple && active && (du - chord).amax() > 1.0e-9 * (1.0 + du.amax()) {
                        return Err(format!(
                            "caso '{}': translação de corda incoerente com os nós",
                            case.id
                        ));
                    }
                }
            }
            if k != nl.segments.len() {
                return Err(format!("caso '{}': subelementos excedentes", case.id));
            }
        }
        let second = if settings.formulation == GeometricFormulation::PDelta {
            second_order_moment(&nl.segments)
        } else {
            [0.0; 3]
        };
        let check = check_equilibrium(
            input,
            &nl.nodes,
            &declared.reactions,
            second,
            deformed,
            tolerance,
        );
        if !check.passed {
            return Err(format!(
                "caso '{}': desequilíbrio recalculado de força {:.3e} e de momento {:.3e}",
                case.id, check.relative_force_error, check.relative_moment_error
            ));
        }
        recheck_declared(input, case, nl, second, tolerance)?;
    }
    Ok(())
}

/// Derived quantities of a converged case, recomputed from the discrete state
/// instead of being taken from the worker: P-Δ moment, largest translation
/// and amplification, the active set against the member and support rules,
/// the full load reached, and the buckling report's fixed declarations,
/// order and multiplicities.
fn recheck_declared(
    input: &AnalysisInput,
    case: &LoadCase,
    nl: &NonlinearCaseReport,
    second: [f64; 3],
    tolerance: f64,
) -> Result<(), String> {
    let fail = |what: &str| {
        Err(format!(
            "caso '{}': {what} não confere com o estado discreto",
            case.id
        ))
    };
    let close = |a: f64, b: f64| (a - b).abs() <= 1.0e-9 * a.abs().max(b.abs()).max(1.0e-300);
    if !(0..3).all(|k| {
        (nl.second_order_moment_nm[k] - second[k]).abs()
            <= 1.0e-9 * (1.0 + Vector3::from(second).amax())
    }) {
        return fail("momento de segunda ordem declarado");
    }
    let user: BTreeSet<&str> = input.nodes.iter().map(|n| n.id.as_str()).collect();
    let largest = nl
        .nodes
        .iter()
        .filter(|s| user.contains(s.node.as_str()))
        .map(|s| Vector3::from(s.translation_m).norm())
        .fold(0.0_f64, f64::max);
    if !nl.max_translation_m.is_some_and(|m| close(m, largest)) {
        return fail("maior translação declarada");
    }
    let amplification = match nl.first_order_max_translation_m {
        Some(first) if first > 0.0 => Some(largest / first),
        _ => None,
    };
    match (nl.amplification, amplification) {
        (None, None) => {}
        (Some(a), Some(b)) if close(a, b) => {}
        _ => return fail("fator de amplificação declarado"),
    }
    if (nl.load_factor_reached - 1.0).abs() > 1.0e-12
        || !nl
            .steps
            .last()
            .is_some_and(|s| s.converged && (s.load_factor - 1.0).abs() <= 1.0e-12)
    {
        return fail("fator de carga final");
    }
    // Active set: every state-dependent member once, with its rule kept.
    let state_members: Vec<&Member> = input
        .members
        .iter()
        .filter(|m| !matches!(m.behavior, MemberBehavior::Frame | MemberBehavior::Truss))
        .collect();
    if state_members.len() != nl.members.len() {
        return fail("lista de barras de comportamento dependente do estado");
    }
    let force_scale = nl
        .segments
        .iter()
        .fold(1.0_f64, |m, s| m.max(s.axial_force_n.abs()));
    let slack = tolerance.max(1.0e-9) * force_scale;
    for (member, activity) in state_members.iter().zip(&nl.members) {
        let segments: Vec<f64> = nl
            .segments
            .iter()
            .filter(|s| s.member == member.id)
            .map(|s| s.axial_force_n)
            .collect();
        let rule_kept = match member.behavior {
            MemberBehavior::CompressionOnly => activity.axial_force_n <= slack,
            _ => activity.axial_force_n >= -slack,
        };
        let consistent = if activity.active {
            segments.iter().all(|n| {
                close(*n, activity.axial_force_n) || (n - activity.axial_force_n).abs() <= slack
            })
        } else {
            activity.axial_force_n == 0.0 && segments.iter().all(|n| *n == 0.0)
        };
        if activity.member != member.id || !rule_kept || !consistent {
            return fail(&format!("estado da barra '{}'", member.id));
        }
    }
    // Unilateral supports: engaged ones push only in the allowed sense and
    // released ones move away from the contact with no reaction.
    let mut expected = BTreeMap::new();
    for support in &input.supports {
        for (dof, condition) in support.conditions.iter().enumerate() {
            if let SupportCondition::Unilateral { prevents_positive } = condition {
                expected.insert(
                    (support.node.as_str(), DOF_LABELS[dof]),
                    if *prevents_positive { 1.0 } else { -1.0 },
                );
            }
        }
    }
    let listed: BTreeSet<(&str, &str)> = nl
        .supports
        .iter()
        .map(|s| (s.node.as_str(), s.dof.as_str()))
        .collect();
    if expected.len() != nl.supports.len() || listed.len() != nl.supports.len() {
        return fail("lista de apoios unilaterais");
    }
    let reaction_scale = 1.0
        + nl.supports
            .iter()
            .fold(0.0_f64, |m, s| m.max(s.reaction.abs()));
    for state in &nl.supports {
        let Some(sense) = expected.get(&(state.node.as_str(), state.dof.as_str())) else {
            return fail("lista de apoios unilaterais");
        };
        let ok = if state.engaged {
            state.displacement == 0.0 && state.reaction * sense <= 1.0e-9 * reaction_scale
        } else {
            state.reaction == 0.0 && state.displacement * sense <= 1.0e-12
        };
        if !ok {
            return fail(&format!(
                "estado do apoio unilateral '{}' {}",
                state.node, state.dof
            ));
        }
    }
    if let Some(b) = &nl.buckling {
        let factors: Vec<f64> = b.modes.iter().map(|m| m.load_factor).collect();
        let ascending =
            factors.windows(2).all(|w| w[0] <= w[1]) && factors.iter().all(|f| *f > 0.0);
        let multiplicities = stability::multiplicities(&factors);
        let ok = !b.usable_as_resistance
            && !b.lateral_torsional_covered
            && ascending
            && b.modes.iter().zip(&multiplicities).all(|(m, k)| m.multiplicity == *k)
            && (b.state != BucklingState::Converged || b.sturm_check_passed)
            // A converged case never sits at or above its elastic critical load.
            && (b.state != BucklingState::Converged || factors.first().is_some_and(|f| *f > 1.0));
        if !ok {
            return fail("relatório de flambagem");
        }
    }
    Ok(())
}
