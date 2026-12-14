//! Multipoint constraints by exact master–slave elimination (PRU-024).
//!
//! Rigid links, linear equations and rigid diaphragms are written as relations
//! u_dep = Σ cₖ·uₖ in global axes. Before any assembly the relations are checked
//! for dependent degrees with two definitions (redundant or conflicting),
//! dependency cycles, conflicts with fixed supports and dependent nodes with
//! rotated support axes; each problem is reported with constraint, node and
//! degree. Accepted relations are flattened (chains substituted) and applied by
//! the transformation u = T·q. No penalty stiffness is ever added.
//!
//! The functions here work on degrees of freedom of nodes, independently of
//! the element type, so they serve bars and the surface elements to come.
use crate::contract::*;
use crate::coupling::*;
use nalgebra::Vector3;
use std::collections::{BTreeMap, BTreeSet};

pub const DOF_LABELS: [&str; 6] = ["ux", "uy", "uz", "rx", "ry", "rz"];
/// Relative tolerance used to call two definitions of the same dependent degree
/// identical (redundant) instead of different (conflicting).
pub const SAME_RELATION_TOLERANCE: f64 = 1.0e-12;
/// Relative tolerance of the client check of the returned kinematics.
pub const KINEMATIC_TOLERANCE: f64 = 1.0e-9;
pub const RIGID_DIAPHRAGM_HYPOTHESIS: &str = "Diafragma rígido no plano horizontal XY: ux, uy e rz de cada nó seguem o mestre (ux = ux_m − rz_m·Δy, uy = uy_m + rz_m·Δx, rz = rz_m); a deformação da laje no próprio plano é desprezada; uz, rx e ry permanecem independentes.";
pub const FLEXIBLE_DIAPHRAGM_HYPOTHESIS: &str = "Diafragma flexível: nenhum vínculo no plano; a rigidez no plano vem apenas dos elementos do modelo.";
pub const SEMIRIGID_DIAPHRAGM_HYPOTHESIS: &str = "Diafragma semirrígido: nenhum vínculo no plano; a rigidez no plano vem da membrana das cascas da laje (MITC4, PRU-023). A distorção em relação ao melhor movimento rígido é informada por caso.";
/// Above this distortion ratio a flexible or semi-rigid diaphragm reports that
/// a rigid hypothesis would hide relevant deformation, unless the caller gave
/// its own limit in `InPlaneProperties::max_deformation_ratio`.
pub const DEFAULT_DISTORTION_LIMIT: f64 = 0.1;
pub const DEEP_BEAM_MODEL: &str = "Laje estimada como viga-parede biapoiada sob carga uniforme no próprio plano: δ = H·(5L³/(384·E·I) + L/(8·G·As)), I = t_ef·B³/12, As = 5/6·t_ef·B, t_ef = t·(1 − aberturas); comparada com a flexibilidade lateral do mestre para a mesma força H.";

fn diagnostic(severity: Severity, code: &str, message: String) -> Diagnostic {
    Diagnostic {
        severity,
        code: code.into(),
        message,
        node: None,
        member: None,
        dof: None,
        constraint: None,
        mode: Vec::new(),
    }
}

fn located(
    severity: Severity,
    code: &str,
    constraint: &str,
    node: Option<&str>,
    dof: Option<usize>,
    message: String,
) -> Diagnostic {
    Diagnostic {
        constraint: Some(constraint.into()),
        node: node.map(Into::into),
        dof: dof.map(|d| DOF_LABELS[d].into()),
        ..diagnostic(severity, code, message)
    }
}

fn error(
    code: &str,
    constraint: &str,
    node: Option<&str>,
    dof: Option<usize>,
    message: String,
) -> Diagnostic {
    located(Severity::Error, code, constraint, node, dof, message)
}

fn bad_id(id: &str) -> bool {
    id.trim().is_empty()
        || id.chars().count() > MAX_ID_CHARACTERS
        || id.chars().any(char::is_control)
}

fn positive(value: f64) -> bool {
    value.is_finite() && value > 0.0
}

/// Contract checks that need no assembly: identities, references and values.
pub fn validate(input: &AnalysisInput, out: &mut Vec<Diagnostic>) {
    let coupling = &input.coupling;
    let nodes: BTreeSet<&str> = input.nodes.iter().map(|n| n.id.as_str()).collect();
    let shell_nodes: BTreeSet<&str> = input
        .shells
        .iter()
        .flat_map(|s| s.nodes.iter().map(String::as_str))
        .collect();
    let mut ids = BTreeSet::new();
    let mut identity = |id: &str, kind: &str, out: &mut Vec<Diagnostic>| {
        if bad_id(id) {
            out.push(diagnostic(Severity::Error, "invalid_identifier", format!("Identificador de {kind} vazio, com controle ou acima de {MAX_ID_CHARACTERS} caracteres.")));
        } else if !ids.insert(id.to_owned()) {
            out.push(error("duplicate_constraint", id, None, None, format!("Identificador '{id}' repetido entre vínculos, equações, diafragmas e subsistemas.")));
        }
    };
    let missing = |id: &str, node: &str, out: &mut Vec<Diagnostic>| {
        if !nodes.contains(node) {
            out.push(error(
                "unknown_node",
                id,
                Some(node),
                None,
                format!("'{id}' referencia o nó inexistente '{node}'."),
            ));
            true
        } else {
            false
        }
    };
    for link in &coupling.rigid_links {
        identity(&link.id, "vínculo rígido", out);
        let a = missing(&link.id, &link.master_node, out);
        let b = missing(&link.id, &link.slave_node, out);
        if !a && !b && link.master_node == link.slave_node {
            out.push(error(
                "link_to_itself",
                &link.id,
                Some(&link.slave_node),
                None,
                format!("Vínculo '{}': mestre e dependente são o mesmo nó.", link.id),
            ));
        }
        if !link.coupled.iter().any(|c| *c) {
            out.push(error(
                "link_without_dof",
                &link.id,
                Some(&link.slave_node),
                None,
                format!("Vínculo '{}': nenhum grau acoplado.", link.id),
            ));
        }
    }
    for equation in &coupling.equations {
        identity(&equation.id, "equação de restrição", out);
        let id = equation.id.as_str();
        if equation.terms.len() < 2 {
            out.push(error("invalid_equation", id, None, None, format!("Equação '{id}': informe ao menos dois termos; um termo único é um apoio, não um vínculo.")));
            continue;
        }
        let mut seen = BTreeSet::new();
        for (k, term) in equation.terms.iter().enumerate() {
            if missing(id, &term.node, out) {
                continue;
            }
            if term.dof >= 6 || !term.coefficient.is_finite() {
                out.push(error(
                    "invalid_equation",
                    id,
                    Some(&term.node),
                    None,
                    format!(
                        "Equação '{id}', termo {}: grau de 0 a 5 e coeficiente finito.",
                        k + 1
                    ),
                ));
                continue;
            }
            if !seen.insert((term.node.as_str(), term.dof)) {
                out.push(error("invalid_equation", id, Some(&term.node), Some(term.dof), format!("Equação '{id}': o grau {} do nó '{}' aparece mais de uma vez; some os coeficientes.", DOF_LABELS[term.dof], term.node)));
            }
        }
        let first = &equation.terms[0];
        if first.coefficient == 0.0 {
            out.push(error("invalid_equation", id, Some(&first.node), (first.dof < 6).then_some(first.dof), format!("Equação '{id}': o primeiro termo é o grau dependente e seu coeficiente não pode ser nulo.")));
        } else if equation.terms[1..].iter().all(|t| t.coefficient == 0.0) {
            out.push(error("equation_is_restraint", id, Some(&first.node), (first.dof < 6).then_some(first.dof), format!("Equação '{id}': todos os demais coeficientes são nulos, o que anula o grau dependente; use um apoio explícito.")));
        }
    }
    for diaphragm in &coupling.diaphragms {
        identity(&diaphragm.id, "diafragma", out);
        let id = diaphragm.id.as_str();
        missing(id, &diaphragm.master_node, out);
        let mut seen = BTreeSet::new();
        for node in &diaphragm.nodes {
            missing(id, node, out);
            if !seen.insert(node.as_str()) {
                out.push(error(
                    "duplicate_diaphragm_node",
                    id,
                    Some(node),
                    None,
                    format!("Diafragma '{id}': o nó '{node}' aparece mais de uma vez."),
                ));
            }
        }
        seen.remove(diaphragm.master_node.as_str());
        if seen.is_empty() {
            out.push(error(
                "empty_diaphragm",
                id,
                Some(&diaphragm.master_node),
                None,
                format!("Diafragma '{id}': informe ao menos um nó além do mestre."),
            ));
        }
        if diaphragm
            .mass_centre_m
            .is_some_and(|c| c.iter().any(|v| !v.is_finite()))
        {
            out.push(error(
                "invalid_diaphragm",
                id,
                None,
                None,
                format!("Diafragma '{id}': centro de massa não finito."),
            ));
        }
        if let Some(p) = &diaphragm.in_plane
            && !(positive(p.thickness_m)
                && positive(p.elastic_modulus_pa)
                && positive(p.shear_modulus_pa)
                && p.opening_ratio.is_finite()
                && (0.0..1.0).contains(&p.opening_ratio)
                && positive(p.max_deformation_ratio)
                && p.max_opening_ratio.is_finite()
                && (0.0..1.0).contains(&p.max_opening_ratio))
        {
            out.push(error("invalid_diaphragm", id, None, None, format!("Diafragma '{id}': espessura (m), E e G (Pa) positivos; aberturas e limite de aberturas em [0, 1); limite da razão de deformação positivo.")));
        }
        if diaphragm.kind == DiaphragmKind::SemiRigid {
            for node in std::iter::once(&diaphragm.master_node).chain(&diaphragm.nodes) {
                if nodes.contains(node.as_str()) && !shell_nodes.contains(node.as_str()) {
                    out.push(error("semirigid_diaphragm_requires_shells", id, Some(node), None, format!("Diafragma semirrígido '{id}': o nó '{node}' não pertence a nenhum elemento de casca. A rigidez no plano vem só da membrana das cascas da laje; o diafragma não é convertido em rígido nem em flexível.")));
                }
            }
        }
    }
    let mut owner: BTreeMap<&str, &str> = BTreeMap::new();
    for sub in &coupling.substructures {
        identity(&sub.id, "subsistema", out);
        if sub.internal_nodes.is_empty() {
            out.push(error(
                "empty_substructure",
                &sub.id,
                None,
                None,
                format!(
                    "Subsistema '{}': informe os nós internos a condensar.",
                    sub.id
                ),
            ));
        }
        for node in &sub.internal_nodes {
            if missing(&sub.id, node, out) {
                continue;
            }
            if let Some(other) = owner.insert(node.as_str(), sub.id.as_str()) {
                out.push(error("node_in_two_substructures", &sub.id, Some(node), None, format!("O nó '{node}' é interno aos subsistemas '{other}' e '{}'; os subsistemas devem ser disjuntos.", sub.id)));
            }
        }
    }
}

/// One relation u(node, dof) = Σ c·u(node', dof'), global axes, by node id.
#[derive(Clone, Debug, PartialEq)]
pub struct Relation {
    pub constraint: String,
    pub node: String,
    pub dof: usize,
    pub terms: Vec<(String, usize, f64)>,
}

fn push_nonzero(terms: &mut Vec<(String, usize, f64)>, node: &str, dof: usize, c: f64) {
    if c != 0.0 {
        terms.push((node.to_owned(), dof, c));
    }
}

/// Relations implied by the input, before any consistency check. Requires a
/// validated input (known nodes).
pub fn relations(input: &AnalysisInput) -> Vec<Relation> {
    let position: BTreeMap<&str, Vector3<f64>> = input
        .nodes
        .iter()
        .map(|n| (n.id.as_str(), Vector3::from(n.position_m)))
        .collect();
    let mut out = Vec::new();
    for link in &input.coupling.rigid_links {
        let (Some(m), Some(s)) = (
            position.get(link.master_node.as_str()),
            position.get(link.slave_node.as_str()),
        ) else {
            continue;
        };
        let r = s - m;
        let master = link.master_node.as_str();
        for dof in (0..6).filter(|d| link.coupled[*d]) {
            let mut terms = vec![(master.to_owned(), dof, 1.0)];
            // θ × r, component by component.
            match dof {
                0 => {
                    push_nonzero(&mut terms, master, 4, r.z);
                    push_nonzero(&mut terms, master, 5, -r.y);
                }
                1 => {
                    push_nonzero(&mut terms, master, 5, r.x);
                    push_nonzero(&mut terms, master, 3, -r.z);
                }
                2 => {
                    push_nonzero(&mut terms, master, 3, r.y);
                    push_nonzero(&mut terms, master, 4, -r.x);
                }
                _ => {}
            }
            out.push(Relation {
                constraint: link.id.clone(),
                node: link.slave_node.clone(),
                dof,
                terms,
            });
        }
    }
    for equation in &input.coupling.equations {
        let Some((first, rest)) = equation.terms.split_first() else {
            continue;
        };
        if first.coefficient == 0.0 || first.dof >= 6 {
            continue;
        }
        let mut terms = Vec::new();
        for term in rest {
            push_nonzero(
                &mut terms,
                &term.node,
                term.dof,
                -term.coefficient / first.coefficient,
            );
        }
        out.push(Relation {
            constraint: equation.id.clone(),
            node: first.node.clone(),
            dof: first.dof,
            terms,
        });
    }
    for diaphragm in &input.coupling.diaphragms {
        if diaphragm.kind != DiaphragmKind::Rigid {
            continue;
        }
        let Some(m) = position.get(diaphragm.master_node.as_str()) else {
            continue;
        };
        let master = diaphragm.master_node.as_str();
        let mut seen = BTreeSet::new();
        for node in &diaphragm.nodes {
            if node == master || !seen.insert(node.as_str()) {
                continue;
            }
            let Some(p) = position.get(node.as_str()) else {
                continue;
            };
            let r = p - m;
            let mut ux = vec![(master.to_owned(), 0, 1.0)];
            push_nonzero(&mut ux, master, 5, -r.y);
            let mut uy = vec![(master.to_owned(), 1, 1.0)];
            push_nonzero(&mut uy, master, 5, r.x);
            for (dof, terms) in [(0, ux), (1, uy), (5, vec![(master.to_owned(), 5, 1.0)])] {
                out.push(Relation {
                    constraint: diaphragm.id.clone(),
                    node: node.clone(),
                    dof,
                    terms,
                });
            }
        }
    }
    out
}

type Key = (usize, usize);
/// A relation by node index: (constraint id, dependent degree, terms).
type IndexedRelation = (String, Key, Vec<(Key, f64)>);

/// Accepted relations, flattened onto independent degrees (node index, dof).
#[derive(Clone, Debug, Default)]
pub struct Plan {
    /// Dependent degree → (constraint id, terms on independent degrees).
    pub dependents: BTreeMap<Key, (String, Vec<(Key, f64)>)>,
    pub diaphragms: Vec<DiaphragmPlan>,
}

#[derive(Clone, Debug)]
pub struct DiaphragmPlan {
    pub id: String,
    pub kind: DiaphragmKind,
    pub master: usize,
    pub master_label: String,
    pub nodes: usize,
    pub dependent_dofs: usize,
    pub centre: Vector3<f64>,
    pub extent: [f64; 2],
    pub mass_centre: Option<[f64; 3]>,
    pub in_plane: Option<InPlaneProperties>,
    /// Master first, then the other nodes (node indices).
    pub node_indices: Vec<usize>,
}

fn merged(terms: &[(Key, f64)]) -> BTreeMap<Key, f64> {
    let mut map = BTreeMap::new();
    for (key, c) in terms {
        *map.entry(*key).or_insert(0.0) += c;
    }
    map.retain(|_, c| *c != 0.0);
    map
}

fn same(a: &BTreeMap<Key, f64>, b: &BTreeMap<Key, f64>) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|((ka, ca), (kb, cb))| {
            ka == kb && (ca - cb).abs() <= SAME_RELATION_TOLERANCE * ca.abs().max(cb.abs()).max(1.0)
        })
}

/// Pre-solve consistency of the constraints. Returns `None` (with error
/// diagnostics) when any dependent degree is defined twice, a cycle exists, a
/// dependent degree is fixed by a support or a dependent node has rotated
/// support axes. Never resolves with inconsistent constraints.
pub fn plan(
    input: &AnalysisInput,
    index: &BTreeMap<&str, usize>,
    out: &mut Vec<Diagnostic>,
) -> Option<Plan> {
    let label = |i: usize| input.nodes[i].id.as_str();
    let raw: Vec<IndexedRelation> = relations(input)
        .into_iter()
        .map(|r| {
            (
                r.constraint,
                (index[r.node.as_str()], r.dof),
                r.terms
                    .iter()
                    .map(|(n, d, c)| ((index[n.as_str()], *d), *c))
                    .collect(),
            )
        })
        .collect();
    let mut failed = false;
    let mut defined: BTreeMap<Key, (String, BTreeMap<Key, f64>)> = BTreeMap::new();
    for (constraint, key, terms) in &raw {
        let terms = merged(terms);
        if let Some((first, previous)) = defined.get(key) {
            failed = true;
            let (node, dof) = (label(key.0), DOF_LABELS[key.1]);
            if same(previous, &terms) {
                out.push(error("redundant_constraint", constraint, Some(node), Some(key.1), format!("O grau {dof} do nó '{node}' já é dependente por '{first}' com a mesma relação; '{constraint}' é redundante. Retire um dos dois; nenhum é descartado automaticamente.")));
            } else {
                out.push(error("conflicting_constraints", constraint, Some(node), Some(key.1), format!("O grau {dof} do nó '{node}' é dependente de dois mestres: '{first}' e '{constraint}' definem relações diferentes (nó escravo de dois mestres). Una os vínculos ou escolha outro grau dependente.")));
            }
            continue;
        }
        if terms.contains_key(key) {
            failed = true;
            out.push(error(
                "constraint_cycle",
                constraint,
                Some(label(key.0)),
                Some(key.1),
                format!(
                    "'{constraint}': o grau {} do nó '{}' depende de si mesmo.",
                    DOF_LABELS[key.1],
                    label(key.0)
                ),
            ));
            continue;
        }
        defined.insert(*key, (constraint.clone(), terms));
    }
    let supports: BTreeMap<usize, &Support> = input
        .supports
        .iter()
        .filter_map(|s| index.get(s.node.as_str()).map(|i| (*i, s)))
        .collect();
    let mut rotated_reported = BTreeSet::new();
    for (key, (constraint, _)) in &defined {
        let Some(support) = supports.get(&key.0) else {
            continue;
        };
        let node = label(key.0);
        if support.axes.is_some() {
            if rotated_reported.insert(key.0) {
                failed = true;
                out.push(error("constraint_on_rotated_support", constraint, Some(node), Some(key.1), format!("O nó '{node}' tem grau dependente de '{constraint}' e apoio em eixos girados; descreva o apoio em eixos globais ou apoie o nó mestre.")));
            }
            continue;
        }
        if support.conditions[key.1] == SupportCondition::Fixed {
            failed = true;
            out.push(error("constraint_conflicts_with_support", constraint, Some(node), Some(key.1), format!("O grau {} do nó '{node}' é dependente de '{constraint}' e também está fixo no apoio. A restrição conflita com o apoio: apoie o nó mestre ou desacople o grau.", DOF_LABELS[key.1])));
        }
    }
    // Cycles through dependent degrees (iterative depth-first search).
    let mut state: BTreeMap<Key, u8> = BTreeMap::new();
    let mut order = Vec::new();
    for start in defined.keys() {
        if state.contains_key(start) {
            continue;
        }
        let mut stack: Vec<(Key, Vec<Key>)> = vec![(*start, next(&defined, start))];
        state.insert(*start, 1);
        while let Some((key, children)) = stack.last_mut() {
            if let Some(child) = children.pop() {
                match state.get(&child) {
                    None => {
                        state.insert(child, 1);
                        let grand = next(&defined, &child);
                        stack.push((child, grand));
                    }
                    Some(1) => {
                        failed = true;
                        let at = stack.iter().position(|(k, _)| *k == child).unwrap_or(0);
                        let chain: Vec<String> = stack[at..]
                            .iter()
                            .map(|(k, _)| {
                                format!("{}:{} ('{}')", label(k.0), DOF_LABELS[k.1], defined[k].0)
                            })
                            .collect();
                        let constraint = defined[&child].0.clone();
                        out.push(error("constraint_cycle", &constraint, Some(label(child.0)), Some(child.1), format!("Dependência circular entre vínculos: {} → {}:{}. Escolha um único mestre para a cadeia.", chain.join(" → "), label(child.0), DOF_LABELS[child.1])));
                    }
                    Some(_) => {}
                }
            } else {
                let key = *key;
                state.insert(key, 2);
                order.push(key);
                stack.pop();
            }
        }
    }
    if failed {
        return None;
    }
    // Post-order: every dependent referenced is flattened before its users.
    let mut dependents: BTreeMap<Key, (String, Vec<(Key, f64)>)> = BTreeMap::new();
    for key in order {
        let (constraint, terms) = &defined[&key];
        let mut flat: BTreeMap<Key, f64> = BTreeMap::new();
        for (term, c) in terms {
            if let Some((_, expansion)) = dependents.get(term) {
                for (inner, ci) in expansion {
                    *flat.entry(*inner).or_insert(0.0) += c * ci;
                }
            } else {
                *flat.entry(*term).or_insert(0.0) += c;
            }
        }
        flat.retain(|_, c| *c != 0.0);
        dependents.insert(key, (constraint.clone(), flat.into_iter().collect()));
    }
    let diaphragms = input
        .coupling
        .diaphragms
        .iter()
        .map(|d| {
            let master = index[d.master_node.as_str()];
            let members: BTreeSet<usize> = d
                .nodes
                .iter()
                .map(|n| index[n.as_str()])
                .filter(|i| *i != master)
                .collect();
            let points: Vec<Vector3<f64>> = std::iter::once(master)
                .chain(members.iter().copied())
                .map(|i| Vector3::from(input.nodes[i].position_m))
                .collect();
            let centre = points.iter().sum::<Vector3<f64>>() / points.len() as f64;
            let (lo, hi) = points.iter().fold(
                (
                    Vector3::repeat(f64::INFINITY),
                    Vector3::repeat(f64::NEG_INFINITY),
                ),
                |(lo, hi), p| (lo.inf(p), hi.sup(p)),
            );
            DiaphragmPlan {
                id: d.id.clone(),
                kind: d.kind,
                master,
                master_label: d.master_node.clone(),
                nodes: members.len(),
                dependent_dofs: if d.kind == DiaphragmKind::Rigid {
                    3 * members.len()
                } else {
                    0
                },
                centre,
                extent: [hi.x - lo.x, hi.y - lo.y],
                mass_centre: d.mass_centre_m,
                in_plane: d.in_plane.clone(),
                node_indices: std::iter::once(master)
                    .chain(members.iter().copied())
                    .collect(),
            }
        })
        .collect();
    Some(Plan {
        dependents,
        diaphragms,
    })
}

fn next(defined: &BTreeMap<Key, (String, BTreeMap<Key, f64>)>, key: &Key) -> Vec<Key> {
    defined[key]
        .1
        .keys()
        .filter(|k| defined.contains_key(k))
        .copied()
        .collect()
}

/// Rigid-diaphragm criterion and centres. `flexibility` is the 3×3 flexibility
/// of the master in (ux, uy, rz) with the other degrees free, when available.
pub fn report_diaphragm(
    d: &DiaphragmPlan,
    master_position: Vector3<f64>,
    flexibility: Option<[[f64; 3]; 3]>,
    out: &mut Vec<Diagnostic>,
) -> DiaphragmReport {
    let id = d.id.as_str();
    let master = d.master_label.as_str();
    // Only a rigid floor has a single rotation: the centre of rigidity of a
    // flexible or semi-rigid floor is not defined by the master alone.
    let rigidity_centre = flexibility
        .filter(|f| d.kind == DiaphragmKind::Rigid && f[2][2] > 0.0)
        .map(|f| {
            [
                master_position.x - f[2][1] / f[2][2],
                master_position.y + f[2][0] / f[2][2],
            ]
        });
    let eccentricity = match (d.mass_centre, rigidity_centre) {
        (Some(m), Some(r)) => Some([m[0] - r[0], m[1] - r[1]]),
        _ => None,
    };
    let mut check = None;
    match d.kind {
        DiaphragmKind::Rigid => {
            out.push(located(Severity::Information, "rigid_diaphragm_hypothesis", id, Some(master), None, format!("Diafragma '{id}' (mestre '{master}', {} nós): {RIGID_DIAPHRAGM_HYPOTHESIS} {} graus eliminados por transformação exata.", d.nodes, d.dependent_dofs)));
            match (&d.in_plane, flexibility) {
                (None, _) => out.push(located(Severity::Warning, "rigid_diaphragm_unverified", id, Some(master), None, format!("Diafragma rígido '{id}': propriedades da laje no plano não informadas; o critério de uso não foi conferido e a hipótese permanece não verificada."))),
                (Some(_), None) => out.push(located(Severity::Warning, "rigid_diaphragm_unverified", id, Some(master), None, format!("Diafragma rígido '{id}': a flexibilidade lateral do mestre não pôde ser obtida (grau no plano apoiado ou em eixos girados); critério não conferido."))),
                (Some(p), Some(f)) => {
                    let t = p.thickness_m * (1.0 - p.opening_ratio);
                    let slab = |span: f64, depth: f64| {
                        if span <= 0.0 {
                            return 0.0;
                        }
                        if depth <= 0.0 {
                            return f64::INFINITY;
                        }
                        let inertia = t * depth.powi(3) / 12.0;
                        let shear_area = 5.0 / 6.0 * t * depth;
                        5.0 * span.powi(3) / (384.0 * p.elastic_modulus_pa * inertia)
                            + span / (8.0 * p.shear_modulus_pa * shear_area)
                    };
                    let [lx, ly] = d.extent;
                    let ratio = |slab: f64, lateral: f64| {
                        if lateral > 0.0 { slab / lateral } else { f64::INFINITY }
                    };
                    // Force along X: the slab spans Ly with depth Lx.
                    let ratio_x = ratio(slab(ly, lx), f[0][0]);
                    let ratio_y = ratio(slab(lx, ly), f[1][1]);
                    let deformation_ok = ratio_x <= p.max_deformation_ratio && ratio_y <= p.max_deformation_ratio;
                    let openings_ok = p.opening_ratio <= p.max_opening_ratio;
                    if !deformation_ok {
                        out.push(located(Severity::Warning, "rigid_diaphragm_deformation_relevant", id, Some(master), None, format!("Diafragma rígido '{id}': a deformação estimada da laje no plano é {:.3} (X) e {:.3} (Y) da deformação lateral do mestre, acima do limite adotado {:.3}. A hipótese rígida elimina deformação relevante; use diafragma semirrígido (cascas, PRU-023) ou registre a justificativa.", ratio_x, ratio_y, p.max_deformation_ratio)));
                    }
                    if !openings_ok {
                        out.push(located(Severity::Warning, "rigid_diaphragm_large_openings", id, Some(master), None, format!("Diafragma rígido '{id}': aberturas de {:.0}% da laje, acima de {:.0}%. A hipótese rígida pode não representar a laje.", 100.0 * p.opening_ratio, 100.0 * p.max_opening_ratio)));
                    }
                    check = Some(InPlaneCheck {
                        deformation_ratio_x: ratio_x,
                        deformation_ratio_y: ratio_y,
                        max_deformation_ratio: p.max_deformation_ratio,
                        opening_ratio: p.opening_ratio,
                        max_opening_ratio: p.max_opening_ratio,
                        passed: deformation_ok && openings_ok,
                        model: DEEP_BEAM_MODEL.into(),
                    });
                }
            }
        }
        DiaphragmKind::Flexible => out.push(located(
            Severity::Information,
            "flexible_diaphragm_hypothesis",
            id,
            Some(master),
            None,
            format!("Diafragma '{id}': {FLEXIBLE_DIAPHRAGM_HYPOTHESIS}"),
        )),
        DiaphragmKind::SemiRigid => out.push(located(
            Severity::Information,
            "semirigid_diaphragm_hypothesis",
            id,
            Some(master),
            None,
            format!(
                "Diafragma '{id}' ({} nós): {SEMIRIGID_DIAPHRAGM_HYPOTHESIS}",
                d.nodes + 1
            ),
        )),
    }
    DiaphragmReport {
        id: d.id.clone(),
        kind: d.kind,
        master_node: d.master_label.clone(),
        nodes: d.nodes,
        dependent_dofs: d.dependent_dofs,
        geometric_centre_m: d.centre.into(),
        mass_centre_m: d.mass_centre,
        rigidity_centre_m: rigidity_centre,
        eccentricity_m: eccentricity,
        in_plane_check: check,
        hypothesis: match d.kind {
            DiaphragmKind::Rigid => RIGID_DIAPHRAGM_HYPOTHESIS.into(),
            DiaphragmKind::Flexible => FLEXIBLE_DIAPHRAGM_HYPOTHESIS.into(),
            DiaphragmKind::SemiRigid => SEMIRIGID_DIAPHRAGM_HYPOTHESIS.into(),
        },
        in_plane_distortion: Vec::new(),
    }
}

/// Least-squares rigid motion of the diaphragm nodes in its plane (XY) and the
/// largest departure from it. `points` and `displacements` are global (m).
pub fn in_plane_distortion(
    case: &str,
    points: &[Vector3<f64>],
    displacements: &[[f64; 2]],
) -> InPlaneDistortion {
    let n = points.len().max(1) as f64;
    let c = points.iter().sum::<Vector3<f64>>() / n;
    let mean = displacements
        .iter()
        .fold([0.0, 0.0], |a, u| [a[0] + u[0] / n, a[1] + u[1] / n]);
    let (mut num, mut den) = (0.0, 0.0);
    for (p, u) in points.iter().zip(displacements) {
        let (dx, dy) = (p.x - c.x, p.y - c.y);
        num += dx * (u[1] - mean[1]) - dy * (u[0] - mean[0]);
        den += dx * dx + dy * dy;
    }
    let theta = if den > 0.0 { num / den } else { 0.0 };
    let (mut deviation, mut largest) = (0.0_f64, 0.0_f64);
    for (p, u) in points.iter().zip(displacements) {
        let (dx, dy) = (p.x - c.x, p.y - c.y);
        let rigid = [mean[0] - theta * dy, mean[1] + theta * dx];
        deviation = deviation.max((u[0] - rigid[0]).hypot(u[1] - rigid[1]));
        largest = largest.max(u[0].hypot(u[1]));
    }
    InPlaneDistortion {
        case: case.into(),
        max_in_plane_displacement_m: largest,
        max_deviation_from_rigid_m: deviation,
        ratio: if largest > 0.0 {
            deviation / largest
        } else {
            0.0
        },
        rigid_translation_m: mean,
        rigid_rotation_rad: theta,
    }
}

/// Client-side check of a solved result: the returned displacements satisfy
/// every relation of the input. It does not trust the worker's elimination.
pub fn recheck_kinematics(input: &AnalysisInput, result: &AnalysisResult) -> Result<(), String> {
    let relations = relations(input);
    if relations.is_empty() {
        return Ok(());
    }
    for case in &result.cases {
        let values: BTreeMap<&str, [f64; 6]> = case
            .displacements
            .iter()
            .map(|d| {
                let t = d.translation_m.unwrap_or([0.0; 3]);
                let r = d.rotation_rad.unwrap_or([0.0; 3]);
                (d.node.as_str(), [t[0], t[1], t[2], r[0], r[1], r[2]])
            })
            .collect();
        let value = |node: &str, dof: usize| values.get(node).map_or(0.0, |v| v[dof]);
        for relation in &relations {
            let lhs = value(&relation.node, relation.dof);
            let mut rhs = 0.0;
            let mut scale = lhs.abs();
            for (node, dof, c) in &relation.terms {
                let term = c * value(node, *dof);
                rhs += term;
                scale += term.abs();
            }
            if (lhs - rhs).abs() > KINEMATIC_TOLERANCE * scale {
                return Err(format!(
                    "caso '{}': o grau {} do nó '{}' não satisfaz '{}' ({lhs:.6e} ≠ {rhs:.6e})",
                    case.id, DOF_LABELS[relation.dof], relation.node, relation.constraint
                ));
            }
        }
    }
    Ok(())
}

/// Rows of T: equation `r` of the extended numbering (independent equations
/// first, then the dependent ones) as a combination of independent equations.
pub struct Transformation {
    /// Number of independent (free and prescribed) equations.
    pub independent: usize,
    /// For each dependent equation `independent + k`, its terms, with
    /// distinct equation indices.
    pub dependent: Vec<Vec<(usize, f64)>>,
}

impl Transformation {
    fn row(&self, r: usize) -> std::borrow::Cow<'_, [(usize, f64)]> {
        if r < self.independent {
            std::borrow::Cow::Owned(vec![(r, 1.0)])
        } else {
            std::borrow::Cow::Borrowed(&self.dependent[r - self.independent])
        }
    }

    /// K* = Tᵀ·K·T for a symmetric matrix stored as its upper triangle.
    pub fn matrix(
        &self,
        full: &crate::sparse::SymmetricTriplets,
    ) -> crate::sparse::SymmetricTriplets {
        let mut out = crate::sparse::SymmetricTriplets::new(self.independent);
        for (r, c, v) in full.entries() {
            let (rr, rc) = (self.row(r), self.row(c));
            if r == c {
                // Rows are merged (distinct indices): each unordered pair once.
                for (i, (a, ca)) in rr.iter().enumerate() {
                    for (b, cb) in &rr[i..] {
                        out.add_upper(*a, *b, ca * cb * v);
                    }
                }
            } else {
                for (a, ca) in rr.iter() {
                    for (b, cb) in rc.iter() {
                        let value = ca * cb * v;
                        out.add_upper(*a, *b, if a == b { 2.0 * value } else { value });
                    }
                }
            }
        }
        out
    }

    /// F* = Tᵀ·F.
    pub fn vector(&self, full: &[f64]) -> Vec<f64> {
        let mut out = full[..self.independent].to_vec();
        for (k, terms) in self.dependent.iter().enumerate() {
            let value = full[self.independent + k];
            if value != 0.0 {
                for (j, c) in terms {
                    out[*j] += c * value;
                }
            }
        }
        out
    }

    /// u = T·q.
    pub fn expand(&self, independent: &[f64]) -> Vec<f64> {
        let mut out = independent.to_vec();
        for terms in &self.dependent {
            out.push(terms.iter().map(|(j, c)| c * independent[*j]).sum());
        }
        out
    }
}
