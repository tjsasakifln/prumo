//! Mass matrices of the elements and the mass ledger of the input (PRU-028).
//!
//! Bars: consistent mass with the shape functions of the stiffness (linear
//! axial and torsional, Hermite cubic in bending, no rotary inertia of the
//! cross-section in bending), or lumped mass (half in translation at each
//! end, torsional inertia ρ·Ip·L/2, no bending rotational inertia). Truss
//! bars carry translational mass in the three directions. Releases are
//! eliminated by the static shape of the condensed bar (ΓᵀMΓ) and rigid
//! offsets carry the mass of the flexible ends to the node (TᵀMT); the
//! offset itself is massless. Shells: translational mass of the bilinear
//! interpolation (consistent) or its row sums (lumped), at the nodes; the
//! rotational inertia ρt³/12 is neglected.
//!
//! The ledger is computed from the input alone (lengths, areas, loads),
//! independently of the assembly, so that the engine and the client can
//! compare it with rᵀMr of the assembled matrix.
use crate::analysis::{Discrete, diagnostic, error_member, error_node};
use crate::contract::*;
use crate::element::{AssembledBar, Kind, SpanLoad};
use crate::modal_contract::*;
use crate::shell::{GAUSS_2X2, ShellElement, jacobian, shape};
use nalgebra::{DMatrix, Matrix3, Vector3};
use std::collections::{BTreeMap, BTreeSet};

/// Local 12×12 mass of a prismatic segment: `mu` = mass per length (kg/m),
/// `polar` = torsional inertia per length ρ·Ip (kg·m).
pub fn bar_local_mass(
    mu: f64,
    polar: f64,
    length: f64,
    kind: Kind,
    matrix: MassMatrixKind,
) -> DMatrix<f64> {
    let l = length;
    let mut m = DMatrix::zeros(12, 12);
    let set = |m: &mut DMatrix<f64>, i: usize, j: usize, v: f64| {
        m[(i, j)] = v;
        m[(j, i)] = v;
    };
    match matrix {
        MassMatrixKind::Lumped => {
            for end in 0..2 {
                for k in 0..3 {
                    m[(6 * end + k, 6 * end + k)] = mu * l / 2.0;
                }
                if kind == Kind::Frame {
                    m[(6 * end + 3, 6 * end + 3)] = polar * l / 2.0;
                }
            }
        }
        MassMatrixKind::Consistent => {
            let linear = |m: &mut DMatrix<f64>, i: usize, j: usize, total: f64| {
                set(m, i, i, total / 3.0);
                set(m, j, j, total / 3.0);
                set(m, i, j, total / 6.0);
            };
            linear(&mut m, 0, 6, mu * l);
            if kind == Kind::Truss {
                // Linear interpolation of the transverse translations too.
                linear(&mut m, 1, 7, mu * l);
                linear(&mut m, 2, 8, mu * l);
                return m;
            }
            linear(&mut m, 3, 9, polar * l);
            let c = mu * l / 420.0;
            // x-y plane: (v1, θz1, v2, θz2) = (1, 5, 7, 11).
            let xy = [1, 5, 7, 11];
            // x-z plane: θy = −dw/dx flips the coupling signs.
            let xz = [2, 4, 8, 10];
            let base = [
                [156.0, 22.0 * l, 54.0, -13.0 * l],
                [22.0 * l, 4.0 * l * l, 13.0 * l, -3.0 * l * l],
                [54.0, 13.0 * l, 156.0, -22.0 * l],
                [-13.0 * l, -3.0 * l * l, -22.0 * l, 4.0 * l * l],
            ];
            let sign = [1.0, -1.0, 1.0, -1.0];
            for r in 0..4 {
                for s in 0..4 {
                    m[(xy[r], xy[s])] = c * base[r][s];
                    m[(xz[r], xz[s])] = c * base[r][s] * sign[r] * sign[s];
                }
            }
        }
    }
    m
}

/// Mass of an assembled bar over its two nodes (12 × 12, global axes).
pub fn bar_mass(bar: &AssembledBar, mu: f64, polar: f64, matrix: MassMatrixKind) -> DMatrix<f64> {
    bar_mass_with_lumps(bar, mu, polar, matrix, [0.0; 2])
}

/// [`bar_mass`] plus translational masses `lumps` (kg) at the two flexible
/// ends of the segment, isotropic, carried to the nodes by the same Γ·T.
pub fn bar_mass_with_lumps(
    bar: &AssembledBar,
    mu: f64,
    polar: f64,
    matrix: MassMatrixKind,
    lumps: [f64; 2],
) -> DMatrix<f64> {
    let mut local = bar_local_mass(mu, polar, bar.bar.length, bar.bar.kind, matrix);
    for (end, m) in lumps.iter().enumerate() {
        for k in 0..3 {
            local[(6 * end + k, 6 * end + k)] += m;
        }
    }
    let gamma = bar.bar.static_shape(&bar.condensed);
    let t = DMatrix::from_column_slice(12, 12, bar.transformation.as_slice());
    let shaped = &gamma * &t;
    let m = shaped.transpose() * local * &shaped;
    (&m + m.transpose()) * 0.5
}

/// Translational mass of a shell over its four nodes (24 × 24, global axes)
/// for an areal density `areal` (kg/m²).
pub fn shell_mass(shell: &ShellElement, areal: f64, matrix: MassMatrixKind) -> DMatrix<f64> {
    let mut n4 = [[0.0; 4]; 4];
    for (xi, eta) in GAUSS_2X2 {
        let (n, _, _) = shape(xi, eta);
        let det = jacobian(&shell.geometry.local, xi, eta).determinant();
        for a in 0..4 {
            for b in 0..4 {
                n4[a][b] += areal * n[a] * n[b] * det;
            }
        }
    }
    let mut m = DMatrix::zeros(24, 24);
    for a in 0..4 {
        for b in 0..4 {
            let value = match matrix {
                MassMatrixKind::Consistent => n4[a][b],
                MassMatrixKind::Lumped if a == b => n4[a].iter().sum(),
                MassMatrixKind::Lumped => 0.0,
            };
            for k in 0..3 {
                m[(6 * a + k, 6 * b + k)] = value;
            }
        }
    }
    m
}

/// Gravity mass of one load (kg per m, per m² or at a node).
pub fn gravity_mass(weight_n: f64, factor: f64) -> f64 {
    factor * weight_n / STANDARD_GRAVITY_M_PER_S2
}

/// Area of the mean plane of a quadrilateral: ½·|d₁ × d₂| (diagonals).
pub fn quad_area(p: &[[f64; 3]; 4]) -> f64 {
    let v = |a: &[f64; 3], b: &[f64; 3]| Vector3::new(b[0] - a[0], b[1] - a[1], b[2] - a[2]);
    0.5 * v(&p[0], &p[2]).cross(&v(&p[1], &p[3])).norm()
}

fn origin_ok(origin: &ValueOrigin) -> bool {
    let ok = |t: &str| {
        !t.trim().is_empty()
            && t.chars().count() <= MAX_JUSTIFICATION_CHARACTERS
            && !t.chars().any(|c| c.is_control() && c != '\n')
    };
    ok(&origin.source) && ok(&origin.justification)
}

fn id_ok(id: &str) -> bool {
    !id.trim().is_empty()
        && id.chars().count() <= MAX_ID_CHARACTERS
        && !id.chars().any(char::is_control)
}

/// Every nonlinear feature present in the input: geometric second order
/// (PRU-026), state-dependent members, unilateral supports and, when the
/// input carries it, physical nonlinearity (PRU-027). The modal analysis is
/// refused while any is present, with one code
/// (`modal_nonlinear_analysis_present`); a new kind of nonlinearity is added
/// here.
pub fn nonlinear_features(input: &AnalysisInput) -> Vec<&'static str> {
    let mut out = Vec::new();
    if input.settings.nonlinear.is_some() {
        out.push("segunda ordem geométrica");
    }
    if input
        .members
        .iter()
        .any(|m| !matches!(m.behavior, MemberBehavior::Frame | MemberBehavior::Truss))
    {
        out.push("barras dependentes do estado");
    }
    if input.supports.iter().any(|s| {
        s.conditions
            .iter()
            .any(|c| matches!(c, SupportCondition::Unilateral { .. }))
    }) {
        out.push("apoios unilaterais");
    }
    if input.physical.is_some() {
        out.push("não linearidade física");
    }
    out
}

/// Checks of the modal settings and of the mass sources, before any assembly.
pub fn validate_modal(input: &AnalysisInput, s: &ModalSettings) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let err = |code: &str, message: String| diagnostic(Severity::Error, code, message);
    if !(1..=MAX_MODAL_MODES).contains(&s.modes)
        || !(1..=MAX_MODAL_ITERATIONS).contains(&s.max_iterations)
        || !(1..=MAX_MODAL_SEGMENTS).contains(&s.segments_per_member)
    {
        out.push(err("invalid_modal_settings", format!("Análise modal: 1 a {MAX_MODAL_MODES} modos, 1 a {MAX_MODAL_ITERATIONS} iterações e 1 a {MAX_MODAL_SEGMENTS} subelementos por barra.")));
    }
    let p = &s.participation;
    let unique: BTreeSet<Direction> = p.directions.iter().copied().collect();
    if p.directions.is_empty()
        || unique.len() != p.directions.len()
        || !(p.minimum_ratio.is_finite() && p.minimum_ratio > 0.0 && p.minimum_ratio <= 1.0)
        || !origin_ok(&p.origin)
    {
        out.push(err("invalid_participation_criterion", "Critério de participação: informe direções sem repetição, razão mínima em (0, 1] e a fonte e a justificativa do critério; o Prumo não fornece valor normativo.".into()));
    }
    let nonlinear = nonlinear_features(input);
    if !nonlinear.is_empty() {
        out.push(err("modal_nonlinear_analysis_present", format!("A análise modal parte da rigidez elástica linear e não é combinada com nenhuma análise não linear ({}). Pedido recusado em vez de ignorar uma das opções.", nonlinear.join(", "))));
    }
    if !input.coupling.substructures.is_empty() {
        out.push(err("modal_substructures_not_supported", "A condensação estática de subsistemas não é exata para a massa (seria a redução de Guyan); a análise modal com subsistemas é recusada.".into()));
    }
    for member in &input.members {
        if member
            .releases
            .iter()
            .flatten()
            .any(|c| matches!(c, EndCondition::Spring { .. }))
        {
            out.push(error_member("modal_end_spring_not_supported", &member.id, format!("Barra '{}': a massa da extremidade ligada por mola seria transportada estaticamente ao nó, o que não é exato na dinâmica; a análise modal recusa molas de extremidade.", member.id)));
        }
    }
    if s.mass.sources() > MAX_MASS_SOURCES {
        out.push(err(
            "too_many_mass_sources",
            format!(
                "{} fontes de massa; o limite é {MAX_MASS_SOURCES}.",
                s.mass.sources()
            ),
        ));
        return out;
    }
    let members: BTreeSet<&str> = input.members.iter().map(|m| m.id.as_str()).collect();
    let shells: BTreeSet<&str> = input.shells.iter().map(|m| m.id.as_str()).collect();
    let nodes: BTreeSet<&str> = input.nodes.iter().map(|m| m.id.as_str()).collect();
    let cases: BTreeMap<&str, &LoadCase> = input
        .load_cases
        .iter()
        .map(|c| (c.id.as_str(), c))
        .collect();
    let mut ids = BTreeSet::new();
    let mut check_source = |id: &str, origin: &ValueOrigin, out: &mut Vec<Diagnostic>| {
        if !id_ok(id) || !ids.insert(id.to_owned()) {
            out.push(err(
                "invalid_mass_source",
                format!("Fonte de massa '{id}': identificador vazio, longo demais ou repetido."),
            ));
        }
        if !origin_ok(origin) {
            out.push(err(
                "mass_without_origin",
                format!("Fonte de massa '{id}': informe a fonte e a justificativa do valor."),
            ));
        }
    };
    let mut targets = BTreeSet::new();
    for d in &s.mass.density {
        check_source(&d.id, &d.origin, &mut out);
        let (known, key) = match &d.target {
            MassTarget::Member(m) => (members.contains(m.as_str()), format!("barra {m}")),
            MassTarget::Shell(m) => (shells.contains(m.as_str()), format!("casca {m}")),
        };
        if !known {
            out.push(err(
                "unknown_mass_target",
                format!("Fonte de massa '{}': {key} não existe no modelo.", d.id),
            ));
        }
        if !targets.insert(key.clone()) {
            out.push(err("mass_duplicated", format!("Fonte de massa '{}': a {key} já tem densidade; a massa própria seria contada duas vezes.", d.id)));
        }
        let rho = d.density_kg_per_m3;
        if rho.is_finite() && rho < 0.0 {
            out.push(err(
                "negative_mass",
                format!(
                    "Fonte de massa '{}': densidade negativa ({rho} kg/m³).",
                    d.id
                ),
            ));
        } else if !(rho.is_finite() && rho > 0.0 && rho <= MAX_DENSITY_KG_PER_M3) {
            out.push(err("invalid_mass_value", format!("Fonte de massa '{}': densidade positiva, finita e até {MAX_DENSITY_KG_PER_M3:e} kg/m³.", d.id)));
        }
    }
    for n in &s.mass.nodal {
        check_source(&n.id, &n.origin, &mut out);
        if !nodes.contains(n.node.as_str()) {
            out.push(error_node(
                "unknown_mass_target",
                &n.node,
                format!("Massa nodal '{}': o nó '{}' não existe.", n.id, n.node),
            ));
        }
        let values: Vec<f64> = n
            .translational_kg
            .iter()
            .chain(&n.rotational_kg_m2)
            .copied()
            .collect();
        if values.iter().any(|v| v.is_finite() && *v < 0.0) {
            out.push(error_node(
                "negative_mass",
                &n.node,
                format!("Massa nodal '{}': componente negativa.", n.id),
            ));
        } else if values.iter().any(|v| !v.is_finite() || *v > MAX_NODAL_MASS)
            || values.iter().all(|v| *v == 0.0)
        {
            out.push(error_node("invalid_mass_value", &n.node, format!("Massa nodal '{}': componentes finitas, não negativas, até {MAX_NODAL_MASS:e} e ao menos uma positiva.", n.id)));
        }
    }
    let mut used_cases = BTreeSet::new();
    let self_weight = s
        .mass
        .load_cases
        .iter()
        .filter(|c| c.nature == LoadMassNature::SelfWeight)
        .count();
    if self_weight > 0 && !s.mass.density.is_empty() {
        out.push(err("self_weight_mass_duplicated", "Um caso de peso próprio convertido em massa e densidades de elementos no mesmo modelo contam a massa própria duas vezes; use uma das duas origens.".into()));
    }
    if self_weight > 1 {
        out.push(err(
            "self_weight_mass_duplicated",
            "Mais de um caso de peso próprio convertido em massa.".into(),
        ));
    }
    for c in &s.mass.load_cases {
        check_source(&c.id, &c.origin, &mut out);
        if !used_cases.insert(c.case.as_str()) {
            out.push(err(
                "mass_duplicated",
                format!(
                    "Fonte de massa '{}': o caso '{}' já foi convertido em massa.",
                    c.id, c.case
                ),
            ));
        }
        match c.nature {
            LoadMassNature::SelfWeight | LoadMassNature::Permanent if c.factor != 1.0 => {
                out.push(err("permanent_mass_factor", format!("Fonte de massa '{}': cargas permanentes entram com fator 1 (informado {}).", c.id, c.factor)));
            }
            LoadMassNature::Variable
                if !(c.factor.is_finite() && c.factor > 0.0 && c.factor <= 1.0) =>
            {
                out.push(err("invalid_mass_factor", format!("Fonte de massa '{}': fator da parcela variável em (0, 1], com fonte declarada (informado {}).", c.id, c.factor)));
            }
            _ => {}
        }
        let Some(case) = cases.get(c.case.as_str()) else {
            out.push(err(
                "unknown_mass_case",
                format!("Fonte de massa '{}': o caso '{}' não existe.", c.id, c.case),
            ));
            continue;
        };
        let before = out.len();
        for load in &case.loads {
            if let Some(message) = gravity_load_problem(load) {
                let code = if message.1 {
                    "negative_mass"
                } else {
                    "mass_case_non_gravity_load"
                };
                out.push(err(
                    code,
                    format!(
                        "Fonte de massa '{}', caso '{}': {}",
                        c.id, c.case, message.0
                    ),
                ));
            }
        }
        if out.len() == before && case_weight(input, case) == 0.0 {
            out.push(diagnostic(Severity::Warning, "mass_case_without_weight", format!("Fonte de massa '{}': o caso '{}' não tem peso vertical; nenhuma massa vem dele.", c.id, c.case)));
        }
    }
    out
}

/// Why a load cannot become mass: (message, true when it would give a
/// negative mass). Upward line and point loads are deductions (PRU-025):
/// accepted here and paired with the positive mass of the same sub-element
/// at assembly, where a net negative mass is refused.
fn gravity_load_problem(load: &Load) -> Option<(String, bool)> {
    let vertical = |v: &[f64; 3]| v[0] == 0.0 && v[1] == 0.0;
    match load {
        Load::Nodal {
            node,
            force_n,
            moment_nm,
        } => {
            if force_n[2] > 0.0 {
                return Some((
                    format!("força ascendente no nó '{node}' daria massa negativa."),
                    true,
                ));
            }
            (!vertical(force_n) || moment_nm.iter().any(|v| *v != 0.0)).then(|| (format!("a ação no nó '{node}' tem componente horizontal ou binário; só forças verticais descendentes (−Z) viram massa."), false))
        }
        Load::Distributed {
            member,
            frame,
            start_n_per_m,
            end_n_per_m,
        } => (*frame != LoadFrame::Global || !vertical(start_n_per_m) || !vertical(end_n_per_m)).then(|| (format!("a carga na barra '{member}' precisa estar em eixos globais e ser só vertical (−Z para massa, +Z para dedução) para virar massa."), false)),
        Load::Point {
            member,
            frame,
            force_n,
            moment_nm,
            ..
        } => (*frame != LoadFrame::Global
            || !vertical(force_n)
            || moment_nm.iter().any(|v| *v != 0.0))
        .then(|| (format!("a carga concentrada na barra '{member}' precisa estar em eixos globais, ser só vertical e sem binário para virar massa nos nós do subelemento."), false)),
        Load::ShellTraction { shell, traction_pa } => {
            if traction_pa[2] > 0.0 {
                return Some((
                    format!("tração ascendente na casca '{shell}' daria massa negativa."),
                    true,
                ));
            }
            (!vertical(traction_pa)).then(|| (format!("a tração na casca '{shell}' tem componente horizontal; só a vertical descendente (−Z) vira massa."), false))
        }
        Load::Thermal { member, .. } | Load::ImposedStrain { member, .. } => Some((
            format!("ação térmica ou deformação imposta na barra '{member}' não é peso."),
            false,
        )),
        Load::SupportDisplacement { node, .. } => {
            Some((format!("recalque no nó '{node}' não é peso."), false))
        }
    }
}

/// Weight (N, downward positive) of a load case converted to mass, from the
/// input alone: nodal forces, line loads over the flexible length, point
/// loads and shell tractions over the element area.
fn case_weight(input: &AnalysisInput, case: &LoadCase) -> f64 {
    let nodes: BTreeMap<&str, [f64; 3]> = input
        .nodes
        .iter()
        .map(|n| (n.id.as_str(), n.position_m))
        .collect();
    let members: BTreeMap<&str, &Member> =
        input.members.iter().map(|m| (m.id.as_str(), m)).collect();
    let shells: BTreeMap<&str, &Shell> = input.shells.iter().map(|m| (m.id.as_str(), m)).collect();
    let at = |n: &str| Vector3::from(nodes.get(n).copied().unwrap_or([0.0; 3]));
    let flexible = |m: &Member| {
        let a = at(&m.start_node) + Vector3::from(m.offsets_m[0]);
        let b = at(&m.end_node) + Vector3::from(m.offsets_m[1]);
        (b - a).norm()
    };
    case.loads
        .iter()
        .map(|load| match load {
            Load::Nodal { force_n, .. } => -force_n[2],
            Load::Distributed {
                member,
                start_n_per_m,
                end_n_per_m,
                ..
            } => {
                -0.5 * (start_n_per_m[2] + end_n_per_m[2])
                    * members.get(member.as_str()).map_or(0.0, |m| flexible(m))
            }
            Load::Point { force_n, .. } => -force_n[2],
            Load::ShellTraction { shell, traction_pa } => {
                -traction_pa[2]
                    * shells.get(shell.as_str()).map_or(0.0, |sh| {
                        quad_area(&sh.nodes.clone().map(|n| at(&n).into()))
                    })
            }
            _ => 0.0,
        })
        .sum()
}

/// Ledger of the mass sources from the input alone. Assumes a validated input.
pub fn ledger(input: &AnalysisInput, s: &ModalSettings) -> Vec<MassSourceReport> {
    let nodes: BTreeMap<&str, [f64; 3]> = input
        .nodes
        .iter()
        .map(|n| (n.id.as_str(), n.position_m))
        .collect();
    let members: BTreeMap<&str, &Member> =
        input.members.iter().map(|m| (m.id.as_str(), m)).collect();
    let shells: BTreeMap<&str, &Shell> = input.shells.iter().map(|m| (m.id.as_str(), m)).collect();
    let segments = crate::analysis::discretization_segments(input);
    let member_length = |m: &Member| {
        let a = Vector3::from(nodes[m.start_node.as_str()]) + Vector3::from(m.offsets_m[0]);
        let b = Vector3::from(nodes[m.end_node.as_str()]) + Vector3::from(m.offsets_m[1]);
        (b - a).norm()
    };
    // Volume per unit density: Σ area of each sub-element × its length.
    let member_volume = |m: &Member| {
        let length = member_length(m);
        let count = crate::analysis::segment_count(m, segments) as usize; // same subdivision as the assembly
        (0..count)
            .map(|k| {
                let mid = (k as f64 + 0.5) / count as f64;
                crate::analysis::section_at(m, mid).area_m2 * length / count as f64
            })
            .sum::<f64>()
    };
    let shell_area = |sh: &Shell| quad_area(&sh.nodes.clone().map(|n| nodes[n.as_str()]));
    let report =
        |id: &str, kind: &str, target: String, mass: f64, rot: [f64; 3], origin: &ValueOrigin| {
            MassSourceReport {
                id: id.into(),
                kind: kind.into(),
                target,
                mass_kg: [mass; 3],
                rotational_kg_m2: rot,
                source: origin.source.clone(),
                justification: origin.justification.clone(),
                density_kg_per_m3: None,
                nature: None,
                factor: None,
            }
        };
    let mut out = Vec::new();
    for d in &s.mass.density {
        let mass = match &d.target {
            MassTarget::Member(m) => d.density_kg_per_m3 * member_volume(members[m.as_str()]),
            MassTarget::Shell(m) => {
                let sh = shells[m.as_str()];
                d.density_kg_per_m3 * sh.thickness_m * shell_area(sh)
            }
        };
        let target = match &d.target {
            MassTarget::Member(m) => format!("member:{m}"),
            MassTarget::Shell(m) => format!("shell:{m}"),
        };
        let mut r = report(&d.id, "density", target, mass, [0.0; 3], &d.origin);
        r.density_kg_per_m3 = Some(d.density_kg_per_m3);
        out.push(r);
    }
    for n in &s.mass.nodal {
        let mut r = report(
            &n.id,
            "nodal",
            format!("node:{}", n.node),
            0.0,
            n.rotational_kg_m2,
            &n.origin,
        );
        r.mass_kg = n.translational_kg;
        out.push(r);
    }
    for c in &s.mass.load_cases {
        let weight = input
            .load_cases
            .iter()
            .find(|x| x.id == c.case)
            .map_or(0.0, |case| case_weight(input, case));
        let mut r = report(
            &c.id,
            "load_case",
            format!("case:{}", c.case),
            gravity_mass(weight, c.factor),
            [0.0; 3],
            &c.origin,
        );
        r.nature = Some(c.nature);
        r.factor = Some(c.factor);
        out.push(r);
    }
    out
}

pub fn ledger_total(sources: &[MassSourceReport]) -> [f64; 3] {
    let mut total = [0.0; 3];
    for s in sources {
        for (t, m) in total.iter_mut().zip(s.mass_kg) {
            *t += m;
        }
    }
    total
}

/// Element and nodal mass contributions over the discrete model, in global
/// axes, before the node frames: (nodes, 6n × 6n matrix).
pub struct MassBlock {
    pub nodes: Vec<usize>,
    pub matrix: DMatrix<f64>,
}

/// Mass blocks of every source. `None` with diagnostics when a nodal mass
/// falls on an inactive degree (it would be lost).
pub(crate) fn blocks(
    input: &AnalysisInput,
    s: &ModalSettings,
    model: &Discrete,
    node_index: &BTreeMap<&str, usize>,
    dof_active: &[[bool; 6]],
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<Vec<MassBlock>> {
    let mut out = Vec::new();
    let matrix = s.mass_matrix;
    let mut member_rho: BTreeMap<&str, f64> = BTreeMap::new();
    let mut shell_rho: BTreeMap<&str, f64> = BTreeMap::new();
    for d in &s.mass.density {
        match &d.target {
            MassTarget::Member(m) => member_rho.insert(m.as_str(), d.density_kg_per_m3),
            MassTarget::Shell(m) => shell_rho.insert(m.as_str(), d.density_kg_per_m3),
        };
    }
    // Load cases converted to mass: shell tractions and nodal forces by
    // element and node; line and point loads per sub-element from the span
    // loads of the assembly (the same split as the static solution).
    let mut shell_area_mass: BTreeMap<&str, f64> = BTreeMap::new();
    let mut nodal_load_mass: BTreeMap<usize, f64> = BTreeMap::new();
    let mut span_cases: Vec<(usize, f64)> = Vec::new();
    for c in &s.mass.load_cases {
        let Some(index) = input.load_cases.iter().position(|x| x.id == c.case) else {
            continue;
        };
        span_cases.push((index, c.factor));
        for load in &input.load_cases[index].loads {
            match load {
                Load::Nodal { node, force_n, .. } => {
                    *nodal_load_mass
                        .entry(node_index[node.as_str()])
                        .or_insert(0.0) += gravity_mass(-force_n[2], c.factor);
                }
                Load::ShellTraction { shell, traction_pa } => {
                    *shell_area_mass.entry(shell.as_str()).or_insert(0.0) +=
                        gravity_mass(-traction_pa[2], c.factor);
                }
                _ => {}
            }
        }
    }
    let mut refused = false;
    for bar in &model.elements {
        let label = bar.bar.label.as_str();
        let rho = member_rho.get(label).copied().unwrap_or(0.0);
        let p = &bar.bar.props;
        let length = bar.bar.length;
        // Uniform part (kg/m) and end lumps (kg) of the converted cases.
        let mut uniform = 0.0;
        let mut lumps = [0.0_f64; 2];
        for (index, factor) in &span_cases {
            for load in bar.bar.loads.get(*index).into_iter().flatten() {
                // Vertical component in global axes of a local vector.
                let down = |v: &Vector3<f64>| {
                    gravity_mass(-(bar.bar.rotation.transpose() * v)[2], *factor)
                };
                match load {
                    SpanLoad::Linear { w0, w1 } => {
                        let (m0, m1) = (down(w0), down(w1));
                        if (m0 - m1).abs() <= 1.0e-12 * m0.abs().max(m1.abs()) {
                            uniform += 0.5 * (m0 + m1);
                        } else {
                            // Statically equivalent end masses of the trapezoid.
                            lumps[0] += length * (2.0 * m0 + m1) / 6.0;
                            lumps[1] += length * (m0 + 2.0 * m1) / 6.0;
                        }
                    }
                    SpanLoad::Point { at, force, .. } => {
                        let m = down(force);
                        let t = (at / length).clamp(0.0, 1.0);
                        lumps[0] += m * (1.0 - t);
                        lumps[1] += m * t;
                    }
                    SpanLoad::Strain { .. } => {}
                }
            }
        }
        let mu = rho * p.area + uniform;
        if mu == 0.0 && lumps == [0.0; 2] {
            continue;
        }
        let polar = rho * (p.iy + p.iz);
        let block = bar_mass_with_lumps(bar, mu.max(0.0), polar, matrix, lumps);
        // A deduction (upward line or point load) is accepted only paired
        // with the positive mass of the same sub-element: net mass per
        // length not negative and the sub-element block semidefinite.
        let negative = mu < 0.0 || lumps.iter().any(|m| *m < 0.0);
        if negative {
            let scale = block.iter().fold(0.0_f64, |m, v| m.max(v.abs()));
            let least = nalgebra::SymmetricEigen::new(block.clone())
                .eigenvalues
                .iter()
                .fold(f64::INFINITY, |m, v| m.min(*v));
            if mu < 0.0 || least < -1.0e-12 * scale {
                refused = true;
                diagnostics.push(error_member("negative_mass", label, format!("Barra '{label}': a dedução convertida em massa (carga ascendente) é maior que a massa positiva do mesmo subelemento (massa linear líquida {mu:.6e} kg/m, menor autovalor do bloco {least:.3e}); a massa líquida seria negativa. Nada foi calculado.")));
                continue;
            }
        }
        out.push(MassBlock {
            nodes: bar.bar.nodes.to_vec(),
            matrix: block,
        });
    }
    for shell in &model.shells {
        let label = shell.label.as_str();
        let areal = shell_rho.get(label).copied().unwrap_or(0.0) * shell.thickness
            + shell_area_mass.get(label).copied().unwrap_or(0.0);
        if areal == 0.0 {
            continue;
        }
        out.push(MassBlock {
            nodes: shell.nodes.to_vec(),
            matrix: shell_mass(shell, areal, matrix),
        });
    }
    let mut nodal = |node: usize, diag: [f64; 6], id: &str, out: &mut Vec<MassBlock>| {
        for (dof, value) in diag.iter().enumerate() {
            if *value != 0.0 && !dof_active[node][dof] {
                refused = true;
                diagnostics.push(Diagnostic {
                    node: Some(model.labels[node].clone()),
                    dof: Some(crate::analysis::DOF_LABELS[dof].into()),
                    ..error_node("mass_on_inactive_dof", &model.labels[node], format!("Massa '{id}' no grau {} do nó '{}', que nenhum elemento usa: a massa seria perdida. Nada foi calculado.", crate::analysis::DOF_LABELS[dof], model.labels[node]))
                });
            }
        }
        let mut m = DMatrix::zeros(6, 6);
        for (k, v) in diag.iter().enumerate() {
            m[(k, k)] = *v;
        }
        out.push(MassBlock {
            nodes: vec![node],
            matrix: m,
        });
    };
    for n in &s.mass.nodal {
        let node = node_index[n.node.as_str()];
        let t = n.translational_kg;
        let r = n.rotational_kg_m2;
        nodal(node, [t[0], t[1], t[2], r[0], r[1], r[2]], &n.id, &mut out);
    }
    for (node, mass) in nodal_load_mass {
        if mass != 0.0 {
            nodal(
                node,
                [mass, mass, mass, 0.0, 0.0, 0.0],
                "caso convertido em massa",
                &mut out,
            );
        }
    }
    (!refused).then_some(out)
}

/// Unit rigid translation along global `d` in a node frame (rows = local axes).
pub fn frame_translation(frame: &Matrix3<f64>, d: usize) -> [f64; 3] {
    [frame[(0, d)], frame[(1, d)], frame[(2, d)]]
}
