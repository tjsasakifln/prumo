//! PRU-040: exploração dos resultados calculados. Uma única consulta, sem
//! estado, devolve diagramas, deformada, isovalores, reações, corte, extremo
//! e explicações para a interface, a CLI e o MCP. Nada é recalculado nem
//! escolhido em silêncio: cada resposta diz a origem, a revisão e a evidência.
use super::checks::Response;
use super::{CheckResult, DesignKind, DesignOutcome, Governing, LastDesign};
use crate::{AccessScope, AppError, ProjectService};
use prumo_domain::Project;
use prumo_domain::model::MaterialFamily;
use prumo_mechanics::deflection::{SpanSupport, integrate, refine};
use prumo_mechanics::verification::CheckState;
use prumo_solver as solver;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

type V3 = [f64; 3];
/// Pontos por barra na deformada.
const CURVE_PARTS: usize = 4;
/// A deformada automática usa esta fração do tamanho do modelo.
const AUTOMATIC_SHARE: f64 = 0.05;
const CONTOUR_LEVELS: usize = 8;

/// O que uma execução guarda na sessão para ser explorada.
#[derive(Clone, Debug)]
pub struct Retained {
    pub(crate) model: solver::AnalysisInput,
    /// Resposta de cada ação, na ordem dos casos de `model`.
    pub(crate) actions: Vec<Response>,
    /// Por regra, a resposta de cada combinação resolvida em segunda ordem.
    pub(crate) second_order: Vec<(Uuid, Vec<Response>)>,
}

impl Retained {
    pub(crate) fn new(model: solver::AnalysisInput) -> Self {
        Self {
            model,
            actions: Vec::new(),
            second_order: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ResultSource {
    /// Uma combinação da última execução; sem `combination`, a que tem o
    /// extremo pedido ou a primeira.
    Combination {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rule_id: Option<Uuid>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        combination: Option<String>,
    },
    /// Um estado da última sequência construtiva, a partir de zero.
    Stage { index: u32 },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Component {
    N,
    Vy,
    Vz,
    T,
    My,
    Mz,
    ShellNx,
    ShellNy,
    ShellNxy,
    ShellMx,
    ShellMy,
    ShellMxy,
}

impl Component {
    fn member(self) -> Option<usize> {
        [Self::N, Self::Vy, Self::Vz, Self::T, Self::My, Self::Mz]
            .iter()
            .position(|c| *c == self)
    }
    fn shell(self) -> Option<usize> {
        [
            Self::ShellNx,
            Self::ShellNy,
            Self::ShellNxy,
            Self::ShellMx,
            Self::ShellMy,
            Self::ShellMxy,
        ]
        .iter()
        .position(|c| *c == self)
    }
    fn label(self) -> &'static str {
        match self {
            Self::N => "N",
            Self::Vy => "Vy",
            Self::Vz => "Vz",
            Self::T => "T",
            Self::My => "My",
            Self::Mz => "Mz",
            Self::ShellNx => "nx",
            Self::ShellNy => "ny",
            Self::ShellNxy => "nxy",
            Self::ShellMx => "mx",
            Self::ShellMy => "my",
            Self::ShellMxy => "mxy",
        }
    }
    fn unit(self) -> &'static str {
        match self {
            Self::N | Self::Vy | Self::Vz => "N",
            Self::T | Self::My | Self::Mz => "N·m",
            Self::ShellNx | Self::ShellNy | Self::ShellNxy => "N/m",
            Self::ShellMx | Self::ShellMy | Self::ShellMxy => "N·m/m",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Extreme {
    Maximum,
    Minimum,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SectionCut {
    pub member_id: Uuid,
    pub x_m: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ResultsQuery {
    pub source: ResultSource,
    pub component: Component,
    /// Vazio: todas as barras.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub member_ids: Vec<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<MaterialFamily>,
    /// Procura o extremo da componente. Sem combinação escolhida, em todas as
    /// da regra; a vista passa a ser a da combinação encontrada.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extreme: Option<Extreme>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut: Option<SectionCut>,
    /// Fator gráfico da deformada; ausente escolhe um fator redondo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deformation_scale: Option<f64>,
    /// Filtra as verificações da última execução de `checks`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_state: Option<CheckState>,
}

/// Onde está a prova de um número mostrado.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    pub kind: DesignKind,
    pub result_sha256: String,
    /// Registro no grafo de dependências, quando a sessão pode gravar.
    pub record_id: Option<Uuid>,
    /// Revisão do projeto em que o cálculo foi feito.
    pub calculated_revision: u64,
    pub snapshot_sha256: String,
    /// Falso: o modelo ou as bases mudaram depois.
    pub current: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ResultChoice {
    pub source: ResultSource,
    pub label: String,
}

/// Legenda da vista atual. Vem sempre com a origem dos valores.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Legend {
    pub component: Component,
    pub label: String,
    pub unit: String,
    pub source: String,
    pub minimum: f64,
    pub maximum: f64,
    /// Limites das faixas de isovalores, do menor ao maior.
    pub levels: Vec<f64>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DiagramPoint {
    pub x_m: f64,
    /// Ponto do eixo indeformado, eixos de engenharia (m).
    pub position_m: V3,
    pub value: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Diagram {
    pub member_id: String,
    pub material: Option<MaterialFamily>,
    /// Eixo local em que o diagrama é desenhado.
    pub axis: V3,
    pub points: Vec<DiagramPoint>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ShellValue {
    pub region: String,
    pub node: String,
    pub position_m: V3,
    pub value: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DeformedMember {
    pub member_id: String,
    /// Deslocamento físico em cada ponto (m), sem escala.
    pub displacement_m: Vec<V3>,
    /// Pontos já multiplicados pela escala gráfica (m).
    pub drawn_m: Vec<V3>,
    /// Falso em seção variável: reta entre os nós deslocados.
    pub curved: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Deformed {
    /// Os deslocamentos desenhados são os físicos vezes este fator.
    pub graphic_scale: f64,
    /// Unidade dos deslocamentos físicos.
    pub unit: String,
    pub maximum_m: f64,
    pub maximum_node: String,
    pub caption: String,
    pub members: Vec<DeformedMember>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NodeValues {
    pub node: String,
    pub force_n: V3,
    pub moment_nm: V3,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CutValues {
    pub member_id: String,
    pub x_m: f64,
    /// N, Vy, Vz, T, My, Mz da mesma combinação.
    pub concurrent: [f64; 6],
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExtremeValue {
    pub member_id: String,
    pub value: Governing,
}

/// Frase montada só com valores calculados; aponta de onde cada um saiu.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Explanation {
    pub text: String,
    /// Objeto do projeto de que a frase fala.
    pub object_id: String,
    pub revision: u64,
    pub result_sha256: String,
    pub record_id: Option<Uuid>,
}

/// A emissão técnica continua bloqueada; aqui estão os motivos.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EmissionGate {
    /// Sempre falso nesta fase.
    pub allowed: bool,
    pub reasons: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExploredChecks {
    pub evidence: Evidence,
    pub checks: Vec<CheckResult>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ResultsView {
    /// Revisão lida agora.
    pub project_revision: u64,
    pub evidence: Evidence,
    pub source: ResultSource,
    /// Combinação por extenso, ou etapa e tempo.
    pub source_label: String,
    pub choices: Vec<ResultChoice>,
    pub legend: Option<Legend>,
    pub diagrams: Vec<Diagram>,
    pub shell_values: Vec<ShellValue>,
    pub deformed: Deformed,
    pub reactions: Vec<NodeValues>,
    pub extreme: Option<ExtremeValue>,
    pub cut: Option<CutValues>,
    pub checks: Option<ExploredChecks>,
    pub explanations: Vec<Explanation>,
    pub emission: EmissionGate,
}

fn bad(m: impl Into<String>) -> AppError {
    AppError::InvalidInput(m.into())
}

fn evidence(kind: DesignKind, last: &LastDesign) -> Option<Evidence> {
    Some(Evidence {
        kind,
        result_sha256: last.report.result_sha256.clone()?,
        record_id: last.report.record_id,
        calculated_revision: last.report.project_revision,
        snapshot_sha256: last.report.snapshot_sha256.clone(),
        current: last.current,
    })
}

/// Fator 1, 2 ou 5 vezes potência de dez, para baixo.
fn round_scale(v: f64) -> f64 {
    let p = 10.0_f64.powf(v.log10().floor());
    let m = v / p;
    p * if m >= 5.0 {
        5.0
    } else if m >= 2.0 {
        2.0
    } else {
        1.0
    }
}

/// Barra do modelo calculado, não do modelo de agora.
struct Line {
    start: V3,
    nodes: [String; 2],
    axes: [V3; 3],
    length: f64,
    section: Option<(f64, solver::SectionProperties)>,
}

fn lines(model: &solver::AnalysisInput) -> BTreeMap<String, Line> {
    let nodes: BTreeMap<&str, V3> = model
        .nodes
        .iter()
        .map(|n| (n.id.as_str(), n.position_m))
        .collect();
    let add = |a: V3, b: V3| [a[0] + b[0], a[1] + b[1], a[2] + b[2]];
    model
        .members
        .iter()
        .filter_map(|m| {
            let a = add(*nodes.get(m.start_node.as_str())?, m.offsets_m[0]);
            let b = add(*nodes.get(m.end_node.as_str())?, m.offsets_m[1]);
            let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let length = d.iter().map(|v| v * v).sum::<f64>().sqrt();
            let x = d.map(|v| v / length);
            let y = m.local_y;
            let z = [
                x[1] * y[2] - x[2] * y[1],
                x[2] * y[0] - x[0] * y[2],
                x[0] * y[1] - x[1] * y[0],
            ];
            Some((
                m.id.clone(),
                Line {
                    start: a,
                    nodes: [m.start_node.clone(), m.end_node.clone()],
                    axes: [x, y, z],
                    length,
                    section: match &m.section {
                        solver::SectionDefinition::Constant { properties } => {
                            Some((m.material.elastic_modulus_pa, *properties))
                        }
                        solver::SectionDefinition::Variable { .. } => None,
                    },
                },
            ))
        })
        .collect()
}

fn along(l: &Line, x: f64) -> V3 {
    [0, 1, 2].map(|k| l.start[k] + l.axes[0][k] * x)
}

/// Deslocamento de cada ponto: corda entre os nós mais a curvatura M/EI.
fn curve(l: &Line, r: &Response, id: &str) -> (Vec<f64>, Vec<V3>, bool) {
    let ends = [0, 1].map(|e| {
        let u = r.nodes.get(&l.nodes[e]).copied().unwrap_or_default();
        [u[0], u[1], u[2]]
    });
    let stations = r.members.get(id).cloned().unwrap_or_default();
    let chord = |x: f64| {
        let t = x / l.length;
        [0, 1, 2].map(|k| ends[0][k] + (ends[1][k] - ends[0][k]) * t)
    };
    let Some((e, s)) = l.section.filter(|_| stations.len() > 1) else {
        return (
            vec![0.0, l.length],
            vec![chord(0.0), chord(l.length)],
            false,
        );
    };
    let x: Vec<f64> = stations.iter().map(|p| p.0).collect();
    let pick = |k: usize, f: f64| stations.iter().map(|p| f * p.1[k]).collect::<Vec<_>>();
    let (xs, my) = refine(&x, &pick(4, 1.0), &pick(2, 1.0), CURVE_PARTS);
    let (_, mz) = refine(&x, &pick(5, 1.0), &pick(1, -1.0), CURVE_PARTS);
    // uz'' = −My/EIy e uy'' = Mz/EIz.
    let bend = |m: &[f64], k: f64| {
        integrate(
            &xs,
            &m.iter().map(|m| m * k).collect::<Vec<_>>(),
            SpanSupport::BothEnds,
        )
    };
    let (uz, uy) = (
        bend(&my, 1.0 / (e * s.iy_m4)),
        bend(&mz, -1.0 / (e * s.iz_m4)),
    );
    let u = xs
        .iter()
        .enumerate()
        .map(|(i, x)| {
            let c = chord(*x);
            [0, 1, 2].map(|k| c[k] + l.axes[1][k] * uy[i] + l.axes[2][k] * uz[i])
        })
        .collect();
    (xs, u, true)
}

struct Selected {
    source: ResultSource,
    label: String,
    response: Response,
    combination: String,
    extreme: Option<ExtremeValue>,
}

fn families(project: &Project) -> BTreeMap<String, MaterialFamily> {
    let mut out = BTreeMap::new();
    for record in project
        .objects
        .iter()
        .filter_map(|o| prumo_domain::framing::metadata(o).ok().flatten())
    {
        if let Some(m) = project
            .model
            .materials
            .iter()
            .find(|m| m.id == record.input.material_id)
        {
            for id in &record.member_ids {
                out.insert(id.to_string(), m.family);
            }
        }
    }
    out
}

fn search(
    responses: &[(String, Response)],
    component: usize,
    side: Extreme,
    allowed: &dyn Fn(&str) -> bool,
) -> Option<(usize, ExtremeValue)> {
    let mut best: Option<(usize, ExtremeValue)> = None;
    for (k, (id, r)) in responses.iter().enumerate() {
        for (member, stations) in r.members.iter().filter(|(m, _)| allowed(m)) {
            for (x, f) in stations {
                let v = f[component];
                if best.as_ref().is_none_or(|(_, b)| match side {
                    Extreme::Maximum => v > b.value.value,
                    Extreme::Minimum => v < b.value.value,
                }) {
                    best = Some((
                        k,
                        ExtremeValue {
                            member_id: member.clone(),
                            value: Governing {
                                value: v,
                                combination: id.clone(),
                                x_m: *x,
                                concurrent: *f,
                            },
                        },
                    ));
                }
            }
        }
    }
    best
}

fn select(
    q: &ResultsQuery,
    outcome: &DesignOutcome,
    kept: &Retained,
    allowed: &dyn Fn(&str) -> bool,
) -> Result<(Selected, Vec<ResultChoice>), AppError> {
    let component = q.component.member();
    if q.extreme.is_some() && component.is_none() {
        return Err(bad(
            "A busca de extremo é das componentes de barra: n, vy, vz, t, my ou mz.",
        ));
    }
    match (&q.source, outcome) {
        (
            ResultSource::Combination {
                rule_id,
                combination,
            },
            DesignOutcome::Combinations(o),
        ) => {
            let rule = match rule_id {
                Some(id) => o.rules.iter().find(|r| r.rule_id == *id),
                None => o.rules.first(),
            }
            .ok_or_else(|| bad("Regra fora da última execução de combinações."))?;
            let choices = o
                .rules
                .iter()
                .flat_map(|r| {
                    r.combinations
                        .iter()
                        .zip(&r.expressions)
                        .map(|(c, e)| ResultChoice {
                            source: ResultSource::Combination {
                                rule_id: Some(r.rule_id),
                                combination: Some(c.id.clone()),
                            },
                            label: format!("{} | {}: {e}", r.rule.name, c.id),
                        })
                })
                .collect();
            let wanted: Vec<usize> = match combination {
                Some(id) => vec![
                    rule.combinations
                        .iter()
                        .position(|c| c.id == *id)
                        .ok_or_else(|| {
                            bad(format!(
                                "Combinação {id} inexistente na regra '{}'.",
                                rule.rule.name
                            ))
                        })?,
                ],
                None if q.extreme.is_some() => (0..rule.combinations.len()).collect(),
                None => vec![0],
            };
            let second = kept
                .second_order
                .iter()
                .find(|(id, _)| *id == rule.rule_id)
                .map(|(_, r)| r);
            let mut responses = Vec::new();
            for k in &wanted {
                let c = &rule.combinations[*k];
                let r = match second {
                    Some(all) => all
                        .get(*k)
                        .cloned()
                        .ok_or_else(|| bad("Resposta não retida nesta sessão."))?,
                    None => {
                        let mut r = Response::default();
                        for t in &c.terms {
                            if let Some(i) =
                                kept.model.load_cases.iter().position(|x| x.id == t.action)
                                && let Some(a) = kept.actions.get(i)
                            {
                                r.add(t.factor, a);
                            }
                        }
                        r
                    }
                };
                responses.push((c.id.clone(), r));
            }
            let extreme = match (q.extreme, component) {
                (Some(side), Some(k)) => search(&responses, k, side, allowed),
                _ => None,
            };
            let at = extreme.as_ref().map_or(0, |e| e.0);
            let (id, response) = responses.swap_remove(at);
            let k = wanted[at];
            Ok((
                Selected {
                    source: ResultSource::Combination {
                        rule_id: Some(rule.rule_id),
                        combination: Some(id.clone()),
                    },
                    label: format!("{} | {id}: {}", rule.rule.name, rule.expressions[k]),
                    response,
                    combination: id,
                    extreme: extreme.map(|e| e.1),
                },
                choices,
            ))
        }
        (ResultSource::Stage { index }, DesignOutcome::Stages(o)) => {
            let label = |s: &solver::stages::StageState| {
                format!(
                    "{} | {} dias, {}",
                    s.stage,
                    s.time_days,
                    if s.end_of_interval {
                        "fim do intervalo"
                    } else {
                        "após os eventos"
                    }
                )
            };
            let state = o
                .states
                .get(*index as usize)
                .ok_or_else(|| bad(format!("A sequência tem {} estados.", o.states.len())))?;
            let response = Response::new(&state.members, &state.displacements, &state.reactions);
            let name = label(state);
            let mut all = vec![(name.clone(), response)];
            let extreme = match (q.extreme, component) {
                (Some(side), Some(k)) => search(&all, k, side, allowed).map(|e| e.1),
                _ => None,
            };
            Ok((
                Selected {
                    source: q.source.clone(),
                    label: name.clone(),
                    response: all.swap_remove(0).1,
                    combination: name,
                    extreme,
                },
                o.states
                    .iter()
                    .enumerate()
                    .map(|(i, s)| ResultChoice {
                        source: ResultSource::Stage { index: i as u32 },
                        label: label(s),
                    })
                    .collect(),
            ))
        }
        _ => Err(bad("Não há resultado deste tipo na sessão.")),
    }
}

const NAMES: [&str; 6] = ["N", "Vy", "Vz", "T", "My", "Mz"];

fn concurrent(f: &[f64; 6]) -> String {
    NAMES
        .iter()
        .zip(f)
        .enumerate()
        .map(|(k, (n, v))| format!("{n} = {v:.4e} {}", if k < 3 { "N" } else { "N·m" }))
        .collect::<Vec<_>>()
        .join(", ")
}

impl ProjectService {
    /// Vista de um resultado já calculado nesta sessão.
    pub fn explore_results(&self, q: &ResultsQuery) -> Result<ResultsView, AppError> {
        self.grant.check_scope(AccessScope::Read)?;
        self.grant.check_scope(AccessScope::Calculation)?;
        let kind = match q.source {
            ResultSource::Combination { .. } => DesignKind::Combinations,
            ResultSource::Stage { .. } => DesignKind::Stages,
        };
        let none =
            || bad("Não há resultado calculado nesta sessão. Execute a análise das bases antes.");
        let last = self.last_design(kind)?.ok_or_else(none)?;
        let project = self.read()?;
        let evidence_of = evidence(kind, &last).ok_or_else(none)?;
        let outcome = last.report.outcome.as_ref().ok_or_else(none)?;
        let kept = self
            .last_retained
            .lock()
            .map_err(|_| bad("Estado da análise indisponível."))?
            .get(&kind)
            .cloned()
            .ok_or_else(none)?;
        let families = families(&project);
        let members: BTreeSet<String> = q.member_ids.iter().map(ToString::to_string).collect();
        let allowed = |id: &str| {
            (members.is_empty() || members.contains(id))
                && q.material.is_none_or(|m| families.get(id) == Some(&m))
        };
        let lines = lines(&kept.model);
        if let Some(id) = members.iter().find(|id| !lines.contains_key(*id)) {
            return Err(bad(format!(
                "A barra {id} não está no resultado calculado."
            )));
        }
        let (selected, choices) = select(q, outcome, &kept, &allowed)?;
        let r = &selected.response;
        let positions: BTreeMap<&str, V3> = kept
            .model
            .nodes
            .iter()
            .map(|n| (n.id.as_str(), n.position_m))
            .collect();
        let mut diagrams = Vec::new();
        if let Some(k) = q.component.member() {
            for (id, l) in lines.iter().filter(|(id, _)| allowed(id)) {
                let Some(stations) = r.members.get(id) else {
                    continue;
                };
                diagrams.push(Diagram {
                    member_id: id.clone(),
                    material: families.get(id).copied(),
                    axis: l.axes[if matches!(k, 1 | 5) { 1 } else { 2 }],
                    points: stations
                        .iter()
                        .map(|(x, f)| DiagramPoint {
                            x_m: *x,
                            position_m: along(l, *x),
                            value: f[k],
                        })
                        .collect(),
                });
            }
        }
        let shell_values: Vec<ShellValue> = q
            .component
            .shell()
            .into_iter()
            .flat_map(|k| {
                r.shells
                    .iter()
                    .map(move |((region, node), v)| (region, node, v[k]))
            })
            .filter_map(|(region, node, value)| {
                Some(ShellValue {
                    region: region.clone(),
                    node: node.clone(),
                    position_m: *positions.get(node.as_str())?,
                    value,
                })
            })
            .collect();
        let (low, high) = diagrams
            .iter()
            .flat_map(|d| d.points.iter().map(|p| p.value))
            .chain(shell_values.iter().map(|v| v.value))
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| {
                (a.min(v), b.max(v))
            });
        let legend = (low <= high).then(|| Legend {
            component: q.component,
            label: q.component.label().into(),
            unit: q.component.unit().into(),
            source: selected.label.clone(),
            minimum: low,
            maximum: high,
            levels: (0..=CONTOUR_LEVELS)
                .map(|i| low + (high - low) * i as f64 / CONTOUR_LEVELS as f64)
                .collect(),
        });
        let (maximum_m, maximum_node) = r
            .nodes
            .iter()
            .map(|(id, u)| (u[..3].iter().map(|v| v * v).sum::<f64>().sqrt(), id))
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .map_or((0.0, String::new()), |(v, id)| (v, id.clone()));
        let curves: Vec<_> = lines
            .iter()
            .filter(|(id, _)| allowed(id) && r.members.contains_key(*id))
            .map(|(id, l)| (id, l, curve(l, r, id)))
            .collect();
        let largest = curves
            .iter()
            .flat_map(|(_, _, c)| &c.1)
            .map(|u| u.iter().map(|v| v * v).sum::<f64>().sqrt())
            .fold(maximum_m, f64::max);
        let size = {
            let side = |k: usize| {
                let (a, b) = positions
                    .values()
                    .map(|p| p[k])
                    .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| {
                        (a.min(v), b.max(v))
                    });
                (b - a).max(0.0)
            };
            [0, 1, 2]
                .map(side)
                .iter()
                .map(|v| v * v)
                .sum::<f64>()
                .sqrt()
        };
        let graphic_scale = match q.deformation_scale {
            Some(s) if s.is_finite() && (0.0..=1.0e9).contains(&s) => s,
            Some(_) => return Err(bad("Escala gráfica de 0 a 1e9.")),
            None if largest > 0.0 && size > 0.0 => round_scale(AUTOMATIC_SHARE * size / largest),
            None => 1.0,
        };
        let deformed = Deformed {
            graphic_scale,
            unit: "m".into(),
            maximum_m,
            caption: format!(
                "Deformada ampliada {graphic_scale} vezes; maior deslocamento de nó {:.4} mm. {}",
                maximum_m * 1.0e3,
                selected.label
            ),
            maximum_node: maximum_node.clone(),
            members: curves
                .into_iter()
                .map(|(id, l, (x, u, curved))| DeformedMember {
                    member_id: id.clone(),
                    drawn_m: x
                        .iter()
                        .zip(&u)
                        .map(|(x, u)| {
                            let p = along(l, *x);
                            [0, 1, 2].map(|k| p[k] + graphic_scale * u[k])
                        })
                        .collect(),
                    displacement_m: u,
                    curved,
                })
                .collect(),
        };
        let cut = match &q.cut {
            None => None,
            Some(c) => {
                let id = c.member_id.to_string();
                let l = lines
                    .get(&id)
                    .ok_or_else(|| bad("A barra do corte não está no resultado calculado."))?;
                if !(0.0..=l.length * (1.0 + 1.0e-9)).contains(&c.x_m) {
                    return Err(bad(format!("Corte de 0 a {:.4} m.", l.length)));
                }
                Some(CutValues {
                    concurrent: r
                        .at(&id, c.x_m)
                        .ok_or_else(|| bad("Barra inativa nesta etapa."))?,
                    member_id: id,
                    x_m: c.x_m,
                })
            }
        };
        let checks = match self.last_design(DesignKind::Checks)? {
            None => None,
            Some(last) => match (evidence(DesignKind::Checks, &last), last.report.outcome) {
                (Some(evidence), Some(DesignOutcome::Checks(o))) => Some(ExploredChecks {
                    evidence,
                    checks: o
                        .checks
                        .into_iter()
                        .filter_map(|mut c| {
                            c.verifications.retain(|v| {
                                q.check_state.is_none_or(|s| v.state == s)
                                    && (Uuid::parse_str(&v.element).is_err() || allowed(&v.element))
                            });
                            (!c.verifications.is_empty()).then_some(c)
                        })
                        .collect(),
                }),
                _ => None,
            },
        };
        let explanations = explain(
            &selected,
            &evidence_of,
            &deformed,
            cut.as_ref(),
            checks.as_ref(),
        );
        let mut reasons = vec!["emission_blocked: o Prumo está em qualificação e nenhum resultado libera emissão técnica.".to_owned()];
        if !evidence_of.current {
            reasons.push("result_outdated: o modelo ou as bases mudaram depois do cálculo; recalcule antes de qualquer uso.".into());
        }
        if let Some(c) = &checks
            && !c.evidence.current
        {
            reasons.push(
                "checks_outdated: as verificações são de uma versão anterior do projeto.".into(),
            );
        }
        Ok(ResultsView {
            project_revision: project.revision,
            source: selected.source,
            source_label: selected.label,
            choices,
            legend,
            diagrams,
            shell_values,
            deformed,
            reactions: r
                .reactions
                .iter()
                .map(|(node, v)| NodeValues {
                    node: node.clone(),
                    force_n: [v[0], v[1], v[2]],
                    moment_nm: [v[3], v[4], v[5]],
                })
                .collect(),
            extreme: selected.extreme,
            cut,
            checks,
            explanations,
            emission: EmissionGate {
                allowed: false,
                reasons,
            },
            evidence: evidence_of,
        })
    }

    /// Porta única para qualquer emissão futura: um resultado desatualizado,
    /// recusado ou ausente nunca passa, e hoje nenhum passa.
    pub fn emission_gate(&self, kind: DesignKind) -> Result<EmissionGate, AppError> {
        let mut reasons = vec!["emission_blocked: o Prumo está em qualificação e nenhum resultado libera emissão técnica.".to_owned()];
        match self.last_design(kind)? {
            None => reasons.push("result_missing: não há resultado calculado.".into()),
            Some(l) if l.report.outcome.is_none() => {
                reasons.push("result_refused: o último pedido foi recusado.".into());
            }
            Some(l) if !l.current => reasons
                .push("result_outdated: o modelo ou as bases mudaram depois do cálculo.".into()),
            Some(l) => {
                if let Some(DesignOutcome::Checks(o)) = &l.report.outcome {
                    reasons.extend(
                        o.checks
                            .iter()
                            .filter(|c| c.state != CheckState::Satisfies)
                            .map(|c| {
                                format!(
                                    "check_pending: a verificação '{}' está em {}.",
                                    c.name,
                                    state_text(c.state)
                                )
                            }),
                    );
                }
            }
        }
        Ok(EmissionGate {
            allowed: false,
            reasons,
        })
    }
}

/// Os nomes de docs/NORMAS.md.
pub fn state_text(s: CheckState) -> &'static str {
    match s {
        CheckState::NotCalculated => "não calculado",
        CheckState::IncompleteData => "dados incompletos",
        CheckState::NotApplicable => "não aplicável com justificativa",
        CheckState::OutOfDomain => "fora do domínio",
        CheckState::NotConverged => "não convergiu",
        CheckState::DoesNotSatisfy => "calculado e não atende",
        CheckState::Satisfies => "calculado e atende",
    }
}

fn explain(
    s: &Selected,
    evidence: &Evidence,
    deformed: &Deformed,
    cut: Option<&CutValues>,
    checks: Option<&ExploredChecks>,
) -> Vec<Explanation> {
    let stale = |e: &Evidence| {
        if e.current {
            ""
        } else {
            " Resultado desatualizado."
        }
    };
    let make = |text: String, object: &str, e: &Evidence| Explanation {
        text: format!("{text}{}", stale(e)),
        object_id: object.into(),
        revision: e.calculated_revision,
        result_sha256: e.result_sha256.clone(),
        record_id: e.record_id,
    };
    let mut out = Vec::new();
    if let Some(x) = &s.extreme {
        out.push(make(
            format!(
                "O extremo pedido é {:.4e} na barra {}, em x = {:.3} m, com {}. Na mesma seção e na mesma combinação: {}.",
                x.value.value, x.member_id, x.value.x_m, s.label, concurrent(&x.value.concurrent)
            ),
            &x.member_id,
            evidence,
        ));
    }
    if let Some(c) = cut {
        out.push(make(
            format!(
                "No corte em x = {:.3} m da barra {}, com {}: {}.",
                c.x_m,
                c.member_id,
                s.label,
                concurrent(&c.concurrent)
            ),
            &c.member_id,
            evidence,
        ));
    }
    if !deformed.maximum_node.is_empty() {
        out.push(make(
            format!(
                "O nó {} tem o maior deslocamento, {:.4} mm, com {}.",
                deformed.maximum_node,
                deformed.maximum_m * 1.0e3,
                s.combination
            ),
            &deformed.maximum_node,
            evidence,
        ));
    }
    for (e, c) in checks
        .into_iter()
        .flat_map(|c| c.checks.iter().map(|k| (&c.evidence, k)))
    {
        for v in &c.verifications {
            let mut text = format!(
                "{} ({}): {}",
                v.name,
                if v.element.is_empty() {
                    &c.name
                } else {
                    &v.element
                },
                state_text(v.state)
            );
            if let (Some(d), Some(l)) = (v.demand, v.limit) {
                text += &format!(", {d:.4e} contra {l:.4e} {}", v.unit);
            }
            if let Some(u) = v.utilisation {
                text += &format!(", aproveitamento de {:.1} %", 100.0 * u);
            }
            if !v.combination.is_empty() {
                text += &format!(", na combinação {}", v.combination);
            }
            if let Some(r) = &v.reference {
                text += &format!(", limite de {} {}, {}", r.norm, r.edition, r.item);
            }
            if let Some(n) = &v.note {
                text += &format!(". {n}");
            }
            let object = if Uuid::parse_str(&v.element).is_ok() {
                v.element.clone()
            } else {
                c.check_id.to_string()
            };
            out.push(make(format!("{}.", text.trim_end_matches('.')), &object, e));
        }
    }
    out
}
