//! PRU-030 to PRU-035: design basis kept with the project — declared actions,
//! simultaneity, combination rules, time dependent laws, construction stages,
//! wind and seismic definitions.
//!
//! Everything is data with origin. Editing validates structure and references;
//! [`review`] says what still blocks an analysis (suggested value, action
//! without loads, missing category, self weight counted twice). The numerical
//! work belongs to `prumo-mechanics` and to the analysis service.
use crate::checks::{CheckInput, CheckKind, ConcreteInput, Scope};
use crate::mechanics::Dof;
use crate::model::record_identity;
use crate::{DomainError, Project, validate_name};
pub use prumo_mechanics::combinations::{
    ActionCategory, CombinationRule, CombinedAction, LoadDuration, Simultaneity, SimultaneityGroup,
    Variability,
};
use prumo_mechanics::declared::{ValueOrigin, text};
pub use prumo_mechanics::seismic::SeismicDefinition;
use prumo_mechanics::time_dependent::TimeDependentLaw;
pub use prumo_mechanics::wind::WindDefinition;
use prumo_mechanics::wind::{TechnicalReview, WindTarget};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub const DESIGN_BASIS_KEY: &str = "prumo.design-basis.v1";
/// One load case per action in the engine.
pub const MAX_ACTIONS: usize = 60;
pub const MAX_LOADS_PER_ACTION: usize = 500;
pub const MAX_RECORDS: usize = 200;
/// Largest force, pressure or moment accepted in one load (SI).
pub const MAX_LOAD_SI: f64 = 1.0e12;

fn invalid(message: impl Into<String>) -> DomainError {
    DomainError::InvalidModel(message.into())
}

/// Whether the value of an action was confirmed by someone.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ActionStatus {
    /// Proposed by a catalogue, a template or an assistant: blocks analysis.
    Suggested {},
    Confirmed {
        responsible: String,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SeismicTorsion {
    None,
    Positive,
    Negative,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanDirection {
    X,
    Y,
}

/// Loads of an action. Units are in the field names; forces and directions
/// use the engineering axes and surface points the local axes of the surface.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum LoadPattern {
    /// Members and surfaces with density, gravity along −Z.
    SelfWeight {},
    /// A nodal action already drawn in the model.
    NodalAction {
        action_id: Uuid,
    },
    Area {
        surface_id: Uuid,
        pressure_pa: f64,
        direction: [f64; 3],
        #[serde(default, skip_serializing_if = "Option::is_none")]
        region_m: Option<Vec<[f64; 2]>>,
    },
    SurfaceLine {
        surface_id: Uuid,
        start_m: [f64; 2],
        end_m: [f64; 2],
        start_n_per_m: [f64; 3],
        end_n_per_m: [f64; 3],
    },
    SurfacePoint {
        surface_id: Uuid,
        point_m: [f64; 2],
        force_n: [f64; 3],
    },
    MemberLine {
        member_id: Uuid,
        start_m: f64,
        end_m: f64,
        #[serde(default)]
        eccentricity_m: [f64; 3],
        start_n_per_m: [f64; 3],
        end_n_per_m: [f64; 3],
    },
    MemberPoint {
        member_id: Uuid,
        distance_m: f64,
        #[serde(default)]
        eccentricity_m: [f64; 3],
        force_n: [f64; 3],
    },
    WallOnSurface {
        wall_id: Uuid,
        surface_id: Uuid,
    },
    WallOnMember {
        wall_id: Uuid,
        member_id: Uuid,
    },
    MemberTemperature {
        member_id: Uuid,
        uniform_k: f64,
        gradient_y_k_per_m: f64,
        gradient_z_k_per_m: f64,
        /// Strain per kelvin, covered by the origin of the action. Without it
        /// the engine refuses the load.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expansion_per_k: Option<f64>,
    },
    /// Imposed shrinkage or other strain without a time law.
    MemberStrain {
        member_id: Uuid,
        axial_strain: f64,
        curvature_y_per_m: f64,
        curvature_z_per_m: f64,
    },
    /// Settlement of a support, in the axes of the support (m or rad).
    Settlement {
        support_id: Uuid,
        dof: Dof,
        value: f64,
    },
    Wind {
        wind_id: Uuid,
        direction: String,
        internal: String,
    },
    /// Temperatures computed by a fire check, at its required time.
    Fire {
        check_id: Uuid,
    },
    /// Equivalent static forces with the period computed on the model.
    SeismicStatic {
        seismic_id: Uuid,
        direction: PlanDirection,
        positive: bool,
        torsion: SeismicTorsion,
        period_s: f64,
        period_origin: ValueOrigin,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ActionInput {
    pub name: String,
    pub category: ActionCategory,
    pub variability: Variability,
    pub duration: LoadDuration,
    pub origin: ValueOrigin,
    pub status: ActionStatus,
    pub loads: Vec<LoadPattern>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GroupInput {
    pub name: String,
    pub kind: Simultaneity,
    pub action_ids: Vec<Uuid>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlannedMember {
    pub member_id: Uuid,
    pub age_days: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub law_id: Option<Uuid>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlannedAction {
    pub action_id: Uuid,
    /// Added to the factor already acting; negative removes.
    pub factor: f64,
    /// Only the loads on members activated in this stage (self weight).
    #[serde(default)]
    pub activated_only: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlannedStage {
    pub name: String,
    pub time_days: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub activate_members: Vec<PlannedMember>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove_members: Vec<Uuid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub activate_supports: Vec<Uuid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove_supports: Vec<Uuid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<PlannedAction>,
    pub steps_after: u32,
}

/// Stages in the order of execution: the order is part of the snapshot.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StagePlanInput {
    pub name: String,
    pub justification: String,
    pub stages: Vec<PlannedStage>,
    pub end_time_days: f64,
    pub step_grading: f64,
}

/// What the project must contain before an analysis is complete.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ActionScope {
    pub required: Vec<ActionCategory>,
    /// Allows automatic self weight together with manual self weight, saying
    /// what the manual part covers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manual_self_weight: Option<TechnicalReview>,
}

macro_rules! records {
    ($($name:ident($input:ty)),+ $(,)?) => {$(
        #[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
        #[serde(deny_unknown_fields)]
        pub struct $name {
            pub id: Uuid,
            pub spec: $input,
        }
    )+};
}
records!(
    DeclaredAction(ActionInput),
    ActionGroup(GroupInput),
    RuleRecord(CombinationRule),
    LawRecord(TimeDependentLaw),
    StagePlan(StagePlanInput),
    WindRecord(WindDefinition),
    SeismicRecord(SeismicDefinition),
    ConcreteRecord(ConcreteInput),
    CheckRecord(CheckInput),
);

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DesignBasis {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<DeclaredAction>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<ActionGroup>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<RuleRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub laws: Vec<LawRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stage_plans: Vec<StagePlan>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub winds: Vec<WindRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seismics: Vec<SeismicRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub concretes: Vec<ConcreteRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<CheckRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<ActionScope>,
}

/// The records travel as JSON and are decoded here, with the same strict types
/// for every caller.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum DesignBasisEdit {
    PutAction { id: Uuid, action: Value },
    PutGroup { id: Uuid, group: Value },
    PutRule { id: Uuid, rule: Value },
    PutLaw { id: Uuid, law: Value },
    PutStagePlan { id: Uuid, plan: Value },
    PutWind { id: Uuid, wind: Value },
    PutSeismic { id: Uuid, seismic: Value },
    PutConcrete { id: Uuid, concrete: Value },
    PutCheck { id: Uuid, check: Value },
    SetScope { scope: Value },
    Remove { id: Uuid },
}

pub fn state(project: &Project) -> Result<DesignBasis, DomainError> {
    project.extensions.get(DESIGN_BASIS_KEY).map_or_else(
        || Ok(DesignBasis::default()),
        |value| serde_json::from_value(value.clone()).map_err(|e| invalid(e.to_string())),
    )
}

fn store(project: &mut Project, state: &DesignBasis) -> Result<(), DomainError> {
    if *state == DesignBasis::default() {
        project.extensions.remove(DESIGN_BASIS_KEY);
    } else {
        let value = serde_json::to_value(state).map_err(|e| invalid(e.to_string()))?;
        project.extensions.insert(DESIGN_BASIS_KEY.into(), value);
    }
    Ok(())
}

impl DesignBasis {
    fn values(&self) -> Result<Vec<(Uuid, Value)>, DomainError> {
        let mut out = Vec::new();
        macro_rules! all {
            ($($field:ident),+) => {$(
                for x in &self.$field {
                    out.push((x.id, serde_json::to_value(x).map_err(|e| invalid(e.to_string()))?));
                }
            )+};
        }
        all!(
            actions,
            groups,
            rules,
            laws,
            stage_plans,
            winds,
            seismics,
            concretes,
            checks
        );
        Ok(out)
    }
    pub fn action(&self, id: Uuid) -> Option<&DeclaredAction> {
        self.actions.iter().find(|a| a.id == id)
    }
    /// Actions and groups in the terms of the combination generator.
    pub fn combined(&self) -> (Vec<CombinedAction>, Vec<SimultaneityGroup>) {
        (
            self.actions
                .iter()
                .map(|a| CombinedAction {
                    id: a.id.to_string(),
                    name: a.spec.name.clone(),
                    category: a.spec.category,
                    variability: a.spec.variability,
                    duration: a.spec.duration,
                })
                .collect(),
            self.groups
                .iter()
                .map(|g| SimultaneityGroup {
                    id: g.spec.name.clone(),
                    kind: g.spec.kind,
                    actions: g.spec.action_ids.iter().map(Uuid::to_string).collect(),
                })
                .collect(),
        )
    }
}

pub fn register_ids(project: &Project, ids: &mut BTreeSet<Uuid>) -> Result<(), DomainError> {
    for (id, _) in state(project)?.values()? {
        crate::insert_id(ids, id)?;
    }
    Ok(())
}

/// Sources of the dependency graph: every record, and the scope under the
/// identity of the project.
pub fn active_values(project: &Project) -> Result<BTreeMap<Uuid, Value>, DomainError> {
    Ok(state(project)?.values()?.into_iter().collect())
}

pub fn scope_value(project: &Project) -> Result<Value, DomainError> {
    let state = state(project)?;
    // The order of the lists is part of what was declared.
    let order: Vec<Uuid> = state.values()?.into_iter().map(|(id, _)| id).collect();
    serde_json::to_value((&state.scope, order)).map_err(|e| invalid(e.to_string()))
}

struct Known {
    members: BTreeSet<Uuid>,
    supports: BTreeSet<Uuid>,
    nodes: BTreeSet<Uuid>,
    objects: BTreeSet<Uuid>,
    /// Objetos com registro de superfície (PRU-046).
    surfaces: BTreeSet<Uuid>,
    nodal: BTreeSet<Uuid>,
}

impl Known {
    fn new(project: &Project) -> Result<Self, DomainError> {
        Ok(Self {
            members: project
                .model
                .analytical_members
                .iter()
                .map(|m| m.id)
                .collect(),
            supports: crate::mechanics::state(project)?
                .supports
                .iter()
                .map(|s| s.id)
                .collect(),
            nodes: project
                .model
                .analytical_nodes
                .iter()
                .map(|n| n.id)
                .collect(),
            objects: project.objects.iter().map(|o| o.id).collect(),
            surfaces: project
                .objects
                .iter()
                .filter(|o| matches!(crate::surfaces::metadata(o), Ok(Some(_))))
                .map(|o| o.id)
                .collect(),
            nodal: project.model.actions.iter().map(|a| a.id).collect(),
        })
    }
}

fn exists(set: &BTreeSet<Uuid>, id: Uuid, what: &str) -> Result<(), String> {
    if set.contains(&id) {
        Ok(())
    } else {
        Err(format!("{what} {id} inexistente"))
    }
}

fn finite(values: &[f64]) -> Result<(), String> {
    if values
        .iter()
        .all(|v| v.is_finite() && v.abs() <= MAX_LOAD_SI)
    {
        Ok(())
    } else {
        Err("valor não finito ou fora do limite".into())
    }
}

fn pattern_error(load: &LoadPattern, state: &DesignBasis, known: &Known) -> Result<(), String> {
    use LoadPattern::*;
    match load {
        SelfWeight {} => Ok(()),
        NodalAction { action_id } => exists(&known.nodal, *action_id, "ação nodal"),
        Area {
            surface_id,
            pressure_pa,
            direction,
            region_m,
        } => {
            exists(&known.objects, *surface_id, "superfície")?;
            finite(&[*pressure_pa])?;
            finite(direction)?;
            finite(
                region_m
                    .iter()
                    .flatten()
                    .flatten()
                    .copied()
                    .collect::<Vec<_>>()
                    .as_slice(),
            )
        }
        SurfaceLine {
            surface_id,
            start_m,
            end_m,
            start_n_per_m,
            end_n_per_m,
        } => {
            exists(&known.objects, *surface_id, "superfície")?;
            finite(&[*start_m, *end_m].concat())?;
            finite(&[*start_n_per_m, *end_n_per_m].concat())
        }
        SurfacePoint {
            surface_id,
            point_m,
            force_n,
        } => {
            exists(&known.objects, *surface_id, "superfície")?;
            finite(point_m)?;
            finite(force_n)
        }
        MemberLine {
            member_id,
            start_m,
            end_m,
            eccentricity_m,
            start_n_per_m,
            end_n_per_m,
        } => {
            exists(&known.members, *member_id, "barra")?;
            finite(&[*start_m, *end_m])?;
            finite(&[*eccentricity_m, *start_n_per_m, *end_n_per_m].concat())
        }
        MemberPoint {
            member_id,
            distance_m,
            eccentricity_m,
            force_n,
        } => {
            exists(&known.members, *member_id, "barra")?;
            finite(&[*distance_m])?;
            finite(&[*eccentricity_m, *force_n].concat())
        }
        WallOnSurface {
            wall_id,
            surface_id,
        } => {
            exists(&known.objects, *wall_id, "parede")?;
            exists(&known.objects, *surface_id, "superfície")
        }
        WallOnMember { wall_id, member_id } => {
            exists(&known.objects, *wall_id, "parede")?;
            exists(&known.members, *member_id, "barra")
        }
        MemberTemperature {
            member_id,
            uniform_k,
            gradient_y_k_per_m,
            gradient_z_k_per_m,
            expansion_per_k,
        } => {
            exists(&known.members, *member_id, "barra")?;
            if expansion_per_k.is_some_and(|a| !(0.0..=1.0e-3).contains(&a)) {
                return Err("dilatação térmica de 0 a 0,001 por kelvin".into());
            }
            finite(&[*uniform_k, *gradient_y_k_per_m, *gradient_z_k_per_m])
        }
        MemberStrain {
            member_id,
            axial_strain,
            curvature_y_per_m,
            curvature_z_per_m,
        } => {
            exists(&known.members, *member_id, "barra")?;
            finite(&[*axial_strain, *curvature_y_per_m, *curvature_z_per_m])
        }
        Settlement {
            support_id, value, ..
        } => {
            exists(&known.supports, *support_id, "apoio")?;
            finite(&[*value])
        }
        Wind {
            wind_id,
            direction,
            internal,
        } => {
            let w = state
                .winds
                .iter()
                .find(|w| w.id == *wind_id)
                .ok_or(format!("vento {wind_id} inexistente"))?;
            if !w.spec.directions.iter().any(|d| d.id == *direction)
                || !w.spec.internal.iter().any(|i| i.id == *internal)
            {
                return Err(format!(
                    "o vento '{}' não tem a direção '{direction}' ou a pressão interna '{internal}'",
                    w.spec.name
                ));
            }
            Ok(())
        }
        Fire { check_id } => match state.checks.iter().find(|c| c.id == *check_id) {
            Some(c) if matches!(c.spec.kind, CheckKind::Fire(_)) => Ok(()),
            _ => Err(format!("verificação de incêndio {check_id} inexistente")),
        },
        SeismicStatic {
            seismic_id,
            period_s,
            period_origin,
            ..
        } => {
            if !state.seismics.iter().any(|s| s.id == *seismic_id) {
                return Err(format!("sismo {seismic_id} inexistente"));
            }
            if !period_s.is_finite() || *period_s <= 0.0 || !period_origin.stated() {
                return Err("período fundamental positivo, com fonte e justificativa".into());
            }
            Ok(())
        }
    }
}

/// Category, variability and loads that contradict each other.
fn compatibility(a: &ActionInput) -> Result<(), String> {
    use ActionCategory as C;
    use LoadPattern as P;
    let permanent = matches!(
        a.category,
        C::SelfWeight | C::PermanentFinish | C::PermanentEquipment
    );
    let expected = match a.category {
        _ if permanent => Some(Variability::Permanent),
        C::Occupancy | C::Storage | C::VariableEquipment | C::Wind | C::Erection => {
            Some(Variability::Variable)
        }
        C::Seismic | C::Exceptional => Some(Variability::Exceptional),
        _ => None,
    };
    if expected.is_some_and(|v| v != a.variability) {
        return Err(format!(
            "a categoria {:?} não é compatível com ação {:?}",
            a.category, a.variability
        ));
    }
    if (a.variability == Variability::Permanent) != (a.duration == LoadDuration::Permanent) {
        return Err("duração permanente existe só, e sempre, em ação permanente".into());
    }
    for load in &a.loads {
        let ok = match load {
            P::SelfWeight {} => a.category == C::SelfWeight,
            P::Wind { .. } => a.category == C::Wind,
            P::SeismicStatic { .. } => a.category == C::Seismic,
            P::Fire { .. } => a.category == C::Exceptional,
            P::MemberTemperature { .. } => a.category == C::Temperature,
            P::MemberStrain { .. } => matches!(a.category, C::Shrinkage | C::Temperature),
            P::Settlement { .. } => a.category == C::Settlement,
            P::WallOnMember { .. } | P::WallOnSurface { .. } => {
                matches!(a.category, C::Partition | C::SelfWeight)
            }
            _ => !matches!(a.category, C::Temperature | C::Shrinkage | C::Settlement),
        };
        if !ok {
            return Err(format!(
                "carga incompatível com a categoria {:?}",
                a.category
            ));
        }
    }
    Ok(())
}

pub fn validate_project(project: &Project) -> Result<(), DomainError> {
    if !project.extensions.contains_key(DESIGN_BASIS_KEY) {
        return Ok(());
    }
    let state = state(project)?;
    let known = Known::new(project)?;
    if state.actions.len() > MAX_ACTIONS
        || [
            state.groups.len(),
            state.rules.len(),
            state.laws.len(),
            state.stage_plans.len(),
            state.winds.len(),
            state.seismics.len(),
            state.concretes.len(),
            state.checks.len(),
        ]
        .into_iter()
        .any(|n| n > MAX_RECORDS)
    {
        return Err(DomainError::ModelLimit);
    }
    let mut names = BTreeSet::new();
    for a in &state.actions {
        let at = |m: String| invalid(format!("Ação '{}': {m}.", a.spec.name));
        validate_name(&a.spec.name)?;
        if !names.insert(a.spec.name.as_str()) {
            return Err(at("já existe outra ação com este nome".into()));
        }
        if !a.spec.origin.stated() {
            return Err(at("informe a fonte e a justificativa do valor".into()));
        }
        if let ActionStatus::Confirmed { responsible } = &a.spec.status
            && !text(responsible, 200)
        {
            return Err(at(
                "a confirmação exige a identificação do responsável".into()
            ));
        }
        if a.spec.loads.len() > MAX_LOADS_PER_ACTION {
            return Err(DomainError::ModelLimit);
        }
        for l in &a.spec.loads {
            pattern_error(l, &state, &known).map_err(at)?;
        }
        compatibility(&a.spec).map_err(at)?;
    }
    let (actions, groups) = state.combined();
    for g in &state.groups {
        validate_name(&g.spec.name)?;
    }
    if let Some(e) = prumo_mechanics::combinations::group_errors(&actions, &groups) {
        return Err(invalid(e.message));
    }
    let mut names = BTreeSet::new();
    for r in &state.rules {
        if let Some(e) = r.spec.error() {
            return Err(invalid(format!("Regra '{}': {e}.", r.spec.name)));
        }
        if !names.insert(r.spec.name.as_str()) {
            return Err(invalid(format!("Regra '{}' repetida.", r.spec.name)));
        }
    }
    for l in &state.laws {
        if let Some(e) = l.spec.error() {
            return Err(invalid(format!("Lei '{}': {e}.", l.spec.id)));
        }
    }
    let uuid = |s: &str, set: &BTreeSet<Uuid>, what: &str| {
        Uuid::parse_str(s)
            .map_err(|_| format!("{what} '{s}' não é uma identidade"))
            .and_then(|id| exists(set, id, what))
    };
    for w in &state.winds {
        if let Some(e) = w.spec.error() {
            return Err(invalid(e.message));
        }
        for z in &w.spec.zones {
            match &z.target {
                WindTarget::Surface { surface_id } => {
                    uuid(surface_id, &known.objects, "superfície")
                }
                WindTarget::Member { member_id } => uuid(member_id, &known.members, "barra"),
                WindTarget::Levels { levels } => levels
                    .iter()
                    .try_for_each(|l| uuid(&l.node_id, &known.nodes, "nó")),
            }
            .map_err(|e| invalid(format!("Vento '{}', zona '{}': {e}.", w.spec.name, z.id)))?;
        }
    }
    for s in &state.seismics {
        if let Some(e) = s.spec.error() {
            return Err(invalid(e.message));
        }
        s.spec
            .storeys
            .iter()
            .try_for_each(|x| uuid(&x.node_id, &known.nodes, "nó"))
            .map_err(|e| invalid(format!("Sismo '{}': {e}.", s.spec.name)))?;
    }
    for p in &state.stage_plans {
        plan_error(&p.spec, &state, &known)
            .map_err(|e| invalid(format!("Etapas '{}': {e}.", p.spec.name)))?;
    }
    for c in &state.concretes {
        if let Some(e) = c.spec.error() {
            return Err(invalid(format!("Concreto '{}': {e}.", c.spec.name)));
        }
    }
    let ids = |v: Vec<Uuid>| v.into_iter().collect::<BTreeSet<_>>();
    let scope = Scope {
        members: &known.members,
        nodes: &known.nodes,
        supports: &known.supports,
        actions: ids(state.actions.iter().map(|x| x.id).collect()),
        rules: ids(state.rules.iter().map(|x| x.id).collect()),
        laws: ids(state.laws.iter().map(|x| x.id).collect()),
        plans: ids(state.stage_plans.iter().map(|x| x.id).collect()),
        concretes: ids(state.concretes.iter().map(|x| x.id).collect()),
        surfaces: known.surfaces.clone(),
    };
    let mut names = BTreeSet::new();
    for c in &state.checks {
        let at = |m: String| invalid(format!("Verificação '{}': {m}.", c.spec.name));
        validate_name(&c.spec.name)?;
        if !names.insert(c.spec.name.as_str()) {
            return Err(at("já existe outra com este nome".into()));
        }
        c.spec.error(&scope).map_err(at)?;
        if let Some(concrete) = c
            .spec
            .concrete_id()
            .and_then(|id| state.concretes.iter().find(|x| x.id == id))
            && let Ok(value) = serde_json::to_value(&c.spec)
            && let Some(e) = concrete.spec.code.conflicts(&value)
        {
            return Err(at(e));
        }
    }
    if let Some(s) = &state.scope {
        let unique: BTreeSet<_> = s.required.iter().collect();
        if unique.len() != s.required.len() {
            return Err(invalid("Categoria exigida repetida."));
        }
        if s.manual_self_weight
            .as_ref()
            .is_some_and(|r| !text(&r.responsible, 200) || !text(&r.justification, 2_000))
        {
            return Err(invalid(
                "Peso próprio manual junto do automático exige responsável e justificativa do que cobre.",
            ));
        }
    }
    Ok(())
}

/// References and values; the order of events is checked by the engine, which
/// knows what is active at each moment.
fn plan_error(p: &StagePlanInput, state: &DesignBasis, known: &Known) -> Result<(), String> {
    validate_name(&p.name).map_err(|e| e.to_string())?;
    if !text(&p.justification, 2_000) {
        return Err("informe a justificativa da sequência".into());
    }
    finite(&[p.end_time_days, p.step_grading])?;
    let mut names = BTreeSet::new();
    for s in &p.stages {
        validate_name(&s.name).map_err(|e| e.to_string())?;
        if !names.insert(s.name.as_str()) {
            return Err(format!("etapa '{}' repetida", s.name));
        }
        finite(&[s.time_days])?;
        for m in &s.activate_members {
            exists(&known.members, m.member_id, "barra")?;
            finite(&[m.age_days])?;
            if let Some(l) = m.law_id
                && !state.laws.iter().any(|x| x.id == l)
            {
                return Err(format!("lei {l} inexistente"));
            }
        }
        for m in &s.remove_members {
            exists(&known.members, *m, "barra")?;
        }
        for x in s.activate_supports.iter().chain(&s.remove_supports) {
            exists(&known.supports, *x, "apoio")?;
        }
        for a in &s.actions {
            finite(&[a.factor])?;
            if state.action(a.action_id).is_none() {
                return Err(format!("ação {} inexistente", a.action_id));
            }
        }
    }
    Ok(())
}

fn decode<T: DeserializeOwned>(value: Value) -> Result<T, DomainError> {
    serde_json::from_value(value).map_err(|e| invalid(format!("Bases de cálculo: {e}.")))
}

pub fn apply(
    project: &mut Project,
    edit: DesignBasisEdit,
    actor: &str,
    revision: u64,
) -> Result<(), DomainError> {
    let mut state = state(project)?;
    macro_rules! put {
        ($items:expr, $record:ident, $id:expr, $value:expr) => {{
            let id = $id;
            let value = $record { id, spec: decode($value)? };
            if let Some(existing) = $items.iter_mut().find(|x| x.id == id) {
                *existing = value;
            } else if id.is_nil() || project.model.identities.contains_key(&id) {
                return Err(invalid(format!(
                    "A identidade {id} é nula, pertence a outra entidade ou foi retirada; use nova identidade."
                )));
            } else {
                $items.push(value);
                record_identity(project, id, actor, revision, false)?;
            }
        }};
    }
    match edit {
        DesignBasisEdit::PutAction { id, action } => {
            put!(state.actions, DeclaredAction, id, action)
        }
        DesignBasisEdit::PutGroup { id, group } => put!(state.groups, ActionGroup, id, group),
        DesignBasisEdit::PutRule { id, rule } => put!(state.rules, RuleRecord, id, rule),
        DesignBasisEdit::PutLaw { id, law } => put!(state.laws, LawRecord, id, law),
        DesignBasisEdit::PutStagePlan { id, plan } => put!(state.stage_plans, StagePlan, id, plan),
        DesignBasisEdit::PutWind { id, wind } => put!(state.winds, WindRecord, id, wind),
        DesignBasisEdit::PutSeismic { id, seismic } => {
            put!(state.seismics, SeismicRecord, id, seismic)
        }
        DesignBasisEdit::PutConcrete { id, concrete } => {
            put!(state.concretes, ConcreteRecord, id, concrete)
        }
        DesignBasisEdit::PutCheck { id, check } => put!(state.checks, CheckRecord, id, check),
        DesignBasisEdit::SetScope { scope } => {
            let scope: ActionScope = decode(scope)?;
            state.scope = (scope != ActionScope::default()).then_some(scope);
        }
        DesignBasisEdit::Remove { id } => {
            let before = state.values()?.len();
            state.actions.retain(|x| x.id != id);
            state.groups.retain(|x| x.id != id);
            state.rules.retain(|x| x.id != id);
            state.laws.retain(|x| x.id != id);
            state.stage_plans.retain(|x| x.id != id);
            state.winds.retain(|x| x.id != id);
            state.seismics.retain(|x| x.id != id);
            state.concretes.retain(|x| x.id != id);
            state.checks.retain(|x| x.id != id);
            if state.values()?.len() == before {
                return Err(DomainError::UnknownReference(id));
            }
            project
                .model
                .identities
                .get_mut(&id)
                .ok_or(DomainError::UnknownReference(id))?
                .retired_revision = Some(revision);
        }
    }
    store(project, &state)
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BasisIssue {
    pub code: String,
    pub message: String,
    pub entity_ids: Vec<Uuid>,
}

/// What blocks an analysis with the declared actions. Empty means complete.
pub fn review(project: &Project) -> Result<Vec<BasisIssue>, DomainError> {
    let state = state(project)?;
    let mut out = Vec::new();
    let mut add = |code: &str, message: String, ids: Vec<Uuid>| {
        out.push(BasisIssue {
            code: code.into(),
            message,
            entity_ids: ids,
        });
    };
    if state.actions.is_empty() {
        add(
            "design_basis_empty",
            "Nenhuma ação foi cadastrada.".into(),
            vec![],
        );
    }
    let mut nodal: BTreeMap<Uuid, Vec<Uuid>> = project
        .model
        .actions
        .iter()
        .map(|a| (a.id, Vec::new()))
        .collect();
    let (mut automatic, mut manual) = (Vec::new(), Vec::new());
    for a in &state.actions {
        if matches!(a.spec.status, ActionStatus::Suggested {}) {
            add(
                "action_not_confirmed",
                format!(
                    "A ação '{}' ainda é uma sugestão; confirme o valor com a identificação do responsável.",
                    a.spec.name
                ),
                vec![a.id],
            );
        }
        if a.spec.loads.is_empty() {
            add(
                "action_without_loads",
                format!("A ação '{}' não tem nenhuma carga.", a.spec.name),
                vec![a.id],
            );
        }
        for l in &a.spec.loads {
            match l {
                LoadPattern::SelfWeight {} => automatic.push(a.id),
                _ if a.spec.category == ActionCategory::SelfWeight => manual.push(a.id),
                _ => {}
            }
            if let LoadPattern::NodalAction { action_id } = l
                && let Some(users) = nodal.get_mut(action_id)
            {
                users.push(a.id);
            }
        }
    }
    if automatic.len() > 1 {
        add(
            "self_weight_duplicated",
            "O peso próprio automático está em mais de uma carga e seria contado duas vezes."
                .into(),
            automatic.clone(),
        );
    }
    let rule = state
        .scope
        .as_ref()
        .and_then(|s| s.manual_self_weight.as_ref());
    if !automatic.is_empty() && !manual.is_empty() && rule.is_none() {
        manual.sort_unstable();
        manual.dedup();
        add("self_weight_manual_and_automatic", "Há peso próprio automático e manual. Retire um deles ou declare a regra que diz o que a parcela manual cobre.".into(), automatic.iter().chain(&manual).copied().collect());
    }
    for (id, users) in &nodal {
        let name = project
            .model
            .actions
            .iter()
            .find(|a| a.id == *id)
            .map_or("", |a| a.name.as_str());
        match users.len() {
            0 => add(
                "nodal_action_unassigned",
                format!(
                    "A ação nodal '{name}' do modelo não pertence a nenhuma ação cadastrada e ficaria fora das combinações."
                ),
                vec![*id],
            ),
            1 => {}
            _ => add(
                "nodal_action_duplicated",
                format!("A ação nodal '{name}' está em mais de uma carga."),
                std::iter::once(*id).chain(users.iter().copied()).collect(),
            ),
        }
    }
    // Two winds never blow at the same time: without an exclusive group the
    // generator would add them.
    let winds: BTreeSet<Uuid> = state
        .actions
        .iter()
        .filter(|a| a.spec.category == ActionCategory::Wind)
        .map(|a| a.id)
        .collect();
    let exclusive = state.groups.iter().any(|g| {
        g.spec.kind == Simultaneity::Exclusive
            && winds.iter().all(|id| g.spec.action_ids.contains(id))
    });
    if winds.len() > 1 && !exclusive {
        add("wind_actions_not_exclusive", "Há mais de uma ação de vento e nenhuma regra que impeça a soma. Reúna todas num grupo de simultaneidade exclusivo.".into(), winds.into_iter().collect());
    }
    for c in state.scope.iter().flat_map(|s| &s.required) {
        if !state.actions.iter().any(|a| a.spec.category == *c) {
            add(
                "required_action_missing",
                format!(
                    "O projeto exige ação da categoria {} e nenhuma foi cadastrada.",
                    serde_json::to_value(c)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_owned))
                        .unwrap_or_default()
                ),
                vec![],
            );
        }
    }
    Ok(out)
}
