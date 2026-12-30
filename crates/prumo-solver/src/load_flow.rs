//! PRU-025: fluxo de forças pelos elementos, nós e vínculos de um resultado.
//!
//! A partir da entrada e dos deslocamentos devolvidos, recalcula no cliente a
//! força que cada elemento exerce sobre cada um dos seus nós
//! (−(K_e·u_e + f_e), f_e = forças de engastamento perfeito), a resultante das
//! cargas aplicadas diretamente em cada elemento e o equilíbrio de cada nó:
//! Σ forças dos elementos + cargas nodais + reação = 0 nos nós sem vínculo.
//! Nos nós com vínculo multiponto o resíduo é a força do vínculo, e cada grupo
//! de vínculos fechado tem resultante nula (é interno). Nada aqui confia nos
//! esforços declarados pelo processo isolado, exceto nas barras de seção
//! variável, cujos nós internos não são devolvidos: nelas usam-se as forças de
//! extremidade declaradas, e o equilíbrio dos nós de extremidade as confere.
//!
//! Unidades SI, eixos globais. Momentos das resultantes em relação ao centro da
//! caixa que envolve os nós da entrada (o mesmo ponto do equilíbrio global).
use crate::analysis::discretize;
use crate::contract::*;
use crate::element::Element;
use nalgebra::{DVector, Matrix3, Vector3};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Erro relativo máximo do equilíbrio de cada nó e de cada grupo de vínculos,
/// fixado antes da comparação. O denominador é a soma dos módulos das forças
/// que chegam ao nó, mais o piso abaixo.
pub const NODE_BALANCE_TOLERANCE: f64 = 1.0e-6;
/// Piso relativo à maior soma de módulos do modelo: evita que nós praticamente
/// descarregados (uma articulação, um apoio de momento nulo) reprovem por
/// arredondamento. Com a tolerância acima, o resíduo absoluto admitido num
/// nó descarregado é 1e-12 da maior força nodal do modelo.
pub const NODE_BALANCE_FLOOR: f64 = 1.0e-6;
/// Parte das parcelas de K·u que entra na escala antes de se cancelarem. Um
/// recalque que a estrutura acompanha sem se deformar dá esforço nulo, e o
/// que sobra é arredondamento de K·u: com a tolerância acima, admite-se
/// 1e-12 dessas parcelas, da ordem do arredondamento em precisão dupla.
pub const NODE_BALANCE_CANCELLED: f64 = 1.0e-6;

/// |K|·|u|: o tamanho das parcelas antes da soma.
fn cancelled(k: &nalgebra::DMatrix<f64>, u: &DVector<f64>) -> DVector<f64> {
    k.abs() * u.abs()
}
/// Arredondamento admitido na recuperação dos esforços de extremidade de uma
/// barra subdividida, em unidades de ε·max|K|·max|u| do trecho de extremidade.
const ROUNDING_UNITS: f64 = 16.0;
/// Concordância exigida entre os esforços de extremidade declarados pelo
/// processo isolado e os recalculados no cliente (relativa ao maior valor).
pub const MEMBER_FORCE_TOLERANCE: f64 = 1.0e-9;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FlowElementKind {
    Member,
    Shell,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NodeForce {
    pub node: String,
    pub force_n: [f64; 3],
    pub moment_nm: [f64; 3],
}

/// Forças que um elemento troca com os seus nós.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ElementFlow {
    /// Identificador da barra ou da casca na entrada.
    pub element: String,
    pub kind: FlowElementKind,
    /// Região da casca.
    pub region: Option<String>,
    /// Resultante das cargas aplicadas diretamente no elemento.
    pub applied_force_n: [f64; 3],
    pub applied_moment_nm: [f64; 3],
    /// Força e momento que o elemento exerce sobre cada nó (eixos globais).
    pub node_forces: Vec<NodeForce>,
    /// `displacements`: K·u + forças de engastamento; `declared_end_forces`:
    /// barra de seção variável, esforços de extremidade declarados.
    pub source: String,
}

/// Equilíbrio de um nó da entrada.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NodeFlow {
    pub node: String,
    pub position_m: [f64; 3],
    /// Soma das forças que os elementos exercem sobre o nó.
    pub elements_force_n: [f64; 3],
    pub elements_moment_nm: [f64; 3],
    /// Cargas nodais aplicadas no nó.
    pub applied_force_n: [f64; 3],
    pub applied_moment_nm: [f64; 3],
    pub reaction_force_n: [f64; 3],
    pub reaction_moment_nm: [f64; 3],
    /// Força dos vínculos multiponto sobre o nó (resíduo do equilíbrio). Num
    /// nó sem vínculo deve ser nula dentro da tolerância.
    pub constraint_force_n: [f64; 3],
    pub constraint_moment_nm: [f64; 3],
    pub constrained: bool,
    /// Erro relativo do equilíbrio (só nós sem vínculo; zero nos demais).
    pub relative_error: f64,
}

/// Grupo de nós ligados por vínculos multiponto: a soma das forças dos
/// vínculos deve ser nula (o vínculo é interno à estrutura).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConstraintGroupFlow {
    pub constraints: Vec<String>,
    pub nodes: Vec<String>,
    pub force_n: [f64; 3],
    pub moment_nm: [f64; 3],
    pub relative_error: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CaseFlow {
    pub case: String,
    pub reference_m: [f64; 3],
    pub elements: Vec<ElementFlow>,
    pub nodes: Vec<NodeFlow>,
    pub constraint_groups: Vec<ConstraintGroupFlow>,
    pub max_node_error: f64,
    pub max_group_error: f64,
    pub tolerance: f64,
    pub passed: bool,
}

fn arr(v: Vector3<f64>) -> [f64; 3] {
    [v.x, v.y, v.z]
}

fn slice3(v: &DVector<f64>, at: usize) -> Vector3<f64> {
    Vector3::new(v[at], v[at + 1], v[at + 2])
}

/// Centro da caixa que envolve os nós da entrada (mesmo ponto do equilíbrio).
pub fn moment_reference(input: &AnalysisInput) -> Vector3<f64> {
    if input.nodes.is_empty() {
        return Vector3::zeros();
    }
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
    (low + high) / 2.0
}

struct Union(Vec<usize>);
impl Union {
    fn find(&mut self, i: usize) -> usize {
        let mut r = i;
        while self.0[r] != r {
            r = self.0[r];
        }
        let mut k = i;
        while self.0[k] != r {
            let next = self.0[k];
            self.0[k] = r;
            k = next;
        }
        r
    }
    fn join(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb {
            self.0[ra.max(rb)] = ra.min(rb);
        }
    }
}

/// Fluxo de forças de cada caso de um resultado `solved`.
pub fn load_flow(input: &AnalysisInput, result: &AnalysisResult) -> Result<Vec<CaseFlow>, String> {
    flow_and_member_check(input, result).map(|(flows, _)| flows)
}

/// Conferência do cliente: equilíbrio de cada nó e de cada grupo de vínculos
/// a partir dos deslocamentos devolvidos, e igualdade entre os esforços de
/// extremidade declarados e os recalculados.
pub fn recheck_load_flow(input: &AnalysisInput, result: &AnalysisResult) -> Result<(), String> {
    if !result.solved() {
        return Ok(());
    }
    let (flows, mismatch) = flow_and_member_check(input, result)?;
    if let Some(message) = mismatch {
        return Err(message);
    }
    for flow in &flows {
        if !flow.passed {
            let worst = flow
                .nodes
                .iter()
                .max_by(|a, b| a.relative_error.total_cmp(&b.relative_error))
                .map(|n| {
                    format!(
                        " (nó '{}': resíduo {:?} N, {:?} N·m)",
                        n.node, n.constraint_force_n, n.constraint_moment_nm
                    )
                })
                .unwrap_or_default();
            return Err(format!(
                "caso '{}': equilíbrio nodal recalculado com erro {:.3e} nos nós e {:.3e} nos vínculos (limite {:.1e}){worst}",
                flow.case, flow.max_node_error, flow.max_group_error, flow.tolerance
            ));
        }
    }
    Ok(())
}

type Flows = (Vec<CaseFlow>, Option<String>);

#[allow(clippy::too_many_lines)]
fn flow_and_member_check(input: &AnalysisInput, result: &AnalysisResult) -> Result<Flows, String> {
    if !result.solved() {
        return Err("o resultado não está resolvido; não há fluxo de forças".into());
    }
    if result.cases.len() != input.load_cases.len() {
        return Err("número de casos do resultado difere da entrada".into());
    }
    let mut diagnostics = Vec::new();
    let Some(model) = discretize(input, &mut diagnostics) else {
        return Err("a entrada não pôde ser discretizada no cliente".into());
    };
    let reference = moment_reference(input);
    let index: BTreeMap<&str, usize> = input
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id.as_str(), i))
        .collect();
    let user = input.nodes.len();
    // Nós com vínculo multiponto e grupos de vínculos.
    let mut union = Union((0..user).collect());
    let mut constrained = vec![false; user];
    let mut group_constraints: Vec<(usize, String)> = Vec::new();
    let mut link = |ids: Vec<&str>, name: &str, union: &mut Union| -> Result<(), String> {
        let mut first = None;
        for id in ids {
            let &i = index
                .get(id)
                .ok_or_else(|| format!("vínculo '{name}' cita nó inexistente"))?;
            constrained[i] = true;
            match first {
                None => first = Some(i),
                Some(f) => union.join(f, i),
            }
        }
        if let Some(f) = first {
            group_constraints.push((f, name.to_owned()));
        }
        Ok(())
    };
    for l in &input.coupling.rigid_links {
        link(vec![&l.master_node, &l.slave_node], &l.id, &mut union)?;
    }
    for e in &input.coupling.equations {
        link(
            e.terms.iter().map(|t| t.node.as_str()).collect(),
            &e.id,
            &mut union,
        )?;
    }
    for d in &input.coupling.diaphragms {
        link(
            std::iter::once(d.master_node.as_str())
                .chain(d.nodes.iter().map(String::as_str))
                .collect(),
            &d.id,
            &mut union,
        )?;
    }
    let mut flows = Vec::with_capacity(input.load_cases.len());
    let mut mismatch = None;
    for (c, (case, rc)) in input.load_cases.iter().zip(&result.cases).enumerate() {
        if rc.id != case.id {
            return Err(format!("caso '{}' fora de ordem no resultado", rc.id));
        }
        let mut disp = vec![[0.0; 6]; model.positions.len()];
        let mut seen = vec![false; user];
        for d in &rc.displacements {
            let &i = index
                .get(d.node.as_str())
                .ok_or_else(|| format!("nó '{}' desconhecido no resultado", d.node))?;
            let t = d.translation_m.unwrap_or([0.0; 3]);
            let r = d.rotation_rad.unwrap_or([0.0; 3]);
            if t.iter().chain(&r).any(|v| !v.is_finite()) {
                return Err(format!("deslocamento não finito no nó '{}'", d.node));
            }
            disp[i] = [t[0], t[1], t[2], r[0], r[1], r[2]];
            seen[i] = true;
        }
        if seen.iter().any(|s| !s) {
            return Err(format!("caso '{}': nós sem deslocamento", case.id));
        }
        let gather = |nodes: &[usize]| {
            let mut v = DVector::zeros(6 * nodes.len());
            for (k, n) in nodes.iter().enumerate() {
                for d in 0..6 {
                    v[6 * k + d] = disp[*n][d];
                }
            }
            v
        };
        // Soma dos módulos dos esforços declarados, escala da comparação.
        let declared_scale = rc.members.iter().fold([0.0_f64; 2], |acc, m| {
            let mut s = acc;
            for end in &m.end_forces_local {
                for (k, v) in end.iter().enumerate() {
                    s[k / 3] = s[k / 3].max(v.abs());
                }
            }
            s
        });
        let declared: BTreeMap<&str, &MemberResult> =
            rc.members.iter().map(|m| (m.member.as_str(), m)).collect();
        let mut element_flows = Vec::new();
        let mut on_node = vec![[Vector3::zeros(); 2]; user];
        let mut gross = vec![[0.0_f64; 2]; user];
        let mut hidden = vec![[0.0_f64; 2]; user];
        let mut apply = |nodes: &[usize],
                         forces: &DVector<f64>,
                         fixed: &DVector<f64>,
                         terms: &DVector<f64>,
                         keep_internal: bool|
         -> (Vec<NodeForce>, Vector3<f64>, Vector3<f64>) {
            let mut list = Vec::new();
            let mut applied_f = Vector3::zeros();
            let mut applied_m = Vector3::zeros();
            for (k, n) in nodes.iter().enumerate() {
                let f = -slice3(forces, 6 * k);
                let m = -slice3(forces, 6 * k + 3);
                let ff = -slice3(fixed, 6 * k);
                let fm = -slice3(fixed, 6 * k + 3);
                applied_f += ff;
                applied_m += (model.positions[*n] - reference).cross(&ff) + fm;
                if *n < user {
                    on_node[*n][0] += f;
                    on_node[*n][1] += m;
                    // Escala: parcelas antes do cancelamento (K·u e f_e).
                    gross[*n][0] += (f - ff).norm()
                        + ff.norm()
                        + NODE_BALANCE_CANCELLED * slice3(terms, 6 * k).norm();
                    gross[*n][1] += (m - fm).norm()
                        + fm.norm()
                        + NODE_BALANCE_CANCELLED * slice3(terms, 6 * k + 3).norm();
                    list.push(NodeForce {
                        node: model.labels[*n].clone(),
                        force_n: arr(f),
                        moment_nm: arr(m),
                    });
                } else if keep_internal {
                    list.push(NodeForce {
                        node: model.labels[*n].clone(),
                        force_n: arr(f),
                        moment_nm: arr(m),
                    });
                }
            }
            (list, applied_f, applied_m)
        };
        for mm in &model.members {
            let id = mm.member.id.as_str();
            if mm.segments.len() == 1 {
                let bar = &model.elements[mm.segments[0]];
                let u = gather(bar.nodes());
                let fixed = bar.fixed_end_forces(c);
                let forces = bar.stiffness() * &u + &fixed;
                // Esforços nas extremidades flexíveis, eixos locais, para
                // comparar com os declarados.
                if let Some(d) = declared.get(id) {
                    for end in 0..2 {
                        let f = slice3(&forces, 6 * end);
                        let m = slice3(&forces, 6 * end + 3);
                        let o = Vector3::from(mm.member.offsets_m[end]);
                        let fl = mm.rotation * f;
                        let ml = mm.rotation * (m - o.cross(&f));
                        for k in 0..3 {
                            let tol_f = MEMBER_FORCE_TOLERANCE * (declared_scale[0] + 1.0);
                            let tol_m = MEMBER_FORCE_TOLERANCE * (declared_scale[1] + 1.0);
                            if (fl[k] - d.end_forces_local[end][k]).abs() > tol_f
                                || (ml[k] - d.end_forces_local[end][3 + k]).abs() > tol_m
                            {
                                mismatch.get_or_insert_with(|| {
                                    format!(
                                        "caso '{}': esforços de extremidade declarados da barra '{id}' diferem dos recalculados a partir dos deslocamentos",
                                        case.id
                                    )
                                });
                            }
                        }
                    }
                } else {
                    mismatch.get_or_insert_with(|| {
                        format!("caso '{}': barra '{id}' ausente do resultado", case.id)
                    });
                }
                let (list, af, am) = {
                    let terms = cancelled(&bar.stiffness().clone().into(), &u);
                    apply(bar.nodes(), &forces, &fixed, &terms, false)
                };
                element_flows.push(ElementFlow {
                    element: id.to_owned(),
                    kind: FlowElementKind::Member,
                    region: None,
                    applied_force_n: arr(af),
                    applied_moment_nm: arr(am),
                    node_forces: list,
                    source: "displacements".into(),
                });
            } else {
                // Seção variável: nós internos não devolvidos. Esforços de
                // extremidade declarados, levados aos nós pelos offsets.
                let Some(d) = declared.get(id) else {
                    return Err(format!("caso '{}': barra '{id}' ausente", case.id));
                };
                let rt: Matrix3<f64> = mm.rotation.transpose();
                let first = &model.elements[mm.segments[0]];
                let last = &model.elements[*mm.segments.last().unwrap_or(&mm.segments[0])];
                let ends = [first.nodes()[0], last.nodes()[1]];
                let mut forces = DVector::zeros(12);
                for end in 0..2 {
                    let fl = Vector3::from_column_slice(&d.end_forces_local[end][0..3]);
                    let ml = Vector3::from_column_slice(&d.end_forces_local[end][3..6]);
                    let f = rt * fl;
                    let m = rt * ml + Vector3::from(mm.member.offsets_m[end]).cross(&f);
                    forces.rows_mut(6 * end, 3).copy_from(&f);
                    forces.rows_mut(6 * end + 3, 3).copy_from(&m);
                }
                let mut terms = DVector::zeros(12);
                for (end, e) in [first, last].into_iter().enumerate() {
                    let u = gather(&[ends[end], ends[end]]);
                    let own = cancelled(&e.stiffness().clone().into(), &u);
                    terms.rows_mut(6 * end, 6).copy_from(&own.rows(6 * end, 6));
                }
                let (list, _, _) = apply(&ends, &forces, &DVector::zeros(12), &terms, false);
                // The declared end forces are already the difference of the
                // terms that a single-segment bar adds to the scale one by
                // one: the span loads and K·u of the end segments. Without
                // them a free end, whose total is zero, compares rounding
                // with rounding.
                let moved = ends
                    .iter()
                    .flat_map(|n| disp[*n])
                    .fold(0.0_f64, |m, v| m.max(v.abs()));
                for (node, segment) in ends.iter().zip([first, last]) {
                    let rounding =
                        ROUNDING_UNITS * f64::EPSILON * segment.stiffness().amax() * moved
                            / NODE_BALANCE_TOLERANCE;
                    hidden[*node][0] += rounding;
                    hidden[*node][1] += rounding;
                }
                let mut af = Vector3::zeros();
                let mut am = Vector3::zeros();
                for s in &mm.segments {
                    let seg = &model.elements[*s];
                    let fixed = seg.fixed_end_forces(c);
                    for (k, n) in seg.nodes().iter().enumerate() {
                        let ff = -slice3(&fixed, 6 * k);
                        for node in &ends {
                            hidden[*node][0] += ff.norm();
                            hidden[*node][1] += slice3(&fixed, 6 * k + 3).norm();
                        }
                        af += ff;
                        am += (model.positions[*n] - reference).cross(&ff)
                            - slice3(&fixed, 6 * k + 3);
                    }
                }
                element_flows.push(ElementFlow {
                    element: id.to_owned(),
                    kind: FlowElementKind::Member,
                    region: None,
                    applied_force_n: arr(af),
                    applied_moment_nm: arr(am),
                    node_forces: list,
                    source: "declared_end_forces".into(),
                });
            }
        }
        for shell in &model.shells {
            let u = gather(shell.nodes());
            let fixed = shell.fixed_end_forces(c);
            let forces = shell.stiffness() * &u + &fixed;
            let (list, af, am) = {
                let terms = cancelled(&shell.stiffness().clone().into(), &u);
                apply(shell.nodes(), &forces, &fixed, &terms, false)
            };
            element_flows.push(ElementFlow {
                element: shell.label().to_owned(),
                kind: FlowElementKind::Shell,
                region: Some(shell.region.clone()),
                applied_force_n: arr(af),
                applied_moment_nm: arr(am),
                node_forces: list,
                source: "displacements".into(),
            });
        }
        // Cargas nodais e reações.
        let mut nodal = vec![[Vector3::zeros(); 2]; user];
        for load in &case.loads {
            if let Load::Nodal {
                node,
                force_n,
                moment_nm,
            } = load
            {
                let &i = index
                    .get(node.as_str())
                    .ok_or_else(|| format!("carga em nó inexistente '{node}'"))?;
                nodal[i][0] += Vector3::from(*force_n);
                nodal[i][1] += Vector3::from(*moment_nm);
            }
        }
        let mut reaction = vec![[Vector3::zeros(); 2]; user];
        for r in &rc.reactions {
            let &i = index
                .get(r.node.as_str())
                .ok_or_else(|| format!("reação em nó inexistente '{}'", r.node))?;
            reaction[i][0] += Vector3::from(r.force_n);
            reaction[i][1] += Vector3::from(r.moment_nm);
        }
        let totals: Vec<[f64; 2]> = (0..user)
            .map(|i| {
                [
                    gross[i][0] + hidden[i][0] + nodal[i][0].norm() + reaction[i][0].norm(),
                    gross[i][1] + hidden[i][1] + nodal[i][1].norm() + reaction[i][1].norm(),
                ]
            })
            .collect();
        let biggest = totals
            .iter()
            .fold([0.0_f64; 2], |a, t| [a[0].max(t[0]), a[1].max(t[1])]);
        let floor = [
            NODE_BALANCE_FLOOR * biggest[0].max(f64::MIN_POSITIVE),
            NODE_BALANCE_FLOOR * biggest[1].max(f64::MIN_POSITIVE),
        ];
        let mut nodes = Vec::with_capacity(user);
        let mut max_node_error = 0.0_f64;
        for i in 0..user {
            let rf = on_node[i][0] + nodal[i][0] + reaction[i][0];
            let rm = on_node[i][1] + nodal[i][1] + reaction[i][1];
            let error = if constrained[i] {
                0.0
            } else {
                (rf.norm() / (totals[i][0] + floor[0])).max(rm.norm() / (totals[i][1] + floor[1]))
            };
            max_node_error = max_node_error.max(error);
            nodes.push(NodeFlow {
                node: model.labels[i].clone(),
                position_m: arr(model.positions[i]),
                elements_force_n: arr(on_node[i][0]),
                elements_moment_nm: arr(on_node[i][1]),
                applied_force_n: arr(nodal[i][0]),
                applied_moment_nm: arr(nodal[i][1]),
                reaction_force_n: arr(reaction[i][0]),
                reaction_moment_nm: arr(reaction[i][1]),
                constraint_force_n: arr(-rf),
                constraint_moment_nm: arr(-rm),
                constrained: constrained[i],
                relative_error: error,
            });
        }
        // Grupos de vínculos: resultante nula.
        let mut groups: BTreeMap<usize, (BTreeSet<String>, Vec<usize>)> = BTreeMap::new();
        for (first, name) in &group_constraints {
            let root = union.find(*first);
            groups.entry(root).or_default().0.insert(name.clone());
        }
        for (i, is) in constrained.iter().enumerate() {
            if *is {
                let root = union.find(i);
                groups.entry(root).or_default().1.push(i);
            }
        }
        let mut constraint_groups = Vec::new();
        let mut max_group_error = 0.0_f64;
        for (names, members) in groups.into_values() {
            let mut f = Vector3::zeros();
            let mut m = Vector3::zeros();
            let mut sf = 0.0;
            let mut sm = 0.0;
            for i in &members {
                let cf = -(on_node[*i][0] + nodal[*i][0] + reaction[*i][0]);
                let cm = -(on_node[*i][1] + nodal[*i][1] + reaction[*i][1]);
                let r = model.positions[*i] - reference;
                f += cf;
                m += r.cross(&cf) + cm;
                sf += cf.norm() + totals[*i][0];
                sm += cm.norm() + r.norm() * cf.norm() + totals[*i][1];
            }
            let error = (f.norm() / (sf + floor[0])).max(m.norm() / (sm + floor[1]));
            max_group_error = max_group_error.max(error);
            constraint_groups.push(ConstraintGroupFlow {
                constraints: names.into_iter().collect(),
                nodes: members.iter().map(|i| model.labels[*i].clone()).collect(),
                force_n: arr(f),
                moment_nm: arr(m),
                relative_error: error,
            });
        }
        flows.push(CaseFlow {
            case: case.id.clone(),
            reference_m: arr(reference),
            elements: element_flows,
            nodes,
            constraint_groups,
            max_node_error,
            max_group_error,
            tolerance: NODE_BALANCE_TOLERANCE,
            passed: max_node_error <= NODE_BALANCE_TOLERANCE
                && max_group_error <= NODE_BALANCE_TOLERANCE,
        });
    }
    Ok((flows, mismatch))
}
