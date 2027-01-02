//! Project-authorized geometry and reproducible verification tools.
use super::{decode, definition};
use prumo_app::{
    AppError, LinearAnalysisOptions, ProjectService,
    access::{AccessScope, ProjectGrant},
};
use prumo_domain::catalogue::{PhysicalQuantity, PhysicalValue};
use prumo_domain::geometry::{FaceInput, GeometryFilter, GeometryRepair};
use prumo_domain::{layout::SnapRequest, view::ViewCommand};
use rmcp::{ErrorData, model::Tool};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AuditArgs {
    #[serde(default)]
    filter: GeometryFilter,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RepairArgs {
    repairs: Vec<GeometryRepair>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FaceArgs {
    face: FaceInput,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EntryArgs {
    entry_id: Uuid,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MaterialArgs {
    entry_id: Uuid,
    conditions: BTreeMap<PhysicalQuantity, PhysicalValue>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ViewArgs {
    command: ViewCommand,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MeasureArgs {
    expression: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SnapArgs {
    request: SnapRequest,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ObjectArgs {
    object_id: Uuid,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SurfaceArgs {
    surface: prumo_domain::surfaces::SurfaceSpec,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AssemblyArgs {
    assembly: prumo_domain::assemblies::AssemblySpec,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReferenceArgs {
    reference_id: Option<Uuid>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CalibrateArgs {
    reference_id: Uuid,
    calibration: prumo_domain::references::CalibrationInput,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VectorizeArgs {
    reference_id: Uuid,
    options: prumo_domain::references::VectorizeOptions,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConvertArgs {
    reference_id: Uuid,
    conversion: prumo_domain::references::ConversionInput,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct IfcInspectArgs {
    #[serde(default)]
    source_id: Option<Uuid>,
    #[serde(default)]
    guid: Option<prumo_domain::identity::IfcGuid>,
    #[serde(default)]
    offset: usize,
    #[serde(default = "default_ifc_limit")]
    limit: usize,
}
fn default_ifc_limit() -> usize {
    100
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IfcDiffArgs {
    #[serde(default)]
    source_id: Option<Uuid>,
    content: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct IfcPreviewArgs {
    source_id: Uuid,
    items: Vec<prumo_domain::ifc_import::PromotionItem>,
    #[serde(default)]
    connection: Option<prumo_domain::ifc_import::ConnectionRule>,
}
/// Esquema da opção de segunda ordem (PRU-026): formulação, subdivisão,
/// incrementos, critérios de convergência, flambagem e imperfeições com
/// origem obrigatória. Limites do motor publicados no próprio esquema.
fn second_order_schema() -> serde_json::Value {
    use prumo_solver::{
        MAX_ACTIVE_SET_ITERATIONS, MAX_BUCKLING_ITERATIONS, MAX_BUCKLING_MODES,
        MAX_DISPLACEMENT_TOLERANCE, MAX_ENERGY_TOLERANCE, MAX_FORCE_TOLERANCE, MAX_IMPERFECTIONS,
        MAX_ITERATIONS, MAX_JUSTIFICATION_CHARACTERS, MAX_LOAD_STEPS, MAX_SEGMENTS_PER_MEMBER,
    };
    let origin = json!({"type":"object","additionalProperties":false,"required":["source","justification"],"properties":{
        "source":{"type":"string","minLength":1,"maxLength":500},
        "justification":{"type":"string","minLength":1,"maxLength":MAX_JUSTIFICATION_CHARACTERS}}});
    let direction = json!({"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3});
    let tagged = |name: &str, body: serde_json::Value| json!({"type":"object","additionalProperties":false,"required":[name],"properties":{name: body}});
    json!({"oneOf":[{"type":"null"},{"type":"object","additionalProperties":false,"properties":{
        "formulation":{"type":"string","enum":["first_order","p_delta","corotational"]},
        "segments_per_member":{"type":"integer","minimum":1,"maximum":MAX_SEGMENTS_PER_MEMBER},
        "load_steps":{"type":"integer","minimum":1,"maximum":MAX_LOAD_STEPS},
        "max_iterations":{"type":"integer","minimum":1,"maximum":MAX_ITERATIONS},
        "force_tolerance":{"type":"number","exclusiveMinimum":0,"maximum":MAX_FORCE_TOLERANCE},
        "displacement_tolerance":{"type":"number","exclusiveMinimum":0,"maximum":MAX_DISPLACEMENT_TOLERANCE},
        "energy_tolerance":{"type":"number","exclusiveMinimum":0,"maximum":MAX_ENERGY_TOLERANCE},
        "max_active_set_iterations":{"type":"integer","minimum":1,"maximum":MAX_ACTIVE_SET_ITERATIONS},
        "buckling":{"oneOf":[{"type":"null"},{"type":"object","additionalProperties":false,"properties":{
            "modes":{"type":"integer","minimum":1,"maximum":MAX_BUCKLING_MODES},
            "max_iterations":{"type":"integer","minimum":1,"maximum":MAX_BUCKLING_ITERATIONS},
            "tolerance":{"type":"number","exclusiveMinimum":0}}}]},
        "imperfections":{"type":"array","maxItems":MAX_IMPERFECTIONS,"items":{"oneOf":[
            tagged("global_sway", json!({"type":"object","additionalProperties":false,"required":["direction","ratio","origin"],"properties":{"direction":direction,"ratio":{"type":"number"},"origin":origin}})),
            tagged("member_bow", json!({"type":"object","additionalProperties":false,"required":["member","axis","amplitude_m","origin"],"properties":{"member":{"type":"string","format":"uuid"},"axis":{"type":"string","enum":["y","z"]},"amplitude_m":{"type":"number"},"origin":origin}})),
            tagged("modal", json!({"type":"object","additionalProperties":false,"required":["mode","amplitude_m","origin"],"properties":{"mode":{"type":"integer","minimum":1},"amplitude_m":{"type":"number"},"origin":origin}})),
            tagged("notional_loads", json!({"type":"object","additionalProperties":false,"required":["direction","ratio","origin"],"properties":{"direction":direction,"ratio":{"type":"number"},"origin":origin}}))
        ]}},
        "monitor":{"oneOf":[{"type":"null"},{"type":"object","additionalProperties":false,"required":["node","dof"],"properties":{"node":{"type":"string","format":"uuid"},"dof":{"type":"integer","minimum":0,"maximum":5}}}]}
    }}]})
}

/// Esquema da opção modal (PRU-028): número de modos, matriz de massa,
/// origens de massa com fonte e justificativa obrigatórias e critério de
/// participação declarado. Limites do motor e do serviço publicados aqui e
/// conferidos de novo no serviço e no motor.
fn modal_schema() -> serde_json::Value {
    use prumo_solver::{
        MAX_JUSTIFICATION_CHARACTERS, MAX_MODAL_ITERATIONS, MAX_MODAL_MODES, MAX_MODAL_SEGMENTS,
        MAX_NODAL_MASS,
    };
    let origin = json!({"type":"object","additionalProperties":false,"required":["source","justification"],"properties":{
        "source":{"type":"string","minLength":1,"maxLength":MAX_JUSTIFICATION_CHARACTERS},
        "justification":{"type":"string","minLength":1,"maxLength":MAX_JUSTIFICATION_CHARACTERS}}});
    let triple = json!({"type":"array","items":{"type":"number","minimum":0,"maximum":MAX_NODAL_MASS},"minItems":3,"maxItems":3});
    json!({"oneOf":[{"type":"null"},{"type":"object","additionalProperties":false,
        "required":["modes","mass_matrix","participation"],
        "properties":{
        "modes":{"type":"integer","minimum":1,"maximum":MAX_MODAL_MODES,
            "description":"Modos mais baixos pedidos; um autovalor múltiplo nunca é dividido (podem voltar mais modos)."},
        "mass_matrix":{"type":"string","enum":["consistent","lumped"]},
        "segments_per_member":{"type":"integer","minimum":1,"maximum":MAX_MODAL_SEGMENTS},
        "max_iterations":{"type":"integer","minimum":1,"maximum":MAX_MODAL_ITERATIONS},
        "material_density":{"type":"boolean",
            "description":"Massa própria = peso próprio da PRU-025 / g (densidade dos materiais, deduções de sobreposição, trechos rígidos excluídos), padrão true. Não combine com loads.self_weight (modal_self_weight_twice)."},
        "nodal_masses":{"type":"array","maxItems":prumo_app::analysis::MAX_MODAL_NODAL_MASSES,"items":{"type":"object","additionalProperties":false,
            "required":["node_id","translational_kg","origin"],"properties":{
            "node_id":{"type":"string","format":"uuid"},
            "translational_kg":triple.clone(),
            "rotational_kg_m2":triple,
            "origin":origin.clone()}}},
        "actions_as_mass":{"oneOf":[{"type":"null"},{"type":"object","additionalProperties":false,
            "required":["nature","factor","origin"],"properties":{
            "nature":{"type":"string","enum":["self_weight","permanent","variable"]},
            "factor":{"type":"number","exclusiveMinimum":0,"maximum":1,
                "description":"1 para peso próprio e permanente; para variável, fator declarado pelo usuário com fonte (o Prumo não fornece valor normativo)."},
            "excludes_self_weight":{"type":"boolean",
                "description":"Declaração de que o caso 'acoes' não contém peso próprio; exigida para ações permanentes junto com material_density."},
            "origin":origin.clone()}}],
            "description":"Ações nodais do modelo (caso 'acoes', só forças verticais para baixo) convertidas em massa m = fator·W/g, g = 9,80665 m/s²."},
        "participation":{"type":"object","additionalProperties":false,"required":["directions","minimum_ratio","origin"],"properties":{
            "directions":{"type":"array","minItems":1,"maxItems":3,"uniqueItems":true,"items":{"type":"string","enum":["x","y","z"]}},
            "minimum_ratio":{"type":"number","exclusiveMinimum":0,"maximum":1},
            "origin":origin}}
    }}]})
}

/// Esquema da resposta dinâmica (PRU-029). O motor confere de novo os limites.
fn dynamic_schema() -> serde_json::Value {
    use prumo_solver::MAX_JUSTIFICATION_CHARACTERS;
    use prumo_solver::dynamics::{
        MAX_DAMPING_RATIO, MAX_DYNAMIC_REQUESTS, MAX_MONITORED_NODES, MAX_SIGNAL_POINTS,
    };
    let object = |properties: serde_json::Value, required: &[&str]| json!({"type":"object","additionalProperties":false,"properties":properties,"required":required});
    let single = |name: &str, body: serde_json::Value| object(json!({ name: body }), &[name]);
    let text = json!({"type":"string","minLength":1,"maxLength":MAX_JUSTIFICATION_CHARACTERS});
    let origin = object(
        json!({"source":text,"justification":text}),
        &["source", "justification"],
    );
    let id = json!({"type":"string","minLength":1,"maxLength":prumo_solver::MAX_ID_CHARACTERS});
    let direction = json!({"type":"string","enum":["x","y","z"]});
    let ratio = json!({"type":"number","minimum":0,"maximum":MAX_DAMPING_RATIO});
    let positive = json!({"type":"number","exclusiveMinimum":0});
    let non_negative = json!({"type":"number","minimum":0});
    let points = |description: &str| {
        json!({"type":"array","minItems":2,"maxItems":MAX_SIGNAL_POINTS,"description":description,
        "items":{"type":"array","minItems":2,"maxItems":2,"items":{"type":"number"}}})
    };
    let damping = json!({"oneOf":[
        single("uniform", object(json!({"ratio":ratio,"origin":origin}), &["ratio","origin"])),
        single("per_mode", object(json!({"ratios":{"type":"array","minItems":1,"items":ratio},"origin":origin}), &["ratios","origin"])),
        single("rayleigh", object(json!({"mass_per_s":non_negative,"stiffness_s":non_negative,"origin":origin}), &["mass_per_s","stiffness_s","origin"]))
    ],"description":"Amortecimento declarado com fonte; o Prumo não sugere valor. Rayleigh: ξ = α/(2ω) + β·ω/2."});
    let spectrum = object(
        json!({"id":id,"origin":origin,
            "spectra":{"type":"array","minItems":1,"maxItems":3,"items":object(json!({"direction":direction,
                "points":points("[período em s, pseudoaceleração em m/s²], períodos crescentes; interpolação linear, sem extrapolar.")}), &["direction","points"])},
            "modal_combination":{"type":"string","enum":["srss","cqc"],
                "description":"srss é recusado quando há modos próximos (razão de frequências acima de 0,9)."},
            "directional_combination":{"oneOf":[{"type":"string","const":"srss"},
                single("percentage", object(json!({"fraction":{"type":"number","minimum":0,"maximum":1}}), &["fraction"]))]}}),
        &[
            "id",
            "origin",
            "spectra",
            "modal_combination",
            "directional_combination",
        ],
    );
    let history = object(
        json!({"id":id,"origin":origin,
            "excitation":{"oneOf":[
                single("base_acceleration", object(json!({"direction":direction}), &["direction"])),
                single("load_case", object(json!({"case":{"type":"string","const":prumo_app::analysis::ACTIONS_CASE_ID}}), &["case"]))]},
            "signal":{"oneOf":[
                single("points", object(json!({"points":points("[tempo em s, valor] a partir de t = 0, sobre múltiplos do passo; zero depois do último.")}), &["points"])),
                single("harmonic", object(json!({"amplitude":{"type":"number"},"angular_frequency_rad_per_s":positive,"phase_rad":{"type":"number"}}),
                    &["amplitude","angular_frequency_rad_per_s","phase_rad"]))]},
            "step_s":positive,"duration_s":positive,
            "monitor":{"type":"array","maxItems":MAX_MONITORED_NODES,"items":{"type":"string","format":"uuid"},
                "description":"Nós com o histórico completo devolvido."}}),
        &[
            "id",
            "origin",
            "excitation",
            "signal",
            "step_s",
            "duration_s",
            "monitor",
        ],
    );
    json!({"oneOf":[{"type":"null"},object(json!({"damping":damping,
        "spectra":{"type":"array","maxItems":MAX_DYNAMIC_REQUESTS,"items":spectrum},
        "histories":{"type":"array","maxItems":MAX_DYNAMIC_REQUESTS,"items":history}}), &["damping"])],
        "description":"Resposta dinâmica linear por superposição dos modos pedidos em modal, com o critério de participação atendido. O envelope espectral não tem sinal nem simultaneidade; cada extremo do histórico traz os esforços concomitantes."})
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AnalysisArgs {
    expected_revision: u64,
    #[serde(default)]
    formulation: Option<prumo_solver::Formulation>,
    #[serde(default)]
    formulation_justification: Option<String>,
    #[serde(default)]
    variable_section_subdivisions: Option<u32>,
    #[serde(default)]
    diaphragm_max_deformation_ratio: Option<f64>,
    #[serde(default)]
    diaphragm_max_opening_ratio: Option<f64>,
    #[serde(default)]
    substructures: Vec<prumo_app::SubstructureRequest>,
    /// Malha das superfícies analíticas (cascas). Sem caminhos de arquivo.
    #[serde(default)]
    surfaces: Option<prumo_app::SurfaceMeshOptions>,
    /// Segunda ordem, flambagem elástica e imperfeições (PRU-026).
    #[serde(default)]
    second_order: Option<prumo_solver::NonlinearSettings>,
    /// Tirantes, escoras e cabos protendidos como hipótese desta análise.
    #[serde(default)]
    member_states: Vec<prumo_app::MemberStateHypothesis>,
    /// Modos próprios, massas e participação modal (PRU-028).
    #[serde(default)]
    modal: Option<prumo_app::ModalOptions>,
    /// Espectro e histórico no tempo (PRU-029).
    #[serde(default)]
    dynamic: Option<prumo_solver::DynamicSettings>,
    /// Ações transferidas aos elementos (PRU-025).
    #[serde(default)]
    loads: Option<prumo_app::loads::LoadModelOptions>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NonlinearArgs {
    expected_revision: u64,
    options: prumo_app::NonlinearAnalysisOptions,
}

impl AnalysisArgs {
    fn options(self) -> (u64, LinearAnalysisOptions) {
        let defaults = LinearAnalysisOptions::default();
        (
            self.expected_revision,
            LinearAnalysisOptions {
                formulation: self.formulation.unwrap_or(defaults.formulation),
                formulation_justification: self.formulation_justification,
                variable_section_subdivisions: self
                    .variable_section_subdivisions
                    .unwrap_or(defaults.variable_section_subdivisions),
                diaphragm_max_deformation_ratio: self
                    .diaphragm_max_deformation_ratio
                    .unwrap_or(defaults.diaphragm_max_deformation_ratio),
                diaphragm_max_opening_ratio: self
                    .diaphragm_max_opening_ratio
                    .unwrap_or(defaults.diaphragm_max_opening_ratio),
                substructures: self.substructures,
                surfaces: self.surfaces.unwrap_or(defaults.surfaces),
                second_order: self.second_order,
                member_states: self.member_states,
                modal: self.modal,
                dynamic: self.dynamic,
                loads: self.loads.unwrap_or(defaults.loads),
            },
        )
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WindArgs {
    wind_id: Uuid,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DesignArgs {
    expected_revision: u64,
    request: prumo_app::design::DesignRequest,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DesignLastArgs {
    kind: prumo_app::design::DesignKind,
}

pub(super) enum Operation {
    IfcInspect(Box<IfcInspectArgs>),
    IfcDiff(Option<Uuid>, String),
    IfcPreview(Box<IfcPreviewArgs>),
    References(Option<Uuid>),
    ReferenceCalibration(Uuid, Box<prumo_domain::references::CalibrationInput>),
    ReferenceVectorize(Uuid, prumo_domain::references::VectorizeOptions),
    ReferenceConversion(Uuid, Box<prumo_domain::references::ConversionInput>),
    ViewRead,
    ViewExport,
    View(ViewCommand),
    Layout,
    Measure(String),
    Snap(SnapRequest),
    Framing(Uuid),
    Surface(Uuid),
    SurfacePreview(Box<prumo_domain::surfaces::SurfaceSpec>),
    Mechanics,
    Patterns,
    Review,
    Assembly(Uuid),
    AssemblyPreview(Box<prumo_domain::assemblies::AssemblySpec>),
    Audit(GeometryFilter),
    Preview(Vec<GeometryRepair>),
    Face(FaceInput),
    Protocols,
    Verify,
    Catalogue,
    Section(Uuid),
    Material(Uuid, BTreeMap<PhysicalQuantity, PhysicalValue>),
    AnalysisRun(u64, Box<LinearAnalysisOptions>),
    AnalysisLast,
    MeshStudy(u64, Box<LinearAnalysisOptions>),
    MeshStudyLast,
    NonlinearRun(u64, Box<prumo_app::NonlinearAnalysisOptions>),
    NonlinearLast,
    LoadBalance,
    DesignBasis,
    WindPreview(Uuid),
    DesignRun(u64, Box<prumo_app::design::DesignRequest>),
    DesignLast(prumo_app::design::DesignKind),
    ResultsExplore(Box<prumo_app::design::ResultsQuery>),
}
impl Operation {
    pub(super) fn parse(name: &str, args: Value) -> Option<Result<Self, ErrorData>> {
        Some(match name {
            "prumo.view.export" => decode::<Empty>(args).map(|_| Self::ViewExport),
            "prumo.mechanics.inspect" => decode::<Empty>(args).map(|_| Self::Mechanics),
            "prumo.ifc.inspect" => {
                decode::<IfcInspectArgs>(args).map(|a| Self::IfcInspect(Box::new(a)))
            }
            "prumo.ifc.diff" => {
                decode::<IfcDiffArgs>(args).map(|a| Self::IfcDiff(a.source_id, a.content))
            }
            "prumo.ifc.promote_preview" => {
                decode::<IfcPreviewArgs>(args).map(|a| Self::IfcPreview(Box::new(a)))
            }
            "prumo.patterns.inspect" => decode::<Empty>(args).map(|_| Self::Patterns),
            "prumo.review.inspect" => decode::<Empty>(args).map(|_| Self::Review),
            "prumo.references.inspect" => {
                decode::<ReferenceArgs>(args).map(|a| Self::References(a.reference_id))
            }
            "prumo.references.calibrate_preview" => decode::<CalibrateArgs>(args)
                .map(|a| Self::ReferenceCalibration(a.reference_id, Box::new(a.calibration))),
            "prumo.references.vectorize" => decode::<VectorizeArgs>(args)
                .map(|a| Self::ReferenceVectorize(a.reference_id, a.options)),
            "prumo.references.convert_preview" => decode::<ConvertArgs>(args)
                .map(|a| Self::ReferenceConversion(a.reference_id, Box::new(a.conversion))),
            "prumo.surfaces.preview" => {
                decode::<SurfaceArgs>(args).map(|a| Self::SurfacePreview(Box::new(a.surface)))
            }
            "prumo.assemblies.inspect" => {
                decode::<ObjectArgs>(args).map(|a| Self::Assembly(a.object_id))
            }
            "prumo.assemblies.preview" => {
                decode::<AssemblyArgs>(args).map(|a| Self::AssemblyPreview(Box::new(a.assembly)))
            }
            "prumo.framing.inspect" => {
                decode::<ObjectArgs>(args).map(|a| Self::Framing(a.object_id))
            }
            "prumo.surfaces.inspect" => {
                decode::<ObjectArgs>(args).map(|a| Self::Surface(a.object_id))
            }
            "prumo.view.read" => decode::<Empty>(args).map(|_| Self::ViewRead),
            "prumo.view.command" => decode::<ViewArgs>(args).map(|a| Self::View(a.command)),
            "prumo.layout.read" => decode::<Empty>(args).map(|_| Self::Layout),
            "prumo.layout.measure" => {
                decode::<MeasureArgs>(args).map(|a| Self::Measure(a.expression))
            }
            "prumo.layout.snap" => decode::<SnapArgs>(args).map(|a| Self::Snap(a.request)),
            "prumo.geometry.audit" => decode::<AuditArgs>(args).map(|a| Self::Audit(a.filter)),
            "prumo.geometry.preview" => {
                decode::<RepairArgs>(args).map(|a| Self::Preview(a.repairs))
            }
            "prumo.geometry.face" => decode::<FaceArgs>(args).map(|a| Self::Face(a.face)),
            "prumo.verification.protocols" => decode::<Empty>(args).map(|_| Self::Protocols),
            "prumo.verification.run" => decode::<Empty>(args).map(|_| Self::Verify),
            "prumo.catalogue.read" => decode::<Empty>(args).map(|_| Self::Catalogue),
            "prumo.catalogue.section" => {
                decode::<EntryArgs>(args).map(|a| Self::Section(a.entry_id))
            }
            "prumo.catalogue.material" => {
                decode::<MaterialArgs>(args).map(|a| Self::Material(a.entry_id, a.conditions))
            }
            "prumo.analysis.run" => decode::<AnalysisArgs>(args).map(|a| {
                let (revision, options) = a.options();
                Self::AnalysisRun(revision, Box::new(options))
            }),
            "prumo.analysis.mesh_study" => decode::<AnalysisArgs>(args).map(|a| {
                let (revision, options) = a.options();
                Self::MeshStudy(revision, Box::new(options))
            }),
            "prumo.analysis.mesh_study_last" => decode::<Empty>(args).map(|_| Self::MeshStudyLast),
            "prumo.analysis.last" => decode::<Empty>(args).map(|_| Self::AnalysisLast),
            "prumo.analysis.nonlinear_run" => decode::<NonlinearArgs>(args)
                .map(|a| Self::NonlinearRun(a.expected_revision, Box::new(a.options))),
            "prumo.analysis.nonlinear_last" => decode::<Empty>(args).map(|_| Self::NonlinearLast),
            "prumo.design.inspect" => decode::<Empty>(args).map(|_| Self::DesignBasis),
            "prumo.design.wind" => decode::<WindArgs>(args).map(|a| Self::WindPreview(a.wind_id)),
            "prumo.design.run" => decode::<DesignArgs>(args)
                .map(|a| Self::DesignRun(a.expected_revision, Box::new(a.request))),
            "prumo.results.explore" => decode::<prumo_app::design::ResultsQuery>(args)
                .map(|q| Self::ResultsExplore(Box::new(q))),
            "prumo.design.last" => decode::<DesignLastArgs>(args).map(|a| Self::DesignLast(a.kind)),
            "prumo.analysis.load_balance" => decode::<Empty>(args).map(|_| Self::LoadBalance),
            _ => return None,
        })
    }
    pub(super) fn required_scope(&self) -> AccessScope {
        match self {
            Self::ViewExport => AccessScope::Model,
            Self::Preview(_) => AccessScope::Model,
            Self::Verify
            | Self::Section(_)
            | Self::AnalysisRun(..)
            | Self::AnalysisLast
            | Self::MeshStudy(..)
            | Self::MeshStudyLast
            | Self::NonlinearRun(..)
            | Self::NonlinearLast
            | Self::WindPreview(_)
            | Self::DesignRun(..)
            | Self::DesignLast(_)
            | Self::LoadBalance => AccessScope::Calculation,
            _ => AccessScope::Read,
        }
    }
    pub(super) fn needs_all_disciplines(&self) -> bool {
        true
    }
    pub(super) fn run(
        self,
        service: &ProjectService,
        cancel: &AtomicBool,
    ) -> Result<Value, AppError> {
        if cancel.load(Ordering::Acquire) {
            return Err(AppError::InvalidInput(
                "Operação cancelada antes da execução.".into(),
            ));
        }
        Ok(match self {
            Self::ViewExport => serde_json::to_value(service.export_web_view()?)?,
            Self::SurfacePreview(spec) => service.surface_preview(&spec)?,
            Self::Mechanics => service.mechanics_report()?,
            Self::IfcInspect(a) => {
                service.ifc_inspect(a.source_id, a.guid.as_ref(), a.offset, a.limit)?
            }
            Self::IfcDiff(source_id, content) => service.ifc_diff(source_id, &content)?,
            Self::IfcPreview(a) => {
                let a = *a;
                service.ifc_promotion_preview(a.source_id, a.items, a.connection)?
            }
            Self::Patterns => service.patterns_report()?,
            Self::Review => service.review_report()?,
            Self::References(id) => service.references_report(id)?,
            Self::ReferenceCalibration(id, input) => {
                service.reference_calibration_preview(id, &input)?
            }
            Self::ReferenceVectorize(id, options) => {
                service.reference_vectorization(id, options)?
            }
            Self::ReferenceConversion(id, input) => {
                service.reference_conversion_preview(id, &input)?
            }
            Self::Assembly(id) => service.assembly_inspection(id)?,
            Self::AssemblyPreview(spec) => service.assembly_preview(&spec)?,
            Self::Framing(id) => serde_json::to_value(service.framing_inspection(id)?)?,
            Self::Surface(id) => serde_json::to_value(service.surface_inspection(id)?)?,
            Self::ViewRead => serde_json::to_value(service.view_report()?)?,
            Self::View(command) => serde_json::to_value(service.view_command(command)?)?,
            Self::Layout => service.layout_view()?,
            Self::Measure(expression) => service.layout_measure(&expression)?,
            Self::Snap(request) => serde_json::to_value(service.layout_snap(&request)?)?,
            Self::Audit(filter) => serde_json::to_value(service.geometry_report(&filter)?)?,
            Self::Preview(repairs) => {
                serde_json::to_value(service.geometry_repair_preview(&repairs)?)?
            }
            Self::Face(face) => serde_json::to_value(service.inspect_geometry_face(&face)?)?,
            Self::Protocols => serde_json::to_value(service.verification_protocols()?)?,
            Self::Verify => serde_json::to_value(service.run_verification_suite()?)?,
            Self::Catalogue => serde_json::to_value(service.catalogue_view()?)?,
            Self::Section(id) => serde_json::to_value(service.catalogue_section(id)?)?,
            Self::Material(id, conditions) => {
                serde_json::to_value(service.catalogue_material(id, &conditions)?)?
            }
            Self::AnalysisRun(revision, options) => {
                serde_json::to_value(service.run_linear_analysis(revision, *options, cancel)?)?
            }
            Self::AnalysisLast => serde_json::to_value(service.last_linear_analysis()?)?,
            Self::NonlinearRun(revision, options) => {
                serde_json::to_value(service.run_nonlinear_analysis(revision, *options, cancel)?)?
            }
            Self::NonlinearLast => serde_json::to_value(service.last_nonlinear_analysis()?)?,
            Self::DesignBasis => serde_json::to_value(service.design_basis()?)?,
            Self::WindPreview(id) => serde_json::to_value(service.wind_preview(id)?)?,
            Self::DesignRun(revision, request) => {
                serde_json::to_value(service.run_design(revision, *request, cancel)?)?
            }
            Self::ResultsExplore(query) => serde_json::to_value(service.explore_results(&query)?)?,
            Self::DesignLast(kind) => serde_json::to_value(service.last_design(kind)?)?,
            Self::LoadBalance => serde_json::to_value(service.last_load_balance()?)?,
            Self::MeshStudy(revision, options) => {
                serde_json::to_value(service.run_mesh_study(revision, *options, cancel)?)?
            }
            Self::MeshStudyLast => {
                let last = service.last_mesh_study()?;
                json!({
                    "study": last.as_ref().map(|(report, _)| report),
                    "current": last.as_ref().map(|(_, current)| *current),
                })
            }
        })
    }
}
/// Esquema das ações transferidas (PRU-025). Coordenadas locais da
/// superfície em metros; forças em N, pressões em Pa, eixos de engenharia.
fn loads_schema() -> Value {
    let id = json!({"type":"string","minLength":1,"maxLength":prumo_app::loads::MAX_ID_CHARS,"pattern":"^[A-Za-z0-9_.-]+$"});
    let label = json!({"type":"string","minLength":1,"maxLength":64});
    let uuid = json!({"type":"string","format":"uuid"});
    let vec3 = json!({"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3});
    let local = json!({"type":"object","additionalProperties":false,
        "properties":{"x_m":{"type":"number"},"y_m":{"type":"number"}},"required":["x_m","y_m"]});
    let max = prumo_app::loads::MAX_LOAD_REQUESTS;
    json!({"type":"object","additionalProperties":false,
    "description":"Ações transferidas aos elementos analíticos, sempre na posição real. Sem caminhos de arquivo. Cargas sobre abertura, fora do contorno, em superfície não analítica ou fora da barra são recusadas com código.",
    "properties":{
        "self_weight":{"type":"object","additionalProperties":false,
            "description":"Peso próprio de barras e superfícies pela densidade do material do projeto e gravidade padrão 9,80665 m/s²; cada objeto conta uma vez e as sobreposições declaradas são deduzidas.",
            "properties":{"case_id":id,"direction":vec3}},
        "area_loads":{"type":"array","maxItems":max,"items":{"type":"object","additionalProperties":false,
            "properties":{"id":id,"case_id":id,"origin":label,"surface_id":uuid,"pressure_pa":{"type":"number"},
                "direction":vec3,"region":{"type":"array","minItems":3,"maxItems":prumo_app::loads::MAX_REGION_VERTICES,"items":local}},
            "required":["id","case_id","surface_id","pressure_pa"]}},
        "line_loads":{"type":"array","maxItems":max,"items":{"type":"object","additionalProperties":false,
            "properties":{"id":id,"case_id":id,"origin":label,
                "target":{"oneOf":[
                    {"type":"object","additionalProperties":false,"properties":{"surface":{"type":"object","additionalProperties":false,
                        "properties":{"surface_id":uuid,"start":local,"end":local},"required":["surface_id","start","end"]}},"required":["surface"]},
                    {"type":"object","additionalProperties":false,"properties":{"member":{"type":"object","additionalProperties":false,
                        "properties":{"member_id":uuid,"start_m":{"type":"number","minimum":0},"end_m":{"type":"number","minimum":0},"eccentricity_m":vec3},
                        "required":["member_id","start_m","end_m"]}},"required":["member"]}]},
                "start_n_per_m":vec3,"end_n_per_m":vec3},
            "required":["id","case_id","target","start_n_per_m","end_n_per_m"]}},
        "point_loads":{"type":"array","maxItems":max,"items":{"type":"object","additionalProperties":false,
            "properties":{"id":id,"case_id":id,"origin":label,
                "target":{"oneOf":[
                    {"type":"object","additionalProperties":false,"properties":{"surface":{"type":"object","additionalProperties":false,
                        "properties":{"surface_id":uuid,"point":local},"required":["surface_id","point"]}},"required":["surface"]},
                    {"type":"object","additionalProperties":false,"properties":{"member":{"type":"object","additionalProperties":false,
                        "properties":{"member_id":uuid,"distance_m":{"type":"number","minimum":0},"eccentricity_m":vec3},
                        "required":["member_id","distance_m"]}},"required":["member"]}]},
                "force_n":vec3},
            "required":["id","case_id","target","force_n"]}},
        "wall_loads":{"type":"array","maxItems":max,"items":{"type":"object","additionalProperties":false,
            "properties":{"id":id,"case_id":id,"wall_id":uuid,
                "target":{"oneOf":[
                    {"type":"object","additionalProperties":false,"properties":{"surface":{"type":"object","additionalProperties":false,
                        "properties":{"surface_id":uuid},"required":["surface_id"]}},"required":["surface"]},
                    {"type":"object","additionalProperties":false,"properties":{"member":{"type":"object","additionalProperties":false,
                        "properties":{"member_id":uuid},"required":["member_id"]}},"required":["member"]}]}},
            "required":["id","case_id","wall_id","target"]}},
        "tributary_surfaces":{"type":"array","maxItems":prumo_app::loads::MAX_TRIBUTARY_SURFACES,"uniqueItems":true,"items":uuid,
            "description":"Lajes distribuídas por área tributária (bissetrizes), em vez de casca: convexas, sem aberturas, com todas as bordas apoiadas em vigas declaradas."},
        "trace":{"type":"array","maxItems":prumo_app::loads::MAX_TRACES,"items":{"type":"string","minLength":1,"maxLength":prumo_app::loads::MAX_TRACE_ID_CHARS,"pattern":"^[A-Za-z0-9_.:-]+$"},
            "description":"Ações (identificador do pedido, UUID da ação nodal ou 'peso_proprio:<objeto>') calculadas isoladamente e rastreadas até os apoios."}
    }})
}

pub(super) fn tool_catalog(grant: &ProjectGrant) -> Vec<Tool> {
    if !grant.allows(AccessScope::Read) || !grant.all_disciplines() {
        return vec![];
    }
    let id = json!({"type":"string","format":"uuid"});
    let nullable_id = json!({"oneOf":[{"type":"null"},id]});
    let filter = json!({"type":"object","additionalProperties":false,"properties":{
        "discipline":{"oneOf":[{"type":"null"},{"type":"string","enum":["structure","water_sanitation","gas","fire_protection","electrical","photovoltaic","lightning_protection","cabling","hvac"]}]},
        "environment_id":nullable_id,"network_id":nullable_id
    }});
    let point = json!({"type":"array","minItems":3,"maxItems":3,"items":{"type":"number"}});
    let face = json!({"type":"object","additionalProperties":false,"required":["vertices_m","expected_normal"],"properties":{
        "vertices_m":{"type":"array","minItems":3,"maxItems":512,"items":point},"expected_normal":point
    }});
    let mut result = vec![
        definition(
            "prumo.design.inspect",
            "Consulta as bases de cálculo gravadas (ações, grupos de simultaneidade, regras de combinação, leis no tempo, etapas construtivas, vento, sismo, concretos e verificações) e o que ainda impede a análise: valor sugerido sem confirmação, ação sem carga, categoria exigida ausente, peso próprio contado duas vezes ou ação nodal fora das bases. Não calcula.",
            json!({}),
            &[],
            true,
        ),
        definition(
            "prumo.ifc.inspect",
            "Consulta os conjuntos de referência IFC importados: schema, unidade, georreferência, pavimentos, perdas conhecidas, dados ausentes, elementos por GUID (paginados) e estado das promoções. Referência arquitetônica nunca é modelo analítico validado.",
            json!({"source_id":{"oneOf":[{"type":"null"},id]},"guid":{"oneOf":[{"type":"null"},super::ifc_schema::guid()]},
                "offset":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":500}}),
            &[],
            true,
        ),
        definition(
            "prumo.ifc.diff",
            "Lê o texto de um arquivo IFC (nunca um caminho) com os mesmos limites da importação e compara por GUID com o conjunto indicado: novos, alterados, removidos, conflitos com objetos promovidos, perdas e dados ausentes. Não altera o projeto.",
            json!({"source_id":{"oneOf":[{"type":"null"},id]},"content":super::ifc_schema::content()}),
            &["content"],
            true,
        ),
        definition(
            "prumo.ifc.promote_preview",
            "Prévia da promoção controlada de elementos IFC para peças, superfícies ou níveis, com material e seção explícitos e regra de ligação opcional e justificada. Não grava; para aplicar use prumo.model.edit com edit_ifc/promote.",
            json!({"source_id":id,"items":super::ifc_schema::items(),"connection":super::ifc_schema::connection()}),
            &["source_id", "items"],
            true,
        ),
        definition(
            "prumo.references.inspect",
            "Sem reference_id, lista as referências DXF, PDF e imagem do projeto. Com reference_id, mostra original (SHA-256), unidades, escala, posicionamento e seu histórico, camadas ligadas ou desligadas, entidades com índice e conferências de cotas. Referência não é peça calculável.",
            json!({"reference_id":nullable_id}),
            &[],
            true,
        ),
        definition(
            "prumo.references.calibrate_preview",
            "Calcula, sem gravar, a escala por uma ou duas distâncias conhecidas (pontos ou cota), o desvio entre direções e as conferências de cotas antes e depois. Para aplicar use model.edit edit_references calibrate.",
            json!({"reference_id":id,"calibration":super::references_schema::calibration()}),
            &["reference_id", "calibration"],
            true,
        ),
        definition(
            "prumo.references.vectorize",
            "Propõe segmentos horizontais e verticais de imagens raster com confiança e diferença geométrica. Nada é aplicado: aceite explicitamente com edit_references accept_traces.",
            json!({"reference_id":id,"options":super::references_schema::vectorize_options()}),
            &["reference_id", "options"],
            true,
        ),
        definition(
            "prumo.references.convert_preview",
            "Prévia da conversão de traços selecionados em pilares, vigas e contornos de laje, com conferência dimensional contra a seção escolhida e código preview_sha256. As peças criadas ficam modeladas, não calculadas.",
            json!({"reference_id":id,"conversion":super::references_schema::conversion()}),
            &["reference_id", "conversion"],
            true,
        ),
        definition(
            "prumo.mechanics.inspect",
            "Mostra, por nó, os graus de liberdade restringidos, elásticos, unilaterais ou acoplados, as liberações de extremidade e a biblioteca de hipóteses. Diagnostica mecanismos locais, como rótulas duplicadas, sem acrescentar rigidez. Não calcula esforços.",
            json!({}),
            &[],
            true,
        ),
        definition(
            "prumo.review.inspect",
            "Revisão guiada antes do cálculo, nas etapas projeto, geometria, vínculos, materiais, ações e revisão. Cada pendência traz causa, localização por nome e UUID, impacto e alternativas, ordenadas por gravidade: impedimento, confirmação justificada ou informação. Impedimentos não podem ser confirmados. Concluir a revisão não aprova cálculo; a emissão validada permanece impedida enquanto o cálculo não existir.",
            json!({}),
            &[],
            true,
        ),
        definition(
            "prumo.patterns.inspect",
            "Lista conjuntos repetidos, instâncias, cópias e o plano de atualização pela base: quais cópias seguem a base e quais permanecem como exceção. Lista também os modelos de partida com hipóteses e dados ainda não definidos. Os resultados invalidados por uma alteração aparecem na prévia de transação do mesmo comando. Não calcula.",
            json!({}),
            &[],
            true,
        ),
        definition(
            "prumo.surfaces.preview",
            "Confere contorno, aberturas, espessuras, nervuras, área material e quantidade por componente antes de salvar. Não produz malha ou cálculo de engenharia.",
            json!({"surface":super::surface_assembly_schema::surface_spec()}),
            &["surface"],
            true,
        ),
        definition(
            "prumo.assemblies.inspect",
            "Consulta partes, apoios e continuidade explicitamente declarados de parede, núcleo, escada ou rampa. Referência visual e elemento estrutural permanecem distintos.",
            json!({"object_id":id}),
            &["object_id"],
            true,
        ),
        definition(
            "prumo.assemblies.preview",
            "Prepara as partes físicas e regiões candidatas de parede, núcleo, escada ou rampa. Preserva orientação e apoios explícitos; não calcula transferência de cargas.",
            json!({"assembly":super::surface_assembly_schema::assembly_spec()}),
            &["assembly"],
            true,
        ),
        definition(
            "prumo.framing.inspect",
            "Inspeciona material, seções, traçado, comprimento, excentricidade, identidades e comportamento analítico explícito de uma peça paramétrica. Não calcula esforços ou resistência.",
            json!({"object_id":id}),
            &["object_id"],
            true,
        ),
        definition(
            "prumo.surfaces.inspect",
            "Inspeciona contornos, aberturas, regiões candidatas, apoios e peso próprio por componente físico. Não calcula esforços, malha definitiva ou punção.",
            json!({"object_id":id}),
            &["object_id"],
            true,
        ),
        definition(
            "prumo.view.read",
            "Consulta seleção, ocultação, corte, câmera e identidades sincronizadas das vistas. Estado de sessão, sem alterar o projeto.",
            json!({}),
            &[],
            true,
        ),
        definition(
            "prumo.view.command",
            "Navega, seleciona, localiza, oculta e isola objetos com os mesmos comandos da interface. Não muda revisão, ligações ou resultados técnicos.",
            json!({"command":super::authoring_schema::view_command()}),
            &["command"],
            true,
        ),
        definition(
            "prumo.layout.read",
            "Consulta eixos, níveis, sistemas locais e vínculos dimensionais com unidade em metros e identidade da revisão.",
            json!({}),
            &[],
            true,
        ),
        definition(
            "prumo.layout.measure",
            "Interpreta uma medida com unidade explícita, vírgula ou ponto e operações aritméticas dimensionais controladas. Não modifica o projeto.",
            json!({"expression":super::authoring_schema::measure()}),
            &["expression"],
            true,
        ),
        definition(
            "prumo.layout.snap",
            "Propõe extremidade, alinhamento, interseção ou distância com fontes e unidade explícitas. O encaixe nunca cria conexão resistente por aparência.",
            json!({"request":super::authoring_schema::snap_request()}),
            &["request"],
            true,
        ),
        definition(
            "prumo.geometry.audit",
            "Inspeciona duplicidades, vãos curtos, contatos e cruzamentos da seleção, mantendo conexões explícitas. Retorna revisão e tolerâncias em metros.",
            json!({"filter":filter}),
            &[],
            true,
        ),
        definition(
            "prumo.geometry.face",
            "Confere orientação, degenerescência, planicidade e área de uma face informada em metros. Não insere a face no modelo.",
            json!({"face":face}),
            &["face"],
            true,
        ),
        definition(
            "prumo.verification.protocols",
            "Consulta casos, referências independentes e tolerâncias registradas antes de executar a bateria. Não libera cálculo de projeto.",
            json!({}),
            &[],
            true,
        ),
        definition(
            "prumo.catalogue.read",
            "Consulta entradas, versões, origens, unidades e customizações do catálogo local, com revisão e SHA do projeto.",
            json!({}),
            &[],
            true,
        ),
        definition(
            "prumo.catalogue.material",
            "Seleciona um estado de material nas condições explícitas e dentro da aplicação da fonte. Rejeita condições ambíguas; mantém valores nominais, característicos e de projeto distintos.",
            json!({"entry_id":id,"conditions":super::catalogue_schema::conditions_values()}),
            &["entry_id", "conditions"],
            true,
        ),
    ];
    if grant.allows(AccessScope::Model) {
        result.push(definition("prumo.view.export","Exporta o modelo JSON completo para o visualizador web Rust, ao lado do arquivo do projeto, com revisão e SHA no nome. Não recebe caminhos nem substitui arquivo existente diferente.",json!({}),&[],false));
        result.push(definition("prumo.geometry.preview","Prepara correções explícitas e mostra alteração de dimensões e conexões. Para aplicar use model.edit apply_geometry_repair com o mesmo hash, na mesma revisão e ator.",json!({"repairs":super::model_schema::repairs_schema()}),&["repairs"],true));
    }
    if grant.allows(AccessScope::Calculation) {
        result.push(definition("prumo.verification.run","Executa casos analíticos de viga, treliça e pórtico e rejeição de mecanismo. Retorna evidência SHA, unidade, plataforma, build, dependências e estado. Não calcula o projeto nem libera engenharia.",json!({}),&[],true));
    }
    if grant.allows(AccessScope::Calculation) {
        let analysis_args = json!({
            "expected_revision":{"type":"integer","minimum":1},
            "formulation":{"type":"string","enum":["euler_bernoulli","timoshenko"]},
            "formulation_justification":{"oneOf":[{"type":"null"},{"type":"string","maxLength":prumo_app::analysis::MAX_JUSTIFICATION_CHARACTERS}]},
            "variable_section_subdivisions":{"type":"integer","minimum":1,"maximum":1000},
            "surfaces":{"type":"object","additionalProperties":false,"properties":{
                "target_size_m":{"oneOf":[{"type":"null"},{"type":"number","minimum":prumo_solver::mesh::MIN_TARGET_SIZE_M}]},
                "refinement_level":{"type":"integer","minimum":0,"maximum":3},
                "local_refinement_factor":{"type":"number","minimum":prumo_solver::mesh::MIN_REFINEMENT_FACTOR,"maximum":1},
                "grading":{"type":"number","minimum":prumo_solver::mesh::MIN_GRADING,"maximum":prumo_solver::mesh::MAX_GRADING},
                "formulation":{"type":"string","enum":["mitc4"]},
                "drilling_factor":{"type":"number","minimum":1e-8,"maximum":1},
                "support_connection":{"type":"string","enum":["node","section"],
                    "description":"node (padrão): a barra de apoio toca a malha num único nó (momento concentrado, rotação singular). section: os nós da malha dentro da seção retangular ou circular da barra perpendicular à superfície seguem o nó da barra por vínculos rígidos explícitos (eliminação exata), listados no resumo da malha."}
            }},
            "diaphragm_max_deformation_ratio":{"type":"number","exclusiveMinimum":0,
                "description":"Critério de uso do diafragma rígido: razão máxima entre a deformação estimada da laje no plano e o deslocamento lateral. Padrão 0,1 (triagem do Prumo, não normativa)."},
            "diaphragm_max_opening_ratio":{"type":"number","minimum":0,"exclusiveMaximum":1,
                "description":"Fração máxima de aberturas da laje para o diafragma rígido sem aviso. Padrão 0,3."},
            "substructures":{"type":"array","maxItems":prumo_app::analysis::MAX_SUBSTRUCTURES,"items":{"type":"object","additionalProperties":false,
                "properties":{"name":{"type":"string","minLength":1,"maxLength":prumo_app::analysis::MAX_SUBSTRUCTURE_NAME_CHARACTERS},
                    "node_ids":{"type":"array","minItems":1,"maxItems":prumo_app::analysis::MAX_SUBSTRUCTURE_NODES,"items":{"type":"string","format":"uuid"}}},
                "required":["name","node_ids"]},
                "description":"Subsistemas condensados na solução (superelementos); os nós internos são recuperados após a solução do contorno."},
            "second_order": second_order_schema(),
            "modal": modal_schema(),
            "dynamic": dynamic_schema(),
            "member_states":{"type":"array","maxItems":prumo_app::MAX_MEMBER_STATES,"items":{"type":"object","additionalProperties":false,
                "required":["member_id","behavior","justification"],
                "properties":{
                    "member_id":{"type":"string","format":"uuid"},
                    "justification":{"type":"string","minLength":1,"maxLength":prumo_solver::MAX_JUSTIFICATION_CHARACTERS},
                    "behavior":{"oneOf":[
                        {"type":"string","enum":["tension_only","compression_only"]},
                        {"type":"object","additionalProperties":false,"required":["cable"],"properties":{"cable":{"type":"object","additionalProperties":false,"required":["pretension_n"],"properties":{"pretension_n":{"type":"number","minimum":0}}}}}
                    ]}
                }},
                "description":"Tirantes, escoras e cabos só desta análise, somados aos gravados no modelo por put_one_way_member. A mesma barra nas duas listas é recusada. Exige second_order."},
            "loads":loads_schema()
        });
        result.push(definition(
            "prumo.analysis.run",
            "Executa a análise estática linear de pórticos, treliças e cascas da revisão informada num processo isolado, com o caso 'acoes' (ações nodais) e os casos das ações em 'loads' (peso próprio pela densidade do material, cargas de área, linha, ponto e parede na posição real, lajes por área tributária e ações rastreadas isoladamente), sempre transferidas pelos elementos analíticos e nunca direto aos apoios; devolve o livro de balanço (load_balance) com fechamento por caso, origem e pavimento. Superfícies analíticas viram cascas MITC4 com malha própria (aberturas, pontos obrigatórios nos apoios, refinamento local). Vínculos rígidos, equações de vínculo e diafragmas do modelo entram como restrições exatas (eliminação mestre–escravo, sem penalidade); restrições redundantes, conflitantes ou circulares são recusadas antes do cálculo com nó, grau e vínculo. Diafragma rígido informa centro de rigidez, excentricidade e critério de uso. Subsistemas podem ser condensados com recuperação dos internos. Recusa apoios unilaterais, seções excêntricas, apoios de borda e regiões de espessura ainda não suportadas, com código e entidade. Retorna estado, deslocamentos, reações, esforços, resultantes de casca, forças nos vínculos, energia, qualidade de malha, pontos singulares, equilíbrio e hash. Picos singulares nunca são valores de dimensionamento. Com escopo de modelo registra o resumo no grafo de dependências; não altera o modelo e não libera dimensionamento.",
            analysis_args.clone(),
            &["expected_revision"],
            false,
        ));
        result.push(definition(
            "prumo.analysis.mesh_study",
            "Estudo de convergência de malha das cascas: resolve três malhas aninhadas (nível informado, +1, +2) e calcula ordem observada, extrapolação de Richardson e GCI para trabalho externo, reações, deslocamento máximo, energia e momentos, com critérios registrados antes. Classifica cada grandeza como convergida, não convergida ou singular; pico em zona singular nunca é valor de dimensionamento. Registra a malha mais fina no grafo de dependências; não altera o modelo.",
            analysis_args,
            &["expected_revision"],
            false,
        ));
        result.push(definition(
            "prumo.analysis.mesh_study_last",
            "Consulta o último estudo de malha desta sessão e se ele ainda corresponde ao modelo atual.",
            json!({}),
            &[],
            true,
        ));
        result.push(definition(
            "prumo.analysis.nonlinear_run",
            "Executa a análise não linear física (PRU-027) num processo isolado: barras por fibras com as leis constitutivas declaradas no projeto (put_constitutive_law, put_fiber_section, put_nonlinear_member, put_nonlinear_spring em edit_mechanics), Newton-Raphson completo com controle de carga ou de deslocamento e bissecção, convergência simultânea por resíduo, deslocamento e energia. Cada trajetória parte do estado virgem; cada ação nodal é um caso (action_id) e sem action_id o fator multiplica todas as ações; combinações não são superpostas. Retorna leis e parâmetros com a origem, histórico de passos, estados de cada ponto de integração (rigidez tangente, fissuração, plastificação), estudos momento-curvatura e a dependência de trajetória. Não convergência, instabilidade (pivô negativo no estado convergido), mecanismo e estado fora do domínio da lei são informados com diagnóstico, sem valores, nunca aprovados; o cliente refaz a análise antes de aceitar a resposta. Tolerâncias acima dos tetos comuns (força 1e-6, deslocamento e energia 1e-3), cascas, vínculos acoplados, cargas distribuídas (options.base.loads) e a combinação com second_order são recusados. O livro de balanço não é produzido. Não aplica coeficientes normativos simplificados, não dimensiona e não libera emissão.",
            nonlinear_args(),
            &["expected_revision", "options"],
            false,
        ));
        result.push(definition(
            "prumo.analysis.nonlinear_last",
            "Consulta o último resultado de análise não linear desta sessão e se ele ainda corresponde ao modelo, às leis e seções de fibras usadas, às molas, aos apoios e às ações atuais.",
            json!({}),
            &[],
            true,
        ));
        result.push(definition(
            "prumo.design.wind",
            "Mostra, sem calcular a estrutura, as pressões de um vento cadastrado por zona, faixa, direção e hipótese de pressão interna, as resultantes de força e momento, as forças por pavimento e a conferência do domínio do método estático.",
            json!({"wind_id":id}),
            &["wind_id"],
            true,
        ));
        result.push(definition(
            "prumo.design.run",
            "Executa num processo isolado, sobre as bases de cálculo gravadas, um destes pedidos: combinations (regras com coeficientes referenciados, lista auditável de combinações e envelopes com a combinação governante e os esforços concomitantes; com base.second_order cada combinação é resolvida como caso próprio), stages (etapas construtivas com ativação, escoramento, fluência e retração), gust (resposta longitudinal a rajadas), tunnel (históricos de túnel de vento em escala real), checks (verificações cadastradas: estabilidade global, deslocamentos, vibração, fadiga, incêndio, perda de suporte e concreto armado em seções, vigas e pilares, cada uma com elemento, combinação, solicitação, limite, unidade, aproveitamento, método, item e estado) ou seismic (método estático equivalente ou espectral, regularidade, torção acidental e deslocamentos). Recusas trazem código e nenhum resultado parcial. Não dimensiona e não libera emissão.",
            json!({"expected_revision":{"type":"integer","minimum":1},"request":super::design_basis_schema::design_request()}),
            &["expected_revision", "request"],
            false,
        ));
        result.push(definition(
            "prumo.results.explore",
            "Explora, sem recalcular, a última execução de combinations ou stages desta sessão: diagrama de uma componente, deformada com escala gráfica e unidade, isovalores, reações, corte, extremo com os seis esforços concomitantes, verificações filtradas por estado e explicações ligadas a objeto, revisão e SHA-256 do resultado. Diz se o resultado está desatualizado e por que a emissão continua bloqueada.",
            super::checks_schema::results_query(),
            &["source", "component"],
            true,
        ));
        result.push(definition(
            "prumo.design.last",
            "Consulta o último resultado de um tipo de pedido das bases de cálculo nesta sessão e se ele ainda corresponde ao modelo e às bases atuais.",
            json!({"kind":{"type":"string","enum":["combinations","stages","gust","tunnel","seismic","checks"]}}),
            &["kind"],
            true,
        ));
        result.push(definition(
            "prumo.analysis.load_balance",
            "Consulta o livro de balanço de cargas do último cálculo desta sessão: ações por caso, origem e pavimento, reações, fechamento global e por pavimento dentro da tolerância fixada, forças que cada componente troca com vizinhos, apoios e vínculos, e o caminho das ações rastreadas até os apoios. Informa se o livro ainda corresponde ao modelo atual. Não libera dimensionamento.",
            json!({}),
            &[],
            true,
        ));
        result.push(definition(
            "prumo.analysis.last",
            "Consulta o último resultado de análise linear desta sessão e se ele ainda corresponde ao modelo, ao material, às seções, aos apoios e às ações atuais.",
            json!({}),
            &[],
            true,
        ));
        result.push(definition("prumo.catalogue.section","Calcula área, centroide, inércias e torção de Saint-Venant para seção homogênea isotrópica na versão atual do catálogo. Retorna método e convergência; torção sem convergência não possui valor liberado. Não dimensiona o projeto.",json!({"entry_id":id}),&["entry_id"],true));
    }
    result
}

/// Esquema das opções da análise não linear. Os limites são conferidos de
/// novo no serviço (`check_options`) e no motor, qualquer que seja o cliente.
fn nonlinear_args() -> Value {
    use prumo_app::nonlinear as nl;
    use prumo_solver::{MAX_DISPLACEMENT_TOLERANCE, MAX_ENERGY_TOLERANCE, MAX_FORCE_TOLERANCE};
    let label = json!({"type":"string","minLength":1,"maxLength":nl::MAX_LABEL_CHARACTERS,"pattern":"^[^/]+$"});
    let id = json!({"type":"string","format":"uuid"});
    let finite = json!({"type":"number"});
    let control = json!({"oneOf":[
        {"type":"object","additionalProperties":false,"properties":{"kind":{"const":"load"}},"required":["kind"]},
        {"type":"object","additionalProperties":false,"properties":{"kind":{"const":"displacement"},
            "node_id":id,"dof":{"type":"string","enum":["ux","uy","uz","rx","ry","rz"]},"target":finite},
            "required":["kind","node_id","dof","target"],
            "description":"Fator de carga incógnito; o deslocamento do grau (eixos de engenharia, m ou rad) vai até target. Traça ponto limite e amolecimento."}
    ]});
    let stage = json!({"type":"object","additionalProperties":false,"properties":{
        "id":label,
        "loads":{"type":"array","maxItems":nl::MAX_LOADS_PER_STAGE,"items":{"type":"object","additionalProperties":false,
            "properties":{"action_id":{"oneOf":[{"type":"null"},id]},"factor":finite},"required":["factor"]},
            "description":"Total ao fim da etapa (não incremento): Σ fator·ação. Sem action_id, todas as ações."},
        "increments":{"type":"integer","minimum":1},
        "control":control},
        "required":["id","loads","increments","control"]});
    let path = json!({"type":"object","additionalProperties":false,"properties":{
        "id":label,"stages":{"type":"array","minItems":1,"maxItems":nl::MAX_STAGES,"items":stage}},
        "required":["id","stages"]});
    let study = json!({"type":"object","additionalProperties":false,"properties":{
        "id":label,"section_id":id,"axis":{"type":"string","enum":["z","y"]},
        "axial_force_n":finite,
        "curvatures_per_m":{"type":"array","minItems":1,"maxItems":nl::MAX_STUDY_POINTS,"items":finite},
        "characteristic_length_m":{"type":"number","exclusiveMinimum":0},
        "tolerance":{"type":"number","exclusiveMinimum":0,"maximum":MAX_FORCE_TOLERANCE}},
        "required":["id","section_id","axis","axial_force_n","curvatures_per_m","characteristic_length_m","tolerance"]});
    let positive = json!({"type":"number","exclusiveMinimum":0});
    let controls = json!({"type":"object","additionalProperties":false,"properties":{
        "max_iterations":{"type":"integer","minimum":1},"max_bisections":{"type":"integer","minimum":0},
        "force_tolerance":{"type":"number","exclusiveMinimum":0,"maximum":MAX_FORCE_TOLERANCE},
        "displacement_tolerance":{"type":"number","exclusiveMinimum":0,"maximum":MAX_DISPLACEMENT_TOLERANCE},
        "energy_tolerance":{"type":"number","exclusiveMinimum":0,"maximum":MAX_ENERGY_TOLERANCE},
        "max_steps":{"type":"integer","minimum":1},"divergence_ratio":positive,
        "max_history_values":{"type":"integer","minimum":1}},
        "required":["max_iterations","max_bisections","force_tolerance","displacement_tolerance",
            "energy_tolerance","max_steps","divergence_ratio","max_history_values"],
        "description":"Critérios fixados antes do cálculo e copiados no resultado; o motor recusa valores fora dos seus limites."});
    json!({
        "expected_revision":{"type":"integer","minimum":1},
        "options":{"type":"object","additionalProperties":false,"properties":{
            "base":{"type":"object","description":"Opções da tradução comum (as mesmas de prumo.analysis.run, sem expected_revision)."},
            "paths":{"type":"array","maxItems":nl::MAX_PATHS,"items":path},
            "section_studies":{"type":"array","maxItems":nl::MAX_SECTION_STUDIES,"items":study},
            "controls":controls},
            "required":["paths"]}
    })
}
