//! PRU-025: livro de balanço de cargas.
//!
//! Para cada caso: cargas aplicadas por origem e por pavimento, reações,
//! fechamento global, balanço de cada pavimento (corte horizontal entre ele e
//! o de baixo) e as forças que cada componente troca com os vizinhos, apoios
//! e vínculos. Tudo é calculado a partir das forças nodais dos elementos
//! (K·u + forças de engastamento) devolvidas pelo fluxo de forças do motor e
//! conferidas no cliente; nenhuma carga vai direto a um apoio.
//!
//! Convenções: forças em N e momentos em N·m nos eixos de engenharia; os
//! momentos são tomados em relação ao centro da caixa dos nós da entrada
//! (`reference_m`), o mesmo ponto do equilíbrio do motor.
use crate::loads::{Item, LoadPlan, LoadRecord, Target, TributarySummary};
use prumo_solver as solver;
use prumo_solver::load_flow::CaseFlow;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Tolerância relativa do fechamento (fixada antes da comparação).
pub const LEDGER_TOLERANCE: f64 = 1.0e-6;
/// Parcela mínima, relativa à carga do caso, para um componente entrar no
/// caminho de uma ação rastreada.
pub const PATH_THRESHOLD: f64 = 1.0e-6;
/// Piso da escala do fechamento de um componente, relativo à carga do caso.
pub const COMPONENT_SCALE_FLOOR: f64 = 1.0e-3;

type V3 = [f64; 3];

fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn norm(a: V3) -> f64 {
    dot(a, a).sqrt()
}
fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// Pavimento do livro: nível do layout ou o modelo inteiro.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Storey {
    pub id: Option<uuid::Uuid>,
    pub name: String,
    pub elevation_m: f64,
}

/// Componente físico (objeto) ou barra analítica sem objeto.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Component {
    pub id: String,
    pub name: String,
    /// `barra` ou `superficie`.
    pub kind: String,
    pub storey: usize,
    /// `layout` (vínculo ao nível) ou `cota` (regra pela altura).
    pub storey_rule: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OriginTotal {
    pub origin: String,
    pub force_n: V3,
    pub moment_nm: V3,
}

/// Balanço do corpo formado pelos pavimentos de `storey` para cima:
/// aplicado acumulado + reações + vínculos que cruzam o corte − transmitido
/// ao pavimento de baixo = 0.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StoreyBalance {
    pub storey: usize,
    pub name: String,
    /// Cargas aplicadas nos componentes deste pavimento.
    pub own_applied_force_n: V3,
    /// Cargas aplicadas deste pavimento para cima.
    pub applied_force_n: V3,
    pub applied_moment_nm: V3,
    pub reactions_force_n: V3,
    pub reactions_moment_nm: V3,
    pub constraints_force_n: V3,
    pub constraints_moment_nm: V3,
    /// Força que o corpo acima do corte exerce sobre o pavimento de baixo.
    pub transmitted_below_force_n: V3,
    pub transmitted_below_moment_nm: V3,
    pub residual_force_n: V3,
    pub residual_moment_nm: V3,
    pub relative_error: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SupportShare {
    pub node: String,
    pub position_m: V3,
    pub reaction_force_n: V3,
    pub reaction_moment_nm: V3,
    /// Fração da carga do caso equilibrada por este apoio, na direção da
    /// resultante aplicada.
    pub share: f64,
}

/// Forças que um componente exerce sobre um conjunto de vizinhos.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Interface {
    /// Componentes, `apoio`, `vinculo` ou `carga_nodal` nos nós comuns.
    pub neighbors: Vec<String>,
    pub nodes: Vec<String>,
    pub force_n: V3,
    pub moment_nm: V3,
    pub share: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentFlow {
    pub component: String,
    pub name: String,
    pub storey: usize,
    pub applied_force_n: V3,
    pub applied_moment_nm: V3,
    pub interfaces: Vec<Interface>,
    /// Maior parcela transmitida pelas interfaces (0 a 1).
    pub carried_share: f64,
    pub closure_error: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConstraintCarry {
    pub constraints: Vec<String>,
    pub nodes: Vec<String>,
    /// Maior força de vínculo num nó do grupo (N).
    pub max_node_force_n: f64,
    /// Resultante das forças do grupo (deve ser nula: o vínculo é interno).
    pub resultant_force_n: V3,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CaseBalance {
    pub case: String,
    /// `caso` ou `rastreio`.
    pub kind: String,
    /// `closed`, `not_closed` ou `no_load` (caso sem carga: nada a fechar,
    /// nunca apresentado como fechado).
    pub status: String,
    /// Soma das resultantes declaradas das ações do caso (com o deslocamento
    /// de momento declarado da regra tributária).
    pub applied_force_n: V3,
    pub applied_moment_nm: V3,
    pub reactions_force_n: V3,
    pub reactions_moment_nm: V3,
    pub residual_force_n: V3,
    pub residual_moment_nm: V3,
    pub relative_error: f64,
    /// Escalas do fechamento: soma dos módulos das cargas distribuídas e das
    /// reações (N) e dos seus momentos em relação à referência (N·m).
    pub scale_force_n: f64,
    pub scale_moment_nm: f64,
    /// Diferença entre a resultante declarada das ações e as cargas vistas
    /// pelo motor nos elementos e nós (relativa às escalas).
    pub distribution_error: f64,
    pub node_balance_error: f64,
    pub constraint_balance_error: f64,
    pub by_origin: Vec<OriginTotal>,
    pub storeys: Vec<StoreyBalance>,
    pub supports: Vec<SupportShare>,
    pub components: Vec<ComponentFlow>,
    pub constraints: Vec<ConstraintCarry>,
    pub passed: bool,
}

/// Caminho de uma ação isolada até os apoios.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TraceReport {
    pub load_id: String,
    pub case: String,
    /// Componentes que transmitem parcela da ação, de cima para baixo.
    pub path: Vec<String>,
    pub supports: Vec<String>,
    pub constraints: Vec<Vec<String>>,
    pub closed: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LoadBalanceReport {
    /// `closed` (todos os casos com carga fechados), `not_closed`,
    /// `no_load` (nenhum caso com carga) ou `not_available` (sem resultado
    /// resolvido).
    pub status: String,
    pub tolerance: f64,
    pub reference_m: V3,
    pub gravity_m_s2: f64,
    pub gravity_direction: V3,
    pub rules: Vec<String>,
    pub records: Vec<LoadRecord>,
    pub tributary: Vec<TributarySummary>,
    pub storeys: Vec<Storey>,
    pub components: Vec<Component>,
    pub cases: Vec<CaseBalance>,
    pub traces: Vec<TraceReport>,
    pub notes: Vec<String>,
    /// Sempre falso: o livro não libera dimensionamento nem emissão.
    pub engineering_release: bool,
}

/// Nome do vizinho de uma interface.
fn component_key(plan: &LoadPlan, element: &str) -> Option<usize> {
    plan.element_component.get(element).copied()
}

fn moment_of(position: V3, reference: V3, force: V3, moment: V3) -> V3 {
    add(cross(sub(position, reference), force), moment)
}

#[allow(clippy::too_many_lines)]
pub(crate) fn build(
    input: &solver::AnalysisInput,
    plan: &LoadPlan,
    result: Option<&solver::AnalysisResult>,
) -> LoadBalanceReport {
    let mut report = LoadBalanceReport {
        status: "not_available".into(),
        tolerance: LEDGER_TOLERANCE,
        reference_m: [0.0; 3],
        gravity_m_s2: crate::loads::GRAVITY_M_S2,
        gravity_direction: plan.gravity_direction,
        rules: plan.rules.clone(),
        records: plan.records.clone(),
        tributary: plan.tributary.clone(),
        storeys: plan.storeys.clone(),
        components: plan.components.clone(),
        cases: Vec::new(),
        traces: Vec::new(),
        notes: vec![
            "Pavimento de um componente: nível do layout ao qual o objeto está vinculado; sem vínculo, o nível mais alto até a cota mais alta do componente (peças horizontais) ou abaixo dela (peças com altura). Um nó pertence ao pavimento mais baixo dos componentes que o tocam.".into(),
        ],
        engineering_release: false,
    };
    // PRU-026: o fluxo de forças usa K·u na geometria inicial e não
    // representa o equilíbrio na configuração deformada nem o conjunto
    // ativo; o livro não é publicado para segunda ordem.
    if input.settings.nonlinear.is_some() {
        report.notes.push(
            "Análise de segunda ordem: o livro de balanço não está qualificado para o equilíbrio na configuração deformada e fica indisponível; o equilíbrio é conferido pela reconferência não linear do cliente.".into(),
        );
        return report;
    }
    let Some(result) = result.filter(|r| r.solved()) else {
        report.notes.push(
            "Sem resultado resolvido: o livro mostra só as ações distribuídas; nada é fechado nem aprovado.".into(),
        );
        return report;
    };
    let flows = match solver::load_flow::load_flow(input, result) {
        Ok(flows) => flows,
        Err(error) => {
            report.status = "not_closed".into();
            report
                .notes
                .push(format!("Fluxo de forças indisponível: {error}"));
            return report;
        }
    };
    let reference = flows.first().map_or([0.0; 3], |f| f.reference_m);
    report.reference_m = reference;
    let trace_cases: BTreeMap<&str, &crate::loads::TraceCase> =
        plan.traces.iter().map(|t| (t.case.as_str(), t)).collect();
    let mut all_passed = true;
    let mut loaded = 0;
    for flow in &flows {
        let items: Vec<&Item> = plan
            .items
            .iter()
            .filter(|i| i.case_id == flow.case)
            .collect();
        // Registros do caso, por identificador de caso (genérico).
        let (kind, records): (&str, Vec<usize>) = match trace_cases.get(flow.case.as_str()) {
            Some(t) => ("rastreio", t.records.clone()),
            None => (
                "caso",
                plan.records
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| r.case_id == flow.case)
                    .map(|(k, _)| k)
                    .collect(),
            ),
        };
        let balance = case_balance(input, plan, flow, &items, &records, kind, reference);
        if balance.status != "no_load" {
            loaded += 1;
            all_passed &= balance.passed;
        }
        if let Some(t) = trace_cases.get(flow.case.as_str()) {
            report.traces.push(trace(plan, &balance, &t.load_id));
        }
        report.cases.push(balance);
    }
    let empty: Vec<&str> = report
        .cases
        .iter()
        .filter(|c| c.status == "no_load")
        .map(|c| c.case.as_str())
        .collect();
    if !empty.is_empty() {
        let note = format!(
            "Casos sem carga (estado no_load, nada a fechar): {}.",
            empty.join(", ")
        );
        report.notes.push(note);
    }
    report.status = if !all_passed {
        "not_closed"
    } else if loaded == 0 {
        "no_load"
    } else {
        "closed"
    }
    .into();
    report
}

fn trace(plan: &LoadPlan, balance: &CaseBalance, load_id: &str) -> TraceReport {
    let mut path: Vec<(usize, f64, String)> = balance
        .components
        .iter()
        .filter(|c| c.carried_share > PATH_THRESHOLD)
        .map(|c| (c.storey, c.carried_share, c.component.clone()))
        .collect();
    path.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.total_cmp(&a.1)));
    let _ = plan;
    TraceReport {
        load_id: load_id.into(),
        case: balance.case.clone(),
        path: path.into_iter().map(|(_, _, c)| c).collect(),
        supports: balance
            .supports
            .iter()
            .filter(|s| s.share.abs() > PATH_THRESHOLD)
            .map(|s| s.node.clone())
            .collect(),
        constraints: balance
            .constraints
            .iter()
            .filter(|c| c.max_node_force_n > PATH_THRESHOLD * norm(balance.applied_force_n))
            .map(|c| c.constraints.clone())
            .collect(),
        closed: balance.passed,
    }
}

#[allow(clippy::too_many_lines)]
fn case_balance(
    input: &solver::AnalysisInput,
    plan: &LoadPlan,
    flow: &CaseFlow,
    items: &[&Item],
    records: &[usize],
    kind: &str,
    reference: V3,
) -> CaseBalance {
    let positions: BTreeMap<&str, V3> = input
        .nodes
        .iter()
        .map(|n| (n.id.as_str(), n.position_m))
        .collect();
    // Aplicado: resultante declarada de cada ação (não as cargas geradas),
    // com o deslocamento de momento declarado da regra tributária.
    let mut applied_f = [0.0; 3];
    let mut applied_m = [0.0; 3];
    let mut by_origin: BTreeMap<String, (V3, V3)> = BTreeMap::new();
    for k in records {
        let r = &plan.records[*k];
        let m = add(r.declared_moment_nm, r.moment_shift_nm);
        applied_f = add(applied_f, r.declared_force_n);
        applied_m = add(applied_m, m);
        let e = by_origin
            .entry(r.origin.clone())
            .or_insert(([0.0; 3], [0.0; 3]));
        e.0 = add(e.0, r.declared_force_n);
        e.1 = add(e.1, m);
    }
    // Escalas: soma dos módulos das cargas distribuídas e das reações.
    let mut abs_f = 0.0;
    let mut abs_m = 0.0;
    for item in items {
        abs_f += norm(item.force);
        abs_m += norm(item.moment);
    }
    // Aplicado visto pelo motor (elementos e nós).
    let mut seen_f = [0.0; 3];
    let mut seen_m = [0.0; 3];
    for e in &flow.elements {
        seen_f = add(seen_f, e.applied_force_n);
        seen_m = add(seen_m, e.applied_moment_nm);
    }
    let mut react_f = [0.0; 3];
    let mut react_m = [0.0; 3];
    let mut constraint_by_node: BTreeMap<&str, (V3, V3)> = BTreeMap::new();
    for n in &flow.nodes {
        seen_f = add(seen_f, n.applied_force_n);
        seen_m = add(
            seen_m,
            moment_of(
                n.position_m,
                reference,
                n.applied_force_n,
                n.applied_moment_nm,
            ),
        );
        react_f = add(react_f, n.reaction_force_n);
        let rm = moment_of(
            n.position_m,
            reference,
            n.reaction_force_n,
            n.reaction_moment_nm,
        );
        react_m = add(react_m, rm);
        abs_f += norm(n.reaction_force_n);
        abs_m += norm(rm);
        if n.constrained {
            constraint_by_node.insert(&n.node, (n.constraint_force_n, n.constraint_moment_nm));
        }
    }
    let span = input
        .nodes
        .iter()
        .map(|n| norm(sub(n.position_m, reference)))
        .fold(0.0_f64, f64::max)
        .max(1.0e-3);
    let no_load = abs_f == 0.0
        && abs_m == 0.0
        && records.iter().all(|k| {
            let r = &plan.records[*k];
            norm(r.declared_force_n) == 0.0 && norm(r.declared_moment_nm) == 0.0
        });
    // Sem carga as escalas valem 1 só para os números não serem NaN; o
    // estado `no_load` impede que o caso apareça como fechado.
    let scale_f = if abs_f > 0.0 { abs_f } else { 1.0 };
    let scale_m = abs_m.max(scale_f * span);
    let residual_f = add(applied_f, react_f);
    let residual_m = add(applied_m, react_m);
    let relative_error = (norm(residual_f) / scale_f).max(norm(residual_m) / scale_m);
    let distribution_error =
        (norm(sub(seen_f, applied_f)) / scale_f).max(norm(sub(seen_m, applied_m)) / scale_m);

    // Elementos por nó e componentes.
    let mut at_node: BTreeMap<&str, Vec<(usize, V3, V3)>> = BTreeMap::new();
    for e in &flow.elements {
        let Some(c) = component_key(plan, &e.element) else {
            continue;
        };
        for nf in &e.node_forces {
            at_node
                .entry(nf.node.as_str())
                .or_default()
                .push((c, nf.force_n, nf.moment_nm));
        }
    }
    // Cargas nodais por componente (alvo casca/barra) ou soltas (alvo nó).
    let mut nodal_attr: BTreeMap<(&str, usize), (V3, V3)> = BTreeMap::new();
    let mut nodal_free: BTreeSet<&str> = BTreeSet::new();
    let mut comp_applied: BTreeMap<usize, (V3, V3)> = BTreeMap::new();
    let mut node_applied_storey: BTreeMap<&str, (V3, V3)> = BTreeMap::new();
    for item in items {
        let load = &item.load;
        let comp = match &item.target {
            Target::Node(_) => None,
            Target::Member(id) | Target::Shell(id) => plan.element_component.get(id).copied(),
        };
        if let Some(c) = comp {
            let e = comp_applied.entry(c).or_insert(([0.0; 3], [0.0; 3]));
            e.0 = add(e.0, item.force);
            e.1 = add(e.1, item.moment);
        }
        if let solver::Load::Nodal {
            node,
            force_n,
            moment_nm,
        } = load
        {
            match comp {
                Some(c) => {
                    let e = nodal_attr
                        .entry((node.as_str(), c))
                        .or_insert(([0.0; 3], [0.0; 3]));
                    e.0 = add(e.0, *force_n);
                    e.1 = add(e.1, *moment_nm);
                }
                None => {
                    nodal_free.insert(node.as_str());
                    let e = node_applied_storey
                        .entry(node.as_str())
                        .or_insert(([0.0; 3], [0.0; 3]));
                    e.0 = add(e.0, *force_n);
                    e.1 = add(
                        e.1,
                        moment_of(
                            positions.get(node.as_str()).copied().unwrap_or([0.0; 3]),
                            reference,
                            *force_n,
                            *moment_nm,
                        ),
                    );
                }
            }
        }
    }
    let reaction_nodes: BTreeSet<&str> = flow
        .nodes
        .iter()
        .filter(|n| norm(n.reaction_force_n) + norm(n.reaction_moment_nm) > 0.0)
        .map(|n| n.node.as_str())
        .collect();
    let supported: BTreeSet<&str> = input.supports.iter().map(|s| s.node.as_str()).collect();

    // Pavimento de cada nó: o mais baixo dos componentes que o tocam.
    let storey_of_z = |z: f64| -> usize {
        let mut best = 0;
        for (k, s) in plan.storeys.iter().enumerate() {
            if s.elevation_m <= z + 1.0e-6 {
                best = k;
            }
        }
        best
    };
    let node_storey = |node: &str| -> usize {
        at_node.get(node).map_or_else(
            || storey_of_z(positions.get(node).map_or(0.0, |p| p[2])),
            |list| {
                list.iter()
                    .map(|(c, ..)| plan.components[*c].storey)
                    .min()
                    .unwrap_or(0)
            },
        )
    };
    let total_dir = if norm(applied_f) > 0.0 {
        let n = norm(applied_f);
        [applied_f[0] / n, applied_f[1] / n, applied_f[2] / n]
    } else {
        [0.0; 3]
    };
    let share = |f: V3| -> f64 {
        let d = dot(applied_f, total_dir);
        if d.abs() > 0.0 {
            dot(f, total_dir) / d
        } else {
            0.0
        }
    };

    // Interfaces por componente.
    let mut components = Vec::new();
    let mut comp_ids: BTreeSet<usize> = at_node
        .values()
        .flat_map(|l| l.iter().map(|(c, ..)| *c))
        .collect();
    comp_ids.extend(comp_applied.keys().copied());
    for c in comp_ids {
        let mut groups: BTreeMap<Vec<String>, (Vec<String>, V3, V3)> = BTreeMap::new();
        let mut total_f = [0.0; 3];
        let mut total_m = [0.0; 3];
        // Escala: soma dos módulos das forças nas interfaces (o que o
        // componente efetivamente carrega) ou a carga aplicada nele.
        let mut carried = 0.0;
        for (node, list) in &at_node {
            if !list.iter().any(|(k, ..)| *k == c) {
                continue;
            }
            let mut neighbors: BTreeSet<String> = list
                .iter()
                .filter(|(k, ..)| *k != c)
                .map(|(k, ..)| plan.components[*k].id.clone())
                .collect();
            if supported.contains(node) || reaction_nodes.contains(node) {
                neighbors.insert("apoio".into());
            }
            if constraint_by_node.contains_key(node) {
                neighbors.insert("vinculo".into());
            }
            if nodal_free.contains(node) {
                neighbors.insert("carga_nodal".into());
            }
            for (n2, k) in nodal_attr.keys() {
                if n2 == node && *k != c {
                    neighbors.insert(plan.components[*k].id.clone());
                }
            }
            let mut f = [0.0; 3];
            let mut m = [0.0; 3];
            for (k, nf, nm) in list {
                if *k == c {
                    f = add(f, *nf);
                    m = add(m, *nm);
                }
            }
            if let Some((af, am)) = nodal_attr.get(&(*node, c)) {
                f = add(f, *af);
                m = add(m, *am);
            }
            let p = positions.get(node).copied().unwrap_or([0.0; 3]);
            let mr = moment_of(p, reference, f, m);
            if !neighbors.is_empty() {
                carried += norm(f);
            }
            total_f = add(total_f, if neighbors.is_empty() { [0.0; 3] } else { f });
            total_m = add(total_m, if neighbors.is_empty() { [0.0; 3] } else { mr });
            if neighbors.is_empty() {
                continue; // nó interno do componente
            }
            let key: Vec<String> = neighbors.into_iter().collect();
            let g = groups
                .entry(key)
                .or_insert((Vec::new(), [0.0; 3], [0.0; 3]));
            g.0.push((*node).to_owned());
            g.1 = add(g.1, f);
            g.2 = add(g.2, mr);
        }
        let (af, am) = comp_applied
            .get(&c)
            .copied()
            .unwrap_or(([0.0; 3], [0.0; 3]));
        // Piso: um componente que carrega menos de COMPONENT_SCALE_FLOOR da
        // carga do caso é julgado contra essa fração (ruído de arredondamento).
        let cs = norm(af)
            .max(carried)
            .max(scale_f * COMPONENT_SCALE_FLOOR)
            .max(1.0e-12);
        let closure_error =
            (norm(sub(total_f, af)) / cs).max(norm(sub(total_m, am)) / (cs * span).max(norm(am)));
        let interfaces: Vec<Interface> = groups
            .into_iter()
            .map(|(neighbors, (nodes, f, m))| Interface {
                neighbors,
                nodes,
                share: share(f),
                force_n: f,
                moment_nm: m,
            })
            .collect();
        let carried_share = interfaces
            .iter()
            .map(|i| i.share.abs())
            .fold(0.0_f64, f64::max);
        components.push(ComponentFlow {
            component: plan.components[c].id.clone(),
            name: plan.components[c].name.clone(),
            storey: plan.components[c].storey,
            applied_force_n: af,
            applied_moment_nm: am,
            interfaces,
            carried_share,
            closure_error,
        });
    }

    // Pavimentos: corte entre k e k − 1.
    let mut storeys = Vec::new();
    let storey_count = plan.storeys.len().max(1);
    for k in (0..storey_count).rev() {
        let mut own = [0.0; 3];
        let (mut af, mut am) = ([0.0; 3], [0.0; 3]);
        for (c, (f, m)) in &comp_applied {
            if plan.components[*c].storey >= k {
                af = add(af, *f);
                am = add(am, *m);
            }
            if plan.components[*c].storey == k {
                own = add(own, *f);
            }
        }
        for (node, (f, m)) in &node_applied_storey {
            let s = node_storey(node);
            if s >= k {
                af = add(af, *f);
                am = add(am, *m);
            }
            if s == k {
                own = add(own, *f);
            }
        }
        // Itens sem componente nem nó (não deveria haver) ficam fora: o
        // erro de distribuição os acusaria.
        let (mut rf, mut rm, mut cf, mut cm, mut tf, mut tm) =
            ([0.0; 3], [0.0; 3], [0.0; 3], [0.0; 3], [0.0; 3], [0.0; 3]);
        for n in &flow.nodes {
            let owned = node_storey(&n.node) >= k;
            if owned {
                rf = add(rf, n.reaction_force_n);
                rm = add(
                    rm,
                    moment_of(
                        n.position_m,
                        reference,
                        n.reaction_force_n,
                        n.reaction_moment_nm,
                    ),
                );
                cf = add(cf, n.constraint_force_n);
                cm = add(
                    cm,
                    moment_of(
                        n.position_m,
                        reference,
                        n.constraint_force_n,
                        n.constraint_moment_nm,
                    ),
                );
            }
            let Some(list) = at_node.get(n.node.as_str()) else {
                continue;
            };
            for (c, f, m) in list {
                let above = plan.components[*c].storey >= k;
                let mr = moment_of(n.position_m, reference, *f, *m);
                if above && !owned {
                    tf = add(tf, *f);
                    tm = add(tm, mr);
                } else if !above && owned {
                    tf = sub(tf, *f);
                    tm = sub(tm, mr);
                }
            }
            // Cargas nodais atribuídas a componentes de outro lado do corte.
            for ((node, c), (f, m)) in &nodal_attr {
                if *node != n.node.as_str() {
                    continue;
                }
                let above = plan.components[*c].storey >= k;
                let mr = moment_of(n.position_m, reference, *f, *m);
                if above && !owned {
                    tf = add(tf, *f);
                    tm = add(tm, mr);
                } else if !above && owned {
                    tf = sub(tf, *f);
                    tm = sub(tm, mr);
                }
            }
        }
        let residual_f = sub(add(add(af, rf), cf), tf);
        let residual_m = sub(add(add(am, rm), cm), tm);
        let s = norm(af).max(norm(tf)).max(scale_f);
        let err = (norm(residual_f) / s).max(norm(residual_m) / (s * span));
        storeys.push(StoreyBalance {
            storey: k,
            name: plan
                .storeys
                .get(k)
                .map_or_else(|| "Modelo".into(), |s| s.name.clone()),
            own_applied_force_n: own,
            applied_force_n: af,
            applied_moment_nm: am,
            reactions_force_n: rf,
            reactions_moment_nm: rm,
            constraints_force_n: cf,
            constraints_moment_nm: cm,
            transmitted_below_force_n: tf,
            transmitted_below_moment_nm: tm,
            residual_force_n: residual_f,
            residual_moment_nm: residual_m,
            relative_error: err,
        });
    }
    let supports = flow
        .nodes
        .iter()
        .filter(|n| supported.contains(n.node.as_str()))
        .map(|n| SupportShare {
            node: n.node.clone(),
            position_m: n.position_m,
            reaction_force_n: n.reaction_force_n,
            reaction_moment_nm: n.reaction_moment_nm,
            share: -share(n.reaction_force_n),
        })
        .collect();
    let constraints = flow
        .constraint_groups
        .iter()
        .map(|g| {
            let carried = g
                .nodes
                .iter()
                .filter_map(|n| constraint_by_node.get(n.as_str()))
                .map(|(f, _)| norm(*f))
                .fold(0.0_f64, f64::max);
            ConstraintCarry {
                constraints: g.constraints.clone(),
                nodes: g.nodes.clone(),
                max_node_force_n: carried,
                resultant_force_n: g.force_n,
            }
        })
        .collect();
    let storey_ok = storeys
        .iter()
        .all(|s: &StoreyBalance| s.relative_error <= LEDGER_TOLERANCE);
    let components_ok = components
        .iter()
        .all(|c: &ComponentFlow| c.closure_error <= LEDGER_TOLERANCE);
    let passed = !no_load
        && flow.passed
        && relative_error <= LEDGER_TOLERANCE
        && distribution_error <= LEDGER_TOLERANCE
        && storey_ok
        && components_ok;
    let status = if no_load {
        "no_load"
    } else if passed {
        "closed"
    } else {
        "not_closed"
    };
    CaseBalance {
        case: flow.case.clone(),
        kind: kind.into(),
        status: status.into(),
        applied_force_n: applied_f,
        applied_moment_nm: applied_m,
        reactions_force_n: react_f,
        reactions_moment_nm: react_m,
        residual_force_n: residual_f,
        residual_moment_nm: residual_m,
        relative_error,
        scale_force_n: scale_f,
        scale_moment_nm: scale_m,
        distribution_error,
        node_balance_error: flow.max_node_error,
        constraint_balance_error: flow.max_group_error,
        by_origin: by_origin
            .into_iter()
            .map(|(origin, (f, m))| OriginTotal {
                origin,
                force_n: f,
                moment_nm: m,
            })
            .collect(),
        storeys,
        supports,
        components,
        constraints,
        passed,
    }
}
