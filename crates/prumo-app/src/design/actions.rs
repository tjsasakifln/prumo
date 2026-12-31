//! PRU-031 e PRU-033: cada ação cadastrada vira um caso de carga do motor,
//! pelo mesmo caminho de distribuição e conferência da PRU-025.
use super::refusal_issue;
use crate::analysis::{Translation, TranslationIssue, issue, translate_with_cases};
use crate::loads::{
    AreaLoad, LineLoad, LineTarget, PointLoad, PointTarget, ResolvedLoad, SelfWeightOptions,
    Target, WallLoad, WallTarget, new_record, world_to_local,
};
use crate::{AppError, LinearAnalysisOptions, invalid_input};
use prumo_domain::Project;
use prumo_domain::checks::{CheckKind, SectionAxis};
use prumo_domain::design_basis::{
    self, ActionCategory, DesignBasis, LoadDuration, LoadPattern, PlanDirection, SeismicTorsion,
    Variability,
};
use prumo_domain::surfaces::{self, LocalPoint};
use prumo_mechanics::seismic::EquivalentStaticResult;
use prumo_mechanics::wind::{
    StaticMethodCheck, WindDefinition, WindPatch, WindResultant, WindTarget, cross, dot, resultant,
};
use prumo_solver as solver;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;
use uuid::Uuid;

type V3 = [f64; 3];

/// Diferença relativa admitida entre a resultante das pressões e a das
/// cargas entregues ao motor, fixada antes da comparação.
pub const WIND_RESULTANT_TOLERANCE: f64 = 1.0e-6;
/// Maior distância entre o plano da zona e o da superfície que a recebe (m).
const WIND_PLANE_TOLERANCE_M: f64 = 1.0e-3;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ActionSummary {
    pub action_id: Uuid,
    pub name: String,
    pub category: ActionCategory,
    pub variability: Variability,
    pub duration: LoadDuration,
    pub source: String,
    pub responsible: String,
    /// Resultante das cargas entregues ao motor, eixos de engenharia.
    pub force_n: V3,
    pub solver_loads: usize,
    /// Uma por carga de vento da ação.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wind: Vec<WindActionSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seismic: Vec<EquivalentStaticResult>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WindActionSummary {
    pub wind: String,
    pub direction: String,
    pub internal: String,
    /// Hipótese de permeabilidade e de abertura dominante, sempre visível.
    pub permeability: String,
    pub dominant_opening: Option<String>,
    pub method: StaticMethodCheck,
    pub resultant: WindResultant,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WindLevelForce {
    pub node_id: String,
    pub bottom_m: f64,
    pub top_m: f64,
    pub force_n: V3,
    /// Em relação ao nó.
    pub moment_nm: V3,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WindPreviewCase {
    pub direction: String,
    pub azimuth_deg: f64,
    pub internal: String,
    pub permeability: String,
    pub dominant_opening: Option<String>,
    pub patches: Vec<WindPatch>,
    pub resultant: WindResultant,
    pub levels: Vec<WindLevelForce>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WindPreview {
    pub project_revision: u64,
    pub wind_id: Uuid,
    pub name: String,
    /// Domínio do método estático conferido, ou o motivo do bloqueio.
    pub static_method: Option<StaticMethodCheck>,
    pub static_method_issue: Option<String>,
    pub cases: Vec<WindPreviewCase>,
    pub engineering_release: bool,
}

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: V3, k: f64) -> V3 {
    a.map(|v| v * k)
}
fn norm(a: V3) -> f64 {
    dot(a, a).sqrt()
}

/// Forças por pavimento das zonas com destino em níveis.
fn level_forces(
    wind: &WindDefinition,
    patches: &[WindPatch],
    positions: &BTreeMap<String, V3>,
) -> Result<Vec<WindLevelForce>, String> {
    let mut out: Vec<WindLevelForce> = Vec::new();
    for p in patches {
        let Some(WindTarget::Levels { levels }) = wind
            .zones
            .iter()
            .find(|z| z.id == p.zone)
            .map(|z| &z.target)
        else {
            continue;
        };
        let z = p.centroid_m[2];
        let level = levels
            .iter()
            .find(|l| z >= l.bottom_m && z <= l.top_m)
            .ok_or_else(|| {
                format!(
                    "a faixa da zona '{}' na cota {z:.3} m não pertence a nenhum pavimento",
                    p.zone
                )
            })?;
        let at = positions
            .get(&level.node_id)
            .ok_or_else(|| format!("nó {} fora da entrada do motor", level.node_id))?;
        let moment = cross(sub(p.centroid_m, *at), p.force_n);
        match out.iter_mut().find(|f| f.node_id == level.node_id) {
            Some(f) => {
                f.force_n = add(f.force_n, p.force_n);
                f.moment_nm = add(f.moment_nm, moment);
            }
            None => out.push(WindLevelForce {
                node_id: level.node_id.clone(),
                bottom_m: level.bottom_m,
                top_m: level.top_m,
                force_n: p.force_n,
                moment_nm: moment,
            }),
        }
    }
    Ok(out)
}

fn node_positions(project: &Project) -> BTreeMap<String, V3> {
    project
        .model
        .analytical_nodes
        .iter()
        .map(|n| (n.id.to_string(), n.position_m.as_array()))
        .collect()
}

fn opening(wind: &WindDefinition, internal: &str) -> (String, Option<String>) {
    wind.internal
        .iter()
        .find(|i| i.id == internal)
        .map_or_else(Default::default, |i| {
            (
                i.permeability.clone(),
                i.dominant_opening.as_ref().map(|o| {
                    format!(
                        "{} ({:.2} m² na zona '{}')",
                        o.description, o.area_m2, o.zone
                    )
                }),
            )
        })
}

pub(super) fn wind_preview(project: &Project, wind_id: Uuid) -> Result<WindPreview, AppError> {
    let state = design_basis::state(project).map_err(invalid_input)?;
    let record = state
        .winds
        .iter()
        .find(|w| w.id == wind_id)
        .ok_or_else(|| AppError::InvalidInput(format!("Vento {wind_id} inexistente.")))?;
    let wind = &record.spec;
    let positions = node_positions(project);
    let refuse = |r: prumo_mechanics::declared::Refusal| {
        AppError::InvalidInput(format!("{}: {}", r.code, r.message))
    };
    let mut cases = Vec::new();
    for d in &wind.directions {
        for i in &wind.internal {
            let patches = wind.patches(&d.id, &i.id).map_err(refuse)?;
            let (permeability, dominant_opening) = opening(wind, &i.id);
            cases.push(WindPreviewCase {
                direction: d.id.clone(),
                azimuth_deg: d.azimuth_deg,
                internal: i.id.clone(),
                permeability,
                dominant_opening,
                resultant: resultant(&patches),
                levels: level_forces(wind, &patches, &positions).map_err(AppError::InvalidInput)?,
                patches,
            });
        }
    }
    let method = wind.static_method();
    Ok(WindPreview {
        project_revision: project.revision,
        wind_id,
        name: wind.name.clone(),
        static_method_issue: method.as_ref().err().map(|r| r.message.clone()),
        static_method: method.ok(),
        cases,
        engineering_release: false,
    })
}

/// Tradução com um caso por ação e o resumo de cada uma.
pub(super) struct ActionTranslation {
    pub translation: Translation,
    pub actions: Vec<ActionSummary>,
}

struct Builder<'a> {
    project: &'a Project,
    state: &'a DesignBasis,
    options: LinearAnalysisOptions,
    resolved: Vec<ResolvedLoad>,
    nodal: BTreeMap<Uuid, String>,
    issues: Vec<TranslationIssue>,
    /// Barras do motor: início flexível, eixo unitário e comprimento.
    members: BTreeMap<String, (V3, V3, f64)>,
    nodes: BTreeMap<String, V3>,
}

fn local(p: [f64; 2]) -> LocalPoint {
    LocalPoint {
        x_m: p[0],
        y_m: p[1],
    }
}

impl Builder<'_> {
    fn resolve(
        &mut self,
        (id, case, origin): (&str, &str, &str),
        label: String,
        resultant: (V3, V3),
        load: solver::Load,
        target: Target,
        entity: Option<Uuid>,
    ) {
        let transfer = match &target {
            Target::Node(_) => "no",
            Target::Member(_) => "barra",
            Target::Shell(_) => "casca",
        };
        let mut record = new_record(id.into(), case, origin, label, transfer, entity);
        record.declared_force_n = resultant.0;
        record.declared_moment_nm = resultant.1;
        self.resolved.push(ResolvedLoad {
            record,
            loads: vec![(load, target)],
        });
    }

    #[allow(clippy::too_many_lines)]
    fn pattern(&mut self, action: Uuid, name: &str, k: usize, load: &LoadPattern) {
        let case = action.to_string();
        let id = format!("{case}-{k}");
        let origin = name.chars().take(64).collect::<String>();
        let loads = &mut self.options.loads;
        match load {
            LoadPattern::SelfWeight {} => {
                loads.self_weight = Some(SelfWeightOptions {
                    case_id: case,
                    ..Default::default()
                });
            }
            LoadPattern::NodalAction { action_id } => {
                self.nodal.insert(*action_id, case);
            }
            LoadPattern::Area {
                surface_id,
                pressure_pa,
                direction,
                region_m,
            } => {
                loads.area_loads.push(AreaLoad {
                    id,
                    case_id: case,
                    origin,
                    surface_id: *surface_id,
                    pressure_pa: *pressure_pa,
                    direction: *direction,
                    region: region_m
                        .as_ref()
                        .map(|r| r.iter().copied().map(local).collect()),
                });
            }
            LoadPattern::SurfaceLine {
                surface_id,
                start_m,
                end_m,
                start_n_per_m,
                end_n_per_m,
            } => {
                loads.line_loads.push(LineLoad {
                    id,
                    case_id: case,
                    origin,
                    target: LineTarget::Surface {
                        surface_id: *surface_id,
                        start: local(*start_m),
                        end: local(*end_m),
                    },
                    start_n_per_m: *start_n_per_m,
                    end_n_per_m: *end_n_per_m,
                });
            }
            LoadPattern::MemberLine {
                member_id,
                start_m,
                end_m,
                eccentricity_m,
                start_n_per_m,
                end_n_per_m,
            } => {
                loads.line_loads.push(LineLoad {
                    id,
                    case_id: case,
                    origin,
                    target: LineTarget::Member {
                        member_id: *member_id,
                        start_m: *start_m,
                        end_m: *end_m,
                        eccentricity_m: *eccentricity_m,
                    },
                    start_n_per_m: *start_n_per_m,
                    end_n_per_m: *end_n_per_m,
                });
            }
            LoadPattern::SurfacePoint {
                surface_id,
                point_m,
                force_n,
            } => {
                loads.point_loads.push(PointLoad {
                    id,
                    case_id: case,
                    origin,
                    target: PointTarget::Surface {
                        surface_id: *surface_id,
                        point: local(*point_m),
                    },
                    force_n: *force_n,
                });
            }
            LoadPattern::MemberPoint {
                member_id,
                distance_m,
                eccentricity_m,
                force_n,
            } => {
                loads.point_loads.push(PointLoad {
                    id,
                    case_id: case,
                    origin,
                    target: PointTarget::Member {
                        member_id: *member_id,
                        distance_m: *distance_m,
                        eccentricity_m: *eccentricity_m,
                    },
                    force_n: *force_n,
                });
            }
            LoadPattern::WallOnSurface {
                wall_id,
                surface_id,
            } => {
                loads.wall_loads.push(WallLoad {
                    id,
                    case_id: case,
                    wall_id: *wall_id,
                    target: WallTarget::Surface {
                        surface_id: *surface_id,
                    },
                });
            }
            LoadPattern::WallOnMember { wall_id, member_id } => {
                loads.wall_loads.push(WallLoad {
                    id,
                    case_id: case,
                    wall_id: *wall_id,
                    target: WallTarget::Member {
                        member_id: *member_id,
                    },
                });
            }
            LoadPattern::MemberTemperature {
                member_id,
                uniform_k,
                gradient_y_k_per_m,
                gradient_z_k_per_m,
                expansion_per_k,
            } => {
                let member = member_id.to_string();
                self.resolve(
                    (&id, &case, "temperatura"),
                    name.to_owned(),
                    ([0.0; 3], [0.0; 3]),
                    match expansion_per_k {
                        // ε = α·ΔT: κy traciona +z e κz comprime +y.
                        Some(a) => solver::Load::ImposedStrain {
                            member: member.clone(),
                            axial_strain: a * uniform_k,
                            curvature_y_per_m: a * gradient_z_k_per_m,
                            curvature_z_per_m: -a * gradient_y_k_per_m,
                        },
                        None => solver::Load::Thermal {
                            member: member.clone(),
                            uniform_k: *uniform_k,
                            gradient_y_k_per_m: *gradient_y_k_per_m,
                            gradient_z_k_per_m: *gradient_z_k_per_m,
                        },
                    },
                    Target::Member(member),
                    Some(*member_id),
                );
            }
            LoadPattern::MemberStrain {
                member_id,
                axial_strain,
                curvature_y_per_m,
                curvature_z_per_m,
            } => {
                let member = member_id.to_string();
                self.resolve(
                    (&id, &case, "deformacao_imposta"),
                    name.to_owned(),
                    ([0.0; 3], [0.0; 3]),
                    solver::Load::ImposedStrain {
                        member: member.clone(),
                        axial_strain: *axial_strain,
                        curvature_y_per_m: *curvature_y_per_m,
                        curvature_z_per_m: *curvature_z_per_m,
                    },
                    Target::Member(member),
                    Some(*member_id),
                );
            }
            LoadPattern::Settlement {
                support_id,
                dof,
                value,
            } => {
                let node = prumo_domain::mechanics::state(self.project)
                    .ok()
                    .and_then(|s| s.supports.into_iter().find(|s| s.id == *support_id))
                    .map(|s| s.spec.node_id.to_string());
                let Some(node) = node else { return };
                self.resolve(
                    (&id, &case, "recalque"),
                    name.to_owned(),
                    ([0.0; 3], [0.0; 3]),
                    solver::Load::SupportDisplacement {
                        node: node.clone(),
                        dof: dof.index(),
                        value: *value,
                    },
                    Target::Node(node),
                    Some(*support_id),
                );
            }
            LoadPattern::Fire { check_id } => self.fire(action, (&id, &case), name, *check_id),
            // Resolvidos à parte, com o resumo da ação.
            LoadPattern::Wind { .. } | LoadPattern::SeismicStatic { .. } => {}
        }
    }

    /// Temperaturas da verificação de incêndio em cada barra exposta.
    fn fire(&mut self, action: Uuid, (id, case): (&str, &str), name: &str, check: Uuid) {
        let Some(CheckKind::Fire(fire)) = self
            .state
            .checks
            .iter()
            .find(|c| c.id == check)
            .map(|c| &c.spec.kind)
        else {
            return;
        };
        let profile = match super::checks::fire_profile(fire) {
            Ok(p) => p,
            Err(e) => {
                self.issues.push(refusal_issue(&e, &[action, check]));
                return;
            }
        };
        // ε = α·ΔT: κy traciona +z e κz comprime +y.
        let expansion = fire.thermal_expansion_per_k.value;
        let bend = expansion * profile.gradient_k_per_m;
        let (y, z) = match fire.axis {
            SectionAxis::Y => (0.0, -bend),
            SectionAxis::Z => (bend, 0.0),
        };
        for m in &fire.member_ids {
            let member = m.to_string();
            self.resolve(
                (&format!("{id}-{member}"), case, "incendio"),
                name.to_owned(),
                ([0.0; 3], [0.0; 3]),
                solver::Load::ImposedStrain {
                    member: member.clone(),
                    axial_strain: expansion * profile.uniform_k,
                    curvature_y_per_m: y,
                    curvature_z_per_m: z,
                },
                Target::Member(member),
                Some(*m),
            );
        }
    }

    /// `keys`: identificador, caso e origem da carga.
    fn nodal_force(
        &mut self,
        keys: (&str, &str, &str),
        label: String,
        node: &str,
        force: V3,
        moment: V3,
    ) -> Result<(), String> {
        let at = *self
            .nodes
            .get(node)
            .ok_or_else(|| format!("nó {node} fora da entrada do motor"))?;
        self.resolve(
            keys,
            label,
            (force, add(cross(at, force), moment)),
            solver::Load::Nodal {
                node: node.into(),
                force_n: force,
                moment_nm: moment,
            },
            Target::Node(node.into()),
            Uuid::parse_str(node).ok(),
        );
        Ok(())
    }

    /// Faixas de pressão levadas ao destino declarado de cada zona.
    fn wind(
        &mut self,
        action: Uuid,
        k: usize,
        wind: &WindDefinition,
        direction: &str,
        internal: &str,
    ) -> Result<WindActionSummary, TranslationIssue> {
        let ids = [action];
        let bad = |code: &str, m: String| issue(code, format!("Vento '{}': {m}.", wind.name), &ids);
        let method = wind.static_method().map_err(|r| refusal_issue(&r, &ids))?;
        let patches = wind
            .patches(direction, internal)
            .map_err(|r| refusal_issue(&r, &ids))?;
        let case = action.to_string();
        let origin = format!("vento {direction}")
            .chars()
            .take(64)
            .collect::<String>();
        for (i, p) in patches.iter().enumerate() {
            let id = format!("{case}-{k}-{i}");
            let Some(zone) = wind.zones.iter().find(|z| z.id == p.zone) else {
                continue;
            };
            if p.net_pressure_pa == 0.0 {
                continue;
            }
            match &zone.target {
                WindTarget::Levels { .. } => {}
                WindTarget::Surface { surface_id } => {
                    let surface = Uuid::parse_str(surface_id).unwrap_or_default();
                    let frame = self
                        .project
                        .objects
                        .iter()
                        .find(|o| o.id == surface)
                        .and_then(|o| surfaces::metadata(o).ok().flatten())
                        .map(|r| r.surface.frame)
                        .ok_or_else(|| {
                            bad(
                                "wind_target_not_surface",
                                format!("o destino da zona '{}' não é uma superfície", zone.id),
                            )
                        })?;
                    let mut region = Vec::new();
                    for v in &p.polygon_m {
                        let (q, distance) = world_to_local(&frame, *v);
                        if distance.abs() > WIND_PLANE_TOLERANCE_M {
                            return Err(bad(
                                "wind_zone_off_surface",
                                format!(
                                    "a zona '{}' está a {:.4} m do plano da superfície que a recebe",
                                    zone.id,
                                    distance.abs()
                                ),
                            ));
                        }
                        region.push(local(q));
                    }
                    self.options.loads.area_loads.push(AreaLoad {
                        id,
                        case_id: case.clone(),
                        origin: origin.clone(),
                        surface_id: surface,
                        pressure_pa: p.net_pressure_pa,
                        direction: scale(p.outward_normal, -1.0),
                        region: Some(region),
                    });
                }
                WindTarget::Member { member_id } => {
                    let &(start, axis, length) = self.members.get(member_id).ok_or_else(|| {
                        bad(
                            "wind_target_unknown",
                            format!("a barra da zona '{}' não está na entrada do motor", zone.id),
                        )
                    })?;
                    let along = |v: &V3| dot(sub(*v, start), axis);
                    let (low, high) = p
                        .polygon_m
                        .iter()
                        .map(along)
                        .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), t| {
                            (a.min(t), b.max(t))
                        });
                    let slack = 1.0e-6 * length.max(1.0);
                    if high - low <= slack || low < -slack || high > length + slack {
                        return Err(bad(
                            "wind_zone_beyond_member",
                            format!(
                                "a zona '{}' ocupa de {low:.3} a {high:.3} m da barra, que tem {length:.3} m; ajuste a zona ou use pavimentos",
                                zone.id
                            ),
                        ));
                    }
                    let middle = add(start, scale(axis, (low + high) / 2.0));
                    let eccentricity = sub(p.centroid_m, middle);
                    let size = p
                        .polygon_m
                        .iter()
                        .map(|v| norm(sub(*v, p.centroid_m)))
                        .fold(0.0, f64::max);
                    if norm(eccentricity) > 2.0 * size.max(high - low) {
                        return Err(bad(
                            "wind_zone_far_from_member",
                            format!(
                                "a zona '{}' está a {:.2} m da barra que a recebe; confira a posição",
                                zone.id,
                                norm(eccentricity)
                            ),
                        ));
                    }
                    let q = scale(p.force_n, 1.0 / (high - low));
                    self.options.loads.line_loads.push(LineLoad {
                        id,
                        case_id: case.clone(),
                        origin: origin.clone(),
                        target: LineTarget::Member {
                            member_id: Uuid::parse_str(member_id).unwrap_or_default(),
                            start_m: low.max(0.0),
                            end_m: high.min(length),
                            eccentricity_m: eccentricity,
                        },
                        start_n_per_m: q,
                        end_n_per_m: q,
                    });
                }
            }
        }
        let levels =
            level_forces(wind, &patches, &self.nodes).map_err(|m| bad("wind_level_missing", m))?;
        for (i, l) in levels.iter().enumerate() {
            self.nodal_force(
                (&format!("{case}-{k}-n{i}"), &case, "vento"),
                origin.clone(),
                &l.node_id,
                l.force_n,
                l.moment_nm,
            )
            .map_err(|m| bad("wind_level_missing", m))?;
        }
        let (permeability, dominant_opening) = opening(wind, internal);
        Ok(WindActionSummary {
            wind: wind.name.clone(),
            direction: direction.into(),
            internal: internal.into(),
            permeability,
            dominant_opening,
            method,
            resultant: resultant(&patches),
        })
    }
}

pub(super) fn translate_actions(
    project: &Project,
    base: &LinearAnalysisOptions,
    cancel: &AtomicBool,
) -> Result<ActionTranslation, AppError> {
    let state = design_basis::state(project).map_err(invalid_input)?;
    let blocked: Vec<TranslationIssue> = design_basis::review(project)
        .map_err(invalid_input)?
        .into_iter()
        .map(|i| issue(&i.code, i.message, &i.entity_ids))
        .collect();
    // Geometria do motor antes das cargas: eixos flexíveis das barras.
    let empty = BTreeMap::new();
    let mut translation = translate_with_cases(project, base, Vec::new(), Some(&empty), cancel)?;
    if !blocked.is_empty() || !translation.issues.is_empty() {
        translation.issues.extend(blocked);
        return Ok(ActionTranslation {
            translation,
            actions: Vec::new(),
        });
    }
    let nodes: BTreeMap<String, V3> = translation
        .input
        .nodes
        .iter()
        .map(|n| (n.id.clone(), n.position_m))
        .collect();
    let members = translation
        .input
        .members
        .iter()
        .filter_map(|m| {
            let a = add(*nodes.get(&m.start_node)?, m.offsets_m[0]);
            let b = add(*nodes.get(&m.end_node)?, m.offsets_m[1]);
            let l = norm(sub(b, a));
            Some((m.id.clone(), (a, scale(sub(b, a), 1.0 / l), l)))
        })
        .collect();
    let mut builder = Builder {
        project,
        state: &state,
        options: base.clone(),
        resolved: Vec::new(),
        nodal: BTreeMap::new(),
        issues: Vec::new(),
        members,
        nodes,
    };
    let mut actions = Vec::new();
    for a in &state.actions {
        let mut summary = ActionSummary {
            action_id: a.id,
            name: a.spec.name.clone(),
            category: a.spec.category,
            variability: a.spec.variability,
            duration: a.spec.duration,
            source: a.spec.origin.source.clone(),
            responsible: match &a.spec.status {
                design_basis::ActionStatus::Confirmed { responsible } => responsible.clone(),
                design_basis::ActionStatus::Suggested {} => String::new(),
            },
            force_n: [0.0; 3],
            solver_loads: 0,
            wind: Vec::new(),
            seismic: Vec::new(),
        };
        for (k, load) in a.spec.loads.iter().enumerate() {
            match load {
                LoadPattern::Wind {
                    wind_id,
                    direction,
                    internal,
                } => {
                    let Some(w) = builder.state.winds.iter().find(|w| w.id == *wind_id) else {
                        continue;
                    };
                    match builder.wind(a.id, k, &w.spec, direction, internal) {
                        Ok(s) => summary.wind.push(s),
                        Err(i) => builder.issues.push(i),
                    }
                }
                LoadPattern::SeismicStatic {
                    seismic_id,
                    direction,
                    positive,
                    torsion,
                    period_s,
                    ..
                } => {
                    let Some(s) = builder.state.seismics.iter().find(|s| s.id == *seismic_id)
                    else {
                        continue;
                    };
                    match s.spec.equivalent_static(*period_s) {
                        Err(r) => builder.issues.push(refusal_issue(&r, &[a.id])),
                        Ok(r) => {
                            for (i, f) in r.storeys.iter().enumerate() {
                                let (force, moment) =
                                    seismic_storey(f, *direction, *positive, *torsion);
                                let case = a.id.to_string();
                                if let Err(m) = builder.nodal_force(
                                    (&format!("{case}-{k}-{i}"), &case, "sismo"),
                                    f.storey.clone(),
                                    &f.node_id,
                                    force,
                                    moment,
                                ) {
                                    builder
                                        .issues
                                        .push(issue("seismic_storey_node", m, &[a.id]));
                                }
                            }
                            summary.seismic.push(r);
                        }
                    }
                }
                _ => builder.pattern(a.id, &a.spec.name, k, load),
            }
        }
        actions.push(summary);
    }
    if !builder.issues.is_empty() {
        translation.issues = builder.issues;
        return Ok(ActionTranslation {
            translation,
            actions: Vec::new(),
        });
    }
    let Builder {
        options,
        resolved,
        nodal,
        ..
    } = builder;
    let mut translation = translate_with_cases(project, &options, resolved, Some(&nodal), cancel)?;
    if translation.issues.is_empty() {
        check_resultants(&translation, &mut actions)
            .into_iter()
            .for_each(|i| translation.issues.push(i));
    }
    Ok(ActionTranslation {
        translation,
        actions,
    })
}

/// Força e binário de um pavimento para uma direção, sentido e torção.
pub(super) fn seismic_storey(
    f: &prumo_mechanics::seismic::StoreyForce,
    direction: PlanDirection,
    positive: bool,
    torsion: SeismicTorsion,
) -> (V3, V3) {
    let axis = usize::from(direction == PlanDirection::Y);
    let mut force = [0.0; 3];
    force[axis] = if positive { f.force_n } else { -f.force_n };
    let turn = match torsion {
        SeismicTorsion::None => 0.0,
        SeismicTorsion::Positive => 1.0,
        SeismicTorsion::Negative => -1.0,
    };
    (force, [0.0, 0.0, turn * f.torsion_nm[axis]])
}

/// Resultante de cada ação no motor; no vento, contra a soma das pressões.
fn check_resultants(
    translation: &Translation,
    actions: &mut [ActionSummary],
) -> Vec<TranslationIssue> {
    let mut issues = Vec::new();
    let Some(plan) = &translation.loads else {
        return issues;
    };
    let reference: V3 = solver::load_flow::moment_reference(&translation.input).into();
    for a in actions {
        let case = a.action_id.to_string();
        let (mut force, mut moment, mut size) = ([0.0; 3], [0.0; 3], 0.0);
        for item in plan.items.iter().filter(|i| i.case_id == case) {
            force = add(force, item.force);
            moment = add(moment, item.moment);
            size += norm(item.force);
            a.solver_loads += 1;
        }
        a.force_n = force;
        if a.solver_loads == 0 {
            issues.push(issue(
                "action_without_effect",
                format!("A ação '{}' não gerou nenhuma carga no motor.", a.name),
                &[a.action_id],
            ));
        }
        if a.wind.is_empty() {
            continue;
        }
        // Outras cargas da mesma ação somariam à parte do vento: não aceito.
        let total = a.wind.iter().fold(([0.0; 3], [0.0; 3]), |t, w| {
            (
                add(t.0, w.resultant.force_n),
                add(t.1, w.resultant.moment_nm),
            )
        });
        let expected = sub(total.1, cross(reference, total.0));
        let span = translation
            .input
            .nodes
            .iter()
            .map(|n| norm(sub(n.position_m, reference)))
            .fold(1.0, f64::max);
        // O deslocamento declarado da regra tributária não é erro.
        let shift = plan
            .records
            .iter()
            .filter(|r| r.case_id == case)
            .fold([0.0; 3], |s, r| add(s, r.moment_shift_nm));
        let error = (norm(sub(force, total.0)) / size.max(f64::MIN_POSITIVE))
            .max(norm(sub(moment, add(expected, shift))) / (size.max(f64::MIN_POSITIVE) * span));
        if error > WIND_RESULTANT_TOLERANCE {
            issues.push(issue("wind_resultant_mismatch", format!("A ação '{}' não fecha com as pressões do vento (erro relativo {error:.2e}). Use uma ação só para o vento.", a.name), &[a.action_id]));
        }
    }
    issues
}
