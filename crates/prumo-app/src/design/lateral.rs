//! PRU-034 e PRU-035: resposta a rajadas, dados de túnel e ação sísmica sobre
//! os modos próprios do modelo do projeto.
use super::actions::seismic_storey;
use super::{DesignOutcome, Run, Solve, common_refusals, refusal_issue};
use crate::analysis::{issue, translate_with_cancel, translate_with_cases};
use crate::loads::{ResolvedLoad, Target, new_record};
use crate::{AppError, LinearAnalysisOptions, invalid_input};
use prumo_domain::Project;
use prumo_domain::canonical::hash_bytes;
use prumo_domain::design_basis::{self, PlanDirection, SeismicDefinition, SeismicTorsion};
use prumo_mechanics::gust::{ComfortLimit, GustDefinition, GustMode, MAX_GUST_MODES};
use prumo_mechanics::seismic::{
    EquivalentStaticResult, Irregularity, MethodCheck, SeismicMethod, StoreyCheck,
    StoreyDisplacement,
};
use prumo_mechanics::tunnel;
use prumo_solver as solver;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::AtomicBool;
use uuid::Uuid;

/// Diferença admitida entre a massa declarada dos pavimentos e a massa dos
/// modos na mesma direção (critério do Prumo, não é item normativo).
pub const SEISMIC_MASS_TOLERANCE: f64 = 0.05;
/// Modo sem movimento na direção do vento, em relação ao seu maior
/// deslocamento.
const MODE_ALONG_WIND: f64 = 1.0e-6;
pub const MAX_TUNNEL_VALUES: usize = 4_000_000;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GustOptions {
    /// Com `modal`.
    pub base: LinearAnalysisOptions,
    /// Para onde sopra, a partir de +X no sentido anti-horário (graus).
    pub azimuth_deg: f64,
    pub gust: GustDefinition,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TunnelChannelMap {
    pub channel: String,
    pub node_id: Uuid,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TunnelOptions {
    /// Com `modal`.
    pub base: LinearAnalysisOptions,
    /// Conteúdo do arquivo, no formato `prumo-tunel-1`.
    pub content: String,
    /// Todo canal do arquivo tem um nó.
    pub channels: Vec<TunnelChannelMap>,
    /// Divisões do passo do arquivo, para resolver o menor período.
    pub substeps: u32,
    pub damping: solver::Damping,
    /// Nó em que as acelerações são comparadas com o conforto.
    pub comfort_node_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comfort_limit: Option<ComfortLimit>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TunnelNode {
    pub node: String,
    /// Estático sob a força média.
    pub mean: [f64; 6],
    /// Média mais os extremos da parcela flutuante.
    pub maximum: [f64; 6],
    pub minimum: [f64; 6],
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TunnelMember {
    pub member: String,
    pub end: usize,
    pub component: usize,
    pub time_s: f64,
    /// Média mais a flutuação, nas duas extremidades, no mesmo instante.
    pub concurrent: [[f64; 6]; 2],
}

/// Esforços e deslocamentos, para a resistência.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TunnelStrength {
    pub nodes: Vec<TunnelNode>,
    pub members: Vec<TunnelMember>,
    pub mean_base_force_n: [f64; 3],
    /// Maior módulo da reação horizontal flutuante mais a média.
    pub peak_base_force_n: [f64; 3],
}

/// Acelerações, para o conforto.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TunnelComfort {
    pub node: String,
    pub peak_acceleration_m_per_s2: f64,
    pub rms_acceleration_m_per_s2: [f64; 3],
    pub limit_m_per_s2: Option<f64>,
    pub within_limit: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TunnelOutcome {
    pub file_sha256: String,
    /// Relatório, laboratório, autoria, escalas, unidades e orientação.
    pub header: BTreeMap<String, String>,
    pub channels: Vec<TunnelChannelMap>,
    pub full_scale_step_s: f64,
    pub duration_s: f64,
    pub axes: [[f64; 3]; 3],
    pub mean_force_tunnel_axes_n: [f64; 3],
    pub strength: TunnelStrength,
    pub comfort: TunnelComfort,
    pub hypotheses: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SeismicOptions {
    /// Com `modal`.
    pub base: LinearAnalysisOptions,
    pub seismic_id: Uuid,
    pub method: SeismicMethod,
    /// Obrigatórios no método espectral.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damping: Option<solver::Damping>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modal_combination: Option<solver::ModalCombination>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SeismicDirection {
    pub direction: PlanDirection,
    /// Modo de maior massa efetiva na direção.
    pub mode: u32,
    pub period_s: f64,
    pub effective_mass_ratio: f64,
    pub static_forces: EquivalentStaticResult,
    /// Pior caso entre as duas torções acidentais.
    pub storeys: Vec<StoreyCheck>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SpectralBase {
    pub direction: PlanDirection,
    pub base_force_n: f64,
    pub static_base_shear_n: f64,
    /// Multiplica toda a resposta espectral para atingir a razão mínima.
    pub scale: f64,
    /// Já multiplicado por `scale`; valores sem sinal e não simultâneos.
    pub result: solver::dynamics::SpectrumResult,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SeismicOutcome {
    pub definition: SeismicDefinition,
    pub category: String,
    pub method: MethodCheck,
    pub declared_mass_kg: f64,
    pub modal_mass_kg: [f64; 2],
    pub directions: Vec<SeismicDirection>,
    pub irregularities: Vec<Irregularity>,
    pub drift_within_limit: bool,
    /// Resposta às forças estáticas: `x`, `x+`, `x-`, `y`, `y+` e `y-`, com e
    /// sem torção acidental.
    pub static_result: solver::AnalysisResult,
    pub spectral: Vec<SpectralBase>,
    /// Exigências que nenhuma conta aqui satisfaz; bloqueiam a emissão.
    pub pending_requirements: Vec<String>,
    pub hypotheses: Vec<String>,
}

struct Modes {
    report: solver::ModalReport,
    sources: BTreeSet<prumo_domain::dependencies::SourceKey>,
}

/// Modos do modelo com participação suficiente, ou a recusa.
fn modes(
    project: &Project,
    base: &LinearAnalysisOptions,
    solve: &Solve<'_>,
    cancel: &AtomicBool,
) -> Result<Result<Modes, Run>, AppError> {
    let refusals = common_refusals(base, true);
    if !refusals.is_empty() {
        return Ok(Err(Run::refused(refusals)));
    }
    let t = translate_with_cancel(project, base, cancel)?;
    if !t.issues.is_empty() {
        return Ok(Err(Run::refused(t.issues)));
    }
    let result = solve(&t.input)?;
    let Some(report) = result
        .modal
        .clone()
        .filter(|m| result.solved() && m.state == solver::ModalState::Converged)
    else {
        return Ok(Err(Run::unsolved(&result, "Modos próprios")));
    };
    if !report.participation_criterion_met {
        return Ok(Err(Run::refused(vec![issue(
            "participation_criterion_not_met",
            "Os modos obtidos não atingem o critério de participação registrado; peça mais modos.",
            &[],
        )])));
    }
    Ok(Ok(Modes {
        report,
        sources: t.sources,
    }))
}

pub(super) fn run_gust(
    project: &Project,
    o: &GustOptions,
    solve: &Solve<'_>,
    cancel: &AtomicBool,
) -> Result<Run, AppError> {
    if let Some(e) = o.gust.error() {
        return Ok(Run::refused(vec![refusal_issue(&e, &[])]));
    }
    if !o.azimuth_deg.is_finite() {
        return Ok(Run::refused(vec![issue(
            "gust_direction_invalid",
            "Informe a direção do vento em graus.",
            &[],
        )]));
    }
    let nodes: BTreeSet<String> = project
        .model
        .analytical_nodes
        .iter()
        .map(|n| n.id.to_string())
        .collect();
    if let Some(l) = o.gust.levels.iter().find(|l| !nodes.contains(&l.node_id)) {
        return Ok(Run::refused(vec![issue(
            "gust_node_unknown",
            format!("Nó {} do nível a {} m inexistente.", l.node_id, l.height_m),
            &[],
        )]));
    }
    let m = match modes(project, &o.base, solve, cancel)? {
        Ok(m) => m,
        Err(run) => return Ok(run),
    };
    let (s, c) = o.azimuth_deg.to_radians().sin_cos();
    let mut wind_modes = Vec::new();
    for mode in &m.report.modes {
        let largest = mode
            .shape
            .iter()
            .filter_map(|n| n.translation)
            .flatten()
            .fold(0.0_f64, |a, v| a.max(v.abs()));
        let shape: Vec<f64> = o
            .gust
            .levels
            .iter()
            .map(|l| {
                let t = mode
                    .shape
                    .iter()
                    .find(|n| n.node == l.node_id)
                    .and_then(|n| n.translation)
                    .unwrap_or_default();
                c * t[0] + s * t[1]
            })
            .collect();
        let peak = shape.iter().fold(0.0_f64, |a, v| a.max(v.abs()));
        // A forma vem normalizada pela massa: com pico unitário, a massa
        // modal é o inverso do quadrado do pico.
        if peak > MODE_ALONG_WIND * largest && wind_modes.len() < MAX_GUST_MODES {
            wind_modes.push(GustMode {
                frequency_hz: mode.frequency_hz,
                modal_mass_kg: 1.0 / (peak * peak),
                shape: shape.iter().map(|v| v / peak).collect(),
            });
        }
    }
    match o.gust.response(&wind_modes) {
        Err(e) => Ok(Run::refused(vec![refusal_issue(&e, &[])])),
        Ok(r) => Ok(Run {
            status: "solved".into(),
            issues: Vec::new(),
            items: r.modes.len(),
            outcome: Some(DesignOutcome::Gust(Box::new(r))),
            sources: m.sources,
            retained: None,
        }),
    }
}

#[allow(clippy::too_many_lines)]
pub(super) fn run_tunnel(
    project: &Project,
    o: &TunnelOptions,
    solve: &Solve<'_>,
    cancel: &AtomicBool,
) -> Result<Run, AppError> {
    let refuse = |code: &str, m: String| Ok(Run::refused(vec![issue(code, m, &[])]));
    let mut refusals = common_refusals(&o.base, true);
    let data = match tunnel::parse(&o.content) {
        Ok(d) => Some(d),
        Err(e) => {
            refusals.push(refusal_issue(&e, &[]));
            None
        }
    };
    let Some(data) = data.filter(|_| refusals.is_empty()) else {
        return Ok(Run::refused(refusals));
    };
    let mapped: BTreeMap<&str, Uuid> = o
        .channels
        .iter()
        .map(|c| (c.channel.as_str(), c.node_id))
        .collect();
    if mapped.len() != o.channels.len()
        || data.channels.len() != mapped.len()
        || data
            .channels
            .iter()
            .any(|c| !mapped.contains_key(c.name.as_str()))
    {
        return refuse("tunnel_channel_map", "Todo canal do arquivo precisa de um nó, uma única vez; canal sem nó seria carga perdida.".into());
    }
    let samples = data.channels[0].samples.len();
    if !(1..=1_000).contains(&o.substeps) || samples * data.channels.len() * 6 > MAX_TUNNEL_VALUES {
        return refuse(
            "tunnel_size",
            format!("De 1 a 1000 divisões do passo e até {MAX_TUNNEL_VALUES} valores no arquivo."),
        );
    }
    let known: BTreeSet<Uuid> = project
        .model
        .analytical_nodes
        .iter()
        .map(|n| n.id)
        .collect();
    if let Some(id) = mapped
        .values()
        .chain([&o.comfort_node_id])
        .find(|id| !known.contains(id))
    {
        return refuse("tunnel_node_unknown", format!("Nó {id} inexistente."));
    }
    if o.comfort_limit.as_ref().is_some_and(|c| {
        !c.origin.stated()
            || !c.peak_acceleration_m_per_s2.is_finite()
            || c.peak_acceleration_m_per_s2 <= 0.0
    }) {
        return refuse(
            "tunnel_comfort_limit",
            "Limite de conforto com valor positivo, fonte e justificativa.".into(),
        );
    }
    let mut t = translate_with_cancel(project, &o.base, cancel)?;
    if !t.issues.is_empty() {
        return Ok(Run::refused(t.issues));
    }
    // Um caso unitário por componente medida; a média age estática e só a
    // flutuação entra no histórico, para a partida brusca não virar pico.
    let mut signals = Vec::new();
    let mut means = Vec::new();
    let first_case = t.input.load_cases.len();
    for channel in &data.channels {
        for k in 0..6 {
            if channel.samples.iter().all(|s| s[k] == 0.0) {
                continue;
            }
            let mean = channel.samples.iter().map(|s| s[k]).sum::<f64>() / samples as f64;
            let id = format!("tunel-{}", signals.len());
            let mut load = [[0.0; 3]; 2];
            load[k / 3][k % 3] = 1.0;
            t.input.load_cases.push(solver::LoadCase {
                id: id.clone(),
                loads: vec![solver::Load::Nodal {
                    node: mapped[channel.name.as_str()].to_string(),
                    force_n: load[0],
                    moment_nm: load[1],
                }],
            });
            means.push(mean);
            signals.push(solver::CaseSignal {
                case: id,
                signal: solver::Signal::Points {
                    points: channel
                        .samples
                        .iter()
                        .enumerate()
                        .map(|(i, s)| [i as f64 * data.step_s, s[k] - mean])
                        .collect(),
                },
            });
        }
    }
    let duration = (samples - 1) as f64 * data.step_s;
    let first = signals.remove(0);
    let origin = solver::ValueOrigin {
        source: format!("{} ({})", data.header["report"], data.header["laboratory"]),
        justification: format!(
            "Ensaio de {} em {}.",
            data.header["author"], data.header["date"]
        ),
    };
    t.input.settings.dynamic = Some(solver::DynamicSettings {
        damping: o.damping.clone(),
        spectra: Vec::new(),
        histories: vec![solver::HistoryRequest {
            id: "tunel".into(),
            excitation: solver::Excitation::LoadCase { case: first.case },
            signal: first.signal,
            simultaneous: signals,
            step_s: data.step_s / f64::from(o.substeps),
            duration_s: duration,
            monitor: vec![o.comfort_node_id.to_string()],
            origin,
        }],
    });
    let result = solve(&t.input)?;
    let Some(history) = result
        .dynamic
        .as_ref()
        .and_then(|d| d.histories.first())
        .filter(|_| result.solved())
    else {
        return Ok(Run::unsolved(&result, "Histórico do túnel"));
    };
    // Resposta média: superposição dos casos unitários.
    let mut mean: Option<(Vec<f64>, solver::dynamics::UnitResponse)> = None;
    for (case, k) in result.cases[first_case..].iter().zip(&means) {
        let r = solver::dynamics::UnitResponse::from_case(case);
        let values: Vec<f64> = r
            .displacements
            .iter()
            .chain(&r.reactions)
            .chain(r.member_ends.iter().flatten())
            .flatten()
            .map(|v| v * k)
            .collect();
        match &mut mean {
            None => mean = Some((values, r)),
            Some((sum, _)) => sum.iter_mut().zip(values).for_each(|(a, b)| *a += b),
        }
    }
    let Some((mean, layout)) = mean else {
        return refuse("tunnel_data", "O arquivo só tem valores nulos.".into());
    };
    let six = |i: usize| -> [f64; 6] { std::array::from_fn(|k| mean[6 * i + k]) };
    let (n_nodes, n_reactions) = (layout.displacements.len(), layout.reactions.len());
    let mean_base: [f64; 3] =
        std::array::from_fn(|k| (0..n_reactions).map(|i| mean[6 * (n_nodes + i) + k]).sum());
    let member_index: BTreeMap<&str, usize> = result.cases[0]
        .members
        .iter()
        .enumerate()
        .map(|(i, m)| (m.member.as_str(), i))
        .collect();
    let monitored = &history.monitored[0];
    let count = monitored.acceleration.len() as f64;
    let peak = monitored
        .acceleration
        .iter()
        .map(|a| a[0].hypot(a[1]))
        .fold(0.0, f64::max);
    let limit = o
        .comfort_limit
        .as_ref()
        .map(|c| c.peak_acceleration_m_per_s2);
    let outcome = TunnelOutcome {
        file_sha256: hash_bytes(o.content.as_bytes()),
        channels: o.channels.clone(),
        full_scale_step_s: data.step_s,
        duration_s: duration,
        axes: data.axes,
        mean_force_tunnel_axes_n: data.mean_force_n,
        strength: TunnelStrength {
            nodes: history
                .nodes
                .iter()
                .enumerate()
                .map(|(i, n)| {
                    let m = six(i);
                    TunnelNode {
                        node: n.node.clone(),
                        maximum: std::array::from_fn(|k| m[k] + n.maximum[k].value),
                        minimum: std::array::from_fn(|k| m[k] + n.minimum[k].value),
                        mean: m,
                    }
                })
                .collect(),
            members: history
                .members
                .iter()
                .map(|e| {
                    let i = member_index.get(e.member.as_str()).copied().unwrap_or(0);
                    let base = n_nodes + n_reactions + 2 * i;
                    TunnelMember {
                        member: e.member.clone(),
                        end: e.end,
                        component: e.component,
                        time_s: e.time_s,
                        concurrent: std::array::from_fn(|end| {
                            let m = six(base + end);
                            std::array::from_fn(|k| m[k] + e.concurrent[end][k])
                        }),
                    }
                })
                .collect(),
            peak_base_force_n: std::array::from_fn(|k| mean_base[k].abs() + history.base_force[k].value.abs()),
            mean_base_force_n: mean_base,
        },
        comfort: TunnelComfort {
            node: monitored.node.clone(),
            peak_acceleration_m_per_s2: peak,
            rms_acceleration_m_per_s2: std::array::from_fn(|k| (monitored.acceleration.iter().map(|a| a[k] * a[k]).sum::<f64>() / count).sqrt()),
            limit_m_per_s2: limit,
            within_limit: limit.map(|l| peak <= l),
        },
        hypotheses: vec![
            "Cada canal age no nó informado; a força média é estática e só a flutuação entra no histórico.".into(),
            "Partida do repouso: o trecho inicial contém resposta transitória, a favor da segurança na busca dos extremos.".into(),
            "Extremos observados na duração do arquivo, sem ajuste estatístico para outro período de retorno.".into(),
        ],
        header: data.header,
    };
    Ok(Run {
        status: "solved".into(),
        issues: Vec::new(),
        items: outcome.channels.len(),
        outcome: Some(DesignOutcome::Tunnel(Box::new(outcome))),
        sources: t.sources,
        retained: None,
    })
}

const DIRECTIONS: [(PlanDirection, &str); 2] = [(PlanDirection::X, "x"), (PlanDirection::Y, "y")];

/// Seis casos estáticos: cada direção sem torção e com as duas torções.
fn static_cases(
    definition: &SeismicDefinition,
    forces: &[EquivalentStaticResult],
    nodes: &BTreeMap<String, [f64; 3]>,
) -> Result<Vec<ResolvedLoad>, String> {
    let mut out = Vec::new();
    for ((direction, name), f) in DIRECTIONS.iter().zip(forces) {
        for (torsion, suffix) in [
            (SeismicTorsion::None, ""),
            (SeismicTorsion::Positive, "-tp"),
            (SeismicTorsion::Negative, "-tn"),
        ] {
            for (i, storey) in f.storeys.iter().enumerate() {
                let at = nodes.get(&storey.node_id).ok_or_else(|| {
                    format!(
                        "nó {} do pavimento '{}' fora da entrada do motor",
                        storey.node_id, storey.storey
                    )
                })?;
                let (force_n, moment_nm) = seismic_storey(storey, *direction, true, torsion);
                let case = format!("{name}{suffix}");
                let mut record = new_record(
                    format!("{case}-{i}"),
                    &case,
                    "sismo",
                    format!("{}: {}", definition.name, storey.storey),
                    "no",
                    Uuid::parse_str(&storey.node_id).ok(),
                );
                record.declared_force_n = force_n;
                let c = prumo_mechanics::wind::cross(*at, force_n);
                record.declared_moment_nm = std::array::from_fn(|k| c[k] + moment_nm[k]);
                out.push(ResolvedLoad {
                    record,
                    loads: vec![(
                        solver::Load::Nodal {
                            node: storey.node_id.clone(),
                            force_n,
                            moment_nm,
                        },
                        Target::Node(storey.node_id.clone()),
                    )],
                });
            }
        }
    }
    Ok(out)
}

#[allow(clippy::too_many_lines)]
pub(super) fn run_seismic(
    project: &Project,
    o: &SeismicOptions,
    solve: &Solve<'_>,
    cancel: &AtomicBool,
) -> Result<Run, AppError> {
    let state = design_basis::state(project).map_err(invalid_input)?;
    let refuse = |code: &str, m: String| Ok(Run::refused(vec![issue(code, m, &[o.seismic_id])]));
    let Some(definition) = state
        .seismics
        .iter()
        .find(|s| s.id == o.seismic_id)
        .map(|s| &s.spec)
    else {
        return refuse(
            "seismic_unknown",
            format!("Sismo {} inexistente.", o.seismic_id),
        );
    };
    let spectral = o.method == SeismicMethod::ResponseSpectrum;
    if o.method == SeismicMethod::TimeHistory {
        return refuse("seismic_time_history_not_here", "O histórico no tempo é pedido na análise linear com `modal` e `dynamic`, com os acelerogramas e a sua origem; aqui só os métodos estático e espectral.".into());
    }
    if spectral && (o.damping.is_none() || o.modal_combination.is_none()) {
        return refuse(
            "seismic_spectral_options",
            "O método espectral exige amortecimento e regra de combinação modal.".into(),
        );
    }
    let m = match modes(project, &o.base, solve, cancel)? {
        Ok(m) => m,
        Err(run) => return Ok(run),
    };
    let declared: f64 = definition.storeys.iter().map(|s| s.mass_kg).sum();
    let modal_mass: [f64; 2] = m
        .report
        .mass
        .as_ref()
        .map_or([0.0; 2], |l| [l.mobilized_kg[0], l.mobilized_kg[1]]);
    if modal_mass
        .iter()
        .any(|v| (declared / v - 1.0).abs() > SEISMIC_MASS_TOLERANCE || *v <= 0.0)
    {
        return refuse(
            "seismic_mass_mismatch",
            format!(
                "A massa declarada dos pavimentos ({declared:.4e} kg) difere em mais de {:.0} % da massa mobilizada pelos modos ({:.4e} kg em X e {:.4e} kg em Y).",
                100.0 * SEISMIC_MASS_TOLERANCE,
                modal_mass[0],
                modal_mass[1]
            ),
        );
    }
    let mut picked = Vec::new();
    let mut forces = Vec::new();
    for d in 0..2 {
        let Some(mode) = m
            .report
            .modes
            .iter()
            .max_by(|a, b| a.effective_mass_ratio[d].total_cmp(&b.effective_mass_ratio[d]))
        else {
            return refuse("seismic_period_missing", "Nenhum modo disponível.".into());
        };
        match definition.equivalent_static(mode.period_s) {
            Ok(f) => forces.push(f),
            Err(e) => return Ok(Run::refused(vec![refusal_issue(&e, &[o.seismic_id])])),
        }
        picked.push(mode);
    }
    let mut base = o.base.clone();
    base.modal = None;
    let nodes: BTreeMap<String, [f64; 3]> = project
        .model
        .analytical_nodes
        .iter()
        .map(|n| (n.id.to_string(), n.position_m.as_array()))
        .collect();
    let resolved = match static_cases(definition, &forces, &nodes) {
        Ok(r) => r,
        Err(e) => return refuse("seismic_storey_node", format!("{e}.")),
    };
    let t = translate_with_cases(project, &base, resolved, Some(&BTreeMap::new()), cancel)?;
    if !t.issues.is_empty() {
        return Ok(Run::refused(t.issues));
    }
    let static_result = solve(&t.input)?;
    if !static_result.solved() {
        return Ok(Run::unsolved(
            &static_result,
            "Forças estáticas equivalentes",
        ));
    }
    let mut directions = Vec::new();
    let mut irregularities: Vec<Irregularity> = Vec::new();
    for (d, (direction, name)) in DIRECTIONS.iter().enumerate() {
        let mut worst: Vec<StoreyCheck> = Vec::new();
        for suffix in ["-tp", "-tn"] {
            let id = format!("{name}{suffix}");
            let Some(case) = static_result.cases.iter().find(|c| c.id == id) else {
                continue;
            };
            let displacements: Vec<StoreyDisplacement> = definition
                .storeys
                .iter()
                .map(|s| {
                    let n = case.displacements.iter().find(|n| n.node == s.node_id);
                    let u = n.and_then(|n| n.translation_m).unwrap_or_default()[d];
                    let turn = n.and_then(|n| n.rotation_rad).unwrap_or_default()[2];
                    // Bordas perpendiculares à força: u ∓ θz·y ou u ± θz·x.
                    let arm = s.plan_m[1 - d] / 2.0 * turn;
                    StoreyDisplacement {
                        centre_m: u,
                        edges_m: [u - arm, u + arm],
                    }
                })
                .collect();
            match definition.storey_checks(&forces[d], &displacements) {
                Err(e) => return Ok(Run::refused(vec![refusal_issue(&e, &[o.seismic_id])])),
                Ok((checks, found)) => {
                    for i in found {
                        if !irregularities
                            .iter()
                            .any(|x| x.kind == i.kind && x.storey == i.storey)
                        {
                            irregularities.push(i);
                        }
                    }
                    if worst.is_empty() {
                        worst = checks;
                    } else {
                        for (w, c) in worst.iter_mut().zip(checks) {
                            if c.drift_ratio > w.drift_ratio {
                                *w = c;
                            }
                        }
                    }
                }
            }
        }
        directions.push(SeismicDirection {
            direction: *direction,
            mode: picked[d].index,
            period_s: picked[d].period_s,
            effective_mass_ratio: picked[d].effective_mass_ratio[d],
            static_forces: forces[d].clone(),
            storeys: worst,
        });
    }
    let period = picked.iter().map(|m| m.period_s).fold(0.0, f64::max);
    let method = match definition.method_check(o.method, period, Some(!irregularities.is_empty())) {
        Ok(c) => c,
        Err(e) => return Ok(Run::refused(vec![refusal_issue(&e, &[o.seismic_id])])),
    };
    if !method.allowed {
        let kinds: Vec<String> = irregularities
            .iter()
            .map(|i| {
                format!(
                    "{:?} em '{}' ({:.3}, limite {:.3})",
                    i.kind, i.storey, i.value, i.limit
                )
            })
            .collect();
        return refuse(
            "seismic_method_not_allowed",
            format!(
                "Categoria '{}': o método pedido não é admitido, {}. Irregularidades: {}. Métodos admitidos: {:?}.",
                method.category,
                method.reason,
                if kinds.is_empty() {
                    "nenhuma".into()
                } else {
                    kinds.join("; ")
                },
                method.allowed_methods
            ),
        );
    }
    let mut responses = Vec::new();
    if let (true, Some(damping), Some(rule)) = (spectral, &o.damping, o.modal_combination) {
        let mut base = o.base.clone();
        let longest = m
            .report
            .modes
            .iter()
            .map(|m| m.period_s)
            .fold(0.0, f64::max);
        base.dynamic = Some(solver::DynamicSettings {
            damping: damping.clone(),
            histories: Vec::new(),
            spectra: DIRECTIONS
                .iter()
                .map(|(d, name)| solver::SpectrumRequest {
                    id: (*name).into(),
                    spectra: vec![solver::DirectionSpectrum {
                        direction: if *d == PlanDirection::X {
                            solver::Direction::X
                        } else {
                            solver::Direction::Y
                        },
                        points: definition
                            .spectrum
                            .points(definition.reduction(), longest * 1.01),
                    }],
                    modal_combination: rule,
                    directional_combination: solver::DirectionalCombination::Srss,
                    origin: solver::ValueOrigin {
                        source: definition.spectrum.plateau.reference.norm.clone(),
                        justification: format!(
                            "Espectro de projeto declarado em '{}', multiplicado por I/R.",
                            definition.name
                        ),
                    },
                })
                .collect(),
        });
        let t = translate_with_cancel(project, &base, cancel)?;
        if !t.issues.is_empty() {
            return Ok(Run::refused(t.issues));
        }
        let result = solve(&t.input)?;
        let Some(dynamic) = result.dynamic.as_ref().filter(|_| result.solved()) else {
            return Ok(Run::unsolved(&result, "Método espectral"));
        };
        for (d, (direction, _)) in DIRECTIONS.iter().enumerate() {
            let mut r = dynamic.spectra[d].clone();
            let base_force = r.base_force_n[d];
            let shear = forces[d].base_shear_n;
            let scale = (definition.minimum_spectral_ratio.value * shear / base_force).max(1.0);
            if !scale.is_finite() {
                return refuse(
                    "seismic_spectral_base_force",
                    "A força espectral na base é nula.".into(),
                );
            }
            r.base_force_n.iter_mut().for_each(|v| *v *= scale);
            r.modes.iter_mut().for_each(|m| {
                m.base_shear_n *= scale;
                m.modal_coordinate *= scale;
            });
            let e = &mut r.envelope;
            e.displacements
                .iter_mut()
                .chain(&mut e.reactions)
                .chain(e.member_ends.iter_mut().flatten())
                .flatten()
                .for_each(|v| *v *= scale);
            responses.push(SpectralBase {
                direction: *direction,
                base_force_n: r.base_force_n[d],
                static_base_shear_n: shear,
                scale,
                result: r,
            });
        }
    }
    let outcome = SeismicOutcome {
        category: method.category.clone(),
        method,
        declared_mass_kg: declared,
        modal_mass_kg: modal_mass,
        drift_within_limit: directions.iter().all(|d| d.storeys.iter().all(|s| s.drift_within_limit)),
        directions,
        irregularities,
        static_result,
        spectral: responses,
        pending_requirements: definition.pending_requirements(),
        hypotheses: vec![
            "Pavimento rígido no seu plano: os deslocamentos das bordas vêm da rotação do nó do pavimento.".into(),
            "Deslocamentos relativos e regularidade avaliados com as forças estáticas equivalentes, com a pior torção acidental.".into(),
            "Na resposta espectral, a torção acidental dos casos `x-tp`, `x-tn`, `y-tp` e `y-tn` deve ser somada em módulo.".into(),
        ],
        definition: definition.clone(),
    };
    Ok(Run {
        status: "solved".into(),
        issues: Vec::new(),
        items: definition.storeys.len(),
        outcome: Some(DesignOutcome::Seismic(Box::new(outcome))),
        sources: m.sources,
        retained: None,
    })
}
